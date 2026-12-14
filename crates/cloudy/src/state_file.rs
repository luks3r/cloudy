//! Run history, job lock, writer id and local journals as files in the
//! state dir (`StateStore`).

use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

use cloudy_core::{
    manifest::Entry,
    ports::{StateStore, Uploading},
    state::State,
    types::{ArchiveId, WriterId},
};

pub struct JsonState {
    dir: PathBuf,
}

/// Holds the job lock (`<state>/lock`) until dropped.
pub struct Held(#[expect(dead_code, reason = "held for its lock, never read")] File);

impl JsonState {
    pub const fn new(dir: PathBuf) -> Self {
        Self { dir }
    }

    fn state_file(&self) -> PathBuf {
        self.dir.join("state.json")
    }

    fn journal_file(&self, archive: &ArchiveId) -> PathBuf {
        self.dir.join(format!("archive-{archive}.jsonl"))
    }

    fn create_dir(&self) -> io::Result<()> {
        fs::create_dir_all(&self.dir)
    }
}

fn read_or_empty(path: &Path) -> io::Result<String> {
    match fs::read_to_string(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(String::new()),
        r => r,
    }
}

impl StateStore for JsonState {
    type Guard = Held;

    /// Blocks until no other cloudy job runs.
    fn lock(&self) -> io::Result<Held> {
        self.create_dir()?;
        let f = File::create(self.dir.join("lock"))?;
        if f.try_lock().is_err() {
            eprintln!("waiting for another cloudy job to finish");
            f.lock()?;
        }
        Ok(Held(f))
    }

    fn load(&self, _: &Held) -> io::Result<State> {
        self.peek()
    }

    /// Atomic replace, so `peek` never sees half a file.
    fn save(&self, _: &Held, state: &State) -> io::Result<()> {
        self.create_dir()?;
        let tmp = self
            .dir
            .join(format!("state.json.{}.tmp", std::process::id()));
        fs::write(&tmp, serde_json::to_vec_pretty(state)?)?;
        fs::rename(&tmp, self.state_file())
    }

    fn peek(&self) -> io::Result<State> {
        let text = read_or_empty(&self.state_file())?;
        if text.is_empty() {
            return Ok(State::default());
        }
        serde_json::from_str(&text).map_err(|e| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("corrupt {}: {e}", self.state_file().display()),
            )
        })
    }

    fn writer_id(&self) -> io::Result<WriterId> {
        let path = self.dir.join("writer-id");
        let invalid = |e: cloudy_core::types::Invalid| {
            io::Error::new(io::ErrorKind::InvalidData, e.to_string())
        };
        let existing = read_or_empty(&path)?;
        if !existing.trim().is_empty() {
            return existing.trim().parse().map_err(invalid);
        }
        let id = random_hex(8)?;
        self.create_dir()?;
        fs::write(&path, format!("{id}\n"))?;
        id.parse().map_err(invalid)
    }

    fn journal(&self, archive: &ArchiveId) -> io::Result<String> {
        read_or_empty(&self.journal_file(archive))
    }

    /// An unterminated tail (interrupted append) is closed first so the new
    /// entry stays parseable.
    fn append_journal(&self, _: &Held, archive: &ArchiveId, e: &Entry) -> io::Result<()> {
        self.create_dir()?;
        let mut f = OpenOptions::new()
            .create(true)
            .read(true)
            .append(true)
            .open(self.journal_file(archive))?;
        let mut line = e.to_line();
        if f.metadata()?.len() > 0 {
            let mut last = [0];
            f.seek(SeekFrom::End(-1))?;
            f.read_exact(&mut last)?;
            if last != *b"\n" {
                line.insert(0, '\n');
            }
        }
        f.write_all(line.as_bytes())?;
        f.sync_data()
    }

    fn set_uploading(&self, _: &Held, item: Option<&Uploading>) -> io::Result<()> {
        let path = self.dir.join("uploading.json");
        match item {
            None => match fs::remove_file(&path) {
                Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
                r => r,
            },
            Some(u) => {
                self.create_dir()?;
                let tmp = self.dir.join("uploading.json.tmp");
                fs::write(&tmp, serde_json::to_vec(u)?)?;
                fs::rename(&tmp, path)
            }
        }
    }

    /// A leftover file from a killed run is ignored: only a held job lock
    /// makes it current.
    fn uploading(&self) -> io::Result<Option<Uploading>> {
        let Ok(lock) = File::open(self.dir.join("lock")) else {
            return Ok(None);
        };
        if lock.try_lock_shared().is_ok() {
            return Ok(None); // no job running
        }
        let text = read_or_empty(&self.dir.join("uploading.json"))?;
        Ok(serde_json::from_str(&text).ok())
    }
}

/// `bytes` random bytes as hex, from the OS.
pub fn random_hex(bytes: usize) -> io::Result<String> {
    let mut buf = vec![0; bytes];
    File::open("/dev/urandom")?.read_exact(&mut buf)?;
    Ok(buf.iter().map(|b| format!("{b:02x}")).collect())
}

/// Unix seconds now: the `Clock` adapter.
pub fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

#[cfg(test)]
mod tests {
    use cloudy_core::manifest::Manifest;

    use super::*;

    #[test]
    fn uploading_counts_only_while_a_job_holds_the_lock() {
        let d = tempfile::tempdir().unwrap();
        let s = JsonState::new(d.path().to_path_buf());
        let u = Uploading {
            dest: "Documents/2026-01/a.pdf".parse().unwrap(),
            size: 3,
            folder: false,
            since: 1,
            modified: 1,
            created: None,
            verified: None,
        };
        let held = s.lock().unwrap();
        s.set_uploading(&held, Some(&u)).unwrap();
        assert_eq!(s.uploading().unwrap(), Some(u));
        drop(held); // a killed run leaves the file behind
        // A child forked by a parallel test shares the lock until its exec
        // closes it (CLOEXEC): allow that instant.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while s.uploading().unwrap().is_some() && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert_eq!(s.uploading().unwrap(), None);
        let held = s.lock().unwrap();
        s.set_uploading(&held, None).unwrap();
        s.set_uploading(&held, None).unwrap();
        assert_eq!(s.uploading().unwrap(), None);
    }

    #[test]
    fn append_repairs_unterminated_tail() {
        let d = tempfile::tempdir().unwrap();
        let s = JsonState::new(d.path().to_path_buf());
        let id: ArchiveId = "ab".parse().unwrap();
        fs::write(s.journal_file(&id), "{\"archived_at\":").unwrap();
        let e = Entry {
            archived_at: 0,
            host: "h".into(),
            source: "/x".into(),
            dest: "a/1".parse().unwrap(),
            sha256: "01".repeat(32).parse().unwrap(),
            size: 1,
            dedup: false,
            folder: false,
            modified: None,
            created: None,
        };
        let held = s.lock().unwrap();
        s.append_journal(&held, &id, &e).unwrap();
        let m = Manifest::from_documents([s.journal(&id).unwrap().as_str()]);
        assert_eq!(m.entries(), [e]);
        assert_eq!(m.malformed(), 1);
    }

    #[test]
    fn state_round_trips_and_writer_id_persists() {
        let d = tempfile::tempdir().unwrap();
        let s = JsonState::new(d.path().join("nested"));
        assert!(s.peek().unwrap().runs.is_empty());
        let held = s.lock().unwrap();
        s.save(&held, &State::default()).unwrap();
        let id = s.writer_id().unwrap();
        assert_eq!(s.writer_id().unwrap(), id);
    }
}
