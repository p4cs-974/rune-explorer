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
    /// Sort key per entry, parallel to `entries`: file flag, then up to 16 7-bit
    /// fields (big-endian) encoding the start of the natural-order token stream
    /// (see `name_key`), or NON_ASCII_KEY for non-ASCII names (which fall back to
    /// `cmp_name`). Lets sorting/merging compare integers instead of chasing
    /// `Box<str>` pointers.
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

/// Digit-range field values used by digit runs. Non-digit ASCII fields are their
/// lowercased byte values, so keeping run headers in 48..=57 preserves the
/// "digit vs non-digit" ordering at the same position.
const RUN_LEN_BASE: u8 = 48;
const RUN_LEN_LONG: u8 = 57;

#[inline]
fn emit_field(key: &mut u128, shift: &mut u32, left: &mut u32, value: u8) -> bool {
    if *left == 0 {
        return false;
    }
    *shift -= 7;
    *key |= ((value & 0x7f) as u128) << *shift;
    *left -= 1;
    true
}

/// Order-preserving, prefix-free code for a non-negative count `n`:
/// `n = 126 * k + r` becomes `k` fields of 127 followed by one field of `r + 1`.
/// All fields are nonzero, so the code never collides with zero-fill truncation.
#[inline]
fn emit_count(n: usize, key: &mut u128, shift: &mut u32, left: &mut u32) -> bool {
    let k = n / 126;
    let r = (n % 126) as u8;
    for _ in 0..k {
        if !emit_field(key, shift, left, 127) {
            return false;
        }
    }
    emit_field(key, shift, left, r + 1)
}

#[inline]
fn name_key(name: &str, is_dir: bool) -> u128 {
    let mut key = if is_dir { 0 } else { FILE_BIT };
    if !name.is_ascii() {
        return key | NON_ASCII_KEY;
    }
    let bytes = name.as_bytes();
    let mut shift = 112u32;
    let mut left = 16u32;
    let mut i = 0usize;
    while i < bytes.len() && left > 0 {
        let b = bytes[i];
        if b.is_ascii_digit() {
            let start = i;
            while i < bytes.len() && bytes[i].is_ascii_digit() {
                i += 1;
            }
            let run = &bytes[start..i];
            let mut z = 0usize;
            while z < run.len() && run[z] == b'0' {
                z += 1;
            }
            let sig_len = run.len() - z;
            // Run header in the digit range: 48..=56 encode significant length
            // 0..=8 directly; 57 means "length >= 9" followed by the exact length.
            let ok = if sig_len < 9 {
                emit_field(&mut key, &mut shift, &mut left, RUN_LEN_BASE + sig_len as u8)
            } else {
                emit_field(&mut key, &mut shift, &mut left, RUN_LEN_LONG)
                    && emit_count(sig_len - 9, &mut key, &mut shift, &mut left)
            };
            if !ok {
                break;
            }
            for &d in &run[z..] {
                if !emit_field(&mut key, &mut shift, &mut left, d) {
                    return key;
                }
            }
            // Equal values tie-break by fewer leading zeros before continuing.
            if !emit_count(z, &mut key, &mut shift, &mut left) {
                break;
            }
        } else {
            if !emit_field(&mut key, &mut shift, &mut left, b.to_ascii_lowercase()) {
                break;
            }
            i += 1;
        }
    }
    key
}

#[inline]
fn cmp_digit_runs(a: &[u8], b: &[u8]) -> Ordering {
    let mut za = 0usize;
    while za < a.len() && a[za] == b'0' {
        za += 1;
    }
    let mut zb = 0usize;
    while zb < b.len() && b[zb] == b'0' {
        zb += 1;
    }
    let sa = &a[za..];
    let sb = &b[zb..];
    sa.len()
        .cmp(&sb.len())
        .then_with(|| sa.cmp(sb))
        .then_with(|| za.cmp(&zb))
}

fn cmp_name_ascii(a: &str, b: &str) -> Ordering {
    let ab = a.as_bytes();
    let bb = b.as_bytes();
    let mut i = 0usize;
    let mut j = 0usize;
    while i < ab.len() && j < bb.len() {
        let x = ab[i];
        let y = bb[j];
        if x.is_ascii_digit() && y.is_ascii_digit() {
            let mut ei = i + 1;
            while ei < ab.len() && ab[ei].is_ascii_digit() {
                ei += 1;
            }
            let mut ej = j + 1;
            while ej < bb.len() && bb[ej].is_ascii_digit() {
                ej += 1;
            }
            let ord = cmp_digit_runs(&ab[i..ei], &bb[j..ej]);
            if ord != Ordering::Equal {
                return ord;
            }
            i = ei;
            j = ej;
        } else {
            let lx = x.to_ascii_lowercase();
            let ly = y.to_ascii_lowercase();
            if lx != ly {
                return lx.cmp(&ly);
            }
            i += 1;
            j += 1;
        }
    }
    ab.len().cmp(&bb.len()).then_with(|| ab.cmp(bb))
}

/// Allocation-free stream of lowercased chars, with one-char peek for digit runs.
#[derive(Clone)]
struct LowerChars<'a> {
    chars: std::str::Chars<'a>,
    pending: Option<std::char::ToLowercase>,
    peeked: Option<char>,
}

impl<'a> LowerChars<'a> {
    fn new(s: &'a str) -> Self {
        Self {
            chars: s.chars(),
            pending: None,
            peeked: None,
        }
    }

    #[inline]
    fn next(&mut self) -> Option<char> {
        if let Some(c) = self.peeked.take() {
            return Some(c);
        }
        loop {
            if let Some(p) = self.pending.as_mut() {
                if let Some(c) = p.next() {
                    return Some(c);
                }
                self.pending = None;
            }
            let c = self.chars.next()?;
            self.pending = Some(c.to_lowercase());
        }
    }

    #[inline]
    fn peek(&mut self) -> Option<char> {
        if self.peeked.is_none() {
            self.peeked = self.next();
        }
        self.peeked
    }
}

fn scan_digit_run_chars(cur: &mut LowerChars<'_>) -> (usize, usize) {
    let mut zeros = 0usize;
    let mut sig = 0usize;
    let mut seen_nonzero = false;
    while let Some(c) = cur.peek() {
        if !c.is_ascii_digit() {
            break;
        }
        cur.next();
        if !seen_nonzero && c == '0' {
            zeros += 1;
        } else {
            seen_nonzero = true;
            sig += 1;
        }
    }
    (zeros, sig)
}

/// Case-insensitive natural name order: runs of ASCII digits compare by numeric
/// value, then fewer leading zeros first; non-digit chars compare lowercased;
/// digits sort before letters. Ties are broken by raw bytes.
fn cmp_name(a: &str, b: &str) -> Ordering {
    if a.is_ascii() && b.is_ascii() {
        return cmp_name_ascii(a, b);
    }
    let mut ca = LowerChars::new(a);
    let mut cb = LowerChars::new(b);
    loop {
        let xa = ca.peek();
        let xb = cb.peek();
        match (xa, xb) {
            (None, None) => return a.cmp(b),
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(x), Some(y)) => {
                if x.is_ascii_digit() && y.is_ascii_digit() {
                    let start_a = ca.clone();
                    let start_b = cb.clone();
                    let mut end_a = ca.clone();
                    let mut end_b = cb.clone();
                    let (za, sa) = scan_digit_run_chars(&mut end_a);
                    let (zb, sb) = scan_digit_run_chars(&mut end_b);
                    let ord = sa.cmp(&sb);
                    if ord != Ordering::Equal {
                        return ord;
                    }
                    if sa > 0 {
                        let mut da = start_a;
                        let mut db = start_b;
                        for _ in 0..za {
                            da.next();
                        }
                        for _ in 0..zb {
                            db.next();
                        }
                        for _ in 0..sa {
                            let da_c = da.next();
                            let db_c = db.next();
                            if da_c != db_c {
                                return da_c.cmp(&db_c);
                            }
                        }
                    }
                    if za != zb {
                        return za.cmp(&zb);
                    }
                    ca = end_a;
                    cb = end_b;
                } else {
                    ca.next();
                    cb.next();
                    if x != y {
                        return x.cmp(&y);
                    }
                }
            }
        }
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

