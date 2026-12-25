mod common;

use common::Folder;
use quarrydb::server::{RunningServer, ServerOptions, start};
use serde_json::{Value, json};
use std::io::{Read, Write};
use std::net::TcpStream;
use std::time::{Duration, Instant};

struct Service {
    _outside: Folder,
    _folder: Folder,
    server: Option<RunningServer>,
    port: u16,
}

impl Drop for Service {
    fn drop(&mut self) {
        if let Some(server) = self.server.take() {
            server.stop();
        }
    }
}

struct Answer {
    status: u16,
    head: String,
    body: String,
}

impl Answer {
    fn json(&self) -> Value {
        serde_json::from_str(&self.body).unwrap_or_else(|error| panic!("{error}: {}", self.body))
    }
}

fn service() -> Service {
    let outside = Folder::with(&[("secret.csv", "a\ntop-secret\n")]);
    let folder = Folder::with(&[
        ("t.csv", "a,b\n1,x\n9007199254740993,\n"),
        ("bad.csv", "a,b\n1\n"),
        ("private.txt", "top-secret"),
    ]);
    let numbers: String = (0..2500).map(|n| format!("{n},{n}\n")).collect();
    folder.write("n.csv", format!("a,b\n{numbers}"));
    let options = ServerOptions {
        port: 0,
        timeout: Duration::from_secs(20),
        max_buffered_rows: 1_000_000,
    };
    let server = start(folder.engine(), &options).unwrap();
    Service {
        port: server.port(),
        server: Some(server),
        _folder: folder,
        _outside: outside,
    }
}

impl Service {
    fn raw(&self, request: &str) -> Answer {
        let mut stream = TcpStream::connect(("127.0.0.1", self.port)).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(30)))
            .unwrap();
        stream.write_all(request.as_bytes()).unwrap();
        let mut bytes = Vec::new();
        stream.read_to_end(&mut bytes).unwrap();
        let text = String::from_utf8_lossy(&bytes).into_owned();
        let (head, body) = text.split_once("\r\n\r\n").unwrap();
        Answer {
            status: head.split(' ').nth(1).unwrap().parse().unwrap(),
            head: head.to_string(),
            body: body.to_string(),
        }
    }

    fn send(&self, method: &str, path: &str, headers: &[(&str, &str)], body: &str) -> Answer {
        let mut request = format!("{method} {path} HTTP/1.1\r\nConnection: close\r\n");
        if !headers.iter().any(|(name, _)| *name == "Host") {
            request.push_str(&format!("Host: 127.0.0.1:{}\r\n", self.port));
        }
        for (name, value) in headers {
            request.push_str(&format!("{name}: {value}\r\n"));
        }
        if method == "POST" {
            request.push_str(&format!("Content-Length: {}\r\n", body.len()));
        }
        self.raw(&format!("{request}\r\n{body}"))
    }

    fn post(&self, path: &str, body: &Value) -> Answer {
        self.send(
            "POST",
            path,
            &[("Content-Type", "application/json")],
            &body.to_string(),
        )
    }

    fn query(&self, sql: &str) -> Answer {
        self.post("/api/query", &json!({ "sql": sql }))
    }
}

#[test]
fn queries_return_typed_rows() {
    let answer = service().query("SELECT a, b, 2.0 AS c FROM t");
    assert_eq!(answer.status, 200);
    let content = answer.json();
    assert_eq!(
        content["columns"][0],
        json!({ "name": "a", "type": "INTEGER" })
    );
    assert_eq!(
        content["rows"],
        json!([[1, "x", "2.0"], ["9007199254740993", null, "2.0"]])
    );
    assert_eq!(content["truncated"], false);
    assert_eq!(content["rows_scanned"], 2);
}

#[test]
fn rows_are_capped() {
    let service = service();
    let content = service
        .post(
            "/api/query",
            &json!({ "sql": "SELECT a FROM n", "max_rows": 10 }),
        )
        .json();
    assert_eq!(content["rows"].as_array().unwrap().len(), 10);
    assert_eq!(content["truncated"], true);
    let exact = service
        .post(
            "/api/query",
            &json!({ "sql": "SELECT a FROM n", "max_rows": 2500 }),
        )
        .json();
    assert_eq!(exact["truncated"], false);
}

#[test]
fn errors_carry_editor_positions() {
    let answer = service().query("SELECT '😀',\n  nope FROM t");
    assert_eq!(answer.status, 400);
    let place = &answer.json()["error"]["place"];
    assert_eq!(
        *place,
        json!({ "line": 2, "column": 3, "from": 15, "to": 19 })
    );
}

#[test]
fn the_catalog_lists_tables_and_problems() {
    let content = service().send("GET", "/api/catalog", &[], "").json();
    let tables = content["tables"].as_array().unwrap();
    let names: Vec<&str> = tables
        .iter()
        .map(|table| table["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["bad", "n", "t"]);
    assert!(tables[0]["error"].as_str().unwrap().contains("line 2"));
    assert_eq!(
        tables[2]["columns"][1],
        json!({ "name": "b", "type": "TEXT", "nulls": 1 })
    );
}

#[test]
fn plans_show_both_stages() {
    let service = service();
    let body = json!({ "sql": "SELECT a FROM t WHERE b = 'x'", "analyze": true });
    let content = service.post("/api/plan", &body).json();
    assert_eq!(content["logical"]["children"][0]["operator"], "Filter");
    assert_eq!(content["optimized"]["children"][0]["operator"], "CSV scan");
    assert_eq!(content["optimized"]["children"][0]["measured"]["rows"], 1);
    let explained = service.query("EXPLAIN SELECT a FROM t").json();
    assert_eq!(explained["kind"], "plan");
    assert!(explained["optimized"]["measured"].is_null());
}

#[test]
fn other_sites_are_refused() {
    let service = service();
    let body = json!({ "sql": "SELECT * FROM t" }).to_string();
    let json_type = ("Content-Type", "application/json");
    let other_port = format!("http://127.0.0.1:{}", service.port.wrapping_add(1));
    let secure = format!("https://127.0.0.1:{}", service.port);
    let suffixed = format!("http://127.0.0.1:{}.evil.test", service.port);
    for origin in [
        "http://evil.test",
        "null",
        "",
        &other_port,
        &secure,
        &suffixed,
    ] {
        let answer = service.send(
            "POST",
            "/api/query",
            &[json_type, ("Origin", origin)],
            &body,
        );
        assert_eq!(answer.status, 403, "{origin}");
        assert!(!answer.head.to_lowercase().contains("access-control"));
        let listing = service.send("GET", "/api/catalog", &[("Origin", origin)], "");
        assert_eq!(listing.status, 403, "{origin}");
    }
    for site in ["cross-site", "same-site"] {
        let answer = service.send("GET", "/api/catalog", &[("Sec-Fetch-Site", site)], "");
        assert_eq!(answer.status, 403);
    }
    let own = format!("http://localhost:{}", service.port);
    let headers = [
        json_type,
        ("Origin", own.as_str()),
        ("Sec-Fetch-Site", "same-origin"),
    ];
    assert_eq!(
        service.send("POST", "/api/query", &headers, &body).status,
        200
    );
}

#[test]
fn preflights_and_simple_forms_are_refused() {
    let service = service();
    let preflight = [
        ("Origin", "http://evil.test"),
        ("Access-Control-Request-Method", "POST"),
        ("Access-Control-Request-Headers", "content-type"),
    ];
    assert_eq!(
        service.send("OPTIONS", "/api/query", &preflight, "").status,
        403
    );
    let body = json!({ "sql": "SELECT 1" }).to_string();
    for kind in [
        "text/plain",
        "application/x-www-form-urlencoded",
        "text/plain; application/json",
    ] {
        assert_eq!(
            service
                .send("POST", "/api/query", &[("Content-Type", kind)], &body)
                .status,
            415
        );
    }
    assert_eq!(service.send("POST", "/api/query", &[], &body).status, 415);
}

#[test]
fn rebound_host_names_are_refused() {
    let service = service();
    let rebound = format!("evil.test:{}", service.port);
    for host in [
        rebound.as_str(),
        "127.0.0.1",
        "localhost",
        "127.0.0.1:1",
        "",
    ] {
        for path in ["/", "/api/catalog"] {
            assert_eq!(
                service.send("GET", path, &[("Host", host)], "").status,
                421,
                "{host}"
            );
        }
    }
    let missing = service.raw("GET /api/catalog HTTP/1.1\r\nConnection: close\r\n\r\n");
    assert_eq!(missing.status, 421);
    let own = format!("127.0.0.1:{}", service.port);
    let twice = [("Host", "evil.test"), ("Host", own.as_str())];
    assert_eq!(service.send("GET", "/api/catalog", &twice, "").status, 421);
}

#[test]
fn paths_never_reach_the_disk() {
    let service = service();
    let secret = service
        ._outside
        .path()
        .join("secret.csv")
        .display()
        .to_string();
    for path in [
        "/../private.txt",
        "/private.txt",
        "/%2e%2e/private.txt",
        "/..%5cprivate.txt",
        "/assets/../../t.csv",
        "/t.csv",
        "/api/../private.txt",
        "//t.csv",
    ] {
        let answer = service.send("GET", path, &[], "");
        assert_eq!(answer.status, 404, "{path}");
        assert!(!answer.body.contains("top-secret"));
    }
    for table in [
        secret.as_str(),
        "private.txt",
        "../secret.csv",
        "..\\secret.csv",
    ] {
        let answer = service.query(&format!("SELECT * FROM '{table}'"));
        assert_eq!(answer.status, 400);
        assert!(
            answer.json()["error"]["message"]
                .as_str()
                .unwrap()
                .contains("no table")
        );
        assert!(!answer.body.contains("top-secret"));
    }
}

#[test]
fn malformed_requests_are_refused() {
    let service = service();
    for body in [
        json!({}),
        json!([]),
        json!({ "sql": 1 }),
        json!({ "sql": "SELECT 1", "path": "x" }),
    ] {
        assert_eq!(service.post("/api/query", &body).status, 400);
    }
    let huge = json!({ "sql": "x".repeat(1024 * 1024 + 1) });
    assert_eq!(service.post("/api/query", &huge).status, 413);
    assert_eq!(service.send("GET", "/api/query", &[], "").status, 405);
    assert_eq!(service.send("GET", "/api/nothing", &[], "").status, 404);
}

#[test]
fn responses_carry_protective_headers() {
    let head = service().send("GET", "/api/catalog", &[], "").head;
    for expected in [
        "Content-Security-Policy: default-src 'none'",
        "X-Content-Type-Options: nosniff",
        "X-Frame-Options: DENY",
        "Cross-Origin-Resource-Policy: same-origin",
        "Cache-Control: no-store",
    ] {
        assert!(head.contains(expected), "{expected}\n{head}");
    }
}

#[test]
fn long_queries_can_be_cancelled_while_the_server_is_full() {
    let service = service();
    let sql = "SELECT count(*) FROM n x, n y, n z WHERE x.a + y.a + z.a = -1";
    std::thread::scope(|scope| {
        let started = Instant::now();
        let running: Vec<_> = (0..4)
            .map(|_| {
                scope.spawn(|| service.post("/api/query", &json!({ "sql": sql, "id": "slow" })))
            })
            .collect();
        let mut refused = false;
        while !refused && started.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(50));
            refused = service.query("SELECT 1").status == 503;
        }
        assert!(refused);
        assert_eq!(
            service
                .post("/api/cancel", &json!({ "id": "other" }))
                .json()["cancelled"],
            0
        );
        assert_eq!(
            service.post("/api/cancel", &json!({ "id": "slow" })).json()["cancelled"],
            4
        );
        for query in running {
            let answer = query.join().unwrap();
            assert_eq!(answer.json()["error"]["kind"], "cancelled");
        }
        assert!(started.elapsed() < Duration::from_secs(15));
    });
    assert_eq!(service.query("SELECT 1").status, 200);
}
