mod cli;
mod config;
mod discord;
mod doctor;
mod health;
mod lock;
mod logging;
mod run;
mod setup;
mod wiring;

fn main() -> std::process::ExitCode {
    cli::main()
}
