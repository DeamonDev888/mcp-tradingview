#!/usr/bin/env python3
"""Minimal zero-dependency CLI helper for calling local tradingview-mcp (127.0.0.1:3145)."""

import json
import os
import sys
import urllib.error
import urllib.request
from pathlib import Path

BASE_URL = os.environ.get("TV_MCP_URL", "http://127.0.0.1:3145").rstrip("/")
MCP_URL = BASE_URL if BASE_URL.endswith("/mcp") else f"{BASE_URL}/mcp"
HEALTH_URL = f"{BASE_URL[:-4]}/health" if BASE_URL.endswith("/mcp") else f"{BASE_URL}/health"


def load_bearer_token() -> str | None:
    tok = os.environ.get("TV_MCP_AUTH_TOKEN", "").strip()
    if tok:
        return tok
    candidates = []
    if os.environ.get("TV_MCP_ENV_FILE"):
        candidates.append(Path(os.environ["TV_MCP_ENV_FILE"]))
    if os.environ.get("TV_MCP_BASE_DIR"):
        candidates.append(Path(os.environ["TV_MCP_BASE_DIR"]) / ".env")
    candidates.append(Path.cwd() / ".env")
    script_parents = Path(__file__).resolve().parents
    if len(script_parents) > 3:
        candidates.append(script_parents[3] / ".env")
    for p in candidates:
        if p.is_file():
            try:
                for line in p.read_text(encoding="utf-8").splitlines():
                    line = line.strip()
                    if line.startswith("TV_MCP_AUTH_TOKEN="):
                        val = line.split("=", 1)[1].strip().strip("\"'")
                        if val:
                            return val
            except OSError:
                continue
    return None


def rpc(method: str, params: dict | None = None, timeout: int = 60) -> dict:
    payload = {"jsonrpc": "2.0", "id": 1, "method": method, "params": params or {}}
    headers = {
        "Content-Type": "application/json",
        "Accept": "application/json, text/event-stream",
    }
    token = load_bearer_token()
    if token:
        headers["Authorization"] = f"Bearer {token}"
    req = urllib.request.Request(
        MCP_URL,
        data=json.dumps(payload).encode("utf-8"),
        headers=headers,
        method="POST",
    )
    with urllib.request.urlopen(req, timeout=timeout) as resp:
        return json.loads(resp.read().decode("utf-8"))


def main() -> int:
    if len(sys.argv) < 2 or sys.argv[1] in ("-h", "--help"):
        print(
            "Usage:\n"
            "  tv_mcp_call.py --health\n"
            "  tv_mcp_call.py --list\n"
            "  tv_mcp_call.py <tool_name> ['{\"arg\": \"value\"}']\n"
        )
        return 0

    cmd = sys.argv[1]
    if cmd == "--health":
        with urllib.request.urlopen(HEALTH_URL, timeout=5) as resp:
            print(resp.read().decode("utf-8").strip())
        return 0

    if cmd == "--list":
        res = rpc("tools/list")
        for t in res.get("result", {}).get("tools", []):
            print(f"{t['name']}: {t.get('description', '')}")
        return 0

    args = json.loads(sys.argv[2]) if len(sys.argv) >= 3 else {}
    res = rpc("tools/call", {"name": cmd, "arguments": args})
    if "error" in res:
        print(json.dumps(res["error"], indent=2), file=sys.stderr)
        return 1

    result = res.get("result", {})
    for item in result.get("content", []):
        if item.get("type") == "text":
            print(item.get("text", ""))
        elif item.get("type") == "image":
            b64_len = len(item.get("data", ""))
            print(f"[image {item.get('mimeType', 'image/png')}, base64={b64_len} bytes]")
    return 1 if result.get("isError") else 0


if __name__ == "__main__":
    try:
        raise SystemExit(main())
    except urllib.error.URLError as exc:
        print(f"Cannot reach tradingview-mcp at {MCP_URL}: {exc}", file=sys.stderr)
        raise SystemExit(2)
