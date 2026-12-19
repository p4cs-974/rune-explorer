# Search runs in-process; Blood Tools are an opt-in toggle

Search is built on ripgrep's Rust crates (`ignore` + `grep-searcher`) running inside the app, so queries stream results and cancel cleanly without spawning a process per keystroke. Blood's `bfd` and `bgrep` are faster in places, but as of December 2026 they ship only as closed, ad-hoc-signed arm64 binaries reachable as subprocesses, with uneven flags (`bgrep` has `--json` but no result cap, `bfd` the reverse) and near-daily releases. A file manager that runs unaudited binaries on every query invites the trust objection that dogged earlier launches. So the Blood Tools sit behind a toggle, and the app installs and updates them itself.

## Consequences

- Homebrew-core's `bgrep` is an unrelated tool; the app must never pick up a `bgrep` from PATH without checking it's Blood's.
- The two search backends must return the same result shape, so features above search don't know which one ran.
- The app installs the Blood Tools into its own folder (`~/Library/Application Support/Rune Explorer/bin`) from the `anomalyco/tap` formula, never from Homebrew or PATH. A build is identified by its sha256, not its version number, because the same version has shipped as two different files. A new build is downloaded without the quarantine flag (quarantined copies are killed before they run), checked against the formula's sha256, smoke-tested with `--version` and `--help` for the flags search needs, then swapped in atomically. If a flag is missing, the old build stays.
- Updates run only when the user presses Update next to the Blood Tools in Settings. A daily check of the tap shows when one is available.
