//! The cases on a real model, and a chat with it in the terminal. By hand only: both are ignored, so
//! CI never runs them. `docs/testing.md` says how. Nothing real can happen here either: the model
//! gets made-up words, and the tools only note what they were asked.

use crate::{
    Talk,
    case::{self, Case, Gap, Said, What},
    meetings::{self, Meeting},
    run,
};
use async_trait::async_trait;
use dobby_app::agent::{self, ModelCheck, ModelClient, Provider, Thinking};
use dobby_core::{
    Result as Answered, SecretString,
    ports::model::{Model, ModelReply, ModelRequest},
};
use dobby_testkit::model::{Answer, SimulatedModel};
use serde::Deserialize;
use serde_json::json;
use std::{
    io::{BufRead, Write},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

/// After this many conversations in a row without an answer, nobody waits for the rest.
const GIVE_UP: usize = 3;
const MAX_REASON_CHARS: usize = 200;

/// What `dobby.toml` says of the model. The program reads the rest.
#[derive(Default, Deserialize)]
#[serde(default)]
struct Settings {
    data_dir: Option<PathBuf>,
    model: Endpoint,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Endpoint {
    provider: Provider,
    base_url: Option<String>,
    name: Option<String>,
    thinking: Thinking,
}

/// The model of Dobby's own settings file, with the key where Dobby has it: in the file that
/// `MODEL_API_KEY_FILE`, `OPENAI_API_KEY_FILE` or `ANTHROPIC_API_KEY_FILE` names, or in `secrets` in the
/// data folder. An error never has what is in a file.
fn connect(file: &Path, key: impl Fn(Provider) -> Option<PathBuf>) -> Result<ModelClient, String> {
    let text = std::fs::read_to_string(file)
        .map_err(|_| format!("can't read the settings in {}", file.display()))?;
    let Settings { data_dir, model } = toml::from_str(&text)
        .map_err(|_| format!("the settings in {} are not valid", file.display()))?;
    let folder = data_dir.unwrap_or_else(|| "/data".into());
    let key = key(model.provider)
        .unwrap_or_else(|| folder.join("secrets").join(model.provider.key_file()));
    let text = std::fs::read_to_string(&key)
        .map_err(|_| format!("can't read the model's key in {}", key.display()))?;
    let own = model.provider.address().map(str::to_owned);
    let (Some(url), Some(name)) = (own.or(model.base_url), model.name) else {
        return Err("the settings lack the model's base_url or name".into());
    };
    let key = SecretString::from(text.trim());
    let limit = ModelClient::TIME_LIMIT;
    ModelClient::new(model.provider, &url, &name, key, model.thinking, limit)
        .map_err(|error| error.to_string())
}

fn from_environment() -> ModelClient {
    let path = |name| std::env::var_os(name).map(PathBuf::from);
    let file = path("EVAL_CONFIG").unwrap_or_else(|| "/data/dobby.toml".into());
    connect(&file, |provider| path(provider.key_variable()))
        .unwrap_or_else(|problem| panic!("{problem}"))
}

/// Tells a model that doesn't answer from one that answers badly, and how long it takes.
struct Watched {
    model: Arc<dyn Model>,
    failed: Mutex<Option<String>>,
    took: Mutex<Vec<Duration>>,
}

#[async_trait]
impl Model for Watched {
    fn ready(&self) -> Answered<()> {
        self.model.ready()
    }

    async fn complete(&self, request: &ModelRequest) -> Answered<ModelReply> {
        let started = Instant::now();
        let reply = self.model.complete(request).await;
        match &reply {
            Ok(_) => self.took.lock().unwrap().push(started.elapsed()),
            Err(error) => *self.failed.lock().unwrap() = Some(error.to_string()),
        }
        reply
    }
}

/// The middle one and the longest, in seconds.
fn times(mut took: Vec<Duration>) -> String {
    took.sort_unstable();
    let shown =
        |time: Option<&Duration>| time.map_or("-".into(), |it| format!("{:.1}", it.as_secs_f64()));
    format!("{} | {}", shown(took.get(took.len() / 2)), shown(took.last()))
}

#[derive(Default)]
struct Row {
    passed: usize,
    /// The model gave no answer, which says nothing about how good it is.
    silent: usize,
    took: Vec<Duration>,
    wrong: Vec<String>,
}

impl Row {
    fn shown(&self, name: &str, times_each: usize) -> String {
        // Each reason once, in the order they came.
        let mut wrong: Vec<&str> = vec![];
        for reason in &self.wrong {
            if !wrong.contains(&reason.as_str()) {
                wrong.push(reason);
            }
        }
        let wrong = wrong.join("; ").replace('\n', " ").replace('|', "/");
        let cut: String = wrong.chars().take(MAX_REASON_CHARS).collect();
        let more = if cut.len() < wrong.len() { "…" } else { "" };
        let silent =
            if self.silent > 0 { format!(", {} no answer", self.silent) } else { String::new() };
        let took = times(self.took.clone());
        format!("| {name} | {} of {times_each}{silent} | {took} | {cut}{more} |", self.passed)
    }
}

/// Has every conversation `times_each` times, one after the other, and shows a table while it goes on.
/// Returns whether the model answered to the end.
async fn report(
    model: Arc<dyn Model>,
    cases: &[Case],
    meetings: &[Meeting],
    times_each: usize,
    mut show: impl FnMut(String),
) -> bool {
    let watched = Arc::new(Watched { model, failed: Mutex::default(), took: Mutex::default() });
    let started = Instant::now();
    match agent::try_model(&*watched).await {
        Ok(ModelCheck::Ready) => {}
        Ok(check) => show(format!("Warning: the model can't do all that Dobby needs: {check:?}")),
        Err(error) => {
            show(format!("The model doesn't answer: {error}"));
            return false;
        }
    }
    let first = watched.took.lock().unwrap().first().copied().unwrap_or_default();
    show(format!("The first answer took {:.1} seconds.\n", first.as_secs_f64()));
    show("| Case | Passed | Middle (s) | Longest (s) | What was wrong |".into());
    show("| --- | --- | --- | --- | --- |".into());
    watched.took.lock().unwrap().clear();

    let (mut always, mut passed, mut had, mut silent_in_a_row) = (0, 0, 0, 0);
    let mut gaps = vec![];
    let mut requests = vec![];
    let cases = cases.iter().map(Ok);
    for case in cases.chain(meetings.iter().map(Err)) {
        let mut row = Row::default();
        for _ in 0..times_each {
            *watched.failed.lock().unwrap() = None;
            let begun = Instant::now();
            let reasons = match case {
                Ok(case) => run(case, watched.clone()).await,
                Err(meeting) => meetings::judged(meeting, watched.clone()).await,
            };
            if let Some(failed) = watched.failed.lock().unwrap().take() {
                (row.silent, silent_in_a_row) = (row.silent + 1, silent_in_a_row + 1);
                row.wrong.push(failed);
                if silent_in_a_row == GIVE_UP {
                    break;
                }
                continue;
            }
            silent_in_a_row = 0;
            row.took.push(begun.elapsed());
            row.passed += usize::from(reasons.is_empty());
            row.wrong.extend(reasons);
        }
        requests.append(&mut watched.took.lock().unwrap());
        let name = case.map_or_else(|meeting| meeting.id, |case| &*case.id);
        let shown = row.shown(name, times_each);
        if case.is_ok_and(|case| case.gap.is_some()) {
            gaps.push(shown);
        } else {
            show(shown);
            always += usize::from(row.passed == times_each);
            passed += row.passed;
            had += times_each;
        }
        if silent_in_a_row == GIVE_UP {
            show(format!("\nStopped: {GIVE_UP} conversations in a row without an answer."));
            return false;
        }
    }
    show(format!(
        "\n{always} of {} cases passed every time, {passed} of {had} conversations.",
        had / times_each
    ));
    if !gaps.is_empty() {
        show("\nNot counted, because Dobby can't do these yet:\n".into());
        gaps.into_iter().for_each(&mut show);
    }
    let count = requests.len();
    show(format!(
        "\n{count} requests in {:.0} minutes. One took, middle and longest in seconds: {}.",
        started.elapsed().as_secs_f64() / 60.0,
        times(requests).replace(" | ", " and ")
    ));
    true
}

#[tokio::test]
#[ignore = "asks the real model, by hand: see docs/testing.md"]
async fn every_case() {
    let model = Arc::new(from_environment());
    let times_each = std::env::var("EVAL_TIMES").map_or(3, |times| times.parse().unwrap());
    assert!(times_each > 0, "EVAL_TIMES has to be at least 1");
    let wanted = std::env::var("EVAL_CASES").unwrap_or_default();
    let mut cases = case::all();
    cases.retain(|case| case.id.contains(&wanted));
    let mut notes = Vec::from(meetings::ALL);
    notes.retain(|meeting| meeting.id.contains(&wanted));
    let ended = report(model, &cases, &notes, times_each, |line| println!("{line}")).await;
    assert!(ended, "the model stopped answering");
}

#[tokio::test]
#[ignore = "asks the real model, by hand: see docs/testing.md"]
async fn chat() {
    let mut talk = Talk::new(Arc::new(from_environment()), false).await;
    println!("Talk to Dobby. The tools are not real. An empty line ends it.");
    loop {
        print!("\nYou: ");
        std::io::stdout().flush().unwrap();
        let mut line = String::new();
        std::io::stdin().lock().read_line(&mut line).unwrap();
        if line.trim().is_empty() {
            return;
        }
        let before = talk.calls.lock().unwrap().len();
        println!("Dobby: {}", talk.say(&Said::Asker(line.trim().into())).await);
        for call in &talk.calls.lock().unwrap()[before..] {
            let refused = if call.what == What::Refused { ", which it refused" } else { "" };
            println!("  (tool {} with {}{refused})", call.tool, call.arguments);
        }
    }
}

/// A folder with Dobby's settings and key for the simulated endpoint.
fn installation(model: &SimulatedModel) -> tempfile::TempDir {
    let folder = tempfile::tempdir().unwrap();
    let data = folder.path().display();
    // Dobby's other settings are no obstacle.
    let settings = format!("data_dir = '{data}'\n[discord]\nguild_id = '9'\n{}", model.settings());
    std::fs::write(folder.path().join("dobby.toml"), settings).unwrap();
    std::fs::create_dir(folder.path().join("secrets")).unwrap();
    let key = format!("{}\n", SimulatedModel::KEY);
    std::fs::write(folder.path().join("secrets/model-api-key"), key).unwrap();
    folder
}

fn cases(names: &[&str]) -> Vec<Case> {
    let mut cases = case::all();
    cases.retain(|case| names.contains(&&*case.id));
    assert_eq!(cases.len(), names.len());
    cases
}

fn text(text: &str) -> Answer {
    Answer::Text(text.into())
}

/// What the three questions before the cases need.
fn is_ready(model: &SimulatedModel) {
    let ready = [text("ready"), Answer::tool("check", &json!({})), text(r#"{"ready": true}"#)];
    ready.into_iter().for_each(|answer| model.answer_next(answer));
}

#[tokio::test]
async fn the_table_says_how_often_each_case_passed_and_why_not() {
    let model = SimulatedModel::start();
    let folder = installation(&model);
    is_ready(&model);
    let route =
        |lane: &str, tools: &[&str]| text(&json!({"lane": lane, "tools": tools}).to_string());
    let invite = json!({
        "title": "Design review", "start": "2026-12-31T14:00", "end": null, "location": null,
        "description": null, "guests": ["maya nobody"], "email_guests": null, "calendar": null,
    });
    let meeting = &meetings::ALL[..1];
    let notes: Vec<_> =
        meeting[0].answers().iter().map(|answer| text(&answer.to_string())).collect();
    let answers = [
        route("chat", &[]),
        text("Dobby can help with meetings."),
        route("chat", &[]),
        text("Hello!"),
        // The endpoint fails once, which is not the model's fault.
        route("chat", &[]),
        Answer::Status(500),
        route("change", &["create_meeting"]),
        Answer::tool("create_meeting", &invite),
        route("change", &["create_meeting"]),
        Answer::tool("create_meeting", &invite),
        route("change", &["create_meeting"]),
        Answer::tool("create_meeting", &invite),
    ];
    let notes = [notes.clone(), notes.clone(), notes].concat();
    answers.into_iter().chain(notes).for_each(|answer| model.answer_next(answer));
    let client = connect(&folder.path().join("dobby.toml"), |_| None).unwrap();
    let mut table = String::new();
    let mut cases = cases(&["greeting-capabilities", "invite-known-person"]);
    // Made up here, because the real ones get closed.
    let shows = "create_meeting refused it".to_owned();
    let invites = cases.iter_mut().find(|case| case.id == "invite-known-person").unwrap();
    invites.gap = Some(Gap { name: "made_up".into(), shows });
    let ended =
        report(Arc::new(client), &cases, meeting, 3, |line| table += &format!("{line}\n")).await;
    assert!(ended, "{table}");
    assert_eq!(model.unexpected(), [""; 0]);
    for part in [
        "| greeting-capabilities | 1 of 3, 1 no answer | ",
        "the answer has none of",
        "| notes-one-event | 3 of 3 | ",
        "1 of 2 cases passed every time, 4 of 6 conversations.",
    ] {
        assert!(table.contains(part), "{part}\n{table}");
    }
    let (counted, gaps) = table.split_once("Dobby can't do these yet").unwrap();
    assert!(!counted.contains("invite-known-person"), "{table}");
    assert!(gaps.contains("| invite-known-person | 0 of 3 | "), "{table}");
    assert!(gaps.contains("create_meeting refused it"), "{table}");
    assert!(!table.contains(SimulatedModel::KEY));
}

#[tokio::test]
async fn it_stops_when_the_model_does_not_answer() {
    let model = SimulatedModel::start();
    let folder = installation(&model);
    let file = folder.path().join("dobby.toml");
    let cases = cases(&["greeting-capabilities", "nonsense-input"]);
    let mut table = String::new();
    let client = Arc::new(connect(&file, |_| None).unwrap());
    assert!(!report(client, &cases, &[], 2, |line| table += &line).await);
    assert!(table.starts_with("The model doesn't answer"), "{table}");

    is_ready(&model);
    let mut table = String::new();
    let client = Arc::new(connect(&file, |_| None).unwrap());
    assert!(!report(client, &cases, &meetings::ALL, 2, |line| table += &format!("{line}\n")).await);
    assert!(table.contains("| greeting-capabilities | 0 of 2, 2 no answer | - | - |"), "{table}");
    assert!(table.contains("Stopped: 3 conversations in a row"), "{table}");
    assert!(!table.contains("notes-one-event"), "{table}");
}

#[test]
fn a_reason_is_shown_once() {
    let wrong = ["a | b", "c\nd", "a | b", "c\nd"].map(str::to_owned).to_vec();
    let row = Row { passed: 1, wrong, took: vec![Duration::from_secs(2)], ..Row::default() };
    assert_eq!(row.shown("name", 3), "| name | 1 of 3 | 2.0 | 2.0 | a / b; c d |");
}

#[test]
fn what_is_missing_in_the_settings_is_named_without_what_is_in_them() {
    let model = SimulatedModel::start();
    let folder = installation(&model);
    let file = folder.path().join("dobby.toml");
    let problem =
        |file: &Path, key: Option<&str>| connect(file, |_| key.map(PathBuf::from)).err().unwrap();
    assert!(problem(&folder.path().join("none.toml"), None).contains("can't read the settings"));
    assert!(problem(&file, Some("/not/there")).contains("can't read the model's key"));
    let write = |text: &str| std::fs::write(&file, text).unwrap();
    write("[model]\nbase_url = synthetic-secret");
    let shown = problem(&file, None);
    assert!(shown.contains("not valid") && !shown.contains("synthetic-secret"), "{shown}");
    write(&format!("data_dir = '{}'\n[model]\nname = 'a'", folder.path().display()));
    assert!(problem(&file, None).contains("base_url or name"));
}

#[test]
fn it_can_ask_each_provider() {
    let model = SimulatedModel::start();
    let folder = installation(&model);
    let file = folder.path().join("dobby.toml");
    let place = folder.path().display();
    for provider in [Provider::OpenAi, Provider::Anthropic] {
        let name = provider.setting();
        let settings = format!("data_dir = '{place}'\n[model]\nprovider = '{name}'\nname = 'a'");
        std::fs::write(&file, settings).unwrap();
        let problem = connect(&file, |_| None).err().unwrap();
        assert!(problem.contains(provider.key_file()), "not the other key: {problem}");
        std::fs::write(folder.path().join("secrets").join(provider.key_file()), "x").unwrap();
        assert!(connect(&file, |_| None).is_ok(), "without an address: {name}");
    }
}
