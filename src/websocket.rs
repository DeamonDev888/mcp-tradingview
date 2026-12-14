use std::collections::{BTreeMap, HashMap};
use std::net::TcpStream;
use std::sync::Arc;
use std::time::{Duration, Instant};

use rand::Rng;
use serde::Serialize;
use serde_json::{Value, json};
use tungstenite::client::IntoClientRequest;
use tungstenite::http::HeaderValue;
use tungstenite::stream::MaybeTlsStream;
use tungstenite::{Message, WebSocket};

use crate::auth::{AuthManager, BROWSER_UA};
use crate::error::{ErrorCode, TvError, TvResult};
use crate::symbols::Timeframe;

const TV_WS_URL: &str = "wss://data.tradingview.com/socket.io/websocket?from=chart%2F";

#[derive(Debug, Clone, Serialize)]
pub struct Candle {
    pub time: i64,
    pub open: f64,
    pub high: f64,
    pub low: f64,
    pub close: f64,
    pub volume: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct OhlcvResult {
    pub symbol: String,
    pub timeframe: String,
    pub session: String,
    pub description: Option<String>,
    pub exchange: Option<String>,
    pub currency: Option<String>,
    pub asset_type: Option<String>,
    pub bar_count: usize,
    pub candles: Vec<Candle>,
}

#[derive(Debug, Clone, Serialize)]
pub struct QuoteResult {
    pub symbol: String,
    pub status: String,
    pub lp: Option<f64>,
    pub ch: Option<f64>,
    pub chp: Option<f64>,
    pub open: Option<f64>,
    pub high: Option<f64>,
    pub low: Option<f64>,
    pub prev_close: Option<f64>,
    pub bid: Option<f64>,
    pub ask: Option<f64>,
    pub volume: Option<f64>,
    pub market_cap: Option<f64>,
    pub description: Option<String>,
    pub exchange: Option<String>,
    pub currency: Option<String>,
    pub asset_type: Option<String>,
    pub current_session: Option<String>,
    /// Extended-hours (pre/post-market) price, change, and % change directly from TradingView
    pub extended_price: Option<f64>,
    pub extended_change: Option<f64>,
    pub extended_change_pct: Option<f64>,
    pub lp_time: Option<i64>,
}

pub struct TvWebSocketClient {
    auth: Arc<AuthManager>,
}

impl TvWebSocketClient {
    pub fn new(auth: Arc<AuthManager>) -> Self {
        Self { auth }
    }

    fn connect(&self) -> TvResult<WebSocket<MaybeTlsStream<TcpStream>>> {
        let mut req = TV_WS_URL
            .into_client_request()
            .map_err(|e| TvError::upstream(format!("WS request build error: {e}")))?;
        let headers = req.headers_mut();
        headers.insert(
            "Origin",
            HeaderValue::from_static("https://www.tradingview.com"),
        );
        headers.insert("User-Agent", HeaderValue::from_static(BROWSER_UA));

        let (mut ws, _resp) = tungstenite::connect(req)
            .map_err(|e| TvError::upstream(format!("TradingView WebSocket connect failed: {e}")))?;

        // Set socket read/write timeouts on the underlying TCP stream
        match ws.get_mut() {
            MaybeTlsStream::Plain(tcp) => {
                let _ = tcp.set_read_timeout(Some(Duration::from_secs(12)));
                let _ = tcp.set_write_timeout(Some(Duration::from_secs(8)));
            }
            MaybeTlsStream::Rustls(tls) => {
                let _ = tls.sock.set_read_timeout(Some(Duration::from_secs(12)));
                let _ = tls.sock.set_write_timeout(Some(Duration::from_secs(8)));
            }
            _ => {}
        }

        // Send auth token + locale handshake
        let token = self.auth.ws_auth_token();
        send_packet(&mut ws, "set_auth_token", json!([token]))?;
        send_packet(&mut ws, "set_locale", json!(["en", "US"]))?;

        Ok(ws)
    }

    /// Fetch historical OHLCV bars directly from TradingView's real chart WebSocket datafeed.
    pub fn fetch_ohlcv(
        &self,
        full_symbol: &str,
        tf: Timeframe,
        bars: usize,
        extended_hours: bool,
    ) -> TvResult<OhlcvResult> {
        let clamped_bars = bars.clamp(10, 5000);
        let session_mode = if extended_hours {
            "extended"
        } else {
            "regular"
        };
        let mut ws = self.connect()?;

        let cs = format!("cs_{}", random_id(12));
        send_packet(&mut ws, "chart_create_session", json!([cs, ""]))?;

        let sym_spec = format!(
            "={{\"adjustment\":\"splits\",\"session\":\"{session_mode}\",\"symbol\":\"{full_symbol}\"}}"
        );
        send_packet(
            &mut ws,
            "resolve_symbol",
            json!([cs, "sds_sym_1", sym_spec]),
        )?;
        send_packet(
            &mut ws,
            "create_series",
            json!([
                cs,
                "sds_1",
                "s1",
                "sds_sym_1",
                tf.ws_resolution(),
                clamped_bars,
                ""
            ]),
        )?;

        let mut bars_map: BTreeMap<i64, Candle> = BTreeMap::new();
        let mut description: Option<String> = None;
        let mut exchange: Option<String> = None;
        let mut currency: Option<String> = None;
        let mut asset_type: Option<String> = None;
        let mut symbol_err: Option<String> = None;

        let deadline = Instant::now() + Duration::from_secs(18);
        let mut completed = false;

        while Instant::now() < deadline && !completed {
            let msg = match ws.read() {
                Ok(m) => m,
                Err(tungstenite::Error::Io(ref io_err))
                    if io_err.kind() == std::io::ErrorKind::WouldBlock
                        || io_err.kind() == std::io::ErrorKind::TimedOut =>
                {
                    if !bars_map.is_empty() {
                        break;
                    }
                    return Err(TvError::new(
                        ErrorCode::UpstreamTimeout,
                        format!("Timed out waiting for TradingView OHLCV for {full_symbol}"),
                    ));
                }
                Err(e) => {
                    if !bars_map.is_empty() {
                        break;
                    }
                    return Err(TvError::upstream(format!("WebSocket read error: {e}")));
                }
            };

            let Message::Text(text) = msg else {
                continue;
            };

            for frame in parse_frames(&text) {
                if frame.starts_with("~h~") {
                    let _ = ws.send(Message::Text(encode_frame(frame)));
                    continue;
                }
                let Ok(val) = serde_json::from_str::<Value>(frame) else {
                    continue;
                };
                let Some(method) = val.get("m").and_then(|v| v.as_str()) else {
                    continue;
                };
                let params = val.get("p").and_then(|v| v.as_array());

                match method {
                    "symbol_resolved" => {
                        if let Some(meta) = params.and_then(|p| p.get(2)) {
                            description = meta
                                .get("description")
                                .and_then(|v| v.as_str())
                                .map(str::to_owned);
                            exchange = meta
                                .get("exchange")
                                .and_then(|v| v.as_str())
                                .map(str::to_owned);
                            currency = meta
                                .get("currency_code")
                                .and_then(|v| v.as_str())
                                .map(str::to_owned);
                            asset_type =
                                meta.get("type").and_then(|v| v.as_str()).map(str::to_owned);
                        }
                    }
                    "timescale_update" | "du" => {
                        if let Some(series_arr) = params
                            .and_then(|p| p.get(1))
                            .and_then(|obj| obj.get("sds_1"))
                            .and_then(|sds| sds.get("s"))
                            .and_then(|s| s.as_array())
                        {
                            for item in series_arr {
                                if let Some(v) = item.get("v").and_then(|x| x.as_array())
                                    && v.len() >= 5
                                    && let (Some(ts), Some(o), Some(h), Some(l), Some(c)) = (
                                        v[0].as_f64(),
                                        v[1].as_f64(),
                                        v[2].as_f64(),
                                        v[3].as_f64(),
                                        v[4].as_f64(),
                                    )
                                    && o.is_finite()
                                    && h.is_finite()
                                    && l.is_finite()
                                    && c.is_finite()
                                {
                                    let vol = v
                                        .get(5)
                                        .and_then(|x| x.as_f64())
                                        .filter(|x| x.is_finite())
                                        .unwrap_or(0.0);
                                    let t = ts as i64;
                                    bars_map.insert(
                                        t,
                                        Candle {
                                            time: t,
                                            open: o,
                                            high: h,
                                            low: l,
                                            close: c,
                                            volume: vol,
                                        },
                                    );
                                }
                            }
                        }
                    }
                    "series_completed" => {
                        completed = true;
                    }
                    "symbol_error" | "series_error" | "critical_error" => {
                        let detail = params
                            .map(|p| {
                                p.iter()
                                    .filter_map(|x| x.as_str())
                                    .collect::<Vec<_>>()
                                    .join(": ")
                            })
                            .unwrap_or_else(|| method.to_owned());
                        symbol_err = Some(detail);
                        completed = true;
                    }
                    _ => {}
                }
            }
        }

        let _ = ws.close(None);

        if let Some(err_msg) = symbol_err {
            return Err(TvError::symbol_not_found(format!(
                "TradingView rejected '{full_symbol}': {err_msg}"
            )));
        }

        if bars_map.is_empty() {
            return Err(TvError::new(
                ErrorCode::NoData,
                format!(
                    "No OHLCV bars returned by TradingView for {full_symbol} ({})",
                    tf.canonical()
                ),
            ));
        }

        let candles: Vec<Candle> = bars_map.into_values().collect();
        Ok(OhlcvResult {
            symbol: full_symbol.to_owned(),
            timeframe: tf.canonical().to_owned(),
            session: session_mode.to_owned(),
            description,
            exchange,
            currency,
            asset_type,
            bar_count: candles.len(),
            candles,
        })
    }

    /// Fetch live quotes (including bid/ask and pre/post-market extended hours)
    /// directly via TradingView WebSocket `quote_create_session`.
    pub fn fetch_quotes(&self, symbols: &[String]) -> TvResult<Vec<QuoteResult>> {
        if symbols.is_empty() {
            return Err(TvError::invalid_param("At least one symbol is required"));
        }
        let mut ws = self.connect()?;
        let qs = format!("qs_{}", random_id(12));

        send_packet(&mut ws, "quote_create_session", json!([qs]))?;
        send_packet(
            &mut ws,
            "quote_set_fields",
            json!([
                qs,
                "lp",
                "ch",
                "chp",
                "bid",
                "ask",
                "volume",
                "open_price",
                "high_price",
                "low_price",
                "prev_close_price",
                "market_cap_basic",
                "description",
                "exchange",
                "currency_code",
                "type",
                "current_session",
                "rtc",
                "rch",
                "rchp",
                "lp_time"
            ]),
        )?;

        let mut add_params: Vec<Value> = Vec::with_capacity(symbols.len() + 1);
        add_params.push(json!(qs));
        for s in symbols {
            add_params.push(json!(s));
        }
        send_packet(&mut ws, "quote_add_symbols", Value::Array(add_params))?;

        let mut merged: HashMap<String, (String, serde_json::Map<String, Value>)> = HashMap::new();
        let mut completed_count = 0usize;
        let deadline = Instant::now() + Duration::from_secs(10);

        while Instant::now() < deadline && completed_count < symbols.len() {
            let msg = match ws.read() {
                Ok(m) => m,
                Err(_) => break,
            };
            let Message::Text(text) = msg else {
                continue;
            };
            for frame in parse_frames(&text) {
                if frame.starts_with("~h~") {
                    let _ = ws.send(Message::Text(encode_frame(frame)));
                    continue;
                }
                let Ok(val) = serde_json::from_str::<Value>(frame) else {
                    continue;
                };
                let Some(method) = val.get("m").and_then(|v| v.as_str()) else {
                    continue;
                };
                let Some(params) = val.get("p").and_then(|v| v.as_array()) else {
                    continue;
                };
                match method {
                    "qsd" => {
                        if let Some(obj) = params.get(1)
                            && let Some(sym) = obj.get("n").and_then(|x| x.as_str())
                        {
                            let st = obj
                                .get("s")
                                .and_then(|x| x.as_str())
                                .unwrap_or("ok")
                                .to_owned();
                            let entry = merged
                                .entry(sym.to_owned())
                                .or_insert_with(|| (st.clone(), serde_json::Map::new()));
                            entry.0 = st;
                            if let Some(vmap) = obj.get("v").and_then(|x| x.as_object()) {
                                for (k, v) in vmap {
                                    entry.1.insert(k.clone(), v.clone());
                                }
                            }
                        }
                    }
                    "quote_completed" => {
                        completed_count += 1;
                    }
                    _ => {}
                }
            }
        }

        let _ = ws.close(None);

        let out = symbols
            .iter()
            .map(|s| {
                if let Some((status, v)) = merged.get(s) {
                    let f = |k: &str| v.get(k).and_then(|x| x.as_f64()).filter(|x| x.is_finite());
                    let st = |k: &str| v.get(k).and_then(|x| x.as_str()).map(str::to_owned);
                    QuoteResult {
                        symbol: s.clone(),
                        status: status.clone(),
                        lp: f("lp"),
                        ch: f("ch"),
                        chp: f("chp"),
                        open: f("open_price"),
                        high: f("high_price"),
                        low: f("low_price"),
                        prev_close: f("prev_close_price"),
                        bid: f("bid"),
                        ask: f("ask"),
                        volume: f("volume"),
                        market_cap: f("market_cap_basic"),
                        description: st("description"),
                        exchange: st("exchange"),
                        currency: st("currency_code"),
                        asset_type: st("type"),
                        current_session: st("current_session"),
                        extended_price: f("rtc"),
                        extended_change: f("rch"),
                        extended_change_pct: f("rchp"),
                        lp_time: v.get("lp_time").and_then(|x| x.as_i64()),
                    }
                } else {
                    QuoteResult {
                        symbol: s.clone(),
                        status: "not_found".to_owned(),
                        lp: None,
                        ch: None,
                        chp: None,
                        open: None,
                        high: None,
                        low: None,
                        prev_close: None,
                        bid: None,
                        ask: None,
                        volume: None,
                        market_cap: None,
                        description: None,
                        exchange: None,
                        currency: None,
                        asset_type: None,
                        current_session: None,
                        extended_price: None,
                        extended_change: None,
                        extended_change_pct: None,
                        lp_time: None,
                    }
                }
            })
            .collect();

        Ok(out)
    }
}

fn encode_frame(payload: &str) -> String {
    format!("~m~{}~m~{}", payload.len(), payload)
}

fn send_packet(
    ws: &mut WebSocket<MaybeTlsStream<TcpStream>>,
    method: &str,
    params: Value,
) -> TvResult<()> {
    let body = json!({ "m": method, "p": params }).to_string();
    ws.send(Message::Text(encode_frame(&body)))
        .map_err(|e| TvError::upstream(format!("WebSocket send '{method}' failed: {e}")))
}

fn parse_frames(raw: &str) -> Vec<&str> {
    let mut frames = Vec::new();
    let mut rest = raw;
    while let Some(after_prefix) = rest.strip_prefix("~m~") {
        let Some(sep_idx) = after_prefix.find("~m~") else {
            break;
        };
        let len_str = &after_prefix[..sep_idx];
        let Ok(len) = len_str.parse::<usize>() else {
            break;
        };
        let payload_start = sep_idx + 3;
        let payload_rest = &after_prefix[payload_start..];
        // TradingView frame lengths are counted in UTF-16 code units / chars (for ASCII payloads, identical to bytes)
        let byte_end = if len <= payload_rest.len() && payload_rest.is_char_boundary(len) {
            len
        } else {
            payload_rest
                .char_indices()
                .nth(len)
                .map(|(i, _)| i)
                .unwrap_or(payload_rest.len())
        };
        frames.push(&payload_rest[..byte_end]);
        rest = &payload_rest[byte_end..];
    }
    frames
}

fn random_id(len: usize) -> String {
    const CHARS: &[u8] = b"abcdefghijklmnopqrstuvwxyz0123456789";
    let mut rng = rand::thread_rng();
    (0..len)
        .map(|_| CHARS[rng.gen_range(0..CHARS.len())] as char)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_roundtrip_and_multi_frame() {
        let a = r#"{"m":"qsd","p":[]}"#;
        let b = "~h~42";
        let wire = format!("{}{}", encode_frame(a), encode_frame(b));
        let parsed = parse_frames(&wire);
        assert_eq!(parsed, vec![a, b]);
    }
}
