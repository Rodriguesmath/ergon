//! FRONT (impl-front): parser — SPEC §2 EBNF canônica (descendente recursivo,
//! linha a linha: 1 linha = 1 efeito). grammar_ebnf/grammar_gbnf alimentam o
//! decode restrito do agente (SPEC §8).
//! Invariantes: line 1-based; blocked_effect de parse = "all (script nunca
//! executou)"; fix_hint de 1 passo; assert sem guards/bind; read/http/parallel
//! exigem bind (SPEC §4); dialeto fechado (§10 rejeita em parse).
//! Map literal → Expr::MapLit: valores são Expr completos (dinâmicos, ex.
//! {tests: $t.out} — SPEC §9 ex.1/6). Chaves IDENT|STRING, únicas.
//! v0.2: pipes encadeáveis (expr pipe*; read/http pipe* — zero ou mais;
//! "." sozinho = Pipe::Json). Ambiguidade `json expr` vs pipes do verbo:
//! o expr do corpo é pipe-free no topo (atom) — pipes seguintes são do verbo.

use crate::lexer::{got, lex, perr, StrPart, Tok, TokKind};
use crate::types::*;

/// EBNF canônica — texto da SPEC §2 (única fonte)
const EBNF: &str = r#"script   ::= header stmt+ return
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
OP        ::= "==" | "!=" | "<" | "<=" | ">" | ">=" | "contains" | "like""#;

/// GBNF (llama.cpp) — tradução da EBNF p/ decodificação restrita (SPEC §8)
const GBNF: &str = r#"# ergon v0.1 — GBNF (tradução da EBNF canônica SPEC §2)
# Simplificações pragmáticas: ws flexível; slot/bare = classe positiva de chars.
root ::= script
script ::= header stmt+ return-stmt
return-stmt ::= "return" ws1 expr ws nl

header ::= lang-line effects-line budget-line?
lang-line ::= "lang:" ws1 int ws nl
effects-line ::= "effects:" ws "[" ws (effect (ws "," ws effect)*)? ws "]" ws nl
budget-line ::= "budget:" ws1 dur ws nl

effect ::= exec-grant | read-grant | write-grant | http-grant
exec-grant ::= "exec" (":" exec-word ("*")?)?
read-grant ::= "read" ":" glob
write-grant ::= "write" ":" glob
http-grant ::= "http" ":" host
exec-word ::= [A-Za-z0-9._/-]+
glob ::= [A-Za-z0-9._/*-]+
host ::= [A-Za-z0-9.:-]+

stmt ::= exec-stmt | read-stmt | write-stmt | http-stmt | assert-stmt | parallel-stmt
exec-stmt ::= "exec" ws1 slot (ws1 slot)* (ws1 guard)* bind? ws nl
read-stmt ::= "read" ws1 slot (pipe)* (ws1 guard)* bind
write-stmt ::= "write" ws1 slot ws1 write-op (ws1 guard)* bind? ws nl
write-op ::= ("=" | "+=") ws1 expr | "replace" ws1 slot ws1 "with" ws1 slot
http-stmt ::= "http" ws1 method ws1 slot ("json" ws1 expr)? (pipe)* (ws1 guard)* bind
assert-stmt ::= "assert" ws1 ("not" ws1)? expr ws1 cmp-op ws1 expr ws nl
parallel-stmt ::= "parallel" ws1 "[" ws nl (branch)+ "]" bind ws nl
branch ::= ident ws ":" ws1 stmt

guard ::= "@" ws ("retry" ws1 int | "budget" ws1 dur | "when" ws1 expr)
bind ::= ws1 "->" ws1 ident
pipe ::= ws "|" ws ("." | path | "length")

expr ::= atom (ws pipe)*
atom ::= int | float | string | "true" | "false" | "null" | var | map
var ::= "$" ident path?
path ::= ("." ident | "[" int "]" | "[]")+
map ::= "{" ws (pair (ws ","? ws pair)*)? ws "}"
pair ::= (ident | string) ":" ws1 expr
cmp-op ::= "==" | "!=" | "<=" | ">=" | "<" | ">" | "contains" | "like"
method ::= "GET" | "POST" | "PUT" | "PATCH" | "DELETE" | "HEAD"
dur ::= int ("s" | "m" | "h")
int ::= [0-9]+
float ::= [0-9]+ "." [0-9]+
ident ::= [A-Za-z_] [A-Za-z0-9_]*
slot ::= bare | var | string
bare ::= [A-Za-z0-9._/:*+-]+
string ::= "\"" str-part* "\""
str-part ::= [^"\\$] | "\\\"" | "\\\\" | "\\$" | "$" ident
ws ::= [ \t\n]*
ws1 ::= [ \t]+
nl ::= "\n""#;

pub fn parse(src: &str) -> Result<Script, ErrJson> {
    let toks = lex(src)?;
    let mut p = P { t: toks, i: 0, depth: 0 };
    p.script()
}

pub fn grammar_ebnf() -> &'static str {
    EBNF
}
pub fn grammar_gbnf() -> &'static str {
    GBNF
}

const VERBS: &[&str] = &["exec", "read", "write", "http", "assert", "parallel"];
const METHODS: &[&str] = &["GET", "POST", "PUT", "PATCH", "DELETE", "HEAD"];
/// SEC-002: profundidade máxima de parse (map/expr/parallel aninhados)
const MAX_DEPTH: usize = 64;
/// CONTRACTS §23.3: branches de parallel ≤ 64
const MAX_BRANCHES: usize = 64;

struct P {
    t: Vec<Tok>,
    i: usize,
    depth: usize,
}

/// texto bruto de um Expr — reconstrução fonte (mensagens de erro/display)
pub fn expr_raw(e: &Expr) -> String {
    match e {
        Expr::Literal(v) => v.to_json(),
        Expr::Var { name, path } => {
            let mut s = format!("${name}");
            for sg in path {
                match sg {
                    PathSeg::Key(k) => {
                        s.push('.');
                        s.push_str(k);
                    }
                    PathSeg::Index(n) => s.push_str(&format!("[{n}]")),
                    PathSeg::Wild => s.push_str("[]"),
                }
            }
            s
        }
        Expr::Piped { src, pipe } => {
            let p = match pipe {
                Pipe::Json => ".".to_string(),
                Pipe::Length => "length".to_string(),
                Pipe::Path(segs) => {
                    let mut s = String::new();
                    for sg in segs {
                        match sg {
                            PathSeg::Key(k) => {
                                s.push('.');
                                s.push_str(k);
                            }
                            PathSeg::Index(n) => s.push_str(&format!("[{n}]")),
                            PathSeg::Wild => s.push_str("[]"),
                        }
                    }
                    format!(".{s}")
                }
            };
            format!("{} | {p}", expr_raw(src))
        }
        Expr::MapLit(pairs) => {
            let inner: Vec<String> = pairs.iter().map(|(k, v)| format!("{k}: {}", expr_raw(v))).collect();
            format!("{{{}}}", inner.join(", "))
        }
    }
}

/// fix_hint de 1 passo para verbo alucinado (ex.: fetch → http)
fn verb_hint(w: &str) -> String {
    match w {
        "fetch" | "curl" | "wget" | "get" | "post" | "download" | "request" | "ping" => {
            format!("verbo \"{w}\" não existe; use http")
        }
        "ls" | "cat" | "grep" | "head" | "tail" | "find" | "stat" | "file" | "open" | "jq" => {
            format!("verbo \"{w}\" não existe; use read")
        }
        "rm" | "mkdir" | "touch" | "sed" | "tee" | "edit" | "save" | "mv" | "cp" => {
            format!("verbo \"{w}\" não existe; use write")
        }
        "run" | "sh" | "bash" | "make" | "spawn" | "call" | "invoke" | "start" | "launch" | "do" => {
            format!("verbo \"{w}\" não existe; use exec")
        }
        "test" | "check" | "verify" | "expect" | "require" | "ensure" | "validate" => {
            format!("verbo \"{w}\" não existe; use assert")
        }
        "par" | "fork" | "concurrent" | "async" => {
            format!("verbo \"{w}\" não existe; use parallel")
        }
        "if" | "else" | "for" | "while" | "loop" | "until" | "function" | "def" | "fn"
        | "import" | "use" | "let" | "var" | "set" | "export" | "env" | "cd" => {
            "fora do v0 (SPEC §10); decisão fica no agente (@when cobre skip)".to_string()
        }
        _ => "verbos: exec|read|write|http|assert|parallel".to_string(),
    }
}

fn is_slot(k: &TokKind) -> bool {
    matches!(
        k,
        TokKind::Word(_) | TokKind::Ident(_) | TokKind::Num { .. } | TokKind::Dur { .. } | TokKind::Str(_) | TokKind::Var { .. }
    )
}

impl P {
    fn peek(&self) -> Option<&Tok> {
        self.t.get(self.i)
    }
    fn bump(&mut self) -> Option<Tok> {
        let r = self.t.get(self.i).cloned();
        if r.is_some() {
            self.i += 1;
        }
        r
    }
    fn last_line(&self) -> usize {
        self.t.last().map(|t| t.line).unwrap_or(1)
    }
    fn line(&self) -> usize {
        self.peek().map(|t| t.line).unwrap_or_else(|| self.last_line())
    }
    fn skip_nls(&mut self) {
        while matches!(self.peek(), Some(Tok { kind: TokKind::Nl, .. })) {
            self.i += 1;
        }
    }
    fn at_word(&self, w: &str) -> bool {
        matches!(self.peek(), Some(Tok { kind: TokKind::Word(x), .. }) if x == w)
    }

    // ===== script =====
    fn script(&mut self) -> Result<Script, ErrJson> {
        self.skip_nls();
        // lang: INT
        let hline = self.line();
        match self.bump() {
            Some(Tok { kind: TokKind::Word(w), .. }) if w == "lang" => {}
            Some(Tok { kind: k, line: l }) => {
                return Err(perr(l, "\"lang: 1\" (primeira linha)", &got(&k), "header obrigatório: lang, effects, [budget]"))
            }
            None => return Err(perr(1, "\"lang: 1\" (primeira linha)", "EOF", "script vazio; header obrigatório")),
        }
        self.expect_colon("\"lang: 1\"")?;
        let lang = self.num_int(hline, "lang: 1 (INT)")?;
        if lang != 1 {
            return Err(perr(hline, "lang: 1", &format!("lang: {lang}"), "v0.1 aceita apenas lang: 1"));
        }
        self.expect_nl()?;
        self.skip_nls();
        // effects: [ … ]
        match self.bump() {
            Some(Tok { kind: TokKind::Word(w), .. }) if w == "effects" => {}
            Some(Tok { kind: k, line: l }) => {
                return Err(perr(l, "\"effects: [ … ]\"", &got(&k), "ordem do header: lang, effects, [budget]"))
            }
            None => return Err(perr(self.last_line(), "\"effects: [ … ]\"", "EOF", "header incompleto")),
        }
        self.expect_colon("\"effects: [ … ]\"")?;
        match self.bump() {
            Some(Tok { kind: TokKind::LBracket, .. }) => {}
            Some(Tok { kind: k, line: l }) => {
                return Err(perr(l, "\"[\" após effects:", &got(&k), "ex.: effects: [exec:cargo*]"))
            }
            None => return Err(perr(self.last_line(), "\"[\" após effects:", "EOF", "ex.: effects: [exec:cargo*]")),
        }
        let mut grants: Vec<Grant> = Vec::new();
        loop {
            self.skip_nls();
            match self.peek() {
                Some(Tok { kind: TokKind::RBracket, .. }) => {
                    self.bump();
                    break;
                }
                Some(Tok { kind: TokKind::Comma, .. }) => {
                    self.bump();
                }
                Some(_) => grants.push(self.effect_entry()?),
                None => return Err(perr(self.last_line(), "\"]\"", "EOF", "feche o effects com ]")),
            }
        }
        self.expect_nl()?;
        self.skip_nls();
        // budget: DUR (opcional)
        let budget_ms = if self.at_word("budget") {
            self.bump();
            self.expect_colon("\"budget: DUR\"")?;
            let ms = self.dur_tok()?;
            self.expect_nl()?;
            self.skip_nls();
            Some(ms)
        } else {
            None
        };
        // stmt+ return
        let mut stmts: Vec<Stmt> = Vec::new();
        loop {
            self.skip_nls();
            let pk = self.peek().map(|t| (t.kind.clone(), t.line));
            match pk {
                None => {
                    let fix = if stmts.is_empty() { "adicione um verbo e return" } else { "adicione `return <expr>` na última linha" };
                    return Err(perr(self.last_line(), "statement | return", "EOF", fix));
                }
                Some((TokKind::Word(w), _)) if w == "return" => break,
                Some((TokKind::Word(w), _)) if VERBS.contains(&w.as_str()) => {
                    stmts.push(self.stmt()?);
                }
                Some((TokKind::Word(w), l)) | Some((TokKind::Ident(w), l))
                    if ["lang", "effects", "budget"].contains(&w.as_str()) =>
                {
                    return Err(perr(l, "verbo (exec|read|write|http|assert|parallel)", &format!("\"{w}\" (header)"), "header é único: lang, effects, [budget] — nessa ordem"));
                }
                Some((TokKind::Word(w), l)) | Some((TokKind::Ident(w), l)) => {
                    return Err(perr(l, "verbo (exec|read|write|http|assert|parallel)", &format!("\"{w}\""), &verb_hint(&w)));
                }
                Some((k, l)) => {
                    return Err(perr(l, "verbo (exec|read|write|http|assert|parallel)", &got(&k), "comece a linha com um verbo"));
                }
            }
        }
        if stmts.is_empty() {
            let l = self.line();
            return Err(perr(l, "≥1 statement antes de return", "nenhum", "1 linha = 1 efeito; adicione um verbo"));
        }
        // return expr (última linha)
        self.bump(); // "return"
        let ret = self.expr()?;
        self.expect_nl()?;
        loop {
            match self.bump() {
                None => break,
                Some(Tok { kind: TokKind::Nl, .. }) => {}
                Some(t) => {
                    return Err(perr(t.line, "fim de script (return é a última linha)", &got(&t.kind), "mova o statement para antes do return"));
                }
            }
        }
        Ok(Script { lang: lang as u32, grants, budget_ms, stmts, ret })
    }

    // ===== header: efeito/grant =====
    fn effect_entry(&mut self) -> Result<Grant, ErrJson> {
        let t = self.bump().ok_or_else(|| perr(self.last_line(), "efeito (exec|read|write|http)", "EOF", "ex.: [exec:cargo*, read:src/**]"))?;
        let l = t.line;
        let (kind, rest): (String, Option<String>) = match t.kind {
            TokKind::Word(w) if w.contains(':') => {
                let (a, b) = w.split_once(':').unwrap_or((w.as_str(), ""));
                (a.to_string(), Some(b.to_string()))
            }
            TokKind::Word(w) | TokKind::Ident(w) => {
                // forma espaçada: "exec : cargo*"
                if matches!(self.peek(), Some(Tok { kind: TokKind::Colon, .. })) {
                    self.bump();
                    match self.bump() {
                        Some(Tok { kind: TokKind::Word(r), .. })
                        | Some(Tok { kind: TokKind::Ident(r), .. })
                        | Some(Tok { kind: TokKind::Num { raw: r, .. }, .. })
                        | Some(Tok { kind: TokKind::Dur { raw: r, .. }, .. }) => (w, Some(r)),
                        Some(t2) => {
                            return Err(perr(t2.line, "alvo do efeito", &got(&t2.kind), "[barrier:use] ex.: effects: [exec:cargo* read:* write:src/*]"))
                        }
                        None => return Err(perr(l, "alvo do efeito", "EOF", "[barrier:use] ex.: effects: [exec:cargo* read:*]")),
                    }
                } else {
                    (w, None)
                }
            }
            TokKind::Str(_) => {
                return Err(perr(l, "efeito (exec|read|write|http)", "string", "sem aspas: ex.: exec:cargo*"))
            }
            k => return Err(perr(l, "efeito (exec|read|write|http)", &got(&k), "ex.: [exec:cargo*, read:src/**]")),
        };
        match kind.as_str() {
            "exec" => match rest {
                None => Ok(Grant::ExecAny),
                Some(r) if r.is_empty() => {
                    Err(perr(l, "exec:PREFIXO (ou exec p/ qualquer)", "exec:", "ex.: exec:cargo*"))
                }
                Some(r) => {
                    if let Some(stripped) = r.strip_suffix('*') {
                        if stripped.contains('*') {
                            return Err(perr(l, "exec:WORD com * só no fim (EBNF)", &r, "ex.: exec:cargo*"));
                        }
                    }
                    Ok(Grant::ExecPrefix(r))
                }
            },
            "read" | "write" => match rest {
                Some(r) if !r.is_empty() => {
                    // SEC-003 (§23.1): grant glob sujo é rejeitado na origem —
                    // path_clean é o chokepoint do runtime; parser não deixa nascer
                    if !path_clean(&r) {
                        return Err(perr(l, "grant read/write com path relativo limpo", &format!("{kind}:{r}"), "sem `..`/`.`/absoluto/`//`; ex.: src/**"));
                    }
                    if kind == "read" {
                        Ok(Grant::ReadGlob(r))
                    } else {
                        Ok(Grant::WriteGlob(r))
                    }
                }
                _ => Err(perr(l, &format!("{kind}:GLOB"), "vazio", &format!("ex.: {kind}:src/**"))),
            },
            "http" => match rest {
                Some(r) if !r.is_empty() => {
                    if r.contains('/') {
                        Err(perr(l, "http:HOST (sem path)", &r, "path vai na URL do verbo"))
                    } else if r.contains('*') {
                        Err(perr(l, "http:HOST (sem curinga)", &r, "grant http é por host exato"))
                    } else if !r.starts_with(':') && r.contains(':') {
                        Err(perr(l, "http:HOST (sem porta)", &r, "porta vai na URL; grant é só host"))
                    } else {
                        Ok(Grant::HttpHost(r))
                    }
                }
                _ => Err(perr(l, "http:HOST", "vazio", "ex.: http:api.github.com")),
            },
            w => Err(perr(l, "efeito (exec|read|write|http)", &format!("\"{w}\""), "verbo sem grant não existe (SPEC §0.2)")),
        }
    }

    // ===== statements =====
    /// SEC-002: recursão de stmt (parallel aninhado) com teto de profundidade
    fn stmt(&mut self) -> Result<Stmt, ErrJson> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            let d = self.depth;
            self.depth -= 1;
            return Err(perr(self.line(), "profundidade ≤ 64 (map/expr/parallel aninhados)", &format!("profundidade {d}"), "profundidade maxima 64"));
        }
        let r = self.stmt_inner();
        self.depth -= 1;
        r
    }

    fn stmt_inner(&mut self) -> Result<Stmt, ErrJson> {
        let pk = self.peek().map(|t| (t.kind.clone(), t.line));
        match pk {
            Some((TokKind::Word(w), l)) if VERBS.contains(&w.as_str()) => match w.as_str() {
                "exec" => self.stmt_exec(l),
                "read" => self.stmt_read(l),
                "write" => self.stmt_write(l),
                "http" => self.stmt_http(l),
                "assert" => self.stmt_assert(l),
                _ => self.stmt_parallel(l),
            },
            Some((TokKind::Word(w), l)) if w == "return" => {
                Err(perr(l, "verbo (exec|read|write|http|assert|parallel)", "return", "return só existe na última linha do script"))
            }
            Some((TokKind::Word(w), l)) if ["lang", "effects", "budget"].contains(&w.as_str()) => {
                Err(perr(l, "verbo (exec|read|write|http|assert|parallel)", &format!("\"{w}\" (header)"), "header é único e vem antes dos statements"))
            }
            Some((TokKind::Word(w), l)) | Some((TokKind::Ident(w), l)) => {
                Err(perr(l, "verbo (exec|read|write|http|assert|parallel)", &format!("\"{w}\""), &verb_hint(&w)))
            }
            Some((k, l)) => Err(perr(l, "verbo (exec|read|write|http|assert|parallel)", &got(&k), "comece a linha com um verbo")),
            None => Err(perr(self.last_line(), "verbo", "EOF", "statement esperado")),
        }
    }

    fn stmt_exec(&mut self, line: usize) -> Result<Stmt, ErrJson> {
        self.bump(); // "exec"
        let mut argv: Vec<Expr> = Vec::new();
        loop {
            match self.peek().map(|t| (t.kind.clone(), t.line)) {
                None => break,
                Some((k, _)) if is_slot(&k) => argv.push(self.slot_expr()?),
                Some((TokKind::At, _)) | Some((TokKind::Arrow, _)) | Some((TokKind::Nl, _)) => break,
                Some((k, l)) => {
                    return Err(perr(l, "slot (word | \"string\" | $var)", &got(&k), "aspas faltando: caracteres sintáticos exigem aspas"))
                }
            }
        }
        if argv.is_empty() {
            return Err(perr(line, "≥1 slot após exec", "nenhum slot", "ex.: exec cargo build --release"));
        }
        let guards = self.guards()?;
        let bind = self.bind_opt()?;
        self.expect_nl()?;
        Ok(Stmt { line, kind: StmtKind::Exec { argv, guards, bind } })
    }

    fn stmt_read(&mut self, line: usize) -> Result<Stmt, ErrJson> {
        self.bump(); // "read"
        let path = self.slot_expr()?;
        let pipes = self.pipes_opt()?;
        let guards = self.guards()?;
        let bind = Some(self.bind_req("read")?);
        self.expect_nl()?;
        Ok(Stmt { line, kind: StmtKind::Read { path, pipes, guards, bind } })
    }

    fn stmt_write(&mut self, line: usize) -> Result<Stmt, ErrJson> {
        self.bump(); // "write"
        let path = self.slot_expr()?;
        let op = match self.peek().map(|t| (t.kind.clone(), t.line)) {
            Some((TokKind::Eq, _)) => {
                self.bump();
                WriteOp::Set(self.expr()?)
            }
            Some((TokKind::PlusEq, _)) => {
                self.bump();
                WriteOp::Append(self.expr()?)
            }
            Some((TokKind::Word(w), _)) if w == "replace" => {
                self.bump();
                let anchor = self.slot_expr()?;
                match self.bump() {
                    Some(Tok { kind: TokKind::Word(x), .. }) if x == "with" => {}
                    Some(t) => {
                        return Err(perr(t.line, "\"with\"", &got(&t.kind), "ex.: write f replace \"a\" with \"b\""))
                    }
                    None => return Err(perr(self.last_line(), "\"with\"", "EOF", "ex.: write f replace \"a\" with \"b\"")),
                }
                let with = self.slot_expr()?;
                WriteOp::Replace { anchor, with }
            }
            Some((k, l)) => {
                return Err(perr(l, "= | += | replace", &got(&k), "ex.: write dist/VERSION = $v ou write f replace \"a\" with \"b\""))
            }
            None => {
                return Err(perr(line, "= | += | replace", "EOF", "ex.: write dist/VERSION = $v"))
            }
        };
        let guards = self.guards()?;
        let bind = self.bind_opt()?;
        self.expect_nl()?;
        Ok(Stmt { line, kind: StmtKind::Write { path, op, guards, bind } })
    }

    fn stmt_http(&mut self, line: usize) -> Result<Stmt, ErrJson> {
        self.bump(); // "http"
        let method = match self.bump() {
            // METHOD não é reservada → pode vir como Ident
            Some(Tok { kind: TokKind::Word(w), .. }) | Some(Tok { kind: TokKind::Ident(w), .. })
                if METHODS.contains(&w.as_str()) =>
            {
                match w.as_str() {
                    "GET" => Method::Get,
                    "POST" => Method::Post,
                    "PUT" => Method::Put,
                    "PATCH" => Method::Patch,
                    "DELETE" => Method::Delete,
                    _ => Method::Head,
                }
            }
            Some(t) => {
                return Err(perr(t.line, "METHOD (GET|POST|PUT|PATCH|DELETE|HEAD)", &got(&t.kind), "ex.: http GET host/path"))
            }
            None => return Err(perr(self.last_line(), "METHOD (GET|…|HEAD)", "EOF", "ex.: http GET host/path")),
        };
        let url = self.slot_expr()?;
        let body = if self.at_word("json") {
            self.bump();
            Some(self.atom()?) // pipe-free: pipes seguintes são do verbo (resposta)
        } else {
            None
        };
        let pipes = self.pipes_opt()?;
        let guards = self.guards()?;
        let bind = Some(self.bind_req("http")?);
        self.expect_nl()?;
        Ok(Stmt { line, kind: StmtKind::Http { method, url, body, pipes, guards, bind } })
    }

    fn stmt_assert(&mut self, line: usize) -> Result<Stmt, ErrJson> {
        self.bump(); // "assert"
        let negate = if self.at_word("not") {
            self.bump();
            true
        } else {
            false
        };
        let lhs = self.expr()?;
        let op = match self.bump() {
            Some(Tok { kind: TokKind::EqEq, .. }) => CmpOp::Eq,
            Some(Tok { kind: TokKind::NotEq, .. }) => CmpOp::Ne,
            Some(Tok { kind: TokKind::Lt, .. }) => CmpOp::Lt,
            Some(Tok { kind: TokKind::Le, .. }) => CmpOp::Le,
            Some(Tok { kind: TokKind::Gt, .. }) => CmpOp::Gt,
            Some(Tok { kind: TokKind::Ge, .. }) => CmpOp::Ge,
            Some(Tok { kind: TokKind::Word(w), .. }) if w == "contains" => CmpOp::Contains,
            Some(Tok { kind: TokKind::Word(w), .. }) if w == "like" => CmpOp::Like,
            Some(t) => {
                return Err(perr(t.line, "operador (== != < <= > >= contains like)", &got(&t.kind), "ex.: assert $b.code == 0"))
            }
            None => return Err(perr(self.last_line(), "operador (== != < <= > >= contains like)", "EOF", "ex.: assert $b.code == 0")),
        };
        let rhs = self.expr()?;
        // assert: zero efeitos — sem guards, sem bind
        match self.peek().map(|t| (t.kind.clone(), t.line)) {
            None => {}
            Some((TokKind::Nl, _)) => {
                self.bump();
            }
            Some((TokKind::At, l)) => {
                return Err(perr(l, "fim de linha", "@", "assert é zero-efeito: sem guards, sem bind"))
            }
            Some((TokKind::Arrow, l)) => {
                return Err(perr(l, "fim de linha", "->", "assert é zero-efeito: sem guards, sem bind"))
            }
            Some((k, l)) => return Err(perr(l, "fim de linha", &got(&k), "assert termina a linha")),
        }
        Ok(Stmt { line, kind: StmtKind::Assert { negate, lhs, op, rhs } })
    }

    fn stmt_parallel(&mut self, line: usize) -> Result<Stmt, ErrJson> {
        self.bump(); // "parallel"
        match self.bump() {
            Some(Tok { kind: TokKind::LBracket, .. }) => {}
            Some(t) => {
                return Err(perr(t.line, "\"[\" após parallel", &got(&t.kind), "ex.: parallel [\n  a: exec true\n] -> rs"))
            }
            None => return Err(perr(self.last_line(), "\"[\" após parallel", "EOF", "ex.: parallel [ a: exec true ] -> rs")),
        }
        let mut branches: Vec<Branch> = Vec::new();
        loop {
            self.skip_nls();
            match self.peek().map(|t| (t.kind.clone(), t.line)) {
                Some((TokKind::RBracket, _)) => {
                    self.bump();
                    break;
                }
                Some((TokKind::Ident(name), _)) => {
                    self.bump();
                    match self.bump() {
                        Some(Tok { kind: TokKind::Colon, .. }) => {}
                        Some(t) => {
                            return Err(perr(t.line, "\":\" após nome do branch", &got(&t.kind), "ex.: unit: exec make test-unit"))
                        }
                        None => return Err(perr(self.last_line(), "\":\" após nome do branch", "EOF", "ex.: unit: exec make test-unit")),
                    }
                    let st = self.stmt()?;
                    branches.push(Branch { name, stmt: Box::new(st) });
                }
                Some((TokKind::Word(w), l)) => {
                    return Err(perr(l, "nome de branch (IDENT)", &format!("\"{w}\""), "\"{w}\" é reservado; renomeie a branch"))
                }
                Some((k, l)) => {
                    return Err(perr(l, "nome de branch (IDENT)", &got(&k), "ex.: unit: exec make test-unit"))
                }
                None => return Err(perr(self.last_line(), "\"]\" (fechar parallel)", "EOF", "feche com ] e bind: ] -> rs")),
            }
        }
        if branches.is_empty() {
            return Err(perr(line, "≥1 branch no parallel", "[]", "parallel mapeia branches nomeadas: a: exec …"));
        }
        if branches.len() > MAX_BRANCHES {
            return Err(perr(line, "≤ 64 branches no parallel", &format!("{} branches", branches.len()), "divida em mais de um parallel"));
        }
        let bind = Some(self.bind_req("parallel")?);
        self.expect_nl()?;
        Ok(Stmt { line, kind: StmtKind::Parallel { branches, bind } })
    }

    // ===== peças =====
    fn expect_colon(&mut self, ctx: &str) -> Result<(), ErrJson> {
        match self.bump() {
            Some(Tok { kind: TokKind::Colon, .. }) => Ok(()),
            Some(t) => Err(perr(t.line, "\":\"", &got(&t.kind), ctx)),
            None => Err(perr(self.last_line(), "\":\"", "EOF", ctx)),
        }
    }

    fn expect_nl(&mut self) -> Result<(), ErrJson> {
        match self.peek().map(|t| (t.kind.clone(), t.line)) {
            None => Ok(()),
            Some((TokKind::Nl, _)) => {
                self.bump();
                Ok(())
            }
            Some((k, l)) => Err(perr(l, "fim de linha", &got(&k), "[barrier:use] 1 statement por linha; ex.: exec \"git\" \"status\" -> s")),
        }
    }

    fn num_int(&mut self, line: usize, what: &str) -> Result<u64, ErrJson> {
        match self.bump() {
            Some(Tok { kind: TokKind::Num { raw, is_float: false }, .. }) => {
                raw.parse::<u64>().map_err(|_| perr(line, what, &raw, "INT fora de faixa"))
            }
            Some(Tok { kind: TokKind::Num { raw, is_float: true }, .. }) => {
                Err(perr(line, what, &raw, "INT sem ponto flutuante"))
            }
            Some(t) => Err(perr(t.line, what, &got(&t.kind), what)),
            None => Err(perr(self.last_line(), what, "EOF", what)),
        }
    }

    fn dur_tok(&mut self) -> Result<u64, ErrJson> {
        match self.bump() {
            Some(Tok { kind: TokKind::Dur { ms, .. }, .. }) => Ok(ms),
            Some(t) => Err(perr(t.line, "DUR (INT + s|m|h)", &got(&t.kind), "ex.: 90s, 2m, 1h")),
            None => Err(perr(self.last_line(), "DUR (INT + s|m|h)", "EOF", "ex.: 90s")),
        }
    }

    fn guards(&mut self) -> Result<Vec<Guard>, ErrJson> {
        let mut gs: Vec<Guard> = Vec::new();
        let (mut r, mut b, mut w) = (false, false, false);
        while matches!(self.peek(), Some(Tok { kind: TokKind::At, .. })) {
            self.bump();
            let t = self.bump().ok_or_else(|| perr(self.last_line(), "@retry N | @budget DUR | @when expr", "EOF", "guards: retry|budget|when"))?;
            let l = t.line;
            match t.kind {
                TokKind::Word(x) if x == "retry" => {
                    if r {
                        return Err(perr(l, "guard único por stmt", "@retry duplicado", "remova o @retry extra"));
                    }
                    let n = self.num_int(l, "@retry N (N: 0-3)")?;
                    if n > 3 {
                        return Err(perr(l, "@retry N (N: 0-3)", &format!("@retry {n}"), "0-3; backoff fixo 250ms·2^n"));
                    }
                    r = true;
                    gs.push(Guard::Retry(n as u32));
                }
                TokKind::Word(x) if x == "budget" => {
                    if b {
                        return Err(perr(l, "guard único por stmt", "@budget duplicado", "remova o @budget extra"));
                    }
                    let ms = self.dur_tok()?;
                    b = true;
                    gs.push(Guard::BudgetMs(ms));
                }
                TokKind::Word(x) if x == "when" => {
                    if w {
                        return Err(perr(l, "guard único por stmt", "@when duplicado", "remova o @when extra"));
                    }
                    let e = self.expr()?;
                    w = true;
                    gs.push(Guard::When(e));
                }
                k => {
                    return Err(perr(l, "@retry N | @budget DUR | @when expr", &got(&k), "guards: retry (0-3), budget (DUR), when (expr)"))
                }
            }
        }
        Ok(gs)
    }

    fn bind_opt(&mut self) -> Result<Option<String>, ErrJson> {
        if !matches!(self.peek(), Some(Tok { kind: TokKind::Arrow, .. })) {
            return Ok(None);
        }
        self.bump();
        Ok(Some(self.ident_after_arrow()?))
    }

    fn bind_req(&mut self, quem: &str) -> Result<String, ErrJson> {
        match self.peek().map(|t| (t.kind.clone(), t.line)) {
            Some((TokKind::Arrow, _)) => {
                self.bump();
                self.ident_after_arrow()
            }
            Some((k, l)) => Err(perr(
                l,
                &format!("-> ident (bind obrigatório em {quem}"),
                &got(&k),
                &format!("[barrier:use] {quem} perde o valor; ex.: read \"Cargo.toml\" -> var"),
            )),
            None => Err(perr(self.last_line(), &format!("-> ident (bind obrigatório em {quem}"), "EOF", "[barrier:use] adicione -> var; ex.: read \"Cargo.toml\" -> var")),
        }
    }

    fn ident_after_arrow(&mut self) -> Result<String, ErrJson> {
        match self.bump() {
            Some(Tok { kind: TokKind::Ident(n), .. }) => Ok(n),
            Some(Tok { kind: TokKind::Word(w), line: l }) => Err(perr(
                l,
                "ident novo após ->",
                &format!("\"{w}\""),
                &format!("\"{w}\" é palavra reservada; renomeie"),
            )),
            Some(t) => Err(perr(t.line, "ident novo após ->", &got(&t.kind), "ex.: -> r")),
            None => Err(perr(self.last_line(), "ident novo após ->", "EOF", "ex.: -> r")),
        }
    }

    /// read/http: pipe* (zero ou mais pipes — SPEC §2 corrigido).
    /// Vec vazio = sem transformação (compat v0.1); 1+N = pipes explícitos (v0.2).
    fn pipes_opt(&mut self) -> Result<Vec<Pipe>, ErrJson> {
        let mut pipes: Vec<Pipe> = Vec::new();
        while matches!(self.peek(), Some(Tok { kind: TokKind::Pipe, .. })) {
            self.bump();
            let t = self.bump().ok_or_else(|| {
                perr(self.last_line(), "pipe (. | path | length) após |", "EOF", "ex.: | . | .version | length")
            })?;
            let p = match t.kind {
                TokKind::Dot => Pipe::Json,
                TokKind::Path(segs) => Pipe::Path(segs),
                TokKind::Word(w) if w == "length" => Pipe::Length,
                k => {
                    return Err(perr(t.line, "pipe (. | path (.a.b) | length) após |", &got(&k), "ex.: | . | .package.version | length"))
                }
            };
            pipes.push(p);
        }
        Ok(pipes)
    }

    /// slot → Expr (argv/path/url/âncora): barewords viram string crua
    fn slot_expr(&mut self) -> Result<Expr, ErrJson> {
        let t = self.bump().ok_or_else(|| perr(self.last_line(), "slot (word | \"string\" | $var)", "EOF", "aspas faltando"))?;
        let l = t.line;
        match t.kind {
            TokKind::Word(w) | TokKind::Ident(w) => Ok(Expr::Literal(Value::Str(w))),
            TokKind::Num { raw, .. } | TokKind::Dur { raw, .. } => Ok(Expr::Literal(Value::Str(raw))),
            TokKind::Str(parts) => self.parts_expr(l, parts),
            TokKind::Var { name, path } => Ok(Expr::Var { name, path }),
            k => Err(perr(l, "slot (word | \"string\" | $var)", &got(&k), "aspas faltando: caracteres sintáticos exigem aspas")),
        }
    }

    /// partes de string → Expr; composta = erro (limite: slot é 1 valor)
    fn parts_expr(&self, line: usize, parts: Vec<StrPart>) -> Result<Expr, ErrJson> {
        if parts.is_empty() {
            return Ok(Expr::Literal(Value::Str(String::new())));
        }
        if parts.len() == 1 {
            if let Some(p) = parts.into_iter().next() {
                return match p {
                    StrPart::Lit(s) => Ok(Expr::Literal(Value::Str(s))),
                    StrPart::Var(v) => Ok(Expr::Var { name: v, path: vec![] }),
                };
            }
        }
        Err(perr(
            line,
            "$ident isolado ou literal",
            "string com $ no meio",
            "use $v como slot próprio; \\$ para $ literal",
        ))
    }

    // ===== exprs =====
    /// SEC-002: recursão de expr (map aninhado) com teto de profundidade
    fn expr(&mut self) -> Result<Expr, ErrJson> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            let d = self.depth;
            self.depth -= 1;
            return Err(perr(self.line(), "profundidade ≤ 64 (map/expr/parallel aninhados)", &format!("profundidade {d}"), "profundidade maxima 64"));
        }
        let r = self.expr_inner();
        self.depth -= 1;
        r
    }

    fn expr_inner(&mut self) -> Result<Expr, ErrJson> {
        let mut e = self.atom()?;
        // v0.2: pipes encadeáveis, left-assoc — ((x | p1) | p2)
        while matches!(self.peek(), Some(Tok { kind: TokKind::Pipe, .. })) {
            self.bump();
            let pt = self.bump().ok_or_else(|| {
                perr(self.last_line(), "pipe (. | path | length) após |", "EOF", "ex.: | . | .version | length")
            })?;
            let pipe = match pt.kind {
                TokKind::Dot => Pipe::Json,
                TokKind::Path(segs) => Pipe::Path(segs),
                TokKind::Word(w) if w == "length" => Pipe::Length,
                k => {
                    return Err(perr(pt.line, "pipe (. | path (.a.b) | length) após |", &got(&k), "ex.: | . | .package.version | length"))
                }
            };
            e = Expr::Piped { src: Box::new(e), pipe };
        }
        Ok(e)
    }

    /// átomo de expr (sem pipes no topo). Na posição `json expr` do http, o
    /// expr é pipe-free: pipes seguintes pertencem AO VERBO (resposta), não ao
    /// body — resolve a ambiguidade expr(pipe*) vs pipe+ do http_ (v0.2).
    fn atom(&mut self) -> Result<Expr, ErrJson> {
        let t = self.bump().ok_or_else(|| perr(self.last_line(), "expr (literal|$ident|map)", "EOF", "aspas faltando"))?;
        let l = t.line;
        Ok(match t.kind {
            TokKind::Num { raw, .. } => {
                let n: f64 = raw.parse().map_err(|_| perr(l, "número", &raw, "literal inválido"))?;
                Expr::Literal(Value::Num(n))
            }
            TokKind::Ident(w) => match w.as_str() {
                "true" => Expr::Literal(Value::Bool(true)),
                "false" => Expr::Literal(Value::Bool(false)),
                "null" => Expr::Literal(Value::Null),
                _ => return Err(perr(l, "literal | $ident | map", &format!("bareword \"{w}\""), "aspas faltando")),
            },
            TokKind::Word(w) => {
                return Err(perr(l, "literal | $ident | map", &format!("bareword \"{w}\""), "aspas faltando"))
            }
            TokKind::Str(parts) => self.parts_expr(l, parts)?,
            TokKind::Var { name, path } => Expr::Var { name, path },
            TokKind::Dur { raw, .. } => {
                return Err(perr(l, "expr (literal|$ident|map)", &raw, "DUR (ex.: 90s) só em @budget/budget:"))
            }
            TokKind::LBrace => self.map(l)?,
            k => return Err(perr(l, "expr (literal|$ident|map)", &got(&k), "aspas faltando")),
        })
    }

    /// map literal — 1 linha; pares separados por vírgula opcional (SPEC §9 ex.4).
    /// Valores = Expr completos (dinâmicos) → Expr::MapLit; chaves únicas.
    fn map(&mut self, line: usize) -> Result<Expr, ErrJson> {
        let mut pairs: Vec<(String, Expr)> = Vec::new();
        loop {
            match self.peek().map(|t| (t.kind.clone(), t.line)) {
                Some((TokKind::RBrace, _)) => {
                    self.bump();
                    return Ok(Expr::MapLit(pairs));
                }
                Some((TokKind::Comma, _)) => {
                    self.bump();
                }
                Some((TokKind::Nl, l)) => {
                    return Err(perr(l, "}", "fim de linha", "map é de 1 linha; feche com }"))
                }
                None => return Err(perr(line, "}", "EOF", "map é de 1 linha; feche com }")),
                Some((TokKind::Ident(k), _)) => {
                    self.bump();
                    self.map_pair(k, &mut pairs)?;
                }
                Some((TokKind::Str(parts), l)) => {
                    self.bump();
                    let k = match parts.as_slice() {
                        [StrPart::Lit(s)] => s.clone(),
                        [] => String::new(),
                        _ => {
                            return Err(perr(l, "chave de map literal", "$var na chave", "chave não interpola; use ident"))
                        }
                    };
                    self.map_pair(k, &mut pairs)?;
                }
                Some((TokKind::Word(w), l)) => {
                    return Err(perr(l, "chave de map (IDENT|\"string\")", &format!("\"{w}\""), &format!("\"{w}\" é reservado; use aspas: \"\"{w}\"\"")))
                }
                Some((k, l)) => {
                    return Err(perr(l, "chave de map (IDENT|\"string\")", &got(&k), "ex.: {status: \"ok\"}"))
                }
            }
        }
    }

    fn map_pair(&mut self, key: String, pairs: &mut Vec<(String, Expr)>) -> Result<(), ErrJson> {
        self.expect_colon("ex.: {chave: valor}")?;
        let v = self.expr()?;
        if pairs.iter().any(|(k, _)| k == &key) {
            return Err(perr(self.line(), "chave única", &format!("\"{key}\" duplicada"), "renomeie a chave duplicada"));
        }
        pairs.push((key, v));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pk(src: &str) -> ErrJson {
        parse(src).unwrap_err()
    }

    #[test]
    fn exemplo_canonico_build_e() {
        // build.e parseia (pipe* em read/http — SPEC §2 corrigido)
        let src = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/examples/build.e")).unwrap();
        let s = parse(&src).unwrap();
        assert_eq!(s.lang, 1);
        assert_eq!(s.grants.len(), 4);
        assert!(matches!(s.grants[0], Grant::ReadGlob(ref g) if g == "Cargo.toml"));
        assert!(matches!(s.grants[1], Grant::ExecPrefix(ref p) if p == "cargo*"));
        assert!(matches!(s.grants[3], Grant::HttpHost(ref h) if h == "status.example.com"));
        assert_eq!(s.stmts.len(), 7); // return não é stmt
        // read com pipes (v0.2)
        match &s.stmts[0].kind {
            StmtKind::Read { pipes, bind, .. } => {
                assert_eq!(pipes, &vec![Pipe::Path(vec![PathSeg::Key("package".into()), PathSeg::Key("version".into())])]);
                assert_eq!(bind.as_deref(), Some("ver"));
            }
            _ => panic!("read mal formado"),
        }
        // parallel com guards nas branches
        assert!(matches!(s.stmts[1].kind, StmtKind::Parallel { ref branches, .. } if branches.len() == 2));
        // http SEM pipe (SPEC §9 ex.4 forma) → pipes vazio; body MapLit
        match &s.stmts[5].kind {
            StmtKind::Http { pipes, body: Some(Expr::MapLit(pairs)), .. } => {
                assert!(pipes.is_empty());
                assert_eq!(pairs.len(), 3);
                assert_eq!(pairs[0].0, "repo");
                assert_eq!(pairs[0].1, Expr::Literal(Value::Str("zincos".into())));
                assert!(matches!(&pairs[1].1, Expr::Var { name, .. } if name == "ver"));
            }
            _ => panic!("json body deveria ser MapLit"),
        }
        // return com valores dinámicos reais (SPEC §9 ex.1/6)
        match &s.ret {
            Expr::MapLit(pairs) => {
                assert_eq!(pairs.len(), 3);
                assert!(matches!(&pairs[0], (k, Expr::Var { name, .. }) if k == "version" && name == "ver"));
                assert!(matches!(&pairs[1], (k, Expr::Var { name, path }) if k == "build_ms" && name == "rs"
                        && path == &vec![PathSeg::Key("build".into()), PathSeg::Key("ms".into())]));
            }
            _ => panic!("return deveria ser MapLit"),
        }
    }

    #[test]
    fn script_v02_build_e() {
        // build.e na forma v0.2 (http com pipe explícito)
        let src = "lang: 1\neffects: [read:Cargo.toml, exec:cargo*, write:dist/*, http:status.example.com]\nread Cargo.toml | .package.version -> ver\nparallel [\n  build: exec cargo build --release @budget 180s\n  test:  exec cargo test --release @retry 2 @budget 120s\n] -> rs\nassert $rs.build.code == 0\nassert $rs.test.code == 0\nwrite dist/VERSION = $ver\nhttp POST status.example.com/v1/builds json {repo: \"zincos\", version: $ver, status: \"ok\"} | . -> r\nassert $r.status == 201\nreturn {version: $ver, build_ms: $rs.build.ms, test_ms: $rs.test.ms}";
        let s = parse(src).unwrap();
        assert_eq!(s.lang, 1);
        assert_eq!(s.grants.len(), 4);
        assert!(matches!(s.grants[0], Grant::ReadGlob(ref g) if g == "Cargo.toml"));
        assert!(matches!(s.grants[1], Grant::ExecPrefix(ref p) if p == "cargo*"));
        assert!(matches!(s.grants[3], Grant::HttpHost(ref h) if h == "status.example.com"));
        assert_eq!(s.stmts.len(), 7); // return não é stmt
        // read com pipes (v0.2)
        match &s.stmts[0].kind {
            StmtKind::Read { pipes, bind, .. } => {
                assert_eq!(pipes, &vec![Pipe::Path(vec![PathSeg::Key("package".into()), PathSeg::Key("version".into())])]);
                assert_eq!(bind.as_deref(), Some("ver"));
            }
            _ => panic!("read mal formado"),
        }
        // parallel com guards nas branches
        assert!(matches!(s.stmts[1].kind, StmtKind::Parallel { ref branches, .. } if branches.len() == 2));
        // json body: map com literal + valor dinâmico (MapLit) + pipe explícito
        match &s.stmts[5].kind {
            StmtKind::Http { pipes, body: Some(Expr::MapLit(pairs)), .. } => {
                assert_eq!(pipes, &vec![Pipe::Json]);
                assert_eq!(pairs.len(), 3);
                assert_eq!(pairs[0].0, "repo");
                assert_eq!(pairs[0].1, Expr::Literal(Value::Str("zincos".into())));
                assert!(matches!(&pairs[1].1, Expr::Var { name, .. } if name == "ver"));
            }
            _ => panic!("json body deveria ser MapLit"),
        }
        // return com valores dinâmicos reais (SPEC §9 ex.1/6)
        match &s.ret {
            Expr::MapLit(pairs) => {
                assert_eq!(pairs.len(), 3);
                assert!(matches!(&pairs[0], (k, Expr::Var { name, .. }) if k == "version" && name == "ver"));
                assert!(matches!(&pairs[1], (k, Expr::Var { name, path }) if k == "build_ms" && name == "rs"
                        && path == &vec![PathSeg::Key("build".into()), PathSeg::Key("ms".into())]));
            }
            _ => panic!("return deveria ser MapLit"),
        }
    }

    #[test]
    fn pipes_encadeados_v02() {
        // SPEC §9.11: read lista.json | . | length -> n → pipes [Json, Length]
        let s = parse("lang: 1\neffects: [read:lista.json, write:out.txt]\nread lista.json | . | length -> n\nwrite out.txt = $n\nreturn $n").unwrap();
        match &s.stmts[0].kind {
            StmtKind::Read { pipes, bind, .. } => {
                assert_eq!(pipes, &vec![Pipe::Json, Pipe::Length]);
                assert_eq!(bind.as_deref(), Some("n"));
            }
            _ => panic!("read mal formado"),
        }
        // read/http sem pipe = pipes vazio (pipe* — SPEC §2 corrigido)
        let s = parse("lang: 1\neffects: [read:**]\nread Cargo.toml -> v\nreturn 1").unwrap();
        assert!(matches!(&s.stmts[0].kind, StmtKind::Read { pipes, .. } if pipes.is_empty()));
        let s = parse("lang: 1\neffects: [http:h]\nhttp GET h/x -> r\nreturn 1").unwrap();
        assert!(matches!(&s.stmts[0].kind, StmtKind::Http { pipes, .. } if pipes.is_empty()));
        // expr com 2 pipes: left-assoc ((x | p1) | p2)
        let s = parse("lang: 1\neffects: [exec:echo*]\nexec echo x -> r\nreturn $r | . | length").unwrap();
        match &s.ret {
            Expr::Piped { src, pipe: Pipe::Length } => {
                assert!(matches!(&**src, Expr::Piped { src: inner, pipe: Pipe::Json } if matches!(&**inner, Expr::Var { name, .. } if name == "r")));
            }
            _ => panic!("return deveria ser Piped aninhado left-assoc"),
        }
        // chain com path + json + length
        let s = parse("lang: 1\neffects: [read:**]\nread f.json | .a | . | length -> n\nreturn $n").unwrap();
        match &s.stmts[0].kind {
            StmtKind::Read { pipes, .. } => {
                assert_eq!(pipes.len(), 3);
                assert!(matches!(pipes[0], Pipe::Path(_)));
                assert!(matches!(pipes[1], Pipe::Json));
                assert!(matches!(pipes[2], Pipe::Length));
            }
            _ => panic!(),
        }
    }

    #[test]
    fn header_lang_effects_budget() {
        let s = parse("lang: 1\neffects: []\nbudget: 90s\nexec /bin/echo x -> v\nreturn 1").unwrap();
        assert_eq!(s.budget_ms, Some(90_000));
        let e = pk("lang: 2\neffects: []\nexec /bin/echo x -> v\nreturn 1");
        assert_eq!(e.line, 1);
        assert!(e.fix_hint.contains("lang: 1"));
        // sem header
        assert_eq!(pk("exec /bin/echo x\nreturn 1").expected, "\"lang: 1\" (primeira linha)");
        // header duplicado
        assert!(pk("lang: 1\neffects: []\neffects: []\nexec /bin/echo x -> v\nreturn 1").fix_hint.contains("header é único"));
    }

    #[test]
    fn effects_coma_e_forma_espacada() {
        let s = parse("lang: 1\neffects: [read:Cargo.toml, exec:cargo*, write:dist/*]\nexec /bin/echo x -> v\nreturn 1").unwrap();
        assert_eq!(s.grants.len(), 3);
        let s2 = parse("lang: 1\neffects: [exec : cargo*]\nexec /bin/echo x -> v\nreturn 1").unwrap();
        assert!(matches!(s2.grants[0], Grant::ExecPrefix(ref p) if p == "cargo*"));
        // read vazio
        assert_eq!(pk("lang: 1\neffects: [read]\nexec /bin/echo x -> v\nreturn 1").rule, "parse");
        // http com porta no grant = erro
        assert!(pk("lang: 1\neffects: [http:127.0.0.1:8123]\nexec /bin/echo x -> v\nreturn 1").fix_hint.contains("porta vai na URL"));
        // efeito alucinado
        assert!(pk("lang: 1\neffects: [frobnicate]\nexec /bin/echo x -> v\nreturn 1").expected.contains("efeito"));
    }

    #[test]
    fn guards_parse_e_limites() {
        let s = parse("lang: 1\neffects: [exec:/bin/*]\nexec /bin/echo x @retry 3 @budget 90s @when true -> v\nreturn 1").unwrap();
        match &s.stmts[0].kind {
            StmtKind::Exec { guards, .. } => {
                assert_eq!(guards.len(), 3);
                assert!(matches!(guards[0], Guard::Retry(3)));
                assert!(matches!(guards[1], Guard::BudgetMs(90_000)));
                assert!(matches!(guards[2], Guard::When(_)));
            }
            _ => panic!(),
        }
        // retry > 3
        let e = pk("lang: 1\neffects: [exec:/bin/*]\nexec /bin/echo x @retry 4 -> v\nreturn 1");
        assert_eq!(e.rule, "parse");
        assert!(e.fix_hint.contains("0-3"));
        // guard duplicado
        assert!(pk("lang: 1\neffects: [exec:/bin/*]\nexec /bin/echo x @retry 1 @retry 2 -> v\nreturn 1").expected.contains("guard único"));
        // dur sem unidade
        assert!(pk("lang: 1\neffects: [exec:/bin/*]\nexec /bin/echo x @budget 90 -> v\nreturn 1").expected.contains("DUR"));
        // @when com comparação = fora da gramática (when recebe expr simples)
        let e = pk("lang: 1\neffects: [exec:/bin/*]\nexec /bin/echo x @when $v == 1 -> v\nreturn 1");
        assert_eq!(e.rule, "parse");
        assert!(e.expected.contains("fim de linha"));
    }

    #[test]
    fn write_tres_modos() {
        let s = parse("lang: 1\neffects: [write:dist/*]\nwrite dist/VERSION = \"1.0\"\nreturn 1").unwrap();
        assert!(matches!(&s.stmts[0].kind, StmtKind::Write { op: WriteOp::Set(_), .. }));
        let s = parse("lang: 1\neffects: [write:dist/*]\nwrite dist/log += $v\nreturn 1").unwrap();
        assert!(matches!(&s.stmts[0].kind, StmtKind::Write { op: WriteOp::Append(_), .. }));
        let s = parse("lang: 1\neffects: [write:src/*]\nwrite src/f.rs replace \"A: 30\" with \"A: 60\"\nreturn 1").unwrap();
        match &s.stmts[0].kind {
            StmtKind::Write { op: WriteOp::Replace { anchor, with }, .. } => {
                assert_eq!(anchor, &Expr::Literal(Value::Str("A: 30".into())));
                assert_eq!(with, &Expr::Literal(Value::Str("A: 60".into())));
            }
            _ => panic!(),
        }
        // += com valor piped
        let s = parse("lang: 1\neffects: [write:dist/*]\nwrite dist/x = $r | .tag\nreturn 1").unwrap();
        assert!(matches!(&s.stmts[0].kind, StmtKind::Write { op: WriteOp::Set(Expr::Piped { .. }), .. }));
    }

    #[test]
    fn http_metodo_body_pipe() {
        let s = parse("lang: 1\neffects: [http:127.0.0.1]\nhttp GET 127.0.0.1:8123/x | .tag_name -> tag\nreturn $tag").unwrap();
        match &s.stmts[0].kind {
            StmtKind::Http { method: Method::Get, url, pipes, bind, .. } => {
                assert_eq!(url, &Expr::Literal(Value::Str("127.0.0.1:8123/x".into())));
                assert_eq!(pipes, &vec![Pipe::Path(vec![PathSeg::Key("tag_name".into())])]);
                assert_eq!(bind.as_deref(), Some("tag"));
            }
            _ => panic!(),
        }
        // body json com map literal (valores dinâmicos ok)
        let s = parse("lang: 1\neffects: [http:127.0.0.1]\nhttp POST 127.0.0.1:8123/v1/report json {status: \"ok\", build: \"main-42\"} -> r\nreturn 1").unwrap();
        match &s.stmts[0].kind {
            StmtKind::Http { method: Method::Post, body: Some(Expr::MapLit(pairs)), .. } => {
                assert_eq!(pairs[0], ("status".to_string(), Expr::Literal(Value::Str("ok".into()))));
                assert_eq!(pairs[1], ("build".to_string(), Expr::Literal(Value::Str("main-42".into()))));
            }
            _ => panic!("json body deveria ser MapLit"),
        }
        // map com valor dinâmico real (SPEC §9 ex.1/6)
        let s = parse("lang: 1\neffects: [exec:/bin/*]\nexec /bin/echo x -> t\nreturn {tests: $t.out}").unwrap();
        match &s.ret {
            Expr::MapLit(pairs) => {
                assert!(matches!(&pairs[0], (k, Expr::Var { name, path }) if k == "tests" && name == "t"
                        && path == &vec![PathSeg::Key("out".into())]));
            }
            _ => panic!("return deveria ser MapLit"),
        }
        // chave duplicada = erro
        assert!(pk("lang: 1\neffects: [exec:/bin/*]\nexec /bin/echo x -> v\nreturn {a: 1, a: 2}").fix_hint.contains("duplicada"));
        // método inválido
        assert!(pk("lang: 1\neffects: [http:x]\nhttp get x/1 -> r\nreturn 1").expected.contains("METHOD"));
    }

    #[test]
    fn parallel_multiline_e_nested() {
        let s = parse("lang: 1\neffects: [exec:/bin/echo*]\nparallel [\n  unit: exec /bin/echo u\n  e2e: exec /bin/echo e @budget 120s\n] -> rs\nreturn $rs.unit.code").unwrap();
        match &s.stmts[0].kind {
            StmtKind::Parallel { branches, bind } => {
                assert_eq!(branches.len(), 2);
                assert_eq!(branches[0].name, "unit");
                assert_eq!(bind.as_deref(), Some("rs"));
            }
            _ => panic!(),
        }
        // nested
        let s = parse("lang: 1\neffects: [exec:/bin/echo*]\nparallel [\n  a: exec /bin/echo 1\n  b: parallel [\n    c: exec /bin/echo 2\n    d: exec /bin/echo 3\n  ] -> in\n] -> rs\nreturn 1").unwrap();
        assert!(matches!(&s.stmts[0].kind, StmtKind::Parallel { branches, .. } if matches!(&branches[1].stmt.kind, StmtKind::Parallel { .. })));
        // vazio
        assert!(pk("lang: 1\neffects: []\nparallel [] -> rs\nreturn 1").expected.contains("branch"));
        // sem bind
        assert!(pk("lang: 1\neffects: []\nparallel [\n  a: exec /bin/echo 1\n]\nreturn 1").expected.contains("bind obrigatório"));
        // branch não fecha em `]` na mesma linha: `]` não é slot (aspas exigem);
        // erro de parse na linha do parallel
        let e = pk("lang: 1\neffects: [exec:/bin/*]\nparallel [a: exec /bin/echo 1] -> rs\nreturn 1");
        assert_eq!(e.line, 3);
        assert_eq!(e.rule, "parse");
        assert!(e.got == "]" || e.expected.contains("fim de linha"));
    }

    #[test]
    fn binds_obrigatorios_e_regras() {
        // read sem bind
        assert!(pk("lang: 1\neffects: [read:*]\nread Cargo.toml\nreturn 1").expected.contains("bind obrigatório em read"));
        // bind reservado
        let e = pk("lang: 1\neffects: [read:*]\nread Cargo.toml -> retry\nreturn 1");
        assert!(e.fix_hint.contains("reservada"));
        // bind não-ident
        assert!(pk("lang: 1\neffects: [read:*]\nread Cargo.toml -> a.b\nreturn 1").expected.contains("ident novo"));
        // assert com guard = erro
        assert!(pk("lang: 1\neffects: []\nassert $x == 1 @retry 1\nreturn 1").fix_hint.contains("zero-efeito"));
        // assert com bind = erro
        assert!(pk("lang: 1\neffects: []\nassert $x == 1 -> b\nreturn 1").fix_hint.contains("zero-efeito"));
    }

    #[test]
    fn negativos_estruturais() {
        // verbo alucinado
        let e = pk("lang: 1\neffects: [http:x]\nfetch http://x/y\nreturn 1");
        assert_eq!(e.line, 3);
        assert_eq!(e.rule, "parse");
        assert_eq!(e.blocked_effect, "all (script nunca executou)");
        assert_eq!(e.fix_hint, "verbo \"fetch\" não existe; use http");
        // if = fora do v0
        assert!(pk("lang: 1\neffects: []\nif $x\nreturn 1").fix_hint.contains("fora do v0"));
        // return ausente
        assert!(pk("lang: 1\neffects: []\nexec /bin/echo x -> v").expected.contains("return"));
        // statement após return
        assert!(pk("lang: 1\neffects: []\nexec /bin/echo x -> v\nreturn 1\nexec /bin/echo y -> w").expected.contains("última linha"));
        // zero statements
        assert!(pk("lang: 1\neffects: []\nreturn 1").expected.contains("statement"));
        // bareword em expr
        let e = pk("lang: 1\neffects: []\nassert $x == cargo\nreturn 1");
        assert_eq!(e.fix_hint, "aspas faltando");
        // interpolação composta
        assert!(pk("lang: 1\neffects: [exec:/bin/*]\nexec /bin/echo x -> v\nreturn \"a$v\"").fix_hint.contains("slot próprio"));
        // map multiline
        assert!(pk("lang: 1\neffects: [exec:/bin/*]\nexec /bin/echo x -> v\nreturn {a: 1,").expected.contains("}"));
    }

    #[test]
    fn grammar_docs() {
        assert!(grammar_ebnf().starts_with("script   ::="));
        assert!(grammar_ebnf().contains("parallel  ::= \"parallel\" \"[\" ( IDENT \":\" stmt )+ \"]\""));
        assert!(grammar_gbnf().starts_with("# ergon v0.1"));
        assert!(grammar_gbnf().contains("root ::= script"));
        assert!(grammar_gbnf().contains("return-stmt"));
    }
}
