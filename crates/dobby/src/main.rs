mod cli;
mod config;
mod discord;
mod health;
mod logging;
mod run;
mod wiring;

fn main() -> std::process::ExitCode {
    cli::main()
}
