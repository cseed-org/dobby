use dobby_testkit::{contract, fakes::FakeTranscriber};

#[tokio::test]
async fn the_fake_keeps_the_contract() {
    let fake = FakeTranscriber::default();
    contract::transcriber(&fake).await;
    assert_eq!(fake.edit(|state| state.samples_heard), 16_000);
}
