//! A simulated Discord for the real program: the gateway and the REST API on this machine, with
//! Discord's permissions, limits and refusals, and what people do in it.
//!
//! It runs in a thread of its own. What people do returns at once; `wait_for…` and `answer` block
//! until Dobby did its part, so an async test that uses them needs the multi-thread runtime. Give
//! [`set_time`](SimulatedDiscord::set_time) the same time as the program.
//!
//! What it leaves out: sharding, voice, compression, and rate limits other than those a test asks
//! for. `unexpected` lists what a client did that Discord would refuse or this one does not know.

mod files;
mod gateway;
mod interactions;
mod json;
mod rest;
mod world;

use rest::Expected;
pub use rest::{Failure, Request};

use crate::server::{Server, wait_for};
use axum::{
    Router,
    extract::{DefaultBodyLimit, State, ws::WebSocketUpgrade},
    http::StatusCode,
};
use dobby_core::{
    ids::{ChannelId, GuildId, MessageId, RoleId, UserId},
    ports::discord::MessageRef,
};
use gateway::Kick;
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, Mutex, PoisonError},
};
use tokio::sync::watch;
use world::{
    Channel, DOBBY, EPHEMERAL, File, GUILD, HISTORY, LOADING, Overwrite, Person, Posted, VIEW,
    World,
};

struct Shared {
    world: Mutex<World>,
    /// Tells the connections to look again.
    changed: watch::Sender<u64>,
}

impl Shared {
    fn look<R>(&self, look: impl FnOnce(&World) -> R) -> R {
        look(&self.world.lock().unwrap_or_else(PoisonError::into_inner))
    }

    fn change<R>(&self, change: impl FnOnce(&mut World) -> R) -> R {
        let result = change(&mut self.world.lock().unwrap_or_else(PoisonError::into_inner));
        self.changed.send_modify(|count| *count += 1);
        result
    }
}

pub struct SimulatedDiscord {
    shared: Arc<Shared>,
    _server: Server,
}

/// A command, press or form that someone sent, to ask for its answer.
#[derive(Clone, Copy, Debug)]
pub struct Asked(u64);

/// A message as people see it.
#[derive(Clone, Debug)]
pub struct Seen {
    pub at: MessageRef,
    pub author: UserId,
    pub text: String,
    /// Labels of the buttons that can be pressed.
    pub buttons: Vec<String>,
    /// Whom it notified: `everyone`, `<@id>` or `<@&id>`.
    pub pings: Vec<String>,
    /// The only person who sees it.
    pub private_to: Option<UserId>,
    pub is_edited: bool,
    pub reply_to: Option<MessageId>,
}

/// What to send as someone. Start with [`Post::new`].
#[derive(Clone, Debug, Default)]
pub struct Post {
    text: String,
    reply_to: Option<MessageId>,
    files: Vec<String>,
}

impl Post {
    pub fn new(text: &str) -> Self {
        Self { text: text.into(), ..Self::default() }
    }

    #[must_use]
    pub fn reply_to(self, message: MessageId) -> Self {
        Self { reply_to: Some(message), ..self }
    }

    /// Adds a file from [`SimulatedDiscord::upload`].
    #[must_use]
    pub fn file(mut self, id: String) -> Self {
        self.files.push(id);
        self
    }
}

impl SimulatedDiscord {
    pub const TOKEN: &'static str = "synthetic-discord-token";
    pub const GUILD: GuildId = GuildId::new(GUILD);
    pub const DOBBY: UserId = UserId::new(DOBBY);

    /// A server with its owner and Dobby, and no channels.
    pub fn start() -> Self {
        let mut started = None;
        let server = Server::start(|address| {
            let shared =
                Shared { world: Mutex::new(World::new(address)), changed: watch::Sender::new(0) };
            let shared = started.insert(Arc::new(shared));
            Router::new()
                .route("/", axum::routing::get(connect))
                .fallback(rest::answer)
                // `files` has Discord's own limit.
                .layer(DefaultBodyLimit::disable())
                .with_state(Arc::clone(shared))
        });
        Self { shared: started.unwrap(), _server: server }
    }

    /// For [`DobbyProcess::new`](crate::DobbyProcess::new). The token goes in `DISCORD_TOKEN_FILE`.
    pub fn settings(&self) -> String {
        let address = self.address();
        let gateway = address.replacen("http", "ws", 1);
        format!(
            "[discord]\nguild_id = '{GUILD}'\napi_url = '{address}'\ngateway_url = '{gateway}'\n"
        )
    }

    /// Of the REST API, without `/api/v10`. The gateway has the same address with `ws`.
    pub fn address(&self) -> String {
        self.look(|world| world.address.clone())
    }

    fn look<R>(&self, look: impl FnOnce(&World) -> R) -> R {
        self.shared.look(look)
    }

    fn change<R>(&self, change: impl FnOnce(&mut World) -> R) -> R {
        self.shared.change(change)
    }

    /// The time of what happens from now on. It must not go back.
    pub fn set_time(&self, time: &str) {
        let time = time.parse().unwrap();
        self.change(|world| {
            assert!(time >= world.now, "Discord's time does not go back");
            world.now = time;
        });
    }
}

/// The server and its people.
impl SimulatedDiscord {
    pub fn role(&self, name: &str) -> RoleId {
        RoleId::new(self.change(|world| {
            let id = world.new_id();
            world.roles.insert(id, world::Role { id, name: name.into(), permissions: 0 });
            id
        }))
    }

    pub fn person(&self, name: &str, roles: &[RoleId]) -> UserId {
        UserId::new(self.change(|world| {
            let id = world.new_id();
            let person = Person {
                id,
                name: name.into(),
                bot: false,
                in_server: true,
                closed_dms: false,
                roles: roles.iter().map(|role| role.get()).collect(),
            };
            world.people.insert(id, person);
            world.tell_about_member("GUILD_MEMBER_ADD", id);
            id
        }))
    }

    pub fn owner(&self) -> UserId {
        UserId::new(World::owner())
    }

    pub fn set_roles(&self, person: UserId, roles: &[RoleId]) {
        self.change(|world| {
            let known = world.people.get_mut(&person.get()).unwrap();
            known.roles = roles.iter().map(|role| role.get()).collect();
            world.tell_about_member("GUILD_MEMBER_UPDATE", person.get());
        });
    }

    pub fn leave(&self, person: UserId) {
        self.change(|world| {
            let known = world.people.get_mut(&person.get()).unwrap();
            known.in_server = false;
            known.roles.clear();
            world.tell_about_member("GUILD_MEMBER_REMOVE", person.get());
        });
    }

    /// From now on, Dobby's DMs to this person are refused.
    pub fn close_dms(&self, person: UserId) {
        self.change(|world| world.people.get_mut(&person.get()).unwrap().closed_dms = true);
    }

    /// A channel that everyone can see.
    pub fn channel(&self, name: &str) -> ChannelId {
        self.add_channel(name, BTreeMap::new())
    }

    /// A channel that only these roles, Dobby and the owner can see.
    pub fn private_channel(&self, name: &str, roles: &[RoleId]) -> ChannelId {
        let allow = |is_person| Overwrite { is_person, allow: VIEW, deny: 0 };
        let hidden = Overwrite { is_person: false, allow: 0, deny: VIEW };
        let mut overwrites = BTreeMap::from([(GUILD, hidden), (DOBBY, allow(true))]);
        overwrites.extend(roles.iter().map(|role| (role.get(), allow(false))));
        self.add_channel(name, overwrites)
    }

    fn add_channel(&self, name: &str, overwrites: BTreeMap<u64, Overwrite>) -> ChannelId {
        ChannelId::new(self.change(|world| {
            let id = world.new_id();
            let channel = Channel {
                id,
                kind: world::TEXT,
                name: name.into(),
                parent: None,
                overwrites,
                members: BTreeSet::new(),
                archived: false,
                is_dobbys: false,
                made: world.now,
            };
            world.channels.insert(id, channel);
            world.tell_about_channel("CREATE", id);
            id
        }))
    }

    /// Lets one person see a channel, or hides it from them.
    pub fn set_visible(&self, channel: ChannelId, person: UserId, is_visible: bool) {
        self.set_permission(channel, person, VIEW, is_visible);
    }

    /// Lets one person read a channel's earlier messages, or not.
    pub fn set_history(&self, channel: ChannelId, person: UserId, can_read: bool) {
        self.set_permission(channel, person, HISTORY, can_read);
    }

    /// Lets one person write in a channel, or not.
    pub fn set_writable(&self, channel: ChannelId, person: UserId, can_write: bool) {
        self.set_permission(channel, person, world::SEND, can_write);
    }

    /// Lets one person start threads in a channel, or not.
    pub fn set_threads(&self, channel: ChannelId, person: UserId, can_start: bool) {
        let both = world::MAKE_PUBLIC_THREADS | world::MAKE_PRIVATE_THREADS;
        self.set_permission(channel, person, both, can_start);
    }

    fn set_permission(&self, channel: ChannelId, person: UserId, what: u64, is_allowed: bool) {
        self.change(|world| {
            let known = world.channels.get_mut(&channel.get()).unwrap();
            let none = Overwrite { is_person: true, allow: 0, deny: 0 };
            let own = known.overwrites.entry(person.get()).or_insert(none);
            (own.allow, own.deny) = if is_allowed {
                (own.allow | what, own.deny & !what)
            } else {
                (own.allow & !what, own.deny | what)
            };
            world.tell_about_channel("UPDATE", channel.get());
        });
    }

    pub fn thread(&self, channel: ChannelId, name: &str) -> ChannelId {
        self.add_thread(channel, world::PUBLIC_THREAD, name, &[])
    }

    /// Only its members can see it. Dobby can't, unless it is one of them.
    pub fn private_thread(&self, channel: ChannelId, name: &str, members: &[UserId]) -> ChannelId {
        self.add_thread(channel, world::PRIVATE_THREAD, name, members)
    }

    fn add_thread(
        &self,
        channel: ChannelId,
        kind: u8,
        name: &str,
        members: &[UserId],
    ) -> ChannelId {
        let members: Vec<_> = members.iter().map(|member| member.get()).collect();
        ChannelId::new(self.change(|world| {
            let id = world.new_id();
            world.add_thread(id, channel.get(), kind, name, &members, false);
            id
        }))
    }

    pub fn archive(&self, thread: ChannelId) {
        self.change(|world| {
            world.channels.get_mut(&thread.get()).unwrap().archived = true;
            world.tell_about_channel("UPDATE", thread.get());
        });
    }

    pub fn delete_channel(&self, channel: ChannelId) {
        self.change(|world| world.delete_channel(channel.get()));
    }
}

/// What people do.
impl SimulatedDiscord {
    pub fn post(&self, person: UserId, channel: ChannelId, text: &str) -> MessageId {
        self.post_as(person, channel, Post::new(text))
    }

    pub fn post_as(&self, person: UserId, channel: ChannelId, post: Post) -> MessageId {
        let (person, channel) = (person.get(), channel.get());
        MessageId::new(self.change(|world| {
            assert!(world.can_send(person, channel), "they can't write in this channel");
            world.post(Posted {
                id: 0,
                channel,
                author: person,
                pings: world::pings(&post.text, None),
                content: post.text,
                components: serde_json::json!([]),
                flags: 0,
                sent: world.now,
                edited: None,
                reply_to: post.reply_to.map(MessageId::get),
                files: post.files.iter().map(|file| file.parse().unwrap()).collect(),
                private_to: None,
            })
        }))
    }

    /// The person's DM channel with Dobby.
    pub fn dm(&self, person: UserId) -> ChannelId {
        ChannelId::new(self.change(|world| world.dm(person.get())))
    }

    pub fn edit(&self, message: MessageId, text: &str) {
        self.change(|world| {
            let now = world.now;
            world.change_message(message.get(), |known| {
                text.clone_into(&mut known.content);
                known.edited = Some(now);
            });
        });
    }

    /// Several at once, as a moderator does, if there is more than one.
    pub fn delete(&self, channel: ChannelId, messages: &[MessageId]) {
        let messages: Vec<_> = messages.iter().map(|message| message.get()).collect();
        self.change(|world| world.delete_messages(channel.get(), &messages));
    }

    /// Returns the file's ID, for a message, a command's option or a form.
    pub fn upload(&self, name: &str, content_type: &str, bytes: &[u8]) -> String {
        self.change(|world| {
            let id = world.new_id();
            let (name, content_type) = (name.to_owned(), content_type.to_owned());
            world.files.insert(id, File { id, name, content_type, bytes: bytes.into() });
            id.to_string()
        })
    }

    /// Uses a slash command. `options` is an object with the values by name; IDs are strings, and a
    /// subcommand's value is the object of its options. It must be registered: see
    /// [`wait_for_command`](Self::wait_for_command).
    pub fn command(
        &self,
        person: UserId,
        channel: ChannelId,
        name: &str,
        options: &Value,
    ) -> Asked {
        let (person, channel) = (person.get(), channel.get());
        Asked(self.change(|world| interactions::command(world, person, channel, name, options)))
    }

    /// Presses the button with this label.
    pub fn press(&self, person: UserId, message: MessageId, label: &str) -> Asked {
        let (person, message) = (person.get(), message.get());
        Asked(self.change(|world| interactions::press(world, person, message, label)))
    }

    /// Sends the form that answered `asked`, with the values by custom ID.
    pub fn fill_in(&self, asked: Asked, fields: &Value) -> Asked {
        self.wait_for_form(asked);
        Asked(self.change(|world| interactions::fill_in(world, asked.0, fields)))
    }
}

/// What people see, and what Dobby did.
impl SimulatedDiscord {
    /// What the person can have seen in a channel, oldest first: nothing if they can't see it, and
    /// private answers only to them. Without the permission to read history they still see what is
    /// posted while they look, so that is in here too.
    pub fn seen_by(&self, person: UserId, channel: ChannelId) -> Vec<Seen> {
        self.look(|world| {
            let can_see = world.can(person.get(), channel.get(), VIEW);
            let in_channel = world.messages.values().filter(|known| known.channel == channel.get());
            let theirs = in_channel.filter(|known| {
                can_see && known.private_to.is_none_or(|only| only == person.get())
            });
            theirs.map(seen).collect()
        })
    }

    /// Every message Dobby wrote, to anyone, oldest first.
    pub fn written_by_dobby(&self) -> Vec<Seen> {
        self.look(|world| {
            world.messages.values().filter(|known| known.author == DOBBY).map(seen).collect()
        })
    }

    pub fn message(&self, message: MessageId) -> Option<Seen> {
        self.look(|world| world.messages.get(&message.get()).map(seen))
    }

    /// Waits for a message from Dobby in this channel that contains `text`.
    pub fn wait_for_message(&self, channel: ChannelId, text: &str) -> Seen {
        self.wait_for(&format!("a message with {text:?}"), |world| {
            let mut messages = world
                .messages
                .values()
                .rev()
                .filter(|known| known.channel == channel.get() && known.author == DOBBY);
            messages.find(|known| known.content.contains(text)).map(seen)
        })
    }

    /// Waits for Dobby's first answer that is more than "thinking…".
    pub fn answer(&self, asked: Asked) -> Seen {
        self.wait_for("an answer", |world| {
            let first = world.interactions[&asked.0].answers.first()?;
            world.messages.get(first).map(seen)
        })
    }

    /// The files of a message, by name.
    pub fn files(&self, message: MessageId) -> BTreeMap<String, Vec<u8>> {
        self.look(|world| {
            let files = world.messages.get(&message.get()).map(|known| &known.files);
            let files = files.into_iter().flatten().map(|id| &world.files[id]);
            files.map(|file| (file.name.clone(), file.bytes.clone())).collect()
        })
    }

    /// All answers there are so far.
    pub fn answers(&self, asked: Asked) -> Vec<Seen> {
        self.look(|world| {
            let answers = world.interactions[&asked.0].answers.iter();
            answers.filter_map(|id| world.messages.get(id)).map(seen).collect()
        })
    }

    /// Waits for an answer with a button that begins like this, and returns it with the whole label. A
    /// long answer comes in several messages, and has its buttons on the last.
    pub fn wait_for_button(&self, asked: Asked, start: &str) -> (MessageId, String) {
        self.wait_for(&format!("an answer with a button {start:?}"), |world| {
            let answers = world.interactions[&asked.0].answers.iter();
            let mut answers = answers.filter_map(|id| world.messages.get(id)).map(seen);
            answers.find_map(|answer| {
                let label = answer.buttons.into_iter().find(|label| label.starts_with(start))?;
                Some((answer.at.message, label))
            })
        })
    }

    /// Waits for the form that Dobby opens as an answer.
    pub fn wait_for_form(&self, asked: Asked) -> Value {
        self.wait_for("a form", |world| world.interactions[&asked.0].form.clone())
    }

    /// Waits until this command can be used in the server.
    pub fn wait_for_command(&self, name: &str) {
        self.wait_for(&format!("the command /{name}"), |world| {
            let mut known = world.commands.iter().chain(&world.global_commands);
            known.any(|command| command["name"] == name).then_some(())
        });
    }

    /// Waits until Dobby is connected and has begun or resumed a session.
    pub fn wait_until_connected(&self) {
        self.wait_for("a connection", |world| world.sessions.is_connected().then_some(()));
    }

    /// Every request so far, also those that failed.
    pub fn requests(&self) -> Vec<Request> {
        self.look(|world| world.rules.requests.clone())
    }

    /// What only a mistake of Dobby's can cause: an unknown route, a refused body, a second or late
    /// answer to a command, or not waiting for a rate limit. Also a refusal that
    /// [`expect_refusal`](Self::expect_refusal) promised and that never came. End each test with a
    /// check that this is empty. What people can cause isn't in it, such as closed DMs, missing
    /// permissions and deleted messages.
    pub fn unexpected(&self) -> Vec<String> {
        self.look(|world| {
            let missing = world.rules.expected.iter();
            let missing = missing.map(|Expected { method, path, code }| {
                format!("{method} {path}: the expected refusal {code} never came")
            });
            world.rules.unexpected.iter().cloned().chain(missing).collect()
        })
    }

    /// The test provokes one refusal with this code, of a request with this method whose path
    /// contains `path`. [`unexpected`](Self::unexpected) leaves the next such one out.
    pub fn expect_refusal(&self, method: &str, path: &str, code: u32) {
        let expected = Expected { method: method.into(), path: path.into(), code };
        self.change(|world| world.rules.expected.push(expected));
    }

    /// The intents of each session.
    pub fn intents(&self) -> Vec<u64> {
        self.look(|world| world.sessions.intents())
    }

    /// How often a client began a new session, and how often it resumed one.
    pub fn connections(&self) -> (usize, usize) {
        self.look(|world| (world.sessions.identified, world.sessions.resumed))
    }

    fn wait_for<T>(&self, what: &str, look: impl Fn(&World) -> Option<T>) -> T {
        wait_for(|| self.look(&look)).unwrap_or_else(|| {
            let requests = self.requests();
            let paths = requests.iter().map(|known| format!("{} {}", known.method, known.path));
            let paths: Vec<_> = paths.collect();
            panic!("no {what} came. Requests: {paths:#?}. Unexpected: {:#?}", self.unexpected());
        })
    }
}

/// What goes wrong.
impl SimulatedDiscord {
    /// The next request with this method, whose path contains `path`, goes wrong. Several wait for
    /// one request each.
    pub fn fail_next(&self, method: &str, path: &str, failure: Failure) {
        self.change(|world| world.rules.fail_next(method, path, failure));
    }

    /// The gateway's connection breaks. The client can resume and gets what it missed.
    pub fn drop_connection(&self) {
        self.change(|world| world.sessions.kick(Kick::Drop));
    }

    /// Discord asks the client to connect again.
    pub fn ask_to_reconnect(&self) {
        self.change(|world| world.sessions.kick(Kick::Reconnect));
    }

    /// The connection breaks, no new one is accepted, and the session is lost: what happens before
    /// [`come_back`](Self::come_back) is never sent. The client's own waits are real time, so keep
    /// this short.
    pub fn go_down(&self) {
        self.change(|world| {
            world.sessions.is_down = true;
            world.sessions.kick(Kick::Drop);
            world.sessions.forget();
        });
    }

    pub fn come_back(&self) {
        self.change(|world| world.sessions.is_down = false);
    }

    /// Milliseconds between the heartbeats of later connections.
    pub fn set_heartbeat(&self, milliseconds: u64) {
        self.change(|world| world.sessions.heartbeat = Some(milliseconds));
    }

    /// Refuses clients that ask for one of these intents, as when they are not turned on.
    pub fn refuse_intents(&self, intents: u64) {
        self.change(|world| world.sessions.not_allowed = intents);
    }
}

async fn connect(
    State(shared): State<Arc<Shared>>,
    upgrade: WebSocketUpgrade,
) -> axum::response::Response {
    if shared.look(|world| world.sessions.is_down) {
        return axum::response::IntoResponse::into_response(StatusCode::SERVICE_UNAVAILABLE);
    }
    upgrade.on_upgrade(|socket| gateway::connection(socket, shared))
}

fn seen(message: &Posted) -> Seen {
    let components = message.components.as_array().map_or(&[][..], Vec::as_slice);
    let parts = world::all_components(components);
    let texts = parts.iter().filter(|part| part["type"] == 10);
    let texts = texts.filter_map(|part| part["content"].as_str());
    let text: Vec<_> = [message.content.as_str()].into_iter().chain(texts).collect();
    let buttons = parts.iter().filter(|part| part["type"] == 2 && part["disabled"] != true);
    let is_waiting = message.flags & LOADING != 0;
    debug_assert!(message.private_to.is_none() || message.flags & (EPHEMERAL | LOADING) != 0);
    Seen {
        at: MessageRef {
            channel: ChannelId::new(message.channel),
            message: MessageId::new(message.id),
        },
        author: UserId::new(message.author),
        text: if is_waiting { "(thinking)".into() } else { text.join("\n").trim().to_owned() },
        buttons: buttons.filter_map(|part| part["label"].as_str()).map(Into::into).collect(),
        pings: message.pings.clone(),
        private_to: message.private_to.map(UserId::new),
        is_edited: message.edited.is_some(),
        reply_to: message.reply_to.map(MessageId::new),
    }
}
