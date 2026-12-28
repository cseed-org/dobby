//! Recordings of meetings in person: how far they are, and what was said until the notes are made. Never
//! the sound, and never in a backup.

use crate::{Reindex, Store, audit, from_db, from_ms, to_db, to_ms};
use dobby_core::{
    Result, Sensitive,
    ids::{RecordingId, UserId},
    transcription::Segment,
};
use jiff::Timestamp;
use rusqlite::{Connection, OptionalExtension, Row, params, types::Type};

/// The SHA-256 of the cookie that may send a recording's sound.
pub type RecordingToken = [u8; 32];

#[derive(Clone, Copy)]
pub struct Recordings<'a>(pub(crate) &'a Store);

/// Whoever starts one has confirmed that everyone agreed.
pub struct NewRecording {
    /// The dashboard's ID.
    pub meeting: String,
    pub officer: UserId,
    pub token: RecordingToken,
    pub form_key: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecordingState {
    Recording,
    /// No more sound comes, and the rest of it becomes text.
    Writing,
    /// All of it is text, which waits for its notes.
    Heard,
    /// The dashboard has its notes. Nothing of what was said is left.
    Noted,
    /// Nothing could be heard.
    Failed,
    /// The notes could not be made in time. Nothing of what was said is left.
    GivenUp,
}

impl RecordingState {
    const ALL: [(Self, &str); 6] = [
        (Self::Recording, "recording"),
        (Self::Writing, "writing"),
        (Self::Heard, "heard"),
        (Self::Noted, "noted"),
        (Self::Failed, "failed"),
        (Self::GivenUp, "given_up"),
    ];

    pub fn name(self) -> &'static str {
        Self::ALL.iter().find(|(state, _)| *state == self).map_or("", |(_, name)| name)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Recording {
    pub id: RecordingId,
    pub meeting: String,
    pub officer: UserId,
    pub form_key: String,
    pub state: RecordingState,
    pub started_at: Timestamp,
    /// When the browser was last there.
    pub seen_at: Timestamp,
    pub ended_at: Option<Timestamp>,
    pub next_piece: u32,
    /// Where the last piece ends, in milliseconds from the start.
    pub heard_ms: u64,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Begun {
    New(Recording),
    /// The same officer goes on with the same meeting. The earlier cookie is worth nothing now.
    Again(Recording),
    /// Another one is under way, or this meeting has one that still waits for its notes.
    Busy(Recording),
}

/// Why nothing was heard, or words can be missing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GapReason {
    Paused,
    /// The browser was closed, the phone locked or another app open.
    Away,
    /// Dobby or the speech to text stopped, or the browser had to throw sound away.
    Lost,
}

impl GapReason {
    const fn name(self) -> &'static str {
        match self {
            Self::Paused => "paused",
            Self::Away => "away",
            Self::Lost => "lost",
        }
    }
}

/// Less than this without sound is only how a browser rounds.
pub const SMALLEST_GAP_MS: u64 = 1_000;

/// In milliseconds from the start.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RecordingGap {
    pub from_ms: u64,
    pub to_ms: u64,
    pub why: GapReason,
}

/// When a recording ended, and why there is no sound between the last piece and `at_ms`.
#[derive(Clone, Copy, Debug)]
pub struct RecordingEnd {
    /// The day in which its text may wait for the notes counts from here.
    pub ended_at: Timestamp,
    /// Up to where sound is missing, in milliseconds from the start.
    pub at_ms: u64,
    pub why: GapReason,
}

/// What one piece of sound brought.
#[derive(Clone, Debug, Default)]
pub struct Progress {
    pub piece: u32,
    /// Where the piece ends.
    pub heard_ms: u64,
    pub gaps: Vec<RecordingGap>,
    /// What was said and is finished by now.
    pub text: Vec<Segment>,
}

const COLUMNS: &str = "id, meeting, officer_id, form_key, state, started_at, seen_at, ended_at, \
                       next_piece, heard_ms";

impl Recordings<'_> {
    /// Starts one, or goes on with the officer's own of the same meeting. Both are logged: whoever does it
    /// has confirmed again that everyone agreed.
    pub async fn begin(self, new: NewRecording, now: Timestamp) -> Result<Begun> {
        self.0
            .write("starting a recording", move |db| {
                let open = "state IN ('recording', 'writing')";
                let Some(open) = find(db, open, [])? else {
                    // Its notes would replace those of the first one.
                    let waits = "state = 'heard' AND meeting = ?1";
                    if let Some(waits) = find(db, waits, [&new.meeting])? {
                        return Ok(Begun::Busy(waits));
                    }
                    // The dashboard must not hear of an earlier failure while this one goes on.
                    db.execute(
                        "UPDATE recordings SET is_settled = 1
                         WHERE meeting = ?1 AND state IN ('failed', 'given_up')",
                        [&new.meeting],
                    )?;
                    let officer = to_db(new.officer.get());
                    db.execute(
                        "INSERT INTO recordings (meeting, officer_id, token_hash, form_key, state,
                             started_at, seen_at) VALUES (?1, ?2, ?3, ?4, 'recording', ?5, ?5)",
                        params![new.meeting, officer, new.token, new.form_key, to_ms(now)],
                    )?;
                    let id = db.last_insert_rowid();
                    let begun = get(db, id)?;
                    log(db, now, Some(new.officer), "recording.start", &begun)?;
                    return Ok(Begun::New(begun));
                };
                let is_theirs = open.officer == new.officer && open.meeting == new.meeting;
                if !is_theirs || open.state != RecordingState::Recording {
                    return Ok(Begun::Busy(open));
                }
                let id = open.id.get();
                db.execute(
                    "UPDATE recordings SET token_hash = ?2, form_key = ?3, seen_at = ?4 WHERE id = ?1",
                    params![id, new.token, new.form_key, to_ms(now)],
                )?;
                log(db, now, Some(new.officer), "recording.go_on", &open)?;
                Ok(Begun::Again(get(db, id)?))
            })
            .await
    }

    /// Dobby hears from now on: this is when the recording begins.
    pub async fn ready(self, id: RecordingId, now: Timestamp) -> Result<Recording> {
        self.0
            .write("noting when a recording begins", move |db| {
                db.execute(
                    "UPDATE recordings SET started_at = ?2, seen_at = ?2 WHERE id = ?1",
                    params![id.get(), to_ms(now)],
                )?;
                get(db, id.get())
            })
            .await
    }

    /// The one that this cookie belongs to.
    pub async fn of(self, token: RecordingToken) -> Result<Option<Recording>> {
        self.0.read("reading a recording", move |db| find(db, "token_hash = ?1", [token])).await
    }

    /// The one that is under way, or becoming text.
    pub async fn open(self) -> Result<Option<Recording>> {
        let open = "state IN ('recording', 'writing')";
        self.0.read("looking for an open recording", move |db| find(db, open, [])).await
    }

    /// Counts a piece, once and in order. False if it isn't the next one of an open recording.
    pub async fn took(self, id: RecordingId, new: Progress, now: Timestamp) -> Result<bool> {
        self.0
            .write("counting a piece of a recording", move |db| {
                let counted = db.execute(
                    "UPDATE recordings SET next_piece = next_piece + 1, heard_ms = ?3, seen_at = ?4
                     WHERE id = ?1 AND next_piece = ?2 AND state = 'recording'",
                    params![id.get(), new.piece, ms(new.heard_ms), to_ms(now)],
                )?;
                if counted > 0 {
                    add(db, id, &new.gaps, &new.text)?;
                }
                Ok(counted > 0)
            })
            .await
    }

    /// The browser is still there, for example during a pause.
    pub async fn seen(self, id: RecordingId, now: Timestamp) -> Result<()> {
        self.0
            .write("noting that a recording goes on", move |db| {
                db.execute(
                    "UPDATE recordings SET seen_at = ?2 WHERE id = ?1 AND state = 'recording'",
                    params![id.get(), to_ms(now)],
                )
                .map(drop)
            })
            .await
    }

    /// No more sound is taken. `by` is `None` when it ended by itself. What is missing at the end is a gap.
    /// False if it had ended before.
    pub async fn stop(
        self,
        id: RecordingId,
        by: Option<UserId>,
        end: RecordingEnd,
        now: Timestamp,
    ) -> Result<bool> {
        self.0
            .write("ending a recording", move |db| {
                let ended = db.execute(
                    "UPDATE recordings SET state = 'writing', ended_at = ?2
                     WHERE id = ?1 AND state = 'recording'",
                    params![id.get(), to_ms(end.ended_at)],
                )?;
                if ended > 0 {
                    let ended = get(db, id.get())?;
                    if end.at_ms > ended.heard_ms + SMALLEST_GAP_MS {
                        let (from_ms, to_ms, why) = (ended.heard_ms, end.at_ms, end.why);
                        add(db, id, &[RecordingGap { from_ms, to_ms, why }], &[])?;
                    }
                    log(db, now, by, "recording.stop", &ended)?;
                }
                Ok(ended > 0)
            })
            .await
    }

    /// All of an ended one is text now, with the last of it. Without a word and with something lost, it
    /// has failed.
    pub async fn finish(
        self,
        id: RecordingId,
        text: Vec<Segment>,
        gaps: Vec<RecordingGap>,
    ) -> Result<RecordingState> {
        self.0
            .write("finishing a recording", move |db| {
                add(db, id, &gaps, &text)?;
                db.execute(
                    "UPDATE recordings SET state = iif(
                         NOT EXISTS (SELECT 1 FROM recording_text WHERE recording_id = ?1)
                         AND EXISTS (SELECT 1 FROM recording_gaps
                             WHERE recording_id = ?1 AND why = 'lost'), 'failed', 'heard')
                     WHERE id = ?1 AND state = 'writing'",
                    [id.get()],
                )?;
                Ok(get(db, id.get())?.state)
            })
            .await
    }

    /// Deletes one with everything that was said, because nobody waits for its notes.
    pub async fn discard(self, id: RecordingId, now: Timestamp) -> Result<()> {
        self.0
            .purge("dropping a recording", Reindex::Soon, move |db| {
                if let Some(dropped) = find(db, "id = ?1", [id.get()])? {
                    db.execute("DELETE FROM recordings WHERE id = ?1", [id.get()])?;
                    log(db, now, None, "recording.drop", &dropped)?;
                }
                Ok(())
            })
            .await
    }

    /// What was said so far, in order.
    pub async fn text(self, id: RecordingId) -> Result<Vec<Segment>> {
        self.0
            .read("reading what was said", move |db| {
                db.prepare_cached(
                    "SELECT start_ms, end_ms, text FROM recording_text WHERE recording_id = ?1
                     ORDER BY start_ms, id",
                )?
                .query_map([id.get()], |row| {
                    Ok(Segment {
                        start_ms: from_db(row.get(0)?),
                        end_ms: from_db(row.get(1)?),
                        text: Sensitive::new(row.get::<_, String>(2)?),
                    })
                })?
                .collect()
            })
            .await
    }

    /// Where the last words end that are text by now, in milliseconds from the start.
    pub async fn heard_until(self, id: RecordingId) -> Result<u64> {
        self.0
            .read("reading how far a recording is text", move |db| {
                db.prepare_cached(
                    "SELECT coalesce(max(end_ms), 0) FROM recording_text WHERE recording_id = ?1",
                )?
                .query_row([id.get()], |row| row.get(0).map(from_db))
            })
            .await
    }

    pub async fn gaps(self, id: RecordingId) -> Result<Vec<RecordingGap>> {
        let gaps: Vec<RecordingGap> = self
            .0
            .read("reading a recording's gaps", move |db| {
                db.prepare_cached(
                    "SELECT from_ms, to_ms, why FROM recording_gaps WHERE recording_id = ?1
                     ORDER BY from_ms, id",
                )?
                .query_map([id.get()], |row| {
                    let why = match row.get_ref(2)?.as_str()? {
                        "paused" => GapReason::Paused,
                        "away" => GapReason::Away,
                        _ => GapReason::Lost,
                    };
                    let (from_ms, to_ms) = (from_db(row.get(0)?), from_db(row.get(1)?));
                    Ok(RecordingGap { from_ms, to_ms, why })
                })?
                .collect()
            })
            .await?;
        // Several pieces in a row can get lost.
        let mut joined: Vec<RecordingGap> = Vec::new();
        for gap in gaps {
            match joined.last_mut() {
                Some(last) if last.why == gap.why && gap.from_ms <= last.to_ms => {
                    last.to_ms = last.to_ms.max(gap.to_ms);
                }
                _ => joined.push(gap),
            }
        }
        Ok(joined)
    }

    /// Ended ones for which something is left to do: notes to make, or a failure to tell.
    pub async fn unsettled(self) -> Result<Vec<Recording>> {
        self.0
            .read("looking for recordings without notes", move |db| {
                db.prepare_cached(&format!(
                    "SELECT {COLUMNS} FROM recordings WHERE state = 'heard'
                     OR (state IN ('failed', 'given_up') AND is_settled = 0) ORDER BY id"
                ))?
                .query_map([], read)?
                .collect()
            })
            .await
    }

    /// The dashboard has the notes, so what was said is deleted.
    pub async fn noted(self, id: RecordingId) -> Result<()> {
        self.0
            .purge("deleting what was said in a recording", Reindex::Soon, move |db| {
                silence(db, "id = ?1", id.get(), "noted")
            })
            .await
            .map(drop)
    }

    /// There will be no notes, so what was said is deleted.
    pub async fn give_up(self, id: RecordingId) -> Result<()> {
        self.0
            .purge("giving up on a recording", Reindex::Soon, move |db| {
                silence(db, "id = ?1", id.get(), "given_up")
            })
            .await
            .map(drop)
    }

    /// Gives up on those that ended before this, whatever keeps their notes. Returns how many.
    pub async fn give_up_before(self, before: Timestamp) -> Result<usize> {
        let old = self.0.read("looking for old recordings", move |db| {
            db.prepare_cached("SELECT 1 FROM recordings WHERE state = 'heard' AND ended_at <= ?1")?
                .exists([to_ms(before)])
        });
        if !old.await? {
            return Ok(0);
        }
        self.0
            .purge("giving up on old recordings", Reindex::Soon, move |db| {
                silence(db, "ended_at <= ?1", to_ms(before), "given_up")
            })
            .await
    }

    /// True only the first time, so that the officer hears once that the dashboard is away.
    pub async fn hears_of_wait(self, id: RecordingId) -> Result<bool> {
        self.0
            .write("noting that an officer knows of a wait", move |db| {
                let heard = db.execute(
                    "UPDATE recordings SET has_heard_of_wait = 1 WHERE id = ?1 AND has_heard_of_wait = 0",
                    [id.get()],
                )?;
                Ok(heard > 0)
            })
            .await
    }

    /// True only the first time, so that the officer hears once that there are no notes.
    pub async fn hears_of_failure(self, id: RecordingId) -> Result<bool> {
        self.0
            .write("noting that an officer knows of a failure", move |db| {
                let heard = db.execute(
                    "UPDATE recordings SET has_heard_of_failure = 1
                     WHERE id = ?1 AND has_heard_of_failure = 0",
                    [id.get()],
                )?;
                Ok(heard > 0)
            })
            .await
    }

    /// The officer and the dashboard know that there are no notes.
    pub async fn settle(self, id: RecordingId) -> Result<()> {
        self.0
            .write("noting that a failure is known", move |db| {
                db.execute("UPDATE recordings SET is_settled = 1 WHERE id = ?1", [id.get()])
                    .map(drop)
            })
            .await
    }

    /// Forgets that there were any, if they ended before this and hold no text any more.
    pub async fn forget_before(self, before: Timestamp) -> Result<()> {
        self.0
            .write("forgetting old recordings", move |db| {
                db.execute(
                    "DELETE FROM recordings
                     WHERE ended_at <= ?1 AND state IN ('noted', 'failed', 'given_up')",
                    [to_ms(before)],
                )
                .map(drop)
            })
            .await
    }
}

/// Deletes what was said in those that wait for their notes, and gives them another state. The gaps stay: the
/// page shows them, and they hold nothing that was said.
fn silence(db: &Connection, which: &str, value: i64, state: &str) -> rusqlite::Result<usize> {
    db.execute(
        &format!(
            "DELETE FROM recording_text WHERE recording_id IN
                 (SELECT id FROM recordings WHERE state = 'heard' AND {which})"
        ),
        [value],
    )?;
    db.execute(
        &format!("UPDATE recordings SET state = ?2 WHERE state = 'heard' AND {which}"),
        params![value, state],
    )
}

fn add(
    db: &Connection,
    id: RecordingId,
    gaps: &[RecordingGap],
    text: &[Segment],
) -> rusqlite::Result<()> {
    let mut add = db.prepare_cached(
        "INSERT INTO recording_gaps (recording_id, from_ms, to_ms, why) VALUES (?1, ?2, ?3, ?4)",
    )?;
    for gap in gaps {
        add.execute(params![id.get(), ms(gap.from_ms), ms(gap.to_ms), gap.why.name()])?;
    }
    let mut add = db.prepare_cached(
        "INSERT INTO recording_text (recording_id, start_ms, end_ms, text) VALUES (?1, ?2, ?3, ?4)",
    )?;
    for said in text {
        add.execute(params![id.get(), ms(said.start_ms), ms(said.end_ms), said.text.expose()])?;
    }
    Ok(())
}

fn ms(value: u64) -> i64 {
    i64::try_from(value).unwrap_or(i64::MAX)
}

fn log(
    db: &Connection,
    now: Timestamp,
    by: Option<UserId>,
    step: &'static str,
    what: &Recording,
) -> rusqlite::Result<()> {
    audit::insert_recording(db, now, by, step, (what.id, &what.meeting))
}

fn get(db: &Connection, id: i64) -> rusqlite::Result<Recording> {
    find(db, "id = ?1", [id])?.ok_or(rusqlite::Error::QueryReturnedNoRows)
}

fn find(
    db: &Connection,
    which: &str,
    params: impl rusqlite::Params,
) -> rusqlite::Result<Option<Recording>> {
    db.prepare_cached(&format!("SELECT {COLUMNS} FROM recordings WHERE {which}"))?
        .query_row(params, read)
        .optional()
}

fn read(row: &Row<'_>) -> rusqlite::Result<Recording> {
    let state: String = row.get(4)?;
    let state = RecordingState::ALL.iter().find(|(_, name)| *name == state);
    let (state, _) =
        state.ok_or_else(|| rusqlite::Error::InvalidColumnType(4, "state".into(), Type::Text))?;
    Ok(Recording {
        id: RecordingId::new(row.get(0)?),
        meeting: row.get(1)?,
        officer: UserId::new(from_db(row.get(2)?)),
        form_key: row.get(3)?,
        state: *state,
        started_at: from_ms(row.get(5)?)?,
        seen_at: from_ms(row.get(6)?)?,
        ended_at: row.get::<_, Option<i64>>(7)?.map(from_ms).transpose()?,
        next_piece: row.get(8)?,
        heard_ms: from_db(row.get(9)?),
    })
}

#[cfg(test)]
mod tests;
