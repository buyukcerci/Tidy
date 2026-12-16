//! What happens once Google hands back a sign-in: the new token is stored,
//! the account row is switched, and only then is the previous account's
//! data and token removed. Kept apart from the Tauri commands so the order
//! can be tested without a window or a real keychain.

use std::path::Path;

use crate::database::{self, AccountState};
use crate::oauth;

/// The keychain and Google's revoke endpoint, behind a trait for tests.
pub(crate) trait Credentials {
    fn store(&mut self, username: &str, refresh_token: &str) -> Result<(), String>;
    fn delete(&mut self, username: &str);
    /// Revokes a token with Google. Best effort.
    fn revoke(&mut self, token: &str);
    /// Revokes the token stored for `username` and removes it. Best effort.
    fn forget(&mut self, username: &str);
}

pub(crate) struct NewSignIn<'a> {
    pub subject_id: &'a str,
    pub email: Option<String>,
    pub display_name: Option<String>,
    pub refresh_token: &'a str,
}

pub(crate) const PREVIOUS_ACCOUNT_BUSY: &str =
    "Tidy is still finishing work on your other account's Drive. Wait a moment and sign in again.";

/// Saves a finished sign-in.
///
/// When a different Google account signs in, `stop_drive_work` is called
/// first; it must stop any scan, move or undo and return true only once none
/// is running, because those use the shared access token and would carry on
/// against the new account. If work is still running the sign-in is refused
/// and the new token is given back to Google.
///
/// The order matters: the new token goes into the keychain before anything
/// of the old account is touched, so a locked keychain leaves the old
/// account as it was instead of a connected account with no token.
pub(crate) fn finish_sign_in(
    data_dir: &Path,
    sign_in: &NewSignIn<'_>,
    credentials: &mut dyn Credentials,
    stop_drive_work: &mut dyn FnMut() -> bool,
) -> Result<(), String> {
    let previous = match database::get_account_state(data_dir)? {
        AccountState::Connected(record) | AccountState::Disconnected(record) => Some(record),
        AccountState::NoAccount => None,
    };
    let previous_subject = previous
        .as_ref()
        .map(|record| record.subject_id.clone())
        .filter(|subject| subject != sign_in.subject_id);
    let switching = previous_subject.is_some();

    if switching && !stop_drive_work() {
        credentials.revoke(sign_in.refresh_token);
        return Err(PREVIOUS_ACCOUNT_BUSY.to_string());
    }

    let username = oauth::keychain_username(sign_in.subject_id);
    if let Err(error) = credentials.store(&username, sign_in.refresh_token) {
        credentials.revoke(sign_in.refresh_token);
        return Err(error);
    }

    if let Err(error) = database::replace_account(
        data_dir,
        sign_in.subject_id,
        sign_in.email.clone(),
        sign_in.display_name.clone(),
        switching,
    ) {
        // A reconnect of the same account overwrote its own entry, so there
        // is nothing older to fall back to and the new token stays.
        if switching {
            credentials.delete(&username);
            credentials.revoke(sign_in.refresh_token);
        }
        return Err(error);
    }

    if let Some(previous_subject) = previous_subject {
        credentials.forget(&oauth::keychain_username(&previous_subject));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::PathBuf;

    fn temp_data_dir(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("tidy-account-test-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    #[derive(Default)]
    struct FakeCredentials {
        stored: Vec<(String, String)>,
        deleted: Vec<String>,
        revoked: Vec<String>,
        forgotten: Vec<String>,
        fail_store: bool,
    }

    impl Credentials for FakeCredentials {
        fn store(&mut self, username: &str, refresh_token: &str) -> Result<(), String> {
            if self.fail_store {
                return Err("could not store credentials (keychain locked)".to_string());
            }
            self.stored
                .push((username.to_string(), refresh_token.to_string()));
            Ok(())
        }
        fn delete(&mut self, username: &str) {
            self.deleted.push(username.to_string());
        }
        fn revoke(&mut self, token: &str) {
            self.revoked.push(token.to_string());
        }
        fn forget(&mut self, username: &str) {
            self.forgotten.push(username.to_string());
        }
    }

    fn sign_in(subject_id: &str) -> NewSignIn<'_> {
        NewSignIn {
            subject_id,
            email: Some(format!("{subject_id}@example.com")),
            display_name: None,
            refresh_token: "new-refresh",
        }
    }

    /// A connected "old" account with one scan and one move recorded.
    fn with_old_account(name: &str) -> PathBuf {
        let data_dir = temp_data_dir(name);
        database::set_account_connected(&data_dir, "old", None, None).unwrap();
        let connection = database::connect(&data_dir).unwrap();
        connection
            .execute_batch(
                "INSERT INTO scan_runs (status, started_at) VALUES ('completed', '2026-12-01T00:00:00Z');
                 INSERT INTO trash_batches (scan_id, status, started_at) VALUES (1, 'completed', '2026-12-01T00:00:00Z');",
            )
            .unwrap();
        data_dir
    }

    fn rows(data_dir: &Path, table: &str) -> i64 {
        database::connect(data_dir)
            .unwrap()
            .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
                row.get(0)
            })
            .unwrap()
    }

    fn connected_subject(data_dir: &Path) -> Option<String> {
        match database::get_account_state(data_dir).unwrap() {
            AccountState::Connected(record) => Some(record.subject_id),
            _ => None,
        }
    }

    #[test]
    fn switching_accounts_waits_for_drive_work_then_clears_old_data() {
        let data_dir = with_old_account("switch");
        let mut credentials = FakeCredentials::default();
        let mut stops = 0;
        finish_sign_in(&data_dir, &sign_in("new"), &mut credentials, &mut || {
            stops += 1;
            true
        })
        .unwrap();

        assert_eq!(stops, 1);
        assert_eq!(connected_subject(&data_dir).as_deref(), Some("new"));
        assert_eq!(rows(&data_dir, "scan_runs"), 0);
        assert_eq!(rows(&data_dir, "trash_batches"), 0);
        assert_eq!(
            credentials.stored,
            vec![(oauth::keychain_username("new"), "new-refresh".to_string())]
        );
        assert_eq!(credentials.forgotten, vec![oauth::keychain_username("old")]);
        assert!(credentials.revoked.is_empty());
        fs::remove_dir_all(data_dir).unwrap();
    }

    #[test]
    fn switching_is_refused_while_drive_work_keeps_running() {
        let data_dir = with_old_account("busy");
        let mut credentials = FakeCredentials::default();
        let error = finish_sign_in(&data_dir, &sign_in("new"), &mut credentials, &mut || false)
            .unwrap_err();

        assert_eq!(error, PREVIOUS_ACCOUNT_BUSY);
        // The old account and its data are untouched and the new token is
        // given back.
        assert_eq!(connected_subject(&data_dir).as_deref(), Some("old"));
        assert_eq!(rows(&data_dir, "scan_runs"), 1);
        assert!(credentials.stored.is_empty());
        assert!(credentials.forgotten.is_empty());
        assert_eq!(credentials.revoked, vec!["new-refresh".to_string()]);
        fs::remove_dir_all(data_dir).unwrap();
    }

    #[test]
    fn a_keychain_failure_leaves_the_old_account_as_it_was() {
        let data_dir = with_old_account("keychain");
        let mut credentials = FakeCredentials {
            fail_store: true,
            ..FakeCredentials::default()
        };
        assert!(
            finish_sign_in(&data_dir, &sign_in("new"), &mut credentials, &mut || true).is_err()
        );

        assert_eq!(connected_subject(&data_dir).as_deref(), Some("old"));
        assert_eq!(rows(&data_dir, "scan_runs"), 1);
        assert_eq!(rows(&data_dir, "trash_batches"), 1);
        assert!(credentials.forgotten.is_empty());
        assert_eq!(credentials.revoked, vec!["new-refresh".to_string()]);
        fs::remove_dir_all(data_dir).unwrap();
    }

    #[test]
    fn reconnecting_the_same_account_keeps_its_data() {
        let data_dir = with_old_account("same");
        let mut credentials = FakeCredentials::default();
        finish_sign_in(&data_dir, &sign_in("old"), &mut credentials, &mut || {
            panic!("the same account needs no stop")
        })
        .unwrap();

        assert_eq!(connected_subject(&data_dir).as_deref(), Some("old"));
        assert_eq!(rows(&data_dir, "scan_runs"), 1);
        assert!(credentials.forgotten.is_empty());
        assert_eq!(credentials.stored.len(), 1);
        fs::remove_dir_all(data_dir).unwrap();
    }

    #[test]
    fn a_first_sign_in_needs_no_stop() {
        let data_dir = temp_data_dir("first");
        let mut credentials = FakeCredentials::default();
        finish_sign_in(&data_dir, &sign_in("new"), &mut credentials, &mut || {
            panic!("nothing to stop on a first sign-in")
        })
        .unwrap();
        assert_eq!(connected_subject(&data_dir).as_deref(), Some("new"));
        fs::remove_dir_all(data_dir).unwrap();
    }
}
