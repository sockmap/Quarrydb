use crate::ast::{Query, Statement};
use crate::error::{Error, Result};
use crate::exec::{Batch, Execution, Limits};
use crate::parser::parse;
use crate::plan::binder::{OutputColumn, bind};
use crate::plan::explain::{PlanNode, describe};
use crate::plan::optimizer::optimize;
use crate::plan::{Columns, Plan};
use crate::storage::Catalog;
use std::path::Path;

pub struct Engine {
    catalog: Catalog,
}

pub struct Prepared {
    pub output: Vec<OutputColumn>,
    logical: Plan,
    optimized: Plan,
    columns: Columns,
}

pub struct Running {
    pub output: Vec<OutputColumn>,
    execution: Execution,
}

pub enum Request {
    Rows(Prepared),
    Explain { prepared: Prepared, analyze: bool },
}

impl Engine {
    pub fn open(folder: &Path) -> Result<Self> {
        Ok(Self {
            catalog: Catalog::open(folder)?,
        })
    }

    pub fn catalog(&self) -> &Catalog {
        &self.catalog
    }

    pub fn prepare(&self, sql: &str) -> Result<Request> {
        match parse(sql)? {
            Statement::Query(query) => self.plan(sql, &query).map(Request::Rows),
            Statement::Explain { analyze, query } => Ok(Request::Explain {
                prepared: self.plan(sql, &query)?,
                analyze,
            }),
        }
    }

    fn plan(&self, sql: &str, query: &Query) -> Result<Prepared> {
        let bound = bind(&self.catalog, sql, query)?;
        Ok(Prepared {
            output: bound.output,
            optimized: optimize(bound.plan.clone()),
            logical: bound.plan,
            columns: bound.columns,
        })
    }
}

impl Prepared {
    pub fn run(&self, limits: Limits) -> Result<Running> {
        self.start(&self.optimized, limits)
    }

    pub fn run_unoptimized(&self, limits: Limits) -> Result<Running> {
        self.start(&self.logical, limits)
    }

    fn start(&self, plan: &Plan, limits: Limits) -> Result<Running> {
        Ok(Running {
            output: self.output.clone(),
            execution: Execution::start(plan, limits, false)?,
        })
    }

    pub fn logical_plan(&self) -> PlanNode {
        describe(&self.logical, &self.columns)
    }

    pub fn optimized_plan(&self) -> PlanNode {
        describe(&self.optimized, &self.columns)
    }

    pub fn measured_plan(&self, limits: Limits) -> Result<PlanNode> {
        let mut execution = Execution::start(&self.optimized, limits, true)?;
        while execution.next_batch()?.is_some() {}
        let mut node = self.optimized_plan();
        execution.annotate(&mut node);
        Ok(node)
    }
}

impl Running {
    pub fn next_batch(&mut self) -> Result<Option<Batch>> {
        self.execution.next_batch()
    }

    pub fn rows_scanned(&self) -> u64 {
        self.execution.context.rows_scanned.get()
    }
}

const STACK_BYTES: usize = 128 * 1024 * 1024;

pub fn with_large_stack<T: Send>(work: impl FnOnce() -> T + Send) -> Result<T> {
    let failure = |reason: &str| Error::execution(format!("the query thread {reason}"));
    std::thread::scope(|scope| {
        std::thread::Builder::new()
            .name("query".to_string())
            .stack_size(STACK_BYTES)
            .spawn_scoped(scope, work)
            .map_err(|error| failure(&format!("could not start: {error}")))?
            .join()
            .map_err(|_| failure("stopped unexpectedly"))
    })
}
