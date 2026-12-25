use super::simple::all_true;
use super::{BATCH_ROWS, Batch, Context, Operator};
use crate::error::Result;
use crate::expr::Expr;
use crate::storage::{RowReader, Table};
use crate::value::{Row, Value};
use std::rc::Rc;

pub struct Scan {
    context: Rc<Context>,
    reader: Box<dyn RowReader>,
    filters: Vec<Expr>,
    filter_slots: Vec<usize>,
    late_slots: Vec<usize>,
    output_width: usize,
    scratch: Row,
    finished: bool,
}

impl Scan {
    pub fn open(
        context: Rc<Context>,
        table: &Table,
        sources: &[usize],
        output_width: usize,
        filters: Vec<Expr>,
    ) -> Result<Self> {
        let mut filtered = vec![false; sources.len()];
        for filter in &filters {
            filter.visit_columns(&mut |slot| filtered[slot] = true);
        }
        let (filter_slots, late_slots) = (0..sources.len()).partition(|slot| filtered[*slot]);
        Ok(Self {
            context,
            reader: table.reader(sources)?,
            filters,
            filter_slots,
            late_slots,
            output_width,
            scratch: vec![Value::Null; sources.len()],
            finished: false,
        })
    }

    fn take_row(&mut self) -> Row {
        self.scratch[..self.output_width]
            .iter_mut()
            .map(std::mem::take)
            .collect()
    }
}

impl Operator for Scan {
    fn next_batch(&mut self) -> Result<Option<Batch>> {
        if self.finished {
            return Ok(None);
        }
        let mut batch = Vec::with_capacity(BATCH_ROWS);
        let mut scanned = 0_u64;
        while batch.len() < BATCH_ROWS {
            if scanned.is_multiple_of(BATCH_ROWS as u64) {
                self.context.checkpoint()?;
            }
            if !self.reader.advance()? {
                self.finished = true;
                break;
            }
            scanned += 1;
            self.reader.load(&mut self.scratch, &self.filter_slots)?;
            if all_true(&self.filters, &self.scratch)? {
                self.reader.load(&mut self.scratch, &self.late_slots)?;
                batch.push(self.take_row());
            }
        }
        let rows_scanned = &self.context.rows_scanned;
        rows_scanned.set(rows_scanned.get() + scanned);
        Ok((!batch.is_empty()).then_some(batch))
    }
}
