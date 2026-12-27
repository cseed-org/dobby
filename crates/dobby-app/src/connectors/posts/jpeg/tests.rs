use super::*;
use proptest::prelude::*;

const PLACE: &[u8] = b"47.6553N 122.3035W";
/// 400 wide and 300 high.
const HEADER: &[u8] = &[8, 1, 44, 1, 144, 1, 1, 0x11, 0];

fn block(marker: u8, content: &[u8]) -> Vec<u8> {
    let mut block = vec![];
    add(&mut block, marker, content);
    block
}

/// What a phone writes: the rotation next to other entries, and then the place.
fn exif(is_little: bool, turned: u16) -> Vec<u8> {
    let short = |number: u16| if is_little { number.to_le_bytes() } else { number.to_be_bytes() };
    let long = |number: u32| if is_little { number.to_le_bytes() } else { number.to_be_bytes() };
    let mut data = b"Exif\0\0".to_vec();
    data.extend(if is_little { b"II*\0" } else { b"MM\0*" });
    data.extend(long(8));
    data.extend(short(3));
    for (name, kind, value) in [(0x010F, 2, 7), (0x0112, 3, turned), (0x8825, 4, 50)] {
        data.extend([short(name), short(kind)].concat());
        data.extend(long(1));
        data.extend([short(value), short(0)].concat());
    }
    data.extend(long(0));
    data.extend_from_slice(PLACE);
    data
}

fn scan() -> Vec<u8> {
    // With a restart mark, and an `FF` that belongs to the pixels.
    [block(0xDA, &[1, 1, 0, 0, 63, 0]), vec![7, 0xFF, 0, 7, 0xFF, 0xD0, 7]].concat()
}

fn photo(blocks: &[Vec<u8>]) -> Vec<u8> {
    [&[0xFF, 0xD8][..], &blocks.concat(), &[0xFF, 0xD9]].concat()
}

#[test]
fn a_photo_keeps_its_rotation_and_loses_everything_else() {
    let profile = [b"ICC_PROFILE\0\x01\x01", &[5; 20][..]].concat();
    let adobe = b"Adobe\0\x64\0\0\0\0\x01";
    let start = b"JFIF\0\x01\x02\0\0\x01\0\x01";
    for (is_little, turned) in [(true, 6), (false, 8)] {
        let mut file = photo(&[
            block(0xE0, &[start, &[2, 1][..], PLACE].concat()),
            block(0xE0, &[b"JFXX\0", PLACE].concat()),
            block(0xE1, &exif(is_little, turned)),
            block(0xE1, &[b"http://ns.adobe.com/xap/1.0/\0", PLACE].concat()),
            block(0xE2, &profile),
            block(0xE2, &[b"MPF\0", PLACE].concat()),
            block(0xED, PLACE),
            block(0xEE, &[&adobe[..], PLACE].concat()),
            block(0xFE, PLACE),
            block(0xF5, PLACE),
            vec![0xFF, 0xFF, 0x01],
            block(0xDB, &[1; 65]),
            block(0xC2, HEADER),
            scan(),
            // Between the parts of the pixels too.
            block(0xFE, PLACE),
            block(0xC4, &[2; 20]),
            scan(),
        ]);
        file.extend_from_slice(PLACE);
        let clean = clean(&file).unwrap();
        let expected = photo(&[
            block(0xE0, &[&start[..], &[0, 0]].concat()),
            block(0xE1, &only_rotation(u8::try_from(turned).unwrap())),
            block(0xE2, &profile),
            block(0xEE, adobe),
            block(0xDB, &[1; 65]),
            block(0xC2, HEADER),
            scan(),
            block(0xC4, &[2; 20]),
            scan(),
        ]);
        assert_eq!(clean.bytes, expected);
        assert!(!clean.bytes.windows(PLACE.len()).any(|part| part == PLACE));
        // It is on its side.
        assert_eq!((clean.width, clean.height), (300, 400));
        assert_eq!(super::clean(&clean.bytes).unwrap().bytes, clean.bytes, "nothing left to do");
    }
}

#[test]
fn the_rotation_is_read_back_and_an_odd_one_is_left_out() {
    for turned in 2..=8 {
        let written = only_rotation(turned);
        assert_eq!((rotation(&written), written.len()), (Some(turned), 32));
    }
    for turned in [0, 1, 9, 256] {
        assert_eq!(rotation(&exif(true, turned)), None);
    }
    let upside_down = photo(&[block(0xE1, &exif(true, 3)), block(0xC0, HEADER), scan()]);
    let clean = clean(&upside_down).unwrap();
    assert_eq!((clean.width, clean.height), (400, 300));
    // Damaged data says nothing.
    for bad in [&b"Exif\0\0"[..], b"Exif\0\0XX*\0\0\0\0\x08", b"Exif\0\0MM\0*\xFF\xFF\xFF\xFF"] {
        assert_eq!(rotation(bad), None);
    }
}

#[test]
fn what_is_not_a_whole_jpeg_is_refused() {
    let whole = photo(&[block(0xC0, HEADER), scan()]);
    assert!(clean(&whole).is_some());
    for end in 0..whole.len() {
        assert!(clean(&whole[..end]).is_none(), "cut off at {end}");
    }
    for bad in [
        b"\x89PNG\r\n\x1a\n".to_vec(),
        // No pixels, no size before them, no height, and a picture in the picture.
        photo(&[block(0xC0, HEADER)]),
        photo(&[scan(), block(0xC0, HEADER)]),
        photo(&[block(0xC0, &[8, 0, 0, 1, 144, 1]), scan()]),
        photo(&[block(0xC0, &[8]), scan()]),
        photo(&[block(0xC0, HEADER), whole.clone()]),
        photo(&[vec![0xFF, 0xFE, 0, 0], block(0xC0, HEADER), scan()]),
    ] {
        assert!(clean(&bad).is_none(), "{bad:?}");
    }
}

proptest! {
    #[test]
    fn no_file_breaks_it(noise in prop::collection::vec(any::<u8>(), 0..200), at in 0..200_usize) {
        let _ = clean(&noise);
        let _ = rotation(&[b"Exif\0\0II*\0", &noise[..]].concat());
        let _ = rotation(&[b"Exif\0\0MM\0*\0\0\0\x08", &noise[..]].concat());
        // A good photo with noise in it. Whatever comes out is a JPEG and not longer.
        let mut file = photo(&[block(0xE1, &exif(true, 6)), block(0xC0, HEADER), scan()]);
        let at = 2 + at % (file.len() - 2);
        let end = (at + noise.len()).min(file.len());
        file.splice(at..end, noise);
        if let Some(cleaned) = clean(&file) {
            prop_assert!(cleaned.bytes.len() <= file.len());
            prop_assert_eq!(clean(&cleaned.bytes).unwrap().bytes, cleaned.bytes);
        }
    }
}
