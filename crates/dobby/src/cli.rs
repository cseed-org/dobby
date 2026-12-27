//! The commands. Only this module prints; everything else logs.
#![allow(clippy::print_stdout, clippy::print_stderr)]

use crate::{
    config::{Config, ConfigError, DEFAULT_FILE},
    doctor::{self, Check, Finding},
    health::{self, Probe},
    lock::DataLock,
    logging, run,
    setup::{self, Step, console::Console},
};
use clap::{Parser, Subcommand};
use dobby_core::{Error, ErrorKind, Result};
use dobby_store::Store;
use std::{
    io::{IsTerminal, Read, Write},
    path::{Path, PathBuf},
    process::ExitCode,
};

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
        /// `backups` in the data folder.
        file: Option<PathBuf>,
    },
    /// Replace the database with a backup, after making a backup of what is there. Stop Dobby first.
    Restore {
        /// The backup, or `-` to read it from the input. A name alone means a file in `backups`.
        file: PathBuf,
        /// Don't back up what is there now. For a database that is broken.
        #[arg(long)]
        discard_current: bool,
    },
    /// Ask the running Dobby whether it works. For the container's health check.
    Health {
        #[arg(value_enum, default_value = "ready")]
        probe: Probe,
    },
}

pub fn main() -> ExitCode {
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
        Command::Backup { file } => with(load(), |config| report(backup(config, file))),
        Command::Restore { file, discard_current } => {
            with(load(), |config| report(restore(config, &file, discard_current)))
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
    let (mut input, mut output) = (std::io::stdin().lock(), std::io::stdout());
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

/// Where backups go that nobody named, called after the time.
fn new_backup(config: &Config) -> Result<PathBuf> {
    let folder = config.data_dir.join("backups");
    std::fs::create_dir_all(&folder)
        .map_err(|error| Error::internal("creating the backups folder").caused_by(error))?;
    let time = config.clock()?.now().strftime("%Y%m%d-%H%M%S");
    Ok(folder.join(format!("dobby-{time}.sqlite3")))
}

fn backup(config: &Config, file: Option<PathBuf>) -> Result<()> {
    let to_output = file.as_deref() == Some(Path::new("-"));
    let file = match file {
        Some(file) if !to_output => file,
        _ => new_backup(config)?,
    };
    let store = Store::open(&config.database())?;
    run::block_on(store.backup(&file))??;
    if to_output {
        let failed = |error| Error::internal("writing the backup").caused_by(error);
        let copied = std::fs::File::open(&file).and_then(|mut backup| {
            let mut output = std::io::stdout().lock();
            std::io::copy(&mut backup, &mut output)?;
            output.flush()
        });
        std::fs::remove_file(&file).map_err(failed)?;
        copied.map_err(failed)?;
    } else {
        eprintln!("Saved {}", file.display());
    }
    eprintln!(
        "It holds no messages, but summaries, decisions, tasks, the action log, and the exact\n\
         content of actions that wait or were done, such as posts. Keep it private."
    );
    Ok(())
}

fn restore(config: &Config, file: &Path, discard: bool) -> Result<()> {
    let mut input: Box<dyn Read> = if file == Path::new("-") {
        Box::new(std::io::stdin().lock())
    } else {
        // A name alone means a file in the backups folder.
        let file = match file.parent() {
            Some(folder) if folder == Path::new("") && !file.exists() => {
                config.data_dir.join("backups").join(file)
            }
            _ => file.to_owned(),
        };
        Box::new(std::fs::File::open(file).map_err(|error| {
            Error::new(ErrorKind::NotFound, "opening the backup")
                .told("Dobby can't open that file. Backups are in /data/backups.")
                .caused_by(error)
        })?)
    };
    let _lock = DataLock::take(&config.data_dir)?;
    let database = config.database();
    if database.exists() && !discard {
        let saved = new_backup(config)?;
        let store = Store::open(&database);
        let made = store.and_then(|store| run::block_on(store.backup(&saved)).flatten());
        made.map_err(|error| {
            error.told(
                "The data that is there now can't be backed up, so nothing was changed. To lose it, \
                 add --discard-current.",
            )
        })?;
        eprintln!("Saved what was there as {}", saved.display());
    }
    Store::restore(&mut input, &database)?;
    eprintln!(
        "Restored. Approval cards from before no longer work. Start Dobby: docker compose up -d"
    );
    Ok(())
}
