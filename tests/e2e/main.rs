//! The real program from the outside. Lanes add simulated services and walk through each command,
//! button, DM, reminder, digest and meeting; one file per area, listed here.
#![cfg(unix)]
#![allow(clippy::unwrap_used)]

mod approvals;
mod calendar;
mod chat;
mod connection;
mod dashboard;
mod discord;
mod installation;
mod lifecycle;
mod recordings;
mod tasks;
mod threads;
mod weekly;

fn simulation() -> dobby_testkit::Simulation {
    dobby_testkit::Simulation::new(env!("CARGO_BIN_EXE_dobby"))
}
