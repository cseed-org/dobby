//! Dobby's page. Rendered here and shown in a frame on the officer dashboard, without JavaScript apart
//! from the recorder.
//!
//! - Officers see how the connections are. Only dashboard admins see and change settings.
//! - It never shows a secret and never asks for one: `dobby setup` does that.
//! - The recorder is a page of its own at `/recorder`, never in a frame, because a browser gives a
//!   microphone to a framed page only if the site around it allows that.

mod audit;
mod forms;
mod log;
mod names;
mod pages;
mod recorder;
mod settings;
pub mod sign_in;
mod welcome;

use crate::{config::Config, disk::Space};
use axum::{
    Router,
    body::{Body, to_bytes},
    extract::{RawQuery, Request, State},
    http::{HeaderMap, HeaderName, HeaderValue, StatusCode, header},
    middleware::{Next, from_fn_with_state},
    response::{IntoResponse, Response},
    routing::{get, post, put},
};
use dobby_app::{
    App,
    app::ACCESS_POLICY,
    dashboard::status::{Known, Refusal},
};
use dobby_core::{
    Error, ErrorKind, Result,
    ids::{GuildId, UserId},
};
use dobby_store::{NewSession, Session};
use forms::Fields;
use jiff::{SignedDuration, Timestamp, tz::TimeZone};
use maud::Markup;
use sign_in::{ADMIN_LIFE, Checker, SESSION_LIFE, Token};
use std::{
    collections::BTreeMap,
    sync::{Arc, PoisonError},
    time::Duration,
};
use tokio::sync::{Mutex, Semaphore};

/// `__Host-` cookies are only for this host, and only over HTTPS. `Partitioned` ones work in a frame,
/// and only under the site that they were set under.
const SESSION: &str = "__Host-dobby-session";
const SIGNING_IN: &str = "__Host-dobby-sign-in";
const COOKIE: &str = "Path=/; Secure; HttpOnly; SameSite=None; Partitioned";

/// The settings page of a big server sends a few kilobytes.
const LONGEST_FORM: usize = 64 * 1024;
/// Anyone on the internet can ask for a page, and Dobby's memory is small. More than this at once get
/// told to try again. Headers that never end aren't counted here: `server.rs` cuts those off.
const REQUESTS_AT_ONCE: usize = 64;
/// How long a form waits for the dashboard to say again that its sender is an admin.
const FORM_KEPT: SignedDuration = SignedDuration::from_mins(5);

pub struct Site {
    app: Arc<App>,
    /// Of the dashboard, where people sign in.
    dashboard: String,
    checker: Checker,
    /// The club's server.
    guild: Option<GuildId>,
    /// Whom the words of a recording go to, for people to agree.
    model: String,
    /// How much space is left for Dobby's data.
    space: Box<dyn Fn() -> Space + Send + Sync>,
    requests: Semaphore,
    recent: recorder::Recent,
    /// How long a browser may take to send a form.
    wait_for_form: Duration,
    /// A phone may have a slow connection. Longer than that, and the piece of a recording comes again.
    wait_for_piece: Duration,
    /// How long the audit log waits for names from Discord.
    wait_for_names: Duration,
    /// Held from looking at the settings until one is saved, so that two admins can't overwrite each
    /// other.
    saving: Mutex<()>,
    /// How long to wait for someone else's saving.
    wait_to_save: Duration,
    kept: std::sync::Mutex<BTreeMap<UserId, KeptForm>>,
}

/// Sent by someone who has to be confirmed as an admin again. It is saved right after that.
struct KeptForm {
    what: String,
    fields: Fields,
    until: Timestamp,
}

type Shared = State<Arc<Site>>;

/// Someone who is signed in.
struct Visitor {
    session: Session,
    token: Token,
}

impl Site {
    /// `None` until `setup` asked for the dashboard and the page's address.
    fn new(config: &Config, app: Arc<App>) -> Result<Option<Self>> {
        let (Some(site), Some(dashboard), Some(key)) =
            (&config.site.url, &config.dashboard.url, &config.dashboard.sign_in_key)
        else {
            return Ok(None);
        };
        let wrong = |what| Error::new(ErrorKind::InvalidInput, what);
        Ok(Some(Self {
            app,
            dashboard: origin(dashboard).ok_or(wrong("reading dashboard.url"))?,
            checker: Checker {
                origin: origin(site).ok_or(wrong("reading site.url"))?,
                key: Checker::parse_key(key).ok_or(wrong("reading dashboard.sign_in_key"))?,
            },
            guild: config.discord.guild_id,
            model: recorder::model(&config.model),
            space: {
                let folder = config.data_dir.clone();
                Box::new(move || Space::in_folder(&folder))
            },
            requests: Semaphore::new(REQUESTS_AT_ONCE),
            recent: recorder::Recent::default(),
            wait_for_form: Duration::from_secs(10),
            wait_for_piece: Duration::from_secs(30),
            wait_for_names: Duration::from_secs(5),
            saving: Mutex::new(()),
            wait_to_save: Duration::from_secs(10),
            kept: std::sync::Mutex::default(),
        }))
    }

    async fn visitor(&self, headers: &HeaderMap) -> Result<Option<Visitor>> {
        let Some(token) = cookie(headers, SESSION).and_then(Token::parse) else {
            return Ok(None);
        };
        let session = self.app.services.store.sign_in().session(token.hash(), self.app.now());
        Ok(session.await?.map(|session| Visitor { session, token }))
    }

    fn keep_form(&self, user: UserId, what: String, fields: Fields) {
        let until = self.app.now() + FORM_KEPT;
        let mut kept = self.kept.lock().unwrap_or_else(PoisonError::into_inner);
        kept.insert(user, KeptForm { what, fields, until });
    }

    fn take_form(&self, user: UserId) -> Option<KeptForm> {
        let now = self.app.now();
        let mut kept = self.kept.lock().unwrap_or_else(PoisonError::into_inner);
        kept.retain(|_, form| now < form.until);
        kept.remove(&user)
    }
}

/// Such as `https://dobby.example.org`.
fn origin(address: &str) -> Option<String> {
    let origin = url::Url::parse(address).ok()?.origin();
    origin.is_tuple().then(|| origin.ascii_serialization())
}

pub fn routes(config: &Config, app: Arc<App>) -> Result<Router> {
    let Some(site) = Site::new(config, app)? else {
        return Ok(Router::new().route("/", get(async || pages::not_set_up())));
    };
    Ok(pages_of(Arc::new(site)))
}

fn pages_of(site: Arc<Site>) -> Router {
    // Whoever reloads the page after sending a form asks for the form's address.
    let to = |place: &'static str| async move || go(place, &[]);
    Router::new()
        .route("/", get(home))
        .route("/settings", get(settings::show))
        .route("/settings/{what}", get(to("/settings")).post(settings::save))
        .route("/audit", get(audit::show))
        .route(recorder::PLACE, get(recorder::show))
        .route("/recorder/start", post(recorder::start))
        .route("/recorder/pieces/{number}", put(recorder::take_piece))
        .route("/recorder/still-there", post(recorder::still_there))
        .route("/recorder/stop", post(recorder::stop))
        .route("/recorder/progress", post(recorder::progress))
        .route("/recorder.js", get(recorder::script))
        .route("/recorder-microphone.js", get(recorder::microphone))
        .route("/sign-in", get(signed_in))
        .route("/sign-out", get(to("/")).post(sign_out))
        .route("/style.css", get(style))
        .fallback(async || {
            let text = "Dobby has no page at this address.";
            page(StatusCode::NOT_FOUND, pages::message("Not found", text))
        })
        .layer(from_fn_with_state(Arc::clone(&site), protect))
        .with_state(site)
}

/// Holds for every answer, also for errors.
async fn protect(State(site): Shared, request: Request, next: Next) -> Response {
    // It needs the microphone, which a framed page doesn't get, and scripts: exactly these two.
    let is_recorder = request.uri().path() == recorder::PLACE;
    let (frame, microphone) =
        if is_recorder { ("'none'", "(self)") } else { (site.dashboard.as_str(), "()") };
    let own = &site.checker.origin;
    let scripts = if is_recorder {
        format!("script-src {own}/recorder.js {own}/recorder-microphone.js; connect-src 'self'; ")
    } else {
        String::new()
    };
    let policy = format!(
        "default-src 'none'; {scripts}style-src 'self'; form-action 'self'; base-uri 'none'; \
         frame-ancestors {frame}"
    );
    let permissions = format!("camera=(), geolocation=(), microphone={microphone}");
    let mut response = match site.requests.try_acquire() {
        Ok(_one) => next.run(request).await,
        Err(_) => {
            let text = "Too many people are asking for Dobby's page. Try again in a minute.";
            page(StatusCode::SERVICE_UNAVAILABLE, pages::message("Busy", text))
        }
    };
    let headers = response.headers_mut();
    for (name, value) in [
        (header::CONTENT_SECURITY_POLICY, policy.as_str()),
        (HeaderName::from_static("permissions-policy"), &permissions),
        (header::CACHE_CONTROL, "no-store"),
        // The address of a sign-in has a code in it.
        (header::REFERRER_POLICY, "same-origin"),
        (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        (header::STRICT_TRANSPORT_SECURITY, "max-age=31536000"),
    ] {
        if let Ok(value) = HeaderValue::from_str(value) {
            headers.insert(name, value);
        }
    }
    response
}

fn cookie<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(';'))
        .find_map(|pair| pair.trim().strip_prefix(name)?.strip_prefix('='))
}

fn page(status: StatusCode, page: Markup) -> Response {
    let html = [(header::CONTENT_TYPE, "text/html; charset=utf-8")];
    (status, html, page.into_string()).into_response()
}

/// To another page, with cookies to set.
fn go(to: &str, cookies: &[String]) -> Response {
    let mut response = (StatusCode::SEE_OTHER, [(header::LOCATION, to)]).into_response();
    for cookie in cookies {
        if let Ok(cookie) = HeaderValue::from_str(cookie) {
            response.headers_mut().append(header::SET_COOKIE, cookie);
        }
    }
    response
}

fn failed(error: &Error) -> Response {
    tracing::warn!(%error, "Dobby's page could not answer");
    page(StatusCode::SERVICE_UNAVAILABLE, pages::message("That didn't work", error.user_text()))
}

/// Where someone can be sent after signing in. Never another site's address.
fn way_back(path: &str) -> String {
    let known = || (path == "/settings").then(|| path.to_owned());
    audit::way_back(path)
        .or_else(|| recorder::way_back(path))
        .or_else(known)
        .unwrap_or_else(|| "/".into())
}

/// Sends someone without a session to the dashboard.
fn ask_to_sign_in(site: &Site, back: &str) -> Result<Response> {
    let token = Token::new()?;
    let to = format!("{}/api/dobby/sign-in?state={}", site.dashboard, token.state());
    let back = way_back(back);
    let cookie = format!("{SIGNING_IN}={}.{back}; {COOKIE}; Max-Age=300", token.expose());
    Ok(go(&to, &[cookie]))
}

/// The dashboard sent someone back.
async fn signed_in(State(site): Shared, RawQuery(query): RawQuery, headers: HeaderMap) -> Response {
    finish_sign_in(&site, &Fields::parse(query.as_deref().unwrap_or_default().as_bytes()), &headers)
        .await
        .unwrap_or_else(|error| failed(&error))
}

async fn finish_sign_in(site: &Site, query: &Fields, headers: &HeaderMap) -> Result<Response> {
    let kept = cookie(headers, SIGNING_IN).and_then(|value| value.split_once('.'));
    let back = way_back(kept.map_or("/", |(_, back)| back));
    let refused = |text| page(StatusCode::FORBIDDEN, pages::sign_in_problem(text, &back));
    // Asking the dashboard again without a cookie would go around in circles.
    let Some((token, _)) = kept else {
        return Ok(refused("Your browser didn't keep Dobby's cookie. Open Dobby in its own tab."));
    };
    let state = Token::parse(token).map(|token| token.state());
    let Some(state) = state.filter(|state| sign_in::same(state, query.get("state"))) else {
        return Ok(refused("That sign-in is from another tab or is too old."));
    };
    match query.get("error") {
        "" => {}
        "signed_out" => return Ok(refused("Sign in to the officer dashboard first.")),
        "no_discord" => {
            return Ok(refused(
                "Your dashboard account has no Discord account. Add it to your profile there.",
            ));
        }
        "not_officer" => return Ok(refused("Dobby's page is for officers.")),
        _ => return Ok(refused("The dashboard didn't sign you in.")),
    }
    let now = site.app.now();
    let Some(code) = site.checker.check(query.get("code"), &state, now) else {
        return Ok(refused("That sign-in didn't work or is too old."));
    };
    let token = Token::new()?;
    let store = &site.app.services.store;
    let new = NewSession {
        token: token.hash(),
        expires: now + SESSION_LIFE,
        session: Session {
            user: code.user,
            admin_until: code.is_admin.then(|| now + ADMIN_LIFE),
            form_key: Token::new()?.expose().to_owned(),
        },
        replaces: cookie(headers, SESSION).and_then(Token::parse).map(|token| token.hash()),
    };
    if !store.sign_in().redeem((code.id, code.expires), new, now).await? {
        return Ok(refused("That sign-in was used already."));
    }
    let life = SESSION_LIFE.as_secs();
    Ok(go(
        &back,
        &[
            format!("{SESSION}={}; {COOKIE}; Max-Age={life}", token.expose()),
            format!("{SIGNING_IN}=; {COOKIE}; Max-Age=0"),
        ],
    ))
}

async fn sign_out(State(site): Shared, headers: HeaderMap, body: Body) -> Response {
    let ended = async {
        match posted(&site, &headers, body, "/").await? {
            Ok((visitor, _)) => {
                site.app.services.store.sign_in().sign_out(visitor.token.hash()).await?;
                let mut response = page(
                    StatusCode::OK,
                    pages::sign_in_problem("You are signed out of Dobby.", "/"),
                );
                let session = format!("{SESSION}=; {COOKIE}; Max-Age=0");
                for gone in [session, recorder::forget_cookie()] {
                    if let Ok(gone) = HeaderValue::from_str(&gone) {
                        response.headers_mut().append(header::SET_COOKIE, gone);
                    }
                }
                Ok(response)
            }
            Err(refused) => Ok(refused),
        }
    };
    ended.await.unwrap_or_else(|error| failed(&error))
}

/// Who sent a form, and what is in it. A form from anywhere but Dobby's own page is refused. Only the
/// form of someone who is signed in is read at all. `back` is where the form was.
async fn posted(
    site: &Site,
    headers: &HeaderMap,
    body: Body,
    back: &str,
) -> Result<std::result::Result<(Visitor, Fields), Response>> {
    let refused = |status, text| Ok(Err(page(status, pages::sign_in_problem(text, back))));
    let from = headers.get(header::ORIGIN).and_then(|origin| origin.to_str().ok());
    if from != Some(site.checker.origin.as_str()) {
        return refused(StatusCode::FORBIDDEN, "That didn't come from Dobby's page.");
    }
    let Some(visitor) = site.visitor(headers).await? else {
        return refused(StatusCode::UNAUTHORIZED, "You were signed out. Nothing was changed.");
    };
    let Ok(body) = tokio::time::timeout(site.wait_for_form, to_bytes(body, LONGEST_FORM)).await
    else {
        return refused(StatusCode::REQUEST_TIMEOUT, "That took too long. Nothing was changed.");
    };
    let Ok(body) = body else {
        return refused(StatusCode::PAYLOAD_TOO_LARGE, "That was too much. Nothing was changed.");
    };
    let fields = Fields::parse(&body);
    if !sign_in::same(&visitor.session.form_key, fields.get("key")) {
        return refused(StatusCode::FORBIDDEN, "That page is too old. Nothing was changed.");
    }
    Ok(Ok((visitor, fields)))
}

async fn home(State(site): Shared, headers: HeaderMap) -> Response {
    let shown = async {
        let Some(visitor) = site.visitor(&headers).await? else {
            return ask_to_sign_in(&site, "/");
        };
        // Discord tells the server's roles only if the token and the connection work.
        let (discord, health) =
            tokio::join!(site.app.services.discord.roles(), site.app.connector_health());
        let zone = site.app.time_zone().await?;
        // Only admins can do something about it.
        let is_admin = visitor.session.admin_until.is_some();
        let shortage = if is_admin { (site.space)().shortage() } else { None };
        let settings = site.app.services.store.settings();
        let known =
            if is_admin { Known::read(&site.app.services.store).await? } else { Known::default() };
        let feed_works = site.app.checks.feed_works();
        let key_trouble = key_trouble(&known, feed_works, site.app.now(), &zone);
        let policy = settings.get(&ACCESS_POLICY).await?;
        let roles = discord.ok().map(settings::names_of);
        let nobody_may =
            is_admin && settings::nobody_may(&policy.unwrap_or_default(), roles.as_ref());
        let shown = pages::home(
            &visitor,
            nobody_may,
            shortage.as_deref(),
            key_trouble.as_deref(),
            roles.is_some(),
            &health?,
            &zone,
        );
        Ok(page(StatusCode::OK, shown))
    };
    shown.await.unwrap_or_else(|error| failed(&error))
}

/// What an admin has to do about Dobby's key for the dashboard.
fn key_trouble(
    known: &Known,
    feed_works: Option<bool>,
    now: Timestamp,
    zone: &TimeZone,
) -> Option<String> {
    const NEW_KEY: &str = "ask a dashboard admin for a new one, run ./dobby setup dashboard on Dobby's \
                           machine and restart Dobby.";
    let end = known.ends_soon(now);
    let day = end.map(|end| end.to_zoned_datetime(zone.clone()).strftime("%b %-d, %Y").to_string());
    let Some(refusal) = known.refusal else {
        let day = day?;
        return Some(format!(
            "Dobby's key for the officer dashboard ends on {day}. Before that, {NEW_KEY}"
        ));
    };
    let trouble = match (refusal, feed_works) {
        (Refusal::Dashboard, _) => format!(
            "The officer dashboard no longer accepts Dobby's key. It has ended or was revoked, or whoever \
             made it left or may not make one any more. Until there is a new one, nothing that needs the dashboard \
             works. Then Dobby goes on where it stopped. To fix it, {NEW_KEY}"
        ),
        (Refusal::NotOnlyDobbys, _) => {
            "Dobby's key for the officer dashboard also has permissions that aren't Dobby's. So the dashboard \
             can't show whether Dobby runs, and Dobby can't get the club's time zone from it. The rest isn't \
             affected by this. To fix it, ask a dashboard admin for a key with only the three dobby \
             permissions, run ./dobby setup dashboard on Dobby's machine and restart Dobby."
                .into()
        }
        (Refusal::CloudflareAccess, Some(true)) => {
            "Cloudflare Access doesn't let Dobby tell the officer dashboard that it runs, so the dashboard may \
             show it as offline. To fix it, let Dobby's service token through to /api/bot in Cloudflare too."
                .into()
        }
        (Refusal::CloudflareAccess, None) => {
            "Cloudflare Access doesn't let Dobby tell the officer dashboard that it runs, and stops perhaps \
             more than this. To fix it, check Dobby's service token in Cloudflare, and that it is let through \
             to /api/bot too."
                .into()
        }
        (Refusal::CloudflareAccess, Some(false)) => {
            "Cloudflare Access doesn't let Dobby through to the officer dashboard, so nothing that needs \
             the dashboard works. Check Dobby's service token in Cloudflare. If you make a new one, run \
             ./dobby setup dashboard on Dobby's machine and restart Dobby."
                .into()
        }
    };
    let ends = if end.is_some_and(|end| end <= now) { "ended" } else { "ends" };
    let day = day.map(|day| format!(" Dobby's key {ends} on {day}.")).unwrap_or_default();
    Some(trouble + &day)
}

async fn style() -> Response {
    ([(header::CONTENT_TYPE, "text/css")], include_str!("style.css")).into_response()
}

#[cfg(test)]
mod tests;
