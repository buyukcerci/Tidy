import { invoke } from "@tauri-apps/api/core";
import type { FileGroup, FileItem, ScanRunInfo } from "./scan";

export type Reason = "duplicate" | "large" | "unused";

export type ReviewSet = {
  size: number;
  copies: number;
  wasted_bytes: number;
  keep_id: string;
  files: FileItem[];
};

export type ReviewQueue = {
  scan: ScanRunInfo;
  duplicate_sets: number;
  duplicates: ReviewSet[];
  large: FileGroup;
  unused: FileGroup;
  large_threshold_bytes: number;
};

export type TrashProgress = {
  batch_id: number;
  total: number;
  done: number;
  trashed: number;
  skipped: number;
  failed: number;
  waiting_seconds: number | null;
};

export type ActionInfo = {
  file_id: string;
  name: string;
  status: "pending" | "trashed" | "skipped" | "failed" | "not_done" | "unknown";
  message: string | null;
};

export type BatchReport = {
  id: number;
  status: "running" | "completed" | "cancelled" | "failed";
  started_at: string;
  finished_at: string | null;
  error_message: string | null;
  total: number;
  trashed: number;
  trashed_bytes: number;
  skipped: number;
  failed: number;
  not_done: number;
  problems: ActionInfo[];
};

export type TrashStatus = {
  running: boolean;
  progress: TrashProgress | null;
  latest: BatchReport | null;
};

export function getReviewQueue(): Promise<ReviewQueue | null> {
  return invoke<ReviewQueue | null>("get_review_queue");
}

export function startTrash(items: { file_id: string; reason: Reason }[]): Promise<number> {
  return invoke<number>("start_trash", { items });
}

export function cancelTrash(): Promise<void> {
  return invoke("cancel_trash");
}

export function getTrashStatus(): Promise<TrashStatus> {
  return invoke<TrashStatus>("get_trash_status");
}

export function openDriveTrash(): Promise<void> {
  return invoke("open_drive_trash");
}

/** The extra copies in each set, leaving the suggested copy and shared copies alone. */
export function suggestedDuplicatePicks(sets: ReviewSet[]): FileItem[] {
  return sets.flatMap((set) => set.files.filter((file) => file.id !== set.keep_id && !file.shared));
}
