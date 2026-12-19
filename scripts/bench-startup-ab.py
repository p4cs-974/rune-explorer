#!/usr/bin/env python3
"""bench-startup-ab.py ROUNDS PATH LABEL=BINARY...

Times the startup of several builds launch by launch, in an order that rotates each round, so
that what the machine is doing falls on all of them alike. Runs of one build after another can
differ by 4 ms with the same binary: give one binary twice as a control. Windows open inactive,
settings are a new empty folder. Some of
the window must show, or macOS holds its frames back for seconds: RUNE_EXPLORER_WINDOW_AT="x,y"
moves it. Waits while cargo or rustc runs. Drops the first two rounds and
writes every launch to bench/results/startup-ab-<timestamp>.json.
"""
import os
import re
import subprocess
import sys
import tempfile
import time
from pathlib import Path

import bench_meta

root = bench_meta.repo_root(__file__)
rounds, folder = int(sys.argv[1]), sys.argv[2]
builds = dict(arg.split("=", 1) for arg in sys.argv[3:])
started = bench_meta.utc_now()
at = os.environ.get("RUNE_EXPLORER_WINDOW_AT", "0,200")


def compiling():
    return any(subprocess.run(["pgrep", "-x", p], capture_output=True).returncode == 0
               for p in ("rustc", "cargo"))


runs = []
with tempfile.TemporaryDirectory() as prefs:
    env = os.environ | {
        "RUNE_PREFS_DIR": prefs, "RUNE_EXPLORER_BENCH": "1", "RUNE_EXPLORER_BENCH_EXIT": "1",
        "RUNE_EXPLORER_BENCH_INACTIVE": "1", "RUNE_EXPLORER_WINDOW_AT": at}
    for i in range(rounds + 2):
        labels = list(builds)
        for label in labels[i % len(labels):] + labels[:i % len(labels)]:
            while compiling():
                time.sleep(2)
            time.sleep(0.3)
            err = subprocess.run([builds[label], folder], env=env, stderr=subprocess.PIPE, text=True).stderr
            took = {k: float(re.search(k + r"=([\d.]+)", err)[1]) for k in ("first_frame_ms", "loaded_ms")}
            runs.append({"build": label, "round": i, "warmup": i < 2, **took})

summary = {}
for label in builds:
    kept = [r for r in runs if r["build"] == label and not r["warmup"]]
    summary[label] = {k: bench_meta.summary_stats([r[k] for r in kept]) for k in ("first_frame_ms", "loaded_ms")}
    print(label, summary[label])

out = bench_meta.results_dir(root)
stem = bench_meta.unique_stem(out, "startup-ab", started)
bench_meta.write_json(out / f"{stem}.json", {
    "benchmark": "startup-ab",
    "timestamp": bench_meta.iso_utc(started),
    "git": bench_meta.collect_git(root),
    "machine": bench_meta.collect_machine(),
    "window_at": at,
    "folder": bench_meta.sanitize_path(root, folder),
    "builds": {label: {"bytes": os.path.getsize(b), "sha256": bench_meta._sha256_file(Path(b))} for label, b in builds.items()},
    "summary": summary,
    "runs": runs,
})
