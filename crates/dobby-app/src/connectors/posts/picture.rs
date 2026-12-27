//! A picture that two officers approve. They see the file itself on the card, and Instagram gets it
//! from there: only Dobby can change its own message, so nobody can put another picture in its place.

use super::{
    invalid,
    jpeg::{self, Jpeg},
};
use crate::{
    App,
    tool::{ApprovedCall, ToolCall},
};
use dobby_core::{Error, ErrorKind, Result, output::File};
use serde_json::{Value, json};

/// Instagram's limit.
const MAX_BYTES: u64 = 8_000_000;
/// Always the same: the uploader's own name could cover the picture on the card (`SPOILER_`) or hide
/// that it is one, and it would be part of the address that Instagram gets.
const NAME: &str = "picture.jpg";

/// The file that the person attached, checked, and without what a photo says besides the picture.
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
        let Jpeg { bytes, width, height } = jpeg::clean(&bytes)
            .ok_or(invalid("Instagram takes only JPEG pictures. Save it as a JPEG first."))?;
        Ok(Self { file: File::new(NAME, bytes), width, height })
    }

    /// Outside of what Instagram's documentation allows in a post. Instagram decides, so this is no
    /// reason to refuse it.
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
