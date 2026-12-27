use super::*;

fn said(chars: usize) -> Piece {
    Piece {
        at: Timestamp::UNIX_EPOCH,
        speaker: None,
        author: None,
        text: "x".repeat(chars - 30).into(),
        source: None,
    }
}

#[test]
fn it_is_cut_between_pieces_and_what_is_too_much_becomes_a_gap() {
    let half = CHUNK_CHARS / 2;
    let of = |pieces: Vec<Piece>| Transcript { pieces, gaps: vec![] };
    assert!(of(vec![]).chunks().is_empty());
    assert_eq!(of(vec![said(half); 3]).chunks(), [0..2, 2..3]);
    assert_eq!(of(vec![said(half), said(half + 1)]).chunks(), [0..1, 1..2]);
    assert_eq!(of(vec![said(3 * CHUNK_CHARS), said(half)]).chunks(), [0..1, 1..2]);

    let whole = of(vec![said(half); 2 * MAX_CHUNKS]);
    assert_eq!(whole.clone().shorten(), whole);
    let mut long = of(vec![said(half); 2 * MAX_CHUNKS + 1]);
    long.pieces[2 * MAX_CHUNKS].at = Timestamp::MAX;
    let short = long.shorten();
    assert_eq!(short.pieces, whole.pieces);
    assert_eq!(short.gaps, [Gap { from: Timestamp::MAX }]);
}

#[test]
fn three_hours_of_speech_fit() {
    let piece = Piece { speaker: Some("Speaker with a name".into()), ..said(130) };
    let speech = Transcript { pieces: vec![piece; 1500], gaps: vec![] };
    let chars: usize = speech.pieces.iter().map(|it| it.text.expose().chars().count()).sum();
    assert_eq!(chars, 150_000);
    assert_eq!(speech.clone().shorten(), speech);
}
