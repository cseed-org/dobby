//! The gateway: sessions that outlive their connection, so that a client can resume and miss nothing.

use super::{
    Shared, json,
    world::{APPLICATION, DM, DOBBY, GUILD, VIEW, World},
};
use axum::extract::ws::{CloseFrame, Message, WebSocket};
use serde_json::{Value, json};
use std::{collections::BTreeMap, sync::Arc};

const GUILDS: u64 = 1;
const MEMBERS: u64 = 1 << 1;
const GUILD_MESSAGES: u64 = 1 << 9;
const DIRECT_MESSAGES: u64 = 1 << 12;
const MESSAGE_CONTENT: u64 = 1 << 15;

#[derive(Default)]
pub struct Sessions {
    known: BTreeMap<String, Session>,
    open: BTreeMap<u64, Connection>,
    counter: u64,
    /// No new connection is accepted.
    pub is_down: bool,
    /// Milliseconds between heartbeats.
    pub heartbeat: Option<u64>,
    /// Intents that are not turned on for the application.
    pub not_allowed: u64,
    pub identified: usize,
    pub resumed: usize,
}

#[derive(Default)]
struct Connection {
    /// What to do with it.
    kick: Option<Kick>,
    /// It began or resumed one. Until then it gets no events.
    has_session: bool,
}

struct Session {
    intents: u64,
    /// Everything it was or should have been sent. The first has sequence number 1.
    log: Vec<(String, Value)>,
}

#[derive(Clone, Copy)]
pub enum Kick {
    /// The connection breaks without a word.
    Drop,
    /// Discord asks the client to connect again and resume.
    Reconnect,
}

impl Sessions {
    pub fn kick(&mut self, how: Kick) {
        self.open.values_mut().for_each(|connection| connection.kick = Some(how));
    }

    /// No client can resume: what happens until it identifies again is missed.
    pub fn forget(&mut self) {
        self.known.clear();
    }

    pub fn is_connected(&self) -> bool {
        self.open.values().any(|connection| connection.has_session && connection.kick.is_none())
    }

    pub fn intents(&self) -> Vec<u64> {
        self.known.values().map(|session| session.intents).collect()
    }

    fn begin(&mut self, intents: u64) -> String {
        self.counter += 1;
        let id = format!("session-{}", self.counter);
        self.known.insert(id.clone(), Session { intents, log: Vec::new() });
        self.identified += 1;
        id
    }

    fn has_session(&mut self, connection: u64) {
        if let Some(connection) = self.open.get_mut(&connection) {
            connection.has_session = true;
        }
    }

    fn log(&mut self, session: &str, event: &str, data: Value) {
        if let Some(session) = self.known.get_mut(session) {
            session.log.push((event.to_owned(), data));
        }
    }
}

impl World {
    /// Sends an event to the sessions that asked for one of these intents; 0 is for all.
    pub fn tell(&mut self, event: &str, intents: u64, data: &Value) {
        for session in self.sessions.known.values_mut() {
            if intents == 0 || session.intents & intents != 0 {
                let data = for_session(session.intents, event, data.clone());
                session.log.push((event.to_owned(), data));
            }
        }
    }

    /// Like [`tell`](Self::tell), if Dobby can see the channel.
    pub fn tell_channel(&mut self, event: &str, channel: u64, data: Value) {
        let is_dm = self.channel(channel).kind == DM;
        let intents = match (event.starts_with("MESSAGE"), is_dm) {
            (true, true) => DIRECT_MESSAGES,
            (true, false) => GUILD_MESSAGES,
            (false, _) => GUILDS,
        };
        if self.can(DOBBY, channel, VIEW) {
            self.tell(event, intents, &data);
        }
    }

    pub fn tell_about_member(&mut self, event: &str, person: u64) {
        let known = self.person(person);
        let mut data = match event {
            "GUILD_MEMBER_REMOVE" => json!({"user": json::user(known)}),
            _ => json::member(self, known),
        };
        data["guild_id"] = GUILD.to_string().into();
        self.tell(event, MEMBERS, &data);
    }
}

/// Without the intent for it, the text of others is empty unless it mentions Dobby or is a DM.
fn for_session(intents: u64, event: &str, mut data: Value) -> Value {
    let is_text = matches!(event, "MESSAGE_CREATE" | "MESSAGE_UPDATE");
    let dobby = DOBBY.to_string();
    let is_own = data["author"]["id"] == dobby;
    let mentions = data["mentions"]
        .as_array()
        .is_some_and(|mentioned| mentioned.iter().any(|person| person["id"] == dobby));
    let is_dm = data["guild_id"].is_null();
    if is_text && intents & MESSAGE_CONTENT == 0 && !is_own && !mentions && !is_dm {
        data["content"] = "".into();
        data["attachments"] = json!([]);
        data["components"] = json!([]);
    }
    data
}

/// One connection, from hello to its end.
pub async fn connection(mut socket: WebSocket, shared: Arc<Shared>) {
    let mut changed = shared.changed.subscribe();
    let (id, heartbeat) = shared.change(|world| {
        world.sessions.counter += 1;
        let id = world.sessions.counter;
        world.sessions.open.insert(id, Connection::default());
        (id, world.sessions.heartbeat.unwrap_or(41_250))
    });
    let hello = json!({"op": 10, "d": {"heartbeat_interval": heartbeat}});
    if send(&mut socket, &hello).await {
        talk(&mut socket, &shared, &mut changed, id).await;
    }
    shared.change(|world| world.sessions.open.remove(&id));
}

async fn talk(
    socket: &mut WebSocket,
    shared: &Shared,
    changed: &mut tokio::sync::watch::Receiver<u64>,
    id: u64,
) {
    // The session, and how much of its log this client has.
    let mut current: Option<(String, usize)> = None;
    loop {
        changed.borrow_and_update();
        let (kick, events) = shared.look(|world| {
            let events = current.as_ref().and_then(|(session, sent)| {
                Some(world.sessions.known.get(session)?.log[*sent..].to_vec())
            });
            (world.sessions.open.get(&id).and_then(|known| known.kick), events.unwrap_or_default())
        });
        match kick {
            Some(Kick::Drop) => return,
            Some(Kick::Reconnect) => {
                shared.change(|world| {
                    world.sessions.open.entry(id).and_modify(|known| known.kick = None);
                });
                if !send(socket, &json!({"op": 7, "d": null})).await {
                    return;
                }
            }
            None => {}
        }
        for (event, data) in events {
            let Some((_, sent)) = &mut current else { break };
            *sent += 1;
            if !send(socket, &json!({"op": 0, "t": event, "s": *sent, "d": data})).await {
                return;
            }
        }
        let frame = tokio::select! {
            _ = changed.changed() => continue,
            frame = socket.recv() => frame,
        };
        let text = match frame {
            Some(Ok(Message::Text(text))) => text,
            Some(Ok(Message::Ping(_) | Message::Pong(_))) => continue,
            _ => return,
        };
        let Ok(frame) = serde_json::from_str::<Value>(&text) else {
            return close(socket, 4002, "Error while decoding payload.").await;
        };
        match heard(shared, &frame, &mut current, id) {
            Reply::Nothing => {}
            Reply::Send(answer) => {
                if !send(socket, &answer).await {
                    return;
                }
            }
            Reply::Close(code, reason) => return close(socket, code, reason).await,
        }
    }
}

enum Reply {
    Nothing,
    Send(Value),
    Close(u16, &'static str),
}

fn heard(
    shared: &Shared,
    frame: &Value,
    current: &mut Option<(String, usize)>,
    connection: u64,
) -> Reply {
    let data = &frame["d"];
    let is_authorized = || {
        let token = data["token"].as_str().unwrap_or_default();
        token.trim_start_matches("Bot ") == super::SimulatedDiscord::TOKEN
    };
    match frame["op"].as_u64() {
        Some(1) => Reply::Send(json!({"op": 11})),
        Some(2 | 6) if current.is_some() => Reply::Close(4005, "Already authenticated."),
        Some(2 | 6) if !is_authorized() => Reply::Close(4004, "Authentication failed."),
        Some(2) => {
            let intents = data["intents"].as_u64().unwrap_or_default();
            shared.change(|world| {
                if intents & world.sessions.not_allowed != 0 {
                    return Reply::Close(4014, "Disallowed intent(s).");
                }
                let session = world.sessions.begin(intents);
                let ready = json!({
                    "v": 10, "user": bot(world), "session_id": session, "shard": [0, 1],
                    "resume_gateway_url": world.address.replacen("http", "ws", 1),
                    "guilds": [{"id": GUILD.to_string(), "unavailable": true}],
                    "application": {"id": APPLICATION.to_string(), "flags": 0},
                });
                world.sessions.log(&session, "READY", ready);
                if intents & GUILDS != 0 {
                    let guild = json::guild_created(world);
                    world.sessions.log(&session, "GUILD_CREATE", guild);
                }
                world.sessions.has_session(connection);
                *current = Some((session, 0));
                Reply::Nothing
            })
        }
        Some(6) => shared.change(|world| {
            let session = data["session_id"].as_str().unwrap_or_default();
            let seen = data["seq"].as_u64().and_then(|seen| usize::try_from(seen).ok());
            let known = world.sessions.known.get(session).map(|session| session.log.len());
            match (known, seen) {
                (Some(length), Some(seen)) if seen <= length => {
                    world.sessions.log(session, "RESUMED", json!({}));
                    world.sessions.resumed += 1;
                    world.sessions.has_session(connection);
                    *current = Some((session.to_owned(), seen));
                    Reply::Nothing
                }
                _ => Reply::Send(json!({"op": 9, "d": false})),
            }
        }),
        // Its presence, which nothing here looks at.
        Some(3) => Reply::Nothing,
        other => {
            let what = format!("gateway: opcode {other:?}");
            shared.change(|world| world.rules.unexpected.push(what));
            Reply::Close(4001, "Unknown opcode.")
        }
    }
}

pub fn bot(world: &World) -> Value {
    json::with(json::user(world.person(DOBBY)), "mfa_enabled", Some(false))
}

async fn send(socket: &mut WebSocket, frame: &Value) -> bool {
    socket.send(Message::Text(frame.to_string().into())).await.is_ok()
}

async fn close(socket: &mut WebSocket, code: u16, reason: &'static str) {
    let _ = socket.send(Message::Close(Some(CloseFrame { code, reason: reason.into() }))).await;
}

#[cfg(test)]
mod tests {
    use super::*;

    /// After a restart, the old session is still known. What a test sends before the new one began
    /// would never arrive.
    #[test]
    fn a_connection_counts_only_once_it_has_its_session() {
        let mut sessions = Sessions::default();
        sessions.begin(GUILDS);
        sessions.open.insert(7, Connection::default());
        assert!(!sessions.is_connected(), "it has only said hello");
        sessions.begin(GUILDS);
        sessions.has_session(7);
        assert!(sessions.is_connected());
        sessions.kick(Kick::Drop);
        assert!(!sessions.is_connected(), "it is about to break");
    }
}
