use super::*;

const fn seconds(count: u64) -> Duration {
    Duration::from_secs(count)
}

#[test]
fn a_write_waits_as_long_as_it_was_told() {
    assert_eq!(next_wait(2, seconds(0), Some(seconds(1))), Some(seconds(1)));
    assert_eq!(next_wait(1, seconds(3), None), Some(USUAL_WAIT));
}

#[test]
fn nobody_waits_after_the_last_try() {
    assert_eq!(next_wait(0, seconds(0), Some(seconds(1))), None);
    assert_eq!(next_wait(0, seconds(0), None), None);
}

#[test]
fn all_tries_share_one_deadline() {
    assert_eq!(next_wait(1, seconds(40), Some(seconds(5))), Some(seconds(5)));
    assert_eq!(next_wait(1, seconds(40), Some(seconds(6))), None);
    assert_eq!(next_wait(2, seconds(0), Some(seconds(3600))), None);
    assert_eq!(next_wait(2, seconds(1), Some(Duration::MAX)), None);
}
