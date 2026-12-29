#!/usr/bin/env python3
"""Executes the batch of transactions with every engine, and writes a report: a page and a JSON file.

Every engine gets some processes. They start one after the other, so that none disturbs the compiling of another, and
each checks the results of all transactions against the chain. Then all processes take turns on one core, in a new random
order every round. In a turn, a process executes all transactions once, while the others wait.
"""

import argparse
import json
import os
import platform
import queue
import random
import re
import statistics
import subprocess
import tempfile
import time
from concurrent.futures import ThreadPoolExecutor
from datetime import date

import report

BIN = os.path.join(os.path.dirname(os.path.abspath(__file__)), "bin")
RUNNERS = {
    "revm": ("runner-revm", "transactions"),
    "guillotine": ("runner-guillotine", "batch.bin"),
    "guillotine-jit": ("runner-guillotine", "batch.bin"),
    "evm2": ("runner-evm2", "transactions"),
    "evm2-jit": ("runner-evm2", "transactions"),
    "revm+evmlift": ("runner-revm", "transactions"),
    "guillotine+evmlift": ("runner-guillotine", "batch.bin"),
    "evm2+evmlift": ("runner-evm2", "transactions"),
}


class Process:
    def __init__(self, engine, core):
        runner, batch = RUNNERS[engine]
        command = ["taskset", "-c", str(core), f"{BIN}/{runner}", engine, f"{BIN}/{batch}"]
        self.process = subprocess.Popen(command, stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
        self.compiled = self.read("compiled ")
        self.read("ready")
        self.checked = self.ask("check", "match ")
        self.start_seconds = self.cpu_seconds()

    def read(self, prefix):
        """The rest of the next line that starts with `prefix`."""
        for line in self.process.stdout:
            if line.startswith(prefix):
                return line[len(prefix) :].strip()
            print(line, end="")
        raise SystemExit(f"{self.process.args} has ended")

    def ask(self, command, prefix):
        self.process.stdin.write(command + "\n")
        self.process.stdin.flush()
        return self.read(prefix)

    def cpu_seconds(self):
        fields = open(f"/proc/{self.process.pid}/stat").read().rsplit(")", 1)[1].split()
        return (int(fields[11]) + int(fields[12])) / os.sysconf("SC_CLK_TCK")

    def move_to(self, core):
        """Returns whether the process could also get precedence over everything else."""
        for thread in map(int, os.listdir(f"/proc/{self.process.pid}/task")):
            os.sched_setaffinity(thread, {core})
            try:
                os.sched_setscheduler(thread, os.SCHED_FIFO, os.sched_param(50))
            except PermissionError:
                return False
        return True


def read(file):
    with open(file) as file:
        return file.read().strip()


def machine(name):
    cores = {read(f"/sys/devices/system/cpu/cpu{n}/topology/core_cpus_list") for n in range(os.cpu_count())}
    return {
        "name": name,
        "cpu": re.search(r"model name\s*: (.*)", read("/proc/cpuinfo"))[1],
        "cores": len(cores),
        "smt": read("/sys/devices/system/cpu/smt/active") == "1",
        "memory_gib": int(re.search(r"MemTotal:\s*(\d+)", read("/proc/meminfo"))[1]) >> 20,
        "os": f"{platform.freedesktop_os_release()['PRETTY_NAME']}, Linux {platform.release()}",
    }


def is_isolated(core):
    """Whether the kernel keeps other processes away from the core."""
    for part in filter(None, read("/sys/devices/system/cpu/isolated").split(",")):
        first, _, last = part.partition("-")
        if int(first) <= core <= int(last or first):
            return True
    return False


def transaction_ns(processes, rounds):
    """Of every transaction, the median of all runs."""
    runs = []
    with tempfile.TemporaryDirectory() as dir:
        for p in processes:
            p.ask(f"write {dir}/ns", "written")
            runs += [list(map(int, line.split())) for line in read(f"{dir}/ns").splitlines()][-rounds:]
    return [statistics.median(ns) for ns in zip(*runs)]


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--rounds", type=int, default=40)
    parser.add_argument("--processes", type=int, default=3, help="of every engine")
    parser.add_argument("--core", type=int, default=max(os.sched_getaffinity(0)))
    parser.add_argument("--machine", default="", help="what the report calls it, such as a cloud's instance type")
    parser.add_argument("--out", default=f"reports/{date.today()}", help="the files get the endings .html and .json")
    parser.add_argument("engines", nargs="*", metavar="ENGINE", help=", ".join(RUNNERS))
    args = parser.parse_args()
    engines = args.engines or list(RUNNERS)
    if "revm" not in engines:
        engines.insert(0, "revm")  # what the others are compared with
    os.makedirs(os.path.dirname(os.path.abspath(args.out)), exist_ok=True)

    # Compiling is not measured, so all cores do it. evm2's JIT takes longest and goes first.
    cores = queue.Queue()
    for core in range(os.cpu_count()):
        cores.put(core)

    def start(key):
        core, begin = cores.get(), time.time()
        p = Process(key[0], core)
        cores.put(core)
        print(
            f"{key[0]} {key[1]}: {time.time() - begin:.0f} s to start and check, {p.start_seconds:.0f} s of CPU time, "
            f"compiled {p.compiled}, match {p.checked}",
            flush=True,
        )
        return p

    keys = [(engine, copy) for engine in engines for copy in range(args.processes)]
    keys.sort(key=lambda key: key[0] != "evm2-jit")
    with ThreadPoolExecutor(cores.qsize()) as pool:
        processes = dict(zip(keys, pool.map(start, keys)))
    realtime = all([p.move_to(args.core) for p in processes.values()])
    if not realtime:
        print("Without root, other processes can disturb the measurement.")

    times = {key: [] for key in processes}
    for round in range(-2, args.rounds):  # two to warm up
        for key in random.sample(list(processes), len(processes)):
            ns = int(processes[key].ask("run", "ns "))
            if round >= 0:
                times[key].append(ns / 1e6)

    input = {
        "date": date.today().isoformat(),
        **json.loads(read(f"{BIN}/input.json")),
        "machine": machine(args.machine),
        "measurement": {
            "engines": engines,
            "rounds": args.rounds,
            "processes": args.processes,
            "core": args.core,
            "core_isolated": is_isolated(args.core),
            "realtime_priority": realtime,
        },
    }
    results = {}
    for engine in engines:
        copies = [processes[engine, copy] for copy in range(args.processes)]
        checked = copies[0].checked
        matching, calls, native = re.fullmatch(r"(\d+) of \d+(?:, (\d+) calls)?(?:, (\d+) native)?", checked).groups()
        results[engine] = {
            "matching": int(matching),
            # Not every engine counts them.
            "calls": int(calls or 0) or None,
            "native_calls": int(native) if native else None,
            "start_cpu_seconds": copies[0].start_seconds,
            "ms": [times[engine, copy] for copy in range(args.processes)],
            "transaction_ns": transaction_ns(copies, args.rounds),
        }
    report.write(args.out, {"input": input, "results": results})


if __name__ == "__main__":
    main()
