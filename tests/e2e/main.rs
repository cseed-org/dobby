//! The real program from the outside. Lanes add simulated services and walk through each command,
//! button, DM, reminder, digest and meeting; one file per area, listed here.
#![cfg(unix)]
#![allow(clippy::unwrap_used)]

mod approvals;
mod discord;
mod installation;
mod lifecycle;
mod threads;
