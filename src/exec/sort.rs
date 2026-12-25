use super::{BATCH_ROWS, Batch, Context, Operator};
use crate::error::Result;
use crate::value::{Row, Value};
use std::cmp::Ordering;
use std::rc::Rc;

pub struct SlotKey {
    pub slot: usize,
    pub descending: bool,
    pub nulls_first: bool,
}

pub struct Sort {
    context: Rc<Context>,
    input: Box<dyn Operator>,
    keys: Vec<SlotKey>,
    top: Option<usize>,
    sorted: Option<std::vec::IntoIter<Row>>,
}

impl Sort {
    pub fn new(
        context: Rc<Context>,
        input: Box<dyn Operator>,
        keys: Vec<SlotKey>,
        top: Option<usize>,
    ) -> Self {
        Self {
            context,
            input,
            keys,
            top,
            sorted: None,
        }
    }

    fn collect(&mut self) -> Result<Vec<Row>> {
        let mut rows: Vec<Row> = Vec::new();
        let compact_at = self
            .top
            .map(|top| top.saturating_mul(2).max(BATCH_ROWS * 4));
        while let Some(batch) = self.input.next_batch()? {
            self.context.buffer(batch.len() as u64)?;
            rows.extend(batch);
            if compact_at.is_some_and(|limit| rows.len() >= limit) {
                self.sort(&mut rows);
            }
        }
        self.sort(&mut rows);
        Ok(rows)
    }

    fn sort(&self, rows: &mut Vec<Row>) {
        rows.sort_by(|left, right| compare_rows(left, right, &self.keys));
        if let Some(top) = self.top
            && rows.len() > top
        {
            self.context.release((rows.len() - top) as u64);
            rows.truncate(top);
        }
    }
}

fn compare_rows(left: &Row, right: &Row, keys: &[SlotKey]) -> Ordering {
    keys.iter()
        .map(|key| compare_values(&left[key.slot], &right[key.slot], key))
        .find(|ordering| ordering.is_ne())
        .unwrap_or(Ordering::Equal)
}

fn compare_values(left: &Value, right: &Value, key: &SlotKey) -> Ordering {
    match (left.is_null(), right.is_null()) {
        (true, true) => Ordering::Equal,
        (true, false) if key.nulls_first => Ordering::Less,
        (true, false) => Ordering::Greater,
        (false, true) if key.nulls_first => Ordering::Greater,
        (false, true) => Ordering::Less,
        (false, false) if key.descending => right.compare(left),
        (false, false) => left.compare(right),
    }
}

impl Operator for Sort {
    fn next_batch(&mut self) -> Result<Option<Batch>> {
        if self.sorted.is_none() {
            self.sorted = Some(self.collect()?.into_iter());
        }
        let Some(rows) = &mut self.sorted else {
            return Ok(None);
        };
        let batch: Batch = rows.by_ref().take(BATCH_ROWS).collect();
        self.context.release(batch.len() as u64);
        Ok((!batch.is_empty()).then_some(batch))
    }
}
