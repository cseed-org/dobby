use crate::{
    App, Caller, Feature, HelpEntry,
    command::{ButtonSpec, CommandSpec},
    conversation::{ConversationHandler, ConversationSpec},
    feature::EventListener,
    jobs::JobSpec,
    tool::{Effect, ToolCall, ToolOutput, ToolSpec},
};
use dobby_core::{
    Error, ErrorKind, Hidden, Result, access::AccessLevel, ports::model::ToolDefinition,
};
use serde_json::Value;
use std::collections::BTreeMap;
use twilight_model::application::command::Command;

/// Everything the features registered, by name.
#[derive(Default)]
pub struct Registry {
    help: Vec<HelpEntry>,
    commands: BTreeMap<String, CommandSpec>,
    buttons: BTreeMap<&'static str, ButtonSpec>,
    conversations: Vec<ConversationSpec>,
    tools: BTreeMap<&'static str, ToolSpec>,
    jobs: BTreeMap<&'static str, JobSpec>,
    listeners: Vec<(&'static str, Box<dyn EventListener>)>,
}

impl Registry {
    /// Fails when two features use the same name for something.
    pub fn new(features: &[Box<dyn Feature>]) -> Result<Self> {
        let mut registry = Self::default();
        let mut names = std::collections::BTreeSet::new();
        for feature in features {
            let name = feature.name();
            let is_plain = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_';
            if name.is_empty() || !name.chars().all(is_plain) || !names.insert(name) {
                return Err(Error::internal("registering features: bad or repeated feature name"));
            }
            registry.help.extend(feature.help());
            for command in feature.commands() {
                let key = command.command.name.clone();
                insert(&mut registry.commands, key, command)?;
            }
            for tool in feature.tools() {
                insert(&mut registry.tools, tool.definition.name, tool)?;
            }
            for job in feature.jobs() {
                insert(&mut registry.jobs, job.name, job)?;
            }
            registry.buttons.extend(feature.buttons().map(|buttons| (name, buttons)));
            registry.conversations.extend(feature.conversation());
            registry.listeners.extend(feature.listener().map(|listener| (name, listener)));
        }
        let is_chat =
            |spec: &&ConversationSpec| matches!(spec.handler, ConversationHandler::Chat(_));
        if registry.conversations.iter().filter(is_chat).count() > 1 {
            return Err(Error::internal("registering features: two of them want every chat"));
        }
        Ok(registry)
    }

    /// The help lines for someone with this access.
    pub fn help(&self, level: AccessLevel) -> impl Iterator<Item = &HelpEntry> {
        self.help.iter().filter(move |entry| entry.access <= level)
    }

    /// For registering with Discord.
    pub fn discord_commands(&self) -> Vec<Command> {
        self.commands.values().map(|spec| spec.command.clone()).collect()
    }

    pub fn command(&self, name: &str) -> Option<&CommandSpec> {
        self.commands.get(name)
    }

    pub fn buttons(&self, feature: &str) -> Option<&ButtonSpec> {
        self.buttons.get(feature)
    }

    pub fn conversations(&self) -> impl Iterator<Item = &ConversationSpec> {
        self.conversations.iter()
    }

    pub fn listeners(&self) -> impl Iterator<Item = (&'static str, &dyn EventListener)> {
        self.listeners.iter().map(|(feature, listener)| (*feature, &**listener))
    }

    pub fn tool(&self, name: &str) -> Option<&ToolSpec> {
        self.tools.get(name)
    }

    /// The tools to offer the model for this person. Offer a few at a time.
    pub fn tool_definitions(&self, level: AccessLevel) -> Vec<ToolDefinition> {
        let is_offered = |tool: &&ToolSpec| match &tool.effect {
            Effect::Read(_) => true,
            Effect::Write(_, write) => write.for_model(),
        };
        let allowed = self.tools.values().filter(|tool| tool.access <= level).filter(is_offered);
        allowed.map(|tool| tool.definition.clone()).collect()
    }

    pub fn job(&self, name: &str) -> Option<&JobSpec> {
        self.jobs.get(name)
    }

    pub fn jobs(&self) -> impl Iterator<Item = &JobSpec> {
        self.jobs.values()
    }
}

fn insert<K: Ord, V>(map: &mut BTreeMap<K, V>, key: K, value: V) -> Result<()> {
    match map.insert(key, value) {
        None => Ok(()),
        Some(_) => Err(Error::internal("registering features: a name is used twice")),
    }
}

impl App {
    /// Runs a tool that only reads. A write is refused here: it needs an approved action.
    pub async fn read_with_tool(
        &self,
        name: &str,
        caller: Caller,
        arguments: Value,
    ) -> Result<ToolOutput> {
        let context = "running a tool";
        let tool = self.registry.tool(name).ok_or(Error::new(ErrorKind::NotFound, context))?;
        match &tool.effect {
            Effect::Read(handler) if tool.access <= caller.level => {
                handler
                    .run(self, ToolCall { caller, arguments: Hidden(arguments), files: vec![] })
                    .await
            }
            _ => Err(Error::new(ErrorKind::NotAllowed, context)),
        }
    }
}
