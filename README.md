# evmlift-perf

Compares [evmlift](https://github.com/evmlift/evmlift) with other EVMs on real transactions, and runs it inside of
three of them.

**[Full report, with charts](https://evmlift.github.io/evmlift-perf/2026-12-31.html)**, and [its input and results as JSON](reports/2026-12-31.json)

| engine | min (ms) | p50 (ms) | max (ms) | speed against revm |
|---|---|---|---|---|
| **revm + evmlift** | 142.5 | 143.9 | 149.1 | 3.70x |
| **evm2 + evmlift** | 149.9 | 151.1 | 158.5 | 3.52x |
| **guillotine + evmlift** | 152.7 | 154.3 | 159.3 | 3.45x |
| evm2-jit | 232.8 | 235.6 | 244.1 | 2.26x |
| guillotine-jit | 267.1 | 272.7 | 289.5 | 1.95x |
| guillotine | 317.8 | 323.3 | 338.8 | 1.64x |
| evm2 | 403.2 | 405.2 | 409.2 | 1.31x |
| revm | 526.8 | 532.4 | 542.6 | 1.00x |

Measured with `setup.sh` and `bench.py` on Google Cloud, instance type c4d-standard-8: AMD EPYC 9B45 (Zen 5), 4 cores,
SMT off, 30 GiB, Debian 13. The engines were built on another Zen 5 CPU. 3 processes of every engine, 40 runs each, on a
core reserved for them. All engines match the chain on all 2,000 transactions.

- **Transactions:** the batch [2026-12][batch] of evmlift's transaction corpus: 2,000 transactions of Ethereum mainnet,
  each executed on the state that it had on the chain. Status, gas, logs and all changes of the state must be those of
  the chain.
- **Not an average of mainnet:** the batch is spread evenly over contracts whose source code was at hand when it was
  made, and every transaction in it calls at least one of them.
- **Time:** whole transactions, all 2,000 on one core. Reading them and compiling ahead are not included. When the clock
  starts, every engine has the state in its own in-memory database, and an EVM that it has used before. In the
  [report of 2026-12-28](https://evmlift.github.io/evmlift-perf/2026-12-28.html), only Guillotine had that, so revm and
  evm2 look slower there.
- **Only compare times within one report:** machines of the same type differ. The three interpreters are the same as in
  the [previous report](https://evmlift.github.io/evmlift-perf/2026-12-29.html), but take 4% to 8% less time here.
- **Same conditions:** all engines are built for the instruction set of the CPU. Those in Rust have the same compiler and
  profile. One session measures all of them, in turns and in random order.

## What the engines are

| engine | |
|---|---|
| revm | interpreter of [revm](https://github.com/bluealloy/revm) 42.0.1 ([fbb0028][revm]), an EVM in Rust |
| guillotine | interpreter of [Guillotine](https://github.com/evmts/guillotine) after 0.1.1 ([a6b1e0c][guillotine]), an EVM in Zig |
| guillotine-jit | its JIT, set to compile every contract on its first call |
| evm2 | interpreter of [evm2](https://github.com/alloy-rs/evm2) 1.0.0 ([6ebb434][evm2]), an EVM in Rust |
| evm2-jit | its LLVM JIT, with all contracts compiled ahead |
| … + evmlift | the interpreter, with [evmlift](https://github.com/evmlift/evmlift) after 0.3.0 ([f2a2ea2][evmlift], not released yet) in place of the engine's own JIT |

evmlift is only a compiler and has no interpreter, so it cannot run alone. When a contract is called that evmlift has
compiled, its native code runs. All other contracts run in the engine's own interpreter. The engine also does everything
around them: transactions, state, precompiled contracts and the calls from one contract to another. The exception is
`ecrecover`: with evmlift, an engine uses evmlift's, without it, its own.

## Coverage

evmlift compiles contracts from their deployed bytecode, as the JITs do. It refuses what it cannot translate exactly, and
the interpreter runs that. Of the 94,014 calls in these transactions, 93,284 (99.2%) run in evmlift's native code.
Deployments of one contract share it: 1,987 contracts are compiled for 2,734 different codes, which takes about
89 seconds of CPU time.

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

- **revm:** the hybrid mode of evmlift's own benchmark, [`hybrid.rs`][hybrid], which also puts evmlift's `ecrecover` in
  place of revm's. `patches/evmlift.patch` does before the clock starts what is not the transaction: it fills revm's
  in-memory database and prepares the EVM.
- **evm2:** [`runner/evm2/src/native.rs`](runner/evm2/src/native.rs) implements evm2's `InterpreterRunner`, which evm2
  offers every call before it interprets it, and its `Crypto`, for `ecrecover`. evm2 itself is unchanged.
- **Guillotine:** [`runner/guillotine/evmlift_host.zig`](runner/guillotine/evmlift_host.zig), which reaches evmlift
  through the C interface in [`runner/guillotine-ffi`](runner/guillotine-ffi/src/lib.rs). `patches/guillotine.patch` adds
  the places where Guillotine looks for a compiled contract, and where it runs `ecrecover`.

[revm]: https://github.com/bluealloy/revm/tree/fbb0028e10fac9ba97316463478bce1284fc0edd
[guillotine]: https://github.com/evmts/guillotine/tree/a6b1e0cc236735cf88be89c5827d227e7a1d86b4
[evm2]: https://github.com/alloy-rs/evm2/tree/6ebb43443d0c93853dd94d1b9cfd6a5ee6a97e69
[evmlift]: https://github.com/evmlift/evmlift/tree/f2a2ea2dbe534d05bf3157d6727f4677bf6147b6
[batch]: https://github.com/evmlift/evmlift/tree/f2a2ea2dbe534d05bf3157d6727f4677bf6147b6/corpus/transactions/2026-12
[hybrid]: https://github.com/evmlift/evmlift/blob/f2a2ea2/crates/evmlift-bench/src/hybrid.rs
