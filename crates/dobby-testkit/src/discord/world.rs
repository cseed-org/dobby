//! What is in the simulated server, and Discord's own rules about it.

use super::{gateway::Sessions, interactions::Interaction, json, rest::Rules};
use jiff::Timestamp;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

pub const VIEW: u64 = 1 << 10;
pub const SEND: u64 = 1 << 11;
pub const HISTORY: u64 = 1 << 16;
const ADMINISTRATOR: u64 = 1 << 3;
const MANAGE_THREADS: u64 = 1 << 34;
pub const MAKE_PUBLIC_THREADS: u64 = 1 << 35;
pub const MAKE_PRIVATE_THREADS: u64 = 1 << 36;
pub const SEND_IN_THREADS: u64 = 1 << 38;
/// View, send, embed, attach, read history, commands, and making and using threads.
const ORDINARY: u64 = VIEW
    | SEND
    | HISTORY
    | 1 << 14
    | 1 << 15
    | 1 << 31
    | MAKE_PUBLIC_THREADS
    | MAKE_PRIVATE_THREADS
    | SEND_IN_THREADS;

pub const GUILD: u64 = 1_100_000_000_000_000_009;
pub const DOBBY: u64 = 1_100_000_000_000_000_001;
/// Not the same as the bot's user, as with older applications.
pub const APPLICATION: u64 = 1_100_000_000_000_000_002;
const OWNER: u64 = 1_100_000_000_000_000_003;

pub const TEXT: u8 = 0;
pub const DM: u8 = 1;
pub const PUBLIC_THREAD: u8 = 11;
pub const PRIVATE_THREAD: u8 = 12;

/// The flag of a message that only one person sees.
pub const EPHEMERAL: u64 = 1 << 6;
/// The flag of "Dobby is thinking…".
pub const LOADING: u64 = 1 << 7;

/// Discord's answer when it says no.
#[derive(Clone, Debug)]
pub struct Refusal {
    pub status: u16,
    pub code: u32,
    pub message: &'static str,
}

pub const fn refuse(status: u16, code: u32, message: &'static str) -> Refusal {
    Refusal { status, code, message }
}

pub const UNKNOWN_CHANNEL: Refusal = refuse(404, 10003, "Unknown Channel");
pub const UNKNOWN_MESSAGE: Refusal = refuse(404, 10008, "Unknown Message");
pub const UNKNOWN_MEMBER: Refusal = refuse(404, 10007, "Unknown Member");
pub const MISSING_ACCESS: Refusal = refuse(403, 50001, "Missing Access");
pub const MISSING_PERMISSIONS: Refusal = refuse(403, 50013, "Missing Permissions");
const INVALID_BODY: Refusal = refuse(400, 50035, "Invalid Form Body");

pub struct Person {
    pub id: u64,
    pub name: String,
    pub bot: bool,
    pub in_server: bool,
    pub closed_dms: bool,
    pub roles: BTreeSet<u64>,
}

pub struct Role {
    pub id: u64,
    pub name: String,
    pub permissions: u64,
}

pub struct Overwrite {
    pub is_person: bool,
    pub allow: u64,
    pub deny: u64,
}

pub struct Channel {
    pub id: u64,
    pub kind: u8,
    pub name: String,
    pub parent: Option<u64>,
    /// By role or person.
    pub overwrites: BTreeMap<u64, Overwrite>,
    /// Of a thread, or the person of a DM.
    pub members: BTreeSet<u64>,
    pub archived: bool,
    /// Dobby started this thread.
    pub is_dobbys: bool,
    pub made: Timestamp,
}

impl Channel {
    pub fn is_thread(&self) -> bool {
        matches!(self.kind, PUBLIC_THREAD | PRIVATE_THREAD)
    }
}

#[derive(Clone)]
pub struct File {
    pub id: u64,
    pub name: String,
    pub content_type: String,
    pub bytes: Vec<u8>,
}

#[derive(Clone)]
pub struct Posted {
    pub id: u64,
    pub channel: u64,
    pub author: u64,
    pub content: String,
    pub components: Value,
    pub flags: u64,
    pub sent: Timestamp,
    pub edited: Option<Timestamp>,
    pub reply_to: Option<u64>,
    pub files: Vec<u64>,
    /// Whom it notified: `everyone`, `<@id>` or `<@&id>`.
    pub pings: Vec<String>,
    /// The only person who sees it.
    pub private_to: Option<u64>,
}

pub struct World {
    pub now: Timestamp,
    /// Where files can be downloaded.
    pub address: String,
    counter: u64,
    pub people: BTreeMap<u64, Person>,
    pub roles: BTreeMap<u64, Role>,
    pub channels: BTreeMap<u64, Channel>,
    pub messages: BTreeMap<u64, Posted>,
    pub files: BTreeMap<u64, File>,
    /// Slash commands: the server's, and those that also work in DMs.
    pub commands: Vec<Value>,
    pub global_commands: Vec<Value>,
    pub interactions: BTreeMap<u64, Interaction>,
    pub sessions: Sessions,
    pub rules: Rules,
}

impl World {
    pub fn new(address: String) -> Self {
        let person = |id, name: &str, bot| Person {
            id,
            name: name.into(),
            bot,
            in_server: true,
            closed_dms: false,
            roles: BTreeSet::new(),
        };
        let everyone = Role { id: GUILD, name: "@everyone".into(), permissions: ORDINARY };
        Self {
            now: "2026-12-26T12:00:00Z".parse().unwrap(),
            address,
            counter: 0,
            people: [(DOBBY, person(DOBBY, "Dobby", true)), (OWNER, person(OWNER, "Owner", false))]
                .into(),
            roles: [(GUILD, everyone)].into(),
            channels: BTreeMap::new(),
            messages: BTreeMap::new(),
            files: BTreeMap::new(),
            commands: Vec::new(),
            global_commands: Vec::new(),
            interactions: BTreeMap::new(),
            sessions: Sessions::default(),
            rules: Rules::default(),
        }
    }

    pub const fn owner() -> u64 {
        OWNER
    }

    /// A new ID that holds the time, as Discord's do. Later ones are greater.
    pub fn new_id(&mut self) -> u64 {
        const DISCORD_EPOCH: i64 = 1_420_070_400_000;
        self.counter += 1;
        let since = u64::try_from(self.now.as_millisecond() - DISCORD_EPOCH).unwrap();
        (since << 22) | self.counter
    }

    pub fn person(&self, id: u64) -> &Person {
        self.people.get(&id).unwrap_or_else(|| panic!("there is no person {id}"))
    }

    pub fn channel(&self, id: u64) -> &Channel {
        self.channels.get(&id).unwrap_or_else(|| panic!("there is no channel {id}"))
    }

    /// What the person may do there, by Discord's order of roles and overwrites. Zero if they can't
    /// see it.
    pub fn permissions(&self, person: u64, channel: u64) -> u64 {
        let (Some(member), Some(place)) = (self.people.get(&person), self.channels.get(&channel))
        else {
            return 0;
        };
        if place.kind == DM {
            let is_theirs = person == DOBBY || place.members.contains(&person);
            return if is_theirs { ORDINARY } else { 0 };
        }
        if !member.in_server {
            return 0;
        }
        if place.is_thread() {
            let above = place.parent.map_or(0, |parent| self.permissions(person, parent));
            let is_in = place.members.contains(&person) || above & MANAGE_THREADS != 0;
            return if place.kind == PUBLIC_THREAD || is_in { above } else { 0 };
        }
        let roles = || member.roles.iter().filter_map(|role| self.roles.get(role));
        let mut may =
            roles().fold(self.roles[&GUILD].permissions, |may, role| may | role.permissions);
        if person == OWNER || may & ADMINISTRATOR != 0 {
            return u64::MAX >> 14;
        }
        let mut apply = |allow: u64, deny: u64| may = (may & !deny) | allow;
        if let Some(everyone) = place.overwrites.get(&GUILD) {
            apply(everyone.allow, everyone.deny);
        }
        let of_roles = roles().filter_map(|role| place.overwrites.get(&role.id));
        let (allow, deny) = of_roles.fold((0, 0), |(a, d), next| (a | next.allow, d | next.deny));
        apply(allow, deny);
        if let Some(own) = place.overwrites.get(&person) {
            apply(own.allow, own.deny);
        }
        if may & VIEW == 0 { 0 } else { may }
    }

    pub fn can(&self, person: u64, channel: u64, what: u64) -> bool {
        self.permissions(person, channel) & what == what
    }

    pub fn can_send(&self, person: u64, channel: u64) -> bool {
        let in_thread = self.channels.get(&channel).is_some_and(Channel::is_thread);
        self.can(person, channel, VIEW | if in_thread { SEND_IN_THREADS } else { SEND })
    }

    /// The DM channel with this person, which exists from the first time someone asks for it.
    pub fn dm(&mut self, person: u64) -> u64 {
        let known = self
            .channels
            .values()
            .find(|channel| channel.kind == DM && channel.members.contains(&person));
        if let Some(channel) = known {
            return channel.id;
        }
        let id = self.new_id();
        let made = self.now;
        let channel = Channel {
            id,
            kind: DM,
            name: String::new(),
            parent: None,
            overwrites: BTreeMap::new(),
            members: [person].into(),
            archived: false,
            is_dobbys: false,
            made,
        };
        self.channels.insert(id, channel);
        id
    }

    /// Adds a message with a new ID, and tells whoever is connected.
    pub fn post(&mut self, mut message: Posted) -> u64 {
        message.id = self.new_id();
        message.sent = self.now;
        let id = message.id;
        if let Some(thread) = self.channels.get_mut(&message.channel) {
            // Writing in an archived thread opens it again.
            thread.archived = false;
        }
        self.messages.insert(id, message);
        self.tell_message("MESSAGE_CREATE", id);
        id
    }

    pub fn change_message(&mut self, id: u64, change: impl FnOnce(&mut Posted)) {
        let message = self.messages.get_mut(&id).unwrap_or_else(|| panic!("no message {id}"));
        change(message);
        self.tell_message("MESSAGE_UPDATE", id);
    }

    fn tell_message(&mut self, event: &str, id: u64) {
        let message = &self.messages[&id];
        if message.private_to.is_none() {
            let (channel, mut data) = (message.channel, json::message(self, message, true));
            if event == "MESSAGE_CREATE" {
                data["channel_type"] = self.channel(channel).kind.into();
            }
            self.tell_channel(event, channel, data);
        }
    }

    pub fn delete_messages(&mut self, channel: u64, ids: &[u64]) {
        for id in ids {
            self.messages.remove(id).unwrap_or_else(|| panic!("there is no message {id}"));
        }
        let guild = self.guild_of(channel);
        let (event, data) = match ids {
            [id] => {
                let data = json!({"id": id.to_string(), "channel_id": channel.to_string()});
                ("MESSAGE_DELETE", data)
            }
            _ => {
                let ids: Vec<_> = ids.iter().map(u64::to_string).collect();
                ("MESSAGE_DELETE_BULK", json!({"ids": ids, "channel_id": channel.to_string()}))
            }
        };
        self.tell_channel(event, channel, json::with(data, "guild_id", guild));
    }

    /// `None` for a DM.
    pub fn guild_of(&self, channel: u64) -> Option<String> {
        let in_server = self.channels.get(&channel).is_none_or(|channel| channel.kind != DM);
        in_server.then(|| GUILD.to_string())
    }

    pub fn tell_about_channel(&mut self, change: &str, id: u64) {
        let channel = self.channel(id);
        let kind = if channel.is_thread() { "THREAD" } else { "CHANNEL" };
        let data = json::channel(self, channel);
        self.tell_channel(&format!("{kind}_{change}"), id, data);
    }

    pub fn add_thread(
        &mut self,
        id: u64,
        parent: u64,
        kind: u8,
        name: &str,
        members: &[u64],
        is_dobbys: bool,
    ) {
        let thread = Channel {
            id,
            kind,
            name: name.into(),
            parent: Some(parent),
            overwrites: BTreeMap::new(),
            members: members.iter().copied().collect(),
            archived: false,
            is_dobbys,
            made: self.now,
        };
        self.channels.insert(id, thread);
        self.tell_about_channel("CREATE", id);
    }

    pub fn delete_channel(&mut self, id: u64) {
        self.tell_about_channel("DELETE", id);
        let below = self.channels.values().filter(|channel| channel.parent == Some(id));
        let gone: BTreeSet<u64> = below.map(|channel| channel.id).chain([id]).collect();
        self.channels.retain(|id, _| !gone.contains(id));
        self.messages.retain(|_, message| !gone.contains(&message.channel));
    }
}

/// Whom a message notifies. Without `allowed_mentions`, everyone it mentions.
pub fn pings(content: &str, allowed: Option<&Value>) -> Vec<String> {
    let parses = |kind: &str| match allowed {
        None => true,
        Some(allowed) => {
            allowed["parse"].as_array().is_some_and(|kinds| kinds.iter().any(|known| known == kind))
        }
    };
    let names = |kind: &str, id: &str| {
        let ids = allowed.and_then(|allowed| allowed[kind].as_array());
        ids.is_some_and(|ids| ids.iter().any(|known| known.as_str() == Some(id)))
    };
    let mut found = Vec::new();
    if (content.contains("@everyone") || content.contains("@here")) && parses("everyone") {
        found.push("everyone".to_owned());
    }
    for (start, _) in content.match_indices("<@") {
        let Some(end) = content[start..].find('>') else { continue };
        let mention = &content[start..=start + end];
        let id = mention.trim_matches(['<', '@', '&', '!', '>']);
        let kind = if mention.starts_with("<@&") { "roles" } else { "users" };
        let is_id = !id.is_empty() && id.bytes().all(|byte| byte.is_ascii_digit());
        if is_id && (parses(kind) || names(kind, id)) {
            found.push(mention.replace('!', ""));
        }
    }
    found
}

/// Discord's limits for a message's body. `files` counts as content: see [`files`](super::files).
pub fn check_body(body: &Value) -> Result<(), Refusal> {
    let content = body["content"].as_str().unwrap_or_default();
    let rows = body["components"].as_array().map_or(&[][..], Vec::as_slice);
    let has_embeds = body["embeds"].as_array().is_some_and(|embeds| !embeds.is_empty());
    let has_files = body["files"].as_array().is_some_and(|files| !files.is_empty());
    if content.trim().is_empty() && rows.is_empty() && !has_embeds && !has_files {
        return Err(refuse(400, 50006, "Cannot send an empty message"));
    }
    // Discord counts characters, not bytes.
    if content.chars().count() > 2000 {
        return Err(INVALID_BODY);
    }
    check_components(rows)
}

/// Everything that people can use has an ID, except buttons that only open a link or a purchase.
fn needs_id(part: &Value) -> bool {
    match part["type"].as_u64() {
        Some(2) => part["style"] != 5 && part["style"] != 6,
        Some(kind) => matches!(kind, 3..=8 | 19),
        None => false,
    }
}

pub fn check_components(rows: &[Value]) -> Result<(), Refusal> {
    let mut ids = BTreeSet::new();
    let too_long = |value: &Value, limit| {
        value.as_str().is_some_and(|text| text.is_empty() || text.chars().count() > limit)
    };
    for part in all_components(rows) {
        let is_button = part["type"] == 2;
        let wrong = (part["type"] == 1
            && part["components"].as_array().is_none_or(|row| row.is_empty() || row.len() > 5))
            || (needs_id(part) && !part["custom_id"].is_string())
            || too_long(&part["custom_id"], 100)
            || (is_button && too_long(&part["label"], 80))
            || part["custom_id"].as_str().is_some_and(|id| !ids.insert(id.to_owned()));
        if wrong {
            return Err(INVALID_BODY);
        }
    }
    if rows.len() > 5 && rows.iter().all(|row| row["type"] == 1) {
        return Err(INVALID_BODY);
    }
    Ok(())
}

/// These components and everything inside them, in the order people see them.
pub fn all_components(components: &[Value]) -> Vec<&Value> {
    let mut found = Vec::new();
    for component in components {
        found.push(component);
        if let Some(inner) = component["components"].as_array() {
            found.extend(all_components(inner));
        }
        for one in ["accessory", "component"] {
            if component[one].is_object() {
                found.extend(all_components(std::slice::from_ref(&component[one])));
            }
        }
    }
    found
}
