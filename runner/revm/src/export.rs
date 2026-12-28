//! Writes the prepared batch for engines that are not in Rust: little-endian integers, 256-bit numbers included.
//! Lists start with their length as u64.

use revm::primitives::{Address, B256, TxKind, U256, keccak256};

use crate::read::{Codes, Prepared};
use crate::transaction::{Account, Change};

struct Out(Vec<u8>);
impl Out {
    fn u(&mut self, v: u64) {
        self.0.extend(v.to_le_bytes())
    }
    fn w(&mut self, v: U256) {
        self.0.extend(v.to_le_bytes::<32>())
    }
    fn a(&mut self, v: Address) {
        self.0.extend(v.0.0)
    }
    fn h(&mut self, v: B256) {
        self.0.extend(v.0)
    }
    fn b(&mut self, v: &[u8]) {
        self.u(v.len() as u64);
        self.0.extend(v)
    }
}

pub fn export(transactions: &[Prepared], codes: &Codes, file: &str) {
    let mut o = Out(Vec::new());
    let ids: std::collections::HashMap<B256, u64> =
        codes.keys().enumerate().map(|(i, hash)| (*hash, i as u64)).collect();
    o.u(codes.len() as u64);
    for (hash, code) in codes {
        o.h(*hash);
        o.b(code.original_byte_slice());
    }
    o.u(transactions.len() as u64);
    for t in transactions {
        let b = &t.data.block;
        o.u(b.number);
        o.u(b.timestamp);
        o.a(b.coinbase);
        o.h(b.prevrandao);
        o.u(b.base_fee);
        o.u(b.gas_limit);
        o.u(b.excess_blob_gas);
        o.w(U256::from(t.block.blob_excess_gas_and_price.unwrap().blob_gasprice));
        o.u(t.data.block_hashes.len() as u64);
        for (number, hash) in &t.data.block_hashes {
            o.u(*number);
            o.h(*hash)
        }
        let x = &t.tx;
        o.u(x.tx_type as u64);
        o.a(x.caller);
        o.u(matches!(x.kind, TxKind::Call(_)) as u64);
        o.a(x.kind.to().copied().unwrap_or_default());
        o.u(x.nonce);
        o.u(x.gas_limit);
        o.w(U256::from(x.gas_price));
        o.u(x.gas_priority_fee.is_some() as u64);
        o.w(U256::from(x.gas_priority_fee.unwrap_or_default()));
        o.w(U256::from(x.max_fee_per_blob_gas));
        o.w(x.value);
        o.b(&x.data);
        o.u(x.access_list.len() as u64);
        for item in x.access_list.iter() {
            o.a(item.address);
            o.u(item.storage_keys.len() as u64);
            for key in &item.storage_keys {
                o.w((*key).into())
            }
        }
        o.u(x.blob_hashes.len() as u64);
        for hash in &x.blob_hashes {
            o.h(*hash)
        }
        let raw = {
            use alloy_consensus::Transaction as _;
            use alloy_eips::eip2718::Decodable2718;
            let tx =
                alloy_consensus::EthereumTxEnvelope::<alloy_consensus::TxEip4844>::decode_2718_exact(&t.data.raw_tx)
                    .unwrap();
            tx.authorization_list().unwrap_or_default().to_vec()
        };
        o.u(raw.len() as u64);
        for a in &raw {
            o.w(a.chain_id);
            o.a(a.address);
            o.u(a.nonce);
            o.u(a.y_parity() as u64);
            o.w(a.r());
            o.w(a.s());
        }
        o.u(t.data.pre.len() as u64);
        for (address, account) in &t.data.pre {
            o.a(*address);
            o.w(account.balance);
            o.u(account.nonce);
            o.u(ids[&keccak256(&account.code)]);
            o.u(account.storage.len() as u64);
            for (slot, value) in &account.storage {
                o.w(*slot);
                o.w(*value)
            }
        }
        let e = &t.data.expected;
        o.u(e.success as u64);
        o.u(e.gas_used);
        o.u(e.logs.len() as u64);
        for log in &e.logs {
            o.a(log.address);
            o.u(log.topics.len() as u64);
            for topic in &log.topics {
                o.w((*topic).into())
            }
            o.b(&log.data);
        }
        // The state afterwards, of all accounts and slots in `pre` or changed.
        let mut post = t.data.pre.clone();
        let mut hashes = std::collections::BTreeMap::new();
        for (address, change) in &e.changes {
            let account = post.entry(*address).or_default();
            match change {
                Change::Destroyed => {
                    let slots = account.storage.keys().map(|slot| (*slot, U256::ZERO)).collect();
                    *account = Account { storage: slots, ..Account::default() };
                }
                Change::Updated { balance, nonce, code_hash, storage } => {
                    account.balance = balance.unwrap_or(account.balance);
                    account.nonce = nonce.unwrap_or(account.nonce);
                    hashes.extend(code_hash.map(|hash| (*address, hash)));
                    account.storage.extend(storage);
                }
            }
        }
        o.u(post.len() as u64);
        for (address, account) in &post {
            o.a(*address);
            o.w(account.balance);
            o.u(account.nonce);
            o.h(hashes.get(address).copied().unwrap_or_else(|| keccak256(&account.code)));
            o.u(account.storage.len() as u64);
            for (slot, value) in &account.storage {
                o.w(*slot);
                o.w(*value)
            }
        }
    }
    std::fs::write(file, o.0).unwrap();
}
