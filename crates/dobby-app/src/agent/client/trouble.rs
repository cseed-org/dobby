//! What OpenAI and Anthropic say when they turn a question away. Their own words are never shown or
//! logged, because they can quote the question or the key.

use crate::http::Reply;
use dobby_core::{Error, ErrorKind};
use serde_json::Value;
use std::time::Duration;

/// Three in all, as the providers' own libraries do.
const TRIES: u32 = 3;
/// Someone may be waiting for the answer.
const LONGEST_WAIT: Duration = Duration::from_secs(20);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Trouble {
    /// It doesn't know the key, or no longer.
    Key,
    /// Nothing is left on the account.
    Credit,
    /// The account may spend no more, for example this month.
    Limit,
    /// Too many questions in a short time.
    Busy,
    /// The provider itself has too much to do.
    Overloaded,
}

impl Trouble {
    const ALL: [Self; 5] = [Self::Key, Self::Credit, Self::Limit, Self::Busy, Self::Overloaded];

    pub(super) fn in_reply(reply: &Reply) -> Option<Self> {
        let body: Value = serde_json::from_slice(&reply.body).unwrap_or_default();
        let error = &body["error"];
        // OpenAI has the exact reason in `code`, and Anthropic in `details`, for some errors only.
        let code = error["code"].as_str().or(error["details"]["error_code"].as_str());
        let code = code.unwrap_or_default();
        let is_limit = code.ends_with("_spend_limit_exceeded")
            || ["organization_usage_limit_exceeded", "enforced_spend_limit_reached"]
                .contains(&code);
        Some(match reply.status.as_u16() {
            401 => Self::Key,
            _ if is_limit => Self::Limit,
            402 => Self::Credit,
            _ if code == "credit_balance_exhausted" || error["type"] == "insufficient_quota" => {
                Self::Credit
            }
            429 => Self::Busy,
            503 | 529 => Self::Overloaded,
            _ => return None,
        })
    }

    /// How long to wait before the next try, or `None` to give up. `asked` is what the provider asks
    /// for.
    pub(super) fn wait(self, tries: u32, asked: Option<Duration>) -> Option<Duration> {
        let may_pass = matches!(self, Self::Busy | Self::Overloaded);
        let wait = asked.unwrap_or(Duration::from_secs(1 << tries.min(8)));
        (may_pass && tries < TRIES && wait <= LONGEST_WAIT).then_some(wait)
    }

    const fn context(self) -> &'static str {
        match self {
            Self::Key => "asking the model: the provider refused the key",
            Self::Credit => "asking the model: the account has no credit left",
            Self::Limit => "asking the model: the account reached its spending limit",
            Self::Busy => "asking the model: too many questions at once",
            Self::Overloaded => "asking the model: the provider is overloaded",
        }
    }

    pub(super) const fn error(self) -> Error {
        let (kind, text) = match self {
            Self::Key => (
                ErrorKind::NotConfigured,
                "The language model's provider doesn't accept Dobby's key. Ask an admin to run setup \
                 again.",
            ),
            Self::Credit => (
                ErrorKind::NotConfigured,
                "Dobby's account at the language model's provider has no credit left. Ask an admin to \
                 add some.",
            ),
            Self::Limit => (
                ErrorKind::NotConfigured,
                "Dobby may spend no more on its language model for now. An admin can raise the limit \
                 at the provider.",
            ),
            Self::Busy => (
                ErrorKind::RateLimited,
                "Dobby has asked its language model too much in a short time. Please ask again in a \
                 few minutes.",
            ),
            Self::Overloaded => (
                ErrorKind::Unavailable,
                "Dobby's language model has too much to do just now. Please ask again in a few \
                 minutes.",
            ),
        };
        Error::new(kind, self.context()).told(text)
    }

    /// Which of these it was, for `setup` and `doctor`.
    pub fn of(error: &Error) -> Option<Self> {
        Self::ALL.into_iter().find(|trouble| trouble.context() == error.context())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_what_may_pass_is_tried_again_and_never_after_a_long_wait() {
        let seconds = |number| Some(Duration::from_secs(number));
        assert_eq!(Trouble::Busy.wait(1, seconds(7)), seconds(7));
        assert_eq!(Trouble::Busy.wait(1, seconds(21)), None);
        assert_eq!(Trouble::Overloaded.wait(1, None), seconds(2));
        assert_eq!(Trouble::Overloaded.wait(2, None), seconds(4));
        assert_eq!(Trouble::Overloaded.wait(3, None), None);
        for trouble in [Trouble::Key, Trouble::Credit, Trouble::Limit] {
            assert_eq!(trouble.wait(1, seconds(0)), None);
            assert!(!trouble.error().kind().may_pass(), "a job would try for hours");
        }
        for trouble in Trouble::ALL {
            assert_eq!(Trouble::of(&trouble.error()), Some(trouble));
        }
    }
}
