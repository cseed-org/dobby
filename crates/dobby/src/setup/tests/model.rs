//! OpenAI and Anthropic in the step for the model.

use super::*;
use crate::setup::live::tests::hosted_answers;
use dobby_app::agent::Provider;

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
    let settings = std::fs::read_to_string(club.file()).unwrap();
    let elsewhere = format!("{settings}[model]\napi_url = '{}/hosted'\n", club.services.uri());
    std::fs::write(club.file(), elsewhere).unwrap();
    club
}

#[tokio::test]
async fn a_provider_needs_only_a_key_and_a_choice() {
    for (provider, number) in PROVIDERS {
        let club = club("nothing").await;
        let (ended, said) = club.setup(Some(Step::Model), &[number, "synthetic-key", ""]).await;
        ended.unwrap();
        assert!(!said.contains("address") && !said.contains("synthetic"), "{said}");
        assert!(said.contains("costs money") && said.contains("30 days"), "{said}");
        assert!(said.contains("1. gpt-9-sol (suggested)"), "{said}");
        let model = club.config().model;
        assert_eq!((model.provider, model.thinking), (provider, Thinking::Off));
        assert_eq!((model.name.as_deref(), model.base_url), (Some("gpt-9-sol"), None));
        assert_eq!(club.secret(MODEL_API_KEY).as_deref(), Some("synthetic-key"));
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
        assert_eq!(club.secret(MODEL_API_KEY).as_deref(), Some("synthetic-key"));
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
    assert_eq!(club.secret(MODEL_API_KEY).as_deref(), Some("wk-synthetic.ws-synthetic"));
    let asked = club.services.received_requests().await.unwrap();
    let is_right = |request: &wiremock::Request| {
        request.headers["authorization"] == "Bearer wk-synthetic.ws-synthetic"
    };
    assert!(!asked.is_empty() && asked.iter().all(is_right));
}
