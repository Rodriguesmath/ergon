# SPEC ergon v0.1 — DSL de ações para agentes LLM (contrato congelado)

Codinome provisório: **ergon** (ἔργον, "ação"). Renomeável; o contrato abaixo independe do nome.
DNA zincos: binário único, offline, zero deps, state em `.ergon/`.

Programador = LLM. Consumidor = LLM. Cada decisão cita a síntese (`~/lang-research/SYNTHESIS.md` §D1-D24).

---

## 0. Princípios inegociáveis

1. **1 linha = 1 efeito** (§D1, §D6). Zero imports, zero cerimônia.
2. **Frame fechado**: efeito não declarado em `effects:` não existe (§D8, §D9). Grants são capacidades: verbo sem grant não parseia.
3. **Falha de parse precede side-effect**: API hallucinada = erro de parse, nunca crash tardio (§D19, §D22).
4. **Return tipado obrigatório** (§D24): todo script devolve valor; >15 linhas vira arquivo spill + referência.
5. **Erro = API**: formato fixo `{line, rule, expected, got, blocked_effect, fix_hint}` (§D21).
6. **Journal = fonte de verdade**: append-only, fsync antes do efeito, replay/resume (§D13-D15, §D18).
7. **Custo de token é métrica de design** (§D6): delimitadores mínimos, verbos com inicial única.
8. **Dialeto fechado**: o que não está nesta spec não existe e rejeita em parse (§D1; lição Wile A25).

---

## 1. Pipeline de execução

```
parse → efeitos (por linha) → grants (header × linhas) → conflitos (parallel/escrita)
     → dry-run (plano JSON) → gate de aprovação → execução com journal → return
```

Códigos de saída: `0` ok · `1` assert falhou (falha de objetivo) · `2` verbo falhou (falha de ação: código≠0, IO, http, budget) · `3` parse/grant/conflito (nunca executou; nada rolou) (§D22, A14).
Budget excedido = code `2` com `rule: "budget"`.

---

## 2. Gramática (EBNF canônica — única fonte; `ergon grammar` emite EBNF/GBNF)

```
script   ::= header stmt+ return
return   ::= "return" expr NL
header   ::= "lang:" INT "effects:" "[" effect* "]" [ "budget:" DUR ]
effect    ::= "exec" [ ":" WORD [ "*" ] ]
           | "read"  ":" GLOB
           | "write" ":" GLOB
           | "http"  ":" HOST
stmt      ::= ( verb | parallel ) [ "->" IDENT ] NL
verb      ::= exec_ | read_ | write_ | http_ | assert_
exec_     ::= "exec" SLOT+ guard*
read_     ::= "read" SLOT pipe* guard*
write_    ::= "write" SLOT ( "=" | "+=" ) expr guard*
           | "write" SLOT "replace" SLOT "with" SLOT guard*
http_     ::= "http" METHOD SLOT [ "json" expr ] pipe* guard*
assert_   ::= "assert" "not"? expr OP expr
parallel  ::= "parallel" "[" ( IDENT ":" stmt )+ "]"
guard     ::= "@" ( "retry" INT | "budget" DUR | "when" expr )
pipe      ::= "|" ( "." | path | "length" )
expr      ::= ( literal | "$" IDENT path? ) pipe*
literal   ::= INT | FLOAT | STRING | "true" | "false" | "null" | map
map       ::= "{" ( ( IDENT | STRING ) ":" expr )* "}"
path      ::= ( "." IDENT | "[" INT "]" | "[]" )+
OP        ::= "==" | "!=" | "<" | "<=" | ">" | ">=" | "contains" | "like"
```

Notas léxicas:
- **Uma regra de quoting**: slot com espaço ou caractere sintático (`"`, `[`, `]`, `{`, `}`, `|`, `->`, `#`) vira STRING entre aspas duplas. Escapes — conjunto fechado de 3: `\"`, `\\`, `\$`. Nada mais é escape (lição `rc`, §D3/D29).
- **`$` interpola SEMPRE** (dentro e fora de aspas): `$ident` = variável; `\$` = `$` literal. Sem word-splitting: `$v` string = 1 elemento de argv; `$v` lista = N elementos (§D3/D28).
- Slots não-quotados em posição de expr: só INT/FLOAT/`true/false/null`/`$ident`; bareword = erro com fix_hint `"aspas faltando"` (§D21).
- Tokenização: `->` só é bind quando cercado de espaço (evita colisão com flags `-x`; fronteira de token testada no motor — §D7, C07).
- Palavras reservadas (não podem ser IDENT): os 6 verbos + `return`, `parallel`, `effects`, `lang`, `budget`, `retry`, `when`, `json`, `replace`, `with`, `length`, `not`, `contains`, `like`.
- Comentários: linha iniciada por `#`. Sem comentário inline (1 linha = 1 efeito, sem ruído).
- Pipes **encadeáveis**, aplicados da esquerda para a direita: `read x | . | .version | length`.
- `| .` (ponto sozinho) = **parse JSON explícito** do valor atual (string → valor tipado); erro se o conteúdo não for JSON, com fix_hint `"conteúdo não é JSON"`.
- `| .a.b` = navegação; mantém coerção JSON implícita quando o valor é string (compat, §D26).
- `| length` = **caracteres sobre string (sempre, sem coerção)**, itens sobre list, chaves sobre map, 0 sobre null. Para contar itens de JSON: `read x | . | length` — a regra é explícita e não surpreende.
- Terminais: `INT/FLOAT` padrão; `DUR ::= INT ("s"|"m"|"h")`; `HOST` = hostname sem esquema e sem path; `GLOB`: `*` = um nível, `**` = qualquer profundidade, sem curinga = literal exato; `SLOT` = um token livre (path, flag, URL, bareword) sem produção gramatical interna — slot não é responsabilidade do parser (§D4; NL2Bash).

---

## 3. Tipos

`string` · `number` (INT/FLOAT) · `bool` · `null` · `list` · `map`. Inferência total, zero anotações (§D6, A29).
Coerções: argv aceita `string|number|list<string|number>`; estruturas em argv = erro com fix_hint `"extraia com | .path"`. Pipeline `| .a.b` sobre string = coerção JSON do conteúdo; falha = erro runtime `code 2`, fix_hint `"conteúdo não é JSON"` (§D26 dataflow C26; sem mágica silenciosa).

---

## 4. Verbos — contrato por verbo (assinatura · efeito · retorno · falhas)

### exec
```
exec SLOT+ @guards? -> r?
```
- Roda argv (nunca shell string — sem interpolação de comando; §D3).
- Efeito: `exec:argv0`. Grant `exec` (qualquer) ou `exec:prefix*` — argv[0] sem grant = code `3`.
- Retorno: `{out: string, err: string, code: number, ms: number}`.
- Falha de ação: nunca aborta por `code != 0` — o valor carrega o código; quem decide é `assert` (separação ação/objetivo, §D22). Aborta só em: impossibilidade de spawn (argv0 inexistente) ou budget → code `2`.
- `out`/`err` truncados a 15 linhas no retorno inline; restante em spill (§D24; SWE-agent B06).

### read
```
read PATH pipe? -> r      (bind obrigatório)
```
- Efeito: `read:path`. Texto puro (binário: fora do v0 — decisão aberta).
- Retorno: `string`; com pipes: valor transformado (parse explícito `| .`, navegação `| .a`, ou `length`).

### write
```
write PATH = expr          # replace-or-create
write PATH += expr         # append (string)
write PATH replace ANCORA with NOVA   # edição por âncora de conteúdo
```
- Efeito: `write:path`. Grant por glob; **paths: apenas relativos limpos — sem segmentos `.`/`..`, sem absoluto** (chokepoint `glob_match`: path sujo não casa grant algum).
- Edição: âncora exata, match único. 0 matches OU >1 matches = falha explícita `code 2` com `fix_hint` apontando ocorrências — nunca fuzzy, nunca aplicar por adivinhação (§D23; D36/D37/D38).
- Retorno: `{path, bytes, mode: "create"|"replace"|"append"|"edit"}`.

### http
```
http METHOD URL [json expr] pipe? -> r    (bind obrigatório; METHOD ∈ GET POST PUT PATCH DELETE HEAD)
```
- **HTTPS only** no v0 (§D16 security smells, D27). URL sem esquema = https implícito; `http://` aceito SOMENTE em loopback (`127.0.0.1`, `localhost`, `::1`) **com re-check do IP resolvido** — remoto plain-http = code `3` em runtime (validação no momento do uso, §D11); ranges 169.254.0.0/16 (cloud metadata) e 0.0.0.0/8 bloqueados.
- Efeito: `http:host`. Grant por host.
- `json expr`: body JSON serializado no parse (validação antes de enviar), `content-type: application/json`.
- Retorno: `{status: number, json: any|null, ms: number}`. Timeout default 30s; `@budget` sobrepõe.

### assert
```
assert [not] expr OP expr
```
- Zero efeitos. Oráculo executável: compara valores em runtime (§D22).
- Ops: comparações + `contains` (substring | elemento de lista | chave de map) + `like` (**glob, nunca regex** — C34/C35).
- Falha = code `1`, journal registra, script aborta. Sem bind.

### parallel
```
parallel [
  nome1: stmt
  nome2: stmt @guard
] -> rs                  (bind obrigatório)
```
- Retorno: map por nome de branch: `$rs.nome2.code`.
- **Conflito de escrita entre branches = code `3`** no parse (§D12; A33/A38).
- Cada branch enxerga idents externos (leitura); branches não rebindam idents entre si. Ordem de conclusão é não-determinismo gravado no journal; merge por nome é determinístico (§D17/A40; §D14/D19).

**Guards** (em qualquer verbo com efeito): `@retry N` (0-3; backoff fixo 250ms·2^n, sem aleatoriedade) · `@budget DUR` (deadline por verbo; herda header se omitido) · `when expr` (skip sem efeito; registrado no journal como `skipped`).

**Bindings**: `-> ident` cria ident novo; **rebinding = code `3`**. Referência a ident não declarado = code `3` (checagem online de variáveis — Synchromesh C03).

---

## 5. Return e spill

`return expr` obrigatório (última linha). stdout do `run`:
```json
{"code":0, "steps":6, "run":"r-9f2c", "return":{...}, "spill":[".ergon/runs/r-9f2c/step5.out"]}
```
Valor do return >15 linhas ou >2 KB → spill em `.ergon/runs/<id>/` + referência no return (pass-by-reference, §D24).

---

## 6. Formato de erro (fixo, único)

```json
{"line":7, "rule":"assert", "expected":"$r.code == 0", "got":"code=1",
 "blocked_effect":"write:dist/*", "fix_hint":"inspecione $r.err e reaplique com @retry"}
```
`rule` ∈ `parse|grant|conflict|rebind|var|gate|assert|exec|read|write|http|budget|journal`.
Todo erro cita a linha, a regra violada e o conserto de 1 passo (§D21; A31 Becker, D35, C29, C38). Parse errors nunca têm side-effect: `blocked_effect` lista o que NÃO rolou.

---

## 7. Journal (JSONL append-only)

Linha por efeito, **fsync antes de aplicar** (WAL, §D13/D21):
```json
{"seq":1, "step":2, "verb":"exec", "effect":"exec:cargo", "args_hash":"sha256:…",
 "attempt":1, "started":"…", "ended":"…", "nondet":{"order":2},
 "result":{"code":0, "ms":2103}, "spill":null}
```
- `args_hash` = dedupe key do passo: o loop interno de `@retry` nunca aplica efeito 2x (§D15/D23).
- Checkpoint a cada passo (EROS §D14/D12): `{idents e valores|spill-refs, seq}` → `resume --from N` recarrega o checkpoint N-1 e re-executa a partir de N — re-execução é decisão explícita do agente (efeitos de 1..N-1 permanecem aplicados no mundo externo; dedupe não silencia um `--from`).
- Replay: re-execução reproduz journal byte-a-byte exceto nondet gravado (rr §D14/D19).

---

## 8. CLI (binário único, auto-documentado)

```
ergon run <file> [-y]          # gate interativo no plano; -y aprova
ergon dry <file>                # plano JSON: efeitos por linha, grants, conflitos, gates
ergon resume <file> --from N [@retry k]
ergon journal <run-id> [--filter verb=exec] [--from N]
ergon grammar [--format ebnf|gbnf]   # gramática EMBUTIDA p/ decode restrito do agente
ergon verbs                       # doc viva: contrato de cada verbo + catálogo de erros
```
`ergon grammar --format gbnf` fecha o ciclo: EBNF canônica única → decodificação restrita do gerador + parser do runtime + doc (§D19/D20; SynCode C05, Grammar Prompting C16, Text2DSL C31). Doc de verbos embutida = anti-hallucinação de API (Gorilla B16, Hsieh B17, Jain B19).
Gate: aprovação por plano (grant × efeito), dry-run diff estrutural (§D10/D13).

---

## 9. Exemplos canônicos (= fixtures de conformance do futuro interpretador)

```bash
# 1. build + test (efeito exec prefixado)
lang: 1
effects: [exec:cargo*]
exec cargo build --release -> b
assert $b.code == 0
exec cargo test -> t
assert $t.code == 0
return {tests: $t.out}

# 2. read → write (paths jq, grant read/write)
lang: 1
effects: [read:Cargo.toml, write:dist/*]
read Cargo.toml | .package.version -> v
write dist/VERSION = $v
return $v

# 3. http GET + pipe
lang: 1
effects: [http:api.github.com, write:dist/*]
http GET api.github.com/repos/Rodriguesmath/zincos/releases/latest | .tag_name -> tag
write dist/TAG = $tag
return $tag

# 4. http POST com map literal
lang: 1
effects: [http:status.example.com]
http POST status.example.com/v1/report json {status: "ok", build: "main-42"} -> r
assert $r.status == 201
return {posted: true}

# 5. edição por âncora de conteúdo
lang: 1
effects: [write:src/config.rs]
write src/config.rs replace "TIMEOUT_SECS: 30" with "TIMEOUT_SECS: 60"
return "edited"

# 6. parallel nomeado
lang: 1
effects: [exec:make*]
parallel [
  unit: exec make test-unit
  e2e: exec make test-e2e @budget 120s
] -> rs
assert $rs.unit.code == 0
assert $rs.e2e.code == 0
return {unit: $rs.unit.code, e2e: $rs.e2e.code}

# 7. guards: retry + budget
lang: 1
effects: [exec:flake-runner*, read:target/report.json]
exec flake-runner --rerun-failed @retry 3 @budget 90s -> f
assert $f.code == 0
read target/report.json | .summary.passed -> p
return $p

# 8. assert negativo + glob (like, nunca regex)
lang: 1
effects: [read:build.log]
read build.log -> log
assert not $log contains "error:"
return {clean: true}

# 9. inspeção read-only (read declarado; zero efeitos de escrita)
lang: 1
effects: [read:package.json]
read package.json | .dependencies -> deps
assert $deps contains "zincos"
return $deps

# 11. pipes encadeados: parse JSON explícito + length de itens
lang: 1
effects: [read:lista.json, write:out.txt]
read lista.json | . | length -> n
write out.txt = $n
return $n

# 10. fluxo de falha → resume (CLI)
# ergon dry deploy.e      → plano: 3 efeitos
# ergon run deploy.e       → code 2 no passo 2 (http 500), journal: 1 efeito aplicado
# ergon resume deploy.e --from 2   → dedupe via args_hash, aplica 2-3, code 0
```

---

## 10. Fora do v0 (recusado em parse — dialeto fechado)

`if/else` (decisão fica no agente; `when` cobre skip) · loops (map = `parallel`) · funções/subrotinas (A09) · mutação de idents · regex (C34/C35) · imports/plugins (§D1) · env/cwd como autoridade implícita (§D9/D10) · plain-http (§D16) · shell string no exec (§D3) · unified diff (§D23).

## 11. Decisões abertas

1. Nome definitivo.
2. `read` binário (`--raw`?).
3. Compensação automática estilo Sagas (§D16) — v0 usa resume; compensação manual declarável é candidata ao v1.
4. Exposição MCP: tese `run(script)` como ferramenta única (colapsa N tool-schemas — B35, §0 tese).
5. Default de timeout http (30s) e limites de spill.
6. Header `lang` implícito vs obrigatório (v0: obrigatório — replay exige pin).

## 12. Registro de decisão: binário AOT, script interpretado

| Camada (script típico, 15 stmts) | Custo | % wall-clock |
|---|---|---|
| Efeitos (exec/http/read/write) | 10³–10⁶ ms | >99,99% |
| Startup binário + parse | 1–10 ms | <0,1% |
| Avaliação da linguagem | <1 ms | ~0% |

- Compilar o **script** (codegen LLVM/cranelift): economiza <1 ms, custa 50–500 ms de compilação + linker offline + matriz de alvo + não-determinismo no replay (§D22) → **líquido negativo**. O limite de velocidade do script é o efeito dele, não a linguagem.
- Compilar a **ferramenta**: binário estático AOT (DNA zincos) — startup ~ms, zero venv/pip (o rival Python paga segundos de ambiente antes do primeiro efeito).
- O produto da "compilação" é o **plano**: parse → efeitos → agendamento estático (§D12, SDF A38), cacheável por `sha256(script)` (§D17) — segundo run pula o parse e vai direto ao gate.
- Gargalo real de wall-clock em fluxo de agente é o **loop de turnos** (gerar → rodar → ler → regenerar), não a avaliação: 1 script = N efeitos em 1 turno, sem re-parse de stdout (CodeAct B01, MINT B30). Análogo direto do zincos: zincos cortou a latência do loop de busca; ergon corta a do loop de ação.
- Gatilho futuro medido (não especulativo): hot-paths nativos/JIT só se benchmark real mostrar avaliação da linguagem >5% do wall-clock de uma classe de tarefa (mitigação v0: builtins nativos + streaming nos pipes).

## 13. Fontes

Decisões → evidências: `~/lang-research/SYNTHESIS.md` (§D1-D24, 152 fontes). Esta spec cita as seções; o rastro completo está lá e em `papers-index.md`.
