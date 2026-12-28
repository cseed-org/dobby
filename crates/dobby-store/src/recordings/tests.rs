use super::*;
use crate::testing::{at, store};

fn new(officer: u64, meeting: &str, token: u8) -> NewRecording {
    NewRecording {
        meeting: meeting.into(),
        officer: UserId::new(officer),
        token: [token; 32],
        form_key: "key".into(),
    }
}

fn said(start_ms: u64, text: &str) -> Segment {
    Segment { start_ms, end_ms: start_ms + 500, text: text.into() }
}

/// Where the last piece ended, unless that was earlier.
fn end(ended_at: i64, at_ms: u64) -> RecordingEnd {
    RecordingEnd { ended_at: at(ended_at), at_ms, why: GapReason::Away }
}

async fn begin(store: &Store, new: NewRecording, now: i64) -> Recording {
    match store.recordings().begin(new, at(now)).await.unwrap() {
        Begun::New(recording) => recording,
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn the_club_has_one_at_a_time_and_its_officer_can_go_on() {
    let (store, _folder) = store();
    let first = begin(&store, new(1, "m1", 1), 0).await;
    for other in [new(2, "m1", 2), new(1, "m2", 2)] {
        let busy = store.recordings().begin(other, at(1)).await.unwrap();
        assert_eq!(busy, Begun::Busy(first.clone()));
    }
    let again = store.recordings().begin(new(1, "m1", 3), at(9)).await.unwrap();
    let Begun::Again(again) = again else { panic!("{again:?}") };
    assert_eq!((again.id, again.seen_at), (first.id, at(9)));
    assert_eq!(store.recordings().of([1; 32]).await.unwrap(), None, "the old cookie");
    assert_eq!(store.recordings().of([3; 32]).await.unwrap(), Some(again));

    // Until the last word is text, nobody else starts either.
    assert!(
        store.recordings().stop(first.id, Some(first.officer), end(10, 0), at(10)).await.unwrap()
    );
    assert!(
        !store.recordings().stop(first.id, None, end(11, 0), at(11)).await.unwrap(),
        "only once"
    );
    let busy = store.recordings().begin(new(1, "m1", 4), at(11)).await.unwrap();
    assert!(matches!(busy, Begun::Busy(_)), "{busy:?}");
    store.recordings().finish(first.id, vec![], vec![]).await.unwrap();
    begin(&store, new(2, "m2", 5), 12).await;

    let log = store.audit().latest(9).await.unwrap();
    let steps: Vec<_> = log.iter().rev().map(|entry| (&*entry.action, entry.actor)).collect();
    let (one, two) = (Some(UserId::new(1)), Some(UserId::new(2)));
    let expected = [
        ("recording.start", one),
        ("recording.go_on", one),
        ("recording.stop", one),
        ("recording.start", two),
    ];
    assert_eq!(steps, expected);
}

#[tokio::test]
async fn pieces_count_once_in_order_and_only_while_it_is_open() {
    let (store, _folder) = store();
    let id = begin(&store, new(1, "m1", 1), 0).await.id;
    let gap = RecordingGap { from_ms: 5_000, to_ms: 9_000, why: GapReason::Paused };
    let piece = |piece, text: &str| Progress {
        piece,
        heard_ms: u64::from(piece + 1) * 5_000,
        gaps: if piece == 1 { vec![gap] } else { vec![] },
        text: vec![said(u64::from(piece) * 5_000, text)],
    };
    let took = |new| store.recordings().took(id, new, at(5));
    assert!(took(piece(0, "Hello.")).await.unwrap());
    assert!(!took(piece(0, "Hello.")).await.unwrap(), "twice");
    assert!(!took(piece(2, "Bye.")).await.unwrap(), "out of order");
    assert!(took(piece(1, "Chairs.")).await.unwrap());
    let open = store.recordings().open().await.unwrap().unwrap();
    assert_eq!((open.next_piece, open.heard_ms, open.seen_at), (2, 10_000, at(5)));

    store.recordings().stop(id, None, end(6, 0), at(6)).await.unwrap();
    assert!(!took(piece(2, "Late.")).await.unwrap(), "ended");
    let state = store.recordings().finish(id, vec![said(12_000, "Bye.")], vec![]).await.unwrap();
    assert_eq!(state, RecordingState::Heard);
    let text = store.recordings().text(id).await.unwrap();
    let text: Vec<_> = text.iter().map(|said| said.text.expose()).collect();
    assert_eq!(text, ["Hello.", "Chairs.", "Bye."]);
    assert_eq!(store.recordings().gaps(id).await.unwrap(), [gap]);
}

#[tokio::test]
async fn gaps_that_touch_are_one() {
    let (store, _folder) = store();
    let id = begin(&store, new(1, "m1", 1), 0).await.id;
    let gap = |from_ms, to_ms, why| RecordingGap { from_ms, to_ms, why };
    let (lost, paused) = (GapReason::Lost, GapReason::Paused);
    let gaps = vec![
        gap(0, 0, lost),
        gap(5_000, 10_000, lost),
        gap(10_000, 10_000, lost),
        gap(10_000, 15_000, lost),
        gap(15_000, 20_000, paused),
    ];
    let piece = Progress { piece: 0, heard_ms: 20_000, gaps, text: vec![] };
    store.recordings().took(id, piece, at(20)).await.unwrap();
    let joined = [gap(0, 0, lost), gap(5_000, 15_000, lost), gap(15_000, 20_000, paused)];
    assert_eq!(store.recordings().gaps(id).await.unwrap(), joined);
}

#[tokio::test]
async fn silence_is_no_failure_but_lost_sound_without_a_word_is() {
    let (store, _folder) = store();
    let lost = RecordingGap { from_ms: 0, to_ms: 0, why: GapReason::Lost };
    for (token, gaps, expected) in
        [(1, vec![], RecordingState::Heard), (2, vec![lost], RecordingState::Failed)]
    {
        let id = begin(&store, new(1, &format!("m{token}"), token), 0).await.id;
        store.recordings().stop(id, None, end(1, 0), at(1)).await.unwrap();
        assert_eq!(store.recordings().finish(id, vec![], gaps).await.unwrap(), expected);
    }
}

#[tokio::test]
async fn nothing_of_a_deleted_one_is_left_in_the_files() {
    let (store, folder) = store();
    let on_disk = || {
        std::fs::read_dir(folder.path()).unwrap().any(|file| {
            let bytes = std::fs::read(file.unwrap().path()).unwrap();
            bytes.windows(8).any(|part| part == b"marigold")
        })
    };
    let record = async |token| {
        let id = begin(&store, new(1, "m1", token), 0).await.id;
        let text = vec![said(0, "marigold")];
        let piece = Progress { piece: 0, heard_ms: 5_000, gaps: vec![], text };
        store.recordings().took(id, piece, at(5)).await.unwrap();
        id
    };
    let id = record(1).await;
    assert!(on_disk());
    store.recordings().discard(id, at(6)).await.unwrap();
    assert!(!on_disk());

    // Its notes are made, or time is up.
    for (token, is_noted) in [(2, true), (3, false)] {
        let id = record(token).await;
        assert_eq!(store.recordings().give_up_before(at(999)).await.unwrap(), 0, "it goes on");
        store.recordings().stop(id, None, end(10, 0), at(10)).await.unwrap();
        store.recordings().finish(id, vec![], vec![]).await.unwrap();
        assert_eq!(store.recordings().give_up_before(at(9)).await.unwrap(), 0);
        assert!(on_disk());
        if is_noted {
            store.recordings().noted(id).await.unwrap();
        } else {
            assert_eq!(store.recordings().give_up_before(at(10)).await.unwrap(), 1);
        }
        assert!(!on_disk());
        let state = store.recordings().of([token; 32]).await.unwrap().unwrap().state;
        let expected = if is_noted { RecordingState::Noted } else { RecordingState::GivenUp };
        assert_eq!(state, expected);
        store.recordings().forget_before(at(10)).await.unwrap();
        assert_eq!(store.recordings().of([token; 32]).await.unwrap(), None);
    }
}

#[tokio::test]
async fn text_that_waits_for_its_notes_is_never_just_forgotten() {
    let (store, _folder) = store();
    let id = begin(&store, new(1, "m1", 1), 0).await.id;
    store.recordings().stop(id, None, end(1, 0), at(1)).await.unwrap();
    store.recordings().finish(id, vec![said(0, "Hello.")], vec![]).await.unwrap();
    store.recordings().forget_before(at(999)).await.unwrap();
    let waiting = store.recordings().unsettled().await.unwrap();
    assert_eq!(waiting.iter().map(|it| it.id).collect::<Vec<_>>(), [id]);
    // Another recording of the same meeting would replace its notes.
    let busy = store.recordings().begin(new(1, "m1", 2), at(2)).await.unwrap();
    assert!(matches!(busy, Begun::Busy(_)), "{busy:?}");
}

#[tokio::test]
async fn a_failure_is_told_once_and_not_during_the_next_try() {
    let (store, _folder) = store();
    let fail = async |token| {
        let id = begin(&store, new(1, "m1", token), 0).await.id;
        store.recordings().stop(id, None, end(1, 0), at(1)).await.unwrap();
        store.recordings().finish(id, vec![], vec![]).await.unwrap();
        store.recordings().give_up(id).await.unwrap();
        id
    };
    let id = fail(1).await;
    assert_eq!(store.recordings().unsettled().await.unwrap().len(), 1);
    for is_first in [true, false] {
        assert_eq!(store.recordings().hears_of_failure(id).await.unwrap(), is_first);
        assert_eq!(store.recordings().hears_of_wait(id).await.unwrap(), is_first);
    }
    store.recordings().settle(id).await.unwrap();
    assert!(store.recordings().unsettled().await.unwrap().is_empty());

    fail(2).await;
    begin(&store, new(1, "m1", 3), 2).await;
    assert!(store.recordings().unsettled().await.unwrap().is_empty());
}

#[tokio::test]
async fn what_is_missing_at_the_end_is_a_gap() {
    let (store, _folder) = store();
    for (token, end_ms, missing) in [(1, 5_900, 0), (2, 65_000, 1)] {
        let id = begin(&store, new(1, &format!("m{token}"), token), 0).await.id;
        let piece = Progress { heard_ms: 5_000, ..Progress::default() };
        store.recordings().took(id, piece, at(5)).await.unwrap();
        store.recordings().stop(id, None, end(70, end_ms), at(70)).await.unwrap();
        store.recordings().finish(id, vec![], vec![]).await.unwrap();
        let gap = RecordingGap { from_ms: 5_000, to_ms: end_ms, why: GapReason::Away };
        assert_eq!(store.recordings().gaps(id).await.unwrap(), vec![gap; missing]);
    }
}

#[tokio::test]
async fn the_day_counts_from_the_end_and_not_from_when_dobby_noticed() {
    let (store, _folder) = store();
    let id = begin(&store, new(1, "m1", 1), 0).await.id;
    store.recordings().stop(id, None, end(5, 0), at(80)).await.unwrap();
    store.recordings().finish(id, vec![said(0, "Hello.")], vec![]).await.unwrap();
    let [waiting] = &store.recordings().unsettled().await.unwrap()[..] else { panic!("one") };
    assert_eq!(waiting.ended_at, Some(at(5)));
    assert_eq!(store.recordings().give_up_before(at(4)).await.unwrap(), 0);
    assert_eq!(store.recordings().give_up_before(at(5)).await.unwrap(), 1);
    let log = store.audit().latest(1).await.unwrap();
    assert_eq!((&*log[0].action, log[0].at), ("recording.stop", at(80)));
}

#[tokio::test]
async fn the_log_tells_recordings_apart_also_when_the_first_is_forgotten() {
    let (store, _folder) = store();
    let first = begin(&store, new(1, "m1", 1), 0).await.id;
    store.recordings().discard(first, at(1)).await.unwrap();
    let second = begin(&store, new(1, "words that someone wrote", 2), 2).await.id;
    assert_ne!(first, second);
    let log = store.audit().latest(9).await.unwrap();
    let subjects: Vec<_> = log.iter().rev().map(|entry| entry.subject.as_str()).collect();
    assert_eq!(subjects, ["recording:1:m1", "recording:1:m1", "recording:2:"]);
}
