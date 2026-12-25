use super::infer::{TypeGuess, parse_boolean, parse_double, parse_integer};
use super::{Column, RowReader, Table, mismatch, open_file};
use crate::error::{Error, Result};
use crate::value::{DataType, Row, Value};
use csv::{ByteRecord, Reader, ReaderBuilder};
use std::collections::HashSet;
use std::fs::File;
use std::io::{BufRead, BufReader, Read};
use std::path::Path;

const BUFFER_BYTES: usize = 256 * 1024;
const DELIMITERS: [u8; 4] = *b",;\t|";

pub fn sniff_delimiter(path: &Path, label: &str) -> Result<u8> {
    let mut head = Vec::new();
    BufReader::new(open_file(path, label)?.take(BUFFER_BYTES as u64))
        .read_until(b'\n', &mut head)
        .map_err(|error| Error::data(format!("cannot read {label}: {error}")))?;
    if head.starts_with(&[0xff, 0xfe]) || head.starts_with(&[0xfe, 0xff]) {
        return Err(Error::data(format!("{label} is encoded as UTF-16"))
            .with_hint("save the file as UTF-8"));
    }
    let mut counts = [0_usize; DELIMITERS.len()];
    let mut quoted = false;
    for byte in head {
        if byte == b'"' {
            quoted = !quoted;
        } else if !quoted && let Some(index) = DELIMITERS.iter().position(|item| *item == byte) {
            counts[index] += 1;
        }
    }
    let mut best = 0;
    for index in 1..DELIMITERS.len() {
        if counts[index] > counts[best] {
            best = index;
        }
    }
    Ok(DELIMITERS[best])
}

fn open_records(path: &Path, label: &str, delimiter: u8) -> Result<Reader<File>> {
    Ok(ReaderBuilder::new()
        .delimiter(delimiter)
        .buffer_capacity(BUFFER_BYTES)
        .from_reader(open_file(path, label)?))
}

pub fn inspect(path: &Path, label: &str, delimiter: u8) -> Result<(Vec<Column>, u64)> {
    let mut reader = open_records(path, label, delimiter)?;
    let header = reader
        .byte_headers()
        .map_err(|error| read_error(label, &error))?
        .clone();
    if header.is_empty() || (header.len() == 1 && header[0].is_empty()) {
        return Err(Error::data(format!("{label} has no header row")));
    }
    let names = column_names(&header, label)?;
    let mut guesses = vec![TypeGuess::default(); names.len()];
    let mut record = ByteRecord::new();
    let mut rows = 0;
    while reader
        .read_byte_record(&mut record)
        .map_err(|error| read_error(label, &error))?
    {
        rows += 1;
        for (index, field) in record.iter().enumerate() {
            if field.is_empty() {
                guesses[index].null_count += 1;
            } else {
                guesses[index].observe_text(decode(field, label, &record)?);
            }
        }
    }
    let columns = names
        .into_iter()
        .zip(guesses)
        .map(|(name, guess)| Column {
            name,
            data_type: guess.data_type(),
            null_count: guess.null_count,
        })
        .collect();
    Ok((columns, rows))
}

fn column_names(header: &ByteRecord, label: &str) -> Result<Vec<String>> {
    let mut taken = HashSet::new();
    let mut names = Vec::with_capacity(header.len());
    for (index, field) in header.iter().enumerate() {
        let trimmed = decode(field, label, header)?.trim();
        let base = if trimmed.is_empty() {
            format!("column_{}", index + 1)
        } else {
            trimmed.to_string()
        };
        let mut name = base.clone();
        let mut suffix = 2;
        while !taken.insert(name.clone()) {
            name = format!("{base}_{suffix}");
            suffix += 1;
        }
        names.push(name);
    }
    Ok(names)
}

fn decode<'a>(field: &'a [u8], label: &str, record: &ByteRecord) -> Result<&'a str> {
    std::str::from_utf8(field).map_err(|_| {
        let line = record.position().map_or(1, |position| position.line());
        Error::data(format!("{label}, line {line}: the text is not valid UTF-8"))
            .with_hint("save the file as UTF-8")
    })
}

fn read_error(label: &str, error: &csv::Error) -> Error {
    match error.kind() {
        csv::ErrorKind::UnequalLengths {
            pos,
            expected_len,
            len,
        } => {
            let line = pos.as_ref().map_or(0, |position| position.line());
            Error::data(format!(
                "{label}, line {line}: the row has {len} fields but the header has {expected_len}"
            ))
        }
        _ => Error::data(format!("cannot read {label}: {error}")),
    }
}

pub struct CsvReader {
    reader: Reader<File>,
    record: ByteRecord,
    label: String,
    wanted: Vec<(usize, Column)>,
}

impl CsvReader {
    pub fn open(table: &Table, delimiter: u8, wanted: &[usize]) -> Result<Self> {
        let mut reader = open_records(&table.path, &table.file, delimiter)?;
        let fields = reader
            .byte_headers()
            .map_err(|error| read_error(&table.file, &error))?
            .len();
        if fields != table.columns.len() {
            return Err(Error::data(format!(
                "{} changed while the query was starting",
                table.file
            )));
        }
        Ok(Self {
            reader,
            record: ByteRecord::new(),
            label: table.file.clone(),
            wanted: wanted
                .iter()
                .map(|index| (*index, table.columns[*index].clone()))
                .collect(),
        })
    }
}

impl RowReader for CsvReader {
    fn advance(&mut self) -> Result<bool> {
        self.reader
            .read_byte_record(&mut self.record)
            .map_err(|error| read_error(&self.label, &error))
    }

    fn load(&mut self, row: &mut Row, slots: &[usize]) -> Result<()> {
        for &slot in slots {
            let (field_index, column) = &self.wanted[slot];
            let field = &self.record[*field_index];
            row[slot] = if field.is_empty() {
                Value::Null
            } else {
                let text = decode(field, &self.label, &self.record)?;
                convert(text, column.data_type).ok_or_else(|| {
                    let line = self.record.position().map_or(0, |position| position.line());
                    mismatch(&self.label, line, column, text)
                })?
            };
        }
        Ok(())
    }
}

fn convert(text: &str, data_type: DataType) -> Option<Value> {
    match data_type {
        DataType::Integer => parse_integer(text).map(Value::Int),
        DataType::Double => parse_integer(text)
            .map(|number| number as f64)
            .or_else(|| parse_double(text))
            .map(Value::Float),
        DataType::Boolean => parse_boolean(text).map(Value::Bool),
        DataType::Text | DataType::Null => Some(Value::text(text)),
    }
}
