# Negativos de conformance — CASES.md (qa-fixtures)

Tabela canônica consumida por `tests/conformance.py`: `id | arquivo | regra | linha | exit`.
`regra` = `error.rule` esperado no stdout (SPEC §6); `linha` = `error.line` esperado; `exit` = código de saída do processo (SPEC §1: 1 assert · 2 verbo/budget · 3 parse/grant/conflito/gate).

| id | arquivo | regra | linha | exit |
|----|----------|-------|-------|------|
| n01 | n01-parse-unknown-verb.e | parse | 3 | 3 |
| n02 | n02-parse-no-return.e | parse | 4 | 3 |
| n03 | n03-parse-bareword-expr.e | parse | 3 | 3 |
| n04 | n04-grant-exec.e | grant | 3 | 3 |
| n05 | n05-grant-write.e | grant | 3 | 3 |
| n06 | n06-grant-http.e | grant | 3 | 3 |
| n07 | n07-conflict-parallel-write.e | conflict | 3 | 3 |
| n08 | n08-rebind.e | rebind | 4 | 3 |
| n09 | n09-var-undefined.e | var | 4 | 3 |
| n10 | n10-assert-fail.e | assert | 4 | 1 |
| n11 | n11-exec-spawn-fail.e | exec | 3 | 2 |
| n12 | n12-budget.e | budget | 3 | 2 |
| n13 | n13-write-anchor-0match.e | write | 4 | 2 |
| n14 | n14-http-refused.e | http | 3 | 2 |
| n15 | n15-gate-no-y.e | gate | 0 | 3 |
| n16 | n16-resume-flow.e | assert | 4 | 1 |
| n17 | n17-http-plain-remote.e | http | 3 | 3 |
| n18 | n18-read-pipe-nonjson.e | read | 4 | 2 |

## Cobertura por regra (SPEC §6 enum: parse|grant|conflict|rebind|var|gate|assert|exec|read|write|http|budget|journal)

- `parse`: n01 (verbo inexistente — dialeto fechado), n02 (script sem `return`), n03 (bareword em posição de expr)
- `grant`: n04 (exec sem grant), n05 (write fora do glob), n06 (http sem host no header)
- `conflict`: n07 (write paralelo irmão no mesmo path)
- `rebind`: n08 (`-> x` duas vezes)
- `var`: n09 (`$y` nunca declarada)
- `gate`: n15 (`run` sem `-y` com `plan.gates` não-vazio)
- `assert`: n10 (objetivo falha → exit 1), n16 (resume re-executa passo falho)
- `exec`: n11 (spawn impossível → exit 2)
- `read`: n18 (pipe `.a` sobre conteúdo não-JSON → exit 2)
- `write`: n13 (âncora 0-match → exit 2, arquivo intacto)
- `http`: n14 (conexão recusada → exit 2), n17 (plain-http remoto → exit 3 em runtime, sem rede)
- `budget`: n12 (`@budget 1s` excedido → exit 2, SPEC §1)
- `journal`: sem negativo dedicado — falha de journal não é determinística hermética; coberta por unit-tests do back.

## Notas de execução (decisões do harness, congeladas aqui)

1. **`-y`**: todos os negativos rodam com `-y`, exceto **n15** (que testa exatamente o gate sem `-y`).
2. **Linhas flexíveis**: n02 aceita `error.line` 3 ou 4 (EOF: última linha vs pós-EOF); n15 aceita 0 (plan-level) ou 3 (linha do primeiro gate). Demais linhas são estritas.
3. **Pins exatos de `fix_hint`** (texto congelado): n03 `"aspas faltando"` (SPEC §2); n15 `"-y to approve"` (CONTRACTS #17). Outros campos de `error` (`expected`, `got`, `blocked_effect`) não são comparados — SPEC fixa o formato, não o texto livre.
4. **`stdout.code`** deve igualar o exit do processo em todo negativo (CONTRACTS #18).
5. **Invariantes de disco** ("code 3 = nunca executou; nada rolou", SPEC §1): n05/n07/n15 — arquivos-alvo não podem existir; n13 — âncora 0-match preserva conteúdo original (`cfg.txt` = "alpha beta"); n18 — passo anterior aplicado (`bad.txt` = "nao sou json").
6. **n16 (resume flow)**: fase 1 `run` → exit 1 (assert, linha 4); fase 2 `resume --from 2` → checkpoint 1 recarregado, passo 2 re-executado → exit 1 de novo, journal continua na mesma run (CONTRACTS #16: `--from` é decisão explícita, dedupe não silencia).
7. **Host http sem porta**: SPEC §2 define HOST = hostname sem esquema e sem path — porta não é host. Grants usam `http:127.0.0.1` contra URLs `http://127.0.0.1:8123/...`; efeito `http:127.0.0.1`.
8. **Estado stub (pré-integração)**: parser/cli stub → **exit 3 em TODOS os casos, stdout vazio** — conformance completa falha por design até front+back substituírem os stubs; o harness não crasha (`--smoke` prova o encanamento).
9. **`--skip front`** pula n01–n09 (rejeições estáticas do front); **`--skip back`** pula os demais (positivos + runtime).
