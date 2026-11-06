use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::{Child, Command, Stdio};
use std::time::Duration;
struct Server(Child);
impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
fn exchange(port: u16, request: String) -> String {
    let mut socket = TcpStream::connect(("127.0.0.1", port)).unwrap();
    socket
        .set_read_timeout(Some(Duration::from_secs(3)))
        .unwrap();
    socket.write_all(request.as_bytes()).unwrap();
    let mut bytes = Vec::new();
    // HTTP response completeness is Content-Length, not a subsequent TCP EOF.
    // Still fail on every reset/truncation before the complete declared body.
    loop {
        if let Some(end) = bytes.windows(4).position(|w| w == b"\r\n\r\n") {
            let header = std::str::from_utf8(&bytes[..end]).unwrap();
            let length = header
                .lines()
                .find_map(|line| line.strip_prefix("Content-Length: "))
                .unwrap()
                .parse::<usize>()
                .unwrap();
            if bytes.len() >= end + 4 + length {
                break;
            }
        }
        let mut chunk = [0u8; 1024];
        let count = socket.read(&mut chunk).unwrap_or_else(|error| {
            panic!(
                "HTTP response failed before complete Content-Length for {} after {} bytes: {error}",
                request.lines().next().unwrap_or("unknown request"),
                bytes.len()
            )
        });
        assert!(
            count > 0,
            "HTTP response truncated before Content-Length for {} after {} bytes",
            request.lines().next().unwrap_or("unknown request"),
            bytes.len()
        );
        bytes.extend_from_slice(&chunk[..count]);
        assert!(
            bytes.len() < 1024 * 1024,
            "unexpected oversized test response"
        );
    }
    String::from_utf8(bytes).unwrap()
}
fn get(port: u16, path: &str) -> String {
    exchange(
        port,
        format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n"),
    )
}
fn post(port: u16, path: &str, token: &str, body: Value) -> String {
    let body = body.to_string();
    exchange(port,format!("POST {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Type: application/json\r\nX-CSRF-Token: {token}\r\nContent-Length: {}\r\n\r\n{body}",body.len()))
}
fn body(response: &str) -> Value {
    serde_json::from_str(response.split_once("\r\n\r\n").unwrap().1).unwrap()
}
#[test]
fn http_privacy_and_protocol() {
    let socket = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = socket.local_addr().unwrap().port();
    drop(socket);
    let mut server = Server(
        Command::new(env!("CARGO_BIN_EXE_kaeru-ime"))
            .args(["serve", "--port", &port.to_string()])
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    // A successful TCP connection is not proof that our child owns this port:
    // another concurrently spawned child can temporarily inherit the reservation
    // listener until exec closes it. Wait for our server's post-bind startup line.
    // Keep draining stderr, and never retry a failed/truncated protocol response.
    let stderr = server.0.stderr.take().unwrap();
    let (ready_tx, ready_rx) = std::sync::mpsc::channel();
    let expected = format!(
        "Local prototype: http://127.0.0.1:{port} (single session, no OS IME registration)"
    );
    std::thread::spawn(move || {
        for line in BufReader::new(stderr).lines() {
            match line {
                Ok(line) => {
                    eprintln!("{line}");
                    if line == expected {
                        let _ = ready_tx.send(());
                    }
                }
                Err(error) => {
                    eprintln!("reading server stderr failed: {error}");
                    break;
                }
            }
        }
    });
    if let Err(error) = ready_rx.recv_timeout(Duration::from_secs(10)) {
        panic!(
            "server did not confirm successful startup: {error}; child status: {:?}",
            server.0.try_wait()
        );
    }
    let home = get(port, "/");
    assert!(home.starts_with("HTTP/1.1 200"));
    assert!(home.contains("Content-Security-Policy:"));
    let status = body(&get(port, "/api/status"));
    let csrf = status["csrf"].as_str().unwrap();
    assert_eq!(status["history_enabled"], false);
    let invalid = post(port, "/api/convert", "", json!({"reading":"はし"}));
    assert!(invalid.starts_with("HTTP/1.1 403"));
    let origin=exchange(port,format!("GET /api/status HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: https://evil.example\r\n\r\n"));
    assert!(origin.starts_with("HTTP/1.1 403"));
    let host = exchange(
        port,
        "GET /api/status HTTP/1.1\r\nHost: evil.example\r\n\r\n".into(),
    );
    assert!(host.starts_with("HTTP/1.1 403"));
    assert!(get(port, "/../../Cargo.toml").starts_with("HTTP/1.1 404"));
    assert!(post(
        port,
        "/api/convert",
        csrf,
        json!({"reading":"はし","unknown":true})
    )
    .starts_with("HTTP/1.1 400"));
    assert!(post(
        port,
        "/api/convert",
        csrf,
        json!({"reading":"あ".repeat(129)})
    )
    .starts_with("HTTP/1.1 400"));
    let conversion = body(&post(port, "/api/convert", csrf, json!({"reading":"はし"})));
    assert_eq!(conversion["candidates"][0]["text"], "橋");
    let revision = conversion["revision"].as_u64().unwrap();
    let committed = body(&post(
        port,
        "/api/commit",
        csrf,
        json!({"revision":revision,"text":"箸"}),
    ));
    assert_eq!(committed["text"], "箸");
    assert_eq!(body(&get(port, "/api/status"))["history_entries"], 0);
    assert!(post(
        port,
        "/api/commit",
        csrf,
        json!({"revision":revision,"text":"橋"})
    )
    .starts_with("HTTP/1.1 400"));
    assert!(post(port, "/api/history", csrf, json!({"enabled":true})).starts_with("HTTP/1.1 200"));
    let conversion = body(&post(port, "/api/convert", csrf, json!({"reading":"はし"})));
    let revision = conversion["revision"].as_u64().unwrap();
    post(
        port,
        "/api/commit",
        csrf,
        json!({"revision":revision,"text":"箸"}),
    );
    assert_eq!(body(&get(port, "/api/status"))["history_entries"], 1);
    let private = body(&post(
        port,
        "/api/convert",
        csrf,
        json!({"reading":"はし","private":true}),
    ));
    assert_eq!(private["candidates"][0]["text"], "橋");
    assert!(post(port, "/api/poll", csrf, json!({"revision":revision})).starts_with("HTTP/1.1 400"));
    let secret = post(
        port,
        "/api/convert",
        csrf,
        json!({"reading":"TOP_SECRET_TEST","context":"PRIVATE_CONTEXT","kind":"password"}),
    );
    assert!(!secret.contains("TOP_SECRET_TEST"));
    assert!(!secret.contains("PRIVATE_CONTEXT"));
    assert_eq!(body(&secret)["candidates"], json!([]));
    assert_eq!(body(&secret)["phase"], "suppressed");
    post(port, "/api/history", csrf, json!({"enabled":false}));
    assert_eq!(body(&get(port, "/api/status"))["history_entries"], 0);
}
#[test]
fn jsonl_rejects_oversized_line() {
    let mut child = Command::new(env!("CARGO_BIN_EXE_kaeru-ime"))
        .arg("jsonl")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(&vec![b'a'; 16385])
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8(out.stderr).unwrap().contains("16 KiB"));
}
