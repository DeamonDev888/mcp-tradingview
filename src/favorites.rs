use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::error::{ErrorCode, TvError, TvResult};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChartPreset {
    pub name: String,
    pub show_emas: bool,
    pub show_bb: bool,
    pub show_volume: bool,
    pub show_rsi: bool,
    pub show_macd: bool,
    pub show_sr_zones: bool,
    pub show_trendlines: bool,
    pub show_fibonacci: bool,
    pub show_setup_box: bool,
    pub visible_bars: usize,
}

impl ChartPreset {
    pub fn builtins() -> BTreeMap<String, Self> {
        let mut m = BTreeMap::new();
        m.insert(
            "full".to_owned(),
            Self {
                name: "full".to_owned(),
                show_emas: true,
                show_bb: true,
                show_volume: true,
                show_rsi: true,
                show_macd: true,
                show_sr_zones: true,
                show_trendlines: true,
                show_fibonacci: true,
                show_setup_box: true,
                visible_bars: 130,
            },
        );
        m.insert(
            "swing".to_owned(),
            Self {
                name: "swing".to_owned(),
                show_emas: true,
                show_bb: false,
                show_volume: true,
                show_rsi: true,
                show_macd: false,
                show_sr_zones: true,
                show_trendlines: true,
                show_fibonacci: true,
                show_setup_box: true,
                visible_bars: 150,
            },
        );
        m.insert(
            "scalping".to_owned(),
            Self {
                name: "scalping".to_owned(),
                show_emas: true,
                show_bb: true,
                show_volume: true,
                show_rsi: true,
                show_macd: true,
                show_sr_zones: true,
                show_trendlines: false,
                show_fibonacci: false,
                show_setup_box: false,
                visible_bars: 90,
            },
        );
        m.insert(
            "clean".to_owned(),
            Self {
                name: "clean".to_owned(),
                show_emas: true,
                show_bb: false,
                show_volume: true,
                show_rsi: false,
                show_macd: false,
                show_sr_zones: true,
                show_trendlines: true,
                show_fibonacci: false,
                show_setup_box: false,
                visible_bars: 120,
            },
        );
        m
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct FavoritesStore {
    symbols: BTreeSet<String>,
    /// TradingView-style color flags: "red" | "blue" | "green" | "orange" | "purple" -> symbols
    flags: BTreeMap<String, BTreeSet<String>>,
    timeframes: Vec<String>,
    indicators: Vec<String>,
    presets: BTreeMap<String, ChartPreset>,
}

impl Default for FavoritesStore {
    fn default() -> Self {
        let mut flags = BTreeMap::new();
        for color in ["red", "blue", "green", "orange", "purple"] {
            flags.insert(color.to_owned(), BTreeSet::new());
        }
        Self {
            symbols: BTreeSet::new(),
            flags,
            timeframes: vec![
                "15m".into(),
                "1h".into(),
                "4h".into(),
                "1D".into(),
                "1W".into(),
            ],
            indicators: vec![
                "EMA(9/21/50/200)".into(),
                "BollingerBands(20,2)".into(),
                "RSI(14)".into(),
                "MACD(12,26,9)".into(),
                "ATR(14)".into(),
            ],
            presets: ChartPreset::builtins(),
        }
    }
}

/// Persistent TradingView workspace favorites manager (`state/favorites.json`).
pub struct FavoritesManager {
    path: PathBuf,
    inner: Mutex<FavoritesStore>,
}

impl FavoritesManager {
    pub fn load(path: PathBuf) -> Self {
        let mut store = fs::read_to_string(&path)
            .ok()
            .and_then(|s| serde_json::from_str::<FavoritesStore>(&s).ok())
            .unwrap_or_default();
        // Ensure built-in presets always exist
        for (k, v) in ChartPreset::builtins() {
            store.presets.entry(k).or_insert(v);
        }
        Self {
            path,
            inner: Mutex::new(store),
        }
    }

    fn save_locked(path: &Path, store: &FavoritesStore) -> TvResult<()> {
        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let txt = serde_json::to_string_pretty(store).map_err(|e| {
            TvError::new(
                ErrorCode::InternalError,
                format!("Serialize favorites: {e}"),
            )
        })?;
        fs::write(path, txt)
            .map_err(|e| TvError::new(ErrorCode::InternalError, format!("Write favorites: {e}")))?;
        Ok(())
    }

    pub fn list_symbols(&self, flag_color: Option<&str>) -> Vec<String> {
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(color) = flag_color.filter(|c| !c.trim().is_empty()) {
            guard
                .flags
                .get(&color.trim().to_ascii_lowercase())
                .map(|s| s.iter().cloned().collect())
                .unwrap_or_default()
        } else {
            guard.symbols.iter().cloned().collect()
        }
    }

    pub fn summary(&self) -> Value {
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        json!({
            "favorite_symbols": guard.symbols,
            "color_flags": guard.flags,
            "favorite_timeframes": guard.timeframes,
            "favorite_indicators": guard.indicators,
            "presets": guard.presets.keys().collect::<Vec<_>>(),
        })
    }

    pub fn get_preset(&self, name: &str) -> ChartPreset {
        let key = name.trim().to_ascii_lowercase();
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .presets
            .get(&key)
            .cloned()
            .unwrap_or_else(|| ChartPreset::builtins().remove("full").unwrap())
    }

    pub fn add_symbol(&self, full_sym: &str, flag_color: Option<&str>) -> TvResult<Value> {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.symbols.insert(full_sym.to_owned());
        if let Some(color) = flag_color.filter(|c| !c.trim().is_empty()) {
            let c = color.trim().to_ascii_lowercase();
            if !matches!(c.as_str(), "red" | "blue" | "green" | "orange" | "purple") {
                return Err(TvError::invalid_param(
                    "flag_color must be one of: red, blue, green, orange, purple",
                ));
            }
            guard
                .flags
                .entry(c)
                .or_default()
                .insert(full_sym.to_owned());
        }
        Self::save_locked(&self.path, &guard)?;
        Ok(json!({
            "added": full_sym,
            "flag_color": flag_color,
            "total_favorites": guard.symbols.len(),
        }))
    }

    pub fn remove_symbol(&self, full_sym: &str, flag_color: Option<&str>) -> TvResult<Value> {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(color) = flag_color.filter(|c| !c.trim().is_empty()) {
            let c = color.trim().to_ascii_lowercase();
            if let Some(set) = guard.flags.get_mut(&c) {
                set.remove(full_sym);
            }
        } else {
            guard.symbols.remove(full_sym);
            for set in guard.flags.values_mut() {
                set.remove(full_sym);
            }
        }
        Self::save_locked(&self.path, &guard)?;
        Ok(json!({
            "removed": full_sym,
            "flag_color": flag_color,
            "total_favorites": guard.symbols.len(),
        }))
    }

    pub fn set_timeframes(&self, timeframes: Vec<String>) -> TvResult<Value> {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.timeframes = timeframes;
        Self::save_locked(&self.path, &guard)?;
        Ok(json!({ "favorite_timeframes": guard.timeframes }))
    }

    pub fn set_indicators(&self, indicators: Vec<String>) -> TvResult<Value> {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.indicators = indicators;
        Self::save_locked(&self.path, &guard)?;
        Ok(json!({ "favorite_indicators": guard.indicators }))
    }

    pub fn save_preset(&self, preset: ChartPreset) -> TvResult<Value> {
        let key = preset.name.trim().to_ascii_lowercase();
        if key.is_empty() {
            return Err(TvError::invalid_param("Preset name cannot be empty"));
        }
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.presets.insert(key.clone(), preset.clone());
        Self::save_locked(&self.path, &guard)?;
        Ok(json!({ "saved_preset": key, "preset": preset }))
    }
}
