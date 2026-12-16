//! The History page: every move the review queue made, and undo.
//!
//! Undo takes files back out of Drive's trash by setting `trashed` to false,
//! one file at a time, after the user confirms. It only touches files Tidy
//! moved itself, and each file is read again from Drive first. A file that is
//! gone from the trash, already back, or no longer the user's own is left
//! alone and reported. Nothing is ever deleted for good and the trash is
//! never emptied. Every undo is recorded like the moves are.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::Duration;

use rusqlite::{params, Connection, OptionalExtension};

use crate::drive::{DriveError, RemoteFile};
use crate::scan::{with_retries, Interrupted, RefreshAuth, ScanError};
use crate::trash::TrashError;

/// How many past batches the History page lists.
const BATCH_LIMIT: i64 = 200;
/// How many problem rows an undo result shows.
const PROBLEM_LIMIT: i64 = 200;

/// A trash move that can still be undone: the file reached the trash (or may
/// have), and no earlier undo settled it for good.
const UNDOABLE: &str = "a.status IN ('trashed', 'unknown')
    AND NOT EXISTS (SELECT 1 FROM restore_actions r
                    WHERE r.trash_action_id = a.id
                      AND r.status IN ('restored', 'already_back', 'gone', 'not_owned'))";

/// What to undo: every file of one trash batch, or one file.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RestoreScope {
    Batch(i64),
    Action(i64),
}

/// Where files are taken out of the trash. The live one calls the Drive API;
/// tests use a fake.
pub trait RestoreTarget: RefreshAuth {
    fn file_state(&mut self, file_id: &str) -> Result<RemoteFile, DriveError>;
    fn restore(&mut self, file_id: &str) -> Result<RemoteFile, DriveError>;
}

#[derive(Clone, Debug, Default, PartialEq, serde::Serialize)]
pub struct RestoreProgress {
    pub restore_id: i64,
    pub total: i64,
    pub done: i64,
    pub restored: i64,
    pub skipped: i64,
    pub failed: i64,
    pub waiting_seconds: Option<u64>,
}

#[derive(Debug, PartialEq)]
pub enum RestoreOutcome {
    Completed,
    Cancelled,
    Stopped(String),
}

/// Records an undo with every file waiting. Nothing is sent to Drive here.
/// Returns the undo id and the number of files.
pub fn prepare(connection: &Connection, scope: RestoreScope) -> Result<(i64, i64), TrashError> {
    let (filter, id, batch_id) = match scope {
        RestoreScope::Batch(id) => ("a.batch_id = ?1", id, Some(id)),
        RestoreScope::Action(id) => ("a.id = ?1", id, None),
    };
    let rows: Vec<(i64, String, String)> = connection
        .prepare(&format!(
            "SELECT a.id, a.file_id, a.name FROM trash_actions a
             WHERE {filter} AND {UNDOABLE} ORDER BY a.id"
        ))?
        .query_map([id], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?
        .collect::<Result<_, _>>()?;
    if rows.is_empty() {
        return Err(TrashError::Invalid(
            "Nothing here is left to put back. Open History again to see where each file is."
                .to_string(),
        ));
    }
    let transaction = connection.unchecked_transaction()?;
    transaction.execute(
        "INSERT INTO restore_batches (trash_batch_id, status, started_at)
         VALUES (?1, 'running', strftime('%Y-%m-%dT%H:%M:%SZ', 'now'))",
        [batch_id],
    )?;
    let restore_id = transaction.last_insert_rowid();
    {
        let mut insert = transaction.prepare(
            "INSERT INTO restore_actions (restore_id, trash_action_id, file_id, name)
             VALUES (?1, ?2, ?3, ?4)",
        )?;
        for (action_id, file_id, name) in &rows {
            insert.execute(params![restore_id, action_id, file_id, name])?;
        }
    }
    transaction.commit()?;
    Ok((restore_id, rows.len() as i64))
}

enum Step {
    /// Taken out of the trash. The note says if it changed while there.
    Restored(Option<String>),
    /// Left alone and settled: undo won't be offered again for it.
    Settled {
        status: &'static str,
        message: String,
    },
    Failed(String),
    Stop(String),
    Cancelled,
}

struct Pending {
    restore_action_id: i64,
    trash_action_id: i64,
    file_id: String,
    md5: Option<String>,
    size: Option<i64>,
}

fn step_for_error(error: ScanError) -> Step {
    match error {
        ScanError::Drive(DriveError::Fatal { status: 404, .. }) => Step::Settled {
            status: "gone",
            message: "It's no longer in Drive's trash. Google empties the trash after 30 days, \
                      or it was deleted from there."
                .to_string(),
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

fn changed_while_trashed(pending: &Pending, now: &RemoteFile) -> bool {
    matches!((&pending.md5, &now.md5), (Some(before), Some(after)) if before != after)
        || matches!((pending.size, now.size), (Some(before), Some(after)) if before != after)
}

fn handle_one<T: RestoreTarget>(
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
        return Step::Settled {
            status: "not_owned",
            message: "You don't own it anymore, so Tidy left it alone.".to_string(),
        };
    }
    if !state.trashed {
        return Step::Settled {
            status: "already_back",
            message: "It was already back in your Drive.".to_string(),
        };
    }
    let note = changed_while_trashed(pending, &state).then(|| {
        "It changed after Tidy moved it to the trash. Tidy put it back anyway.".to_string()
    });
    match with_retries(target, cancel, on_wait, sleep, |target| {
        target.restore(&pending.file_id)
    }) {
        Ok(Interrupted::Done(after)) if !after.trashed => Step::Restored(note),
        Ok(Interrupted::Done(_)) => Step::Failed(
            "Google Drive kept it in the trash. Its folder may be in the trash too: put the \
             folder back in Drive first."
                .to_string(),
        ),
        Ok(Interrupted::Cancelled) => Step::Cancelled,
        Err(error) => step_for_error(error),
    }
}

fn set_action(
    connection: &Connection,
    pending: &Pending,
    status: &str,
    message: Option<&str>,
) -> Result<(), TrashError> {
    connection.execute(
        "UPDATE restore_actions SET status = ?2, message = ?3,
             acted_at = strftime('%Y-%m-%dT%H:%M:%SZ', 'now')
         WHERE id = ?1",
        params![pending.restore_action_id, status, message],
    )?;
    if matches!(status, "restored" | "already_back") {
        connection.execute(
            "UPDATE trash_actions SET restored_at = strftime('%Y-%m-%dT%H:%M:%SZ', 'now')
             WHERE id = ?1",
            [pending.trash_action_id],
        )?;
    }
    Ok(())
}

fn end_restore(
    connection: &Connection,
    restore_id: i64,
    status: &str,
    message: Option<&str>,
    left_reason: &str,
) -> Result<(), TrashError> {
    let transaction = connection.unchecked_transaction()?;
    transaction.execute(
        "UPDATE restore_actions SET status = 'not_done', message = ?2
         WHERE restore_id = ?1 AND status = 'pending'",
        params![restore_id, left_reason],
    )?;
    transaction.execute(
        "UPDATE restore_batches SET status = ?2, error_message = ?3,
             finished_at = strftime('%Y-%m-%dT%H:%M:%SZ', 'now')
         WHERE id = ?1",
        params![restore_id, status, message],
    )?;
    transaction.commit()?;
    Ok(())
}

/// Works through a prepared undo, one file at a time.
pub fn run_restore<T: RestoreTarget>(
    connection: &Connection,
    restore_id: i64,
    target: &mut T,
    cancel: &AtomicBool,
    progress: &Mutex<Option<RestoreProgress>>,
    sleep: &dyn Fn(Duration, &AtomicBool),
) -> Result<RestoreOutcome, TrashError> {
    let pending: Vec<Pending> = connection
        .prepare(
            "SELECT r.id, r.trash_action_id, r.file_id, a.scan_md5, a.scan_size
             FROM restore_actions r JOIN trash_actions a ON a.id = r.trash_action_id
             WHERE r.restore_id = ?1 AND r.status = 'pending' ORDER BY r.id",
        )?
        .query_map([restore_id], |row| {
            Ok(Pending {
                restore_action_id: row.get(0)?,
                trash_action_id: row.get(1)?,
                file_id: row.get(2)?,
                md5: row.get(3)?,
                size: row.get(4)?,
            })
        })?
        .collect::<Result<_, _>>()?;

    let update = |change: &dyn Fn(&mut RestoreProgress)| {
        if let Ok(mut guard) = progress.lock() {
            if let Some(live) = guard.as_mut() {
                change(live);
            }
        }
    };
    if let Ok(mut guard) = progress.lock() {
        *guard = Some(RestoreProgress {
            restore_id,
            total: pending.len() as i64,
            ..RestoreProgress::default()
        });
    }
    let on_wait = |seconds: Option<u64>| update(&|live| live.waiting_seconds = seconds);

    for item in &pending {
        if cancel.load(Ordering::SeqCst) {
            end_restore(
                connection,
                restore_id,
                "cancelled",
                None,
                "Stopped before this file.",
            )?;
            return Ok(RestoreOutcome::Cancelled);
        }
        match handle_one(target, item, cancel, &on_wait, sleep) {
            Step::Restored(note) => {
                let transaction = connection.unchecked_transaction()?;
                set_action(&transaction, item, "restored", note.as_deref())?;
                transaction.commit()?;
                update(&|live| live.restored += 1);
            }
            Step::Settled { status, message } => {
                let transaction = connection.unchecked_transaction()?;
                set_action(&transaction, item, status, Some(&message))?;
                transaction.commit()?;
                update(&|live| live.skipped += 1);
            }
            Step::Failed(message) => {
                set_action(connection, item, "failed", Some(&message))?;
                update(&|live| live.failed += 1);
            }
            Step::Cancelled => {
                end_restore(
                    connection,
                    restore_id,
                    "cancelled",
                    None,
                    "Stopped before this file.",
                )?;
                return Ok(RestoreOutcome::Cancelled);
            }
            Step::Stop(message) => {
                end_restore(
                    connection,
                    restore_id,
                    "failed",
                    Some(&message),
                    "Still in the trash, because Tidy stopped before this file.",
                )?;
                return Ok(RestoreOutcome::Stopped(message));
            }
        }
        update(&|live| live.done += 1);
    }
    end_restore(connection, restore_id, "completed", None, "")?;
    Ok(RestoreOutcome::Completed)
}

/// Ends an undo that hit a local error part way.
pub fn abort_restore(
    connection: &Connection,
    restore_id: i64,
    message: &str,
) -> Result<(), TrashError> {
    connection.execute(
        "UPDATE restore_actions SET status = 'unknown',
             message = 'Tidy hit an error while putting files back. Check Drive''s trash for this file.'
         WHERE restore_id = ?1 AND status = 'pending'",
        [restore_id],
    )?;
    connection.execute(
        "UPDATE restore_batches SET status = 'failed', error_message = ?2,
             finished_at = strftime('%Y-%m-%dT%H:%M:%SZ', 'now')
         WHERE id = ?1 AND status = 'running'",
        params![restore_id, message],
    )?;
    Ok(())
}

/// An undo that was running when Tidy quit is marked failed. Its files can
/// be tried again: undo reads each file again first.
pub fn recover_interrupted(connection: &Connection) -> Result<(), TrashError> {
    let transaction = connection.unchecked_transaction()?;
    transaction.execute(
        "UPDATE restore_actions SET status = 'unknown',
             message = 'Tidy was closed while putting files back. Try again to check this file.'
         WHERE status = 'pending'
           AND restore_id IN (SELECT id FROM restore_batches WHERE status = 'running')",
        [],
    )?;
    transaction.execute(
        "UPDATE restore_batches SET status = 'failed',
             error_message = 'Tidy was closed before it finished.',
             finished_at = strftime('%Y-%m-%dT%H:%M:%SZ', 'now')
         WHERE status = 'running'",
        [],
    )?;
    transaction.commit()?;
    Ok(())
}

/// Removes the record of every undo, alongside the record of the moves.
pub fn clear_all(connection: &Connection) -> Result<(), TrashError> {
    connection.execute_batch("DELETE FROM restore_actions; DELETE FROM restore_batches;")?;
    Ok(())
}

/// One move to the trash, as the History page lists it.
#[derive(Clone, Debug, PartialEq, serde::Serialize)]
pub struct HistoryBatch {
    pub id: i64,
    pub status: String,
    pub started_at: String,
    pub finished_at: Option<String>,
    pub error_message: Option<String>,
    /// Files picked for this move.
    pub total: i64,
    /// Files that reached the trash.
    pub trashed: i64,
    pub trashed_bytes: i64,
    /// Files put back since, by Tidy or someone else.
    pub restored: i64,
    /// Files undo can still be tried on.
    pub undoable: i64,
    pub undoable_bytes: i64,
    /// Files that were never moved (skipped, failed, stopped).
    pub not_moved: i64,
}

/// Lists past moves, newest first, leaving out empty ones.
pub fn batches(connection: &Connection) -> Result<Vec<HistoryBatch>, TrashError> {
    let rows = connection
        .prepare(&format!(
            "SELECT b.id, b.status, b.started_at, b.finished_at, b.error_message,
                    COUNT(a.id),
                    COALESCE(SUM(a.status = 'trashed'), 0),
                    COALESCE(SUM(CASE WHEN a.status = 'trashed' THEN a.bytes ELSE 0 END), 0),
                    COALESCE(SUM(a.restored_at IS NOT NULL), 0),
                    COALESCE(SUM(CASE WHEN {UNDOABLE} THEN 1 ELSE 0 END), 0),
                    COALESCE(SUM(CASE WHEN {UNDOABLE} THEN a.bytes ELSE 0 END), 0),
                    COALESCE(SUM(a.status IN ('skipped', 'failed', 'not_done', 'pending')), 0)
             FROM trash_batches b JOIN trash_actions a ON a.batch_id = b.id
             GROUP BY b.id ORDER BY b.id DESC LIMIT {BATCH_LIMIT}"
        ))?
        .query_map([], |row| {
            Ok(HistoryBatch {
                id: row.get(0)?,
                status: row.get(1)?,
                started_at: row.get(2)?,
                finished_at: row.get(3)?,
                error_message: row.get(4)?,
                total: row.get(5)?,
                trashed: row.get(6)?,
                trashed_bytes: row.get(7)?,
                restored: row.get(8)?,
                undoable: row.get(9)?,
                undoable_bytes: row.get(10)?,
                not_moved: row.get(11)?,
            })
        })?
        .collect::<Result<_, _>>()?;
    Ok(rows)
}

/// One file of a move, with what happened to it since.
#[derive(Clone, Debug, PartialEq, serde::Serialize)]
pub struct HistoryItem {
    pub action_id: i64,
    pub file_id: String,
    pub name: String,
    pub mime_type: String,
    pub bytes: i64,
    pub reason: String,
    pub shared: bool,
    /// What the move did: trashed, skipped, failed, not_done or unknown.
    pub trash_status: String,
    pub trash_message: Option<String>,
    pub acted_at: Option<String>,
    pub restored_at: Option<String>,
    /// The latest undo try for this file, if any.
    pub undo_status: Option<String>,
    pub undo_message: Option<String>,
    pub undo_at: Option<String>,
    pub can_undo: bool,
}

/// Every file of one move, in the order they were moved.
pub fn batch_items(connection: &Connection, batch_id: i64) -> Result<Vec<HistoryItem>, TrashError> {
    let rows = connection
        .prepare(&format!(
            "SELECT a.id, a.file_id, a.name, a.mime_type, a.bytes, a.reason, a.shared,
                    a.status, a.message, a.acted_at, a.restored_at,
                    r.status, r.message, r.acted_at,
                    CASE WHEN {UNDOABLE} THEN 1 ELSE 0 END
             FROM trash_actions a
             LEFT JOIN restore_actions r ON r.id = (
                 SELECT MAX(id) FROM restore_actions WHERE trash_action_id = a.id)
             WHERE a.batch_id = ?1
             ORDER BY CASE a.status WHEN 'trashed' THEN 0 WHEN 'unknown' THEN 1 ELSE 2 END, a.id"
        ))?
        .query_map([batch_id], |row| {
            Ok(HistoryItem {
                action_id: row.get(0)?,
                file_id: row.get(1)?,
                name: row.get(2)?,
                mime_type: row.get(3)?,
                bytes: row.get(4)?,
                reason: row.get(5)?,
                shared: row.get(6)?,
                trash_status: row.get(7)?,
                trash_message: row.get(8)?,
                acted_at: row.get(9)?,
                restored_at: row.get(10)?,
                undo_status: row.get(11)?,
                undo_message: row.get(12)?,
                undo_at: row.get(13)?,
                can_undo: row.get(14)?,
            })
        })?
        .collect::<Result<_, _>>()?;
    Ok(rows)
}

#[derive(Clone, Debug, PartialEq, serde::Serialize)]
pub struct RestoreProblem {
    pub file_id: String,
    pub name: String,
    pub status: String,
    pub message: Option<String>,
}

/// The result of the newest undo.
#[derive(Clone, Debug, PartialEq, serde::Serialize)]
pub struct RestoreReport {
    pub id: i64,
    pub trash_batch_id: Option<i64>,
    pub status: String,
    pub started_at: String,
    pub finished_at: Option<String>,
    pub error_message: Option<String>,
    pub total: i64,
    pub restored: i64,
    pub restored_bytes: i64,
    pub already_back: i64,
    pub gone: i64,
    pub not_owned: i64,
    pub failed: i64,
    pub not_done: i64,
    pub problems: Vec<RestoreProblem>,
}

pub fn latest_restore(connection: &Connection) -> Result<Option<RestoreReport>, TrashError> {
    let head = connection
        .query_row(
            "SELECT id, trash_batch_id, status, started_at, finished_at, error_message
             FROM restore_batches ORDER BY id DESC LIMIT 1",
            [],
            |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, Option<i64>>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, Option<String>>(4)?,
                    row.get::<_, Option<String>>(5)?,
                ))
            },
        )
        .optional()?;
    let (id, trash_batch_id, status, started_at, finished_at, error_message) = match head {
        Some(head) => head,
        None => return Ok(None),
    };
    let counts: [i64; 8] = connection.query_row(
        "SELECT COUNT(*),
                COALESCE(SUM(r.status = 'restored'), 0),
                COALESCE(SUM(CASE WHEN r.status = 'restored' THEN a.bytes ELSE 0 END), 0),
                COALESCE(SUM(r.status = 'already_back'), 0),
                COALESCE(SUM(r.status = 'gone'), 0),
                COALESCE(SUM(r.status = 'not_owned'), 0),
                COALESCE(SUM(r.status = 'failed'), 0),
                COALESCE(SUM(r.status IN ('not_done', 'unknown', 'pending')), 0)
         FROM restore_actions r JOIN trash_actions a ON a.id = r.trash_action_id
         WHERE r.restore_id = ?1",
        [id],
        |row| {
            Ok([
                row.get(0)?,
                row.get(1)?,
                row.get(2)?,
                row.get(3)?,
                row.get(4)?,
                row.get(5)?,
                row.get(6)?,
                row.get(7)?,
            ])
        },
    )?;
    let problems = connection
        .prepare(&format!(
            "SELECT file_id, name, status, message FROM restore_actions
             WHERE restore_id = ?1 AND status <> 'restored'
             ORDER BY CASE status WHEN 'failed' THEN 0 WHEN 'unknown' THEN 1
                      WHEN 'gone' THEN 2 ELSE 3 END, id
             LIMIT {PROBLEM_LIMIT}"
        ))?
        .query_map([id], |row| {
            Ok(RestoreProblem {
                file_id: row.get(0)?,
                name: row.get(1)?,
                status: row.get(2)?,
                message: row.get(3)?,
            })
        })?
        .collect::<Result<_, _>>()?;
    let [total, restored, restored_bytes, already_back, gone, not_owned, failed, not_done] = counts;
    Ok(Some(RestoreReport {
        id,
        trash_batch_id,
        status,
        started_at,
        finished_at,
        error_message,
        total,
        restored,
        restored_bytes,
        already_back,
        gone,
        not_owned,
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
            include_str!("../migrations/006_restore_actions.sql"),
            include_str!("../migrations/007_scan_error_code.sql"),
        ] {
            connection.execute_batch(migration).unwrap();
        }
        connection
            .execute(
                "INSERT INTO trash_batches (id, scan_id, status, started_at)
                 VALUES (1, 1, 'completed', '2026-12-16T10:00:00Z'),
                        (2, 1, 'completed', '2026-12-16T11:00:00Z')",
                [],
            )
            .unwrap();
        connection
    }

    /// Adds a recorded move. Returns its action id.
    fn moved(connection: &Connection, batch: i64, id: &str, status: &str) -> i64 {
        connection
            .execute(
                "INSERT INTO trash_actions (batch_id, file_id, name, mime_type, bytes, reason,
                                            scan_md5, scan_size, status, acted_at)
                 VALUES (?1, ?2, ?2 || '.bin', 'image/jpeg', 100, 'duplicate', 'sum-' || ?2,
                         100, ?3, '2026-12-16T10:00:01Z')",
                params![batch, id, status],
            )
            .unwrap();
        connection.last_insert_rowid()
    }

    fn in_trash(id: &str) -> RemoteFile {
        RemoteFile {
            id: id.to_string(),
            mime_type: "image/jpeg".to_string(),
            owned_by_me: true,
            trashed: true,
            md5: Some(format!("sum-{id}")),
            size: Some(100),
            modified_time: Some("2023-01-01T00:00:00.000Z".to_string()),
        }
    }

    #[derive(Default)]
    struct FakeDrive {
        files: HashMap<String, RemoteFile>,
        restore_errors: HashMap<String, Vec<DriveError>>,
        restored: Vec<String>,
        /// Files Drive refuses to take out of the trash, as when their folder
        /// is in the trash too.
        stuck: Vec<String>,
        refreshes: usize,
    }

    impl FakeDrive {
        fn with(ids: &[&str]) -> Self {
            Self {
                files: ids
                    .iter()
                    .map(|id| (id.to_string(), in_trash(id)))
                    .collect(),
                ..Self::default()
            }
        }
    }

    impl RefreshAuth for FakeDrive {
        fn refresh_auth(&mut self) -> Result<(), String> {
            self.refreshes += 1;
            Ok(())
        }
    }

    impl RestoreTarget for FakeDrive {
        fn file_state(&mut self, file_id: &str) -> Result<RemoteFile, DriveError> {
            self.files.get(file_id).cloned().ok_or(DriveError::Fatal {
                status: 404,
                message: "File not found".to_string(),
            })
        }
        fn restore(&mut self, file_id: &str) -> Result<RemoteFile, DriveError> {
            if let Some(errors) = self.restore_errors.get_mut(file_id) {
                if !errors.is_empty() {
                    return Err(errors.remove(0));
                }
            }
            self.restored.push(file_id.to_string());
            let stuck = self.stuck.iter().any(|id| id == file_id);
            let file = self.files.get_mut(file_id).expect("file exists");
            if !stuck {
                file.trashed = false;
            }
            Ok(file.clone())
        }
    }

    fn no_sleep(_: Duration, _: &AtomicBool) {}

    fn undo(connection: &Connection, drive: &mut FakeDrive, scope: RestoreScope) -> RestoreOutcome {
        let (restore_id, _) = prepare(connection, scope).unwrap();
        let progress = Mutex::new(None);
        let cancel = AtomicBool::new(false);
        run_restore(connection, restore_id, drive, &cancel, &progress, &no_sleep).unwrap()
    }

    fn item(connection: &Connection, action_id: i64) -> HistoryItem {
        let batch: i64 = connection
            .query_row(
                "SELECT batch_id FROM trash_actions WHERE id = ?1",
                [action_id],
                |row| row.get(0),
            )
            .unwrap();
        batch_items(connection, batch)
            .unwrap()
            .into_iter()
            .find(|item| item.action_id == action_id)
            .unwrap()
    }

    #[test]
    fn undoes_a_whole_batch_and_records_it() {
        let connection = database();
        let a = moved(&connection, 1, "a", "trashed");
        moved(&connection, 1, "b", "trashed");
        let skipped = moved(&connection, 1, "c", "skipped");
        let other = moved(&connection, 2, "d", "trashed");
        let mut drive = FakeDrive::with(&["a", "b", "c", "d"]);
        assert_eq!(
            undo(&connection, &mut drive, RestoreScope::Batch(1)),
            RestoreOutcome::Completed
        );
        // Only files this batch moved; never a file it skipped or another batch.
        assert_eq!(drive.restored, vec!["a", "b"]);
        let first = item(&connection, a);
        assert_eq!(first.undo_status.as_deref(), Some("restored"));
        assert!(first.restored_at.is_some() && !first.can_undo);
        assert!(!item(&connection, skipped).can_undo);
        assert!(item(&connection, other).can_undo);

        let report = latest_restore(&connection).unwrap().unwrap();
        assert_eq!(report.trash_batch_id, Some(1));
        assert_eq!(
            (
                report.status.as_str(),
                report.total,
                report.restored,
                report.restored_bytes
            ),
            ("completed", 2, 2, 200)
        );
        let listed = batches(&connection).unwrap();
        assert_eq!(listed[0].id, 2);
        let first_batch = &listed[1];
        assert_eq!(
            (
                first_batch.trashed,
                first_batch.restored,
                first_batch.undoable,
                first_batch.not_moved
            ),
            (2, 2, 0, 1)
        );
        // Nothing is left to put back, so a second try is refused.
        assert!(matches!(
            prepare(&connection, RestoreScope::Batch(1)),
            Err(TrashError::Invalid(_))
        ));
    }

    #[test]
    fn undoes_one_file() {
        let connection = database();
        let a = moved(&connection, 1, "a", "trashed");
        let b = moved(&connection, 1, "b", "trashed");
        let mut drive = FakeDrive::with(&["a", "b"]);
        undo(&connection, &mut drive, RestoreScope::Action(b));
        assert_eq!(drive.restored, vec!["b"]);
        assert!(item(&connection, a).can_undo);
        assert_eq!(
            latest_restore(&connection).unwrap().unwrap().trash_batch_id,
            None
        );
        assert_eq!(batches(&connection).unwrap()[0].undoable, 1);
    }

    #[test]
    fn reports_files_gone_back_or_not_owned_without_stopping() {
        let connection = database();
        let gone = moved(&connection, 1, "gone", "trashed");
        let back = moved(&connection, 1, "back", "trashed");
        let theirs = moved(&connection, 1, "theirs", "trashed");
        let edited = moved(&connection, 1, "edited", "trashed");
        let ok = moved(&connection, 1, "ok", "trashed");
        let mut drive = FakeDrive::with(&["back", "theirs", "edited", "ok"]);
        drive.files.get_mut("back").unwrap().trashed = false;
        drive.files.get_mut("theirs").unwrap().owned_by_me = false;
        drive.files.get_mut("edited").unwrap().md5 = Some("new".to_string());
        assert_eq!(
            undo(&connection, &mut drive, RestoreScope::Batch(1)),
            RestoreOutcome::Completed
        );
        // Only files still in the trash and still the user's are touched.
        assert_eq!(drive.restored, vec!["edited", "ok"]);
        assert_eq!(item(&connection, gone).undo_status.as_deref(), Some("gone"));
        assert!(item(&connection, gone)
            .undo_message
            .unwrap()
            .contains("no longer in Drive's trash"));
        let back_item = item(&connection, back);
        assert_eq!(back_item.undo_status.as_deref(), Some("already_back"));
        assert!(back_item.restored_at.is_some());
        assert_eq!(
            item(&connection, theirs).undo_status.as_deref(),
            Some("not_owned")
        );
        assert!(item(&connection, edited)
            .undo_message
            .unwrap()
            .contains("changed after Tidy moved it"));
        assert_eq!(
            item(&connection, ok).undo_status.as_deref(),
            Some("restored")
        );
        // Settled files are not offered again.
        for id in [gone, back, theirs, edited, ok] {
            assert!(!item(&connection, id).can_undo);
        }
        let report = latest_restore(&connection).unwrap().unwrap();
        assert_eq!(
            (
                report.restored,
                report.already_back,
                report.gone,
                report.not_owned
            ),
            (2, 1, 1, 1)
        );
    }

    #[test]
    fn one_files_error_does_not_stop_the_rest_and_can_be_tried_again() {
        let connection = database();
        let locked = moved(&connection, 1, "locked", "trashed");
        let stuck = moved(&connection, 1, "stuck", "trashed");
        moved(&connection, 1, "ok", "trashed");
        let mut drive = FakeDrive::with(&["locked", "stuck", "ok"]);
        drive.restore_errors.insert(
            "locked".to_string(),
            vec![DriveError::Fatal {
                status: 403,
                message: "The user does not have sufficient permissions for this file.".to_string(),
            }],
        );
        drive.stuck.push("stuck".to_string());
        assert_eq!(
            undo(&connection, &mut drive, RestoreScope::Batch(1)),
            RestoreOutcome::Completed
        );
        assert_eq!(
            item(&connection, locked).undo_status.as_deref(),
            Some("failed")
        );
        let stuck_item = item(&connection, stuck);
        assert_eq!(stuck_item.undo_status.as_deref(), Some("failed"));
        assert!(stuck_item.undo_message.unwrap().contains("folder"));
        assert!(stuck_item.restored_at.is_none());
        // Failed files stay offered; a second try picks them up.
        assert!(item(&connection, locked).can_undo);
        drive.stuck.clear();
        let (_, count) = prepare(&connection, RestoreScope::Batch(1)).unwrap();
        assert_eq!(count, 2);
    }

    #[test]
    fn rate_limits_are_waited_out() {
        let connection = database();
        let a = moved(&connection, 1, "a", "trashed");
        let mut drive = FakeDrive::with(&["a"]);
        drive.restore_errors.insert(
            "a".to_string(),
            vec![
                DriveError::Retryable {
                    status: 429,
                    message: "Rate limit".to_string(),
                    retry_after: None,
                },
                DriveError::Unauthorized,
            ],
        );
        undo(&connection, &mut drive, RestoreScope::Action(a));
        assert_eq!(
            item(&connection, a).undo_status.as_deref(),
            Some("restored")
        );
        assert_eq!(drive.refreshes, 1);
    }

    #[test]
    fn a_lost_permission_stops_and_leaves_the_rest_waiting() {
        let connection = database();
        let first = moved(&connection, 1, "first", "trashed");
        let second = moved(&connection, 1, "second", "trashed");
        let mut drive = FakeDrive::with(&["first", "second"]);
        drive
            .restore_errors
            .insert("first".to_string(), vec![DriveError::MissingScope]);
        let outcome = undo(&connection, &mut drive, RestoreScope::Batch(1));
        assert!(
            matches!(outcome, RestoreOutcome::Stopped(message) if message.contains("Reconnect"))
        );
        assert!(drive.restored.is_empty());
        assert_eq!(
            item(&connection, second).undo_status.as_deref(),
            Some("not_done")
        );
        assert!(item(&connection, first).can_undo && item(&connection, second).can_undo);
        let report = latest_restore(&connection).unwrap().unwrap();
        // The file Drive refused and the one after it both stay in the trash.
        assert_eq!((report.status.as_str(), report.not_done), ("failed", 2));
    }

    #[test]
    fn stopping_leaves_the_rest_in_the_trash() {
        let connection = database();
        for id in ["a", "b"] {
            moved(&connection, 1, id, "trashed");
        }
        let mut drive = FakeDrive::with(&["a", "b"]);
        let (restore_id, _) = prepare(&connection, RestoreScope::Batch(1)).unwrap();
        let cancel = AtomicBool::new(true);
        let progress = Mutex::new(None);
        let outcome = run_restore(
            &connection,
            restore_id,
            &mut drive,
            &cancel,
            &progress,
            &no_sleep,
        )
        .unwrap();
        assert_eq!(outcome, RestoreOutcome::Cancelled);
        assert!(drive.restored.is_empty());
        assert_eq!(batches(&connection).unwrap()[0].undoable, 2);
    }

    #[test]
    fn an_unknown_move_can_be_checked() {
        let connection = database();
        let maybe = moved(&connection, 1, "maybe", "unknown");
        let never = moved(&connection, 1, "never", "unknown");
        let mut drive = FakeDrive::with(&["maybe", "never"]);
        drive.files.get_mut("never").unwrap().trashed = false;
        undo(&connection, &mut drive, RestoreScope::Batch(1));
        assert_eq!(
            item(&connection, maybe).undo_status.as_deref(),
            Some("restored")
        );
        assert_eq!(
            item(&connection, never).undo_status.as_deref(),
            Some("already_back")
        );
    }

    #[test]
    fn a_closed_app_marks_the_undo_failed() {
        let connection = database();
        let a = moved(&connection, 1, "a", "trashed");
        prepare(&connection, RestoreScope::Batch(1)).unwrap();
        recover_interrupted(&connection).unwrap();
        let report = latest_restore(&connection).unwrap().unwrap();
        assert_eq!(report.status, "failed");
        assert!(item(&connection, a).can_undo);
        clear_all(&connection).unwrap();
        assert!(latest_restore(&connection).unwrap().is_none());
    }
}
