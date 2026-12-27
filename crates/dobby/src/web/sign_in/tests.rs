use super::*;
use aws_lc_rs::signature::{Ed25519KeyPair, KeyPair};
use serde_json::{Value, json};

pub const ORIGIN: &str = "https://dobby.example.org";

/// The dashboard's side of the contract.
pub struct Dashboard(Ed25519KeyPair);

impl Dashboard {
    pub fn new() -> Self {
        Self(Ed25519KeyPair::from_seed_unchecked(&[7; 32]).unwrap())
    }

    pub fn public_key(&self) -> String {
        BASE64.encode(self.0.public_key().as_ref())
    }

    pub fn sign(&self, purpose: &str, payload: &Value) -> String {
        let payload = BASE64.encode(payload.to_string());
        let signature = self.0.sign(format!("{purpose}{payload}").as_bytes());
        format!("{payload}.{}", BASE64.encode(signature.as_ref()))
    }

    /// A right one.
    pub fn code(&self, id: &str, state: &str, admin: bool, now: Timestamp) -> String {
        self.sign(PURPOSE, &payload(id, state, admin, now))
    }
}

fn payload(id: &str, state: &str, admin: bool, now: Timestamp) -> Value {
    let now = now.as_second();
    json!({"aud": ORIGIN, "iat": now, "exp": now + 60, "jti": id, "state": state,
        "discordId": "1", "admin": admin})
}

fn now() -> Timestamp {
    "2026-12-26T12:00:00Z".parse().unwrap()
}

fn checker(dashboard: &Dashboard) -> Checker {
    let key = Checker::parse_key(&dashboard.public_key()).unwrap();
    Checker { origin: ORIGIN.into(), key }
}

#[test]
fn a_right_code_says_who_it_is() {
    let dashboard = Dashboard::new();
    let checked =
        checker(&dashboard).check(&dashboard.code("a", "mine", true, now()), "mine", now());
    let checked = checked.unwrap();
    assert_eq!(checked.session, Session { user: UserId::new(1), is_admin: true });
    assert_eq!(checked.id, "a");
    assert_eq!(checked.expires, now() + SignedDuration::from_secs(90));
}

#[test]
fn a_code_is_refused_if_anything_about_it_is_wrong() {
    let dashboard = Dashboard::new();
    let checker = checker(&dashboard);
    let second = now().as_second();
    for (field, value) in [
        ("aud", json!("https://other.example.org")),
        ("state", json!("someone else's")),
        ("exp", json!(second + 61)),
        ("exp", json!(second)),
        ("iat", json!(second + 31)),
        ("jti", json!("")),
        ("discordId", json!("Sam")),
        ("admin", Value::Null),
    ] {
        let mut payload = payload("a", "mine", true, now());
        payload[field] = value.clone();
        let code = dashboard.sign(PURPOSE, &payload);
        assert!(checker.check(&code, "mine", now()).is_none(), "{field}: {value}");
    }
    let code = dashboard.code("a", "mine", false, now());
    let later = |seconds| now() + SignedDuration::from_secs(seconds);
    assert!(checker.check(&code, "mine", later(89)).is_some());
    assert!(checker.check(&code, "mine", later(90)).is_none(), "too late");

    let for_something_else = dashboard.sign("", &payload("a", "mine", true, now()));
    let (_, signature) = code.split_once('.').unwrap();
    let raised = BASE64.encode(payload("a", "mine", true, now()).to_string());
    for wrong in [
        for_something_else,
        format!("{raised}.{signature}"),
        raised,
        String::new(),
        "a.b".into(),
        "a".repeat(5000),
    ] {
        assert!(checker.check(&wrong, "mine", now()).is_none());
    }
    let other = Checker { key: [1; 32], origin: ORIGIN.into() };
    assert!(other.check(&code, "mine", now()).is_none(), "another dashboard's key");
}

#[test]
fn tokens_differ_and_only_real_ones_are_read() {
    let (one, other) = (Token::new().unwrap(), Token::new().unwrap());
    assert_ne!(one.expose(), other.expose());
    assert_eq!(Token::parse(one.expose()).unwrap().hash(), one.hash());
    assert_ne!(one.state(), one.form_key());
    for wrong in ["", "short", "; Path=/", &"A".repeat(44)] {
        assert!(Token::parse(wrong).is_none(), "{wrong}");
    }
}
