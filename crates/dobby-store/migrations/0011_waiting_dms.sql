-- Dobby opens only so many threads an hour for Instagram DMs. Who has none yet waits for one.
ALTER TABLE dm_threads ADD COLUMN opened_at INTEGER NOT NULL DEFAULT 0;
-- Since when, or NULL.
ALTER TABLE dm_conversations ADD COLUMN waiting_since INTEGER;
-- When the relay's channel was last told that it waits. Kept afterwards, to not say it too often.
ALTER TABLE dm_conversations ADD COLUMN told_at INTEGER;

CREATE INDEX dm_threads_conversation ON dm_threads (conversation);
