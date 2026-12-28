//! When someone tells Dobby their own email address in chat. Code answers that and points to `/email`:
//! the model gets nothing of it, and nothing is kept.

use crate::{App, Caller};
use dobby_core::{
    output::Message,
    redaction::{PrivateKind, Redactor},
};

const COMMAND: &str = "email";
/// Doesn't repeat the address: others may read it here.
const ANSWER: &str = "Dobby doesn't take email addresses from chat, and hasn't kept yours. To see or \
    choose where your meeting invitations go, use `/email`: only you see the answer. If you asked \
    for something else too, please send that again without the address.";
const IN_CHANNEL: &str = " Others can read your message here, so you may want to delete it.";
/// What may stand before "my email".
const GREETINGS: [&str; 7] = ["hey", "hi", "hello", "dobby", "ok", "okay", "please"];

/// `None` for every other message, and for people who can't use the command.
pub fn answer(app: &App, caller: Caller, text: &str) -> Option<Message> {
    let command = app.registry.command(COMMAND)?;
    let is_theirs = caller.level >= command.access && is_given(&*app.services.redactor, text);
    let more = if caller.guild.is_some() { IN_CHANNEL } else { "" };
    is_theirs.then(|| Message::new(ANSWER).then(more))
}

/// Only what begins like "my email is …". Someone else's address, and one that is quoted or part of a
/// request, is an ordinary question.
fn is_given(redactor: &dyn Redactor, text: &str) -> bool {
    if text.starts_with('>') || text.contains('`') {
        return false;
    }
    let found = redactor.find(text);
    let Some(email) = found.iter().find(|found| found.kind == PrivateKind::Email) else {
        return false;
    };
    let before = text[..email.range.start].to_lowercase().replace('’', "'");
    let before = before.replace("mail's", "mail is");
    let words: Vec<&str> = before
        .split(|c: char| c.is_whitespace() || ",.!:=(<*_\"".contains(c))
        .filter(|word| !word.is_empty())
        .skip_while(|word| GREETINGS.contains(word))
        .collect();
    let words = match &words[..] {
        ["here's", rest @ ..] | ["here", "is", rest @ ..] => rest,
        all => all,
    };
    let ["my", rest @ ..] = words else { return false };
    let rest = match rest {
        ["new" | "calendar" | "personal" | "work" | "school", rest @ ..] => rest,
        all => all,
    };
    let ["email" | "e-mail" | "mail", rest @ ..] = rest else { return false };
    let rest = match rest {
        ["address", rest @ ..] => rest,
        all => all,
    };
    matches!(rest, [] | ["is"] | ["is", "now"])
}

#[cfg(test)]
mod tests;
