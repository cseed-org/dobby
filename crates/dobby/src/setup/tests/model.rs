//! OpenAI and Anthropic in the step for the model.

use super::*;
use crate::setup::live::tests::hosted_answers;
use crate::wiring::model::connect;
use dobby_core::{
    ErrorKind,
    ports::model::{ModelMessage, ModelRequest, OutputFormat},
    redaction::RedactedText,
};

const PROVIDERS: [(Provider, &str); 2] = [(Provider::OpenAi, "2"), (Provider::Anthropic, "3")];

/// A club whose providers answer here, with a model of each that lacks something.
async fn club(lacks: &'static str) -> Club {
    let club = Club::new().await;
    let models = json!({"data": [
        {"id": "gpt-9-astra", "line": "opus"},
        {"id": "gpt-9-sol", "line": "sonnet"},
    ]});
    club.answer("/hosted/models", 200, models).await;
    for place in ["/hosted/responses", "/hosted/messages"] {
        Mock::given(path(place))
            .respond_with(move |request: &wiremock::Request| hosted_answers(request, lacks))
            .with_priority(5)
            .mount(&club.services)
            .await;
    }
    keep_out_of_the_internet(&club);
    club
}

/// As a test setting, which setup removes each time it saves.
fn keep_out_of_the_internet(club: &Club) {
    let text = std::fs::read_to_string(club.file()).unwrap();
    let mut settings: toml::Table = text.parse().unwrap();
    let model = settings.entry("model").or_insert_with(|| toml::Table::new().into());
    let address = format!("{}/hosted", club.services.uri());
    model.as_table_mut().unwrap().insert("api_url".into(), address.into());
    std::fs::write(club.file(), toml::to_string(&settings).unwrap()).unwrap();
}

/// What `dobby run` would send now, and to where: each address with the key that went there.
async fn asks(club: &Club, config: &Config) -> Vec<(String, String)> {
    let before = club.services.received_requests().await.unwrap().len();
    let messages = vec![ModelMessage::User(RedactedText::fixed("ping"))];
    let question = ModelRequest { messages, output: OutputFormat::Text, max_tokens: 16 };
    let model = connect(config).unwrap();
    if let Err(error) = model.complete(&question).await {
        assert_eq!(error.kind(), ErrorKind::NotConfigured, "{error}");
    }
    let asked = club.services.received_requests().await.unwrap().split_off(before);
    let key = |request: &wiremock::Request| {
        let headers = &request.headers;
        let key = headers.get("x-api-key").or(headers.get("authorization")).unwrap();
        key.to_str().unwrap().trim_start_matches("Bearer ").to_owned()
    };
    asked.iter().map(|request| (request.url.path().to_owned(), key(request))).collect()
}

/// From now on, a new version of this file can't be written.
fn block(file: &std::path::Path) {
    let mut new = file.as_os_str().to_owned();
    new.push(".new");
    std::fs::create_dir(new).unwrap();
}

#[tokio::test]
async fn a_provider_needs_only_a_key_and_a_choice() {
    for (provider, number) in PROVIDERS {
        let club = club("nothing").await;
        let (ended, said) = club.setup(Some(Step::Model), &[number, "synthetic-key", ""]).await;
        ended.unwrap();
        assert!(!said.contains("Model address") && !said.contains("synthetic"), "{said}");
        assert!(said.contains("costs money") && said.contains("30 days"), "{said}");
        assert_eq!(said.contains("2 years"), provider == Provider::Anthropic, "{said}");
        assert!(said.contains("1. gpt-9-sol (suggested)"), "{said}");
        assert!(said.contains("/hosted\""), "it says where: {said}");
        assert!(said.contains("Removed the address for tests"), "{said}");
        let model = club.config().model;
        assert_eq!((model.api_url.as_deref(), model.address()), (None, provider.address()));
        assert_eq!((model.provider, model.thinking), (provider, Thinking::Off));
        assert_eq!((model.name.as_deref(), model.base_url), (Some("gpt-9-sol"), None));
        assert_eq!(club.secret(provider.key_variable()).as_deref(), Some("synthetic-key"));
        assert!(Step::Model.is_set(&club.config()));
    }
}

#[tokio::test]
async fn one_can_change_from_one_provider_to_another_and_back() {
    let club = club("nothing").await;
    let uri = club.services.uri();
    // Enter instead of a key leads back to the choice.
    let lines = ["3", "", "2", "synthetic-key", "3", "gpt-typed"];
    club.setup(Some(Step::Model), &lines).await.0.unwrap();
    let model = club.config().model;
    assert_eq!((model.provider, model.name.as_deref()), (Provider::OpenAi, Some("gpt-typed")));

    let lines = ["1", &*uri, "synthetic-model"];
    club.setup(Some(Step::Model), &lines).await.0.unwrap();
    let model = club.config().model;
    let address = format!("{uri}/v1");
    assert_eq!((model.provider, model.address()), (Provider::Compatible, Some(&*address)));

    keep_out_of_the_internet(&club);
    club.setup(Some(Step::Model), &["2", "synthetic-key", "2"]).await.0.unwrap();
    let settings = std::fs::read_to_string(club.file()).unwrap();
    assert!(!settings.contains("base_url"), "the old address is gone: {settings}");
}

#[tokio::test]
async fn a_wrong_key_is_asked_for_again_and_a_model_without_effort_works() {
    for (provider, number) in PROVIDERS {
        let club = club("effort").await;
        club.first("/hosted/models", 401, json!({})).await;
        let lines = [number, "synthetic-wrong", "synthetic-key", ""];
        let (ended, said) = club.setup(Some(Step::Model), &lines).await;
        ended.unwrap();
        assert!(said.contains("doesn't accept the key"), "{said}");
        let model = club.config().model;
        assert_eq!((model.provider, model.thinking), (provider, Thinking::Never));
        assert_eq!(club.secret(provider.key_variable()).as_deref(), Some("synthetic-key"));
    }
}

#[tokio::test]
async fn a_model_that_lacks_something_is_named_and_another_can_be_chosen() {
    for (lacks, says) in [("tools", "can't use tools"), ("form", "not in the form")] {
        let club = club(lacks).await;
        club.first("/hosted/models", 500, json!({})).await;
        let lines = ["3", "synthetic-key", "n", "synthetic-key", "2", "y"];
        let (ended, said) = club.setup(Some(Step::Model), &lines).await;
        ended.unwrap();
        assert!(said.contains(says) && said.contains("choose another model"), "{said}");
        assert_eq!(club.config().model.name.as_deref(), Some("gpt-9-astra"));
    }
}

/// The two parts of a proxy token of Modal's, in one line.
#[tokio::test]
async fn a_key_for_a_server_on_modal_fits() {
    let club = Club::new().await;
    let uri = club.services.uri();
    let lines = ["1", &*uri, "wk-synthetic.ws-synthetic"];
    club.setup(Some(Step::Model), &lines).await.0.unwrap();
    assert_eq!(club.secret(OWN_KEY).as_deref(), Some("wk-synthetic.ws-synthetic"));
    let asked = club.services.received_requests().await.unwrap();
    let is_right = |request: &wiremock::Request| {
        request.headers["authorization"] == "Bearer wk-synthetic.ws-synthetic"
    };
    assert!(!asked.is_empty() && asked.iter().all(is_right));
}

#[tokio::test]
async fn a_changed_provider_gets_no_key_of_another() {
    let club = club("nothing").await;
    let uri = club.services.uri();
    let key = Provider::OpenAi.key_variable();
    std::fs::create_dir_all(club.config().secret_file(key).unwrap().parent().unwrap()).unwrap();
    std::fs::write(club.config().secret_file(key).unwrap(), "synthetic-openai").unwrap();
    // All in one file, as someone may have it who tried them all. Only `provider` changes.
    let config = |provider| {
        let mut config = club.config();
        config.model.provider = provider;
        config.model.name = Some("m".into());
        config.model.base_url = Some(format!("{uri}/v1"));
        config
    };
    let own = asks(&club, &config(Provider::OpenAi)).await;
    assert_eq!(own, [("/hosted/responses".to_owned(), "synthetic-openai".to_owned())]);
    for other in [Provider::Anthropic, Provider::Compatible] {
        assert!(asks(&club, &config(other)).await.is_empty(), "{other:?}");
        assert!(!Step::Model.is_set(&config(other)));
    }
}

#[tokio::test]
async fn a_save_that_breaks_off_sends_no_key_to_another_address() {
    let club = club("nothing").await;
    let uri = club.services.uri();
    club.setup(Some(Step::Model), &["1", &*uri, "synthetic-old"]).await.0.unwrap();
    let as_before = [("/v1/chat/completions".to_owned(), "synthetic-old".to_owned())];
    assert_eq!(asks(&club, &club.config()).await, as_before);
    keep_out_of_the_internet(&club);
    let other = json!({"data": [{"id": "only-model"}]});
    club.answer("/other/v1/models", 200, other).await;
    Mock::given(path("/other/v1/chat/completions"))
        .respond_with(|request: &wiremock::Request| model_answers(request, "nothing"))
        .mount(&club.services)
        .await;
    let moved = format!("{uri}/other/v1");

    // The settings can't be written.
    block(&club.file());
    for lines in [
        &["2", "synthetic-new", ""][..],
        &["3", "synthetic-new", ""],
        &["1", &*moved, "synthetic-new"],
    ] {
        assert!(club.setup(Some(Step::Model), lines).await.0.is_err());
        assert_eq!(asks(&club, &club.config()).await, as_before, "{lines:?}");
    }
    std::fs::remove_dir(club.folder.path().join("dobby.toml.new")).unwrap();

    // The settings can be written, and the key can't.
    block(&club.config().secret_file(OWN_KEY).unwrap());
    let lines = ["1", &*moved, "synthetic-new"];
    assert!(club.setup(Some(Step::Model), &lines).await.0.is_err());
    assert_eq!(club.config().model.base_url.as_deref(), Some(&*moved));
    assert!(asks(&club, &club.config()).await.is_empty());
}
