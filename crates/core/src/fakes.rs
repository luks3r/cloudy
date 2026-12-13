//! In-memory state port shared by the use-case tests.

use std::{
    cell::{Cell, RefCell},
    io,
};

use crate::{
    manifest::Entry,
    ports::StateStore,
    state::State,
    types::{ArchiveId, WriterId},
};

#[derive(Default)]
pub struct Mem {
    pub state: RefCell<State>,
    pub journal: RefCell<String>,
    pub fail_append: Cell<bool>,
}

impl StateStore for Mem {
    type Guard = ();
    fn lock(&self) -> io::Result<()> {
        Ok(())
    }
    fn load(&self, (): &()) -> io::Result<State> {
        let s = self.state.borrow();
        Ok(State {
            runs: s.runs.clone(),
            quota_hits: s.quota_hits.clone(),
        })
    }
    fn save(&self, (): &(), st: &State) -> io::Result<()> {
        *self.state.borrow_mut() = State {
            runs: st.runs.clone(),
            quota_hits: st.quota_hits.clone(),
        };
        Ok(())
    }
    fn peek(&self) -> io::Result<State> {
        self.load(&())
    }
    fn writer_id(&self) -> io::Result<WriterId> {
        Ok("cd34".parse().unwrap())
    }
    fn journal(&self, _: &ArchiveId) -> io::Result<String> {
        Ok(self.journal.borrow().clone())
    }
    fn append_journal(&self, (): &(), _: &ArchiveId, e: &Entry) -> io::Result<()> {
        if self.fail_append.get() {
            return Err(io::ErrorKind::StorageFull.into());
        }
        self.journal.borrow_mut().push_str(&e.to_line());
        Ok(())
    }
}
