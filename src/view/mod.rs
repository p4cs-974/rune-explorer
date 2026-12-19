//! Element tree: a drawn titlebar (navigation, path bar, count), a tab bar while there is more
//! than one Tab, then the active Tab's Pane panels (two when split) and the Preview Panel, with
//! the command palette on top while it is open.

mod list;
mod ops;

use rune::tok::{self, Theme, radius, type_};
use rune::{Color, Cx, El, Icon, Tx, col, el, icon, row, text};

use crate::app::State;
use crate::windows::Overlay;
use crate::pane::Pane;
use crate::listing::LoadState;
use crate::{palette, path_bar, search_bar, settings_page};

/// Height of the titlebar band the app draws; `app::spec` reserves it and centres the window
/// buttons in it.
pub const TITLEBAR_H: f32 = 44.0;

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
    let tab = s.win.tabs.active();
    let split = tab.is_split();
    let mut body = row()
        .key("body")
        .grow(1.0)
        .min_h(0.0)
        .w_full()
        .px(8.0)
        .pb(8.0)
        .gap(8.0);
    for (_, pane) in tab.panes() {
        let focused = split && pane.id == s.pane().id;
        body = body.child(pane_panel(s, pane, focused, t, accent, dark));
    }
    if s.win.preview_drawn() {
        body = body.child(
            col()
                .key("preview")
                .w(PREVIEW_W)
                .h_full()
                .radius(radius::LG)
                .fill(t.card)
                .border(1.0, t.card_border)
                .clip_rounded(radius::LG)
                .child(crate::preview::view(s, t)),
        );
    }
    let mut root = col()
        .w_full()
        .h_full()
        .fill(t.bg)
        .child(titlebar(s, t, cx.titlebar_inset()));
    if s.win.tabs.len() > 1 {
        root = root.child(tab_bar(s, t));
    }
    root = root.child(body).children(ops::strip(s, t, dark));
    match &s.win.overlay {
        Overlay::Batch(batch) => root.child(crate::batch::view(batch, t)),
        Overlay::QuickLook(view) => root.child(quick_look(s, view, t)),
        Overlay::Palette(p) => root.child(palette::view(p, s, t, accent)),
        Overlay::Settings { .. } => {
            cx.web_focus();
            root.child(settings_page::view(s, t, dark))
        }
        _ => root.children(ops::prompt(s, t, dark)),
    }
}

/// The selected item over the whole list, for as long as it takes to look.
fn quick_look(s: &State, view: &crate::preview::QuickLook, t: Theme) -> El {
    let name = s.pane().listing.selected().unwrap_or_default();
    col()
        .key("quick-look")
        .role("dialog")
        .label("Quick Look")
        .pin(Some(12.0), Some(TITLEBAR_H), Some(12.0), Some(12.0))
        .fill(t.card)
        .radius(radius::LG)
        .px(12.0)
        .py(12.0)
        .gap(8.0)
        .modal_tx(false, |s: &mut State, tx: &mut Tx| s.close_overlay(tx))
        .child(text(format!("{name}    ·    ↑ ↓ to browse    ·    Esc to close")).color(t.text))
        .child(col().grow(1.0).min_h(0.0).w_full().child(view.el()))
}

/// Width of the Preview Panel in points.
const PREVIEW_W: f32 = 320.0;

/// One Pane's rounded panel. In a Split the Focused Pane's border takes the accent colour; a
/// press in a Pane focuses it.
fn pane_panel(s: &State, pane: &Pane, focused: bool, t: Theme, accent: Color, dark: bool) -> El {
    let id = pane.id;
    let dropping = s.win.drop_over == Some((id, None));
    let lit = focused || dropping;
    col()
        .key(pane.panel_key())
        .grow(1.0)
        .min_w(0.0)
        .min_h(0.0)
        .h_full()
        .radius(radius::LG)
        .fill(t.card)
        .border(if lit { 2.0 } else { 1.0 }, if lit { accent } else { t.card_border })
        .clip_rounded(radius::LG)
        // Rows and headers have their own presses (a row press focuses through `select_in`);
        // this one catches the rest of the panel.
        .on_press(move |s: &mut State, tx: &mut Tx| s.focus_pane(id, tx))
        .on_drop_files(move |s: &mut State, files, _| s.drop_files(id, None, files))
        .on_drop_hover(move |s: &mut State, over, _| s.hover_drop(id, None, over))
        .children(
            pane.search
                .as_ref()
                .map(|search| search_bar::view(s, pane, search, t, dark)),
        )
        .child(match pane.listing.load_state() {
            LoadState::Failed(err) => message(err, t),
            _ => list::view(s, pane, t, accent, dark),
        })
}

/// One label per Tab, Finder-style, shown while there is more than one; a click selects it, the
/// × closes it.
fn tab_bar(s: &State, t: Theme) -> El {
    let mut bar = row()
        .key("tabs")
        .w_full()
        .h(TAB_H)
        .px(8.0)
        .pb(6.0)
        .gap(4.0);
    for (i, tab) in s.win.tabs.iter().enumerate() {
        let active = i == s.win.tabs.active_index();
        let title = crate::app::folder_title(tab.focused().location());
        bar = bar.child(
            row()
                .key(format!("tab-{i}"))
                .grow(1.0)
                .min_w(0.0)
                .h_full()
                .px(10.0)
                .center()
                .radius(radius::SM)
                .fill(if active { t.card } else { Color::TRANSPARENT })
                .hover(if active { t.card } else { t.hover })
                .label(title.clone())
                .on_press(move |s: &mut State, tx: &mut Tx| s.select_tab(i, tx))
                .child(
                    text(title)
                        .font(if active { type_::TITLE } else { type_::BODY })
                        .color(if active { t.text } else { t.text_secondary })
                        .truncate(),
                ),
        );
    }
    bar
}

/// Height of the tab bar shown under the titlebar while a window has more than one Tab.
const TAB_H: f32 = 34.0;

/// `inset`: room for the macOS window buttons at the leading edge (0 in full screen).
fn titlebar(s: &State, t: Theme, inset: f32) -> El {
    let pane = s.pane();
    let count = match pane.listing.load_state() {
        // The search bar counts results, and says more.
        _ if pane.results_shown() => String::new(),
        LoadState::Loading => "Loading…".to_string(),
        _ => match pane.listing.selection_len() {
            0 | 1 => pane.listing.len().to_string(),
            some => format!("{some} of {}", pane.listing.len()),
        },
    };
    let notice = s.win.notice.as_deref().map(|n| {
        text(n)
            .key("notice")
            .font(type_::BODY)
            .color(t.text_secondary)
            .ml(8.0)
            .shrink()
            .help(n)
            .truncate()
    });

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
            pane.history.can_back(),
            false,
            t,
            |s, tx| s.back(tx),
        ))
        .child(icon_button(
            "forward",
            "Forward",
            &FORWARD,
            pane.history.can_forward(),
            false,
            t,
            |s, tx| s.forward(tx),
        ))
        .child(el().w(6.0))
        .child(path_bar::view(s, t))
        .child(
            text(count)
                .key("count")
                .font(type_::BODY)
                .color(t.text_secondary)
                .ml(4.0),
        )
        .children(notice)
        .child(icon_button(
            "hidden",
            "Show hidden files",
            &EYE,
            true,
            s.prefs.show_hidden,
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

fn message(err: &str, t: Theme) -> El {
    col()
        .key("message")
        .grow(1.0)
        .center()
        .child(text(err).font(type_::BODY).color(t.text_secondary))
}
