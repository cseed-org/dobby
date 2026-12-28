use super::*;
use crate::setup::live::tests::{hosted_answers, model_answers};
use dobby_core::{
    access::AccessPolicy,
    ids::{ChannelId, RoleId},
};
use serde_json::{Value, json};
use wiremock::{Mock, MockServer, ResponseTemplate, matchers::path};

/// Everything set up, and answering as it should.
async fn healthy() -> (tempfile::TempDir, MockServer, Config) {
    let (folder, services) = (tempfile::tempdir().unwrap(), MockServer::start().await);
    let uri = services.uri();
    let settings = format!(
        "data_dir = '{}'\n[discord]\nguild_id = '9'\napi_url = '{uri}'\n\
         [model]\nbase_url = '{uri}/v1'\nname = 'small'\n\
         [dashboard]\nurl = '{uri}'\nsign_in_key = '{}'\n[site]\nurl = '{uri}'\ntunnel_url = '{uri}'\n\
         [connectors]\ncomposio_url = '{uri}'\nluma_url = '{uri}'\n",
        folder.path().display(),
        "A".repeat(43),
    );
    std::fs::write(folder.path().join("dobby.toml"), settings).unwrap();
    std::fs::create_dir(folder.path().join("secrets")).unwrap();
    for (_, _, name) in SECRET_FILES {
        let file = folder.path().join("secrets").join(name);
        std::fs::write(&file, "synthetic-secret").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600)).unwrap();
        }
    }
    for (place, body) in [
        ("/api/v10/applications/@me", json!({"id": "42", "name": "Dobby", "flags": 1 << 19})),
        (
            "/api/v10/users/@me/guilds",
            json!([{"id": "9", "name": "Club", "permissions": "326417583104"}]),
        ),
        ("/v1/models", json!({"data": [{"id": "small"}]})),
        (
            "/api/agent/dobby/officers",
            json!({"officers": [{"active": false, "discordId": null}, {"active": true, "discordId": "1"}]}),
        ),
        ("/api/agent/dobby/request-options", json!({"funds": []})),
        ("/api/agent/dobby/sign-in-key", json!({"publicKey": "A".repeat(43)})),
        ("/ready", json!({"status": 200, "readyConnections": 4})),
        ("/health/live", serde_json::from_str(crate::health::ALIVE).unwrap()),
        ("/api/v3.1/connected_accounts", json!({})),
        ("/v1/api-keys/get-self", json!({})),
    ] {
        let answer = ResponseTemplate::new(200).set_body_json(body);
        let mock = Mock::given(path(place)).respond_with(answer);
        mock.with_priority(5).mount(&services).await;
    }
    Mock::given(path("/v1/chat/completions"))
        .respond_with(|request: &wiremock::Request| model_answers(request, "nothing"))
        .with_priority(5)
        .mount(&services)
        .await;
    let refusal =
        ResponseTemplate::new(400).set_body_json(json!({"error": {"code": "bad_request"}}));
    let meetings = Mock::given(path("/api/agent/dobby/meetings")).respond_with(refusal);
    meetings.with_priority(5).mount(&services).await;
    let config = Config::load(Some(&folder.path().join("dobby.toml"))).unwrap();
    (folder, services, config)
}

async fn look(check: Check, config: &Config) -> Finding {
    let mut found = examine(check, config, &Live::new(config).unwrap(), true).await;
    assert_eq!(found.len(), 1);
    found.remove(0)
}

/// All but the settings, which have simulated addresses here, and this computer's own swap.
const CHECKS: [Check; 9] = [
    Check::Files,
    Check::Database,
    Check::Discord,
    Check::Model,
    Check::Dashboard,
    Check::Tunnel,
    Check::Page,
    Check::Composio,
    Check::Luma,
];

#[tokio::test]
async fn a_healthy_installation_has_nothing_to_fix_and_shows_no_value() {
    let (_folder, services, config) = healthy().await;
    let mut lines = Vec::new();
    assert!(run(&CHECKS, &config, |line| lines.push(line)).await.unwrap(), "{lines:#?}");
    let asking = lines.iter().position(|line| line.contains("If it is asleep")).unwrap();
    assert!(lines[asking + 1].contains("model"), "said before the wait: {lines:#?}");
    lines.remove(asking);
    assert_eq!(lines.len(), CHECKS.len());
    for line in lines {
        assert!(line.starts_with("ok ") && !line.contains('\n'), "{line}");
        assert!(!line.contains("synthetic") && !line.contains(&services.uri()), "{line}");
    }
    assert!(matches!(look(Check::Settings, &config).await, Finding::Warning(_)));
}

#[tokio::test]
async fn an_empty_installation_says_what_to_run() {
    let folder = tempfile::tempdir().unwrap();
    let config = Config { data_dir: folder.path().to_owned(), ..Config::default() };
    let mut lines = Vec::new();
    assert!(!run(&CHECKS, &config, |line| lines.push(line)).await.unwrap());
    let broken: Vec<_> = lines.iter().filter(|line| line.starts_with("BROKEN")).collect();
    assert_eq!(broken.len(), 3, "{lines:#?}");
    assert!(broken.iter().all(|line| line.contains(NOT_SET_UP)));
    assert!(matches!(look(Check::Luma, &config).await, Finding::Unused(_)));
    assert!(matches!(look(Check::Speech, &config).await, Finding::Unused(_)));
    assert!(matches!(look(Check::Page, &config).await, Finding::Warning(_)));
}

#[tokio::test]
async fn each_fault_is_named_with_its_fix() {
    let lacking = json!([{"id": "9", "name": "Club", "permissions": "1024"}]);
    let elsewhere = json!([{"id": "10", "name": "Other", "permissions": "8"}]);
    let no_intent = json!({"id": "42", "name": "Dobby", "flags": 0});
    let forbidden = json!({"error": {"code": "forbidden"}});
    let cases: [(Check, &str, u16, Value, &str); 13] = [
        (Check::Discord, "/api/v10/applications/@me", 401, json!({}), "bot token"),
        (Check::Discord, "/api/v10/applications/@me", 200, no_intent, "Message Content"),
        (Check::Discord, "/api/v10/users/@me/guilds", 200, lacking, "Send Messages"),
        (Check::Discord, "/api/v10/users/@me/guilds", 200, elsewhere, "not in its server"),
        (Check::Model, "/v1/models", 200, json!({"data": [{"id": "large"}]}), "chosen model"),
        (Check::Model, "/v1/chat/completions", 400, json!({}), "plain question"),
        (Check::Dashboard, "/api/agent/dobby/officers", 302, json!({}), "Cloudflare Access"),
        (
            Check::Dashboard,
            "/api/agent/dobby/sign-in-key",
            200,
            json!({"publicKey": format!("{}A", "B".repeat(42))}),
            "another key",
        ),
        (
            Check::Dashboard,
            "/api/agent/dobby/request-options",
            403,
            forbidden.clone(),
            "dobby:requests",
        ),
        (Check::Dashboard, "/api/agent/dobby/meetings", 403, forbidden, "dobby:write"),
        (Check::Page, "/health/live", 502, json!({}), "tunnel"),
        (Check::Composio, "/api/v3.1/connected_accounts", 401, json!({}), "key"),
        (Check::Luma, "/v1/api-keys/get-self", 403, json!({}), "key"),
    ];
    for (check, place, status, body, says) in cases {
        let (_folder, services, config) = healthy().await;
        let answer = ResponseTemplate::new(status).set_body_json(body);
        let mock = Mock::given(path(place)).respond_with(answer);
        mock.with_priority(1).mount(&services).await;
        let line = look(check, &config).await.line(check);
        assert!(line.starts_with("BROKEN") && line.contains("Fix: "), "{line}");
        assert!(line.contains(says), "{line}");
    }
    let (_folder, services, config) = healthy().await;
    let mock = Mock::given(path("/api/agent/dobby/sign-in-key"));
    mock.respond_with(ResponseTemplate::new(404)).with_priority(1).mount(&services).await;
    assert!(matches!(look(Check::Dashboard, &config).await, Finding::Warning(_)));

    let (_folder, services, config) = healthy().await;
    let nobody = ResponseTemplate::new(200).set_body_json(json!({"officers": []}));
    let mock = Mock::given(path("/api/agent/dobby/officers")).respond_with(nobody);
    mock.with_priority(1).mount(&services).await;
    let line = look(Check::Dashboard, &config).await.line(Check::Dashboard);
    assert!(line.starts_with("WARNING") && line.contains("no active officer"), "{line}");
}

#[tokio::test]
async fn it_asks_the_provider_that_was_chosen() {
    for provider in [Provider::OpenAi, Provider::Anthropic] {
        let (folder, services, mut config) = healthy().await;
        config.model.provider = provider;
        config.model.api_url = Some(format!("{}/hosted", services.uri()));
        let models = ResponseTemplate::new(200).set_body_json(json!({"data": [{"id": "other"}]}));
        Mock::given(path("/hosted/models")).respond_with(models).mount(&services).await;
        for place in ["/hosted/responses", "/hosted/messages"] {
            let answer = |request: &wiremock::Request| hosted_answers(request, "nothing");
            Mock::given(path(place)).respond_with(answer).mount(&services).await;
        }
        let mut lines = Vec::new();
        assert!(run(&[Check::Model], &config, |line| lines.push(line)).await.unwrap(), "{lines:?}");
        assert!(!lines[0].contains("asleep"), "{lines:?}");
        let asked = services.received_requests().await.unwrap();
        assert!(asked.iter().all(|request| request.url.path().starts_with("/hosted/")));
        assert!(look(Check::Settings, &config).await.line(Check::Settings).contains("provider"));

        // The keys for the others are still there, and stay there.
        let file = config.secret_file(provider.key_variable()).unwrap();
        std::fs::remove_file(file).unwrap();
        config.secrets = Config::load(Some(&folder.path().join("dobby.toml"))).unwrap().secrets;
        assert!(look(Check::Model, &config).await.line(Check::Model).contains("not set up"));
        assert_eq!(services.received_requests().await.unwrap().len(), asked.len());
    }
}

#[tokio::test]
async fn a_key_that_ends_soon_is_named() {
    let (_folder, _services, config) = healthy().await;
    let store = Store::open(&config.database()).unwrap();
    let now = config.clock().unwrap().now();
    for (days, is_soon) in [(29, true), (31, false)] {
        let key_ends = Some(now + jiff::SignedDuration::from_hours(days * 24));
        let known = dobby_app::dashboard::status::Known { key_ends, ..Default::default() };
        store.settings().set(&KNOWN, &known, None, now).await.unwrap();
        let line = look(Check::Dashboard, &config).await.line(Check::Dashboard);
        assert_eq!(line.contains("Dobby's key ends on"), is_soon, "{line}");
        assert_eq!(line.starts_with("WARNING"), is_soon, "{line}");
    }
}

/// This address reaches the simulated services, but isn't one that only this machine can use.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn nothing_is_sent_to_an_address_that_run_refuses() {
    let (_folder, services, mut config) = healthy().await;
    let open = |path: &str| Some(format!("http://0.0.0.0:{}{path}", services.address().port()));
    config.discord.api_url = open("");
    config.model.base_url = open("/v1");
    config.dashboard.url = open("");
    config.site.url = open("");
    config.connectors.composio_url = open("");
    config.connectors.luma_url = open("");
    for check in
        [Check::Discord, Check::Model, Check::Dashboard, Check::Page, Check::Composio, Check::Luma]
    {
        let line = look(check, &config).await.line(check);
        assert!(line.starts_with("BROKEN") && line.contains("must start with https://"), "{line}");
        assert!(!line.contains("0.0.0.0"), "{line}");
        assert!(services.received_requests().await.unwrap().is_empty(), "{line}");
    }
    config.model.api_url = open("");
    for provider in [Provider::OpenAi, Provider::Anthropic] {
        config.model.provider = provider;
        let line = look(Check::Model, &config).await.line(Check::Model);
        assert!(line.contains("must start with https://"), "{line}");
        assert!(services.received_requests().await.unwrap().is_empty(), "{line}");
    }
    assert!(crate::discord::connect(&config).is_err());
}

#[test]
fn a_disk_that_fills_up_is_named_before_it_is_full() {
    assert!(matches!(space(Space::AlmostNone(99)), Finding::Broken(_)));
    assert!(matches!(space(Space::Low(100)), Finding::Warning(_)));
    assert_eq!(space(Space::Enough(2048)), Finding::Good("2 GB left".into()));
    assert!(matches!(space(Space::Unknown), Finding::Warning(_)));
}

#[test]
fn it_says_whether_dobby_runs_with_the_settings_as_they_are() {
    let folder = tempfile::tempdir().unwrap();
    let file = folder.path().join("dobby.toml");
    let write = |text: &str| {
        std::fs::write(&file, format!("data_dir = '{}'\n{text}", folder.path().display())).unwrap();
    };
    let look = || running(&Config::load(Some(&file)).unwrap());
    write("");
    assert!(matches!(look(), Finding::Unused(_)), "nothing is set up yet");
    let secret = folder.path().join("secrets/discord-token");
    std::fs::create_dir(secret.parent().unwrap()).unwrap();
    std::fs::write(&secret, "synthetic").unwrap();
    assert!(matches!(look(), Finding::Warning(text) if text.contains("./dobby start")));

    let start = || {
        let lock = lock::DataLock::take(folder.path()).unwrap();
        lock.note_settings(&Config::load(Some(&file)).unwrap()).unwrap();
        lock
    };
    let is_old = || matches!(look(), Finding::Broken(text) if text.contains("./dobby restart"));
    let back = |file: &Path| {
        let long_ago = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1);
        std::fs::File::options().write(true).open(file).unwrap().set_modified(long_ago).unwrap();
    };
    let lock = start();
    assert!(matches!(look(), Finding::Good(_)));
    // Also when the clock went back in between.
    back(&secret);
    assert!(is_old());
    drop(lock);
    let lock = start();
    assert!(matches!(look(), Finding::Good(_)));
    back(&file);
    assert!(is_old());
    drop(lock);
    let lock = start();
    std::fs::remove_file(&secret).unwrap();
    assert!(is_old());
    drop(lock);
    assert!(matches!(look(), Finding::Unused(_)));
}

#[tokio::test]
async fn the_tunnel_and_the_page_are_told_apart() {
    let (_folder, services, mut config) = healthy().await;
    let page = Mock::given(path("/health/live")).respond_with(ResponseTemplate::new(502));
    page.with_priority(2).mount(&services).await;
    let line = look(Check::Page, &config).await.line(Check::Page);
    assert!(line.starts_with("BROKEN") && line.contains("http://dobby:8080"), "{line}");
    assert!(matches!(look(Check::Tunnel, &config).await, Finding::Good(_)));

    let tunnel = Mock::given(path("/ready")).respond_with(ResponseTemplate::new(503));
    tunnel.with_priority(2).mount(&services).await;
    let line = look(Check::Tunnel, &config).await.line(Check::Tunnel);
    assert!(!line.starts_with("ok ") && line.contains("7844"), "{line}");
    // Nothing listens there.
    config.site.tunnel_url = Some("http://127.0.0.1:1".into());
    let line = look(Check::Tunnel, &config).await.line(Check::Tunnel);
    assert!(!line.starts_with("ok ") && line.contains("isn't running"), "{line}");

    config.secrets = crate::config::Secrets::default();
    assert!(matches!(look(Check::Tunnel, &config).await, Finding::Unused(_)));
    let line = look(Check::Page, &config).await.line(Check::Page);
    assert!(!line.starts_with("ok ") && !line.contains("http://dobby:8080"), "{line}");
}

#[tokio::test]
async fn a_wrong_clock_is_named_with_how_wrong_it_is() {
    let exact = crate::clock::wrong(jiff::SignedDuration::from_secs(45)).unwrap();
    assert!(exact.contains("45 seconds fast"), "{exact}");
    for (seconds, says) in [
        (0, None),
        (-25, None),
        // Discord's answer has whole seconds only, so it can also be 46.
        (45, Some(" seconds fast")),
        (-630, Some("10 minutes slow")),
        (7500, Some("2 hours fast")),
        (3 * 86_400 + 60, Some("3 days fast")),
    ] {
        let (_folder, services, config) = healthy().await;
        // Discord's clock is the other way round.
        let time = jiff::Timestamp::now() - jiff::SignedDuration::from_secs(seconds);
        let date = time.strftime("%a, %d %b %Y %H:%M:%S GMT").to_string();
        let answer =
            ResponseTemplate::new(200).set_body_json(json!({})).insert_header("Date", &*date);
        let mock = Mock::given(path("/api/v10/gateway")).respond_with(answer);
        mock.with_priority(1).mount(&services).await;
        let line = look(Check::Clock, &config).await.line(Check::Clock);
        match says {
            None => assert!(line.starts_with("ok "), "{line}"),
            Some(says) => assert!(line.starts_with("BROKEN") && line.contains(says), "{line}"),
        }
    }
    let (_folder, services, mut config) = healthy().await;
    let mock = Mock::given(path("/api/v10/gateway")).respond_with(ResponseTemplate::new(503));
    mock.with_priority(1).mount(&services).await;
    assert!(matches!(look(Check::Clock, &config).await, Finding::Warning(_)));
    config.secrets = crate::config::Secrets::default();
    assert!(matches!(look(Check::Clock, &config).await, Finding::Unused(_)));
}

#[test]
fn swap_on_a_disk_or_unknown_fails() {
    assert!(matches!(judge(&Swap::OnDisk), Finding::Broken(_)));
    assert!(matches!(judge(&Swap::Unknown), Finding::Broken(_)));
    assert!(matches!(judge(&Swap::InMemory), Finding::Good(_)));
    assert!(matches!(judge(&Swap::Off), Finding::Good(_)));
}

#[tokio::test]
async fn a_damaged_database_is_found_and_left_alone() {
    let (folder, _services, config) = healthy().await;
    drop(Store::open(&config.database()).unwrap());
    assert_eq!(look(Check::Database, &config).await, Finding::Good("whole".into()));
    std::fs::write(folder.path().join("dobby.sqlite3"), "damaged").unwrap();
    assert!(matches!(look(Check::Database, &config).await, Finding::Broken(_)));
    assert_eq!(std::fs::read(config.database()).unwrap(), b"damaged");
}

#[tokio::test]
async fn it_says_whether_a_channel_for_approvals_is_chosen() {
    let (_folder, _services, config) = healthy().await;
    let warns = async || matches!(look(Check::Approvals, &config).await, Finding::Warning(_));
    assert!(warns().await, "before the first start");
    let store = Store::open(&config.database()).unwrap();
    assert!(warns().await);
    let now = jiff::Timestamp::UNIX_EPOCH;
    for (channel, expected) in [(Some(ChannelId::new(7)), false), (None, true)] {
        store.settings().set(&APPROVALS_CHANNEL, &channel, None, now).await.unwrap();
        assert_eq!(warns().await, expected, "also while Dobby runs");
    }
    drop(store);
    std::fs::write(config.database(), "damaged").unwrap();
    let line = look(Check::Approvals, &config).await.line(Check::Approvals);
    assert!(line.contains("can't tell") && line.contains("doctor database"), "{line}");
}

#[tokio::test]
async fn it_says_which_kind_of_person_sees_every_channel_without_being_an_officer() {
    let (_folder, services, config) = healthy().await;
    let store = Store::open(&config.database()).unwrap();
    let settings = store.settings();
    let now = jiff::Timestamp::UNIX_EPOCH;
    settings.set(&APPROVALS_CHANNEL, &Some(ChannelId::new(7)), None, now).await.unwrap();
    let line = async || look(Check::Approvals, &config).await.line(Check::Approvals);
    assert!(line().await.starts_with("ok "), "nobody is an officer yet, so Discord isn't asked");
    let policy = AccessPolicy {
        officer: [RoleId::new(20)].into(),
        leadership: [RoleId::new(21)].into(),
        ..AccessPolicy::default()
    };
    settings.set(&ACCESS_POLICY, &policy, None, now).await.unwrap();
    let line_now = line().await;
    assert!(line_now.contains("can't tell who") && line_now.contains("doctor discord"));

    let role = |id: &str, permissions: &str| json!({"id": id, "name": "Synthetic", "permissions": permissions});
    let bots = json!({"id": "30", "permissions": "8", "tags": {"bot_id": "42"}});
    let (owner, administrators) = ("server's owner", "Administrator");
    for (owners_roles, club_role, says) in [
        (json!(["21"]), "1024", vec![]),
        (json!(["22"]), "1024", vec![owner]),
        (json!(["20"]), "1032", vec![administrators]),
        (json!([]), "8", vec![owner, administrators]),
    ] {
        let roles = [role("9", "1024"), role("20", "8"), role("21", "8"), role("22", club_role)];
        let mut server = json!({"id": "9", "owner_id": "77", "roles": roles});
        server["roles"].as_array_mut().unwrap().push(bots.clone());
        let person = json!({"user": {"id": "77", "username": "synthetic"}, "roles": owners_roles});
        let mut mocks = Vec::new();
        for (place, body) in [("guilds/9", server), ("guilds/9/members/77", person)] {
            let mock = Mock::given(path(format!("/api/v10/{place}")));
            let mock = mock.respond_with(ResponseTemplate::new(200).set_body_json(body));
            mocks.push(mock.mount_as_scoped(&services).await);
        }
        let line = line().await;
        assert_eq!(line.starts_with("ok "), says.is_empty(), "{line}");
        for kind in [owner, administrators] {
            assert_eq!(line.contains(kind), says.contains(&kind), "{line}");
        }
        let warned = line.contains("gives everyone who has it officer access");
        assert_eq!(warned, says.contains(&administrators), "{line}");
        assert!(!line.to_lowercase().contains("synthetic") && !line.contains("77"), "{line}");
    }
}

#[cfg(unix)]
#[tokio::test]
async fn a_secret_that_others_can_read_is_named_without_its_value() {
    use std::os::unix::fs::PermissionsExt;
    let (folder, _services, config) = healthy().await;
    let file = folder.path().join("secrets/luma-api-key");
    std::fs::set_permissions(file, std::fs::Permissions::from_mode(0o644)).unwrap();
    let line = look(Check::Files, &config).await.line(Check::Files);
    assert!(line.starts_with("BROKEN") && line.contains("Luma key"), "{line}");
    assert!(!line.contains("synthetic"));
}
