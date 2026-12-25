#![allow(dead_code)]

use quarrydb::engine::{Engine, Prepared, Request};
use quarrydb::error::{Error, Result};
use quarrydb::exec::Limits;
use quarrydb::plan::explain::render;
use quarrydb::value::{Row, Value};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

static NEXT_FOLDER: AtomicU32 = AtomicU32::new(0);

pub struct Folder {
    path: PathBuf,
}

impl Folder {
    pub fn new() -> Self {
        let serial = NEXT_FOLDER.fetch_add(1, Ordering::Relaxed);
        let name = format!("quarrydb-test-{}-{serial}", std::process::id());
        let path = std::env::temp_dir().join(name);
        std::fs::create_dir_all(&path).unwrap();
        Self { path }
    }

    pub fn with(files: &[(&str, &str)]) -> Self {
        let folder = Self::new();
        for (name, content) in files {
            folder.write(name, content);
        }
        folder
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn write(&self, name: &str, content: impl AsRef<[u8]>) {
        let path = self.path.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, content).unwrap();
    }

    pub fn engine(&self) -> Engine {
        Engine::open(&self.path).unwrap()
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.path).ok();
    }
}

pub fn prepare(engine: &Engine, sql: &str) -> Result<Prepared> {
    match engine.prepare(sql)? {
        Request::Rows(prepared) | Request::Explain { prepared, .. } => Ok(prepared),
    }
}

pub fn run_with(engine: &Engine, sql: &str, limits: Limits, optimized: bool) -> Result<Vec<Row>> {
    let prepared = prepare(engine, sql)?;
    let mut running = if optimized {
        prepared.run(limits)?
    } else {
        prepared.run_unoptimized(limits)?
    };
    let mut rows = Vec::new();
    while let Some(batch) = running.next_batch()? {
        rows.extend(batch);
    }
    Ok(rows)
}

pub fn run(engine: &Engine, sql: &str) -> Vec<Row> {
    match run_with(engine, sql, Limits::default(), true) {
        Ok(rows) => rows,
        Err(error) => panic!("{}", error.render(sql)),
    }
}

pub fn fail(engine: &Engine, sql: &str) -> Error {
    match run_with(engine, sql, Limits::default(), true) {
        Ok(rows) => panic!("{sql} returned {rows:?}"),
        Err(error) => error,
    }
}

pub fn show(rows: &[Row]) -> Vec<String> {
    rows.iter()
        .map(|row| {
            row.iter()
                .map(Value::to_string)
                .collect::<Vec<_>>()
                .join("|")
        })
        .collect()
}

pub fn rows(engine: &Engine, sql: &str) -> Vec<String> {
    show(&run(engine, sql))
}

pub fn plan(engine: &Engine, sql: &str) -> String {
    render(&prepare(engine, sql).unwrap().optimized_plan())
}
