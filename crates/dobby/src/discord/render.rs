//! The one place where a [`Message`] becomes what Discord receives, for new messages, edits and
//! replies alike. Never build a message body anywhere else.

use dobby_app::router::Plan;
use dobby_core::{
    Sensitive,
    form::{Field, FieldKind, Form},
    output::{Button, ButtonStyle, Message, Visibility},
};
use twilight_model::{
    channel::message::{
        AllowedMentions, Component, MessageFlags,
        component::{
            ActionRow, Button as DiscordButton, ButtonStyle as DiscordStyle, FileUpload, Label,
            TextInput, TextInputStyle,
        },
    },
    http::{
        attachment::Attachment,
        interaction::{InteractionResponse, InteractionResponseData, InteractionResponseType},
    },
};

/// All parts are set even when empty, so an edit leaves nothing of the old message but its files.
pub struct Rendered {
    pub content: String,
    pub components: Vec<Component>,
    /// Nobody, always.
    pub allowed_mentions: AllowedMentions,
    pub flags: MessageFlags,
    pub files: Vec<Attachment>,
}

/// Everything the message says, as one or more messages to send in this order. A reply or an edit
/// takes the first, and the others follow it.
pub fn render(message: &Message) -> Vec<Rendered> {
    message.split().iter().map(render_part).collect()
}

fn render_part(message: &Message) -> Rendered {
    let row = |buttons: &[Button]| {
        Component::ActionRow(ActionRow {
            id: None,
            components: buttons.iter().map(button).collect(),
        })
    };
    // Their IDs only tell the files of one message apart.
    let files = message.files().iter().zip(0..);
    Rendered {
        files: files
            .map(|(file, id)| {
                Attachment::from_bytes(file.name().to_owned(), file.bytes().to_vec(), id)
            })
            .collect(),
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

fn form_data(form: &Form) -> InteractionResponseData {
    let filled_in =
        |text: &Sensitive| Some(text.expose().to_owned()).filter(|text| !text.is_empty());
    let input = |field: &Field| {
        let custom_id = field.name.to_owned();
        let required = Some(field.required);
        let (style, text) = match &field.kind {
            FieldKind::Line(text) => (TextInputStyle::Short, text),
            FieldKind::Text(text) => (TextInputStyle::Paragraph, text),
            FieldKind::File => {
                return Component::FileUpload(FileUpload {
                    custom_id,
                    id: None,
                    max_values: Some(1),
                    min_values: Some(field.required.into()),
                    required,
                    file_types: None,
                });
            }
        };
        #[expect(deprecated, reason = "the struct has no other way to leave the label out")]
        Component::TextInput(TextInput {
            custom_id,
            id: None,
            label: None,
            max_length: None,
            min_length: None,
            placeholder: None,
            required,
            style,
            value: filled_in(text),
        })
    };
    let label = |field: &Field| {
        Component::Label(Label {
            component: Box::new(input(field)),
            description: None,
            id: None,
            label: field.label.clone(),
        })
    };
    InteractionResponseData {
        custom_id: Some(form.id.to_string()),
        title: Some(form.title.clone()),
        components: Some(form.fields().iter().map(label).collect()),
        ..InteractionResponseData::default()
    }
}

/// The answer Discord needs within three seconds.
pub fn first_response(plan: &Plan<'_>) -> InteractionResponse {
    let (kind, data) = match plan {
        Plan::Refuse(message) => {
            // Refusals are short, fixed sentences.
            let Rendered { content, components, allowed_mentions, flags, files: _ } =
                render_part(message);
            let data = InteractionResponseData {
                content: Some(content),
                components: Some(components),
                allowed_mentions: Some(allowed_mentions),
                flags: Some(flags | MessageFlags::EPHEMERAL),
                ..InteractionResponseData::default()
            };
            (InteractionResponseType::ChannelMessageWithSource, Some(data))
        }
        Plan::Ask(form) => (InteractionResponseType::Modal, Some(form_data(form))),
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
    use async_trait::async_trait;
    use dobby_app::{
        App, Feature,
        command::{
            Answer, ButtonCall, ButtonHandler, ButtonSpec, CommandCall, CommandHandler, CommandSpec,
        },
        router::{Request, RequestKind},
    };
    use dobby_core::{
        Result, access::AccessLevel, ids::MessageId, output::ButtonId, ports::discord::MessageRef,
    };
    use dobby_testkit::TestApp;
    use twilight_interactions::command::{CommandModel, CreateCommand};

    #[test]
    fn no_message_can_mention_anyone() {
        let message = Message::new("@everyone <@1> <@&2> see https://evil.example ")
            .exact(&"@everyone ".repeat(500));
        let parts = render(&message);
        assert!(parts.len() > 1);
        for part in &parts {
            let mentions = serde_json::to_value(&part.allowed_mentions).unwrap();
            assert_eq!(mentions["parse"], serde_json::json!([]));
            assert!(part.content.chars().count() <= 2000 && !part.content.contains("evil"));
        }
        let refusal = first_response(&Plan::Refuse(message)).data.unwrap();
        assert_eq!(refusal.allowed_mentions, Some(AllowedMentions::default()));
    }

    #[test]
    fn buttons_go_in_rows_of_five_on_the_last_part() {
        let id = ButtonId::new("tasks", "done", "1").unwrap();
        let message = (0..7).fold(Message::new("Pick ".repeat(500)), |message, _| {
            message.button(Button::new(id.clone(), "Done", ButtonStyle::Success))
        });
        let parts = render(&message);
        assert!(parts[0].components.is_empty());
        let sizes: Vec<_> = parts[1]
            .components
            .iter()
            .map(|row| match row {
                Component::ActionRow(row) => row.components.len(),
                _ => 0,
            })
            .collect();
        assert_eq!(sizes, [5, 2]);
    }

    #[test]
    fn a_form_becomes_what_discord_expects() {
        let title = Field::new("title", "Title", FieldKind::Line("Mixer".into()));
        let text = Field::new("text", "Text", FieldKind::Text("".into())).optional();
        let receipt = Field::new("receipt", "Receipt", FieldKind::File);
        let id = ButtonId::new("tasks", "edit", "4").unwrap();
        let form = Form::new(id, "Edit", vec![title, text, receipt]).unwrap();
        let response = first_response(&Plan::Ask(form));
        let sent = serde_json::to_value(response).unwrap();
        assert_eq!(
            (&sent["type"], &sent["data"]["custom_id"]),
            (&9.into(), &"tasks:edit:4".into())
        );
        let fields = sent["data"]["components"].as_array().unwrap();
        let kinds: Vec<_> = fields.iter().map(|field| &field["component"]["type"]).collect();
        assert_eq!(kinds, [4, 4, 19]);
        assert_eq!(fields[0]["component"]["value"], "Mixer");
        assert!(fields[1]["component"].get("value").is_none());
        assert_eq!(fields[1]["component"]["required"], false);
    }

    #[derive(CommandModel, CreateCommand)]
    #[command(name = "probe", desc = "Synthetic")]
    struct ProbeCommand;

    /// One private command, one public, and a button.
    struct Probe;

    impl Feature for Probe {
        fn name(&self) -> &'static str {
            "probe"
        }

        fn commands(&self) -> Vec<CommandSpec> {
            [("private", Visibility::Private), ("public", Visibility::Public)]
                .map(|(name, reply)| {
                    let access = AccessLevel::Officer;
                    let mut spec = CommandSpec::new::<ProbeCommand>(access, reply, Probe);
                    spec.command.name = name.into();
                    spec
                })
                .into()
        }

        fn buttons(&self) -> Option<ButtonSpec> {
            Some(ButtonSpec { access: AccessLevel::Officer, handler: Box::new(Probe) })
        }
    }

    #[async_trait]
    impl CommandHandler for Probe {
        async fn run(&self, _: &App, _: CommandCall) -> Result<Message> {
            Ok(Message::new("done"))
        }
    }

    #[async_trait]
    impl ButtonHandler for Probe {
        async fn run(&self, _: &App, _: ButtonCall) -> Result<Answer> {
            Ok(Message::new("done").into())
        }
    }

    #[tokio::test]
    async fn each_plan_starts_as_private_or_public_as_it_says() {
        let test = TestApp::new(&[Box::new(Probe)]).await;
        let command = |name: &str| RequestKind::Command {
            name: name.into(),
            options: vec![],
            resolved: None,
        };
        let message = MessageRef { channel: TestApp::CHANNEL, message: MessageId::new(1) };
        let press = || RequestKind::Button { id: "probe:x:".into(), message };
        use InteractionResponseType as Type;
        for (kind, user, expected, private) in [
            (command("private"), TestApp::OFFICER, Type::DeferredChannelMessageWithSource, true),
            (command("public"), TestApp::OFFICER, Type::DeferredChannelMessageWithSource, false),
            (command("public"), TestApp::STRANGER, Type::ChannelMessageWithSource, true),
            (press(), TestApp::OFFICER, Type::DeferredUpdateMessage, false),
            (press(), TestApp::STRANGER, Type::ChannelMessageWithSource, true),
        ] {
            let request = Request {
                user,
                roles: None,
                channel: TestApp::CHANNEL,
                parent: None,
                guild: None,
                kind,
            };
            let response = first_response(&test.app.plan(request).await);
            let flags = response.data.and_then(|data| data.flags).unwrap_or(MessageFlags::empty());
            assert_eq!(response.kind, expected);
            assert_eq!(flags.contains(MessageFlags::EPHEMERAL), private, "{expected:?}");
        }
    }
}
