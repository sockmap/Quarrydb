export interface HistoryEntry {
  sql: string;
  at: number;
  outcome: string;
  failed: boolean;
}

const HISTORY_KEY = "quarrydb.history";
const DRAFT_KEY = "quarrydb.draft";
const THEME_KEY = "quarrydb.theme";
const HISTORY_LIMIT = 50;

export type Theme = "light" | "dark";

function read(key: string): string | null {
  try {
    return localStorage.getItem(key);
  } catch {
    return null;
  }
}

function write(key: string, value: string) {
  try {
    localStorage.setItem(key, value);
  } catch {
    return;
  }
}

function isEntry(value: unknown): value is HistoryEntry {
  const entry = value as Partial<HistoryEntry> | null;
  return (
    typeof entry?.sql === "string" &&
    typeof entry.at === "number" &&
    typeof entry.outcome === "string" &&
    typeof entry.failed === "boolean"
  );
}

export function parseHistory(text: string | null): HistoryEntry[] {
  try {
    const value: unknown = JSON.parse(text ?? "[]");
    return Array.isArray(value) ? value.filter(isEntry).slice(0, HISTORY_LIMIT) : [];
  } catch {
    return [];
  }
}

export function addToHistory(history: HistoryEntry[], entry: HistoryEntry): HistoryEntry[] {
  const older = history.filter((item) => item.sql !== entry.sql);
  return [entry, ...older].slice(0, HISTORY_LIMIT);
}

export const loadHistory = () => parseHistory(read(HISTORY_KEY));

export const saveHistory = (history: HistoryEntry[]) => write(HISTORY_KEY, JSON.stringify(history));

export const loadDraft = () => read(DRAFT_KEY);

export const saveDraft = (sql: string) => write(DRAFT_KEY, sql);

export function loadTheme(): Theme {
  const saved = read(THEME_KEY);
  if (saved === "light" || saved === "dark") return saved;
  return matchMedia("(prefers-color-scheme: dark)").matches ? "dark" : "light";
}

export function applyTheme(theme: Theme) {
  document.documentElement.dataset.theme = theme;
  write(THEME_KEY, theme);
}
