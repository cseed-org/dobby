mod audit;
mod disk;
mod key;
mod notices;
mod notion;
mod recorder;
mod saving;
mod welcome;

use super::{
    sign_in::tests::{Dashboard, ORIGIN},
    *,
};
use axum::{body::Body, http::Method};
use dobby_app::{
    app::{ACCESS_POLICY, TIME_ZONE},
    dashboard::status::KNOWN,
    features::{
        confirmations::APPROVALS_CHANNEL, countdown::LATE_EVENT_CHANNEL, digest::DigestPlan,
    },
    memory,
};
use dobby_core::{
    ids::{ChannelId, GuildId, RoleId, UserId},
    ports::discord::{ChannelInfo, Member, RoleInfo},
    visibility::{ChannelAccess, Place},
};
use dobby_store::{DigestEnd, LastDigest};
use dobby_testkit::TestApp;
use tower::ServiceExt;

const DASHBOARD: &str = "https://dashboard.example.org";
const GENERAL: ChannelId = ChannelId::new(7);

/// Dobby's page, and one browser that keeps its cookies.
struct Browser {
    test: TestApp,
    dashboard: Dashboard,
    site: Arc<Site>,
    router: Router,
    cookies: Vec<(String, String)>,
}

struct Shown {
    status: StatusCode,
    headers: HeaderMap,
    text: String,
}

impl Browser {
    async fn new() -> Self {
        Self::of(Some(GuildId::new(9))).await
    }

    async fn of(server: Option<GuildId>) -> Self {
        Self::with(server, |_| {}).await
    }

    async fn with(server: Option<GuildId>, change: impl FnOnce(&mut Site)) -> Self {
        let test = TestApp::new(&memory::features()).await;
        test.discord.edit(|state| {
            state.channels = [(7, "general"), (8, "<b>board</b>")]
                .map(|(id, name)| ChannelInfo {
                    id: ChannelId::new(id),
                    name: name.into(),
                    category: None,
                })
                .into();
            state.roles = [(9, "@everyone"), (50, "Officers"), (51, "Members")]
                .map(|(id, name)| RoleInfo { id: RoleId::new(id), name: name.into() })
                .into();
            // Officers only see the board's channel; a member sees the general one too.
            let access = ChannelAccess {
                view_channel: true,
                read_message_history: true,
                place: Place::Channel,
            };
            for (person, role, channels) in [(2, 50, &[7, 8][..]), (3, 51, &[7])] {
                let user = UserId::new(person);
                let roles = [RoleId::new(role)].into();
                state.members.insert(user, Member { user, display_name: "Kim".into(), roles });
                for channel in channels {
                    state.access.insert((user, ChannelId::new(*channel)), access);
                }
            }
        });
        let dashboard = Dashboard::new();
        let mut config = Config::default();
        config.discord.guild_id = server;
        config.site.url = Some(format!("{ORIGIN}/"));
        config.dashboard.url = Some(DASHBOARD.into());
        config.dashboard.sign_in_key = Some(dashboard.public_key());
        config.model.base_url = Some("https://club--model.modal.run/v1".into());
        let mut site = Site::new(&config, Arc::clone(&test.app)).unwrap().unwrap();
        change(&mut site);
        let site = Arc::new(site);
        let router = pages_of(Arc::clone(&site));
        Self { test, dashboard, site, router, cookies: Vec::new() }
    }

    fn request(&self, method: Method, to: &str, origin: &str, body: Body) -> Request {
        let cookies = self.cookies.iter().map(|(name, value)| format!("{name}={value}"));
        Request::builder()
            .method(method)
            .uri(to)
            .header(header::COOKIE, cookies.collect::<Vec<_>>().join("; "))
            .header(header::ORIGIN, origin)
            .body(body)
            .unwrap()
    }

    async fn send(&mut self, method: Method, to: &str, origin: &str, body: String) -> Shown {
        let request = self.request(method, to, origin, Body::from(body));
        let response = self.router.clone().oneshot(request).await.unwrap();
        for cookie in response.headers().get_all(header::SET_COOKIE) {
            let cookie = cookie.to_str().unwrap();
            let (name, rest) = cookie.split_once('=').unwrap();
            let is_recording = name == "__Host-dobby-recording";
            let where_sent =
                if is_recording { "SameSite=Strict" } else { "SameSite=None; Partitioned" };
            assert!(cookie.contains(&format!("Secure; HttpOnly; {where_sent}")), "{cookie}");
            self.cookies.retain(|(known, _)| known != name);
            if !cookie.ends_with("Max-Age=0") {
                self.cookies.push((name.into(), rest.split(';').next().unwrap().into()));
            }
        }
        let (parts, body) = response.into_parts();
        let bytes = axum::body::to_bytes(body, usize::MAX).await.unwrap();
        // As a browser does after something was saved.
        let to = parts.headers.get(header::LOCATION).map(|to| to.to_str().unwrap().to_owned());
        if let Some(to) = to.filter(|to| to.starts_with("/settings?saved=")) {
            return Box::pin(self.get(to.split_once('#').unwrap().0)).await;
        }
        let text = String::from_utf8(bytes.to_vec()).unwrap();
        Shown { status: parts.status, headers: parts.headers, text }
    }

    async fn get(&mut self, to: &str) -> Shown {
        self.send(Method::GET, to, "null", String::new()).await
    }

    async fn post(&mut self, to: &str, fields: &[(&str, &str)]) -> Shown {
        let body =
            url::form_urlencoded::Serializer::new(String::new()).extend_pairs(fields).finish();
        self.send(Method::POST, to, ORIGIN, body).await
    }

    /// Asks for a page and returns the state that goes to the dashboard.
    async fn state(&mut self, page: &str) -> String {
        let away = self.get(page).await;
        assert_eq!(away.status, StatusCode::SEE_OTHER);
        let to = away.headers[header::LOCATION].to_str().unwrap();
        let start = format!("{DASHBOARD}/api/dobby/sign-in?state=");
        to.strip_prefix(&start).unwrap().to_owned()
    }

    async fn sign_in(&mut self, admin: bool) {
        let state = self.state("/settings").await;
        let code = self.dashboard.code(&state, &state, admin, self.test.app.now());
        let back = self.get(&format!("/sign-in?state={state}&code={code}")).await;
        assert_eq!(back.status, StatusCode::SEE_OTHER, "{}", back.text);
        assert_eq!(back.headers[header::LOCATION], "/settings");
    }

    /// Fills in one form of the settings page as it is now, and sends it.
    async fn save(&mut self, what: &str, fields: &[(&str, &str)]) -> Shown {
        let page = self.get("/settings").await.text;
        let form = page.split_once(&format!("action=\"/settings/{what}#")).unwrap().1;
        let (key, was) = (hidden(form, "key"), hidden(form, "was"));
        let mut all = vec![("key", &*key), ("was", &*was)];
        all.extend_from_slice(fields);
        self.post(&format!("/settings/{what}"), &all).await
    }
}

fn hidden(form: &str, name: &str) -> String {
    let start = format!("name=\"{name}\" value=\"");
    form.split_once(&start).unwrap().1.split('"').next().unwrap().to_owned()
}

#[tokio::test]
async fn without_an_address_the_page_says_what_to_run() {
    let test = TestApp::new(&[]).await;
    let router = routes(&Config::default(), Arc::clone(&test.app)).unwrap();
    let request = Request::builder().uri("/").body(Body::empty()).unwrap();
    let response = router.oneshot(request).await.unwrap();
    let text = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
    assert!(String::from_utf8_lossy(&text).contains("dobby setup"));
}

#[tokio::test]
async fn nobody_sees_anything_without_signing_in() {
    let mut browser = Browser::new().await;
    for place in ["/", "/settings", "/audit", "/recorder"] {
        browser.state(place).await;
    }
    let key = ("key", "guess");
    let refused = browser.post("/settings/relay", &[key]).await;
    assert_eq!(refused.status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn a_code_signs_in_once_and_only_the_browser_that_asked() {
    let mut browser = Browser::new().await;
    let state = browser.state("/").await;
    let code = browser.dashboard.code("a", &state, true, browser.test.app.now());
    let link = format!("/sign-in?state={state}&code={code}");

    // Someone else is made to open the link: it must not sign them in to this account.
    let own = std::mem::take(&mut browser.cookies);
    assert_eq!(browser.get(&link).await.status, StatusCode::FORBIDDEN, "no cookie");
    browser.state("/").await;
    assert_eq!(browser.get(&link).await.status, StatusCode::FORBIDDEN, "another cookie");

    browser.cookies.clone_from(&own);
    assert_eq!(browser.get(&link).await.status, StatusCode::SEE_OTHER);
    assert_eq!(browser.get("/").await.status, StatusCode::OK);
    browser.cookies = own;
    assert_eq!(browser.get(&link).await.status, StatusCode::FORBIDDEN, "used");
}

#[tokio::test]
async fn the_dashboards_refusals_are_explained_without_going_around_in_circles() {
    let mut browser = Browser::new().await;
    for (error, says) in [
        ("signed_out", "Sign in to the officer dashboard"),
        ("no_discord", "Discord account"),
        ("not_officer", "for officers"),
        ("%3Cscript%3E", "didn&#39;t sign you in"),
    ] {
        let state = browser.state("/").await;
        let shown = browser.get(&format!("/sign-in?state={state}&error={error}")).await;
        assert_eq!(shown.status, StatusCode::FORBIDDEN);
        assert!(shown.text.contains(says) || shown.text.contains("sign you in"), "{}", shown.text);
        assert!(!shown.text.contains("<script"));
    }
}

#[tokio::test]
async fn a_session_ends_after_an_hour_or_when_signing_out() {
    let mut browser = Browser::new().await;
    browser.sign_in(true).await;
    let page = browser.get("/").await.text;
    let key = hidden(&page, "key");
    let cookies = browser.cookies.clone();
    assert_eq!(browser.post("/sign-out", &[("key", &key)]).await.status, StatusCode::OK);
    browser.cookies = cookies;
    browser.state("/").await;

    browser.cookies.clear();
    browser.sign_in(true).await;
    assert_eq!(SESSION_LIFE.as_hours(), 1, "docs/privacy.md promises it");
    browser.test.clock.advance(SESSION_LIFE);
    browser.state("/").await;
}

#[tokio::test]
async fn only_the_dashboard_may_frame_the_page_and_nobody_the_recorder() {
    let mut browser = Browser::new().await;
    browser.sign_in(false).await;
    for (place, frame, microphone) in [
        ("/", DASHBOARD, "microphone=()"),
        ("/style.css", DASHBOARD, "microphone=()"),
        ("/recorder", "'none'", "microphone=(self)"),
    ] {
        let shown = browser.get(place).await;
        let policy = shown.headers[header::CONTENT_SECURITY_POLICY].to_str().unwrap();
        assert!(policy.starts_with("default-src 'none'"), "{policy}");
        assert!(policy.ends_with(&format!("frame-ancestors {frame}")), "{policy}");
        let permissions = shown.headers["permissions-policy"].to_str().unwrap();
        assert!(permissions.contains(microphone), "{permissions}");
        assert_eq!(shown.headers[header::CACHE_CONTROL], "no-store");
        assert!(!shown.text.contains("<script"));
    }
}

#[tokio::test]
async fn officers_see_the_connections_but_no_settings() {
    let mut browser = Browser::new().await;
    browser.sign_in(false).await;
    let home = browser.get("/").await.text;
    assert!(home.contains("Google Drive") && home.contains("No calls"), "{home}");
    assert!(!home.contains("/settings"));
    for place in ["/settings", "/audit"] {
        let refused = browser.get(place).await;
        assert_eq!(refused.status, StatusCode::FORBIDDEN);
        assert!(!refused.text.contains("general"));
    }
    let key = hidden(&home, "key");
    let fields = [("key", &*key), ("channel", "7"), ("was", "")];
    let refused = browser.post("/settings/relay", &fields).await;
    assert_eq!(refused.status, StatusCode::FORBIDDEN);
    assert_eq!(browser.test.app.dm_relay().await.unwrap(), None);
}

#[tokio::test]
async fn a_form_from_another_site_or_without_the_key_changes_nothing() {
    let mut browser = Browser::new().await;
    browser.sign_in(true).await;
    let page = browser.get("/settings").await.text;
    let form = page.split_once("action=\"/settings/relay#").unwrap().1;
    let (key, was) = (hidden(form, "key"), hidden(form, "was"));
    let body = |key: &str| format!("key={key}&was={was}&channel=7");
    for (origin, body) in [
        ("https://evil.example.org", body(&key)),
        (DASHBOARD, body(&key)),
        ("null", body(&key)),
        (ORIGIN, body("guess")),
        (ORIGIN, body("")),
    ] {
        let refused = browser.send(Method::POST, "/settings/relay", origin, body).await;
        assert_eq!(refused.status, StatusCode::FORBIDDEN, "{origin}");
    }
    let saved = browser.send(Method::POST, "/settings/relay", ORIGIN, body(&key)).await;
    assert_eq!(saved.status, StatusCode::OK, "or this test shows nothing");
}

#[tokio::test]
async fn an_admin_changes_every_setting_and_the_log_has_it() {
    let mut browser = Browser::new().await;
    browser.sign_in(true).await;
    let page = browser.get("/settings").await.text;
    assert!(page.contains("#&lt;b&gt;board&lt;/b&gt;"), "names are escaped");
    assert!(!page.contains("@everyone"));
    assert!(page.contains("owner an officer role"), "the owner sees every channel");
    assert!(page.contains("everyone who has it then gets officer access"), "what the advice does");
    assert!(page.contains("Best choose one"), "an approvals channel is recommended");
    assert!(page.contains("time zone in the officer dashboard"), "the two have to be the same");
    assert!(page.contains("The same as Officer for now."), "what each level may do");
    assert!(page.contains("the dashboard doesn't sign you out of Dobby's page"));

    for (what, fields) in [
        ("roles", vec![("role-50", "Leadership"), ("role-51", "Member")]),
        ("relay", vec![("channel", "7")]),
        ("late-events", vec![("channel", "8")]),
        ("approvals", vec![("channel", "8")]),
        ("digest", vec![("channel", "8"), ("day", "Friday"), ("time", "16:30")]),
        ("time-zone", vec![("zone", "Europe/Vienna")]),
        ("memory", vec![("channel", "8")]),
    ] {
        let saved = browser.save(what, &fields).await;
        assert!(saved.text.contains("Saved."), "{what}: {}", saved.text);
    }
    let store = &browser.test.app.services.store;
    let settings = store.settings();
    assert_eq!(browser.test.app.dm_relay().await.unwrap(), Some(GENERAL));
    assert_eq!(settings.get(&TIME_ZONE).await.unwrap().unwrap(), "Europe/Vienna");
    let policy = settings.get(&ACCESS_POLICY).await.unwrap().unwrap();
    assert!(policy.officer.is_empty() && policy.leadership.contains(&RoleId::new(50)));
    assert_eq!(DigestPlan::read(store).await.unwrap().unwrap().channel, ChannelId::new(8));
    assert!(store.channels().remembered().await.unwrap().contains_key(&ChannelId::new(8)));

    let log = browser.get("/audit").await.text;
    let board = "#&lt;b&gt;board&lt;/b&gt;";
    assert!(log.contains("Sam") && log.contains("Done"), "{log}");
    for says in [
        "Officers: Officer → Leadership, Members: No access → Member",
        "Channel for Instagram messages: not set → #general",
        &format!("Channel for late events: not set → {board}"),
        &format!("Channel for approvals: not set → {board}"),
        &format!("Channel of the weekly digest: not set → {board}"),
        "not set → Friday 16:30 (America/Los_Angeles)",
        "Friday 16:30 (America/Los_Angeles) → Friday 16:30 (Europe/Vienna)",
        "Time zone: not set → Europe/Vienna",
        &format!("Turned on memory of {board}"),
    ] {
        assert!(log.contains(says), "{says}: {log}");
    }
    let saved = browser.save("relay", &[("channel", "")]).await;
    assert!(saved.text.contains("Saved."));
    assert_eq!(browser.test.app.dm_relay().await.unwrap(), None);
}

#[tokio::test]
async fn what_the_server_does_not_have_is_refused() {
    let mut browser = Browser::new().await;
    browser.sign_in(true).await;
    for (what, field) in [
        ("relay", ("channel", "99")),
        ("relay", ("channel", "x")),
        ("memory", ("channel", "99")),
        ("memory", ("channel", "x")),
        ("roles", ("role-9", "Leadership")),
        ("roles", ("role-50", "King")),
        ("time-zone", ("zone", "Mars/Base")),
        ("digest", ("time", "25:00")),
        ("digest", ("channel", "99")),
        ("late-events", ("channel", "99")),
        ("approvals", ("channel", "99")),
    ] {
        let refused = browser.save(what, &[field]).await;
        assert_eq!(refused.status, StatusCode::BAD_REQUEST, "{what} {field:?}");
    }
    assert!(browser.test.app.services.store.channels().remembered().await.unwrap().is_empty());
}

#[tokio::test]
async fn turning_a_channel_off_asks_first() {
    let mut browser = Browser::new().await;
    let store = browser.test.app.services.store.clone();
    let now = browser.test.app.now();
    store.channels().remember([GENERAL].into(), UserId::new(1), now).await.unwrap();
    browser.sign_in(true).await;
    let asked = browser.save("memory", &[]).await;
    assert!(
        asked.text.contains("#general") && asked.text.contains("can&#39;t be undone")
            || asked.text.contains("can't be undone"),
        "{}",
        asked.text
    );
    for says in ["threads are included", "nobody accepted", "from meetings stay", "last 90 days"] {
        assert!(asked.text.contains(says), "{says}");
    }
    assert_eq!(store.channels().remembered().await.unwrap().len(), 1);

    let (key, was) = (hidden(&asked.text, "key"), hidden(&asked.text, "was"));
    let fields = [("key", &*key), ("was", &*was), ("sure", "yes")];
    let done = browser.post("/settings/memory", &fields).await;
    assert!(done.text.contains("Saved."), "{}", done.text);
    assert!(store.channels().remembered().await.unwrap().is_empty());
}

#[tokio::test]
async fn an_old_page_does_not_overwrite_what_someone_else_changed() {
    let mut browser = Browser::new().await;
    browser.sign_in(true).await;
    let page = browser.get("/settings").await.text;
    let form = page.split_once("action=\"/settings/relay#").unwrap().1;
    let (key, was) = (hidden(form, "key"), hidden(form, "was"));
    let other = Some(ChannelId::new(8));
    browser.test.app.set_dm_relay(other, UserId::new(1)).await.unwrap();
    let fields = [("key", &*key), ("was", &*was), ("channel", "7")];
    let refused = browser.post("/settings/relay", &fields).await;
    assert_eq!(refused.status, StatusCode::CONFLICT);
    assert_eq!(browser.test.app.dm_relay().await.unwrap(), Some(ChannelId::new(8)));
}

#[test]
fn the_last_digest_says_how_it_ended_in_the_clubs_time() {
    // Still Sunday in Los Angeles.
    let due = "2027-01-04T05:00:00Z".parse().unwrap();
    for (end, says) in [
        (DigestEnd::Posted, "posted on Sun, Jan 3."),
        (DigestEnd::NotPosted, "could not be posted on Sun, Jan 3."),
        (DigestEnd::Unsure, "Discord didn't answer on Sun, Jan 3"),
    ] {
        let text = pages::last_digest(&LastDigest { due, end }, "America/Los_Angeles");
        assert!(text.contains(says), "{text}");
    }
}

#[tokio::test]
async fn a_channel_that_others_than_officers_read_is_refused_for_what_only_officers_may_see() {
    let mut browser = Browser::new().await;
    browser.sign_in(true).await;
    // While nobody is an officer, no channel is only for officers.
    browser.save("roles", &[("role-50", "Member"), ("role-51", "Member")]).await;
    let refused = browser.save("approvals", &[("channel", "8")]).await;
    assert_eq!(refused.status, StatusCode::BAD_REQUEST);
    browser.save("roles", &[("role-50", "Officer"), ("role-51", "Member")]).await;
    let store = browser.test.app.services.store.clone();
    let chosen = async || {
        let settings = store.settings();
        let approvals = settings.get(&APPROVALS_CHANNEL).await.unwrap().flatten();
        [approvals, settings.get(&LATE_EVENT_CHANNEL).await.unwrap()]
    };
    for (index, what) in ["approvals", "late-events"].into_iter().enumerate() {
        let refused = browser.save(what, &[("channel", "7")]).await;
        assert_eq!(refused.status, StatusCode::BAD_REQUEST);
        assert!(refused.text.contains("must itself be an officer role"), "{}", refused.text);
        assert_eq!(chosen().await[index], None);

        assert_eq!(browser.save(what, &[("channel", "8")]).await.status, StatusCode::OK);
        assert_eq!(chosen().await[index], Some(ChannelId::new(8)));
        assert_eq!(browser.save(what, &[("channel", "")]).await.status, StatusCode::OK);
        assert_eq!(chosen().await[index], None);
    }
}

#[tokio::test]
async fn what_outsiders_write_on_instagram_is_never_remembered() {
    let mut browser = Browser::new().await;
    browser.sign_in(true).await;
    let app = Arc::clone(&browser.test.app);
    let remembered = async || app.services.store.channels().remembered().await.unwrap();
    assert_eq!(browser.save("relay", &[("channel", "7")]).await.status, StatusCode::OK);
    let refused = browser.save("memory", &[("channel", "7")]).await;
    assert_eq!(refused.status, StatusCode::BAD_REQUEST);
    assert!(refused.text.contains("so I never remember it"), "{}", refused.text);
    assert!(remembered().await.is_empty());

    // The other way round: nothing is deleted without asking.
    assert_eq!(browser.save("memory", &[("channel", "8")]).await.status, StatusCode::OK);
    let refused = browser.save("relay", &[("channel", "8")]).await;
    assert_eq!(refused.status, StatusCode::BAD_REQUEST);
    assert!(refused.text.contains("Turn its memory off first"), "{}", refused.text);
    assert_eq!(app.dm_relay().await.unwrap(), Some(GENERAL));
    assert!(remembered().await.contains_key(&ChannelId::new(8)));
}

#[tokio::test]
async fn a_wrong_setting_stops_the_page_instead_of_opening_it() {
    let test = TestApp::new(&[]).await;
    let right = || {
        let mut config = Config::default();
        config.site.url = Some(ORIGIN.into());
        config.dashboard.url = Some(DASHBOARD.into());
        config.dashboard.sign_in_key = Some(Dashboard::new().public_key());
        config
    };
    assert!(routes(&right(), Arc::clone(&test.app)).is_ok(), "or this test shows nothing");
    let wrong: [fn(&mut Config); 3] = [
        |config| config.site.url = Some("dobby".into()),
        |config| config.dashboard.url = Some("mailto:dashboard".into()),
        |config| config.dashboard.sign_in_key = Some("too short".into()),
    ];
    for change in wrong {
        let mut config = right();
        change(&mut config);
        assert!(routes(&config, Arc::clone(&test.app)).is_err());
    }
}

#[tokio::test]
async fn a_code_for_another_sign_in_is_refused() {
    let mut browser = Browser::new().await;
    let state = browser.state("/").await;
    let code = browser.dashboard.code("a", "another", true, browser.test.app.now());
    for code in [&*code, "", "guess"] {
        let shown = browser.get(&format!("/sign-in?state={state}&code={code}")).await;
        assert_eq!(shown.status, StatusCode::FORBIDDEN);
        assert!(shown.text.contains("too old"), "{}", shown.text);
    }
    browser.state("/").await;
}

#[tokio::test]
async fn a_database_that_cannot_write_signs_nobody_in_and_loses_nothing() {
    let mut browser = Browser::new().await;
    let store = browser.test.app.services.store.clone();
    let state = browser.state("/").await;
    let code = browser.dashboard.code("a", &state, true, browser.test.app.now());
    store.fail_writes(1);
    let link = format!("/sign-in?state={state}&code={code}");
    assert_eq!(browser.get(&link).await.status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(browser.get(&link).await.status, StatusCode::SEE_OTHER, "the code still counts");

    let page = browser.get("/settings").await.text;
    let form = page.split_once("action=\"/settings/relay#").unwrap().1;
    let (key, was) = (hidden(form, "key"), hidden(form, "was"));
    let fields = [("key", &*key), ("was", &*was), ("channel", "7")];
    store.fail_writes(1);
    let failed = browser.post("/settings/relay", &fields).await;
    assert_eq!(failed.status, StatusCode::SERVICE_UNAVAILABLE);
    assert!(!failed.text.contains("Saved."));
    assert_eq!(browser.test.app.dm_relay().await.unwrap(), None);

    // Whoever could not be signed out must not read that they are.
    store.fail_writes(1);
    let failed = browser.post("/sign-out", &[("key", &key)]).await;
    assert_eq!(failed.status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(browser.get("/").await.status, StatusCode::OK);
}

#[tokio::test]
async fn memory_that_could_not_be_deleted_is_not_called_gone() {
    let mut browser = Browser::new().await;
    let store = browser.test.app.services.store.clone();
    let now = browser.test.app.now();
    store.channels().remember([GENERAL].into(), UserId::new(1), now).await.unwrap();
    browser.sign_in(true).await;
    store.fail_writes(1);
    let failed = browser.save("memory", &[("sure", "yes")]).await;
    assert_eq!(failed.status, StatusCode::SERVICE_UNAVAILABLE);
    assert!(failed.text.contains("may not have deleted everything"), "{}", failed.text);
    assert!(store.channels().remembered().await.unwrap().contains_key(&GENERAL));
}

#[tokio::test]
async fn without_a_server_nothing_is_remembered() {
    let mut browser = Browser::of(None).await;
    browser.sign_in(true).await;
    let refused = browser.save("memory", &[("channel", "7")]).await;
    assert_eq!(refused.status, StatusCode::BAD_REQUEST);
    assert!(refused.text.contains("dobby setup"), "{}", refused.text);
    assert!(browser.test.app.services.store.channels().remembered().await.unwrap().is_empty());
}

#[tokio::test]
async fn while_discord_is_away_the_pages_say_so_and_still_open() {
    let mut browser = Browser::new().await;
    browser.sign_in(true).await;
    browser.save("relay", &[("channel", "7")]).await;
    browser.test.discord.edit(|state| state.member_lookups_left = Some(0));
    for (place, says) in [
        ("/", "Discord doesn"),
        ("/settings", "names are missing"),
        // Whoever changed it is shown by their ID.
        ("/audit", "<td>1</td>"),
    ] {
        browser.test.discord.fail_next(ErrorKind::Unavailable);
        let shown = browser.get(place).await;
        assert_eq!(shown.status, StatusCode::OK);
        assert!(shown.text.contains(says), "{place}: {}", shown.text);
    }
}
