# evmlift-perf

Compares [evmlift](https://github.com/evmlift/evmlift) with other EVMs on real transactions, and runs it inside of
three of them.

**[Full report, with charts](https://evmlift.github.io/evmlift-perf/2026-12-28.html)**, and [its input and results as JSON](reports/2026-12-28.json)

| engine | min (ms) | p50 (ms) | max (ms) | speed against revm |
|---|---|---|---|---|
| **guillotine + evmlift** | 222.0 | 226.4 | 236.1 | 2.39x |
| evm2-jit | 261.4 | 264.1 | 269.5 | 2.05x |
| guillotine-jit | 272.4 | 277.0 | 285.1 | 1.95x |
| **evm2 + evmlift** | 282.6 | 284.6 | 290.2 | 1.90x |
| **revm + evmlift** | 315.8 | 319.4 | 325.9 | 1.69x |
| guillotine | 321.9 | 327.6 | 343.2 | 1.65x |
| evm2 | 428.6 | 433.7 | 445.0 | 1.25x |
| revm | 535.3 | 541.8 | 549.2 | 1.00x |

Measured with `setup.sh` and `bench.py` on Google Cloud, instance type c4d-standard-8: AMD EPYC 9B45 (Zen 5), 4 cores,
SMT off, 30 GiB, Debian 13. The engines were built on another Zen 5 CPU. 3 processes of every engine, 40 runs each, on a
core reserved for them. All engines match the chain on all 2,000 transactions.

- **Transactions:** the batch [2026-12][batch] of evmlift's transaction corpus: 2,000 transactions of Ethereum mainnet,
  each executed on the state that it had on the chain. Status, gas, logs and all changes of the state must be those of
  the chain.
- **Not an average of mainnet:** the batch is spread evenly over contracts that evmlift can compile, and every transaction
  in it calls at least one of them.
- **Time:** whole transactions, all 2,000 on one core. Reading them, creating an EVM for each and compiling ahead are not
  included.
- **Same conditions:** all engines are built for the instruction set of the CPU. Those in Rust have the same compiler and
  profile. One session measures all of them, in turns and in random order.

## What the engines are

| engine | |
|---|---|
| revm | interpreter of [revm](https://github.com/bluealloy/revm) 42.0.1 ([fbb0028][revm]), an EVM in Rust |
| guillotine | interpreter of [Guillotine](https://github.com/evmts/guillotine) 0.1.1 ([a6b1e0c][guillotine]), an EVM in Zig |
| guillotine-jit | its JIT, set to compile every contract on its first call |
| evm2 | interpreter of [evm2](https://github.com/alloy-rs/evm2) 1.0.0 ([6ebb434][evm2]), an EVM in Rust |
| evm2-jit | its LLVM JIT, with all contracts compiled ahead |
| … + evmlift | the interpreter, with [evmlift](https://github.com/evmlift/evmlift) 0.1.0 ([f5384cc][evmlift]) in place of the engine's own JIT |

evmlift is only a compiler and has no interpreter, so it cannot run alone. When a contract is called that evmlift has
compiled, its native code runs. All other contracts run in the engine's own interpreter. The engine also does everything
around them: transactions, state, precompiled contracts and the calls from one contract to another.

## Coverage

This is not a comparison of like with like. The JITs compile bytecode, and so nearly every contract: evm2's compiles
2,771. evmlift needs a contract's source code, compiled by solc with via-IR. Of the contracts in these transactions, its
corpus has that for 256. They get 43,956 of the 94,014 calls (47%). The other calls run in the interpreter, which is why
evmlift depends so much on what it is combined with.

## Reproduce

On x86-64 Linux, with git, curl, Python 3, [rustup](https://rustup.rs), a C toolchain, libunwind-dev, zlib and zstd:

```sh
git clone https://github.com/evmlift/evmlift-perf
cd evmlift-perf
./setup.sh         # fetches the engines, Zig and LLVM, and builds everything into bin/
sudo ./bench.py    # measures, and writes reports/<date>.html and reports/<date>.json
```

The JSON file has two parts. `input` is what is needed to repeat the measurement: the commits of this repository, of the
engines and of the transactions, the machine, and the number of rounds and processes. `results` has the times and all
statistics. The page is made from it, and `./report.py reports/<date>.json` makes it again.

`--machine` puts the name of the machine, such as a cloud's instance type, into the report. As root, the measured process
has precedence over all others on its core. `./bench.py evm2 evm2+evmlift` measures only some engines, always with revm,
and `./bench.py --help` shows the options. evm2's JIT takes about 14 minutes of CPU time to start, for each of its
processes.

## How evmlift is connected

- **revm:** the hybrid mode of evmlift's own benchmark, [`hybrid.rs`][hybrid]. `patches/evmlift.patch` does before the
  clock starts what is not the transaction: it fills revm's in-memory database and prepares the EVM.
- **evm2:** [`runner/evm2/src/native.rs`](runner/evm2/src/native.rs) implements evm2's `InterpreterRunner`, which evm2
  offers every call before it interprets it. evm2 itself is unchanged.
- **Guillotine:** [`runner/guillotine/evmlift_host.zig`](runner/guillotine/evmlift_host.zig), which reaches evmlift
  through the C interface in [`runner/guillotine-ffi`](runner/guillotine-ffi/src/lib.rs). `patches/guillotine.patch` adds
  the places where Guillotine looks for a compiled contract.

[revm]: https://github.com/bluealloy/revm/tree/fbb0028e10fac9ba97316463478bce1284fc0edd
[guillotine]: https://github.com/evmts/guillotine/tree/a6b1e0cc236735cf88be89c5827d227e7a1d86b4
[evm2]: https://github.com/alloy-rs/evm2/tree/6ebb43443d0c93853dd94d1b9cfd6a5ee6a97e69
[evmlift]: https://github.com/evmlift/evmlift/tree/f5384cc5fec745f160cfcb48ccb357054d19f302
[batch]: https://github.com/evmlift/evmlift/tree/f5384cc5fec745f160cfcb48ccb357054d19f302/corpus/transactions/2026-12
[hybrid]: https://github.com/evmlift/evmlift/blob/8a79766/crates/evmlift-bench/src/hybrid.rs
