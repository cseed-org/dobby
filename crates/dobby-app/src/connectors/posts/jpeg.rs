//! Photos say more than they show: the place, the time, the device, smaller copies of themselves,
//! even a short film behind the end. A picture is written again from only what is needed to show it.

pub struct Jpeg {
    pub bytes: Vec<u8>,
    /// As people see it, so after turning it.
    pub width: u32,
    pub height: u32,
}

/// `None` if it isn't a whole JPEG. The pixels are not looked at.
pub fn clean(file: &[u8]) -> Option<Jpeg> {
    let mut rest = file.strip_prefix(&[0xFF, 0xD8])?;
    let (mut start, mut turned, mut size) = (None, None, None);
    let mut shown = Vec::with_capacity(file.len());
    let mut has_pixels = false;
    loop {
        let [0xFF, marker, after @ ..] = rest else { return None };
        match marker {
            // Filling.
            0xFF => {
                rest = &rest[1..];
                continue;
            }
            // The end. What follows is not part of the picture.
            0xD9 => break,
            // Without content, and of no use here.
            0x01 | 0xD0..=0xD7 => {
                rest = after;
                continue;
            }
            // Another picture inside this one.
            0xD8 => return None,
            _ => {}
        }
        let length = usize::from(u16::from_be_bytes([*after.first()?, *after.get(1)?]));
        let content = after.get(2..length)?;
        rest = &after[length..];
        match marker {
            0xE0 if start.is_none() => start = without_preview(content),
            0xE1 if turned.is_none() => turned = rotation(content),
            // The colour profile, and how Adobe's programs store colours.
            0xE2 if content.starts_with(b"ICC_PROFILE\0") => add(&mut shown, *marker, content),
            0xEE if content.starts_with(b"Adobe") => add(&mut shown, *marker, content.get(..12)?),
            // Everything else that programs add, and comments.
            0xE0..=0xEF | 0xFE => {}
            // The pixels, up to the next marker. A progressive picture has them in several parts.
            0xDA => {
                size?;
                has_pixels = true;
                add(&mut shown, *marker, content);
                let end = end_of_pixels(rest)?;
                shown.extend_from_slice(&rest[..end]);
                rest = &rest[end..];
            }
            // Tables, and the header of the pixels, which has the size.
            0xC0..=0xCF | 0xDB..=0xDF => {
                if !matches!(marker, 0xC4 | 0xC8 | 0xCC | 0xDB..=0xDF) {
                    size = Some(size_in(content)?);
                }
                add(&mut shown, *marker, content);
            }
            // Reserved: nothing needs them.
            _ => {}
        }
    }
    let (width, height) = size.filter(|_| has_pixels)?;
    let mut bytes = vec![0xFF, 0xD8];
    if let Some(start) = start {
        add(&mut bytes, 0xE0, &start);
    }
    if let Some(turned) = turned {
        add(&mut bytes, 0xE1, &only_rotation(turned));
    }
    bytes.append(&mut shown);
    bytes.extend([0xFF, 0xD9]);
    let is_on_its_side = turned.is_some_and(|turned| turned >= 5);
    let (width, height) = if is_on_its_side { (height, width) } else { (width, height) };
    Some(Jpeg { bytes, width, height })
}

/// Writes a block. Its content came from one, so its length fits.
fn add(to: &mut Vec<u8>, marker: u8, content: &[u8]) {
    let length = u16::try_from(content.len() + 2).unwrap_or(u16::MAX);
    to.extend([0xFF, marker]);
    to.extend(length.to_be_bytes());
    to.extend_from_slice(content);
}

/// Where the next marker is. Inside of the pixels, `FF` comes only before a zero or a restart mark.
fn end_of_pixels(data: &[u8]) -> Option<usize> {
    data.windows(2).position(|two| two[0] == 0xFF && !matches!(two[1], 0x00 | 0xD0..=0xD7))
}

fn size_in(header: &[u8]) -> Option<(u32, u32)> {
    let [_, h1, h2, w1, w2, ..] = header else { return None };
    let number = |high: &u8, low: &u8| u32::from(u16::from_be_bytes([*high, *low]));
    Some((number(w1, w2), number(h1, h2))).filter(|(width, height)| *width > 0 && *height > 0)
}

/// The usual first block, which can hold a small copy of the picture.
fn without_preview(content: &[u8]) -> Option<Vec<u8>> {
    let fields = content.get(..12).filter(|fields| fields.starts_with(b"JFIF\0"))?;
    Some([fields, &[0, 0]].concat())
}

/// How the picture has to be turned to be shown, from 2 to 8. 1 means not at all.
fn rotation(content: &[u8]) -> Option<u8> {
    let data = content.strip_prefix(b"Exif\0\0")?;
    let is_little = match data.get(..4)? {
        b"II*\0" => true,
        b"MM\0*" => false,
        _ => return None,
    };
    let short = |at: usize| {
        let two = [*data.get(at)?, *data.get(at.checked_add(1)?)?];
        Some(if is_little { u16::from_le_bytes(two) } else { u16::from_be_bytes(two) })
    };
    let four = data.get(4..8)?.try_into().ok()?;
    let list = if is_little { u32::from_le_bytes(four) } else { u32::from_be_bytes(four) };
    let list = usize::try_from(list).ok()?;
    (0..usize::from(short(list)?))
        .map_while(|number| {
            let entry = list.checked_add(2 + number * 12)?;
            Some((short(entry)?, short(entry.checked_add(8)?)?))
        })
        .find(|(name, _)| *name == 0x0112)
        .and_then(|(_, turned)| u8::try_from(turned).ok())
        .filter(|turned| (2..=8).contains(turned))
}

/// The smallest block that says how to turn it: a list with one entry.
fn only_rotation(turned: u8) -> Vec<u8> {
    let mut block = b"Exif\0\0MM\0*\0\0\0\x08\0\x01\x01\x12\0\x03\0\0\0\x01\0".to_vec();
    block.extend([turned, 0, 0, 0, 0, 0, 0]);
    block
}

#[cfg(test)]
mod tests;
