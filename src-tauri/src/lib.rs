mod account;
mod database;
mod drive;
mod keychain;
mod oauth;
mod restore;
mod review;
mod scan;
mod setup;
mod trash;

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

/// The one batch of trash moves that can run at a time.
pub struct TrashState {
    cancel: Mutex<Arc<AtomicBool>>,
    running: Arc<AtomicBool>,
    progress: Arc<Mutex<Option<trash::TrashProgress>>>,
}

/// The one undo from the History page that can run at a time.
pub struct RestoreState {
    cancel: Mutex<Arc<AtomicBool>>,
    running: Arc<AtomicBool>,
    progress: Arc<Mutex<Option<restore::RestoreProgress>>>,
}

/// Clears a running flag when the worker thread ends, also when it panics,
/// so a crash cannot leave Tidy thinking a scan or a move is still going.
struct RunningGuard(Arc<AtomicBool>);

impl Drop for RunningGuard {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

/// Held while a scan, a batch of trash moves or an undo is being started, so
/// only one runs at a time: a scan that finished during a batch would replace
/// the results the batch is working from, and a move and an undo of the same
/// file must not race.
pub struct DriveWorkLock(Mutex<()>);

#[derive(serde::Serialize)]
struct TrashStatusView {
    running: bool,
    progress: Option<trash::TrashProgress>,
    latest: Option<trash::BatchReport>,
}

#[derive(serde::Serialize)]
struct RestoreStatusView {
    running: bool,
    progress: Option<restore::RestoreProgress>,
    latest: Option<restore::RestoreReport>,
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

/// Runs a command's work on a blocking worker. Sync Tauri commands run on
/// the main thread, so anything that opens the database (which can wait up
/// to its busy timeout while a scan writes) or talks to the keychain or
/// Google would freeze the window meanwhile.
async fn off_main_thread<T: Send + 'static>(
    app: AppHandle,
    work: impl FnOnce(&AppHandle) -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    tauri::async_runtime::spawn_blocking(move || work(&app))
        .await
        .map_err(|error| format!("background task failed: {error}"))?
}

#[tauri::command]
async fn health_check(app: AppHandle) -> Result<HealthStatus, String> {
    off_main_thread(app, health_check_blocking).await
}

fn health_check_blocking(app: &AppHandle) -> Result<HealthStatus, String> {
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
async fn save_oauth_configuration(
    app: AppHandle,
    client_id: String,
    client_secret: String,
) -> Result<(), String> {
    off_main_thread(app, move |app| {
        let client_id = client_id.trim();
        let client_secret = client_secret.trim();
        if client_id.len() < 5 || client_secret.is_empty() {
            return Err("The provided OAuth client details are incomplete.".to_string());
        }
        store_client_credentials(app, client_id, client_secret)
    })
    .await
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
    refuse_client_change_while_connected(&data_dir)?;
    database::save_oauth_config(&data_dir, client_id, client_secret)
}

/// A refresh token only works with the client that issued it, so the
/// client cannot change under a connected account. The window hides the
/// wizard then, and the commands refuse it too.
fn refuse_client_change_while_connected(data_dir: &std::path::Path) -> Result<(), String> {
    if matches!(
        database::get_account_state(data_dir)?,
        AccountState::Connected(_)
    ) {
        return Err("Disconnect your account before switching Google clients.".to_string());
    }
    Ok(())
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
async fn use_builtin_oauth_client(app: AppHandle) -> Result<(), String> {
    off_main_thread(app, use_builtin_oauth_client_blocking).await
}

fn use_builtin_oauth_client_blocking(app: &AppHandle) -> Result<(), String> {
    if builtin_oauth_config().is_none() {
        return Err("This build of Tidy has no built-in Google client.".to_string());
    }
    let data_dir = app
        .path()
        .app_data_dir()
        .map_err(|error| error.to_string())?;
    refuse_client_change_while_connected(&data_dir)?;
    database::clear_oauth_config(&data_dir)
}

/// Opens one of the fixed Cloud Console pages for the setup wizard.
#[tauri::command]
fn open_setup_page(page: setup::SetupPage) -> Result<(), String> {
    opener::open(page.url()).map_err(|_| "Tidy couldn't open your browser.".to_string())
}

/// Saves a client from pasted or picked JSON text.
#[tauri::command]
async fn import_oauth_client_json(app: AppHandle, text: String) -> Result<(), String> {
    off_main_thread(app, move |app| {
        let credentials =
            setup::parse_client_json(&text).map_err(|error| error.message().to_string())?;
        store_client_credentials(app, &credentials.client_id, &credentials.client_secret)
    })
    .await
}

/// Saves a client from a file path, used for drag and drop and the
/// Downloads suggestion.
#[tauri::command]
async fn import_oauth_client_file(app: AppHandle, path: String) -> Result<(), String> {
    off_main_thread(app, move |app| {
        let credentials = setup::read_client_file(std::path::Path::new(&path))
            .map_err(|error| error.message().to_string())?;
        store_client_credentials(app, &credentials.client_id, &credentials.client_secret)
    })
    .await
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

    let account = AccountRecord {
        subject_id: result.identity.subject_id.clone(),
        email: result.identity.email.clone(),
        display_name: result.identity.display_name.clone(),
        status: "connected".to_string(),
        auth_state: "connected".to_string(),
        auth_message: None,
    };

    // Signing in with a different Google account replaces the single account
    // row. A scan, move or undo of the previous account is stopped first and
    // nothing new can start meanwhile, because they share the access token
    // below and would otherwise carry on against the new account.
    let switch_app = app.clone();
    let refresh_token = result.refresh_token;
    let subject_id = account.subject_id.clone();
    let email = account.email.clone();
    let display_name = account.display_name.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let work_lock = switch_app.state::<DriveWorkLock>();
        let _work = work_lock.0.lock().map_err(|error| error.to_string())?;
        account::finish_sign_in(
            &data_dir,
            &account::NewSignIn {
                subject_id: &subject_id,
                email,
                display_name,
                refresh_token: &refresh_token,
            },
            &mut KeychainCredentials,
            &mut || stop_drive_work_and_wait(&switch_app, Duration::from_secs(15)),
        )
    })
    .await
    .map_err(|error| format!("sign-in task failed: {error}"))??;

    *state
        .access_token
        .lock()
        .map_err(|error| error.to_string())? = Some(AccessTokenEntry {
        token: result.access_token,
        expires_at: Instant::now()
            + Duration::from_secs(result.access_token_expires_in.saturating_sub(30)),
    });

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

    // A running scan, move or undo is stopped first so it cannot write after
    // the account's data is erased. A Drive request can outlast the wait;
    // then nothing is revoked or erased yet and the user tries again, and
    // nothing new can start meanwhile.
    let work_lock = app.state::<DriveWorkLock>();
    let _work = work_lock.0.lock().map_err(|error| error.to_string())?;
    if !stop_drive_work_and_wait(app, Duration::from_secs(15)) {
        return Err(
            "Tidy is still finishing a Drive request. Try disconnecting again in a moment."
                .to_string(),
        );
    }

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

/// The real keychain and Google's revoke endpoint. Blocking.
struct KeychainCredentials;

impl account::Credentials for KeychainCredentials {
    fn store(&mut self, username: &str, refresh_token: &str) -> Result<(), String> {
        keychain::store_refresh_token(OAUTH_SERVICE, username, refresh_token)
            .map_err(|error| error.to_string())
    }
    fn delete(&mut self, username: &str) {
        let _ = keychain::delete_refresh_token(OAUTH_SERVICE, username);
    }
    fn revoke(&mut self, token: &str) {
        let _ = oauth::revoke_token(token);
    }
    fn forget(&mut self, username: &str) {
        forget_refresh_token(username);
    }
}

/// Stops any scan, move or undo and waits for them. True when none is
/// running any more. Blocking.
fn stop_drive_work_and_wait(app: &AppHandle, limit: Duration) -> bool {
    let scan = stop_scan_and_wait(app, limit);
    let trash = stop_trash_and_wait(app, limit);
    let restore = stop_restore_and_wait(app, limit);
    scan && trash && restore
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

/// Talks to Drive through the signed-in account. The scan only reads; the
/// two changes, moving a file to the trash and putting it back, are made by
/// the review queue and the History page after the user confirms them.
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
}

impl scan::RefreshAuth for LiveSource {
    fn refresh_auth(&mut self) -> Result<(), String> {
        self.force_refresh = true;
        Ok(())
    }
}

impl trash::TrashTarget for LiveSource {
    fn file_state(&mut self, file_id: &str) -> Result<drive::RemoteFile, drive::DriveError> {
        let token = self.token()?;
        self.client.file_state(&token, file_id)
    }

    fn trash(&mut self, file_id: &str) -> Result<drive::RemoteFile, drive::DriveError> {
        let token = self.token()?;
        self.client.trash_file(&token, file_id)
    }
}

impl restore::RestoreTarget for LiveSource {
    fn file_state(&mut self, file_id: &str) -> Result<drive::RemoteFile, drive::DriveError> {
        let token = self.token()?;
        self.client.file_state(&token, file_id)
    }

    fn restore(&mut self, file_id: &str) -> Result<drive::RemoteFile, drive::DriveError> {
        let token = self.token()?;
        self.client.restore_file(&token, file_id)
    }
}

/// Starts a read-only scan of the connected account's Drive in the
/// background. Progress is read with get_scan_progress.
#[tauri::command]
async fn start_drive_scan(app: AppHandle) -> Result<(), String> {
    off_main_thread(app, start_drive_scan_blocking).await
}

fn start_drive_scan_blocking(app: &AppHandle) -> Result<(), String> {
    let state = app.state::<ScanState>();
    let trash_state = app.state::<TrashState>();
    let restore_state = app.state::<RestoreState>();
    let work_lock = app.state::<DriveWorkLock>();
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
    let _work = work_lock.0.lock().map_err(|error| error.to_string())?;
    if trash_state.running.load(Ordering::SeqCst) {
        return Err("Tidy is moving files to the trash. Scan again when it's done.".to_string());
    }
    if restore_state.running.load(Ordering::SeqCst) {
        return Err(
            "Tidy is putting files back from the trash. Scan again when it's done.".to_string(),
        );
    }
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
        let _running = RunningGuard(running);
        // The outcome, including any error, is saved in scan_runs.
        let _ = scan::run_scan(
            &connection,
            &mut source,
            &cancel,
            &progress,
            &scan::interruptible_sleep,
        );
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

fn stop_scan_and_wait(app: &AppHandle, limit: Duration) -> bool {
    let state = app.state::<ScanState>();
    if let Ok(cancel) = state.cancel.lock() {
        cancel.store(true, Ordering::SeqCst);
    }
    let deadline = Instant::now() + limit;
    while state.running.load(Ordering::SeqCst) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(50));
    }
    !state.running.load(Ordering::SeqCst)
}

#[tauri::command]
async fn get_scan_progress(app: AppHandle) -> Result<ScanProgressView, String> {
    off_main_thread(app, get_scan_progress_blocking).await
}

fn get_scan_progress_blocking(app: &AppHandle) -> Result<ScanProgressView, String> {
    let state = app.state::<ScanState>();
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

/// Everything the newest scan suggested, for the review queue.
#[tauri::command]
async fn get_review_queue(app: AppHandle) -> Result<Option<review::ReviewQueue>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let data_dir = app
            .path()
            .app_data_dir()
            .map_err(|error| error.to_string())?;
        let connection = database::connect(&data_dir)?;
        review::queue(&connection, "now").map_err(|error| error.to_string())
    })
    .await
    .map_err(|error| format!("review queue failed: {error}"))?
}

/// Moves the files the user confirmed in the review queue to Drive's trash,
/// in the background. Progress is read with get_trash_status.
#[tauri::command]
async fn start_trash(app: AppHandle, items: Vec<trash::TrashItem>) -> Result<i64, String> {
    off_main_thread(app, move |app| start_trash_blocking(app, &items)).await
}

fn start_trash_blocking(app: &AppHandle, items: &[trash::TrashItem]) -> Result<i64, String> {
    let state = app.state::<TrashState>();
    let scan_state = app.state::<ScanState>();
    let restore_state = app.state::<RestoreState>();
    let work_lock = app.state::<DriveWorkLock>();
    let data_dir = app
        .path()
        .app_data_dir()
        .map_err(|error| error.to_string())?;
    if !matches!(
        database::get_account_state(&data_dir)?,
        AccountState::Connected(_)
    ) {
        return Err("Connect your Google account before moving files.".to_string());
    }
    let connection = database::connect(&data_dir)?;
    let _work = work_lock.0.lock().map_err(|error| error.to_string())?;
    if scan_state.running.load(Ordering::SeqCst) {
        return Err("A scan is running. Review the files again when it's done.".to_string());
    }
    if restore_state.running.load(Ordering::SeqCst) {
        return Err(
            "Tidy is putting files back from the trash. Try again when it's done.".to_string(),
        );
    }
    if state.running.swap(true, Ordering::SeqCst) {
        return Err("Tidy is already moving files to the trash.".to_string());
    }
    let (batch_id, total) = match trash::prepare(&connection, items) {
        Ok(prepared) => prepared,
        Err(error) => {
            state.running.store(false, Ordering::SeqCst);
            return Err(error.to_string());
        }
    };

    let cancel = Arc::new(AtomicBool::new(false));
    if let Ok(mut current) = state.cancel.lock() {
        *current = cancel.clone();
    }
    if let Ok(mut progress) = state.progress.lock() {
        *progress = Some(trash::TrashProgress {
            batch_id,
            total,
            ..trash::TrashProgress::default()
        });
    }
    let running = state.running.clone();
    let progress = state.progress.clone();
    let mut target = LiveSource {
        app: app.clone(),
        client: drive::DriveClient::new(),
        force_refresh: false,
    };
    std::thread::spawn(move || {
        let _running = RunningGuard(running);
        // The outcome of every file is saved in trash_actions.
        if let Err(error) = trash::run_batch(
            &connection,
            batch_id,
            &mut target,
            &cancel,
            &progress,
            &scan::interruptible_sleep,
        ) {
            let _ = trash::abort_batch(&connection, batch_id, &error.to_string());
        }
    });
    Ok(batch_id)
}

/// Stops a running batch after the file it is on.
#[tauri::command]
fn cancel_trash(state: State<'_, TrashState>) -> Result<(), String> {
    state
        .cancel
        .lock()
        .map_err(|error| error.to_string())?
        .store(true, Ordering::SeqCst);
    Ok(())
}

fn stop_trash_and_wait(app: &AppHandle, limit: Duration) -> bool {
    let state = app.state::<TrashState>();
    if let Ok(cancel) = state.cancel.lock() {
        cancel.store(true, Ordering::SeqCst);
    }
    let deadline = Instant::now() + limit;
    while state.running.load(Ordering::SeqCst) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(50));
    }
    !state.running.load(Ordering::SeqCst)
}

#[tauri::command]
async fn get_trash_status(app: AppHandle) -> Result<TrashStatusView, String> {
    off_main_thread(app, get_trash_status_blocking).await
}

fn get_trash_status_blocking(app: &AppHandle) -> Result<TrashStatusView, String> {
    let state = app.state::<TrashState>();
    let data_dir = app
        .path()
        .app_data_dir()
        .map_err(|error| error.to_string())?;
    let connection = database::connect(&data_dir)?;
    let latest = trash::latest_batch(&connection).map_err(|error| error.to_string())?;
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
    Ok(TrashStatusView {
        running,
        progress,
        latest,
    })
}

/// Past moves to the trash, newest first, for the History page.
#[tauri::command]
async fn get_history(app: AppHandle) -> Result<Vec<restore::HistoryBatch>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let data_dir = app
            .path()
            .app_data_dir()
            .map_err(|error| error.to_string())?;
        let connection = database::connect(&data_dir)?;
        restore::batches(&connection).map_err(|error| error.to_string())
    })
    .await
    .map_err(|error| format!("history failed: {error}"))?
}

/// Every file of one past move, with what happened to it since.
#[tauri::command]
async fn get_history_batch(
    app: AppHandle,
    batch_id: i64,
) -> Result<Vec<restore::HistoryItem>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let data_dir = app
            .path()
            .app_data_dir()
            .map_err(|error| error.to_string())?;
        let connection = database::connect(&data_dir)?;
        restore::batch_items(&connection, batch_id).map_err(|error| error.to_string())
    })
    .await
    .map_err(|error| format!("history failed: {error}"))?
}

/// Puts files Tidy moved back out of Drive's trash, after the user confirms,
/// in the background. Progress is read with get_restore_status.
#[tauri::command]
async fn start_restore(app: AppHandle, scope: restore::RestoreScope) -> Result<i64, String> {
    off_main_thread(app, move |app| start_restore_blocking(app, scope)).await
}

fn start_restore_blocking(app: &AppHandle, scope: restore::RestoreScope) -> Result<i64, String> {
    let state = app.state::<RestoreState>();
    let scan_state = app.state::<ScanState>();
    let trash_state = app.state::<TrashState>();
    let work_lock = app.state::<DriveWorkLock>();
    let data_dir = app
        .path()
        .app_data_dir()
        .map_err(|error| error.to_string())?;
    if !matches!(
        database::get_account_state(&data_dir)?,
        AccountState::Connected(_)
    ) {
        return Err("Connect your Google account before putting files back.".to_string());
    }
    let connection = database::connect(&data_dir)?;
    let _work = work_lock.0.lock().map_err(|error| error.to_string())?;
    if scan_state.running.load(Ordering::SeqCst) {
        return Err("A scan is running. Try again when it's done.".to_string());
    }
    if trash_state.running.load(Ordering::SeqCst) {
        return Err("Tidy is moving files to the trash. Try again when it's done.".to_string());
    }
    if state.running.swap(true, Ordering::SeqCst) {
        return Err("Tidy is already putting files back.".to_string());
    }
    let (restore_id, total) = match restore::prepare(&connection, scope) {
        Ok(prepared) => prepared,
        Err(error) => {
            state.running.store(false, Ordering::SeqCst);
            return Err(error.to_string());
        }
    };

    let cancel = Arc::new(AtomicBool::new(false));
    if let Ok(mut current) = state.cancel.lock() {
        *current = cancel.clone();
    }
    if let Ok(mut progress) = state.progress.lock() {
        *progress = Some(restore::RestoreProgress {
            restore_id,
            total,
            ..restore::RestoreProgress::default()
        });
    }
    let running = state.running.clone();
    let progress = state.progress.clone();
    let mut target = LiveSource {
        app: app.clone(),
        client: drive::DriveClient::new(),
        force_refresh: false,
    };
    std::thread::spawn(move || {
        let _running = RunningGuard(running);
        // The outcome of every file is saved in restore_actions.
        if let Err(error) = restore::run_restore(
            &connection,
            restore_id,
            &mut target,
            &cancel,
            &progress,
            &scan::interruptible_sleep,
        ) {
            let _ = restore::abort_restore(&connection, restore_id, &error.to_string());
        }
    });
    Ok(restore_id)
}

/// Stops a running undo after the file it is on.
#[tauri::command]
fn cancel_restore(state: State<'_, RestoreState>) -> Result<(), String> {
    state
        .cancel
        .lock()
        .map_err(|error| error.to_string())?
        .store(true, Ordering::SeqCst);
    Ok(())
}

fn stop_restore_and_wait(app: &AppHandle, limit: Duration) -> bool {
    let state = app.state::<RestoreState>();
    if let Ok(cancel) = state.cancel.lock() {
        cancel.store(true, Ordering::SeqCst);
    }
    let deadline = Instant::now() + limit;
    while state.running.load(Ordering::SeqCst) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(50));
    }
    !state.running.load(Ordering::SeqCst)
}

#[tauri::command]
async fn get_restore_status(app: AppHandle) -> Result<RestoreStatusView, String> {
    off_main_thread(app, get_restore_status_blocking).await
}

fn get_restore_status_blocking(app: &AppHandle) -> Result<RestoreStatusView, String> {
    let state = app.state::<RestoreState>();
    let data_dir = app
        .path()
        .app_data_dir()
        .map_err(|error| error.to_string())?;
    let connection = database::connect(&data_dir)?;
    let latest = restore::latest_restore(&connection).map_err(|error| error.to_string())?;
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
    Ok(RestoreStatusView {
        running,
        progress,
        latest,
    })
}

/// Drive file ids are letters, digits, '-' and '_'. Anything else is refused
/// so only a Drive page can be opened.
fn drive_file_url(file_id: &str) -> Option<String> {
    drive::is_valid_file_id(file_id).then(|| format!("https://drive.google.com/open?id={file_id}"))
}

/// Opens Drive's trash in the browser, where moved files can be put back.
#[tauri::command]
fn open_drive_trash() -> Result<(), String> {
    opener::open("https://drive.google.com/drive/trash")
        .map_err(|_| "Tidy couldn't open your browser.".to_string())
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
        .manage(TrashState {
            cancel: Mutex::new(Arc::new(AtomicBool::new(false))),
            running: Arc::new(AtomicBool::new(false)),
            progress: Arc::new(Mutex::new(None)),
        })
        .manage(RestoreState {
            cancel: Mutex::new(Arc::new(AtomicBool::new(false))),
            running: Arc::new(AtomicBool::new(false)),
            progress: Arc::new(Mutex::new(None)),
        })
        .manage(DriveWorkLock(Mutex::new(())))
        .setup(|app| {
            let data_dir = app.path().app_data_dir().map_err(|error| {
                std::io::Error::new(std::io::ErrorKind::Other, error.to_string())
            })?;
            database::initialize(&data_dir)?;
            let connection = database::connect(&data_dir)?;
            scan::recover_interrupted(&connection)
                .map_err(|error| std::io::Error::other(error.to_string()))?;
            trash::recover_interrupted(&connection)
                .map_err(|error| std::io::Error::other(error.to_string()))?;
            restore::recover_interrupted(&connection)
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
            open_in_drive,
            get_review_queue,
            start_trash,
            cancel_trash,
            get_trash_status,
            open_drive_trash,
            get_history,
            get_history_batch,
            start_restore,
            cancel_restore,
            get_restore_status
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
