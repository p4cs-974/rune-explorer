//! Audio/video preview with Rune's `Player` and `El::video`.
//!
//! Nothing here touches AVFoundation until `Media::open` constructs a player; the element is
//! paused on open and only plays when its button is pressed.

use std::path::Path;

use rune::tok::{radius, type_};
use rune::{Icon, Player, PlayerState, SurfaceFit, col, el, icon, row, text};

static MUSIC_NOTE: Icon = Icon {
    name: "preview-music-note",
    view: 24.0,
    body: r#"<path d="M9 17V5l10-2v12" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"/><circle cx="6.5" cy="17" r="2.5" fill="currentColor"/><circle cx="16.5" cy="15" r="2.5" fill="currentColor"/>"#,
};

static PLAY: Icon = Icon {
    name: "preview-play",
    view: 16.0,
    body: r#"<path d="M5 3.2v9.6L13 8 5 3.2Z" fill="currentColor"/>"#,
};

static PAUSE: Icon = Icon {
    name: "preview-pause",
    view: 16.0,
    body: r#"<path d="M4.5 3.5h2.5v9H4.5zM9 3.5h2.5v9H9z" fill="currentColor"/>"#,
};

/// Audio/video playback with Rune's Player.
pub struct Media {
    player: Player,
    audio: bool,
}

impl Media {
    /// Starts loading `path` paused (audio or video, as `kind.rs` classified it); `wake` is the
    /// app's waker.
    pub fn open(path: &Path, audio: bool, wake: rune::Waker) -> Media {
        let player = if audio {
            Player::audio(rune::MediaSource::File(path.to_path_buf()))
        } else {
            Player::file(path.to_path_buf())
        };
        player.set_waker(wake);
        if !audio {
            player.preload();
        }
        Media { player, audio }
    }

    /// Whether it plays now, so the position text needs refreshing.
    pub fn is_playing(&self) -> bool {
        self.player.is_playing()
    }

    /// Whether AVFoundation could not open it (QuickLook takes over).
    pub fn failed(&self) -> bool {
        matches!(self.player.state(), PlayerState::Failed(_))
    }

    /// Video's displayed pixel dimensions once Rune's player has read them.
    pub fn dimensions(&self) -> Option<[u32; 2]> {
        // `rune::Player::natural_size` exposes the upright video size
        // (crates/rune-media-av/src/video/player.rs:366; re-exported at
        // crates/rune/src/lib.rs:853).
        self.player
            .natural_size()
            .filter(|&(w, h)| w > 0 && h > 0)
            .map(|(w, h)| [w, h])
    }

    /// Video frame (or an audio placeholder) plus a play/pause button and position text.
    pub fn el(&self, t: rune::tok::Theme) -> rune::El {
        let stage = if self.audio {
            col()
                .key("media-audio")
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .center()
                .gap(8.0)
                .child(icon(&MUSIC_NOTE, 48.0).color(t.text_secondary))
                .child(text("Audio").font(type_::LABEL).color(t.text_secondary))
        } else {
            el()
                .key("media-video")
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .video(&self.player, SurfaceFit::Fit)
        };

        let playing = self.player.is_playing();
        let position = match self.player.duration().filter(|d| d.is_finite() && *d > 0.0) {
            Some(duration) => format!(
                "{} / {}",
                clock(self.player.time()),
                clock(duration)
            ),
            None => format!("{} / --:--", clock(self.player.time())),
        };
        col()
            .key("media")
            .w_full()
            .h_full()
            .min_h(0.0)
            .gap(8.0)
            .child(stage)
            .child(
                row()
                    .key("media-controls")
                    .w_full()
                    .center_y()
                    .gap(8.0)
                    .child(
                        row()
                            .key("media-toggle")
                            .role("button")
                            .label(if playing { "Pause" } else { "Play" })
                            .size(28.0, 28.0)
                            .center()
                            .radius(radius::SM)
                            .fill(t.control_track)
                            .hover(t.control_off)
                            .on_press(|s: &mut crate::app::State| s.win.preview.toggle_media())
                            .child(
                                icon(if playing { &PAUSE } else { &PLAY }, 12.0).color(t.text),
                            ),
                    )
                    .child(
                        text(position)
                            .key("media-position")
                            .font(type_::LABEL)
                            .color(t.text_secondary),
                    ),
            )
    }

    pub fn toggle(&mut self) {
        if self.player.is_playing() {
            self.player.pause();
        } else {
            self.player.play();
        }
    }
}

/// Formats seconds as `m:ss` (`0:12`, `3:45`).
fn clock(seconds: f64) -> String {
    let total = if seconds.is_finite() && seconds > 0.0 {
        seconds as u64
    } else {
        0
    };
    format!("{}:{:02}", total / 60, total % 60)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn open_missing_file_does_not_panic() {
        let wake: rune::Waker = Arc::new(|| {});
        let video = Media::open(Path::new("/definitely/missing/preview.mp4"), false, wake.clone());
        assert_eq!(video.dimensions(), None);
        let _ = video.el(rune::tok::theme(true));
        let audio = Media::open(Path::new("/definitely/missing/preview.mp3"), true, wake);
        assert_eq!(audio.dimensions(), None);
        let _ = audio.el(rune::tok::theme(true));
    }
}
