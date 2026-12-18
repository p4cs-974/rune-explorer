#!/usr/bin/env bash
# make-fixture.sh <dir> [count=100000] — fill <dir> with empty files, ~1% subdirs and a few dotfiles; prints elapsed seconds.
set -euo pipefail

if [ "$#" -lt 1 ]; then
    echo "usage: $0 <dir> [count=100000]" >&2
    exit 2
fi

exec python3 - "$@" <<'PY'
import os
import sys
import time

root = sys.argv[1]
count = int(sys.argv[2]) if len(sys.argv) > 2 else 100000

start = time.monotonic()
os.makedirs(root, exist_ok=True)
os.chdir(root)

for i in range(1, count + 1):
    fd = os.open(f"file-{i:06d}.txt", os.O_CREAT | os.O_WRONLY, 0o644)
    os.close(fd)

for i in range(1, count // 100 + 1):
    try:
        os.mkdir(f"dir-{i:05d}")
    except FileExistsError:
        pass

for name in (".DS_Store", ".hidden-1", ".hidden-2", ".hidden-3", ".hidden-4"):
    fd = os.open(name, os.O_CREAT | os.O_WRONLY, 0o644)
    os.close(fd)

print(f"{time.monotonic() - start:.3f}")
PY
