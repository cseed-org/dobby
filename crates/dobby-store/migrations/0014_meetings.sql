-- What people wrote is never stored here: at the end, Dobby reads it in Discord.
-- Of the channel a thread is in.
ALTER TABLE meetings ADD COLUMN parent_id INTEGER;
-- The event or project it is about, as JSON, if someone said it.
ALTER TABLE meetings ADD COLUMN target TEXT CHECK (json_valid(target));
-- Ends by itself then.
ALTER TABLE meetings ADD COLUMN ends_at INTEGER;
-- Dobby's own messages that say that it begins and that it ended. What stands between them counts. Without
-- the first, nobody was told, so nothing may be read.
ALTER TABLE meetings ADD COLUMN first_message_id INTEGER;
ALTER TABLE meetings ADD COLUMN last_message_id INTEGER;

CREATE UNIQUE INDEX meetings_open ON meetings (channel_id) WHERE state = 'open';
