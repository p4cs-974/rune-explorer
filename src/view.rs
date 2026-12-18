//! Element tree: a drawn titlebar (navigation, path, count) over a rounded panel holding the
//! virtualised list.

use std::borrow::Cow;
use std::path::{Component, Path, PathBuf};

use rune::tok::{self, Theme, radius, type_};
use rune::{Align, Color, Cx, El, GrowthSpec, Icon, ScrollSpec, Tx, col, el, icon, row, text};

use crate::app::State;
use crate::format;
use crate::fs_reader::Kind;
use crate::listing::LoadState;

/// Height of the titlebar band the app draws; `app::spec` reserves it and centres the window
/// buttons in it.
pub const TITLEBAR_H: f32 = 44.0;
const ROW_H: f32 = 30.0;
const KIND_W: f32 = 160.0;
const SIZE_W: f32 = 80.0;
const DATE_W: f32 = 150.0;

static BACK: Icon = Icon {
    name: "explorer-back",
    view: 16.0,
    body: r#"<path d="M10 3.5 5.5 8l4.5 4.5" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"/>"#,
};
static FORWARD: Icon = Icon {
    name: "explorer-forward",
    view: 16.0,
    body: r#"<path d="M6 3.5 10.5 8 6 12.5" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"/>"#,
};
static EYE: Icon = Icon {
    name: "explorer-eye",
    view: 16.0,
    body: r#"<path d="M1.5 8S4 3.5 8 3.5 14.5 8 14.5 8 12 12.5 8 12.5 1.5 8 1.5 8Z" fill="none" stroke="currentColor" stroke-width="1.3" stroke-linejoin="round"/><circle cx="8" cy="8" r="2" fill="currentColor"/>"#,
};

pub fn view(s: &State, cx: &mut Cx<State>) -> El {
    let dark = cx.system_dark();
    let t = tok::theme(dark);
    let accent = tok::accent(0, dark);
    col()
        .w_full()
        .h_full()
        .fill(t.bg)
        .child(titlebar(s, t, cx.titlebar_inset()))
        .child(
            col()
                .key("panel")
                .grow(1.0)
                .min_h(0.0)
                .mx(8.0)
                .mb(8.0)
                .radius(radius::LG)
                .fill(t.card)
                .border(1.0, t.card_border)
                .clip_rounded(radius::LG)
                .child(match s.listing.load_state() {
                    LoadState::Failed(err) => message(err, t),
                    _ => list(s, t, accent, dark),
                }),
        )
}

/// `inset`: room for the macOS window buttons at the leading edge (0 in full screen).
fn titlebar(s: &State, t: Theme, inset: f32) -> El {
    let parts = crumbs_of(s.history.current());
    let last_index = parts.len().saturating_sub(1);
    let mut crumbs = row().key("breadcrumbs").gap(2.0).center_y().min_w(0.0);
    for (i, (path, label)) in parts.into_iter().enumerate() {
        if i > 0 {
            crumbs = crumbs.child(text("/").font(type_::BODY).color(t.text_secondary));
        }
        let last = i == last_index;
        crumbs = crumbs.child(
            row()
                .key(format!("crumb-{i}"))
                .h(24.0)
                .px(5.0)
                .center_y()
                .radius(radius::SM)
                .hover(t.hover)
                .on_press(move |s: &mut State, tx: &mut Tx| s.navigate(path.clone(), tx))
                .child(
                    text(label)
                        .font(if last { type_::TITLE } else { type_::BODY })
                        .color(if last { t.text } else { t.text_secondary })
                        .truncate(),
                ),
        );
    }
    let count = match s.listing.load_state() {
        LoadState::Loading => "Loading…".to_string(),
        _ => s.listing.len().to_string(),
    };

    row()
        .key("titlebar")
        .w_full()
        .h(TITLEBAR_H)
        .pl(inset + 12.0)
        .pr(10.0)
        .gap(4.0)
        .center_y()
        .window_drag()
        .child(icon_button(
            "back",
            "Back",
            &BACK,
            s.history.can_back(),
            false,
            t,
            |s, tx| s.back(tx),
        ))
        .child(icon_button(
            "forward",
            "Forward",
            &FORWARD,
            s.history.can_forward(),
            false,
            t,
            |s, tx| s.forward(tx),
        ))
        .child(el().w(6.0))
        .child(crumbs)
        .child(
            text(count)
                .key("count")
                .font(type_::BODY)
                .color(t.text_secondary)
                .ml(4.0),
        )
        .child(el().grow(1.0))
        .child(icon_button(
            "hidden",
            "Show hidden files",
            &EYE,
            true,
            s.listing.show_hidden(),
            t,
            |s, tx| s.toggle_hidden(tx),
        ))
}

fn icon_button(
    key: &str,
    label: &str,
    glyph: &'static Icon,
    enabled: bool,
    on: bool,
    t: Theme,
    action: fn(&mut State, &mut Tx),
) -> El {
    let b = row()
        .key(key)
        .size(28.0, 28.0)
        .center()
        .radius(radius::SM)
        .label(label)
        .fill(if on {
            t.control_off
        } else {
            Color::TRANSPARENT
        })
        .child(
            icon(glyph, 16.0)
                .color(if enabled { t.text } else { t.text_secondary })
                .dim(if enabled { 1.0 } else { 0.45 }),
        );
    if enabled {
        b.hover(t.control_track)
            .on_press(move |s: &mut State, tx: &mut Tx| action(s, tx))
    } else {
        b.disabled(true)
    }
}

fn crumbs_of(path: &Path) -> Vec<(PathBuf, String)> {
    let mut out = Vec::new();
    for component in path.components() {
        match component {
            Component::RootDir => out.push((PathBuf::from("/"), "Macintosh HD".to_string())),
            Component::Normal(part) => {
                let mut prefix = out.last().map(|(p, _)| p.clone()).unwrap_or_default();
                prefix.push(part);
                out.push((prefix, part.to_string_lossy().into_owned()));
            }
            _ => {}
        }
    }
    if out.is_empty() {
        out.push((PathBuf::from("/"), "Macintosh HD".to_string()));
    }
    out
}

fn message(err: &str, t: Theme) -> El {
    col()
        .key("message")
        .grow(1.0)
        .center()
        .child(text(err).font(type_::BODY).color(t.text_secondary))
}

fn list(s: &State, t: Theme, accent: Color, dark: bool) -> El {
    let rows = col()
        .key("rows")
        .w_full()
        .py(6.0)
        .growth(GrowthSpec::default())
        .virtual_rows(s.listing.len(), ROW_H, row_key, move |s: &State, i| {
            row_el(s, i, t, accent, dark)
        })
        .virtual_rows_version((s.listing.version(), s.history.current(), dark))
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
                    .w(KIND_W)
                    .truncate(),
            )
            .child(
                text(size_text)
                    .font(num_font)
                    .color(fg2)
                    .w(SIZE_W)
                    .align(Align::End)
                    .truncate(),
            )
            .child(
                text(format::date(e.modified, s.now_secs))
                    .font(num_font)
                    .color(fg2)
                    .w(DATE_W)
                    .align(Align::End)
                    .truncate(),
            ),
    )
}
