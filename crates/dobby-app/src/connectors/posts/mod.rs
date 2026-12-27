//! Public posts on Instagram and LinkedIn. The requester confirms, and then a different officer.
//! A post whose answer got lost ends as `unknown` and is never tried again.

mod commands;
mod instagram;
mod jpeg;
mod linkedin;
mod picture;

use crate::{
    Feature, HelpEntry,
    command::CommandSpec,
    tool::{Effect, ToolSpec, WriteTool},
};
use dobby_core::{
    Error, ErrorKind, Result, access::AccessLevel, action::ApprovalRule, output::Visibility,
    ports::model::ToolDefinition,
};
use serde_json::{Value, json};

pub struct Posts;

impl Feature for Posts {
    fn name(&self) -> &'static str {
        "posts"
    }

    fn help(&self) -> Vec<HelpEntry> {
        let entry =
            |usage, description| HelpEntry { usage, description, access: AccessLevel::Officer };
        vec![
            entry("/instagram posts", "List our latest Instagram posts"),
            entry("/instagram post", "Post a picture, after two officers confirm it"),
            entry("/instagram story", "Post a story, after two officers confirm it"),
            entry("/linkedin post", "Post on LinkedIn, after two officers confirm it"),
        ]
    }

    fn commands(&self) -> Vec<CommandSpec> {
        vec![
            CommandSpec::new::<commands::Instagram>(
                AccessLevel::Officer,
                Visibility::Private,
                commands::InstagramCommand,
            ),
            CommandSpec::new::<commands::LinkedIn>(
                AccessLevel::Officer,
                Visibility::Private,
                commands::LinkedInCommand,
            ),
        ]
    }

    fn tools(&self) -> Vec<ToolSpec> {
        vec![
            ToolSpec {
                definition: ToolDefinition {
                    name: "list_instagram_posts",
                    description: "Shows the club's latest Instagram posts, numbered from the newest",
                    parameters: object(&json!({}), &[]),
                },
                access: AccessLevel::Officer,
                effect: Effect::Read(Box::new(instagram::Recent)),
            },
            public(
                "post_to_instagram",
                "Drafts an Instagram post of the picture that the person attached, for two officers to \
                 confirm",
                object(
                    &json!({
                        "caption": {"type": "string", "description": "The complete caption, or empty"},
                    }),
                    &["caption"],
                ),
                instagram::Post,
            ),
            public(
                "post_instagram_story",
                "Drafts an Instagram story from the picture that the person attached, or from one of our \
                 posts, for two officers to confirm",
                object(
                    &json!({
                        "post_number": {
                            "type": ["integer", "null"],
                            "description": "Which of our posts, from list_instagram_posts. null if they \
                                            attached a picture",
                        },
                    }),
                    &["post_number"],
                ),
                instagram::Story,
            ),
            public(
                "post_to_linkedin",
                "Drafts a LinkedIn post for two officers to confirm",
                object(
                    &json!({"text": {"type": "string", "description": "The complete post"}}),
                    &["text"],
                ),
                linkedin::Post,
            ),
        ]
    }
}

fn object(properties: &Value, required: &[&str]) -> Value {
    json!({
        "type": "object",
        "properties": properties,
        "required": required,
        "additionalProperties": false,
    })
}

fn public(
    name: &'static str,
    description: &'static str,
    parameters: Value,
    tool: impl WriteTool + 'static,
) -> ToolSpec {
    ToolSpec {
        definition: ToolDefinition { name, description, parameters },
        access: AccessLevel::Officer,
        effect: Effect::Write(
            ApprovalRule::RequesterAndSecond(AccessLevel::Officer),
            Box::new(tool),
        ),
    }
}

const CONTEXT: &str = "preparing a public post";

fn invalid(told: &'static str) -> Error {
    Error::new(ErrorKind::InvalidInput, CONTEXT).told(told)
}

/// A field of the approved parameters.
fn parameter<'a>(parameters: &'a Value, name: &str) -> Result<&'a str> {
    parameters[name].as_str().ok_or(Error::new(ErrorKind::InvalidInput, "reading a public post"))
}

/// The service did not say what Dobby needs to know before it can post.
fn no_account() -> Error {
    Error::new(ErrorKind::Unavailable, CONTEXT)
        .told("Dobby couldn't find out which account it would post as. Try again later.")
}
