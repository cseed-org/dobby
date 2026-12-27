//! The simulated Discord in front of twilight's own clients, whose strict types check every payload.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use dobby_core::ids::{ChannelId, MessageId, UserId};
use dobby_testkit::discord::{Failure, Post, SimulatedDiscord};
use serde_json::json;
use std::time::{Duration, Instant};
use twilight_gateway::{
    CloseFrame, ConfigBuilder, Event, EventTypeFlags, Intents, Message, Shard, ShardId,
    StreamExt as _,
};
use twilight_http::{Client, api_error::ApiError, error::ErrorType};
use twilight_model::{
    application::{
        command::Command,
        interaction::{Interaction, InteractionData},
    },
    channel::{ChannelType, message::AllowedMentions},
    gateway::payload::incoming::GuildCreate,
    http::{attachment::Attachment, interaction::InteractionResponse},
    id::{Id, marker::ApplicationMarker},
};

const TOKEN: &str = SimulatedDiscord::TOKEN;

fn client(discord: &SimulatedDiscord) -> Client {
    let host = discord.address().trim_start_matches("http://").to_owned();
    Client::builder().proxy(host, true).token(TOKEN.to_owned()).build()
}

fn all_intents() -> Intents {
    Intents::GUILDS
        | Intents::GUILD_MEMBERS
        | Intents::GUILD_MESSAGES
        | Intents::DIRECT_MESSAGES
        | Intents::MESSAGE_CONTENT
}

fn shard(discord: &SimulatedDiscord, token: &str, intents: Intents) -> Shard {
    let address = discord.address().replacen("http", "ws", 1);
    let config = ConfigBuilder::new(token.to_owned(), intents).proxy_url(address).build();
    Shard::with_config(ShardId::ONE, config)
}

/// The next event that is not part of keeping the connection.
async fn next(shard: &mut Shard) -> Event {
    let wanted = EventTypeFlags::all();
    let wait = async {
        loop {
            match shard.next_event(wanted).await.unwrap() {
                Ok(
                    Event::GatewayHello(_)
                    | Event::GatewayHeartbeatAck
                    | Event::GatewayClose(_)
                    | Event::GatewayReconnect
                    | Event::GatewayInvalidateSession(_),
                ) => {}
                Ok(event) => return event,
                // While it is down.
                Err(error) => assert!(!format!("{error}").contains("deserializ"), "{error:?}"),
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(20), wait).await.expect("no event came")
}

async fn connected(discord: &SimulatedDiscord) -> Shard {
    let mut shard = shard(discord, TOKEN, all_intents());
    assert!(matches!(next(&mut shard).await, Event::Ready(_)));
    let Event::GuildCreate(guild) = next(&mut shard).await else { panic!("no server") };
    assert!(matches!(*guild, GuildCreate::Available(_)), "{guild:?}");
    shard
}

fn code<T>(result: Result<T, twilight_http::Error>) -> u64 {
    let Err(error) = result else { panic!("it was not refused") };
    match error.kind() {
        ErrorType::Response { error: ApiError::General(error), .. } => error.code,
        other => panic!("{other:?}"),
    }
}

fn content(event: Event) -> String {
    match event {
        Event::MessageCreate(message) => message.message.content,
        other => panic!("{other:?}"),
    }
}

fn interaction(event: Event) -> Interaction {
    match event {
        Event::InteractionCreate(interaction) => (*interaction).0,
        other => panic!("{other:?}"),
    }
}

/// Sends a body that twilight would refuse, and returns Discord's error code, or 0.
async fn send(
    discord: &SimulatedDiscord,
    method: &str,
    path: &str,
    body: &serde_json::Value,
) -> u64 {
    let url = format!("{}/api/v10/{path}", discord.address());
    let method = reqwest::Method::from_bytes(method.as_bytes()).unwrap();
    let request = reqwest::Client::new().request(method, url).json(body);
    let response = request.header("Authorization", format!("Bot {TOKEN}")).send().await.unwrap();
    if response.status().is_success() {
        return 0;
    }
    response.json::<serde_json::Value>().await.unwrap()["code"].as_u64().unwrap()
}

/// The simulated Discord never waits for the test's runtime, except in functions that block.
async fn blocking<T: Send + 'static>(run: impl FnOnce() -> T + Send + 'static) -> T {
    tokio::task::spawn_blocking(run).await.unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_client_that_resumes_misses_nothing() {
    let discord = SimulatedDiscord::start();
    let sam = discord.person("Sam", &[]);
    let channel = discord.channel("general");
    let mut shard = connected(&discord).await;
    discord.post(sam, channel, "one");
    let Event::MessageCreate(first) = next(&mut shard).await else { panic!("no message") };
    assert_eq!(first.message.content, "one");
    assert_eq!(first.channel_type, Some(twilight_model::channel::ChannelType::GuildText));

    discord.drop_connection();
    discord.post(sam, channel, "two");
    // "two" comes before or after, depending on how fast the client was back.
    let mut missed = Vec::new();
    for _ in 0..2 {
        match next(&mut shard).await {
            Event::Resumed => missed.push("resumed".to_owned()),
            event => missed.push(content(event)),
        }
    }
    missed.sort();
    assert_eq!(missed, ["resumed", "two"]);
    discord.ask_to_reconnect();
    assert!(matches!(next(&mut shard).await, Event::Resumed));
    discord.post(sam, channel, "three");
    assert_eq!(content(next(&mut shard).await), "three");
    assert_eq!(discord.connections(), (1, 2));
    assert_eq!(discord.unexpected(), [""; 0]);
}

#[tokio::test(flavor = "multi_thread")]
async fn what_happens_during_an_outage_is_only_in_the_history() {
    let discord = SimulatedDiscord::start();
    let sam = discord.person("Sam", &[]);
    let channel = discord.channel("general");
    let first = discord.post(sam, channel, "one");
    let mut shard = connected(&discord).await;
    discord.go_down();
    discord.post(sam, channel, "missed");
    discord.come_back();
    assert!(matches!(next(&mut shard).await, Event::Ready(_)));
    assert!(matches!(next(&mut shard).await, Event::GuildCreate(_)));
    discord.post(sam, channel, "after");
    assert_eq!(content(next(&mut shard).await), "after");
    assert_eq!(discord.connections(), (2, 0));

    let http = client(&discord);
    let missed = http.channel_messages(id(channel)).after(message_id(first)).await.unwrap();
    let missed = missed.models().await.unwrap();
    let missed: Vec<_> = missed.iter().map(|message| message.content.as_str()).collect();
    assert_eq!(missed, ["after", "missed"], "newest first");
}

fn id(channel: ChannelId) -> Id<twilight_model::id::marker::ChannelMarker> {
    Id::new(channel.get())
}

fn message_id(message: MessageId) -> Id<twilight_model::id::marker::MessageMarker> {
    Id::new(message.get())
}

fn user_id(person: UserId) -> Id<twilight_model::id::marker::UserMarker> {
    Id::new(person.get())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_wrong_token_and_refused_intents_end_the_connection() {
    let discord = SimulatedDiscord::start();
    let close_code = async |mut shard: Shard| loop {
        match futures_util::StreamExt::next(&mut shard).await {
            Some(Ok(Message::Close(frame))) => break frame.map(|frame: CloseFrame<'_>| frame.code),
            Some(_) => {}
            None => panic!("it ended without a reason"),
        }
    };
    assert_eq!(close_code(shard(&discord, "wrong", all_intents())).await, Some(4004));
    discord.refuse_intents(Intents::MESSAGE_CONTENT.bits());
    assert_eq!(close_code(shard(&discord, TOKEN, all_intents())).await, Some(4014));
}

#[tokio::test(flavor = "multi_thread")]
async fn events_follow_the_intents_and_what_dobby_can_see() {
    let discord = SimulatedDiscord::start();
    let sam = discord.person("Sam", &[]);
    let (open, hidden) = (discord.channel("general"), discord.channel("board"));
    discord.set_visible(hidden, SimulatedDiscord::DOBBY, false);
    let mut shard = shard(&discord, TOKEN, Intents::GUILD_MESSAGES);
    assert!(matches!(next(&mut shard).await, Event::Ready(_)));
    let dm = discord.dm(sam);
    discord.post(sam, hidden, "not visible");
    discord.post(sam, dm, "not asked for");
    discord.post(sam, open, "without the content");
    assert_eq!(content(next(&mut shard).await), "");
    let mention = format!("<@{}> hi", SimulatedDiscord::DOBBY.get());
    let message = discord.post(sam, open, &mention);
    assert_eq!(content(next(&mut shard).await), mention);
    discord.edit(message, "changed");
    assert!(matches!(next(&mut shard).await, Event::MessageUpdate(_)));
    let others = [discord.post(sam, open, "a"), discord.post(sam, open, "b")];
    next(&mut shard).await;
    next(&mut shard).await;
    discord.delete(open, &[message]);
    assert!(matches!(next(&mut shard).await, Event::MessageDelete(_)));
    discord.delete(open, &others);
    let Event::MessageDeleteBulk(gone) = next(&mut shard).await else { panic!("not in bulk") };
    assert_eq!(gone.ids.len(), 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn changes_of_channels_and_members_arrive() {
    let discord = SimulatedDiscord::start();
    let mut shard = connected(&discord).await;
    let role = discord.role("Officer");
    let sam = discord.person("Sam", &[]);
    assert!(matches!(next(&mut shard).await, Event::MemberAdd(_)));
    discord.set_roles(sam, &[role]);
    let Event::MemberUpdate(changed) = next(&mut shard).await else { panic!("no change") };
    assert_eq!(changed.roles, [Id::new(role.get())]);
    let channel = discord.channel("general");
    assert!(matches!(next(&mut shard).await, Event::ChannelCreate(_)));
    let thread = discord.thread(channel, "Picnic");
    assert!(matches!(next(&mut shard).await, Event::ThreadCreate(_)));
    discord.archive(thread);
    assert!(matches!(next(&mut shard).await, Event::ThreadUpdate(_)));
    discord.set_visible(channel, sam, false);
    assert!(matches!(next(&mut shard).await, Event::ChannelUpdate(_)));
    discord.delete_channel(channel);
    assert!(matches!(next(&mut shard).await, Event::ChannelDelete(_)));
    discord.leave(sam);
    assert!(matches!(next(&mut shard).await, Event::MemberRemove(_)));
}

#[tokio::test(flavor = "multi_thread")]
async fn twilight_can_read_everything_it_may_ask_for() {
    let discord = SimulatedDiscord::start();
    let http = client(&discord);
    let guild = Id::new(SimulatedDiscord::GUILD.get());
    let role = discord.role("Officer");
    let sam = discord.person("Sam", &[role]);
    let channel = discord.private_channel("board", &[role]);
    let thread = discord.private_thread(channel, "Budget", &[sam, SimulatedDiscord::DOBBY]);
    discord.private_thread(channel, "Without Dobby", &[sam]);
    let file = discord.upload("receipt.png", "image/png", b"synthetic");
    let first = discord.post(sam, channel, "one");
    let post = Post::new("two").reply_to(first).file(file);
    let second = discord.post_as(sam, channel, post);

    http.gateway().authed().await.unwrap().model().await.unwrap();
    http.current_user().await.unwrap().model().await.unwrap();
    http.guild(guild).await.unwrap().model().await.unwrap();
    http.channel(id(channel)).await.unwrap().model().await.unwrap();
    assert_eq!(http.guild_channels(guild).await.unwrap().models().await.unwrap().len(), 1);
    assert_eq!(http.roles(guild).await.unwrap().models().await.unwrap().len(), 2);
    let member = http.guild_member(guild, user_id(sam)).await.unwrap().model().await.unwrap();
    assert_eq!(member.roles, [Id::new(role.get())]);
    let members = http.guild_members(guild).limit(1000).await.unwrap().models().await.unwrap();
    assert_eq!(members.len(), 3);
    let threads = http.active_threads(guild).await.unwrap().model().await.unwrap().threads;
    assert_eq!(threads.iter().map(|known| known.id).collect::<Vec<_>>(), [id(thread)]);
    let known = http.message(id(channel), message_id(second)).await.unwrap().model().await.unwrap();
    assert_eq!(known.reference.unwrap().message_id, Some(message_id(first)));
    let path = known.attachments[0].url.trim_start_matches(&discord.address()).to_owned();
    assert!(path.starts_with("/attachments/"));

    discord.archive(thread);
    assert!(http.active_threads(guild).await.unwrap().model().await.unwrap().threads.is_empty());
    let archived = http.private_archived_threads(id(channel)).await.unwrap().model().await.unwrap();
    assert_eq!(archived.threads.len(), 1);
    let made = http
        .create_thread(id(channel), "Planning", twilight_model::channel::ChannelType::PublicThread)
        .await
        .unwrap();
    let made = made.model().await.unwrap();
    http.update_thread(made.id).archived(true).await.unwrap().model().await.unwrap();
    assert_eq!(discord.unexpected(), [""; 0]);
}

#[tokio::test(flavor = "multi_thread")]
async fn discords_refusals() {
    let discord = SimulatedDiscord::start();
    let http = client(&discord);
    let sam = discord.person("Sam", &[]);
    let (open, hidden) = (discord.channel("general"), discord.channel("board"));
    let theirs = discord.post(sam, open, "mine");
    discord.set_visible(hidden, SimulatedDiscord::DOBBY, false);

    assert_eq!(code(http.create_message(id(hidden)).content("hi").await), 50001);
    assert_eq!(code(http.create_message(Id::new(5)).content("hi").await), 10003);
    let change = http.update_message(id(open), message_id(theirs)).content(Some("no"));
    assert_eq!(code(change.await), 50005);
    assert_eq!(code(http.delete_message(id(open), message_id(theirs)).await), 50013);
    assert_eq!(code(http.message(id(open), Id::new(5)).await), 10008);
    let guild = Id::new(SimulatedDiscord::GUILD.get());
    discord.leave(sam);
    assert_eq!(code(http.guild_member(guild, user_id(sam)).await), 10007);

    discord.set_writable(open, SimulatedDiscord::DOBBY, false);
    assert_eq!(code(http.create_message(id(open)).content("hi").await), 50013);
    discord.set_history(open, SimulatedDiscord::DOBBY, false);
    let history = http.channel_messages(id(open)).await.unwrap().models().await.unwrap();
    assert!(history.is_empty(), "Discord answers with an empty list, not with a refusal");

    let robin = discord.person("Robin", &[]);
    let dm = http.create_private_channel(user_id(robin)).await.unwrap().model().await.unwrap();
    http.create_message(dm.id).content("hello").await.unwrap().model().await.unwrap();
    discord.close_dms(robin);
    assert_eq!(code(http.create_message(dm.id).content("hello").await), 50007);
    assert_eq!(discord.seen_by(robin, discord.dm(robin)).len(), 1);
    assert!(discord.seen_by(sam, discord.dm(robin)).is_empty());
    discord.leave(robin);
    assert_eq!(code(http.create_message(dm.id).content("hello").await), 50278);
    assert_eq!(discord.unexpected(), [""; 0], "people and admins can cause all of these");
}

#[tokio::test(flavor = "multi_thread")]
async fn threads_and_replies_need_their_permissions() {
    let discord = SimulatedDiscord::start();
    let http = client(&discord);
    let (sam, dobby) = (discord.person("Sam", &[]), SimulatedDiscord::DOBBY);
    let channel = discord.channel("general");
    let first = discord.post(sam, channel, "first");
    let start = |kind| http.create_thread(id(channel), "Planning", kind).into_future();
    let thread = start(ChannelType::PublicThread).await.unwrap().model().await.unwrap().id;
    let card = http.create_message(thread).content("card").await.unwrap().model().await.unwrap().id;
    http.update_thread(thread).archived(true).await.unwrap();
    let edit = || http.update_message(thread, card).content(Some("changed")).into_future();
    assert_eq!(code(edit().await), 50083);
    http.update_thread(thread).archived(false).await.unwrap();
    edit().await.unwrap();

    discord.set_threads(channel, dobby, false);
    assert_eq!(code(start(ChannelType::PublicThread).await), 50013);
    assert_eq!(code(start(ChannelType::PrivateThread).await), 50013);
    let reply = || http.create_message(id(channel)).reply(message_id(first)).content("yes");
    reply().await.unwrap();
    discord.set_history(channel, dobby, false);
    assert_eq!(code(reply().await), 160_002);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_mistake_of_dobbys_is_unexpected_unless_the_test_said_so() {
    let discord = SimulatedDiscord::start();
    let channel = discord.channel("general");
    let too_long = json!({"content": "a".repeat(2001)});
    let path = format!("channels/{channel}/messages");
    assert_eq!(send(&discord, "POST", &path, &too_long).await, 50035);
    let noted = discord.unexpected();
    assert!(noted.len() == 1 && noted[0].contains("50035"), "{noted:?}");

    discord.expect_refusal("POST", "/messages", 50035);
    assert!(discord.unexpected()[1].contains("never came"));
    let wrong = json!([{"name": "Not A Name", "description": "Synthetic"}]);
    let application = client(&discord).current_user_application().await.unwrap();
    let commands = format!("applications/{}/commands", application.model().await.unwrap().id);
    assert_eq!(send(&discord, "PUT", &commands, &wrong).await, 50035);
    let noted = [&noted[..], &discord.unexpected()[1..2]].concat();
    assert!(noted[1].starts_with("PUT"), "the same code for another request: {noted:?}");
    assert_eq!(send(&discord, "POST", &path, &too_long).await, 50035);
    assert_eq!(discord.unexpected(), noted, "the expected one is left out");
    assert_eq!(send(&discord, "POST", &path, &too_long).await, 50035);
    assert_eq!(discord.unexpected().len(), 3, "only one was expected");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_nonce_stops_a_repeat_for_some_minutes() {
    let discord = SimulatedDiscord::start();
    let path = format!("channels/{}/messages", discord.channel("general"));
    let body = |nonce: &str| json!({"content": "once", "nonce": nonce, "enforce_nonce": true});
    let short = body(&"n".repeat(25));
    for expected in [1, 1] {
        assert_eq!(send(&discord, "POST", &path, &short).await, 0);
        assert_eq!(discord.written_by_dobby().len(), expected);
    }
    discord.set_time("2026-12-26T12:06:00Z");
    assert_eq!(send(&discord, "POST", &path, &short).await, 0);
    assert_eq!(discord.written_by_dobby().len(), 2);
    assert_eq!(send(&discord, "POST", &path, &body(&"n".repeat(26))).await, 50035);
    for expected in [3, 4] {
        let without = json!({"content": "again", "enforce_nonce": true});
        assert_eq!(send(&discord, "POST", &path, &without).await, 0);
        assert_eq!(discord.written_by_dobby().len(), expected, "nothing to compare");
    }
}

/// Reads a file at its address, as Dobby does: without the token.
async fn download(url: &str) -> Option<Vec<u8>> {
    let response = reqwest::get(url).await.unwrap();
    if response.status() != 200 {
        return None;
    }
    Some(response.bytes().await.unwrap().to_vec())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_card_keeps_its_picture_and_the_address_is_read_again_later() {
    let discord = SimulatedDiscord::start();
    let http = client(&discord);
    let channel = id(discord.channel("board"));
    // More than one request's usual limit, and with the bytes that end a part's header.
    let picture = [b"\r\n\r\n--".to_vec(), vec![7; 3 << 20]].concat();
    let file = |name: &str, bytes: &[u8], id| Attachment::from_bytes(name.into(), bytes.into(), id);
    let first = [file("poster.png", &picture, 0)];
    let card = http.create_message(channel).content("Post it?").attachments(&first);
    let card = card.await.unwrap().model().await.unwrap();
    let sent = &card.attachments[0];
    assert_eq!(
        (sent.filename.as_str(), sent.content_type.as_deref()),
        ("poster.png", Some("image/png"))
    );
    assert_eq!(download(&sent.url).await.unwrap(), picture);
    assert_eq!(download(sent.url.split('?').next().unwrap()).await, None, "it needs its signature");

    http.update_message(channel, card.id).content(Some("Approved")).await.unwrap();
    discord.set_time("2026-12-28T12:00:00Z");
    assert_eq!(download(&sent.url).await, None, "an address ends");
    let again = async || http.message(channel, card.id).await.unwrap().model().await.unwrap();
    let kept = again().await.attachments;
    assert_eq!((kept.len(), kept[0].id), (1, sent.id), "an edit without files keeps the old ones");
    assert_eq!(download(&kept[0].url).await.unwrap(), picture);

    let second = [file("second.pdf", b"synthetic", 0)];
    let edit = || http.update_message(channel, card.id);
    edit().attachments(&second).keep_attachment_ids(&[sent.id]).await.unwrap();
    assert_eq!(again().await.attachments.len(), 2);
    edit().attachments(&second).await.unwrap();
    let names: Vec<_> = again().await.attachments.into_iter().map(|file| file.filename).collect();
    assert_eq!(names, ["second.pdf"], "files that a list leaves out are removed");
    assert_eq!(discord.unexpected(), [""; 0]);
}

#[tokio::test(flavor = "multi_thread")]
async fn uploads_have_limits_and_a_file_is_enough_for_a_message() {
    let discord = SimulatedDiscord::start();
    let http = client(&discord);
    let channel = id(discord.channel("board"));
    let file = |size| [Attachment::from_bytes("a.png".into(), vec![0; size], 0)];
    let send_file = async |size| {
        let result = http.create_message(channel).attachments(&file(size)).await;
        result.map(|_| ())
    };
    send_file(20 << 20).await.unwrap();
    let card = MessageId::new(discord.written_by_dobby()[0].at.message.get());
    discord.expect_refusal("POST", "/messages", 40005);
    assert_eq!(code(send_file((20 << 20) + 1).await), 40005);

    let path = format!("channels/{channel}/messages/{card}");
    for (body, expected) in
        [(json!({"attachments": [{"id": "5"}]}), 50035), (json!({"attachments": []}), 50006)]
    {
        discord.expect_refusal("PATCH", "/messages/", expected);
        assert_eq!(send(&discord, "PATCH", &path, &body).await, u64::from(expected), "{body}");
    }
    assert_eq!(discord.files(card).len(), 1);

    let many = |count: u64| -> Vec<_> {
        (0..count).map(|n| Attachment::from_bytes(format!("{n}.png"), vec![0], n)).collect()
    };
    let add = async |count| {
        let had = http.message(channel, message_id(card)).await.unwrap().model().await.unwrap();
        let had: Vec<_> = had.attachments.iter().map(|file| file.id).collect();
        let files = many(count);
        let edit = http.update_message(channel, message_id(card)).attachments(&files);
        edit.keep_attachment_ids(&had).await.map(|_| ())
    };
    add(9).await.unwrap();
    assert_eq!(discord.files(card).len(), 10);
    discord.expect_refusal("PATCH", "/messages/", 30015);
    assert_eq!(code(add(1).await), 30015);
    assert_eq!(discord.files(card).len(), 10, "a refused edit changes nothing");
    discord.expect_refusal("POST", "/messages", 30015);
    assert_eq!(code(http.create_message(channel).attachments(&many(11)).await), 30015);
    assert_eq!(discord.unexpected(), [""; 0]);
}

#[tokio::test(flavor = "multi_thread")]
async fn commands_that_break_a_rule_are_refused() {
    let discord = SimulatedDiscord::start();
    let application = client(&discord).current_user_application().await.unwrap();
    let application = application.model().await.unwrap().id;
    let path = format!("applications/{application}/commands");
    let option = |name: &str, required: bool| json!({"type": 3, "name": name, "description": "Synthetic", "required": required});
    let choices = |count: usize| {
        let mut option = option("which", true);
        option["choices"] =
            (0..count).map(|n| json!({"name": n.to_string(), "value": n.to_string()})).collect();
        option
    };
    for (options, expected) in [
        (vec![option("a", true), option("b", false)], 0),
        (vec![option("a", false), option("b", true)], 50035),
        (vec![option("a", true), option("a", true)], 50035),
        (vec![choices(25)], 0),
        (vec![choices(26)], 50035),
    ] {
        let command = json!({"name": "probe", "description": "Synthetic", "options": options});
        assert_eq!(send(&discord, "PUT", &path, &json!([command])).await, expected, "{command}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_message_that_breaks_a_limit_is_refused() {
    let discord = SimulatedDiscord::start();
    let http = client(&discord);
    let channel = id(discord.channel("general"));
    let button = |id: &str| json!({"type": 2, "style": 1, "label": "Go", "custom_id": id});
    let row = |buttons: Vec<_>| json!({"type": 1, "components": buttons});
    let ids = |count: usize| (0..count).map(|n| button(&n.to_string())).collect::<Vec<_>>();
    let nameless = json!({"type": 2, "style": 1, "label": "Go"});
    let link = json!({"type": 2, "style": 5, "label": "Go", "url": "https://example.org"});
    let long = "é".repeat(2000);
    for (body, expected) in [
        (json!({"content": long}), None),
        (json!({"content": format!("{long}é")}), Some(50035)),
        (json!({"content": " "}), Some(50006)),
        (json!({"content": "a", "components": [row(ids(5))]}), None),
        (json!({"content": "a", "components": [row(ids(6))]}), Some(50035)),
        (json!({"content": "a", "components": [row(vec![button("x"), button("x")])]}), Some(50035)),
        (json!({"content": "a", "components": [row(vec![button(&"x".repeat(101))])]}), Some(50035)),
        (json!({"content": "a", "components": [row(vec![nameless])]}), Some(50035)),
        (json!({"content": "a", "components": [row(vec![link])]}), None),
    ] {
        let bytes = body.to_string().into_bytes();
        let sent = http.create_message(channel).payload_json(&bytes).await;
        assert_eq!(sent.is_err().then(|| code(sent)), expected, "{body}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn pings_count_only_what_the_message_allows() {
    let discord = SimulatedDiscord::start();
    let http = client(&discord);
    let sam = discord.person("Sam", &[]);
    let channel = discord.channel("general");
    let text = format!("@everyone <@{}> <@&77>", sam.get());
    let send = async |allowed: Option<&AllowedMentions>| {
        let message = http.create_message(id(channel)).content(&text).allowed_mentions(allowed);
        let message = message.await.unwrap().model().await.unwrap();
        discord.message(MessageId::new(message.id.get())).unwrap().pings
    };
    let theirs = format!("<@{}>", sam.get());
    assert_eq!(send(None).await, ["everyone", &theirs, "<@&77>"]);
    assert_eq!(send(Some(&AllowedMentions::default())).await, [""; 0]);
    let only = AllowedMentions { users: vec![user_id(sam)], ..AllowedMentions::default() };
    assert_eq!(send(Some(&only)).await, [theirs]);
}

#[tokio::test(flavor = "multi_thread")]
async fn rate_limits_failures_and_lost_answers() {
    let discord = SimulatedDiscord::start();
    let http = client(&discord);
    let channel = discord.channel("general");
    let send = |text: &'static str| http.create_message(id(channel)).content(text).into_future();
    discord.fail_next("POST", "/messages", Failure::RateLimit { seconds: 0.5 });
    let started = Instant::now();
    send("waited").await.unwrap();
    assert!(started.elapsed() >= Duration::from_millis(450));
    assert_eq!(discord.unexpected(), [""; 0]);

    discord.fail_next("POST", "/messages", Failure::Status(500));
    assert!(send("not sent").await.is_err());
    discord.fail_next("POST", "/messages", Failure::LoseAnswer);
    let was_read = match send("sent").await {
        Ok(response) => response.model().await.is_ok(),
        Err(_) => false,
    };
    assert!(!was_read, "the answer was lost");
    let texts: Vec<_> = discord.written_by_dobby().into_iter().map(|seen| seen.text).collect();
    assert_eq!(texts, ["waited", "sent"]);
    assert_eq!(discord.requests().len(), 4);
}

#[tokio::test(flavor = "multi_thread")]
async fn permissions_follow_discords_order() {
    let discord = SimulatedDiscord::start();
    let role = discord.role("Officer");
    let (sam, robin) = (discord.person("Sam", &[role]), discord.person("Robin", &[]));
    let channel = discord.private_channel("board", &[role]);
    let http = client(&discord);
    http.create_message(id(channel)).content("secret").await.unwrap();
    let sees = |person| !discord.seen_by(person, channel).is_empty();
    assert!(sees(sam) && !sees(robin) && sees(discord.owner()));
    discord.set_visible(channel, sam, false);
    assert!(!sees(sam), "a person's own setting wins over their role");
    discord.set_visible(channel, robin, true);
    assert!(sees(robin));
    discord.set_history(channel, robin, false);
    assert!(sees(robin), "without history, people still see what is posted while they look");
    discord.set_visible(channel, sam, true);
    discord.set_roles(sam, &[]);
    assert!(sees(sam));
    discord.leave(sam);
    assert!(!sees(sam));
}

fn commands() -> Vec<Command> {
    let commands = json!([{
        "name": "probe", "description": "Synthetic", "type": 1, "version": "1",
        "default_member_permissions": null,
        "options": [
            {"type": 3, "name": "text", "description": "Text", "required": true},
            {"type": 6, "name": "person", "description": "Person"},
            {"type": 11, "name": "file", "description": "File"},
        ],
    }]);
    serde_json::from_value(commands).unwrap()
}

fn response(value: serde_json::Value) -> InteractionResponse {
    serde_json::from_value(value).unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_command_with_a_private_answer_that_comes_later() {
    let discord = std::sync::Arc::new(SimulatedDiscord::start());
    let http = client(&discord);
    let (sam, robin) = (discord.person("Sam", &[]), discord.person("Robin", &[]));
    let channel = discord.channel("general");
    let mut shard = connected(&discord).await;
    let application: Id<ApplicationMarker> =
        http.current_user_application().await.unwrap().model().await.unwrap().id;
    let answers = http.interaction(application);
    let guild = Id::new(SimulatedDiscord::GUILD.get());
    let known =
        answers.set_guild_commands(guild, &commands()).await.unwrap().models().await.unwrap();
    assert_eq!(known.len(), 1);

    let file = discord.upload("receipt.png", "image/png", b"synthetic");
    let options = json!({"text": "hi", "person": robin.get().to_string(), "file": file});
    let asked = discord.command(sam, channel, "probe", &options);
    let got = interaction(next(&mut shard).await);
    assert_eq!(got.author_id(), Some(user_id(sam)));
    let Some(InteractionData::ApplicationCommand(data)) = &got.data else { panic!("no command") };
    assert_eq!(data.options.len(), 3);
    let resolved = data.resolved.as_ref().unwrap();
    assert_eq!((resolved.users.len(), resolved.attachments.len()), (1, 1));

    let wait = response(json!({"type": 5, "data": {"flags": 64}}));
    answers.create_response(got.id, &got.token, &wait).await.unwrap();
    assert_eq!(code(answers.create_response(got.id, &got.token, &wait).await), 40060);
    assert_eq!(discord.seen_by(sam, channel)[0].text, "(thinking)");
    let receipt = [Attachment::from_bytes("copy.png".into(), b"synthetic".into(), 0)];
    let done = answers.update_response(&got.token).content(Some("done")).attachments(&receipt);
    done.await.unwrap().model().await.unwrap();
    let seen = blocking({
        let discord = discord.clone();
        move || discord.answer(asked)
    });
    let seen = seen.await;
    assert_eq!((seen.text.as_str(), seen.private_to), ("done", Some(sam)));
    assert_eq!(discord.files(seen.at.message)["copy.png"], b"synthetic");
    assert!(discord.seen_by(robin, channel).is_empty());
    let history = http.channel_messages(id(channel)).await.unwrap().models().await.unwrap();
    assert!(history.is_empty(), "nobody can read a private answer later");

    discord.set_time("2026-12-26T12:16:00Z");
    assert_eq!(code(answers.update_response(&got.token).content(Some("late")).await), 50027);
    let noted = discord.unexpected();
    assert_eq!(noted.len(), 2, "a second answer and a late one: {noted:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_button_opens_a_form_and_the_form_changes_the_message() {
    let discord = SimulatedDiscord::start();
    let http = client(&discord);
    let sam = discord.person("Sam", &[]);
    let channel = discord.channel("general");
    let mut shard = connected(&discord).await;
    let button = json!({"type": 2, "style": 1, "label": "Edit", "custom_id": "card:edit:1"});
    let body = json!({"content": "Post it?", "components": [{"type": 1, "components": [button]}]});
    let bytes = body.to_string().into_bytes();
    let card = http.create_message(id(channel)).payload_json(&bytes).await.unwrap();
    let card = MessageId::new(card.model().await.unwrap().id.get());
    assert!(matches!(next(&mut shard).await, Event::MessageCreate(_)));
    assert_eq!(discord.message(card).unwrap().buttons, ["Edit"]);

    let pressed = discord.press(sam, card, "Edit");
    let got = interaction(next(&mut shard).await);
    assert_eq!(got.message.as_ref().unwrap().id, message_id(card));
    let input = json!({"type": 4, "custom_id": "text", "style": 2, "max_length": 20});
    let upload = json!({"type": 19, "custom_id": "file", "required": false});
    let form = response(json!({"type": 9, "data": {
        "custom_id": "card:save:1", "title": "Edit",
        "components": [
            {"type": 18, "label": "Text", "component": input.clone()},
            {"type": 18, "label": "File", "component": upload},
        ],
    }}));
    let part = |label: &str| json!({"type": 18, "label": label, "component": input});
    let callback = format!("interactions/{}/{}/callback", got.id, got.token);
    for parts in [vec![part("Text"); 6], vec![part(&"x".repeat(46))], vec![part("a"), part("b")]] {
        let bad = json!({"custom_id": "x", "title": "Edit", "components": parts});
        discord.expect_refusal("POST", "/callback", 50035);
        assert_eq!(
            send(&discord, "POST", &callback, &json!({"type": 9, "data": bad})).await,
            50035
        );
    }
    let answers = http.interaction(got.application_id);
    answers.create_response(got.id, &got.token, &form).await.unwrap();
    let sent = discord.fill_in(pressed, &json!({"text": "Better"}));
    let got = interaction(next(&mut shard).await);
    let Some(InteractionData::ModalSubmit(data)) = &got.data else { panic!("no form") };
    assert_eq!((data.custom_id.as_str(), data.components.len()), ("card:save:1", 2));
    assert!(format!("{:?}", data.components).contains("Better"));

    let mut update = response(json!({"type": 7, "data": {"content": "Posted", "components": []}}));
    let poster = Attachment::from_bytes("poster.png".into(), b"synthetic".into(), 3);
    update.data.as_mut().unwrap().attachments = Some(vec![poster]);
    answers.create_response(got.id, &got.token, &update).await.unwrap();
    let seen = discord.answer(sent);
    assert_eq!((seen.at.message, seen.text.as_str()), (card, "Posted"));
    assert_eq!(discord.files(card)["poster.png"], b"synthetic");
    assert!(seen.buttons.is_empty() && seen.is_edited && seen.private_to.is_none());
    assert_eq!(discord.unexpected(), [""; 0]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_press_brings_the_cards_picture_with_an_address_that_works() {
    let discord = SimulatedDiscord::start();
    let http = client(&discord);
    let sam = discord.person("Sam", &[]);
    let channel = discord.channel("board");
    let mut shard = connected(&discord).await;
    let button = json!({"type": 2, "style": 1, "label": "Approve", "custom_id": "card:run:1"});
    let body = json!({"content": "Post it?", "components": [{"type": 1, "components": [button]}]});
    let bytes = body.to_string().into_bytes();
    let poster = [Attachment::from_bytes("poster.png".into(), b"synthetic".into(), 0)];
    let card = http.create_message(id(channel)).attachments(&poster).payload_json(&bytes);
    let card = card.await.unwrap().model().await.unwrap();
    assert!(matches!(next(&mut shard).await, Event::MessageCreate(_)));

    discord.set_time("2026-12-28T12:00:00Z");
    assert_eq!(download(&card.attachments[0].url).await, None, "the first address has ended");
    discord.press(sam, MessageId::new(card.id.get()), "Approve");
    let got = interaction(next(&mut shard).await);
    let picture = &got.message.as_ref().unwrap().attachments[0];
    assert_eq!((picture.id, picture.filename.as_str()), (card.attachments[0].id, "poster.png"));
    assert_eq!(download(&picture.url).await.unwrap(), b"synthetic");
    assert_eq!(discord.unexpected(), [""; 0]);
}
