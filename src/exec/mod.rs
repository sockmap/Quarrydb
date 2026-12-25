mod aggregate;
mod join;
mod scan;
mod simple;
mod sort;

use crate::error::{Error, ErrorKind, Result};
use crate::expr::Expr;
use crate::plan::explain::{Measured, PlanNode};
use crate::plan::{ColumnId, Plan};
use crate::value::Row;
use std::cell::Cell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

pub const BATCH_ROWS: usize = 1024;

pub type Batch = Vec<Row>;

pub trait Operator {
    fn next_batch(&mut self) -> Result<Option<Batch>>;
}

#[derive(Debug, Clone)]
pub struct Limits {
    pub timeout: Option<Duration>,
    pub max_buffered_rows: u64,
    pub cancel: Arc<AtomicBool>,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            timeout: None,
            max_buffered_rows: 20_000_000,
            cancel: Arc::new(AtomicBool::new(false)),
        }
    }
}

pub struct Context {
    limits: Limits,
    deadline: Option<Instant>,
    buffered: Cell<u64>,
    pub rows_scanned: Cell<u64>,
}

impl Context {
    pub fn new(limits: Limits) -> Rc<Self> {
        Rc::new(Self {
            deadline: limits
                .timeout
                .and_then(|timeout| Instant::now().checked_add(timeout)),
            limits,
            buffered: Cell::new(0),
            rows_scanned: Cell::new(0),
        })
    }

    fn checkpoint(&self) -> Result<()> {
        if self.limits.cancel.load(Ordering::Relaxed) {
            return Err(Error::new(ErrorKind::Cancelled, "the query was cancelled"));
        }
        if self
            .deadline
            .is_some_and(|deadline| Instant::now() >= deadline)
        {
            let seconds = self.limits.timeout.unwrap_or_default().as_secs_f64();
            return Err(Error::new(
                ErrorKind::Limit,
                format!("the query ran longer than {seconds} seconds"),
            ));
        }
        Ok(())
    }

    fn buffer(&self, rows: u64) -> Result<()> {
        let total = self.buffered.get() + rows;
        self.buffered.set(total);
        if total <= self.limits.max_buffered_rows {
            return Ok(());
        }
        Err(Error::new(
            ErrorKind::Limit,
            format!(
                "the query needs to hold more than {} rows in memory",
                self.limits.max_buffered_rows
            ),
        )
        .with_hint("filter earlier, or raise the limit with --max-buffered-rows"))
    }

    fn release(&self, rows: u64) {
        self.buffered.set(self.buffered.get().saturating_sub(rows));
    }
}

#[derive(Default)]
struct NodeStats {
    rows: Cell<u64>,
    elapsed: Cell<Duration>,
}

pub struct Execution {
    root: Box<dyn Operator>,
    stats: Vec<Rc<NodeStats>>,
    pub context: Rc<Context>,
}

impl Execution {
    pub fn start(plan: &Plan, limits: Limits, measure: bool) -> Result<Self> {
        let mut builder = Builder {
            context: Context::new(limits),
            stats: Vec::new(),
            measure,
        };
        let root = builder.build(plan)?;
        Ok(Self {
            root,
            stats: builder.stats,
            context: builder.context,
        })
    }

    pub fn next_batch(&mut self) -> Result<Option<Batch>> {
        self.context.checkpoint()?;
        self.root.next_batch()
    }

    pub fn annotate(&self, node: &mut PlanNode) {
        annotate(node, &mut self.stats.iter());
    }
}

fn annotate(node: &mut PlanNode, stats: &mut std::slice::Iter<'_, Rc<NodeStats>>) -> Duration {
    let Some(own) = stats.next() else {
        return Duration::ZERO;
    };
    let children: Duration = node
        .children
        .iter_mut()
        .map(|child| annotate(child, stats))
        .sum();
    let total = own.elapsed.get();
    node.measured = Some(Measured {
        rows: own.rows.get(),
        total_ms: total.as_secs_f64() * 1000.0,
        self_ms: total.saturating_sub(children).as_secs_f64() * 1000.0,
    });
    total
}

struct Measuring {
    inner: Box<dyn Operator>,
    stats: Rc<NodeStats>,
}

impl Operator for Measuring {
    fn next_batch(&mut self) -> Result<Option<Batch>> {
        let started = Instant::now();
        let batch = self.inner.next_batch();
        self.stats
            .elapsed
            .set(self.stats.elapsed.get() + started.elapsed());
        if let Ok(Some(rows)) = &batch {
            self.stats
                .rows
                .set(self.stats.rows.get() + rows.len() as u64);
        }
        batch
    }
}

struct Builder {
    context: Rc<Context>,
    stats: Vec<Rc<NodeStats>>,
    measure: bool,
}

impl Builder {
    fn build(&mut self, plan: &Plan) -> Result<Box<dyn Operator>> {
        let stats = Rc::new(NodeStats::default());
        self.stats.push(stats.clone());
        let started = Instant::now();
        let operator = self.operator(plan)?;
        if !self.measure {
            return Ok(operator);
        }
        stats.elapsed.set(started.elapsed());
        Ok(Box::new(Measuring {
            inner: operator,
            stats,
        }))
    }

    fn operator(&mut self, plan: &Plan) -> Result<Box<dyn Operator>> {
        let context = self.context.clone();
        Ok(match plan {
            Plan::OneRow => Box::new(simple::OneRow::default()),
            Plan::Scan {
                table,
                output,
                filter_only,
                filters,
                ..
            } => {
                let loaded: Vec<_> = output.iter().chain(filter_only).cloned().collect();
                let slots = Slots::new(loaded.iter().map(|column| column.id));
                let filters = filters.iter().map(|filter| slots.resolve(filter)).collect();
                let sources: Vec<usize> = loaded.iter().map(|column| column.source).collect();
                Box::new(scan::Scan::open(
                    context,
                    table,
                    &sources,
                    output.len(),
                    filters,
                )?)
            }
            Plan::Filter { input, predicates } => {
                let slots = Slots::of(input);
                let predicates = predicates.iter().map(|expr| slots.resolve(expr)).collect();
                Box::new(simple::Filter {
                    input: self.build(input)?,
                    predicates,
                })
            }
            Plan::Project { input, exprs } => {
                let slots = Slots::of(input);
                let exprs = exprs.iter().map(|(_, expr)| slots.resolve(expr)).collect();
                Box::new(simple::Project {
                    input: self.build(input)?,
                    exprs,
                })
            }
            Plan::Join {
                kind,
                left,
                right,
                keys,
                residual,
                build_left,
            } => {
                let (left_slots, right_slots) = (Slots::of(left), Slots::of(right));
                let both = Slots::of(plan);
                let spec = join::JoinSpec {
                    kind: *kind,
                    build_left: *build_left,
                    left_width: left_slots.len(),
                    right_width: right_slots.len(),
                    left_keys: keys
                        .iter()
                        .map(|(key, _)| left_slots.resolve(key))
                        .collect(),
                    right_keys: keys
                        .iter()
                        .map(|(_, key)| right_slots.resolve(key))
                        .collect(),
                    residual: residual.iter().map(|expr| both.resolve(expr)).collect(),
                };
                let left = self.build(left)?;
                let right = self.build(right)?;
                Box::new(join::HashJoin::new(context, spec, left, right))
            }
            Plan::Aggregate {
                input,
                groups,
                calls,
            } => {
                let slots = Slots::of(input);
                let groups = groups.iter().map(|(_, expr)| slots.resolve(expr)).collect();
                let calls = calls
                    .iter()
                    .map(|(_, call)| {
                        let mut call = call.clone();
                        call.argument = call.argument.map(|argument| slots.resolve(&argument));
                        call
                    })
                    .collect();
                Box::new(aggregate::Aggregate::new(
                    context,
                    self.build(input)?,
                    groups,
                    calls,
                ))
            }
            Plan::Distinct { input } => {
                Box::new(simple::Distinct::new(context, self.build(input)?))
            }
            Plan::Sort { input, keys, top } => {
                let slots = Slots::of(input);
                let keys = keys
                    .iter()
                    .map(|key| sort::SlotKey {
                        slot: slots.slot(key.column),
                        descending: key.descending,
                        nulls_first: key.nulls_first,
                    })
                    .collect();
                Box::new(sort::Sort::new(context, self.build(input)?, keys, *top))
            }
            Plan::Limit {
                input,
                limit,
                offset,
            } => Box::new(simple::Limit {
                input: self.build(input)?,
                remaining: *limit,
                skip: *offset,
            }),
        })
    }
}

struct Slots {
    positions: HashMap<ColumnId, usize>,
}

impl Slots {
    fn new(ids: impl IntoIterator<Item = ColumnId>) -> Self {
        Self {
            positions: ids
                .into_iter()
                .enumerate()
                .map(|(slot, id)| (id, slot))
                .collect(),
        }
    }

    fn of(plan: &Plan) -> Self {
        Self::new(plan.output())
    }

    fn len(&self) -> usize {
        self.positions.len()
    }

    fn slot(&self, id: ColumnId) -> usize {
        self.positions[&id]
    }

    fn resolve(&self, expr: &Expr) -> Expr {
        let mut resolved = expr.clone();
        resolved.replace_columns(&|id| Some(Expr::Column(self.slot(id))));
        resolved
    }
}
