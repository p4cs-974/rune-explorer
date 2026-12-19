#!/usr/bin/env bash
# bench-frames.sh [PATH]
# Drives target/release/rune-explorer in a REAL window with Rune's --window-script
# (scripts/arrow-scroll.json: wait for load, hold Down with repeat ~3 s, scroll down hard ~3 s,
# scroll up), logging per-frame timings with RUNE_FRAME_LOG, then summarizes with
# scripts/frames-summary.py. The raw JSONL is copied to bench/results/frames-<timestamp>.jsonl
# and metadata + summary JSON is written to bench/results/frames-<timestamp>.json.
#
# Requirements on the app's build:
#   - Rune feature `frame-profile` (implies `tooling`): needed both for --window-script to be
#     parsed/accepted in a release build and for the live-window RUNE_FRAME_LOG writer
#     (crates/rune-host/src/frame.rs:8-10, crates/rune/Cargo.toml:141).
#   - PATH defaults to /tmp/rune-explorer-fixture-100k and is created with scripts/make-fixture.sh
#     when missing.
# --window-script replays on the wall clock from the window's first drawn frame and does NOT quit
# the app when done (it prints `rune-script-done <t> <elapsed>` and leaves the window open), so
# this script waits for that line, pauses briefly for trailing frames, then terminates the app.
set -euo pipefail

# Normal launch by default. RUNE_EXPLORER_BENCH_INACTIVE=1 opens an inactive accessory window,
# RUNE_EXPLORER_WINDOW_AT="x,y" places it and RUNE_EXPLORER_WINDOW_SIZE="w,h" sizes it; all are
# recorded in the result JSON.
export RUNE_EXPLORER_BENCH=1

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"
BENCH_START_ISO="$(date -u +%Y-%m-%dT%H:%M:%SZ)"

BIN="${RUNE_EXPLORER_BIN:-target/release/rune-explorer}"
FIXTURE="${1:-/tmp/rune-explorer-fixture-100k}"
SCRIPT="${RUNE_EXPLORER_SCRIPT:-$ROOT/scripts/arrow-scroll.json}"
SUMMARY="$ROOT/scripts/frames-summary.py"

if [ ! -x "$BIN" ]; then
    echo "bench-frames: $BIN not found; build it with: cargo build --release (rune features tooling + frame-profile)" >&2
    exit 1
fi
if [ ! -f "$SCRIPT" ]; then
    echo "bench-frames: missing script $SCRIPT" >&2
    exit 1
fi

if [ ! -d "$FIXTURE" ]; then
    echo "bench-frames: fixture $FIXTURE missing; creating 100k entries with scripts/make-fixture.sh ..."
    "$ROOT/scripts/make-fixture.sh" "$FIXTURE"
fi

if [ -n "${RUNE_FRAME_LOG_PATH:-}" ]; then
    LOG="$RUNE_FRAME_LOG_PATH"
    : >"$LOG"
else
    LOG="$(mktemp "${TMPDIR:-/tmp}/rune-explorer-frames.XXXXXX")"
fi
OUT="$(mktemp "${TMPDIR:-/tmp}/rune-explorer-script-out.XXXXXX")"
ERR="$(mktemp "${TMPDIR:-/tmp}/rune-explorer-script-err.XXXXXX")"
cleanup() {
    rm -f "$OUT" "$ERR"
}
trap cleanup EXIT

echo "bench-frames: binary=$BIN"
echo "bench-frames: fixture=$FIXTURE"
echo "bench-frames: script=$SCRIPT"
echo "bench-frames: frame log=$LOG"

RUNE_FRAME_LOG="$LOG" "$BIN" "$FIXTURE" --window-script "$SCRIPT" >"$OUT" 2>"$ERR" &
pid=$!

terminate() {
    if kill -0 "$pid" 2>/dev/null; then
        kill -TERM "$pid" 2>/dev/null || true
        for _ in 1 2 3 4 5 6 7 8 9 10; do
            kill -0 "$pid" 2>/dev/null || break
            sleep 0.1
        done
        kill -KILL "$pid" 2>/dev/null || true
    fi
}

done_seen=0
error_seen=0
exited_early=0
ticks=0
while kill -0 "$pid" 2>/dev/null; do
    if grep -q "rune-script-done" "$OUT" 2>/dev/null; then
        done_seen=1
        break
    fi
    if grep -q "rune-script-error" "$OUT" 2>/dev/null; then
        error_seen=1
        break
    fi
    ticks=$((ticks + 1))
    if [ "$ticks" -ge 400 ]; then
        echo "bench-frames: timed out waiting for rune-script-done after 40 s" >&2
        error_seen=1
        break
    fi
    sleep 0.1
done

if [ "$done_seen" -eq 1 ]; then
    # Let the last input-driven frames finish drawing and logging before stopping the app.
    sleep 0.5
elif kill -0 "$pid" 2>/dev/null; then
    exited_early=0
else
    exited_early=1
fi

terminate
rc=0
wait "$pid" || rc=$?

if grep -q "rune-script-window" "$OUT" 2>/dev/null; then
    grep "rune-script-window" "$OUT" | head -n 1
fi
if [ "$done_seen" -eq 1 ]; then
    grep "rune-script-done" "$OUT" | head -n 1
fi
if [ "$error_seen" -eq 1 ]; then
    echo "bench-frames: window script reported an error:" >&2
    grep "rune-script-error" "$OUT" >&2 || true
fi
if [ ! -s "$OUT" ] && [ -s "$ERR" ]; then
    echo "bench-frames: stderr from run:" >&2
    tail -n 20 "$ERR" >&2
fi
if [ "$exited_early" -eq 1 ] && [ "$done_seen" -eq 0 ]; then
    echo "bench-frames: app exited early (status $rc) before rune-script-done" >&2
    if [ -s "$ERR" ]; then
        tail -n 20 "$ERR" >&2
    fi
    echo "bench-frames: release builds need Rune's tooling feature for --window-script (rune/frame-profile implies it)" >&2
    exit 1
fi
if [ "$error_seen" -eq 1 ]; then
    exit 1
fi

if [ ! -s "$LOG" ]; then
    echo "bench-frames: frame log $LOG is empty" >&2
    echo "bench-frames: RUNE_FRAME_LOG in a live window needs Rune built with its frame-profile feature" >&2
    echo "bench-frames: (add features = [\"frame-profile\"] to the rune dependency in Cargo.toml)" >&2
    [ -s "$ERR" ] && tail -n 20 "$ERR" >&2
    exit 1
fi

python3 "$SUMMARY" "$LOG"

python3 - "$ROOT" "$LOG" "$BIN" "$FIXTURE" "$SCRIPT" "${RUNE_EXPLORER_BENCH_INACTIVE:-}" "$rc" "$OUT" "$BENCH_START_ISO" "${RUNE_EXPLORER_WINDOW_AT:-}" "${RUNE_FRAME_LOG_PATH:-}" "$@" <<'PY'
import datetime
import hashlib
import importlib.util
import json
import os
import sys
from pathlib import Path

(
    root,
    log,
    binary,
    fixture,
    script,
    inactive,
    app_rc,
    out_file,
    start_iso,
    window_at,
    frame_log_path,
    *orig_args,
) = sys.argv[1:]

root_path = Path(root)
sys.path.insert(0, os.path.join(root, "scripts"))
import bench_meta

log_path = Path(log)
dt = datetime.datetime.strptime(start_iso, "%Y-%m-%dT%H:%M:%SZ").replace(
    tzinfo=datetime.timezone.utc
)

spec = importlib.util.spec_from_file_location(
    "frames_summary", os.path.join(root, "scripts", "frames-summary.py")
)
frames_summary = importlib.util.module_from_spec(spec)
spec.loader.exec_module(frames_summary)
summary = frames_summary.build_summary(log_path)

results = bench_meta.results_dir(root_path)
stem = bench_meta.unique_stem(results, "frames", dt)
jsonl_path = results / f"{stem}.jsonl"
json_path = results / f"{stem}.json"
# Keep every frame sample unchanged, but rewrite local paths (home, repo root) so the log can
# be published: Rune's `asked` fields can hold absolute waker call-site paths.
raw_text = log_path.read_text()
home = str(Path.home())
raw_text = raw_text.replace(home + os.sep, "~/").replace(home, "~")
raw_text = raw_text.replace(str(root_path) + os.sep, "")
jsonl_path.write_text(raw_text)
raw_bytes = jsonl_path.read_bytes()
digest = hashlib.sha256(raw_bytes).hexdigest()

out_lines = Path(out_file).read_text(errors="replace").splitlines() if Path(out_file).is_file() else []
rune_lines = [ln.strip() for ln in out_lines if "rune-script-" in ln]

features_env = os.environ.get("RUNE_EXPLORER_FEATURES")
features = (
    [f.strip() for f in features_env.split(",") if f.strip()]
    if features_env is not None
    else None
)
doc = bench_meta.base_metadata(
    root_path,
    "frames",
    ["scripts/bench-frames.sh"] + orig_args,
    dt=dt,
    binary=os.path.join(root, binary) if not os.path.isabs(binary) else binary,
    features=features,
)
doc["binary_command"] = [
    bench_meta.sanitize_path(root_path, os.path.join(root, binary) if not os.path.isabs(binary) else binary),
    bench_meta.sanitize_path(root_path, fixture),
    "--window-script",
    bench_meta.sanitize_path(root_path, script),
]
doc["settings"] = {
    "fixture": bench_meta.sanitize_path(root_path, fixture),
    "script": bench_meta.sanitize_path(root_path, script),
    "window_at": window_at,
    "launch": "inactive accessory" if inactive else "normal (activating)",
    "env": {
        "RUNE_EXPLORER_BENCH": "1",
        "RUNE_EXPLORER_WINDOW_AT": window_at,
        "RUNE_EXPLORER_WINDOW_SIZE": os.environ.get("RUNE_EXPLORER_WINDOW_SIZE"),
        "RUNE_EXPLORER_BENCH_INACTIVE": inactive or None,
        "RUNE_FRAME_LOG_PATH": (
            bench_meta.sanitize_path(root_path, frame_log_path) if frame_log_path else None
        ),
    },
}
doc["run"] = {
    "app_exit_status": int(app_rc),
    "rune_script_lines": rune_lines,
}
doc["log"] = {
    "file": jsonl_path.name,
    "bytes": len(raw_bytes),
    "sha256": digest,
    "format": "JSON Lines, one live-window RUNE_FRAME_LOG frame object per line",
}
doc["summary"] = summary
bench_meta.write_json(json_path, doc)
print(f"wrote {os.path.relpath(jsonl_path, root_path)} and {os.path.relpath(json_path, root_path)}")
PY
