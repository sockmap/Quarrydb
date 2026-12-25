use crate::engine::Running;
use crate::error::{Error, Result};
use crate::plan::binder::OutputColumn;
use crate::value::{DataType, Row, Value};
use std::collections::HashSet;
use std::io::{ErrorKind as IoErrorKind, Write};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

const MAX_CELL_WIDTH: usize = 60;

#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum Format {
    Table,
    Csv,
    Json,
    Jsonl,
}

pub enum Written {
    Complete(u64),
    ReaderClosed,
}

pub fn write_rows(running: &mut Running, format: Format, out: &mut dyn Write) -> Result<Written> {
    let names = unique_names(&running.output);
    let outcome = match format {
        Format::Table => write_table(running, out),
        Format::Csv => write_csv(running, out),
        Format::Json => write_json(running, &names, out),
        Format::Jsonl => write_json_lines(running, &names, out),
    };
    match outcome {
        Ok(rows) => Ok(Written::Complete(rows)),
        Err(Failure::Closed) => Ok(Written::ReaderClosed),
        Err(Failure::Query(error)) => Err(error),
    }
}

enum Failure {
    Closed,
    Query(Error),
}

impl From<Error> for Failure {
    fn from(error: Error) -> Self {
        Failure::Query(error)
    }
}

impl From<std::io::Error> for Failure {
    fn from(error: std::io::Error) -> Self {
        if error.kind() == IoErrorKind::BrokenPipe {
            Failure::Closed
        } else {
            Failure::Query(Error::execution(format!(
                "cannot write the results: {error}"
            )))
        }
    }
}

impl From<csv::Error> for Failure {
    fn from(error: csv::Error) -> Self {
        match error.into_kind() {
            csv::ErrorKind::Io(error) => error.into(),
            other => Failure::Query(Error::execution(format!(
                "cannot write the results: {other:?}"
            ))),
        }
    }
}

type Outcome = std::result::Result<u64, Failure>;

fn write_table(running: &mut Running, out: &mut dyn Write) -> Outcome {
    let headers: Vec<String> = running
        .output
        .iter()
        .map(|column| printable(&column.name))
        .collect();
    let right: Vec<bool> = running
        .output
        .iter()
        .map(|column| matches!(column.data_type, DataType::Integer | DataType::Double))
        .collect();
    let mut lines = Vec::new();
    while let Some(batch) = running.next_batch()? {
        for row in batch {
            lines.push(
                row.iter()
                    .map(|value| printable(&value.to_string()))
                    .collect::<Vec<_>>(),
            );
        }
    }
    let widths: Vec<usize> = headers
        .iter()
        .enumerate()
        .map(|(index, header)| {
            lines
                .iter()
                .map(|line| line[index].width())
                .chain(std::iter::once(header.width()))
                .max()
                .unwrap_or(0)
        })
        .collect();
    let rule = |left: &str, middle: &str, end: &str| {
        let bars: Vec<String> = widths.iter().map(|width| "─".repeat(width + 2)).collect();
        format!("{left}{}{end}", bars.join(middle))
    };
    writeln!(out, "{}", rule("┌", "┬", "┐"))?;
    writeln!(out, "{}", table_line(&headers, &widths, &right))?;
    writeln!(out, "{}", rule("├", "┼", "┤"))?;
    for line in &lines {
        writeln!(out, "{}", table_line(line, &widths, &right))?;
    }
    writeln!(out, "{}", rule("└", "┴", "┘"))?;
    out.flush()?;
    Ok(lines.len() as u64)
}

fn table_line(cells: &[String], widths: &[usize], right: &[bool]) -> String {
    let padded: Vec<String> = cells
        .iter()
        .enumerate()
        .map(|(index, cell)| {
            let space = " ".repeat(widths[index] - cell.width());
            if right[index] {
                format!(" {space}{cell} ")
            } else {
                format!(" {cell}{space} ")
            }
        })
        .collect();
    format!("│{}│", padded.join("│"))
}

fn printable(text: &str) -> String {
    let mut shown = String::new();
    let mut width = 0;
    for character in text.chars() {
        let piece = if character.is_control() {
            character.escape_default().to_string()
        } else {
            character.to_string()
        };
        width += piece.chars().map(|c| c.width().unwrap_or(0)).sum::<usize>();
        if width > MAX_CELL_WIDTH {
            shown.push('…');
            break;
        }
        shown.push_str(&piece);
    }
    shown
}

fn write_csv(running: &mut Running, out: &mut dyn Write) -> Outcome {
    let mut writer = csv::Writer::from_writer(out);
    writer.write_record(running.output.iter().map(|column| column.name.as_str()))?;
    let mut rows = 0;
    while let Some(batch) = running.next_batch()? {
        for row in &batch {
            writer.write_record(row.iter().map(|value| match value {
                Value::Null => String::new(),
                other => other.to_string(),
            }))?;
        }
        rows += batch.len() as u64;
    }
    writer.flush()?;
    Ok(rows)
}

fn write_json(running: &mut Running, names: &[String], out: &mut dyn Write) -> Outcome {
    let mut rows = 0;
    out.write_all(b"[")?;
    while let Some(batch) = running.next_batch()? {
        for row in &batch {
            out.write_all(if rows == 0 { b"\n  " } else { b",\n  " })?;
            write_object(names, row, out)?;
            rows += 1;
        }
    }
    out.write_all(if rows == 0 { b"]\n" } else { b"\n]\n" })?;
    out.flush()?;
    Ok(rows)
}

fn write_json_lines(running: &mut Running, names: &[String], out: &mut dyn Write) -> Outcome {
    let mut rows = 0;
    while let Some(batch) = running.next_batch()? {
        for row in &batch {
            write_object(names, row, out)?;
            out.write_all(b"\n")?;
        }
        rows += batch.len() as u64;
    }
    out.flush()?;
    Ok(rows)
}

fn write_object(names: &[String], row: &Row, out: &mut dyn Write) -> std::io::Result<()> {
    let object: serde_json::Map<String, serde_json::Value> = names
        .iter()
        .cloned()
        .zip(row.iter().map(json_value))
        .collect();
    out.write_all(serde_json::Value::Object(object).to_string().as_bytes())
}

pub fn json_value(value: &Value) -> serde_json::Value {
    match value {
        Value::Null => serde_json::Value::Null,
        Value::Bool(flag) => (*flag).into(),
        Value::Int(number) => (*number).into(),
        Value::Float(number) => (*number).into(),
        Value::Text(text) => text.as_ref().into(),
    }
}

fn unique_names(output: &[OutputColumn]) -> Vec<String> {
    let mut taken = HashSet::new();
    output
        .iter()
        .map(|column| {
            let mut name = column.name.clone();
            let mut suffix = 2;
            while !taken.insert(name.clone()) {
                name = format!("{}_{suffix}", column.name);
                suffix += 1;
            }
            name
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terminal_escapes_are_neutralised() {
        assert_eq!(printable("a\u{1b}[31mb\n"), "a\\u{1b}[31mb\\n");
    }

    #[test]
    fn wide_text_is_measured_in_columns() {
        let shown = printable(&"岩".repeat(50));
        assert_eq!(shown.width(), MAX_CELL_WIDTH + 1);
    }

    #[test]
    fn repeated_names_get_suffixes() {
        let output: Vec<OutputColumn> = ["id", "id", "id_2"]
            .into_iter()
            .map(|name| OutputColumn {
                name: name.to_string(),
                data_type: DataType::Integer,
            })
            .collect();
        assert_eq!(unique_names(&output), vec!["id", "id_2", "id_2_2"]);
    }
}
