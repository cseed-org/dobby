use super::*;

/// Hears this many windows of each loudness, and returns the pieces with their starts in windows.
fn hear(sound: &[(f32, usize)]) -> (Pieces, Vec<Piece>) {
    let (mut pieces, mut found) = (Pieces::default(), vec![]);
    for (loudness, windows) in sound {
        for _ in 0..*windows {
            found.extend(pieces.add(&[*loudness; WINDOW], *loudness != 0.0));
            assert!(pieces.held.len() <= LONGEST + WINDOW);
            assert_eq!(pieces.held.capacity(), LONGEST + WINDOW);
        }
    }
    found.extend(pieces.finish());
    (pieces, found)
}

const SECOND: usize = RATE / WINDOW;

#[test]
fn a_piece_has_the_moment_before_it_and_silence_has_none() {
    let (pieces, found) = hear(&[(0.0, 100)]);
    assert!(found.is_empty());
    assert_eq!(pieces.done(), (100 * WINDOW - BEFORE) as u64);

    let (_, found) = hear(&[(0.0, 100), (0.5, 50), (0.0, 100), (0.3, 10)]);
    let [first, second] = &found[..] else { panic!("{}", found.len()) };
    assert_eq!(first.start, (100 * WINDOW - BEFORE) as u64);
    // And the window that showed that it is over.
    assert_eq!(first.samples.len(), BEFORE + 51 * WINDOW);
    assert_eq!(first.samples[BEFORE - 1..=BEFORE], [0.0, 0.5]);
    assert_eq!(second.start, (250 * WINDOW - BEFORE) as u64);
}

#[test]
fn who_talks_on_is_cut_while_talking_at_the_quietest_moment() {
    let quiet = 28 * SECOND;
    let (_, found) = hear(&[(0.5, quiet), (0.1, 2), (0.5, 10 * SECOND)]);
    assert_eq!(found.len(), 2);
    let cut = found[0].samples.len();
    assert!((quiet * WINDOW..(quiet + 2) * WINDOW).contains(&cut), "{cut}");
    assert_eq!(found[1].start, cut as u64);
}

#[test]
fn nothing_is_lost_or_too_long_however_long_somebody_talks() {
    let windows = 200 * SECOND;
    let (pieces, found) = hear(&[(0.5, windows)]);
    let mut next = 0;
    for piece in &found {
        assert_eq!(piece.start, next);
        assert!((1..=LONGEST).contains(&piece.samples.len()));
        next += piece.samples.len() as u64;
    }
    assert_eq!((next, pieces.done()), ((windows * WINDOW) as u64, (windows * WINDOW) as u64));
}
