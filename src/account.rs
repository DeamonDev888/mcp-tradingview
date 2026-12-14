use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use reqwest::blocking::{Client, multipart};
use serde_json::{Value, json};

use crate::auth::{AuthManager, BROWSER_UA};
use crate::error::{ErrorCode, TvError, TvResult};

pub struct AccountClient {
    http: Client,
    auth: Arc<AuthManager>,
    pine_dir: PathBuf,
    watchlists_cache: Mutex<Option<(Instant, Value)>>,
}

impl AccountClient {
    pub fn new(http: Client, auth: Arc<AuthManager>, pine_dir: PathBuf) -> Self {
        Self {
            http,
            auth,
            pine_dir,
            watchlists_cache: Mutex::new(None),
        }
    }

    fn invalidate_watchlists_cache(&self) {
        if let Ok(mut g) = self.watchlists_cache.lock() {
            *g = None;
        }
    }

    // ── Official TradingView Pine Script Compiler (`pine-facade`) ───────────

    /// Compile & validate Pine Script v4/v5/v6 source against TradingView's
    /// official `https://pine-facade.tradingview.com/pine-facade/translate_light` compiler.
    pub fn validate_pine(&self, source: &str) -> TvResult<Value> {
        let src = source.trim();
        if src.is_empty() {
            return Err(TvError::invalid_param("Pine Script source cannot be empty"));
        }

        let form = multipart::Form::new().text("source", src.to_owned());
        let mut req = self
            .http
            .post("https://pine-facade.tradingview.com/pine-facade/translate_light?user_name=guest&v=3")
            .header("User-Agent", BROWSER_UA)
            .header("Origin", "https://www.tradingview.com")
            .header("Referer", "https://www.tradingview.com/")
            .multipart(form);

        if let Some(cookie) = self.auth.cookie_header() {
            req = req.header("Cookie", cookie);
        }

        let resp = req
            .send()
            .map_err(|e| TvError::upstream(format!("Pine compiler request failed: {e}")))?;

        let status = resp.status();
        let body = resp.text().map_err(|e| {
            TvError::upstream(format!("Failed reading Pine compiler response: {e}"))
        })?;

        let parsed: Value = serde_json::from_str(&body).map_err(|e| {
            TvError::upstream(format!(
                "Pine compiler returned non-JSON (HTTP {}): {e}",
                status.as_u16()
            ))
        })?;

        let success = parsed
            .get("success")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let reason = parsed.get("reason").and_then(|v| v.as_str());
        let errors = parsed.get("result").and_then(|r| r.get("errors")).cloned();
        let meta = parsed
            .get("result")
            .and_then(|r| r.get("metaInfo"))
            .map(|m| {
                json!({
                    "description": m.get("description"),
                    "shortDescription": m.get("shortDescription"),
                    "is_price_study": m.get("is_price_study"),
                    "pine_version": m.get("pine").and_then(|p| p.get("version")),
                    "plots_count": m.get("plots").and_then(|p| p.as_array()).map(|a| a.len()),
                    "inputs_count": m.get("inputs").and_then(|p| p.as_array()).map(|a| a.len()),
                })
            });

        Ok(json!({
            "success": success,
            "reason": reason,
            "errors": errors,
            "meta": meta,
            "warnings": parsed.get("result").and_then(|r| r.get("warnings")),
        }))
    }

    // ── Local Pine Script Templates (`pine-scripts/*.pine`) ─────────────────

    pub fn list_pine_templates(&self) -> TvResult<Value> {
        let mut items = Vec::new();
        if let Ok(entries) = fs::read_dir(&self.pine_dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.extension().and_then(|e| e.to_str()) == Some("pine")
                    && let Some(stem) = path.file_stem().and_then(|s| s.to_str())
                {
                    let size = entry.metadata().map(|m| m.len()).unwrap_or(0);
                    let first_line = fs::read_to_string(&path).ok().and_then(|s| {
                        s.lines()
                            .find(|l| l.contains("indicator(") || l.contains("strategy("))
                            .map(str::to_owned)
                    });
                    items.push(json!({
                        "name": stem,
                        "file": path.display().to_string(),
                        "bytes": size,
                        "declaration": first_line,
                    }));
                }
            }
        }
        items.sort_by(|a, b| {
            a.get("name")
                .and_then(|v| v.as_str())
                .cmp(&b.get("name").and_then(|v| v.as_str()))
        });
        Ok(json!({
            "directory": self.pine_dir.display().to_string(),
            "count": items.len(),
            "templates": items,
        }))
    }

    pub fn read_pine_template(&self, name: &str) -> TvResult<Value> {
        let path = self.safe_pine_path(name)?;
        let content = fs::read_to_string(&path).map_err(|_| {
            TvError::new(
                ErrorCode::NoData,
                format!("Pine template '{name}' not found"),
            )
        })?;
        Ok(json!({
            "name": name,
            "file": path.display().to_string(),
            "source": content,
        }))
    }

    pub fn save_pine_template(&self, name: &str, source: &str) -> TvResult<Value> {
        if source.trim().is_empty() {
            return Err(TvError::invalid_param("Pine Script source cannot be empty"));
        }
        let path = self.safe_pine_path(name)?;
        fs::create_dir_all(&self.pine_dir)
            .map_err(|e| TvError::new(ErrorCode::InternalError, format!("mkdir failed: {e}")))?;
        fs::write(&path, source)
            .map_err(|e| TvError::new(ErrorCode::InternalError, format!("write failed: {e}")))?;
        Ok(json!({
            "saved": true,
            "name": name,
            "file": path.display().to_string(),
            "bytes": source.len(),
        }))
    }

    fn safe_pine_path(&self, name: &str) -> TvResult<PathBuf> {
        let clean = name.trim().trim_end_matches(".pine");
        if clean.is_empty()
            || !clean
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        {
            return Err(TvError::invalid_param(
                "Template name must contain only letters, digits, '-' or '_'",
            ));
        }
        Ok(self.pine_dir.join(format!("{clean}.pine")))
    }

    // ── TradingView Authenticated Watchlists REST API ───────────────────────

    fn require_cookie(&self) -> TvResult<String> {
        self.auth.cookie_header().ok_or_else(|| {
            TvError::new(
                ErrorCode::AuthRequired,
                "TradingView account Watchlists API requires optional TV_SESSION_ID in .env",
            )
            .with_hint(
                "Sign in to https://www.tradingview.com in your browser, copy the `sessionid` and `sessionid_sign` cookies into `.env` as `TV_SESSION_ID` and `TV_SESSION_ID_SIGN`, and restart tradingview-mcp. \
                 For local watchlists without logging in, use `tv_favorites` + `tv_watchlist_scan(source=\"favorites\")`.",
            )
        })
    }

    pub fn list_watchlists(&self) -> TvResult<Value> {
        if let Ok(g) = self.watchlists_cache.lock()
            && let Some((ts, ref cached)) = *g
            && ts.elapsed() < Duration::from_secs(30)
        {
            return Ok(cached.clone());
        }
        let cookie = self.require_cookie()?;
        let resp = self
            .http
            .get("https://www.tradingview.com/api/v1/symbols_list/all/")
            .header("User-Agent", BROWSER_UA)
            .header("Origin", "https://www.tradingview.com")
            .header("Referer", "https://www.tradingview.com/")
            .header("Cookie", cookie)
            .send()
            .map_err(|e| TvError::upstream(format!("Watchlists GET failed: {e}")))?;

        let status = resp.status();
        if status.as_u16() == 401 || status.as_u16() == 403 {
            return Err(TvError::new(
                ErrorCode::AuthRequired,
                "TradingView rejected session cookies for Watchlists API",
            ));
        }
        if !status.is_success() {
            return Err(TvError::upstream(format!(
                "Watchlists API returned HTTP {}",
                status.as_u16()
            )));
        }

        let lists: Value = resp
            .json()
            .map_err(|e| TvError::upstream(format!("Invalid watchlists JSON: {e}")))?;
        let arr = lists.as_array().cloned().unwrap_or_default();
        let summaries: Vec<Value> = arr
            .into_iter()
            .map(|w| {
                let syms = w
                    .get("symbols")
                    .and_then(|s| s.as_array())
                    .map(|a| a.len())
                    .unwrap_or(0);
                json!({
                    "id": w.get("id"),
                    "name": w.get("name"),
                    "type": w.get("type"),
                    "active": w.get("active"),
                    "symbol_count": syms,
                    "symbols": w.get("symbols"),
                })
            })
            .collect();

        let out = json!({
            "count": summaries.len(),
            "watchlists": summaries,
        });
        if let Ok(mut g) = self.watchlists_cache.lock() {
            *g = Some((Instant::now(), out.clone()));
        }
        Ok(out)
    }

    pub fn create_watchlist(&self, name: &str, symbols: &[String]) -> TvResult<Value> {
        let cookie = self.require_cookie()?;
        if name.trim().is_empty() {
            return Err(TvError::invalid_param("Watchlist name cannot be empty"));
        }
        let body = json!({
            "name": name.trim(),
            "symbols": symbols,
        });
        let resp = self
            .http
            .post("https://www.tradingview.com/api/v1/symbols_list/custom/")
            .header("User-Agent", BROWSER_UA)
            .header("Origin", "https://www.tradingview.com")
            .header("Referer", "https://www.tradingview.com/")
            .header("Cookie", cookie)
            .json(&body)
            .send()
            .map_err(|e| TvError::upstream(format!("Create watchlist failed: {e}")))?;

        let status = resp.status();
        let text = resp.text().unwrap_or_default();
        if !status.is_success() {
            return Err(TvError::upstream(format!(
                "Create watchlist failed (HTTP {}): {}",
                status.as_u16(),
                text.chars().take(200).collect::<String>()
            )));
        }
        self.invalidate_watchlists_cache();
        serde_json::from_str(&text)
            .map_err(|e| TvError::upstream(format!("Invalid response JSON: {e}")))
    }

    pub fn append_watchlist_symbols(&self, list_id: &str, symbols: &[String]) -> TvResult<Value> {
        let cookie = self.require_cookie()?;
        if symbols.is_empty() {
            return Err(TvError::invalid_param("Provide at least one symbol to add"));
        }
        let url = format!(
            "https://www.tradingview.com/api/v1/symbols_list/custom/{}/append/",
            list_id.trim()
        );
        let resp = self
            .http
            .post(url)
            .header("User-Agent", BROWSER_UA)
            .header("Origin", "https://www.tradingview.com")
            .header("Referer", "https://www.tradingview.com/")
            .header("Cookie", cookie)
            .json(&symbols)
            .send()
            .map_err(|e| TvError::upstream(format!("Append watchlist symbols failed: {e}")))?;

        let status = resp.status();
        let text = resp.text().unwrap_or_default();
        if !status.is_success() {
            return Err(TvError::upstream(format!(
                "Append watchlist failed (HTTP {}): {}",
                status.as_u16(),
                text.chars().take(200).collect::<String>()
            )));
        }
        self.invalidate_watchlists_cache();
        Ok(serde_json::from_str(&text).unwrap_or_else(|_| json!({ "ok": true, "raw": text })))
    }

    pub fn remove_watchlist_symbols(&self, list_id: &str, symbols: &[String]) -> TvResult<Value> {
        let cookie = self.require_cookie()?;
        if symbols.is_empty() {
            return Err(TvError::invalid_param(
                "Provide at least one symbol to remove",
            ));
        }
        let url = format!(
            "https://www.tradingview.com/api/v1/symbols_list/custom/{}/remove/",
            list_id.trim()
        );
        let resp = self
            .http
            .post(url)
            .header("User-Agent", BROWSER_UA)
            .header("Origin", "https://www.tradingview.com")
            .header("Referer", "https://www.tradingview.com/")
            .header("Cookie", cookie)
            .json(&symbols)
            .send()
            .map_err(|e| TvError::upstream(format!("Remove watchlist symbols failed: {e}")))?;

        let status = resp.status();
        let text = resp.text().unwrap_or_default();
        if !status.is_success() {
            return Err(TvError::upstream(format!(
                "Remove watchlist failed (HTTP {}): {}",
                status.as_u16(),
                text.chars().take(200).collect::<String>()
            )));
        }
        self.invalidate_watchlists_cache();
        Ok(serde_json::from_str(&text).unwrap_or_else(|_| json!({ "ok": true, "raw": text })))
    }

    pub fn delete_watchlist(&self, list_id: &str) -> TvResult<Value> {
        let cookie = self.require_cookie()?;
        let url = format!(
            "https://www.tradingview.com/api/v1/symbols_list/custom/{}/",
            list_id.trim()
        );
        let resp = self
            .http
            .delete(url)
            .header("User-Agent", BROWSER_UA)
            .header("Origin", "https://www.tradingview.com")
            .header("Referer", "https://www.tradingview.com/")
            .header("Cookie", cookie)
            .send()
            .map_err(|e| TvError::upstream(format!("Delete watchlist failed: {e}")))?;

        let status = resp.status();
        if !status.is_success() {
            let text = resp.text().unwrap_or_default();
            return Err(TvError::upstream(format!(
                "Delete watchlist failed (HTTP {}): {}",
                status.as_u16(),
                text.chars().take(200).collect::<String>()
            )));
        }
        self.invalidate_watchlists_cache();
        Ok(json!({ "deleted": true, "id": list_id }))
    }
}
