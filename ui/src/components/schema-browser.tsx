import {
  CalculatorIcon,
  CaretRightIcon,
  FileCsvIcon,
  FileDashedIcon,
  HashIcon,
  type Icon,
  BracketsCurlyIcon,
  TextTIcon,
  ToggleLeftIcon,
  WarningDiamondIcon,
  ArrowClockwiseIcon,
  PlayIcon,
} from "@phosphor-icons/react";
import { useId, useState } from "react";
import type { Catalog, ColumnType, Problem, ReadableTable, Table } from "@/lib/api";
import { cn } from "@/lib/cn";
import { formatBytes, formatCount, plural, quoteName } from "@/lib/format";
import { ErrorNotice } from "./error-notice";
import { Button } from "./ui/button";
import { Tooltip } from "./ui/tooltip";

const typeIcons: Record<ColumnType, Icon> = {
  INTEGER: HashIcon,
  DOUBLE: CalculatorIcon,
  TEXT: TextTIcon,
  BOOLEAN: ToggleLeftIcon,
};

interface SchemaBrowserProps {
  catalog: Catalog | null;
  problem: Problem | null;
  loading: boolean;
  onReload: () => void;
  onPreview: (table: string) => void;
  onInsert: (text: string) => void;
}

export function SchemaBrowser(props: SchemaBrowserProps) {
  const { catalog, problem, loading, onReload } = props;
  return (
    <div className="flex h-full flex-col">
      <div className="flex h-11 shrink-0 bg-stone lg:h-10 items-center justify-between border-b border-line pr-1.5 pl-4">
        <h2 className="font-display text-[17px] font-bold">
          Tables{catalog && <span className="ml-1.5 font-normal text-muted">{catalog.tables.length}</span>}
        </h2>
        <Tooltip label="Read the folder again">
          <Button variant="quiet" size="small" onClick={onReload} disabled={loading} aria-label="Reload tables">
            <ArrowClockwiseIcon size={18} weight="duotone" className={cn(loading && "animate-spin")} aria-hidden />
          </Button>
        </Tooltip>
      </div>
      <div className="min-h-0 flex-1 overflow-y-auto">
        {problem ? (
          <ErrorNotice problem={problem} action={{ label: "Try again", run: onReload }} />
        ) : catalog ? (
          <TableList {...props} tables={catalog.tables} />
        ) : (
          <Placeholder />
        )}
      </div>
    </div>
  );
}

function Placeholder() {
  return (
    <div role="status" className="space-y-3 p-4">
      <span className="sr-only">Reading the data folder</span>
      {[70, 52, 61, 44].map((width) => (
        <div key={width} className="h-5 animate-pulse bg-line/50" style={{ width: `${width}%` }} />
      ))}
    </div>
  );
}

function TableList({ tables, onPreview, onInsert }: SchemaBrowserProps & { tables: Table[] }) {
  if (tables.length === 0) {
    return (
      <div className="p-4 text-sm text-muted">
        <FileDashedIcon size={32} weight="duotone" className="mb-2" aria-hidden />
        <p className="font-medium text-ink">No data files here</p>
        <p className="mt-1">Add a .csv, .tsv, .jsonl or .ndjson file to the folder, then reload.</p>
      </div>
    );
  }
  return (
    <ul>
      {tables.map((table) => (
        <li key={table.file} className="border-b border-line">
          {table.error === undefined ? (
            <TableEntry
              table={table}
              reference={tables.filter((other) => other.name === table.name).length > 1 ? table.file : table.name}
              startOpen={tables.length <= 4}
              onPreview={onPreview}
              onInsert={onInsert}
            />
          ) : (
            <div className="flex gap-2 px-4 py-2.5 text-sm">
              <WarningDiamondIcon size={18} weight="duotone" className="mt-0.5 shrink-0 text-alarm" aria-hidden />
              <div className="min-w-0">
                <p className="truncate font-medium">{table.name}</p>
                <p className="break-words text-muted">{table.error}</p>
              </div>
            </div>
          )}
        </li>
      ))}
    </ul>
  );
}

interface TableEntryProps {
  table: ReadableTable;
  reference: string;
  startOpen: boolean;
  onPreview: (table: string) => void;
  onInsert: (text: string) => void;
}

function TableEntry({ table, reference, startOpen, onPreview, onInsert }: TableEntryProps) {
  const [open, setOpen] = useState(startOpen);
  const panel = useId();
  const FileIcon = table.format === "JSONL" ? BracketsCurlyIcon : FileCsvIcon;
  return (
    <>
      <div className="flex items-center gap-1 pr-1.5 hover:bg-face">
        <button
          type="button"
          aria-expanded={open}
          aria-controls={panel}
          onClick={() => setOpen(!open)}
          className="flex min-w-0 flex-1 items-center gap-2 py-2 pl-2 lg:py-1.5 text-left focus-visible:-outline-offset-2"
        >
          <CaretRightIcon
            size={12}
            weight="duotone"
            className={cn("shrink-0 text-muted transition-transform", open && "rotate-90")}
            aria-hidden
          />
          <FileIcon size={20} weight="duotone" className="shrink-0 text-slate" aria-hidden />
          <span className="min-w-0">
            <span className="block truncate text-[13px] font-semibold">{table.name}</span>
            <span className="block truncate text-xs text-muted">
              {plural(table.rows, "row")}, {formatBytes(table.bytes)}
            </span>
          </span>
        </button>
        <Tooltip label="Show the first 100 rows">
          <Button
            variant="quiet"
            size="small"
            onClick={() => onPreview(reference)}
            aria-label={`Preview ${table.name}`}
          >
            <PlayIcon size={16} weight="duotone" aria-hidden />
          </Button>
        </Tooltip>
      </div>
      {open && (
        <ul id={panel} className="pb-2">
          {table.columns.map((column) => {
            const TypeIcon = typeIcons[column.type];
            return (
              <li key={column.name}>
                <button
                  type="button"
                  onClick={() => onInsert(quoteName(column.name))}
                  title={`${column.type}, ${formatCount(column.nulls)} null. Insert into the query`}
                  className="flex w-full items-center gap-2 py-1.5 pr-3 pl-7 lg:py-0.5 text-left text-[13px] hover:bg-face focus-visible:-outline-offset-2"
                >
                  <TypeIcon size={15} weight="duotone" className="shrink-0 text-muted" aria-hidden />
                  <span className="min-w-0 flex-1 truncate font-mono">{column.name}</span>
                  <span className="text-[11px] text-muted">{column.type.toLowerCase()}</span>
                </button>
              </li>
            );
          })}
        </ul>
      )}
    </>
  );
}
