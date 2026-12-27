//! Slash commands and buttons, as a feature declares them.

use crate::{App, Caller};
use async_trait::async_trait;
use dobby_core::{
    Error, ErrorKind, Result,
    access::AccessLevel,
    form::{Answers, Form},
    output::{ButtonId, Message, Visibility},
    ports::discord::{Attachment, MessageRef},
};
use std::{borrow::Cow, fmt};
use twilight_interactions::command::{CommandInputData, CommandModel, CreateCommand};
use twilight_model::application::{
    command::Command,
    interaction::{InteractionDataResolved, application_command::CommandDataOption},
};

/// A slash command. The router checks access before it runs, and starts the reply as private or
/// public.
pub struct CommandSpec {
    pub command: Command,
    pub access: AccessLevel,
    pub reply: Visibility,
    /// Whether it counts toward how many commands a person can use.
    pub is_counted: bool,
    pub handler: Box<dyn CommandHandler>,
}

impl CommandSpec {
    /// `T` is the command's struct, with twilight-interactions' derives for its name and options.
    pub fn new<T: CreateCommand>(
        access: AccessLevel,
        reply: Visibility,
        handler: impl CommandHandler + 'static,
    ) -> Self {
        let handler = Box::new(handler);
        Self { command: T::create_command().into(), access, reply, is_counted: true, handler }
    }

    /// For one that asks no other service, or that has a limit of its own.
    #[must_use]
    pub fn uncounted(self) -> Self {
        Self { is_counted: false, ..self }
    }
}

#[async_trait]
pub trait CommandHandler: Send + Sync {
    /// A form to show at once. What comes back goes to [`ButtonHandler::submitted`] of the feature
    /// in the form's ID, and `run` is not called. Discord waits only three seconds, so be quick.
    async fn form(&self, _: &App, _: &CommandCall) -> Result<Option<Form>> {
        Ok(None)
    }

    async fn run(&self, app: &App, call: CommandCall) -> Result<Message>;
}

/// `Debug` hides the options.
#[derive(Clone)]
pub struct CommandCall {
    pub caller: Caller,
    options: Vec<CommandDataOption>,
    resolved: Option<Box<InteractionDataResolved>>,
}

impl CommandCall {
    /// `resolved` has what the options refer to by ID, such as files.
    pub fn new(
        caller: Caller,
        options: Vec<CommandDataOption>,
        resolved: Option<Box<InteractionDataResolved>>,
    ) -> Self {
        Self { caller, options, resolved }
    }

    /// The options, as the command's struct.
    pub fn options<T: CommandModel>(self) -> Result<T> {
        let data = CommandInputData {
            options: self.options,
            resolved: self.resolved.map(|data| Cow::Owned(*data)),
        };
        T::from_interaction(data).map_err(|error| {
            Error::new(ErrorKind::InvalidInput, "reading a command's options").caused_by(error)
        })
    }
}

impl fmt::Debug for CommandCall {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CommandCall").field("caller", &self.caller).finish_non_exhaustive()
    }
}

/// A file someone gave as an option.
pub fn attachment(file: &twilight_model::channel::Attachment) -> Attachment {
    Attachment {
        name: file.filename.as_str().into(),
        url: file.url.as_str().into(),
        content_type: file.content_type.clone(),
        bytes: file.size,
    }
}

/// The feature's buttons and forms. The router refuses people below `access`.
pub struct ButtonSpec {
    pub access: AccessLevel,
    pub handler: Box<dyn ButtonHandler>,
}

/// Handles every button whose ID starts with the feature's name. Anyone who sees a button can press
/// it: check `call.caller` when it is about one person.
#[async_trait]
pub trait ButtonHandler: Send + Sync {
    /// An error is told to the person alone, and leaves the message and its buttons as they are.
    async fn run(&self, app: &App, call: ButtonCall) -> Result<Answer>;

    /// A form to show at once; then `run` is not called. Discord waits only three seconds, so be
    /// quick.
    async fn form(&self, _: &App, _: &ButtonCall) -> Result<Option<Form>> {
        Ok(None)
    }

    /// Someone sent a form whose ID starts with the feature's name. Check everything again: time
    /// has passed since it was shown.
    async fn submitted(&self, _: &App, _: FormCall) -> Result<Answer> {
        Err(Error::new(ErrorKind::NotFound, "handling a form"))
    }
}

/// Where an answer goes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Answer {
    /// For a command, the reply. For a button or its form, in place of the pressed message.
    Message(Message),
    /// Only to the person, in a message of its own. The pressed message stays.
    Private(Message),
    /// Nothing: the handler already changed the pressed message. Not for a command.
    Handled,
}

impl From<Message> for Answer {
    fn from(message: Message) -> Self {
        Self::Message(message)
    }
}

#[derive(Clone, Debug)]
pub struct ButtonCall {
    pub caller: Caller,
    pub id: ButtonId,
    pub message: MessageRef,
}

#[derive(Clone, Debug)]
pub struct FormCall {
    pub caller: Caller,
    pub id: ButtonId,
    pub answers: Answers,
    /// The message whose button showed the form. `None` if a command did.
    pub message: Option<MessageRef>,
}
