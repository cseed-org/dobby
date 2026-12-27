//! What every implementation of a port must do. Run each check on the fake and on the real client
//! in front of a mock server, so the fake cannot drift from the truth. The client's own tests add
//! what only HTTP can show: timeouts, 429, 303, broken JSON and expired tokens.

use dobby_app::connectors::actions;
use dobby_core::{
    ErrorKind, Hidden,
    ids::{ChannelId, MessageId, UserId},
    output::Message,
    ports::{
        Connectors, Dashboard, Discord, Model, Transcriber,
        connectors::{ConnectionStatus, ConnectorCall, Service},
        dashboard::{FieldChange, NewEvent, NewNote, NewRequest, NoteTarget, RequestKind},
        discord::{ChannelPlace, Destination, MessageRange, MessageRef, PostedMessage, ThreadInfo},
        model::{ModelMessage, ModelRequest, OutputFormat, ToolDefinition},
    },
    redaction::RedactedText,
};
use jiff::Timestamp;
use serde_json::{Value, json};

/// `closed` is someone who does not accept DMs, `stranger` someone outside the server.
pub async fn discord(port: &dyn Discord, channel: ChannelId, closed: UserId, stranger: UserId) {
    let to = Destination::Channel(channel);
    let first = port.send(to, &Message::new("one")).await.unwrap();
    assert_eq!(first.channel, channel);
    port.edit(first, &Message::new("two")).await.unwrap();
    assert_eq!(port.message(first).await.unwrap().unwrap().content.expose(), "two");
    let long = Message::new("word ".repeat(1000));
    assert_eq!(port.edit(first, &long).await.unwrap_err().kind(), ErrorKind::InvalidInput);
    let last = port.send(to, &long).await.unwrap();

    let texts = |messages: Vec<PostedMessage>| -> Vec<_> {
        messages.into_iter().map(|message| message.content.into_exposed()).collect()
    };
    let after = texts(port.messages(channel, MessageRange::After(first.message)).await.unwrap());
    assert_eq!(after.len(), 3, "a long message is sent whole, as several");
    assert_eq!(after.concat().matches("word").count(), 1000);
    let before = texts(port.messages(channel, MessageRange::Before(last.message)).await.unwrap());
    assert_eq!((before.len(), before[0].as_str()), (3, "two"));
    assert_eq!(texts(port.messages(channel, MessageRange::Latest).await.unwrap()).len(), 4);
    let gone = MessageRef { message: MessageId::new(1), ..first };
    assert_eq!(port.message(gone).await.unwrap(), None);

    let refused = port.send(Destination::Person(closed), &Message::new("hi")).await.unwrap_err();
    assert_eq!(refused.kind(), ErrorKind::Unreachable);
    assert_eq!(port.member(stranger).await.unwrap(), None);
    let place = [ChannelPlace { id: channel, parent: None }];
    assert!(port.visible_channels(stranger, &place).await.unwrap().is_empty());
    assert!(port.visible_channels(closed, &[]).await.unwrap().is_empty());

    let thread = port.create_thread(channel, "Synthetic thread").await.unwrap();
    assert_ne!(thread, channel);
    port.send(Destination::Channel(thread), &Message::new("hi")).await.unwrap();
    let place = ChannelPlace { id: thread, parent: Some(channel) };
    let known = [ThreadInfo { place, is_dobbys: true }];
    let latest = port.messages(thread, MessageRange::Latest).await.unwrap();
    assert!(latest.iter().all(|message| message.in_dobbys_thread) && latest.len() == 1);
    assert_eq!(port.threads(channel, Timestamp::MAX).await.unwrap(), known, "it is open");
    assert_eq!(port.threads(thread, Timestamp::UNIX_EPOCH).await.unwrap(), []);
    port.archive_thread(thread).await.unwrap();
    assert_eq!(port.threads(channel, Timestamp::UNIX_EPOCH).await.unwrap(), known);
}

/// The model first answers "pong", then calls the tool `lookup`, then stops at its limit, and then is
/// down.
pub async fn model(port: &dyn Model) {
    let request = ModelRequest {
        messages: vec![ModelMessage::User(RedactedText::fixed("ping"))],
        output: OutputFormat::Text,
        max_tokens: 16,
    };
    let reply = port.complete(&request).await.unwrap();
    assert_eq!((reply.text.as_str(), reply.cut_off), ("pong", false));
    assert!(port.ready().is_ok());
    let tool = ToolDefinition { name: "lookup", description: "Looks up", parameters: json!({}) };
    let with_tools = ModelRequest { output: OutputFormat::Tools(vec![tool]), ..request.clone() };
    let reply = port.complete(&with_tools).await.unwrap();
    assert_eq!(reply.tool_calls.len(), 1);
    assert_eq!(reply.tool_calls[0].name, "lookup");
    assert!(serde_json::from_str::<Value>(reply.tool_calls[0].arguments.as_str()).is_ok());
    assert!(port.complete(&request).await.unwrap().cut_off);
    assert_eq!(port.complete(&request).await.unwrap_err().kind(), ErrorKind::Unavailable);
}

/// Notion is connected, LinkedIn's sign-in expired and Luma is not connected. The first call works.
/// The answer to the second, which changes something, gets lost.
pub async fn connectors(port: &dyn Connectors) {
    assert_eq!(port.status(Service::Notion).await.unwrap(), ConnectionStatus::Connected);
    assert_eq!(port.status(Service::Luma).await.unwrap(), ConnectionStatus::NotConnected);
    assert_eq!(port.status(Service::LinkedIn).await.unwrap(), ConnectionStatus::Expired);
    let call =
        |service, action| ConnectorCall { service, action, arguments: json!({"query": "picnic"}) };
    assert!(port.call(&call(Service::Notion, actions::notion::SEARCH)).await.is_ok());
    let lost = port.call(&call(Service::Notion, actions::notion::CREATE_PAGE)).await.unwrap_err();
    assert!(!lost.kind().had_no_effect(), "it may have happened");
    for (service, action) in [
        (Service::Luma, actions::luma::EVENTS),
        (Service::Luma, actions::luma::INVITE),
        (Service::LinkedIn, actions::linkedin::POST),
    ] {
        let refused = port.call(&call(service, action)).await.unwrap_err();
        assert_eq!(refused.kind(), ErrorKind::NotConfigured, "{action}");
    }
    // Neither an unknown action nor one of another service.
    for action in ["NOTION_DELETE_BLOCK", actions::linkedin::POST] {
        let refused = port.call(&call(Service::Notion, action)).await.unwrap_err();
        assert_eq!(refused.kind(), ErrorKind::NotFound, "{action}");
    }
}

/// `event` exists, and its `field` has the value `old`; `stranger` has no dashboard account.
pub async fn dashboard(
    port: &dyn Dashboard,
    officer: UserId,
    stranger: UserId,
    event: &str,
    (field, old): (&str, Value),
) {
    assert!(port.officers().await.unwrap().iter().any(|known| known.discord == Some(officer)));
    assert_eq!(port.event(officer, event).await.unwrap().unwrap().event.id, event);
    assert_eq!(port.event(officer, "no-such-event").await.unwrap(), None);

    let change = FieldChange {
        target: NoteTarget::Event(event.into()),
        field: field.into(),
        old: Hidden(old),
        new: Hidden(json!("Synthetic value")),
    };
    port.change_field(officer, &change).await.unwrap();
    let overtaken = port.change_field(officer, &change).await.unwrap_err();
    assert_eq!(overtaken.kind(), ErrorKind::Conflict, "the old value is no longer there");

    let new_event = NewEvent {
        key: "contract-0".into(),
        title: "Synthetic picnic".into(),
        starts_at: Timestamp::UNIX_EPOCH,
        ends_at: None,
        venue: None,
    };
    let first = port.create_event(officer, &new_event).await.unwrap();
    assert_eq!(first, port.create_event(officer, &new_event).await.unwrap());
    port.projects(officer).await.unwrap();

    let request = NewRequest {
        key: "contract-1".into(),
        kind: RequestKind::Design,
        event: Some(event.into()),
        fields: Hidden(json!({"title": "Synthetic poster"})),
    };
    let first = port.submit_request(officer, &request).await.unwrap();
    let again = port.submit_request(officer, &request).await.unwrap();
    assert_eq!(first, again, "a repeated key makes no second request");
    let mine = port.requests(officer).await.unwrap();
    assert_eq!(mine.iter().filter(|known| known.id == first.id).count(), 1);

    let note = NewNote {
        key: "contract-2".into(),
        target: NoteTarget::Event(event.into()),
        markdown: "Synthetic note".into(),
    };
    port.add_note(officer, &note).await.unwrap();
    port.add_note(officer, &note).await.unwrap();

    let refusals = [
        port.event(stranger, event).await.unwrap_err(),
        port.add_note(stranger, &note).await.unwrap_err(),
        port.submit_request(stranger, &request).await.unwrap_err(),
        port.change_field(stranger, &change).await.unwrap_err(),
        port.create_event(stranger, &new_event).await.unwrap_err(),
    ];
    for refused in refusals {
        assert_eq!(refused.kind(), ErrorKind::NotAllowed);
    }
}

/// Silence is accepted and makes no text.
pub async fn transcriber(port: &dyn Transcriber) {
    let mut session = port.start().await.unwrap();
    session.push(&[0; 16_000]).await.unwrap();
    assert_eq!(session.finish().await.unwrap(), []);
}
