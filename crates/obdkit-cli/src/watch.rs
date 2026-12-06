//! `obdkit watch`: the operator page. It shows the session log ([`crate::session`]) in
//! a browser on the same computer, as the log is written.
//!
//! It opens no adapter and has no way to send anything: it reads the log files of one
//! directory and serves four fixed things on the loopback address.
//!
//! | Path | What |
//! | ---- | ---- |
//! | `/` | The page |
//! | `/watch.css`, `/watch.js` | Its style and its script, both part of this program |
//! | `/events` | The newest log file (its last 8 MiB, if it is longer), and then every line added to it, as server-sent events |
//!
//! The responder is small and strict on purpose. It answers `GET` and nothing else,
//! reads a request of at most [`MAX_HEAD`] bytes with no body, never makes a file
//! name out of anything a request holds, and answers only a request whose `Host` is
//! the loopback address it listens on. That last check is what keeps a web page that
//! has pointed a name of its own at 127.0.0.1 from reading the log through the
//! operator's browser. No answer carries a header that lets another origin read it.

use crate::failure::{Failure, Kind};
use crate::report;
use crate::session::{Place, SUFFIX};
use serde_json::{json, Value as Json};
use std::collections::VecDeque;
use std::io::{Read, Seek, SeekFrom, Write};
use std::net::{Ipv4Addr, Shutdown, SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const PAGE: &str = include_str!("watch/page.html");
const STYLE: &str = include_str!("watch/page.css");
const SCRIPT: &str = include_str!("watch/page.js");

/// The supply voltage under which, and over which, step 1 of `docs/first-vehicle.md`
/// stops the procedure. The page shows the adapter's reading against them.
pub const VOLTAGE_MIN: f64 = 12.0;
pub const VOLTAGE_MAX: f64 = 15.0;

/// The longest request that is read, in bytes, up to and including the empty line.
pub const MAX_HEAD: usize = 8 * 1024;
/// How long a request may take to arrive.
const REQUEST_TIME: Duration = Duration::from_secs(5);
/// How long a write may take before the reader is given up.
const WRITE_TIME: Duration = Duration::from_secs(5);
/// How many requests are read and answered at once, event streams aside.
const MAX_CONNECTIONS: usize = 16;
/// How many event streams are held at once. A page holds one. One more makes the
/// oldest end, so that streams left open by something else on this computer cannot
/// keep the operator's page out.
const MAX_STREAMS: usize = 8;
/// How often the log is looked at for more.
const POLL: Duration = Duration::from_millis(200);
/// How long the event stream stays quiet before a comment line is sent, which shows a
/// reader that has gone away.
const KEEPALIVE: Duration = Duration::from_secs(5);
/// The longest line of a log that is passed on, in bytes.
const MAX_LINE: usize = 1024 * 1024;
/// How much of a log is read in one look, in bytes.
const MAX_READ: u64 = 16 * 1024 * 1024;
/// How much of a log that is already there is sent to a reader that connects, in
/// bytes: its end. What comes before is left out, and the reader is told how much.
const MAX_BACKLOG: u64 = 8 * 1024 * 1024;

/// What every answer says about how it may be used: scripts and styles only from this
/// server, connections only to it, no frames, no forms, nothing from anywhere else.
const CONTENT_SECURITY_POLICY: &str = "default-src 'none'; script-src 'self'; \
     style-src 'self'; connect-src 'self'; base-uri 'none'; form-action 'none'; \
     frame-ancestors 'none'";

/// Serves the operator page on `port` of 127.0.0.1 until the process is stopped.
pub fn run(port: u16, place: &Place, stdout: &mut dyn Write) -> Result<(), Failure> {
    let Place::Directory(directory) = place else {
        return Err(Failure::input(
            "watch shows the session log, and the session log is turned off \
             (OBDKIT_SESSION_LOG=off). Name its directory with --session-log.",
        ));
    };
    let address = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    let server = Server::bind(address, directory).map_err(|error| {
        Failure::new(
            Kind::Input,
            format!("cannot serve the operator page on {address}: {error}"),
        )
    })?;
    writeln!(
        stdout,
        "obdkit watch: the operator page is at http://127.0.0.1:{}/\n\
         obdkit watch: it shows the session log in {} as it is written. It opens no \
         adapter and sends nothing. Stop it with Ctrl-C.",
        server.port(),
        report::escaped(&directory.display().to_string())
    )
    .and_then(|()| stdout.flush())
    .map_err(|error| Failure::new(Kind::Output, format!("output: {error}")))?;
    server.serve(Arc::new(AtomicBool::new(false)));
    Ok(())
}

/// The operator page on a port of the loopback address.
pub struct Server {
    listener: TcpListener,
    directory: PathBuf,
    port: u16,
}

impl Server {
    /// Listens on `address`, which must be a port of 127.0.0.1 (port 0: any free
    /// one), to show the session log in `directory`. Any other address is refused
    /// without being bound.
    pub fn bind(address: SocketAddr, directory: &Path) -> std::io::Result<Server> {
        if address.ip() != Ipv4Addr::LOCALHOST {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                format!(
                    "{} is not the loopback address 127.0.0.1, and the page is served \
                     nowhere else",
                    address.ip()
                ),
            ));
        }
        let listener = TcpListener::bind(address)?;
        let port = listener.local_addr()?.port();
        Ok(Server {
            listener,
            directory: directory.to_owned(),
            port,
        })
    }

    /// The port the server listens on.
    pub fn port(&self) -> u16 {
        self.port
    }

    /// Answers requests until `stop` is set.
    pub fn serve(self, stop: Arc<AtomicBool>) {
        let shared = Arc::new(Shared {
            directory: self.directory,
            port: self.port,
            stop,
            connections: AtomicUsize::new(0),
            streams: Mutex::new(VecDeque::new()),
        });
        // Accepting must not block, so that `stop` is seen.
        if self.listener.set_nonblocking(true).is_err() {
            return;
        }
        while !shared.stop.load(Ordering::Relaxed) {
            let Ok((stream, _)) = self.listener.accept() else {
                std::thread::sleep(Duration::from_millis(25));
                continue;
            };
            if shared.connections.fetch_add(1, Ordering::SeqCst) >= MAX_CONNECTIONS {
                shared.connections.fetch_sub(1, Ordering::SeqCst);
                // Answered without reading the request, so that a crowd of readers
                // cannot hold the server up.
                let _ = prepare(&stream);
                let _ = Response::error(503, "Service Unavailable").write(&stream);
                continue;
            }
            let shared = Arc::clone(&shared);
            std::thread::spawn(move || {
                // What goes wrong with one reader ends that reader and nothing else.
                let _ = connection(&stream, &shared);
                shared.connections.fetch_sub(1, Ordering::SeqCst);
            });
        }
    }
}

struct Shared {
    directory: PathBuf,
    port: u16,
    stop: Arc<AtomicBool>,
    /// The connections whose request is being read or answered.
    connections: AtomicUsize,
    /// The event streams, oldest first, each with the flag that ends it.
    streams: Mutex<VecDeque<Arc<AtomicBool>>>,
}

/// Sets what every connection has: blocking reads and writes that give up in time.
fn prepare(stream: &TcpStream) -> std::io::Result<()> {
    stream.set_nonblocking(false)?;
    stream.set_read_timeout(Some(REQUEST_TIME))?;
    stream.set_write_timeout(Some(WRITE_TIME))
}

/// Reads one request from `stream` and answers it.
fn connection(stream: &TcpStream, shared: &Shared) -> std::io::Result<()> {
    prepare(stream)?;
    let response = match read_head(stream) {
        Ok(head) => answer(&head, shared.port),
        Err(Unread::TooLong) => Response::error(431, "Request Header Fields Too Large"),
        Err(Unread::Gone) => return Ok(()),
    };
    if let Response::Events = response {
        // A stream is counted among the streams, not among the requests.
        shared.connections.fetch_sub(1, Ordering::SeqCst);
        let flag = Arc::new(AtomicBool::new(false));
        let replaced = {
            let mut streams = shared
                .streams
                .lock()
                .unwrap_or_else(|held| held.into_inner());
            streams.push_back(Arc::clone(&flag));
            (streams.len() > MAX_STREAMS)
                .then(|| streams.pop_front())
                .flatten()
        };
        if let Some(oldest) = replaced {
            oldest.store(true, Ordering::Relaxed);
        }
        let ended = events(stream, shared, &flag);
        shared
            .streams
            .lock()
            .unwrap_or_else(|held| held.into_inner())
            .retain(|other| !Arc::ptr_eq(other, &flag));
        shared.connections.fetch_add(1, Ordering::SeqCst);
        return ended;
    }
    response.write(stream)?;
    finish(stream)
}

/// Ends a connection so that the answer arrives: says that nothing more will be
/// written, and takes what the other side is still sending, for a short time and up to
/// a limit, before closing. Closing with bytes unread can make the answer be thrown
/// away on its way.
fn finish(mut stream: &TcpStream) -> std::io::Result<()> {
    stream.shutdown(Shutdown::Write)?;
    stream.set_read_timeout(Some(Duration::from_millis(250)))?;
    let started = Instant::now();
    let mut taken = 0;
    let mut chunk = [0u8; 4096];
    while taken < 16 * MAX_HEAD && started.elapsed() < Duration::from_secs(1) {
        match stream.read(&mut chunk) {
            Ok(0) | Err(_) => break,
            Ok(read) => taken += read,
        }
    }
    Ok(())
}

enum Unread {
    /// More than [`MAX_HEAD`] bytes came before the empty line.
    TooLong,
    /// The request did not arrive, or not in time.
    Gone,
}

/// Reads up to the empty line that ends the header fields. What follows it is not
/// read: a request with a body is refused by its header fields.
fn read_head(mut stream: &TcpStream) -> Result<Vec<u8>, Unread> {
    let started = Instant::now();
    let mut head = Vec::new();
    let mut chunk = [0u8; 1024];
    loop {
        let end = head.windows(4).position(|window| window == b"\r\n\r\n");
        if end.map_or(head.len(), |end| end + 4) > MAX_HEAD {
            return Err(Unread::TooLong);
        }
        if let Some(end) = end {
            head.truncate(end);
            return Ok(head);
        }
        if started.elapsed() > REQUEST_TIME {
            return Err(Unread::Gone);
        }
        match stream.read(&mut chunk) {
            Ok(0) | Err(_) => return Err(Unread::Gone),
            Ok(read) => head.extend_from_slice(&chunk[..read]),
        }
    }
}

/// What a request is answered with.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Response {
    /// A fixed text of this program.
    Fixed {
        content_type: &'static str,
        body: &'static str,
    },
    /// The event stream.
    Events,
    /// A status that is not 200, with its reason. `GET` is named as the one method for
    /// status 405.
    Error(u16, &'static str),
}

impl Response {
    fn error(status: u16, reason: &'static str) -> Response {
        Response::Error(status, reason)
    }

    /// The header fields every answer has. None of them lets another origin read the
    /// answer, and none is made from the request.
    fn head(status: u16, reason: &str, content_type: &str) -> String {
        format!(
            "HTTP/1.1 {status} {reason}\r\n\
             Content-Type: {content_type}\r\n\
             Cache-Control: no-store\r\n\
             Content-Security-Policy: {CONTENT_SECURITY_POLICY}\r\n\
             X-Content-Type-Options: nosniff\r\n\
             X-Frame-Options: DENY\r\n\
             Referrer-Policy: no-referrer\r\n\
             Cross-Origin-Resource-Policy: same-origin\r\n\
             Connection: close\r\n"
        )
    }

    fn write(&self, mut stream: &TcpStream) -> std::io::Result<()> {
        let (mut head, body) = match self {
            Response::Fixed { content_type, body } => {
                (Response::head(200, "OK", content_type), (*body).to_owned())
            }
            Response::Error(status, reason) => {
                let mut head = Response::head(*status, reason, "text/plain; charset=utf-8");
                if *status == 405 {
                    head.push_str("Allow: GET\r\n");
                }
                (head, format!("{status} {reason}\n"))
            }
            Response::Events => (
                Response::head(200, "OK", "text/event-stream"),
                String::new(),
            ),
        };
        if *self != Response::Events {
            head.push_str(&format!("Content-Length: {}\r\n", body.len()));
        }
        head.push_str("\r\n");
        stream.write_all(head.as_bytes())?;
        stream.write_all(body.as_bytes())
    }
}

/// Decides the answer to the request whose lines are `head`, on a server that listens
/// on `port`.
///
/// In this order: a request that is not well formed is 400, one whose `Host` is not
/// this server's loopback address, or that says it comes from another site, is 403,
/// a method other than `GET` is 405, and a path other than the four fixed ones is 404.
/// A path is compared as it is: nothing in it is decoded, and a query is not a part of
/// any fixed path.
fn answer(head: &[u8], port: u16) -> Response {
    let bad = Response::error(400, "Bad Request");
    let Ok(text) = std::str::from_utf8(head) else {
        return bad;
    };
    let mut lines = text.split("\r\n");
    let words: Vec<&str> = lines.next().unwrap_or_default().split(' ').collect();
    let [method, path, "HTTP/1.1"] = words[..] else {
        return bad;
    };
    if method.is_empty() || !method.bytes().all(|byte| byte.is_ascii_uppercase()) {
        return bad;
    }
    if !path.starts_with('/') || !path.bytes().all(|byte| byte.is_ascii_graphic()) {
        return bad;
    }
    let mut host = None;
    let mut origin = None;
    let mut site = None;
    for line in lines {
        let Some((name, value)) = line.split_once(':') else {
            return bad;
        };
        let token = |byte: u8| byte.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&byte);
        if name.is_empty() || !name.bytes().all(token) {
            return bad;
        }
        if value
            .bytes()
            .any(|byte| byte.is_ascii_control() && byte != b'\t')
        {
            return bad;
        }
        let value = value.trim_matches([' ', '\t']);
        let field = match name.to_ascii_lowercase().as_str() {
            "host" => &mut host,
            "origin" => &mut origin,
            "sec-fetch-site" => &mut site,
            // This server reads no body, so it does not take a request that has one.
            "content-length" | "transfer-encoding" => return bad,
            _ => continue,
        };
        if field.replace(value).is_some() {
            return bad;
        }
    }
    let Some(host) = host else {
        return bad;
    };
    let forbidden = Response::error(403, "Forbidden");
    if !is_this_server(host, port) {
        return forbidden;
    }
    if let Some(origin) = origin {
        match origin.strip_prefix("http://") {
            Some(host) if is_this_server(host, port) => {}
            _ => return forbidden,
        }
    }
    if !matches!(site, None | Some("same-origin" | "none")) {
        return forbidden;
    }
    if method != "GET" {
        return Response::error(405, "Method Not Allowed");
    }
    match path {
        "/" => Response::Fixed {
            content_type: "text/html; charset=utf-8",
            body: PAGE,
        },
        "/watch.css" => Response::Fixed {
            content_type: "text/css; charset=utf-8",
            body: STYLE,
        },
        "/watch.js" => Response::Fixed {
            content_type: "text/javascript; charset=utf-8",
            body: SCRIPT,
        },
        "/events" => Response::Events,
        _ => Response::error(404, "Not Found"),
    }
}

/// Whether `host`, the value of a `Host` field, names this server: the loopback
/// address or `localhost`, with the port it listens on. A browser sends the name the
/// person typed, so a name that only resolves to the loopback address is not one of
/// these.
fn is_this_server(host: &str, port: u16) -> bool {
    let host = host.to_ascii_lowercase();
    ["127.0.0.1", "localhost"]
        .iter()
        .any(|name| host == format!("{name}:{port}") || (port == 80 && host == *name))
}

/// Sends the newest log file (its end, if it is long) and then what is added to it,
/// until the reader goes away, the server stops, or `replaced` is set because newer
/// streams took this one's place.
fn events(mut stream: &TcpStream, shared: &Shared, replaced: &AtomicBool) -> std::io::Result<()> {
    Response::Events.write(stream)?;
    // Waiting for the reader to say something is the pause between two looks at the
    // log. A reader has nothing more to say: if it does, or has gone, this ends.
    stream.set_read_timeout(Some(POLL))?;
    let mut tail = Tail::new(&shared.directory);
    let mut quiet = Instant::now();
    while !shared.stop.load(Ordering::Relaxed) {
        if replaced.load(Ordering::Relaxed) {
            // Said, so that the page does not come straight back and take the place
            // of another.
            return stream.write_all(b"event: replaced\ndata: {}\n\n");
        }
        let mut out = String::new();
        for item in tail.poll() {
            let (event, data) = match item {
                Item::Reset { file, skipped } => (
                    "reset",
                    json!({
                        "file": file,
                        "skipped_bytes": skipped,
                        "directory": shared.directory.display().to_string(),
                        "voltage_min": VOLTAGE_MIN,
                        "voltage_max": VOLTAGE_MAX,
                    }),
                ),
                Item::NewDay(file) => ("newday", json!({ "file": file })),
                Item::Line(line) => {
                    out.push_str("data: ");
                    out.push_str(&line);
                    out.push_str("\n\n");
                    continue;
                }
                Item::Unreadable => ("unreadable", json!({})),
                Item::TooLong => ("unreadable", json!({ "too_long": true })),
            };
            out.push_str("event: ");
            out.push_str(event);
            out.push_str("\ndata: ");
            out.push_str(&report::json_line(&data).unwrap_or_else(|_| "{}".into()));
            out.push_str("\n\n");
        }
        if out.is_empty() && quiet.elapsed() >= KEEPALIVE {
            out.push_str(": still here\n\n");
        }
        if !out.is_empty() {
            stream.write_all(out.as_bytes())?;
            quiet = Instant::now();
        }
        match stream.read(&mut [0u8; 64]) {
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) => {}
            _ => break,
        }
    }
    Ok(())
}

/// What following the log gives.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Item {
    /// What follows is the file of this name, or there is no file. Everything before
    /// it is to be forgotten. `skipped` bytes at the start of the file are left out,
    /// because it is longer than [`MAX_BACKLOG`].
    Reset { file: Option<String>, skipped: u64 },
    /// A file of a later day has appeared, and what follows is read from it and from
    /// the file before it, which a command that started the day before still writes
    /// to. Nothing is to be forgotten.
    NewDay(String),
    /// One event, as JSON on one line.
    Line(String),
    /// A line that is not an event of the log. Nothing of it is passed on.
    Unreadable,
    /// A line longer than [`MAX_LINE`]. Nothing of it is passed on.
    TooLong,
}

/// One log file as far as it has been read.
struct Follow {
    name: String,
    offset: u64,
    /// The bytes after the last line break.
    partial: Vec<u8>,
    /// What is being read is dropped up to the next line break: the rest of a line
    /// longer than [`MAX_LINE`], or of the line a long file was entered in.
    dropping: bool,
}

impl Follow {
    fn from_start(name: String) -> Follow {
        Follow {
            name,
            offset: 0,
            partial: Vec::new(),
            dropping: false,
        }
    }

    /// Reads what has been added to the file in `directory`. `false` when the file is
    /// shorter than what was read of it, so it is another file by now.
    fn read(&mut self, directory: &Path, items: &mut Vec<Item>) -> bool {
        let Ok(mut file) = std::fs::File::open(directory.join(&self.name)) else {
            return true;
        };
        let Ok(metadata) = file.metadata() else {
            return true;
        };
        if !metadata.is_file() {
            return true;
        }
        if metadata.len() < self.offset {
            return false;
        }
        if file.seek(SeekFrom::Start(self.offset)).is_err() {
            return true;
        }
        let mut bytes = Vec::new();
        if file.take(MAX_READ).read_to_end(&mut bytes).is_err() {
            return true;
        }
        self.offset += bytes.len() as u64;
        for byte in bytes {
            if byte != b'\n' {
                if self.dropping {
                    continue;
                }
                self.partial.push(byte);
                if self.partial.len() > MAX_LINE {
                    self.partial.clear();
                    self.dropping = true;
                    items.push(Item::TooLong);
                }
                continue;
            }
            if self.dropping {
                self.dropping = false;
                continue;
            }
            let line = std::mem::take(&mut self.partial);
            items.push(match event(&line) {
                Some(line) => Item::Line(line),
                None => Item::Unreadable,
            });
        }
        true
    }
}

/// Follows the newest log file of a directory, and the one before it once a newer one
/// has appeared while following.
struct Tail {
    directory: PathBuf,
    started: bool,
    current: Option<Follow>,
    previous: Option<Follow>,
}

impl Tail {
    fn new(directory: &Path) -> Tail {
        Tail {
            directory: directory.to_owned(),
            started: false,
            current: None,
            previous: None,
        }
    }

    /// Starts again with `file` and nothing else. With `whole`, from its start;
    /// otherwise from where its last [`MAX_BACKLOG`] bytes begin.
    fn restart(&mut self, file: Option<String>, whole: bool) -> Item {
        self.started = true;
        self.previous = None;
        self.current = file.clone().map(Follow::from_start);
        let mut skipped = 0;
        if let (Some(follow), false) = (&mut self.current, whole) {
            let length = std::fs::metadata(self.directory.join(&follow.name))
                .map_or(0, |metadata| metadata.len());
            if length > MAX_BACKLOG {
                skipped = length - MAX_BACKLOG;
                follow.offset = skipped;
                // The line that is entered part way is not one.
                follow.dropping = true;
            }
        }
        Item::Reset { file, skipped }
    }

    /// What has come since the last call.
    fn poll(&mut self) -> Vec<Item> {
        let mut items = Vec::new();
        let newest = newest(&self.directory);
        let following = self.current.as_ref().map(|follow| follow.name.clone());
        if !self.started {
            items.push(self.restart(newest, false));
        } else if newest != following {
            match (self.current.take(), newest) {
                (Some(before), Some(newest)) if newest > before.name => {
                    self.previous = Some(before);
                    self.current = Some(Follow::from_start(newest.clone()));
                    items.push(Item::NewDay(newest));
                }
                (_, newest) => items.push(self.restart(newest, true)),
            }
        }
        if let Some(previous) = &mut self.previous {
            if !previous.read(&self.directory, &mut items) {
                self.previous = None;
            }
        }
        if let Some(current) = &mut self.current {
            if !current.read(&self.directory, &mut items) {
                let name = current.name.clone();
                items.push(self.restart(Some(name), true));
                if let Some(current) = &mut self.current {
                    current.read(&self.directory, &mut items);
                }
            }
        }
        items
    }
}

/// The name of the newest log file in `directory`: the greatest name of the form
/// `YYYY-MM-DD.jsonl`.
fn newest(directory: &Path) -> Option<String> {
    std::fs::read_dir(directory)
        .ok()?
        .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
        .filter(|name| is_log_name(name))
        .max()
}

fn is_log_name(name: &str) -> bool {
    let Some(date) = name.strip_suffix(SUFFIX) else {
        return false;
    };
    date.len() == 10
        && date.bytes().enumerate().all(|(at, byte)| match at {
            4 | 7 => byte == b'-',
            _ => byte.is_ascii_digit(),
        })
}

/// A line of the log as it is passed on: parsed, and written again on one line with
/// every character that could end a line or hide text as a JSON escape. `None` for a
/// line that is not a JSON object.
fn event(line: &[u8]) -> Option<String> {
    let value: Json = serde_json::from_slice(line).ok()?;
    if !value.is_object() {
        return None;
    }
    report::json_line(&value).ok()
}

#[cfg(test)]
mod tests;
