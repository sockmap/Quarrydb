use super::{FileFormat, Table, csv_file, jsonl_file};
use crate::error::{Error, ErrorKind, Result};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::SystemTime;

const MAX_DEPTH: usize = 6;
const MAX_FILES: usize = 5_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileEntry {
    pub name: String,
    pub file: String,
    pub path: PathBuf,
    pub bytes: u64,
    modified: Option<SystemTime>,
}

pub struct TableListing {
    pub entry: FileEntry,
    pub table: Result<Arc<Table>>,
}

struct CachedTable {
    bytes: u64,
    modified: Option<SystemTime>,
    table: Arc<Table>,
}

pub struct Catalog {
    root: PathBuf,
    cache: Mutex<HashMap<PathBuf, CachedTable>>,
}

impl Catalog {
    pub fn open(folder: &Path) -> Result<Self> {
        let root = folder.canonicalize().map_err(|error| {
            Error::data(format!(
                "cannot open the data folder {}: {error}",
                folder.display()
            ))
        })?;
        if !root.is_dir() {
            return Err(Error::data(format!("{} is not a folder", folder.display())));
        }
        Ok(Self {
            root,
            cache: Mutex::new(HashMap::new()),
        })
    }

    pub fn folder_name(&self) -> String {
        self.root.file_name().map_or_else(
            || "data".to_string(),
            |name| name.to_string_lossy().into_owned(),
        )
    }

    pub fn files(&self) -> Result<Vec<FileEntry>> {
        let mut entries = Vec::new();
        self.collect(&self.root, "", 0, &mut entries)?;
        entries.sort_by(|a, b| a.file.cmp(&b.file));
        Ok(entries)
    }

    pub fn tables(&self) -> Result<Vec<TableListing>> {
        Ok(self
            .files()?
            .into_iter()
            .map(|entry| TableListing {
                table: self.load(&entry),
                entry,
            })
            .collect())
    }

    pub fn table(&self, name: &str) -> Result<Arc<Table>> {
        let entry = self.find(name)?;
        self.load(&entry)
    }

    fn find(&self, name: &str) -> Result<FileEntry> {
        let entries = self.files()?;
        let exact = |entry: &&FileEntry| entry.file == name;
        if let Some(entry) = entries.iter().find(exact) {
            return Ok(entry.clone());
        }
        let matches: Vec<&FileEntry> = entries
            .iter()
            .filter(|entry| same_name(&entry.name, name) || same_name(&entry.file, name))
            .collect();
        match matches.as_slice() {
            [entry] => Ok((*entry).clone()),
            [] => Err(unknown_table(name, &entries)),
            several => {
                let files: Vec<String> = several
                    .iter()
                    .map(|entry| format!("\"{}\"", entry.file))
                    .collect();
                Err(Error::new(
                    ErrorKind::Name,
                    format!("\"{name}\" matches more than one file"),
                )
                .with_hint(format!("use the full file name: {}", files.join(" or "))))
            }
        }
    }

    fn collect(
        &self,
        folder: &Path,
        prefix: &str,
        depth: usize,
        entries: &mut Vec<FileEntry>,
    ) -> Result<()> {
        let unreadable =
            |error: std::io::Error| Error::data(format!("cannot list the data folder: {error}"));
        for item in fs::read_dir(folder).map_err(unreadable)? {
            let item = item.map_err(unreadable)?;
            let Some(file_name) = item.file_name().to_str().map(str::to_string) else {
                continue;
            };
            if file_name.starts_with('.') {
                continue;
            }
            let Some(path) = self.contained(&item.path()) else {
                continue;
            };
            let Ok(metadata) = fs::metadata(&path) else {
                continue;
            };
            let file = format!("{prefix}{file_name}");
            if metadata.is_dir() {
                if depth < MAX_DEPTH {
                    self.collect(&path, &format!("{file}/"), depth + 1, entries)?;
                }
            } else if metadata.is_file() && has_known_extension(&path) {
                if entries.len() == MAX_FILES {
                    return Err(Error::new(
                        ErrorKind::Limit,
                        format!("the data folder holds more than {MAX_FILES} data files"),
                    ));
                }
                let stem = file.rfind('.').map_or(file.as_str(), |dot| &file[..dot]);
                entries.push(FileEntry {
                    name: stem.to_string(),
                    file: file.clone(),
                    path,
                    bytes: metadata.len(),
                    modified: metadata.modified().ok(),
                });
            }
        }
        Ok(())
    }

    fn contained(&self, path: &Path) -> Option<PathBuf> {
        path.canonicalize()
            .ok()
            .filter(|resolved| resolved.starts_with(&self.root))
    }

    fn load(&self, entry: &FileEntry) -> Result<Arc<Table>> {
        let path = self.contained(&entry.path).ok_or_else(|| {
            Error::data(format!("{} is no longer in the data folder", entry.file))
        })?;
        if let Some(table) = self.cached(entry) {
            return Ok(table);
        }
        let format = file_format(&path, &entry.file)?;
        let (columns, row_count) = match format {
            FileFormat::Csv { delimiter } => csv_file::inspect(&path, &entry.file, delimiter)?,
            FileFormat::JsonLines => jsonl_file::inspect(&path, &entry.file)?,
        };
        let table = Arc::new(Table {
            name: entry.name.clone(),
            file: entry.file.clone(),
            path,
            format,
            bytes: entry.bytes,
            row_count,
            columns,
        });
        self.cache
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(
                entry.path.clone(),
                CachedTable {
                    bytes: entry.bytes,
                    modified: entry.modified,
                    table: table.clone(),
                },
            );
        Ok(table)
    }

    fn cached(&self, entry: &FileEntry) -> Option<Arc<Table>> {
        let cache = self.cache.lock().unwrap_or_else(PoisonError::into_inner);
        cache
            .get(&entry.path)
            .filter(|cached| cached.bytes == entry.bytes && cached.modified == entry.modified)
            .filter(|cached| cached.modified.is_some() && cached.table.file == entry.file)
            .map(|cached| cached.table.clone())
    }
}

fn same_name(left: &str, right: &str) -> bool {
    left.to_lowercase() == right.to_lowercase()
}

fn extension(path: &Path) -> String {
    path.extension()
        .and_then(|extension| extension.to_str())
        .unwrap_or("")
        .to_ascii_lowercase()
}

fn has_known_extension(path: &Path) -> bool {
    ["csv", "tsv", "jsonl", "ndjson"].contains(&extension(path).as_str())
}

fn file_format(path: &Path, label: &str) -> Result<FileFormat> {
    match extension(path).as_str() {
        "tsv" => Ok(FileFormat::Csv { delimiter: b'\t' }),
        "csv" => Ok(FileFormat::Csv {
            delimiter: csv_file::sniff_delimiter(path, label)?,
        }),
        _ => Ok(FileFormat::JsonLines),
    }
}

fn unknown_table(name: &str, entries: &[FileEntry]) -> Error {
    let error = Error::new(ErrorKind::Name, format!("there is no table \"{name}\""));
    let names: Vec<&str> = entries.iter().map(|entry| entry.name.as_str()).collect();
    match crate::suggest::closest(name, &names) {
        Some(similar) => error.with_hint(format!("did you mean \"{similar}\"?")),
        None if names.is_empty() => {
            error.with_hint("the data folder has no .csv, .tsv, .jsonl or .ndjson files")
        }
        None => error.with_hint(format!("available: {}", list_some(&names))),
    }
}

fn list_some(names: &[&str]) -> String {
    let mut text = names.iter().take(8).copied().collect::<Vec<_>>().join(", ");
    if names.len() > 8 {
        text.push_str(&format!(" and {} more", names.len() - 8));
    }
    text
}
