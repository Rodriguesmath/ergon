# Ergon — 50 Artigos & Hipóteses de Evolução (`v0.2 → v1.0`)

> **Base documental:** `~/lang-research/SYNTHESIS.md` + `papers-index.md` (códigos `A01–D40` referem-se às entradas já catalogadas) cruzados com o estado atual do `ergon` (`master`, `d8223ca`, 88/88 `cargo test`).
>
> **Status:** `[x]` já implementado e testado · `[ ]` aberto / próximo ciclo · `[!]` oportunidade inédita / diferenciação.

---

## 1. Superfície Sintática, Custo de Token & Decode Restrito (E01–E09)

| ID | Artigo / Fonte (`SYNTHESIS.md`) | Hipótese concreta para o `ergon` | O que soluciona |
|---|---|---|---|
| E01 | **CodeAct** (`B01`) `[x]` | Substituir N tool-calls JSON por 1 script com N efeitos em 1 turno. | Corta turnos, latência e custo de prompt em loops de agente. |
| E02 | **The Bitter Lesson of Tool Calling** (`B04`) `[ ]` | Medir `ergon` vs PTC vs JSON tool-calling em benchmark de 20–30 tarefas reais (não só `t1–t4` em `bench.py`). | Prova empírica de ganho real em taxa de sucesso e tokens. |
| E03 | **Anka** (`C30`) `[ ]` | Criar suite de **~100 tarefas** avaliadas em múltiplos LLMs (parse válido vs acerto semântico). | Fecha o gap de validação exigido por `SYNTHESIS.md` §7. |
| E04 | **Text2DSL** (`C31`) `[x]` | Manter gramática EBNF + spec de verbos embutidas (`ergon grammar`, `ergon verbs`). | Preditor dominante de acurácia zero-shot em DSL nova. |
| E05 | **SynCode** (`C05`) / **XGrammar** (`C04`) `[ ]` | Gerar e testar `.gbnf` / autômato de `ergon grammar --format gbnf` direto em `llama.cpp`/decoder restrito. | Garante **100% de parse válido** (elimina erro sintático). |
| E06 | **Synchromesh** (`C03`) / **ToolDec** (`B18`) `[!]` | Estender máscara de decodificação restrita com **árvore de efeitos/grants do header** (verbo sem grant nem pode ser gerado). | Oportunidade inédita da literatura (`SYNTHESIS.md` §9.3). |
| E07 | **Notation Matters** (`C18`) `[ ]` | Comparar custo real em tokens (via tokenizer real, não regex proxy de `bench.py`) de `ergon` vs `python` vs `bash` nas mesmas tarefas. | Mede economia real de tokens por operação (`§D6`). |
| E08 | **Tokenization Constraints** (`C19`) / **GREAT-GRAMMA** (`C07`) `[ ]` | Auditar `->`, `@retry`, `| .`, `| .a.b`, `+=` em tokenizers reais (`cl100k`, `o200k`, `SentencePiece`) e corrigir quebras ruins. | Evita queda de raciocínio e erros de fronteira de token. |
| E09 | **PICARD** (`C02`) / **EFGG** (`C01`) `[ ]` | Validar script **incrementalmente no stream** (ex.: `ergon check-stream`) antes do LLM terminar o script inteiro. | Falha rápida (economiza tokens de geração quando linha 2 já errou). |

---

## 2. Efeitos, Capacidades, Grants & Segurança (E10–E18)

| ID | Artigo / Fonte (`SYNTHESIS.md`) | Hipótese concreta para o `ergon` | O que soluciona |
|---|---|---|---|
| E10 | **STRIPS** (`A01`) / **Frame fechado** (`A02`, `A04`) `[x]` | Efeitos fixos emitidos pelo parser; nada fora de `effects:` executa. | Anti-hallucinação estrutural de side-effects. |
| E11 | **Koka** (`D02`) / **Eff** (`D01`) / **Effekt** (`D04`) `[x]` | Verbos como operações algébricas com grants declarados no cabeçalho. | Separa contrato estático do handler de runtime. |
| E12 | **Capsicum** (`D09`) / **Confused Deputy** (`D10`) `[x]` | `path_clean` + grant explícito por `exec`/`read`/`write`/`http`; zero autoridade implícita de `cwd`/`env`. | Bloqueia traversal (`../`) e execução arbitrária. |
| E13 | **SoK Adversarial Agents** (`B33`) `[x]` | Allowlist positiva + re-check de IP resolvido em `http` (bloqueia SSRF e TOCTOU). | Denylists falham 69–98%; allowlist fecha TOCTOU. |
| E14 | **AirGapAgent** (`B32`) `[ ]` | Permitir modo `--grant-from-plan` / aprovação **por efeito individual** (não só script inteiro `-y`). | Least privilege granular (+52pts proteção reportados). |
| E15 | **Terraform Plan** (`D13`) `[x]` | `ergon dry` emite plano JSON estruturado usado tanto pelo gate humano quanto pelo LLM. | Diff/plano determinístico antes de aplicar efeito. |
| E16 | **Starlark** (`D18`) `[x]` | Core de avaliação hermético; I/O existe apenas nos verbos. | Reprodutibilidade e segurança contra código oculto. |
| E17 | **Nix** (`D17`) `[x]` | Cachear resultado do **plano compilado** por `sha256(script)` em `.ergon/plans/`. | Pula parse/análise em execuções repetidas (`SPEC.md` §12). |
| E18 | **Shell Quoting Study** (`D28`) / **`rc` shell** (`D29`) `[x]` | Regra única de quoting (`\"`, `\\`, `\$`) + `exec` via argv tipado sem shell string. | Elimina ~15.7% dos bugs clássicos de bash e command injection. |

---

## 3. Concorrência, Agendamento & Fluxo de Dados (E19–E25)

| ID | Artigo / Fonte (`SYNTHESIS.md`) | Hipótese concreta para o `ergon` | O que soluciona |
|---|---|---|---|
| E19 | **Petri Safeness** (`A33`) / **C+ Conflicts** (`A06`) `[x]` | Rejeitar conflito de escrita em `parallel` no parse (`code 3`). | Impede race conditions antes de qualquer side-effect. |
| E20 | **Kahn Process Networks** (`A40`) `[x]` | Merge determinístico por nome de branch (`$rs.nome.code`). | Resultado independente da ordem real de término. |
| E21 | **SDF Static Scheduling** (`A38`) `[x]` | Estender `analyze.rs` para detectar **conflito read-after-write** entre branches de `parallel` (não só write-write). | Evita leitura suja em paralelo quando branch B lê arquivo que A escreve. |
| E22 | **PDDL2.1** (`A08`) / **Lustre** (`A39`) `[x]` | `@budget` como deadline de primeira classe propagado para suboperações. | Impede travamentos indefinidos de `exec`/`http`. |
| E23 | **Tail at Scale** (`D26`) `[ ]` | Propagar **deadline restante** real do header `budget:` para `exec` e `http` dentro de `parallel` (evitar estourar teto global). | Fecha vazamento de orçamento sob concorrência. |
| E24 | **OCaml Fibers** (`D06`) `[ ]` | Cancelar branches irmãs de `parallel` imediatamente se uma falhar criticamente com `@budget` curto (ou política `fail-fast`). | Reduz tempo perdido e efeitos desnecessários em falha rápida. |
| E25 | **Dataflow Typing** (`C26`) `[x]` | Verificar estaticamente no `analyze.rs` se há `map` literal passado em `argv` (emitindo `rule: "parse"`, `fix_hint: "extraia com | .path"`). | Antecipa erros de tipo de runtime (`code 2`) para parse (`code 3`). |

---

## 4. Journal, Idempotência, Replay & Compensação (E26–E32)

| ID | Artigo / Fonte (`SYNTHESIS.md`) | Hipótese concreta para o `ergon` | O que soluciona |
|---|---|---|---|
| E26 | **Event Sourcing** (`D24`) / **The Log** (`D25`) `[x]` | Journal JSONL append-only com `seq` monotônico como fonte de verdade. | Auditoria completa e debug pós-execução. |
| E27 | **WAL / ARIES** (`D21`) `[x]` | `fsync` do registro antes de aplicar cada efeito. | Recuperação segura após crash entre log e efeito. |
| E28 | **Helland Idempotency** (`D23`) `[x]` | `args_hash` (`sha256`) como chave de dedupe dentro de `@retry`. | Impede aplicar o mesmo efeito 2× no retry interno. |
| E29 | **rr** (`D19`) / **EROS** (`D12`) `[x]` | Gravar não-determinismo (`order`, `ms`) + checkpoint por passo para `resume --from N`. | Reexecução seletiva sem perder estado anterior. |
| E30 | **Sagas** (`D22`) `[ ]` | Adicionar compensação manual opcional (`undo: stmt` ou bloco `compensate [...]`) no `v1` para rollbacks declarativos de `write`/`http`. | Evita deixar estado externo meio-aplicado após falha no passo N. |
| E31 | **TOD (Time-Travel Debug)** (`D20`) `[x]` | Adicionar flag `--failed` em `ergon journal <id>` filtrando apenas entradas com erro/code≠0/HTTP≥400. | Depuração cirúrgica sem reler logs enormes. |
| E32 | **BDI Commitment** (`A13`) `[ ]` | Permitir política explícita de desistência em `@retry` (`retry_on: [5xx, timeout]`) em vez de retry cego em `4xx`/erro determinístico. | Economiza tempo e evita repetir falhas permanentes. |

---

## 5. Erros como API, Verificação & Oráculos (E33–E39)

| ID | Artigo / Fonte (`SYNTHESIS.md`) | Hipótese concreta para o `ergon` | O que soluciona |
|---|---|---|---|
| E33 | **Becker Compiler Errors** (`A31`) `[x]` | Erro estruturado fixo com `{line, rule, expected, got, blocked_effect, fix_hint}`. | Causa + remédio eleva taxa de autoconserto (~44%). |
| E34 | **Ko Programming Barriers** (`A28`) `[!]` | Adicionar campo opcional `barrier` (`selection\|use\|coordination\|understanding`) ao `ErrJson` para guiar o LLM na causa raiz. | Diferencia verbo inexistente de erro de tipo/uso (`SYNTHESIS.md` §9.4). |
| E35 | **Self-Debug** (`B27`) / **Eye-tracking** (`D35`) `[ ]` | Medir taxa de **auto-reparo em 1 turno** alimentando apenas o `ErrJson` do `ergon` de volta ao LLM. | Valida empiricamente a qualidade de cada `fix_hint`. |
| E36 | **Self-Repair Limits** (`B28`) `[x]` | Verificação sempre feita pelo runtime (`parse`/`assert`/`grant`), nunca autodeclarada pelo modelo. | Evita loops de self-repair sem oráculo confiável. |
| E37 | **Spider Execution Metric** (`C22`) `[x]` | `assert` como oráculo executável (`code 1` separado de falha de ação `code 2`). | Válido ≠ correto: garante checagem real do objetivo. |
| E38 | **DeepRegex** (`C24`) / **Linear-Time Regex** (`C34`, `C35`) `[x]` | Proibir regex com backtracking; usar `like` (glob linear sem ReDoS). | Elimina vulnerabilidade ReDoS e erros de regex por LLM. |
| E39 | **Hostile Input Robustness** (`C36`) `[ ]` | Criar suite de fuzzing/prompts hostis (`tests/negatives/`) contra lexer/parser/glob (`utf-8` truncado, aninhamento fundo, strings 1MB). | Garante zero panic em entradas malformadas ou adversariais. |

---

## 6. Edição, Pipes, Spill & Contexto para LLM (E40–E45)

| ID | Artigo / Fonte (`SYNTHESIS.md`) | Hipótese concreta para o `ergon` | O que soluciona |
|---|---|---|---|
| E40 | **BlockDiff / Diff-XYZ / aider** (`D36–D40`) `[x]` | `write ... replace ANCORA with NOVA` exigindo match exato único (nunca unified diff por offset). | Reduz drasticamente falhas de contagem de linha do LLM. |
| E41 | **SWE-agent** (`B06`) `[x]` | Truncar `out`/`err`/return em 15 linhas / 2 KB com spill automático em `.ergon/runs/<id>/`. | Observações compactas preservam janela de contexto. |
| E42 | **jq / es shell / Monad** (`A21`, `D30`, `D31`) `[x]` | Pipes explícitos e encadeáveis (`| .`, `| .a.b`, `| length`) sem coerção mágica em `length`. | Conformance f11: previsível e alinhado ao que o LLM já conhece. |
| E43 | **SQLova** (`C23`) `[ ]` | Incluir modo `ergon context` / `--schema` que renderiza grants, variáveis e tipos disponíveis no formato mínimo de prompt. | Reduz erros `var`/`grant` em scripts multi-step. |
| E44 | **NL2Bash** (`C25`, `B22`) `[ ]` | Documentar e testar templates mínimos para a cauda curta de tarefas reais (build/test/read-edit-assert/http-json/parallel). | Maximiza taxa de acerto zero-shot sem aumentar a gramática. |
| E45 | **Zincos Pattern (Pass-by-Reference)** `[ ]` | Adicionar flag `--brief` ou `return` com referência direta a `spill` quando o consumidor for outro turno do agente (e `ergon spill <ref> [range]`). | Fecha o ciclo de leitura seletiva de outputs grandes. |

---

## 7. Avaliação Empírica, MCP & Portabilidade (E46–E50)

| ID | Artigo / Fonte (`SYNTHESIS.md`) | Hipótese concreta para o `ergon` | O que soluciona |
|---|---|---|---|
| E46 | **MCP** (`B35`) `[x]` | Expor **`ergon mcp`** (stdio JSON-RPC) com **uma única ferramenta `run(script)`** (colapsa N schemas de tools em 1!). | Maior redução potencial de tokens de schema em clientes MCP (`SPEC.md` §11.4). |
| E47 | **τ-bench (`pass^k`)** (`B21`) `[x]` | Adicionar modo `pass^k` em `bench.py` (rodar cada script `k=5` vezes verificando determinismo e idempotência). | Validado: `ergon` 4/4 `pass^5`, 253 tok~, 1–2ms (vs Python 337 tok~, 18–21ms). |
| E48 | **DSL-Bench** (`C32`) `[ ]` | Medir separadamente **syntax rate** vs **semantic rate** vs **grant-pass rate** no harness. | Identifica se o gargalo está na gramática, no prompt ou no runtime. |
| E49 | **MultiPL-E** (`B26`) / **Cross-Model Portability** (`C33`) `[ ]` | Testar geração de scripts `ergon` em ≥2 modelos diferentes (ex.: Flash vs Opus/Pro ou modelo local aberto). | Garante que a DSL não é overfitted a um único provedor. |
| E50 | **BFCL Irrelevant Tool** (`B20`) `[ ]` | Testar categoria onde o pedido exige efeito proibido/inexistente (ex.: `delete`, `ssh`) e exigir rejeição `code 3` com `fix_hint` útil. | Previne ações indevidas e melhora segurança sob pressão. |

---

## Priorização sugerida (Top 5 de maior ROI agora)

1. **E21 + E25** — Análise estática mais forte (`read-after-write` em `parallel` + checagem estática de tipos em `argv`/pipes) — zero deps, fecha bugs no `code 3`.
2. **E46** — **`ergon mcp`** (`run(script)` único em JSON-RPC stdio) — conecta o `ergon` diretamente a Claude Code / Gemini / Codex colapsando N tool-schemas em 1.
3. **E07 + E08** — Auditoria de tokenizer real (`->`, `@retry`, `| .`) + benchmark ampliado em `bench.py` (de 4 → 20 tarefas reais, com `pass^k` **E47**).
4. **E31** — `ergon journal` compacto para LLM (`--failed`, `--json`, resumo ≤15 linhas).
5. **E17** — Cache do plano compilado por `sha256(script)` em `.ergon/plans/`.
