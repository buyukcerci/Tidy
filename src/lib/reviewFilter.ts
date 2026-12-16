import type { FileItem } from "./scan";

/** How long ago a file was last changed. */
export type DateRange = "any" | "last_year" | "1_3_years" | "3_5_years" | "over_5_years";

/** How big a file is. */
export type SizeRange = "any" | "under_1mb" | "1_10mb" | "10_100mb" | "100mb_1gb" | "over_1gb";

export type Filters = {
  /** Words to look for in the file name or its folder. */
  text: string;
  /** Lower-case extension without the dot, NO_EXTENSION, or "" for any. */
  extension: string;
  date: DateRange;
  size: SizeRange;
};

export const NO_FILTERS: Filters = { text: "", extension: "", date: "any", size: "any" };

/** Stands for files whose name has no extension, like Google Docs. */
export const NO_EXTENSION = "-";

export const DATE_LABELS: Record<DateRange, string> = {
  any: "Any time",
  last_year: "In the last year",
  "1_3_years": "1 to 3 years ago",
  "3_5_years": "3 to 5 years ago",
  over_5_years: "More than 5 years ago",
};

export const SIZE_LABELS: Record<SizeRange, string> = {
  any: "Any size",
  under_1mb: "Under 1 MB",
  "1_10mb": "1 to 10 MB",
  "10_100mb": "10 to 100 MB",
  "100mb_1gb": "100 MB to 1 GB",
  over_1gb: "Over 1 GB",
};

const MB = 1024 * 1024;

/** Byte bounds of each size range, as [at least, less than]. */
const SIZE_BOUNDS: Record<Exclude<SizeRange, "any">, [number, number]> = {
  under_1mb: [0, MB],
  "1_10mb": [MB, 10 * MB],
  "10_100mb": [10 * MB, 100 * MB],
  "100mb_1gb": [100 * MB, 1024 * MB],
  over_1gb: [1024 * MB, Number.POSITIVE_INFINITY],
};

const YEAR_MS = 365.25 * 24 * 60 * 60 * 1000;

/** Year bounds of each range, as [at least, less than] years ago. */
const DATE_BOUNDS: Record<Exclude<DateRange, "any">, [number, number]> = {
  last_year: [0, 1],
  "1_3_years": [1, 3],
  "3_5_years": [3, 5],
  over_5_years: [5, Number.POSITIVE_INFINITY],
};

/** Lower-cases and drops accents, so "KOPYASI" finds "kopyası" and "İ" finds "i". */
export function fold(value: string): string {
  return value
    .toLowerCase()
    .normalize("NFD")
    .replace(/\p{M}/gu, "")
    .replace(/ı/g, "i");
}

/** The extension of a file name, lower-cased and without the dot, or "" when it has none. */
export function extensionOf(name: string): string {
  const dot = name.lastIndexOf(".");
  // A leading dot (".bashrc") or a trailing one is not an extension.
  if (dot <= 0 || dot === name.length - 1) return "";
  const extension = name.slice(dot + 1).toLowerCase();
  // "Report v2.final draft" has a dot but no real extension.
  return /^[\p{L}\p{N}_-]{1,10}$/u.test(extension) ? extension : "";
}

export function filtersActive(filters: Filters): boolean {
  return filters.text.trim() !== "" || filters.extension !== "" || filters.date !== "any" || filters.size !== "any";
}

export function fileMatches(file: FileItem, filters: Filters, now: number = Date.now()): boolean {
  const words = fold(filters.text).split(/\s+/).filter(Boolean);
  if (words.length > 0) {
    const haystack = fold(`${file.name} ${file.folder ?? ""}`);
    if (!words.every((word) => haystack.includes(word))) return false;
  }

  if (filters.extension !== "") {
    const extension = extensionOf(file.name);
    const wanted = filters.extension === NO_EXTENSION ? "" : filters.extension;
    if (extension !== wanted) return false;
  }

  if (filters.date !== "any") {
    const changed = file.modified_time ? Date.parse(file.modified_time) : Number.NaN;
    if (Number.isNaN(changed)) return false;
    const yearsAgo = (now - changed) / YEAR_MS;
    const [from, to] = DATE_BOUNDS[filters.date];
    if (yearsAgo < from || yearsAgo >= to) return false;
  }

  if (filters.size !== "any") {
    const [from, to] = SIZE_BOUNDS[filters.size];
    if (file.bytes < from || file.bytes >= to) return false;
  }

  return true;
}

/** Extensions among the files, most common first. Each file counts once. */
export function extensionCounts(files: FileItem[]): { extension: string; count: number }[] {
  const seen = new Set<string>();
  const counts = new Map<string, number>();
  for (const file of files) {
    if (seen.has(file.id)) continue;
    seen.add(file.id);
    const extension = extensionOf(file.name) || NO_EXTENSION;
    counts.set(extension, (counts.get(extension) ?? 0) + 1);
  }
  return [...counts]
    .map(([extension, count]) => ({ extension, count }))
    .sort((a, b) => b.count - a.count || a.extension.localeCompare(b.extension));
}
