//! Core errors: typed, so adapters and the CLI can react per kind.

use crate::{ports::StoreError, types::Invalid};

#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// A local IO port failed; `context` says what was being done.
    #[error("{context}")]
    Io {
        context: String,
        #[source]
        source: std::io::Error,
    },
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error(transparent)]
    Invalid(#[from] Invalid),
    #[error("no [{0}] section in config")]
    MissingSection(&'static str),
    #[error("{0}")]
    Other(String),
}

/// `io::Result` → `Result<_, Error>` with a lazily built context.
pub trait IoContext<T> {
    fn ctx(self, context: impl FnOnce() -> String) -> Result<T, Error>;
}

impl<T> IoContext<T> for std::io::Result<T> {
    fn ctx(self, context: impl FnOnce() -> String) -> Result<T, Error> {
        self.map_err(|source| Error::Io {
            context: context(),
            source,
        })
    }
}
