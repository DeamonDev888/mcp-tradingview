use std::collections::HashSet;
use std::sync::Arc;

use litemcp::prelude::{CallToolResult, ContentBlock, ToolAnnotations};
use litemcp::protocol::ResourceContents;
use litemcp::schemars::from_json_schema;
use litemcp::{ServerBuilder, ToolError, zod};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::account::AccountClient;
use crate::alerts::{AlertsManager, VALID_CONDITIONS};
use crate::auth::AuthManager;
use crate::backtest::{
    ALL_STRATEGIES, BacktestConfig, bars_per_year_for_tf, compare_all_strategies, run_backtest,
    run_walk_forward,
};
use crate::browser::ObscuraManager;
use crate::chart_render::{
    ChartRenderOptions, TradeSetupOverlay, render_candlestick_png, render_comparison_png,
};
use crate::config::Config;
use crate::db::{SaveAnalysisInput, SaveSignalInput, TvDatabase};
use crate::drawings::{
    DrawingObject, DrawingsManager, detect_chart_geometry, drawings_to_json, make_drawing_id,
};
use crate::error::{ErrorCode, TvError, TvResult};
use crate::favorites::{ChartPreset, FavoritesManager};
use crate::scanner::{ScannerClient, val_f64};
use crate::symbols::{
    SymbolIndex, Timeframe, canonical_exchange_prefix, exchange_to_market, futures_categories,
    is_ta_only_market, is_valid_screener_market, resolve_symbol,
};
use crate::ta::{
    analyze_ohlcv_bars, analyze_smart_money, build_batch_ta, build_fibonacci_retracement,
    build_multi_timeframe_analysis, build_symbol_analysis, compute_bb_rating_signal,
    extract_swings_and_sr, map_scan_row_fields, round2, round4,
};
use crate::websocket::TvWebSocketClient;

pub struct AppState {
    pub config: Config,
    pub auth: Arc<AuthManager>,
    pub scanner: Arc<ScannerClient>,
    pub ws: Arc<TvWebSocketClient>,
    pub account: Arc<AccountClient>,
    pub browser: Arc<ObscuraManager>,
    pub drawings: Arc<DrawingsManager>,
    pub favorites: Arc<FavoritesManager>,
    pub alerts: Arc<AlertsManager>,
    pub db: Arc<TvDatabase>,
    pub index: Arc<SymbolIndex>,
}

fn ro_annotations(title: &str) -> ToolAnnotations {
    ToolAnnotations::new()
        .title(title)
        .read_only(true)
        .destructive(false)
        .open_world(true)
}

/// For tools that only add local state (PNG files, drawings, DB rows, alert
/// disarming) but never delete user data: not read-only, not destructive.
fn write_annotations(title: &str) -> ToolAnnotations {
    ToolAnnotations::new()
        .title(title)
        .read_only(false)
        .destructive(false)
        .open_world(true)
}

fn map_err(e: TvError) -> ToolError {
    e.into_tool_error()
}

pub fn register_all(mut builder: ServerBuilder, state: Arc<AppState>) -> ServerBuilder {
    // ── MCP Resources ───────────────────────────────────────────────────────
    {
        let st = Arc::clone(&state);
        builder = builder
            .resource(
                "exchanges://list",
                "Supported TradingView Exchanges, Timeframes & Futures",
                "Reference list of supported TradingView exchanges, timeframes, coinlist counts, and futures categories.",
                move || {
                    Ok(ResourceContents {
                        uri: "exchanges://list".to_owned(),
                        mime_type: Some("application/json".to_owned()),
                        text: st.index.summary_json().to_string(),
                    })
                },
            )
            .resource_mime_type("exchanges://list", "application/json");
    }
    {
        let st = Arc::clone(&state);
        builder = builder
            .resource(
                "pine://templates",
                "Local Pine Script Templates",
                "List of local Pine Script templates stored on the server.",
                move || {
                    let text = st
                        .account
                        .list_pine_templates()
                        .map(|v| v.to_string())
                        .unwrap_or_else(|e| e.to_envelope().to_string());
                    Ok(ResourceContents {
                        uri: "pine://templates".to_owned(),
                        mime_type: Some("application/json".to_owned()),
                        text,
                    })
                },
            )
            .resource_mime_type("pine://templates", "application/json");
    }

    // ── 1. tv_auth_status ───────────────────────────────────────────────────
    {
        #[derive(Deserialize)]
        struct Args {
            #[serde(default)]
            refresh: bool,
        }
        let st = Arc::clone(&state);
        builder = builder
            .annotate("tv_auth_status", ro_annotations("TradingView Auth Status"))
            .tool_parse(
                "tv_auth_status",
                "Check TradingView authentication status, account user/plan, WebSocket token health, and optional dependency setup guidance (Obscura, PostgreSQL, TV cookies — never exposes secrets).",
                zod::object().opt("refresh", zod::boolean().default(false)),
                move |args: Args| -> Result<Value, ToolError> {
                    let status = st.auth.status(args.refresh);
                    let obscura_installed = st.config.obscura_bin.is_file();
                    let db_connected = st.db.is_connected();
                    Ok(json!({
                        "configured": status.configured,
                        "authenticated": status.authenticated,
                        "username": status.username,
                        "plan": status.plan,
                        "ws_token_ready": status.ws_token_ready,
                        "note": status.note,
                        "dependencies": {
                            "core_engine": {
                                "status": "ready",
                                "note": "Unlimited TradingView analyses, drawings (tv_draw), 1920x1080 PNG charts (tv_chart_render / tv_full_chart_analysis), screeners, backtest & Pine compiler work out of the box with no TradingView API key."
                            },
                            "obscura": {
                                "optional": true,
                                "installed": obscura_installed,
                                "bin": st.config.obscura_bin.display().to_string(),
                                "status": if obscura_installed { "ready" } else { "missing_optional" },
                                "guide": if obscura_installed {
                                    "Obscura ready for tv_obscura_intel & tv_browser_*."
                                } else {
                                    "Install Obscura from https://github.com/h4ckf0r0day/obscura/releases and place it in PATH or set OBSCURA_BIN in .env."
                                }
                            },
                            "postgresql": {
                                "optional": true,
                                "configured": st.config.database_url.is_some(),
                                "connected": db_connected,
                                "status": if db_connected { "ready" } else { "not_configured_optional" },
                                "guide": if db_connected {
                                    "PostgreSQL pool connected (tv.tv_analyses & tv.tv_signals)."
                                } else {
                                    "Optional: install PostgreSQL (https://www.postgresql.org/download/) and set TV_DATABASE_URL in .env to enable tv_db_analyses & tv_db_signals."
                                }
                            }
                        }
                    }))
                },
            );
    }

    // ── 2. tv_symbol_search ─────────────────────────────────────────────────
    {
        #[derive(Deserialize)]
        struct Args {
            query: String,
            #[serde(default)]
            search_type: Option<String>,
            #[serde(default)]
            exchange: Option<String>,
            #[serde(default = "default_15")]
            limit: usize,
        }
        let st = Arc::clone(&state);
        builder = builder
            .annotate("tv_symbol_search", ro_annotations("TradingView Symbol Search"))
            .tool_parse(
                "tv_symbol_search",
                "Search symbols across all TradingView markets (stocks, crypto, forex, futures, indices, ETFs) to get exact EXCHANGE:SYMBOL tickers.",
                zod::object()
                    .field("query", zod::describe("Ticker or company/coin name e.g. NVDA, BTCUSDT, GOLD", zod::string().min(1).max(64)))
                    .opt("search_type", zod::describe("Filter by asset class: stock, crypto, forex, futures, index, fund, bond, cfd", zod::string()))
                    .opt("exchange", zod::describe("Optional exchange filter e.g. NASDAQ, BINANCE, CME", zod::string()))
                    .opt("limit", zod::integer().min(1).max(50).default(15)),
                move |args: Args| -> Result<Value, ToolError> {
                    let items = st
                        .scanner
                        .symbol_search(
                            &args.query,
                            args.search_type.as_deref(),
                            args.exchange.as_deref(),
                            args.limit.clamp(1, 50),
                        )
                        .map_err(map_err)?;
                    let formatted: Vec<Value> = items
                        .into_iter()
                        .map(|m| {
                            let full = if m.exchange.is_empty() {
                                m.symbol.clone()
                            } else {
                                format!("{}:{}", m.exchange, m.symbol)
                            };
                            json!({
                                "full_symbol": full,
                                "symbol": m.symbol,
                                "exchange": m.exchange,
                                "description": m.description,
                                "type": m.kind,
                                "currency": m.currency_code,
                            })
                        })
                        .collect();
                    Ok(json!({ "query": args.query, "count": formatted.len(), "results": formatted }))
                },
            );
    }

    // ── 3. tv_quote ─────────────────────────────────────────────────────────
    {
        #[derive(Deserialize)]
        struct Args {
            symbols: Vec<String>,
        }
        let st = Arc::clone(&state);
        builder = builder
            .annotate("tv_quote", ro_annotations("TradingView Live WebSocket Quote"))
            .tool_parse(
                "tv_quote",
                "Fetch real-time TradingView WebSocket quote(s): last price, bid/ask, volume, change%, session status, and pre/post-market extended hours.",
                zod::object().field(
                    "symbols",
                    zod::describe("List of symbols e.g. ['NASDAQ:NVDA', 'BINANCE:BTCUSDT', 'TVC:GOLD']", zod::array(zod::string().min(1)).min(1).max(50)),
                ),
                move |args: Args| -> Result<Value, ToolError> {
                    let mut resolved = Vec::with_capacity(args.symbols.len());
                    for s in &args.symbols {
                        let (full, _, _) = resolve_symbol(s, None).map_err(map_err)?;
                        resolved.push(full);
                    }
                    let quotes = st.ws.fetch_quotes(&resolved).map_err(map_err)?;
                    Ok(json!({ "count": quotes.len(), "quotes": quotes }))
                },
            );
    }

    // ── 4. tv_ohlcv ─────────────────────────────────────────────────────────
    {
        #[derive(Deserialize)]
        struct Args {
            symbol: String,
            #[serde(default)]
            exchange: Option<String>,
            #[serde(default = "default_1d")]
            timeframe: String,
            #[serde(default = "default_200")]
            bars: usize,
            #[serde(default)]
            extended_hours: bool,
        }
        let st = Arc::clone(&state);
        builder = builder
            .annotate("tv_ohlcv", ro_annotations("TradingView Historical OHLCV"))
            .tool_parse(
                "tv_ohlcv",
                "Fetch historical & live OHLCV candles (up to 5000 bars) directly from TradingView WebSocket datafeed for any symbol and timeframe.",
                zod::object()
                    .field("symbol", zod::describe("Symbol e.g. NASDAQ:AAPL, BINANCE:BTCUSDT, TVC:GOLD", zod::string().min(1)))
                    .opt("exchange", zod::string())
                    .opt("timeframe", zod::describe("1m, 5m, 15m, 30m, 1h, 2h, 4h, 1D, 1W, 1M", zod::string()).default("1D"))
                    .opt("bars", zod::integer().min(10).max(5000).default(200))
                    .opt("extended_hours", zod::boolean().default(false)),
                move |args: Args| -> Result<Value, ToolError> {
                    let tf = Timeframe::parse(&args.timeframe).map_err(map_err)?;
                    let (full, _, _) = resolve_symbol(&args.symbol, args.exchange.as_deref()).map_err(map_err)?;
                    let data = st
                        .ws
                        .fetch_ohlcv(&full, tf, args.bars, args.extended_hours)
                        .map_err(map_err)?;
                    Ok(json!(data))
                },
            );
    }

    // ── 5. tv_symbol_analysis ───────────────────────────────────────────────
    {
        #[derive(Deserialize)]
        struct Args {
            symbol: String,
            #[serde(default)]
            exchange: Option<String>,
            #[serde(default = "default_1d")]
            timeframe: String,
        }
        let st = Arc::clone(&state);
        builder = builder
            .annotate("tv_symbol_analysis", ro_annotations("TradingView Symbol Technical Analysis"))
            .tool_parse(
                "tv_symbol_analysis",
                "USE WHEN: deep-diving a chosen symbol. 1-POST complete technical analysis (RSI, MACD, EMA/SMA, BB, ATR, VWAP, Stoch, ADX, Pivots, volume, stock score, trade setup) with auto-venue fallback.",
                zod::object()
                    .field("symbol", zod::string().min(1))
                    .opt("exchange", zod::string())
                    .opt("timeframe", zod::string().default("1D")),
                move |args: Args| -> Result<Value, ToolError> {
                    let tf = Timeframe::parse(&args.timeframe).map_err(map_err)?;
                    build_symbol_analysis(&st.scanner, &st.index, &args.symbol, args.exchange.as_deref(), tf)
                        .map_err(map_err)
                },
            );
    }

    // ── 6. tv_multi_timeframe ───────────────────────────────────────────────
    {
        #[derive(Deserialize)]
        struct Args {
            symbol: String,
            #[serde(default)]
            exchange: Option<String>,
        }
        let st = Arc::clone(&state);
        builder = builder
            .annotate("tv_multi_timeframe", ro_annotations("TradingView Multi-Timeframe Alignment"))
            .tool_parse(
                "tv_multi_timeframe",
                "USE WHEN: confirming trend alignment before entry. 1-POST 5-timeframe analysis (1W, 1D, 4h, 1h, 15m) returning actionable final_verdict (LONG|SHORT|HOLD) and confidence_hint.",
                zod::object()
                    .field("symbol", zod::string().min(1))
                    .opt("exchange", zod::string()),
                move |args: Args| -> Result<Value, ToolError> {
                    build_multi_timeframe_analysis(&st.scanner, &st.index, &args.symbol, args.exchange.as_deref())
                        .map_err(map_err)
                },
            );
    }

    // ── 7. tv_chart_analyze ─────────────────────────────────────────────────
    {
        #[derive(Deserialize)]
        struct Args {
            symbol: String,
            #[serde(default)]
            exchange: Option<String>,
            #[serde(default = "default_1h")]
            timeframe: String,
            #[serde(default = "default_250")]
            bars: usize,
        }
        let st = Arc::clone(&state);
        builder = builder
            .annotate("tv_chart_analyze", ro_annotations("Deep Chart Structure & S/R Analysis"))
            .tool_parse(
                "tv_chart_analyze",
                "Deep bar-level chart structure analysis on live TradingView WebSocket OHLCV: EMA/RSI/MACD/Stoch/ADX/BB/ATR, 5-bar fractal swing highs/lows, OLS trend regression (slope & R²), ATR-clustered S/R levels, and composite signal.",
                zod::object()
                    .field("symbol", zod::string().min(1))
                    .opt("exchange", zod::string())
                    .opt("timeframe", zod::string().default("1h"))
                    .opt("bars", zod::integer().min(50).max(1000).default(250)),
                move |args: Args| -> Result<Value, ToolError> {
                    let tf = Timeframe::parse(&args.timeframe).map_err(map_err)?;
                    let (full, _, _) = resolve_symbol(&args.symbol, args.exchange.as_deref()).map_err(map_err)?;
                    let ohlcv = st.ws.fetch_ohlcv(&full, tf, args.bars, false).map_err(map_err)?;
                    analyze_ohlcv_bars(&ohlcv.symbol, &ohlcv.timeframe, &ohlcv.candles).map_err(map_err)
                },
            );
    }

    // ── 8. tv_chart_render ──────────────────────────────────────────────────
    {
        #[derive(Deserialize)]
        struct Args {
            symbol: String,
            #[serde(default)]
            exchange: Option<String>,
            #[serde(default = "default_1d")]
            timeframe: String,
            #[serde(default = "default_full")]
            preset: String,
            #[serde(default)]
            visible_bars: Option<usize>,
            #[serde(default)]
            show_emas: Option<bool>,
            #[serde(default)]
            show_bb: Option<bool>,
            #[serde(default)]
            show_volume: Option<bool>,
            #[serde(default)]
            show_rsi: Option<bool>,
            #[serde(default)]
            show_macd: Option<bool>,
            #[serde(default)]
            auto_sr: Option<bool>,
            #[serde(default)]
            show_trendlines: Option<bool>,
            #[serde(default)]
            show_fibonacci: Option<bool>,
            #[serde(default)]
            custom_lines: Vec<f64>,
            #[serde(default)]
            filename: Option<String>,
            #[serde(default = "default_auto")]
            engine: String,
        }
        let st = Arc::clone(&state);
        builder = builder
            .annotate("tv_chart_render", write_annotations("Render 1920x1080 Real TradingView Chart PNG"))
            .tool_result_parse(
                "tv_chart_render",
                "Render a 1920x1080 dark-theme TradingView chart PNG with all agent drawings (S/R zones, trendlines, Fibonacci, Long/Short setup boxes). Uses the REAL TradingView.com site via 100% Rust Obscura when installed (engine='auto'|'obscura'), with automatic fallback to the fast native Rust renderer (engine='native').",
                zod::object()
                    .field("symbol", zod::string().min(1))
                    .opt("exchange", zod::string())
                    .opt("timeframe", zod::string().default("1D"))
                    .opt("preset", zod::string().default("full"))
                    .opt("visible_bars", zod::integer().min(25).max(260))
                    .opt("show_emas", zod::boolean())
                    .opt("show_bb", zod::boolean())
                    .opt("show_volume", zod::boolean())
                    .opt("show_rsi", zod::boolean())
                    .opt("show_macd", zod::boolean())
                    .opt("auto_sr", zod::boolean())
                    .opt("show_trendlines", zod::boolean())
                    .opt("show_fibonacci", zod::boolean())
                    .opt("custom_lines", zod::array(zod::number()))
                    .opt("filename", zod::string())
                    .opt("engine", zod::enumeration(&["auto", "obscura", "native"]).default("auto")),
                move |args: Args| -> Result<CallToolResult, ToolError> {
                    let tf = Timeframe::parse(&args.timeframe).map_err(map_err)?;
                    let (full, _, _) = resolve_symbol(&args.symbol, args.exchange.as_deref()).map_err(map_err)?;
                    let preset = st.favorites.get_preset(&args.preset);
                    let visible_bars = args.visible_bars.unwrap_or(preset.visible_bars);
                    let fetch_n = (visible_bars + 210).min(600);
                    let ohlcv = st.ws.fetch_ohlcv(&full, tf, fetch_n, false).map_err(map_err)?;

                    let (swing_highs, swing_lows, sr_levels, _) = extract_swings_and_sr(&ohlcv.candles);
                    let geometry = detect_chart_geometry(&ohlcv.candles, &swing_highs, &swing_lows);
                    let saved_drawings = st.drawings.list(&ohlcv.symbol);

                    let use_obscura = match args.engine.as_str() {
                        "obscura" => true,
                        "native" => false,
                        _ => st.config.obscura_bin.is_file(),
                    };

                    if use_obscura {
                        let mut overlay_drawings = saved_drawings.clone();
                        for &price in &args.custom_lines {
                            overlay_drawings.push(DrawingObject::Horizontal {
                                id: format!("custom-{price:.2}"),
                                price,
                                role: "level".to_owned(),
                                label: Some(format!("{price:.2}")),
                                auto: true,
                            });
                        }
                        if args.auto_sr.unwrap_or(preset.show_sr_zones) && overlay_drawings.is_empty() {
                            for sr in sr_levels.iter().take(4) {
                                overlay_drawings.push(DrawingObject::Horizontal {
                                    id: format!("auto-sr-{:.2}", sr.price),
                                    price: sr.price,
                                    role: sr.kind.clone(),
                                    label: Some(format!("{} ({}x)", if sr.kind == "support" { "SUP" } else { "RES" }, sr.touches)),
                                    auto: true,
                                });
                            }
                        }
                        match st.browser.render_real_chart(&ohlcv.symbol, tf, &overlay_drawings, args.filename.as_deref()) {
                            Ok((png_bytes, mut ob_meta)) => {
                                if let Some(obj) = ob_meta.as_object_mut() {
                                    obj.insert("preset".to_owned(), json!(preset.name));
                                    obj.insert("pattern".to_owned(), json!(geometry.pattern));
                                    obj.insert("sr_levels".to_owned(), json!(sr_levels));
                                    obj.insert("saved_drawings_count".to_owned(), json!(saved_drawings.len()));
                                    obj.insert("latest_candle".to_owned(), json!(ohlcv.candles.last()));
                                }
                                return Ok(CallToolResult::from_content([
                                    ContentBlock::text(ob_meta.to_string()),
                                    ContentBlock::image_bytes(&png_bytes, "image/png"),
                                ]));
                            }
                            Err(e) if args.engine == "obscura" => return Err(map_err(e)),
                            Err(e) => {
                                tracing::warn!(error = %e, "Obscura real chart failed, falling back to native Rust PNG renderer");
                            }
                        }
                    }

                    let opts = ChartRenderOptions {
                        show_emas: args.show_emas.unwrap_or(preset.show_emas),
                        show_bb: args.show_bb.unwrap_or(preset.show_bb),
                        show_volume: args.show_volume.unwrap_or(preset.show_volume),
                        show_rsi: args.show_rsi.unwrap_or(preset.show_rsi),
                        show_macd: args.show_macd.unwrap_or(preset.show_macd),
                        show_sr_zones: args.auto_sr.unwrap_or(preset.show_sr_zones),
                        show_trendlines: args.show_trendlines.unwrap_or(preset.show_trendlines),
                        show_fibonacci: args.show_fibonacci.unwrap_or(preset.show_fibonacci),
                        show_swings: true,
                        sr_levels: sr_levels.clone(),
                        swing_highs,
                        swing_lows,
                        geometry: Some(geometry.clone()),
                        trade_setup: None,
                        saved_drawings: saved_drawings.clone(),
                        custom_lines: args.custom_lines,
                        header_badge: None,
                        max_bars: visible_bars,
                    };
                    let rendered = render_candlestick_png(
                        &ohlcv.symbol,
                        &ohlcv.timeframe,
                        &ohlcv.candles,
                        &opts,
                        Some(&st.config.chart_dir),
                        args.filename.as_deref(),
                    )
                    .map_err(map_err)?;

                    let meta = json!({
                        "engine": "native_rust",
                        "symbol": ohlcv.symbol,
                        "timeframe": ohlcv.timeframe,
                        "preset": preset.name,
                        "width": rendered.width,
                        "height": rendered.height,
                        "bars_rendered": rendered.bars_rendered,
                        "saved_path": rendered.saved_path.map(|p| p.display().to_string()),
                        "pattern": geometry.pattern,
                        "sr_levels": sr_levels,
                        "saved_drawings_count": saved_drawings.len(),
                        "latest_candle": ohlcv.candles.last(),
                    });
                    Ok(CallToolResult::from_content([
                        ContentBlock::text(meta.to_string()),
                        ContentBlock::image_bytes(&rendered.png_bytes, "image/png"),
                    ]))
                },
            );
    }

    // ── 9. tv_smart_money ───────────────────────────────────────────────────
    {
        #[derive(Deserialize)]
        struct Args {
            symbol: String,
            #[serde(default)]
            exchange: Option<String>,
            #[serde(default = "default_1d")]
            timeframe: String,
            #[serde(default = "default_180")]
            bars: usize,
        }
        let st = Arc::clone(&state);
        builder = builder
            .annotate("tv_smart_money", ro_annotations("Smart Money Institutional Flow"))
            .tool_parse(
                "tv_smart_money",
                "Smart money / institutional accumulation & distribution analysis (MCDX + Banker Fund Oscillator + CMF20/MFI14/OBV consensus) on real TradingView OHLCV.",
                zod::object()
                    .field("symbol", zod::string().min(1))
                    .opt("exchange", zod::string())
                    .opt("timeframe", zod::string().default("1D"))
                    .opt("bars", zod::integer().min(60).max(500).default(180)),
                move |args: Args| -> Result<Value, ToolError> {
                    let tf = Timeframe::parse(&args.timeframe).map_err(map_err)?;
                    let (full, _, _) = resolve_symbol(&args.symbol, args.exchange.as_deref()).map_err(map_err)?;
                    let ohlcv = st.ws.fetch_ohlcv(&full, tf, args.bars, false).map_err(map_err)?;
                    analyze_smart_money(&ohlcv.symbol, &ohlcv.timeframe, &ohlcv.candles).map_err(map_err)
                },
            );
    }

    // ── 10. tv_fibonacci ────────────────────────────────────────────────────
    {
        #[derive(Deserialize)]
        struct Args {
            symbol: String,
            #[serde(default)]
            exchange: Option<String>,
            #[serde(default = "default_52w")]
            lookback: String,
        }
        let st = Arc::clone(&state);
        builder = builder
            .annotate("tv_fibonacci", ro_annotations("Universal Fibonacci Retracement"))
            .tool_parse(
                "tv_fibonacci",
                "Compute Fibonacci retracements (23.6%–78.6%) and extensions (127.2%–200%) for ANY TradingView symbol across 1M, 3M, 6M, 52W, or ALL lookback.",
                zod::object()
                    .field("symbol", zod::string().min(1))
                    .opt("exchange", zod::string())
                    .opt("lookback", zod::enumeration(&["1M", "3M", "6M", "52W", "ALL"]).default("52W")),
                move |args: Args| -> Result<Value, ToolError> {
                    build_fibonacci_retracement(&st.scanner, &args.symbol, args.exchange.as_deref(), &args.lookback)
                        .map_err(map_err)
                },
            );
    }

    // ── 11. tv_top_gainers & 12. tv_top_losers ──────────────────────────────
    for (tool_name, desc, ascending) in [
        (
            "tv_top_gainers",
            "USE WHEN: scanning for top momentum gainers. 1-POST server-side TradingView screener sorted by highest % change on any exchange and timeframe.",
            false,
        ),
        (
            "tv_top_losers",
            "USE WHEN: scanning for oversold / top losing assets. 1-POST server-side TradingView screener sorted by lowest % change (ascending BEFORE truncation).",
            true,
        ),
    ] {
        #[derive(Deserialize)]
        struct Args {
            #[serde(default = "default_binance")]
            exchange: String,
            #[serde(default = "default_15m")]
            timeframe: String,
            #[serde(default = "default_25")]
            limit: usize,
            #[serde(default)]
            min_volume: Option<f64>,
        }
        let st = Arc::clone(&state);
        builder = builder
            .annotate(tool_name, ro_annotations(tool_name))
            .tool_parse(
                tool_name,
                desc,
                zod::object()
                    .opt("exchange", zod::string().default("BINANCE"))
                    .opt("timeframe", zod::string().default("15m"))
                    .opt("limit", zod::integer().min(1).max(100).default(25))
                    .opt("min_volume", zod::number().min(0.0)),
                move |args: Args| -> Result<Value, ToolError> {
                    scan_movers(
                        &st.scanner,
                        &args.exchange,
                        &args.timeframe,
                        args.limit.clamp(1, 100),
                        ascending,
                        args.min_volume,
                    )
                    .map_err(map_err)
                },
            );
    }

    // ── 13. tv_bollinger_scan ───────────────────────────────────────────────
    {
        #[derive(Deserialize)]
        struct Args {
            #[serde(default = "default_binance")]
            exchange: String,
            #[serde(default = "default_4h")]
            timeframe: String,
            #[serde(default = "default_bbw")]
            bbw_threshold: f64,
            #[serde(default = "default_30")]
            limit: usize,
        }
        let st = Arc::clone(&state);
        builder = builder
            .annotate("tv_bollinger_scan", ro_annotations("Bollinger Band Squeeze Scanner"))
            .tool_parse(
                "tv_bollinger_scan",
                "Scan an exchange for Bollinger Band squeezes (tight volatility contraction below bbw_threshold) in 1 server-side POST.",
                zod::object()
                    .opt("exchange", zod::string().default("BINANCE"))
                    .opt("timeframe", zod::string().default("4h"))
                    .opt("bbw_threshold", zod::describe("Max BB width ratio (BB.upper - BB.lower)/SMA20, e.g. 0.04 = 4%", zod::number().min(0.001).max(0.5)).default(0.04))
                    .opt("limit", zod::integer().min(1).max(100).default(30)),
                move |args: Args| -> Result<Value, ToolError> {
                    scan_bollinger(
                        &st.scanner,
                        &args.exchange,
                        &args.timeframe,
                        args.bbw_threshold,
                        args.limit.clamp(1, 100),
                    )
                    .map_err(map_err)
                },
            );
    }

    // ── 14. tv_volume_breakout ──────────────────────────────────────────────
    {
        #[derive(Deserialize)]
        struct Args {
            #[serde(default = "default_nasdaq")]
            exchange: String,
            #[serde(default = "default_1d")]
            timeframe: String,
            #[serde(default = "default_2_0")]
            min_relative_volume: f64,
            #[serde(default = "default_2_0")]
            min_change_pct: f64,
            #[serde(default)]
            rsi_min: Option<f64>,
            #[serde(default)]
            rsi_max: Option<f64>,
            #[serde(default = "default_25")]
            limit: usize,
        }
        let st = Arc::clone(&state);
        builder = builder
            .annotate("tv_volume_breakout", ro_annotations("Volume Breakout Scanner"))
            .tool_parse(
                "tv_volume_breakout",
                "1-POST server-side scanner finding symbols with unusual relative volume (relative_volume_10d_calc >= min_relative_volume) and price breakout.",
                zod::object()
                    .opt("exchange", zod::string().default("NASDAQ"))
                    .opt("timeframe", zod::string().default("1D"))
                    .opt("min_relative_volume", zod::number().min(1.0).max(50.0).default(2.0))
                    .opt("min_change_pct", zod::number().min(-50.0).max(200.0).default(2.0))
                    .opt("rsi_min", zod::number().min(0.0).max(100.0))
                    .opt("rsi_max", zod::number().min(0.0).max(100.0))
                    .opt("limit", zod::integer().min(1).max(100).default(25)),
                move |args: Args| -> Result<Value, ToolError> {
                    scan_volume_breakout(
                        &st.scanner,
                        &args.exchange,
                        &args.timeframe,
                        args.min_relative_volume,
                        args.min_change_pct,
                        args.rsi_min,
                        args.rsi_max,
                        args.limit.clamp(1, 100),
                    )
                    .map_err(map_err)
                },
            );
    }

    // ── 15. tv_stock_screener ───────────────────────────────────────────────
    {
        #[derive(Deserialize)]
        struct Args {
            #[serde(default = "default_america")]
            country: String,
            #[serde(default = "default_common")]
            stock_type: String,
            #[serde(default = "default_true")]
            exclude_otc: bool,
            #[serde(default = "default_mcap")]
            sort_by: String,
            #[serde(default = "default_50")]
            limit: usize,
            #[serde(default)]
            min_market_cap: Option<f64>,
            #[serde(default)]
            sector: Option<String>,
        }
        let st = Arc::clone(&state);
        builder = builder
            .annotate("tv_stock_screener", ro_annotations("Global Stock Screener"))
            .tool_parse(
                "tv_stock_screener",
                "Global 67+ country equity screener (common, preferred, etf, reit, all) with OTC exclusion, sector & market cap filtering, and flexible sorting.",
                zod::object()
                    .opt("country", zod::describe("TradingView market e.g. america, canada, france, germany, uk, japan, hongkong", zod::string()).default("america"))
                    .opt("stock_type", zod::enumeration(&["common", "preferred", "etf", "reit", "all"]).default("common"))
                    .opt("exclude_otc", zod::boolean().default(true))
                    .opt("sort_by", zod::enumeration(&["market_cap", "dividend_yield", "change", "price", "volume", "relative_volume"]).default("market_cap"))
                    .opt("limit", zod::integer().min(1).max(500).default(50))
                    .opt("min_market_cap", zod::number().min(0.0))
                    .opt("sector", zod::string()),
                move |args: Args| -> Result<Value, ToolError> {
                    run_stock_screener(
                        &st.scanner,
                        &args.country,
                        &args.stock_type,
                        args.exclude_otc,
                        &args.sort_by,
                        args.limit.clamp(1, 500),
                        args.min_market_cap,
                        args.sector.as_deref(),
                    )
                    .map_err(map_err)
                },
            );
    }

    // ── 16. tv_custom_screener ──────────────────────────────────────────────
    {
        #[derive(Deserialize)]
        struct Args {
            market: String,
            columns: Vec<String>,
            #[serde(default)]
            filters: Vec<Value>,
            #[serde(default)]
            sort_by: Option<String>,
            #[serde(default = "default_desc")]
            sort_order: String,
            #[serde(default = "default_30")]
            limit: usize,
            #[serde(default)]
            offset: usize,
        }
        let st = Arc::clone(&state);
        builder = builder
            .annotate("tv_custom_screener", ro_annotations("Power-User Custom TradingView Screener"))
            .tool_parse(
                "tv_custom_screener",
                "Full power-user access to TradingView Scanner API: pass any market (america, crypto, futures, forex, cfd, france, canada, global...), any TradingView columns (remember daily has NO |1D suffix!), and any filter objects {left, operation, right}.",
                from_json_schema(json!({
                    "type": "object",
                    "required": ["market", "columns"],
                    "properties": {
                        "market": { "type": "string", "minLength": 1 },
                        "columns": { "type": "array", "items": { "type": "string", "minLength": 1 }, "minItems": 1, "maxItems": 80 },
                        "filters": { "type": "array", "items": { "type": "object" } },
                        "sort_by": { "type": "string" },
                        "sort_order": { "type": "string", "enum": ["asc", "desc"], "default": "desc" },
                        "limit": { "type": "integer", "minimum": 1, "maximum": 500, "default": 30 },
                        "offset": { "type": "integer", "minimum": 0, "maximum": 5000, "default": 0 }
                    }
                })),
                move |args: Args| -> Result<Value, ToolError> {
                    let mkt = args.market.trim().to_ascii_lowercase();
                    if !is_valid_screener_market(&mkt) {
                        return Err(map_err(TvError::new(
                            ErrorCode::InvalidExchange,
                            format!("Unknown scanner market '{mkt}'"),
                        )));
                    }
                    let limit = args.limit.clamp(1, 500);
                    let mut payload = json!({
                        "options": { "lang": "en" },
                        "columns": args.columns,
                        "range": [args.offset, args.offset + limit],
                    });
                    if !args.filters.is_empty() {
                        payload["filter"] = Value::Array(args.filters);
                    }
                    if let Some(sb) = args.sort_by.filter(|s| !s.trim().is_empty()) {
                        payload["sort"] = json!({
                            "sortBy": sb,
                            "sortOrder": args.sort_order,
                            "nullsFirst": false,
                        });
                    }
                    let resp = st.scanner.scan(&mkt, &payload).map_err(map_err)?;
                    let rows: Vec<Value> = resp
                        .data
                        .iter()
                        .map(|r| Value::Object(map_scan_row_fields(r, &args.columns)))
                        .collect();
                    Ok(json!({
                        "market": mkt,
                        "total_matches": resp.total_count,
                        "returned": rows.len(),
                        "rows": rows,
                    }))
                },
            );
    }

    // ── 17. tv_bulk_prices ──────────────────────────────────────────────────
    {
        #[derive(Deserialize)]
        struct Args {
            tickers: Vec<String>,
        }
        let st = Arc::clone(&state);
        builder = builder
            .annotate("tv_bulk_prices", ro_annotations("Bulk TradingView Quotes"))
            .tool_parse(
                "tv_bulk_prices",
                "Fast 1-POST bulk quote lookup across up to 2000 EXCHANGE:SYMBOL tickers via /global/scan with explicit not_found reporting.",
                zod::object().field(
                    "tickers",
                    zod::array(zod::string().min(1)).min(1).max(2000),
                ),
                move |args: Args| -> Result<Value, ToolError> {
                    let mut resolved = Vec::with_capacity(args.tickers.len());
                    for t in &args.tickers {
                        let (full, _, _) = resolve_symbol(t, None).map_err(map_err)?;
                        resolved.push(full);
                    }
                    let cols: Vec<String> = [
                        "name",
                        "description",
                        "close",
                        "change",
                        "change_abs",
                        "volume",
                        "market_cap_basic",
                        "currency",
                        "RSI",
                        "Recommend.All",
                    ]
                    .iter()
                    .map(|s| (*s).to_owned())
                    .collect();

                    let payload = json!({
                        "symbols": { "tickers": resolved, "query": { "types": [] } },
                        "columns": cols,
                        "range": [0, resolved.len()],
                    });
                    let resp = st.scanner.scan("global", &payload).map_err(map_err)?;
                    let found_set: HashSet<String> =
                        resp.data.iter().map(|r| r.s.to_ascii_uppercase()).collect();
                    let not_found: Vec<String> = resolved
                        .iter()
                        .filter(|s| !found_set.contains(&s.to_ascii_uppercase()))
                        .cloned()
                        .collect();
                    let rows: Vec<Value> = resp
                        .data
                        .iter()
                        .map(|r| Value::Object(map_scan_row_fields(r, &cols)))
                        .collect();
                    Ok(json!({
                        "requested": resolved.len(),
                        "returned": rows.len(),
                        "not_found": not_found,
                        "rows": rows,
                    }))
                },
            );
    }

    // ── 18. tv_market_snapshot ──────────────────────────────────────────────
    {
        let st = Arc::clone(&state);
        builder = builder
            .annotate("tv_market_snapshot", ro_annotations("Global Macro Market Snapshot"))
            .tool_typed(
                "tv_market_snapshot",
                "1-POST global macro snapshot across major indices (SPX, NDX, DJI, VIX, DXY), crypto (BTC, ETH, SOL), commodities (Gold, Silver, Oil), FX (EURUSD, USDJPY), and key ETFs (SPY, QQQ).",
                zod::object(),
                move |_args: &Value| -> Result<Value, ToolError> {
                    let tickers = vec![
                        "SP:SPX",
                        "NASDAQ:NDX",
                        "DJ:DJI",
                        "TVC:VIX",
                        "TVC:DXY",
                        "AMEX:SPY",
                        "NASDAQ:QQQ",
                        "BINANCE:BTCUSDT",
                        "BINANCE:ETHUSDT",
                        "BINANCE:SOLUSDT",
                        "TVC:GOLD",
                        "TVC:SILVER",
                        "TVC:USOIL",
                        "FX_IDC:EURUSD",
                        "FX_IDC:USDJPY",
                    ];
                    let cols: Vec<String> = [
                        "description",
                        "close",
                        "change",
                        "change_abs",
                        "RSI",
                        "Recommend.All",
                    ]
                    .iter()
                    .map(|s| (*s).to_owned())
                    .collect();
                    let payload = json!({
                        "symbols": { "tickers": tickers, "query": { "types": [] } },
                        "columns": cols,
                        "range": [0, tickers.len()],
                    });
                    let resp = st.scanner.scan("global", &payload).map_err(map_err)?;
                    let rows: Vec<Value> = resp
                        .data
                        .iter()
                        .map(|r| Value::Object(map_scan_row_fields(r, &cols)))
                        .collect();
                    Ok(json!({
                        "timestamp_utc": chrono::Utc::now().to_rfc3339(),
                        "count": rows.len(),
                        "snapshot": rows,
                    }))
                },
            );
    }

    // ── 19. tv_futures_overview ─────────────────────────────────────────────
    {
        #[derive(Deserialize)]
        struct Args {
            #[serde(default = "default_all")]
            category: String,
            #[serde(default = "default_30")]
            limit: usize,
        }
        let st = Arc::clone(&state);
        builder = builder
            .annotate("tv_futures_overview", ro_annotations("Futures Market Overview"))
            .tool_parse(
                "tv_futures_overview",
                "Overview of curated front-month futures contracts by category (all, equity_index, energy, metals, agriculture, rates, forex, crypto_futures).",
                zod::object()
                    .opt(
                        "category",
                        zod::enumeration(&[
                            "all",
                            "equity_index",
                            "energy",
                            "metals",
                            "agriculture",
                            "rates",
                            "forex",
                            "crypto_futures",
                        ])
                        .default("all"),
                    )
                    .opt("limit", zod::integer().min(1).max(60).default(30)),
                move |args: Args| -> Result<Value, ToolError> {
                    let mut syms: Vec<String> = Vec::new();
                    for (cat, list) in futures_categories() {
                        if args.category == "all" || *cat == args.category {
                            for &s in *list {
                                syms.push(s.to_owned());
                            }
                        }
                    }
                    syms.truncate(args.limit.clamp(1, 60));
                    let cols: Vec<String> = [
                        "description",
                        "close",
                        "change",
                        "change_abs",
                        "volume",
                        "RSI",
                        "ATR",
                        "Recommend.All",
                    ]
                    .iter()
                    .map(|s| (*s).to_owned())
                    .collect();
                    let payload = json!({
                        "symbols": { "tickers": syms, "query": { "types": [] } },
                        "columns": cols,
                        "range": [0, syms.len()],
                    });
                    let resp = st.scanner.scan("futures", &payload).map_err(map_err)?;
                    let rows: Vec<Value> = resp
                        .data
                        .iter()
                        .map(|r| Value::Object(map_scan_row_fields(r, &cols)))
                        .collect();
                    Ok(json!({
                        "category": args.category,
                        "returned": rows.len(),
                        "contracts": rows,
                    }))
                },
            );
    }

    // ── 20. tv_futures_movers ───────────────────────────────────────────────
    {
        #[derive(Deserialize)]
        struct Args {
            #[serde(default = "default_gainers")]
            direction: String,
            #[serde(default = "default_10_f64")]
            min_volume: f64,
            #[serde(default = "default_20")]
            limit: usize,
        }
        let st = Arc::clone(&state);
        builder = builder
            .annotate("tv_futures_movers", ro_annotations("Futures Top Movers"))
            .tool_parse(
                "tv_futures_movers",
                "Scan top gaining or losing futures contracts across major exchanges with minimum volume filter.",
                zod::object()
                    .opt("direction", zod::enumeration(&["gainers", "losers"]).default("gainers"))
                    .opt("min_volume", zod::number().min(0.0).default(10.0))
                    .opt("limit", zod::integer().min(1).max(50).default(20)),
                move |args: Args| -> Result<Value, ToolError> {
                    let cols: Vec<String> = [
                        "name",
                        "description",
                        "exchange",
                        "close",
                        "change",
                        "volume",
                        "RSI",
                        "Recommend.All",
                    ]
                    .iter()
                    .map(|s| (*s).to_owned())
                    .collect();
                    let order = if args.direction == "losers" { "asc" } else { "desc" };
                    let payload = json!({
                        "options": { "lang": "en" },
                        "columns": cols,
                        "filter": [
                            { "left": "volume", "operation": "egreater", "right": args.min_volume },
                            { "left": "change", "operation": "nempty" }
                        ],
                        "sort": { "sortBy": "change", "sortOrder": order, "nullsFirst": false },
                        "range": [0, args.limit.clamp(1, 50)],
                    });
                    let resp = st.scanner.scan("futures", &payload).map_err(map_err)?;
                    let rows: Vec<Value> = resp
                        .data
                        .iter()
                        .map(|r| Value::Object(map_scan_row_fields(r, &cols)))
                        .collect();
                    Ok(json!({
                        "direction": args.direction,
                        "total_available": resp.total_count,
                        "returned": rows.len(),
                        "contracts": rows,
                    }))
                },
            );
    }

    // ── 21. tv_backtest ─────────────────────────────────────────────────────
    {
        #[derive(Deserialize)]
        struct Args {
            symbol: String,
            strategy: String,
            #[serde(default)]
            exchange: Option<String>,
            #[serde(default = "default_1d")]
            timeframe: String,
            #[serde(default = "default_400")]
            bars: usize,
            #[serde(default = "default_10k")]
            initial_capital: f64,
            #[serde(default = "default_comm")]
            commission_pct: f64,
            #[serde(default = "default_slip")]
            slippage_pct: f64,
            #[serde(default)]
            include_trade_log: bool,
        }
        let st = Arc::clone(&state);
        builder = builder
            .annotate("tv_backtest", ro_annotations("Backtest Strategy on TradingView OHLCV"))
            .tool_parse(
                "tv_backtest",
                "Backtest a technical strategy (rsi, bollinger, macd, ema_cross, supertrend, donchian, rsi_pullback, keltner_breakout, triple_ema) directly on real TradingView WebSocket OHLCV bars with MTM drawdown, Sharpe, Calmar, and Buy-and-Hold benchmark.",
                zod::object()
                    .field("symbol", zod::string().min(1))
                    .field("strategy", zod::enumeration(ALL_STRATEGIES))
                    .opt("exchange", zod::string())
                    .opt("timeframe", zod::string().default("1D"))
                    .opt("bars", zod::integer().min(80).max(2000).default(400))
                    .opt("initial_capital", zod::number().min(1.0).default(10000.0))
                    .opt("commission_pct", zod::number().min(0.0).max(5.0).default(0.1))
                    .opt("slippage_pct", zod::number().min(0.0).max(5.0).default(0.05))
                    .opt("include_trade_log", zod::boolean().default(false)),
                move |args: Args| -> Result<Value, ToolError> {
                    let tf = Timeframe::parse(&args.timeframe).map_err(map_err)?;
                    let (full, _, _) = resolve_symbol(&args.symbol, args.exchange.as_deref()).map_err(map_err)?;
                    let ohlcv = st.ws.fetch_ohlcv(&full, tf, args.bars, false).map_err(map_err)?;
                    let cfg = BacktestConfig {
                        initial_capital: args.initial_capital,
                        commission_pct: args.commission_pct,
                        slippage_pct: args.slippage_pct,
                        bars_per_year: bars_per_year_for_tf(tf.canonical()),
                    };
                    let res = run_backtest(&ohlcv.candles, &args.strategy, cfg, args.include_trade_log)
                        .map_err(map_err)?;
                    Ok(json!({
                        "symbol": ohlcv.symbol,
                        "timeframe": ohlcv.timeframe,
                        "result": res,
                    }))
                },
            );
    }

    // ── 22. tv_compare_strategies ───────────────────────────────────────────
    {
        #[derive(Deserialize)]
        struct Args {
            symbol: String,
            #[serde(default)]
            exchange: Option<String>,
            #[serde(default = "default_1d")]
            timeframe: String,
            #[serde(default = "default_400")]
            bars: usize,
            #[serde(default = "default_10k")]
            initial_capital: f64,
        }
        let st = Arc::clone(&state);
        builder = builder
            .annotate("tv_compare_strategies", ro_annotations("Compare All 9 Backtest Strategies"))
            .tool_parse(
                "tv_compare_strategies",
                "Fetch TradingView OHLCV once and rank all 9 built-in strategies against Buy-and-Hold by Sharpe ratio and return.",
                zod::object()
                    .field("symbol", zod::string().min(1))
                    .opt("exchange", zod::string())
                    .opt("timeframe", zod::string().default("1D"))
                    .opt("bars", zod::integer().min(80).max(2000).default(400))
                    .opt("initial_capital", zod::number().min(1.0).default(10000.0)),
                move |args: Args| -> Result<Value, ToolError> {
                    let tf = Timeframe::parse(&args.timeframe).map_err(map_err)?;
                    let (full, _, _) = resolve_symbol(&args.symbol, args.exchange.as_deref()).map_err(map_err)?;
                    let ohlcv = st.ws.fetch_ohlcv(&full, tf, args.bars, false).map_err(map_err)?;
                    let cfg = BacktestConfig {
                        initial_capital: args.initial_capital,
                        commission_pct: 0.1,
                        slippage_pct: 0.05,
                        bars_per_year: bars_per_year_for_tf(tf.canonical()),
                    };
                    compare_all_strategies(&ohlcv.symbol, &ohlcv.timeframe, &ohlcv.candles, cfg)
                        .map_err(map_err)
                },
            );
    }

    // ── 23. tv_walk_forward ─────────────────────────────────────────────────
    {
        #[derive(Deserialize)]
        struct Args {
            symbol: String,
            strategy: String,
            #[serde(default)]
            exchange: Option<String>,
            #[serde(default = "default_1d")]
            timeframe: String,
            #[serde(default = "default_600")]
            bars: usize,
            #[serde(default = "default_3")]
            n_splits: usize,
            #[serde(default = "default_train_ratio")]
            train_ratio: f64,
        }
        let st = Arc::clone(&state);
        builder = builder
            .annotate("tv_walk_forward", ro_annotations("Walk-Forward Out-of-Sample Backtest"))
            .tool_parse(
                "tv_walk_forward",
                "Run multi-fold walk-forward out-of-sample validation on TradingView OHLCV to detect overfitting and score strategy robustness.",
                zod::object()
                    .field("symbol", zod::string().min(1))
                    .field("strategy", zod::enumeration(ALL_STRATEGIES))
                    .opt("exchange", zod::string())
                    .opt("timeframe", zod::string().default("1D"))
                    .opt("bars", zod::integer().min(200).max(2500).default(600))
                    .opt("n_splits", zod::integer().min(2).max(6).default(3))
                    .opt("train_ratio", zod::number().min(0.5).max(0.85).default(0.7)),
                move |args: Args| -> Result<Value, ToolError> {
                    let tf = Timeframe::parse(&args.timeframe).map_err(map_err)?;
                    let (full, _, _) = resolve_symbol(&args.symbol, args.exchange.as_deref()).map_err(map_err)?;
                    let ohlcv = st.ws.fetch_ohlcv(&full, tf, args.bars, false).map_err(map_err)?;
                    let cfg = BacktestConfig {
                        initial_capital: 10_000.0,
                        commission_pct: 0.1,
                        slippage_pct: 0.05,
                        bars_per_year: bars_per_year_for_tf(tf.canonical()),
                    };
                    run_walk_forward(
                        &ohlcv.symbol,
                        &ohlcv.timeframe,
                        &ohlcv.candles,
                        &args.strategy,
                        cfg,
                        args.n_splits,
                        args.train_ratio,
                    )
                    .map_err(map_err)
                },
            );
    }

    // ── 24. tv_pine_validate ────────────────────────────────────────────────
    {
        #[derive(Deserialize)]
        struct Args {
            source: String,
        }
        let st = Arc::clone(&state);
        builder = builder
            .annotate("tv_pine_validate", ro_annotations("TradingView Pine Script Compiler"))
            .tool_parse(
                "tv_pine_validate",
                "Compile & validate any Pine Script (v4/v5/v6) directly against TradingView's official pine-facade compiler; returns exact compilation errors or script metadata.",
                zod::object().field("source", zod::describe("Full Pine Script source code", zod::string().min(5))),
                move |args: Args| -> Result<Value, ToolError> {
                    st.account.validate_pine(&args.source).map_err(map_err)
                },
            );
    }

    // ── 25. tv_pine_templates ───────────────────────────────────────────────
    {
        #[derive(Deserialize)]
        struct Args {
            action: String,
            #[serde(default)]
            name: Option<String>,
            #[serde(default)]
            source: Option<String>,
        }
        let st = Arc::clone(&state);
        builder = builder
            .annotate(
                "tv_pine_templates",
                ToolAnnotations::new()
                    .title("Pine Script Local Templates")
                    .read_only(false)
                    .destructive(false),
            )
            .tool_parse(
                "tv_pine_templates",
                "List, read, save, or validate local Pine Script templates (includes pilot-ta, pilot-overlay, pilot-auto-sr).",
                zod::object()
                    .field("action", zod::enumeration(&["list", "read", "save", "validate"]))
                    .opt("name", zod::string())
                    .opt("source", zod::string()),
                move |args: Args| -> Result<Value, ToolError> {
                    match args.action.as_str() {
                        "list" => st.account.list_pine_templates().map_err(map_err),
                        "read" => {
                            let name = args
                                .name
                                .as_deref()
                                .ok_or_else(|| ToolError::invalid_input("name is required for action=read"))?;
                            st.account.read_pine_template(name).map_err(map_err)
                        }
                        "save" => {
                            let name = args
                                .name
                                .as_deref()
                                .ok_or_else(|| ToolError::invalid_input("name is required for action=save"))?;
                            let src = args
                                .source
                                .as_deref()
                                .ok_or_else(|| ToolError::invalid_input("source is required for action=save"))?;
                            st.account.save_pine_template(name, src).map_err(map_err)
                        }
                        "validate" => {
                            let name = args
                                .name
                                .as_deref()
                                .ok_or_else(|| ToolError::invalid_input("name is required for action=validate"))?;
                            let tpl = st.account.read_pine_template(name).map_err(map_err)?;
                            let src = tpl
                                .get("source")
                                .and_then(|v| v.as_str())
                                .unwrap_or("");
                            st.account.validate_pine(src).map_err(map_err)
                        }
                        other => Err(ToolError::invalid_input(format!("Unsupported action '{other}'"))),
                    }
                },
            );
    }

    // ── 26. tv_watchlists ───────────────────────────────────────────────────
    {
        #[derive(Deserialize)]
        struct Args {
            action: String,
            #[serde(default)]
            list_id: Option<String>,
            #[serde(default)]
            name: Option<String>,
            #[serde(default)]
            symbols: Vec<String>,
        }
        let st = Arc::clone(&state);
        builder = builder
            .annotate(
                "tv_watchlists",
                ToolAnnotations::new()
                    .title("TradingView Account Watchlists")
                    .read_only(false)
                    .destructive(true)
                    .open_world(true),
            )
            .tool_parse(
                "tv_watchlists",
                "Manage your real TradingView account watchlists via REST API: list, create, add_symbols, remove_symbols, delete.",
                zod::object()
                    .field("action", zod::enumeration(&["list", "create", "add_symbols", "remove_symbols", "delete"]))
                    .opt("list_id", zod::describe("Watchlist ID from action=list", zod::string()))
                    .opt("name", zod::describe("Watchlist name (for action=create)", zod::string()))
                    .opt("symbols", zod::describe("Tickers e.g. ['NASDAQ:NVDA', 'BINANCE:BTCUSDT']", zod::array(zod::string()))),
                move |args: Args| -> Result<Value, ToolError> {
                    match args.action.as_str() {
                        "list" => st.account.list_watchlists().map_err(map_err),
                        "create" => {
                            let name = args
                                .name
                                .as_deref()
                                .ok_or_else(|| ToolError::invalid_input("name is required for action=create"))?;
                            st.account.create_watchlist(name, &args.symbols).map_err(map_err)
                        }
                        "add_symbols" => {
                            let id = args
                                .list_id
                                .as_deref()
                                .ok_or_else(|| ToolError::invalid_input("list_id is required for action=add_symbols"))?;
                            st.account.append_watchlist_symbols(id, &args.symbols).map_err(map_err)
                        }
                        "remove_symbols" => {
                            let id = args
                                .list_id
                                .as_deref()
                                .ok_or_else(|| ToolError::invalid_input("list_id is required for action=remove_symbols"))?;
                            st.account.remove_watchlist_symbols(id, &args.symbols).map_err(map_err)
                        }
                        "delete" => {
                            let id = args
                                .list_id
                                .as_deref()
                                .ok_or_else(|| ToolError::invalid_input("list_id is required for action=delete"))?;
                            st.account.delete_watchlist(id).map_err(map_err)
                        }
                        other => Err(ToolError::invalid_input(format!("Unsupported action '{other}'"))),
                    }
                },
            );
    }

    // ── 27. tv_browser_status (100% Rust Obscura) ───────────────────────────
    {
        let st = Arc::clone(&state);
        builder = builder
            .annotate("tv_browser_status", ro_annotations("Obscura Rust Browser Status"))
            .tool_typed(
                "tv_browser_status",
                "Inspect the lazy 100% Rust Obscura browser engine: running state, PID, uptime, idle seconds, URL, and TradingView auth status.",
                zod::object(),
                move |_args: &Value| -> Result<Value, ToolError> {
                    Ok(st.browser.status())
                },
            );
    }

    // ── 28. tv_browser_control (100% Rust Obscura) ──────────────────────────
    {
        #[derive(Deserialize)]
        struct Args {
            action: String,
            #[serde(default)]
            symbol: Option<String>,
            #[serde(default)]
            timeframe: Option<String>,
        }
        let st = Arc::clone(&state);
        builder = builder
            .annotate(
                "tv_browser_control",
                ToolAnnotations::new()
                    .title("Obscura Rust Browser Lifecycle & Navigation")
                    .read_only(false)
                    .destructive(false)
                    .open_world(true),
            )
            .tool_parse(
                "tv_browser_control",
                "Control the lazy 100% Rust Obscura browser (start, stop, restart, navigate, reload) via pure-Rust CDP flat-session with --stealth and automatic popup removal.",
                zod::object()
                    .field("action", zod::enumeration(&["start", "stop", "restart", "navigate", "reload"]))
                    .opt("symbol", zod::string())
                    .opt("timeframe", zod::string()),
                move |args: Args| -> Result<Value, ToolError> {
                    match args.action.as_str() {
                        "start" => st.browser.start_or_ensure(None).map_err(map_err),
                        "stop" => Ok(st.browser.shutdown_now()),
                        "restart" => {
                            let _ = st.browser.shutdown_now();
                            st.browser.start_or_ensure(None).map_err(map_err)
                        }
                        "navigate" => {
                            let sym = args.symbol.as_deref().ok_or_else(|| {
                                ToolError::invalid_input("symbol is required for action=navigate")
                            })?;
                            st.browser
                                .navigate(sym, args.timeframe.as_deref())
                                .map_err(map_err)
                        }
                        "reload" => st.browser.reload().map_err(map_err),
                        other => Err(ToolError::invalid_input(format!("Unsupported action '{other}'"))),
                    }
                },
            );
    }

    // ── 29. tv_browser_screenshot (100% Rust Obscura) ───────────────────────
    {
        #[derive(Deserialize)]
        struct Args {
            #[serde(default)]
            target: Option<String>,
            #[serde(default = "default_true")]
            clean_popups: bool,
            #[serde(default)]
            filename: Option<String>,
        }
        let st = Arc::clone(&state);
        builder = builder
            .annotate("tv_browser_screenshot", write_annotations("Obscura TradingView Web Screenshot"))
            .tool_result_parse(
                "tv_browser_screenshot",
                "Capture a 1920x1080 screenshot via 100% Rust Obscura (optionally navigating to a TradingView symbol page or https://*.tradingview.com URL and stripping popups/ads). For multi-pane OHLCV candlestick charts with S/R/trendlines/RSI/MACD, use tv_chart_render or tv_full_chart_analysis.",
                zod::object()
                    .opt("target", zod::describe("Symbol (e.g. NASDAQ:NVDA) or https://*.tradingview.com URL", zod::string()))
                    .opt("clean_popups", zod::boolean().default(true))
                    .opt("filename", zod::string()),
                move |args: Args| -> Result<CallToolResult, ToolError> {
                    let (png_bytes, meta) = st
                        .browser
                        .capture_screenshot(
                            args.target.as_deref(),
                            args.clean_popups,
                            args.filename.as_deref(),
                        )
                        .map_err(map_err)?;
                    Ok(CallToolResult::from_content([
                        ContentBlock::text(meta.to_string()),
                        ContentBlock::image_bytes(&png_bytes, "image/png"),
                    ]))
                },
            );
    }

    // ── 30. tv_obscura_intel (100% Rust Obscura TradingView Web Intel) ──────
    {
        #[derive(Deserialize)]
        struct Args {
            symbol: String,
            #[serde(default = "default_forecast")]
            section: String,
        }
        let st = Arc::clone(&state);
        builder = builder
            .annotate("tv_obscura_intel", ro_annotations("Obscura TradingView Forecast, News & Ideas"))
            .tool_parse(
                "tv_obscura_intel",
                "Use 100% Rust Obscura (--stealth, zero Chrome) to extract live TradingView Web intelligence with automatic popup/ad removal: Wall Street 1Y analyst price targets & ratings (section='forecast'), latest news ('news'), community trade ideas ('ideas'), financials ('financials'), or overview ('overview').",
                zod::object()
                    .field("symbol", zod::string().min(1))
                    .opt("section", zod::enumeration(&["forecast", "news", "ideas", "financials", "overview"]).default("forecast")),
                move |args: Args| -> Result<Value, ToolError> {
                    st.browser
                        .fetch_tradingview_intel(&args.symbol, &args.section)
                        .map_err(map_err)
                },
            );
    }

    // ── 31. tv_draw (Persistent S/R, Zones, Trendlines, Fibo, Positions) ────
    {
        #[derive(Deserialize)]
        struct Args {
            action: String,
            symbol: String,
            #[serde(default = "default_1d")]
            timeframe: String,
            #[serde(default)]
            id: Option<String>,
            #[serde(default)]
            role: Option<String>,
            #[serde(default)]
            price: Option<f64>,
            #[serde(default)]
            low: Option<f64>,
            #[serde(default)]
            high: Option<f64>,
            #[serde(default)]
            time1: Option<i64>,
            #[serde(default)]
            price1: Option<f64>,
            #[serde(default)]
            time2: Option<i64>,
            #[serde(default)]
            price2: Option<f64>,
            #[serde(default)]
            direction: Option<String>,
            #[serde(default)]
            entry: Option<f64>,
            #[serde(default)]
            stop_loss: Option<f64>,
            #[serde(default)]
            take_profit_1: Option<f64>,
            #[serde(default)]
            take_profit_2: Option<f64>,
            #[serde(default)]
            label: Option<String>,
            #[serde(default)]
            auto_only: bool,
        }
        let st = Arc::clone(&state);
        builder = builder
            .annotate(
                "tv_draw",
                ToolAnnotations::new()
                    .title("Persistent Chart Drawings (S/R, Zones, Trendlines, Fibo, Positions)")
                    .read_only(false)
                    .destructive(false),
            )
            .tool_parse(
                "tv_draw",
                "Draw and persist technical levels on any symbol (automatically rendered by tv_chart_render and tv_full_chart_analysis): auto_sr (auto-detect & save ATR S/R zones + dominant trendlines), add_horizontal, add_zone, add_trendline, add_fib, add_position (Long/Short SL/TP box), list, remove, clear.",
                zod::object()
                    .field("action", zod::enumeration(&["auto_sr", "add_horizontal", "add_zone", "add_trendline", "add_fib", "add_position", "list", "remove", "clear"]))
                    .field("symbol", zod::string().min(1))
                    .opt("timeframe", zod::string().default("1D"))
                    .opt("id", zod::string())
                    .opt("role", zod::string())
                    .opt("price", zod::number())
                    .opt("low", zod::number())
                    .opt("high", zod::number())
                    .opt("time1", zod::integer())
                    .opt("price1", zod::number())
                    .opt("time2", zod::integer())
                    .opt("price2", zod::number())
                    .opt("direction", zod::enumeration(&["LONG", "SHORT"]))
                    .opt("entry", zod::number())
                    .opt("stop_loss", zod::number())
                    .opt("take_profit_1", zod::number())
                    .opt("take_profit_2", zod::number())
                    .opt("label", zod::string())
                    .opt("auto_only", zod::boolean().default(false)),
                move |args: Args| -> Result<Value, ToolError> {
                    let (full, _, _) = resolve_symbol(&args.symbol, None).map_err(map_err)?;
                    match args.action.as_str() {
                        "list" => {
                            let items = st.drawings.list(&full);
                            Ok(drawings_to_json(&full, &items))
                        }
                        "auto_sr" => {
                            let tf = Timeframe::parse(&args.timeframe).map_err(map_err)?;
                            let ohlcv = st.ws.fetch_ohlcv(&full, tf, 260, false).map_err(map_err)?;
                            let (sh, sl, sr_levels, last_atr) = extract_swings_and_sr(&ohlcv.candles);
                            let geo = detect_chart_geometry(&ohlcv.candles, &sh, &sl);
                            let band = (last_atr * 0.32).max(ohlcv.candles.last().unwrap().close * 0.003);
                            let mut auto_objs = Vec::new();
                            for lvl in sr_levels.iter().take(5) {
                                auto_objs.push(DrawingObject::Zone {
                                    id: make_drawing_id(&lvl.kind),
                                    low: round4(lvl.price - band),
                                    high: round4(lvl.price + band),
                                    role: lvl.kind.clone(),
                                    label: Some(format!("{} {} ({}x)", lvl.kind.to_ascii_uppercase(), round2(lvl.price), lvl.touches)),
                                    auto: true,
                                });
                            }
                            if let Some(ref tl) = geo.resistance_trendline {
                                auto_objs.push(DrawingObject::Trendline {
                                    id: make_drawing_id("tl_res"),
                                    time1: tl.time1,
                                    price1: tl.price1,
                                    time2: tl.time2,
                                    price2: tl.price2,
                                    role: "resistance".to_owned(),
                                    extend_right: true,
                                    label: Some("Auto Resistance TL".to_owned()),
                                    auto: true,
                                });
                            }
                            if let Some(ref tl) = geo.support_trendline {
                                auto_objs.push(DrawingObject::Trendline {
                                    id: make_drawing_id("tl_sup"),
                                    time1: tl.time1,
                                    price1: tl.price1,
                                    time2: tl.time2,
                                    price2: tl.price2,
                                    role: "support".to_owned(),
                                    extend_right: true,
                                    label: Some("Auto Support TL".to_owned()),
                                    auto: true,
                                });
                            }
                            let added = st.drawings.replace_auto(&full, auto_objs).map_err(map_err)?;
                            Ok(json!({
                                "symbol": full,
                                "timeframe": tf.canonical(),
                                "pattern": geo.pattern,
                                "auto_drawings_saved": added,
                                "drawings": st.drawings.list(&full),
                            }))
                        }
                        "add_horizontal" => {
                            let price = args.price.ok_or_else(|| ToolError::invalid_input("price is required"))?;
                            let role = args.role.unwrap_or_else(|| "level".to_owned());
                            let obj = DrawingObject::Horizontal {
                                id: make_drawing_id("hline"),
                                price,
                                role,
                                label: args.label,
                                auto: false,
                            };
                            let saved = st.drawings.add(&full, obj).map_err(map_err)?;
                            Ok(json!({ "symbol": full, "added": saved }))
                        }
                        "add_zone" => {
                            let low = args.low.ok_or_else(|| ToolError::invalid_input("low is required"))?;
                            let high = args.high.ok_or_else(|| ToolError::invalid_input("high is required"))?;
                            let role = args.role.unwrap_or_else(|| "support".to_owned());
                            let obj = DrawingObject::Zone {
                                id: make_drawing_id("zone"),
                                low,
                                high,
                                role,
                                label: args.label,
                                auto: false,
                            };
                            let saved = st.drawings.add(&full, obj).map_err(map_err)?;
                            Ok(json!({ "symbol": full, "added": saved }))
                        }
                        "add_trendline" => {
                            let t1 = args.time1.ok_or_else(|| ToolError::invalid_input("time1 is required"))?;
                            let p1 = args.price1.ok_or_else(|| ToolError::invalid_input("price1 is required"))?;
                            let t2 = args.time2.ok_or_else(|| ToolError::invalid_input("time2 is required"))?;
                            let p2 = args.price2.ok_or_else(|| ToolError::invalid_input("price2 is required"))?;
                            let obj = DrawingObject::Trendline {
                                id: make_drawing_id("tline"),
                                time1: t1,
                                price1: p1,
                                time2: t2,
                                price2: p2,
                                role: args.role.unwrap_or_else(|| "support".to_owned()),
                                extend_right: true,
                                label: args.label,
                                auto: false,
                            };
                            let saved = st.drawings.add(&full, obj).map_err(map_err)?;
                            Ok(json!({ "symbol": full, "added": saved }))
                        }
                        "add_fib" => {
                            let high = args.high.ok_or_else(|| ToolError::invalid_input("high is required"))?;
                            let low = args.low.ok_or_else(|| ToolError::invalid_input("low is required"))?;
                            let obj = DrawingObject::FibRetracement {
                                id: make_drawing_id("fib"),
                                high,
                                low,
                                label: args.label,
                                auto: false,
                            };
                            let saved = st.drawings.add(&full, obj).map_err(map_err)?;
                            Ok(json!({ "symbol": full, "added": saved }))
                        }
                        "add_position" => {
                            let direction = args.direction.unwrap_or_else(|| "LONG".to_owned());
                            let entry = args.entry.ok_or_else(|| ToolError::invalid_input("entry is required"))?;
                            let stop_loss = args.stop_loss.ok_or_else(|| ToolError::invalid_input("stop_loss is required"))?;
                            let take_profit_1 = args.take_profit_1.ok_or_else(|| ToolError::invalid_input("take_profit_1 is required"))?;
                            let obj = DrawingObject::Position {
                                id: make_drawing_id("pos"),
                                direction,
                                entry,
                                stop_loss,
                                take_profit_1,
                                take_profit_2: args.take_profit_2,
                                label: args.label,
                                auto: false,
                            };
                            let saved = st.drawings.add(&full, obj).map_err(map_err)?;
                            Ok(json!({ "symbol": full, "added": saved }))
                        }
                        "remove" => {
                            let id = args.id.as_deref().ok_or_else(|| ToolError::invalid_input("id is required"))?;
                            let removed = st.drawings.remove(&full, id).map_err(map_err)?;
                            Ok(json!({ "symbol": full, "id": id, "removed": removed }))
                        }
                        "clear" => {
                            let count = st.drawings.clear(&full, args.auto_only).map_err(map_err)?;
                            Ok(json!({ "symbol": full, "cleared": count, "auto_only": args.auto_only }))
                        }
                        other => Err(ToolError::invalid_input(format!("Unsupported action '{other}'"))),
                    }
                },
            );
    }

    // ── 32. tv_favorites (Symbols, Color Flags, Timeframes, Presets) ────────
    {
        #[derive(Deserialize)]
        struct Args {
            action: String,
            #[serde(default)]
            symbol: Option<String>,
            #[serde(default)]
            flag_color: Option<String>,
            #[serde(default)]
            timeframes: Vec<String>,
            #[serde(default)]
            indicators: Vec<String>,
            #[serde(default)]
            preset_name: Option<String>,
            #[serde(default = "default_true")]
            show_emas: bool,
            #[serde(default = "default_true")]
            show_bb: bool,
            #[serde(default = "default_true")]
            show_volume: bool,
            #[serde(default = "default_true")]
            show_rsi: bool,
            #[serde(default = "default_true")]
            show_macd: bool,
            #[serde(default = "default_true")]
            show_sr_zones: bool,
            #[serde(default = "default_true")]
            show_trendlines: bool,
            #[serde(default)]
            show_fibonacci: bool,
            #[serde(default = "default_true")]
            show_setup_box: bool,
            #[serde(default = "default_140")]
            visible_bars: usize,
        }
        let st = Arc::clone(&state);
        builder = builder
            .annotate(
                "tv_favorites",
                ToolAnnotations::new()
                    .title("TradingView Workspace Favorites & Presets")
                    .read_only(false)
                    .destructive(false),
            )
            .tool_parse(
                "tv_favorites",
                "Manage TradingView workspace favorites: favorite symbols & color flags (red/blue/green/orange/purple), favorite timeframes, favorite indicators, and visual chart presets (full, swing, scalping, clean, or custom).",
                zod::object()
                    .field("action", zod::enumeration(&["list", "add_symbol", "remove_symbol", "set_timeframes", "set_indicators", "save_preset"]))
                    .opt("symbol", zod::string())
                    .opt("flag_color", zod::enumeration(&["red", "blue", "green", "orange", "purple"]))
                    .opt("timeframes", zod::array(zod::string()))
                    .opt("indicators", zod::array(zod::string()))
                    .opt("preset_name", zod::string())
                    .opt("show_emas", zod::boolean().default(true))
                    .opt("show_bb", zod::boolean().default(true))
                    .opt("show_volume", zod::boolean().default(true))
                    .opt("show_rsi", zod::boolean().default(true))
                    .opt("show_macd", zod::boolean().default(true))
                    .opt("show_sr_zones", zod::boolean().default(true))
                    .opt("show_trendlines", zod::boolean().default(true))
                    .opt("show_fibonacci", zod::boolean().default(false))
                    .opt("show_setup_box", zod::boolean().default(true))
                    .opt("visible_bars", zod::integer().min(25).max(260).default(140)),
                move |args: Args| -> Result<Value, ToolError> {
                    match args.action.as_str() {
                        "list" => Ok(st.favorites.summary()),
                        "add_symbol" => {
                            let sym = args.symbol.as_deref().ok_or_else(|| ToolError::invalid_input("symbol is required"))?;
                            let (full, _, _) = resolve_symbol(sym, None).map_err(map_err)?;
                            st.favorites.add_symbol(&full, args.flag_color.as_deref()).map_err(map_err)
                        }
                        "remove_symbol" => {
                            let sym = args.symbol.as_deref().ok_or_else(|| ToolError::invalid_input("symbol is required"))?;
                            let (full, _, _) = resolve_symbol(sym, None).map_err(map_err)?;
                            st.favorites.remove_symbol(&full, args.flag_color.as_deref()).map_err(map_err)
                        }
                        "set_timeframes" => st.favorites.set_timeframes(args.timeframes).map_err(map_err),
                        "set_indicators" => st.favorites.set_indicators(args.indicators).map_err(map_err),
                        "save_preset" => {
                            let name = args.preset_name.ok_or_else(|| ToolError::invalid_input("preset_name is required"))?;
                            let p = ChartPreset {
                                name,
                                show_emas: args.show_emas,
                                show_bb: args.show_bb,
                                show_volume: args.show_volume,
                                show_rsi: args.show_rsi,
                                show_macd: args.show_macd,
                                show_sr_zones: args.show_sr_zones,
                                show_trendlines: args.show_trendlines,
                                show_fibonacci: args.show_fibonacci,
                                show_setup_box: args.show_setup_box,
                                visible_bars: args.visible_bars,
                            };
                            st.favorites.save_preset(p).map_err(map_err)
                        }
                        other => Err(ToolError::invalid_input(format!("Unsupported action '{other}'"))),
                    }
                },
            );
    }

    // ── 33. tv_full_chart_analysis (Master Autonomous Graphical Analyst) ────
    {
        #[derive(Deserialize)]
        struct Args {
            symbol: String,
            #[serde(default)]
            exchange: Option<String>,
            #[serde(default = "default_1d")]
            timeframe: String,
            #[serde(default = "default_full")]
            preset: String,
            #[serde(default = "default_true")]
            persist_drawings: bool,
            #[serde(default)]
            include_obscura_forecast: bool,
            #[serde(default)]
            save_to_db: bool,
            #[serde(default = "default_auto")]
            engine: String,
        }
        let st = Arc::clone(&state);
        builder = builder
            .annotate("tv_full_chart_analysis", write_annotations("Full Autonomous Graphical Analysis + Real TradingView Chart"))
            .tool_result_parse(
                "tv_full_chart_analysis",
                "MASTER TOOL: Perform a complete 100% Rust graphical & technical analysis on any symbol: 5-TF MTF alignment + WebSocket OHLCV + fractal swings + OLS trend + ATR S/R zones + dominant trendlines + chart pattern detection + divergences + candlestick patterns + Fibonacci Golden Pocket + Smart Money + ATR Long/Short Trade Setup + optional Obscura Wall Street analyst forecast + optional PostgreSQL archiving (save_to_db=true) + 1920x1080 annotated PNG returned inline (REAL TradingView.com chart via Obscura when installed, or native Rust fallback via engine='native').",
                zod::object()
                    .field("symbol", zod::string().min(1))
                    .opt("exchange", zod::string())
                    .opt("timeframe", zod::string().default("1D"))
                    .opt("preset", zod::string().default("full"))
                    .opt("persist_drawings", zod::boolean().default(true))
                    .opt("include_obscura_forecast", zod::boolean().default(false))
                    .opt("save_to_db", zod::boolean().default(false))
                    .opt("engine", zod::enumeration(&["auto", "obscura", "native"]).default("auto")),
                move |args: Args| -> Result<CallToolResult, ToolError> {
                    let tf = Timeframe::parse(&args.timeframe).map_err(map_err)?;
                    let (full, _, _) = resolve_symbol(&args.symbol, args.exchange.as_deref()).map_err(map_err)?;
                    let preset = st.favorites.get_preset(&args.preset);

                    // 1. Multi-timeframe alignment (1-POST)
                    let mtf = build_multi_timeframe_analysis(&st.scanner, &st.index, &full, None)
                        .unwrap_or_else(|e| e.to_envelope());
                    let verdict = mtf
                        .get("final_verdict")
                        .and_then(|v| v.as_str())
                        .unwrap_or("HOLD")
                        .to_owned();

                    // 2. Real TradingView WebSocket OHLCV (340 bars for EMA200 warmup + structure)
                    let ohlcv = st.ws.fetch_ohlcv(&full, tf, 340, false).map_err(map_err)?;
                    let chart_struct = analyze_ohlcv_bars(&ohlcv.symbol, &ohlcv.timeframe, &ohlcv.candles)
                        .map_err(map_err)?;
                    let smart_money = analyze_smart_money(&ohlcv.symbol, &ohlcv.timeframe, &ohlcv.candles)
                        .unwrap_or(Value::Null);
                    let (swing_highs, swing_lows, sr_levels, last_atr) = extract_swings_and_sr(&ohlcv.candles);
                    let geometry = detect_chart_geometry(&ohlcv.candles, &swing_highs, &swing_lows);

                    // 3. Build ATR-anchored directional trade setup overlay
                    let last_close = ohlcv.candles.last().unwrap().close;
                    let risk_unit = last_atr.max(last_close * 0.015);
                    let is_short = verdict == "SHORT"
                        || (verdict == "HOLD"
                            && chart_struct
                                .get("composite")
                                .and_then(|c| c.get("signal"))
                                .and_then(|s| s.as_str())
                                .is_some_and(|s| s.contains("SELL")));
                    let setup_overlay = if is_short {
                        let stop = round4(last_close + 1.5 * risk_unit);
                        let tp1 = round4((last_close - 2.25 * risk_unit).max(0.01));
                        let tp2 = round4((last_close - 3.75 * risk_unit).max(0.01));
                        TradeSetupOverlay {
                            direction: "SHORT".to_owned(),
                            entry: round4(last_close),
                            stop_loss: stop,
                            target_1: tp1,
                            target_2: Some(tp2),
                        }
                    } else {
                        let stop = round4((last_close - 1.5 * risk_unit).max(0.01));
                        let tp1 = round4(last_close + 2.25 * risk_unit);
                        let tp2 = round4(last_close + 3.75 * risk_unit);
                        TradeSetupOverlay {
                            direction: "LONG".to_owned(),
                            entry: round4(last_close),
                            stop_loss: stop,
                            target_1: tp1,
                            target_2: Some(tp2),
                        }
                    };

                    // 4. Optional persistent auto drawings save
                    if args.persist_drawings {
                        let band = (last_atr * 0.32).max(last_close * 0.003);
                        let mut auto_objs = Vec::new();
                        for lvl in sr_levels.iter().take(4) {
                            auto_objs.push(DrawingObject::Zone {
                                id: make_drawing_id(&lvl.kind),
                                low: round4(lvl.price - band),
                                high: round4(lvl.price + band),
                                role: lvl.kind.clone(),
                                label: Some(format!("{} {} ({}x)", lvl.kind.to_ascii_uppercase(), round2(lvl.price), lvl.touches)),
                                auto: true,
                            });
                        }
                        let _ = st.drawings.replace_auto(&ohlcv.symbol, auto_objs);
                    }

                    // 5. Optional Obscura Wall Street analyst forecast (with auto implied upside %)
                    let obscura_forecast = if args.include_obscura_forecast {
                        st.browser
                            .fetch_tradingview_intel(&ohlcv.symbol, "forecast")
                            .ok()
                            .map(|mut val| {
                                if let Some(pt_str) = val
                                    .get("data")
                                    .and_then(|d| d.get("price_target"))
                                    .and_then(|v| v.as_str())
                                    && let Ok(pt) = pt_str.replace(',', "").parse::<f64>()
                                    && last_close > 0.0
                                {
                                    let upside = round2((pt - last_close) / last_close * 100.0);
                                    if let Some(dobj) = val.get_mut("data").and_then(|d| d.as_object_mut()) {
                                        dobj.insert("implied_upside_pct".to_owned(), json!(upside));
                                    }
                                }
                                val
                            })
                    } else {
                        None
                    };

                    // 6. Render 1920x1080 annotated multi-pane chart PNG
                    let comp_sig = chart_struct
                        .get("composite")
                        .and_then(|c| c.get("signal"))
                        .and_then(|s| s.as_str())
                        .unwrap_or("NEUTRAL");
                    let badge = format!("MTF: {verdict} | TA: {comp_sig}");
                    let manual_drawings: Vec<DrawingObject> = st
                        .drawings
                        .list(&ohlcv.symbol)
                        .into_iter()
                        .filter(|d| !d.is_auto())
                        .collect();

                    let opts = ChartRenderOptions {
                        show_emas: preset.show_emas,
                        show_bb: preset.show_bb,
                        show_volume: preset.show_volume,
                        show_rsi: preset.show_rsi,
                        show_macd: preset.show_macd,
                        show_sr_zones: preset.show_sr_zones,
                        show_trendlines: preset.show_trendlines,
                        show_fibonacci: preset.show_fibonacci,
                        show_swings: true,
                        sr_levels: sr_levels.clone(),
                        swing_highs,
                        swing_lows,
                        geometry: Some(geometry.clone()),
                        trade_setup: if preset.show_setup_box {
                            Some(setup_overlay.clone())
                        } else {
                            None
                        },
                        saved_drawings: manual_drawings,
                        custom_lines: Vec::new(),
                        header_badge: Some(badge),
                        max_bars: preset.visible_bars,
                    };

                    let use_obscura = match args.engine.as_str() {
                        "obscura" => true,
                        "native" => false,
                        _ => st.config.obscura_bin.is_file(),
                    };

                    let mut chart_png_meta = Value::Null;
                    let mut final_png_bytes: Option<Vec<u8>> = None;

                    if use_obscura {
                        let mut tv_drawings = st.drawings.list(&ohlcv.symbol);
                        let has_zone = tv_drawings.iter().any(|d| matches!(d, DrawingObject::Zone { .. } | DrawingObject::Horizontal { .. }));
                        let has_tl = tv_drawings.iter().any(|d| matches!(d, DrawingObject::Trendline { .. }));
                        let has_fib = tv_drawings.iter().any(|d| matches!(d, DrawingObject::FibRetracement { .. }));
                        if preset.show_sr_zones && !has_zone {
                            let half_zone = (last_atr * 0.28).max(0.01);
                            for sr in sr_levels.iter().take(4) {
                                tv_drawings.push(DrawingObject::Zone {
                                    id: format!("auto-zone-{:.2}", sr.price),
                                    low: sr.price - half_zone,
                                    high: sr.price + half_zone,
                                    role: sr.kind.clone(),
                                    label: Some(format!("{} {:.2} ({}x)", if sr.kind == "support" { "SUPPORT" } else { "RESISTANCE" }, sr.price, sr.touches)),
                                    auto: true,
                                });
                            }
                        }
                        if preset.show_trendlines && !has_tl {
                            if let Some(ref tl) = geometry.resistance_trendline {
                                tv_drawings.push(DrawingObject::Trendline {
                                    id: "auto-tl-res".to_owned(),
                                    time1: tl.time1,
                                    price1: tl.price1,
                                    time2: tl.time2,
                                    price2: tl.price2,
                                    role: "resistance".to_owned(),
                                    extend_right: true,
                                    label: Some("RES TL".to_owned()),
                                    auto: true,
                                });
                            }
                            if let Some(ref tl) = geometry.support_trendline {
                                tv_drawings.push(DrawingObject::Trendline {
                                    id: "auto-tl-sup".to_owned(),
                                    time1: tl.time1,
                                    price1: tl.price1,
                                    time2: tl.time2,
                                    price2: tl.price2,
                                    role: "support".to_owned(),
                                    extend_right: true,
                                    label: Some("SUP TL".to_owned()),
                                    auto: true,
                                });
                            }
                        }
                        if preset.show_fibonacci && !has_fib
                            && let (Some(hi), Some(lo)) = (
                                ohlcv.candles.iter().rev().take(120).map(|c| c.high).reduce(f64::max),
                                ohlcv.candles.iter().rev().take(120).map(|c| c.low).reduce(f64::min),
                            )
                            && hi > lo
                        {
                            tv_drawings.push(DrawingObject::FibRetracement {
                                id: "auto-fib".to_owned(),
                                high: hi,
                                low: lo,
                                label: Some("Auto Fib".to_owned()),
                                auto: true,
                            });
                        }
                        if preset.show_setup_box {
                            tv_drawings.push(DrawingObject::Position {
                                id: "auto-setup".to_owned(),
                                direction: setup_overlay.direction.clone(),
                                entry: setup_overlay.entry,
                                stop_loss: setup_overlay.stop_loss,
                                take_profit_1: setup_overlay.target_1,
                                take_profit_2: setup_overlay.target_2,
                                label: Some(format!("{} Setup", setup_overlay.direction)),
                                auto: true,
                            });
                        }
                        match st.browser.render_real_chart(
                            &ohlcv.symbol,
                            tf,
                            &tv_drawings,
                            Some(&format!("analysis_{}", ohlcv.symbol)),
                        ) {
                            Ok((png_bytes, ob_meta)) => {
                                chart_png_meta = ob_meta;
                                final_png_bytes = Some(png_bytes);
                            }
                            Err(e) if args.engine == "obscura" => return Err(map_err(e)),
                            Err(e) => {
                                tracing::warn!(error = %e, "Obscura real chart failed in tv_full_chart_analysis, falling back to native PNG");
                            }
                        }
                    }

                    let png_bytes_out = if let Some(bytes) = final_png_bytes {
                        bytes
                    } else {
                        let rendered = render_candlestick_png(
                            &ohlcv.symbol,
                            &ohlcv.timeframe,
                            &ohlcv.candles,
                            &opts,
                            Some(&st.config.chart_dir),
                            Some(&format!("analysis_{}", ohlcv.symbol)),
                        )
                        .map_err(map_err)?;
                        chart_png_meta = json!({
                            "engine": "native_rust",
                            "path": rendered.saved_path.map(|p| p.display().to_string()),
                            "width": rendered.width,
                            "height": rendered.height,
                            "bars_rendered": rendered.bars_rendered,
                        });
                        rendered.png_bytes
                    };

                    let db_record = if args.save_to_db && st.db.is_connected() {
                        let ex = ohlcv.symbol.split_once(':').map(|(e, _)| e.to_owned());
                        let conf_str = mtf
                            .get("confidence_hint")
                            .and_then(|v| v.as_f64())
                            .map(|c| format!("{c:.2}"));
                        let score_f = chart_struct
                            .get("composite")
                            .and_then(|c| c.get("score"))
                            .and_then(|v| v.as_f64());
                        let summary = format!(
                            "{} [{}] MTF={} pattern={} setup={}@{} SL={} TP1={}",
                            ohlcv.symbol,
                            ohlcv.timeframe,
                            verdict,
                            geometry.pattern,
                            setup_overlay.direction,
                            setup_overlay.entry,
                            setup_overlay.stop_loss,
                            setup_overlay.target_1
                        );
                        st.db
                            .save_analysis(&SaveAnalysisInput {
                                symbol: ohlcv.symbol.clone(),
                                exchange: ex,
                                interval: ohlcv.timeframe.clone(),
                                source: "tv_full_chart_analysis".to_owned(),
                                ohlcv_json: ohlcv.candles.last().map(|c| json!(c)),
                                indicators_json: chart_struct.get("indicators").cloned(),
                                levels_json: Some(json!({ "sr": sr_levels, "geometry": geometry })),
                                raw_text: Some(summary),
                                composite_signal: Some(verdict.clone()),
                                composite_score: score_f,
                                confidence: conf_str,
                            })
                            .ok()
                    } else {
                        None
                    };

                    let report = json!({
                        "symbol": ohlcv.symbol,
                        "timeframe": ohlcv.timeframe,
                        "db_saved": db_record,
                        "chart_png": chart_png_meta,
                        "mtf_alignment": mtf,
                        "pattern_and_geometry": geometry,
                        "support_resistance": sr_levels,
                        "trade_setup": {
                            "direction": setup_overlay.direction,
                            "entry": setup_overlay.entry,
                            "stop_loss": setup_overlay.stop_loss,
                            "target_1": setup_overlay.target_1,
                            "target_2": setup_overlay.target_2,
                            "atr14": round4(last_atr),
                        },
                        "technical_structure": chart_struct,
                        "smart_money": smart_money,
                        "obscura_wall_street_forecast": obscura_forecast,
                    });

                    Ok(CallToolResult::from_content([
                        ContentBlock::text(report.to_string()),
                        ContentBlock::image_bytes(&png_bytes_out, "image/png"),
                    ]))
                },
            );
    }

    // ── 34. tv_alerts (Persistent Price / RSI / Volume Alerts) ──────────────
    {
        #[derive(Deserialize)]
        struct Args {
            action: String,
            #[serde(default)]
            id: Option<String>,
            #[serde(default)]
            symbol: Option<String>,
            #[serde(default)]
            condition: Option<String>,
            #[serde(default)]
            threshold: Option<f64>,
            #[serde(default)]
            note: Option<String>,
            #[serde(default)]
            repeat: bool,
            #[serde(default)]
            active_only: bool,
        }
        let st = Arc::clone(&state);
        builder = builder
            .annotate(
                "tv_alerts",
                ToolAnnotations::new()
                    .title("TradingView Price & Indicator Alerts")
                    .read_only(false)
                    .destructive(false),
            )
            .tool_parse(
                "tv_alerts",
                "Manage persistent TradingView alerts (price_above, price_below, rsi_above, rsi_below, relative_volume_above, change_pct_above, change_pct_below): list, create, pause, resume, delete. Evaluate all armed alerts in 1 POST via tv_alerts_check.",
                zod::object()
                    .field("action", zod::enumeration(&["list", "create", "pause", "resume", "delete"]))
                    .opt("id", zod::string())
                    .opt("symbol", zod::string())
                    .opt("condition", zod::enumeration(VALID_CONDITIONS))
                    .opt("threshold", zod::number())
                    .opt("note", zod::string())
                    .opt("repeat", zod::boolean().default(false))
                    .opt("active_only", zod::boolean().default(false)),
                move |args: Args| -> Result<Value, ToolError> {
                    match args.action.as_str() {
                        "list" => Ok(st.alerts.list(args.active_only)),
                        "create" => {
                            let sym = args.symbol.as_deref().ok_or_else(|| ToolError::invalid_input("symbol is required"))?;
                            let cond = args.condition.as_deref().ok_or_else(|| ToolError::invalid_input("condition is required"))?;
                            let thr = args.threshold.ok_or_else(|| ToolError::invalid_input("threshold is required"))?;
                            let (full, _, _) = resolve_symbol(sym, None).map_err(map_err)?;
                            let rule = st.alerts.create(&full, cond, thr, args.note, args.repeat).map_err(map_err)?;
                            Ok(json!({ "created": rule }))
                        }
                        "pause" => {
                            let id = args.id.as_deref().ok_or_else(|| ToolError::invalid_input("id is required"))?;
                            let ok = st.alerts.set_active(id, false).map_err(map_err)?;
                            Ok(json!({ "id": id, "paused": ok }))
                        }
                        "resume" => {
                            let id = args.id.as_deref().ok_or_else(|| ToolError::invalid_input("id is required"))?;
                            let ok = st.alerts.set_active(id, true).map_err(map_err)?;
                            Ok(json!({ "id": id, "resumed": ok }))
                        }
                        "delete" => {
                            let id = args.id.as_deref().ok_or_else(|| ToolError::invalid_input("id is required"))?;
                            let ok = st.alerts.delete(id).map_err(map_err)?;
                            Ok(json!({ "id": id, "deleted": ok }))
                        }
                        other => Err(ToolError::invalid_input(format!("Unsupported action '{other}'"))),
                    }
                },
            );
    }

    // ── 35. tv_alerts_check (1-POST Batched Live Alert Evaluator) ───────────
    {
        let st = Arc::clone(&state);
        builder = builder
            .annotate("tv_alerts_check", write_annotations("Evaluate All Armed Alerts in 1 POST"))
            .tool_typed(
                "tv_alerts_check",
                "Evaluate all armed alerts across every watched symbol in 1 single batched TradingView /global/scan POST; returns triggered alerts (disarming one-shot alerts) and remaining armed alerts with distance %.",
                zod::object(),
                move |_args: &Value| -> Result<Value, ToolError> {
                    st.alerts.check_all(&st.scanner).map_err(map_err)
                },
            );
    }

    // ── 36. tv_watchlist_scan (Live 1-POST Watchlist / Favorites Dashboard) ─
    {
        #[derive(Deserialize)]
        struct Args {
            #[serde(default = "default_favorites_src")]
            source: String,
            #[serde(default)]
            watchlist_name: Option<String>,
            #[serde(default)]
            flag_color: Option<String>,
            #[serde(default = "default_change_sort")]
            sort_by: String,
        }
        let st = Arc::clone(&state);
        builder = builder
            .annotate("tv_watchlist_scan", ro_annotations("Live Ranked Watchlist & Favorites Scanner"))
            .tool_parse(
                "tv_watchlist_scan",
                "Scan your real TradingView account watchlist (source='tv_account'), your local favorites ('favorites'), or both ('all') in 1 single /global/scan POST, ranked by change%, relative_volume, rsi, or recommend.",
                zod::object()
                    .opt("source", zod::enumeration(&["favorites", "tv_account", "all"]).default("favorites"))
                    .opt("watchlist_name", zod::describe("Optional TradingView watchlist name when source is tv_account or all", zod::string()))
                    .opt("flag_color", zod::enumeration(&["red", "blue", "green", "orange", "purple"]))
                    .opt("sort_by", zod::enumeration(&["change", "relative_volume", "rsi", "recommend"]).default("change")),
                move |args: Args| -> Result<Value, ToolError> {
                    let mut tickers_set: HashSet<String> = HashSet::new();
                    if args.source == "favorites" || args.source == "all" {
                        for s in st.favorites.list_symbols(args.flag_color.as_deref()) {
                            tickers_set.insert(s);
                        }
                    }
                    if (args.source == "tv_account" || args.source == "all")
                        && let Ok(wl_json) = st.account.list_watchlists()
                        && let Some(lists) = wl_json.get("watchlists").and_then(|v| v.as_array())
                    {
                        for wl in lists {
                            let name = wl.get("name").and_then(|v| v.as_str()).unwrap_or("");
                            if let Some(ref want) = args.watchlist_name
                                && !name.eq_ignore_ascii_case(want)
                            {
                                continue;
                            }
                            if let Some(syms) = wl.get("symbols").and_then(|v| v.as_array()) {
                                for sym in syms {
                                    if let Some(s) = sym.as_str()
                                        && !s.starts_with("###")
                                        && !s.trim().is_empty()
                                    {
                                        tickers_set.insert(s.trim().to_owned());
                                    }
                                }
                            }
                        }
                    }

                    let tickers: Vec<String> = tickers_set.into_iter().collect();
                    if tickers.is_empty() {
                        return Ok(json!({
                            "source": args.source,
                            "count": 0,
                            "rows": [],
                            "note": "No symbols found for this source/filter.",
                        }));
                    }

                    let cols: Vec<String> = [
                        "name",
                        "description",
                        "close",
                        "change",
                        "volume",
                        "relative_volume_10d_calc",
                        "RSI",
                        "Recommend.All",
                        "price_52_week_high",
                        "price_52_week_low",
                        "currency",
                    ]
                    .iter()
                    .map(|s| (*s).to_owned())
                    .collect();

                    let payload = json!({
                        "symbols": { "tickers": tickers, "query": { "types": [] } },
                        "columns": cols,
                        "range": [0, tickers.len()],
                    });
                    let resp = st.scanner.scan("global", &payload).map_err(map_err)?;

                    let mut rows: Vec<(f64, Value)> = resp
                        .data
                        .iter()
                        .map(|r| {
                            let close = val_f64(r.d.get(2));
                            let chg = val_f64(r.d.get(3));
                            let vol = val_f64(r.d.get(4));
                            let rvol = val_f64(r.d.get(5));
                            let rsi = val_f64(r.d.get(6));
                            let rec = val_f64(r.d.get(7));
                            let h52 = val_f64(r.d.get(8));
                            let l52 = val_f64(r.d.get(9));
                            let from_52w_high_pct = match (close, h52) {
                                (Some(c), Some(h)) if h > 0.0 => Some(round2((c - h) / h * 100.0)),
                                _ => None,
                            };
                            let sort_key = match args.sort_by.as_str() {
                                "relative_volume" => rvol.unwrap_or(-999.0),
                                "rsi" => rsi.unwrap_or(-999.0),
                                "recommend" => rec.unwrap_or(-999.0),
                                _ => chg.unwrap_or(-999.0),
                            };
                            (
                                sort_key,
                                json!({
                                    "symbol": r.s,
                                    "description": r.d.get(1),
                                    "close": close,
                                    "change_pct": chg.map(round2),
                                    "volume": vol,
                                    "relative_volume_10d": rvol.map(round2),
                                    "rsi": rsi.map(round2),
                                    "recommend_all": rec.map(round2),
                                    "from_52w_high_pct": from_52w_high_pct,
                                    "52w_low": l52,
                                    "currency": r.d.get(10),
                                }),
                            )
                        })
                        .collect();

                    rows.sort_by(|a, b| b.0.total_cmp(&a.0));
                    let sorted_rows: Vec<Value> = rows.into_iter().map(|(_, v)| v).collect();

                    Ok(json!({
                        "source": args.source,
                        "sort_by": args.sort_by,
                        "requested": tickers.len(),
                        "returned": sorted_rows.len(),
                        "rows": sorted_rows,
                    }))
                },
            );
    }

    // ── 37. tv_compare_symbols (Relative Strength, Correlation & PNG Chart) ─
    {
        #[derive(Deserialize)]
        struct Args {
            symbols: Vec<String>,
            #[serde(default = "default_1d")]
            timeframe: String,
            #[serde(default = "default_120")]
            bars: usize,
        }
        let st = Arc::clone(&state);
        builder = builder
            .annotate("tv_compare_symbols", write_annotations("Multi-Symbol Relative Strength & Correlation Chart"))
            .tool_result_parse(
                "tv_compare_symbols",
                "Compare 2 to 6 symbols over the same TradingView WebSocket OHLCV window: normalized % return ranking, annualized volatility, max drawdown, Sharpe ratio, pairwise Pearson correlation matrix, and a 1920x1080 comparison PNG chart returned inline.",
                zod::object()
                    .field("symbols", zod::array(zod::string().min(1)).min(2).max(6))
                    .opt("timeframe", zod::string().default("1D"))
                    .opt("bars", zod::integer().min(20).max(500).default(120)),
                move |args: Args| -> Result<CallToolResult, ToolError> {
                    let tf = Timeframe::parse(&args.timeframe).map_err(map_err)?;
                    let ann_factor = bars_per_year_for_tf(tf.canonical());

                    // Parallel WebSocket OHLCV fetch across all symbols using std::thread::scope (~4x faster!)
                    let mut resolved_syms = Vec::with_capacity(args.symbols.len());
                    for raw_sym in &args.symbols {
                        let (full, _, _) = resolve_symbol(raw_sym, None).map_err(map_err)?;
                        resolved_syms.push(full);
                    }
                    type SeriesPoints = (String, Vec<(i64, f64)>);
                    let results: Vec<TvResult<SeriesPoints>> = std::thread::scope(|s| {
                        let handles: Vec<_> = resolved_syms
                            .iter()
                            .map(|full| {
                                let ws_ref = &st.ws;
                                let bars = args.bars;
                                s.spawn(move || {
                                    let ohlcv = ws_ref.fetch_ohlcv(full, tf, bars, false)?;
                                    let pts: Vec<(i64, f64)> =
                                        ohlcv.candles.iter().map(|c| (c.time, c.close)).collect();
                                    Ok((ohlcv.symbol, pts))
                                })
                            })
                            .collect();
                        handles
                            .into_iter()
                            .map(|h| {
                                h.join().unwrap_or_else(|_| {
                                    Err(TvError::new(ErrorCode::InternalError, "WS fetch thread panicked"))
                                })
                            })
                            .collect()
                    });
                    let mut fetched: Vec<(String, Vec<(i64, f64)>)> = Vec::with_capacity(results.len());
                    for r in results {
                        fetched.push(r.map_err(map_err)?);
                    }

                    let min_len = fetched.iter().map(|(_, p)| p.len()).min().unwrap_or(0);
                    if min_len < 10 {
                        return Err(ToolError::invalid_input("Not enough overlapping bars across requested symbols"));
                    }

                    // Per-symbol performance metrics & daily return series for correlation
                    let mut ret_series: Vec<(String, Vec<f64>)> = Vec::new();
                    let mut stats: Vec<Value> = Vec::new();

                    for (sym, pts) in &fetched {
                        let sl = &pts[pts.len() - min_len..];
                        let base = sl[0].1;
                        let end = sl[sl.len() - 1].1;
                        let ret_pct = if base > 0.0 { (end - base) / base * 100.0 } else { 0.0 };

                        let mut rets = Vec::with_capacity(sl.len() - 1);
                        let mut peak = base;
                        let mut max_dd = 0.0f64;
                        for w in sl.windows(2) {
                            if w[0].1 > 0.0 {
                                rets.push((w[1].1 - w[0].1) / w[0].1);
                            }
                            if w[1].1 > peak { peak = w[1].1; }
                            if peak > 0.0 {
                                let dd = (peak - w[1].1) / peak * 100.0;
                                if dd > max_dd { max_dd = dd; }
                            }
                        }
                        let mean = rets.iter().sum::<f64>() / rets.len().max(1) as f64;
                        let var = rets.iter().map(|r| (r - mean).powi(2)).sum::<f64>() / (rets.len().saturating_sub(1)).max(1) as f64;
                        let sd = var.sqrt();
                        let ann_vol_pct = sd * ann_factor.sqrt() * 100.0;
                        let sharpe = if sd > 1e-12 { (mean / sd) * ann_factor.sqrt() } else { 0.0 };

                        stats.push(json!({
                            "symbol": sym,
                            "start_price": round4(base),
                            "end_price": round4(end),
                            "return_pct": round2(ret_pct),
                            "max_drawdown_pct": round2(max_dd),
                            "annualized_vol_pct": round2(ann_vol_pct),
                            "sharpe_ratio": round2(sharpe),
                        }));
                        ret_series.push((sym.clone(), rets));
                    }

                    // Sort leaderboard by return_pct desc
                    stats.sort_by(|a, b| {
                        let ra = a.get("return_pct").and_then(|v| v.as_f64()).unwrap_or(0.0);
                        let rb = b.get("return_pct").and_then(|v| v.as_f64()).unwrap_or(0.0);
                        rb.total_cmp(&ra)
                    });

                    // Pairwise Pearson correlation matrix
                    let mut corr_matrix = serde_json::Map::new();
                    for (si, ri) in &ret_series {
                        let mut row_map = serde_json::Map::new();
                        for (sj, rj) in &ret_series {
                            row_map.insert(sj.clone(), json!(round2(pearson_corr(ri, rj))));
                        }
                        corr_matrix.insert(si.clone(), Value::Object(row_map));
                    }

                    let rendered = render_comparison_png(tf.canonical(), &fetched, Some(&st.config.chart_dir))
                        .map_err(map_err)?;

                    let report = json!({
                        "timeframe": tf.canonical(),
                        "bars_compared": min_len,
                        "chart_png": rendered.saved_path.map(|p| p.display().to_string()),
                        "leaderboard": stats,
                        "correlation_matrix": Value::Object(corr_matrix),
                    });

                    Ok(CallToolResult::from_content([
                        ContentBlock::text(report.to_string()),
                        ContentBlock::image_bytes(&rendered.png_bytes, "image/png"),
                    ]))
                },
            );
    }

    // ── 38. tv_batch_ta (1-POST Multi-Ticker 5-TF TA + Optional DB Persist) ─
    {
        #[derive(Deserialize)]
        struct Args {
            #[serde(default)]
            symbols: Vec<String>,
            #[serde(default)]
            source: Option<String>,
            #[serde(default)]
            flag_color: Option<String>,
            #[serde(default)]
            save_to_db: bool,
            #[serde(default)]
            auto_save_signals: bool,
        }
        let st = Arc::clone(&state);
        builder = builder
            .annotate(
                "tv_batch_ta",
                ToolAnnotations::new()
                    .title("1-POST Multi-Ticker Batch TA + 5-TF MTF + DB Persistence")
                    .read_only(false)
                    .destructive(false)
                    .open_world(true),
            )
            .tool_parse(
                "tv_batch_ta",
                "AGENT POWER TOOL: Run full 5-TF MTF alignment + Daily TA + Stock Score + ATR Trade Setup across up to 50 tickers in 1 SINGLE POST (<250ms). Pass explicit symbols[] OR source='favorites'|'tv_account'|'all'. Set save_to_db=true to archive every analysis in PostgreSQL tv.tv_analyses, and auto_save_signals=true to log high-conviction LONG/SHORT setups into tv.tv_signals.",
                zod::object()
                    .opt("symbols", zod::array(zod::string().min(1)).max(50))
                    .opt("source", zod::enumeration(&["favorites", "tv_account", "all"]))
                    .opt("flag_color", zod::enumeration(&["red", "blue", "green", "orange", "purple"]))
                    .opt("save_to_db", zod::boolean().default(false))
                    .opt("auto_save_signals", zod::boolean().default(false)),
                move |args: Args| -> Result<Value, ToolError> {
                    let mut set: HashSet<String> = HashSet::new();
                    for s in &args.symbols {
                        let (full, _, _) = resolve_symbol(s, None).map_err(map_err)?;
                        set.insert(full);
                    }
                    if let Some(ref src) = args.source {
                        if src == "favorites" || src == "all" {
                            for s in st.favorites.list_symbols(args.flag_color.as_deref()) {
                                set.insert(s);
                            }
                        }
                        if (src == "tv_account" || src == "all")
                            && let Ok(wl_json) = st.account.list_watchlists()
                            && let Some(lists) = wl_json.get("watchlists").and_then(|v| v.as_array())
                        {
                            for wl in lists {
                                if let Some(syms) = wl.get("symbols").and_then(|v| v.as_array()) {
                                    for sym in syms {
                                        if let Some(s) = sym.as_str()
                                            && !s.starts_with("###")
                                            && !s.trim().is_empty()
                                        {
                                            set.insert(s.trim().to_owned());
                                        }
                                    }
                                }
                            }
                        }
                    }

                    let mut tickers: Vec<String> = set.into_iter().collect();
                    tickers.sort();
                    tickers.truncate(50);
                    if tickers.is_empty() {
                        return Err(ToolError::invalid_input(
                            "Provide symbols[] or set source to 'favorites', 'tv_account', or 'all'",
                        ));
                    }

                    let analyses = build_batch_ta(&st.scanner, &tickers).map_err(map_err)?;

                    let mut saved_analyses = 0usize;
                    let mut saved_signals = 0usize;
                    if (args.save_to_db || args.auto_save_signals) && st.db.is_connected() {
                        for item in &analyses {
                            let sym = item.get("symbol").and_then(|v| v.as_str()).unwrap_or("");
                            if sym.is_empty() {
                                continue;
                            }
                            let ex = item.get("exchange").and_then(|v| v.as_str()).map(str::to_owned);
                            let verdict = item.get("final_verdict").and_then(|v| v.as_str()).unwrap_or("HOLD");
                            let conf = item.get("confidence_hint").and_then(|v| v.as_f64()).unwrap_or(0.5);
                            let score = item
                                .get("stock_score")
                                .and_then(|s| s.get("score"))
                                .and_then(|v| v.as_f64());
                            let raw_txt = format!(
                                "batch_ta {} verdict={} conf={:.2} align={} close={}",
                                sym,
                                verdict,
                                conf,
                                item.get("alignment").and_then(|v| v.as_str()).unwrap_or("-"),
                                item.get("close").and_then(|v| v.as_f64()).unwrap_or(0.0)
                            );

                            let mut analysis_id: Option<i32> = None;
                            if args.save_to_db
                                && let Ok(res) = st.db.save_analysis(&SaveAnalysisInput {
                                    symbol: sym.to_owned(),
                                    exchange: ex.clone(),
                                    interval: "MTF".to_owned(),
                                    source: "tv_batch_ta".to_owned(),
                                    ohlcv_json: Some(json!({
                                        "close": item.get("close"),
                                        "change_pct": item.get("change_pct"),
                                        "volume": item.get("volume"),
                                    })),
                                    indicators_json: item.get("daily_ta").cloned(),
                                    levels_json: item.get("trade_setup").cloned(),
                                    raw_text: Some(raw_txt),
                                    composite_signal: Some(verdict.to_owned()),
                                    composite_score: score,
                                    confidence: Some(format!("{conf:.2}")),
                                })
                            {
                                saved_analyses += 1;
                                analysis_id = res.get("id").and_then(|v| v.as_i64()).map(|i| i as i32);
                            }

                            if args.auto_save_signals
                                && matches!(verdict, "LONG" | "SHORT")
                                && conf >= 0.70
                                && let Some(mkt) = item.get("trade_setup").and_then(|t| t.get("market_entry"))
                                && st
                                    .db
                                    .save_signal(&SaveSignalInput {
                                        analysis_id,
                                        symbol: sym.to_owned(),
                                        exchange: ex,
                                        direction: verdict.to_ascii_lowercase(),
                                        entry: mkt.get("entry").and_then(|v| v.as_f64()),
                                        stop_loss: mkt.get("stop_loss").and_then(|v| v.as_f64()),
                                        take_profit: mkt.get("target_1").and_then(|v| v.as_f64()),
                                        rr: mkt.get("rr_tp1").and_then(|v| v.as_f64()),
                                        confidence: Some(format!("{conf:.2}")),
                                        notes: Some(format!(
                                            "Auto from tv_batch_ta ({})",
                                            item.get("alignment").and_then(|v| v.as_str()).unwrap_or("")
                                        )),
                                    })
                                    .is_ok()
                            {
                                saved_signals += 1;
                            }
                        }
                    }

                    let longs = analyses.iter().filter(|a| a.get("final_verdict").and_then(|v| v.as_str()) == Some("LONG")).count();
                    let shorts = analyses.iter().filter(|a| a.get("final_verdict").and_then(|v| v.as_str()) == Some("SHORT")).count();
                    let holds = analyses.len().saturating_sub(longs + shorts);

                    Ok(json!({
                        "requested": tickers.len(),
                        "evaluated": analyses.len(),
                        "summary": { "LONG": longs, "SHORT": shorts, "HOLD": holds },
                        "db": {
                            "connected": st.db.is_connected(),
                            "saved_analyses": saved_analyses,
                            "saved_signals": saved_signals,
                        },
                        "results": analyses,
                    }))
                },
            );
    }

    // ── 39. tv_db_analyses (PostgreSQL tv.tv_analyses CRUD + Search + Stats) ─
    {
        #[derive(Deserialize)]
        struct Args {
            action: String,
            #[serde(default)]
            symbol: Option<String>,
            #[serde(default)]
            exchange: Option<String>,
            #[serde(default = "default_1d")]
            interval: String,
            #[serde(default = "default_agent_src")]
            source: String,
            #[serde(default)]
            composite_signal: Option<String>,
            #[serde(default)]
            composite_score: Option<f64>,
            #[serde(default)]
            confidence: Option<String>,
            #[serde(default)]
            raw_text: Option<String>,
            #[serde(default)]
            indicators_json: Option<Value>,
            #[serde(default)]
            levels_json: Option<Value>,
            #[serde(default)]
            query: Option<String>,
            #[serde(default = "default_25_i64")]
            limit: i64,
        }
        let st = Arc::clone(&state);
        builder = builder
            .annotate(
                "tv_db_analyses",
                ToolAnnotations::new()
                    .title("PostgreSQL TradingView Analyses Repository")
                    .read_only(false)
                    .destructive(false),
            )
            .tool_parse(
                "tv_db_analyses",
                "Store, list, search, or summarize technical analyses in PostgreSQL (tradingview.tv.tv_analyses): action='save' | 'list' | 'search' | 'stats'. Uses deduplicated minute-bucket UPSERT.",
                zod::object()
                    .field("action", zod::enumeration(&["save", "list", "search", "stats"]))
                    .opt("symbol", zod::string())
                    .opt("exchange", zod::string())
                    .opt("interval", zod::string().default("1D"))
                    .opt("source", zod::string().default("agent"))
                    .opt("composite_signal", zod::string())
                    .opt("composite_score", zod::number())
                    .opt("confidence", zod::string())
                    .opt("raw_text", zod::string())
                    .opt("query", zod::string())
                    .opt("limit", zod::integer().min(1).max(200).default(25)),
                move |args: Args| -> Result<Value, ToolError> {
                    match args.action.as_str() {
                        "save" => {
                            let sym = args.symbol.as_deref().ok_or_else(|| ToolError::invalid_input("symbol is required for action=save"))?;
                            let (full, _, ex) = resolve_symbol(sym, args.exchange.as_deref()).map_err(map_err)?;
                            st.db
                                .save_analysis(&SaveAnalysisInput {
                                    symbol: full,
                                    exchange: Some(ex),
                                    interval: args.interval,
                                    source: args.source,
                                    ohlcv_json: None,
                                    indicators_json: args.indicators_json,
                                    levels_json: args.levels_json,
                                    raw_text: args.raw_text,
                                    composite_signal: args.composite_signal,
                                    composite_score: args.composite_score,
                                    confidence: args.confidence,
                                })
                                .map_err(map_err)
                        }
                        "list" => st
                            .db
                            .list_analyses(args.symbol.as_deref(), args.composite_signal.as_deref(), args.limit)
                            .map_err(map_err),
                        "search" => {
                            let q = args.query.as_deref().ok_or_else(|| ToolError::invalid_input("query is required for action=search"))?;
                            st.db.search_analyses(q, args.limit).map_err(map_err)
                        }
                        "stats" => st.db.analyses_stats().map_err(map_err),
                        other => Err(ToolError::invalid_input(format!("Unsupported action '{other}'"))),
                    }
                },
            );
    }

    // ── 40. tv_db_signals (PostgreSQL tv.tv_signals + 1-POST Live MTM) ──────
    {
        #[derive(Deserialize)]
        struct Args {
            action: String,
            #[serde(default)]
            id: Option<i32>,
            #[serde(default)]
            analysis_id: Option<i32>,
            #[serde(default)]
            symbol: Option<String>,
            #[serde(default)]
            exchange: Option<String>,
            #[serde(default)]
            direction: Option<String>,
            #[serde(default)]
            entry: Option<f64>,
            #[serde(default)]
            stop_loss: Option<f64>,
            #[serde(default)]
            take_profit: Option<f64>,
            #[serde(default)]
            rr: Option<f64>,
            #[serde(default)]
            confidence: Option<String>,
            #[serde(default = "default_open_status")]
            status: String,
            #[serde(default)]
            close_status: Option<String>,
            #[serde(default)]
            pnl_pct: Option<f64>,
            #[serde(default)]
            notes: Option<String>,
            #[serde(default)]
            auto_close: bool,
            #[serde(default = "default_25_i64")]
            limit: i64,
        }
        let st = Arc::clone(&state);
        builder = builder
            .annotate(
                "tv_db_signals",
                ToolAnnotations::new()
                    .title("PostgreSQL Trade Signals & Live Mark-to-Market")
                    .read_only(false)
                    .destructive(false),
            )
            .tool_parse(
                "tv_db_signals",
                "Track trade signals in PostgreSQL (tradingview.tv.tv_signals): action='save' | 'list' | 'close' | 'mark_to_market' (1-POST live P&L and TP/SL hit detection across all open signals, with optional auto_close=true).",
                zod::object()
                    .field("action", zod::enumeration(&["save", "list", "close", "mark_to_market"]))
                    .opt("id", zod::integer())
                    .opt("analysis_id", zod::integer())
                    .opt("symbol", zod::string())
                    .opt("exchange", zod::string())
                    .opt("direction", zod::enumeration(&["long", "short", "LONG", "SHORT"]))
                    .opt("entry", zod::number())
                    .opt("stop_loss", zod::number())
                    .opt("take_profit", zod::number())
                    .opt("rr", zod::number())
                    .opt("confidence", zod::string())
                    .opt("status", zod::enumeration(&["open", "hit_tp", "hit_sl", "cancelled", "closed", "all"]).default("open"))
                    .opt("close_status", zod::enumeration(&["hit_tp", "hit_sl", "cancelled", "closed"]))
                    .opt("pnl_pct", zod::number())
                    .opt("notes", zod::string())
                    .opt("auto_close", zod::boolean().default(false))
                    .opt("limit", zod::integer().min(1).max(200).default(25)),
                move |args: Args| -> Result<Value, ToolError> {
                    match args.action.as_str() {
                        "save" => {
                            let sym = args.symbol.as_deref().ok_or_else(|| ToolError::invalid_input("symbol is required"))?;
                            let dir = args.direction.ok_or_else(|| ToolError::invalid_input("direction is required"))?;
                            let (full, _, ex) = resolve_symbol(sym, args.exchange.as_deref()).map_err(map_err)?;
                            st.db
                                .save_signal(&SaveSignalInput {
                                    analysis_id: args.analysis_id,
                                    symbol: full,
                                    exchange: Some(ex),
                                    direction: dir,
                                    entry: args.entry,
                                    stop_loss: args.stop_loss,
                                    take_profit: args.take_profit,
                                    rr: args.rr,
                                    confidence: args.confidence,
                                    notes: args.notes,
                                })
                                .map_err(map_err)
                        }
                        "list" => st
                            .db
                            .list_signals(args.symbol.as_deref(), &args.status, args.limit)
                            .map_err(map_err),
                        "close" => {
                            let id = args.id.ok_or_else(|| ToolError::invalid_input("id is required for action=close"))?;
                            let cs = args.close_status.as_deref().unwrap_or("closed");
                            st.db.close_signal(id, cs, args.pnl_pct, args.notes.as_deref()).map_err(map_err)
                        }
                        "mark_to_market" => st
                            .db
                            .mark_to_market_open_signals(&st.scanner, args.auto_close)
                            .map_err(map_err),
                        other => Err(ToolError::invalid_input(format!("Unsupported action '{other}'"))),
                    }
                },
            );
    }

    builder
}

// ── Server-Side 1-POST Screener Implementations ─────────────────────────────

fn scan_movers(
    scanner: &ScannerClient,
    exchange: &str,
    timeframe: &str,
    limit: usize,
    ascending: bool,
    min_volume: Option<f64>,
) -> TvResult<Value> {
    let tf = Timeframe::parse(timeframe)?;
    let market = exchange_to_market(exchange).ok_or_else(|| {
        TvError::new(
            ErrorCode::InvalidExchange,
            format!("Unsupported exchange '{exchange}'"),
        )
    })?;
    if is_ta_only_market(market) {
        return Err(TvError::new(
            ErrorCode::InvalidExchange,
            format!(
                "Market '{market}' ({exchange}) only supports direct ticker lookups, not broad exchange scans"
            ),
        ));
    }

    let ex_prefix = canonical_exchange_prefix(exchange);
    let chg_col = tf.col("change");
    let vol_col = tf.col("volume");
    let cols = vec![
        "name".to_owned(),
        "description".to_owned(),
        tf.col("close"),
        chg_col.clone(),
        vol_col.clone(),
        tf.col("RSI"),
        tf.col("Recommend.All"),
        tf.col("BB.upper"),
        tf.col("BB.lower"),
        tf.col("SMA20"),
    ];

    let mut filters = vec![json!({ "left": chg_col, "operation": "nempty" })];
    if !ex_prefix.eq_ignore_ascii_case("ALL") && !ex_prefix.eq_ignore_ascii_case("CRYPTO") {
        filters.push(json!({ "left": "exchange", "operation": "equal", "right": ex_prefix }));
    }
    if market == "america" {
        filters.push(json!({ "left": "exchange", "operation": "nequal", "right": "OTC" }));
    }
    if let Some(mv) = min_volume {
        filters.push(json!({ "left": vol_col, "operation": "egreater", "right": mv }));
    }

    let sort_order = if ascending { "asc" } else { "desc" };
    let payload = json!({
        "options": { "lang": "en" },
        "columns": cols,
        "filter": filters,
        "sort": { "sortBy": chg_col, "sortOrder": sort_order, "nullsFirst": false },
        "range": [0, limit],
    });

    let resp = scanner.scan(market, &payload)?;
    let items: Vec<Value> = resp
        .data
        .iter()
        .map(|r| {
            let close = val_f64(r.d.get(2));
            let chg = val_f64(r.d.get(3));
            let vol = val_f64(r.d.get(4));
            let rsi = val_f64(r.d.get(5));
            let rec = val_f64(r.d.get(6));
            let (_, bb_sig) = compute_bb_rating_signal(
                close,
                val_f64(r.d.get(7)),
                val_f64(r.d.get(8)),
                val_f64(r.d.get(9)),
            );
            json!({
                "symbol": r.s,
                "description": r.d.get(1),
                "close": close,
                "change_pct": chg.map(round2),
                "volume": vol,
                "rsi": rsi.map(round2),
                "recommend_all": rec.map(round2),
                "bb_signal": bb_sig,
            })
        })
        .collect();

    Ok(json!({
        "exchange": ex_prefix,
        "market": market,
        "timeframe": tf.canonical(),
        "direction": if ascending { "losers" } else { "gainers" },
        "total_matches": resp.total_count,
        "returned": items.len(),
        "results": items,
    }))
}

fn scan_bollinger(
    scanner: &ScannerClient,
    exchange: &str,
    timeframe: &str,
    bbw_threshold: f64,
    limit: usize,
) -> TvResult<Value> {
    let tf = Timeframe::parse(timeframe)?;
    let market = exchange_to_market(exchange).ok_or_else(|| {
        TvError::new(
            ErrorCode::InvalidExchange,
            format!("Unsupported exchange '{exchange}'"),
        )
    })?;
    let ex_prefix = canonical_exchange_prefix(exchange);

    let cols = vec![
        "name".to_owned(),
        tf.col("close"),
        tf.col("change"),
        tf.col("volume"),
        tf.col("BB.upper"),
        tf.col("BB.lower"),
        tf.col("SMA20"),
        tf.col("RSI"),
        tf.col("Recommend.All"),
    ];

    let mut filters = vec![
        json!({ "left": tf.col("BB.upper"), "operation": "nempty" }),
        json!({ "left": tf.col("SMA20"), "operation": "greater", "right": 0 }),
    ];
    if !ex_prefix.eq_ignore_ascii_case("ALL") && !ex_prefix.eq_ignore_ascii_case("CRYPTO") {
        filters.push(json!({ "left": "exchange", "operation": "equal", "right": ex_prefix }));
    }

    // Fetch top 250 by volume on this exchange in 1 POST and filter locally by exact BBW ratio
    let payload = json!({
        "options": { "lang": "en" },
        "columns": cols,
        "filter": filters,
        "sort": { "sortBy": tf.col("volume"), "sortOrder": "desc", "nullsFirst": false },
        "range": [0, 250],
    });
    let resp = scanner.scan(market, &payload)?;
    let mut matches: Vec<(f64, Value)> = Vec::new();

    for r in &resp.data {
        let close = val_f64(r.d.get(1));
        let chg = val_f64(r.d.get(2));
        let vol = val_f64(r.d.get(3));
        let bb_u = val_f64(r.d.get(4));
        let bb_l = val_f64(r.d.get(5));
        let sma20 = val_f64(r.d.get(6));
        let rsi = val_f64(r.d.get(7));
        let rec = val_f64(r.d.get(8));

        if let (Some(u), Some(l), Some(m)) = (bb_u, bb_l, sma20)
            && m > 0.0
        {
            let bbw = (u - l) / m;
            if bbw > 0.0 && bbw <= bbw_threshold {
                let (rating, sig) = compute_bb_rating_signal(close, Some(u), Some(l), Some(m));
                matches.push((
                    bbw,
                    json!({
                        "symbol": r.s,
                        "close": close,
                        "change_pct": chg.map(round2),
                        "volume": vol,
                        "bbw": round4(bbw),
                        "bbw_pct": round2(bbw * 100.0),
                        "bb_rating": rating,
                        "bb_signal": sig,
                        "rsi": rsi.map(round2),
                        "recommend_all": rec.map(round2),
                    }),
                ));
            }
        }
    }

    matches.sort_by(|a, b| a.0.total_cmp(&b.0));
    matches.truncate(limit);
    let results: Vec<Value> = matches.into_iter().map(|(_, v)| v).collect();

    Ok(json!({
        "exchange": ex_prefix,
        "market": market,
        "timeframe": tf.canonical(),
        "bbw_threshold": bbw_threshold,
        "returned": results.len(),
        "results": results,
    }))
}

#[allow(clippy::too_many_arguments)]
fn scan_volume_breakout(
    scanner: &ScannerClient,
    exchange: &str,
    timeframe: &str,
    min_rel_vol: f64,
    min_change_pct: f64,
    rsi_min: Option<f64>,
    rsi_max: Option<f64>,
    limit: usize,
) -> TvResult<Value> {
    let tf = Timeframe::parse(timeframe)?;
    let market = exchange_to_market(exchange).ok_or_else(|| {
        TvError::new(
            ErrorCode::InvalidExchange,
            format!("Unsupported exchange '{exchange}'"),
        )
    })?;
    let ex_prefix = canonical_exchange_prefix(exchange);

    let chg_col = tf.col("change");
    let rsi_col = tf.col("RSI");
    let cols = vec![
        "name".to_owned(),
        "description".to_owned(),
        tf.col("close"),
        chg_col.clone(),
        tf.col("volume"),
        "average_volume_10d_calc".to_owned(),
        "relative_volume_10d_calc".to_owned(),
        rsi_col.clone(),
        tf.col("Recommend.All"),
    ];

    let mut filters = vec![
        json!({ "left": "relative_volume_10d_calc", "operation": "egreater", "right": min_rel_vol }),
        json!({ "left": "average_volume_10d_calc", "operation": "greater", "right": 0 }),
        json!({ "left": chg_col, "operation": "egreater", "right": min_change_pct }),
    ];
    if !ex_prefix.eq_ignore_ascii_case("ALL") && !ex_prefix.eq_ignore_ascii_case("CRYPTO") {
        filters.push(json!({ "left": "exchange", "operation": "equal", "right": ex_prefix }));
    }
    if market == "america" {
        filters.push(json!({ "left": "exchange", "operation": "nequal", "right": "OTC" }));
    }
    if let Some(lo) = rsi_min {
        filters.push(json!({ "left": rsi_col, "operation": "egreater", "right": lo }));
    }
    if let Some(hi) = rsi_max {
        filters.push(json!({ "left": rsi_col, "operation": "eless", "right": hi }));
    }

    let payload = json!({
        "options": { "lang": "en" },
        "columns": cols,
        "filter": filters,
        "sort": { "sortBy": "relative_volume_10d_calc", "sortOrder": "desc", "nullsFirst": false },
        "range": [0, limit],
    });
    let resp = scanner.scan(market, &payload)?;
    let rows: Vec<Value> = resp
        .data
        .iter()
        .map(|r| {
            let rv = val_f64(r.d.get(6)).unwrap_or(0.0);
            let strength = if rv >= 5.0 {
                "EXTREME"
            } else if rv >= 3.0 {
                "STRONG"
            } else {
                "MODERATE"
            };
            json!({
                "symbol": r.s,
                "description": r.d.get(1),
                "close": val_f64(r.d.get(2)),
                "change_pct": val_f64(r.d.get(3)).map(round2),
                "volume": val_f64(r.d.get(4)),
                "avg_volume_10d": val_f64(r.d.get(5)),
                "relative_volume_10d": round2(rv),
                "volume_strength": strength,
                "rsi": val_f64(r.d.get(7)).map(round2),
                "recommend_all": val_f64(r.d.get(8)).map(round2),
            })
        })
        .collect();

    Ok(json!({
        "exchange": ex_prefix,
        "market": market,
        "timeframe": tf.canonical(),
        "total_matches": resp.total_count,
        "returned": rows.len(),
        "results": rows,
    }))
}

#[allow(clippy::too_many_arguments)]
fn run_stock_screener(
    scanner: &ScannerClient,
    country: &str,
    stock_type: &str,
    exclude_otc: bool,
    sort_by: &str,
    limit: usize,
    min_market_cap: Option<f64>,
    sector: Option<&str>,
) -> TvResult<Value> {
    let mkt = country.trim().to_ascii_lowercase();
    if !is_valid_screener_market(&mkt) {
        return Err(TvError::new(
            ErrorCode::InvalidExchange,
            format!("Unsupported country market '{mkt}'"),
        ));
    }

    let sort_col = match sort_by {
        "market_cap" => "market_cap_basic",
        "dividend_yield" => "dividends_yield_current",
        "change" => "change",
        "price" => "close",
        "volume" => "volume",
        "relative_volume" => "relative_volume_10d_calc",
        _ => "market_cap_basic",
    };

    let cols: Vec<String> = [
        "name",
        "description",
        "exchange",
        "sector",
        "close",
        "change",
        "volume",
        "relative_volume_10d_calc",
        "market_cap_basic",
        "price_earnings_ttm",
        "dividends_yield_current",
        "RSI",
        "Recommend.All",
        "currency",
    ]
    .iter()
    .map(|s| (*s).to_owned())
    .collect();

    // Note: Do NOT inject `is_primary=true` (breaks preferred stocks & non-equity markets!)
    let mut filters: Vec<Value> = Vec::new();
    match stock_type {
        "common" => {
            filters.push(json!({ "left": "type", "operation": "equal", "right": "stock" }));
            filters.push(json!({ "left": "typespecs", "operation": "has", "right": ["common"] }));
        }
        "preferred" => {
            filters.push(json!({ "left": "type", "operation": "equal", "right": "stock" }));
            filters
                .push(json!({ "left": "typespecs", "operation": "has", "right": ["preferred"] }));
        }
        "etf" => {
            filters.push(json!({ "left": "type", "operation": "equal", "right": "fund" }));
            filters.push(json!({ "left": "typespecs", "operation": "has", "right": ["etf"] }));
        }
        "reit" => {
            filters.push(json!({ "left": "typespecs", "operation": "has", "right": ["reit"] }));
        }
        _ => {}
    }

    if exclude_otc && mkt == "america" {
        filters.push(json!({ "left": "exchange", "operation": "nequal", "right": "OTC" }));
    }
    if let Some(mcap) = min_market_cap {
        filters.push(json!({ "left": "market_cap_basic", "operation": "egreater", "right": mcap }));
    }
    if let Some(sec) = sector.filter(|s| !s.trim().is_empty()) {
        filters.push(json!({ "left": "sector", "operation": "match", "right": sec.trim() }));
    }

    let payload = json!({
        "options": { "lang": "en" },
        "columns": cols,
        "filter": filters,
        "sort": { "sortBy": sort_col, "sortOrder": "desc", "nullsFirst": false },
        "range": [0, limit],
    });
    let resp = scanner.scan(&mkt, &payload)?;
    let rows: Vec<Value> = resp
        .data
        .iter()
        .map(|r| Value::Object(map_scan_row_fields(r, &cols)))
        .collect();

    Ok(json!({
        "country": mkt,
        "stock_type": stock_type,
        "exclude_otc": exclude_otc,
        "sort_by": sort_by,
        "total_matches": resp.total_count,
        "returned": rows.len(),
        "rows": rows,
    }))
}

// ── Serde Defaults ──────────────────────────────────────────────────────────
fn default_15() -> usize {
    15
}
fn default_20() -> usize {
    20
}
fn default_25() -> usize {
    25
}
fn default_25_i64() -> i64 {
    25
}
fn default_30() -> usize {
    30
}
fn default_50() -> usize {
    50
}
fn default_120() -> usize {
    120
}
fn default_140() -> usize {
    140
}
fn default_180() -> usize {
    180
}
fn default_200() -> usize {
    200
}
fn default_250() -> usize {
    250
}
fn default_400() -> usize {
    400
}
fn default_600() -> usize {
    600
}
fn default_3() -> usize {
    3
}
fn default_true() -> bool {
    true
}
fn default_1d() -> String {
    "1D".to_owned()
}
fn default_1h() -> String {
    "1h".to_owned()
}
fn default_4h() -> String {
    "4h".to_owned()
}
fn default_15m() -> String {
    "15m".to_owned()
}
fn default_52w() -> String {
    "52W".to_owned()
}
fn default_binance() -> String {
    "BINANCE".to_owned()
}
fn default_nasdaq() -> String {
    "NASDAQ".to_owned()
}
fn default_america() -> String {
    "america".to_owned()
}
fn default_common() -> String {
    "common".to_owned()
}
fn default_mcap() -> String {
    "market_cap".to_owned()
}
fn default_desc() -> String {
    "desc".to_owned()
}
fn default_all() -> String {
    "all".to_owned()
}
fn default_full() -> String {
    "full".to_owned()
}
fn default_forecast() -> String {
    "forecast".to_owned()
}
fn default_favorites_src() -> String {
    "favorites".to_owned()
}
fn default_change_sort() -> String {
    "change".to_owned()
}
fn default_agent_src() -> String {
    "agent".to_owned()
}
fn default_open_status() -> String {
    "open".to_owned()
}
fn default_auto() -> String {
    "auto".to_owned()
}

fn pearson_corr(a: &[f64], b: &[f64]) -> f64 {
    let n = a.len().min(b.len());
    if n < 2 {
        return 0.0;
    }
    let ma = a[..n].iter().sum::<f64>() / n as f64;
    let mb = b[..n].iter().sum::<f64>() / n as f64;
    let mut num = 0.0;
    let mut da = 0.0;
    let mut db = 0.0;
    for i in 0..n {
        let xa = a[i] - ma;
        let xb = b[i] - mb;
        num += xa * xb;
        da += xa * xa;
        db += xb * xb;
    }
    if da > 1e-12 && db > 1e-12 {
        (num / (da * db).sqrt()).clamp(-1.0, 1.0)
    } else {
        0.0
    }
}
fn default_gainers() -> String {
    "gainers".to_owned()
}
fn default_bbw() -> f64 {
    0.04
}
fn default_2_0() -> f64 {
    2.0
}
fn default_10_f64() -> f64 {
    10.0
}
fn default_10k() -> f64 {
    10_000.0
}
fn default_comm() -> f64 {
    0.1
}
fn default_slip() -> f64 {
    0.05
}
fn default_train_ratio() -> f64 {
    0.7
}
