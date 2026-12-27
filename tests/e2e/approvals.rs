//! A public post from the request to the second officer's yes, in the real program.

use dobby_app::app::ACCESS_POLICY;
use dobby_core::{
    access::AccessPolicy,
    ids::{ChannelId, UserId},
};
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

const PREPARE: &str = "INSTAGRAM_POST_IG_USER_MEDIA";
const PUBLISH: &str = "INSTAGRAM_POST_IG_USER_MEDIA_PUBLISH";
const LINKEDIN_POST: &str = "LINKEDIN_CREATE_LINKED_IN_POST";

/// Composio with one account of this service, and what its actions answer.
async fn composio(service: &str, actions: &[(&str, Value)]) -> MockServer {
    let server = MockServer::start().await;
    let account = json!({
        "items": [{"id": "a1", "status": "ACTIVE", "toolkit": {"slug": service}}],
        "next_cursor": null,
    });
    let answer = |body| ResponseTemplate::new(200).set_body_json(body);
    let connected = Mock::given(method("GET")).and(path("/connected_accounts"));
    connected.respond_with(answer(account)).mount(&server).await;
    for (action, data) in actions {
        let run = Mock::given(method("POST")).and(path(format!("/tools/execute/{action}")));
        let data = json!({"successful": true, "data": data});
        run.respond_with(answer(data)).mount(&server).await;
    }
    server
}

struct Club {
    discord: SimulatedDiscord,
    model: SimulatedModel,
    composio: MockServer,
    dobby: DobbyProcess,
    /// Two officers.
    sam: UserId,
    kim: UserId,
    /// Only officers see it.
    channel: ChannelId,
}

impl Club {
    async fn start(service: &str, actions: &[(&str, Value)]) -> Self {
        let (discord, model) = (SimulatedDiscord::start(), SimulatedModel::start());
        let composio = composio(service, actions).await;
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
        Self { discord, model, composio, dobby, sam, kim, channel }
    }

    /// What this action was asked to do, each time.
    async fn runs(&self, action: &str) -> Vec<Value> {
        let requests = self.composio.received_requests().await.unwrap();
        let path = format!("/tools/execute/{action}");
        let runs = requests.iter().filter(|request| request.url.path() == path);
        runs.map(|request| request.body_json::<Value>().unwrap()["arguments"].take()).collect()
    }

    /// Stops Dobby. Nothing in the log has this word that people wrote.
    fn end(mut self, private: &str) {
        assert!(self.dobby.stop().success(), "{}", self.dobby.log());
        assert!(!self.dobby.log().contains(private), "what people write is not logged");
        assert_eq!((self.discord.unexpected(), self.model.unexpected()), (vec![], vec![]));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_post_asked_for_in_chat_goes_out_once_after_two_officers_said_yes() {
    let actions = [
        ("LINKEDIN_GET_MY_INFO", json!({"sub": "abc", "name": "Example Club"})),
        (LINKEDIN_POST, json!({"id": "urn:li:share:1"})),
    ];
    let club = Club::start("linkedin", &actions).await;
    let (discord, model, sam, kim) = (&club.discord, &club.model, club.sam, club.kim);

    let lane = json!({"lane": "change", "tools": ["post_to_linkedin"]});
    model.answer_next(Answer::Text(lane.to_string()));
    let text = "Come to our picnic. Everyone is welcome!";
    model.answer_next(Answer::tool("post_to_linkedin", &json!({"text": text})));
    let asked =
        format!("<@{}> post that everyone is welcome at our picnic", SimulatedDiscord::DOBBY);
    // Dobby answers in a thread on the message, which has the message's ID.
    let thread = ChannelId::new(discord.post(sam, club.channel, &asked).get());
    discord.wait_for_message(thread, text);
    let card = discord.wait_for_message(thread, "Shall I?");
    discord.press(sam, card.at.message, "Approve");
    let card = discord.wait_for_message(thread, "second officer has to");

    // The one who asked can't be the second, and a dropped connection loses nothing.
    let again = discord.press(sam, card.at.message, "Approve");
    assert_eq!(discord.answer(again).private_to, Some(sam));
    assert!(club.runs(LINKEDIN_POST).await.is_empty(), "one yes is not enough");
    discord.drop_connection();
    discord.press(kim, card.at.message, "Approve");
    let done = discord.wait_for_message(thread, "Posted on LinkedIn.");
    assert!(done.buttons.is_empty(), "{done:?}");

    let sent = club.runs(LINKEDIN_POST).await;
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0]["commentary"], text);
    club.end("picnic");
}

/// The smallest JPEG there is, 4 wide and 1024 high. Its few pixels are made up.
const JPEG: &[u8] = &[
    0xFF, 0xD8, 0xFF, 0xC0, 0, 11, 8, 4, 0, 4, 0, 1, 1, 0x11, 0, 0xFF, 0xDA, 0, 8, 1, 1, 0, 0, 63,
    0, 7, 7, 0xFF, 0xD9,
];

#[tokio::test(flavor = "multi_thread")]
async fn the_picture_on_the_card_is_the_one_that_is_posted() {
    let actions = [
        (
            "INSTAGRAM_GET_USER_INFO",
            json!({"id": "900", "user_id": "17841", "username": "example_club"}),
        ),
        (PREPARE, json!({"id": "55"})),
        (PUBLISH, json!({"id": "77"})),
        ("INSTAGRAM_GET_IG_USER_MEDIA", json!({"data": []})),
    ];
    let mut club = Club::start("instagram", &actions).await;
    let (sam, kim, channel) = (club.sam, club.kim, club.channel);
    club.discord.wait_for_command("instagram");

    // As phones add it.
    let mut photo = JPEG.to_vec();
    photo.splice(2..2, *b"\xFF\xFE\0\x10Taken at 47.6N");
    let photo = club.discord.upload("SPOILER_narwhal.jpg", "image/jpeg", &photo);
    let options = json!({"post": {"picture": photo, "caption": "Picnic! #example"}});
    club.discord.command(sam, channel, "instagram", &options);
    club.discord.wait_for_message(channel, "Picnic! #example");
    let card = club.discord.wait_for_message(channel, "Shall I?");
    let said = club.discord.written_by_dobby();
    let mut files = said.iter().map(|said| club.discord.files(said.at.message));
    let shown = files.find(|files| !files.is_empty()).unwrap();
    assert_eq!(shown, [("picture.jpg".to_owned(), JPEG.to_vec())].into(), "without the place");

    club.discord.press(sam, card.at.message, "Approve");
    let card = club.discord.wait_for_message(channel, "second officer has to");
    assert!(club.runs(PREPARE).await.is_empty(), "one yes is not enough");
    // The picture is only on the card: Dobby has to find it there again.
    club.dobby.kill();
    club.dobby.start();
    club.discord.wait_until_connected();
    club.discord.press(kim, card.at.message, "Approve");
    club.discord.wait_for_message(channel, "Posted on Instagram.");

    let drafts = club.runs(PREPARE).await;
    assert_eq!(drafts.len(), 1);
    assert_eq!(
        (&drafts[0]["ig_user_id"], &drafts[0]["caption"]),
        (&json!("17841"), &json!("Picnic! #example"))
    );
    // Dobby's own file. Sam could still change theirs.
    let address = drafts[0]["image_url"].as_str().unwrap();
    assert!(address.contains("picture.jpg") && !address.contains("narwhal"), "{address}");
    let published = club.runs(PUBLISH).await;
    assert_eq!(published.len(), 1);
    assert_eq!(published[0]["creation_id"], "55");
    club.end("Picnic");
}
