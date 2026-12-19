//! The list: a column header (click to sort, drag a divider to resize) over the virtualised rows.

use std::borrow::Cow;

use rune::tok::{Theme, radius, type_};
use rune::{
    Align, Color, Cursor, Drag, DragItem, El, GrowthSpec, Icon, Key, KeyEvent, Mods, Phase,
    ScrollSpec, Tx, col, el, icon, row, text, text_input,
};

use crate::app::State;
use crate::file_ops::{RENAME_FIELD, Rename};
use crate::format;
use crate::fs_reader::{Entry, Kind};
use crate::listing::{Column, Sort};
use crate::pane::{Pane, PaneId};

const ROW_H: f32 = 30.0;
/// A search result has a second line: the folder it is in, and the text found in it.
const RESULT_H: f32 = 46.0;
const HEADER_H: f32 = 26.0;
/// Width of the invisible hit area straddling each fixed column's left edge.
const HANDLE_W: f32 = 8.0;
/// The Name column never gets narrower than this; in a narrow Pane (a Split, or the Preview
/// Panel open) the fixed columns give up width instead, Kind first.
const NAME_MIN_W: f32 = 140.0;

/// How readily a fixed column gives up width when the Pane is too narrow (CSS flex-shrink).
fn give(column: Column) -> f32 {
    match column {
        Column::Kind => 4.0,
        _ => 1.0,
    }
}

static CHEVRON_UP: Icon = Icon {
    name: "explorer-chevron-up",
    view: 16.0,
    body: r#"<path d="M11 9.5L8 6.5L5 9.5" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round"/>"#,
};
static CHEVRON_DOWN: Icon = Icon {
    name: "explorer-chevron-down",
    view: 16.0,
    body: r#"<path d="M5 6.5L8 9.5L11 6.5" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

/// One Pane's header row and scrolling rows; every Pane shares one set of column widths
/// (`s.prefs.widths`). Rows look their Pane up by id, so a handler always reaches its own Pane.
pub fn view(s: &State, pane: &Pane, t: Theme, accent: Color, dark: bool) -> El {
    let id = pane.id;
    let row_h = if pane.results_shown() { RESULT_H } else { ROW_H };
    let rows = col()
        .key("rows")
        .w_full()
        .py(6.0)
        .growth(GrowthSpec::default())
        .virtual_rows(
            pane.listing.len(),
            row_h,
            move |s: &State, i| row_key(s, id, i),
            move |s: &State, i| match s.win.tabs.pane(id) {
                Some(pane) => row_el(s, pane, i, t, accent, dark),
                None => el(),
            },
        )
        // The listing bumps its version on sorts and filters, re-keying the rows; widths only
        // move cells inside mounted rows, which rebuild from state each commit.
        .virtual_rows_version((pane.listing.version(), pane.location(), dark))
        // At the top, rows streaming in above show at once; scrolled, the reading position holds.
        .scroll_anchor_off_top()
        .virtual_overscan(0.5, 0.25);
    col()
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .child(header(s, t))
        .child(
            col()
                .key(pane.list_key())
                .scroll(ScrollSpec {
                    stick_bottom: false,
                })
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .child(rows),
        )
}

fn header(s: &State, t: Theme) -> El {
    let w = s.prefs.widths;
    let sort = s.prefs.sort;
    let name = header_label("Name", Column::Name, sort, false, t)
        .key("header-name")
        .grow(1.0)
        .min_w(NAME_MIN_W)
        .on_press(|s: &mut State, tx: &mut Tx| s.sort_by(Column::Name, tx))
        .cursor(Cursor::Pointer)
        .hover(t.hover);
    let mut cells = row()
        .w_full()
        .h_full()
        .px(10.0)
        .gap(10.0)
        .center_y()
        .child(name);
    for (key, label, column, width, end) in [
        ("header-kind", "Kind", Column::Kind, w.kind, false),
        ("header-size", "Size", Column::Size, w.size, true),
        ("header-modified", "Date Modified", Column::Modified, w.modified, true),
    ] {
        cells = cells.child(
            header_label(label, column, sort, end, t)
                .key(key)
                .w(width)
                .shrink_by(give(column))
                .min_w(0.0)
                .on_press(move |s: &mut State, tx: &mut Tx| s.sort_by(column, tx))
                .cursor(Cursor::Pointer)
                .hover(t.hover)
                .child(resize_handle(column, t)),
        );
    }
    // Same insets and gaps as a row so each header cell sits over its column exactly.
    row()
        .key("header")
        .w_full()
        .h(HEADER_H)
        .px(6.0)
        .border_sides([0.0, 0.0, 1.0, 0.0], t.separator)
        .child(cells)
}

/// The label row of a header cell, with its sort chevron when `column` is the sorted one.
fn header_label(label: &'static str, column: Column, sort: Sort, end: bool, t: Theme) -> El {
    let sorted = sort.column == column;
    let color = if sorted { t.text } else { t.text_secondary };
    let mut r = row().h_full().center_y().gap(4.0).min_w(0.0);
    if end {
        r = r.justify_end();
    }
    r = r.child(
        text(label)
            .font(type_::LABEL)
            .color(color)
            .truncate()
            .shrink()
            .min_w(0.0),
    );
    if sorted {
        let glyph = if sort.descending {
            &CHEVRON_DOWN
        } else {
            &CHEVRON_UP
        };
        r = r.child(icon(glyph, 12.0).color(color).a11y_hidden());
    }
    r
}

/// The drag target on a fixed column's left edge: moving it left widens that column (Name
/// absorbs the difference); letting go saves, and a cancelled drag puts the width back.
fn resize_handle(column: Column, t: Theme) -> El {
    row()
        .key(match column {
            Column::Kind => "resize-kind",
            Column::Size => "resize-size",
            Column::Modified => "resize-modified",
            Column::Name => "resize-name",
        })
        .absolute(-HANDLE_W / 2.0, 0.0)
        .w(HANDLE_W)
        .h(HEADER_H)
        .justify_center()
        .cursor(Cursor::ResizeColumn)
        .on_drag(move |s: &mut State, d: &mut Drag, tx: &mut Tx| {
            let Some(width) = s.prefs.widths.get(column) else {
                return;
            };
            match d.phase {
                Phase::Down => d.data = width,
                Phase::Move => {
                    s.set_widths(s.prefs.widths.with(column, d.data - d.dx));
                    tx.instant();
                }
                Phase::Up => {
                    if d.cancelled() {
                        s.set_widths(s.prefs.widths.with(column, d.data));
                    } else {
                        s.save_settings();
                    }
                    tx.instant();
                }
            }
        })
        .child(el().w(1.0).h(14.0).fill(t.separator))
}

fn row_key(s: &State, id: PaneId, i: usize) -> Cow<'_, str> {
    match s.win.tabs.pane(id) {
        Some(pane) if i < pane.listing.len() => Cow::Borrowed(&pane.listing.get(i).name),
        _ => Cow::Owned(i.to_string()),
    }
}

fn row_el(s: &State, pane: &Pane, i: usize, t: Theme, accent: Color, dark: bool) -> El {
    let e = pane.listing.get(i);
    let id = pane.id;
    let selected = pane.listing.is_selected(&e.name);
    let dropping = e.kind.is_folder()
        && matches!(&s.win.drop_over, Some((p, Some(n))) if *p == id && **n == *e.name);
    let (fg, fg2) = if selected {
        (Color::WHITE, Color::WHITE)
    } else {
        (t.text, t.text_secondary)
    };
    let press_name = e.name.clone();
    let (toggle_name, extend_name) = (e.name.clone(), e.name.clone());
    let (drag_name, start_name) = (e.name.clone(), e.name.clone());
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
    let w = s.prefs.widths;

    let name = match s.renaming(id, &e.name) {
        Some(rename) => name_field(rename, t),
        None => text(e.leaf())
            .font(type_::TITLE)
            .color(fg)
            .grow(1.0)
            .min_w(NAME_MIN_W)
            .truncate(),
    };
    let (name, row_h) = if pane.results_shown() {
        let where_found = text(where_found(e))
            .key("where")
            .font(type_::BODY)
            .color(fg2)
            .truncate();
        let lines = col().grow(1.0).min_w(NAME_MIN_W).gap(1.0);
        let name = row().w_full().child(name);
        (lines.child(name).child(where_found), RESULT_H)
    } else {
        (name, ROW_H)
    };

    // The row spans the panel; the visible pill is inset so selection reads as a rounded chip.
    let mut pill = row()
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
            s.select_in(id, &press_name, tx)
        })
        .on_press_with(Mods::CMD, move |s: &mut State, tx: &mut Tx| {
            tx.instant();
            s.toggle_in(id, &toggle_name, tx)
        })
        .on_press_with(Mods::SHIFT, move |s: &mut State, tx: &mut Tx| {
            tx.instant();
            s.extend_in(id, &extend_name, tx)
        })
        .on_double_press(move |s: &mut State, tx: &mut Tx| s.open_in(id, &open_name, tx))
        .drag_out(move |s: &State| {
            let files = s.dragged_from(id, &drag_name);
            let item = files.iter().fold(DragItem::new(), |item, f| item.file(f));
            (!files.is_empty()).then(|| item.within_app())
        })
        .on_drag_start(move |s: &mut State, tx: &mut Tx| {
            let selected = |p: &Pane| p.listing.is_selected(&start_name);
            if !s.win.tabs.pane(id).is_some_and(selected) {
                s.select_in(id, &start_name, tx);
            }
        })
        .child(icon(&e.ty.glyph.icon, 16.0).color(if selected {
            Color::WHITE
        } else {
            e.ty.glyph.tint(dark)
        }))
        .child(name)
        .child(
            text(kind_text)
                .key("kind")
                .font(type_::BODY)
                .color(fg2)
                .w(w.kind)
                .shrink_by(give(Column::Kind))
                .min_w(0.0)
                .truncate(),
        )
        .child(
            text(size_text)
                .key("size")
                .font(num_font)
                .color(fg2)
                .w(w.size)
                .shrink_by(give(Column::Size))
                .min_w(0.0)
                .align(Align::End)
                .truncate(),
        )
        .child(
            text(format::date(e.modified, &pane.today))
                .key("modified")
                .font(num_font)
                .color(fg2)
                .w(w.modified)
                .shrink_by(give(Column::Modified))
                .min_w(0.0)
                .align(Align::End)
                .truncate(),
        );
    if s.ops.is_cut(pane.location(), &e.name) {
        pill = pill.opacity(0.5);
    }
    if dropping {
        pill = pill.border(2.0, accent);
    }
    if e.kind.is_folder() {
        let (into, over_name) = (e.name.clone(), e.name.clone());
        pill = pill
            .on_drop_files(move |s: &mut State, files, _| s.drop_files(id, Some(&into), files))
            .on_drop_hover(move |s: &mut State, over, _| s.hover_drop(id, Some(&over_name), over));
    }
    row().w_full().h(row_h).px(6.0).child(pill)
}

/// The folder a search result is in, from the searched one, then the line found in it.
fn where_found(e: &Entry) -> String {
    let folder = e.name.rsplit_once('/').map_or("", |(folder, _)| folder);
    match &e.found {
        None if folder.is_empty() => "In this folder".to_string(),
        None => folder.to_string(),
        Some(found) if folder.is_empty() => format!("Line {}: {}", found.line, found.text),
        Some(found) => format!("{folder}  ·  Line {}: {}", found.line, found.text),
    }
}

/// Outline of a name field whose name was refused.
const REFUSED: u32 = 0xE5484D;

/// The name as a text field (Rename), with why a name was refused beside it.
fn name_field(rename: &Rename, t: Theme) -> El {
    let outline = if rename.refused.is_some() { Color::srgb(REFUSED) } else { t.card_border };
    let field = text_input(&rename.edit, type_::TITLE.lh(22.0))
        .key(RENAME_FIELD)
        .label("Name")
        .single_line()
        .grow(1.0)
        .min_w(0.0)
        .h(24.0)
        .px(4.0)
        .radius(radius::SM)
        .fill(t.card)
        .border(1.0, outline)
        .color(t.text)
        .on_edit_opt(|s: &mut State| s.win.rename.as_mut().map(|r| &mut r.edit))
        .on_submit(|s: &mut State, tx: &mut Tx| s.commit_rename(tx))
        .on_input_key(|s: &mut State, k: &KeyEvent, tx: &mut Tx| {
            let cancel = k.key == Key::Escape;
            if cancel {
                s.cancel_rename(tx);
            }
            cancel
        })
        .on_focus_change(|s: &mut State, focused: bool, tx: &mut Tx| {
            if !focused {
                s.commit_rename(tx);
            }
        });
    let why = rename.refused.as_deref().map(|why| {
        text(why)
            .key("rename-refused")
            .font(type_::BODY)
            .color(Color::WHITE)
            .truncate()
    });
    row()
        .grow(1.0)
        .min_w(NAME_MIN_W)
        .gap(8.0)
        .center_y()
        .child(field)
        .children(why)
}

#[cfg(test)]
mod tests {
    use crate::app::test_runtime;
    use std::fs;
    use std::path::PathBuf;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_dir(label: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "rune_explorer_list_{label}_{}_{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(dir.join("folder")).unwrap();
        fs::write(dir.join("a.txt"), b"hello").unwrap();
        fs::write(dir.join("b.txt"), b"world!").unwrap();
        dir
    }

    #[test]
    fn header_and_resize_handles_render_aligned_with_rows() {
        let dir = temp_dir("header");
        let rt = test_runtime(dir.clone());
        for key in [
            "header",
            "header-name",
            "header-kind",
            "header-size",
            "header-modified",
            "resize-kind",
            "resize-size",
            "resize-modified",
        ] {
            assert!(rt.find(key).is_some(), "{key} was not rendered");
        }
        // Each fixed header cell centres over its row cell (same column x and width).
        for (header, cell) in [
            ("header-kind", "kind"),
            ("header-size", "size"),
            ("header-modified", "modified"),
        ] {
            let (hx, _) = rt.find(header).unwrap();
            let (cx, _) = rt
                .find(cell)
                .unwrap_or_else(|| panic!("row {cell} was not rendered"));
            assert!(
                (hx - cx).abs() <= 1.0,
                "{header} at x={hx}, row {cell} at x={cx}"
            );
        }
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn dragging_the_kind_divider_left_widens_the_kind_column() {
        let dir = temp_dir("resize");
        let mut rt = test_runtime(dir.clone());
        let before = rt.state.prefs.widths.kind;
        let (x, y) = rt
            .find("resize-kind")
            .expect("resize-kind was not rendered");
        rt.pointer_down(x, y);
        rt.frame(0.0);
        for step in 1..=4 {
            rt.pointer_move(x - 40.0 * step as f32 / 4.0, y);
            rt.frame(0.0);
        }
        rt.pointer_up(x - 40.0, y);
        rt.frame(0.0);
        let after = rt.state.prefs.widths.kind;
        assert!(
            (after - (before + 40.0)).abs() <= 1.0,
            "kind width went from {before} to {after}, expected {}",
            before + 40.0
        );
        fs::remove_dir_all(&dir).unwrap();
    }
}
