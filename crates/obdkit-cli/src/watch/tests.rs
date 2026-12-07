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
fn more_requests_at_once_than_the_limit_are_turned_away_until_one_is_done() {
    let directory = TempDir::new("crowd");
    let server = Running::start(&directory.0);
    // Connections that say nothing hold a place while their request is waited for.
    let silent: Vec<TcpStream> = (0..MAX_CONNECTIONS).map(|_| server.connect()).collect();
    let deadline = Instant::now() + Duration::from_secs(10);
    while !server
        .get("/")
        .starts_with("HTTP/1.1 503 Service Unavailable\r\n")
    {
        assert!(Instant::now() < deadline, "nobody was turned away");
        std::thread::sleep(Duration::from_millis(50));
    }
    drop(silent);
    while !server.get("/").starts_with("HTTP/1.1 200 OK\r\n") {
        assert!(Instant::now() < deadline, "no place came free");
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn streams_left_open_cannot_keep_a_new_page_out() {
    let directory = TempDir::new("streams");
    let server = Running::start(&directory.0);
    let request = format!(
        "GET /events HTTP/1.1\r\nHost: 127.0.0.1:{}\r\n\r\n",
        server.port
    );
    let open = || {
        let mut stream = server.connect();
        stream.write_all(request.as_bytes()).unwrap();
        let mut seen = String::new();
        read_until(&mut stream, &mut seen, "event: reset");
        stream
    };
    // More idle streams than requests are served at once, and than streams are held.
    let mut streams: Vec<TcpStream> = (0..MAX_CONNECTIONS + MAX_STREAMS).map(|_| open()).collect();
    // The page and a stream of its own are still to be had.
    assert!(server.get("/").starts_with("HTTP/1.1 200 OK\r\n"));
    let mut newest = open();
    // Every stream but the newest ones was told that it was replaced, and ended.
    let held = streams.split_off(streams.len() - (MAX_STREAMS - 1));
    for mut stream in streams {
        let mut rest = String::new();
        stream.read_to_string(&mut rest).unwrap();
        assert!(rest.ends_with("event: replaced\ndata: {}\n\n"), "{rest}");
    }
    // The ones that are held go on.
    directory.append("2026-01-01.jsonl", "{\"seq\":0}\n");
    for stream in held.into_iter().chain([newest.try_clone().unwrap()]) {
        let mut stream = stream;
        let mut seen = String::new();
        read_until(&mut stream, &mut seen, "\ndata: {\"seq\":0}\n\n");
        assert!(!seen.contains("replaced"), "{seen}");
    }
    let mut seen = String::new();
    directory.append("2026-01-01.jsonl", "{\"seq\":1}\n");
    read_until(&mut newest, &mut seen, "data: {\"seq\":1}\n\n");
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
        seen.contains(
            "\"file\":null,\"skipped_bytes\":0,\"voltage_max\":15.0,\"voltage_min\":12.0}"
        ),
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

    // The file of a later day is followed from its start, and nothing is forgotten.
    directory.append("2026-01-02.jsonl", "{\"seq\":2}\n");
    read_until(&mut stream, &mut seen, "\ndata: {\"seq\":2}\n\n");
    assert!(
        seen.contains("event: newday\ndata: {\"file\":\"2026-01-02.jsonl\"}\n\n"),
        "{seen}"
    );
    assert_eq!(seen.matches("event: reset").count(), 2, "{seen}");
    // A command that started the day before still writes to the file of that day,
    // and what it writes is passed on.
    directory.append("2026-01-01.jsonl", "{\"seq\":\"late\"}\n");
    directory.append("2026-01-02.jsonl", "{\"seq\":3}\n");
    read_until(&mut stream, &mut seen, "\ndata: {\"seq\":3}\n\n");
    assert!(seen.contains("\ndata: {\"seq\":\"late\"}\n\n"), "{seen}");
    assert_eq!(seen.matches("event: reset").count(), 2, "{seen}");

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
    assert!(!again.contains("late"));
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

fn reset(file: Option<&str>) -> Item {
    Item::Reset {
        file: file.map(str::to_owned),
        skipped: 0,
    }
}

fn line(text: &str) -> Item {
    Item::Line(text.to_owned())
}

#[test]
fn following_a_log_withholds_half_lines_drops_long_ones_and_starts_again_when_it_shrinks() {
    let directory = TempDir::new("tail");
    let mut tail = Tail::new(&directory.0);
    assert_eq!(tail.poll(), [reset(None)]);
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
    // The first file appears where there was none: everything starts again.
    directory.append("2026-01-01.jsonl", "{\"a\":1}\n{\"b\"");
    assert_eq!(
        tail.poll(),
        [reset(Some("2026-01-01.jsonl")), line("{\"a\":1}")]
    );
    assert_eq!(tail.poll(), []);
    directory.append("2026-01-01.jsonl", ":2}\n");
    assert_eq!(tail.poll(), [line("{\"b\":2}")]);

    // A line longer than the limit is dropped whole, and said once, however it
    // arrives.
    let long = format!("{{\"long\":\"{}", "x".repeat(MAX_LINE));
    directory.append("2026-01-01.jsonl", &long);
    assert_eq!(tail.poll(), [Item::TooLong]);
    directory.append("2026-01-01.jsonl", "still the long line");
    assert_eq!(tail.poll(), []);
    directory.append("2026-01-01.jsonl", "\"}\n{\"c\":3}\n");
    assert_eq!(tail.poll(), [line("{\"c\":3}")]);

    // A file that is shorter than what was read of it is read from its start.
    std::fs::write(directory.0.join("2026-01-01.jsonl"), "{\"d\":4}\n").unwrap();
    assert_eq!(
        tail.poll(),
        [reset(Some("2026-01-01.jsonl")), line("{\"d\":4}")]
    );
    // A directory with the name of a log is not read.
    std::fs::create_dir(directory.0.join("2026-01-02.jsonl")).unwrap();
    assert_eq!(tail.poll(), [Item::NewDay("2026-01-02.jsonl".into())]);
    assert_eq!(tail.poll(), []);
    // The directory going away is no log.
    drop(directory);
    assert_eq!(tail.poll(), [reset(None)]);
}

#[test]
fn a_later_day_is_followed_along_with_the_day_before_it() {
    let directory = TempDir::new("days");
    directory.append("2026-01-01.jsonl", "{\"day\":1}\n");
    let mut tail = Tail::new(&directory.0);
    assert_eq!(
        tail.poll(),
        [reset(Some("2026-01-01.jsonl")), line("{\"day\":1}")]
    );
    directory.append("2026-01-02.jsonl", "{\"day\":2}\n");
    directory.append("2026-01-01.jsonl", "{\"day\":1,\"late\":true}\n");
    assert_eq!(
        tail.poll(),
        [
            Item::NewDay("2026-01-02.jsonl".into()),
            line("{\"day\":1,\"late\":true}"),
            line("{\"day\":2}"),
        ]
    );
    directory.append("2026-01-01.jsonl", "{\"later\":true}\n");
    assert_eq!(tail.poll(), [line("{\"later\":true}")]);
    // A third day: the first is let go.
    directory.append("2026-01-03.jsonl", "{\"day\":3}\n");
    directory.append("2026-01-01.jsonl", "{\"gone\":true}\n");
    directory.append("2026-01-02.jsonl", "{\"day\":2,\"late\":true}\n");
    assert_eq!(
        tail.poll(),
        [
            Item::NewDay("2026-01-03.jsonl".into()),
            line("{\"day\":2,\"late\":true}"),
            line("{\"day\":3}"),
        ]
    );
    // The newest file going away is not a later day: everything starts again.
    std::fs::remove_file(directory.0.join("2026-01-03.jsonl")).unwrap();
    assert_eq!(tail.poll()[0], reset(Some("2026-01-02.jsonl")));
}

#[test]
fn only_the_end_of_a_long_log_is_sent_to_a_reader_that_connects() {
    let directory = TempDir::new("long");
    // Lines of about 1 KiB, a little more of them than the limit holds.
    let filler = "x".repeat(1000);
    let count = MAX_BACKLOG / 1024 + 100;
    let mut log = String::new();
    for at in 0..count {
        log.push_str(&format!("{{\"n\":\"{at:08}\",\"fill\":\"{filler}\"}}\n"));
    }
    let length = log.len() as u64;
    directory.append("2026-01-01.jsonl", &log);
    let mut tail = Tail::new(&directory.0);
    let items = tail.poll();
    assert_eq!(
        items[0],
        Item::Reset {
            file: Some("2026-01-01.jsonl".into()),
            skipped: length - MAX_BACKLOG
        }
    );
    // Whole lines only, the last of them the last of the log, and nothing said to
    // be unreadable: the line that was entered part way is left out.
    assert!(items[1..].iter().all(|item| matches!(item, Item::Line(_))));
    let lines = items.len() as u64 - 1;
    assert!(lines < count && lines >= MAX_BACKLOG / 1100, "{lines}");
    let Some(Item::Line(last)) = items.last() else {
        panic!("no line");
    };
    assert!(
        last.contains(&format!("\"n\":\"{:08}\"", count - 1)),
        "{}",
        &last[..40]
    );
    directory.append("2026-01-01.jsonl", "{\"after\":true}\n");
    assert_eq!(tail.poll(), [line("{\"after\":true}")]);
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
    // The one kind of connection it makes is to the event stream of this server.
    assert_eq!(SCRIPT.matches("new EventSource(").count(), 1);
    assert_eq!(SCRIPT.matches("EventSource").count(), 1);
    assert!(SCRIPT.contains("new EventSource(\"/events\")"));
    // A timer is given a function, never text.
    for timer in ["setTimeout(", "setInterval("] {
        for (at, _) in SCRIPT.match_indices(timer) {
            let argument = &SCRIPT[at + timer.len()..];
            assert!(
                ["function", "refresh", "connect"]
                    .iter()
                    .any(|given| argument.starts_with(given)),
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

// ---- the script, run

/// Runs the page's script in node against a document that holds only text
/// (`harness.js`), plays `steps` to it, and returns what the page then shows. `None`
/// when node is not installed, which is said, and is an error where `CI` is set.
fn page_after(steps: Json) -> Option<Json> {
    use std::process::{Command, Stdio};
    let directory = concat!(env!("CARGO_MANIFEST_DIR"), "/src/watch");
    let started = Command::new("node")
        .arg(format!("{directory}/harness.js"))
        .arg(format!("{directory}/page.js"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn();
    let mut node = match started {
        Ok(node) => node,
        Err(error) => {
            assert!(
                std::env::var_os("CI").is_none(),
                "node is needed to run the page's script: {error}"
            );
            eprintln!("SKIPPED: node is not installed, so the page's script was not run");
            return None;
        }
    };
    let scenarios = json!([{ "name": "page", "steps": steps }]);
    node.stdin
        .take()
        .unwrap()
        .write_all(scenarios.to_string().as_bytes())
        .unwrap();
    let output = node.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let mut results: Vec<Json> = serde_json::from_slice(&output.stdout).unwrap();
    let result = results.pop().unwrap();
    assert!(result.get("error").is_none(), "{}", result["error"]);
    Some(result["page"].clone())
}

fn hello(file: &str) -> Json {
    json!({ "do": "event", "name": "reset", "data": json!({
        "file": file, "directory": "local/sessions", "skipped_bytes": 0,
        "voltage_min": VOLTAGE_MIN, "voltage_max": VOLTAGE_MAX,
    }).to_string() })
}

/// One event of the log as the stream sends it.
fn logged(run: &str, event: &str, fields: Json) -> Json {
    let mut object = fields.as_object().cloned().unwrap_or_default();
    object.insert("run".into(), json!(run));
    object.insert("event".into(), json!(event));
    object.insert("time".into(), json!("2026-01-01T12:00:00.000Z"));
    json!({ "do": "message", "data": Json::Object(object).to_string() })
}

fn started(run: &str, command: &str) -> Json {
    logged(
        run,
        "command-started",
        json!({ "command": command, "arguments": [command, "--protocol", "hs-can-500"] }),
    )
}

fn finished(run: &str, code: u8, stop: bool) -> Json {
    logged(
        run,
        "command-finished",
        json!({ "exit_code": code, "stop": stop, "error": format!("the error of {run}") }),
    )
}

fn steps(parts: &[Json]) -> Json {
    Json::Array(parts.to_vec())
}

#[test]
fn the_write_gate_is_shown_as_the_log_has_it_and_the_page_has_nothing_that_confirms() {
    let played = vec![
        json!({ "do": "open" }),
        hello("2026-01-01.jsonl"),
        started("plan", "write"),
        logged(
            "plan",
            "write-gate",
            json!({ "stage": "started", "text": "dry run of clear-stored-trouble-codes on the control unit at 7E0" }),
        ),
        logged(
            "plan",
            "report",
            json!({ "text": "Dry run of clear-stored-trouble-codes\nWould send, in this order\n  to 7E0: 14 FF FF FF\nPlan digest\n  abc\n" }),
        ),
        logged(
            "plan",
            "write-gate",
            json!({ "stage": "ended", "text": "dry run complete: a plan is pending. It is executed only by a person, at a terminal" }),
        ),
        finished("plan", 0, false),
        started("go", "write"),
        logged(
            "go",
            "write-gate",
            json!({ "stage": "confirmation", "text": "waiting for a person to type the confirmation at the terminal: <i>clear</i>" }),
        ),
        logged(
            "go",
            "write-gate",
            json!({ "stage": "ended", "outcome": "verified", "text": "outcome: verified" }),
        ),
        finished("go", 0, false),
    ];
    // How a row is styled is read from the script: waiting for a person is not a
    // refusal, and an outcome nobody asked for is marked like an error.
    let script = include_str!("page.js");
    let start = script.find("case \"write-gate\":").unwrap();
    let case = &script[start..start + script[start..].find("break;").unwrap()];
    assert!(!case.contains("\"confirmation\""), "{case}");
    for outcome in ["unknown", "mismatch", "rejected"] {
        assert!(
            case.contains(&format!("event.outcome === \"{outcome}\"")),
            "{outcome}"
        );
    }
    assert!(case.contains("? \"error\" :"));
    let Some(page) = page_after(steps(&played)) else {
        return;
    };
    let execute = page["commands"][0]["text"].as_str().unwrap();
    for shown in [
        "write gate",
        // Text of the log is text on the page.
        "waiting for a person to type the confirmation at the terminal: <i>clear</i>",
        "outcome: verified",
    ] {
        assert!(execute.contains(shown), "{shown}: {execute}");
    }
    let plan = page["commands"][1]["text"].as_str().unwrap();
    for shown in [
        "dry run of clear-stored-trouble-codes on the control unit at 7E0",
        "to 7E0: 14 FF FF FF",
        "a plan is pending. It is executed only by a person, at a terminal",
    ] {
        assert!(plan.contains(shown), "{shown}: {plan}");
    }
    // The page has no control at all: no button, no form, no input, and its script
    // sends nothing but the request for the event stream.
    let html = include_str!("page.html");
    let script = include_str!("page.js");
    for control in [
        "<button",
        "<form",
        "<input",
        "<select",
        "<textarea",
        "onclick",
    ] {
        assert!(!html.contains(control), "{control}");
    }
    for sending in [
        "fetch(",
        "XMLHttpRequest",
        "sendBeacon",
        "WebSocket",
        ".submit(",
        "POST",
    ] {
        assert!(!script.contains(sending), "{sending}");
    }
}

#[test]
fn a_listen_and_a_raw_session_are_shown_with_what_the_log_says_of_them() {
    let played = vec![
        json!({ "do": "open" }),
        hello("2026-01-01.jsonl"),
        started("heard", "listen"),
        logged(
            "heard",
            "listen",
            json!({ "frames": 3, "text": "3 frames, ended by the time limit. Nothing was sent" }),
        ),
        finished("heard", 0, false),
        started("read", "raw-read"),
        logged(
            "read",
            "raw-session",
            json!({ "stage": "entered", "text": "Bit rate check: the bus was heard" }),
        ),
        logged(
            "read",
            "raw-exchange",
            json!({ "in_form": false, "text": "Unit 50, block FB: `CB 50 B9 FB 00 00 00 00` to 000FFFFE\n  No frame was heard" }),
        ),
        logged(
            "read",
            "raw-session",
            json!({ "stage": "closed", "confirmed": true, "text": "Session closed: <b>the adapter</b> is back" }),
        ),
        finished("read", 1, true),
    ];
    let Some(page) = page_after(steps(&played)) else {
        return;
    };
    let read = page["commands"][0]["text"].as_str().unwrap();
    for shown in [
        "raw-session",
        "Bit rate check: the bus was heard",
        "raw-exchange",
        "Unit 50, block FB: `CB 50 B9 FB 00 00 00 00` to 000FFFFE\n  No frame was heard",
        // Text of the log is text on the page.
        "Session closed: <b>the adapter</b> is back",
    ] {
        assert!(read.contains(shown), "{shown}: {read}");
    }
    let heard = page["commands"][1]["text"].as_str().unwrap();
    assert!(
        heard.contains("3 frames, ended by the time limit. Nothing was sent"),
        "{heard}"
    );
    assert_eq!(page["commands"][0]["badge"], "STOPPED, EXIT 1");
    assert!(
        page["steps"]
            .as_str()
            .unwrap()
            .contains("No command in this log has read the record of the procedure yet"),
        "{page}"
    );
}

#[test]
fn the_record_of_the_procedure_is_shown_as_the_latest_command_read_it_and_as_text() {
    let record = |stage: &str, blocked: Json| {
        logged(
            "codes",
            "procedure",
            json!({
                "stage": stage,
                "text": "step 3-codes shown and <b>recorded</b>",
                "place": "vehicle",
                "vehicle_ends_in": "FAKEZZ",
                "shown": [
                    { "step": "1", "time": "2026-01-01T11:00:00.000Z", "command": "obdkit adapter" },
                    { "step": "3-codes", "time": "2026-01-01T12:00:00.000Z", "command": "obdkit obd-codes <i>x</i>" },
                ],
                "next": [{ "step": "3-data", "command": "obdkit obd-data PID... --protocol hs-can-500" }],
                "blocked": blocked,
            }),
        )
    };
    let played = [
        started("codes", "obd-codes"),
        record("recorded", Json::Null),
        finished("codes", 0, false),
    ];
    let Some(page) = page_after(steps(&played)) else {
        return;
    };
    let shown = page["steps"].as_str().unwrap();
    for line in [
        "the adapter on a vehicle, the one whose identification number ends in FAKEZZ",
        "Step 1 shown at",
        "by obdkit adapter.",
        // Text of the log is text on the page.
        "by obdkit obd-codes <i>x</i>.",
        "Next: 3-data (obdkit obd-data PID... --protocol hs-can-500).",
    ] {
        assert!(shown.contains(line), "`{line}` in {shown}");
    }
    assert!(!shown.contains("STOP"), "{shown}");
    assert!(!shown.contains("Running on the vehicle"), "{shown}");
    let codes = page["commands"][0]["text"].as_str().unwrap();
    assert!(
        codes.contains("step 3-codes shown and <b>recorded</b>"),
        "{codes}"
    );

    let played = [
        started("codes", "obd-codes"),
        record(
            "recorded",
            json!("step 3-data stopped the procedure: CAN error"),
        ),
        finished("codes", 1, true),
    ];
    let page = page_after(steps(&played)).unwrap();
    let shown = page["steps"].as_str().unwrap();
    assert!(
        shown.contains("STOP: step 3-data stopped the procedure: CAN error. Nothing that uses a bus runs until a person resets the record with `obdkit procedure-reset` at a terminal."),
        "{shown}"
    );
    // A command that runs is shown as running, not as a stop.
    let played = [
        started("data", "obd-data"),
        logged(
            "data",
            "procedure",
            json!({ "stage": "started", "text": "step 3-data", "place": "vehicle",
                    "shown": [], "next": [], "blocked": null,
                    "running": "obdkit obd-data --protocol hs-can-500" }),
        ),
    ];
    let page = page_after(steps(&played)).unwrap();
    let shown = page["steps"].as_str().unwrap();
    assert!(
        shown.contains("Running on the vehicle: obdkit obd-data --protocol hs-can-500."),
        "{shown}"
    );
    assert!(!shown.contains("STOP"), "{shown}");
    // The page has no way to reset it.
    let script = include_str!("page.js");
    assert!(!script.contains("fetch(") && !script.contains("XMLHttpRequest"));
}

#[test]
fn what_a_raw_read_decoded_is_shown_as_text_and_an_answer_not_read_whole_is_marked() {
    let decoded = "Unit 50, the trouble codes: `CB 50 AE 1B 00 00 00 00` to 000FFFFE\n  \
                   Answered by the addressed unit in the framing's form: yes.\n  Joined: one \
                   message of 6 bytes from 1 frame\n  Trouble codes: E003, <i>0C15</i>";
    let masked = "Unit 50, block F0: `CB 50 B9 F0 00 00 00 00` to 000FFFFE\n  Joined: one \
                  message of 17 bytes from 3 frames\n  Part number: ********** ***";
    let cut_off = "Unit 50, block FC: `CB 50 B9 FC 00 00 00 00` to 000FFFFE\n  Not joined: \
                   the frames are not one whole message of the framing";
    let played = vec![
        json!({ "do": "open" }),
        hello("2026-01-01.jsonl"),
        started("read", "raw-read"),
        logged(
            "read",
            "raw-exchange",
            json!({ "in_form": true, "read_whole": true, "text": decoded }),
        ),
        logged(
            "read",
            "raw-exchange",
            json!({ "in_form": true, "read_whole": true, "text": masked }),
        ),
        logged(
            "read",
            "raw-exchange",
            json!({ "in_form": true, "read_whole": false, "text": cut_off }),
        ),
        // A line of the log without the field is not marked.
        logged(
            "read",
            "raw-exchange",
            json!({ "in_form": true, "text": "Unit 50, block FB" }),
        ),
        finished("read", 1, false),
    ];
    let Some(page) = page_after(steps(&played)) else {
        return;
    };
    let read = page["commands"][0]["text"].as_str().unwrap();
    // The decoded lines are on the page as the log has them, as text.
    for shown in [decoded, masked, cut_off] {
        assert!(read.contains(shown), "{shown}: {read}");
    }
    // An answer that was not read whole is marked like an error, and only that one.
    // The row behind the four is the end of the command.
    assert_eq!(
        page["commands"][0]["rows"].as_array().unwrap()[..4],
        [json!(""), json!(""), json!("error"), json!("")]
    );
    assert_eq!(page["commands"][0]["badge"], "FAILED, EXIT 1");
}

#[test]
fn a_command_with_no_end_in_the_log_does_not_hide_a_later_stop() {
    let open = json!({ "do": "open" });
    let mut played = vec![
        open,
        hello("2026-01-01.jsonl"),
        // Killed: it never ends.
        started("killed", "obd-pids"),
        started("stopped", "obd-info"),
        finished("stopped", 1, true),
    ];
    let Some(page) = page_after(steps(&played)) else {
        return;
    };
    assert_eq!(
        page["state"],
        "STOPPED: the latest command ended with exit code 1"
    );
    assert_eq!(page["stateClass"], "state failed");
    assert_eq!(page["stopShown"], true);
    assert_eq!(
        page["stopError"],
        "obdkit obd-info --protocol hs-can-500\nerror: the error of stopped"
    );
    assert_eq!(page["title"], "STOPPED - obdkit watch");
    // Newest first.
    assert_eq!(page["commands"][0]["badge"], "STOPPED, EXIT 1");
    assert_eq!(page["commands"][1]["badge"], "NO END LOGGED");
    assert_eq!(
        page["commands"][1]["title"],
        "obdkit obd-pids --protocol hs-can-500"
    );

    // A command that starts after the stop is running, and the stop still stands.
    played.push(started("after", "obd-codes"));
    let page = page_after(steps(&played)).unwrap();
    assert_eq!(
        page["state"],
        "RUNNING: obdkit obd-codes --protocol hs-can-500"
    );
    assert_eq!(page["stopShown"], true);
    assert_eq!(page["title"], "STOPPED - RUNNING - obdkit watch");
    // Quiet for a long time, it is still the one that could be running, and the
    // page says how long.
    played.push(json!({ "do": "advance", "by": 45_000 }));
    let page = page_after(steps(&played)).unwrap();
    assert!(
        page["detail"]
            .as_str()
            .unwrap()
            .starts_with("No event for 45 s."),
        "{page}"
    );
    // Once it has ended without error, the stop is over.
    played.push(finished("after", 0, false));
    let page = page_after(steps(&played)).unwrap();
    assert_eq!(
        page["state"],
        "IDLE: the latest command ended without error"
    );
    assert_eq!(page["stopShown"], false);
    assert_eq!(page["commands"][0]["badge"], "ENDED, EXIT 0");
    assert_eq!(page["commands"][2]["badge"], "NO END LOGGED");

    // Only a killed command in the log: it is the one that started last, so the page
    // says running, and that nothing has come for a while.
    let page = page_after(steps(&[
        json!({ "do": "open" }),
        hello("2026-01-01.jsonl"),
        started("killed", "obd-pids"),
        json!({ "do": "advance", "by": 31_000 }),
    ]))
    .unwrap();
    assert_eq!(
        page["state"],
        "RUNNING: obdkit obd-pids --protocol hs-can-500"
    );
    assert!(page["detail"]
        .as_str()
        .unwrap()
        .contains("A command that was killed"));
}

#[test]
fn a_run_named_like_a_part_of_every_object_is_a_run_like_any_other() {
    let mut played = vec![json!({ "do": "open" }), hello("2026-01-01.jsonl")];
    for run in ["__proto__", "constructor", "toString", "hasOwnProperty", ""] {
        played.push(started(run, "adapter"));
        played.push(finished(run, 0, false));
    }
    // Lines that truly are no event of a run.
    for data in [
        "{\"event\":\"report\"}",
        "{\"run\":7}",
        "[]",
        "null",
        "nonsense",
    ] {
        played.push(json!({ "do": "message", "data": data }));
    }
    let Some(page) = page_after(steps(&played)) else {
        return;
    };
    let commands = page["commands"].as_array().unwrap();
    assert_eq!(commands.len(), 5, "{page}");
    for command in commands {
        assert_eq!(command["badge"], "ENDED, EXIT 0");
        assert_eq!(command["title"], "obdkit adapter --protocol hs-can-500");
    }
    assert_eq!(
        page["state"],
        "IDLE: the latest command ended without error"
    );
    assert!(
        page["source"]
            .as_str()
            .unwrap()
            .contains("Lines that could not be read and are not shown: 5."),
        "{page}"
    );
}

#[test]
fn the_log_of_a_new_day_is_said_and_a_command_running_across_it_stays() {
    let Some(page) = page_after(steps(&[
        json!({ "do": "open" }),
        hello("2026-01-01.jsonl"),
        started("across", "obd-data"),
        json!({ "do": "event", "name": "newday", "data": "{\"file\":\"2026-01-02.jsonl\"}" }),
    ])) else {
        return;
    };
    assert_eq!(
        page["state"],
        "RUNNING: obdkit obd-data --protocol hs-can-500"
    );
    assert_eq!(page["commands"].as_array().unwrap().len(), 1);
    let source = page["source"].as_str().unwrap();
    assert!(
        source.starts_with("Session log: 2026-01-02.jsonl in local/sessions."),
        "{source}"
    );
    assert!(
        source.contains("The log of a new day (UTC) started at"),
        "{source}"
    );

    // A command of the new day, and then the end of the one from the day before.
    let page = page_after(steps(&[
        json!({ "do": "open" }),
        hello("2026-01-01.jsonl"),
        started("across", "obd-data"),
        json!({ "do": "event", "name": "newday", "data": "{\"file\":\"2026-01-02.jsonl\"}" }),
        started("next", "obd-info"),
        finished("next", 0, false),
        finished("across", 1, true),
    ]))
    .unwrap();
    assert_eq!(page["commands"].as_array().unwrap().len(), 2);
    assert_eq!(page["commands"][1]["badge"], "STOPPED, EXIT 1");
    assert_eq!(
        page["state"],
        "STOPPED: the latest command ended with exit code 1"
    );
    assert_eq!(page["stopShown"], true);

    // A long log and lines that were too long are said as well.
    let page = page_after(steps(&[
        json!({ "do": "open" }),
        json!({ "do": "event", "name": "reset", "data": json!({
            "file": "2026-01-01.jsonl", "directory": "d", "skipped_bytes": 1234,
        }).to_string() }),
        json!({ "do": "event", "name": "unreadable", "data": "{\"too_long\":true}" }),
        json!({ "do": "event", "name": "unreadable", "data": "{}" }),
    ]))
    .unwrap();
    let source = page["source"].as_str().unwrap();
    assert!(
        source.contains("its first 1234 bytes are not shown"),
        "{source}"
    );
    assert!(
        source.contains("Lines that could not be read and are not shown: 1."),
        "{source}"
    );
    assert!(
        source.contains("Lines too long to show, a report among them perhaps: 1."),
        "{source}"
    );
}

#[test]
fn hostile_text_in_an_event_is_on_the_page_as_text_with_what_hides_text_escaped() {
    let hostile =
        "<script>alert(1)</script><img src=x onerror=alert(2)>\u{202e}reversed\u{1b}[2J\u{200b}";
    let shown =
        "<script>alert(1)</script><img src=x onerror=alert(2)>\\u{202e}reversed\\u{1b}[2J\\u{200b}";
    let Some(page) = page_after(steps(&[
        json!({ "do": "open" }),
        hello(hostile),
        logged(
            hostile,
            "command-started",
            json!({ "command": hostile, "arguments": [hostile] }),
        ),
        logged(
            hostile,
            "adapter",
            json!({
                "device": hostile, "firmware": hostile, "serial": hostile,
                "voltage": hostile, "adapter_protocol": hostile,
            }),
        ),
        logged(
            hostile,
            "protocol-selected",
            json!({ "description": hostile, "announcement": [hostile] }),
        ),
        logged(
            hostile,
            "refusal",
            json!({ "to": hostile, "request": hostile, "why": hostile }),
        ),
        logged(
            hostile,
            "request",
            json!({
                "to": hostile, "request": hostile,
                "answers": [{ "from": hostile, "message": hostile }, hostile, null],
            }),
        ),
        logged(
            hostile,
            "request",
            json!({ "to": hostile, "request": hostile, "error": hostile }),
        ),
        logged(
            hostile,
            "framing-check",
            json!({ "stage": hostile, "text": hostile }),
        ),
        logged(
            hostile,
            "report",
            json!({ "text": format!("line one\n{hostile}") }),
        ),
        logged(hostile, hostile, json!({})),
        logged(
            hostile,
            "command-finished",
            json!({ "exit_code": hostile, "stop": true, "error": hostile }),
        ),
    ])) else {
        return;
    };
    // The harness refuses anything set on an element but its text, its class and
    // whether it is hidden, so the scenario having run at all says no markup was made.
    let all = page.to_string();
    for raw in ['\u{202e}', '\u{1b}', '\u{200b}'] {
        assert!(!all.contains(raw), "{raw:?}");
    }
    let command = &page["commands"][0];
    assert_eq!(command["title"], format!("obdkit {shown}"));
    let text = command["text"].as_str().unwrap();
    assert!(text.matches(shown).count() >= 12, "{text}");
    // A report keeps its lines.
    assert!(text.contains(&format!("line one\n{shown}")), "{text}");
    assert!(page["facts"].as_str().unwrap().contains(shown));
    assert!(page["stopError"].as_str().unwrap().contains(shown));
    assert!(page["source"].as_str().unwrap().contains(shown));
    // The voltage was no number, and is not shown as one.
    assert!(page["facts"].as_str().unwrap().contains("not read"));
}

#[test]
fn a_connection_that_is_refused_is_tried_again_and_a_page_that_was_replaced_is_not() {
    let Some(page) = page_after(steps(&[
        json!({ "do": "open" }),
        hello("2026-01-01.jsonl"),
        started("stopped", "obd-info"),
        finished("stopped", 1, true),
        json!({ "do": "error", "closed": true }),
    ])) else {
        return;
    };
    assert_eq!(page["state"], "NOT LIVE: no connection to obdkit watch");
    assert!(page["detail"]
        .as_str()
        .unwrap()
        .contains("The page tries again every few seconds."));
    // What was shown stays, the stop among it.
    assert_eq!(page["stopShown"], true);
    assert_eq!(page["commands"].as_array().unwrap().len(), 1);
    assert_eq!(page["sources"], 1);
    // Three seconds on there is a second connection, and with it the page is live.
    let page = page_after(steps(&[
        json!({ "do": "open" }),
        json!({ "do": "error", "closed": true }),
        json!({ "do": "advance", "by": 3000 }),
        json!({ "do": "open" }),
        hello("2026-01-01.jsonl"),
    ]))
    .unwrap();
    assert_eq!(page["sources"], 2);
    assert_eq!(page["state"], "NO COMMAND YET");
    // A connection the browser tries again by itself gets no second one.
    let page = page_after(steps(&[
        json!({ "do": "open" }),
        json!({ "do": "error", "closed": false }),
        json!({ "do": "advance", "by": 10_000 }),
    ]))
    .unwrap();
    assert_eq!(page["sources"], 1);
    assert_eq!(page["state"], "NOT LIVE: no connection to obdkit watch");

    // Replaced by pages opened later: the stream is closed and not opened again.
    let page = page_after(steps(&[
        json!({ "do": "open" }),
        hello("2026-01-01.jsonl"),
        json!({ "do": "event", "name": "replaced", "data": "{}" }),
        json!({ "do": "error", "closed": true }),
        json!({ "do": "advance", "by": 10_000 }),
    ]))
    .unwrap();
    assert_eq!(
        page["state"],
        "NOT LIVE: pages opened later took this page's place"
    );
    assert!(page["detail"]
        .as_str()
        .unwrap()
        .contains("Load this page again"));
    assert_eq!((&page["sources"], &page["closed"]), (&json!(1), &json!(1)));
}
