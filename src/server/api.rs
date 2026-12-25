use super::ServerOptions;
use crate::engine::{Engine, Prepared, Request, with_large_stack};
use crate::error::{Error, ErrorKind, Result, locate};
use crate::exec::Limits;
use crate::functions::FUNCTIONS;
use crate::output::json_value;
use crate::plan::explain::PlanNode;
use crate::storage::TableListing;
use crate::value::Value;
use serde::{Deserialize, Serialize};
use serde_json::{Value as Json, json};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

const MAX_RUNNING: usize = 4;
const DEFAULT_ROWS: usize = 5_000;
const MAX_ROWS: usize = 50_000;
const MAX_RESPONSE_BYTES: usize = 32 * 1024 * 1024;
const LARGEST_SAFE_INTEGER: u64 = 9_007_199_254_740_991;

pub struct Reply {
    pub status: u16,
    pub content_type: &'static str,
    pub body: Vec<u8>,
    pub immutable: bool,
}

impl Reply {
    fn json(status: u16, content: &Json) -> Self {
        Self {
            status,
            content_type: "application/json",
            body: content.to_string().into_bytes(),
            immutable: false,
        }
    }

    pub fn problem(status: u16, message: &str) -> Self {
        Self::json(
            status,
            &json!({ "error": { "kind": "request", "message": message } }),
        )
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct QueryBody {
    sql: String,
    id: Option<String>,
    max_rows: Option<usize>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PlanBody {
    sql: String,
    id: Option<String>,
    #[serde(default)]
    analyze: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CancelBody {
    id: String,
}

#[derive(Serialize)]
struct Plans {
    kind: &'static str,
    logical: PlanNode,
    optimized: PlanNode,
    elapsed_ms: f64,
}

pub struct Api {
    engine: Engine,
    timeout: Duration,
    max_buffered_rows: u64,
    running: Mutex<HashMap<u64, RunningQuery>>,
}

struct RunningQuery {
    id: Option<String>,
    cancel: Arc<AtomicBool>,
}

struct Slot<'a> {
    api: &'a Api,
    serial: u64,
    cancel: Arc<AtomicBool>,
}

impl Drop for Slot<'_> {
    fn drop(&mut self) {
        self.api.running().remove(&self.serial);
    }
}

fn parse<'a, T: Deserialize<'a>>(body: &'a [u8]) -> std::result::Result<T, Reply> {
    serde_json::from_slice(body)
        .map_err(|_| Reply::problem(400, "the request is not in the expected form"))
}

impl Api {
    pub fn new(engine: Engine, options: &ServerOptions) -> Self {
        Self {
            engine,
            timeout: options.timeout,
            max_buffered_rows: options.max_buffered_rows,
            running: Mutex::new(HashMap::new()),
        }
    }

    fn running(&self) -> MutexGuard<'_, HashMap<u64, RunningQuery>> {
        self.running.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn reserve(&self, id: Option<String>) -> std::result::Result<Slot<'_>, Reply> {
        let mut running = self.running();
        if running.len() >= MAX_RUNNING {
            return Err(Reply::problem(
                503,
                "four queries are already running; cancel one or wait",
            ));
        }
        let serial = running.keys().max().map_or(0, |last| last + 1);
        let cancel = Arc::new(AtomicBool::new(false));
        running.insert(
            serial,
            RunningQuery {
                id,
                cancel: cancel.clone(),
            },
        );
        Ok(Slot {
            api: self,
            serial,
            cancel,
        })
    }

    fn limits(&self, slot: &Slot<'_>) -> Limits {
        Limits {
            timeout: Some(self.timeout),
            max_buffered_rows: self.max_buffered_rows,
            cancel: slot.cancel.clone(),
        }
    }

    pub fn catalog(&self) -> Reply {
        let catalog = self.engine.catalog();
        match catalog.tables() {
            Err(error) => Reply::json(500, &describe_error("", &error)),
            Ok(tables) => {
                let functions: Vec<Json> = FUNCTIONS
                    .iter()
                    .map(|signature| json!({ "name": signature.name, "usage": signature.usage }))
                    .collect();
                Reply::json(
                    200,
                    &json!({
                        "folder": catalog.folder_name(),
                        "tables": tables.iter().map(describe_table).collect::<Vec<_>>(),
                        "functions": functions,
                    }),
                )
            }
        }
    }

    pub fn cancel(&self, body: &[u8]) -> Reply {
        let body: CancelBody = match parse(body) {
            Ok(body) => body,
            Err(refusal) => return refusal,
        };
        let mut cancelled = 0;
        for query in self.running().values() {
            if query.id.as_deref() == Some(body.id.as_str()) {
                query.cancel.store(true, Ordering::Relaxed);
                cancelled += 1;
            }
        }
        Reply::json(200, &json!({ "cancelled": cancelled }))
    }

    pub fn query(&self, body: &[u8]) -> Reply {
        let body: QueryBody = match parse(body) {
            Ok(body) => body,
            Err(refusal) => return refusal,
        };
        let slot = match self.reserve(body.id) {
            Ok(slot) => slot,
            Err(refusal) => return refusal,
        };
        let limits = self.limits(&slot);
        let max_rows = body.max_rows.unwrap_or(DEFAULT_ROWS).min(MAX_ROWS);
        respond(&body.sql, || match self.engine.prepare(&body.sql)? {
            Request::Rows(prepared) => collect_rows(&prepared, limits, max_rows),
            Request::Explain { prepared, analyze } => collect_plans(&prepared, limits, analyze),
        })
    }

    pub fn plan(&self, body: &[u8]) -> Reply {
        let body: PlanBody = match parse(body) {
            Ok(body) => body,
            Err(refusal) => return refusal,
        };
        let slot = match self.reserve(body.id) {
            Ok(slot) => slot,
            Err(refusal) => return refusal,
        };
        let limits = self.limits(&slot);
        respond(&body.sql, || match self.engine.prepare(&body.sql)? {
            Request::Rows(prepared) => collect_plans(&prepared, limits, body.analyze),
            Request::Explain { prepared, analyze } => {
                collect_plans(&prepared, limits, analyze || body.analyze)
            }
        })
    }
}

fn respond(sql: &str, work: impl FnOnce() -> Result<Json> + Send) -> Reply {
    match with_large_stack(work).and_then(|outcome| outcome) {
        Ok(content) => Reply::json(200, &content),
        Err(error) => Reply::json(400, &describe_error(sql, &error)),
    }
}

fn milliseconds(started: Instant) -> f64 {
    started.elapsed().as_secs_f64() * 1000.0
}

fn collect_rows(prepared: &Prepared, limits: Limits, max_rows: usize) -> Result<Json> {
    let started = Instant::now();
    let mut running = prepared.run(limits)?;
    let mut rows: Vec<Vec<Json>> = Vec::new();
    let mut bytes = 0;
    let mut truncated = false;
    'reading: while let Some(batch) = running.next_batch()? {
        for row in batch {
            bytes += row.iter().map(cell_bytes).sum::<usize>();
            if rows.len() == max_rows || bytes > MAX_RESPONSE_BYTES {
                truncated = true;
                break 'reading;
            }
            rows.push(row.iter().map(safe_json).collect());
        }
    }
    let columns: Vec<Json> = running
        .output
        .iter()
        .map(|column| json!({ "name": column.name, "type": column.data_type.to_string() }))
        .collect();
    Ok(json!({
        "kind": "rows",
        "columns": columns,
        "rows": rows,
        "truncated": truncated,
        "rows_scanned": running.rows_scanned(),
        "elapsed_ms": milliseconds(started),
    }))
}

fn collect_plans(prepared: &Prepared, limits: Limits, analyze: bool) -> Result<Json> {
    let started = Instant::now();
    let optimized = if analyze {
        prepared.measured_plan(limits)?
    } else {
        prepared.optimized_plan()
    };
    serde_json::to_value(Plans {
        kind: "plan",
        logical: prepared.logical_plan(),
        optimized,
        elapsed_ms: milliseconds(started),
    })
    .map_err(|error| {
        Error::new(
            ErrorKind::Execution,
            format!("cannot encode the plan: {error}"),
        )
    })
}

fn cell_bytes(value: &Value) -> usize {
    match value {
        Value::Text(text) => text.len() + 3,
        _ => 8,
    }
}

fn safe_json(value: &Value) -> Json {
    match value {
        Value::Int(number) if number.unsigned_abs() > LARGEST_SAFE_INTEGER => {
            number.to_string().into()
        }
        Value::Float(number) => Value::Float(*number).to_string().into(),
        other => json_value(other),
    }
}

fn describe_table(listing: &TableListing) -> Json {
    let entry = &listing.entry;
    match &listing.table {
        Ok(table) => {
            let columns: Vec<Json> = table
                .columns
                .iter()
                .map(|column| {
                    json!({
                        "name": column.name,
                        "type": column.data_type.to_string(),
                        "nulls": column.null_count,
                    })
                })
                .collect();
            json!({
                "name": entry.name,
                "file": entry.file,
                "bytes": entry.bytes,
                "format": table.format.label(),
                "rows": table.row_count,
                "columns": columns,
            })
        }
        Err(error) => json!({
            "name": entry.name,
            "file": entry.file,
            "bytes": entry.bytes,
            "error": error.message,
            "hint": error.hint,
        }),
    }
}

fn describe_error(sql: &str, error: &Error) -> Json {
    let utf16 = |offset: usize| sql[..offset.min(sql.len())].encode_utf16().count();
    let place = error.span.map(|span| {
        let position = locate(sql, span.start);
        json!({
            "line": position.line,
            "column": position.column,
            "from": utf16(span.start),
            "to": utf16(span.end),
        })
    });
    json!({
        "error": {
            "kind": error.kind.label(),
            "message": error.message,
            "hint": error.hint,
            "place": place,
        }
    })
}
