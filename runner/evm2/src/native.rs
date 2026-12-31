//! evmlift in evm2: contracts that have a [`Program`] run natively, in place of evm2's interpreter.
//!
//! evm2 offers every call and creation to its `InterpreterRunner` before it interprets it. Nested calls of native code
//! go back to evm2, which does for them what it does for those of its interpreter. evmlift also recovers signatures for
//! evm2.

use std::cell::Cell;
use std::ptr::NonNull;
use std::sync::{Arc, OnceLock};

use alloy_primitives::map::B256Map;
use alloy_primitives::{Address, B256, Bytes, U256};
use common::Calls;
use evm2::bytecode::Bytecode;
use evm2::constants::BLOCK_HASH_HISTORY;
use evm2::interpreter::{
    Host as _, InstrStop, Interpreter, Message, MessageKind, MessageResult, derive_create_destination,
};
use evm2::{BaseEvmTypes, Crypto, Evm, ExecutionError, HostError, InterpreterRunner, PrecompileHalt, install_crypto};
use evmlift::host::{
    self, CallKind, CallRequest, CallResult, CallTarget, CreateRequest, Destroyed, Env, Frame, Host, Outcome, Stored,
};
use evmlift::{EvmMemory, Program, ecrecover};

thread_local! {
    /// As much as evmlift-bench provides for revm.
    static MEMORY: EvmMemory<'static> = EvmMemory::new(vec![0; 128 << 20].leak());
    pub static CALLS: Cell<Calls> = const { Cell::new(Calls { all: 0, native: 0 }) };
}

type Programs = B256Map<Program<Native>>;

#[derive(Debug)]
struct Recovery;

impl Crypto for Recovery {
    fn secp256k1_ecrecover(&self, sig: &[u8; 64], recid: u8, msg: &[u8; 32]) -> Result<[u8; 32], PrecompileHalt> {
        let signer = ecrecover::recover(msg, sig, recid == 1).ok_or(PrecompileHalt::Secp256k1RecoverFailed)?;
        Ok(Address::from(signer).into_word().0)
    }
}

/// Makes this process use evmlift's `ecrecover`. That is only possible before evm2 has used its own.
pub fn install_ecrecover() {
    assert!(install_crypto(Recovery));
}

pub fn compile(codes: &[([u8; 32], &[u8])]) -> (Arc<Programs>, usize) {
    let (programs, compiled) = common::compile(codes);
    (Arc::new(programs.into_iter().map(|(hash, program)| (hash.into(), program)).collect()), compiled)
}

/// For one transaction.
pub struct Runner {
    pub programs: Arc<Programs>,
    pub env: OnceLock<Env>,
}

impl std::fmt::Debug for Runner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("evmlift")
    }
}

impl InterpreterRunner<BaseEvmTypes> for Runner {
    fn run<'frame, 'host>(
        &self,
        frame: &mut Interpreter<'frame, 'host, BaseEvmTypes>,
        evm: &mut Evm<'host, BaseEvmTypes>,
    ) -> Option<InstrStop> {
        let program = self.programs.get(&frame.original_bytecode_hash());
        CALLS.with(|calls| {
            let Calls { all, native } = calls.get();
            calls.set(Calls { all: all + 1, native: native + program.is_some() as u64 });
        });
        let program = program?;
        let env = self.env.get_or_init(|| {
            let (block, tx) = (*evm.block_env(), evm.tx_env());
            Env {
                origin: tx.origin.into(),
                gas_price: tx.gas_price,
                coinbase: block.beneficiary.into(),
                timestamp: block.timestamp,
                number: block.number,
                prevrandao: block.prevrandao,
                gas_limit: block.gas_limit,
                chain_id: tx.chain_id,
                base_fee: block.basefee,
                blob_base_fee: block.blob_basefee,
            }
        });
        // Sets the limit of the frame's memory, which `Native` uses to pass data to evm2.
        frame.prepare_run(evm);
        let message = frame.message();
        // SAFETY: the input is in the message or in the caller's memory. Neither changes during the call.
        let input = unsafe { std::slice::from_raw_parts(frame.input().as_ptr(), frame.input().len()) };
        let call = Frame {
            gas: frame.gas().remaining(),
            address: message.destination.into(),
            caller: message.caller.into(),
            value: message.value,
            input,
            is_static: frame.is_static(),
            env,
        };
        let mut native = Native { evm: NonNull::from(evm).cast(), frame: NonNull::from(&mut *frame).cast() };
        let result = MEMORY.with(|memory| program.call(&mut native, memory, &call));

        frame.gas_mut().set_remaining(result.gas_left);
        frame.gas_mut().record_refund(result.refund);
        let stop = match result.outcome {
            Outcome::Success => InstrStop::Return,
            Outcome::Revert => InstrStop::Revert,
            // evm2 treats all halts alike.
            Outcome::OutOfGas | Outcome::Halt => InstrStop::OutOfGas,
            Outcome::OutOfMemory | Outcome::InternalError => InstrStop::FatalExternalError,
        };
        store(frame, &result.output);
        frame.set_output(0..result.output.len() as u32);
        Some(stop)
    }
}

/// Puts data where evm2 expects that of an interpreted contract. Native code does not use the frame's memory.
fn store(frame: &mut Interpreter<'_, '_, BaseEvmTypes>, data: &[u8]) {
    let memory = frame.memory_mut();
    memory.clear();
    memory.resize(0, data.len()).expect("no larger than evmlift's memory");
    memory.set(0, data);
}

/// A native call: evm2, and the frame that evm2 has made for the call.
pub struct Native {
    evm: NonNull<Evm<'static, BaseEvmTypes>>,
    frame: NonNull<Interpreter<'static, 'static, BaseEvmTypes>>,
}

impl Native {
    fn evm(&mut self) -> &mut Evm<'static, BaseEvmTypes> {
        // SAFETY: `Runner::run` has exclusive access to both for as long as the native call runs.
        unsafe { self.evm.as_mut() }
    }

    fn frame(&mut self) -> &mut Interpreter<'static, 'static, BaseEvmTypes> {
        // SAFETY: as in `evm`.
        unsafe { self.frame.as_mut() }
    }

    /// Native code cannot pass an error on, so the frame keeps it until that code has ended.
    fn answer<T>(&mut self, result: Result<T, impl Into<HostError>>) -> Option<T> {
        result.map_err(|error| self.frame().fail(error)).ok()
    }

    /// As `answer`, but `skipped` if evm2 did not read what is cold.
    fn unless_skipped<T>(&mut self, result: Result<T, HostError>, skipped: T) -> Option<T> {
        match result {
            Err(HostError::Halt(InstrStop::OutOfGas)) => Some(skipped),
            result => self.answer(result),
        }
    }

    fn execute(&mut self, mut message: Message) -> (CallResult, Option<host::Address>) {
        let result: Result<MessageResult, ExecutionError> = self.evm().execute_message(&mut message);
        let Some(result) = self.answer(result) else {
            let failed = CallResult { outcome: Outcome::InternalError, gas_left: 0, refund: 0, output: Vec::new() };
            return (failed, None);
        };
        let (outcome, output) = match result.stop {
            stop if stop.is_success() => (Outcome::Success, result.output.into()),
            stop if stop.is_frame_revert() => (Outcome::Revert, result.output.into()),
            _ => (Outcome::Halt, Vec::new()),
        };
        let created = result.created_address.filter(|_| outcome == Outcome::Success);
        let (gas_left, refund) = (result.gas.remaining(), result.gas.refunded());
        (CallResult { outcome, gas_left, refund, output }, created.map(Into::into))
    }
}

impl Host for Native {
    /// Whose code it is, and that code.
    type Callee = (Address, Bytecode);

    fn sload(&mut self, address: &host::Address, key: U256, skip_cold: bool) -> Option<(U256, bool)> {
        let slot = self.evm().sload(address.into(), &key, skip_cold);
        self.unless_skipped(slot.map(|slot| (slot.value, slot.is_cold)), (U256::ZERO, true))
    }

    fn sstore(&mut self, address: &host::Address, key: U256, value: U256) -> Option<Stored> {
        let slot = self.evm().sstore(address.into(), &key, &value, false);
        let slot = self.answer(slot)?;
        Some(Stored { original: slot.original_value, previous: slot.present_value, is_cold: slot.is_cold })
    }

    fn tload(&mut self, address: &host::Address, key: U256) -> U256 {
        self.evm().tload(address.into(), &key)
    }

    fn tstore(&mut self, address: &host::Address, key: U256, value: U256) {
        self.evm().tstore(address.into(), &key, &value)
    }

    fn log(&mut self, address: &host::Address, topics: &[U256], data: &[u8]) {
        let topics: Vec<B256> = topics.iter().map(|&topic| topic.into()).collect();
        evm2::interpreter::Host::log(self.evm(), address.into(), topics.into(), data.into())
    }

    fn balance(&mut self, account: &host::Address, skip_cold: bool) -> Option<(U256, bool)> {
        let account = self.evm().load_account(account.into(), false, skip_cold);
        self.unless_skipped(account.map(|account| (account.balance, account.is_cold)), (U256::ZERO, true))
    }

    fn code_size(&mut self, account: &host::Address, skip_cold: bool) -> Option<(u64, bool)> {
        let account = self.evm().load_account(account.into(), true, skip_cold);
        self.unless_skipped(account.map(|account| (account.code.len() as u64, account.is_cold)), (0, true))
    }

    fn code_hash(&mut self, account: &host::Address, skip_cold: bool) -> Option<(U256, bool)> {
        let account = self.evm().load_account(account.into(), false, skip_cold);
        let hash = account
            .map(|account| (if account.is_empty { U256::ZERO } else { account.code_hash.into() }, account.is_cold));
        self.unless_skipped(hash, (U256::ZERO, true))
    }

    fn code_copy(&mut self, account: &host::Address, offset: u64, to: &mut [u8]) -> Option<()> {
        let account = self.evm().load_account(account.into(), true, false);
        let code = self.answer(account)?.code;
        let from = code.original_byte_slice().get(offset as usize..).unwrap_or_default();
        let len = from.len().min(to.len());
        to[..len].copy_from_slice(&from[..len]);
        to[len..].fill(0);
        Some(())
    }

    fn block_hash(&mut self, number: U256) -> Option<U256> {
        let current = self.evm().block_env().number;
        if number >= current || current - number > U256::from(BLOCK_HASH_HISTORY) {
            return Some(U256::ZERO);
        }
        let hash = self.evm().block_hash(&number).map_err(ExecutionError::from);
        self.answer(hash).map(Into::into)
    }

    fn blob_hash(&mut self, index: U256) -> U256 {
        self.evm().tx_env().blob_hashes.get(index.saturating_to::<usize>()).copied().unwrap_or_default()
    }

    fn call_target(&mut self, code_address: &host::Address, skip_cold: bool) -> Option<(CallTarget, Self::Callee)> {
        let account = self.evm().load_account(code_address.into(), true, skip_cold);
        let target = account.map(|account| {
            let delegate = account.code.eip7702_address().map(Into::into);
            let is_empty = account.is_empty_for_new_account_gas;
            (CallTarget { is_cold: account.is_cold, is_empty, delegate }, (code_address.into(), account.code))
        });
        let skipped = CallTarget { is_cold: true, is_empty: false, delegate: None };
        self.unless_skipped(target, (skipped, Default::default()))
    }

    fn call(&mut self, request: &CallRequest, (code_address, code): Self::Callee) -> CallResult {
        let frame = self.frame();
        store(frame, request.input);
        let message = Message::<BaseEvmTypes> {
            kind: match request.kind {
                CallKind::Call => MessageKind::Call,
                CallKind::CallCode => MessageKind::CallCode,
                CallKind::DelegateCall => MessageKind::DelegateCall,
                CallKind::StaticCall => MessageKind::StaticCall,
            },
            depth: frame.message().depth + 1,
            gas_limit: request.gas,
            destination: request.address.into(),
            call_target: request.code_address.into(),
            caller: request.caller.into(),
            input: frame.call_input(0, request.input.len()),
            value: request.value,
            code,
            code_address,
            caller_is_static: frame.is_static(),
            ..Default::default()
        };
        self.execute(message).0
    }

    fn create(&mut self, request: &CreateRequest) -> (CallResult, Option<host::Address>) {
        let (kind, salt) = match request.salt {
            Some(salt) => (MessageKind::Create2, salt.into()),
            None => (MessageKind::Create, B256::ZERO),
        };
        let caller = Address::from(request.caller);
        let account = self.evm().load_account(&caller, false, false);
        let nonce = self.answer(account).map_or(0, |account| account.nonce);
        let init_code = Bytes::copy_from_slice(request.init_code);
        let destination = derive_create_destination(kind, &caller, &salt, &init_code, nonce);
        let depth = self.frame().message().depth + 1;
        self.execute(Message::<BaseEvmTypes> {
            kind,
            depth,
            gas_limit: request.gas,
            destination,
            call_target: destination,
            caller,
            code: Bytecode::new_legacy(init_code.clone()),
            input: init_code.into(),
            value: request.value,
            code_address: destination,
            salt,
            ..Default::default()
        })
    }

    fn selfdestruct(&mut self, address: &host::Address, target: &host::Address, skip_cold: bool) -> Option<Destroyed> {
        let destroyed = self.evm().selfdestruct(address.into(), target.into(), skip_cold);
        let destroyed = destroyed.map(|d| Destroyed {
            is_cold: d.is_cold,
            had_value: d.had_value,
            target_exists: !d.target_is_empty,
        });
        self.unless_skipped(destroyed, Destroyed { is_cold: true, had_value: false, target_exists: false })
    }
}
