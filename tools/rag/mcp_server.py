#!/usr/bin/env python3
"""MCP stdio server for the Protofire RAG index.

The server is deliberately small: it speaks the JSON-RPC subset an MCP client
uses for tools, and every answer is produced by `rag.py`, so the CLI and the
agent see the same index and the same citations.

Launch it with a populated index:

  python tools/rag/mcp_server.py

Environment (or `tools/rag/.env`):
  OPENCODE_API_KEY, OPENCODE_BASE_URL, PROTOFIRE_RAG_MODEL, PROTOFIRE_RAG_DB
"""

from __future__ import annotations

import json
import os
import subprocess
import sys
from pathlib import Path
from typing import Any, Dict, List, Optional

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))

import rag  # noqa: E402

ROOT = rag.DEFAULT_ROOT
DB_PATH = Path(os.environ.get("PROTOFIRE_RAG_DB", str(rag.DEFAULT_DB)))
MODEL = os.environ.get("PROTOFIRE_RAG_MODEL", rag.DEFAULT_MODEL)

_state: Dict[str, Any] = {"db": None, "embedder": None}


def log(msg: str) -> None:
    print(msg, file=sys.stderr, flush=True)


def db() -> Optional[rag.RagDB]:
    if _state["db"] is None:
        path = DB_PATH
        if not path.is_file():
            log(f"index not found: {path}")
            return None
        _state["db"] = rag.RagDB(path)
        _state["db"].init_schema()
    return _state["db"]


def embedder() -> Optional[rag.Embedder]:
    key = os.environ.get("OPENCODE_API_KEY", "")
    if not key:
        return None
    if _state["embedder"] is None:
        _state["embedder"] = rag.Embedder(
            base_url=os.environ.get("OPENCODE_BASE_URL", rag.DEFAULT_BASE_URL),
            api_key=key,
            model=MODEL,
            dims=None,
            batch_size=1,
            timeout=180,
            no_proxy=True,
        )
    return _state["embedder"]


def text_result(text: str) -> Dict[str, Any]:
    return {"content": [{"type": "text", "text": text}], "isError": False}


def err_result(text: str) -> Dict[str, Any]:
    return {"content": [{"type": "text", "text": text}], "isError": True}


def tool_search(args: Dict[str, Any], kind: Optional[str] = None) -> Dict[str, Any]:
    store = db()
    if store is None:
        return err_result(f"index not found at {DB_PATH}; run `python tools/rag/rag.py index`")
    query = str(args.get("query", "")).strip()
    if not query:
        return err_result("query is required")
    k = int(args.get("k", 8))
    results = rag.search(
        store,
        embedder(),
        query,
        MODEL,
        k=k,
        candidate=200 if kind else 60,
        models=store.models(),
        kind=kind,
    )
    if not results:
        return err_result("no result; is the index built with embeddings?")
    return text_result(rag.format_results(results, query))


def tool_find_symbol(args: Dict[str, Any]) -> Dict[str, Any]:
    store = db()
    if store is None:
        return err_result(f"index not found at {DB_PATH}")
    name = str(args.get("name", "")).strip()
    if not name:
        return err_result("name is required")
    rows = store.find_symbol(name, limit=int(args.get("limit", 20)))
    if not rows:
        return err_result(f"no symbol matched {name!r}")
    return text_result(
        "\n".join(
            f"[{i}] {ch.path}:{ch.start}-{ch.end} ({ch.kind} {ch.symbol})"
            for i, ch in enumerate(rows, 1)
        )
    )


def tool_read_file(args: Dict[str, Any]) -> Dict[str, Any]:
    rel = str(args.get("path", "")).strip()
    if not rel:
        return err_result("path is required")
    p = (ROOT / rel).resolve()
    try:
        p.relative_to(ROOT.resolve())
    except ValueError:
        return err_result("path escapes the repository")
    if not p.is_file():
        return err_result(f"not a file: {p}")
    lines = p.read_text(encoding="utf-8", errors="replace").splitlines()
    start = max(1, int(args.get("start", 1)))
    end = min(len(lines), int(args.get("end", min(len(lines), start + 200))))
    return text_result(
        "\n".join(f"{n:5d}  {lines[n-1]}" for n in range(start, end + 1))
    )


def tool_recent_commits(args: Dict[str, Any]) -> Dict[str, Any]:
    limit = int(args.get("limit", 20))
    path = str(args.get("path", "")).strip()
    cmd = ["git", "-C", str(ROOT), "log", "-n", str(limit), "--format=%h %ad %s", "--date=short"]
    if path:
        cmd.extend(["--", path])
    try:
        out = subprocess.run(
            cmd,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
            encoding="utf-8",
            errors="replace",
        )
    except OSError as e:
        return err_result(str(e))
    if out.returncode != 0:
        return err_result(out.stderr.strip() or "git log failed")
    return text_result(out.stdout.strip() or "no commits")


TOOLS: List[Dict[str, Any]] = [
    {
        "name": "search_code",
        "description": "Hybrid search over Protofire sources, docs and commits; returns path:line citations.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "query": {"type": "string"},
                "k": {"type": "integer", "default": 8},
            },
            "required": ["query"],
        },
    },
    {
        "name": "search_docs",
        "description": "Hybrid search restricted to Markdown documentation and RFCs.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "query": {"type": "string"},
                "k": {"type": "integer", "default": 6},
            },
            "required": ["query"],
        },
    },
    {
        "name": "find_symbol",
        "description": "Find a Rust symbol by name in the index.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "name": {"type": "string"},
                "limit": {"type": "integer", "default": 20},
            },
            "required": ["name"],
        },
    },
    {
        "name": "read_file",
        "description": "Read a line range from a repository file.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "path": {"type": "string"},
                "start": {"type": "integer", "default": 1},
                "end": {"type": "integer"},
            },
            "required": ["path"],
        },
    },
    {
        "name": "recent_commits",
        "description": "Recent commits, optionally restricted to a path.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "path": {"type": "string"},
                "limit": {"type": "integer", "default": 20},
            },
        },
    },
]


def call_tool(name: str, args: Dict[str, Any]) -> Dict[str, Any]:
    if name == "search_code":
        return tool_search(args)
    if name == "search_docs":
        return tool_search(args, kind="doc")
    if name == "find_symbol":
        return tool_find_symbol(args)
    if name == "read_file":
        return tool_read_file(args)
    if name == "recent_commits":
        return tool_recent_commits(args)
    return err_result(f"unknown tool: {name}")


def handle(req: Dict[str, Any]) -> Optional[Dict[str, Any]]:
    method = req.get("method")
    req_id = req.get("id")
    if method == "initialize":
        return {
            "jsonrpc": "2.0",
            "id": req_id,
            "result": {
                "protocolVersion": "2024-11-05",
                "capabilities": {"tools": {}},
                "serverInfo": {"name": "protofire-rag", "version": "0.1.0"},
            },
        }
    if method == "notifications/initialized":
        return None
    if method == "ping":
        return {"jsonrpc": "2.0", "id": req_id, "result": {}}
    if method == "tools/list":
        return {"jsonrpc": "2.0", "id": req_id, "result": {"tools": TOOLS}}
    if method == "tools/call":
        params = req.get("params") or {}
        name = params.get("name", "")
        args = params.get("arguments") or {}
        try:
            result = call_tool(name, args)
        except Exception as e:
            log(f"tool {name} failed: {e}")
            result = err_result(f"{type(e).__name__}: {e}")
        return {"jsonrpc": "2.0", "id": req_id, "result": result}
    if req_id is None:
        return None
    return {
        "jsonrpc": "2.0",
        "id": req_id,
        "error": {"code": -32601, "message": f"method not found: {method}"},
    }


def main() -> int:
    rag.load_env_file(HERE / ".env")
    global MODEL, DB_PATH
    MODEL = os.environ.get("PROTOFIRE_RAG_MODEL", rag.DEFAULT_MODEL)
    DB_PATH = Path(os.environ.get("PROTOFIRE_RAG_DB", str(rag.DEFAULT_DB)))
    log(f"protofire-rag mcp: root={ROOT} db={DB_PATH} model={MODEL}")
    for line in sys.stdin:
        line = line.strip()
        if not line:
            continue
        try:
            req = json.loads(line)
        except json.JSONDecodeError as e:
            log(f"bad json: {e}")
            continue
        try:
            resp = handle(req)
        except Exception as e:
            log(f"handler failed: {e}")
            resp = {
                "jsonrpc": "2.0",
                "id": req.get("id"),
                "error": {"code": -32603, "message": str(e)},
            }
        if resp is not None:
            sys.stdout.write(json.dumps(resp, ensure_ascii=False) + "\n")
            sys.stdout.flush()
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
