//! Whether a model can do what Dobby asks of it.

use dobby_app::agent::{ModelCheck, try_model};
use dobby_core::{
    ErrorKind,
    ports::model::{ModelReply, ModelToolCall},
    redaction::FromModel,
};
use dobby_testkit::fakes::FakeModel;

fn says(text: &str) -> ModelReply {
    ModelReply { text: FromModel::received(text), ..ModelReply::default() }
}

fn calls(name: &str) -> ModelReply {
    let call =
        ModelToolCall { id: "1".into(), name: name.into(), arguments: FromModel::received("{}") };
    ModelReply { tool_calls: vec![call], ..ModelReply::default() }
}

fn cut_off() -> ModelReply {
    ModelReply { cut_off: true, ..ModelReply::default() }
}

#[tokio::test]
async fn a_model_is_ready_only_if_it_does_all_that_dobby_asks() {
    let json = r#"{"ready": true}"#;
    for (replies, found) in [
        (vec![says("ready"), calls("check"), says(json)], ModelCheck::Ready),
        (vec![says("ready"), says("I call check.")], ModelCheck::NoTools),
        (vec![says("ready"), calls("other")], ModelCheck::NoTools),
        (vec![says("ready"), calls("check"), says("Yes!")], ModelCheck::NoJson),
        (vec![says("ready"), calls("check"), says(r#"{"ready": 1}"#)], ModelCheck::NoJson),
        (vec![cut_off()], ModelCheck::CutOff),
        (vec![says("ready"), cut_off()], ModelCheck::CutOff),
        (vec![says("ready"), calls("check"), cut_off()], ModelCheck::CutOff),
    ] {
        let model = FakeModel::default();
        model.edit(|state| state.replies = replies.into());
        assert_eq!(try_model(&model).await.unwrap(), found);
    }
}

#[tokio::test]
async fn a_refusal_is_told_from_an_endpoint_that_is_down() {
    let model = FakeModel::default();
    model.fail_next(ErrorKind::Internal);
    assert_eq!(try_model(&model).await.unwrap(), ModelCheck::Refused);
    model.edit(|state| state.replies = vec![ModelReply::default()].into());
    assert_eq!(try_model(&model).await.unwrap_err().kind(), ErrorKind::Unavailable, "empty");
    model.fail_next(ErrorKind::Timeout);
    assert_eq!(try_model(&model).await.unwrap_err().kind(), ErrorKind::Timeout);
}
