#!/usr/bin/env python3
"""make-search-fixture.py [DIR] [--remove] [--seed N]

Makes (or removes) the deterministic search benchmark fixture: about 200,000 regular files in
a source-tree-like shape (nested folders 3-8 deep, folders of 5-500 entries, mixed extensions,
sizes 0.5-40 KB plus a few MB-sized files, some binary files with NULs, some visible folders
named in a root .gitignore, some hidden dotfolders), with planted needles for name and content
search. A hidden manifest (.manifest.json) records the expected counts.

DIR defaults to /tmp/rune-explorer-search-fixture. The script only deletes or overwrites a
folder that carries its own marker file (.rune-search-fixture).
"""
from __future__ import annotations

import argparse
import json
import os
import random
import shutil
import sys
import time
from pathlib import Path

DEFAULT_DIR = "/tmp/rune-explorer-search-fixture"
MARKER = ".rune-search-fixture"
MANIFEST = ".manifest.json"
MARKER_TEXT = "rune-explorer-search-fixture v1\n"

SEED = 20261218
TOTAL_FILES = 200_000
HIDDEN_FILES = 1_000
ROOT_DOTFILES = 2  # .gitignore, .editorconfig
HIDDEN_DIR_FILES = HIDDEN_FILES - ROOT_DOTFILES
BUILD_FILES = 3_800
MAIN_FILES = TOTAL_FILES - HIDDEN_FILES - BUILD_FILES  # 195,200

# Needles. Each is long enough that it cannot appear in generated names or text by accident.
RARE_NAME = "zqx-rare-name-9c1"
COMMON_NAME = "zqx-common-name-9c1"
RARE_CONTENT = "ZQX_RARE_CONTENT_9c1"
COMMON_CONTENT = "ZQX_COMMON_CONTENT_9c1"
NONE_TEXT = "ZQX_NEVER_PRESENT_9c1"
RARE_NAME_COUNT = 10
COMMON_NAME_COUNT = 20_000
RARE_CONTENT_COUNT = 10
COMMON_CONTENT_COUNT = 20_000

DIR_WORDS = [
    "src", "lib", "app", "packages", "components", "utils", "tests", "docs", "assets", "styles",
    "config", "hooks", "services", "models", "views", "api", "core", "common", "shared", "scripts",
    "data", "fixtures", "examples", "bench", "crates", "modules", "internal", "platform", "render",
    "widgets", "forms", "routes", "store", "theme", "icons", "fonts", "layouts", "pages", "features",
    "plugins", "workers", "server", "client", "proto", "schema", "migrations", "public", "private",
    "static", "media", "samples", "experiments", "legacy", "vendor", "third_party", "generated",
    "tmp", "cache", "logs", "reports", "archive", "templates", "helpers", "parsers", "dialogs",
]

STEM_WORDS = [
    "index", "main", "utils", "helpers", "button", "header", "footer", "modal", "store", "reducer",
    "actions", "parser", "lexer", "client", "server", "router", "config", "schema", "types", "model",
    "view", "controller", "service", "layout", "theme", "logger", "queue", "worker", "cache", "auth",
    "session", "token", "format", "date", "time", "string", "number", "array", "map", "set", "list",
    "tree", "graph", "node", "edge", "test", "mock", "fixture", "sample", "data", "file", "path",
    "dir", "entry", "reader", "writer", "stream", "buffer", "codec", "image", "audio", "video",
    "font", "icon", "color", "style", "grid", "table", "chart", "form", "input", "select", "slider",
    "dialog", "toast", "menu", "tabs", "panel", "card", "badge", "avatar", "tooltip", "spinner",
    "progress", "alert", "banner", "search", "filter", "sort", "page", "window", "screen", "event",
    "signal", "context", "provider", "wrapper", "factory", "builder", "loader", "runner", "checker",
]

TEXT_EXTS = [
    ("rs", 18), ("ts", 14), ("tsx", 6), ("js", 8), ("py", 8), ("md", 6), ("json", 6),
    ("toml", 2), ("yaml", 2), ("yml", 2), ("css", 3), ("html", 2), ("sh", 2), ("c", 3),
    ("h", 3), ("go", 2), ("java", 2), ("sql", 1), ("csv", 1), ("log", 2), ("txt", 4),
]
BINARY_EXTS = [
    ("png", 3), ("jpg", 2), ("jpeg", 1), ("gif", 1), ("bin", 3), ("o", 2), ("so", 1),
    ("pdf", 1), ("zip", 1), ("dat", 1),
]
BINARY_EXT_SET = {e for e, _ in BINARY_EXTS}

LINE_POOL = [
    b"use std::collections::HashMap;\n",
    b"use std::path::{Path, PathBuf};\n",
    b"import { useState, useEffect } from 'react';\n",
    b"export default function App() {\n",
    b"    return { ok: true, items: [] };\n",
    b"fn helper(value: usize) -> usize {\n",
    b"    let result = value.wrapping_add(1);\n",
    b"    // TODO: handle the edge case below\n",
    b"    if let Some(item) = items.get(index) {\n",
    b"        println!(\"{item:?}\");\n",
    b"    }\n",
    b"}\n",
    b"\n",
    b"# Overview\n",
    b"This module reads and writes the local data format.\n",
    b"- [x] document the public interface\n",
    b"- [ ] add more tests for malformed input\n",
    b"```\n",
    b"const cache = new Map<string, Entry>();\n",
    b"export async function load(path: string): Promise<Entry> {\n",
    b"    const response = await fetch(`/api/${path}`);\n",
    b"    return response.json();\n",
    b"}\n",
    b"class Builder {\n",
    b"    constructor(private readonly name: string) {}\n",
    b"    build(): Result { return { name: this.name, values: [] }; }\n",
    b"}\n",
    b"def parse(text: str) -> list[str]:\n",
    b"    lines = text.splitlines()\n",
    b"    return [line.strip() for line in lines if line.strip()]\n",
    b"def main() -> None:\n",
    b"    print(parse('a\\nb'))\n",
    b"{\n",
    b'  "name": "package",\n',
    b'  "version": "1.0.0",\n',
    b'  "private": true\n',
    b"}\n",
    b"/* layout and spacing */\n",
    b".container { display: flex; gap: 8px; }\n",
    b".row:hover { background: #f5f5f5; }\n",
    b'<div class="row"><span>label</span></div>\n',
    b"#!/usr/bin/env bash\n",
    b"set -euo pipefail\n",
    b'echo "done"\n',
    b"#include <stdint.h>\n",
    b"static int counter = 0;\n",
    b"void advance(void) { counter += 1; }\n",
    b"package main\n",
    b'func main() { println("hello") }\n',
    b"SELECT id, name FROM items WHERE active = 1;\n",
    b"id,name,value\n",
    b"2026-12-18 12:00:00 INFO request handled\n",
    b"2026-12-18 12:00:01 WARN retrying connection\n",
    b"// generated source line for the fixture\n",
]

# Visible build folders listed in the root .gitignore. Search must not read ignore files, so
# these files count in visible searches. Every folder holds 5-500 entries.
BUILD_LAYOUT = {
    "target": {
        "debug": 480,
        "release": 480,
        "debug-deps": 480,
        "release-deps": 480,
        "incremental": 480,
    },
    "node_modules": {
        "pkg-a": 160,
        "pkg-b": 160,
        "pkg-c": 160,
        "pkg-d": 160,
        "pkg-e": 160,
    },
    "dist": {
        "assets": 149,
        "css": 149,
        "js": 149,
        "maps": 149,
    },
}
BUILD_LOOSE_FILES = {"dist": 4}
BUILD_DIRS = ["target", "node_modules", "dist"]
HIDDEN_DIRS = [".git", ".cache", ".config"]


def fail(message: str) -> "None":
    print(f"make-search-fixture: {message}", file=sys.stderr)
    sys.exit(2)


def is_made_by_us(root: Path) -> bool:
    marker = root / MARKER
    if not marker.is_file():
        return False
    try:
        return marker.read_text(encoding="utf-8") == MARKER_TEXT
    except OSError:
        return False


def remove_fixture(root: Path) -> None:
    if not root.exists() and not root.is_symlink():
        print(f"not present: {root}")
        return
    if root.is_symlink() or not root.is_dir():
        fail(f"not a folder: {root}")
    if not is_made_by_us(root):
        fail(f"refusing to remove {root}: it has no {MARKER} marker, so it wasn't made by this script")
    shutil.rmtree(root)
    print(f"removed {root}")


def weighted_choice(rng: random.Random, items: list[tuple[str, int]]) -> str:
    total = sum(w for _, w in items)
    r = rng.randrange(total)
    for value, weight in items:
        if r < weight:
            return value
        r -= weight
    raise AssertionError("unreachable")


def build_visible_dirs(rng: random.Random) -> list[str]:
    """Directory paths (relative to root; "" is root) for the main visible tree."""
    dirs = [""]
    i = 0
    while i < len(dirs):
        rel = dirs[i]
        depth = 0 if rel == "" else rel.count("/") + 1
        i += 1
        if depth == 0:
            n = 10
        elif depth == 1:
            n = rng.randint(6, 10)
        elif depth == 2:
            n = rng.randint(5, 8)
        elif depth == 3:
            n = rng.randint(1, 4) if rng.random() < 0.55 else 0
        elif depth == 4:
            n = rng.randint(1, 3) if rng.random() < 0.40 else 0
        elif depth == 5:
            n = rng.randint(1, 3) if rng.random() < 0.30 else 0
        elif depth == 6:
            n = rng.randint(1, 2) if rng.random() < 0.25 else 0
        elif depth == 7:
            n = 1 if rng.random() < 0.25 else 0
        else:
            n = 0
        if n == 0:
            continue
        words = DIR_WORDS[:]
        rng.shuffle(words)
        for name in words[:n]:
            dirs.append(name if rel == "" else f"{rel}/{name}")
    return dirs


def allocate_files(rng: random.Random, subdir_counts: dict[str, int], total: int) -> dict[str, int]:
    """Splits `total` files over the eligible directories, each folder ending with 5-500 entries."""
    eligible = sorted(subdir_counts)
    mins: dict[str, int] = {}
    caps: dict[str, int] = {}
    weights: dict[str, float] = {}
    for rel in eligible:
        ns = subdir_counts[rel]
        mins[rel] = max(0, 5 - ns)
        caps[rel] = 500 - ns
        weights[rel] = rng.random() ** 2 * 5.0 + 0.05
    if sum(mins.values()) > total:
        raise AssertionError("too few files for the minimum folder size")
    if sum(caps.values()) < total:
        raise AssertionError(f"tree capacity {sum(caps.values())} is below {total} files")
    remaining = total - sum(mins.values())
    wsum = sum(weights.values())
    alloc = {
        rel: min(caps[rel], mins[rel] + int(remaining * weights[rel] / wsum))
        for rel in eligible
    }
    left = total - sum(alloc.values())
    order = eligible[:]
    rng.shuffle(order)
    j = 0
    while left > 0:
        rel = order[j % len(order)]
        if alloc[rel] < caps[rel]:
            alloc[rel] += 1
            left -= 1
        j += 1
    assert sum(alloc.values()) == total
    return alloc


def generate(root: Path) -> dict:
    rng = random.Random(SEED)
    content_rng = random.Random(SEED ^ 0x9E3779B97F4A7C15)

    # ---- plan the main directory tree -------------------------------------------------------
    dirs = build_visible_dirs(rng)  # "" is the root
    subdir_counts: dict[str, int] = {}
    for rel in dirs:
        if rel == "":
            continue
        parent = rel.rsplit("/", 1)[0] if "/" in rel else ""
        subdir_counts[parent] = subdir_counts.get(parent, 0) + 1
    eligible = sorted(d for d in dirs if d != "" and d.count("/") + 1 >= 3)

    alloc = allocate_files(rng, {d: subdir_counts.get(d, 0) for d in eligible}, MAIN_FILES)
    for d in eligible:
        assert 5 <= alloc[d] + subdir_counts.get(d, 0) <= 500, d
    for d in dirs:
        if d != "" and d not in eligible:
            depth = d.count("/") + 1
            assert depth < 3 and 5 <= subdir_counts.get(d, 0) <= 500, (d, subdir_counts.get(d, 0))
    assert 5 <= subdir_counts[""] <= 500

    # Hidden dotfolders: three under the root and one nested inside a visible folder with room
    # for one more entry. All files inside them are hidden; default searches don't see them.
    hidden_parents = [d for d in eligible if alloc[d] + subdir_counts.get(d, 0) <= 497]
    assert hidden_parents
    nested_hidden = f"{rng.choice(sorted(hidden_parents))}/.hidden-cache"
    hidden_dirs = [*HIDDEN_DIRS, nested_hidden]
    hidden_alloc = {
        ".git": 420,
        ".cache": 250,
        ".config": 110,
        nested_hidden: HIDDEN_DIR_FILES - 420 - 250 - 110,
    }
    assert sum(hidden_alloc.values()) == HIDDEN_DIR_FILES
    if hidden_alloc[nested_hidden] > 500:
        raise AssertionError("hidden folder too full")

    # Build folder dirs and their allocations.
    build_subdirs: dict[str, int] = {}
    for top, kids in BUILD_LAYOUT.items():
        for kid, n in kids.items():
            build_subdirs[f"{top}/{kid}"] = n
        build_subdirs[top] = BUILD_LOOSE_FILES.get(top, 0)
    assert sum(build_subdirs.values()) == BUILD_FILES
    for top, kids in BUILD_LAYOUT.items():
        assert 5 <= len(kids) + build_subdirs[top] <= 500
        assert 5 <= kids[next(iter(kids))] <= 500

    all_dirs = set(dirs) | set(build_subdirs) | set(hidden_dirs)

    # ---- plan every file --------------------------------------------------------------------
    # Record: [dir_rel, leaf, ext, binary, size, plant_name, plant_content, hidden, top]
    records: list[list] = []
    ext_table = TEXT_EXTS + BINARY_EXTS

    big_positions = set(rng.sample(range(MAIN_FILES), 12))
    file_ordinal = 0
    for dir_rel in eligible:
        n = alloc[dir_rel]
        taken: set[str] = set()
        top = dir_rel.split("/", 1)[0]
        for _ in range(n):
            ext = weighted_choice(rng, ext_table)
            binary = ext in BINARY_EXT_SET
            w1 = rng.choice(STEM_WORDS)
            if rng.random() < 0.30:
                stem = f"{w1}_{rng.choice(STEM_WORDS)}"
            else:
                stem = w1
            if rng.random() < 0.25:
                stem = f"{stem}-{rng.randint(2, 99)}"
            leaf = f"{stem}.{ext}"
            k = 2
            while leaf in taken:
                leaf = f"{stem}-{k}.{ext}"
                k += 1
            taken.add(leaf)
            r = rng.random()
            if r < 0.62:
                size = rng.randint(512, 3072)
            elif r < 0.94:
                size = rng.randint(3072, 10240)
            else:
                size = rng.randint(10240, 40960)
            if file_ordinal in big_positions:
                size = rng.randint(1_000_000, 4_000_000)
            file_ordinal += 1
            records.append([dir_rel, leaf, ext, binary, size, None, None, False, top])

    # Visible build files.
    for dir_rel in sorted(build_subdirs):
        taken = set()
        top = dir_rel.split("/", 1)[0]
        for _ in range(build_subdirs[dir_rel]):
            if dir_rel.startswith("target"):
                ext = rng.choice(["o", "o", "rmeta", "d", "bin"])
                binary = ext in ("o", "rmeta", "bin")
                stem = rng.choice(["module", "build", "output", "artifact", "compile"]) + f"_{rng.randint(1, 9999)}"
            elif dir_rel.startswith("node_modules"):
                ext = rng.choice(["js", "json", "ts", "md", "map"])
                binary = ext == "map"
                stem = rng.choice(STEM_WORDS) + f"_{rng.randint(1, 9999)}"
            else:
                ext = rng.choice(["js", "css", "html", "map", "png", "txt"])
                binary = ext in ("map", "png")
                stem = rng.choice(["bundle", "chunk", "index", "style", "vendor"]) + f"_{rng.randint(1, 9999)}"
            leaf = f"{stem}.{ext}"
            k = 2
            while leaf in taken:
                leaf = f"{stem}-{k}.{ext}"
                k += 1
            taken.add(leaf)
            r = rng.random()
            if r < 0.70:
                size = rng.randint(512, 4096)
            elif r < 0.96:
                size = rng.randint(4096, 16384)
            else:
                size = rng.randint(16384, 40960)
            records.append([dir_rel, leaf, ext, binary, size, None, None, False, top])

    # Hidden files (in dotfolders).
    for dir_rel in hidden_dirs:
        taken = set()
        top = dir_rel.split("/", 1)[0]
        for _ in range(hidden_alloc[dir_rel]):
            if dir_rel == ".git" and rng.random() < 0.55:
                ext = rng.choice(["pack", "idx", "bitmap", "log"])
                binary = ext in ("pack", "idx", "bitmap")
                stem = rng.choice(["pack", "objects", "refs", "index", "head"]) + f"-{rng.randint(1, 99999)}"
            else:
                ext = rng.choice(["json", "txt", "db", "log", "bin", "md"])
                binary = ext in ("db", "bin")
                stem = rng.choice(["state", "history", "metadata", "settings", "session", "index"]) + f"-{rng.randint(1, 99999)}"
            leaf = f"{stem}.{ext}"
            k = 2
            while leaf in taken:
                leaf = f"{stem}-{k}.{ext}"
                k += 1
            taken.add(leaf)
            size = rng.randint(512, 4096) if rng.random() < 0.85 else rng.randint(4096, 16384)
            records.append([dir_rel, leaf, ext, binary, size, None, None, True, top])

    assert len(records) == TOTAL_FILES - ROOT_DOTFILES
    visible = [i for i, r in enumerate(records) if not r[7]]
    assert len(visible) == TOTAL_FILES - HIDDEN_FILES

    # ---- plant needles ----------------------------------------------------------------------
    # Common name: 20,000 visible files.
    common_name_idx = set(rng.sample(visible, COMMON_NAME_COUNT))
    for i in common_name_idx:
        records[i][5] = "common"

    # Rare name: 10 items, one from each of 10 distinct top-level folders, including a build
    # folder, never the same file as a common-name plant.
    by_top: dict[str, list[int]] = {}
    for i in visible:
        if i not in common_name_idx:
            by_top.setdefault(records[i][8], []).append(i)
    tops = sorted(by_top)
    rng.shuffle(tops)
    chosen_tops: list[str] = []
    for t in tops:
        if t in BUILD_DIRS and len(chosen_tops) < 9:
            chosen_tops.append(t)
        if len(chosen_tops) >= RARE_NAME_COUNT:
            break
    for t in tops:
        if len(chosen_tops) >= RARE_NAME_COUNT:
            break
        if t not in chosen_tops:
            chosen_tops.append(t)
    assert len(chosen_tops) == RARE_NAME_COUNT
    for t in chosen_tops:
        pick = content_rng.choice(by_top[t])
        records[pick][5] = "rare"

    # Content plants: only visible text files.
    text_visible = [i for i in visible if not records[i][3]]
    common_content_idx = set(content_rng.sample(text_visible, COMMON_CONTENT_COUNT))
    for i in common_content_idx:
        records[i][6] = "common"
    rare_candidates: dict[str, list[int]] = {}
    for i in text_visible:
        if i not in common_content_idx:
            rare_candidates.setdefault(records[i][8], []).append(i)
    r_tops = [t for t in sorted(rare_candidates) if t in BUILD_DIRS]
    r_tops += [t for t in rare_candidates if t not in BUILD_DIRS]
    content_rng.shuffle(r_tops)
    # Keep a build top-level first so at least one rare content file is in ignored build folders.
    r_tops.sort(key=lambda t: 0 if t in BUILD_DIRS else 1)
    picked_rare_content = 0
    for t in r_tops:
        if picked_rare_content >= RARE_CONTENT_COUNT:
            break
        pick = content_rng.choice(rare_candidates[t])
        if records[pick][6] is not None:
            continue
        records[pick][6] = "rare"
        picked_rare_content += 1
    assert picked_rare_content == RARE_CONTENT_COUNT
    assert sum(1 for r in records if r[5] == "common") == COMMON_NAME_COUNT
    assert sum(1 for r in records if r[5] == "rare") == RARE_NAME_COUNT
    assert sum(1 for r in records if r[6] == "common") == COMMON_CONTENT_COUNT
    assert sum(1 for r in records if r[6] == "rare") == RARE_CONTENT_COUNT

    # Rename name-planted files, keeping leaf names unique in each folder.
    taken_per_dir: dict[str, set[str]] = {}
    for r in records:
        if not r[7]:
            taken_per_dir.setdefault(r[0], set()).add(r[1])
    for r in records:
        if not r[7] and r[5] is not None:
            taken_per_dir[r[0]].discard(r[1])
    seq = {"common": 0, "rare": 0}
    for r in records:
        kind = r[5]
        if kind is None:
            continue
        seq[kind] += 1
        taken = taken_per_dir.setdefault(r[0], set())
        if kind == "common":
            leaf = f"{COMMON_NAME}-{seq[kind]:05d}.{r[2]}"
        else:
            leaf = f"{RARE_NAME}-{seq[kind]:02d}.{r[2]}"
        assert leaf not in taken
        taken.add(leaf)
        r[1] = leaf

    # ---- write everything -------------------------------------------------------------------
    for rel in sorted(all_dirs):
        (root / rel if rel else root).mkdir(parents=True, exist_ok=True)

    pool = b"".join(LINE_POOL)
    corpus = pool * (8 * 1024 * 1024 // len(pool) + 1)
    low = corpus.lower()
    for tok in (RARE_NAME, COMMON_NAME, RARE_CONTENT, COMMON_CONTENT, NONE_TEXT):
        assert tok.lower().encode() not in low, tok
    corpus_len = len(corpus)

    text_files = 0
    binary_files = 0
    bytes_written = 0
    for dir_rel, leaf, ext, binary, size, plant_name, plant_content, hidden, top in records:
        path = root / dir_rel / leaf if dir_rel else root / leaf
        if binary:
            data = b"\0" + content_rng.randbytes(size - 1) if size >= 1 else b"\0"
            binary_files += 1
        else:
            header = f"// {leaf}\n".encode()
            needle = b""
            if plant_content == "common":
                needle = f"// marker: {COMMON_CONTENT}\n".encode()
            elif plant_content == "rare":
                needle = f"// marker: {RARE_CONTENT}\n".encode()
            body_len = size - len(header) - len(needle)
            if body_len < 0:
                header = header[: max(0, size - len(needle))]
                body_len = max(0, size - len(header) - len(needle))
            off = content_rng.randrange(0, corpus_len - body_len) if body_len < corpus_len else 0
            data = header + needle + corpus[off:off + body_len]
            assert len(data) == size
            text_files += 1
        fd = os.open(path, os.O_CREAT | os.O_WRONLY | os.O_TRUNC, 0o644)
        try:
            view = memoryview(data)
            while view:
                n = os.write(fd, view)
                view = view[n:]
        finally:
            os.close(fd)
        bytes_written += len(data)

    # Root dotfiles (hidden): .gitignore lists the visible build folders; search must NOT read
    # ignore files (they are listed items too), so those folders count in visible searches.
    gitignore = ("\n".join(f"{d}/" for d in BUILD_DIRS) + "\n").encode()
    editorconfig = b"root = true\n\n[*]\nindent_style = space\nindent_size = 4\n"
    for name, data in ((".gitignore", gitignore), (".editorconfig", editorconfig)):
        fd = os.open(root / name, os.O_CREAT | os.O_WRONLY | os.O_TRUNC, 0o644)
        try:
            os.write(fd, data)
        finally:
            os.close(fd)
        bytes_written += len(data)

    manifest = {
        "schema": 1,
        "name": "rune-explorer-search-fixture",
        "seed": SEED,
        "total_files": TOTAL_FILES,
        "visible_files": TOTAL_FILES - HIDDEN_FILES,
        "hidden_files": HIDDEN_FILES,
        "ignored_build_files": BUILD_FILES,
        "main_files": MAIN_FILES,
        "dirs": len(all_dirs),
        "bytes": bytes_written,
        "text_files": text_files,
        "binary_files": binary_files,
        "main_tree_file_depth_range": [3, 8],
        "file_depth_range": [1, 8],
        "file_size_range": [512, 4_000_000],
        "hidden_dirs": hidden_dirs,
        "ignored_build_dirs": BUILD_DIRS,
        "needles": {
            "names": {
                "rare": {"text": RARE_NAME, "expected": RARE_NAME_COUNT},
                "common": {"text": COMMON_NAME, "expected": COMMON_NAME_COUNT},
                "none": {"text": NONE_TEXT, "expected": 0},
            },
            "contents": {
                "rare": {"text": RARE_CONTENT, "expected": RARE_CONTENT_COUNT},
                "common": {"text": COMMON_CONTENT, "expected": COMMON_CONTENT_COUNT},
                "none": {"text": NONE_TEXT, "expected": 0},
            },
        },
        "manifest_note": "manifest and marker are dotfiles; queries run with hidden=false",
    }
    return manifest


def main() -> None:
    ap = argparse.ArgumentParser(prog="make-search-fixture.py", description=__doc__.splitlines()[0])
    ap.add_argument("dir", nargs="?", default=DEFAULT_DIR)
    ap.add_argument("--remove", action="store_true", help="remove the fixture (only if made by this script)")
    ap.add_argument("--seed", type=int, default=None, help="fixture seed (default 20261218)")
    args = ap.parse_args()
    global SEED
    if args.seed is not None:
        SEED = args.seed

    root = Path(args.dir)
    if args.remove:
        remove_fixture(root)
        return

    start = time.monotonic()
    if root.exists() or root.is_symlink():
        if root.is_symlink() or not root.is_dir():
            fail(f"not a folder: {root}")
        if not is_made_by_us(root):
            fail(
                f"refusing to touch {root}: it has no {MARKER} marker, so it wasn't made by this script "
                f"(pass --remove only for a folder this script made)"
            )
        shutil.rmtree(root)
    root.parent.mkdir(parents=True, exist_ok=True)
    root.mkdir(mode=0o755)
    (root / MARKER).write_text(MARKER_TEXT, encoding="utf-8")

    manifest = generate(root)
    (root / MANIFEST).write_text(json.dumps(manifest, indent=2) + "\n", encoding="utf-8")
    elapsed = time.monotonic() - start
    mb = manifest["bytes"] / (1024 * 1024)
    print(
        f"made search fixture {root}: {manifest['total_files']} files "
        f"({manifest['visible_files']} visible, {manifest['hidden_files']} hidden), "
        f"{manifest['dirs']} dirs, {mb:.1f} MiB in {elapsed:.1f} s"
    )


if __name__ == "__main__":
    main()
