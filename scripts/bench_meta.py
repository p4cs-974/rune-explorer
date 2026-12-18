#!/usr/bin/env python3
"""Shared metadata, stats and result-writing helpers for scripts/bench-*.sh.

Every benchmark result JSON starts from base_metadata(): schema version, benchmark name,
ISO-8601 UTC timestamp, command line, git state, Cargo build configuration, machine/macOS
metadata and display refresh info. Paths inside the repo are stored repo-relative and $HOME is
written as `~`, so results can be published as-is.
"""
from __future__ import annotations

import csv
import datetime as _dt
import hashlib
import json
import math
import os
import re
import subprocess
import sys
import tomllib
from pathlib import Path

SCHEMA_VERSION = 1

APPKIT_SPLIT_DEFINITION = {
    "app_object": "0 ms (process start) -> loop.built (EventLoop::build finished; on macOS NSApplication.shared)",
    "window_native": "window.create -> window.native (event_loop.create_window finished; NSWindow + view)",
    "appkit_ms": "app_object_ms + window_native_ms",
    "ours_ms": "first_frame_ms - appkit_ms (everything else: pre-main, loop run/resumed, GPU/text/app setup, first frame build/encode/present)",
}


def utc_now() -> _dt.datetime:
    return _dt.datetime.now(_dt.timezone.utc)


def iso_utc(dt: _dt.datetime) -> str:
    return dt.astimezone(_dt.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")


def stamp_for_filename(dt: _dt.datetime) -> str:
    return dt.astimezone(_dt.timezone.utc).strftime("%Y%m%dT%H%M%SZ")


def repo_root(script_file: str | os.PathLike[str]) -> Path:
    return Path(script_file).resolve().parent.parent


def sanitize_path(root: Path, path: str | os.PathLike[str]) -> str:
    p = Path(path)
    try:
        rel = p.resolve().relative_to(root.resolve())
        return str(rel)
    except (ValueError, OSError):
        pass
    home = str(Path.home())
    s = str(p)
    if s == home or s.startswith(home + os.sep):
        return "~" + s[len(home):]
    return s


def _run_ok(args: list[str], cwd: Path | None = None, timeout: float = 15) -> str | None:
    try:
        p = subprocess.run(
            args, cwd=cwd, capture_output=True, text=True, timeout=timeout
        )
        if p.returncode != 0:
            return None
        return p.stdout.strip()
    except (OSError, subprocess.TimeoutExpired):
        return None


def collect_git(root: Path) -> dict:
    head = _run_ok(["git", "rev-parse", "HEAD"], root)
    branch = _run_ok(["git", "rev-parse", "--abbrev-ref", "HEAD"], root)
    status = _run_ok(["git", "status", "--porcelain"], root)
    if status is None:
        return {
            "head": head,
            "branch": branch,
            "dirty": None,
            "porcelain_count": None,
        }
    lines = [ln for ln in status.splitlines() if ln.strip()]
    return {
        "head": head,
        "branch": branch,
        "dirty": bool(lines),
        "porcelain_count": len(lines),
    }


def _sysctl(name: str) -> str | None:
    out = _run_ok(["sysctl", "-n", name])
    return out or None


def collect_displays() -> list[dict]:
    """Display list from system_profiler (sanitized: no serial numbers or display IDs)."""
    raw = _run_ok(["system_profiler", "SPDisplaysDataType", "-json"], timeout=20)
    if not raw:
        return []
    try:
        doc = json.loads(raw)
    except json.JSONDecodeError:
        return []
    displays: list[dict] = []
    for gpu in doc.get("SPDisplaysDataType", []):
        for d in gpu.get("spdisplays_ndrvs", []):
            entry: dict = {
                "name": d.get("_name"),
                "connection": d.get("spdisplays_connection_type"),
                "resolution": None,
                "refresh_hz": None,
                "pixels": d.get("_spdisplays_pixels"),
                "main": d.get("spdisplays_main") == "spdisplays_yes",
                "online": d.get("spdisplays_online") == "spdisplays_yes",
            }
            res = d.get("_spdisplays_resolution") or ""
            m = re.match(r"^\s*(\d+)\s*x\s*(\d+)\s*@\s*([0-9.]+)\s*Hz", res)
            if m:
                entry["resolution"] = f"{m.group(1)} x {m.group(2)}"
                entry["refresh_hz"] = float(m.group(3))
            elif res:
                entry["resolution"] = res
            displays.append(entry)
    return displays


def collect_machine() -> dict:
    model = _sysctl("hw.model")
    chip = _sysctl("machdep.cpu.brand_string")
    mem_raw = _sysctl("hw.memsize")
    mem = int(mem_raw) if mem_raw and mem_raw.isdigit() else None
    macos = {
        "product_name": _run_ok(["sw_vers", "-productName"]),
        "version": _run_ok(["sw_vers", "-productVersion"]),
        "build": _run_ok(["sw_vers", "-buildVersion"]),
    }
    return {
        "model": model,
        "chip": chip,
        "memory_bytes": mem,
        "memory_gib": round(mem / (1024 ** 3), 2) if mem else None,
        "macos": macos,
        "displays": collect_displays(),
    }


def _sha256_file(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as f:
        for chunk in iter(lambda: f.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()


def _cargo_toml(root: Path) -> dict:
    path = root / "Cargo.toml"
    if not path.is_file():
        return {}
    try:
        doc = tomllib.loads(path.read_text())
    except (OSError, tomllib.TOMLDecodeError):
        return {}
    dep = doc.get("dependencies", {}).get("rune")
    if isinstance(dep, dict):
        rune_dep = {
            "git": dep.get("git"),
            "rev": dep.get("rev"),
            "default_features": dep.get("default-features"),
            "features": dep.get("features", []),
        }
    else:
        rune_dep = {"spec": dep}
    pkg = doc.get("package", {})
    return {
        "package_name": pkg.get("name"),
        "package_version": pkg.get("version"),
        "profile_release": doc.get("profile", {}).get("release", {}),
        "crate_features": doc.get("features", {}),
        "rune_dependency": rune_dep,
    }


def infer_features_from_path(binary: str) -> list[str] | None:
    parts = Path(binary).parts
    for i, part in enumerate(parts):
        if part != "release":
            continue
        # .../target/release/<bin> (plain release build)
        if i >= 1 and parts[i - 1] == "target":
            return []
        # .../target/bench/release/<bin> or .../target/perf/release/<bin> (features bench)
        if i >= 2 and parts[i - 2] == "target" and parts[i - 1] in ("bench", "perf"):
            return ["bench"]
    return None


def collect_build(
    root: Path,
    binary: str | os.PathLike[str] | None = None,
    features: list[str] | None = None,
    profile: str = "release",
) -> dict:
    cfg = _cargo_toml(root)
    out: dict = {
        "cargo_profile": profile,
        "cargo_features": None,
        "cargo_features_inferred_from_path": False,
        "cargo_toml_profile_release": cfg.get("profile_release", {}),
        "cargo_toml_crate_features": cfg.get("crate_features", {}),
        "rune_dependency": cfg.get("rune_dependency", {}),
    }
    if features is not None:
        out["cargo_features"] = list(features)
    if binary is not None:
        p = Path(binary)
        out["binary"] = sanitize_path(root, p)
        if p.is_file():
            out["binary_bytes"] = p.stat().st_size
            out["binary_sha256"] = _sha256_file(p)
            out["binary_mtime"] = iso_utc(
                _dt.datetime.fromtimestamp(p.stat().st_mtime, _dt.timezone.utc)
            )
        else:
            out["binary_bytes"] = None
            out["binary_sha256"] = None
            out["binary_mtime"] = None
        if out["cargo_features"] is None:
            inferred = infer_features_from_path(str(p))
            out["cargo_features"] = inferred
            out["cargo_features_inferred_from_path"] = inferred is not None
    return out


def base_metadata(
    root: Path,
    benchmark: str,
    command: list[str],
    dt: _dt.datetime | None = None,
    binary: str | os.PathLike[str] | None = None,
    features: list[str] | None = None,
    profile: str = "release",
) -> dict:
    dt = dt or utc_now()
    return {
        "schema_version": SCHEMA_VERSION,
        "benchmark": benchmark,
        "timestamp": iso_utc(dt),
        "command": command,
        "git": collect_git(root),
        "build": collect_build(root, binary=binary, features=features, profile=profile),
        "machine": collect_machine(),
    }


def q(values: list[float], p: float) -> float | None:
    """Nearest-rank quantile, matching scripts/frames-summary.py."""
    v = sorted(values)
    if not v:
        return None
    idx = min(len(v) - 1, max(0, math.ceil(p * len(v)) - 1))
    return v[idx]


def summary_stats(values: list[float]) -> dict:
    if not values:
        return {"n": 0, "min": None, "p50": None, "p95": None, "max": None}
    return {
        "n": len(values),
        "min": round(min(values), 3),
        "p50": round(q(values, 0.5), 3),
        "p95": round(q(values, 0.95), 3),
        "max": round(max(values), 3),
    }


def appkit_split(marks_ms: dict | None, first_frame_ms: float) -> dict | None:
    """Split first-frame time into AppKit (app object + native window) and the rest."""
    if not marks_ms:
        return None
    if not all(k in marks_ms for k in ("loop.built", "window.create", "window.native")):
        return None
    app_object = float(marks_ms["loop.built"])
    window_native = float(marks_ms["window.native"]) - float(marks_ms["window.create"])
    appkit = app_object + window_native
    return {
        "app_object_ms": round(app_object, 3),
        "window_native_ms": round(window_native, 3),
        "appkit_ms": round(appkit, 3),
        "ours_ms": round(first_frame_ms - appkit, 3),
    }


def extract_bench_marks(text: str) -> dict | None:
    """Parse the `bench marks {json}` line printed by src/bench.rs."""
    for line in text.splitlines():
        line = line.strip()
        if line.startswith("bench marks "):
            try:
                doc = json.loads(line[len("bench marks "):])
            except json.JSONDecodeError:
                return None
            if isinstance(doc, dict) and isinstance(doc.get("marks"), dict):
                return doc
    return None


def results_dir(root: Path) -> Path:
    d = root / "bench" / "results"
    d.mkdir(parents=True, exist_ok=True)
    return d


def unique_stem(results: Path, prefix: str, dt: _dt.datetime) -> str:
    stem = f"{prefix}-{stamp_for_filename(dt)}"
    candidate = stem
    n = 2
    while any((results / f"{candidate}{ext}").exists() for ext in (".json", ".csv", ".jsonl")):
        candidate = f"{stem}-{n}"
        n += 1
    return candidate


def write_json(path: Path, obj: object) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    tmp = path.with_suffix(path.suffix + ".tmp")
    tmp.write_text(json.dumps(obj, indent=2, ensure_ascii=False) + "\n")
    tmp.replace(path)


def write_csv(path: Path, fieldnames: list[str], rows: list[dict]) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    with path.open("w", newline="") as f:
        w = csv.DictWriter(f, fieldnames=fieldnames, extrasaction="ignore", lineterminator="\n")
        w.writeheader()
        for row in rows:
            w.writerow(row)


if __name__ == "__main__":
    root = repo_root(__file__)
    print(json.dumps(base_metadata(root, "metadata-probe", [sys.argv[0]]), indent=2))
