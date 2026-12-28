//! evm2 with its own JIT: all contracts are compiled ahead of the transactions.

use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use alloy_primitives::map::B256Map;
use common::Calls;
use evm2::bytecode::Bytecode;
use evm2::interpreter::{InstrStop, Interpreter};
use evm2::{BaseEvmTypes, Evm, InterpreterRunner};
use evm2_jit_context::{EvmCompilerFn, can_run_compiled};
use evm2_jit_runtime::EvmCompiler;

use crate::SPEC;
use crate::native::CALLS;

#[derive(Debug)]
pub struct Runner(B256Map<EvmCompilerFn>);

impl InterpreterRunner<BaseEvmTypes> for Runner {
    fn run<'frame, 'host>(
        &self,
        frame: &mut Interpreter<'frame, 'host, BaseEvmTypes>,
        evm: &mut Evm<'host, BaseEvmTypes>,
    ) -> Option<InstrStop> {
        let function = self.0.get(&frame.original_bytecode_hash()).filter(|_| can_run_compiled(frame));
        CALLS.with(|calls| {
            let Calls { all, native } = calls.get();
            calls.set(Calls { all: all + 1, native: native + function.is_some() as u64 });
        });
        let function = *function?;
        frame.prepare_run(evm);
        // SAFETY: the function was compiled from the frame's code, for the same fork.
        Some(unsafe { function.call_with_interpreter(frame) })
    }
}

/// On all cores.
pub fn compile(codes: &B256Map<Bytecode>) -> (Runner, usize) {
    let codes: Vec<_> = codes.iter().filter(|(_, code)| !code.is_empty() && !code.is_eip7702()).collect();
    let (next, functions) = (AtomicUsize::new(0), Mutex::new(B256Map::default()));
    std::thread::scope(|scope| {
        for _ in 0..std::thread::available_parallelism().unwrap().get() {
            let work = || {
                let mut compiler = EvmCompiler::new_llvm(false).unwrap();
                while let Some((hash, code)) = codes.get(next.fetch_add(1, Ordering::Relaxed)) {
                    // SAFETY: the compiler, which owns the machine code, is never dropped.
                    let function =
                        unsafe { compiler.jit(&format!("contract_{hash:x}"), code.original_byte_slice(), SPEC) };
                    functions.lock().unwrap().insert(**hash, function.unwrap());
                    compiler.clear_ir().unwrap();
                }
                std::mem::forget(compiler);
            };
            // LLVM recurses deeply for large contracts.
            std::thread::Builder::new().stack_size(256 << 20).spawn_scoped(scope, work).unwrap();
        }
    });
    let functions = functions.into_inner().unwrap();
    let compiled = functions.len();
    (Runner(functions), compiled)
}
