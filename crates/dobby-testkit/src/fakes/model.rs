use super::{Shared, fake};
use crate::schemas;
use async_trait::async_trait;
use dobby_core::{
    Error, ErrorKind, Result,
    ports::model::{Model, ModelReply, ModelRequest, OutputFormat},
    redaction::FromModel,
};
use std::collections::VecDeque;

#[derive(Default)]
pub struct FakeModel(Shared<ModelState>);
fake!(FakeModel, ModelState);

/// Answers with `replies` in order, then as an endpoint that is down. A request with a schema that some
/// provider would refuse fails the test.
#[derive(Default)]
pub struct ModelState {
    pub replies: VecDeque<ModelReply>,
    pub requests: Vec<ModelRequest>,
}

impl FakeModel {
    /// Adds an answer with this text.
    pub fn will_say(&self, text: impl Into<String>) {
        let reply = ModelReply { text: FromModel::received(text), ..ModelReply::default() };
        self.edit(|state| state.replies.push_back(reply));
    }
}

#[async_trait]
impl Model for FakeModel {
    async fn complete(&self, request: &ModelRequest) -> Result<ModelReply> {
        let wrong = match &request.output {
            OutputFormat::Json { name, schema } => schemas::wrong(name, schema),
            OutputFormat::Tools(tools) => {
                tools.iter().flat_map(|tool| schemas::wrong(tool.name, &tool.parameters)).collect()
            }
            OutputFormat::Text => vec![],
        };
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
        self.0.call(|state| {
            state.requests.push(request.clone());
            state.replies.pop_front().ok_or(Error::new(ErrorKind::Unavailable, "asking the model"))
        })
    }
}
