//! Renaming several items at once: what to find in each name, what to put in its place, and a
//! pattern for the whole name, with every new name shown before anything changes.

use std::path::PathBuf;

use rune::color::oklch;
use rune::tok::{Theme, radius, type_};
use rune::{Color, El, ScrollSpec, TextEdit, Tx, col, row, text, text_input};

use crate::app::State;
use crate::ops::{Request, fs, names};
use crate::windows::Overlay;

/// New names shown at most; clashes are looked for in all of them.
const SHOWN: usize = 200;

/// One item of the batch.
struct Item {
    path: PathBuf,
    stem: String,
    /// With its dot, or empty. It stays whatever the pattern says.
    ext: String,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Field {
    Find,
    Replace,
    Pattern,
}

pub struct Batch {
    items: Vec<Item>,
    find: TextEdit,
    replace: TextEdit,
    pattern: TextEdit,
    /// What the fields said when `names` and `problems` were worked out.
    planned: Option<[String; 3]>,
    names: Vec<String>,
    problems: Vec<Option<String>>,
}

impl Batch {
    pub fn new(items: Vec<PathBuf>) -> Self {
        let items = items.into_iter().map(|path| {
            let name = path
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned();
            let stem = names::split_ext(&name, fs::is_dir(&path)).0.to_string();
            let ext = name[stem.len()..].to_string();
            Item { path, stem, ext }
        });
        let mut batch = Self {
            items: items.collect(),
            find: TextEdit::default(),
            replace: TextEdit::default(),
            pattern: TextEdit::new("{name}"),
            planned: None,
            names: Vec::new(),
            problems: Vec::new(),
        };
        batch.plan();
        batch
    }

    fn field(&mut self, field: Field) -> &mut TextEdit {
        match field {
            Field::Find => &mut self.find,
            Field::Replace => &mut self.replace,
            Field::Pattern => &mut self.pattern,
        }
    }

    /// Works out the new names after an edit; true when they changed.
    pub fn plan(&mut self) -> bool {
        let says = [&self.find, &self.replace, &self.pattern].map(|f| f.text.to_string());
        if self.planned.as_ref() == Some(&says) {
            return false;
        }
        let [find, replace, pattern] = &says;
        self.names.clear();
        for (i, item) in self.items.iter().enumerate() {
            let stem = match find.as_str() {
                "" => item.stem.clone(),
                find => item.stem.replace(find, replace),
            };
            // {n} first: a name that holds "{n}" itself stays as it is.
            let stem = pattern
                .replace("{n}", &(i + 1).to_string())
                .replace("{name}", &stem);
            self.names.push(format!("{stem}{}", item.ext));
        }
        self.problems = names::batch_problems(&self.changes(), fs::exists);
        self.planned = Some(says);
        true
    }

    fn changes(&self) -> Vec<(PathBuf, String)> {
        self.items
            .iter()
            .map(|item| item.path.clone())
            .zip(self.names.iter().cloned())
            .collect()
    }

    fn submit(s: &mut State, tx: &mut Tx) {
        let Overlay::Batch(batch) = &mut s.win.overlay else {
            return;
        };
        batch.plan();
        if batch.problems.iter().any(Option::is_some) {
            return;
        }
        let changes = batch.changes();
        s.close_overlay(tx);
        s.ask(Request::BatchRename(changes));
    }
}

/// The key of the field that gets the keyboard first.
pub const FIRST: &str = "batch-find";

fn field(label: &str, key: &'static str, edit: &TextEdit, which: Field, t: Theme) -> El {
    let input = text_input(edit, type_::BODY.lh(28.0))
        .key(key)
        .label(label)
        .single_line()
        .grow(1.0)
        .color(t.text)
        .on_edit_opt(move |s: &mut State| match &mut s.win.overlay {
            Overlay::Batch(batch) => Some(batch.field(which)),
            _ => None,
        })
        .on_submit(Batch::submit);
    row()
        .w_full()
        .gap(10.0)
        .center_y()
        .child(
            col()
                .w(86.0)
                .child(text(label).font(type_::BODY).color(t.text_secondary)),
        )
        .child(
            row()
                .grow(1.0)
                .min_w(0.0)
                .px(8.0)
                .radius(radius::SM)
                .fill(t.bg)
                .border(1.0, t.card_border)
                .child(input),
        )
}

pub fn view(batch: &Batch, t: Theme) -> El {
    let named = || batch.items.iter().zip(&batch.names).zip(&batch.problems);
    let clashes = batch.problems.iter().flatten().count();
    // Clashes first: one past the rows shown would hold the batch up unseen.
    let (wrong, fine): (Vec<_>, Vec<_>) = named().partition(|(_, problem)| problem.is_some());
    // Red that reads on the light and on the dark card.
    let red = oklch(0.6, 0.2, 25.0);
    let mut rows = col().w_full().gap(6.0);
    for ((item, to), problem) in wrong.into_iter().chain(fine).take(SHOWN) {
        let line = format!("{}{}  →  {to}", item.stem, item.ext);
        rows = rows.child(match problem {
            Some(why) => text(format!("{line}  ·  {why}")).color(red),
            None => text(line).color(t.text),
        });
    }
    if batch.items.len() > SHOWN {
        let more = format!("… and {} more", batch.items.len() - SHOWN);
        rows = rows.child(text(more).color(t.text_secondary));
    }
    let foot = match clashes {
        0 => "Return renames them all, ⌘Z brings them all back, Esc cancels.".to_string(),
        1 => "1 name can’t be used yet. Nothing is renamed until it can.".to_string(),
        n => format!("{n} names can’t be used yet. Nothing is renamed until they can."),
    };
    let panel = col()
        .key("batch")
        .role("dialog")
        .label("Rename items")
        .w(560.0)
        .px(18.0)
        .py(16.0)
        .gap(10.0)
        .fill(t.card)
        .radius(radius::LG)
        .border(1.0, t.card_border)
        .shadow(8.0, 28.0, t.shadow)
        .modal_tx(true, |s: &mut State, tx: &mut Tx| s.close_overlay(tx))
        .child(
            text(format!("Rename {} Items", batch.items.len()))
                .font(type_::TITLE)
                .color(t.text),
        )
        .child(field("Find", FIRST, &batch.find, Field::Find, t))
        .child(field(
            "Replace with",
            "batch-replace",
            &batch.replace,
            Field::Replace,
            t,
        ))
        .child(field(
            "Name",
            "batch-pattern",
            &batch.pattern,
            Field::Pattern,
            t,
        ))
        .child(
            text("{name} is the name so far and {n} counts from 1. Extensions stay.")
                .color(t.text_secondary),
        )
        .child(
            col()
                .key("rename-preview")
                .w_full()
                .h(200.0)
                .scroll(ScrollSpec {
                    stick_bottom: false,
                })
                .child(rows),
        )
        .child(text(foot).color(t.text_secondary));
    col()
        .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        .fill(Color::BLACK.alpha(0.28))
        .center()
        .child(panel)
}
