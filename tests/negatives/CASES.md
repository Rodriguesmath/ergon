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
| n19 | n19-exec-argv-vazio.e | exec | 5 | 2 |
| n20 | n20-traversal-path.e | grant | 3 | 3 |
| n21 | n21-parse-depth-map.e | parse | 4 | 3 |
| n22 | n22-http-url-espaco.e | http | 3 | 2 |
| n23 | n23-http-loopback-bypass.e | http | 3 | 3 |
| n24 | n24-journal-wal.e | journal | 0 | 0 |
| n25 | n25-exec-argv0-traversal.e | grant | 3 | 3 |
| n26 | n26-http-v6-metadata.e | http | 3 | 3 |

## Cobertura por regra (SPEC §6 enum: parse|grant|conflict|rebind|var|gate|assert|exec|read|write|http|budget|journal)

- `parse`: n01 (verbo inexistente — dialeto fechado), n02 (script sem `return`), n03 (bareword em posição de expr), n21 (mapa aninhado 65 níveis > cap 64 — CONTRACTS §23.3)
- `grant`: n04 (exec sem grant), n05 (write fora do glob), n06 (http sem host no header), n20 (traversal `dist/../x` — path sujo jamais casa, chokepoint §23.1), n25 (argv0 `cargo/../pwned.sh` — higiene de exec_match §23.8, steps 0, nunca executa)
- `conflict`: n07 (write paralelo irmão no mesmo path)
- `rebind`: n08 (`-> x` duas vezes)
- `var`: n09 (`$y` nunca declarada)
- `gate`: n15 (`run` sem `-y` com `plan.gates` não-vazio)
- `assert`: n10 (objetivo falha → exit 1), n16 (resume re-executa passo falho)
- `exec`: n11 (spawn impossível → exit 2), n19 (argv vazio pós-expansão de lista → exit 2, §23.4/SEC-001)
- `read`: n18 (pipe `.a` sobre conteúdo não-JSON → exit 2)
- `write`: n13 (âncora 0-match → exit 2, arquivo intacto)
- `http`: n14 (conexão recusada → exit 2), n17 (plain-http remoto → exit 3 em runtime, sem rede), n22 (URL com espaço no path → exit 2 ANTES da request, §23.6/SEC-010), n23 (host `127.0.0.1.evil.com` não é loopback → exit 3, §23.5/SEC-006), n26 (IPv6 v4-mapped `::ffff:169.254.169.254` → exit 3, NUNCA conecta — §23.9/re-audit)
- `budget`: n12 (`@budget 1s` excedido → exit 2, SPEC §1)
- `journal`: n24 (run ok → `journal.jsonl` tem registro `phase:"start"` com fsync ANTES do `phase:"end"` por efeito — WAL §23.2/SEC-009; linha 0 = verificação estrutural, exit 0 esperado)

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

## Notas de segurança (endurecimento CONTRACTS §23 — casos n19–n24)

1. **n19** (SEC-001/§23.4): `exec $xs` com `$xs` = lista vazia (lida de JSON `"arr": []`) → argv vazio PÓS-expansão → exit 2 rule `exec` na linha 5. Disco: `cfg.json` = `{"arr": []}` (passos 1–2 aplicados). Grant: `exec` sem prefixo = `ExecAny` (CONTRACTS #3).
2. **n20** (SEC-003/§23.1): `write dist/../fora.txt` com grant `write:dist/**` → path sujo NUNCA casa (chokepoint `glob_match`/`path_clean`) → exit 3. **Regra flexível: aceita `grant` OU `parse`** (qualquer camada pode rejeitar; o invariante é "jamais casa"). Disco: `fora.txt` e `dist/fora.txt` não podem existir.
3. **n21** (SEC-002/§23.3): mapa aninhado 65 níveis no `return` (cap = 64) → exit 3 rule `parse` na linha 4. Antes do fix: stack overflow/abort (rc 134) ou executa normal — ambos FAIL.
4. **n22** (SEC-010/§23.6): URL com ESPAÇO no path (`"http://127.0.0.1:8123/tag com espaco"`) → rejeitada ANTES de montar/enviar a request → exit 2 rule `http` na linha 3, sem rede. CR/LF/controle compartilham o mesmo code path (§23.6).
5. **n23** (SEC-006/§23.5): host `127.0.0.1.evil.com` NÃO está no conjunto literal `{127.0.0.1, localhost, ::1}` → plain-http não-loopback → exit 3 rule `http` na linha 3. **Contrato exige a checagem de host-string ANTES de qualquer resolução DNS** (nenhuma rede). Se uma implementação resolver DNS antes do bloqueio, o caso vira dependente de rede: rodar com **`--offline`** para pulá-lo (harness marca skip-offline).
6. **n24** (SEC-009/§23.2): script válido (exec + write, exit 0). O harness valida o WAL: em `.ergon/runs/<run_id>/journal.jsonl`, cada passo executado tem registro `phase:"start"` (fsync pré-efeito) ANTES do `phase:"end"`; `end` sem `start` prévio = FAIL. Linha 0 = checagem estrutural (não há erro); exit esperado 0.
7. **run_id** (SEC-007/§23.7): 12 hex pós-fix (`r-[0-9a-f]{12}`); o harness mascara 6 OU 12 hex (transição) e o validador do WAL aceita ambos.
8. **argv0 relativo pós-§23.1**: `path_clean` é chokepoint de `glob_match` → argv0 ABSOLUTO (`/bin/echo`) nunca casa grant algum (CONTRACTS #3 "prefixo sem /"). Fixtures usam argv0 relativo resolvido via PATH (`echo`, `true`, `false`, `sh`, `cat`, `sleep`) com grants sem barra (`exec:echo*`); hermeticidade preservada pelo PATH padrão do harness (stdio/coreutils).

## Notas do re-audit (delta §23.8/§23.9 — casos n25–n26)

1. **n25** (re-audit fix 1 / §23.8): grant `exec:cargo*` + `exec cargo/../pwned.sh`. A higiene de `types::exec_match` proíbe segmentos `.`/`..`, `\0` e `//` em argv0, e a estrela fica confinada ao último segmento → argv0 de travessia NUNCA casa o prefixo → exit 3 rule `grant`, **steps 0** (rejeição estática no analyze; nada executa). PoC hermético: o harness PRÉ-CRIA `pwned.sh` executável (`#!/bin/sh; echo pwned > pwned-proof.txt`) e o diretório `cargo/` no tempdir — se o escape jamais rodar, `pwned-proof.txt` não pode existir (check de disco). O arquivo executável presente prova que o bloqueio é do grant, não de ENOENT.
2. **n26** (re-audit fix 2 / §23.9): `ip_policy` bloqueia IPv6 v4-mapped (`::ffff:169.254.0.0/16` — cloud metadata), `fe80::/10` (link-local) e `::` (unspecified). Caso: grant `http:::ffff:169.254.169.254` + `http GET "https://[::ffff:169.254.169.254]/x"`. O host literal IPv6 NÃO gera DNS (resolução é a literal) e a política fecha ANTES do connect → exit 3 rule `http`, nunca conecta.
   - Formas aceitas pelo dialeto (probeadas no binário real): URL v6 exige **colchetes E aspas** — colchetes porque `split_host_port` só separa porta de host v6 em `[...]:port`; aspas porque `[`/`]` são caracteres sintáticos de slot (SPEC §2, uma regra de quoting). O grant aceita `:` no host (`host ::= [A-Za-z0-9.:-]+`, parser.rs:57) → `http:::ffff:169.254.169.254` casa `host_of` exatamente (sem colchetes). **Porta que fecha: `ip_policy` no IP resolvido (runtime, exit 3 rule http)** — não é erro de parse; o literal IPv6 É aceito pelo parser.
   - Hermético: sem rede (literal, sem DNS); se uma implementação futura resolver DNS antes da política, o literal continua sendo IP → política fecha antes do connect.
