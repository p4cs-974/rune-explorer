//! What kind of preview a file gets, from its name and whether it is a folder. Pure and
//! allocation-light (one lower-case copy of the file name), so it can run in tests and in the
//! background job alike.

use std::path::Path;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Folder,
    Image,
    Pdf,
    Text,
    Markdown,
    Audio,
    Video,
    Other,
}

/// Classifies a file by its name and whether it is a folder. Only the image formats Rune has
/// enabled decoders for are `Image`; everything else (HEIC, TIFF, AVIF, SVG, archives, ...) goes
/// to QuickLook via `Other`.
pub fn classify(path: &Path, is_folder: bool) -> Kind {
    if is_folder {
        return Kind::Folder;
    }
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
    let lower = name.to_ascii_lowercase();
    let ext = lower.rsplit_once('.').map_or("", |(_, ext)| ext);
    match ext {
        "md" | "markdown" => return Kind::Markdown,
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "ico" => return Kind::Image,
        "pdf" => return Kind::Pdf,
        "mp3" | "m4a" | "wav" | "aac" | "flac" | "ogg" | "opus" | "aif" | "aiff" => {
            return Kind::Audio;
        }
        "mp4" | "mov" | "m4v" | "mkv" | "avi" | "webm" | "wmv" | "flv" | "mpg" | "mpeg"
        | "3gp" | "ogv" => return Kind::Video,
        // Raster/vector/container formats Rune's image features do not decode: let QuickLook
        // handle them instead of mistaking their extension for code.
        "heic" | "heif" | "tif" | "tiff" | "avif" | "jxl" | "exr" | "svg" | "svgz" | "icns"
        | "psd" | "ai" | "eps" | "dng" | "cr2" | "nef" | "arw" | "zip" | "gz" | "tgz" | "bz2"
        | "xz" | "zst" | "7z" | "rar" | "tar" | "dmg" | "iso" | "bin" | "dat" | "db" | "sqlite"
        | "sqlite3" | "exe" | "dll" | "dylib" | "so" | "o" | "a" | "class" | "jar" | "ttf"
        | "otf" | "woff" | "woff2" | "eot" | "doc" | "docx" | "xls" | "xlsx" | "ppt" | "pptx"
        | "key" | "pages" | "numbers" | "epub" | "pkg" | "plist" => return Kind::Other,
        _ => {}
    }
    if is_text_name(&lower, ext) || rune_kit_core::syntax::lang_for_path(&lower).is_some() {
        return Kind::Text;
    }
    Kind::Other
}

/// Whether `path` has an image extension whose pixel dimensions the header probe should read,
/// including formats Rune does not decode and hands to QuickLook (HEIC, TIFF, AVIF, ...).
pub fn is_image(path: &Path) -> bool {
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
    let lower = name.to_ascii_lowercase();
    let ext = lower.rsplit_once('.').map_or("", |(_, ext)| ext);
    matches!(
        ext,
        "png"
            | "jpg"
            | "jpeg"
            | "gif"
            | "webp"
            | "bmp"
            | "ico"
            | "heic"
            | "heif"
            | "tif"
            | "tiff"
            | "avif"
            | "jxl"
            | "exr"
            | "svg"
            | "svgz"
            | "icns"
            | "psd"
            | "ai"
            | "eps"
            | "dng"
            | "cr2"
            | "nef"
            | "arw"
    )
}

fn is_text_name(lower: &str, ext: &str) -> bool {
    if ext.is_empty() {
        return matches!(
            lower,
            "license"
                | "licence"
                | "readme"
                | "changelog"
                | "authors"
                | "contributors"
                | "notice"
                | "copying"
                | "todo"
        );
    }
    matches!(
        ext,
        "txt"
            | "text"
            | "log"
            | "rst"
            | "adoc"
            | "csv"
            | "tsv"
            | "ini"
            | "cfg"
            | "conf"
            | "config"
            | "properties"
            | "env"
            | "gitignore"
            | "gitattributes"
            | "gitmodules"
            | "editorconfig"
            | "srt"
            | "vtt"
            | "diff"
            | "patch"
            | "tex"
    )
}

/// The syntax language for a file, for highlighted text previews.
pub fn language(path: &Path) -> Option<String> {
    let name = path.file_name()?.to_str()?;
    rune_kit_core::syntax::lang_for_path(name).map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kind_of(name: &str) -> Kind {
        classify(Path::new(name), false)
    }

    #[test]
    fn classifies_by_name_and_folder_flag() {
        assert_eq!(classify(Path::new("notes.txt"), true), Kind::Folder);
        for (name, kind) in [
            ("README.md", Kind::Markdown),
            ("guide.MARKDOWN", Kind::Markdown),
            ("photo.png", Kind::Image),
            ("photo.JPG", Kind::Image),
            ("photo.jpeg", Kind::Image),
            ("anim.gif", Kind::Image),
            ("pic.webp", Kind::Image),
            ("pic.bmp", Kind::Image),
            ("app.ico", Kind::Image),
            ("doc.pdf", Kind::Pdf),
            ("song.mp3", Kind::Audio),
            ("album.flac", Kind::Audio),
            ("voice.m4a", Kind::Audio),
            ("clip.mov", Kind::Video),
            ("movie.mp4", Kind::Video),
            ("main.rs", Kind::Text),
            ("app.ts", Kind::Text),
            ("Makefile", Kind::Text),
            ("notes.txt", Kind::Text),
            ("data.json", Kind::Text),
            ("LICENSE", Kind::Text),
            (".gitignore", Kind::Text),
            ("photo.heic", Kind::Other),
            ("photo.tiff", Kind::Other),
            ("photo.avif", Kind::Other),
            ("icon.svg", Kind::Other),
            ("archive.zip", Kind::Other),
            ("thing.bin", Kind::Other),
            ("noextension", Kind::Other),
            ("mystery.xyzzy", Kind::Text),
        ] {
            assert_eq!(kind_of(name), kind, "{name}");
        }
    }

    #[test]
    fn image_names_include_quicklook_formats() {
        for name in ["photo.png", "photo.JPG", "photo.heic", "scan.TIFF", "pic.avif"] {
            assert!(is_image(Path::new(name)), "{name}");
        }
        for name in ["notes.txt", "report.docx", "song.mp3", "clip.mp4", "noextension"] {
            assert!(!is_image(Path::new(name)), "{name}");
        }
    }

    #[test]
    fn language_for_text_files() {
        assert_eq!(
            language(Path::new("/tmp/main.rs")).as_deref(),
            Some("rust")
        );
        assert_eq!(language(Path::new("notes.txt")), None);
    }
}
