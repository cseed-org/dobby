use dobby_core::{
    ports::model::{ModelReply, ModelToolCall},
    redaction::FromModel,
};
use dobby_testkit::{contract, fakes::FakeModel};

#[tokio::test]
async fn the_fake_keeps_the_contract() {
    let fake = FakeModel::default();
    let call = ModelToolCall {
        id: "call-1".into(),
        name: "lookup".into(),
        arguments: FromModel::received(r#"{"id": 1}"#),
    };
    fake.edit(|state| {
        state.replies.extend([
            ModelReply { text: FromModel::received("pong"), ..ModelReply::default() },
            ModelReply { tool_calls: vec![call], ..ModelReply::default() },
            ModelReply { cut_off: true, ..ModelReply::default() },
        ]);
    });
    contract::model(&fake).await;
}
