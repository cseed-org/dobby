-- How often the model was asked for summaries, by the club's local day and by channel, whose threads count
-- with it. Earlier days are removed.
CREATE TABLE summary_requests (
    day TEXT NOT NULL,
    channel_id INTEGER NOT NULL,
    requests INTEGER NOT NULL,
    -- Of these, for conversations that had a summary before.
    rebuilds INTEGER NOT NULL,
    PRIMARY KEY (day, channel_id)
) STRICT, WITHOUT ROWID;

-- When this message was last summarized again, because its summary was taken apart: 0 if that is still to
-- come, and NULL if none ever was.
ALTER TABLE messages ADD COLUMN rebuilt_at INTEGER;

-- Only when the words changed: noting the time above must not make the search index work.
DROP TRIGGER messages_fts_update;
CREATE TRIGGER messages_fts_update AFTER UPDATE OF author_name, content ON messages BEGIN
    INSERT INTO messages_fts (messages_fts, rowid, author_name, content)
    VALUES ('delete', old.id, old.author_name, old.content);
    INSERT INTO messages_fts (rowid, author_name, content)
    VALUES (new.id, new.author_name, new.content);
END;
