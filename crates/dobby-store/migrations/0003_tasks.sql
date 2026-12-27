-- As for messages: the channel of a thread.
ALTER TABLE tasks ADD COLUMN parent_id INTEGER;
-- The dashboard's ID and title.
ALTER TABLE tasks ADD COLUMN event_id TEXT;
ALTER TABLE tasks ADD COLUMN event_title TEXT;
-- The next local day the owner hears of it. Moved on before the reminder is sent, so none is sent
-- twice. NULL when there is none to come.
ALTER TABLE tasks ADD COLUMN remind_on TEXT;
ALTER TABLE tasks ADD COLUMN snoozed_until TEXT;

-- Someone asked someone to take a task: a new one, or one its owner wants to hand over. The owner stays
-- the owner until the other accepts. The newest offer of a task is the only one that can be waiting.
CREATE TABLE task_offers (
    id INTEGER PRIMARY KEY,
    -- NULL once the task is deleted: the offer still counts for the limit of that day.
    task_id INTEGER REFERENCES tasks (id) ON DELETE SET NULL,
    from_id INTEGER NOT NULL,
    to_id INTEGER NOT NULL,
    state TEXT NOT NULL DEFAULT 'waiting'
        CHECK (state IN ('waiting', 'accepted', 'declined', 'withdrawn')),
    created_at INTEGER NOT NULL,
    -- Set before the DM is sent, so that it is sent once.
    sent_at INTEGER,
    answered_at INTEGER
) STRICT;
CREATE UNIQUE INDEX task_offers_waiting ON task_offers (task_id) WHERE state = 'waiting';
CREATE INDEX task_offers_by_task ON task_offers (task_id);
CREATE INDEX task_offers_by_person ON task_offers (to_id, state);

-- What Dobby may send a person by DM. No row: everything about their own tasks.
CREATE TABLE task_people (
    person_id INTEGER PRIMARY KEY,
    muted_at INTEGER,
    -- Their DMs were closed. Nothing is sent until they turn reminders on again.
    unreachable_at INTEGER,
    -- When they last got a DM that offers tasks, so that the next one waits.
    asked_at INTEGER,
    -- The local day of their last reminder: one a day.
    reminded_on TEXT
) STRICT;

-- Each weekly digest, from just before it is posted, so that none is posted twice.
CREATE TABLE digests (
    occurrence INTEGER PRIMARY KEY,
    claimed_at INTEGER NOT NULL
) STRICT;

-- While a source message is being edited or deleted, the task is hidden like everything else.
CREATE VIEW readable_tasks AS
SELECT * FROM tasks AS t
WHERE NOT EXISTS (
        SELECT 1 FROM task_sources AS s
        JOIN message_changes AS c ON c.message_id = s.message_id
        WHERE s.task_id = t.id
    )
    AND NOT EXISTS (
        SELECT 1 FROM message_changes AS c
        WHERE c.kind = 'channel_deleted' AND c.channel_id IN (t.channel_id, t.parent_id)
    );
