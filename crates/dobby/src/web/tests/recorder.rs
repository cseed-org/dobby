//! The recorder's addresses: who may use them, and what they take. `dobby-app/tests/recording/` has the
//! course of a recording.

use super::*;
use dobby_core::{ErrorKind, transcription::Segment};
use dobby_testkit::fakes::FakeDashboard;
use serde_json::{Value, json};
use tokio::sync::Barrier;

const PAGE: &str = "/recorder?meeting=m1";
const FIVE_SECONDS: usize = 5 * 16_000 * 2;

struct Recorder {
    browser: Browser,
    key: String,
}

impl Recorder {
    /// Signed in, with a meeting to record.
    async fn new() -> Self {
        Self::of(Browser::new().await).await
    }

    async fn of(mut browser: Browser) -> Self {
        browser.sign_in(false).await;
        let user = TestApp::OFFICER;
        browser.test.dashboard.edit(|state| {
            state.officers = vec![FakeDashboard::officer("1", user)];
            for (id, title) in [("m1", "Weekly <b>meeting</b>"), ("m2", "Another")] {
                state.meeting_notes.push(FakeDashboard::planned_note(user, id, title));
            }
        });
        Self { browser, key: String::new() }
    }

    async fn started() -> Self {
        let mut recorder = Self::new().await;
        let begun = recorder.start("m1", "yes").await;
        assert_eq!(begun.0, StatusCode::OK, "{}", begun.1);
        assert_eq!(begun.1["isNew"], true);
        assert_eq!(
            begun.1["awayMs"],
            json!(35 * 60_000),
            "until when the page says it is waited for"
        );
        recorder
    }

    async fn start(&mut self, meeting: &str, agreed: &str) -> (StatusCode, Value) {
        let page = self.browser.get(PAGE).await.text;
        let key = page.split_once("data-key=\"").unwrap().1.split('"').next().unwrap().to_owned();
        let fields = [("key", &*key), ("meeting", meeting), ("agreed", agreed)];
        let shown = self.browser.post("/recorder/start", &fields).await;
        let answer: Value = serde_json::from_str(&shown.text).unwrap();
        if let Some(key) = answer["key"].as_str() {
            self.key = key.to_owned();
        }
        (shown.status, answer)
    }

    async fn ask(&self, method: Method, to: &str, body: Vec<u8>) -> (StatusCode, Value) {
        self.ask_from(ORIGIN, method, to, body).await
    }

    async fn ask_from(
        &self,
        origin: &str,
        method: Method,
        to: &str,
        body: Vec<u8>,
    ) -> (StatusCode, Value) {
        let mut request = self.browser.request(method, to, origin, Body::from(body));
        request.headers_mut().insert("x-dobby-key", self.key.parse().unwrap());
        let response = self.browser.router.clone().oneshot(request).await.unwrap();
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
        (status, serde_json::from_slice(&bytes).unwrap())
    }

    async fn piece(&self, number: u32) -> (StatusCode, Value) {
        self.browser.test.clock.advance(SignedDuration::from_secs(5));
        let to = format!("/recorder/pieces/{number}?at={}&gap=away", number * 5000);
        self.ask(Method::PUT, &to, vec![0; FIVE_SECONDS]).await
    }
}

#[tokio::test]
async fn only_the_recorder_gets_scripts_and_only_its_own() {
    let mut recorder = Recorder::new().await;
    let shown = recorder.browser.get(PAGE).await;
    assert_eq!(shown.status, StatusCode::OK, "{}", shown.text);
    assert!(shown.text.contains("Weekly &lt;b&gt;meeting&lt;/b&gt;"), "{}", shown.text);
    let policy =
        |shown: &Shown| shown.headers[header::CONTENT_SECURITY_POLICY].to_str().unwrap().to_owned();
    let recorders = policy(&shown);
    let scripts = format!("script-src {ORIGIN}/recorder.js {ORIGIN}/recorder-microphone.js;");
    assert!(recorders.contains(&scripts), "{recorders}");
    assert!(recorders.contains("frame-ancestors 'none'") && !recorders.contains("unsafe"));
    assert_eq!(
        shown.headers["permissions-policy"].to_str().unwrap().split(", ").last(),
        Some("microphone=(self)")
    );
    for place in ["/", "/recorder/start", "/recorder.js", "/style.css"] {
        let other = recorder.browser.get(place).await;
        assert!(!policy(&other).contains("script-src"), "{place}");
    }
    for script in ["/recorder.js", "/recorder-microphone.js"] {
        let script = recorder.browser.get(script).await;
        assert!(
            script.headers[header::CONTENT_TYPE].to_str().unwrap().starts_with("text/javascript")
        );
        assert!(!script.text.contains("Storage") && !script.text.contains("indexedDB"));
        assert!(!script.text.contains("innerHTML"));
    }
}

#[tokio::test]
async fn signing_in_leads_back_to_the_meeting_and_nowhere_else() {
    let mut browser = Browser::new().await;
    for (asked, back) in [
        (PAGE, PAGE),
        ("/recorder?meeting=m1&x=y", PAGE),
        ("/recorder?meeting=%2F%2Fevil.example", "/recorder"),
        ("/recorder", "/recorder"),
    ] {
        browser.cookies.clear();
        let state = browser.state(asked).await;
        let code = browser.dashboard.code(&state, &state, false, browser.test.app.now());
        let signed_in = browser.get(&format!("/sign-in?state={state}&code={code}")).await;
        assert_eq!(signed_in.headers[header::LOCATION], back);
    }
}

#[tokio::test]
async fn what_is_not_theirs_to_record_is_not_shown() {
    let mut recorder = Recorder::new().await;
    let browser = &mut recorder.browser;
    let shown = browser.get("/recorder?meeting=m9").await;
    assert_eq!(shown.status, StatusCode::NOT_FOUND);
    assert!(!shown.text.contains("<script"));
    let shown = browser.get("/recorder").await;
    assert!(shown.text.contains("Meeting Notes tab"), "{}", shown.text);
    browser.test.dashboard.edit(|state| state.officers.clear());
    assert_eq!(browser.get(PAGE).await.status, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn a_recording_starts_only_with_everyones_agreement_and_the_log_has_it() {
    let mut recorder = Recorder::new().await;
    assert_eq!(recorder.start("m1", "").await.0, StatusCode::BAD_REQUEST);
    assert_eq!(recorder.start("m9", "yes").await.0, StatusCode::NOT_FOUND);
    for meeting in ["../../officers", "m1/x", "", &*"m".repeat(65)] {
        assert_eq!(recorder.start(meeting, "yes").await.0, StatusCode::BAD_REQUEST, "{meeting}");
    }
    let forged = [("key", "guess"), ("meeting", "m1"), ("agreed", "yes")];
    let refused = recorder.browser.post("/recorder/start", &forged).await;
    assert_eq!(refused.status, StatusCode::FORBIDDEN);
    let store = recorder.browser.test.app.services.store.clone();
    assert!(store.recordings().open().await.unwrap().is_none());

    assert_eq!(recorder.start("m1", "yes").await.0, StatusCode::OK);
    let log = store.audit().latest(1).await.unwrap();
    let user = TestApp::OFFICER;
    assert_eq!((&*log[0].action, log[0].actor), ("recording.start", Some(user)));

    // The same meeting goes on; another one has to wait.
    assert!(recorder.browser.get(PAGE).await.text.contains("Go on recording"));
    let (status, busy) = recorder.start("m2", "yes").await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(busy["says"].as_str().unwrap().contains("another meeting"), "{busy}");
    let old = recorder.key.clone();
    let (_, again) = recorder.start("m1", "yes").await;
    assert_eq!((&again["isNew"], &again["next"]), (&json!(false), &json!(0)));
    assert_ne!(recorder.key, old);
}

#[tokio::test]
async fn another_officer_hears_who_records_but_not_what() {
    let mut recorder = Recorder::new().await;
    let new = dobby_store::recordings::NewRecording {
        meeting: "secret-talk".into(),
        officer: UserId::new(3),
        token: [1; 32],
        form_key: "key".into(),
    };
    let store = recorder.browser.test.app.services.store.clone();
    let theirs = FakeDashboard::planned_note(new.officer, &new.meeting, "Theirs");
    recorder.browser.test.dashboard.edit(|state| {
        state.officers.push(FakeDashboard::officer("3", new.officer));
        state.meeting_notes.push(theirs);
    });
    store.recordings().begin(new, recorder.browser.test.app.now()).await.unwrap();
    let (status, busy) = recorder.start("m1", "yes").await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(busy["says"].as_str().unwrap().starts_with("Kim is recording"), "{busy}");
    assert!(!busy.to_string().contains("secret"));
}

#[tokio::test]
async fn sound_is_taken_only_with_the_recordings_own_cookie_and_key() {
    let mut recorder = Recorder::started().await;
    let taken = (StatusCode::OK, json!({ "next": 1, "elapsedMs": 5000 }));
    assert_eq!(recorder.piece(0).await, taken);
    assert_eq!(recorder.piece(0).await.1["next"], 1, "again");

    let to = "/recorder/pieces/1?at=5000";
    let sound = || vec![0; FIVE_SECONDS];
    let other_site = recorder.ask_from(DASHBOARD, Method::PUT, to, sound()).await;
    assert_eq!(other_site.0, StatusCode::FORBIDDEN);
    let key = std::mem::replace(&mut recorder.key, "guess".into());
    assert_eq!(recorder.ask(Method::PUT, to, sound()).await.0, StatusCode::GONE);
    recorder.key = key;

    // Being signed in lasts an hour, a recording longer.
    recorder.browser.cookies.retain(|(name, _)| name.contains("recording"));
    assert_eq!(recorder.piece(1).await.0, StatusCode::OK);
    let cookies = std::mem::take(&mut recorder.browser.cookies);
    assert_eq!(recorder.piece(2).await.0, StatusCode::GONE);
    recorder.browser.cookies = cookies;

    // It is good for nothing else.
    recorder.browser.state("/").await;
}

#[tokio::test]
async fn a_piece_has_a_size_a_form_and_a_rate() {
    let recorder = Recorder::started().await;
    let put = |to: &'static str, bytes| recorder.ask(Method::PUT, to, vec![0; bytes]);
    for (to, bytes) in [
        ("/recorder/pieces/0?at=0", 0),
        ("/recorder/pieces/0?at=0", 3),
        ("/recorder/pieces/0", 2),
        ("/recorder/pieces/0?at=-1", 2),
        ("/recorder/pieces/0?at=0", 320_002),
        ("/recorder/pieces/0?at=99999999", 2),
    ] {
        assert_eq!(put(to, bytes).await.0, StatusCode::BAD_REQUEST, "{to}, {bytes}");
    }
    assert_eq!(recorder.browser.test.transcriber.edit(|state| state.samples_heard), 0);
    let store = &recorder.browser.test.app.services.store;
    assert!(store.recordings().open().await.unwrap().is_some(), "no wrong time ends it");
    let mut last = StatusCode::OK;
    for _ in 0..300 {
        last = recorder.ask(Method::POST, "/recorder/still-there", vec![]).await.0;
    }
    assert_eq!(last, StatusCode::TOO_MANY_REQUESTS);
    recorder.browser.test.clock.advance(SignedDuration::from_mins(1));
    assert_eq!(recorder.piece(0).await.0, StatusCode::OK);
}

#[tokio::test]
async fn a_piece_that_comes_too_slowly_is_not_called_wrong() {
    let quick = |site: &mut Site| site.wait_for_piece = Duration::from_millis(20);
    let mut recorder = Recorder::of(Browser::with(None, quick).await).await;
    assert_eq!(recorder.start("m1", "yes").await.0, StatusCode::OK);
    let to = "/recorder/pieces/0?at=0";
    let mut slow = recorder.browser.request(Method::PUT, to, ORIGIN, saving::unfinished());
    slow.headers_mut().insert("x-dobby-key", recorder.key.parse().unwrap());
    let refused = recorder.browser.router.clone().oneshot(slow).await.unwrap();
    // After a 400 the page would give the piece up.
    assert_eq!(refused.status(), StatusCode::REQUEST_TIMEOUT);
    assert_eq!(recorder.piece(0).await.1["next"], 1);
}

#[tokio::test]
async fn the_end_waits_for_every_piece_and_says_what_is_missing() {
    let recorder = Recorder::started().await;
    let said = Segment { start_ms: 0, end_ms: 900, text: "marigold".into() };
    recorder.browser.test.transcriber.edit(|state| state.segments = vec![said]);
    recorder.piece(0).await;
    recorder.browser.test.clock.advance(SignedDuration::from_secs(65));
    let to = "/recorder/pieces/1?at=65000&gap=paused";
    recorder.ask(Method::PUT, to, vec![0; FIVE_SECONDS]).await;
    let stop = |query: &'static str| recorder.ask(Method::POST, query, vec![]);
    assert_eq!(stop("/recorder/stop?pieces=2").await.0, StatusCode::BAD_REQUEST, "no end");
    assert_eq!(stop("/recorder/stop?at=70000&pieces=3").await.1["next"], 2);
    assert_eq!(stop("/recorder/stop?at=70000&pieces=2").await.1, json!({ "ended": true }));
    let tasks = &recorder.browser.test.app.tasks;
    tasks.close();
    tasks.wait().await;
    tasks.reopen();
    let (_, end) = stop("/recorder/progress").await;
    let gap = json!([{ "fromMs": 5000, "toMs": 65_000, "why": "paused" }]);
    assert_eq!(end, json!({ "state": "heard", "heardMs": 70_000, "gaps": gap }));
    assert_eq!(recorder.piece(2).await.1, json!({ "ended": true }));
}

#[tokio::test]
async fn a_failure_asks_the_page_to_try_again() {
    let recorder = Recorder::started().await;
    recorder.browser.test.app.services.store.fail_writes(1);
    let (status, says) = recorder.piece(0).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert!(says["says"].is_string());
    let (status, taken) = recorder.piece(0).await;
    assert_eq!((status, &taken["next"]), (StatusCode::OK, &json!(1)));
}

#[tokio::test]
async fn signing_out_ends_what_this_browser_may_send() {
    let mut recorder = Recorder::started().await;
    let page = recorder.browser.get("/").await.text;
    let key = hidden(&page, "key");
    recorder.browser.post("/sign-out", &[("key", &key)]).await;
    assert!(recorder.browser.cookies.is_empty(), "{:?}", recorder.browser.cookies);
    assert_eq!(recorder.piece(0).await.0, StatusCode::GONE);
}

#[tokio::test]
async fn a_failed_start_says_why_and_leaves_nothing_open() {
    let mut recorder = Recorder::new().await;
    let store = recorder.browser.test.app.services.store.clone();
    recorder.browser.test.transcriber.fail_next(ErrorKind::Unavailable);
    let (status, says) = recorder.start("m1", "yes").await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert!(says["says"].as_str().unwrap().contains("Try again"), "{says}");
    assert!(store.recordings().open().await.unwrap().is_none());

    // The page was there before they left the officers.
    let page = recorder.browser.get(PAGE).await.text;
    let key = page.split_once("data-key=\"").unwrap().1.split('"').next().unwrap().to_owned();
    recorder.browser.test.dashboard.edit(|state| state.officers.clear());
    let fields = [("key", &*key), ("meeting", "m1"), ("agreed", "yes")];
    let refused = recorder.browser.post("/recorder/start", &fields).await;
    assert_eq!(refused.status, StatusCode::FORBIDDEN);
    assert!(store.recordings().open().await.unwrap().is_none());
}

#[tokio::test]
async fn a_meeting_is_not_recorded_again_before_its_notes_are_there() {
    let mut recorder = Recorder::started().await;
    recorder.ask(Method::POST, "/recorder/stop?at=0&pieces=0", vec![]).await;
    let tasks = &recorder.browser.test.app.tasks;
    tasks.close();
    tasks.wait().await;
    tasks.reopen();
    let (status, busy) = recorder.start("m1", "yes").await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(busy["says"].as_str().unwrap().contains("still writing the notes"), "{busy}");
}

#[tokio::test]
async fn the_next_recording_waits_until_the_last_one_is_text() {
    let mut recorder = Recorder::started().await;
    let hold = Arc::new(Barrier::new(2));
    recorder.browser.test.transcriber.edit(|state| state.hold_next_finish = Some(hold.clone()));
    let stopped = recorder.ask(Method::POST, "/recorder/stop?at=0&pieces=0", vec![]).await;
    assert_eq!(stopped.1, json!({ "ended": true }));
    hold.wait().await;
    let (status, busy) = recorder.start("m2", "yes").await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(busy["says"].as_str().unwrap().contains("still turning"), "{busy}");
    hold.wait().await;
    let tasks = &recorder.browser.test.app.tasks;
    tasks.close();
    tasks.wait().await;
    tasks.reopen();
    assert_eq!(recorder.start("m2", "yes").await.0, StatusCode::OK);
}

#[tokio::test]
async fn nobody_is_named_when_discord_does_not_know_them() {
    let mut recorder = Recorder::new().await;
    let new = dobby_store::recordings::NewRecording {
        meeting: "m7".into(),
        officer: UserId::new(77),
        token: [1; 32],
        form_key: "key".into(),
    };
    let store = recorder.browser.test.app.services.store.clone();
    let theirs = FakeDashboard::planned_note(new.officer, &new.meeting, "Theirs");
    recorder.browser.test.dashboard.edit(|state| {
        state.officers.push(FakeDashboard::officer("3", new.officer));
        state.meeting_notes.push(theirs);
    });
    store.recordings().begin(new, recorder.browser.test.app.now()).await.unwrap();
    let (_, busy) = recorder.start("m1", "yes").await;
    assert!(busy["says"].as_str().unwrap().starts_with("Another officer is"), "{busy}");
}

#[tokio::test]
async fn a_full_disk_never_looks_like_an_end() {
    let recorder = Recorder::started().await;
    for to in ["/recorder/still-there", "/recorder/stop?at=0&pieces=0"] {
        recorder.browser.test.app.services.store.fail_writes(1);
        let (status, _) = recorder.ask(Method::POST, to, vec![]).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{to}");
    }
    assert_eq!(recorder.piece(0).await.0, StatusCode::OK);
}

#[tokio::test]
async fn a_stranger_uses_up_nothing_that_the_recording_may_send() {
    let mut recorder = Recorder::started().await;
    let cookies = std::mem::take(&mut recorder.browser.cookies);
    for _ in 0..301 {
        let refused = recorder.ask(Method::POST, "/recorder/still-there", vec![]).await;
        assert_eq!(refused.0, StatusCode::GONE);
    }
    recorder.browser.cookies = cookies;
    assert_eq!(recorder.piece(0).await.0, StatusCode::OK);
}

#[tokio::test]
async fn the_page_hears_how_long_it_records_and_whether_all_is_deleted() {
    let recorder = Recorder::started().await;
    recorder.browser.test.clock.advance(SignedDuration::from_secs(10));
    let early = recorder.ask(Method::PUT, "/recorder/pieces/0?at=50000", vec![0; 2]).await;
    assert_eq!((early.0, &early.1["elapsedMs"]), (StatusCode::BAD_REQUEST, &json!(10_000)));
    recorder.browser.test.clock.advance(SignedDuration::from_mins(1));
    recorder.browser.test.dashboard.edit(|state| state.meeting_notes.clear());
    let deleted = recorder.ask(Method::POST, "/recorder/still-there", vec![]).await;
    assert_eq!(deleted.1, json!({ "ended": true, "dropped": true }));
    let gone = recorder.ask(Method::POST, "/recorder/progress", vec![]).await;
    assert_eq!(gone.0, StatusCode::GONE);
}

#[tokio::test]
async fn the_page_hears_that_the_speech_to_text_fails() {
    let recorder = Recorder::started().await;
    recorder.browser.test.transcriber.fail_next(ErrorKind::Internal);
    let (status, failed) = recorder.piece(0).await;
    assert_eq!(
        (status, &failed["next"], &failed["notHeard"]),
        (StatusCode::OK, &json!(0), &json!(true))
    );
    let heard = recorder.piece(0).await.1;
    assert_eq!((&heard["next"], heard.get("notHeard")), (&json!(1), None));
}

#[tokio::test]
async fn people_agree_to_where_the_text_really_goes() {
    let modal = "to the club's language model, which runs at Modal, a hosted service.";
    for (settings, says) in [
        ("base_url = 'https://club--model.modal.run/v1'", modal),
        ("base_url = 'https://club.us-west.modal.direct/v1'", modal),
        (
            "base_url = 'https://model.example.org/v1'",
            "to the club's language model at model.example.org.",
        ),
        // Nobody at Modal has this one.
        (
            "base_url = 'https://modal.run.example.org/v1'",
            "to the club's language model at modal.run.example.org.",
        ),
        ("base_url = 'http://127.0.0.1:8000/v1'", "to the club's language model."),
        ("", "to the club's language model."),
        (
            "provider = 'openai'",
            "to a language model of OpenAI, a hosted service. OpenAI can keep it for up to 30 days, or longer if it \
             is flagged.",
        ),
        (
            "provider = 'anthropic'",
            "to a language model of Anthropic, a hosted service. Anthropic can keep it for up to 30 days, or longer \
             if it is flagged.",
        ),
    ] {
        let config: Config = toml::from_str(&format!("[model]\n{settings}")).unwrap();
        let change = |site: &mut Site| site.model = crate::web::recorder::model(&config.model);
        let browser = Browser::with(Some(GuildId::new(9)), change).await;
        let page = Recorder::of(browser).await.browser.get(PAGE).await.text;
        assert!(
            page.contains(&format!("For the notes, the text goes {says}")),
            "{settings}: {page}"
        );
        assert!(page.contains("a day after the end of the recording"));
    }
    // From the settings that Dobby started with, which are Modal's in these tests.
    let page = Recorder::new().await.browser.get(PAGE).await.text;
    assert!(page.contains(modal), "{page}");
}

/// `tests/browser` runs the scripts on a copy of the page. To write it again after a change:
/// `DOBBY_WRITE_PAGE=1 cargo test -p dobby the_browser_tests_have_the_page_as_it_is`.
#[tokio::test]
async fn the_browser_tests_have_the_page_as_it_is() {
    let mut recorder = Recorder::new().await;
    let page = recorder.browser.get(PAGE).await.text;
    let (before, rest) = page.split_once("data-key=\"").unwrap();
    let (_, after) = rest.split_once('"').unwrap();
    let page = format!("{before}data-key=\"key\"{after}\n");
    let copy = concat!(env!("CARGO_MANIFEST_DIR"), "/../../tests/browser/recorder.html");
    if std::env::var_os("DOBBY_WRITE_PAGE").is_some() {
        std::fs::write(copy, &page).unwrap();
    }
    let copy = std::fs::read_to_string(copy).unwrap().replace("\r\n", "\n");
    assert!(copy == page, "write tests/browser/recorder.html again, as said above");
}
