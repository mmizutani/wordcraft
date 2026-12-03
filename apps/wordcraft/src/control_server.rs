//! Loopback JSON-lines control server: one request per line, one reply per line.
//! This is the transport the MCP server (`wordcraft-cli mcp --connect`) wraps.
//!
//! Owners authenticate using the shared token/challenge protocol; legacy requests may carry
//! the owner key directly. The generated token lives in `<settings>/control-key.<instance>`
//! (mode 0600) until the window closes. A connection whose first request carries the key of
//! an invite to the document the window shares (`room.invite`) gets its holder's own copy of it
//! instead, which answers the rest of the connection on its thread
//! (`wordcraft_engine::room::hosted`); the window never sees those requests.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

use craft::automation::args::ControlOptions;
use craft::automation::control::ControlRequest;
use serde_json::{Value, json};
use wordcraft_engine::room::{Lobby, Replica, hosted};

/// Longer request lines are refused (and the connection closed).
const MAX_LINE: usize = 1 << 20;

/// A connection that sends no authorised request in this time is closed.
const FIRST_REQUEST: Duration = Duration::from_secs(30);

/// How long a caller waits for the UI to answer a request. A request still queued after this
/// is cancelled and never runs.
const REPLY_WAIT: Duration = Duration::from_secs(60);

/// Connections that have not yet sent an authorised request are limited to this many; more are
/// closed at once. Each one holds a thread until its first request or [`FIRST_REQUEST`].
const MAX_UNAUTHENTICATED: usize = 64;

/// Counts one unauthenticated connection until it authenticates or ends.
struct Admission(Option<Arc<AtomicUsize>>);

impl Admission {
    fn enter(count: &Arc<AtomicUsize>, max: usize) -> Option<Self> {
        if count.fetch_add(1, Ordering::SeqCst) >= max {
            count.fetch_sub(1, Ordering::SeqCst);
            return None;
        }
        Some(Self(Some(count.clone())))
    }
    fn release(&mut self) {
        if let Some(c) = self.0.take() {
            c.fetch_sub(1, Ordering::SeqCst);
        }
    }
}

impl Drop for Admission {
    fn drop(&mut self) {
        self.release();
    }
}

/// A running control server. [`Control::shut_down`] it when the window closes.
pub struct Control {
    /// Tells the accept loop to stop when the window closes.
    stopped: Arc<AtomicBool>,
    addr: std::net::SocketAddr,
    /// The default token file this run wrote; a token file the user supplied is never removed.
    created: Option<PathBuf>,
}

impl Control {
    /// Stop accepting connections and remove the token file this run wrote, if any.
    pub fn shut_down(self) {
        let Self { stopped, addr, created } = self;
        stopped.store(true, Ordering::Release);
        // Wake the blocked accept so the listener is dropped and its port is freed.
        let _ = TcpStream::connect_timeout(&addr, Duration::from_millis(100));
        remove(created.as_deref());
    }
}

fn remove(path: Option<&Path>) {
    if let Some(path) = path {
        let _ = std::fs::remove_file(path);
    }
}

/// Bind `127.0.0.1:port`, settle the token and serve. `None` when the port cannot be bound or
/// the token cannot be set up (the control channel is off); a taken port leaves no token file.
///
/// With no token and no token file in `options`, the token is kept in the default file for
/// `port` in `settings`; a file left by a run that did not exit cleanly is replaced. Without a
/// settings folder a fresh token is generated and reported by the log.
pub fn start(
    options: &ControlOptions,
    port: u16,
    ctx: egui::Context,
    settings: Option<&Path>,
    lobby: Lobby,
) -> Option<(Receiver<ControlRequest>, Control)> {
    let listener = match TcpListener::bind(("127.0.0.1", port)) {
        Ok(l) => l,
        Err(e) => {
            log::error!("control server failed to bind 127.0.0.1:{port}: {e}");
            return None;
        }
    };
    let created = settings.filter(|_| options.token.is_none() && options.token_file.is_none()).map(|dir| wordcraft_control_key::key_path(dir, port));
    // The port was free, so no other run owns a file left here.
    remove(created.as_deref());
    let effective = ControlOptions { token_file: created.clone().or_else(|| options.token_file.clone()), ..options.clone() };
    let token = match effective.server_token() {
        Ok(t) => t,
        Err(e) => {
            remove(created.as_deref());
            log::error!("control server off: {e}");
            return None;
        }
    };
    let notice = effective.token_notice(&token);
    let addr = listener.local_addr().ok()?;
    let stopped = Arc::new(AtomicBool::new(false));
    match serve_with_shutdown(
        listener,
        ctx,
        token,
        Limits { first: FIRST_REQUEST, wait: REPLY_WAIT, max_unauthenticated: MAX_UNAUTHENTICATED },
        lobby,
        stopped.clone(),
        |accept| std::thread::Builder::new().name("control-accept".into()).spawn(accept).map(|_| ()),
    ) {
        Ok(rx) => {
            log::info!("control server listening on {}, {notice}", addr);
            Some((rx, Control { stopped, addr, created }))
        }
        Err(e) => {
            remove(created.as_deref());
            log::error!("control server off: cannot start the accept thread ({e})");
            None
        }
    }
}

/// Compare a key with the window's in time that does not depend on where they differ. An
/// empty key never matches.
fn keys_match(given: &str, key: &str) -> bool {
    let (a, b) = (given.as_bytes(), key.as_bytes());
    !b.is_empty() && a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

#[cfg(test)]
fn serve_on(listener: TcpListener, ctx: egui::Context, key: String, first: Duration, lobby: Lobby) -> std::io::Result<Receiver<ControlRequest>> {
    serve_with(listener, ctx, key, Limits { first, wait: REPLY_WAIT, max_unauthenticated: MAX_UNAUTHENTICATED }, lobby)
}

/// The time and count budgets of a server (small ones in tests).
#[derive(Clone, Copy)]
struct Limits {
    first: Duration,
    wait: Duration,
    max_unauthenticated: usize,
}

/// Who else the port lets in: participants with an invite's key join the room `lobby` opens,
/// and wrong keys slow down the replies to the next ones, on every connection.
struct Guests {
    lobby: Lobby,
    refusals: hosted::Refusals,
}

#[cfg(test)]
fn serve_with(listener: TcpListener, ctx: egui::Context, key: String, limits: Limits, lobby: Lobby) -> std::io::Result<Receiver<ControlRequest>> {
    serve_with_spawner(listener, ctx, key, limits, lobby, |accept| {
        std::thread::Builder::new().name("control-accept".into()).spawn(accept).map(|_| ())
    })
}

#[cfg(test)]
fn serve_with_spawner(
    listener: TcpListener,
    ctx: egui::Context,
    key: String,
    limits: Limits,
    lobby: Lobby,
    spawn: impl FnOnce(Box<dyn FnOnce() + Send>) -> std::io::Result<()>,
) -> std::io::Result<Receiver<ControlRequest>> {
    serve_with_shutdown(listener, ctx, key, limits, lobby, Arc::new(AtomicBool::new(false)), spawn)
}

fn serve_with_shutdown(
    listener: TcpListener,
    ctx: egui::Context,
    key: String,
    limits: Limits,
    lobby: Lobby,
    stopped: Arc<AtomicBool>,
    spawn: impl FnOnce(Box<dyn FnOnce() + Send>) -> std::io::Result<()>,
) -> std::io::Result<Receiver<ControlRequest>> {
    let (tx, rx) = channel::<ControlRequest>();
    let key: Arc<str> = key.into();
    let guests = Arc::new(Guests { lobby, refusals: hosted::Refusals::default() });
    let unauthenticated = Arc::new(AtomicUsize::new(0));
    let accept = move || {
        for stream in listener.incoming().flatten() {
            if stopped.load(Ordering::Acquire) {
                break;
            }
            let Some(admission) = Admission::enter(&unauthenticated, limits.max_unauthenticated) else {
                log::warn!("control server: too many unauthenticated connections, one closed");
                continue;
            };
            let (tx, ctx, key, guests) = (tx.clone(), ctx.clone(), key.clone(), guests.clone());
            // A thread that cannot start closes this connection only (the guard releases its slot).
            if let Err(e) =
                std::thread::Builder::new().name("control-conn".into()).spawn(move || serve(stream, tx, ctx, &key, limits, admission, &guests))
            {
                log::warn!("control server: no thread for a connection: {e}");
            }
        }
    };
    spawn(Box::new(accept))?;
    Ok(rx)
}

/// The read side of a connection with an optional overall deadline: each read waits only for
/// the time left, so blank lines, bad JSON or a slow drip of bytes cannot extend it.
struct Timed {
    s: TcpStream,
    deadline: Option<Instant>,
}

impl Read for Timed {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if let Some(d) = self.deadline {
            let left = d.checked_duration_since(Instant::now()).filter(|l| !l.is_zero()).ok_or(std::io::ErrorKind::TimedOut)?;
            self.s.set_read_timeout(Some(left))?;
        }
        self.s.read(buf)
    }
}

impl Timed {
    fn set_deadline(&mut self, d: Option<Instant>) {
        self.deadline = d;
        if d.is_none() {
            let _ = self.s.set_read_timeout(None);
        }
    }
}

/// The next line (trimmed), `None` at the end of the stream or after a read error.
fn read_line(r: &mut BufReader<Timed>) -> Option<Result<String, &'static str>> {
    let mut buf = Vec::new();
    let n = r.by_ref().take(MAX_LINE as u64 + 1).read_until(b'\n', &mut buf).ok()?;
    if n == 0 {
        return None;
    }
    if buf.len() > MAX_LINE {
        return Some(Err("line too long"));
    }
    Some(String::from_utf8(buf).map(|s| s.trim().to_string()).map_err(|_| "not UTF-8"))
}

/// Read and drop the rest of an oversize line, so closing the socket does not reset the
/// connection before the client has read the error. At most 64 MiB, within 2 s.
fn discard_rest_of_line(r: &mut BufReader<Timed>) {
    r.get_mut().set_deadline(Some(Instant::now() + Duration::from_secs(2)));
    let mut left: usize = 64 << 20;
    while left > 0 {
        let (used, done) = match r.fill_buf() {
            Ok([]) | Err(_) => return,
            Ok(b) => match b.iter().position(|&c| c == b'\n') {
                Some(i) => (i + 1, true),
                None => (b.len(), false),
            },
        };
        r.consume(used);
        if done {
            return;
        }
        left = left.saturating_sub(used);
    }
}

/// A request: its id, method and params, and the key it carries (the top-level `key`; `auth`
/// may carry it in its params, while for other methods `params.key` is an ordinary parameter,
/// as in `ui.key {"key": "Enter"}`).
struct Request {
    id: Value,
    method: String,
    params: Value,
    key: Option<String>,
}

/// The next request on the connection; `None` when the connection ends: at the end of the
/// stream, after a read error, or after a line that is too long or isn't JSON (answered first).
fn next_request(reader: &mut BufReader<Timed>, out: &mut TcpStream) -> Option<Request> {
    loop {
        let line = match read_line(reader)? {
            Ok(l) => l,
            Err(e) => {
                let _ = writeln!(out, "{}", json!({"ok": false, "error": e}));
                if e == "line too long" {
                    discard_rest_of_line(reader);
                }
                return None;
            }
        };
        if line.is_empty() {
            continue;
        }
        let msg = match serde_json::from_str::<Value>(&line) {
            Ok(m) => m,
            // Close on a line that isn't JSON: an HTTP request (say, a web page's `fetch` to this
            // port) starts with a request line that never parses, so it can't carry a command in
            // its body, even before the key is checked.
            Err(e) => {
                let _ = writeln!(out, "{}", json!({"ok": false, "error": format!("bad JSON: {e}; closing the connection")}));
                return None;
            }
        };
        let id = msg.get("id").cloned().unwrap_or(Value::Null);
        let method = msg.get("method").and_then(Value::as_str).unwrap_or("").to_string();
        let params = msg.get("params").cloned().unwrap_or(json!({}));
        let key = msg
            .get("key")
            .and_then(Value::as_str)
            .or_else(|| if method == "auth" { params.get("key").and_then(Value::as_str) } else { None })
            .map(str::to_string)
            .or_else(|| if method == "auth" { params.get("token").and_then(Value::as_str).map(str::to_ascii_lowercase) } else { None });
        return Some(Request { id, method, params, key });
    }
}

/// Write reply `v` to request `id`; false when the connection is gone.
fn send(out: &mut TcpStream, id: &Value, mut v: Value) -> bool {
    if let Some(o) = v.as_object_mut() {
        o.insert("id".into(), id.clone());
    }
    writeln!(out, "{v}").is_ok()
}

fn serve(stream: TcpStream, tx: Sender<ControlRequest>, ctx: egui::Context, key: &str, limits: Limits, mut admission: Admission, guests: &Guests) {
    if stream.set_write_timeout(Some(craft::automation::security::IO_TIMEOUT)).is_err() {
        return;
    }
    let Ok(read) = stream.try_clone() else { return };
    let mut out = stream;
    // One overall deadline from accept to the first authorised request; after it, none.
    let mut reader = BufReader::new(Timed { s: read, deadline: Some(Instant::now() + limits.first) });
    let mut authorised = false;
    let mut handshake = None;
    // The key an `auth` request gave this connection.
    let mut conn_key: Option<String> = None;
    while let Some(req) = next_request(&mut reader, &mut out) {
        // Keep the shared challenge handshake for owner clients; invites retain their explicit key.
        if !authorised && (handshake.is_some() || req.method == "auth.challenge") {
            let handshake = handshake.get_or_insert_with(craft::automation::security::ServerHandshake::new);
            let line = json!({"id": req.id, "method": req.method, "params": req.params}).to_string();
            let (mut reply, step) = handshake.reply(&line, key);
            if step == craft::automation::security::AuthStep::Authenticated {
                authorised = true;
                conn_key = Some(key.to_string());
                admission.release();
                reader.get_mut().set_deadline(None);
                reply["result"]["as"] = json!("window");
            }
            if !send(&mut out, &req.id, reply) || step == craft::automation::security::AuthStep::Rejected {
                break;
            }
            continue;
        }
        // Checked on every request.
        let k = req.key.clone().or_else(|| conn_key.clone()).unwrap_or_default();
        if !keys_match(&k, key) {
            // The key of an invite to the shared document, on the connection's first request:
            // its holder's own copy answers them from now on, on this thread.
            if !authorised && let Ok(copy) = guests.lobby.join_with(&k) {
                admission.release();
                reader.get_mut().set_deadline(None);
                serve_copy(&mut reader, &mut out, copy, &k, req, &guests.refusals);
                return;
            }
            std::thread::sleep(guests.refusals.refused());
            let _ = send(&mut out, &req.id, json!({"ok": false, "error": "unauthorized"}));
            break;
        }
        if !authorised {
            authorised = true;
            admission.release();
            reader.get_mut().set_deadline(None);
        }
        if req.method == "auth" {
            conn_key = Some(k);
            // The window's key: whoever holds it acts as the person, in the window.
            if !send(&mut out, &req.id, json!({"ok": true, "result": {"as": "window", "authenticated": true}})) {
                break;
            }
            continue;
        }
        let (r, rrx) = ControlRequest::new(req.method, req.params);
        let r = r.with_deadline();
        let waiter = r.dispatch.clone();
        if tx.send(r).is_err() {
            break;
        }
        ctx.request_repaint();
        let reply = rrx.recv_timeout(limits.wait).unwrap_or_else(|_| json!({"ok": false, "error": waiter.give_up()}));
        if !send(&mut out, &req.id, reply) {
            break;
        }
    }
}

/// The rest of a connection whose first request, `first`, carried `key`, an invite's: `copy`,
/// its holder's own copy of the shared document, answers each request ([`hosted::call`];
/// `auth` just says yes). Every request carries that key or none. The connection ends, and the
/// copy leaves the room, when its participant is out of it or sharing stops.
fn serve_copy(reader: &mut BufReader<Timed>, out: &mut TcpStream, mut copy: Replica, key: &str, first: Request, refusals: &hosted::Refusals) {
    let mut next = Some(first);
    while let Some(req) = next.take().or_else(|| next_request(reader, out)) {
        if req.key.as_deref().is_some_and(|k| !keys_match(k, key)) {
            std::thread::sleep(refusals.refused());
            let _ = send(out, &req.id, json!({"ok": false, "error": "unauthorized"}));
            return;
        }
        if let Some(why) = hosted::ended(&copy) {
            let _ = send(out, &req.id, json!({"ok": false, "error": why}));
            return;
        }
        let reply = match req.method.as_str() {
            "auth" => json!({"ok": true, "result": hosted::auth_reply(&copy)}),
            method => match hosted::call(&mut copy, method, &req.params) {
                Ok(v) => json!({"ok": true, "result": v}),
                Err(e) => json!({"ok": false, "error": e}),
            },
        };
        if !send(out, &req.id, reply) {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpStream;
    use wordcraft_doc::{Document, StoryRef};
    use wordcraft_engine::room::{Role, Room};

    const KEY: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    fn boot_with(first: Duration) -> (u16, Receiver<ControlRequest>) {
        boot_in(first, Lobby::default())
    }

    fn boot_in(first: Duration, lobby: Lobby) -> (u16, Receiver<ControlRequest>) {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        (port, serve_on(listener, egui::Context::default(), KEY.to_string(), first, lobby).unwrap())
    }

    fn boot() -> (u16, Receiver<ControlRequest>) {
        boot_with(FIRST_REQUEST)
    }

    /// Answer the next request that reaches the UI with `ok`, and return it.
    fn answer(rx: &Receiver<ControlRequest>) -> ControlRequest {
        let req = rx.recv_timeout(Duration::from_secs(5)).unwrap();
        let _ = req.reply.send(json!({"ok": true, "result": {}}));
        req
    }

    /// One connection, several lines.
    struct Conn(BufReader<TcpStream>, TcpStream);

    impl Conn {
        fn open(port: u16) -> Self {
            let s = TcpStream::connect(("127.0.0.1", port)).unwrap();
            s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            Self(BufReader::new(s.try_clone().unwrap()), s)
        }
        fn send(&mut self, line: &str) {
            writeln!(self.1, "{line}").unwrap();
        }
        fn recv(&mut self) -> Value {
            let mut r = String::new();
            let _ = self.0.read_line(&mut r);
            serde_json::from_str(&r).unwrap_or_default()
        }
        fn call(&mut self, line: &str) -> Value {
            self.send(line);
            self.recv()
        }
        /// The server closed the connection.
        fn closed(&mut self) -> bool {
            let mut r = String::new();
            matches!(self.0.read_line(&mut r), Ok(0))
        }
    }

    #[test]
    fn a_request_without_the_key_is_refused_and_closed() {
        let (port, rx) = boot();
        let mut c = Conn::open(port);
        let r = c.call(r#"{"id":1,"method":"document.inspect"}"#);
        assert_eq!((r["ok"].clone(), r["error"].clone(), r["id"].clone()), (json!(false), json!("unauthorized"), json!(1)));
        assert!(c.closed());
        assert!(rx.try_recv().is_err(), "nothing reached the UI");
    }

    #[test]
    fn a_wrong_key_is_refused_and_closed() {
        let (port, rx) = boot();
        for key in ["nope", &KEY[..63], &format!("{KEY}0"), &KEY.to_uppercase()] {
            let mut c = Conn::open(port);
            assert_eq!(c.call(&format!(r#"{{"id":1,"key":"{key}","method":"document.inspect"}}"#))["error"], "unauthorized", "{key}");
            assert!(c.closed());
        }
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn the_key_on_each_request() {
        let (port, rx) = boot();
        let mut c = Conn::open(port);
        c.send(&format!(r#"{{"id":7,"key":"{KEY}","method":"document.inspect","params":{{"text":true}}}}"#));
        let req = answer(&rx);
        assert_eq!((req.method.as_str(), &req.params), ("document.inspect", &json!({"text": true})));
        let r = c.recv();
        assert_eq!((r["ok"].clone(), r["id"].clone()), (json!(true), json!(7)));
        // Every request needs it: one without the key is refused, also after good ones.
        assert_eq!(c.call(r#"{"id":8,"method":"document.inspect"}"#)["error"], "unauthorized");
        assert!(c.closed());
    }

    #[test]
    fn auth_once_per_connection() {
        let (port, rx) = boot();
        let mut c = Conn::open(port);
        // The window's key reaches the window, and `auth` says so (#74).
        assert_eq!(c.call(&format!(r#"{{"id":1,"method":"auth","key":"{KEY}"}}"#))["result"], json!({"as": "window", "authenticated": true}));
        for id in 2..4 {
            c.send(&format!(r#"{{"id":{id},"method":"document.inspect"}}"#));
            answer(&rx);
            assert_eq!(c.recv()["ok"], true);
        }
        // `params.key` works for `auth` too.
        let mut c = Conn::open(port);
        assert_eq!(c.call(&format!(r#"{{"id":1,"method":"auth","params":{{"key":"{KEY}"}}}}"#))["ok"], true);
        // A wrong key on an authenticated connection is still refused, and closes it.
        assert_eq!(c.call(r#"{"id":2,"key":"nope","method":"document.inspect"}"#)["error"], "unauthorized");
        assert!(c.closed());
        // A failed auth closes the connection.
        let mut c = Conn::open(port);
        assert_eq!(c.call(r#"{"id":1,"method":"auth","key":"nope"}"#)["error"], "unauthorized");
        assert!(c.closed());
    }

    #[test]
    fn params_key_is_only_a_secret_for_auth() {
        let (port, rx) = boot();
        // `params.key` does not authenticate other methods.
        let mut c = Conn::open(port);
        assert_eq!(c.call(&format!(r#"{{"id":1,"method":"document.inspect","params":{{"key":"{KEY}"}}}}"#))["error"], "unauthorized");
        // It is an ordinary parameter for them (`ui.key` presses a key).
        let mut c = Conn::open(port);
        c.send(&format!(r#"{{"id":1,"key":"{KEY}","method":"ui.key","params":{{"key":"Enter"}}}}"#));
        let req = answer(&rx);
        assert_eq!((req.method.as_str(), &req.params), ("ui.key", &json!({"key": "Enter"})));
        assert_eq!(c.recv()["ok"], true);
    }

    #[test]
    fn a_line_over_1_mib_is_refused_and_closed() {
        let (port, rx) = boot();
        let mut c = Conn::open(port);
        let big = format!(r#"{{"id":1,"key":"{KEY}","method":"document.inspect","pad":"{}"}}"#, "x".repeat(MAX_LINE));
        assert_eq!(c.call(&big)["error"], "line too long");
        assert!(c.closed());
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn a_silent_connection_is_closed() {
        let (port, rx) = boot_with(Duration::from_millis(300));
        let mut quiet = Conn::open(port);
        let t0 = Instant::now();
        assert!(quiet.closed());
        assert!(t0.elapsed() < Duration::from_secs(3));
        // After an authorised request the connection may stay idle.
        let mut busy = Conn::open(port);
        assert_eq!(busy.call(&format!(r#"{{"id":1,"method":"auth","key":"{KEY}"}}"#))["ok"], true);
        std::thread::sleep(Duration::from_millis(600));
        busy.send(r#"{"id":2,"method":"document.inspect"}"#);
        answer(&rx);
        assert_eq!(busy.recv()["ok"], true);
    }

    #[test]
    fn the_first_request_limit_is_one_overall_deadline() {
        // Blank lines and bad JSON do not keep a connection without the key open.
        let (port, _rx) = boot_with(Duration::from_millis(300));
        let s = TcpStream::connect(("127.0.0.1", port)).unwrap();
        let mut w = s.try_clone().unwrap();
        let feeder = std::thread::spawn(move || {
            for i in 0..40 {
                if w.write_all(if i % 2 == 0 { b"\n" } else { b"not json\n" }).is_err() {
                    return;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
        });
        let t0 = Instant::now();
        let mut r = BufReader::new(s);
        r.get_ref().set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let mut line = String::new();
        loop {
            line.clear();
            if matches!(r.read_line(&mut line), Ok(0) | Err(_)) {
                break;
            }
            assert!(line.contains("bad JSON"), "{line}");
        }
        let _ = feeder.join();
        assert!(t0.elapsed() < Duration::from_millis(1500), "{:?}", t0.elapsed());
    }

    #[test]
    fn bad_json_closes_the_connection() {
        let (port, rx) = boot();
        let mut c = Conn::open(port);
        assert_eq!(c.call("not json")["ok"], false);
        assert!(c.closed());
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn http_request_cannot_smuggle_a_command() {
        // What a web page's `fetch("http://127.0.0.1:<port>/", {method: "POST", body})` sends,
        // even with the key in the body.
        let (port, rx) = boot();
        let body = format!("\n{{\"key\":\"{KEY}\",\"method\":\"file.saveAs\",\"params\":{{\"path\":\"/tmp/x.docx\"}}}}\n");
        let req = format!("POST / HTTP/1.1\r\nHost: 127.0.0.1:7981\r\nContent-Type: text/plain\r\nContent-Length: {}\r\n\r\n{body}", body.len());
        let mut c = Conn::open(port);
        c.1.write_all(req.as_bytes()).unwrap();
        let _ = c.recv();
        assert!(c.closed());
        assert!(rx.recv_timeout(Duration::from_millis(300)).is_err());
    }

    /// A server whose lobby lets participants into a room for "Hello world", and the key of an
    /// invite for "Agent" with `role`.
    fn boot_shared(role: Role) -> (u16, Receiver<ControlRequest>, std::sync::Arc<Room>, String) {
        let room = Room::new(Document::from_text("Hello world"));
        let key = room.invite("Agent", role).unwrap();
        let lobby = Lobby::default();
        lobby.open(room.clone());
        let (port, rx) = boot_in(FIRST_REQUEST, lobby);
        (port, rx, room, key)
    }

    /// Wait up to 5 s for `f` to hold (the server's threads finish on their own time).
    fn eventually(f: impl Fn() -> bool) -> bool {
        let t0 = Instant::now();
        while t0.elapsed() < Duration::from_secs(5) {
            if f() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        false
    }

    #[test]
    fn an_invite_s_key_gets_a_copy_of_its_own_and_the_window_sees_nothing() {
        let (port, rx, room, key) = boot_shared(Role::Editor);
        let mut c = Conn::open(port);
        let r =
            c.call(&format!(r#"{{"id":1,"key":"{key}","method":"engine.execute","params":{{"command":"text.insert","params":{{"text":"Hi "}}}}}}"#));
        assert_eq!((r["ok"].clone(), r["id"].clone()), (json!(true), json!(1)), "{r}");
        assert_eq!(room.document().1.plain_text(StoryRef::Body), "Hi Hello world");
        // Later requests may leave the key out, or carry it again.
        let r = c.call(r#"{"id":2,"method":"document.inspect","params":{"text":true}}"#);
        assert!(r["result"].to_string().contains("Hi Hello world"), "{r}");
        let r = c.call(&format!(r#"{{"id":3,"key":"{key}","method":"room.participants"}}"#));
        assert_eq!((r["id"].clone(), r["result"]["you"]["name"].clone()), (json!(3), json!("Agent")));
        // The window's methods and files are refused, and the connection stays.
        let r = c.call(r#"{"id":4,"method":"ui.screenshot","params":{"path":"/tmp/x.png"}}"#);
        assert_eq!(r["ok"], false);
        assert!(r["error"].as_str().unwrap().contains("window"), "{r}");
        let r = c.call(r#"{"id":5,"method":"engine.execute","params":{"command":"file.save","params":{"path":"/tmp/x.docx"}}}"#);
        assert_eq!(r["ok"], false);
        // The window's key on this connection is refused, and closes it.
        let r = c.call(&format!(r#"{{"id":6,"key":"{KEY}","method":"document.inspect"}}"#));
        assert_eq!(r["error"], "unauthorized");
        assert!(c.closed());
        assert!(rx.try_recv().is_err(), "nothing reached the window");
        // Its copy left the room with the connection; `auth` with the key joins again.
        assert!(eventually(|| room.participants().is_empty()));
        let mut c = Conn::open(port);
        // `auth` says what the key reaches: a participant's copy, whose (#74).
        let r = c.call(&format!(r#"{{"id":1,"method":"auth","params":{{"key":"{key}"}}}}"#));
        assert_eq!(r["result"], json!({"as": "participant", "name": "Agent", "role": "editor", "remote": false}), "{r}");
        assert_eq!(c.call(r#"{"id":2,"method":"engine.execute","params":{"command":"caret.docEnd"}}"#)["ok"], true);
        assert_eq!(room.participants().len(), 1);
        // The window's key still reaches the window.
        let mut w = Conn::open(port);
        w.send(&format!(r#"{{"id":1,"key":"{KEY}","method":"document.inspect"}}"#));
        answer(&rx);
        assert_eq!(w.recv()["ok"], true);
    }

    /// An agent invited as an owner changes no option, which files agents can use among them, and
    /// never reads the window's key, whatever files agents may use: the settings folder is out of
    /// every agent's reach (#31).
    #[test]
    fn an_owner_s_invite_changes_no_option_and_reads_no_key() {
        let (port, rx, room, key) = boot_shared(Role::Owner);
        room.set_agent_files(wordcraft_engine::agent_files::AgentFiles::All, vec![]);
        let settings = std::env::temp_dir().join(format!("wordcraft-control-settings-{}", std::process::id()));
        std::fs::create_dir_all(&settings).unwrap();
        let key_file = settings.join("control-key.local-7981");
        std::fs::write(&key_file, KEY).unwrap();
        wordcraft_engine::file_access::protect(&settings);
        let mut c = Conn::open(port);
        let r = c.call(&format!(
            r#"{{"id":1,"key":"{key}","method":"engine.execute","params":{{"command":"file.options","params":{{"agentFiles":"all"}}}}}}"#
        ));
        assert_eq!(r["ok"], false);
        assert!(r["error"].as_str().unwrap().contains("set at the window"), "{r}");
        let path = serde_json::to_string(&*key_file.to_string_lossy()).unwrap();
        let r = c.call(&format!(r#"{{"id":2,"method":"engine.execute","params":{{"command":"insert.textFromFile","params":{{"path":{path}}}}}}}"#));
        assert_eq!(r["ok"], false);
        assert!(r["error"].as_str().unwrap().contains("settings folder is out of reach"), "{r}");
        assert!(!room.document().1.plain_text(StoryRef::Body).contains(KEY));
        assert!(rx.try_recv().is_err(), "nothing reached the window");
        let _ = std::fs::remove_dir_all(&settings);
    }

    #[test]
    fn revoking_the_key_or_sharing_no_more_ends_the_connection() {
        let (port, rx, room, key) = boot_shared(Role::Suggester);
        let mut c = Conn::open(port);
        assert_eq!(c.call(&format!(r#"{{"id":1,"method":"auth","key":"{key}"}}"#))["ok"], true);
        assert!(room.revoke(&key));
        let r = c.call(r#"{"id":2,"method":"document.inspect"}"#);
        assert!(r["error"].as_str().unwrap().contains("taken back"), "{r}");
        assert!(c.closed());
        let mut c = Conn::open(port);
        assert_eq!(c.call(&format!(r#"{{"id":1,"method":"auth","key":"{key}"}}"#))["error"], "unauthorized");
        assert!(c.closed());
        // Sharing stops: the connections end, and no key lets anyone in.
        let other = room.invite("Reader", Role::Viewer).unwrap();
        let mut c = Conn::open(port);
        assert_eq!(c.call(&format!(r#"{{"id":1,"method":"auth","key":"{other}"}}"#))["ok"], true);
        room.close();
        let r = c.call(r#"{"id":2,"method":"document.inspect"}"#);
        assert!(r["error"].as_str().unwrap().contains("isn't shared"), "{r}");
        assert!(c.closed());
        let mut c = Conn::open(port);
        assert_eq!(c.call(&format!(r#"{{"id":1,"method":"auth","key":"{other}"}}"#))["error"], "unauthorized");
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn with_nothing_shared_an_invite_s_key_is_any_wrong_key() {
        let (port, rx) = boot();
        let mut c = Conn::open(port);
        assert_eq!(c.call(r#"{"id":1,"key":"0123456789abcdef0123456789abcdef","method":"document.inspect"}"#)["error"], "unauthorized");
        assert!(c.closed());
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn keys_compare_whole() {
        assert!(keys_match(KEY, KEY));
        assert!(!keys_match(KEY, &KEY[..63]));
        assert!(!keys_match(&KEY[..63], KEY));
        assert!(!keys_match(KEY, &KEY.replace('f', "e")));
        assert!(!keys_match("", ""), "an empty key never matches");
    }

    fn temp_dir(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("wordcraft-control-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn the_shared_owner_challenge_authenticates_without_sending_the_token() {
        use craft::automation::security::{ProofRole, handshake_proof, proof_matches};
        let (port, rx) = boot();
        let mut client = Conn::open(port);
        let client_nonce = "a".repeat(64);
        let challenge = client.call(&json!({"id":1,"method":"auth.challenge","params":{"clientNonce":client_nonce}}).to_string());
        let server_nonce = challenge["result"]["serverNonce"].as_str().unwrap();
        let server_proof = challenge["result"]["serverProof"].as_str().unwrap();
        assert!(proof_matches(KEY, ProofRole::Server, &client_nonce, server_nonce, server_proof));
        let proof = handshake_proof(KEY, ProofRole::Client, &client_nonce, server_nonce).unwrap();
        let auth = client.call(&json!({"id":2,"method":"auth","params":{"proof":proof}}).to_string());
        assert_eq!(auth["result"], json!({"authenticated":true,"as":"window"}));
        client.send(r#"{"id":3,"method":"document.inspect"}"#);
        answer(&rx);
        assert_eq!(client.recv()["ok"], true);
    }

    #[test]
    fn token_startup_keeps_legacy_invites_and_cleans_up_its_own_file() {
        let dir = temp_dir("life");
        let options = ControlOptions::default();
        let taken = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = taken.local_addr().unwrap().port();
        assert!(start(&options, port, egui::Context::default(), Some(&dir), Lobby::default()).is_none());
        assert!(!dir.exists());
        drop(taken);
        let (rx, control) = start(&options, 0, egui::Context::default(), Some(&dir), Lobby::default()).unwrap();
        let path = control.created.clone().unwrap();
        let token = std::fs::read_to_string(&path).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        }
        let mut client = Conn::open(control.addr.port());
        let auth = client.call(&format!(r#"{{"id":1,"method":"auth","params":{{"token":"{}"}}}}"#, token.trim().to_ascii_uppercase()));
        assert_eq!(auth["result"]["authenticated"], true);
        assert_eq!(auth["result"]["as"], "window");
        client.send(r#"{"id":2,"method":"document.inspect"}"#);
        answer(&rx);
        assert_eq!(client.recv()["ok"], true);
        control.shut_down();
        assert!(!path.exists());
        let supplied = dir.join("supplied");
        let options = ControlOptions { token_file: Some(supplied.clone()), ..options };
        let (_, control) = start(&options, 0, egui::Context::default(), Some(&dir), Lobby::default()).unwrap();
        assert!(control.created.is_none());
        control.shut_down();
        assert!(supplied.exists());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn an_accept_thread_spawn_failure_returns_the_port() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let addr = listener.local_addr().unwrap();
        let result = serve_with_spawner(listener, egui::Context::default(), KEY.to_string(), small(150, 8), Lobby::default(), |accept| {
            drop(accept);
            Err(std::io::Error::other("injected accept thread spawn failure"))
        });
        assert!(result.is_err());
        assert!(TcpListener::bind(addr).is_ok());
    }

    #[test]
    fn a_complete_json_request_at_eof_can_reach_the_ui() {
        // This is why a bridge write failure before the newline is outcome-unknown.
        let (port, rx) = boot();
        let mut c = Conn::open(port);
        let body = json!({"id": 1, "key": KEY, "method": "engine.execute", "params": {"command": "text.insert", "params": {"text": "once"}}});
        c.1.write_all(body.to_string().as_bytes()).unwrap();
        c.1.shutdown(std::net::Shutdown::Write).unwrap();
        let req = answer(&rx);
        assert_eq!(req.params["params"]["text"], "once");
        assert_eq!(c.recv()["ok"], true);
        assert!(c.closed());
        assert!(rx.try_recv().is_err());
    }

    fn boot_limits(limits: Limits) -> (u16, Receiver<ControlRequest>) {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        (port, serve_with(listener, egui::Context::default(), KEY.to_string(), limits, Lobby::default()).unwrap())
    }

    fn small(wait_ms: u64, max_unauthenticated: usize) -> Limits {
        Limits { first: FIRST_REQUEST, wait: Duration::from_millis(wait_ms), max_unauthenticated }
    }

    #[test]
    fn a_request_that_timed_out_in_the_queue_never_runs() {
        let (port, rx) = boot_limits(small(150, 8));
        let mut c = Conn::open(port);
        let r = c.call(&format!(r#"{{"id":1,"key":"{KEY}","method":"engine.execute","params":{{"command":"text.insert"}}}}"#));
        assert_eq!(r["ok"], false);
        assert!(r["error"].as_str().unwrap_or("").starts_with("timeout: not run"), "{r}");
        // The UI gets to it late: it must not run it.
        let req = rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(!req.dispatch.start(), "a cancelled request was started");
    }

    #[test]
    fn a_request_that_started_before_the_timeout_reports_an_unknown_outcome() {
        let (port, rx) = boot_limits(small(150, 8));
        let mut c = Conn::open(port);
        c.send(&format!(r#"{{"id":1,"key":"{KEY}","method":"engine.execute","params":{{"command":"text.insert"}}}}"#));
        let req = rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(req.dispatch.start());
        let r = c.recv();
        assert!(r["error"].as_str().unwrap_or("").contains("may still apply"), "{r}");
    }

    #[test]
    fn unauthenticated_connections_are_limited() {
        let (port, rx) = boot_limits(small(5_000, 2));
        let mut idle = [Conn::open(port), Conn::open(port)];
        // Give the server time to count both.
        std::thread::sleep(Duration::from_millis(200));
        assert!(Conn::open(port).closed(), "the third idle connection was admitted");
        // One authenticates: its slot is free again.
        assert_eq!(idle[0].call(&format!(r#"{{"id":1,"method":"auth","key":"{KEY}"}}"#))["ok"], true);
        std::thread::sleep(Duration::from_millis(200));
        let mut again = Conn::open(port);
        assert_eq!(again.call(&format!(r#"{{"id":1,"method":"auth","key":"{KEY}"}}"#))["ok"], true);
        assert!(rx.try_recv().is_err());
    }

    /// An agent that joined with an invite's key is no longer waiting to authenticate: agents
    /// connected to a shared document never use up the slots the window's key needs.
    #[test]
    fn an_invite_s_key_frees_its_unauthenticated_slot() {
        let room = Room::new(Document::from_text("Hello world"));
        let invite = room.invite("Agent", Role::Viewer).unwrap();
        let lobby = Lobby::default();
        lobby.open(room.clone());
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let rx = serve_with(listener, egui::Context::default(), KEY.to_string(), small(5_000, 2), lobby).unwrap();
        let mut agents = [Conn::open(port), Conn::open(port)];
        for agent in &mut agents {
            assert_eq!(agent.call(&format!(r#"{{"id":1,"method":"auth","key":"{invite}"}}"#))["ok"], true);
        }
        std::thread::sleep(Duration::from_millis(200));
        let mut window = Conn::open(port);
        assert_eq!(window.call(&format!(r#"{{"id":1,"method":"auth","key":"{KEY}"}}"#))["ok"], true, "the window's key got in");
        assert!(rx.try_recv().is_err());
    }
}
