import type { Cell, ResultColumn } from "./api";

const counts = new Intl.NumberFormat("en-US");

export const formatCount = (value: number) => counts.format(value);

export const plural = (count: number, noun: string) =>
  `${formatCount(count)} ${noun}${count === 1 ? "" : "s"}`;

export function formatBytes(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  const units = ["KB", "MB", "GB", "TB"];
  let value = bytes / 1024;
  let unit = 0;
  while (value >= 1024 && unit < units.length - 1) {
    value /= 1024;
    unit += 1;
  }
  return `${value < 10 ? value.toFixed(1) : Math.round(value)} ${units[unit]}`;
}

export function formatDuration(milliseconds: number): string {
  if (milliseconds < 10) return `${milliseconds.toFixed(2)} ms`;
  if (milliseconds < 1000) return `${Math.round(milliseconds)} ms`;
  return `${(milliseconds / 1000).toFixed(2)} s`;
}

export function quoteName(name: string): string {
  const plain = /^[a-z_][a-z0-9_]*$/i.test(name) && !reserved.has(name.toUpperCase());
  return plain ? name : `"${name.replaceAll('"', '""')}"`;
}

const reserved = new Set(
  (
    "ALL AND AS ASC BETWEEN BY CASE CAST CROSS DESC DISTINCT ELSE END EXCEPT EXPLAIN FALSE FROM FULL GROUP HAVING " +
    "ILIKE IN INNER IS JOIN LEFT LIKE LIMIT NOT NULL OFFSET ON OR ORDER OUTER RIGHT SELECT THEN TRUE TRY_CAST " +
    "UNION USING WHEN WHERE WITH"
  ).split(" "),
);

export const previewQuery = (table: string) => `SELECT *\nFROM ${quoteName(table)}\nLIMIT 100`;

export function cellText(value: Cell): string {
  return value === null ? "NULL" : String(value);
}

function csvField(text: string): string {
  return /[",\r\n]/.test(text) ? `"${text.replaceAll('"', '""')}"` : text;
}

export function toCsv(columns: ResultColumn[], rows: Cell[][]): string {
  const lines = [columns.map((column) => csvField(column.name))];
  for (const row of rows) lines.push(row.map((value) => (value === null ? "" : csvField(String(value)))));
  return `${lines.map((line) => line.join(",")).join("\n")}\n`;
}

export function download(name: string, content: string) {
  const url = URL.createObjectURL(new Blob([content], { type: "text/csv;charset=utf-8" }));
  const link = document.createElement("a");
  link.href = url;
  link.download = name;
  link.click();
  setTimeout(() => URL.revokeObjectURL(url), 1000);
}
