use serde::Serialize;
use serde_json::{Value, json};

use crate::error::{ErrorCode, TvError, TvResult};
use crate::scanner::{ScanRow, ScannerClient, val_f64, val_str};
use crate::symbols::{SymbolIndex, Timeframe, is_stock_exchange, resolve_symbol};
use crate::websocket::Candle;

/// Comprehensive scanner columns requested in 1 single POST for `tv_symbol_analysis`.
pub const ANALYSIS_BASE_COLS: &[&str] = &[
    "open",
    "high",
    "low",
    "close",
    "volume",
    "change",
    "change_abs",
    "Recommend.All",
    "Recommend.MA",
    "Recommend.Other",
    "RSI",
    "RSI[1]",
    "MACD.macd",
    "MACD.signal",
    "Stoch.K",
    "Stoch.D",
    "ADX",
    "ADX+DI",
    "ADX-DI",
    "CCI20",
    "AO",
    "Mom",
    "W.R",
    "EMA10",
    "EMA20",
    "EMA50",
    "EMA100",
    "EMA200",
    "SMA20",
    "SMA50",
    "SMA200",
    "BB.upper",
    "BB.lower",
    "ATR",
    "VWAP",
    "P.SAR",
    "Pivot.M.Classic.S2",
    "Pivot.M.Classic.S1",
    "Pivot.M.Classic.Middle",
    "Pivot.M.Classic.R1",
    "Pivot.M.Classic.R2",
];

pub const ANALYSIS_STATIC_COLS: &[&str] = &[
    "name",
    "description",
    "exchange",
    "currency",
    "market_cap_basic",
    "average_volume_10d_calc",
    "relative_volume_10d_calc",
    "price_52_week_high",
    "price_52_week_low",
];

pub fn build_symbol_analysis(
    scanner: &ScannerClient,
    index: &SymbolIndex,
    symbol: &str,
    exchange: Option<&str>,
    tf: Timeframe,
) -> TvResult<Value> {
    let (mut full_sym, mut market, mut resolved_ex) = resolve_symbol(symbol, exchange)?;
    let requested_ex = resolved_ex.clone();

    let mut cols: Vec<String> = ANALYSIS_BASE_COLS.iter().map(|c| tf.col(c)).collect();
    for c in ANALYSIS_STATIC_COLS {
        cols.push((*c).to_owned());
    }

    let mut row = scanner.fetch_ticker_columns(market, &full_sym, &cols)?;
    let mut resolution_note: Option<String> = None;

    // Auto-venue fallback via zero-I/O reverse coinlist index
    if row.is_none()
        && let Some(alt_ex) = index.pick_fallback_exchange(&full_sym, &resolved_ex)
    {
        let bare = full_sym
            .split_once(':')
            .map(|(_, s)| s)
            .unwrap_or(&full_sym)
            .to_owned();
        if let Ok((alt_full, alt_mkt, alt_prefix)) = resolve_symbol(&bare, Some(&alt_ex))
            && let Ok(Some(alt_row)) = scanner.fetch_ticker_columns(alt_mkt, &alt_full, &cols)
        {
            resolution_note = Some(format!(
                "Symbol not found on {requested_ex}; transparently resolved on {alt_prefix}"
            ));
            full_sym = alt_full;
            market = alt_mkt;
            resolved_ex = alt_prefix;
            row = Some(alt_row);
        }
    }

    let Some(row) = row else {
        let listed_on = index.exchanges_for(&full_sym);
        let search_matches = scanner
            .symbol_search(
                full_sym
                    .split_once(':')
                    .map(|(_, s)| s)
                    .unwrap_or(&full_sym),
                None,
                None,
                5,
            )
            .unwrap_or_default();
        let candidates: Vec<String> = search_matches
            .into_iter()
            .map(|m| {
                if m.exchange.is_empty() {
                    m.symbol
                } else {
                    format!("{}:{}", m.exchange, m.symbol)
                }
            })
            .collect();
        return Err(TvError::symbol_not_found(format!(
            "Symbol '{full_sym}' not found on TradingView scanner ({market})"
        ))
        .with_extras(json!({
            "requested_symbol": full_sym,
            "listed_on": listed_on,
            "search_candidates": candidates,
        })));
    };

    let get_f = |i: usize| val_f64(row.d.get(i));
    let get_s = |i: usize| val_str(row.d.get(i));

    let open = get_f(0);
    let high = get_f(1);
    let low = get_f(2);
    let close = get_f(3);
    let volume = get_f(4);
    let change_pct = get_f(5);
    let change_abs = get_f(6);
    let rec_all = get_f(7);
    let rec_ma = get_f(8);
    let rec_other = get_f(9);
    let rsi = get_f(10);
    let rsi_prev = get_f(11);
    let macd = get_f(12);
    let macd_sig = get_f(13);
    let stoch_k = get_f(14);
    let stoch_d = get_f(15);
    let adx = get_f(16);
    let di_plus = get_f(17);
    let di_minus = get_f(18);
    let cci = get_f(19);
    let ao = get_f(20);
    let mom = get_f(21);
    let wr = get_f(22);
    let ema10 = get_f(23);
    let ema20 = get_f(24);
    let ema50 = get_f(25);
    let ema100 = get_f(26);
    let ema200 = get_f(27);
    let sma20 = get_f(28);
    let sma50 = get_f(29);
    let sma200 = get_f(30);
    let bb_upper = get_f(31);
    let bb_lower = get_f(32);
    let atr = get_f(33);
    let vwap = get_f(34);
    let psar = get_f(35);
    let piv_s2 = get_f(36);
    let piv_s1 = get_f(37);
    let piv_m = get_f(38);
    let piv_r1 = get_f(39);
    let piv_r2 = get_f(40);

    let base_len = ANALYSIS_BASE_COLS.len();
    let description = get_s(base_len + 1);
    let currency = get_s(base_len + 3);
    let market_cap = get_f(base_len + 4);
    let avg_vol_10d = get_f(base_len + 5);
    let rel_vol_10d = get_f(base_len + 6);
    let high_52w = get_f(base_len + 7);
    let low_52w = get_f(base_len + 8);

    let (bb_rating, bb_signal) = compute_bb_rating_signal(close, bb_upper, bb_lower, sma20);
    let bb_width_pct = match (bb_upper, bb_lower, sma20) {
        (Some(u), Some(l), Some(m)) if m > 0.0 => Some(round2((u - l) / m * 100.0)),
        _ => None,
    };
    let atr_pct = match (atr, close) {
        (Some(a), Some(c)) if c > 0.0 => Some(round2(a / c * 100.0)),
        _ => None,
    };

    let overall_signal = rec_all.map(recommend_label).unwrap_or("NEUTRAL");
    let trade_setup = compute_trade_setup(close, atr, bb_lower, bb_upper, piv_s1, piv_r1, rec_all);
    let stock_score = if is_stock_exchange(&resolved_ex) {
        Some(compute_stock_score(
            close,
            ema20,
            ema50,
            ema200,
            rsi,
            macd,
            macd_sig,
            adx,
            rel_vol_10d,
            rec_all,
        ))
    } else {
        None
    };

    Ok(json!({
        "symbol": row.s,
        "requested_exchange": requested_ex,
        "resolved_exchange": resolved_ex,
        "resolution_note": resolution_note,
        "market": market,
        "timeframe": tf.canonical(),
        "description": description,
        "currency": currency,
        "market_cap": market_cap,
        "price_data": {
            "open": open,
            "high": high,
            "low": low,
            "close": close,
            "change_pct": change_pct.map(round2),
            "change_abs": change_abs,
            "vwap": vwap,
            "52w_high": high_52w,
            "52w_low": low_52w,
        },
        "recommendation": {
            "summary": overall_signal,
            "score": rec_all.map(round3),
            "moving_averages": rec_ma.map(round3),
            "oscillators": rec_other.map(round3),
        },
        "oscillators": {
            "rsi": rsi.map(round2),
            "rsi_prev": rsi_prev.map(round2),
            "macd": macd.map(round4),
            "macd_signal": macd_sig.map(round4),
            "macd_hist": match (macd, macd_sig) { (Some(m), Some(s)) => Some(round4(m - s)), _ => None },
            "stoch_k": stoch_k.map(round2),
            "stoch_d": stoch_d.map(round2),
            "adx": adx.map(round2),
            "di_plus": di_plus.map(round2),
            "di_minus": di_minus.map(round2),
            "cci20": cci.map(round2),
            "ao": ao.map(round4),
            "momentum": mom.map(round4),
            "williams_r": wr.map(round2),
        },
        "moving_averages": {
            "ema10": ema10,
            "ema20": ema20,
            "ema50": ema50,
            "ema100": ema100,
            "ema200": ema200,
            "sma20": sma20,
            "sma50": sma50,
            "sma200": sma200,
            "p_sar": psar,
        },
        "volatility": {
            "atr": atr,
            "atr_pct": atr_pct,
            "bb_upper": bb_upper,
            "bb_middle": sma20,
            "bb_lower": bb_lower,
            "bb_width_pct": bb_width_pct,
            "bb_rating": bb_rating,
            "bb_signal": bb_signal,
        },
        "volume": {
            "volume": volume,
            "avg_volume_10d": avg_vol_10d,
            "relative_volume_10d": rel_vol_10d.map(round2),
        },
        "pivots_classic": {
            "s2": piv_s2,
            "s1": piv_s1,
            "middle": piv_m,
            "r1": piv_r1,
            "r2": piv_r2,
        },
        "stock_score": stock_score,
        "trade_setup": trade_setup,
    }))
}

/// 1-POST 5-timeframe alignment (`1W`, `1D`, `4h`, `1h`, `15m`) with `MTF_VERDICT_MAP`.
/// Replaces 10 sequential HTTP calls in the Python server with 1 single POST!
pub fn build_multi_timeframe_analysis(
    scanner: &ScannerClient,
    index: &SymbolIndex,
    symbol: &str,
    exchange: Option<&str>,
) -> TvResult<Value> {
    let (mut full_sym, mut market, mut resolved_ex) = resolve_symbol(symbol, exchange)?;
    let tfs = [
        Timeframe::W1,
        Timeframe::D1,
        Timeframe::H4,
        Timeframe::H1,
        Timeframe::M15,
    ];
    let per_tf_cols = [
        "close",
        "change",
        "Recommend.All",
        "RSI",
        "MACD.macd",
        "MACD.signal",
        "EMA20",
        "EMA50",
        "EMA200",
        "ADX",
        "ATR",
        "BB.upper",
        "BB.lower",
        "SMA20",
    ];
    let stride = per_tf_cols.len();
    let mut columns = Vec::with_capacity(tfs.len() * stride);
    for tf in tfs {
        for c in per_tf_cols {
            columns.push(tf.col(c));
        }
    }

    let mut row = scanner.fetch_ticker_columns(market, &full_sym, &columns)?;
    if row.is_none()
        && let Some(alt_ex) = index.pick_fallback_exchange(&full_sym, &resolved_ex)
    {
        let bare = full_sym
            .split_once(':')
            .map(|(_, s)| s)
            .unwrap_or(&full_sym)
            .to_owned();
        if let Ok((alt_full, alt_mkt, alt_prefix)) = resolve_symbol(&bare, Some(&alt_ex))
            && let Ok(Some(alt_row)) = scanner.fetch_ticker_columns(alt_mkt, &alt_full, &columns)
        {
            full_sym = alt_full;
            market = alt_mkt;
            resolved_ex = alt_prefix;
            row = Some(alt_row);
        }
    }

    let Some(row) = row else {
        return Err(TvError::symbol_not_found(format!(
            "Symbol '{full_sym}' not found for multi-timeframe analysis"
        )));
    };

    let mut tf_map = serde_json::Map::new();
    let mut scored: Vec<(&'static str, f64)> = Vec::new();

    for (idx, tf) in tfs.iter().enumerate() {
        let base = idx * stride;
        let f = |off: usize| val_f64(row.d.get(base + off));
        let close = f(0);
        let change = f(1);
        let rec = f(2);
        let rsi = f(3);
        let macd = f(4);
        let macd_sig = f(5);
        let ema20 = f(6);
        let ema50 = f(7);
        let ema200 = f(8);
        let adx = f(9);
        let atr = f(10);
        let bb_u = f(11);
        let bb_l = f(12);
        let sma20 = f(13);

        if close.is_none() && rec.is_none() {
            tf_map.insert(
                tf.canonical().to_owned(),
                json!({ "available": false, "reason": "No data on this timeframe" }),
            );
            continue;
        }

        // Compute directional bias score in [-1.0, +1.0]
        let mut pts = 0.0;
        let mut max_pts = 0.0;
        if let Some(r) = rec {
            pts += r * 2.0;
            max_pts += 2.0;
        }
        if let (Some(c), Some(e20)) = (close, ema20) {
            pts += if c > e20 { 0.5 } else { -0.5 };
            max_pts += 0.5;
        }
        if let (Some(c), Some(e50)) = (close, ema50) {
            pts += if c > e50 { 0.5 } else { -0.5 };
            max_pts += 0.5;
        }
        if let (Some(c), Some(e200)) = (close, ema200) {
            pts += if c > e200 { 1.0 } else { -1.0 };
            max_pts += 1.0;
        }
        if let (Some(m), Some(s)) = (macd, macd_sig) {
            pts += if m > s { 0.5 } else { -0.5 };
            max_pts += 0.5;
        }
        if let Some(r) = rsi {
            pts += if r > 55.0 {
                0.5
            } else if r < 45.0 {
                -0.5
            } else {
                0.0
            };
            max_pts += 0.5;
        }

        let bias = if max_pts > 0.0 { pts / max_pts } else { 0.0 };
        scored.push((tf.canonical(), bias));

        let tf_label = if bias >= 0.45 {
            "STRONG_BULLISH"
        } else if bias >= 0.15 {
            "BULLISH"
        } else if bias <= -0.45 {
            "STRONG_BEARISH"
        } else if bias <= -0.15 {
            "BEARISH"
        } else {
            "NEUTRAL"
        };

        let (_, bb_sig) = compute_bb_rating_signal(close, bb_u, bb_l, sma20);

        tf_map.insert(
            tf.canonical().to_owned(),
            json!({
                "available": true,
                "close": close,
                "change_pct": change.map(round2),
                "recommend_all": rec.map(round3),
                "rsi": rsi.map(round2),
                "adx": adx.map(round2),
                "atr": atr,
                "bb_signal": bb_sig,
                "bias_score": round3(bias),
                "bias_label": tf_label,
            }),
        );
    }

    let bull_count = scored.iter().filter(|(_, b)| *b >= 0.15).count();
    let bear_count = scored.iter().filter(|(_, b)| *b <= -0.15).count();
    let total = scored.len();
    let avg_bias = if total > 0 {
        scored.iter().map(|(_, b)| *b).sum::<f64>() / total as f64
    } else {
        0.0
    };

    let alignment_status = if total >= 3 && bull_count == total {
        "FULLY ALIGNED BULLISH"
    } else if total >= 3 && bear_count == total {
        "FULLY ALIGNED BEARISH"
    } else if bull_count >= 3 && bear_count == 0 {
        "MOSTLY BULLISH"
    } else if bear_count >= 3 && bull_count == 0 {
        "MOSTLY BEARISH"
    } else if avg_bias >= 0.2 {
        "LEAN BULLISH"
    } else if avg_bias <= -0.2 {
        "LEAN BEARISH"
    } else {
        "MIXED/RANGING"
    };

    // Battle-tested Arena MTF_VERDICT_MAP (leans conservatively map to HOLD)
    let (final_verdict, confidence_hint) = match alignment_status {
        "FULLY ALIGNED BULLISH" => ("LONG", 0.85),
        "MOSTLY BULLISH" => ("LONG", 0.70),
        "LEAN BULLISH" => ("HOLD", 0.55),
        "MIXED/RANGING" => ("HOLD", 0.50),
        "LEAN BEARISH" => ("HOLD", 0.55),
        "MOSTLY BEARISH" => ("SHORT", 0.70),
        "FULLY ALIGNED BEARISH" => ("SHORT", 0.85),
        _ => ("HOLD", 0.50),
    };

    Ok(json!({
        "symbol": row.s,
        "exchange": resolved_ex,
        "market": market,
        "final_verdict": final_verdict,
        "confidence_hint": confidence_hint,
        "alignment": {
            "status": alignment_status,
            "bullish_timeframes": bull_count,
            "bearish_timeframes": bear_count,
            "evaluated_timeframes": total,
            "average_bias": round3(avg_bias),
        },
        "timeframes": Value::Object(tf_map),
    }))
}

/// 1-POST Batch Multi-Ticker TA + 5-TF Alignment + Stock Score + Trade Setup (up to 50 tickers!).
/// Designed for AI agents that need fast TA across an entire portfolio/watchlist in <250ms.
pub fn build_batch_ta(scanner: &ScannerClient, tickers: &[String]) -> TvResult<Vec<Value>> {
    if tickers.is_empty() {
        return Ok(Vec::new());
    }
    let tfs = [
        Timeframe::W1,
        Timeframe::D1,
        Timeframe::H4,
        Timeframe::H1,
        Timeframe::M15,
    ];
    let tf_cols = [
        "close",
        "Recommend.All",
        "RSI",
        "MACD.macd",
        "MACD.signal",
        "EMA20",
        "EMA50",
        "EMA200",
    ];
    let stride = tf_cols.len();
    let mut columns = Vec::with_capacity(tfs.len() * stride + 12);
    for tf in tfs {
        for c in tf_cols {
            columns.push(tf.col(c));
        }
    }
    let extra_base = columns.len();
    let extra_cols = [
        "description",
        "change",
        "volume",
        "relative_volume_10d_calc",
        "ATR",
        "ADX",
        "BB.upper",
        "BB.lower",
        "SMA20",
        "Pivot.M.Classic.S1",
        "Pivot.M.Classic.R1",
        "currency",
    ];
    for c in extra_cols {
        columns.push(c.to_owned());
    }

    let payload = json!({
        "symbols": { "tickers": tickers, "query": { "types": [] } },
        "columns": columns,
        "range": [0, tickers.len()],
    });
    let resp = scanner.scan("global", &payload)?;

    let mut ranked: Vec<(f64, Value)> = Vec::with_capacity(resp.data.len());
    for row in &resp.data {
        let mut bull_count = 0usize;
        let mut bear_count = 0usize;
        let mut bias_sum = 0.0f64;
        let mut eval_count = 0usize;
        let mut tf_summary = serde_json::Map::new();

        for (ti, tf) in tfs.iter().enumerate() {
            let b = ti * stride;
            let f = |off: usize| val_f64(row.d.get(b + off));
            let close = f(0);
            let rec = f(1);
            let rsi_v = f(2);
            let macd_v = f(3);
            let macd_s = f(4);
            let e20 = f(5);
            let e50 = f(6);
            let e200 = f(7);

            if close.is_none() && rec.is_none() {
                continue;
            }
            let mut pts = 0.0;
            let mut max_pts = 0.0;
            if let Some(r) = rec {
                pts += r * 2.0;
                max_pts += 2.0;
            }
            if let (Some(c), Some(e)) = (close, e20) {
                pts += if c > e { 0.5 } else { -0.5 };
                max_pts += 0.5;
            }
            if let (Some(c), Some(e)) = (close, e50) {
                pts += if c > e { 0.5 } else { -0.5 };
                max_pts += 0.5;
            }
            if let (Some(c), Some(e)) = (close, e200) {
                pts += if c > e { 1.0 } else { -1.0 };
                max_pts += 1.0;
            }
            if let (Some(m), Some(s)) = (macd_v, macd_s) {
                pts += if m > s { 0.5 } else { -0.5 };
                max_pts += 0.5;
            }
            if let Some(r) = rsi_v {
                pts += if r > 55.0 {
                    0.5
                } else if r < 45.0 {
                    -0.5
                } else {
                    0.0
                };
                max_pts += 0.5;
            }

            let bias = if max_pts > 0.0 { pts / max_pts } else { 0.0 };
            eval_count += 1;
            bias_sum += bias;
            if bias >= 0.15 {
                bull_count += 1;
            } else if bias <= -0.15 {
                bear_count += 1;
            }
            tf_summary.insert(tf.canonical().to_owned(), json!(round2(bias)));
        }

        let avg_bias = if eval_count > 0 {
            bias_sum / eval_count as f64
        } else {
            0.0
        };
        let alignment = if eval_count >= 3 && bull_count == eval_count {
            "FULLY ALIGNED BULLISH"
        } else if eval_count >= 3 && bear_count == eval_count {
            "FULLY ALIGNED BEARISH"
        } else if bull_count >= 3 && bear_count == 0 {
            "MOSTLY BULLISH"
        } else if bear_count >= 3 && bull_count == 0 {
            "MOSTLY BEARISH"
        } else if avg_bias >= 0.2 {
            "LEAN BULLISH"
        } else if avg_bias <= -0.2 {
            "LEAN BEARISH"
        } else {
            "MIXED/RANGING"
        };
        let (verdict, conf) = match alignment {
            "FULLY ALIGNED BULLISH" => ("LONG", 0.85),
            "MOSTLY BULLISH" => ("LONG", 0.70),
            "LEAN BULLISH" | "LEAN BEARISH" => ("HOLD", 0.55),
            "MOSTLY BEARISH" => ("SHORT", 0.70),
            "FULLY ALIGNED BEARISH" => ("SHORT", 0.85),
            _ => ("HOLD", 0.50),
        };

        // Daily fields (index 1 in tfs)
        let d_base = stride;
        let close = val_f64(row.d.get(d_base));
        let rec_d = val_f64(row.d.get(d_base + 1));
        let rsi_d = val_f64(row.d.get(d_base + 2));
        let macd_d = val_f64(row.d.get(d_base + 3));
        let macd_sd = val_f64(row.d.get(d_base + 4));
        let e20_d = val_f64(row.d.get(d_base + 5));
        let e50_d = val_f64(row.d.get(d_base + 6));
        let e200_d = val_f64(row.d.get(d_base + 7));

        let ef = |off: usize| val_f64(row.d.get(extra_base + off));
        let desc = val_str(row.d.get(extra_base));
        let change_pct = ef(1);
        let volume = ef(2);
        let rvol = ef(3);
        let atr_d = ef(4);
        let adx_d = ef(5);
        let bb_u = ef(6);
        let bb_l = ef(7);
        let sma20 = ef(8);
        let piv_s1 = ef(9);
        let piv_r1 = ef(10);
        let currency = val_str(row.d.get(extra_base + 11));

        let score = compute_stock_score(
            close, e20_d, e50_d, e200_d, rsi_d, macd_d, macd_sd, adx_d, rvol, rec_d,
        );
        let setup = compute_trade_setup(close, atr_d, bb_l, bb_u, piv_s1, piv_r1, rec_d);
        let (_, bb_sig) = compute_bb_rating_signal(close, bb_u, bb_l, sma20);

        let conviction_rank = (if verdict != "HOLD" { 100.0 } else { 0.0 })
            + conf * 50.0
            + avg_bias.abs() * 25.0
            + rvol.unwrap_or(1.0).min(5.0) * 3.0;

        let exchange = row.s.split_once(':').map(|(e, _)| e.to_owned());
        ranked.push((
            conviction_rank,
            json!({
                "symbol": row.s,
                "exchange": exchange,
                "description": desc,
                "currency": currency,
                "close": close,
                "change_pct": change_pct.map(round2),
                "volume": volume,
                "relative_volume_10d": rvol.map(round2),
                "final_verdict": verdict,
                "confidence_hint": conf,
                "alignment": alignment,
                "average_bias": round3(avg_bias),
                "tf_biases": Value::Object(tf_summary),
                "daily_ta": {
                    "rsi": rsi_d.map(round2),
                    "adx": adx_d.map(round2),
                    "atr": atr_d.map(round4),
                    "macd": macd_d.map(round4),
                    "macd_signal": macd_sd.map(round4),
                    "ema20": e20_d.map(round4),
                    "ema50": e50_d.map(round4),
                    "ema200": e200_d.map(round4),
                    "bb_signal": bb_sig,
                    "recommend_all": rec_d.map(round3),
                },
                "stock_score": score,
                "trade_setup": setup,
            }),
        ));
    }

    ranked.sort_by(|a, b| b.0.total_cmp(&a.0));
    Ok(ranked.into_iter().map(|(_, v)| v).collect())
}

/// Universal Fibonacci retracement & extension on ANY TradingView market/symbol.
pub fn build_fibonacci_retracement(
    scanner: &ScannerClient,
    symbol: &str,
    exchange: Option<&str>,
    lookback: &str,
) -> TvResult<Value> {
    let (full_sym, market, resolved_ex) = resolve_symbol(symbol, exchange)?;
    let (high_col, low_col, norm_lb) = match lookback.trim().to_ascii_uppercase().as_str() {
        "1M" => ("High.1M", "Low.1M", "1M"),
        "3M" => ("High.3M", "Low.3M", "3M"),
        "6M" => ("High.6M", "Low.6M", "6M"),
        "52W" | "1Y" | "" => ("price_52_week_high", "price_52_week_low", "52W"),
        "ALL" => ("High.All", "Low.All", "ALL"),
        other => {
            return Err(TvError::invalid_param(format!(
                "Invalid lookback '{other}'. Use 1M, 3M, 6M, 52W, or ALL."
            )));
        }
    };

    let cols = vec![
        "close".to_owned(),
        high_col.to_owned(),
        low_col.to_owned(),
        "ATR".to_owned(),
    ];
    let Some(row) = scanner.fetch_ticker_columns(market, &full_sym, &cols)? else {
        return Err(TvError::symbol_not_found(format!(
            "Symbol '{full_sym}' not found on TradingView"
        )));
    };
    let close =
        val_f64(row.d.first()).ok_or_else(|| TvError::new(ErrorCode::NoData, "Missing close"))?;
    let swing_high = val_f64(row.d.get(1))
        .ok_or_else(|| TvError::new(ErrorCode::NoData, format!("Missing {high_col}")))?;
    let swing_low = val_f64(row.d.get(2))
        .ok_or_else(|| TvError::new(ErrorCode::NoData, format!("Missing {low_col}")))?;
    let range = swing_high - swing_low;
    if range <= 0.0 {
        return Err(TvError::new(ErrorCode::NoData, "Degenerate high/low range"));
    }

    let pos_pct = ((close - swing_low) / range) * 100.0;
    let level = |ratio: f64| round4(swing_high - range * ratio);
    let ext = |ratio: f64| round4(swing_low + range * ratio);

    let zone = if pos_pct >= 78.6 {
        "UPPER_RESISTANCE_ZONE"
    } else if pos_pct >= 61.8 {
        "BULLISH_CONTINUATION_ZONE"
    } else if pos_pct >= 38.2 {
        "GOLDEN_POCKET_EQUILIBRIUM"
    } else if pos_pct >= 23.6 {
        "DEEP_RETRACEMENT_SUPPORT"
    } else {
        "RANGE_LOW_ZONE"
    };

    Ok(json!({
        "symbol": row.s,
        "exchange": resolved_ex,
        "lookback": norm_lb,
        "close": close,
        "swing_high": swing_high,
        "swing_low": swing_low,
        "range_pct": round2(range / swing_low * 100.0),
        "price_position_pct": round2(pos_pct),
        "zone": zone,
        "retracements_from_high": {
            "0.0%": round4(swing_high),
            "23.6%": level(0.236),
            "38.2%": level(0.382),
            "50.0%": level(0.500),
            "61.8%": level(0.618),
            "78.6%": level(0.786),
            "100.0%": round4(swing_low),
        },
        "extensions_above_high": {
            "127.2%": ext(1.272),
            "161.8%": ext(1.618),
            "200.0%": ext(2.000),
        }
    }))
}

/// Pure-Rust deep chart analysis over TradingView WebSocket OHLCV bars.
/// Upgraded port of `tradingview-pilot/src/chart-latent.ts` + `pilot-ta.pine`:
/// - Full indicator suite (EMA 9/21/50/200, RSI 14, MACD 12/26/9, Stoch 14/3, ADX/DMI 14, BB 20/2, ATR 14)
/// - 5-bar fractal swing highs & lows
/// - OLS linear regression trend (slope % per bar & R²)
/// - ATR-scaled S/R key-level clustering (works for $0.001 altcoins, $150 stocks, and $100k BTC!)
#[derive(Debug, Clone, Serialize)]
pub struct SwingPoint {
    pub index: usize,
    pub time: i64,
    pub price: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct SrLevel {
    pub price: f64,
    pub touches: usize,
    pub kind: String,
    pub distance_pct: f64,
}

/// Extract 5-bar fractal swing highs, swing lows, ATR14, and ATR-clustered S/R levels from OHLCV.
pub fn extract_swings_and_sr(
    candles: &[Candle],
) -> (Vec<SwingPoint>, Vec<SwingPoint>, Vec<SrLevel>, f64) {
    let n = candles.len();
    if n < 15 {
        return (Vec::new(), Vec::new(), Vec::new(), 0.0);
    }
    let closes: Vec<f64> = candles.iter().map(|c| c.close).collect();
    let highs: Vec<f64> = candles.iter().map(|c| c.high).collect();
    let lows: Vec<f64> = candles.iter().map(|c| c.low).collect();
    let last_atr = atr(&highs, &lows, &closes, 14)
        .last()
        .copied()
        .filter(|v| v.is_finite() && *v > 0.0)
        .unwrap_or(candles[n - 1].close * 0.015);

    let mut swing_highs = Vec::new();
    let mut swing_lows = Vec::new();
    for i in 2..n.saturating_sub(2) {
        let h = candles[i].high;
        if h > candles[i - 1].high
            && h > candles[i - 2].high
            && h > candles[i + 1].high
            && h > candles[i + 2].high
        {
            swing_highs.push(SwingPoint {
                index: i,
                time: candles[i].time,
                price: h,
            });
        }
        let l = candles[i].low;
        if l < candles[i - 1].low
            && l < candles[i - 2].low
            && l < candles[i + 1].low
            && l < candles[i + 2].low
        {
            swing_lows.push(SwingPoint {
                index: i,
                time: candles[i].time,
                price: l,
            });
        }
    }

    let tolerance = (last_atr * 0.75).max(candles[n - 1].close * 0.005);
    let levels = cluster_sr_levels(&swing_highs, &swing_lows, candles[n - 1].close, tolerance);
    (swing_highs, swing_lows, levels, last_atr)
}

/// Detect regular bullish/bearish RSI & MACD divergences across the latest swing points,
/// plus actionable candlestick patterns on the most recent 1–3 bars.
pub fn detect_divergences_and_candles(
    candles: &[Candle],
    swing_highs: &[SwingPoint],
    swing_lows: &[SwingPoint],
    rsi14: &[f64],
    macd_hist: &[f64],
) -> (Vec<Value>, Vec<String>) {
    let mut divergences = Vec::new();
    let n = candles.len();

    // Bearish divergence: last 2 swing highs -> Higher Price High + Lower RSI or MACD Hist
    if swing_highs.len() >= 2 {
        let a = &swing_highs[swing_highs.len() - 2];
        let b = &swing_highs[swing_highs.len() - 1];
        if b.index + 35 >= n && b.price > a.price * 1.003 {
            let ra = rsi14.get(a.index).copied().unwrap_or(50.0);
            let rb = rsi14.get(b.index).copied().unwrap_or(50.0);
            if rb + 2.5 < ra {
                divergences.push(json!({
                    "type": "BEARISH_RSI_DIVERGENCE",
                    "signal": "BEARISH",
                    "price_swing_1": round4(a.price),
                    "price_swing_2": round4(b.price),
                    "rsi_1": round2(ra),
                    "rsi_2": round2(rb),
                    "note": "Higher price high with lower RSI peak (momentum weakening)",
                }));
            }
            let ma = macd_hist.get(a.index).copied().unwrap_or(0.0);
            let mb = macd_hist.get(b.index).copied().unwrap_or(0.0);
            if ma > 0.0 && mb < ma * 0.8 {
                divergences.push(json!({
                    "type": "BEARISH_MACD_DIVERGENCE",
                    "signal": "BEARISH",
                    "price_swing_1": round4(a.price),
                    "price_swing_2": round4(b.price),
                    "macd_hist_1": round4(ma),
                    "macd_hist_2": round4(mb),
                    "note": "Higher price high with weaker MACD histogram peak",
                }));
            }
        }
    }

    // Bullish divergence: last 2 swing lows -> Lower Price Low + Higher RSI or MACD Hist
    if swing_lows.len() >= 2 {
        let a = &swing_lows[swing_lows.len() - 2];
        let b = &swing_lows[swing_lows.len() - 1];
        if b.index + 35 >= n && b.price < a.price * 0.997 {
            let ra = rsi14.get(a.index).copied().unwrap_or(50.0);
            let rb = rsi14.get(b.index).copied().unwrap_or(50.0);
            if rb > ra + 2.5 {
                divergences.push(json!({
                    "type": "BULLISH_RSI_DIVERGENCE",
                    "signal": "BULLISH",
                    "price_swing_1": round4(a.price),
                    "price_swing_2": round4(b.price),
                    "rsi_1": round2(ra),
                    "rsi_2": round2(rb),
                    "note": "Lower price low with higher RSI trough (selling exhaustion)",
                }));
            }
            let ma = macd_hist.get(a.index).copied().unwrap_or(0.0);
            let mb = macd_hist.get(b.index).copied().unwrap_or(0.0);
            if ma < 0.0 && mb > ma * 0.8 {
                divergences.push(json!({
                    "type": "BULLISH_MACD_DIVERGENCE",
                    "signal": "BULLISH",
                    "price_swing_1": round4(a.price),
                    "price_swing_2": round4(b.price),
                    "macd_hist_1": round4(ma),
                    "macd_hist_2": round4(mb),
                    "note": "Lower price low with improving MACD histogram trough",
                }));
            }
        }
    }

    // Actionable candlestick patterns on the latest 1–3 bars
    let mut patterns = Vec::new();
    if n >= 3 {
        let c0 = &candles[n - 1];
        let c1 = &candles[n - 2];
        let c2 = &candles[n - 3];
        let range0 = (c0.high - c0.low).max(1e-9);
        let body0 = (c0.close - c0.open).abs();
        let upper_wick0 = c0.high - c0.open.max(c0.close);
        let lower_wick0 = c0.open.min(c0.close) - c0.low;
        let bull0 = c0.close > c0.open;
        let bull1 = c1.close > c1.open;
        let body1 = (c1.close - c1.open).abs();

        if body0 / range0 <= 0.12 {
            patterns.push("DOJI".to_owned());
        }
        if lower_wick0 >= body0 * 2.0 && upper_wick0 <= body0 * 0.5 && body0 / range0 >= 0.12 {
            patterns.push("HAMMER".to_owned());
        }
        if upper_wick0 >= body0 * 2.0 && lower_wick0 <= body0 * 0.5 && body0 / range0 >= 0.12 {
            patterns.push("SHOOTING_STAR".to_owned());
        }
        if body0 / range0 >= 0.82 {
            patterns.push(
                if bull0 {
                    "MARUBOZU_BULL"
                } else {
                    "MARUBOZU_BEAR"
                }
                .to_owned(),
            );
        }
        if bull0 && !bull1 && c0.open <= c1.close && c0.close >= c1.open && body0 > body1 {
            patterns.push("BULLISH_ENGULFING".to_owned());
        }
        if !bull0 && bull1 && c0.open >= c1.close && c0.close <= c1.open && body0 > body1 {
            patterns.push("BEARISH_ENGULFING".to_owned());
        }
        if c0.high <= c1.high && c0.low >= c1.low {
            patterns.push("INSIDE_BAR".to_owned());
        }
        let body2 = (c2.close - c2.open).abs();
        let range2 = (c2.high - c2.low).max(1e-9);
        let range1 = (c1.high - c1.low).max(1e-9);
        if c2.close < c2.open
            && body2 / range2 > 0.5
            && body1 / range1 < 0.3
            && bull0
            && c0.close > (c2.open + c2.close) / 2.0
        {
            patterns.push("MORNING_STAR".to_owned());
        }
        if c2.close > c2.open
            && body2 / range2 > 0.5
            && body1 / range1 < 0.3
            && !bull0
            && c0.close < (c2.open + c2.close) / 2.0
        {
            patterns.push("EVENING_STAR".to_owned());
        }
    }

    (divergences, patterns)
}

pub fn analyze_ohlcv_bars(symbol: &str, timeframe: &str, candles: &[Candle]) -> TvResult<Value> {
    if candles.len() < 30 {
        return Err(TvError::new(
            ErrorCode::NoData,
            format!(
                "Need at least 30 candles for deep chart analysis, got {}",
                candles.len()
            ),
        ));
    }

    let closes: Vec<f64> = candles.iter().map(|c| c.close).collect();
    let highs: Vec<f64> = candles.iter().map(|c| c.high).collect();
    let lows: Vec<f64> = candles.iter().map(|c| c.low).collect();
    let vols: Vec<f64> = candles.iter().map(|c| c.volume).collect();
    let n = candles.len();
    let last = &candles[n - 1];

    let ema9 = ema(&closes, 9);
    let ema21 = ema(&closes, 21);
    let ema50 = ema(&closes, 50);
    let ema200 = ema(&closes, 200);
    let rsi14 = rsi(&closes, 14);
    let (macd_line, macd_sig, macd_hist) = macd(&closes, 12, 26, 9);
    let (bb_u, bb_m, bb_l) = bollinger(&closes, 20, 2.0);
    let atr14 = atr(&highs, &lows, &closes, 14);
    let (adx14, di_plus, di_minus) = adx_dmi(&highs, &lows, &closes, 14);
    let stoch_k = stoch_k_series(&highs, &lows, &closes, 14, 3);

    let last_ema9 = ema9[n - 1];
    let last_ema21 = ema21[n - 1];
    let last_ema50 = ema50[n - 1];
    let last_ema200 = ema200[n - 1];
    let last_rsi = rsi14[n - 1];
    let last_atr = atr14[n - 1];

    // 5-bar fractal swing highs & lows (2 bars left + 2 bars right)
    let mut swing_highs = Vec::new();
    let mut swing_lows = Vec::new();
    for i in 2..n.saturating_sub(2) {
        let h = candles[i].high;
        if h > candles[i - 1].high
            && h > candles[i - 2].high
            && h > candles[i + 1].high
            && h > candles[i + 2].high
        {
            swing_highs.push(SwingPoint {
                index: i,
                time: candles[i].time,
                price: h,
            });
        }
        let l = candles[i].low;
        if l < candles[i - 1].low
            && l < candles[i - 2].low
            && l < candles[i + 1].low
            && l < candles[i + 2].low
        {
            swing_lows.push(SwingPoint {
                index: i,
                time: candles[i].time,
                price: l,
            });
        }
    }

    // OLS linear regression on last 50 closes
    let reg_slice = &closes[n.saturating_sub(50)..];
    let (slope, r2) = ols_regression(reg_slice);
    let slope_pct_per_bar = if last.close > 0.0 {
        (slope / last.close) * 100.0
    } else {
        0.0
    };
    let trend_direction = if slope_pct_per_bar > 0.05 && r2 >= 0.25 {
        "UPTREND"
    } else if slope_pct_per_bar < -0.05 && r2 >= 0.25 {
        "DOWNTREND"
    } else {
        "RANGING"
    };

    // ATR-scaled S/R clustering (fixes tradingview-pilot's broken BTC /100 rounding!)
    let tolerance = (last_atr * 0.75).max(last.close * 0.005);
    let levels = cluster_sr_levels(&swing_highs, &swing_lows, last.close, tolerance);

    // Volume ratio vs 20-bar SMA
    let vol_sma20 = sma(&vols, 20)[n - 1];
    let vol_ratio = if vol_sma20 > 0.0 {
        last.volume / vol_sma20
    } else {
        1.0
    };

    // Composite signal ported from pilot-ta.pine
    let bull_count = [last_ema9, last_ema21, last_ema50, last_ema200]
        .iter()
        .filter(|&&e| e.is_finite() && last.close > e)
        .count();
    let ema_aligned = last_ema9 > last_ema21 && last_ema21 > last_ema50 && last_ema50 > last_ema200;
    let trend_score = if ema_aligned {
        2
    } else if bull_count >= 2 {
        1
    } else if bull_count == 1 {
        0
    } else {
        -1
    };
    let mom_score = if last_rsi > 55.0 {
        1
    } else if last_rsi < 45.0 {
        -1
    } else {
        0
    };
    let macd_score = if macd_line[n - 1] > macd_sig[n - 1] {
        1
    } else {
        -1
    };
    let adx_score = if adx14[n - 1] > 25.0 { 1 } else { 0 };
    let vol_score = if vol_ratio > 1.2 { 1 } else { 0 };
    let composite = trend_score * 2 + mom_score + macd_score + adx_score + vol_score;
    let signal = if composite >= 5 {
        "STRONG_BUY"
    } else if composite >= 3 {
        "BUY"
    } else if composite >= 1 {
        "NEUTRAL"
    } else if composite >= -1 {
        "SELL"
    } else {
        "STRONG_SELL"
    };

    let (divergences, candle_patterns) =
        detect_divergences_and_candles(candles, &swing_highs, &swing_lows, &rsi14, &macd_hist);

    let recent_sh: Vec<&SwingPoint> = swing_highs.iter().rev().take(10).collect();
    let recent_sl: Vec<&SwingPoint> = swing_lows.iter().rev().take(10).collect();

    Ok(json!({
        "symbol": symbol,
        "timeframe": timeframe,
        "bars_analyzed": n,
        "latest_candle": last,
        "composite": {
            "signal": signal,
            "score": composite,
            "ema_aligned_bullish": ema_aligned,
            "emas_above_count": bull_count,
        },
        "divergences": divergences,
        "candlestick_patterns": candle_patterns,
        "indicators": {
            "ema9": round4(last_ema9),
            "ema21": round4(last_ema21),
            "ema50": round4(last_ema50),
            "ema200": round4(last_ema200),
            "rsi14": round2(last_rsi),
            "macd": round4(macd_line[n - 1]),
            "macd_signal": round4(macd_sig[n - 1]),
            "macd_hist": round4(macd_hist[n - 1]),
            "stoch_k": round2(stoch_k[n - 1]),
            "adx14": round2(adx14[n - 1]),
            "di_plus": round2(di_plus[n - 1]),
            "di_minus": round2(di_minus[n - 1]),
            "bb_upper": round4(bb_u[n - 1]),
            "bb_middle": round4(bb_m[n - 1]),
            "bb_lower": round4(bb_l[n - 1]),
            "atr14": round4(last_atr),
            "atr_pct": if last.close > 0.0 { round2(last_atr / last.close * 100.0) } else { 0.0 },
            "volume_ratio_20": round2(vol_ratio),
        },
        "trend_regression_50": {
            "direction": trend_direction,
            "slope_pct_per_bar": round4(slope_pct_per_bar),
            "r_squared": round3(r2),
        },
        "key_levels": levels,
        "recent_swing_highs": recent_sh,
        "recent_swing_lows": recent_sl,
    }))
}

/// Smart Money Analysis (MCDX + Banker Fund Oscillator + CMF/MFI/OBV volume flow consensus)
/// directly over real TradingView WebSocket OHLCV bars.
pub fn analyze_smart_money(symbol: &str, timeframe: &str, candles: &[Candle]) -> TvResult<Value> {
    if candles.len() < 60 {
        return Err(TvError::new(
            ErrorCode::NoData,
            format!(
                "Need at least 60 candles for smart money analysis, got {}",
                candles.len()
            ),
        ));
    }
    let n = candles.len();
    let closes: Vec<f64> = candles.iter().map(|c| c.close).collect();
    let highs: Vec<f64> = candles.iter().map(|c| c.high).collect();
    let lows: Vec<f64> = candles.iter().map(|c| c.low).collect();
    let vols: Vec<f64> = candles.iter().map(|c| c.volume).collect();

    // 1. MCDX-style decomposition (Banker = RSI50, Hot Money = RSI40, Retail = RSI14)
    let r50 = rsi(&closes, 50)[n - 1];
    let r40 = rsi(&closes, 40)[n - 1];
    let r14 = rsi(&closes, 14)[n - 1];
    let banker_pct = ((r50 - 50.0) * 1.5).clamp(0.0, 100.0);
    let hot_money_pct = ((r40 - 30.0) * 0.7).clamp(0.0, 100.0 - banker_pct);
    let retail_pct = (100.0 - banker_pct - hot_money_pct).max(0.0);
    let mcdx_signal = if banker_pct >= 50.0 {
        "STRONG_ACCUMULATION"
    } else if banker_pct >= 25.0 {
        "ACCUMULATION"
    } else if retail_pct >= 65.0 && r14 < 45.0 {
        "DISTRIBUTION"
    } else {
        "NEUTRAL"
    };

    // 2. Banker Fund Oscillator (EMA13-smoothed 34-bar weighted typical-price stochastic)
    let wtp: Vec<f64> = candles
        .iter()
        .map(|c| (2.0 * c.close + c.high + c.low) / 4.0)
        .collect();
    let mut raw_stoch = vec![50.0; n];
    for i in 33..n {
        let win = &wtp[i - 33..=i];
        let lo = win.iter().copied().fold(f64::INFINITY, f64::min);
        let hi = win.iter().copied().fold(f64::NEG_INFINITY, f64::max);
        raw_stoch[i] = if hi > lo {
            (wtp[i] - lo) / (hi - lo) * 100.0
        } else {
            50.0
        };
    }
    let fund_line = ema(&raw_stoch, 13);
    let fund_val = fund_line[n - 1];
    let fund_prev = fund_line[n - 2];
    let fund_signal = if fund_val > 75.0 {
        "INSTITUTIONAL_BULL_DOMINANCE"
    } else if fund_val > 50.0 && fund_val > fund_prev {
        "INFLOW_RISING"
    } else if fund_val < 25.0 {
        "CAPITULATION_OR_EXIT"
    } else if fund_val < 50.0 && fund_val < fund_prev {
        "OUTFLOW_FALLING"
    } else {
        "NEUTRAL"
    };

    // 3. Volume Flow Composite (CMF20 + MFI14 + OBV 20-bar slope)
    let cmf20 = chaikin_money_flow(candles, 20);
    let mfi14 = money_flow_index(&highs, &lows, &closes, &vols, 14);
    let mut obv = vec![0.0; n];
    for i in 1..n {
        obv[i] = obv[i - 1]
            + if closes[i] > closes[i - 1] {
                vols[i]
            } else if closes[i] < closes[i - 1] {
                -vols[i]
            } else {
                0.0
            };
    }
    let obv_rising = obv[n - 1] > obv[n.saturating_sub(21)];
    let vf_score = (if cmf20 > 0.05 {
        1
    } else if cmf20 < -0.05 {
        -1
    } else {
        0
    }) + (if mfi14 > 55.0 {
        1
    } else if mfi14 < 45.0 {
        -1
    } else {
        0
    }) + (if obv_rising { 1 } else { -1 });
    let vf_signal = if vf_score >= 2 {
        "ACCUMULATION"
    } else if vf_score <= -2 {
        "DISTRIBUTION"
    } else {
        "NEUTRAL"
    };

    // Consensus across all 3 families
    let mut bull_votes = 0;
    let mut bear_votes = 0;
    if matches!(mcdx_signal, "STRONG_ACCUMULATION" | "ACCUMULATION") {
        bull_votes += 1;
    } else if mcdx_signal == "DISTRIBUTION" {
        bear_votes += 1;
    }
    if matches!(
        fund_signal,
        "INSTITUTIONAL_BULL_DOMINANCE" | "INFLOW_RISING"
    ) {
        bull_votes += 1;
    } else if matches!(fund_signal, "CAPITULATION_OR_EXIT" | "OUTFLOW_FALLING") {
        bear_votes += 1;
    }
    if vf_signal == "ACCUMULATION" {
        bull_votes += 1;
    } else if vf_signal == "DISTRIBUTION" {
        bear_votes += 1;
    }

    let consensus = if bull_votes >= 2 && bear_votes == 0 {
        "SMART_MONEY_ACCUMULATING"
    } else if bear_votes >= 2 && bull_votes == 0 {
        "SMART_MONEY_DISTRIBUTING"
    } else {
        "MIXED_OR_NEUTRAL"
    };

    Ok(json!({
        "symbol": symbol,
        "timeframe": timeframe,
        "bars_analyzed": n,
        "consensus": {
            "verdict": consensus,
            "bullish_models": bull_votes,
            "bearish_models": bear_votes,
        },
        "mcdx_style": {
            "banker_pct": round2(banker_pct),
            "hot_money_pct": round2(hot_money_pct),
            "retail_pct": round2(retail_pct),
            "signal": mcdx_signal,
        },
        "banker_fund_oscillator": {
            "value": round2(fund_val),
            "delta": round2(fund_val - fund_prev),
            "signal": fund_signal,
        },
        "volume_flow_composite": {
            "cmf20": round3(cmf20),
            "mfi14": round2(mfi14),
            "obv_20bar_rising": obv_rising,
            "signal": vf_signal,
        }
    }))
}

pub fn cluster_sr_levels(
    swing_highs: &[SwingPoint],
    swing_lows: &[SwingPoint],
    current_price: f64,
    tolerance: f64,
) -> Vec<SrLevel> {
    let mut points: Vec<f64> = Vec::with_capacity(swing_highs.len() + swing_lows.len());
    points.extend(swing_highs.iter().map(|s| s.price));
    points.extend(swing_lows.iter().map(|s| s.price));
    points.sort_by(|a, b| a.total_cmp(b));

    let mut clusters: Vec<(f64, usize)> = Vec::new();
    for p in points {
        if let Some(last) = clusters.last_mut()
            && (p - last.0).abs() <= tolerance
        {
            let count = last.1 + 1;
            last.0 = (last.0 * last.1 as f64 + p) / count as f64;
            last.1 = count;
        } else {
            clusters.push((p, 1));
        }
    }

    let mut levels: Vec<SrLevel> = clusters
        .into_iter()
        .filter(|(_, count)| *count >= 2)
        .map(|(price, touches)| {
            let kind = if price >= current_price {
                "resistance"
            } else {
                "support"
            };
            let dist = if current_price > 0.0 {
                (price - current_price) / current_price * 100.0
            } else {
                0.0
            };
            SrLevel {
                price: round4(price),
                touches,
                kind: kind.to_owned(),
                distance_pct: round2(dist),
            }
        })
        .collect();

    levels.sort_by(|a, b| {
        b.touches
            .cmp(&a.touches)
            .then_with(|| a.distance_pct.abs().total_cmp(&b.distance_pct.abs()))
    });
    levels.truncate(8);
    levels
}

/// BB band-position rating (-3..+3), preserving `|rating| == 3` as BUY/SELL (never NEUTRAL).
pub fn compute_bb_rating_signal(
    close: Option<f64>,
    bb_upper: Option<f64>,
    bb_lower: Option<f64>,
    sma20: Option<f64>,
) -> (Option<i32>, &'static str) {
    let (Some(c), Some(u), Some(l), Some(m)) = (close, bb_upper, bb_lower, sma20) else {
        return (None, "NEUTRAL");
    };
    let half_up = (u - m).max(1e-9);
    let half_dn = (m - l).max(1e-9);
    let rating = if c > u {
        3
    } else if c > m + 0.5 * half_up {
        2
    } else if c > m {
        1
    } else if c < l {
        -3
    } else if c < m - 0.5 * half_dn {
        -2
    } else if c < m {
        -1
    } else {
        0
    };
    let signal = match rating {
        3 => "STRONG_BUY",
        2 | 1 => "BUY",
        -3 => "STRONG_SELL",
        -2 | -1 => "SELL",
        _ => "NEUTRAL",
    };
    (Some(rating), signal)
}

fn recommend_label(score: f64) -> &'static str {
    if score >= 0.5 {
        "STRONG_BUY"
    } else if score >= 0.1 {
        "BUY"
    } else if score <= -0.5 {
        "STRONG_SELL"
    } else if score <= -0.1 {
        "SELL"
    } else {
        "NEUTRAL"
    }
}

/// Anchors SL, TP1, TP2 and R:R to each scenario's OWN entry so `stop < entry < target_1` always holds.
fn compute_trade_setup(
    close: Option<f64>,
    atr: Option<f64>,
    bb_lower: Option<f64>,
    bb_upper: Option<f64>,
    piv_s1: Option<f64>,
    piv_r1: Option<f64>,
    rec_all: Option<f64>,
) -> Value {
    let Some(c) = close else {
        return Value::Null;
    };
    let risk_unit = atr.filter(|&a| a > 0.0).unwrap_or(c * 0.02);
    let bullish = rec_all.unwrap_or(0.0) >= 0.0;

    let mk_long = |entry: f64| {
        let stop = (entry - 1.5 * risk_unit).max(0.0001);
        let risk = (entry - stop).max(1e-9);
        let tp1 = entry + 2.0 * risk;
        let tp2 = entry + 3.5 * risk;
        json!({
            "direction": "LONG",
            "entry": round4(entry),
            "stop_loss": round4(stop),
            "target_1": round4(tp1),
            "target_2": round4(tp2),
            "rr_tp1": round2((tp1 - entry) / risk),
            "rr_tp2": round2((tp2 - entry) / risk),
        })
    };

    let mk_short = |entry: f64| {
        let stop = entry + 1.5 * risk_unit;
        let risk = (stop - entry).max(1e-9);
        let tp1 = (entry - 2.0 * risk).max(0.0001);
        let tp2 = (entry - 3.5 * risk).max(0.0001);
        json!({
            "direction": "SHORT",
            "entry": round4(entry),
            "stop_loss": round4(stop),
            "target_1": round4(tp1),
            "target_2": round4(tp2),
            "rr_tp1": round2((entry - tp1) / risk),
            "rr_tp2": round2((entry - tp2) / risk),
        })
    };

    let pullback_entry = if bullish {
        piv_s1
            .or(bb_lower)
            .filter(|&p| p < c && p > c - 3.0 * risk_unit)
            .unwrap_or(c - 0.75 * risk_unit)
    } else {
        piv_r1
            .or(bb_upper)
            .filter(|&p| p > c && p < c + 3.0 * risk_unit)
            .unwrap_or(c + 0.75 * risk_unit)
    };

    let breakout_entry = if bullish {
        piv_r1
            .or(bb_upper)
            .filter(|&p| p > c)
            .unwrap_or(c + 0.75 * risk_unit)
    } else {
        piv_s1
            .or(bb_lower)
            .filter(|&p| p < c)
            .unwrap_or(c - 0.75 * risk_unit)
    };

    if bullish {
        json!({
            "bias": "BULLISH",
            "atr_risk_unit": round4(risk_unit),
            "market_entry": mk_long(c),
            "pullback_entry": mk_long(pullback_entry),
            "breakout_entry": mk_long(breakout_entry),
        })
    } else {
        json!({
            "bias": "BEARISH",
            "atr_risk_unit": round4(risk_unit),
            "market_entry": mk_short(c),
            "pullback_entry": mk_short(pullback_entry),
            "breakout_entry": mk_short(breakout_entry),
        })
    }
}

#[allow(clippy::too_many_arguments)]
fn compute_stock_score(
    close: Option<f64>,
    ema20: Option<f64>,
    ema50: Option<f64>,
    ema200: Option<f64>,
    rsi: Option<f64>,
    macd: Option<f64>,
    macd_sig: Option<f64>,
    adx: Option<f64>,
    rel_vol: Option<f64>,
    rec_all: Option<f64>,
) -> Value {
    let mut score = 50.0;
    if let (Some(c), Some(e20)) = (close, ema20) {
        score += if c > e20 { 8.0 } else { -8.0 };
    }
    if let (Some(c), Some(e50)) = (close, ema50) {
        score += if c > e50 { 10.0 } else { -10.0 };
    }
    if let (Some(c), Some(e200)) = (close, ema200) {
        score += if c > e200 { 12.0 } else { -12.0 };
    }
    if let Some(r) = rsi {
        if (50.0..=70.0).contains(&r) {
            score += 8.0;
        } else if r > 75.0 || r < 30.0 {
            score -= 5.0;
        }
    }
    if let (Some(m), Some(s)) = (macd, macd_sig) {
        score += if m > s { 6.0 } else { -6.0 };
    }
    if let Some(a) = adx
        && a > 25.0
    {
        score += 4.0;
    }
    if let Some(rv) = rel_vol
        && rv > 1.3
    {
        score += 4.0;
    }
    if let Some(rec) = rec_all {
        score += rec * 10.0;
    }
    let clamped = score.clamp(0.0, 100.0);
    let grade = if clamped >= 80.0 {
        "A"
    } else if clamped >= 65.0 {
        "B"
    } else if clamped >= 50.0 {
        "C"
    } else if clamped >= 35.0 {
        "D"
    } else {
        "F"
    };
    json!({ "score": round1(clamped), "grade": grade })
}

// ── Pure-Rust Mathematical Indicator Primitives ─────────────────────────────

pub fn sma(data: &[f64], period: usize) -> Vec<f64> {
    let n = data.len();
    let mut out = vec![f64::NAN; n];
    if period == 0 || n < period {
        return out;
    }
    let mut sum: f64 = data[..period].iter().sum();
    out[period - 1] = sum / period as f64;
    for i in period..n {
        sum += data[i] - data[i - period];
        out[i] = sum / period as f64;
    }
    out
}

pub fn ema(data: &[f64], period: usize) -> Vec<f64> {
    let n = data.len();
    let mut out = vec![f64::NAN; n];
    if period == 0 || n == 0 {
        return out;
    }
    let k = 2.0 / (period as f64 + 1.0);
    let seed_len = period.min(n);
    let mut prev: f64 = data[..seed_len].iter().sum::<f64>() / seed_len as f64;
    out[..seed_len].fill(prev);
    for i in seed_len..n {
        prev = data[i] * k + prev * (1.0 - k);
        out[i] = prev;
    }
    out
}

pub fn rsi(closes: &[f64], period: usize) -> Vec<f64> {
    let n = closes.len();
    let mut out = vec![50.0; n];
    if n <= period || period == 0 {
        return out;
    }
    let mut avg_gain = 0.0;
    let mut avg_loss = 0.0;
    for i in 1..=period {
        let diff = closes[i] - closes[i - 1];
        if diff > 0.0 {
            avg_gain += diff;
        } else {
            avg_loss += -diff;
        }
    }
    avg_gain /= period as f64;
    avg_loss /= period as f64;
    out[period] = if avg_loss == 0.0 {
        100.0
    } else {
        100.0 - 100.0 / (1.0 + avg_gain / avg_loss)
    };
    for i in (period + 1)..n {
        let diff = closes[i] - closes[i - 1];
        let g = diff.max(0.0);
        let l = (-diff).max(0.0);
        avg_gain = (avg_gain * (period as f64 - 1.0) + g) / period as f64;
        avg_loss = (avg_loss * (period as f64 - 1.0) + l) / period as f64;
        out[i] = if avg_loss == 0.0 {
            100.0
        } else {
            100.0 - 100.0 / (1.0 + avg_gain / avg_loss)
        };
    }
    out
}

pub fn macd(
    closes: &[f64],
    fast: usize,
    slow: usize,
    signal: usize,
) -> (Vec<f64>, Vec<f64>, Vec<f64>) {
    let ef = ema(closes, fast);
    let es = ema(closes, slow);
    let line: Vec<f64> = ef.iter().zip(es.iter()).map(|(a, b)| a - b).collect();
    let sig = ema(&line, signal);
    let hist: Vec<f64> = line.iter().zip(sig.iter()).map(|(a, b)| a - b).collect();
    (line, sig, hist)
}

pub fn bollinger(closes: &[f64], period: usize, mult: f64) -> (Vec<f64>, Vec<f64>, Vec<f64>) {
    let n = closes.len();
    let mid = sma(closes, period);
    let mut upper = vec![f64::NAN; n];
    let mut lower = vec![f64::NAN; n];
    for i in (period.saturating_sub(1))..n {
        let m = mid[i];
        if !m.is_finite() {
            continue;
        }
        let start = i + 1 - period;
        let var: f64 = closes[start..=i]
            .iter()
            .map(|&x| (x - m).powi(2))
            .sum::<f64>()
            / period as f64;
        let sd = var.sqrt();
        upper[i] = m + mult * sd;
        lower[i] = m - mult * sd;
    }
    (upper, mid, lower)
}

pub fn atr(highs: &[f64], lows: &[f64], closes: &[f64], period: usize) -> Vec<f64> {
    let n = closes.len();
    let mut tr = vec![0.0; n];
    if n == 0 {
        return tr;
    }
    tr[0] = highs[0] - lows[0];
    for i in 1..n {
        let hl = highs[i] - lows[i];
        let hc = (highs[i] - closes[i - 1]).abs();
        let lc = (lows[i] - closes[i - 1]).abs();
        tr[i] = hl.max(hc).max(lc);
    }
    ema(&tr, period)
}

pub fn adx_dmi(
    highs: &[f64],
    lows: &[f64],
    closes: &[f64],
    period: usize,
) -> (Vec<f64>, Vec<f64>, Vec<f64>) {
    let n = closes.len();
    let mut dm_p = vec![0.0; n];
    let mut dm_m = vec![0.0; n];
    let mut tr = vec![0.0; n];
    for i in 1..n {
        let up = highs[i] - highs[i - 1];
        let dn = lows[i - 1] - lows[i];
        dm_p[i] = if up > dn && up > 0.0 { up } else { 0.0 };
        dm_m[i] = if dn > up && dn > 0.0 { dn } else { 0.0 };
        tr[i] = (highs[i] - lows[i])
            .max((highs[i] - closes[i - 1]).abs())
            .max((lows[i] - closes[i - 1]).abs());
    }
    let atr_s = ema(&tr, period);
    let dp_s = ema(&dm_p, period);
    let dm_s = ema(&dm_m, period);
    let mut di_p = vec![0.0; n];
    let mut di_m = vec![0.0; n];
    let mut dx = vec![0.0; n];
    for i in 0..n {
        if atr_s[i] > 1e-12 {
            di_p[i] = 100.0 * dp_s[i] / atr_s[i];
            di_m[i] = 100.0 * dm_s[i] / atr_s[i];
            let denom = di_p[i] + di_m[i];
            if denom > 1e-12 {
                dx[i] = 100.0 * (di_p[i] - di_m[i]).abs() / denom;
            }
        }
    }
    let adx = ema(&dx, period);
    (adx, di_p, di_m)
}

pub fn stoch_k_series(
    highs: &[f64],
    lows: &[f64],
    closes: &[f64],
    k_period: usize,
    smooth: usize,
) -> Vec<f64> {
    let n = closes.len();
    let mut raw = vec![50.0; n];
    for i in (k_period.saturating_sub(1))..n {
        let start = i + 1 - k_period;
        let hi = highs[start..=i]
            .iter()
            .copied()
            .fold(f64::NEG_INFINITY, f64::max);
        let lo = lows[start..=i]
            .iter()
            .copied()
            .fold(f64::INFINITY, f64::min);
        raw[i] = if hi > lo {
            (closes[i] - lo) / (hi - lo) * 100.0
        } else {
            50.0
        };
    }
    let smoothed = sma(&raw, smooth);
    smoothed
        .into_iter()
        .enumerate()
        .map(|(i, v)| if v.is_finite() { v } else { raw[i] })
        .collect()
}

fn chaikin_money_flow(candles: &[Candle], period: usize) -> f64 {
    let n = candles.len();
    let start = n.saturating_sub(period);
    let mut mfv_sum = 0.0;
    let mut vol_sum = 0.0;
    for c in &candles[start..] {
        let range = c.high - c.low;
        if range > 1e-12 {
            let mfm = ((c.close - c.low) - (c.high - c.close)) / range;
            mfv_sum += mfm * c.volume;
        }
        vol_sum += c.volume;
    }
    if vol_sum > 0.0 {
        mfv_sum / vol_sum
    } else {
        0.0
    }
}

fn money_flow_index(
    highs: &[f64],
    lows: &[f64],
    closes: &[f64],
    vols: &[f64],
    period: usize,
) -> f64 {
    let n = closes.len();
    if n <= period {
        return 50.0;
    }
    let mut pos = 0.0;
    let mut neg = 0.0;
    for i in (n - period)..n {
        let tp = (highs[i] + lows[i] + closes[i]) / 3.0;
        let tp_prev = (highs[i - 1] + lows[i - 1] + closes[i - 1]) / 3.0;
        let mf = tp * vols[i];
        if tp > tp_prev {
            pos += mf;
        } else if tp < tp_prev {
            neg += mf;
        }
    }
    if neg <= 1e-12 {
        100.0
    } else {
        100.0 - 100.0 / (1.0 + pos / neg)
    }
}

fn ols_regression(y: &[f64]) -> (f64, f64) {
    let n = y.len() as f64;
    if n < 2.0 {
        return (0.0, 0.0);
    }
    let x_mean = (n - 1.0) / 2.0;
    let y_mean = y.iter().sum::<f64>() / n;
    let mut num = 0.0;
    let mut den_x = 0.0;
    let mut den_y = 0.0;
    for (i, &yi) in y.iter().enumerate() {
        let dx = i as f64 - x_mean;
        let dy = yi - y_mean;
        num += dx * dy;
        den_x += dx * dx;
        den_y += dy * dy;
    }
    let slope = if den_x > 1e-12 { num / den_x } else { 0.0 };
    let r2 = if den_x > 1e-12 && den_y > 1e-12 {
        (num * num) / (den_x * den_y)
    } else {
        0.0
    };
    (slope, r2.clamp(0.0, 1.0))
}

pub fn round1(v: f64) -> f64 {
    (v * 10.0).round() / 10.0
}
pub fn round2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}
pub fn round3(v: f64) -> f64 {
    (v * 1000.0).round() / 1000.0
}
pub fn round4(v: f64) -> f64 {
    (v * 10000.0).round() / 10000.0
}

pub fn map_scan_row_fields(row: &ScanRow, columns: &[String]) -> serde_json::Map<String, Value> {
    let mut map = serde_json::Map::new();
    map.insert("symbol".to_owned(), json!(row.s));
    for (col, val) in columns.iter().zip(row.d.iter()) {
        map.insert(col.clone(), val.clone());
    }
    map
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bb_rating_extremes_stay_directional() {
        let (r_up, s_up) =
            compute_bb_rating_signal(Some(115.0), Some(110.0), Some(90.0), Some(100.0));
        assert_eq!(r_up, Some(3));
        assert_eq!(s_up, "STRONG_BUY");

        let (r_dn, s_dn) =
            compute_bb_rating_signal(Some(85.0), Some(110.0), Some(90.0), Some(100.0));
        assert_eq!(r_dn, Some(-3));
        assert_eq!(s_dn, "STRONG_SELL");
    }

    #[test]
    fn sr_clustering_scales_with_atr() {
        let highs = vec![
            SwingPoint {
                index: 1,
                time: 1,
                price: 150.1,
            },
            SwingPoint {
                index: 5,
                time: 5,
                price: 150.4,
            },
            SwingPoint {
                index: 9,
                time: 9,
                price: 162.0,
            },
        ];
        let lows = vec![
            SwingPoint {
                index: 2,
                time: 2,
                price: 140.0,
            },
            SwingPoint {
                index: 6,
                time: 6,
                price: 140.2,
            },
        ];
        let lvls = cluster_sr_levels(&highs, &lows, 145.0, 1.0);
        assert_eq!(lvls.len(), 2);
        assert!(
            lvls.iter()
                .any(|l| l.kind == "resistance" && (l.price - 150.25).abs() < 0.1)
        );
        assert!(
            lvls.iter()
                .any(|l| l.kind == "support" && (l.price - 140.1).abs() < 0.1)
        );
    }
}
