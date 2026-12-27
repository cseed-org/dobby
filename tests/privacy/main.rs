//! Promises to the people in the server. A failure here blocks every merge. One file per promise.
#![allow(clippy::unwrap_used, clippy::panic)]

mod memory;
#[cfg(unix)]
mod secrets;
mod untrusted_text;
