//! cloudy's domain, ports and use cases (ADR-0010). No IO here: the core
//! talks to the world only through the traits in [`ports`], and
//! `clippy.toml` in this crate rejects direct filesystem, process, clock and
//! environment access.

pub mod archive;
pub mod backup;
pub mod browse;
pub mod category;
pub mod config;
pub mod error;
#[cfg(test)]
mod fakes;
pub mod manifest;
pub mod ports;
pub mod remote;
pub mod rules;
pub mod state;
pub mod types;

pub use error::Error;
