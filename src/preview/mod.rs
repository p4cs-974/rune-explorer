//! The Preview Panel: shows the Focused Pane's selected item. Callers say only *what* is
//! selected (`follow`, from `app::poll`); this module decides how each type is loaded, on which
//! thread, and how it is drawn.
//!
//! Performance rules: `follow` does no I/O — it bumps a generation counter, clears the panel and
//! asks `rune::Latest` (debounced) to run `load::run` off the UI thread. A burst of arrow keys
//! therefore starts no work; the last selection rests for the debounce and runs one job, and any
//! running job sees the bumped generation and bails. QuickLook and the media player open only
//! after that debounced job lands in `poll`, and image/PDF pixels decode off-thread through a
//! lazily created `ImageCache`.

mod dimensions;
mod kind;
mod load;
mod media;
mod quicklook;

use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use rune::tok::{Theme, type_};
use rune::{
    El, Image, ImageCache, Latest, ScrollSpec, SurfaceFit, TextStr, Waker, col, el, row, text,
};
use rune_kit_core::{CodeView, Kit, Markdown, MarkdownStyle};

use crate::app::State;
use crate::format;

use self::load::{Loaded, LoadedBody, Meta};

pub use self::media::Media;
pub use self::quicklook::QuickLook;

/// Wait this long after the last selection change before the background job starts, so holding
/// or tapping an arrow key through a folder starts only the item the user rests on.
const DEBOUNCE: Duration = Duration::from_millis(80);
/// Point size passed to `ImageCache::file_scaled` (the panel is 320 pt wide).
const IMAGE_SIZE_PT: f32 = 300.0;
/// Device pixel ratio for image decoding; matches the Retina default the panel is designed for.
const IMAGE_SCALE: f32 = 2.0;

/// `rune::Latest` with the panel's debounce baked in, so `Preview` can derive `Default` and stay
/// cheap (no thread, no I/O — `Latest::default()` only allocates its slot).
struct Loads(Latest<Loaded>);

impl Default for Loads {
    fn default() -> Self {
        Loads(Latest::default().debounce(DEBOUNCE))
    }
}

/// What the panel body is showing once the metadata block is drawn.
#[derive(Default)]
enum Body {
    /// No selection.
    #[default]
    NoTarget,
    /// Target changed, debounced job still in flight: metadata placeholder, no spinner.
    Loading,
    /// Loaded, nothing below the metadata (folder).
    Empty,
    Text {
        text: TextStr,
        lang: Option<String>,
        truncated: bool,
    },
    Markdown {
        text: String,
        truncated: bool,
    },
    /// Image or rasterized PDF page; `state` tracks the off-thread decode transition.
    Pixels {
        image: Image,
        state: PixelsState,
    },
    /// QuickLook's native view owns the content.
    QuickLook,
    /// Rune's audio/video player.
    Media(Media),
    /// Stat/read failure with a short message.
    Failed(String),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PixelsState {
    Pending,
    Ready,
}

#[derive(Default)]
pub struct Preview {
    target: Option<PathBuf>,
    waker: Option<Waker>,
    /// Bumped on every target change; background jobs compare against it and bail when stale.
    generation: Arc<AtomicU64>,
    loads: Loads,
    meta: Option<Meta>,
    body: Body,
    /// Created on the first image or PDF preview, never in `Default`.
    image_cache: Option<ImageCache>,
    /// Created on first use, never in `Default`.
    quicklook: Option<QuickLook>,
    /// "Today" for the dates in the metadata block, taken when a load lands rather than on
    /// every view build (it reads the local time zone).
    today: Option<format::Today>,
}

impl Preview {
    pub fn set_waker(&mut self, wake: Waker) {
        self.loads.0.set_waker(wake.clone());
        self.waker = Some(wake);
    }

    /// The item the panel should show now; `None` when nothing is selected or the panel is
    /// hidden. Cheap when unchanged.
    pub fn follow(&mut self, target: Option<&Path>) {
        if self.target.as_deref() == target {
            return;
        }
        self.target = target.map(Path::to_path_buf);
        let generation = self.generation.fetch_add(1, Ordering::Relaxed) + 1;
        self.meta = None;
        // Drop the native QuickLook view at once: QLPreviewView renders asynchronously and keeps
        // drawing its last item until cleared, so leaving it up would show the old preview under
        // the new item's metadata. No-op (no framework load) until QuickLook has been used.
        if let Some(quicklook) = self.quicklook.as_mut() {
            quicklook.clear();
        }
        self.body = if self.target.is_some() {
            Body::Loading
        } else {
            Body::NoTarget
        };
        let Some(path) = self.target.clone() else {
            self.loads.0.cancel();
            return;
        };
        let counter = Arc::clone(&self.generation);
        let job = (path, generation, counter);
        self.loads.0.request_opt(job, load::run);
    }

    /// Takes finished background work; true when something visible changed.
    pub fn poll(&mut self) -> bool {
        let mut changed = false;
        // Latest hands over only the newest request's answer (rune-core/src/latest.rs:16-20).
        if let Some(loaded) = self.loads.0.take() {
            self.apply(loaded);
            changed = true;
        }
        let mut media_dimensions = None;
        if let Body::Media(media) = &self.body {
            if media.failed() {
                if let Some(path) = self.target.clone() {
                    self.show_quicklook(&path);
                    changed = true;
                }
            } else if self.meta.as_ref().is_some_and(|m| m.dimensions.is_none()) {
                media_dimensions = media.dimensions();
            }
        }
        if let Some(dimensions) = media_dimensions
            && let Some(meta) = &mut self.meta
            && meta.dimensions.is_none()
        {
            meta.dimensions = Some(dimensions);
            changed = true;
        }
        // A pending image/PDF decode finishes off-thread and wakes us through the ImageCache
        // waker (or a frame in headless tests). Transition once; fall back to QuickLook on error.
        let mut failed = None;
        if let Body::Pixels { image, state } = &mut self.body
            && *state == PixelsState::Pending
        {
            if image.error().is_some() {
                *state = PixelsState::Ready;
                failed = self.target.clone();
            } else if image.is_ready() {
                *state = PixelsState::Ready;
                changed = true;
            }
        }
        if let Some(path) = failed {
            self.show_quicklook(&path);
            changed = true;
        }
        changed
    }

    /// Whether a media item is playing, so its position text needs a refresh now and then.
    pub fn is_playing(&self) -> bool {
        matches!(&self.body, Body::Media(media) if media.is_playing())
    }

    /// The media item's play/pause button.
    pub fn toggle_media(&mut self) {
        if let Body::Media(media) = &mut self.body {
            media.toggle();
        }
    }

    fn apply(&mut self, loaded: Loaded) {
        let Loaded { meta, body } = loaded;
        self.meta = Some(meta);
        self.today = Some(format::Today::now());
        match body {
            LoadedBody::Empty => self.body = Body::Empty,
            LoadedBody::Text { text, truncated } => {
                let path = self.target.as_deref();
                let lang = path.and_then(kind::language);
                let text = TextStr::from_shared(Rc::<str>::from(text));
                self.body = Body::Text {
                    text,
                    lang,
                    truncated,
                };
            }
            LoadedBody::Markdown { text, truncated } => {
                self.body = Body::Markdown { text, truncated };
            }
            LoadedBody::Pdf(page) => {
                let image = self.image_cache().rgba(page.width, page.height, page.rgba);
                self.body = Body::Pixels {
                    image,
                    state: PixelsState::Pending,
                };
            }
            LoadedBody::Image => {
                let Some(path) = self.target.clone() else {
                    self.body = Body::NoTarget;
                    return;
                };
                let image = self
                    .image_cache()
                    .file_scaled(&path, IMAGE_SIZE_PT, IMAGE_SCALE);
                self.body = Body::Pixels {
                    image,
                    state: PixelsState::Pending,
                };
            }
            LoadedBody::Media { audio } => {
                if let Some(path) = self.target.clone() {
                    self.body = Body::Media(Media::open(&path, audio, self.waker()));
                }
            }
            LoadedBody::Native => {
                if let Some(path) = self.target.clone() {
                    self.show_quicklook(&path);
                }
            }
            LoadedBody::Failed(msg) => self.body = Body::Failed(msg),
        }
    }

    fn show_quicklook(&mut self, path: &Path) {
        let quicklook = self.quicklook.get_or_insert_with(QuickLook::new);
        quicklook.show(path);
        self.body = Body::QuickLook;
    }

    fn image_cache(&mut self) -> &ImageCache {
        let wake = self.waker();
        self.image_cache
            .get_or_insert_with(|| ImageCache::new(wake))
    }

    fn waker(&self) -> Waker {
        self.waker.clone().unwrap_or_else(|| {
            let noop: Waker = Arc::new(|| {});
            noop
        })
    }

    #[cfg(test)]
    fn generation(&self) -> u64 {
        self.generation.load(Ordering::Relaxed)
    }

    #[cfg(test)]
    fn loaded_text(&self) -> Option<&str> {
        match &self.body {
            Body::Text { text, .. } => Some(text.as_str()),
            Body::Markdown { text, .. } => Some(text.as_str()),
            _ => None,
        }
    }
}

/// The panel body.
pub fn view(s: &State, t: Theme) -> El {
    let preview = &s.win.preview;
    let Some(target) = preview.target.as_deref() else {
        return col()
            .key("preview-body")
            .grow(1.0)
            .w_full()
            .center()
            .child(text("No selection").font(type_::BODY).color(t.text_secondary));
    };
    let dark = is_dark(&t);
    col()
        .key("preview-body")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .child(meta_block(target, preview.meta.as_ref().zip(preview.today.as_ref()), t))
        .child(
            col()
                .key("preview-content")
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .child(content(preview, t, dark)),
        )
}

fn is_dark(t: &Theme) -> bool {
    t.bg.luminance() < 0.5
}

fn display_name(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| path.to_string_lossy().into_owned())
}

fn meta_block(target: &Path, loaded: Option<(&Meta, &format::Today)>, t: Theme) -> El {
    let dash = "—".to_string();
    let meta = loaded.map(|(meta, _)| meta);
    let kind = meta
        .map(|m| m.kind_text.to_string())
        .unwrap_or_else(|| dash.clone());
    let size = meta
        .map(|m| format::size(m.size))
        .unwrap_or_else(|| dash.clone());
    let created = loaded
        .map(|(m, today)| format::date(m.created, today))
        .unwrap_or_else(|| dash.clone());
    let modified = loaded
        .map(|(m, today)| format::date(m.modified, today))
        .unwrap_or_else(|| dash.clone());
    let mut block = col()
        .key("preview-meta")
        .w_full()
        .px(14.0)
        .py(12.0)
        .gap(3.0)
        .border_sides([0.0, 0.0, 1.0, 0.0], t.separator)
        .child(
            text(display_name(target))
                .key("preview-name")
                .font(type_::TITLE)
                .color(t.text)
                .truncate(),
        )
        .child(meta_row("Kind", kind, t))
        .child(meta_row("Size", size, t))
        .child(meta_row("Created", created, t))
        .child(meta_row("Modified", modified, t));
    if let Some([width, height]) = meta.and_then(|m| m.dimensions) {
        block = block.child(meta_row("Dimensions", format!("{width} × {height}"), t));
    }
    block
}

fn meta_row(label: &'static str, value: String, t: Theme) -> El {
    row()
        .w_full()
        .gap(8.0)
        .center_y()
        .child(
            text(label)
                .font(type_::LABEL)
                .color(t.text_secondary)
                .w(66.0),
        )
        .child(
            text(value)
                .font(type_::BODY)
                .color(t.text)
                .grow(1.0)
                .min_w(0.0)
                .truncate(),
        )
}

fn content(preview: &Preview, t: Theme, dark: bool) -> El {
    match &preview.body {
        Body::NoTarget | Body::Loading | Body::Empty => el(),
        Body::Text {
            text,
            lang,
            truncated,
        } => {
            let kit = Kit::neutral(dark);
            let code = CodeView::shared(text.clone())
                .language_opt(lang.clone())
                .line_numbers(true)
                .internal_scroll(false)
                .plain()
                .build(&kit);
            let mut view = col()
                .key("preview-text")
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .child(
                    col()
                        .key("preview-text-scroll")
                        .w_full()
                        .grow(1.0)
                        .min_h(0.0)
                        .scroll_xy()
                        .child(code),
                );
            if *truncated {
                view = view.child(truncated_note(t));
            }
            view
        }
        Body::Markdown { text, truncated } => {
            let style = MarkdownStyle::neutral(dark);
            let doc = Markdown::new(text.clone()).windowed(true).render(&style);
            let mut view = col()
                .key("preview-markdown")
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .child(
                    col()
                        .key("preview-markdown-scroll")
                        .w_full()
                        .grow(1.0)
                        .min_h(0.0)
                        .scroll(ScrollSpec { stick_bottom: false })
                        .child(col().w_full().px(14.0).py(4.0).child(doc)),
                );
            if *truncated {
                view = view.child(truncated_note(t));
            }
            view
        }
        Body::Pixels { image, .. } => col()
            .key("preview-image")
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .px(12.0)
            .py(8.0)
            .center()
            .child(
                el().key("preview-pixels").w_full().h(220.0).pixels_fit(
                    image.pixels(),
                    SurfaceFit::Fit,
                ),
            ),
        Body::QuickLook => preview
            .quicklook
            .as_ref()
            .map(QuickLook::el)
            .unwrap_or_else(el),
        Body::Media(media) => media.el(t),
        Body::Failed(msg) => col()
            .key("preview-error")
            .w_full()
            .grow(1.0)
            .px(14.0)
            .py(12.0)
            .child(
                text(msg.clone())
                    .font(type_::BODY)
                    .color(t.text_secondary)
                    .wrap(),
            ),
    }
}

fn truncated_note(t: Theme) -> El {
    text("Showing the first 128 KB")
        .key("preview-truncated")
        .font(type_::LABEL)
        .color(t.text_secondary)
        .px(14.0)
        .py(6.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::State;
    use rune::Tx;
    use std::fs;
    use std::thread;
    use std::time::{Instant, SystemTime, UNIX_EPOCH};

    fn temp_dir(label: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "rune_explorer_preview_panel_{label}_{}_{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn fixture_dir(name: &str) -> PathBuf {
        let dir = PathBuf::from(format!("/tmp/rex-v03-preview-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn selection_change_clears_quicklook_until_next_item_lands() {
        let dir = fixture_dir("quicklook-transition");
        let heic = dir.join("photo.heic");
        let docx = dir.join("report.docx");
        fs::write(&heic, b"heic").unwrap();
        fs::write(&docx, b"docx").unwrap();

        let mut preview = Preview::default();
        preview.show_quicklook(&heic);
        assert!(matches!(preview.body, Body::QuickLook));
        assert_eq!(
            preview.quicklook.as_ref().unwrap().shown_path(),
            Some(heic.as_path())
        );

        // Changing selection drops the QuickLook target before the debounced load lands, so
        // the old preview cannot sit under the new item's metadata.
        preview.follow(Some(&docx));
        assert!(matches!(preview.body, Body::Loading));
        assert_eq!(preview.quicklook.as_ref().unwrap().shown_path(), None);

        // The new item reaches QuickLook only when its load is applied.
        preview.apply(Loaded {
            meta: Meta {
                kind_text: "Word Document",
                size: 4,
                created: 0,
                modified: 0,
                dimensions: None,
            },
            body: LoadedBody::Native,
        });
        assert!(matches!(preview.body, Body::QuickLook));
        assert_eq!(
            preview.quicklook.as_ref().unwrap().shown_path(),
            Some(docx.as_path())
        );

        preview.follow(None);
        assert!(matches!(preview.body, Body::NoTarget));
        assert_eq!(preview.quicklook.as_ref().unwrap().shown_path(), None);
        fs::remove_dir_all(&dir).unwrap();
    }

    /// A 4x3 RGB PNG.
    const TINY_PNG: &[u8] = &[
        137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 4, 0, 0, 0, 3,
        8, 2, 0, 0, 0, 59, 150, 57, 145, 0, 0, 0, 16, 73, 68, 65, 84, 120, 156, 99, 248, 207,
        192, 0, 71, 12, 56, 57, 0, 245, 49, 11, 245, 53, 123, 251, 130, 0, 0, 0, 0, 73, 69, 78,
        68, 174, 66, 96, 130,
    ];

    #[test]
    fn dimensions_row_shows_only_when_dimensions_are_known() {
        let dir = fixture_dir("dimensions-row");
        fs::write(dir.join("notes.txt"), b"plain text body\n").unwrap();
        fs::write(dir.join("tiny.png"), TINY_PNG).unwrap();
        let mut rt = crate::app::test_runtime(dir.clone());
        rt.update(|s: &mut State, _: &mut Tx| {
            s.win.preview_shown = true;
            s.select("notes.txt");
        });
        rt.frame(1.0 / 60.0);
        wait_for(&mut rt, "txt body", |rt| {
            elements_contain(rt, "plain text body")
        });
        assert!(!elements_contain(&rt, "Dimensions"));

        rt.update(|s: &mut State, _: &mut Tx| {
            s.select("tiny.png");
        });
        rt.frame(1.0 / 60.0);
        wait_for(&mut rt, "image dimensions row", |rt| {
            elements_contain(rt, "4 × 3")
        });
        assert!(elements_contain(&rt, "Dimensions"));
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn follow_same_path_twice_keeps_generation() {
        let dir = temp_dir("same");
        let path = dir.join("a.txt");
        fs::write(&path, b"alpha").unwrap();
        let mut preview = Preview::default();
        preview.follow(Some(&path));
        let generation = preview.generation();
        preview.follow(Some(&path));
        assert_eq!(preview.generation(), generation);
        preview.follow(None);
        assert_eq!(preview.generation(), generation + 1);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn follow_a_then_b_quickly_lands_only_b() {
        let dir = temp_dir("race");
        let a = dir.join("a.txt");
        let b = dir.join("b.txt");
        fs::write(&a, b"alpha").unwrap();
        fs::write(&b, b"beta").unwrap();
        let mut preview = Preview::default();
        preview.follow(Some(&a));
        preview.follow(Some(&b));
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            assert!(Instant::now() < deadline, "preview load never landed");
            if preview.poll() {
                break;
            }
            thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(preview.loaded_text(), Some("beta"));
        // Late answers from the superseded job never land either.
        thread::sleep(Duration::from_millis(120));
        assert!(!preview.poll());
        assert_eq!(preview.loaded_text(), Some("beta"));
        fs::remove_dir_all(&dir).unwrap();
    }

    fn elements_contain(rt: &rune::Runtime<State>, needle: &str) -> bool {
        rt.elements()
            .iter()
            .any(|e| e.text.as_deref().is_some_and(|t| t.contains(needle)))
    }

    fn wait_for(rt: &mut rune::Runtime<State>, what: &str, mut ready: impl FnMut(&rune::Runtime<State>) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if ready(rt) {
                return;
            }
            assert!(Instant::now() < deadline, "preview never showed {what}");
            thread::sleep(Duration::from_millis(5));
            rt.frame(1.0 / 60.0);
        }
    }

    #[test]
    fn panel_shows_text_first_line_and_rendered_markdown_heading() {
        let dir = temp_dir("runtime");
        fs::write(dir.join("notes.txt"), b"first line of notes\nsecond line\n").unwrap();
        fs::write(
            dir.join("guide.md"),
            b"# Preview Heading\n\nSome body text.\n",
        )
        .unwrap();
        let mut rt = crate::app::test_runtime(dir.clone());
        rt.update(|s: &mut State, _: &mut Tx| {
            s.win.preview_shown = true;
            s.select("notes.txt");
        });
        rt.frame(1.0 / 60.0);
        wait_for(&mut rt, "txt first line", |rt| {
            elements_contain(rt, "first line of notes")
        });
        assert!(rt.find("preview").is_some());

        rt.update(|s: &mut State, _: &mut Tx| {
            s.select("guide.md");
        });
        rt.frame(1.0 / 60.0);
        wait_for(&mut rt, "markdown heading", |rt| {
            let els = rt.elements();
            let heading = els.iter().any(|e| e.role == "heading");
            let text_shown = els
                .iter()
                .any(|e| e.text.as_deref().is_some_and(|t| t.contains("Preview Heading")));
            heading && text_shown
        });
        fs::remove_dir_all(&dir).unwrap();
    }
}
