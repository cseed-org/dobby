//! The commands. Only this module prints; everything else logs.
#![allow(clippy::print_stdout, clippy::print_stderr)]

use crate::{
    backups,
    config::TUNNEL_TOKEN,
    config::{Config, ConfigError, DEFAULT_FILE},
    doctor::{self, Check, Finding},
    health::{self, Probe},
    logging,
    restore::{self, Channels},
    run,
    setup::{self, Step, console::Console},
    speech,
};
use clap::{Parser, Subcommand};
use dobby_core::Result;
use std::{
    io::IsTerminal,
    path::{Path, PathBuf},
    process::ExitCode,
};

/// What `has-tunnel` and `has-speech` end with when there is none. A failure ends with 1 or 2.
const NOT_THERE: u8 = 3;

/// Dobby, the CSEED Discord bot.
#[derive(Debug, Parser)]
#[command(name = "dobby", version)]
struct Cli {
    /// The settings file. Without it, Dobby uses /data/dobby.toml if there is one.
    #[arg(long, global = true, value_name = "FILE")]
    config: Option<PathBuf>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Run Dobby until it is told to stop.
    Run,
    /// Connect Dobby to Discord, the model and the dashboard. Run it again to change something.
    Setup {
        /// Change only this.
        #[arg(value_enum)]
        step: Option<Step>,
    },
    /// Say what is wrong with this installation and how to fix it.
    Doctor {
        /// Do only this check.
        #[arg(value_enum)]
        check: Option<Check>,
        /// Say what the checks are, without doing them.
        #[arg(long)]
        list: bool,
    },
    /// Copy the database to a new file. Dobby can keep running.
    Backup {
        /// Where to; `-` writes it to the output. Without it, a file named after the time, in
        /// `backups` in the data folder, which keeps the last five.
        file: Option<PathBuf>,
    },
    /// Replace the database with a backup, after making a backup of what is there. Stop Dobby first.
    Restore {
        /// The backup, or `-` to read it from the input. A name alone means a file in `backups`.
        file: PathBuf,
        /// Don't back up what is there now. For a database that is broken.
        #[arg(long)]
        discard_current: bool,
        /// What to do with channels that are not remembered now, but were when the backup was made.
        /// Without it, Dobby asks.
        #[arg(long, value_enum)]
        channels: Option<Channels>,
    },
    /// Whether a tunnel is set up beside Dobby: ends with 0, or with 3 if not. For `./dobby`.
    #[command(hide = true)]
    HasTunnel,
    /// The same for the speech model.
    #[command(hide = true)]
    HasSpeech,
    /// Ask the running Dobby whether it works. For the container's health check.
    Health {
        #[arg(value_enum, default_value = "ready")]
        probe: Probe,
    },
}

/// If a process crashes, the system may write its memory to a disk, with keys and what people wrote.
/// The limit in `compose.yaml` isn't enough: it doesn't count where a program collects the dumps.
#[cfg(target_os = "linux")]
fn leave_no_dump() -> std::io::Result<()> {
    use rustix::process::{DumpableBehavior, set_dumpable_behavior};
    Ok(set_dumpable_behavior(DumpableBehavior::NotDumpable)?)
}

#[cfg(not(target_os = "linux"))]
fn leave_no_dump() -> std::io::Result<()> {
    Ok(())
}

pub fn main() -> ExitCode {
    // Before anything reads a secret.
    if let Err(error) = leave_no_dump() {
        return fail(&format!("can't keep its memory out of crash dumps: {error}"));
    }
    let cli = Cli::parse();
    // Each command reads the settings itself: `setup` and `doctor` have to work when they are broken.
    let load = || Config::load(cli.config.as_deref());
    match cli.command {
        Command::Run => {
            logging::start();
            with(load(), |config| report(run::run(config)))
        }
        Command::Setup { step } => setup(cli.config.as_deref(), step),
        Command::Doctor { check, list } => doctor(load(), check, list),
        Command::Backup { file } => with(load(), |config| report(backups::run(config, file))),
        Command::Restore { file, discard_current, channels } => {
            with(load(), |config| report(restore::run(config, &file, discard_current, channels)))
        }
        Command::HasTunnel => with(load(), |config| is_there(config.secrets.is_set(TUNNEL_TOKEN))),
        Command::HasSpeech => {
            with(load(), |config| is_there(speech::is_installed(&config.data_dir)))
        }
        Command::Health { probe } => {
            with(load(), |config| report(health::ask(config.listen, probe)))
        }
    }
}

fn with(config: Result<Config, ConfigError>, run: impl FnOnce(&Config) -> ExitCode) -> ExitCode {
    match config {
        Ok(config) => run(&config),
        Err(error) => fail(&error),
    }
}

fn is_there(is_there: bool) -> ExitCode {
    if is_there { ExitCode::SUCCESS } else { ExitCode::from(NOT_THERE) }
}

fn report(result: Result<()>) -> ExitCode {
    match result {
        Ok(()) => ExitCode::SUCCESS,
        // The first part is for whoever typed the command, the second for whoever helps them.
        Err(error) => {
            eprintln!("dobby: {}\n  ({error})", error.user_text());
            ExitCode::FAILURE
        }
    }
}

fn fail(error: &dyn std::fmt::Display) -> ExitCode {
    eprintln!("dobby: {error}");
    ExitCode::FAILURE
}

fn setup(file: Option<&Path>, step: Option<Step>) -> ExitCode {
    let file = file.unwrap_or(Path::new(DEFAULT_FILE));
    let (mut input, mut output) = (std::io::BufReader::new(std::io::stdin()), std::io::stdout());
    let is_terminal = std::io::stdin().is_terminal();
    let mut console = Console::new(&mut input, &mut output, is_terminal);
    report(run::block_on(setup::run(file, step, &mut console)).flatten())
}

fn doctor(config: Result<Config, ConfigError>, only: Option<Check>, list: bool) -> ExitCode {
    if list {
        for check in Check::ALL {
            println!("{:<10} {}", check.name(), check.about());
        }
        return ExitCode::SUCCESS;
    }
    let config = match config {
        Ok(config) => config,
        Err(error) => {
            let finding = Finding::Broken(format!("{error}. Fix: correct that, or run setup"));
            println!("{}", finding.line(Check::Settings));
            return ExitCode::FAILURE;
        }
    };
    let checks = only.map_or(Check::ALL.to_vec(), |check| vec![check]);
    let healthy = run::block_on(doctor::run(&checks, &config, |line| println!("{line}")));
    match healthy.flatten() {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(error) => report(Err(error)),
    }
}
