#!/usr/bin/env bash
# bench-headless.sh
# Runs `cargo test --release -- --ignored --nocapture` (the headless 100k frame-time test in
# src/app.rs and the Listing::push microbench in src/listing.rs), parses their printed lines,
# and writes bench/results/headless-<timestamp>.json with metadata + parsed results.
# Headless: no window, no GPU, safe to run at any time. Needs the 100k fixture (created with
# scripts/make-fixture.sh /tmp/rune-explorer-fixture-100k when missing).
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

exec python3 - "$ROOT" <<'PY'
import datetime
import os
import re
import subprocess
import sys
from pathlib import Path

root = Path(sys.argv[1])
sys.path.insert(0, str(root / "scripts"))
import bench_meta

fixture = Path("/tmp/rune-explorer-fixture-100k")
if not fixture.is_dir():
    print(
        f"bench-headless: fixture {fixture} missing; create it with: scripts/make-fixture.sh {fixture}",
        file=sys.stderr,
    )
    sys.exit(1)

dt = bench_meta.utc_now()
test_cmd = ["cargo", "test", "--release", "--", "--ignored", "--nocapture", "--skip", "another_volume",
            "--skip", "search::", "--skip", "blood_tools::"]
proc = subprocess.run(
    test_cmd,
    cwd=root,
    stdout=subprocess.PIPE,
    stderr=subprocess.STDOUT,
    text=True,
)
output = proc.stdout or ""
if proc.returncode != 0:
    print(
        f"bench-headless: cargo test failed (exit {proc.returncode}); output tail:\n"
        + output[-4000:],
        file=sys.stderr,
    )
    sys.exit(1)

loaded_re = re.compile(r"^loaded (\d+) rows in ([0-9.]+)ms\s*$")
slowest_re = re.compile(r"^load: slowest frame is #(\d+) of (\d+)\s*$")
frames_re = re.compile(
    r"^(load|arrow-down|wheel): frames=(\d+) p50=([0-9.]+)ms p95=([0-9.]+)ms "
    r"max=([0-9.]+)ms over8\.33=(\d+)\s*$"
)
push_re = re.compile(
    r"^(bench_push_101k(?: [A-Za-z0-9_-]+)?): total=([0-9.]+)ms worst=([0-9.]+)ms "
    r"\(batch (\d+)\) len=(\d+)\s*$"
)

loaded = None
slowest = None
phases = {}
pushes = []
matched_lines = []
samples_reason = (
    "tests print only summary lines; per-frame/per-batch raw samples are not emitted. "
    "src/app.rs's headless_100k_frame_times and src/listing.rs's bench_push_101k would need "
    "to print their sample vectors to capture them."
)

for raw in output.splitlines():
    ln = raw.strip()
    m = loaded_re.match(ln)
    if m:
        loaded = {"rows": int(m.group(1)), "ms": float(m.group(2))}
        matched_lines.append(ln)
        continue
    m = slowest_re.match(ln)
    if m:
        slowest = {"index": int(m.group(1)), "of_frames": int(m.group(2))}
        matched_lines.append(ln)
        continue
    m = frames_re.match(ln)
    if m:
        phases[m.group(1)] = {
            "frames": int(m.group(2)),
            "p50_ms": float(m.group(3)),
            "p95_ms": float(m.group(4)),
            "max_ms": float(m.group(5)),
            "over_8_33_ms": int(m.group(6)),
        }
        matched_lines.append(ln)
        continue
    m = push_re.match(ln)
    if m:
        pushes.append(
            {
                "label": m.group(1),
                "total_ms": float(m.group(2)),
                "worst_ms": float(m.group(3)),
                "worst_batch": int(m.group(4)),
                "len": int(m.group(5)),
            }
        )
        matched_lines.append(ln)
        continue

headless_tests = {
    "headless_100k_frame_times": {
        "loaded": loaded,
        "slowest_frame": slowest,
        "phases": phases,
        "samples": None,
        "reason": samples_reason,
    },
    "bench_push_101k": {
        "results": pushes,
        "samples": None,
        "reason": samples_reason,
    },
}

features_env = os.environ.get("RUNE_EXPLORER_FEATURES")
features = (
    [f.strip() for f in features_env.split(",") if f.strip()]
    if features_env is not None
    else []
)

doc = bench_meta.base_metadata(
    root,
    "headless",
    ["scripts/bench-headless.sh"],
    dt=dt,
    binary=None,
    features=features,
    profile="release",
)
doc["test_command"] = test_cmd
doc["fixture"] = str(fixture)
doc["exit_code"] = proc.returncode
doc["tests"] = headless_tests
doc["raw_benchmark_lines"] = matched_lines
doc["samples"] = None
doc["reason"] = samples_reason

results = bench_meta.results_dir(root)
stem = bench_meta.unique_stem(results, "headless", dt)
json_path = results / f"{stem}.json"
bench_meta.write_json(json_path, doc)
print(f"wrote {os.path.relpath(json_path, root)}")
print(
    f"headless_100k_frame_times: loaded={loaded} phases={sorted(phases)}; "
    f"bench_push_101k: {len(pushes)} result line(s)"
)
PY
