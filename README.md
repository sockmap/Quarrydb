<img src="ui/public/logo.svg" width="72" alt="">

# Quarrydb

**SQL straight from the rock face: query CSV and JSON Lines files where they lie.**

Quarrydb is a small, read-only SQL engine written in Rust. Point it at a folder and every `.csv`, `.tsv`, `.jsonl` and `.ndjson` file in it is a table. There is nothing to import. Use it from the command line, or open the workbench in a browser on your own machine.

![The workbench with a query, its results and the table list](docs/workbench.png)

## Build

You need Rust and Node with npm; it was built and tested with Rust 1.101 and Node 26 on Windows 11. The workbench is compiled into the binary, so build it first:

```sh
cd ui
npm ci
npm run build
cd ..
cargo build --release
```

The program is `target/release/quarry`. Without the `ui` step you still get the full command line; only the browser page is missing.

## Use

`examples/data` holds a small synthetic data set, made by `examples/generate.py`.

```console
$ quarry query "SELECT s.name, count(*) AS loads, sum(d.tonnes) AS tonnes
    FROM shipments d JOIN sites s ON s.id = d.site_id
    WHERE d.grade = 'A' GROUP BY s.name ORDER BY tonnes DESC LIMIT 3" --data examples/data
┌───────────┬───────┬─────────┐
│ name      │ loads │  tonnes │
├───────────┼───────┼─────────┤
│ Heron Pit │    96 │ 2096.25 │
│ Old Kiln  │    87 │  1889.5 │
│ Dune Face │    83 │  1768.0 │
└───────────┴───────┴─────────┘
```

Nested JSON is read as text and opened with `json_get`:

```console
$ quarry query "SELECT site_id, avg(CAST(json_get(readings, 'dust') AS DOUBLE)) AS dust
    FROM inspections WHERE NOT passed
    GROUP BY site_id ORDER BY dust DESC LIMIT 2" --data examples/data --format jsonl
{"site_id":1,"dust":2.98}
{"site_id":5,"dust":2.32625}
```

Mistakes are pointed out where they are:

```console
$ quarry query "SELECT id, tonnnes FROM shipments" --data examples/data
name error: there is no column "tonnnes" (line 1, column 12)
 1 | SELECT id, tonnnes FROM shipments
   |            ^^^^^^^
 hint: did you mean "tonnes"?
```

| Command | What it does |
| --- | --- |
| `quarry query <SQL>` | Runs a query. `--format table`, `csv`, `json` or `jsonl`; `--file q.sql` or `-` for standard input |
| `quarry explain <SQL>` | Shows the plan. `--analyze` runs and measures it, `--logical` shows it before optimization |
| `quarry tables`, `quarry schema <table>` | List the tables, or one table's columns, types and null counts |
| `quarry serve` | Serves the workbench on `http://127.0.0.1:41500`; change it with `--port` |

`--data` names the folder and defaults to the current one. `--timeout` and `--max-buffered-rows` bound a query.

## SQL

- `SELECT [DISTINCT]`, `WHERE`, `GROUP BY`, `HAVING`, `ORDER BY ... NULLS FIRST|LAST`, `LIMIT`, `OFFSET`
- `INNER`, `LEFT`, `RIGHT`, `FULL` and `CROSS JOIN`, subqueries in `FROM`, and `WITH`
- `CASE`, `CAST`, `TRY_CAST`, `::`, `IN` lists, `BETWEEN`, `LIKE`, `ILIKE`, `IS [NOT] DISTINCT FROM`
- `count`, `sum`, `avg`, `min`, `max`, each with `DISTINCT`
- `abs ceil coalesce day floor greatest json_get least length lower ltrim month nullif replace round rtrim substr trim upper year`
- `EXPLAIN` and `EXPLAIN ANALYZE`

A table is named after its file without the extension. Quote names with other characters, such as `"2024/sales"` for a file in a subfolder. If `orders.csv` and `orders.jsonl` both exist, use the full name: `"orders.csv"`.

### Types

Types are INTEGER, DOUBLE, BOOLEAN and TEXT. They are worked out from every row, not a sample, so a query cannot fail halfway because row 90,000 looks different. Numbers with leading zeros and integers beyond 64 bits stay TEXT, which keeps postcodes and long identifiers intact. Dates are TEXT; ISO dates sort correctly, and `year`, `month` and `day` read them. An empty CSV field is NULL.

## How a query runs

![A measured plan](docs/plan.png)

The parser builds a tree with source positions, the binder resolves names and types, and the optimizer then:

- moves filters through joins, groups and subqueries down to the file scan, as far as that is safe for outer joins
- keeps expressions that can fail, such as a strict `CAST`, above joins, so they never see rows the join would have dropped
- reads only the needed columns, and the rest of a row only if the filter accepts it
- turns an outer join into an inner one when a filter rejects its missing rows
- holds the smaller join input in memory, and only the top rows for `ORDER BY ... LIMIT`

Rows flow in batches of 1,024. Sorts, groups, `DISTINCT` and one side of each join are held in memory.

## The server only sees your folder

- It listens on `127.0.0.1` only.
- A table name is looked up in the list of files found inside the folder. It is never used as a path, so `../` or an absolute path is just an unknown name. Links and junctions that lead outside the folder are skipped.
- Requests need the right `Host`, which stops DNS rebinding. Requests with a foreign `Origin` or `Sec-Fetch-Site` are refused, `POST` must be JSON, and no CORS headers are sent.
- Queries stop after 30 seconds by default, at most four run at once, and one response holds at most 50,000 rows or 32 MiB.

There is no login: any program running on your computer can query the folder while the server runs.

## Tests

```sh
cargo test
cargo clippy --all-targets -- -D warnings
cd ui && npm run check && npm test && npm run e2e
```

`npm run e2e` drives the release build in an installed Microsoft Edge, so build that first.

`tests/differential.rs` writes random CSV and JSON Lines tables, generates random queries with joins, groups, subqueries and nested expressions, and compares each result with SQLite. Every query runs twice, with and without the optimizer. `cargo test` checks 9,000 queries. For a longer run or other queries:

```sh
QUARRY_FUZZ_ROUNDS=1000 QUARRY_FUZZ_SEED=7 cargo test --release --test differential
```

### Intended differences from SQLite

| Topic | Quarrydb | SQLite |
| --- | --- | --- |
| Comparing TEXT with a number | An error; cast one side | Allowed, by type order |
| `CAST('abc' AS INTEGER)` | An error; `TRY_CAST` gives NULL | 0 |
| Integer overflow | An error | Becomes REAL, except in `sum`, which fails |
| Infinite results | An error | `Inf` |
| BOOLEAN | Its own type, shown as `true` and `false` | 1 and 0 |
| `CASE` or `coalesce` mixing INTEGER and DOUBLE | Always DOUBLE | Type of the chosen value |
| `%` on DOUBLE | Floating-point remainder | Truncates both sides first |
| `LIKE` | Case-sensitive; `ILIKE` ignores case | Ignores ASCII case by default |
| `upper`, `lower` | All of Unicode | ASCII only |
| Selecting a column that is not grouped | An error | A value from some row |

The random queries stay clear of these cases and SQLite runs with case-sensitive `LIKE`. As in SQLite, dividing by zero gives NULL, integers divide to integers, and NULL sorts first unless you say otherwise.

## Speed

Measured with `examples/benchmark.py` on a synthetic file of 1,000,000 rows and 45.2 MB, on a 24-thread Windows 11 desktop shared with other work. Each number is the best of five complete `quarry` runs, including start-up and the pass that works out the types.

| Query | Time |
| --- | --- |
| `SELECT count(*)` | 229 ms |
| Count with a filter on one column | 263 ms |
| Group into 5 groups with a sum | 501 ms |
| Join with 5,000 rows, filter and group | 548 ms |
| `ORDER BY ... LIMIT 10` | 520 ms |

A query uses one thread.

## Limits

- No `UNION`, `EXCEPT`, window functions, `USING`, recursive `WITH`, or subqueries outside `FROM`.
- Read-only: there is no way to write, and no indexes.
- Joins run in the order you write them.
- Nothing spills to disk. A query that must hold more than 20 million rows stops with an error; wide rows can fill memory before that.
- Each `quarry` run reads a file once for its types and once for the query. The server remembers the types until the file changes. The time limit does not cover that first pass.
- CSV files need a header and UTF-8. Blank lines are skipped, so an empty value in a one-column file is lost.
- A file edited while a query reads it can cause an error or a mix of old and new rows.
