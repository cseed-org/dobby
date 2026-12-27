//! Discord, through twilight: the live connection in [`gateway`], requests in [`client`].

mod access;
mod client;
mod error;
mod gateway;
mod interactions;
mod not_built;
mod render;

use crate::config::{Config, DISCORD_TOKEN, DiscordConfig};
use client::Rest;
use dobby_app::{App, http::private_address};
use dobby_core::{
    Error, ErrorKind, ExposeSecret, Result, SecretString, clock::Clock, ids::GuildId,
    ports::Discord,
};
use std::sync::Arc;
use tokio::sync::watch;
use twilight_http::Client;
use twilight_model::{
    application::{command::Command, interaction::InteractionContextType},
    id::{Id, marker::ApplicationMarker},
};

/// What the live connection needs.
struct Connection {
    http: Arc<Client>,
    rest: Rest,
    guild: GuildId,
    token: SecretString,
    gateway_url: Option<String>,
}

impl Connection {
    /// `None` until both the token and the server are set.
    fn new(config: &Config) -> Result<Option<Self>> {
        let (token, guild) = (config.secrets.get(DISCORD_TOKEN), config.discord.guild_id);
        let (Some(token), Some(guild)) = (token, guild) else { return Ok(None) };
        let DiscordConfig { api_url, gateway_url, .. } = &config.discord;
        let (clock, gateway_url) = (config.clock()?, gateway_url.clone());
        Self::to(token.clone(), guild, clock, api_url.as_deref(), gateway_url).map(Some)
    }

    /// The addresses are Discord's own unless they are given.
    fn to(
        token: SecretString,
        guild: GuildId,
        clock: Arc<dyn Clock>,
        api_url: Option<&str>,
        gateway_url: Option<String>,
    ) -> Result<Self> {
        let wrong = |what| Error::new(ErrorKind::InvalidInput, what);
        let mut http = Client::builder().token(token.expose_secret().to_owned());
        let mut origin = None;
        if let Some(address) = api_url {
            let url = private_address("reading discord.api_url", address)?;
            let host = url.host_str().ok_or(wrong("reading discord.api_url"))?;
            let host = url.port().map_or(host.to_owned(), |port| format!("{host}:{port}"));
            http = http.proxy(host, url.scheme() == "http");
            origin = Some(url);
        }
        if let Some(address) = &gateway_url {
            // The library panics on an address it can't read.
            private_address("reading discord.gateway_url", address)?;
        }
        let http = Arc::new(http.build());
        let rest = Rest::new(Arc::clone(&http), guild, clock, origin)?;
        Ok(Self { http, rest, guild, token, gateway_url })
    }

    fn token(&self) -> String {
        self.token.expose_secret().to_owned()
    }

    /// Discord shows a server's own commands only there, so these are for everywhere, limited to
    /// servers and DMs with Dobby.
    async fn register(
        &self,
        application: Id<ApplicationMarker>,
        mut commands: Vec<Command>,
    ) -> Result<()> {
        let guild = Id::new_checked(self.guild.get());
        let guild = guild.ok_or(Error::new(ErrorKind::InvalidInput, "reading the server's ID"))?;
        for command in &mut commands {
            command.contexts =
                Some(vec![InteractionContextType::Guild, InteractionContextType::BotDm]);
        }
        let interaction = self.http.interaction(application);
        let request = interaction.set_global_commands(&commands);
        error::list("registering the commands", request).await?;
        // An earlier program may have left some for the server, which would show twice.
        let request = interaction.set_guild_commands(guild, &[]);
        error::list("removing the server's old commands", request).await.map(drop)
    }
}

/// For what Dobby asks and sends. Needs a running Tokio runtime.
pub fn connect(config: &Config) -> Result<Arc<dyn Discord>> {
    Ok(match Connection::new(config)? {
        Some(connection) => Arc::new(connection.rest),
        None => Arc::new(not_built::NotBuilt),
    })
}

/// Hears and answers people until `stop` turns true.
pub async fn run(config: &Config, app: &Arc<App>, stop: watch::Receiver<bool>) -> Result<()> {
    let Some(connection) = Connection::new(config)? else {
        tracing::warn!(
            "Discord is not set up, so Dobby answers nobody. Run docker compose run --rm dobby setup, \
             then docker compose restart"
        );
        return Ok(());
    };
    gateway::run(Arc::new(connection), Arc::clone(app), stop).await;
    Ok(())
}

#[cfg(test)]
mod tests;
