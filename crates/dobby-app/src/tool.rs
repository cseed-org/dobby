//! What the model may ask for. The model only names a tool and its arguments; code supplies who
//! asks, checks access, and renders the answer.

use crate::{App, Caller};
use async_trait::async_trait;
use dobby_core::{
    Result, access::AccessLevel, action::ApprovalRule, output::Message,
    ports::model::ToolDefinition, redaction::RedactedText,
};
use serde_json::Value;
use std::fmt;

pub struct ToolSpec {
    /// The name, description and arguments the model sees.
    pub definition: ToolDefinition,
    pub access: AccessLevel,
    pub effect: Effect,
    pub handler: Box<dyn ToolHandler>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Effect {
    Read,
    /// Changes something. Runs only from an approved action, see [`crate::actions`].
    Write(ApprovalRule),
}

#[async_trait]
pub trait ToolHandler: Send + Sync {
    /// Checks the arguments again: a model wrote them.
    async fn run(&self, app: &App, call: ToolCall) -> Result<ToolOutput>;
}

/// `Debug` hides the arguments.
#[derive(Clone)]
pub struct ToolCall {
    pub caller: Caller,
    pub arguments: Value,
}

impl fmt::Debug for ToolCall {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ToolCall").field("caller", &self.caller).finish_non_exhaustive()
    }
}

#[derive(Clone, Debug)]
pub struct ToolOutput {
    /// What the person sees, made by code.
    pub message: Message,
    /// What the model may read of it, if anything. Never finance data or member contacts.
    pub for_model: Option<RedactedText>,
    /// For a write: the ID the other service gave the result.
    pub external_id: Option<String>,
}

impl From<Message> for ToolOutput {
    fn from(message: Message) -> Self {
        Self { message, for_model: None, external_id: None }
    }
}
