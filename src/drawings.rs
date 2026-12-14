use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::error::{ErrorCode, TvError, TvResult};
use crate::ta::{SwingPoint, round2, round4};
use crate::websocket::Candle;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DrawingObject {
    Horizontal {
        id: String,
        price: f64,
        role: String, // "support" | "resistance" | "level"
        label: Option<String>,
        auto: bool,
    },
    Zone {
        id: String,
        low: f64,
        high: f64,
        role: String, // "support" | "resistance" | "demand" | "supply"
        label: Option<String>,
        auto: bool,
    },
    Trendline {
        id: String,
        time1: i64,
        price1: f64,
        time2: i64,
        price2: f64,
        role: String, // "support" | "resistance" | "channel"
        extend_right: bool,
        label: Option<String>,
        auto: bool,
    },
    FibRetracement {
        id: String,
        high: f64,
        low: f64,
        label: Option<String>,
        auto: bool,
    },
    Position {
        id: String,
        direction: String, // "LONG" | "SHORT"
        entry: f64,
        stop_loss: f64,
        take_profit_1: f64,
        take_profit_2: Option<f64>,
        label: Option<String>,
        auto: bool,
    },
}

impl DrawingObject {
    pub fn id(&self) -> &str {
        match self {
            Self::Horizontal { id, .. }
            | Self::Zone { id, .. }
            | Self::Trendline { id, .. }
            | Self::FibRetracement { id, .. }
            | Self::Position { id, .. } => id,
        }
    }

    pub fn is_auto(&self) -> bool {
        match self {
            Self::Horizontal { auto, .. }
            | Self::Zone { auto, .. }
            | Self::Trendline { auto, .. }
            | Self::FibRetracement { auto, .. }
            | Self::Position { auto, .. } => *auto,
        }
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct DrawingsStore {
    by_symbol: HashMap<String, Vec<DrawingObject>>,
}

/// Persistent thread-safe drawing manager stored in `state/drawings.json`.
pub struct DrawingsManager {
    path: PathBuf,
    inner: Mutex<DrawingsStore>,
}

impl DrawingsManager {
    pub fn load(path: PathBuf) -> Self {
        let store = fs::read_to_string(&path)
            .ok()
            .and_then(|s| serde_json::from_str::<DrawingsStore>(&s).ok())
            .unwrap_or_default();
        Self {
            path,
            inner: Mutex::new(store),
        }
    }

    fn save_locked(path: &Path, store: &DrawingsStore) -> TvResult<()> {
        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let data = serde_json::to_string_pretty(store).map_err(|e| {
            TvError::new(ErrorCode::InternalError, format!("Serialize drawings: {e}"))
        })?;
        fs::write(path, data)
            .map_err(|e| TvError::new(ErrorCode::InternalError, format!("Write drawings: {e}")))?;
        Ok(())
    }

    pub fn list(&self, symbol: &str) -> Vec<DrawingObject> {
        let key = symbol.trim().to_ascii_uppercase();
        self.inner
            .lock()
            .ok()
            .and_then(|s| s.by_symbol.get(&key).cloned())
            .unwrap_or_default()
    }

    pub fn add(&self, symbol: &str, obj: DrawingObject) -> TvResult<DrawingObject> {
        let key = symbol.trim().to_ascii_uppercase();
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.by_symbol.entry(key).or_default().push(obj.clone());
        Self::save_locked(&self.path, &guard)?;
        Ok(obj)
    }

    pub fn replace_auto(&self, symbol: &str, auto_objs: Vec<DrawingObject>) -> TvResult<usize> {
        let key = symbol.trim().to_ascii_uppercase();
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let list = guard.by_symbol.entry(key).or_default();
        list.retain(|d| !d.is_auto());
        let added = auto_objs.len();
        list.extend(auto_objs);
        Self::save_locked(&self.path, &guard)?;
        Ok(added)
    }

    pub fn remove(&self, symbol: &str, id: &str) -> TvResult<bool> {
        let key = symbol.trim().to_ascii_uppercase();
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let removed = if let Some(list) = guard.by_symbol.get_mut(&key) {
            let before = list.len();
            list.retain(|d| d.id() != id);
            list.len() < before
        } else {
            false
        };
        if removed {
            Self::save_locked(&self.path, &guard)?;
        }
        Ok(removed)
    }

    pub fn clear(&self, symbol: &str, auto_only: bool) -> TvResult<usize> {
        let key = symbol.trim().to_ascii_uppercase();
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let removed = if let Some(list) = guard.by_symbol.get_mut(&key) {
            let before = list.len();
            if auto_only {
                list.retain(|d| !d.is_auto());
            } else {
                list.clear();
            }
            before - list.len()
        } else {
            0
        };
        Self::save_locked(&self.path, &guard)?;
        Ok(removed)
    }
}

pub fn make_drawing_id(prefix: &str) -> String {
    let ts = Utc::now().timestamp_millis();
    let rnd: u16 = rand::random();
    format!("{prefix}_{ts}_{rnd:04x}")
}

/// Detected chart geometry: dominant resistance & support trendlines + pattern classification.
#[derive(Debug, Clone, Serialize)]
pub struct DetectedGeometry {
    pub resistance_trendline: Option<TrendlineSpec>,
    pub support_trendline: Option<TrendlineSpec>,
    pub pattern: String,
    pub pattern_note: String,
    pub fib_high: f64,
    pub fib_low: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct TrendlineSpec {
    pub time1: i64,
    pub price1: f64,
    pub time2: i64,
    pub price2: f64,
    pub slope_pct_per_bar: f64,
}

/// Detect dominant upper/lower trendlines, chart pattern, and swing Fibonacci range from OHLCV + swings.
pub fn detect_chart_geometry(
    candles: &[Candle],
    swing_highs: &[SwingPoint],
    swing_lows: &[SwingPoint],
) -> DetectedGeometry {
    let n = candles.len();
    let win_start = n.saturating_sub(120);
    let visible = &candles[win_start..];
    let fib_high = visible
        .iter()
        .map(|c| c.high)
        .fold(f64::NEG_INFINITY, f64::max);
    let fib_low = visible.iter().map(|c| c.low).fold(f64::INFINITY, f64::min);

    // Filter swings within the recent 140-bar structural window
    let recent_sh: Vec<&SwingPoint> = swing_highs
        .iter()
        .filter(|s| s.index >= win_start)
        .collect();
    let recent_sl: Vec<&SwingPoint> = swing_lows.iter().filter(|s| s.index >= win_start).collect();

    // Pick best outer resistance trendline (connects two prominent swing highs separated by >= 8 bars)
    let res_tl = pick_outer_trendline(&recent_sh, true);
    let sup_tl = pick_outer_trendline(&recent_sl, false);

    // Classify chart pattern from upper & lower trendline slopes
    let (pattern, note) = match (&res_tl, &sup_tl) {
        (Some(r), Some(s)) => {
            let rs = r.slope_pct_per_bar;
            let ss = s.slope_pct_per_bar;
            if rs < -0.04 && ss > 0.04 {
                (
                    "SYMMETRIC_TRIANGLE",
                    "Lower highs + higher lows: volatility compression approaching breakout",
                )
            } else if rs.abs() <= 0.04 && ss > 0.04 {
                (
                    "ASCENDING_TRIANGLE",
                    "Flat resistance + rising support: bullish breakout pressure",
                )
            } else if rs < -0.04 && ss.abs() <= 0.04 {
                (
                    "DESCENDING_TRIANGLE",
                    "Falling resistance + flat support: bearish breakdown pressure",
                )
            } else if rs > 0.05 && ss > 0.05 {
                if ss > rs * 1.35 {
                    (
                        "RISING_WEDGE",
                        "Converging upward channel: watch for bearish reversal",
                    )
                } else {
                    (
                        "ASCENDING_CHANNEL",
                        "Higher highs and higher lows inside bullish channel",
                    )
                }
            } else if rs < -0.05 && ss < -0.05 {
                if rs < ss * 1.35 {
                    (
                        "FALLING_WEDGE",
                        "Converging downward channel: watch for bullish reversal",
                    )
                } else {
                    (
                        "DESCENDING_CHANNEL",
                        "Lower highs and lower lows inside bearish channel",
                    )
                }
            } else if rs.abs() <= 0.05 && ss.abs() <= 0.05 {
                (
                    "HORIZONTAL_RANGE",
                    "Price oscillating in a horizontal consolidation box",
                )
            } else {
                (
                    "BROADENING_STRUCTURE",
                    "Diverging swing highs and lows (elevated volatility)",
                )
            }
        }
        (Some(r), None) if r.slope_pct_per_bar < -0.04 => (
            "DESCENDING_TRENDLINE",
            "Active overhead resistance trendline capping rallies",
        ),
        (None, Some(s)) if s.slope_pct_per_bar > 0.04 => (
            "ASCENDING_TRENDLINE",
            "Active rising support trendline underpinning pullbacks",
        ),
        _ => (
            "TRENDING_OR_TRANSITION",
            "No tight geometric wedge/channel active",
        ),
    };

    DetectedGeometry {
        resistance_trendline: res_tl,
        support_trendline: sup_tl,
        pattern: pattern.to_owned(),
        pattern_note: note.to_owned(),
        fib_high: round4(fib_high),
        fib_low: round4(fib_low),
    }
}

fn pick_outer_trendline(swings: &[&SwingPoint], is_high: bool) -> Option<TrendlineSpec> {
    if swings.len() < 2 {
        return None;
    }
    // Anchor 1: most extreme swing in first 70% of swings; Anchor 2: most recent prominent swing >= 8 bars later
    let split = (swings.len() * 7 / 10).max(1).min(swings.len() - 1);
    let first = if is_high {
        swings[..split]
            .iter()
            .max_by(|a, b| a.price.total_cmp(&b.price))
            .copied()?
    } else {
        swings[..split]
            .iter()
            .min_by(|a, b| a.price.total_cmp(&b.price))
            .copied()?
    };

    let candidates: Vec<&SwingPoint> = swings
        .iter()
        .copied()
        .filter(|s| s.index >= first.index + 8)
        .collect();
    if candidates.is_empty() {
        return None;
    }

    // Choose the outer envelope anchor so intermediate swings stay inside the line
    let second = if is_high {
        candidates
            .iter()
            .max_by(|a, b| {
                let sa = (a.price - first.price) / (a.index - first.index) as f64;
                let sb = (b.price - first.price) / (b.index - first.index) as f64;
                sa.total_cmp(&sb)
            })
            .copied()?
    } else {
        candidates
            .iter()
            .min_by(|a, b| {
                let sa = (a.price - first.price) / (a.index - first.index) as f64;
                let sb = (b.price - first.price) / (b.index - first.index) as f64;
                sa.total_cmp(&sb)
            })
            .copied()?
    };

    let dx = (second.index - first.index) as f64;
    if dx <= 0.0 || first.price <= 0.0 {
        return None;
    }
    let slope_pct_per_bar = ((second.price - first.price) / dx) / first.price * 100.0;
    Some(TrendlineSpec {
        time1: first.time,
        price1: round4(first.price),
        time2: second.time,
        price2: round4(second.price),
        slope_pct_per_bar: round2(slope_pct_per_bar),
    })
}

pub fn drawings_to_json(symbol: &str, items: &[DrawingObject]) -> Value {
    json!({
        "symbol": symbol,
        "count": items.len(),
        "drawings": items,
    })
}
