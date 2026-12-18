<p align="center">
  <img src="brand/dist/macos/AppIcon-Split.png" width="160" alt="Rune Explorer icon">
</p>

# Rune Explorer

A macOS file explorer project built on [Rune](https://github.com/anomalyco/rune), a native Rust UI framework.

## Build and run

```sh
cargo build --release
./target/release/rune-explorer [PATH]   # opens PATH, or your home folder
```

Keys: ↑/↓, Home/End select; type a name's first letters to jump to it; Return or ⌘↓ opens;
⌘↑ goes to the enclosing folder; ⌘[ / ⌘] (or ⌘← / ⌘→) go back and forward; ⌘⇧. shows hidden
files (or use the eye button at the top right). Double-click opens; files open in their default
app, folders and symlinks to folders open in place. Names sort folders first, then naturally
(`file9` before `file10`). File icons are Pierre's file-tree set (see THIRD_PARTY_NOTICES.md).

## Tests and benchmarks

```sh
cargo test --release                                       # unit + headless UI tests
scripts/make-fixture.sh /tmp/rune-explorer-fixture-100k    # 100k-entry folder
cargo test --release -- --ignored --nocapture              # headless 100k frame times, push microbench
CARGO_TARGET_DIR=target/bench cargo build --release --features bench   # Rune tooling + frame logs
target/bench/release/rune-explorer --snap shot.png         # headless render
scripts/bench-startup.sh 15                                # cold start → first presented frame (real window)
RUNE_EXPLORER_BIN=target/bench/release/rune-explorer scripts/bench-frames.sh   # real-window frame times
```

`scripts/bench-sortkey.sh` and `scripts/bench-headless.sh` are headless. The real-window scripts
launch the app normally; see `bench/README.md` for the inactive/placed mode and the result
format. Raw results go to `bench/results/`.
