use super::api::Reply;
use tiny_http::{Header, Method};

fn values<'a>(headers: &'a [Header], name: &'static str) -> Vec<&'a str> {
    headers
        .iter()
        .filter(|header| header.field.equiv(name))
        .map(|header| header.value.as_str())
        .collect()
}

fn own_hosts(port: u16) -> [String; 2] {
    [format!("127.0.0.1:{port}"), format!("localhost:{port}")]
}

pub fn check_host(headers: &[Header], port: u16) -> Result<(), Reply> {
    match values(headers, "Host").as_slice() {
        [host]
            if own_hosts(port)
                .iter()
                .any(|own| own.eq_ignore_ascii_case(host)) =>
        {
            Ok(())
        }
        _ => Err(Reply::problem(
            421,
            "this server only answers to 127.0.0.1 and localhost",
        )),
    }
}

pub fn check_api(headers: &[Header], method: &Method, port: u16) -> Result<(), Reply> {
    let refused = || Err(Reply::problem(403, "requests from other sites are refused"));
    let own_origin = |origin: &str| {
        own_hosts(port)
            .iter()
            .any(|host| origin == format!("http://{host}"))
    };
    if !values(headers, "Origin").into_iter().all(own_origin) {
        return refused();
    }
    let trusted_site = |site: &str| matches!(site, "same-origin" | "none");
    if !values(headers, "Sec-Fetch-Site")
        .into_iter()
        .all(trusted_site)
    {
        return refused();
    }
    let json = |kind: &str| {
        let essence = kind.split(';').next().unwrap_or("").trim();
        essence.eq_ignore_ascii_case("application/json")
    };
    if *method == Method::Post
        && !matches!(values(headers, "Content-Type").as_slice(), [kind] if json(kind))
    {
        return Err(Reply::problem(415, "send the request as application/json"));
    }
    Ok(())
}
