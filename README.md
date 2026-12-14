# `tradingview-mcp` — Serveur MCP Rust complet pour TradingView

Serveur **MCP (Model Context Protocol)** écrit en **100 % Rust** (`edition = "2024"`, `#![forbid(unsafe_code)]`, `litemcp 0.12.4`) conçu pour piloter et exploiter **TradingView** de bout en bout — des données temps réel ultra-rapides jusqu'au pilotage complet du navigateur (**Obscura**) pour l'UI, les dessins sur graphique, les favoris et les analyses graphiques annotées.

---

## Vision & Architecture Hybride

`tradingview-mcp` repose sur une architecture en **2 couches complémentaires** dans un seul binaire Rust :

```text
Client MCP (Antigravity / Claude / Agent / mcp-control)
   │  POST http://127.0.0.1:3145/mcp (Streamable HTTP)
   ▼
┌──────────────────────────────────────────────────────────────────────┐
│                   tradingview-mcp (Rust / LiteMCP)                   │
│                                                                      │
│  ┌─────────────────────────────┐  ┌───────────────────────────────┐  │
│  │  COUCHE 1 — Natif Pur Rust  │  │  COUCHE 2 — Browser Obscura   │  │
│  │  (Actif — v0.1, ~7 Mo RAM)  │  │  (Roadmap v0.2 → v1.0, lazy)  │  │
│  ├─────────────────────────────┤  ├───────────────────────────────┤  │
│  │ • Scanner API (1-POST)      │  │ • h4ckf0r0day/obscura (Rust)  │  │
│  │ • WebSocket OHLCV & Quotes  │  │ • Lazy start + --ready-file   │  │
│  │ • Extended Hours (pre/post) │  │ • --stealth + --storage-dir   │  │
│  │ • TA, MTF 5-TF, Smart Money │  │ • CDP natif + blocage pubs    │  │
│  │ • Backtest & Walk-Forward   │  │ • Contrôle UI, layouts, zoom  │  │
│  │ • Rendu PNG natif (<300 ms) │  │ • Dessins S/R, Fibo, Patterns │  │
│  │ • Compilateur Pine officiel │  │ • Favoris, Watchlists, Pine   │  │
│  │ • Watchlists REST compte TV │  │ • Screenshots TV HD & Analyse │  │
│  │                             │  │   graphique complète autonome │  │
│  └─────────────────────────────┘  └───────────────────────────────┘  │
└──────────────────────────────────────────────────────────────────────┘
```

### Pourquoi cette architecture ?
- **Zéro lourdeur au quotidien** : toutes les requêtes data, screeners, MTF, backtests, compilations Pine et watchlists tournent en pur Rust (~7 Mo RAM, 100–500 ms, zéro crash Electron).
- **Browser [Obscura](https://github.com/h4ckf0r0day/obscura) à la demande** : moteur navigateur headless **100 % Rust** (V8 + moteur layout/paint/Canvas/SVG natif + transport `--stealth` + blocage de trackers, **zéro Chromium / zéro Electron / zéro Node.js**). Dès qu'une action visuelle ou UI est requise (nettoyer les popups, dessiner sur le vrai graphique TradingView, manipuler les favoris UI/layouts, capturer le vrai chart TradingView annoté), `tradingview-mcp` pilote `obscura serve` en CDP natif Rust (`ws://127.0.0.1:<port>/devtools/browser`).

---

## État actuel (v0.5.0 — 100 % Rust + PostgreSQL + Obscura)

- **Stack 100 % Rust** : zéro Chrome, zéro Chromium, zéro Electron, zéro Node.js, zéro Python.
- **Endpoint MCP** : `POST http://127.0.0.1:3145/mcp` (Streamable HTTP, mode `.legacy(true)`).
- **Healthcheck** : `GET http://127.0.0.1:3145/health` → `200 ok`.
- **Service systemd** : `tradingview-mcp.service` (`enabled`, `active`, connecté à `postgresql.service`, **~7 Mo RAM au repos**).
- **Surface exposée** : **40 outils MCP (`tv_*`)** + **2 ressources MCP**.
- **TA Multi-Tickers & PostgreSQL natif** : `tv_batch_ta` évalue jusqu'à **50 tickers en 1 seul POST (< 250 ms)** (5-TF MTF + Daily TA + Stock Score + Trade Setup) et archive directement dans PostgreSQL (`tradingview.tv.tv_analyses` & `tv.tv_signals`) via pool `r2d2_postgres` 100 % paramétré, avec Mark-to-Market live en 1 POST (`tv_db_signals action=mark_to_market`).
- **Moteur graphique 1920×1080 multi-panes pur Rust** : chandeliers, EMA 9/21/50/200, BB ombrées, zones S/R ATR anti-collision, trendlines auto, patterns & divergences RSI/MACD & bougies, Fibonacci Golden Pocket, boîtes Long/Short, Volume+SMA20, RSI(14), MACD(12,26,9), dessins persistants (`tv_draw`), comparateur multi-symboles parallèle (`tv_compare_symbols`), alertes 1-POST (`tv_alerts`/`tv_alerts_check`), scanner watchlist live (`tv_watchlist_scan`) et favoris/presets (`tv_favorites`).
- **Browser Obscura `0.2.9` (`--stealth`, 100 % Rust)** : lancement lazy (~50 ms) + arrêt auto après inactivité, suppression auto des popups/pubs, extraction live TradingView Web (`tv_obscura_intel` : objectifs Wall Street + upside implicite, consensus analystes, actualités nettoyées, idées communauté).

---

## Catalogue des 40 outils MCP (v0.5.0)

### 1. Compte, Recherche & Données Live (WebSocket `wss://data.tradingview.com`)
| Outil | Description |
| --- | --- |
| `tv_auth_status` | Vérifie l'état d'authentification TradingView (compte, plan, JWT WebSocket). Ne divulgue jamais les cookies. |
| `tv_symbol_search` | Recherche sur tous les marchés TradingView (`symbol-search.tradingview.com/symbol_search/v3/`) pour obtenir le ticker exact `EXCHANGE:SYMBOL`. |
| `tv_quote` | Quotes temps réel via WebSocket : prix, variation, bid/ask, volume, statut de session et **extended hours (pre/post-market)**. |
| `tv_ohlcv` | Chandeliers OHLCV historiques et live (jusqu'à 5 000 barres) sur tout symbole et timeframe (`1m` à `1M`). |

### 2. Analyse Technique, Structure & Rendu Graphique
| Outil | Description |
| --- | --- |
| `tv_symbol_analysis` | Analyse technique complète en **1 seul POST** (RSI, MACD, EMA/SMA, BB, ATR, VWAP, Stoch, ADX, Pivots, volume relatif, stock score, trade setup ancré par scénario) avec fallback d'exchange automatique. |
| `tv_multi_timeframe` | Alignement **5 timeframes en 1 seul POST** (`1W`, `1D`, `4h`, `1h`, `15m`) retournant `final_verdict` (`LONG` \| `SHORT` \| `HOLD`) et `confidence_hint`. |
| `tv_chart_analyze` | Analyse structurelle sur OHLCV WebSocket : indicateurs complets, swings fractals 5 barres, régression linéaire OLS (pente + R²), niveaux S/R clustérisés selon l'ATR et signal composite. |
| `tv_chart_render` | Rend un graphique chandeliers PNG dark-theme (1920×1080 multi-panes, volume, RSI, MACD, EMA 9/21/50/200, BB, S/R auto, trendlines, Fibo et dessins persistés) retourné **inline en `ImageContent` MCP** + sauvegardé dans `charts/`. |
| `tv_smart_money` | Flux institutionnels (MCDX + Banker Fund Oscillator + CMF20/MFI14/OBV) sur OHLCV TradingView. |
| `tv_fibonacci` | Retracements (23.6 %–78.6 %) et extensions (127.2 %–200 %) Fibonacci universels (`1M`, `3M`, `6M`, `52W`, `ALL`). |

### 3. Screeners & Macro (1 POST côté serveur)
| Outil | Description |
| --- | --- |
| `tv_top_gainers` | Top hausses d'un exchange sur n'importe quel timeframe (1 POST serveur). |
| `tv_top_losers` | Top baisses d'un exchange (tri ascendant **avant** troncature). |
| `tv_bollinger_scan` | Détection de squeeze Bollinger (`(BB.upper - BB.lower) / SMA20 <= bbw_threshold`). |
| `tv_volume_breakout` | Breakouts de volume relatif (`relative_volume_10d_calc`) + variation de prix + filtre RSI optionnel. |
| `tv_stock_screener` | Screener mondial actions (67+ pays, `common`/`preferred`/`etf`/`reit`/`all`, exclusion OTC par défaut, filtre secteur & market cap). |
| `tv_custom_screener` | Accès libre complet à l'API Scanner TradingView (marché, colonnes, filtres `{left, operation, right}`, tri, pagination). |
| `tv_bulk_prices` | Quotes en lot jusqu'à 2 000 tickers via `/global/scan` avec liste explicite `not_found`. |
| `tv_market_snapshot` | Snapshot macro mondial en 1 POST (SPX, NDX, DJI, VIX, DXY, SPY, QQQ, BTC, ETH, SOL, Gold, Silver, Oil, EURUSD, USDJPY). |
| `tv_futures_overview` | Vue d'ensemble des contrats futures front-month par catégorie (`equity_index`, `energy`, `metals`, `agriculture`, `rates`, `forex`, `crypto_futures`). |
| `tv_futures_movers` | Top movers futures filtrés par volume minimum. |

### 4. Backtesting & Validation (sur OHLCV TradingView WebSocket)
| Outil | Description |
| --- | --- |
| `tv_backtest` | Backtest de 9 stratégies (`rsi`, `bollinger`, `macd`, `ema_cross`, `supertrend`, `donchian`, `rsi_pullback`, `keltner_breakout`, `triple_ema`), equity MTM barre-à-barre, Sharpe, Calmar, Max DD, commissions + slippage, benchmark Buy & Hold. |
| `tv_compare_strategies` | Classe les 9 stratégies face au Buy & Hold en un seul fetch OHLCV. |
| `tv_walk_forward` | Validation walk-forward out-of-sample multi-folds + score de robustesse anti-overfitting. |

### 5. Pine Script & Watchlists
| Outil | Description |
| --- | --- |
| `tv_pine_validate` | Compilation et validation officielle Pine Script v4/v5/v6 via `pine-facade.tradingview.com`. |
| `tv_pine_templates` | Gestion des templates locaux dans `pine-scripts/` (`list`, `read`, `save`, `validate`). |
| `tv_watchlists` | Gestion complète des watchlists de ton compte TradingView (`list`, `create`, `add_symbols`, `remove_symbols`, `delete`). |

### 6. Alertes, Comparateur, Scanner Watchlist, Dessins, Favoris & Obscura (v0.3–v0.4 — 100 % Rust)
| Outil | Description |
| --- | --- |
| `tv_full_chart_analysis` | **Outil maître** : MTF 5-TF + OHLCV WebSocket + swings/OLS/S&R ATR/trendlines/patterns/divergences RSI-MACD/bougies/Fibonacci + Smart Money + Trade Setup + prévisions Wall Street Obscura + **PNG 1920×1080 multi-panes annoté inline**. |
| `tv_compare_symbols` | Compare 2 à 6 symboles sur le même historique WebSocket : rendement %, volatilité, max DD, Sharpe, **matrice de corrélation Pearson** et **graphique comparatif PNG 1920×1080 inline**. |
| `tv_watchlist_scan` | Tableau de bord live en **1 seul POST** sur tes watchlists TradingView, tes favoris locaux ou un flag couleur, trié par variation/volume relatif/RSI/recommandation. |
| `tv_alerts` | Gestion d'alertes persistantes (`price_above`, `price_below`, `rsi_above`, `rsi_below`, `relative_volume_above`, `change_pct_above/below`) : `list`, `create`, `pause`, `resume`, `delete`. |
| `tv_alerts_check` | Évalue **toutes** les alertes armées en **1 seul POST** `/global/scan` et désarme automatiquement les alertes one-shot déclenchées. |
| `tv_draw` | Dessins persistants par symbole (`auto_sr`, `add_horizontal`, `add_zone`, `add_trendline`, `add_fib`, `add_position`, `list`, `remove`, `clear`), rendus automatiquement sur les graphiques. |
| `tv_favorites` | Gestion des favoris workspace : symboles favoris, flags couleurs (`red`/`blue`/`green`/`orange`/`purple`), timeframes favoris, indicateurs et presets visuels (`full`, `swing`, `scalping`, `clean` ou custom). |
| `tv_obscura_intel` | Extraction live TradingView Web via **Obscura `--stealth`** (anti-popups/pubs auto) : `forecast` (price targets & consensus Wall Street), `news` (titres filtrés propres), `ideas`, `financials`, `overview`. |
| `tv_browser_status` | État du moteur **Obscura** lazy (actif/arrêté, PID, uptime, idle, URL, auth). |
| `tv_browser_control` | Cycle de vie et navigation Obscura (`start`, `stop`, `restart`, `navigate`, `reload`). |
| `tv_browser_screenshot` | Capture PNG 1920×1080 via **Obscura** (symboles ou URLs `https://*.tradingview.com` uniquement, avec purge popups/pubs auto) retournée inline en `ImageContent`. |

### 7. Multi-Ticker Batch TA & Base PostgreSQL (`tradingview.tv.*`, v0.5)
| Outil | Description |
| --- | --- |
| `tv_batch_ta` | **Outil agent multi-tickers** : 5-TF MTF + Daily TA + Stock Score + Trade Setup sur jusqu'à **50 tickers en 1 seul POST** (`symbols[]` ou `source='favorites'|'tv_account'|'all'`), avec `save_to_db=true` et `auto_save_signals=true`. |
| `tv_db_analyses` | Persistance PostgreSQL (`tv.tv_analyses`) avec UPSERT dédupliqué par minute : `save`, `list`, `search`, `stats`. |
| `tv_db_signals` | Suivi des signaux de trading (`tv.tv_signals`) : `save`, `list`, `close`, et `mark_to_market` (P&L live & détection TP/SL en 1 POST sur tous les signaux ouverts, avec `auto_close` optionnel). |

### Ressources MCP
- `exchanges://list` — Liste de référence des exchanges supportés, timeframes valides et catégories futures.
- `pine://templates` — Catalogue des scripts Pine locaux.

---

## Structure du projet

```text
mcp-tradingview/
├── Cargo.toml             # Crate Rust 2024, litemcp 0.12.4, reqwest, tungstenite, png
├── README.md              # Documentation principale (ce fichier)
├── ROADMAP.md             # Feuille de route vers Obscura, UI complète & analyse graphique
├── .env.example           # Modèle de configuration (à copier en .env, chmod 600)
├── assets/coinlist/       # Index reverse des symboles par exchange (zéro I/O réseau)
├── pine-scripts/          # Templates Pine Script locaux (pilot-ta, pilot-overlay, pilot-auto-sr)
├── charts/                # PNG générés (rotation automatique des 50 plus récents)
└── src/
    ├── main.rs            # Point d'entrée CLI + serveur LiteMCP Streamable HTTP
    ├── config.rs          # Chargement .env & paramètres de résilience
    ├── error.rs           # Enveloppes d'erreur typées + hints d'auto-correction LLM
    ├── auth.rs            # Gestion session TradingView & cache JWT WebSocket
    ├── symbols.rs         # Normalisation marchés/exchanges/timeframes & alias
    ├── scanner.rs         # Client Scanner HTTP résilient (pacing, retry, cooldown, cache 2 niveaux)
    ├── websocket.rs       # Protocole WebSocket TradingView natif (~m~ framing + heartbeats)
    ├── ta.rs              # Indicateurs, MTF 1-POST, Fibonacci, S/R ATR, Smart Money
    ├── backtest.rs        # Moteur de backtest (9 stratégies) & walk-forward
    ├── chart_render.rs    # Rendu PNG dark-theme pur Rust (sans navigateur)
    ├── account.rs         # Compilateur Pine (pine-facade) + API REST Watchlists
    ├── alerts.rs          # Alertes persistantes & évaluation 1-POST
    ├── browser.rs         # Pilote Obscura 100 % Rust (stealth, anti-popup, allowlist TV)
    ├── cdp.rs             # Client CDP flat-session pur Rust
    ├── db.rs              # Pool PostgreSQL natif (tv_analyses & tv_signals)
    ├── drawings.rs        # Dessins techniques persistants par symbole
    ├── favorites.rs       # Favoris, flags couleur & presets visuels
    └── tools.rs           # Déclaration des 40 outils & 2 ressources MCP
```

---

## Configuration (`.env`)

Copier [`.env.example`](.env.example) vers `.env` avec des permissions restrictives (`chmod 600 .env`) :

```dotenv
# Serveur MCP
TV_MCP_HOST=127.0.0.1
TV_MCP_PORT=3145
TV_MCP_AUTH_TOKEN=<bearer_token_aleatoire_64_hex>
# Optionnel : par défaut le répertoire courant (les sous-dossiers charts/state/pine-scripts en découlent)
# TV_MCP_BASE_DIR=/path/to/mcp-tradingview
TV_MCP_HTTP_TIMEOUT_S=20
RUST_LOG=info,tradingview_mcp=info

# Base PostgreSQL (optionnelle, rôle dédié)
TV_DATABASE_URL=postgres://tv_mcp:<password>@127.0.0.1:5432/tradingview

# Authentification compte TradingView (optionnelle mais recommandée pour WS temps réel & watchlists)
TV_SESSION_ID=<cookie_sessionid>
TV_SESSION_ID_SIGN=<cookie_sessionid_sign>

# Navigateur Obscura (100 % Rust — https://github.com/h4ckf0r0day/obscura)
# OBSCURA_BIN=/usr/local/bin/obscura
# OBSCURA_STORAGE_DIR=/path/to/mcp-tradingview/obscura-profile
# OBSCURA_FONT_DIR=/usr/share/fonts
# TV_BROWSER_IDLE_TIMEOUT_S=300
```

### Installation d'Obscura (pré-requis Phase v0.2+)

```bash
# Binaire officiel Linux x86_64 (rendu + mode stealth, sans Chrome ni Node.js)
curl -LO https://github.com/h4ckf0r0day/obscura/releases/latest/download/obscura-x86_64-linux-stealth.tar.gz
tar xzf obscura-x86_64-linux-stealth.tar.gz
sudo install -m 755 obscura /usr/local/bin/obscura
sudo install -m 755 obscura-worker /usr/local/bin/obscura-worker
```

---

## Installation (Release binaire Windows / macOS / Linux ou compilation source)

### Depuis GitHub Releases (Windows, macOS Universal, Linux x86_64)

Des binaires autonomes (utilisés directement par la Boutique **MCP Control**) et des archives complètes sont publiés pour les 3 plateformes :

- **Linux (`x86_64`)** : `tradingview-mcp-linux-x86_64` ou `tradingview-mcp-v0.5.0-x86_64-unknown-linux-gnu.tar.gz`
- **macOS (Apple Silicon + Intel Universal)** : `tradingview-mcp-macos-universal` ou `tradingview-mcp-v0.5.0-universal-apple-darwin.tar.gz`
- **Windows (`x86_64`)** : `tradingview-mcp-windows-x86_64.exe` ou `tradingview-mcp-v0.5.0-x86_64-pc-windows-msvc.zip`

```bash
# Exemple Linux x86_64
curl -LO https://github.com/DeamonDev888/mcp-tradingview/releases/latest/download/tradingview-mcp-v0.5.0-x86_64-unknown-linux-gnu.tar.gz
tar xzf tradingview-mcp-v0.5.0-x86_64-unknown-linux-gnu.tar.gz
cd tradingview-mcp-v0.5.0-x86_64-unknown-linux-gnu
cp .env.example .env && chmod 600 .env
./tradingview-mcp
```

### Build, Tests & Déploiement depuis les sources

```bash
git clone https://github.com/DeamonDev888/mcp-tradingview.git
cd mcp-tradingview

# Tests unitaires + vérifications strictes
cargo test
cargo clippy --all-targets -- -D warnings

# Compilation release et installation système (optionnel)
cargo build --release
sudo install -m 755 target/release/tradingview-mcp /usr/local/bin/tradingview-mcp
sudo systemctl restart tradingview-mcp.service

# Vérification
sudo systemctl status tradingview-mcp.service
sudo journalctl -u tradingview-mcp.service -f
curl -s http://127.0.0.1:3145/health
```

### Test rapide MCP via `curl`

```bash
# Lister les 40 outils (avec Bearer token depuis .env)
set -a && source .env && set +a
curl -s -X POST http://127.0.0.1:3145/mcp \
  -H "Authorization: Bearer $TV_MCP_AUTH_TOKEN" \
  -H "Content-Type: application/json" \
  -d '{"jsonrpc":"2.0","id":1,"method":"tools/list","params":{}}' | jq '.result.tools | length'

# Analyse multi-timeframe (1W/1D/4h/1h/15m en 1 POST)
curl -s -X POST http://127.0.0.1:3145/mcp \
  -H "Authorization: Bearer $TV_MCP_AUTH_TOKEN" \
  -H "Content-Type: application/json" \
  -d '{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"tv_multi_timeframe","arguments":{"symbol":"NASDAQ:NVDA"}}}' | jq .
```

---

## Feuille de route

Voir [ROADMAP.md](ROADMAP.md) pour le plan détaillé d'évolution vers le pilotage complet du navigateur **Obscura**, la gestion intégrale de l'UI TradingView (anti-popups, dessins S/R/Fibo/patterns, favoris, Pine Editor, screenshots HD) et l'analyse graphique autonome.
