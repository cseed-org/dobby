//! Signing officers in, with a code from the officer dashboard. `docs/architecture.md` has the
//! contract with the dashboard.
//!
//! 1. Someone without a session is sent to the dashboard, with the hash of a secret in their cookie.
//! 2. The dashboard, where they are signed in, sends them back with a code it signed for that hash.
//! 3. Dobby checks the code, uses it up and starts a session of its own.

use aws_lc_rs::{
    constant_time::verify_slices_are_equal,
    digest::{SHA256, digest},
    signature::{ED25519, UnparsedPublicKey},
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD as BASE64};
use dobby_core::{Error, Result, ids::UserId};
use dobby_store::TokenHash;
use jiff::{SignedDuration, Timestamp};
use serde::Deserialize;

/// Signed together with the code, so that a signature made for something else is no code.
const PURPOSE: &str = "dobby-sign-in-v1.";
/// The longest that a code may be valid.
const CODE_LIFE: SignedDuration = SignedDuration::from_secs(60);
/// How far the two machines' clocks may be apart.
const CLOCKS_APART: SignedDuration = SignedDuration::from_secs(30);
/// Short, because Dobby hears only at the next sign-in that someone stopped being an officer.
/// Signing in again needs no click while the dashboard's own session lasts.
pub const SESSION_LIFE: SignedDuration = SignedDuration::from_hours(1);

/// Shorter still for the right to change settings. After that, Settings asks the dashboard again.
pub const ADMIN_LIFE: SignedDuration = SignedDuration::from_mins(10);

const LONGEST_CODE: usize = 2048;

/// The secret of one sign-in or session, in one browser's cookie.
pub struct Token(String);

impl Token {
    pub fn new() -> Result<Self> {
        let mut bytes = [0; 32];
        getrandom::fill(&mut bytes)
            .map_err(|_| Error::internal("asking the system for random bytes"))?;
        Ok(Self(BASE64.encode(bytes)))
    }

    /// From a cookie. Anything that Dobby can't have made is no token.
    pub fn parse(text: &str) -> Option<Self> {
        let is_one = BASE64.decode(text).is_ok_and(|bytes| bytes.len() == 32);
        is_one.then(|| Self(text.to_owned()))
    }

    pub fn expose(&self) -> &str {
        &self.0
    }

    /// What the database keeps of a session's token.
    pub fn hash(&self) -> TokenHash {
        sha256(&[&self.0])
    }

    /// What the dashboard gets to see of a sign-in's token.
    pub fn state(&self) -> String {
        BASE64.encode(self.hash())
    }
}

pub fn sha256(parts: &[&str]) -> [u8; 32] {
    let mut hash = [0; 32];
    // SHA-256 is always 32 bytes.
    hash.copy_from_slice(digest(&SHA256, parts.concat().as_bytes()).as_ref());
    hash
}

/// Compares without telling by the time it takes how much was right.
pub fn same(one: &str, other: &str) -> bool {
    verify_slices_are_equal(one.as_bytes(), other.as_bytes()).is_ok()
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Payload {
    /// The origin of the Dobby that it is for.
    aud: String,
    iat: i64,
    exp: i64,
    /// Different for every code.
    jti: String,
    state: String,
    discord_id: UserId,
    admin: bool,
}

/// A code that is right, apart from whether it was used before.
#[derive(Debug, PartialEq, Eq)]
pub struct CheckedCode {
    pub id: String,
    /// Until when to remember that it was used.
    pub expires: Timestamp,
    pub user: UserId,
    pub is_admin: bool,
}

/// Checks codes for one Dobby.
pub struct Checker {
    pub origin: String,
    pub key: [u8; 32],
}

impl Checker {
    pub fn parse_key(text: &str) -> Option<[u8; 32]> {
        BASE64.decode(text).ok()?.try_into().ok()
    }

    /// `None` for whatever is wrong with it: people can't do anything with the reason.
    pub fn check(&self, code: &str, state: &str, now: Timestamp) -> Option<CheckedCode> {
        if code.len() > LONGEST_CODE {
            return None;
        }
        let (payload, signature) = code.split_once('.')?;
        let signature = BASE64.decode(signature).ok()?;
        UnparsedPublicKey::new(&ED25519, self.key)
            .verify([PURPOSE, payload].concat().as_bytes(), &signature)
            .ok()?;
        // Only now is it worth reading.
        let payload: Payload = serde_json::from_slice(&BASE64.decode(payload).ok()?).ok()?;
        let made = Timestamp::from_second(payload.iat).ok()?;
        let expires = Timestamp::from_second(payload.exp).ok()?;
        let life = expires.duration_since(made);
        let forgotten = expires.checked_add(CLOCKS_APART).ok()?;
        let is_right = payload.aud == self.origin
            && same(&payload.state, state)
            && (1..=128).contains(&payload.jti.len())
            && life > SignedDuration::ZERO
            && life <= CODE_LIFE
            && made.duration_since(now) <= CLOCKS_APART
            && now < forgotten;
        is_right.then_some(CheckedCode {
            id: payload.jti,
            expires: forgotten,
            user: payload.discord_id,
            is_admin: payload.admin,
        })
    }
}

#[cfg(test)]
pub mod tests;
