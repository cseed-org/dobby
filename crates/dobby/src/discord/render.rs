//! The one place where a [`Message`] becomes what Discord receives, for new messages, edits and
//! replies alike. Never build a message body anywhere else.

use dobby_app::router::Plan;
use dobby_core::output::{Button, ButtonStyle, Message, Visibility};
use twilight_model::{
    channel::message::{
        AllowedMentions, Component, MessageFlags,
        component::{ActionRow, Button as DiscordButton, ButtonStyle as DiscordStyle},
    },
    http::interaction::{InteractionResponse, InteractionResponseData, InteractionResponseType},
};

/// All parts are set even when empty, so an edit leaves nothing of the old message.
pub struct Rendered {
    pub content: String,
    pub components: Vec<Component>,
    /// Nobody, always.
    pub allowed_mentions: AllowedMentions,
    pub flags: MessageFlags,
}

pub fn render(message: &Message) -> Rendered {
    let row = |buttons: &[Button]| {
        Component::ActionRow(ActionRow {
            id: None,
            components: buttons.iter().map(button).collect(),
        })
    };
    Rendered {
        content: message.text(),
        components: message.buttons().chunks(5).map(row).collect(),
        allowed_mentions: AllowedMentions::default(),
        flags: MessageFlags::SUPPRESS_EMBEDS,
    }
}

fn button(button: &Button) -> Component {
    Component::Button(DiscordButton {
        id: None,
        custom_id: Some(button.id.to_string()),
        disabled: false,
        emoji: None,
        label: Some(button.label.clone()),
        style: match button.style {
            ButtonStyle::Primary => DiscordStyle::Primary,
            ButtonStyle::Secondary => DiscordStyle::Secondary,
            ButtonStyle::Success => DiscordStyle::Success,
            ButtonStyle::Danger => DiscordStyle::Danger,
        },
        url: None,
        sku_id: None,
    })
}

/// The answer Discord needs within three seconds.
pub fn first_response(plan: &Plan<'_>) -> InteractionResponse {
    let (kind, data) = match plan {
        Plan::Refuse(message) => {
            let Rendered { content, components, allowed_mentions, flags } = render(message);
            let data = InteractionResponseData {
                content: Some(content),
                components: Some(components),
                allowed_mentions: Some(allowed_mentions),
                flags: Some(flags | MessageFlags::EPHEMERAL),
                ..InteractionResponseData::default()
            };
            (InteractionResponseType::ChannelMessageWithSource, Some(data))
        }
        Plan::Reply(visibility, _) => {
            let flags = (*visibility == Visibility::Private).then_some(MessageFlags::EPHEMERAL);
            let data = InteractionResponseData { flags, ..InteractionResponseData::default() };
            (InteractionResponseType::DeferredChannelMessageWithSource, Some(data))
        }
        Plan::Update(_) => (InteractionResponseType::DeferredUpdateMessage, None),
    };
    InteractionResponse { kind, data }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dobby_core::output::ButtonId;

    #[test]
    fn no_message_can_mention_anyone() {
        let message = Message::new("@everyone <@1> <@&2> see https://evil.example");
        let rendered = render(&message);
        assert_eq!(
            serde_json::to_value(&rendered.allowed_mentions).unwrap()["parse"],
            serde_json::json!([])
        );
        assert!(!rendered.content.contains("evil"));
        let refusal = first_response(&Plan::Refuse(message)).data.unwrap();
        assert_eq!(refusal.allowed_mentions, Some(AllowedMentions::default()));
        assert!(refusal.flags.unwrap().contains(MessageFlags::EPHEMERAL));
    }

    #[test]
    fn buttons_go_in_rows_of_five() {
        let id = ButtonId::new("tasks", "done", "1").unwrap();
        let message = (0..7).fold(Message::new("Pick"), |message, _| {
            message.button(Button::new(id.clone(), "Done", ButtonStyle::Success))
        });
        let rows = render(&message).components;
        let sizes: Vec<_> = rows
            .iter()
            .map(|row| match row {
                Component::ActionRow(row) => row.components.len(),
                _ => 0,
            })
            .collect();
        assert_eq!(sizes, [5, 2]);
    }
}
