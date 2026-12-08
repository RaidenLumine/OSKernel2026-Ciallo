#!/usr/bin/env python3
"""Protofire code intelligence: hybrid BM25 + embedding retrieval.

The index is built from the tree itself, not from a chat transcript:

  * Rust sources are cut at item boundaries (fn/impl/struct/trait/...),
    with doc comments and attributes kept with the item they describe.
  * Markdown is cut by heading, so a section is the unit a reader would cite.
  * Git commits are one chunk each, so a design decision can be found by the
    question it answered rather than only by the code it left behind.

Retrieval fuses three signals:

  * FTS5/BM25 for exact identifiers and error strings;
  * dense vectors for natural-language questions (Chinese or English);
  * a small exact-symbol boost over the fused ranking.

Answers always cite path:line-range.  The tool never invents a location: a
result that is not in the index is not printed.

Environment:
  OPENCODE_API_KEY       required for indexing and dense queries
  OPENCODE_BASE_URL      default https://opencode.ai/inference/go/openai/v1
  PROTOFIRE_RAG_MODEL    default qwen3-embedding-8b
  PROTOFIRE_RAG_DB       default <repo>/target/rag/index.db

The index (`target/rag`, `.env`) is ignored by git.  Do not commit embeddings.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import re
import sqlite3
import subprocess
import sys
import threading
import time
from concurrent.futures import ThreadPoolExecutor, as_completed
from dataclasses import dataclass
from pathlib import Path
from typing import Dict, Iterable, List, Optional, Sequence, Tuple

import numpy as np
import requests

DEFAULT_BASE_URL = "https://opencode.ai/inference/go/openai/v1"
DEFAULT_MODEL = "qwen3-embedding-8b"
DEFAULT_ROOT = Path(__file__).resolve().parents[2]
DEFAULT_DB = DEFAULT_ROOT / "target" / "rag" / "index.db"

EXCLUDE_DIRS = {
    ".git",
    ".rag",
    ".venv",
    "__pycache__",
    "node_modules",
    "target",
    "vendor",
}
CODE_SUFFIXES = {".rs"}
DOC_SUFFIXES = {".md"}
MAX_FILE_BYTES = 512 * 1024
MAX_CHUNK_LINES = 320
MAX_CHUNK_CHARS = 6000
MAX_DOC_CHARS = 2400
COMMIT_CHUNK_CHARS = 5000

ITEM_RE = re.compile(
    r"^(?P<indent>[ \t]*)"
    r"(?P<vis>pub(?:\([^)]*\))?\s+)?"
    r"(?P<mods>(?:(?:async|unsafe|extern(?:\s+\"[^\"]*\")?|const|default)\s+)*)"
    r"(?P<kw>fn|impl|struct|enum|trait|mod|union|type|const|static|macro_rules!)\b"
)
METHOD_RE = re.compile(
    r"^\s{2,8}(?:pub(?:\([^)]*\))?\s+)?"
    r"(?:(?:async|unsafe|extern(?:\s+\"[^\"]*\")?|const)\s+)*"
    r"fn\s+([A-Za-z_][A-Za-z0-9_]*)"
)
TOKEN_RE = re.compile(r"[A-Za-z_][A-Za-z0-9_]{1,}|[\u4e00-\u9fff]{2,}")
STOPWORDS = {
    "a", "an", "the", "is", "are", "was", "were", "be", "been", "being",
    "in", "on", "at", "to", "of", "for", "and", "or", "but", "if", "then",
    "how", "why", "what", "where", "which", "who", "whom", "whose",
    "does", "do", "did", "done", "this", "that", "these", "those",
    "with", "from", "by", "as", "not", "no", "can", "could", "should",
    "would", "will", "shall", "may", "might", "must", "it", "its",
    "they", "them", "their", "we", "you", "i", "he", "she", "him",
    "her", "his", "our", "your", "about", "into", "over", "under",
    "after", "before", "between", "through", "more", "most", "some",
    "any", "all", "each", "every", "use", "used", "using", "call",
    "called", "work", "works", "working", "need", "needs", "want",
    "wants", "explain", "describe", "find", "locate", "happens",
}


def query_tokens(query: str) -> List[str]:
    raw = TOKEN_RE.findall(query)
    out: List[str] = []
    for token in raw:
        # A lowercase English stopword is noise; an all-caps acronym such as
        # ITS is a term this tree uses, so it survives.
        if token.lower() in STOPWORDS and not token.isupper():
            continue
        if len(token) < 2:
            continue
        out.append(token)
    return out or raw


@dataclass
class Chunk:
    path: str
    start: int
    end: int
    kind: str
    symbol: str
    text: str

    @property
    def hash(self) -> str:
        h = hashlib.sha256()
        h.update(self.path.encode("utf-8", "replace"))
        h.update(b"\0")
        h.update(str(self.start).encode())
        h.update(b"\0")
        h.update(self.text.encode("utf-8", "replace"))
        return h.hexdigest()

    @property
    def embed_text(self) -> str:
        return (
            f"path: {self.path}\n"
            f"kind: {self.kind}\n"
            f"symbol: {self.symbol}\n"
            f"lines: {self.start}-{self.end}\n\n"
            f"{self.text}"
        )


def run_text(cmd: Sequence[str], cwd: Optional[Path] = None) -> str:
    try:
        p = subprocess.run(
            cmd,
            cwd=str(cwd) if cwd else None,
            stdout=subprocess.PIPE,
            stderr=subprocess.DEVNULL,
            text=True,
            encoding="utf-8",
            errors="replace",
        )
        return p.stdout if p.returncode == 0 else ""
    except Exception:
        return ""


def brace_delta(line: str) -> int:
    """Count braces outside strings and line comments.

    This is a lightweight scanner, not a Rust lexer: it is exact for the
    ordinary code this tree is made of (braces inside raw strings are the one
    case it does not model).
    """
    depth = 0
    i = 0
    n = len(line)
    in_str = False
    in_char = False
    while i < n:
        c = line[i]
        if in_str:
            if c == "\\":
                i += 2
                continue
            if c == '"':
                in_str = False
            i += 1
            continue
        if in_char:
            if c == "\\":
                i += 2
                continue
            if c == "'":
                in_char = False
            i += 1
            continue
        if c == "/" and i + 1 < n and line[i + 1] == "/":
            break
        if c == '"':
            in_str = True
            i += 1
            continue
        if c == "'":
            # 'a is a lifetime; 'x' is a character literal.
            if i + 2 < n and (line[i + 2] == "'" or (line[i + 1] == "\\" and i + 3 < n and line[i + 3] == "'")):
                in_char = True
            i += 1
            continue
        if c == "{":
            depth += 1
        elif c == "}":
            depth -= 1
        i += 1
    return depth


def indent_of(line: str) -> int:
    return len(line) - len(line.lstrip(" \t"))


def symbol_of(line: str, kind: str) -> str:
    if kind == "impl":
        m = re.search(
            r"\bimpl(?:\s*<[^>]*>)?\s+(?:([A-Za-z_][A-Za-z0-9_:]*)\s+for\s+)?([A-Za-z_][A-Za-z0-9_:]*)",
            line,
        )
        if m:
            if m.group(1):
                return f"{m.group(1)} for {m.group(2)}"
            return m.group(2)
        return "impl"
    if kind == "macro_rules!":
        m = re.search(r"macro_rules!\s+([A-Za-z_][A-Za-z0-9_]*)", line)
        return m.group(1) if m else "macro_rules"
    m = re.search(
        r"\b(?:fn|struct|enum|trait|mod|union|type|const|static)\s+([A-Za-z_][A-Za-z0-9_]*)",
        line,
    )
    return m.group(1) if m else kind


def item_match(line: str):
    if indent_of(line) != 0:
        return None
    return ITEM_RE.match(line)


def split_large(lines: List[str], kind: str, symbol: str) -> List[Tuple[int, List[str]]]:
    """Split an over-long item at method boundaries, keeping its context."""
    if len(lines) <= MAX_CHUNK_LINES:
        return [(0, lines)]

    method_starts: List[int] = []
    depth = 0
    for i, line in enumerate(lines):
        if i > 0 and depth == 1 and METHOD_RE.match(line):
            method_starts.append(i)
        depth += brace_delta(line)
        if depth < 0:
            depth = 0

    if not method_starts:
        # No useful boundary: fall back to windows with a small overlap.
        out = []
        step = MAX_CHUNK_LINES - 20
        for start in range(0, len(lines), step):
            seg = lines[start : start + MAX_CHUNK_LINES]
            if seg:
                out.append((start, seg))
        return out

    out = []
    first = method_starts[0]
    if first > 0:
        # The header, fields and attributes before the first method are their
        # own contiguous range; a method segment must not borrow that line or
        # its citation would name a line it does not start at.
        out.append((0, lines[:first]))
    for idx, start in enumerate(method_starts):
        end = method_starts[idx + 1] if idx + 1 < len(method_starts) else len(lines)
        seg = lines[start:end]
        if len(seg) > MAX_CHUNK_LINES * 2:
            for sub in range(0, len(seg), MAX_CHUNK_LINES - 20):
                out.append((start + sub, seg[sub : sub + MAX_CHUNK_LINES]))
        else:
            out.append((start, seg))
    return out


def split_chars(lines: List[str], max_chars: int) -> List[Tuple[int, List[str]]]:
    """Split lines into pieces no longer than max_chars, at line boundaries."""
    out: List[Tuple[int, List[str]]] = []
    buf: List[str] = []
    start = 0
    size = 0
    for i, line in enumerate(lines):
        add = len(line) + 1
        if buf and size + add > max_chars:
            out.append((start, buf))
            buf = []
            start = i
            size = 0
        buf.append(line)
        size += add
    if buf:
        out.append((start, buf))
    return out


def chunk_rust(path: str, text: str) -> List[Chunk]:
    lines = text.splitlines()
    chunks: List[Chunk] = []
    pending: List[str] = []
    pending_start = 0
    i = 0
    while i < len(lines):
        line = lines[i]
        m = item_match(line)
        if m:
            start = pending_start if pending else i
            kind = m.group("kw")
            symbol = symbol_of(line, kind)
            depth = 0
            has_brace = False
            j = i
            while j < len(lines):
                depth += brace_delta(lines[j])
                if "{" in lines[j]:
                    has_brace = True
                if has_brace and depth <= 0 and j > i:
                    break
                if not has_brace and lines[j].rstrip().endswith(";") and j >= i:
                    break
                j += 1
            end = min(j, len(lines) - 1)
            body = lines[start : end + 1]
            for off, seg in split_large(body, kind, symbol):
                for sub_off, sub in split_chars(seg, MAX_CHUNK_CHARS):
                    seg_text = "\n".join(sub).strip("\n")
                    if not seg_text:
                        continue
                    chunks.append(
                        Chunk(
                            path=path,
                            start=start + off + sub_off + 1,
                            end=start + off + sub_off + len(sub),
                            kind=kind,
                            symbol=symbol,
                            text=seg_text[:MAX_CHUNK_CHARS],
                        )
                    )
            i = end + 1
            pending = []
            pending_start = i
            continue
        stripped = line.strip()
        if stripped.startswith(("///", "//!", "#[", "#![")) or not stripped:
            if not pending:
                pending_start = i
            pending.append(line)
        else:
            pending = []
            pending_start = i + 1
        i += 1

    if not chunks and lines:
        for start in range(0, len(lines), MAX_CHUNK_LINES):
            seg = lines[start : start + MAX_CHUNK_LINES]
            chunks.append(
                Chunk(
                    path=path,
                    start=start + 1,
                    end=start + len(seg),
                    kind="file",
                    symbol=Path(path).stem,
                    text="\n".join(seg)[:MAX_CHUNK_CHARS],
                )
            )
    return chunks


def chunk_markdown(path: str, text: str) -> List[Chunk]:
    lines = text.splitlines()
    sections: List[Tuple[int, str, List[str]]] = []
    current_head = ""
    current_start = 0
    current: List[str] = []
    for i, line in enumerate(lines):
        if re.match(r"^#{1,6}\s+", line):
            if current:
                sections.append((current_start, current_head, current))
            current_head = line.strip("# ").strip()
            current_start = i
            current = [line]
        else:
            current.append(line)
    if current:
        sections.append((current_start, current_head, current))

    chunks: List[Chunk] = []
    for start, head, body in sections:
        body_text = "\n".join(body).strip("\n")
        if not body_text:
            continue
        if len(body_text) <= MAX_DOC_CHARS:
            chunks.append(
                Chunk(
                    path=path,
                    start=start + 1,
                    end=start + len(body),
                    kind="doc",
                    symbol=head or Path(path).stem,
                    text=body_text,
                )
            )
            continue
        # Split a long section by line, never by a fixed token window: the
        # line numbers in the citation have to stay true to the file.
        buf: List[str] = []
        buf_start = start
        for offset, line in enumerate(body):
            if buf and len("\n".join(buf + [line])) > MAX_DOC_CHARS:
                chunks.append(
                    Chunk(
                        path=path,
                        start=buf_start + 1,
                        end=start + offset,
                        kind="doc",
                        symbol=head or Path(path).stem,
                        text="\n".join(buf).strip(),
                    )
                )
                buf = []
                buf_start = start + offset
            buf.append(line)
        if buf:
            chunks.append(
                Chunk(
                    path=path,
                    start=buf_start + 1,
                    end=start + len(body),
                    kind="doc",
                    symbol=head or Path(path).stem,
                    text="\n".join(buf).strip(),
                )
            )
    return chunks


def chunk_commits(root: Path, limit: int) -> List[Chunk]:
    if limit <= 0:
        return []
    fmt = "%H%x1f%ad%x1f%s%x1f%b%x1e"
    out = run_text(
        [
            "git",
            "-C",
            str(root),
            "log",
            "-n",
            str(limit),
            "--date=short",
            f"--format={fmt}",
        ]
    )
    chunks: List[Chunk] = []
    for record in out.split("\x1e"):
        record = record.strip("\n")
        if not record:
            continue
        parts = record.split("\x1f")
        if len(parts) < 4:
            continue
        sha, date, subject, body = parts[0], parts[1], parts[2], parts[3]
        text = f"commit {sha}\ndate {date}\n{subject}\n\n{body}".strip()
        chunks.append(
            Chunk(
                path=f"git:{sha[:12]}",
                start=1,
                end=1,
                kind="commit",
                symbol=subject[:120],
                text=text[:COMMIT_CHUNK_CHARS],
            )
        )
    return chunks


def iter_files(root: Path) -> Iterable[Path]:
    for p in sorted(root.rglob("*")):
        if not p.is_file():
            continue
        rel = p.relative_to(root)
        if any(part in EXCLUDE_DIRS for part in rel.parts):
            continue
        if p.suffix not in CODE_SUFFIXES and p.suffix not in DOC_SUFFIXES:
            continue
        try:
            if p.stat().st_size > MAX_FILE_BYTES:
                continue
        except OSError:
            continue
        yield p


def collect_chunks(
    root: Path,
    commit_limit: int = 300,
    max_files: Optional[int] = None,
) -> List[Chunk]:
    chunks: List[Chunk] = []
    files = list(iter_files(root))
    if max_files is not None:
        files = files[:max_files]
    for p in files:
        try:
            text = p.read_text(encoding="utf-8", errors="replace")
        except OSError:
            continue
        rel = p.relative_to(root).as_posix()
        if p.suffix == ".rs":
            chunks.extend(chunk_rust(rel, text))
        elif p.suffix == ".md":
            chunks.extend(chunk_markdown(rel, text))
    chunks.extend(chunk_commits(root, commit_limit))
    return chunks


class RagDB:
    def __init__(self, path: Path):
        self.path = path
        self.conn = sqlite3.connect(str(path))
        self.conn.execute("PRAGMA journal_mode=WAL")
        self.conn.execute("PRAGMA synchronous=NORMAL")
        self._vector_cache: Dict[str, Tuple[List[int], np.ndarray]] = {}

    def init_schema(self) -> None:
        c = self.conn
        c.execute(
            """
            CREATE TABLE IF NOT EXISTS chunks (
                id INTEGER PRIMARY KEY,
                path TEXT NOT NULL,
                start INTEGER NOT NULL,
                end INTEGER NOT NULL,
                kind TEXT NOT NULL,
                symbol TEXT NOT NULL,
                text TEXT NOT NULL,
                hash TEXT NOT NULL
            )
            """
        )
        c.execute(
            """
            CREATE TABLE IF NOT EXISTS embeddings (
                chunk_id INTEGER NOT NULL,
                model TEXT NOT NULL,
                dims INTEGER NOT NULL,
                vector BLOB NOT NULL,
                PRIMARY KEY (chunk_id, model)
            )
            """
        )
        c.execute(
            """
            CREATE VIRTUAL TABLE IF NOT EXISTS chunks_fts USING fts5(
                path, symbol, text,
                content='chunks', content_rowid='id'
            )
            """
        )
        c.execute(
            """
            CREATE TRIGGER IF NOT EXISTS chunks_ai AFTER INSERT ON chunks BEGIN
                INSERT INTO chunks_fts(rowid, path, symbol, text)
                VALUES (new.id, new.path, new.symbol, new.text);
            END
            """
        )
        c.execute(
            """
            CREATE TRIGGER IF NOT EXISTS chunks_ad AFTER DELETE ON chunks BEGIN
                INSERT INTO chunks_fts(chunks_fts, rowid, path, symbol, text)
                VALUES ('delete', old.id, old.path, old.symbol, old.text);
            END
            """
        )
        c.execute("CREATE INDEX IF NOT EXISTS chunks_path ON chunks(path)")
        c.commit()

    def reset(self) -> None:
        c = self.conn
        c.execute("DROP TRIGGER IF EXISTS chunks_ai")
        c.execute("DROP TRIGGER IF EXISTS chunks_ad")
        c.execute("DROP TABLE IF EXISTS chunks_fts")
        c.execute("DROP TABLE IF EXISTS embeddings")
        c.execute("DROP TABLE IF EXISTS chunks")
        c.commit()
        self.init_schema()
        self._vector_cache.clear()

    def insert_chunks(self, chunks: Sequence[Chunk]) -> List[int]:
        ids: List[int] = []
        c = self.conn
        for ch in chunks:
            cur = c.execute(
                "INSERT INTO chunks(path,start,end,kind,symbol,text,hash) VALUES(?,?,?,?,?,?,?)",
                (ch.path, ch.start, ch.end, ch.kind, ch.symbol, ch.text, ch.hash),
            )
            ids.append(int(cur.lastrowid))
        c.commit()
        return ids

    def insert_embeddings(self, model: str, ids: Sequence[int], vectors: np.ndarray) -> None:
        c = self.conn
        for cid, vec in zip(ids, vectors):
            c.execute(
                "INSERT OR REPLACE INTO embeddings(chunk_id,model,dims,vector) VALUES(?,?,?,?)",
                (int(cid), model, int(vec.shape[0]), vec.astype(np.float32).tobytes()),
            )
        c.commit()

    def count(self) -> Dict[str, int]:
        out: Dict[str, int] = {}
        out["chunks"] = int(self.conn.execute("SELECT COUNT(*) FROM chunks").fetchone()[0])
        out["embeddings"] = int(
            self.conn.execute("SELECT COUNT(*) FROM embeddings").fetchone()[0]
        )
        for kind, n in self.conn.execute(
            "SELECT kind, COUNT(*) FROM chunks GROUP BY kind ORDER BY kind"
        ):
            out[str(kind)] = int(n)
        return out

    def models(self) -> List[str]:
        return [
            str(r[0])
            for r in self.conn.execute(
                "SELECT model FROM embeddings GROUP BY model ORDER BY COUNT(*) DESC, model"
            )
        ]

    def model_counts(self) -> Dict[str, int]:
        return {
            str(r[0]): int(r[1])
            for r in self.conn.execute(
                "SELECT model, COUNT(*) FROM embeddings GROUP BY model ORDER BY model"
            )
        }

    def all_chunks(self) -> Tuple[List[int], List[Chunk]]:
        ids: List[int] = []
        chunks: List[Chunk] = []
        for r in self.conn.execute(
            "SELECT id,path,start,end,kind,symbol,text FROM chunks ORDER BY id"
        ):
            ids.append(int(r[0]))
            chunks.append(
                Chunk(
                    path=str(r[1]),
                    start=int(r[2]),
                    end=int(r[3]),
                    kind=str(r[4]),
                    symbol=str(r[5]),
                    text=str(r[6]),
                )
            )
        return ids, chunks

    def chunks_by_ids(self, ids: Sequence[int]) -> Dict[int, Chunk]:
        if not ids:
            return {}
        marks = ",".join("?" for _ in ids)
        rows = self.conn.execute(
            f"SELECT id,path,start,end,kind,symbol,text FROM chunks WHERE id IN ({marks})",
            list(ids),
        )
        return {
            int(r[0]): Chunk(
                path=str(r[1]),
                start=int(r[2]),
                end=int(r[3]),
                kind=str(r[4]),
                symbol=str(r[5]),
                text=str(r[6]),
            )
            for r in rows
        }

    def _exact_caps_filter(self, ids: List[int], tokens: Sequence[str]) -> List[int]:
        """Keep chunks whose text carries the acronym in its written case.

        FTS5 is case-insensitive, so `ITS` otherwise ranks every sentence with
        the word "its".  A token with at least two capitals is treated as an
        acronym and has to appear exactly as typed.
        """
        caps = [t for t in tokens if len(t) <= 8 and sum(c.isupper() for c in t) >= 2]
        if not caps or not ids:
            return ids
        marks = ",".join("?" for _ in ids)
        rows = self.conn.execute(
            f"SELECT id,text FROM chunks WHERE id IN ({marks})", list(ids)
        ).fetchall()
        keep = [
            int(r[0])
            for r in rows
            if all(token in str(r[1]) for token in caps)
        ]
        return keep or ids

    def bm25(self, query: str, limit: int = 50) -> List[int]:
        tokens = query_tokens(query)[:24]
        if not tokens:
            return []
        quoted = ['"' + t.replace('"', '""') + '"' for t in tokens]

        def run(fts: str) -> List[int]:
            try:
                rows = self.conn.execute(
                    """
                    SELECT c.id
                    FROM chunks_fts JOIN chunks c ON c.id = chunks_fts.rowid
                    WHERE chunks_fts MATCH ?
                    ORDER BY bm25(chunks_fts)
                    LIMIT ?
                    """,
                    (fts, limit * 3),
                ).fetchall()
            except sqlite3.OperationalError:
                return []
            return [int(r[0]) for r in rows]

        # An exact identifier anchors a query: `GICv3 ITS` should not rank a
        # sentence that happens to contain the word "its".  The AND is a
        # precision pass; if it finds too little, the OR is the recall pass.
        strict = self._exact_caps_filter(run(" AND ".join(quoted)), tokens)
        if len(strict) >= max(3, limit // 3):
            return strict[:limit]
        loose = self._exact_caps_filter(run(" OR ".join(quoted)), tokens)
        seen = set(strict)
        merged = list(strict)
        for cid in loose:
            if cid not in seen:
                seen.add(cid)
                merged.append(cid)
        return merged[:limit]

    def vector_matrix(self, model: str) -> Tuple[List[int], np.ndarray]:
        if model in self._vector_cache:
            return self._vector_cache[model]
        rows = self.conn.execute(
            "SELECT chunk_id, dims, vector FROM embeddings WHERE model = ? ORDER BY chunk_id",
            (model,),
        ).fetchall()
        if not rows:
            empty = np.zeros((0, 0), dtype=np.float32)
            self._vector_cache[model] = ([], empty)
            return [], empty
        dims = int(rows[0][1])
        ids = [int(r[0]) for r in rows]
        mat = np.empty((len(rows), dims), dtype=np.float32)
        for i, r in enumerate(rows):
            mat[i] = np.frombuffer(r[2], dtype=np.float32)
        self._vector_cache[model] = (ids, mat)
        return ids, mat

    def vector_search(self, query_vec: np.ndarray, model: str, limit: int = 50) -> List[int]:
        ids, mat = self.vector_matrix(model)
        if not ids or mat.size == 0:
            return []
        q = query_vec.astype(np.float32)
        qn = np.linalg.norm(q)
        if qn == 0:
            return []
        q = q / qn
        norms = np.linalg.norm(mat, axis=1)
        norms[norms == 0] = 1.0
        scores = (mat @ q) / norms
        n = min(limit, len(ids))
        top = np.argpartition(-scores, n - 1)[:n]
        top = top[np.argsort(-scores[top])]
        return [ids[int(i)] for i in top]

    def find_symbol(self, name: str, limit: int = 20) -> List[Chunk]:
        like = f"%{name}%"
        fn_like = f"%fn {name}%"
        rows = self.conn.execute(
            """
            SELECT path,start,end,kind,symbol,text FROM chunks
            WHERE symbol LIKE ? OR path LIKE ? OR text LIKE ?
            ORDER BY
                CASE WHEN symbol = ? THEN 0
                     WHEN text LIKE ? THEN 1
                     ELSE 2 END,
                path, start
            LIMIT ?
            """,
            (like, like, fn_like, name, fn_like, limit),
        ).fetchall()
        return [
            Chunk(path=str(r[0]), start=int(r[1]), end=int(r[2]), kind=str(r[3]), symbol=str(r[4]), text=str(r[5]))
            for r in rows
        ]


class EmbeddingError(RuntimeError):
    def __init__(self, message: str, status: Optional[int] = None, retry_after: Optional[str] = None):
        super().__init__(message)
        self.status = status
        self.retry_after = retry_after


@dataclass
class BatchResult:
    start: int
    vectors: np.ndarray
    model: str


class Embedder:
    def __init__(
        self,
        base_url: str,
        api_key: str,
        model: str,
        dims: Optional[int] = None,
        batch_size: int = 1,
        timeout: int = 180,
        no_proxy: bool = True,
    ):
        self.base_url = base_url.rstrip("/")
        self.api_key = api_key
        self.model = model
        self.dims = dims
        self.batch_size = max(1, batch_size)
        self.timeout = timeout
        self.no_proxy = no_proxy
        self.usage_tokens = 0
        self.requests_made = 0
        self._lock = threading.Lock()

    def for_model(self, model: str) -> "Embedder":
        return Embedder(
            self.base_url,
            self.api_key,
            model,
            dims=None,
            batch_size=1,
            timeout=self.timeout,
            no_proxy=self.no_proxy,
        )

    def _post(self, payload: Dict) -> Dict:
        # A session per request keeps this safe from several index workers; the
        # context closes the socket rather than leaving it to the finalizer.
        with requests.Session() as session:
            session.trust_env = not self.no_proxy
            r = session.post(
                self.base_url + "/embeddings",
                headers={
                    "Authorization": "Bearer " + self.api_key,
                    "Content-Type": "application/json",
                },
                json=payload,
                timeout=self.timeout,
            )
            if r.status_code != 200:
                raise EmbeddingError(
                    f"embedding endpoint returned {r.status_code}: {r.text[:300]}",
                    status=r.status_code,
                    retry_after=r.headers.get("Retry-After"),
                )
            data = r.json()
        with self._lock:
            self.requests_made += 1
        return data

    def _request_batch(self, batch: Sequence[str], attempts: int = 8) -> np.ndarray:
        payload: Dict = {"model": self.model, "input": list(batch)}
        if self.dims:
            payload["dimensions"] = self.dims
        last_err: Optional[Exception] = None
        for attempt in range(attempts):
            try:
                data = self._post(payload)
                rows = sorted(data.get("data", []), key=lambda x: x.get("index", 0))
                vecs = [row["embedding"] for row in rows]
                if len(vecs) != len(batch):
                    raise RuntimeError(
                        f"embedding endpoint returned {len(vecs)} vectors for "
                        f"{len(batch)} inputs"
                    )
                usage = data.get("usage") or {}
                with self._lock:
                    self.usage_tokens += int(usage.get("total_tokens", 0))
                return np.asarray(vecs, dtype=np.float32)
            except EmbeddingError as e:
                last_err = e
                if self.dims and e.status == 400 and "dimension" in str(e).lower():
                    payload.pop("dimensions", None)
                    self.dims = None
                    continue
                if e.status in (400, 401, 403, 404):
                    raise
                delay = min(45.0, 2.0 ** attempt)
                if e.retry_after:
                    try:
                        delay = max(delay, float(e.retry_after))
                    except ValueError:
                        pass
                time.sleep(delay + 0.25 * attempt)
            except Exception as e:
                last_err = e
                time.sleep(min(30.0, 2.0 ** attempt))
        if last_err is not None:
            raise last_err
        raise RuntimeError("embedding failed without an error")

    def embed_batches(self, texts: Sequence[str], batch_size: Optional[int] = None):
        """Yield (start, vectors) per batch so an interrupted run keeps work."""
        bs = max(1, batch_size or self.batch_size)
        for start in range(0, len(texts), bs):
            batch = list(texts[start : start + bs])
            yield start, self._request_batch(batch)

    def embed(self, texts: Sequence[str]) -> np.ndarray:
        vectors: List[np.ndarray] = []
        for _, vecs in self.embed_batches(texts):
            vectors.append(vecs)
        if not vectors:
            return np.zeros((0, 0), dtype=np.float32)
        return np.concatenate(vectors, axis=0)


class MultiEmbedder:
    """Concurrent batches with a model fallback per batch.

    The primary model is tried first; a batch that cannot be served by it is
    embedded by the next model instead and stored under that model's name.  A
    query embeds once per model present, so the fusion never compares vectors
    from two spaces.
    """

    def __init__(
        self,
        base_url: str,
        api_key: str,
        models: Sequence[str],
        batch_size: int = 64,
        workers: int = 4,
        timeout: int = 180,
        no_proxy: bool = True,
        token_budget: int = 6000,
    ):
        self.models = [m for m in models if m]
        if not self.models:
            raise ValueError("at least one embedding model is required")
        self.batch_size = max(1, batch_size)
        self.workers = max(1, workers)
        self.token_budget = max(512, token_budget)
        self.embedders = {
            m: Embedder(base_url, api_key, m, dims=None, batch_size=1, timeout=timeout, no_proxy=no_proxy)
            for m in self.models
        }
        self.counts: Dict[str, int] = {m: 0 for m in self.models}
        self._lock = threading.Lock()

    @staticmethod
    def _estimate_tokens(text: str) -> int:
        # Code is roughly 3.5-4 characters per token; over-estimating is safe.
        return max(1, len(text) // 4)

    def _one(self, start: int, batch: List[str]) -> List[BatchResult]:
        last_err: Optional[Exception] = None
        for model in self.models:
            try:
                vecs = self.embedders[model]._request_batch(batch)
                with self._lock:
                    self.counts[model] += len(batch)
                return [BatchResult(start=start, vectors=vecs, model=model)]
            except Exception as e:
                last_err = e
                if not isinstance(e, EmbeddingError):
                    time.sleep(1.0)
        # A batch too large for every model's context is split rather than
        # failed.  Only a size refusal is splittable: a 401/403/404 would fail
        # the same way at one chunk and would turn one error into 2^n calls.
        if (
            len(batch) > 1
            and isinstance(last_err, EmbeddingError)
            and last_err.status in (400, 413)
        ):
            mid = len(batch) // 2
            return self._one(start, batch[:mid]) + self._one(start + mid, batch[mid:])
        if last_err is not None:
            raise last_err
        raise RuntimeError("no embedding model could serve a batch")

    def _batches(self, texts: Sequence[str]):
        buf: List[str] = []
        start = 0
        tokens = 0
        for i, text in enumerate(texts):
            estimate = self._estimate_tokens(text)
            if buf and (len(buf) >= self.batch_size or tokens + estimate > self.token_budget):
                yield start, buf
                buf = []
                start = i
                tokens = 0
            buf.append(text)
            tokens += estimate
        if buf:
            yield start, buf

    def run(self, texts: Sequence[str]):
        batches = list(self._batches(texts))
        with ThreadPoolExecutor(max_workers=self.workers) as ex:
            futures = [ex.submit(self._one, start, batch) for start, batch in batches]
            for future in as_completed(futures):
                for result in future.result():
                    yield result

    @property
    def usage_tokens(self) -> int:
        return sum(e.usage_tokens for e in self.embedders.values())

    @property
    def requests_made(self) -> int:
        return sum(e.requests_made for e in self.embedders.values())


def rrf_fuse(
    lists: Sequence[Sequence[int]],
    weights: Optional[Sequence[float]] = None,
    k: int = 60,
) -> Dict[int, float]:
    scores: Dict[int, float] = {}
    for li, ids in enumerate(lists):
        w = weights[li] if weights else 1.0
        for rank, cid in enumerate(ids):
            scores[cid] = scores.get(cid, 0.0) + w / (k + rank + 1)
    return scores


def exact_boost(scores: Dict[int, float], chunks: Dict[int, Chunk], query: str) -> None:
    tokens = [t for t in query_tokens(query) if len(t) >= 3]
    if not tokens:
        return
    for cid in list(scores):
        ch = chunks.get(cid)
        if ch is None:
            continue
        hay = (ch.symbol + " " + ch.path).lower()
        hits = sum(1 for t in tokens if t.lower() in hay)
        if hits:
            scores[cid] += 0.05 * hits


def search(
    db: RagDB,
    embedder: Optional[Embedder],
    query: str,
    model: str,
    k: int = 8,
    candidate: int = 50,
    models: Optional[Sequence[str]] = None,
    kind: Optional[str] = None,
) -> List[Tuple[int, float, Chunk]]:
    lists: List[List[int]] = []
    bm = db.bm25(query, candidate)
    lists.append(bm)
    vector_lists = 0
    if embedder is not None and db.count().get("embeddings", 0) > 0:
        present = db.models()
        ordered = []
        for m in list(models or []) + [model] + present:
            if m and m in present and m not in ordered:
                ordered.append(m)
        failures = 0
        for m in ordered:
            try:
                emb = embedder if embedder.model == m else embedder.for_model(m)
                qv = emb._request_batch([query])[0]
                ids = db.vector_search(qv, m, candidate)
                if ids:
                    lists.append(ids)
                    vector_lists += 1
            except Exception as e:
                failures += 1
                print(f"warning: query embedding with {m} failed: {e}", file=sys.stderr)
        if ordered and failures == len(ordered):
            print("warning: dense retrieval unavailable; using BM25 only", file=sys.stderr)
    fused = rrf_fuse(lists, weights=[1.0] + [1.15] * vector_lists)
    chunks = db.chunks_by_ids(list(fused.keys()))
    if kind is not None:
        fused = {
            cid: score
            for cid, score in fused.items()
            if cid in chunks and chunks[cid].kind == kind
        }
    exact_boost(fused, chunks, query)
    ranked = sorted(fused.items(), key=lambda kv: (-kv[1], kv[0]))[:k]
    return [(cid, score, chunks[cid]) for cid, score in ranked if cid in chunks]


def snippet(text: str, query: str, max_lines: int = 14) -> str:
    lines = text.splitlines()
    tokens = [t.lower() for t in query_tokens(query)]
    hit = None
    for i, line in enumerate(lines):
        low = line.lower()
        if any(t in low for t in tokens):
            hit = i
            break
    if hit is None:
        chosen = lines[:max_lines]
    else:
        lo = max(0, hit - 3)
        hi = min(len(lines), hit + max_lines - 3)
        chosen = lines[lo:hi]
    return "\n".join(chosen)


def format_results(results: Sequence[Tuple[int, float, Chunk]], query: str) -> str:
    out: List[str] = []
    for rank, (cid, score, ch) in enumerate(results, 1):
        out.append(
            f"[{rank}] {ch.path}:{ch.start}-{ch.end}  "
            f"({ch.kind} {ch.symbol})  score={score:.4f}  id={cid}"
        )
        for line in snippet(ch.text, query).splitlines():
            out.append("    " + line)
        out.append("")
    return "\n".join(out).rstrip() + "\n"


def load_env_file(path: Path) -> None:
    if not path.is_file():
        return
    for raw in path.read_text(encoding="utf-8", errors="replace").splitlines():
        line = raw.strip()
        if not line or line.startswith("#") or "=" not in line:
            continue
        key, val = line.split("=", 1)
        key = key.strip()
        val = val.strip().strip('"').strip("'")
        if key and key not in os.environ:
            os.environ[key] = val


def env_or(name: str, default: Optional[str] = None) -> Optional[str]:
    return os.environ.get(name, default)


def cmd_index(args: argparse.Namespace) -> int:
    root = Path(args.root).resolve()
    db_path = Path(args.db).resolve()
    db_path.parent.mkdir(parents=True, exist_ok=True)
    load_env_file(Path(args.env_file)) if args.env_file else load_env_file(Path(__file__).resolve().parent / ".env")
    api_key = env_or("OPENCODE_API_KEY", args.api_key)
    base_url = args.base_url or env_or("OPENCODE_BASE_URL", DEFAULT_BASE_URL) or DEFAULT_BASE_URL
    model = args.model or env_or("PROTOFIRE_RAG_MODEL", DEFAULT_MODEL) or DEFAULT_MODEL

    db = RagDB(db_path)
    if args.embed_only:
        if not db_path.is_file():
            print(f"error: no index at {db_path}; build one first", file=sys.stderr)
            return 2
        db.init_schema()
        ids, chunks = db.all_chunks()
        if not chunks:
            print(f"error: {db_path} has no chunks", file=sys.stderr)
            return 2
        if args.dry_run:
            print(f"embedding-only: {len(chunks)} chunks from {db_path}")
            return 0
        print(f"embedding-only: {len(chunks)} chunks from {db_path}", flush=True)
    else:
        t0 = time.time()
        chunks = collect_chunks(root, commit_limit=args.commits, max_files=args.max_files)
        if args.dry_run:
            print(f"root: {root}")
            print(f"chunks: {len(chunks)}")
            kinds: Dict[str, int] = {}
            for ch in chunks:
                kinds[ch.kind] = kinds.get(ch.kind, 0) + 1
            print("kinds:", ", ".join(f"{k}={v}" for k, v in sorted(kinds.items())))
            for ch in chunks[:5]:
                print(f"  {ch.path}:{ch.start}-{ch.end} ({ch.kind} {ch.symbol}) {len(ch.text)} chars")
            return 0
        # The index is a snapshot: a rebuild is the safe default when the tree
        # moved.  `--embed-only` is the additive path.
        db.reset()
        ids = db.insert_chunks(chunks)
        print(f"indexed {len(chunks)} chunks into {db_path} ({time.time()-t0:.1f}s)")

    if args.no_embeddings:
        print("embeddings: skipped (--no-embeddings)")
        print("stats:", db.count())
        return 0
    if not api_key:
        print("error: OPENCODE_API_KEY is not set; set it or pass --api-key", file=sys.stderr)
        return 2
    models = [model]
    fallback = (args.fallback_model or "").strip()
    if fallback and fallback not in models:
        models.append(fallback)
    emb = MultiEmbedder(
        base_url=base_url,
        api_key=api_key,
        models=models,
        batch_size=args.batch_size,
        workers=args.workers,
        timeout=args.timeout,
        no_proxy=not args.use_proxy,
        token_budget=args.token_budget,
    )
    print(
        f"embedding {len(chunks)} chunks with {', '.join(models)} "
        f"(batch {args.batch_size}, {args.workers} workers)",
        flush=True,
    )
    t1 = time.time()
    done = 0
    dims_by_model: Dict[str, int] = {}
    texts = [ch.embed_text for ch in chunks]
    for result in emb.run(texts):
        count = result.vectors.shape[0]
        if result.vectors.size:
            dims_by_model[result.model] = int(result.vectors.shape[1])
        db.insert_embeddings(result.model, ids[result.start : result.start + count], result.vectors)
        done += count
        if done <= args.batch_size or done % max(args.batch_size * 8, 1) == 0 or done == len(chunks):
            dims_text = ", ".join(f"{m}={d}d" for m, d in sorted(dims_by_model.items()))
            print(
                f"  {done}/{len(chunks)} chunks, {dims_text}, "
                f"{time.time()-t1:.0f}s, {emb.usage_tokens} tokens",
                flush=True,
            )
    print(
        f"embedded {done} chunks in {time.time()-t1:.1f}s, "
        f"usage {emb.usage_tokens} tokens, {emb.requests_made} requests"
    )
    print("models:", emb.counts)
    print("stats:", db.count())
    return 0


def _open_db(args: argparse.Namespace) -> RagDB:
    db_path = Path(args.db).resolve()
    if not db_path.is_file():
        raise SystemExit(f"index not found: {db_path} (run `rag.py index` first)")
    db = RagDB(db_path)
    db.init_schema()
    return db


def _embedder_from_args(args: argparse.Namespace) -> Optional[Embedder]:
    load_env_file(Path(args.env_file)) if args.env_file else load_env_file(Path(__file__).resolve().parent / ".env")
    api_key = env_or("OPENCODE_API_KEY", args.api_key)
    if not api_key:
        return None
    base_url = args.base_url or env_or("OPENCODE_BASE_URL", DEFAULT_BASE_URL) or DEFAULT_BASE_URL
    model = args.model or env_or("PROTOFIRE_RAG_MODEL", DEFAULT_MODEL) or DEFAULT_MODEL
    return Embedder(
        base_url=base_url,
        api_key=api_key,
        model=model,
        batch_size=1,
        timeout=args.timeout,
        no_proxy=not args.use_proxy,
    )


def cmd_search(args: argparse.Namespace) -> int:
    db = _open_db(args)
    emb = None if args.no_dense else _embedder_from_args(args)
    model = args.model or env_or("PROTOFIRE_RAG_MODEL", DEFAULT_MODEL) or DEFAULT_MODEL
    if emb is None and not args.no_dense:
        print("warning: no OPENCODE_API_KEY; using BM25 only", file=sys.stderr)
    results = search(db, emb, args.query, model, k=args.k, candidate=args.candidate, models=db.models())
    if args.json:
        print(
            json.dumps(
                [
                    {
                        "rank": i + 1,
                        "score": s,
                        "path": ch.path,
                        "start": ch.start,
                        "end": ch.end,
                        "kind": ch.kind,
                        "symbol": ch.symbol,
                        "text": ch.text,
                    }
                    for i, (_, s, ch) in enumerate(results)
                ],
                ensure_ascii=False,
                indent=2,
            )
        )
    else:
        print(format_results(results, args.query), end="")
    return 0


def cmd_context(args: argparse.Namespace) -> int:
    db = _open_db(args)
    emb = None if args.no_dense else _embedder_from_args(args)
    model = args.model or env_or("PROTOFIRE_RAG_MODEL", DEFAULT_MODEL) or DEFAULT_MODEL
    results = search(db, emb, args.query, model, k=args.k, candidate=args.candidate, models=db.models())
    out: List[str] = []
    used = 0
    for rank, (_, score, ch) in enumerate(results, 1):
        header = f"--- [{rank}] {ch.path}:{ch.start}-{ch.end} ({ch.kind} {ch.symbol}) score={score:.4f} ---"
        block = header + "\n" + ch.text.strip() + "\n"
        if used + len(block) > args.max_chars:
            break
        out.append(block)
        used += len(block)
    print("\n".join(out).rstrip() + "\n")
    return 0


def cmd_find_symbol(args: argparse.Namespace) -> int:
    db = _open_db(args)
    rows = db.find_symbol(args.name, limit=args.limit)
    if not rows:
        print(f"no symbol matched {args.name!r}", file=sys.stderr)
        return 1
    for i, ch in enumerate(rows, 1):
        print(f"[{i}] {ch.path}:{ch.start}-{ch.end} ({ch.kind} {ch.symbol})")
    return 0


def cmd_stats(args: argparse.Namespace) -> int:
    db = _open_db(args)
    stats = db.count()
    stats["models"] = db.model_counts()
    print(json.dumps(stats, ensure_ascii=False, indent=2))
    size = Path(args.db).resolve().stat().st_size
    print(f"db: {Path(args.db).resolve()} ({size/1024/1024:.1f} MiB)")
    return 0


def cmd_eval(args: argparse.Namespace) -> int:
    db = _open_db(args)
    emb = _embedder_from_args(args)
    model = args.model or env_or("PROTOFIRE_RAG_MODEL", DEFAULT_MODEL) or DEFAULT_MODEL
    questions = []
    for line in Path(args.questions).read_text(encoding="utf-8").splitlines():
        line = line.strip()
        if line and not line.startswith("#"):
            questions.append(json.loads(line))
    if not questions:
        print("no questions", file=sys.stderr)
        return 2
    hits = 0
    rr = 0.0
    for q in questions:
        expected = q.get("expect", [])
        results = search(
            db, emb, q["q"], model, k=args.k, candidate=args.candidate, models=db.models()
        )
        rank = None
        for i, (_, _, ch) in enumerate(results, 1):
            if any(e in ch.path for e in expected):
                rank = i
                break
        if rank:
            hits += 1
            rr += 1.0 / rank
        print(f"{'PASS' if rank else 'FAIL'} rank={rank or '-'} {q['q']}")
        if args.verbose:
            for i, (_, _, ch) in enumerate(results, 1):
                print(f"    {i}. {ch.path}:{ch.start} {ch.symbol}")
    n = len(questions)
    print(f"\nrecall@{args.k}: {hits}/{n} = {hits/n:.3f}")
    print(f"MRR: {rr/n:.3f}")
    return 0


def build_parser() -> argparse.ArgumentParser:
    p = argparse.ArgumentParser(description="Protofire hybrid code search")
    sub = p.add_subparsers(dest="cmd", required=True)

    def common(sp: argparse.ArgumentParser) -> None:
        sp.add_argument("--db", default=str(DEFAULT_DB))
        sp.add_argument("--model", default=None)
        sp.add_argument("--base-url", default=None)
        sp.add_argument("--api-key", default=None)
        sp.add_argument("--env-file", default=None)
        sp.add_argument("--timeout", type=int, default=180)
        sp.add_argument("--use-proxy", action="store_true", help="honour HTTP(S)_PROXY (default: direct)")

    pi = sub.add_parser("index", help="build the index")
    common(pi)
    pi.add_argument("--root", default=str(DEFAULT_ROOT))
    pi.add_argument("--commits", type=int, default=300)
    pi.add_argument("--max-files", type=int, default=None)
    pi.add_argument("--batch-size", type=int, default=64)
    pi.add_argument("--workers", type=int, default=4)
    pi.add_argument(
        "--token-budget",
        type=int,
        default=6000,
        help="estimated input tokens per request (safe for an 8k-context model)",
    )
    pi.add_argument(
        "--embed-only",
        action="store_true",
        help="add embeddings to an existing index without rebuilding its chunks",
    )
    pi.add_argument(
        "--fallback-model",
        default="gemini-embedding-2",
        help="model used for a batch the primary cannot serve (empty to disable)",
    )
    pi.add_argument("--no-embeddings", action="store_true")
    pi.add_argument("--dry-run", action="store_true")
    pi.set_defaults(func=cmd_index)

    ps = sub.add_parser("search", help="ranked results with citations")
    common(ps)
    ps.add_argument("query")
    ps.add_argument("-k", type=int, default=8)
    ps.add_argument("--candidate", type=int, default=50)
    ps.add_argument("--json", action="store_true")
    ps.add_argument("--no-dense", action="store_true")
    ps.set_defaults(func=cmd_search)

    pc = sub.add_parser("context", help="prompt-ready context block")
    common(pc)
    pc.add_argument("query")
    pc.add_argument("-k", type=int, default=6)
    pc.add_argument("--candidate", type=int, default=50)
    pc.add_argument("--max-chars", type=int, default=24000)
    pc.add_argument("--no-dense", action="store_true")
    pc.set_defaults(func=cmd_context)

    pf = sub.add_parser("find-symbol", help="look up a symbol without embeddings")
    common(pf)
    pf.add_argument("name")
    pf.add_argument("--limit", type=int, default=20)
    pf.set_defaults(func=cmd_find_symbol)

    pst = sub.add_parser("stats", help="index counts")
    common(pst)
    pst.set_defaults(func=cmd_stats)

    pe = sub.add_parser("eval", help="recall@k over eval/questions.jsonl")
    common(pe)
    pe.add_argument("--questions", default=str(Path(__file__).resolve().parent / "eval" / "questions.jsonl"))
    pe.add_argument("-k", type=int, default=8)
    pe.add_argument("--candidate", type=int, default=50)
    pe.add_argument("--verbose", action="store_true")
    pe.set_defaults(func=cmd_eval)

    return p


def main(argv: Optional[Sequence[str]] = None) -> int:
    args = build_parser().parse_args(argv)
    return int(args.func(args))


if __name__ == "__main__":
    raise SystemExit(main())
