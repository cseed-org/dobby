//! Promises to the people in the server. A failure here blocks every merge. One file per promise.
#![allow(clippy::unwrap_used, clippy::panic)]

#[cfg(unix)]
mod conversations;
#[cfg(unix)]
mod dashboard;
mod memory;
mod model_requests;
#[cfg(unix)]
#[path = "../purchase.rs"]
mod purchase;
#[cfg(unix)]
mod remembered;
#[cfg(unix)]
mod secrets;
mod tasks;
mod untrusted_text;
