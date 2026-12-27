-- How often the model was asked for meeting notes, by the club's local day. Earlier days are removed.
CREATE TABLE meeting_requests (
    day TEXT PRIMARY KEY,
    requests INTEGER NOT NULL
) STRICT, WITHOUT ROWID;
