//! What the model may ask for. The model only names a tool and its arguments; code supplies who
//! asks, checks access, and renders the answer.

use crate::{App, Caller};
use async_trait::async_trait;
use dobby_core::{
    Hidden, Result,
    access::AccessLevel,
    action::ApprovalRule,
    ids::{ActionId, UserId},
    output::{Message, Visibility},
    ports::{dashboard::Approved, model::ToolDefinition},
    redaction::RedactedText,
};
use serde_json::Value;

pub struct ToolSpec {
    /// The name, description and arguments the model sees.
    pub definition: ToolDefinition,
    pub access: AccessLevel,
    pub effect: Effect,
}

pub enum Effect {
    Read(Box<dyn ReadTool>),
    /// Changes something. Runs only as an approved action, see [`crate::actions`].
    Write(ApprovalRule, Box<dyn WriteTool>),
}

#[async_trait]
pub trait ReadTool: Send + Sync {
    /// Checks the arguments again: a model wrote them.
    async fn run(&self, app: &App, call: ToolCall) -> Result<ToolOutput>;

    /// Who sees the answer when someone asks in a channel. A private one goes to their DMs. A public
    /// one is read by everyone there: use only what `Discord::visible_to_all_of` that channel
    /// allows, and nothing about the asker's own requests.
    fn visibility(&self) -> Visibility {
        Visibility::Private
    }
}

#[async_trait]
pub trait WriteTool: Send + Sync {
    /// Whether the model may be offered it. If not, only Dobby's own code proposes it.
    fn for_model(&self) -> bool {
        true
    }

    /// Checks the model's arguments and says what exactly would happen. Changes nothing.
    async fn prepare(&self, app: &App, call: ToolCall) -> Result<Proposal>;

    /// What these parameters change, for example `event:42`. It is stored with the approval and
    /// derived again before [`run`](Self::run).
    fn target(&self, parameters: &Value) -> Result<String>;

    /// Does what was approved. Everything it needs, such as the channel to post in, is in the
    /// parameters. A failure after which it may have happened needs a kind that says so.
    async fn run(&self, app: &App, call: ApprovedCall) -> Result<ToolOutput>;
}

/// `Debug` hides the arguments.
#[derive(Clone, Debug)]
pub struct ToolCall {
    pub caller: Caller,
    pub arguments: Hidden<Value>,
}

/// What people are asked to approve.
#[derive(Clone, Debug)]
pub struct Proposal {
    /// All that [`WriteTool::run`] will get.
    pub parameters: Hidden<Value>,
    /// Shows every parameter that matters, and for a change the old value too. Use
    /// [`Message::exact`] for what will be posted or sent. The buttons are added later.
    pub card: Message,
}

/// `Debug` hides the parameters.
#[derive(Clone, Debug)]
pub struct ApprovedCall {
    pub action: ActionId,
    /// Give it to services that ignore a repeated key.
    pub key: String,
    pub requester: UserId,
    /// The requester's level now.
    pub level: AccessLevel,
    pub parameters: Hidden<Value>,
}

impl ApprovedCall {
    /// What every change on the dashboard needs.
    pub fn for_dashboard(&self) -> Approved<'_> {
        Approved::new(self.requester, &self.key)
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
