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
    assert!(of(vec![]).chunks(0).is_empty());
    assert_eq!(of(vec![said(half); 3]).chunks(0), [0..2, 2..3]);
    assert_eq!(of(vec![said(half), said(half + 1)]).chunks(0), [0..1, 1..2]);
    assert_eq!(of(vec![said(3 * CHUNK_CHARS), said(half)]).chunks(0), [0..1, 1..2]);

    let whole = of(vec![said(half); 2 * MAX_CHUNKS]);
    assert_eq!(whole.clone().shorten(), whole);
    let mut long = of(vec![said(half); 2 * MAX_CHUNKS + 1]);
    long.pieces[2 * MAX_CHUNKS].at = Timestamp::MAX;
    let short = long.shorten();
    assert_eq!(short.pieces, whole.pieces);
    assert_eq!(short.gaps, [Gap { from: Timestamp::MAX, until: None, why: Missing::TooMuch }]);
}

#[test]
fn a_part_has_two_halves_unless_it_is_one_piece() {
    let of = |sizes: &[usize]| Transcript {
        pieces: sizes.iter().map(|size| said(*size)).collect(),
        gaps: vec![],
    };
    assert_eq!(of(&[100; 4]).halves(&(0..4)), Some([0..2, 2..4]));
    assert_eq!(of(&[100; 4]).halves(&(1..3)), Some([1..2, 2..3]));
    assert_eq!(of(&[100, 100, 900]).halves(&(0..3)), Some([0..2, 2..3]));
    assert_eq!(of(&[900, 100, 100]).halves(&(0..3)), Some([0..1, 1..3]));
    assert_eq!(of(&[100; 4]).halves(&(1..2)), None);
}

#[test]
fn three_hours_of_speech_fit() {
    let piece = Piece { speaker: Some("Speaker with a name".into()), ..said(130) };
    let speech = Transcript { pieces: vec![piece; 1500], gaps: vec![] };
    let chars: usize = speech.pieces.iter().map(|it| it.text.expose().chars().count()).sum();
    assert_eq!(chars, 150_000);
    assert_eq!(speech.clone().shorten(), speech);
}

#[test]
fn another_recording_has_another_version() {
    let of = |pieces: Vec<Piece>, gaps: Vec<Gap>| Transcript { pieces, gaps }.version();
    let named = |name: &str, text: &str| Piece {
        speaker: Some(name.into()),
        text: text.into(),
        ..said(100)
    };
    let one = of(vec![said(100)], vec![]);
    assert_eq!((one.len(), &one), (32, &of(vec![said(100)], vec![])));
    let gap = Gap { from: Timestamp::UNIX_EPOCH, until: None, why: Missing::TooMuch };
    let others = [
        of(vec![], vec![]),
        of(vec![said(101)], vec![]),
        of(vec![said(100); 2], vec![]),
        of(vec![said(100)], vec![gap]),
        of(vec![Piece { at: Timestamp::MAX, ..said(100) }], vec![]),
    ];
    assert!(others.iter().all(|other| *other != one));
    assert_ne!(of(vec![named("Sam", "x")], vec![]), of(vec![named("Sa", "mx")], vec![]));
}
