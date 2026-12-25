mod common;

use common::{Folder, run_with, show};
use quarrydb::engine::Engine;
use quarrydb::exec::Limits;
use quarrydb::value::{Row, Value};
use rusqlite::Connection;
use rusqlite::types::ValueRef;
use std::cmp::Ordering;

struct Random(u64);

impl Random {
    fn below(&mut self, limit: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0.wrapping_mul(0x2545_f491_4f6c_dd1d) >> 32) as usize % limit
    }

    fn chance(&mut self, percent: usize) -> bool {
        self.below(100) < percent
    }

    fn pick<'a, T: ?Sized>(&mut self, items: &[&'a T]) -> &'a T {
        items[self.below(items.len())]
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Kind {
    Int,
    Real,
    Text,
    Bool,
}

const COLUMNS: [(&str, Kind); 5] = [
    ("k", Kind::Int),
    ("n", Kind::Int),
    ("r", Kind::Real),
    ("t", Kind::Text),
    ("b", Kind::Bool),
];

const WORDS: [&str; 12] = [
    "granite",
    "Granite",
    "slate",
    "a_b",
    "50%",
    "it's",
    "x,y",
    "\"q\"",
    "é",
    "  pad ",
    "two\nlines",
    "~",
];

fn random_value(random: &mut Random, kind: Kind) -> Value {
    if random.chance(18) {
        return Value::Null;
    }
    match kind {
        Kind::Int => Value::Int(random.below(13) as i64 - 4),
        Kind::Real => Value::Float((random.below(33) as f64 - 12.0) / 4.0),
        Kind::Text => Value::text(WORDS[random.below(WORDS.len())]),
        Kind::Bool => Value::Bool(random.chance(50)),
    }
}

fn csv_field(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::Text(text) => format!("\"{}\"", text.replace('"', "\"\"")),
        other => other.to_string(),
    }
}

fn json_field(value: &Value) -> serde_json::Value {
    match value {
        Value::Null => serde_json::Value::Null,
        Value::Bool(flag) => (*flag).into(),
        Value::Int(number) => (*number).into(),
        Value::Float(number) => (*number).into(),
        Value::Text(text) => text.as_ref().into(),
    }
}

fn sqlite_literal(value: &Value) -> String {
    match value {
        Value::Null => "NULL".into(),
        Value::Text(text) => format!("'{}'", text.replace('\'', "''")),
        other => other.to_string(),
    }
}

struct World {
    folder: Folder,
    engine: Engine,
    sqlite: Connection,
}

fn sentinel() -> Row {
    vec![
        Value::Int(1),
        Value::Int(2),
        Value::Float(0.5),
        Value::text("slate"),
        Value::Bool(true),
    ]
}

fn build_world(random: &mut Random, max_rows: usize) -> World {
    let folder = Folder::new();
    let sqlite = Connection::open_in_memory().unwrap();
    sqlite
        .pragma_update(None, "case_sensitive_like", true)
        .unwrap();
    for (index, name) in ["one", "two", "three"].into_iter().enumerate() {
        let mut rows: Vec<Row> = (0..random.below(max_rows))
            .map(|_| {
                COLUMNS
                    .iter()
                    .map(|(_, kind)| random_value(random, *kind))
                    .collect()
            })
            .collect();
        rows.push(sentinel());
        sqlite
            .execute_batch(&format!(
                "CREATE TABLE {name} (k INTEGER, n INTEGER, r REAL, t TEXT, b BOOLEAN)"
            ))
            .unwrap();
        for row in &rows {
            let values: Vec<String> = row.iter().map(sqlite_literal).collect();
            sqlite
                .execute_batch(&format!(
                    "INSERT INTO {name} VALUES ({})",
                    values.join(", ")
                ))
                .unwrap();
        }
        if index == 1 {
            let lines: Vec<String> = rows.iter().map(|row| json_line(random, row)).collect();
            folder.write(&format!("{name}.jsonl"), lines.join("\n"));
        } else {
            let lines: Vec<String> = rows
                .iter()
                .map(|row| row.iter().map(csv_field).collect::<Vec<_>>().join(","))
                .collect();
            folder.write(
                &format!("{name}.csv"),
                format!("k,n,r,t,b\n{}\n", lines.join("\n")),
            );
        }
    }
    World {
        engine: folder.engine(),
        folder,
        sqlite,
    }
}

fn json_line(random: &mut Random, row: &Row) -> String {
    let mut object = serde_json::Map::new();
    for ((name, _), value) in COLUMNS.iter().zip(row) {
        if !value.is_null() || random.chance(50) {
            object.insert((*name).to_string(), json_field(value));
        }
    }
    serde_json::Value::Object(object).to_string()
}

struct Source {
    alias: &'static str,
    columns: Vec<(String, Kind)>,
}

struct Generator<'a> {
    random: &'a mut Random,
    sources: Vec<Source>,
}

impl Generator<'_> {
    fn column(&mut self, kind: Kind) -> Option<String> {
        let matching: Vec<String> = self
            .sources
            .iter()
            .flat_map(|source| {
                source
                    .columns
                    .iter()
                    .map(move |column| (source.alias, column))
            })
            .filter(|(_, (_, found))| *found == kind)
            .map(|(alias, (name, _))| format!("{alias}.{name}"))
            .collect();
        (!matching.is_empty()).then(|| matching[self.random.below(matching.len())].clone())
    }

    fn leaf(&mut self, kind: Kind) -> String {
        if self.random.chance(75)
            && let Some(column) = self.column(kind)
        {
            return column;
        }
        if self.random.chance(6) {
            return "NULL".into();
        }
        loop {
            let value = random_value(self.random, kind);
            if !value.is_null() {
                return match value {
                    Value::Bool(flag) => flag.to_string().to_uppercase(),
                    other => sqlite_literal(&other),
                };
            }
        }
    }

    fn expr(&mut self, kind: Kind, depth: usize) -> String {
        if depth == 0 || self.random.chance(35) {
            return self.leaf(kind);
        }
        let depth = depth - 1;
        match self.random.below(4) {
            0 => {
                let condition = self.expr(Kind::Bool, depth);
                let (first, second) = (self.expr(kind, depth), self.expr(kind, depth));
                if self.random.chance(30) {
                    return format!("CASE WHEN {condition} THEN {first} END");
                }
                format!("CASE WHEN {condition} THEN {first} ELSE {second} END")
            }
            1 => {
                let (first, second) = (self.expr(kind, depth), self.expr(kind, depth));
                if self.random.chance(40) {
                    format!("nullif({first}, {second})")
                } else {
                    format!("coalesce({first}, {second})")
                }
            }
            _ => match kind {
                Kind::Int => self.integer(depth),
                Kind::Real => self.real(depth),
                Kind::Text => self.text(depth),
                Kind::Bool => self.boolean(depth),
            },
        }
    }

    fn integer(&mut self, depth: usize) -> String {
        match self.random.below(5) {
            0 => format!("length({})", self.expr(Kind::Text, depth)),
            1 => format!("abs({})", self.expr(Kind::Int, depth)),
            2 => format!("(- {})", self.expr(Kind::Int, depth)),
            3 => format!("CAST({} AS INTEGER)", self.expr(Kind::Real, depth)),
            _ => {
                let op = self.random.pick(&["+", "-", "*", "/", "%"]);
                format!(
                    "({} {op} {})",
                    self.expr(Kind::Int, depth),
                    self.expr(Kind::Int, depth)
                )
            }
        }
    }

    fn real(&mut self, depth: usize) -> String {
        match self.random.below(4) {
            0 => format!("round({})", self.expr(Kind::Real, depth)),
            1 => format!("CAST({} AS REAL)", self.expr(Kind::Int, depth)),
            _ => {
                let op = self.random.pick(&["+", "-", "*"]);
                let other = if self.random.chance(30) {
                    Kind::Int
                } else {
                    Kind::Real
                };
                format!(
                    "({} {op} {})",
                    self.expr(Kind::Real, depth),
                    self.expr(other, depth)
                )
            }
        }
    }

    fn text(&mut self, depth: usize) -> String {
        let inner = self.expr(Kind::Text, depth);
        match self.random.below(5) {
            0 => format!("({inner} || {})", self.expr(Kind::Text, depth)),
            1 => format!("trim({inner})"),
            2 => format!("replace({inner}, 'a', '-')"),
            3 => format!(
                "substr({inner}, {}, {})",
                self.random.below(9) as i64 - 4,
                self.random.below(9) as i64 - 3
            ),
            _ => format!("substr({inner}, {})", self.random.below(9) as i64 - 4),
        }
    }

    fn boolean(&mut self, depth: usize) -> String {
        let kind = [Kind::Int, Kind::Real, Kind::Text][self.random.below(3)];
        let not = if self.random.chance(30) { "NOT " } else { "" };
        match self.random.below(9) {
            0 => format!(
                "({} AND {})",
                self.expr(Kind::Bool, depth),
                self.expr(Kind::Bool, depth)
            ),
            1 => format!(
                "({} OR {})",
                self.expr(Kind::Bool, depth),
                self.expr(Kind::Bool, depth)
            ),
            2 => format!("(NOT {})", self.expr(Kind::Bool, depth)),
            3 => format!("({} IS {not}NULL)", self.expr(kind, depth)),
            4 => format!(
                "({} {not}IN ({}, {}, {}))",
                self.expr(kind, depth),
                self.leaf(kind),
                self.leaf(kind),
                self.leaf(kind)
            ),
            5 => format!(
                "({} {not}BETWEEN {} AND {})",
                self.expr(kind, depth),
                self.leaf(kind),
                self.leaf(kind)
            ),
            6 => {
                let pattern = self.random.pick(&[
                    "'%a%'",
                    "'_r%'",
                    "'a!_b' ESCAPE '!'",
                    "'%'",
                    "'%e'",
                    "'50!%' ESCAPE '!'",
                ]);
                format!("({} {not}LIKE {pattern})", self.expr(Kind::Text, depth))
            }
            7 => format!(
                "({} IS {not}DISTINCT FROM {})",
                self.expr(kind, depth),
                self.expr(kind, depth)
            ),
            _ => {
                let op = self.random.pick(&["=", "<>", "<", "<=", ">", ">="]);
                let other = match kind {
                    Kind::Int if self.random.chance(30) => Kind::Real,
                    kind => kind,
                };
                format!(
                    "({} {op} {})",
                    self.expr(kind, depth),
                    self.expr(other, depth)
                )
            }
        }
    }

    fn aggregate(&mut self) -> (String, Kind) {
        let distinct = if self.random.chance(25) {
            "DISTINCT "
        } else {
            ""
        };
        let kind = [Kind::Int, Kind::Real, Kind::Text][self.random.below(3)];
        let number = [Kind::Int, Kind::Real][self.random.below(2)];
        match self.random.below(6) {
            0 => ("count(*)".into(), Kind::Int),
            1 => (
                format!("count({distinct}{})", self.expr(kind, 1)),
                Kind::Int,
            ),
            2 => (format!("sum({distinct}{})", self.expr(number, 1)), number),
            3 => (
                format!("avg({distinct}{})", self.expr(number, 1)),
                Kind::Real,
            ),
            4 => (format!("min({})", self.expr(kind, 1)), kind),
            _ => (format!("max({})", self.expr(kind, 1)), kind),
        }
    }

    fn any_kind(&mut self) -> Kind {
        [Kind::Int, Kind::Real, Kind::Text, Kind::Bool][self.random.below(4)]
    }

    fn source(&mut self, alias: &'static str, nesting: usize) -> String {
        let table = self.random.pick(&["one", "two", "three"]);
        if nesting > 0 && self.random.chance(30) {
            let outer = std::mem::take(&mut self.sources);
            let (sql, kinds) = self.select(nesting - 1, false);
            self.sources = outer;
            let columns = kinds
                .into_iter()
                .enumerate()
                .map(|(index, kind)| (format!("c{index}"), kind))
                .collect();
            self.sources.push(Source { alias, columns });
            return format!("({sql}) AS {alias}");
        }
        let columns = COLUMNS
            .iter()
            .map(|(name, kind)| ((*name).to_string(), *kind))
            .collect();
        self.sources.push(Source { alias, columns });
        format!("{table} AS {alias}")
    }

    fn from(&mut self, nesting: usize) -> String {
        let aliases: [&'static str; 3] = if nesting == 0 {
            ["p", "q", "s"]
        } else {
            ["x", "y", "z"]
        };
        let mut sql = self.source(aliases[0], nesting);
        let joins = [0, 0, 1, 1, 2][self.random.below(5)];
        for alias in &aliases[1..=joins] {
            let left = self.column(Kind::Int);
            let kind = self
                .random
                .pick(&["JOIN", "LEFT JOIN", "RIGHT JOIN", "FULL JOIN", ","]);
            let source = self.source(alias, nesting);
            sql.push_str(&format!(" {kind} {source}"));
            if kind == "," {
                continue;
            }
            let own = self.sources.last().and_then(|source| {
                source
                    .columns
                    .iter()
                    .find(|(_, kind)| *kind == Kind::Int)
                    .map(|(name, _)| format!("{alias}.{name}"))
            });
            let mut on = match (left, own) {
                (Some(left), Some(own)) if self.random.chance(85) => format!("{left} = {own}"),
                _ => self.expr(Kind::Bool, 1),
            };
            if self.random.chance(35) {
                on = format!("{on} AND {}", self.expr(Kind::Bool, 1));
            }
            sql.push_str(&format!(" ON {on}"));
        }
        sql
    }

    fn condition(&mut self) -> String {
        let parts: Vec<String> = (0..=self.random.below(3))
            .map(|_| self.expr(Kind::Bool, 2))
            .collect();
        parts.join(" AND ")
    }

    fn select(&mut self, nesting: usize, ordered: bool) -> (String, Vec<Kind>) {
        let from = self.from(nesting);
        let filter = if self.random.chance(65) {
            format!(" WHERE {}", self.condition())
        } else {
            String::new()
        };
        let grouped = self.random.chance(40);
        let mut kinds = Vec::new();
        let mut items = Vec::new();
        let mut tail = String::new();
        let mut distinct = "";
        if grouped {
            let groups: Vec<(String, Kind)> =
                (0..self.random.below(3)).map(|_| self.group()).collect();
            for (expr, kind) in &groups {
                items.push(expr.clone());
                kinds.push(*kind);
            }
            for _ in 0..=self.random.below(3) {
                let (expr, kind) = self.aggregate();
                items.push(expr);
                kinds.push(kind);
            }
            if !groups.is_empty() {
                let exprs: Vec<String> = groups.iter().map(|(expr, _)| expr.clone()).collect();
                tail.push_str(&format!(" GROUP BY {}", exprs.join(", ")));
                if self.random.chance(35) {
                    let (group, _) = &groups[self.random.below(groups.len())];
                    tail.push_str(&format!(" HAVING count(*) > 1 OR {group} IS NOT NULL"));
                }
            }
        } else {
            for _ in 0..=self.random.below(4) {
                let kind = self.any_kind();
                items.push(self.expr(kind, 2));
                kinds.push(kind);
            }
            if self.random.chance(25) {
                distinct = "DISTINCT ";
            }
        }
        let named: Vec<String> = items
            .iter()
            .enumerate()
            .map(|(index, item)| format!("{item} AS c{index}"))
            .collect();
        let mut sql = format!(
            "SELECT {distinct}{} FROM {from}{filter}{tail}",
            named.join(", ")
        );
        if ordered || self.random.chance(20) {
            sql.push_str(&self.total_order(kinds.len()));
        }
        (sql, kinds)
    }

    fn group(&mut self) -> (String, Kind) {
        let kind = self.any_kind();
        if let Some(column) = self.column(kind) {
            return match (kind, self.random.below(3)) {
                (Kind::Int, 0) => (format!("({column} % 3)"), kind),
                (Kind::Text, 0) => (format!("substr({column}, 1, 1)"), kind),
                (Kind::Real, 0) => (format!("({column} > 1.0)"), Kind::Bool),
                _ => (column, kind),
            };
        }
        let source = &self.sources[self.random.below(self.sources.len())];
        let (name, kind) = &source.columns[0];
        (format!("{}.{name}", source.alias), *kind)
    }

    fn total_order(&mut self, width: usize) -> String {
        let mut order: Vec<usize> = (0..width).collect();
        for index in (1..width).rev() {
            order.swap(index, self.random.below(index + 1));
        }
        let keys: Vec<String> = order
            .into_iter()
            .map(|index| {
                let direction = self.random.pick(&["", " ASC", " DESC"]);
                let nulls = self.random.pick(&["", "", " NULLS FIRST", " NULLS LAST"]);
                format!("c{index}{direction}{nulls}")
            })
            .collect();
        let mut sql = format!(" ORDER BY {}", keys.join(", "));
        if self.random.chance(60) {
            sql.push_str(&format!(" LIMIT {}", self.random.below(12)));
            if self.random.chance(40) {
                sql.push_str(&format!(" OFFSET {}", self.random.below(6)));
            }
        }
        sql
    }
}

fn sqlite_rows(sqlite: &Connection, sql: &str) -> Vec<Row> {
    let mut statement = sqlite
        .prepare(sql)
        .unwrap_or_else(|error| panic!("{error}\n{sql}"));
    let width = statement.column_count();
    let mut cursor = statement.query([]).unwrap();
    let mut rows = Vec::new();
    while let Some(row) = cursor
        .next()
        .unwrap_or_else(|error| panic!("{error}\n{sql}"))
    {
        rows.push(
            (0..width)
                .map(|index| match row.get_ref(index).unwrap() {
                    ValueRef::Null => Value::Null,
                    ValueRef::Integer(number) => Value::Int(number),
                    ValueRef::Real(number) => Value::Float(number),
                    ValueRef::Text(text) => Value::text(std::str::from_utf8(text).unwrap()),
                    ValueRef::Blob(_) => panic!("unexpected blob"),
                })
                .collect(),
        );
    }
    rows
}

fn without_booleans(rows: Vec<Row>) -> Vec<Row> {
    rows.into_iter()
        .map(|row| {
            row.into_iter()
                .map(|value| match value {
                    Value::Bool(flag) => Value::Int(i64::from(flag)),
                    other => other,
                })
                .collect()
        })
        .collect()
}

fn compare_rows(left: &Row, right: &Row) -> Ordering {
    left.iter()
        .zip(right)
        .map(|(a, b)| a.compare(b))
        .find(|ordering| ordering.is_ne())
        .unwrap_or(Ordering::Equal)
}

fn agree(mut left: Vec<Row>, mut right: Vec<Row>, ordered: bool) -> bool {
    if !ordered {
        left.sort_by(compare_rows);
        right.sort_by(compare_rows);
    }
    left.len() == right.len()
        && left
            .iter()
            .zip(&right)
            .all(|(a, b)| a.len() == b.len() && compare_rows(a, b).is_eq())
}

fn check(world: &World, sql: &str, ordered: bool) -> usize {
    let expected = sqlite_rows(&world.sqlite, sql);
    for optimized in [true, false] {
        let actual = match run_with(&world.engine, sql, Limits::default(), optimized) {
            Ok(rows) => without_booleans(rows),
            Err(error) => panic!("optimized={optimized}\n{}\n{sql}", error.render(sql)),
        };
        if !agree(actual.clone(), expected.clone(), ordered) {
            let files: Vec<String> = ["one.csv", "two.jsonl", "three.csv"]
                .iter()
                .map(|name| std::fs::read_to_string(world.folder.path().join(name)).unwrap())
                .collect();
            panic!(
                "optimized={optimized}\n{sql}\nquarry: {:#?}\nsqlite: {:#?}\n{}",
                show(&actual),
                show(&expected),
                files.join("\n---\n")
            );
        }
    }
    expected.len()
}

fn setting(name: &str) -> Option<u64> {
    std::env::var(name).ok().and_then(|text| text.parse().ok())
}

fn rounds() -> usize {
    setting("QUARRY_FUZZ_ROUNDS").unwrap_or(150) as usize
}

fn compare_with_sqlite(seed: u64, nesting: usize, max_rows: usize) {
    let mut random = Random(seed ^ setting("QUARRY_FUZZ_SEED").unwrap_or(0));
    let (mut checked, mut with_rows) = (0, 0);
    for _ in 0..rounds() {
        let world = build_world(&mut random, max_rows);
        for _ in 0..20 {
            let ordered = random.chance(50);
            let mut generator = Generator {
                random: &mut random,
                sources: Vec::new(),
            };
            let (sql, _) = generator.select(nesting, ordered);
            with_rows += usize::from(check(&world, &sql, ordered) > 0);
            checked += 1;
        }
    }
    assert_eq!(checked, rounds() * 20);
    assert!(
        with_rows * 5 > checked * 2,
        "only {with_rows} of {checked} queries returned rows"
    );
}

#[test]
fn flat_queries_match_sqlite() {
    compare_with_sqlite(0x9e37_79b9_7f4a_7c15, 0, 28);
}

#[test]
fn nested_queries_match_sqlite() {
    compare_with_sqlite(0xd1b5_4a32_d192_ed03, 1, 9);
}

#[test]
fn deeply_nested_queries_match_sqlite() {
    compare_with_sqlite(0x94d0_49bb_1331_11eb, 2, 5);
}
