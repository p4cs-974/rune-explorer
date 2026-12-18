#!/usr/bin/env bash
# bench-sortkey.sh — Listing::push on 101k fixture-like names (bench/sortkey): case-insensitive
# order without packed u128 sort keys, with them, and the shipped natural order with them.
# Headless. Writes bench/results/sortkey-<timestamp>.json with every push of every repetition.
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cargo build --release --quiet --manifest-path "$ROOT/bench/sortkey/Cargo.toml"
RAW="$("$ROOT/bench/sortkey/target/release/sortkey-bench")"
RAW="$RAW" python3 - "$ROOT" <<'PY'
import json, os, sys
from pathlib import Path
root = Path(sys.argv[1]); sys.path.insert(0, str(root / "scripts"))
import bench_meta as m
dt = m.utc_now()
raw = json.loads(os.environ["RAW"])
out = m.base_metadata(root, "sortkey", ["scripts/bench-sortkey.sh"], dt=dt,
                      binary=root / "bench/sortkey/target/release/sortkey-bench")
out["description"] = ("Listing::push of 101,000 shuffled fixture names (100k files, 1k dirs) in the "
                      "reader's doubling batches (256..8192). Variants: no-keys = case-insensitive "
                      "comparator only; packed-keys = case-insensitive with u128 sort keys (v0.0.0); "
                      "natural-packed-keys = Finder-style natural order with u128 keys (current).")
out["summary"] = {v: {"total_ms": m.summary_stats([r["total_ms"] for r in raw["reps"] if r["variant"] == v]),
                      "worst_push_ms": m.summary_stats([r["worst_push_ms"] for r in raw["reps"] if r["variant"] == v])}
                  for v in ("no-keys", "packed-keys", "natural-packed-keys")}
out["samples"] = raw["reps"]
res = m.results_dir(root)
path = res / f"{m.unique_stem(res, 'sortkey', dt)}.json"
m.write_json(path, out)
for v, s in out["summary"].items():
    print(f"{v:20} total p50={s['total_ms']['p50']:.2f}ms  worst push p50={s['worst_push_ms']['p50']:.2f}ms")
print(f"wrote {path.relative_to(root)}")
PY
