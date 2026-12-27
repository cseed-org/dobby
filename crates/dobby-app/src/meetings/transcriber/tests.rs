use super::*;
use dobby_core::transcription::Segment;

fn speech(start_ms: u64) -> Passage {
    Passage::Speech(Segment { start_ms, end_ms: start_ms + 5, text: "words".into() })
}

#[test]
fn a_gap_waits_for_the_text_before_it_and_joins_the_next_one() {
    let gap = |start_ms, end_ms| Passage::Gap { start_ms, end_ms };
    let mut text = Text { gaps: [(20, 30), (30, 40), (60, 70)].into(), ..Text::default() };
    assert_eq!(text.take(), []);
    text.passages = vec![speech(10), speech(45)];
    text.done = 50;
    assert_eq!(text.take(), [speech(10), gap(20, 40), speech(45)]);
    text.lose(65);
    assert_eq!(text.take(), [gap(50, 70)]);
    text.lose(65);
    assert_eq!(text.take(), []);
}
