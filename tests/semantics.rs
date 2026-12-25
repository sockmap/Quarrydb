mod common;

use common::{Folder, fail, plan, prepare, rows, run_with};
use quarrydb::engine::{Engine, with_large_stack};
use quarrydb::error::ErrorKind;
use quarrydb::exec::Limits;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

struct Fixture {
    _folder: Folder,
    engine: Engine,
}

fn fixture() -> Fixture {
    let folder = Folder::with(&[
        (
            "staff.csv",
            "id,name,team,pay\n1,Ada,10,300\n2,Bo,10,\n3,Cy,,150\n4,Di,30,200\n",
        ),
        ("teams.csv", "id,label\n10,Drill\n20,Haul\n30,\n"),
        ("raw.csv", "k,v\n1,12\n2,abc\n3,\n"),
    ]);
    Fixture {
        engine: folder.engine(),
        _folder: folder,
    }
}

#[track_caller]
fn expect(sql: &str, expected: &[&str]) {
    assert_eq!(rows(&fixture().engine, sql), expected, "{sql}");
}

#[track_caller]
fn rejects(sql: &str, kind: ErrorKind, message: &str, column: usize) {
    let error = fail(&fixture().engine, sql);
    assert_eq!(error.kind, kind, "{sql}: {}", error.message);
    assert!(error.message.contains(message), "{sql}: {}", error.message);
    assert_eq!(
        error.position(sql).unwrap().column,
        column,
        "{sql}: {}",
        error.message
    );
}

#[test]
fn null_comparisons_are_unknown() {
    expect("SELECT name FROM staff WHERE team = NULL", &[]);
    expect("SELECT name FROM staff WHERE NOT team = 10", &["Di"]);
    expect(
        "SELECT name FROM staff WHERE team IS DISTINCT FROM 10",
        &["Cy", "Di"],
    );
    expect("SELECT name FROM staff WHERE team NOT IN (10, NULL)", &[]);
    expect(
        "SELECT NULL = NULL, NULL IS NOT DISTINCT FROM NULL, NOT NULL",
        &["NULL|true|NULL"],
    );
}

#[test]
fn aggregates_skip_nulls() {
    expect(
        "SELECT count(*), count(pay), sum(pay), avg(pay), min(pay), max(name) FROM staff",
        &["4|3|650|216.66666666666666|150|Di"],
    );
    expect(
        "SELECT count(*), sum(pay), min(pay) FROM staff WHERE id > 99",
        &["0|NULL|NULL"],
    );
    expect(
        "SELECT team, count(*) FROM staff WHERE id > 99 GROUP BY team",
        &[],
    );
    expect("SELECT count(DISTINCT team) FROM staff", &["2"]);
}

#[test]
fn nulls_form_one_group_but_never_join() {
    expect(
        "SELECT team, count(*) FROM staff GROUP BY team ORDER BY team",
        &["NULL|1", "10|2", "30|1"],
    );
    expect(
        "SELECT s.name, t.label FROM staff s LEFT JOIN teams t ON s.team = t.id ORDER BY s.id",
        &["Ada|Drill", "Bo|Drill", "Cy|NULL", "Di|NULL"],
    );
    expect(
        "SELECT s.name, t.id FROM staff s FULL JOIN teams t ON s.team = t.id ORDER BY s.id NULLS LAST",
        &["Ada|10", "Bo|10", "Cy|NULL", "Di|30", "NULL|20"],
    );
}

#[test]
fn null_order_can_be_chosen() {
    expect(
        "SELECT name FROM staff ORDER BY pay",
        &["Bo", "Cy", "Di", "Ada"],
    );
    expect(
        "SELECT name FROM staff ORDER BY pay NULLS LAST",
        &["Cy", "Di", "Ada", "Bo"],
    );
    expect(
        "SELECT name FROM staff ORDER BY pay DESC",
        &["Ada", "Di", "Cy", "Bo"],
    );
    expect(
        "SELECT name FROM staff ORDER BY pay DESC NULLS FIRST LIMIT 2",
        &["Bo", "Ada"],
    );
}

#[test]
fn order_by_accepts_aliases_positions_and_hidden_expressions() {
    expect(
        "SELECT name AS n FROM staff ORDER BY n DESC LIMIT 1",
        &["Di"],
    );
    expect(
        "SELECT id, name FROM staff ORDER BY 2 DESC LIMIT 1",
        &["4|Di"],
    );
    expect(
        "SELECT name FROM staff ORDER BY -id LIMIT 1 OFFSET 1",
        &["Cy"],
    );
    expect(
        "SELECT team FROM staff GROUP BY team ORDER BY sum(pay) DESC LIMIT 1",
        &["10"],
    );
    expect(
        "SELECT pay * 2 AS double_pay FROM staff ORDER BY double_pay + 1 DESC LIMIT 1",
        &["600"],
    );
}

#[test]
fn grouping_by_expression_alias_and_position() {
    let expected = &["false|2", "true|1", "NULL|1"];
    expect(
        "SELECT team > 10 AS big, count(*) FROM staff GROUP BY big ORDER BY big NULLS LAST",
        expected,
    );
    expect(
        "SELECT team > 10, count(*) FROM staff GROUP BY 1 ORDER BY 1 NULLS LAST",
        expected,
    );
    expect(
        "SELECT team > 10, count(*) FROM staff GROUP BY team > 10 ORDER BY 1 NULLS LAST",
        expected,
    );
    expect(
        "SELECT team + 1 FROM staff GROUP BY team HAVING count(*) > 1",
        &["11"],
    );
    expect("SELECT count(*) AS c FROM staff HAVING c > 3", &["4"]);
}

#[test]
fn derived_tables_and_common_tables() {
    expect(
        "WITH paid AS (SELECT * FROM staff WHERE pay IS NOT NULL), \
         best AS (SELECT team, max(pay) AS top FROM paid GROUP BY team) \
         SELECT p.name FROM paid p JOIN best b ON p.team = b.team AND p.pay = b.top ORDER BY 1",
        &["Ada", "Di"],
    );
    expect(
        "SELECT n FROM (SELECT name AS n, id FROM staff ORDER BY id DESC LIMIT 2) x WHERE id < 4",
        &["Cy"],
    );
    expect(
        "WITH staff AS (SELECT name FROM staff) SELECT count(*) FROM staff",
        &["4"],
    );
}

#[test]
fn casts_are_strict_unless_asked() {
    let fixture = fixture();
    let error = fail(&fixture.engine, "SELECT CAST(v AS INTEGER) FROM raw");
    assert!(error.message.contains("'abc'"));
    expect(
        "SELECT TRY_CAST(v AS INTEGER) FROM raw",
        &["12", "NULL", "NULL"],
    );
    expect(
        "SELECT '7'::INTEGER + 1, 2.9::INTEGER, TRUE::TEXT",
        &["8|2|true"],
    );
}

#[test]
fn a_guard_protects_the_cast_after_it() {
    let guarded = "SELECT r.k FROM raw r JOIN staff s ON r.k = s.id \
                   WHERE r.v <> 'abc' AND CAST(r.v AS INTEGER) > 5";
    expect(guarded, &["1"]);
    let joined_away = "SELECT r.k FROM raw r JOIN staff s ON r.k = s.id AND s.name = 'Ada' \
                       WHERE CAST(r.v AS INTEGER) > 5";
    expect(joined_away, &["1"]);
}

#[test]
fn type_errors_point_at_the_expression() {
    rejects(
        "SELECT name + 1 FROM staff",
        ErrorKind::Type,
        "+ needs DOUBLE",
        8,
    );
    rejects(
        "SELECT * FROM staff WHERE pay",
        ErrorKind::Type,
        "BOOLEAN condition",
        27,
    );
    rejects(
        "SELECT * FROM staff WHERE id = '1'",
        ErrorKind::Type,
        "cannot compare",
        27,
    );
    rejects(
        "SELECT id IN (1, 'x') FROM staff",
        ErrorKind::Type,
        "cannot compare",
        18,
    );
    rejects(
        "SELECT CASE WHEN id = 1 THEN 1 ELSE 'x' END FROM staff",
        ErrorKind::Type,
        "this is TEXT",
        37,
    );
    rejects(
        "SELECT upper(id) FROM staff",
        ErrorKind::Type,
        "upper() needs TEXT",
        14,
    );
    rejects(
        "SELECT substr(name) FROM staff",
        ErrorKind::Type,
        "1 arguments",
        8,
    );
}

#[test]
fn name_errors_point_and_suggest() {
    rejects("SELECT nmae FROM staff", ErrorKind::Name, "no column", 8);
    rejects(
        "SELECT s.pay, x.id FROM staff s",
        ErrorKind::Name,
        "not a table",
        15,
    );
    rejects(
        "SELECT id FROM staff, teams",
        ErrorKind::Name,
        "ambiguous",
        8,
    );
    rejects("SELECT 1 FROM staf", ErrorKind::Name, "no table", 15);
    rejects(
        "SELECT median(id) FROM staff",
        ErrorKind::Name,
        "no function",
        8,
    );
    rejects(
        "SELECT 1 FROM staff, staff",
        ErrorKind::Name,
        "used twice",
        22,
    );
    let error = fail(&fixture().engine, "SELECT nmae FROM staff");
    assert_eq!(error.hint.as_deref(), Some("did you mean \"name\"?"));
}

#[test]
fn grouping_errors_point_at_the_column() {
    rejects(
        "SELECT team, name FROM staff GROUP BY team",
        ErrorKind::Name,
        "GROUP BY",
        14,
    );
    rejects(
        "SELECT name, count(*) FROM staff",
        ErrorKind::Name,
        "GROUP BY",
        8,
    );
    rejects(
        "SELECT 1 FROM staff WHERE count(*) > 1",
        ErrorKind::Name,
        "aggregate",
        27,
    );
    rejects(
        "SELECT sum(count(*)) FROM staff",
        ErrorKind::Name,
        "nested",
        12,
    );
    rejects(
        "SELECT DISTINCT team FROM staff ORDER BY pay",
        ErrorKind::Name,
        "DISTINCT",
        42,
    );
    rejects(
        "SELECT team FROM staff ORDER BY 2",
        ErrorKind::Name,
        "position",
        33,
    );
    rejects(
        "SELECT pay AS p FROM staff WHERE p > 1",
        ErrorKind::Name,
        "no column",
        34,
    );
}

#[test]
fn self_referring_aliases_do_not_loop() {
    rejects(
        "SELECT zz AS zz FROM staff ORDER BY zz + 1",
        ErrorKind::Name,
        "no column",
        8,
    );
    rejects(
        "SELECT 1 AS a FROM staff GROUP BY b",
        ErrorKind::Name,
        "no column",
        35,
    );
}

#[test]
fn arithmetic_limits_are_errors() {
    let fixture = fixture();
    let engine = &fixture.engine;
    assert!(
        fail(engine, "SELECT 9223372036854775807 + id FROM staff")
            .message
            .contains("64-bit")
    );
    assert!(fail(engine, "SELECT 1e308 * 10").message.contains("DOUBLE"));
    let sum = "SELECT sum(9223372036854775807) FROM staff";
    assert!(fail(engine, sum).message.contains("sum()"));
    expect("SELECT 1 / 0, 7 / 2, 7 % 0, 7 / 2.0", &["NULL|3|NULL|3.5"]);
}

#[test]
fn filters_and_columns_reach_the_scan() {
    let text = plan(
        &fixture().engine,
        "SELECT s.name FROM staff s JOIN teams t ON s.team = t.id WHERE s.pay > 100 AND t.label = 'Drill'",
    );
    assert!(text.contains("columns: name, team (2 of 4)"), "{text}");
    assert!(text.contains("filter: s.pay > 100"), "{text}");
    assert!(text.contains("filter: t.label = 'Drill'"), "{text}");
    assert!(text.contains("Inner hash join"), "{text}");
    assert!(!text.contains("Filter"), "{text}");
}

#[test]
fn filters_pass_through_derived_tables_and_groups() {
    let text = plan(
        &fixture().engine,
        "SELECT * FROM (SELECT team AS t, count(*) AS c FROM staff GROUP BY team) x WHERE t = 10 AND c > 1",
    );
    assert!(text.contains("filter: staff.team = 10"), "{text}");
    assert!(text.contains("condition: count(*) > 1"), "{text}");
}

#[test]
fn filters_stay_above_a_limit() {
    let sql = "SELECT * FROM (SELECT id FROM staff ORDER BY id LIMIT 2) x WHERE id > 2";
    let text = plan(&fixture().engine, sql);
    assert!(!text.contains("filter:"), "{text}");
    expect(sql, &[]);
}

#[test]
fn outer_joins_keep_their_filters_in_place() {
    let fixture = fixture();
    let engine = &fixture.engine;
    let on = plan(
        engine,
        "SELECT 1 FROM staff s LEFT JOIN teams t ON s.team = t.id AND s.pay > 100",
    );
    assert!(
        on.contains("Left hash join") && on.contains("also: s.pay > 100"),
        "{on}"
    );
    let missing = plan(
        engine,
        "SELECT 1 FROM staff s LEFT JOIN teams t ON s.team = t.id WHERE t.id IS NULL",
    );
    assert!(
        missing.contains("Left hash join") && missing.contains("Filter"),
        "{missing}"
    );
    let strict = plan(
        engine,
        "SELECT 1 FROM staff s LEFT JOIN teams t ON s.team = t.id WHERE t.id > 5",
    );
    assert!(strict.contains("Inner hash join"), "{strict}");
}

#[test]
fn counting_reads_no_columns() {
    let text = plan(&fixture().engine, "SELECT count(*) FROM staff");
    assert!(text.contains("columns: none (0 of 4)"), "{text}");
}

#[test]
fn sorting_with_a_limit_keeps_only_the_top() {
    let text = plan(
        &fixture().engine,
        "SELECT id FROM staff ORDER BY id LIMIT 2 OFFSET 1",
    );
    assert!(
        text.contains("Top rows") && text.contains("keep: first 3"),
        "{text}"
    );
}

#[test]
fn analyze_reports_rows_per_step() {
    let fixture = fixture();
    let prepared = prepare(&fixture.engine, "SELECT name FROM staff WHERE team = 10").unwrap();
    let node = prepared.measured_plan(Limits::default()).unwrap();
    assert_eq!(node.measured.unwrap().rows, 2);
    assert_eq!(node.children[0].measured.unwrap().rows, 2);
}

#[test]
fn limits_stop_runaway_queries() {
    let folder = Folder::new();
    let numbers: String = (0..3000).map(|n| format!("{n},{n}\n")).collect();
    folder.write("n.csv", format!("a,b\n{numbers}"));
    let engine = folder.engine();
    let explosive = "SELECT count(*) FROM n x, n y, n z WHERE x.a + y.a + z.a = -1";
    let timed = Limits {
        timeout: Some(Duration::from_millis(100)),
        ..Limits::default()
    };
    let error = run_with(&engine, explosive, timed, true).unwrap_err();
    assert_eq!(error.kind, ErrorKind::Limit);
    let cancelled = Limits {
        cancel: Arc::new(AtomicBool::new(true)),
        ..Limits::default()
    };
    let error = run_with(&engine, explosive, cancelled, true).unwrap_err();
    assert_eq!(error.kind, ErrorKind::Cancelled);
    let small = || Limits {
        max_buffered_rows: 1000,
        ..Limits::default()
    };
    let sorted = run_with(&engine, "SELECT a FROM n ORDER BY b", small(), true).unwrap_err();
    assert_eq!(sorted.kind, ErrorKind::Limit);
    assert_eq!(
        run_with(&engine, "SELECT a FROM n LIMIT 5", small(), true)
            .unwrap()
            .len(),
        5
    );
}

#[test]
fn a_limit_stops_reading_the_file() {
    let folder = Folder::new();
    let numbers: String = (0..50_000).map(|n| format!("{n},{n}\n")).collect();
    folder.write("n.csv", format!("a,b\n{numbers}"));
    let engine = folder.engine();
    let mut running = prepare(&engine, "SELECT a FROM n WHERE b >= 0 LIMIT 5")
        .unwrap()
        .run(Limits::default())
        .unwrap();
    assert_eq!(running.next_batch().unwrap().unwrap().len(), 5);
    assert!(running.next_batch().unwrap().is_none());
    assert!(running.rows_scanned() <= 1024);
}

#[test]
fn expressions_that_explode_are_refused() {
    let mut between = "id BETWEEN 1 AND 2".to_string();
    for _ in 0..40 {
        between = format!("({between}) BETWEEN FALSE AND TRUE");
    }
    let error = fail(&fixture().engine, &format!("SELECT {between} FROM staff"));
    assert_eq!(error.kind, ErrorKind::Limit);
}

#[test]
fn filters_over_doubling_projections_stay_small() {
    let mut nested = "SELECT id AS a FROM staff WHERE id = 1".to_string();
    for level in 0..40 {
        nested = format!("SELECT a + a AS a FROM ({nested}) t{level}");
    }
    expect(
        &format!("SELECT a FROM ({nested}) x WHERE a > 0"),
        &["1099511627776"],
    );
}

#[test]
fn the_deepest_accepted_queries_run() {
    with_large_stack(|| {
        let sum = format!("SELECT id{} FROM staff LIMIT 1", " + 1".repeat(199));
        expect(&sum, &["200"]);
        let parens = format!("SELECT {}1{}", "(".repeat(60), ")".repeat(60));
        expect(&parens, &["1"]);
        let mut nested = format!("SELECT id{} AS id FROM staff LIMIT 1", " + 1".repeat(198));
        for level in 0..60 {
            nested = format!("SELECT id FROM ({nested}) t{level}");
        }
        expect(&nested, &["199"]);
        let mut chain = "WITH c0 AS (SELECT id FROM staff)".to_string();
        for level in 1..60 {
            chain.push_str(&format!(", c{level} AS (SELECT id FROM c{})", level - 1));
        }
        expect(&format!("{chain} SELECT count(*) FROM c59"), &["4"]);
    })
    .unwrap();
}
