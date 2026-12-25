import { WarningOctagonIcon } from "@phosphor-icons/react";
import type { Problem } from "@/lib/api";
import { Button } from "./ui/button";

interface ErrorNoticeProps {
  problem: Problem;
  action?: { label: string; run: () => void };
}

const titles: Record<string, string> = {
  syntax: "The query could not be read",
  name: "A name was not found",
  type: "The types do not match",
  data: "A file could not be read",
  limit: "The query was stopped",
  cancelled: "Query cancelled",
  connection: "No connection",
};

export function ErrorNotice({ problem, action }: ErrorNoticeProps) {
  const { place } = problem;
  return (
    <div role="alert" className="flex animate-settle gap-3 p-4">
      <WarningOctagonIcon size={24} weight="duotone" className="shrink-0 text-alarm" aria-hidden />
      <div className="min-w-0 max-w-[65ch] text-sm">
        <p className="font-semibold">{titles[problem.kind] ?? "The query failed"}</p>
        <p className="mt-0.5 break-words">
          {problem.message}
          {place && (
            <span className="text-muted">
              {" "}
              (line {place.line}, column {place.column})
            </span>
          )}
        </p>
        {problem.hint && <p className="mt-1 break-words text-muted">{problem.hint}</p>}
        {action && (
          <Button size="small" className="mt-3" onClick={action.run}>
            {action.label}
          </Button>
        )}
      </div>
    </div>
  );
}
