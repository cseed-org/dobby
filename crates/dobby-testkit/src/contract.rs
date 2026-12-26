//! What every implementation of a port must do. Run each check on the fake and on the real client
//! in front of a mock server, so the fake cannot drift from the truth. The client's own tests add
//! what only HTTP can show: timeouts, 429, 303, broken JSON and expired tokens.

use dobby_core::{
    ErrorKind,
    ids::{ChannelId, UserId},
    output::Message,
    ports::{
        Dashboard, Discord, Transcriber,
        dashboard::{NewNote, NewRequest, NoteTarget, RequestKind},
        discord::Destination,
    },
};
use serde_json::json;

/// `closed` is someone who does not accept DMs, `stranger` someone outside the server.
pub async fn discord(port: &dyn Discord, channel: ChannelId, closed: UserId, stranger: UserId) {
    let sent = port.send(Destination::Channel(channel), &Message::new("one")).await.unwrap();
    assert_eq!(sent.channel, channel);
    port.edit(sent, &Message::new("two")).await.unwrap();
    let refused = port.send(Destination::Person(closed), &Message::new("hi")).await.unwrap_err();
    assert_eq!(refused.kind(), ErrorKind::Unreachable);
    assert_eq!(port.member(stranger).await.unwrap(), None);
    assert!(port.visible_channels(stranger).await.unwrap().is_empty());
}

/// `event` exists; `stranger` has no dashboard account.
pub async fn dashboard(port: &dyn Dashboard, officer: UserId, stranger: UserId, event: &str) {
    assert!(port.officers().await.unwrap().iter().any(|known| known.discord == Some(officer)));
    assert_eq!(port.event(officer, event).await.unwrap().unwrap().event.id, event);
    assert_eq!(port.event(officer, "no-such-event").await.unwrap(), None);

    let request = NewRequest {
        key: "contract-1".into(),
        kind: RequestKind::Design,
        event: Some(event.into()),
        fields: json!({"title": "Synthetic poster"}),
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
