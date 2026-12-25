use super::simple::all_true;
use super::{BATCH_ROWS, Batch, Context, Operator};
use crate::ast::JoinKind;
use crate::error::Result;
use crate::expr::Expr;
use crate::value::{Key, Row, Value};
use std::collections::HashMap;
use std::rc::Rc;

pub struct JoinSpec {
    pub kind: JoinKind,
    pub build_left: bool,
    pub left_width: usize,
    pub right_width: usize,
    pub left_keys: Vec<Expr>,
    pub right_keys: Vec<Expr>,
    pub residual: Vec<Expr>,
}

struct Side {
    keys: Vec<Expr>,
    width: usize,
    keeps_unmatched: bool,
}

enum Candidates {
    All,
    Listed(Rc<[u32]>),
}

struct Probe {
    row: Row,
    candidates: Candidates,
    position: usize,
    matched: bool,
}

struct BuildTable {
    rows: Vec<Row>,
    matched: Vec<bool>,
    index: HashMap<Vec<Key>, Rc<[u32]>>,
}

pub struct HashJoin {
    context: Rc<Context>,
    probe_input: Box<dyn Operator>,
    build_input: Box<dyn Operator>,
    probe_side: Side,
    build_side: Side,
    build_left: bool,
    residual: Vec<Expr>,
    table: Option<BuildTable>,
    pending: std::vec::IntoIter<Row>,
    current: Option<Probe>,
    probe_finished: bool,
    unmatched_position: usize,
    compared: usize,
}

impl HashJoin {
    pub fn new(
        context: Rc<Context>,
        spec: JoinSpec,
        left: Box<dyn Operator>,
        right: Box<dyn Operator>,
    ) -> Self {
        let left_side = Side {
            keys: spec.left_keys,
            width: spec.left_width,
            keeps_unmatched: matches!(spec.kind, JoinKind::Left | JoinKind::Full),
        };
        let right_side = Side {
            keys: spec.right_keys,
            width: spec.right_width,
            keeps_unmatched: matches!(spec.kind, JoinKind::Right | JoinKind::Full),
        };
        let (probe_side, build_side, probe_input, build_input) = if spec.build_left {
            (right_side, left_side, right, left)
        } else {
            (left_side, right_side, left, right)
        };
        Self {
            context,
            probe_input,
            build_input,
            probe_side,
            build_side,
            build_left: spec.build_left,
            residual: spec.residual,
            table: None,
            pending: Vec::new().into_iter(),
            current: None,
            probe_finished: false,
            unmatched_position: 0,
            compared: 0,
        }
    }

    fn build(&mut self) -> Result<BuildTable> {
        let mut rows = Vec::new();
        let mut lists: HashMap<Vec<Key>, Vec<u32>> = HashMap::new();
        while let Some(batch) = self.build_input.next_batch()? {
            self.context.buffer(batch.len() as u64)?;
            for row in batch {
                if !self.build_side.keys.is_empty()
                    && let Some(key) = join_key(&self.build_side.keys, &row)?
                {
                    lists.entry(key).or_default().push(rows.len() as u32);
                }
                rows.push(row);
            }
        }
        Ok(BuildTable {
            matched: vec![false; rows.len()],
            rows,
            index: lists
                .into_iter()
                .map(|(key, list)| (key, list.into()))
                .collect(),
        })
    }

    fn next_probe(&mut self, table: &BuildTable) -> Result<Option<Probe>> {
        loop {
            if let Some(row) = self.pending.next() {
                let candidates = if self.probe_side.keys.is_empty() {
                    Candidates::All
                } else {
                    let list = join_key(&self.probe_side.keys, &row)?
                        .and_then(|key| table.index.get(&key).cloned());
                    Candidates::Listed(list.unwrap_or_else(|| Rc::from([])))
                };
                return Ok(Some(Probe {
                    row,
                    candidates,
                    position: 0,
                    matched: false,
                }));
            }
            match self.probe_input.next_batch()? {
                Some(batch) => self.pending = batch.into_iter(),
                None => return Ok(None),
            }
        }
    }

    fn combine(&self, probe: &[Value], build: &[Value]) -> Row {
        let (left, right) = if self.build_left {
            (build, probe)
        } else {
            (probe, build)
        };
        let mut row = Vec::with_capacity(left.len() + right.len());
        row.extend_from_slice(left);
        row.extend_from_slice(right);
        row
    }

    fn pause_check(&mut self) -> Result<()> {
        self.compared += 1;
        if self.compared.is_multiple_of(BATCH_ROWS * 16) {
            self.context.checkpoint()?;
        }
        Ok(())
    }

    fn match_probe(
        &mut self,
        probe: &mut Probe,
        table: &mut BuildTable,
        batch: &mut Batch,
    ) -> Result<bool> {
        while batch.len() < BATCH_ROWS {
            let index = match &probe.candidates {
                Candidates::All if probe.position < table.rows.len() => probe.position,
                Candidates::Listed(list) if probe.position < list.len() => {
                    list[probe.position] as usize
                }
                _ => {
                    if !probe.matched && self.probe_side.keeps_unmatched {
                        batch.push(
                            self.combine(&probe.row, &vec![Value::Null; self.build_side.width]),
                        );
                    }
                    return Ok(true);
                }
            };
            probe.position += 1;
            self.pause_check()?;
            let row = self.combine(&probe.row, &table.rows[index]);
            if all_true(&self.residual, &row)? {
                probe.matched = true;
                table.matched[index] = true;
                batch.push(row);
            }
        }
        Ok(false)
    }

    fn emit_unmatched(&mut self, table: &BuildTable, batch: &mut Batch) {
        if !self.build_side.keeps_unmatched {
            return;
        }
        let missing = vec![Value::Null; self.probe_side.width];
        while batch.len() < BATCH_ROWS && self.unmatched_position < table.rows.len() {
            let index = self.unmatched_position;
            self.unmatched_position += 1;
            if !table.matched[index] {
                batch.push(self.combine(&missing, &table.rows[index]));
            }
        }
    }

    fn fill(&mut self, table: &mut BuildTable) -> Result<Batch> {
        let mut batch = Vec::with_capacity(BATCH_ROWS);
        while !self.probe_finished && batch.len() < BATCH_ROWS {
            let next = match self.current.take() {
                Some(probe) => Some(probe),
                None => self.next_probe(table)?,
            };
            match next {
                None => self.probe_finished = true,
                Some(mut probe) => {
                    if !self.match_probe(&mut probe, table, &mut batch)? {
                        self.current = Some(probe);
                    }
                }
            }
        }
        if self.probe_finished {
            self.emit_unmatched(table, &mut batch);
        }
        Ok(batch)
    }
}

impl Operator for HashJoin {
    fn next_batch(&mut self) -> Result<Option<Batch>> {
        let mut table = match self.table.take() {
            Some(table) => table,
            None => self.build()?,
        };
        if table.rows.is_empty() && !self.probe_side.keeps_unmatched {
            self.probe_finished = true;
        }
        let batch = self.fill(&mut table)?;
        self.table = Some(table);
        Ok((!batch.is_empty()).then_some(batch))
    }
}

fn join_key(keys: &[Expr], row: &[Value]) -> Result<Option<Vec<Key>>> {
    let mut values = Vec::with_capacity(keys.len());
    for key in keys {
        match key.eval(row)?.key() {
            Key::Null => return Ok(None),
            value => values.push(value),
        }
    }
    Ok(Some(values))
}
