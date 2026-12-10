-- Per-person API keys (only a SHA-256 hash is stored) and request ownership/routing.
CREATE TABLE IF NOT EXISTS api_keys (
    id           TEXT PRIMARY KEY,
    user_name    TEXT NOT NULL,
    policy       TEXT NOT NULL,
    prefix       TEXT NOT NULL,          -- first characters of the key, for display
    key_hash     TEXT NOT NULL UNIQUE,   -- sha256(key), hex
    created_at   TEXT NOT NULL,
    last_used_at TEXT,
    expires_at   TEXT,
    revoked_at   TEXT
);

ALTER TABLE requests ADD COLUMN user_name TEXT;    -- owner (key's user; 'admin' for the gateway token)
ALTER TABLE requests ADD COLUMN api_key_id TEXT;
ALTER TABLE requests ADD COLUMN account_id TEXT;   -- provider account that served the (last) attempt
CREATE INDEX IF NOT EXISTS idx_requests_user    ON requests (user_name, created_at);
CREATE INDEX IF NOT EXISTS idx_requests_account ON requests (account_id, created_at);
