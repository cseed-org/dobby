//! `dobby restore`: puts a backup in the place of the database. Channels that were turned off since
//! the backup come back only when someone says so.
#![allow(clippy::print_stderr)]

use crate::{
    backups,
    config::{Config, DISCORD_TOKEN},
    lock::DataLock,
    run::block_on,
    setup::{console::Console, live::Live},
};
use dobby_core::{Error, ErrorKind, Result, ids::ChannelId};
use dobby_store::Store;
use std::{
    collections::{BTreeMap, BTreeSet},
    io::{IsTerminal, Read},
    path::Path,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, clap::ValueEnum)]
pub enum Channels {
    /// Remember them again, with their summaries and decisions.
    Remember,
    /// Leave them off, and remove from the restored data what was made from them.
    Forget,
}

pub fn run(
    config: &Config,
    file: &Path,
    discard_current: bool,
    channels: Option<Channels>,
) -> Result<()> {
    let _lock = DataLock::take(&config.data_dir)?;
    let database = config.database();
    let restore = Store::prepare_restore(&mut *open(config, file)?, &database)?;
    let now = config.clock()?.now();

    let current = if database.exists() && !discard_current {
        block_on(async { Store::open(&database)?.channels().remembered().await })?
            .map_err(unusable)?
    } else {
        BTreeMap::new()
    };
    let mut returning = block_on(restore.remembered())??;
    returning.retain(|channel| !current.contains_key(channel));
    let remembers = returning.is_empty() || choose(config, &returning, channels)?;

    if database.exists() && !discard_current {
        let saved = backups::new_file(config)?;
        block_on(async { Store::open(&database)?.backup(&saved).await })?.map_err(unusable)?;
        eprintln!("Saved what was there as {}", saved.display());
    }
    let forget = if remembers { BTreeSet::new() } else { returning };
    block_on(restore.finish(forget, now))??;
    // Not the one just restored: someone may want to do it again with another answer.
    if let Err(error) = backups::remove_old(config, file.file_name()) {
        eprintln!("dobby: {error}");
    }
    eprintln!(
        "Restored. Approval cards from before no longer work. Start Dobby: docker compose up -d"
    );
    Ok(())
}

fn unusable(error: Error) -> Error {
    error.told(
        "The data that is there now can't be read, so nothing was changed. To lose it, add \
         --discard-current.",
    )
}

fn open(config: &Config, file: &Path) -> Result<Box<dyn Read>> {
    if file == Path::new("-") {
        return Ok(Box::new(std::io::stdin().lock()));
    }
    // A name alone means a file in the backups folder.
    let is_name = file.parent() == Some(Path::new(""));
    let in_backups = config.data_dir.join("backups").join(file);
    let file = if is_name && in_backups.exists() { &in_backups } else { file };
    let file = std::fs::File::open(file).map_err(|error| {
        for name in backups::names(config, ".sqlite3") {
            eprintln!("  {name}");
        }
        Error::new(ErrorKind::NotFound, "opening the backup")
            .told(
                "Dobby can't open that file. The backups it has are listed above, the newest last.",
            )
            .caused_by(error)
    })?;
    Ok(Box::new(file))
}

/// Shows the channels, and returns whether Dobby should remember them again.
fn choose(
    config: &Config,
    returning: &BTreeSet<ChannelId>,
    chosen: Option<Channels>,
) -> Result<bool> {
    let names = block_on(names(config))??;
    eprintln!("These channels are off now, and on in the backup:");
    for channel in returning {
        match names.get(channel) {
            Some(name) => eprintln!("  #{name}"),
            None => eprintln!("  the channel with the ID {channel}"),
        }
    }
    if let Some(chosen) = chosen {
        return Ok(chosen == Channels::Remember);
    }
    let input = std::io::stdin();
    if !input.is_terminal() {
        return Err(Error::new(ErrorKind::InvalidInput, "asking about channels").told(
            "Nothing was changed. Say what to do with these channels: add --channels remember, or \
             --channels forget.",
        ));
    }
    let (mut input, mut output) = (std::io::BufReader::new(input), std::io::stderr());
    let mut console = Console::new(&mut input, &mut output, true);
    console.say("If you say no, what the backup has from them is removed.")?;
    console.agree("Should Dobby read and remember them again?")
}

/// As far as Discord tells. Without an answer, IDs have to do.
async fn names(config: &Config) -> Result<BTreeMap<ChannelId, String>> {
    let live = Live::new(config)?;
    let (Some(token), Some(guild)) = (config.secrets.get(DISCORD_TOKEN), config.discord.guild_id)
    else {
        return Ok(BTreeMap::new());
    };
    Ok(live.channels(token, guild).await.unwrap_or_default())
}
