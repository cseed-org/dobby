-- Who is signed in to Dobby's page.
CREATE TABLE sessions (
    -- SHA-256 of the cookie, so that a copy of this file signs nobody in.
    token_hash BLOB PRIMARY KEY CHECK (length(token_hash) = 32),
    user_id INTEGER NOT NULL,
    is_admin INTEGER NOT NULL CHECK (is_admin IN (0, 1)),
    expires_at INTEGER NOT NULL
) STRICT, WITHOUT ROWID;

-- The dashboard's codes that were used, until they would have expired anyway.
CREATE TABLE used_sign_in_codes (
    id TEXT PRIMARY KEY,
    expires_at INTEGER NOT NULL
) STRICT, WITHOUT ROWID;
