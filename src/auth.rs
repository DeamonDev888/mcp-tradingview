use std::sync::Mutex;
use std::time::{Duration, Instant};

use reqwest::blocking::Client;
use serde::Serialize;

use crate::config::Config;

pub const BROWSER_UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/126.0.0.0 Safari/537.36";
pub const UNAUTHORIZED_TOKEN: &str = "unauthorized_user_token";

#[derive(Debug, Clone, Serialize)]
pub struct AuthStatus {
    pub configured: bool,
    pub authenticated: bool,
    pub username: Option<String>,
    pub plan: Option<String>,
    pub ws_token_ready: bool,
    pub note: String,
}

#[derive(Debug, Clone)]
struct CachedAuth {
    token: String,
    authenticated: bool,
    username: Option<String>,
    plan: Option<String>,
    fetched_at: Instant,
}

pub struct AuthManager {
    config: Config,
    http: Client,
    cache: Mutex<Option<CachedAuth>>,
}

impl AuthManager {
    pub fn new(config: Config, http: Client) -> Self {
        Self {
            config,
            http,
            cache: Mutex::new(None),
        }
    }

    pub fn cookie_header(&self) -> Option<String> {
        self.config.cookie_header()
    }

    /// Returns a WebSocket auth token (authenticated JWT if session cookies are valid,
    /// otherwise `unauthorized_user_token`). Cached for 30 minutes.
    pub fn ws_auth_token(&self) -> String {
        self.get_or_refresh(false).token
    }

    pub fn status(&self, force_refresh: bool) -> AuthStatus {
        let cached = self.get_or_refresh(force_refresh);
        let note = if !self.config.has_auth() {
            "Running in unlimited public/guest mode (no TradingView API key required: Scanner, WebSocket OHLCV/Quotes, MTF 5-TF, Drawings, 1920x1080 PNG Charts, Backtest & Pine Compiler all work). Set optional TV_SESSION_ID & TV_SESSION_ID_SIGN in .env only for private account watchlists.".to_owned()
        } else if cached.authenticated {
            "Authenticated with TradingView account session; live WebSocket JWT, watchlists, and Pine APIs active.".to_owned()
        } else {
            "TV_SESSION_ID is set but TradingView returned unauthorized_user_token; session cookie may have expired. Refresh sessionid / sessionid_sign from tradingview.com cookies in .env.".to_owned()
        };
        AuthStatus {
            configured: self.config.has_auth(),
            authenticated: cached.authenticated,
            username: cached.username,
            plan: cached.plan,
            ws_token_ready: !cached.token.is_empty(),
            note,
        }
    }

    fn get_or_refresh(&self, force: bool) -> CachedAuth {
        let ttl = Duration::from_secs(30 * 60);
        if !force
            && let Ok(guard) = self.cache.lock()
            && let Some(ref c) = *guard
            && c.fetched_at.elapsed() < ttl
        {
            return c.clone();
        }

        let fresh = self.fetch_from_tradingview();
        if let Ok(mut guard) = self.cache.lock() {
            *guard = Some(fresh.clone());
        }
        fresh
    }

    fn fetch_from_tradingview(&self) -> CachedAuth {
        let Some(cookie) = self.config.cookie_header() else {
            return CachedAuth {
                token: UNAUTHORIZED_TOKEN.to_owned(),
                authenticated: false,
                username: None,
                plan: None,
                fetched_at: Instant::now(),
            };
        };

        let resp = self
            .http
            .get("https://www.tradingview.com/chart/")
            .header("User-Agent", BROWSER_UA)
            .header("Origin", "https://www.tradingview.com")
            .header("Referer", "https://www.tradingview.com/")
            .header("Cookie", cookie)
            .send();

        let html = match resp {
            Ok(r) if r.status().is_success() => r.text().unwrap_or_default(),
            Ok(r) => {
                tracing::warn!(status = %r.status(), "TradingView auth page returned non-200");
                String::new()
            }
            Err(e) => {
                tracing::warn!(error = %e, "Failed to fetch TradingView auth token");
                String::new()
            }
        };

        let token = extract_json_str(&html, "\"auth_token\":\"")
            .unwrap_or_else(|| UNAUTHORIZED_TOKEN.to_owned());
        let authenticated = !token.is_empty() && token != UNAUTHORIZED_TOKEN;
        let username = if authenticated {
            extract_json_str(&html, "\"username\":\"")
        } else {
            None
        };
        let plan = if authenticated {
            extract_json_str(&html, "\"pro_plan\":\"")
                .or_else(|| extract_json_str(&html, "\"plan\":\""))
        } else {
            None
        };

        tracing::info!(
            authenticated,
            has_user = username.is_some(),
            token_len = token.len(),
            "Refreshed TradingView WebSocket auth state"
        );

        CachedAuth {
            token,
            authenticated,
            username,
            plan,
            fetched_at: Instant::now(),
        }
    }
}

fn extract_json_str(haystack: &str, needle: &str) -> Option<String> {
    let start = haystack.find(needle)? + needle.len();
    let rest = &haystack[start..];
    let mut out = String::new();
    let mut escaped = false;
    for ch in rest.chars() {
        if escaped {
            out.push(ch);
            escaped = false;
            continue;
        }
        if ch == '\\' {
            escaped = true;
            continue;
        }
        if ch == '"' {
            return Some(out);
        }
        out.push(ch);
        if out.len() > 4096 {
            return None;
        }
    }
    None
}
