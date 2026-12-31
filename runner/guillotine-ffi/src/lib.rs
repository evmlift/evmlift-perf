//! evmlift behind a C interface: programs for a host whose functions are given as pointers.

use std::ffi::c_void;
use std::sync::OnceLock;

use evmlift::host::*;
use evmlift::{EvmMemory, Program, ecrecover};
use ruint::aliases::U256;

type Vm = *mut c_void;
/// 0 warm, 1 cold, 2 the host failed.
type Access = u8;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Bytes {
    ptr: *const u8,
    len: usize,
}
#[repr(C)]
pub struct Slot {
    original: U256,
    previous: U256,
}
#[repr(C)]
pub struct Target {
    access: Access,
    is_empty: u8,
    has_delegate: u8,
    delegate: Address,
}
#[repr(C)]
pub struct Call {
    kind: u8,
    is_static: u8,
    gas: u64,
    code_address: *const Address,
    address: *const Address,
    caller: *const Address,
    value: *const U256,
    input: Bytes,
}
#[repr(C)]
pub struct Create {
    gas: u64,
    caller: *const Address,
    value: *const U256,
    init_code: Bytes,
    salt: *const U256,
}
#[repr(C)]
pub struct Ended {
    /// 0 failure, 1 success, 2 the host failed.
    status: u8,
    gas_left: u64,
    output: Bytes,
    created: Address,
}
#[repr(C)]
pub struct Gone {
    access: Access,
    had_value: u8,
    target_exists: u8,
}
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Callbacks {
    sload: unsafe extern "C" fn(Vm, *const Address, *const U256, *mut U256) -> Access,
    sstore: unsafe extern "C" fn(Vm, *const Address, *const U256, *const U256, *mut Slot) -> Access,
    tload: unsafe extern "C" fn(Vm, *const Address, *const U256, *mut U256),
    tstore: unsafe extern "C" fn(Vm, *const Address, *const U256, *const U256),
    log: unsafe extern "C" fn(Vm, *const Address, *const U256, usize, Bytes),
    balance: unsafe extern "C" fn(Vm, *const Address, *mut U256) -> Access,
    code: unsafe extern "C" fn(Vm, *const Address, *mut Bytes) -> Access,
    code_hash: unsafe extern "C" fn(Vm, *const Address, *mut U256) -> Access,
    block_hash: unsafe extern "C" fn(Vm, *const U256, *mut U256),
    blob_hash: unsafe extern "C" fn(Vm, *const U256, *mut U256),
    call_target: unsafe extern "C" fn(Vm, *const Address, *mut Target),
    call: unsafe extern "C" fn(Vm, *const Call, *mut Ended),
    create: unsafe extern "C" fn(Vm, *const Create, *mut Ended),
    selfdestruct: unsafe extern "C" fn(Vm, *const Address, *const Address, *mut Gone),
}

static CALLBACKS: OnceLock<Callbacks> = OnceLock::new();
static mut CB: *const Callbacks = std::ptr::null();

macro_rules! cb {
    ($f:ident($($a:expr),*)) => { unsafe { ((*CB).$f)($($a),*) } };
}

fn cold(access: Access) -> Option<bool> {
    match access {
        0 => Some(false),
        1 => Some(true),
        _ => None,
    }
}
fn bytes(b: &[u8]) -> Bytes {
    Bytes { ptr: b.as_ptr(), len: b.len() }
}
unsafe fn slice<'a>(b: Bytes) -> &'a [u8] {
    if b.len == 0 { &[] } else { unsafe { std::slice::from_raw_parts(b.ptr, b.len) } }
}

pub struct Foreign(Vm);

impl Ended {
    const NONE: Ended =
        Ended { status: 0, gas_left: 0, output: Bytes { ptr: std::ptr::null(), len: 0 }, created: [0; 20] };
    /// The foreign host keeps the refund counter itself.
    fn result(&self) -> CallResult {
        let outcome = [Outcome::Revert, Outcome::Success, Outcome::InternalError][self.status as usize];
        CallResult { outcome, gas_left: self.gas_left, refund: 0, output: unsafe { slice(self.output) }.to_vec() }
    }
}

/// Guillotine has no error for state that was not captured, so nothing needs to skip what is cold.
impl Host for Foreign {
    /// The foreign host remembers what it found.
    type Callee = ();

    fn sload(&mut self, address: &Address, key: U256, _: bool) -> Option<(U256, bool)> {
        let mut value = U256::ZERO;
        Some((value, cold(cb!(sload(self.0, address, &key, &mut value)))?)).map(|(_, c)| (value, c))
    }
    fn sstore(&mut self, address: &Address, key: U256, value: U256) -> Option<Stored> {
        let mut slot = Slot { original: U256::ZERO, previous: U256::ZERO };
        let is_cold = cold(cb!(sstore(self.0, address, &key, &value, &mut slot)))?;
        Some(Stored { original: slot.original, previous: slot.previous, is_cold })
    }
    fn tload(&mut self, address: &Address, key: U256) -> U256 {
        let mut value = U256::ZERO;
        cb!(tload(self.0, address, &key, &mut value));
        value
    }
    fn tstore(&mut self, address: &Address, key: U256, value: U256) {
        cb!(tstore(self.0, address, &key, &value))
    }
    fn log(&mut self, address: &Address, topics: &[U256], data: &[u8]) {
        cb!(log(self.0, address, topics.as_ptr(), topics.len(), bytes(data)))
    }
    fn balance(&mut self, account: &Address, _: bool) -> Option<(U256, bool)> {
        let mut value = U256::ZERO;
        let is_cold = cold(cb!(balance(self.0, account, &mut value)))?;
        Some((value, is_cold))
    }
    fn code_size(&mut self, account: &Address, _: bool) -> Option<(u64, bool)> {
        let mut code = bytes(&[]);
        let is_cold = cold(cb!(code(self.0, account, &mut code)))?;
        Some((code.len as u64, is_cold))
    }
    fn code_hash(&mut self, account: &Address, _: bool) -> Option<(U256, bool)> {
        let mut value = U256::ZERO;
        let is_cold = cold(cb!(code_hash(self.0, account, &mut value)))?;
        Some((value, is_cold))
    }
    fn code_copy(&mut self, account: &Address, offset: u64, to: &mut [u8]) -> Option<()> {
        let mut code = bytes(&[]);
        cold(cb!(code(self.0, account, &mut code)))?;
        let from = unsafe { slice(code) }.get(offset as usize..).unwrap_or_default();
        let len = from.len().min(to.len());
        to[..len].copy_from_slice(&from[..len]);
        to[len..].fill(0);
        Some(())
    }
    fn block_hash(&mut self, number: U256) -> Option<U256> {
        let mut value = U256::ZERO;
        cb!(block_hash(self.0, &number, &mut value));
        Some(value)
    }
    fn blob_hash(&mut self, index: U256) -> U256 {
        let mut value = U256::ZERO;
        cb!(blob_hash(self.0, &index, &mut value));
        value
    }
    fn call_target(&mut self, code_address: &Address, _: bool) -> Option<(CallTarget, ())> {
        let mut t = Target { access: 2, is_empty: 0, has_delegate: 0, delegate: [0; 20] };
        cb!(call_target(self.0, code_address, &mut t));
        let delegate = (t.has_delegate == 1).then_some(t.delegate);
        Some((CallTarget { is_cold: cold(t.access)?, is_empty: t.is_empty == 1, delegate }, ()))
    }
    fn call(&mut self, r: &CallRequest, _: ()) -> CallResult {
        let call = Call {
            kind: match r.kind {
                CallKind::Call => 0,
                CallKind::CallCode => 1,
                CallKind::DelegateCall => 2,
                CallKind::StaticCall => 3,
            },
            is_static: r.is_static as u8,
            gas: r.gas,
            code_address: &r.code_address,
            address: &r.address,
            caller: &r.caller,
            value: &r.value,
            input: bytes(r.input),
        };
        let mut ended = Ended::NONE;
        cb!(call(self.0, &call, &mut ended));
        ended.result()
    }
    fn create(&mut self, r: &CreateRequest) -> (CallResult, Option<Address>) {
        let salt = r.salt.as_ref().map_or(std::ptr::null(), |s| s as *const U256);
        let request = Create { gas: r.gas, caller: &r.caller, value: &r.value, init_code: bytes(r.init_code), salt };
        let mut ended = Ended::NONE;
        cb!(create(self.0, &request, &mut ended));
        (ended.result(), (ended.status == 1).then_some(ended.created))
    }
    fn selfdestruct(&mut self, address: &Address, target: &Address, _: bool) -> Option<Destroyed> {
        let mut gone = Gone { access: 2, had_value: 0, target_exists: 0 };
        cb!(selfdestruct(self.0, address, target, &mut gone));
        Some(Destroyed {
            is_cold: cold(gone.access)?,
            had_value: gone.had_value == 1,
            target_exists: gone.target_exists == 1,
        })
    }
}

#[repr(C)]
pub struct Code {
    hash: [u8; 32],
    bytes: Bytes,
}

/// Compiles the contracts of `codes`, and calls `found` with the program for each code that evmlift accepts. Returns
/// how many contracts it compiled.
/// # Safety
/// The pointers must be valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn evmlift_open(
    callbacks: *const Callbacks,
    codes: *const Code,
    count: usize,
    ctx: *mut c_void,
    found: unsafe extern "C" fn(*mut c_void, *const [u8; 32], *const Program<Foreign>),
) -> usize {
    unsafe { CB = CALLBACKS.get_or_init(|| *callbacks) };
    let codes = unsafe { std::slice::from_raw_parts(codes, count) };
    let codes: Vec<_> = codes.iter().map(|code| (code.hash, unsafe { slice(code.bytes) })).collect();
    let (programs, compiled) = common::compile(&codes);
    for (hash, program) in programs {
        unsafe { found(ctx, &hash, Box::into_raw(Box::new(program))) };
    }
    compiled
}

/// As much as evmlift-bench provides for revm.
const EVM_MEMORY: usize = 128 << 20;
thread_local! {
    static MEMORY: EvmMemory<'static> = EvmMemory::new(vec![0; EVM_MEMORY].leak());
}

#[repr(C)]
pub struct Input {
    gas: u64,
    address: *const Address,
    caller: *const Address,
    value: *const U256,
    input: Bytes,
    is_static: u8,
    env: *const Env,
}
#[repr(C)]
pub struct Output {
    /// 0 success, 1 revert, 2 halt, 3 out of memory, 4 internal error.
    outcome: u8,
    gas_left: u64,
    output: Bytes,
    capacity: usize,
}

/// # Safety
/// The pointers must be valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn evmlift_run(program: *const Program<Foreign>, vm: Vm, input: *const Input, out: *mut Output) {
    let (program, input) = unsafe { (&*program, &*input) };
    let frame = unsafe {
        Frame {
            gas: input.gas,
            address: *input.address,
            caller: *input.caller,
            value: *input.value,
            input: slice(input.input),
            is_static: input.is_static == 1,
            env: &*input.env,
        }
    };
    let result = MEMORY.with(|memory| program.call(&mut Foreign(vm), memory, &frame));
    let output = std::mem::ManuallyDrop::new(result.output);
    let written = Output {
        outcome: match result.outcome {
            Outcome::Success => 0,
            Outcome::Revert => 1,
            Outcome::OutOfGas | Outcome::Halt => 2,
            Outcome::OutOfMemory => 3,
            Outcome::InternalError => 4,
        },
        gas_left: result.gas_left,
        output: bytes(&output),
        capacity: output.capacity(),
    };
    unsafe { out.write(written) };
}

/// # Safety
/// `out` must come from `evmlift_run`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn evmlift_free(out: *const Output) {
    let out = unsafe { &*out };
    drop(unsafe { Vec::from_raw_parts(out.output.ptr as *mut u8, out.output.len, out.capacity) });
}

/// Writes the address and returns true if the signature is valid.
/// # Safety
/// The pointers must be valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn evmlift_ecrecover(
    hash: *const [u8; 32],
    signature: *const [u8; 64],
    y_is_odd: bool,
    address: *mut Address,
) -> bool {
    let signer = unsafe { ecrecover::recover(&*hash, &*signature, y_is_odd) };
    if let Some(signer) = signer {
        unsafe { address.write(signer) };
    }
    signer.is_some()
}
