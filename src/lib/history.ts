import { invoke } from "@tauri-apps/api/core";
import type { Reason } from "./review";

/** One move to the trash made from the review queue. */
export type HistoryBatch = {
  id: number;
  status: "running" | "completed" | "cancelled" | "failed";
  started_at: string;
  finished_at: string | null;
  error_message: string | null;
  total: number;
  trashed: number;
  trashed_bytes: number;
  restored: number;
  undoable: number;
  undoable_bytes: number;
  not_moved: number;
};

export type UndoStatus =
  | "pending"
  | "restored"
  | "already_back"
  | "gone"
  | "not_owned"
  | "failed"
  | "not_done"
  | "unknown";

/** One file of a move, with what happened to it since. */
export type HistoryItem = {
  action_id: number;
  file_id: string;
  name: string;
  mime_type: string;
  bytes: number;
  reason: Reason;
  shared: boolean;
  trash_status: "pending" | "trashed" | "skipped" | "failed" | "not_done" | "unknown";
  trash_message: string | null;
  acted_at: string | null;
  restored_at: string | null;
  undo_status: UndoStatus | null;
  undo_message: string | null;
  undo_at: string | null;
  can_undo: boolean;
};

export type RestoreProgress = {
  restore_id: number;
  total: number;
  done: number;
  restored: number;
  skipped: number;
  failed: number;
  waiting_seconds: number | null;
};

export type RestoreReport = {
  id: number;
  trash_batch_id: number | null;
  status: "running" | "completed" | "cancelled" | "failed";
  started_at: string;
  finished_at: string | null;
  error_message: string | null;
  total: number;
  restored: number;
  restored_bytes: number;
  already_back: number;
  gone: number;
  not_owned: number;
  failed: number;
  not_done: number;
  problems: { file_id: string; name: string; status: UndoStatus; message: string | null }[];
};

export type RestoreStatus = {
  running: boolean;
  progress: RestoreProgress | null;
  latest: RestoreReport | null;
};

/** Undo every file of one move, or one file. */
export type RestoreScope = { batch: number } | { action: number };

export function getHistory(): Promise<HistoryBatch[]> {
  return invoke<HistoryBatch[]>("get_history");
}

export function getHistoryBatch(batchId: number): Promise<HistoryItem[]> {
  return invoke<HistoryItem[]>("get_history_batch", { batchId });
}

export function startRestore(scope: RestoreScope): Promise<number> {
  return invoke<number>("start_restore", { scope });
}

export function cancelRestore(): Promise<void> {
  return invoke("cancel_restore");
}

export function getRestoreStatus(): Promise<RestoreStatus> {
  return invoke<RestoreStatus>("get_restore_status");
}

/** Google keeps trashed files for 30 days. */
export const TRASH_DAYS = 30;

/** The day Google may empty a file from the trash, or null if unknown. */
export function trashEndsAt(actedAt: string | null): Date | null {
  if (!actedAt) return null;
  const moved = new Date(actedAt);
  if (Number.isNaN(moved.getTime())) return null;
  return new Date(moved.getTime() + TRASH_DAYS * 24 * 60 * 60 * 1000);
}

export type ItemState = { label: string; tone: "trash" | "back" | "gone" | "muted" | "problem"; note: string | null };

/** Where a file stands now, in plain words, for the History list. */
export function itemState(item: HistoryItem): ItemState {
  if (item.trash_status !== "trashed" && item.trash_status !== "unknown") {
    return { label: "Not moved", tone: "muted", note: item.trash_message };
  }
  switch (item.undo_status) {
    case "restored":
      return { label: "Put back", tone: "back", note: item.undo_message };
    case "already_back":
      return { label: "Back in Drive", tone: "back", note: item.undo_message };
    case "gone":
      return { label: "Gone from trash", tone: "gone", note: item.undo_message };
    case "not_owned":
      return { label: "Not yours now", tone: "muted", note: item.undo_message };
    case "failed":
    case "not_done":
    case "unknown":
      return { label: "In trash", tone: "problem", note: item.undo_message };
    default:
      return item.trash_status === "unknown"
        ? { label: "Unclear", tone: "problem", note: item.trash_message }
        : { label: "In trash", tone: "trash", note: null };
  }
}
