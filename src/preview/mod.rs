//! The Preview Panel: shows the Focused Pane's selected item. Callers say only *what* is
//! selected (`follow`, from `app::poll`); this module decides how each type is loaded, on which
//! thread, and how it is drawn.

use std::path::{Path, PathBuf};

use rune::tok::{Theme, type_};
use rune::{El, Waker, col, text};

use crate::app::State;

#[derive(Default)]
pub struct Preview {
    target: Option<PathBuf>,
}

impl Preview {
    pub fn set_waker(&mut self, _wake: Waker) {}

    /// The item the panel should show now; `None` when nothing is selected or the panel is
    /// hidden. Cheap when unchanged.
    pub fn follow(&mut self, target: Option<&Path>) {
        if self.target.as_deref() != target {
            self.target = target.map(Path::to_path_buf);
        }
    }

    /// Takes finished background work; true when something visible changed.
    pub fn poll(&mut self) -> bool {
        false
    }
}

/// The panel body.
pub fn view(s: &State, t: Theme) -> El {
    let label = match &s.preview.target {
        Some(path) => path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default(),
        None => "No selection".to_string(),
    };
    col()
        .key("preview-body")
        .grow(1.0)
        .center()
        .child(text(label).font(type_::BODY).color(t.text_secondary))
}
