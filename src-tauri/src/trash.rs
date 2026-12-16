//! Moves the files the user picked in the review queue to Drive's trash.
//!
//! Each file is read again from Drive just before the move. A file that is
//! not the user's own, has changed since the scan, or is already in the trash
//! is left alone. The only change made is "move to trash": Google keeps
//! trashed files for 30 days and they can be restored. Nothing is deleted for
//! good and the trash is never emptied. Every move is recorded locally so a
//! History page can list it and undo it later.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::Duration;

use rusqlite::{params, Connection, OptionalExtension};

use crate::drive::{is_valid_file_id, DriveError, RemoteFile, FOLDER_MIME_TYPE};
use crate::scan::{self, with_retries, Interrupted, RefreshAuth, ScanError};

/// The most files one confirmation can move.
pub const MAX_BATCH: usize = 5000;
/// How many problem rows the result shows.
const PROBLEM_LIMIT: i64 = 200;

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Reason {
    Duplicate,
    Large,
    Unused,
}

impl Reason {
    fn as_str(self) -> &'static str {
        match self {
            Self::Duplicate => "duplicate",
            Self::Large => "large",
            Self::Unused => "unused",
        }
    }
}

#[derive(Clone, Debug, PartialEq, serde::Deserialize)]
pub struct TrashItem {
    pub file_id: String,
    pub reason: Reason,
}

/// Where files are moved to the trash. The live one calls the Drive API;
/// tests use a fake.
pub trait TrashTarget: RefreshAuth {
    fn file_state(&mut self, file_id: &str) -> Result<RemoteFile, DriveError>;
    fn trash(&mut self, file_id: &str) -> Result<RemoteFile, DriveError>;
}

#[derive(Clone, Debug, Default, PartialEq, serde::Serialize)]
pub struct TrashProgress {
    pub batch_id: i64,
    pub total: i64,
    pub done: i64,
    pub trashed: i64,
    pub skipped: i64,
    pub failed: i64,
    pub waiting_seconds: Option<u64>,
}

#[derive(Debug, PartialEq)]
pub enum TrashError {
    /// The request was refused before anything was sent to Drive.
    Invalid(String),
    Database(String),
}

impl std::fmt::Display for TrashError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Invalid(message) => formatter.write_str(message),
            Self::Database(message) => write!(formatter, "local database error: {message}"),
        }
    }
}

impl From<rusqlite::Error> for TrashError {
    fn from(error: rusqlite::Error) -> Self {
        Self::Database(error.to_string())
    }
}

impl From<ScanError> for TrashError {
    fn from(error: ScanError) -> Self {
        Self::Database(error.to_string())
    }
}

#[derive(Debug, PartialEq)]
pub enum BatchOutcome {
    Completed,
    Cancelled,
    /// Stopped before the end, for example because the sign-in stopped
    /// working. Files not reached are marked as not done.
    Stopped(String),
}

/// Checks a request against the newest scan and records it, with every file
/// waiting. Nothing is sent to Drive here. Returns the batch id and the number
/// of files.
pub fn prepare(connection: &Connection, items: &[TrashItem]) -> Result<(i64, i64), TrashError> {
    if items.is_empty() {
        return Err(TrashError::Invalid("Pick at least one file.".to_string()));
    }
    if items.len() > MAX_BATCH {
        return Err(TrashError::Invalid(format!(
            "Tidy moves at most {MAX_BATCH} files at a time. Pick fewer files."
        )));
    }
    let scan = scan::latest_completed(connection)?
        .ok_or_else(|| TrashError::Invalid("Scan your Drive first.".to_string()))?;

    let transaction = connection.unchecked_transaction()?;
    transaction.execute(
        "INSERT INTO trash_batches (scan_id, status, started_at)
         VALUES (?1, 'running', strftime('%Y-%m-%dT%H:%M:%SZ', 'now'))",
        [scan.id],
    )?;
    let batch_id = transaction.last_insert_rowid();
    let mut seen = std::collections::HashSet::new();
    {
        let mut lookup = transaction.prepare(
            "SELECT name, mime_type, COALESCE(quota_bytes, size, 0), shared, md5, size,
                    modified_time, owned_by_me
             FROM files WHERE scan_id = ?1 AND id = ?2",
        )?;
        let mut insert = transaction.prepare(
            "INSERT INTO trash_actions
                 (batch_id, file_id, name, mime_type, bytes, reason, shared, scan_md5,
                  scan_size, scan_modified_time)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
        )?;
        for item in items {
            if !is_valid_file_id(&item.file_id) {
                return Err(TrashError::Invalid(
                    "That is not a Drive file id.".to_string(),
                ));
            }
            if !seen.insert(item.file_id.clone()) {
                continue;
            }
            let row = lookup
                .query_row(params![scan.id, item.file_id], |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, i64>(2)?,
                        row.get::<_, bool>(3)?,
                        row.get::<_, Option<String>>(4)?,
                        row.get::<_, Option<i64>>(5)?,
                        row.get::<_, Option<String>>(6)?,
                        row.get::<_, bool>(7)?,
                    ))
                })
                .optional()?;
            let (name, mime_type, bytes, shared, md5, size, modified_time, owned) =
                match row {
                    Some(row) => row,
                    None => return Err(TrashError::Invalid(
                        "Some of these files are no longer in the scan results. Open the review \
                         queue again and pick them again."
                            .to_string(),
                    )),
                };
            if !owned || mime_type == FOLDER_MIME_TYPE {
                return Err(TrashError::Invalid(
                    "Tidy only moves files you own, never folders.".to_string(),
                ));
            }
            insert.execute(params![
                batch_id,
                item.file_id,
                name,
                mime_type,
                bytes,
                item.reason.as_str(),
                shared,
                md5,
                size,
                modified_time
            ])?;
        }
    }
    transaction.commit()?;
    Ok((batch_id, seen.len() as i64))
}

enum Step {
    Trashed,
    /// Left alone on purpose. `gone` means the file is no longer in the
    /// user's Drive, so it is dropped from the scan results too.
    Skipped {
        message: String,
        gone: bool,
    },
    Failed(String),
    Stop(String),
    Cancelled,
}

struct Pending {
    action_id: i64,
    file_id: String,
    md5: Option<String>,
    size: Option<i64>,
    modified_time: Option<String>,
}

/// What a Drive error means for one file: a problem with this file, or a
/// problem that would hit every file, which stops the batch.
fn step_for_error(error: ScanError) -> Step {
    match error {
        ScanError::Drive(DriveError::Fatal { status: 404, .. }) => Step::Skipped {
            message: "It's no longer in your Drive.".to_string(),
            gone: true,
        },
        ScanError::Drive(DriveError::Fatal { message, .. }) => Step::Failed(message),
        ScanError::Drive(DriveError::Malformed(message)) => {
            Step::Failed(format!("Google Drive sent an unexpected reply: {message}"))
        }
        ScanError::Drive(DriveError::MissingScope) => Step::Stop(
            "Tidy doesn't have permission to change your Drive. Reconnect your Google account \
             and tick the Google Drive box on Google's page."
                .to_string(),
        ),
        other => Step::Stop(other.to_string()),
    }
}

/// True when Drive's copy differs from what the scan saw, so the file may no
/// longer be the copy or the old file the user reviewed.
fn changed_since_scan(pending: &Pending, now: &RemoteFile) -> bool {
    let differs = |before: &Option<String>, after: &Option<String>| matches!((before, after), (Some(before), Some(after)) if before != after);
    differs(&pending.md5, &now.md5)
        || matches!((pending.size, now.size), (Some(before), Some(after)) if before != after)
        || differs(&pending.modified_time, &now.modified_time)
        || (pending.md5.is_some() && now.md5.is_none())
}

fn handle_one<T: TrashTarget>(
    target: &mut T,
    pending: &Pending,
    cancel: &AtomicBool,
    on_wait: &dyn Fn(Option<u64>),
    sleep: &dyn Fn(Duration, &AtomicBool),
) -> Step {
    let state = match with_retries(target, cancel, on_wait, sleep, |target| {
        target.file_state(&pending.file_id)
    }) {
        Ok(Interrupted::Done(state)) => state,
        Ok(Interrupted::Cancelled) => return Step::Cancelled,
        Err(error) => return step_for_error(error),
    };
    if !state.owned_by_me {
        return Step::Skipped {
            message: "You don't own it, so Tidy left it alone.".to_string(),
            gone: false,
        };
    }
    if state.trashed {
        return Step::Skipped {
            message: "It was already in the trash.".to_string(),
            gone: true,
        };
    }
    if state.mime_type == FOLDER_MIME_TYPE {
        return Step::Skipped {
            message: "It's a folder, and Tidy never moves folders.".to_string(),
            gone: false,
        };
    }
    if changed_since_scan(pending, &state) {
        return Step::Skipped {
            message: "It changed after the scan. Scan again to review it.".to_string(),
            gone: false,
        };
    }
    match with_retries(target, cancel, on_wait, sleep, |target| {
        target.trash(&pending.file_id)
    }) {
        Ok(Interrupted::Done(after)) if after.trashed => Step::Trashed,
        Ok(Interrupted::Done(_)) => {
            Step::Failed("Google Drive didn't move it to the trash.".to_string())
        }
        Ok(Interrupted::Cancelled) => Step::Cancelled,
        Err(error) => step_for_error(error),
    }
}

fn set_action(
    connection: &Connection,
    action_id: i64,
    status: &str,
    message: Option<&str>,
) -> Result<(), TrashError> {
    connection.execute(
        "UPDATE trash_actions SET status = ?2, message = ?3,
             acted_at = strftime('%Y-%m-%dT%H:%M:%SZ', 'now')
         WHERE id = ?1",
        params![action_id, status, message],
    )?;
    Ok(())
}

/// Drops a file that left the user's Drive from the scan results, so the
/// queue and the scan page stop listing it without a new scan.
fn drop_from_results(
    connection: &Connection,
    scan_id: i64,
    file_id: &str,
) -> Result<(), TrashError> {
    connection.execute(
        "DELETE FROM file_parents WHERE scan_id = ?1 AND file_id = ?2",
        params![scan_id, file_id],
    )?;
    connection.execute(
        "DELETE FROM files WHERE scan_id = ?1 AND id = ?2",
        params![scan_id, file_id],
    )?;
    Ok(())
}

fn end_batch(
    connection: &Connection,
    batch_id: i64,
    status: &str,
    message: Option<&str>,
    left_reason: &str,
) -> Result<(), TrashError> {
    let transaction = connection.unchecked_transaction()?;
    transaction.execute(
        "UPDATE trash_actions SET status = 'not_done', message = ?2
         WHERE batch_id = ?1 AND status = 'pending'",
        params![batch_id, left_reason],
    )?;
    transaction.execute(
        "UPDATE trash_batches SET status = ?2, error_message = ?3,
             finished_at = strftime('%Y-%m-%dT%H:%M:%SZ', 'now')
         WHERE id = ?1",
        params![batch_id, status, message],
    )?;
    transaction.commit()?;
    Ok(())
}

/// Works through a prepared batch, one file at a time.
pub fn run_batch<T: TrashTarget>(
    connection: &Connection,
    batch_id: i64,
    target: &mut T,
    cancel: &AtomicBool,
    progress: &Mutex<Option<TrashProgress>>,
    sleep: &dyn Fn(Duration, &AtomicBool),
) -> Result<BatchOutcome, TrashError> {
    let scan_id: i64 = connection.query_row(
        "SELECT scan_id FROM trash_batches WHERE id = ?1",
        [batch_id],
        |row| row.get(0),
    )?;
    let pending: Vec<Pending> = connection
        .prepare(
            "SELECT id, file_id, scan_md5, scan_size, scan_modified_time FROM trash_actions
             WHERE batch_id = ?1 AND status = 'pending' ORDER BY id",
        )?
        .query_map([batch_id], |row| {
            Ok(Pending {
                action_id: row.get(0)?,
                file_id: row.get(1)?,
                md5: row.get(2)?,
                size: row.get(3)?,
                modified_time: row.get(4)?,
            })
        })?
        .collect::<Result<_, _>>()?;

    let update = |change: &dyn Fn(&mut TrashProgress)| {
        if let Ok(mut guard) = progress.lock() {
            if let Some(live) = guard.as_mut() {
                change(live);
            }
        }
    };
    if let Ok(mut guard) = progress.lock() {
        *guard = Some(TrashProgress {
            batch_id,
            total: pending.len() as i64,
            ..TrashProgress::default()
        });
    }
    let on_wait = |seconds: Option<u64>| update(&|live| live.waiting_seconds = seconds);

    for item in &pending {
        if cancel.load(Ordering::SeqCst) {
            end_batch(
                connection,
                batch_id,
                "cancelled",
                None,
                "Stopped before this file.",
            )?;
            return Ok(BatchOutcome::Cancelled);
        }
        match handle_one(target, item, cancel, &on_wait, sleep) {
            Step::Trashed => {
                let transaction = connection.unchecked_transaction()?;
                set_action(&transaction, item.action_id, "trashed", None)?;
                drop_from_results(&transaction, scan_id, &item.file_id)?;
                transaction.commit()?;
                update(&|live| live.trashed += 1);
            }
            Step::Skipped { message, gone } => {
                let transaction = connection.unchecked_transaction()?;
                set_action(&transaction, item.action_id, "skipped", Some(&message))?;
                if gone {
                    drop_from_results(&transaction, scan_id, &item.file_id)?;
                }
                transaction.commit()?;
                update(&|live| live.skipped += 1);
            }
            Step::Failed(message) => {
                set_action(connection, item.action_id, "failed", Some(&message))?;
                update(&|live| live.failed += 1);
            }
            Step::Cancelled => {
                end_batch(
                    connection,
                    batch_id,
                    "cancelled",
                    None,
                    "Stopped before this file.",
                )?;
                return Ok(BatchOutcome::Cancelled);
            }
            Step::Stop(message) => {
                end_batch(
                    connection,
                    batch_id,
                    "failed",
                    Some(&message),
                    "Not moved, because Tidy stopped before this file.",
                )?;
                return Ok(BatchOutcome::Stopped(message));
            }
        }
        update(&|live| live.done += 1);
    }
    end_batch(connection, batch_id, "completed", None, "")?;
    Ok(BatchOutcome::Completed)
}

/// Ends a batch that hit a local error part way. Files not finished may or
/// may not have reached the trash.
pub fn abort_batch(
    connection: &Connection,
    batch_id: i64,
    message: &str,
) -> Result<(), TrashError> {
    connection.execute(
        "UPDATE trash_actions SET status = 'unknown',
             message = 'Tidy hit an error while moving files. Check Drive''s trash for this file.'
         WHERE batch_id = ?1 AND status = 'pending'",
        [batch_id],
    )?;
    connection.execute(
        "UPDATE trash_batches SET status = 'failed', error_message = ?2,
             finished_at = strftime('%Y-%m-%dT%H:%M:%SZ', 'now')
         WHERE id = ?1 AND status = 'running'",
        params![batch_id, message],
    )?;
    Ok(())
}

/// A batch that was running when Tidy quit is marked failed. The files it
/// had not finished may or may not have reached the trash.
pub fn recover_interrupted(connection: &Connection) -> Result<(), TrashError> {
    let transaction = connection.unchecked_transaction()?;
    transaction.execute(
        "UPDATE trash_actions SET status = 'unknown',
             message = 'Tidy was closed while moving files. Check Drive''s trash for this file.'
         WHERE status = 'pending'
           AND batch_id IN (SELECT id FROM trash_batches WHERE status = 'running')",
        [],
    )?;
    transaction.execute(
        "UPDATE trash_batches SET status = 'failed',
             error_message = 'Tidy was closed before it finished.',
             finished_at = strftime('%Y-%m-%dT%H:%M:%SZ', 'now')
         WHERE status = 'running'",
        [],
    )?;
    transaction.commit()?;
    Ok(())
}

/// Removes the record of every move, for example when local data is erased
/// or another Google account signs in.
pub fn clear_all(connection: &Connection) -> Result<(), TrashError> {
    connection.execute_batch("DELETE FROM trash_actions; DELETE FROM trash_batches;")?;
    Ok(())
}

#[derive(Clone, Debug, PartialEq, serde::Serialize)]
pub struct ActionInfo {
    pub file_id: String,
    pub name: String,
    pub status: String,
    pub message: Option<String>,
}

#[derive(Clone, Debug, PartialEq, serde::Serialize)]
pub struct BatchReport {
    pub id: i64,
    pub status: String,
    pub started_at: String,
    pub finished_at: Option<String>,
    pub error_message: Option<String>,
    pub total: i64,
    pub trashed: i64,
    pub trashed_bytes: i64,
    pub skipped: i64,
    pub failed: i64,
    pub not_done: i64,
    /// Files that were not moved, with the reason.
    pub problems: Vec<ActionInfo>,
}

/// The newest batch with its counts, to show the result of the last move.
pub fn latest_batch(connection: &Connection) -> Result<Option<BatchReport>, TrashError> {
    let head = connection
        .query_row(
            "SELECT id, status, started_at, finished_at, error_message
             FROM trash_batches ORDER BY id DESC LIMIT 1",
            [],
            |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, Option<String>>(3)?,
                    row.get::<_, Option<String>>(4)?,
                ))
            },
        )
        .optional()?;
    let (id, status, started_at, finished_at, error_message) = match head {
        Some(head) => head,
        None => return Ok(None),
    };
    let (total, trashed, trashed_bytes, skipped, failed, not_done): (i64, i64, i64, i64, i64, i64) =
        connection.query_row(
            "SELECT COUNT(*),
                    COALESCE(SUM(status = 'trashed'), 0),
                    COALESCE(SUM(CASE WHEN status = 'trashed' THEN bytes ELSE 0 END), 0),
                    COALESCE(SUM(status = 'skipped'), 0),
                    COALESCE(SUM(status = 'failed'), 0),
                    COALESCE(SUM(status IN ('not_done', 'unknown', 'pending')), 0)
             FROM trash_actions WHERE batch_id = ?1",
            [id],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                    row.get(5)?,
                ))
            },
        )?;
    let problems = connection
        .prepare(&format!(
            "SELECT file_id, name, status, message FROM trash_actions
             WHERE batch_id = ?1 AND status <> 'trashed'
             ORDER BY CASE status WHEN 'failed' THEN 0 WHEN 'unknown' THEN 1
                      WHEN 'skipped' THEN 2 ELSE 3 END, id
             LIMIT {PROBLEM_LIMIT}"
        ))?
        .query_map([id], |row| {
            Ok(ActionInfo {
                file_id: row.get(0)?,
                name: row.get(1)?,
                status: row.get(2)?,
                message: row.get(3)?,
            })
        })?
        .collect::<Result<_, _>>()?;
    Ok(Some(BatchReport {
        id,
        status,
        started_at,
        finished_at,
        error_message,
        total,
        trashed,
        trashed_bytes,
        skipped,
        failed,
        not_done,
        problems,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn database() -> Connection {
        let connection = Connection::open_in_memory().unwrap();
        connection
            .pragma_update(None, "foreign_keys", true)
            .unwrap();
        for migration in [
            include_str!("../migrations/001_initial.sql"),
            include_str!("../migrations/004_drive_scan.sql"),
            include_str!("../migrations/005_trash_actions.sql"),
            include_str!("../migrations/007_scan_error_code.sql"),
        ] {
            connection.execute_batch(migration).unwrap();
        }
        connection
            .execute(
                "INSERT INTO scan_runs (id, status, started_at) VALUES (1, 'completed', 'x')",
                [],
            )
            .unwrap();
        connection
    }

    const MODIFIED: &str = "2023-01-01T00:00:00.000Z";

    fn add_file(connection: &Connection, id: &str, owned: bool, mime: &str) {
        connection
            .execute(
                "INSERT INTO files (scan_id, id, name, mime_type, size, quota_bytes, md5,
                                    modified_time, owned_by_me)
                 VALUES (1, ?1, ?1 || '.bin', ?2, 100, 100, 'sum-' || ?1, ?3, ?4)",
                params![id, mime, MODIFIED, owned],
            )
            .unwrap();
    }

    fn remote(id: &str) -> RemoteFile {
        RemoteFile {
            id: id.to_string(),
            mime_type: "application/octet-stream".to_string(),
            owned_by_me: true,
            trashed: false,
            md5: Some(format!("sum-{id}")),
            size: Some(100),
            modified_time: Some(MODIFIED.to_string()),
        }
    }

    /// Drive as a map of files. Records every trash call.
    #[derive(Default)]
    struct FakeDrive {
        files: HashMap<String, RemoteFile>,
        trash_errors: HashMap<String, Vec<DriveError>>,
        trashed: Vec<String>,
        cancel_after: Option<(usize, &'static AtomicBool)>,
    }

    impl FakeDrive {
        fn with(ids: &[&str]) -> Self {
            Self {
                files: ids.iter().map(|id| (id.to_string(), remote(id))).collect(),
                ..Self::default()
            }
        }
    }

    impl RefreshAuth for FakeDrive {
        fn refresh_auth(&mut self) -> Result<(), String> {
            Ok(())
        }
    }

    impl TrashTarget for FakeDrive {
        fn file_state(&mut self, file_id: &str) -> Result<RemoteFile, DriveError> {
            self.files.get(file_id).cloned().ok_or(DriveError::Fatal {
                status: 404,
                message: "File not found".to_string(),
            })
        }
        fn trash(&mut self, file_id: &str) -> Result<RemoteFile, DriveError> {
            if let Some(errors) = self.trash_errors.get_mut(file_id) {
                if !errors.is_empty() {
                    return Err(errors.remove(0));
                }
            }
            self.trashed.push(file_id.to_string());
            if let Some((after, flag)) = self.cancel_after {
                if self.trashed.len() >= after {
                    flag.store(true, Ordering::SeqCst);
                }
            }
            let file = self.files.get_mut(file_id).expect("file exists");
            file.trashed = true;
            Ok(file.clone())
        }
    }

    fn items(ids: &[&str]) -> Vec<TrashItem> {
        ids.iter()
            .map(|id| TrashItem {
                file_id: id.to_string(),
                reason: Reason::Duplicate,
            })
            .collect()
    }

    fn no_sleep(_: Duration, _: &AtomicBool) {}

    fn run(connection: &Connection, drive: &mut FakeDrive, ids: &[&str]) -> BatchOutcome {
        let (batch, _) = prepare(connection, &items(ids)).unwrap();
        let progress = Mutex::new(None);
        let cancel = AtomicBool::new(false);
        run_batch(connection, batch, drive, &cancel, &progress, &no_sleep).unwrap()
    }

    fn status_of(connection: &Connection, id: &str) -> (String, Option<String>) {
        connection
            .query_row(
                "SELECT status, message FROM trash_actions WHERE file_id = ?1 ORDER BY id DESC",
                [id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap()
    }

    fn in_results(connection: &Connection, id: &str) -> bool {
        connection
            .query_row("SELECT COUNT(*) FROM files WHERE id = ?1", [id], |row| {
                row.get::<_, i64>(0)
            })
            .unwrap()
            > 0
    }

    #[test]
    fn moves_picked_files_and_records_each() {
        let connection = database();
        add_file(&connection, "a", true, "image/jpeg");
        add_file(&connection, "b", true, "image/jpeg");
        add_file(&connection, "keep", true, "image/jpeg");
        let mut drive = FakeDrive::with(&["a", "b", "keep"]);
        assert_eq!(
            run(&connection, &mut drive, &["a", "b", "a"]),
            BatchOutcome::Completed
        );
        assert_eq!(drive.trashed, vec!["a", "b"]);
        assert_eq!(status_of(&connection, "a").0, "trashed");
        assert!(!in_results(&connection, "a"));
        assert!(in_results(&connection, "keep"));
        let report = latest_batch(&connection).unwrap().unwrap();
        assert_eq!(report.status, "completed");
        assert_eq!(
            (report.total, report.trashed, report.trashed_bytes),
            (2, 2, 200)
        );
        assert!(report.problems.is_empty());
    }

    #[test]
    fn refuses_requests_outside_the_scan() {
        let connection = database();
        add_file(&connection, "mine", true, "image/jpeg");
        add_file(&connection, "theirs", false, "image/jpeg");
        add_file(&connection, "folder", true, FOLDER_MIME_TYPE);
        for bad in [
            vec![],
            items(&["missing"]),
            items(&["theirs"]),
            items(&["folder"]),
            items(&["../x"]),
        ] {
            assert!(matches!(
                prepare(&connection, &bad),
                Err(TrashError::Invalid(_))
            ));
        }
        // A refused request leaves nothing behind.
        let batches: i64 = connection
            .query_row("SELECT COUNT(*) FROM trash_batches", [], |row| row.get(0))
            .unwrap();
        assert_eq!(batches, 0);
        let too_many: Vec<TrashItem> = (0..=MAX_BATCH)
            .map(|index| TrashItem {
                file_id: format!("f{index}"),
                reason: Reason::Large,
            })
            .collect();
        assert!(matches!(
            prepare(&connection, &too_many),
            Err(TrashError::Invalid(_))
        ));
    }

    #[test]
    fn needs_a_scan_first() {
        let connection = database();
        connection.execute("DELETE FROM scan_runs", []).unwrap();
        assert_eq!(
            prepare(&connection, &items(&["a"])),
            Err(TrashError::Invalid("Scan your Drive first.".to_string()))
        );
    }

    #[test]
    fn leaves_changed_unowned_and_gone_files_alone() {
        let connection = database();
        for id in ["changed", "edited", "shared_away", "gone", "already", "ok"] {
            add_file(&connection, id, true, "image/jpeg");
        }
        let mut drive = FakeDrive::with(&["changed", "edited", "shared_away", "already", "ok"]);
        drive.files.get_mut("changed").unwrap().md5 = Some("new".to_string());
        drive.files.get_mut("edited").unwrap().modified_time =
            Some("2026-01-01T00:00:00.000Z".to_string());
        drive.files.get_mut("shared_away").unwrap().owned_by_me = false;
        drive.files.get_mut("already").unwrap().trashed = true;
        run(
            &connection,
            &mut drive,
            &["changed", "edited", "shared_away", "gone", "already", "ok"],
        );
        assert_eq!(drive.trashed, vec!["ok"]);
        for id in ["changed", "edited", "shared_away", "gone", "already"] {
            assert_eq!(status_of(&connection, id).0, "skipped", "{id}");
        }
        assert!(status_of(&connection, "changed")
            .1
            .unwrap()
            .contains("changed after the scan"));
        // Files that left Drive drop out of the results; the others stay.
        assert!(!in_results(&connection, "gone"));
        assert!(!in_results(&connection, "already"));
        assert!(in_results(&connection, "changed"));
        assert!(in_results(&connection, "shared_away"));
    }

    #[test]
    fn one_files_error_does_not_stop_the_rest() {
        let connection = database();
        add_file(&connection, "locked", true, "image/jpeg");
        add_file(&connection, "ok", true, "image/jpeg");
        let mut drive = FakeDrive::with(&["locked", "ok"]);
        drive.trash_errors.insert(
            "locked".to_string(),
            vec![DriveError::Fatal {
                status: 403,
                message: "The user does not have sufficient permissions for this file.".to_string(),
            }],
        );
        assert_eq!(
            run(&connection, &mut drive, &["locked", "ok"]),
            BatchOutcome::Completed
        );
        assert_eq!(status_of(&connection, "locked").0, "failed");
        assert_eq!(status_of(&connection, "ok").0, "trashed");
        assert!(in_results(&connection, "locked"));
        let report = latest_batch(&connection).unwrap().unwrap();
        assert_eq!((report.trashed, report.failed), (1, 1));
        assert_eq!(report.problems[0].file_id, "locked");
    }

    #[test]
    fn rate_limits_are_retried() {
        let connection = database();
        add_file(&connection, "a", true, "image/jpeg");
        let mut drive = FakeDrive::with(&["a"]);
        drive.trash_errors.insert(
            "a".to_string(),
            vec![DriveError::Retryable {
                status: 429,
                message: "slow down".to_string(),
                retry_after: None,
            }],
        );
        assert_eq!(
            run(&connection, &mut drive, &["a"]),
            BatchOutcome::Completed
        );
        assert_eq!(status_of(&connection, "a").0, "trashed");
    }

    #[test]
    fn a_lost_permission_stops_and_marks_the_rest_not_done() {
        let connection = database();
        for id in ["a", "b", "c"] {
            add_file(&connection, id, true, "image/jpeg");
        }
        let mut drive = FakeDrive::with(&["a", "b", "c"]);
        drive
            .trash_errors
            .insert("b".to_string(), vec![DriveError::MissingScope]);
        match run(&connection, &mut drive, &["a", "b", "c"]) {
            BatchOutcome::Stopped(message) => assert!(message.contains("Reconnect")),
            other => panic!("expected a stop, got {other:?}"),
        }
        assert_eq!(status_of(&connection, "a").0, "trashed");
        assert_eq!(status_of(&connection, "b").0, "not_done");
        assert_eq!(status_of(&connection, "c").0, "not_done");
        let report = latest_batch(&connection).unwrap().unwrap();
        assert_eq!(report.status, "failed");
        assert_eq!(report.not_done, 2);
    }

    #[test]
    fn cancel_stops_between_files() {
        static CANCEL: AtomicBool = AtomicBool::new(false);
        let connection = database();
        for id in ["a", "b", "c"] {
            add_file(&connection, id, true, "image/jpeg");
        }
        let mut drive = FakeDrive::with(&["a", "b", "c"]);
        drive.cancel_after = Some((1, &CANCEL));
        let (batch, _) = prepare(&connection, &items(&["a", "b", "c"])).unwrap();
        let progress = Mutex::new(None);
        let outcome = run_batch(
            &connection,
            batch,
            &mut drive,
            &CANCEL,
            &progress,
            &no_sleep,
        )
        .unwrap();
        assert_eq!(outcome, BatchOutcome::Cancelled);
        assert_eq!(drive.trashed, vec!["a"]);
        assert_eq!(status_of(&connection, "b").0, "not_done");
        let live = progress.lock().unwrap().clone().unwrap();
        assert_eq!((live.total, live.done, live.trashed), (3, 1, 1));
    }

    #[test]
    fn an_interrupted_batch_is_marked_on_restart() {
        let connection = database();
        add_file(&connection, "a", true, "image/jpeg");
        prepare(&connection, &items(&["a"])).unwrap();
        recover_interrupted(&connection).unwrap();
        assert_eq!(status_of(&connection, "a").0, "unknown");
        assert_eq!(latest_batch(&connection).unwrap().unwrap().status, "failed");
        clear_all(&connection).unwrap();
        assert!(latest_batch(&connection).unwrap().is_none());
    }
}
