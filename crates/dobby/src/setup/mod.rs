//! `dobby setup`: asks for each value, tries it for real, and saves it at once. Run again, it goes on
//! where it stopped, or changes one value.

pub mod console;
mod files;
pub mod live;

use crate::{
    config::{
        COMPOSIO_API_KEY, Config, ConfigError, DASHBOARD_ACCESS_ID, DASHBOARD_ACCESS_SECRET,
        DASHBOARD_TOKEN, DISCORD_TOKEN, LUMA_API_KEY, MODEL_API_KEY,
    },
    lock,
};
use console::Console;
use dobby_app::agent::Thinking;
use dobby_core::{Error, ErrorKind, ExposeSecret, Result, SecretString};
use files::SettingEdit;
use live::{Access, Bot, Checked, Live, Problem, Server};
use std::path::{Path, PathBuf};

const OTHER_TOKEN: (&str, &str) = ("new", "to give another bot token");
const NO_OFFICER_TO_TRY: &str = "No active officer has their Discord account in the dashboard yet, so \
     Dobby could only try reading. Run doctor once someone has added theirs.";
#[derive(Clone, Copy, Debug, PartialEq, Eq, clap::ValueEnum)]
pub enum Step {
    /// The bot's token.
    Discord,
    /// The Discord server Dobby works in.
    Server,
    /// The language model's address, key and name.
    Model,
    /// The officer dashboard's address and tokens.
    Dashboard,
    /// The address of Dobby's own page.
    Page,
    Composio,
    Luma,
}

impl Step {
    const ALL: [Self; 7] = [
        Self::Discord,
        Self::Server,
        Self::Model,
        Self::Dashboard,
        Self::Page,
        Self::Composio,
        Self::Luma,
    ];

    const fn title(self) -> &'static str {
        match self {
            Self::Discord => "Discord bot",
            Self::Server => "Discord server",
            Self::Model => "Language model",
            Self::Dashboard => "Officer dashboard",
            Self::Page => "Dobby's page",
            Self::Composio => "Composio (optional)",
            Self::Luma => "Luma (optional)",
        }
    }

    fn is_set(self, config: &Config) -> bool {
        let secret = |name| config.secrets.is_set(name);
        match self {
            Self::Discord => secret(DISCORD_TOKEN),
            Self::Server => config.discord.guild_id.is_some(),
            Self::Model => {
                let model = &config.model;
                model.base_url.is_some() && model.name.is_some() && secret(MODEL_API_KEY)
            }
            Self::Dashboard => config.dashboard.url.is_some() && secret(DASHBOARD_TOKEN),
            Self::Page => config.site.url.is_some(),
            Self::Composio => secret(COMPOSIO_API_KEY),
            Self::Luma => secret(LUMA_API_KEY),
        }
    }
}

/// `only` changes one value. Otherwise it asks for all that is missing.
pub async fn run(file: &Path, only: Option<Step>, console: &mut Console<'_>) -> Result<()> {
    let config = open(file, console)?;
    let live = Live::new(&config)?;
    let mut setup = Setup { file: file.to_owned(), config, live, console };
    if let Some(step) = only {
        setup.step(step).await?;
        return setup.say_how_to_start();
    }
    setup.console.say(
        "This connects Dobby to Discord, a language model and the officer dashboard.\n\
         Each value is saved as soon as it works. You can stop with Ctrl+C and run setup again.",
    )?;
    for (index, step) in Step::ALL.into_iter().enumerate() {
        setup.console.say(&format!("\n{} of {}: {}", index + 1, Step::ALL.len(), step.title()))?;
        if step.is_set(&setup.config) {
            setup.look_again(step).await?;
        } else {
            setup.step(step).await?;
        }
    }
    setup.change_more().await?;
    setup.say_how_to_start()
}

/// Reads what is there, and gets what is broken out of the way.
fn open(file: &Path, console: &mut Console<'_>) -> Result<Config> {
    if !file.exists() {
        files::edit_settings(file, &[])?;
    }
    loop {
        let error = match Config::load(Some(file)) {
            Ok(config) => return Ok(config),
            Err(error) => error,
        };
        console.say(&format!("There is a problem: {error}."))?;
        let failed = |error| Error::internal("moving a broken file").caused_by(error);
        match error {
            ConfigError::Invalid { .. } => {
                let old = unused_name(file);
                let name = old.file_name().unwrap_or_default().display();
                let question = format!("Start with new settings? The old file is kept as {name}");
                if !console.agree(&question)? {
                    return Err(Error::new(ErrorKind::NotConfigured, "reading the settings")
                        .told("Nothing was changed. Correct that line, and run setup again."));
                }
                std::fs::rename(file, old).map_err(failed)?;
                files::edit_settings(file, &[])?;
            }
            ConfigError::EmptySecret(name) => {
                let path = Config::settings(Some(file)).ok().and_then(|c| c.secret_file(name));
                let path = path.ok_or(Error::internal("finding a secret's file"))?;
                std::fs::remove_file(path).map_err(failed)?;
                console.say("The empty file was removed.")?;
            }
            ConfigError::Unreadable(_) | ConfigError::UnreadableSecret(_) => {
                return Err(Error::new(ErrorKind::NotConfigured, "reading the settings")
                    .told("Correct that, and run setup again."));
            }
        }
    }
}

/// Beside the file. An earlier broken one may hold the only copy of a setting.
fn unused_name(file: &Path) -> PathBuf {
    let name = |number: u32| {
        let mut name = file.as_os_str().to_owned();
        name.push(".broken");
        if number > 1 {
            name.push(format!("-{number}"));
        }
        PathBuf::from(name)
    };
    (1..u32::MAX).map(name).find(|name| !name.exists()).unwrap_or_else(|| name(1))
}

/// What to do with an optional value that is already there.
enum Existing {
    Keep,
    Change,
    Remove,
}

struct Setup<'a, 'b> {
    file: PathBuf,
    config: Config,
    live: Live,
    console: &'a mut Console<'b>,
}

impl Setup<'_, '_> {
    async fn step(&mut self, step: Step) -> Result<()> {
        match step {
            Step::Discord => self.discord().await,
            Step::Server => self.server().await,
            Step::Model => self.model().await,
            Step::Dashboard => self.dashboard().await,
            Step::Page => self.page(),
            Step::Composio => self.composio().await,
            Step::Luma => self.luma().await,
        }
    }

    async fn change_more(&mut self) -> Result<()> {
        let titles = Step::ALL.map(|step| step.title().to_owned());
        loop {
            self.console.say("\nThat was everything. Is there something you want to change?")?;
            let question = "Type its number, or press Enter to finish";
            match self.console.choose(question, &titles, true)? {
                Some(index) => self.step(Step::ALL[index]).await?,
                None => return Ok(()),
            }
        }
    }

    fn say_how_to_start(&mut self) -> Result<()> {
        self.console.say(if lock::is_running(&self.config.data_dir) {
            "\nSaved. Dobby is running with the old values. Restart it:\n  docker compose restart"
        } else {
            "\nSaved. Start Dobby, then let it check itself:\n  docker compose up -d\n  \
             docker compose run --rm dobby doctor"
        })
    }

    fn save(
        &mut self,
        secrets: &[(&str, &SecretString)],
        settings: &[SettingEdit<'_>],
    ) -> Result<()> {
        for (name, secret) in secrets {
            let file = self.config.secret_file(name);
            let file = file.ok_or(Error::internal("finding a secret's file"))?;
            files::write_secret(&file, secret)?;
        }
        if !settings.is_empty() {
            files::edit_settings(&self.file, settings)?;
        }
        self.config = Config::load(Some(&self.file))
            .map_err(|_| Error::internal("reading the settings that were just saved"))?;
        Ok(())
    }

    async fn discord(&mut self) -> Result<()> {
        self.console.say(
            "Dobby needs a bot account of its own:\n  \
             1. Open https://discord.com/developers/applications and sign in.\n  \
             2. Press New Application and name it Dobby. If there already is one, open it.\n  \
             3. Open Bot on the left. Turn on Message Content Intent and save.\n  \
             4. On the same page, press Reset Token and copy the token.",
        )?;
        loop {
            let token = self.secret("Bot token")?;
            let bot = match self.live.bot(&token).await {
                Ok(bot) => bot,
                Err(problem) if self.keeps_anyway(&problem)? => {
                    return self.save(&[(DISCORD_TOKEN, &token)], &[]);
                }
                Err(_) => continue,
            };
            self.save(&[(DISCORD_TOKEN, &token)], &[])?;
            self.console.say(&format!("Works: this is the bot \"{}\".", bot.name))?;
            if self.wait_for_intent(&token, bot.reads_messages).await? {
                return Ok(());
            }
        }
    }

    /// `false` when it takes another token.
    async fn wait_for_intent(&mut self, token: &SecretString, mut is_on: bool) -> Result<bool> {
        while !is_on {
            self.console.say(
                "Message Content Intent is still off, so Dobby couldn't read messages. Turn it on \
                 under Bot at https://discord.com/developers/applications, and save.",
            )?;
            if self.types("Press Enter when it is on", OTHER_TOKEN)? {
                return Ok(false);
            }
            match self.live.bot(token).await {
                Ok(bot) => is_on = bot.reads_messages,
                Err(problem) => {
                    self.tell(&problem)?;
                    if problem.refused {
                        return Ok(false);
                    }
                }
            }
        }
        Ok(true)
    }

    /// What was set in an earlier run, which may have stopped before everything was right.
    async fn look_again(&mut self, step: Step) -> Result<()> {
        let token = match (step, self.config.secrets.get(DISCORD_TOKEN)) {
            (Step::Discord | Step::Server, Some(token)) => token.clone(),
            _ => return self.console.say("Already set."),
        };
        let (bot, servers) = match self.bot_and_servers(&token).await {
            Ok(found) => found,
            Err(problem) => {
                self.tell(&problem)?;
                return if problem.refused {
                    self.discord().await
                } else {
                    self.console.say("Already set, but not checked now.")
                };
            }
        };
        if step == Step::Discord {
            if !bot.reads_messages && !self.wait_for_intent(&token, false).await? {
                return self.discord().await;
            }
            return self.console.say("Already set.");
        }
        let chosen = self.config.discord.guild_id;
        match servers.into_iter().find(|server| Some(server.id) == chosen) {
            Some(server) => {
                self.console.say(&format!("Already set: \"{}\".", server.name))?;
                self.wait_for_permissions(&token, server, &live::invite(bot.id)).await
            }
            None => {
                self.console.say("The bot is no longer in the server that was chosen.")?;
                self.server().await
            }
        }
    }

    async fn bot_and_servers(&self, token: &SecretString) -> Checked<(Bot, Vec<Server>)> {
        let bot = self.live.bot(token).await?;
        Ok((bot, self.live.servers(token).await?))
    }

    async fn server(&mut self) -> Result<()> {
        let mut was_asked = false;
        loop {
            let Some(token) = self.config.secrets.get(DISCORD_TOKEN).cloned() else {
                return self.console.say("Set up the Discord bot first.");
            };
            let (bot, mut servers) = match self.bot_and_servers(&token).await {
                Ok(found) => found,
                Err(problem) => {
                    self.tell(&problem)?;
                    if problem.refused || self.types("Press Enter to try again", OTHER_TOKEN)? {
                        self.discord().await?;
                    }
                    continue;
                }
            };
            let invite = live::invite(bot.id);
            if servers.is_empty() && was_asked {
                self.console.say("The bot isn't in any server yet.")?;
            }
            let Some(index) = self.choose_server(&servers)? else {
                was_asked = true;
                self.console.say(&format!(
                    "Add the bot to Dobby's server: open this link, choose the server and press \
                     Authorize.\n  {invite}\nYou need the Manage Server permission there."
                ))?;
                if self.types("Press Enter when the bot is in the server", OTHER_TOKEN)? {
                    self.discord().await?;
                }
                continue;
            };
            let server = servers.swap_remove(index);
            self.save(&[], &[("discord", "guild_id", Some(&server.id.to_string()))])?;
            self.console.say(&format!("Works: Dobby's server is \"{}\".", server.name))?;
            return self.wait_for_permissions(&token, server, &invite).await;
        }
    }

    /// `None` when it is in none of these.
    fn choose_server(&mut self, servers: &[Server]) -> Result<Option<usize>> {
        match servers {
            [] => Ok(None),
            [only] => {
                let question = format!("Is \"{}\" Dobby's server?", only.name);
                Ok(self.console.confirm(&question)?.then_some(0))
            }
            _ => {
                let names = servers.iter().map(|server| server.name.clone());
                let names: Vec<_> = names.chain(["Another server".to_owned()]).collect();
                self.console.say("Which server is Dobby's?")?;
                let index = self.console.choose("Number", &names, false)?;
                Ok(index.filter(|index| *index < servers.len()))
            }
        }
    }

    async fn wait_for_permissions(
        &mut self,
        token: &SecretString,
        mut server: Server,
        invite: &str,
    ) -> Result<()> {
        while !server.missing.is_empty() {
            self.console.say(&format!(
                "Dobby still needs these permissions there: {}.\nOpen this link to add them:\n  \
                 {invite}",
                server.missing.join(", ")
            ))?;
            if self.types("Press Enter to check again", ("skip", "to go on without them"))? {
                return Ok(());
            }
            match self.live.servers(token).await {
                Ok(servers) => match servers.into_iter().find(|now| now.id == server.id) {
                    Some(now) => server = now,
                    None => self.console.say("The bot is no longer in that server.")?,
                },
                Err(problem) => self.tell(&problem)?,
            }
        }
        Ok(())
    }

    async fn model(&mut self) -> Result<()> {
        self.console.say(
            "Dobby thinks with a language model behind an OpenAI-compatible address. Ask a maintainer \
             for the club's address and key.",
        )?;
        let mut known = None;
        loop {
            let mut address = match known.take() {
                Some(address) => address,
                None => self.address("Model address", true)?,
            };
            let Some(key) = self.secret_or_back("Model key")? else { continue };
            self.console.say("Asking the model. If it is asleep, this takes a few minutes…")?;
            let mut found = self.live.models(&address, &key).await;
            if found.as_ref().is_err_and(|problem| problem.refused) && !address.ends_with("/v1") {
                let longer = format!("{address}/v1");
                let second = self.live.models(&longer, &key).await;
                // Any other answer means that the model is there, for example with a wrong key.
                if second != Err(live::no_model()) {
                    (address, found) = (longer, second);
                }
            }
            let answers = found.is_ok();
            let name = match found {
                Ok(models) => match &models[..] {
                    [] => self.required("The model's name")?,
                    [only] => only.clone(),
                    _ => {
                        self.console.say("Which model should Dobby use?")?;
                        let index = self.console.choose("Number", &models, false)?;
                        models[index.unwrap_or_default()].clone()
                    }
                },
                Err(problem) if self.keeps_anyway(&problem)? => {
                    self.required("The model's name")?
                }
                Err(problem) => {
                    known = problem.blames_the_key().then_some(address);
                    continue;
                }
            };
            // The person here can seldom change the endpoint, so what it lacks doesn't stop them.
            let thinking = if answers {
                let (thinking, works) = self.live.fit_model(&address, &key, &name).await;
                if let Err(problem) = works
                    && !self.keeps_anyway(&problem)?
                {
                    continue;
                }
                thinking
            } else {
                Thinking::Off
            };
            let thinking = match thinking {
                Thinking::Off => None,
                Thinking::On => Some("on"),
                Thinking::Never => Some("never"),
            };
            let settings = [
                ("model", "base_url", Some(&*address)),
                ("model", "name", Some(&*name)),
                ("model", "thinking", thinking),
            ];
            self.save(&[(MODEL_API_KEY, &key)], &settings)?;
            return self.console.say(&format!("Saved: Dobby uses \"{name}\"."));
        }
    }

    async fn dashboard(&mut self) -> Result<()> {
        self.console.say(
            "Dobby gets people, events and requests from the officer dashboard. A dashboard admin makes \
             the token: one for Dobby, with all three dobby permissions and no end date. Best an admin who \
             stays and doesn't approve purchases: they can't approve those made through Dobby.",
        )?;
        let mut known = None;
        loop {
            let (address, access) = match known.take() {
                Some(known) => known,
                None => match self.way_to_dashboard()? {
                    Some(way) => way,
                    None => continue,
                },
            };
            let Some(token) = self.secret_or_back("Dashboard token")? else { continue };
            let found = self.live.officers(&address, access.as_ref(), &token).await;
            let key = match found {
                Ok(officers) => {
                    let (active, s) =
                        (officers.active, if officers.active == 1 { "" } else { "s" });
                    self.console.say(&format!("Works: it lists {active} active officer{s}."))?;
                    if !officers.tried_all {
                        self.console.say(NO_OFFICER_TO_TRY)?;
                    }
                    let key = self.live.sign_in_key(&address, access.as_ref(), &token).await;
                    key.map_err(Some)
                }
                Err(problem) if self.keeps_anyway(&problem)? => Err(None),
                Err(problem) => {
                    known = problem.blames_the_key().then_some((address, access));
                    continue;
                }
            };
            let key = match key {
                Ok(Some(key)) => Some(key),
                Ok(None) => {
                    self.console.say(
                        "The dashboard can't open Dobby's page yet. After its next update, run setup \
                         again and choose Officer dashboard.",
                    )?;
                    None
                }
                Err(problem) => {
                    if let Some(problem) = problem {
                        self.tell(&problem)?;
                    }
                    // The same dashboard still has the same key.
                    let old = &self.config.dashboard;
                    let is_same = old.url.as_deref() == Some(&*address);
                    let key = old.sign_in_key.clone().filter(|_| is_same);
                    if key.is_none() {
                        self.console.say(
                            "Dobby's page needs a key from the dashboard. When the dashboard \
                             answers, run setup dashboard again.",
                        )?;
                    }
                    key
                }
            };
            self.save_access(access.as_ref())?;
            let settings = [
                ("dashboard", "url", Some(&*address)),
                ("dashboard", "sign_in_key", key.as_deref()),
            ];
            return self.save(&[(DASHBOARD_TOKEN, &token)], &settings);
        }
    }

    /// Its address, and the service token if it is behind Cloudflare Access. `None` to start again.
    fn way_to_dashboard(&mut self) -> Result<Option<(String, Option<Access>)>> {
        let address = self.address("Dashboard address", false)?;
        let behind =
            "Is the dashboard behind Cloudflare Access? If you don't know, ask who set it up";
        if !self.console.agree(behind)? {
            return Ok(Some((address, None)));
        }
        self.console.say("Dobby then needs the client ID and secret of a service token.")?;
        let Some(id) = self.secret_or_back("Client ID")? else { return Ok(None) };
        let Some(secret) = self.secret_or_back("Client secret")? else { return Ok(None) };
        Ok(Some((address, Some(Access { id, secret }))))
    }

    /// Without Cloudflare Access, an earlier service token must not be sent any more.
    fn save_access(&mut self, access: Option<&Access>) -> Result<()> {
        if let Some(access) = access {
            let secrets =
                [(DASHBOARD_ACCESS_ID, &access.id), (DASHBOARD_ACCESS_SECRET, &access.secret)];
            return self.save(&secrets, &[]);
        }
        self.remove(DASHBOARD_ACCESS_ID)?;
        self.remove(DASHBOARD_ACCESS_SECRET)
    }

    fn remove(&self, name: &str) -> Result<()> {
        if let Some(file) = self.config.secret_file(name)
            && let Err(error) = std::fs::remove_file(file)
            && error.kind() != std::io::ErrorKind::NotFound
        {
            return Err(Error::internal("removing a secret's file").caused_by(error));
        }
        Ok(())
    }

    fn existing(&mut self, is_set: bool) -> Result<Existing> {
        if !is_set {
            return Ok(Existing::Change);
        }
        self.console.say("There already is one.")?;
        let options = ["Keep it", "Change it", "Remove it"].map(str::to_owned);
        Ok(match self.console.choose("Number", &options, false)? {
            Some(1) => Existing::Change,
            Some(2) => Existing::Remove,
            _ => Existing::Keep,
        })
    }

    /// Whether the key stays or goes as it is, so that there is no new one to ask for.
    fn is_settled(&mut self, name: &str) -> Result<bool> {
        match self.existing(self.config.secrets.is_set(name))? {
            Existing::Change => return Ok(false),
            Existing::Keep => self.console.say("Nothing was changed.")?,
            Existing::Remove => {
                self.remove(name)?;
                self.save(&[], &[])?;
                self.console.say("Removed.")?;
            }
        }
        Ok(true)
    }

    fn page(&mut self) -> Result<()> {
        self.console.say(
            "Dobby has a page for its settings and for recording meetings. It needs an HTTPS address, \
             best a subdomain next to the dashboard's. docs/install.md shows how to make one.\n\
             Without it, press Enter: Dobby answers, but remembers no channel until it has a page.",
        )?;
        match self.existing(self.config.site.url.is_some())? {
            Existing::Change => {}
            Existing::Keep => return self.console.say("Nothing was changed."),
            Existing::Remove => {
                self.save(&[], &[("site", "url", None)])?;
                return self.console.say("Removed.");
            }
        }
        let Some(address) = self.optional_address("Address of Dobby's page")? else {
            return self.console.say("Nothing was changed.");
        };
        self.save(&[], &[("site", "url", Some(&address))])?;
        self.console.say("Saved. doctor checks it once Dobby runs.")
    }

    async fn composio(&mut self) -> Result<()> {
        self.console.say(
            "Composio connects Notion, Google Drive, Instagram and LinkedIn. Its key is in the project's \
             settings at https://dashboard.composio.dev. Press Enter if you don't use it.",
        )?;
        if self.is_settled(COMPOSIO_API_KEY)? {
            return Ok(());
        }
        while let Some(key) = self.optional_secret("Composio key")? {
            let checked = self.live.composio(&key).await;
            if self.keeps(COMPOSIO_API_KEY, &key, checked)? {
                return Ok(());
            }
        }
        self.console.say("Nothing was changed.")
    }

    async fn luma(&mut self) -> Result<()> {
        self.console.say(
            "Luma is for what the dashboard doesn't know about events there. Keys are at \
             https://luma.com/calendar/manage/api-keys. Press Enter if you don't use it.",
        )?;
        if self.is_settled(LUMA_API_KEY)? {
            return Ok(());
        }
        while let Some(key) = self.optional_secret("Luma key")? {
            let checked = self.live.luma(&key).await;
            if self.keeps(LUMA_API_KEY, &key, checked)? {
                return Ok(());
            }
        }
        self.console.say("Nothing was changed.")
    }

    fn keeps(&mut self, name: &str, key: &SecretString, checked: Checked<()>) -> Result<bool> {
        if let Err(problem) = &checked
            && !self.keeps_anyway(problem)?
        {
            return Ok(false);
        }
        self.save(&[(name, key)], &[])?;
        self.console.say(if checked.is_ok() { "Works." } else { "Saved." })?;
        Ok(true)
    }

    fn tell(&mut self, problem: &Problem) -> Result<()> {
        self.console.say(&format!("{}. {}", problem.what, problem.fix))
    }

    /// Says what is wrong. A value that may still be right can be saved without the check.
    fn keeps_anyway(&mut self, problem: &Problem) -> Result<bool> {
        self.tell(problem)?;
        Ok(!problem.refused && self.console.agree("Save it anyway, without a check?")?)
    }

    /// Asks to press Enter, and returns whether they typed the word instead.
    fn types(&mut self, question: &str, (word, purpose): (&str, &str)) -> Result<bool> {
        let answer = self.console.ask(&format!("{question}, or type {word} {purpose}"))?;
        Ok(answer.eq_ignore_ascii_case(word))
    }

    /// `None` to correct what was typed before it.
    fn secret_or_back(&mut self, question: &str) -> Result<Option<SecretString>> {
        self.optional_secret(&format!("{question}, or press Enter to go back to the address"))
    }

    fn required(&mut self, question: &str) -> Result<String> {
        loop {
            let answer = self.console.ask(question)?;
            if !answer.is_empty() {
                return Ok(answer);
            }
        }
    }

    fn secret(&mut self, question: &str) -> Result<SecretString> {
        loop {
            if let Some(secret) = self.optional_secret(question)? {
                return Ok(secret);
            }
            self.console.say("Dobby needs this one.")?;
        }
    }

    fn optional_secret(&mut self, question: &str) -> Result<Option<SecretString>> {
        loop {
            let secret = self.console.ask_secret(question)?;
            let text = secret.expose_secret();
            if text.is_empty() {
                return Ok(None);
            }
            // Anything else can't be sent, and is a sign that too much was copied.
            if text.bytes().all(|byte| byte.is_ascii_graphic()) {
                return Ok(Some(secret));
            }
            self.console
                .say("That has a space or an unusual character in it. Copy only the value.")?;
        }
    }

    fn address(&mut self, question: &str, keep_path: bool) -> Result<String> {
        loop {
            let answer = self.required(question)?;
            match live::address(&answer, keep_path) {
                Ok(address) => {
                    if live::is_local(&address) {
                        self.console.say(
                            "In Dobby's container, that address leads to the container itself. Give \
                             the one that other computers use.",
                        )?;
                    }
                    return Ok(address);
                }
                Err(why) => self.console.say(why)?,
            }
        }
    }

    fn optional_address(&mut self, question: &str) -> Result<Option<String>> {
        loop {
            let answer = self.console.ask(question)?;
            if answer.is_empty() {
                return Ok(None);
            }
            match live::address(&answer, false) {
                Ok(address) => return Ok(Some(address)),
                Err(why) => self.console.say(why)?,
            }
        }
    }
}

#[cfg(test)]
mod tests;
