//! In-memory state port shared by the use-case tests.

use std::{
    cell::{Cell, RefCell},
    io,
};

use crate::{
    manifest::Entry,
    ports::{StateStore, Uploading},
    state::State,
    types::{ArchiveId, WriterId},
};

#[derive(Default)]
pub struct Mem {
    pub state: RefCell<State>,
    pub journal: RefCell<String>,
    pub fail_append: Cell<bool>,
    pub uploading_log: RefCell<Vec<Option<Uploading>>>,
}

impl StateStore for Mem {
    type Guard = ();
    fn lock(&self) -> io::Result<()> {
        Ok(())
    }
    fn load(&self, (): &()) -> io::Result<State> {
        Ok(self.state.borrow().clone())
    }
    fn save(&self, (): &(), st: &State) -> io::Result<()> {
        *self.state.borrow_mut() = st.clone();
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
    fn set_uploading(&self, (): &(), item: Option<&Uploading>) -> io::Result<()> {
        self.uploading_log.borrow_mut().push(item.cloned());
        Ok(())
    }
    fn uploading(&self) -> io::Result<Option<Uploading>> {
        Ok(self.uploading_log.borrow().last().cloned().flatten())
    }
}
