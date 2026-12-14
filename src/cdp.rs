use std::net::TcpStream;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tungstenite::client::IntoClientRequest;
use tungstenite::stream::MaybeTlsStream;
use tungstenite::{Message, WebSocket};

use crate::error::{ErrorCode, TvError, TvResult};

/// Pure-Rust synchronous Chrome DevTools Protocol (CDP) flat-session client.
/// Works identically with both `obscura serve` and `chrome --headless=new`.
pub struct CdpSession {
    ws: WebSocket<MaybeTlsStream<TcpStream>>,
    next_id: u64,
    pub target_id: String,
    pub session_id: String,
}

impl CdpSession {
    /// Connect to a browser-level CDP WebSocket URL (e.g. `ws://127.0.0.1:PORT/devtools/browser`),
    /// create a fresh page target, and attach in flat-session mode.
    pub fn connect_new_page(ws_url: &str, timeout: Duration) -> TvResult<Self> {
        let req = ws_url
            .into_client_request()
            .map_err(|e| TvError::upstream(format!("Invalid CDP WS URL '{ws_url}': {e}")))?;

        let (mut ws, _) = tungstenite::connect(req)
            .map_err(|e| TvError::upstream(format!("CDP WebSocket connect failed: {e}")))?;

        Self::set_socket_timeout(&mut ws, timeout);

        let mut sess = Self {
            ws,
            next_id: 0,
            target_id: String::new(),
            session_id: String::new(),
        };

        let created = sess.send_browser("Target.createTarget", json!({ "url": "about:blank" }))?;
        let target_id = created
            .get("targetId")
            .and_then(|v| v.as_str())
            .ok_or_else(|| TvError::upstream("CDP Target.createTarget returned no targetId"))?
            .to_owned();

        let attached = sess.send_browser(
            "Target.attachToTarget",
            json!({ "targetId": target_id, "flatten": true }),
        )?;
        let session_id = attached
            .get("sessionId")
            .and_then(|v| v.as_str())
            .ok_or_else(|| TvError::upstream("CDP Target.attachToTarget returned no sessionId"))?
            .to_owned();

        sess.target_id = target_id;
        sess.session_id = session_id;

        // Enable core CDP domains on the attached page session
        let _ = sess.send_page("Page.enable", json!({}));
        let _ = sess.send_page("Runtime.enable", json!({}));
        let _ = sess.send_page("Network.enable", json!({}));

        Ok(sess)
    }

    fn set_socket_timeout(ws: &mut WebSocket<MaybeTlsStream<TcpStream>>, timeout: Duration) {
        match ws.get_mut() {
            MaybeTlsStream::Plain(tcp) => {
                let _ = tcp.set_read_timeout(Some(timeout));
                let _ = tcp.set_write_timeout(Some(Duration::from_secs(10)));
            }
            MaybeTlsStream::Rustls(tls) => {
                let _ = tls.sock.set_read_timeout(Some(timeout));
                let _ = tls.sock.set_write_timeout(Some(Duration::from_secs(10)));
            }
            _ => {}
        }
    }

    pub fn send_browser(&mut self, method: &str, params: Value) -> TvResult<Value> {
        self.send_raw(method, params, None)
    }

    pub fn send_page(&mut self, method: &str, params: Value) -> TvResult<Value> {
        let sid = self.session_id.clone();
        self.send_raw(method, params, Some(&sid))
    }

    fn send_raw(
        &mut self,
        method: &str,
        params: Value,
        session_id: Option<&str>,
    ) -> TvResult<Value> {
        self.next_id += 1;
        let id = self.next_id;

        let mut msg = serde_json::Map::new();
        msg.insert("id".into(), json!(id));
        msg.insert("method".into(), json!(method));
        msg.insert("params".into(), params);
        if let Some(sid) = session_id {
            msg.insert("sessionId".into(), json!(sid));
        }

        self.ws
            .send(Message::Text(Value::Object(msg).to_string()))
            .map_err(|e| TvError::upstream(format!("CDP send '{method}' failed: {e}")))?;

        let deadline = Instant::now() + Duration::from_secs(25);
        while Instant::now() < deadline {
            let incoming = match self.ws.read() {
                Ok(m) => m,
                Err(tungstenite::Error::Io(ref io_e))
                    if io_e.kind() == std::io::ErrorKind::WouldBlock
                        || io_e.kind() == std::io::ErrorKind::TimedOut =>
                {
                    return Err(TvError::new(
                        ErrorCode::UpstreamTimeout,
                        format!("CDP timed out waiting for '{method}'"),
                    ));
                }
                Err(e) => {
                    return Err(TvError::upstream(format!(
                        "CDP read error waiting for '{method}': {e}"
                    )));
                }
            };

            match incoming {
                Message::Text(text) => {
                    let Ok(parsed) = serde_json::from_str::<Value>(&text) else {
                        continue;
                    };
                    if parsed.get("id").and_then(|v| v.as_u64()) == Some(id) {
                        if let Some(err) = parsed.get("error") {
                            let emsg = err
                                .get("message")
                                .and_then(|v| v.as_str())
                                .unwrap_or("Unknown CDP error");
                            let lower = emsg.to_ascii_lowercase();
                            if lower.contains("blocked")
                                || lower.contains("ssrf")
                                || lower.contains("private")
                                || lower.contains("loopback")
                                || lower.contains("local")
                                || lower.contains("forbidden")
                                || lower.contains("not allowed")
                                || lower.contains("disallowed")
                                || lower.contains("invalid url")
                                || lower.contains("unsupported scheme")
                            {
                                return Err(TvError::invalid_param(format!(
                                    "CDP '{method}' rejected target: {emsg}"
                                ))
                                .with_hint(
                                    "The browser refused this address by policy. Do not retry with local, private, or disallowed URLs; pass a valid https://*.tradingview.com URL or symbol.",
                                ));
                            }
                            return Err(TvError::upstream(format!("CDP '{method}' error: {emsg}")));
                        }
                        return Ok(parsed.get("result").cloned().unwrap_or(Value::Null));
                    }
                }
                Message::Ping(payload) => {
                    let _ = self.ws.send(Message::Pong(payload));
                }
                Message::Close(_) => {
                    return Err(TvError::upstream("CDP WebSocket closed by browser"));
                }
                _ => {}
            }
        }

        Err(TvError::new(
            ErrorCode::UpstreamTimeout,
            format!("CDP deadline exceeded for '{method}'"),
        ))
    }

    pub fn set_viewport(&mut self, width: u32, height: u32) -> TvResult<()> {
        let _ = self.send_page(
            "Emulation.setDeviceMetricsOverride",
            json!({
                "width": width,
                "height": height,
                "deviceScaleFactor": 1,
                "mobile": false,
                "screenWidth": width,
                "screenHeight": height,
            }),
        )?;
        let _ = self.send_page(
            "Emulation.setEmulatedMedia",
            json!({
                "features": [{ "name": "prefers-color-scheme", "value": "dark" }]
            }),
        );
        Ok(())
    }

    pub fn set_cookie(
        &mut self,
        name: &str,
        value: &str,
        domain: &str,
        secure: bool,
        http_only: bool,
    ) -> TvResult<()> {
        let _ = self.send_page(
            "Network.setCookie",
            json!({
                "name": name,
                "value": value,
                "domain": domain,
                "path": "/",
                "secure": secure,
                "httpOnly": http_only,
            }),
        )?;
        Ok(())
    }

    pub fn add_init_script(&mut self, source: &str) -> TvResult<()> {
        let _ = self.send_page(
            "Page.addScriptToEvaluateOnNewDocument",
            json!({ "source": source }),
        )?;
        Ok(())
    }

    pub fn navigate(&mut self, url: &str) -> TvResult<Value> {
        self.send_page("Page.navigate", json!({ "url": url }))
    }

    pub fn eval_json(&mut self, expression: &str) -> TvResult<Value> {
        let res = self.send_page(
            "Runtime.evaluate",
            json!({
                "expression": expression,
                "returnByValue": true,
                "awaitPromise": true,
            }),
        )?;
        if let Some(exc) = res.get("exceptionDetails") {
            let desc = exc
                .get("exception")
                .and_then(|e| e.get("description"))
                .or_else(|| exc.get("text"))
                .and_then(|v| v.as_str())
                .unwrap_or("JS exception");
            return Err(TvError::upstream(format!("JS evaluation failed: {desc}")));
        }
        Ok(res
            .get("result")
            .and_then(|r| r.get("value"))
            .cloned()
            .unwrap_or(Value::Null))
    }

    pub fn capture_png(&mut self) -> TvResult<Vec<u8>> {
        let res = self.send_page("Page.captureScreenshot", json!({ "format": "png" }))?;
        let b64 = res
            .get("data")
            .and_then(|v| v.as_str())
            .ok_or_else(|| TvError::upstream("Page.captureScreenshot returned no image data"))?;
        decode_base64(b64).map_err(|e| {
            TvError::new(
                ErrorCode::InternalError,
                format!("Base64 PNG decode error: {e}"),
            )
        })
    }

    pub fn close(mut self) {
        let _ = self.ws.close(None);
    }
}

/// Minimal RFC4648 base64 decoder (zero extra crate dependency, `#![forbid(unsafe_code)]`).
fn decode_base64(input: &str) -> Result<Vec<u8>, &'static str> {
    let mut out = Vec::with_capacity(input.len() * 3 / 4);
    let mut buf = 0u32;
    let mut bits = 0u8;
    for b in input.bytes() {
        let val = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            b'=' | b'\n' | b'\r' | b' ' | b'\t' => continue,
            _ => return Err("invalid base64 byte"),
        };
        buf = (buf << 6) | u32::from(val);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((buf >> bits) as u8);
            buf &= (1 << bits) - 1;
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_decode_matches_rfc() {
        assert_eq!(decode_base64("SGVsbG8=").unwrap(), b"Hello");
        assert_eq!(decode_base64("iVBORw0KGgo=").unwrap(), b"\x89PNG\r\n\x1a\n");
    }
}
