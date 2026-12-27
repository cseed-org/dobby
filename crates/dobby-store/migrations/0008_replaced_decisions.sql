-- What a decision said that a later one replaced, once the decision itself was removed with its topic. When
-- the message is summarized again, the outdated decision must not come back from it. IDs and edit times only.
CREATE TABLE replaced_sources (
    message_id INTEGER NOT NULL,
    content_hash BLOB NOT NULL,
    channel_id INTEGER,
    parent_id INTEGER,
    PRIMARY KEY (message_id, content_hash)
) STRICT, WITHOUT ROWID;

-- No answer is better than an outdated one: without its successor, a decision is hidden and not current
-- again. Triggers, because decisions also go together with their topic.
CREATE TRIGGER decisions_stay_replaced BEFORE DELETE ON decisions BEGIN
    UPDATE decisions SET hidden_at = old.decided_at
    WHERE superseded_by = old.id AND hidden_at IS NULL;
END;
CREATE TRIGGER decisions_leave_what_was_replaced BEFORE DELETE ON decisions
WHEN old.superseded_by IS NOT NULL OR old.hidden_at IS NOT NULL BEGIN
    INSERT OR IGNORE INTO replaced_sources
    SELECT message_id, content_hash, old.channel_id, old.parent_id FROM decision_sources
    WHERE decision_id = old.id;
END;

-- The same as long as its successor is only hidden: while that one's message is being deleted.
DROP VIEW readable_decisions;
CREATE VIEW sound_decisions AS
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
CREATE VIEW readable_decisions AS
SELECT * FROM sound_decisions
WHERE superseded_by IS NULL OR superseded_by IN (SELECT id FROM sound_decisions);

-- Messages that mention Dobby since an edit, by the time of that edit. They are not remembered, and a page
-- of history that was read before the edit must not bring the old words back.
CREATE TABLE dobby_mentions (
    message_id INTEGER PRIMARY KEY,
    version INTEGER NOT NULL
) STRICT;
