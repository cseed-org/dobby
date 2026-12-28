//! The step for the language model: who runs it, the key and which model.

use super::{Setup, live};
use crate::config::Config;
use dobby_app::agent::{Provider, Thinking};
use dobby_core::Result;
use live::{Endpoint, Models};

const PROVIDERS: [(Provider, &str); 3] = [
    (Provider::Compatible, "The club's own on Modal, or any other OpenAI-compatible server"),
    (Provider::OpenAi, "OpenAI"),
    (Provider::Anthropic, "Anthropic (Claude)"),
];

/// What the provider keeps, and that it costs money. The sources are in `docs/privacy.md`.
const fn terms(provider: Provider) -> &'static str {
    match provider {
        Provider::Compatible => {
            "What is kept is up to that server: Modal keeps requests and answers for up to 7 days if it \
             is a Web Function, and not at all if it is a Server or an Endpoint. Modal charges for the \
             time it runs."
        }
        Provider::OpenAi => {
            "OpenAI keeps requests and answers for up to 30 days to look for abuse, in some cases \
             longer, and doesn't train on them unless you allow it. Each request costs money, also with \
             a ChatGPT subscription."
        }
        Provider::Anthropic => {
            "Anthropic deletes requests and answers within 30 days, but keeps what its systems flag as \
             against its rules for up to 2 years. It doesn't train on them unless you allow it. Each \
             request costs money, also with a Claude subscription."
        }
    }
}

impl Setup<'_, '_> {
    pub(super) async fn model(&mut self) -> Result<()> {
        loop {
            self.console.say(
                "Dobby thinks with a language model, and sends the text it needs for an answer there. \
                 Who runs it?",
            )?;
            let names = PROVIDERS.map(|(_, name)| name.to_owned());
            let index = self.console.choose("Number", &names, false)?.unwrap_or_default();
            let (provider, _) = PROVIDERS[index];
            self.console.say(terms(provider))?;
            let is_done = match provider.address() {
                None => {
                    self.own_model().await?;
                    true
                }
                Some(_) => self.hosted_model(provider).await?,
            };
            if is_done {
                return Ok(());
            }
        }
    }

    /// At OpenAI or Anthropic. `false` to choose another provider.
    async fn hosted_model(&mut self, provider: Provider) -> Result<bool> {
        // A test may have put the provider elsewhere.
        let own = provider.address().unwrap_or_default();
        if let Some(address) = &self.config.model.api_url {
            self.console.say(&format!(
                "dobby.toml has another address in place of {}'s, for tests: {address:?}. Dobby asks \
                 there now, also with the key you give. Setup removes it when it saves.",
                live::name(provider)
            ))?;
        }
        let address = self.config.model.api_url.clone().unwrap_or_else(|| own.to_owned());
        loop {
            let question = "API key, or press Enter to choose who runs the model again";
            let Some(key) = self.optional_secret(question)? else { return Ok(false) };
            let endpoint = Endpoint { provider, address: &address, key: &key };
            self.console.say("Asking for its models…")?;
            let models = match self.live.models(endpoint).await {
                Ok(models) => models.offered,
                Err(problem) if self.keeps_anyway(&problem)? => {
                    let name = self.required("The model's name")?;
                    self.save_model(endpoint, &name, Thinking::Off)?;
                    return Ok(true);
                }
                Err(_) => continue,
            };
            let name = self.choose_model(models)?;
            self.console.say("Trying it with a few small questions…")?;
            let (thinking, works) = self.live.fit_model(endpoint, &name).await;
            if let Err(problem) = works
                && !self.keeps_anyway(&problem)?
            {
                continue;
            }
            self.save_model(endpoint, &name, thinking)?;
            return Ok(true);
        }
    }

    /// The first is the suggestion.
    fn choose_model(&mut self, mut models: Vec<String>) -> Result<String> {
        if models.is_empty() {
            return self.required("The model's name");
        }
        let suggestion = models[0].clone();
        let mut shown = models.clone();
        shown[0].push_str(" (suggested)");
        shown.push("Another one, by its name".to_owned());
        self.console.say("Which model should Dobby use? Bigger ones cost more.")?;
        let question = "Number, or press Enter for the suggested one";
        match self.console.choose(question, &shown, true)? {
            None => Ok(suggestion),
            Some(index) if index < models.len() => Ok(models.swap_remove(index)),
            Some(_) => self.required("The model's name"),
        }
    }

    async fn own_model(&mut self) -> Result<()> {
        self.console.say("Ask a maintainer for the club's address and key.")?;
        let provider = Provider::Compatible;
        let mut known = None;
        loop {
            let mut address = match known.take() {
                Some(address) => address,
                None => self.address("Model address", true)?,
            };
            let Some(key) = self.secret_or_back("Model key")? else { continue };
            self.console.say("Asking the model. If it is asleep, this takes a few minutes…")?;
            let mut found =
                self.live.models(Endpoint { provider, address: &address, key: &key }).await;
            if found.as_ref().is_err_and(|problem| problem.refused) && !address.ends_with("/v1") {
                let longer = format!("{address}/v1");
                let endpoint = Endpoint { provider, address: &longer, key: &key };
                let second = self.live.models(endpoint).await;
                // Any other answer means that the model is there, for example with a wrong key.
                if second != Err(live::no_model()) {
                    (address, found) = (longer, second);
                }
            }
            let answers = found.is_ok();
            let name = match found {
                Ok(Models { all: models, .. }) => match &models[..] {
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
            let endpoint = Endpoint { provider, address: &address, key: &key };
            // The person here can seldom change the endpoint, so what it lacks doesn't stop them.
            let thinking = if answers {
                let (thinking, works) = self.live.fit_model(endpoint, &name).await;
                if let Err(problem) = works
                    && !self.keeps_anyway(&problem)?
                {
                    continue;
                }
                thinking
            } else {
                Thinking::Off
            };
            return self.save_model(endpoint, &name, thinking);
        }
    }

    fn save_model(&mut self, to: Endpoint<'_>, name: &str, thinking: Thinking) -> Result<()> {
        let is_own = to.provider == Provider::Compatible;
        let thinking = match thinking {
            Thinking::Off => None,
            Thinking::On => Some("on"),
            Thinking::Never => Some("never"),
        };
        let settings = [
            ("model", "provider", (!is_own).then_some(to.provider.setting())),
            ("model", "base_url", is_own.then_some(to.address)),
            // Only for tests. Left there, it would get the key and everything Dobby asks.
            ("model", "api_url", None),
            ("model", "name", Some(name)),
            ("model", "thinking", thinking),
        ];
        let had_test_address = self.config.model.api_url.is_some();
        // Whatever fails on the way, and wherever it stops, no key is ever beside the address of another
        // server: the old key goes first, and the new one comes last.
        let variable = to.provider.key_variable();
        let old_address = self.config.model.base_url.clone();
        let moves = is_own && old_address.as_deref() != Some(to.address);
        let old_key = self.config.secrets.get(variable).filter(|_| moves).cloned();
        if old_key.is_some() {
            self.remove(variable)?;
        }
        if let Err(error) = self.save(&[], &settings) {
            let is_unchanged = Config::load(Some(&self.file))
                .is_ok_and(|config| config.model.base_url == old_address);
            // If this fails too, Dobby says that the model isn't set up.
            if let Some(key) = old_key.filter(|_| is_unchanged)
                && let Err(error) = self.save(&[(variable, &key)], &[])
            {
                tracing::warn!(%error, "could not put the old model key back");
            }
            return Err(error);
        }
        self.save(&[(variable, to.key)], &[])?;
        if had_test_address {
            self.console.say("Removed the address for tests (model.api_url) from dobby.toml.")?;
        }
        self.console.say(&format!("Saved: Dobby uses \"{name}\"."))
    }
}
