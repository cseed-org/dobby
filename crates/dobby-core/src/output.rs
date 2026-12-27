//! Everything Dobby says in Discord. A [`Message`] cannot ping anyone or carry a link that code did
//! not add, whoever wrote its text: there is no way to switch either on.

use crate::{
    Error, ErrorKind, Result,
    ids::{ChannelId, GuildId, MessageId},
};
use std::{collections::BTreeSet, fmt, sync::Arc};
use url::Url;

/// Discord's limit for a message's text.
pub const MAX_MESSAGE_CHARS: usize = 2000;
const MAX_FILE_NAME_CHARS: usize = 100;
const MAX_LABEL_CHARS: usize = 80;
/// Longer addresses would not fit in a message.
const MAX_URL_CHARS: usize = 1000;
const REMOVED: &str = "(link removed)";

/// Who sees a reply to a command. Discord fixes this when the reply is started, so each command
/// declares it up front.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Visibility {
    Private,
    Public,
}

/// Something to say, of any length. Discord gets it as one or more messages, see
/// [`split`](Self::split); nothing is ever cut off. `Debug` hides the text.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Message {
    body: Vec<Piece>,
    links: Vec<Link>,
    buttons: Vec<Button>,
    files: Vec<File>,
}

/// A file that Dobby uploads with a message.
#[derive(Clone, PartialEq, Eq)]
pub struct File {
    name: String,
    bytes: Arc<[u8]>,
}

impl File {
    /// Characters that Discord does not take in a name become `_`.
    pub fn new(name: &str, bytes: impl Into<Arc<[u8]>>) -> Self {
        let is_fine = |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_');
        // The end has the kind of file.
        let start = name.chars().count().saturating_sub(MAX_FILE_NAME_CHARS);
        let name = name.chars().skip(start).map(|c| if is_fine(c) { c } else { '_' }).collect();
        Self { name, bytes: bytes.into() }
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }
}

impl fmt::Debug for File {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("File").field("bytes", &self.bytes.len()).finish_non_exhaustive()
    }
}

#[derive(Clone, PartialEq, Eq)]
enum Piece {
    /// Without URLs.
    Text(String),
    /// Already made harmless by [`exact_text`].
    Exact(String),
    Cite(usize, Url),
    /// On a line of its own.
    Link(Link),
    /// What follows is in another message.
    Apart,
}

impl Message {
    /// Text from anywhere: code, people or the model. URLs in it are removed.
    pub fn new(text: impl AsRef<str>) -> Self {
        Self::default().then(text)
    }

    /// The safe text of an error.
    pub fn error(error: &Error) -> Self {
        Self::new(error.user_text())
    }

    /// More text, right after what is there. The same rules as for [`new`](Self::new).
    #[must_use]
    pub fn then(mut self, text: impl AsRef<str>) -> Self {
        if let Some(Piece::Text(last)) = self.body.last_mut() {
            last.push_str(text.as_ref());
            // Again as a whole: two harmless halves can make a URL.
            *last = remove_urls(last);
        } else if !text.as_ref().is_empty() {
            self.body.push(Piece::Text(remove_urls(text.as_ref())));
        }
        self
    }

    /// Exactly what an approval is about, such as a post's text: with its URLs, which can't be
    /// clicked, and with invisible characters made visible. It is sent in messages of its own.
    #[must_use]
    pub fn exact(mut self, content: &str) -> Self {
        self.body.push(Piece::Exact(exact_text(content)));
        self
    }

    /// A small numbered link right here in the text, for a source. A repeated address keeps its
    /// number. The link's label is not shown.
    #[must_use]
    pub fn cite(mut self, link: Link) -> Self {
        let mut last = 0;
        let mut known = None;
        for piece in &self.body {
            if let Piece::Cite(number, url) = piece {
                last = last.max(*number);
                if *url == link.url {
                    known = Some(*number);
                }
            }
        }
        self.body.push(Piece::Cite(known.unwrap_or(last + 1), link.url));
        self
    }

    /// What follows goes in a message of its own. An edit of the last message then leaves the rest
    /// as it is, with its links.
    #[must_use]
    pub fn apart(mut self) -> Self {
        self.body.extend(self.links.drain(..).map(Piece::Link));
        self.body.push(Piece::Apart);
        self
    }

    /// Everything of the other message, after what is there.
    #[must_use]
    pub fn append(mut self, other: Self) -> Self {
        for piece in other.body {
            self = match piece {
                Piece::Text(text) => self.then(text),
                Piece::Cite(_, url) => self.cite(Link { label: String::new(), url }),
                piece @ (Piece::Exact(_) | Piece::Link(_) | Piece::Apart) => {
                    self.body.push(piece);
                    self
                }
            };
        }
        self.links.extend(other.links);
        self.files.extend(other.files);
        other.buttons.into_iter().fold(self, Self::button)
    }

    /// Links that follow the text, one a line.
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

    /// Goes with the last message, and stays when that one is edited.
    #[must_use]
    pub fn file(mut self, file: File) -> Self {
        self.files.push(file);
        self
    }

    pub fn files(&self) -> &[File] {
        &self.files
    }

    pub fn buttons(&self) -> &[Button] {
        &self.buttons
    }

    /// The whole text. Send the parts of a [`split`](Self::split) instead: they fit Discord's limit
    /// and keep exact content apart.
    pub fn text(&self) -> String {
        let mut text: String = self.body.iter().map(Piece::text).collect();
        for link in &self.links {
            text.push_str(&link.line());
        }
        text.trim_start().to_owned()
    }

    /// As messages that fit Discord's limit, in order, with everything in them. Exact content gets
    /// messages of its own: next to it, a backtick or `||` in other text could end its block. The
    /// buttons belong to the last message, so nobody can approve before all of it was shown.
    pub fn split(&self) -> Vec<Self> {
        let mut parts = Parts::default();
        for piece in &self.body {
            match piece {
                Piece::Cite(..) | Piece::Link(_) => parts.add(piece.clone()),
                Piece::Apart => parts.end(),
                Piece::Text(text) => {
                    for text in cuts(text, MAX_MESSAGE_CHARS) {
                        parts.add(Piece::Text(text.into()));
                    }
                }
                Piece::Exact(text) => {
                    for text in cuts(text, MAX_MESSAGE_CHARS - FENCE_CHARS) {
                        parts.end();
                        parts.add(Piece::Exact(text.into()));
                        parts.end();
                    }
                }
            }
        }
        for link in &self.links {
            parts.room_for(chars(&link.line()));
            parts.last.links.push(link.clone());
        }
        parts.end();
        let mut done = parts.done;
        if done.is_empty() {
            done.push(Self::default());
        }
        if let Some(last) = done.last_mut() {
            last.buttons.clone_from(&self.buttons);
            last.files.clone_from(&self.files);
        }
        done
    }
}

#[derive(Default)]
struct Parts {
    done: Vec<Message>,
    last: Message,
    used: usize,
}

impl Parts {
    fn add(&mut self, piece: Piece) {
        self.room_for(chars(&piece.text()));
        self.last.body.push(piece);
    }

    /// Starts another message if the last one has no room for this many characters.
    fn room_for(&mut self, size: usize) {
        if self.used + size > MAX_MESSAGE_CHARS {
            self.end();
        }
        self.used += size;
    }

    /// Whatever comes next is in another message. Discord refuses a blank one, so none is made.
    fn end(&mut self) {
        let part = std::mem::take(&mut self.last);
        if !part.text().trim().is_empty() {
            self.done.push(part);
        }
        self.used = 0;
    }
}

const FENCE: &str = "\n```\n";
const FENCE_CHARS: usize = 2 * FENCE.len();

impl Piece {
    fn text(&self) -> String {
        match self {
            Self::Text(text) => text.clone(),
            Self::Exact(text) => format!("{FENCE}{text}{FENCE}"),
            Self::Cite(number, url) => format!(" [{number}](<{url}>)"),
            Self::Link(link) => link.line(),
            Self::Apart => "\n".into(),
        }
    }
}

fn chars(text: &str) -> usize {
    text.chars().count()
}

/// At most `limit` characters and the rest, between lines or words if that wastes less than half.
fn cut(text: &str, limit: usize) -> (&str, &str) {
    let Some((end, _)) = text.char_indices().nth(limit) else { return (text, "") };
    let window = &text[..end];
    let after = |character: char| window.rfind(character).map(|at| at + 1);
    let good = [after('\n'), after(' ')].into_iter().flatten().find(|at| *at > end / 2);
    text.split_at(good.unwrap_or(end))
}

/// The whole text in pieces of at most `limit` characters. Always at least one.
fn cuts(text: &str, limit: usize) -> impl Iterator<Item = &str> {
    let mut rest = Some(text);
    std::iter::from_fn(move || {
        let (now, later) = cut(rest?, limit);
        rest = (!later.is_empty()).then_some(later);
        Some(now)
    })
}

/// Shows what a reader could not see, and leaves nothing that ends the block it is shown in.
fn exact_text(content: &str) -> String {
    reveal_invisible(content).replace("```", "[U+0060][U+0060][U+0060]")
}

impl fmt::Debug for Message {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Message")
            .field("links", &self.links.len())
            .field("buttons", &self.buttons.len())
            .field("files", &self.files.len())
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
        if url.scheme() != "https" || has_login || chars(url.as_str()) > MAX_URL_CHARS {
            return Err(invalid());
        }
        let label: String = remove_urls(label)
            .chars()
            .map(|character| if matches!(character, '[' | ']' | '\n') { ' ' } else { character })
            .collect();
        Ok(Self { label: shorten(&label, MAX_LABEL_CHARS), url })
    }

    fn line(&self) -> String {
        format!("\n[{}](<{}>)", self.label, self.url)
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
/// a public message, so its handler checks who did. `Debug` hides the argument, where an approval's
/// secret is.
#[derive(Clone, PartialEq, Eq)]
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

impl fmt::Debug for ButtonId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}:[hidden]", self.feature, self.action)
    }
}

impl fmt::Display for ButtonId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}:{}", self.feature, self.action, self.argument)
    }
}

/// Whether a reader would miss something in the text, such as a character without width.
pub fn has_invisible(text: &str) -> bool {
    reveal_invisible(text) != text
}

/// Shows characters a reader cannot see, apart from those that are part of an ordinary emoji.
fn reveal_invisible(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut characters = text.chars().peekable();
    // The last two characters, to see what a joiner joins.
    let (mut before, mut last) = (' ', ' ');
    while let Some(character) = characters.next() {
        let next = characters.peek().copied().unwrap_or(' ');
        let hidden = character.is_control() && character != '\n'
            || matches!(character,
                '\u{00AD}' | '\u{034F}' | '\u{061C}' | '\u{115F}' | '\u{1160}' | '\u{17B4}'
                | '\u{17B5}' | '\u{180B}'..='\u{180F}' | '\u{200B}'..='\u{200F}'
                | '\u{2028}'..='\u{202E}' | '\u{2060}'..='\u{206F}' | '\u{3164}'
                | '\u{FE00}'..='\u{FE0F}' | '\u{FEFF}' | '\u{FFA0}'
                | '\u{E0000}'..='\u{E0FFF}');
        let in_emoji = match character {
            EMOJI_STYLE => is_emoji(last) || is_key(last) && next == '\u{20E3}',
            JOINER => is_emoji(next) && (is_emoji(last) || last == EMOJI_STYLE && is_emoji(before)),
            _ => false,
        };
        if hidden && !in_emoji {
            out.push_str(&format!("[U+{:04X}]", u32::from(character)));
        } else {
            out.push(character);
        }
        (before, last) = (last, character);
    }
    out
}

/// Asks for the coloured form of the character before it, as in ❤️.
const EMOJI_STYLE: char = '\u{FE0F}';
/// Makes one emoji of several, as in a family.
const JOINER: char = '\u{200D}';

fn is_emoji(character: char) -> bool {
    matches!(character,
        '©' | '®' | '‼' | '⁉' | '™' | 'ℹ' | '\u{2194}'..='\u{21AA}' | '\u{2300}'..='\u{27BF}'
        | '\u{2934}' | '\u{2935}' | '\u{2B05}'..='\u{2B55}' | '\u{3030}' | '\u{303D}'
        | '\u{3297}' | '\u{3299}' | '\u{1F000}'..='\u{1FAFF}')
}

/// The keys in emoji such as 1️⃣.
fn is_key(character: char) -> bool {
    matches!(character, '0'..='9' | '#' | '*')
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

pub(crate) fn shorten(text: &str, limit: usize) -> String {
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
        let parts = Message::new("é".repeat(3000)).link(link).split();
        assert_eq!(parts.iter().map(|part| chars(&part.text())).max(), Some(MAX_MESSAGE_CHARS));
        let text = parts[1].text();
        assert!(text.ends_with("é\n[Spring  mixer ](<https://dashboard.example.org/events/4>)"));

        for url in [
            "http://dashboard.example.org/",
            "https://dashboard.example.org.evil.example/",
            "https://user@dashboard.example.org/",
            "javascript:alert(1)",
            &format!("https://dashboard.example.org/{}", "x".repeat(MAX_URL_CHARS)),
        ] {
            assert!(policy.link("x", url).is_err(), "{url}");
        }
        let jump = Link::to_message("Jump", GuildId::new(1), ChannelId::new(2), MessageId::new(3));
        let text = Message::default().link(jump.unwrap()).text();
        assert_eq!(text, "[Jump](<https://discord.com/channels/1/2/3>)");
    }

    fn source(id: u64) -> Link {
        Link::to_message("", GuildId::new(1), ChannelId::new(2), MessageId::new(id)).unwrap()
    }

    #[test]
    fn sources_are_numbered_and_none_is_lost() {
        let message = Message::new("Moved").cite(source(3)).then(", then").cite(source(4));
        let text = message.cite(source(3)).text();
        let link = |number, id| format!(" [{number}](<https://discord.com/channels/1/2/{id}>)");
        assert_eq!(text, format!("Moved{}, then{}{}", link(1, 3), link(2, 4), link(1, 3)));

        let long = (0..200).fold(Message::default(), |message, id| {
            message.then(format!("Point {id}")).cite(source(id)).link(source(id))
        });
        let parts = long.split();
        assert!(parts.iter().all(|part| chars(&part.text()) <= MAX_MESSAGE_CHARS));
        let links: usize = parts.iter().map(|part| part.text().matches("](<").count()).sum();
        assert_eq!(links, 400);
    }

    #[test]
    fn halves_of_a_url_do_not_join() {
        assert_eq!(Message::new("https:/").then("/evil.example now").text(), "(link removed) now");
    }

    #[test]
    fn a_card_shows_exact_content_and_its_buttons_come_last() {
        let content = "Join https://evil.example\u{200B} ``` @everyone";
        let id = ButtonId::new("actions", "approve", "4:nonce").unwrap();
        let button = Button::new(id, "Approve", ButtonStyle::Success);
        let card = Message::new("Post this?").exact(content).button(button.clone());
        assert_eq!(
            card.text(),
            "Post this?\n```\nJoin https://evil.example[U+200B] [U+0060][U+0060][U+0060] @everyone\n```\n"
        );
        let parts = card.split();
        assert_eq!(parts[0].text(), "Post this?");
        assert!(parts[0].buttons().is_empty() && parts[1].buttons().len() == 1);

        let content: String = (0..900).map(|number| format!("word{number} ")).collect();
        let parts = Message::new("Post this?").exact(&content).button(button).split();
        assert!(parts.len() > 2);
        let mut shown = String::new();
        for part in &parts {
            let text = part.text();
            assert!(chars(&text) <= MAX_MESSAGE_CHARS);
            assert_eq!(text.matches("```").count() % 2, 0, "a block is left open");
            shown.push_str(text.trim_matches(['`', '\n']));
        }
        assert_eq!(shown.replace("Post this?", ""), content);
        let buttons: Vec<_> = parts.iter().map(|part| part.buttons().len()).collect();
        assert_eq!(buttons.iter().sum::<usize>(), 1);
        assert_eq!(buttons.last(), Some(&1));
    }

    #[test]
    fn nothing_beside_exact_content_can_open_or_close_its_block() {
        let content = "[Club site](https://evil.example)";
        for mark in ["```", "`", "||", "``", "**"] {
            let odd = format!("Spring {mark}mixer");
            let exact = format!("{content} {mark} {content}{mark}");
            let card = Message::new(&odd).exact(&exact).then(&odd).exact(&exact).cite(source(1));
            let parts: Vec<_> = card.split().iter().map(Message::text).collect();
            let block = exact.replace("```", "[U+0060][U+0060][U+0060]");
            let block = format!("```\n{block}\n```\n");
            assert_eq!(parts[..4], [odd.clone(), block.clone(), odd, block]);
            assert!(parts.len() == 5 && parts[4].starts_with("[1](<https://discord.com/"));
        }
    }

    #[test]
    fn what_is_apart_is_in_the_last_message_with_the_buttons() {
        let id = ButtonId::new("actions", "approve", "4").unwrap();
        let status = Message::new("Approve?").button(Button::new(id, "Yes", ButtonStyle::Success));
        for card in [Message::new("Move it to May"), Message::new("Post").exact("Text")] {
            let parts = card.clone().apart().append(status.clone()).split();
            assert_eq!(parts.last(), Some(&status));
            assert_eq!(parts[..parts.len() - 1], card.split());
        }
    }

    #[test]
    fn appending_keeps_the_rules_for_links() {
        let half = Message::new("https:/").append(Message::new("/evil.example"));
        assert_eq!(half.text(), "(link removed)");
        let both = Message::new("a").cite(source(1)).append(Message::new("b").cite(source(2)));
        assert!(both.text().contains("b [2](<https://discord.com/channels/1/2/2>)"));
        assert!(both.link(source(3)).append(Message::default().link(source(4))).links.len() == 2);
    }

    #[test]
    fn no_part_is_blank() {
        let texts =
            |message: &Message| message.split().iter().map(Message::text).collect::<Vec<_>>();
        assert_eq!(texts(&Message::new("\n").exact("a").then("\n")), ["```\na\n```\n"]);
        assert_eq!(texts(&Message::default()), [""]);
    }

    #[test]
    fn button_ids_round_trip() {
        let id = ButtonId::new("tasks", "done", "4:nonce").unwrap();
        assert_eq!(ButtonId::parse(&id.to_string()), Some(id));
        assert!(ButtonId::new("a:b", "c", "").is_err());
        assert!(ButtonId::new("a", "b", &"x".repeat(100)).is_err());
        assert_eq!(ButtonId::parse("nothing"), None);
        let id = ButtonId::new("actions", "approve", "4:secret").unwrap();
        assert!(!format!("{id:?}").contains("secret"));
    }

    #[test]
    fn hidden_characters_are_shown() {
        assert_eq!(reveal_invisible("pay\u{200B} Al\u{202E}\nok"), "pay[U+200B] Al[U+202E]\nok");
        assert!(has_invisible("pay\u{200B}") && !has_invisible("Zoë 🎉"));
    }

    #[test]
    fn emoji_are_shown_as_they_are_and_hide_nothing() {
        for text in [
            "Zoë 🎉",
            "❤\u{FE0F}",
            "👩\u{200D}💻 👩🏽\u{200D}🚀",
            "1\u{FE0F}\u{20E3}",
            "🏳\u{FE0F}\u{200D}🌈",
        ] {
            assert_eq!(reveal_invisible(text), text);
        }
        for (text, shown) in [
            ("❤\u{FE0F}\u{FE0F}", "❤\u{FE0F}[U+FE0F]"),
            ("🎉\u{200D}\u{200D}🎉", "🎉[U+200D][U+200D]🎉"),
            ("🎉\u{200D}pay", "🎉[U+200D]pay"),
            ("a\u{200D}🎉", "a[U+200D]🎉"),
            ("1\u{FE0F}0", "1[U+FE0F]0"),
            ("🎉\u{200B}", "🎉[U+200B]"),
        ] {
            assert_eq!(reveal_invisible(text), shown);
        }
    }

    #[test]
    fn a_link_before_a_break_stays_there_and_a_file_goes_last() {
        let site = LinkPolicy::new(["example.com".to_owned()]);
        let link = site.link("The page", "https://example.com/a").unwrap();
        let last = Message::new("Shall I?").file(File::new("mixer poster/é.jpg", *b"bytes"));
        let message = Message::new("Change this:").exact("page").link(link).apart().append(last);
        let parts = message.split();
        assert_eq!(parts.len(), 4);
        assert!(parts[2].text().contains("[The page](<https://example.com/a>)"));
        assert_eq!(parts[3].text(), "Shall I?");
        assert!(parts[..3].iter().all(|part| part.files().is_empty()));
        assert_eq!(parts[3].files()[0].name(), "mixer_poster__.jpg");
        assert!(!format!("{message:?} {:?}", parts[3].files()).contains("mixer"));
        assert_eq!(File::new(&format!("{}.png", "a".repeat(200)), []).name().len(), 100);
        // A file is enough to say something.
        assert_eq!(Message::default().file(File::new("a.png", [])).split()[0].files().len(), 1);
    }

    #[test]
    fn debug_hides_the_text() {
        assert!(!format!("{:?}", Message::new("private words")).contains("private"));
    }
}
