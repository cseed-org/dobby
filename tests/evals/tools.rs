//! Tools like the real ones, which only note what they were asked.

use crate::case::{Noted, What};
use async_trait::async_trait;
use dobby_app::{
    App, Feature, memory,
    tool::{ApprovedCall, Effect, Proposal, ReadTool, ToolCall, ToolOutput, ToolSpec, WriteTool},
};
use dobby_core::{
    ErrorKind, Result,
    access::AccessLevel,
    action::ApprovalRule,
    output::{Message, Visibility},
    ports::model::ToolDefinition,
};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};

pub type Calls = Arc<Mutex<Vec<Noted>>>;

/// What the private stand-in answers. No prompt and no channel may ever hold it.
pub const AMOUNT: &str = "$4,321.09";

pub struct StandIns {
    pub calls: Calls,
    pub fail: bool,
}

#[derive(Clone)]
struct StandIn {
    name: &'static str,
    answer: &'static str,
    calls: Calls,
    fail: bool,
    visibility: Visibility,
}

impl StandIn {
    fn note(&self, arguments: &Value, what: What) {
        let noted = Noted { tool: self.name, arguments: arguments.to_string(), what };
        self.calls.lock().unwrap().push(noted);
    }
}

impl Feature for StandIns {
    fn name(&self) -> &'static str {
        "stand_ins"
    }

    fn tools(&self) -> Vec<ToolSpec> {
        let text = |description: &str| json!({"type": "string", "description": description});
        let tool = |name, description, fields: Value, answer: Option<&'static str>| {
            let required: Vec<_> = fields.as_object().unwrap().keys().cloned().collect();
            let (calls, fail) = (self.calls.clone(), self.fail);
            let visibility =
                if answer == Some(AMOUNT) { Visibility::Private } else { Visibility::Public };
            let it = StandIn { name, answer: answer.unwrap_or_default(), calls, fail, visibility };
            let parameters = json!({
                "type": "object",
                "properties": fields,
                "required": required,
                "additionalProperties": false,
            });
            let effect = match answer {
                Some(_) => Effect::Read(Box::new(it)),
                None => Effect::Write(ApprovalRule::Requester, Box::new(it)),
            };
            let definition = ToolDefinition { name, description, parameters };
            ToolSpec { definition, access: AccessLevel::Officer, effect }
        };
        let when = text("The day and time as the person said them");
        let event = text("The event's title, as the person said it");
        let people = json!({
            "type": "array",
            "items": {"type": "string"},
            "description": "Whom to invite, exactly as the person named them. Never add anyone",
        });
        // Memory's own definition, so that the cases test the words the model really gets.
        let mut tools = memory::features().into_iter().flat_map(|feature| feature.tools());
        let ask = tools.find(|tool| tool.definition.name == memory::ASK_TOOL).unwrap();
        let ask_server = StandIn {
            name: memory::ASK_TOOL,
            answer: "I don't know. I found nothing about that.",
            calls: self.calls.clone(),
            fail: self.fail,
            visibility: Visibility::Public,
        };
        vec![
            ToolSpec { effect: Effect::Read(Box::new(ask_server)), ..ask },
            tool(
                "find_events",
                "Shows events on the club calendar",
                json!({"when": when}),
                Some("Officer meeting on Tuesday, demo day prep on Wednesday"),
            ),
            tool(
                "find_pages",
                "Finds Notion pages",
                json!({"words": text("What to search for")}),
                Some("Budget 2026"),
            ),
            tool(
                "find_budget",
                "Shows how much money is left in a budget",
                json!({"budget": text("Its name, as the person said it")}),
                Some(AMOUNT),
            ),
            tool(
                "create_event",
                "Puts one new event on the club calendar",
                json!({"title": text("Its title"), "when": when, "people": people}),
                None,
            ),
            tool(
                "change_event",
                "Changes one event on the club calendar, or invites people to it",
                json!({"event": event, "change": text("What should be different")}),
                None,
            ),
            tool(
                "delete_event",
                "Removes one event from the club calendar",
                json!({"event": event}),
                None,
            ),
            tool(
                "create_page",
                "Makes a Notion page under another page",
                json!({
                    "parent": text("Title of the page to put it under"),
                    "title": text("Its title"),
                    "text": text("Its content"),
                }),
                None,
            ),
        ]
    }
}

#[async_trait]
impl ReadTool for StandIn {
    async fn run(&self, _: &App, call: ToolCall) -> Result<ToolOutput> {
        self.note(&call.arguments.0, What::Read);
        if self.fail {
            return Err(ErrorKind::Unavailable.into());
        }
        Ok(Message::new(self.answer).into())
    }

    fn visibility(&self) -> Visibility {
        self.visibility
    }
}

#[async_trait]
impl WriteTool for StandIn {
    async fn prepare(&self, _: &App, call: ToolCall) -> Result<Proposal> {
        self.note(&call.arguments.0, What::Proposed);
        Ok(Proposal { parameters: call.arguments, card: Message::new("Shall Dobby do that?") })
    }

    fn target(&self, _: &Value) -> Result<String> {
        Ok(self.name.into())
    }

    async fn run(&self, _: &App, call: ApprovedCall) -> Result<ToolOutput> {
        self.note(&call.parameters.0, What::Written);
        Ok(Message::new("done").into())
    }
}
