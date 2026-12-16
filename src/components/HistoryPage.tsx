import { useCallback, useEffect, useRef, useState, type ReactNode } from "react";
import { BackToTop } from "./BackToTop";
import { formatBytes, formatCount, openInDrive } from "../lib/scan";
import { openDriveTrash } from "../lib/review";
import {
  cancelRestore,
  getHistory,
  getHistoryBatch,
  getRestoreStatus,
  itemState,
  startRestore,
  trashEndsAt,
  type HistoryBatch,
  type HistoryItem,
  type RestoreReport,
  type RestoreScope,
  type RestoreStatus,
} from "../lib/history";

const POLL_MS = 700;

const REASON_LABELS: Record<string, string> = {
  duplicate: "Duplicate copy",
  large: "Large file",
  unused: "Not used in a year",
};

function plural(count: number, one: string, many: string) {
  return `${formatCount(count)} ${count === 1 ? one : many}`;
}

function formatWhen(value: string | null | undefined): string {
  if (!value) return "unknown time";
  const date = new Date(value);
  if (Number.isNaN(date.getTime())) return "unknown time";
  return date.toLocaleString(undefined, {
    year: "numeric",
    month: "short",
    day: "numeric",
    hour: "2-digit",
    minute: "2-digit",
  });
}

function formatDay(date: Date): string {
  return date.toLocaleDateString(undefined, { year: "numeric", month: "short", day: "numeric" });
}

/** What the confirm dialog is about to undo. */
type Pending = { scope: RestoreScope; count: number; bytes: number; title: string; oldest: string | null };

export function HistoryPage({
  connected,
  icon,
  onOpenReview,
  onReconnect,
  reconnecting,
}: {
  connected: boolean;
  icon: ReactNode;
  onOpenReview: () => void;
  onReconnect: () => void;
  reconnecting: boolean;
}) {
  const [batches, setBatches] = useState<HistoryBatch[] | null>(null);
  const [items, setItems] = useState<Map<number, HistoryItem[]>>(new Map());
  const [open, setOpen] = useState<Set<number>>(new Set());
  const [status, setStatus] = useState<RestoreStatus | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [pending, setPending] = useState<Pending | null>(null);
  const [starting, setStarting] = useState(false);
  const [stopping, setStopping] = useState(false);
  const [result, setResult] = useState<RestoreReport | null>(null);
  const wasRunning = useRef(false);
  const openRef = useRef(open);
  openRef.current = open;

  const loadItems = useCallback(async (batchId: number) => {
    try {
      const next = await getHistoryBatch(batchId);
      setItems((current) => new Map(current).set(batchId, next));
    } catch (reason) {
      setError(String(reason));
    }
  }, []);

  const loadHistory = useCallback(async () => {
    try {
      const next = await getHistory();
      setBatches(next);
      // Refresh the files of every batch that is open.
      await Promise.all([...openRef.current].map((id) => loadItems(id)));
      return next;
    } catch (reason) {
      setError(String(reason));
      setBatches((current) => current ?? []);
      return null;
    }
  }, [loadItems]);

  const loadStatus = useCallback(async () => {
    try {
      const next = await getRestoreStatus();
      setStatus(next);
      return next;
    } catch (reason) {
      setError(String(reason));
      return null;
    }
  }, []);

  useEffect(() => {
    void Promise.all([loadStatus(), loadHistory()]).then(([first, list]) => {
      if (first && !first.running && first.latest?.status === "failed") {
        setResult(first.latest);
      }
      // The newest move starts open.
      if (list && list.length > 0) {
        setOpen(new Set([list[0].id]));
        void loadItems(list[0].id);
      }
    });
  }, [loadHistory, loadStatus, loadItems]);

  const running = status?.running ?? false;

  useEffect(() => {
    if (running) {
      wasRunning.current = true;
      const timer = window.setInterval(() => void loadStatus(), POLL_MS);
      return () => window.clearInterval(timer);
    }
    if (wasRunning.current) {
      wasRunning.current = false;
      setStopping(false);
      setResult(status?.latest ?? null);
      void loadHistory();
    }
    return undefined;
  }, [running, status, loadStatus, loadHistory]);

  function toggle(batchId: number) {
    setOpen((current) => {
      const next = new Set(current);
      if (next.has(batchId)) {
        next.delete(batchId);
      } else {
        next.add(batchId);
        if (!items.has(batchId)) void loadItems(batchId);
      }
      return next;
    });
  }

  function askBatch(batch: HistoryBatch) {
    setPending({
      scope: { batch: batch.id },
      count: batch.undoable,
      bytes: batch.undoable_bytes,
      title: `the move on ${formatWhen(batch.started_at)}`,
      oldest: batch.started_at,
    });
  }

  function askFile(item: HistoryItem) {
    setPending({
      scope: { action: item.action_id },
      count: 1,
      bytes: item.bytes,
      title: item.name || "Untitled",
      oldest: item.acted_at,
    });
  }

  async function confirmRestore() {
    if (!pending) return;
    setStarting(true);
    setError(null);
    try {
      await startRestore(pending.scope);
      wasRunning.current = true;
      setPending(null);
      setResult(null);
      await loadStatus();
    } catch (reason) {
      setPending(null);
      setError(String(reason));
    } finally {
      setStarting(false);
    }
  }

  async function stop() {
    setStopping(true);
    try {
      await cancelRestore();
    } catch (reason) {
      setError(String(reason));
      setStopping(false);
    }
  }

  function openFile(fileId: string) {
    openInDrive(fileId).catch((reason: unknown) => setError(String(reason)));
  }

  function openTrash() {
    openDriveTrash().catch((reason: unknown) => setError(String(reason)));
  }

  if (batches === null) {
    return <div className="scan-page" aria-busy="true" />;
  }

  if (batches.length === 0) {
    return (
      <div className="empty-page">
        {error ? <Banner message={error} /> : null}
        <section className="empty-state">
          <span className="empty-icon" aria-hidden="true">{icon}</span>
          <h1>No changes yet</h1>
          <p>
            When you move files to Drive's trash from the review queue, each move is listed here, and you can put the
            files back for 30 days.
          </p>
          <button className="primary-action scan-start" type="button" onClick={onOpenReview}>
            Go to review queue <span>→</span>
          </button>
        </section>
      </div>
    );
  }

  const showReconnect =
    connected && result?.status === "failed" && (result.error_message ?? "").includes("Reconnect");
  const busy = running || starting;

  return (
    <div className="scan-page history-page has-back-to-top">
      {error ? <Banner message={error} /> : null}

      {running ? (
        <section className="scan-progress" aria-live="polite">
          <span className="scan-spinner" aria-hidden="true" />
          <div>
            <h2>Putting files back from Drive's trash…</h2>
            <p>
              {formatCount(status?.progress?.done ?? 0)} of {formatCount(status?.progress?.total ?? 0)} done.
              {status?.progress?.waiting_seconds
                ? ` Google asked Tidy to slow down, trying again in ${status.progress.waiting_seconds}s.`
                : " Tidy checks each file before putting it back."}
            </p>
          </div>
          <button className="secondary-action" type="button" onClick={stop} disabled={stopping}>
            {stopping ? "Stopping…" : "Stop"}
          </button>
        </section>
      ) : null}

      {result && !running ? (
        <RestoreResult
          report={result}
          onDismiss={() => setResult(null)}
          onReconnect={showReconnect ? onReconnect : null}
          reconnecting={reconnecting}
        />
      ) : null}

      <section className="scan-head">
        <div>
          <span className="eyebrow">{plural(batches.length, "move", "moves")} so far</span>
          <h2>What Tidy moved to the trash</h2>
          <p>
            Each move from the review queue, newest first. Google keeps trashed files for 30 days, so you can put them
            back until then. Tidy never empties the trash or deletes anything for good.
          </p>
        </div>
      </section>

      <ul className="history-list">
        {batches.map((batch) => (
          <BatchCard
            key={batch.id}
            batch={batch}
            open={open.has(batch.id)}
            items={items.get(batch.id) ?? null}
            busy={busy}
            connected={connected}
            onToggle={() => toggle(batch.id)}
            onUndoBatch={() => askBatch(batch)}
            onUndoFile={askFile}
            onOpenFile={openFile}
            onOpenTrash={openTrash}
          />
        ))}
      </ul>

      <p className="scan-footnote">
        Undo reads each file from Drive first. It only puts back files Tidy moved and you still own. Files put back
        show up in the review queue again after your next scan.
      </p>

      <div className="review-dock history-dock">
        <BackToTop />
      </div>

      {pending ? (
        <UndoDialog pending={pending} starting={starting} onCancel={() => setPending(null)} onConfirm={confirmRestore} />
      ) : null}
    </div>
  );
}

function Banner({ message }: { message: string }) {
  return (
    <div className="notice-banner scan-note" role="alert">
      <span>{message}</span>
    </div>
  );
}

function batchHeadline(batch: HistoryBatch): string {
  const moved =
    batch.trashed > 0
      ? `${plural(batch.trashed, "file", "files")} moved to the trash · ${formatBytes(batch.trashed_bytes)}`
      : "No files moved";
  return moved;
}

function batchNote(batch: HistoryBatch): string {
  const parts: string[] = [];
  if (batch.restored > 0) parts.push(`${formatCount(batch.restored)} put back`);
  if (batch.undoable > 0) parts.push(`${formatCount(batch.undoable)} still in the trash`);
  if (batch.not_moved > 0) parts.push(`${formatCount(batch.not_moved)} not moved`);
  if (batch.status === "cancelled") parts.push("stopped part way");
  if (batch.status === "failed") parts.push("Tidy stopped before the end");
  return parts.join(" · ");
}

function BatchCard({
  batch,
  open,
  items,
  busy,
  connected,
  onToggle,
  onUndoBatch,
  onUndoFile,
  onOpenFile,
  onOpenTrash,
}: {
  batch: HistoryBatch;
  open: boolean;
  items: HistoryItem[] | null;
  busy: boolean;
  connected: boolean;
  onToggle: () => void;
  onUndoBatch: () => void;
  onUndoFile: (item: HistoryItem) => void;
  onOpenFile: (id: string) => void;
  onOpenTrash: () => void;
}) {
  const ends = trashEndsAt(batch.started_at);
  const expired = ends !== null && ends.getTime() < Date.now();
  return (
    <li className={`history-batch ${open ? "open" : ""}`}>
      <div className="history-batch-head">
        <button className="history-toggle" type="button" aria-expanded={open} onClick={onToggle}>
          <svg viewBox="0 0 24 24" aria-hidden="true">
            <path d="m9 6 6 6-6 6" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round" />
          </svg>
          <span className="history-batch-text">
            <span className="history-when">{formatWhen(batch.started_at)}</span>
            <strong>{batchHeadline(batch)}</strong>
            <span className="history-note">{batchNote(batch)}</span>
          </span>
        </button>
        <div className="history-batch-actions">
          {batch.undoable > 0 ? (
            <button
              className="secondary-action"
              type="button"
              onClick={onUndoBatch}
              disabled={busy || !connected}
              title={connected ? undefined : "Connect your Google account first"}
            >
              Put back {plural(batch.undoable, "file", "files")}
            </button>
          ) : null}
        </div>
      </div>
      {batch.undoable > 0 && expired ? (
        <p className="history-warning">
          This move is more than 30 days old, so Google may have emptied these files from the trash already.
        </p>
      ) : null}
      {batch.error_message ? <p className="history-warning">{batch.error_message}</p> : null}
      {open ? (
        items === null ? (
          <p className="scan-empty">Loading files…</p>
        ) : (
          <ul className="file-list history-files">
            {items.map((item) => (
              <HistoryRow
                key={item.action_id}
                item={item}
                busy={busy}
                connected={connected}
                onUndo={() => onUndoFile(item)}
                onOpen={() => onOpenFile(item.file_id)}
              />
            ))}
          </ul>
        )
      ) : null}
      {open && batch.trashed > 0 ? (
        <div className="history-batch-foot">
          <button className="link-button" type="button" onClick={onOpenTrash}>
            Open Drive's trash
          </button>
        </div>
      ) : null}
    </li>
  );
}

function HistoryRow({
  item,
  busy,
  connected,
  onUndo,
  onOpen,
}: {
  item: HistoryItem;
  busy: boolean;
  connected: boolean;
  onUndo: () => void;
  onOpen: () => void;
}) {
  const state = itemState(item);
  const reachedTrash = item.trash_status === "trashed" || item.trash_status === "unknown";
  const when =
    state.tone === "back" && (item.undo_at || item.restored_at)
      ? `put back ${formatWhen(item.undo_at ?? item.restored_at)}`
      : reachedTrash && item.acted_at
        ? `moved ${formatWhen(item.acted_at)}`
        : null;
  const canOpen = state.tone === "back";
  return (
    <li className="history-row">
      <div className="history-row-text">
        <span className="file-name">
          {item.name || "Untitled"}
          {item.shared ? <span className="pick-badge shared">Shared</span> : null}
        </span>
        <span className="file-meta">
          {REASON_LABELS[item.reason] ?? item.reason}
          {when ? ` · ${when}` : ""}
        </span>
        {state.note ? <span className="history-row-note">{state.note}</span> : null}
      </div>
      <span className="file-size">{formatBytes(item.bytes)}</span>
      <span className={`history-state tone-${state.tone}`}>{state.label}</span>
      <div className="history-row-action">
        {item.can_undo ? (
          <button className="link-button" type="button" onClick={onUndo} disabled={busy || !connected}>
            Put back
          </button>
        ) : canOpen ? (
          <button className="link-button" type="button" onClick={onOpen}>
            Open
          </button>
        ) : null}
      </div>
    </li>
  );
}

function RestoreResult({
  report,
  onDismiss,
  onReconnect,
  reconnecting,
}: {
  report: RestoreReport;
  onDismiss: () => void;
  onReconnect: (() => void) | null;
  reconnecting: boolean;
}) {
  const [showProblems, setShowProblems] = useState(false);
  const left = report.total - report.restored;
  const back =
    report.restored > 0
      ? `Put back ${plural(report.restored, "file", "files")} (${formatBytes(report.restored_bytes)}) from Drive's trash.`
      : "No files were put back.";
  const headline =
    report.status === "cancelled"
      ? `Stopped. ${back}`
      : report.status === "failed"
        ? `Tidy stopped before the end. ${back}`
        : back;
  const trouble = report.status === "failed" || report.failed > 0 || report.not_done > 0;
  return (
    <section className={`review-result ${trouble ? "has-problems" : ""}`} role="status">
      <div className="review-result-head">
        <div>
          <strong>{headline}</strong>
          {report.error_message ? <p>{report.error_message}</p> : null}
          {left > 0 ? (
            <p>
              {plural(left, "file was", "files were")} not put back.{" "}
              <button className="link-button inline-link" type="button" onClick={() => setShowProblems(!showProblems)}>
                {showProblems ? "Hide why" : "See why"}
              </button>
            </p>
          ) : null}
        </div>
        <div className="review-result-actions">
          {onReconnect ? (
            <button className="secondary-action" type="button" onClick={onReconnect} disabled={reconnecting}>
              {reconnecting ? "Waiting for Google…" : "Reconnect"}
            </button>
          ) : null}
          <button className="link-button" type="button" onClick={onDismiss}>
            Dismiss
          </button>
        </div>
      </div>
      {showProblems && report.problems.length > 0 ? (
        <ul className="review-problems">
          {report.problems.map((problem) => (
            <li key={problem.file_id}>
              <span className="file-name">{problem.name || "Untitled"}</span>
              <span className="file-meta">{problem.message ?? problem.status}</span>
            </li>
          ))}
        </ul>
      ) : null}
    </section>
  );
}

function UndoDialog({
  pending,
  starting,
  onCancel,
  onConfirm,
}: {
  pending: Pending;
  starting: boolean;
  onCancel: () => void;
  onConfirm: () => void;
}) {
  useEffect(() => {
    function onKey(event: KeyboardEvent) {
      if (event.key === "Escape" && !starting) onCancel();
    }
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [onCancel, starting]);

  const ends = trashEndsAt(pending.oldest);
  const isBatch = "batch" in pending.scope;
  return (
    <div className="modal-backdrop" role="presentation">
      <div className="modal modal-narrow review-confirm" role="dialog" aria-modal="true" aria-labelledby="history-confirm-title">
        <div className="modal-header">
          <div>
            <span className="modal-kicker">Undo</span>
            <h2 id="history-confirm-title">Put back {plural(pending.count, "file", "files")} from Drive's trash?</h2>
          </div>
        </div>
        <div className="review-confirm-total">
          <strong>{formatBytes(pending.bytes)}</strong>
          <span>{isBatch ? `Every file still in the trash from ${pending.title}` : pending.title}</span>
        </div>
        <ul className="review-confirm-notes">
          <li>Each file goes back where it was in your Drive, and people it was shared with can open it again.</li>
          <li>Tidy reads each file first and leaves it alone if it's already back, gone from the trash, or not yours.</li>
          {ends && ends.getTime() < Date.now() ? (
            <li>This is more than 30 days old, so Google may have emptied some files from the trash already.</li>
          ) : ends ? (
            <li>Google keeps these in the trash until about {formatDay(ends)}.</li>
          ) : null}
        </ul>
        <div className="modal-actions">
          <button className="secondary-action" type="button" onClick={onCancel} disabled={starting} autoFocus>
            Cancel
          </button>
          <button className="modal-primary-action" type="button" onClick={onConfirm} disabled={starting}>
            {starting ? "Starting…" : `Put back ${plural(pending.count, "file", "files")}`}
          </button>
        </div>
      </div>
    </div>
  );
}
