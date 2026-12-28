//! Dobby's client and the process together, with a made-up model: see `src/bin/pretend.rs`.
#![cfg(target_os = "linux")]
#![allow(clippy::unwrap_used, clippy::panic, clippy::print_stdout)]

use dobby_app::meetings::transcriber::{Limits, ProcessTranscriber};
use dobby_core::{
    Error, ErrorKind,
    ports::transcriber::{Transcriber, TranscriptionSession},
    transcription::{Passage, Segment},
};
use dobby_testkit::contract;
use std::{path::PathBuf, time::Duration};

const SECOND: usize = 16_000;

fn pretend() -> PathBuf {
    env!("CARGO_BIN_EXE_pretend").into()
}

fn limits() -> Limits {
    let silent = Duration::from_secs(2);
    Limits {
        start: Duration::from_secs(20),
        push: Duration::from_secs(20),
        silent,
        still_here: Duration::from_millis(50),
        rest: Duration::ZERO,
    }
}

fn with(model: &str, limits: Limits) -> ProcessTranscriber {
    ProcessTranscriber::new(pretend(), model.into(), limits)
}

/// Seconds of sound this loud.
fn sound(loudness: i16, seconds: usize) -> Vec<i16> {
    vec![loudness; seconds * SECOND]
}

/// `None` is a gap. In seconds, because a piece has a moment of silence before and after it.
type Expected = (Option<&'static str>, u64, u64);

const fn said(start: u64, end: u64, text: &'static str) -> Expected {
    (Some(text), start, end)
}

const fn gap(start: u64, end: u64) -> Expected {
    (None, start, end)
}

#[track_caller]
fn check(found: &[Passage], expected: &[Expected]) {
    let is_near = |ms: u64, seconds: u64| ms.abs_diff(seconds * 1000) <= 700;
    let is_right = |found: &Passage, (text, start, end): &Expected| match found {
        Passage::Speech(Segment { start_ms, end_ms, text: found }) => {
            is_near(*start_ms, *start) && is_near(*end_ms, *end) && *text == Some(found.expose())
        }
        Passage::Gap { start_ms, end_ms } => {
            is_near(*start_ms, *start) && is_near(*end_ms, *end) && text.is_none()
        }
    };
    let is_all_right = found.len() == expected.len()
        && found.iter().zip(expected).all(|(found, expected)| is_right(found, expected));
    let shown: Vec<_> = found
        .iter()
        .map(|passage| match passage {
            Passage::Speech(it) => (Some(it.text.expose()), it.start_ms, it.end_ms),
            Passage::Gap { start_ms, end_ms } => (None, *start_ms, *end_ms),
        })
        .collect();
    assert!(is_all_right, "{shown:?} instead of {expected:?}");
}

/// Collects until the text is this far.
async fn until(session: &mut dyn TranscriptionSession, done_ms: u64) -> Vec<Passage> {
    let mut found = vec![];
    for _ in 0..1000 {
        let news = session.heard().await.unwrap();
        found.extend(news.passages);
        if news.done_ms >= done_ms {
            return found;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("the text never got to {done_ms}");
}

/// The IDs of the running programs that this test started: each test has a thread of its own.
fn children() -> Vec<String> {
    let own = std::fs::read_to_string("/proc/thread-self/children").unwrap();
    own.split_whitespace().map(str::to_owned).collect()
}

#[tokio::test]
async fn it_keeps_the_contract() {
    contract::transcriber(&with("", limits())).await;
}

#[tokio::test]
async fn text_comes_during_the_meeting_in_order_and_with_its_times() {
    let mut session = with("", limits()).start().await.unwrap();
    session.push(&sound(0, 3)).await.unwrap();
    session.push(&sound(7, 2)).await.unwrap();
    session.push(&sound(0, 2)).await.unwrap();
    check(&until(&mut *session, 5500).await, &[said(3, 5, "loud 7")]);
    session.push(&sound(9, 1)).await.unwrap();
    // Somebody still speaks when it ends, and longer than the model can take at once.
    session.push(&sound(9, 30)).await.unwrap();
    let rest = session.finish().await.unwrap();
    let [Passage::Speech(first), Passage::Speech(second)] = &rest[..] else { panic!("{rest:?}") };
    assert!((6400..=7000).contains(&first.start_ms) && second.end_ms == 38_000);
    assert_eq!(first.end_ms, second.start_ms);
}

#[tokio::test]
async fn noise_without_words_gives_no_text() {
    let mut session = with("", limits()).start().await.unwrap();
    session.push(&sound(669, 2)).await.unwrap();
    assert_eq!(session.finish().await.unwrap(), []);
}

/// The library had no answer for it, and the process goes on.
#[tokio::test]
async fn a_piece_without_an_answer_is_a_gap() {
    let mut session = with("", limits()).start().await.unwrap();
    let id = children().pop().unwrap();
    for loudness in [1, 670, 2] {
        session.push(&sound(loudness, 2)).await.unwrap();
        session.push(&sound(0, 2)).await.unwrap();
    }
    let found = until(&mut *session, 11_000).await;
    check(&found, &[said(0, 2, "loud 1"), gap(4, 6), said(8, 10, "loud 2")]);
    assert_eq!(children(), [id]);
}

/// Dies of a panic, of a crash in the library, and because Dobby ends it when it hangs.
#[tokio::test]
async fn a_process_that_breaks_off_loses_only_what_was_not_text_yet() {
    for loudness in [666, 667, 668] {
        // The first two are noticed at once, not only because nothing comes any more.
        let silent = Duration::from_secs(if loudness == 668 { 2 } else { 600 });
        let mut session = with("", Limits { silent, ..limits() }).start().await.unwrap();
        session.push(&sound(5, 2)).await.unwrap();
        session.push(&sound(0, 2)).await.unwrap();
        let mut found = until(&mut *session, 3000).await;
        session.push(&sound(loudness, 1)).await.unwrap();
        session.push(&sound(0, 2)).await.unwrap();
        found.extend(until(&mut *session, 6900).await);
        session.push(&sound(6, 1)).await.unwrap();
        found.extend(session.finish().await.unwrap());
        // The silence before it was done with, but for the last moment.
        check(&found, &[said(0, 2, "loud 5"), gap(4, 7), said(7, 8, "loud 6")]);
    }
}

#[tokio::test]
async fn one_that_breaks_off_at_the_end_or_again_and_again_still_gives_what_there_is() {
    let mut session = with("", limits()).start().await.unwrap();
    session.push(&sound(5, 2)).await.unwrap();
    session.push(&sound(0, 2)).await.unwrap();
    session.push(&sound(667, 1)).await.unwrap();
    let found = session.finish().await.unwrap();
    check(&found, &[said(0, 2, "loud 5"), gap(4, 5)]);

    let mut session = with("", limits()).start().await.unwrap();
    let mut pushed = 0;
    while session.push(&[sound(667, 1), sound(0, 1)].concat()).await.is_ok() {
        pushed += 2000;
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(pushed < 1_000_000, "it goes on forever");
    }
    assert_eq!(session.finish().await.unwrap(), [Passage::Gap { start_ms: 0, end_ms: pushed }]);
}

async fn refusal(transcriber: ProcessTranscriber) -> Error {
    match transcriber.start().await {
        Ok(_) => panic!("it started"),
        Err(error) => error,
    }
}

#[tokio::test]
async fn it_says_why_it_cannot_start() {
    for (model, kind, told) in [
        ("missing", ErrorKind::NotConfigured, "speech model isn't installed"),
        ("unlocked", ErrorKind::NotConfigured, "keep the audio off the disk"),
        ("open", ErrorKind::NotConfigured, "close the speech program off"),
        ("full", ErrorKind::Unavailable, "short of memory"),
        ("unbuilt", Error::not_built("").kind(), ""),
        ("broken", ErrorKind::Internal, ""),
    ] {
        let error = refusal(with(model, limits())).await;
        assert_eq!(error.kind(), kind, "{model}");
        assert!(error.user_text().contains(told), "{model}: {}", error.user_text());
    }
    let short = Limits { start: Duration::from_millis(300), ..limits() };
    assert_eq!(refusal(with("hangs", short)).await.kind(), ErrorKind::Timeout);
    // Whoever asks again and again is refused at once, for a while.
    for (model, start) in [("full", 20_000), ("hangs", 300)] {
        let start = Duration::from_millis(start);
        let resting = with(model, Limits { start, rest: Duration::from_secs(600), ..limits() });
        for told in ["", "in a minute"] {
            let Err(error) = resting.start().await else { panic!("it started") };
            assert!(error.user_text().contains(told), "{model}: {}", error.user_text());
        }
    }
    let gone = ProcessTranscriber::new("/nowhere/program".into(), "".into(), limits());
    assert_eq!(refusal(gone).await.kind(), ErrorKind::NotConfigured);
}

/// Another program in its place, see `nonsense.sh`. It never ends by itself, so waiting for it would
/// be a `Timeout`.
#[tokio::test]
async fn one_that_talks_nonsense_or_does_not_listen_is_ended() {
    let patient = Limits { silent: Duration::from_secs(60), ..limits() };
    for model in ["unready", "babbles"] {
        assert_eq!(
            refusal(stand_in(model, patient)).await.kind(),
            ErrorKind::Unavailable,
            "{model}"
        );
    }
    for model in ["hasty", "deaf"] {
        let mut session = stand_in(model, patient).start().await.unwrap();
        let (pushed, refused) = push_until_refused(&mut *session).await;
        assert_eq!(refused, ErrorKind::Unavailable, "{model}");
        let lost = [Passage::Gap { start_ms: 0, end_ms: pushed * 1000 }];
        assert_eq!(session.finish().await.unwrap(), lost, "{model}");
    }
}

fn stand_in(model: &str, limits: Limits) -> ProcessTranscriber {
    let program = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/nonsense.sh");
    ProcessTranscriber::new(program.into(), model.into(), limits)
}

/// Pushes until nothing more is taken. Returns how many seconds were, and why it ended.
async fn push_until_refused(session: &mut dyn TranscriptionSession) -> (u64, ErrorKind) {
    for pushed in 0..1000 {
        if let Err(error) = session.push(&sound(1, 1)).await {
            return (pushed, error.kind());
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("it goes on forever");
}

/// The next process would take the memory that is short, again and again.
#[tokio::test]
async fn without_memory_no_other_one_starts_for_a_while() {
    let rest = Duration::from_secs(600);
    let transcriber = stand_in("full", Limits { rest, ..limits() });
    let mut session = transcriber.start().await.unwrap();
    let first = children();
    let (pushed, _) = push_until_refused(&mut *session).await;
    assert!(children().iter().all(|id| first.contains(id)), "it started again");
    let lost = [Passage::Gap { start_ms: 0, end_ms: pushed * 1000 }];
    assert_eq!(session.finish().await.unwrap(), lost);
    let Err(refused) = transcriber.start().await else { panic!("it started") };
    assert!(refused.user_text().contains("in a minute"), "{}", refused.user_text());
}

#[tokio::test]
async fn one_that_never_stops_talking_does_not_fill_the_memory() {
    let mut session = stand_in("floods", limits()).start().await.unwrap();
    push_until_refused(&mut *session).await;
    let found = session.finish().await.unwrap();
    // The most that is kept, and what each process says before it is ended.
    assert!((10_000..200_000).contains(&found.len()), "{}", found.len());
}

#[tokio::test]
async fn there_is_one_recording_at_a_time_and_its_process_ends_with_it() {
    let transcriber = with("", limits());
    let mut session = transcriber.start().await.unwrap();
    session.push(&sound(1, 1)).await.unwrap();
    let Err(second) = transcriber.start().await else { panic!("two at a time") };
    assert_eq!(second.kind(), ErrorKind::Conflict);
    let id = children().pop().unwrap();
    drop(session);
    // At once, though the first may take a moment to end.
    let _next = transcriber.start().await.unwrap();
    until_ended(&id).await;
}

async fn until_ended(id: &str) {
    for _ in 0..500 {
        let status = std::fs::read_to_string(format!("/proc/{id}/stat"));
        if !status.is_ok_and(|status| !status.contains(") Z ")) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("it is still running");
}

fn freeze(id: &str) {
    let done = std::process::Command::new("sh").args(["-c", &format!("kill -STOP {id}")]).status();
    assert!(done.unwrap().success());
}

/// It takes nothing more from its pipe, as one that the system has stopped.
#[tokio::test]
async fn one_that_is_stuck_is_ended_and_nothing_waits_for_it() {
    let short =
        Limits { push: Duration::from_millis(300), silent: Duration::from_secs(60), ..limits() };
    let mut session = with("", short).start().await.unwrap();
    session.push(&sound(5, 2)).await.unwrap();
    session.push(&sound(0, 2)).await.unwrap();
    let mut found = until(&mut *session, 3000).await;
    let id = children().pop().unwrap();
    freeze(&id);
    let mut pushed = 4;
    let refused = loop {
        match session.push(&sound(1, 5)).await {
            Ok(()) => pushed += 5,
            Err(error) => break error,
        }
        assert!(pushed < 60, "it takes audio forever");
    };
    assert_eq!(refused.kind(), ErrorKind::Timeout);
    until_ended(&id).await;
    // First what there is, then that nothing more comes.
    found.extend(session.heard().await.unwrap().passages);
    check(&found, &[said(0, 2, "loud 5"), gap(4, pushed)]);
    assert_eq!(session.heard().await.unwrap_err().kind(), ErrorKind::Unavailable);
    assert_eq!(session.push(&[1]).await.unwrap_err().kind(), ErrorKind::Unavailable);
    assert_eq!(session.finish().await.unwrap(), []);
}

#[tokio::test]
async fn the_end_does_not_wait_for_one_that_is_stuck() {
    let short = Limits { silent: Duration::from_millis(500), ..limits() };
    let mut session = with("", short).start().await.unwrap();
    session.push(&sound(5, 2)).await.unwrap();
    session.push(&sound(0, 2)).await.unwrap();
    let mut found = until(&mut *session, 3000).await;
    let id = children().pop().unwrap();
    freeze(&id);
    let rest = tokio::time::timeout(Duration::from_secs(10), session.finish()).await;
    found.extend(rest.unwrap().unwrap());
    // The last moment of silence was not looked at yet.
    assert!(matches!(found[0], Passage::Speech(_)) && found.len() <= 2, "{found:?}");
    until_ended(&id).await;
}

/// A pause of the recorder is no reason to end it.
#[tokio::test]
async fn it_waits_for_audio_that_comes_later() {
    let short = Limits { silent: Duration::from_millis(400), ..limits() };
    let mut session = with("", short).start().await.unwrap();
    session.push(&sound(3, 1)).await.unwrap();
    tokio::time::sleep(Duration::from_millis(1500)).await;
    session.push(&sound(0, 1)).await.unwrap();
    check(&session.finish().await.unwrap(), &[said(0, 1, "loud 3")]);
}

/// Other programs of the same user can read neither its memory nor what it holds open, and it leaves
/// no dump behind.
#[tokio::test]
async fn nobody_else_can_look_into_it() {
    let _session = with("", limits()).start().await.unwrap();
    let mut seen = 0;
    for id in children() {
        let of = |file: &str| format!("/proc/{id}/{file}");
        let limits = std::fs::read_to_string(of("limits"));
        let is_root = std::fs::read_to_string("/proc/self/status").unwrap().contains("\nUid:\t0\t");
        if !is_root {
            assert!(std::fs::File::open(of("mem")).is_err());
            assert!(std::fs::read_dir(of("fd")).is_err());
            assert!(std::fs::File::open(of("environ")).is_err());
        }
        if let Ok(limits) = limits {
            let core = limits.lines().find(|line| line.starts_with("Max core file size")).unwrap();
            let values: Vec<_> = core.split_whitespace().skip(4).take(2).collect();
            assert_eq!(values, ["0", "0"]);
            // Only where it may lock its memory.
            let of = |name: &str| {
                let line = limits.lines().find(|line| line.starts_with(name)).unwrap();
                line[name.len()..].split_whitespace().next().unwrap().to_owned()
            };
            if of("Max locked memory") == "unlimited" {
                assert_eq!(of("Max data size"), (3_u64 << 30).to_string());
            }
        }
        // The kernel ends it before anything else on the computer, and everything else goes first.
        assert_eq!(std::fs::read_to_string(of("oom_score_adj")).unwrap().trim(), "1000");
        let stat = std::fs::read_to_string(of("stat")).unwrap();
        let nice = stat.rsplit_once(") ").unwrap().1.split(' ').nth(16).unwrap().to_owned();
        assert!(nice.parse::<i32>().unwrap() >= 10, "{nice}");
        seen += 1;
    }
    assert!(seen > 0);
}

/// Nor does a thread that was there before. What it tries is in `pretend.rs`.
#[tokio::test]
async fn code_that_took_it_over_reaches_nothing() {
    let mut session = with("", limits()).start().await.unwrap();
    session.push(&sound(671, 1)).await.unwrap();
    check(&session.finish().await.unwrap(), &[said(0, 1, "nothing, nothing")]);
}

/// The model and what describes the computer, but not another file, if the kernel can tell them apart. In CI
/// it has to.
#[tokio::test]
async fn while_it_loads_it_only_reads() {
    let modules = std::fs::read_to_string("/sys/kernel/security/lsm").unwrap_or_default();
    let has_landlock = modules.contains("landlock") || std::env::var_os("CI").is_some();
    if !has_landlock {
        println!("NOT TESTED: this kernel doesn't say that it has Landlock");
    }
    let transcriber = with("", limits());
    assert_eq!(transcriber.has_landlock(), None);
    let mut session = transcriber.start().await.unwrap();
    assert_eq!(transcriber.has_landlock(), Some(has_landlock));
    session.push(&sound(672, 1)).await.unwrap();
    let possible = if has_landlock { "nothing" } else { "read" };
    check(&session.finish().await.unwrap(), &[said(0, 1, possible)]);
}

/// A meeting of three hours, faster than any real one: nothing is lost, and all of it is in order.
#[tokio::test]
async fn three_hours_arrive_whole() {
    let patient = Limits { silent: Duration::from_secs(60), ..limits() };
    let mut session = with("", patient).start().await.unwrap();
    let minutes = 3 * 60;
    let mut found = vec![];
    for minute in 1..=minutes {
        session.push(&sound(minute, 20)).await.unwrap();
        session.push(&sound(0, 20)).await.unwrap();
        session.push(&sound(0, 20)).await.unwrap();
        found.extend(session.heard().await.unwrap().passages);
    }
    found.extend(session.finish().await.unwrap());
    assert_eq!(found.len(), minutes as usize);
    for (minute, passage) in (1..).zip(&found) {
        let Passage::Speech(segment) = passage else { panic!("a gap") };
        assert_eq!(segment.text.expose(), format!("loud {minute}"));
        assert!(segment.start_ms.abs_diff((minute - 1) * 60_000) <= 700);
    }
}
