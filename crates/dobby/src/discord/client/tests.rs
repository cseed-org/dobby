use super::*;
use dobby_core::output::{Button, ButtonId, ButtonStyle, File};
use dobby_testkit::fakes::FakeClock;
use serde_json::{Value, json};
use wiremock::{
    Mock, MockServer, Request, ResponseTemplate,
    matchers::{method, path, query_param, query_param_is_missing},
};

const GUILD: u64 = 9;
const CHANNEL: ChannelId = ChannelId::new(7);
const PERSON: UserId = UserId::new(1);

async fn rest(server: &MockServer) -> Rest {
    let clock = Arc::new(FakeClock::at("2026-01-02T00:00:00Z".parse().unwrap()));
    rest_at(server, clock)
}

fn rest_at(server: &MockServer, clock: Arc<FakeClock>) -> Rest {
    let http = Client::builder()
        .token("synthetic".into())
        .proxy(server.address().to_string(), true)
        .build();
    let origin = Url::parse(&server.uri()).unwrap();
    Rest::new(Arc::new(http), GuildId::new(GUILD), clock, Some(origin)).unwrap()
}

async fn answer(server: &MockServer, verb: &str, address: &str, status: u16, body: Value) {
    Mock::given(method(verb))
        .and(path(format!("/api/v10/{address}")))
        .respond_with(ResponseTemplate::new(status).set_body_json(body))
        .mount(server)
        .await;
}

fn user(id: u64) -> Value {
    json!({
        "id": id.to_string(), "username": "sam", "discriminator": "0", "avatar": null,
        "public_flags": 0,
    })
}

fn message(id: u64, content: &str) -> Value {
    json!({
        "id": id.to_string(), "channel_id": "7", "author": user(1), "content": content, "type": 0,
        "timestamp": "2026-01-01T00:00:00.000000+00:00", "edited_timestamp": null, "tts": false,
        "mention_everyone": false, "mentions": [], "mention_roles": [], "attachments": [],
        "embeds": [], "pinned": false,
    })
}

fn refusal(code: u64) -> Value {
    json!({"code": code, "message": "private words"})
}

fn thread(id: u64, kind: u8, archived_at: &str) -> Value {
    json!({
        "id": id.to_string(), "type": kind, "guild_id": "9", "parent_id": "7", "name": "synthetic",
        "thread_metadata": {
            "archived": true, "auto_archive_duration": 60, "locked": false,
            "archive_timestamp": archived_at,
        },
    })
}

async fn bodies(server: &MockServer, verb: &str) -> Vec<Value> {
    let requests = server.received_requests().await.unwrap();
    let of_kind = requests.iter().filter(|request| request.method.as_str() == verb);
    of_kind.map(|request| serde_json::from_slice(&request.body).unwrap()).collect()
}

#[tokio::test]
async fn a_long_message_goes_out_in_parts_that_ping_nobody() {
    let server = MockServer::start().await;
    answer(&server, "POST", "channels/7/messages", 200, message(100, "")).await;
    let id = ButtonId::new("tasks", "done", "1").unwrap();
    let message = Message::new(format!("@everyone {}", "word ".repeat(700))).button(Button::new(
        id,
        "Done",
        ButtonStyle::Success,
    ));
    let rest = rest(&server).await;
    let last = rest.send(Destination::Channel(CHANNEL), &message).await.unwrap();
    assert_eq!(last, MessageRef { channel: CHANNEL, message: MessageId::new(100) });
    let sent = bodies(&server, "POST").await;
    assert_eq!(sent.len(), 2);
    for part in &sent {
        assert_eq!(part["allowed_mentions"]["parse"], json!([]));
    }
    assert_eq!(sent[1]["components"][0]["components"][0]["custom_id"], "tasks:done:1");

    let place = MessageRef { channel: CHANNEL, message: MessageId::new(100) };
    let refused = rest.edit(place, &message).await.unwrap_err();
    assert_eq!(refused.kind(), ErrorKind::InvalidInput);
}

#[tokio::test]
async fn a_message_that_stops_halfway_may_have_had_an_effect() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200).set_body_json(message(100, "")))
        .up_to_n_times(1)
        .mount(&server)
        .await;
    answer(&server, "POST", "channels/7/messages", 403, refusal(50_013)).await;
    let rest = rest(&server).await;
    let to = Destination::Channel(CHANNEL);
    let error = rest.send(to, &Message::new("word ".repeat(700))).await.unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Unsure);
    let error = rest.send(to, &Message::new("short")).await.unwrap_err();
    assert_eq!(error.kind(), ErrorKind::NotAllowed);
    assert!(!error.to_string().contains("private words"), "{error}");
}

#[tokio::test]
async fn closed_dms_are_noticed_and_a_dm_is_opened_once() {
    let server = MockServer::start().await;
    answer(&server, "POST", "users/@me/channels", 200, json!({"id": "70", "type": 1})).await;
    answer(&server, "POST", "channels/70/messages", 403, refusal(50_007)).await;
    let rest = rest(&server).await;
    for _ in 0..2 {
        let to = Destination::Person(PERSON);
        let error = rest.send(to, &Message::new("hi")).await.unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Unreachable);
    }
    assert_eq!(server.received_requests().await.unwrap().len(), 3);
}

#[tokio::test]
async fn what_is_gone_is_none_and_what_fails_is_an_error() {
    let server = MockServer::start().await;
    answer(&server, "GET", "guilds/9/members/1", 404, refusal(10_007)).await;
    answer(&server, "GET", "guilds/9/members/2", 500, refusal(0)).await;
    answer(&server, "GET", "channels/7/messages/3", 404, refusal(10_008)).await;
    answer(&server, "GET", "channels/7/messages/4", 403, refusal(50_001)).await;
    // The whole channel is gone.
    answer(&server, "GET", "channels/8/messages/3", 404, refusal(10_003)).await;
    let rest = rest(&server).await;
    let at = |id| MessageRef { channel: CHANNEL, message: MessageId::new(id) };
    assert_eq!(rest.member(PERSON).await.unwrap(), None);
    let error = rest.member(UserId::new(2)).await.unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Unavailable);
    assert_eq!(rest.message(at(3)).await.unwrap(), None);
    let elsewhere = MessageRef { channel: ChannelId::new(8), message: MessageId::new(3) };
    assert_eq!(rest.message(elsewhere).await.unwrap(), None);
    assert_eq!(rest.message(at(4)).await.unwrap_err().kind(), ErrorKind::NotAllowed);
    assert!(rest.member(UserId::new(0)).await.is_err(), "Discord has no such ID");
}

#[tokio::test]
async fn messages_come_oldest_first_with_their_place() {
    let server = MockServer::start().await;
    answer(&server, "GET", "users/@me", 200, {
        let mut me = user(999);
        me["mfa_enabled"] = json!(false);
        me
    })
    .await;
    let mut own = thread(30, 11, "2026-01-01T00:00:00+00:00");
    own["owner_id"] = json!("999");
    answer(&server, "GET", "channels/30", 200, own).await;
    let mut mention = message(5, "hi Dobby");
    mention["mentions"] = json!([user(999)]);
    mention["edited_timestamp"] = json!("2026-01-01T00:00:01.500000+00:00");
    let page = json!([mention, message(4, "first")]);
    Mock::given(method("GET"))
        .and(path("/api/v10/channels/30/messages"))
        .and(query_param("after", "3"))
        .respond_with(ResponseTemplate::new(200).set_body_json(page))
        .mount(&server)
        .await;
    let rest = rest(&server).await;
    let range = MessageRange::After(MessageId::new(3));
    let messages = rest.messages(ChannelId::new(30), range).await.unwrap();
    let ids: Vec<_> = messages.iter().map(|message| message.at.message.get()).collect();
    assert_eq!(ids, [4, 5]);
    assert!(messages[1].mentions_dobby && !messages[0].mentions_dobby);
    assert!(messages.iter().all(|message| message.in_dobbys_thread), "Dobby started it");
    assert_eq!((messages[0].parent, messages[0].guild), (Some(CHANNEL), Some(GuildId::new(GUILD))));
    assert_eq!(messages[1].edited_at.unwrap().as_millisecond() % 10_000, 1_500);
}

/// A server where everyone reads channel 7, and nobody but officers (role 20) channel 8.
async fn server_with_channels(server: &MockServer) {
    let read = (1_u64 << 10 | 1 << 16).to_string();
    let role = |id: &str| {
        json!({
            "id": id, "name": "synthetic", "permissions": read, "color": 0,
            "colors": {"primary_color": 0}, "hoist": false, "managed": false, "mentionable": false,
            "position": 1, "flags": 0,
        })
    };
    let guild = json!({
        "id": "9", "owner_id": "8", "name": "synthetic", "roles": [role("9"), role("20")],
        "afk_timeout": 300, "default_message_notifications": 0, "emojis": [], "stickers": [],
        "explicit_content_filter": 0, "features": [], "mfa_level": 0, "nsfw_level": 0,
        "preferred_locale": "en-US", "premium_progress_bar_enabled": false, "premium_tier": 0,
        "system_channel_flags": 0, "verification_level": 0,
    });
    answer(server, "GET", "guilds/9", 200, guild).await;
    let closed = json!([
        {"id": "9", "type": 0, "allow": "0", "deny": read},
        {"id": "20", "type": 0, "allow": read, "deny": "0"},
    ]);
    let channels = json!([
        {"id": "7", "type": 0, "name": "general", "parent_id": "6", "permission_overwrites": []},
        {"id": "8", "type": 0, "name": "officers", "permission_overwrites": closed},
        {"id": "6", "type": 4, "name": "club", "permission_overwrites": []},
    ]);
    answer(server, "GET", "guilds/9/channels", 200, channels).await;
    let member = |roles: Value| {
        json!({
            "user": user(1), "roles": roles, "deaf": false, "mute": false, "flags": 0,
            "joined_at": "2026-01-01T00:00:00.000000+00:00", "nick": "Sam",
        })
    };
    answer(server, "GET", "guilds/9/members/1", 200, member(json!([]))).await;
    answer(server, "GET", "guilds/9/members/2", 200, member(json!(["20"]))).await;
    answer(server, "GET", "guilds/9/members/3", 404, refusal(10_007)).await;
    // A public thread, and a private one with person 1 in it. The last one is gone.
    answer(server, "GET", "channels/30", 200, thread(30, 11, "2026-01-01T00:00:00+00:00")).await;
    answer(server, "GET", "channels/31", 200, thread(31, 12, "2026-01-01T00:00:00+00:00")).await;
    let joined = json!({
        "id": "31", "user_id": "1", "flags": 0, "join_timestamp": "2026-01-01T00:00:00+00:00",
    });
    answer(server, "GET", "channels/31/thread-members/1", 200, joined).await;
    answer(server, "GET", "channels/31/thread-members/2", 404, refusal(10_013)).await;
    answer(server, "GET", "channels/32", 404, refusal(10_003)).await;
    answer(server, "GET", "channels/5", 404, refusal(10_003)).await;
}

#[tokio::test]
async fn people_see_what_discord_lets_them_see_now() {
    let server = MockServer::start().await;
    server_with_channels(&server).await;
    let rest = rest(&server).await;
    let among = [7, 8, 30, 31, 32].map(|id| ChannelPlace {
        id: ChannelId::new(id),
        // Dobby may remember it wrong. It must not matter.
        parent: Some(CHANNEL),
    });
    for (person, seen) in [(1, &[7, 30, 31][..]), (2, &[7, 8, 30]), (3, &[])] {
        let visible = rest.visible_channels(UserId::new(person), &among).await.unwrap();
        assert_eq!(visible.iter().map(ChannelId::get).collect::<Vec<_>>(), seen, "{person}");
    }
    for (audience, seen) in
        [(8, &[7, 8, 30][..]), (7, &[7, 30]), (30, &[7, 30]), (31, &[]), (5, &[])]
    {
        let visible = rest.visible_to_all_of(ChannelId::new(audience), &among).await.unwrap();
        assert_eq!(visible.iter().map(ChannelId::get).collect::<Vec<_>>(), seen, "{audience}");
    }
}

#[tokio::test]
async fn a_failed_check_shows_nothing() {
    let server = MockServer::start().await;
    answer(&server, "GET", "guilds/9", 500, refusal(0)).await;
    let place = [ChannelPlace { id: CHANNEL, parent: None }];
    let rest = rest(&server).await;
    assert!(rest.visible_channels(PERSON, &place).await.is_err());
    assert!(rest.visible_to_all_of(CHANNEL, &place).await.is_err());
}

#[tokio::test]
async fn the_list_of_channels_has_names_and_categories() {
    let server = MockServer::start().await;
    server_with_channels(&server).await;
    let channels = rest(&server).await.channels().await.unwrap();
    let shown: Vec<_> = channels
        .iter()
        .map(|channel| (channel.name.expose(), channel.category.as_ref().map(|name| name.expose())))
        .collect();
    assert_eq!(shown, [("general", Some("club")), ("officers", None)]);
}

#[tokio::test]
async fn threads_are_listed_page_by_page_until_they_are_too_old() {
    let server = MockServer::start().await;
    let text = json!({"id": "7", "type": 0, "guild_id": "9", "permission_overwrites": []});
    answer(&server, "GET", "channels/7", 200, text).await;
    let mut open = thread(30, 11, "2026-01-09T00:00:00+00:00");
    let mut elsewhere = open.clone();
    elsewhere["id"] = json!("39");
    elsewhere["parent_id"] = json!("8");
    open["thread_metadata"]["archived"] = json!(false);
    let active = json!({"threads": [open, elsewhere], "members": []});
    answer(&server, "GET", "guilds/9/threads/active", 200, active).await;
    let page = |threads: Value, more| {
        ResponseTemplate::new(200)
            .set_body_json(json!({"threads": threads, "members": [], "has_more": more}))
    };
    let archived =
        || Mock::given(method("GET")).and(path("/api/v10/channels/7/threads/archived/public"));
    let first = json!([thread(31, 11, "2026-01-08T00:00:00+00:00")]);
    archived()
        .and(query_param_is_missing("before"))
        .respond_with(page(first, true))
        .mount(&server)
        .await;
    // The second page has one that is new enough and one that is not, so there is no third.
    let mut own = thread(32, 11, "2026-01-07T00:00:00+00:00");
    own["owner_id"] = json!("999");
    let mut me = user(999);
    me["mfa_enabled"] = json!(false);
    answer(&server, "GET", "users/@me", 200, me).await;
    let second = json!([own, thread(33, 11, "2026-01-01T00:00:00+00:00"),]);
    archived()
        .and(|request: &Request| request.url.query_pairs().any(|(name, _)| name == "before"))
        .respond_with(page(second, true))
        .expect(1)
        .mount(&server)
        .await;
    // Dobby doesn't manage threads, so it gets only the private ones it is in.
    answer(&server, "GET", "channels/7/threads/archived/private", 403, refusal(50_013)).await;
    let joined = json!({
        "threads": [
            thread(34, 12, "2026-01-01T00:00:00+00:00"),
            thread(35, 12, "2026-01-08T00:00:00+00:00"),
        ],
        "members": [], "has_more": false,
    });
    answer(&server, "GET", "channels/7/users/@me/threads/archived/private", 200, joined).await;

    let since = "2026-01-05T00:00:00Z".parse().unwrap();
    let threads = rest(&server).await.threads(CHANNEL, since).await.unwrap();
    let ids: Vec<_> = threads.iter().map(|thread| thread.place.id.get()).collect();
    assert_eq!(ids, [30, 31, 32, 35]);
    assert!(threads.iter().all(|thread| thread.place.parent == Some(CHANNEL)));
    let own: Vec<_> = threads.iter().filter(|thread| thread.is_dobbys).collect();
    assert!(own.len() == 1 && own[0].place.id.get() == 32);
}

#[tokio::test]
async fn files_come_only_from_discord() {
    let server = MockServer::start().await;
    Mock::given(path("/receipt.pdf"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(*b"synthetic"))
        .mount(&server)
        .await;
    let rest = rest(&server).await;
    let file = |url: &str, bytes| Attachment {
        name: "receipt.pdf".into(),
        url: url.into(),
        content_type: None,
        bytes,
    };
    let here = format!("{}/receipt.pdf", server.uri());
    assert_eq!(rest.download(&file(&here, 9), 100).await.unwrap(), b"synthetic");
    assert!(rest.download(&file(&here, 9), 5).await.is_err());
    // The size that was announced is wrong.
    assert!(rest.download(&file(&here, 1), 5).await.is_err());
    for url in ["https://evil.example/receipt.pdf", "http://cdn.discordapp.com/a", "file:///a", "a"]
    {
        assert!(rest.download(&file(url, 1), 100).await.is_err(), "{url}");
    }
}

#[tokio::test]
async fn an_empty_page_is_told_apart_from_a_history_dobby_may_not_read() {
    let server = MockServer::start().await;
    server_with_channels(&server).await;
    // Here Dobby is person 1, who reads channel 7 and is no officer.
    let mut me = user(1);
    me["mfa_enabled"] = json!(false);
    answer(&server, "GET", "users/@me", 200, me).await;
    for id in ["7", "8"] {
        let channel = json!({"id": id, "type": 0, "guild_id": "9", "permission_overwrites": []});
        answer(&server, "GET", &format!("channels/{id}"), 200, channel).await;
        answer(&server, "GET", &format!("channels/{id}/messages"), 200, json!([])).await;
    }
    let clock = Arc::new(FakeClock::at("2026-01-02T00:00:00Z".parse().unwrap()));
    let rest = rest_at(&server, clock.clone());
    let read = async |id| rest.messages(ChannelId::new(id), MessageRange::Latest).await;
    let asked = async || {
        let requests = server.received_requests().await.unwrap();
        requests.iter().filter(|request| request.url.path().ends_with("/members/1")).count()
    };
    assert!(read(7).await.unwrap().is_empty() && read(7).await.unwrap().is_empty());
    assert_eq!(asked().await, 1, "Dobby's own access is kept for a minute");
    assert_eq!(read(8).await.unwrap_err().kind(), ErrorKind::NotAllowed);
    assert_eq!(read(8).await.unwrap_err().kind(), ErrorKind::NotAllowed);
    assert_eq!(asked().await, 3, "a no is asked for again each time");
    clock.advance(SignedDuration::from_mins(1));
    assert!(read(7).await.unwrap().is_empty());
    assert_eq!(asked().await, 4);
    // A person's access is never kept, not even that of Dobby's own account.
    let place = [ChannelPlace { id: CHANNEL, parent: None }];
    for _ in 0..2 {
        assert!(!rest.visible_channels(PERSON, &place).await.unwrap().is_empty());
    }
    assert_eq!(asked().await, 6);
}

#[tokio::test]
async fn what_discord_wrote_itself_stays_in_the_page_and_is_marked() {
    let server = MockServer::start().await;
    let mut me = user(999);
    me["mfa_enabled"] = json!(false);
    answer(&server, "GET", "users/@me", 200, me).await;
    answer(&server, "GET", "channels/7", 200, json!({"id": "7", "type": 0, "guild_id": "9"})).await;
    let of_kind = |id, kind| {
        let mut message = message(id, "");
        message["type"] = json!(kind);
        message
    };
    // Newest first: a slash command's answer, a reply, someone who joined, and a plain message.
    let page = json!([of_kind(6, 20), of_kind(5, 19), of_kind(4, 7), of_kind(3, 0)]);
    answer(&server, "GET", "channels/7/messages", 200, page).await;
    let messages = rest(&server).await.messages(CHANNEL, MessageRange::Latest).await.unwrap();
    let marks: Vec<_> =
        messages.iter().map(|message| (message.at.message.get(), message.is_system)).collect();
    assert_eq!(marks, [(3, false), (4, true), (5, false), (6, false)]);
}

#[tokio::test]
async fn many_threads_are_all_checked() {
    let server = MockServer::start().await;
    server_with_channels(&server).await;
    for id in 40..70 {
        let thread = thread(id, 11, "2026-01-01T00:00:00+00:00");
        answer(&server, "GET", &format!("channels/{id}"), 200, thread).await;
    }
    let among: Vec<_> =
        (40..70).map(|id| ChannelPlace { id: ChannelId::new(id), parent: None }).collect();
    let rest = rest(&server).await;
    assert_eq!(rest.visible_channels(PERSON, &among).await.unwrap().iter().count(), 30);
    // One that can't be checked fails the whole answer; it isn't quietly left out.
    answer(&server, "GET", "channels/70", 500, refusal(0)).await;
    let broken = ChannelPlace { id: ChannelId::new(70), parent: None };
    let among: Vec<_> = among.into_iter().chain([broken]).collect();
    assert!(rest.visible_channels(PERSON, &among).await.is_err());
}

#[tokio::test]
async fn a_time_out_counts_while_it_lasts() {
    let server = MockServer::start().await;
    server_with_channels(&server).await;
    let voice = json!([
        {"id": "7", "type": 0, "permission_overwrites": []},
        {"id": "10", "type": 2, "permission_overwrites": [
            {"id": "9", "type": 0, "allow": (1_u64 << 20).to_string(), "deny": "0"},
        ]},
    ]);
    // In place of the channels above.
    Mock::given(path("/api/v10/guilds/9/channels"))
        .respond_with(ResponseTemplate::new(200).set_body_json(voice))
        .with_priority(1)
        .mount(&server)
        .await;
    let rest = rest(&server).await;
    let among = [7, 10].map(|id| ChannelPlace { id: ChannelId::new(id), parent: None });
    // It is the second of January at midnight.
    for (person, until, seen) in [(4, "2026-01-02T00:00:01", 1), (5, "2026-01-01T23:59:59", 2)] {
        let member = json!({
            "user": user(person), "roles": [], "deaf": false, "mute": false, "flags": 0,
            "joined_at": "2026-01-01T00:00:00.000000+00:00",
            "communication_disabled_until": format!("{until}.000000+00:00"),
        });
        answer(&server, "GET", &format!("guilds/9/members/{person}"), 200, member).await;
        let visible = rest.visible_channels(UserId::new(person), &among).await.unwrap();
        assert_eq!(visible.iter().count(), seen, "{until}");
    }
}

#[tokio::test]
async fn a_channel_that_became_an_announcement_channel_gets_the_right_threads() {
    let server = MockServer::start().await;
    let channel = |kind| json!({"id": "7", "type": kind, "guild_id": "9"});
    Mock::given(path("/api/v10/channels/7"))
        .respond_with(ResponseTemplate::new(200).set_body_json(channel(0)))
        .up_to_n_times(1)
        .mount(&server)
        .await;
    answer(&server, "GET", "channels/7", 200, channel(5)).await;
    let started = thread(30, 10, "2026-01-01T00:00:00+00:00");
    answer(&server, "POST", "channels/7/threads", 201, started).await;
    let rest = rest(&server).await;
    assert_eq!(rest.known(CHANNEL).await.unwrap().kind, ChannelType::GuildText);
    rest.create_thread(CHANNEL, "synthetic").await.unwrap();
    assert_eq!(bodies(&server, "POST").await[0]["type"], 10);
}

#[tokio::test]
async fn a_file_is_uploaded_with_the_last_part_and_an_edit_keeps_it() {
    let server = MockServer::start().await;
    answer(&server, "POST", "channels/7/messages", 200, message(100, "")).await;
    answer(&server, "PATCH", "channels/7/messages/100", 200, message(100, "")).await;
    let rest = rest(&server).await;
    let card = Message::new("The post").apart().append(Message::new("Shall I?"));
    let card = card.file(File::new("poster.jpg", *b"synthetic bytes"));
    let sent = rest.send(Destination::Channel(CHANNEL), &card).await.unwrap();
    rest.edit(sent, &Message::new("Posted.")).await.unwrap();
    let requests = server.received_requests().await.unwrap();
    let bodies: Vec<_> =
        requests.iter().map(|request| String::from_utf8_lossy(&request.body)).collect();
    assert!(bodies[0].contains("The post") && !bodies[0].contains("synthetic bytes"));
    for expected in ["Shall I?", "poster.jpg", "synthetic bytes", "allowed_mentions"] {
        assert!(bodies[1].contains(expected), "{expected}");
    }
    // Discord keeps the files that an edit doesn't mention.
    assert!(bodies[2].contains("Posted.") && !bodies[2].contains("attachments"));
}

#[tokio::test]
async fn a_channel_is_for_officers_only_if_everyone_who_sees_it_is_one() {
    let server = MockServer::start().await;
    server_with_channels(&server).await;
    let member = |id, roles: Value, is_bot: bool| {
        let mut user = user(id);
        user["bot"] = json!(is_bot);
        json!({
            "user": user, "roles": roles, "deaf": false, "mute": false, "flags": 0,
            "joined_at": "2026-01-01T00:00:00.000000+00:00",
        })
    };
    // Channel 8 is for role 20. The owner, person 8, sees it too and has the role only later.
    let without_role = ResponseTemplate::new(200).set_body_json(member(8, json!([]), false));
    Mock::given(path("/api/v10/guilds/9/members/8"))
        .respond_with(without_role)
        .up_to_n_times(1)
        .mount(&server)
        .await;
    let owner = member(8, json!(["20"]), false);
    answer(&server, "GET", "guilds/9/members/8", 200, owner).await;
    let rest = rest(&server).await;
    let officers = [RoleId::new(20)].into();
    let only = async |id| rest.seen_only_by(ChannelId::new(id), &officers).await.unwrap();
    assert!(!only(8).await, "the owner is no officer");
    assert!(only(8).await);
    // Open to all, a thread of that, a private thread, and one that is gone.
    for id in [7, 30, 31, 32] {
        assert!(!only(id).await, "{id}");
    }
    let nobody = rest.seen_only_by(ChannelId::new(8), &[].into()).await.unwrap();
    assert!(!nobody, "without officer roles in the settings, nothing is certain");

    // The other way round: whether the role is enough to read there.
    let enough = async |id, roles: &[u64]| {
        let roles = roles.iter().map(|role| RoleId::new(*role)).collect();
        rest.roles_can_read(ChannelId::new(id), &roles).await.unwrap()
    };
    assert!(enough(8, &[20]).await && enough(7, &[20]).await && enough(30, &[20]).await);
    // Another role that isn't let in, one that is gone, none, a private thread, and what is gone.
    for (id, roles) in [(8, &[20, 9][..]), (7, &[404]), (7, &[]), (31, &[20]), (32, &[20])] {
        assert!(!enough(id, roles).await, "{id} {roles:?}");
    }

    // A bot that a rule lets in is no person; someone else is.
    for (id, is_bot) in [(60, true), (61, false)] {
        answer(
            &server,
            "GET",
            &format!("guilds/9/members/{id}"),
            200,
            member(id, json!([]), is_bot),
        )
        .await;
        let view = (1_u64 << 10).to_string();
        let rules = json!([
            {"id": "9", "type": 0, "allow": "0", "deny": view},
            {"id": id.to_string(), "type": 1, "allow": view, "deny": "0"},
        ]);
        let channels = json!([{"id": "8", "type": 0, "permission_overwrites": rules}]);
        Mock::given(path("/api/v10/guilds/9/channels"))
            .respond_with(ResponseTemplate::new(200).set_body_json(channels))
            .with_priority(1)
            .up_to_n_times(1)
            .mount(&server)
            .await;
        assert_eq!(only(8).await, is_bot, "{id}");
    }
}

#[tokio::test]
async fn a_message_has_one_thread_with_its_own_id() {
    let server = MockServer::start().await;
    let open = |id| thread(id, 11, "2026-01-01T00:00:00+00:00");
    answer(&server, "POST", "channels/7/messages/30/threads", 201, open(30)).await;
    // It has one already, the answer got lost, and Dobby may not.
    answer(&server, "POST", "channels/7/messages/31/threads", 400, refusal(160_004)).await;
    answer(&server, "GET", "channels/31", 200, open(31)).await;
    answer(&server, "POST", "channels/7/messages/32/threads", 502, json!({})).await;
    answer(&server, "GET", "channels/32", 200, open(32)).await;
    answer(&server, "POST", "channels/7/messages/33/threads", 403, refusal(50_013)).await;
    answer(&server, "GET", "channels/33", 404, refusal(10_003)).await;
    let rest = rest(&server).await;
    let on = async |id| {
        let message = MessageRef { channel: CHANNEL, message: MessageId::new(id) };
        rest.thread_on(message, &"Sam".repeat(40)).await
    };
    for id in [30, 31, 32] {
        assert_eq!(on(id).await.unwrap(), ChannelId::new(id));
    }
    assert_eq!(on(33).await.unwrap_err().kind(), ErrorKind::NotAllowed);
    let body = &bodies(&server, "POST").await[0];
    assert_eq!(body["name"].as_str().unwrap().chars().count(), 100);
    assert_eq!(body["auto_archive_duration"], 1440);
}

/// So an answer may move from a channel into a thread there.
#[tokio::test]
async fn a_public_thread_has_the_readers_of_its_channel() {
    let server = MockServer::start().await;
    server_with_channels(&server).await;
    let mut closed = thread(38, 11, "2026-01-01T00:00:00+00:00");
    closed["parent_id"] = json!("8");
    answer(&server, "GET", "channels/38", 200, closed).await;
    let rest = rest(&server).await;
    let among = [7, 8, 30, 38].map(|id| ChannelPlace { id: ChannelId::new(id), parent: None });
    for (channel, thread) in [(7, 30), (8, 38)] {
        let [channel, thread] = [channel, thread].map(ChannelId::new);
        let from_channel = rest.visible_to_all_of(channel, &among).await.unwrap();
        let from_thread = rest.visible_to_all_of(thread, &among).await.unwrap();
        assert!(from_channel.iter().eq(from_thread.iter()));
        for person in [1, 2] {
            let seen = rest.visible_channels(UserId::new(person), &among).await.unwrap();
            let sees = |id| seen.iter().any(|known| known == id);
            assert_eq!(sees(channel), sees(thread), "{person}");
        }
    }
}
