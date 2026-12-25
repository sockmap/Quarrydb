use super::{Batch, Context, Operator};
use crate::error::Result;
use crate::expr::Expr;
use crate::value::{Key, Value};
use std::collections::HashSet;
use std::rc::Rc;

#[derive(Default)]
pub struct OneRow {
    done: bool,
}

impl Operator for OneRow {
    fn next_batch(&mut self) -> Result<Option<Batch>> {
        if self.done {
            return Ok(None);
        }
        self.done = true;
        Ok(Some(vec![Vec::new()]))
    }
}

pub fn all_true(predicates: &[Expr], row: &[Value]) -> Result<bool> {
    for predicate in predicates {
        if !predicate.is_true(row)? {
            return Ok(false);
        }
    }
    Ok(true)
}

pub struct Filter {
    pub input: Box<dyn Operator>,
    pub predicates: Vec<Expr>,
}

impl Operator for Filter {
    fn next_batch(&mut self) -> Result<Option<Batch>> {
        while let Some(batch) = self.input.next_batch()? {
            let mut kept = Vec::with_capacity(batch.len());
            for row in batch {
                if all_true(&self.predicates, &row)? {
                    kept.push(row);
                }
            }
            if !kept.is_empty() {
                return Ok(Some(kept));
            }
        }
        Ok(None)
    }
}

pub struct Project {
    pub input: Box<dyn Operator>,
    pub exprs: Vec<Expr>,
}

impl Operator for Project {
    fn next_batch(&mut self) -> Result<Option<Batch>> {
        let Some(batch) = self.input.next_batch()? else {
            return Ok(None);
        };
        batch
            .iter()
            .map(|row| self.exprs.iter().map(|expr| expr.eval(row)).collect())
            .collect::<Result<Batch>>()
            .map(Some)
    }
}

pub struct Distinct {
    context: Rc<Context>,
    input: Box<dyn Operator>,
    seen: HashSet<Vec<Key>>,
}

impl Distinct {
    pub fn new(context: Rc<Context>, input: Box<dyn Operator>) -> Self {
        Self {
            context,
            input,
            seen: HashSet::new(),
        }
    }
}

impl Operator for Distinct {
    fn next_batch(&mut self) -> Result<Option<Batch>> {
        while let Some(mut batch) = self.input.next_batch()? {
            batch.retain(|row| self.seen.insert(row.iter().map(Value::key).collect()));
            if !batch.is_empty() {
                self.context.buffer(batch.len() as u64)?;
                return Ok(Some(batch));
            }
        }
        Ok(None)
    }
}

pub struct Limit {
    pub input: Box<dyn Operator>,
    pub remaining: Option<usize>,
    pub skip: usize,
}

impl Operator for Limit {
    fn next_batch(&mut self) -> Result<Option<Batch>> {
        while self.remaining != Some(0) {
            let Some(mut batch) = self.input.next_batch()? else {
                return Ok(None);
            };
            let skipped = self.skip.min(batch.len());
            self.skip -= skipped;
            batch.drain(..skipped);
            if let Some(remaining) = &mut self.remaining {
                batch.truncate(*remaining);
                *remaining -= batch.len();
            }
            if !batch.is_empty() {
                return Ok(Some(batch));
            }
        }
        Ok(None)
    }
}
