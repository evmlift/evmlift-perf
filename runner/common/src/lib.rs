//! What the runners have in common: the commands they obey, and compiling with evmlift.

use std::collections::HashMap;
use std::time::Duration;

use evmlift::host::Host;
use evmlift::{Artifact, Options, Program, template_key};

/// Calls and creations that ran code. Precompiled contracts have none.
#[derive(Clone, Copy, Default)]
pub struct Calls {
    pub all: u64,
    pub native: u64,
}

pub struct Run {
    /// Of the whole transaction, but not of creating the EVM that executes it.
    pub time: Duration,
    pub calls: Calls,
    /// How the result differs from the chain's. Only looked at if the run is a check.
    pub difference: Option<String>,
}

pub trait Engine {
    fn names(&self) -> Vec<&str>;
    fn run(&mut self, transaction: usize, check: bool) -> Run;
}

/// Compiles all of `codes`, given with their hashes, with evmlift. Returns their programs and how many contracts were
/// compiled for that. Deployments of one contract share its native code. The interpreter runs what evmlift refuses.
pub fn compile<H: Host>(codes: &[([u8; 32], &[u8])]) -> (Vec<([u8; 32], Program<H>)>, usize) {
    // An account that delegates its code (EIP-7702) runs the delegate's.
    let has_code = |code: &[u8]| !code.is_empty() && !code.starts_with(&[0xef, 0x01, 0x00]);
    let mut codes: Vec<_> = codes.iter().filter(|(_, code)| has_code(code)).collect();
    // Every engine gets the same native code, in the same order.
    codes.sort_unstable();
    let (mut programs, mut compiled) = (Vec::new(), 0);
    let mut artifacts: HashMap<[u8; 32], Vec<Artifact<H>>> = HashMap::new();
    for (hash, code) in codes {
        let artifacts = artifacts.entry(template_key(code)).or_default();
        if let Some(program) = artifacts.iter().find_map(|artifact| artifact.bind(code).ok()) {
            programs.push((*hash, program));
        } else if let Ok(artifact) = Artifact::from_deployed(code, &Options::default()) {
            programs.push((*hash, artifact.bind(code).unwrap()));
            artifacts.push(artifact);
            compiled += 1;
        }
    }
    (programs, compiled)
}

/// Starts `work` with enough native stack: compiled code recurses for nested calls.
pub fn on_large_stack(work: fn()) {
    std::thread::Builder::new().stack_size(1 << 30).spawn(work).unwrap().join().unwrap()
}

/// Does what each line of the input says, on this thread:
/// - `run`: execute all transactions once, and print the nanoseconds that took;
/// - `check`: execute them, compare the results with the chain, and print how many match;
/// - `write FILE`: write the nanoseconds of every transaction to the file, one line for each `run`.
pub fn serve(engine: &mut dyn Engine, compiled: usize) {
    println!("compiled {compiled} contracts");
    println!("ready");
    let count = engine.names().len();
    let mut runs: Vec<Vec<u128>> = Vec::new();
    for line in std::io::stdin().lines() {
        let line = line.unwrap();
        match line.split_once(' ').unwrap_or((&line, "")) {
            ("run", _) => {
                runs.push((0..count).map(|i| engine.run(i, false).time.as_nanos()).collect());
                println!("ns {}", runs.last().unwrap().iter().sum::<u128>());
            }
            ("check", _) => {
                let (mut matching, mut total) = (0, Calls::default());
                for i in 0..count {
                    let Run { calls, difference, .. } = engine.run(i, true);
                    total.all += calls.all;
                    total.native += calls.native;
                    match difference {
                        Some(difference) => println!("differs {}: {difference:.300}", engine.names()[i]),
                        None => matching += 1,
                    }
                }
                println!("match {matching} of {count}, {} calls, {} native", total.all, total.native);
            }
            ("write", file) => {
                let line = |run: &Vec<u128>| run.iter().map(u128::to_string).collect::<Vec<_>>().join(" ") + "\n";
                std::fs::write(file, runs.iter().map(line).collect::<String>()).unwrap();
                println!("written");
            }
            _ => panic!("{line}?"),
        }
    }
}
