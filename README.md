# `ergon`

**High-throughput zero-JSON `@-block` & JSON/DAG batch executor with RAM-first caching and optional capability-gated DSL for LLM agents (Rust, `v0.2.0`).**

`ergon` complements code localization engines (such as [`zincos`](https://github.com/Rodriguesmath/zincos)) by collapsing multi-step write/refactor/test/verify workflows into a single tool call inside a bounded hardware thread pool with a **64 MB mtime-validated `RamCache` (`Arc<str>`)**, **L1/L2 contiguous fast-reject grep**, **FNV-1a context deduplication**, automatic spill-to-disk, and optional `WAL`-journaled DSL.

## Modes

1. **`ergon batch` (`@-block` zero-JSON or JSON stdin):**
   - **Auto-detected `@-block` mode** (minimal output tokens, automatic parallel waves):
     - `@cd <dir>` — sets cwd and **auto-creates `<dir>`**.
     - `@w <path>` — atomic write (raw lines; Python `@decorators` safe). Consecutive `@w` run in parallel.
     - `@s <p1,p2,...>` — atomic multi-line replace (`old\n---\nnew`, `all=true`).
     - `@rn <old> <new> <p1,p2,...>` — 1-line atomic rename across files.
     - `@r <path> [a-b]` — RAM-cached read. Consecutive `@r`/`@g`/`@b` run in parallel.
     - `@g <pat> [path] [ctx=N]` — multi-thread L1/L2 fast-reject grep (`ctx=N` merges spans).
     - `@b <query>` — delegates to `zincos brief <query>` inside the DAG.
     - `@$ <cmd>` / `@! <cmd>` (`allow_fail: true`) — shell exec with `60s` timeout and `4 MB` pipe cap.
   - **JSON mode** (`--text` / `"format":"text"`, `"dedup":true`, `"after":[...]`, `"allow_fail":true`, `"fail_fast":true`, `"spill":true`, `"replace":[...]`, `"content":[...]`, `grep` `ctx`/`count`, `ls` `ext`/`count`).
2. **`ergon mcp` (persistent stdio JSON-RPC 2.0):** zero cold-start server keeping the 64 MB `RamCache` + FNV-1a `seen` context cache warm across turns. Defaults to `format: "text"` and `dedup: true`.
3. **`ergon run <file>` (capability-gated DSL):** closed grammar (`SPEC.md`), explicit `effects:` header, `fsync` WAL journal, replay/resume (`ergon resume`), and `E34` `[barrier:use]` hints.
4. **`ergon spill <ref> [a-b]`:** safe pass-by-reference slice reader restricted to `.ergon/spill/` (rejects `..`, `\`, absolute paths, and symlink escapes).

## Build & Test

```bash
cargo test --locked
cargo build --release --locked
install -m 755 target/release/ergon ~/.local/bin/ergon
```

## Example (`ergon batch` `@-block`)

```bash
ergon batch <<'EOF'
@cd /tmp/work
@w calc.py
def median(xs):
    s = sorted(xs)
    return s[len(s) // 2]
@w test_calc.py
import unittest
from calc import median
class T(unittest.TestCase):
    def test_even(self): self.assertEqual(median([1, 2, 3, 4]), 2.5)
@! python3 -m unittest -v
@s calc.py
    return s[len(s) // 2]
---
    m = len(s) // 2
    return (s[m - 1] + s[m]) / 2 if len(s) % 2 == 0 else s[m]
@$ python3 -m unittest -v
EOF
```

## Benchmarks (Honest Empirical Results)

### 1. Final Blind Test `V9` (`L1` write→test→fail→fix→retest + `L2` git→4 files→`@rn`→grep→diff, cache-symmetric, `Model=flash`)

| Arm | `in` | `out` | `in+out` | `cache` | `total` | `turns` | `tools` | `sec` |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| **Control** | `63,508` | `3,396` | `66,904` | `171,749` | `238,653` | `11` | `17` | `34.0s` |
| **`ergon @-block`** | **`52,521`** | **`2,420`** | **`54,941`** | **`74,541`** | **`129,482`** | **`6`** | **`4`** | **`15.0s`** |
| **Δ** | **`-17.3%`** | **`-28.7%`** | **`-17.9%`** | **`-56.6%`** | **`-45.7%`** | **`-45.5%`** | **`-76.5%`** | **`-55.9%` (`2.27×`)** |

*Note on scope:* For short 1-shot read-only lookups (`L3`), calling `zincos_brief`/native tools directly beats `ergon` on variance/overhead; `ergon` shines on 3+ step write/refactor/test cycles and persistent MCP sessions.

### 2. Systems Latency (600-file `.rs` repo, median)

| Scenario | Baseline | `RamCache` + MT | **L1/L2 fast-reject** | Speedup |
| :--- | ---: | ---: | ---: | ---: |
| CLI `600f 1x grep` | `7.26 ms` | `4.58 ms` | **`4.12 ms`** | **`1.76×`** |
| CLI `600f 4x grep` (same batch) | `7.85 ms` | `6.65 ms` | **`6.26 ms`** | **`1.25×`** |
| **MCP `600f 1x grep` (warm RAM)** | `6.28 ms` | `0.79 ms` | **`0.62 ms`** | **`10.13×` (`-90.1%`)** |

### 3. Persistent `ergon mcp` Context Deduplication (`dedup: true`, `tiktoken/cl100k_base`)

- **2-call identical `read`+`grep`:** `2,041 tok → 35 tok` (**`-98.3%`, `58.3×` smaller**).
- **5-turn edit-and-re-read session (200 `.py` files):** Cold CLI `3,947 tok / 23.66 ms` vs Warm MCP **`1,392 tok / 4.94 ms`** (**`-64.7%` tokens / `2.84×`, `4.79×` faster**).

### 4. Earlier Evaluations

- **Paired blind `E1–E4`:** `ergon` **DSL v1** lost `0/4` (`+72.6% in+out`, `12` parse errors) due to zero-shot DSL syntax tax; zero-DSL `ergon batch` won `4/4` (`-62.9% in+out`, `-56.0%` tools, `0` errors).
- **Head-to-head `ergon batch --text` vs `python3` (4 tasks, median of 7):** **`9.32 ms` vs `114.33 ms` (`12.26×` faster)**.

## License

MIT — see [`LICENSE`](LICENSE).
