use super::{BATCH_ROWS, Batch, Context, Operator};
use crate::error::{Error, Result};
use crate::expr::{Expr, finite};
use crate::plan::{AggregateCall, AggregateFunction};
use crate::value::{Key, Row, Value};
use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

pub struct Aggregate {
    context: Rc<Context>,
    input: Box<dyn Operator>,
    groups: Vec<Expr>,
    calls: Vec<AggregateCall>,
    results: Option<std::vec::IntoIter<Group>>,
}

struct Group {
    values: Row,
    accumulators: Vec<Accumulator>,
}

impl Aggregate {
    pub fn new(
        context: Rc<Context>,
        input: Box<dyn Operator>,
        groups: Vec<Expr>,
        calls: Vec<AggregateCall>,
    ) -> Self {
        Self {
            context,
            input,
            groups,
            calls,
            results: None,
        }
    }

    fn empty_group(&self, values: Row) -> Group {
        Group {
            values,
            accumulators: self.calls.iter().map(Accumulator::new).collect(),
        }
    }

    fn collect(&mut self) -> Result<Vec<Group>> {
        let mut positions: HashMap<Vec<Key>, usize> = HashMap::new();
        let mut groups: Vec<Group> = Vec::new();
        if self.groups.is_empty() {
            groups.push(self.empty_group(Vec::new()));
        }
        while let Some(batch) = self.input.next_batch()? {
            for row in batch {
                let position = if self.groups.is_empty() {
                    0
                } else {
                    let values: Row = self
                        .groups
                        .iter()
                        .map(|group| group.eval(&row))
                        .collect::<Result<_>>()?;
                    let key = values.iter().map(Value::key).collect();
                    match positions.get(&key) {
                        Some(position) => *position,
                        None => {
                            self.context.buffer(1)?;
                            positions.insert(key, groups.len());
                            groups.push(self.empty_group(values));
                            groups.len() - 1
                        }
                    }
                };
                for (call, accumulator) in self.calls.iter().zip(&mut groups[position].accumulators)
                {
                    accumulator.add(call, &row, &self.context)?;
                }
            }
        }
        Ok(groups)
    }
}

impl Operator for Aggregate {
    fn next_batch(&mut self) -> Result<Option<Batch>> {
        if self.results.is_none() {
            self.results = Some(self.collect()?.into_iter());
        }
        let Some(groups) = &mut self.results else {
            return Ok(None);
        };
        let batch = groups
            .take(BATCH_ROWS)
            .map(Group::finish)
            .collect::<Result<Batch>>()?;
        Ok((!batch.is_empty()).then_some(batch))
    }
}

impl Group {
    fn finish(self) -> Result<Row> {
        let mut row = self.values;
        for accumulator in self.accumulators {
            row.push(accumulator.finish()?);
        }
        Ok(row)
    }
}

struct Accumulator {
    seen: Option<HashSet<Key>>,
    state: State,
}

enum State {
    Count(i64),
    Sum(Total),
    Average(Total),
    Extreme { best: Value, wanted: Ordering },
}

#[derive(Default)]
struct Total {
    count: u64,
    integer: i128,
    float: Option<f64>,
    compensation: f64,
}

impl Accumulator {
    fn new(call: &AggregateCall) -> Self {
        let extreme = |wanted| State::Extreme {
            best: Value::Null,
            wanted,
        };
        Self {
            seen: call.distinct.then(HashSet::new),
            state: match call.function {
                AggregateFunction::Count => State::Count(0),
                AggregateFunction::Sum => State::Sum(Total::default()),
                AggregateFunction::Avg => State::Average(Total::default()),
                AggregateFunction::Min => extreme(Ordering::Less),
                AggregateFunction::Max => extreme(Ordering::Greater),
            },
        }
    }

    fn add(&mut self, call: &AggregateCall, row: &[Value], context: &Context) -> Result<()> {
        let value = match &call.argument {
            None => Value::Bool(true),
            Some(argument) => argument.eval(row)?,
        };
        if value.is_null() {
            return Ok(());
        }
        if let Some(seen) = &mut self.seen {
            if !seen.insert(value.key()) {
                return Ok(());
            }
            context.buffer(1)?;
        }
        match &mut self.state {
            State::Count(count) => *count += 1,
            State::Sum(total) | State::Average(total) => total.add(&value),
            State::Extreme { best, wanted } => {
                if best.is_null() || value.compare(best) == *wanted {
                    *best = value;
                }
            }
        }
        Ok(())
    }

    fn finish(self) -> Result<Value> {
        match self.state {
            State::Count(count) => Ok(Value::Int(count)),
            State::Extreme { best, .. } => Ok(best),
            State::Sum(total) if total.count == 0 => Ok(Value::Null),
            State::Average(total) if total.count == 0 => Ok(Value::Null),
            State::Average(total) => finite(total.as_double() / total.count as f64),
            State::Sum(total) if total.float.is_some() => finite(total.as_double()),
            State::Sum(total) => i64::try_from(total.integer).map(Value::Int).map_err(|_| {
                Error::execution("sum() does not fit in a 64-bit integer")
                    .with_hint("sum CAST(... AS DOUBLE) instead")
            }),
        }
    }
}

impl Total {
    fn add(&mut self, value: &Value) {
        self.count += 1;
        match value {
            Value::Int(number) => self.integer += i128::from(*number),
            Value::Float(number) => self.add_float(*number),
            _ => {}
        }
    }

    fn add_float(&mut self, number: f64) {
        let sum = self.float.unwrap_or(0.0);
        let next = sum + number;
        self.compensation += if sum.abs() >= number.abs() {
            (sum - next) + number
        } else {
            (number - next) + sum
        };
        self.float = Some(next);
    }

    fn as_double(&self) -> f64 {
        match self.float {
            Some(sum) => sum + self.compensation,
            None => self.integer as f64,
        }
    }
}
