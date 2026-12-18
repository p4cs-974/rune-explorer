//! Opt-in startup timing for scripts/bench-startup.sh. With RUNE_EXPLORER_BENCH=1 it prints
//! `bench first_frame_ms=.. rows=..` when the first frame reaches the display,
//! `bench loaded_ms=.. rows=..` when the directory finishes loading, and `bench marks {json}`
//! after the first presented frame: Rune's launch marks from `rune::marks::marks()` converted to
//! ms since process start using `rune::process_age()`, plus its metrics and notes (see
//! `rune-core/src/marks.rs` in Rune). RUNE_EXPLORER_BENCH_EXIT=1 exits once first-frame, loaded
//! and marks are printed. By default the app launches normally (activates, system placement).
//! RUNE_EXPLORER_BENCH_INACTIVE=1 makes it an accessory app whose window opens without
//! activating, and RUNE_EXPLORER_WINDOW_AT="x,y" places the window (global top-left points).
//! RUNE_EXPLORER_WINDOW_SIZE="w,h" sets the window's content size in points; it works without
//! RUNE_EXPLORER_BENCH too, so an outside harness can give every app the same frame.

use std::cell::Cell;
use std::fmt::Write as _;
use std::rc::Rc;
use std::time::Instant;

use rune::App;

use crate::app::State;
use crate::listing::LoadState;

pub fn install(app: App<State>) -> App<State> {
    if std::env::var_os("RUNE_EXPLORER_BENCH").is_none() {
        return app;
    }
    let app = match window_at() {
        Some(at) => app.logical_position(at),
        None => app,
    };
    let app = if std::env::var_os("RUNE_EXPLORER_BENCH_INACTIVE").is_some() {
        app.open_inactive().accessory()
    } else {
        app
    };
    let exit = std::env::var_os("RUNE_EXPLORER_BENCH_EXIT").is_some();
    let start = Instant::now() - rune::process_age().unwrap_or_default();
    let ms = move |at: Instant| at.saturating_duration_since(start).as_secs_f64() * 1e3;
    // Rows in the first drawn frame, and how many reports are still due (first frame, loaded).
    let first_rows: Rc<Cell<Option<usize>>> = Rc::default();
    let due = Rc::new(Cell::new(2u8));
    let done = {
        let due = due.clone();
        move || {
            due.set(due.get() - 1);
            if exit && due.get() == 0 {
                std::process::exit(0);
            }
        }
    };
    let (rows, done2) = (first_rows.clone(), done.clone());
    let loaded = Rc::new(Cell::new(false));
    let presented = Cell::new(false);
    app.on_frame_drawn(move |rt| {
        let listing = &rt.state.pane().listing;
        if rows.get().is_none() {
            rows.set(Some(listing.len()));
        }
        if !loaded.get() && *listing.load_state() != LoadState::Loading {
            loaded.set(true);
            eprintln!(
                "bench loaded_ms={:.2} rows={}",
                ms(Instant::now()),
                listing.len()
            );
            done2();
        }
    })
    .on_frame_presented(move |p| {
        // The first presented frame; rows were recorded when it was drawn.
        let Some(rows) = first_rows.get() else { return };
        if presented.replace(true) {
            return;
        }
        let at = p.presented_at().unwrap_or_else(Instant::now);
        eprintln!("bench first_frame_ms={:.2} rows={rows}", ms(at));
        eprintln!("bench marks {}", marks_json(start));
        done();
    })
}

/// Rune's launch marks as one JSON object, each mark in ms since process start (the same
/// `Instant::now() - rune::process_age()` origin as first_frame_ms). Metrics and notes are kept
/// in their native units/strings (see `rune::marks::metrics` / `notes`).
fn marks_json(start: Instant) -> String {
    let mut out = String::from("{\"unit\":\"ms_since_process_start\",\"marks\":{");
    for (i, (name, at)) in rune::marks::marks().iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        json_string(&mut out, name);
        out.push(':');
        let ms = at.saturating_duration_since(start).as_secs_f64() * 1e3;
        write!(out, "{ms:.3}").ok();
    }
    out.push_str("},\"metrics\":{");
    for (i, (name, total)) in rune::marks::metrics().iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        json_string(&mut out, name);
        write!(out, ":{total}").ok();
    }
    out.push_str("},\"notes\":{");
    for (i, (key, value)) in rune::marks::notes().iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        json_string(&mut out, key);
        out.push(':');
        json_string(&mut out, value);
    }
    out.push_str("}}");
    out
}

fn json_string(out: &mut String, s: &str) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                write!(out, "\\u{:04x}", c as u32).ok();
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

fn window_at() -> Option<(f64, f64)> {
    pair("RUNE_EXPLORER_WINDOW_AT")
}

/// The window's content size from RUNE_EXPLORER_WINDOW_SIZE="w,h" (points), if set and valid.
pub fn window_size() -> Option<(f32, f32)> {
    pair("RUNE_EXPLORER_WINDOW_SIZE").filter(|&(w, h): &(f32, f32)| w > 0.0 && h > 0.0)
}

fn pair<T: std::str::FromStr>(var: &str) -> Option<(T, T)> {
    let value = std::env::var(var).ok()?;
    let (a, b) = value.split_once(',')?;
    Some((a.trim().parse().ok()?, b.trim().parse().ok()?))
}
