//! From a Discord interaction to a feature's handler and back.
//!
//! Discord wants an answer within three seconds, and the first answer fixes whether the reply is
//! private. So [`App::plan`] decides that at once; the transport sends it, then runs the plan and
//! puts its message in the reply. A result later than 15 minutes goes by DM, never to the channel.

use crate::{
    App, Caller,
    command::{Answer, ButtonCall, CommandCall},
};
use dobby_core::{
    Error, ErrorKind, Result,
    ids::{ChannelId, GuildId, MessageId, RoleId, UserId},
    output::{ButtonId, Message, Visibility},
    ports::discord::MessageRef,
};
use std::collections::BTreeSet;
use twilight_model::application::interaction::{
    Interaction, InteractionData, InteractionDataResolved, application_command::CommandDataOption,
};

/// A command or button press, with only what Dobby uses of it.
pub struct Request {
    pub user: UserId,
    /// `None` in a DM, where Discord does not send them.
    pub roles: Option<BTreeSet<RoleId>>,
    pub channel: ChannelId,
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
}

impl Request {
    /// `None` for interactions Dobby does not use.
    pub fn from_interaction(interaction: Interaction) -> Option<Self> {
        let user = UserId::new(interaction.author_id()?.get());
        let channel = ChannelId::new(interaction.channel.as_ref()?.id.get());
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
            _ => return None,
        };
        let guild = interaction.guild_id.map(|guild| GuildId::new(guild.get()));
        Some(Self { user, roles, channel, guild, kind })
    }
}

/// What to answer at once.
pub enum Plan<'a> {
    /// Send this privately; nothing runs.
    Refuse(Message),
    /// Start a reply with this visibility, then [`run`](Prepared::run) and fill it in.
    Reply(Visibility, Prepared<'a>),
    /// Acknowledge the press, then [`run`](Prepared::run) and do what the [`Answer`] says.
    Update(Prepared<'a>),
}

/// A request that passed its checks.
pub struct Prepared<'a>(Run<'a>);

enum Run<'a> {
    Command(&'a crate::command::CommandSpec, CommandCall),
    Button(&'a dyn crate::command::ButtonHandler, ButtonCall),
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
        let Request { user, channel, guild, .. } = request;
        let caller = Caller { user, level, channel, guild };
        let unknown = || {
            Error::new(ErrorKind::NotFound, "routing a request")
                .told("Dobby doesn't know that one any more. Try /help.")
        };
        match request.kind {
            RequestKind::Command { name, options, resolved } => {
                let spec = self.registry.command(&name).ok_or_else(unknown)?;
                if spec.access > level {
                    return Err(Error::new(ErrorKind::NotAllowed, "routing a command"));
                }
                let call = CommandCall::new(caller, options, resolved);
                Ok(Plan::Reply(spec.reply, Prepared(Run::Command(spec, call))))
            }
            RequestKind::Button { id, message } => {
                let id = ButtonId::parse(&id).ok_or_else(unknown)?;
                let spec = self.registry.buttons(&id.feature).ok_or_else(unknown)?;
                if spec.access > level {
                    return Err(Error::new(ErrorKind::NotAllowed, "routing a button"));
                }
                let call = ButtonCall { caller, id, message };
                Ok(Plan::Update(Prepared(Run::Button(&*spec.handler, call))))
            }
        }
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
        }
    }
}
