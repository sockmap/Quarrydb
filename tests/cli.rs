mod common;

use common::Folder;
use std::process::{Command, Output, Stdio};

fn quarry(folder: &Folder, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_quarry"))
        .args(args)
        .arg("--data")
        .arg(folder.path())
        .stdin(Stdio::null())
        .output()
        .unwrap()
}

fn printed(output: &Output) -> String {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout.clone()).unwrap()
}

fn folder() -> Folder {
    Folder::with(&[("t.csv", "id,name\n1,\"a,b\"\n2,\n")])
}

#[test]
fn table_output_aligns_columns() {
    let output = quarry(&folder(), &["query", "SELECT id, name FROM t"]);
    assert_eq!(
        printed(&output),
        "┌────┬──────┐\n│ id │ name │\n├────┼──────┤\n│  1 │ a,b  │\n│  2 │ NULL │\n└────┴──────┘\n"
    );
    assert!(String::from_utf8_lossy(&output.stderr).starts_with("2 rows in"));
}

#[test]
fn machine_formats_are_exact() {
    let folder = folder();
    let sql = "SELECT id, name FROM t";
    assert_eq!(
        printed(&quarry(&folder, &["query", sql, "--format", "csv"])),
        "id,name\n1,\"a,b\"\n2,\n"
    );
    assert_eq!(
        printed(&quarry(&folder, &["query", sql, "--format", "json"])),
        "[\n  {\"id\":1,\"name\":\"a,b\"},\n  {\"id\":2,\"name\":null}\n]\n"
    );
    assert_eq!(
        printed(&quarry(&folder, &["query", sql, "--format", "jsonl"])),
        "{\"id\":1,\"name\":\"a,b\"}\n{\"id\":2,\"name\":null}\n"
    );
    let empty = quarry(
        &folder,
        &["query", "SELECT id FROM t WHERE id > 5", "--format", "json"],
    );
    assert_eq!(printed(&empty), "[]\n");
}

#[test]
fn csv_output_can_be_queried_again() {
    let folder = folder();
    let first = printed(&quarry(
        &folder,
        &["query", "SELECT * FROM t", "--format", "csv"],
    ));
    folder.write("again.csv", &first);
    let second = printed(&quarry(
        &folder,
        &["query", "SELECT * FROM again", "--format", "csv"],
    ));
    assert_eq!(first, second);
}

#[test]
fn errors_point_into_the_query() {
    let output = quarry(&folder(), &["query", "SELECT id\nFROM t WHERE nam = 'x'"]);
    assert_eq!(output.status.code(), Some(1));
    assert!(output.stdout.is_empty());
    assert_eq!(
        String::from_utf8(output.stderr).unwrap(),
        "name error: there is no column \"nam\" (line 2, column 14)\n 2 | FROM t WHERE nam = 'x'\n   |              ^^^\n hint: did you mean \"name\"?\n"
    );
}

#[test]
fn explain_tables_and_schema() {
    let folder = folder();
    folder.write("q.sql", "SELECT name FROM t WHERE id = 1");
    let file = folder.path().join("q.sql").display().to_string();
    let plan = printed(&quarry(&folder, &["explain", "--file", &file]));
    assert_eq!(
        plan,
        "Project\n│   output: t.name\n└─ CSV scan\n       file: t.csv\n       rows in file: 2\n       columns: name (1 of 2)\n       filter: t.id = 1\n"
    );
    assert!(printed(&quarry(&folder, &["query", "EXPLAIN ANALYZE SELECT 1"])).contains("[rows 1"));
    assert_eq!(
        printed(&quarry(&folder, &["tables"])),
        "t  CSV  2 rows, 2 columns\n"
    );
    assert!(printed(&quarry(&folder, &["schema", "t"])).contains("name  TEXT     1 null"));
}

#[test]
fn a_missing_folder_is_reported() {
    let output = Command::new(env!("CARGO_BIN_EXE_quarry"))
        .args(["tables", "--data", "no-such-folder"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&output.stderr).contains("no-such-folder"));
}
