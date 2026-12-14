//! Archive layout: `<Category>/<name>`; dates live in the manifest (ADR-0022).

use std::path::Path;

/// Re-downloadable installers and images: skipped by a built-in rule
/// (`rules`), and the `Installers` category when a rule archives them.
pub const INSTALLER_EXTS: &[&str] = &[
    "dmg", "pkg", "exe", "msi", "deb", "rpm", "appimage", "iso", "apk", "ipa",
];

const TABLE: &[(&str, &[&str])] = &[
    (
        "Images",
        &[
            "jpg", "jpeg", "png", "gif", "webp", "heic", "heif", "bmp", "tif", "tiff", "svg",
            "avif", "ico", "psd", "raw", "cr2", "nef", "dng",
        ],
    ),
    (
        "Videos",
        &["mp4", "mkv", "mov", "avi", "webm", "m4v", "wmv", "flv"],
    ),
    (
        "Audio",
        &["mp3", "flac", "wav", "m4a", "aac", "ogg", "opus", "aiff"],
    ),
    (
        "Documents",
        &[
            "pdf", "doc", "docx", "odt", "rtf", "txt", "md", "pages", "epub", "djvu", "xls",
            "xlsx", "ods", "csv", "numbers", "ppt", "pptx", "odp", "key",
        ],
    ),
    (
        "Archives",
        &[
            "zip", "rar", "7z", "tar", "gz", "tgz", "bz2", "xz", "zst", "lz4",
        ],
    ),
    ("Installers", INSTALLER_EXTS),
    (
        "Code",
        &[
            "json", "yaml", "yml", "toml", "xml", "html", "css", "js", "ts", "py", "rs", "go",
            "sh", "sql", "ipynb",
        ],
    ),
    ("Fonts", &["ttf", "otf", "woff", "woff2"]),
    ("Torrents", &["torrent"]),
];

/// Category of archived folders, whatever their name.
pub const FOLDERS: &str = "Folders";

pub fn category(name: &str) -> &'static str {
    let ext = Path::new(name)
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase);
    ext.and_then(|ext| TABLE.iter().find(|(_, exts)| exts.contains(&ext.as_str())))
        .map_or("Other", |(cat, _)| cat)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn categories() {
        assert_eq!(category("a.PDF"), "Documents");
        assert_eq!(category("x.tar.gz"), "Archives");
        assert_eq!(category("noext"), "Other");
    }
}
