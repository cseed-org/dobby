//! Speech to text in a process of its own, so its memory goes back when it ends and the speech
//! libraries stay out of Dobby's build. The protocol is in `dobby_core::transcription`.
//!
//! [`run`] is the whole program apart from the speech model, which is an [`Engine`]. The real one needs
//! the feature `speech`, and with it the libraries that only the image and one CI job have.

mod engine;
#[cfg(target_os = "linux")]
mod input;
#[cfg(target_os = "linux")]
mod memory;
#[cfg(target_os = "linux")]
mod pieces;
#[cfg(target_os = "linux")]
mod protect;
#[cfg(target_os = "linux")]
mod serve;
#[cfg(all(target_os = "linux", feature = "speech"))]
pub mod speech;
#[cfg(target_os = "linux")]
mod wall;

pub use engine::{Engine, WINDOW};
#[cfg(target_os = "linux")]
pub use {protect::Memory, serve::run};
