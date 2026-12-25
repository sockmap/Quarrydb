import {
  ClockCounterClockwiseIcon,
  DatabaseIcon,
  DownloadSimpleIcon,
  MoonIcon,
  PlayIcon,
  RowsIcon,
  StopIcon,
  SunIcon,
  TreeStructureIcon,
} from "@phosphor-icons/react";
import { type ReactNode, useCallback, useEffect, useRef, useState } from "react";
import { type Catalog, type Problem, type RowsResult, fetchCatalog, toProblem } from "@/lib/api";
import { download, formatDuration, plural, previewQuery, toCsv } from "@/lib/format";
import {
  type HistoryEntry,
  type Theme,
  addToHistory,
  applyTheme,
  loadDraft,
  loadHistory,
  loadTheme,
  saveDraft,
  saveHistory,
} from "@/lib/storage";
import { ErrorNotice } from "./error-notice";
import { HistoryList } from "./history-list";
import { type PlanStage, PlanView } from "./plan-view";
import { ResultsGrid } from "./results-grid";
import { SchemaBrowser } from "./schema-browser";
import { type EditorHandle, SqlEditor } from "./sql-editor";
import { Button } from "./ui/button";
import { Sheet } from "./ui/sheet";
import { Tabs, TabsContent, TabsList, TabsTrigger } from "./ui/tabs";
import { Tooltip } from "./ui/tooltip";
import { type Finished, type Submission, useQuery } from "./use-query";

type Tab = "results" | "plan" | "history";

function outcomeText({ result, problem }: Finished): string {
  if (problem) return problem.kind === "cancelled" ? "Cancelled" : "Failed";
  return result?.kind === "rows" ? plural(result.rows.length, "row") : "Plan";
}

export function Workbench() {
  const editor = useRef<EditorHandle>(null);
  const [catalog, setCatalog] = useState<Catalog | null>(null);
  const [catalogProblem, setCatalogProblem] = useState<Problem | null>(null);
  const [catalogLoading, setCatalogLoading] = useState(true);
  const [draft, setDraft] = useState(() => loadDraft() ?? "");
  const [tab, setTab] = useState<Tab>("results");
  const [stage, setStage] = useState<PlanStage>("optimized");
  const [history, setHistory] = useState<HistoryEntry[]>(loadHistory);
  const [theme, setTheme] = useState<Theme>(loadTheme);
  const [browsing, setBrowsing] = useState(false);
  const { running, rows, plan, problem, submitted, run, explain, cancel } = useQuery();

  const loadCatalog = useCallback(async () => {
    setCatalogLoading(true);
    try {
      setCatalog(await fetchCatalog());
      setCatalogProblem(null);
    } catch (error) {
      setCatalogProblem(toProblem(error));
    } finally {
      setCatalogLoading(false);
    }
  }, []);

  useEffect(() => void loadCatalog(), [loadCatalog]);
  useEffect(() => applyTheme(theme), [theme]);
  useEffect(() => saveDraft(draft), [draft]);
  useEffect(() => saveHistory(history), [history]);

  const execute = useCallback(
    async (submission: Submission) => {
      if (!submission.sql.trim()) return;
      const finished = await run(submission);
      if (!finished) return;
      setTab(finished.result?.kind === "plan" ? "plan" : "results");
      setHistory((entries) =>
        addToHistory(entries, {
          sql: submission.sql.trim(),
          at: Date.now(),
          outcome: outcomeText(finished),
          failed: finished.problem !== null,
        }),
      );
    },
    [run],
  );

  const runEditor = useCallback(() => {
    if (editor.current) void execute(editor.current.runnable());
  }, [execute]);

  const preview = useCallback(
    (table: string) => {
      const sql = previewQuery(table);
      editor.current?.replace(sql);
      setBrowsing(false);
      void execute({ sql, offset: 0 });
    },
    [execute],
  );

  const insert = useCallback((text: string) => {
    setBrowsing(false);
    editor.current?.insert(text);
  }, []);

  const openTab = (next: string) => {
    setTab(next as Tab);
    const submission = editor.current?.runnable();
    const stale = !plan || submission?.sql !== submitted?.sql;
    if (next === "plan" && submission?.sql.trim() && stale && !running) void explain(submission, false);
  };

  const measure = () => {
    if (submitted) void explain(submitted, true);
  };

  const browser = (
    <SchemaBrowser
      catalog={catalog}
      problem={catalogProblem}
      loading={catalogLoading}
      onReload={() => void loadCatalog()}
      onPreview={preview}
      onInsert={insert}
    />
  );

  return (
    <div className="flex h-dvh flex-col">
      <header className="flex h-12 shrink-0 items-center gap-2.5 border-b-[3px] border-brand bg-iron pr-1 pl-3 text-white lg:h-11">
        <img src="/logo.svg" alt="" className="size-6" />
        <h1 className="font-display text-[22px] leading-none font-bold">Quarrydb</h1>
        {catalog && (
          <p className="min-w-0 truncate border-l border-white/20 pl-2.5 text-sm text-[#cfc5bc]">{catalog.folder}</p>
        )}
        <div className="ml-auto flex items-center gap-1">
          <Button variant="header" size="small" className="lg:hidden" onClick={() => setBrowsing(true)}>
            <DatabaseIcon size={18} weight="duotone" aria-hidden />
            Tables
          </Button>
          <Tooltip label={theme === "dark" ? "Use the light theme" : "Use the dark theme"}>
            <Button
              variant="header"
              size="icon"
              onClick={() => setTheme(theme === "dark" ? "light" : "dark")}
              aria-label={theme === "dark" ? "Use the light theme" : "Use the dark theme"}
            >
              {theme === "dark" ? (
                <SunIcon size={20} weight="duotone" aria-hidden />
              ) : (
                <MoonIcon size={20} weight="duotone" aria-hidden />
              )}
            </Button>
          </Tooltip>
        </div>
      </header>

      <div className="flex min-h-0 flex-1">
        <aside aria-label="Tables" className="hidden w-64 shrink-0 border-r-2 border-line bg-cut lg:block">
          {browser}
        </aside>
        <Sheet open={browsing} onOpenChange={setBrowsing} title={catalog?.folder ?? "Data folder"} side="left">
          {browser}
        </Sheet>

        <main className="flex min-w-0 flex-1 flex-col">
          <section aria-label="Query" className="flex h-[36%] min-h-44 shrink-0 flex-col bg-face">
            <div className="flex h-12 shrink-0 items-center gap-3 border-b border-line bg-cut px-2 lg:h-10">
              {running ? (
                <Button onClick={cancel}>
                  <StopIcon size={18} weight="duotone" aria-hidden />
                  Cancel
                </Button>
              ) : (
                <Button variant="rust" onClick={runEditor} disabled={!draft.trim()}>
                  <PlayIcon size={18} weight="duotone" aria-hidden />
                  Run
                </Button>
              )}
              <span className="hidden text-[13px] text-muted sm:inline">
                Ctrl+Enter. Select part of the text to run only that.
              </span>
            </div>
            <div className="min-h-0 flex-1">
              <SqlEditor
                ref={editor}
                initial={draft}
                catalog={catalog}
                problem={problem}
                problemOffset={submitted?.offset ?? 0}
                onChange={setDraft}
                onRun={runEditor}
              />
            </div>
          </section>

          <div aria-hidden className="relative h-[3px] shrink-0 overflow-hidden bg-line">
            {running && <div className="absolute inset-y-0 w-1/4 animate-dig bg-rust" />}
          </div>

          <Tabs value={tab} onValueChange={openTab} className="flex min-h-0 flex-1 flex-col bg-face">
            <div className="flex shrink-0 items-center bg-stone pr-1">
              <TabsList>
                <TabsTrigger value="results">
                  <RowsIcon size={18} weight="duotone" aria-hidden />
                  Results
                </TabsTrigger>
                <TabsTrigger value="plan">
                  <TreeStructureIcon size={18} weight="duotone" aria-hidden />
                  Plan
                </TabsTrigger>
                <TabsTrigger value="history">
                  <ClockCounterClockwiseIcon size={18} weight="duotone" aria-hidden />
                  History
                </TabsTrigger>
              </TabsList>
              {tab === "results" && rows && !problem && <ResultActions rows={rows} />}
            </div>
            <TabsContent value="results">
              <ResultsPanel rows={rows} problem={problem} running={running} />
            </TabsContent>
            <TabsContent value="plan">
              {problem ? (
                <ErrorNotice problem={problem} />
              ) : plan ? (
                <PlanView plan={plan} stage={stage} busy={running} onStage={setStage} onMeasure={measure} />
              ) : (
                <EmptyPanel icon={<TreeStructureIcon size={32} weight="duotone" aria-hidden />} title="No plan to show">
                  Write a query, then open this tab to see which columns and filters reach the files.
                </EmptyPanel>
              )}
            </TabsContent>
            <TabsContent value="history">
              <HistoryList
                history={history}
                onOpen={(sql) => editor.current?.replace(sql)}
                onClear={() => setHistory([])}
              />
            </TabsContent>
          </Tabs>
        </main>
      </div>
      <StatusBar catalog={catalog} rows={rows} running={running} failed={problem !== null} />
    </div>
  );
}

interface StatusBarProps {
  catalog: Catalog | null;
  rows: RowsResult | null;
  running: boolean;
  failed: boolean;
}

function StatusBar({ catalog, rows, running, failed }: StatusBarProps) {
  const state = running ? "Running" : failed ? "Stopped" : "Ready";
  return (
    <footer className="flex h-6 shrink-0 items-center gap-4 overflow-hidden bg-iron px-3 font-mono text-[11px] whitespace-nowrap text-[#cfc5bc]">
      <span>{state}</span>
      {catalog && <span>{plural(catalog.tables.length, "table")}</span>}
      {rows && !failed && (
        <>
          <span>{plural(rows.rows_scanned, "row")} read</span>
          <span>{formatDuration(rows.elapsed_ms)}</span>
        </>
      )}
    </footer>
  );
}

function ResultActions({ rows }: { rows: RowsResult }) {
  return (
    <div className="ml-auto flex min-w-0 items-center gap-2">
      <p role="status" className="min-w-0 truncate text-[13px] text-muted tabular-nums">
        {rows.truncated ? `First ${plural(rows.rows.length, "row")}` : plural(rows.rows.length, "row")}
      </p>
      <Tooltip label="Save the rows shown here as CSV">
        <Button
          variant="quiet"
          size="small"
          aria-label="Save as CSV"
          onClick={() => download("quarrydb-results.csv", toCsv(rows.columns, rows.rows))}
        >
          <DownloadSimpleIcon size={18} weight="duotone" aria-hidden />
          <span className="hidden sm:inline">CSV</span>
        </Button>
      </Tooltip>
    </div>
  );
}

interface ResultsPanelProps {
  rows: RowsResult | null;
  problem: Problem | null;
  running: boolean;
}

function ResultsPanel({ rows, problem, running }: ResultsPanelProps) {
  if (problem) return <ErrorNotice problem={problem} />;
  if (rows && rows.rows.length > 0) return <ResultsGrid key={rows.elapsed_ms} result={rows} />;
  if (running) {
    return (
      <p role="status" className="p-4 text-sm text-muted">
        Running the query
      </p>
    );
  }
  if (rows) {
    return (
      <EmptyPanel icon={<RowsIcon size={32} weight="duotone" aria-hidden />} title="No rows matched">
        The query ran and returned {plural(rows.columns.length, "column")} but no rows.
      </EmptyPanel>
    );
  }
  return (
    <EmptyPanel icon={<RowsIcon size={32} weight="duotone" aria-hidden />} title="Nothing run yet">
      Press the play button next to a table to see its first rows, or write a query above.
    </EmptyPanel>
  );
}

function EmptyPanel({ icon, title, children }: { icon: ReactNode; title: string; children: ReactNode }) {
  return (
    <div className="max-w-[60ch] p-4 text-sm text-muted">
      <div className="mb-2">{icon}</div>
      <p className="font-medium text-ink">{title}</p>
      <p className="mt-1">{children}</p>
    </div>
  );
}
