use dobby_core::ids::UserId;
use dobby_testkit::{contract, fakes::FakeMeetingNotes};

#[tokio::test]
async fn the_fake_keeps_the_contract() {
    let fake = FakeMeetingNotes::default();
    let [officer, other, left] = [1, 2, 3].map(UserId::new);
    fake.edit(|state| {
        let mut done = FakeMeetingNotes::planned("Last week");
        done.is_done = true;
        state.meetings.insert((officer, "m1".into()), FakeMeetingNotes::planned("Today"));
        state.meetings.insert((officer, "m0".into()), done);
        state.left.insert(left);
    });
    contract::recorder_notes(&fake, (officer, other, left), "m1", "m0").await;
    // A repeat with the same key is not told twice.
    assert_eq!(fake.edit(|state| state.progress.len()), 3);
}
