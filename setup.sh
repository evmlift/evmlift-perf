#!/bin/bash
# Fetches the engines and their compilers, and builds everything into bin/. For x86-64 Linux. Needs git, curl, rustup, a
# C toolchain and the development files of libunwind (Debian: libunwind-dev), and 30 GB of disk space, mostly for LLVM.
set -euo pipefail
cd "$(dirname "$0")"

git submodule update --init --depth 1
for engine in evmlift guillotine; do
    git -C engines/$engine checkout -q .
    git -C engines/$engine apply ../../patches/$engine.patch
done
cp runner/guillotine/compare.zig engines/guillotine/bench/blocks/
cp runner/guillotine/evmlift_host.zig engines/guillotine/src/

# fetch NAME URL SHA256
fetch() {
    [ -e tools/$1 ] && return
    mkdir -p tools/$1.part
    curl -fL --retry 3 -o tools/$1.tar.xz "$2"
    echo "$3  tools/$1.tar.xz" | sha256sum -c
    tar xf tools/$1.tar.xz -C tools/$1.part --strip-components=1
    rm tools/$1.tar.xz
    mv tools/$1.part tools/$1
}
fetch zig https://ziglang.org/download/0.17.1/zig-x86_64-linux-0.17.1.tar.xz \
    3581863e3cbcfd0fce0efc682ce7e9e93da96668a977791d356a26d2a7e9b17a
fetch llvm https://github.com/llvm/llvm-project/releases/download/llvmorg-23.1.8/LLVM-23.1.8-Linux-X64.tar.xz \
    086f7f95f2273575072ad9adaabb5336eaa81ea3a9636543c08ef956de4e3d9e

export LLVM_SYS_231_PREFIX=$PWD/tools/llvm ZIG_GLOBAL_CACHE_DIR=$PWD/tools/zig-cache
mkdir -p bin
for crate in revm evm2 guillotine-ffi; do
    (cd runner/$crate && cargo build --release --locked)
done
cp runner/target/release/{runner-revm,runner-evm2,libevmlift_ffi.so} bin/
# Some of its precompiled contracts are in Rust, and it does not say for which version.
rustup toolchain install 1.100.1 --profile minimal --no-self-update
(cd engines/guillotine &&
    PATH=$PWD/../../tools/zig:$PATH RUSTUP_TOOLCHAIN=1.100.1 zig build bench-blocks-build -Doptimize=fast)
cp engines/guillotine/zig-out/bin/guillotine-bench-blocks bin/runner-guillotine

batch=corpus/transactions/2026-12
rm -rf bin/transactions bin/recipes
cp -r engines/evmlift/$batch bin/transactions
cp -r engines/evmlift/corpus/recipes bin/
bin/runner-revm export bin/transactions bin/batch.bin

# What the binaries and the transactions are, for the report.
python3 - $batch > bin/input.json <<'EOF'
import glob
import json
import os
import re
import subprocess
import sys
import tarfile
from datetime import datetime, timezone


def output(*command, dir="."):
    return subprocess.check_output(command, cwd=dir, text=True).strip()


# revm comes from crates.io, where every package names the commit that it was made of.
packages = json.loads(output("cargo", "metadata", "--format-version", "1", "--locked", dir="runner/revm"))["packages"]
revm = next(package for package in packages if package["name"] == "revm")
with open(os.path.dirname(revm["manifest_path"]) + "/.cargo_vcs_info.json") as file:
    commit = json.load(file)["git"]["sha1"]
projects = {"revm": {"version": revm["version"], "url": revm["repository"], "commit": commit, "patched": False}}

# The others name their version in a manifest. There are no tags, because the submodules are fetched without history.
manifests = {"guillotine": "build.zig.zon", "evm2": "Cargo.toml", "evmlift": "crates/evmlift/Cargo.toml"}
for name, manifest in manifests.items():
    with open(f"engines/{name}/{manifest}") as file:
        version = re.search(r'^ *\.?version = "(.*)"', file.read(), re.MULTILINE)[1]
    projects[name] = {
        "version": version,
        "url": output("git", "config", "-f", ".gitmodules", f"submodule.engines/{name}.url"),
        "commit": output("git", "rev-parse", "HEAD", dir=f"engines/{name}"),
        "patched": os.path.exists(f"patches/{name}.patch"),
    }

blocks = []
for path in glob.glob("bin/transactions/*.xz"):
    with tarfile.open(path) as archive:
        blocks += [json.load(archive.extractfile(member))["block"] for member in archive if member.isfile()]
numbers = [block["number"] for block in blocks]
days = [datetime.fromtimestamp(block["timestamp"], timezone.utc).date().isoformat() for block in blocks]
corpus = {
    "url": projects["evmlift"]["url"],
    "commit": projects["evmlift"]["commit"],
    "transactions": sys.argv[1],
    "recipes": "corpus/recipes",
    "count": len(blocks),
    "blocks": [min(numbers), max(numbers)],
    "days": [min(days), max(days)],
}
with open("/proc/cpuinfo") as file:
    cpu = re.search(r"model name\s*: (.*)", file.read())[1]
tooling = {"url": "https://github.com/evmlift/evmlift-perf", "commit": output("git", "rev-parse", "HEAD")}
print(json.dumps({"tooling": tooling, "projects": projects, "corpus": corpus, "built_on": cpu}, indent=2))
EOF
