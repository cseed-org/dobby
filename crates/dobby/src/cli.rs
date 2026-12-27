//! The commands. Only this module prints; everything else logs.
#![allow(clippy::print_stdout, clippy::print_stderr)]

use crate::{
    config::{Config, ConfigError, SECRET_FILES},
    health::{self, Probe},
    logging, run,
};
use clap::{Parser, Subcommand};
use dobby_core::{Error, Result};
use dobby_store::Store;
use std::{path::PathBuf, process::ExitCode};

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
    /// Connect Dobby to Discord, the model and the dashboard.
    Setup,
    /// Say what is wrong with this installation and how to fix it.
    Doctor,
    /// Copy the database to a new file. Dobby can keep running.
    Backup {
        /// Where to. Without it, a file named after the time, in `backups` in the data folder.
        file: Option<PathBuf>,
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
        Command::Setup => {
            eprintln!("dobby setup is not built yet. Until then, write the settings by hand.");
            ExitCode::FAILURE
        }
        Command::Doctor => match load() {
            Ok(config) => doctor(&config),
            Err(error) => {
                println!("broken   settings: {error}");
                ExitCode::FAILURE
            }
        },
        Command::Backup { file } => with(load(), |config| report(backup(config, file))),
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
        Err(error) => fail(&error),
    }
}

fn fail(error: &dyn std::fmt::Display) -> ExitCode {
    eprintln!("dobby: {error}");
    ExitCode::FAILURE
}

/// Says what is set, never to what.
fn doctor(config: &Config) -> ExitCode {
    let mark = |is_set: bool| if is_set { "set    " } else { "missing" };
    println!("{}  Discord server (discord.guild_id)", mark(config.discord.guild_id.is_some()));
    println!("{}  model address (model.base_url)", mark(config.model.base_url.is_some()));
    println!("{}  model name (model.name)", mark(config.model.name.is_some()));
    println!("{}  dashboard address (dashboard.url)", mark(config.dashboard.url.is_some()));
    println!("{}  Dobby's page (site.url)", mark(config.site.url.is_some()));
    println!(
        "{}  sign-in key (dashboard.sign_in_key)",
        mark(config.dashboard.sign_in_key.is_some())
    );
    for (name, what, _) in SECRET_FILES {
        println!("{}  {what} ({name})", mark(config.secrets.is_set(name)));
    }
    for what in config.simulated() {
        println!("WARNING  {what}: for tests only");
    }
    println!("\nLive checks are not built yet: these values were read, not tried.");
    ExitCode::SUCCESS
}

fn backup(config: &Config, file: Option<PathBuf>) -> Result<()> {
    let file = match file {
        Some(file) => file,
        None => {
            let folder = config.data_dir.join("backups");
            std::fs::create_dir_all(&folder)
                .map_err(|error| Error::internal("creating the backups folder").caused_by(error))?;
            let time = config.clock()?.now().strftime("%Y%m%d-%H%M%S");
            folder.join(format!("dobby-{time}.sqlite3"))
        }
    };
    let store = Store::open(&config.database())?;
    run::block_on(store.backup(&file))??;
    println!("Saved {}", file.display());
    println!(
        "It holds no messages, but summaries, decisions, tasks, the action log, and the exact"
    );
    println!("content of actions that wait or were done, such as posts. Keep it private.");
    Ok(())
}
