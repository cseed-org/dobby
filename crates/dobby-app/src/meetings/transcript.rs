//! What was said in a meeting, wherever it comes from: numbered pieces with their time and speaker, and the
//! gaps between them. Only ever in memory.

use super::deliver::Source;
use crate::App;
use async_trait::async_trait;
use dobby_core::{
    Error, ErrorKind, Result, Sensitive,
    ids::{MessageId, UserId},
    ports::discord::{MessageRange, MessageRef, PostedMessage},
};
use dobby_store::{Fingerprint, meetings::Meeting};
use jiff::Timestamp;

/// More than people write in three hours. The rest is a gap.
const MAX_MESSAGES: usize = 1500;
/// About 4,000 tokens, so that the answer has room too.
pub const CHUNK_CHARS: usize = 16_000;
/// What is longer than these together is a gap: each costs a request. Enough for three hours of speech, about
/// 150,000 characters, with a name and a time for each piece.
pub const MAX_CHUNKS: usize = 16;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Piece {
    pub at: Timestamp,
    /// `None` if nobody knows who spoke, as in a recording.
    pub speaker: Option<Sensitive>,
    /// Who that is on Discord.
    pub author: Option<UserId>,
    pub text: Sensitive,
    /// The message it is, as it was read. `None` in a recording.
    pub source: Option<(MessageId, Fingerprint)>,
}

/// Nothing is known of what was said from `from` on, until the next piece or the end.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Gap {
    pub from: Timestamp,
}

/// In order. A piece is named by its index.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Transcript {
    pub pieces: Vec<Piece>,
    pub gaps: Vec<Gap>,
}

impl Transcript {
    /// Ranges of pieces that each fit in one request.
    pub fn chunks(&self) -> Vec<std::ops::Range<usize>> {
        let (mut chunks, mut start, mut used) = (Vec::new(), 0, 0);
        for (index, piece) in self.pieces.iter().enumerate() {
            let size = size(piece);
            if used + size > CHUNK_CHARS && index > start {
                chunks.push(start..index);
                (start, used) = (index, 0);
            }
            used += size;
        }
        if start < self.pieces.len() {
            chunks.push(start..self.pieces.len());
        }
        chunks
    }

    /// Which messages it is made of, as they were. Empty for a recording, which never changes.
    pub(super) fn version(&self) -> Vec<u8> {
        let sources = self.pieces.iter().filter_map(|piece| piece.source.as_ref());
        let version = sources.flat_map(|(id, version)| {
            id.get().to_be_bytes().into_iter().chain(version.clone().into_bytes())
        });
        version.collect()
    }

    /// Leaves out what is too much for the model, and notes that something is missing.
    pub(super) fn shorten(mut self) -> Self {
        if let Some(rest) = self.chunks().get(MAX_CHUNKS) {
            self.gaps.push(Gap { from: self.pieces[rest.start].at });
            self.pieces.truncate(rest.start);
        }
        self
    }
}

fn size(piece: &Piece) -> usize {
    let name = piece.speaker.as_ref().map_or(0, |name| name.expose().chars().count());
    // With its number and time.
    piece.text.expose().chars().count() + name + 30
}

/// One that was held in writing: its messages, as they are now.
#[async_trait]
impl Source for Meeting {
    async fn read(&self, app: &App) -> Result<Transcript> {
        read(app, self).await
    }
}

async fn read(app: &App, meeting: &Meeting) -> Result<Transcript> {
    let context = "reading a meeting";
    let missing = || Error::new(ErrorKind::NotFound, context);
    let place = meeting.place.ok_or_else(missing)?;
    let first = meeting.first_message.ok_or_else(missing)?;
    let discord = &app.services.discord;
    let (mut transcript, mut after, mut count) = (Transcript::default(), first, 0);
    'pages: loop {
        let page = discord.messages(place.id, MessageRange::After(after)).await?;
        let Some(last) = page.last() else { break };
        after = last.at.message;
        for message in page {
            if is_over(meeting, &message) {
                break 'pages;
            }
            if message.author_is_bot || message.is_system {
                continue;
            }
            if count == MAX_MESSAGES {
                transcript.gaps.push(Gap { from: message.sent_at });
                break 'pages;
            }
            count += 1;
            if !message.content.expose().trim().is_empty() {
                transcript.pieces.push(piece(message));
            }
        }
    }
    if count == 0 {
        // Without the permission to read the history, a page can come empty. Asking for one message fails.
        discord.message(MessageRef { channel: place.id, message: first }).await?;
    }
    Ok(transcript)
}

fn piece(message: PostedMessage) -> Piece {
    Piece {
        at: message.sent_at,
        source: Some((message.at.message, Fingerprint::of(&message))),
        speaker: Some(message.author_name),
        author: Some(message.author),
        text: message.content,
    }
}

/// Dobby's message that it ended is the border. One that ended by itself, or whose end could not be said,
/// ends at its time: that message comes later.
fn is_over(meeting: &Meeting, message: &PostedMessage) -> bool {
    let ended_at = meeting.ended_at.unwrap_or(meeting.ends_at);
    let was_stopped = ended_at < meeting.ends_at;
    match meeting.last_message {
        Some(last) if message.at.message >= last => true,
        Some(_) if was_stopped => false,
        _ => message.sent_at > ended_at,
    }
}

#[cfg(test)]
mod tests;
