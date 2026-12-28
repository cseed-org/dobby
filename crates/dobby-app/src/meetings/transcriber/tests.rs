use super::{
    super::recording::{LONGEST_HEARING, LONGEST_START},
    *,
};
use dobby_core::transcription::Segment;

fn speech(start_ms: u64, words: &str) -> Passage {
    Passage::Speech(Segment { start_ms, end_ms: start_ms + 5, text: words.into() })
}

#[test]
fn lost_audio_comes_after_the_text_before_it_and_joins_the_next_one() {
    let gap = |start_ms, end_ms| Passage::Gap { start_ms, end_ms };
    let mut text = Text::default();
    assert_eq!(text.take(), []);
    assert!(text.add(speech(10, "words")));
    text.done = 20;
    text.lose(30);
    text.lose(40);
    assert!(text.add(speech(45, "words")));
    assert_eq!(text.take(), [speech(10, "words"), gap(20, 40), speech(45, "words")]);
    text.lose(45);
    assert_eq!(text.take(), []);
}

#[test]
fn no_more_text_is_kept_than_a_long_meeting_has() {
    let mut text = Text::default();
    let hour = "word ".repeat(30_000);
    assert!((0..3).all(|at| text.add(speech(at, &hour))));
    text.take();
    // Many without any words count too.
    let kept = (0..).take_while(|at| text.add(speech(*at, ""))).count();
    assert!(kept < 100_000, "{kept}");
}

/// Otherwise a recorder would give up on a process that is just starting again.
#[test]
fn the_recorder_waits_longer_than_the_speech_to_text_does() {
    let limits = Limits::default();
    assert!(LONGEST_START > limits.start + MOMENT);
    assert!(LONGEST_HEARING > limits.push && limits.push > limits.start);
}

/// Otherwise the page would say that the connection is gone.
#[test]
fn the_page_waits_longer_than_dobby_does() {
    let script = include_str!("../../../../dobby/src/web/recorder.js");
    let waits = |after: &str, end| {
        let ms = script.split_once(after).unwrap().1.split(end).next().unwrap();
        Duration::from_millis(ms.parse().unwrap())
    };
    let limits = Limits::default();
    // For a start, and for a piece of sound.
    let longest = waits("const START_WAIT_MS = ", ';');
    assert!(longest > LONGEST_START && longest > LONGEST_HEARING);
    // For everything else, which may have to wait until a start has failed.
    assert!(waits("longestWait = ", ')') > limits.start + MOMENT);
}
