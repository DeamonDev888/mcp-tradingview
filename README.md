<p align="center">
  <img src="assets/logo.svg" alt="TradingView MCP Logo" width="110" height="110" />
</p>

<h1 align="center"><code>tradingview-mcp</code> — Serveur MCP Rust complet pour TradingView + Obscura</h1>

<p align="center">
  <strong>Le serveur MCP TradingView le plus complet du marché : 100 % Rust natif, 40 outils MCP, analyses illimitées sans clé API TradingView, dessins techniques par l'agent directement sur le graphique (PNG 1920×1080 inline) et intégration navigateur Obscura <code>--stealth</code>.</strong>
</p>

<p align="center">
  <img src="https://img.shields.io/badge/Rust-100%25_Native-F97316?logo=rust&logoColor=white" alt="100% Rust" />
  <img src="https://img.shields.io/badge/MCP_Tools-40_outils_+_2_ressources-2962FF" alt="40 MCP Tools" />
  <img src="https://img.shields.io/badge/TradingView_API_Key-Non_requise_(Illimit%C3%A9)-16A34A" alt="No API Key Required" />
  <a href="https://github.com/DeamonDev888/mcp-control/releases/latest">
    <img src="https://img.shields.io/badge/Boutique-MCP_Control_(1_clic)-0EA5E9" alt="Disponible dans la Boutique MCP Control" />
  </a>
  <img src="https://img.shields.io/badge/OS-Windows_%7C_macOS_Universal_%7C_Linux-334155" alt="Windows macOS Linux" />
  <img src="https://img.shields.io/badge/License-MIT_%7C_Apache--2.0-64748B" alt="MIT OR Apache-2.0" />
</p>

---

## Pourquoi `tradingview-mcp` est le meilleur MCP TradingView du marché

- **Analyses illimitées sans aucune clé API TradingView** : zéro abonnement API payant, zéro quota bloquant, zéro compte obligatoire. Dès le premier lancement, les **36 outils cœur pur Rust** (Scanner 1-POST, WebSocket OHLCV & Quotes avec pre/post-market, analyse multi-timeframe 5-TF, Smart Money, Fibonacci, Backtesting 9 stratégies + Walk-Forward, Compilateur Pine Script officiel, Dessins persistants et Rendu PNG 1920×1080) fonctionnent **en illimité** sans configuration.
- **L'agent dessine directement sur le vrai graphique TradingView.com pendant ses analyses** : grâce au pont WebSocket natif Rust (`src/ws_bridge.rs`) intégré pour **Obscura**, `tradingview-mcp` charge **le vrai site TradingView.com en mode sombre** (300 bougies live, axes nets, zéro Chrome/Electron) et trace directement sur les coordonnées prix/temps réelles du graphique vos **zones Support/Résistance ATR**, **lignes de tendance**, **retracements Fibonacci Golden Pocket** et **boîtes de position Long/Short (Entrée, Stop-Loss, TP1, TP2, R:R)** via `tv_draw` / `tv_chart_render` / `tv_full_chart_analysis` (avec fallback automatique sur le moteur PNG pur Rust `engine="native"` si Obscura n'est pas installé).
- **100 % Rust natif (`edition = 2024`, `#![forbid(unsafe_code)]`, `litemcp 0.12.4`)** : **~7 Mo RAM au repos**, **100–400 ms** par analyse, **zéro Chrome, zéro Chromium, zéro Electron, zéro Node.js, zéro Python**.
- **Navigateur [Obscura](https://github.com/h4ckf0r0day/obscura) 100 % Rust à la demande** : pour les données Web SSR TradingView (cibles de prix Wall Street, consensus analystes, news nettoyées, idées communauté, financiers), `tradingview-mcp` démarre Obscura en mode `--stealth` (~50 ms), supprime automatiquement les popups/pubs et le coupe après inactivité.
- **Guidage automatique des dépendances optionnelles** : si une dépendance optionnelle (Obscura, PostgreSQL, cookies de compte TradingView) n'est pas installée ou configurée, **le serveur ne plante jamais** — il démarre immédiatement et guide l'utilisateur et l'agent (au démarrage, dans `tv_auth_status` et dans chaque message d'erreur) avec le lien de téléchargement et la variable `.env` exacte.

---

## Aperçus réels — Vrai site TradingView.com dans Obscura 100 % Rust (1920×1080)

### 1. Vrai graphique TradingView `NASDAQ:AAPL` + dessins de l'agent (`tv_full_chart_analysis`)
> Capturé en direct depuis **TradingView.com** dans **Obscura 100 % Rust** (zéro Chrome, zéro Electron) avec zones de support ATR, canal haussier, Fibonacci Golden Pocket et boîte de position Short (`Entrée / SL / TP1 / TP2`) verrouillés sur les coordonnées prix/temps réelles du graphique.

![Vrai graphique TradingView NASDAQ:AAPL 1D dans Obscura avec dessins S/R, trendlines, Fibonacci et setup](assets/screenshots/aapl-full-analysis.png)

### 2. Vrai graphique TradingView `NASDAQ:NVDA` — Falling Wedge, Résistances ATR & Setup
> Détection automatique de figure, zones de résistance multi-touches, trendlines, Fibonacci et boîte de trade Short rendus en direct sur le vrai graphique TradingView.

![Vrai graphique TradingView NASDAQ:NVDA 1D dans Obscura avec zones de résistance ATR, trendlines, Fibonacci et setup](assets/screenshots/nvda-falling-wedge.png)

### 3. Vrai graphique TradingView Crypto `BINANCE:BTCUSDT` (Obscura 100 % Rust)
> Flux crypto Binance en direct sur TradingView.com avec zones de résistance, Fibonacci Golden Pocket, trendlines et plan de trade.

![Vrai graphique TradingView BINANCE:BTCUSDT 1D dans Obscura avec dessins techniques](assets/screenshots/btc-tradingview-obscura.png)

### 4. Comparateur multi-symboles parallèle (`tv_compare_symbols`)
> Performance normalisée en pourcentage sur historique WebSocket parallèle + matrice de corrélation Pearson, Sharpe et Drawdown max.

![Comparaison multi-symboles normalisée 1D](assets/screenshots/multi-symbol-compare.png)

---

## Vision & Architecture Hybride

`tradingview-mcp` repose sur une architecture en **2 couches complémentaires** dans un seul binaire natif :

```text
Client MCP (MCP Control / Antigravity / Claude / Codex / Cursor)
   │  POST http://127.0.0.1:3145/mcp (Streamable HTTP)
   ▼
┌──────────────────────────────────────────────────────────────────────┐
│                   tradingview-mcp (Rust / LiteMCP)                   │
│                                                                      │
│  ┌─────────────────────────────┐  ┌───────────────────────────────┐  │
│  │  COUCHE 1 — Natif Pur Rust  │  │  COUCHE 2 — Browser Obscura   │  │
│  │  (Toujours actif, ~7 Mo)    │  │  (Optionnel, lazy ~50 ms)     │  │
│  ├─────────────────────────────┤  ├───────────────────────────────┤  │
│  │ • Analyses illimitées sans  │  │ • h4ckf0r0day/obscura (Rust)  │  │
│  │   clé API TradingView       │  │ • Lazy start + auto-idle      │  │
│  │ • Scanner API (1-POST)      │  │ • --stealth + anti-popups     │  │
│  │ • WebSocket OHLCV & Quotes  │  │ • Objectifs Wall Street &     │  │
│  │ • TA, MTF 5-TF, Smart Money │  │   consensus analystes         │  │
│  │ • Dessins agent (tv_draw)   │  │ • News filtrées, idées,       │  │
│  │ • Rendu PNG 1920×1080 (<300 │  │   financiers & screenshots    │  │
│  │   ms) + Comparateur PNG     │  │ • Allowlist stricte           │  │
│  │ • Backtest & Walk-Forward   │  │   https://*.tradingview.com   │  │
│  │ • Compilateur Pine officiel │  │                               │  │
│  │ • Alertes 1-POST & Postgres │  │                               │  │
│  └─────────────────────────────┘  └───────────────────────────────┘  │
└──────────────────────────────────────────────────────────────────────┘
```

---

## Installation (1 clic MCP Control, Binaires Windows / macOS / Linux, ou Sources)

### Option 1 — Disponible dans la Boutique de **MCP Control** (Installation en 1 clic — Recommandé)

`tradingview-mcp` est disponible officiellement dans la **Boutique MCP** de **[MCP Control](https://github.com/DeamonDev888/mcp-control)** :

<p align="center">
  <img src="assets/screenshots/mcp-control-boutique-card.png" alt="Carte TradingView MCP dans la Boutique MCP Control" width="210" />
</p>

#### 1. Installer MCP Control (si vous ne l'avez pas encore)
Téléchargez la dernière version depuis **[MCP Control Releases](https://github.com/DeamonDev888/mcp-control/releases/latest)** (dépôt : [github.com/DeamonDev888/mcp-control](https://github.com/DeamonDev888/mcp-control)) :
- **Windows (`x86_64`)** : téléchargez et lancez l'installateur `mcp-control-desktop-windows-x86_64-setup.exe`
- **macOS (Apple Silicon + Intel Universal)** : téléchargez `mcp-control-desktop-macos-universal`
- **Linux (`x86_64`)** : téléchargez `mcp-control-desktop-linux-x86_64`

#### 2. Installer `TradingView MCP` depuis la Boutique
1. Ouvrez **MCP Control** et allez dans l'onglet **Boutique**.
2. Filtrez par la catégorie **Données** ou tapez **`TradingView`** dans la recherche.
3. Repérez la carte **TradingView MCP (Rust + Obscura)** (badge `rust`, logo bleu TradingView) et cliquez sur **Installer**.
4. Dans la fenêtre des 4 variables proposées (`TV_SESSION_ID`, `TV_SESSION_ID_SIGN`, `TV_DATABASE_URL`, `OBSCURA_BIN`) : **toutes sont 100 % optionnelles** — vous pouvez les laisser vides pour démarrer immédiatement avec des analyses illimitées sans clé API TradingView, ou les renseigner plus tard dans les paramètres du serveur.
5. **MCP Control** télécharge automatiquement le binaire natif correspondant à votre système (Windows / macOS Universal / Linux), vérifie son empreinte **SHA-256**, démarre le serveur sur `http://127.0.0.1:3145/mcp` et gère les mises à jour futures en 1 clic.

### Option 2 — Téléchargement depuis GitHub Releases (Windows, macOS Universal, Linux)

Des binaires autonomes et des archives complètes sont publiés pour les 3 systèmes sur **[Releases](https://github.com/DeamonDev888/mcp-tradingview/releases/latest)** :

| Plateforme | Binaire direct | Archive complète (binaire + assets + `.env.example`) |
| --- | --- | --- |
| **Windows (`x86_64`)** | `tradingview-mcp-windows-x86_64.exe` | `tradingview-mcp-v0.6.1-x86_64-pc-windows-msvc.zip` |
| **macOS (Apple Silicon + Intel Universal)** | `tradingview-mcp-macos-universal` | `tradingview-mcp-v0.6.1-universal-apple-darwin.tar.gz` |
| **Linux (`x86_64`)** | `tradingview-mcp-linux-x86_64` | `tradingview-mcp-v0.6.1-x86_64-unknown-linux-gnu.tar.gz` |

```bash
# Exemple Linux x86_64
curl -LO https://github.com/DeamonDev888/mcp-tradingview/releases/latest/download/tradingview-mcp-v0.6.1-x86_64-unknown-linux-gnu.tar.gz
tar xzf tradingview-mcp-v0.6.1-x86_64-unknown-linux-gnu.tar.gz
cd tradingview-mcp-v0.6.1-x86_64-unknown-linux-gnu
cp .env.example .env && chmod 600 .env
./tradingview-mcp
```

### Option 3 — Compilation depuis les sources (Rust 1.85+)

```bash
git clone https://github.com/DeamonDev888/mcp-tradingview.git
cd mcp-tradingview

cargo test --locked
cargo clippy --locked --all-targets -- -D warnings
cargo build --release --locked
./target/release/tradingview-mcp
```

---

## Dépendances optionnelles & guidage automatique du serveur

**Aucune dépendance externe n'est obligatoire pour démarrer.** Si une dépendance optionnelle manque, `tradingview-mcp` continue de fonctionner et guide l'utilisateur (logs au démarrage, sortie de `tv_auth_status`, et champ `hint` structuré de l'outil appelé) :

| Composant | Statut | Utilité | Comment l'activer (si souhaité) |
| --- | --- | --- | --- |
| **Moteur cœur Rust** | **Inclus (0 config)** | **36/40 outils** : analyses illimitées sans clé API TV, dessins `tv_draw`, graphiques PNG 1920×1080, screeners, WS OHLCV/Quotes, Backtest, Pine Compiler, alertes & favoris | Fonctionne immédiatement au lancement |
| **[Obscura](https://github.com/h4ckf0r0day/obscura/releases)** | Optionnel | 4 outils (`tv_obscura_intel`, `tv_browser_*`) : cibles Wall Street, consensus analystes, news, idées, captures web | Placer `obscura` (+ `obscura-worker`) dans `PATH` ou définir `OBSCURA_BIN` dans `.env` |
| **[PostgreSQL](https://www.postgresql.org/download/)** | Optionnel | 2 outils (`tv_db_analyses`, `tv_db_signals`) : historique d'analyses & suivi P&L Mark-to-Market | Définir `TV_DATABASE_URL=postgres://<user>:<pass>@127.0.0.1:5432/tradingview` dans `.env` |
| **Cookies compte TradingView** | Optionnel | Watchlists privées (`tv_watchlists`) & flux temps réel liés à votre abonnement TV | Définir `TV_SESSION_ID` et `TV_SESSION_ID_SIGN` dans `.env` (jamais journalisés ni exposés) |

---

## Skill Agent IA incluse (`.agents/skills/tradingview-mcp/`)

Le dépôt inclut une **skill complète prête à l'emploi** pour vos agents IA (Antigravity, Claude Code, Codex, Cursor, MCP Control) :

- [`.agents/skills/tradingview-mcp/SKILL.md`](.agents/skills/tradingview-mcp/SKILL.md) — Workflows recommandés (analyse graphique + dessins automatiques, routine batch multi-tickers, backtest walk-forward anti-overfitting, règles de sécurité et diagnostic).
- [`.agents/skills/tradingview-mcp/references/tools.md`](.agents/skills/tradingview-mcp/references/tools.md) — Signatures exactes des **40 outils** et **2 ressources MCP**.
- [`.agents/skills/tradingview-mcp/scripts/tv_mcp_call.py`](.agents/skills/tradingview-mcp/scripts/tv_mcp_call.py) — Helper Python zéro-dépendance pour appeler le serveur en CLI (`--health`, `--list`, appels d'outils).

Pour installer la skill dans un autre projet ou dans votre répertoire global d'agent, copiez simplement le dossier `.agents/skills/tradingview-mcp/`.

---

## Catalogue des 40 outils MCP (v0.6.1)

### 1. Compte, Diagnostic, Recherche & Données Live (WebSocket `wss://data.tradingview.com`)
| Outil | Description |
| --- | --- |
| `tv_auth_status` | Vérifie l'état d'authentification TradingView, la santé du token WS et le **statut + guide d'installation des dépendances optionnelles** (Obscura, PostgreSQL, cookies TV). Ne divulgue jamais de secret. |
| `tv_symbol_search` | Recherche sur tous les marchés TradingView pour obtenir le ticker canonique `EXCHANGE:SYMBOL`. |
| `tv_quote` | Quotes temps réel via WebSocket : prix, variation, bid/ask, volume, statut de session et **extended hours (pre/post-market)**. |
| `tv_ohlcv` | Chandeliers OHLCV historiques et live (jusqu'à 5 000 barres) sur tout symbole et timeframe (`1m` à `1M`). |

### 2. Analyse Technique, Dessins par l'Agent & Rendu Graphique 1920×1080
| Outil | Description |
| --- | --- |
| `tv_full_chart_analysis` | **Outil maître** : MTF 5-TF + OHLCV WebSocket + swings/OLS/S&R ATR/trendlines/patterns/divergences RSI-MACD/bougies/Fibonacci + Smart Money + Trade Setup + dessins persistés + prévisions Wall Street Obscura (optionnel) + **PNG 1920×1080 multi-panes annoté inline**. |
| `tv_draw` | **Dessins directs sur le graphique par l'agent** (`auto_sr`, `add_horizontal`, `add_zone`, `add_trendline`, `add_fib`, `add_position` Entrée/SL/TP1/TP2, `list`, `remove`, `clear`), persistés par symbole et rendus automatiquement sur chaque PNG. |
| `tv_chart_render` | Rend un graphique chandeliers PNG dark-theme (1920×1080 multi-panes : EMA 9/21/50/200, BB, S/R auto, trendlines, Fibo, Volume, RSI, MACD + tous les dessins de l'agent) retourné **inline en `ImageContent` MCP**. |
| `tv_compare_symbols` | Compare 2 à 6 symboles sur le même historique WebSocket : rendement %, volatilité, max DD, Sharpe, **matrice de corrélation Pearson** et **graphique comparatif PNG 1920×1080 inline**. |
| `tv_symbol_analysis` | Analyse technique complète en **1 seul POST** (RSI, MACD, EMA/SMA, BB, ATR, VWAP, Stoch, ADX, Pivots, volume relatif, stock score, trade setup). |
| `tv_multi_timeframe` | Alignement **5 timeframes en 1 seul POST** (`1W`, `1D`, `4h`, `1h`, `15m`) retournant `final_verdict` (`LONG` \| `SHORT` \| `HOLD`) et `confidence_hint`. |
| `tv_chart_analyze` | Analyse structurelle sur OHLCV WebSocket : indicateurs complets, swings fractals 5 barres, régression linéaire OLS (pente + R²), niveaux S/R clustérisés ATR, divergences RSI/MACD et 10 motifs de chandeliers. |
| `tv_smart_money` | Flux institutionnels (MCDX + Banker Fund Oscillator + CMF20/MFI14/OBV) sur OHLCV TradingView. |
| `tv_fibonacci` | Retracements (23.6 %–78.6 %) et extensions (127.2 %–200 %) Fibonacci universels (`1M`, `3M`, `6M`, `52W`, `ALL`). |

### 3. Screeners & Macro (1 POST côté serveur)
| Outil | Description |
| --- | --- |
| `tv_top_gainers` | Top hausses d'un exchange sur n'importe quel timeframe (1 POST serveur). |
| `tv_top_losers` | Top baisses d'un exchange (tri ascendant avant troncature). |
| `tv_bollinger_scan` | Détection de Bollinger Squeeze (`(BB.upper - BB.lower) / SMA20 <= bbw_threshold`). |
| `tv_volume_breakout` | Breakouts de volume relatif (`relative_volume_10d_calc`) + variation de prix + filtre RSI optionnel. |
| `tv_stock_screener` | Screener mondial actions (67+ pays, `common`/`preferred`/`etf`/`reit`/`all`, exclusion OTC par défaut, filtre secteur & market cap). |
| `tv_custom_screener` | Accès libre complet à l'API Scanner TradingView (marché, colonnes, filtres `{left, operation, right}`, tri, pagination). |
| `tv_bulk_prices` | Quotes en lot jusqu'à **2 000 tickers** en 1 POST via `/global/scan` avec liste explicite `not_found`. |
| `tv_market_snapshot` | Snapshot macro mondial en 1 POST (SPX, NDX, DJI, VIX, DXY, SPY, QQQ, BTC, ETH, SOL, Gold, Silver, Oil, EURUSD, USDJPY). |
| `tv_futures_overview` | Vue d'ensemble des contrats futures front-month par catégorie (`equity_index`, `energy`, `metals`, `agriculture`, `rates`, `forex`, `crypto_futures`). |
| `tv_futures_movers` | Top movers futures filtrés par volume minimum. |

### 4. Backtesting & Validation (sur OHLCV TradingView WebSocket)
| Outil | Description |
| --- | --- |
| `tv_backtest` | Backtest de 9 stratégies (`rsi`, `bollinger`, `macd`, `ema_cross`, `supertrend`, `donchian`, `rsi_pullback`, `keltner_breakout`, `triple_ema`), equity MTM barre-à-barre, Sharpe, Calmar, Max DD, commissions + slippage, benchmark Buy & Hold. |
| `tv_compare_strategies` | Classe les 9 stratégies face au Buy & Hold en un seul fetch OHLCV. |
| `tv_walk_forward` | Validation walk-forward out-of-sample multi-folds + score de robustesse anti-overfitting. |

### 5. Pine Script, Watchlists, Alertes & Favoris
| Outil | Description |
| --- | --- |
| `tv_pine_validate` | Compilation et validation officielle Pine Script v4/v5/v6 via `pine-facade.tradingview.com`. |
| `tv_pine_templates` | Gestion des templates locaux dans `pine-scripts/` (`list`, `read`, `save`, `validate`). |
| `tv_watchlists` | Gestion complète des watchlists de votre compte TradingView (`list`, `create`, `add_symbols`, `remove_symbols`, `delete`). |
| `tv_watchlist_scan` | Tableau de bord live en **1 seul POST** sur vos watchlists TradingView, vos favoris locaux ou un flag couleur. |
| `tv_alerts` | Gestion d'alertes persistantes (`price_above/below`, `rsi_above/below`, `relative_volume_above`, `change_pct_above/below`). |
| `tv_alerts_check` | Évalue **toutes** les alertes armées en **1 seul POST** `/global/scan` et désarme automatiquement les alertes one-shot déclenchées. |
| `tv_favorites` | Gestion des favoris workspace : symboles, drapeaux couleur, timeframes, indicateurs et presets visuels (`full`, `swing`, `scalping`, `clean` ou custom). |

### 6. Intelligence Web & Navigateur Obscura 100 % Rust (optionnel)
| Outil | Description |
| --- | --- |
| `tv_obscura_intel` | Extraction live TradingView Web via **Obscura `--stealth`** (anti-popups/pubs auto) : `forecast` (price targets & consensus Wall Street), `news`, `ideas`, `financials`, `overview`. |
| `tv_browser_status` | État du moteur **Obscura** lazy (installé/manquant avec guide, actif/arrêté, PID, uptime, idle, URL). |
| `tv_browser_control` | Cycle de vie et navigation Obscura (`start`, `stop`, `restart`, `navigate`, `reload`). |
| `tv_browser_screenshot` | Capture PNG 1920×1080 via **Obscura** (allowlist stricte `https://*.tradingview.com` uniquement) retournée inline en `ImageContent`. |

### 7. Multi-Ticker Batch TA & Base PostgreSQL (optionnel)
| Outil | Description |
| --- | --- |
| `tv_batch_ta` | **Outil agent multi-tickers** : 5-TF MTF + Daily TA + Stock Score + Trade Setup sur jusqu'à **50 tickers en 1 seul POST (< 250 ms)**, avec persistance PostgreSQL optionnelle (`save_to_db`, `auto_save_signals`). |
| `tv_db_analyses` | Persistance PostgreSQL (`tv.tv_analyses`) avec UPSERT dédupliqué par minute : `save`, `list`, `search`, `stats`. |
| `tv_db_signals` | Suivi des signaux de trading (`tv.tv_signals`) : `save`, `list`, `close`, et `mark_to_market` live 1-POST. |

### Ressources MCP
- `exchanges://list` — Liste de référence des exchanges supportés, timeframes valides et catégories futures.
- `pine://templates` — Catalogue des scripts Pine locaux.

---

## Configuration (`.env`)

Copier [`.env.example`](.env.example) vers `.env` (`chmod 600 .env`) — **toutes les clés sont optionnelles** :

```dotenv
# Serveur MCP
TV_MCP_HOST=127.0.0.1
TV_MCP_PORT=3145
# Optionnel : protège /mcp par Bearer token (/health reste ouvert)
# TV_MCP_AUTH_TOKEN=<bearer_token_aleatoire_64_hex>
# Optionnel : par défaut le répertoire courant
# TV_MCP_BASE_DIR=/path/to/mcp-tradingview
TV_MCP_HTTP_TIMEOUT_S=20
RUST_LOG=info,tradingview_mcp=info

# Optionnel : PostgreSQL (tv.tv_analyses & tv.tv_signals)
# TV_DATABASE_URL=postgres://tv_mcp:<password>@127.0.0.1:5432/tradingview

# Optionnel : Session compte TradingView (watchlists privées & flux compte)
# TV_SESSION_ID=<cookie_sessionid>
# TV_SESSION_ID_SIGN=<cookie_sessionid_sign>

# Optionnel : Navigateur Obscura 100 % Rust (https://github.com/h4ckf0r0day/obscura/releases)
# OBSCURA_BIN=/usr/local/bin/obscura
# OBSCURA_STORAGE_DIR=/path/to/mcp-tradingview/obscura-profile
# OBSCURA_FONT_DIR=/usr/share/fonts
# TV_BROWSER_IDLE_TIMEOUT_S=300
```

### Test rapide MCP via `curl`

```bash
# Healthcheck
curl -s http://127.0.0.1:3145/health

# Vérifier l'état + dépendances optionnelles
curl -s -X POST http://127.0.0.1:3145/mcp \
  -H "Content-Type: application/json" \
  -d '{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"tv_auth_status","arguments":{}}}' | jq .

# Analyse complète avec dessins automatiques + PNG 1920x1080 inline
curl -s -X POST http://127.0.0.1:3145/mcp \
  -H "Content-Type: application/json" \
  -d '{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"tv_full_chart_analysis","arguments":{"symbol":"NASDAQ:NVDA","timeframe":"1D","persist_drawings":true}}}' | jq '.result.content[0].text | fromjson | {symbol, mtf: .mtf.final_verdict, chart_path}'
```

---

## Feuille de route & Licence

- Feuille de route complète : [ROADMAP.md](ROADMAP.md)
- Double licence : [MIT](LICENSE-MIT) ou [Apache-2.0](LICENSE-APACHE)
