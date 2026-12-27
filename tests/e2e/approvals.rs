//! A public post from the request in chat to the second officer's yes, in the real program.

use dobby_app::app::ACCESS_POLICY;
use dobby_core::{access::AccessPolicy, ids::ChannelId};
use dobby_store::Store;
use dobby_testkit::{
    DobbyProcess,
    discord::SimulatedDiscord,
    model::{Answer, SimulatedModel},
};
use serde_json::{Value, json};
use wiremock::{
    Mock, MockServer, ResponseTemplate,
    matchers::{method, path},
};

const POST: &str = "/tools/execute/LINKEDIN_CREATE_LINKED_IN_POST";

/// Composio with one LinkedIn account.
async fn composio() -> MockServer {
    let server = MockServer::start().await;
    let answers = [
        (
            "GET",
            "/connected_accounts",
            json!({
                "items": [{"id": "a1", "status": "ACTIVE", "toolkit": {"slug": "linkedin"}}],
                "next_cursor": null,
            }),
        ),
        (
            "POST",
            "/tools/execute/LINKEDIN_GET_MY_INFO",
            json!({"successful": true, "data": {"sub": "abc", "name": "Example Club"}}),
        ),
        ("POST", POST, json!({"successful": true, "data": {"id": "urn:li:share:1"}})),
    ];
    for (verb, address, answer) in answers {
        Mock::given(method(verb))
            .and(path(address))
            .respond_with(ResponseTemplate::new(200).set_body_json(answer))
            .mount(&server)
            .await;
    }
    server
}

async fn posts(composio: &MockServer) -> Vec<Value> {
    let requests = composio.received_requests().await.unwrap();
    let posts = requests.iter().filter(|request| request.url.path() == POST);
    posts.map(|request| request.body_json().unwrap()).collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_post_asked_for_in_chat_goes_out_once_after_two_officers_said_yes() {
    let (discord, model, composio) =
        (SimulatedDiscord::start(), SimulatedModel::start(), composio().await);
    let officer = discord.role("Officer");
    let (sam, kim) = (discord.person("Sam", &[officer]), discord.person("Kim", &[officer]));
    // The owner sees every channel.
    discord.set_roles(discord.owner(), &[officer]);
    let channel = discord.private_channel("officers", &[officer]);
    let connectors = format!("[connectors]\ncomposio_url = '{}'\n", composio.uri());
    let settings = [discord.settings(), model.settings(), connectors].concat();
    let mut dobby = DobbyProcess::new(env!("CARGO_BIN_EXE_dobby"), &settings);
    dobby.secret("DISCORD_TOKEN_FILE", SimulatedDiscord::TOKEN);
    dobby.secret("MODEL_API_KEY_FILE", "synthetic-model-key");
    dobby.secret("COMPOSIO_API_KEY_FILE", "synthetic-composio-key");
    let policy = AccessPolicy { officer: [officer].into(), ..AccessPolicy::default() };
    let now = "2026-12-26T12:00:00Z".parse().unwrap();
    let store = Store::open(&dobby.database()).unwrap();
    store.settings().set(&ACCESS_POLICY, &policy, None, now).await.unwrap();
    drop(store);
    dobby.start();
    discord.wait_until_connected();

    let lane = json!({"lane": "change", "tools": ["post_to_linkedin"]});
    model.answer_next(Answer::Text(lane.to_string()));
    let text = "Come to our picnic. Everyone is welcome!";
    model.answer_next(Answer::tool("post_to_linkedin", &json!({"text": text})));
    let asked =
        format!("<@{}> post that everyone is welcome at our picnic", SimulatedDiscord::DOBBY);
    // Dobby answers in a thread on the message, which has the message's ID.
    let thread = ChannelId::new(discord.post(sam, channel, &asked).get());
    discord.wait_for_message(thread, text);
    let card = discord.wait_for_message(thread, "Shall I?");
    discord.press(sam, card.at.message, "Approve");
    let card = discord.wait_for_message(thread, "second officer has to");

    // The one who asked can't be the second, and a dropped connection loses nothing.
    let again = discord.press(sam, card.at.message, "Approve");
    assert_eq!(discord.answer(again).private_to, Some(sam));
    assert!(posts(&composio).await.is_empty(), "one yes is not enough");
    discord.drop_connection();
    discord.press(kim, card.at.message, "Approve");
    let done = discord.wait_for_message(thread, "Posted on LinkedIn.");
    assert!(done.buttons.is_empty(), "{done:?}");

    assert!(dobby.stop().success(), "{}", dobby.log());
    let sent = posts(&composio).await;
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0]["arguments"]["commentary"], text);
    assert!(!dobby.log().contains("picnic"), "what people write is not logged");
    assert_eq!((discord.unexpected(), model.unexpected()), (vec![], vec![]));
}
