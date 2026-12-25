import { CheckCircleIcon, ClockCounterClockwiseIcon, TrashIcon, XCircleIcon } from "@phosphor-icons/react";
import type { HistoryEntry } from "@/lib/storage";
import { Button } from "./ui/button";

interface HistoryListProps {
  history: HistoryEntry[];
  onOpen: (sql: string) => void;
  onClear: () => void;
}

const times = new Intl.DateTimeFormat("en-GB", { day: "numeric", month: "short", hour: "2-digit", minute: "2-digit" });

export function HistoryList({ history, onOpen, onClear }: HistoryListProps) {
  if (history.length === 0) {
    return (
      <div className="p-4 text-sm text-muted">
        <ClockCounterClockwiseIcon size={32} weight="duotone" className="mb-2" aria-hidden />
        <p className="font-medium text-ink">No queries yet</p>
        <p className="mt-1">Queries you run are kept in this browser only.</p>
      </div>
    );
  }
  return (
    <div className="h-full overflow-y-auto">
      <ul>
        {history.map((entry) => {
          const OutcomeIcon = entry.failed ? XCircleIcon : CheckCircleIcon;
          return (
            <li key={entry.sql} className="border-b border-line">
              <button
                type="button"
                onClick={() => onOpen(entry.sql)}
                className="flex w-full items-start gap-3 px-4 py-2.5 text-left hover:bg-cut focus-visible:-outline-offset-2"
              >
                <OutcomeIcon
                  size={18}
                  weight="duotone"
                  className={entry.failed ? "mt-0.5 shrink-0 text-rust" : "mt-0.5 shrink-0 text-lichen"}
                  aria-hidden
                />
                <span className="min-w-0 flex-1">
                  <span className="line-clamp-2 font-mono text-[13px] break-words">{entry.sql}</span>
                  <span className="mt-0.5 block text-xs text-muted">
                    {entry.outcome}, {times.format(entry.at)}
                  </span>
                </span>
              </button>
            </li>
          );
        })}
      </ul>
      <div className="p-3">
        <Button variant="quiet" size="small" onClick={onClear}>
          <TrashIcon size={16} weight="duotone" aria-hidden />
          Clear history
        </Button>
      </div>
    </div>
  );
}
