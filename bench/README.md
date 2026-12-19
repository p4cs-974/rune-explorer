# Rune Explorer benchmarks

Raw benchmark results live here under `bench/results/` (not git-ignored), ready to be published
with charts. Every new result file is self-describing JSON (plus CSV for startup runs and the raw
JSONL frame log for windowed runs) with machine metadata, git state, build configuration and raw
samples, not only summaries.

## Benchmarks

| Benchmark | Script | What it measures | Windowed? |
|---|---|---|---|
| Startup | `scripts/bench-startup.sh [N=20] [PATH]` | Process start -> first presented frame and directory loaded (`rune::process_age`, `src/bench.rs`), wall-clock cross-check, and Rune launch marks (`bench marks {json}`) used for the AppKit-vs-ours split. First run is discarded as a warm-up. | Yes (real window) |
| Startup of several builds | `scripts/bench-startup-ab.py ROUNDS PATH LABEL=BINARY...` | The same startup times for several builds, launch by launch in a rotating order, so the machine's load falls on all alike. Give one binary twice as a control: runs one after another can differ by 4 ms with the same binary. | Yes (real window) |
| Frames | `RUNE_EXPLORER_BIN=target/bench/release/rune-explorer scripts/bench-frames.sh [PATH]` | Per-frame interval, CPU, total and stage times during a scripted 12 s arrow/scroll session on the 100k fixture (`RUNE_FRAME_LOG` + `--window-script`; needs Rune `frame-profile`, in this crate `--features bench`). | Yes (real window) |
| Frames during a copy | `RUNE_EXPLORER_BIN=target/bench/release/rune-explorer scripts/bench-frames-copy.sh` | The same session in a fresh 100k folder while 200,000 small files are copied in from a disk image, dropped on the window with the window script's `drop_files`. Fails if the copy ended before the session did. | Yes (real window) |
| Search | `scripts/bench-search.sh [--runs N=10] [--cancel-samples N=20]` | `search::run` for names and contents, with text found in 10 files, in 20,000 (the limit) and in none: time to the first results and to all of them, for the Built-in Search and, when the app has installed them, the Blood Tools; and how long a search takes to stop once cancelled. Backends alternate, the first repetition is dropped, and a wrong number of results fails the run. No window: the list's drawing isn't in it. | No |
| Sort keys | `scripts/bench-sortkey.sh` | `Listing::push` of 101k shuffled fixture names in the reader's batch sizes, 20 repetitions, three orderings: case-insensitive without packed keys, with packed `u128` keys (v0.0.0), and natural order with packed keys (current). Crate in `bench/sortkey/`, every push recorded. | No |
| Headless | `scripts/bench-headless.sh` | Runs `cargo test --release -- --ignored --nocapture`, without the search and Blood Tools tests: headless 100k streaming/arrow-down/wheel CPU frame times in `src/app.rs` and the `Listing::push` microbench in `src/listing.rs`. No window, no GPU. | No |
| Frame summary | `python3 scripts/frames-summary.py [--json] <log.jsonl>` | Summarizes any Rune frame log (live-window JSONL, headless JSONL or `--trace` JSONL): n, p50, p95, p99, max and over-8.33/16.7 ms counts. `--json` prints the summary object. | No |

Requirements: `cargo build --release` for startup and headless; `CARGO_TARGET_DIR=target/bench
cargo build --release --features bench` for frames and tooling; the 100k fixture at `/tmp/rune-explorer-fixture-100k` (`scripts/make-fixture.sh`), created
by `bench-frames.sh` when missing (headless fails early if it is missing). Search needs its own
fixture: `scripts/make-search-fixture.py /tmp/rune-explorer-search-fixture`.

`scripts/bench-startup.sh` is paired with `src/bench.rs`: with `RUNE_EXPLORER_BENCH=1` the app
prints `bench first_frame_ms=.. rows=..`, `bench loaded_ms=.. rows=..` and, after the first
presented frame, `bench marks {json}`. With `RUNE_EXPLORER_BENCH_EXIT=1` it exits once both the
loaded line and first-frame+marks are printed.

## File naming and layout

All timestamps are UTC and the filename stamp is the run start time
(`YYYYMMDDTHHMMSSZ`, e.g. `20261218T031501Z`); if a stem already exists, `-2`, `-3`, ... is added.

```
bench/results/
  startup-<timestamp>.json        # metadata + all runs (marks per run) + summary + AppKit split
  startup-<timestamp>.csv         # one row per run (including warm-up), marks flattened
  startup-ab-<timestamp>.json     # metadata + every launch of each build + summary
  frames-<timestamp>.jsonl        # raw RUNE_FRAME_LOG JSONL, one live-window frame per line
  frames-<timestamp>.json         # metadata + run settings + frames-summary.py summary
  headless-<timestamp>.json       # metadata + parsed headless frame times + push microbench
  search-<timestamp>.json         # metadata + every run and cancellation + summary
  historical/                     # imported pre-infrastructure data (see below)
```

## Shared metadata (all new result JSON)

Every `startup-*.json`, `frames-*.json` and `headless-*.json` starts with these keys (built by
`scripts/bench_meta.py`):

- `schema_version`: `1`
- `benchmark`: `"startup"` | `"frames"` | `"headless"`
- `timestamp`: ISO-8601 UTC, e.g. `2026-12-18T03:15:01Z`
- `command`: invocation of the bench script as argv list (headless also has `test_command`)
- `git`: `{ head, branch, dirty, porcelain_count }` (`porcelain_count` = lines in
  `git status --porcelain`)
- `build`: `{ cargo_profile, cargo_features, cargo_features_inferred_from_path,
  cargo_toml_profile_release, cargo_toml_crate_features, rune_dependency }`; for binary benches
  also `{ binary, binary_bytes, binary_sha256, binary_mtime }`. `cargo_features` is `["bench"]` for
  `target/bench/release/...` and `[]` for `target/release/...` when inferred from the path; set
  `RUNE_EXPLORER_FEATURES=bench,...` to override. `binary` is repo-relative.
- `machine`: `{ model, chip, memory_bytes, memory_gib, macos: { product_name, version, build },
  displays: [{ name, connection, resolution, refresh_hz, pixels, main, online }] }` from
  `sysctl -n hw.model`, `sysctl -n machdep.cpu.brand_string`, `sysctl -n hw.memsize`, `sw_vers`,
  `system_profiler SPDisplaysDataType -json` (serial numbers and display IDs stripped). Paths in
  the repo are repo-relative and `$HOME` is written as `~`.

### `startup-<timestamp>.json`

- `binary_command`: binary path (repo-relative) plus optional fixture argument
- `settings`: `runs_requested`, `warmup_runs`, `measured_runs`, `path`, `window_at`,
  `launch`, `env`, `marks_line`, `csv`
- `runs[]` (every run, warm-up included): `run`, `warmup`, `first_frame_ms`, `loaded_ms`,
  `wall_ms`, `rows_first`, `rows_loaded`, `marks_ms` (map name -> ms since process start, or null),
  `metrics` (Rune marks metrics), `notes` (Rune marks notes), `appkit_split`
  (`app_object_ms`, `window_native_ms`, `appkit_ms`, `ours_ms`)
- `summary`: nearest-rank `min`/`p50`/`p95`/`max` + `n` for `first_frame_ms`, `loaded_ms`,
  `wall_ms`; `rows.first_frame`/`rows.loaded`; `appkit_split` with the same stats for each split
  component and the `definition` text
- `startup-<timestamp>.csv`: columns `run, warmup, first_frame_ms, loaded_ms, wall_ms,
  rows_first, rows_loaded, app_object_ms, window_native_ms, appkit_ms, ours_ms`, then
  `mark_<name>_ms` for every mark seen and `metric_<name>` for every metric seen.

### Launch marks and the AppKit-vs-ours split

`bench marks` JSON shape: `{"unit": "ms_since_process_start", "marks": {name: ms}, "metrics":
{name: number}, "notes": {key: string}}`. Marks are recorded by Rune at these call sites (pinned
Rune rev `97bf84654829ef1f25c41700daa033b90bfc7c77`, read-only copy at `artifacts/rune`):

| Mark | Recorded at | Meaning |
|---|---|---|
| `loop.built` | `artifacts/rune/crates/rune-host/src/window/event_loop.rs:308` (docs `crates/rune-core/src/marks.rs:20`) | `EventLoop::build()` finished; on macOS `NSApplication.shared` has been created. Bounds **(a) NSApplication/app object creation** from process start (`0 ms`). |
| `loop.run` | `artifacts/rune/crates/rune-host/src/window/event_loop.rs:418` | `event_loop.run_app` entered. |
| `loop.resumed` | `artifacts/rune/crates/rune-host/src/window/handler/lifecycle.rs:11` | `ApplicationHandler::resumed` entered (on macOS after `-[NSApplication finishLaunching]`). |
| `window.create` | `artifacts/rune/crates/rune-host/src/window/host/create/mod.rs:84` | `Host::try_create` entered. |
| `window.native` | `artifacts/rune/crates/rune-host/src/window/host/create/mod.rs:119` | `event_loop.create_window` finished (`NSWindow` + view). `window.create -> window.native` bounds **(b) native window creation**. |
| `frame.first.build` / `frame.first.encoded` | `window/host/draw/frame.rs:640` / `window/host/render/submit.rs:135` (see `artifacts/stage3/h2-report.md`) | First frame view build/layout, encode. |
| `frame.first.presented` | `artifacts/rune/crates/rune-core/src/marks.rs:274-300` | First frame presented (also stops Rune's pre-first-frame totals). |
| `text.begin`, `text.fonts`, `app.setup` | `app/runtime_init.rs:31,33,65-66` (see `h2-report.md`) | Text system and app setup. |
| `window.created` | `window/geometry.rs:252` (see `h2-report.md`) | Right before `App::on_window` callbacks. |

The split in `summary.appkit_split` and per run in `appkit_split`:

- `app_object_ms` = `marks["loop.built"]` (0 ms -> `loop.built`)
- `window_native_ms` = `marks["window.native"] - marks["window.create"]`
- `appkit_ms` = `app_object_ms + window_native_ms`
- `ours_ms` = `first_frame_ms - appkit_ms`

So the headline reads "AppKit: X ms (app object Y + window Z), ours: rest". `ours_ms` is
everything else in first-frame time: pre-main loader work counted by `process_age()`, loop
run/resumed handoff, GPU surface/renderer setup, text and app setup, first-frame build, encode and
present. It is not purely app code.

### `frames-<timestamp>.json` and `.jsonl`

`.jsonl` is the raw live-window `RUNE_FRAME_LOG` (Rune `crates/rune-host/src/frame/live_log.rs`,
one JSON object per frame; ns times, `t` entry timestamp, `cpu`, `total`, stage fields and `why`).
Numeric samples are unchanged; when copying to `bench/results/`, absolute home paths in Rune's
`asked` waker call-site strings are rewritten to `~` so the log can be published. `.json` adds:

- `binary_command`, `settings` (`fixture`, `script`, `window_at`, `launch`,
  `env`), `run` (`app_exit_status`, `rune_script_lines`)
- `log`: `{ file, bytes, sha256, format }` pointing at the sibling `.jsonl`
- `summary`: `frames-summary.py --json` output: `{ format: "live-window", format_description,
  frames, interval_ms, cpu_ms, total_ms }` where each metric is
  `{ n, p50, p95, p99, max, over_120, over_60 }` (`over_120` = >8.33 ms, `over_60` = >16.7 ms);
  `interval_ms` is consecutive `t` differences, `cpu_ms` = `cpu / 1e6`, `total_ms` = `total / 1e6`.
  For headless/trace logs the format keys are `format: "headless"` (`frame_ms`, `cpu_ms`) or
  `"trace"` (`interval_ms`, `cpu_ms`).

### `headless-<timestamp>.json`

- `test_command`: `["cargo", "test", "--release", "--", "--ignored", "--nocapture"]`, `fixture`,
  `exit_code`
- `tests.headless_100k_frame_times`: `loaded: { rows, ms }`, `slowest_frame: { index, of_frames }`,
  `phases: { load, arrow-down, wheel: { frames, p50_ms, p95_ms, max_ms, over_8_33_ms } }`
- `tests.bench_push_101k`: `results: [{ label, total_ms, worst_ms, worst_batch, len }]`
- `samples: null` and `reason` (also on each test): the ignored tests print only summary lines,
  not per-frame/per-batch vectors, so raw samples are not available in this JSON.
- `raw_benchmark_lines`: the exact benchmark lines parsed from the test output.

### `search-<timestamp>.json`

- `manifest`: what the fixture holds (files, folders, sizes, the planted texts and their counts)
- `settings`: runs, queries with their expected results, and the sha256 of the Blood Tools used
- `runs[]`: `what`, `needle` (`rare`, `common`, `none`), `backend`, `rep`, `warmup`, `first_ms`
  (null with no results), `done_ms`, `results`
- `cancel_samples[]`: `delay_ms` (when the search was cancelled, at random) and `cancel_ms` (until
  it had stopped)
- `summary` and `cancel_summary`: min/p50/p95/max of those; `definitions` says what each measures

The page cache is warm: emptying it needs `sudo purge`.

## Rune Explorer vs Finder (`finder-vs-rune-<timestamp>.json` and `.csv`)

`scripts/bench-finder.sh` measures both apps the same way, from outside both processes, with
`bench/finder/probe.swift`. Neither app is instrumented; our internal frame logs are not used.

**Setup shared by every case.**
- Built-in 120 Hz display only.
- Window 960×620 points at (100,100). Every measured run checks the window frame through
  Accessibility before it starts; if the frame is wrong the run is aborted, kept in the raw data
  with `aborted` set, and retried (three attempts at most).
- List view in both apps; hidden files hidden in both.
- The script refuses to start while a build is running (`cargo`, `rustc`, `swiftc`, `clang`…),
  Spaceman isn't paused (`spaceman ctl status` must report `"mode":"paused"`), or a Finder window
  is open (with "prefer tabs" on, new windows would join it as tabs).
- The app under test: `--rune-app` names a built `.app` and `--rune-repo` the checkout it came
  from. Its bundle id, binary SHA-256 and source git state go in the result's `rune_explorer`
  block. Without them, the script wraps this checkout's release build. Our app is launched
  through LaunchServices with `RUNE_EXPLORER_BENCH=1 RUNE_EXPLORER_WINDOW_AT=100,100`; the first
  variable is what makes the app honour the second, and it also prints a few timing lines to
  stderr.
- Each case runs N+1 times per app (default N=15). The first run is reported separately and the
  two apps alternate which goes first.

**Fixtures** (made fresh by the script under `/private/tmp/rvf-bench`):
- `rvf-100k`: `scripts/make-fixture.sh`, 100,000 empty files, 1,000 folders and 5 dotfiles
  (101,000 visible).
- `rvf-typical`: a documents-style folder with 14 folders and 120 files of common types
  (PDF, JPEG, PNG, Markdown, spreadsheets…), sizes 2 KB to 4 MB (sparse files).
- Each sits alone in a parent folder (`rvf-p-100k`, `rvf-p-typical`) for the navigate case.

**Cache states.**
- `warm`: the same folder, listed by both apps in earlier runs.
- `fresh`: a new copy made right before the run, never listed by either app. `sudo purge` isn't
  available, so this isn't a cold disk: the copy's metadata is probably still in the kernel's
  cache because it was just written. It is a first open for the app, not for the disk.

**Open cases.**
- `navigate-*`: the window shows the parent; Down selects the folder and ⌘↓ opens it in place
  (the same keys in both apps). Timed from posting ⌘↓.
- `open-*`: Finder is already running and gets `open <dir>` (a new window via LaunchServices).
  Rune Explorer is launched through LaunchServices with the folder as its argument (a new process;
  it has no running instance to send a folder to). Timed from the LaunchServices call.
  **Not symmetric:** ours includes starting a process, Finder's doesn't.
  - **Window frame in `open-fresh-*`.** Finder remembers window frames only for folders it has
    shown, so it opens a fresh copy at its default 920×492 at (440,200), and the shared frame can't
    be set beforehand.
  - Finder's open-fresh runs therefore use that frame (`window_override` in each run).
  - Ours was rerun at the same origin, at 960×620: the app only takes a launch position, so it
    draws a larger window than Finder.
  - The first full run's open-fresh cases (ours at 100,100, Finder aborted for the frame) stay in
    that file as recorded.
- `relaunch-finder-typical` (cold start, Finder only, 10 relaunches in total): Finder is sent
  SIGTERM (as `killall Finder`). Once it has exited, `open <dir>` is timed until the folder shows.
  `finder_running_at_t0` records whether macOS had already restarted Finder by then. Compare it
  with ours from `open-*-typical`, which always starts a process. **Not symmetric:** Finder may
  restore windows and restarts the desktop as well.

**What the open times mean.**
- `visible_ms`, from pixels: ScreenCaptureKit captures the window (navigate) or the shared window
  rectangle, leaving out every window on screen before the trigger (open, relaunch). Each changed
  frame is scored by its inked lines: scanlines in the list area whose luminance range is over 60,
  where the list area is x 30–95 % and y 18–88 % of the window (right of Finder's sidebar, below
  its column header, above its path bar). `visible_ms` is the display time of the first frame with
  at least half the inked lines of the run's last frame (the settled, listed folder), and at
  least 8.
- `first_ms`, from Accessibility: the window titled with the folder's name lists a row naming one
  of the folder's entries. Polled about every 1 ms.
- `loaded_ms`, from Accessibility: the app's item count equals the folder's (Finder: the list
  outline's `AXRows` count; ours: the count in the title bar).
- Accessibility times can only be as early as the app answers. Finder doesn't answer while its
  main thread is loading a folder, and ours answers late while it is animating. `worst_poll_ms`
  records the longest single query in each run. That's why `visible_ms`, from the screen, is the
  headline number. The full count can only be read through Accessibility, so `loaded_ms` is the
  only "fully loaded" number.

**Scrolling and arrow keys** (`input-*-100k`, warm 100k folder).
- A click in the list selects a row, then ScreenCaptureKit records the display time of every
  changed window frame.
- `arrows`: 60 Down presses, 150 ms apart (HID event tap). Latency is each press to the first
  changed frame displayed after it; a press with no frame within 150 ms counts as missed.
- Three scroll streams, each sent to both apps (pixel units, -30 px per event, 120 Hz):
  - `scroll-phased`: a trackpad flick. A 2 s two-finger gesture (phase began, changed…, ended),
    then momentum events decaying 6 % per event until under 1 px (begin, continue…, end).
  - `scroll-phaseless`: 2 s with no gesture or momentum phases and not marked continuous, as a
    mouse wheel sends.
  - `scroll-phaseless-continuous`: the same, but marked continuous. This is what smooth-scrolling
    mice and synthetic events send, and the case where Rune paces frames differently.
- Reported per stream: frames shown, fps, frame-to-frame intervals, and how many intervals exceed
  12.5 ms (a missed 120 Hz frame), from the first event to one frame after the last.
- Both apps get the same event stream, but they turn it into motion differently (Finder's
  `NSScrollView` vs our virtual list), so cadence compares what the user sees, not equal work.

**Copying files** (`copy-<what>-<where>`, N=5 plus a first run; `--copy-runs N`).
- `<what>`: `folder-10k` (one folder holding 10,000 files of 4 KB), `files-10k` (the same files,
  each selected on its own) or `large` (two files of 1 GB). The contents are random bytes.
- `<where>`: `same` (an empty folder on the same APFS volume, where both apps can clone) or
  `volume` (a 4 GB APFS disk image, where every byte is written).
- The window shows the empty destination, the sources go on the clipboard as file URLs, and ⌘V is
  posted to the app. The clipboard is put back afterwards.
- `first_item_ms` and `done_ms` are read from the disk, not from either app: the first item, and
  all items, present with their source's size and modification time. Polled about every 1 ms.
- The disk image is a file on the internal SSD, so `volume` times aren't those of a real external
  drive.

**Raw data.**
- Every run, including first runs and aborted attempts, is in `runs`, with:
  - its Accessibility times and the probe's poll statistics;
  - the per-frame inked-line counts (`ink_frames`, first 400 frames);
  - for input runs, every event post time and frame display time.
- `summary` gives n/min/p50/p95/max per case and app.
- The `.csv` has one row per run.

## Launch modes (windowed benchmarks)

`bench-startup.sh` and `bench-frames.sh` open a real window. By default it is a normal launch:
the app activates and macOS places the window (the built-in display, here). Two variables give
the quieter mode used for the v0.0.0 numbers, and each result records which mode ran
(`settings.launch`, `settings.env`):

- `RUNE_EXPLORER_BENCH_INACTIVE=1`: accessory app, window opens without activating.
- `RUNE_EXPLORER_WINDOW_AT=x,y`: window origin in global top-left points (e.g. `-485,-1340` on
  the external display).
- `RUNE_EXPLORER_WINDOW_SIZE=w,h`: window content size in points (default `960,620`). Unlike the
  two above it also works without `RUNE_EXPLORER_BENCH`, so an outside harness can give Rune
  Explorer and Finder the same frame.

Run them with nothing else building or busy on the machine; results are published as-is.
Windowed `historical/` entries were measured inactive on the external display.

### Bundled launches

`RUNE_EXPLORER_BIN="target/Rune Explorer.app/Contents/MacOS/rune-explorer"` times the signed
bundle from `scripts/bundle.sh`. A normal launch through the bundle is the real first-launch path:
it activates, gets Rune's warm-launch path and costs about 25 ms more than the inactive accessory
mode (both are reported side by side below).

## v0.1 results (built-in 120 Hz display, M4 Pro)

Machine: built-in 3024x1964 XDR display at 120 Hz (no external display); v0.0.0 was re-measured
on the same setup in `startup-20261218T112017Z`, `frames-20261218T112045Z` and
`headless-20261218T112102Z`. The frames runs are active windows (an inactive accessory window is
occluded on the built-in display and draws almost nothing).

| Measure | v0.0.0 | v0.1 | Raw |
|---|---|---|---|
| Cold start, inactive accessory, p50 / p95 | 118.6 / 121.8 ms | 121.0 / 127.3 ms | `startup-20261218T112017Z`, `startup-20261218T123109Z` |
| of which AppKit (app object + window), p50 | 91.6 ms | 88.4 ms | same |
| of which ours, p50 | 26.4 ms | 32.9 ms | same |
| Cold start, signed .app, normal launch, p50 / p95 | not measured | 145.4 / 155.7 ms (AppKit 102.1, ours 42.3) | `startup-20261218T123125Z` |
| Headless arrow-down frame, p50 | 0.53 ms | 0.30 ms | `headless-20261218T112102Z`, `headless-20261218T123704Z` |
| Headless wheel frame, p50 | 0.21 ms | 0.15 ms | same |
| Real-window frame CPU, p50 / p99 / max | 0.80 / 5.67 / 6.90 ms | 1.41 / 4.51 / 13.90 ms | `frames-20261218T112045Z`, `frames-20261218T123756Z` |

Where the time went:

- The 6.5 ms more of "ours" at startup is Rune installing a custom menu bar: any custom
  `MenuItem` costs about 5.4 ms between `app.setup.done` and `window.create`, the same for 1 or 21
  items (measured with 0/1/5/10/21 items). v0.1 adds the Finder-style menus, so it pays it once.
- The real-window CPU max is the startup frame (13.9 ms, frame 0); the next largest (10.8 ms) is
  the one poll that merges the whole 100k listing once the faster bulk reader delivers it. A
  smaller per-poll cap (4096 or 32768 entries) spreads it out but made the 100k folder take 8-80 ms
  longer to finish loading, so the v0.0.0 cap stays.
- The per-row date formatting no longer stats `/etc/localtime` for every row (Rune's
  `LocalTime::at` does), which is the arrow-key frame drop; the bulk reader (`getattrlistbulk`)
  reads the 100k fixture in about 70 ms instead of about 134 ms (`cargo test --release
  bench_read_100k -- --ignored --nocapture`).
- `headless-20261218T123603Z` is the same build right after a rebuild (colder file cache: 100k
  loaded in 203.5 ms, first frame 13.8 ms); `headless-20261218T123704Z` is the warm rerun.

### Scrolling, measured from outside

The Finder harness (`bench/finder/probe.swift` on `bench/finder-baseline`) records every changed
frame with ScreenCaptureKit while posting 240 pixel wheel events of 30 px at 120 Hz. Its events
carry no scroll phase, like a smooth-scrolling mouse. With those, Rune Explorer drew 143-187 frames
(about 60-90 fps). With the same events marked as a trackpad gesture (scroll phase Began, then
Changed, then Ended), it drew 238 and 240 frames with a gap p50 of 8.36 and 8.34 ms, that is
120 Hz. The cause is Rune's pacing, not the app: it keeps the display link running (and its
120 Hz ProMotion vote) only during a phased wheel gesture
(`rune-host/src/window/host/draw/settle_pace.rs:726-742`,
`rune-runtime/src/runtime/input/pointer/wheel.rs:549`). After every unphased wheel frame it pauses
the link and resets the frame rate range (`rune-host/src/platform/display_link/slots.rs:441-460`,
`platform/display_link/backend.rs:88-93`), so the next event waits for a 60 Hz-paced tick. Trackpads send phases, so trackpad
scrolling is 120 Hz; continuous mice without phases get about 60 Hz until Rune changes this.

## v0.2 results (Tabs, Split, Preview Panel, Finder Extension)

Same machine and display as v0.1. "Base" is v0.1 (`ad9ac72`) built from a separate worktree with
the same commands; its files record `git.head` `ad9ac72`, and `dirty` only because of untracked
results and the copied window script. v0.2 files record the commit before the rebase onto main:
`7f69f5b` is `9d5421d` here (same tree), `b857b8a` is `d342774`, `b4f14a2` is `53178b9`.
Paths under the session's scratch folder are written as `<scratch>`. Spaceman was paused for
every windowed run.

| Measure | v0.1 (base) | v0.2 | Raw (base, v0.2) |
|---|---|---|---|
| Cold start, inactive accessory, p50 / p95 | 127.7 / 138.9 ms | 129.0 / 134.7 ms | `startup-20261218T173640Z`, `startup-20261218T173649Z` |
| of which AppKit / ours, p50 | 92.2 / 34.5 ms | 96.4 / 31.7 ms | same |
| Cold start, signed .app, normal launch, p50 (3 runs of 20 each) | 156.8, 154.1, 154.5 ms | 162.9, 159.5, 156.0 ms | base `startup-20261218T173658Z`, `…174023Z`, `…174042Z`; v0.2 `…173708Z`, `…174014Z`, `…174033Z` |
| of which AppKit / ours, p50 (same runs) | 113.8–111.7 / 44.4–42.5 ms | 117.2–115.5 / 43.5–41.1 ms | same |
| Open a folder in a new process, from outside (`open-warm-100k`, visible p50 / p95) | 213.0 / 233.2 ms | 202.1 / 225.0 ms | `finder-vs-rune-20261218T174831Z`, `finder-vs-rune-20261218T175457Z` |
| Same, `open-warm-typical` | 199.9 / 228.9 ms | 200.0 / 215.8 ms | same |
| Navigate into the 100k folder (visible / loaded p50) | 44.8 / 138.3 ms | 44.4 / 135.6 ms | same |
| Arrow key to frame, p50 / p95, missed (600 presses) | 14.8 / 23.5 ms, 0 | 14.2 / 22.9 ms, 0 | same |
| Trackpad flick, fps p50 | 137.3 | 136.9 | same |
| Smooth-scroll mouse (phaseless continuous), fps p50 | 100.5 | 101.9 | same |
| Headless arrow-down / wheel frame, p50 | 0.30 / 0.16 ms | 0.30 / 0.16 ms | `headless-20261218T174755Z`, `headless-20261218T174757Z` (and `…174759Z`, `…174800Z`) |
| Real-window frame CPU, 100k, p50 / p99 / max | 0.98 / 3.52 / 9.83 ms | 1.04 / 4.19 / 8.92 ms | `frames-20261218T174251Z`, `frames-20261218T174304Z` |
| Same, Preview Panel open | — | 0.40 / 4.60 / 8.66 ms | `frames-20261218T174317Z` |
| Real-window frame CPU, 300 source files, panel closed / open, p50 / p99 / max | — | 0.94 / 3.47 / 8.86 vs 1.21 / 4.50 / 9.48 ms | `frames-20261218T174356Z`, `frames-20261218T174409Z` |

What it means:

- **Startup.** The raw binary starts in the same time as v0.1. The signed bundle's normal launch
  is about 4 ms slower at p50 across three alternating rounds, all of it on the AppKit side (ours
  is the same or lower); the bundle now carries the Finder Extension and a URL scheme. Measured
  from outside through LaunchServices (the Finder harness's `open-*` cases), v0.2 is no slower.
  Both bundles measured above v0.1's 145.4 ms from this morning (`startup-20261218T123125Z`): base
  itself now measures 154–157 ms, so that drift is the machine, not v0.2.
- **Cost per feature at startup** (round 1, inactive accessory, n=19 each, all in this folder):
  base `startup-20261218T172409Z` 129.5 / 140.2 ms and its repeat `…172445Z` 129.6 / 139.2 ms;
  Tabs and Split (`b4f14a2`, includes the Finder Extension's URL handling)
  `startup-20261218T172436Z` 129.0 / 143.2 ms; Preview Panel (`b857b8a`) `…172418Z`
  128.8 / 137.0 ms; Preview Panel with Rune's media player (`target/media`, the build that became
  `f6416ca`) `…172427Z` 127.6 / 132.9 ms. None is measurable. QuickLookUI is opened with `dlopen`
  on first use and the image, PDF, code and media code only runs once something is selected with
  the panel open, so startup links the same libraries as v0.1 except AVFoundation, AVKit,
  CoreMedia, AudioToolbox, CoreAudio and IOSurface for the player (`otool -L`).
- **Frames with the panel open.** The 100k fixture lists its 1,000 folders first, so its arrow
  phase previews folders (metadata only). The 300-file run (copies of Rune's `rune-el` sources,
  made in the scratch folder; not kept) previews highlighted code on every step. Loads run off the
  UI thread, newest wins, after 80 ms of quiet, so a held arrow key loads nothing until it stops;
  the one 9.48 ms frame is the last code preview being applied when the keys stop.
- **Window script.** `scripts/arrow-scroll.json` now scrolls at (300, 350) instead of by the key
  `list`, because each Pane's list has its own key. Base ran with the same script;
  `frames-20261218T174120Z` is an extra base run with the old, key-based script.
- `headless-20261218T174435Z` (base) and `headless-20261218T174524Z` (v0.2) are first runs right
  after a release test build (load phase max 13.9 and 27.7 ms); the two reruns of each are 6.7–7.7
  ms.

## v0.3 results (file operations)

Same machine as v0.2, built-in 120 Hz display for frames and the Finder harness. "Base" is v0.2
(`2741e49`) built from a separate worktree with the same commands; v0.3 is `ac824e6`. `dirty` in the
files comes from the new results and from changes to the benchmark scripts and this README only.
Versions were alternated, except in the Finder harness, where base ran first. All of its runs were valid.

| Measure | v0.2 (base) | v0.3 | Raw (base, v0.3) |
|---|---|---|---|
| Cold start, signed .app, normal launch, p50 (3 runs of 20 each) | 151.2, 147.5, 144.0 ms | 146.3, 147.0, 152.1 ms | base `startup-20261218T224313Z`, `…224333Z`, `…224351Z`; v0.3 `…224323Z`, `…224342Z`, `…224400Z` |
| Cold start, signed .app, inactive accessory, p50 (2 runs of 20 each) | 155.8, 144.4 ms | 154.5, 154.9 ms | base `…224409Z`, `…224427Z`; v0.3 `…224418Z`, `…224436Z` |
| Open a folder in a new process, from outside (`open-warm-100k`, visible p50 / p95) | 211.6 / 223.7 ms | 200.0 / 221.3 ms | `finder-vs-rune-20261218T230806Z`, `finder-vs-rune-20261218T231357Z` |
| Same, `open-warm-typical` | 207.0 / 221.3 ms | 198.6 / 229.6 ms | same |
| Navigate into the 100k folder (visible / loaded p50) | 45.2 / 135.3 ms | 43.9 / 136.1 ms | same |
| Arrow key to frame, p50 / p95, missed (600 presses) | 13.9 / 23.3 ms, 0 | 12.9 / 24.0 ms, 0 | same |
| Trackpad flick, fps p50 | 134.5 | 137.3 | same |
| Smooth-scroll mouse (phaseless continuous), fps p50 | 98.9 | 100.9 | same |
| Headless arrow-down / wheel frame, p50 (2 reruns) | 0.30, 0.31 / 0.15, 0.17 ms | 0.33, 0.33 / 0.19, 0.19 ms | base `headless-20261218T225030Z`, `…225038Z`; v0.3 `…225032Z`, `…225040Z` |
| Real-window frame CPU, 100k, p50 / p99 / max (2 runs) | 0.43 / 3.86 / 14.66, 0.65 / 5.74 / 15.54 ms | 0.91 / 4.26 / 8.76, 0.82 / 5.42 / 8.11 ms | base `frames-20261218T224637Z`, `…224740Z`; v0.3 `…224651Z`, `…224753Z` |
| Same, while 200,000 files are copied in (2 runs) | — | 0.28 / 5.52 / 15.51, 0.27 / 1.76 / 15.21 ms | `frames-20261218T224719Z`, `…224822Z` |

Copying, v0.3 against Finder (p50; the measured runs, without the first):

| Case | Finder | Rune Explorer | Runs | Raw |
|---|---|---|---|---|
| A folder of 10,000 files, same volume | 2,509 ms | 243 ms | 5 | `finder-vs-rune-20261218T231947Z` |
| A folder of 10,000 files, another volume | 1,488 ms | 1,769 ms | 5 | same |
| Two 1 GB files, same volume | 98 ms | 93 ms | 5 | same |
| Two 1 GB files, another volume | 1,655 ms | 1,557 ms | 5 | same |
| 10,000 selected files, same volume | 43.8 s | 9.1 s | 3 | `finder-vs-rune-20261218T232331Z` |
| 10,000 selected files, another volume | 76.9 s | 10.2 s | 3 | same |

What it means:

- **No meaningful regression.** Startup is level with v0.2 and about 150 ms, so the "under 150 ms"
  target is met in some rounds and missed in others. One inactive v0.2 round was 10 ms faster than
  the rest. Headless frames cost 0.03–0.04 ms more at p50, in both reruns: real, and far below a
  frame's 8.33 ms.
- **Scrolling during a copy.** In the 3 s scroll, frame intervals were 8.33 ms at p50 and at most
  8.38 ms at p99, with 3 of 715 over 12.5 ms. The 15 ms frame is the window's first. Between 53,000
  and 58,000 of the 200,000 files had been copied when each session ended.
- **A folder on the same volume** is cloned in one call, which is where the 10x comes from.
- **A folder to another volume is 19 % slower than Finder.** Fixed in v0.4.
- **Selected files.** About 8 s of ours passes before the first file is placed: macOS hands over the
  system clipboard one entry at a time, at about 0.8 ms each (sampled in
  `-[NSPasteboardItem stringForType:]` on Rune's clipboard thread). The main thread is idle
  meanwhile, but nothing on screen says a paste has begun (v0.4 does). Copying the files themselves takes 1–2 s.
  Dragging doesn't use this clipboard and wasn't measured.
- `headless-20261218T224843Z` (base) and `headless-20261218T224935Z` (v0.3) are first runs right
  after a build.

## v0.4 results (search, several windows, Settings page)

Same machine as v0.3. "Base" is `main` at `1c3912c` (v0.3.0) built from a separate worktree and measured the same night, alternating with v0.4
(`ab78fa0`). In the real-window frame runs both versions drew at 60 Hz, probably because the
window opened on the external display, so their frame intervals can't be compared with v0.3's table.

**Search**, 199,000 searchable files out of 200,000, in 2,505 folders, p50 / p95 of 15 runs (`search-20261219T041450Z`):

| Search | Built-in Search: first, all | Blood Tools: first, all |
|---|---|---|
| Names, 10 found | 5.0 / 7.8, 55 / 69 ms | 98.9 / 100.2, 99 / 101 ms |
| Names, 20,000 found | 0.6 / 0.7, 91 / 96 ms | 39.6 / 41.5, 101 / 104 ms |
| Names, none found | —, 54 / 70 ms | —, 99 / 100 ms |
| Contents, 10 found | 70 / 87, 1,283 / 1,483 ms | 868 / 1,294, 1,895 / 1,916 ms |
| Contents, 20,000 found | 0.9 / 0.9, 1,646 / 1,737 ms | 4.6 / 6.0, 1,938 / 1,969 ms |
| Contents, none found | —, 1,290 / 1,444 ms | —, 1,901 / 1,918 ms |
| Stopping a search, names / contents | 0.15 / 0.11 ms | 3.8 / 1.7 ms |

**Copying** to another volume, p50 of 5 runs in each round:

| Case | Finder | v0.3 (base) | v0.4 | Raw |
|---|---|---|---|---|
| A folder of 10,000 files | 1,473 ms | 2,637, 1,754, 1,744 ms | 871, 871, 879 ms | Finder and v0.4 `finder-vs-rune-20261219T043313Z`; base `…043628Z`, `…043936Z`, `…044203Z`; v0.4 `…043826Z`, `…044052Z` |
| Two 1 GB files | 1,864 ms | 1,529, 1,536, 1,493 ms | 1,882, 1,734, 1,499 ms | same |
| A folder of 10,000 files, same volume | 2,581 ms | 231 ms | 242 ms | `…043313Z`, `…043628Z` |
| 10,000 selected files, same volume (3 runs) | 46.0 s | — | 9.0 s | `finder-vs-rune-20261219T050036Z` |

**Everything else:**

| Measure | v0.3 (base) | v0.4 | Raw (base, v0.4) |
|---|---|---|---|
| Cold start, signed .app, normal launch, p50 (3 runs of 20 each) | 140.2, 141.1, 142.1 ms | 140.7, 142.4, 140.6 ms | base `startup-20261219T041825Z`, `…041845Z`, `…041904Z`; v0.4 `…041835Z`, `…041854Z`, `…041913Z` |
| Open a folder in a new process, from outside (`open-warm-100k`, visible p50 / p95) | 212.2 / 243.7 ms | 221.2 / 237.9 ms | `finder-vs-rune-20261219T042134Z`, `…042723Z` |
| Same, `open-warm-typical` | 217.1 / 234.3 ms | 218.3 / 237.9 ms | same |
| Navigate into the 100k folder (visible / loaded p50) | 29.0 / 132.7 ms | 26.1 / 130.4 ms | same |
| Arrow key to frame, p50 / p95, missed (600 presses) | 15.0 / 24.4 ms, 0 | 13.0 / 24.4 ms, 0 | same |
| Trackpad flick, fps p50 | 126.8 | 131.7 | same |
| Smooth-scroll mouse (phaseless continuous), fps p50 | 92.9 | 90.0 | same |
| Headless arrow-down / wheel frame, p50 (2 runs) | 0.32, 0.33 / 0.21, 0.15 ms | 0.33, 0.33 / 0.16, 0.15 ms | base `headless-20261219T041816Z`, `…041821Z`; v0.4 `…041819Z`, `…041823Z` |
| Real-window frame CPU, 100k, p50 / p99 / max (2 runs) | 1.49 / 4.53 / 16.06, 1.55 / 4.58 / 11.38 ms | 1.54 / 4.71 / 14.21, 1.40 / 4.64 / 12.00 ms | base `frames-20261219T041923Z`, `…041950Z`; v0.4 `…041936Z`, `…042003Z` |
| Same, while 200,000 files are copied in (2 runs) | — | 0.59 / 5.66 / 17.40, 0.58 / 6.39 / 16.19 ms | `frames-20261219T042032Z`, `…042110Z` |

What it means:

- **The Built-in Search is faster than the Blood Tools in every case here**, both to the first
  results and to all of them. This is one fixture on one machine: other trees may come out
  differently.
- **Threads.** The Built-in Search uses four. With eight, finding few or no names took 89 ms instead
  of 54, 20,000 names took the same, and finding nothing in contents 1,417 ms instead of 1,292; only contents found in 20,000 files
  was faster (1,399 ms instead of 1,635). Two runs of each; these files weren't kept.
- **Finder's and Spotlight's search isn't in the table.** Spotlight indexes neither `/tmp` nor
  `~/Library/Caches`, so it finds nothing in a fixture kept there, and it answers from an index
  built earlier, not from the disk.
- **A folder to another volume** now takes half of v0.3's time and 41 % less than Finder's: four
  threads copy its files. The first base round (2,637 ms) was slower than the other two for no
  reason found.
- **Two 1 GB files** are copied as in v0.3. The slowest v0.4 round alternated with Finder on the
  same disk image and the base rounds didn't; the later rounds alternated only versions. One
  Finder run took 12.4 s.
- **No meaningful regression.** `open-warm-100k` was 9 ms slower at p50 in its one round, and 6 ms
  faster at p95; startup measured by the app itself is level.
- **Pasting 10,000 selected files** still waits about 8 s for macOS to hand the clipboard over when
  they come from Finder (v0.3's note above); the title bar now says "Pasting…" from the start.
  Same volume, the three v0.4 runs took 8.4, 9.0 and 9.8 s, and Finder's 45.8, 46.0 and 71.2 s. These
  are the numbers in the launch video. The app was the v0.4.0 release binary in a bundle with its own
  id, `dev.rune-explorer.bench`; its temporary path is shortened in the raw files.

## Historical data (imported from `artifacts/stage3/`)

Raw data predating `bench/results/` was copied into `bench/results/historical/` unchanged. Each
raw file has a `<name>.meta.json` describing the code state it measured (taken from
`artifacts/stage3/h1-report.md`, `artifacts/stage3/h2-report.md` and the handoff notes, not
guessed), its source path and sha256, and machine metadata **captured at import time** (clearly
marked `machine_metadata_captured_at_import: true`; the original runs saved no machine metadata).
Frame logs also have a `<name>.summary.json` from `frames-summary.py --json`.

| File(s) | What it measured | Raw samples |
|---|---|---|
| `historical/frames-100k.jsonl` + `.summary.json` + `.meta.json` | Before the H1 load-stall fix: real window, 101k fixture, 458 frames, max frame CPU 94.66 ms (frame 1, poll ~84 ms), 2 frames >8.33 ms; pre-H1 `listing.rs`/`fs_reader.rs`/`poll` and pre-H2 Cargo manifest (`artifacts/stage3/Cargo.toml.before-h2`). | Every frame (458 lines). |
| `historical/h1-frames.jsonl` + `.summary.json` + `.meta.json` | After the H1 fix (sort keys, batch merge, reader-side sorting, bounded poll), pre-lean features: real window, 882 frames, max CPU 13.43 ms (frame 0 startup), max streaming frame 7.26 ms (frame 8), 1 frame >8.33 ms. | Every frame (882 lines). |
| `historical/final-frames.jsonl` + `.summary.json` + `.meta.json` | Final v0.0.0 build: lean feature set + `codegen-units=1`/`panic="abort"` profile from `h2-report.md` section 3, accessory window on the external display, 466 frames, max CPU 9.01 ms, 1 frame >8.33 ms. | Every frame (466 lines). |
| `historical/results-windowed.json` + `.meta.json` | H2 startup matrix, windowed N=16 per variant (1 warm-up discarded) for `baseline`, `lean_textfull`, `combined`, `profile_cgu1_abort`; unguarded, host loaded. | Per-run `first_frame_ms` arrays (`raw`) in JSON; summaries only for loaded/cpu; no marks. |
| `historical/results-headless.json` + `.meta.json` | H2 startup matrix, headless in-process hook (`RUNE_EXPLORER_HEADLESS=1`), N=16 for 10 variants (baseline, lean1, lean_uber, lean_textfull, lean_a11y, lean_menus, profile_s, profile_cgu1_abort, profile_fat, combined). | Per-run `total_ms` arrays (`raw`) in JSON. |
| `historical/results-env.json` + `.meta.json` | H2 windowed env test, n=8: `combined` vs `combined[RUNE_EXPLORER_PREWARM=1]` (explicit `prewarm_gpu()` in `main`, no gain: p50 116.61 vs 115.92). | Per-run `first_frame_ms` arrays (`raw`) in JSON. |

### Numbers that exist only as console output (no raw log imported)

These were printed or reported in `artifacts/stage3/h1-report.md` / `h2-report.md` but their raw
samples were not saved, so they are not in `bench/results/`:

- The first manual startup runs, p50 127 ms (console output only; the orchestrator will regenerate
  with `scripts/bench-startup.sh`).
- The sort-key microbench, 32 ms -> 7.9 ms (console output only; the orchestrator will regenerate
  with `scripts/bench-headless.sh`).
- H1 `bench loaded_ms` 5-run lists (before 269.63/261.06/256.43/259.42/288.13, after
  287.48/272.69/320.93/286.43/319.69) and the 5 paired baseline/new runs (median 279.87 vs
  260.92 ms) — report console output only; no raw JSON/log.
- H2's N=12 seven-variant windowed table and best-of-6 variant ordering, best-of-8 mark breakdown
  timelines, and `results-headless` per-variant `meta` details are report/console only except
  where present in `historical/results-*.json`; the raw mark timelines for individual H2 runs were
  not retained (single-run console output).
- H1's temporary headless probe (`probe_headless_100k: total=196.66ms frames=32431 ...`) was a
  removed ignored test and is console output only.
