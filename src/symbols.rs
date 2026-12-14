use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::Path;

use serde_json::json;

use crate::error::{ErrorCode, TvError, TvResult};

/// Canonical TradingView timeframe.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Timeframe {
    M1,
    M5,
    M15,
    M30,
    H1,
    H2,
    H4,
    D1,
    W1,
    Mo1,
}

impl Timeframe {
    /// Parse a user-supplied timeframe strictly (never silently fall back).
    pub fn parse(raw: &str) -> TvResult<Self> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Ok(Self::D1);
        }
        // Handle case-sensitive distinction between 1m (1 minute) and 1M (1 month)
        match trimmed {
            "1m" | "1" => return Ok(Self::M1),
            "1M" | "M" | "1mo" | "1MO" => return Ok(Self::Mo1),
            _ => {}
        }
        match trimmed.to_ascii_lowercase().as_str() {
            "5m" | "5" => Ok(Self::M5),
            "15m" | "15" => Ok(Self::M15),
            "30m" | "30" => Ok(Self::M30),
            "1h" | "60" | "60m" => Ok(Self::H1),
            "2h" | "120" => Ok(Self::H2),
            "4h" | "240" => Ok(Self::H4),
            "1d" | "d" | "daily" | "1440" => Ok(Self::D1),
            "1w" | "w" | "weekly" => Ok(Self::W1),
            _ => Err(TvError::new(
                ErrorCode::InvalidTimeframe,
                format!("Unsupported timeframe '{raw}'"),
            )
            .with_extras(json!({
                "valid_timeframes": ["1m", "5m", "15m", "30m", "1h", "2h", "4h", "1D", "1W", "1M"]
            }))),
        }
    }

    pub fn canonical(self) -> &'static str {
        match self {
            Self::M1 => "1m",
            Self::M5 => "5m",
            Self::M15 => "15m",
            Self::M30 => "30m",
            Self::H1 => "1h",
            Self::H2 => "2h",
            Self::H4 => "4h",
            Self::D1 => "1D",
            Self::W1 => "1W",
            Self::Mo1 => "1M",
        }
    }

    /// TradingView Scanner API column suffix.
    /// CRITICAL: Daily MUST be empty string "" (NEVER "|1D"!).
    pub fn scanner_suffix(self) -> &'static str {
        match self {
            Self::M1 => "|1",
            Self::M5 => "|5",
            Self::M15 => "|15",
            Self::M30 => "|30",
            Self::H1 => "|60",
            Self::H2 => "|120",
            Self::H4 => "|240",
            Self::D1 => "",
            Self::W1 => "|1W",
            Self::Mo1 => "|1M",
        }
    }

    /// TradingView WebSocket `create_series` resolution string.
    pub fn ws_resolution(self) -> &'static str {
        match self {
            Self::M1 => "1",
            Self::M5 => "5",
            Self::M15 => "15",
            Self::M30 => "30",
            Self::H1 => "60",
            Self::H2 => "120",
            Self::H4 => "240",
            Self::D1 => "1D",
            Self::W1 => "1W",
            Self::Mo1 => "1M",
        }
    }

    pub fn col(self, base: &str) -> String {
        let suf = self.scanner_suffix();
        if suf.is_empty() {
            base.to_owned()
        } else {
            format!("{base}{suf}")
        }
    }
}

/// Maps an exchange name (case-insensitive) to its TradingView scanner market.
pub fn exchange_to_market(exchange: &str) -> Option<&'static str> {
    match exchange.trim().to_ascii_lowercase().as_str() {
        // Crypto
        "all" | "crypto" | "binance" | "kucoin" | "bybit" | "mexc" | "okx" | "bitget"
        | "coinbase" | "gateio" | "huobi" | "htx" | "bitfinex" | "kraken" | "bingx"
        | "bitstamp" | "gemini" | "deribit" | "phemex" | "poloniex" | "upbit" => Some("crypto"),
        // US Equities
        "nasdaq" | "nyse" | "amex" | "nysearca" | "pcx" | "otc" | "bats" | "cboe" | "america" => {
            Some("america")
        }
        // Canada
        "tsx" | "tsxv" | "neo" | "cse" | "canada" => Some("canada"),
        // Europe / UK
        "lse" | "lsin" | "uk" => Some("uk"),
        "xetr" | "fwb" | "gettex" | "germany" => Some("germany"),
        "euronext" | "epa" | "france" => Some("france"),
        "six" | "switzerland" => Some("switzerland"),
        "mil" | "italy" => Some("italy"),
        "bme" | "spain" => Some("spain"),
        // Asia / Pacific
        "hkex" | "hk" | "hsi" | "hongkong" => Some("hongkong"),
        "asx" | "australia" => Some("australia"),
        "tse" | "japan" => Some("japan"),
        "krx" | "korea" => Some("korea"),
        "nse" | "bse" | "india" => Some("india"),
        "sse" | "szse" | "chn" | "china" => Some("china"),
        "twse" | "tpex" | "taiwan" => Some("taiwan"),
        "bursa" | "myx" | "klse" | "ace" | "leap" | "malaysia" => Some("malaysia"),
        // MENA / EM
        "bist" | "turkey" => Some("turkey"),
        "egx" | "egypt" => Some("egypt"),
        "tadawul" | "tasi" | "ksa" => Some("ksa"),
        "bmfbovespa" | "brazil" => Some("brazil"),
        // Futures
        "cme" | "cme_mini" | "comex" | "nymex" | "cbot" | "cbot_mini" | "iceeur" | "iceus"
        | "icesg" | "eurex" | "futures" => Some("futures"),
        // Forex (TA / direct ticker)
        "oanda" | "fx_idc" | "fxcm" | "forexcom" | "pepperstone" | "forex" => Some("forex"),
        // CFD / Indices / Commodities
        "tvc" | "capitalcom" | "sp" | "dj" | "nasdaq_idx" | "cfd" | "blackbull" | "eightcap"
        | "icmarkets" | "vantage" => Some("cfd"),
        // Bonds / Global
        "bonds" => Some("bonds"),
        "global" => Some("global"),
        _ => None,
    }
}

/// Canonical TradingView ticker exchange prefix normalization.
pub fn canonical_exchange_prefix(exchange: &str) -> String {
    match exchange.trim().to_ascii_lowercase().as_str() {
        "nysearca" | "pcx" => "AMEX".to_owned(),
        "bursa" | "myx" | "klse" | "ace" | "leap" => "MYX".to_owned(),
        "hk" | "hkex" => "HKEX".to_owned(),
        "chn" | "sse" => "SSE".to_owned(),
        "tasi" | "tadawul" => "TADAWUL".to_owned(),
        other => other.to_ascii_uppercase(),
    }
}

pub fn is_stock_exchange(exchange: &str) -> bool {
    matches!(
        exchange.trim().to_ascii_lowercase().as_str(),
        "nasdaq"
            | "nyse"
            | "amex"
            | "nysearca"
            | "pcx"
            | "tsx"
            | "tsxv"
            | "lse"
            | "xetr"
            | "euronext"
            | "hkex"
            | "hk"
            | "asx"
            | "tse"
            | "krx"
            | "nse"
            | "bse"
            | "sse"
            | "szse"
            | "twse"
            | "bist"
            | "egx"
            | "tadawul"
            | "tasi"
            | "bursa"
            | "myx"
            | "klse"
    )
}

pub fn is_ta_only_market(market: &str) -> bool {
    matches!(market, "forex" | "cfd")
}

/// Hard & soft commodity/index symbol alias resolution + full EXCHANGE:SYMBOL formatting.
/// Returns `(full_symbol, scanner_market, exchange_prefix)`.
pub fn resolve_symbol(
    symbol: &str,
    exchange_hint: Option<&str>,
) -> TvResult<(String, &'static str, String)> {
    let raw = symbol.trim();
    if raw.is_empty() {
        return Err(TvError::invalid_param("Symbol cannot be empty"));
    }

    // Already qualified EXCHANGE:SYMBOL
    if let Some((ex, sym)) = raw.split_once(':') {
        let ex_prefix = canonical_exchange_prefix(ex);
        let sym_clean = sym.trim().to_ascii_uppercase();
        if sym_clean.is_empty() {
            return Err(TvError::invalid_param(format!("Invalid symbol '{raw}'")));
        }
        let market = exchange_to_market(&ex_prefix).unwrap_or("global");
        return Ok((format!("{ex_prefix}:{sym_clean}"), market, ex_prefix));
    }

    let upper = raw.to_ascii_uppercase();
    let ex_hint = exchange_hint.map(|s| s.trim()).filter(|s| !s.is_empty());

    // Hard aliases (unambiguous across all venues)
    let hard_alias = match upper.as_str() {
        "XAUUSD" | "GC1!" | "GC2!" | "MGC1!" | "GCUSD" => Some(("TVC:GOLD", "cfd", "TVC")),
        "XAGUSD" | "SI1!" | "SIL1!" | "SIUSD" => Some(("TVC:SILVER", "cfd", "TVC")),
        "PL1!" | "XPTUSD" => Some(("TVC:PLATINUM", "cfd", "TVC")),
        "PA1!" | "XPDUSD" => Some(("TVC:PALLADIUM", "cfd", "TVC")),
        "TAIEX" | "^TWII" | "IX0001" => Some(("TWSE:IX0001", "taiwan", "TWSE")),
        "SPX" | "^GSPC" => Some(("SP:SPX", "cfd", "SP")),
        "NDX" | "^NDX" => Some(("NASDAQ:NDX", "america", "NASDAQ")),
        "DJI" | "^DJI" => Some(("DJ:DJI", "cfd", "DJ")),
        "VIX" | "^VIX" => Some(("TVC:VIX", "cfd", "TVC")),
        _ => None,
    };
    if let Some((full, mkt, ex)) = hard_alias {
        return Ok((full.to_owned(), mkt, ex.to_owned()));
    }

    // Soft commodity aliases (ONLY when exchange is not a stock exchange, so NYSE:GOLD stays Barrick Gold)
    if !ex_hint.is_some_and(is_stock_exchange) {
        let soft = match upper.as_str() {
            "GOLD" | "XAU" => Some(("TVC:GOLD", "cfd", "TVC")),
            "SILVER" | "XAG" => Some(("TVC:SILVER", "cfd", "TVC")),
            "DXY" => Some(("TVC:DXY", "cfd", "TVC")),
            "USOIL" | "WTI" => Some(("TVC:USOIL", "cfd", "TVC")),
            "UKOIL" | "BRENT" => Some(("TVC:UKOIL", "cfd", "TVC")),
            _ => None,
        };
        if let Some((full, mkt, ex)) = soft {
            return Ok((full.to_owned(), mkt, ex.to_owned()));
        }
    }

    // Use provided exchange hint, or smart default (USDT/BTC pairs -> BINANCE, else NASDAQ)
    let ex_prefix = match ex_hint {
        Some(h) => {
            if exchange_to_market(h).is_none() {
                return Err(TvError::new(
                    ErrorCode::InvalidExchange,
                    format!("Unknown exchange '{h}'"),
                )
                .with_extras(json!({
                    "valid_exchanges": KNOWN_EXCHANGES
                })));
            }
            canonical_exchange_prefix(h)
        }
        None => {
            if upper.ends_with("USDT")
                || upper.ends_with("USDC")
                || upper.ends_with("BUSD")
                || upper.ends_with("PERP")
            {
                "BINANCE".to_owned()
            } else {
                "NASDAQ".to_owned()
            }
        }
    };

    let market = exchange_to_market(&ex_prefix).unwrap_or("global");
    Ok((format!("{ex_prefix}:{upper}"), market, ex_prefix))
}

/// Supported stock screener countries (67+ TradingView country markets).
pub fn is_valid_screener_market(market: &str) -> bool {
    matches!(
        market.trim().to_ascii_lowercase().as_str(),
        "america"
            | "argentina"
            | "australia"
            | "austria"
            | "bahrain"
            | "bangladesh"
            | "belgium"
            | "bonds"
            | "brazil"
            | "canada"
            | "cfd"
            | "chile"
            | "china"
            | "coin"
            | "colombia"
            | "crypto"
            | "cyprus"
            | "czech"
            | "denmark"
            | "egypt"
            | "estonia"
            | "euronext"
            | "finland"
            | "forex"
            | "france"
            | "futures"
            | "germany"
            | "global"
            | "greece"
            | "hongkong"
            | "hungary"
            | "iceland"
            | "india"
            | "indonesia"
            | "ireland"
            | "israel"
            | "italy"
            | "japan"
            | "kenya"
            | "korea"
            | "ksa"
            | "kuwait"
            | "latvia"
            | "lithuania"
            | "luxembourg"
            | "malaysia"
            | "mexico"
            | "morocco"
            | "netherlands"
            | "newzealand"
            | "nigeria"
            | "norway"
            | "options"
            | "pakistan"
            | "peru"
            | "philippines"
            | "poland"
            | "portugal"
            | "qatar"
            | "romania"
            | "russia"
            | "serbia"
            | "singapore"
            | "slovakia"
            | "southafrica"
            | "spain"
            | "srilanka"
            | "sweden"
            | "switzerland"
            | "taiwan"
            | "thailand"
            | "tunisia"
            | "turkey"
            | "uae"
            | "uk"
            | "venezuela"
            | "vietnam"
    )
}

pub const KNOWN_EXCHANGES: &[&str] = &[
    "BINANCE", "KUCOIN", "BYBIT", "MEXC", "OKX", "BITGET", "COINBASE", "GATEIO", "HUOBI",
    "BITFINEX", "KRAKEN", "NASDAQ", "NYSE", "AMEX", "TSX", "TSXV", "LSE", "XETR", "EURONEXT",
    "HKEX", "ASX", "TSE", "KRX", "NSE", "SSE", "SZSE", "TWSE", "BIST", "EGX", "MYX", "TADAWUL",
    "CME", "COMEX", "NYMEX", "CBOT", "ICEEUR", "EUREX", "OANDA", "FX_IDC", "FXCM", "TVC",
];

pub const CRYPTO_FALLBACK_ORDER: &[&str] = &[
    "BINANCE", "KUCOIN", "BYBIT", "OKX", "MEXC", "GATEIO", "COINBASE", "HUOBI",
];

/// Curated futures front-month symbols by category (from tradingview-mcp-data).
pub fn futures_categories() -> &'static [(&'static str, &'static [&'static str])] {
    &[
        (
            "equity_index",
            &[
                "CME_MINI:ES1!",
                "CME_MINI:NQ1!",
                "CBOT_MINI:YM1!",
                "CME_MINI:RTY1!",
                "CME_MINI:MES1!",
                "CME_MINI:MNQ1!",
                "EUREX:FDAX1!",
            ],
        ),
        (
            "energy",
            &[
                "NYMEX:CL1!",
                "NYMEX:NG1!",
                "NYMEX:RB1!",
                "NYMEX:HO1!",
                "ICEEUR:BRN1!",
                "NYMEX:MCL1!",
            ],
        ),
        (
            "metals",
            &[
                "COMEX:GC1!",
                "COMEX:SI1!",
                "COMEX:HG1!",
                "NYMEX:PL1!",
                "NYMEX:PA1!",
                "COMEX:MGC1!",
            ],
        ),
        (
            "agriculture",
            &[
                "CBOT:ZC1!",
                "CBOT:ZW1!",
                "CBOT:ZS1!",
                "CBOT:ZL1!",
                "CBOT:ZM1!",
                "CME:LE1!",
                "CME:HE1!",
            ],
        ),
        (
            "rates",
            &[
                "CBOT:ZB1!",
                "CBOT:ZN1!",
                "CBOT:ZF1!",
                "CBOT:ZT1!",
                "CME:SR31!",
                "EUREX:FGBL1!",
            ],
        ),
        (
            "forex",
            &[
                "CME:6E1!", "CME:6J1!", "CME:6B1!", "CME:6A1!", "CME:6C1!", "CME:6S1!",
            ],
        ),
        (
            "crypto_futures",
            &["CME:BTC1!", "CME:ETH1!", "CME:MBT1!", "CME:MET1!"],
        ),
    ]
}

/// Zero-I/O reverse symbol index loaded once from `assets/coinlist/*.txt`.
#[derive(Debug, Default)]
pub struct SymbolIndex {
    /// bare symbol (uppercase, e.g. "BTCUSDT") -> list of exchanges ("BINANCE", "KUCOIN", ...)
    by_symbol: HashMap<String, Vec<String>>,
    /// exchange (uppercase) -> count of symbols
    exchange_counts: HashMap<String, usize>,
}

impl SymbolIndex {
    pub fn load_dir(dir: &Path) -> Self {
        let mut by_symbol: HashMap<String, HashSet<String>> = HashMap::new();
        let mut exchange_counts: HashMap<String, usize> = HashMap::new();

        if let Ok(entries) = fs::read_dir(dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.extension().and_then(|e| e.to_str()) != Some("txt") {
                    continue;
                }
                let fallback_ex = path
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("")
                    .to_ascii_uppercase();
                if let Ok(content) = fs::read_to_string(&path) {
                    let mut count = 0usize;
                    for line in content.lines() {
                        let line = line.trim();
                        if line.is_empty() || line.starts_with('#') {
                            continue;
                        }
                        let (ex, sym) = if let Some((e, s)) = line.split_once(':') {
                            (e.trim().to_ascii_uppercase(), s.trim().to_ascii_uppercase())
                        } else {
                            (fallback_ex.clone(), line.to_ascii_uppercase())
                        };
                        if !sym.is_empty() && !ex.is_empty() {
                            by_symbol.entry(sym).or_default().insert(ex.clone());
                            count += 1;
                        }
                    }
                    if !fallback_ex.is_empty() && count > 0 {
                        exchange_counts.insert(fallback_ex, count);
                    }
                }
            }
        }

        let by_symbol = by_symbol
            .into_iter()
            .map(|(k, v)| {
                let mut vec: Vec<String> = v.into_iter().collect();
                vec.sort();
                (k, vec)
            })
            .collect();

        Self {
            by_symbol,
            exchange_counts,
        }
    }

    pub fn exchanges_for(&self, bare_symbol: &str) -> Vec<String> {
        let bare = bare_symbol
            .split_once(':')
            .map(|(_, s)| s)
            .unwrap_or(bare_symbol)
            .trim()
            .to_ascii_uppercase();
        self.by_symbol.get(&bare).cloned().unwrap_or_default()
    }

    pub fn pick_fallback_exchange(&self, bare_symbol: &str, exclude: &str) -> Option<String> {
        let listings = self.exchanges_for(bare_symbol);
        if listings.is_empty() {
            return None;
        }
        let ex_up = exclude.trim().to_ascii_uppercase();
        for pref in CRYPTO_FALLBACK_ORDER {
            if *pref != ex_up && listings.iter().any(|l| l == pref) {
                return Some((*pref).to_owned());
            }
        }
        listings.into_iter().find(|l| l != &ex_up)
    }

    pub fn summary_json(&self) -> serde_json::Value {
        let mut counts: Vec<(&String, &usize)> = self.exchange_counts.iter().collect();
        counts.sort_by_key(|(k, _)| k.as_str());
        let cats: serde_json::Map<String, serde_json::Value> = futures_categories()
            .iter()
            .map(|(k, v)| ((*k).to_owned(), json!(v)))
            .collect();
        json!({
            "known_exchanges": KNOWN_EXCHANGES,
            "indexed_coinlists": counts.into_iter().map(|(k, v)| json!({"exchange": k, "symbols": v})).collect::<Vec<_>>(),
            "valid_timeframes": ["1m", "5m", "15m", "30m", "1h", "2h", "4h", "1D", "1W", "1M"],
            "futures_categories": cats,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn daily_suffix_is_empty() {
        assert_eq!(Timeframe::D1.scanner_suffix(), "");
        assert_eq!(Timeframe::D1.col("ATR"), "ATR");
        assert_eq!(Timeframe::H1.col("ATR"), "ATR|60");
        assert_eq!(Timeframe::W1.col("RSI"), "RSI|1W");
        assert_eq!(Timeframe::Mo1.col("close"), "close|1M");
        assert_eq!(Timeframe::M1.col("close"), "close|1");
    }

    #[test]
    fn symbol_alias_respects_stock_exchange() {
        let (sym, mkt, _) = resolve_symbol("GOLD", Some("NYSE")).unwrap();
        assert_eq!(sym, "NYSE:GOLD");
        assert_eq!(mkt, "america");

        let (sym2, mkt2, _) = resolve_symbol("GOLD", None).unwrap();
        assert_eq!(sym2, "TVC:GOLD");
        assert_eq!(mkt2, "cfd");

        let (sym3, mkt3, _) = resolve_symbol("XAUUSD", Some("NASDAQ")).unwrap();
        assert_eq!(sym3, "TVC:GOLD");
        assert_eq!(mkt3, "cfd");

        let (sym4, mkt4, _) = resolve_symbol("NYSEARCA:SPY", None).unwrap();
        assert_eq!(sym4, "AMEX:SPY");
        assert_eq!(mkt4, "america");
    }
}
