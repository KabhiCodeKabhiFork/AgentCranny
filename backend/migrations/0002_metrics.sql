-- Per-request run metrics (timing overhead, load, degradation, tool efficiency, adherence) as JSON.
ALTER TABLE requests ADD COLUMN metrics TEXT;
