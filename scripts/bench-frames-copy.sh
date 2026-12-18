#!/usr/bin/env bash
# bench-frames-copy.sh
# bench-frames.sh while a copy runs: the same scripted session in the 100k folder, with a folder
# of 200,000 small files dropped onto the window half a second before the first key. The files
# come from another volume (a disk image), so every one is really copied. Fails if the copy ended
# before the session did, since the last frames would then be measured with nothing running.
# Everything lives in a fresh folder under /private/tmp and is removed at the end.
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
COUNT="${COPY_FILES:-200000}"

WORK="$(mktemp -d /private/tmp/rex-frames-copy.XXXXXX)"
cleanup() {
    [ -d "$WORK/volume/many" ] && hdiutil detach -quiet -force "$WORK/volume"
    rm -rf "$WORK"
}
trap cleanup EXIT

"$ROOT/scripts/make-fixture.sh" "$WORK/100k"
mkdir "$WORK/volume"
hdiutil create -quiet -type SPARSE -size 4g -fs APFS -volname rex-frames-copy "$WORK/image.sparseimage"
hdiutil attach -quiet -nobrowse -mountpoint "$WORK/volume" "$WORK/image.sparseimage"

python3 - "$WORK" "$COUNT" "$ROOT/scripts/arrow-scroll.json" <<'PY'
import json, os, sys
work, count, script = sys.argv[1], int(sys.argv[2]), json.load(open(sys.argv[3]))
many = f"{work}/volume/many"
for d in range(count // 1000):
    os.makedirs(f"{many}/{d:04d}")
    for i in range(1000):
        with open(f"{many}/{d:04d}/{i:04d}.dat", "wb") as f:
            f.write(b"x" * 1024)
script["events"].insert(0, {"t": 2.5, "drop_files": {"paths": [many], "at": [600, 350]}})
json.dump(script, open(f"{work}/script.json", "w"))
PY

RUNE_EXPLORER_SCRIPT="$WORK/script.json" "$ROOT/scripts/bench-frames.sh" "$WORK/100k"

copied="$(find "$WORK/100k" -name '*.dat' | wc -l | tr -d ' ')"
echo "bench-frames-copy: $copied of $COUNT files copied when the session ended"
if [ "$copied" -eq 0 ] || [ "$copied" -ge "$COUNT" ]; then
    echo "bench-frames-copy: the copy wasn't running for the whole session; result not valid" >&2
    exit 1
fi
