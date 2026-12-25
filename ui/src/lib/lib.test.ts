import { describe, expect, it } from "vitest";
import { formatBytes, formatDuration, plural, previewQuery, quoteName, toCsv } from "./format";
import { addToHistory, parseHistory } from "./storage";

describe("names", () => {
  it("quotes only when needed", () => {
    expect(quoteName("site_id")).toBe("site_id");
    expect(quoteName("order")).toBe('"order"');
    expect(quoteName("2024/sales")).toBe('"2024/sales"');
    expect(quoteName('a"b')).toBe('"a""b"');
    expect(previewQuery("sales.csv")).toContain('FROM "sales.csv"');
  });
});

describe("csv", () => {
  it("escapes fields and leaves nulls empty", () => {
    const columns = [
      { name: "a,b", type: "TEXT" as const },
      { name: "n", type: "INTEGER" as const },
    ];
    expect(toCsv(columns, [['say "hi"\n', 1], [null, 2]])).toBe('"a,b",n\n"say ""hi""\n",1\n,2\n');
  });
});

describe("numbers", () => {
  it("formats sizes, times and counts", () => {
    expect(formatBytes(512)).toBe("512 B");
    expect(formatBytes(1536)).toBe("1.5 KB");
    expect(formatBytes(50 * 1024 * 1024)).toBe("50 MB");
    expect(formatDuration(3.14159)).toBe("3.14 ms");
    expect(formatDuration(1234)).toBe("1.23 s");
    expect(plural(1, "row")).toBe("1 row");
    expect(plural(1200, "row")).toBe("1,200 rows");
  });
});

describe("history", () => {
  const entry = (sql: string) => ({ sql, at: 1, outcome: "1 row", failed: false });

  it("moves repeated queries to the top and stays bounded", () => {
    const history = addToHistory([entry("a"), entry("b")], entry("b"));
    expect(history.map((item) => item.sql)).toEqual(["b", "a"]);
    let long = history;
    for (let index = 0; index < 80; index += 1) long = addToHistory(long, entry(String(index)));
    expect(long).toHaveLength(50);
  });

  it("ignores damaged storage", () => {
    expect(parseHistory("{oops")).toEqual([]);
    expect(parseHistory('[{"sql":1},null]')).toEqual([]);
    expect(parseHistory(null)).toEqual([]);
  });
});
