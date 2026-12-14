//! `cloudy serve`: answers the macOS File Provider extension (ADR-0019,
//! ADR-0020). launchd starts it on the first lookup of the Mach service;
//! it exits after `IDLE` without requests.
//!
//! Request fields: `op` = `list` | `all` | `item` | `fetch` | `anchor`; `id` = an
//! archive path, `""` for the root; `fd` (fetch only) = a file the
//! extension opened for writing. Reply: `json` on success, else `error`
//! and `kind` (`not_found` | `failed`). Results are `browse::Node`s; `list` and
//! `all` (the working set) answer `{"anchor", "items"}`, `anchor` answers `{"anchor"}`.

use std::{
    fs::File,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use anyhow::Result;
use cloudy_core::{
    archive,
    browse::{self, BrowseError},
    error::IoContext,
    manifest::Manifest,
    ports::{ArchiveStore, StateStore},
    types::ArchiveId,
};
use serde_json::json;

pub const SERVICE: &std::ffi::CStr = c"dev.cloudy.serve";
/// How long the remote part of the manifest answers before it is read again.
const FRESH: Duration = Duration::from_secs(60);
const IDLE: Duration = Duration::from_secs(300);

pub struct Server<S, St> {
    store: S,
    state: St,
    cache: Mutex<Option<Cache>>,
}

/// The remote part (archive id, other machines' mirrors) is read again
/// after `FRESH`; this machine's journal on every request, so items a run
/// just archived show at once.
struct Cache {
    id: Option<ArchiveId>,
    mirrors: Vec<String>,
    at: Instant,
    journal: String,
    manifest: Arc<Manifest>,
}

impl<S: ArchiveStore, St: StateStore> Server<S, St> {
    pub fn new(store: S, state: St) -> Self {
        Self {
            store,
            state,
            cache: Mutex::new(None),
        }
    }

    fn manifest(&self) -> Result<Arc<Manifest>, BrowseError> {
        let mut guard = self.cache.lock().unwrap_or_else(|p| p.into_inner());
        let stale = guard.as_ref().is_none_or(|c| c.at.elapsed() >= FRESH);
        if stale {
            // Build in full before publishing: a failed read leaves the old
            // (or no) cache, so the next request retries the mirrors too.
            let id = self.store.identify(false)?;
            let mirrors = match id {
                Some(_) => self.store.mirrors()?,
                None => Vec::new(),
            };
            let journal = self.journal(id.as_ref())?;
            let manifest = Arc::new(archive::merged(&journal, &mirrors));
            *guard = Some(Cache {
                id,
                mirrors,
                at: Instant::now(),
                journal,
                manifest,
            });
        } else if let Some(c) = guard.as_mut() {
            let journal = self.journal(c.id.as_ref())?;
            if journal != c.journal {
                c.manifest = Arc::new(archive::merged(&journal, &c.mirrors));
                c.journal = journal;
            }
        }
        let Some(c) = guard.as_ref() else {
            return Err(failed("no manifest cache"));
        };
        // A running `archive run` shows its current upload (ADR-0021).
        match self.state.uploading() {
            Ok(Some(u)) => {
                let mut m = (*c.manifest).clone();
                m.mark_uploading(&u);
                Ok(Arc::new(m))
            }
            Ok(None) | Err(_) => Ok(Arc::clone(&c.manifest)),
        }
    }

    fn journal(&self, id: Option<&ArchiveId>) -> Result<String, BrowseError> {
        match id {
            Some(id) => Ok(self
                .state
                .journal(id)
                .ctx(|| "read local manifest".into())?),
            None => Ok(String::new()),
        }
    }

    /// Answer one request with its JSON result.
    pub fn handle(&self, op: &str, id: &str, out: Option<File>) -> Result<String, BrowseError> {
        let m = self.manifest()?;
        let value = match op {
            "anchor" => json!({ "anchor": browse::anchor(&m) }),
            "list" => json!({
                "anchor": browse::anchor(&m),
                "items": browse::children(&self.store, &m, id)?,
            }),
            "all" => json!({ "anchor": browse::anchor(&m), "items": browse::all(&m) }),
            "item" => json!(browse::item(&self.store, &m, id)?),
            "fetch" => {
                let mut out = out.ok_or_else(|| failed("fetch needs an fd"))?;
                json!(browse::fetch(&self.store, &m, id, &mut out)?)
            }
            other => return Err(failed(&format!("unknown op `{other}`"))),
        };
        Ok(value.to_string())
    }
}

fn failed(msg: &str) -> BrowseError {
    BrowseError::Core(cloudy_core::Error::Other(msg.to_owned()))
}

fn kind(e: &BrowseError) -> &'static str {
    match e {
        BrowseError::NotFound(_) => "not_found",
        BrowseError::NotAFile(_) | BrowseError::NotAFolder(_) | BrowseError::Core(_) => "failed",
    }
}

/// Serve on the Mach service until idle; never returns.
pub fn run<S, St>(server: Server<S, St>) -> !
where
    S: ArchiveStore + Send + Sync + 'static,
    St: StateStore + Send + Sync + 'static,
{
    use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

    use crate::xpc;

    let server = Arc::new(server);
    let start = Instant::now();
    let last = Arc::new(AtomicU64::new(0));
    let busy = Arc::new(AtomicUsize::new(0));
    let (l, b) = (Arc::clone(&last), Arc::clone(&busy));
    xpc::listen(SERVICE, move |req| {
        b.fetch_add(1, Ordering::SeqCst);
        let (server, last, busy) = (Arc::clone(&server), Arc::clone(&l), Arc::clone(&b));
        // Fetches take as long as the download: off the XPC queue.
        std::thread::spawn(move || {
            let op = req.string(c"op").unwrap_or_default();
            let id = req.string(c"id").unwrap_or_default();
            let t = Instant::now();
            let fd = req.fd(c"fd").map(File::from);
            match server.handle(&op, &id, fd) {
                Ok(j) => {
                    eprintln!("{op} {id:?}: ok in {:?}", t.elapsed());
                    req.reply(&[(c"json", &j)]);
                }
                Err(e) => {
                    eprintln!("{op} {id:?}: {e}");
                    req.reply(&[(c"error", &e.to_string()), (c"kind", kind(&e))]);
                }
            }
            last.store(secs(start), Ordering::SeqCst);
            busy.fetch_sub(1, Ordering::SeqCst);
        });
    });
    eprintln!("serving {}", SERVICE.to_string_lossy());
    loop {
        std::thread::sleep(Duration::from_secs(15));
        let idle = secs(start).saturating_sub(last.load(Ordering::SeqCst));
        if busy.load(Ordering::SeqCst) == 0 && idle >= IDLE.as_secs() {
            eprintln!("idle, exiting");
            std::process::exit(0);
        }
    }
}

fn secs(since: Instant) -> u64 {
    since.elapsed().as_secs()
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Seek};

    use super::*;
    use crate::{rclone::test_store, state_file::JsonState};

    #[test]
    fn answers_list_item_fetch() {
        let d = tempfile::tempdir().unwrap();
        let src = d.path().join("proj");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::write(src.join("a.txt"), "hello").unwrap();
        let store = test_store(&d.path().join("remote"), true);
        store.identify(true).unwrap();
        store
            .upload(&src, &"Folders/2026-01/proj".parse().unwrap())
            .unwrap();
        let entry = r#"{"archived_at":5,"host":"h","source":"/x","dest":"Folders/2026-01/proj","sha256":"0000000000000000000000000000000000000000000000000000000000000000","size":5,"folder":true}"#;
        store
            .put_mirror(&"aa".parse().unwrap(), &format!("{entry}\n"))
            .unwrap();
        let server = Server::new(store, JsonState::new(d.path().join("state")));

        let root: serde_json::Value =
            serde_json::from_str(&server.handle("list", "", None).unwrap()).unwrap();
        assert_eq!(root["anchor"], "1-5");
        assert_eq!(root["items"][0]["id"], "Folders");

        let item = server
            .handle("item", "Folders/2026-01/proj/a.txt", None)
            .unwrap();
        assert!(item.contains(r#""size":5"#), "{item}");

        let mut f = tempfile::tempfile().unwrap();
        server
            .handle(
                "fetch",
                "Folders/2026-01/proj/a.txt",
                Some(f.try_clone().unwrap()),
            )
            .unwrap();
        let mut body = String::new();
        f.rewind().unwrap();
        f.read_to_string(&mut body).unwrap();
        assert_eq!(body, "hello");

        // A run on this machine appends to the journal: shown at once,
        // without waiting for the remote part to go stale.
        let id = server.store.identify(false).unwrap().unwrap();
        let line = entry
            .replace("Folders/2026-01/proj", "Documents/2026-02/new.txt")
            .replace(r#""archived_at":5"#, r#""archived_at":9"#)
            .replace(r#","folder":true"#, "");
        std::fs::create_dir_all(d.path().join("state")).unwrap();
        std::fs::write(
            d.path().join(format!("state/archive-{id}.jsonl")),
            format!("{line}\n"),
        )
        .unwrap();
        let anchor = server.handle("anchor", "", None).unwrap();
        assert_eq!(anchor, r#"{"anchor":"2-9"}"#);

        let e = server.handle("item", "Nope", None).unwrap_err();
        assert_eq!(kind(&e), "not_found");
        assert!(server.handle("fetch", "Folders", None).is_err());
    }
}
