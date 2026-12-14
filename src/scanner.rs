use std::collections::HashMap;
use std::sync::{Condvar, Mutex};
use std::time::{Duration, Instant};

use rand::Rng;
use reqwest::blocking::Client;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::auth::BROWSER_UA;
use crate::config::Config;
use crate::error::{ErrorCode, TvError, TvResult};

const MAX_CACHE_ENTRIES: usize = 256;

#[derive(Debug, Clone, Deserialize)]
pub struct ScanResponse {
    #[serde(rename = "totalCount", default)]
    pub total_count: usize,
    #[serde(default)]
    pub data: Vec<ScanRow>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ScanRow {
    pub s: String,
    pub d: Vec<Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SymbolSearchItem {
    pub symbol: String,
    pub description: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub exchange: String,
    #[serde(default)]
    pub currency_code: Option<String>,
    #[serde(default)]
    pub provider_id: Option<String>,
    #[serde(default)]
    pub prefix: Option<String>,
}

#[derive(Debug, Clone)]
struct CacheEntry<T> {
    value: T,
    stored_at: Instant,
}

struct GateState {
    inflight: usize,
    last_request: Option<Instant>,
    cooldown_until: Option<Instant>,
}

/// Resilient synchronous client for TradingView HTTP Scanner & Symbol Search APIs.
/// Implements bounded concurrency, pacing, jittered retries, failure cooldown,
/// and 2-tier fresh + stale-while-error caching.
pub struct ScannerClient {
    config: Config,
    http: Client,
    gate: (Mutex<GateState>, Condvar),
    scan_cache: Mutex<HashMap<String, CacheEntry<ScanResponse>>>,
    search_cache: Mutex<HashMap<String, CacheEntry<Vec<SymbolSearchItem>>>>,
}

impl ScannerClient {
    pub fn new(config: Config, http: Client) -> Self {
        Self {
            config,
            http,
            gate: (
                Mutex::new(GateState {
                    inflight: 0,
                    last_request: None,
                    cooldown_until: None,
                }),
                Condvar::new(),
            ),
            scan_cache: Mutex::new(HashMap::new()),
            search_cache: Mutex::new(HashMap::new()),
        }
    }

    /// Execute a TradingView Scanner POST against `https://scanner.tradingview.com/{market}/scan`.
    pub fn scan(&self, market: &str, payload: &Value) -> TvResult<ScanResponse> {
        let mkt = market.trim().to_ascii_lowercase();
        let url = format!("https://scanner.tradingview.com/{mkt}/scan");
        let cache_key = format!("{mkt}:{}", payload);

        // 1. Fresh cache hit
        if let Some(hit) = self.get_cached_scan(&cache_key, self.config.cache_fresh_ttl) {
            return Ok(hit);
        }

        // 2. Check failure cooldown -> serve stale if available
        if self.in_cooldown() {
            if let Some(stale) = self.get_cached_scan(&cache_key, self.config.cache_stale_ttl) {
                tracing::warn!(market = %mkt, "Serving stale scan cache during upstream cooldown");
                return Ok(stale);
            }
            return Err(TvError::new(
                ErrorCode::UpstreamRateLimit,
                "TradingView scanner is in brief failure cooldown after upstream throttling",
            ));
        }

        // 3. Execute with jittered exponential backoff retries
        let retry_delays_ms = [1000u64, 3000u64];
        let mut last_err: Option<TvError> = None;

        for attempt in 0..=retry_delays_ms.len() {
            match self.post_scan_once(&url, payload) {
                Ok(parsed) => {
                    self.put_cached_scan(cache_key, parsed.clone());
                    return Ok(parsed);
                }
                Err(e) => {
                    let retryable = e.code.retryable();
                    last_err = Some(e);
                    if !retryable || attempt == retry_delays_ms.len() {
                        break;
                    }
                    let base = retry_delays_ms[attempt] as f64;
                    let jitter = rand::thread_rng().gen_range(0.8..=1.2);
                    let wait = Duration::from_millis((base * jitter) as u64);
                    tracing::warn!(
                        attempt = attempt + 1,
                        wait_ms = wait.as_millis(),
                        market = %mkt,
                        "Retrying TradingView scanner request"
                    );
                    std::thread::sleep(wait);
                }
            }
        }

        // Retry exhaustion -> set cooldown and fall back to stale cache if present
        self.trigger_cooldown();
        if let Some(stale) = self.get_cached_scan(&cache_key, self.config.cache_stale_ttl) {
            tracing::warn!(market = %mkt, "Serving stale scan cache after retry exhaustion");
            return Ok(stale);
        }
        Err(last_err.unwrap_or_else(|| TvError::upstream("Unknown scanner error")))
    }

    fn post_scan_once(&self, url: &str, payload: &Value) -> TvResult<ScanResponse> {
        let _permit = self.acquire_permit();

        let mut req = self
            .http
            .post(url)
            .header("User-Agent", BROWSER_UA)
            .header("Origin", "https://www.tradingview.com")
            .header("Referer", "https://www.tradingview.com/")
            .header("Accept", "application/json, text/plain, */*")
            .header("Content-Type", "application/json");

        if let Some(cookie) = self.config.cookie_header() {
            req = req.header("Cookie", cookie);
        }

        let resp = req
            .json(payload)
            .send()
            .map_err(|e| TvError::upstream(format!("Scanner HTTP request failed: {e}")))?;

        let status = resp.status();
        if status.as_u16() == 429 {
            return Err(TvError::new(
                ErrorCode::UpstreamRateLimit,
                "TradingView scanner returned HTTP 429 Too Many Requests",
            ));
        }
        if status.is_server_error() {
            return Err(TvError::upstream(format!(
                "TradingView scanner returned HTTP {}",
                status.as_u16()
            )));
        }
        if !status.is_success() {
            let body = resp.text().unwrap_or_default();
            let snippet: String = body.chars().take(240).collect();
            return Err(TvError::new(
                ErrorCode::InvalidParameter,
                format!(
                    "TradingView scanner rejected query (HTTP {}): {snippet}",
                    status.as_u16()
                ),
            ));
        }

        let body = resp
            .text()
            .map_err(|e| TvError::upstream(format!("Failed reading scanner body: {e}")))?;

        // Known TradingView cliff: HTTP 200 with empty body during burst throttling
        if body.trim().is_empty() {
            return Err(TvError::new(
                ErrorCode::UpstreamRateLimit,
                "TradingView scanner returned empty HTTP 200 body (transient burst throttling)",
            ));
        }

        serde_json::from_str::<ScanResponse>(&body).map_err(|e| {
            TvError::upstream(format!("TradingView scanner returned invalid JSON: {e}"))
        })
    }

    /// TradingView Symbol Search v3 API (`symbol-search.tradingview.com/symbol_search/v3/`).
    pub fn symbol_search(
        &self,
        query: &str,
        search_type: Option<&str>,
        exchange: Option<&str>,
        limit: usize,
    ) -> TvResult<Vec<SymbolSearchItem>> {
        let q = query.trim();
        if q.is_empty() {
            return Err(TvError::invalid_param("Search query cannot be empty"));
        }
        let key = format!(
            "{}|{}|{}",
            q.to_ascii_lowercase(),
            search_type.unwrap_or(""),
            exchange.unwrap_or("")
        );

        if let Ok(guard) = self.search_cache.lock()
            && let Some(entry) = guard.get(&key)
            && entry.stored_at.elapsed() < Duration::from_secs(300)
        {
            return Ok(entry.value.iter().take(limit).cloned().collect());
        }

        let mut params: Vec<(&str, String)> = vec![
            ("text", q.to_owned()),
            ("hl", "0".to_owned()),
            ("lang", "en".to_owned()),
            ("domain", "production".to_owned()),
        ];
        if let Some(t) = search_type.filter(|s| !s.trim().is_empty()) {
            params.push(("search_type", t.trim().to_owned()));
        }
        if let Some(ex) = exchange.filter(|s| !s.trim().is_empty()) {
            params.push(("exchange", ex.trim().to_ascii_uppercase()));
        }

        let resp = self
            .http
            .get("https://symbol-search.tradingview.com/symbol_search/v3/")
            .query(&params)
            .header("User-Agent", BROWSER_UA)
            .header("Origin", "https://www.tradingview.com")
            .header("Referer", "https://www.tradingview.com/")
            .header("Accept", "application/json")
            .timeout(Duration::from_secs(8))
            .send()
            .map_err(|e| TvError::upstream(format!("Symbol search request failed: {e}")))?;

        if !resp.status().is_success() {
            return Err(TvError::upstream(format!(
                "Symbol search returned HTTP {}",
                resp.status().as_u16()
            )));
        }

        let raw: Value = resp
            .json()
            .map_err(|e| TvError::upstream(format!("Symbol search JSON error: {e}")))?;

        let arr = raw
            .get("symbols")
            .and_then(|v| v.as_array())
            .or_else(|| raw.as_array())
            .cloned()
            .unwrap_or_default();

        let items: Vec<SymbolSearchItem> = arr
            .into_iter()
            .filter_map(|v| {
                let sym = v.get("symbol")?.as_str()?.to_owned();
                let ex = v
                    .get("prefix")
                    .or_else(|| v.get("exchange"))
                    .and_then(|x| x.as_str())
                    .unwrap_or("")
                    .to_owned();
                let desc = v
                    .get("description")
                    .and_then(|x| x.as_str())
                    .unwrap_or("")
                    .to_owned();
                let kind = v
                    .get("type")
                    .and_then(|x| x.as_str())
                    .unwrap_or("")
                    .to_owned();
                Some(SymbolSearchItem {
                    symbol: sym,
                    description: desc,
                    kind,
                    exchange: ex,
                    currency_code: v
                        .get("currency_code")
                        .and_then(|x| x.as_str())
                        .map(str::to_owned),
                    provider_id: v
                        .get("provider_id")
                        .and_then(|x| x.as_str())
                        .map(str::to_owned),
                    prefix: v.get("prefix").and_then(|x| x.as_str()).map(str::to_owned),
                })
            })
            .collect();

        if let Ok(mut guard) = self.search_cache.lock() {
            if guard.len() >= MAX_CACHE_ENTRIES
                && let Some(oldest_k) = guard
                    .iter()
                    .min_by_key(|(_, e)| e.stored_at)
                    .map(|(k, _)| k.clone())
            {
                guard.remove(&oldest_k);
            }
            guard.insert(
                key,
                CacheEntry {
                    value: items.clone(),
                    stored_at: Instant::now(),
                },
            );
        }

        Ok(items.into_iter().take(limit).collect())
    }

    /// Fetch a single ticker's column values from `{market}/scan`.
    pub fn fetch_ticker_columns(
        &self,
        market: &str,
        full_symbol: &str,
        columns: &[String],
    ) -> TvResult<Option<ScanRow>> {
        let payload = json!({
            "symbols": {
                "tickers": [full_symbol],
                "query": { "types": [] }
            },
            "columns": columns,
            "range": [0, 1]
        });
        let resp = self.scan(market, &payload)?;
        Ok(resp.data.into_iter().next())
    }

    fn get_cached_scan(&self, key: &str, ttl: Duration) -> Option<ScanResponse> {
        let guard = self.scan_cache.lock().ok()?;
        let entry = guard.get(key)?;
        if entry.stored_at.elapsed() <= ttl {
            Some(entry.value.clone())
        } else {
            None
        }
    }

    fn put_cached_scan(&self, key: String, value: ScanResponse) {
        if let Ok(mut guard) = self.scan_cache.lock() {
            if guard.len() >= MAX_CACHE_ENTRIES
                && let Some(oldest_k) = guard
                    .iter()
                    .min_by_key(|(_, e)| e.stored_at)
                    .map(|(k, _)| k.clone())
            {
                guard.remove(&oldest_k);
            }
            guard.insert(
                key,
                CacheEntry {
                    value,
                    stored_at: Instant::now(),
                },
            );
        }
    }

    fn in_cooldown(&self) -> bool {
        self.gate
            .0
            .lock()
            .ok()
            .and_then(|g| g.cooldown_until)
            .is_some_and(|until| Instant::now() < until)
    }

    fn trigger_cooldown(&self) {
        if let Ok(mut g) = self.gate.0.lock() {
            g.cooldown_until = Some(Instant::now() + self.config.failure_cooldown);
        }
    }

    fn acquire_permit(&self) -> PermitGuard<'_> {
        let (lock, cvar) = &self.gate;
        let mut g = lock.lock().unwrap_or_else(|e| e.into_inner());
        while g.inflight >= self.config.max_inflight {
            g = cvar.wait(g).unwrap_or_else(|e| e.into_inner());
        }
        // Enforce min spacing between requests
        if let Some(last) = g.last_request {
            let elapsed = last.elapsed();
            if elapsed < self.config.min_interval {
                let wait = self.config.min_interval - elapsed;
                drop(g);
                std::thread::sleep(wait);
                g = lock.lock().unwrap_or_else(|e| e.into_inner());
                while g.inflight >= self.config.max_inflight {
                    g = cvar.wait(g).unwrap_or_else(|e| e.into_inner());
                }
            }
        }
        g.inflight += 1;
        g.last_request = Some(Instant::now());
        PermitGuard { gate: &self.gate }
    }
}

struct PermitGuard<'a> {
    gate: &'a (Mutex<GateState>, Condvar),
}

impl Drop for PermitGuard<'_> {
    fn drop(&mut self) {
        let (lock, cvar) = self.gate;
        if let Ok(mut g) = lock.lock() {
            g.inflight = g.inflight.saturating_sub(1);
            cvar.notify_one();
        }
    }
}

/// Safe f64 extractor rejecting null and non-finite IEEE-754 floats.
pub fn val_f64(v: Option<&Value>) -> Option<f64> {
    let f = v?.as_f64()?;
    if f.is_finite() { Some(f) } else { None }
}

pub fn val_str(v: Option<&Value>) -> Option<&str> {
    v?.as_str()
}
