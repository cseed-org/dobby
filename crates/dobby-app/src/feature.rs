use crate::{
    App,
    command::{ButtonSpec, CommandSpec},
    conversation::ConversationSpec,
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

    fn buttons(&self) -> Option<ButtonSpec> {
        None
    }

    fn conversation(&self) -> Option<ConversationSpec> {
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

/// Hears everything that happens in Discord, in order, to keep the database in step. Later events
/// wait for it, so do database work only and leave the rest to a job. To answer someone, use a
/// conversation instead.
#[async_trait]
pub trait EventListener: Send + Sync {
    /// After an error, an edit, a deletion or `Reconnected` is heard again later, by every listener:
    /// handle a repeat. After an error with a posted message, `Reconnected` is heard. Of two texts of a message, the one with the later `edited_at` counts.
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
