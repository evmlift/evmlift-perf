#!/usr/bin/env python3
"""report.py FILE.json: writes the page FILE.html again. bench.py writes both.

`input` in the JSON file is what is needed to repeat the measurement. In `results`, `ms` has the time for all transactions,
of every process in every round, and `transaction_ns` the median time of every transaction, in the order of the batch.
"""

import json
import os
import random
import re
import statistics
import sys
from datetime import date
from html import escape

NAMES = {
    "revm": "revm",
    "guillotine": "Guillotine",
    "guillotine-jit": "Guillotine JIT",
    "evm2": "evm2",
    "evm2-jit": "evm2 JIT",
    "revm+evmlift": "revm + evmlift",
    "guillotine+evmlift": "Guillotine + evmlift",
    "evm2+evmlift": "evm2 + evmlift",
}
PROJECTS = {
    "revm": ("revm", "EVM in Rust, used by Reth and Foundry"),
    "guillotine": ("Guillotine", "EVM in Zig, with its own JIT"),
    "evm2": ("evm2", "EVM in Rust, with its own JIT, which uses LLVM"),
    "evmlift": ("evmlift", "JIT compiler for deployed contracts, to be used in an EVM"),
}


def mark(number):
    return f'<sup><a href="#note-{number}">{number}</a></sup>'


KINDS = {"lift": f"with evmlift{mark(1)}", "jit": "own JIT", "interpreter": "interpreter only"}


def kind(engine):
    return "lift" if engine.endswith("+evmlift") else "jit" if engine.endswith("-jit") else "interpreter"


def round_medians(result):
    return [statistics.median(ms) for ms in zip(*result["ms"])]


def evaluate(results):
    """The results with the statistics of every engine, sorted, the fastest first."""
    draw = random.Random(0)  # so that the same times always give the same report
    revm = round_medians(results["revm"])
    draws = [draw.choices(range(len(revm)), k=len(revm)) for _ in range(4000)]
    evaluated = {}
    for name, result in results.items():
        rounds = round_medians(result)
        # For the interval, rounds are drawn at random.
        drawn = sorted(sum(revm[r] for r in d) / sum(rounds[r] for r in d) for d in draws)
        every = [ms for process in result["ms"] for ms in process]
        speeds = transaction_speeds(results, name)
        statistic = {
            "min_ms": min(every),
            "p50_ms": statistics.median(every),
            "max_ms": max(every),
            "speed": sum(revm) / sum(rounds),
            "speed_interval_95": [drawn[100], drawn[-101]],
            "median_transaction_speed": statistics.median(speeds),
            "transactions_faster_than_revm": sum(speed > 1 for speed in speeds),
        }
        evaluated[name] = statistic | {key: value for key, value in result.items() if key not in statistic}
    return dict(sorted(evaluated.items(), key=lambda item: -item[1]["speed"]))


def transaction_speeds(results, name):
    """Against revm, the slowest first."""
    return sorted(a / b for a, b in zip(results["revm"]["transaction_ns"], results[name]["transaction_ns"]))


def conditions(input):
    m, how = input["machine"], input["measurement"]
    machine = f"{m['name']}: " if m["name"] else ""
    machine += f"{m['cpu']}, {m['cores']} cores, SMT {'on' if m['smt'] else 'off'}, {m['memory_gib']} GiB, {m['os']}"
    rounds = f"{how['processes']} processes of every engine, {how['rounds']} rounds"
    reserved = " reserved for the measurement" * (how["core_isolated"] and how["realtime_priority"])
    return f"{machine}. {rounds}, in random order, on one core{reserved}. Measured on {input['date']}"


def tree(source, path=""):
    return f"{source['url']}/tree/{source['commit']}{path}"


def measured_projects(input):
    engines = input["measurement"]["engines"]
    return {key: p for key, p in input["projects"].items() if any(key in engine for engine in engines)}


def projects_table(input):
    projects = measured_projects(input)
    rows = "".join(
        f"""<tr><td><a href="{p['url']}">{PROJECTS[key][0]}</a></td><td>{PROJECTS[key][1]}</td><td>{p['version']}</td>
<td><a href="{tree(p)}">{p['commit'][:7]}</a>{' + patch' * p['patched']}</td></tr>"""
        for key, p in projects.items()
    )
    patches = f"""<p>The <a href="{tree(input['tooling'], '/patches')}">patches</a> only connect evmlift and the benchmark.</p>"""
    return f"""<section class="projects"><h2>What was measured</h2>
<div class="scroll"><table><thead><tr><th>project</th><th></th><th>version</th><th>commit</th></tr></thead>
<tbody>{rows}</tbody></table></div>
{patches * any(p["patched"] for p in projects.values())}</section>"""


def table(input, results):
    header = ["engine", "min (ms)", "p50 (ms)", "max (ms)", "speed vs. revm [95%]", "median transaction vs. revm"]
    header += ["transactions faster than revm", "CPU time to start and check", "match with the chain"]
    count = input["corpus"]["count"]
    rows = [
        [
            NAMES[name],
            *(f"{r[key]:.1f}" for key in ("min_ms", "p50_ms", "max_ms")),
            f"{r['speed']:.2f}x [{r['speed_interval_95'][0]:.2f}, {r['speed_interval_95'][1]:.2f}]",
            f"{r['median_transaction_speed']:.2f}x",
            f"{r['transactions_faster_than_revm'] / count:.1%}",
            f"{r['start_cpu_seconds']:.0f} s",
            f"{r['matching']} of {count}",
        ]
        for name, r in results.items()
    ]
    return header, rows


def row(name, marks, tip, value=""):
    """A line of a chart. `tip` is what pointing at it or focusing it shows."""
    value = f'<span class="value">{value}</span>' if value else ""
    return (
        f'<div class="row" tabindex="0" data-tip="{escape(tip)}"><span class="name">{escape(name)}</span>'
        f'<span class="plot">{marks}</span>{value}</div>'
    )


def axis(ticks, place):
    labels = "".join(f'<span style="left:{place(value):.2f}%">{label}</span>' for value, label in ticks)
    return f'<div class="row axis"><span class="name"></span><span class="plot">{labels}</span></div>'


def grid(ticks, place):
    return "".join(f'<i class="grid" style="left:{place(value):.2f}%"></i>' for value, _ in ticks)


def legend(kinds):
    keys = "".join(f'<span><i class="key {k}"></i>{name}</span>' for k, name in KINDS.items() if k in kinds)
    return f'<div class="legend">{keys}</div>'


def speed_chart(results):
    fastest = max(e["speed"] for e in results.values())
    rows = ""
    for name, e in results.items():
        low, high = e["speed_interval_95"]
        tip = f"{e['speed']:.2f}x revm, 95% interval {low:.2f} to {high:.2f}\n{e['p50_ms']:.1f} ms for all transactions"
        bar = f'<i class="bar {kind(name)}" style="width:{e["speed"] / fastest * 100:.2f}%"></i>'
        rows += row(NAMES[name], bar, tip, f"{e['speed']:.2f}x")
    return legend({kind(name) for name in results}) + f'<div class="bars">{rows}</div>'


def pairs_chart(results):
    """What an interpreter gains from evmlift, next to what it gains from its own JIT."""
    pairs = [name for name in results if name + "+evmlift" in results]
    if not pairs:
        return ""
    groups = {name: [n for n in (name, name + "-jit", name + "+evmlift") if n in results] for name in pairs}
    ms = [results[n]["p50_ms"] for group in groups.values() for n in group]
    low, high = min(ms) // 100 * 100, -(-max(ms) // 100) * 100
    place = lambda value: (value - low) / (high - low) * 100
    ticks = [(value, f"{value:.0f} ms") for value in range(int(low), int(high) + 1, 100)]
    rows = ""
    for name in sorted(pairs, key=lambda name: -results[name]["p50_ms"]):
        places = [place(results[n]["p50_ms"]) for n in groups[name]]
        marks = grid(ticks, place)
        marks += f'<i class="link" style="left:{min(places):.2f}%;width:{max(places) - min(places):.2f}%"></i>'
        marks += "".join(f'<i class="dot {kind(n)}" style="left:{at:.2f}%"></i>' for n, at in zip(groups[name], places))
        tip = "\n".join(f"{results[n]['p50_ms']:.1f} ms  {NAMES[n]}" for n in groups[name])
        gain = results[name + "+evmlift"]["speed"] / results[name]["speed"]
        rows += row(NAMES[name], marks, tip, f"{gain:.2f}x")
    kinds = {kind(n) for group in groups.values() for n in group}
    return f"""<section><h2>What evmlift adds to each interpreter</h2>
<p>Time for all transactions, further left is faster. The number is the speedup from adding evmlift.</p>
{legend(kinds)}<div class="dots">{rows}{axis(ticks, place)}</div></section>"""


def spread_chart(results):
    others = {name: transaction_speeds(results, name) for name in results if name != "revm"}
    if not others:
        return ""
    at = lambda speeds, share: speeds[int(share * (len(speeds) - 1))]
    end = max(at(speeds, 0.95) for speeds in others.values())
    place = lambda value: value / end * 100
    ticks = [(value, f"{value}x") for value in range(int(end) + 1)]
    rows = ""
    for name, speeds in others.items():
        p5, p25, p50, p75, p95 = (at(speeds, share) for share in (0.05, 0.25, 0.5, 0.75, 0.95))
        marks = grid(ticks, place) + f'<i class="revm-line" style="left:{place(1):.2f}%"></i>'
        for part, a, b in (("range", p5, p95), ("half", p25, p75)):
            marks += f'<i class="{part} {kind(name)}" style="left:{place(a):.2f}%;width:{place(b) - place(a):.2f}%"></i>'
        marks += f'<i class="dot {kind(name)}" style="left:{place(p50):.2f}%"></i>'
        tip = f"{p50:.2f}x  median\n{p25:.2f}x to {p75:.2f}x  middle half\n{p5:.2f}x to {p95:.2f}x  middle 90%"
        rows += row(NAMES[name], marks, tip)
    return f"""<section><h2>Single transactions against revm</h2>
<p>Dot: median transaction. Thick line: the middle half of all transactions. Thin line: the middle 90%. Dashed: revm,
1x.</p>
{legend({kind(name) for name in others})}<div class="dots spread">{rows}{axis(ticks, place)}</div></section>"""


def html(path, input, results):
    best, winner = next(iter(results.items()))
    corpus, count = input["corpus"], input["corpus"]["count"]
    winners = [min(zip(times, results))[1] for times in zip(*(r["transaction_ns"] for r in results.values()))]
    wins = sum(kind(name) == "lift" if kind(best) == "lift" else name == best for name in winners)
    lift = mark(1) if kind(best) == "lift" else ""
    coverage = next((r["native_calls"] / r["calls"] for n, r in results.items() if kind(n) == "lift" and r["calls"]), None)
    notes = LIFT_NOTE if any(kind(name) == "lift" for name in results) else ""
    first, last = (date.fromisoformat(day).strftime("%B %Y") for day in corpus["days"])
    notes += f"""<p id="note-2"><sup>2</sup> <b>Fastest</b> is the engine with the least time to execute all {count:,} transactions, one after
the other. Compiling and reading the transactions do not count. When the clock starts, every engine has the state in its
own in-memory database, and an EVM that it has used before.</p>
<p><b>Test environment.</b> {escape(conditions(input))}.</p>
<p><b>Reproduce.</b> <a href="{path}.json">{path}.json</a> has the input and the results of this report. The input includes the
commit of <a href="{tree(input['tooling'])}">evmlift-perf</a> that measures it again.</p>
<p id="note-3"><sup>3</sup> <b>Transactions:</b> the batch <a href="{tree(corpus, '/' + corpus['transactions'])}">{corpus['transactions'].split('/')[-1]}</a>
of evmlift's transaction corpus, from blocks {corpus['blocks'][0]:,} to {corpus['blocks'][1]:,} ({first} to {last}). Status, gas, logs and
all changes of the state are compared with the chain.</p>
<p><b>This is not an average of mainnet.</b> The batch is spread evenly over contracts whose source code was at
hand when it was made, and every transaction in it calls at least one of them.</p>"""
    not_all = ""
    if lift and coverage:
        not_all = mark(4)
        notes += f"""<p id="note-4"><sup>4</sup> <b>Not on all of them.</b> evmlift compiles from the deployed bytecode, and refuses what
it cannot translate exactly. Here, {coverage:.1%} of the calls run in its native code, and the interpreter runs the others.</p>"""
    links = {PROJECTS[key][0]: f'<a href="{p["url"]}">{PROJECTS[key][0]}</a>' for key, p in measured_projects(input).items()}
    headline = re.sub("|".join(links), lambda match: links[match[0]], NAMES[best])
    header, rows = table(input, results)
    cells = lambda tag, columns: "".join(f"<{tag}>{escape(column)}</{tag}>" for column in columns)
    body = "".join(f"<tr>{cells('td', columns)}</tr>" for columns in rows)
    return f"""<!DOCTYPE html>
<html lang="en">
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>EVM performance on mainnet transactions</title>
<style>{STYLE}</style>
<main>
<header>
<h1>{headline}{lift} is the fastest{mark(2)} of {len(results)} engines</h1>
<div class="hero">{winner['speed']:.2f}x<small>the speed of revm, on {count:,} Ethereum mainnet transactions{mark(3)}</small></div>
<p>{"An engine with evmlift" if lift else "It"} is the fastest on {wins:,} of the {count:,} transactions{not_all}.</p>
</header>
<section><h2>Speed against revm</h2>
<p>All transactions on one core, longer is faster.</p>
{speed_chart(results)}</section>
{projects_table(input)}
{pairs_chart(results)}
{spread_chart(results)}
<section><h2>All numbers</h2>
<div class="scroll"><table><thead><tr>{cells('th', header)}</tr></thead><tbody>{body}</tbody></table></div></section>
<section class="notes"><h2>Notes</h2>
{notes}</section>
</main>
<div id="tip" role="status" hidden></div>
<script>{SCRIPT}</script>
</html>
"""


LIFT_NOTE = """<p id="note-1"><sup>1</sup> <b>+ evmlift:</b> <a href="https://github.com/evmlift/evmlift">evmlift</a> is only a
compiler. It takes the place of an EVM's JIT and has no interpreter, so it cannot run alone: “Guillotine + evmlift” is
Guillotine with evmlift instead of its own JIT. It also uses evmlift's <code>ecrecover</code>. An engine without evmlift
uses its own.</p>
"""


STYLE = """
:root { color-scheme: light; --page: #f9f9f9; --surface: #ffffff; --ink: #191919; --ink-2: #666666; --grid: #e7e7e7;
  --axis: #c2c2c2; --lift: #257de0; --jit: #f47230; --interpreter: #8c8c8c; }
@media (prefers-color-scheme: dark) { :root { color-scheme: dark; --page: #0b0b0b; --surface: #191919; --ink: #efefef;
  --ink-2: #9c9c9c; --grid: #303030; --axis: #474747; --lift: #338ced; --jit: #e76624; --interpreter: #858585; } }
* { box-sizing: border-box; }
body { margin: 0; background: var(--page); color: var(--ink); font: 15px/1.5 system-ui, -apple-system, "Segoe UI", sans-serif; }
main { max-width: 860px; margin: 0 auto; padding: 32px 16px; }
h1 { font-size: 24px; line-height: 1.25; margin: 0; }
h2 { font-size: 17px; margin: 0; }
p { margin: 4px 0 0; color: var(--ink-2); }
.hero { font-size: 72px; font-weight: 650; line-height: 1.1; margin-top: 12px; }
.hero small { display: block; font-size: 17px; font-weight: 400; line-height: 1.5; }
section { background: var(--surface); border: 1px solid var(--grid); border-radius: 12px; padding: 20px; margin-top: 20px; }
.notes p { margin-top: 10px; font-size: 13px; }
.notes b { color: var(--ink); font-weight: 600; }
.notes a, .projects a, h1 a { color: inherit; text-decoration-thickness: 1px; text-underline-offset: 3px; }
h1 sup a { text-decoration: none; }
.projects table { width: 100%; }
.projects th, .projects td { text-align: left; padding-left: 0; }
.projects td:nth-child(2), .projects td:last-child { white-space: normal; }
.projects td { vertical-align: top; }
sup { line-height: 0; }
sup a { color: inherit; text-decoration: none; }
.legend { display: flex; flex-wrap: wrap; gap: 4px 16px; margin: 14px 0 8px; font-size: 13px; color: var(--ink-2); }
.key { display: inline-block; width: 10px; height: 10px; border-radius: 3px; margin-right: 6px; }
.lift { background: var(--lift); } .jit { background: var(--jit); } .interpreter { background: var(--interpreter); }
.row { display: grid; grid-template-columns: 160px 1fr; align-items: center; gap: 12px; min-height: 34px; border-radius: 6px; }
.row:not(.axis):hover, .row:focus-visible { background: var(--page); outline: none; }
.row:focus-visible { box-shadow: 0 0 0 2px var(--lift); }
.plot { position: relative; height: 34px; }
.value { font-weight: 600; font-variant-numeric: tabular-nums; }
.bars .row, .dots .row:has(.value) { grid-template-columns: 160px 1fr 48px; }
.dots:not(.spread) .axis { grid-template-columns: 160px 1fr 48px; }
.bar { position: absolute; left: 0; top: 7px; height: 20px; border-radius: 0 4px 4px 0; }
.bars .plot { border-left: 1px solid var(--axis); }
.grid { position: absolute; top: 0; bottom: 0; width: 1px; background: var(--grid); }
.link { position: absolute; top: 16px; height: 2px; background: var(--axis); }
.dot { position: absolute; top: 10px; width: 14px; height: 14px; margin-left: -7px; border-radius: 50%; border: 2px solid var(--surface); }
.range { position: absolute; top: 16px; height: 2px; }
.half { position: absolute; top: 13px; height: 8px; border-radius: 4px; opacity: 0.45; }
.revm-line { position: absolute; top: 0; bottom: 0; border-left: 1.5px dashed var(--ink-2); }
.dots .plot { margin: 0 8px; }
.axis { min-height: 22px; }
.axis .plot { height: 22px; font-size: 12px; color: var(--ink-2); }
.axis .plot span { position: absolute; transform: translateX(-50%); white-space: nowrap; }
.scroll { overflow-x: auto; margin-top: 12px; }
table { border-collapse: collapse; font-size: 13px; font-variant-numeric: tabular-nums; }
th, td { text-align: right; padding: 6px 10px; border-bottom: 1px solid var(--grid); }
th { color: var(--ink-2); font-weight: 500; vertical-align: bottom; }
th:first-child, td:first-child { text-align: left; padding-left: 0; }
td { white-space: nowrap; }
#tip { position: fixed; z-index: 1; padding: 8px 10px; border-radius: 8px; background: var(--ink); color: var(--surface);
  font-size: 13px; white-space: pre; pointer-events: none; }
@media (max-width: 560px) {
  .row, .bars .row, .dots .row:has(.value), .dots:not(.spread) .axis { grid-template-columns: 1fr 48px; gap: 0 8px; }
  .spread .row { grid-template-columns: 1fr; }
  .name { grid-column: 1 / -1; font-size: 13px; margin-top: 6px; }
  .plot, .bar { height: 24px; } .bar { top: 2px; height: 20px; }
  .link, .range { top: 11px; } .dot { top: 5px; } .half { top: 8px; }
  .axis .name { display: none; }
}
"""

SCRIPT = """
const tip = document.getElementById("tip");
function show(row, x, y) {
  tip.textContent = row.dataset.tip;
  tip.hidden = false;
  tip.style.left = Math.max(8, Math.min(x + 14, innerWidth - tip.offsetWidth - 8)) + "px";
  tip.style.top = (y + 14 + tip.offsetHeight > innerHeight ? y - tip.offsetHeight - 14 : y + 14) + "px";
}
for (const row of document.querySelectorAll("[data-tip]")) {
  row.addEventListener("pointermove", (event) => show(row, event.clientX, event.clientY));
  row.addEventListener("pointerleave", () => (tip.hidden = true));
  row.addEventListener("focus", () => { const box = row.getBoundingClientRect(); show(row, box.left, box.bottom - 14); });
  row.addEventListener("blur", () => (tip.hidden = true));
}
"""


def write(path, report):
    """Writes PATH.json and PATH.html."""
    report["results"] = evaluate(report["results"])
    # Indented, but every list of numbers on one line.
    text = re.sub(r"\[[\s\d.,]+\]", lambda numbers: " ".join(numbers[0].split()), json.dumps(report, indent=2))
    for ending, content in (("json", text + "\n"), ("html", html(os.path.basename(path), **report))):
        with open(f"{path}.{ending}", "w") as file:
            file.write(content)
    header, rows = table(**report)
    lines = [f"| {' | '.join(columns)} |" for columns in [header, ["---"] * len(header)] + rows]
    print("\n".join([f"{conditions(report['input'])}.", "", *lines, "", f"{path}.html", f"{path}.json"]))


if __name__ == "__main__":
    if len(sys.argv) != 2 or not sys.argv[1].endswith(".json"):
        raise SystemExit(__doc__)
    with open(sys.argv[1]) as file:
        write(sys.argv[1].removesuffix(".json"), json.load(file))
