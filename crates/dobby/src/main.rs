mod backups;
mod cli;
mod clock;
mod config;
mod discord;
mod disk;
mod doctor;
mod health;
mod lock;
mod logging;
mod restore;
mod run;
mod server;
mod setup;
mod speech;
mod web;
mod wiring;

fn main() -> std::process::ExitCode {
    cli::main()
}
