#!/usr/bin/env bash
# bench-finder.sh [--runs N=15] [--input-runs N=10] [--relaunches N=10] [--copy-runs N=5]
#                 [--cases a,b,...] [--smoke]
#
# Rune Explorer vs Finder, measured the same way from outside both processes by
# bench/finder/probe.swift (Accessibility polling for "folder visible", ScreenCaptureKit frame
# times for scrolling and arrow keys). See bench/README.md, "Rune Explorer vs Finder".
#
# Builds the release binary, the probe and a LaunchServices bundle wrapping the binary, makes the
# fixtures under /private/tmp/rvf-bench, then runs every case with the two apps interleaved.
# Each case runs N+1 times per app; the first run is reported separately. A run whose window is not
# 960x620 at (100,100) is aborted by the probe and retried (twice at most); aborted attempts stay
# in the raw data. Writes bench/results/finder-vs-rune-<timestamp>.json and a per-run .csv.
#
# Refuses to start while a build is running, a window tiler (Spaceman) is active or a Finder window
# is open, unless
# --smoke, which runs one short pass of each case, ignores the window frame and writes only to
# /private/tmp/rvf-bench/smoke.json.
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
exec python3 - "$ROOT" "$@" <<'PY'
import argparse
import json
import os
import random
import shutil
import subprocess
import sys
import time
from pathlib import Path

root = Path(sys.argv[1])
sys.path.insert(0, str(root / "scripts"))
import bench_meta

ap = argparse.ArgumentParser(prog="bench-finder.sh")
ap.add_argument("--runs", type=int, default=15, help="measured runs per app per open/navigate case (plus a first run)")
ap.add_argument("--input-runs", type=int, default=10, help="runs per app per scroll/arrow case (plus a first run)")
ap.add_argument("--relaunches", type=int, default=10, help="Finder relaunches in total (bounded)")
ap.add_argument("--copy-runs", type=int, default=5, help="runs per app per copy case (plus a first run)")
ap.add_argument("--cases", default="", help="comma-separated subset of case names")
ap.add_argument("--rune-app", help="a built Rune Explorer .app to measure (default: wrap this checkout's release build)")
ap.add_argument("--rune-repo", help="the checkout --rune-app was built from (its git state is recorded)")
ap.add_argument("--rune-open-fresh-frame", help="x,y,w,h for ours in the open-fresh cases (e.g. Finder's origin)")
ap.add_argument("--apps", default="finder,rune", help="comma-separated subset of finder,rune")
ap.add_argument("--smoke", action="store_true")
opt = ap.parse_args(sys.argv[2:])
if opt.smoke:
    opt.runs, opt.input_runs, opt.relaunches, opt.copy_runs = 1, 0, 1, 1

FIX = Path("/private/tmp/rvf-bench")
TARGET = root / "target" / "finder"
PROBE = TARGET / "probe"
BUNDLE = Path(opt.rune_app).resolve() if opt.rune_app else TARGET / "RuneExplorerBench.app"
RUNE_REPO = Path(opt.rune_repo).resolve() if opt.rune_repo else root
BINARY = BUNDLE / "Contents" / "MacOS" / "rune-explorer"
APPS = [a for a in ("finder", "rune") if a in opt.apps.split(",")]
# Finder remembers window frames only for folders it has shown, so it opens a fresh copy at its
# default frame; Finder's open-fresh runs use that frame (every attempt landed there).
FINDER_FRESH_FRAME = "440,200,920,492"


def log(*a):
    print("bench-finder:", *a, file=sys.stderr, flush=True)


# ---- preflight ---------------------------------------------------------------------------------

def busy_processes():
    out = subprocess.run(["ps", "-axo", "comm="], capture_output=True, text=True).stdout.split("\n")
    names = {os.path.basename(p.strip()) for p in out}
    return sorted(names & {"cargo", "rustc", "swift-frontend", "swiftc", "xcodebuild", "clang", "ld"})


SPACEMAN = "/Applications/Spaceman.app/Contents/MacOS/spaceman"


def tiler_running():
    """Spaceman tiles new windows while its agent runs, unless paused."""
    if not os.path.exists(SPACEMAN):
        return False
    status = subprocess.run([SPACEMAN, "ctl", "status"], capture_output=True, text=True, timeout=10)
    if "not running" in status.stderr + status.stdout:
        return False
    try:
        return json.loads(status.stdout).get("mode") != "paused"
    except json.JSONDecodeError:
        return True


def finder_windows():
    """Open Finder windows: with "prefer tabs" on, a new window would join one as a tab."""
    out = subprocess.run(["osascript", "-e", 'tell application "Finder" to count Finder windows'],
                         capture_output=True, text=True, timeout=30).stdout.strip()
    return int(out or 0)


def build():
    TARGET.mkdir(parents=True, exist_ok=True)
    subprocess.run(["swiftc", "-O", str(root / "bench/finder/probe.swift"), "-o", str(PROBE)], check=True)
    if opt.rune_app:
        return
    subprocess.run(["cargo", "build", "--release"], cwd=root, check=True)
    macos = BUNDLE / "Contents" / "MacOS"
    macos.mkdir(parents=True, exist_ok=True)
    shutil.copy2(root / "target" / "release" / "rune-explorer", macos / "rune-explorer")
    (BUNDLE / "Contents" / "Info.plist").write_text("""<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleExecutable</key><string>rune-explorer</string>
<key>CFBundleIdentifier</key><string>dev.rune-explorer.bench</string>
<key>CFBundleName</key><string>Rune Explorer</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>NSHighResolutionCapable</key><true/>
</dict></plist>
""")


# ---- fixtures ----------------------------------------------------------------------------------
# Each fixture is <parent>/<folder>, the parent holding only the folder (for the navigate case).
# Names lists come from the generators, never from reading the folder back, so making a fresh copy
# doesn't also list it.

def make_100k(folder: Path) -> list[str]:
    subprocess.run([str(root / "scripts/make-fixture.sh"), str(folder)], check=True, stdout=subprocess.DEVNULL)
    return [f"file-{i:06d}.txt" for i in range(1, 100_001)] + [f"dir-{i:05d}" for i in range(1, 1001)]


TYPICAL_FOLDERS = ["Archive", "Clients", "Design", "Drafts", "Exports", "Invoices", "Meetings", "Photos",
                   "Presentations", "Receipts", "Research", "Screenshots", "Templates", "Travel"]
TYPICAL_FILES = [("Invoice {n:03d}", "pdf"), ("IMG_{n:04d}", "jpeg"), ("Screenshot 2026-11-{d:02d} at 10.{n:02d}", "png"),
                 ("notes-{n}", "md"), ("Budget {y} v{n}", "xlsx"), ("Report Q{q} {y} ({n})", "docx"), ("scan-{n:03d}", "pdf"),
                 ("recording-{n}", "m4a"), ("draft {n}", "txt"), ("export-{n:03d}", "csv")]


def make_typical(folder: Path) -> list[str]:
    """A documents-style folder: 14 folders and 120 files of common types, deterministic sizes."""
    rng = random.Random(7)
    folder.mkdir(parents=True)
    names = []
    for name in TYPICAL_FOLDERS:
        (folder / name).mkdir()
        names.append(name)
    for i in range(120):
        stem, ext = TYPICAL_FILES[i % len(TYPICAL_FILES)]
        name = stem.format(n=i + 1, d=i % 28 + 1, y=2024 + i % 3, q=i % 4 + 1) + "." + ext
        with open(folder / name, "wb") as f:
            f.truncate(rng.randint(2_000, 4_000_000))
        names.append(name)
    assert len(set(names)) == len(names) == 134
    return names


FIXTURES = {"100k": (make_100k, 101_000), "typical": (make_typical, 134)}


def place_fixture(kind: str, base: Path) -> tuple[Path, list[str]]:
    folder = base / f"rvf-p-{kind}" / f"rvf-{kind}"
    if folder.parent.exists():
        shutil.rmtree(folder.parent)
    folder.parent.mkdir(parents=True)
    names = FIXTURES[kind][0](folder)
    return folder, names


# Copy cases paste into a fresh folder holding one file (so "loaded" can be seen): on the fixtures'
# own volume, where both apps clone, or on another one (a disk image), where data really moves.
COPY_SOURCES = {
    "folder-10k": "a folder of 10,000 files of 4 KB",
    "files-10k": "10,000 selected files of 4 KB",
    "large": "two files of 1 GB",
}
VOLUME = FIX / "volume"


def make_copy_sources() -> dict[str, Path]:
    """The files to copy, and a list of the paths each case puts on the clipboard."""
    base = FIX / "copy-sources"
    small, large = base / "10k", base / "large"
    if not large.exists():
        shutil.rmtree(base, ignore_errors=True)
        small.mkdir(parents=True)
        rng = random.Random(7)
        for i in range(1, 10_001):
            (small / f"file-{i:05d}.dat").write_bytes(rng.randbytes(4096))
        large.mkdir()
        for i in (1, 2):
            with open(large / f"large-{i}.dat", "wb") as f:
                for _ in range(1024):
                    f.write(rng.randbytes(1 << 20))
    lists = {}
    for name, paths in {"folder-10k": [small], "files-10k": sorted(small.iterdir()), "large": sorted(large.iterdir())}.items():
        lists[name] = FIX / f"copy-{name}.txt"
        lists[name].write_text("\n".join(map(str, paths)) + "\n")
    return lists


def mount_volume():
    image = FIX / "volume.sparseimage"
    unmount_volume()
    image.unlink(missing_ok=True)
    VOLUME.mkdir(parents=True, exist_ok=True)
    subprocess.run(["hdiutil", "create", "-quiet", "-type", "SPARSE", "-size", "4g", "-fs", "APFS", "-volname", "rvf-volume",
                    str(image)], check=True)
    subprocess.run(["hdiutil", "attach", "-quiet", "-nobrowse", "-mountpoint", str(VOLUME), str(image)], check=True)


def unmount_volume():
    if VOLUME.is_mount():
        subprocess.run(["hdiutil", "detach", "-quiet", "-force", str(VOLUME)], check=True)
    (FIX / "volume.sparseimage").unlink(missing_ok=True)


def copy_destination(where: str, tag: str) -> Path:
    folder = (VOLUME if where == "volume" else FIX / "copies") / f"rvf-{tag}"
    folder.mkdir(parents=True)
    (folder / "here.txt").write_text("here")
    return folder


def probe(*args, env_extra=None) -> tuple[int, dict]:
    env = dict(os.environ, RUNE_EXPLORER_APP=str(BUNDLE))
    if opt.smoke:
        env["RVF_SMOKE"] = "1"
    env.update(env_extra or {})
    try:
        p = subprocess.run([str(PROBE), *map(str, args)], capture_output=True, text=True, timeout=180, env=env)
    except subprocess.TimeoutExpired:
        return 124, {"error": "probe timed out"}
    line = (p.stdout.strip().splitlines() or ["{}"])[-1]
    try:
        out = json.loads(line)
    except json.JSONDecodeError:
        out = {"error": f"bad probe output: {p.stdout[-300:]} {p.stderr[-300:]}"}
    return p.returncode, out


def measured(fn, record: dict) -> dict:
    """Runs fn() (one probe call), retrying runs the probe aborted for the window frame."""
    attempts = []
    for _ in range(3):
        rc, out = fn()
        attempts.append({"rc": rc, **out})
        if rc != 3:
            break
        time.sleep(0.5)
    record.update(attempts[-1])
    record["attempts"] = attempts
    record["valid"] = record["rc"] == 0 and "timeout" not in record and "error" not in record
    return record


# ---- input analysis ----------------------------------------------------------------------------

def arrow_latencies(posts, frames, window=150.0):
    out = []
    for p in posts:
        f = next((t for t in frames if t >= p), None)
        out.append(f - p if f is not None and f - p < window else None)
    return out


def scroll_stats(posts, frames):
    end = posts[-1] + 1000 / 120
    inside = [t for t in frames if posts[0] <= t <= end]
    gaps = [b - a for a, b in zip(inside, inside[1:])]
    dur = end - posts[0]
    return {
        "frames": len(inside),
        "duration_ms": dur,
        "fps": len(inside) / dur * 1000 if dur else None,
        "interval_ms": bench_meta.summary_stats(gaps),
        "first_response_ms": (inside[0] - posts[0]) if inside else None,
        "intervals_over_12_5ms": sum(g > 12.5 for g in gaps),
        "intervals": gaps,
    }


# ---- run ---------------------------------------------------------------------------------------

busy = busy_processes()
if not opt.smoke and (busy or tiler_running()):
    log(f"not quiet: builds {busy or 'none'}, Spaceman {'active' if tiler_running() else 'paused'}; "
        "wait for builds and pause Spaceman (or use --smoke)")
    sys.exit(2)
if not opt.smoke and finder_windows():
    log("close all Finder windows first (new ones would open as tabs of them)")
    sys.exit(2)

started = bench_meta.utc_now()
t_start = time.monotonic()
build()
if not opt.smoke and busy_processes():
    log(f"a build started meanwhile: {busy_processes()}")
    sys.exit(2)

FIX.mkdir(parents=True, exist_ok=True)
warm = {}
for kind in FIXTURES:
    folder, names = place_fixture(kind, FIX / "warm")
    names_file = FIX / f"names-{kind}.txt"
    names_file.write_text("\n".join(names) + "\n")
    rc, out = probe("prepare-finder", folder, FIXTURES[kind][1])
    if rc != 0 or not out.get("ok"):
        log(f"prepare-finder {kind}: {out}")
        if not opt.smoke:
            sys.exit(1)
    warm[kind] = (folder, names_file)
    log(f"fixture {kind}: {folder} ({len(names)} entries), Finder reopens it at the shared frame")


def fixture_for(kind, cache, tag):
    """The warm fixture, or a fresh copy never listed by either app."""
    folder, names_file = warm[kind]
    if cache == "warm":
        return folder, names_file
    return place_fixture(kind, FIX / "fresh" / tag)[0], names_file


def drop_fresh(tag):
    shutil.rmtree(FIX / "fresh" / tag, ignore_errors=True)


cases = []
for how in ("navigate", "open"):
    for cache in ("warm", "fresh"):
        for kind in FIXTURES:
            cases.append({"case": f"{how}-{cache}-{kind}", "how": how, "cache": cache, "fixture": kind, "runs": opt.runs})
for mode in ("arrows", "scroll-phased", "scroll-phaseless", "scroll-phaseless-continuous"):
    cases.append({"case": f"input-{mode}-100k", "how": "input", "mode": mode, "fixture": "100k", "cache": "warm",
                  "runs": opt.input_runs})
cases.append({"case": "relaunch-finder-typical", "how": "relaunch", "fixture": "typical", "cache": "warm",
              "runs": opt.relaunches - 1, "apps": ["finder"]})
for what in COPY_SOURCES:
    for where in ("same", "volume"):
        cases.append({"case": f"copy-{what}-{where}", "how": "copy", "what": what, "where": where, "fixture": "copy", "cache": "warm",
                      "runs": opt.copy_runs})
if opt.cases:
    wanted = set(opt.cases.split(","))
    cases = [c for c in cases if c["case"] in wanted]

copies = any(c["how"] == "copy" for c in cases)
if copies:
    copy_lists = make_copy_sources()
    shutil.rmtree(FIX / "copies", ignore_errors=True)
    mount_volume()

runs = []
for c in cases:
    apps = [a for a in c.get("apps", APPS) if a in APPS]
    expected = 1 if c["how"] == "copy" else FIXTURES[c["fixture"]][1]
    log(f"{c['case']}: {c['runs'] + 1} runs x {apps}")
    for i in range(c["runs"] + 1):
        # Alternate which app goes first, so drift and leftover cache effects don't favour one.
        order = apps if i % 2 == 0 else list(reversed(apps))
        for app in order:
            tag = f"{c['case']}-{app}-{i}"
            if c["how"] == "copy":
                folder = copy_destination(c["where"], tag)
            else:
                folder, names_file = fixture_for(c["fixture"], c["cache"], tag)
            record = {"case": c["case"], "app": app, "fixture": c["fixture"], "cache": c["cache"], "index": i,
                      "first": i == 0, "expected_count": expected, "busy_at_start": busy_processes(),
                      "tiler_running": tiler_running(), "t_offset_s": round(time.monotonic() - t_start, 3)}
            if c["how"] == "navigate":
                fn = lambda: probe("navigate", app, folder.parent, folder.name, expected, names_file)
            elif c["how"] == "open":
                frame = None
                if c["cache"] == "fresh" and app == "finder":
                    frame = {"RVF_FRAME": FINDER_FRESH_FRAME}
                elif c["cache"] == "fresh" and opt.rune_open_fresh_frame:
                    frame = {"RVF_FRAME": opt.rune_open_fresh_frame}
                if frame:
                    record["window_override"] = frame["RVF_FRAME"]
                fn = lambda: probe("open", app, folder, expected, names_file, env_extra=frame)
            elif c["how"] == "input":
                fn = lambda: probe("input", app, folder, expected, c["mode"])
            elif c["how"] == "copy":
                # A retry needs an empty folder again.
                def fn():
                    shutil.rmtree(folder)
                    copy_destination(c["where"], tag)
                    return probe("copy", app, folder, expected, copy_lists[c["what"]])
            else:
                fn = lambda: probe("relaunch-finder", folder, expected, names_file)
            measured(fn, record)
            if c["how"] == "input" and record["valid"]:
                if c["mode"] == "arrows":
                    record["latencies_ms"] = arrow_latencies(record["posts_ms"], record["frames_ms"])
                else:
                    record["scroll"] = scroll_stats(record["posts_ms"], record["frames_ms"])
            runs.append(record)
            if c["cache"] == "fresh":
                drop_fresh(tag)
            if c["how"] == "copy":
                shutil.rmtree(folder)
            summary = {k: record.get(k) for k in ("done_ms", "visible_ms", "first_ms", "loaded_ms", "valid")}
            log(f"  {tag}: {summary}{' ABORTED ' + str(record.get('aborted')) if record.get('aborted') else ''}")
            time.sleep(0.3)


# ---- summary -----------------------------------------------------------------------------------

def stats(values):
    values = [v for v in values if v is not None]
    return bench_meta.summary_stats(values) if values else None


summary = {}
for c in cases:
    for app in [a for a in c.get("apps", APPS) if a in APPS]:
        rs = [r for r in runs if r["case"] == c["case"] and r["app"] == app]
        first = next((r for r in rs if r["first"]), None)
        rest = [r for r in rs if not r["first"] and r["valid"]]
        s = {"valid_runs": len(rest), "invalid_runs": sum(not r["valid"] for r in rs if not r["first"])}
        if c["how"] in ("navigate", "open", "relaunch"):
            keys = ("visible_ms", "first_ms", "loaded_ms")
            s["first_run"] = {k: first.get(k) for k in (*keys, "valid")} if first else None
            for k in keys:
                s[k] = stats([r.get(k) for r in rest])
        elif c["how"] == "copy":
            s["first_run"] = {"done_ms": first.get("done_ms")} if first else None
            for k in ("first_item_ms", "done_ms"):
                s[k] = stats([r.get(k) for r in rest])
        elif c["mode"] == "arrows":
            lat = [x for r in rest for x in r["latencies_ms"]]
            s["presses"] = len(lat)
            s["missed_presses"] = sum(x is None for x in lat)
            s["latency_ms"] = stats(lat)
            s["first_run_latency_ms"] = stats(first.get("latencies_ms", [])) if first else None
        else:
            s["fps"] = stats([r["scroll"]["fps"] for r in rest])
            s["frames_per_run"] = stats([r["scroll"]["frames"] for r in rest])
            s["interval_ms"] = stats([g for r in rest for g in r["scroll"]["intervals"]])
            s["intervals_over_12_5ms"] = sum(r["scroll"]["intervals_over_12_5ms"] for r in rest)
            s["first_response_ms"] = stats([r["scroll"]["first_response_ms"] for r in rest])
        summary.setdefault(c["case"], {})[app] = s

command = ["scripts/bench-finder.sh", *(bench_meta.sanitize_path(root, a) if os.path.isabs(a) else a for a in sys.argv[2:])]
meta = bench_meta.base_metadata(root, "finder-vs-rune", command, dt=started,
                                binary=str(BINARY))
bundle_id = subprocess.run(["defaults", "read", str(BUNDLE / "Contents" / "Info"), "CFBundleIdentifier"],
                           capture_output=True, text=True).stdout.strip()
meta["rune_explorer"] = {
    "app": bench_meta.sanitize_path(root, BUNDLE),
    "bundle_id": bundle_id,
    "source_git": bench_meta.collect_git(RUNE_REPO),
    "binary_sha256": bench_meta._sha256_file(BINARY),
    "launched_with": {"RUNE_EXPLORER_BENCH": "1", "RUNE_EXPLORER_WINDOW_AT": "100,100"},
}
result = {
    **meta,
    "settings": {
        "window": {"x": 100, "y": 100, "w": 960, "h": 620},
        "finder_open_fresh_window": FINDER_FRESH_FRAME,
        "apps": APPS,
        "fixture_root": str(FIX),
        "fixtures": {k: {"expected_count": v[1]} for k, v in FIXTURES.items()},
        "copy_sources": COPY_SOURCES if copies else None,
        "cases": cases,
        "smoke": opt.smoke,
        "duration_s": round(time.monotonic() - t_start, 1),
    },
    "summary": summary,
    "runs": runs,
}
if opt.smoke:
    bench_meta.write_json(FIX / "smoke.json", result)
    log(f"smoke results (not published): {FIX / 'smoke.json'}")
else:
    out_dir = bench_meta.results_dir(root)
    stem = bench_meta.unique_stem(out_dir, "finder-vs-rune", started)
    bench_meta.write_json(out_dir / f"{stem}.json", result)
    bench_meta.write_csv(out_dir / f"{stem}.csv",
                         ["case", "app", "fixture", "cache", "index", "first", "valid", "window_ms", "visible_ms", "first_ms",
                          "loaded_ms", "first_item_ms", "done_ms", "worst_poll_ms", "polls", "aborted", "t_offset_s"], runs)
    log(f"wrote {out_dir / stem}.json and .csv")
shutil.rmtree(FIX / "fresh", ignore_errors=True)
if copies:
    unmount_volume()
    shutil.rmtree(FIX / "copy-sources", ignore_errors=True)
    shutil.rmtree(FIX / "copies", ignore_errors=True)
log(f"done in {time.monotonic() - t_start:.0f} s")
PY
