use crate::{
    App,
    command::{ButtonHandler, CommandSpec},
    jobs::JobSpec,
    tool::ToolSpec,
};
use async_trait::async_trait;
use dobby_core::{Result, access::AccessLevel, ports::discord::DiscordEvent};

/// One thing Dobby does. Everything but the name is optional.
pub trait Feature: Send + Sync {
    /// Lowercase letters, digits and `_`. Its buttons' IDs start with it.
    fn name(&self) -> &'static str;

    fn help(&self) -> Vec<HelpEntry> {
        vec![]
    }

    fn commands(&self) -> Vec<CommandSpec> {
        vec![]
    }

    fn buttons(&self) -> Option<Box<dyn ButtonHandler>> {
        None
    }

    fn tools(&self) -> Vec<ToolSpec> {
        vec![]
    }

    fn jobs(&self) -> Vec<JobSpec> {
        vec![]
    }

    fn listener(&self) -> Option<Box<dyn EventListener>> {
        None
    }
}

/// Hears what happens in Discord.
#[async_trait]
pub trait EventListener: Send + Sync {
    async fn hear(&self, app: &App, event: &DiscordEvent) -> Result<()>;
}

/// A line of `/help`, shown to people who have the access.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HelpEntry {
    /// For example `/catchup [period] [channel]`.
    pub usage: &'static str,
    pub description: &'static str,
    pub access: AccessLevel,
}
