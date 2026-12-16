//! Google Drive API calls.
//!
//! The scan only makes GET requests for file details (metadata) and storage
//! usage. The only changes Tidy can make are `trash_file`, which moves a
//! single file to Drive's trash, where Google keeps it for 30 days, and
//! `restore_file`, which takes one back out. Nothing here deletes a file for
//! good, empties the trash, or downloads file contents.

use std::time::Duration;

use reqwest::blocking::Client;
use serde::Deserialize;

const FILES_ENDPOINT: &str = "https://www.googleapis.com/drive/v3/files";
const ABOUT_ENDPOINT: &str = "https://www.googleapis.com/drive/v3/about";
const HTTP_TIMEOUT: Duration = Duration::from_secs(60);
/// The largest page Drive allows for files.list.
const PAGE_SIZE: &str = "1000";
/// Only files the user owns count against their storage and can be cleaned
/// up by them, so the scan leaves out files others shared with them.
const FILES_QUERY: &str = "trashed = false and 'me' in owners";
const FILE_FIELDS: &str = "nextPageToken,files(id,name,mimeType,size,\
quotaBytesUsed,md5Checksum,createdTime,modifiedTime,viewedByMeTime,parents,ownedByMe,shared)";

/// The details read again just before a file is moved to the trash, to make
/// sure it is still the file the scan saw.
const CHECK_FIELDS: &str = "id,name,mimeType,ownedByMe,trashed,md5Checksum,size,modifiedTime";

pub const FOLDER_MIME_TYPE: &str = "application/vnd.google-apps.folder";

/// The longest wait Tidy honours from a Retry-After header, so a bad value
/// cannot stall a scan for hours.
pub const MAX_RETRY_AFTER_SECS: u64 = 120;

/// How many times one request is retried after a rate limit or a server
/// error before the scan gives up.
pub const MAX_RETRIES: u32 = 6;

#[derive(Debug, Clone, PartialEq)]
pub struct DriveFile {
    pub id: String,
    pub name: String,
    pub mime_type: String,
    pub size: Option<i64>,
    pub quota_bytes: Option<i64>,
    pub md5: Option<String>,
    pub created_time: Option<String>,
    pub modified_time: Option<String>,
    pub viewed_by_me_time: Option<String>,
    pub parents: Vec<String>,
    pub owned_by_me: bool,
    pub shared: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct FilePage {
    pub files: Vec<DriveFile>,
    pub next_page_token: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct StorageQuota {
    /// None when the account has unlimited storage.
    pub limit: Option<i64>,
    pub usage: Option<i64>,
    pub usage_in_drive: Option<i64>,
    pub usage_in_trash: Option<i64>,
}

/// A file as Drive describes it right now.
#[derive(Debug, Clone, PartialEq)]
pub struct RemoteFile {
    pub id: String,
    pub mime_type: String,
    pub owned_by_me: bool,
    pub trashed: bool,
    pub md5: Option<String>,
    pub size: Option<i64>,
    pub modified_time: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum DriveError {
    /// The access token was rejected; a fresh one may work.
    Unauthorized,
    /// Too many requests or a temporary server problem; worth retrying.
    Retryable {
        status: u16,
        message: String,
        /// Seconds from the Retry-After header, when Google sent one.
        retry_after: Option<u64>,
    },
    /// Anything else, such as the Drive API being turned off in the Google
    /// Cloud project or a missing permission.
    Fatal {
        status: u16,
        message: String,
    },
    Network(String),
    Malformed(String),
    /// Tidy has no usable sign-in for this account.
    SignIn(String),
    /// The sign-in works but was given without Drive access, usually because
    /// the Google Drive box was left unticked on Google's consent page.
    MissingScope,
}

impl std::fmt::Display for DriveError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unauthorized => formatter.write_str("Google did not accept the sign-in"),
            Self::Retryable {
                status, message, ..
            }
            | Self::Fatal { status, message } => {
                write!(formatter, "Google Drive returned HTTP {status}: {message}")
            }
            Self::Network(message) => write!(formatter, "could not reach Google Drive: {message}"),
            Self::Malformed(message) => {
                write!(
                    formatter,
                    "Google Drive sent an unexpected reply: {message}"
                )
            }
            Self::SignIn(message) => formatter.write_str(message),
            Self::MissingScope => formatter.write_str(
                "Tidy doesn't have permission to read your Drive. Reconnect your Google \
                 account and tick the Google Drive box on Google's page.",
            ),
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawFile {
    id: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    mime_type: String,
    #[serde(default)]
    size: Option<String>,
    #[serde(default)]
    quota_bytes_used: Option<String>,
    #[serde(default)]
    md5_checksum: Option<String>,
    #[serde(default)]
    created_time: Option<String>,
    #[serde(default)]
    modified_time: Option<String>,
    #[serde(default)]
    viewed_by_me_time: Option<String>,
    #[serde(default)]
    parents: Vec<String>,
    #[serde(default = "default_true")]
    owned_by_me: bool,
    #[serde(default)]
    shared: bool,
}

fn default_true() -> bool {
    true
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawFileList {
    #[serde(default)]
    files: Vec<RawFile>,
    #[serde(default)]
    next_page_token: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawRemoteFile {
    id: String,
    #[serde(default)]
    mime_type: String,
    #[serde(default)]
    owned_by_me: bool,
    #[serde(default)]
    trashed: bool,
    #[serde(default)]
    md5_checksum: Option<String>,
    #[serde(default)]
    size: Option<String>,
    #[serde(default)]
    modified_time: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawAbout {
    #[serde(default)]
    storage_quota: Option<RawQuota>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawQuota {
    #[serde(default)]
    limit: Option<String>,
    #[serde(default)]
    usage: Option<String>,
    #[serde(default)]
    usage_in_drive: Option<String>,
    #[serde(default)]
    usage_in_drive_trash: Option<String>,
}

#[derive(Deserialize)]
struct RawErrorBody {
    error: RawError,
}

#[derive(Deserialize)]
struct RawError {
    #[serde(default)]
    message: String,
    #[serde(default)]
    errors: Vec<RawErrorDetail>,
}

#[derive(Deserialize)]
struct RawErrorDetail {
    #[serde(default)]
    reason: String,
}

/// Drive sends 64-bit numbers as strings.
fn parse_number(value: Option<String>) -> Option<i64> {
    value.and_then(|value| value.parse::<i64>().ok())
}

fn non_empty(value: Option<String>) -> Option<String> {
    value.filter(|value| !value.is_empty())
}

pub fn parse_file_page(body: &[u8]) -> Result<FilePage, DriveError> {
    let raw: RawFileList =
        serde_json::from_slice(body).map_err(|error| DriveError::Malformed(error.to_string()))?;
    let files = raw
        .files
        .into_iter()
        .filter(|file| !file.id.is_empty())
        .map(|file| DriveFile {
            id: file.id,
            name: file.name,
            mime_type: file.mime_type,
            size: parse_number(file.size),
            quota_bytes: parse_number(file.quota_bytes_used),
            md5: non_empty(file.md5_checksum),
            created_time: file.created_time,
            modified_time: file.modified_time,
            viewed_by_me_time: file.viewed_by_me_time,
            parents: file.parents,
            owned_by_me: file.owned_by_me,
            shared: file.shared,
        })
        .collect();
    Ok(FilePage {
        files,
        next_page_token: non_empty(raw.next_page_token),
    })
}

pub fn parse_remote_file(body: &[u8]) -> Result<RemoteFile, DriveError> {
    let raw: RawRemoteFile =
        serde_json::from_slice(body).map_err(|error| DriveError::Malformed(error.to_string()))?;
    Ok(RemoteFile {
        id: raw.id,
        mime_type: raw.mime_type,
        owned_by_me: raw.owned_by_me,
        trashed: raw.trashed,
        md5: non_empty(raw.md5_checksum),
        size: parse_number(raw.size),
        modified_time: raw.modified_time,
    })
}

/// Drive file ids are letters, digits, '-' and '_'. Anything else is refused
/// before it goes into a URL.
pub fn is_valid_file_id(file_id: &str) -> bool {
    !file_id.is_empty()
        && file_id.len() <= 200
        && file_id
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || matches!(character, '-' | '_'))
}

fn file_url(file_id: &str) -> Result<String, DriveError> {
    if is_valid_file_id(file_id) {
        Ok(format!("{FILES_ENDPOINT}/{file_id}"))
    } else {
        Err(DriveError::Malformed("not a Drive file id".to_string()))
    }
}

pub fn parse_storage_quota(body: &[u8]) -> Result<StorageQuota, DriveError> {
    let raw: RawAbout =
        serde_json::from_slice(body).map_err(|error| DriveError::Malformed(error.to_string()))?;
    let quota = match raw.storage_quota {
        Some(quota) => quota,
        None => return Ok(StorageQuota::default()),
    };
    Ok(StorageQuota {
        limit: parse_number(quota.limit),
        usage: parse_number(quota.usage),
        usage_in_drive: parse_number(quota.usage_in_drive),
        usage_in_trash: parse_number(quota.usage_in_drive_trash),
    })
}

/// Sorts an error reply into retry, refresh-and-retry, or stop.
pub fn classify_error(status: u16, body: &str) -> DriveError {
    let parsed = serde_json::from_str::<RawErrorBody>(body).ok();
    let reasons: Vec<String> = parsed
        .as_ref()
        .map(|body| {
            body.error
                .errors
                .iter()
                .map(|detail| detail.reason.clone())
                .collect()
        })
        .unwrap_or_default();
    let message = parsed
        .map(|body| clean_message(&body.error.message))
        .filter(|message| !message.is_empty())
        .unwrap_or_else(|| format!("HTTP {status}"));

    let missing_scope = reasons
        .iter()
        .any(|reason| reason == "insufficientPermissions")
        || message.contains("insufficient authentication scopes");
    let rate_limited = reasons.iter().any(|reason| {
        matches!(
            reason.as_str(),
            "userRateLimitExceeded" | "rateLimitExceeded"
        )
    });

    match status {
        401 => DriveError::Unauthorized,
        429 | 500 | 502 | 503 | 504 => DriveError::Retryable {
            status,
            message,
            retry_after: None,
        },
        403 if rate_limited => DriveError::Retryable {
            status,
            message,
            retry_after: None,
        },
        403 if missing_scope => DriveError::MissingScope,
        _ => DriveError::Fatal { status, message },
    }
}

fn clean_message(message: &str) -> String {
    message
        .chars()
        .filter(|character| !character.is_control())
        .take(300)
        .collect::<String>()
        .trim()
        .to_string()
}

/// Wait before retry number `attempt` (starting at 0): 1s, 2s, 4s ... up to
/// 32s, plus up to a second of jitter so parallel clients spread out.
/// Reads a Retry-After value given in seconds. The HTTP-date form is left
/// to the normal growing wait.
pub fn parse_retry_after(value: &str) -> Option<u64> {
    value.trim().parse::<u64>().ok()
}

fn with_retry_after(error: DriveError, seconds: Option<u64>) -> DriveError {
    match error {
        DriveError::Retryable {
            status, message, ..
        } => DriveError::Retryable {
            status,
            message,
            retry_after: seconds,
        },
        other => other,
    }
}

pub fn backoff_delay(attempt: u32, jitter_millis: u64) -> Duration {
    let base = 1u64 << attempt.min(5);
    Duration::from_millis(base * 1000 + jitter_millis.min(999))
}

pub struct DriveClient {
    client: Client,
}

impl Default for DriveClient {
    fn default() -> Self {
        Self::new()
    }
}

impl DriveClient {
    pub fn new() -> Self {
        let client = Client::builder()
            .timeout(HTTP_TIMEOUT)
            .build()
            .unwrap_or_else(|_| Client::new());
        Self { client }
    }

    fn get(&self, url: &str, query: &[(&str, &str)], token: &str) -> Result<Vec<u8>, DriveError> {
        let url = url::Url::parse_with_params(url, query)
            .map_err(|error| DriveError::Malformed(error.to_string()))?;
        Self::read_reply(self.client.get(url).bearer_auth(token).send())
    }

    fn read_reply(
        sent: Result<reqwest::blocking::Response, reqwest::Error>,
    ) -> Result<Vec<u8>, DriveError> {
        let response =
            sent.map_err(|error| DriveError::Network(error.without_url().to_string()))?;
        let status = response.status().as_u16();
        let retry_after = response
            .headers()
            .get(reqwest::header::RETRY_AFTER)
            .and_then(|value| value.to_str().ok())
            .and_then(parse_retry_after);
        let body = response
            .bytes()
            .map_err(|error| DriveError::Network(error.without_url().to_string()))?;
        if (200..300).contains(&status) {
            Ok(body.to_vec())
        } else {
            Err(with_retry_after(
                classify_error(status, &String::from_utf8_lossy(&body)),
                retry_after,
            ))
        }
    }

    pub fn list_files(
        &self,
        token: &str,
        page_token: Option<&str>,
    ) -> Result<FilePage, DriveError> {
        let mut query = vec![
            ("pageSize", PAGE_SIZE),
            ("q", FILES_QUERY),
            ("spaces", "drive"),
            ("corpora", "user"),
            ("fields", FILE_FIELDS),
        ];
        if let Some(page_token) = page_token {
            query.push(("pageToken", page_token));
        }
        parse_file_page(&self.get(FILES_ENDPOINT, &query, token)?)
    }

    pub fn storage_quota(&self, token: &str) -> Result<StorageQuota, DriveError> {
        parse_storage_quota(&self.get(ABOUT_ENDPOINT, &[("fields", "storageQuota")], token)?)
    }

    /// Reads one file's current details.
    pub fn file_state(&self, token: &str, file_id: &str) -> Result<RemoteFile, DriveError> {
        parse_remote_file(&self.get(&file_url(file_id)?, &[("fields", CHECK_FIELDS)], token)?)
    }

    /// Moves one file to Drive's trash. The request body is fixed: it can only
    /// set `trashed` to true, never delete the file for good.
    pub fn trash_file(&self, token: &str, file_id: &str) -> Result<RemoteFile, DriveError> {
        self.set_trashed(token, file_id, r#"{"trashed":true}"#)
    }

    /// Takes one file out of Drive's trash, back to where it was. The request
    /// body is fixed: it can only set `trashed` to false.
    pub fn restore_file(&self, token: &str, file_id: &str) -> Result<RemoteFile, DriveError> {
        self.set_trashed(token, file_id, r#"{"trashed":false}"#)
    }

    fn set_trashed(
        &self,
        token: &str,
        file_id: &str,
        body: &'static str,
    ) -> Result<RemoteFile, DriveError> {
        let url = url::Url::parse_with_params(&file_url(file_id)?, &[("fields", CHECK_FIELDS)])
            .map_err(|error| DriveError::Malformed(error.to_string()))?;
        let sent = self
            .client
            .patch(url)
            .bearer_auth(token)
            .header(reqwest::header::CONTENT_TYPE, "application/json")
            .body(body)
            .send();
        parse_remote_file(&Self::read_reply(sent)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_a_files_page() {
        let body = br#"{
            "nextPageToken": "next-1",
            "files": [
                {"id": "a", "name": "Photo.jpg", "mimeType": "image/jpeg",
                 "size": "2048", "quotaBytesUsed": "2048", "md5Checksum": "abc",
                 "createdTime": "2020-01-01T00:00:00.000Z",
                 "modifiedTime": "2020-01-02T00:00:00.000Z",
                 "viewedByMeTime": "2021-01-01T00:00:00.000Z",
                 "parents": ["root-folder"], "ownedByMe": true, "shared": false},
                {"id": "b", "name": "Notes", "mimeType": "application/vnd.google-apps.document",
                 "quotaBytesUsed": "0"},
                {"id": "", "name": "no id"}
            ]
        }"#;
        let page = parse_file_page(body).expect("page parses");
        assert_eq!(page.next_page_token.as_deref(), Some("next-1"));
        assert_eq!(page.files.len(), 2);
        let photo = &page.files[0];
        assert_eq!(photo.size, Some(2048));
        assert_eq!(photo.quota_bytes, Some(2048));
        assert_eq!(photo.md5.as_deref(), Some("abc"));
        assert_eq!(photo.parents, vec!["root-folder".to_string()]);
        let doc = &page.files[1];
        assert_eq!(doc.size, None);
        assert_eq!(doc.md5, None);
        assert!(doc.owned_by_me);
    }

    #[test]
    fn last_page_has_no_token() {
        let page = parse_file_page(br#"{"files": [], "nextPageToken": ""}"#).unwrap();
        assert!(page.next_page_token.is_none());
        assert!(page.files.is_empty());
    }

    #[test]
    fn parses_storage_quota_with_and_without_limit() {
        let quota = parse_storage_quota(
            br#"{"storageQuota": {"limit": "16106127360", "usage": "100",
                "usageInDrive": "80", "usageInDriveTrash": "5"}}"#,
        )
        .unwrap();
        assert_eq!(quota.limit, Some(16_106_127_360));
        assert_eq!(quota.usage_in_trash, Some(5));
        let unlimited = parse_storage_quota(br#"{"storageQuota": {"usage": "1"}}"#).unwrap();
        assert_eq!(unlimited.limit, None);
    }

    #[test]
    fn rate_limits_and_server_errors_are_retried() {
        let rate = r#"{"error": {"code": 403, "message": "User rate limit exceeded.",
            "errors": [{"reason": "userRateLimitExceeded"}]}}"#;
        assert!(matches!(
            classify_error(403, rate),
            DriveError::Retryable { .. }
        ));
        assert!(matches!(
            classify_error(429, ""),
            DriveError::Retryable { .. }
        ));
        assert!(matches!(
            classify_error(503, "oops"),
            DriveError::Retryable { .. }
        ));
        assert_eq!(classify_error(401, ""), DriveError::Unauthorized);
    }

    #[test]
    fn permission_problems_stop_the_scan_with_googles_message() {
        let disabled = r#"{"error": {"code": 403,
            "message": "Google Drive API has not been used in project 1 before or it is disabled.",
            "errors": [{"reason": "accessNotConfigured"}]}}"#;
        match classify_error(403, disabled) {
            DriveError::Fatal { status, message } => {
                assert_eq!(status, 403);
                assert!(message.contains("disabled"));
            }
            other => panic!("expected fatal, got {other:?}"),
        }
        assert!(matches!(
            classify_error(404, "not json"),
            DriveError::Fatal { .. }
        ));
    }

    #[test]
    fn missing_drive_permission_has_its_own_error() {
        let body = r#"{"error": {"code": 403,
            "message": "Request had insufficient authentication scopes.",
            "errors": [{"message": "Insufficient Permission", "reason": "insufficientPermissions"}],
            "status": "PERMISSION_DENIED"}}"#;
        assert_eq!(classify_error(403, body), DriveError::MissingScope);
        assert!(DriveError::MissingScope.to_string().contains("Reconnect"));
    }

    #[test]
    fn parses_a_files_current_state() {
        let file = parse_remote_file(
            br#"{"id": "a", "mimeType": "image/jpeg", "ownedByMe": true, "trashed": true,
                "md5Checksum": "abc", "size": "12", "modifiedTime": "2020-01-02T00:00:00.000Z"}"#,
        )
        .unwrap();
        assert!(file.owned_by_me && file.trashed);
        assert_eq!(file.size, Some(12));
        assert_eq!(file.md5.as_deref(), Some("abc"));
        // A missing ownedByMe is read as not owned, so it is never trashed.
        let unknown = parse_remote_file(br#"{"id": "b"}"#).unwrap();
        assert!(!unknown.owned_by_me);
    }

    #[test]
    fn only_drive_file_ids_go_into_urls() {
        assert!(is_valid_file_id("1AbC-_9"));
        assert!(!is_valid_file_id(""));
        assert!(!is_valid_file_id("../x"));
        assert!(!is_valid_file_id("a?b"));
        assert!(file_url("a/b").is_err());
        assert_eq!(file_url("abc").unwrap(), format!("{FILES_ENDPOINT}/abc"));
    }

    #[test]
    fn backoff_grows_and_caps() {
        assert_eq!(backoff_delay(0, 0), Duration::from_secs(1));
        assert_eq!(backoff_delay(3, 250), Duration::from_millis(8250));
        assert_eq!(backoff_delay(20, 5000), Duration::from_millis(32_999));
    }

    #[test]
    fn retry_after_seconds_are_read() {
        assert_eq!(parse_retry_after("30"), Some(30));
        assert_eq!(parse_retry_after(" 5 "), Some(5));
        assert_eq!(parse_retry_after("Wed, 21 Oct 2026 07:28:00 GMT"), None);
        let error = with_retry_after(classify_error(429, ""), Some(12));
        assert!(matches!(
            error,
            DriveError::Retryable {
                retry_after: Some(12),
                ..
            }
        ));
        assert_eq!(
            with_retry_after(DriveError::Unauthorized, Some(12)),
            DriveError::Unauthorized
        );
    }
}
