-- Recordings of meetings in person, until their notes are made. Never the sound.
CREATE TABLE recordings (
    -- Never given twice: the log tells recordings apart by it.
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    -- The dashboard's ID.
    meeting TEXT NOT NULL,
    officer_id INTEGER NOT NULL,
    -- Of the cookie that may send its sound.
    token_hash BLOB NOT NULL UNIQUE,
    form_key TEXT NOT NULL,
    -- 'writing': no more sound comes, and the rest of it becomes text. 'heard': all of it is. 'noted': its notes
    -- are on the dashboard. 'failed': nothing could be heard. 'given_up': the notes could not be made.
    state TEXT NOT NULL
        CHECK (state IN ('recording', 'writing', 'heard', 'noted', 'failed', 'given_up')),
    -- The officer knows that the dashboard is away.
    has_heard_of_wait INTEGER NOT NULL DEFAULT 0,
    -- The officer knows that there are no notes.
    has_heard_of_failure INTEGER NOT NULL DEFAULT 0,
    -- For 'failed' and 'given_up': the dashboard knows too.
    is_settled INTEGER NOT NULL DEFAULT 0,
    started_at INTEGER NOT NULL,
    -- When the browser was last there.
    seen_at INTEGER NOT NULL,
    ended_at INTEGER,
    next_piece INTEGER NOT NULL DEFAULT 0,
    -- Where the last piece ends, in milliseconds from the start.
    heard_ms INTEGER NOT NULL DEFAULT 0
) STRICT;
-- One at a time for the whole club.
CREATE UNIQUE INDEX recordings_open ON recordings ((1)) WHERE state IN ('recording', 'writing');
CREATE INDEX recordings_by_meeting ON recordings (meeting);

CREATE TABLE recording_text (
    id INTEGER PRIMARY KEY,
    recording_id INTEGER NOT NULL REFERENCES recordings (id) ON DELETE CASCADE,
    start_ms INTEGER NOT NULL,
    end_ms INTEGER NOT NULL,
    text TEXT NOT NULL
) STRICT;
CREATE INDEX recording_text_by_recording ON recording_text (recording_id);

-- Where nothing was heard, or words can be missing.
CREATE TABLE recording_gaps (
    id INTEGER PRIMARY KEY,
    recording_id INTEGER NOT NULL REFERENCES recordings (id) ON DELETE CASCADE,
    from_ms INTEGER NOT NULL,
    to_ms INTEGER NOT NULL,
    why TEXT NOT NULL CHECK (why IN ('paused', 'away', 'lost'))
) STRICT;
CREATE INDEX recording_gaps_by_recording ON recording_gaps (recording_id);
