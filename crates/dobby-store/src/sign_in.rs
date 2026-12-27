//! Sessions of Dobby's page, and the sign-in codes that were used.

use crate::{Store, from_db, from_ms, to_db, to_ms};
use dobby_core::{Result, ids::UserId};
use jiff::Timestamp;
use rusqlite::{OptionalExtension, params};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Session {
    pub user: UserId,
    /// Until when they may change Dobby's settings, if the dashboard said that they are an admin. It is
    /// shorter than the session: after that, the dashboard has to say it again.
    pub admin_until: Option<Timestamp>,
    /// In every form of the page, so that another site can't send one.
    pub form_key: String,
}

/// The SHA-256 of a session's cookie.
pub type TokenHash = [u8; 32];

/// A session to start.
pub struct NewSession {
    pub token: TokenHash,
    pub expires: Timestamp,
    pub session: Session,
    /// The browser's session until now, which ends. If it is the same person's, the new one keeps its
    /// form key, so that a page they are still filling in works on.
    pub replaces: Option<TokenHash>,
}

#[derive(Clone, Copy)]
pub struct SignIn<'a>(pub(crate) &'a Store);

impl SignIn<'_> {
    /// Uses up a checked code and starts a session. `false` if the code was used before: then there
    /// is no session. The code is remembered until `code_expires`.
    pub async fn redeem(
        self,
        (code, code_expires): (String, Timestamp),
        new: NewSession,
        now: Timestamp,
    ) -> Result<bool> {
        self.0
            .write("signing someone in", move |db| {
                db.execute("DELETE FROM sessions WHERE expires_at <= ?1", [to_ms(now)])?;
                db.execute("DELETE FROM used_sign_in_codes WHERE expires_at <= ?1", [to_ms(now)])?;
                let is_new = db.execute(
                    "INSERT INTO used_sign_in_codes (id, expires_at) VALUES (?1, ?2)
                     ON CONFLICT (id) DO NOTHING",
                    params![code, to_ms(code_expires)],
                )? > 0;
                if is_new {
                    let user = to_db(new.session.user.get());
                    db.execute(
                        "INSERT INTO sessions (token_hash, user_id, form_key, admin_until, expires_at)
                         VALUES (?1, ?2, COALESCE(
                             (SELECT form_key FROM sessions WHERE token_hash = ?3 AND user_id = ?2),
                             ?4), ?5, ?6)",
                        params![
                            new.token,
                            user,
                            new.replaces,
                            new.session.form_key,
                            new.session.admin_until.map(to_ms),
                            to_ms(new.expires)
                        ],
                    )?;
                    db.execute("DELETE FROM sessions WHERE token_hash = ?1", [new.replaces])?;
                }
                Ok(is_new)
            })
            .await
    }

    pub async fn session(self, token: TokenHash, now: Timestamp) -> Result<Option<Session>> {
        self.0
            .read("reading a session", move |db| {
                db.prepare_cached(
                    "SELECT user_id, admin_until, form_key FROM sessions
                     WHERE token_hash = ?1 AND expires_at > ?2",
                )?
                .query_row(params![token, to_ms(now)], |row| {
                    Ok(Session {
                        user: UserId::new(from_db(row.get(0)?)),
                        admin_until: row.get::<_, Option<i64>>(1)?.map(from_ms).transpose()?,
                        form_key: row.get(2)?,
                    })
                })
                .optional()
            })
            .await
    }

    pub async fn sign_out(self, token: TokenHash) -> Result<()> {
        self.0
            .write("signing someone out", move |db| {
                db.execute("DELETE FROM sessions WHERE token_hash = ?1", [token]).map(drop)
            })
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{at, store};

    #[tokio::test]
    async fn a_code_works_once_and_a_session_ends() {
        let (store, _folder) = store();
        let sam = Session {
            user: UserId::new(u64::MAX),
            admin_until: Some(at(10)),
            form_key: "key".into(),
        };
        let redeem = |code: &str, token, now| {
            let code = (code.to_owned(), at(60));
            let new = NewSession {
                token: [token; 32],
                expires: at(100),
                session: sam.clone(),
                replaces: None,
            };
            store.sign_in().redeem(code, new, at(now))
        };
        let session = |token, now| store.sign_in().session([token; 32], at(now));
        assert!(redeem("a", 1, 0).await.unwrap());
        assert!(!redeem("a", 2, 59).await.unwrap(), "used");
        assert_eq!(session(2, 59).await.unwrap(), None);
        assert_eq!(session(1, 99).await.unwrap(), Some(sam.clone()));
        assert_eq!(session(1, 100).await.unwrap(), None, "too old");

        assert!(redeem("b", 3, 50).await.unwrap());
        store.sign_in().sign_out([3; 32]).await.unwrap();
        assert_eq!(session(3, 51).await.unwrap(), None);
        assert!(session(1, 51).await.unwrap().is_some(), "only that one");
    }

    #[tokio::test]
    async fn a_renewed_session_replaces_the_old_one_and_only_the_same_person_keeps_the_form_key() {
        let (store, _folder) = store();
        let start = async |code: &str, token: u8, user, key: &str, replaces: Option<u8>| {
            let new = NewSession {
                token: [token; 32],
                expires: at(100),
                session: Session {
                    user: UserId::new(user),
                    admin_until: None,
                    form_key: key.into(),
                },
                replaces: replaces.map(|token| [token; 32]),
            };
            store.sign_in().redeem((code.to_owned(), at(60)), new, at(0)).await.unwrap()
        };
        let key = async |token: u8| {
            let session = store.sign_in().session([token; 32], at(1)).await.unwrap();
            session.map(|session| session.form_key)
        };
        assert!(start("a", 1, 1, "first", None).await);
        assert!(!start("a", 2, 1, "second", Some(1)).await);
        assert_eq!(key(1).await.unwrap(), "first", "a used code ends nothing");

        assert!(start("b", 2, 1, "second", Some(1)).await);
        assert_eq!((key(1).await, key(2).await.unwrap()), (None, "first".into()));
        assert!(start("c", 3, 7, "third", Some(2)).await);
        assert_eq!((key(2).await, key(3).await.unwrap()), (None, "third".into()));
    }
}
