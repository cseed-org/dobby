//! Shared by every test: [`fakes`] for the ports, a ready [`TestApp`], [`contract`] checks that a
//! fake and the real client both pass, [`DobbyProcess`], which runs the real program, and
//! [`discord::SimulatedDiscord`], [`model::SimulatedModel`] and [`dashboard::SimulatedDashboard`],
//! which that program connects to. [`Simulation`] starts them together.
//!
//! Only ever a dev-dependency.
#![allow(clippy::expect_used, clippy::panic, clippy::unwrap_used)]

mod app;
pub mod contract;
pub mod dashboard;
pub mod discord;
pub mod fakes;
pub mod model;
mod process;
pub mod purchase;
pub mod schemas;
mod server;
mod simulation;

pub use app::TestApp;
pub use process::DobbyProcess;
pub use simulation::Simulation;
