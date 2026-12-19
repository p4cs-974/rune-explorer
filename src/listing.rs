//! Sorted, filtered view of a directory whose entries stream in batches.
//!
//! Selection is stored by name (single source of truth); its row is derived,
//! so it stays stable while batches arrive and can be set before load.

use crate::fs_reader::{Entry, Kind, leaf};
use std::cell::Cell;
use std::cmp::Ordering;
use std::collections::HashSet;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LoadState {
    Loading,
    Done,
    Failed(String),
}

/// A list column; every column but Name has a width in `settings::Widths`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Column {
    Name,
    Kind,
    Size,
    Modified,
}

/// The global sort: folders stay above files in every column and direction; ties fall back to
/// ascending natural name order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Sort {
    pub column: Column,
    pub descending: bool,
}

impl Default for Sort {
    fn default() -> Sort {
        Sort {
            column: Column::Name,
            descending: false,
        }
    }
}

type NameSet = HashSet<Box<str>>;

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
    sort: Sort,
    selected: NameSet,
    /// The item keys move from and the Preview Panel follows.
    cursor: Option<Box<str>>,
    /// Where a shift-range starts (a name, so it survives sorts and re-reads).
    anchor: Option<Box<str>>,
    /// Last known row of `cursor`, revalidated by name before use.
    selected_hint: Cell<Option<usize>>,
    state: LoadState,
    version: u64,
}

fn is_dir(e: &Entry) -> bool {
    e.kind.is_folder()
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
                emit_field(
                    &mut key,
                    &mut shift,
                    &mut left,
                    RUN_LEN_BASE + sig_len as u8,
                )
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

/// Natural order of two entries' names: by the items' own names, then, for search results from
/// different folders, by their whole paths.
#[inline]
fn cmp_item(a: &str, b: &str) -> Ordering {
    cmp_name(leaf(a), leaf(b)).then_with(|| a.cmp(b))
}

#[inline]
fn cmp_key(ka: u128, a: &Entry, kb: u128, b: &Entry) -> Ordering {
    if (ka | kb) & NON_ASCII_KEY == 0 {
        ka.cmp(&kb).then_with(|| cmp_item(&a.name, &b.name))
    } else {
        let fa = ka & FILE_BIT != 0;
        let fb = kb & FILE_BIT != 0;
        fa.cmp(&fb).then_with(|| cmp_item(&a.name, &b.name))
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

/// Descending natural name order within each folder/file group.
#[inline]
fn cmp_name_desc(a: u32, b: u32, entries: &[Entry], keys: &[u128]) -> Ordering {
    let ka = keys[a as usize];
    let kb = keys[b as usize];
    let fa = ka & FILE_BIT != 0;
    let fb = kb & FILE_BIT != 0;
    fa.cmp(&fb).then_with(|| {
        let ord = if (ka | kb) & NON_ASCII_KEY == 0 {
            kb.cmp(&ka)
        } else {
            Ordering::Equal
        };
        ord.then_with(|| cmp_item(&entries[b as usize].name, &entries[a as usize].name))
    })
}

#[inline]
fn kind_text(e: &Entry) -> &'static str {
    match e.kind {
        Kind::Symlink | Kind::SymlinkDir => "Alias",
        _ => e.ty.kind,
    }
}

#[inline]
fn cmp_kind(a: &Entry, b: &Entry) -> Ordering {
    let ka = kind_text(a);
    let kb = kind_text(b);
    ka.bytes()
        .map(|c| c.to_ascii_lowercase())
        .cmp(kb.bytes().map(|c| c.to_ascii_lowercase()))
}

/// Primary column order inside each folder/file group, optionally reversed; ties
/// always fall back to ascending natural name order.
#[inline]
fn cmp_by<const DESC: bool, F: Fn(&Entry, &Entry) -> Ordering>(
    a: u32,
    b: u32,
    entries: &[Entry],
    keys: &[u128],
    primary: F,
) -> Ordering {
    let ea = &entries[a as usize];
    let eb = &entries[b as usize];
    let fa = is_dir(ea);
    let fb = is_dir(eb);
    if fa != fb {
        return if fa {
            Ordering::Less
        } else {
            Ordering::Greater
        };
    }
    let ord = primary(ea, eb);
    let ord = if DESC { ord.reverse() } else { ord };
    ord.then_with(|| cmp_idx(a, b, entries, keys))
}

/// Dispatches on `sort` once per call, binding a comparator closure specialized for it.
macro_rules! with_sort {
    ($sort:expr, $entries:expr, $keys:expr, |$cmp:ident| $body:expr) => {
        match $sort {
            Sort {
                column: Column::Name,
                descending: false,
            } => {
                let $cmp = |a: u32, b: u32| cmp_idx(a, b, $entries, $keys);
                $body
            }
            Sort {
                column: Column::Name,
                descending: true,
            } => {
                let $cmp = |a: u32, b: u32| cmp_name_desc(a, b, $entries, $keys);
                $body
            }
            Sort {
                column: Column::Kind,
                descending: false,
            } => {
                let $cmp = |a: u32, b: u32| cmp_by::<false, _>(a, b, $entries, $keys, cmp_kind);
                $body
            }
            Sort {
                column: Column::Kind,
                descending: true,
            } => {
                let $cmp = |a: u32, b: u32| cmp_by::<true, _>(a, b, $entries, $keys, cmp_kind);
                $body
            }
            Sort {
                column: Column::Size,
                descending: false,
            } => {
                let $cmp = |a: u32, b: u32| {
                    cmp_by::<false, _>(a, b, $entries, $keys, |a, b| a.size.cmp(&b.size))
                };
                $body
            }
            Sort {
                column: Column::Size,
                descending: true,
            } => {
                let $cmp = |a: u32, b: u32| {
                    cmp_by::<true, _>(a, b, $entries, $keys, |a, b| a.size.cmp(&b.size))
                };
                $body
            }
            Sort {
                column: Column::Modified,
                descending: false,
            } => {
                let $cmp = |a: u32, b: u32| {
                    cmp_by::<false, _>(a, b, $entries, $keys, |a, b| a.modified.cmp(&b.modified))
                };
                $body
            }
            Sort {
                column: Column::Modified,
                descending: true,
            } => {
                let $cmp = |a: u32, b: u32| {
                    cmp_by::<true, _>(a, b, $entries, $keys, |a, b| a.modified.cmp(&b.modified))
                };
                $body
            }
        }
    };
}

fn merge_visible<F: Fn(u32, u32) -> Ordering>(
    old: &[u32],
    mut added: Vec<u32>,
    cmp: F,
) -> Vec<u32> {
    added.sort_unstable_by(|&a, &b| cmp(a, b));
    // Merge the sorted batch into the already-sorted visible order in O(n + k).
    let mut merged = Vec::with_capacity(old.len() + added.len());
    let (mut i, mut j) = (0, 0);
    while i < old.len() && j < added.len() {
        if cmp(old[i], added[j]) == Ordering::Greater {
            merged.push(added[j]);
            j += 1;
        } else {
            merged.push(old[i]);
            i += 1;
        }
    }
    merged.extend_from_slice(&old[i..]);
    merged.extend_from_slice(&added[j..]);
    merged
}

impl Listing {
    pub fn new(show_hidden: bool, sort: Sort) -> Listing {
        Listing {
            entries: Vec::new(),
            keys: Vec::new(),
            order: Vec::new(),
            show_hidden,
            sort,
            selected: NameSet::default(),
            cursor: None,
            anchor: None,
            selected_hint: Cell::new(None),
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
            self.keys.push(name_key(e.leaf(), is_dir(&e)));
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
        let merged = with_sort!(self.sort, entries, keys, |cmp| {
            merge_visible(&self.order, added, cmp)
        });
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
        with_sort!(self.sort, entries, keys, |cmp| {
            self.order.sort_unstable_by(|&a, &b| cmp(a, b));
        });
        self.version += 1;
    }

    pub fn sort(&self) -> Sort {
        self.sort
    }

    /// Re-sorts the visible rows; the selection (a name) is kept.
    pub fn set_sort(&mut self, sort: Sort) {
        self.sort = sort;
        let entries = &self.entries;
        let keys = &self.keys;
        with_sort!(self.sort, entries, keys, |cmp| {
            self.order.sort_unstable_by(|&a, &b| cmp(a, b));
        });
        self.version += 1;
    }

    pub fn len(&self) -> usize {
        self.order.len()
    }

    #[cfg(test)]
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
        let cursor = self.cursor.as_deref()?;
        self.selected.contains(cursor).then_some(cursor)
    }

    pub fn selected_row(&self) -> Option<usize> {
        let name = self.cursor.as_deref()?;
        if let Some(row) = self.selected_hint.get() {
            if self
                .order
                .get(row)
                .is_some_and(|&i| &*self.entries[i as usize].name == name)
            {
                return Some(row);
            }
        }
        let row = self.row_of(name);
        self.selected_hint.set(row);
        row
    }

    #[inline]
    pub fn is_selected(&self, name: &str) -> bool {
        self.selected.contains(name)
    }

    /// Every selected name that is visible now, in display order. Hidden or
    /// vanished names are left out.
    pub fn selected_names(&self) -> Vec<Box<str>> {
        match self.selected.len() {
            0 => Vec::new(),
            1 => {
                let name = self.selected.iter().next().expect("selection len is 1");
                if self.row_of(name).is_some() {
                    vec![name.clone()]
                } else {
                    Vec::new()
                }
            }
            len => {
                let mut names = Vec::with_capacity(len.min(self.order.len()));
                for &i in &self.order {
                    let entry = &self.entries[i as usize];
                    if self.selected.contains(&*entry.name) {
                        names.push(entry.name.clone());
                    }
                }
                names
            }
        }
    }

    pub fn selection_len(&self) -> usize {
        self.selected.len()
    }

    /// Visible row of the entry named `name`: binary search for Name, scan otherwise.
    pub fn row_of(&self, name: &str) -> Option<usize> {
        let entries = &self.entries;
        let descending = match self.sort {
            Sort {
                column: Column::Name,
                descending,
            } => descending,
            _ => {
                return self
                    .order
                    .iter()
                    .position(|&i| &*entries[i as usize].name == name);
            }
        };
        let dirs = self
            .order
            .partition_point(|&i| is_dir(&entries[i as usize]));
        let (dir_rows, file_rows) = self.order.split_at(dirs);
        let by_name = |&i: &u32| {
            let ord = cmp_item(&entries[i as usize].name, name);
            if descending { ord.reverse() } else { ord }
        };
        if let Ok(row) = dir_rows.binary_search_by(by_name) {
            return Some(row);
        }
        file_rows
            .binary_search_by(by_name)
            .ok()
            .map(|row| dirs + row)
    }

    fn clear_selection(&mut self) {
        self.selected.clear();
        self.cursor = None;
        self.anchor = None;
        self.selected_hint.set(None);
    }

    pub fn select_name(&mut self, name: Option<Box<str>>) {
        self.selected.clear();
        match name {
            Some(name) => {
                self.selected.insert(name.clone());
                self.cursor = Some(name.clone());
                self.anchor = Some(name);
            }
            None => {
                self.cursor = None;
                self.anchor = None;
            }
        }
        self.selected_hint.set(None);
    }

    pub fn select_row(&mut self, row: usize) {
        if self.order.is_empty() {
            return;
        }
        let row = row.min(self.order.len() - 1);
        let name = self.entries[self.order[row] as usize].name.clone();
        self.selected.clear();
        self.selected.insert(name.clone());
        self.cursor = Some(name.clone());
        self.anchor = Some(name);
        self.selected_hint.set(Some(row));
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

    /// Command-click: add `name` to the selection or take it out; cursor and
    /// anchor move to it either way.
    pub fn toggle_name(&mut self, name: &str) {
        if let Some(removed) = self.selected.take(name) {
            self.cursor = Some(removed);
            self.anchor = Some(name.into());
        } else {
            let boxed: Box<str> = name.into();
            self.anchor = Some(boxed.clone());
            self.cursor = Some(boxed.clone());
            self.selected.insert(boxed);
        }
        self.selected_hint.set(None);
    }

    /// Shift-click: select every visible row from the anchor's row to `row`,
    /// inclusive. Without a visible anchor this behaves like `select_row`.
    pub fn extend_to_row(&mut self, row: usize) {
        if self.order.is_empty() {
            return;
        }
        let row = row.min(self.order.len() - 1);
        let Some(anchor_row) = self.anchor.as_deref().and_then(|name| self.row_of(name)) else {
            self.select_row(row);
            return;
        };
        let (lo, hi) = if anchor_row <= row {
            (anchor_row, row)
        } else {
            (row, anchor_row)
        };
        self.selected.clear();
        self.selected.reserve(hi - lo + 1);
        for r in lo..=hi {
            let name = &self.entries[self.order[r] as usize].name;
            self.selected.insert(name.clone());
        }
        let cursor = self.entries[self.order[row] as usize].name.clone();
        self.cursor = Some(cursor);
        self.selected_hint.set(Some(row));
    }

    /// Shift-arrow: extend the range to the cursor's row plus `delta`, clamped.
    pub fn extend_selection(&mut self, delta: isize) {
        let len = self.order.len();
        if len == 0 {
            return;
        }
        let row = match self.selected_row() {
            None => 0,
            Some(row) => {
                if delta >= 0 {
                    row.saturating_add(delta as usize).min(len - 1)
                } else {
                    row.saturating_sub(delta.unsigned_abs())
                }
            }
        };
        self.extend_to_row(row);
    }

    /// Selects every visible row; the cursor stays if it is visible, else the
    /// first row.
    pub fn select_all(&mut self) {
        let len = self.order.len();
        if len == 0 {
            self.clear_selection();
            return;
        }
        self.selected.clear();
        self.selected.reserve(len);
        for &i in &self.order {
            let name = &self.entries[i as usize].name;
            self.selected.insert(name.clone());
        }
        match self.selected_row() {
            Some(row) => self.selected_hint.set(Some(row)),
            None => {
                let name = self.entries[self.order[0] as usize].name.clone();
                self.cursor = Some(name.clone());
                self.anchor = Some(name);
                self.selected_hint.set(Some(0));
            }
        }
    }

    /// Replaces the selection; cursor and anchor become the first name given.
    pub fn select_names(&mut self, names: Vec<Box<str>>) {
        let first = names.first().cloned();
        self.selected.clear();
        self.selected.reserve(names.len());
        for name in names {
            self.selected.insert(name);
        }
        self.cursor = first.clone();
        self.anchor = first;
        self.selected_hint.set(None);
    }

    /// Rebuilds/sorts the visible order for the current entries and settings.
    fn sort_order(&mut self) {
        let entries = &self.entries;
        let keys = &self.keys;
        with_sort!(self.sort, entries, keys, |cmp| {
            self.order.sort_unstable_by(|&a, &b| cmp(a, b));
        });
    }

    /// Applies current settings in one pass: rebuilding the filtered order if
    /// show_hidden changed, then sorting once for the current sort.
    pub(crate) fn apply_settings(&mut self, show_hidden: bool, sort: Sort) {
        let hidden_changed = self.show_hidden != show_hidden;
        let sort_changed = self.sort != sort;
        if !hidden_changed && !sort_changed {
            return;
        }
        self.show_hidden = show_hidden;
        self.sort = sort;
        if hidden_changed {
            self.order.clear();
            self.order.reserve(self.entries.len());
            for (i, e) in self.entries.iter().enumerate() {
                if show_hidden || !e.hidden {
                    self.order.push(i as u32);
                }
            }
        }
        self.sort_order();
        self.version = self.version.wrapping_add(1);
    }

    /// Moves selection, cursor and anchor into `dest` (used when restarting a
    /// streaming first load during a refresh request).
    pub(crate) fn transfer_selection(&mut self, dest: &mut Listing) {
        dest.selected = std::mem::take(&mut self.selected);
        dest.cursor = self.cursor.take();
        dest.anchor = self.anchor.take();
        dest.selected_hint.set(None);
    }

    /// Swaps a finished refresh listing in, applying the settings currently on
    /// `self`, carrying selection/cursor/anchor over by name, and applying
    /// `select_names` (the names that exist) when given. The caller reveals the
    /// cursor after a selection replacement.
    pub(crate) fn swap_in(&mut self, fresh: Listing, select_names: Option<Vec<Box<str>>>) {
        let row = self.selected_row();
        self.swap_in_at(fresh, select_names, row);
    }

    /// `swap_in` with the row the cursor was on, for when its name has changed already.
    fn swap_in_at(
        &mut self,
        mut fresh: Listing,
        select_names: Option<Vec<Box<str>>>,
        old_cursor_row: Option<usize>,
    ) {
        let old_version = self.version;
        let old_hint = self.selected_hint.get();
        let cursor = self.cursor.take();
        let anchor = self.anchor.take();
        let old_selected = std::mem::take(&mut self.selected);

        fresh.apply_settings(self.show_hidden, self.sort);

        if let Some(names) = select_names {
            let existing: Vec<Box<str>> = names
                .into_iter()
                .filter(|name| fresh.row_of(name).is_some())
                .collect();
            fresh.select_names(existing);
            fresh.version = old_version.wrapping_add(1);
            *self = fresh;
            return;
        }

        // Only names still in the folder stay selected: one that came back later must not be
        // selected already, unseen, when the next ⌫ arrives.
        if !old_selected.is_empty() {
            let kept = fresh.entries.iter().filter(|e| old_selected.contains(&*e.name));
            fresh.selected = kept.map(|e| e.name.clone()).collect();
        }
        let exists = |name: &str| fresh.entries.iter().any(|e| &*e.name == name);
        let cursor_gone = cursor.as_deref().is_some_and(|name| !exists(name));
        fresh.anchor = anchor.filter(|name| exists(name));
        if !cursor_gone {
            fresh.cursor = cursor;
            fresh.selected_hint.set(old_hint);
        } else if !fresh.order.is_empty() {
            // The cursor takes the row the vanished item had, as Finder's does after a delete.
            let row = old_cursor_row.unwrap_or(0).min(fresh.order.len() - 1);
            let name = fresh.get(row).name.clone();
            if fresh.selected.is_empty() {
                fresh.selected.insert(name.clone());
                fresh.anchor = Some(name.clone());
            }
            fresh.cursor = Some(name);
            fresh.selected_hint.set(Some(row));
        }
        fresh.version = old_version.wrapping_add(1);
        *self = fresh;
    }

    /// Takes over from `shown`, whose rows are on screen: they redraw.
    pub fn succeed(&mut self, shown: &Listing) {
        self.version = shown.version.wrapping_add(1);
    }

    /// Follows renamed and vanished items without reading anything again: `now` gives an entry's
    /// new name, or `None` when it is gone. What was selected stays selected.
    pub fn amend(&mut self, now: impl Fn(&str) -> Option<Box<str>>) {
        let mut fresh = Listing::new(self.show_hidden, self.sort);
        let mut kept = Vec::with_capacity(self.entries.len());
        for entry in &self.entries {
            if let Some(name) = now(&entry.name) {
                kept.push(entry.renamed(name));
            }
        }
        fresh.push(kept);
        fresh.state = std::mem::replace(&mut self.state, LoadState::Done);
        let follow = |name: &Box<str>| now(name).unwrap_or_else(|| name.clone());
        self.selected = self.selected.iter().map(follow).collect();
        let row = self.selected_row();
        self.cursor = self.cursor.as_ref().map(follow);
        self.anchor = self.anchor.as_ref().map(follow);
        self.selected_hint.set(None);
        self.swap_in_at(fresh, None, row);
    }

    pub fn find_prefix(&self, prefix: &str) -> Option<usize> {
        if prefix.is_empty() {
            return None;
        }
        let wanted: Vec<char> = prefix.chars().flat_map(char::to_lowercase).collect();
        self.order.iter().position(|&i| {
            let mut it = self.entries[i as usize].leaf().chars().flat_map(char::to_lowercase);
            wanted.iter().all(|&pc| it.next() == Some(pc))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fs_reader::Kind;

    fn entry(name: &str, kind: Kind) -> Entry {
        Entry {
            hidden: name.starts_with('.'),
            ..Entry::named(name, kind)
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

    fn assert_sorted(input: &[&str], expected: &[&str]) {
        let mut l = Listing::new(true, Sort::default());
        l.push(input.iter().map(|name| file(name)).collect());
        assert_eq!(visible(&l), expected);
    }

    fn all_sorts() -> impl Iterator<Item = Sort> {
        [Column::Name, Column::Kind, Column::Size, Column::Modified]
            .into_iter()
            .flat_map(|column| [false, true].map(|descending| Sort { column, descending }))
    }

    fn sample_entries() -> Vec<Entry> {
        vec![
            Entry {
                modified: 100,
                ..dir("zebra")
            },
            Entry {
                modified: 100,
                ..dir("alpha")
            },
            Entry {
                modified: 300,
                ..entry("beta-link", Kind::SymlinkDir)
            },
            Entry {
                size: 10,
                modified: 100,
                ..file("a.txt")
            },
            Entry {
                size: 30,
                modified: 300,
                ..file("b.txt")
            },
            Entry {
                size: 20,
                modified: 200,
                ..file("c.rs")
            },
            Entry {
                size: 20,
                modified: 200,
                ..file("report.pdf")
            },
            Entry {
                size: 5,
                modified: 400,
                ..file("package.json")
            },
            Entry {
                size: 10,
                modified: 300,
                ..entry("sym", Kind::Symlink)
            },
        ]
    }

    fn expected_for(sort: Sort) -> Vec<&'static str> {
        let folders: &[&str] = match sort {
            Sort {
                column: Column::Name,
                descending: false,
            } => &["alpha", "beta-link", "zebra"],
            Sort {
                column: Column::Name,
                descending: true,
            } => &["zebra", "beta-link", "alpha"],
            Sort {
                column: Column::Kind,
                descending: false,
            } => &["beta-link", "alpha", "zebra"],
            Sort {
                column: Column::Kind,
                descending: true,
            } => &["alpha", "zebra", "beta-link"],
            Sort {
                column: Column::Size,
                ..
            } => &["alpha", "beta-link", "zebra"],
            Sort {
                column: Column::Modified,
                descending: false,
            } => &["alpha", "zebra", "beta-link"],
            Sort {
                column: Column::Modified,
                descending: true,
            } => &["beta-link", "alpha", "zebra"],
        };
        let files: &[&str] = match sort {
            Sort {
                column: Column::Name,
                descending: false,
            } => &[
                "a.txt",
                "b.txt",
                "c.rs",
                "package.json",
                "report.pdf",
                "sym",
            ],
            Sort {
                column: Column::Name,
                descending: true,
            } => &[
                "sym",
                "report.pdf",
                "package.json",
                "c.rs",
                "b.txt",
                "a.txt",
            ],
            Sort {
                column: Column::Kind,
                descending: false,
            } => &[
                "sym",
                "package.json",
                "report.pdf",
                "a.txt",
                "b.txt",
                "c.rs",
            ],
            Sort {
                column: Column::Kind,
                descending: true,
            } => &[
                "c.rs",
                "a.txt",
                "b.txt",
                "report.pdf",
                "package.json",
                "sym",
            ],
            Sort {
                column: Column::Size,
                descending: false,
            } => &[
                "package.json",
                "a.txt",
                "sym",
                "c.rs",
                "report.pdf",
                "b.txt",
            ],
            Sort {
                column: Column::Size,
                descending: true,
            } => &[
                "b.txt",
                "c.rs",
                "report.pdf",
                "a.txt",
                "sym",
                "package.json",
            ],
            Sort {
                column: Column::Modified,
                descending: false,
            } => &[
                "a.txt",
                "c.rs",
                "report.pdf",
                "b.txt",
                "sym",
                "package.json",
            ],
            Sort {
                column: Column::Modified,
                descending: true,
            } => &[
                "package.json",
                "b.txt",
                "sym",
                "c.rs",
                "report.pdf",
                "a.txt",
            ],
        };
        folders.iter().chain(files).copied().collect()
    }

    struct Rng(u64);

    impl Rng {
        fn next(&mut self) -> u64 {
            let mut x = self.0;
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            self.0 = x;
            x
        }

        fn below(&mut self, n: usize) -> usize {
            (self.next() % n as u64) as usize
        }
    }

    const ALPHABET: [char; 10] = ['a', 'B', 'z', '0', '1', '9', '-', '.', ' ', 'é'];

    fn gen_name(rng: &mut Rng) -> String {
        let len = rng.below(31); // 0..=30
        let mode = rng.below(6);
        let mut s = String::new();
        if mode <= 1 {
            // Digit runs of any length (up to 30), naturally including leading zeros.
            for _ in 0..len {
                s.push((b'0' + rng.below(10) as u8) as char);
            }
        } else if mode == 2 {
            // Short non-digit prefix + a long digit run with controlled leading zeros.
            let prefix = rng.below(6).min(len);
            for _ in 0..prefix {
                s.push(ALPHABET[rng.below(3)]);
            }
            let run_len = len - prefix;
            let zeros = rng.below(run_len + 1);
            for _ in 0..zeros {
                s.push('0');
            }
            for _ in zeros..run_len {
                s.push((b'0' + rng.below(10) as u8) as char);
            }
        } else {
            for _ in 0..len {
                s.push(ALPHABET[rng.below(ALPHABET.len())]);
            }
        }
        s
    }

    #[test]
    fn sort_order() {
        let mut l = Listing::new(false, Sort::default());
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

        let mut l = Listing::new(false, Sort::default());
        l.push(vec![file("c"), file("B"), file("a")]);
        assert_eq!(visible(&l), ["a", "B", "c"]);

        // Case-insensitive ties fall back to raw bytes: "A" < "a".
        let mut l = Listing::new(false, Sort::default());
        l.push(vec![file("a"), file("A")]);
        assert_eq!(visible(&l), ["A", "a"]);
    }

    #[test]
    fn sorts_each_column_in_both_directions() {
        for sort in all_sorts() {
            let mut l = Listing::new(true, sort);
            l.push(sample_entries());
            assert_eq!(visible(&l), expected_for(sort), "{sort:?}");
        }
    }

    #[test]
    fn set_sort_keeps_selection_and_rows_follow_display_order() {
        let mut l = Listing::new(false, Sort::default());
        l.push(sample_entries());
        l.select_name(Some("report.pdf".into()));
        let before = visible(&l).iter().position(|&name| name == "report.pdf");
        assert_eq!(l.selected_row(), before);
        let mut version = l.version();
        for sort in all_sorts() {
            l.set_sort(sort);
            version += 1;
            assert_eq!(l.version(), version, "{sort:?}");
            assert_eq!(l.selected(), Some("report.pdf"), "{sort:?}");
            let shown = visible(&l);
            let selected_row = shown.iter().position(|&name| name == "report.pdf");
            assert_eq!(l.selected_row(), selected_row, "{sort:?}");
            for (row, name) in shown.into_iter().enumerate() {
                assert_eq!(l.row_of(name), Some(row), "{sort:?} {name}");
            }
            let row = l.selected_row().unwrap();
            assert_eq!(&*l.get(row).name, "report.pdf", "{sort:?}");
        }
    }

    #[test]
    fn hidden_toggle_under_size_descending() {
        let sort = Sort {
            column: Column::Size,
            descending: true,
        };
        let mut l = Listing::new(false, sort);
        l.push(vec![
            Entry {
                size: 1,
                ..file("small")
            },
            Entry {
                size: 100,
                ..entry(".big", Kind::File)
            },
            Entry {
                size: 50,
                ..file("large")
            },
            entry(".dir", Kind::Dir),
        ]);
        assert_eq!(visible(&l), ["large", "small"]);
        let version = l.version();
        l.set_show_hidden(true);
        assert_eq!(l.version(), version + 1);
        // Folders stay first; hidden files sort by size with the rest.
        assert_eq!(visible(&l), [".dir", ".big", "large", "small"]);
        l.set_show_hidden(false);
        assert_eq!(l.version(), version + 2);
        assert_eq!(visible(&l), ["large", "small"]);
    }

    #[test]
    fn natural_order_examples() {
        assert_sorted(&["a10", "B1", "b2", "a2"], &["a2", "a10", "B1", "b2"]);
        assert_sorted(&["x2y", "x01y", "x1y"], &["x1y", "x01y", "x2y"]);
        assert_sorted(
            &["report 10.pdf", "report 9.pdf"],
            &["report 9.pdf", "report 10.pdf"],
        );
        assert_sorted(
            &["file010", "file10", "file09", "file9"],
            &["file9", "file09", "file10", "file010"],
        );
        // Digits sort before letters; punctuation sorts before digits.
        assert_sorted(&["z", "a", "9", "0", "-"], &["-", "0", "9", "a", "z"]);
        // Non-ASCII lowercases by char, with ASCII digit runs still numeric.
        assert_sorted(&["é10", "É2", "e2", "É1"], &["e2", "É1", "É2", "é10"]);
        // Equal lowercase names fall back to raw bytes: "É" < "é".
        assert_sorted(&["é", "É"], &["É", "é"]);
    }

    #[test]
    fn natural_order_long_numbers_do_not_overflow() {
        let nine40 = format!("file-{}", "9".repeat(40));
        let one_zero40 = format!("file-1{}", "0".repeat(40));
        let many_zeros = format!("file-{}1", "0".repeat(30));
        let one = "file-1".to_string();
        let mut l = Listing::new(true, Sort::default());
        l.push(vec![
            file(&one_zero40),
            file(&nine40),
            file(&many_zeros),
            file(&one),
        ]);
        assert_eq!(
            visible(&l),
            [
                one.as_str(),
                many_zeros.as_str(),
                nine40.as_str(),
                one_zero40.as_str()
            ]
        );
    }

    #[test]
    fn row_of_follows_natural_order() {
        let mut l = Listing::new(true, Sort::default());
        l.push(vec![
            dir("v10"),
            dir("v2"),
            file("report 10.pdf"),
            file("report 9.pdf"),
            file("b2"),
            file("B1"),
            file("a10"),
            file("a2"),
        ]);
        assert_eq!(
            visible(&l),
            [
                "v2",
                "v10",
                "a2",
                "a10",
                "B1",
                "b2",
                "report 9.pdf",
                "report 10.pdf"
            ]
        );
        for (row, name) in visible(&l).into_iter().enumerate() {
            assert_eq!(l.row_of(name), Some(row), "row_of({name})");
        }
        assert_eq!(l.row_of("report 8.pdf"), None);
        assert_eq!(l.row_of("v3"), None);
    }

    #[test]
    fn natural_key_matches_cmp_name_property() {
        let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
        for _ in 0..200_000 {
            let a = gen_name(&mut rng);
            let b = gen_name(&mut rng);
            let expected = cmp_name(&a, &b);
            let ka = name_key(&a, false);
            let kb = name_key(&b, false);
            if a.is_ascii() && b.is_ascii() && ka != kb {
                assert_eq!(
                    ka.cmp(&kb),
                    expected,
                    "raw key contradicted cmp_name: {a:?} vs {b:?} ({ka:#034x}, {kb:#034x})"
                );
            }
            let ea = entry(&a, Kind::File);
            let eb = entry(&b, Kind::File);
            assert_eq!(
                cmp_key(ka, &ea, kb, &eb),
                expected,
                "cmp_key contradicted cmp_name: {a:?} vs {b:?}"
            );
        }

        // Sorting with the key comparator equals sorting with cmp_name.
        let names: Vec<String> = (0..5000).map(|_| gen_name(&mut rng)).collect();
        let mut expected = names.clone();
        expected.sort_by(|a, b| cmp_name(a, b));
        let entries: Vec<Entry> = names.iter().map(|n| file(n)).collect();
        let keys: Vec<u128> = entries.iter().map(|e| name_key(&e.name, false)).collect();
        let mut idx: Vec<u32> = (0..names.len() as u32).collect();
        idx.sort_unstable_by(|&x, &y| cmp_idx(x, y, &entries, &keys));
        let by_key: Vec<String> = idx.iter().map(|&i| names[i as usize].clone()).collect();
        assert_eq!(by_key, expected);

        let mut listing = Listing::new(true, Sort::default());
        listing.push(entries);
        let listed: Vec<&str> = visible(&listing);
        let expected_refs: Vec<&str> = expected.iter().map(|s| s.as_str()).collect();
        assert_eq!(listed, expected_refs);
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
        let mut one = Listing::new(false, Sort::default());
        one.push(data.clone());
        let mut three = Listing::new(false, Sort::default());
        three.push(data[..2].to_vec());
        three.push(data[2..5].to_vec());
        three.push(data[5..].to_vec());
        assert_eq!(visible(&one), visible(&three));
        assert_eq!(one.len(), three.len());
        assert_eq!(one.total(), three.total());
        assert_eq!(three.total(), data.len());
    }

    #[test]
    fn streaming_three_batches_equals_one_shot_for_every_sort() {
        let mut data = sample_entries();
        data.push(entry(".hidden-big", Kind::File));
        data.push(Entry {
            hidden: true,
            ..file("flagged.txt")
        });
        for sort in all_sorts() {
            let mut one = Listing::new(false, sort);
            one.push(data.clone());
            let mut three = Listing::new(false, sort);
            three.push(data[..4].to_vec());
            three.push(data[4..8].to_vec());
            three.push(data[8..].to_vec());
            assert_eq!(visible(&one), visible(&three), "{sort:?}");
            assert_eq!(visible(&three), expected_for(sort), "{sort:?}");
            assert_eq!(one.len(), three.len());
            assert_eq!(one.total(), three.total());
            assert_eq!(three.total(), data.len());
        }
    }

    #[test]
    fn hidden_toggle_and_version() {
        let mut l = Listing::new(false, Sort::default());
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
        let mut l = Listing::new(false, Sort::default());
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
        let mut l = Listing::new(false, Sort::default());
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
        let mut empty = Listing::new(false, Sort::default());
        empty.move_selection(1);
        assert_eq!(empty.selected(), None);
        empty.select_row(3);
        assert_eq!(empty.selected(), None);

        l.select_row(99);
        assert_eq!(l.selected(), Some("c"));
    }

    #[test]
    fn find_prefix() {
        let mut l = Listing::new(false, Sort::default());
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
        let mut l = Listing::new(false, Sort::default());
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

    fn time_pushes(label: &str, sort: Sort, batches: Vec<Vec<Entry>>) -> Listing {
        use std::time::{Duration, Instant};
        let mut l = Listing::new(false, sort);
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
        time_pushes(
            "bench_push_101k",
            Sort::default(),
            bench_batches(bench_entries()),
        );
    }

    /// Sibling benchmark with varying file sizes, sorted by Size descending.
    #[test]
    #[ignore]
    fn bench_push_101k_size_desc() {
        let mut entries = bench_entries();
        for (i, e) in entries.iter_mut().enumerate() {
            if !is_dir(e) {
                e.size = (i as u64 % 1000) * 10;
            }
        }
        let sort = Sort {
            column: Column::Size,
            descending: true,
        };
        time_pushes("bench_push_101k_size_desc", sort, bench_batches(entries));
    }

    #[test]
    fn selection_methods_keep_cursor_anchor_and_single_selection() {
        let mut l = Listing::new(false, Sort::default());
        l.push(vec![file("a"), file("b"), file("c"), file("d")]);
        assert_eq!(l.selected(), None);
        assert_eq!(l.selected_row(), None);
        assert_eq!(l.selection_len(), 0);
        assert!(l.selected_names().is_empty());

        l.select_name(Some("b".into()));
        assert_eq!(l.selected(), Some("b"));
        assert_eq!(l.selected_row(), Some(1));
        assert_eq!(l.selection_len(), 1);
        assert_eq!(l.selected_names(), vec![Box::<str>::from("b")]);
        assert!(l.is_selected("b"));
        assert!(!l.is_selected("a"));

        l.select_row(2);
        assert_eq!(l.selected(), Some("c"));
        assert_eq!(l.selected_row(), Some(2));
        assert_eq!(l.selection_len(), 1);
        assert_eq!(l.selected_names(), vec![Box::<str>::from("c")]);

        l.move_selection(1);
        assert_eq!(l.selected(), Some("d"));
        assert_eq!(l.selected_row(), Some(3));
        l.move_selection(10);
        assert_eq!(l.selected(), Some("d"));
        l.move_selection(-10);
        assert_eq!(l.selected(), Some("a"));
        assert_eq!(l.selected_row(), Some(0));

        l.select_name(None);
        assert_eq!(l.selected(), None);
        assert_eq!(l.selected_row(), None);
        assert_eq!(l.selection_len(), 0);
        assert!(l.selected_names().is_empty());
        assert!(!l.is_selected("a"));

        l.select_names(vec!["c".into(), "a".into()]);
        assert_eq!(l.selected(), Some("c"));
        assert_eq!(l.selected_row(), Some(2));
        assert_eq!(l.selection_len(), 2);
        assert_eq!(
            l.selected_names(),
            vec![Box::<str>::from("a"), Box::<str>::from("c")]
        );
        // Cursor/anchor is the first name given: extending from "c" reaches row 4.
        l.extend_to_row(3);
        assert_eq!(l.selected(), Some("d"));
        assert_eq!(
            l.selected_names(),
            vec![
                Box::<str>::from("c"),
                Box::<str>::from("d"),
            ]
        );
        assert_eq!(l.selection_len(), 2);

        let mut empty = Listing::new(false, Sort::default());
        empty.select_row(3);
        empty.move_selection(1);
        empty.extend_selection(1);
        empty.extend_to_row(2);
        empty.select_all();
        assert_eq!(empty.selected(), None);
        assert_eq!(empty.selected_row(), None);
        assert_eq!(empty.selection_len(), 0);
        assert!(empty.selected_names().is_empty());
    }

    #[test]
    fn toggle_name_adds_removes_and_moves_cursor_and_anchor() {
        let mut l = Listing::new(false, Sort::default());
        l.push(vec![file("a"), file("b"), file("c"), file("d"), file(".h")]);

        l.select_row(1); // b
        l.toggle_name("d");
        assert_eq!(l.selected(), Some("d"));
        assert_eq!(l.selected_row(), Some(3));
        assert_eq!(l.selection_len(), 2);
        assert!(l.is_selected("b"));
        assert!(l.is_selected("d"));
        assert_eq!(
            l.selected_names(),
            vec![Box::<str>::from("b"), Box::<str>::from("d")]
        );

        // Toggling off moves cursor and anchor to the removed name; it is no
        // longer in the selected set, so selected() is None and it isn't listed.
        l.toggle_name("b");
        assert_eq!(l.selected(), None);
        assert_eq!(l.selected_row(), Some(1));
        assert!(!l.is_selected("b"));
        assert_eq!(l.selection_len(), 1);
        assert_eq!(l.selected_names(), vec![Box::<str>::from("d")]);
        // Anchor is b, so extending to d selects b..=d again.
        l.extend_to_row(3);
        assert_eq!(
            l.selected_names(),
            vec![
                Box::<str>::from("b"),
                Box::<str>::from("c"),
                Box::<str>::from("d"),
            ]
        );

        l.select_name(None);
        l.toggle_name("b");
        assert!(l.is_selected("b"));
        assert_eq!(l.selected(), Some("b"));
        l.toggle_name("b");
        assert!(!l.is_selected("b"));
        assert_eq!(l.selected(), None);

        // Hidden and vanished names can be selected in the set, but
        // selected_names only lists names visible now.
        l.select_name(None);
        l.toggle_name(".h");
        assert_eq!(l.selection_len(), 1);
        assert!(l.selected_names().is_empty());
        l.toggle_name("zz");
        assert_eq!(l.selection_len(), 2);
        assert!(l.selected_names().is_empty());
        assert_eq!(l.selected(), Some("zz"));
        l.set_show_hidden(true);
        assert_eq!(l.selected_names(), vec![Box::<str>::from(".h")]);
    }

    #[test]
    fn extend_to_row_and_extend_selection_cover_both_range_directions() {
        let mut l = Listing::new(false, Sort::default());
        l.push(vec![
            file("a"),
            file("b"),
            file("c"),
            file("d"),
            file("e"),
        ]);

        // No anchor yet: acts as select_row.
        l.extend_to_row(2);
        assert_eq!(l.selected(), Some("c"));
        assert_eq!(l.selection_len(), 1);
        assert_eq!(l.selected_names(), vec![Box::<str>::from("c")]);

        // Anchor c, extend forward.
        l.extend_to_row(4);
        assert_eq!(l.selected(), Some("e"));
        assert_eq!(l.selected_row(), Some(4));
        assert_eq!(
            l.selected_names(),
            vec![
                Box::<str>::from("c"),
                Box::<str>::from("d"),
                Box::<str>::from("e"),
            ]
        );
        // Anchor is still c, so extending to row 1 selects b..=c.
        l.extend_to_row(1);
        assert_eq!(l.selected(), Some("b"));
        assert_eq!(l.selected_row(), Some(1));
        assert_eq!(
            l.selected_names(),
            vec![Box::<str>::from("b"), Box::<str>::from("c")]
        );
        // Anchor c still: extending past the end clamps to row 4.
        l.extend_to_row(99);
        assert_eq!(l.selected(), Some("e"));
        assert_eq!(l.selection_len(), 3);

        // Shift-arrows extend from the anchor to cursor + delta, clamped.
        l.select_row(1); // anchor b
        l.extend_selection(2);
        assert_eq!(l.selected(), Some("d"));
        assert_eq!(
            l.selected_names(),
            vec![
                Box::<str>::from("b"),
                Box::<str>::from("c"),
                Box::<str>::from("d"),
            ]
        );
        l.extend_selection(-1);
        assert_eq!(l.selected(), Some("c"));
        assert_eq!(
            l.selected_names(),
            vec![Box::<str>::from("b"), Box::<str>::from("c")]
        );
        l.extend_selection(-99);
        assert_eq!(l.selected(), Some("a"));
        assert_eq!(
            l.selected_names(),
            vec![Box::<str>::from("a"), Box::<str>::from("b")]
        );
        l.extend_selection(99);
        assert_eq!(l.selected(), Some("e"));
        assert_eq!(
            l.selected_names(),
            vec![
                Box::<str>::from("b"),
                Box::<str>::from("c"),
                Box::<str>::from("d"),
                Box::<str>::from("e"),
            ]
        );

        // An invisible anchor falls back to select_row.
        l.select_name(Some("missing".into()));
        l.extend_to_row(2);
        assert_eq!(l.selected(), Some("c"));
        assert_eq!(l.selected_names(), vec![Box::<str>::from("c")]);
    }

    #[test]
    fn select_all_selects_visible_rows_and_keeps_a_visible_cursor() {
        let mut l = Listing::new(false, Sort::default());
        l.push(vec![file("a"), file("b"), file(".h"), file("c")]);
        l.select_all();
        assert_eq!(l.selection_len(), 3);
        assert_eq!(l.selected(), Some("a"));
        assert_eq!(l.selected_row(), Some(0));
        assert_eq!(
            l.selected_names(),
            vec![
                Box::<str>::from("a"),
                Box::<str>::from("b"),
                Box::<str>::from("c"),
            ]
        );
        assert!(!l.is_selected(".h"));

        l.select_row(1); // b
        l.select_all();
        assert_eq!(l.selected(), Some("b"));
        assert_eq!(l.selected_row(), Some(1));
        assert_eq!(l.selection_len(), 3);

        // A cursor that isn't visible falls back to the first row.
        l.select_name(Some(".h".into()));
        l.select_all();
        assert_eq!(l.selected(), Some("a"));
        assert_eq!(l.selected_row(), Some(0));
        assert_eq!(l.selection_len(), 3);
        assert_eq!(
            l.selected_names(),
            vec![
                Box::<str>::from("a"),
                Box::<str>::from("b"),
                Box::<str>::from("c"),
            ]
        );

        l.set_show_hidden(true);
        l.select_all();
        assert_eq!(l.selection_len(), 4);
        assert!(l.is_selected(".h"));
        assert_eq!(
            l.selected_names(),
            vec![
                Box::<str>::from(".h"),
                Box::<str>::from("a"),
                Box::<str>::from("b"),
                Box::<str>::from("c"),
            ]
        );
    }

    #[test]
    fn selection_survives_sort_change_and_skips_hidden_or_vanished_names() {
        let mut l = Listing::new(false, Sort::default());
        l.push(sample_entries());
        l.push(vec![file(".hidden")]);
        l.select_names(vec![
            "report.pdf".into(),
            ".hidden".into(),
            "a.txt".into(),
        ]);
        assert_eq!(l.selected(), Some("report.pdf"));
        assert_eq!(l.selection_len(), 3);
        assert_eq!(
            l.selected_names(),
            vec![
                Box::<str>::from("a.txt"),
                Box::<str>::from("report.pdf"),
            ]
        );
        assert!(l.is_selected(".hidden"));
        assert!(!l.is_selected("missing"));

        for sort in all_sorts() {
            l.set_sort(sort);
            assert_eq!(l.selected(), Some("report.pdf"), "{sort:?}");
            assert_eq!(l.selection_len(), 3, "{sort:?}");
            assert!(l.is_selected("a.txt"), "{sort:?}");
            assert!(l.is_selected("report.pdf"), "{sort:?}");
            let expected: Vec<Box<str>> = visible(&l)
                .into_iter()
                .filter(|name| matches!(*name, "a.txt" | "report.pdf"))
                .map(Into::into)
                .collect();
            assert_eq!(l.selected_names(), expected, "{sort:?}");
            assert_eq!(
                l.selected_row(),
                l.row_of("report.pdf"),
                "cursor row follows the sort: {sort:?}"
            );
        }

        l.set_show_hidden(true);
        let names = l.selected_names();
        assert!(names.iter().any(|n| &**n == ".hidden"));
        assert_eq!(names.len(), 3);
    }

    /// Release-mode micro-benchmark for a 100k-row `select_all` and refresh swap.
    /// Run with: cargo test --release bench_select_all_and_swap_100k -- --ignored --nocapture
    #[test]
    #[ignore]
    fn bench_select_all_and_swap_100k() {
        use std::time::Instant;

        let entries = bench_entries();
        let count = entries.len();

        let mut l = Listing::new(false, Sort::default());
        l.push(entries.clone());
        let mut select_times = Vec::new();
        for _ in 0..5 {
            let start = Instant::now();
            l.select_all();
            select_times.push(start.elapsed().as_secs_f64() * 1e3);
            assert_eq!(l.selection_len(), count);
        }
        let median = |mut times: Vec<f64>| {
            times.sort_by(f64::total_cmp);
            times[times.len() / 2]
        };
        eprintln!(
            "bench_select_all_100k: median={:.2}ms min={:.2}ms max={:.2}ms",
            median(select_times.clone()),
            select_times.iter().copied().fold(f64::INFINITY, f64::min),
            select_times.iter().copied().fold(0.0, f64::max),
        );

        let mut swap_times = Vec::new();
        for _ in 0..5 {
            let mut old = Listing::new(false, Sort::default());
            old.push(entries.clone());
            old.select_all();
            let mut fresh = Listing::new(false, Sort::default());
            fresh.push(entries.clone());
            fresh.finish();
            let start = Instant::now();
            old.swap_in(fresh, None);
            swap_times.push(start.elapsed().as_secs_f64() * 1e3);
            assert_eq!(old.selection_len(), count);
            assert_eq!(old.selected(), Some("dir-00001"));
        }
        eprintln!(
            "bench_swap_100k: median={:.2}ms min={:.2}ms max={:.2}ms",
            median(swap_times.clone()),
            swap_times.iter().copied().fold(f64::INFINITY, f64::min),
            swap_times.iter().copied().fold(0.0, f64::max),
        );
    }
}
