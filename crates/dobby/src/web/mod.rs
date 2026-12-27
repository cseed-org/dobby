//! Dobby's page. Rendered here, without JavaScript, and shown in a frame on the officer dashboard.
//!
//! - Officers see how the connections are. Only dashboard admins see and change settings.
//! - It never shows a secret and never asks for one: `dobby setup` does that.
//! - The recorder is a page of its own at `/recorder`, never in a frame, because a browser gives a
//!   microphone to a framed page only if the site around it allows that.

mod forms;
mod pages;
mod settings;
pub mod sign_in;

use crate::config::Config;
use axum::{
    Router,
    extract::{RawQuery, Request, State},
    http::{HeaderMap, HeaderName, HeaderValue, StatusCode, header},
    middleware::{Next, from_fn_with_state},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use dobby_app::App;
use dobby_core::{Error, ErrorKind, Result, ids::GuildId};
use dobby_store::Session;
use forms::Fields;
use maud::Markup;
use sign_in::{Checker, SESSION_LIFE, Token};
use std::sync::Arc;

/// `__Host-` cookies are only for this host, and only over HTTPS. `Partitioned` ones work in a frame,
/// and only under the site that they were set under.
const SESSION: &str = "__Host-dobby-session";
const SIGNING_IN: &str = "__Host-dobby-sign-in";
const COOKIE: &str = "Path=/; Secure; HttpOnly; SameSite=None; Partitioned";

pub struct Site {
    app: Arc<App>,
    /// Of the dashboard, where people sign in.
    dashboard: String,
    checker: Checker,
    /// The club's server.
    guild: Option<GuildId>,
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
        }))
    }

    async fn visitor(&self, headers: &HeaderMap) -> Result<Option<Visitor>> {
        let Some(token) = cookie(headers, SESSION).and_then(Token::parse) else {
            return Ok(None);
        };
        let session = self.app.services.store.sign_in().session(token.hash(), self.app.now());
        Ok(session.await?.map(|session| Visitor { session, token }))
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
    let site = Arc::new(site);
    Ok(Router::new()
        .route("/", get(home))
        .route("/settings", get(settings::show))
        .route("/settings/{what}", post(settings::save))
        .route("/audit", get(settings::audit))
        .route("/recorder", get(recorder))
        .route("/sign-in", get(signed_in))
        .route("/sign-out", post(sign_out))
        .route("/style.css", get(style))
        .layer(from_fn_with_state(Arc::clone(&site), protect))
        .with_state(site))
}

/// Holds for every answer, also for errors.
async fn protect(State(site): Shared, request: Request, next: Next) -> Response {
    // The meetings lane opens the recorder as a page of its own.
    let is_recorder = request.uri().path().starts_with("/recorder");
    let (frame, microphone) =
        if is_recorder { ("'none'", "(self)") } else { (site.dashboard.as_str(), "()") };
    let policy = format!(
        "default-src 'none'; style-src 'self'; form-action 'self'; base-uri 'none'; \
         frame-ancestors {frame}"
    );
    let permissions = format!("camera=(), geolocation=(), microphone={microphone}");
    let mut response = next.run(request).await;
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
fn way_back(path: &str) -> &'static str {
    ["/settings", "/audit", "/recorder"].into_iter().find(|known| *known == path).unwrap_or("/")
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
    finish_sign_in(&site, &Fields::parse(query.as_deref().unwrap_or_default()), &headers)
        .await
        .unwrap_or_else(|error| failed(&error))
}

async fn finish_sign_in(site: &Site, query: &Fields, headers: &HeaderMap) -> Result<Response> {
    let refused = |text| page(StatusCode::FORBIDDEN, pages::sign_in_problem(text));
    // Asking the dashboard again without a cookie would go around in circles.
    let Some((token, back)) = cookie(headers, SIGNING_IN).and_then(|value| value.split_once('.'))
    else {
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
    let redeemed = store.sign_in().redeem(
        (code.id, code.expires),
        (token.hash(), now + SESSION_LIFE),
        code.session,
        now,
    );
    if !redeemed.await? {
        return Ok(refused("That sign-in was used already."));
    }
    let life = SESSION_LIFE.as_secs();
    Ok(go(
        way_back(back),
        &[
            format!("{SESSION}={}; {COOKIE}; Max-Age={life}", token.expose()),
            format!("{SIGNING_IN}=; {COOKIE}; Max-Age=0"),
        ],
    ))
}

async fn sign_out(State(site): Shared, headers: HeaderMap, body: String) -> Response {
    let ended = async {
        match posted(&site, &headers, &body).await? {
            Ok((visitor, _)) => {
                site.app.services.store.sign_in().sign_out(visitor.token.hash()).await?;
                let mut response =
                    page(StatusCode::OK, pages::sign_in_problem("You are signed out of Dobby."));
                if let Ok(gone) = HeaderValue::from_str(&format!("{SESSION}=; {COOKIE}; Max-Age=0"))
                {
                    response.headers_mut().append(header::SET_COOKIE, gone);
                }
                Ok(response)
            }
            Err(refused) => Ok(refused),
        }
    };
    ended.await.unwrap_or_else(|error| failed(&error))
}

/// Who sent a form, and what is in it. A form from anywhere but Dobby's own page is refused.
async fn posted(
    site: &Site,
    headers: &HeaderMap,
    body: &str,
) -> Result<std::result::Result<(Visitor, Fields), Response>> {
    let refused = |status, text| Ok(Err(page(status, pages::sign_in_problem(text))));
    let from = headers.get(header::ORIGIN).and_then(|origin| origin.to_str().ok());
    if from != Some(site.checker.origin.as_str()) {
        return refused(StatusCode::FORBIDDEN, "That didn't come from Dobby's page.");
    }
    let Some(visitor) = site.visitor(headers).await? else {
        return refused(StatusCode::UNAUTHORIZED, "You were signed out. Nothing was changed.");
    };
    let fields = Fields::parse(body);
    if !sign_in::same(&visitor.token.form_key(), fields.get("key")) {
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
        Ok(page(StatusCode::OK, pages::home(&visitor, discord.is_ok(), &health?, &zone)))
    };
    shown.await.unwrap_or_else(|error| failed(&error))
}

/// The meetings lane puts the recorder here. Its scripts need a `script-src` in [`protect`].
async fn recorder(State(site): Shared, headers: HeaderMap) -> Response {
    match site.visitor(&headers).await {
        Ok(Some(_)) => {
            page(StatusCode::OK, pages::message("Recorder", "Recording meetings isn't built yet."))
        }
        Ok(None) => ask_to_sign_in(&site, "/recorder").unwrap_or_else(|error| failed(&error)),
        Err(error) => failed(&error),
    }
}

async fn style() -> Response {
    ([(header::CONTENT_TYPE, "text/css")], include_str!("style.css")).into_response()
}

#[cfg(test)]
mod tests;
