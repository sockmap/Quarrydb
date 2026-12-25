import { useVirtualizer } from "@tanstack/react-virtual";
import { type KeyboardEvent, useMemo, useRef, useState } from "react";
import type { Cell, ResultColumn, RowsResult } from "@/lib/api";
import { cn } from "@/lib/cn";
import { cellText } from "@/lib/format";
import { Sheet } from "./ui/sheet";

const ROW_HEIGHT = 30;
const SAMPLE = 200;

interface Position {
  row: number;
  column: number;
}

const isNumeric = (column: ResultColumn) => column.type === "INTEGER" || column.type === "DOUBLE";

function columnWidths({ columns, rows }: RowsResult): number[] {
  return columns.map((column, index) => {
    let longest = Math.max(column.name.length, column.type.length);
    for (const row of rows.slice(0, SAMPLE)) longest = Math.max(longest, cellText(row[index] ?? null).length);
    return Math.min(Math.max(longest * 8.2 + 26, 76), 360);
  });
}

export function ResultsGrid({ result }: { result: RowsResult }) {
  const { columns, rows } = result;
  const scroller = useRef<HTMLDivElement>(null);
  const [active, setActive] = useState<Position>({ row: 0, column: 0 });
  const [inspected, setInspected] = useState<Position | null>(null);
  const widths = useMemo(() => columnWidths(result), [result]);
  const gutter = String(rows.length).length * 8.2 + 22;
  const template = `${gutter}px ${widths.map((width) => `${width}px`).join(" ")}`;
  const virtual = useVirtualizer({
    count: rows.length,
    getScrollElement: () => scroller.current,
    estimateSize: () => ROW_HEIGHT,
    overscan: 12,
    scrollPaddingStart: ROW_HEIGHT * 1.6,
  });

  const move = (position: Position) => {
    setActive(position);
    virtual.scrollToIndex(position.row);
    const left = widths.slice(0, position.column).reduce((sum, width) => sum + width, 0);
    const element = scroller.current;
    if (!element) return;
    const right = left + (widths[position.column] ?? 0) + gutter;
    if (left < element.scrollLeft) element.scrollLeft = left;
    else if (right > element.scrollLeft + element.clientWidth) element.scrollLeft = right - element.clientWidth;
  };

  const onKeyDown = (event: KeyboardEvent) => {
    const { row, column } = active;
    const page = Math.max(1, Math.floor((scroller.current?.clientHeight ?? 0) / ROW_HEIGHT) - 2);
    const targets: Record<string, Position> = {
      ArrowUp: { row: row - 1, column },
      ArrowDown: { row: row + 1, column },
      ArrowLeft: { row, column: column - 1 },
      ArrowRight: { row, column: column + 1 },
      PageUp: { row: row - page, column },
      PageDown: { row: row + page, column },
      Home: { row: event.ctrlKey ? 0 : row, column: 0 },
      End: { row: event.ctrlKey ? rows.length - 1 : row, column: columns.length - 1 },
    };
    const target = targets[event.key];
    if (target) {
      event.preventDefault();
      move({
        row: Math.min(Math.max(target.row, 0), rows.length - 1),
        column: Math.min(Math.max(target.column, 0), columns.length - 1),
      });
    } else if (event.key === "Enter" && rows.length > 0) {
      event.preventDefault();
      setInspected(active);
    }
  };

  const shown = inspected ? (rows[inspected.row]?.[inspected.column] ?? null) : null;
  const shownColumn = inspected ? columns[inspected.column] : undefined;

  return (
    <>
      <div
        ref={scroller}
        role="grid"
        aria-label="Query results"
        aria-rowcount={rows.length + 1}
        aria-colcount={columns.length}
        aria-activedescendant={rows.length > 0 ? `cell-${active.row}-${active.column}` : undefined}
        tabIndex={0}
        onKeyDown={onKeyDown}
        className="group h-full overflow-auto font-mono text-[13px] focus-visible:-outline-offset-2"
      >
        <div className="w-max min-w-full">
          <div
            role="row"
            aria-rowindex={1}
            className="sticky top-0 z-10 grid border-b border-line bg-cut"
            style={{ gridTemplateColumns: template }}
          >
            <div className="border-r border-line" />
            {columns.map((column, index) => (
              <div
                key={index}
                role="columnheader"
                className={cn("min-w-0 border-r border-line px-2.5 py-1.5 leading-tight", isNumeric(column) && "text-right")}
              >
                <div className="truncate font-semibold" title={column.name}>
                  {column.name}
                </div>
                <div className="font-sans text-[11px] text-muted">{column.type.toLowerCase()}</div>
              </div>
            ))}
          </div>
          <div className="relative" style={{ height: virtual.getTotalSize() }}>
            {virtual.getVirtualItems().map((item) => (
              <div
                key={item.key}
                role="row"
                aria-rowindex={item.index + 2}
                className="absolute inset-x-0 top-0 grid border-b border-line/60 hover:bg-cut/70"
                style={{
                  gridTemplateColumns: template,
                  height: ROW_HEIGHT,
                  transform: `translateY(${item.start}px)`,
                }}
              >
                <div className="border-r border-line px-2 text-right leading-[30px] text-muted select-none">
                  {item.index + 1}
                </div>
                {columns.map((column, index) => (
                  <GridCell
                    key={index}
                    id={`cell-${item.index}-${index}`}
                    value={rows[item.index]?.[index] ?? null}
                    numeric={isNumeric(column)}
                    active={active.row === item.index && active.column === index}
                    onSelect={() => setActive({ row: item.index, column: index })}
                    onOpen={() => setInspected({ row: item.index, column: index })}
                  />
                ))}
              </div>
            ))}
          </div>
        </div>
      </div>
      <Sheet
        open={inspected !== null}
        onOpenChange={(open) => !open && setInspected(null)}
        title={shownColumn?.name ?? ""}
        side="right"
      >
        <div className="p-4">
          <p className="text-sm text-muted">
            Row {(inspected?.row ?? 0) + 1}, {shownColumn?.type.toLowerCase()}
          </p>
          <pre className="mt-2 font-mono text-sm break-words whitespace-pre-wrap">{prettyText(shown)}</pre>
        </div>
      </Sheet>
    </>
  );
}

function prettyText(value: Cell): string {
  const text = cellText(value);
  if (!/^\s*[[{]/.test(text)) return text;
  try {
    return JSON.stringify(JSON.parse(text), null, 2);
  } catch {
    return text;
  }
}

interface GridCellProps {
  id: string;
  value: Cell;
  numeric: boolean;
  active: boolean;
  onSelect: () => void;
  onOpen: () => void;
}

function GridCell({ id, value, numeric, active, onSelect, onOpen }: GridCellProps) {
  return (
    <div
      id={id}
      role="gridcell"
      aria-selected={active}
      onClick={onSelect}
      onDoubleClick={onOpen}
      className={cn(
        "truncate border-r border-line/60 px-2.5 leading-[30px]",
        numeric && "text-right tabular-nums",
        value === null && "text-muted italic",
        active && "group-focus:bg-signal/30 group-focus:shadow-[inset_0_0_0_2px_var(--signal)]",
      )}
    >
      {cellText(value)}
    </div>
  );
}
