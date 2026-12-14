#![forbid(unsafe_code)]

mod account;
mod alerts;
mod auth;
mod backtest;
mod browser;
mod cdp;
mod chart_render;
mod config;
mod db;
mod drawings;
mod error;
mod favorites;
mod scanner;
mod symbols;
mod ta;
mod tools;
mod websocket;
mod ws_bridge;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use litemcp::ServerBuilder;
use litemcp::prelude::RequestRejection;
use reqwest::blocking::Client;
use tracing_subscriber::EnvFilter;

use crate::account::AccountClient;
use crate::alerts::AlertsManager;
use crate::auth::AuthManager;
use crate::browser::ObscuraManager;
use crate::config::Config;
use crate::db::TvDatabase;
use crate::drawings::DrawingsManager;
use crate::favorites::FavoritesManager;
use crate::scanner::ScannerClient;
use crate::symbols::SymbolIndex;
use crate::tools::AppState;
use crate::websocket::TvWebSocketClient;

fn main() -> anyhow::Result<()> {
    // Load .env from TV_MCP_ENV_FILE, CWD, or TV_MCP_BASE_DIR (silently optional, no hardcoded paths)
    if let Ok(env_path) = std::env::var("TV_MCP_ENV_FILE")
        && !env_path.trim().is_empty()
    {
        let _ = dotenvy::from_path(env_path.trim());
    }
    let _ = dotenvy::dotenv();
    if let Ok(base_dir) = std::env::var("TV_MCP_BASE_DIR")
        && !base_dir.trim().is_empty()
    {
        let _ = dotenvy::from_path(PathBuf::from(base_dir.trim()).join(".env"));
    }

    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| EnvFilter::new("info,tradingview_mcp=info")),
        )
        .with_target(false)
        .init();

    let mut cfg = Config::from_env();

    // Optional CLI overrides: --host <ip> --port <port>
    let args: Vec<String> = std::env::args().collect();
    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--host" if i + 1 < args.len() => {
                cfg.host = args[i + 1].clone();
                i += 2;
            }
            "--port" if i + 1 < args.len() => {
                if let Ok(p) = args[i + 1].parse::<u16>() {
                    cfg.port = p;
                }
                i += 2;
            }
            _ => i += 1,
        }
    }

    let http = Client::builder()
        .timeout(cfg.http_timeout)
        .pool_max_idle_per_host(8)
        .gzip(true)
        .build()?;

    let index = Arc::new(SymbolIndex::load_dir(&cfg.coinlist_dir));
    let auth = Arc::new(AuthManager::new(cfg.clone(), http.clone()));
    let scanner = Arc::new(ScannerClient::new(cfg.clone(), http.clone()));
    let ws = Arc::new(TvWebSocketClient::new(Arc::clone(&auth)));
    let account = Arc::new(AccountClient::new(
        http,
        Arc::clone(&auth),
        cfg.pine_dir.clone(),
    ));
    let browser = ObscuraManager::new(cfg.clone());
    let drawings = Arc::new(DrawingsManager::load(cfg.state_dir.join("drawings.json")));
    let favorites = Arc::new(FavoritesManager::load(cfg.state_dir.join("favorites.json")));
    let alerts = Arc::new(AlertsManager::load(cfg.state_dir.join("alerts.json")));
    let db = Arc::new(TvDatabase::connect(cfg.database_url.as_deref()));

    let state = Arc::new(AppState {
        config: cfg.clone(),
        auth,
        scanner,
        ws,
        account,
        browser: Arc::clone(&browser),
        drawings,
        favorites,
        alerts,
        db,
        index,
    });

    let mut builder = ServerBuilder::new("tradingview-mcp", env!("CARGO_PKG_VERSION"))
        .legacy(true)
        .anti_zombie()
        .tool_timeout(Duration::from_secs(45))
        .max_response_bytes(16 * 1024 * 1024)
        .max_connections(64)
        .on_call(|ev| {
            tracing::info!(
                method = ev.method,
                tool = ev.name.unwrap_or("-"),
                status = ?ev.status,
                elapsed_ms = ev.duration.as_millis(),
                "mcp"
            );
        });

    if let Some(expected_token) = cfg.mcp_auth_token.clone() {
        builder = builder.on_request(move |ctx| {
            let provided = ctx
                .header("Authorization")
                .and_then(|v| v.strip_prefix("Bearer ").or_else(|| v.strip_prefix("bearer ")));
            match provided {
                Some(tok) if constant_time_eq(tok.as_bytes(), expected_token.as_bytes()) => Ok(()),
                _ => Err(
                    RequestRejection::unauthorized("missing or invalid bearer token")
                        .with_header("WWW-Authenticate", "Bearer"),
                ),
            }
        });
    } else {
        tracing::warn!(
            "TV_MCP_AUTH_TOKEN is not set: /mcp endpoint is running without bearer authentication"
        );
    }

    let db_connected = state.db.is_connected();
    let builder = tools::register_all(builder, state);
    let tool_count = builder.tool_names().len();
    let bind_addr = cfg.bind_addr();

    let bound = builder.bind(&bind_addr)?;
    let handle = bound.handle();
    let browser_for_sig = Arc::clone(&browser);
    ctrlc::set_handler(move || {
        tracing::info!("Shutdown signal received, draining tradingview-mcp...");
        let _ = browser_for_sig.shutdown_now();
        handle.shutdown();
    })?;

    let obscura_installed = cfg.obscura_bin.is_file();

    tracing::info!(
        addr = %bind_addr,
        tools = tool_count,
        mcp_bearer_auth = cfg.mcp_auth_token.is_some(),
        auth_configured = cfg.has_auth(),
        obscura_installed,
        db_connected,
        "tradingview-mcp (Rust/LiteMCP) listening on http://{bind_addr}/mcp (health: /health)"
    );

    if !obscura_installed {
        tracing::info!(
            obscura_bin = %cfg.obscura_bin.display(),
            "Optional dependency Obscura not found: 36/40 native Rust tools (unlimited TA, drawings & PNG charts) are ready. For tv_obscura_intel/tv_browser_*, install Obscura from https://github.com/h4ckf0r0day/obscura/releases or set OBSCURA_BIN."
        );
    }
    if !db_connected {
        tracing::info!(
            "Optional dependency PostgreSQL not connected: set TV_DATABASE_URL in .env to enable tv_db_analyses/tv_db_signals (https://www.postgresql.org/download/)."
        );
    }
    if !cfg.has_auth() {
        tracing::info!(
            "Running in unlimited guest mode (no TradingView API key required). Set optional TV_SESSION_ID/TV_SESSION_ID_SIGN in .env only for private TradingView watchlists."
        );
    }

    bound.serve()?;
    Ok(())
}

/// Constant-time byte slice equality (no early exit on mismatching content).
fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

#[cfg(test)]
mod tests {
    use super::constant_time_eq;

    #[test]
    fn constant_time_eq_works() {
        assert!(constant_time_eq(b"secret-token-123", b"secret-token-123"));
        assert!(!constant_time_eq(b"secret-token-123", b"secret-token-124"));
        assert!(!constant_time_eq(b"short", b"longer"));
    }
}
