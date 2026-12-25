pub mod binder;
pub mod explain;
mod expressions;
pub mod optimizer;

use crate::ast::JoinKind;
use crate::expr::Expr;
use crate::storage::Table;
use crate::value::DataType;
use std::collections::HashSet;
use std::sync::Arc;

pub type ColumnId = usize;

#[derive(Debug, Clone)]
pub struct ColumnInfo {
    pub label: String,
    pub data_type: DataType,
}

#[derive(Debug, Clone, Default)]
pub struct Columns {
    entries: Vec<ColumnInfo>,
}

impl Columns {
    pub fn add(&mut self, label: impl Into<String>, data_type: DataType) -> ColumnId {
        self.entries.push(ColumnInfo {
            label: label.into(),
            data_type,
        });
        self.entries.len() - 1
    }

    pub fn get(&self, id: ColumnId) -> &ColumnInfo {
        &self.entries[id]
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AggregateFunction {
    Count,
    Sum,
    Avg,
    Min,
    Max,
}

impl AggregateFunction {
    pub fn parse(name: &str) -> Option<Self> {
        match name.to_ascii_lowercase().as_str() {
            "count" => Some(Self::Count),
            "sum" => Some(Self::Sum),
            "avg" => Some(Self::Avg),
            "min" => Some(Self::Min),
            "max" => Some(Self::Max),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Count => "count",
            Self::Sum => "sum",
            Self::Avg => "avg",
            Self::Min => "min",
            Self::Max => "max",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct AggregateCall {
    pub function: AggregateFunction,
    pub argument: Option<Expr>,
    pub distinct: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SortKey {
    pub column: ColumnId,
    pub descending: bool,
    pub nulls_first: bool,
}

#[derive(Debug, Clone)]
pub struct ScanColumn {
    pub id: ColumnId,
    pub source: usize,
}

#[derive(Debug, Clone)]
pub enum Plan {
    OneRow,
    Scan {
        table: Arc<Table>,
        alias: String,
        output: Vec<ScanColumn>,
        filter_only: Vec<ScanColumn>,
        filters: Vec<Expr>,
    },
    Filter {
        input: Box<Plan>,
        predicates: Vec<Expr>,
    },
    Project {
        input: Box<Plan>,
        exprs: Vec<(ColumnId, Expr)>,
    },
    Join {
        kind: JoinKind,
        left: Box<Plan>,
        right: Box<Plan>,
        keys: Vec<(Expr, Expr)>,
        residual: Vec<Expr>,
        build_left: bool,
    },
    Aggregate {
        input: Box<Plan>,
        groups: Vec<(ColumnId, Expr)>,
        calls: Vec<(ColumnId, AggregateCall)>,
    },
    Distinct {
        input: Box<Plan>,
    },
    Sort {
        input: Box<Plan>,
        keys: Vec<SortKey>,
        top: Option<usize>,
    },
    Limit {
        input: Box<Plan>,
        limit: Option<usize>,
        offset: usize,
    },
}

impl Plan {
    pub fn output(&self) -> Vec<ColumnId> {
        match self {
            Plan::OneRow => Vec::new(),
            Plan::Scan { output, .. } => output.iter().map(|column| column.id).collect(),
            Plan::Project { exprs, .. } => exprs.iter().map(|(id, _)| *id).collect(),
            Plan::Join { left, right, .. } => {
                let mut ids = left.output();
                ids.extend(right.output());
                ids
            }
            Plan::Aggregate { groups, calls, .. } => groups
                .iter()
                .map(|(id, _)| *id)
                .chain(calls.iter().map(|(id, _)| *id))
                .collect(),
            Plan::Filter { input, .. }
            | Plan::Distinct { input }
            | Plan::Sort { input, .. }
            | Plan::Limit { input, .. } => input.output(),
        }
    }

    pub fn output_set(&self) -> HashSet<ColumnId> {
        self.output().into_iter().collect()
    }

    pub fn children(&self) -> Vec<&Plan> {
        match self {
            Plan::OneRow | Plan::Scan { .. } => Vec::new(),
            Plan::Join { left, right, .. } => vec![left, right],
            Plan::Filter { input, .. }
            | Plan::Project { input, .. }
            | Plan::Aggregate { input, .. }
            | Plan::Distinct { input }
            | Plan::Sort { input, .. }
            | Plan::Limit { input, .. } => vec![input],
        }
    }

    pub fn estimated_rows(&self) -> u64 {
        match self {
            Plan::OneRow => 1,
            Plan::Scan { table, filters, .. } if filters.is_empty() => table.row_count,
            Plan::Scan { table, .. } => table.row_count / 3 + 1,
            Plan::Filter { input, .. } | Plan::Aggregate { input, .. } => {
                input.estimated_rows() / 3 + 1
            }
            Plan::Join { left, right, .. } => left.estimated_rows().max(right.estimated_rows()),
            Plan::Limit {
                input,
                limit: Some(limit),
                ..
            } => input.estimated_rows().min(*limit as u64),
            Plan::Project { input, .. }
            | Plan::Distinct { input }
            | Plan::Sort { input, .. }
            | Plan::Limit { input, .. } => input.estimated_rows(),
        }
    }
}

pub fn split_conjunction(expr: Expr) -> Vec<Expr> {
    match expr {
        Expr::And(items) => items.into_iter().flat_map(split_conjunction).collect(),
        other => vec![other],
    }
}
