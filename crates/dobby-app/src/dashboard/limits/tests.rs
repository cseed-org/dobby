use super::*;
use dobby_testkit::fakes::FakeClock;

const SAM: UserId = UserId::new(1);
const KIM: UserId = UserId::new(2);

fn setup() -> (Arc<FakeClock>, Limits) {
    let clock = Arc::new(FakeClock::at("2026-12-26T12:00:00Z".parse().unwrap()));
    (clock.clone(), Limits::new(clock))
}

#[test]
fn one_person_cannot_use_up_everyones_share() {
    let (clock, limits) = setup();
    for _ in 0..PER_PERSON {
        limits.spend(SAM).unwrap();
    }
    assert_eq!(limits.spend(SAM).unwrap_err().kind(), ErrorKind::RateLimited);
    limits.spend(KIM).unwrap();
    clock.advance(MINUTE);
    limits.spend(SAM).unwrap();
    clock.advance(-MINUTE);
    limits.spend(SAM).unwrap();
}

#[test]
fn people_together_leave_a_share_for_dobbys_own_jobs() {
    let (_, limits) = setup();
    for number in 0..PER_EVERYONE {
        limits.spend(UserId::new(100 + number as u64)).unwrap();
    }
    assert_eq!(limits.spend(SAM).unwrap_err().kind(), ErrorKind::RateLimited);
}
