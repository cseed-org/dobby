use super::{Shared, fake};
use async_trait::async_trait;
use dobby_core::{
    Error, ErrorKind, Result,
    ports::model::{Model, ModelReply, ModelRequest},
};
use std::collections::VecDeque;

#[derive(Default)]
pub struct FakeModel(Shared<ModelState>);
fake!(FakeModel, ModelState);

/// Answers with `replies` in order, then as an endpoint that is down.
#[derive(Default)]
pub struct ModelState {
    pub replies: VecDeque<ModelReply>,
    pub requests: Vec<ModelRequest>,
}

#[async_trait]
impl Model for FakeModel {
    async fn complete(&self, request: &ModelRequest) -> Result<ModelReply> {
        self.0.call(|state| {
            state.requests.push(request.clone());
            state.replies.pop_front().ok_or(Error::new(ErrorKind::Unavailable, "asking the model"))
        })
    }
}
