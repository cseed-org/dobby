-- How far the notes of a recording are.
CREATE TABLE new_recordings (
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
INSERT INTO new_recordings
    (id, meeting, officer_id, token_hash, form_key, state, started_at, seen_at, ended_at, next_piece, heard_ms)
SELECT id, meeting, officer_id, token_hash, form_key, state, started_at, seen_at, ended_at, next_piece, heard_ms
FROM recordings;
-- The numbers go on after those that are gone too.
DELETE FROM sqlite_sequence WHERE name = 'new_recordings';
INSERT INTO sqlite_sequence (name, seq)
SELECT 'new_recordings', seq FROM sqlite_sequence WHERE name = 'recordings';
DROP TABLE recordings;
ALTER TABLE new_recordings RENAME TO recordings;
-- One at a time for the whole club.
CREATE UNIQUE INDEX recordings_open ON recordings ((1)) WHERE state IN ('recording', 'writing');
CREATE INDEX recordings_by_meeting ON recordings (meeting);
