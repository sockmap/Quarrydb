import { useCallback, useRef, useState } from "react";
import {
  type PlanResult,
  type Problem,
  type RowsResult,
  cancelQuery,
  fetchPlan,
  runQuery,
  toProblem,
} from "@/lib/api";

export interface Submission {
  sql: string;
  offset: number;
}

export interface Finished {
  result: RowsResult | PlanResult | null;
  problem: Problem | null;
}

export function useQuery() {
  const [running, setRunning] = useState(false);
  const [rows, setRows] = useState<RowsResult | null>(null);
  const [plan, setPlan] = useState<PlanResult | null>(null);
  const [problem, setProblem] = useState<Problem | null>(null);
  const [submitted, setSubmitted] = useState<Submission | null>(null);
  const current = useRef<string | null>(null);

  const perform = useCallback(
    async (submission: Submission, work: (id: string) => Promise<RowsResult | PlanResult>): Promise<Finished | null> => {
      const id = crypto.randomUUID();
      if (current.current) void cancelQuery(current.current).catch(() => undefined);
      current.current = id;
      setSubmitted(submission);
      setProblem(null);
      setRunning(true);
      let finished: Finished;
      try {
        finished = { result: await work(id), problem: null };
      } catch (error) {
        finished = { result: null, problem: toProblem(error) };
      }
      if (current.current !== id) return null;
      current.current = null;
      setRunning(false);
      setProblem(finished.problem);
      return finished;
    },
    [],
  );

  const run = useCallback(
    async (submission: Submission) => {
      const finished = await perform(submission, (id) => runQuery(submission.sql, id));
      if (!finished) return null;
      setRows(finished.result?.kind === "rows" ? finished.result : null);
      setPlan(finished.result?.kind === "plan" ? finished.result : null);
      return finished;
    },
    [perform],
  );

  const explain = useCallback(
    async (submission: Submission, analyze: boolean) => {
      const finished = await perform(submission, (id) => fetchPlan(submission.sql, id, analyze));
      if (finished?.result?.kind === "plan") setPlan(finished.result);
      return finished;
    },
    [perform],
  );

  const cancel = useCallback(() => {
    if (current.current) void cancelQuery(current.current).catch(() => undefined);
  }, []);

  return { running, rows, plan, problem, submitted, run, explain, cancel };
}
