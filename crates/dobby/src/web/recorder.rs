//! The recorder: the only page of Dobby's with scripts, always in a tab of its own.
//!
//! Its scripts talk to the addresses here. A recording has a cookie and a key of its own, because it can
//! last longer than being signed in: they are good for nothing but its sound. Whether the officer may still
//! record, the dashboard says every minute.

use super::{
    Shared, Site, ask_to_sign_in, cookie, failed, forms::Fields, page, pages, posted,
    sign_in::Token,
};
use crate::config::ModelConfig;
use axum::{
    body::{Body, to_bytes},
    extract::{Path, RawQuery, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use dobby_app::{
    agent::Provider,
    http::is_this_machine,
    meetings::recording::{Answer, LONGEST, LONGEST_AWAY, LONGEST_PIECE, Piece, Stop, elapsed_ms},
};
use dobby_core::{Error, ErrorKind, Result, ids::UserId};
use dobby_store::recordings::{Begun, GapReason, NewRecording, Recording, RecordingState};
use jiff::{SignedDuration, Timestamp};
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    sync::{Mutex, PoisonError},
};

pub const PLACE: &str = "/recorder";
const RECORDING: &str = "__Host-dobby-recording";
/// Only the recorder's own page may send it, never a frame or another site.
const RECORDING_COOKIE: &str = "Path=/; Secure; HttpOnly; SameSite=Strict";
const KEY: &str = "x-dobby-key";
/// Pieces come every five seconds, and faster after a break in the connection.
const REQUESTS_A_MINUTE: usize = 300;

/// When the last requests for the club's one recording came.
#[derive(Default)]
pub struct Recent(Mutex<VecDeque<Timestamp>>);

impl Recent {
    fn is_too_much(&self, now: Timestamp) -> bool {
        let mut recent = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        while recent
            .front()
            .is_some_and(|at| now.duration_since(*at) >= SignedDuration::from_mins(1))
        {
            recent.pop_front();
        }
        if recent.len() >= REQUESTS_A_MINUTE {
            return true;
        }
        recent.push_back(now);
        false
    }
}

/// The dashboard's ID of a meeting, if it can be one.
fn meeting(fields: &Fields) -> Option<String> {
    let id = fields.get("meeting");
    let is_one = (1..=64).contains(&id.len())
        && id.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'));
    is_one.then(|| id.to_owned())
}

fn address(meeting: Option<&str>) -> String {
    meeting.map_or_else(|| PLACE.into(), |id| format!("{PLACE}?meeting={id}"))
}

/// Whom the words go to for the notes: everyone in the room agrees to that.
pub fn model(config: &ModelConfig) -> String {
    let own = "the club's language model";
    // `docs/privacy.md` has the sources.
    let hosted = |name: &str| {
        format!(
            "a language model of {name}, a hosted service. {name} can keep it for up to 30 days, or longer if it is \
             flagged"
        )
    };
    match config.provider {
        Provider::OpenAi => hosted("OpenAI"),
        Provider::Anthropic => hosted("Anthropic"),
        Provider::Compatible => {
            let url = config.base_url.as_deref().and_then(|url| url::Url::parse(url).ok());
            match url.as_ref().and_then(url::Url::host_str) {
                Some(host) if host.ends_with(".modal.run") || host.ends_with(".modal.direct") => {
                    format!("{own}, which runs at Modal, a hosted service")
                }
                Some(host) if !is_this_machine(host) => format!("{own} at {host}"),
                _ => own.into(),
            }
        }
    }
}

/// Such an address again, for someone who comes back from the dashboard.
pub fn way_back(path: &str) -> Option<String> {
    let (place, query) = path.split_once('?').unwrap_or((path, ""));
    (place == PLACE).then(|| address(meeting(&Fields::parse(query.as_bytes())).as_deref()))
}

pub async fn show(State(site): Shared, RawQuery(query): RawQuery, headers: HeaderMap) -> Response {
    let shown = async {
        let query = query.unwrap_or_default();
        let meeting = meeting(&Fields::parse(query.as_bytes()));
        let Some(visitor) = site.visitor(&headers).await? else {
            return ask_to_sign_in(&site, &address(meeting.as_deref()));
        };
        let message = |status, text| Ok(page(status, pages::message("Recorder", text)));
        let Some(meeting) = meeting else {
            let text = "Start a recording in the Meeting Notes tab of the officer dashboard.";
            return message(StatusCode::OK, text);
        };
        let noted = match site.app.to_record(visitor.session.user, &meeting).await {
            Err(error) if error.kind() == ErrorKind::NotAllowed => {
                return message(
                    StatusCode::FORBIDDEN,
                    "Only active officers can record a meeting.",
                );
            }
            noted => noted?,
        };
        let Some((draft, url)) =
            noted.as_ref().and_then(|note| Some((note.draft.as_ref()?, &note.url)))
        else {
            let text = "There is nothing to record here. The meeting was deleted, has its notes already, or \
                        someone else started it.";
            return message(StatusCode::NOT_FOUND, text);
        };
        let open = site.app.services.store.recordings().open().await?;
        let goes_on = open.is_some_and(|open| {
            open.officer == visitor.session.user
                && open.meeting == meeting
                && open.state == RecordingState::Recording
        });
        let form_key = &visitor.session.form_key;
        let shown = pages::recorder(form_key, &meeting, draft, url, &site.model, goes_on);
        Ok(page(StatusCode::OK, shown))
    };
    shown.await.unwrap_or_else(|error| failed(&error))
}

fn json(value: &Value) -> Response {
    ([(header::CONTENT_TYPE, "application/json")], value.to_string()).into_response()
}

fn told(status: StatusCode, says: &str) -> Response {
    (status, json(&json!({ "says": says }))).into_response()
}

fn not_now(error: &Error) -> Response {
    tracing::warn!(%error, "the recorder could not answer");
    let status = match error.kind() {
        ErrorKind::InvalidInput => StatusCode::BAD_REQUEST,
        ErrorKind::NotAllowed => StatusCode::FORBIDDEN,
        // The page tries again after these.
        _ => StatusCode::SERVICE_UNAVAILABLE,
    };
    told(status, error.user_text())
}

/// Starts a recording, or goes on with it in this tab.
pub async fn start(State(site): Shared, headers: HeaderMap, body: Body) -> Response {
    begin(&site, &headers, body).await.unwrap_or_else(|error| not_now(&error))
}

async fn begin(site: &Site, headers: &HeaderMap, body: Body) -> Result<Response> {
    let (visitor, fields) = match posted(site, headers, body, PLACE).await? {
        Ok(posted) => posted,
        Err(refused) => {
            let says =
                "You were signed out, or this page is too old. Load it again. Nothing was started.";
            return Ok(told(refused.status(), says));
        }
    };
    // The page can't send the form without it.
    if fields.get("agreed") != "yes" {
        return Ok(told(StatusCode::BAD_REQUEST, "Everyone has to agree first."));
    }
    let Some(meeting) = meeting(&fields) else {
        return Ok(told(StatusCode::BAD_REQUEST, "That is no meeting of the dashboard."));
    };
    let officer = visitor.session.user;
    let (token, key) = (Token::new()?, Token::new()?);
    let new =
        NewRecording { meeting, officer, token: token.hash(), form_key: key.expose().to_owned() };
    let (is_new, recording) = match site.app.begin_recording(new).await? {
        None => {
            return Ok(told(StatusCode::NOT_FOUND, "There is nothing to record here any more."));
        }
        Some(Begun::Busy(other)) => return Ok(busy(site, &other, officer).await),
        Some(Begun::New(recording)) => (true, recording),
        Some(Begun::Again(recording)) => (false, recording),
    };
    let mut response = json(&json!({
        "isNew": is_new,
        "key": key.expose(),
        "next": recording.next_piece,
        "elapsedMs": elapsed_ms(&recording, site.app.now()),
        "longestMs": LONGEST.as_secs() * 1000,
        "awayMs": LONGEST_AWAY.as_secs() * 1000,
    }));
    let life = LONGEST.as_secs() + 3600;
    let cookie = format!("{RECORDING}={}; {RECORDING_COOKIE}; Max-Age={life}", token.expose());
    if let Ok(cookie) = HeaderValue::from_str(&cookie) {
        response.headers_mut().append(header::SET_COOKIE, cookie);
    }
    Ok(response)
}

/// Says who records, never what.
async fn busy(site: &Site, other: &Recording, officer: UserId) -> Response {
    let says = if other.state == RecordingState::Writing {
        "Dobby is still turning the last recording into text. Try again in a few minutes.".into()
    } else if other.state == RecordingState::Heard {
        "Dobby is still writing the notes of this meeting. Wait until they are in the dashboard."
            .into()
    } else if other.officer == officer {
        format!(
            "You are recording another meeting. Stop that one first. If its tab is closed, it ends by itself \
             after {} minutes.",
            LONGEST_AWAY.as_mins()
        )
    } else {
        let member = site.app.services.discord.member(other.officer);
        let member = tokio::time::timeout(site.wait_for_names, member).await;
        let name = match member {
            Ok(Ok(Some(member))) => member.display_name.into_exposed(),
            _ => "Another officer".into(),
        };
        format!("{name} is recording a meeting now. Dobby can record only one at a time.")
    };
    told(StatusCode::CONFLICT, &says)
}

/// The cookie of the recording that a request is for. It has to come from the recorder's own page, with
/// the recording's key.
async fn sender(
    site: &Site,
    headers: &HeaderMap,
) -> Result<std::result::Result<(Token, Recording), Response>> {
    let text = |name: &str| headers.get(name).and_then(|value| value.to_str().ok());
    if text("origin") != Some(site.checker.origin.as_str()) {
        return Ok(Err(told(StatusCode::FORBIDDEN, "That didn't come from Dobby's page.")));
    }
    let gone = || {
        let says = "This tab can't reach the recording any more. It goes on in another tab, this browser was \
                    signed out of Dobby, or the recording was deleted.";
        told(StatusCode::GONE, says)
    };
    let Some(token) = cookie(headers, RECORDING).and_then(Token::parse) else {
        return Ok(Err(gone()));
    };
    let recording = site.app.recording_of(token.hash()).await?;
    let key = text(KEY).unwrap_or_default();
    let recording = recording.filter(|recording| super::sign_in::same(&recording.form_key, key));
    let Some(recording) = recording else { return Ok(Err(gone())) };
    // Only now: a stranger must not use up what the recording may send.
    if site.recent.is_too_much(site.app.now()) {
        return Ok(Err(told(StatusCode::TOO_MANY_REQUESTS, "That was too fast.")));
    }
    Ok(Ok((token, recording)))
}

/// With the time since the start, by which the page sets its clock.
fn answer(site: &Site, recording: &Recording, answer: &Answer) -> Response {
    let elapsed = elapsed_ms(recording, site.app.now());
    match answer {
        Answer::Next(next) => json(&json!({ "next": next, "elapsedMs": elapsed })),
        Answer::NotHeard(next) => {
            json(&json!({ "next": next, "elapsedMs": elapsed, "notHeard": true }))
        }
        Answer::CatchingUp(next) => {
            json(&json!({ "next": next, "elapsedMs": elapsed, "catchingUp": true }))
        }
        Answer::Ended => json(&json!({ "ended": true })),
        Answer::Dropped => json(&json!({ "ended": true, "dropped": true })),
    }
}

/// Why there is no sound before a piece, or at the end.
fn why(fields: &Fields) -> GapReason {
    match fields.get("gap") {
        "paused" => GapReason::Paused,
        "lost" => GapReason::Lost,
        _ => GapReason::Away,
    }
}

pub async fn take_piece(
    State(site): Shared,
    Path(number): Path<u32>,
    RawQuery(query): RawQuery,
    headers: HeaderMap,
    body: Body,
) -> Response {
    let taken = async {
        let (token, recording) = match sender(&site, &headers).await? {
            Ok(sender) => sender,
            Err(refused) => return Ok(refused),
        };
        let body = to_bytes(body, LONGEST_PIECE * 2);
        let Ok(body) = tokio::time::timeout(site.wait_for_piece, body).await else {
            // The page sends it again. It would give up a piece that is wrong.
            return Ok(told(StatusCode::REQUEST_TIMEOUT, "That piece came too slowly."));
        };
        let Ok(body) = body else {
            return Ok(told(StatusCode::BAD_REQUEST, "That piece was too long."));
        };
        let (samples, rest) = body.as_chunks::<2>();
        let fields = Fields::parse(query.as_deref().unwrap_or_default().as_bytes());
        let (Ok(at_ms), []) = (fields.get("at").parse(), rest) else {
            return Ok(told(StatusCode::BAD_REQUEST, "That is no piece of a recording."));
        };
        let samples = samples.iter().map(|sample| i16::from_le_bytes(*sample)).collect();
        let piece = Piece { number, at_ms, samples, gap: why(&fields) };
        Ok(match site.app.take_piece(token.hash(), piece).await {
            // The page's clock can be wrong.
            Err(error) if error.kind() == ErrorKind::InvalidInput => {
                let elapsed = elapsed_ms(&recording, site.app.now());
                let says = json!({ "says": error.user_text(), "elapsedMs": elapsed });
                (StatusCode::BAD_REQUEST, json(&says)).into_response()
            }
            taken => answer(&site, &recording, &taken?),
        })
    };
    taken.await.unwrap_or_else(|error| not_now(&error))
}

/// The page is still there while it sends no sound.
pub async fn still_there(State(site): Shared, headers: HeaderMap) -> Response {
    let seen = async {
        Ok(match sender(&site, &headers).await? {
            Ok((token, recording)) => {
                answer(&site, &recording, &site.app.recording_seen(token.hash()).await?)
            }
            Err(refused) => refused,
        })
    };
    seen.await.unwrap_or_else(|error| not_now(&error))
}

/// `at` is where the recording ended. `pieces` is how many the page has sent; without it, the page ends without
/// the sound that Dobby doesn't have.
pub async fn stop(State(site): Shared, RawQuery(query): RawQuery, headers: HeaderMap) -> Response {
    let stopped = async {
        let (token, recording) = match sender(&site, &headers).await? {
            Ok(sender) => sender,
            Err(refused) => return Ok(refused),
        };
        let fields = Fields::parse(query.as_deref().unwrap_or_default().as_bytes());
        let Ok(at_ms) = fields.get("at").parse() else {
            return Ok(told(StatusCode::BAD_REQUEST, "The end of the recording is missing."));
        };
        let stop = Stop { pieces: fields.get("pieces").parse().ok(), at_ms, why: why(&fields) };
        Ok(answer(&site, &recording, &site.app.stop_recording(token.hash(), stop).await?))
    };
    stopped.await.unwrap_or_else(|error| not_now(&error))
}

/// How far an ended recording is, and what is missing in it.
pub async fn progress(State(site): Shared, headers: HeaderMap) -> Response {
    let known = async {
        let (_, recording) = match sender(&site, &headers).await? {
            Ok(sender) => sender,
            Err(refused) => return Ok(refused),
        };
        let gaps = site.app.services.store.recordings().gaps(recording.id).await?;
        let gaps: Vec<Value> = gaps
            .into_iter()
            .map(|gap| {
                let why = match gap.why {
                    GapReason::Paused => "paused",
                    GapReason::Away => "away",
                    GapReason::Lost => "lost",
                };
                json!({ "fromMs": gap.from_ms, "toMs": gap.to_ms, "why": why })
            })
            .collect();
        let state = recording.state.name();
        Ok(json(&json!({ "state": state, "heardMs": recording.heard_ms, "gaps": gaps })))
    };
    known.await.unwrap_or_else(|error: Error| not_now(&error))
}

pub async fn script() -> Response {
    javascript(include_str!("recorder.js"))
}

pub async fn microphone() -> Response {
    javascript(include_str!("recorder-microphone.js"))
}

fn javascript(text: &'static str) -> Response {
    ([(header::CONTENT_TYPE, "text/javascript; charset=utf-8")], text).into_response()
}

/// For signing out on Dobby's own page: this browser can't send sound any more. Signing out in the dashboard's
/// frame doesn't reach this cookie: there, the recording goes on until its tab or the dashboard ends it.
pub fn forget_cookie() -> String {
    format!("{RECORDING}=; {RECORDING_COOKIE}; Max-Age=0")
}
