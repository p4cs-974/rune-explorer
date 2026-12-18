//! Element tree: a drawn titlebar (navigation, path bar, count) over a rounded panel holding the
//! column header and the virtualised list, with the command palette on top while it is open.

mod list;

use rune::tok::{self, Theme, radius, type_};
use rune::{Color, Cx, El, Icon, Tx, col, el, icon, row, text};

use crate::app::{Overlay, State};
use crate::listing::LoadState;
use crate::{palette, path_bar};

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
    let root = col()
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
                    _ => list::view(s, t, accent, dark),
                }),
        );
    match &s.overlay {
        Overlay::Palette(p) => root.child(palette::view(p, s, t)),
        _ => root,
    }
}

/// `inset`: room for the macOS window buttons at the leading edge (0 in full screen).
fn titlebar(s: &State, t: Theme, inset: f32) -> El {
    let count = match s.listing.load_state() {
        LoadState::Loading => "Loading…".to_string(),
        _ => s.listing.len().to_string(),
    };
    let notice = s.notice.as_deref().map(|n| {
        text(n)
            .key("notice")
            .font(type_::BODY)
            .color(t.text_secondary)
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
        .child(path_bar::view(s, t))
        .child(
            text(count)
                .key("count")
                .font(type_::BODY)
                .color(t.text_secondary)
                .ml(4.0),
        )
        .child(el().grow(1.0))
        .children(notice)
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

fn message(err: &str, t: Theme) -> El {
    col()
        .key("message")
        .grow(1.0)
        .center()
        .child(text(err).font(type_::BODY).color(t.text_secondary))
}
