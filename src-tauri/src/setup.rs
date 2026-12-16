//! Helpers for the in-app Google client setup wizard: fixed Cloud Console
//! pages, reading the downloaded client file and finding it in Downloads.

use std::fs;
use std::path::{Path, PathBuf};

/// A downloaded client_secret.json is well under 1 KiB; anything far larger
/// is not the file we want.
const MAX_CLIENT_FILE_BYTES: u64 = 64 * 1024;

/// The Cloud Console pages the wizard links to. The frontend can only pick
/// one of these, never pass its own address.
#[derive(Clone, Copy, Debug, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SetupPage {
    CreateProject,
    EnableDriveApi,
    ConsentScreen,
    Audience,
    CreateClient,
}

impl SetupPage {
    pub fn url(self) -> &'static str {
        match self {
            SetupPage::CreateProject => "https://console.cloud.google.com/projectcreate",
            SetupPage::EnableDriveApi => {
                "https://console.cloud.google.com/apis/library/drive.googleapis.com"
            }
            SetupPage::ConsentScreen => "https://console.cloud.google.com/auth/branding",
            SetupPage::Audience => "https://console.cloud.google.com/auth/audience",
            SetupPage::CreateClient => "https://console.cloud.google.com/auth/clients/create",
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct ClientCredentials {
    pub client_id: String,
    pub client_secret: String,
}

#[derive(Debug, PartialEq, Eq)]
pub enum ClientFileError {
    NotJson,
    WebClient,
    Incomplete,
    NotAJsonFile,
    TooLarge,
    Unreadable,
}

impl ClientFileError {
    pub fn message(&self) -> &'static str {
        match self {
            ClientFileError::NotJson => {
                "That isn't a Google client file. Use the JSON you downloaded after creating the client."
            }
            ClientFileError::WebClient => {
                "This client is a Web application. Create a new client and choose Desktop app as the application type."
            }
            ClientFileError::Incomplete => {
                "The client file is missing its client ID or secret. Download it again from Google Cloud."
            }
            ClientFileError::NotAJsonFile => "Choose the .json file you downloaded from Google Cloud.",
            ClientFileError::TooLarge => {
                "That file is too large to be a Google client file. Choose the client_secret .json file."
            }
            ClientFileError::Unreadable => "Tidy couldn't read that file. Try choosing it again.",
        }
    }
}

#[derive(serde::Deserialize)]
struct ClientFile {
    installed: Option<ClientSection>,
    web: Option<ClientSection>,
}

#[derive(serde::Deserialize)]
struct ClientSection {
    client_id: Option<String>,
    client_secret: Option<String>,
}

/// Parses a downloaded client file. Only Desktop app ("installed") clients
/// work with Tidy's loopback sign-in, so a Web client gets its own message.
pub fn parse_client_json(text: &str) -> Result<ClientCredentials, ClientFileError> {
    let file: ClientFile = serde_json::from_str(text).map_err(|_| ClientFileError::NotJson)?;
    let section = match (file.installed, file.web) {
        (Some(section), _) => section,
        (None, Some(_)) => return Err(ClientFileError::WebClient),
        (None, None) => return Err(ClientFileError::NotJson),
    };
    let client_id = section.client_id.unwrap_or_default().trim().to_string();
    let client_secret = section.client_secret.unwrap_or_default().trim().to_string();
    if client_id.len() < 5 || client_secret.is_empty() {
        return Err(ClientFileError::Incomplete);
    }
    Ok(ClientCredentials {
        client_id,
        client_secret,
    })
}

pub fn read_client_file(path: &Path) -> Result<ClientCredentials, ClientFileError> {
    let is_json = path
        .extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| extension.eq_ignore_ascii_case("json"));
    if !is_json {
        return Err(ClientFileError::NotAJsonFile);
    }
    let metadata = fs::metadata(path).map_err(|_| ClientFileError::Unreadable)?;
    if !metadata.is_file() {
        return Err(ClientFileError::Unreadable);
    }
    if metadata.len() > MAX_CLIENT_FILE_BYTES {
        return Err(ClientFileError::TooLarge);
    }
    let text = fs::read_to_string(path).map_err(|_| ClientFileError::Unreadable)?;
    parse_client_json(&text)
}

fn looks_like_client_file(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    name.starts_with("client_secret") && name.ends_with(".json")
}

/// Returns the newest client_secret*.json directly inside `dir` that parses
/// as a Desktop client, if any.
pub fn find_client_file(dir: &Path) -> Option<PathBuf> {
    let entries = fs::read_dir(dir).ok()?;
    let mut candidates: Vec<(std::time::SystemTime, PathBuf)> = entries
        .filter_map(Result::ok)
        .filter(|entry| {
            entry
                .file_name()
                .to_str()
                .is_some_and(looks_like_client_file)
        })
        .filter_map(|entry| {
            let metadata = entry.metadata().ok()?;
            if !metadata.is_file() || metadata.len() > MAX_CLIENT_FILE_BYTES {
                return None;
            }
            Some((metadata.modified().ok()?, entry.path()))
        })
        .collect();
    candidates.sort_by_key(|(modified, _)| std::cmp::Reverse(*modified));
    candidates
        .into_iter()
        .map(|(_, path)| path)
        .find(|path| read_client_file(path).is_ok())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, SystemTime};

    const DESKTOP: &str = r#"{"installed":{"client_id":"123-abc.apps.googleusercontent.com","client_secret":"GOCSPX-secret","redirect_uris":["http://localhost"]}}"#;
    const WEB: &str = r#"{"web":{"client_id":"123-abc.apps.googleusercontent.com","client_secret":"GOCSPX-secret"}}"#;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("tidy-setup-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn parses_desktop_client() {
        let parsed = parse_client_json(DESKTOP).unwrap();
        assert_eq!(parsed.client_id, "123-abc.apps.googleusercontent.com");
        assert_eq!(parsed.client_secret, "GOCSPX-secret");
    }

    #[test]
    fn rejects_web_and_broken_files() {
        assert_eq!(parse_client_json(WEB), Err(ClientFileError::WebClient));
        assert_eq!(parse_client_json("not json"), Err(ClientFileError::NotJson));
        assert_eq!(parse_client_json("{}"), Err(ClientFileError::NotJson));
        assert_eq!(
            parse_client_json(r#"{"installed":{"client_id":"123-abc"}}"#),
            Err(ClientFileError::Incomplete)
        );
    }

    #[test]
    fn read_client_file_checks_extension_and_size() {
        let dir = temp_dir("read");
        let text_file = dir.join("client_secret.txt");
        fs::write(&text_file, DESKTOP).unwrap();
        assert_eq!(
            read_client_file(&text_file),
            Err(ClientFileError::NotAJsonFile)
        );

        let big_file = dir.join("big.json");
        fs::write(&big_file, vec![b' '; (MAX_CLIENT_FILE_BYTES + 1) as usize]).unwrap();
        assert_eq!(read_client_file(&big_file), Err(ClientFileError::TooLarge));

        let good_file = dir.join("client_secret_1.json");
        fs::write(&good_file, DESKTOP).unwrap();
        assert!(read_client_file(&good_file).is_ok());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn finds_newest_valid_client_file() {
        let dir = temp_dir("find");
        assert_eq!(find_client_file(&dir), None);

        let older = dir.join("client_secret_old.apps.googleusercontent.com.json");
        let newer = dir.join("client_secret_new.apps.googleusercontent.com.json");
        let web = dir.join("client_secret_web.json");
        let unrelated = dir.join("notes.json");
        fs::write(&older, DESKTOP).unwrap();
        fs::write(&newer, DESKTOP).unwrap();
        fs::write(&web, WEB).unwrap();
        fs::write(&unrelated, DESKTOP).unwrap();

        let now = SystemTime::now();
        let set_time = |path: &Path, age: u64| {
            let file = fs::File::options().write(true).open(path).unwrap();
            file.set_modified(now - Duration::from_secs(age)).unwrap();
        };
        set_time(&older, 300);
        set_time(&newer, 60);
        // The newest file is a Web client, so it is skipped.
        set_time(&web, 1);
        set_time(&unrelated, 0);

        assert_eq!(find_client_file(&dir), Some(newer));
        fs::remove_dir_all(&dir).unwrap();
    }
}
