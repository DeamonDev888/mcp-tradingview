use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::error::{ErrorCode, TvError, TvResult};
use crate::scanner::{ScannerClient, val_f64};
use crate::ta::round2;

pub const VALID_CONDITIONS: &[&str] = &[
    "price_above",
    "price_below",
    "rsi_above",
    "rsi_below",
    "relative_volume_above",
    "change_pct_above",
    "change_pct_below",
];

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AlertRule {
    pub id: String,
    pub symbol: String,
    pub condition: String,
    pub threshold: f64,
    pub note: Option<String>,
    pub active: bool,
    pub repeat: bool,
    pub created_at: String,
    pub triggered_count: u32,
    pub last_triggered_at: Option<String>,
    pub last_triggered_value: Option<f64>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct AlertsStore {
    alerts: Vec<AlertRule>,
}

/// Persistent 100% Rust alert engine stored in `state/alerts.json`.
/// Evaluates all active alerts across all symbols in 1 single `/global/scan` POST!
pub struct AlertsManager {
    path: PathBuf,
    inner: Mutex<AlertsStore>,
}

impl AlertsManager {
    pub fn load(path: PathBuf) -> Self {
        let store = fs::read_to_string(&path)
            .ok()
            .and_then(|s| serde_json::from_str::<AlertsStore>(&s).ok())
            .unwrap_or_default();
        Self {
            path,
            inner: Mutex::new(store),
        }
    }

    fn save_locked(path: &Path, store: &AlertsStore) -> TvResult<()> {
        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let txt = serde_json::to_string_pretty(store).map_err(|e| {
            TvError::new(ErrorCode::InternalError, format!("Serialize alerts: {e}"))
        })?;
        fs::write(path, txt)
            .map_err(|e| TvError::new(ErrorCode::InternalError, format!("Write alerts: {e}")))?;
        Ok(())
    }

    pub fn list(&self, active_only: bool) -> Value {
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let items: Vec<&AlertRule> = guard
            .alerts
            .iter()
            .filter(|a| !active_only || a.active)
            .collect();
        json!({
            "total": guard.alerts.len(),
            "returned": items.len(),
            "alerts": items,
        })
    }

    pub fn create(
        &self,
        full_symbol: &str,
        condition: &str,
        threshold: f64,
        note: Option<String>,
        repeat: bool,
    ) -> TvResult<AlertRule> {
        let cond = condition.trim().to_ascii_lowercase();
        if !VALID_CONDITIONS.contains(&cond.as_str()) {
            return Err(TvError::invalid_param(format!(
                "Invalid condition '{condition}'. Valid: {}",
                VALID_CONDITIONS.join(", ")
            )));
        }
        if !threshold.is_finite() {
            return Err(TvError::invalid_param("threshold must be a finite number"));
        }
        let ts = Utc::now();
        let rnd: u16 = rand::random();
        let rule = AlertRule {
            id: format!("al_{}_{rnd:04x}", ts.timestamp_millis()),
            symbol: full_symbol.to_owned(),
            condition: cond,
            threshold,
            note,
            active: true,
            repeat,
            created_at: ts.to_rfc3339(),
            triggered_count: 0,
            last_triggered_at: None,
            last_triggered_value: None,
        };
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.alerts.push(rule.clone());
        Self::save_locked(&self.path, &guard)?;
        Ok(rule)
    }

    pub fn set_active(&self, id: &str, active: bool) -> TvResult<bool> {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let mut found = false;
        for a in &mut guard.alerts {
            if a.id == id {
                a.active = active;
                found = true;
                break;
            }
        }
        if found {
            Self::save_locked(&self.path, &guard)?;
        }
        Ok(found)
    }

    pub fn delete(&self, id: &str) -> TvResult<bool> {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let before = guard.alerts.len();
        guard.alerts.retain(|a| a.id != id);
        let removed = guard.alerts.len() < before;
        if removed {
            Self::save_locked(&self.path, &guard)?;
        }
        Ok(removed)
    }

    /// Evaluate all active alerts in 1 single batched TradingView `/global/scan` POST!
    pub fn check_all(&self, scanner: &ScannerClient) -> TvResult<Value> {
        let active_syms: Vec<String> = {
            let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let set: HashSet<String> = guard
                .alerts
                .iter()
                .filter(|a| a.active)
                .map(|a| a.symbol.clone())
                .collect();
            set.into_iter().collect()
        };

        if active_syms.is_empty() {
            return Ok(json!({
                "checked_at": Utc::now().to_rfc3339(),
                "evaluated": 0,
                "triggered_count": 0,
                "triggered": [],
                "armed": [],
            }));
        }

        let cols = vec![
            "close".to_owned(),
            "change".to_owned(),
            "RSI".to_owned(),
            "relative_volume_10d_calc".to_owned(),
            "Recommend.All".to_owned(),
        ];
        let payload = json!({
            "symbols": { "tickers": active_syms, "query": { "types": [] } },
            "columns": cols,
            "range": [0, active_syms.len()],
        });
        let resp = scanner.scan("global", &payload)?;

        struct AlertSnapshot {
            close: Option<f64>,
            chg: Option<f64>,
            rsi: Option<f64>,
            rvol: Option<f64>,
        }
        let mut metrics: HashMap<String, AlertSnapshot> = HashMap::new();
        for row in &resp.data {
            metrics.insert(
                row.s.to_ascii_uppercase(),
                AlertSnapshot {
                    close: val_f64(row.d.first()),
                    chg: val_f64(row.d.get(1)),
                    rsi: val_f64(row.d.get(2)),
                    rvol: val_f64(row.d.get(3)),
                },
            );
        }

        let now = Utc::now().to_rfc3339();
        let mut triggered = Vec::new();
        let mut armed = Vec::new();
        let mut evaluated = 0usize;

        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let mut dirty = false;

        for alert in &mut guard.alerts {
            if !alert.active {
                continue;
            }
            evaluated += 1;
            let key = alert.symbol.to_ascii_uppercase();
            let Some(&AlertSnapshot {
                close,
                chg,
                rsi,
                rvol,
            }) = metrics.get(&key)
            else {
                armed.push(json!({
                    "id": alert.id,
                    "symbol": alert.symbol,
                    "condition": alert.condition,
                    "threshold": alert.threshold,
                    "status": "NO_QUOTE",
                }));
                continue;
            };

            let (fired, observed) = match alert.condition.as_str() {
                "price_above" => (close.is_some_and(|v| v >= alert.threshold), close),
                "price_below" => (close.is_some_and(|v| v <= alert.threshold), close),
                "rsi_above" => (rsi.is_some_and(|v| v >= alert.threshold), rsi),
                "rsi_below" => (rsi.is_some_and(|v| v <= alert.threshold), rsi),
                "relative_volume_above" => (rvol.is_some_and(|v| v >= alert.threshold), rvol),
                "change_pct_above" => (chg.is_some_and(|v| v >= alert.threshold), chg),
                "change_pct_below" => (chg.is_some_and(|v| v <= alert.threshold), chg),
                _ => (false, None),
            };

            if fired {
                alert.triggered_count += 1;
                alert.last_triggered_at = Some(now.clone());
                alert.last_triggered_value = observed.map(round2);
                if !alert.repeat {
                    alert.active = false;
                }
                dirty = true;
                triggered.push(json!({
                    "id": alert.id,
                    "symbol": alert.symbol,
                    "condition": alert.condition,
                    "threshold": alert.threshold,
                    "observed": observed.map(round2),
                    "close": close,
                    "note": alert.note,
                    "disarmed": !alert.repeat,
                }));
            } else {
                let distance_pct = match (alert.condition.as_str(), close) {
                    ("price_above" | "price_below", Some(c)) if c > 0.0 => {
                        Some(round2((alert.threshold - c) / c * 100.0))
                    }
                    _ => None,
                };
                armed.push(json!({
                    "id": alert.id,
                    "symbol": alert.symbol,
                    "condition": alert.condition,
                    "threshold": alert.threshold,
                    "observed": observed.map(round2),
                    "distance_pct": distance_pct,
                    "note": alert.note,
                }));
            }
        }

        if dirty {
            Self::save_locked(&self.path, &guard)?;
        }

        Ok(json!({
            "checked_at": now,
            "evaluated": evaluated,
            "triggered_count": triggered.len(),
            "triggered": triggered,
            "armed": armed,
        }))
    }
}
