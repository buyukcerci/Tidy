import { useCallback, useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import { formatBytes, formatCount, formatDate, openInDrive, type FileItem } from "../lib/scan";
import {
  cancelTrash,
  getReviewQueue,
  getTrashStatus,
  openDriveTrash,
  startTrash,
  suggestedDuplicatePicks,
  type BatchReport,
  type Reason,
  type ReviewQueue,
  type ReviewSet,
  type TrashStatus,
} from "../lib/review";
import {
  DATE_LABELS,
  NO_EXTENSION,
  NO_FILTERS,
  SIZE_LABELS,
  extensionCounts,
  fileMatches,
  filtersActive,
  type DateRange,
  type Filters,
  type SizeRange,
} from "../lib/reviewFilter";

const POLL_MS = 700;
// How far down the page the back-to-top button appears.
const TOP_BUTTON_AFTER_PX = 600;

type Picked = { file: FileItem; reason: Reason };
type Selection = Map<string, Picked>;

const TAB_LABELS: Record<Reason, string> = {
  duplicate: "Duplicate copies",
  large: "Large files",
  unused: "Not used in a year",
};

function plural(count: number, one: string, many: string) {
  return `${formatCount(count)} ${count === 1 ? one : many}`;
}

export function ReviewPage({
  connected,
  icon,
  onOpenScan,
  onReconnect,
  reconnecting,
}: {
  connected: boolean;
  icon: ReactNode;
  onOpenScan: () => void;
  onReconnect: () => void;
  reconnecting: boolean;
}) {
  const [queue, setQueue] = useState<ReviewQueue | null>(null);
  const [status, setStatus] = useState<TrashStatus | null>(null);
  const [loaded, setLoaded] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [tab, setTab] = useState<Reason>("duplicate");
  const [selection, setSelection] = useState<Selection>(new Map());
  const [confirming, setConfirming] = useState(false);
  const [starting, setStarting] = useState(false);
  const [stopping, setStopping] = useState(false);
  const [result, setResult] = useState<BatchReport | null>(null);
  const wasRunning = useRef(false);
  const [scrolledDown, setScrolledDown] = useState(false);
  const [filters, setFilters] = useState<Filters>(NO_FILTERS);

  useEffect(() => {
    const check = () => setScrolledDown(window.scrollY > TOP_BUTTON_AFTER_PX);
    check();
    window.addEventListener("scroll", check, { passive: true });
    return () => window.removeEventListener("scroll", check);
  }, []);

  function backToTop() {
    const reduce = window.matchMedia("(prefers-reduced-motion: reduce)").matches;
    window.scrollTo({ top: 0, behavior: reduce ? "auto" : "smooth" });
  }

  const loadQueue = useCallback(async (preselect: boolean) => {
    try {
      const next = await getReviewQueue();
      setQueue(next);
      setSelection((current) => {
        if (!next) return new Map();
        if (preselect) {
          return new Map(
            suggestedDuplicatePicks(next.duplicates).map((file) => [file.id, { file, reason: "duplicate" }])
          );
        }
        // Keep only picks that are still in the results.
        const ids = new Set<string>();
        next.duplicates.forEach((set) => set.files.forEach((file) => ids.add(file.id)));
        next.large.top.forEach((file) => ids.add(file.id));
        next.unused.top.forEach((file) => ids.add(file.id));
        return new Map([...current].filter(([id]) => ids.has(id)));
      });
    } catch (reason) {
      setError(String(reason));
    }
  }, []);

  const loadStatus = useCallback(async () => {
    try {
      const next = await getTrashStatus();
      setStatus(next);
      return next;
    } catch (reason) {
      setError(String(reason));
      return null;
    }
  }, []);

  useEffect(() => {
    void Promise.all([loadStatus(), loadQueue(true)]).then(([first]) => {
      // A batch that Tidy could not finish last time is shown once.
      if (first && !first.running && first.latest?.status === "failed") {
        setResult(first.latest);
      }
      setLoaded(true);
    });
  }, [loadQueue, loadStatus]);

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
      // Moved files leave the results, so only the picks that were not
      // moved stay picked, ready to try again.
      void loadQueue(false);
    }
    return undefined;
  }, [running, status, loadStatus, loadQueue]);

  const filtering = filtersActive(filters);
  // Filters only narrow what is shown. A duplicate set stays whole when any
  // of its copies matches, so the copy to keep is always in view.
  const visible = useMemo(() => {
    const now = Date.now();
    const matches = (file: FileItem) => fileMatches(file, filters, now);
    const duplicates = (queue?.duplicates ?? []).filter((set) => set.files.some(matches));
    const large = (queue?.large.top ?? []).filter(matches);
    const unused = (queue?.unused.top ?? []).filter(matches);
    const ids = new Set<string>();
    duplicates.forEach((set) => set.files.forEach((file) => ids.add(file.id)));
    large.forEach((file) => ids.add(file.id));
    unused.forEach((file) => ids.add(file.id));
    return { duplicates, large, unused, ids };
  }, [queue, filters]);
  const extensions = useMemo(
    () =>
      extensionCounts([
        ...(queue?.duplicates ?? []).flatMap((set) => set.files),
        ...(queue?.large.top ?? []),
        ...(queue?.unused.top ?? []),
      ]),
    [queue]
  );

  const allPicked = useMemo(() => [...selection.values()], [selection]);
  // Only picks you can see go to the trash. Picks hidden by filters stay
  // picked but are left out until the filters show them again.
  const picked = useMemo(() => allPicked.filter((item) => visible.ids.has(item.file.id)), [allPicked, visible]);
  const hiddenPicks = allPicked.length - picked.length;
  const pickedBytes = picked.reduce((sum, item) => sum + item.file.bytes, 0);
  const pickedShared = picked.filter((item) => item.file.shared).length;
  const fullSets = useMemo(
    () => visible.duplicates.filter((set) => set.files.every((file) => selection.has(file.id))).length,
    [visible, selection]
  );

  function toggle(file: FileItem, reason: Reason) {
    setSelection((current) => {
      const next = new Map(current);
      if (next.has(file.id)) {
        next.delete(file.id);
      } else {
        next.set(file.id, { file, reason });
      }
      return next;
    });
  }

  function pickAll(files: FileItem[], reason: Reason) {
    setSelection((current) => {
      const next = new Map(current);
      files.forEach((file) => {
        if (!next.has(file.id)) next.set(file.id, { file, reason });
      });
      return next;
    });
  }

  function unpick(files: FileItem[]) {
    setSelection((current) => {
      const next = new Map(current);
      files.forEach((file) => next.delete(file.id));
      return next;
    });
  }

  async function confirmMove() {
    setStarting(true);
    setError(null);
    try {
      await startTrash(picked.map((item) => ({ file_id: item.file.id, reason: item.reason })));
      // The batch can end before the next status check sees it running,
      // so mark it here and show its result either way.
      wasRunning.current = true;
      setConfirming(false);
      setResult(null);
      await loadStatus();
    } catch (reason) {
      setConfirming(false);
      setError(String(reason));
    } finally {
      setStarting(false);
    }
  }

  async function stop() {
    setStopping(true);
    try {
      await cancelTrash();
    } catch (reason) {
      setError(String(reason));
      setStopping(false);
    }
  }

  function open(fileId: string) {
    openInDrive(fileId).catch((reason: unknown) => setError(String(reason)));
  }

  function openTrash() {
    openDriveTrash().catch((reason: unknown) => setError(String(reason)));
  }

  if (!loaded) {
    return <div className="scan-page" aria-busy="true" />;
  }

  const empty =
    queue !== null &&
    queue.duplicates.length === 0 &&
    queue.large.count === 0 &&
    queue.unused.count === 0;

  if (!queue || (empty && !result && !running)) {
    return (
      <div className="empty-page">
        {error ? <Banner kind="error" message={error} /> : null}
        <section className="empty-state">
          <span className="empty-icon" aria-hidden="true">{icon}</span>
          <h1>{queue ? "Nothing to review" : "No scan yet"}</h1>
          <p>
            {queue
              ? "The last scan found no duplicate copies, large files or files you haven't used in a year."
              : "Scan your Drive first. Its suggestions wait here, and nothing changes in your Drive until you approve it."}
          </p>
          <button className="primary-action scan-start" type="button" onClick={onOpenScan}>
            {queue ? "Scan again" : "Go to Drive scan"} <span>→</span>
          </button>
        </section>
      </div>
    );
  }

  const sumBytes = (files: FileItem[]) => files.reduce((sum, file) => sum + file.bytes, 0);
  const tabs: { name: Reason; count: number; bytes: number }[] = filtering
    ? [
        {
          name: "duplicate",
          count: visible.duplicates.length,
          bytes: visible.duplicates.reduce((sum, set) => sum + set.wasted_bytes, 0),
        },
        { name: "large", count: visible.large.length, bytes: sumBytes(visible.large) },
        { name: "unused", count: visible.unused.length, bytes: sumBytes(visible.unused) },
      ]
    : [
        { name: "duplicate", count: queue.duplicate_sets, bytes: queue.duplicates.reduce((sum, set) => sum + set.wasted_bytes, 0) },
        { name: "large", count: queue.large.count, bytes: queue.large.bytes },
        { name: "unused", count: queue.unused.count, bytes: queue.unused.bytes },
      ];
  const pickedIn = (reason: Reason) => picked.filter((item) => item.reason === reason).length;
  const showReconnect =
    connected && result?.status === "failed" && (result.error_message ?? "").includes("Reconnect");

  return (
    <div className="scan-page review-page">
      {error ? <Banner kind="error" message={error} /> : null}

      {running ? (
        <section className="scan-progress" aria-live="polite">
          <span className="scan-spinner" aria-hidden="true" />
          <div>
            <h2>Moving files to Drive's trash…</h2>
            <p>
              {formatCount(status?.progress?.done ?? 0)} of {formatCount(status?.progress?.total ?? 0)} done.
              {status?.progress?.waiting_seconds
                ? ` Google asked Tidy to slow down, trying again in ${status.progress.waiting_seconds}s.`
                : " Tidy checks each file again before moving it."}
            </p>
          </div>
          <button className="secondary-action" type="button" onClick={stop} disabled={stopping}>
            {stopping ? "Stopping…" : "Stop"}
          </button>
        </section>
      ) : null}

      {result && !running ? (
        <ResultBanner
          report={result}
          onDismiss={() => setResult(null)}
          onOpenTrash={openTrash}
          onReconnect={showReconnect ? onReconnect : null}
          reconnecting={reconnecting}
        />
      ) : null}

      <section className="scan-head">
        <div>
          <span className="eyebrow">From the scan on {formatDate(queue.scan.finished_at)}</span>
          <h2>Pick what to move to the trash</h2>
          <p>
            Nothing changes in your Drive until you confirm. Trashed files stay in Drive's trash for 30 days, so you
            can put them back.
          </p>
        </div>
      </section>

      <div className="review-tabs" role="tablist" aria-label="Suggestions">
        {tabs.map((item) => (
          <button
            key={item.name}
            className={`review-tab ${tab === item.name ? "selected" : ""}`}
            type="button"
            role="tab"
            aria-selected={tab === item.name}
            onClick={() => setTab(item.name)}
          >
            <span className="review-tab-label">{TAB_LABELS[item.name]}</span>
            <span className="review-tab-meta">
              {item.name === "duplicate" ? plural(item.count, "set", "sets") : plural(item.count, "file", "files")}
              {filtering ? " shown" : ""}
              {" · "}
              {formatBytes(item.bytes)}
              {pickedIn(item.name) > 0 ? ` · ${formatCount(pickedIn(item.name))} picked` : ""}
            </span>
          </button>
        ))}
      </div>

      <section className={`scan-list review-list ${running ? "is-stale" : ""}`}>
        <FilterBar filters={filters} extensions={extensions} onChange={setFilters} />
        {tab === "duplicate" ? (
          <DuplicateTab
            sets={visible.duplicates}
            total={queue.duplicate_sets}
            loaded={queue.duplicates.length}
            filtering={filtering}
            selection={selection}
            disabled={running}
            onToggle={(file) => toggle(file, "duplicate")}
            onPickSuggested={() => pickAll(suggestedDuplicatePicks(visible.duplicates), "duplicate")}
            onClear={() => unpick(visible.duplicates.flatMap((set) => set.files))}
            onClearFilters={() => setFilters(NO_FILTERS)}
            onOpen={open}
          />
        ) : (
          <FileTab
            group={tab === "large" ? queue.large : queue.unused}
            files={tab === "large" ? visible.large : visible.unused}
            filtering={filtering}
            onClearFilters={() => setFilters(NO_FILTERS)}
            emptyText={
              tab === "large"
                ? `No files over ${formatBytes(queue.large_threshold_bytes)}.`
                : "Every file was opened or changed in the last year."
            }
            showLastUsed={tab === "unused"}
            selection={selection}
            disabled={running}
            onToggle={(file) => toggle(file, tab)}
            onPickAll={(files) => pickAll(files, tab)}
            onClear={unpick}
            onOpen={open}
          />
        )}
      </section>

      <p className="scan-footnote">
        Tidy only moves files you own, never folders, and never deletes anything for good. Before each move it reads
        the file again and leaves it alone if it changed after the scan.
      </p>

      <div className="review-dock">
        {scrolledDown ? (
          <button className="review-top" type="button" onClick={backToTop} aria-label="Back to top" title="Back to top">
            <svg viewBox="0 0 24 24" width="22" height="22" aria-hidden="true">
              <path
                d="M12 19V5M5.5 11.5 12 5l6.5 6.5"
                fill="none"
                stroke="currentColor"
                strokeWidth="2.2"
                strokeLinecap="round"
                strokeLinejoin="round"
              />
            </svg>
          </button>
        ) : null}
        <div className="review-bar" role="region" aria-label="Selection">
          <div>
            <strong>{plural(picked.length, "file", "files")} picked</strong>
            <span>{formatBytes(pickedBytes)}</span>
            {hiddenPicks > 0 ? (
              <span className="review-hidden-picks">
                {plural(hiddenPicks, "more is", "more are")} hidden by filters and won't be moved.{" "}
                <button className="link-button inline-link" type="button" onClick={() => setFilters(NO_FILTERS)}>
                  Show all
                </button>
              </span>
            ) : null}
          </div>
          {allPicked.length > 0 ? (
            <button className="secondary-action" type="button" onClick={() => setSelection(new Map())} disabled={running}>
              Clear
            </button>
          ) : null}
          <button
            className="modal-primary-action"
            type="button"
            disabled={picked.length === 0 || running || !connected}
            title={connected ? undefined : "Connect your Google account on Overview first"}
            onClick={() => setConfirming(true)}
          >
            Move to trash…
          </button>
        </div>
      </div>

      {confirming ? (
        <ConfirmDialog
          picked={picked}
          bytes={pickedBytes}
          shared={pickedShared}
          fullSets={fullSets}
          hidden={hiddenPicks}
          starting={starting}
          onCancel={() => setConfirming(false)}
          onConfirm={confirmMove}
        />
      ) : null}
    </div>
  );
}

function Banner({ kind, message }: { kind: "error" | "info"; message: string }) {
  return (
    <div className={`notice-banner scan-note ${kind === "info" ? "notice-banner-info" : ""}`} role="alert">
      <span>{message}</span>
    </div>
  );
}

function ResultBanner({
  report,
  onDismiss,
  onOpenTrash,
  onReconnect,
  reconnecting,
}: {
  report: BatchReport;
  onDismiss: () => void;
  onOpenTrash: () => void;
  onReconnect: (() => void) | null;
  reconnecting: boolean;
}) {
  const [showProblems, setShowProblems] = useState(false);
  const left = report.skipped + report.failed + report.not_done;
  const moved =
    report.trashed > 0
      ? `Moved ${plural(report.trashed, "file", "files")} (${formatBytes(report.trashed_bytes)}) to Drive's trash.`
      : "No files were moved.";
  const headline =
    report.status === "cancelled"
      ? `Stopped. ${moved}`
      : report.status === "failed"
        ? `Tidy stopped before the end. ${moved}`
        : moved;

  return (
    <section className={`review-result ${report.status === "failed" || report.failed > 0 ? "has-problems" : ""}`} role="status">
      <div className="review-result-head">
        <div>
          <strong>{headline}</strong>
          {report.error_message ? <p>{report.error_message}</p> : null}
          {left > 0 ? (
            <p>
              {plural(left, "file was", "files were")} not moved.{" "}
              <button className="link-button inline-link" type="button" onClick={() => setShowProblems(!showProblems)}>
                {showProblems ? "Hide why" : "See why"}
              </button>
            </p>
          ) : null}
          {report.trashed > 0 ? (
            <p>Trashed files still count toward your storage until Google empties the trash after 30 days.</p>
          ) : null}
        </div>
        <div className="review-result-actions">
          {onReconnect ? (
            <button className="secondary-action" type="button" onClick={onReconnect} disabled={reconnecting}>
              {reconnecting ? "Waiting for Google…" : "Reconnect"}
            </button>
          ) : null}
          {report.trashed > 0 ? (
            <button className="secondary-action" type="button" onClick={onOpenTrash}>
              Open Drive's trash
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

function PickRow({
  file,
  date,
  checked,
  disabled,
  badge,
  onToggle,
  onOpen,
}: {
  file: FileItem;
  date: string;
  checked: boolean;
  disabled: boolean;
  badge?: ReactNode;
  onToggle: () => void;
  onOpen: () => void;
}) {
  return (
    <li className={`pick-row ${checked ? "checked" : ""}`}>
      <label>
        <input type="checkbox" checked={checked} disabled={disabled} onChange={onToggle} />
        <span className="pick-text">
          <span className="file-name">
            {file.name || "Untitled"}
            {badge}
            {file.shared ? <span className="pick-badge shared">Shared</span> : null}
          </span>
          <span className="file-meta">
            {file.folder ? `in ${file.folder}` : "My Drive"} · {date}
          </span>
        </span>
        <span className="file-size">{formatBytes(file.bytes)}</span>
      </label>
      <button className="pick-open" type="button" onClick={onOpen} title="Open in Drive" aria-label={`Open ${file.name} in Drive`}>
        <svg viewBox="0 0 24 24" fill="none" aria-hidden="true">
          <path d="M14 5h5v5M19 5l-8 8M11 6H6.5A1.5 1.5 0 0 0 5 7.5v10A1.5 1.5 0 0 0 6.5 19h10a1.5 1.5 0 0 0 1.5-1.5V13" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" strokeLinejoin="round" />
        </svg>
      </button>
    </li>
  );
}

function ListTools({ children }: { children: ReactNode }) {
  return <div className="review-tools">{children}</div>;
}

function DuplicateTab({
  sets,
  total,
  loaded,
  filtering,
  selection,
  disabled,
  onToggle,
  onPickSuggested,
  onClear,
  onClearFilters,
  onOpen,
}: {
  sets: ReviewSet[];
  total: number;
  loaded: number;
  filtering: boolean;
  selection: Selection;
  disabled: boolean;
  onToggle: (file: FileItem) => void;
  onPickSuggested: () => void;
  onClear: () => void;
  onClearFilters: () => void;
  onOpen: (id: string) => void;
}) {
  if (sets.length === 0) {
    return filtering ? <NoMatches onClearFilters={onClearFilters} /> : <p className="scan-empty">No duplicate copies found.</p>;
  }
  return (
    <>
      <ListTools>
        <span>Tidy suggests one copy to keep in each set and picks the others. Shared copies are never picked for you.</span>
        <div>
          <button className="link-button" type="button" onClick={onPickSuggested} disabled={disabled}>
            {filtering ? "Pick suggested copies shown" : "Pick suggested copies"}
          </button>
          <button className="link-button" type="button" onClick={onClear} disabled={disabled}>
            Clear
          </button>
        </div>
      </ListTools>
      <ul className="duplicate-list">
        {sets.map((set) => {
          const allPicked = set.files.every((file) => selection.has(file.id));
          return (
            <li className="duplicate-set" key={set.keep_id}>
              <div className="duplicate-head">
                <strong>{set.files.find((file) => file.id === set.keep_id)?.name ?? "Untitled"}</strong>
                <span>
                  {set.copies} copies of {formatBytes(set.size)} · {formatBytes(set.wasted_bytes)} extra
                </span>
              </div>
              {allPicked ? (
                <p className="review-warning">Every copy is picked, so none would be left in your Drive.</p>
              ) : null}
              <ul className="file-list">
                {set.files.map((file) => (
                  <PickRow
                    key={file.id}
                    file={file}
                    date={`changed ${formatDate(file.modified_time)}`}
                    checked={selection.has(file.id)}
                    disabled={disabled}
                    badge={file.id === set.keep_id ? <span className="pick-badge keep">Suggested to keep</span> : null}
                    onToggle={() => onToggle(file)}
                    onOpen={() => onOpen(file.id)}
                  />
                ))}
              </ul>
            </li>
          );
        })}
      </ul>
      {total > loaded ? (
        <p className="scan-more">
          {filtering ? "Filters search" : "Showing"} the biggest {formatCount(loaded)} of {formatCount(total)} sets. Scan
          again after cleaning up to see the rest.
        </p>
      ) : null}
    </>
  );
}

function FileTab({
  group,
  files,
  filtering,
  onClearFilters,
  emptyText,
  showLastUsed,
  selection,
  disabled,
  onToggle,
  onPickAll,
  onClear,
  onOpen,
}: {
  group: { count: number; bytes: number; top: FileItem[] };
  files: FileItem[];
  filtering: boolean;
  onClearFilters: () => void;
  emptyText: string;
  showLastUsed: boolean;
  selection: Selection;
  disabled: boolean;
  onToggle: (file: FileItem) => void;
  onPickAll: (files: FileItem[]) => void;
  onClear: (files: FileItem[]) => void;
  onOpen: (id: string) => void;
}) {
  if (group.top.length === 0) {
    return <p className="scan-empty">{emptyText}</p>;
  }
  if (files.length === 0) {
    return <NoMatches onClearFilters={onClearFilters} />;
  }
  return (
    <>
      <ListTools>
        <span>Nothing here is picked for you. Open a file to check it before you pick it.</span>
        <div>
          <button className="link-button" type="button" onClick={() => onPickAll(files)} disabled={disabled}>
            Pick all {formatCount(files.length)}
            {filtering ? " shown" : ""}
          </button>
          <button className="link-button" type="button" onClick={() => onClear(files)} disabled={disabled}>
            Clear
          </button>
        </div>
      </ListTools>
      <ul className="file-list">
        {files.map((file) => (
          <PickRow
            key={file.id}
            file={file}
            date={showLastUsed ? `last used ${formatDate(file.last_used)}` : `changed ${formatDate(file.modified_time)}`}
            checked={selection.has(file.id)}
            disabled={disabled}
            onToggle={() => onToggle(file)}
            onOpen={() => onOpen(file.id)}
          />
        ))}
      </ul>
      {group.count > group.top.length ? (
        <p className="scan-more">
          {filtering ? "Filters search" : "Showing"} the biggest {formatCount(group.top.length)} of{" "}
          {formatCount(group.count)}.
        </p>
      ) : null}
    </>
  );
}

function NoMatches({ onClearFilters }: { onClearFilters: () => void }) {
  return (
    <div className="scan-empty review-no-matches">
      <p>No files here match your filters.</p>
      <button className="link-button" type="button" onClick={onClearFilters}>
        Clear filters
      </button>
    </div>
  );
}

function FilterBar({
  filters,
  extensions,
  onChange,
}: {
  filters: Filters;
  extensions: { extension: string; count: number }[];
  onChange: (filters: Filters) => void;
}) {
  const set = (change: Partial<Filters>) => onChange({ ...filters, ...change });
  return (
    <div className="review-filters" role="search" aria-label="Filter files">
      <label className="review-search">
        <svg viewBox="0 0 24 24" fill="none" aria-hidden="true">
          <circle cx="11" cy="11" r="6.5" stroke="currentColor" strokeWidth="1.8" />
          <path d="m16 16 4 4" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" />
        </svg>
        <input
          type="search"
          value={filters.text}
          placeholder="Filter by name"
          aria-label="Filter by name or folder"
          onChange={(event) => set({ text: event.target.value })}
        />
        {filters.text ? (
          <button
            className="review-search-clear"
            type="button"
            aria-label="Clear name filter"
            title="Clear"
            onClick={() => set({ text: "" })}
          >
            <svg viewBox="0 0 20 20" fill="none" aria-hidden="true">
              <path d="m5.5 5.5 9 9M14.5 5.5l-9 9" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" />
            </svg>
          </button>
        ) : null}
      </label>
      <select
        className={`review-chip ${filters.extension ? "active" : ""}`}
        aria-label="File type"
        value={filters.extension}
        onChange={(event) => set({ extension: event.target.value })}
      >
        <option value="">All types</option>
        {extensions.map((item) => (
          <option key={item.extension} value={item.extension}>
            {item.extension === NO_EXTENSION ? "No extension" : `.${item.extension}`} ({formatCount(item.count)})
          </option>
        ))}
      </select>
      <select
        className={`review-chip ${filters.date !== "any" ? "active" : ""}`}
        aria-label="Last changed"
        title="Last changed"
        value={filters.date}
        onChange={(event) => set({ date: event.target.value as DateRange })}
      >
        {(Object.keys(DATE_LABELS) as DateRange[]).map((range) => (
          <option key={range} value={range}>
            {DATE_LABELS[range]}
          </option>
        ))}
      </select>
      <select
        className={`review-chip ${filters.size !== "any" ? "active" : ""}`}
        aria-label="Size"
        value={filters.size}
        onChange={(event) => set({ size: event.target.value as SizeRange })}
      >
        {(Object.keys(SIZE_LABELS) as SizeRange[]).map((range) => (
          <option key={range} value={range}>
            {SIZE_LABELS[range]}
          </option>
        ))}
      </select>
      {filtersActive(filters) ? (
        <button className="link-button" type="button" onClick={() => onChange(NO_FILTERS)}>
          Clear
        </button>
      ) : null}
    </div>
  );
}

function ConfirmDialog({
  picked,
  bytes,
  shared,
  fullSets,
  hidden,
  starting,
  onCancel,
  onConfirm,
}: {
  picked: Picked[];
  bytes: number;
  shared: number;
  fullSets: number;
  hidden: number;
  starting: boolean;
  onCancel: () => void;
  onConfirm: () => void;
}) {
  const counts = (["duplicate", "large", "unused"] as Reason[])
    .map((reason) => ({ reason, count: picked.filter((item) => item.reason === reason).length }))
    .filter((item) => item.count > 0);

  useEffect(() => {
    function onKey(event: KeyboardEvent) {
      if (event.key === "Escape" && !starting) onCancel();
    }
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [onCancel, starting]);

  return (
    <div className="modal-backdrop" role="presentation">
      <div className="modal modal-narrow review-confirm" role="dialog" aria-modal="true" aria-labelledby="review-confirm-title">
        <div className="modal-header">
          <div>
            <span className="modal-kicker">Confirm</span>
            <h2 id="review-confirm-title">
              Move {plural(picked.length, "file", "files")} to Drive's trash?
            </h2>
          </div>
        </div>
        <div className="review-confirm-total">
          <strong>{formatBytes(bytes)}</strong>
          <span>{counts.map((item) => reasonCount(item.reason, item.count)).join(" · ")}</span>
        </div>
        {shared > 0 || fullSets > 0 ? (
          <ul className="review-confirm-warnings">
            {shared > 0 ? (
              <li>
                {plural(shared, "file is", "files are")} shared with other people. They lose access while it's in the
                trash.
              </li>
            ) : null}
            {fullSets > 0 ? (
              <li>
                In {plural(fullSets, "duplicate set", "duplicate sets")}, every copy is picked, so no copy would be left.
              </li>
            ) : null}
          </ul>
        ) : null}
        <ul className="review-confirm-notes">
          {hidden > 0 ? (
            <li>
              Only files your filters show are included. {plural(hidden, "other picked file stays", "other picked files stay")}{" "}
              in your Drive.
            </li>
          ) : null}
          <li>Google keeps trashed files for 30 days. You can put them back from Drive's trash until then.</li>
          <li>They still count toward your storage until the trash is emptied.</li>
          <li>Tidy reads each file again first and skips any that changed after the scan.</li>
        </ul>
        <div className="modal-actions">
          <button className="secondary-action" type="button" onClick={onCancel} disabled={starting} autoFocus>
            Cancel
          </button>
          <button className="modal-primary-action" type="button" onClick={onConfirm} disabled={starting}>
            {starting ? "Starting…" : `Move ${plural(picked.length, "file", "files")} to trash`}
          </button>
        </div>
      </div>
    </div>
  );
}

function reasonCount(reason: Reason, count: number): string {
  const one = count === 1;
  if (reason === "duplicate") return `${formatCount(count)} duplicate ${one ? "copy" : "copies"}`;
  if (reason === "large") return `${formatCount(count)} large ${one ? "file" : "files"}`;
  return `${formatCount(count)} ${one ? "file" : "files"} not used in a year`;
}
