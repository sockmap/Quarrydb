mod catalog;
mod csv_file;
mod infer;
mod jsonl_file;

pub use catalog::{Catalog, FileEntry, TableListing};

use crate::error::{Error, ErrorKind, Result};
use crate::value::{DataType, Row};
use std::fs::File;
use std::io::{BufRead, Read};
use std::path::PathBuf;

const MAX_LINE_BYTES: u64 = 64 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileFormat {
    Csv { delimiter: u8 },
    JsonLines,
}

impl FileFormat {
    pub fn label(self) -> &'static str {
        match self {
            FileFormat::Csv { delimiter: b'\t' } => "TSV",
            FileFormat::Csv { .. } => "CSV",
            FileFormat::JsonLines => "JSONL",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Column {
    pub name: String,
    pub data_type: DataType,
    pub null_count: u64,
}

#[derive(Debug, Clone)]
pub struct Table {
    pub name: String,
    pub file: String,
    pub path: PathBuf,
    pub format: FileFormat,
    pub bytes: u64,
    pub row_count: u64,
    pub columns: Vec<Column>,
}

pub trait RowReader {
    fn advance(&mut self) -> Result<bool>;
    fn load(&mut self, row: &mut Row, slots: &[usize]) -> Result<()>;
}

impl Table {
    pub fn reader(&self, wanted: &[usize]) -> Result<Box<dyn RowReader>> {
        Ok(match self.format {
            FileFormat::Csv { delimiter } => {
                Box::new(csv_file::CsvReader::open(self, delimiter, wanted)?)
            }
            FileFormat::JsonLines => Box::new(jsonl_file::JsonLinesReader::open(self, wanted)?),
        })
    }
}

fn open_file(path: &std::path::Path, label: &str) -> Result<File> {
    File::open(path).map_err(|error| Error::data(format!("cannot open {label}: {error}")))
}

fn read_limited_line(reader: &mut impl BufRead, line: &mut Vec<u8>) -> std::io::Result<usize> {
    line.clear();
    let length = reader
        .by_ref()
        .take(MAX_LINE_BYTES + 1)
        .read_until(b'\n', line)?;
    if length as u64 > MAX_LINE_BYTES {
        return Err(std::io::Error::other("a line is longer than 64 MiB"));
    }
    Ok(length)
}

fn mismatch(file: &str, line: u64, column: &Column, text: &str) -> Error {
    let shown: String = text.chars().take(40).collect();
    Error::new(
        ErrorKind::Data,
        format!(
            "{file}, line {line}: '{shown}' in column \"{}\" is not a valid {}",
            column.name, column.data_type
        ),
    )
    .with_hint("the file may have changed while the query was running; run it again")
}
