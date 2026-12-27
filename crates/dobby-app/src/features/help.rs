//! `/help`.

use crate::{
    App, Feature, HelpEntry,
    command::{CommandCall, CommandHandler, CommandSpec},
};
use async_trait::async_trait;
use dobby_core::{
    Result,
    access::AccessLevel,
    output::{Message, Visibility},
};
use twilight_interactions::command::{CommandModel, CreateCommand};

pub fn features() -> Vec<Box<dyn Feature>> {
    vec![Box::new(Help)]
}

struct Help;

/// What Dobby can do for you.
#[derive(CommandModel, CreateCommand)]
#[command(name = "help", desc = "See what Dobby can do for you")]
struct HelpCommand {}

impl Feature for Help {
    fn name(&self) -> &'static str {
        "help"
    }

    fn help(&self) -> Vec<HelpEntry> {
        vec![HelpEntry {
            usage: "/help",
            description: "See what Dobby can do for you",
            access: AccessLevel::Guest,
        }]
    }

    fn commands(&self) -> Vec<CommandSpec> {
        vec![
            CommandSpec::new::<HelpCommand>(AccessLevel::Guest, Visibility::Private, Help)
                .uncounted(),
        ]
    }
}

#[async_trait]
impl CommandHandler for Help {
    async fn run(&self, app: &App, call: CommandCall) -> Result<Message> {
        let mut message = Message::new("**What I can do for you**");
        for entry in app.registry.help(call.caller.level) {
            message = message.then(format!("\n`{}` {}", entry.usage, entry.description));
        }
        Ok(message.then("\nYou can also mention me in a channel or send me a DM."))
    }
}
