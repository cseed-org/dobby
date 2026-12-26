//! Promises to the people in the server. A failure here blocks every merge. One file per promise.
#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::panic)]

mod secrets;
mod untrusted_text;
