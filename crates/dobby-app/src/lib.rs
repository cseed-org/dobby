//! What Dobby does. [`features`] lists the features; the other public modules run them. Everything
//! outside the process is behind the ports in `dobby-core`, except the database.

pub mod actions;
pub mod app;
pub mod clock;
pub mod command;
pub mod feature;
pub mod features;
pub mod jobs;
pub mod registry;
pub mod router;
pub mod tool;

pub use app::{App, Caller, Services};
pub use feature::{Feature, HelpEntry};
pub use registry::Registry;
