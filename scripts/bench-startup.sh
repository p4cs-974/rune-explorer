#!/usr/bin/env bash
# bench-startup.sh [N=20] [PATH]
# Runs target/release/rune-explorer N times sequentially (0.3 s apart) with
# RUNE_EXPLORER_BENCH=1 RUNE_EXPLORER_BENCH_EXIT=1, reads the app's `bench ...` stderr lines
# (first_frame_ms / loaded_ms from rune::process_age, plus `bench marks {json}` with Rune's
# launch marks), and prints min/p50/p95/max for each plus a wall-clock cross-check measured with
# python3 time.perf_counter around subprocess. Also writes the raw runs, marks, AppKit split and
# metadata to bench/results/startup-<timestamp>.json and a per-run CSV next to it.
# The first run is a warm-up and is discarded (not counted in the stats).
# PATH, when given, is passed as the binary's positional argument (Rune tolerates positional args
# and hands them to the app in rune::extra_args()).
set -euo pipefail

# Normal launch by default. RUNE_EXPLORER_BENCH_INACTIVE=1 opens an inactive accessory window,
# RUNE_EXPLORER_WINDOW_AT="x,y" places it and RUNE_EXPLORER_WINDOW_SIZE="w,h" sizes it; all are
# recorded in the result JSON.
export RUNE_EXPLORER_BENCH=1

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
exec python3 - "$ROOT" "$@" <<'PY'
import math
import os
import re
import subprocess
import sys
import time
from pathlib import Path

root = sys.argv[1]
argv = sys.argv[2:]

sys.path.insert(0, os.path.join(root, "scripts"))
import bench_meta

if argv and argv[0] in ("-h", "--help"):
    print("usage: bench-startup.sh [N=20] [PATH]", file=sys.stderr)
    sys.exit(0)

if len(argv) > 2:
    print("usage: bench-startup.sh [N=20] [PATH]", file=sys.stderr)
    sys.exit(2)

try:
    runs = int(argv[0]) if len(argv) >= 1 else 20
except ValueError:
    print(f"bench-startup: N must be an integer, got {argv[0]!r}", file=sys.stderr)
    sys.exit(2)
if runs < 2:
    print("bench-startup: N must be >= 2 (the first run is discarded as a warm-up)", file=sys.stderr)
    sys.exit(2)

path = argv[1] if len(argv) == 2 else None
if path is not None and not os.path.isdir(path):
    print(f"bench-startup: not a directory: {path}", file=sys.stderr)
    sys.exit(2)

binary = os.environ.get("RUNE_EXPLORER_BIN") or os.path.join(root, "target", "release", "rune-explorer")
if not (os.path.isfile(binary) and os.access(binary, os.X_OK)):
    print(
        f"bench-startup: {binary} not found; build it first with: cargo build --release",
        file=sys.stderr,
    )
    sys.exit(1)

cmd = [binary] + ([path] if path else [])
env = os.environ.copy()
env["RUNE_EXPLORER_BENCH"] = "1"
env["RUNE_EXPLORER_BENCH_EXIT"] = "1"

dt = bench_meta.utc_now()
features_env = os.environ.get("RUNE_EXPLORER_FEATURES")
features = (
    [f.strip() for f in features_env.split(",") if f.strip()]
    if features_env is not None
    else None
)

line_re = re.compile(r"^bench (first_frame_ms|loaded_ms)=([0-9.eE+-]+) rows=(\d+)\s*$")

first, loaded, wall, rows_first, rows_loaded = [], [], [], set(), set()
run_records = []
missing_marks_warned = False

for i in range(runs):
    t0 = time.perf_counter()
    proc = subprocess.Popen(cmd, env=env, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
    try:
        out, err = proc.communicate(timeout=30)
    except subprocess.TimeoutExpired:
        proc.kill()
        print(
            f"bench-startup: run {i + 1}/{runs} timed out after 30 s (missing RUNE_EXPLORER_BENCH/EXIT hooks?)",
            file=sys.stderr,
        )
        sys.exit(1)
    p = subprocess.CompletedProcess(cmd, proc.returncode, out, err)
    wall_ms = (time.perf_counter() - t0) * 1000.0
    found = {}
    for ln in p.stderr.splitlines():
        m = line_re.match(ln.strip())
        if m:
            found[m.group(1)] = (float(m.group(2)), int(m.group(3)))
    if p.returncode != 0 or "first_frame_ms" not in found or "loaded_ms" not in found:
        print(
            f"bench-startup: run {i + 1}/{runs} failed (exit {p.returncode}); stderr:\n"
            + p.stderr[-2000:],
            file=sys.stderr,
        )
        sys.exit(1)
    ff_ms, ff_rows = found["first_frame_ms"]
    ld_ms, ld_rows = found["loaded_ms"]
    marks_doc = bench_meta.extract_bench_marks(p.stderr)
    marks_ms = marks_doc.get("marks") if marks_doc else None
    if marks_ms is None and not missing_marks_warned:
        print(
            "bench-startup: binary printed no `bench marks {json}` line "
            "(old build?); marks and AppKit split will be null",
            file=sys.stderr,
        )
        missing_marks_warned = True
    split = bench_meta.appkit_split(marks_ms, ff_ms)
    record = {
        "run": i + 1,
        "warmup": i == 0,
        "first_frame_ms": ff_ms,
        "loaded_ms": ld_ms,
        "wall_ms": round(wall_ms, 3),
        "rows_first": ff_rows,
        "rows_loaded": ld_rows,
        "marks_ms": marks_ms,
        "metrics": marks_doc.get("metrics") if marks_doc else None,
        "notes": marks_doc.get("notes") if marks_doc else None,
        "appkit_split": split,
    }
    run_records.append(record)
    tag = "warm-up (discarded)" if i == 0 else f"measured {i}/{runs - 1}"
    rows_note = f"rows={ff_rows}" + (f"/{ld_rows}" if ld_rows != ff_rows else "")
    print(
        f"run {i + 1:>2}/{runs} [{tag}]: first_frame_ms={ff_ms:.2f} loaded_ms={ld_ms:.2f} "
        f"{rows_note} wall_ms={wall_ms:.2f}",
        flush=True,
    )
    if i == 0:
        if i + 1 < runs:
            time.sleep(0.3)
        continue
    first.append(ff_ms)
    loaded.append(ld_ms)
    wall.append(wall_ms)
    rows_first.add(ff_rows)
    rows_loaded.add(ld_rows)
    if i + 1 < runs:
        time.sleep(0.3)


def q(values, p):
    v = sorted(values)
    return v[min(len(v) - 1, max(0, math.ceil(p * len(v)) - 1))] if v else None


def table(rows):
    out = [f"{'metric':<16} {'min':>9} {'p50':>9} {'p95':>9} {'max':>9}"]
    for name, values in rows:
        out.append(
            f"{name:<16} {q(values, 0):>9.2f} {q(values, 0.5):>9.2f} "
            f"{q(values, 0.95):>9.2f} {max(values):>9.2f}"
        )
    return "\n".join(out)


print()
print(
    f"bench-startup: {runs} run(s), 1 warm-up discarded, {len(first)} measured; "
    f"binary={binary}; path={path or '$HOME (default)'}"
)
print(f"rows: first_frame={sorted(rows_first)} loaded={sorted(rows_loaded)}")
print("units: milliseconds; p50/p95 are nearest-rank")
print(table([("first_frame_ms", first), ("loaded_ms", loaded), ("wall_ms (cross-check)", wall)]))
print("note: first_frame_ms/loaded_ms come from rune::process_age via the app's stderr bench lines;")
print("      wall_ms is python3 time.perf_counter around the subprocess (includes exec/exit overhead).")

measured = [r for r in run_records if not r["warmup"]]
split_values = {
    key: [r["appkit_split"][key] for r in measured if r.get("appkit_split") is not None]
    for key in ("app_object_ms", "window_native_ms", "appkit_ms", "ours_ms")
}
summary = {
    "first_frame_ms": bench_meta.summary_stats(first),
    "loaded_ms": bench_meta.summary_stats(loaded),
    "wall_ms": bench_meta.summary_stats(wall),
    "rows": {"first_frame": sorted(rows_first), "loaded": sorted(rows_loaded)},
    "appkit_split": (
        {
            "definition": bench_meta.APPKIT_SPLIT_DEFINITION,
            "app_object_ms": bench_meta.summary_stats(split_values["app_object_ms"]),
            "window_native_ms": bench_meta.summary_stats(split_values["window_native_ms"]),
            "appkit_ms": bench_meta.summary_stats(split_values["appkit_ms"]),
            "ours_ms": bench_meta.summary_stats(split_values["ours_ms"]),
        }
        if split_values["appkit_ms"]
        else None
    ),
}

# CSV columns: base timings, AppKit split, then every mark/metric observed (sorted union).
mark_names = sorted({k for r in run_records if r["marks_ms"] for k in r["marks_ms"]})
metric_names = sorted({k for r in run_records if r["metrics"] for k in r["metrics"]})
columns = [
    "run",
    "warmup",
    "first_frame_ms",
    "loaded_ms",
    "wall_ms",
    "rows_first",
    "rows_loaded",
    "app_object_ms",
    "window_native_ms",
    "appkit_ms",
    "ours_ms",
] + [f"mark_{name}_ms" for name in mark_names] + [f"metric_{name}" for name in metric_names]
csv_rows = []
for r in run_records:
    row = {
        "run": r["run"],
        "warmup": "true" if r["warmup"] else "false",
        "first_frame_ms": r["first_frame_ms"],
        "loaded_ms": r["loaded_ms"],
        "wall_ms": r["wall_ms"],
        "rows_first": r["rows_first"],
        "rows_loaded": r["rows_loaded"],
    }
    split = r.get("appkit_split")
    if split is not None:
        for key in ("app_object_ms", "window_native_ms", "appkit_ms", "ours_ms"):
            row[key] = split[key]
    for name in mark_names:
        if r["marks_ms"] is not None and name in r["marks_ms"]:
            row[f"mark_{name}_ms"] = r["marks_ms"][name]
    for name in metric_names:
        if r["metrics"] is not None and name in r["metrics"]:
            row[f"metric_{name}"] = r["metrics"][name]
    csv_rows.append(row)

root_path = Path(root)
results = bench_meta.results_dir(root_path)
stem = bench_meta.unique_stem(results, "startup", dt)
json_path = results / f"{stem}.json"
csv_path = results / f"{stem}.csv"
command = ["scripts/bench-startup.sh"] + argv
doc = bench_meta.base_metadata(
    root_path, "startup", command, dt=dt, binary=binary, features=features
)
binary_display = bench_meta.sanitize_path(root_path, binary)
path_display = bench_meta.sanitize_path(root_path, path) if path is not None else None
doc["binary_command"] = [binary_display] + ([path_display] if path_display else [])
doc["settings"] = {
    "runs_requested": runs,
    "warmup_runs": 1,
    "measured_runs": len(first),
    "path": path_display or "$HOME (default)",
    "window_at": os.environ.get("RUNE_EXPLORER_WINDOW_AT"),
    "launch": "inactive accessory" if os.environ.get("RUNE_EXPLORER_BENCH_INACTIVE") else "normal (activating)",
    "env": {
        "RUNE_EXPLORER_BENCH": "1",
        "RUNE_EXPLORER_BENCH_EXIT": "1",
        "RUNE_EXPLORER_WINDOW_AT": os.environ.get("RUNE_EXPLORER_WINDOW_AT"),
        "RUNE_EXPLORER_WINDOW_SIZE": os.environ.get("RUNE_EXPLORER_WINDOW_SIZE"),
        "RUNE_EXPLORER_BENCH_INACTIVE": os.environ.get("RUNE_EXPLORER_BENCH_INACTIVE"),
    },
    "marks_line": "bench marks {json} from src/bench.rs: rune::marks::marks() in ms since process start, plus metrics and notes",
    "csv": csv_path.name,
}
doc["runs"] = run_records
doc["summary"] = summary
bench_meta.write_json(json_path, doc)
bench_meta.write_csv(csv_path, columns, csv_rows)
rel_json = os.path.relpath(json_path, root)
rel_csv = os.path.relpath(csv_path, root)
print(f"wrote {rel_json} and {rel_csv}")
PY
