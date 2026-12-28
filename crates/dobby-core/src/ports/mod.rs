//! The edges where Dobby meets another system. Each trait has one real implementation, in its lane,
//! and one stand-in in `dobby-testkit`. The store is not a port: tests use real SQLite.
//!
//! An implementation maps every failure to an [`ErrorKind`](crate::ErrorKind). For a write, use a
//! kind for which `had_no_effect()` is true only when the other side certainly did nothing.

pub mod connectors;
pub mod dashboard;
pub mod discord;
pub mod meeting_notes;
pub mod model;
pub mod transcriber;

pub use connectors::Connectors;
pub use dashboard::Dashboard;
pub use discord::Discord;
pub use meeting_notes::MeetingNotes;
pub use model::Model;
pub use transcriber::Transcriber;
