-- Who is signed in to Dobby's page.
CREATE TABLE sessions (
    -- SHA-256 of the cookie, so that a copy of this file signs nobody in.
    token_hash BLOB PRIMARY KEY CHECK (length(token_hash) = 32),
    user_id INTEGER NOT NULL,
    -- Goes into every form. A renewed session keeps it, so a page that is still open works on.
    form_key TEXT NOT NULL,
    -- Until when they count as an admin. NULL for someone who isn't one.
    admin_until INTEGER,
    expires_at INTEGER NOT NULL
) STRICT, WITHOUT ROWID;

-- The dashboard's codes that were used, until they would have expired anyway.
CREATE TABLE used_sign_in_codes (
    id TEXT PRIMARY KEY,
    expires_at INTEGER NOT NULL
) STRICT, WITHOUT ROWID;

-- A setting's old and new value, as JSON. Only of settings that hold nothing secret or private.
ALTER TABLE audit_log ADD COLUMN before TEXT;
ALTER TABLE audit_log ADD COLUMN after TEXT;
