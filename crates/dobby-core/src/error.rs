//! One error type. What a person reads and what the log records are both built from fixed text, so
//! neither can carry a token, a message or a query. Only a question to the person can hold names.

use crate::Sensitive;
use std::fmt;

pub type Result<T, E = Error> = std::result::Result<T, E>;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ErrorKind {
    NotAllowed,
    InvalidInput,
    NotFound,
    Expired,
    /// Someone or something else got there first.
    Conflict,
    NotConfigured,
    NotBuilt,
    RateLimited,
    /// The person's DMs are closed. Never retry.
    Unreachable,
    Unavailable,
    Timeout,
    /// A service took a write, and how it ended is not known. Only a person may try again.
    Unsure,
    Internal,
}

impl ErrorKind {
    /// The sentence a person sees, unless [`Error::told`] gives a better one.
    pub const fn user_text(self) -> &'static str {
        match self {
            Self::NotAllowed => "You don't have access to that.",
            Self::InvalidInput => "Dobby couldn't read that. Check it and try again.",
            Self::NotFound => "Dobby couldn't find that.",
            Self::Expired => "That has expired. Please start again.",
            Self::Conflict => "That was already handled.",
            Self::NotConfigured => "That isn't set up yet. Ask an admin to finish Dobby's setup.",
            Self::NotBuilt => "Dobby can't do that yet.",
            Self::RateLimited => "Dobby is a little busy. Try again in a minute.",
            Self::Unreachable => "Dobby can't message that person.",
            Self::Unavailable | Self::Timeout => {
                "A service Dobby needs isn't answering. Try again in a few minutes."
            }
            Self::Unsure => {
                "Dobby can't tell whether that worked. Check before you ask for it again."
            }
            Self::Internal => "Something went wrong on Dobby's side.",
        }
    }

    /// Whether the outside world is certainly unchanged. A write that fails in any other way may
    /// have happened: it ends as `unknown` and is never tried again by itself.
    pub const fn had_no_effect(self) -> bool {
        !matches!(self, Self::Unavailable | Self::Timeout | Self::Unsure | Self::Internal)
    }

    /// Whether the same try can succeed later. Everything else needs a change first.
    pub const fn may_pass(self) -> bool {
        matches!(self, Self::RateLimited | Self::Unavailable | Self::Timeout | Self::Internal)
    }
}

/// `Display` and `Debug` are safe to log. They name the cause's type, never its text, because the
/// text of a parse or HTTP error can quote what it was given.
pub struct Error {
    kind: ErrorKind,
    context: &'static str,
    told: Option<&'static str>,
    question: Option<Sensitive>,
    code: Option<i64>,
    cause: Option<Cause>,
}

struct Cause {
    type_name: &'static str,
    error: Box<dyn std::error::Error + Send + Sync>,
}

impl Error {
    /// `context` says what Dobby was doing, for the log: "reading the settings".
    pub const fn new(kind: ErrorKind, context: &'static str) -> Self {
        Self { kind, context, told: None, question: None, code: None, cause: None }
    }

    pub const fn internal(context: &'static str) -> Self {
        Self::new(ErrorKind::Internal, context)
    }

    pub const fn not_built(what: &'static str) -> Self {
        Self::new(ErrorKind::NotBuilt, what)
    }

    /// A sentence for the person that replaces the kind's usual one.
    #[must_use]
    pub const fn told(mut self, text: &'static str) -> Self {
        self.told = Some(text);
        self
    }

    /// What Dobby has to know first, with names or titles of the club in it. Only `Message::error`
    /// shows it, instead of [`user_text`](Self::user_text), so use it where the answer goes to the
    /// asker alone, as with a tool.
    #[must_use]
    pub fn asking(mut self, question: impl Into<Sensitive>) -> Self {
        self.question = Some(question.into());
        self
    }

    /// The same error as another kind.
    #[must_use]
    pub const fn with_kind(mut self, kind: ErrorKind) -> Self {
        self.kind = kind;
        self
    }

    /// A status or result code, for the log.
    #[must_use]
    pub const fn code(mut self, code: i64) -> Self {
        self.code = Some(code);
        self
    }

    #[must_use]
    pub fn caused_by<E: std::error::Error + Send + Sync + 'static>(mut self, error: E) -> Self {
        self.cause = Some(Cause { type_name: std::any::type_name::<E>(), error: Box::new(error) });
        self
    }

    pub const fn kind(&self) -> ErrorKind {
        self.kind
    }

    /// What Dobby was doing.
    pub const fn context(&self) -> &'static str {
        self.context
    }

    /// What [`asking`](Self::asking) was given.
    pub const fn question(&self) -> Option<&Sensitive> {
        self.question.as_ref()
    }

    /// The only text of an error that may reach Discord or the site, except for its
    /// [`question`](Self::question).
    pub fn user_text(&self) -> &'static str {
        self.told.unwrap_or(self.kind.user_text())
    }

    /// The original error, for code that needs to inspect it. Never log or show it: that is also
    /// why `source()` stays empty.
    pub fn cause(&self) -> Option<&(dyn std::error::Error + Send + Sync + 'static)> {
        self.cause.as_ref().map(|cause| &*cause.error)
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {:?}", self.context, self.kind)?;
        if let Some(code) = self.code {
            write!(f, ", code {code}")?;
        }
        if let Some(cause) = &self.cause {
            write!(f, ", from {}", cause.type_name)?;
        }
        Ok(())
    }
}

impl fmt::Debug for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, f)
    }
}

impl std::error::Error for Error {}

impl From<ErrorKind> for Error {
    fn from(kind: ErrorKind) -> Self {
        Self::new(kind, "request")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::output::Message;

    #[test]
    fn neither_people_nor_logs_see_the_cause() {
        let cause = std::io::Error::other("token sk-synthetic at /data/secret");
        let error = Error::internal("reading a file").code(5).caused_by(cause);
        for text in [error.user_text().to_owned(), error.to_string(), format!("{error:?}")] {
            assert!(!text.contains("sk-synthetic") && !text.contains("/data"), "{text}");
        }
        let logged = error.to_string();
        assert!(logged.starts_with("reading a file: Internal, code 5, from "), "{logged}");
        assert!(logged.ends_with("io::error::Error"), "{logged}");
        assert!(std::error::Error::source(&error).is_none());
        assert!(error.cause().is_some());
    }

    #[test]
    fn a_question_is_shown_and_never_logged() {
        let error = Error::from(ErrorKind::InvalidInput).asking("Which Sam: Sam Lee or Sam Park?");
        assert_eq!(Message::error(&error).text(), "Which Sam: Sam Lee or Sam Park?");
        for text in [error.user_text().to_owned(), error.to_string(), format!("{error:?}")] {
            assert!(!text.contains("Sam"), "{text}");
        }
    }

    #[test]
    fn a_timeout_may_have_had_an_effect() {
        assert!(!ErrorKind::Timeout.had_no_effect());
        assert!(!ErrorKind::Internal.had_no_effect());
        assert!(!ErrorKind::Unsure.had_no_effect() && !ErrorKind::Unsure.may_pass());
        assert!(ErrorKind::NotAllowed.had_no_effect());
        assert!(ErrorKind::RateLimited.may_pass() && !ErrorKind::Unreachable.may_pass());
    }
}
