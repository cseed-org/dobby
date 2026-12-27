-- The Instagram DM relay. IDs and times only: what people wrote is in Discord and on Instagram.
CREATE TABLE dm_conversations (
    id TEXT PRIMARY KEY,
    -- The other person's ID, which is only valid for the club's account.
    participant TEXT,
    -- The newest message that was handled, also one of ours.
    last_message TEXT,
    last_message_at INTEGER NOT NULL,
    -- When the other person last wrote. Instagram allows answers for a day.
    last_inbound_at INTEGER,
    -- Instagram's own time of the last change, to see whether there is something new.
    changed_at INTEGER NOT NULL
) STRICT;

CREATE TABLE dm_threads (
    -- Discord's ID.
    thread INTEGER PRIMARY KEY,
    -- Forgotten earlier than the thread, so that people who write in an old one still get an answer.
    conversation TEXT REFERENCES dm_conversations (id) ON DELETE SET NULL,
    closed_at INTEGER,
    -- Since when an answer is being sent, so that two people can't both send one.
    answering_at INTEGER
) STRICT;

CREATE UNIQUE INDEX dm_threads_open ON dm_threads (conversation) WHERE closed_at IS NULL;
