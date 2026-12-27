use super::*;
use dobby_core::ports::dashboard::NoteTarget;
use dobby_testkit::fakes::{FakeClock, FakeDashboard};

const SAM: UserId = UserId::new(1);
const KIM: UserId = UserId::new(2);
const STRANGER: UserId = UserId::new(3);

struct Setup {
    fake: Arc<FakeDashboard>,
    clock: Arc<FakeClock>,
    shared: Shared,
}

fn setup() -> Setup {
    let fake = Arc::new(FakeDashboard::default());
    fake.edit(|state| {
        state.officers = vec![FakeDashboard::officer("u1", SAM), FakeDashboard::officer("u2", KIM)];
        state.events = vec![FakeDashboard::event("e1", "Synthetic mixer")];
    });
    let clock = Arc::new(FakeClock::at("2026-12-26T12:00:00Z".parse().unwrap()));
    let shared = Shared::new(fake.clone(), clock.clone());
    Setup { fake, clock, shared }
}

impl Setup {
    async fn event(&self, reader: Reader) -> Result<Option<Event>> {
        self.shared.event(reader, "e1").await
    }

    /// How often the dashboard itself was asked.
    fn reads(&self) -> usize {
        self.fake.edit(|state| state.reads.len())
    }
}

#[tokio::test]
async fn an_answer_is_used_again_for_a_short_time() {
    let setup = setup();
    let sam = Reader::Officer(SAM);
    let first = setup.event(sam).await.unwrap();
    assert_eq!(setup.event(sam).await.unwrap(), first);
    assert_eq!(setup.reads(), 1);
    assert_eq!(FRESH.as_secs(), 30, "docs/privacy.md promises it");
    setup.clock.advance(FRESH);
    setup.event(sam).await.unwrap();
    assert_eq!(setup.reads(), 2);
    setup.clock.advance(-SignedDuration::from_hours(1));
    setup.event(sam).await.unwrap();
    assert_eq!(setup.reads(), 3, "a clock that was set back keeps nothing");
}

#[tokio::test]
async fn an_answer_for_one_person_is_not_given_to_someone_the_dashboard_refuses() {
    let setup = setup();
    setup.event(Reader::Dobby).await.unwrap();
    setup.event(Reader::Officer(SAM)).await.unwrap();
    for _ in 0..2 {
        let refused = setup.event(Reader::Officer(STRANGER)).await.unwrap_err();
        assert_eq!(refused.kind(), ErrorKind::NotAllowed);
    }
    // The dashboard was asked about Kim too, and accepted them.
    let before = setup.reads();
    setup.event(Reader::Officer(KIM)).await.unwrap();
    setup.event(Reader::Officer(KIM)).await.unwrap();
    assert_eq!(setup.reads(), before + 1);
}

#[tokio::test]
async fn an_officer_who_was_removed_is_refused_once_the_cache_is_old() {
    let setup = setup();
    setup.event(Reader::Officer(SAM)).await.unwrap();
    setup.fake.edit(|state| state.officers.retain(|officer| officer.id != "u1"));
    setup.clock.advance(FRESH);
    let refused = setup.event(Reader::Officer(SAM)).await.unwrap_err();
    assert_eq!(refused.kind(), ErrorKind::NotAllowed);
}

#[tokio::test]
async fn a_write_is_seen_at_once_also_when_it_failed() {
    let setup = setup();
    let sam = Reader::Officer(SAM);
    let seen = setup.event(sam).await.unwrap().unwrap().updated_at;
    let change = EventChange { name: Some("New name".into()), ..EventChange::default() };
    let by = |key| Approved::new(SAM, key);
    setup.shared.change_event(by("synthetic-1"), "e1", &seen, &change).await.unwrap();
    let event = setup.event(sam).await.unwrap().unwrap();
    assert_eq!(event.name.expose(), "New name");

    setup.fake.edit(|state| state.events[0].name = "Changed elsewhere".into());
    let error = setup.shared.change_event(by("synthetic-2"), "e1", &seen, &change).await;
    assert_eq!(error.unwrap_err().kind(), ErrorKind::Conflict);
    let event = setup.event(sam).await.unwrap().unwrap();
    assert_eq!(event.name.expose(), "Changed elsewhere");
}

#[tokio::test]
async fn days_are_those_of_the_person_who_asks() {
    let setup = setup();
    let day = Some(jiff::civil::date(2027, 1, 9));
    let days = EventQuery { from: day, to: day, ..EventQuery::default() };
    let ask = |person, query| setup.shared.events(Reader::Officer(person), query);
    let everything = EventQuery::default();
    for (query, reads) in [(&days, 2), (&everything, 1)] {
        // Both were accepted already.
        setup.event(Reader::Officer(SAM)).await.unwrap();
        setup.shared.projects(Reader::Officer(KIM)).await.unwrap();
        let before = setup.reads();
        for person in [SAM, KIM, SAM] {
            ask(person, query).await.unwrap();
        }
        assert_eq!(setup.reads(), before + reads);
    }
}

#[tokio::test]
async fn someone_who_was_just_refused_gets_nothing_from_the_cache() {
    let setup = setup();
    setup.event(Reader::Officer(SAM)).await.unwrap();
    setup.fake.edit(|state| state.officers.retain(|officer| officer.id != "u1"));
    assert!(setup.shared.purchases(SAM).await.is_err());
    let refused = setup.event(Reader::Officer(SAM)).await.unwrap_err();
    assert_eq!(refused.kind(), ErrorKind::NotAllowed);
}

#[tokio::test]
async fn a_failure_is_not_kept() {
    let setup = setup();
    setup.fake.fail_next(ErrorKind::Unavailable);
    assert!(setup.event(Reader::Officer(SAM)).await.is_err());
    assert!(setup.event(Reader::Officer(SAM)).await.unwrap().is_some());
}

#[tokio::test]
async fn programs_are_kept_and_notes_go_through() {
    let setup = setup();
    for _ in 0..2 {
        assert_eq!(setup.shared.programs(Reader::Officer(SAM)).await.unwrap(), []);
    }
    assert_eq!(setup.reads(), 1);
    let note = NewNote { target: NoteTarget::Event("e1".into()), body: "Synthetic".into() };
    let by = Approved::new(SAM, "synthetic-1");
    setup.shared.add_note(by, &note).await.unwrap();
    assert_eq!(setup.fake.edit(|state| state.notes.clone()), [note]);
    setup.shared.programs(Reader::Officer(SAM)).await.unwrap();
    assert_eq!(setup.reads(), 2);
}
