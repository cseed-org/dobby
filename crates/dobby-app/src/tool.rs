//! What the model may ask for. The model only names a tool and its arguments; code supplies who
//! asks, checks access, and renders the answer.

use crate::{App, Caller};
use async_trait::async_trait;
use dobby_core::{
    Error, ErrorKind, Hidden, Result,
    access::AccessLevel,
    action::ApprovalRule,
    form::{Answers, Field},
    ids::{ActionId, UserId},
    output::{Message, Visibility},
    ports::{dashboard::Approved, discord::Attachment, model::ToolDefinition},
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
    /// Changes something. Runs only as an approved action, see [`crate::actions`]. The rule is the least
    /// that is needed: see [`WriteTool::needs_second`].
    Write(ApprovalRule, Box<dyn WriteTool>),
}

impl Effect {
    /// Who has to approve a write with these parameters.
    pub fn rule_for(&self, parameters: &Value) -> Option<ApprovalRule> {
        match self {
            Self::Read(_) => None,
            Self::Write(ApprovalRule::Requester, tool) if tool.needs_second(parameters) => {
                Some(ApprovalRule::RequesterAndSecond(AccessLevel::Officer))
            }
            Self::Write(rule, _) => Some(*rule),
        }
    }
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

    /// Whether a second officer has to approve these parameters, though the tool's rule asks only for the
    /// requester. It reads what [`prepare`](Self::prepare) found out and put there, never the model's
    /// words. The rule is stored with the action and derived again before [`run`](Self::run). Without a
    /// clear answer in the parameters, return true.
    fn needs_second(&self, _: &Value) -> bool {
        false
    }

    /// What people can change on the card before they approve it, filled in with these parameters.
    /// `None` if nothing. A file can't be changed.
    fn fields(&self, _: &Value) -> Option<Vec<Field>> {
        None
    }

    /// The arguments for a new [`prepare`](Self::prepare), from the old parameters and what someone
    /// filled in the [`fields`](Self::fields). The caller's channel is then where the card is, which
    /// can be a DM: take the channel that the action is about from the old parameters.
    fn edited(&self, _: Value, _: &Answers) -> Result<Value> {
        Err(Error::new(ErrorKind::InvalidInput, "editing an action"))
    }

    /// Does what was approved. Everything it needs, such as the channel to post in, is in the
    /// parameters. A failure after which it may have happened needs a kind that says so.
    async fn run(&self, app: &App, call: ApprovedCall) -> Result<ToolOutput>;
}

/// `Debug` hides the arguments.
#[derive(Clone, Debug)]
pub struct ToolCall {
    pub caller: Caller,
    pub arguments: Hidden<Value>,
    /// What the person attached to their message or command. Code fills it in, never the model.
    pub files: Vec<Attachment>,
}

/// What people are asked to approve.
#[derive(Clone, Debug)]
pub struct Proposal {
    /// All that [`WriteTool::run`] will get.
    pub parameters: Hidden<Value>,
    /// Shows every parameter that matters, and for a change the old value too. Use
    /// [`Message::exact`] for what will be posted or sent, [`Message::link`] for a document that people
    /// should open first, and [`Message::file`] for a file that is part of it. The buttons are added
    /// later.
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
    /// The files on the card, exactly as the approvers saw them, with addresses that work now. If one is
    /// missing or can't be read, the tool doesn't run.
    pub files: Vec<Attachment>,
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
