//! Settings from a TOML file, and secrets from files named by `*_FILE` variables. Errors name the
//! setting or line, never a value.

use dobby_app::{
    agent::{Provider, Thinking},
    clock::{FileClock, SystemClock},
};
use dobby_core::{SecretString, clock::Clock, ids::GuildId};
use serde::Deserialize;
use std::{
    collections::BTreeMap,
    fmt,
    net::SocketAddr,
    path::{Path, PathBuf},
    sync::Arc,
};

pub const DEFAULT_FILE: &str = "/data/dobby.toml";

pub const DISCORD_TOKEN: &str = "DISCORD_TOKEN_FILE";
pub const DASHBOARD_TOKEN: &str = "DASHBOARD_TOKEN_FILE";
/// The dashboard is behind Cloudflare Access: these two go into the headers `CF-Access-Client-Id` and
/// `CF-Access-Client-Secret`. Without them, send neither.
pub const DASHBOARD_ACCESS_ID: &str = "DASHBOARD_ACCESS_CLIENT_ID_FILE";
pub const DASHBOARD_ACCESS_SECRET: &str = "DASHBOARD_ACCESS_CLIENT_SECRET_FILE";
pub const COMPOSIO_API_KEY: &str = "COMPOSIO_API_KEY_FILE";
pub const LUMA_API_KEY: &str = "LUMA_API_KEY_FILE";
/// For the tunnel beside Dobby, which reads the file itself. Dobby never sends it anywhere.
pub const TUNNEL_TOKEN: &str = "TUNNEL_TOKEN_FILE";

/// The variables that name a secret's file, what the secret is, and the file's name in the data
/// folder's `secrets` when the variable is not set.
pub const SECRET_FILES: [(&str, &str, &str); 10] = [
    (DISCORD_TOKEN, "Discord bot token", "discord-token"),
    model_key(Provider::Compatible, "model key"),
    model_key(Provider::OpenAi, "OpenAI key"),
    model_key(Provider::Anthropic, "Anthropic key"),
    (DASHBOARD_TOKEN, "dashboard token", "dashboard-token"),
    (DASHBOARD_ACCESS_ID, "Cloudflare Access client ID", "dashboard-access-client-id"),
    (DASHBOARD_ACCESS_SECRET, "Cloudflare Access client secret", "dashboard-access-client-secret"),
    (COMPOSIO_API_KEY, "Composio key", "composio-api-key"),
    (LUMA_API_KEY, "Luma key", "luma-api-key"),
    (TUNNEL_TOKEN, "tunnel's token", "tunnel-token"),
];

const fn model_key(
    provider: Provider,
    what: &'static str,
) -> (&'static str, &'static str, &'static str) {
    (provider.key_variable(), what, provider.key_file())
}

#[derive(Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    /// Holds the database.
    pub data_dir: PathBuf,
    /// Where the site and the health checks listen.
    pub listen: SocketAddr,
    pub discord: DiscordConfig,
    pub model: ModelConfig,
    pub dashboard: DashboardConfig,
    pub connectors: ConnectorsConfig,
    pub site: SiteConfig,
    pub simulation: SimulationConfig,
    #[serde(skip)]
    pub secrets: Secrets,
    /// When the files that all this came from were last changed. Compared, never read as a time: the
    /// clock may have been wrong.
    #[serde(skip)]
    pub changed: String,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct DiscordConfig {
    pub guild_id: Option<GuildId>,
    /// In place of Discord's own addresses, for tests.
    pub api_url: Option<String>,
    pub gateway_url: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ModelConfig {
    /// `compatible`, `openai` or `anthropic`.
    pub provider: Provider,
    /// Of the OpenAI-compatible API, for example `https://model.example.org/v1`. The other providers
    /// have an address that can't be changed here.
    pub base_url: Option<String>,
    /// In place of OpenAI's or Anthropic's own address, for tests.
    pub api_url: Option<String>,
    pub name: Option<String>,
    /// `off`, `on` or `never`, see `docs/configuration.md`.
    pub thinking: Thinking,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct DashboardConfig {
    /// Where officers open it, for example `https://dashboard.example.org`.
    pub url: Option<String>,
    /// The public half of the key (Ed25519) with which the dashboard signs its sign-in codes for
    /// Dobby's page. It only checks codes and can't make one, so it is not a secret.
    pub sign_in_key: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SiteConfig {
    /// Where officers open Dobby's page, for example `https://dobby.example.org`.
    pub url: Option<String>,
    /// In place of the tunnel in `compose.yaml`, for tests.
    pub tunnel_url: Option<String>,
}

/// In place of the services' own addresses, for tests.
#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ConnectorsConfig {
    pub composio_url: Option<String>,
    pub luma_url: Option<String>,
}

/// For tests only. `dobby run` and `dobby doctor` warn when anything here is set.
#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SimulationConfig {
    /// Holds the time, such as `2026-12-26T12:00:00Z`; Dobby follows it instead of the real one.
    pub clock_file: Option<PathBuf>,
    /// Makes `dobby run` panic with this text in one of its tasks, to test that no log has it.
    pub panic: Option<String>,
}

impl ModelConfig {
    /// Where the questions go. Only an OpenAI-compatible server can lack one.
    pub fn address(&self) -> Option<&str> {
        match self.provider.address() {
            Some(own) => Some(self.api_url.as_deref().unwrap_or(own)),
            None => self.base_url.as_deref(),
        }
    }
}

/// By variable name.
#[derive(Debug, Default)]
pub struct Secrets(BTreeMap<&'static str, SecretString>);

impl Default for Config {
    fn default() -> Self {
        Self {
            data_dir: "/data".into(),
            listen: SocketAddr::from(([0, 0, 0, 0], 8080)),
            discord: DiscordConfig::default(),
            model: ModelConfig::default(),
            dashboard: DashboardConfig::default(),
            connectors: ConnectorsConfig::default(),
            site: SiteConfig::default(),
            simulation: SimulationConfig::default(),
            secrets: Secrets::default(),
            changed: String::new(),
        }
    }
}

impl Config {
    /// Reads `file`, or the default file if it exists, and the secrets the environment points to.
    pub fn load(file: Option<&Path>) -> Result<Self, ConfigError> {
        let mut config = Self::settings(file)?;
        // First, so that a change during the reading counts as one.
        config.changed = config.last_changes(file.unwrap_or(Path::new(DEFAULT_FILE)));
        config.secrets = Secrets::read(config.model.provider, |name| config.secret_file(name))?;
        Ok(config)
    }

    fn last_changes(&self, file: &Path) -> String {
        let secrets = SECRET_FILES.iter().filter_map(|(name, ..)| self.secret_file(name));
        let times = [file.to_owned()].into_iter().chain(secrets).map(|file| {
            let time = std::fs::metadata(file).and_then(|data| data.modified()).ok();
            let time = time.and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok());
            time.map_or_else(|| "-".to_owned(), |time| time.as_nanos().to_string())
        });
        times.collect::<Vec<_>>().join(" ")
    }

    /// The same without the secrets.
    pub fn settings(file: Option<&Path>) -> Result<Self, ConfigError> {
        let path = file.unwrap_or(Path::new(DEFAULT_FILE));
        match std::fs::read_to_string(path) {
            Ok(text) => Self::parse(&text),
            Err(error) if file.is_none() && error.kind() == std::io::ErrorKind::NotFound => {
                Ok(Self::default())
            }
            Err(_) => Err(ConfigError::Unreadable(path.to_owned())),
        }
    }

    fn parse(text: &str) -> Result<Self, ConfigError> {
        toml::from_str(text).map_err(|error| {
            // The error's own text quotes the line, which may hold a pasted secret.
            let start = error.span().map_or(0, |span| span.start);
            let before = text.as_bytes().iter().take(start);
            ConfigError::Invalid { line: before.filter(|byte| **byte == b'\n').count() + 1 }
        })
    }

    pub fn clock(&self) -> dobby_core::Result<Arc<dyn Clock>> {
        Ok(match &self.simulation.clock_file {
            Some(file) => Arc::new(FileClock::open(file.clone())?),
            None => Arc::new(SystemClock),
        })
    }

    /// What is not the real thing. Empty in every real installation.
    pub fn simulated(&self) -> Vec<&'static str> {
        [
            (self.simulation.clock_file.is_some(), "the time is simulated"),
            (self.simulation.panic.is_some(), "a bug is simulated"),
            (self.discord.api_url.is_some(), "Discord's API is at another address"),
            (self.discord.gateway_url.is_some(), "Discord's gateway is at another address"),
            (self.model.api_url.is_some(), "the model's provider is at another address"),
            (self.connectors.composio_url.is_some(), "Composio is at another address"),
            (self.connectors.luma_url.is_some(), "Luma is at another address"),
            (self.site.tunnel_url.is_some(), "the tunnel is at another address"),
        ]
        .into_iter()
        .filter_map(|(is_set, what)| is_set.then_some(what))
        .collect()
    }

    /// Where a test sees up to when all scheduled work is done.
    pub fn idle_file(&self) -> Option<PathBuf> {
        self.simulation.clock_file.as_ref().map(|file| file.with_extension("idle"))
    }

    /// Where the secret of this variable is, or will be once `setup` wrote it.
    pub fn secret_file(&self, name: &str) -> Option<PathBuf> {
        let (_, _, file) = SECRET_FILES.iter().find(|(known, ..)| *known == name)?;
        let named = std::env::var_os(name).map(PathBuf::from);
        Some(named.unwrap_or_else(|| self.data_dir.join("secrets").join(file)))
    }

    pub fn database(&self) -> PathBuf {
        self.data_dir.join("dobby.sqlite3")
    }
}

impl Secrets {
    /// A file that does not exist yet leaves its secret unset. So does a broken one with the key of a
    /// model provider other than `provider`: Dobby doesn't need it.
    fn read(
        provider: Provider,
        file: impl Fn(&str) -> Option<PathBuf>,
    ) -> Result<Self, ConfigError> {
        let is_unused = |name: &str| {
            [Provider::Compatible, Provider::OpenAi, Provider::Anthropic]
                .into_iter()
                .any(|other| other != provider && other.key_variable() == name)
        };
        let mut secrets = BTreeMap::new();
        for (name, ..) in SECRET_FILES {
            let Some(path) = file(name) else { continue };
            let problem = match std::fs::read_to_string(path) {
                Ok(text) if text.trim().is_empty() => ConfigError::EmptySecret(name),
                Ok(text) => {
                    secrets.insert(name, SecretString::from(text.trim()));
                    continue;
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
                Err(_) => ConfigError::UnreadableSecret(name),
            };
            if !is_unused(name) {
                return Err(problem);
            }
            tracing::warn!(%problem, "ignored the key of a model provider that isn't used");
        }
        Ok(Self(secrets))
    }

    /// The key for this provider, and never one for another.
    pub fn model_key(&self, provider: Provider) -> Option<&SecretString> {
        self.get(provider.key_variable())
    }

    /// The secret from the file that `name` points to, one of [`SECRET_FILES`]. Expose it only where
    /// it is sent.
    pub fn get(&self, name: &str) -> Option<&SecretString> {
        self.0.get(name)
    }

    pub fn is_set(&self, name: &str) -> bool {
        self.0.contains_key(name)
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum ConfigError {
    Unreadable(PathBuf),
    Invalid { line: usize },
    EmptySecret(&'static str),
    UnreadableSecret(&'static str),
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unreadable(path) => write!(f, "can't read the settings file {}", path.display()),
            Self::Invalid { line } => write!(
                f,
                "line {line} of the settings file has an unknown setting or a value of the wrong kind"
            ),
            Self::EmptySecret(name) => write!(f, "the file that {name} names is empty"),
            Self::UnreadableSecret(name) => {
                write!(f, "can't read the file that {name} names: check its owner and permissions")
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dobby_core::ExposeSecret;

    #[test]
    fn a_short_file_keeps_the_other_defaults() {
        let config = Config::parse("[discord]\nguild_id = \"42\"\n").unwrap();
        assert_eq!(config.discord.guild_id, Some(GuildId::new(42)));
        assert_eq!(config.database(), Path::new("/data").join("dobby.sqlite3"));
        assert_eq!(config.model.thinking, Thinking::Off);
        let config = Config::parse("[model]\nthinking = \"never\"").unwrap();
        assert_eq!(config.model.thinking, Thinking::Never);
    }

    #[test]
    fn only_a_compatible_server_has_an_address_of_its_own() {
        let model = |text: &str| Config::parse(&format!("[model]\n{text}")).unwrap().model;
        let own = "base_url = 'https://model.example.org/v1'";
        // As every file from before there was a choice.
        assert_eq!(model(own).provider, Provider::Compatible);
        assert_eq!(model(own).address(), Some("https://model.example.org/v1"));
        assert_eq!(model("").address(), None);
        for provider in [Provider::OpenAi, Provider::Anthropic] {
            let model = model(&format!("provider = '{}'\n{own}", provider.setting()));
            assert_eq!((model.provider, model.address()), (provider, provider.address()));
        }
        assert!(Config::parse("[model]\nprovider = 'other'").is_err());
        let moved = Config::parse("[model]\napi_url = 'http://127.0.0.1:1'").unwrap();
        assert_eq!(moved.simulated().len(), 1);
    }

    #[test]
    fn a_secret_without_a_variable_is_looked_for_in_the_data_folder() {
        let folder = tempfile::tempdir().unwrap();
        let config = Config { data_dir: folder.path().to_owned(), ..Config::default() };
        std::fs::create_dir(folder.path().join("secrets")).unwrap();
        for (name, _, file) in SECRET_FILES {
            let path = folder.path().join("secrets").join(file);
            assert_eq!(config.secret_file(name), Some(path.clone()));
            std::fs::write(path, name).unwrap();
        }
        assert_eq!(config.secret_file("OTHER_FILE"), None);
        let secrets = Secrets::read(Provider::Compatible, |name| config.secret_file(name)).unwrap();
        for (name, ..) in SECRET_FILES {
            assert_eq!(secrets.get(name).unwrap().expose_secret(), name);
        }
    }

    #[test]
    fn errors_say_where_and_never_what() {
        for text in ["\n[model]\ntoken = \"synthetic-secret\"", "\n\nlisten = \"synthetic-secret\""]
        {
            let error = Config::parse(text).unwrap_err();
            assert_eq!(error, ConfigError::Invalid { line: 3 });
            assert!(!format!("{error} {error:?}").contains("synthetic"));
        }
        let missing = Config::load(Some(Path::new("no-such-file.toml")));
        assert!(matches!(missing, Err(ConfigError::Unreadable(_))));
    }

    #[test]
    fn secrets_come_from_files_and_stay_hidden() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("token");
        std::fs::write(&file, "synthetic-token\n").unwrap();
        let variable = |name: &str| match name {
            "DISCORD_TOKEN_FILE" => Some(file.clone()),
            "LUMA_API_KEY_FILE" => Some(folder.path().join("not-there")),
            _ => None,
        };
        let secrets = Secrets::read(Provider::Compatible, variable).unwrap();
        assert_eq!(secrets.get("DISCORD_TOKEN_FILE").unwrap().expose_secret(), "synthetic-token");
        assert!(!secrets.is_set("LUMA_API_KEY_FILE") && !secrets.is_set("MODEL_API_KEY_FILE"));
        assert!(!format!("{secrets:?}").contains("synthetic"));

        std::fs::write(&file, " \n").unwrap();
        assert_eq!(
            Secrets::read(Provider::Compatible, variable).unwrap_err(),
            ConfigError::EmptySecret("DISCORD_TOKEN_FILE")
        );
    }

    #[test]
    fn a_broken_key_of_a_provider_that_is_not_used_stops_nothing() {
        let folder = tempfile::tempdir().unwrap();
        let empty = folder.path().join("empty");
        std::fs::write(&empty, "\n").unwrap();
        for provider in [Provider::Compatible, Provider::OpenAi, Provider::Anthropic] {
            let name = provider.key_variable();
            for (path, problem) in [
                (empty.clone(), ConfigError::EmptySecret(name)),
                // A folder can't be read as a file.
                (folder.path().to_owned(), ConfigError::UnreadableSecret(name)),
            ] {
                let file = |asked: &str| (asked == name).then(|| path.clone());
                for used in [Provider::Compatible, Provider::OpenAi, Provider::Anthropic] {
                    match Secrets::read(used, file) {
                        Ok(secrets) => assert!(used != provider && !secrets.is_set(name)),
                        Err(error) => assert_eq!((used, &error), (provider, &problem)),
                    }
                }
            }
        }
    }
}
