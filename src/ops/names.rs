//! Pure naming rules: Finder's copy names, Keep Both names, `untitled folder`, the part of a
//! name a rename selects, and which leaf names are valid. No I/O; `first_free` takes the
//! existence check as an argument.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use unicode_normalization::UnicodeNormalization;

const PACKAGE_EXTS: &[&str] = &[
    "app",
    "bundle",
    "framework",
    "plugin",
    "kext",
    "pkg",
    "mpkg",
    "appex",
    "xcodeproj",
    "xcworkspace",
    "playground",
    "photoslibrary",
    "rtfd",
    "lproj",
];

/// `name` split into stem and extension (extension without the dot; "" when none).
///
/// A file's extension is what follows the last `.` when the stem before it is non-empty and
/// the extension is 1–15 characters with no space (`a.txt` → (`a`, `txt`); `.zshrc` → (`.zshrc`,
/// ""); `archive.tar.gz` → (`archive.tar`, `gz`); `notes.` → (`notes.`, "")). A folder has one
/// only for package extensions (`app`, `bundle`, `framework`, `plugin`, `kext`, `pkg`, `mpkg`,
/// `appex`, `xcodeproj`, `xcworkspace`, `playground`, `photoslibrary`, `rtfd`, `lproj`), compared
/// case-insensitively: `Foo.app` → (`Foo`, `app`), folder `v1.2` → (`v1.2`, "").
pub fn split_ext(name: &str, is_dir: bool) -> (&str, &str) {
    let Some(dot) = name.rfind('.') else {
        return (name, "");
    };
    if dot == 0 {
        return (name, "");
    }
    let stem = &name[..dot];
    let ext = &name[dot + 1..];
    if is_dir {
        let lower = ext.to_ascii_lowercase();
        if PACKAGE_EXTS.contains(&lower.as_str()) {
            (stem, ext)
        } else {
            (name, "")
        }
    } else if !ext.is_empty() && ext.chars().count() <= 15 && !ext.chars().any(char::is_whitespace)
    {
        (stem, ext)
    } else {
        (name, "")
    }
}

/// Joins a stem and an extension back (`ext` "" → just the stem).
fn join(stem: &str, ext: &str) -> String {
    if ext.is_empty() {
        stem.to_string()
    } else {
        format!("{stem}.{ext}")
    }
}

/// Strips a trailing ` copy` or ` copy N` from a stem.
fn strip_copy_suffix(stem: &str) -> &str {
    let unnumbered = match stem.rsplit_once(' ') {
        Some((base, n)) if !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()) => base,
        _ => stem,
    };
    match unnumbered.strip_suffix(" copy") {
        Some(base) if !base.is_empty() => base,
        _ => stem,
    }
}

/// Strips a trailing ` N` that reads as a counter: 2 to 999 with no leading zero, so the year in
/// `Report 2024` and the track in `Track 01` stay.
fn strip_number_suffix(stem: &str) -> &str {
    match stem.rsplit_once(' ') {
        Some((base, n))
            if !base.is_empty()
                && n.len() <= 3
                && !n.starts_with('0')
                && n.bytes().all(|b| b.is_ascii_digit())
                && n.parse::<u32>().is_ok_and(|n| n >= 2) =>
        {
            base
        }
        _ => stem,
    }
}

/// Finder's name for the `n`th copy (n ≥ 1) of `name` in the same folder: n = 1 → `a copy.txt`,
/// n = 2 → `a copy 2.txt`. A stem already ending in ` copy` or ` copy N` is stripped to its base
/// first, so `copy_name("a copy.txt", _, 1)` and `copy_name("a copy 2.txt", _, 1)` are both
/// `a copy.txt`; callers search n = 1, 2, … with `first_free`, which then lands on the next
/// free one (`a copy 3.txt` when `a copy.txt` and `a copy 2.txt` exist), as Finder does.
pub fn copy_name(name: &str, is_dir: bool, n: u32) -> String {
    let (stem, ext) = split_ext(name, is_dir);
    let base = strip_copy_suffix(stem);
    let new_stem = if n == 1 {
        format!("{base} copy")
    } else {
        format!("{base} copy {n}")
    };
    join(&new_stem, ext)
}

/// The Keep Both name for the `n`th try (n ≥ 2) of an incoming `name`: n = 2 → `a 2.txt`,
/// n = 3 → `a 3.txt`. A stem already ending in a counter (` 2` to ` 999`) is stripped to its base
/// first, so `keep_both_name("a 2.txt", _, 2)` is `a 2.txt` and the `first_free` search from
/// n = 2 lands on `a 3.txt` when that one is taken. `Report 2024.pdf` becomes
/// `Report 2024 2.pdf`.
pub fn keep_both_name(name: &str, is_dir: bool, n: u32) -> String {
    let (stem, ext) = split_ext(name, is_dir);
    let base = strip_number_suffix(stem);
    join(&format!("{base} {n}"), ext)
}

/// `untitled folder`, then `untitled folder 2`, `untitled folder 3`, … (n ≥ 1).
pub fn untitled_folder(n: u32) -> String {
    if n == 1 {
        "untitled folder".to_string()
    } else {
        format!("untitled folder {n}")
    }
}

/// The first `dir.join(make(n))` for n = `start`, `start + 1`, … that `exists` says is free.
/// Gives up after 10,000 tries with the last candidate (callers then fail on create).
pub fn first_free(
    dir: &Path,
    start: u32,
    make: impl Fn(u32) -> String,
    exists: impl Fn(&Path) -> bool,
) -> PathBuf {
    let mut last = dir.join(make(start));
    for offset in 0..10_000u32 {
        let n = start.saturating_add(offset);
        let candidate = dir.join(make(n));
        if !exists(&candidate) {
            return candidate;
        }
        last = candidate;
    }
    last
}

/// Why `name` can't be a leaf name, or Ok. Refused: empty or only spaces, `.` and `..`, any
/// `/` or NUL, and more than 255 UTF-8 bytes. (`:` is allowed; Finder shows it as `/`.)
pub fn check_leaf(name: &str) -> Result<(), &'static str> {
    if name.is_empty() || name.chars().all(|c| c == ' ') {
        return Err("A name can’t be empty.");
    }
    if name == "." || name == ".." {
        return Err("That name is reserved.");
    }
    if name.contains('/') {
        return Err("A name can’t contain “/”.");
    }
    if name.contains('\0') {
        return Err("A name can’t contain a null character.");
    }
    if name.len() > 255 {
        return Err("That name is too long.");
    }
    Ok(())
}

/// The same string for every name a Mac volume takes for `name`: letter case and how accents are
/// spelled don't count. By way of upper case, since `ß` is `ss` there and `ς` is `σ`.
pub fn folded(name: &str) -> String {
    let upper = name.nfd().collect::<String>().to_uppercase();
    upper.to_lowercase().nfd().collect()
}

/// What keeps each `(item, new leaf name)` of a batch from its new name: a name that can't be
/// one, that two items would share, or that something outside the batch has (`exists`). Names are
/// compared as a Mac volume does, without letter case or how accents are spelled.
pub fn batch_problems(
    changes: &[(PathBuf, String)],
    exists: impl Fn(&Path) -> bool,
) -> Vec<Option<String>> {
    let folded = |path: &Path| folded(&path.to_string_lossy());
    let mut wanted: HashMap<String, u32> = HashMap::new();
    let targets: Vec<PathBuf> = changes
        .iter()
        .map(|(from, to)| from.with_file_name(to))
        .collect();
    for target in &targets {
        *wanted.entry(folded(target)).or_default() += 1;
    }
    let ours: HashSet<String> = changes.iter().map(|(from, _)| folded(from)).collect();
    let problem = |((from, name), to): (&(PathBuf, String), &PathBuf)| {
        if let Err(why) = check_leaf(name) {
            return Some(why.to_string());
        }
        let key = folded(to);
        if wanted[&key] > 1 {
            return Some("Two items would share this name.".to_string());
        }
        (from != to && !ours.contains(&key) && exists(to))
            .then(|| "This name is taken.".to_string())
    };
    changes.iter().zip(&targets).map(problem).collect()
}

/// Byte range of `name` that a rename selects at first: the stem (`split_ext`), the whole name
/// when there is no extension.
pub fn rename_selection(name: &str, is_dir: bool) -> std::ops::Range<usize> {
    let (stem, _) = split_ext(name, is_dir);
    0..stem.len()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn split_ext_files() {
        assert_eq!(split_ext("a.txt", false), ("a", "txt"));
        assert_eq!(split_ext(".zshrc", false), (".zshrc", ""));
        assert_eq!(split_ext("archive.tar.gz", false), ("archive.tar", "gz"));
        assert_eq!(split_ext("notes.", false), ("notes.", ""));
        assert_eq!(
            split_ext("my file.final version", false),
            ("my file.final version", "")
        );
        assert_eq!(
            split_ext("a.123456789012345", false),
            ("a", "123456789012345")
        );
        assert_eq!(
            split_ext("a.1234567890123456", false),
            ("a.1234567890123456", "")
        );
        assert_eq!(split_ext("README", false), ("README", ""));
    }

    #[test]
    fn split_ext_folders() {
        assert_eq!(split_ext("Foo.app", true), ("Foo", "app"));
        assert_eq!(split_ext("Foo.APP", true), ("Foo", "APP"));
        assert_eq!(split_ext("v1.2", true), ("v1.2", ""));
        assert_eq!(split_ext("Foo.Bundle", true), ("Foo", "Bundle"));
        assert_eq!(split_ext("Foo.txt", true), ("Foo.txt", ""));
    }

    #[test]
    fn copy_names() {
        assert_eq!(copy_name("a.txt", false, 1), "a copy.txt");
        assert_eq!(copy_name("a.txt", false, 2), "a copy 2.txt");
        assert_eq!(copy_name("a copy.txt", false, 1), "a copy.txt");
        assert_eq!(copy_name("a copy 2.txt", false, 3), "a copy 3.txt");
        assert_eq!(copy_name("folder", true, 1), "folder copy");
        assert_eq!(copy_name(".zshrc", false, 2), ".zshrc copy 2");
        assert_eq!(copy_name("Foo.app", true, 1), "Foo copy.app");
        assert_eq!(copy_name("a copy 2.txt", false, 1), "a copy.txt");
    }

    #[test]
    fn keep_both_names() {
        assert_eq!(keep_both_name("a.txt", false, 2), "a 2.txt");
        assert_eq!(keep_both_name("a 2.txt", false, 3), "a 3.txt");
        assert_eq!(keep_both_name("2024", false, 2), "2024 2");
        assert_eq!(
            keep_both_name("Report 2024.pdf", false, 2),
            "Report 2024 2.pdf"
        );
        assert_eq!(keep_both_name("Track 01.mp3", false, 2), "Track 01 2.mp3");
        assert_eq!(keep_both_name("folder", true, 2), "folder 2");
        assert_eq!(keep_both_name("a 2.txt", false, 2), "a 2.txt");
    }

    #[test]
    fn untitled_folders() {
        assert_eq!(untitled_folder(1), "untitled folder");
        assert_eq!(untitled_folder(2), "untitled folder 2");
        assert_eq!(untitled_folder(3), "untitled folder 3");
    }

    #[test]
    fn first_free_finds_first_candidate() {
        let dir = Path::new("/tmp/dir");
        let taken: HashSet<PathBuf> = ["/tmp/dir/untitled folder", "/tmp/dir/untitled folder 2"]
            .into_iter()
            .map(PathBuf::from)
            .collect();
        let found = first_free(dir, 1, untitled_folder, |p| taken.contains(p));
        assert_eq!(found, PathBuf::from("/tmp/dir/untitled folder 3"));

        let none_taken: HashSet<PathBuf> = HashSet::new();
        let found = first_free(
            dir,
            2,
            |n| keep_both_name("a.txt", false, n),
            |p| none_taken.contains(p),
        );
        assert_eq!(found, PathBuf::from("/tmp/dir/a 2.txt"));
    }

    #[test]
    fn first_free_gives_up_after_ten_thousand_tries() {
        let found = first_free(Path::new("/tmp/dir"), 1, |n| format!("{n}"), |_| true);
        assert_eq!(found, PathBuf::from("/tmp/dir/10000"));
    }

    #[test]
    fn check_leaf_refuses_bad_names() {
        assert!(check_leaf("").is_err());
        assert!(check_leaf("   ").is_err());
        assert!(check_leaf(".").is_err());
        assert!(check_leaf("..").is_err());
        assert!(check_leaf("a/b").is_err());
        assert!(check_leaf("a\0b").is_err());
        assert!(check_leaf(&"a".repeat(256)).is_err());
    }

    #[test]
    fn check_leaf_accepts_good_names() {
        assert!(check_leaf("a:b").is_ok());
        assert!(check_leaf("é").is_ok());
        assert!(check_leaf(&"a".repeat(255)).is_ok());
        assert!(check_leaf("file.txt").is_ok());
    }

    #[test]
    fn rename_selections() {
        assert_eq!(rename_selection("photo.jpeg", false), 0..5);
        assert_eq!(rename_selection("README", false), 0..6);
        assert_eq!(rename_selection(".zshrc", false), 0..6);
        assert_eq!(rename_selection("Foo.app", true), 0..3);
    }

    #[test]
    fn rename_selection_is_utf8_safe() {
        assert_eq!(rename_selection("été.txt", false), 0..5);
        assert_eq!(rename_selection("été", false), 0..5);
    }
}
