# Roadmap — `tradingview-mcp` (Rust + Obscura)

Objectif final : faire de **`tradingview-mcp`** l'unique serveur MCP Rust capable d'exploiter **100 % de TradingView**, combinant :
1. La vitesse et la fiabilité du **moteur natif Rust** (Scanner, WebSocket, TA, Backtest, Pine Compiler, Watchlists REST).
2. Le **pilotage complet et autonome du navigateur Obscura** (lancé uniquement au besoin) pour contrôler l'intégralité de l'interface TradingView : suppression des popups/pubs, navigation SPA, dessins natifs sur le graphique (supports, résistances, trendlines, Fibonacci, patterns), gestion complète des favoris et layouts, Pine Editor, screenshots HD du vrai chart et **analyse graphique complète de bout en bout**.

---

## Principes directeurs (leçons tirées des anciens projets)

Pour ne jamais reproduire les faiblesses de l'ancien `tradingview-pilot` (TypeScript/Electron) :
- **Stack 100 % Rust de bout en bout** : `tradingview-mcp` + **[Obscura](https://github.com/h4ckf0r0day/obscura)** (navigateur headless Rust + V8 + moteur de rendu/Canvas/SVG + `--stealth`, **zéro Electron, zéro Chromium, zéro Node.js, zéro Puppeteer**), reliés par un client **CDP natif Rust** (`tungstenite` sur `ws://127.0.0.1:<port>/devtools/browser`).
- **Browser Obscura à la demande (Lazy + Auto-Idle)** : `obscura serve` ne tourne pas en permanence ; il est lancé au premier appel UI avec `--port 0 --ready-file <path> --stealth --storage-dir <dir> --worker-max-rss <MB>` (zéro collision de port, zéro `sleep` d'attente au boot, plafond RAM natif Linux) et s'éteint proprement après inactivité (`OBSCURA_IDLE_TIMEOUT_S`) pour retomber à ~7 Mo RAM.
- **Zéro coordonnée pixel codée en dur** : utiliser les APIs internes TradingView (`_exposed_chartWidgetCollection`, `_lineToolsSynchronizer`) et les attributs sémantiques stables (`data-name`, `aria-label`, `role`), jamais de coordonnées `(x, y)` ni de classes CSS hashées ou de libellés dépendants de la langue.
- **Attentes événementielles (polling borné)** : zéro `sleep()` arbitraire ; chaque action attend la condition réelle (barres chargées, popup disparue, dessin appliqué, compilation terminée).
- **Sérialisation stricte** : un mutex dédié aux opérations UI Obscura garantit que deux appels MCP simultanés ne se marchent jamais dessus.

---

## Phase 0 — v0.1.0 : Socle Natif Pur Rust *(TERMINÉ ✅)*

- [x] Serveur MCP Streamable HTTP Rust (`litemcp 0.12.4`, `127.0.0.1:3145`, `/health`, systemd durci).
- [x] Authentification TradingView par cookies (`TV_SESSION_ID` / `TV_SESSION_ID_SIGN`) avec cache JWT WebSocket.
- [x] Client Scanner HTTP résilient (concurrence bornée, pacing, retry jitter, cooldown, cache frais/stale, Symbol Search v3).
- [x] Client WebSocket TradingView natif (`tv_ohlcv` jusqu'à 5 000 barres, `tv_quote` avec bid/ask & extended hours).
- [x] TA complète 1-POST (`tv_symbol_analysis`), alignement 5 TF en 1 POST (`tv_multi_timeframe` + `MTF_VERDICT_MAP`), Smart Money (`tv_smart_money`), Fibonacci universel (`tv_fibonacci`), structure bar-level avec S/R calibrés sur l'ATR (`tv_chart_analyze`).
- [x] Moteur de backtest & walk-forward (9 stratégies) sur OHLCV TradingView WebSocket.
- [x] Rendu PNG dark-theme natif (`tv_chart_render`, inline `ImageContent` MCP).
- [x] Compilateur Pine Script officiel (`tv_pine_validate` via `pine-facade`), templates locaux (`tv_pine_templates`) et Watchlists REST (`tv_watchlists`).

---

## Phase 1 — v0.2.0 : Intégration Browser Obscura & Chrome Headless + CDP Natif Rust *(TERMINÉ ✅)*

**Objectif** : installer Obscura, valider la compatibilité réelle sur TradingView Web, et intégrer un moteur CDP natif Rust à démarrage lazy + arrêt automatique après inactivité.

### Résultats du benchmark de compatibilité TradingView Web (13 déc. 2026)
- **Obscura `0.2.9` (`-stealth`)** : installé dans `/usr/local/bin/obscura` + `/usr/local/bin/obscura-worker`. Démarrage en **50 ms**, auth cookies OK, mais `main_chart.js` bloquait sur `DOMMatrix.scaleSelf` absent ; avec notre polyfill automatique (`OBSCURA_DOM_MATRIX_POLYFILL`), TradingView s'hydrate (`_exposed_chartWidgetCollection` + `setSymbol` actifs, barre d'outils rendue), **mais** la zone graphique centrale reste en attente (`canvases: 0`, `_lineToolsSynchronizer` absent) sur Obscura `0.2.9`.
- **Google Chrome Headless (`--headless=new`, `/opt/google/chrome/chrome`)** : démarrage en **260 ms**, `auth: true`, **7/7 canvas rendus**, **300 barres chargées**, **`_lineToolsSynchronizer` actif**, screenshot 1920×1080 dark-mode impeccable — zéro Xvfb, zéro Electron.
- **Décision d'architecture** : client **CDP natif Rust agnostique** (`src/cdp.rs` + `src/browser.rs`) supportant les **deux backends** (`TV_BROWSER_BACKEND=chrome|obscura`, `chrome` par défaut pour les charts/dessins TradingView complets, `obscura` sélectionnable par paramètre ou config dès qu'Obscura complètera le rendu Canvas TradingView).

### Livrables implémentés (`src/cdp.rs`, `src/browser.rs`)
- [x] **Obscura `0.2.9` (`-stealth`)** installé (`/usr/local/bin/obscura` + `obscura-worker`) avec polyfill `DOMMatrix` automatique.
- [x] **Gestionnaire de cycle de vie lazy (`BrowserManager`)** : démarrage à la demande (`--port 0` / `--ready-file` / `DevToolsActivePort`, zéro collision de port), injection automatique des cookies d'auth + thème sombre, thread de nettoyage automatique après inactivité (`TV_BROWSER_IDLE_TIMEOUT_S=300` → retour à ~7 Mo RAM), arrêt propre sur `SIGTERM`/`SIGINT`.
- [x] **Client CDP flat-session pur Rust** (`src/cdp.rs`) : `Target.createTarget`, `Target.attachToTarget(flatten: true)`, garde viewport `1920×1080`, `Network.setCookie`, `Page.addScriptToEvaluateOnNewDocument`, `Runtime.evaluate`, `Page.captureScreenshot`.
- [x] **Navigation SPA instantanée** via `_exposed_chartWidgetCollection` (`setSymbol` + `setResolution` + attente événementielle des barres) + premier nettoyeur CSS/DOM de popups.
- [x] **3 nouveaux outils MCP** (total **29 outils**) : `tv_browser_status`, `tv_browser_control` (`start|stop|restart|navigate|reload`), `tv_browser_screenshot` (PNG HD inline `ImageContent`).

---

## Phase 2 — v0.3.0 : Contrôle Total de l'UI, Anti-Popups & Screenshots HD

**Objectif** : garantir une interface TradingView **toujours propre**, manipulable intégralement par le MCP, et produire des screenshots impeccables du vrai graphique TradingView.

### Livrables techniques (`src/ui.rs`)
- [ ] **Moteur Anti-Popups & Hygiène UI permanent (double couche : Réseau + DOM)** :
  - **Couche réseau (Obscura `--stealth` + interception CDP `Fetch`/`Network`)** : blocage natif des trackers, régies publicitaires et endpoints promo/bannières TradingView *avant même* qu'ils n'atteignent le DOM.
  - **Couche DOM** : détection et fermeture automatique de toutes les nuisances TradingView restantes :
    - Modales promotionnelles (essais Pro/Plus/Premium, soldes, nouveautés).
    - Bandeaux cookies, popups `"Got it"` / `"Compris"` / `"OK"`, toasts de notification.
    - Iframes publicitaires et overlays bloquants.
    - Popups de session concurrente ("TradingView is open in another window") avec reconnexion automatique propre.
  - Injection d'un `MutationObserver` léger + feuille CSS dédiée (réversible) empêchant toute réapparition pendant une session ou capture.
- [ ] **Gestion complète de l'interface TradingView** :
  - **Panneaux** : ouvrir/fermer/basculer la barre latérale droite (Watchlist, Alertes, Object Tree, Data Window) et le panneau inférieur (Pine Editor, Strategy Tester, Trading Panel).
  - **Cadrage & Affichage du chart** :
    - Zoom précis par nombre de barres visibles cible (ex. 120 barres) via `Input.dispatchMouseEvent` (`mouseWheel`) calibré.
    - Auto-scale (`Alt+R` + recalage axe des prix), bascule échelle `regular` / `log` / `percentage`.
    - Type de graphique : `candles`, `hollow_candles`, `heikin_ashi`, `line`, `area`, `bars`.
    - Bascule heures étendues (`ETH` / `RTH`) et thème (`dark` / `light`).
  - **Indicateurs & Comparaisons sur le graphique** :
    - Lister (`allStudies`), ajouter un indicateur natif ou communautaire, modifier ses paramètres, masquer/afficher, supprimer par ID ou tout effacer (`removeAllStudies`).
    - Superposer un symbole de comparaison (`addCompareAsOverlay`).
  - **Layouts** : lister les layouts cloud du compte, charger un layout, sauvegarder le layout courant (`Ctrl+S`).
- [ ] **Pipeline Screenshot HD du vrai graphique TradingView** :
  - Séquence atomique : *anti-popup* → *repli des panneaux demandés* → *zoom & auto-scale* → *attente stabilisation rendu* → `Page.captureScreenshot` (PNG 1920×1080 ou crop zone graphique seule) → *restauration de l'état UI* → retour **inline `ImageContent`** + sauvegarde disque.

### Nouveaux outils MCP prévus
- `tv_ui_clean` — Purge immédiate de tous les popups, pubs, modales et panneaux parasites.
- `tv_ui_control` — Contrôle complet de l'UI (panneaux, zoom/barres visibles, auto-scale, log-scale, style de bougies, layouts, indicateurs, comparaison).
- `tv_ui_screenshot` — Capture haute fidélité du vrai graphique TradingView dans Obscura (plein écran ou zone chart, avec ou sans panneaux).

---

## Phase 3 — v0.4.0 : Moteur de Dessin Graphique Complet (Supports, Résistances, Fibo, Patterns)

**Objectif** : dessiner directement sur le graphique TradingView avec précision mathématique `(timestamp, price)`, sans jamais cliquer au hasard sur l'écran.

### Livrables techniques (`src/drawings.rs`)
- [ ] **API interne `_lineToolsSynchronizer` (`getDTO` / `applyDTO`)** :
  - Chaque objet tracé par le MCP porte un identifiant/métadonnée identifiable pour permettre édition et suppression sélective sans détruire les dessins manuels de l'utilisateur.
  - Précision exacte sur les coordonnées temps/prix (compatible échelle linéaire **et** logarithmique, quel que soit le prix de l'actif).
- [ ] **Bibliothèque complète d'objets graphiques** :
  - **Supports & Résistances** : lignes horizontales (`LineToolHorizontalLine`), rayons horizontaux (`LineToolHorzRay`), **zones de S/R** (`LineToolRectangle` translucides vert/rouge avec texte).
  - **Lignes de tendance & Canaux** : trendlines (`LineToolTrendLine`), rayons, lignes étendues, canaux parallèles (`LineToolParallelChannel`).
  - **Fibonacci** : retracement (`LineToolFibRetracement`) et extension (`LineToolTrendBasedFibExtension`) ancrés entre deux points `(time, price)`.
  - **Patterns chartistes** : tracé multi-segments automatique (triangles symétrique/ascendant/descendant, canaux, rectangles/ranges, double top/bottom, ETE / ETE inversée, drapeaux/fanions).
  - **Setups de trade & Annotations** : outils **Long Position / Short Position** (entrée, SL, TP, affichage R:R natif TradingView), flèches, callouts textuels, lignes verticales (annonces/earnings).
- [ ] **Gestion de l'arbre d'objets (Object Tree)** :
  - Lister tous les dessins présents sur le chart (ID, type, prix/dates, visibilité, verrouillage).
  - Modifier, verrouiller, masquer, supprimer par ID, supprimer uniquement les dessins du MCP, ou tout effacer (`removeAllDrawingTools`).

### Nouveaux outils MCP prévus
- `tv_draw_sr` — Trace automatiquement (via `tv_chart_analyze`) ou manuellement des supports, résistances et zones S/R sur le graphique TradingView.
- `tv_draw_shape` — Primitives unitaires : `trendline`, `channel`, `horizontal`, `zone`, `fib_retracement`, `fib_extension`, `long_position`, `short_position`, `text_note`, `vline`.
- `tv_draw_pattern` — Trace un pattern chartiste multi-points détecté ou spécifié.
- `tv_draw_manage` — `list` | `remove(id)` | `clear_mcp` | `clear_all` | `lock` | `hide`.

---

## Phase 4 — v0.5.0 : Gestion Complète des Favoris & Watchlists (REST + UI)

**Objectif** : maîtriser **tous** les favoris de l'utilisateur sur TradingView, pas seulement les watchlists REST.

### Livrables techniques (`src/favorites.rs`)
- [ ] **Watchlists avancées (REST + synchronisation UI)** :
  - CRUD complet + sélection de la watchlist active dans Obscura, réorganisation de l'ordre des symboles, sections/séparateurs (`###SECTION`), import/export en lot.
  - Gestion des **listes colorées (Flags)** : rouge, bleu, vert, orange, violet, rose, cyan (ajouter/retirer/filtrer par couleur).
- [ ] **Favoris de l'espace de travail TradingView** :
  - **Timeframes favoris** : lire, ajouter ou retirer des timeframes dans la barre rapide (ex. `1m`, `5m`, `15m`, `1h`, `4h`, `1D`, `1W`).
  - **Indicateurs favoris** : marquer/démarquer en favori et appliquer en un appel depuis les favoris.
  - **Outils de dessin favoris** : gérer la barre flottante des outils favoris.
  - **Templates d'indicateurs** : charger, sauvegarder et appliquer des templates complets (ex. *Swing Clean*, *Scalping VWAP*, *Macro*).

### Nouveaux outils MCP prévus
- `tv_favorites` — Gestion unifiée des favoris (`watchlists`, `flags`, `timeframes`, `indicators`, `templates`, `layouts`) avec actions `list` | `add` | `remove` | `apply`.

---

## Phase 5 — v0.6.0 : Pine Editor & Strategy Tester dans Obscura

**Objectif** : coder, valider, injecter, exécuter et lire les résultats de n'importe quel script Pine v5/v6 sur le vrai moteur TradingView.

### Livrables techniques (`src/pine_ui.rs`)
- [ ] **Workflow sécurisé 2 étapes** : pré-compilation instantanée via `tv_pine_validate` (`pine-facade`) avant toute ouverture du Pine Editor (zéro perte de temps sur erreur de syntaxe).
- [ ] **Pilotage fiable de Monaco Editor** : lecture directe via `.monaco-editor.pine-editor-monaco textarea`, remplacement atomique sans bug d'auto-indentation, sauvegarde, `"Add to chart"` / `"Update on chart"`, capture exacte des erreurs/warnings du compilateur UI.
- [ ] **Extraction du Strategy Tester** : lecture structurée des onglets *Overview*, *Performance Summary* et *List of Trades* d'une stratégie Pine exécutée sur TradingView (Net Profit, Max DD, Profit Factor, Sharpe, Sortino, trades).

### Nouveaux outils MCP prévus
- `tv_pine_editor` — `read` | `inject` | `compile` | `apply_to_chart` | `update_on_chart` | `close`.
- `tv_strategy_tester` — Extrait le rapport complet du Strategy Tester TradingView après exécution d'une stratégie Pine.

---

## Phase 6 — v1.0.0 : Analyse Graphique Complète Autonome & Alertes

**Objectif** : un agent peut demander une **analyse graphique professionnelle complète** sur n'importe quel actif et obtenir en un appel : l'analyse chiffrée multi-timeframe, les dessins propres posés sur le vrai graphique TradingView, et le screenshot HD annoté.

### Livrables techniques (`src/analyst.rs`, `src/alerts.rs`)
- [ ] **Orchestrateur `tv_full_chart_analysis`** :
  1. Collecte rapide Couche 1 : MTF (`1W/1D/4h/1h/15m`), OHLCV WebSocket, swings fractals, régression OLS, niveaux S/R pondérés par ATR, retracement Fibonacci, Smart Money et détection automatique de figures chartistes (breakout, range, tendance, divergence RSI/MACD).
  2. Mise en scène Couche 2 (Obscura) : ouvre le symbole et le timeframe cible, purge popups/pubs, charge le template d'indicateurs demandé, nettoie les anciens dessins MCP.
  3. Annotation intelligente : trace automatiquement sur le graphique TradingView les supports/résistances majeurs, la ligne de tendance ou le canal dominant, les niveaux Fibonacci clés et (si un setup valide existe) l'outil **Long/Short Position** (Entry / SL / TP1 / TP2).
  4. Capture & Livraison : capture le screenshot HD propre du chart annoté et retourne en une seule réponse MCP :
     - **JSON structuré** : biais MTF, verdict (`LONG`/`SHORT`/`HOLD`), confiance, niveaux clés, invalidation, scénario R:R, synthèse structurée.
     - **`ImageContent` inline** : le vrai graphique TradingView annoté, immédiatement exploitable par l'utilisateur, un modèle vision ou un bot (ex. Discord).
- [ ] **Alertes TradingView (`tv_alerts`)** : lister, créer (prix, croisement, condition d'indicateur, webhook), mettre en pause, réactiver et supprimer les alertes du compte.
- [ ] **Bar Replay (`tv_replay`)** : pilotage du mode Replay pour revoir une séance barre par barre.
- [ ] **Durcissement v1.0** :
  - Suite de tests end-to-end automatisés (Couche 1 + Obscura CDP).
  - Watchdog interne mémoire/CPU pour Obscura + métriques de latence par outil.
  - Mode `dry_run` sur les actions destructrices (suppression watchlist, suppression alerte, effacement de tous les dessins).

---

## Récapitulatif des jalons

| Version | Jalon | Statut |
| --- | --- | --- |
| **v0.1.0** | Socle Natif Rust (26 outils, WS, Scanner 1-POST, TA, Backtest, PNG natif, Pine Compiler, Watchlists REST) | **Terminé ✅** |
| **v0.2.0** | Intégration Obscura `0.2.9` (`--stealth`, CDP flat-session natif Rust, polyfill `DOMMatrix`, lazy start) | **Terminé ✅** |
| **v0.3.0** | **100 % Rust (zéro Chrome)** : rendu 1920×1080 multi-panes (EMA/BB/S&R zones/Trendlines/Patterns/Fibo/Setup/Volume/RSI/MACD), `tv_draw`, `tv_favorites`, `tv_obscura_intel`, `tv_full_chart_analysis` (**33 outils**) | **Terminé ✅** |
| **v0.4.0** | Divergences RSI/MACD + 10 patterns bougies, anti-collision axe prix PNG, moteur d'alertes 1-POST (`tv_alerts`/`tv_alerts_check`), `tv_watchlist_scan`, `tv_compare_symbols` + graphe comparatif PNG (**37 outils**) | **Terminé ✅** |
| **v0.5.0** | **Multi-Ticker Batch TA 1-POST (`tv_batch_ta`, 50 tickers)**, **PostgreSQL natif (`tv_db_analyses`, `tv_db_signals` + live MTM 1-POST)**, fetch WS parallèle 4× plus rapide, cache watchlists & suite E2E automatisée (**40 outils**) | **Terminé ✅** |
| **v0.6.0** | **Vrai site TradingView.com dans Obscura 100 % Rust** : pont WebSocket natif (`src/ws_bridge.rs`), axes Canvas nets anti-aliasés, capture 1920×1080 dark-mode et dessins de l'agent synchronisés sur les coordonnées prix/temps réelles de TradingView (`engine="auto"\|"obscura"\|"native"`) | **Terminé ✅** |
| **v1.0.0** | Bar Replay & webhooks Discord/Telegram sur déclenchement d'alertes | Planifié |
