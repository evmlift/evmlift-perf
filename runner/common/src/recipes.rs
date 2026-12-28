//! Compiles contracts with evmlift, for any host.

use std::path::Path;

use evmlift::host::Host;
use evmlift::{Artifact, DeployValue, FunctionInfo, Options, Program};
use serde::Deserialize;

/// See `corpus/README.md` of evmlift.
#[derive(Deserialize)]
struct Recipe {
    functions: Vec<(u32, u16, u16)>,
    values: Vec<Vec<(u32, u32)>>,
    code: String,
}

/// Programs for all of `codes`, given with their hashes, that a recipe in `dir` describes, and how many contracts were
/// compiled for that.
pub fn compile<H: Host>(dir: &Path, codes: &[([u8; 32], &[u8])]) -> (Vec<([u8; 32], Program<H>)>, usize) {
    let (mut programs, mut compiled) = (Vec::new(), 0);
    let mut paths: Vec<_> = std::fs::read_dir(dir).unwrap().map(|entry| entry.unwrap().path()).collect();
    paths.sort();
    for path in paths {
        let recipe: Recipe = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        let hex = recipe.code.trim_start_matches("0x");
        let code: Vec<u8> =
            (0..hex.len()).step_by(2).map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap()).collect();
        let mut candidates = codes.iter().filter(|(_, deployed)| deployed.len() == code.len()).peekable();
        if candidates.peek().is_none() {
            continue;
        }
        let function = |&(entry, params, rets)| FunctionInfo { name: String::new(), entry, params, rets };
        let functions: Vec<_> = recipe.functions.iter().map(function).collect();
        let sites = (0..).zip(&recipe.values).flat_map(|(id, sites)| sites.iter().map(move |site| (id, site)));
        let values: Vec<_> = sites.map(|(id, &(start, len))| DeployValue { id, start, len }).collect();
        let artifact = Artifact::from_bytecode(&code, &functions, &values, &Options::default()).unwrap();
        compiled += 1;
        programs.extend(candidates.filter_map(|(hash, deployed)| Some((*hash, artifact.bind(deployed).ok()?))));
    }
    (programs, compiled)
}
