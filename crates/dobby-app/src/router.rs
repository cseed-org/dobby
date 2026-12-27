//! From a Discord interaction to a feature's handler and back.
//!
//! Discord wants an answer within three seconds, and the first answer fixes whether the reply is
//! private. So [`App::plan`] decides that at once; the transport sends it, then runs the plan and
//! puts its message in the reply. A result later than 15 minutes goes by DM, never to the channel.

use crate::{
    App, Caller,
    command::{Answer, ButtonCall, ButtonHandler, CommandCall, CommandSpec, FormCall, attachment},
};
use dobby_core::{
    Error, ErrorKind, Result,
    access::AccessLevel,
    form::{AnswerValue, Answers, Form},
    ids::{ChannelId, GuildId, MessageId, RoleId, UserId},
    output::{ButtonId, Message, Visibility},
    ports::discord::MessageRef,
};
use std::collections::BTreeSet;
use twilight_model::{
    application::interaction::{
        Interaction, InteractionData, InteractionDataResolved,
        application_command::CommandDataOption, modal::ModalInteractionComponent,
    },
    id::{Id, marker::AttachmentMarker},
};

/// A command, a button press or a form, with only what Dobby uses of it.
pub struct Request {
    pub user: UserId,
    /// `None` in a DM, where Discord does not send them.
    pub roles: Option<BTreeSet<RoleId>>,
    pub channel: ChannelId,
    /// Of a thread. A channel's category is none.
    pub parent: Option<ChannelId>,
    pub guild: Option<GuildId>,
    pub kind: RequestKind,
}

pub enum RequestKind {
    Command {
        name: String,
        options: Vec<CommandDataOption>,
        /// What the options refer to by ID, such as files.
        resolved: Option<Box<InteractionDataResolved>>,
    },
    Button {
        id: String,
        message: MessageRef,
    },
    Form {
        id: String,
        answers: Answers,
        /// `None` if a command showed the form.
        message: Option<MessageRef>,
    },
}

impl Request {
    /// `None` for interactions Dobby does not use.
    pub fn from_interaction(interaction: Interaction) -> Option<Self> {
        let user = UserId::new(interaction.author_id()?.get());
        let place = interaction.channel.as_ref()?;
        let channel = ChannelId::new(place.id.get());
        let parent = place.parent_id.filter(|_| place.kind.is_thread());
        let parent = parent.map(|parent| ChannelId::new(parent.get()));
        let roles = interaction
            .member
            .as_ref()
            .map(|member| member.roles.iter().map(|role| RoleId::new(role.get())).collect());
        let kind = match interaction.data? {
            InteractionData::ApplicationCommand(data) => {
                let (name, options) = (data.name, data.options);
                RequestKind::Command { name, options, resolved: data.resolved.map(Box::new) }
            }
            InteractionData::MessageComponent(data) => {
                let message = MessageId::new(interaction.message?.id.get());
                RequestKind::Button { id: data.custom_id, message: MessageRef { channel, message } }
            }
            InteractionData::ModalSubmit(data) => {
                let message = interaction.message.map(|message| MessageId::new(message.id.get()));
                RequestKind::Form {
                    answers: answers(data.components, data.resolved.as_ref()),
                    id: data.custom_id,
                    message: message.map(|message| MessageRef { channel, message }),
                }
            }
            _ => return None,
        };
        let guild = interaction.guild_id.map(|guild| GuildId::new(guild.get()));
        Some(Self { user, roles, channel, parent, guild, kind })
    }
}

/// What someone filled in. Dobby's forms have one field in each label.
fn answers(
    components: Vec<ModalInteractionComponent>,
    resolved: Option<&InteractionDataResolved>,
) -> Answers {
    let files = |ids: Vec<Id<AttachmentMarker>>| {
        let find = |id| resolved.and_then(|data| data.attachments.get(&id)).map(attachment);
        ids.into_iter().filter_map(find).collect()
    };
    Answers::new(components.into_iter().filter_map(|component| {
        let ModalInteractionComponent::Label(label) = component else { return None };
        match *label.component {
            ModalInteractionComponent::TextInput(input) => {
                Some((input.custom_id, AnswerValue::Text(input.value)))
            }
            ModalInteractionComponent::FileUpload(upload) => {
                Some((upload.custom_id, AnswerValue::Files(files(upload.values))))
            }
            _ => None,
        }
    }))
}

/// What to answer at once.
pub enum Plan<'a> {
    /// Send this privately; nothing runs.
    Refuse(Message),
    /// Show this form. What comes back is a request of its own.
    Ask(Form),
    /// Start a reply with this visibility, then [`run`](Prepared::run) and fill it in.
    Reply(Visibility, Prepared<'a>),
    /// Acknowledge the press, then [`run`](Prepared::run) and do what the [`Answer`] says.
    Update(Prepared<'a>),
}

/// A request that passed its checks.
pub struct Prepared<'a>(Run<'a>);

enum Run<'a> {
    Command(&'a CommandSpec, CommandCall),
    Button(&'a dyn ButtonHandler, ButtonCall),
    Form(&'a dyn ButtonHandler, FormCall),
}

fn unknown() -> Error {
    Error::new(ErrorKind::NotFound, "routing a request")
        .told("Dobby doesn't know that one any more. Try /help.")
}

impl App {
    pub async fn plan(&self, request: Request) -> Plan<'_> {
        match self.check(request).await {
            Ok(plan) => plan,
            Err(error) => {
                tracing::info!(%error, "refused a request");
                Plan::Refuse(Message::error(&error))
            }
        }
    }

    async fn check(&self, request: Request) -> Result<Plan<'_>> {
        let level = self.access_level(request.user, request.roles.as_ref()).await?;
        let Request { user, channel, parent, guild, .. } = request;
        let caller = Caller { user, level, channel, thread: None, parent, guild };
        match request.kind {
            RequestKind::Command { name, options, resolved } => {
                let spec = self.registry.command(&name).ok_or_else(unknown)?;
                if spec.access > level {
                    return Err(Error::new(ErrorKind::NotAllowed, "routing a command"));
                }
                if spec.is_counted
                    && let Some(refusal) = self.commands.count(user, self.now())
                {
                    return Ok(Plan::Refuse(Message::new(refusal)));
                }
                let call = CommandCall::new(caller, options, resolved);
                if let Some(form) = spec.handler.form(self, &call).await? {
                    return Ok(Plan::Ask(form));
                }
                Ok(Plan::Reply(spec.reply, Prepared(Run::Command(spec, call))))
            }
            RequestKind::Button { id, message } => {
                let (id, handler) = self.handler(&id, level)?;
                let call = ButtonCall { caller, id, message };
                Ok(match handler.form(self, &call).await? {
                    Some(form) => Plan::Ask(form),
                    None => Plan::Update(Prepared(Run::Button(handler, call))),
                })
            }
            RequestKind::Form { id, answers, message } => {
                let (id, handler) = self.handler(&id, level)?;
                let run = Prepared(Run::Form(handler, FormCall { caller, id, answers, message }));
                // Without a message to change, it gets a reply that only this person sees.
                Ok(match message {
                    Some(_) => Plan::Update(run),
                    None => Plan::Reply(Visibility::Private, run),
                })
            }
        }
    }

    /// Who handles this button or form, if the person may use it.
    fn handler(&self, id: &str, level: AccessLevel) -> Result<(ButtonId, &dyn ButtonHandler)> {
        let id = ButtonId::parse(id).ok_or_else(unknown)?;
        let spec = self.registry.buttons(&id.feature).ok_or_else(unknown)?;
        if spec.access > level {
            return Err(Error::new(ErrorKind::NotAllowed, "routing a button"));
        }
        Ok((id, &*spec.handler))
    }
}

impl Prepared<'_> {
    /// The handler's answer, or the safe text of its error. A failed press is told to the person
    /// alone: the pressed message may be a card that others still need.
    pub async fn run(self, app: &App) -> Answer {
        let failed = |what: &str, error: &Error| {
            tracing::warn!(what, %error, "a request failed");
            Message::error(error)
        };
        match self.0 {
            Run::Command(spec, call) => match spec.handler.run(app, call).await {
                Ok(message) => Answer::Message(message),
                Err(error) => Answer::Message(failed(&spec.command.name, &error)),
            },
            Run::Button(handler, call) => match handler.run(app, call).await {
                Ok(answer) => answer,
                Err(error) => Answer::Private(failed("button", &error)),
            },
            Run::Form(handler, call) => match handler.submitted(app, call).await {
                Ok(answer) => answer,
                Err(error) => Answer::Private(failed("form", &error)),
            },
        }
    }
}
