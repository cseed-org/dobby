//! What was said in a meeting, wherever it comes from: numbered pieces with their time and speaker, and the
//! gaps between them. Only ever in memory.

use super::{
    deliver::Source,
    work::{May, may_have_notes},
};
use crate::App;
use async_trait::async_trait;
use aws_lc_rs::digest::{Context, SHA256};
use dobby_core::{
    Error, ErrorKind, Result, Sensitive,
    ids::{MessageId, UserId},
    ports::discord::{MessageRange, MessageRef, PostedMessage},
};
use dobby_store::{Fingerprint, meetings::Meeting};
use jiff::Timestamp;
use std::ops::Range;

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

/// What was said from `from` on is not in the notes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Gap {
    pub from: Timestamp,
    /// `None` if nothing after it is.
    pub until: Option<Timestamp>,
    pub why: Missing,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Missing {
    /// For the model.
    #[default]
    TooMuch,
    /// Of a recording.
    Paused,
    /// The recorder heard nothing: its tab was closed, or its phone was locked.
    NotHeard,
    /// Sound was lost, so words can be missing.
    Lost,
}

/// In order. A piece is named by its index.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Transcript {
    pub pieces: Vec<Piece>,
    pub gaps: Vec<Gap>,
}

impl Transcript {
    /// Ranges of pieces, from this one on, that each fit in one request.
    pub fn chunks(&self, mut start: usize) -> Vec<Range<usize>> {
        let (mut chunks, mut used) = (Vec::new(), 0);
        for (index, piece) in self.pieces.iter().enumerate().skip(start) {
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

    /// Tells whether it is still the same: which messages it is made of, as they were. For a recording, a hash.
    pub(super) fn version(&self) -> Vec<u8> {
        if self.pieces.iter().all(|piece| piece.source.is_none()) {
            return self.hash();
        }
        let sources = self.pieces.iter().filter_map(|piece| piece.source.as_ref());
        let version = sources.flat_map(|(id, version)| {
            id.get().to_be_bytes().into_iter().chain(version.clone().into_bytes())
        });
        version.collect()
    }

    fn hash(&self) -> Vec<u8> {
        let mut hash = Context::new(&SHA256);
        let mut add = |bytes: &[u8]| {
            // With its length, so that nothing moves from one to the next.
            hash.update(&bytes.len().to_be_bytes());
            hash.update(bytes);
        };
        for piece in &self.pieces {
            add(&piece.at.as_nanosecond().to_be_bytes());
            add(piece.speaker.as_ref().map_or("", |name| name.expose()).as_bytes());
            add(piece.text.expose().as_bytes());
        }
        for gap in &self.gaps {
            add(format!("{} {:?} {:?}", gap.from, gap.until, gap.why).as_bytes());
        }
        hash.finish().as_ref().to_vec()
    }

    /// Two parts of about the same size, if there is more than one piece.
    pub fn halves(&self, part: &Range<usize>) -> Option<[Range<usize>; 2]> {
        if part.len() < 2 {
            return None;
        }
        let whole: usize = self.pieces[part.clone()].iter().map(size).sum();
        let mut used = 0;
        let middle = part.clone().find(|index| {
            used += size(&self.pieces[*index]);
            2 * used >= whole
        })?;
        let middle = (middle + 1).min(part.end - 1);
        Some([part.start..middle, middle..part.end])
    }

    /// For a part that can't be read.
    pub fn gap(&self, part: &Range<usize>) -> Option<Gap> {
        let pieces = self.pieces.get(part.clone())?;
        Some(Gap {
            from: pieces.first()?.at,
            until: Some(pieces.last()?.at),
            why: Missing::TooMuch,
        })
    }

    /// Who said something, with their IDs, in the order in which they first did.
    pub fn speakers(&self) -> Vec<(&Sensitive, Option<UserId>)> {
        let mut speakers = Vec::new();
        for piece in &self.pieces {
            let Some(speaker) = piece.speaker.as_ref().map(|name| (name, piece.author)) else {
                continue;
            };
            if !speakers.contains(&speaker) {
                speakers.push(speaker);
            }
        }
        speakers
    }

    /// Leaves out what is too much for the model, and notes that something is missing.
    pub(super) fn shorten(mut self) -> Self {
        if let Some(rest) = self.chunks(0).get(MAX_CHUNKS) {
            self.gaps.push(Gap {
                from: self.pieces[rest.start].at,
                until: None,
                why: Missing::TooMuch,
            });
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
        let refused = Error::new(ErrorKind::NotAllowed, "reading a meeting that gets no notes");
        match self.place {
            Some(place) if may_have_notes(app, self, place).await? != May::Yes => Err(refused),
            _ => read(app, self).await,
        }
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
                transcript.gaps.push(Gap {
                    from: message.sent_at,
                    until: None,
                    why: Missing::TooMuch,
                });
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
