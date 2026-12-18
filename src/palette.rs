//! The command palette (⌘K): every action with its shortcut, filtered by a fuzzy query,
//! driven from the keyboard.

use rune::tok::Theme;
use rune::{El, TextEdit};

use crate::actions::Action;
use crate::app::State;

pub struct Palette {
    pub query: TextEdit,
    /// Index into `matches(&query.text)`.
    pub picked: usize,
}

impl Palette {
    pub fn new() -> Palette {
        Palette {
            query: TextEdit::default(),
            picked: 0,
        }
    }
}

/// How well `query` fuzzy-matches `text`: `None` unless every query char appears in `text`
/// in order (case-insensitive); higher is better (contiguous runs, word starts, prefix).
pub fn score(query: &str, text: &str) -> Option<i32> {
    let _ = (query, text);
    todo!("W1")
}

/// Actions matching `query` by title, best first; every action in `Action::ALL` order when the
/// query is blank. Ties keep `Action::ALL` order.
pub fn matches(query: &str) -> Vec<Action> {
    let _ = query;
    todo!("W1")
}

/// The palette over the window: a scrim, then a centered panel keyed `"palette"` with the
/// focused field `"palette-field"` and one row per match (title, shortcut label on the right,
/// dimmed when `Action::enabled` is false). Up/Down move `picked`, Return runs the picked
/// action after closing, Escape or a click outside closes.
pub fn view(p: &Palette, s: &State, t: Theme) -> El {
    let _ = (p, s, t);
    todo!("W1")
}
