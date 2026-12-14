use std::collections::{HashMap, HashSet};
use std::str::FromStr;

use chrono::{DateTime, Utc};
use postgres::NoTls;
use r2d2::Pool;
use r2d2_postgres::PostgresConnectionManager;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::error::{ErrorCode, TvError, TvResult};
use crate::scanner::{ScannerClient, val_f64};
use crate::ta::{round2, round4};

pub type PgPool = Pool<PostgresConnectionManager<NoTls>>;

#[derive(Debug, Clone)]
pub struct SaveAnalysisInput {
    pub symbol: String,
    pub exchange: Option<String>,
    pub interval: String,
    pub source: String,
    pub ohlcv_json: Option<Value>,
    pub indicators_json: Option<Value>,
    pub levels_json: Option<Value>,
    pub raw_text: Option<String>,
    pub composite_signal: Option<String>,
    pub composite_score: Option<f64>,
    pub confidence: Option<String>,
}

#[derive(Debug, Clone)]
pub struct SaveSignalInput {
    pub analysis_id: Option<i32>,
    pub symbol: String,
    pub exchange: Option<String>,
    pub direction: String,
    pub entry: Option<f64>,
    pub stop_loss: Option<f64>,
    pub take_profit: Option<f64>,
    pub rr: Option<f64>,
    pub confidence: Option<String>,
    pub notes: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct AnalysisRow {
    pub id: i32,
    pub symbol: String,
    pub exchange: Option<String>,
    pub interval: Option<String>,
    pub source: Option<String>,
    pub composite_signal: Option<String>,
    pub composite_score: Option<f64>,
    pub confidence: Option<String>,
    pub raw_text: Option<String>,
    pub indicators_json: Option<Value>,
    pub levels_json: Option<Value>,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SignalRow {
    pub id: i32,
    pub analysis_id: Option<i32>,
    pub symbol: String,
    pub exchange: Option<String>,
    pub direction: String,
    pub entry: Option<f64>,
    pub stop_loss: Option<f64>,
    pub take_profit: Option<f64>,
    pub rr: Option<f64>,
    pub confidence: Option<String>,
    pub status: String,
    pub pnl_pct: Option<f64>,
    pub notes: Option<String>,
    pub created_at: String,
    pub closed_at: Option<String>,
}

/// Pure-Rust pooled PostgreSQL repository for `tradingview` DB (`tv.tv_analyses`, `tv.tv_signals`).
/// 100% parameterized queries; degrades gracefully if `TV_DATABASE_URL` is unconfigured.
pub struct TvDatabase {
    pool: Option<PgPool>,
}

impl TvDatabase {
    pub fn connect(database_url: Option<&str>) -> Self {
        let Some(url) = database_url.filter(|s| !s.trim().is_empty()) else {
            tracing::warn!("TV_DATABASE_URL not set; PostgreSQL DB tools disabled");
            return Self { pool: None };
        };
        let pg_cfg = match postgres::Config::from_str(url) {
            Ok(c) => c,
            Err(e) => {
                tracing::error!(error = %e, "Invalid TV_DATABASE_URL");
                return Self { pool: None };
            }
        };
        let manager = PostgresConnectionManager::new(pg_cfg, NoTls);
        match Pool::builder().max_size(8).build(manager) {
            Ok(pool) => {
                tracing::info!("Connected PostgreSQL pool (tv.tv_analyses, tv.tv_signals)");
                Self { pool: Some(pool) }
            }
            Err(e) => {
                tracing::error!(error = %e, "Failed to initialize PostgreSQL pool");
                Self { pool: None }
            }
        }
    }

    pub fn is_connected(&self) -> bool {
        self.pool.is_some()
    }

    fn conn(&self) -> TvResult<r2d2::PooledConnection<PostgresConnectionManager<NoTls>>> {
        let pool = self.pool.as_ref().ok_or_else(|| {
            TvError::new(
                ErrorCode::InternalError,
                "Optional dependency PostgreSQL is not configured (TV_DATABASE_URL is unset or unreachable)",
            )
            .with_hint(
                "PostgreSQL is optional and only required for tv_db_analyses / tv_db_signals persistence. \
                 Install PostgreSQL (https://www.postgresql.org/download/), initialize schema `tv` (`tv.tv_analyses` & `tv.tv_signals`), \
                 and set `TV_DATABASE_URL=postgres://<user>:<password>@127.0.0.1:5432/tradingview` in `.env` (see `.env.example` and README). \
                 All 38 non-DB tools work immediately without PostgreSQL.",
            )
        })?;
        pool.get().map_err(|e| {
            TvError::upstream(format!("PostgreSQL pool error: {e}")).with_hint(
                "Verify PostgreSQL is running, credentials in TV_DATABASE_URL are valid, and database/tables `tv.tv_analyses` & `tv.tv_signals` exist.",
            )
        })
    }

    /// Upsert analysis respecting `tv_analyses_dedup_idx` (symbol, interval, minute bucket).
    pub fn save_analysis(&self, input: &SaveAnalysisInput) -> TvResult<Value> {
        let mut client = self.conn()?;
        let row = client
            .query_one(
                r#"
                INSERT INTO tv.tv_analyses
                    (symbol, exchange, interval, source, ohlcv_json, indicators_json, levels_json,
                     raw_text, composite_signal, composite_score, confidence)
                VALUES
                    ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10::float8::numeric, $11)
                ON CONFLICT (symbol, interval, date_trunc('minute', timezone('UTC', created_at)))
                DO UPDATE SET
                    exchange = COALESCE(EXCLUDED.exchange, tv.tv_analyses.exchange),
                    source = EXCLUDED.source,
                    ohlcv_json = COALESCE(EXCLUDED.ohlcv_json, tv.tv_analyses.ohlcv_json),
                    indicators_json = COALESCE(EXCLUDED.indicators_json, tv.tv_analyses.indicators_json),
                    levels_json = COALESCE(EXCLUDED.levels_json, tv.tv_analyses.levels_json),
                    raw_text = COALESCE(EXCLUDED.raw_text, tv.tv_analyses.raw_text),
                    composite_signal = COALESCE(EXCLUDED.composite_signal, tv.tv_analyses.composite_signal),
                    composite_score = COALESCE(EXCLUDED.composite_score, tv.tv_analyses.composite_score),
                    confidence = COALESCE(EXCLUDED.confidence, tv.tv_analyses.confidence)
                RETURNING id, symbol, interval, created_at
                "#,
                &[
                    &input.symbol,
                    &input.exchange,
                    &input.interval,
                    &input.source,
                    &input.ohlcv_json,
                    &input.indicators_json,
                    &input.levels_json,
                    &input.raw_text,
                    &input.composite_signal,
                    &input.composite_score,
                    &input.confidence,
                ],
            )
            .map_err(|e| TvError::upstream(format!("PostgreSQL save_analysis failed: {e}")))?;

        let id: i32 = row.get(0);
        let sym: String = row.get(1);
        let iv: Option<String> = row.get(2);
        let created_at: DateTime<Utc> = row.get(3);
        Ok(json!({
            "saved": true,
            "id": id,
            "symbol": sym,
            "interval": iv,
            "created_at": created_at.to_rfc3339(),
        }))
    }

    pub fn list_analyses(
        &self,
        symbol: Option<&str>,
        signal: Option<&str>,
        limit: i64,
    ) -> TvResult<Value> {
        let mut client = self.conn()?;
        let sym_filter = symbol
            .map(|s| s.trim().to_ascii_uppercase())
            .filter(|s| !s.is_empty());
        let sig_filter = signal
            .map(|s| s.trim().to_ascii_uppercase())
            .filter(|s| !s.is_empty());
        let lim = limit.clamp(1, 200);

        let rows = client
            .query(
                r#"
                SELECT id, symbol, exchange, interval, source,
                       composite_signal, composite_score::float8, confidence,
                       raw_text, indicators_json, levels_json, created_at
                FROM tv.tv_analyses
                WHERE ($1::text IS NULL OR UPPER(symbol) = $1 OR UPPER(symbol) LIKE '%:' || $1)
                  AND ($2::text IS NULL OR UPPER(composite_signal) = $2)
                ORDER BY created_at DESC
                LIMIT $3
                "#,
                &[&sym_filter, &sig_filter, &lim],
            )
            .map_err(|e| TvError::upstream(format!("PostgreSQL list_analyses failed: {e}")))?;

        let items: Vec<AnalysisRow> = rows.iter().map(row_to_analysis).collect();
        Ok(json!({ "count": items.len(), "analyses": items }))
    }

    pub fn search_analyses(&self, query: &str, limit: i64) -> TvResult<Value> {
        let q = query.trim();
        if q.is_empty() {
            return Err(TvError::invalid_param("search query cannot be empty"));
        }
        let mut client = self.conn()?;
        let pattern = format!("%{q}%");
        let lim = limit.clamp(1, 100);
        let rows = client
            .query(
                r#"
                SELECT id, symbol, exchange, interval, source,
                       composite_signal, composite_score::float8, confidence,
                       raw_text, indicators_json, levels_json, created_at
                FROM tv.tv_analyses
                WHERE symbol ILIKE $1
                   OR COALESCE(composite_signal, '') ILIKE $1
                   OR COALESCE(raw_text, '') ILIKE $1
                   OR COALESCE(source, '') ILIKE $1
                ORDER BY created_at DESC
                LIMIT $2
                "#,
                &[&pattern, &lim],
            )
            .map_err(|e| TvError::upstream(format!("PostgreSQL search_analyses failed: {e}")))?;

        let items: Vec<AnalysisRow> = rows.iter().map(row_to_analysis).collect();
        Ok(json!({ "query": q, "count": items.len(), "analyses": items }))
    }

    pub fn analyses_stats(&self) -> TvResult<Value> {
        let mut client = self.conn()?;
        let row = client
            .query_one(
                r#"
                SELECT count(*)::bigint,
                       count(DISTINCT symbol)::bigint,
                       max(created_at)
                FROM tv.tv_analyses
                "#,
                &[],
            )
            .map_err(|e| TvError::upstream(format!("PostgreSQL stats failed: {e}")))?;
        let total: i64 = row.get(0);
        let unique_symbols: i64 = row.get(1);
        let latest: Option<DateTime<Utc>> = row.get(2);

        let by_sig_rows = client
            .query(
                r#"
                SELECT COALESCE(composite_signal, 'UNKNOWN') AS sig, count(*)::bigint
                FROM tv.tv_analyses
                GROUP BY 1
                ORDER BY 2 DESC
                LIMIT 10
                "#,
                &[],
            )
            .map_err(|e| TvError::upstream(format!("PostgreSQL group stats failed: {e}")))?;
        let by_signal: Vec<Value> = by_sig_rows
            .iter()
            .map(|r| {
                let s: String = r.get(0);
                let c: i64 = r.get(1);
                json!({ "signal": s, "count": c })
            })
            .collect();

        Ok(json!({
            "total_analyses": total,
            "unique_symbols": unique_symbols,
            "latest_at": latest.map(|d| d.to_rfc3339()),
            "by_signal": by_signal,
        }))
    }

    pub fn save_signal(&self, input: &SaveSignalInput) -> TvResult<Value> {
        let dir = input.direction.trim().to_ascii_lowercase();
        if !matches!(dir.as_str(), "long" | "short") {
            return Err(TvError::invalid_param(
                "direction must be 'long' or 'short'",
            ));
        }
        let mut client = self.conn()?;
        let row = client
            .query_one(
                r#"
                INSERT INTO tv.tv_signals
                    (analysis_id, symbol, exchange, direction,
                     entry, stop_loss, take_profit, rr, confidence, status, notes)
                VALUES
                    ($1, $2, $3, $4,
                     $5::float8::numeric, $6::float8::numeric, $7::float8::numeric, $8::float8::numeric,
                     $9, 'open', $10)
                RETURNING id, symbol, direction, status, created_at
                "#,
                &[
                    &input.analysis_id,
                    &input.symbol,
                    &input.exchange,
                    &dir,
                    &input.entry,
                    &input.stop_loss,
                    &input.take_profit,
                    &input.rr,
                    &input.confidence,
                    &input.notes,
                ],
            )
            .map_err(|e| TvError::upstream(format!("PostgreSQL save_signal failed: {e}")))?;

        let id: i32 = row.get(0);
        let sym: String = row.get(1);
        let d: String = row.get(2);
        let st: String = row.get(3);
        let created_at: DateTime<Utc> = row.get(4);
        Ok(json!({
            "saved": true,
            "id": id,
            "symbol": sym,
            "direction": d,
            "status": st,
            "created_at": created_at.to_rfc3339(),
        }))
    }

    pub fn list_signals(&self, symbol: Option<&str>, status: &str, limit: i64) -> TvResult<Value> {
        let mut client = self.conn()?;
        let sym_filter = symbol
            .map(|s| s.trim().to_ascii_uppercase())
            .filter(|s| !s.is_empty());
        let st_filter = if status.eq_ignore_ascii_case("all") || status.trim().is_empty() {
            None
        } else {
            Some(status.trim().to_ascii_lowercase())
        };
        let lim = limit.clamp(1, 200);

        let rows = client
            .query(
                r#"
                SELECT id, analysis_id, symbol, exchange, direction,
                       entry::float8, stop_loss::float8, take_profit::float8, rr::float8,
                       confidence, COALESCE(status, 'open'), pnl_pct::float8, notes, created_at, closed_at
                FROM tv.tv_signals
                WHERE ($1::text IS NULL OR UPPER(symbol) = $1 OR UPPER(symbol) LIKE '%:' || $1)
                  AND ($2::text IS NULL OR LOWER(COALESCE(status, 'open')) = $2)
                ORDER BY created_at DESC
                LIMIT $3
                "#,
                &[&sym_filter, &st_filter, &lim],
            )
            .map_err(|e| TvError::upstream(format!("PostgreSQL list_signals failed: {e}")))?;

        let items: Vec<SignalRow> = rows.iter().map(row_to_signal).collect();
        Ok(json!({ "count": items.len(), "signals": items }))
    }

    pub fn close_signal(
        &self,
        id: i32,
        close_status: &str,
        pnl_pct: Option<f64>,
        notes: Option<&str>,
    ) -> TvResult<Value> {
        let st = close_status.trim().to_ascii_lowercase();
        if !matches!(st.as_str(), "hit_tp" | "hit_sl" | "cancelled" | "closed") {
            return Err(TvError::invalid_param(
                "close_status must be one of: hit_tp, hit_sl, cancelled, closed",
            ));
        }
        let mut client = self.conn()?;
        let rows = client
            .query(
                r#"
                UPDATE tv.tv_signals
                SET status = $2,
                    closed_at = now(),
                    pnl_pct = COALESCE($3::float8::numeric, pnl_pct),
                    notes = CASE WHEN $4::text IS NOT NULL THEN COALESCE(notes || ' | ', '') || $4 ELSE notes END
                WHERE id = $1
                RETURNING id, symbol, direction, status, pnl_pct::float8, closed_at
                "#,
                &[&id, &st, &pnl_pct, &notes],
            )
            .map_err(|e| TvError::upstream(format!("PostgreSQL close_signal failed: {e}")))?;

        let Some(r) = rows.first() else {
            return Err(TvError::new(
                ErrorCode::NoData,
                format!("Signal id={id} not found"),
            ));
        };
        let closed_at: Option<DateTime<Utc>> = r.get(5);
        Ok(json!({
            "closed": true,
            "id": r.get::<_, i32>(0),
            "symbol": r.get::<_, String>(1),
            "direction": r.get::<_, String>(2),
            "status": r.get::<_, String>(3),
            "pnl_pct": r.get::<_, Option<f64>>(4),
            "closed_at": closed_at.map(|d| d.to_rfc3339()),
        }))
    }

    /// 1-POST live mark-to-market across ALL open signals in `tv.tv_signals`.
    /// Checks live price against `take_profit` / `stop_loss` and optionally auto-closes hits!
    pub fn mark_to_market_open_signals(
        &self,
        scanner: &ScannerClient,
        auto_close: bool,
    ) -> TvResult<Value> {
        let open_val = self.list_signals(None, "open", 200)?;
        let open_signals: Vec<SignalRow> = open_val
            .get("signals")
            .and_then(|v| serde_json::from_value(v.clone()).ok())
            .unwrap_or_default();

        if open_signals.is_empty() {
            return Ok(json!({
                "open_count": 0,
                "evaluated": [],
                "auto_closed_count": 0,
            }));
        }

        let mut tickers: HashSet<String> = HashSet::new();
        for s in &open_signals {
            let full = qualify_signal_symbol(&s.symbol, s.exchange.as_deref());
            tickers.insert(full);
        }
        let ticker_vec: Vec<String> = tickers.into_iter().collect();
        let payload = json!({
            "symbols": { "tickers": ticker_vec, "query": { "types": [] } },
            "columns": ["close", "high", "low"],
            "range": [0, ticker_vec.len()],
        });
        let resp = scanner.scan("global", &payload)?;
        let mut live_prices: HashMap<String, f64> = HashMap::new();
        for r in &resp.data {
            if let Some(c) = val_f64(r.d.first()) {
                live_prices.insert(r.s.to_ascii_uppercase(), c);
            }
        }

        let mut evaluated = Vec::new();
        let mut auto_closed_count = 0usize;

        for s in &open_signals {
            let full = qualify_signal_symbol(&s.symbol, s.exchange.as_deref());
            let live = live_prices.get(&full.to_ascii_uppercase()).copied();
            let is_long = s.direction.eq_ignore_ascii_case("long");

            let unreal_pnl_pct = match (s.entry, live) {
                (Some(e), Some(c)) if e > 0.0 => {
                    let raw = if is_long {
                        (c - e) / e * 100.0
                    } else {
                        (e - c) / e * 100.0
                    };
                    Some(round2(raw))
                }
                _ => None,
            };

            let mut trigger_status: Option<&'static str> = None;
            if let Some(c) = live {
                if let Some(tp) = s.take_profit
                    && ((is_long && c >= tp) || (!is_long && c <= tp))
                {
                    trigger_status = Some("hit_tp");
                } else if let Some(sl) = s.stop_loss
                    && ((is_long && c <= sl) || (!is_long && c >= sl))
                {
                    trigger_status = Some("hit_sl");
                }
            }

            let mut auto_closed = false;
            if auto_close
                && let Some(st) = trigger_status
                && self
                    .close_signal(s.id, st, unreal_pnl_pct, Some("Auto-closed by live MTM"))
                    .is_ok()
            {
                auto_closed = true;
                auto_closed_count += 1;
            }

            evaluated.push(json!({
                "id": s.id,
                "symbol": full,
                "direction": s.direction,
                "entry": s.entry.map(round4),
                "live_price": live.map(round4),
                "stop_loss": s.stop_loss.map(round4),
                "take_profit": s.take_profit.map(round4),
                "unrealized_pnl_pct": unreal_pnl_pct,
                "trigger_status": trigger_status,
                "auto_closed": auto_closed,
            }));
        }

        Ok(json!({
            "open_count": open_signals.len(),
            "auto_closed_count": auto_closed_count,
            "evaluated": evaluated,
        }))
    }
}

fn qualify_signal_symbol(sym: &str, exchange: Option<&str>) -> String {
    if sym.contains(':') {
        sym.trim().to_ascii_uppercase()
    } else if let Some(ex) = exchange.filter(|e| !e.trim().is_empty()) {
        format!(
            "{}:{}",
            ex.trim().to_ascii_uppercase(),
            sym.trim().to_ascii_uppercase()
        )
    } else {
        sym.trim().to_ascii_uppercase()
    }
}

fn row_to_analysis(r: &postgres::Row) -> AnalysisRow {
    let created_at: DateTime<Utc> = r.get(11);
    AnalysisRow {
        id: r.get(0),
        symbol: r.get(1),
        exchange: r.get(2),
        interval: r.get(3),
        source: r.get(4),
        composite_signal: r.get(5),
        composite_score: r.get(6),
        confidence: r.get(7),
        raw_text: r.get(8),
        indicators_json: r.get(9),
        levels_json: r.get(10),
        created_at: created_at.to_rfc3339(),
    }
}

fn row_to_signal(r: &postgres::Row) -> SignalRow {
    let created_at: DateTime<Utc> = r.get(13);
    let closed_at: Option<DateTime<Utc>> = r.get(14);
    SignalRow {
        id: r.get(0),
        analysis_id: r.get(1),
        symbol: r.get(2),
        exchange: r.get(3),
        direction: r.get(4),
        entry: r.get(5),
        stop_loss: r.get(6),
        take_profit: r.get(7),
        rr: r.get(8),
        confidence: r.get(9),
        status: r.get(10),
        pnl_pct: r.get(11),
        notes: r.get(12),
        created_at: created_at.to_rfc3339(),
        closed_at: closed_at.map(|d| d.to_rfc3339()),
    }
}
