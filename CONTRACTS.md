# CONTRACTS.md — Contratos internos do protótipo (FROZEN pelo orquestrador)

Fonte de verdade semântica: `SPEC.md`. Este arquivo congela **interfaces e decisões de implementação**. Arquivos FROZEN (ninguém além do orquestrador edita): `Cargo.toml`, `src/lib.rs`, `src/types.rs`, `src/main.rs`, `CONTRACTS.md`, `SPEC.md`.

## Posse de arquivos (paralelo sem colisão)

| Worker | Arquivos |
|---|---|
| **impl-front** | `src/lexer.rs`, `src/parser.rs`, `src/analyze.rs`, `tests/front.rs` (+ `#[cfg(test)]` inline em seus módulos) |
| **impl-back** | `src/verbs.rs`, `src/runtime.rs`, `src/journal.rs`, `src/spill.rs`, `src/cli.rs`, `tests/back.rs` (+ `#[cfg(test)]` inline) |
| **qa-fixtures** | `tests/fixtures/*.e`, `tests/expected/*.json`, `tests/negatives/*.e`, `tests/negatives/CASES.md`, `tests/conformance.py`, `tests/serve.py` |

Regra inegociável: **só escrever nos próprios arquivos**. Se um stub alheio bloqueia (ex.: back precisa de `parse` para testes), NÃO editar o alheio — testes do back constroem AST à mão (`crate::types::*`), testes do front não executam nada.

## API pública congelada

```rust
// parser.rs (FRONT)
pub fn parse(src: &str) -> Result<Script, ErrJson>;
pub fn grammar_ebnf() -> &'static str;   // texto EBNF da SPEC §2
pub fn grammar_gbnf() -> &'static str;   // tradução GBNF da mesma EBNF
// analyze.rs (FRONT)
pub fn analyze(s: &Script) -> Plan;      // nunca pânico; erros entram em Plan.errors
// runtime.rs (BACK)
pub use crate::types::RunOpts;
pub fn run(script: &Script, plan: &Plan, opts: &RunOpts) -> RunResult;
pub fn resume(script: &Script, plan: &Plan, from_step: usize, opts: &RunOpts) -> RunResult;
// cli.rs (BACK) — exit codes: 0 ok, 1 assert, 2 verbo, 3 parse/gate
pub fn cli_main(args: Vec<String>) -> i32;
```

## Decisões congeladas (além da SPEC)

1. **Steps**: só statements top-level são steps (1-indexed). `return` NÃO é step. `parallel` = 1 step com `Sched::Par(nomes)`.
2. **Efeito por verbo** (string em `PlanStep.effect` e `JournalRecord.effect`):
   `exec:<argv0>` · `read:<path>` · `write:<path>` · `http:<host>` · `assert` · `parallel`.
3. **Grants estáticos**:
   - `exec`: argv[0] literal → checa `ExecPrefix` via `glob_match` (prefixo sem `/`). argv[0] não-literal (var) → exige `ExecAny`; senão erro `grant` code 3 com fix_hint `{"exec": "*"} added to effects`.
   - `read/write`: path literal → checa glob do grant; path com var → exige glob `**` (read: `**`; write: `**`); senão erro `grant`.
   - `http`: URL literal → extrai host → exige `HttpHost(host)` exato; URL com var → erro `grant` (MVP: http exige URL literal).
   - `write`/`http` presentes no plano → entram em `Plan.gates` (strings `write:<path>` / `http:<host>`).
4. **Conflitos** (analyze): dois `write` em branches irmãs de `parallel` com paths cujos globs de grant se cruzam OU paths literais iguais → `Plan.conflicts` + erro rule `conflict`. Sequencial mesmo path: permitido (plan lista ambos).
5. **Vars/rebind** (analyze): escopo linear top-level + binds locais por branch. Regras: uso de var indefinida → rule `var`; rebind de ident top-level ou entre branches irmãs → rule `rebind`; `when`/assert/ret/exprs referenciam só idents visíveis antes da linha.
6. **Léxico**: aspas duplas = 1 regra de quoting; escapes exatamente `\"`, `\\`, `\$`; `$ident` interpola em qualquer lugar (`\$` = literal); `->` só é bind cercado de espaço; `#` commenta até EOL (apenas no início da linha? NÃO: `#` inicia comentário em qualquer ponto da linha, desde que fora de aspas); `@` sigil de guard; strings multiline NÃO existem.
7. **Números**: INT/FLOAT decimais; sem notação científica. **DUR**: `INT` + `s|m|h` → `BudgetMs` (ms).
8. **Guards**: `@retry N` (N ≤ 3; backoff fixo 250ms·2^(n-1), sem jitter); `@budget DUR` (por verbo; herda header se omitido); `when` avalia ANTES do verbo: falso → step registrado no journal com `result: {"skipped": true}` e sem efeito. `when` não anula `assert` puro (assert aceita guards? NÃO — grammar: assert não tem guards).
9. **exec**: argv resolvido de Values (string → 1 elem; lista → N elems; coercão string|number apenas; outro tipo → erro rule `exec` code 2 com fix_hint `extract with | .path`). Código ≠ 0 NÃO aborta (valor carrega `code`). Aborta em: spawn impossível (argv0 inexistente) ou budget → code 2 rule `exec`/`budget`. Timeout: spawn + poll `try_wait` a 10ms + kill no deadline (std::process). `out`/`err` truncados: 15 linhas E 2KB no valor; resto em spill. Retorno `{out, err, code, ms}`.
10. **write**: `Set` = replace-or-create; `Append` = concatena; `Replace` = âncora exata, exatamente 1 ocorrência (0 ou ≥2 → erro rule `write` code 2 com contagem no `got`). TOCTOU: runtime re-checa `glob_match` do grant no momento do uso. Retorno `{path, bytes, mode}`; mode ∈ `create|replace|append|edit`.
11. **http**: rustls 0.23 + webpki-roots (únicas deps além de serde). HTTPS implícito sem esquema; `http://` aceito SOMENTE loopback (`127.0.0.1`, `localhost`, `::1`) — SPEC §4 emenda; remoto plain-http → erro rule `http` code 3 em runtime (parse aceita a forma). Timeout default 30s. Body: `json expr` serializa no runtime (após resolver vars) com content-type application/json. Retorno `{status, json, ms}` (json = Value|Null). Erro de rede/TLS → code 2 rule `http`.
12. **read**: texto UTF-8; pipe `.a` → `Value::from_json` (erro → code 2 rule `read`, fix_hint `"conteúdo não é JSON"`); pipe `length` → Num (string: chars; list: elems; map: keys; null: 0). Binário: fora do v0 (erro se UTF-8 inválido, rule `read`).
13. **assert**: ops numéricos só entre numbers; `==`/`!=` qualquer tipo (structural); `contains`: string→substring, list→elemento, map→chave; `like`: glob_match(pattern=rhs, text=lhs). Falha → code 1, aborta, journal registra o passo com result `{ok:false, expr, got}`.
14. **parallel**: std::thread::spawn por branch + join por nome (ordem de conclusão = nondet gravado como `Value::List` de nomes). Branch vê idents do escopo externo (clone); binds de branch são LOCAIS (só visíveis no branch). Resultado = Map nome→valor-do-branch.
15. **Journal**: `<state_dir>/runs/<run_id>/journal.jsonl` + `checkpoint.json`. Append com `File::sync_all()` ANTES de aplicar o efeito (WAL: gravar registro "started" primeiro? NÃO — v0: grava registro COMPLETO após o efeito com fsync; o fsync-pré-efeito vale para o CHECKPOINT: checkpoint {step, idents/spill-refs} fsync antes de iniciar passo N+1). `args_hash = "sha256:" + hex(sha256(verb + effect + json(args)))` — sha256 std-only (~80 linhas, implementar em journal.rs). Timestamps: epoch ms (SystemTime) — determinismo: replay não depende de TZ.
16. **resume**: recarrega checkpoint N-1 (idents + valores/spill-refs) e re-executa do passo N; passos < N NÃO re-executam; `--from` é decisão explícita (dedupe não silencia). Journal da mesma run_id continua o seq. CLI: `ergon resume <file> --from N [-y]`.
17. **Gate**: `plan.gates` não-vazio && `!opts.approve` → code 3, rule `gate`, stdout = plano JSON + fix_hint `"-y to approve"`.
18. **stdout do run** (micro-schema, 1 linha JSON):
    ok: `{"code":0,"steps":N,"run":"<id>","return":<Value>,"spill":[...]}` — return >15 linhas ou >2KB → spill em `<state_dir>/runs/<id>/step<N>.out` e `return` vira `{"spill":"<path>"}`.
    falha: `{"code":C,"steps":N,"run":"<id>","error":<ErrJson>,"spill":[...]}`.
    dry: `{"plan":<Plan>}` com exit 0 se plan.errors vazio, senão exit 3 E `"errors"` no topo.
19. **CLI** (SPEC §8): `run <f> [-y]` · `dry <f>` · `resume <f> --from N [-y]` · `journal <run-id> [--filter verb=X] [--from N]` (lê journal.jsonl e imprime registros filtrados JSONL) · `grammar [--format ebnf|gbnf]` · `verbs` (doc estática dos 6 verbos + catálogo de erros). state_dir = `.ergon/` no cwd. run_id = `"r-" + 6 hex` de (epoch_ms xor pid). Flags inválidas → exit 3 + uso no stderr.
20. **Verificação local (Shift-Left, obrigatória antes de reportar)**: `cargo check && cargo test` com 0 erro; worker back: `cargo build` também (binário liga). Deixar o crate COMPILÁVEL (nunca quebrar a metade alheia — stubs permanecem compilando até serem substituídos).
21. **Sem pânico**: nenhum `unwrap()` em caminho de erro de usuário; todo erro vira ErrJson/RunResult. `except: pass` equivalente proibido (AGENTS §11.3).
22. **Fixtures qa-fixtures**: herméticos — só `/bin/echo`, `/bin/true`, `/bin/false`, `/bin/sh -c`, `/bin/sleep`, `cat`… (nada de cargo/git); http só contra `tests/serve.py` em `127.0.0.1` porta fixa 8123; paths relativos sob tempdir criado pelo harness. Cada fixture: `tests/fixtures/fNN-*.e` + `tests/expected/fNN-*.json` (stdout esperado com `steps`, `return` e — quando determinístico — `error`/`code`). Negativos: `tests/negatives/nNN-*.e` + CASES.md com regra e linha esperadas. Harness `tests/conformance.py`: builda (`cargo build --release`), roda cada caso em tempdir limpo, compara JSON semanticamente (json.load), imprime matriz PASS/FAIL, exit != 0 se falha. Campos não-determinísticos (ms, run, started/ended) são ignorados na comparação (lista allowlist de chaves por caso). Rodar e reportar o que passa NO ESTADO ATUAL (parser ainda stub = tudo de runtime falha — esperado); o harness deve suportar `--skip front`/`--skip back` para validação parcial pré-integração.
