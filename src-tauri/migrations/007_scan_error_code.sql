-- Why a scan failed, as a fixed code the window can rely on (for example
-- 'missing_scope' when the sign-in has no Drive access), beside the
-- human-readable error_message.
ALTER TABLE scan_runs ADD COLUMN error_code TEXT;

INSERT INTO schema_migrations (version) VALUES (7);
