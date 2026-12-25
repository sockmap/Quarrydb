use super::api::Reply;

include!(concat!(env!("OUT_DIR"), "/assets.rs"));

pub fn find(path: &str) -> Option<&'static [u8]> {
    let wanted = if path == "/" { "/index.html" } else { path };
    ASSETS
        .iter()
        .find(|(name, _)| *name == wanted)
        .map(|(_, content)| *content)
}

pub fn reply(path: &str) -> Reply {
    match find(path) {
        Some(content) => Reply {
            status: 200,
            content_type: content_type(path),
            body: content.to_vec(),
            immutable: path.starts_with("/assets/"),
        },
        None if path == "/" => Reply::problem(
            503,
            "the workbench is not part of this build; run npm run build in ui, then cargo build",
        ),
        None => Reply::problem(404, "there is no such address"),
    }
}

fn content_type(path: &str) -> &'static str {
    match path.rsplit('.').next().unwrap_or("") {
        "js" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "svg" => "image/svg+xml",
        "woff2" => "font/woff2",
        "woff" => "font/woff",
        _ => "text/html; charset=utf-8",
    }
}
