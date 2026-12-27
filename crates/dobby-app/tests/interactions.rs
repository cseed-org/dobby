//! Requests as Discord sends them, from its JSON to Dobby's own type.
#![allow(clippy::unwrap_used, clippy::panic)]

use dobby_app::{
    command::{CommandCall, attachment},
    router::{Request, RequestKind},
};
use dobby_core::access::AccessLevel;
use dobby_core::ids::{ChannelId, GuildId, MessageId, RoleId, UserId};
use dobby_testkit::TestApp;
use serde_json::{Value, json};
use twilight_interactions::command::{CommandModel, CreateCommand};
use twilight_model::{application::interaction::Interaction, channel::Attachment};

fn user() -> Value {
    json!({"id": "1", "username": "sam", "discriminator": "0", "avatar": null, "bot": false})
}

fn interaction(kind: u8, more: Value) -> Interaction {
    let mut value = json!({
        "id": "100",
        "application_id": "101",
        "type": kind,
        "token": "synthetic",
        "version": 1,
        "attachment_size_limit": 1,
        "authorizing_integration_owners": {},
        "entitlements": [],
        "channel": {"id": "7", "type": 0},
    });
    value.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
    serde_json::from_value(value).unwrap()
}

#[test]
fn a_command_in_the_server_brings_the_roles() {
    let request = Request::from_interaction(interaction(
        2,
        json!({
            "guild_id": "9",
            "member": {
                "user": user(), "roles": ["50", "51"], "deaf": false, "mute": false, "flags": 0,
                "joined_at": "2026-01-01T00:00:00.000000+00:00", "permissions": "0",
            },
            "data": {
                "id": "102", "name": "greet", "type": 1,
                "options": [{"name": "name", "type": 3, "value": "Ada"}],
            },
        }),
    ))
    .unwrap();
    assert_eq!((request.user, request.channel), (UserId::new(1), ChannelId::new(7)));
    assert_eq!(request.guild, Some(GuildId::new(9)));
    assert_eq!(request.roles.unwrap(), [RoleId::new(50), RoleId::new(51)].into());
    let RequestKind::Command { name, options, .. } = request.kind else { panic!() };
    assert_eq!((name.as_str(), options.len()), ("greet", 1));
}

#[derive(CommandModel, CreateCommand)]
#[command(name = "receipt", desc = "Synthetic")]
struct Receipt {
    /// A file
    file: Attachment,
}

#[test]
fn a_command_can_bring_a_file() {
    let request = Request::from_interaction(interaction(
        2,
        json!({
            "user": user(),
            "data": {
                "id": "102", "name": "receipt", "type": 1,
                "options": [{"name": "file", "type": 11, "value": "300"}],
                "resolved": {"attachments": {"300": {
                    "id": "300", "filename": "synthetic.pdf", "size": 12,
                    "content_type": "application/pdf",
                    "url": "https://files.example/1", "proxy_url": "https://files.example/2",
                }}},
            },
        }),
    ))
    .unwrap();
    let RequestKind::Command { options, resolved, .. } = request.kind else { panic!() };
    let call = CommandCall::new(TestApp::caller(AccessLevel::Officer), options, resolved);
    let file = attachment(&call.options::<Receipt>().unwrap().file);
    assert_eq!((file.name.expose(), file.bytes), ("synthetic.pdf", 12));
    assert!(!format!("{file:?}").contains("files.example"));
}

#[test]
fn a_press_in_a_dm_has_no_roles_and_knows_its_message() {
    let request = Request::from_interaction(interaction(
        3,
        json!({
            "user": user(),
            "data": {"custom_id": "tasks:done:4", "component_type": 2},
            "message": {
                "id": "200", "channel_id": "7", "author": user(), "content": "", "type": 0,
                "timestamp": "2026-01-01T00:00:00.000000+00:00", "edited_timestamp": null,
                "tts": false, "mention_everyone": false, "mentions": [], "mention_roles": [],
                "attachments": [], "embeds": [], "pinned": false,
            },
        }),
    ))
    .unwrap();
    assert!(request.roles.is_none() && request.guild.is_none());
    let RequestKind::Button { id, message } = request.kind else { panic!() };
    assert_eq!((id.as_str(), message.message), ("tasks:done:4", MessageId::new(200)));
}

#[test]
fn a_ping_is_not_a_request() {
    assert!(Request::from_interaction(interaction(1, json!({"user": user()}))).is_none());
}
