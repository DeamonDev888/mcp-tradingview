use std::collections::{HashMap, VecDeque};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use rand::RngCore;
use serde_json::{Value, json};
use tungstenite::Message;
use tungstenite::client::IntoClientRequest;
use tungstenite::http::HeaderValue;

use crate::auth::BROWSER_UA;
use crate::error::{ErrorCode, TvError, TvResult};

/// Per-connection bidirectional queue between Obscura page JS and a real upstream
/// `wss://*.tradingview.com` WebSocket (workaround for Obscura 0.2.9 issue #1038/#1801).
struct BridgeConn {
    outbound: Mutex<VecDeque<String>>,
    inbound: Mutex<VecDeque<String>>,
    inbound_cv: Condvar,
    closed: AtomicBool,
    close_requested: AtomicBool,
    last_activity: Mutex<Instant>,
}

impl BridgeConn {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            outbound: Mutex::new(VecDeque::new()),
            inbound: Mutex::new(VecDeque::new()),
            inbound_cv: Condvar::new(),
            closed: AtomicBool::new(false),
            close_requested: AtomicBool::new(false),
            last_activity: Mutex::new(Instant::now()),
        })
    }

    fn touch(&self) {
        if let Ok(mut t) = self.last_activity.lock() {
            *t = Instant::now();
        }
    }

    fn push_outbound(&self, msg: String) {
        self.touch();
        if let Ok(mut q) = self.outbound.lock() {
            if q.len() < 512 {
                q.push_back(msg);
            }
        }
    }

    fn push_inbound(&self, msg: String) {
        self.touch();
        if let Ok(mut q) = self.inbound.lock() {
            if q.len() < 1024 {
                q.push_back(msg);
            }
            self.inbound_cv.notify_all();
        }
    }

    fn drain_inbound(&self, wait: Duration) -> (Vec<String>, bool) {
        self.touch();
        let mut q = self.inbound.lock().unwrap_or_else(|e| e.into_inner());
        if q.is_empty() && !self.closed.load(Ordering::Relaxed) && !wait.is_zero() {
            let (guard, _) = self
                .inbound_cv
                .wait_timeout(q, wait)
                .unwrap_or_else(|e| e.into_inner());
            q = guard;
        }
        let msgs: Vec<String> = q.drain(..).collect();
        let closed = self.closed.load(Ordering::Relaxed);
        (msgs, closed)
    }

    fn mark_closed(&self) {
        self.closed.store(true, Ordering::Relaxed);
        self.inbound_cv.notify_all();
    }
}

struct BridgeState {
    token: String,
    cookie_header: Option<String>,
    next_id: AtomicU64,
    conns: Mutex<HashMap<u64, Arc<BridgeConn>>>,
    shutdown: AtomicBool,
}

/// Loopback-only HTTP-to-WebSocket bridge bound to `127.0.0.1:0` with a random per-session token
/// and strict `wss://*.tradingview.com` allowlist.
pub struct ObscuraWsBridge {
    port: u16,
    token: String,
    state: Arc<BridgeState>,
}

impl ObscuraWsBridge {
    pub fn start(cookie_header: Option<String>) -> TvResult<Self> {
        let listener = TcpListener::bind("127.0.0.1:0").map_err(|e| {
            TvError::new(
                ErrorCode::InternalError,
                format!("Failed to bind Obscura WS bridge on 127.0.0.1:0: {e}"),
            )
        })?;
        let port = listener
            .local_addr()
            .map_err(|e| TvError::new(ErrorCode::InternalError, format!("bridge local_addr: {e}")))?
            .port();
        let _ = listener.set_nonblocking(true);

        let mut rnd = [0u8; 16];
        rand::thread_rng().fill_bytes(&mut rnd);
        let mut token = String::with_capacity(32);
        for b in rnd {
            use std::fmt::Write as _;
            let _ = write!(&mut token, "{b:02x}");
        }

        let state = Arc::new(BridgeState {
            token: token.clone(),
            cookie_header,
            next_id: AtomicU64::new(1),
            conns: Mutex::new(HashMap::new()),
            shutdown: AtomicBool::new(false),
        });

        let st = Arc::clone(&state);
        thread::spawn(move || {
            let mut last_gc = Instant::now();
            while !st.shutdown.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let st_conn = Arc::clone(&st);
                        thread::spawn(move || handle_http_client(stream, &st_conn));
                    }
                    Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(10));
                    }
                    Err(_) => {
                        thread::sleep(Duration::from_millis(25));
                    }
                }
                if last_gc.elapsed() > Duration::from_secs(15) {
                    last_gc = Instant::now();
                    gc_stale_conns(&st);
                }
            }
        });

        tracing::debug!(port, "Started local Rust WebSocket bridge for Obscura");
        Ok(Self { port, token, state })
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    pub fn token(&self) -> &str {
        &self.token
    }

    pub fn shutdown(&self) {
        self.state.shutdown.store(true, Ordering::Relaxed);
        if let Ok(mut map) = self.state.conns.lock() {
            for (_, c) in map.drain() {
                c.close_requested.store(true, Ordering::Relaxed);
                c.mark_closed();
            }
        }
    }
}

impl Drop for ObscuraWsBridge {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn gc_stale_conns(st: &BridgeState) {
    if let Ok(mut map) = st.conns.lock() {
        map.retain(|_, c| {
            let idle = c
                .last_activity
                .lock()
                .map(|t| t.elapsed())
                .unwrap_or_default();
            if c.closed.load(Ordering::Relaxed) && idle > Duration::from_secs(20) {
                return false;
            }
            if idle > Duration::from_secs(180) {
                c.close_requested.store(true, Ordering::Relaxed);
                c.mark_closed();
                return false;
            }
            true
        });
    }
}

/// Strictly permit only `wss://tradingview.com/...` and `wss://*.tradingview.com/...`.
pub fn validate_tradingview_ws_url(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    let Some(rest) = trimmed.strip_prefix("wss://") else {
        return Err("Only wss:// TradingView WebSocket URLs are allowed".to_owned());
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    if authority.is_empty() || authority.contains('@') || authority.contains(':') {
        return Err("Invalid WebSocket authority".to_owned());
    }
    let host = authority.to_ascii_lowercase();
    if host == "tradingview.com"
        || (host.ends_with(".tradingview.com")
            && !host.starts_with('.')
            && !host.contains(".."))
    {
        Ok(trimmed.to_owned())
    } else {
        Err(format!("Disallowed WebSocket host '{host}'"))
    }
}

fn spawn_upstream_ws(url: String, cookie: Option<String>, conn: Arc<BridgeConn>) -> Result<(), String> {
    let mut req = url
        .as_str()
        .into_client_request()
        .map_err(|e| format!("invalid ws url: {e}"))?;
    {
        let headers = req.headers_mut();
        headers.insert(
            "Origin",
            HeaderValue::from_static("https://www.tradingview.com"),
        );
        headers.insert("User-Agent", HeaderValue::from_static(BROWSER_UA));
        if let Some(ref c) = cookie
            && let Ok(val) = HeaderValue::from_str(c)
        {
            headers.insert("Cookie", val);
        }
    }

    let (mut ws, _) =
        tungstenite::connect(req).map_err(|e| format!("upstream WS connect failed: {e}"))?;

    // Configure short read timeout so one thread cleanly services both outbound sends and inbound reads
    match ws.get_mut() {
        tungstenite::stream::MaybeTlsStream::Plain(s) => {
            let _ = s.set_read_timeout(Some(Duration::from_millis(20)));
            let _ = s.set_write_timeout(Some(Duration::from_secs(5)));
        }
        tungstenite::stream::MaybeTlsStream::Rustls(tls) => {
            let _ = tls.sock.set_read_timeout(Some(Duration::from_millis(20)));
            let _ = tls.sock.set_write_timeout(Some(Duration::from_secs(5)));
        }
        _ => {}
    }

    thread::spawn(move || {
        loop {
            if conn.close_requested.load(Ordering::Relaxed) {
                let _ = ws.close(None);
                break;
            }

            // Flush all queued outbound messages
            loop {
                let next_msg = conn
                    .outbound
                    .lock()
                    .ok()
                    .and_then(|mut q| q.pop_front());
                let Some(txt) = next_msg else {
                    break;
                };
                if ws.send(Message::Text(txt)).is_err() {
                    conn.mark_closed();
                    return;
                }
            }

            match ws.read() {
                Ok(Message::Text(txt)) => {
                    conn.push_inbound(txt);
                }
                Ok(Message::Binary(bin)) => {
                    if let Ok(txt) = String::from_utf8(bin) {
                        conn.push_inbound(txt);
                    }
                }
                Ok(Message::Ping(p)) => {
                    let _ = ws.send(Message::Pong(p));
                }
                Ok(Message::Close(_)) => {
                    break;
                }
                Ok(_) => {}
                Err(tungstenite::Error::Io(ref e))
                    if matches!(
                        e.kind(),
                        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                    ) =>
                {
                    // Normal short poll tick
                }
                Err(_) => {
                    break;
                }
            }
        }
        conn.mark_closed();
    });

    Ok(())
}

fn handle_http_client(mut stream: TcpStream, st: &BridgeState) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));

    let mut reader = BufReader::new(match stream.try_clone() {
        Ok(s) => s,
        Err(_) => return,
    });

    let mut req_line = String::new();
    if reader.read_line(&mut req_line).unwrap_or(0) == 0 {
        return;
    }
    let parts: Vec<&str> = req_line.split_whitespace().collect();
    if parts.len() < 2 {
        return;
    }
    let method = parts[0];
    let path = parts[1];

    let mut content_len = 0usize;
    let mut origin = String::new();
    let mut provided_token = String::new();

    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).unwrap_or(0) == 0 {
            break;
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            break;
        }
        if let Some((k, v)) = trimmed.split_once(':') {
            let kl = k.trim().to_ascii_lowercase();
            let val = v.trim();
            match kl.as_str() {
                "content-length" => content_len = val.parse().unwrap_or(0).min(2 * 1024 * 1024),
                "origin" => origin = val.to_owned(),
                "x-tv-bridge" => provided_token = val.to_owned(),
                _ => {}
            }
        }
    }

    let allow_origin = if origin.starts_with("https://")
        && (origin == "https://tradingview.com" || origin.ends_with(".tradingview.com"))
    {
        origin.as_str()
    } else {
        "https://www.tradingview.com"
    };

    if method == "OPTIONS" {
        let resp = format!(
            "HTTP/1.1 204 No Content\r\n\
             Access-Control-Allow-Origin: {allow_origin}\r\n\
             Access-Control-Allow-Methods: POST, OPTIONS\r\n\
             Access-Control-Allow-Headers: Content-Type, X-TV-Bridge\r\n\
             Access-Control-Max-Age: 600\r\n\
             Connection: close\r\n\r\n"
        );
        let _ = stream.write_all(resp.as_bytes());
        return;
    }

    if method != "POST" || provided_token != st.token {
        write_json_resp(
            &mut stream,
            403,
            allow_origin,
            &json!({ "ok": false, "error": "forbidden" }),
        );
        return;
    }

    let mut body_bytes = vec![0u8; content_len];
    if content_len > 0 && reader.read_exact(&mut body_bytes).is_err() {
        return;
    }
    let body: Value = serde_json::from_slice(&body_bytes).unwrap_or(Value::Null);

    let (status, payload) = match path {
        "/open" => {
            let raw_url = body.get("url").and_then(Value::as_str).unwrap_or("");
            match validate_tradingview_ws_url(raw_url) {
                Ok(valid_url) => {
                    let conn = BridgeConn::new();
                    match spawn_upstream_ws(valid_url, st.cookie_header.clone(), Arc::clone(&conn))
                    {
                        Ok(()) => {
                            let id = st.next_id.fetch_add(1, Ordering::Relaxed);
                            if let Ok(mut map) = st.conns.lock() {
                                map.insert(id, conn);
                            }
                            (200, json!({ "ok": true, "id": id.to_string() }))
                        }
                        Err(e) => (200, json!({ "ok": false, "error": e })),
                    }
                }
                Err(e) => (403, json!({ "ok": false, "error": e })),
            }
        }
        "/send" => {
            let id = body
                .get("id")
                .and_then(Value::as_str)
                .and_then(|s| s.parse::<u64>().ok())
                .unwrap_or(0);
            let conn = st.conns.lock().ok().and_then(|m| m.get(&id).cloned());
            if let Some(c) = conn {
                if let Some(arr) = body.get("msgs").and_then(Value::as_array) {
                    for item in arr {
                        if let Some(s) = item.as_str() {
                            c.push_outbound(s.to_owned());
                        }
                    }
                } else if let Some(data) = body.get("data").and_then(Value::as_str) {
                    c.push_outbound(data.to_owned());
                }
                (200, json!({ "ok": true }))
            } else {
                (200, json!({ "ok": false, "error": "unknown connection" }))
            }
        }
        "/poll" => {
            let id = body
                .get("id")
                .and_then(Value::as_str)
                .and_then(|s| s.parse::<u64>().ok())
                .unwrap_or(0);
            let conn = st.conns.lock().ok().and_then(|m| m.get(&id).cloned());
            if let Some(c) = conn {
                let (msgs, closed) = c.drain_inbound(Duration::from_millis(60));
                if closed && msgs.is_empty()
                    && let Ok(mut m) = st.conns.lock()
                {
                    m.remove(&id);
                }
                (200, json!({ "ok": true, "msgs": msgs, "closed": closed }))
            } else {
                (200, json!({ "ok": true, "msgs": [], "closed": true }))
            }
        }
        "/close" => {
            let id = body
                .get("id")
                .and_then(Value::as_str)
                .and_then(|s| s.parse::<u64>().ok())
                .unwrap_or(0);
            if let Ok(mut m) = st.conns.lock()
                && let Some(c) = m.remove(&id)
            {
                c.close_requested.store(true, Ordering::Relaxed);
                c.mark_closed();
            }
            (200, json!({ "ok": true }))
        }
        _ => (404, json!({ "ok": false, "error": "not found" })),
    };

    write_json_resp(&mut stream, status, allow_origin, &payload);
}

fn write_json_resp(stream: &mut TcpStream, status: u16, allow_origin: &str, body: &Value) {
    let reason = match status {
        200 => "OK",
        403 => "Forbidden",
        404 => "Not Found",
        _ => "Error",
    };
    let raw = serde_json::to_vec(body).unwrap_or_else(|_| b"{}".to_vec());
    let hdr = format!(
        "HTTP/1.1 {status} {reason}\r\n\
         Content-Type: application/json\r\n\
         Content-Length: {}\r\n\
         Access-Control-Allow-Origin: {allow_origin}\r\n\
         Access-Control-Allow-Headers: Content-Type, X-TV-Bridge\r\n\
         Connection: close\r\n\r\n",
        raw.len()
    );
    let _ = stream.write_all(hdr.as_bytes());
    let _ = stream.write_all(&raw);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ws_bridge_allowlist_is_strict() {
        assert!(validate_tradingview_ws_url("wss://data.tradingview.com/socket.io/websocket").is_ok());
        assert!(validate_tradingview_ws_url("wss://prodata.tradingview.com/socket.io/websocket").is_ok());
        assert!(validate_tradingview_ws_url("wss://pushstream.tradingview.com/message-pipe-ws/public").is_ok());
        assert!(validate_tradingview_ws_url("ws://data.tradingview.com/socket.io/websocket").is_err());
        assert!(validate_tradingview_ws_url("wss://evil.com/ws").is_err());
        assert!(validate_tradingview_ws_url("wss://tradingview.com.evil.com/ws").is_err());
        assert!(validate_tradingview_ws_url("wss://127.0.0.1:3145/ws").is_err());
    }
}
