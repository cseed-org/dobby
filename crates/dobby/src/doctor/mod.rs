//! `dobby doctor`: tries every part, and says in one line each what is wrong and how to fix it. Never
//! says to what a setting is set.

mod speech;
pub mod swap;

use crate::{
    clock,
    config::{
        COMPOSIO_API_KEY, Config, DASHBOARD_ACCESS_ID, DASHBOARD_ACCESS_SECRET, DASHBOARD_TOKEN,
        DISCORD_TOKEN, LUMA_API_KEY, SECRET_FILES, TUNNEL_TOKEN,
    },
    disk::Space,
    lock::{self, InUse},
    setup::live::{Access, Endpoint, Live, Outsiders, Problem},
    speech::is_installed,
};
use dobby_app::{
    agent::Provider, app::ACCESS_POLICY, dashboard::status::KNOWN,
    features::confirmations::APPROVALS_CHANNEL,
};
use dobby_core::{Result, SecretString};
use dobby_store::Store;
use std::{path::Path, time::Duration};
use swap::Swap;

#[derive(Clone, Copy, Debug, PartialEq, Eq, clap::ValueEnum)]
pub enum Check {
    Settings,
    Running,
    Files,
    Database,
    Disk,
    Swap,
    Speech,
    Clock,
    Discord,
    Model,
    Dashboard,
    Tunnel,
    Page,
    Approvals,
    Composio,
    Luma,
}

impl Check {
    pub const ALL: [Self; 16] = [
        Self::Settings,
        Self::Running,
        Self::Files,
        Self::Database,
        Self::Disk,
        Self::Swap,
        Self::Speech,
        Self::Clock,
        Self::Discord,
        Self::Model,
        Self::Dashboard,
        Self::Tunnel,
        Self::Page,
        Self::Approvals,
        Self::Composio,
        Self::Luma,
    ];

    pub const fn about(self) -> &'static str {
        match self {
            Self::Settings => "dobby.toml can be read, and nothing in it is for tests only",
            Self::Running => "Dobby runs, and with the settings as they are now",
            Self::Files => "only Dobby can read its secrets",
            Self::Database => "the database is whole",
            Self::Disk => "the disk has space left",
            Self::Swap => "memory never goes to a disk, where a recording could stay",
            Self::Speech => {
                "Dobby can record in person, tried with a made-up sound. By name, it also reads the whole model"
            }
            Self::Clock => "this machine's clock is right, compared with Discord's",
            Self::Discord => "the bot's token, its intents, its server and its permissions",
            Self::Model => {
                "the language model can do what Dobby asks of it. This wakes one that is asleep"
            }
            Self::Dashboard => "the officer dashboard accepts Dobby and can open its page",
            Self::Tunnel => "the tunnel beside Dobby, if there is one, is connected to Cloudflare",
            Self::Page => "Dobby's page answers at its public address",
            Self::Approvals => {
                "a channel is chosen where a second officer approves posts and more, and one can be for officers only"
            }
            Self::Composio => "the Composio key, if there is one",
            Self::Luma => "the Luma key, if there is one",
        }
    }

    pub fn name(self) -> String {
        format!("{self:?}").to_lowercase()
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Finding {
    Good(String),
    /// Optional, and not set.
    Unused(&'static str),
    /// Dobby works, but not all of it.
    Warning(String),
    Broken(String),
}

impl Finding {
    pub fn line(&self, check: Check) -> String {
        let (mark, text) = match self {
            Self::Good(text) => ("ok", &**text),
            Self::Unused(text) => ("unused", *text),
            Self::Warning(text) => ("WARNING", &**text),
            Self::Broken(text) => ("BROKEN", &**text),
        };
        format!("{mark:<8} {:<10} {text}", check.name())
    }
}

fn broken(what: &str, fix: &str) -> Finding {
    Finding::Broken(format!("{what}. Fix: {fix}"))
}

fn warning(what: &str, fix: &str) -> Finding {
    Finding::Warning(format!("{what}. Fix: {fix}"))
}

fn from_problem(problem: &Problem) -> Finding {
    broken(&problem.what, problem.fix)
}

const NOT_SET_UP: &str = "./dobby setup";

/// `is_asked`: this is the only check that someone wants.
pub async fn examine(check: Check, config: &Config, live: &Live, is_asked: bool) -> Vec<Finding> {
    let finding = match check {
        Check::Speech => return speech::look(config, is_asked).await,
        Check::Settings => settings(config),
        Check::Running => running(config),
        Check::Files => files(config),
        Check::Database => database(config).await,
        Check::Disk => space(Space::in_folder(&config.data_dir)),
        Check::Swap => judge(&swap::look(Path::new("/proc"), Path::new("/sys"))),
        Check::Clock => right_time(config, live).await,
        Check::Discord => discord(config, live).await,
        Check::Model => model(config, live).await,
        Check::Dashboard => dashboard(config, live).await,
        Check::Tunnel => tunnel(config, live).await,
        Check::Page => page(config, live).await,
        Check::Approvals => approvals(config, live).await,
        Check::Composio => {
            let Some(key) = config.secrets.get(COMPOSIO_API_KEY) else {
                return vec![Finding::Unused("no key, so no Notion, Drive, Instagram or LinkedIn")];
            };
            optional(live.composio(key).await)
        }
        Check::Luma => {
            let Some(key) = config.secrets.get(LUMA_API_KEY) else {
                return vec![Finding::Unused("no key")];
            };
            optional(live.luma(key).await)
        }
    };
    vec![finding]
}

fn optional(checked: std::result::Result<(), Problem>) -> Finding {
    match checked {
        Ok(()) => Finding::Good("the key works".into()),
        Err(problem) => from_problem(&problem),
    }
}

fn settings(config: &Config) -> Finding {
    match &config.simulated()[..] {
        [] => Finding::Good("dobby.toml can be read".into()),
        simulated => warning(
            &format!("for tests only: {}", simulated.join(", ")),
            "remove these settings from dobby.toml",
        ),
    }
}

fn running(config: &Config) -> Finding {
    match lock::settings_in_use(config) {
        InUse::These => Finding::Good("with the settings as they are now".into()),
        InUse::Older => broken(
            "Dobby still runs with the settings from before the last change",
            "./dobby restart",
        ),
        InUse::Nothing if config.secrets.is_set(DISCORD_TOKEN) => {
            warning("Dobby isn't running", "./dobby start")
        }
        InUse::Nothing => Finding::Unused("not started. Run setup first"),
    }
}

fn files(config: &Config) -> Finding {
    let mut open = Vec::new();
    for (name, what, _) in SECRET_FILES {
        let Some(file) = config.secret_file(name).filter(|_| config.secrets.is_set(name)) else {
            continue;
        };
        if is_open_to_others(&file) {
            open.push(what);
        }
    }
    if !open.is_empty() {
        return broken(
            &format!("other users of this machine can read the {}", open.join(", ")),
            "run setup and give these values again, best new ones",
        );
    }
    let set = SECRET_FILES.iter().filter(|(name, ..)| config.secrets.is_set(name)).count();
    Finding::Good(format!("{set} secrets, readable by Dobby only"))
}

#[cfg(unix)]
fn is_open_to_others(file: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    // One that can't be asked about was read a moment ago, so it doesn't count as safe.
    std::fs::metadata(file).map_or(true, |data| data.permissions().mode() & 0o077 != 0)
}

#[cfg(not(unix))]
fn is_open_to_others(_: &Path) -> bool {
    false
}

async fn database(config: &Config) -> Finding {
    let file = config.database();
    if !file.exists() {
        return Finding::Good("not there yet: Dobby makes it at its first start".into());
    }
    // Reads every page, which takes a moment.
    let checked = tokio::task::spawn_blocking(move || Store::check(&file)).await;
    match checked {
        Ok(Ok(_)) => Finding::Good("whole".into()),
        _ => broken(
            "the database is damaged, or from a newer Dobby",
            "if you went back a version: docs/install.md#go-back-a-version. Otherwise restore a \
             backup: docs/configuration.md#backups",
        ),
    }
}

async fn approvals(config: &Config, live: &Live) -> Finding {
    let file = config.database();
    let (chosen, policy) = if file.exists() {
        (Store::setting_in(&file, &APPROVALS_CHANNEL), Store::setting_in(&file, &ACCESS_POLICY))
    } else {
        (Ok(None), Ok(None))
    };
    // Before anyone is an officer there is nothing to compare, and the Discord check names what is
    // missing for asking.
    if let Ok(Some(policy)) = policy
        && let officers = policy.officers()
        && !officers.is_empty()
        && let (Some(token), Some(guild)) =
            (config.secrets.get(DISCORD_TOKEN), config.discord.guild_id)
    {
        match live.outsiders(token, guild, &officers).await {
            Ok(Outsiders { owner: false, administrators: false }) => {}
            Ok(outsiders) => return not_all_officers(outsiders),
            Err(_) => {
                return warning(
                    "Dobby can't tell who sees every channel",
                    "./dobby doctor discord",
                );
            }
        }
    }
    match chosen {
        Ok(Some(Some(_))) => Finding::Good("a channel is chosen".into()),
        Ok(_) => warning(
            "no channel is chosen, so what a second officer has to approve, such as posts, can be asked for only where nobody but officers reads",
            "an admin chooses one under Approvals on Dobby's page",
        ),
        Err(_) => {
            warning("Dobby can't tell whether a channel is chosen", "./dobby doctor database")
        }
    }
}

/// Names nobody, and no role.
fn not_all_officers(outsiders: Outsiders) -> Finding {
    const OWNER: &str = "the server's owner has no officer role";
    const ADMINISTRATORS: &str = "a role with the Administrator permission isn't an officer role";
    const FOR_OWNER: &str = "give the owner an officer role in Discord";
    const FOR_ADMINISTRATORS: &str = "take the permission from that role, or make it Officer or higher on Dobby's page, which gives \
         everyone who has it officer access in Dobby";
    let (who, fix) = match outsiders {
        Outsiders { owner: true, administrators: true } => (
            format!("{OWNER}, and {ADMINISTRATORS}"),
            format!("{FOR_OWNER}. For the other, {FOR_ADMINISTRATORS}"),
        ),
        Outsiders { owner: true, .. } => (OWNER.to_owned(), FOR_OWNER.to_owned()),
        Outsiders { .. } => (ADMINISTRATORS.to_owned(), FOR_ADMINISTRATORS.to_owned()),
    };
    let what = format!("{who}. They see every channel, so none counts as for officers only");
    warning(&what, &fix)
}

fn space(space: Space) -> Finding {
    let fix = "delete what you don't need on this machine, for example with docker image prune";
    let shortage = space.shortage().unwrap_or_default();
    match space {
        Space::Unknown => {
            warning("Dobby can't tell how much space is left", "check that its data folder exists")
        }
        Space::AlmostNone(_) => broken(&shortage, fix),
        Space::Low(_) => warning(&shortage, fix),
        Space::Enough(left) => Finding::Good(format!("{} GB left", left / 1024)),
    }
}

fn judge(swap: &Swap) -> Finding {
    match swap.problem() {
        Some(problem) => broken(problem, swap::FIX),
        None if *swap == Swap::Off => Finding::Good("off".into()),
        None => Finding::Good("only compressed memory, never a disk".into()),
    }
}

async fn right_time(config: &Config, live: &Live) -> Finding {
    let Some(token) = config.secrets.get(DISCORD_TOKEN) else {
        return Finding::Unused("not compared: that needs the bot token");
    };
    match live.clock_ahead(token).await {
        Ok(ahead) => match clock::wrong(ahead) {
            None => Finding::Good("right".into()),
            Some(what) => broken(&what, "docs/install.md#the-clock"),
        },
        // `discord` says why. With a clock that is far off, no secure connection works either.
        Err(_) => warning(
            "Dobby can't compare it, because Discord gave no answer",
            "see discord below. If timedatectl shows a wrong date: docs/install.md#the-clock",
        ),
    }
}

async fn discord(config: &Config, live: &Live) -> Finding {
    let Some(token) = config.secrets.get(DISCORD_TOKEN) else {
        return broken("no bot token", NOT_SET_UP);
    };
    let bot = match live.bot(token).await {
        Ok(bot) => bot,
        Err(problem) => return from_problem(&problem),
    };
    if !bot.reads_messages {
        return broken(
            "Message Content Intent is off, so Dobby can't read messages",
            "turn it on under Bot at https://discord.com/developers/applications",
        );
    }
    let servers = match live.servers(token).await {
        Ok(servers) => servers,
        Err(problem) => return from_problem(&problem),
    };
    let Some(guild) = config.discord.guild_id else {
        return broken("no server chosen", NOT_SET_UP);
    };
    match servers.iter().find(|server| server.id == guild) {
        None => broken(
            "the bot is not in its server",
            "./dobby setup server, which shows the link to add it",
        ),
        Some(server) if !server.missing.is_empty() => broken(
            &format!("missing permissions in the server: {}", server.missing.join(", ")),
            "./dobby setup server, which shows the link to add them",
        ),
        Some(_) => Finding::Good("signed in, in its server, with every permission".into()),
    }
}

async fn model(config: &Config, live: &Live) -> Finding {
    let provider = config.model.provider;
    let key = config.secrets.model_key(provider);
    let (Some(address), Some(name), Some(key)) = (config.model.address(), &config.model.name, key)
    else {
        return broken("not set up", NOT_SET_UP);
    };
    let endpoint = Endpoint { provider, address: address.trim_end_matches('/'), key };
    match live.models(endpoint).await {
        // The other providers also take names that they don't list.
        Ok(models)
            if provider != Provider::Compatible
                || models.all.is_empty()
                || models.all.contains(name) => {}
        Ok(_) => return broken("it answers, but doesn't have the chosen model", NOT_SET_UP),
        Err(problem) => return from_problem(&problem),
    }
    match live.try_model(endpoint, name, config.model.thinking).await {
        Ok(()) => Finding::Good("answers, with tools and in the form Dobby needs".into()),
        Err(problem) => from_problem(&problem),
    }
}

/// `None` without Cloudflare Access.
fn access(config: &Config) -> Option<Access> {
    let secret = |name| config.secrets.get(name).cloned();
    let (id, secret): (Option<SecretString>, _) =
        (secret(DASHBOARD_ACCESS_ID), secret(DASHBOARD_ACCESS_SECRET));
    Some(Access { id: id?, secret: secret? })
}

async fn dashboard(config: &Config, live: &Live) -> Finding {
    let (Some(address), Some(token)) = (&config.dashboard.url, config.secrets.get(DASHBOARD_TOKEN))
    else {
        return broken("not set up", NOT_SET_UP);
    };
    let (address, access) = (address.trim_end_matches('/'), access(config));
    let officers = match live.officers(address, access.as_ref(), token).await {
        Ok(officers) => officers,
        Err(problem) => return from_problem(&problem),
    };
    let update = "update the dashboard, then run setup and choose Officer dashboard";
    match live.sign_in_key(address, access.as_ref(), token).await {
        Ok(Some(key))
            if config.dashboard.sign_in_key.as_ref() == Some(&key) && !officers.tried_all =>
        {
            warning(
                "it accepts Dobby, but no active officer has a Discord account there, so not every \
                 permission of the token could be tried",
                "officers add Discord to their dashboard profile",
            )
        }
        Ok(Some(key)) if config.dashboard.sign_in_key.as_ref() == Some(&key) => {
            match key_end(config) {
                Some(end) => warning(
                    &format!(
                        "Dobby's key ends on {end}, as the dashboard said when Dobby last ran"
                    ),
                    "ask a dashboard admin for a new one, run setup, choose Officer dashboard and restart Dobby",
                ),
                None => Finding::Good("accepts Dobby and can open its page".into()),
            }
        }
        Ok(Some(_)) => broken(
            "it signs officers in with another key than the one Dobby knows",
            "run setup and choose Officer dashboard",
        ),
        Ok(None) => warning("it accepts Dobby, but can't open Dobby's page", update),
        Err(problem) => from_problem(&problem),
    }
}

/// The day on which the key ends, if that is soon.
fn key_end(config: &Config) -> Option<String> {
    let file = config.database();
    let known = if file.exists() { Store::setting_in(&file, &KNOWN).ok()? } else { None };
    let end = known?.ends_soon(config.clock().ok()?.now())?;
    Some(end.strftime("%b %-d, %Y").to_string())
}

async fn tunnel(config: &Config, live: &Live) -> Finding {
    // It starts together with Dobby, and needs some seconds.
    const TRIES: usize = 5;
    const PAUSE: Duration = if cfg!(test) { Duration::ZERO } else { Duration::from_secs(3) };
    if !config.secrets.is_set(TUNNEL_TOKEN) {
        return Finding::Unused("none beside Dobby");
    }
    let mut found = live.tunnel().await;
    for _ in 1..TRIES {
        if found.is_ok() {
            break;
        }
        tokio::time::sleep(PAUSE).await;
        found = live.tunnel().await;
    }
    match found {
        Ok(()) => Finding::Good("connected to Cloudflare".into()),
        Err(problem) => from_problem(&problem),
    }
}

async fn page(config: &Config, live: &Live) -> Finding {
    let Some(address) = &config.site.url else {
        return warning(
            "no address, so nobody can change settings or record",
            "run setup and choose Dobby's page",
        );
    };
    match live.page(address.trim_end_matches('/')).await {
        Ok(()) => Finding::Good("answers at its public address".into()),
        Err(problem) if config.secrets.is_set(TUNNEL_TOKEN) && !problem.refused => broken(
            &problem.what,
            "if the tunnel is ok, its published application in Cloudflare needs this address and the \
             Service URL http://dobby:8080: docs/install.md#give-dobbys-page-an-address",
        ),
        Err(problem) => from_problem(&problem),
    }
}

/// Prints the lines of each check, and returns whether nothing is broken.
pub async fn run(checks: &[Check], config: &Config, mut print: impl FnMut(String)) -> Result<bool> {
    let live = Live::new(config)?;
    let mut is_healthy = true;
    for check in checks {
        if *check == Check::Model && config.model.address().is_some() {
            print(match config.model.provider {
                Provider::Compatible => {
                    "Asking the model. If it is asleep, this takes a few minutes…".into()
                }
                Provider::OpenAi | Provider::Anthropic => "Asking the model…".into(),
            });
        }
        if *check == Check::Speech && is_installed(&config.data_dir) {
            print("Trying the speech model with a made-up sound…".into());
        }
        for finding in examine(*check, config, &live, checks.len() == 1).await {
            is_healthy &= !matches!(finding, Finding::Broken(_));
            print(finding.line(*check));
        }
    }
    Ok(is_healthy)
}

#[cfg(test)]
mod tests;
