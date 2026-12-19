//! Search benchmark (`scripts/bench-search.sh`): times `search::run` on the fixture made by
//! `scripts/make-search-fixture.py`, for names and contents, with rare/common/absent needles and
//! with both backends. One ignored test prints raw JSON lines that the script collects into
//! `bench/results/search-<timestamp>.json`; nothing here writes the results file itself.
//!
//! Environment (set by `scripts/bench-search.sh`):
//! - `RUNE_SEARCH_BENCH_FIXTURE`: fixture folder (default `/tmp/rune-explorer-search-fixture`)
//! - `RUNE_SEARCH_BENCH_RUNS`: repetitions per case and backend, first discarded as warm-up (10)
//! - `RUNE_SEARCH_BENCH_CANCEL_SAMPLES`: cancel latency samples per (what, backend) (20)
//! - `RUNE_SEARCH_BENCH_<WHAT>_<NEEDLE>_TEXT` and `_EXPECTED` for `WHAT` in `NAMES|CONTENTS` and
//!   `NEEDLE` in `RARE|COMMON|NONE`.
//!
//! Blood runs only when `blood_tools::installed(&blood_tools::folder())` gives tools; otherwise
//! every Blood case is printed as skipped.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use super::{Query, Summary, What};
use crate::blood_tools::{self, Builds, Tools};
use crate::fs_reader::Update;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Backend {
    BuiltIn,
    Blood,
}

impl Backend {
    fn key(self) -> &'static str {
        match self {
            Backend::BuiltIn => "built_in",
            Backend::Blood => "blood",
        }
    }
}

fn what_key(what: What) -> &'static str {
    match what {
        What::Names => "names",
        What::Contents => "contents",
    }
}

struct Case {
    what: What,
    needle: &'static str,
    text: String,
    expected: usize,
}

struct RunOutcome {
    first_ms: Option<f64>,
    done_ms: Option<f64>,
    results: usize,
    summary: Option<Summary>,
    failed: Option<String>,
}

fn run_once(
    query: &Query,
    backend: Backend,
    tools: Option<&Tools>,
    cancelled: &(dyn Fn() -> bool + Sync),
) -> RunOutcome {
    let blood_arg = match backend {
        Backend::BuiltIn => None,
        Backend::Blood => Some(Ok(tools.expect("Blood backend needs installed tools").clone())),
    };
    let start = Instant::now();
    let mut first_ms: Option<f64> = None;
    let mut done_ms: Option<f64> = None;
    let mut results = 0usize;
    let mut summary: Option<Summary> = None;
    let mut failed: Option<String> = None;
    let mut send = |update: Update| match update {
        Update::Entries(entries) => {
            if first_ms.is_none() {
                first_ms = Some(start.elapsed().as_secs_f64() * 1e3);
            }
            results += entries.len();
        }
        Update::Searched(s) => summary = Some(s),
        Update::Done => done_ms = Some(start.elapsed().as_secs_f64() * 1e3),
        Update::Failed(why) => failed = Some(why),
    };
    super::run(query, blood_arg, cancelled, &mut send);
    RunOutcome {
        first_ms,
        done_ms,
        results,
        summary,
        failed,
    }
}

fn json_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn ms_field(value: Option<f64>) -> String {
    match value {
        Some(ms) => format!("{ms:.3}"),
        None => "null".to_string(),
    }
}

#[allow(clippy::too_many_arguments)]
fn emit_run(
    what: What,
    needle: &str,
    backend: Backend,
    rep: usize,
    warmup: bool,
    expected: usize,
    outcome: &RunOutcome,
) {
    let ok = outcome.failed.is_none()
        && outcome.done_ms.is_some()
        && outcome.results == expected
        && outcome.summary.is_some();
    let summary = outcome.summary.as_ref();
    println!(
        "search_bench_run {{\"what\":\"{}\",\"needle\":\"{}\",\"backend\":\"{}\",\"rep\":{},\
         \"warmup\":{},\"first_ms\":{},\"done_ms\":{},\"results\":{},\"expected\":{},\"ok\":{},\
         \"capped\":{},\"unreadable\":{},\"not_downloaded\":{},\"blood_failed\":{},\"failed\":{}}}",
        what_key(what),
        needle,
        backend.key(),
        rep,
        warmup,
        ms_field(outcome.first_ms),
        ms_field(outcome.done_ms),
        outcome.results,
        expected,
        ok,
        summary.map_or(false, |s| s.capped),
        summary.map_or(0, |s| s.unreadable),
        summary.map_or(0, |s| s.not_downloaded),
        match summary.and_then(|s| s.blood_failed.as_deref()) {
            Some(why) => json_string(why),
            None => "null".to_string(),
        },
        match outcome.failed.as_deref() {
            Some(why) => json_string(why),
            None => "null".to_string(),
        },
    );
}

struct XorShift(u64);

impl XorShift {
    fn unit(&mut self) -> f64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        (x >> 11) as f64 / (1u64 << 53) as f64
    }
}

fn env_required(name: &str) -> String {
    std::env::var(name).unwrap_or_else(|_| {
        panic!("missing {name}; run scripts/bench-search.sh (which reads the fixture manifest)")
    })
}

fn env_usize(name: &str, default: usize) -> usize {
    match std::env::var(name) {
        Ok(value) => value
            .parse()
            .unwrap_or_else(|_| panic!("{name} is not a number: {value:?}")),
        Err(_) => default,
    }
}

fn read_cases() -> Vec<Case> {
    let mut cases = Vec::new();
    for what in [What::Names, What::Contents] {
        let what_prefix = match what {
            What::Names => "NAMES",
            What::Contents => "CONTENTS",
        };
        for (needle, suffix) in [("rare", "RARE"), ("common", "COMMON"), ("none", "NONE")] {
            let text = env_required(&format!("RUNE_SEARCH_BENCH_{what_prefix}_{suffix}_TEXT"));
            let expected: usize = env_required(&format!(
                "RUNE_SEARCH_BENCH_{what_prefix}_{suffix}_EXPECTED"
            ))
            .parse()
            .expect("expected count is not a number");
            cases.push(Case {
                what,
                needle,
                text,
                expected,
            });
        }
    }
    cases
}

#[test]
#[ignore = "benchmark: run scripts/bench-search.sh"]
fn bench_search() {
    let fixture = PathBuf::from(
        std::env::var("RUNE_SEARCH_BENCH_FIXTURE")
            .unwrap_or_else(|_| "/tmp/rune-explorer-search-fixture".to_string()),
    );
    let runs = env_usize("RUNE_SEARCH_BENCH_RUNS", 10);
    assert!(runs >= 1, "RUNE_SEARCH_BENCH_RUNS must be at least 1");
    let cancel_samples = env_usize("RUNE_SEARCH_BENCH_CANCEL_SAMPLES", 20);
    let cases = read_cases();

    let blood_dir = blood_tools::folder();
    let blood: Option<(Tools, Builds)> = blood_tools::installed(&blood_dir);
    // Start on a fresh line: libtest prints "test ... ... " without a newline before the test's
    // output under --nocapture.
    println!();
    if let Some((_, builds)) = &blood {
        println!(
            "search_bench_meta {{\"fixture\":{},\"runs\":{},\"cancel_samples\":{},\
             \"blood_installed\":true,\"blood_folder\":{},\"blood_bfd_sha256\":{},\
             \"blood_bgrep_sha256\":{}}}",
            json_string(&fixture.to_string_lossy()),
            runs,
            cancel_samples,
            json_string(&blood_dir.to_string_lossy()),
            json_string(&builds.bfd),
            json_string(&builds.bgrep),
        );
    } else {
        println!(
            "search_bench_meta {{\"fixture\":{},\"runs\":{},\"cancel_samples\":{},\
             \"blood_installed\":false,\"blood_folder\":{},\"blood_bfd_sha256\":null,\
             \"blood_bgrep_sha256\":null}}",
            json_string(&fixture.to_string_lossy()),
            runs,
            cancel_samples,
            json_string(&blood_dir.to_string_lossy()),
        );
        for case in &cases {
            println!(
                "search_bench_skip {{\"backend\":\"blood\",\"what\":\"{}\",\"needle\":\"{}\",\
                 \"reason\":\"Blood Tools not installed\"}}",
                what_key(case.what),
                case.needle,
            );
        }
    }

    let mut backends = vec![Backend::BuiltIn];
    if blood.is_some() {
        backends.push(Backend::Blood);
    }
    let tools = blood.as_ref().map(|(tools, _)| tools);

    // Done times of the common needle cases, used to place cancel requests inside a run.
    let mut common_done_ms: HashMap<(&'static str, Backend), Vec<f64>> = HashMap::new();

    for case in &cases {
        let query = Query {
            root: fixture.clone(),
            text: case.text.clone(),
            what: case.what,
            hidden: false,
        };
        for rep in 0..runs {
            // Alternate which backend goes first so drift and cache effects don't favour one.
            let mut order = backends.clone();
            if rep % 2 == 1 {
                order.reverse();
            }
            for backend in order {
                let outcome = run_once(
                    &query,
                    backend,
                    if backend == Backend::Blood { tools } else { None },
                    &|| false,
                );
                let warmup = rep == 0;
                emit_run(case.what, case.needle, backend, rep, warmup, case.expected, &outcome);
                if let Some(why) = &outcome.failed {
                    panic!(
                        "search bench {}/{}/{} rep {rep} failed: {why}",
                        what_key(case.what),
                        case.needle,
                        backend.key()
                    );
                }
                if outcome.results != case.expected {
                    panic!(
                        "search bench {}/{}/{} rep {rep}: expected {} results, got {}",
                        what_key(case.what),
                        case.needle,
                        backend.key(),
                        case.expected,
                        outcome.results
                    );
                }
                if outcome.done_ms.is_none() || outcome.summary.is_none() {
                    panic!(
                        "search bench {}/{}/{} rep {rep}: run ended without Searched/Done",
                        what_key(case.what),
                        case.needle,
                        backend.key()
                    );
                }
                let summary = outcome.summary.as_ref().unwrap();
                if let Some(why) = &summary.blood_failed {
                    panic!(
                        "search bench {}/{}/{} rep {rep}: Blood failed and fell back to built-in: {why}",
                        what_key(case.what),
                        case.needle,
                        backend.key()
                    );
                }
                if case.needle == "common" {
                    if let Some(done) = outcome.done_ms {
                        common_done_ms
                            .entry((what_key(case.what), backend))
                            .or_default()
                            .push(done);
                    }
                }
            }
        }
    }

    // Cancel latency: cancel a common-needle search at random points and time how long `run`
    // takes to return after the cancel flag is raised.
    if cancel_samples > 0 {
        let mut rng = XorShift(0x9E37_79B9_7F4A_7C15);
        for case in cases.iter().filter(|c| c.needle == "common") {
            let query = Query {
                root: fixture.clone(),
                text: case.text.clone(),
                what: case.what,
                hidden: false,
            };
            for backend in &backends {
                let backend = *backend;
                let done_times = common_done_ms
                    .get(&(what_key(case.what), backend))
                    .map(|v| v.as_slice())
                    .unwrap_or(&[]);
                let typical = if done_times.is_empty() {
                    1.0
                } else {
                    let mut sorted = done_times.to_vec();
                    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap());
                    sorted[sorted.len() / 2].max(0.5)
                };
                for sample in 0..cancel_samples {
                    let mut attempts = 0usize;
                    let mut delay_ms;
                    let mut cancel_ms;
                    let mut already_done;
                    let mut results;
                    loop {
                        attempts += 1;
                        let fraction = 0.05 + 0.45 * rng.unit();
                        let mut delay = fraction * typical;
                        if attempts > 1 {
                            delay *= 0.4f64.powi((attempts - 1) as i32);
                        }
                        delay = delay.max(0.05);

                        let flag = Arc::new(AtomicBool::new(false));
                        let q = query.clone();
                        let tools_for_thread = if backend == Backend::Blood {
                            Some(tools.expect("Blood backend needs installed tools").clone())
                        } else {
                            None
                        };
                        let flag_thread = Arc::clone(&flag);
                        let t_spawn = Instant::now();
                        let handle = thread::spawn(move || {
                            let cancelled = || flag_thread.load(Ordering::Relaxed);
                            run_once(&q, backend, tools_for_thread.as_ref(), &cancelled)
                        });
                        thread::sleep(Duration::from_secs_f64(delay / 1e3));
                        let t_cancel = Instant::now();
                        let pre_cancel_ms = t_cancel.duration_since(t_spawn).as_secs_f64() * 1e3;
                        flag.store(true, Ordering::Relaxed);
                        let outcome = handle.join().expect("cancel run panicked");
                        delay_ms = delay;
                        cancel_ms = t_cancel.elapsed().as_secs_f64() * 1e3;
                        results = outcome.results;
                        // Done well before the flag was raised means the delay was too long;
                        // done after it (or never) is a real cancellation sample, even if the
                        // backend took long to notice the flag.
                        already_done = matches!(outcome.done_ms, Some(done) if done + 0.5 < pre_cancel_ms);
                        if !already_done || attempts >= 8 {
                            break;
                        }
                    }
                    println!(
                        "search_bench_cancel {{\"what\":\"{}\",\"backend\":\"{}\",\"sample\":{},\
                         \"attempts\":{},\"delay_ms\":{:.3},\"cancel_ms\":{:.3},\
                         \"already_done\":{},\"results_before_cancel\":{}}}",
                        what_key(case.what),
                        backend.key(),
                        sample,
                        attempts,
                        delay_ms,
                        cancel_ms,
                        already_done,
                        results,
                    );
                }
            }
        }
    }
}

