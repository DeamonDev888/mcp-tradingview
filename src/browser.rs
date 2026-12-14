use std::fs;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use chrono::Utc;
use rand::RngCore;
use serde_json::{Value, json};

use crate::cdp::CdpSession;
use crate::config::Config;
use crate::error::{ErrorCode, TvError, TvResult};
use crate::symbols::{Timeframe, resolve_symbol};

/// Polyfill injected into Obscura so TradingView's JS bundles hydrate cleanly.
const OBSCURA_DOM_MATRIX_POLYFILL: &str = r#"
if (typeof DOMMatrix !== 'undefined') {
  const p = DOMMatrix.prototype;
  if (!p.scaleSelf) p.scaleSelf = function(sx=1, sy=sx) { this.a *= sx; this.d *= sy; return this; };
  if (!p.translateSelf) p.translateSelf = function(tx=0, ty=0) { this.e += tx; this.f += ty; return this; };
  if (!p.multiplySelf) p.multiplySelf = function() { return this; };
  if (!p.invertSelf) p.invertSelf = function() { return this; };
  if (!p.rotateSelf) p.rotateSelf = function() { return this; };
  if (!p.transformPoint) p.transformPoint = function(pt) {
    return { x: (pt?.x||0)*this.a + this.e, y: (pt?.y||0)*this.d + this.f, z: 0, w: 1 };
  };
}
"#;

/// Reversible CSS + DOM popup/ad/toast cleaner for TradingView Web inside Obscura.
const TV_CLEAN_POPUPS_JS: &str = r#"
(() => {
  if (!document.getElementById('tv-mcp-clean-style')) {
    const style = document.createElement('style');
    style.id = 'tv-mcp-clean-style';
    style.textContent = `
      [class*="toast-"], [data-role="toast-container"],
      [class*="banner-"], [class*="promo-"],
      iframe[src*="doubleclick"], iframe[src*="googlesyndication"],
      [class*="ad-unit"], [data-name="gopro-dialog"],
      [data-name="cookies-consent"], #onetrust-consent-sdk {
        display: none !important;
        visibility: hidden !important;
        pointer-events: none !important;
      }
    `;
    (document.head || document.documentElement).appendChild(style);
  }
  let dismissed = 0;
  const dismissTexts = ['got it', 'compris', 'dismiss', 'no thanks', 'non merci', 'decline', 'close', 'accept all'];
  for (const btn of document.querySelectorAll('button, [role="button"]')) {
    const txt = (btn.innerText || btn.getAttribute('aria-label') || '').trim().toLowerCase();
    const inDialog = !!btn.closest('[role="dialog"], [data-name$="-dialog"], [class*="modal-"], [class*="popup-"]');
    if (inDialog && dismissTexts.some(t => txt === t || txt.startsWith(t))) {
      try { btn.click(); dismissed++; } catch (_) {}
    }
  }
  return { dismissed };
})()
"#;

const TV_INSPECT_STATE_JS: &str = r#"
(() => {
  const htmlCls = document.documentElement ? document.documentElement.className : '';
  const cwc = window._exposed_chartWidgetCollection;
  let sym = null, res = null, hasChart = false, hasLineSync = false, bars = 0;
  try {
    const ch = cwc?.activeChartWidget?.value?.();
    hasChart = !!ch;
    if (ch) {
      sym = ch.symbolWV ? (typeof ch.symbolWV().value === 'function' ? ch.symbolWV().value() : String(ch.symbolWV())) : null;
      res = ch.resolutionWV ? (typeof ch.resolutionWV().value === 'function' ? ch.resolutionWV().value() : String(ch.resolutionWV())) : null;
      hasLineSync = !!(ch._lineToolsSynchronizer && typeof ch._lineToolsSynchronizer.getDTO === 'function');
      const m = ch.hasModel?.() ? ch.model() : null;
      const mm = m?.m_model || m;
      const series = typeof mm?.mainSeries === 'function' ? mm.mainSeries.call(mm) : mm?.mainSeries;
      const data = typeof series?.data === 'function' ? series.data() : series?._data;
      const items = data?.m_bars?._items || data?.m_bars?._array || [];
      bars = items.length;
    }
  } catch (_) {}
  return {
    url: location.href,
    title: document.title,
    authenticated: !htmlCls.includes('is-not-authenticated') && htmlCls.includes('is-authenticated'),
    viewport: { width: window.innerWidth, height: window.innerHeight },
    canvases: document.querySelectorAll('canvas').length,
    has_cwc: !!cwc,
    has_chart: hasChart,
    has_line_sync: hasLineSync,
    symbol: sym,
    timeframe: res,
    bars_loaded: bars,
  };
})()
"#;

struct RunningObscura {
    child: Child,
    pid: u32,
    ws_url: String,
    cdp: CdpSession,
    started_at: Instant,
    last_used: Instant,
    ready_file: PathBuf,
}

impl RunningObscura {
    fn is_alive(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }

    fn shutdown(mut self) {
        self.cdp.close();
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = fs::remove_file(&self.ready_file);
    }
}

/// 100% Rust Obscura headless browser manager (lazy-start, auto-idle-shutdown, stealth CDP).
pub struct ObscuraManager {
    config: Config,
    inner: Mutex<Option<RunningObscura>>,
}

impl ObscuraManager {
    pub fn new(config: Config) -> Arc<Self> {
        let mgr = Arc::new(Self {
            config,
            inner: Mutex::new(None),
        });
        let weak = Arc::downgrade(&mgr);
        std::thread::spawn(move || {
            loop {
                std::thread::sleep(Duration::from_secs(15));
                let Some(strong) = weak.upgrade() else {
                    break;
                };
                strong.reap_if_idle();
            }
        });
        mgr
    }

    fn reap_if_idle(&self) {
        let idle_limit = self.config.browser_idle_timeout;
        let Ok(mut guard) = self.inner.lock() else {
            return;
        };
        if let Some(ref mut rb) = *guard
            && (!rb.is_alive() || rb.last_used.elapsed() >= idle_limit)
        {
            let reason = if !rb.is_alive() {
                "exited"
            } else {
                "idle timeout"
            };
            tracing::info!(
                pid = rb.pid,
                reason,
                "Shutting down Obscura browser session"
            );
            if let Some(old) = guard.take() {
                old.shutdown();
            }
        }
    }

    pub fn shutdown_now(&self) -> Value {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(old) = guard.take() {
            let pid = old.pid;
            old.shutdown();
            tracing::info!(pid, "Stopped Obscura browser session");
            json!({ "stopped": true, "engine": "obscura", "pid": pid })
        } else {
            json!({ "stopped": false, "engine": "obscura", "note": "Obscura was not running" })
        }
    }

    pub fn status(&self) -> Value {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let installed = self.config.obscura_bin.is_file();
        let Some(ref mut rb) = *guard else {
            return if installed {
                json!({
                    "running": false,
                    "installed": true,
                    "engine": "obscura",
                    "obscura_bin": self.config.obscura_bin.display().to_string(),
                    "idle_timeout_s": self.config.browser_idle_timeout.as_secs(),
                    "note": "Obscura is idle (0 MB RAM). Auto-starts lazily (~50ms) on the first browser/intel tool call.",
                })
            } else {
                json!({
                    "running": false,
                    "installed": false,
                    "engine": "obscura",
                    "obscura_bin": self.config.obscura_bin.display().to_string(),
                    "idle_timeout_s": self.config.browser_idle_timeout.as_secs(),
                    "note": "Optional dependency Obscura is not installed. 36/40 native Rust tools (including drawings & 1920x1080 PNG charts) work without it.",
                    "install_guide": obscura_install_guide(&self.config.obscura_bin),
                })
            };
        };

        if !rb.is_alive() {
            if let Some(dead) = guard.take() {
                dead.shutdown();
            }
            return json!({ "running": false, "engine": "obscura", "note": "Previous Obscura process exited." });
        }

        let page_state = rb.cdp.eval_json(TV_INSPECT_STATE_JS).unwrap_or(Value::Null);
        json!({
            "running": true,
            "engine": "obscura",
            "pid": rb.pid,
            "ws_url": rb.ws_url,
            "uptime_s": rb.started_at.elapsed().as_secs(),
            "idle_s": rb.last_used.elapsed().as_secs(),
            "idle_timeout_s": self.config.browser_idle_timeout.as_secs(),
            "page": page_state,
        })
    }

    fn ensure_running_locked<'a>(
        &self,
        guard: &'a mut Option<RunningObscura>,
        initial_url: Option<&str>,
    ) -> TvResult<&'a mut RunningObscura> {
        let need_spawn = match guard.as_mut() {
            Some(rb) => !rb.is_alive(),
            None => true,
        };
        if need_spawn {
            if let Some(old) = guard.take() {
                old.shutdown();
            }
            let rb = self.spawn_obscura(initial_url)?;
            *guard = Some(rb);
        }
        let rb = guard.as_mut().unwrap();
        rb.last_used = Instant::now();
        Ok(rb)
    }

    pub fn start_or_ensure(&self, initial_url: Option<&str>) -> TvResult<Value> {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let rb = self.ensure_running_locked(&mut guard, initial_url)?;
        let page = rb.cdp.eval_json(TV_INSPECT_STATE_JS).unwrap_or(Value::Null);
        Ok(json!({
            "running": true,
            "engine": "obscura",
            "pid": rb.pid,
            "uptime_s": rb.started_at.elapsed().as_secs(),
            "page": page,
        }))
    }

    pub fn navigate(&self, symbol: &str, timeframe: Option<&str>) -> TvResult<Value> {
        let (full_sym, _, _) = resolve_symbol(symbol, None)?;
        let tf = match timeframe {
            Some(t) if !t.trim().is_empty() => Some(Timeframe::parse(t)?),
            _ => None,
        };
        let url = format!(
            "https://www.tradingview.com/chart/?symbol={}",
            percent_encode_symbol(&full_sym)
        );

        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let rb = self.ensure_running_locked(&mut guard, Some(&url))?;
        ensure_viewport(&mut rb.cdp)?;

        let sym_json =
            serde_json::to_string(&full_sym).unwrap_or_else(|_| "\"NASDAQ:NVDA\"".into());
        let res_json = match tf {
            Some(t) => serde_json::to_string(t.ws_resolution()).unwrap_or_else(|_| "null".into()),
            None => "null".into(),
        };
        let spa_js = format!(
            r#"(() => {{
                const ch = window._exposed_chartWidgetCollection?.activeChartWidget?.value?.();
                if (!ch || typeof ch.setSymbol !== 'function') return {{ spa: false }};
                ch.setSymbol({sym_json});
                const r = {res_json};
                if (r && typeof ch.setResolution === 'function') ch.setResolution(r);
                return {{ spa: true }};
            }})()"#
        );
        let spa_ok = rb
            .cdp
            .eval_json(&spa_js)
            .ok()
            .and_then(|v| v.get("spa").and_then(|b| b.as_bool()))
            .unwrap_or(false);

        if !spa_ok {
            rb.cdp.navigate(&url)?;
            std::thread::sleep(Duration::from_secs(2));
        } else {
            std::thread::sleep(Duration::from_millis(400));
        }

        let _ = rb.cdp.eval_json(TV_CLEAN_POPUPS_JS);
        rb.last_used = Instant::now();
        let page = rb.cdp.eval_json(TV_INSPECT_STATE_JS).unwrap_or(Value::Null);
        Ok(json!({
            "navigated": true,
            "engine": "obscura",
            "requested_symbol": full_sym,
            "requested_timeframe": tf.map(|t| t.canonical()),
            "spa_navigation": spa_ok,
            "page": page,
        }))
    }

    pub fn reload(&self) -> TvResult<Value> {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let Some(ref mut rb) = *guard else {
            return Err(TvError::new(ErrorCode::NoData, "Obscura is not running"));
        };
        rb.cdp
            .send_page("Page.reload", json!({ "ignoreCache": true }))?;
        std::thread::sleep(Duration::from_secs(2));
        let _ = rb.cdp.eval_json(TV_CLEAN_POPUPS_JS);
        rb.last_used = Instant::now();
        let page = rb.cdp.eval_json(TV_INSPECT_STATE_JS).unwrap_or(Value::Null);
        Ok(json!({ "reloaded": true, "engine": "obscura", "page": page }))
    }

    /// Fetch live TradingView Web intelligence using Obscura `--stealth` (100% Rust):
    /// `forecast` (Wall Street 1Y price targets & analyst ratings), `news`, `ideas`, `overview`, `financials`.
    pub fn fetch_tradingview_intel(&self, symbol: &str, section: &str) -> TvResult<Value> {
        let (full_sym, _, _) = resolve_symbol(symbol, None)?;
        let slug = full_sym.replace(':', "-");
        let sec = section.trim().to_ascii_lowercase();
        let path_suffix = match sec.as_str() {
            "forecast" => "forecast/",
            "news" => "news/",
            "ideas" => "ideas/",
            "financials" => "financials-overview/",
            "overview" | "" => "",
            other => {
                return Err(TvError::invalid_param(format!(
                    "Unknown section '{other}'. Use: forecast, news, ideas, financials, overview."
                )));
            }
        };
        let url = format!("https://www.tradingview.com/symbols/{slug}/{path_suffix}");

        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let was_running = guard.as_mut().is_some_and(|rb| rb.is_alive());
        let rb = self.ensure_running_locked(&mut guard, Some(&url))?;
        ensure_viewport(&mut rb.cdp)?;

        // Avoid double-navigating the same URL when Obscura just cold-started onto it
        if was_running {
            rb.cdp.navigate(&url)?;
            std::thread::sleep(Duration::from_millis(1200));
        }
        let clean = rb.cdp.eval_json(TV_CLEAN_POPUPS_JS).unwrap_or(Value::Null);

        let extract_js = match sec.as_str() {
            "forecast" => {
                r#"(() => {
                const txt = (document.body?.innerText || '').replace(/\s+/g, ' ').trim();
                const targetMatch = txt.match(/Price target\s+([\d.,]+)\s*([+-]?[\d.,]+)?\s*([+-]?[\d.,]+%)?/i);
                const analystCount = txt.match(/The\s+(\d+)\s+analysts offering 1-year price forecasts/i);
                const maxMatch = txt.match(/max estimate of\s+([\d.,—-]+)/i);
                const minMatch = txt.match(/min estimate of\s+([\d.,—-]+)/i);
                const ratingCount = txt.match(/Based on\s+(\d+)\s+analysts giving stock ratings/i);
                const ratingLabel = txt.match(/(Strong buy|Buy|Neutral|Sell|Strong sell)/i);
                return {
                    title: document.title,
                    url: location.href,
                    price_target: targetMatch ? targetMatch[1] : null,
                    analysts_price_target_count: analystCount ? Number(analystCount[1]) : null,
                    max_estimate: maxMatch ? maxMatch[1] : null,
                    min_estimate: minMatch ? minMatch[1] : null,
                    analysts_rating_count: ratingCount ? Number(ratingCount[1]) : null,
                    consensus_rating: ratingLabel ? ratingLabel[1] : null,
                    excerpt: txt.slice(0, 1200),
                };
            })()"#
            }
            "news" => {
                r#"(() => {
                const seenHref = new Set();
                const seenTitle = new Set();
                const items = [];
                const genericBadge = /^(news|stocktwits|benzinga|binance news|reuters|bloomberg|seeking alpha|marketwatch|barron's|\d+\s+sources?)$/i;
                for (const a of document.querySelectorAll('a[href*="/news/"]')) {
                    const href = a.getAttribute('href') || '';
                    if (!href.includes(':') || seenHref.has(href)) continue;
                    seenHref.add(href);
                    const card = a.closest('article') || a;
                    const candidates = [
                        card.querySelector('[data-name="news-headline-title"]')?.innerText,
                        card.querySelector('[class*="title-"]')?.innerText,
                        card.querySelector('h3, h2')?.innerText,
                        a.getAttribute('title'),
                        a.getAttribute('aria-label'),
                        a.innerText,
                    ].map(s => (s || '').replace(/\s+/g, ' ').trim())
                     .filter(s => s.length >= 16 && !genericBadge.test(s));
                    let headline = candidates[0] || '';
                    if (!headline) {
                        const slugPart = href.split(':0-')[1];
                        if (slugPart) {
                            headline = slugPart.replace(/\/$/, '').replace(/-/g, ' ');
                        }
                    }
                    if (headline.length < 12) continue;
                    const normKey = headline.toLowerCase();
                    if (seenTitle.has(normKey)) continue;
                    seenTitle.add(normKey);
                    items.push({
                        headline: headline.slice(0, 240),
                        url: href.startsWith('http') ? href : ('https://www.tradingview.com' + href),
                    });
                    if (items.length >= 15) break;
                }
                return { title: document.title, url: location.href, count: items.length, items };
            })()"#
            }
            "ideas" => {
                r#"(() => {
                const seen = new Set();
                const items = [];
                for (const a of document.querySelectorAll('a[href*="/chart/"]')) {
                    const href = a.getAttribute('href') || '';
                    if (seen.has(href)) continue;
                    const text = (a.innerText || '').replace(/\s+/g, ' ').trim();
                    if (text.length < 15) continue;
                    seen.add(href);
                    items.push({
                        title: text.slice(0, 220),
                        url: href.startsWith('http') ? href : ('https://www.tradingview.com' + href),
                    });
                    if (items.length >= 12) break;
                }
                return { title: document.title, url: location.href, count: items.length, items };
            })()"#
            }
            _ => {
                r#"(() => {
                const txt = (document.body?.innerText || '').replace(/\s+/g, ' ').trim();
                return {
                    title: document.title,
                    url: location.href,
                    h1: document.querySelector('h1')?.innerText || null,
                    excerpt: txt.slice(0, 1800),
                };
            })()"#
            }
        };

        let data = rb.cdp.eval_json(extract_js)?;
        rb.last_used = Instant::now();
        Ok(json!({
            "engine": "obscura",
            "symbol": full_sym,
            "section": sec,
            "popups_cleaned": clean,
            "data": data,
        }))
    }

    pub fn capture_screenshot(
        &self,
        url_or_symbol: Option<&str>,
        clean_popups: bool,
        filename: Option<&str>,
    ) -> TvResult<(Vec<u8>, Value)> {
        let target_url = match url_or_symbol.map(str::trim).filter(|s| !s.is_empty()) {
            None => None,
            Some(raw) if raw.contains("://") || raw.starts_with("//") => {
                Some(validate_tradingview_url(raw)?)
            }
            Some(raw) => {
                let (full, _, _) = resolve_symbol(raw, None)?;
                Some(format!(
                    "https://www.tradingview.com/symbols/{}/",
                    full.replace(':', "-")
                ))
            }
        };

        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let was_running = guard.as_mut().is_some_and(|rb| rb.is_alive());
        let rb = self.ensure_running_locked(&mut guard, target_url.as_deref())?;
        ensure_viewport(&mut rb.cdp)?;

        if was_running && let Some(ref u) = target_url {
            rb.cdp.navigate(u)?;
            std::thread::sleep(Duration::from_millis(1600));
        }
        if clean_popups {
            let _ = rb.cdp.eval_json(TV_CLEAN_POPUPS_JS);
            std::thread::sleep(Duration::from_millis(200));
        }

        let page = rb.cdp.eval_json(TV_INSPECT_STATE_JS).unwrap_or(Value::Null);
        let png_bytes = rb.cdp.capture_png()?;
        rb.last_used = Instant::now();

        let _ = fs::create_dir_all(&self.config.chart_dir);
        let safe: String = filename
            .unwrap_or("obscura_page")
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        let ts = Utc::now().format("%Y%m%d_%H%M%S");
        let path = self
            .config
            .chart_dir
            .join(format!("obscura_{safe}_{ts}.png"));
        let saved_path = if fs::write(&path, &png_bytes).is_ok() {
            Some(path.display().to_string())
        } else {
            None
        };

        let meta = json!({
            "engine": "obscura",
            "bytes": png_bytes.len(),
            "saved_path": saved_path,
            "page": page,
        });
        Ok((png_bytes, meta))
    }

    fn spawn_obscura(&self, initial_url: Option<&str>) -> TvResult<RunningObscura> {
        let bin = &self.config.obscura_bin;
        if !bin.is_file() {
            return Err(TvError::new(
                ErrorCode::InternalError,
                format!("Optional dependency Obscura not found at {}", bin.display()),
            )
            .with_hint(obscura_install_guide(bin)));
        }
        let _ = fs::create_dir_all(&self.config.obscura_profile_dir);
        let ready_file = allocate_private_ready_file(&self.config.state_dir)?;

        let mut cmd = Command::new(bin);
        cmd.arg("serve")
            .args(["--host", "127.0.0.1"])
            .args(["--port", "0"])
            .arg("--ready-file")
            .arg(&ready_file)
            .arg("--stealth")
            .arg("--storage-dir")
            .arg(&self.config.obscura_profile_dir);
        if let Some(ref font_dir) = self.config.obscura_font_dir
            && font_dir.is_dir()
        {
            cmd.arg("--font-dir").arg(font_dir);
        }
        cmd.arg("--quiet")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());

        let mut child = cmd
            .spawn()
            .map_err(|e| TvError::upstream(format!("Failed to spawn Obscura: {e}")))?;

        let mut ws_url = None;
        let deadline = Instant::now() + Duration::from_secs(12);
        while Instant::now() < deadline {
            if let Ok(raw) = fs::read_to_string(&ready_file)
                && !raw.trim().is_empty()
                && let Ok(val) = serde_json::from_str::<Value>(raw.trim())
                && let (Some(host), Some(port), Some(path)) = (
                    val.get("host").and_then(|v| v.as_str()),
                    val.get("port").and_then(|v| v.as_u64()),
                    val.get("websocket_path").and_then(|v| v.as_str()),
                )
            {
                ws_url = Some(format!("ws://{host}:{port}{path}"));
                break;
            }
            if let Ok(Some(status)) = child.try_wait() {
                return Err(TvError::upstream(format!(
                    "Obscura exited prematurely with status {status}"
                )));
            }
            std::thread::sleep(Duration::from_millis(50));
        }

        let Some(ws_url) = ws_url else {
            let _ = child.kill();
            let _ = child.wait();
            return Err(TvError::new(
                ErrorCode::UpstreamTimeout,
                "Timed out waiting for Obscura --ready-file",
            ));
        };

        let pid = child.id();
        let mut cdp = CdpSession::connect_new_page(&ws_url, Duration::from_secs(20))?;
        cdp.set_viewport(1920, 1080)?;
        let _ = cdp.add_init_script(OBSCURA_DOM_MATRIX_POLYFILL);

        // Inject TradingView session cookies + dark theme (never logged!)
        if let Some(ref sid) = self.config.session_id {
            let _ = cdp.set_cookie("sessionid", sid, ".tradingview.com", true, true);
        }
        if let Some(ref sign) = self.config.session_id_sign {
            let _ = cdp.set_cookie("sessionid_sign", sign, ".tradingview.com", true, true);
        }
        let _ = cdp.set_cookie("theme", "dark", ".tradingview.com", false, false);
        let _ = cdp.set_cookie("themeName", "dark", ".tradingview.com", false, false);

        if let Some(u) = initial_url {
            let _ = cdp.navigate(u);
            std::thread::sleep(Duration::from_millis(1200));
            let _ = cdp.eval_json(TV_CLEAN_POPUPS_JS);
        }

        tracing::info!(pid, ws_url = %ws_url, "Started lazy Obscura (100% Rust) browser session");
        let now = Instant::now();
        Ok(RunningObscura {
            child,
            pid,
            ws_url,
            cdp,
            started_at: now,
            last_used: now,
            ready_file,
        })
    }
}

fn ensure_viewport(cdp: &mut CdpSession) -> TvResult<()> {
    let w = cdp
        .eval_json("window.innerWidth")
        .ok()
        .and_then(|v| v.as_u64())
        .unwrap_or(0);
    if w != 1920 {
        cdp.set_viewport(1920, 1080)?;
    }
    Ok(())
}

fn percent_encode_symbol(sym: &str) -> String {
    sym.replace(':', "%3A")
        .replace('/', "%2F")
        .replace(' ', "%20")
}

/// Strictly allow only `https://tradingview.com/...` or `https://*.tradingview.com/...` URLs.
/// Rejects HTTP, non-443 ports, userinfo (`@`), local/private hosts, and arbitrary external domains
/// with an explicit non-retryable hint.
fn validate_tradingview_url(raw: &str) -> TvResult<String> {
    const HINT: &str = "Only https://*.tradingview.com URLs or valid TradingView symbols (e.g. NASDAQ:NVDA) are permitted. Do not retry with local, private, or external URLs.";
    let trimmed = raw.trim();
    if trimmed.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err(
            TvError::invalid_param("URL contains invalid whitespace or control characters")
                .with_hint(HINT),
        );
    }
    let Some(rest) = trimmed.strip_prefix("https://") else {
        return Err(TvError::invalid_param(format!(
            "Disallowed URL scheme in '{trimmed}': only https://*.tradingview.com is allowed"
        ))
        .with_hint(HINT));
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    if authority.is_empty() || authority.contains('@') {
        return Err(TvError::invalid_param(format!(
            "Invalid URL authority in '{trimmed}'"
        ))
        .with_hint(HINT));
    }
    let (host_raw, port_opt) = match authority.rsplit_once(':') {
        Some((h, p)) if !h.contains(']') => (h, Some(p)),
        _ => (authority, None),
    };
    if let Some(port) = port_opt
        && port != "443"
    {
        return Err(TvError::invalid_param(format!(
            "Disallowed port '{port}' in URL '{trimmed}': only standard HTTPS (443) is allowed"
        ))
        .with_hint(HINT));
    }
    let host = host_raw.to_ascii_lowercase();
    let valid_chars = host
        .bytes()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'.' || b == b'-');
    let allowed_host = valid_chars
        && !host.starts_with('.')
        && !host.ends_with('.')
        && !host.contains("..")
        && (host == "tradingview.com" || host.ends_with(".tradingview.com"));
    if !allowed_host {
        return Err(TvError::invalid_param(format!(
            "Disallowed host '{host}': only tradingview.com and *.tradingview.com are permitted"
        ))
        .with_hint(HINT));
    }
    Ok(trimmed.to_owned())
}

/// Allocate an unpredictable Obscura `--ready-file` path inside a private `0700` runtime
/// directory under `state_dir/run` so other local users cannot predict or pre-create it.
fn allocate_private_ready_file(state_dir: &Path) -> TvResult<PathBuf> {
    let run_dir = state_dir.join("run");
    fs::create_dir_all(&run_dir).map_err(|e| {
        TvError::new(
            ErrorCode::InternalError,
            format!("Failed to create Obscura runtime dir {}: {e}", run_dir.display()),
        )
    })?;
    #[cfg(unix)]
    {
        let _ = fs::set_permissions(&run_dir, fs::Permissions::from_mode(0o700));
    }
    let mut rnd = [0u8; 16];
    rand::thread_rng().fill_bytes(&mut rnd);
    let mut hex = String::with_capacity(32);
    for b in rnd {
        use std::fmt::Write as _;
        let _ = write!(&mut hex, "{b:02x}");
    }
    Ok(run_dir.join(format!("obscura-{}-{hex}.addr", std::process::id())))
}

pub fn obscura_install_guide(bin: &Path) -> String {
    format!(
        "Obscura (100% Rust stealth headless browser) is optional and only required for tv_obscura_intel and tv_browser_*. \
         Install it from https://github.com/h4ckf0r0day/obscura/releases (place `obscura` + `obscura-worker` in PATH or set OBSCURA_BIN in .env; currently checked: {}). \
         All 36 native Rust tools (unlimited TA, drawings via tv_draw, 1920x1080 PNG charts via tv_chart_render / tv_full_chart_analysis, screeners, backtest, Pine compiler) work without Obscura.",
        bin.display()
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tradingview_url_allowlist_is_strict() {
        assert!(validate_tradingview_url("https://www.tradingview.com/symbols/NASDAQ-NVDA/").is_ok());
        assert!(validate_tradingview_url("https://tradingview.com/chart/").is_ok());
        assert!(validate_tradingview_url("https://fr.tradingview.com:443/markets/").is_ok());

        for bad in [
            "http://www.tradingview.com/chart/",
            "https://example.com/",
            "https://tradingview.com.evil.com/",
            "https://eviltradingview.com/",
            "https://127.0.0.1:3145/health",
            "http://localhost:8080/",
            "https://user@www.tradingview.com/",
            "https://www.tradingview.com:8443/chart/",
            "file:///etc/passwd",
            "javascript:alert(1)",
        ] {
            let err = validate_tradingview_url(bad).unwrap_err();
            let hint = err.hint.as_deref().unwrap_or("");
            assert!(
                hint.contains("Do not retry"),
                "Expected non-retryable hint for '{bad}', got: {hint}"
            );
        }
    }
}
