//! The background job behind one Preview Panel target. It runs off the UI thread (via
//! `rune::Latest`) and touches the disk at most once per step: one `stat`, then at most one
//! bounded read (text or PDF bytes) or one header probe for image pixel dimensions. It checks
//! the generation counter between steps and returns `None` as soon as a newer target has
//! superseded it.

use std::fs::File;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::UNIX_EPOCH;

use rune::{PageImage, PdfPreview};

use super::dimensions;
use super::kind::{self, Kind};

/// Most bytes read for a text or Markdown preview.
pub const MAX_TEXT_BYTES: usize = 128 * 1024;
/// A NUL byte in this many leading bytes marks the file as binary (handled by QuickLook).
pub const NUL_SCAN_BYTES: usize = 8 * 1024;
/// Longer edge in pixels of a rasterized PDF page: ~300x400 pt at 2x.
pub const PDF_PAGE_EDGE_PX: u32 = 800;

/// File facts shown above the preview body.
#[derive(Debug)]
pub struct Meta {
    /// File-type text from `crate::file_types` (e.g. "Plain Text", "PNG Image", "Folder").
    pub kind_text: &'static str,
    pub size: u64,
    /// Unix seconds; 0 when unknown.
    pub created: i64,
    /// Unix seconds; 0 when unknown.
    pub modified: i64,
    /// Displayed pixel dimensions read from the header, when known.
    pub dimensions: Option<[u32; 2]>,
}

/// What the job loaded beyond the metadata.
pub enum LoadedBody {
    /// Folder: metadata only.
    Empty,
    Text { text: String, truncated: bool },
    Markdown { text: String, truncated: bool },
    /// Page 1 rasterized and ready for `ImageCache::rgba`.
    Pdf(PageImage),
    /// Image: the job only statted and probed it; `poll` starts the decode.
    Image,
    /// Kind::Other, binary text, or a failed PDF decode: `poll` hands it to QuickLook.
    Native,
    /// Audio or video: `poll` opens Rune's player.
    Media { audio: bool },
    Failed(String),
}

pub struct Loaded {
    pub meta: Meta,
    pub body: LoadedBody,
}

/// The debounced job input: the path, the generation it was requested for, and the shared
/// counter it checks to bail out early.
pub type Job = (PathBuf, u64, std::sync::Arc<AtomicU64>);

fn stale(generation: u64, counter: &AtomicU64) -> bool {
    counter.load(Ordering::Relaxed) != generation
}

fn unix_secs(t: io::Result<std::time::SystemTime>) -> i64 {
    t.ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn kind_text(path: &Path, folder: bool) -> &'static str {
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
    let entry = if folder {
        crate::fs_reader::Kind::Dir
    } else {
        crate::fs_reader::Kind::File
    };
    crate::file_types::classify(name, entry).kind
}

pub fn run(job: Job) -> Option<Loaded> {
    let (path, generation, counter) = job;
    load(&path, generation, &counter)
}

/// The pure job body: returns `None` if the target was superseded at any checkpoint.
pub fn load(path: &Path, generation: u64, counter: &AtomicU64) -> Option<Loaded> {
    if stale(generation, counter) {
        return None;
    }
    let md = match std::fs::metadata(path) {
        Ok(md) => md,
        Err(err) => {
            let meta = Meta {
                kind_text: kind_text(path, false),
                size: 0,
                created: 0,
                modified: 0,
                dimensions: None,
            };
            return Some(Loaded {
                meta,
                body: LoadedBody::Failed(format!("Can't read this item: {err}")),
            });
        }
    };
    if stale(generation, counter) {
        return None;
    }
    let folder = md.is_dir();
    let kind = kind::classify(path, folder);
    let mut meta = Meta {
        kind_text: kind_text(path, folder),
        size: md.len(),
        created: unix_secs(md.created()),
        modified: unix_secs(md.modified()),
        dimensions: None,
    };
    if kind == Kind::Image || (kind == Kind::Other && super::kind::is_image(path)) {
        meta.dimensions = dimensions::probe(path);
        if stale(generation, counter) {
            return None;
        }
    }

    let body = match kind {
        Kind::Folder => LoadedBody::Empty,
        Kind::Image => LoadedBody::Image,
        Kind::Text | Kind::Markdown => {
            if stale(generation, counter) {
                return None;
            }
            match read_head(path, MAX_TEXT_BYTES) {
                Ok(bytes) => {
                    if stale(generation, counter) {
                        return None;
                    }
                    if is_binary(&bytes) {
                        LoadedBody::Native
                    } else {
                        let truncated = meta.size > bytes.len() as u64;
                        let text = String::from_utf8_lossy(&bytes).into_owned();
                        if kind == Kind::Text {
                            LoadedBody::Text { text, truncated }
                        } else {
                            LoadedBody::Markdown { text, truncated }
                        }
                    }
                }
                Err(_) => LoadedBody::Native,
            }
        }
        Kind::Pdf => {
            if meta.size > PdfPreview::MAX_INPUT_BYTES as u64 {
                LoadedBody::Native
            } else {
                match read_head(path, PdfPreview::MAX_INPUT_BYTES) {
                    Ok(bytes) => {
                        if stale(generation, counter) {
                            return None;
                        }
                        match PdfPreview::open(bytes.into()) {
                            Ok(doc) => {
                                if stale(generation, counter) {
                                    return None;
                                }
                                match doc.rasterize(0, PDF_PAGE_EDGE_PX) {
                                    Ok(page) => LoadedBody::Pdf(page),
                                    Err(_) => LoadedBody::Native,
                                }
                            }
                            Err(_) => LoadedBody::Native,
                        }
                    }
                    Err(_) => LoadedBody::Native,
                }
            }
        }
        Kind::Audio => LoadedBody::Media { audio: true },
        Kind::Video => LoadedBody::Media { audio: false },
        Kind::Other => LoadedBody::Native,
    };
    if stale(generation, counter) {
        return None;
    }
    Some(Loaded {
        meta,
        body,
    })
}

/// The first `limit` bytes of the file (all of it when shorter).
fn read_head(path: &Path, limit: usize) -> io::Result<Vec<u8>> {
    let mut head = Vec::new();
    File::open(path)?.take(limit as u64).read_to_end(&mut head)?;
    Ok(head)
}

fn is_binary(bytes: &[u8]) -> bool {
    bytes[..bytes.len().min(NUL_SCAN_BYTES)].contains(&0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::sync::Arc;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_dir(label: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "rune_explorer_preview_{label}_{}_{nanos}",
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

    /// A 4x3 RGB PNG.
    const TINY_PNG: &[u8] = &[
        137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 4, 0, 0, 0, 3,
        8, 2, 0, 0, 0, 59, 150, 57, 145, 0, 0, 0, 16, 73, 68, 65, 84, 120, 156, 99, 248, 207,
        192, 0, 71, 12, 56, 57, 0, 245, 49, 11, 245, 53, 123, 251, 130, 0, 0, 0, 0, 73, 69, 78,
        68, 174, 66, 96, 130,
    ];

    fn convert(png: &Path, dir: &Path, format: &str, ext: &str) -> PathBuf {
        let out = dir.join(format!("tiny.{ext}"));
        let status = std::process::Command::new("/usr/bin/sips")
            .args(["-s", "format", format])
            .arg(png)
            .arg("--out")
            .arg(&out)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .expect("run sips");
        assert!(status.success(), "sips could not convert to {format}");
        out
    }

    /// Inserts an EXIF APP1 segment with the given Orientation tag after JPEG SOI.
    fn with_exif_orientation(jpeg: &[u8], orientation: u16) -> Vec<u8> {
        let mut out = Vec::with_capacity(jpeg.len() + 34);
        out.extend_from_slice(&jpeg[..2]);
        out.extend_from_slice(&[0xff, 0xe1]);
        out.extend_from_slice(&34u16.to_be_bytes());
        out.extend_from_slice(b"Exif\0\0");
        out.extend_from_slice(b"II*\0");
        out.extend_from_slice(&8u32.to_le_bytes());
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&0x0112u16.to_le_bytes());
        out.extend_from_slice(&3u16.to_le_bytes());
        out.extend_from_slice(&1u32.to_le_bytes());
        out.extend_from_slice(&orientation.to_le_bytes());
        out.extend_from_slice(&[0, 0]);
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&jpeg[2..]);
        out
    }

    fn load_at(path: &Path) -> Loaded {
        let counter = Arc::new(AtomicU64::new(0));
        load(path, 0, &counter).expect("not stale")
    }

    #[test]
    fn text_load_caps_at_128_kib() {
        let dir = temp_dir("cap");
        let path = dir.join("big.txt");
        let mut data = vec![b'a'; MAX_TEXT_BYTES];
        data.extend_from_slice(b"TAIL-BEYOND-CAP");
        fs::write(&path, &data).unwrap();
        let loaded = load_at(&path);
        match loaded.body {
            LoadedBody::Text { text, truncated } => {
                assert_eq!(text.len(), MAX_TEXT_BYTES);
                assert!(truncated);
                assert!(!text.contains("TAIL-BEYOND-CAP"));
            }
            _ => panic!("expected text body"),
        }
        assert_eq!(loaded.meta.size, data.len() as u64);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn text_load_detects_binary_in_first_8_kib() {
        let dir = temp_dir("binary");
        let path = dir.join("blob.txt");
        let mut data = vec![b'a'; 64];
        data.push(0);
        data.extend_from_slice(b"more text");
        fs::write(&path, &data).unwrap();
        let loaded = load_at(&path);
        assert!(matches!(loaded.body, LoadedBody::Native), "binary .txt falls back to QuickLook");

        // A NUL past the first 8 KiB is still text (we only inspect the leading window).
        let late = dir.join("late.txt");
        let mut data = vec![b'a'; NUL_SCAN_BYTES];
        data.push(0);
        fs::write(&late, &data).unwrap();
        let loaded = load_at(&late);
        assert!(matches!(loaded.body, LoadedBody::Text { .. }));
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn stale_generation_bails_before_any_work() {
        let dir = temp_dir("stale");
        let path = dir.join("a.txt");
        fs::write(&path, b"hello").unwrap();
        let counter = AtomicU64::new(2);
        assert!(load(&path, 1, &counter).is_none());
        assert!(load(&path, 2, &counter).is_some());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn image_dimensions_cover_png_jpeg_oriented_and_quicklook_formats() {
        let dir = fixture_dir("dimensions");
        let png = dir.join("tiny.png");
        fs::write(&png, TINY_PNG).unwrap();
        let loaded = load_at(&png);
        assert_eq!(loaded.meta.dimensions, Some([4, 3]));
        assert!(matches!(loaded.body, LoadedBody::Image));

        let jpeg = convert(&png, &dir, "jpeg", "jpg");
        let loaded = load_at(&jpeg);
        assert_eq!(loaded.meta.dimensions, Some([4, 3]));
        assert!(matches!(loaded.body, LoadedBody::Image));

        // Rotated phone photo: EXIF orientation 6 reports displayed width x height.
        let rotated = dir.join("rotated.jpg");
        let bytes = with_exif_orientation(&fs::read(&jpeg).unwrap(), 6);
        fs::write(&rotated, bytes).unwrap();
        assert_eq!(load_at(&rotated).meta.dimensions, Some([3, 4]));

        // HEIC, TIFF and AVIF go to QuickLook (`Other`) but still report dimensions.
        for (format, ext) in [("heic", "heic"), ("tiff", "tiff"), ("avif", "avif")] {
            let path = convert(&png, &dir, format, ext);
            let loaded = load_at(&path);
            assert_eq!(loaded.meta.dimensions, Some([4, 3]), "{format}");
            assert!(matches!(loaded.body, LoadedBody::Native), "{format}");
        }

        let text = dir.join("notes.txt");
        fs::write(&text, b"hello").unwrap();
        assert_eq!(load_at(&text).meta.dimensions, None);
        fs::remove_dir_all(&dir).unwrap();
    }
}
