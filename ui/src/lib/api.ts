export type ColumnType = "INTEGER" | "DOUBLE" | "TEXT" | "BOOLEAN";

export type Cell = string | number | boolean | null;

export interface ResultColumn {
  name: string;
  type: ColumnType;
}

export interface TableColumn extends ResultColumn {
  nulls: number;
}

export interface ReadableTable {
  name: string;
  file: string;
  bytes: number;
  format: string;
  rows: number;
  columns: TableColumn[];
  error?: undefined;
}

export interface UnreadableTable {
  name: string;
  file: string;
  bytes: number;
  error: string;
  hint: string | null;
}

export type Table = ReadableTable | UnreadableTable;

export interface Catalog {
  folder: string;
  tables: Table[];
  functions: { name: string; usage: string }[];
}

export interface RowsResult {
  kind: "rows";
  columns: ResultColumn[];
  rows: Cell[][];
  truncated: boolean;
  rows_scanned: number;
  elapsed_ms: number;
}

export interface PlanNode {
  operator: string;
  details: { label: string; text: string }[];
  measured: { rows: number; total_ms: number; self_ms: number } | null;
  children: PlanNode[];
}

export interface PlanResult {
  kind: "plan";
  logical: PlanNode;
  optimized: PlanNode;
  elapsed_ms: number;
}

export interface Problem {
  kind: string;
  message: string;
  hint?: string | null;
  place?: { line: number; column: number; from: number; to: number } | null;
}

export class ApiError extends Error {
  readonly problem: Problem;

  constructor(problem: Problem) {
    super(problem.message);
    this.problem = problem;
  }
}

const unreachable: Problem = {
  kind: "connection",
  message: "The Quarrydb server is not answering.",
  hint: "Check that quarry serve is still running, then try again.",
};

async function request<T>(path: string, body?: unknown): Promise<T> {
  let response: Response;
  try {
    response = await fetch(path, {
      method: body === undefined ? "GET" : "POST",
      headers: body === undefined ? undefined : { "Content-Type": "application/json" },
      body: body === undefined ? undefined : JSON.stringify(body),
    });
  } catch {
    throw new ApiError(unreachable);
  }
  const content: unknown = await response.json().catch(() => null);
  if (response.ok && content !== null) return content as T;
  const problem = (content as { error?: Problem } | null)?.error;
  throw new ApiError(problem ?? unreachable);
}

export const fetchCatalog = () => request<Catalog>("/api/catalog");

export const runQuery = (sql: string, id: string) =>
  request<RowsResult | PlanResult>("/api/query", { sql, id });

export const fetchPlan = (sql: string, id: string, analyze: boolean) =>
  request<PlanResult>("/api/plan", { sql, id, analyze });

export const cancelQuery = (id: string) => request<{ cancelled: number }>("/api/cancel", { id });

export function toProblem(error: unknown): Problem {
  return error instanceof ApiError ? error.problem : { kind: "workbench", message: String(error) };
}
