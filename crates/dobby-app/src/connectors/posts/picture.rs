//! A picture that two officers approve. They see the file itself on the card, and Instagram gets it
//! from there: only Dobby can change its own message, so nobody can put another picture in its place.

use super::invalid;
use crate::{
    App,
    tool::{ApprovedCall, ToolCall},
};
use dobby_core::{Error, ErrorKind, Result, output::File};
use serde_json::{Value, json};

/// Instagram's limit.
const MAX_BYTES: u64 = 8_000_000;

/// The file that the person attached, checked.
pub struct Picture {
    pub file: File,
    width: u32,
    height: u32,
}

impl Picture {
    pub async fn attached(app: &App, call: &ToolCall) -> Result<Self> {
        let [attached] = &call.files[..] else {
            return Err(invalid(if call.files.is_empty() {
                "Attach the picture as a file when you ask. Dobby doesn't take web addresses."
            } else {
                "Dobby can post one picture at a time. Attach only that one."
            }));
        };
        let too_large = || invalid("Instagram takes pictures of at most 8 MB. Make it smaller.");
        if attached.bytes > MAX_BYTES {
            return Err(too_large());
        }
        let bytes = app.services.discord.download(attached, MAX_BYTES).await.map_err(|error| {
            if error.kind() == ErrorKind::InvalidInput { too_large() } else { error }
        })?;
        // What the uploader's program says about the type is not looked at.
        let (width, height) = jpeg_size(&bytes)
            .ok_or(invalid("Instagram takes only JPEG pictures. Save it as a JPEG first."))?;
        Ok(Self { file: File::new(attached.name.expose(), bytes), width, height })
    }

    /// Outside of what Instagram takes in a post. A picture can say that it is to be shown turned,
    /// so this is no reason to refuse it.
    pub fn has_odd_shape(&self) -> bool {
        let shape = f64::from(self.width) / f64::from(self.height);
        !(0.8..=1.91).contains(&shape)
    }

    /// What the approved action keeps of it.
    pub fn parameter(&self) -> Value {
        json!({"bytes": self.file.bytes().len()})
    }
}

/// The address of the approved picture on the card, which works for a while.
pub fn approved(call: &ApprovedCall) -> Result<&str> {
    let gone = Error::new(ErrorKind::Conflict, "finding the picture on a card")
        .told("The picture is not on the card any more, so nothing was posted. Ask again.");
    let bytes = call.parameters.0["picture"]["bytes"].as_u64();
    match &call.files[..] {
        [file] if Some(file.bytes) == bytes => Ok(file.url.expose()),
        _ => Err(gone),
    }
}

/// Width and height of a JPEG, or `None` if it isn't one.
fn jpeg_size(bytes: &[u8]) -> Option<(u32, u32)> {
    let mut rest = bytes.strip_prefix(&[0xFF, 0xD8])?;
    loop {
        let [0xFF, marker, after @ ..] = rest else { return None };
        match marker {
            // Filling.
            0xFF => rest = &rest[1..],
            // Without content.
            0x01 | 0xD0..=0xD7 => rest = after,
            // The picture itself or the end, and no size before it.
            0xDA | 0xD9 => return None,
            _ => {
                let length = usize::from(u16::from_be_bytes([*after.first()?, *after.get(1)?]));
                let content = after.get(2..length)?;
                // The headers of all kinds of JPEG. Three numbers between them mean something else.
                if matches!(marker, 0xC0..=0xCF) && !matches!(marker, 0xC4 | 0xC8 | 0xCC) {
                    let [_, h1, h2, w1, w2, ..] = content else { return None };
                    let size = |high: &u8, low: &u8| u32::from(u16::from_be_bytes([*high, *low]));
                    let (width, height) = (size(w1, w2), size(h1, h2));
                    return (width > 0 && height > 0).then_some((width, height));
                }
                rest = &after[length..];
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn the_size_is_read_from_the_header() {
        let comment = [0xFF, 0xFE, 0, 4, 1, 2];
        let header = [0xFF, 0xC2, 0, 11, 8, 4, 56, 7, 128, 1, 1, 0x11, 0];
        let picture = [&[0xFF, 0xD8][..], &comment, &[0xFF, 0x01], &[0xFF], &header].concat();
        assert_eq!(jpeg_size(&picture), Some((1920, 1080)));
        for bad in [
            &b""[..],
            b"\x89PNG\r\n\x1a\n",
            b"<html>",
            // Cut off, without a size, and with a length that can't be.
            &picture[..picture.len() - 9],
            &[0xFF, 0xD8, 0xFF, 0xDA, 0, 2],
            &[0xFF, 0xD8, 0xFF, 0xFE, 0, 0, 0xFF, 0xC0],
        ] {
            assert_eq!(jpeg_size(bad), None, "{bad:?}");
        }
    }

    proptest! {
        #[test]
        fn no_file_breaks_it(bytes in prop::collection::vec(any::<u8>(), 0..200)) {
            let _ = jpeg_size(&bytes);
            let _ = jpeg_size(&[&[0xFF, 0xD8, 0xFF][..], &bytes].concat());
        }
    }
}
