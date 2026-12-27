//! Shared by every test: [`fakes`] for the ports, a ready [`TestApp`], [`contract`] checks that a
//! fake and the real client both pass, [`DobbyProcess`], which runs the real program, and
//! [`discord::SimulatedDiscord`], which that program connects to.
//!
//! Only ever a dev-dependency.
#![allow(clippy::expect_used, clippy::panic, clippy::unwrap_used)]

mod app;
pub mod contract;
pub mod discord;
pub mod fakes;
mod process;

pub use app::TestApp;
pub use process::DobbyProcess;
