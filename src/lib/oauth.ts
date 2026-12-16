import { invoke } from "@tauri-apps/api/core";

export type ConnectionState = "no_account" | "disconnected" | "connected";

export type AuthenticationStatus =
  | "idle"
  | "connected"
  | "temporarily_unavailable"
  | "reauthentication_required";

export type Account = {
  subject_id: string;
  email: string | null;
  display_name: string | null;
  status: string;
};

export type OauthSource = "custom" | "builtin" | "none";

export type ConnectionStatus = {
  oauth_configured: boolean;
  oauth_source: OauthSource;
  builtin_client_available: boolean;
  state: ConnectionState;
  account: Account | null;
  authentication: AuthenticationStatus;
  auth_message: string | null;
};

export type DisconnectOutcome = {
  revoked: boolean;
  keychain_cleared: boolean;
};

export function getConnectionStatus(): Promise<ConnectionStatus> {
  return invoke<ConnectionStatus>("get_connection_status");
}

export function saveOauthConfiguration(
  clientId: string,
  clientSecret: string
): Promise<void> {
  return invoke("save_oauth_configuration", { clientId, clientSecret });
}

export function beginGoogleConnect(): Promise<Account> {
  return invoke<Account>("begin_google_connect");
}

export function cancelGoogleConnect(): Promise<void> {
  return invoke("cancel_google_connect");
}

export function disconnectGoogleAccount(
  eraseLocalData: boolean
): Promise<DisconnectOutcome> {
  return invoke<DisconnectOutcome>("disconnect_google_account", {
    eraseLocalData,
  });
}

export type SetupPage =
  | "create_project"
  | "enable_drive_api"
  | "consent_screen"
  | "audience"
  | "create_client";

export function switchToBuiltinOauthClient(): Promise<void> {
  return invoke("use_builtin_oauth_client");
}

export function openSetupPage(page: SetupPage): Promise<void> {
  return invoke("open_setup_page", { page });
}

export function importOauthClientJson(text: string): Promise<void> {
  return invoke("import_oauth_client_json", { text });
}

export function importOauthClientFile(path: string): Promise<void> {
  return invoke("import_oauth_client_file", { path });
}

export function findDownloadedClientFile(): Promise<string | null> {
  return invoke<string | null>("find_downloaded_client_file");
}
