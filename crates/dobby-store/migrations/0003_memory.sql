-- In every content_hash column there is no hash but when the message was last edited: see Fingerprint.

-- To compare a channel with Discord page by page.
CREATE INDEX messages_by_id ON messages (channel_id, id);

-- Channels and threads that are gone from Discord. Without it, a page of history that was read
-- before the deletion could bring their messages back.
CREATE TABLE deleted_channels (
    channel_id INTEGER PRIMARY KEY,
    deleted_at INTEGER NOT NULL
) STRICT;

-- Sources that a restored backup has to compare with Discord. What rests on them is hidden until then.
CREATE TABLE unchecked_messages (
    message_id INTEGER PRIMARY KEY,
    channel_id INTEGER NOT NULL
) STRICT;
CREATE INDEX unchecked_messages_by_channel ON unchecked_messages (channel_id, message_id);

DROP VIEW readable_topics;
DROP VIEW readable_decisions;

-- A message counts as summarized once it is in topic_messages.
ALTER TABLE memory_channels DROP COLUMN summarized_to;

-- Every message the model read for a topic, cited or not: each can have shaped its words. A topic that
-- is hidden from the start says that there was nothing worth keeping in these.
CREATE TABLE topic_messages (
    topic_id INTEGER NOT NULL REFERENCES topics (id) ON DELETE CASCADE,
    message_id INTEGER NOT NULL,
    content_hash BLOB NOT NULL,
    PRIMARY KEY (topic_id, message_id)
) STRICT, WITHOUT ROWID;
CREATE INDEX topic_messages_by_message ON topic_messages (message_id);

-- The topic a decision was found with. Both go when the topic is built again.
ALTER TABLE decisions ADD COLUMN topic_id INTEGER REFERENCES topics (id) ON DELETE CASCADE;
CREATE INDEX decisions_by_topic ON decisions (topic_id);

-- Without its parent, a thread's summary would outlive the channel it was in.
CREATE TRIGGER topics_know_their_parent BEFORE INSERT ON topics
WHEN EXISTS (
    SELECT 1 FROM messages AS m
    WHERE m.channel_id = new.channel_id AND m.parent_id IS NOT new.parent_id
) BEGIN
    SELECT RAISE (ABORT, 'a thread needs its parent');
END;
CREATE TRIGGER decisions_know_their_parent BEFORE INSERT ON decisions
WHEN EXISTS (
    SELECT 1 FROM messages AS m
    WHERE m.channel_id = new.channel_id AND m.parent_id IS NOT new.parent_id
) BEGIN
    SELECT RAISE (ABORT, 'a thread needs its parent');
END;

CREATE VIRTUAL TABLE decisions_fts USING fts5 (
    subject, value, content = 'decisions', content_rowid = 'id'
);
INSERT INTO decisions_fts (decisions_fts, rank) VALUES ('secure-delete', 1);
INSERT INTO decisions_fts (rowid, subject, value) SELECT id, subject, value FROM decisions;
CREATE TRIGGER decisions_fts_insert AFTER INSERT ON decisions BEGIN
    INSERT INTO decisions_fts (rowid, subject, value) VALUES (new.id, new.subject, new.value);
END;
CREATE TRIGGER decisions_fts_delete AFTER DELETE ON decisions BEGIN
    INSERT INTO decisions_fts (decisions_fts, rowid, subject, value)
    VALUES ('delete', old.id, old.subject, old.value);
END;
CREATE TRIGGER decisions_fts_update AFTER UPDATE OF subject, value ON decisions BEGIN
    INSERT INTO decisions_fts (decisions_fts, rowid, subject, value)
    VALUES ('delete', old.id, old.subject, old.value);
    INSERT INTO decisions_fts (rowid, subject, value) VALUES (new.id, new.subject, new.value);
END;

-- Messages that must not be used now, nor anything made from them.
CREATE VIEW doubtful_messages AS
SELECT message_id FROM message_changes WHERE message_id IS NOT NULL
UNION ALL
SELECT message_id FROM unchecked_messages;

CREATE VIEW readable_topics AS
SELECT * FROM topics AS t
WHERE t.hidden_at IS NULL
    AND NOT EXISTS (
        SELECT 1 FROM topic_messages AS s
        JOIN doubtful_messages AS d ON d.message_id = s.message_id
        WHERE s.topic_id = t.id
    )
    AND NOT EXISTS (
        SELECT 1 FROM claims
        JOIN claim_sources AS s ON s.claim_id = claims.id
        JOIN doubtful_messages AS d ON d.message_id = s.message_id
        WHERE claims.topic_id = t.id
    )
    AND NOT EXISTS (
        SELECT 1 FROM message_changes AS c
        WHERE c.kind = 'channel_deleted' AND c.channel_id IN (t.channel_id, t.parent_id)
    );

CREATE VIEW readable_decisions AS
SELECT * FROM decisions AS d
WHERE d.hidden_at IS NULL
    AND NOT EXISTS (
        SELECT 1 FROM decision_sources AS s
        JOIN doubtful_messages AS m ON m.message_id = s.message_id
        WHERE s.decision_id = d.id
    )
    AND NOT EXISTS (
        SELECT 1 FROM topic_messages AS s
        JOIN doubtful_messages AS m ON m.message_id = s.message_id
        WHERE s.topic_id = d.topic_id
    )
    AND NOT EXISTS (
        SELECT 1 FROM message_changes AS c
        WHERE c.kind = 'channel_deleted' AND c.channel_id IN (d.channel_id, d.parent_id)
    );
