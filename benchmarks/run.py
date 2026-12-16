#!/usr/bin/env python3
"""Compares fuzztally with ffuf and feroxbuster against the ground-truth server.

Every scenario is a folder on the test server (tests/support/mod.rs) with a known set of
real pages. Each tool gets the same wordlist, 20 threads, and a freshly started server, so
counters (rate limits, dropped connections) start from zero. The harness measures what
each tool reports against that known truth, plus the requests the server saw and the time.

    cargo build --release --example ground_truth
    cargo build --release
    python benchmarks/run.py --ffuf PATH --ferox PATH [--runs 5]

Standard library only. Writes benchmarks/results.json and benchmarks/RESULTS.md.
"""
import argparse
import json
import os
import random
import re
import statistics
import subprocess
import sys
import tempfile
import time
import urllib.request
from urllib.parse import urlparse

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(HERE)
EXE = ".exe" if os.name == "nt" else ""

# Words that a real wordlist would have and that do not exist on the server.
DECOYS = """index login backup config test old images css js static uploads private secret dev
staging wp-admin server-status .git .env robots.txt api v1 v2 status health metrics debug tmp
data files docs readme.txt panel2 user account logout""".split()

PLAIN_REAL = ["known1", "known2"]

# name, folder, real words, extra server flags, extra decoy-free note
SCENARIOS = [
    ("403 everywhere, plus a real page with the same line count", "/a387/", ["panel"], []),
    ("soft 404: 200 page with timestamp and reflected word", "/soft/", ["admin"], []),
    ("JSON API, error bodies change every request", "/api/", ["users"], []),
    ("case-insensitive folder", "/ci/", ["admin"], []),
    ("wildcard folder (nothing real)", "/wild/", [], []),
    ("first 2 requests per path dropped", "/flaky/", ["found"], []),
    ("429 rate-limit window mid-scan", "/limit/", ["hit"], ["--limit-after", "20", "--limit-for", "15"]),
    ("block page (200) mid-scan", "/block/", ["hit"], ["--block-after", "30", "--block-for", "10"]),
    ("folder redirect, no recursion", "/rec/", ["docs"], []),
    ("speed: 5,000 words, plain 404 site", "/plain/", PLAIN_REAL, []),
]


def plain_words():
    rnd = random.Random(7)
    seen, out = set(), []
    while len(out) < 5000:
        w = "".join(rnd.choice("abcdefghijklmnopqrstuvwxyz0123456789-") for _ in range(rnd.randint(3, 12)))
        if w not in seen and w not in PLAIN_REAL:
            seen.add(w)
            out.append(w)
    return out


def norm_path(url, folder):
    p = urlparse(url).path.rstrip("/") or "/"
    return None if p == folder.rstrip("/") else p


class Server:
    def __init__(self, exe, flags):
        self.proc = subprocess.Popen([exe, *flags], stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True)
        self.addr = self.proc.stdout.readline().strip()
        if not self.addr:
            raise RuntimeError("the test server did not start")

    def requests(self):
        return int(urllib.request.urlopen(f"http://{self.addr}/__stats", timeout=10).read())

    def stop(self):
        self.proc.kill()
        self.proc.wait()


def parse_fuzztally(out_file, folder, text, code):
    doc = json.load(open(out_file, encoding="utf-8"))
    found = {norm_path(r["url"], folder) for r in doc["results"]}
    return found - {None}, (code == 2 or "stopped:" in text)


def parse_ffuf(out_file, folder, text, code):
    doc = json.load(open(out_file, encoding="utf-8"))
    found = {norm_path(r["url"], folder) for r in doc["results"]}
    errors = [int(n) for n in re.findall(r"Errors: (\d+)", text)]
    return found - {None}, bool(errors) and max(errors) > 0


def parse_ferox(out_file, folder, text, code):
    found, errors = set(), None
    for line in open(out_file, encoding="utf-8", errors="replace"):
        line = line.strip()
        if not line.startswith("{"):
            continue
        r = json.loads(line)
        if r.get("type") == "response":
            found.add(norm_path(r["url"], folder))
        elif r.get("type") == "statistics":
            # feroxbuster's JSON output ends with a statistics record that counts errors
            errors = r.get("errors")
    return found - {None}, (None if errors is None else errors > 0)


def tools(args):
    ft = os.path.join(ROOT, "target", "release", "fuzztally" + EXE)
    t = [("fuzztally", lambda addr, folder, wl, out: [ft, "-u", f"http://{addr}{folder}TALLY", "-w", wl, "-t", "20", "-o", out], parse_fuzztally)]
    if args.ffuf:
        base = lambda extra: (lambda addr, folder, wl, out: [args.ffuf, "-u", f"http://{addr}{folder}FUZZ", "-w", wl, "-t", "20", "-of", "json", "-o", out, "-noninteractive", *extra])
        t.append(("ffuf (default)", base([]), parse_ffuf))
        t.append(("ffuf -ac", base(["-ac"]), parse_ffuf))
    if args.ferox:
        t.append(("feroxbuster", lambda addr, folder, wl, out: [args.ferox, "-u", f"http://{addr}{folder}", "-w", wl, "-t", "20", "-n", "--json", "-o", out, "--no-state"], parse_ferox))
    return t


def run_once(args, tool, scenario, runs_dir):
    name, folder, real, flags = scenario
    truth = {folder + w for w in real}
    words = (plain_words() + real) if folder == "/plain/" else (DECOYS + real)
    wl = os.path.join(runs_dir, "words.txt")
    open(wl, "w", encoding="utf-8").write("\n".join(words) + "\n")
    out = os.path.join(runs_dir, "out.txt")
    if os.path.exists(out):
        os.remove(out)
    server = Server(os.path.join(ROOT, "target", "release", "examples", "ground_truth" + EXE), flags)
    try:
        label, build, parse = tool
        cmd = build(server.addr, folder, wl, out)
        started = time.time()
        try:
            p = subprocess.run(cmd, cwd=runs_dir, capture_output=True, timeout=args.timeout, stdin=subprocess.DEVNULL)
            text = (p.stdout + b"\n" + p.stderr).decode("utf-8", "replace")
            code = p.returncode
        except subprocess.TimeoutExpired:
            return {"timeout": True}
        seconds = time.time() - started
        requests = server.requests()
        try:
            found, warned = parse(out, folder, text, code)
        except (OSError, ValueError, KeyError) as e:
            return {"error": f"could not read the tool's output: {e}"}
        # only the folder under test counts: feroxbuster also follows robots.txt to real
        # pages elsewhere on the server, which are not wrong answers
        found = {p for p in found if p.startswith(folder)}
        missed = sorted(truth - found)
        extra = sorted(found - truth)
        return {
            "found": sorted(found), "missed": missed, "extra": extra,
            "exact": not missed and not extra, "warned": warned,
            "requests": requests, "seconds": seconds, "words": len(words),
        }
    finally:
        server.stop()


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--ffuf")
    ap.add_argument("--ferox")
    ap.add_argument("--runs", type=int, default=5)
    ap.add_argument("--timeout", type=int, default=300)
    ap.add_argument("--only", help="run only scenarios whose folder contains this text")
    ap.add_argument("--tools", help="run only these tools (comma separated, e.g. fuzztally) and keep the saved results of the others")
    args = ap.parse_args()
    results = []
    wanted = [t.strip() for t in args.tools.split(",")] if args.tools else None
    for sc in SCENARIOS:
        if args.only and args.only not in sc[1]:
            continue
        for tool in tools(args):
            if wanted and tool[0] not in wanted:
                continue
            runs = []
            for i in range(args.runs):
                with tempfile.TemporaryDirectory() as d:
                    r = run_once(args, tool, sc, d)
                runs.append(r)
                print(f"{sc[1]:9} {tool[0]:16} run {i + 1}: " + (
                    "TIMEOUT" if r.get("timeout") else r.get("error") or
                    f"{'exact' if r['exact'] else 'WRONG'} missed={r['missed']} extra={len(r['extra'])} req={r['requests']} {r['seconds']:.1f}s"), flush=True)
            results.append({"scenario": sc[0], "folder": sc[1], "tool": tool[0], "runs": runs})
    path = os.path.join(HERE, "results.json")
    if wanted:
        # keep the saved results of the tools that were not run, in the original order
        new = {(r["scenario"], r["tool"]): r for r in results}
        kept = json.load(open(path, encoding="utf-8"))
        results = [new.pop((r["scenario"], r["tool"]), r) for r in kept]
        results += list(new.values())
    json.dump(results, open(path, "w", encoding="utf-8"), indent=1)
    write_md(results, args.runs)


def write_md(results, n):
    lines = [
        "| Scenario | Tool | Exact answer | Real pages missed | False hits (worst run) | Wrong without a warning | Requests (median) | Seconds (median) |",
        "|---|---|---|---|---|---|---|---|",
    ]
    for r in results:
        ok = [x for x in r["runs"] if "exact" in x]
        if not ok:
            lines.append(f"| {r['scenario']} | {r['tool']} | no result | | | | | |")
            continue
        exact = sum(x["exact"] for x in ok)
        missed = sum(len(x["missed"]) for x in ok)
        worst_extra = max(len(x["extra"]) for x in ok)
        wrong = [x for x in ok if not x["exact"]]
        if wrong and all(x["warned"] is None for x in wrong):
            silent = "not measurable"
        elif wrong:
            silent = str(sum(1 for x in wrong if not x["warned"]))
        else:
            silent = "0"
        lines.append(
            f"| {r['scenario']} | {r['tool']} | {exact} of {len(ok)} | {missed} | {worst_extra} | {silent} | "
            f"{int(statistics.median(x['requests'] for x in ok)):,} | {statistics.median(x['seconds'] for x in ok):.1f} |"
        )
    open(os.path.join(HERE, "RESULTS.md"), "w", encoding="utf-8").write("\n".join(lines) + "\n")
    print("\n".join(lines))


if __name__ == "__main__":
    sys.exit(main())
