//! Global settings that outlive a launch: hidden files, sort, column widths, whether the
//! Preview Panel shows, whether deleting outright asks first and whether the Blood Tools do the
//! searching. They apply to every folder, never per folder. Stored with Rune's prefs (`prefs.json` under
//! `~/Library/Application Support/<bundle id>/`; `RUNE_PREFS_DIR` moves it for tests).

use rune::prefs::Prefs;

use crate::blood_switch::Check;
use crate::blood_tools::Builds;
use crate::file_viewer::BUNDLE_ID;
use crate::listing::{Column, Sort};

/// Widths of the fixed columns in points; Name takes the rest of the row.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Widths {
    pub kind: f32,
    pub size: f32,
    pub modified: f32,
}

impl Widths {
    pub const MIN: f32 = 48.0;
    pub const MAX: f32 = 600.0;

    /// Width of `column`; `None` for Name, which fills the row.
    pub fn get(&self, column: Column) -> Option<f32> {
        match column {
            Column::Name => None,
            Column::Kind => Some(self.kind),
            Column::Size => Some(self.size),
            Column::Modified => Some(self.modified),
        }
    }

    /// These widths with `column` set to `width`, clamped to MIN..=MAX. Name is ignored.
    pub fn with(mut self, column: Column, width: f32) -> Widths {
        let width = width.clamp(Self::MIN, Self::MAX);
        match column {
            Column::Name => {}
            Column::Kind => self.kind = width,
            Column::Size => self.size = width,
            Column::Modified => self.modified = width,
        }
        self
    }
}

impl Default for Widths {
    fn default() -> Widths {
        Widths {
            kind: 160.0,
            size: 80.0,
            modified: 150.0,
        }
    }
}

/// Everything that is persisted, as one value.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Saved {
    pub show_hidden: bool,
    pub sort: Sort,
    pub widths: Widths,
    pub preview: bool,
    /// Deleting outright (⌘⌫) asks first.
    pub confirm_delete: bool,
    /// Search with the Blood Tools instead of the built-in search.
    pub blood: bool,
    pub dialog: bool,
    pub restore: bool,
}

impl Default for Saved {
    fn default() -> Saved {
        Saved {
            show_hidden: false,
            sort: Sort::default(),
            widths: Widths::default(),
            preview: false,
            confirm_delete: true,
            blood: false,
            dialog: false,
            restore: true,
        }
    }
}

pub struct Settings {
    pub(crate) prefs: Prefs,
}

const HIDDEN: &str = "show_hidden";
const SORT: &str = "sort";
const WIDTHS: &str = "column_widths";
const PREVIEW: &str = "preview_panel";
const CONFIRM_DELETE: &str = "confirm_delete";
const BLOOD: &str = "blood_tools";
const BLOOD_CHECK: &str = "blood_check";

impl Settings {
    pub fn open() -> Settings {
        Settings {
            prefs: Prefs::open(BUNDLE_ID),
        }
    }

    /// Nothing on disk, for tests.
    #[cfg(test)]
    pub fn memory() -> Settings {
        Settings {
            prefs: Prefs::memory(),
        }
    }

    /// The saved settings; anything missing or unreadable falls back to its default.
    pub fn load(&self) -> Saved {
        let d = Saved::default();
        let sort = self
            .prefs
            .get::<(String, bool)>(SORT)
            .and_then(|(column, descending)| {
                Some(Sort {
                    column: column_from(&column)?,
                    descending,
                })
            })
            .unwrap_or(d.sort);
        let widths = self
            .prefs
            .get::<(f32, f32, f32)>(WIDTHS)
            .map(|(kind, size, modified)| {
                d.widths
                    .with(Column::Kind, kind)
                    .with(Column::Size, size)
                    .with(Column::Modified, modified)
            })
            .unwrap_or(d.widths);
        Saved {
            show_hidden: self.prefs.get(HIDDEN).unwrap_or(d.show_hidden),
            sort,
            widths,
            preview: self.prefs.get(PREVIEW).unwrap_or(d.preview),
            confirm_delete: self.prefs.get(CONFIRM_DELETE).unwrap_or(d.confirm_delete),
            blood: self.prefs.get(BLOOD).unwrap_or(d.blood),
            dialog: self.prefs.get("dialog_helper").unwrap_or(d.dialog),
            restore: self.prefs.get("restore_windows").unwrap_or(d.restore),
        }
    }

    /// The last daily check for newer Blood Tools.
    pub fn blood_check(&self) -> Option<Check> {
        let (at, bfd, bgrep) = self.prefs.get(BLOOD_CHECK)?;
        let offered = Builds { bfd, bgrep };
        Some(Check { at, offered })
    }

    pub fn save_blood_check(&mut self, check: &Check) {
        let Builds { bfd, bgrep } = &check.offered;
        let value = (check.at, bfd.clone(), bgrep.clone());
        if let Err(err) = self.prefs.set(BLOOD_CHECK, &value) {
            eprintln!("rune-explorer: could not save settings: {err:?}");
        }
    }

    /// Writes only what differs from what is saved, so a column drag rewrites one key.
    pub fn save(&mut self, now: &Saved) {
        let before = self.load();
        let result = (|| {
            if before.show_hidden != now.show_hidden {
                self.prefs.set(HIDDEN, &now.show_hidden)?;
            }
            if before.sort != now.sort {
                let sort = (
                    column_name(now.sort.column).to_string(),
                    now.sort.descending,
                );
                self.prefs.set(SORT, &sort)?;
            }
            if before.widths != now.widths {
                let w = now.widths;
                self.prefs.set(WIDTHS, &(w.kind, w.size, w.modified))?;
            }
            if before.preview != now.preview {
                self.prefs.set(PREVIEW, &now.preview)?;
            }
            if before.confirm_delete != now.confirm_delete {
                self.prefs.set(CONFIRM_DELETE, &now.confirm_delete)?;
            }
            if before.blood != now.blood {
                self.prefs.set(BLOOD, &now.blood)?;
            }
            if before.dialog != now.dialog {
                self.prefs.set("dialog_helper", &now.dialog)?;
            }
            if before.restore != now.restore {
                self.prefs.set("restore_windows", &now.restore)?;
            }
            Ok::<(), rune::prefs::PrefsError>(())
        })();
        if let Err(err) = result {
            eprintln!("rune-explorer: could not save settings: {err:?}");
        }
    }
}

fn column_name(column: Column) -> &'static str {
    match column {
        Column::Name => "name",
        Column::Kind => "kind",
        Column::Size => "size",
        Column::Modified => "modified",
    }
}

fn column_from(name: &str) -> Option<Column> {
    Some(match name {
        "name" => Column::Name,
        "kind" => Column::Kind,
        "size" => Column::Size,
        "modified" => Column::Modified,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_and_falls_back_to_defaults() {
        let dir = std::env::temp_dir().join(format!("rune_explorer_prefs_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("prefs.json");
        let mut s = Settings {
            prefs: Prefs::at(&path),
        };
        assert_eq!(s.load(), Saved::default());
        let now = Saved {
            show_hidden: true,
            sort: Sort {
                column: Column::Size,
                descending: true,
            },
            widths: Widths::default().with(Column::Kind, 5000.0),
            preview: true,
            confirm_delete: false,
            blood: true,
            dialog: true,
            restore: false,
        };
        s.save(&now);
        let reopened = Settings {
            prefs: Prefs::at(&path),
        };
        let loaded = reopened.load();
        assert_eq!(loaded, now);
        assert_eq!(loaded.widths.kind, Widths::MAX, "widths are clamped");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
