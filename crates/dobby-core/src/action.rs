//! Changes that wait for a person. An action is proposed with everything that will run, shown on a
//! card made from those stored values, approved, claimed once and then executed.
//!
//! ```text
//! pending ─claim─> executing ─┬─> done
//!    ├─cancel─> cancelled     ├─> failed    nothing happened
//!    └─expire─> expired       └─> unknown   it may have happened: never retried
//! ```

use crate::{Error, ErrorKind, Result, access::AccessLevel, ids::UserId};
use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::fmt;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActionState {
    Pending,
    Executing,
    Done,
    Failed,
    Unknown,
    Cancelled,
    Expired,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ActionEvent {
    /// All approvals are in and the execution starts.
    Claim,
    Succeed,
    /// It certainly did not happen.
    Fail,
    /// It may have happened: a timeout, a crash, an unclear answer.
    LoseTrack,
    Cancel,
    Expire,
}

impl ActionState {
    pub const ALL: [Self; 7] = [
        Self::Pending,
        Self::Executing,
        Self::Done,
        Self::Failed,
        Self::Unknown,
        Self::Cancelled,
        Self::Expired,
    ];

    /// The state after `event`. Everything the diagram above does not show is a conflict.
    pub fn after(self, event: ActionEvent) -> Result<Self> {
        Ok(match (self, event) {
            (Self::Pending, ActionEvent::Claim) => Self::Executing,
            (Self::Pending, ActionEvent::Cancel) => Self::Cancelled,
            (Self::Pending, ActionEvent::Expire) => Self::Expired,
            (Self::Executing, ActionEvent::Succeed) => Self::Done,
            (Self::Executing, ActionEvent::Fail) => Self::Failed,
            (Self::Executing, ActionEvent::LoseTrack) => Self::Unknown,
            _ => return Err(Error::new(ErrorKind::Conflict, "changing an action's state")),
        })
    }

    pub const fn is_final(self) -> bool {
        !matches!(self, Self::Pending | Self::Executing)
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Executing => "executing",
            Self::Done => "done",
            Self::Failed => "failed",
            Self::Unknown => "unknown",
            Self::Cancelled => "cancelled",
            Self::Expired => "expired",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|state| state.as_str() == text)
    }
}

/// Who has to approve.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalRule {
    /// The person who asked confirms.
    Requester,
    /// The person who asked confirms, then a different person of at least this level.
    RequesterAndSecond(AccessLevel),
}

impl ApprovalRule {
    pub const fn required(self) -> usize {
        match self {
            Self::Requester => 1,
            Self::RequesterAndSecond(_) => 2,
        }
    }

    /// Whether `approver` may give the next approval, after `already`.
    pub fn check(
        self,
        requester: UserId,
        already: &[UserId],
        approver: UserId,
        level: AccessLevel,
    ) -> Result<()> {
        let refuse = |kind, text| Err(Error::new(kind, "approving an action").told(text));
        match (self, already) {
            (_, []) if approver == requester => Ok(()),
            (_, []) => refuse(
                ErrorKind::NotAllowed,
                "The person who asked for this has to confirm it first.",
            ),
            (Self::RequesterAndSecond(_), [first]) if *first == approver => {
                refuse(ErrorKind::NotAllowed, "Someone else has to give the second approval.")
            }
            (Self::RequesterAndSecond(needed), [_]) if level < needed => {
                refuse(ErrorKind::NotAllowed, "You can't give the second approval for this.")
            }
            (Self::RequesterAndSecond(_), [_]) => Ok(()),
            _ => Err(Error::new(ErrorKind::Conflict, "approving an action")),
        }
    }

    /// Whether `by` may stop it before it runs: the person who asked, and whoever could give the second
    /// approval.
    pub fn check_stop(self, requester: UserId, by: UserId, level: AccessLevel) -> Result<()> {
        let text = match self {
            _ if by == requester => return Ok(()),
            Self::RequesterAndSecond(needed) if level >= needed => return Ok(()),
            Self::RequesterAndSecond(_) => {
                "Only the person who asked for this, or an officer, can reject it."
            }
            Self::Requester => "Only the person who asked for this can cancel it.",
        };
        Err(Error::new(ErrorKind::NotAllowed, "stopping an action").told(text))
    }
}

/// A write tool as the log of actions names it.
#[derive(Debug, PartialEq, Eq)]
pub struct KnownTool {
    pub name: &'static str,
    /// After "Asked to".
    pub does: &'static str,
    pub did: &'static str,
}

const fn known(name: &'static str, does: &'static str, did: &'static str) -> KnownTool {
    KnownTool { name, does, did }
}

/// Every write tool. The log takes names only from here, so that no stored or typed text gets into it.
pub const TOOLS: [KnownTool; 19] = [
    known("add_to_document", "add text to a document", "Added text to a document"),
    known("change_document_text", "change text in a document", "Changed text in a document"),
    known("change_meeting", "change a meeting", "Changed a meeting"),
    known("create_folder", "create a folder in Drive", "Created a folder in Drive"),
    known("create_document", "create a document", "Created a document"),
    known("create_meeting", "create a meeting", "Created a meeting"),
    known("delete_meeting", "delete a meeting", "Deleted a meeting"),
    known(
        "decide_luma_guest",
        "approve or decline a guest on Luma",
        "Approved or declined a guest on Luma",
    ),
    known("invite_on_luma", "invite people on Luma", "Invited people on Luma"),
    known("move_file", "move a file in Drive", "Moved a file in Drive"),
    known("post_instagram_story", "post an Instagram story", "Posted an Instagram story"),
    known("post_to_instagram", "post on Instagram", "Posted on Instagram"),
    known("post_to_linkedin", "post on LinkedIn", "Posted on LinkedIn"),
    known("reply_to_instagram_dm", "answer an Instagram DM", "Answered an Instagram DM"),
    known(
        "set_calendar_address",
        "change where their meeting invitations go",
        "Changed where their meeting invitations go",
    ),
    known("share_document", "share a file in Drive", "Shared a file in Drive"),
    known("submit_design_request", "send a design request", "Sent a design request"),
    known("submit_purchase_request", "send a purchase request", "Sent a purchase request"),
    known(
        "trash_document",
        "move a file in Drive to the trash",
        "Moved a file in Drive to the trash",
    ),
];

pub fn known_tool(name: &str) -> Option<&'static KnownTool> {
    TOOLS.iter().find(|tool| tool.name == name)
}

/// The exact parameters an approval covers, as JSON with sorted keys, so equal parameters are
/// equal text. `Debug` hides them.
#[derive(Clone, PartialEq, Eq)]
pub struct Parameters(String);

impl Parameters {
    pub fn new(value: &Value) -> Self {
        fn write(value: &Value, out: &mut String) {
            match value {
                Value::Object(map) => {
                    let mut entries: Vec<_> = map.iter().collect();
                    entries.sort_by_key(|(key, _)| *key);
                    out.push('{');
                    for (index, (key, value)) in entries.into_iter().enumerate() {
                        if index > 0 {
                            out.push(',');
                        }
                        out.push_str(&Value::from(key.as_str()).to_string());
                        out.push(':');
                        write(value, out);
                    }
                    out.push('}');
                }
                Value::Array(items) => {
                    out.push('[');
                    for (index, item) in items.iter().enumerate() {
                        if index > 0 {
                            out.push(',');
                        }
                        write(item, out);
                    }
                    out.push(']');
                }
                other => out.push_str(&other.to_string()),
            }
        }
        let mut text = String::new();
        write(value, &mut text);
        Self(text)
    }

    pub fn as_json(&self) -> &str {
        &self.0
    }

    pub fn value(&self) -> Result<Value> {
        serde_json::from_str(&self.0)
            .map_err(|error| Error::internal("reading an action's parameters").caused_by(error))
    }
}

impl fmt::Debug for Parameters {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("[hidden]")
    }
}

/// What to propose. The store adds the ID and the single-use nonce.
#[derive(Clone, Debug)]
pub struct NewAction {
    pub requester: UserId,
    /// The write tool that will run.
    pub tool: String,
    /// What it changes, for example `event:42`.
    pub target: String,
    pub parameters: Parameters,
    pub approval: ApprovalRule,
    /// How many files its card shows.
    pub files: u32,
    pub expires_at: Timestamp,
}

/// How an execution ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ActionOutcome {
    Done,
    Failed,
    Unknown,
}

impl ActionOutcome {
    /// A failed write counts as failed only if it certainly changed nothing.
    pub fn of<T>(result: &Result<T>) -> Self {
        match result {
            Ok(_) => Self::Done,
            Err(error) if error.kind().had_no_effect() => Self::Failed,
            Err(_) => Self::Unknown,
        }
    }

    pub const fn event(self) -> ActionEvent {
        match self {
            Self::Done => ActionEvent::Succeed,
            Self::Failed => ActionEvent::Fail,
            Self::Unknown => ActionEvent::LoseTrack,
        }
    }
}

#[cfg(test)]
mod tests;
