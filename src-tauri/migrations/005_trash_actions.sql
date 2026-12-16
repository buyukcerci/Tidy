-- Files the user moved to Drive's trash from the review queue. Each move is
-- recorded so a later History page can show it and put the file back while
-- Google still keeps it (30 days).
CREATE TABLE IF NOT EXISTS trash_batches (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    scan_id INTEGER NOT NULL,
    status TEXT NOT NULL CHECK (status IN ('running', 'completed', 'cancelled', 'failed')),
    started_at TEXT NOT NULL,
    finished_at TEXT,
    error_message TEXT
);

CREATE TABLE IF NOT EXISTS trash_actions (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    batch_id INTEGER NOT NULL REFERENCES trash_batches(id) ON DELETE CASCADE,
    file_id TEXT NOT NULL,
    name TEXT NOT NULL,
    mime_type TEXT NOT NULL,
    bytes INTEGER NOT NULL DEFAULT 0,
    reason TEXT NOT NULL CHECK (reason IN ('duplicate', 'large', 'unused')),
    shared INTEGER NOT NULL DEFAULT 0,
    -- What the scan saw, checked again against Drive just before the move.
    scan_md5 TEXT,
    scan_size INTEGER,
    scan_modified_time TEXT,
    status TEXT NOT NULL DEFAULT 'pending'
        CHECK (status IN ('pending', 'trashed', 'skipped', 'failed', 'not_done', 'unknown')),
    message TEXT,
    acted_at TEXT,
    restored_at TEXT
);

CREATE INDEX IF NOT EXISTS trash_actions_by_batch ON trash_actions (batch_id, id);
CREATE INDEX IF NOT EXISTS trash_actions_by_file ON trash_actions (file_id);

INSERT INTO schema_migrations (version) VALUES (5);
