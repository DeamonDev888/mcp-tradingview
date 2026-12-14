use std::fs;
use std::path::{Path, PathBuf};

use chrono::{DateTime, Utc};

use crate::drawings::{DetectedGeometry, DrawingObject};
use crate::error::{ErrorCode, TvError, TvResult};
use crate::ta::{SrLevel, SwingPoint, atr, bollinger, ema, macd, rsi, sma};
use crate::websocket::Candle;

const WIDTH: u32 = 1920;
const HEIGHT: u32 = 1080;

// TradingView Dark Pro Palette (RGBA)
const BG: [u8; 4] = [19, 23, 34, 255]; // #131722
const PANEL_BG: [u8; 4] = [24, 28, 39, 255]; // #181C27
const GRID: [u8; 4] = [38, 43, 56, 255]; // #262B38
const SEP: [u8; 4] = [54, 60, 78, 255]; // #363C4E
const AXIS_TEXT: [u8; 4] = [178, 181, 190, 255]; // #B2B5BE
const WHITE: [u8; 4] = [235, 238, 245, 255];
const BULL: [u8; 4] = [38, 166, 154, 255]; // #26A69A
const BEAR: [u8; 4] = [239, 83, 80, 255]; // #EF5350
const BULL_VOL: [u8; 4] = [38, 166, 154, 115];
const BEAR_VOL: [u8; 4] = [239, 83, 80, 115];
const EMA9_COL: [u8; 4] = [41, 98, 255, 235]; // Blue
const EMA21_COL: [u8; 4] = [255, 152, 0, 235]; // Orange
const EMA50_COL: [u8; 4] = [171, 71, 188, 235]; // Purple
const EMA200_COL: [u8; 4] = [255, 82, 82, 235]; // Red
const BB_LINE: [u8; 4] = [0, 188, 212, 155];
const BB_FILL: [u8; 4] = [0, 188, 212, 20];
const SUP_LINE: [u8; 4] = [46, 204, 113, 225];
const SUP_ZONE: [u8; 4] = [46, 204, 113, 34];
const RES_LINE: [u8; 4] = [231, 76, 60, 225];
const RES_ZONE: [u8; 4] = [231, 76, 60, 34];
const TL_RES: [u8; 4] = [255, 107, 107, 235];
const TL_SUP: [u8; 4] = [78, 205, 196, 235];
const FIB_LINE: [u8; 4] = [255, 209, 102, 165];
const FIB_POCKET: [u8; 4] = [255, 209, 102, 22];
const CUSTOM_LINE: [u8; 4] = [255, 213, 79, 230];
const RSI_LINE: [u8; 4] = [186, 104, 200, 240];
const RSI_BAND: [u8; 4] = [126, 87, 194, 24];
const MACD_LINE_COL: [u8; 4] = [41, 98, 255, 235];
const MACD_SIG_COL: [u8; 4] = [255, 152, 0, 235];
const SETUP_PROFIT_BG: [u8; 4] = [38, 166, 154, 42];
const SETUP_RISK_BG: [u8; 4] = [239, 83, 80, 42];

#[derive(Debug, Clone)]
pub struct TradeSetupOverlay {
    pub direction: String, // "LONG" | "SHORT"
    pub entry: f64,
    pub stop_loss: f64,
    pub target_1: f64,
    pub target_2: Option<f64>,
}

#[derive(Debug, Clone)]
pub struct ChartRenderOptions {
    pub show_emas: bool,
    pub show_bb: bool,
    pub show_volume: bool,
    pub show_rsi: bool,
    pub show_macd: bool,
    pub show_sr_zones: bool,
    pub show_trendlines: bool,
    pub show_fibonacci: bool,
    pub show_swings: bool,
    pub sr_levels: Vec<SrLevel>,
    pub swing_highs: Vec<SwingPoint>,
    pub swing_lows: Vec<SwingPoint>,
    pub geometry: Option<DetectedGeometry>,
    pub trade_setup: Option<TradeSetupOverlay>,
    pub saved_drawings: Vec<DrawingObject>,
    pub custom_lines: Vec<f64>,
    pub header_badge: Option<String>,
    pub max_bars: usize,
}

impl Default for ChartRenderOptions {
    fn default() -> Self {
        Self {
            show_emas: true,
            show_bb: true,
            show_volume: true,
            show_rsi: true,
            show_macd: true,
            show_sr_zones: true,
            show_trendlines: true,
            show_fibonacci: false,
            show_swings: true,
            sr_levels: Vec::new(),
            swing_highs: Vec::new(),
            swing_lows: Vec::new(),
            geometry: None,
            trade_setup: None,
            saved_drawings: Vec::new(),
            custom_lines: Vec::new(),
            header_badge: None,
            max_bars: 140,
        }
    }
}

pub struct RenderedChart {
    pub png_bytes: Vec<u8>,
    pub saved_path: Option<PathBuf>,
    pub width: u32,
    pub height: u32,
    pub bars_rendered: usize,
}

pub fn render_candlestick_png(
    symbol: &str,
    timeframe: &str,
    all_candles: &[Candle],
    opts: &ChartRenderOptions,
    save_dir: Option<&Path>,
    filename_prefix: Option<&str>,
) -> TvResult<RenderedChart> {
    if all_candles.len() < 5 {
        return Err(TvError::new(
            ErrorCode::NoData,
            "Need at least 5 candles to render a chart",
        ));
    }

    // Compute indicators on full history so EMA200 / RSI / MACD / ATR are warmed up
    let closes: Vec<f64> = all_candles.iter().map(|c| c.close).collect();
    let highs: Vec<f64> = all_candles.iter().map(|c| c.high).collect();
    let lows: Vec<f64> = all_candles.iter().map(|c| c.low).collect();
    let vols: Vec<f64> = all_candles.iter().map(|c| c.volume).collect();

    let e9 = ema(&closes, 9);
    let e21 = ema(&closes, 21);
    let e50 = ema(&closes, 50);
    let e200 = ema(&closes, 200);
    let (bb_u, _, bb_l) = bollinger(&closes, 20, 2.0);
    let atr14 = atr(&highs, &lows, &closes, 14);
    let vol_sma20 = sma(&vols, 20);
    let rsi14 = rsi(&closes, 14);
    let (macd_l, macd_s, macd_h) = macd(&closes, 12, 26, 9);

    let visible_n = opts.max_bars.clamp(25, 260).min(all_candles.len());
    let offset = all_candles.len() - visible_n;
    let candles = &all_candles[offset..];
    let last_atr = atr14
        .last()
        .copied()
        .filter(|v| v.is_finite() && *v > 0.0)
        .unwrap_or(candles.last().unwrap().close * 0.015);

    let mut canvas = Canvas::new(WIDTH, HEIGHT, BG);

    // ── Multi-Pane Layout Geometry (1920 x 1080) ────────────────────────────
    let pad_left: i32 = 18;
    let pad_right: i32 = 116; // Wide crisp right price axis
    let pad_top: i32 = 58; // Rich header bar
    let pad_bottom: i32 = 34; // Time axis

    let plot_x0 = pad_left;
    let plot_x1 = WIDTH as i32 - pad_right;
    let plot_w = (plot_x1 - plot_x0).max(1);

    let usable_h = HEIGHT as i32 - pad_top - pad_bottom;
    let vol_h = if opts.show_volume { 110 } else { 0 };
    let rsi_h = if opts.show_rsi { 135 } else { 0 };
    let macd_h_px = if opts.show_macd { 135 } else { 0 };
    let gaps = (if opts.show_volume { 8 } else { 0 })
        + (if opts.show_rsi { 8 } else { 0 })
        + (if opts.show_macd { 8 } else { 0 });

    let price_y0 = pad_top;
    let price_h = (usable_h - vol_h - rsi_h - macd_h_px - gaps).max(260);
    let price_y1 = price_y0 + price_h;

    let mut cursor_y = price_y1;
    let vol_pane = if opts.show_volume {
        let y0 = cursor_y + 8;
        let y1 = y0 + vol_h;
        cursor_y = y1;
        Some((y0, y1))
    } else {
        None
    };
    let rsi_pane = if opts.show_rsi {
        let y0 = cursor_y + 8;
        let y1 = y0 + rsi_h;
        cursor_y = y1;
        Some((y0, y1))
    } else {
        None
    };
    let macd_pane = if opts.show_macd {
        let y0 = cursor_y + 8;
        let y1 = y0 + macd_h_px;
        Some((y0, y1))
    } else {
        None
    };

    // Header bar background
    canvas.fill_rect(0, 0, WIDTH as i32, pad_top - 4, PANEL_BG);
    canvas.draw_hline(0, WIDTH as i32 - 1, pad_top - 4, SEP);

    // ── Price Min/Max Calculation ───────────────────────────────────────────
    let mut p_min = f64::INFINITY;
    let mut p_max = f64::NEG_INFINITY;
    let mut v_max = 0.0f64;
    for (i, c) in candles.iter().enumerate() {
        if c.low < p_min {
            p_min = c.low;
        }
        if c.high > p_max {
            p_max = c.high;
        }
        if c.volume > v_max {
            v_max = c.volume;
        }
        if opts.show_bb {
            let idx = offset + i;
            if bb_u[idx].is_finite() && bb_u[idx] > p_max {
                p_max = bb_u[idx];
            }
            if bb_l[idx].is_finite() && bb_l[idx] < p_min {
                p_min = bb_l[idx];
            }
        }
    }
    if let Some(ref setup) = opts.trade_setup {
        let mut pts = vec![setup.entry, setup.stop_loss, setup.target_1];
        if let Some(tp2) = setup.target_2 {
            pts.push(tp2);
        }
        for p in pts {
            if p.is_finite() && (p - candles.last().unwrap().close).abs() < (p_max - p_min) * 1.5 {
                if p < p_min {
                    p_min = p;
                }
                if p > p_max {
                    p_max = p;
                }
            }
        }
    }
    if !p_min.is_finite() || !p_max.is_finite() || p_max <= p_min {
        p_min = candles[0].close * 0.98;
        p_max = candles[0].close * 1.02;
    }
    let margin = (p_max - p_min) * 0.07;
    p_min -= margin;
    p_max += margin;

    // Reserve ~6% empty right-side margin for forward trendlines & trade setup box
    let data_w = (plot_w as f64 * 0.93).max(1.0);
    let step_px = (data_w / visible_n as f64).max(1.0);

    let price_to_y = |price: f64| -> i32 {
        let ratio = ((p_max - price) / (p_max - p_min)).clamp(0.0, 1.0);
        price_y0 + (ratio * price_h as f64).round() as i32
    };
    let bar_x = |i: usize| -> i32 { plot_x0 + ((i as f64 + 0.5) * step_px).round() as i32 };
    let time_to_x = |t: i64| -> Option<i32> {
        // Find nearest candle index by timestamp
        let mut best_i = None;
        let mut best_diff = i64::MAX;
        for (i, c) in candles.iter().enumerate() {
            let d = (c.time - t).abs();
            if d < best_diff {
                best_diff = d;
                best_i = Some(i);
            }
        }
        best_i.map(bar_x)
    };

    // ── Grid Lines & Axes ───────────────────────────────────────────────────
    let grid_rows = 8;
    for g in 0..=grid_rows {
        let frac = g as f64 / grid_rows as f64;
        let y = price_y0 + (frac * price_h as f64).round() as i32;
        let p = p_max - frac * (p_max - p_min);
        canvas.draw_hline(plot_x0, plot_x1, y, GRID);
        canvas.draw_text(plot_x1 + 8, y - 4, &format_price(p), AXIS_TEXT, 1);
    }

    let grid_cols = 8;
    for g in 0..=grid_cols {
        let idx = ((g * (visible_n - 1)) / grid_cols).min(visible_n - 1);
        let x = bar_x(idx);
        canvas.draw_vline(x, price_y0, HEIGHT as i32 - pad_bottom, GRID);
        let label = format_ts(candles[idx].time, timeframe);
        let lx = (x - (label.len() as i32 * 3)).clamp(pad_left, plot_x1 - 70);
        canvas.draw_text(lx, HEIGHT as i32 - pad_bottom + 10, &label, AXIS_TEXT, 1);
    }
    canvas.draw_vline(plot_x1, price_y0, HEIGHT as i32 - pad_bottom, SEP);

    // ── Shaded Bollinger Bands ──────────────────────────────────────────────
    if opts.show_bb {
        for i in 0..visible_n {
            let u = bb_u[offset + i];
            let l = bb_l[offset + i];
            if u.is_finite() && l.is_finite() {
                let x = bar_x(i);
                let yu = price_to_y(u);
                let yl = price_to_y(l);
                let w = (step_px.ceil() as i32).max(1);
                canvas.fill_rect(x - w / 2, yu, w, (yl - yu).max(1), BB_FILL);
            }
        }
        draw_series(
            &mut canvas,
            &bb_u[offset..],
            &bar_x,
            &price_to_y,
            BB_LINE,
            1,
        );
        draw_series(
            &mut canvas,
            &bb_l[offset..],
            &bar_x,
            &price_to_y,
            BB_LINE,
            1,
        );
    }

    // ── Fibonacci Retracement & Golden Pocket Overlay ───────────────────────
    if opts.show_fibonacci
        && let Some(ref geo) = opts.geometry
        && geo.fib_high > geo.fib_low
    {
        draw_fibonacci_overlay(
            &mut canvas,
            geo.fib_high,
            geo.fib_low,
            p_min,
            p_max,
            plot_x0,
            plot_x1,
            pad_right,
            &price_to_y,
        );
    }

    // ── Auto S/R Zones & Dashed Levels (with right-axis pill de-confliction) ─
    let mut used_pill_ys: Vec<i32> = Vec::new();
    let mut draw_right_pill =
        |canvas: &mut Canvas, y_raw: i32, text: &str, bg_col: [u8; 4], txt_col: [u8; 4]| {
            let mut y = y_raw.clamp(price_y0 + 9, price_y1 - 9);
            for _ in 0..8 {
                if used_pill_ys.iter().all(|&uy| (uy - y).abs() >= 18) {
                    break;
                }
                y = (y + 18).min(price_y1 - 9);
            }
            if used_pill_ys.iter().all(|&uy| (uy - y).abs() >= 16) {
                used_pill_ys.push(y);
                canvas.fill_rect(plot_x1 + 2, y - 7, pad_right - 6, 15, bg_col);
                canvas.draw_text(plot_x1 + 6, y - 3, text, txt_col, 1);
            }
        };

    if opts.show_sr_zones {
        let half_band = last_atr * 0.32;
        for lvl in opts.sr_levels.iter().take(6) {
            if lvl.price < p_min || lvl.price > p_max {
                continue;
            }
            let is_sup = lvl.kind == "support";
            let (line_col, zone_col) = if is_sup {
                (SUP_LINE, SUP_ZONE)
            } else {
                (RES_LINE, RES_ZONE)
            };
            let y_top = price_to_y(lvl.price + half_band);
            let y_bot = price_to_y(lvl.price - half_band);
            let y_mid = price_to_y(lvl.price);
            canvas.fill_rect(
                plot_x0,
                y_top,
                plot_x1 - plot_x0,
                (y_bot - y_top).max(4),
                zone_col,
            );
            canvas.draw_dashed_hline(plot_x0, plot_x1, y_mid, line_col, 8, 5);

            // Tag inside left edge + de-conflicted right price pill
            let tag = format!("{} ({}x)", if is_sup { "SUP" } else { "RES" }, lvl.touches);
            canvas.draw_text(plot_x0 + 8, y_mid - 11, &tag, line_col, 1);
            draw_right_pill(&mut canvas, y_mid, &format_price(lvl.price), line_col, BG);
        }
    }

    // ── Persistent Saved Drawings (`drawings.json`) ─────────────────────────
    for d in &opts.saved_drawings {
        match d {
            DrawingObject::Horizontal {
                price, role, label, ..
            } => {
                if *price >= p_min && *price <= p_max {
                    let col = if role == "support" {
                        SUP_LINE
                    } else if role == "resistance" {
                        RES_LINE
                    } else {
                        CUSTOM_LINE
                    };
                    let y = price_to_y(*price);
                    canvas.draw_dashed_hline(plot_x0, plot_x1, y, col, 6, 4);
                    if let Some(lbl) = label {
                        canvas.draw_text(plot_x0 + 100, y - 11, lbl, col, 1);
                    }
                    canvas.fill_rect(plot_x1 + 2, y - 7, pad_right - 6, 15, col);
                    canvas.draw_text(plot_x1 + 6, y - 3, &format_price(*price), BG, 1);
                }
            }
            DrawingObject::Zone {
                low,
                high,
                role,
                label,
                ..
            } => {
                let (lo, hi) = if low <= high {
                    (*low, *high)
                } else {
                    (*high, *low)
                };
                if hi >= p_min && lo <= p_max {
                    let is_sup = matches!(role.as_str(), "support" | "demand");
                    let (lcol, zcol) = if is_sup {
                        (SUP_LINE, SUP_ZONE)
                    } else {
                        (RES_LINE, RES_ZONE)
                    };
                    let yt = price_to_y(hi);
                    let yb = price_to_y(lo);
                    canvas.fill_rect(plot_x0, yt, plot_x1 - plot_x0, (yb - yt).max(4), zcol);
                    canvas.draw_hline(plot_x0, plot_x1, yt, lcol);
                    canvas.draw_hline(plot_x0, plot_x1, yb, lcol);
                    if let Some(lbl) = label {
                        canvas.draw_text(plot_x0 + 10, yt + 4, lbl, lcol, 1);
                    }
                }
            }
            DrawingObject::Trendline {
                time1,
                price1,
                time2,
                price2,
                role,
                extend_right,
                ..
            } => {
                if let (Some(x1), Some(x2)) = (time_to_x(*time1), time_to_x(*time2))
                    && x2 > x1
                {
                    let col = if role == "support" { TL_SUP } else { TL_RES };
                    let y1 = price_to_y(*price1);
                    let y2 = price_to_y(*price2);
                    let (ex, ey) = if *extend_right {
                        let slope = (y2 - y1) as f64 / (x2 - x1) as f64;
                        let target_x = plot_x1 - 8;
                        let target_y = (y1 as f64 + slope * (target_x - x1) as f64).round() as i32;
                        (target_x, target_y.clamp(price_y0, price_y1))
                    } else {
                        (x2, y2)
                    };
                    canvas.draw_thick_line(x1, y1, ex, ey, col, 2);
                }
            }
            DrawingObject::FibRetracement { high, low, .. } => {
                if high > low {
                    draw_fibonacci_overlay(
                        &mut canvas,
                        *high,
                        *low,
                        p_min,
                        p_max,
                        plot_x0,
                        plot_x1,
                        pad_right,
                        &price_to_y,
                    );
                }
            }
            DrawingObject::Position {
                direction,
                entry,
                stop_loss,
                take_profit_1,
                take_profit_2,
                ..
            } => {
                draw_setup_box(
                    &mut canvas,
                    &TradeSetupOverlay {
                        direction: direction.clone(),
                        entry: *entry,
                        stop_loss: *stop_loss,
                        target_1: *take_profit_1,
                        target_2: *take_profit_2,
                    },
                    bar_x(visible_n.saturating_sub(14)),
                    plot_x1 - 6,
                    &price_to_y,
                );
            }
        }
    }

    // ── Custom Horizontal Lines ─────────────────────────────────────────────
    for &cp in &opts.custom_lines {
        if cp >= p_min && cp <= p_max {
            let y = price_to_y(cp);
            canvas.draw_dashed_hline(plot_x0, plot_x1, y, CUSTOM_LINE, 5, 3);
            canvas.fill_rect(plot_x1 + 2, y - 7, pad_right - 6, 15, CUSTOM_LINE);
            canvas.draw_text(plot_x1 + 6, y - 3, &format_price(cp), BG, 1);
        }
    }

    // ── Automatic Dominant Trendlines (Support & Resistance) ────────────────
    if opts.show_trendlines
        && let Some(ref geo) = opts.geometry
    {
        for (spec_opt, col) in [
            (&geo.resistance_trendline, TL_RES),
            (&geo.support_trendline, TL_SUP),
        ] {
            if let Some(tl) = spec_opt
                && let (Some(x1), Some(x2)) = (time_to_x(tl.time1), time_to_x(tl.time2))
                && x2 > x1
            {
                let y1 = price_to_y(tl.price1);
                let y2 = price_to_y(tl.price2);
                let slope = (y2 - y1) as f64 / (x2 - x1) as f64;
                let ex = (bar_x(visible_n - 1) + 40).min(plot_x1 - 4);
                let ey = (y1 as f64 + slope * (ex - x1) as f64).round() as i32;
                if ey >= price_y0 && ey <= price_y1 {
                    canvas.draw_thick_line(x1, y1, ex, ey, col, 2);
                } else {
                    canvas.draw_thick_line(x1, y1, x2, y2, col, 2);
                }
            }
        }
    }

    // ── Trade Setup Box (Long / Short Entry + SL + TP1/TP2) ─────────────────
    if let Some(ref setup) = opts.trade_setup {
        let box_x0 = bar_x(visible_n.saturating_sub(12));
        let box_x1 = plot_x1 - 6;
        draw_setup_box(&mut canvas, setup, box_x0, box_x1, &price_to_y);
    }

    // ── Candlesticks ────────────────────────────────────────────────────────
    let body_w = ((step_px * 0.68).floor() as i32).clamp(2, 16);
    for (i, c) in candles.iter().enumerate() {
        let x = bar_x(i);
        let y_high = price_to_y(c.high);
        let y_low = price_to_y(c.low);
        let y_open = price_to_y(c.open);
        let y_close = price_to_y(c.close);
        let col = if c.close >= c.open { BULL } else { BEAR };
        canvas.draw_vline(x, y_high, y_low, col);
        let top = y_open.min(y_close);
        let h = (y_open - y_close).abs().max(1);
        canvas.fill_rect(x - body_w / 2, top, body_w.max(1), h, col);
    }

    // ── Fractal Swing High / Low Markers ────────────────────────────────────
    if opts.show_swings {
        for sh in &opts.swing_highs {
            if sh.index >= offset {
                let x = bar_x(sh.index - offset);
                let y = price_to_y(sh.price) - 7;
                canvas.fill_rect(x - 2, y - 2, 5, 3, RES_LINE);
                canvas.blend_pixel(x, y + 1, RES_LINE);
            }
        }
        for sl in &opts.swing_lows {
            if sl.index >= offset {
                let x = bar_x(sl.index - offset);
                let y = price_to_y(sl.price) + 7;
                canvas.fill_rect(x - 2, y, 5, 3, SUP_LINE);
                canvas.blend_pixel(x, y - 1, SUP_LINE);
            }
        }
    }

    // ── EMAs (9, 21, 50, 200) ───────────────────────────────────────────────
    if opts.show_emas {
        draw_series(&mut canvas, &e9[offset..], &bar_x, &price_to_y, EMA9_COL, 1);
        draw_series(
            &mut canvas,
            &e21[offset..],
            &bar_x,
            &price_to_y,
            EMA21_COL,
            1,
        );
        draw_series(
            &mut canvas,
            &e50[offset..],
            &bar_x,
            &price_to_y,
            EMA50_COL,
            2,
        );
        draw_series(
            &mut canvas,
            &e200[offset..],
            &bar_x,
            &price_to_y,
            EMA200_COL,
            2,
        );
    }

    // ── Live Last Price Line & Tag ──────────────────────────────────────────
    let last = candles.last().unwrap();
    let prev_close = if candles.len() >= 2 {
        candles[candles.len() - 2].close
    } else {
        last.open
    };
    let chg_pct = if prev_close > 0.0 {
        (last.close - prev_close) / prev_close * 100.0
    } else {
        0.0
    };
    let last_col = if last.close >= last.open { BULL } else { BEAR };
    let ly = price_to_y(last.close);
    canvas.draw_dashed_hline(plot_x0, plot_x1, ly, last_col, 3, 3);
    canvas.fill_rect(plot_x1 + 2, ly - 8, pad_right - 4, 17, last_col);
    canvas.draw_text(plot_x1 + 6, ly - 4, &format_price(last.close), WHITE, 1);
    let _ = used_pill_ys;

    // ── Sub-Pane 2: Volume + SMA20 ──────────────────────────────────────────
    if let Some((vy0, vy1)) = vol_pane {
        canvas.draw_hline(plot_x0, WIDTH as i32 - 1, vy0 - 4, SEP);
        canvas.draw_text(plot_x0 + 8, vy0 + 4, "VOLUME + SMA(20)", AXIS_TEXT, 1);
        if v_max > 0.0 {
            let vh = (vy1 - vy0 - 14).max(1) as f64;
            for (i, c) in candles.iter().enumerate() {
                let h = ((c.volume / v_max) * vh).round() as i32;
                let x = bar_x(i);
                let col = if c.close >= c.open {
                    BULL_VOL
                } else {
                    BEAR_VOL
                };
                if h > 0 {
                    canvas.fill_rect(x - body_w / 2, vy1 - h, body_w.max(1), h, col);
                }
            }
            let vol_to_y =
                |v: f64| -> i32 { vy1 - ((v / v_max).clamp(0.0, 1.0) * vh).round() as i32 };
            draw_series(
                &mut canvas,
                &vol_sma20[offset..],
                &bar_x,
                &vol_to_y,
                EMA21_COL,
                1,
            );
        }
    }

    // ── Sub-Pane 3: RSI(14) ─────────────────────────────────────────────────
    if let Some((ry0, ry1)) = rsi_pane {
        canvas.draw_hline(plot_x0, WIDTH as i32 - 1, ry0 - 4, SEP);
        let rh = (ry1 - ry0 - 8).max(1) as f64;
        let rsi_to_y = |v: f64| -> i32 {
            ry0 + 4 + (((100.0 - v.clamp(0.0, 100.0)) / 100.0) * rh).round() as i32
        };
        let y70 = rsi_to_y(70.0);
        let y50 = rsi_to_y(50.0);
        let y30 = rsi_to_y(30.0);
        canvas.fill_rect(
            plot_x0,
            y70,
            plot_x1 - plot_x0,
            (y30 - y70).max(1),
            RSI_BAND,
        );
        canvas.draw_dashed_hline(plot_x0, plot_x1, y70, RES_LINE, 4, 4);
        canvas.draw_dashed_hline(plot_x0, plot_x1, y50, GRID, 3, 5);
        canvas.draw_dashed_hline(plot_x0, plot_x1, y30, SUP_LINE, 4, 4);
        canvas.draw_text(plot_x1 + 8, y70 - 3, "70", AXIS_TEXT, 1);
        canvas.draw_text(plot_x1 + 8, y30 - 3, "30", AXIS_TEXT, 1);

        draw_series(
            &mut canvas,
            &rsi14[offset..],
            &bar_x,
            &rsi_to_y,
            RSI_LINE,
            2,
        );

        let cur_rsi = rsi14.last().copied().unwrap_or(50.0);
        let rsi_lbl = format!("RSI(14): {:.1}", cur_rsi);
        canvas.draw_text(plot_x0 + 8, ry0 + 4, &rsi_lbl, RSI_LINE, 1);
        let ry_cur = rsi_to_y(cur_rsi);
        canvas.fill_rect(plot_x1 + 2, ry_cur - 7, pad_right - 6, 15, RSI_LINE);
        canvas.draw_text(plot_x1 + 8, ry_cur - 3, &format!("{cur_rsi:.1}"), BG, 1);
    }

    // ── Sub-Pane 4: MACD(12,26,9) ───────────────────────────────────────────
    if let Some((my0, my1)) = macd_pane {
        canvas.draw_hline(plot_x0, WIDTH as i32 - 1, my0 - 4, SEP);
        let vis_ml = &macd_l[offset..];
        let vis_ms = &macd_s[offset..];
        let vis_mh = &macd_h[offset..];
        let mut m_abs = 0.0001f64;
        for &v in vis_ml.iter().chain(vis_ms.iter()).chain(vis_mh.iter()) {
            if v.is_finite() && v.abs() > m_abs {
                m_abs = v.abs();
            }
        }
        m_abs *= 1.15;
        let mh = (my1 - my0 - 12).max(1) as f64;
        let macd_to_y = |v: f64| -> i32 {
            let ratio = ((m_abs - v.clamp(-m_abs, m_abs)) / (2.0 * m_abs)).clamp(0.0, 1.0);
            my0 + 6 + (ratio * mh).round() as i32
        };
        let y0 = macd_to_y(0.0);
        canvas.draw_hline(plot_x0, plot_x1, y0, GRID);
        for (i, &hv) in vis_mh.iter().enumerate() {
            if !hv.is_finite() {
                continue;
            }
            let x = bar_x(i);
            let yv = macd_to_y(hv);
            let col = if hv >= 0.0 { BULL_VOL } else { BEAR_VOL };
            canvas.fill_rect(
                x - body_w / 2,
                yv.min(y0),
                body_w.max(1),
                (yv - y0).abs().max(1),
                col,
            );
        }
        draw_series(&mut canvas, vis_ml, &bar_x, &macd_to_y, MACD_LINE_COL, 2);
        draw_series(&mut canvas, vis_ms, &bar_x, &macd_to_y, MACD_SIG_COL, 1);

        let cur_m = macd_l.last().copied().unwrap_or(0.0);
        let cur_s = macd_s.last().copied().unwrap_or(0.0);
        let macd_lbl = format!("MACD(12,26,9): {:.2}  SIG: {:.2}", cur_m, cur_s);
        canvas.draw_text(plot_x0 + 8, my0 + 4, &macd_lbl, MACD_LINE_COL, 1);
    }

    // ── Top Header Bar (Symbol, TF, OHLC, Badge, Pattern, EMA Legend) ───────
    let title = format!("{}  [{}]", symbol, timeframe);
    canvas.draw_text(18, 16, &title, WHITE, 2);

    let ohlc_txt = format!(
        "O:{}  H:{}  L:{}  C:{}  ({:+.2}%)",
        format_price(last.open),
        format_price(last.high),
        format_price(last.low),
        format_price(last.close),
        chg_pct
    );
    let ohlc_x = (18 + title.len() as i32 * 12 + 24).min(500);
    canvas.draw_text(ohlc_x, 21, &ohlc_txt, last_col, 1);

    if let Some(ref badge) = opts.header_badge {
        let bx = ohlc_x + ohlc_txt.len() as i32 * 6 + 24;
        let bcol = if badge.contains("BUY") || badge.contains("LONG") {
            BULL
        } else if badge.contains("SELL") || badge.contains("SHORT") {
            BEAR
        } else {
            EMA21_COL
        };
        let bw = (badge.len() as i32 * 6 + 16).max(64);
        if bx + bw < plot_x1 - 360 {
            canvas.fill_rect(bx, 14, bw, 22, bcol);
            canvas.draw_text(bx + 8, 21, badge, WHITE, 1);
        }
    }

    if let Some(ref geo) = opts.geometry {
        let ptxt = format!("PATTERN: {}", geo.pattern);
        canvas.draw_text(18, 38, &ptxt, AXIS_TEXT, 1);
    }

    if opts.show_emas {
        let mut lx = plot_x1 - 320;
        for (lbl, col) in [
            ("EMA9", EMA9_COL),
            ("EMA21", EMA21_COL),
            ("EMA50", EMA50_COL),
            ("EMA200", EMA200_COL),
        ] {
            canvas.draw_text(lx, 21, lbl, col, 1);
            lx += (lbl.len() as i32 + 3) * 6;
        }
    }
    canvas.draw_text(
        plot_x1 - 320,
        38,
        "TRADINGVIEW-MCP RUST ENGINE",
        AXIS_TEXT,
        1,
    );

    // ── Encode PNG ──────────────────────────────────────────────────────────
    let mut png_bytes = Vec::with_capacity(128 * 1024);
    {
        let mut encoder = png::Encoder::new(&mut png_bytes, WIDTH, HEIGHT);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().map_err(|e| {
            TvError::new(ErrorCode::InternalError, format!("PNG header error: {e}"))
        })?;
        writer.write_image_data(&canvas.pixels).map_err(|e| {
            TvError::new(ErrorCode::InternalError, format!("PNG encode error: {e}"))
        })?;
    }

    let saved_path = if let Some(dir) = save_dir {
        let _ = fs::create_dir_all(dir);
        let safe_sym: String = filename_prefix
            .unwrap_or(symbol)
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
        let path = dir.join(format!("{safe_sym}_{timeframe}_{ts}.png"));
        if fs::write(&path, &png_bytes).is_ok() {
            rotate_old_pngs(dir, 60);
            Some(path)
        } else {
            None
        }
    } else {
        None
    };

    Ok(RenderedChart {
        png_bytes,
        saved_path,
        width: WIDTH,
        height: HEIGHT,
        bars_rendered: visible_n,
    })
}

#[allow(clippy::too_many_arguments)]
fn draw_fibonacci_overlay<Fy>(
    canvas: &mut Canvas,
    high: f64,
    low: f64,
    p_min: f64,
    p_max: f64,
    plot_x0: i32,
    plot_x1: i32,
    pad_right: i32,
    price_to_y: &Fy,
) where
    Fy: Fn(f64) -> i32,
{
    let range = high - low;
    if range <= 0.0 {
        return;
    }
    let y382 = price_to_y(high - range * 0.382);
    let y618 = price_to_y(high - range * 0.618);
    canvas.fill_rect(
        plot_x0,
        y382.min(y618),
        plot_x1 - plot_x0,
        (y618 - y382).abs().max(2),
        FIB_POCKET,
    );

    for (ratio, lbl) in [
        (0.236, "FIB 23.6%"),
        (0.382, "FIB 38.2%"),
        (0.500, "FIB 50.0%"),
        (0.618, "FIB 61.8%"),
        (0.786, "FIB 78.6%"),
    ] {
        let p = high - range * ratio;
        if p >= p_min && p <= p_max {
            let y = price_to_y(p);
            canvas.draw_dashed_hline(plot_x0, plot_x1, y, FIB_LINE, 3, 5);
            canvas.draw_text(
                plot_x1 - 155,
                y - 10,
                &format!("{lbl} ({})", format_price(p)),
                FIB_LINE,
                1,
            );
            let _ = pad_right;
        }
    }
}

fn draw_setup_box<Fy>(
    canvas: &mut Canvas,
    setup: &TradeSetupOverlay,
    x0: i32,
    x1: i32,
    price_to_y: &Fy,
) where
    Fy: Fn(f64) -> i32,
{
    let w = (x1 - x0).max(20);
    let y_entry = price_to_y(setup.entry);
    let y_sl = price_to_y(setup.stop_loss);
    let y_tp = price_to_y(setup.target_1);

    canvas.fill_rect(
        x0,
        y_entry.min(y_tp),
        w,
        (y_tp - y_entry).abs().max(4),
        SETUP_PROFIT_BG,
    );
    canvas.fill_rect(
        x0,
        y_entry.min(y_sl),
        w,
        (y_sl - y_entry).abs().max(4),
        SETUP_RISK_BG,
    );
    canvas.draw_hline(x0, x1, y_entry, WHITE);
    canvas.draw_hline(x0, x1, y_tp, BULL);
    canvas.draw_hline(x0, x1, y_sl, BEAR);

    let risk = (setup.entry - setup.stop_loss).abs().max(1e-9);
    let reward = (setup.target_1 - setup.entry).abs();
    let rr = reward / risk;
    canvas.draw_text(
        x0 + 4,
        y_tp + 3,
        &format!("TP1 {} ({:.1}R)", format_price(setup.target_1), rr),
        BULL,
        1,
    );
    canvas.draw_text(
        x0 + 4,
        y_entry - 10,
        &format!("{} {}", setup.direction, format_price(setup.entry)),
        WHITE,
        1,
    );
    canvas.draw_text(
        x0 + 4,
        y_sl - 10,
        &format!("SL {}", format_price(setup.stop_loss)),
        BEAR,
        1,
    );

    if let Some(tp2) = setup.target_2 {
        let y_tp2 = price_to_y(tp2);
        canvas.draw_dashed_hline(x0, x1, y_tp2, BULL, 4, 3);
        let lbl_y = if y_tp2 > y_tp { y_tp2 - 10 } else { y_tp2 + 3 };
        canvas.draw_text(
            x0 + 4,
            lbl_y,
            &format!("TP2 {}", format_price(tp2)),
            BULL,
            1,
        );
    }
}

fn rotate_old_pngs(dir: &Path, keep: usize) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut files: Vec<(std::time::SystemTime, PathBuf)> = entries
        .flatten()
        .filter_map(|e| {
            let p = e.path();
            if p.extension().and_then(|x| x.to_str()) == Some("png") {
                Some((e.metadata().ok()?.modified().ok()?, p))
            } else {
                None
            }
        })
        .collect();
    if files.len() > keep {
        files.sort_by_key(|(m, _)| *m);
        for (_, p) in files.iter().take(files.len() - keep) {
            let _ = fs::remove_file(p);
        }
    }
}

fn draw_series<Fx, Fy>(
    canvas: &mut Canvas,
    series: &[f64],
    bar_x: &Fx,
    val_to_y: &Fy,
    color: [u8; 4],
    thickness: i32,
) where
    Fx: Fn(usize) -> i32,
    Fy: Fn(f64) -> i32,
{
    let mut prev: Option<(i32, i32)> = None;
    for (i, &val) in series.iter().enumerate() {
        if !val.is_finite() {
            prev = None;
            continue;
        }
        let cur = (bar_x(i), val_to_y(val));
        if let Some(p) = prev {
            canvas.draw_thick_line(p.0, p.1, cur.0, cur.1, color, thickness);
        }
        prev = Some(cur);
    }
}

fn format_price(p: f64) -> String {
    let ap = p.abs();
    if ap >= 1000.0 {
        format!("{p:.1}")
    } else if ap >= 1.0 {
        format!("{p:.2}")
    } else if ap >= 0.01 {
        format!("{p:.4}")
    } else {
        format!("{p:.6}")
    }
}

fn format_ts(unix_sec: i64, tf: &str) -> String {
    let Some(dt) = DateTime::<Utc>::from_timestamp(unix_sec, 0) else {
        return String::new();
    };
    if matches!(tf, "1D" | "1W" | "1M") {
        dt.format("%Y-%m-%d").to_string()
    } else {
        dt.format("%m-%d %H:%M").to_string()
    }
}

struct Canvas {
    w: i32,
    h: i32,
    pixels: Vec<u8>,
}

impl Canvas {
    fn new(w: u32, h: u32, bg: [u8; 4]) -> Self {
        let mut pixels = vec![0u8; (w * h * 4) as usize];
        for chunk in pixels.chunks_exact_mut(4) {
            chunk.copy_from_slice(&bg);
        }
        Self {
            w: w as i32,
            h: h as i32,
            pixels,
        }
    }

    fn blend_pixel(&mut self, x: i32, y: i32, rgba: [u8; 4]) {
        if x < 0 || y < 0 || x >= self.w || y >= self.h {
            return;
        }
        let idx = ((y * self.w + x) * 4) as usize;
        let a = rgba[3] as u32;
        if a == 255 {
            self.pixels[idx..idx + 4].copy_from_slice(&rgba);
        } else if a > 0 {
            let inv = 255 - a;
            self.pixels[idx] = ((rgba[0] as u32 * a + self.pixels[idx] as u32 * inv) / 255) as u8;
            self.pixels[idx + 1] =
                ((rgba[1] as u32 * a + self.pixels[idx + 1] as u32 * inv) / 255) as u8;
            self.pixels[idx + 2] =
                ((rgba[2] as u32 * a + self.pixels[idx + 2] as u32 * inv) / 255) as u8;
            self.pixels[idx + 3] = 255;
        }
    }

    fn fill_rect(&mut self, x: i32, y: i32, w: i32, h: i32, rgba: [u8; 4]) {
        let x0 = x.max(0);
        let y0 = y.max(0);
        let x1 = (x + w).min(self.w);
        let y1 = (y + h).min(self.h);
        for py in y0..y1 {
            for px in x0..x1 {
                self.blend_pixel(px, py, rgba);
            }
        }
    }

    fn draw_hline(&mut self, x0: i32, x1: i32, y: i32, rgba: [u8; 4]) {
        for x in x0.min(x1)..=x0.max(x1) {
            self.blend_pixel(x, y, rgba);
        }
    }

    fn draw_dashed_hline(&mut self, x0: i32, x1: i32, y: i32, rgba: [u8; 4], dash: i32, gap: i32) {
        let period = (dash + gap).max(1);
        for x in x0.min(x1)..=x0.max(x1) {
            if (x - x0).rem_euclid(period) < dash {
                self.blend_pixel(x, y, rgba);
            }
        }
    }

    fn draw_vline(&mut self, x: i32, y0: i32, y1: i32, rgba: [u8; 4]) {
        for y in y0.min(y1)..=y0.max(y1) {
            self.blend_pixel(x, y, rgba);
        }
    }

    fn draw_thick_line(
        &mut self,
        mut x0: i32,
        mut y0: i32,
        x1: i32,
        y1: i32,
        rgba: [u8; 4],
        thick: i32,
    ) {
        let dx = (x1 - x0).abs();
        let sx = if x0 < x1 { 1 } else { -1 };
        let dy = -(y1 - y0).abs();
        let sy = if y0 < y1 { 1 } else { -1 };
        let mut err = dx + dy;
        loop {
            if thick <= 1 {
                self.blend_pixel(x0, y0, rgba);
            } else {
                self.blend_pixel(x0, y0, rgba);
                self.blend_pixel(x0, y0 + 1, rgba);
            }
            if x0 == x1 && y0 == y1 {
                break;
            }
            let e2 = 2 * err;
            if e2 >= dy {
                err += dy;
                x0 += sx;
            }
            if e2 <= dx {
                err += dx;
                y0 += sy;
            }
        }
    }

    fn draw_text(&mut self, mut x: i32, y: i32, text: &str, rgba: [u8; 4], scale: i32) {
        let s = scale.max(1);
        for ch in text.chars() {
            let glyph = glyph_5x7(ch);
            for (row, &bits) in glyph.iter().enumerate() {
                for col in 0..5 {
                    if (bits >> (4 - col)) & 1 == 1 {
                        self.fill_rect(x + col * s, y + row as i32 * s, s, s, rgba);
                    }
                }
            }
            x += 6 * s;
        }
    }
}

fn glyph_5x7(ch: char) -> [u8; 7] {
    match ch.to_ascii_uppercase() {
        '0' => [0x0E, 0x11, 0x13, 0x15, 0x19, 0x11, 0x0E],
        '1' => [0x04, 0x0C, 0x04, 0x04, 0x04, 0x04, 0x0E],
        '2' => [0x0E, 0x11, 0x01, 0x02, 0x04, 0x08, 0x1F],
        '3' => [0x1F, 0x02, 0x04, 0x02, 0x01, 0x11, 0x0E],
        '4' => [0x02, 0x06, 0x0A, 0x12, 0x1F, 0x02, 0x02],
        '5' => [0x1F, 0x10, 0x1E, 0x01, 0x01, 0x11, 0x0E],
        '6' => [0x06, 0x08, 0x10, 0x1E, 0x11, 0x11, 0x0E],
        '7' => [0x1F, 0x01, 0x02, 0x04, 0x08, 0x08, 0x08],
        '8' => [0x0E, 0x11, 0x11, 0x0E, 0x11, 0x11, 0x0E],
        '9' => [0x0E, 0x11, 0x11, 0x0F, 0x01, 0x02, 0x0C],
        'A' => [0x0E, 0x11, 0x11, 0x1F, 0x11, 0x11, 0x11],
        'B' => [0x1E, 0x11, 0x11, 0x1E, 0x11, 0x11, 0x1E],
        'C' => [0x0E, 0x11, 0x10, 0x10, 0x10, 0x11, 0x0E],
        'D' => [0x1C, 0x12, 0x11, 0x11, 0x11, 0x12, 0x1C],
        'E' => [0x1F, 0x10, 0x10, 0x1E, 0x10, 0x10, 0x1F],
        'F' => [0x1F, 0x10, 0x10, 0x1E, 0x10, 0x10, 0x10],
        'G' => [0x0E, 0x11, 0x10, 0x17, 0x11, 0x11, 0x0F],
        'H' => [0x11, 0x11, 0x11, 0x1F, 0x11, 0x11, 0x11],
        'I' => [0x0E, 0x04, 0x04, 0x04, 0x04, 0x04, 0x0E],
        'J' => [0x07, 0x02, 0x02, 0x02, 0x02, 0x12, 0x0C],
        'K' => [0x11, 0x12, 0x14, 0x18, 0x14, 0x12, 0x11],
        'L' => [0x10, 0x10, 0x10, 0x10, 0x10, 0x10, 0x1F],
        'M' => [0x11, 0x1B, 0x15, 0x15, 0x11, 0x11, 0x11],
        'N' => [0x11, 0x19, 0x15, 0x13, 0x11, 0x11, 0x11],
        'O' => [0x0E, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0E],
        'P' => [0x1E, 0x11, 0x11, 0x1E, 0x10, 0x10, 0x10],
        'Q' => [0x0E, 0x11, 0x11, 0x11, 0x15, 0x12, 0x0D],
        'R' => [0x1E, 0x11, 0x11, 0x1E, 0x14, 0x12, 0x11],
        'S' => [0x0F, 0x10, 0x10, 0x0E, 0x01, 0x01, 0x1E],
        'T' => [0x1F, 0x04, 0x04, 0x04, 0x04, 0x04, 0x04],
        'U' => [0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0E],
        'V' => [0x11, 0x11, 0x11, 0x11, 0x11, 0x0A, 0x04],
        'W' => [0x11, 0x11, 0x11, 0x15, 0x15, 0x1B, 0x11],
        'X' => [0x11, 0x11, 0x0A, 0x04, 0x0A, 0x11, 0x11],
        'Y' => [0x11, 0x11, 0x0A, 0x04, 0x04, 0x04, 0x04],
        'Z' => [0x1F, 0x01, 0x02, 0x04, 0x08, 0x10, 0x1F],
        '.' => [0x00, 0x00, 0x00, 0x00, 0x00, 0x0C, 0x0C],
        ',' => [0x00, 0x00, 0x00, 0x00, 0x04, 0x04, 0x08],
        ':' => [0x00, 0x0C, 0x0C, 0x00, 0x0C, 0x0C, 0x00],
        '-' => [0x00, 0x00, 0x00, 0x1F, 0x00, 0x00, 0x00],
        '+' => [0x00, 0x04, 0x04, 0x1F, 0x04, 0x04, 0x00],
        '%' => [0x18, 0x19, 0x02, 0x04, 0x08, 0x13, 0x03],
        '(' => [0x02, 0x04, 0x08, 0x08, 0x08, 0x04, 0x02],
        ')' => [0x08, 0x04, 0x02, 0x02, 0x02, 0x04, 0x08],
        '[' => [0x0E, 0x08, 0x08, 0x08, 0x08, 0x08, 0x0E],
        ']' => [0x0E, 0x02, 0x02, 0x02, 0x02, 0x02, 0x0E],
        '/' => [0x01, 0x01, 0x02, 0x04, 0x08, 0x10, 0x10],
        '!' => [0x04, 0x04, 0x04, 0x04, 0x04, 0x00, 0x04],
        '_' => [0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x1F],
        _ => [0x00; 7],
    }
}

/// Render a 1920x1080 normalized relative-performance comparison PNG (% return from 0% start)
/// across 2..6 symbols on the same timeframe!
pub fn render_comparison_png(
    timeframe: &str,
    series_list: &[(String, Vec<(i64, f64)>)],
    save_dir: Option<&Path>,
) -> TvResult<RenderedChart> {
    if series_list.len() < 2 {
        return Err(TvError::invalid_param(
            "Need at least 2 symbol series to render comparison chart",
        ));
    }
    let palette: [[u8; 4]; 6] = [
        [41, 98, 255, 255],   // Blue
        [38, 166, 154, 255],  // Teal
        [255, 152, 0, 255],   // Orange
        [186, 104, 200, 255], // Purple
        [239, 83, 80, 255],   // Red
        [255, 213, 79, 255],  // Yellow
    ];

    let min_len = series_list.iter().map(|(_, v)| v.len()).min().unwrap_or(0);
    if min_len < 5 {
        return Err(TvError::new(
            ErrorCode::NoData,
            "Insufficient overlapping bars for comparison",
        ));
    }

    // Normalize each series to % return starting at 0.0% at the common lookback window start
    let mut norm_curves: Vec<(String, Vec<f64>, f64)> = Vec::new();
    let mut y_min = 0.0f64;
    let mut y_max = 0.0f64;

    for (sym, pts) in series_list {
        let slice = &pts[pts.len() - min_len..];
        let base = slice[0].1;
        if base <= 0.0 {
            continue;
        }
        let pcts: Vec<f64> = slice
            .iter()
            .map(|(_, p)| (p - base) / base * 100.0)
            .collect();
        for &v in &pcts {
            if v < y_min {
                y_min = v;
            }
            if v > y_max {
                y_max = v;
            }
        }
        let final_ret = *pcts.last().unwrap_or(&0.0);
        norm_curves.push((sym.clone(), pcts, final_ret));
    }

    let pad_y = ((y_max - y_min) * 0.1).max(1.0);
    y_min -= pad_y;
    y_max += pad_y;

    let mut canvas = Canvas::new(WIDTH, HEIGHT, BG);
    let pad_left: i32 = 24;
    let pad_right: i32 = 155;
    let pad_top: i32 = 64;
    let pad_bottom: i32 = 38;
    let plot_x0 = pad_left;
    let plot_x1 = WIDTH as i32 - pad_right;
    let plot_y0 = pad_top;
    let plot_y1 = HEIGHT as i32 - pad_bottom;
    let plot_w = (plot_x1 - plot_x0).max(1);
    let plot_h = (plot_y1 - plot_y0).max(1);

    canvas.fill_rect(0, 0, WIDTH as i32, pad_top - 4, PANEL_BG);
    canvas.draw_hline(0, WIDTH as i32 - 1, pad_top - 4, SEP);
    canvas.draw_text(
        20,
        18,
        &format!("RELATIVE PERFORMANCE COMPARISON  [{timeframe}]"),
        WHITE,
        2,
    );

    let val_to_y = |v: f64| -> i32 {
        let ratio = ((y_max - v) / (y_max - y_min)).clamp(0.0, 1.0);
        plot_y0 + (ratio * plot_h as f64).round() as i32
    };
    let idx_to_x = |i: usize| -> i32 {
        plot_x0 + ((i as f64 / (min_len - 1).max(1) as f64) * (plot_w - 8) as f64).round() as i32
    };

    // Grid & % axis
    for g in 0..=8 {
        let frac = g as f64 / 8.0;
        let y = plot_y0 + (frac * plot_h as f64).round() as i32;
        let v = y_max - frac * (y_max - y_min);
        canvas.draw_hline(plot_x0, plot_x1, y, GRID);
        canvas.draw_text(plot_x1 + 8, y - 4, &format!("{v:+.1}%"), AXIS_TEXT, 1);
    }
    // Zero baseline
    let y_zero = val_to_y(0.0);
    canvas.draw_dashed_hline(plot_x0, plot_x1, y_zero, WHITE, 6, 4);
    canvas.draw_vline(plot_x1, plot_y0, plot_y1, SEP);

    // Date labels along bottom using first series timestamps
    let ref_pts = &series_list[0].1[series_list[0].1.len() - min_len..];
    for g in 0..=7 {
        let idx = ((g * (min_len - 1)) / 7).min(min_len - 1);
        let x = idx_to_x(idx);
        canvas.draw_vline(x, plot_y0, plot_y1, GRID);
        let lbl = format_ts(ref_pts[idx].0, timeframe);
        let lx = (x - (lbl.len() as i32 * 3)).clamp(pad_left, plot_x1 - 70);
        canvas.draw_text(lx, plot_y1 + 12, &lbl, AXIS_TEXT, 1);
    }

    // Draw each curve + header legend + de-conflicted right-axis % pill
    let mut used_ys: Vec<i32> = Vec::new();
    let mut leg_x = 20;
    for (ci, (sym, pcts, final_ret)) in norm_curves.iter().enumerate() {
        let col = palette[ci % palette.len()];
        draw_series(&mut canvas, pcts, &idx_to_x, &val_to_y, col, 2);

        let short = sym.split_once(':').map(|(_, s)| s).unwrap_or(sym);
        let leg = format!("{short} ({final_ret:+.1}%)");
        canvas.draw_text(leg_x, 42, &leg, col, 1);
        leg_x += (leg.len() as i32 + 3) * 6;

        let mut py = val_to_y(*final_ret).clamp(plot_y0 + 10, plot_y1 - 10);
        for _ in 0..10 {
            if used_ys.iter().all(|&uy| (uy - py).abs() >= 19) {
                break;
            }
            py = (py + 19).min(plot_y1 - 10);
        }
        used_ys.push(py);
        canvas.fill_rect(plot_x1 + 2, py - 8, pad_right - 6, 17, col);
        canvas.draw_text(
            plot_x1 + 6,
            py - 4,
            &format!("{short} {final_ret:+.1}%"),
            BG,
            1,
        );
    }

    let mut png_bytes = Vec::with_capacity(96 * 1024);
    {
        let mut encoder = png::Encoder::new(&mut png_bytes, WIDTH, HEIGHT);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder
            .write_header()
            .map_err(|e| TvError::new(ErrorCode::InternalError, format!("PNG header: {e}")))?;
        writer
            .write_image_data(&canvas.pixels)
            .map_err(|e| TvError::new(ErrorCode::InternalError, format!("PNG encode: {e}")))?;
    }

    let saved_path = if let Some(dir) = save_dir {
        let _ = fs::create_dir_all(dir);
        let ts = Utc::now().format("%Y%m%d_%H%M%S");
        let path = dir.join(format!("compare_{timeframe}_{ts}.png"));
        if fs::write(&path, &png_bytes).is_ok() {
            rotate_old_pngs(dir, 60);
            Some(path)
        } else {
            None
        }
    } else {
        None
    };

    Ok(RenderedChart {
        png_bytes,
        saved_path,
        width: WIDTH,
        height: HEIGHT,
        bars_rendered: min_len,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_valid_1920x1080_multipane_png() {
        let candles: Vec<Candle> = (0..120)
            .map(|i| {
                let p = 100.0 + (i as f64) * 0.4 + ((i as f64) * 0.35).sin() * 4.0;
                Candle {
                    time: 1_700_000_000 + i * 86400,
                    open: p - 0.5,
                    high: p + 1.5,
                    low: p - 1.5,
                    close: p + 0.4,
                    volume: 500_000.0 + (i as f64) * 4000.0,
                }
            })
            .collect();
        let out = render_candlestick_png(
            "NASDAQ:NVDA",
            "1D",
            &candles,
            &ChartRenderOptions::default(),
            None,
            None,
        )
        .unwrap();
        assert_eq!(&out.png_bytes[..8], b"\x89PNG\r\n\x1a\n");
        assert_eq!(out.width, 1920);
        assert_eq!(out.height, 1080);
    }
}
