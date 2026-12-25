mod common;

use common::{Folder, fail, rows};
use quarrydb::value::DataType;

fn schema(folder: &Folder, table: &str) -> Vec<(String, DataType, u64)> {
    let table = folder.engine().catalog().table(table).unwrap();
    table
        .columns
        .iter()
        .map(|column| (column.name.clone(), column.data_type, column.null_count))
        .collect()
}

fn column(name: &str, data_type: DataType, nulls: u64) -> (String, DataType, u64) {
    (name.to_string(), data_type, nulls)
}

#[test]
fn csv_types_come_from_every_row() {
    let mut content = String::from("id,price,zip,active,note\n");
    for id in 0..3000 {
        content.push_str(&format!("{id},{id},0{id},true,\n"));
    }
    content.push_str("3000,1.5,x,FALSE,late\n");
    let folder = Folder::with(&[("t.csv", &content)]);
    assert_eq!(
        schema(&folder, "t"),
        vec![
            column("id", DataType::Integer, 0),
            column("price", DataType::Double, 0),
            column("zip", DataType::Text, 0),
            column("active", DataType::Boolean, 0),
            column("note", DataType::Text, 3000),
        ]
    );
}

#[test]
fn csv_quoting_line_endings_and_bom() {
    let folder = Folder::with(&[(
        "t.csv",
        "\u{feff}name,quote\r\n\"Lee, A\",\"said \"\"hi\"\"\"\r\n\"two\nlines\",x\r\n",
    )]);
    let engine = folder.engine();
    assert_eq!(
        rows(&engine, "SELECT name, quote FROM t"),
        vec!["Lee, A|said \"hi\"", "two\nlines|x"]
    );
}

#[test]
fn delimiters_are_detected() {
    let folder = Folder::with(&[
        ("semi.csv", "a;b\n1,5;2\n"),
        ("pipe.csv", "\"x,y,z\"|b\n1|2\n"),
        ("tab.tsv", "a\tb,c\n1\t2\n"),
    ]);
    let engine = folder.engine();
    assert_eq!(rows(&engine, "SELECT a, b FROM semi"), vec!["1,5|2"]);
    assert_eq!(rows(&engine, "SELECT \"x,y,z\", b FROM pipe"), vec!["1|2"]);
    assert_eq!(rows(&engine, "SELECT \"b,c\" FROM tab"), vec!["2"]);
}

#[test]
fn header_names_are_made_unique() {
    let folder = Folder::with(&[("t.csv", "a,a,,A\n1,2,3,4\n")]);
    let engine = folder.engine();
    assert_eq!(
        rows(&engine, "SELECT a, a_2, column_3, \"A\" FROM t"),
        vec!["1|2|3|4"]
    );
}

#[test]
fn malformed_csv_names_the_line() {
    let folder = Folder::with(&[("ragged.csv", "a,b\n1,2\n3\n"), ("empty.csv", "")]);
    folder.write("latin.csv", b"a,b\n1,caf\xe9\n");
    folder.write("wide.csv", b"\xff\xfea\x00");
    let engine = folder.engine();
    assert!(
        fail(&engine, "SELECT * FROM ragged")
            .message
            .contains("line 3: the row has 1 fields")
    );
    assert!(
        fail(&engine, "SELECT * FROM empty")
            .message
            .contains("no header")
    );
    assert!(
        fail(&engine, "SELECT * FROM latin")
            .message
            .contains("line 2")
    );
    assert!(
        fail(&engine, "SELECT * FROM wide")
            .message
            .contains("UTF-16")
    );
}

#[test]
fn header_only_files_have_no_rows() {
    let folder = Folder::with(&[("t.csv", "a,b\n")]);
    let engine = folder.engine();
    assert_eq!(
        rows(&engine, "SELECT count(*), sum(1) FROM t"),
        vec!["0|NULL"]
    );
    assert!(rows(&engine, "SELECT * FROM t").is_empty());
}

#[test]
fn json_lines_merge_fields_across_rows() {
    let folder = Folder::with(&[(
        "t.jsonl",
        "{\"id\":1,\"tags\":[\"a\",\"b\"]}\n\n{\"id\":2.5,\"extra\":true,\"tags\":null}\r\n{\"mixed\":1}\n{\"mixed\":\"x\"}",
    )]);
    assert_eq!(
        schema(&folder, "t"),
        vec![
            column("id", DataType::Double, 2),
            column("tags", DataType::Text, 3),
            column("extra", DataType::Boolean, 3),
            column("mixed", DataType::Text, 2),
        ]
    );
    let engine = folder.engine();
    assert_eq!(
        rows(
            &engine,
            "SELECT id, json_get(tags, '1'), extra, mixed FROM t"
        ),
        vec![
            "1.0|b|NULL|NULL",
            "2.5|NULL|true|NULL",
            "NULL|NULL|NULL|1",
            "NULL|NULL|NULL|x"
        ]
    );
}

#[test]
fn malformed_json_names_the_line() {
    let folder = Folder::with(&[
        ("broken.jsonl", "{\"a\":1}\n{\"a\":}\n"),
        ("array.jsonl", "[1,2]\n"),
        ("trailing.jsonl", "{\"a\":1} {\"a\":2}\n"),
        ("blank.jsonl", "\n\n"),
    ]);
    let deep = format!("{{\"a\":{}{}}}\n", "[".repeat(100_000), "]".repeat(100_000));
    folder.write("deep.jsonl", deep);
    let engine = folder.engine();
    assert!(
        fail(&engine, "SELECT a FROM broken")
            .message
            .contains("line 2, column 6")
    );
    assert!(
        fail(&engine, "SELECT a FROM array")
            .message
            .contains("line 1")
    );
    assert!(
        fail(&engine, "SELECT a FROM trailing")
            .message
            .contains("trailing")
    );
    assert!(
        fail(&engine, "SELECT a FROM blank")
            .message
            .contains("no fields")
    );
    assert!(
        fail(&engine, "SELECT a FROM deep")
            .message
            .contains("recursion")
    );
}

#[test]
fn table_names_resolve_by_stem_file_and_folder() {
    let folder = Folder::with(&[
        ("orders.csv", "a\n1\n"),
        ("orders.jsonl", "{\"a\":2}\n"),
        ("2024/Sales.csv", "a\n3\n"),
        ("notes.txt", "a\n4\n"),
        (".hidden.csv", "a\n5\n"),
    ]);
    let engine = folder.engine();
    assert_eq!(rows(&engine, "SELECT a FROM 'orders.jsonl'"), vec!["2"]);
    assert_eq!(
        rows(&engine, "SELECT sales.a FROM \"2024/sales\""),
        vec!["3"]
    );
    assert!(
        fail(&engine, "SELECT a FROM orders")
            .message
            .contains("more than one")
    );
    assert!(
        fail(&engine, "SELECT a FROM notes")
            .message
            .contains("no table")
    );
    assert!(
        fail(&engine, "SELECT a FROM '.hidden.csv'")
            .message
            .contains("no table")
    );
}

#[test]
fn edits_are_seen_by_the_next_query() {
    let folder = Folder::with(&[("t.csv", "a\n1\n")]);
    let engine = folder.engine();
    assert_eq!(rows(&engine, "SELECT a + 1 FROM t"), vec!["2"]);
    folder.write("t.csv", "a\nnow text\n");
    assert_eq!(rows(&engine, "SELECT a FROM t"), vec!["now text"]);
}

#[test]
fn paths_cannot_leave_the_data_folder() {
    let outside = Folder::with(&[("secret.csv", "a\nsecret\n")]);
    let folder = Folder::with(&[("t.csv", "a\n1\n")]);
    let engine = folder.engine();
    let absolute = outside.path().join("secret.csv").display().to_string();
    let parent = format!(
        "../{}/secret.csv",
        outside.path().file_name().unwrap().to_str().unwrap()
    );
    let attempts = [
        absolute.clone(),
        absolute.replace('\\', "/"),
        parent.clone(),
        parent.replace('/', "\\"),
        format!("t.csv/../{parent}"),
        format!("\\\\?\\{absolute}"),
        "t.csv::$DATA".to_string(),
        "./t.csv".to_string(),
        "%2e%2e/secret.csv".to_string(),
        "t.csv\0".to_string(),
    ];
    for attempt in attempts {
        let error = fail(&engine, &format!("SELECT * FROM '{attempt}'"));
        assert!(
            error.message.contains("no table"),
            "{attempt}: {}",
            error.message
        );
    }
}

#[cfg(windows)]
#[test]
fn junctions_that_leave_the_folder_are_ignored() {
    let outside = Folder::with(&[("secret.csv", "a\nsecret\n")]);
    let folder = Folder::with(&[("inside/t.csv", "a\n1\n")]);
    for (link, target) in [
        ("escape", outside.path().to_path_buf()),
        ("alias", folder.path().join("inside")),
    ] {
        let status = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(folder.path().join(link))
            .arg(target)
            .output()
            .unwrap()
            .status;
        assert!(status.success());
    }
    let files: Vec<String> = folder
        .engine()
        .catalog()
        .files()
        .unwrap()
        .into_iter()
        .map(|entry| entry.file)
        .collect();
    assert_eq!(files, vec!["alias/t.csv", "inside/t.csv"]);
    for link in ["escape", "alias"] {
        std::fs::remove_dir(folder.path().join(link)).unwrap();
    }
}

#[cfg(unix)]
#[test]
fn symlinks_that_leave_the_folder_are_ignored() {
    let outside = Folder::with(&[("secret.csv", "a\nsecret\n")]);
    let folder = Folder::with(&[("t.csv", "a\n1\n")]);
    std::os::unix::fs::symlink(
        outside.path().join("secret.csv"),
        folder.path().join("s.csv"),
    )
    .unwrap();
    assert_eq!(folder.engine().catalog().files().unwrap().len(), 1);
}
