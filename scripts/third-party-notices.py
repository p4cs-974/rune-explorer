#!/usr/bin/env python3
"""Print the licence notices the app bundle has to carry: every crate linked into it, the file
icons, and the notices Rune keeps for what it embeds. bundle.sh writes them into the bundle.
"""
import json
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
TARGET = "aarch64-apple-darwin"
NAMES = ("license", "licence", "copying", "notice", "unlicense")


def licence_files(folder, stop):
    """The licence files beside a crate, or the nearest ones above it (workspaces keep one)."""
    while True:
        found = sorted(p for p in folder.iterdir() if p.is_file() and p.name.lower().startswith(NAMES))
        if found or folder == stop or folder.parent == folder:
            return found
        folder = folder.parent


def linked_crates():
    meta = json.loads(subprocess.check_output(
        ["cargo", "metadata", "--format-version=1", "--locked", "--filter-platform", TARGET], cwd=ROOT))
    nodes = {n["id"]: n for n in meta["resolve"]["nodes"]}
    seen, todo = set(), [meta["resolve"]["root"]]
    while todo:
        for dep in nodes[todo.pop()]["deps"]:
            if dep["pkg"] not in seen and any(k["kind"] is None for k in dep["dep_kinds"]):
                seen.add(dep["pkg"])
                todo.append(dep["pkg"])
    return sorted((p for p in meta["packages"] if p["id"] in seen), key=lambda p: (p["name"], p["version"]))


def main():
    texts, missing = {}, []
    for crate in linked_crates():
        folder = Path(crate["manifest_path"]).parent
        checkouts = [p for p in folder.parents if p.parent.parent.name == "checkouts"]
        files = licence_files(folder, checkouts[0] if checkouts else folder)
        label = f"{crate['name']} {crate['version']} ({crate['license'] or 'see below'})"
        if not files:
            missing.append(label)
        for file in files:
            texts.setdefault(file.read_text(errors="replace").strip(), []).append(label)
        for root in checkouts[:1]:
            notices = root / "THIRD_PARTY_NOTICES.md"
            if notices.is_file():
                texts.setdefault(notices.read_text().strip(), ["Third-party notices from Rune"])
    icons = ROOT / "assets/icons/pierre"
    for name in ("LICENSE", "NOTICE"):
        texts.setdefault((icons / name).read_text().strip(), []).append("File icons")

    print("Rune Explorer includes the software below, under these licences.")
    if missing:
        print("\nThese crates ship no licence file; their declared licence is in brackets:")
        print("\n".join(f"  {label}" for label in missing))
    for text, labels in texts.items():
        print("\n" + "=" * 80 + "\n" + "\n".join(dict.fromkeys(labels)) + "\n" + "-" * 80 + "\n" + text)
    for label in missing:
        print(f"no licence file: {label}", file=sys.stderr)


if __name__ == "__main__":
    main()
