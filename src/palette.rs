//! The command palette (⌘K): every action with its shortcut, filtered by a fuzzy query,
//! driven from the keyboard.

use rune::tok::{Theme, radius, type_};
use rune::{Color, El, Key, KeyEvent, ScrollSpec, TextEdit, Tx, col, el, row, text, text_input};

use crate::actions::Action;
use crate::app::{Overlay, State};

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

const PREFIX_BONUS: i32 = 20;
const WORD_BONUS: i32 = 10;
const CONSECUTIVE_BONUS: i32 = 6;
const MAX_GAP_PENALTY: i32 = 6;

/// How well `query` fuzzy-matches `text`: `None` unless every query char appears in `text`
/// in order (case-insensitive); higher is better (contiguous runs, word starts, prefix).
pub fn score(query: &str, text: &str) -> Option<i32> {
    let q: Vec<char> = query.chars().flat_map(char::to_lowercase).collect();
    let t: Vec<char> = text.chars().collect();
    let lower: Vec<char> = t.iter().map(|c| c.to_ascii_lowercase()).collect();
    let Some(&q0) = q.first() else {
        return Some(0);
    };
    // A word starts after a non-alphanumeric char or at a lowercase-to-uppercase step.
    let word_start = |i: usize| {
        i == 0 || !t[i - 1].is_alphanumeric() || (t[i].is_uppercase() && t[i - 1].is_lowercase())
    };
    let mut best = None;
    for start in (0..lower.len()).filter(|&i| lower[i] == q0) {
        let mut total = 1 + if start == 0 {
            PREFIX_BONUS
        } else if word_start(start) {
            WORD_BONUS
        } else {
            0
        };
        let mut prev = start;
        let mut matched = true;
        for &qc in &q[1..] {
            let Some(i) = (prev + 1..lower.len()).find(|&i| lower[i] == qc) else {
                matched = false;
                break;
            };
            total += 1;
            if word_start(i) {
                total += WORD_BONUS;
            }
            if i == prev + 1 {
                total += CONSECUTIVE_BONUS;
            } else {
                total -= (i - prev - 1).min(MAX_GAP_PENALTY as usize) as i32;
            }
            prev = i;
        }
        if matched {
            best = best.max(Some(total));
        }
    }
    best
}

/// Actions matching `query` by title, best first; every action in `Action::ALL` order when the
/// query is blank. Ties keep `Action::ALL` order.
pub fn matches(query: &str) -> Vec<Action> {
    if query.trim().is_empty() {
        return Action::ALL.to_vec();
    }
    let mut scored: Vec<(Action, i32)> = Action::ALL
        .iter()
        .copied()
        .filter_map(|a| score(query, a.title()).map(|s| (a, s)))
        .collect();
    scored.sort_by(|a, b| b.1.cmp(&a.1));
    scored.into_iter().map(|(a, _)| a).collect()
}

/// The palette over the window: a scrim, then a centered panel keyed `"palette"` with the
/// focused field `"palette-field"` and one row per match (title, shortcut label on the right,
/// dimmed when `Action::enabled` is false). Up/Down move `picked`, Return runs the picked
/// action after closing, Escape or a click outside closes.
pub fn view(p: &Palette, s: &State, t: Theme, accent: Color) -> El {
    let found = matches(&p.query.text);
    let picked = p.picked.min(found.len().saturating_sub(1));

    let field = text_input(&p.query, type_::BODY.lh(26.0))
        .key("palette-field")
        .label("Search commands")
        .single_line()
        .grow(1.0)
        .color(t.text)
        .placeholder("Search commands", t.text_secondary)
        .on_edit_opt(|s: &mut State| match &mut s.overlay {
            Overlay::Palette(p) => Some(&mut p.query),
            _ => None,
        })
        .on_input_change(|s: &mut State, tx: &mut Tx| {
            if let Overlay::Palette(p) = &mut s.overlay {
                p.picked = 0;
            }
            tx.scroll_to_y("palette-list", 0.0);
        })
        .on_input_key(|s: &mut State, ev: &KeyEvent, tx: &mut Tx| {
            if !ev.mods.is_empty() {
                return false;
            }
            let step: isize = match ev.key {
                Key::Down => 1,
                Key::Up => -1,
                Key::Escape => {
                    s.close_overlay(tx);
                    return true;
                }
                _ => return false,
            };
            if let Overlay::Palette(p) = &mut s.overlay {
                let last = matches(&p.query.text).len().saturating_sub(1);
                p.picked = p.picked.saturating_add_signed(step).min(last);
                tx.scroll_into_view_in("palette-list", format!("palette-row-{}", p.picked));
            }
            true
        })
        .on_submit(|s: &mut State, tx: &mut Tx| {
            let action = match &s.overlay {
                Overlay::Palette(p) => matches(&p.query.text).get(p.picked).copied(),
                _ => None,
            };
            let Some(action) = action else {
                return;
            };
            let enabled = action.enabled(s);
            s.close_overlay(tx);
            if enabled {
                action.run(s, tx);
            }
        });

    let mut rows = col().key("palette-rows").w_full().gap(2.0);
    for (i, &action) in found.iter().enumerate() {
        let is_picked = i == picked;
        let enabled = action.enabled(s);
        let fg = if is_picked {
            Color::WHITE
        } else if enabled {
            t.text
        } else {
            t.text_secondary
        };
        let fg2 = if is_picked {
            Color::WHITE.alpha(0.8)
        } else {
            t.text_secondary
        };
        let mut r = row()
            .key(format!("palette-row-{i}"))
            .h(30.0)
            .w_full()
            .px(10.0)
            .gap(10.0)
            .center_y()
            .radius(radius::SM)
            .fill(if is_picked {
                accent
            } else {
                Color::TRANSPARENT
            })
            .hover(if is_picked { accent } else { t.hover })
            .child(
                text(action.title())
                    .font(type_::BODY)
                    .color(fg)
                    .grow(1.0)
                    .truncate(),
            );
        if let Some(keys) = action.keys().first() {
            r = r.child(text(keys.label()).font(type_::BODY).color(fg2));
        }
        if !enabled {
            r = r.dim(0.5);
        } else {
            r = r.on_press(move |s: &mut State, tx: &mut Tx| {
                if action.enabled(s) {
                    s.close_overlay(tx);
                    action.run(s, tx);
                }
            });
        }
        rows = rows.child(r);
    }

    let list = col()
        .key("palette-list")
        .w_full()
        .max_h(320.0)
        .padding(6.0)
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .child(rows);

    let panel = col()
        .key("palette")
        .role("dialog")
        .label("Command Palette")
        .w(560.0)
        .fill(t.card)
        .radius(radius::LG)
        .border(1.0, t.card_border)
        .shadow(8.0, 28.0, t.shadow)
        .modal_tx(true, |s: &mut State, tx: &mut Tx| s.close_overlay(tx))
        .child(row().h(48.0).px(14.0).center_y().child(field))
        .child(el().h(1.0).w_full().fill(t.separator))
        .child(list);

    col()
        .key("palette-scrim")
        .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        .fill(Color::BLACK.alpha(0.28))
        .items_center()
        .pt(72.0)
        .child(panel)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn score_rejects_non_subsequences_and_accepts_empty() {
        assert_eq!(score("", "Back"), Some(0));
        assert_eq!(score("xyz", "Back"), None);
        assert_eq!(score("kb", "Back"), None);
        assert_eq!(score("baack", "Back"), None);
        assert!(score("bk", "Back").is_some());
    }

    #[test]
    fn score_prefers_prefix_and_word_starts() {
        assert!(score("back", "Back") > score("back", "Go Back"));
        assert!(score("gtf", "Go to Folder…") > score("gtf", "Against the flow"));
        assert!(score("hid", "Show or Hide Hidden Files") > score("hid", "Archived"));
    }

    #[test]
    fn matches_ranks_expected_top_actions_and_blank_lists_all() {
        assert_eq!(matches("").as_slice(), Action::ALL);
        assert_eq!(matches("   ").as_slice(), Action::ALL);
        assert_eq!(matches("gtf").first(), Some(&Action::GoToFolder));
        assert_eq!(matches("hid").first(), Some(&Action::ToggleHidden));
        assert_eq!(matches("back").first(), Some(&Action::Back));
        assert_eq!(matches("enclosing").first(), Some(&Action::EnclosingFolder));
    }
}
