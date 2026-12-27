//! Sessions of Dobby's page, and the sign-in codes that were used.

use crate::{Store, from_db, to_db, to_ms};
use dobby_core::{Result, ids::UserId};
use jiff::Timestamp;
use rusqlite::{OptionalExtension, params};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Session {
    pub user: UserId,
    /// May change Dobby's settings, as the dashboard said when they signed in.
    pub is_admin: bool,
}

/// The SHA-256 of a session's cookie.
pub type TokenHash = [u8; 32];

#[derive(Clone, Copy)]
pub struct SignIn<'a>(pub(crate) &'a Store);

impl SignIn<'_> {
    /// Uses up a checked code and starts a session. `false` if the code was used before: then there
    /// is no session. The code is remembered until `code_expires`.
    pub async fn redeem(
        self,
        (code, code_expires): (String, Timestamp),
        (token, token_expires): (TokenHash, Timestamp),
        session: Session,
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
                    db.execute(
                        "INSERT INTO sessions (token_hash, user_id, is_admin, expires_at)
                         VALUES (?1, ?2, ?3, ?4)",
                        params![
                            token,
                            to_db(session.user.get()),
                            session.is_admin,
                            to_ms(token_expires)
                        ],
                    )?;
                }
                Ok(is_new)
            })
            .await
    }

    pub async fn session(self, token: TokenHash, now: Timestamp) -> Result<Option<Session>> {
        self.0
            .read("reading a session", move |db| {
                db.prepare_cached(
                    "SELECT user_id, is_admin FROM sessions
                     WHERE token_hash = ?1 AND expires_at > ?2",
                )?
                .query_row(params![token, to_ms(now)], |row| {
                    Ok(Session { user: UserId::new(from_db(row.get(0)?)), is_admin: row.get(1)? })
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
        let sam = Session { user: UserId::new(u64::MAX), is_admin: true };
        let redeem = |code: &str, token, now| {
            let code = (code.to_owned(), at(60));
            store.sign_in().redeem(code, ([token; 32], at(100)), sam, at(now))
        };
        let session = |token, now| store.sign_in().session([token; 32], at(now));
        assert!(redeem("a", 1, 0).await.unwrap());
        assert!(!redeem("a", 2, 59).await.unwrap(), "used");
        assert_eq!(session(2, 59).await.unwrap(), None);
        assert_eq!(session(1, 99).await.unwrap(), Some(sam));
        assert_eq!(session(1, 100).await.unwrap(), None, "too old");

        assert!(redeem("b", 3, 50).await.unwrap());
        store.sign_in().sign_out([3; 32]).await.unwrap();
        assert_eq!(session(3, 51).await.unwrap(), None);
        assert!(session(1, 51).await.unwrap().is_some(), "only that one");
    }
}
