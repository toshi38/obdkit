//! The operator page: the responder, the event stream, and that nothing from a log
//! reaches a browser as anything but data.

use super::*;

const PORT: u16 = 7837;

fn get(path: &str) -> String {
    format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{PORT}")
}

fn status(head: &str) -> u16 {
    match answer(head.as_bytes(), PORT) {
        Response::Fixed { .. } | Response::Events => 200,
        Response::Error(status, _) => status,
    }
}

// ---- which request gets which answer

#[test]
fn the_four_fixed_paths_are_served_and_nothing_else() {
    assert_eq!(
        answer(get("/").as_bytes(), PORT),
        Response::Fixed {
            content_type: "text/html; charset=utf-8",
            body: PAGE
        }
    );
    assert_eq!(
        answer(get("/watch.css").as_bytes(), PORT),
        Response::Fixed {
            content_type: "text/css; charset=utf-8",
            body: STYLE
        }
    );
    assert_eq!(
        answer(get("/watch.js").as_bytes(), PORT),
        Response::Fixed {
            content_type: "text/javascript; charset=utf-8",
            body: SCRIPT
        }
    );
    assert_eq!(answer(get("/events").as_bytes(), PORT), Response::Events);
    for path in [
        "/index.html",
        "/watch.js/",
        "/WATCH.JS",
        "//",
        "/?",
        "/?file=/etc/passwd",
        "/events?after=3",
        "/events/",
        "/../watch.js",
        "/../../etc/passwd",
        "/%2e%2e/%2e%2e/etc/passwd",
        "/local/sessions/2026-01-01.jsonl",
        "/2026-01-01.jsonl",
        "/favicon.ico",
        "/watch.js#x",
    ] {
        assert_eq!(status(&get(path)), 404, "{path}");
    }
}

#[test]
fn only_get_is_answered() {
    for method in [
        "POST", "PUT", "DELETE", "HEAD", "OPTIONS", "PATCH", "CONNECT", "TRACE",
    ] {
        for path in ["/", "/events", "/nothing"] {
            let head = format!("{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{PORT}");
            assert_eq!(status(&head), 405, "{method} {path}");
        }
    }
}

#[test]
fn a_request_is_answered_only_under_the_loopback_names_of_this_server() {
    let with_host = |host: &str| format!("GET / HTTP/1.1\r\nHost: {host}");
    for host in [
        "127.0.0.1:7837",
        "localhost:7837",
        "LOCALHOST:7837",
        "LocalHost:7837",
    ] {
        assert_eq!(status(&with_host(host)), 200, "{host}");
    }
    for host in [
        "attacker.example:7837",
        "attacker.example",
        "127.0.0.1",
        "localhost",
        "127.0.0.1:7838",
        "127.0.0.1:80",
        "127.0.0.1:07837",
        "localhost.attacker.example:7837",
        "127.0.0.1.attacker.example:7837",
        "attacker.example:7837@127.0.0.1:7837",
        "127.0.0.2:7837",
        "0.0.0.0:7837",
        "[::1]:7837",
        "127.1:7837",
        "2130706433:7837",
        "localhost.:7837",
        "",
    ] {
        assert_eq!(status(&with_host(host)), 403, "{host}");
    }
    // The bare names are this server only on the port a browser leaves out.
    assert_eq!(
        answer(b"GET / HTTP/1.1\r\nHost: localhost", 80),
        answer(get("/").as_bytes(), PORT)
    );
    assert_eq!(status("GET / HTTP/1.1\r\nHost: 127.0.0.1:80"), 403);
    // Without the field, and with it twice, the request is not well formed.
    assert_eq!(status("GET / HTTP/1.1"), 400);
    assert_eq!(status("GET / HTTP/1.1\r\nAccept: */*"), 400);
    assert_eq!(
        status("GET / HTTP/1.1\r\nHost: 127.0.0.1:7837\r\nhost: attacker.example"),
        400
    );
    // The refusal comes before the method and the path are looked at.
    assert_eq!(
        status("POST /nothing HTTP/1.1\r\nHost: attacker.example"),
        403
    );
}

#[test]
fn a_request_that_says_it_comes_from_another_site_is_refused() {
    let with = |field: &str| format!("{}\r\n{field}", get("/events"));
    assert_eq!(status(&with("Origin: http://127.0.0.1:7837")), 200);
    assert_eq!(status(&with("Origin: http://localhost:7837")), 200);
    assert_eq!(status(&with("Sec-Fetch-Site: same-origin")), 200);
    assert_eq!(status(&with("Sec-Fetch-Site: none")), 200);
    for field in [
        "Origin: http://attacker.example",
        "Origin: https://127.0.0.1:7837",
        "Origin: http://127.0.0.1:7838",
        "Origin: http://127.0.0.1:7837/",
        "Origin: null",
        "Origin:",
        "Sec-Fetch-Site: cross-site",
        "Sec-Fetch-Site: same-site",
        "Sec-Fetch-Site: anything",
    ] {
        assert_eq!(status(&with(field)), 403, "{field}");
    }
    assert_eq!(
        status(&with(
            "Origin: http://127.0.0.1:7837\r\nOrigin: http://127.0.0.1:7837"
        )),
        400
    );
}

#[test]
fn a_request_that_is_not_well_formed_is_refused() {
    let host = format!("Host: 127.0.0.1:{PORT}");
    for head in [
        String::new(),
        "GET".into(),
        "GET /".into(),
        format!("GET / HTTP/1.0\r\n{host}"),
        format!("GET / HTTP/2\r\n{host}"),
        format!("GET / http/1.1\r\n{host}"),
        format!("GET  / HTTP/1.1\r\n{host}"),
        format!("GET / HTTP/1.1 \r\n{host}"),
        format!(" GET / HTTP/1.1\r\n{host}"),
        format!("get / HTTP/1.1\r\n{host}"),
        format!("G3T / HTTP/1.1\r\n{host}"),
        format!("GET * HTTP/1.1\r\n{host}"),
        format!("GET watch.js HTTP/1.1\r\n{host}"),
        format!("GET http://127.0.0.1:{PORT}/ HTTP/1.1\r\n{host}"),
        format!("GET /\u{e9} HTTP/1.1\r\n{host}"),
        format!("GET /\t HTTP/1.1\r\n{host}"),
        // Lines that end in a line feed alone.
        format!("GET / HTTP/1.1\n{host}"),
        format!("GET / HTTP/1.1\r\n{host}\nX: y"),
        // Header fields: no colon, no name, a space before the colon, a folded line,
        // a control character.
        format!("GET / HTTP/1.1\r\n{host}\r\nnonsense"),
        format!("GET / HTTP/1.1\r\n{host}\r\n: x"),
        format!("GET / HTTP/1.1\r\nHost : 127.0.0.1:{PORT}"),
        format!("GET / HTTP/1.1\r\n{host}\r\n folded: x"),
        format!("GET / HTTP/1.1\r\n{host}\r\nX: a\u{0}b"),
        format!("GET / HTTP/1.1\r\n{host}\r\nX: a\rb"),
        format!("GET / HTTP/1.1\r\n{host}\r\n"),
        // A request with a body.
        format!("GET / HTTP/1.1\r\n{host}\r\nContent-Length: 0"),
        format!("GET / HTTP/1.1\r\n{host}\r\ncontent-length: 5"),
        format!("GET / HTTP/1.1\r\n{host}\r\nTransfer-Encoding: chunked"),
    ] {
        assert_eq!(status(&head), 400, "{head:?}");
    }
    assert_eq!(
        answer(b"GET / HTTP/1.1\r\nHost: \xff\xfe", PORT),
        Response::Error(400, "Bad Request")
    );
    // Other header fields are passed over, whatever their case.
    assert_eq!(
        status(&format!(
            "GET / HTTP/1.1\r\nUser-Agent: x y z\r\nHOST:\t127.0.0.1:{PORT} \r\nAccept: */*"
        )),
        200
    );
}

// ---- over a socket

/// A server on a free port, stopped when dropped.
struct Running {
    port: u16,
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Running {
    fn start(directory: &Path) -> Running {
        let server = Server::bind("127.0.0.1:0".parse().unwrap(), directory).unwrap();
        let port = server.port();
        let stop = Arc::new(AtomicBool::new(false));
        let thread = {
            let stop = Arc::clone(&stop);
            std::thread::spawn(move || server.serve(stop))
        };
        Running {
            port,
            stop,
            thread: Some(thread),
        }
    }

    fn connect(&self) -> TcpStream {
        let stream = TcpStream::connect(("127.0.0.1", self.port)).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        stream
    }

    /// Sends `request` and returns everything that comes back until the server
    /// closes the connection.
    fn exchange(&self, request: &[u8]) -> String {
        let mut stream = self.connect();
        // The server may answer and close before everything is written.
        let _ = stream.write_all(request);
        let mut answer = Vec::new();
        let _ = stream.read_to_end(&mut answer);
        String::from_utf8(answer).unwrap()
    }

    fn get(&self, path: &str) -> String {
        self.exchange(
            format!(
                "GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\n\r\n",
                self.port
            )
            .as_bytes(),
        )
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// A directory for one test, removed when dropped.
struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> TempDir {
        let path =
            std::env::temp_dir().join(format!("obdkit-cli-{}-watch-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).unwrap();
        TempDir(path)
    }

    fn append(&self, file: &str, text: &str) {
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .create(true)
            .open(self.0.join(file))
            .unwrap();
        file.write_all(text.as_bytes()).unwrap();
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn split(answer: &str) -> (&str, &str) {
    answer.split_once("\r\n\r\n").expect("a head and a body")
}

#[test]
fn the_page_and_its_parts_are_served_with_headers_that_keep_them_to_this_origin() {
    let directory = TempDir::new("page");
    let server = Running::start(&directory.0);
    for (path, content_type, body) in [
        ("/", "text/html; charset=utf-8", PAGE),
        ("/watch.css", "text/css; charset=utf-8", STYLE),
        ("/watch.js", "text/javascript; charset=utf-8", SCRIPT),
    ] {
        let answer = server.get(path);
        let (head, served) = split(&answer);
        assert!(head.starts_with("HTTP/1.1 200 OK\r\n"), "{head}");
        assert_eq!(served, body, "{path}");
        for field in [
            format!("Content-Type: {content_type}"),
            format!("Content-Length: {}", body.len()),
            "Cache-Control: no-store".into(),
            "X-Content-Type-Options: nosniff".into(),
            "X-Frame-Options: DENY".into(),
            "Referrer-Policy: no-referrer".into(),
            "Cross-Origin-Resource-Policy: same-origin".into(),
            "Connection: close".into(),
            "Content-Security-Policy: default-src 'none'; script-src 'self'; style-src 'self'; \
             connect-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'"
                .into(),
        ] {
            assert!(
                head.contains(&format!("\r\n{field}\r\n")) || head.ends_with(&field),
                "{path}: {field}\n{head}"
            );
        }
        assert!(
            !head.to_ascii_lowercase().contains("access-control"),
            "{head}"
        );
    }
}

#[test]
fn refusals_over_the_socket_say_nothing_of_the_request() {
    let directory = TempDir::new("refusals");
    directory.append("2026-01-01.jsonl", "{\"event\":\"secret\"}\n");
    let server = Running::start(&directory.0);
    let host = format!("Host: 127.0.0.1:{}", server.port);
    for (request, status) in [
        (
            format!("GET /2026-01-01.jsonl HTTP/1.1\r\n{host}\r\n\r\n"),
            "404 Not Found",
        ),
        (
            format!("GET /<script>alert(1)</script> HTTP/1.1\r\n{host}\r\n\r\n"),
            "404 Not Found",
        ),
        (
            format!("POST / HTTP/1.1\r\n{host}\r\n\r\n"),
            "405 Method Not Allowed",
        ),
        (
            "GET /events HTTP/1.1\r\nHost: attacker.example\r\n\r\n".into(),
            "403 Forbidden",
        ),
        (
            format!("GET / HTTP/1.1\r\n{host}\r\nContent-Length: 4\r\n\r\nbody"),
            "400 Bad Request",
        ),
        ("nonsense\r\n\r\n".into(), "400 Bad Request"),
    ] {
        let answer = server.exchange(request.as_bytes());
        let (head, body) = split(&answer);
        assert!(
            head.starts_with(&format!("HTTP/1.1 {status}\r\n")),
            "{request:?}: {head}"
        );
        assert_eq!(body, format!("{status}\n"), "{request:?}");
        assert!(
            !answer.contains("secret") && !answer.contains("script>"),
            "{answer}"
        );
        assert!(head.contains("Content-Type: text/plain; charset=utf-8\r\n"));
        assert!(head.contains("X-Content-Type-Options: nosniff\r\n"));
        assert_eq!(head.contains("Allow: GET"), status.starts_with("405"));
    }
}

#[test]
fn a_request_that_is_too_long_or_never_finishes_is_dropped_and_the_server_goes_on() {
    let directory = TempDir::new("oversized");
    let server = Running::start(&directory.0);
    // More than the limit, and no empty line.
    let mut long = format!(
        "GET / HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nX-Fill: ",
        server.port
    )
    .into_bytes();
    long.resize(MAX_HEAD + 2048, b'a');
    let answer = server.exchange(&long);
    assert!(
        answer.starts_with("HTTP/1.1 431 Request Header Fields Too Large\r\n"),
        "{answer}"
    );
    // The limit counts the whole head: a long path is no way around it.
    let path = "a".repeat(MAX_HEAD);
    let answer = server.get(&format!("/{path}"));
    assert!(answer.starts_with("HTTP/1.1 431 "), "{answer}");
    // Half a request, then the connection is closed for writing.
    let mut stream = server.connect();
    stream.write_all(b"GET / HTTP/1.1\r\nHost: 127.0").unwrap();
    stream.shutdown(Shutdown::Write).unwrap();
    let mut answer = Vec::new();
    stream.read_to_end(&mut answer).unwrap();
    assert!(answer.is_empty());
    // Bytes that are no request at all.
    let answer = server.exchange(&[0xFF, 0x00, 0x16, 0x03, b'\r', b'\n', b'\r', b'\n']);
    assert!(
        answer.starts_with("HTTP/1.1 400 Bad Request\r\n"),
        "{answer}"
    );
    assert!(server.get("/").starts_with("HTTP/1.1 200 OK\r\n"));
}

#[test]
fn no_address_but_the_loopback_address_is_bound() {
    let directory = TempDir::new("bind");
    for address in [
        "0.0.0.0:0",
        "[::]:0",
        "[::1]:0",
        "192.0.2.1:0",
        "127.0.0.2:0",
    ] {
        let Err(error) = Server::bind(address.parse().unwrap(), &directory.0) else {
            panic!("{address} was bound");
        };
        assert_eq!(error.kind(), std::io::ErrorKind::InvalidInput, "{address}");
        assert!(error
            .to_string()
            .contains("is not the loopback address 127.0.0.1"));
    }
    let server = Server::bind("127.0.0.1:0".parse().unwrap(), &directory.0).unwrap();
    assert_ne!(server.port(), 0);
    assert_eq!(
        server.listener.local_addr().unwrap().ip(),
        Ipv4Addr::LOCALHOST
    );
    // A port that is taken is an error, not another port.
    let taken = format!("127.0.0.1:{}", server.port());
    assert!(Server::bind(taken.parse().unwrap(), &directory.0).is_err());
}

#[test]
fn watch_refuses_when_the_session_log_is_off_or_the_port_is_taken() {
    let mut out = Vec::new();
    let failure = run(0, &Place::Off, &mut out).unwrap_err();
    assert!(failure.message.contains("the session log is turned off"));
    let directory = TempDir::new("taken");
    let server = Server::bind("127.0.0.1:0".parse().unwrap(), &directory.0).unwrap();
    let failure = run(
        server.port(),
        &Place::Directory(directory.0.clone()),
        &mut out,
    )
    .unwrap_err();
    assert!(
        failure.message.starts_with(&format!(
            "cannot serve the operator page on 127.0.0.1:{}",
            server.port()
        )),
        "{}",
        failure.message
    );
    assert_eq!(failure.exit_code(), 1);
    assert!(out.is_empty());
}

#[test]
fn more_readers_than_the_limit_are_turned_away_and_come_back_when_one_leaves() {
    let directory = TempDir::new("crowd");
    let server = Running::start(&directory.0);
    let request = format!(
        "GET /events HTTP/1.1\r\nHost: 127.0.0.1:{}\r\n\r\n",
        server.port
    );
    let mut readers = Vec::new();
    for _ in 0..MAX_CONNECTIONS {
        let mut stream = server.connect();
        stream.write_all(request.as_bytes()).unwrap();
        let mut seen = String::new();
        read_until(&mut stream, &mut seen, "event: reset");
        readers.push(stream);
    }
    let answer = server.get("/");
    assert!(
        answer.starts_with("HTTP/1.1 503 Service Unavailable\r\n"),
        "{answer}"
    );
    // A reader that goes away is noticed, and its place is free again.
    readers.clear();
    let deadline = Instant::now() + Duration::from_secs(10);
    while !server.get("/").starts_with("HTTP/1.1 200 OK\r\n") {
        assert!(Instant::now() < deadline, "no reader was let go");
        std::thread::sleep(Duration::from_millis(200));
    }
}

// ---- the event stream

/// Reads from `stream` until what has come holds `needle`, and returns all of it.
fn read_until(stream: &mut TcpStream, seen: &mut String, needle: &str) {
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut chunk = [0u8; 4096];
    while !seen.contains(needle) {
        assert!(Instant::now() < deadline, "`{needle}` never came: {seen}");
        let read = stream.read(&mut chunk).expect("the stream stays open");
        assert_ne!(read, 0, "the stream ended before `{needle}`: {seen}");
        seen.push_str(std::str::from_utf8(&chunk[..read]).unwrap());
    }
}

#[test]
fn the_stream_follows_a_log_as_it_is_appended_to() {
    let directory = TempDir::new("stream");
    let server = Running::start(&directory.0);
    let mut stream = server.connect();
    stream
        .write_all(
            format!(
                "GET /events HTTP/1.1\r\nHost: localhost:{}\r\n\r\n",
                server.port
            )
            .as_bytes(),
        )
        .unwrap();
    let mut seen = String::new();
    // No log yet: the page is told so, with the thresholds.
    read_until(&mut stream, &mut seen, "\n\n");
    let (head, _) = split(&seen);
    assert!(head.starts_with("HTTP/1.1 200 OK\r\n"), "{head}");
    assert!(head.contains("Content-Type: text/event-stream\r\n"));
    assert!(!head.contains("Content-Length"));
    assert!(!head.to_ascii_lowercase().contains("access-control"));
    read_until(&mut stream, &mut seen, "\"voltage_min\":12.0}\n\n");
    assert!(
        seen.contains("event: reset\ndata: {\"directory\":"),
        "{seen}"
    );
    assert!(
        seen.contains("\"file\":null,\"voltage_max\":15.0,\"voltage_min\":12.0}"),
        "{seen}"
    );

    // The first line of the first file. Half a line is not passed on.
    directory.append(
        "2026-01-01.jsonl",
        "{\"event\":\"command-started\",\"seq\":0}\n{\"event\":\"rep",
    );
    read_until(&mut stream, &mut seen, "\"seq\":0}\n\n");
    assert!(seen.contains("\"file\":\"2026-01-01.jsonl\""), "{seen}");
    assert!(
        seen.contains("\ndata: {\"event\":\"command-started\",\"seq\":0}\n\n"),
        "{seen}"
    );
    assert!(!seen.contains("rep"), "{seen}");
    directory.append("2026-01-01.jsonl", "ort\",\"seq\":1}\n");
    read_until(
        &mut stream,
        &mut seen,
        "\ndata: {\"event\":\"report\",\"seq\":1}\n\n",
    );

    // A newer file takes over, from its start.
    directory.append("2026-01-02.jsonl", "{\"seq\":2}\n");
    read_until(&mut stream, &mut seen, "\ndata: {\"seq\":2}\n\n");
    let at = seen.rfind("event: reset").unwrap();
    assert!(
        seen[at..].contains("\"file\":\"2026-01-02.jsonl\""),
        "{seen}"
    );
    assert_eq!(seen.matches("event: reset").count(), 3, "{seen}");
    // The older file is no longer followed.
    directory.append("2026-01-01.jsonl", "{\"seq\":\"stale\"}\n");
    directory.append("2026-01-02.jsonl", "{\"seq\":3}\n");
    read_until(&mut stream, &mut seen, "\ndata: {\"seq\":3}\n\n");
    assert!(!seen.contains("stale"), "{seen}");

    // A second reader gets the newest file from its start.
    let mut second = server.connect();
    second
        .write_all(
            format!(
                "GET /events HTTP/1.1\r\nHost: 127.0.0.1:{}\r\n\r\n",
                server.port
            )
            .as_bytes(),
        )
        .unwrap();
    let mut again = String::new();
    read_until(&mut second, &mut again, "\ndata: {\"seq\":3}\n\n");
    assert!(again.contains("\ndata: {\"seq\":2}\n\n"));
    assert!(!again.contains("command-started"));
}

#[test]
fn hostile_text_in_a_log_reaches_the_stream_as_data_on_one_line() {
    let directory = TempDir::new("hostile");
    let log = [
        // Markup, an escape sequence and a direction override inside strings, the
        // last two as the characters themselves and as JSON escapes.
        "{\"event\":\"report\",\"text\":\"<script>alert(1)</script><img src=x onerror=alert(2)>\"}",
        "{\"event\":\"report\",\"text\":\"\u{202e}reversed\u{2028}\u{85}\\u001b[2J\\r\\n\\ndata: {\\\"forged\\\":1}\"}",
        // Lines that are no event: markup, a forged stream line, a list, a number.
        "<script>alert(3)</script>",
        "event: reset",
        "[\"list\"]",
        "17",
        "",
        // A carriage return between two values is JSON's white space.
        "{\"seq\":\r1}",
        "{\"seq\":2}\r",
        "{\"last\":true}",
    ]
    .join("\n")
        + "\n";
    directory.append("2026-01-01.jsonl", &log);
    let server = Running::start(&directory.0);
    let mut stream = server.connect();
    stream
        .write_all(
            format!(
                "GET /events HTTP/1.1\r\nHost: 127.0.0.1:{}\r\n\r\n",
                server.port
            )
            .as_bytes(),
        )
        .unwrap();
    let mut seen = String::new();
    read_until(&mut stream, &mut seen, "{\"last\":true}\n\n");
    let (_, body) = split(&seen);
    let blocks: Vec<&str> = body.trim_end_matches('\n').split("\n\n").collect();
    // One block per line of the log, after the reset. Every block is one event of
    // the stream: nothing in a log starts a block or a field of its own.
    assert_eq!(blocks.len(), 11, "{body}");
    assert!(blocks[0].starts_with("event: reset\ndata: {"));
    assert_eq!(
        blocks[1],
        "data: {\"event\":\"report\",\"text\":\"<script>alert(1)</script><img src=x onerror=alert(2)>\"}"
    );
    assert_eq!(
        blocks[2],
        "data: {\"event\":\"report\",\"text\":\"\\u202ereversed\\u2028\\u0085\\u001b[2J\\r\\n\\ndata: {\\\"forged\\\":1}\"}"
    );
    for block in &blocks[3..8] {
        assert_eq!(*block, "event: unreadable\ndata: {}");
    }
    assert_eq!(blocks[8], "data: {\"seq\":1}");
    assert_eq!(blocks[9], "data: {\"seq\":2}");
    assert_eq!(blocks[10], "data: {\"last\":true}");
    for hidden in ['\r', '\u{1b}', '\u{202e}', '\u{2028}', '\u{85}'] {
        assert!(!body.contains(hidden), "{hidden:?}");
    }
    assert!(!body.contains("alert(3)"));
    // What a page reads back is the text as it was.
    let report: Json = serde_json::from_str(blocks[2].strip_prefix("data: ").unwrap()).unwrap();
    assert_eq!(
        report["text"],
        "\u{202e}reversed\u{2028}\u{85}\u{1b}[2J\r\n\ndata: {\"forged\":1}"
    );
}

#[test]
fn following_a_log_withholds_half_lines_drops_long_ones_and_starts_again_when_it_shrinks() {
    let directory = TempDir::new("tail");
    let mut tail = Tail::new(&directory.0);
    assert_eq!(tail.poll(), [Item::Reset(None)]);
    assert_eq!(tail.poll(), []);
    // Names that are not a log of a day are not followed.
    for name in [
        "notes.jsonl",
        "2026-01-01.json",
        "2026-1-1.jsonl",
        "20260101ab.jsonl",
        "2026-01-01.jsonl.bak",
    ] {
        directory.append(name, "{\"other\":1}\n");
    }
    assert_eq!(tail.poll(), []);
    directory.append("2026-01-01.jsonl", "{\"a\":1}\n{\"b\"");
    assert_eq!(
        tail.poll(),
        [
            Item::Reset(Some("2026-01-01.jsonl".into())),
            Item::Line("{\"a\":1}".into())
        ]
    );
    assert_eq!(tail.poll(), []);
    directory.append("2026-01-01.jsonl", ":2}\n");
    assert_eq!(tail.poll(), [Item::Line("{\"b\":2}".into())]);

    // A line longer than the limit is dropped whole, once, however it arrives.
    let long = format!("{{\"long\":\"{}", "x".repeat(MAX_LINE));
    directory.append("2026-01-01.jsonl", &long);
    assert_eq!(tail.poll(), [Item::Unreadable]);
    directory.append("2026-01-01.jsonl", "still the long line");
    assert_eq!(tail.poll(), []);
    directory.append("2026-01-01.jsonl", "\"}\n{\"c\":3}\n");
    assert_eq!(tail.poll(), [Item::Line("{\"c\":3}".into())]);

    // A file that is shorter than what was read of it is read from its start.
    std::fs::write(directory.0.join("2026-01-01.jsonl"), "{\"d\":4}\n").unwrap();
    assert_eq!(
        tail.poll(),
        [
            Item::Reset(Some("2026-01-01.jsonl".into())),
            Item::Line("{\"d\":4}".into())
        ]
    );
    // A directory with the name of a log is not read.
    std::fs::create_dir(directory.0.join("2026-01-02.jsonl")).unwrap();
    assert_eq!(tail.poll(), [Item::Reset(Some("2026-01-02.jsonl".into()))]);
    assert_eq!(tail.poll(), []);
    // The directory going away is no log.
    drop(directory);
    assert_eq!(tail.poll(), [Item::Reset(None)]);
}

// ---- the page itself

#[test]
fn the_page_loads_nothing_from_elsewhere_and_has_no_script_or_style_of_its_own() {
    for (name, text) in [("page", PAGE), ("style", STYLE), ("script", SCRIPT)] {
        for elsewhere in ["http:", "https:", "//", "url(", "@import", "data:"] {
            let found = text
                .lines()
                .filter(|line| !line.trim_start().starts_with("//"))
                .any(|line| line.contains(elsewhere));
            assert!(!found, "{name} holds `{elsewhere}`");
        }
    }
    assert_eq!(PAGE.matches("<script").count(), 1);
    assert!(PAGE.contains("<script src=\"/watch.js\"></script>"));
    assert!(PAGE.contains("<link rel=\"stylesheet\" href=\"/watch.css\">"));
    for inline in ["<style", "javascript:", "<iframe", "<form", "<a "] {
        assert!(!PAGE.contains(inline), "the page holds `{inline}`");
    }
    // Every attribute is one of these: none is a style or an event handler.
    let allowed = [
        "lang",
        "charset",
        "name",
        "content",
        "rel",
        "href",
        "id",
        "class",
        "role",
        "src",
        "aria-labelledby",
    ];
    for (at, _) in PAGE.match_indices("=\"") {
        let name = PAGE[..at].rsplit([' ', '\n', '<']).next().unwrap();
        assert!(
            allowed.contains(&name),
            "the page has the attribute `{name}`"
        );
    }
    // The policy that goes with every answer allows no inline script or style.
    assert!(!CONTENT_SECURITY_POLICY.contains("unsafe"));
    assert!(CONTENT_SECURITY_POLICY.starts_with("default-src 'none';"));
}

#[test]
fn the_script_puts_text_from_the_log_on_the_page_only_as_text() {
    for sink in [
        "innerHTML",
        "outerHTML",
        "insertAdjacentHTML",
        "document.write",
        "createContextualFragment",
        "DOMParser",
        "srcdoc",
        "setAttribute",
        "eval(",
        "Function(",
        "import(",
        ".href",
        ".src",
        "location",
        "fetch(",
        "XMLHttpRequest",
        "WebSocket",
        "localStorage",
        "cookie",
    ] {
        assert!(!SCRIPT.contains(sink), "the script uses `{sink}`");
    }
    // The one connection it makes is to the event stream of this server.
    assert_eq!(SCRIPT.matches("new EventSource(").count(), 1);
    assert!(SCRIPT.contains("new EventSource(\"/events\")"));
    // A timer is given a function, never text.
    for timer in ["setTimeout(", "setInterval("] {
        for (at, _) in SCRIPT.match_indices(timer) {
            let argument = &SCRIPT[at + timer.len()..];
            assert!(
                argument.starts_with("function") || argument.starts_with("refresh"),
                "{timer}{}",
                &argument[..20]
            );
        }
    }
}

#[test]
fn the_script_escapes_the_characters_the_command_line_escapes() {
    // The character class of the script's `HIDDEN`, read as ranges.
    let start =
        SCRIPT.find("var HIDDEN = /[").expect("the class is there") + "var HIDDEN = /[".len();
    let class = &SCRIPT[start..start + SCRIPT[start..].find("]/g;").unwrap()];
    let mut ranges = Vec::new();
    let mut rest = class;
    while !rest.is_empty() {
        let code = |text: &str| u32::from_str_radix(&text[2..6], 16).unwrap();
        assert!(rest.starts_with("\\u"), "{rest}");
        let from = code(rest);
        rest = &rest[6..];
        let to = match rest.strip_prefix('-') {
            Some(after) => {
                rest = &after[6..];
                code(after)
            }
            None => from,
        };
        ranges.push(from..=to);
    }
    for code in 0..=0x3000u32 {
        let character = char::from_u32(code).unwrap();
        // A line break stays one on the page: reports and errors have several lines.
        let expected = report::hidden(character) && character != '\n';
        let escaped = ranges.iter().any(|range| range.contains(&code));
        assert_eq!(escaped, expected, "U+{code:04X}");
    }
}

#[test]
fn the_voltage_thresholds_are_those_of_the_first_vehicle_procedure() {
    let procedure = include_str!("../../../../docs/first-vehicle.md");
    assert!(procedure.contains(&format!(
        "a voltage under {VOLTAGE_MIN:.1} V or over {VOLTAGE_MAX:.1} V"
    )));
}
