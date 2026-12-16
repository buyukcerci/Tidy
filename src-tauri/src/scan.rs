//! The read-only Drive scan: walks every page of the user's file list, keeps
//! the file details in SQLite and sums up what could be cleaned up.
//!
//! The scan only reads. It never deletes, moves, renames or changes anything
//! in Drive; the source it reads from has no way to do so.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::Duration;

use rusqlite::{params, Connection, OptionalExtension};

use crate::drive::{
    backoff_delay, DriveError, FilePage, StorageQuota, MAX_RETRIES, MAX_RETRY_AFTER_SECS,
};

/// Files at or above this size are listed as large.
pub const LARGE_FILE_BYTES: i64 = 100 * 1024 * 1024;
/// Files neither opened nor changed within this window are listed as unused.
pub const UNUSED_AFTER: &str = "-1 year";
/// How many entries each list in the summary shows.
const TOP_LIMIT: i64 = 50;

/// Anything that talks to Drive with the user's sign-in.
pub trait RefreshAuth {
    /// Gets a fresh access token after Google rejected the current one.
    fn refresh_auth(&mut self) -> Result<(), String>;
}

/// Where the scan reads Drive from. The live one calls the Drive API; tests
/// use a fake.
pub trait ScanSource: RefreshAuth {
    fn storage_quota(&mut self) -> Result<StorageQuota, DriveError>;
    fn list_files(&mut self, page_token: Option<&str>) -> Result<FilePage, DriveError>;
}

#[derive(Clone, Debug, PartialEq, serde::Serialize)]
pub struct LiveProgress {
    pub scan_id: i64,
    pub files_seen: i64,
    pub pages: i64,
    /// Seconds the scan is waiting before retrying, after Google asked it to
    /// slow down or had a temporary problem.
    pub waiting_seconds: Option<u64>,
}

#[derive(Debug, PartialEq)]
pub enum ScanOutcome {
    Completed { scan_id: i64, files: i64 },
    Cancelled,
}

#[derive(Debug)]
pub enum ScanError {
    Database(String),
    Drive(DriveError),
    Auth(String),
}

impl std::fmt::Display for ScanError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Database(message) => write!(formatter, "local database error: {message}"),
            Self::Drive(error) => write!(formatter, "{error}"),
            Self::Auth(message) => formatter.write_str(message),
        }
    }
}

impl ScanError {
    /// A fixed code for failures the window offers a fix for.
    pub fn code(&self) -> Option<&'static str> {
        match self {
            Self::Drive(DriveError::MissingScope) => Some("missing_scope"),
            _ => None,
        }
    }
}

impl From<rusqlite::Error> for ScanError {
    fn from(error: rusqlite::Error) -> Self {
        Self::Database(error.to_string())
    }
}

pub(crate) enum Interrupted<T> {
    Done(T),
    Cancelled,
}

/// Sleeps in short steps so a cancel is noticed quickly.
pub fn interruptible_sleep(duration: Duration, cancel: &AtomicBool) {
    let step = Duration::from_millis(100);
    let mut left = duration;
    while !left.is_zero() && !cancel.load(Ordering::SeqCst) {
        let nap = left.min(step);
        std::thread::sleep(nap);
        left -= nap;
    }
}

pub(crate) fn jitter() -> u64 {
    let mut bytes = [0u8; 2];
    let _ = getrandom::fill(&mut bytes);
    u64::from(u16::from_le_bytes(bytes)) % 1000
}

/// Runs one Drive request, retrying rate limits and temporary errors with
/// growing waits, and refreshing the sign-in once if Google rejects it.
pub(crate) fn with_retries<S: RefreshAuth, T>(
    source: &mut S,
    cancel: &AtomicBool,
    on_wait: &dyn Fn(Option<u64>),
    sleep: &dyn Fn(Duration, &AtomicBool),
    mut request: impl FnMut(&mut S) -> Result<T, DriveError>,
) -> Result<Interrupted<T>, ScanError> {
    let mut attempt = 0u32;
    let mut refreshed = false;
    loop {
        if cancel.load(Ordering::SeqCst) {
            return Ok(Interrupted::Cancelled);
        }
        match request(source) {
            Ok(value) => {
                on_wait(None);
                return Ok(Interrupted::Done(value));
            }
            Err(DriveError::Unauthorized) if !refreshed => {
                refreshed = true;
                source.refresh_auth().map_err(ScanError::Auth)?;
            }
            Err(DriveError::Unauthorized) => {
                return Err(ScanError::Auth(
                    "Google did not accept the sign-in. Reconnect your account and scan again."
                        .to_string(),
                ))
            }
            Err(error @ (DriveError::Retryable { .. } | DriveError::Network(_)))
                if attempt < MAX_RETRIES =>
            {
                // Google says how long to wait on some rate limits; that
                // wins over the growing wait.
                let delay = match error {
                    DriveError::Retryable {
                        retry_after: Some(seconds),
                        ..
                    } => Duration::from_secs(seconds.min(MAX_RETRY_AFTER_SECS)),
                    _ => backoff_delay(attempt, jitter()),
                };
                on_wait(Some(delay.as_secs().max(1)));
                sleep(delay, cancel);
                attempt += 1;
            }
            Err(error) => return Err(ScanError::Drive(error)),
        }
    }
}

fn set_waiting(progress: &Mutex<Option<LiveProgress>>, seconds: Option<u64>) {
    if let Ok(mut guard) = progress.lock() {
        if let Some(live) = guard.as_mut() {
            live.waiting_seconds = seconds;
        }
    }
}

/// Runs a whole scan. Results land beside the previous scan and replace it
/// only when this one completes; a cancelled or failed scan leaves the last
/// good results in place.
pub fn run_scan<S: ScanSource>(
    connection: &Connection,
    source: &mut S,
    cancel: &AtomicBool,
    progress: &Mutex<Option<LiveProgress>>,
    sleep: &dyn Fn(Duration, &AtomicBool),
) -> Result<ScanOutcome, ScanError> {
    let scan_id = begin_run(connection)?;
    if let Ok(mut guard) = progress.lock() {
        *guard = Some(LiveProgress {
            scan_id,
            files_seen: 0,
            pages: 0,
            waiting_seconds: None,
        });
    }

    let result = scan_pages(connection, scan_id, source, cancel, progress, sleep);
    match result {
        Ok(Some(files)) => {
            complete_run(connection, scan_id, files)?;
            Ok(ScanOutcome::Completed { scan_id, files })
        }
        Ok(None) => {
            end_run(connection, scan_id, "cancelled", None, None)?;
            Ok(ScanOutcome::Cancelled)
        }
        Err(error) => {
            end_run(
                connection,
                scan_id,
                "failed",
                Some(&error.to_string()),
                error.code(),
            )?;
            Err(error)
        }
    }
}

/// Returns the number of files saved, or None when cancelled.
fn scan_pages<S: ScanSource>(
    connection: &Connection,
    scan_id: i64,
    source: &mut S,
    cancel: &AtomicBool,
    progress: &Mutex<Option<LiveProgress>>,
    sleep: &dyn Fn(Duration, &AtomicBool),
) -> Result<Option<i64>, ScanError> {
    let on_wait = |seconds| set_waiting(progress, seconds);
    let quota = match with_retries(source, cancel, &on_wait, sleep, |source| {
        source.storage_quota()
    })? {
        Interrupted::Done(quota) => quota,
        Interrupted::Cancelled => return Ok(None),
    };
    // A Drive request can outlast the wait when the account is disconnected
    // or switched, so nothing it returned is written once the scan is
    // cancelled.
    if cancel.load(Ordering::SeqCst) {
        return Ok(None);
    }
    save_quota(connection, scan_id, &quota)?;

    let mut page_token: Option<String> = None;
    let mut files_seen = 0i64;
    let mut pages = 0i64;
    loop {
        let token = page_token.clone();
        let page = match with_retries(source, cancel, &on_wait, sleep, |source| {
            source.list_files(token.as_deref())
        })? {
            Interrupted::Done(page) => page,
            Interrupted::Cancelled => return Ok(None),
        };
        if cancel.load(Ordering::SeqCst) {
            return Ok(None);
        }
        files_seen += save_page(connection, scan_id, &page)?;
        pages += 1;
        if let Ok(mut guard) = progress.lock() {
            if let Some(live) = guard.as_mut() {
                live.files_seen = files_seen;
                live.pages = pages;
            }
        }
        connection.execute(
            "UPDATE scan_runs SET files_seen = ?2 WHERE id = ?1",
            params![scan_id, files_seen],
        )?;
        match page.next_page_token {
            Some(next) => page_token = Some(next),
            None => return Ok(Some(files_seen)),
        }
        if cancel.load(Ordering::SeqCst) {
            return Ok(None);
        }
    }
}

fn begin_run(connection: &Connection) -> Result<i64, ScanError> {
    connection.execute(
        "INSERT INTO scan_runs (status, started_at)
         VALUES ('running', strftime('%Y-%m-%dT%H:%M:%SZ', 'now'))",
        [],
    )?;
    Ok(connection.last_insert_rowid())
}

fn save_quota(
    connection: &Connection,
    scan_id: i64,
    quota: &StorageQuota,
) -> Result<(), ScanError> {
    connection.execute(
        "UPDATE scan_runs SET storage_limit = ?2, storage_usage = ?3,
             storage_usage_in_drive = ?4, storage_usage_in_trash = ?5
         WHERE id = ?1",
        params![
            scan_id,
            quota.limit,
            quota.usage,
            quota.usage_in_drive,
            quota.usage_in_trash
        ],
    )?;
    Ok(())
}

fn save_page(connection: &Connection, scan_id: i64, page: &FilePage) -> Result<i64, ScanError> {
    let transaction = connection.unchecked_transaction()?;
    let mut saved = 0i64;
    {
        let mut insert_file = transaction.prepare_cached(
            "INSERT OR REPLACE INTO files
                 (scan_id, id, name, mime_type, size, quota_bytes, md5, created_time,
                  modified_time, viewed_by_me_time, owned_by_me, shared)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
        )?;
        let mut insert_parent = transaction.prepare_cached(
            "INSERT OR IGNORE INTO file_parents (scan_id, file_id, parent_id) VALUES (?1, ?2, ?3)",
        )?;
        for file in &page.files {
            insert_file.execute(params![
                scan_id,
                file.id,
                file.name,
                file.mime_type,
                file.size,
                file.quota_bytes,
                file.md5,
                file.created_time,
                file.modified_time,
                file.viewed_by_me_time,
                file.owned_by_me,
                file.shared
            ])?;
            for parent in &file.parents {
                insert_parent.execute(params![scan_id, file.id, parent])?;
            }
            saved += 1;
        }
    }
    transaction.commit()?;
    Ok(saved)
}

fn delete_scan_files(
    connection: &Connection,
    condition: &str,
    scan_id: i64,
) -> Result<(), ScanError> {
    connection.execute(
        &format!("DELETE FROM file_parents WHERE scan_id {condition} ?1"),
        [scan_id],
    )?;
    connection.execute(
        &format!("DELETE FROM files WHERE scan_id {condition} ?1"),
        [scan_id],
    )?;
    Ok(())
}

fn complete_run(connection: &Connection, scan_id: i64, files: i64) -> Result<(), ScanError> {
    let transaction = connection.unchecked_transaction()?;
    delete_scan_files(&transaction, "<>", scan_id)?;
    transaction.execute(
        "UPDATE scan_runs SET status = 'completed', files_seen = ?2,
             finished_at = strftime('%Y-%m-%dT%H:%M:%SZ', 'now')
         WHERE id = ?1",
        params![scan_id, files],
    )?;
    transaction.commit()?;
    Ok(())
}

fn end_run(
    connection: &Connection,
    scan_id: i64,
    status: &str,
    message: Option<&str>,
    code: Option<&str>,
) -> Result<(), ScanError> {
    let transaction = connection.unchecked_transaction()?;
    delete_scan_files(&transaction, "=", scan_id)?;
    transaction.execute(
        "UPDATE scan_runs SET status = ?2, error_message = ?3, error_code = ?4,
             finished_at = strftime('%Y-%m-%dT%H:%M:%SZ', 'now')
         WHERE id = ?1",
        params![scan_id, status, message, code],
    )?;
    transaction.commit()?;
    Ok(())
}

/// A scan that was running when Tidy quit is marked failed and its partial
/// rows are dropped.
pub fn recover_interrupted(connection: &Connection) -> Result<(), ScanError> {
    let ids: Vec<i64> = connection
        .prepare("SELECT id FROM scan_runs WHERE status = 'running'")?
        .query_map([], |row| row.get(0))?
        .collect::<Result<_, _>>()?;
    for id in ids {
        end_run(
            connection,
            id,
            "failed",
            Some("Tidy was closed before the scan finished."),
            None,
        )?;
    }
    Ok(())
}

/// Removes every scan and its results, for example when another Google
/// account signs in.
pub fn clear_all(connection: &Connection) -> Result<(), ScanError> {
    connection
        .execute_batch("DELETE FROM file_parents; DELETE FROM files; DELETE FROM scan_runs;")?;
    Ok(())
}

#[derive(Clone, Debug, PartialEq, serde::Serialize)]
pub struct ScanRunInfo {
    pub id: i64,
    pub status: String,
    pub started_at: String,
    pub finished_at: Option<String>,
    pub files_seen: i64,
    pub error_message: Option<String>,
    /// A fixed reason for a failure the window acts on, such as
    /// "missing_scope". None for other failures.
    pub error_code: Option<String>,
}

#[derive(Clone, Debug, PartialEq, serde::Serialize)]
pub struct StorageInfo {
    pub limit: Option<i64>,
    pub usage: Option<i64>,
    pub usage_in_drive: Option<i64>,
    pub usage_in_trash: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, serde::Serialize)]
pub struct FileItem {
    pub id: String,
    pub name: String,
    pub mime_type: String,
    pub bytes: i64,
    pub folder: Option<String>,
    pub modified_time: Option<String>,
    pub last_used: Option<String>,
    pub created_time: Option<String>,
    /// Shared with other people, who lose access if it goes to the trash.
    pub shared: bool,
}

#[derive(Clone, Debug, PartialEq, serde::Serialize)]
pub struct FileGroup {
    pub count: i64,
    pub bytes: i64,
    pub top: Vec<FileItem>,
}

#[derive(Clone, Debug, PartialEq, serde::Serialize)]
pub struct DuplicateSet {
    pub size: i64,
    pub copies: i64,
    pub wasted_bytes: i64,
    pub files: Vec<FileItem>,
}

#[derive(Clone, Debug, PartialEq, serde::Serialize)]
pub struct Duplicates {
    pub sets: i64,
    pub extra_copies: i64,
    pub wasted_bytes: i64,
    pub top: Vec<DuplicateSet>,
}

#[derive(Clone, Debug, PartialEq, serde::Serialize)]
pub struct ScanSummary {
    pub scan: ScanRunInfo,
    pub storage: StorageInfo,
    pub files: i64,
    pub folders: i64,
    pub google_files: i64,
    pub total_bytes: i64,
    pub duplicates: Duplicates,
    pub large: FileGroup,
    pub unused: FileGroup,
    pub large_threshold_bytes: i64,
}

fn read_run(row: &rusqlite::Row<'_>) -> rusqlite::Result<ScanRunInfo> {
    Ok(ScanRunInfo {
        id: row.get(0)?,
        status: row.get(1)?,
        started_at: row.get(2)?,
        finished_at: row.get(3)?,
        files_seen: row.get(4)?,
        error_message: row.get(5)?,
        error_code: row.get(6)?,
    })
}

const RUN_COLUMNS: &str =
    "id, status, started_at, finished_at, files_seen, error_message, error_code";

/// The newest scan of any status, to show whether the last try was cancelled
/// or failed.
pub fn latest_run(connection: &Connection) -> Result<Option<ScanRunInfo>, ScanError> {
    Ok(connection
        .query_row(
            &format!("SELECT {RUN_COLUMNS} FROM scan_runs ORDER BY id DESC LIMIT 1"),
            [],
            read_run,
        )
        .optional()?)
}

// The folder a file sits in, by name. Files directly in My Drive have a parent
// that the list does not return, so they show no folder.
pub(crate) const FILE_ITEM_COLUMNS: &str =
    "f.id, f.name, f.mime_type, COALESCE(f.quota_bytes, f.size, 0),
    (SELECT parent.name FROM file_parents p
       JOIN files parent ON parent.scan_id = p.scan_id AND parent.id = p.parent_id
      WHERE p.scan_id = f.scan_id AND p.file_id = f.id LIMIT 1),
    f.modified_time,
    NULLIF(MAX(COALESCE(f.viewed_by_me_time, ''), COALESCE(f.modified_time, '')), ''),
    f.created_time, f.shared";

pub(crate) fn read_item(row: &rusqlite::Row<'_>) -> rusqlite::Result<FileItem> {
    Ok(FileItem {
        id: row.get(0)?,
        name: row.get(1)?,
        mime_type: row.get(2)?,
        bytes: row.get(3)?,
        folder: row.get(4)?,
        modified_time: row.get(5)?,
        last_used: row.get(6)?,
        created_time: row.get(7)?,
        shared: row.get(8)?,
    })
}

fn file_group(
    connection: &Connection,
    scan_id: i64,
    condition: &str,
    extra: &[&dyn rusqlite::ToSql],
    limit: i64,
) -> Result<FileGroup, ScanError> {
    let mut parameters: Vec<&dyn rusqlite::ToSql> = vec![&scan_id];
    parameters.extend_from_slice(extra);
    let (count, bytes): (i64, i64) = connection.query_row(
        &format!(
            "SELECT COUNT(*), COALESCE(SUM(COALESCE(f.quota_bytes, f.size, 0)), 0)
             FROM files f WHERE f.scan_id = ?1 AND {condition}"
        ),
        parameters.as_slice(),
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    let top = connection
        .prepare(&format!(
            "SELECT {FILE_ITEM_COLUMNS} FROM files f WHERE f.scan_id = ?1 AND {condition}
             ORDER BY COALESCE(f.quota_bytes, f.size, 0) DESC, f.name LIMIT {limit}"
        ))?
        .query_map(parameters.as_slice(), read_item)?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(FileGroup { count, bytes, top })
}

fn duplicates(connection: &Connection, scan_id: i64) -> Result<Duplicates, ScanError> {
    // Only uploaded files carry a checksum, so Google Docs, Sheets and Slides
    // are never matched. Same checksum and same size counts as a copy.
    let group_sql = "SELECT md5, size, COUNT(*) AS copies FROM files
         WHERE scan_id = ?1 AND md5 IS NOT NULL AND size > 0
         GROUP BY md5, size HAVING COUNT(*) > 1";
    let (sets, extra_copies, wasted_bytes): (i64, i64, i64) = connection.query_row(
        &format!(
            "SELECT COUNT(*), COALESCE(SUM(copies - 1), 0), COALESCE(SUM((copies - 1) * size), 0)
             FROM ({group_sql})"
        ),
        [scan_id],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    )?;
    let groups: Vec<(String, i64, i64)> = connection
        .prepare(&format!(
            "{group_sql} ORDER BY (COUNT(*) - 1) * size DESC LIMIT {TOP_LIMIT}"
        ))?
        .query_map([scan_id], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?
        .collect::<Result<_, _>>()?;
    let mut files_statement = connection.prepare(&format!(
        "SELECT {FILE_ITEM_COLUMNS} FROM files f
         WHERE f.scan_id = ?1 AND f.md5 = ?2 AND f.size = ?3
         ORDER BY f.created_time, f.name"
    ))?;
    let mut top = Vec::with_capacity(groups.len());
    for (md5, size, copies) in groups {
        let files = files_statement
            .query_map(params![scan_id, md5, size], read_item)?
            .collect::<Result<Vec<_>, _>>()?;
        top.push(DuplicateSet {
            size,
            copies,
            wasted_bytes: (copies - 1) * size,
            files,
        });
    }
    Ok(Duplicates {
        sets,
        extra_copies,
        wasted_bytes,
        top,
    })
}

/// Files at or over the large-file size. Folders are never listed.
pub(crate) fn large_files(
    connection: &Connection,
    scan_id: i64,
    limit: i64,
) -> Result<FileGroup, ScanError> {
    file_group(
        connection,
        scan_id,
        "f.mime_type <> ?2 AND COALESCE(f.quota_bytes, f.size, 0) >= ?3",
        &[&crate::drive::FOLDER_MIME_TYPE, &LARGE_FILE_BYTES],
        limit,
    )
}

/// Files not opened by the user and not changed for a year. Files with no
/// dates at all are left out rather than guessed at.
pub(crate) fn unused_files(
    connection: &Connection,
    scan_id: i64,
    now: &str,
    limit: i64,
) -> Result<FileGroup, ScanError> {
    file_group(
        connection,
        scan_id,
        &format!(
            "f.mime_type <> ?2
             AND julianday(NULLIF(MAX(COALESCE(f.viewed_by_me_time, ''),
                                      COALESCE(f.modified_time, '')), ''))
                 < julianday(?3, '{UNUSED_AFTER}')"
        ),
        &[&crate::drive::FOLDER_MIME_TYPE, &now],
        limit,
    )
}

/// The newest completed scan, whose results the pages show.
pub(crate) fn latest_completed(connection: &Connection) -> Result<Option<ScanRunInfo>, ScanError> {
    Ok(connection
        .query_row(
            &format!(
                "SELECT {RUN_COLUMNS} FROM scan_runs WHERE status = 'completed'
                 ORDER BY id DESC LIMIT 1"
            ),
            [],
            read_run,
        )
        .optional()?)
}

/// Sums up the newest completed scan. `now` is an SQLite time value such as
/// 'now'; tests pass a fixed date.
pub fn summary(connection: &Connection, now: &str) -> Result<Option<ScanSummary>, ScanError> {
    let row = connection
        .query_row(
            &format!(
                "SELECT {RUN_COLUMNS}, storage_limit, storage_usage, storage_usage_in_drive,
                        storage_usage_in_trash
                 FROM scan_runs WHERE status = 'completed' ORDER BY id DESC LIMIT 1"
            ),
            [],
            |row| {
                Ok((
                    read_run(row)?,
                    StorageInfo {
                        limit: row.get(7)?,
                        usage: row.get(8)?,
                        usage_in_drive: row.get(9)?,
                        usage_in_trash: row.get(10)?,
                    },
                ))
            },
        )
        .optional()?;
    let (scan, storage) = match row {
        Some(row) => row,
        None => return Ok(None),
    };
    let scan_id = scan.id;

    let folder = crate::drive::FOLDER_MIME_TYPE;
    let (files, folders, google_files, total_bytes): (i64, i64, i64, i64) = connection.query_row(
        "SELECT
             COALESCE(SUM(mime_type <> ?2), 0),
             COALESCE(SUM(mime_type = ?2), 0),
             COALESCE(SUM(mime_type <> ?2 AND mime_type LIKE 'application/vnd.google-apps.%'), 0),
             COALESCE(SUM(COALESCE(quota_bytes, size, 0)), 0)
         FROM files WHERE scan_id = ?1",
        params![scan_id, folder],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
    )?;

    let large = large_files(connection, scan_id, TOP_LIMIT)?;
    let unused = unused_files(connection, scan_id, now, TOP_LIMIT)?;

    Ok(Some(ScanSummary {
        scan,
        storage,
        files,
        folders,
        google_files,
        total_bytes,
        duplicates: duplicates(connection, scan_id)?,
        large,
        unused,
        large_threshold_bytes: LARGE_FILE_BYTES,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::drive::DriveFile;
    use std::cell::Cell;

    fn database() -> Connection {
        let connection = Connection::open_in_memory().unwrap();
        connection
            .pragma_update(None, "foreign_keys", true)
            .unwrap();
        connection
            .execute_batch(include_str!("../migrations/001_initial.sql"))
            .unwrap();
        connection
            .execute_batch(include_str!("../migrations/004_drive_scan.sql"))
            .unwrap();
        connection
            .execute_batch(include_str!("../migrations/007_scan_error_code.sql"))
            .unwrap();
        connection
    }

    fn file(id: &str, name: &str, bytes: i64, md5: Option<&str>, used: &str) -> DriveFile {
        DriveFile {
            id: id.to_string(),
            name: name.to_string(),
            mime_type: "application/octet-stream".to_string(),
            size: Some(bytes),
            quota_bytes: Some(bytes),
            md5: md5.map(str::to_string),
            created_time: Some(used.to_string()),
            modified_time: Some(used.to_string()),
            viewed_by_me_time: Some(used.to_string()),
            parents: vec!["folder-1".to_string()],
            owned_by_me: true,
            shared: false,
        }
    }

    fn folder(id: &str, name: &str) -> DriveFile {
        DriveFile {
            mime_type: crate::drive::FOLDER_MIME_TYPE.to_string(),
            size: None,
            quota_bytes: Some(0),
            md5: None,
            parents: vec![],
            ..file(id, name, 0, None, "2026-01-01T00:00:00.000Z")
        }
    }

    /// Serves pages from a script of results, one per call.
    struct FakeSource {
        quota: Vec<Result<StorageQuota, DriveError>>,
        pages: Vec<Result<FilePage, DriveError>>,
        page_tokens_seen: Vec<Option<String>>,
        refreshes: usize,
        cancel_after_pages: Option<(usize, &'static AtomicBool)>,
    }

    impl FakeSource {
        fn new(pages: Vec<Result<FilePage, DriveError>>) -> Self {
            Self {
                quota: vec![Ok(StorageQuota {
                    limit: Some(1000),
                    usage: Some(500),
                    usage_in_drive: Some(400),
                    usage_in_trash: Some(10),
                })],
                pages,
                page_tokens_seen: Vec::new(),
                refreshes: 0,
                cancel_after_pages: None,
            }
        }
    }

    impl ScanSource for FakeSource {
        fn storage_quota(&mut self) -> Result<StorageQuota, DriveError> {
            self.quota.remove(0)
        }
        fn list_files(&mut self, page_token: Option<&str>) -> Result<FilePage, DriveError> {
            self.page_tokens_seen.push(page_token.map(str::to_string));
            if let Some((after, flag)) = self.cancel_after_pages {
                if self.page_tokens_seen.len() > after {
                    flag.store(true, Ordering::SeqCst);
                }
            }
            self.pages.remove(0)
        }
    }

    impl RefreshAuth for FakeSource {
        fn refresh_auth(&mut self) -> Result<(), String> {
            self.refreshes += 1;
            Ok(())
        }
    }

    fn page(files: Vec<DriveFile>, next: Option<&str>) -> Result<FilePage, DriveError> {
        Ok(FilePage {
            files,
            next_page_token: next.map(str::to_string),
        })
    }

    fn no_sleep(_: Duration, _: &AtomicBool) {}

    fn run(
        connection: &Connection,
        source: &mut FakeSource,
        cancel: &AtomicBool,
    ) -> Result<ScanOutcome, ScanError> {
        let progress = Mutex::new(None);
        run_scan(connection, source, cancel, &progress, &no_sleep)
    }

    const OLD: &str = "2023-03-01T10:00:00.000Z";
    const RECENT: &str = "2026-11-01T10:00:00.000Z";
    const NOW: &str = "2026-12-16T00:00:00Z";

    #[test]
    fn walks_every_page_and_summarises() {
        let connection = database();
        let big = LARGE_FILE_BYTES + 1;
        let mut source = FakeSource::new(vec![
            page(
                vec![
                    folder("folder-1", "Photos"),
                    file("a", "IMG_1.jpg", 5_000, Some("same"), RECENT),
                    file("b", "IMG_1 (1).jpg", 5_000, Some("same"), OLD),
                ],
                Some("t2"),
            ),
            page(
                vec![
                    file("c", "IMG_1 copy.jpg", 5_000, Some("same"), RECENT),
                    file("d", "video.mp4", big, Some("other"), RECENT),
                    // Same checksum but a different size is not a copy.
                    file("e", "odd.bin", 7, Some("other"), RECENT),
                ],
                None,
            ),
        ]);
        let cancel = AtomicBool::new(false);
        let outcome = run(&connection, &mut source, &cancel).expect("scan runs");
        assert!(matches!(outcome, ScanOutcome::Completed { files: 6, .. }));
        assert_eq!(source.page_tokens_seen, vec![None, Some("t2".to_string())]);

        let summary = summary(&connection, NOW).unwrap().expect("summary exists");
        assert_eq!(summary.scan.status, "completed");
        assert_eq!(summary.scan.files_seen, 6);
        assert_eq!(summary.files, 5);
        assert_eq!(summary.folders, 1);
        assert_eq!(summary.storage.limit, Some(1000));
        assert_eq!(summary.duplicates.sets, 1);
        assert_eq!(summary.duplicates.extra_copies, 2);
        assert_eq!(summary.duplicates.wasted_bytes, 10_000);
        let set = &summary.duplicates.top[0];
        assert_eq!(set.files.len(), 3);
        assert_eq!(set.files[0].folder.as_deref(), Some("Photos"));
        assert_eq!(summary.large.count, 1);
        assert_eq!(summary.large.top[0].name, "video.mp4");
        assert_eq!(summary.unused.count, 1);
        assert_eq!(summary.unused.top[0].name, "IMG_1 (1).jpg");
    }

    #[test]
    fn rate_limits_are_retried_and_expired_sign_in_is_refreshed() {
        let connection = database();
        let mut source = FakeSource::new(vec![
            Err(DriveError::Retryable {
                status: 403,
                message: "User rate limit exceeded.".to_string(),
                retry_after: None,
            }),
            Err(DriveError::Unauthorized),
            page(vec![file("a", "a.txt", 1, None, RECENT)], None),
        ]);
        let waits = Cell::new(0);
        let sleep = |_: Duration, _: &AtomicBool| waits.set(waits.get() + 1);
        let cancel = AtomicBool::new(false);
        let progress = Mutex::new(None);
        let outcome = run_scan(&connection, &mut source, &cancel, &progress, &sleep).unwrap();
        assert!(matches!(outcome, ScanOutcome::Completed { files: 1, .. }));
        assert_eq!(waits.get(), 1);
        assert_eq!(source.refreshes, 1);
        assert_eq!(
            progress.lock().unwrap().as_ref().unwrap().waiting_seconds,
            None
        );
    }

    #[test]
    fn retry_after_from_google_sets_the_wait() {
        let connection = database();
        let limited = |seconds| {
            Err(DriveError::Retryable {
                status: 429,
                message: "Rate limit".to_string(),
                retry_after: Some(seconds),
            })
        };
        let mut source = FakeSource::new(vec![
            limited(7),
            limited(100_000),
            page(vec![file("a", "a.txt", 1, None, RECENT)], None),
        ]);
        let waits = std::cell::RefCell::new(Vec::new());
        let sleep = |duration: Duration, _: &AtomicBool| waits.borrow_mut().push(duration);
        let cancel = AtomicBool::new(false);
        let progress = Mutex::new(None);
        run_scan(&connection, &mut source, &cancel, &progress, &sleep).unwrap();
        assert_eq!(
            *waits.borrow(),
            vec![
                Duration::from_secs(7),
                Duration::from_secs(MAX_RETRY_AFTER_SECS)
            ]
        );
    }

    #[test]
    fn a_scan_without_drive_access_records_its_code() {
        let connection = database();
        let mut source = FakeSource::new(vec![Err(DriveError::MissingScope)]);
        assert!(run(&connection, &mut source, &AtomicBool::new(false)).is_err());
        let latest = latest_run(&connection).unwrap().unwrap();
        assert_eq!(latest.status, "failed");
        assert_eq!(latest.error_code.as_deref(), Some("missing_scope"));
    }

    #[test]
    fn gives_up_after_too_many_retries() {
        let connection = database();
        let busy = || {
            Err(DriveError::Retryable {
                status: 503,
                message: "busy".to_string(),
                retry_after: None,
            })
        };
        let mut source = FakeSource::new((0..=MAX_RETRIES).map(|_| busy()).collect());
        let cancel = AtomicBool::new(false);
        assert!(matches!(
            run(&connection, &mut source, &cancel),
            Err(ScanError::Drive(DriveError::Retryable { status: 503, .. }))
        ));
        assert_eq!(latest_run(&connection).unwrap().unwrap().status, "failed");
    }

    #[test]
    fn a_failed_rescan_keeps_the_previous_results() {
        let connection = database();
        let cancel = AtomicBool::new(false);
        let mut first = FakeSource::new(vec![page(
            vec![file("a", "keep.txt", 1, None, RECENT)],
            None,
        )]);
        run(&connection, &mut first, &cancel).unwrap();

        let mut second = FakeSource::new(vec![
            page(vec![file("b", "partial.txt", 1, None, RECENT)], Some("t2")),
            Err(DriveError::Fatal {
                status: 403,
                message: "Google Drive API is disabled".to_string(),
            }),
        ]);
        let error = run(&connection, &mut second, &cancel).unwrap_err();
        assert!(error.to_string().contains("disabled"));

        let latest = latest_run(&connection).unwrap().unwrap();
        assert_eq!(latest.status, "failed");
        assert!(latest.error_message.unwrap().contains("disabled"));
        let summary = summary(&connection, NOW).unwrap().unwrap();
        assert_eq!(summary.files, 1);
        let names: i64 = connection
            .query_row(
                "SELECT COUNT(*) FROM files WHERE name = 'partial.txt'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(names, 0);
    }

    #[test]
    fn a_completed_rescan_replaces_the_previous_results() {
        let connection = database();
        let cancel = AtomicBool::new(false);
        let mut first = FakeSource::new(vec![page(
            vec![file("a", "old.txt", 1, None, RECENT)],
            None,
        )]);
        run(&connection, &mut first, &cancel).unwrap();
        let mut second = FakeSource::new(vec![page(
            vec![file("b", "new.txt", 2, None, RECENT)],
            None,
        )]);
        run(&connection, &mut second, &cancel).unwrap();
        let total: i64 = connection
            .query_row("SELECT COUNT(*) FROM files", [], |row| row.get(0))
            .unwrap();
        assert_eq!(total, 1);
        assert_eq!(summary(&connection, NOW).unwrap().unwrap().total_bytes, 2);
    }

    #[test]
    fn cancelling_stops_between_pages_and_keeps_old_results() {
        static CANCEL: AtomicBool = AtomicBool::new(false);
        let connection = database();
        let mut first = FakeSource::new(vec![page(
            vec![file("a", "keep.txt", 1, None, RECENT)],
            None,
        )]);
        run(&connection, &mut first, &CANCEL).unwrap();

        let mut second = FakeSource::new(vec![
            page(vec![file("b", "one.txt", 1, None, RECENT)], Some("t2")),
            page(vec![file("c", "two.txt", 1, None, RECENT)], Some("t3")),
        ]);
        second.cancel_after_pages = Some((0, &CANCEL));
        assert_eq!(
            run(&connection, &mut second, &CANCEL).unwrap(),
            ScanOutcome::Cancelled
        );
        assert_eq!(second.page_tokens_seen.len(), 1);
        assert_eq!(
            latest_run(&connection).unwrap().unwrap().status,
            "cancelled"
        );
        assert_eq!(summary(&connection, NOW).unwrap().unwrap().files, 1);
    }

    #[test]
    fn a_page_that_arrives_after_cancel_is_not_saved() {
        // Disconnecting erases the data while a Drive request may still be
        // out. The last page coming back after that must not complete the
        // scan and leave its files behind.
        static CANCEL: AtomicBool = AtomicBool::new(false);
        let connection = database();
        let mut source = FakeSource::new(vec![page(
            vec![file("late", "late.txt", 1, None, RECENT)],
            None,
        )]);
        source.cancel_after_pages = Some((0, &CANCEL));
        assert_eq!(
            run(&connection, &mut source, &CANCEL).unwrap(),
            ScanOutcome::Cancelled
        );
        let files: i64 = connection
            .query_row("SELECT COUNT(*) FROM files", [], |row| row.get(0))
            .unwrap();
        assert_eq!(files, 0);
        assert_eq!(
            latest_run(&connection).unwrap().unwrap().status,
            "cancelled"
        );
    }

    #[test]
    fn interrupted_scans_are_cleaned_up_on_start() {
        let connection = database();
        let scan_id = begin_run(&connection).unwrap();
        save_page(
            &connection,
            scan_id,
            &FilePage {
                files: vec![file("a", "half.txt", 1, None, RECENT)],
                next_page_token: None,
            },
        )
        .unwrap();
        recover_interrupted(&connection).unwrap();
        let run = latest_run(&connection).unwrap().unwrap();
        assert_eq!(run.status, "failed");
        let left: i64 = connection
            .query_row("SELECT COUNT(*) FROM files", [], |row| row.get(0))
            .unwrap();
        assert_eq!(left, 0);
        assert!(summary(&connection, NOW).unwrap().is_none());
    }

    #[test]
    fn clear_all_removes_every_scan() {
        let connection = database();
        let cancel = AtomicBool::new(false);
        let mut source =
            FakeSource::new(vec![page(vec![file("a", "a.txt", 1, None, RECENT)], None)]);
        run(&connection, &mut source, &cancel).unwrap();
        clear_all(&connection).unwrap();
        assert!(latest_run(&connection).unwrap().is_none());
    }
}
