//! Tries each connection for real, for `setup` and `doctor`. What it says never holds a value: neither
//! a secret nor an address.

use crate::{config::Config, web::sign_in::Checker};
use axum::http::Method;
use dobby_app::{
    agent::{self, ModelCheck, ModelClient, Thinking},
    clock::SystemClock,
    http::{Http, is_this_machine, private_address},
};
use dobby_core::{
    Error, ErrorKind, ExposeSecret, Result, SecretString,
    clock::Clock,
    ids::{ChannelId, GuildId, RoleId},
};
use jiff::{SignedDuration, Timestamp};
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    time::Duration,
};
use url::Url;

const NEW_TOKEN: &str = "Ask a dashboard admin whether the token was revoked, and for a new one.";
const FULL_TOKEN: &str =
    "Ask a dashboard admin for a token with all three dobby permissions, and give it to setup.";
const NEW_KEY: &str = "Ask whoever runs the endpoint for a key that works, and run setup again.";
const CHECKING: &str = "checking a connection";
const MODEL: &str = "The model";
const TIME_LIMIT: Duration = Duration::from_secs(20);
const MAX_BYTES: u64 = 4 * 1024 * 1024;

/// What Dobby does in a server, and nothing more.
const PERMISSIONS: [(u64, &str); 6] = [
    (1 << 10, "View Channels"),
    (1 << 11, "Send Messages"),
    (1 << 38, "Send Messages in Threads"),
    (1 << 16, "Read Message History"),
    (1 << 35, "Create Public Threads"),
    (1 << 34, "Manage Threads"),
];
/// Names the officer that a request to the dashboard is for.
const OFFICER: &str = "X-Dobby-Officer";
const ADMINISTRATOR: u64 = 1 << 3;
/// For bots in a hundred servers or more, and for all others.
const MESSAGE_CONTENT: u64 = (1 << 18) | (1 << 19);

/// Why a connection doesn't work, and what to do about it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Problem {
    pub what: String,
    pub fix: &'static str,
    /// The value is certainly wrong. Otherwise the service couldn't be asked, and it may be right.
    pub refused: bool,
}

impl Problem {
    /// The address is right, and another token or key is needed.
    pub fn blames_the_key(&self) -> bool {
        [NEW_TOKEN, FULL_TOKEN, NEW_KEY].contains(&self.fix)
    }
}

pub type Checked<T> = std::result::Result<T, Problem>;

fn refused(what: impl Into<String>, fix: &'static str) -> Problem {
    Problem { what: what.into(), fix, refused: true }
}

fn unsure(what: impl Into<String>, fix: &'static str) -> Problem {
    Problem { what: what.into(), fix, refused: false }
}

#[derive(Debug)]
pub struct Bot {
    pub id: u64,
    pub name: String,
    /// Message Content Intent is on.
    pub reads_messages: bool,
}

#[derive(Debug)]
pub struct Server {
    pub id: GuildId,
    pub name: String,
    /// What Dobby needs there and wasn't given.
    pub missing: Vec<&'static str>,
}

/// Who sees every channel without being an officer. With one of them, no channel is for officers only.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Outsiders {
    /// The server's owner has no officer role.
    pub owner: bool,
    /// Some role with Administrator is not an officer role. Bots' own roles don't count.
    pub administrators: bool,
}

/// The Cloudflare Access service token in front of the dashboard.
#[derive(Clone)]
pub struct Access {
    pub id: SecretString,
    pub secret: SecretString,
}

/// What the dashboard lists.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Officers {
    pub active: usize,
    /// Every permission of the token works. `false` if no officer could be used to try them.
    pub tried_all: bool,
}

pub struct Live {
    http: Http,
    model: Http,
    discord: String,
    composio: String,
    luma: String,
    tunnel: String,
}

struct Answer {
    status: u16,
    date: Option<Timestamp>,
    /// `None` when it isn't JSON.
    body: Option<Value>,
}

impl Answer {
    /// Of the dashboard's own errors.
    fn code(&self) -> Option<&str> {
        self.body.as_ref()?["error"]["code"].as_str()
    }

    fn list(&self, name: &str) -> Option<&Vec<Value>> {
        self.body.as_ref()?.get(name)?.as_array()
    }
}

impl Live {
    pub fn new(config: &Config) -> Result<Self> {
        let or = |url: &Option<String>, default: &str| {
            url.as_deref().unwrap_or(default).trim_end_matches('/').to_owned()
        };
        Ok(Self {
            http: Http::new(TIME_LIMIT)?,
            model: Http::following_results(ModelClient::TIME_LIMIT)?,
            discord: or(&config.discord.api_url, "https://discord.com"),
            composio: or(&config.connectors.composio_url, "https://backend.composio.dev"),
            luma: or(&config.connectors.luma_url, "https://public-api.luma.com"),
            tunnel: or(&config.site.tunnel_url, "http://tunnel:20241"),
        })
    }

    pub async fn bot(&self, token: &SecretString) -> Checked<Bot> {
        let answer = self.discord(token, "applications/@me").await?;
        let body = answer.body.unwrap_or_default();
        let number = |name: &str| body[name].as_str().and_then(|text| text.parse::<u64>().ok());
        let flags = number("flags_new").or(body["flags"].as_u64()).unwrap_or_default();
        Ok(Bot {
            id: number("id").ok_or_else(|| strange("Discord"))?,
            name: readable(&body["name"]),
            reads_messages: flags & MESSAGE_CONTENT != 0,
        })
    }

    /// How far this machine's clock is ahead of Discord's, or behind it when negative. A second or two
    /// mean nothing. It is about the real clock, also in tests.
    pub async fn clock_ahead(&self, token: &SecretString) -> Checked<SignedDuration> {
        let answer = self.discord(token, "gateway").await?;
        let date = answer.date.ok_or_else(|| strange("Discord"))?;
        Ok(SystemClock.now().duration_since(date))
    }

    /// The servers the bot is in.
    pub async fn servers(&self, token: &SecretString) -> Checked<Vec<Server>> {
        let answer = self.discord(token, "users/@me/guilds").await?;
        let Some(Value::Array(servers)) = answer.body else { return Err(strange("Discord")) };
        servers
            .iter()
            .map(|server| {
                let number = |name: &str| server[name].as_str()?.parse::<u64>().ok();
                Some(Server {
                    id: GuildId::new(number("id")?),
                    name: readable(&server["name"]),
                    missing: missing(number("permissions")?),
                })
            })
            .collect::<Option<_>>()
            .ok_or_else(|| strange("Discord"))
    }

    /// The server's channels that the bot can see, by name.
    pub async fn channels(
        &self,
        token: &SecretString,
        guild: GuildId,
    ) -> Checked<BTreeMap<ChannelId, String>> {
        let answer = self.discord(token, &format!("guilds/{guild}/channels")).await?;
        let Some(Value::Array(channels)) = answer.body else { return Err(strange("Discord")) };
        let named = channels.iter().filter_map(|channel| {
            Some((channel["id"].as_str()?.parse().ok()?, readable(&channel["name"])))
        });
        Ok(named.collect())
    }

    /// By the same rule as `Discord::seen_only_by`, which can't list who has a role.
    pub async fn outsiders(
        &self,
        token: &SecretString,
        guild: GuildId,
        officers: &BTreeSet<RoleId>,
    ) -> Checked<Outsiders> {
        let is_officers =
            |id: &Value| id.as_str()?.parse().ok().map(|role| officers.contains(&role));
        let server = self.discord(token, &format!("guilds/{guild}")).await?;
        let server = server.body.unwrap_or_default();
        let (Some(owner), Some(roles)) = (server["owner_id"].as_str(), server["roles"].as_array())
        else {
            return Err(strange("Discord"));
        };
        let mut found = Outsiders::default();
        for role in roles {
            let held = role["permissions"].as_str().and_then(|text| text.parse::<u64>().ok());
            let (Some(held), Some(is_officers)) = (held, is_officers(&role["id"])) else {
                return Err(strange("Discord"));
            };
            let is_a_bots = role["tags"].get("bot_id").is_some();
            found.administrators |= held & ADMINISTRATOR != 0 && !is_officers && !is_a_bots;
        }
        let owner = self.discord(token, &format!("guilds/{guild}/members/{owner}")).await?;
        let owner = owner.body.unwrap_or_default();
        let roles = owner["roles"].as_array().ok_or_else(|| strange("Discord"))?;
        found.owner = !roles.iter().any(|role| is_officers(role) == Some(true));
        Ok(found)
    }

    async fn discord(&self, token: &SecretString, path: &str) -> Checked<Answer> {
        let url = format!("{}/api/v10/{path}", self.discord);
        let token = format!("Bot {}", token.expose_secret());
        let answer = get(&self.http, "Discord", &url, &[("Authorization", &token)]).await?;
        match answer.status {
            200 => Ok(answer),
            401 => Err(refused(
                "Discord doesn't accept the bot token",
                "In the Developer Portal, open Bot, press Reset Token and give setup the new one.",
            )),
            status => Err(failing("Discord", status)),
        }
    }

    /// The names of the models at this address.
    pub async fn models(&self, address: &str, key: &SecretString) -> Checked<Vec<String>> {
        let key = format!("Bearer {}", key.expose_secret());
        let url = format!("{address}/models");
        let answer = get(&self.model, MODEL, &url, &[("Authorization", &key)]).await?;
        match answer.status {
            200 => {
                let models = answer.list("data").ok_or_else(no_model)?;
                Ok(models.iter().map(|model| readable(&model["id"])).collect())
            }
            401 | 403 => Err(refused("The model endpoint doesn't accept the key", NEW_KEY)),
            404 | 405 => Err(no_model()),
            status => Err(failing(MODEL, status)),
        }
    }

    /// Whether the model does all that Dobby asks of it, tried with Dobby's own client.
    pub async fn try_model(
        &self,
        address: &str,
        key: &SecretString,
        name: &str,
        thinking: Thinking,
    ) -> Checked<()> {
        let client =
            ModelClient::new(address, name, key.clone(), thinking, ModelClient::TIME_LIMIT)
                .map_err(|_| no_model())?;
        let lacks = match agent::try_model(&client).await.map_err(|error| no_answer(&error))? {
            ModelCheck::Ready => None,
            ModelCheck::Refused if thinking == Thinking::Off => return Err(refuses_the_switch()),
            ModelCheck::Refused => {
                return Err(unsure(
                    "The model server refuses even a plain question",
                    "Ask whoever runs it to look at the server's log.",
                ));
            }
            ModelCheck::NoTools => Some(unsure(
                "The model answers, but can't use tools",
                "Ask whoever runs it to turn on automatic tool choice (vLLM: \
                     --enable-auto-tool-choice and --tool-call-parser): \
                     docs/configuration.md#the-model",
            )),
            ModelCheck::NoJson => Some(unsure(
                "The model answers, but not in the form that Dobby asks for",
                "Ask whoever runs it for a server that supports response_format with a JSON \
                     schema.",
            )),
            ModelCheck::CutOff if thinking == Thinking::On => {
                return Err(unsure(
                    "The model thinks for so long that its answer is cut off",
                    "Ask whoever runs it to turn thinking off, or use another model.",
                ));
            }
            ModelCheck::CutOff => return Err(thinks()),
        };
        // First what a setting cures: the rest is for whoever runs the model.
        match (client.thinks_unasked().await, lacks) {
            (Ok(true), _) => Err(thinks()),
            (_, Some(lacks)) => Err(lacks),
            (Ok(false), None) => Ok(()),
            (Err(error), None) => Err(no_answer(&error)),
        }
    }

    /// The way to ask that gets furthest with this model, and what is still wrong with it then.
    pub async fn fit_model(
        &self,
        address: &str,
        key: &SecretString,
        name: &str,
    ) -> (Thinking, Checked<()>) {
        let first = self.try_model(address, key, name, Thinking::Off).await;
        let other = match &first {
            Err(problem) if *problem == refuses_the_switch() => Thinking::Never,
            Err(problem) if *problem == thinks() => Thinking::On,
            _ => return (Thinking::Off, first),
        };
        (other, self.try_model(address, key, name, other).await)
    }

    /// Tries Dobby's token with each of its three permissions. Changes nothing.
    pub async fn officers(
        &self,
        address: &str,
        access: Option<&Access>,
        token: &SecretString,
    ) -> Checked<Officers> {
        let answer = self.dashboard(address, access, token, "officers").await?;
        if answer.status == 404 {
            return Err(no_dashboard());
        }
        let officers = answer.list("officers").ok_or_else(no_dashboard)?;
        let active = officers.iter().filter(|officer| officer["active"] != false);
        let mut found = Officers { active: active.clone().count(), tried_all: false };
        // The other two permissions work only for a named officer who finished setting up there.
        for officer in active.filter_map(|officer| officer["discordId"].as_str()).take(20) {
            let headers = [(OFFICER, officer)];
            let ask =
                |method, path| self.ask_dashboard(address, access, token, method, path, &headers);
            let options = ask(Method::GET, "request-options").await?;
            match (options.status, options.code()) {
                (200, _) => {}
                (403, Some("onboarding_required")) => continue,
                (403, Some(_)) => return Err(lacks("dobby:requests")),
                _ => return Err(judge(&options).err().unwrap_or_else(no_dashboard)),
            }
            // Nothing can come of this: every change needs an Idempotency-Key, and a meeting a
            // title. The dashboard looks at the permission first.
            let meeting = ask(Method::POST, "meetings").await?;
            match (meeting.status, meeting.code()) {
                (400, Some(_)) => found.tried_all = true,
                (403, Some(_)) => return Err(lacks("dobby:write")),
                _ => return Err(judge(&meeting).err().unwrap_or_else(no_dashboard)),
            }
            break;
        }
        Ok(found)
    }

    /// The key that checks the dashboard's sign-in codes. `None` from a dashboard without Dobby's page.
    pub async fn sign_in_key(
        &self,
        address: &str,
        access: Option<&Access>,
        token: &SecretString,
    ) -> Checked<Option<String>> {
        let answer = self.dashboard(address, access, token, "sign-in-key").await?;
        if answer.status == 404 {
            return Ok(None);
        }
        let key = answer.body.as_ref().and_then(|body| body["publicKey"].as_str());
        let is_key = |key: &&str| Checker::parse_key(key).is_some();
        key.filter(is_key).map(|key| Some(key.to_owned())).ok_or_else(|| strange("The dashboard"))
    }

    /// Answers with 200 or 404 only.
    async fn dashboard(
        &self,
        address: &str,
        access: Option<&Access>,
        token: &SecretString,
        path: &str,
    ) -> Checked<Answer> {
        let answer = self.ask_dashboard(address, access, token, Method::GET, path, &[]).await?;
        judge(&answer)?;
        Ok(answer)
    }

    async fn ask_dashboard(
        &self,
        address: &str,
        access: Option<&Access>,
        token: &SecretString,
        method: Method,
        path: &str,
        headers: &[(&str, &str)],
    ) -> Checked<Answer> {
        let url = format!("{address}/api/agent/dobby/{path}");
        let bearer = format!("Bearer {}", token.expose_secret());
        let mut headers = headers.to_vec();
        headers.push(("Authorization", &bearer));
        if let Some(access) = access {
            headers.push(("CF-Access-Client-Id", access.id.expose_secret()));
            headers.push(("CF-Access-Client-Secret", access.secret.expose_secret()));
        }
        ask(&self.http, "The dashboard", method, &url, &headers).await
    }

    pub async fn composio(&self, key: &SecretString) -> Checked<()> {
        let url = format!("{}/api/v3.1/connected_accounts?limit=1", self.composio);
        self.key("Composio", &url, "x-api-key", key, "Copy the project's API key from Composio.")
            .await
    }

    pub async fn luma(&self, key: &SecretString) -> Checked<()> {
        let url = format!("{}/v1/api-keys/get-self", self.luma);
        let fix = "Make a new key at https://luma.com/calendar/manage/api-keys (needs Luma Plus).";
        self.key("Luma", &url, "x-luma-api-key", key, fix).await
    }

    async fn key(
        &self,
        service: &str,
        url: &str,
        header: &str,
        key: &SecretString,
        fix: &'static str,
    ) -> Checked<()> {
        let answer = get(&self.http, service, url, &[(header, key.expose_secret())]).await?;
        match answer.status {
            200 => Ok(()),
            400 | 401 | 403 => Err(refused(format!("{service} doesn't accept the key"), fix)),
            status => Err(failing(service, status)),
        }
    }

    /// Whether the tunnel beside Dobby is connected to Cloudflare. It gets no secret, and is on this
    /// machine, so this one goes without HTTPS.
    pub async fn tunnel(&self) -> Checked<()> {
        let request = self.http.request(Method::GET, &format!("{}/ready", self.tunnel));
        match Http::reply(CHECKING, request, MAX_BYTES).await {
            Ok(answer) if answer.status.is_success() => Ok(()),
            Ok(_) => Err(unsure(
                "The tunnel runs, but isn't connected to Cloudflare",
                "Look at ./dobby logs. The network has to let port 7844 out.",
            )),
            Err(_) => Err(unsure(
                "The tunnel isn't running",
                "./dobby start. If it doesn't stay, ./dobby logs says why, such as a wrong token: \
                 ./dobby setup page",
            )),
        }
    }

    /// Whether Dobby's own page answers at its public address.
    pub async fn page(&self, address: &str) -> Checked<()> {
        let fix = "Start Dobby, and check that the tunnel or proxy sends this address to its port.";
        let url = format!("{address}/health/live");
        match get(&self.http, "Dobby's page", &url, &[]).await {
            Ok(Answer { status: 200, body: Some(body), .. }) if body["service"] == "dobby" => {
                Ok(())
            }
            Ok(answer) if answer.status == 200 => {
                Err(refused("Something else than Dobby answers at its address", fix))
            }
            Ok(Answer { status: 300..=399 | 401 | 403, .. }) => Err(refused(
                "Something in front of Dobby's page asks for a sign-in",
                "Take Cloudflare Access off this address. Officers sign in through the dashboard.",
            )),
            Ok(answer) => Err(Problem { fix, ..failing("Dobby's page", answer.status) }),
            Err(problem) if problem.refused => Err(problem),
            Err(problem) => Err(Problem { fix, ..problem }),
        }
    }
}

/// What went wrong, unless the dashboard answered with 200 or 404.
fn judge(answer: &Answer) -> Checked<()> {
    match answer.status {
        200 | 404 => Ok(()),
        // Without the dashboard's own kind of error, Cloudflare Access answered.
        401 if answer.code().is_some() => {
            Err(refused("The dashboard doesn't accept Dobby's token", NEW_TOKEN))
        }
        403 if answer.code().is_some() => Err(lacks("dobby:read")),
        300..=399 | 401 | 403 => Err(refused(
            "Something in front of the dashboard, such as Cloudflare Access, stopped Dobby",
            "Check the address. If Cloudflare Access is there, Dobby needs the client ID and secret of \
             a service token that may use /api/agent.",
        )),
        status => Err(failing("The dashboard", status)),
    }
}

fn lacks(permission: &str) -> Problem {
    refused(
        format!(
            "Dobby's token may not use {permission}, or whoever made the token is no longer an admin"
        ),
        FULL_TOKEN,
    )
}

async fn get(http: &Http, service: &str, url: &str, headers: &[(&str, &str)]) -> Checked<Answer> {
    ask(http, service, Method::GET, url, headers).await
}

async fn ask(
    http: &Http,
    service: &str,
    method: Method,
    url: &str,
    headers: &[(&str, &str)],
) -> Checked<Answer> {
    // Whoever typed the address into dobby.toml gets the same answer as from `dobby run`.
    if private_address(CHECKING, url).is_err() {
        return Err(refused(
            format!("{service} has an address that isn't private, so Dobby sent nothing there"),
            "Run setup again, or correct dobby.toml. The address must start with https://.",
        ));
    }
    let mut request = http.request(method, url);
    for (name, value) in headers {
        request = request.header(*name, *value);
    }
    let answer = Http::reply(CHECKING, request, MAX_BYTES).await.map_err(|error| {
        if service == MODEL && error.kind() == ErrorKind::Timeout {
            return asleep();
        }
        // Too long for anything that Dobby asks for.
        if error.kind() == ErrorKind::Internal {
            return strange(service);
        }
        unsure(
            format!("{service} doesn't answer"),
            "Check the address and this machine's internet connection, then try again.",
        )
    })?;
    Ok(Answer {
        status: answer.status.as_u16(),
        date: answer.date,
        body: serde_json::from_slice(&answer.body).ok(),
    })
}

fn no_answer(error: &Error) -> Problem {
    match error.kind() {
        ErrorKind::Timeout => asleep(),
        ErrorKind::RateLimited => failing(MODEL, 429),
        ErrorKind::NotConfigured => unsure(
            "The model endpoint lists its models, but refuses the chosen one or the key",
            "Ask whoever runs the endpoint, and run setup model again.",
        ),
        _ => unsure(
            "The model is listed, but gives no answer",
            "Try again in a few minutes. If it stays, ask whoever runs it.",
        ),
    }
}

fn refuses_the_switch() -> Problem {
    unsure(
        "The model server refuses even a plain question. It may not know the switch for thinking",
        "Run setup model: it sets model.thinking = never in dobby.toml if that cures it.",
    )
}

fn thinks() -> Problem {
    unsure(
        "The model thinks before it answers, although dobby.toml says that it doesn't",
        "Run setup model: it sets model.thinking = on in dobby.toml if that cures it.",
    )
}

fn asleep() -> Problem {
    unsure(
        "The model didn't answer in time. It may still be waking up",
        "Try again in a few minutes. If it stays, ask whoever runs it.",
    )
}

fn failing(service: &str, status: u16) -> Problem {
    if status == 429 {
        unsure(format!("{service} asks Dobby to slow down"), "Wait a minute and try again.")
    } else {
        unsure(
            format!("{service} answers with an error ({status})"),
            "Try again in a few minutes. If it stays, ask whoever runs it.",
        )
    }
}

fn strange(service: &str) -> Problem {
    unsure(
        format!("{service} gives an answer Dobby can't read"),
        "Check the address, and that both it and Dobby are up to date.",
    )
}

pub fn no_model() -> Problem {
    refused(
        "There is no OpenAI-compatible model at that address",
        "Check the address. It usually ends in /v1.",
    )
}

fn no_dashboard() -> Problem {
    refused(
        "There is no officer dashboard that knows Dobby at that address",
        "Check the address, and that the dashboard is up to date.",
    )
}

fn missing(permissions: u64) -> Vec<&'static str> {
    let lacks = |bit: u64| permissions & (bit | ADMINISTRATOR) == 0;
    PERMISSIONS.iter().filter(|(bit, _)| lacks(*bit)).map(|(_, name)| *name).collect()
}

/// Adds the bot to a server with the permissions above. Opened again, it adds what is missing.
pub fn invite(bot: u64) -> String {
    let permissions: u64 = PERMISSIONS.iter().map(|(bit, _)| bit).sum();
    format!(
        "https://discord.com/oauth2/authorize?client_id={bot}&permissions={permissions}\
         &scope=bot+applications.commands"
    )
}

/// A name from outside, safe to print: a terminal obeys some control characters.
fn readable(name: &Value) -> String {
    let name = name.as_str().unwrap_or_default();
    name.chars().filter(|character| !character.is_control()).take(100).collect()
}

/// A web address as people type or paste it, in the form Dobby stores. Without `keep_path`, only the
/// site's part of it stays.
pub fn address(text: &str, keep_path: bool) -> std::result::Result<String, &'static str> {
    const UNREADABLE: &str = "That isn't a web address. It looks like https://name.example.org";
    let text = text.trim();
    let text = if text.contains("://") { text.to_owned() } else { format!("https://{text}") };
    let url = Url::parse(&text).map_err(|_| UNREADABLE)?;
    let host = url.host_str().filter(|host| !host.is_empty()).ok_or(UNREADABLE)?;
    if !url.username().is_empty() || url.password().is_some() {
        return Err("Leave the name and password out of the address.");
    }
    let is_here = is_this_machine(host);
    match url.scheme() {
        "https" => {}
        "http" if is_here => {}
        "http" => {
            return Err("The address must start with https://, or others could read the key.");
        }
        _ => return Err(UNREADABLE),
    }
    let site = url.origin().ascii_serialization();
    Ok(if keep_path { format!("{site}{}", url.path().trim_end_matches('/')) } else { site })
}

/// Inside a container, this address leads to the container itself.
pub fn is_local(address: &str) -> bool {
    Url::parse(address).is_ok_and(|url| url.host_str().is_some_and(is_this_machine))
}

#[cfg(test)]
pub mod tests;
