//! Dobby's domain types and rules. Nothing here does I/O: no files, network, clock or randomness.
//!
//! The [`ports`] are the edges where I/O happens elsewhere. `dobby-testkit` holds an in-memory
//! stand-in for each.

pub mod access;
pub mod action;
pub mod clock;
pub mod error;
pub mod form;
pub mod ids;
pub mod output;
pub mod ports;
pub mod redaction;
pub mod schedule;
pub mod sensitive;
pub mod transcription;
pub mod visibility;

pub use error::{Error, ErrorKind, Result};
pub use secrecy::{ExposeSecret, SecretString};
pub use sensitive::{Hidden, Sensitive};
