mod database;
mod drive;
mod keychain;
mod oauth;
mod scan;
mod setup;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tauri::{AppHandle, Manager, State};

use database::{AccountRecord, AccountState};
use oauth::{OAuthError, OAUTH_SERVICE};

pub struct AuthState {
    // One flag per sign-in attempt. Starting a new attempt cancels the old
    // one, so an abandoned browser tab cannot finish a stale flow later.
    cancel: Mutex<Arc<AtomicBool>>,
    access_token: Mutex<Option<AccessTokenEntry>>,
}

struct AccessTokenEntry {
    // The access token is held only in memory and read by the Drive scan;
    // nothing here stores or returns it to the frontend.
    token: String,
    expires_at: Instant,
}

/// The one Drive scan that can run at a time.
pub struct ScanState {
    cancel: Mutex<Arc<AtomicBool>>,
    running: Arc<AtomicBool>,
    progress: Arc<Mutex<Option<scan::LiveProgress>>>,
}

#[derive(serde::Serialize)]
struct ScanProgressView {
    running: bool,
    progress: Option<scan::LiveProgress>,
    latest: Option<scan::ScanRunInfo>,
}

#[derive(serde::Serialize)]
struct HealthStatus {
    app: &'static str,
    database: database::DatabaseStatus,
}

#[derive(serde::Serialize)]
#[serde(rename_all = "snake_case")]
enum ConnectionState {
    NoAccount,
    Disconnected,
    Connected,
}

#[derive(serde::Serialize)]
#[serde(rename_all = "snake_case")]
enum AuthenticationStatus {
    Idle,
    Connected,
    TemporarilyUnavailable,
    ReauthenticationRequired,
}

/// Where the Google client Tidy signs in with comes from.
#[derive(serde::Serialize, Clone, Copy, PartialEq, Eq, Debug)]
#[serde(rename_all = "snake_case")]
enum OauthSource {
    /// The user's own client from the setup wizard.
    Custom,
    /// The default client baked in at build time.
    Builtin,
    None,
}

#[derive(serde::Serialize)]
struct ConnectionStatus {
    oauth_configured: bool,
    oauth_source: OauthSource,
    builtin_client_available: bool,
    state: ConnectionState,
    account: Option<AccountRecord>,
    authentication: AuthenticationStatus,
    auth_message: Option<String>,
}

pub(crate) enum TokenStatus {
    Ready,
    RequiresReauthentication(String),
    TemporarilyUnavailable(String),
}

#[derive(serde::Serialize)]
struct DisconnectOutcome {
    revoked: bool,
    keychain_cleared: bool,
}

#[tauri::command]
fn health_check(app: AppHandle) -> Result<HealthStatus, String> {
    let data_dir = app
        .path()
        .app_data_dir()
        .map_err(|error| error.to_string())?;
    let database = database::initialize(&data_dir)?;

    Ok(HealthStatus {
        app: "ok",
        database,
    })
}

// Refreshing the access token talks to Google and the keychain. A sync
// command runs on the main thread and would freeze the window meanwhile, so
// the work runs on a blocking worker instead.
#[tauri::command]
async fn get_connection_status(app: AppHandle) -> Result<ConnectionStatus, String> {
    tauri::async_runtime::spawn_blocking(move || connection_status(&app))
        .await
        .map_err(|error| format!("status check failed: {error}"))?
}

fn connection_status(app: &AppHandle) -> Result<ConnectionStatus, String> {
    let data_dir = app
        .path()
        .app_data_dir()
        .map_err(|error| error.to_string())?;
    let oauth_source = effective_oauth_config(&data_dir)?
        .map(|(_, source)| source)
        .unwrap_or(OauthSource::None);
    let mut auth_message: Option<String> = None;

    let (state, account, authentication) = match database::get_account_state(&data_dir)? {
        AccountState::NoAccount => (ConnectionState::NoAccount, None, AuthenticationStatus::Idle),
        AccountState::Disconnected(record) => {
            let authentication = if record.auth_state == "reauthentication_required" {
                auth_message = record.auth_message.clone();
                AuthenticationStatus::ReauthenticationRequired
            } else {
                AuthenticationStatus::Idle
            };
            (ConnectionState::Disconnected, Some(record), authentication)
        }
        AccountState::Connected(record) => match access_token(app)? {
            TokenStatus::Ready => (
                ConnectionState::Connected,
                Some(record),
                AuthenticationStatus::Connected,
            ),
            TokenStatus::RequiresReauthentication(message) => {
                // Missing or rejected credentials cannot authenticate Drive calls.
                // Mark the account disconnected now; keep the record so the UI can
                // explain what happened.
                database::mark_account_reauthentication_required(&data_dir, &message)?;
                auth_message = Some(message);
                (
                    ConnectionState::Disconnected,
                    Some(record),
                    AuthenticationStatus::ReauthenticationRequired,
                )
            }
            TokenStatus::TemporarilyUnavailable(message) => {
                auth_message = Some(message);
                (
                    ConnectionState::Connected,
                    Some(record),
                    AuthenticationStatus::TemporarilyUnavailable,
                )
            }
        },
    };

    Ok(ConnectionStatus {
        oauth_configured: oauth_source != OauthSource::None,
        oauth_source,
        builtin_client_available: builtin_oauth_config().is_some(),
        state,
        account,
        authentication,
        auth_message,
    })
}

#[tauri::command]
fn save_oauth_configuration(
    app: AppHandle,
    client_id: String,
    client_secret: String,
) -> Result<(), String> {
    let client_id = client_id.trim();
    let client_secret = client_secret.trim();
    if client_id.len() < 5 || client_secret.is_empty() {
        return Err("The provided OAuth client details are incomplete.".to_string());
    }
    store_client_credentials(&app, client_id, client_secret)
}

fn store_client_credentials(
    app: &AppHandle,
    client_id: &str,
    client_secret: &str,
) -> Result<(), String> {
    let data_dir = app
        .path()
        .app_data_dir()
        .map_err(|error| error.to_string())?;
    database::save_oauth_config(&data_dir, client_id, client_secret)
}

/// The default client baked in at build time, if any. See build.rs.
fn builtin_oauth_config() -> Option<oauth::OauthConfig> {
    builtin_from(
        option_env!("TIDY_BUILTIN_CLIENT_ID"),
        option_env!("TIDY_BUILTIN_CLIENT_SECRET"),
    )
}

fn builtin_from(
    client_id: Option<&str>,
    client_secret: Option<&str>,
) -> Option<oauth::OauthConfig> {
    match (client_id, client_secret) {
        (Some(client_id), Some(client_secret))
            if !client_id.is_empty() && !client_secret.is_empty() =>
        {
            Some(oauth::OauthConfig {
                client_id: client_id.to_string(),
                client_secret: client_secret.to_string(),
            })
        }
        _ => None,
    }
}

/// A client the user set up themselves wins over the built-in one.
fn effective_oauth_config(
    data_dir: &std::path::Path,
) -> Result<Option<(oauth::OauthConfig, OauthSource)>, String> {
    if let Some(config) = database::get_oauth_config(data_dir)? {
        return Ok(Some((config, OauthSource::Custom)));
    }
    Ok(builtin_oauth_config().map(|config| (config, OauthSource::Builtin)))
}

/// Drops the user's own client so Tidy signs in with its built-in one.
/// Only allowed while no account is connected, because a refresh token only
/// works with the client that issued it.
#[tauri::command]
fn use_builtin_oauth_client(app: AppHandle) -> Result<(), String> {
    if builtin_oauth_config().is_none() {
        return Err("This build of Tidy has no built-in Google client.".to_string());
    }
    let data_dir = app
        .path()
        .app_data_dir()
        .map_err(|error| error.to_string())?;
    if matches!(
        database::get_account_state(&data_dir)?,
        AccountState::Connected(_)
    ) {
        return Err("Disconnect your account before switching Google clients.".to_string());
    }
    database::clear_oauth_config(&data_dir)
}

/// Opens one of the fixed Cloud Console pages for the setup wizard.
#[tauri::command]
fn open_setup_page(page: setup::SetupPage) -> Result<(), String> {
    opener::open(page.url()).map_err(|_| "Tidy couldn't open your browser.".to_string())
}

/// Saves a client from pasted or picked JSON text.
#[tauri::command]
fn import_oauth_client_json(app: AppHandle, text: String) -> Result<(), String> {
    let credentials =
        setup::parse_client_json(&text).map_err(|error| error.message().to_string())?;
    store_client_credentials(&app, &credentials.client_id, &credentials.client_secret)
}

/// Saves a client from a file path, used for drag and drop and the
/// Downloads suggestion.
#[tauri::command]
fn import_oauth_client_file(app: AppHandle, path: String) -> Result<(), String> {
    let credentials = setup::read_client_file(std::path::Path::new(&path))
        .map_err(|error| error.message().to_string())?;
    store_client_credentials(&app, &credentials.client_id, &credentials.client_secret)
}

/// Looks for a freshly downloaded Desktop client file in Downloads.
#[tauri::command]
fn find_downloaded_client_file(app: AppHandle) -> Option<String> {
    let downloads = app.path().download_dir().ok()?;
    setup::find_client_file(&downloads).map(|path| path.to_string_lossy().into_owned())
}

#[tauri::command]
async fn begin_google_connect(
    app: AppHandle,
    state: State<'_, AuthState>,
) -> Result<AccountRecord, String> {
    let data_dir = app
        .path()
        .app_data_dir()
        .map_err(|error| error.to_string())?;
    let (config, _) = effective_oauth_config(&data_dir)?.ok_or_else(|| {
        "Google OAuth is not configured yet. Add your OAuth client first.".to_string()
    })?;

    let cancel = Arc::new(AtomicBool::new(false));
    {
        let mut current = state.cancel.lock().map_err(|error| error.to_string())?;
        current.store(true, Ordering::SeqCst);
        *current = cancel.clone();
    }
    *state
        .access_token
        .lock()
        .map_err(|error| error.to_string())? = None;

    let flow = tauri::async_runtime::spawn_blocking(move || oauth::run_flow(&config, cancel));

    let result = match flow.await {
        Ok(outcome) => outcome.map_err(oauth_error_message)?,
        Err(join_error) => return Err(format!("sign-in task failed: {join_error}")),
    };

    // Signing in with a different Google account replaces the single account
    // row. Revoke and remove the previous account's token so it is not left
    // behind in the keychain with nothing pointing at it.
    if let AccountState::Connected(previous) | AccountState::Disconnected(previous) =
        database::get_account_state(&data_dir)?
    {
        if previous.subject_id != result.identity.subject_id {
            // Scan results belong to the previous account's Drive.
            let connection = database::connect(&data_dir)?;
            scan::clear_all(&connection).map_err(|error| error.to_string())?;
            let previous_username = oauth::keychain_username(&previous.subject_id);
            let _ = tauri::async_runtime::spawn_blocking(move || {
                forget_refresh_token(&previous_username)
            })
            .await;
        }
    }

    let username = oauth::keychain_username(&result.identity.subject_id);
    keychain::store_refresh_token(OAUTH_SERVICE, &username, &result.refresh_token)
        .map_err(|error| error.to_string())?;

    *state
        .access_token
        .lock()
        .map_err(|error| error.to_string())? = Some(AccessTokenEntry {
        token: result.access_token,
        expires_at: Instant::now()
            + Duration::from_secs(result.access_token_expires_in.saturating_sub(30)),
    });

    let account = AccountRecord {
        subject_id: result.identity.subject_id,
        email: result.identity.email,
        display_name: result.identity.display_name,
        status: "connected".to_string(),
        auth_state: "connected".to_string(),
        auth_message: None,
    };
    database::set_account_connected(
        &data_dir,
        &account.subject_id,
        account.email.clone(),
        account.display_name.clone(),
    )?;

    Ok(account)
}

#[tauri::command]
fn cancel_google_connect(state: State<'_, AuthState>) -> Result<(), String> {
    state
        .cancel
        .lock()
        .map_err(|error| error.to_string())?
        .store(true, Ordering::SeqCst);
    Ok(())
}

// reqwest's blocking client panics when it is used inside the async runtime,
// so revoking and the keychain work run on a blocking worker.
#[tauri::command]
async fn disconnect_google_account(
    app: AppHandle,
    erase_local_data: bool,
) -> Result<DisconnectOutcome, String> {
    tauri::async_runtime::spawn_blocking(move || disconnect_account(&app, erase_local_data))
        .await
        .map_err(|error| format!("disconnect failed: {error}"))?
}

fn disconnect_account(
    app: &AppHandle,
    erase_local_data: bool,
) -> Result<DisconnectOutcome, String> {
    let state = app.state::<AuthState>();
    let data_dir = app
        .path()
        .app_data_dir()
        .map_err(|error| error.to_string())?;

    // A signed-out account (for example after Google rejected the token)
    // still has a keychain entry and local data, so it is cleaned up the same
    // way as a connected one, and the erase choice is honoured.
    let subject_id = match database::get_account_state(&data_dir)? {
        AccountState::Connected(record) | AccountState::Disconnected(record) => record.subject_id,
        AccountState::NoAccount => return Err("No account is connected.".to_string()),
    };

    // A running scan is stopped first so it cannot write after the account's
    // data is erased.
    stop_scan_and_wait(app, Duration::from_secs(15));

    let (revoked, keychain_cleared) = forget_refresh_token(&oauth::keychain_username(&subject_id));

    *state
        .access_token
        .lock()
        .map_err(|error| error.to_string())? = None;

    if erase_local_data {
        database::erase_local_data(&data_dir)?;
    } else {
        database::mark_account_disconnected(&data_dir)?;
    }

    Ok(DisconnectOutcome {
        revoked,
        keychain_cleared,
    })
}

/// Revokes the stored refresh token with Google, then removes it from the
/// keychain. Blocking; returns (revoked, keychain_cleared).
fn forget_refresh_token(username: &str) -> (bool, bool) {
    let revoked = match keychain::load_refresh_token(OAUTH_SERVICE, username) {
        Ok(Some(token)) => oauth::revoke_token(&token).is_ok(),
        _ => false,
    };
    let keychain_cleared = keychain::delete_refresh_token(OAUTH_SERVICE, username).is_ok();
    (revoked, keychain_cleared)
}

pub(crate) fn access_token(app: &AppHandle) -> Result<TokenStatus, String> {
    let data_dir = app
        .path()
        .app_data_dir()
        .map_err(|error| error.to_string())?;
    let config = effective_oauth_config(&data_dir)?.map(|(config, _)| config);

    let state = app.state::<AuthState>();
    {
        let cached = state
            .access_token
            .lock()
            .map_err(|error| error.to_string())?;
        if let Some(entry) = cached.as_ref() {
            if entry.expires_at > Instant::now() {
                return Ok(TokenStatus::Ready);
            }
        }
    }

    let config = match config {
        Some(config) => config,
        None => {
            return Ok(TokenStatus::RequiresReauthentication(
                "Google sign-in is not configured.".to_string(),
            ))
        }
    };

    let subject_id = match database::get_account_state(&data_dir)? {
        AccountState::Connected(record) => record.subject_id,
        _ => {
            return Ok(TokenStatus::RequiresReauthentication(
                "No connected account.".to_string(),
            ))
        }
    };

    let username = oauth::keychain_username(&subject_id);
    let refresh_token = match keychain::load_refresh_token(OAUTH_SERVICE, &username) {
        Ok(Some(token)) => token,
        Ok(None) => {
            return Ok(TokenStatus::RequiresReauthentication(
                "Stored sign-in credentials are missing. Please reconnect.".to_string(),
            ))
        }
        Err(error) => return Ok(TokenStatus::TemporarilyUnavailable(error.to_string())),
    };

    match oauth::refresh_access_token(&config, &refresh_token) {
        Ok((token, expires_in)) => {
            *state
                .access_token
                .lock()
                .map_err(|error| error.to_string())? = Some(AccessTokenEntry {
                token,
                expires_at: Instant::now() + Duration::from_secs(expires_in.saturating_sub(30)),
            });
            Ok(TokenStatus::Ready)
        }
        Err(OAuthError::TokenResponse(error)) if error.requires_reauthentication() => {
            Ok(TokenStatus::RequiresReauthentication(format!(
                "Google rejected the stored sign-in: {}",
                error.message
            )))
        }
        Err(OAuthError::TokenResponse(error)) => Ok(TokenStatus::TemporarilyUnavailable(format!(
            "Google sign-in is temporarily unavailable: {}",
            error.message
        ))),
        Err(error) => Ok(TokenStatus::TemporarilyUnavailable(error.to_string())),
    }
}

fn oauth_error_message(error: OAuthError) -> String {
    error.to_string()
}

/// An access token for Drive calls. `force_refresh` drops the cached one
/// first, after Google rejected it.
fn drive_access_token(app: &AppHandle, force_refresh: bool) -> Result<String, String> {
    let state = app.state::<AuthState>();
    if force_refresh {
        *state
            .access_token
            .lock()
            .map_err(|error| error.to_string())? = None;
    }
    match access_token(app)? {
        TokenStatus::Ready => {}
        TokenStatus::RequiresReauthentication(message) => {
            return Err(format!("{message} Reconnect your account and scan again."))
        }
        TokenStatus::TemporarilyUnavailable(message) => return Err(message),
    }
    let cached = state
        .access_token
        .lock()
        .map_err(|error| error.to_string())?;
    cached
        .as_ref()
        .map(|entry| entry.token.clone())
        .ok_or_else(|| "Google sign-in is not ready yet. Try again in a moment.".to_string())
}

/// Reads Drive through the signed-in account. Read-only: see drive.rs.
struct LiveSource {
    app: AppHandle,
    client: drive::DriveClient,
    force_refresh: bool,
}

impl LiveSource {
    fn token(&mut self) -> Result<String, drive::DriveError> {
        let force = std::mem::take(&mut self.force_refresh);
        drive_access_token(&self.app, force).map_err(drive::DriveError::SignIn)
    }
}

impl scan::ScanSource for LiveSource {
    fn storage_quota(&mut self) -> Result<drive::StorageQuota, drive::DriveError> {
        let token = self.token()?;
        self.client.storage_quota(&token)
    }

    fn list_files(
        &mut self,
        page_token: Option<&str>,
    ) -> Result<drive::FilePage, drive::DriveError> {
        let token = self.token()?;
        self.client.list_files(&token, page_token)
    }

    fn refresh_auth(&mut self) -> Result<(), String> {
        self.force_refresh = true;
        Ok(())
    }
}

/// Starts a read-only scan of the connected account's Drive in the
/// background. Progress is read with get_scan_progress.
#[tauri::command]
fn start_drive_scan(app: AppHandle, state: State<'_, ScanState>) -> Result<(), String> {
    let data_dir = app
        .path()
        .app_data_dir()
        .map_err(|error| error.to_string())?;
    if !matches!(
        database::get_account_state(&data_dir)?,
        AccountState::Connected(_)
    ) {
        return Err("Connect your Google account before scanning.".to_string());
    }
    let connection = database::connect(&data_dir)?;
    if state.running.swap(true, Ordering::SeqCst) {
        return Err("A scan is already running.".to_string());
    }

    let cancel = Arc::new(AtomicBool::new(false));
    match state.cancel.lock() {
        Ok(mut current) => *current = cancel.clone(),
        Err(error) => {
            state.running.store(false, Ordering::SeqCst);
            return Err(error.to_string());
        }
    }
    if let Ok(mut progress) = state.progress.lock() {
        *progress = None;
    }

    let running = state.running.clone();
    let progress = state.progress.clone();
    let mut source = LiveSource {
        app: app.clone(),
        client: drive::DriveClient::new(),
        force_refresh: false,
    };
    std::thread::spawn(move || {
        // The outcome, including any error, is saved in scan_runs.
        let _ = scan::run_scan(
            &connection,
            &mut source,
            &cancel,
            &progress,
            &scan::interruptible_sleep,
        );
        running.store(false, Ordering::SeqCst);
    });
    Ok(())
}

#[tauri::command]
fn cancel_drive_scan(state: State<'_, ScanState>) -> Result<(), String> {
    state
        .cancel
        .lock()
        .map_err(|error| error.to_string())?
        .store(true, Ordering::SeqCst);
    Ok(())
}

fn stop_scan_and_wait(app: &AppHandle, limit: Duration) {
    let state = app.state::<ScanState>();
    if let Ok(cancel) = state.cancel.lock() {
        cancel.store(true, Ordering::SeqCst);
    }
    let deadline = Instant::now() + limit;
    while state.running.load(Ordering::SeqCst) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[tauri::command]
fn get_scan_progress(
    app: AppHandle,
    state: State<'_, ScanState>,
) -> Result<ScanProgressView, String> {
    let data_dir = app
        .path()
        .app_data_dir()
        .map_err(|error| error.to_string())?;
    let connection = database::connect(&data_dir)?;
    let latest = scan::latest_run(&connection).map_err(|error| error.to_string())?;
    let running = state.running.load(Ordering::SeqCst);
    let progress = if running {
        state
            .progress
            .lock()
            .map_err(|error| error.to_string())?
            .clone()
    } else {
        None
    };
    Ok(ScanProgressView {
        running,
        progress,
        latest,
    })
}

// Summing up a large Drive takes a moment, so it runs off the main thread.
#[tauri::command]
async fn get_scan_summary(app: AppHandle) -> Result<Option<scan::ScanSummary>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let data_dir = app
            .path()
            .app_data_dir()
            .map_err(|error| error.to_string())?;
        let connection = database::connect(&data_dir)?;
        scan::summary(&connection, "now").map_err(|error| error.to_string())
    })
    .await
    .map_err(|error| format!("summary failed: {error}"))?
}

/// Drive file ids are letters, digits, '-' and '_'. Anything else is refused
/// so only a Drive page can be opened.
fn drive_file_url(file_id: &str) -> Option<String> {
    let valid = !file_id.is_empty()
        && file_id.len() <= 200
        && file_id
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || matches!(character, '-' | '_'));
    valid.then(|| format!("https://drive.google.com/open?id={file_id}"))
}

/// Opens a file from the scan results in Drive in the browser.
#[tauri::command]
fn open_in_drive(file_id: String) -> Result<(), String> {
    let url = drive_file_url(&file_id).ok_or_else(|| "That is not a Drive file id.".to_string())?;
    opener::open(url).map_err(|_| "Tidy couldn't open your browser.".to_string())
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .manage(AuthState {
            cancel: Mutex::new(Arc::new(AtomicBool::new(false))),
            access_token: Mutex::new(None),
        })
        .manage(ScanState {
            cancel: Mutex::new(Arc::new(AtomicBool::new(false))),
            running: Arc::new(AtomicBool::new(false)),
            progress: Arc::new(Mutex::new(None)),
        })
        .plugin(tauri_plugin_opener::init())
        .setup(|app| {
            let data_dir = app.path().app_data_dir().map_err(|error| {
                std::io::Error::new(std::io::ErrorKind::Other, error.to_string())
            })?;
            database::initialize(&data_dir)?;
            let connection = database::connect(&data_dir)?;
            scan::recover_interrupted(&connection)
                .map_err(|error| std::io::Error::other(error.to_string()))?;

            let window = app.get_webview_window("main").ok_or_else(|| {
                std::io::Error::new(std::io::ErrorKind::NotFound, "main window not found")
            })?;
            let icon = tauri::image::Image::from_bytes(include_bytes!("../icons/icon.png"))?;
            window.set_icon(icon)?;
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            health_check,
            get_connection_status,
            save_oauth_configuration,
            open_setup_page,
            use_builtin_oauth_client,
            import_oauth_client_json,
            import_oauth_client_file,
            find_downloaded_client_file,
            begin_google_connect,
            cancel_google_connect,
            disconnect_google_account,
            start_drive_scan,
            cancel_drive_scan,
            get_scan_progress,
            get_scan_summary,
            open_in_drive
        ])
        .run(tauri::generate_context!())
        .expect("error while running Tidy application");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_client_needs_both_values() {
        assert!(builtin_from(None, None).is_none());
        assert!(builtin_from(Some("id-123"), None).is_none());
        assert!(builtin_from(Some(""), Some("secret")).is_none());
        let config = builtin_from(Some("id-123"), Some("secret")).expect("both values set");
        assert_eq!(config.client_id, "id-123");
        assert_eq!(config.client_secret, "secret");
    }

    #[test]
    fn only_drive_file_ids_can_be_opened() {
        assert_eq!(
            drive_file_url("1AbC-_9").as_deref(),
            Some("https://drive.google.com/open?id=1AbC-_9")
        );
        assert!(drive_file_url("").is_none());
        assert!(drive_file_url("a&b=c").is_none());
        assert!(drive_file_url("../x").is_none());
        assert!(drive_file_url("https://example.com").is_none());
    }
}
