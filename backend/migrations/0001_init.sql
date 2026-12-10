-- agentCranny schema v1.
-- Kept to portable SQL (TEXT/INTEGER, ISO-8601 timestamps) so a PostgreSQL
-- migration set can mirror it 1:1. Provider credentials are never stored here.

CREATE TABLE IF NOT EXISTS requests (
    id           TEXT PRIMARY KEY,
    application  TEXT NOT NULL,
    agent        TEXT NOT NULL,
    prompt       TEXT NOT NULL,
    workspace    TEXT NOT NULL,
    model        TEXT,
    status       TEXT NOT NULL,
    session_id   TEXT,
    exit_code    INTEGER,
    error        TEXT,
    result       TEXT,
    payload      TEXT NOT NULL,          -- JSON: original request body
    created_at   TEXT NOT NULL,
    started_at   TEXT,
    finished_at  TEXT,
    duration_ms  INTEGER
);

CREATE INDEX IF NOT EXISTS idx_requests_created ON requests (created_at DESC);
CREATE INDEX IF NOT EXISTS idx_requests_status  ON requests (status);

CREATE TABLE IF NOT EXISTS events (
    request_id  TEXT NOT NULL REFERENCES requests(id) ON DELETE CASCADE,
    seq         INTEGER NOT NULL,
    kind        TEXT NOT NULL,
    ts          TEXT NOT NULL,
    data        TEXT NOT NULL,           -- JSON: normalized payload
    raw         TEXT,                    -- JSON: original provider event (optional)
    PRIMARY KEY (request_id, seq)
);
