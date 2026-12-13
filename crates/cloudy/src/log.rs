//! Log rotation for launchd jobs. launchd appends stdout/stderr to a file
//! forever; the module passes that path as `CLOUDY_LOG_FILE`. At start, a
//! file over the limit is renamed to `<name>.1` (replacing the previous
//! one). This run's output still lands in the renamed file, since launchd
//! opened it already; the next run gets a fresh one.

use std::{ffi::OsString, fs, path::Path};

const MAX_BYTES: u64 = 5 * 1024 * 1024;

pub fn rotate_from_env() {
    if let Some(path) = std::env::var_os("CLOUDY_LOG_FILE") {
        rotate(Path::new(&path), MAX_BYTES);
    }
}

fn rotate(path: &Path, max: u64) {
    if fs::metadata(path).is_ok_and(|m| m.len() > max) {
        let mut old = OsString::from(path);
        old.push(".1");
        if let Err(e) = fs::rename(path, &old) {
            eprintln!("warning: rotate {}: {e}", path.display());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rotates_only_over_limit() {
        let d = tempfile::tempdir().unwrap();
        let log = d.path().join("archive.log");
        fs::write(&log, "12345").unwrap();
        rotate(&log, 10);
        assert!(log.exists());
        rotate(&log, 4);
        assert!(!log.exists());
        assert_eq!(
            fs::read_to_string(d.path().join("archive.log.1")).unwrap(),
            "12345"
        );
    }
}
