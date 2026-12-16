import { invoke } from "@tauri-apps/api/core";

export type ScanStatus = "running" | "completed" | "cancelled" | "failed";

export type ScanRunInfo = {
  id: number;
  status: ScanStatus;
  started_at: string;
  finished_at: string | null;
  files_seen: number;
  error_message: string | null;
  /** A fixed reason the window acts on, such as "missing_scope". */
  error_code: string | null;
};

export type LiveProgress = {
  scan_id: number;
  files_seen: number;
  pages: number;
  waiting_seconds: number | null;
};

export type ScanProgressView = {
  running: boolean;
  progress: LiveProgress | null;
  latest: ScanRunInfo | null;
};

export type FileItem = {
  id: string;
  name: string;
  mime_type: string;
  bytes: number;
  folder: string | null;
  modified_time: string | null;
  last_used: string | null;
  created_time: string | null;
  /** Shared with other people, who lose access if it goes to the trash. */
  shared: boolean;
};

export type FileGroup = {
  count: number;
  bytes: number;
  top: FileItem[];
};

export type DuplicateSet = {
  size: number;
  copies: number;
  wasted_bytes: number;
  files: FileItem[];
};

export type ScanSummary = {
  scan: ScanRunInfo;
  storage: {
    limit: number | null;
    usage: number | null;
    usage_in_drive: number | null;
    usage_in_trash: number | null;
  };
  files: number;
  folders: number;
  google_files: number;
  total_bytes: number;
  duplicates: {
    sets: number;
    extra_copies: number;
    wasted_bytes: number;
    top: DuplicateSet[];
  };
  large: FileGroup;
  unused: FileGroup;
  large_threshold_bytes: number;
};

export function startDriveScan(): Promise<void> {
  return invoke("start_drive_scan");
}

export function cancelDriveScan(): Promise<void> {
  return invoke("cancel_drive_scan");
}

export function getScanProgress(): Promise<ScanProgressView> {
  return invoke<ScanProgressView>("get_scan_progress");
}

export function getScanSummary(): Promise<ScanSummary | null> {
  return invoke<ScanSummary | null>("get_scan_summary");
}

export function openInDrive(fileId: string): Promise<void> {
  return invoke("open_in_drive", { fileId });
}

const UNITS = ["B", "KB", "MB", "GB", "TB"];

export function formatBytes(bytes: number | null | undefined): string {
  if (bytes == null || !Number.isFinite(bytes) || bytes <= 0) {
    return "0 B";
  }
  let value = bytes;
  let unit = 0;
  while (value >= 1024 && unit < UNITS.length - 1) {
    value /= 1024;
    unit += 1;
  }
  const digits = value >= 100 || unit === 0 ? 0 : 1;
  return `${value.toFixed(digits)} ${UNITS[unit]}`;
}

export function formatDate(value: string | null | undefined): string {
  if (!value) {
    return "unknown date";
  }
  const date = new Date(value);
  if (Number.isNaN(date.getTime())) {
    return "unknown date";
  }
  return date.toLocaleDateString(undefined, { year: "numeric", month: "short", day: "numeric" });
}

export function formatCount(value: number): string {
  return value.toLocaleString();
}
