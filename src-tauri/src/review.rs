//! The review queue: everything the newest scan suggested, ready for the user
//! to pick from. This module only reads the local scan results.

use rusqlite::{params, Connection};

use crate::scan::{self, FileGroup, FileItem, ScanError, ScanRunInfo, FILE_ITEM_COLUMNS};

/// How many large or unused files the queue lists at most.
pub const LIST_LIMIT: i64 = 2000;
/// How many duplicate sets the queue lists at most, biggest first.
pub const SET_LIMIT: i64 = 1000;

#[derive(Clone, Debug, PartialEq, serde::Serialize)]
pub struct ReviewSet {
    pub size: i64,
    pub copies: i64,
    pub wasted_bytes: i64,
    /// The copy Tidy suggests keeping. It is never picked for the trash by
    /// default.
    pub keep_id: String,
    pub files: Vec<FileItem>,
}

#[derive(Clone, Debug, PartialEq, serde::Serialize)]
pub struct ReviewQueue {
    pub scan: ScanRunInfo,
    pub duplicate_sets: i64,
    pub duplicates: Vec<ReviewSet>,
    pub large: FileGroup,
    pub unused: FileGroup,
    pub large_threshold_bytes: i64,
}

/// Lists the newest completed scan's suggestions, or None before any scan.
pub fn queue(connection: &Connection, now: &str) -> Result<Option<ReviewQueue>, ScanError> {
    let scan = match scan::latest_completed(connection)? {
        Some(scan) => scan,
        None => return Ok(None),
    };
    let (duplicate_sets, duplicates) = duplicate_sets(connection, scan.id)?;
    Ok(Some(ReviewQueue {
        large: scan::large_files(connection, scan.id, LIST_LIMIT)?,
        unused: scan::unused_files(connection, scan.id, now, LIST_LIMIT)?,
        scan,
        duplicate_sets,
        duplicates,
        large_threshold_bytes: scan::LARGE_FILE_BYTES,
    }))
}

fn duplicate_sets(
    connection: &Connection,
    scan_id: i64,
) -> Result<(i64, Vec<ReviewSet>), ScanError> {
    let group_sql = "SELECT md5, size, COUNT(*) AS copies FROM files
         WHERE scan_id = ?1 AND md5 IS NOT NULL AND size > 0
         GROUP BY md5, size HAVING COUNT(*) > 1";
    let total: i64 = connection.query_row(
        &format!("SELECT COUNT(*) FROM ({group_sql})"),
        [scan_id],
        |row| row.get(0),
    )?;
    let groups: Vec<(String, i64, i64)> = connection
        .prepare(&format!(
            "{group_sql} ORDER BY (COUNT(*) - 1) * size DESC, md5 LIMIT {SET_LIMIT}"
        ))?
        .query_map([scan_id], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?
        .collect::<Result<_, _>>()?;
    let mut files_statement = connection.prepare(&format!(
        "SELECT {FILE_ITEM_COLUMNS} FROM files f
         WHERE f.scan_id = ?1 AND f.md5 = ?2 AND f.size = ?3
         ORDER BY f.created_time, f.name, f.id"
    ))?;
    let mut sets = Vec::with_capacity(groups.len());
    for (md5, size, copies) in groups {
        let files = files_statement
            .query_map(params![scan_id, md5, size], scan::read_item)?
            .collect::<Result<Vec<_>, _>>()?;
        let keep_id = match choose_keeper(&files) {
            Some(index) => files[index].id.clone(),
            None => continue,
        };
        sets.push(ReviewSet {
            size,
            copies,
            wasted_bytes: (copies - 1) * size,
            keep_id,
            files,
        });
    }
    Ok((total, sets))
}

/// True for names Drive and file managers give to copies, such as
/// "Report (1).pdf", "Copy of Report.pdf" or "Report - Copy.pdf".
pub fn looks_like_copy(name: &str) -> bool {
    let lower = name.trim().to_lowercase();
    let stem = match lower.rfind('.') {
        Some(dot) if dot > 0 => &lower[..dot],
        _ => lower.as_str(),
    }
    .trim_end();
    let numbered = stem
        .strip_suffix(')')
        .and_then(|rest| rest.rsplit_once('('))
        .is_some_and(|(before, digits)| {
            !digits.is_empty()
                && digits.chars().all(|character| character.is_ascii_digit())
                && (before.is_empty() || before.ends_with(' ') || before.ends_with('_'))
        });
    numbered
        || lower.starts_with("copy of ")
        || stem.ends_with(" copy")
        || stem.ends_with("- copy")
        || stem.contains(" copy ")
        || stem.ends_with(" kopyası")
        || stem.ends_with(" kopya")
}

/// Picks the copy to keep in a duplicate set: a shared copy first, since
/// other people may rely on it; then one whose name doesn't look like a copy;
/// then the most recently used; then the oldest.
pub fn choose_keeper(files: &[FileItem]) -> Option<usize> {
    let used = |file: &FileItem| file.last_used.clone().unwrap_or_default();
    let created = |file: &FileItem| file.created_time.clone().unwrap_or_else(|| "~".to_string());
    (0..files.len()).min_by(|&left, &right| {
        let (a, b) = (&files[left], &files[right]);
        b.shared
            .cmp(&a.shared)
            .then(looks_like_copy(&a.name).cmp(&looks_like_copy(&b.name)))
            .then(used(b).cmp(&used(a)))
            .then(created(a).cmp(&created(b)))
            .then(a.name.cmp(&b.name))
            .then(a.id.cmp(&b.id))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(id: &str, name: &str, used: &str, created: &str, shared: bool) -> FileItem {
        FileItem {
            id: id.to_string(),
            name: name.to_string(),
            mime_type: "image/jpeg".to_string(),
            bytes: 10,
            folder: None,
            modified_time: Some(used.to_string()),
            last_used: Some(used.to_string()),
            created_time: Some(created.to_string()),
            shared,
        }
    }

    #[test]
    fn recognises_copy_names() {
        for name in [
            "Report (1).pdf",
            "Report (12).pdf",
            "Copy of Report.pdf",
            "Report - Copy.pdf",
            "Report copy.pdf",
            "Rapor kopyası.pdf",
            "IMG_1 (2)",
        ] {
            assert!(looks_like_copy(name), "{name}");
        }
        for name in [
            "Report.pdf",
            "Copyright.txt",
            "Q(1a).pdf",
            "Room(1).pdf",
            "copywriting.docx",
        ] {
            assert!(!looks_like_copy(name), "{name}");
        }
    }

    #[test]
    fn keeps_a_shared_copy_first() {
        let files = vec![
            item("a", "Photo.jpg", "2026-01-01", "2020-01-01", false),
            item("b", "Photo (1).jpg", "2020-01-01", "2021-01-01", true),
        ];
        assert_eq!(choose_keeper(&files), Some(1));
    }

    #[test]
    fn keeps_the_original_name_over_a_copy_name() {
        let files = vec![
            item("a", "Photo (1).jpg", "2026-06-01", "2021-01-01", false),
            item("b", "Photo.jpg", "2022-01-01", "2020-01-01", false),
        ];
        assert_eq!(choose_keeper(&files), Some(1));
    }

    #[test]
    fn keeps_the_most_recently_used_then_the_oldest() {
        let files = vec![
            item("a", "A.jpg", "2022-01-01", "2020-01-01", false),
            item("b", "B.jpg", "2025-01-01", "2021-01-01", false),
        ];
        assert_eq!(choose_keeper(&files), Some(1));
        let tie = vec![
            item("a", "A.jpg", "2022-01-01", "2021-01-01", false),
            item("b", "B.jpg", "2022-01-01", "2020-01-01", false),
        ];
        assert_eq!(choose_keeper(&tie), Some(1));
        assert_eq!(choose_keeper(&[]), None);
    }
}
