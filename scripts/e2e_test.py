#!/usr/bin/env python3
"""
End-to-end live verification & latency benchmark for tradingview-mcp (100% Rust).
Tests every major MCP tool family against http://127.0.0.1:3145/mcp + /health.
"""
import json
import os
import sys
import time
import urllib.error
import urllib.request
from pathlib import Path

BASE = os.environ.get("TV_MCP_URL", "http://127.0.0.1:3145").rstrip("/")
if BASE.endswith("/mcp"):
    BASE = BASE[:-4]
MCP_URL = f"{BASE}/mcp"


def load_bearer_token():
    tok = os.environ.get("TV_MCP_AUTH_TOKEN", "").strip()
    if tok:
        return tok
    candidates = []
    if os.environ.get("TV_MCP_ENV_FILE"):
        candidates.append(Path(os.environ["TV_MCP_ENV_FILE"]))
    if os.environ.get("TV_MCP_BASE_DIR"):
        candidates.append(Path(os.environ["TV_MCP_BASE_DIR"]) / ".env")
    candidates.extend([Path.cwd() / ".env", Path(__file__).resolve().parent.parent / ".env"])
    for env_path in candidates:
        if env_path.is_file():
            for line in env_path.read_text(encoding="utf-8").splitlines():
                line = line.strip()
                if line.startswith("TV_MCP_AUTH_TOKEN="):
                    val = line.split("=", 1)[1].strip().strip("\"'")
                    if val:
                        return val
    return None


BEARER_TOKEN = load_bearer_token()


def rpc(method, params=None, req_id=1, token=BEARER_TOKEN):
    body = {"jsonrpc": "2.0", "id": req_id, "method": method}
    if params is not None:
        body["params"] = params
    headers = {"Content-Type": "application/json", "Accept": "application/json"}
    if token:
        headers["Authorization"] = f"Bearer {token}"
    req = urllib.request.Request(
        MCP_URL,
        data=json.dumps(body).encode(),
        headers=headers,
    )
    t0 = time.perf_counter()
    res = json.loads(urllib.request.urlopen(req, timeout=45).read().decode())
    ms = int((time.perf_counter() - t0) * 1000)
    return res, ms


def call_tool(name, args, req_id):
    res, ms = rpc("tools/call", {"name": name, "arguments": args}, req_id)
    r = res.get("result", {})
    is_err = r.get("isError", False) or "error" in res
    content = r.get("content", [])
    return is_err, content, ms, res


def main():
    # 0. Healthcheck (must remain accessible without auth)
    t0 = time.perf_counter()
    health = urllib.request.urlopen(f"{BASE}/health", timeout=5).read().decode().strip()
    assert health == "ok", f"Unexpected /health: {health}"
    print(f"PASS [GET /health] ({int((time.perf_counter()-t0)*1000)}ms) -> ok")

    # 0b. Bearer auth enforcement on /mcp
    if BEARER_TOKEN:
        for label, bad_tok in [("no token", None), ("wrong token", "invalid-token")]:
            try:
                rpc("tools/list", {}, 99, token=bad_tok)
                print(f"FAIL [auth {label}]: expected HTTP 401, got 200")
                sys.exit(1)
            except urllib.error.HTTPError as e:
                assert e.code == 401, f"Expected 401 for {label}, got {e.code}"
        print("PASS [bearer auth 401] -> missing & wrong tokens rejected")

    # 1. Protocol handshake + tools/list + resources/list
    init, ms = rpc(
        "initialize",
        {
            "protocolVersion": "2025-03-26",
            "capabilities": {},
            "clientInfo": {"name": "e2e-suite", "version": "1.0"},
        },
        1,
    )
    sinfo = init["result"]["serverInfo"]
    print(f"PASS [initialize] ({ms}ms) -> {sinfo['name']} v{sinfo['version']}")

    tools_res, ms = rpc("tools/list", {}, 2)
    tool_objs = tools_res["result"]["tools"]
    tools = [t["name"] for t in tool_objs]
    ann_by_name = {t["name"]: t.get("annotations", {}) for t in tool_objs}
    must_not_be_ro = [
        "tv_full_chart_analysis",
        "tv_alerts_check",
        "tv_browser_screenshot",
        "tv_chart_render",
        "tv_compare_symbols",
        "tv_batch_ta",
        "tv_db_analyses",
        "tv_db_signals",
        "tv_watchlists",
    ]
    for tn in must_not_be_ro:
        assert ann_by_name.get(tn, {}).get("readOnlyHint") is False, (
            f"Tool {tn} must NOT be readOnlyHint=true: {ann_by_name.get(tn)}"
        )
    print(f"PASS [tools/list] ({ms}ms) -> {len(tools)} tools (write annotations verified)")

    res_list, ms = rpc("resources/list", {}, 3)
    uris = [r["uri"] for r in res_list["result"]["resources"]]
    print(f"PASS [resources/list] ({ms}ms) -> {uris}")

    # 2. Comprehensive end-to-end tool suite
    cases = [
        ("tv_auth_status", {}),
        ("tv_symbol_search", {"query": "SPCX", "limit": 3}),
        ("tv_quote", {"symbols": ["NASDAQ:SPCX", "NASDAQ:NVDA", "BINANCE:BTCUSDT"]}),
        ("tv_ohlcv", {"symbol": "NASDAQ:NVDA", "timeframe": "1D", "bars": 60}),
        ("tv_symbol_analysis", {"symbol": "NASDAQ:SPCX", "timeframe": "1D"}),
        ("tv_multi_timeframe", {"symbol": "NASDAQ:SPCX"}),
        (
            "tv_batch_ta",
            {
                "symbols": [
                    "NASDAQ:SPCX",
                    "NASDAQ:NVDA",
                    "NASDAQ:AAPL",
                    "NASDAQ:TSLA",
                    "NASDAQ:MSFT",
                    "NASDAQ:META",
                    "NASDAQ:AMZN",
                    "NASDAQ:GOOGL",
                    "BINANCE:BTCUSDT",
                    "TVC:GOLD",
                ],
                "save_to_db": True,
                "auto_save_signals": False,
            },
        ),
        ("tv_db_analyses", {"action": "stats"}),
        ("tv_db_analyses", {"action": "list", "symbol": "NASDAQ:SPCX", "limit": 5}),
        ("tv_db_analyses", {"action": "search", "query": "SPCX", "limit": 5}),
        ("tv_db_signals", {"action": "list", "status": "all", "limit": 10}),
        ("tv_db_signals", {"action": "mark_to_market", "auto_close": False}),
        ("tv_chart_analyze", {"symbol": "NASDAQ:NVDA", "timeframe": "1D", "bars": 120}),
        ("tv_chart_render", {"symbol": "NASDAQ:SPCX", "timeframe": "1D", "preset": "swing"}),
        (
            "tv_compare_symbols",
            {
                "symbols": ["NASDAQ:SPCX", "NASDAQ:NVDA", "NASDAQ:AAPL", "NASDAQ:TSLA", "AMEX:SPY"],
                "timeframe": "1D",
                "bars": 120,
            },
        ),
        ("tv_watchlist_scan", {"source": "all", "sort_by": "change"}),
        ("tv_alerts_check", {}),
        ("tv_favorites", {"action": "list"}),
        ("tv_draw", {"action": "list", "symbol": "NASDAQ:SPCX"}),
        ("tv_smart_money", {"symbol": "NASDAQ:AAPL", "timeframe": "1D", "bars": 120}),
        ("tv_fibonacci", {"symbol": "NASDAQ:SPCX", "lookback": "52W"}),
        ("tv_top_gainers", {"exchange": "BINANCE", "timeframe": "15m", "limit": 5}),
        ("tv_bollinger_scan", {"exchange": "BINANCE", "timeframe": "4h", "bbw_threshold": 0.08, "limit": 5}),
        ("tv_volume_breakout", {"exchange": "NASDAQ", "timeframe": "1D", "min_relative_volume": 1.5, "min_change_pct": 1.0, "limit": 5}),
        ("tv_stock_screener", {"country": "america", "stock_type": "common", "limit": 5}),
        ("tv_market_snapshot", {}),
        ("tv_futures_overview", {"category": "metals", "limit": 5}),
        ("tv_backtest", {"symbol": "NASDAQ:AAPL", "strategy": "ema_cross", "timeframe": "1D", "bars": 250}),
        ("tv_compare_strategies", {"symbol": "NASDAQ:AAPL", "timeframe": "1D", "bars": 250}),
        ("tv_walk_forward", {"symbol": "NASDAQ:AAPL", "strategy": "ema_cross", "timeframe": "1D", "bars": 400, "n_splits": 3}),
        ("tv_pine_validate", {"source": "//@version=5\nindicator('E2E', overlay=true)\nplot(ta.ema(close, 21))\n"}),
        ("tv_pine_templates", {"action": "list"}),
        ("tv_watchlists", {"action": "list"}),
        ("tv_obscura_intel", {"symbol": "NASDAQ:SPCX", "section": "forecast"}),
        ("tv_browser_control", {"action": "stop"}),
    ]

    passed = 0
    failed = 0
    for idx, (name, args) in enumerate(cases, start=10):
        is_err, content, ms, full = call_tool(name, args, idx)
        if is_err:
            failed += 1
            print(f"FAIL [{name}] ({ms}ms): {json.dumps(full)[:260]}")
        else:
            blocks = [c.get("type") for c in content]
            txt = next((c.get("text", "") for c in content if c.get("type") == "text"), "")
            # Strict semantic assertion on tv_walk_forward (never pass on INSUFFICIENT_DATA!)
            if name == "tv_walk_forward":
                wf = json.loads(txt)
                if wf.get("verdict") == "INSUFFICIENT_DATA" or wf.get("valid_folds", 0) < 3:
                    failed += 1
                    print(f"FAIL [{name}] ({ms}ms): invalid walk-forward result: {txt[:220]}")
                    continue
            passed += 1
            extra = ""
            if "image" in blocks:
                ib = next(len(c.get("data", "")) for c in content if c.get("type") == "image")
                extra = f" [PNG b64={ib}B]"
            print(f"PASS [{name:24s}] ({ms:5d}ms){extra} {txt[:110]}")

    # 3. Security negative tests: tv_browser_screenshot rejects local & external URLs without retry hint
    for bad_url in ["http://127.0.0.1:3145/health", "https://example.com/"]:
        is_err, content, ms, full = call_tool("tv_browser_screenshot", {"target": bad_url}, 200)
        err_txt = json.dumps(full)
        if is_err and "Do not retry" in err_txt:
            passed += 1
            print(f"PASS [url-reject {bad_url:26s}] ({ms:4d}ms) -> blocked without retry hint")
        else:
            failed += 1
            print(f"FAIL [url-reject {bad_url}]: expected error + 'Do not retry', got {err_txt[:220]}")

    total_checks = len(cases) + 2
    print(f"\nE2E SUMMARY: {passed}/{total_checks} PASSED, {failed} FAILED (total tools={len(tools)})")
    sys.exit(1 if failed else 0)


if __name__ == "__main__":
    main()
