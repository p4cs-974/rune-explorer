//! Listing::push on 101k fixture-like names in the reader's doubling batches: the
//! case-insensitive listing without packed sort keys, with them, and natural order with them. Prints one JSON object.
#![allow(dead_code)]
// Entry as of the sort-key work (frozen copy of src/fs_reader.rs; the bench needs no Rune).
mod fs_reader;
mod keyed;
mod natural;
mod nokeys;

use fs_reader::{Entry, Kind};
use std::time::Instant;

fn entries() -> Vec<Entry> {
    let mut v: Vec<Entry> = (1..=100_000)
        .map(|i| (format!("file-{i:06}.txt"), Kind::File))
        .chain((1..=1_000).map(|i| (format!("dir-{i:05}"), Kind::Dir)))
        .map(|(name, kind)| Entry { name: name.into(), kind, size: 0, modified: 0, hidden: false })
        .collect();
    let mut seed = 0x9E37_79B9_7F4A_7C15u64; // deterministic shuffle, readdir-like order
    for i in (1..v.len()).rev() {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        v.swap(i, (seed % (i as u64 + 1)) as usize);
    }
    v
}

fn batches() -> Vec<Vec<Entry>> {
    let mut all = entries().into_iter();
    let mut out = Vec::new();
    let mut size = 256;
    loop {
        let b: Vec<Entry> = all.by_ref().take(size).collect();
        if b.is_empty() {
            return out;
        }
        out.push(b);
        size = (size * 2).min(8192);
    }
}

macro_rules! run {
    ($m:ident) => {{
        let mut l = $m::Listing::new(false);
        let mut pushes = Vec::new();
        for b in batches() {
            let n = b.len();
            let t = Instant::now();
            l.push(b);
            pushes.push((n, t.elapsed().as_secs_f64() * 1e3));
        }
        assert_eq!(l.len(), 101_000);
        pushes
    }};
}

fn main() {
    let reps = 20;
    let mut out = String::from("{\"reps\":[");
    for r in 0..reps {
        for (variant, pushes) in [("no-keys", run!(nokeys)), ("packed-keys", run!(keyed)), ("natural-packed-keys", run!(natural))] {
            let total: f64 = pushes.iter().map(|p| p.1).sum();
            let worst = pushes.iter().map(|p| p.1).fold(0.0, f64::max);
            let ps: Vec<String> = pushes.iter().map(|(n, ms)| format!("[{n},{ms:.4}]")).collect();
            if r > 0 || variant != "no-keys" {
                out.push(',');
            }
            out.push_str(&format!(
                "{{\"rep\":{r},\"variant\":\"{variant}\",\"total_ms\":{total:.4},\"worst_push_ms\":{worst:.4},\"pushes\":[{}]}}",
                ps.join(",")
            ));
        }
    }
    out.push_str("]}");
    println!("{out}");
}
