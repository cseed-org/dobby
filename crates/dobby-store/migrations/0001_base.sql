-- Times are UTC milliseconds. Discord IDs are 64-bit integers.
-- Everything derived from messages names its source messages, so a deletion can follow them.

CREATE TABLE settings (
    key TEXT PRIMARY KEY,
    value TEXT NOT NULL CHECK (json_valid(value)),
    updated_by INTEGER,
    updated_at INTEGER NOT NULL
) STRICT;

-- Channels an admin turned memory on for. No row, no memory.
CREATE TABLE memory_channels (
    channel_id INTEGER PRIMARY KEY,
    enabled_by INTEGER NOT NULL,
    enabled_at INTEGER NOT NULL,
    -- Messages up to here are in topics.
    summarized_to INTEGER
) STRICT;

CREATE TABLE messages (
    id INTEGER PRIMARY KEY,
    channel_id INTEGER NOT NULL,
    -- Of the channel a thread is in.
    parent_id INTEGER,
    author_id INTEGER NOT NULL,
    author_name TEXT NOT NULL,
    reply_to INTEGER,
    content TEXT NOT NULL,
    content_hash BLOB NOT NULL,
    sent_at INTEGER NOT NULL,
    edited_at INTEGER,
    expires_at INTEGER NOT NULL
) STRICT;
CREATE INDEX messages_by_channel ON messages (channel_id, sent_at);
CREATE INDEX messages_by_expiry ON messages (expires_at);

-- Which messages are gone from Discord, never what they said. Backups hold this and not messages, so
-- a restored summary can be checked against it.
CREATE TABLE deleted_messages (
    message_id INTEGER PRIMARY KEY,
    channel_id INTEGER NOT NULL,
    deleted_at INTEGER NOT NULL
) STRICT;

-- Edits and deletions that not every feature has handled yet. A row is here before anyone hears of the
-- change, so what depends on the message is hidden at once: always read through the readable_ views.
CREATE TABLE message_changes (
    id INTEGER PRIMARY KEY,
    kind TEXT NOT NULL CHECK (kind IN ('edited', 'deleted', 'channel_deleted')),
    channel_id INTEGER NOT NULL,
    message_id INTEGER,
    attempts INTEGER NOT NULL DEFAULT 0,
    retry_at INTEGER NOT NULL,
    CHECK ((message_id IS NULL) = (kind = 'channel_deleted'))
) STRICT;
CREATE INDEX message_changes_by_message ON message_changes (message_id);
CREATE INDEX message_changes_by_channel ON message_changes (channel_id, kind);
CREATE INDEX message_changes_by_retry ON message_changes (retry_at);

CREATE VIEW readable_messages AS
SELECT * FROM messages AS m
WHERE NOT EXISTS (SELECT 1 FROM message_changes AS c WHERE c.message_id = m.id)
    AND NOT EXISTS (
        SELECT 1 FROM message_changes AS c
        WHERE c.kind = 'channel_deleted' AND c.channel_id IN (m.channel_id, m.parent_id)
    );

CREATE VIRTUAL TABLE messages_fts USING fts5 (
    author_name, content, content = 'messages', content_rowid = 'id'
);
-- Removes deleted words from the index at once instead of marking them.
INSERT INTO messages_fts (messages_fts, rank) VALUES ('secure-delete', 1);
CREATE TRIGGER messages_fts_insert AFTER INSERT ON messages BEGIN
    INSERT INTO messages_fts (rowid, author_name, content)
    VALUES (new.id, new.author_name, new.content);
END;
CREATE TRIGGER messages_fts_delete AFTER DELETE ON messages BEGIN
    INSERT INTO messages_fts (messages_fts, rowid, author_name, content)
    VALUES ('delete', old.id, old.author_name, old.content);
END;
CREATE TRIGGER messages_fts_update AFTER UPDATE ON messages BEGIN
    INSERT INTO messages_fts (messages_fts, rowid, author_name, content)
    VALUES ('delete', old.id, old.author_name, old.content);
    INSERT INTO messages_fts (rowid, author_name, content)
    VALUES (new.id, new.author_name, new.content);
END;

-- A summary of one conversation in one channel, built from raw messages and never edited. A
-- rebuild adds a row and hides the old one.
CREATE TABLE topics (
    id INTEGER PRIMARY KEY,
    channel_id INTEGER NOT NULL,
    -- As for messages. It stays when they expire.
    parent_id INTEGER,
    title TEXT NOT NULL,
    summary TEXT NOT NULL,
    first_message_at INTEGER NOT NULL,
    last_message_at INTEGER NOT NULL,
    created_at INTEGER NOT NULL,
    -- Set as soon as a source message is edited or deleted. Hidden topics answer nothing.
    hidden_at INTEGER
) STRICT;
CREATE INDEX topics_by_channel ON topics (channel_id, last_message_at);

CREATE VIRTUAL TABLE topics_fts USING fts5 (
    title, summary, content = 'topics', content_rowid = 'id'
);
INSERT INTO topics_fts (topics_fts, rank) VALUES ('secure-delete', 1);
CREATE TRIGGER topics_fts_insert AFTER INSERT ON topics BEGIN
    INSERT INTO topics_fts (rowid, title, summary) VALUES (new.id, new.title, new.summary);
END;
CREATE TRIGGER topics_fts_delete AFTER DELETE ON topics BEGIN
    INSERT INTO topics_fts (topics_fts, rowid, title, summary)
    VALUES ('delete', old.id, old.title, old.summary);
END;
CREATE TRIGGER topics_are_immutable BEFORE UPDATE OF channel_id, parent_id, title, summary ON topics BEGIN
    SELECT RAISE (ABORT, 'topics are immutable');
END;

-- One statement in a summary.
CREATE TABLE claims (
    id INTEGER PRIMARY KEY,
    topic_id INTEGER NOT NULL REFERENCES topics (id) ON DELETE CASCADE,
    text TEXT NOT NULL
) STRICT;
CREATE INDEX claims_by_topic ON claims (topic_id);

-- No foreign key to messages: the ID and hash outlive the message's 90 days, its words do not.
CREATE TABLE claim_sources (
    claim_id INTEGER NOT NULL REFERENCES claims (id) ON DELETE CASCADE,
    message_id INTEGER NOT NULL,
    content_hash BLOB NOT NULL,
    PRIMARY KEY (claim_id, message_id)
) STRICT, WITHOUT ROWID;
CREATE INDEX claim_sources_by_message ON claim_sources (message_id);

CREATE VIEW readable_topics AS
SELECT * FROM topics AS t
WHERE t.hidden_at IS NULL
    AND NOT EXISTS (
        SELECT 1 FROM claims
        JOIN claim_sources AS s ON s.claim_id = claims.id
        JOIN message_changes AS c ON c.message_id = s.message_id
        WHERE claims.topic_id = t.id
    )
    AND NOT EXISTS (
        SELECT 1 FROM message_changes AS c
        WHERE c.kind = 'channel_deleted' AND c.channel_id IN (t.channel_id, t.parent_id)
    );

-- Closed by a newer decision, never overwritten.
CREATE TABLE decisions (
    id INTEGER PRIMARY KEY,
    channel_id INTEGER,
    -- As for topics.
    parent_id INTEGER,
    meeting_id INTEGER REFERENCES meetings (id) ON DELETE SET NULL,
    subject TEXT NOT NULL,
    value TEXT NOT NULL,
    status TEXT NOT NULL CHECK (status IN ('decided', 'proposed', 'unclear')),
    decided_at INTEGER NOT NULL,
    superseded_by INTEGER REFERENCES decisions (id) ON DELETE SET NULL,
    -- As for topics.
    hidden_at INTEGER,
    CHECK (channel_id IS NOT NULL OR meeting_id IS NOT NULL)
) STRICT;
CREATE INDEX decisions_by_channel ON decisions (channel_id, decided_at);
CREATE INDEX decisions_by_meeting ON decisions (meeting_id);
CREATE INDEX decisions_by_successor ON decisions (superseded_by);

CREATE TABLE decision_sources (
    decision_id INTEGER NOT NULL REFERENCES decisions (id) ON DELETE CASCADE,
    message_id INTEGER NOT NULL,
    content_hash BLOB NOT NULL,
    PRIMARY KEY (decision_id, message_id)
) STRICT, WITHOUT ROWID;
CREATE INDEX decision_sources_by_message ON decision_sources (message_id);

CREATE VIEW readable_decisions AS
SELECT * FROM decisions AS d
WHERE d.hidden_at IS NULL
    AND NOT EXISTS (
        SELECT 1 FROM decision_sources AS s
        JOIN message_changes AS c ON c.message_id = s.message_id
        WHERE s.decision_id = d.id
    )
    AND NOT EXISTS (
        SELECT 1 FROM message_changes AS c
        WHERE c.kind = 'channel_deleted' AND c.channel_id IN (d.channel_id, d.parent_id)
    );

-- Holds the notes' state only. Audio and transcripts are never stored here.
CREATE TABLE meetings (
    id INTEGER PRIMARY KEY,
    organizer_id INTEGER NOT NULL,
    -- NULL when recorded in person.
    channel_id INTEGER,
    title TEXT NOT NULL,
    state TEXT NOT NULL CHECK (state IN ('open', 'writing', 'filed', 'failed', 'cancelled')),
    consent_confirmed_at INTEGER,
    started_at INTEGER NOT NULL,
    ended_at INTEGER
) STRICT;

CREATE TABLE tasks (
    id INTEGER PRIMARY KEY,
    title TEXT NOT NULL,
    created_by INTEGER NOT NULL,
    -- A task counts only once its owner accepted it.
    owner_id INTEGER NOT NULL,
    state TEXT NOT NULL CHECK (state IN ('offered', 'accepted', 'done', 'declined', 'cancelled')),
    -- A local date, YYYY-MM-DD, in the club's time zone.
    due_on TEXT,
    channel_id INTEGER,
    meeting_id INTEGER REFERENCES meetings (id) ON DELETE SET NULL,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
) STRICT;
CREATE INDEX tasks_by_owner ON tasks (owner_id, state, due_on);
CREATE INDEX tasks_by_meeting ON tasks (meeting_id);

-- For a task that came from messages.
CREATE TABLE task_sources (
    task_id INTEGER NOT NULL REFERENCES tasks (id) ON DELETE CASCADE,
    message_id INTEGER NOT NULL,
    content_hash BLOB NOT NULL,
    PRIMARY KEY (task_id, message_id)
) STRICT, WITHOUT ROWID;
CREATE INDEX task_sources_by_message ON task_sources (message_id);

CREATE TABLE jobs (
    id INTEGER PRIMARY KEY,
    name TEXT NOT NULL,
    -- What repeats, or what a single run is about, for example 'digest' or 'reminder:12'.
    schedule_key TEXT NOT NULL,
    occurrence INTEGER NOT NULL,
    payload TEXT NOT NULL CHECK (json_valid(payload)),
    state TEXT NOT NULL DEFAULT 'pending'
        CHECK (state IN ('pending', 'running', 'done', 'skipped', 'failed', 'unknown')),
    run_at INTEGER NOT NULL,
    attempts INTEGER NOT NULL DEFAULT 0,
    max_attempts INTEGER NOT NULL CHECK (max_attempts > 0),
    lease_owner TEXT,
    lease_until INTEGER,
    finished_at INTEGER,
    UNIQUE (schedule_key, occurrence),
    CHECK ((state = 'running') = (lease_owner IS NOT NULL AND lease_until IS NOT NULL))
) STRICT;
CREATE INDEX jobs_by_state ON jobs (state, run_at);

CREATE TABLE pending_actions (
    id INTEGER PRIMARY KEY,
    requester_id INTEGER NOT NULL,
    tool TEXT NOT NULL,
    target TEXT NOT NULL,
    parameters TEXT NOT NULL CHECK (json_valid(parameters)),
    approval TEXT NOT NULL CHECK (json_valid(approval)),
    -- In the card's buttons. NULL in a restored backup, whose cards no longer work.
    nonce TEXT UNIQUE,
    -- Names this action to other services, which ignore a repeat. Random, because IDs come again
    -- after a restore.
    key TEXT NOT NULL UNIQUE,
    state TEXT NOT NULL DEFAULT 'pending' CHECK (
        state IN ('pending', 'executing', 'done', 'failed', 'unknown', 'cancelled', 'expired')
    ),
    created_at INTEGER NOT NULL,
    expires_at INTEGER NOT NULL
) STRICT;
CREATE INDEX pending_actions_by_state ON pending_actions (state, expires_at);

CREATE TABLE action_approvals (
    action_id INTEGER NOT NULL REFERENCES pending_actions (id) ON DELETE CASCADE,
    approver_id INTEGER NOT NULL,
    approved_at INTEGER NOT NULL,
    PRIMARY KEY (action_id, approver_id)
) STRICT, WITHOUT ROWID;

-- One row per action that started. The primary key makes a second execution impossible.
CREATE TABLE executions (
    action_id INTEGER PRIMARY KEY REFERENCES pending_actions (id) ON DELETE CASCADE,
    started_at INTEGER NOT NULL,
    finished_at INTEGER,
    -- The ID the other service gave the result.
    external_id TEXT
) STRICT;

-- Who did what to which thing, and how it ended. Never what was said.
CREATE TABLE audit_log (
    id INTEGER PRIMARY KEY,
    at INTEGER NOT NULL,
    -- NULL when Dobby acted by itself.
    actor_id INTEGER,
    action TEXT NOT NULL,
    subject TEXT NOT NULL,
    outcome TEXT NOT NULL
) STRICT;
CREATE INDEX audit_log_by_time ON audit_log (at);
CREATE TRIGGER audit_log_is_append_only BEFORE UPDATE ON audit_log BEGIN
    SELECT RAISE (ABORT, 'the audit log is append-only');
END;
