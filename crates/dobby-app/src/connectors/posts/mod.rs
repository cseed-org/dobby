//! Public posts on Instagram and LinkedIn. The requester confirms, and then a different officer.
//! A post whose answer got lost ends as `unknown` and is never tried again.

mod instagram;
mod linkedin;

use crate::{
    Feature,
    tool::{Effect, ToolSpec, WriteTool},
};
use dobby_core::{
    Error, ErrorKind, Result, access::AccessLevel, action::ApprovalRule,
    ports::model::ToolDefinition,
};
use serde_json::{Value, json};

pub struct Posts;

impl Feature for Posts {
    fn name(&self) -> &'static str {
        "posts"
    }

    fn tools(&self) -> Vec<ToolSpec> {
        let image =
            json!({"type": "string", "description": "Public https address of a JPEG image"});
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
                "Drafts an Instagram photo post for two officers to confirm",
                object(
                    &json!({
                        "image_url": image,
                        "caption": {"type": "string", "description": "The complete caption"},
                    }),
                    &["image_url", "caption"],
                ),
                instagram::Post,
            ),
            public(
                "post_instagram_story",
                "Drafts an Instagram story for two officers to confirm. Give either an image or the \
                 number of one of our posts",
                object(
                    &json!({
                        "image_url": image,
                        "post_number": {
                            "type": "integer",
                            "description": "Which of our posts, from list_instagram_posts",
                        },
                    }),
                    &[],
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
