use serde::Serialize;
use serde_json::{Value, json};

use crate::error::{ErrorCode, TvError, TvResult};
use crate::ta::{atr, bollinger, ema, macd, round2, round3, rsi, sma};
use crate::websocket::Candle;

pub const ALL_STRATEGIES: &[&str] = &[
    "rsi",
    "bollinger",
    "macd",
    "ema_cross",
    "supertrend",
    "donchian",
    "rsi_pullback",
    "keltner_breakout",
    "triple_ema",
];

#[derive(Debug, Clone, Copy)]
pub struct BacktestConfig {
    pub initial_capital: f64,
    pub commission_pct: f64,
    pub slippage_pct: f64,
    pub bars_per_year: f64,
}

impl BacktestConfig {
    pub fn validate(&self) -> TvResult<()> {
        if !self.initial_capital.is_finite() || self.initial_capital <= 0.0 {
            return Err(TvError::invalid_param("initial_capital must be > 0"));
        }
        if !self.commission_pct.is_finite()
            || self.commission_pct < 0.0
            || self.commission_pct > 10.0
        {
            return Err(TvError::invalid_param(
                "commission_pct must be between 0 and 10",
            ));
        }
        if !self.slippage_pct.is_finite() || self.slippage_pct < 0.0 || self.slippage_pct > 10.0 {
            return Err(TvError::invalid_param(
                "slippage_pct must be between 0 and 10",
            ));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct TradeRecord {
    pub entry_time: i64,
    pub exit_time: i64,
    pub entry_price: f64,
    pub exit_price: f64,
    pub pnl: f64,
    pub pnl_pct: f64,
    pub forced_exit: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct BacktestSummary {
    pub strategy: String,
    pub bars: usize,
    pub initial_capital: f64,
    pub final_equity: f64,
    pub total_return_pct: f64,
    pub buy_and_hold_return_pct: f64,
    pub vs_buy_and_hold_pct: f64,
    pub total_trades: usize,
    pub win_rate_pct: f64,
    pub profit_factor: f64,
    pub expectancy_pct: f64,
    pub max_drawdown_pct: f64,
    pub sharpe_ratio: f64,
    pub calmar_ratio: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub trade_log: Option<Vec<TradeRecord>>,
}

pub fn bars_per_year_for_tf(tf_canonical: &str) -> f64 {
    match tf_canonical {
        "1m" => 252.0 * 390.0,
        "5m" => 252.0 * 78.0,
        "15m" => 252.0 * 26.0,
        "30m" => 252.0 * 13.0,
        "1h" => 252.0 * 6.5,
        "2h" => 252.0 * 3.25,
        "4h" => 365.0 * 6.0,
        "1D" => 252.0,
        "1W" => 52.0,
        "1M" => 12.0,
        _ => 252.0,
    }
}

pub fn run_backtest(
    candles: &[Candle],
    strategy: &str,
    cfg: BacktestConfig,
    include_trade_log: bool,
) -> TvResult<BacktestSummary> {
    let strat = strategy.trim().to_ascii_lowercase();
    let warmup = strategy_warmup(&strat);
    run_backtest_from(candles, warmup, strategy, cfg, include_trade_log)
}

/// Run a backtest where indicators warm up on `candles[..eval_start]` (strictly historical,
/// zero lookahead) and trading, Buy-and-Hold, Sharpe, drawdown, and metrics are evaluated
/// exclusively on `candles[eval_start..]`.
fn run_backtest_from(
    candles: &[Candle],
    eval_start: usize,
    strategy: &str,
    cfg: BacktestConfig,
    include_trade_log: bool,
) -> TvResult<BacktestSummary> {
    cfg.validate()?;
    let strat = strategy.trim().to_ascii_lowercase();
    if !ALL_STRATEGIES.contains(&strat.as_str()) {
        return Err(TvError::invalid_param(format!(
            "Unknown strategy '{strategy}'. Valid: {}",
            ALL_STRATEGIES.join(", ")
        )));
    }
    let warmup = strategy_warmup(&strat);
    let start_idx = eval_start.max(warmup);
    if candles.len() < start_idx + 10 {
        return Err(TvError::new(
            ErrorCode::NoData,
            format!(
                "Strategy '{strat}' needs at least {} candles (warmup {warmup}), got {}",
                start_idx + 10,
                candles.len()
            ),
        ));
    }

    let signals = generate_signals(candles, &strat);
    let cost_rate = (cfg.commission_pct + cfg.slippage_pct) / 100.0;

    let mut cash = cfg.initial_capital;
    let mut shares = 0.0;
    let mut entry_price = 0.0;
    let mut entry_time = 0i64;
    let mut trades: Vec<TradeRecord> = Vec::new();
    let mut equity_curve: Vec<f64> = Vec::with_capacity(candles.len());

    for (i, c) in candles.iter().enumerate() {
        let sig = if i >= start_idx { signals[i] } else { 0 };
        if sig == 1 && shares == 0.0 {
            let fill = c.close * (1.0 + cost_rate);
            if fill > 0.0 {
                shares = cash / fill;
                cash = 0.0;
                entry_price = fill;
                entry_time = c.time;
            }
        } else if sig == -1 && shares > 0.0 {
            let fill = c.close * (1.0 - cost_rate);
            let proceeds = shares * fill;
            let cost_basis = shares * entry_price;
            let pnl = proceeds - cost_basis;
            let pnl_pct = if cost_basis > 0.0 {
                pnl / cost_basis * 100.0
            } else {
                0.0
            };
            trades.push(TradeRecord {
                entry_time,
                exit_time: c.time,
                entry_price: round3(entry_price),
                exit_price: round3(fill),
                pnl: round2(pnl),
                pnl_pct: round2(pnl_pct),
                forced_exit: false,
            });
            cash = proceeds;
            shares = 0.0;
        }

        // Per-bar mark-to-market equity (intra-trade drawdowns counted!)
        let eq = if shares > 0.0 {
            shares * c.close * (1.0 - cost_rate)
        } else {
            cash
        };
        equity_curve.push(eq);
    }

    // Force-close open position at final bar
    if shares > 0.0
        && let Some(last) = candles.last()
    {
        let fill = last.close * (1.0 - cost_rate);
        let proceeds = shares * fill;
        let cost_basis = shares * entry_price;
        let pnl = proceeds - cost_basis;
        let pnl_pct = if cost_basis > 0.0 {
            pnl / cost_basis * 100.0
        } else {
            0.0
        };
        trades.push(TradeRecord {
            entry_time,
            exit_time: last.time,
            entry_price: round3(entry_price),
            exit_price: round3(fill),
            pnl: round2(pnl),
            pnl_pct: round2(pnl_pct),
            forced_exit: true,
        });
        cash = proceeds;
        if let Some(last_eq) = equity_curve.last_mut() {
            *last_eq = cash;
        }
    }

    let final_equity = cash;
    let total_return_pct = (final_equity - cfg.initial_capital) / cfg.initial_capital * 100.0;

    // Buy-and-hold with same round-trip commission + slippage over the active window
    let bh_entry = candles[start_idx].close * (1.0 + cost_rate);
    let bh_exit = candles[candles.len() - 1].close * (1.0 - cost_rate);
    let bh_return_pct = if bh_entry > 0.0 {
        (bh_exit - bh_entry) / bh_entry * 100.0
    } else {
        0.0
    };

    // Max drawdown from per-bar MTM equity over the active window
    let mut peak = cfg.initial_capital;
    let mut max_dd = 0.0f64;
    for &eq in &equity_curve[start_idx..] {
        if eq > peak {
            peak = eq;
        }
        if peak > 0.0 {
            let dd = (peak - eq) / peak * 100.0;
            if dd > max_dd {
                max_dd = dd;
            }
        }
    }

    // Per-bar returns for annualized Sharpe & Calmar
    let active_eq = &equity_curve[start_idx..];
    let mut bar_rets = Vec::with_capacity(active_eq.len().saturating_sub(1));
    for w in active_eq.windows(2) {
        if w[0] > 0.0 {
            bar_rets.push((w[1] - w[0]) / w[0]);
        }
    }
    let sharpe = if bar_rets.len() >= 2 {
        let mean = bar_rets.iter().sum::<f64>() / bar_rets.len() as f64;
        let var =
            bar_rets.iter().map(|r| (r - mean).powi(2)).sum::<f64>() / (bar_rets.len() - 1) as f64;
        let sd = var.sqrt();
        if sd > 1e-12 {
            (mean / sd) * cfg.bars_per_year.sqrt()
        } else {
            0.0
        }
    } else {
        0.0
    };

    let years = (active_eq.len() as f64 / cfg.bars_per_year).max(1.0 / 252.0);
    let cagr_pct = if final_equity > 0.0 {
        ((final_equity / cfg.initial_capital).powf(1.0 / years) - 1.0) * 100.0
    } else {
        -100.0
    };
    let calmar = if max_dd > 1e-6 {
        cagr_pct / max_dd
    } else {
        0.0
    };

    let total_trades = trades.len();
    let wins: Vec<&TradeRecord> = trades.iter().filter(|t| t.pnl > 0.0).collect();
    let losses: Vec<&TradeRecord> = trades.iter().filter(|t| t.pnl <= 0.0).collect();
    let win_rate_pct = if total_trades > 0 {
        wins.len() as f64 / total_trades as f64 * 100.0
    } else {
        0.0
    };
    let gross_profit: f64 = wins.iter().map(|t| t.pnl).sum();
    let gross_loss: f64 = losses.iter().map(|t| -t.pnl).sum();
    let profit_factor = if gross_loss > 1e-9 {
        gross_profit / gross_loss
    } else if gross_profit > 0.0 {
        99.99
    } else {
        0.0
    };
    let expectancy_pct = if total_trades > 0 {
        trades.iter().map(|t| t.pnl_pct).sum::<f64>() / total_trades as f64
    } else {
        0.0
    };

    let evaluated_bars = if eval_start == warmup {
        candles.len()
    } else {
        candles.len().saturating_sub(start_idx)
    };
    Ok(BacktestSummary {
        strategy: strat,
        bars: evaluated_bars,
        initial_capital: round2(cfg.initial_capital),
        final_equity: round2(final_equity),
        total_return_pct: round2(total_return_pct),
        buy_and_hold_return_pct: round2(bh_return_pct),
        vs_buy_and_hold_pct: round2(total_return_pct - bh_return_pct),
        total_trades,
        win_rate_pct: round2(win_rate_pct),
        profit_factor: round2(profit_factor),
        expectancy_pct: round2(expectancy_pct),
        max_drawdown_pct: round2(max_dd),
        sharpe_ratio: round2(sharpe),
        calmar_ratio: round2(calmar),
        trade_log: if include_trade_log {
            Some(trades)
        } else {
            None
        },
    })
}

pub fn compare_all_strategies(
    symbol: &str,
    timeframe: &str,
    candles: &[Candle],
    cfg: BacktestConfig,
) -> TvResult<Value> {
    cfg.validate()?;
    let mut results = Vec::new();
    for &s in ALL_STRATEGIES {
        if let Ok(res) = run_backtest(candles, s, cfg, false) {
            results.push(res);
        }
    }
    if results.is_empty() {
        return Err(TvError::new(
            ErrorCode::NoData,
            "Insufficient bars to evaluate any strategy",
        ));
    }
    results.sort_by(|a, b| {
        b.sharpe_ratio
            .total_cmp(&a.sharpe_ratio)
            .then_with(|| b.total_return_pct.total_cmp(&a.total_return_pct))
    });
    let best = results[0].strategy.clone();
    let bh = results[0].buy_and_hold_return_pct;
    Ok(json!({
        "symbol": symbol,
        "timeframe": timeframe,
        "bars": candles.len(),
        "buy_and_hold_return_pct": bh,
        "best_strategy": best,
        "leaderboard": results,
    }))
}

pub fn run_walk_forward(
    symbol: &str,
    timeframe: &str,
    candles: &[Candle],
    strategy: &str,
    cfg: BacktestConfig,
    n_splits: usize,
    train_ratio: f64,
) -> TvResult<Value> {
    cfg.validate()?;
    let strat = strategy.trim().to_ascii_lowercase();
    if !ALL_STRATEGIES.contains(&strat.as_str()) {
        return Err(TvError::invalid_param(format!(
            "Unknown strategy '{strategy}'"
        )));
    }
    let splits = n_splits.clamp(2, 6);
    let ratio = train_ratio.clamp(0.5, 0.85);
    let warmup = strategy_warmup(&strat);
    let window_size = candles.len() / splits;
    // Train slice needs `warmup + 10` bars; test slice warms up indicators from the preceding
    // `warmup` bars of its own train slice (strictly historical, zero lookahead) and therefore
    // only needs `>= 10` pure out-of-sample test bars.
    let min_train = warmup + 10;
    let min_test = 10usize;
    let fold_ok = |w: usize| {
        let train = ((w as f64) * ratio).round() as usize;
        train >= min_train && w.saturating_sub(train) >= min_test
    };
    if !fold_ok(window_size) {
        let mut min_window = min_train + min_test;
        while !fold_ok(min_window) {
            min_window += 1;
        }
        let min_bars = min_window * splits;
        let max_splits = (2..=6).rev().find(|&s| fold_ok(candles.len() / s));
        let hint = match max_splits {
            Some(s) => format!(" or lower n_splits to {s}"),
            None => String::new(),
        };
        return Err(TvError::new(
            ErrorCode::NoData,
            format!(
                "Not enough candles ({}) for {splits} walk-forward folds of '{strat}' \
                 (warmup {warmup}, train_ratio {ratio:.2}): each fold needs >= {min_train} train bars and >= {min_test} test bars. \
                 Request at least {min_bars} bars{hint}.",
                candles.len()
            ),
        ));
    }

    let mut folds = Vec::new();
    let mut robustness_scores = Vec::new();
    let mut oos_returns = Vec::new();

    for f in 0..splits {
        let start = f * window_size;
        let end = if f == splits - 1 {
            candles.len()
        } else {
            (f + 1) * window_size
        };
        let slice = &candles[start..end];
        let split_at = ((slice.len() as f64) * ratio).round() as usize;
        let train_slice = &slice[..split_at];
        let test_len = slice.len().saturating_sub(split_at);

        if test_len < min_test || train_slice.len() < min_train {
            folds.push(json!({
                "fold": f + 1,
                "insufficient_data": true,
                "train_bars": train_slice.len(),
                "test_bars": test_len,
            }));
            continue;
        }

        let train_res = run_backtest(train_slice, &strat, cfg, false)?;
        // Warm up OOS test indicators using the final `warmup` historical bars of the train slice
        // (no lookahead); trades & metrics start strictly on the first bar of the test slice.
        let test_window_start = start + split_at - warmup;
        let test_res = run_backtest_from(&candles[test_window_start..end], warmup, &strat, cfg, false)?;

        // Battle-tested robustness formula (when both negative, losing less OOS scores higher)
        let rob = if train_res.total_return_pct > 0.0 && test_res.total_return_pct > 0.0 {
            (test_res.total_return_pct / train_res.total_return_pct).clamp(0.0, 1.5)
        } else if train_res.total_return_pct < 0.0 && test_res.total_return_pct < 0.0 {
            (train_res.total_return_pct / test_res.total_return_pct).clamp(0.0, 1.5)
        } else if test_res.total_return_pct >= 0.0 {
            1.0
        } else {
            0.0
        };

        robustness_scores.push(rob);
        oos_returns.push(test_res.total_return_pct);

        folds.push(json!({
            "fold": f + 1,
            "insufficient_data": false,
            "train_bars": train_slice.len(),
            "test_bars": test_len,
            "train_return_pct": train_res.total_return_pct,
            "train_sharpe": train_res.sharpe_ratio,
            "test_return_pct": test_res.total_return_pct,
            "test_sharpe": test_res.sharpe_ratio,
            "test_max_dd_pct": test_res.max_drawdown_pct,
            "test_trades": test_res.total_trades,
            "robustness_score": round2(rob),
        }));
    }

    let avg_rob = if robustness_scores.is_empty() {
        0.0
    } else {
        robustness_scores.iter().sum::<f64>() / robustness_scores.len() as f64
    };
    let avg_oos = if oos_returns.is_empty() {
        0.0
    } else {
        oos_returns.iter().sum::<f64>() / oos_returns.len() as f64
    };

    let verdict = if robustness_scores.is_empty() {
        "INSUFFICIENT_DATA"
    } else if avg_rob >= 0.70 && avg_oos > 0.0 {
        "ROBUST"
    } else if avg_rob >= 0.45 {
        "MODERATE"
    } else {
        "OVERFIT_OR_UNSTABLE"
    };

    Ok(json!({
        "symbol": symbol,
        "timeframe": timeframe,
        "strategy": strat,
        "splits": splits,
        "train_ratio": ratio,
        "valid_folds": robustness_scores.len(),
        "avg_oos_return_pct": round2(avg_oos),
        "avg_robustness_score": round2(avg_rob),
        "verdict": verdict,
        "folds": folds,
    }))
}

fn strategy_warmup(strat: &str) -> usize {
    match strat {
        "triple_ema" | "ema_cross" => 55,
        "macd" => 35,
        "rsi_pullback" => 50,
        _ => 25,
    }
}

/// Generates +1 (enter long), -1 (exit long), or 0 (hold) signals per bar.
fn generate_signals(candles: &[Candle], strat: &str) -> Vec<i8> {
    let n = candles.len();
    let mut sig = vec![0i8; n];
    let closes: Vec<f64> = candles.iter().map(|c| c.close).collect();
    let highs: Vec<f64> = candles.iter().map(|c| c.high).collect();
    let lows: Vec<f64> = candles.iter().map(|c| c.low).collect();

    match strat {
        "rsi" => {
            let r = rsi(&closes, 14);
            for i in 1..n {
                if r[i] < 30.0 {
                    sig[i] = 1;
                } else if r[i] > 70.0 {
                    sig[i] = -1;
                }
            }
        }
        "bollinger" => {
            let (u, _, l) = bollinger(&closes, 20, 2.0);
            for i in 20..n {
                if closes[i] <= l[i] {
                    sig[i] = 1;
                } else if closes[i] >= u[i] {
                    sig[i] = -1;
                }
            }
        }
        "macd" => {
            let (line, signal, _) = macd(&closes, 12, 26, 9);
            for i in 1..n {
                if line[i - 1] <= signal[i - 1] && line[i] > signal[i] {
                    sig[i] = 1;
                } else if line[i - 1] >= signal[i - 1] && line[i] < signal[i] {
                    sig[i] = -1;
                }
            }
        }
        "ema_cross" => {
            let fast = ema(&closes, 20);
            let slow = ema(&closes, 50);
            for i in 1..n {
                if fast[i - 1] <= slow[i - 1] && fast[i] > slow[i] {
                    sig[i] = 1;
                } else if fast[i - 1] >= slow[i - 1] && fast[i] < slow[i] {
                    sig[i] = -1;
                }
            }
        }
        "supertrend" => {
            let atr10 = atr(&highs, &lows, &closes, 10);
            let mult = 3.0;
            let mut upper = vec![0.0; n];
            let mut lower = vec![0.0; n];
            let mut bull = vec![true; n];
            for i in 1..n {
                let hl2 = (highs[i] + lows[i]) / 2.0;
                let bu = hl2 + mult * atr10[i];
                let bl = hl2 - mult * atr10[i];
                upper[i] = if bu < upper[i - 1] || closes[i - 1] > upper[i - 1] {
                    bu
                } else {
                    upper[i - 1]
                };
                lower[i] = if bl > lower[i - 1] || closes[i - 1] < lower[i - 1] {
                    bl
                } else {
                    lower[i - 1]
                };
                bull[i] = if bull[i - 1] {
                    closes[i] >= lower[i]
                } else {
                    closes[i] > upper[i]
                };
                if bull[i] && !bull[i - 1] {
                    sig[i] = 1;
                } else if !bull[i] && bull[i - 1] {
                    sig[i] = -1;
                }
            }
        }
        "donchian" => {
            // Prior 20-bar window (excludes bar i — battle-tested fix!)
            for i in 20..n {
                let prev_hi = highs[i - 20..i]
                    .iter()
                    .copied()
                    .fold(f64::NEG_INFINITY, f64::max);
                let prev_lo = lows[i - 10..i]
                    .iter()
                    .copied()
                    .fold(f64::INFINITY, f64::min);
                if highs[i] > prev_hi {
                    sig[i] = 1;
                } else if lows[i] < prev_lo {
                    sig[i] = -1;
                }
            }
        }
        "rsi_pullback" => {
            let e50 = ema(&closes, 50);
            let r = rsi(&closes, 14);
            for i in 50..n {
                if closes[i] > e50[i] && r[i] < 40.0 {
                    sig[i] = 1;
                } else if r[i] > 70.0 || closes[i] < e50[i] * 0.97 {
                    sig[i] = -1;
                }
            }
        }
        "keltner_breakout" => {
            let mid = ema(&closes, 20);
            let atr20 = atr(&highs, &lows, &closes, 20);
            for i in 20..n {
                let upper = mid[i] + 2.0 * atr20[i];
                if closes[i] > upper {
                    sig[i] = 1;
                } else if closes[i] < mid[i] {
                    sig[i] = -1;
                }
            }
        }
        "triple_ema" => {
            let e9 = ema(&closes, 9);
            let e21 = ema(&closes, 21);
            let e55 = ema(&closes, 55);
            let _ = sma(&closes, 5);
            for i in 55..n {
                if e9[i] > e21[i] && e21[i] > e55[i] {
                    sig[i] = 1;
                } else if e9[i] < e21[i] {
                    sig[i] = -1;
                }
            }
        }
        _ => {}
    }

    sig
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backtest_runs_all_9_strategies_cleanly() {
        let candles: Vec<Candle> = (0..180)
            .map(|i| {
                let t = 1_700_000_000 + i * 86400;
                let base = 100.0 + (i as f64) * 0.25 + ((i as f64) * 0.3).sin() * 6.0;
                Candle {
                    time: t,
                    open: base - 0.5,
                    high: base + 1.5,
                    low: base - 1.5,
                    close: base,
                    volume: 1_000_000.0,
                }
            })
            .collect();
        let cfg = BacktestConfig {
            initial_capital: 10_000.0,
            commission_pct: 0.1,
            slippage_pct: 0.05,
            bars_per_year: 252.0,
        };
        for &s in ALL_STRATEGIES {
            let res = run_backtest(&candles, s, cfg, true).unwrap();
            assert!(res.final_equity > 0.0);
            assert!(res.max_drawdown_pct >= 0.0);
        }
    }

    fn synth(n: i64) -> Vec<Candle> {
        (0..n)
            .map(|i| {
                let base = 100.0 + (i as f64) * 0.1 + ((i as f64) * 0.2).sin() * 5.0;
                Candle {
                    time: 1_700_000_000 + i * 86400,
                    open: base - 0.5,
                    high: base + 1.5,
                    low: base - 1.5,
                    close: base,
                    volume: 1_000_000.0,
                }
            })
            .collect()
    }

    #[test]
    fn walk_forward_warms_test_slice_and_rejects_too_few_bars() {
        let cfg = BacktestConfig {
            initial_capital: 10_000.0,
            commission_pct: 0.1,
            slippage_pct: 0.05,
            bars_per_year: 252.0,
        };
        // 400 bars / 3 folds / 0.7 -> 93 train bars + 40 OOS test bars warmed from train history.
        let ok = run_walk_forward("X", "1D", &synth(400), "ema_cross", cfg, 3, 0.7).unwrap();
        assert_eq!(ok["valid_folds"], 3, "{ok}");
        assert_ne!(ok["verdict"], "INSUFFICIENT_DATA", "{ok}");
        for fold in ok["folds"].as_array().unwrap() {
            assert_eq!(fold["insufficient_data"], false, "{fold}");
            assert!(fold["test_bars"].as_u64().unwrap() >= 40, "{fold}");
        }
        // Too few bars (200 / 3 -> 46 train bars < 65 needed by ema_cross): must error cleanly.
        let err = run_walk_forward("X", "1D", &synth(200), "ema_cross", cfg, 3, 0.7)
            .unwrap_err()
            .to_string();
        assert!(err.contains("Request at least"), "{err}");
    }
}
