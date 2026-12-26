//! Slash commands and buttons, as a feature declares them.

use crate::{App, Caller};
use async_trait::async_trait;
use dobby_core::{
    Error, ErrorKind, Result,
    access::AccessLevel,
    output::{ButtonId, Message, Visibility},
    ports::discord::MessageRef,
};
use std::fmt;
use twilight_interactions::command::{CommandInputData, CommandModel, CreateCommand};
use twilight_model::application::{
    command::Command, interaction::application_command::CommandDataOption,
};

/// A slash command. The router checks access before it runs, and starts the reply as private or
/// public.
pub struct CommandSpec {
    pub command: Command,
    pub access: AccessLevel,
    pub reply: Visibility,
    pub handler: Box<dyn CommandHandler>,
}

impl CommandSpec {
    /// `T` is the command's struct, with twilight-interactions' derives for its name and options.
    pub fn new<T: CreateCommand>(
        access: AccessLevel,
        reply: Visibility,
        handler: impl CommandHandler + 'static,
    ) -> Self {
        Self { command: T::create_command().into(), access, reply, handler: Box::new(handler) }
    }
}

#[async_trait]
pub trait CommandHandler: Send + Sync {
    async fn run(&self, app: &App, call: CommandCall) -> Result<Message>;
}

/// `Debug` hides the options.
#[derive(Clone)]
pub struct CommandCall {
    pub caller: Caller,
    options: Vec<CommandDataOption>,
}

impl CommandCall {
    pub fn new(caller: Caller, options: Vec<CommandDataOption>) -> Self {
        Self { caller, options }
    }

    /// The options, as the command's struct.
    pub fn options<T: CommandModel>(self) -> Result<T> {
        T::from_interaction(CommandInputData { options: self.options, resolved: None }).map_err(
            |error| {
                Error::new(ErrorKind::InvalidInput, "reading a command's options").caused_by(error)
            },
        )
    }
}

impl fmt::Debug for CommandCall {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CommandCall").field("caller", &self.caller).finish_non_exhaustive()
    }
}

/// Handles every button whose ID starts with the feature's name. Anyone who sees a button can
/// press it: check `call.caller`.
#[async_trait]
pub trait ButtonHandler: Send + Sync {
    /// Returns what the pressed message becomes.
    async fn run(&self, app: &App, call: ButtonCall) -> Result<Message>;
}

#[derive(Clone, Debug)]
pub struct ButtonCall {
    pub caller: Caller,
    pub id: ButtonId,
    pub message: MessageRef,
}
