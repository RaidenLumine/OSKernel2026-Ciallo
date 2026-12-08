# Protofire RAG code search

Hybrid retrieval over the Protofire tree: **FTS5/BM25 + dense embeddings +
exact-symbol boost**, with `path:line` citations on every result.  It is meant
for the questions a reader actually asks while editing or debugging:

- “`user_range` 在哪，谁调用它？”
- “`exec` 为什么清 image state？”
- “x86_64 gate 期望的 mount 行是什么？”
- “per-process descriptor numbers 的 RFC 是哪一篇？”

It is **not** a type checker.  For borrow-checker and type errors, `cargo
check` / `rust-analyzer` are still the authority; this tool finds the code,
docs, RFC and commit that explain the answer.

## What is indexed

- `.rs` files, cut at item boundaries (`fn`, `impl`, `struct`, `enum`, `trait`,
  `mod`, `const`, ...), with doc comments and attributes kept with the item;
- `.md` files, cut by heading;
- recent git commits (default 300), one chunk each;
- `vendor/`, `target/`, `.git/` are excluded.

## Quickstart

```sh
export OPENCODE_API_KEY=...          # never commit this

# 1. Fast pass: gemini-embedding-2, 3072-d.  The whole tree takes about 3 minutes.
python3 tools/rag/rag.py index --model gemini-embedding-2 --fallback-model "" \
    --workers 6 --batch-size 64 --db target/rag/index.db

# 2. Quality pass: add qwen3-embedding-8b vectors without touching the chunks.
python3 tools/rag/rag.py index --embed-only --model qwen3-embedding-8b \
    --fallback-model "" --workers 8 --batch-size 64 --token-budget 24000 \
    --db target/rag/index.db

python3 tools/rag/rag.py search "user_range 用户指针校验"
python3 tools/rag/rag.py context "exec 为什么清 image state"
python3 tools/rag/rag.py find-symbol clear_image_state
python3 tools/rag/rag.py stats
python3 tools/rag/rag.py eval
```

Both models stay in the same SQLite index.  A query embeds once per model
present and the two vector lists are fused, so the search gets qwen3's
multilingual/code strength and gemini's availability without ever comparing
vectors from two spaces.

The index defaults to `target/rag/index.db`, a build product the repository's
ignored-files gate already recognizes.  Keep it there (or pass `--db` outside
the tree) so a local `sh scripts/check-ignored-files.sh` stays clean after an
index build.

The first pass is a snapshot: it resets the chunks and embeds with
gemini-embedding-2.  `--embed-only` adds another model's vectors to the same
chunks.  Re-run the first pass after a large change; re-run the second to keep
the quality vectors current.

A quick dry run (no API calls):

```sh
python3 tools/rag/rag.py index --dry-run
```

A small test index:

```sh
python3 tools/rag/rag.py index --max-files 80 --commits 50
```

## Embedding model

This tree's endpoint (`https://opencode.ai/inference/go/openai/v1`) currently
exposes three embedding models:

| model | dims | context | role |
|---|---:|---:|---|
| `gemini-embedding-2` | 3072 | 8k | **fast pass**; the whole tree in minutes |
| `qwen3-embedding-8b` | 4096 | 32k | **quality pass**; multilingual and code-oriented |
| `text-embedding-3-small` | 1536 | 8k | not authorised for this key (403) during setup |

BGE M3 and voyage-code-4 are **not** in the OpenCode Go catalog; the tool can
use them later through any OpenAI-compatible endpoint by passing `--model`.
The code keeps each model's name in the index, so changing models means
re-embedding the affected pass.

Cost is negligible: the whole tree is roughly 4–6M tokens, and
`qwen3-embedding-8b` is $0.01 / M tokens.  The index itself is local; only the
chunk text sent for embedding leaves the machine.  If the code must not leave
the host, point `--base-url` at a local embedding server instead.

## Embedding call strategy

The endpoint rate-limits and rejects a request whose inputs exceed the model's
context, so the indexer does not send a fixed number of chunks blindly:

- **Token-aware batches.**  `--token-budget` (default 6000 tokens) caps the
  estimated input per request; `--batch-size` (default 64) caps the chunk count.
  The estimate is `len(text) // 4`, deliberately conservative.
- **Concurrent workers.**  `--workers` (default 4) sends several batches at
  once.  Each worker creates its own HTTP session, so a slow request does not
  serialize the rest.
- **Retry with backoff.**  429/5xx responses are retried with exponential
  backoff, honouring `Retry-After`; a 403/404 is not retried.
- **Split on 400.**  If every model refuses a batch, the batch is split in half
  and retried; a single chunk that still fails is a real error.
- **Per-batch fallback.**  A batch the primary cannot serve is embedded by the
  fallback model and stored under that model's name; a query embeds once per
  model present, and the vector lists are fused.

The two-pass workflow above is the intended default: gemini-embedding-2 is fast
enough to index the tree in one sitting, and qwen3-embedding-8b is added with
`--embed-only` for the queries where multilingual/code semantics matter.

Cost is negligible at this size even at the higher priced models; the design
optimises for a complete, repeatable index rather than for saving tokens.

## Hybrid retrieval

For a query the tool runs:

1. FTS5/BM25 over `path`, `symbol` and `text`;
2. dense cosine over the stored embeddings;
3. reciprocal-rank fusion of the two lists;
4. a small boost when the query token is in the chunk's symbol or path.

That is why exact identifiers (`clear_image_state`) and natural-language
questions (“为什么 exec 要清 image state”) both work.

## MCP server

`mcp_server.py` exposes the same index over stdio:

```json
{
  "mcpServers": {
    "protofire-rag": {
      "command": "python3",
      "args": ["tools/rag/mcp_server.py"],
      "env": {
        "OPENCODE_API_KEY": "oc_sk_...",
        "PROTOFIRE_RAG_DB": "target/rag/index.db"
      }
    }
  }
}
```

Tools: `search_code`, `search_docs`, `find_symbol`, `read_file`,
`recent_commits`.

The paths in the example are relative to the repository root; start the MCP
client with that directory as its working directory.  `python3` is the command
the Linux development host provides.

## Tests

The Python tests are **not** called by `scripts/verify.sh`, `scripts/ci.sh` or
`scripts/check-crate-tests.sh`, so a green repository gate does not cover them.
Install the dependencies and run them directly:

```sh
python3 -m pip install -r tools/rag/requirements.txt
python3 -B -m unittest discover -s tools/rag/tests
```

`-B` keeps `__pycache__` out of the tree, which matters because the repository
integrity gate refuses a nested cache directory.

## Evaluation

`eval/questions.jsonl` holds real questions with expected path fragments.
`rag.py eval` reports recall@k and MRR:

```sh
python3 tools/rag/rag.py eval -k 8
```

Add a question when a retrieval failure wastes real time; that is the cheapest
way to keep the index honest.

## Local one-off measurement (not gated)

One full build of the index at `b366e701`, the tree the tool was written
against; the CI checkout fix in `bbaea395` does not change retrieval:

| item | value |
|---|---:|
| chunks | 10,958 (3,575 fn, 1,403 impl, 2,640 const, 835 doc, 300 commits) |
| gemini-embedding-2 pass | 3.53M tokens, 506 requests, 185 s |
| qwen3-embedding-8b pass | 3.13M tokens, 178 requests, 155 s |
| embeddings stored | 21,916 (two spaces per chunk) |
| index size | 330 MiB |
| eval recall@8 | **20/20 = 1.000** |
| eval MRR | **0.693** |

The eval set is 20 real questions, not a benchmark; a gemini-only index scored
0.850/0.565 before the acronym/stopword query pass, and the dual-model fusion
plus that pass closed the three misses.  These figures are one local run, not a
gate result: the Python tests and `rag.py eval` are not called by
`scripts/verify.sh` or CI, so treat them as a regression baseline, not as a
verified claim about arbitrary queries.

## Files

```text
tools/rag/
├── rag.py             # index, search, context, find-symbol, stats, eval
├── mcp_server.py      # MCP stdio server over the same index
├── eval/questions.jsonl
├── tests/test_chunker.py
├── tests/test_embedding.py
├── requirements.txt
├── env.example
└── .gitignore         # *.db* (index files)
```

## Security

- The API key comes from `OPENCODE_API_KEY` or `--api-key`; never commit it.
- `.env` and the index under `target/rag/` are ignored; it contains source excerpts and
  embeddings, so treat it as private as the repository itself.
- The MCP server logs to stderr only; stdout is the JSON-RPC channel.

## Limitations

- No type checking, borrow checking or macro expansion; use the compiler.
- A snapshot index: code changed after indexing is stale.
- Heading/item chunking is textual, not a full Rust parser; a very unusual
  construct can split badly, and the fix is a smaller chunk or a tree-sitter
  parser later.
- BM25 tokenization is weak for Chinese; dense retrieval carries those queries.
