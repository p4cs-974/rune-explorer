#!/usr/bin/env bash
# bench-search.sh [--runs N=10] [--cancel-samples N=20] [--fixture DIR=/tmp/rune-explorer-search-fixture]
#
# In-app search benchmark: times search::run (src/search/mod.rs) for names and contents, on the
# rare / common / absent needles planted by scripts/make-search-fixture.py, for the built-in and
# (when installed) Blood Tools backends. Backends alternate order every repetition; the first
# repetition of each case is discarded as a warm-up. Also times cancellation latency from setting
# the cancel flag to search::run returning, at random points of the common-query search.
#
# Page cache is warm only (files were just written/read; sudo purge is not used).
# Reads the fixture's hidden .manifest.json for the expected result counts; a wrong count fails
# the run. Writes bench/results/search-<timestamp>.json with shared metadata and all samples,
# and prints a p50/p95 table. Blood is recorded as skipped when blood_tools::installed gives no
# tools. Create the fixture first with scripts/make-search-fixture.py.
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
exec python3 - "$ROOT" "$@" <<'PY'
import argparse
import json
import os
import subprocess
import sys
from pathlib import Path

root = Path(sys.argv[1])
sys.path.insert(0, str(root / "scripts"))
import bench_meta

ap = argparse.ArgumentParser(prog="bench-search.sh")
ap.add_argument("--runs", type=int, default=10, help="repetitions per case and backend, first is warm-up (default 10)")
ap.add_argument("--cancel-samples", type=int, default=20, help="cancel-latency samples per (what, backend) (default 20)")
ap.add_argument("--fixture", default="/tmp/rune-explorer-search-fixture", help="fixture folder (default %(default)s)")
opt = ap.parse_args(sys.argv[2:])
if opt.runs < 1:
    ap.error("--runs must be at least 1")
if opt.cancel_samples < 0:
    ap.error("--cancel-samples must not be negative")

fixture = Path(opt.fixture)
marker = fixture / ".rune-search-fixture"
manifest_path = fixture / ".manifest.json"
if not marker.is_file() or not manifest_path.is_file():
    print(
        f"bench-search: fixture {fixture} missing or incomplete; create it with: "
        f"scripts/make-search-fixture.py {fixture}",
        file=sys.stderr,
    )
    sys.exit(1)
try:
    manifest = json.loads(manifest_path.read_text(encoding="utf-8"))
    needles = manifest["needles"]
    queries = {}
    for what in ("names", "contents"):
        queries[what] = {}
        for needle in ("rare", "common", "none"):
            q = needles[what][needle]
            queries[what][needle] = {"text": str(q["text"]), "expected": int(q["expected"])}
except (OSError, json.JSONDecodeError, KeyError, TypeError, ValueError) as exc:
    print(f"bench-search: bad fixture manifest {manifest_path}: {exc}", file=sys.stderr)
    sys.exit(1)

env = dict(os.environ)
env["RUNE_SEARCH_BENCH_FIXTURE"] = str(fixture)
env["RUNE_SEARCH_BENCH_RUNS"] = str(opt.runs)
env["RUNE_SEARCH_BENCH_CANCEL_SAMPLES"] = str(opt.cancel_samples)
for what in ("names", "contents"):
    for needle in ("rare", "common", "none"):
        q = queries[what][needle]
        prefix = f"RUNE_SEARCH_BENCH_{what.upper()}_{needle.upper()}"
        env[f"{prefix}_TEXT"] = q["text"]
        env[f"{prefix}_EXPECTED"] = str(q["expected"])

started = bench_meta.utc_now()
test_cmd = [
    "cargo", "test", "--release", "--",
    "--ignored", "--nocapture", "--test-threads=1", "search::bench::bench_search",
]
print(
    f"bench-search: {fixture} ({manifest.get('visible_files')} visible files), "
    f"runs={opt.runs} (1 warm-up), cancel samples={opt.cancel_samples}, cache=warm",
    file=sys.stderr,
    flush=True,
)
proc = subprocess.run(test_cmd, cwd=root, env=env, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
output = proc.stdout or ""
if proc.returncode != 0:
    print(
        f"bench-search: cargo test failed (exit {proc.returncode}); output tail:\n" + output[-6000:],
        file=sys.stderr,
    )
    sys.exit(1)

raw_meta = None
runs = []
cancels = []
skips = []
for line in output.splitlines():
    ln = line.strip()
    for prefix, target in (
        ("search_bench_meta ", "meta"),
        ("search_bench_run ", "run"),
        ("search_bench_cancel ", "cancel"),
        ("search_bench_skip ", "skip"),
    ):
        at = ln.find(prefix)
        if at < 0:
            continue
        body = ln[at + len(prefix):]
        try:
            obj = json.loads(body)
        except json.JSONDecodeError as exc:
            print(f"bench-search: bad {target} line from test: {exc}: {ln[:300]}", file=sys.stderr)
            sys.exit(1)
        if target == "meta":
            raw_meta = obj
        elif target == "run":
            runs.append(obj)
        elif target == "cancel":
            cancels.append(obj)
        else:
            skips.append(obj)
        break

if raw_meta is None:
    print(f"bench-search: test produced no metadata line; output tail:\n{output[-4000:]}", file=sys.stderr)
    sys.exit(1)
if not runs:
    print(f"bench-search: test produced no run samples; output tail:\n{output[-4000:]}", file=sys.stderr)
    sys.exit(1)

for r in runs:
    if not r.get("ok"):
        print(f"bench-search: failing sample: {r}", file=sys.stderr)
        sys.exit(1)
    if r.get("results") != r.get("expected"):
        print(f"bench-search: wrong result count: {r}", file=sys.stderr)
        sys.exit(1)

blood_installed = bool(raw_meta.get("blood_installed"))
backends = ["built_in"] + (["blood"] if blood_installed else [])
blood_folder = raw_meta.get("blood_folder")
blood_settings = {
    "available": blood_installed,
    "folder": bench_meta.sanitize_path(root, blood_folder) if blood_folder else None,
    "bfd_sha256": raw_meta.get("blood_bfd_sha256"),
    "bgrep_sha256": raw_meta.get("blood_bgrep_sha256"),
    "skipped_reason": None if blood_installed else "Blood Tools not installed",
}

# ---- summary -----------------------------------------------------------------------------------
summary = {}
for what in ("names", "contents"):
    summary[what] = {}
    for needle in ("rare", "common", "none"):
        summary[what][needle] = {}
        expected = queries[what][needle]["expected"]
        for backend in backends:
            rs = [
                r for r in runs
                if r["what"] == what and r["needle"] == needle and r["backend"] == backend
            ]
            rs.sort(key=lambda r: r["rep"])
            warmup = next((r for r in rs if r["warmup"]), None)
            measured = [r for r in rs if not r["warmup"]]
            first_vals = [r["first_ms"] for r in measured if r.get("first_ms") is not None]
            done_vals = [r["done_ms"] for r in measured if r.get("done_ms") is not None]
            results_found = sorted({r["results"] for r in rs})
            summary[what][needle][backend] = {
                "n": len(measured),
                "expected_results": expected,
                "results_found": results_found,
                "all_match": all(r["results"] == expected for r in rs),
                "first_ms": bench_meta.summary_stats(first_vals),
                "done_ms": bench_meta.summary_stats(done_vals),
                "warmup": {
                    "first_ms": warmup.get("first_ms"),
                    "done_ms": warmup.get("done_ms"),
                    "results": warmup.get("results"),
                } if warmup else None,
            }
        if not blood_installed:
            summary[what][needle]["blood"] = {
                "skipped": True,
                "reason": "Blood Tools not installed",
                "expected_results": expected,
            }

cancel_summary = {}
for what in ("names", "contents"):
    cancel_summary[what] = {}
    for backend in backends:
        cs = [c for c in cancels if c["what"] == what and c["backend"] == backend]
        valid = [c for c in cs if not c.get("already_done")]
        cancel_summary[what][backend] = {
            "n": len(cs),
            "valid_n": len(valid),
            "already_done_count": len(cs) - len(valid),
            "cancel_ms": bench_meta.summary_stats([c["cancel_ms"] for c in valid]),
            "delay_ms": bench_meta.summary_stats([c["delay_ms"] for c in valid]),
        }
    if not blood_installed:
        cancel_summary[what]["blood"] = {"skipped": True, "reason": "Blood Tools not installed"}

# ---- document ----------------------------------------------------------------------------------
features_env = os.environ.get("RUNE_EXPLORER_FEATURES")
features = (
    [f.strip() for f in features_env.split(",") if f.strip()]
    if features_env is not None
    else []
)
command = ["scripts/bench-search.sh"] + [
    bench_meta.sanitize_path(root, a) if os.path.isabs(a) else a for a in sys.argv[2:]
]
doc = bench_meta.base_metadata(
    root,
    "search",
    command,
    dt=started,
    binary=None,
    features=features,
    profile="release",
)
doc["test_command"] = test_cmd
doc["exit_code"] = proc.returncode
doc["fixture"] = str(fixture)
doc["cache"] = {
    "state": "warm",
    "purged": False,
    "note": (
        "Warm page cache only: the fixture was written and read on this machine and files were "
        "not dropped from cache (purging needs sudo and was not done). The first repetition of "
        "each case is discarded as warm-up."
    ),
}
doc["definitions"] = {
    "first_ms": "ms from just before search::run to the first Update::Entries sent to the callback (null when the query has no results)",
    "done_ms": "ms from just before search::run to Update::Done sent to the callback",
    "cancel_ms": "ms from setting the cancel flag to search::run returning",
    "delay_ms": "ms from starting the search to setting the cancel flag (random point)",
    "results": "entries received across all Update::Entries batches",
    "warmup": "rep 0, discarded from summary statistics",
}
doc["settings"] = {
    "runs_requested": opt.runs,
    "warmup_runs": 1,
    "measured_runs": opt.runs - 1,
    "cancel_samples_requested": opt.cancel_samples,
    "interleaving": "backends alternate order each repetition (built-in first on even reps, reverse on odd)",
    "queries": queries,
    "hidden": False,
    "backends": ["built_in"] + (["blood"] if blood_installed else []),
    "blood_tools": blood_settings,
}
doc["manifest"] = manifest
doc["skipped"] = skips
doc["runs"] = runs
doc["cancel_samples"] = cancels
doc["summary"] = summary
doc["cancel_summary"] = cancel_summary

results = bench_meta.results_dir(root)
stem = bench_meta.unique_stem(results, "search", started)
out_path = results / f"{stem}.json"
bench_meta.write_json(out_path, doc)

# ---- printed table ------------------------------------------------------------------------------
def fmt_pair(stats):
    if not stats or not stats.get("n"):
        return "       —        "
    return f"{stats['p50']:.2f} / {stats['p95']:.2f} ms"


print(f"\nsearch benchmark — {fixture} ({manifest.get('visible_files')} visible files, "
      f"{manifest.get('hidden_files')} hidden), warm page cache, {opt.runs} reps/case/backend "
      f"(1 warm-up, {opt.runs - 1} measured)")
print(f"{'case':<18} {'backend':<9} {'n':>2}  {'first p50 / p95':<20} {'done p50 / p95':<22} results")
for what in ("names", "contents"):
    for needle in ("rare", "common", "none"):
        for backend in backends:
            s = summary[what][needle][backend]
            found = ",".join(str(x) for x in s["results_found"])
            print(
                f"{what + ' ' + needle:<18} {backend:<9} {s['n']:>2}  "
                f"{fmt_pair(s['first_ms']):<20} {fmt_pair(s['done_ms']):<22} "
                f"{found}/{s['expected_results']}"
            )
        if not blood_installed:
            print(f"{what + ' ' + needle:<18} {'blood':<9}  skipped (Blood Tools not installed)")
if cancels:
    print("\ncancel latency (cancel flag -> search::run returned):")
    print(f"{'case':<18} {'backend':<9} {'n':>2} {'valid':>5}  cancel p50 / p95 ms   delay p50 / p95 ms")
    for what in ("names", "contents"):
        for backend in backends:
            c = cancel_summary[what][backend]
            print(
                f"{what:<18} {backend:<9} {c['n']:>2} {c['valid_n']:>5}  "
                f"{fmt_pair(c['cancel_ms']):<21} {fmt_pair(c['delay_ms'])}"
            )
print(f"\nwrote {os.path.relpath(out_path, root)}")
PY
