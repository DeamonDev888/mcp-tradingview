# Référence complète des 40 outils & 2 ressources (`tradingview-mcp` v0.6.0)

Endpoint Streamable HTTP : `http://127.0.0.1:3145/mcp` (health : `http://127.0.0.1:3145/health`).
Les paramètres marqués `*` sont obligatoires.

## 1. Authentification, recherche & données temps réel (5 outils)

- **`tv_auth_status`**`(refresh?: bool)` — État de la session TradingView, plan du compte et validité du token WebSocket (n'expose jamais les secrets).
- **`tv_symbol_search`**`(query*: str, exchange?: str, search_type?: str, limit?: int)` — Recherche multi-marchés pour obtenir le ticker canonique `EXCHANGE:SYMBOL`.
- **`tv_quote`**`(symbols*: list[str])` — Quotes WebSocket temps réel : dernier prix, bid/ask, volume, variation %, statut de session et pre/post-market.
- **`tv_bulk_prices`**`(tickers*: list[str])` — Prix & métriques clés jusqu'à **2 000 tickers** `EXCHANGE:SYMBOL` en 1 POST (`/global/scan`), avec champ `not_found`.
- **`tv_ohlcv`**`(symbol*: str, exchange?: str, timeframe?: str, bars?: int, extended_hours?: bool)` — Bougies OHLCV historiques & live (jusqu'à 5 000 barres) via WebSocket TradingView.

## 2. Analyse technique, multi-tickers & graphiques PNG (9 outils)

- **`tv_full_chart_analysis`**`(symbol*: str, exchange?: str, timeframe?: str, preset?: str, persist_drawings?: bool, include_obscura_forecast?: bool, save_to_db?: bool)` — **Master tool** : MTF 5 TF + OHLCV + swings fractals + régression OLS + zones S/R ATR + trendlines + chart patterns + divergences RSI/MACD + bougies japonaises + Fibo Golden Pocket + Smart Money + setup ATR + prévision Wall Street (optionnelle) + archivage PostgreSQL + PNG 1920×1080 inline.
- **`tv_batch_ta`**`(symbols?: list[str], source?: favorites|tv_account|all, flag_color?: red|blue|green|orange|purple, save_to_db?: bool, auto_save_signals?: bool)` — **Power tool multi-tickers** : 5-TF MTF + Daily TA + score + setup ATR jusqu'à 50 tickers en 1 POST (<400 ms), avec persistance directe `tv.tv_analyses` et `tv.tv_signals`.
- **`tv_symbol_analysis`**`(symbol*: str, exchange?: str, timeframe?: str)` — TA complète 1 POST sur 1 timeframe (RSI, MACD, EMA/SMA, BB, ATR, VWAP, Stoch, ADX, Pivots, score, setup).
- **`tv_multi_timeframe`**`(symbol*: str, exchange?: str)` — Alignement 5 timeframes (`1W`, `1D`, `4h`, `1h`, `15m`) en 1 POST avec `final_verdict` (`LONG|SHORT|HOLD`) et `confidence_hint`.
- **`tv_chart_analyze`**`(symbol*: str, exchange?: str, timeframe?: str, bars?: int)` — Analyse structurelle barre par barre sur OHLCV WS : fractals 5 barres, pente/R² OLS, zones S/R ATR, divergences RSI/MACD, 10 motifs de chandeliers.
- **`tv_chart_render`**`(symbol*: str, exchange?: str, timeframe?: str, visible_bars?: int, preset?: full|swing|scalping|clean, auto_sr?: bool, show_emas?: bool, show_bb?: bool, show_volume?: bool, show_rsi?: bool, show_macd?: bool, show_trendlines?: bool, show_fibonacci?: bool, custom_lines?: list)` — Rendu PNG 1920×1080 dark-theme multi-panneaux incluant tous les dessins persistés (`tv_draw`).
- **`tv_compare_symbols`**`(symbols*: list[str], timeframe?: str, bars?: int)` — Compare 2 à 6 symboles en parallèle : perf normalisée %, volatilité annualisée, max drawdown, Sharpe, matrice de corrélation Pearson et PNG 1920×1080.
- **`tv_fibonacci`**`(symbol*: str, exchange?: str, lookback?: 1M|3M|6M|52W|ALL)` — Retracements (23.6 %–78.6 %) et extensions (127.2 %–200 %) Fibonacci.
- **`tv_smart_money`**`(symbol*: str, exchange?: str, timeframe?: str, bars?: int)` — Flux institutionnels (MCDX, Banker Fund Oscillator, consensus CMF20 / MFI14 / OBV).

## 3. PostgreSQL natif (`tradingview.tv`) (2 outils)

- **`tv_db_analyses`**`(action*: save|list|search|stats, symbol?: str, exchange?: str, interval?: str, composite_signal?: str, composite_score?: float, confidence?: str, source?: str, raw_text?: str, query?: str, limit?: int)` — Archivage UPSERT dédupliqué à la minute, listing, recherche full-text/symbole et statistiques agrégées sur `tv.tv_analyses`.
- **`tv_db_signals`**`(action*: save|list|close|mark_to_market, id?: int, analysis_id?: int, symbol?: str, exchange?: str, direction?: long|short|LONG|SHORT, entry?: float, stop_loss?: float, take_profit?: float, rr?: float, confidence?: str, notes?: str, status?: open|hit_tp|hit_sl|cancelled|closed|all, close_status?: hit_tp|hit_sl|cancelled|closed, pnl_pct?: float, auto_close?: bool, limit?: int)` — Suivi des signaux de trading dans `tv.tv_signals` + `mark_to_market` live 1-POST avec détection TP/SL.

## 4. Dessins, favoris, watchlists & alertes (6 outils)

- **`tv_draw`**`(action*: auto_sr|add_horizontal|add_zone|add_trendline|add_fib|add_position|list|remove|clear, symbol*: str, timeframe?: str, id?: str, label?: str, role?: str, price?: float, low?: float, high?: float, time1?: int, price1?: float, time2?: int, price2?: float, direction?: LONG|SHORT, entry?: float, stop_loss?: float, take_profit_1?: float, take_profit_2?: float, auto_only?: bool)` — Gestion persistante des dessins techniques (`state/drawings.json`), superposés automatiquement sur les graphiques PNG.
- **`tv_favorites`**`(action*: list|add_symbol|remove_symbol|set_timeframes|set_indicators|save_preset, symbol?: str, flag_color?: red|blue|green|orange|purple, timeframes?: list[str], indicators?: list[str], preset_name?: str, visible_bars?: int, show_*?: bool)` — Favoris locaux, drapeaux couleur, timeframes/indicateurs favoris et presets visuels (`state/favorites.json`).
- **`tv_watchlists`**`(action*: list|create|add_symbols|remove_symbols|delete, list_id?: str, name?: str, symbols?: list[str])` — Gestion des vraies watchlists du compte TradingView via REST API (cache 30 s).
- **`tv_watchlist_scan`**`(source?: favorites|tv_account|all, watchlist_name?: str, flag_color?: red|blue|green|orange|purple, sort_by?: change|relative_volume|rsi|recommend)` — Scan 1 POST de vos watchlists TradingView et/ou favoris locaux.
- **`tv_alerts`**`(action*: list|create|pause|resume|delete, id?: str, symbol?: str, condition?: price_above|price_below|rsi_above|rsi_below|relative_volume_above|change_pct_above|change_pct_below, threshold?: float, repeat?: bool, note?: str, active_only?: bool)` — Gestion persistante des alertes (`state/alerts.json`).
- **`tv_alerts_check`**`()` — Évaluation de toutes les alertes armées en 1 seul POST `/global/scan` (désarme automatiquement les alertes one-shot déclenchées).

## 5. Screeners & vue macro (9 outils)

- **`tv_market_snapshot`**`()` — Snapshot macro 1 POST : SPX, NDX, DJI, VIX, DXY, BTC, ETH, SOL, Or, Argent, Pétrole, EURUSD, USDJPY, SPY, QQQ.
- **`tv_top_gainers`**`(exchange?: str, timeframe?: str, limit?: int, min_volume?: float)` — Top hausses 1 POST côté serveur.
- **`tv_top_losers`**`(exchange?: str, timeframe?: str, limit?: int, min_volume?: float)` — Top baisses 1 POST côté serveur (tri ascendant avant troncature).
- **`tv_bollinger_scan`**`(exchange?: str, timeframe?: str, bbw_threshold?: float, limit?: int)` — Détection de Bollinger Squeeze (compression de volatilité).
- **`tv_volume_breakout`**`(exchange?: str, timeframe?: str, min_relative_volume?: float, min_change_pct?: float, rsi_min?: float, rsi_max?: float, limit?: int)` — Breakouts à fort volume relatif.
- **`tv_stock_screener`**`(country?: str, stock_type?: common|preferred|etf|reit|all, sector?: str, min_market_cap?: float, exclude_otc?: bool, sort_by?: market_cap|dividend_yield|change|price|volume|relative_volume, limit?: int)` — Screener actions 67+ pays (exclusion OTC activée par défaut sur `america`).
- **`tv_futures_overview`**`(category?: all|equity_index|energy|metals|agriculture|rates|forex|crypto_futures, limit?: int)` — Aperçu des contrats futures front-month par catégorie.
- **`tv_futures_movers`**`(direction?: gainers|losers, min_volume?: float, limit?: int)` — Plus forts mouvements futures.
- **`tv_custom_screener`**`(market*: str, columns*: list[str], filters?: list[dict], sort_by?: str, sort_order?: asc|desc, limit?: int, offset?: int)` — Accès complet à l'API Scanner TradingView. *Rappel : pas de suffixe `|1D` sur les colonnes daily.*

## 6. Backtesting & Pine Script (5 outils)

- **`tv_backtest`**`(symbol*: str, strategy*: rsi|bollinger|macd|ema_cross|supertrend|donchian|rsi_pullback|keltner_breakout|triple_ema, exchange?: str, timeframe?: str, bars?: int, initial_capital?: float, commission_pct?: float, slippage_pct?: float, include_trade_log?: bool)` — Backtest MTM avec Sharpe, Calmar, max drawdown et Buy-and-Hold.
- **`tv_compare_strategies`**`(symbol*: str, exchange?: str, timeframe?: str, bars?: int, initial_capital?: float)` — Compare les 9 stratégies intégrées en un seul fetch OHLCV.
- **`tv_walk_forward`**`(symbol*: str, strategy*: <9 stratégies>, exchange?: str, timeframe?: str, bars?: int, n_splits?: int, train_ratio?: float)` — Validation walk-forward hors-échantillon (anti-overfitting).
- **`tv_pine_validate`**`(source*: str)` — Validation/compilation Pine Script v4/v5/v6 sur `pine-facade.tradingview.com`.
- **`tv_pine_templates`**`(action*: list|read|save|validate, name?: str, source?: str)` — Gestion des templates locaux (`pine-scripts/` / `$TV_MCP_PINE_DIR`).

## 7. Intelligence Web & Navigateur Obscura 100 % Rust (4 outils)

- **`tv_obscura_intel`**`(symbol*: str, section?: forecast|news|ideas|financials|overview)` — Extraction stealth sans Chrome avec nettoyage anti-popup : cibles 1 an Wall Street & ratings (`forecast`), news dédupliquées (`news`), idées communauté (`ideas`), financiers (`financials`), vue globale (`overview`).
- **`tv_browser_status`**`()` — État d'Obscura (PID, uptime, idle, URL, auth TV).
- **`tv_browser_control`**`(action*: start|stop|restart|navigate|reload, symbol?: str, timeframe?: str)` — Cycle de vie et navigation Obscura CDP.
- **`tv_browser_screenshot`**`(target?: str, filename?: str, clean_popups?: bool)` — Capture PNG 1920×1080 d'une page web via Obscura.

## 8. Ressources MCP (2 ressources)

- **`exchanges://list`** — Liste des exchanges, marchés et conventions de timeframes supportés.
- **`pine://templates`** — Index des templates Pine Script locaux.
