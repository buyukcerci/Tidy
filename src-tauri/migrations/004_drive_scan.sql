-- Results of read-only Drive scans. Only file details (metadata) are kept;
-- file contents are never downloaded.
CREATE TABLE IF NOT EXISTS scan_runs (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    status TEXT NOT NULL CHECK (status IN ('running', 'completed', 'cancelled', 'failed')),
    started_at TEXT NOT NULL,
    finished_at TEXT,
    files_seen INTEGER NOT NULL DEFAULT 0,
    storage_limit INTEGER,
    storage_usage INTEGER,
    storage_usage_in_drive INTEGER,
    storage_usage_in_trash INTEGER,
    error_message TEXT
);

-- One row per file per scan. A new scan writes beside the previous one and
-- the previous rows are removed only once the new scan completes, so a
-- cancelled or failed scan never loses the last good results.
CREATE TABLE IF NOT EXISTS files (
    scan_id INTEGER NOT NULL REFERENCES scan_runs(id) ON DELETE CASCADE,
    id TEXT NOT NULL,
    name TEXT NOT NULL,
    mime_type TEXT NOT NULL,
    size INTEGER,
    quota_bytes INTEGER,
    md5 TEXT,
    created_time TEXT,
    modified_time TEXT,
    viewed_by_me_time TEXT,
    owned_by_me INTEGER NOT NULL DEFAULT 1,
    shared INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (scan_id, id)
);

CREATE INDEX IF NOT EXISTS files_by_md5 ON files (scan_id, md5);
CREATE INDEX IF NOT EXISTS files_by_quota ON files (scan_id, quota_bytes);

CREATE TABLE IF NOT EXISTS file_parents (
    scan_id INTEGER NOT NULL,
    file_id TEXT NOT NULL,
    parent_id TEXT NOT NULL,
    PRIMARY KEY (scan_id, file_id, parent_id),
    FOREIGN KEY (scan_id, file_id) REFERENCES files(scan_id, id) ON DELETE CASCADE
);

INSERT INTO schema_migrations (version) VALUES (4);
