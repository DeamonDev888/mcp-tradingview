---
name: tradingview-mcp
description: >-
  Run technical analysis, multi-ticker batch scans, graphical chart rendering,
  S/R drawings, backtesting, Wall Street analyst forecasts (Obscura), and
  PostgreSQL TA/signal persistence via the local 100% Rust tradingview-mcp
  server (http://127.0.0.1:3145/mcp). Use whenever the user asks to analyze a
  stock, crypto, FX, or futures ticker, screen markets, draw support/resistance
  or trade setups on a chart, compare tickers, run backtests, check watchlists
  or alerts, fetch TradingView news/analyst targets, or query/record analyses
  and trade signals in the tradingview PostgreSQL database.
---

# TradingView MCP Skill (`tradingview-mcp` v0.6.1)

Guide opérationnel pour exploiter efficacement les **40 outils** et **2 ressources** du serveur Rust natif `tradingview-mcp` (`http://127.0.0.1:3145/mcp`) — **analyses illimitées sans clé API TradingView**, dessins techniques directs sur le graphique et rendu PNG 1920×1080 inline.

> Pour la signature exacte des 40 outils et leurs paramètres, lire `references/tools.md` uniquement si nécessaire.

## 1. Comment appeler le serveur

1. **Si le serveur MCP `tradingview` est monté** dans la session courante : appeler directement les outils MCP `tv_*`.
2. **Sinon (accès direct local Streamable HTTP)** : utiliser le helper léger `scripts/tv_mcp_call.py` :
   ```bash
   python3 .agents/skills/tradingview-mcp/scripts/tv_mcp_call.py --health
   python3 .agents/skills/tradingview-mcp/scripts/tv_mcp_call.py tv_batch_ta '{"symbols":["NASDAQ:NVDA","NASDAQ:AAPL"],"save_to_db":true}'
   ```

## 2. Matrice de choix rapide (Quel outil choisir ?)

| Besoin | Outil prioritaire | Pourquoi |
|---|---|---|
| Trouver le ticker exact (`EXCHANGE:SYMBOL`) | `tv_symbol_search` | Toujours résoudre un nom ambigu (`"SpaceX"` → `NASDAQ:SPCX`) avant d'analyser |
| **Analyse complète d'1 ticker** (TA + chart PNG + dessins + DB) | `tv_full_chart_analysis` | Master tool : 5-TF MTF + OHLCV WS + S/R ATR + trendlines + divergences + bougies + Fibo + Smart Money + setup ATR + PNG 1920×1080 inline + option `save_to_db=true` & `include_obscura_forecast=true` |
| **TA sur plusieurs tickers (2 à 50)** + archivage DB | `tv_batch_ta` | **1 seul POST** (~250–400 ms pour 10 tickers) : MTF 5 TF + score + setup + `save_to_db=true` + `auto_save_signals=true` |
| Prix live rapide de nombreux tickers (jusqu'à 2000) | `tv_bulk_prices` | 1 POST `/global/scan`, zéro WebSocket |
| Quote temps réel avec bid/ask & extended hours | `tv_quote` | Flux WebSocket natif TradingView |
| Comparer 2 à 6 actifs (perf normalisée + corrélation + PNG) | `tv_compare_symbols` | WebSocket parallèle + matrice Pearson + PNG 1920×1080 |
| Dessiner / persister des niveaux sur un graphe | `tv_draw` puis `tv_chart_render` | `auto_sr`, `add_horizontal`, `add_zone`, `add_trendline`, `add_fib`, `add_position` ; rendus automatiquement sur les PNG |
| Watchlist compte TV + favoris locaux | `tv_watchlist_scan` / `tv_watchlists` / `tv_favorites` | Scan 1 POST de `source="tv_account" | "favorites" | "all"` |
| Alertes prix / RSI / volume relatif | `tv_alerts` + `tv_alerts_check` | Évaluation de toutes les alertes armées en 1 seul POST |
| Screener marché (gainers, squeeze, volume, actions, futures, custom) | `tv_top_gainers`, `tv_top_losers`, `tv_bollinger_scan`, `tv_volume_breakout`, `tv_stock_screener`, `tv_futures_overview`, `tv_futures_movers`, `tv_custom_screener` | Filtrage côté serveur TradingView en 1 POST |
| Backtest & validation robuste | `tv_compare_strategies` → `tv_backtest` → `tv_walk_forward` | 9 stratégies sur vraies bougies WS + anti-overfitting OOS |
| Historique PostgreSQL & suivi P&L signaux | `tv_db_analyses` & `tv_db_signals` | 1–4 ms pour lire/rechercher ; `mark_to_market` valorise tous les signaux ouverts en 1 POST |
| Cibles Wall Street, news, idées, financiers TradingView Web | `tv_obscura_intel` | Moteur 100 % Rust **Obscura** (`--stealth`, zéro Chrome, anti-popup) |
| Compiler / tester du Pine Script | `tv_pine_validate` & `tv_pine_templates` | Compilateur officiel `pine-facade.tradingview.com` |

## 3. Workflows recommandés

### A. Analyse graphique complète d'un actif unique
1. Si le ticker exact est incertain : `tv_symbol_search(query="...")`.
2. Appeler `tv_full_chart_analysis(symbol="EXCHANGE:SYMBOL", timeframe="1D", persist_drawings=true, save_to_db=true, include_obscura_forecast=true)`.
3. Si l'utilisateur veut en plus les dernières news : `tv_obscura_intel(symbol="EXCHANGE:SYMBOL", section="news")`.
4. Si Obscura a été démarré et n'est plus nécessaire : `tv_browser_control(action="stop")` pour libérer la RAM.
5. Présenter : tendance MTF (`1W → 15m`), niveaux S/R ATR clés, divergences/bougies, setup chiffré (entrée, SL, TP1/TP2, R:R), consensus analystes (si demandé) et chemin du PNG généré dans `charts/` (`$TV_MCP_SCREENSHOT_DIR`).

### B. Routine agent multi-tickers + PostgreSQL (Watchlist / Screening)
1. **Scanner** les candidats :
   - Soit depuis les watchlists : `tv_watchlist_scan(source="all", sort_by="relative_volume")`
   - Soit depuis le marché : `tv_volume_breakout(...)`, `tv_bollinger_scan(...)`, ou `tv_stock_screener(...)`.
2. **Analyser & archiver en masse** :
   ```json
   {
     "symbols": ["NASDAQ:NVDA", "NASDAQ:AAPL", "NASDAQ:MSFT", "NASDAQ:SPCX"],
     "save_to_db": true,
     "auto_save_signals": true
   }
   ```
   via `tv_batch_ta` (ou `source="all"` pour scanner automatiquement compte TV + favoris).
3. **Zoom visuel sur le top 1–3** : `tv_chart_render(symbol="...", preset="swing")` ou `tv_full_chart_analysis(...)`.
4. **Suivi des positions ouvertes** : `tv_db_signals(action="mark_to_market", auto_close=false)` (passer `auto_close=true` uniquement si l'utilisateur demande la clôture automatique sur TP/SL).

### C. Dessins personnalisés & presets visuels
1. Poser les niveaux : `tv_draw(action="auto_sr", symbol="...")`, `add_zone`, `add_horizontal`, `add_trendline`, `add_fib`, ou `add_position(direction="LONG", entry=..., stop_loss=..., take_profit_1=..., take_profit_2=...)`.
2. Rendre le PNG 1920×1080 : `tv_chart_render(symbol="...", timeframe="1D", preset="full"|"swing"|"scalping"|"clean")`.
3. Pour nettoyer : `tv_draw(action="clear", symbol="...", auto_only=true)` (préserve les dessins manuels) ou `auto_only=false`.

### D. Backtest sérieux sans sur-apprentissage
1. `tv_compare_strategies(symbol="...", timeframe="1D", bars=300)` pour classer les 9 stratégies face au Buy-and-Hold.
2. `tv_backtest(symbol="...", strategy="<meilleure>", include_trade_log=true)` pour inspecter les trades.
3. `tv_walk_forward(symbol="...", strategy="<meilleure>", bars=500, n_splits=4)` pour valider la robustesse hors-échantillon (`avg_robustness_score`).

## 4. Règles strictes & pièges à éviter

- **Toujours qualifier `EXCHANGE:SYMBOL`** (ex. `NASDAQ:NVDA`, `BINANCE:BTCUSDT`, `EURONEXT:MC`, `COMEX:GC1!`) pour éviter les ambiguïtés d'exchange.
- **Timeframes valides** : `1m`, `5m`, `15m`, `30m`, `1h`, `2h`, `4h`, `1D`, `1W`, `1M`.
- **`tv_custom_screener` (colonne Daily)** : ne JAMAIS mettre de suffixe `|1D` sur les colonnes daily TradingView (`close`, `RSI`, `EMA50` — PAS `close|1D`). Les autres timeframes utilisent `|15`, `|60`, `|240`, `|1W`, `|1M`.
- **Économie de requêtes** : préférer `tv_batch_ta` (1 POST pour 50 tickers) plutôt que 50 appels `tv_symbol_analysis` ; préférer `tv_bulk_prices` à des boucles de `tv_quote`.
- **Obscura (`tv_obscura_*`, `tv_browser_*`)** :
  - Réservé aux données Web SSR TradingView (`forecast`, `news`, `ideas`, `financials`, `overview`) et screenshots de pages web.
  - Ne PAS utiliser Obscura pour récupérer des prix/bougies ou générer des graphiques techniques (utiliser les outils natifs Rust WS/Scanner + `tv_chart_render`, qui sont 30× plus rapides et ne consomment pas de RAM navigateur).
  - Penser à appeler `tv_browser_control(action="stop")` après une session Obscura intensive (sinon il s'auto-éteint après inactivité).
- **Sécurité** : `/mcp` est protégé par Bearer token (`TV_MCP_AUTH_TOKEN` dans `.env`, chargé automatiquement par `scripts/tv_mcp_call.py` ; `/health` reste ouvert). Ne jamais lire ni afficher le fichier `.env` (`TV_MCP_AUTH_TOKEN`, `TV_SESSION_ID`, `TV_SESSION_ID_SIGN`, `TV_DATABASE_URL`). Pour vérifier l'auth TradingView, utiliser uniquement `tv_auth_status()`.
- **Allowlist Obscura** : `tv_browser_screenshot` n'accepte que des symboles TradingView ou des URLs `https://*.tradingview.com` (toute URL locale/externe est refusée sans retry).

## 5. Vérification & diagnostic rapide

En cas d'erreur réseau, DB ou auth :
1. Vérifier le service : `GET http://127.0.0.1:3145/health` (doit répondre `ok`).
2. Vérifier la session TradingView et l'état des dépendances optionnelles (Obscura, PostgreSQL, cookies TV) : `tv_auth_status()`.
3. Vérifier la connexion PostgreSQL (si activée) : `tv_db_analyses(action="stats")`.
4. Pour une validation complète de régression : `python3 scripts/e2e_test.py` (35 tests bout en bout).
