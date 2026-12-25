mod api;
mod assets;
mod guard;

use crate::engine::Engine;
use crate::error::{Error, Result};
use api::{Api, Reply};
use std::io::Read;
use std::net::Ipv4Addr;
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Duration;
use tiny_http::{Header, Method, Request, Response, Server};

const WORKERS: usize = 8;
const MAX_BODY_BYTES: u64 = 1024 * 1024;
const CONTENT_POLICY: &str = "default-src 'none'; script-src 'self'; style-src 'self' 'unsafe-inline'; \
    font-src 'self'; img-src 'self' data:; connect-src 'self'; base-uri 'none'; form-action 'none'; \
    frame-ancestors 'none'";

#[derive(Debug, Clone)]
pub struct ServerOptions {
    pub port: u16,
    pub timeout: Duration,
    pub max_buffered_rows: u64,
}

pub struct RunningServer {
    server: Arc<Server>,
    port: u16,
    workers: Vec<JoinHandle<()>>,
}

impl RunningServer {
    pub fn port(&self) -> u16 {
        self.port
    }

    pub fn wait(self) {
        for worker in self.workers {
            worker.join().ok();
        }
    }

    pub fn stop(self) {
        for _ in &self.workers {
            self.server.unblock();
        }
        self.wait();
    }
}

pub fn workbench_included() -> bool {
    assets::find("/").is_some()
}

pub fn start(engine: Engine, options: &ServerOptions) -> Result<RunningServer> {
    let unavailable = |reason: String| {
        Error::execution(format!(
            "cannot listen on 127.0.0.1:{}: {reason}",
            options.port
        ))
    };
    let server = Server::http((Ipv4Addr::LOCALHOST, options.port))
        .map_err(|error| unavailable(error.to_string()))?;
    let port = server
        .server_addr()
        .to_ip()
        .ok_or_else(|| unavailable("no IP address".to_string()))?
        .port();
    let server = Arc::new(server);
    let api = Arc::new(Api::new(engine, options));
    let workers = (0..WORKERS)
        .map(|_| {
            let (server, api) = (server.clone(), api.clone());
            std::thread::spawn(move || {
                while let Ok(request) = server.recv() {
                    serve(&api, request, port);
                }
            })
        })
        .collect();
    Ok(RunningServer {
        server,
        port,
        workers,
    })
}

fn serve(api: &Api, mut request: Request, port: u16) {
    let reply = route(api, &mut request, port);
    let mut response = Response::from_data(reply.body).with_status_code(reply.status);
    let cache = if reply.immutable {
        "public, max-age=31536000, immutable"
    } else {
        "no-store"
    };
    for (name, value) in [
        ("Content-Type", reply.content_type),
        ("Cache-Control", cache),
        ("Content-Security-Policy", CONTENT_POLICY),
        ("X-Content-Type-Options", "nosniff"),
        ("X-Frame-Options", "DENY"),
        ("Referrer-Policy", "no-referrer"),
        ("Cross-Origin-Resource-Policy", "same-origin"),
        ("Cross-Origin-Opener-Policy", "same-origin"),
    ] {
        if let Ok(header) = Header::from_bytes(name, value) {
            response.add_header(header);
        }
    }
    request.respond(response).ok();
}

fn route(api: &Api, request: &mut Request, port: u16) -> Reply {
    let path = request
        .url()
        .split(['?', '#'])
        .next()
        .unwrap_or("/")
        .to_string();
    if let Err(refusal) = guard::check_host(request.headers(), port) {
        return refusal;
    }
    let Some(endpoint) = path.strip_prefix("/api/") else {
        return match request.method() {
            Method::Get | Method::Head => assets::reply(&path),
            _ => Reply::problem(405, "this address only accepts GET"),
        };
    };
    if let Err(refusal) = guard::check_api(request.headers(), request.method(), port) {
        return refusal;
    }
    match (request.method(), endpoint) {
        (Method::Get, "catalog") => api.catalog(),
        (Method::Post, "query" | "plan" | "cancel") => match read_body(request) {
            Ok(body) => match endpoint {
                "query" => api.query(&body),
                "plan" => api.plan(&body),
                _ => api.cancel(&body),
            },
            Err(refusal) => refusal,
        },
        (_, "catalog" | "query" | "plan" | "cancel") => {
            Reply::problem(405, "wrong method for this address")
        }
        _ => Reply::problem(404, "there is no such address"),
    }
}

fn read_body(request: &mut Request) -> std::result::Result<Vec<u8>, Reply> {
    let mut body = Vec::new();
    match request
        .as_reader()
        .take(MAX_BODY_BYTES + 1)
        .read_to_end(&mut body)
    {
        Ok(_) if body.len() as u64 > MAX_BODY_BYTES => {
            Err(Reply::problem(413, "the request is larger than 1 MiB"))
        }
        Ok(_) => Ok(body),
        Err(_) => Err(Reply::problem(400, "the request body could not be read")),
    }
}
