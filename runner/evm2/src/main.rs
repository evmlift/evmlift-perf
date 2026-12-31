//! runner-evm2 ENGINE BATCH, where ENGINE is `evm2`, `evm2-jit` or `evm2+evmlift`.

// evmlift-bench's modules take these types from revm.
extern crate self as revm;
mod primitives {
    pub use alloy_primitives::*;
}

mod jit;
mod native;
#[path = "../../../engines/evmlift/crates/evmlift-bench/src/transaction.rs"]
mod transaction;

use std::collections::BTreeMap;
use std::convert::Infallible;
use std::io::Read;
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Instant;

use alloy_consensus::transaction::{Recovered, SignerRecoverable};
use alloy_consensus::{EthereumTxEnvelope, Transaction as _, TxEip4844};
use alloy_eips::eip2718::Decodable2718;
use alloy_eips::eip4844::{DATA_GAS_PER_BLOB, fake_exponential};
use alloy_primitives::map::{AddressMap, B256Map};
use alloy_primitives::{Address, B256, U256, keccak256};
use evm2::bytecode::Bytecode;
use evm2::env::BlockEnvExt;
use evm2::ethereum::{RecoveredTxEnvelope, TxEnvelope, ethereum_tx_registry};
use evm2::evm::{
    AccountChangeRef, AccountInfo, CacheDB, Database, Db, StateChangeSink, StateChangeSource, StorageChange,
};
use evm2::{BaseEvmTypes, Evm, InterpreterRunner, Precompiles, SpecId, TxResultWithState};

use common::{Engine, Run};
use native::CALLS;
use transaction::{Change, Log, Transaction};

const SPEC: SpecId = SpecId::OSAKA;
type Outcome = Result<TxResultWithState, String>;

#[derive(Debug)]
struct NotCaptured(String);
impl std::fmt::Display for NotCaptured {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} was not captured", self.0)
    }
}
impl std::error::Error for NotCaptured {}

#[derive(Clone)]
struct Prestate {
    data: Rc<Transaction>,
    accounts: Rc<AddressMap<Option<AccountInfo>>>,
}
impl Database for Prestate {
    type Error = NotCaptured;
    fn get_account(&mut self, address: &Address) -> Result<Option<AccountInfo>, NotCaptured> {
        self.accounts.get(address).cloned().ok_or_else(|| NotCaptured(format!("account {address}")))
    }
    fn get_code_by_hash(&mut self, hash: &B256) -> Result<Bytecode, NotCaptured> {
        Err(NotCaptured(format!("code {hash}")))
    }
    fn get_storage(&mut self, address: &Address, slot: &U256) -> Result<U256, NotCaptured> {
        let value = self.data.pre.get(address).and_then(|account| account.storage.get(slot));
        value.copied().ok_or_else(|| NotCaptured(format!("slot {slot} of {address}")))
    }
    fn get_block_hash(&mut self, number: &U256) -> Result<B256, NotCaptured> {
        self.data.block_hashes.get(&number.to()).copied().ok_or_else(|| NotCaptured(format!("hash of block {number}")))
    }
}

impl Prestate {
    /// For evm2's in-memory database: everything that the transaction reads.
    fn fill(&self, database: &mut CacheDB<impl Sized>) {
        for (address, info) in self.accounts.iter() {
            match info {
                Some(info) => database.insert_account_info(address, info.clone()),
                None => drop(database.cache.accounts.insert(*address, None)),
            }
        }
        for (address, account) in &self.data.pre {
            for (slot, value) in &account.storage {
                database.insert_account_storage(address, slot, value);
            }
        }
        for (number, hash) in &self.data.block_hashes {
            database.insert_block_hash(&U256::from(*number), hash);
        }
    }
}

struct Prepared {
    name: String,
    tx: RecoveredTxEnvelope,
    block: BlockEnvExt,
    prestate: Prestate,
    blob_fee: U256,
}

/// The transactions of a batch, and all contracts in their prestates.
fn read(batch: &Path) -> (Vec<Prepared>, B256Map<Bytecode>) {
    let (mut transactions, mut codes) = (Vec::new(), B256Map::default());
    let mut paths: Vec<_> = std::fs::read_dir(batch).unwrap().map(|entry| entry.unwrap().path()).collect();
    paths.sort();
    for path in paths {
        let file = std::fs::File::open(path).unwrap();
        for entry in tar::Archive::new(liblzma::read::XzDecoder::new_multi_decoder(file)).entries().unwrap() {
            let mut entry = entry.unwrap();
            let name = entry.path().unwrap().display().to_string();
            let mut json = Vec::new();
            entry.read_to_end(&mut json).unwrap();
            transactions.push(prepare(name, serde_json::from_slice(&json).unwrap(), &mut codes));
        }
    }
    (transactions, codes)
}

fn prepare(name: String, data: Transaction, codes: &mut B256Map<Bytecode>) -> Prepared {
    let mut accounts = AddressMap::default();
    for (address, account) in &data.pre {
        let hash = keccak256(&account.code);
        let mut info = AccountInfo::default();
        (info.balance, info.nonce, info.code_hash) = (account.balance, account.nonce, hash);
        info.code = Some(codes.entry(hash).or_insert_with(|| Bytecode::from_stored(account.code.clone())).clone());
        let empty = info.balance.is_zero() && info.nonce == 0 && account.code.is_empty();
        accounts.insert(*address, (!empty).then_some(info));
    }
    let envelope = EthereumTxEnvelope::<TxEip4844>::decode_2718_exact(&data.raw_tx).unwrap();
    let sender = envelope.recover_signer().unwrap();
    let blobs = envelope.blob_versioned_hashes().map_or(0, |hashes| hashes.len());
    let b = &data.block;
    // The blob schedule at the time, as in evmlift-bench (EIP-7892).
    let fraction = match b.timestamp {
        1_764_798_551..1_765_290_071 => 5_007_716,
        1_765_290_071..1_767_747_671 => 8_346_193,
        _ => 11_684_671,
    };
    let blob_price = U256::from(fake_exponential(1, b.excess_blob_gas.into(), fraction));
    let block = BlockEnvExt {
        number: U256::from(b.number),
        beneficiary: b.coinbase,
        timestamp: U256::from(b.timestamp),
        gas_limit: U256::from(b.gas_limit),
        basefee: U256::from(b.base_fee),
        prevrandao: b.prevrandao.into(),
        blob_basefee: blob_price,
        ..Default::default()
    };
    Prepared {
        name,
        tx: Recovered::new_unchecked(TxEnvelope::from(envelope), sender),
        block,
        blob_fee: blob_price * U256::from(blobs as u64 * DATA_GAS_PER_BLOB),
        prestate: Prestate { data: Rc::new(data), accounts: Rc::new(accounts) },
    }
}

struct Changes<'a> {
    data: &'a Transaction,
    changes: BTreeMap<Address, Change>,
}
impl Changes<'_> {
    fn update(&mut self, address: Address) -> &mut Change {
        self.changes.entry(address).or_insert(Change::Updated {
            balance: None,
            nonce: None,
            code_hash: None,
            storage: BTreeMap::new(),
        })
    }
}
impl StateChangeSink for Changes<'_> {
    type Error = Infallible;
    fn account(&mut self, c: AccountChangeRef<'_>) -> Result<(), Infallible> {
        let before = self.data.pre.get(&c.address).cloned().unwrap_or_default();
        let existed = !(before.balance.is_zero() && before.nonce == 0 && before.code.is_empty());
        match c.current.filter(|now| !(now.balance.is_zero() && now.nonce == 0 && now.code_hash == keccak256([]))) {
            Some(now) => {
                let Change::Updated { balance, nonce, code_hash, .. } = self.update(c.address) else { unreachable!() };
                *balance = (now.balance != before.balance).then_some(now.balance);
                *nonce = (now.nonce != before.nonce).then_some(now.nonce);
                *code_hash = (now.code_hash != keccak256(&before.code)).then_some(now.code_hash);
            }
            None if existed => {
                self.changes.insert(c.address, Change::Destroyed);
            }
            None => {}
        }
        Ok(())
    }
    fn storage(&mut self, c: StorageChange) -> Result<(), Infallible> {
        let before = self.data.pre.get(&c.address).and_then(|a| a.storage.get(&c.key)).copied().unwrap_or_default();
        if before != c.current {
            if let Change::Updated { storage, .. } = self.update(c.address) {
                storage.insert(c.key, c.current);
            }
        }
        Ok(())
    }
}

fn verify(t: &Prepared, outcome: &Outcome) -> Result<(), String> {
    let TxResultWithState { result, pending_state, .. } = outcome.as_ref()?;
    let expected = &t.prestate.data.expected;
    if result.status != expected.success {
        return Err(format!("success: {:?}", result.stop));
    }
    if result.tx_gas_used() != expected.gas_used {
        return Err(format!("gas: chain {}, got {}", expected.gas_used, result.tx_gas_used()));
    }
    if t.blob_fee != expected.blob_fee {
        return Err("blob fee".into());
    }
    let logs: Vec<_> = result
        .logs
        .iter()
        .map(|l| Log { address: l.address, topics: l.topics().to_vec(), data: l.data.data.clone() })
        .collect();
    if logs != expected.logs {
        return Err("logs".into());
    }
    let mut sink = Changes { data: &t.prestate.data, changes: BTreeMap::new() };
    let Ok(()) = pending_state.visit(&mut sink);
    sink.changes.retain(|_, change| match change {
        Change::Updated { balance: None, nonce: None, code_hash: None, storage } => !storage.is_empty(),
        _ => true,
    });
    for address in expected.changes.keys().chain(sink.changes.keys()) {
        let (chain, got) = (expected.changes.get(address), sink.changes.get(address));
        if chain != got {
            return Err(format!("{address}: chain {chain:?}, got {got:?}"));
        }
    }
    Ok(())
}

fn main() {
    common::on_large_stack(|| {
        let args: Vec<String> = std::env::args().skip(1).collect();
        let [name, batch] = &args[..] else { panic!("usage: runner-evm2 ENGINE BATCH") };
        if name == "evm2+evmlift" {
            native::install_ecrecover();
        }
        let (transactions, codes) = read(Path::new(batch));
        let (new_runner, compiled): (NewRunner, usize) = match &name[..] {
            "evm2" => (Box::new(|| None), 0),
            "evm2+evmlift" => {
                let codes: Vec<_> = codes.iter().map(|(hash, code)| (hash.0, code.original_byte_slice())).collect();
                let (programs, compiled) = native::compile(&codes);
                let runner = move || native::Runner { programs: programs.clone(), env: Default::default() };
                (Box::new(move || Some(Arc::new(runner()))), compiled)
            }
            "evm2-jit" => {
                let (runner, compiled) = jit::compile(&codes);
                let runner = Arc::new(runner);
                (Box::new(move || Some(runner.clone())), compiled)
            }
            _ => panic!("no engine {name}"),
        };
        common::serve(&mut Evm2 { transactions, new_runner, evm: None }, compiled);
    });
}

/// Makes, for each transaction, what runs contracts in place of the interpreter.
type NewRunner = Box<dyn Fn() -> Option<Arc<dyn InterpreterRunner<BaseEvmTypes>>>>;

struct Evm2 {
    transactions: Vec<Prepared>,
    new_runner: NewRunner,
    /// The same for all transactions, so that it has its buffers.
    evm: Option<Evm<'static, BaseEvmTypes>>,
}

impl Engine for Evm2 {
    fn names(&self) -> Vec<&str> {
        self.transactions.iter().map(|transaction| &transaction.name[..]).collect()
    }

    fn run(&mut self, transaction: usize, check: bool) -> Run {
        let t = &self.transactions[transaction];
        let database = Db::new(t.prestate.clone());
        let evm = match &mut self.evm {
            Some(evm) => {
                evm.set_database(database);
                evm.set_block(t.block);
                evm
            }
            none => none.insert(Evm::new(SPEC, t.block, ethereum_tx_registry(SPEC), database, Precompiles::base(SPEC))),
        };
        t.prestate.fill(evm.overlay_db_mut());
        if let Some(runner) = (self.new_runner)() {
            evm.set_shared_interpreter_runner(runner);
        }
        CALLS.take();
        let start = Instant::now();
        let outcome = evm.transact(&t.tx).map(|executed| executed.detach()).map_err(|e| e.to_string());
        let time = start.elapsed();
        Run { time, calls: CALLS.take(), difference: check.then(|| verify(t, &outcome).err()).flatten() }
    }
}
