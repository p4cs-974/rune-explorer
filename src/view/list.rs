//! The list: a column header (click to sort, drag a divider to resize) over the virtualised rows.

use std::borrow::Cow;

use rune::tok::{Theme, radius, type_};
use rune::{Align, Color, El, GrowthSpec, ScrollSpec, Tx, col, icon, row, text};

use crate::app::State;
use crate::format;
use crate::fs_reader::Kind;

const ROW_H: f32 = 30.0;

/// The header row and the scrolling rows, sharing one set of column widths (`s.widths`).
pub fn view(s: &State, t: Theme, accent: Color, dark: bool) -> El {
    // W3: column header above the scroll viewport.
    let rows = col()
        .key("rows")
        .w_full()
        .py(6.0)
        .growth(GrowthSpec::default())
        .virtual_rows(s.listing.len(), ROW_H, row_key, move |s: &State, i| {
            row_el(s, i, t, accent, dark)
        })
        .virtual_rows_version((s.listing.version(), s.location(), dark))
        // At the top, rows streaming in above show at once; scrolled, the reading position holds.
        .scroll_anchor_off_top()
        .virtual_overscan(0.5, 0.25);
    col()
        .key("list")
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .grow(1.0)
        .min_h(0.0)
        .child(rows)
}

fn row_key(s: &State, i: usize) -> Cow<'_, str> {
    Cow::Borrowed(&s.listing.get(i).name)
}

fn row_el(s: &State, i: usize, t: Theme, accent: Color, dark: bool) -> El {
    let e = s.listing.get(i);
    let selected = s.listing.selected() == Some(&*e.name);
    let (fg, fg2) = if selected {
        (Color::WHITE, Color::WHITE)
    } else {
        (t.text, t.text_secondary)
    };
    let press_name = e.name.clone();
    let open_name = e.name.clone();
    let size_text = if e.kind.is_folder() {
        "--".to_string()
    } else {
        format::size(e.size)
    };
    let num_font = type_::BODY.features("'tnum' 1");
    let kind_text = match e.kind {
        Kind::Symlink | Kind::SymlinkDir => "Alias",
        _ => e.ty.kind,
    };
    let w = s.widths;

    // The row spans the panel; the visible pill is inset so selection reads as a rounded chip.
    row().w_full().h(ROW_H).px(6.0).child(
        row()
            .w_full()
            .h_full()
            .px(10.0)
            .gap(10.0)
            .center_y()
            .radius(radius::SM)
            .fill(if selected { accent } else { Color::TRANSPARENT })
            .hover(if selected { accent } else { t.hover })
            .on_press(move |s: &mut State, tx: &mut Tx| {
                tx.instant();
                s.select(&press_name)
            })
            .on_double_press(move |s: &mut State, tx: &mut Tx| s.open(&open_name, tx))
            .child(icon(&e.ty.glyph.icon, 16.0).color(if selected {
                Color::WHITE
            } else {
                e.ty.glyph.tint(dark)
            }))
            .child(
                text(&*e.name)
                    .font(type_::TITLE)
                    .color(fg)
                    .grow(1.0)
                    .truncate(),
            )
            .child(
                text(kind_text)
                    .font(type_::BODY)
                    .color(fg2)
                    .w(w.kind)
                    .truncate(),
            )
            .child(
                text(size_text)
                    .font(num_font)
                    .color(fg2)
                    .w(w.size)
                    .align(Align::End)
                    .truncate(),
            )
            .child(
                text(format::date(e.modified, &s.today))
                    .font(num_font)
                    .color(fg2)
                    .w(w.modified)
                    .align(Align::End)
                    .truncate(),
            ),
    )
}
