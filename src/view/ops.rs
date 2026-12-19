//! What file operations draw over the list: the operations strip along the bottom of the window,
//! the Name Clash prompt and the outright-delete confirmation.

use rune::tok::{Theme, radius, type_};
use rune::{Color, El, Key, KeyEvent, Tx, col, el, row, text};
use rune_kit_core::{Button, ButtonSkin, ButtonVariant, Checkbox, Kit, Progress};

use crate::app::{State, folder_title};
use crate::file_ops::ConfirmDelete;
use crate::format;
use crate::ops::queue::JobStatus;
use crate::ops::{Choice, Clash, JobId};

/// One line per operation that has run a while or waits for an answer; none, no strip.
pub fn strip(s: &State, t: Theme, dark: bool) -> Option<El> {
    let mut jobs = s.ops.shown_jobs().peekable();
    jobs.peek()?;
    let kit = Kit::neutral(dark);
    Some(
        col()
            .key("operations")
            .w_full()
            .px(8.0)
            .pb(8.0)
            .gap(4.0)
            .children(jobs.map(|job| strip_row(job, t, &kit))),
    )
}

fn strip_row(job: &JobStatus, t: Theme, kit: &Kit) -> El {
    let id = job.id;
    let p = &job.progress;
    let ratio = |done: u64, total: u64| (total > 0).then(|| (done as f32 / total as f32).min(1.0));
    let done = ratio(p.bytes_done, p.bytes_total).or_else(|| ratio(p.items_done, p.items_total));
    let detail = if job.clash.is_some() {
        "Waiting for your answer".to_string()
    } else if p.bytes_total > 0 {
        format!(
            "{} of {}",
            format::size(p.bytes_done.min(p.bytes_total)),
            format::size(p.bytes_total)
        )
    } else if p.items_total > 1 {
        format!("{} of {}", p.items_done.min(p.items_total), p.items_total)
    } else if p.bytes_done > 0 {
        format::size(p.bytes_done)
    } else {
        String::new()
    };
    row()
        .key(format!("operation-{}", id.0))
        .w_full()
        .h(36.0)
        .px(12.0)
        .gap(12.0)
        .center_y()
        .radius(radius::SM)
        .fill(t.card)
        .border(1.0, t.card_border)
        .child(
            text(job.title.clone())
                .font(type_::BODY)
                .color(t.text)
                .grow(1.0)
                .min_w(0.0)
                .truncate(),
        )
        // With no total yet the bar stays empty: a sweeping one would redraw at display rate.
        .child(
            el().w(160.0).child(
                Progress::new(Some(done.unwrap_or(0.0)))
                    .height(4.0)
                    .build(kit),
            ),
        )
        .child(
            text(detail)
                .font(type_::BODY.features("'tnum' 1"))
                .color(t.text_secondary)
                .w(150.0)
                .truncate(),
        )
        .child(
            Button::new("Stop")
                .on_press(move |s: &mut State, tx: &mut Tx| s.cancel_job(id, tx))
                .build(kit)
                .key(format!("stop-{}", id.0)),
        )
}

/// The dialog waiting for an answer, if any.
pub fn prompt(s: &State, t: Theme, dark: bool) -> Option<El> {
    if let Some(confirm) = &s.win.confirm {
        return Some(confirm_delete(confirm, t, dark));
    }
    s.clash()
        .map(|(id, clash)| name_clash(id, clash, s.win.apply_to_all, t, dark))
}

fn confirm_delete(confirm: &ConfirmDelete, t: Theme, dark: bool) -> El {
    let kit = Kit::neutral(dark);
    let title = match confirm.items.as_slice() {
        [one] => format!("Delete “{}” immediately?", folder_title(one)),
        many => format!("Delete {} items immediately?", many.len()),
    };
    let body = "This skips the Trash and can’t be undone.";
    let check = Checkbox::new(confirm.dont_ask_again)
        .label("Don’t ask again (Settings can change this)")
        .on_toggle(|s: &mut State| {
            if let Some(confirm) = &mut s.win.confirm {
                confirm.dont_ask_again = !confirm.dont_ask_again;
            }
        })
        .build(&kit)
        .key("dont-ask-again");
    let buttons = row()
        .w_full()
        .gap(8.0)
        .child(el().grow(1.0))
        .child(
            Button::new("Cancel")
                .on_press(|s: &mut State, tx: &mut Tx| s.answer_delete(false, tx))
                .build(&kit)
                .key("delete-cancel"),
        )
        .child(
            Button::new("Delete")
                // The kit's danger variant only reddens the label.
                .skin(
                    ButtonSkin::for_variant(&kit, ButtonVariant::Neutral)
                        .fill(Color::srgb(0xd92d20))
                        .ink(Color::WHITE),
                )
                .on_press(|s: &mut State, tx: &mut Tx| s.answer_delete(true, tx))
                .build(&kit)
                .key("delete-confirm")
                .default_button(),
        );
    let panel = dialog("confirm-delete", title, body.to_string(), t)
        .modal_tx(false, |s: &mut State, tx: &mut Tx| {
            s.answer_delete(false, tx)
        })
        .child(check)
        .child(buttons);
    over_window(panel)
}

fn name_clash(id: JobId, clash: &Clash, apply_to_all: bool, t: Theme, dark: bool) -> El {
    let kit = Kit::neutral(dark);
    let title = format!(
        "“{}” already has an item named “{}”",
        folder_title(&clash.into),
        clash.name
    );
    let body = if clash.can_merge() {
        "Keep both folders, replace the one there (it goes to the Trash), or merge their contents?"
    } else {
        "Keep both, or replace the one there? It goes to the Trash."
    };
    let toggle = |s: &mut State| s.win.apply_to_all = !s.win.apply_to_all;
    let check = Checkbox::new(apply_to_all)
        .label("Apply to all")
        .on_toggle(toggle)
        .build(&kit)
        .key("apply-to-all");
    let answer = |label: &str, key: &str, choice: Choice| {
        Button::new(label)
            .shortcut(key)
            .show_shortcut()
            .on_press(move |s: &mut State, tx: &mut Tx| s.answer_clash(choice, tx))
            .build(&kit)
            .key(format!("clash-{choice:?}"))
    };
    let buttons = row()
        .w_full()
        .gap(8.0)
        .child(
            Button::new("Stop")
                .on_press(move |s: &mut State, tx: &mut Tx| s.cancel_job(id, tx))
                .build(&kit)
                .key("clash-stop"),
        )
        .child(el().grow(1.0))
        .child(answer("Skip", "S", Choice::Skip))
        .children(
            clash
                .can_merge()
                .then(|| answer("Merge", "M", Choice::Merge)),
        )
        .child(answer("Replace", "R", Choice::Replace))
        .child(
            Button::new("Keep Both")
                .variant(ButtonVariant::Submit)
                .on_press(|s: &mut State, tx: &mut Tx| s.answer_clash(Choice::KeepBoth, tx))
                .build(&kit)
                .key("clash-KeepBoth")
                .default_button(),
        );
    let panel = dialog("name-clash", title, body.to_string(), t)
        .modal_tx(false, move |s: &mut State, tx: &mut Tx| {
            s.cancel_job(id, tx)
        })
        // One letter answers, as the buttons show; A toggles "Apply to all".
        .on_key(move |s: &mut State, k: &KeyEvent, tx: &mut Tx| {
            let Key::Text(typed) = &k.key else {
                return false;
            };
            if k.mods.cmd || k.mods.ctrl || tx.key_repeat() {
                return false;
            }
            match typed.to_lowercase().as_str() {
                "k" => s.answer_clash(Choice::KeepBoth, tx),
                "r" => s.answer_clash(Choice::Replace, tx),
                "s" => s.answer_clash(Choice::Skip, tx),
                "m" => s.answer_clash(Choice::Merge, tx),
                "a" => toggle(s),
                _ => return false,
            }
            true
        })
        .child(check)
        .child(buttons);
    over_window(panel)
}

/// A dialog's panel: its title and what it says, ready for controls.
fn dialog(key: &str, title: String, body: String, t: Theme) -> El {
    col()
        .key(key)
        .role("alertdialog")
        .label(title.clone())
        .w(460.0)
        .padding(20.0)
        .gap(14.0)
        .fill(t.card)
        .radius(radius::LG)
        .border(1.0, t.card_border)
        .shadow(8.0, 28.0, t.shadow)
        .child(text(title).font(type_::TITLE).color(t.text).wrap())
        .child(text(body).font(type_::BODY).color(t.text_secondary).wrap())
}

/// Centres `panel` over a scrim that covers the window.
fn over_window(panel: El) -> El {
    col()
        .key("dialog-scrim")
        .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        .fill(Color::BLACK.alpha(0.28))
        .center()
        .child(panel)
}
