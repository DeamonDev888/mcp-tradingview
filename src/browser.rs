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
use crate::drawings::DrawingObject;
use crate::error::{ErrorCode, TvError, TvResult};
use crate::symbols::{Timeframe, resolve_symbol};
use crate::ws_bridge::ObscuraWsBridge;

/// Build the per-session Obscura init script:
/// 1. `DOMMatrix.*Self` polyfill (Obscura #1779) so TradingView chart bundles hydrate cleanly.
/// 2. `BridgedWebSocket` relaying `wss://*.tradingview.com` through our native Rust `tungstenite`
///    loopback bridge (Obscura 0.2.9 #1038/#1801 where page WebSocket is a stub).
/// 3. Crisp DOM overlay for `CanvasRenderingContext2D.fillText` (works around Obscura 0.2.9's
///    scrambled canvas glyph rasterizer so price/date axes & labels render with true anti-aliased fonts).
fn build_obscura_init_js(bridge_port: u16, bridge_token: &str) -> String {
    format!(
        r#"(() => {{
  const BRIDGE = "http://127.0.0.1:{bridge_port}";
  const BRIDGE_TOKEN = "{bridge_token}";

  // 1. DOMMatrix.*Self polyfill
  if (typeof DOMMatrix !== 'undefined') {{
    const p = DOMMatrix.prototype;
    if (!p.scaleSelf) p.scaleSelf = function(sx=1, sy=sx) {{ this.a *= sx; this.d *= sy; return this; }};
    if (!p.translateSelf) p.translateSelf = function(tx=0, ty=0) {{ this.e += tx; this.f += ty; return this; }};
    if (!p.multiplySelf) p.multiplySelf = function() {{ return this; }};
    if (!p.invertSelf) p.invertSelf = function() {{ return this; }};
    if (!p.rotateSelf) p.rotateSelf = function() {{ return this; }};
    if (!p.transformPoint) p.transformPoint = function(pt) {{
      return {{ x: (pt?.x||0)*this.a + this.e, y: (pt?.y||0)*this.d + this.f, z: 0, w: 1 }};
    }};
  }}

  // 2. Real WebSocket bridge for wss://*.tradingview.com
  class BridgedWebSocket extends EventTarget {{
    static CONNECTING = 0; static OPEN = 1; static CLOSING = 2; static CLOSED = 3;
    constructor(url) {{
      super();
      this.url = String(url);
      this.protocol = '';
      this.extensions = '';
      this.bufferedAmount = 0;
      this.binaryType = 'blob';
      this.readyState = 0;
      this.CONNECTING = 0; this.OPEN = 1; this.CLOSING = 2; this.CLOSED = 3;
      this._id = null;
      this._queue = [];
      this._flushing = false;
      this.onopen = null; this.onmessage = null; this.onerror = null; this.onclose = null;
      fetch(BRIDGE + '/open', {{
        method: 'POST',
        headers: {{ 'Content-Type': 'application/json', 'X-TV-Bridge': BRIDGE_TOKEN }},
        body: JSON.stringify({{ url: this.url }})
      }}).then(r => r.json()).then(res => {{
        if (!res || !res.ok) {{
          this.readyState = 3;
          const ev = new Event('error');
          if (this.onerror) try {{ this.onerror(ev); }} catch(_) {{}}
          this.dispatchEvent(ev);
          return;
        }}
        this._id = res.id;
        this.readyState = 1;
        const ev = new Event('open');
        if (this.onopen) try {{ this.onopen(ev); }} catch(_) {{}}
        this.dispatchEvent(ev);
        this._flush();
        this._poll();
      }}).catch(() => {{
        this.readyState = 3;
        const ev = new Event('error');
        if (this.onerror) try {{ this.onerror(ev); }} catch(_) {{}}
        this.dispatchEvent(ev);
      }});
    }}
    send(data) {{
      if (this.readyState === 2 || this.readyState === 3) return;
      this._queue.push(String(data));
      if (this._id && this.readyState === 1) this._flush();
    }}
    _flush() {{
      if (this._flushing || !this._id || this.readyState !== 1 || !this._queue.length) return;
      this._flushing = true;
      const batch = this._queue.splice(0, 128);
      fetch(BRIDGE + '/send', {{
        method: 'POST',
        headers: {{ 'Content-Type': 'application/json', 'X-TV-Bridge': BRIDGE_TOKEN }},
        body: JSON.stringify({{ id: this._id, msgs: batch }})
      }}).catch(() => {{}}).finally(() => {{
        this._flushing = false;
        if (this._queue.length) this._flush();
      }});
    }}
    close(code=1000, reason='') {{
      if (this.readyState === 3) return;
      this.readyState = 3;
      if (this._id) {{
        fetch(BRIDGE + '/close', {{
          method: 'POST',
          headers: {{ 'Content-Type': 'application/json', 'X-TV-Bridge': BRIDGE_TOKEN }},
          body: JSON.stringify({{ id: this._id }})
        }}).catch(() => {{}});
      }}
      const ev = new Event('close'); ev.code = code; ev.reason = reason;
      if (this.onclose) try {{ this.onclose(ev); }} catch(_) {{}}
      this.dispatchEvent(ev);
    }}
    _poll() {{
      if (this.readyState !== 1 || !this._id) return;
      fetch(BRIDGE + '/poll', {{
        method: 'POST',
        headers: {{ 'Content-Type': 'application/json', 'X-TV-Bridge': BRIDGE_TOKEN }},
        body: JSON.stringify({{ id: this._id }})
      }}).then(r => r.json()).then(res => {{
        if (res && Array.isArray(res.msgs) && res.msgs.length) {{
          for (const m of res.msgs) {{
            const ev = new MessageEvent('message', {{ data: m }});
            if (this.onmessage) try {{ this.onmessage(ev); }} catch(_) {{}}
            this.dispatchEvent(ev);
          }}
        }}
        if (res && res.closed) {{
          this.close(1000, '');
        }} else {{
          setTimeout(() => this._poll(), 15);
        }}
      }}).catch(() => setTimeout(() => this._poll(), 150));
    }}
  }}
  window.WebSocket = BridgedWebSocket;
  globalThis.WebSocket = BridgedWebSocket;

  // 3. Crisp DOM Text Overlay for Canvas2D.fillText (fixes Obscura 0.2.9 canvas glyph rasterizer)
  const origGetContext = HTMLCanvasElement.prototype.getContext;
  const patchedCtxs = new WeakSet();
  const trackedCanvases = new Set();

  window.__syncCanvasTextOverlays = function() {{
    let root = document.getElementById('__tv_canvas_text_root');
    if (!root) {{
      root = document.createElement('div');
      root.id = '__tv_canvas_text_root';
      root.style.cssText = 'position:fixed;inset:0;pointer-events:none;z-index:99990;overflow:hidden;';
      if (document.body) document.body.appendChild(root);
    }}
    root.innerHTML = '';
    for (const c of trackedCanvases) {{
      if (!c.isConnected || !c.__tvTextItems || !c.__tvTextItems.length) continue;
      const r = c.getBoundingClientRect();
      if (r.width < 4 || r.height < 4) continue;
      const sx = c.width > 0 ? (r.width / c.width) : 1;
      const sy = c.height > 0 ? (r.height / c.height) : 1;
      const box = document.createElement('div');
      box.style.cssText = `position:fixed;left:${{r.left}}px;top:${{r.top}}px;width:${{r.width}}px;height:${{r.height}}px;overflow:hidden;pointer-events:none;`;
      for (const it of c.__tvTextItems) {{
        const sp = document.createElement('span');
        sp.textContent = it.text;
        let tx = '0%', ty = '-82%';
        if (it.align === 'center') tx = '-50%';
        else if (it.align === 'right' || it.align === 'end') tx = '-100%';
        if (it.baseline === 'top' || it.baseline === 'hanging') ty = '0%';
        else if (it.baseline === 'middle') ty = '-50%';
        else if (it.baseline === 'bottom' || it.baseline === 'ideographic') ty = '-100%';
        const px = it.x * sx;
        const py = it.y * sy;
        sp.style.cssText = `position:absolute;left:${{px}}px;top:${{py}}px;transform:translate(${{tx}},${{ty}});white-space:pre;line-height:1;font:${{it.font}};color:${{it.color}};font-family:-apple-system,BlinkMacSystemFont,'Trebuchet MS',Roboto,Ubuntu,'DejaVu Sans',sans-serif;`;
        box.appendChild(sp);
      }}
      root.appendChild(box);
    }}
    return root.querySelectorAll('span').length;
  }};

  HTMLCanvasElement.prototype.getContext = function(type, ...rest) {{
    const ctx = origGetContext.call(this, type, ...rest);
    if (type === '2d' && ctx && !patchedCtxs.has(ctx)) {{
      patchedCtxs.add(ctx);
      const canvas = this;
      canvas.__tvTextItems = [];
      trackedCanvases.add(canvas);
      const origClear = ctx.clearRect.bind(ctx);
      const origFillRect = ctx.fillRect.bind(ctx);
      const origSave = ctx.save.bind(ctx);
      const origRestore = ctx.restore.bind(ctx);
      const origTranslate = ctx.translate.bind(ctx);
      const origScale = ctx.scale.bind(ctx);
      const origSetTransform = ctx.setTransform ? ctx.setTransform.bind(ctx) : null;
      const origResetTransform = ctx.resetTransform ? ctx.resetTransform.bind(ctx) : null;
      let mat = [1, 1, 0, 0];
      const stack = [];
      ctx.save = function() {{ stack.push([mat[0], mat[1], mat[2], mat[3]]); return origSave(); }};
      ctx.restore = function() {{ if (stack.length) mat = stack.pop(); return origRestore(); }};
      ctx.translate = function(tx, ty) {{ mat[2] += tx * mat[0]; mat[3] += ty * mat[1]; return origTranslate(tx, ty); }};
      ctx.scale = function(sx, sy) {{ mat[0] *= sx; mat[1] *= (sy === undefined ? sx : sy); return origScale(sx, sy); }};
      if (origSetTransform) {{
        ctx.setTransform = function(a, b, c, d, e, f) {{
          if (typeof a === 'object' && a !== null) {{
            mat = [a.a ?? 1, a.d ?? 1, a.e ?? 0, a.f ?? 0];
          }} else {{
            mat = [a, d, e, f];
          }}
          return origSetTransform(a, b, c, d, e, f);
        }};
      }}
      if (origResetTransform) {{
        ctx.resetTransform = function() {{ mat = [1, 1, 0, 0]; return origResetTransform(); }};
      }}
      ctx.clearRect = function(x, y, w, h) {{
        if (w >= canvas.width * 0.5 && h >= canvas.height * 0.5) {{
          canvas.__tvTextItems = [];
        }}
        return origClear(x, y, w, h);
      }};
      ctx.fillRect = function(x, y, w, h) {{
        const aw = w * Math.abs(mat[0]);
        const ah = h * Math.abs(mat[1]);
        if (aw >= canvas.width * 0.8 && ah >= canvas.height * 0.8) {{
          canvas.__tvTextItems = [];
        }}
        return origFillRect(x, y, w, h);
      }};
      ctx.fillText = function(text, x, y) {{
        const s = String(text ?? '');
        if (!s.trim()) return;
        const px = x * mat[0] + mat[2];
        const py = y * mat[1] + mat[3];
        const color = typeof ctx.fillStyle === 'string' ? ctx.fillStyle : '#B2B5BE';
        canvas.__tvTextItems.push({{
          text: s, x: px, y: py,
          font: ctx.font || '12px sans-serif',
          color,
          align: ctx.textAlign || 'left',
          baseline: ctx.textBaseline || 'alphabetic',
        }});
      }};
      ctx.strokeText = function() {{}};
    }}
    return ctx;
  }};
}})();"#
    )
}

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
    ws_bridge: ObscuraWsBridge,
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
        self.ws_bridge.shutdown();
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
                    "https://www.tradingview.com/chart/?symbol={}&theme=dark",
                    percent_encode_symbol(&full)
                ))
            }
        };

        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let was_running = guard.as_mut().is_some_and(|rb| rb.is_alive());
        let rb = self.ensure_running_locked(&mut guard, target_url.as_deref())?;
        ensure_viewport(&mut rb.cdp)?;

        if was_running && let Some(ref u) = target_url {
            rb.cdp.navigate(u)?;
        }
        let is_chart = target_url
            .as_deref()
            .is_some_and(|u| u.contains("/chart/"));
        if is_chart {
            wait_for_chart_ready(&mut rb.cdp, None, Duration::from_secs(10));
        } else {
            std::thread::sleep(Duration::from_millis(1600));
        }
        if clean_popups {
            let _ = rb.cdp.eval_json(TV_CLEAN_POPUPS_JS);
            if is_chart {
                let _ = rb.cdp.eval_json(TV_COLLAPSE_SIDEBAR_JS);
            }
            std::thread::sleep(Duration::from_millis(250));
        }
        let _ = rb.cdp.eval_json("window.__syncCanvasTextOverlays && window.__syncCanvasTextOverlays()");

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
        let ws_bridge = ObscuraWsBridge::start(self.config.cookie_header())?;
        let _ = fs::create_dir_all(&self.config.obscura_profile_dir);
        let ready_file = allocate_private_ready_file(&self.config.state_dir)?;

        let mut cmd = Command::new(bin);
        cmd.arg("serve")
            .args(["--host", "127.0.0.1"])
            .args(["--port", "0"])
            .arg("--ready-file")
            .arg(&ready_file)
            .arg("--stealth")
            .arg("--allow-private-network")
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
        let init_js = build_obscura_init_js(ws_bridge.port(), ws_bridge.token());
        let _ = cdp.add_init_script(&init_js);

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
            if u.contains("/chart/") {
                wait_for_chart_ready(&mut cdp, None, Duration::from_secs(10));
            } else {
                std::thread::sleep(Duration::from_millis(1200));
            }
            let _ = cdp.eval_json(TV_CLEAN_POPUPS_JS);
        }

        tracing::info!(
            pid,
            ws_url = %ws_url,
            bridge_port = ws_bridge.port(),
            "Started lazy Obscura (100% Rust + native WS bridge) browser session"
        );
        let now = Instant::now();
        Ok(RunningObscura {
            child,
            pid,
            ws_url,
            cdp,
            ws_bridge,
            started_at: now,
            last_used: now,
            ready_file,
        })
    }
}

const TV_COLLAPSE_SIDEBAR_JS: &str = r#"
(() => {
  if (!document.getElementById('tv-mcp-chart-clean-style')) {
    const s = document.createElement('style');
    s.id = 'tv-mcp-chart-clean-style';
    s.textContent = `
      [data-name="gopro-dialog"], [class*="toast-"], [class*="banner-"], [class*="promo-"],
      [data-name="cookies-consent"], #onetrust-consent-sdk,
      [class*="upgrade-"], [data-name="header-toolbar-save-load"] + div[class*="promo"] {
        display: none !important;
        visibility: hidden !important;
      }
    `;
    (document.head || document.documentElement).appendChild(s);
  }
  const activeRightBtn = document.querySelector(
    '.widgetbar-tabs button[aria-pressed="true"], .widgetbar-tabs [data-active="true"], [data-name="base"][aria-pressed="true"]'
  );
  if (activeRightBtn) {
    try { activeRightBtn.click(); } catch (_) {}
  }
  return { sidebar_toggled: !!activeRightBtn };
})()
"#;

const TV_DRAW_OVERLAY_JS_FN: &str = r#"
((drawingsJson) => {
  const prev = document.getElementById('__tv_mcp_drawings_svg');
  if (prev) prev.remove();
  const drawings = drawingsJson || [];
  if (!drawings.length) return { drawn: 0 };

  const cwc = window._exposed_chartWidgetCollection;
  const ch = cwc?.activeChartWidget?.value?.();
  if (!ch || !ch.hasModel?.()) return { drawn: 0, reason: 'no_model' };

  const m = ch.model();
  const mm = m?.m_model || m;
  const series = typeof mm?.mainSeries === 'function' ? mm.mainSeries.call(mm) : mm?.mainSeries;
  const panes = ch.paneWidgets?.() || [];
  const mainPane = panes[0];
  if (!series || !mainPane) return { drawn: 0, reason: 'no_pane' };

  const priceScale = typeof series.priceScale === 'function' ? series.priceScale() : mainPane.state?.()?.defaultPriceScale?.();
  const timeScale = typeof mm?.timeScale === 'function' ? mm.timeScale() : m?.timeScale?.();
  if (!priceScale || typeof priceScale.priceToCoordinate !== 'function') {
    return { drawn: 0, reason: 'no_price_scale' };
  }

  let firstVal = 1;
  try {
    const fv = series.firstValue?.();
    if (typeof fv === 'number' && isFinite(fv)) firstVal = fv;
    else if (fv && typeof fv.value === 'number') firstVal = fv.value;
  } catch (_) {}

  // Find main pane canvas bounding rect (largest canvas in the chart center)
  const allCanvases = Array.from(document.querySelectorAll('canvas'));
  let chartCanvas = null;
  let bestArea = 0;
  for (const c of allCanvases) {
    const r = c.getBoundingClientRect();
    const area = r.width * r.height;
    if (r.width > 400 && r.height > 200 && area > bestArea) {
      bestArea = area;
      chartCanvas = c;
    }
  }
  if (!chartCanvas) return { drawn: 0, reason: 'no_canvas' };
  const rect = chartCanvas.getBoundingClientRect();
  const W = rect.width;
  const H = rect.height;

  const p2y = (price) => {
    try {
      const y = priceScale.priceToCoordinate(price, firstVal);
      return (typeof y === 'number' && isFinite(y)) ? y : null;
    } catch (_) { return null; }
  };

  // Map unix timestamp -> X using TradingView timeScale or bars lookup
  let barTimes = [];
  try {
    const data = typeof series.data === 'function' ? series.data() : series._data;
    const items = data?.m_bars?._items || data?.m_bars?._array || [];
    for (const it of items) {
      if (it && typeof it.index === 'number' && Array.isArray(it.value)) {
        barTimes.push([it.value[0], it.index]);
      }
    }
  } catch (_) {}

  const t2x = (ts) => {
    try {
      if (timeScale && typeof timeScale.timeToCoordinate === 'function') {
        const x = timeScale.timeToCoordinate(ts);
        if (typeof x === 'number' && isFinite(x)) return x;
      }
      if (timeScale && typeof timeScale.indexToCoordinate === 'function' && barTimes.length) {
        let bestIdx = barTimes[0][1];
        let bestDiff = Math.abs(barTimes[0][0] - ts);
        for (const [bt, bi] of barTimes) {
          const d = Math.abs(bt - ts);
          if (d < bestDiff) { bestDiff = d; bestIdx = bi; }
        }
        const x = timeScale.indexToCoordinate(bestIdx);
        if (typeof x === 'number' && isFinite(x)) return x;
      }
    } catch (_) {}
    return null;
  };

  const NS = 'http://www.w3.org/2000/svg';
  const svg = document.createElementNS(NS, 'svg');
  svg.id = '__tv_mcp_drawings_svg';
  svg.setAttribute('viewBox', `0 0 ${W} ${H}`);
  svg.style.cssText = `position:fixed;left:${rect.left}px;top:${rect.top}px;width:${W}px;height:${H}px;pointer-events:none;z-index:99985;overflow:hidden;`;

  const el = (tag, attrs, text) => {
    const n = document.createElementNS(NS, tag);
    for (const [k, v] of Object.entries(attrs || {})) n.setAttribute(k, String(v));
    if (text !== undefined) n.textContent = text;
    svg.appendChild(n);
    return n;
  };

  const pill = (x, y, text, bg, fg='#FFFFFF') => {
    const w = Math.max(54, Math.ceil(text.length * 7.6) + 18);
    const px = Math.min(Math.max(6, x), W - w - 6);
    const py = Math.min(Math.max(12, y), H - 12);
    el('rect', { x: px, y: py - 10, width: w, height: 20, rx: 4, fill: bg, opacity: '0.94' });
    el('text', {
      x: px + 8, y: py + 4, fill: fg,
      'font-size': '11', 'font-weight': '600',
      'font-family': "-apple-system,BlinkMacSystemFont,'Trebuchet MS',Roboto,'DejaVu Sans',sans-serif"
    }, text);
  };

  let drawn = 0;
  for (const d of drawings) {
    if (d.kind === 'horizontal') {
      const y = p2y(d.price);
      if (y === null || y < -20 || y > H + 20) continue;
      const isSup = d.role === 'support' || d.role === 'demand';
      const isRes = d.role === 'resistance' || d.role === 'supply';
      const col = isSup ? '#26A69A' : isRes ? '#EF5350' : '#FFD54F';
      el('line', { x1: 0, y1: y, x2: W, y2: y, stroke: col, 'stroke-width': 1.5, 'stroke-dasharray': '6 4', opacity: '0.9' });
      const lbl = d.label ? `${d.label} (${Number(d.price).toFixed(2)})` : Number(d.price).toFixed(2);
      pill(W - Math.max(70, lbl.length * 6.8 + 16), y, lbl, col, isSup || isRes ? '#FFFFFF' : '#131722');
      drawn++;
    } else if (d.kind === 'zone') {
      const y1 = p2y(d.high);
      const y2 = p2y(d.low);
      if (y1 === null || y2 === null) continue;
      const top = Math.min(y1, y2);
      const bh = Math.max(4, Math.abs(y2 - y1));
      const isSup = d.role === 'support' || d.role === 'demand';
      const col = isSup ? '#26A69A' : '#EF5350';
      el('rect', { x: 0, y: top, width: W, height: bh, fill: col, opacity: '0.14' });
      el('line', { x1: 0, y1: top, x2: W, y2: top, stroke: col, 'stroke-width': 1, 'stroke-dasharray': '4 4', opacity: '0.7' });
      el('line', { x1: 0, y1: top + bh, x2: W, y2: top + bh, stroke: col, 'stroke-width': 1, 'stroke-dasharray': '4 4', opacity: '0.7' });
      if (d.label) pill(10, top + bh / 2, d.label, col);
      drawn++;
    } else if (d.kind === 'trendline') {
      let x1 = t2x(d.time1), y1 = p2y(d.price1);
      let x2 = t2x(d.time2), y2 = p2y(d.price2);
      if (x1 === null || y1 === null || x2 === null || y2 === null) continue;
      if (d.extend_right && Math.abs(x2 - x1) > 1) {
        const slope = (y2 - y1) / (x2 - x1);
        const ex = W - 20;
        if (ex > x2) { y2 = y1 + slope * (ex - x1); x2 = ex; }
      }
      const col = d.role === 'resistance' ? '#FF6B6B' : '#26C6DA';
      el('line', { x1, y1, x2, y2, stroke: col, 'stroke-width': 2, opacity: '0.92' });
      el('circle', { cx: x1, cy: y1, r: 3.5, fill: col });
      el('circle', { cx: x2, cy: y2, r: 3.5, fill: col });
      drawn++;
    } else if (d.kind === 'fib_retracement') {
      const hi = Math.max(d.high, d.low);
      const lo = Math.min(d.high, d.low);
      const diff = hi - lo;
      if (diff <= 0) continue;
      const levels = [
        [0.236, '#787B86'], [0.382, '#26A69A'], [0.5, '#2962FF'],
        [0.618, '#FF9800'], [0.786, '#AB47BC']
      ];
      const y50 = p2y(hi - diff * 0.5);
      const y618 = p2y(hi - diff * 0.618);
      if (y50 !== null && y618 !== null) {
        el('rect', { x: W * 0.35, y: Math.min(y50, y618), width: W * 0.65, height: Math.abs(y618 - y50), fill: '#FF9800', opacity: '0.10' });
      }
      for (const [lv, col] of levels) {
        const p = hi - diff * lv;
        const y = p2y(p);
        if (y === null || y < 0 || y > H) continue;
        el('line', { x1: W * 0.35, y1: y, x2: W, y2: y, stroke: col, 'stroke-width': 1, 'stroke-dasharray': '3 3', opacity: '0.8' });
        el('text', {
          x: W - 145, y: y - 4, fill: col, 'font-size': '11', 'font-weight': '600',
          'font-family': "-apple-system,BlinkMacSystemFont,'Trebuchet MS',Roboto,'DejaVu Sans',sans-serif"
        }, `FIB ${(lv * 100).toFixed(1)}% (${p.toFixed(2)})`);
      }
      drawn++;
    } else if (d.kind === 'position') {
      const ye = p2y(d.entry);
      const ysl = p2y(d.stop_loss);
      const ytp1 = p2y(d.take_profit_1);
      if (ye === null || ysl === null || ytp1 === null) continue;
      const bx = Math.max(W * 0.62, W - 360);
      const bw = Math.min(310, W - bx - 16);
      // Profit box (green)
      el('rect', { x: bx, y: Math.min(ye, ytp1), width: bw, height: Math.max(3, Math.abs(ytp1 - ye)), fill: '#26A69A', opacity: '0.22', stroke: '#26A69A', 'stroke-width': 1.2 });
      // Risk box (red)
      el('rect', { x: bx, y: Math.min(ye, ysl), width: bw, height: Math.max(3, Math.abs(ysl - ye)), fill: '#EF5350', opacity: '0.22', stroke: '#EF5350', 'stroke-width': 1.2 });
      // Entry line
      el('line', { x1: bx, y1: ye, x2: bx + bw, y2: ye, stroke: '#D1D4DC', 'stroke-width': 1.5 });
      const risk = Math.abs(d.entry - d.stop_loss);
      const reward = Math.abs(d.take_profit_1 - d.entry);
      const rr = risk > 0 ? (reward / risk).toFixed(2) : '-';
      pill(bx + 6, ye, `${d.direction} ${Number(d.entry).toFixed(2)} (R:R ${rr})`, '#2962FF');
      pill(bx + 6, ytp1, `TP1 ${Number(d.take_profit_1).toFixed(2)}`, '#26A69A');
      pill(bx + 6, ysl, `SL ${Number(d.stop_loss).toFixed(2)}`, '#EF5350');
      if (typeof d.take_profit_2 === 'number') {
        const ytp2 = p2y(d.take_profit_2);
        if (ytp2 !== null) {
          el('line', { x1: bx, y1: ytp2, x2: bx + bw, y2: ytp2, stroke: '#26A69A', 'stroke-width': 1.2, 'stroke-dasharray': '5 3' });
          pill(bx + 6, ytp2, `TP2 ${Number(d.take_profit_2).toFixed(2)}`, '#00897B');
        }
      }
      drawn++;
    }
  }

  document.body.appendChild(svg);
  return { drawn, rect: { left: rect.left, top: rect.top, width: W, height: H } };
})
"#;

/// Render the REAL TradingView.com chart inside 100% Rust Obscura (dark theme, real WebSocket
/// candles, crisp axis labels, clean UI, and agent drawings locked to TradingView's live price/time coordinates).
impl ObscuraManager {
    pub fn render_real_chart(
        &self,
        symbol: &str,
        timeframe: Timeframe,
        drawings: &[DrawingObject],
        filename: Option<&str>,
    ) -> TvResult<(Vec<u8>, Value)> {
        let (full_sym, _, _) = resolve_symbol(symbol, None)?;
        let url = format!(
            "https://www.tradingview.com/chart/?symbol={}&interval={}&theme=dark",
            percent_encode_symbol(&full_sym),
            timeframe.ws_resolution()
        );

        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let was_running = guard.as_mut().is_some_and(|rb| rb.is_alive());
        let rb = self.ensure_running_locked(&mut guard, Some(&url))?;
        ensure_viewport(&mut rb.cdp)?;

        if was_running {
            let current_url = rb
                .cdp
                .eval_json("location.href")
                .ok()
                .and_then(|v| v.as_str().map(str::to_owned))
                .unwrap_or_default();
            if current_url != url {
                // Full navigation guarantees fresh symbol header, real candlesticks, and clean canvas state
                rb.cdp.navigate(&url)?;
                std::thread::sleep(Duration::from_millis(800));
            }
        }

        let target_ticker = full_sym
            .split_once(':')
            .map(|(_, s)| s)
            .unwrap_or(&full_sym);
        let ready = wait_for_chart_ready(&mut rb.cdp, Some(target_ticker), Duration::from_secs(14));
        if !ready {
            return Err(TvError::new(
                ErrorCode::UpstreamTimeout,
                format!("Real TradingView chart in Obscura did not load candles for {full_sym}"),
            ));
        }

        let _ = rb.cdp.eval_json(TV_CLEAN_POPUPS_JS);
        let _ = rb.cdp.eval_json(TV_COLLAPSE_SIDEBAR_JS);
        std::thread::sleep(Duration::from_millis(350));

        // Draw agent's technical drawings directly locked to TradingView's live chart coordinates
        let drawings_json = serde_json::to_string(drawings).unwrap_or_else(|_| "[]".into());
        let draw_call = format!("({TV_DRAW_OVERLAY_JS_FN})({drawings_json})");
        let draw_meta = rb.cdp.eval_json(&draw_call).unwrap_or(Value::Null);

        // Sync crisp anti-aliased DOM text labels for Canvas2D axes
        let overlay_spans = rb
            .cdp
            .eval_json("window.__syncCanvasTextOverlays ? window.__syncCanvasTextOverlays() : 0")
            .unwrap_or(json!(0));
        std::thread::sleep(Duration::from_millis(120));

        let page = rb.cdp.eval_json(TV_INSPECT_STATE_JS).unwrap_or(Value::Null);
        let png_bytes = rb.cdp.capture_png()?;
        rb.last_used = Instant::now();

        let _ = fs::create_dir_all(&self.config.chart_dir);
        let default_name = format!("tv_real_{}_{}", full_sym.replace(':', "_"), timeframe.canonical());
        let safe: String = filename
            .unwrap_or(&default_name)
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() || c == '_' || c == '-' { c } else { '_' })
            .collect();
        let ts = Utc::now().format("%Y%m%d_%H%M%S");
        let path = self.config.chart_dir.join(format!("{safe}_{ts}.png"));
        let saved_path = if fs::write(&path, &png_bytes).is_ok() {
            Some(path.display().to_string())
        } else {
            None
        };

        let meta = json!({
            "engine": "obscura_real_tradingview",
            "symbol": full_sym,
            "timeframe": timeframe.canonical(),
            "width": 1920,
            "height": 1080,
            "bytes": png_bytes.len(),
            "saved_path": saved_path,
            "drawings_overlay": draw_meta,
            "axis_labels_synced": overlay_spans,
            "page": page,
        });
        Ok((png_bytes, meta))
    }
}

fn wait_for_chart_ready(cdp: &mut CdpSession, expected_ticker: Option<&str>, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    let exp_upper = expected_ticker.map(|t| t.to_ascii_uppercase());
    while Instant::now() < deadline {
        if let Ok(st) = cdp.eval_json(TV_INSPECT_STATE_JS) {
            let canvases = st.get("canvases").and_then(Value::as_u64).unwrap_or(0);
            let bars = st.get("bars_loaded").and_then(Value::as_u64).unwrap_or(0);
            let sym_ok = match &exp_upper {
                None => true,
                Some(exp) => {
                    let cur = st
                        .get("symbol")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_ascii_uppercase();
                    cur.is_empty() || cur.contains(exp.as_str())
                }
            };
            if canvases > 0 && bars >= 15 && sym_ok {
                std::thread::sleep(Duration::from_millis(650));
                return true;
            }
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    false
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
