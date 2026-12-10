-- Execution profiles, structured output, token accounting and the opt-in response cache.
ALTER TABLE requests ADD COLUMN profile TEXT NOT NULL DEFAULT 'full';
ALTER TABLE requests ADD COLUMN structured_output TEXT;   -- JSON
ALTER TABLE requests ADD COLUMN tokens INTEGER;           -- total tokens processed (input+cache+output)
ALTER TABLE requests ADD COLUMN cache_key TEXT;           -- sha256 of a cacheable text request
ALTER TABLE requests ADD COLUMN cached_from TEXT;         -- source request id when served from cache
CREATE INDEX IF NOT EXISTS idx_requests_cache_key ON requests (cache_key);
