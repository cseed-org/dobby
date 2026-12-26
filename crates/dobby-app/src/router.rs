//! From a Discord interaction to a feature's handler and back.
//!
//! Discord wants an answer within three seconds, and the first answer fixes whether the reply is
//! private. So [`App::plan`] decides that at once; the transport sends it, then runs the plan and
//! puts its message in the reply. A result later than 15 minutes goes by DM, never to the channel.

use crate::{
    App, Caller,
    command::{ButtonCall, CommandCall},
};
use dobby_core::{
    Error, ErrorKind, Result,
    ids::{ChannelId, GuildId, MessageId, RoleId, UserId},
    output::{ButtonId, Message, Visibility},
    ports::discord::MessageRef,
};
use std::collections::BTreeSet;
use twilight_model::application::interaction::{
    Interaction, InteractionData, application_command::CommandDataOption,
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
    Command { name: String, options: Vec<CommandDataOption> },
    Button { id: String, message: MessageRef },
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
                RequestKind::Command { name: data.name, options: data.options }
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
    /// Acknowledge the press, then run and replace the pressed message.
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
            RequestKind::Command { name, options } => {
                let spec = self.registry.command(&name).ok_or_else(unknown)?;
                if spec.access > level {
                    return Err(Error::new(ErrorKind::NotAllowed, "routing a command"));
                }
                let call = CommandCall::new(caller, options);
                Ok(Plan::Reply(spec.reply, Prepared(Run::Command(spec, call))))
            }
            RequestKind::Button { id, message } => {
                let id = ButtonId::parse(&id).ok_or_else(unknown)?;
                let handler = self.registry.buttons(&id.feature).ok_or_else(unknown)?;
                let call = ButtonCall { caller, id, message };
                Ok(Plan::Update(Prepared(Run::Button(handler, call))))
            }
        }
    }
}

impl Prepared<'_> {
    /// The handler's message, or the safe text of its error.
    pub async fn run(self, app: &App) -> Message {
        let (what, result) = match self.0 {
            Run::Command(spec, call) => {
                (spec.command.name.as_str(), spec.handler.run(app, call).await)
            }
            Run::Button(handler, call) => ("button", handler.run(app, call).await),
        };
        result.unwrap_or_else(|error| {
            tracing::error!(what, %error, "a request failed");
            Message::error(&error)
        })
    }
}
