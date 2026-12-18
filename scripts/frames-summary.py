#!/usr/bin/env python3
"""Summarize a Rune frame log: frame count, frame-interval and CPU quantiles, budget misses.

Usage: frames-summary.py [--json] <frame-log.jsonl>

Formats read (JSON Lines, one JSON object per line):

- Live window, `RUNE_FRAME_LOG=<file>` with Rune built with its `frame-profile` feature
  (crates/rune-host/src/frame/live_log.rs:221-296). Stage times are nanoseconds; `t` is the
  monotonic ns at frame entry, `cpu` is thread CPU ns for the frame (null when unavailable).
  Frame interval = difference of consecutive `t` values; CPU = `cpu` / 1e6.
- Headless run, `RUNE_FRAME_LOG=<file>` (crates/rune-host/src/frame/profile.rs:212-248):
  lines keyed `k`, times in ms (`ms`, `cpu_ms`); the closing `{"end":true,...}` line is skipped.
- `--trace <out.jsonl>` motion-lint trace (crates/rune-devtools/src/tooling/trace/frame.rs:
  189-222): `t` is ms and `quality.cpu_ms` is ms; the header line is skipped.

Percentile and distribution helpers are adapted from Rune's scripts/real-frames.py.

With --json, prints one JSON object with `format`, `format_description`, `frames` and the
per-metric quantile blocks (`interval_ms`, `cpu_ms`, `total_ms` or `frame_ms`).
"""
import json
import math
import sys
from pathlib import Path

BUDGET_120 = 1000 / 120  # 8.333... ms
BUDGET_60 = 1000 / 60  # 16.666... ms


def q(values, p):
    """Nearest-rank quantile, as in real-frames.py."""
    v = sorted(values)
    return v[min(len(v) - 1, max(0, math.ceil(p * len(v)) - 1))] if v else None


def stats(values):
    return {
        "n": len(values),
        "p50": q(values, 0.5),
        "p95": q(values, 0.95),
        "p99": q(values, 0.99),
        "max": max(values) if values else None,
        "over_120": sum(v > BUDGET_120 for v in values),
        "over_60": sum(v > BUDGET_60 for v in values),
    }


def fmt(v):
    return "-" if v is None else f"{v:.2f}"


def line(label, s):
    if not s["n"]:
        return f"{label}: no samples"
    return (
        f"{label}: n={s['n']} p50={fmt(s['p50'])} p95={fmt(s['p95'])} p99={fmt(s['p99'])} "
        f"max={fmt(s['max'])} >8.33ms={s['over_120']} >16.7ms={s['over_60']}"
    )


def read_log(path):
    live, headless, trace = [], [], []
    for lineno, raw in enumerate(path.read_text().splitlines(), 1):
        raw = raw.strip()
        if not raw:
            continue
        try:
            v = json.loads(raw)
        except json.JSONDecodeError as e:
            raise SystemExit(f"{path}:{lineno}: invalid JSON: {e}")
        if not isinstance(v, dict):
            continue
        if v.get("type") == "header" or v.get("end"):
            continue
        if "k" in v and "ms" in v:
            headless.append(v)
        elif "quality" in v and "t" in v:
            trace.append(v)
        elif "t" in v and "total" in v and "build" in v:
            live.append(v)
    return live, headless, trace


def build_summary(path):
    live, headless, trace = read_log(path)
    if live:
        intervals = [(live[i]["t"] - live[i - 1]["t"]) / 1e6 for i in range(1, len(live))]
        cpu = [f["cpu"] / 1e6 for f in live if f.get("cpu") is not None]
        total = [f["total"] / 1e6 for f in live if f.get("total") is not None]
        out = {
            "format": "live-window",
            "format_description": "live-window RUNE_FRAME_LOG (ns; live_log.rs)",
            "frames": len(live),
            "interval_ms": stats(intervals),
            "cpu_ms": stats(cpu),
        }
        if total:
            out["total_ms"] = stats(total)
        return out
    if headless:
        cost = [f["ms"] for f in headless if f.get("ms") is not None]
        cpu = [f["cpu_ms"] for f in headless if f.get("cpu_ms") is not None]
        return {
            "format": "headless",
            "format_description": "headless RUNE_FRAME_LOG (ms, keyed k; profile.rs)",
            "frames": len(headless),
            "frame_ms": stats(cost),
            "frame_ms_note": "update+encode, virtual clock; not an interval",
            "cpu_ms": stats(cpu),
        }
    if trace:
        intervals = [trace[i]["t"] - trace[i - 1]["t"] for i in range(1, len(trace))]
        cpu = [
            f["quality"]["cpu_ms"]
            for f in trace
            if f.get("quality", {}).get("cpu_ms") is not None
        ]
        return {
            "format": "trace",
            "format_description": "--trace motion-lint JSONL (t ms, quality.cpu_ms; trace/frame.rs)",
            "frames": len(trace),
            "interval_ms": stats(intervals),
            "cpu_ms": stats(cpu),
        }
    return {
        "format": None,
        "format_description": None,
        "frames": 0,
        "error": "no frame lines found; was Rune built with its `frame-profile` feature?",
    }


def print_text(s):
    if not s["frames"]:
        print(f"frames: 0 ({s['error']})")
        return
    print(f"format: {s['format_description']}")
    print(f"frames: {s['frames']}")
    if s["format"] == "live-window":
        print(line("interval_ms", s["interval_ms"]))
        print(line("cpu_ms     ", s["cpu_ms"]))
        if "total_ms" in s:
            print(line("total_ms   ", s["total_ms"]))
    elif s["format"] == "headless":
        print(
            line("frame_ms   ", s["frame_ms"])
            + "  (update+encode, virtual clock; not an interval)"
        )
        print(line("cpu_ms     ", s["cpu_ms"]))
    elif s["format"] == "trace":
        print(line("interval_ms", s["interval_ms"]))
        print(line("cpu_ms     ", s["cpu_ms"]))


def main():
    args = sys.argv[1:]
    as_json = False
    if "--json" in args:
        as_json = True
        args.remove("--json")
    if len(args) != 1 or args[0] in ("-h", "--help"):
        print(
            f"usage: {Path(sys.argv[0]).name} [--json] <frame-log.jsonl>",
            file=sys.stderr,
        )
        return 2
    path = Path(args[0])
    if not path.is_file():
        print(f"{path}: no such file", file=sys.stderr)
        return 1
    s = build_summary(path)
    if as_json:
        print(json.dumps(s, indent=2))
    else:
        print_text(s)
    return 0 if s["frames"] else 1


if __name__ == "__main__":
    sys.exit(main())
