-- How often calls to each connected service worked, by hour. Only counts and times.
CREATE TABLE connector_health (
    service TEXT NOT NULL,
    -- When the hour began.
    hour INTEGER NOT NULL,
    worked INTEGER NOT NULL DEFAULT 0,
    failed INTEGER NOT NULL DEFAULT 0,
    last_worked_at INTEGER,
    last_failed_at INTEGER,
    PRIMARY KEY (service, hour)
) STRICT, WITHOUT ROWID;
