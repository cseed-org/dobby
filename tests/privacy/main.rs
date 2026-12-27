//! Promises to the people in the server. A failure here blocks every merge. One file per promise.
#![allow(clippy::unwrap_used, clippy::panic)]

#[cfg(unix)]
mod conversations;
#[cfg(target_os = "linux")]
mod crashes;
#[cfg(unix)]
mod dashboard;
#[cfg(unix)]
mod drafts;
mod memory;
mod model_requests;
#[cfg(unix)]
mod remembered;
#[cfg(unix)]
mod secrets;
mod tasks;
mod untrusted_text;
