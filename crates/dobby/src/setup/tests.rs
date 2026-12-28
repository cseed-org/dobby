use super::*;
use crate::{
    config::TUNNEL_TOKEN,
    setup::live::tests::model_answers,
    speech::{
        Found, folder,
        tests::{damage_model, earlier_model, small_model},
    },
};
use dobby_app::agent::{Provider, Thinking};
use serde_json::{Value, json};
use wiremock::{
    Mock, MockServer, ResponseTemplate,
    matchers::{header, path},
};

mod model;

/// For a server of the club's own.
const OWN_KEY: &str = Provider::Compatible.key_variable();
const ALL_PERMISSIONS: &str = "326417583104";

/// An empty installation, with every service simulated by one server.
struct Club {
    folder: tempfile::TempDir,
    services: MockServer,
}

impl Club {
    async fn new() -> Self {
        let (folder, services) = (tempfile::tempdir().unwrap(), MockServer::start().await);
        let club = Self { folder, services };
        let uri = club.services.uri();
        let settings = format!(
            "data_dir = '{}'\n[discord]\napi_url = '{uri}'\n\
             [connectors]\ncomposio_url = '{uri}'\nluma_url = '{uri}'\n",
            club.folder.path().display()
        );
        std::fs::write(club.file(), settings).unwrap();
        club.answer("/api/v10/applications/@me", 200, bot(true)).await;
        let servers = json!([{"id": "9", "name": "Club", "permissions": ALL_PERMISSIONS}]);
        club.answer("/api/v10/users/@me/guilds", 200, servers).await;
        club.answer("/v1/models", 200, json!({"data": [{"id": "only-model"}]})).await;
        Mock::given(path("/v1/chat/completions"))
            .respond_with(|request: &wiremock::Request| model_answers(request, "nothing"))
            .with_priority(5)
            .mount(&club.services)
            .await;
        let officers = json!({"officers": [{"active": true}]});
        club.answer("/api/agent/dobby/officers", 200, officers).await;
        club.answer("/api/agent/dobby/sign-in-key", 200, json!({"publicKey": key()})).await;
        club.answer("/api/v3.1/connected_accounts", 200, json!({"items": []})).await;
        club.answer("/v1/api-keys/get-self", 200, json!({})).await;
        club
    }

    fn file(&self) -> PathBuf {
        self.folder.path().join("dobby.toml")
    }

    async fn answer(&self, place: &str, status: u16, body: Value) {
        let answer = ResponseTemplate::new(status).set_body_json(body);
        // What is mounted later wins, and only once.
        let mock = Mock::given(path(place)).respond_with(answer);
        mock.with_priority(5).mount(&self.services).await;
    }

    async fn first(&self, place: &str, status: u16, body: Value) {
        let answer = ResponseTemplate::new(status).set_body_json(body);
        let mock = Mock::given(path(place)).respond_with(answer).up_to_n_times(1);
        mock.with_priority(1).mount(&self.services).await;
    }

    /// Types these lines, and returns how it ended and everything it said.
    async fn setup(&self, only: Option<Step>, lines: &[&str]) -> (Result<()>, String) {
        self.setup_with(only, lines, Model::parakeet()).await
    }

    async fn setup_with(
        &self,
        only: Option<Step>,
        lines: &[&str],
        model: Model,
    ) -> (Result<()>, String) {
        self.setup_on(only, lines, model, || Swap::Off).await
    }

    async fn setup_on(
        &self,
        only: Option<Step>,
        lines: &[&str],
        model: Model,
        swap: fn() -> Swap,
    ) -> (Result<()>, String) {
        let typed = lines.iter().map(|line| format!("{line}\n")).collect::<String>();
        let (mut input, mut output) = (typed.as_bytes(), Vec::new());
        let mut console = Console::new(&mut input, &mut output, false);
        let ended = run_with(&self.file(), only, &mut console, model, swap).await;
        (ended, String::from_utf8(output).unwrap())
    }

    fn config(&self) -> Config {
        Config::load(Some(&self.file())).unwrap()
    }

    fn secret(&self, name: &str) -> Option<String> {
        self.config().secrets.get(name).map(|secret| secret.expose_secret().to_owned())
    }
}

fn bot(reads_messages: bool) -> Value {
    json!({"id": "42", "name": "Dobby", "flags": if reads_messages { 1 << 19 } else { 0 }})
}

fn key() -> String {
    "A".repeat(43)
}

#[tokio::test]
async fn a_first_run_asks_for_everything_and_never_repeats_a_secret() {
    let club = Club::new().await;
    let uri = club.services.uri();
    let lines = [
        "synthetic-discord",
        "y",
        "1",
        &uri,
        "synthetic-model",
        &uri,
        "y",
        "synthetic-id",
        "synthetic-access",
        "synthetic-dashboard",
        "dobby.example.org",
        "synthetic-composio",
        "",
        "",
        "",
    ];
    let (ended, said) = club.setup(None, &lines).await;
    ended.unwrap();
    assert!(!said.contains("synthetic"), "{said}");
    assert!(said.contains("./dobby start"), "{said}");

    let config = club.config();
    assert_eq!(config.discord.guild_id.unwrap().get(), 9);
    let v1 = format!("{uri}/v1");
    assert_eq!(config.model.base_url.as_deref(), Some(&*v1), "it finds the /v1 people forget");
    assert_eq!(config.model.name.as_deref(), Some("only-model"));
    assert_eq!(config.dashboard.url.as_deref(), Some(&*uri));
    assert_eq!(config.dashboard.sign_in_key, Some(key()));
    assert_eq!(config.site.url.as_deref(), Some("https://dobby.example.org"));
    assert_eq!(config.discord.api_url.as_deref(), Some(&*uri), "other settings stay");
    for (name, value) in [
        (DISCORD_TOKEN, "synthetic-discord"),
        (OWN_KEY, "synthetic-model"),
        (DASHBOARD_TOKEN, "synthetic-dashboard"),
        (DASHBOARD_ACCESS_ID, "synthetic-id"),
        (DASHBOARD_ACCESS_SECRET, "synthetic-access"),
        (COMPOSIO_API_KEY, "synthetic-composio"),
    ] {
        assert_eq!(club.secret(name).as_deref(), Some(value), "{name}");
    }
    assert_eq!(club.secret(LUMA_API_KEY), None);
    let settings = std::fs::read_to_string(club.file()).unwrap();
    assert!(!settings.contains("synthetic"), "secrets are not in dobby.toml");
}

#[tokio::test]
async fn it_goes_on_where_it_stopped() {
    let club = Club::new().await;
    let (ended, _) = club.setup(None, &["synthetic-discord", "y"]).await;
    let error = ended.unwrap_err();
    assert!(error.user_text().contains("./dobby setup"));
    assert!(club.config().discord.guild_id.is_some(), "what worked is saved");

    let uri = club.services.uri();
    let lines =
        ["1", &*uri, "synthetic-model", &uri, "n", "synthetic-dashboard", "", "", "", "", ""];
    let (ended, said) = club.setup(None, &lines).await;
    ended.unwrap();
    assert_eq!(said.matches("Already set").count(), 2, "{said}");
    assert_eq!(club.secret(DISCORD_TOKEN).as_deref(), Some("synthetic-discord"));
    assert_eq!(club.config().site.url, None);
}

#[tokio::test]
async fn one_value_changes_and_a_refused_one_never_replaces_it() {
    let club = Club::new().await;
    club.setup(Some(Step::Luma), &["synthetic-old"]).await.0.unwrap();
    club.first("/v1/api-keys/get-self", 401, json!({})).await;
    let (ended, said) = club.setup(Some(Step::Luma), &["2", "synthetic-wrong", ""]).await;
    ended.unwrap();
    assert!(said.contains("doesn't accept the key"), "{said}");
    assert_eq!(club.secret(LUMA_API_KEY).as_deref(), Some("synthetic-old"));

    club.setup(Some(Step::Luma), &["2", "two words", "synthetic-new"]).await.0.unwrap();
    assert_eq!(club.secret(LUMA_API_KEY).as_deref(), Some("synthetic-new"));
}

#[tokio::test]
async fn a_service_that_is_down_does_not_stop_setup() {
    let club = Club::new().await;
    club.first("/api/v3.1/connected_accounts", 503, json!({})).await;
    let (ended, said) = club.setup(Some(Step::Composio), &["synthetic-key", "y"]).await;
    ended.unwrap();
    assert!(said.contains("Save it anyway"), "{said}");
    assert_eq!(club.secret(COMPOSIO_API_KEY).as_deref(), Some("synthetic-key"));
}

#[tokio::test]
async fn it_waits_until_the_bot_reads_messages_and_is_in_a_server() {
    let club = Club::new().await;
    club.first("/api/v10/applications/@me", 200, bot(false)).await;
    let (ended, said) = club.setup(Some(Step::Discord), &["synthetic-discord", ""]).await;
    ended.unwrap();
    assert!(said.contains("Message Content Intent is still off"), "{said}");

    club.first("/api/v10/users/@me/guilds", 200, json!([])).await;
    club.first("/api/v10/users/@me/guilds", 200, json!([])).await;
    // Enter each time: when the bot was added, and for "this is the server".
    let (ended, said) = club.setup(Some(Step::Server), &["", "", ""]).await;
    ended.unwrap();
    assert!(said.contains(&live::invite(42)), "{said}");
    assert_eq!(said.matches("isn't in any server yet").count(), 1, "{said}");
    assert!(said.contains("\"Club\""));

    let two = json!([
        {"id": "9", "name": "Club", "permissions": ALL_PERMISSIONS},
        {"id": "10", "name": "Test", "permissions": "1024"},
    ]);
    club.first("/api/v10/users/@me/guilds", 200, two).await;
    let (ended, said) = club.setup(Some(Step::Server), &["4", "x", "2", "skip"]).await;
    ended.unwrap();
    assert_eq!(club.config().discord.guild_id.unwrap().get(), 10);
    assert!(said.contains("Send Messages") && !said.contains("View Channels,"), "{said}");
}

#[tokio::test]
async fn an_old_access_token_goes_when_the_dashboard_no_longer_needs_it() {
    let club = Club::new().await;
    let uri = club.services.uri();
    let with = [&*uri, "y", "synthetic-id", "synthetic-access", "synthetic-token"];
    club.setup(Some(Step::Dashboard), &with).await.0.unwrap();
    assert!(club.secret(DASHBOARD_ACCESS_ID).is_some());
    let strict = Mock::given(header("CF-Access-Client-Id", "synthetic-id"));
    strict.respond_with(ResponseTemplate::new(500)).with_priority(1).mount(&club.services).await;
    club.first("/api/agent/dobby/sign-in-key", 404, json!({})).await;
    let (ended, said) = club.setup(Some(Step::Dashboard), &[&*uri, "n", "synthetic-token-2"]).await;
    ended.unwrap();
    assert!(said.contains("can't open Dobby's page yet"), "{said}");
    assert_eq!(club.config().dashboard.sign_in_key, None, "the old key is gone too");
    assert_eq!(club.secret(DASHBOARD_ACCESS_ID), None);
    assert_eq!(club.secret(DASHBOARD_ACCESS_SECRET), None);
    assert_eq!(club.secret(DASHBOARD_TOKEN).as_deref(), Some("synthetic-token-2"));
}

#[tokio::test]
async fn broken_files_are_moved_only_when_the_person_agrees() {
    let club = Club::new().await;
    let whole = std::fs::read_to_string(club.file()).unwrap();
    std::fs::write(club.file(), "[model\nsynthetic").unwrap();
    let (ended, said) = club.setup(Some(Step::Page), &["n"]).await;
    assert_eq!(ended.unwrap_err().kind(), ErrorKind::NotConfigured);
    assert!(said.contains("line 1") && !said.contains("synthetic"), "{said}");
    assert!(std::fs::read_to_string(club.file()).unwrap().contains("synthetic"));
    club.setup(Some(Step::Page), &["y", ""]).await.0.unwrap();
    let old = club.folder.path().join("dobby.toml.broken");
    assert!(std::fs::read_to_string(old).unwrap().contains("synthetic"));

    std::fs::write(club.file(), whole).unwrap();
    std::fs::create_dir_all(club.folder.path().join("secrets")).unwrap();
    std::fs::write(club.folder.path().join("secrets/luma-api-key"), "").unwrap();
    club.setup(Some(Step::Page), &["http://dobby.example.org", ""]).await.0.unwrap();
    assert_eq!(club.secret(LUMA_API_KEY), None);
}

#[tokio::test]
async fn an_earlier_broken_file_is_kept_too() {
    let club = Club::new().await;
    for text in ["[first", "[second"] {
        std::fs::write(club.file(), text).unwrap();
        club.setup(Some(Step::Page), &["y", ""]).await.0.unwrap();
    }
    for (name, text) in [("dobby.toml.broken", "[first"), ("dobby.toml.broken-2", "[second")] {
        assert_eq!(std::fs::read_to_string(club.folder.path().join(name)).unwrap(), text);
    }
}

#[tokio::test]
async fn a_bot_token_that_stopped_working_is_asked_for_again() {
    let club = Club::new().await;
    club.setup(Some(Step::Discord), &["synthetic-old"]).await.0.unwrap();
    club.first("/api/v10/applications/@me", 401, json!({})).await;
    let (ended, said) = club.setup(Some(Step::Server), &["synthetic-new", "y"]).await;
    ended.unwrap();
    assert!(said.contains("doesn't accept the bot token"), "{said}");
    assert_eq!(club.secret(DISCORD_TOKEN).as_deref(), Some("synthetic-new"));
    assert!(club.config().discord.guild_id.is_some());

    // The same when all is set and setup runs from the start.
    club.first("/api/v10/applications/@me", 401, json!({})).await;
    let (_, said) = club.setup(None, &["synthetic-newest"]).await;
    assert_eq!(club.secret(DISCORD_TOKEN).as_deref(), Some("synthetic-newest"), "{said}");
}

#[tokio::test]
async fn while_discord_is_down_another_token_can_be_given() {
    let club = Club::new().await;
    club.setup(Some(Step::Discord), &["synthetic-old"]).await.0.unwrap();
    club.first("/api/v10/applications/@me", 503, json!({})).await;
    club.first("/api/v10/applications/@me", 503, json!({})).await;
    let (ended, _) = club.setup(Some(Step::Server), &["", "new", "synthetic-new", "y"]).await;
    ended.unwrap();
    assert_eq!(club.secret(DISCORD_TOKEN).as_deref(), Some("synthetic-new"));
}

#[tokio::test]
async fn a_bot_in_the_wrong_server_can_be_moved() {
    let club = Club::new().await;
    club.setup(Some(Step::Discord), &["synthetic-discord"]).await.0.unwrap();
    let wrong = json!([{"id": "10", "name": "Trial", "permissions": ALL_PERMISSIONS}]);
    club.first("/api/v10/users/@me/guilds", 200, wrong).await;
    let (ended, said) = club.setup(Some(Step::Server), &["n", "", "y"]).await;
    ended.unwrap();
    assert!(said.contains("\"Trial\"") && said.contains(&live::invite(42)), "{said}");
    assert_eq!(club.config().discord.guild_id.unwrap().get(), 9);

    let two = json!([
        {"id": "10", "name": "Trial", "permissions": ALL_PERMISSIONS},
        {"id": "11", "name": "Other", "permissions": ALL_PERMISSIONS},
    ]);
    club.first("/api/v10/users/@me/guilds", 200, two).await;
    let (ended, said) = club.setup(Some(Step::Server), &["3", "", "y"]).await;
    ended.unwrap();
    assert!(said.contains("3. Another server"), "{said}");
}

#[tokio::test]
async fn what_was_left_undone_is_named_in_the_next_run() {
    let club = Club::new().await;
    club.first("/api/v10/applications/@me", 200, bot(false)).await;
    assert!(club.setup(Some(Step::Discord), &["synthetic-discord"]).await.0.is_err());
    club.first("/api/v10/applications/@me", 200, bot(false)).await;
    let (_, said) = club.setup(None, &["", "y"]).await;
    assert!(said.contains("Message Content Intent is still off"), "{said}");
    assert!(club.config().discord.guild_id.is_some());

    // The first two parts each ask Discord for the servers.
    let lacking = json!([{"id": "9", "name": "Club", "permissions": "1024"}]);
    club.first("/api/v10/users/@me/guilds", 200, lacking.clone()).await;
    club.first("/api/v10/users/@me/guilds", 200, lacking).await;
    let (_, said) = club.setup(None, &[""]).await;
    assert_eq!(said.matches("Dobby still needs these permissions").count(), 1, "{said}");
    assert!(said.contains("3 of 8"), "it goes on: {said}");

    let elsewhere = json!([{"id": "10", "name": "Other", "permissions": ALL_PERMISSIONS}]);
    club.first("/api/v10/users/@me/guilds", 200, elsewhere.clone()).await;
    club.first("/api/v10/users/@me/guilds", 200, elsewhere).await;
    let (_, said) = club.setup(None, &["y"]).await;
    assert!(said.contains("no longer in the server"), "{said}");
    assert_eq!(club.config().discord.guild_id.unwrap().get(), 9);
}

#[tokio::test]
async fn a_wrong_model_key_is_not_called_a_wrong_address() {
    let club = Club::new().await;
    club.first("/v1/models", 401, json!({})).await;
    let uri = club.services.uri();
    // An address can be corrected before its key is given.
    let lines = ["1", "https://typo.example.org", "", &*uri, "synthetic-wrong", "synthetic-model"];
    let (ended, said) = club.setup(Some(Step::Model), &lines).await;
    ended.unwrap();
    assert!(said.contains("doesn't accept the key"), "{said}");
    assert!(!said.contains("no OpenAI-compatible model"), "{said}");
    assert_eq!(club.secret(OWN_KEY).as_deref(), Some("synthetic-model"));
}

#[tokio::test]
async fn after_a_wrong_dashboard_token_only_the_token_is_asked_for_again() {
    let club = Club::new().await;
    let uri = club.services.uri();
    let wrong = json!({"error": {"code": "unauthorized"}});
    club.first("/api/agent/dobby/officers", 401, wrong).await;
    let access = [&*uri, "y", "synthetic-id", "synthetic-access"];
    let lines = [&access[..], &["synthetic-wrong", "synthetic-dashboard"]].concat();
    let (ended, said) = club.setup(Some(Step::Dashboard), &lines).await;
    ended.unwrap();
    assert!(said.contains("doesn't accept Dobby's token"), "{said}");
    assert_eq!(club.secret(DASHBOARD_TOKEN).as_deref(), Some("synthetic-dashboard"));
    assert_eq!(club.secret(DASHBOARD_ACCESS_ID).as_deref(), Some("synthetic-id"));
    assert_eq!(club.config().dashboard.url.as_deref(), Some(&*uri));

    // The address may be the wrong one after all.
    let forbidden = json!({"error": {"code": "forbidden"}});
    club.first("/api/agent/dobby/officers", 403, forbidden).await;
    let lines = [&*uri, "n", "synthetic-wrong", "", &uri, "n", "synthetic-other"];
    club.setup(Some(Step::Dashboard), &lines).await.0.unwrap();
    assert_eq!(club.secret(DASHBOARD_TOKEN).as_deref(), Some("synthetic-other"));

    // Anything else in front of it: the address is asked for again.
    club.first("/api/agent/dobby/officers", 302, json!({})).await;
    let lines = [&*uri, "n", "synthetic-token", &uri, "n", "synthetic-token"];
    let (ended, said) = club.setup(Some(Step::Dashboard), &lines).await;
    ended.unwrap();
    assert!(said.contains("Check the address"), "{said}");
}

#[tokio::test]
async fn a_model_without_tools_is_named_and_can_be_kept() {
    let club = Club::new().await;
    Mock::given(path("/v1/chat/completions"))
        .respond_with(|request: &wiremock::Request| model_answers(request, "tools"))
        .with_priority(1)
        .mount(&club.services)
        .await;
    let uri = club.services.uri();
    let lines = ["1", &*uri, "synthetic-first", "n", &uri, "synthetic-model", "y"];
    let (ended, said) = club.setup(Some(Step::Model), &lines).await;
    ended.unwrap();
    assert!(said.contains("--enable-auto-tool-choice"), "{said}");
    assert_eq!(club.secret(OWN_KEY).as_deref(), Some("synthetic-model"));
}

#[tokio::test]
async fn an_optional_value_can_be_kept_or_removed() {
    let club = Club::new().await;
    club.setup(Some(Step::Luma), &["synthetic-luma"]).await.0.unwrap();
    club.setup(Some(Step::Luma), &["1"]).await.0.unwrap();
    assert!(club.secret(LUMA_API_KEY).is_some());
    club.setup(Some(Step::Luma), &["3"]).await.0.unwrap();
    assert_eq!(club.secret(LUMA_API_KEY), None);

    club.setup(Some(Step::Page), &["dobby.example.org"]).await.0.unwrap();
    club.setup(Some(Step::Page), &["1"]).await.0.unwrap();
    assert!(club.config().site.url.is_some());
    club.setup(Some(Step::Page), &["3"]).await.0.unwrap();
    assert_eq!(club.config().site.url, None);
}

#[tokio::test]
async fn it_finds_out_how_to_ask_a_model_that_thinks_or_refuses_the_switch() {
    for (lacks, thinking) in [
        ("switch", Thinking::Never),
        ("silence", Thinking::On),
        ("switch and tools", Thinking::Never),
        ("silence and tools", Thinking::On),
        ("silence and response_format", Thinking::On),
    ] {
        let is_fine = !lacks.contains("and");
        let club = Club::new().await;
        Mock::given(path("/v1/chat/completions"))
            .respond_with(move |request: &wiremock::Request| model_answers(request, lacks))
            .with_priority(1)
            .mount(&club.services)
            .await;
        let uri = club.services.uri();
        let lines = ["1", &*uri, "synthetic-model", "y"];
        let lines = if is_fine { &lines[..3] } else { &lines[..] };
        let (ended, said) = club.setup(Some(Step::Model), lines).await;
        ended.unwrap();
        assert_eq!(!said.contains("Save it anyway"), is_fine, "{said}");
        assert_eq!(club.config().model.thinking, thinking);
    }
}

#[tokio::test]
async fn a_dashboard_that_is_away_for_a_moment_does_not_close_dobbys_page() {
    let club = Club::new().await;
    let uri = club.services.uri();
    let known = async |address: &str, lines: &[&str]| {
        let lines = [&[address, "n", "synthetic-token"][..], lines].concat();
        let (ended, said) = club.setup(Some(Step::Dashboard), &lines).await;
        ended.unwrap();
        assert!(!said.contains("After its next update"), "{said}");
        club.config().dashboard.sign_in_key
    };
    assert_eq!(known(&uri, &[]).await, Some(key()));
    club.first("/api/agent/dobby/sign-in-key", 500, json!({})).await;
    assert_eq!(known(&uri, &[]).await, Some(key()), "the key could not be read");
    club.first("/api/agent/dobby/officers", 500, json!({})).await;
    assert_eq!(known(&uri, &["y"]).await, Some(key()), "saved without a check");
    let elsewhere = uri.replace("127.0.0.1", "localhost");
    club.first("/api/agent/dobby/officers", 500, json!({})).await;
    assert_eq!(known(&elsewhere, &["y"]).await, None, "another dashboard has another key");
}

#[tokio::test]
async fn a_tunnel_beside_dobby_is_set_up_and_taken_away_with_its_address() {
    let club = Club::new().await;
    let uri = club.services.uri();
    let token = page::synthetic_token();
    let command = format!("sudo cloudflared service install {token}");
    let (ended, said) =
        club.setup(Some(Step::Page), &["Tunnel", "synthetic", &command, &uri]).await;
    ended.unwrap();
    assert!(said.contains("Never use the command of the dashboard's tunnel"), "{said}");
    assert!(said.contains("There is no token in that") && !said.contains("synthetic"), "{said}");
    assert!(!said.contains(&token), "{said}");
    assert!(
        said.contains("http://dobby:8080") && said.contains("before the tunnel runs"),
        "{said}"
    );
    assert_eq!(club.secret(TUNNEL_TOKEN), Some(token.clone()));
    assert_eq!(club.config().site.url, Some(uri.clone()));

    // Again, with the token it has.
    let alive = serde_json::from_str(crate::health::ALIVE).unwrap();
    club.answer("/health/live", 200, alive).await;
    let (ended, said) = club.setup(Some(Step::Page), &["2", "tunnel", "", &uri]).await;
    ended.unwrap();
    assert!(said.contains("Works: Dobby's page answers there."), "{said}");
    assert_eq!(club.secret(TUNNEL_TOKEN), Some(token.clone()));

    // An address of their own ends the tunnel, and so does removing the page.
    club.setup(Some(Step::Page), &["2", "dobby.example.org"]).await.0.unwrap();
    assert_eq!(club.secret(TUNNEL_TOKEN), None);
    club.setup(Some(Step::Page), &["2", "tunnel", &token, &uri]).await.0.unwrap();
    assert!(club.secret(TUNNEL_TOKEN).is_some());
    club.setup(Some(Step::Page), &["3"]).await.0.unwrap();
    assert_eq!((club.secret(TUNNEL_TOKEN), club.config().site.url), (None, None));
}

#[tokio::test]
async fn no_token_changes_nothing() {
    let club = Club::new().await;
    club.setup(Some(Step::Page), &["tunnel", ""]).await.0.unwrap();
    assert_eq!((club.secret(TUNNEL_TOKEN), club.config().site.url), (None, None));
}

#[tokio::test]
async fn recording_is_added_only_when_someone_wants_it() {
    let club = Club::new().await;
    let has_model = || speech_model::is_installed(club.folder.path());
    let (ended, said) = club.setup(Some(Step::Speech), &[""]).await;
    ended.unwrap();
    assert!(said.contains("NVIDIA") && said.contains("CC BY 4.0"), "{said}");
    assert!(!has_model());

    let model = small_model(true).await;
    let (ended, said) = club.setup_with(Some(Step::Speech), &["y"], model).await;
    ended.unwrap();
    assert!(said.contains("Installed."), "{said}");
    assert!(has_model());

    let model = small_model(true).await;
    club.setup_with(Some(Step::Speech), &[""], model).await.0.unwrap();
    assert!(has_model());
    let model = small_model(true).await;
    let (ended, said) = club.setup_with(Some(Step::Speech), &["y"], model).await;
    ended.unwrap();
    assert!(said.contains("Removed.") && !has_model(), "{said}");
}

#[tokio::test]
async fn it_says_before_the_download_that_this_machine_cannot_record() {
    let club = Club::new().await;
    let cases: [(fn() -> Swap, _); 4] = [
        (|| Swap::OnDisk, Some("moves memory to its disk")),
        (|| Swap::Unknown, Some("can't tell")),
        (|| Swap::InMemory, None),
        (|| Swap::Off, None),
    ];
    for (look, problem) in cases {
        let (ended, said) =
            club.setup_on(Some(Step::Speech), &[""], small_model(true).await, look).await;
        ended.unwrap();
        let (before, _) = said.split_once("Record meetings in person?").unwrap();
        assert_eq!(before.contains("docs/install.md#swap"), problem.is_some(), "{said}");
        assert!(problem.is_none_or(|problem| before.contains(problem)), "{said}");
    }
}

#[tokio::test]
async fn an_earlier_speech_model_stays_until_the_new_one_is_there() {
    let club = Club::new().await;
    let data_dir = club.folder.path();
    let earlier = earlier_model(data_dir);
    let model = small_model(false).await;
    let (ended, said) = club.setup_with(Some(Step::Speech), &["y"], model).await;
    ended.unwrap_err();
    assert!(said.contains("Get the new one?"), "{said}");
    assert_eq!(folder(data_dir), earlier);
    // Enter, to both questions.
    let model = small_model(true).await;
    club.setup_with(Some(Step::Speech), &["", ""], model).await.0.unwrap();
    assert_eq!(folder(data_dir), earlier);

    let model = small_model(true).await;
    club.setup_with(Some(Step::Speech), &["y"], model).await.0.unwrap();
    assert!(!earlier.exists());
    assert_eq!(small_model(true).await.look(data_dir, true), Found::Right);

    earlier_model(data_dir);
    std::fs::remove_dir_all(folder(data_dir)).unwrap();
    let model = small_model(true).await;
    club.setup_with(Some(Step::Speech), &["n", "y"], model).await.0.unwrap();
    assert!(!earlier.exists());
}

#[tokio::test]
async fn a_damaged_speech_model_is_repaired_in_one_go() {
    let club = Club::new().await;
    let data_dir = club.folder.path();
    let model = small_model(true).await;
    club.setup_with(Some(Step::Speech), &["y"], model).await.0.unwrap();
    damage_model(data_dir);
    let model = small_model(true).await;
    let (ended, said) = club.setup_with(Some(Step::Speech), &["y"], model).await;
    ended.unwrap();
    assert!(said.contains("is damaged") && said.contains("Installed."), "{said}");
    assert_eq!(small_model(true).await.look(data_dir, true), Found::Right);
}

#[tokio::test]
async fn without_the_speech_model_the_rest_is_set_up_all_the_same() {
    let club = Club::new().await;
    let model = small_model(false).await;
    let (ended, _) = club.setup_with(Some(Step::Speech), &["y"], model).await;
    assert!(ended.unwrap_err().user_text().contains("can't be downloaded now"));
    // Enter deletes nothing of what was downloaded. Whoever doesn't want it any more keeps nothing of it.
    let downloaded = club.folder.path().join("speech");
    club.setup(Some(Step::Speech), &["", ""]).await.0.unwrap();
    assert!(downloaded.exists());
    club.setup(Some(Step::Speech), &["n", "y"]).await.0.unwrap();
    assert!(!downloaded.exists());

    let uri = club.services.uri();
    let lines =
        ["synthetic-discord", "y", "1", &uri, "synthetic-model", &uri, "n", "synthetic-token"];
    let lines = [&lines[..], &["", "", "", "y", ""]].concat();
    let (ended, said) = club.setup_with(None, &lines, small_model(false).await).await;
    ended.unwrap();
    assert!(said.contains("can't be downloaded now") && said.contains("./dobby start"), "{said}");
}
