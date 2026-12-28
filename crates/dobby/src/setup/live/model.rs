//! The language model's part: which models there are, and whether one does what Dobby asks of it.

use super::{
    Answer, CHECKING, Checked, Live, MAX_BYTES, MODEL, NEW_KEY, Problem, answer, asleep, failing,
    get, private_request, readable, refused, strange, unsure,
};
use axum::http::Method;
use dobby_app::{
    agent::{self, ModelCheck, ModelClient, Provider, Thinking, Trouble},
    http::Http,
};
use dobby_core::{Error, ErrorKind, ExposeSecret, SecretString};
use serde_json::Value;

/// So many of a provider's models are worth a look. Any other can be typed.
const OFFERED: usize = 8;
/// OpenAI lists its models for sound and pictures too, and says of none what it is for. These parts of
/// a name mean something else than a model for questions, or one that thinks long about each.
const OTHER_USES: [&str; 15] = [
    "audio",
    "chat",
    "codex",
    "cyber",
    "image",
    "instruct",
    "live",
    "oss",
    "pro",
    "realtime",
    "rosalind",
    "search",
    "transcribe",
    "translate",
    "tts",
];

/// Where the model is, and the key for it.
#[derive(Clone, Copy)]
pub struct Endpoint<'a> {
    pub provider: Provider,
    pub address: &'a str,
    pub key: &'a SecretString,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Models {
    pub all: Vec<String>,
    /// Those to choose from. The first is a good one for Dobby, if the provider has many.
    pub offered: Vec<String>,
}

impl Live {
    pub async fn models(&self, endpoint: Endpoint<'_>) -> Checked<Models> {
        let Endpoint { provider, address, key } = endpoint;
        let headers = provider.headers(key);
        let headers: Vec<_> =
            headers.iter().map(|(name, value)| (*name, value.expose_secret())).collect();
        let (service, url) = (name(provider), format!("{address}/models"));
        let answer = match provider {
            Provider::Compatible => self.own_models(&url, &headers).await?,
            Provider::OpenAi => get(&self.http, service, &url, &headers).await?,
            Provider::Anthropic => {
                get(&self.http, service, &format!("{url}?limit=1000"), &headers).await?
            }
        };
        let Answer { status: 200, .. } = answer else {
            return Err(match (provider, answer.status) {
                (Provider::Compatible, 401 | 403) => {
                    refused("The model endpoint doesn't accept the key", NEW_KEY)
                }
                (Provider::Compatible, 404 | 405) => no_model(),
                (_, 401 | 403) => wrong_key(provider),
                (_, status) => failing(service, status),
            });
        };
        let models = answer.list("data").ok_or_else(|| match provider {
            Provider::Compatible => no_model(),
            Provider::OpenAi | Provider::Anthropic => strange(service),
        })?;
        let all: Vec<_> = models.iter().map(|model| readable(&model["id"])).collect();
        let offered = match provider {
            Provider::Compatible => all.clone(),
            Provider::OpenAi => {
                // Its middle size, between the best and the cheapest.
                first(models, fits_openai, |model| id(model).contains("-sol"))
            }
            Provider::Anthropic => first(models, fits_anthropic, |model| model["line"] == "sonnet"),
        };
        Ok(Models { all, offered })
    }

    /// Only a server of one's own can be asleep.
    async fn own_models(&self, url: &str, headers: &[(&str, &str)]) -> Checked<Answer> {
        let request = || private_request(&self.model, MODEL, Method::GET, url, headers);
        // The same every time, so this is the place to say what is wrong with it.
        drop(request()?);
        let ask = |left| {
            let request = request();
            async move {
                let request = request.map_err(|_| Error::internal(CHECKING))?;
                Http::reply(CHECKING, request.timeout(left), MAX_BYTES).await
            }
        };
        match answer(MODEL, self.waking.ask(ask).await)? {
            Answer { status: 503, .. } => Err(asleep()),
            answer => Ok(answer),
        }
    }

    /// Whether the model does all that Dobby asks of it, tried with Dobby's own client.
    pub async fn try_model(
        &self,
        endpoint: Endpoint<'_>,
        name: &str,
        thinking: Thinking,
    ) -> Checked<()> {
        let Endpoint { provider, address, key } = endpoint;
        let limit = ModelClient::TIME_LIMIT;
        let client = ModelClient::new(provider, address, name, key.clone(), thinking, limit)
            .map_err(|_| no_model())?;
        let check = agent::try_model(&client).await.map_err(|error| no_answer(provider, &error))?;
        let is_own = provider == Provider::Compatible;
        let lacks = match check {
            ModelCheck::Ready => None,
            ModelCheck::Refused if thinking == Thinking::Off => return Err(refuses_the_switch()),
            ModelCheck::Refused => {
                return Err(unsure(
                    "The model server refuses even a plain question",
                    if is_own {
                        "Ask whoever runs it to look at the server's log."
                    } else {
                        "Look whether the account reached a spending limit of your own, or run setup \
                         model and choose another model."
                    },
                ));
            }
            ModelCheck::NoTools => Some(unsure(
                "The model answers, but can't use tools",
                if is_own {
                    "Ask whoever runs it to turn on automatic tool choice (vLLM: \
                     --enable-auto-tool-choice and --tool-call-parser): \
                     docs/configuration.md#the-model"
                } else {
                    OTHER_MODEL
                },
            )),
            ModelCheck::NoJson => Some(unsure(
                "The model answers, but not in the form that Dobby asks for",
                if is_own {
                    "Ask whoever runs it for a server that supports response_format with a JSON \
                     schema."
                } else {
                    OTHER_MODEL
                },
            )),
            ModelCheck::CutOff if is_own && thinking != Thinking::On => return Err(thinks()),
            ModelCheck::CutOff => {
                return Err(unsure(
                    "The model thinks for so long that its answer is cut off",
                    if is_own {
                        "Ask whoever runs it to turn thinking off, or use another model."
                    } else {
                        OTHER_MODEL
                    },
                ));
            }
        };
        // First what a setting cures: the rest is for whoever runs the model.
        match (client.thinks_unasked().await, lacks) {
            (Ok(true), _) => Err(thinks()),
            (_, Some(lacks)) => Err(lacks),
            (Ok(false), None) => Ok(()),
            (Err(error), None) => Err(no_answer(provider, &error)),
        }
    }

    /// The way to ask that gets furthest with this model, and what is still wrong with it then.
    pub async fn fit_model(&self, endpoint: Endpoint<'_>, name: &str) -> (Thinking, Checked<()>) {
        let first = self.try_model(endpoint, name, Thinking::Off).await;
        let other = match &first {
            Err(problem) if *problem == refuses_the_switch() => Thinking::Never,
            Err(problem) if *problem == thinks() => Thinking::On,
            _ => return (Thinking::Off, first),
        };
        (other, self.try_model(endpoint, name, other).await)
    }
}

const OTHER_MODEL: &str = "Run setup model and choose another model.";

pub const fn name(provider: Provider) -> &'static str {
    match provider {
        Provider::Compatible => MODEL,
        Provider::OpenAi => "OpenAI",
        Provider::Anthropic => "Anthropic",
    }
}

fn id(model: &Value) -> &str {
    model["id"].as_str().unwrap_or_default()
}

/// The newest that fit, as the providers list them, and before them the newest `best` one.
fn first(models: &[Value], fits: fn(&Value) -> bool, best: fn(&Value) -> bool) -> Vec<String> {
    let mut fitting: Vec<_> = models.iter().filter(|model| fits(model)).collect();
    if let Some(place) = fitting.iter().position(|model| best(model)) {
        let best = fitting.remove(place);
        fitting.insert(0, best);
    }
    fitting.into_iter().take(OFFERED).map(|model| readable(&model["id"])).collect()
}

fn fits_openai(model: &Value) -> bool {
    let id = id(model);
    let parts: Vec<_> = id.split('-').collect();
    // One with a date is a fixed copy of one without.
    let is_copy = parts.iter().any(|part| part.len() == 4 && part.parse::<u16>().is_ok());
    let is_leaving = model["shutdown_date"].is_string();
    id.starts_with("gpt-")
        && !is_copy
        && !is_leaving
        && !parts.iter().any(|it| OTHER_USES.contains(it))
}

fn fits_anthropic(model: &Value) -> bool {
    let is_leaving = model["lifecycle"].as_str().is_some_and(|stage| stage != "active");
    !is_leaving && model["capabilities"]["structured_outputs"]["supported"] != false
}

fn wrong_key(provider: Provider) -> Problem {
    let fix = if provider == Provider::OpenAi {
        "Make a key at https://platform.openai.com/settings/organization/api-keys, and give it to setup."
    } else {
        "Make a key at https://platform.claude.com, and give it to setup."
    };
    refused(format!("{} doesn't accept the key", name(provider)), fix)
}

fn no_answer(provider: Provider, error: &Error) -> Problem {
    let who = name(provider);
    match (Trouble::of(error), error.kind()) {
        (Some(Trouble::Key), _) => wrong_key(provider),
        (Some(Trouble::Credit), _) => unsure(
            format!("The account at {who} has no credit left"),
            "Add credit at the provider. A ChatGPT or Claude subscription is something else.",
        ),
        (Some(Trouble::Limit), _) => unsure(
            format!("The account at {who} reached its spending limit"),
            "Raise the limit at the provider, or wait until it starts again.",
        ),
        (Some(Trouble::Overloaded), _) => {
            unsure(format!("{who} has too much to do just now"), "Try again in a few minutes.")
        }
        (Some(Trouble::Busy), _) | (None, ErrorKind::RateLimited) => failing(who, 429),
        (None, ErrorKind::Timeout) => asleep(),
        (None, ErrorKind::NotConfigured) if provider == Provider::Compatible => unsure(
            "The model endpoint lists its models, but refuses the chosen one or the key",
            "Ask whoever runs the endpoint, and run setup model again.",
        ),
        (None, ErrorKind::NotConfigured) => {
            unsure(format!("{who} doesn't let this key use the chosen model"), OTHER_MODEL)
        }
        _ if provider == Provider::Compatible => unsure(
            "The model is listed, but gives no answer",
            "Try again in a few minutes. If it stays, ask whoever runs it.",
        ),
        _ => unsure(format!("{who} gives no answer"), "Try again in a few minutes."),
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

pub fn no_model() -> Problem {
    refused(
        "There is no OpenAI-compatible model at that address",
        "Check the address. It usually ends in /v1.",
    )
}
