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
use dobby_core::{Error, ErrorKind, ExposeSecret, Result, SecretString};
use files::SettingEdit;
use live::{Access, Checked, Live, Problem};
use std::path::{Path, PathBuf};

const NO_TOOL_USED: &str = "The model answered without using the tool it was asked to use. Dobby may \
     not be able to look things up: try another model or tool parser.";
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
            setup.console.say("Already set.")?;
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
                let mut old = file.as_os_str().to_owned();
                old.push(".broken");
                if !console
                    .agree("Start with new settings? The old file is kept as dobby.toml.broken")?
                {
                    return Err(Error::new(ErrorKind::NotConfigured, "reading the settings")
                        .told("Nothing was changed. Correct that line, and run setup again."));
                }
                std::fs::rename(file, PathBuf::from(old)).map_err(failed)?;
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
            let mut reads_messages = bot.reads_messages;
            while !reads_messages {
                self.console.say(
                    "Message Content Intent is still off, so Dobby couldn't read messages. Turn it on \
                     under Bot, and save.",
                )?;
                self.console.ask("Press Enter when it is on")?;
                match self.live.bot(&token).await {
                    Ok(bot) => reads_messages = bot.reads_messages,
                    Err(problem) => self.tell(&problem)?,
                }
            }
            return Ok(());
        }
    }

    async fn server(&mut self) -> Result<()> {
        let Some(token) = self.config.secrets.get(DISCORD_TOKEN).cloned() else {
            return self.console.say("Set up the Discord bot first.");
        };
        loop {
            let found = match self.live.bot(&token).await {
                Ok(bot) => self.live.servers(&token).await.map(|servers| (bot, servers)),
                Err(problem) => Err(problem),
            };
            let (bot, mut servers) = match found {
                Ok(found) => found,
                Err(problem) => {
                    self.tell(&problem)?;
                    self.console.ask("Press Enter to try again")?;
                    continue;
                }
            };
            let invite = live::invite(bot.id);
            if servers.is_empty() {
                self.console.say(&format!(
                    "Now add the bot to your server. Open this link, choose the server and press \
                     Authorize:\n  {invite}\nYou need the Manage Server permission there."
                ))?;
                self.console.ask("Press Enter when the bot is in the server")?;
                continue;
            }
            let names: Vec<_> = servers.iter().map(|server| server.name.clone()).collect();
            let index = if names.len() == 1 {
                0
            } else {
                self.console.say("The bot is in more than one server. Which one is Dobby's?")?;
                self.console.choose("Number", &names, false)?.unwrap_or_default()
            };
            let server = servers.swap_remove(index);
            self.save(&[], &[("discord", "guild_id", Some(&server.id.to_string()))])?;
            self.console.say(&format!("Works: Dobby's server is \"{}\".", server.name))?;
            if !server.missing.is_empty() {
                self.console.say(&format!(
                    "Dobby still needs these permissions there: {}.\nOpen this link to add them:\n  \
                     {invite}",
                    server.missing.join(", ")
                ))?;
            }
            return Ok(());
        }
    }

    async fn model(&mut self) -> Result<()> {
        self.console.say(
            "Dobby thinks with a language model behind an OpenAI-compatible address. Ask a maintainer \
             for the club's address and key.",
        )?;
        loop {
            let mut address = self.address("Model address", true)?;
            let key = self.secret("Model key")?;
            self.console.say("Asking the model. If it is asleep, this takes a few minutes…")?;
            let mut found = self.live.models(&address, &key).await;
            if found.as_ref().is_err_and(|problem| problem.refused) && !address.ends_with("/v1") {
                let longer = format!("{address}/v1");
                if let Ok(models) = self.live.models(&longer, &key).await {
                    (address, found) = (longer, Ok(models));
                }
            }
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
                Err(_) => continue,
            };
            match self.live.tools(&address, &key, &name).await {
                Ok(true) => {}
                Ok(false) => self.console.say(NO_TOOL_USED)?,
                // Nothing that was typed here is wrong, so it is kept.
                Err(problem) => self.tell(&problem)?,
            }
            let settings =
                [("model", "base_url", Some(&*address)), ("model", "name", Some(&*name))];
            self.save(&[(MODEL_API_KEY, &key)], &settings)?;
            return self.console.say(&format!("Saved: Dobby uses \"{name}\"."));
        }
    }

    async fn dashboard(&mut self) -> Result<()> {
        self.console.say(
            "Dobby gets people, events and requests from the officer dashboard. A dashboard admin makes \
             the token: one for Dobby, with all three dobby permissions and no end date.",
        )?;
        loop {
            let address = self.address("Dashboard address", false)?;
            let behind =
                "Is the dashboard behind Cloudflare Access? If you don't know, ask who set it up";
            let access = if self.console.agree(behind)? {
                self.console
                    .say("Dobby then needs the client ID and secret of a service token.")?;
                let id = self.secret("Client ID")?;
                Some(Access { id, secret: self.secret("Client secret")? })
            } else {
                None
            };
            let token = self.secret("Dashboard token")?;
            let found = self.live.officers(&address, access.as_ref(), &token).await;
            let key = match found {
                Ok(officers) => {
                    let active = officers.active;
                    self.console.say(&format!("Works: it lists {active} active officers."))?;
                    if !officers.tried_all {
                        self.console.say(NO_OFFICER_TO_TRY)?;
                    }
                    self.live.sign_in_key(&address, access.as_ref(), &token).await
                }
                Err(problem) if self.keeps_anyway(&problem)? => Ok(None),
                Err(_) => continue,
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
                    self.tell(&problem)?;
                    None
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

    /// Without Cloudflare Access, an earlier service token must not be sent any more.
    fn save_access(&mut self, access: Option<&Access>) -> Result<()> {
        if let Some(access) = access {
            let secrets =
                [(DASHBOARD_ACCESS_ID, &access.id), (DASHBOARD_ACCESS_SECRET, &access.secret)];
            return self.save(&secrets, &[]);
        }
        for name in [DASHBOARD_ACCESS_ID, DASHBOARD_ACCESS_SECRET] {
            if let Some(file) = self.config.secret_file(name)
                && let Err(error) = std::fs::remove_file(file)
                && error.kind() != std::io::ErrorKind::NotFound
            {
                return Err(Error::internal("removing a secret's file").caused_by(error));
            }
        }
        Ok(())
    }

    fn page(&mut self) -> Result<()> {
        self.console.say(
            "Dobby has a page for its settings and for recording meetings. It needs an HTTPS address, \
             best a subdomain next to the dashboard's. docs/install.md shows how to make one.\n\
             Without it, press Enter: Dobby works, but nobody can change its settings yet.",
        )?;
        let Some(address) = self.optional_address("Address of Dobby's page")? else {
            return self.console.say("Skipped.");
        };
        self.save(&[], &[("site", "url", Some(&address))])?;
        self.console.say("Saved. doctor checks it once Dobby runs.")
    }

    async fn composio(&mut self) -> Result<()> {
        self.console.say(
            "Composio connects Notion, Google Drive, Instagram and LinkedIn. Its key is in the project's \
             settings at https://dashboard.composio.dev. Press Enter if you don't use it.",
        )?;
        while let Some(key) = self.optional_secret("Composio key")? {
            let checked = self.live.composio(&key).await;
            if self.keeps(COMPOSIO_API_KEY, &key, checked)? {
                return Ok(());
            }
        }
        self.console.say("Skipped.")
    }

    async fn luma(&mut self) -> Result<()> {
        self.console.say(
            "Luma is for what the dashboard doesn't know about events there. Keys are at \
             https://luma.com/calendar/manage/api-keys. Press Enter if you don't use it.",
        )?;
        while let Some(key) = self.optional_secret("Luma key")? {
            let checked = self.live.luma(&key).await;
            if self.keeps(LUMA_API_KEY, &key, checked)? {
                return Ok(());
            }
        }
        self.console.say("Skipped.")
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
                Ok(address) => return Ok(address),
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
