-- What Dobby already said about something on the dashboard, so that it says it once. IDs and
-- statuses, never text.
CREATE TABLE notices (
    kind TEXT NOT NULL,
    id TEXT NOT NULL,
    value TEXT NOT NULL,
    -- Whom it is about, for requests.
    person_id INTEGER,
    changed_at INTEGER NOT NULL,
    PRIMARY KEY (kind, id)
) STRICT, WITHOUT ROWID;

-- The request that someone is filling in, one for each person. It holds what they wrote, so it goes
-- when it is sent, cancelled or a day old.
CREATE TABLE open_requests (
    person_id INTEGER PRIMARY KEY,
    channel_id INTEGER NOT NULL,
    -- The message of the last answer.
    last_message_id INTEGER NOT NULL,
    version INTEGER NOT NULL,
    content TEXT NOT NULL CHECK (json_valid(content)),
    updated_at INTEGER NOT NULL
) STRICT;
