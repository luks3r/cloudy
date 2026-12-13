//! Archive layout: `<Category>/<YYYY-MM>/<name>`.

use std::path::Path;

use crate::types::DAY_SECS;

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

/// `YYYY-MM` (UTC) for unix seconds. Civil-from-days, H. Hinnant.
pub fn year_month(secs: u64) -> String {
    let days = i64::try_from(secs / DAY_SECS).unwrap_or(i64::MAX / 2);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn year_month_known_dates() {
        assert_eq!(year_month(0), "1970-01");
        assert_eq!(year_month(951_782_400), "2000-02"); // 2000-02-29
        assert_eq!(year_month(1_709_251_200), "2024-03"); // 2024-03-01
    }

    #[test]
    fn categories() {
        assert_eq!(category("a.PDF"), "Documents");
        assert_eq!(category("x.tar.gz"), "Archives");
        assert_eq!(category("noext"), "Other");
    }
}
