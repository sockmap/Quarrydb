import {
  FileMagnifyingGlassIcon,
  FunnelIcon,
  type Icon,
  IntersectIcon,
  ListNumbersIcon,
  SigmaIcon,
  SortAscendingIcon,
  TableIcon,
  UniteSquareIcon,
} from "@phosphor-icons/react";
import type { PlanNode, PlanResult } from "@/lib/api";
import { cn } from "@/lib/cn";
import { formatDuration, plural } from "@/lib/format";
import { Button } from "./ui/button";

const icons: [string, Icon][] = [
  ["scan", FileMagnifyingGlassIcon],
  ["join", IntersectIcon],
  ["Filter", FunnelIcon],
  ["Aggregate", SigmaIcon],
  ["Distinct", UniteSquareIcon],
  ["Limit", ListNumbersIcon],
  ["Sort", SortAscendingIcon],
  ["Top", SortAscendingIcon],
];

const iconFor = (operator: string) => icons.find(([word]) => operator.includes(word))?.[1] ?? TableIcon;

export type PlanStage = "optimized" | "logical";

interface PlanViewProps {
  plan: PlanResult;
  stage: PlanStage;
  busy: boolean;
  onStage: (stage: PlanStage) => void;
  onMeasure: () => void;
}

export function PlanView({ plan, stage, busy, onStage, onMeasure }: PlanViewProps) {
  const root = plan[stage];
  const total = root.measured?.total_ms ?? 0;
  return (
    <div className="h-full overflow-auto">
      <div className="sticky left-0 flex flex-wrap items-center gap-2 px-4 pt-3">
        <div role="group" aria-label="Plan stage" className="flex rounded-[3px] border border-line bg-face p-0.5">
          {(
            [
              ["optimized", "Optimized"],
              ["logical", "As written"],
            ] as const
          ).map(([value, label]) => (
            <button
              key={value}
              type="button"
              aria-pressed={stage === value}
              onClick={() => onStage(value)}
              className={cn(
                "h-7 rounded-[2px] px-2.5 text-[13px] font-medium text-muted transition-colors hover:text-ink",
                stage === value && "bg-ink text-face hover:text-face",
              )}
            >
              {label}
            </button>
          ))}
        </div>
        <Button size="small" onClick={onMeasure} disabled={busy}>
          Run and measure
        </Button>
        <p className="text-[13px] text-muted">
          {root.measured
            ? `${formatDuration(total)} in total. Bars show each step's own time.`
            : "Read it from the bottom up: files first, result last."}
        </p>
      </div>
      <ol className="min-w-max p-4" aria-label="Query plan">
        <PlanStep node={root} total={total} />
      </ol>
    </div>
  );
}

function PlanStep({ node, total }: { node: PlanNode; total: number }) {
  const StepIcon = iconFor(node.operator);
  const share = node.measured && total > 0 ? Math.min(node.measured.self_ms / total, 1) : null;
  const scan = node.operator.endsWith("scan");
  return (
    <li>
      <div
        className={cn(
          "w-[min(34rem,calc(100vw-4.5rem))] animate-settle rounded-[3px] border border-line bg-face",
          scan && "border-b-4 border-b-lichen",
        )}
      >
        <div className="flex items-center gap-2 px-3 pt-2">
          <StepIcon size={20} weight="duotone" className="shrink-0 text-lichen" aria-hidden />
          <h3 className="font-display font-semibold">{node.operator}</h3>
          {node.measured && (
            <span className="ml-auto text-[13px] text-muted tabular-nums">
              {plural(node.measured.rows, "row")}, {formatDuration(node.measured.self_ms)}
            </span>
          )}
        </div>
        <dl className="grid grid-cols-[auto_1fr] gap-x-3 gap-y-0.5 px-3 pt-1 pb-2.5 text-[13px]">
          {node.details.map((detail) => (
            <div key={detail.label} className="col-span-2 grid grid-cols-subgrid">
              <dt className="text-muted">{detail.label}</dt>
              <dd className="font-mono text-[12.5px] break-words [overflow-wrap:anywhere]">{detail.text}</dd>
            </div>
          ))}
        </dl>
        {share !== null && (
          <div className="h-1.5 bg-cut">
            <div className="h-full bg-signal" style={{ width: `${Math.max(share * 100, 0.5)}%` }} />
          </div>
        )}
      </div>
      {node.children.length > 0 && (
        <ol className={cn("relative pt-3", node.children.length > 1 && "ml-3 border-l-2 border-line pl-4 sm:ml-5 sm:pl-6")}>
          {node.children.length === 1 && <span aria-hidden className="absolute top-0 left-5 h-3 w-0.5 bg-line" />}
          {node.children.map((child, index) => (
            <div key={index} className={cn(index > 0 && "pt-3")}>
              <PlanStep node={child} total={total} />
            </div>
          ))}
        </ol>
      )}
    </li>
  );
}
