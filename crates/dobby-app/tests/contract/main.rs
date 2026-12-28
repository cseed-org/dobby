//! Every implementation of a port keeps its contract: the fakes here, and each lane's client in front
//! of a mock server, in the port's own file.
#![allow(clippy::unwrap_used, clippy::panic)]

mod connectors;
mod dashboard;
mod discord;
mod http;
mod meeting_notes;
mod model;
mod providers;
mod transcriber;
