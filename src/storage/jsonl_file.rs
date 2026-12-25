use super::infer::TypeGuess;
use super::{Column, RowReader, Table, mismatch, open_file, read_limited_line};
use crate::error::{Error, Result};
use crate::value::{DataType, Row, Value};
use serde::de::{DeserializeSeed, Deserializer, IgnoredAny, MapAccess, Visitor};
use serde_json::Value as Json;
use std::collections::HashMap;
use std::fmt;
use std::fs::File;
use std::io::BufReader;
use std::path::Path;

const BUFFER_BYTES: usize = 256 * 1024;

struct Lines {
    reader: BufReader<File>,
    line: Vec<u8>,
    number: u64,
    label: String,
}

impl Lines {
    fn open(path: &Path, label: &str) -> Result<Self> {
        Ok(Self {
            reader: BufReader::with_capacity(BUFFER_BYTES, open_file(path, label)?),
            line: Vec::new(),
            number: 0,
            label: label.to_string(),
        })
    }

    fn advance(&mut self) -> Result<bool> {
        loop {
            let length = read_limited_line(&mut self.reader, &mut self.line)
                .map_err(|error| Error::data(format!("cannot read {}: {error}", self.label)))?;
            if length == 0 {
                return Ok(false);
            }
            self.number += 1;
            if self.number == 1 && self.line.starts_with(&[0xef, 0xbb, 0xbf]) {
                self.line.drain(..3);
            }
            if !self.line.trim_ascii().is_empty() {
                return Ok(true);
            }
        }
    }

    fn malformed(&self, error: &serde_json::Error) -> Error {
        let detail = error.to_string();
        let reason = detail.split(" at line ").next().unwrap_or(&detail);
        Error::data(format!(
            "{}, line {}, column {}: {reason}",
            self.label,
            self.number,
            error.column()
        ))
        .with_hint("each line must hold one JSON object")
    }
}

pub fn inspect(path: &Path, label: &str) -> Result<(Vec<Column>, u64)> {
    let mut lines = Lines::open(path, label)?;
    let mut positions: HashMap<String, usize> = HashMap::new();
    let mut columns: Vec<(String, TypeGuess, u64)> = Vec::new();
    let mut rows = 0;
    while lines.advance()? {
        rows += 1;
        let object: serde_json::Map<String, Json> =
            serde_json::from_slice(&lines.line).map_err(|error| lines.malformed(&error))?;
        for (name, value) in object {
            let index = *positions.entry(name).or_insert_with_key(|name| {
                columns.push((name.clone(), TypeGuess::default(), 0));
                columns.len() - 1
            });
            let (_, guess, present) = &mut columns[index];
            if !value.is_null() {
                *present += 1;
                guess.observe(json_type(&value));
            }
        }
    }
    if columns.is_empty() {
        return Err(Error::data(format!("{label} has no fields")));
    }
    let columns = columns
        .into_iter()
        .map(|(name, guess, present)| Column {
            name,
            data_type: guess.data_type(),
            null_count: rows - present,
        })
        .collect();
    Ok((columns, rows))
}

fn json_type(value: &Json) -> DataType {
    match value {
        Json::Null => DataType::Null,
        Json::Bool(_) => DataType::Boolean,
        Json::Number(number) if number.is_i64() => DataType::Integer,
        Json::Number(number) if number.is_u64() => DataType::Text,
        Json::Number(_) => DataType::Double,
        Json::String(_) | Json::Array(_) | Json::Object(_) => DataType::Text,
    }
}

fn convert(value: &Json, data_type: DataType) -> Option<Value> {
    match (data_type, value) {
        (_, Json::Null) => Some(Value::Null),
        (DataType::Boolean, Json::Bool(flag)) => Some(Value::Bool(*flag)),
        (DataType::Integer, Json::Number(number)) => number.as_i64().map(Value::Int),
        (DataType::Double, Json::Number(number)) => number.as_f64().map(Value::Float),
        (DataType::Text, Json::String(text)) => Some(Value::text(text)),
        (DataType::Text, other) => Some(Value::text(other.to_string())),
        _ => None,
    }
}

pub struct JsonLinesReader {
    lines: Lines,
    slots: HashMap<String, usize>,
    columns: Vec<Column>,
    fields: Vec<Json>,
}

impl JsonLinesReader {
    pub fn open(table: &Table, wanted: &[usize]) -> Result<Self> {
        let columns: Vec<Column> = wanted
            .iter()
            .map(|index| table.columns[*index].clone())
            .collect();
        Ok(Self {
            lines: Lines::open(&table.path, &table.file)?,
            slots: columns
                .iter()
                .enumerate()
                .map(|(slot, column)| (column.name.clone(), slot))
                .collect(),
            fields: vec![Json::Null; columns.len()],
            columns,
        })
    }
}

impl RowReader for JsonLinesReader {
    fn advance(&mut self) -> Result<bool> {
        if !self.lines.advance()? {
            return Ok(false);
        }
        self.fields.fill(Json::Null);
        let mut deserializer = serde_json::Deserializer::from_slice(&self.lines.line);
        WantedFields {
            slots: &self.slots,
            fields: &mut self.fields,
        }
        .deserialize(&mut deserializer)
        .and_then(|()| deserializer.end())
        .map_err(|error| self.lines.malformed(&error))?;
        Ok(true)
    }

    fn load(&mut self, row: &mut Row, slots: &[usize]) -> Result<()> {
        for &slot in slots {
            let column = &self.columns[slot];
            let field = &self.fields[slot];
            row[slot] = convert(field, column.data_type).ok_or_else(|| {
                mismatch(
                    &self.lines.label,
                    self.lines.number,
                    column,
                    &field.to_string(),
                )
            })?;
        }
        Ok(())
    }
}

struct WantedFields<'a> {
    slots: &'a HashMap<String, usize>,
    fields: &'a mut Vec<Json>,
}

impl<'de> DeserializeSeed<'de> for WantedFields<'_> {
    type Value = ();

    fn deserialize<D: Deserializer<'de>>(
        self,
        deserializer: D,
    ) -> std::result::Result<(), D::Error> {
        deserializer.deserialize_map(self)
    }
}

impl<'de> Visitor<'de> for WantedFields<'_> {
    type Value = ();

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a JSON object")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> std::result::Result<(), A::Error> {
        while let Some(name) = map.next_key::<std::borrow::Cow<'de, str>>()? {
            match self.slots.get(name.as_ref()) {
                Some(slot) => self.fields[*slot] = map.next_value()?,
                None => {
                    map.next_value::<IgnoredAny>()?;
                }
            }
        }
        Ok(())
    }
}
