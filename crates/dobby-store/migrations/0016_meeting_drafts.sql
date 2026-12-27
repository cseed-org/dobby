-- The meeting's draft on the dashboard: with what Dobby asks for it, so that asking again makes no second one,
-- and its ID there. They are removed once Dobby has nothing more to do for it. The ID of a draft that gets no
-- notes stays until the dashboard knows that.
ALTER TABLE meetings ADD COLUMN draft_key TEXT;
ALTER TABLE meetings ADD COLUMN draft_restricted INTEGER CHECK (draft_restricted IN (0, 1));
ALTER TABLE meetings ADD COLUMN draft_id TEXT;

-- Finished notes that the dashboard doesn't have yet. Never in a backup, and gone when it has them or when
-- they expire.
CREATE TABLE unsent_notes (
    draft_id TEXT PRIMARY KEY,
    -- Sent with it each time, so that the dashboard takes it once.
    key TEXT NOT NULL,
    -- Which messages they were made from, as they were then.
    made_from BLOB NOT NULL,
    result TEXT NOT NULL CHECK (json_valid(result)),
    expires_at INTEGER NOT NULL
) STRICT, WITHOUT ROWID;
