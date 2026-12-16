import { useCallback, useEffect, useRef, useState, type ReactNode } from "react";
import {
  cancelDriveScan,
  formatBytes,
  formatCount,
  formatDate,
  getScanProgress,
  getScanSummary,
  openInDrive,
  startDriveScan,
  type DuplicateSet,
  type FileItem,
  type ScanProgressView,
  type ScanRunInfo,
  type ScanSummary,
} from "../lib/scan";

const POLL_MS = 700;

type ListName = "duplicates" | "large" | "unused";

/** True when Google refused the scan because the sign-in has no Drive permission. */
function needsDrivePermission(run: ScanRunInfo): boolean {
  if (run.error_code) return run.error_code === "missing_scope";
  // Scans saved before Tidy recorded a code only have the message.
  const message = run.error_message;
  if (!message) return false;
  return (
    message.includes("permission to read your Drive") ||
    message.includes("insufficient authentication scopes")
  );
}

const DRIVE_PERMISSION_HELP =
  "Your Google sign-in doesn't let Tidy read your Drive. This usually happens when the Google Drive box is left unticked on Google's page. Reconnect and leave that box ticked.";

export function ScanPage({
  connected,
  icon,
  onScanEnded,
  onReconnect,
  reconnecting,
  onOpenReview,
}: {
  connected: boolean;
  icon: ReactNode;
  onScanEnded: () => void;
  onReconnect: () => void;
  reconnecting: boolean;
  onOpenReview: () => void;
}) {
  const [progress, setProgress] = useState<ScanProgressView | null>(null);
  const [summary, setSummary] = useState<ScanSummary | null>(null);
  const [loaded, setLoaded] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [starting, setStarting] = useState(false);
  const [cancelling, setCancelling] = useState(false);
  const [list, setList] = useState<ListName>("duplicates");
  const wasRunning = useRef(false);
  const wasReconnecting = useRef(false);
  // After a reconnect, the old permission failure no longer applies, so the
  // page offers a fresh scan instead of another reconnect.
  const [reconnectedAfter, setReconnectedAfter] = useState<number | null>(null);

  const loadSummary = useCallback(async () => {
    try {
      setSummary(await getScanSummary());
    } catch (reason) {
      setError(String(reason));
    }
  }, []);

  const loadProgress = useCallback(async () => {
    try {
      const next = await getScanProgress();
      setProgress(next);
      return next;
    } catch (reason) {
      setError(String(reason));
      return null;
    }
  }, []);

  useEffect(() => {
    void Promise.all([loadProgress(), loadSummary()]).then(() => setLoaded(true));
  }, [loadProgress, loadSummary]);

  const running = progress?.running ?? false;

  // Poll while a scan runs. When it ends, load the new results and let the
  // app recheck the sign-in, which a failed scan may have run into.
  useEffect(() => {
    if (running) {
      wasRunning.current = true;
      const timer = window.setInterval(() => void loadProgress(), POLL_MS);
      return () => window.clearInterval(timer);
    }
    if (wasRunning.current) {
      wasRunning.current = false;
      setCancelling(false);
      void loadSummary();
      onScanEnded();
    }
    return undefined;
  }, [running, loadProgress, loadSummary, onScanEnded]);

  useEffect(() => {
    if (wasReconnecting.current && !reconnecting && connected) {
      setReconnectedAfter(progress?.latest?.id ?? null);
    }
    wasReconnecting.current = reconnecting;
  }, [reconnecting, connected, progress]);

  async function start() {
    setError(null);
    setStarting(true);
    try {
      await startDriveScan();
      await loadProgress();
    } catch (reason) {
      setError(String(reason));
    } finally {
      setStarting(false);
    }
  }

  async function cancel() {
    setCancelling(true);
    try {
      await cancelDriveScan();
    } catch (reason) {
      setError(String(reason));
      setCancelling(false);
    }
  }

  function open(fileId: string) {
    openInDrive(fileId).catch((reason: unknown) => setError(String(reason)));
  }

  const latest = progress?.latest ?? null;
  const lastTryNote =
    !running && latest && summary && latest.id > summary.scan.id && latest.status !== "completed"
      ? latest
      : null;
  const failedWithoutResults =
    !running && !summary && latest && latest.status === "failed" ? latest : null;

  if (!loaded) {
    return <div className="scan-page" aria-busy="true" />;
  }

  const failedRun = failedWithoutResults ?? lastTryNote;
  const permissionProblem =
    failedRun !== null &&
    failedRun.id !== reconnectedAfter &&
    needsDrivePermission(failedRun);
  const reconnectButton = (
    <button
      className="primary-action scan-start"
      type="button"
      onClick={onReconnect}
      disabled={reconnecting}
    >
      {reconnecting ? "Waiting for Google…" : "Reconnect Google account"} <span>→</span>
    </button>
  );

  if (!summary && !running) {
    return (
      <div className="empty-page">
        {error ? <ErrorNote message={error} /> : null}
        <section className="empty-state">
          <span className="empty-icon" aria-hidden="true">{icon}</span>
          <h1>
            {permissionProblem
              ? "Tidy can't read your Drive yet"
              : failedWithoutResults
                ? "The scan stopped"
                : "No scans yet"}
          </h1>
          <p>
            {permissionProblem
              ? DRIVE_PERMISSION_HELP
              : failedWithoutResults && failedWithoutResults.id === reconnectedAfter
                ? "You reconnected your Google account. Try the scan again."
                : (failedWithoutResults?.error_message ??
                "Scan your Drive's file details to find duplicates, large files and files you no longer open.")}
          </p>
          {connected && permissionProblem ? (
            reconnectButton
          ) : connected ? (
            <button className="primary-action scan-start" type="button" onClick={start} disabled={starting}>
              {starting ? "Starting…" : failedWithoutResults ? "Try again" : "Start scan"} <span>→</span>
            </button>
          ) : (
            <span className="soon-pill">Connect your Google account on Overview to scan</span>
          )}
          <span className="scan-promise">Tidy only reads file details. Nothing in your Drive changes.</span>
        </section>
      </div>
    );
  }

  return (
    <div className="scan-page">
      {error ? <ErrorNote message={error} /> : null}

      {running ? (
        <section className="scan-progress" aria-live="polite">
          <span className="scan-spinner" aria-hidden="true" />
          <div>
            <h2>Scanning your Drive…</h2>
            <p>
              {formatCount(progress?.progress?.files_seen ?? 0)} files found so far.
              {progress?.progress?.waiting_seconds
                ? ` Google asked Tidy to slow down, trying again in ${progress.progress.waiting_seconds}s.`
                : " Large Drives can take a few minutes."}
            </p>
          </div>
          <button className="secondary-action" type="button" onClick={cancel} disabled={cancelling}>
            {cancelling ? "Stopping…" : "Cancel"}
          </button>
        </section>
      ) : null}

      {lastTryNote ? (
        <div className="notice-banner notice-banner-info scan-note" role="status">
          <span>
            {lastTryNote.status === "cancelled"
              ? "The last scan was cancelled."
              : permissionProblem
                ? `The last scan stopped. ${DRIVE_PERMISSION_HELP}`
                : `The last scan stopped: ${lastTryNote.error_message ?? "unknown error"}`}{" "}
            These results are from {formatDate(summary?.scan.finished_at)}.
          </span>
          {permissionProblem && connected ? (
            <button className="link-button" type="button" onClick={onReconnect} disabled={reconnecting}>
              {reconnecting ? "Waiting for Google…" : "Reconnect"}
            </button>
          ) : null}
        </div>
      ) : null}

      {summary ? (
        <Results
          summary={summary}
          running={running}
          starting={starting}
          connected={connected}
          list={list}
          onList={setList}
          onScan={start}
          onOpen={open}
          onOpenReview={onOpenReview}
        />
      ) : null}
    </div>
  );
}

function ErrorNote({ message }: { message: string }) {
  return (
    <div className="notice-banner scan-note" role="alert">
      <span>{message}</span>
    </div>
  );
}

function Results({
  summary,
  running,
  starting,
  connected,
  list,
  onList,
  onScan,
  onOpen,
  onOpenReview,
}: {
  summary: ScanSummary;
  running: boolean;
  starting: boolean;
  connected: boolean;
  list: ListName;
  onList: (name: ListName) => void;
  onScan: () => void;
  onOpen: (fileId: string) => void;
  onOpenReview: () => void;
}) {
  const { storage, duplicates, large, unused } = summary;
  const hasSuggestions = duplicates.sets > 0 || large.count > 0 || unused.count > 0;
  const usedShare =
    storage.limit && storage.usage != null ? Math.min(100, (storage.usage / storage.limit) * 100) : null;

  const cards: { name: ListName; label: string; value: string; detail: string }[] = [
    {
      name: "duplicates",
      label: "Duplicate copies",
      value: formatBytes(duplicates.wasted_bytes),
      detail: `${formatCount(duplicates.extra_copies)} extra ${duplicates.extra_copies === 1 ? "copy" : "copies"} in ${formatCount(duplicates.sets)} ${duplicates.sets === 1 ? "set" : "sets"}`,
    },
    {
      name: "large",
      label: `Over ${formatBytes(summary.large_threshold_bytes)}`,
      value: formatBytes(large.bytes),
      detail: `${formatCount(large.count)} large ${large.count === 1 ? "file" : "files"}`,
    },
    {
      name: "unused",
      label: "Not used in a year",
      value: formatBytes(unused.bytes),
      detail: `${formatCount(unused.count)} ${unused.count === 1 ? "file" : "files"} not opened or changed`,
    },
  ];

  return (
    <div className={running ? "scan-results is-stale" : "scan-results"}>
      <section className="scan-head">
        <div>
          <span className="eyebrow">Last scan · {formatDate(summary.scan.finished_at)}</span>
          <h2>
            {formatCount(summary.files)} files, {formatBytes(summary.total_bytes)}
          </h2>
          <p>
            {formatCount(summary.folders)} folders and {formatCount(summary.google_files)} Google Docs, Sheets and
            Slides. Only files you own are counted.
          </p>
        </div>
        <div className="scan-head-actions">
          {connected && !running ? (
            <button className="secondary-action" type="button" onClick={onScan} disabled={starting}>
              {starting ? "Starting…" : "Scan again"}
            </button>
          ) : null}
          {hasSuggestions && !running ? (
            <button className="modal-primary-action" type="button" onClick={onOpenReview}>
              Review and clean up
            </button>
          ) : null}
        </div>
      </section>

      <section className="scan-cards">
        <article className="scan-card storage-card">
          <span className="card-index">Storage</span>
          <strong>{formatBytes(storage.usage)}</strong>
          <span>
            {storage.limit ? `used of ${formatBytes(storage.limit).replace(" ", "\u00a0")}` : "used, no storage limit"}
          </span>
          {usedShare != null ? (
            <span className="storage-bar" aria-hidden="true">
              <span style={{ width: `${usedShare}%` }} />
            </span>
          ) : null}
          {storage.usage_in_trash ? (
            <small>{formatBytes(storage.usage_in_trash)} is in the trash</small>
          ) : null}
        </article>
        {cards.map((card) => (
          <button
            className={`scan-card scan-card-button ${list === card.name ? "selected" : ""}`}
            key={card.name}
            type="button"
            onClick={() => onList(card.name)}
            aria-pressed={list === card.name}
          >
            <span className="card-index">{card.label}</span>
            <strong>{card.value}</strong>
            <span>{card.detail}</span>
          </button>
        ))}
      </section>

      <section className="scan-list">
        {list === "duplicates" ? (
          <DuplicateList sets={duplicates.top} total={duplicates.sets} onOpen={onOpen} />
        ) : (
          <FileList
            files={list === "large" ? large.top : unused.top}
            total={list === "large" ? large.count : unused.count}
            emptyText={
              list === "large"
                ? `No files over ${formatBytes(summary.large_threshold_bytes)}.`
                : "Every file was opened or changed in the last year."
            }
            showLastUsed={list === "unused"}
            onOpen={onOpen}
          />
        )}
      </section>

      <p className="scan-footnote">
        Google Docs, Sheets and Slides have no checksum, so they are not checked for copies. The scan only read file
        details; nothing in your Drive changed. Clicking a file opens it in Drive. To clean up, pick files in the
        review queue.
      </p>
    </div>
  );
}

function shownOf(shown: number, total: number) {
  return total > shown ? (
    <p className="scan-more">Showing the biggest {shown} of {formatCount(total)}.</p>
  ) : null;
}

function FileRow({ file, date, onOpen }: { file: FileItem; date: string; onOpen: (id: string) => void }) {
  return (
    <li>
      <button className="file-row" type="button" onClick={() => onOpen(file.id)} title="Open in Drive">
        <span className="file-name">{file.name || "Untitled"}</span>
        <span className="file-meta">
          {file.folder ? `in ${file.folder}` : "My Drive"} · {date}
        </span>
        <span className="file-size">{formatBytes(file.bytes)}</span>
      </button>
    </li>
  );
}

function FileList({
  files,
  total,
  emptyText,
  showLastUsed,
  onOpen,
}: {
  files: FileItem[];
  total: number;
  emptyText: string;
  showLastUsed: boolean;
  onOpen: (id: string) => void;
}) {
  if (files.length === 0) {
    return <p className="scan-empty">{emptyText}</p>;
  }
  return (
    <>
      <ul className="file-list">
        {files.map((file) => (
          <FileRow
            key={file.id}
            file={file}
            date={
              showLastUsed
                ? `last used ${formatDate(file.last_used)}`
                : `changed ${formatDate(file.modified_time)}`
            }
            onOpen={onOpen}
          />
        ))}
      </ul>
      {shownOf(files.length, total)}
    </>
  );
}

function DuplicateList({
  sets,
  total,
  onOpen,
}: {
  sets: DuplicateSet[];
  total: number;
  onOpen: (id: string) => void;
}) {
  if (sets.length === 0) {
    return <p className="scan-empty">No duplicate copies found.</p>;
  }
  return (
    <>
      <ul className="duplicate-list">
        {sets.map((set) => (
          <li className="duplicate-set" key={set.files[0]?.id ?? set.size}>
            <div className="duplicate-head">
              <strong>{set.files[0]?.name ?? "Untitled"}</strong>
              <span>
                {set.copies} copies of {formatBytes(set.size)} · {formatBytes(set.wasted_bytes)} extra
              </span>
            </div>
            <ul className="file-list">
              {set.files.map((file) => (
                <FileRow
                  key={file.id}
                  file={file}
                  date={`changed ${formatDate(file.modified_time)}`}
                  onOpen={onOpen}
                />
              ))}
            </ul>
          </li>
        ))}
      </ul>
      {shownOf(sets.length, total)}
    </>
  );
}
