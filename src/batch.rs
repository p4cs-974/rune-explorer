use std::path::PathBuf;

use rune::tok::{Theme, radius, type_};
use rune::{Color, El, ScrollSpec, TextEdit, Tx, col, text, text_input};

use crate::app::State;
use crate::ops::{Request, names};
use crate::windows::Overlay;

pub struct Batch {
    items: Vec<PathBuf>,
    pattern: TextEdit,
}

impl Batch {
    pub fn new(items: Vec<PathBuf>) -> Self {
        let mut pattern = TextEdit::new("{n}-{name}");
        pattern.anchor = 0;
        pattern.focus = pattern.text.len();
        Self { items, pattern }
    }

    fn rows(&self) -> impl Iterator<Item = (&PathBuf, String)> {
        self.items.iter().enumerate().map(|(i, item)| {
            let name = item.file_name().unwrap_or_default().to_string_lossy();
            let number = (i + 1).to_string();
            let to = self
                .pattern
                .text
                .replace("{n}", &number)
                .replace("{name}", &name);
            (item, to)
        })
    }
}

pub fn view(batch: &Batch, t: Theme) -> El {
    let field = text_input(&batch.pattern, type_::BODY.lh(30.0))
        .key("batch-pattern")
        .label("Name pattern")
        .single_line()
        .w_full()
        .color(t.text)
        .on_edit_opt(|s: &mut State| match &mut s.win.overlay {
            Overlay::Batch(batch) => Some(&mut batch.pattern),
            _ => None,
        })
        .on_submit(|s: &mut State, tx: &mut Tx| {
            let Overlay::Batch(batch) = &s.win.overlay else {
                return;
            };
            let changes = batch.rows().map(|(from, to)| (from.clone(), to)).collect();
            s.close_overlay(tx);
            s.ask(Request::BatchRename(changes));
        });
    let mut rows = col().w_full().gap(6.0);
    for (path, to) in batch.rows().take(100) {
        let from = path.file_name().unwrap_or_default().to_string_lossy();
        let preview = match names::check_leaf(&to) {
            Ok(()) => format!("{from}  →  {to}"),
            Err(reason) => format!("{from}  ·  {reason}"),
        };
        rows = rows.child(text(preview).color(t.text));
    }
    if batch.items.len() > 100 {
        rows = rows
            .child(text(format!("… and {} more", batch.items.len() - 100)).color(t.text_secondary));
    }
    let panel = col()
        .key("batch")
        .role("dialog")
        .label("Rename items")
        .w(540.0)
        .max_h(400.0)
        .px(18.0)
        .py(16.0)
        .gap(10.0)
        .fill(t.card)
        .radius(radius::LG)
        .modal_tx(true, |s: &mut State, tx: &mut Tx| s.close_overlay(tx))
        .child(
            text(format!("Rename {} items", batch.items.len()))
                .font(type_::TITLE)
                .color(t.text),
        )
        .child(
            text("{name} includes the extension. {n} counts from 1 in list order.")
                .color(t.text_secondary),
        )
        .child(field)
        .child(
            col()
                .key("rename-preview")
                .min_h(0.0)
                .max_h(220.0)
                .scroll(ScrollSpec {
                    stick_bottom: false,
                })
                .child(rows),
        )
        .child(
            text("Return to rename · Esc to cancel · Taken names stop the batch")
                .color(t.text_secondary),
        );
    col()
        .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        .fill(Color::BLACK.alpha(0.28))
        .center()
        .child(panel)
}
