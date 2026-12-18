//! Sorted, filtered view of a directory whose entries stream in batches.
//!
//! Selection is stored by name (single source of truth); its row is derived,
//! so it stays stable while batches arrive and can be set before load.

use crate::fs_reader::{Entry, Kind};
use std::cmp::Ordering;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LoadState {
    Loading,
    Done,
    Failed(String),
}

pub struct Listing {
    entries: Vec<Entry>,
    /// Sort key per entry, parallel to `entries`: file flag, then up to 16 lowercased
    /// ASCII chars packed in 7-bit fields (big-endian), or NON_ASCII_KEY for non-ASCII
    /// names (which fall back to `cmp_name`). Lets sorting/merging compare integers
    /// instead of chasing `Box<str>` pointers.
    keys: Vec<u128>,
    order: Vec<u32>,
    show_hidden: bool,
    selected: Option<Box<str>>,
    state: LoadState,
    version: u64,
}

fn is_dir(e: &Entry) -> bool {
    e.kind == Kind::Dir
}

const NON_ASCII_KEY: u128 = 1 << 127;
const FILE_BIT: u128 = 1 << 126;

#[inline]
fn name_key(name: &str, is_dir: bool) -> u128 {
    let mut key = if is_dir { 0 } else { FILE_BIT };
    if !name.is_ascii() {
        return key | NON_ASCII_KEY;
    }
    let mut shift = 112u32;
    for &b in name.as_bytes().iter().take(16) {
        shift -= 7;
        key |= ((b.to_ascii_lowercase() & 0x7f) as u128) << shift;
    }
    key
}

/// Case-insensitive name order without allocating; ties broken by raw bytes.
fn cmp_name(a: &str, b: &str) -> Ordering {
    if a.is_ascii() && b.is_ascii() {
        // ASCII fast path: compare lowercased bytes directly, no char decoding.
        let ab = a.as_bytes();
        let bb = b.as_bytes();
        let n = ab.len().min(bb.len());
        for i in 0..n {
            let x = ab[i].to_ascii_lowercase();
            let y = bb[i].to_ascii_lowercase();
            if x != y {
                return x.cmp(&y);
            }
        }
        ab.len().cmp(&bb.len()).then_with(|| ab.cmp(bb))
    } else {
        a.chars()
            .flat_map(char::to_lowercase)
            .cmp(b.chars().flat_map(char::to_lowercase))
            .then_with(|| a.cmp(b))
    }
}

#[inline]
fn cmp_key(ka: u128, a: &Entry, kb: u128, b: &Entry) -> Ordering {
    if (ka | kb) & NON_ASCII_KEY == 0 {
        ka.cmp(&kb).then_with(|| cmp_name(&a.name, &b.name))
    } else {
        let fa = ka & FILE_BIT != 0;
        let fb = kb & FILE_BIT != 0;
        fa.cmp(&fb).then_with(|| cmp_name(&a.name, &b.name))
    }
}

#[inline]
fn cmp_idx(a: u32, b: u32, entries: &[Entry], keys: &[u128]) -> Ordering {
    cmp_key(
        keys[a as usize],
        &entries[a as usize],
        keys[b as usize],
        &entries[b as usize],
    )
}

impl Listing {
    pub fn new(show_hidden: bool) -> Listing {
        Listing {
            entries: Vec::new(),
            keys: Vec::new(),
            order: Vec::new(),
            show_hidden,
            selected: None,
            state: LoadState::Loading,
            version: 0,
        }
    }

    pub fn push(&mut self, batch: Vec<Entry>) {
        if batch.is_empty() {
            return;
        }
        let base = self.entries.len() as u32;
        let mut added = Vec::with_capacity(batch.len());
        for (i, e) in batch.into_iter().enumerate() {
            let visible = self.show_hidden || !e.hidden;
            self.keys.push(name_key(&e.name, is_dir(&e)));
            self.entries.push(e);
            if visible {
                added.push(base + i as u32);
            }
        }
        if added.is_empty() {
            return;
        }
        let entries = &self.entries;
        let keys = &self.keys;
        added.sort_unstable_by(|&a, &b| cmp_idx(a, b, entries, keys));
        // Merge the sorted batch into the already-sorted visible order in O(n + k).
        let old = &self.order;
        let mut merged = Vec::with_capacity(old.len() + added.len());
        let (mut i, mut j) = (0, 0);
        while i < old.len() && j < added.len() {
            if cmp_idx(old[i], added[j], entries, keys) == Ordering::Greater {
                merged.push(added[j]);
                j += 1;
            } else {
                merged.push(old[i]);
                i += 1;
            }
        }
        merged.extend_from_slice(&old[i..]);
        merged.extend_from_slice(&added[j..]);
        self.order = merged;
        self.version += 1;
    }

    pub fn finish(&mut self) {
        if matches!(self.state, LoadState::Loading) {
            self.state = LoadState::Done;
        }
    }

    pub fn fail(&mut self, err: String) {
        self.state = LoadState::Failed(err);
    }

    pub fn load_state(&self) -> &LoadState {
        &self.state
    }

    pub fn show_hidden(&self) -> bool {
        self.show_hidden
    }

    pub fn set_show_hidden(&mut self, on: bool) {
        self.show_hidden = on;
        self.order.clear();
        for (i, e) in self.entries.iter().enumerate() {
            if on || !e.hidden {
                self.order.push(i as u32);
            }
        }
        let entries = &self.entries;
        let keys = &self.keys;
        self.order
            .sort_unstable_by(|&a, &b| cmp_idx(a, b, entries, keys));
        self.version += 1;
    }

    pub fn len(&self) -> usize {
        self.order.len()
    }

    pub fn total(&self) -> usize {
        self.entries.len()
    }

    pub fn get(&self, row: usize) -> &Entry {
        &self.entries[self.order[row] as usize]
    }

    pub fn version(&self) -> u64 {
        self.version
    }

    pub fn selected(&self) -> Option<&str> {
        self.selected.as_deref()
    }

    pub fn selected_row(&self) -> Option<usize> {
        self.row_of(self.selected.as_deref()?)
    }

    /// Visible row of the entry named `name`, by binary search in each kind partition.
    pub fn row_of(&self, name: &str) -> Option<usize> {
        let entries = &self.entries;
        let dirs = self
            .order
            .partition_point(|&i| is_dir(&entries[i as usize]));
        let (dir_rows, file_rows) = self.order.split_at(dirs);
        let by_name = |&i: &u32| cmp_name(&entries[i as usize].name, name);
        if let Ok(row) = dir_rows.binary_search_by(by_name) {
            return Some(row);
        }
        file_rows
            .binary_search_by(by_name)
            .ok()
            .map(|row| dirs + row)
    }

    pub fn select_name(&mut self, name: Option<Box<str>>) {
        self.selected = name;
    }

    pub fn select_row(&mut self, row: usize) {
        if self.order.is_empty() {
            return;
        }
        let row = row.min(self.order.len() - 1);
        self.selected = Some(self.get(row).name.clone());
    }

    pub fn move_selection(&mut self, delta: isize) {
        let len = self.order.len();
        if len == 0 {
            return;
        }
        let row = match self.selected_row() {
            None => 0,
            Some(row) => (row as isize + delta).clamp(0, len as isize - 1) as usize,
        };
        self.select_row(row);
    }

    pub fn find_prefix(&self, prefix: &str) -> Option<usize> {
        if prefix.is_empty() {
            return None;
        }
        self.order.iter().position(|&i| {
            let name = &self.entries[i as usize].name;
            let mut it = name.chars().flat_map(char::to_lowercase);
            prefix
                .chars()
                .flat_map(char::to_lowercase)
                .all(|pc| it.next() == Some(pc))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(name: &str, kind: Kind) -> Entry {
        Entry {
            name: name.into(),
            kind,
            size: 0,
            modified: 0,
            hidden: name.starts_with('.'),
        }
    }

    fn dir(name: &str) -> Entry {
        entry(name, Kind::Dir)
    }

    fn file(name: &str) -> Entry {
        entry(name, Kind::File)
    }

    fn visible(listing: &Listing) -> Vec<&str> {
        (0..listing.len()).map(|r| &*listing.get(r).name).collect()
    }

    #[test]
    fn sort_order() {
        let mut l = Listing::new(false);
        l.push(vec![
            file("c"),
            dir("z"),
            file("B"),
            dir("a"),
            file("a"),
            entry("s", Kind::Symlink),
            file("b"),
        ]);
        assert_eq!(visible(&l), ["a", "z", "a", "B", "b", "c", "s"]);

        let mut l = Listing::new(false);
        l.push(vec![file("c"), file("B"), file("a")]);
        assert_eq!(visible(&l), ["a", "B", "c"]);

        // Case-insensitive ties fall back to raw bytes: "A" < "a".
        let mut l = Listing::new(false);
        l.push(vec![file("a"), file("A")]);
        assert_eq!(visible(&l), ["A", "a"]);
    }

    #[test]
    fn streaming_three_batches_equals_one_shot() {
        let data = vec![
            file("zeta"),
            dir("Docs"),
            file(".secret"),
            file("alpha"),
            dir("music"),
            entry(".hidden_dir", Kind::Dir),
            file("Beta"),
            entry("link", Kind::Symlink),
        ];
        let mut one = Listing::new(false);
        one.push(data.clone());
        let mut three = Listing::new(false);
        three.push(data[..2].to_vec());
        three.push(data[2..5].to_vec());
        three.push(data[5..].to_vec());
        assert_eq!(visible(&one), visible(&three));
        assert_eq!(one.len(), three.len());
        assert_eq!(one.total(), three.total());
        assert_eq!(three.total(), data.len());
    }

    #[test]
    fn hidden_toggle_and_version() {
        let mut l = Listing::new(false);
        assert_eq!(l.version(), 0);
        assert!(matches!(l.load_state(), LoadState::Loading));
        l.push(vec![file("a"), file(".h"), dir(".hd"), file("b")]);
        assert_eq!(l.version(), 1);
        assert_eq!(visible(&l), ["a", "b"]);
        assert_eq!(l.len(), 2);
        assert_eq!(l.total(), 4);

        // Hidden-only batch changes nothing visible.
        l.push(vec![file(".z")]);
        assert_eq!(l.version(), 1);
        assert_eq!(l.len(), 2);
        assert_eq!(l.total(), 5);

        l.set_show_hidden(true);
        assert_eq!(l.version(), 2);
        assert_eq!(visible(&l), [".hd", ".h", ".z", "a", "b"]);
        assert_eq!(l.len(), 5);

        l.set_show_hidden(false);
        assert_eq!(l.version(), 3);
        assert_eq!(visible(&l), ["a", "b"]);

        l.finish();
        assert_eq!(l.load_state(), &LoadState::Done);
        l.fail("permission denied".into());
        assert_eq!(
            l.load_state(),
            &LoadState::Failed("permission denied".into())
        );
    }

    #[test]
    fn selection_survives_later_pushes() {
        let mut l = Listing::new(false);
        l.push(vec![file("a"), file("b"), file("d")]);
        l.select_name(Some("d".into()));
        assert_eq!(l.selected(), Some("d"));
        assert_eq!(l.selected_row(), Some(2));

        // Rows inserted before the selected one shift it down.
        l.push(vec![file("c"), file("0"), dir("A")]);
        assert_eq!(l.selected(), Some("d"));
        assert_eq!(l.selected_row(), Some(5));
        assert_eq!(l.get(5).name.as_ref(), "d");

        // Selection set before the entry has loaded resolves once it arrives.
        l.select_name(Some("zz".into()));
        assert_eq!(l.selected_row(), None);
        l.push(vec![file("zz")]);
        assert_eq!(l.selected_row(), Some(l.len() - 1));

        // A hidden selection is not visible.
        l.select_name(Some(".h".into()));
        l.push(vec![file(".h")]);
        assert_eq!(l.selected_row(), None);
        l.set_show_hidden(true);
        assert_eq!(l.get(l.selected_row().unwrap()).name.as_ref(), ".h");
    }

    #[test]
    fn move_selection_clamps() {
        let mut l = Listing::new(false);
        l.push(vec![file("a"), file("b"), file("c")]);

        l.move_selection(1);
        assert_eq!(l.selected(), Some("a"));
        l.move_selection(2);
        assert_eq!(l.selected(), Some("c"));
        l.move_selection(5);
        assert_eq!(l.selected(), Some("c"));
        l.move_selection(-10);
        assert_eq!(l.selected(), Some("a"));
        l.move_selection(-1);
        assert_eq!(l.selected(), Some("a"));

        // Invisible selection jumps to row 0.
        l.select_name(Some("missing".into()));
        l.move_selection(1);
        assert_eq!(l.selected(), Some("a"));

        // Empty listing: no panic, selection unchanged.
        let mut empty = Listing::new(false);
        empty.move_selection(1);
        assert_eq!(empty.selected(), None);
        empty.select_row(3);
        assert_eq!(empty.selected(), None);

        l.select_row(99);
        assert_eq!(l.selected(), Some("c"));
    }

    #[test]
    fn find_prefix() {
        let mut l = Listing::new(false);
        l.push(vec![
            file("beta"),
            dir("Banner"),
            file(".baz"),
            file("alpha"),
            file("Bravo"),
        ]);
        assert_eq!(l.find_prefix(""), None);
        // Visible rows: Banner(dir), alpha, beta, Bravo.
        assert_eq!(l.find_prefix("ba"), Some(0)); // Banner (dir first)
        assert_eq!(l.find_prefix("BAN"), Some(0));
        assert_eq!(l.find_prefix("be"), Some(2)); // beta
        assert_eq!(l.find_prefix("br"), Some(3)); // Bravo
        assert_eq!(l.find_prefix("al"), Some(1));
        assert_eq!(l.find_prefix("."), None); // .baz hidden
        assert_eq!(l.find_prefix("nope"), None);
        l.set_show_hidden(true);
        // Now: Banner(dir), .baz, alpha, beta, Bravo.
        assert_eq!(l.find_prefix("."), Some(1));
    }

    #[test]
    fn push_100k_doubling_batches() {
        let start = std::time::Instant::now();
        let mut l = Listing::new(false);
        let total = 100_000usize;
        let mut pushed = 0usize;
        let mut batch = 256usize;
        let mut seed = 0x1234_5678u32;
        while pushed < total {
            let n = batch.min(total - pushed);
            let mut v = Vec::with_capacity(n);
            for _ in 0..n {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let name = format!("entry_{:06}_{:08x}", pushed, seed);
                v.push(if seed.is_multiple_of(17) {
                    dir(&name)
                } else {
                    file(&name)
                });
                pushed += 1;
            }
            l.push(v);
            batch = (batch * 2).min(8192);
        }
        let elapsed = start.elapsed();
        eprintln!("100k entries in doubling batches: {elapsed:?}");
        assert_eq!(l.len(), total);
        assert_eq!(l.total(), total);
        let limit_ms = if cfg!(debug_assertions) {
            10_000
        } else {
            2_000
        };
        assert!(
            elapsed.as_millis() < limit_ms,
            "100k push took {elapsed:?} (limit {limit_ms}ms)"
        );
    }

    fn bench_entries() -> Vec<Entry> {
        let mut entries = Vec::with_capacity(101_000);
        for i in 1..=100_000 {
            entries.push(file(&format!("file-{i:06}.txt")));
        }
        for i in 1..=1000 {
            entries.push(dir(&format!("dir-{i:05}")));
        }
        // Deterministic Fisher-Yates shuffle to approximate readdir order.
        let mut seed = 0x9E37_79B9_7F4A_7C15u64;
        let mut next = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        for i in (1..entries.len()).rev() {
            let j = (next() % (i as u64 + 1)) as usize;
            entries.swap(i, j);
        }
        entries
    }

    /// Split into the reader's doubling batches: 256, 512, ..., 8192.
    fn bench_batches(entries: Vec<Entry>) -> Vec<Vec<Entry>> {
        let mut batches = Vec::new();
        let mut it = entries.into_iter();
        let mut size = 256usize;
        loop {
            let batch: Vec<Entry> = it.by_ref().take(size).collect();
            if batch.is_empty() {
                break;
            }
            batches.push(batch);
            size = (size * 2).min(8192);
        }
        batches
    }

    fn time_pushes(label: &str, batches: Vec<Vec<Entry>>) -> Listing {
        use std::time::{Duration, Instant};
        let mut l = Listing::new(false);
        let mut total = Duration::ZERO;
        let mut worst = Duration::ZERO;
        let mut worst_batch = 0usize;
        for batch in batches {
            let n = batch.len();
            let t = Instant::now();
            l.push(batch);
            let d = t.elapsed();
            total += d;
            if d > worst {
                worst = d;
                worst_batch = n;
            }
        }
        eprintln!(
            "{label}: total={:.2}ms worst={:.2}ms (batch {}) len={}",
            total.as_secs_f64() * 1e3,
            worst.as_secs_f64() * 1e3,
            worst_batch,
            l.len()
        );
        assert_eq!(l.len(), 101_000);
        l
    }

    /// Release-mode micro-benchmark for `Listing::push` alone, using the fixture's 101k
    /// names in shuffled (readdir-like) order and the reader's doubling batch sizes.
    /// Run with: cargo test --release bench_push_101k -- --ignored --nocapture
    #[test]
    #[ignore]
    fn bench_push_101k() {
        time_pushes("bench_push_101k", bench_batches(bench_entries()));
    }
}
