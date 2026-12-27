-- Dobby opens only so many threads an hour for Instagram DMs. Who has none open waits for one.
ALTER TABLE dm_threads ADD COLUMN opened_at INTEGER NOT NULL DEFAULT 0;
-- Since when, or NULL.
ALTER TABLE dm_conversations ADD COLUMN waiting_since INTEGER;
-- How often in a row it could not be passed on.
ALTER TABLE dm_conversations ADD COLUMN failures INTEGER NOT NULL DEFAULT 0;
-- When the relay's channel was last told that it waits. Kept afterwards, to not say it too often.
ALTER TABLE dm_conversations ADD COLUMN told_at INTEGER;
-- When it was last told that there was more news than Dobby can list. That has an hour of its own.
ALTER TABLE dm_conversations ADD COLUMN told_of_missing_at INTEGER;

CREATE INDEX dm_threads_conversation ON dm_threads (conversation);
