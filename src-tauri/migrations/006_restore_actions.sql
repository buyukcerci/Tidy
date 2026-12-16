-- Undo from the History page: each time the user puts files moved by the
-- review queue back from Drive's trash. One row per run, one per file.
CREATE TABLE IF NOT EXISTS restore_batches (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    -- The trash batch being undone, or NULL when a single file is undone.
    trash_batch_id INTEGER,
    status TEXT NOT NULL CHECK (status IN ('running', 'completed', 'cancelled', 'failed')),
    started_at TEXT NOT NULL,
    finished_at TEXT,
    error_message TEXT
);

CREATE TABLE IF NOT EXISTS restore_actions (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    restore_id INTEGER NOT NULL REFERENCES restore_batches(id) ON DELETE CASCADE,
    trash_action_id INTEGER NOT NULL,
    file_id TEXT NOT NULL,
    name TEXT NOT NULL,
    status TEXT NOT NULL DEFAULT 'pending'
        CHECK (status IN ('pending', 'restored', 'already_back', 'gone', 'not_owned',
                          'failed', 'not_done', 'unknown')),
    message TEXT,
    acted_at TEXT
);

CREATE INDEX IF NOT EXISTS restore_actions_by_restore ON restore_actions (restore_id, id);
CREATE INDEX IF NOT EXISTS restore_actions_by_trash_action ON restore_actions (trash_action_id, id);

INSERT INTO schema_migrations (version) VALUES (6);
