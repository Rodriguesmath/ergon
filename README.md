# `ergon`

**Capability-gated action DSL and zero-DSL parallel JSON/DAG batch executor for LLM agents (Rust, `v0.2.0`).**

`ergon` complements code localization engines (such as [`zincos`](https://github.com/Rodriguesmath/zincos)) by executing multi-step read/grep/edit/check workflows safely inside a bounded hardware thread pool with automatic spill-to-disk and an optional capability-gated DSL (`WAL` journal + SHA-256 plan cache).

## Modes

1. **`ergon batch` (recommended for zero-shot agents):** reads JSON from stdin, runs independent steps in parallel across `min(ready, cores)` threads, respects `"after"` DAG dependencies (with cycle detection & `fail_fast`), caps pipe capture at `4 MB`, enforces a `60s` default timeout, and spills large outputs (`>40 lines / 3 KB`) to `.ergon/spill/<id>.log`.
   - In-process verbs (zero `fork/exec`): `read` (`lines: "a-b" | "a" | "a-"`), `grep`, `ls`, `exists`, atomic `write`, atomic `replace` (unique anchor by default, optional `"all": true`).
   - Direct `cmd` execution (`argv` array, no shell string, `stdin=null`, concurrent pipe draining).
2. **`ergon run <file>` (capability-gated DSL):** closed grammar (`SPEC.md`), explicit `effects:` header, `fsync` WAL journal, replay/resume (`ergon resume`), and `E34` `[barrier:use]` hints.
3. **`ergon mcp` (stdio JSON-RPC 2.0):** hardened server exposing two compact tools (`ergon_batch` and `run`), handling `ping`, `resources/list`, and strict `-32700`/`-32600`/`-32601`/`-32602` errors.
4. **`ergon spill <ref> [a-b]`:** safe pass-by-reference slice reader restricted to `.ergon/spill/` (rejects `..`, `\`, absolute paths, and symlink escapes).

## Build & Test

```bash
cargo test --locked
cargo build --release --locked
install -m 755 target/release/ergon ~/.local/bin/ergon
```

## Example (`ergon batch`)

```bash
printf '%s\n' '{
  "cwd": ".",
  "spill": true,
  "fail_fast": true,
  "steps": [
    {"id": "ls", "ls": "src"},
    {"id": "g", "grep": "fn main", "path": "src"},
    {"id": "t", "cmd": ["cargo", "test", "--locked", "-q"], "after": ["ls", "g"]}
  ]
}' | ergon batch
```

## Empirical Notes (Honest Evaluation)

- **Paired blind `E1–E4` (`n=4`, `Model=flash`, real API tokens):**
  - `ergon` **DSL v1** lost `0/4` (`+72.6% in+out`, `12` parse errors) due to zero-shot DSL syntax tax.
  - **`ergon batch` v2** (JSON stdin) won **`4/4`** on `in+out` (**`-62.9%`**) and tool calls (**`-56.0%`**, `25 → 11`, **`0` errors**), `-15.0%` total incl. cache.
- **Adversarial `A1–A4`:** When a single chained bash command (`cmd1 && cmd2`) already suffices, native bash is simpler and cheaper; use `ergon batch` when collapsing multiple separate reads/greps/atomic edits or running DAGs with timeouts.
- **Throughput:** 16-step mixed DAG (`5 read + 5 grep + 5 ls + 1 git after deps`) executes in **`2.43 ms`** warm (`4.3 MB` fat-LTO stripped binary).

## License

MIT — see [`LICENSE`](LICENSE).
