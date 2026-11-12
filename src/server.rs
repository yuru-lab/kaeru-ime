//! Loopback-only development UI. Never exposed on 0.0.0.0 and never logs bodies.
use crate::interaction::Session;
use crate::Request;
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const MAX_BODY: usize = 16 * 1024;
struct HttpRequest {
    method: String,
    path: String,
    headers: HashMap<String, String>,
    body: Vec<u8>,
}
fn read_request(stream: &mut TcpStream) -> Result<HttpRequest, String> {
    stream
        .set_read_timeout(Some(Duration::from_secs(2)))
        .map_err(|e| e.to_string())?;
    stream
        .set_write_timeout(Some(Duration::from_secs(2)))
        .map_err(|e| e.to_string())?;
    let mut bytes = Vec::new();
    let header_end;
    loop {
        let mut b = [0u8; 1024];
        let n = stream.read(&mut b).map_err(|e| e.to_string())?;
        if n == 0 {
            return Err("incomplete request".into());
        }
        bytes.extend_from_slice(&b[..n]);
        if let Some(end) = bytes.windows(4).position(|w| w == b"\r\n\r\n") {
            header_end = end + 4;
            break;
        }
        if bytes.len() > 8192 {
            return Err("headers too large".into());
        }
    }
    if header_end > 8192 {
        return Err("headers too large".into());
    }
    let head = std::str::from_utf8(&bytes[..header_end]).map_err(|_| "invalid header encoding")?;
    let mut lines = head.split("\r\n");
    let mut first = lines.next().ok_or("missing request")?.split_whitespace();
    let method = first.next().ok_or("missing method")?.to_string();
    let path = first.next().ok_or("missing path")?.to_string();
    if first.next() != Some("HTTP/1.1") {
        return Err("HTTP/1.1 required".into());
    }
    let mut headers = HashMap::new();
    for line in lines.filter(|l| !l.is_empty()) {
        let (k, v) = line.split_once(':').ok_or("invalid header")?;
        let key = k.to_ascii_lowercase();
        if headers.insert(key, v.trim().to_string()).is_some() {
            return Err("duplicate header".into());
        }
    }
    if headers.contains_key("transfer-encoding") {
        return Err("chunked requests not supported".into());
    }
    let length = headers
        .get("content-length")
        .map(|v| v.parse::<usize>())
        .transpose()
        .map_err(|_| "invalid content length")?
        .unwrap_or(0);
    if length > MAX_BODY {
        return Err("body too large".into());
    }
    while bytes.len() < header_end + length {
        let mut b = [0u8; 1024];
        let n = stream.read(&mut b).map_err(|e| e.to_string())?;
        if n == 0 {
            return Err("incomplete body".into());
        }
        bytes.extend_from_slice(&b[..n]);
    }
    Ok(HttpRequest {
        method,
        path,
        headers,
        body: bytes[header_end..header_end + length].to_vec(),
    })
}
fn respond(stream: &mut TcpStream, code: u16, mime: &str, body: &[u8]) {
    let status = match code {
        200 => "OK",
        400 => "Bad Request",
        403 => "Forbidden",
        404 => "Not Found",
        409 => "Conflict",
        503 => "Service Unavailable",
        _ => "Error",
    };
    let head=format!("HTTP/1.1 {code} {status}\r\nContent-Type: {mime}\r\nContent-Length: {}\r\nConnection: close\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\nReferrer-Policy: no-referrer\r\nContent-Security-Policy: default-src 'self'; script-src 'self'; style-src 'self'; connect-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'none'\r\n\r\n",body.len());
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(body);
}
fn send_json(stream: &mut TcpStream, code: u16, value: Value) {
    respond(
        stream,
        code,
        "application/json; charset=utf-8",
        value.to_string().as_bytes(),
    );
}
fn token() -> Result<String, String> {
    let mut bytes = [0u8; 32];
    std::fs::File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut bytes))
        .map_err(|_| "secure random source unavailable")?;
    Ok(bytes.iter().map(|v| format!("{v:02x}")).collect())
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Commit {
    revision: u64,
    text: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct HistorySetting {
    enabled: bool,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Poll {
    revision: u64,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SegmentSelect {
    revision: u64,
    segment: usize,
    #[serde(default)]
    candidate_index: Option<usize>,
    #[serde(default)]
    select_current: Option<usize>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SegmentResize {
    revision: u64,
    segment: usize,
    delta: isize,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Empty {}

fn handle(mut stream: TcpStream, engine: Arc<Mutex<Session>>, token: &str, port: u16) {
    let req = match read_request(&mut stream) {
        Ok(r) => r,
        Err(_) => {
            send_json(&mut stream, 400, json!({"error":"invalid request"}));
            return;
        }
    };
    let allowed_host = format!("127.0.0.1:{port}");
    let localhost = format!("localhost:{port}");
    if !matches!(req.headers.get("host"),Some(h) if h==&allowed_host || h==&localhost) {
        send_json(&mut stream, 403, json!({"error":"loopback host required"}));
        return;
    }
    if let Some(origin) = req.headers.get("origin") {
        if origin != &format!("http://{allowed_host}") && origin != &format!("http://{localhost}") {
            send_json(
                &mut stream,
                403,
                json!({"error":"cross-origin request blocked"}),
            );
            return;
        }
    }
    if req.method == "GET" {
        match req.path.as_str() {
            "/" => respond(
                &mut stream,
                200,
                "text/html; charset=utf-8",
                include_bytes!("../web/index.html"),
            ),
            "/app.js" => respond(
                &mut stream,
                200,
                "text/javascript; charset=utf-8",
                include_bytes!("../web/app.js"),
            ),
            "/style.css" => respond(
                &mut stream,
                200,
                "text/css; charset=utf-8",
                include_bytes!("../web/style.css"),
            ),
            "/api/status" => match engine.lock() {
                Ok(e) => send_json(&mut stream, 200, {
                    let mut status = e.status();
                    status["csrf"] = json!(token);
                    status
                }),
                Err(_) => send_json(&mut stream, 503, json!({"error":"engine unavailable"})),
            },
            _ => send_json(&mut stream, 404, json!({"error":"not found"})),
        }
        return;
    }
    if req.method != "POST"
        || req.headers.get("x-csrf-token").map(String::as_str) != Some(token)
        || req.headers.get("content-type").map(String::as_str) != Some("application/json")
    {
        send_json(
            &mut stream,
            403,
            json!({"error":"JSON and session token required"}),
        );
        return;
    }
    let Ok(mut e) = engine.lock() else {
        send_json(&mut stream, 503, json!({"error":"engine unavailable"}));
        return;
    };
    let result: Result<Value, String> = match req.path.as_str() {
        "/api/convert" => serde_json::from_slice::<Request>(&req.body)
            .map_err(|_| "invalid conversion request".into())
            .and_then(|r| e.submit(r)),
        "/api/poll" => serde_json::from_slice::<Poll>(&req.body)
            .map_err(|_| "invalid poll".into())
            .and_then(|p| e.poll(p.revision)),
        "/api/commit" => serde_json::from_slice::<Commit>(&req.body)
            .map_err(|_| "invalid commit".into())
            .and_then(|c| e.commit(c.revision, &c.text)),
        "/api/segment" => serde_json::from_slice::<SegmentSelect>(&req.body)
            .map_err(|_| "invalid segment selection".into())
            .and_then(|s| {
                e.select_segment(s.revision, s.segment, s.candidate_index, s.select_current)
            }),
        "/api/resize" => serde_json::from_slice::<SegmentResize>(&req.body)
            .map_err(|_| "invalid segment resize".into())
            .and_then(|r| e.resize_segment(r.revision, r.segment, r.delta)),
        "/api/history" => serde_json::from_slice::<HistorySetting>(&req.body)
            .map_err(|_| "invalid history setting".into())
            .map(|s| {
                e.engine.set_history(s.enabled);
                json!({"enabled":e.engine.history_enabled(),"entries":e.engine.history_len()})
            }),
        "/api/cancel" => serde_json::from_slice::<Empty>(&req.body)
            .map_err(|_| "invalid cancel request".into())
            .map(|_| {
                e.cancel();
                json!({"cancelled":true})
            }),
        "/api/history/clear" => {
            e.engine.clear_history();
            Ok(json!({"entries":0}))
        }
        _ => Err("unknown endpoint".into()),
    };
    match result {
        Ok(v) => send_json(&mut stream, 200, v),
        Err(error) => send_json(&mut stream, 400, json!({"error":error})),
    }
}

pub fn serve(engine: Session, port: u16) -> Result<(), String> {
    let listener = TcpListener::bind(("127.0.0.1", port)).map_err(|e| e.to_string())?;
    let token = Arc::new(token()?);
    let engine = Arc::new(Mutex::new(engine));
    let active = Arc::new(AtomicUsize::new(0));
    eprintln!("Local prototype: http://127.0.0.1:{port} (single session, no OS IME registration)");
    for connection in listener.incoming() {
        let mut stream = connection.map_err(|e| e.to_string())?;
        if active.load(Ordering::Acquire) >= 8 {
            send_json(&mut stream, 503, json!({"error":"busy"}));
            continue;
        }
        active.fetch_add(1, Ordering::AcqRel);
        let count = active.clone();
        let e = engine.clone();
        let t = token.clone();
        std::thread::spawn(move || {
            handle(stream, e, &t, port);
            count.fetch_sub(1, Ordering::AcqRel);
        });
    }
    Ok(())
}
