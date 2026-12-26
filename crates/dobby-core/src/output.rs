//! Everything Dobby says in Discord. A [`Message`] cannot ping anyone or carry a link that code did
//! not add, whoever wrote its text: there is no way to switch either on.

use crate::{
    Error, ErrorKind, Result,
    ids::{ChannelId, GuildId, MessageId},
};
use std::{collections::BTreeSet, fmt};
use url::Url;

/// Discord's limit for a message's text.
pub const MAX_MESSAGE_CHARS: usize = 2000;
const MAX_LABEL_CHARS: usize = 80;
const REMOVED: &str = "(link removed)";

/// Who sees a reply to a command. Discord fixes this when the reply is started, so each command
/// declares it up front.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Visibility {
    Private,
    Public,
}

/// One message to send, or to put in place of an earlier one. `Debug` hides the text.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Message {
    body: String,
    links: Vec<Link>,
    buttons: Vec<Button>,
}

impl Message {
    /// Text from anywhere: code, people or the model. URLs in it are removed.
    pub fn new(text: impl AsRef<str>) -> Self {
        Self { body: remove_urls(text.as_ref()), ..Self::default() }
    }

    /// The safe text of an error.
    pub fn error(error: &Error) -> Self {
        Self::new(error.user_text())
    }

    /// Links follow the text, one a line.
    #[must_use]
    pub fn link(mut self, link: Link) -> Self {
        self.links.push(link);
        self
    }

    /// At most 25, Discord's limit; more are dropped.
    #[must_use]
    pub fn button(mut self, button: Button) -> Self {
        if self.buttons.len() < 25 {
            self.buttons.push(button);
        }
        self
    }

    pub fn buttons(&self) -> &[Button] {
        &self.buttons
    }

    /// The final text, within Discord's limit. Long text is cut before links are.
    pub fn text(&self) -> String {
        let mut links = String::new();
        for link in &self.links {
            let line = format!("\n[{}](<{}>)", link.label, link.url);
            if links.chars().count() + line.chars().count() <= MAX_MESSAGE_CHARS / 2 {
                links.push_str(&line);
            }
        }
        let room = MAX_MESSAGE_CHARS - links.chars().count();
        format!("{}{links}", shorten(&self.body, room)).trim_start().to_owned()
    }
}

impl fmt::Debug for Message {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Message")
            .field("links", &self.links.len())
            .field("buttons", &self.buttons.len())
            .finish_non_exhaustive()
    }
}

/// A link made by code: to a Discord message, or to a site in the [`LinkPolicy`].
#[derive(Clone, PartialEq, Eq)]
pub struct Link {
    label: String,
    url: Url,
}

impl Link {
    /// "Jump to message".
    pub fn to_message(
        label: &str,
        guild: GuildId,
        channel: ChannelId,
        message: MessageId,
    ) -> Result<Self> {
        let url = format!("https://discord.com/channels/{guild}/{channel}/{message}");
        Self::build(label, &url)
    }

    fn build(label: &str, url: &str) -> Result<Self> {
        let invalid = || Error::new(ErrorKind::InvalidInput, "building a link");
        let url = Url::parse(url).map_err(|error| invalid().caused_by(error))?;
        let has_login = !url.username().is_empty() || url.password().is_some();
        if url.scheme() != "https" || has_login {
            return Err(invalid());
        }
        let label: String = remove_urls(label)
            .chars()
            .map(|character| if matches!(character, '[' | ']' | '\n') { ' ' } else { character })
            .collect();
        Ok(Self { label: shorten(&label, MAX_LABEL_CHARS), url })
    }
}

/// The sites Dobby links to. A URL from a service, such as a new post's address, becomes a link
/// only through this.
#[derive(Clone, Debug, Default)]
pub struct LinkPolicy {
    hosts: BTreeSet<String>,
}

impl LinkPolicy {
    pub fn new(hosts: impl IntoIterator<Item = String>) -> Self {
        Self { hosts: hosts.into_iter().map(|host| host.to_ascii_lowercase()).collect() }
    }

    pub fn link(&self, label: &str, url: &str) -> Result<Link> {
        let link = Link::build(label, url)?;
        if link.url.host_str().is_some_and(|host| self.hosts.contains(host)) {
            Ok(link)
        } else {
            Err(Error::new(ErrorKind::NotAllowed, "linking to an unknown site"))
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ButtonStyle {
    Primary,
    Secondary,
    Success,
    Danger,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Button {
    pub id: ButtonId,
    pub label: String,
    pub style: ButtonStyle,
}

impl Button {
    pub fn new(id: ButtonId, label: &str, style: ButtonStyle) -> Self {
        Self { id, label: shorten(label, MAX_LABEL_CHARS), style }
    }
}

/// `feature:action:argument`. The router sends a press to the feature. Anyone can press a button on
/// a public message, so its handler checks who did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ButtonId {
    pub feature: String,
    pub action: String,
    pub argument: String,
}

impl ButtonId {
    /// Fails when the parts hold a `:` where they may not, or pass Discord's 100 characters.
    pub fn new(feature: &str, action: &str, argument: &str) -> Result<Self> {
        Self::parse(&format!("{feature}:{action}:{argument}"))
            .filter(|id| id.feature == feature && id.action == action)
            .ok_or(Error::internal("naming a button"))
    }

    pub fn parse(text: &str) -> Option<Self> {
        if text.chars().count() > 100 {
            return None;
        }
        let mut parts = text.splitn(3, ':');
        let (feature, action, argument) = (parts.next()?, parts.next()?, parts.next()?);
        (!feature.is_empty() && !action.is_empty()).then(|| Self {
            feature: feature.to_owned(),
            action: action.to_owned(),
            argument: argument.to_owned(),
        })
    }
}

impl fmt::Display for ButtonId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}:{}", self.feature, self.action, self.argument)
    }
}

/// Shows characters a reader cannot see, for cards that ask for an approval.
pub fn reveal_invisible(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for character in text.chars() {
        let hidden = character.is_control() && character != '\n'
            || matches!(character,
                '\u{00AD}' | '\u{034F}' | '\u{061C}' | '\u{115F}' | '\u{1160}' | '\u{17B4}'
                | '\u{17B5}' | '\u{180B}'..='\u{180F}' | '\u{200B}'..='\u{200F}'
                | '\u{2028}'..='\u{202E}' | '\u{2060}'..='\u{206F}' | '\u{3164}'
                | '\u{FE00}'..='\u{FE0F}' | '\u{FEFF}' | '\u{FFA0}'
                | '\u{E0000}'..='\u{E0FFF}');
        if hidden {
            out.push_str(&format!("[U+{:04X}]", u32::from(character)));
        } else {
            out.push(character);
        }
    }
    out
}

/// Replaces everything of the form `scheme://…`, and `www.` and invite addresses without one.
fn remove_urls(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = next_url(rest) {
        out.push_str(&rest[..at]);
        out.push_str(REMOVED);
        let url = &rest[at..];
        let end = url
            .find(|c: char| c.is_whitespace() || matches!(c, '<' | '>' | ')' | ']' | '"' | '|'))
            .unwrap_or(url.len());
        rest = &url[end..];
    }
    out.push_str(rest);
    out
}

fn next_url(text: &str) -> Option<usize> {
    let scheme = text.find("://").map(|at| {
        let is_scheme = |c: char| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.');
        text[..at].trim_end_matches(is_scheme).len()
    });
    let lower = text.to_ascii_lowercase();
    let bare = ["www.", "discord.gg/", "discord.com/", "discordapp.com/"]
        .into_iter()
        .filter_map(|start| lower.find(start))
        .min();
    [scheme, bare].into_iter().flatten().min()
}

fn shorten(text: &str, limit: usize) -> String {
    if text.chars().count() <= limit {
        return text.to_owned();
    }
    let mut short: String = text.chars().take(limit.saturating_sub(1)).collect();
    short.push('…');
    short
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urls_in_text_are_removed_however_they_are_written() {
        for (text, clean) in [
            ("see https://evil.example/a?b=c now", "see (link removed) now"),
            ("[Dashboard](HTTPS://evil.example)", "[Dashboard]((link removed))"),
            ("<http://a.example> é", "<(link removed)> é"),
            ("www.evil.example", "(link removed)"),
            ("join Discord.gg/abc", "join (link removed)"),
            ("hthttps://a.example/ ttps://b.example", "(link removed) (link removed)"),
            ("://", "(link removed)"),
            ("ratio 3:1, a/b, 9:30", "ratio 3:1, a/b, 9:30"),
        ] {
            assert_eq!(Message::new(text).text(), clean);
        }
    }

    proptest::proptest! {
        #[test]
        fn no_text_makes_a_url(text in "([a-z:/.\\[\\]()<> é\n]|https?://|www\\.|discord\\.gg/){0,40}") {
            let shown = Message::new(text).text();
            for part in ["://", "www.", "discord.gg/"] {
                proptest::prop_assert!(!shown.contains(part), "{}", shown);
            }
        }
    }

    #[test]
    fn links_come_from_code_and_survive_long_text() {
        let policy = LinkPolicy::new(["Dashboard.example.org".to_owned()]);
        let link = policy.link("Spring [mixer]", "https://dashboard.example.org/events/4").unwrap();
        let message = Message::new("é".repeat(3000)).link(link);
        let text = message.text();
        assert_eq!(text.chars().count(), MAX_MESSAGE_CHARS);
        assert!(text.ends_with("…\n[Spring  mixer ](<https://dashboard.example.org/events/4>)"));

        for url in [
            "http://dashboard.example.org/",
            "https://dashboard.example.org.evil.example/",
            "https://user@dashboard.example.org/",
            "javascript:alert(1)",
        ] {
            assert!(policy.link("x", url).is_err(), "{url}");
        }
        let jump = Link::to_message("Jump", GuildId::new(1), ChannelId::new(2), MessageId::new(3));
        let text = Message::default().link(jump.unwrap()).text();
        assert_eq!(text, "[Jump](<https://discord.com/channels/1/2/3>)");
    }

    #[test]
    fn button_ids_round_trip() {
        let id = ButtonId::new("tasks", "done", "4:nonce").unwrap();
        assert_eq!(ButtonId::parse(&id.to_string()), Some(id));
        assert!(ButtonId::new("a:b", "c", "").is_err());
        assert!(ButtonId::new("a", "b", &"x".repeat(100)).is_err());
        assert_eq!(ButtonId::parse("nothing"), None);
    }

    #[test]
    fn hidden_characters_are_shown() {
        assert_eq!(reveal_invisible("pay\u{200B} Al\u{202E}\nok"), "pay[U+200B] Al[U+202E]\nok");
        assert_eq!(reveal_invisible("Zoë 🎉"), "Zoë 🎉");
    }

    #[test]
    fn debug_hides_the_text() {
        assert!(!format!("{:?}", Message::new("private words")).contains("private"));
    }
}
