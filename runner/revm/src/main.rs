//! runner-revm ENGINE BATCH, where ENGINE is `revm` or `revm+evmlift`. The latter is evmlift-bench's hybrid mode.
//!
//! runner-revm export BATCH FILE writes the batch in the format that Guillotine's runner reads.

mod export;
#[path = "../../../engines/evmlift/crates/evmlift-bench/src/hybrid.rs"]
mod hybrid;
#[path = "../../../engines/evmlift/crates/evmlift-bench/src/read.rs"]
mod read;
#[path = "../../../engines/evmlift/crates/evmlift-bench/src/transaction.rs"]
mod transaction;
#[path = "../../../engines/evmlift/crates/evmlift-bench/src/verify.rs"]
mod verify;

use std::path::Path;
use std::rc::Rc;
use std::time::Instant;

use common::{Calls, Engine, Run};
use hybrid::{Hybrid, Programs};
use read::Prepared;

fn main() {
    common::on_large_stack(|| {
        let args: Vec<String> = std::env::args().skip(1).collect();
        let args: Vec<&str> = args.iter().map(|arg| &arg[..]).collect();
        let [name, batch, ..] = args[..] else { panic!("usage: runner-revm ENGINE BATCH") };
        let (transactions, codes) = read::read_batch(Path::new(batch)).unwrap();
        let (programs, compiled) = match args[..] {
            ["export", _, file] => return export::export(&transactions, &codes, file),
            ["revm", _] => Default::default(),
            ["revm+evmlift", _] => {
                let codes: Vec<_> = codes.iter().map(|(hash, code)| (hash.0, code.original_byte_slice())).collect();
                common::compile(&codes)
            }
            _ => panic!("no engine {name}"),
        };
        let programs = Rc::new(programs.into_iter().map(|(hash, program)| (hash.into(), program)).collect());
        common::serve(&mut Revm { transactions, programs, evm: None }, compiled);
    });
}

struct Revm {
    transactions: Vec<Prepared>,
    programs: Rc<Programs>,
    /// The same for all transactions, so that it has its buffers.
    evm: Option<Hybrid>,
}

impl Engine for Revm {
    fn names(&self) -> Vec<&str> {
        self.transactions.iter().map(|transaction| &transaction.name[..]).collect()
    }

    fn run(&mut self, transaction: usize, check: bool) -> Run {
        let transaction = &self.transactions[transaction];
        let previous = self.evm.take();
        let evm = self.evm.insert(hybrid::build(previous, transaction, &self.programs));
        let start = Instant::now();
        let execution = hybrid::transact(evm);
        let time = start.elapsed();
        let frames = execution.as_ref().map(|execution| execution.frames).unwrap_or_default();
        let calls = Calls { all: frames.all, native: frames.native };
        Run { time, calls, difference: check.then(|| verify::verify(transaction, &execution).err()).flatten() }
    }
}
