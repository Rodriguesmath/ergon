//! Tipos compartilhados FROZEN (CONTRACTS.md). Frente (parser/analyze) e runtime
//! dependem exclusivamente destas formas. Não alterar sem atualizar CONTRACTS.md.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

// ===== Valores =====
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Value {
    Bool(bool),
    Num(f64),
    Str(String),
    Null,
    List(Vec<Value>),
    Map(BTreeMap<String, Value>),
}

impl Value {
    pub fn type_name(&self) -> &'static str {
        match self {
            Value::Null => "null",
            Value::Bool(_) => "bool",
            Value::Num(_) => "number",
            Value::Str(_) => "string",
            Value::List(_) => "list",
            Value::Map(_) => "map",
        }
    }
    pub fn to_json(&self) -> String {
        serde_json::to_string(self).unwrap_or_else(|_| "null".to_string())
    }
    pub fn from_json(s: &str) -> Result<Value, String> {
        serde_json::from_str(s).map_err(|e| format!("conteúdo não é JSON: {e}"))
    }
}

// ===== AST =====
#[derive(Debug, Clone, PartialEq)]
pub enum PathSeg {
    Key(String),
    Index(usize),
    Wild, // []
}

#[derive(Debug, Clone, PartialEq)]
pub enum Pipe {
    Path(Vec<PathSeg>),
    Length,
    Json, // "| ." — parse JSON explícito (SPEC §2 notes)
}

#[derive(Debug, Clone, PartialEq)]
pub enum Expr {
    Literal(Value),
    /// $x  ou  $x.a.b[0]  (path colado, sem `|`)
    Var { name: String, path: Vec<PathSeg> },
    /// <expr> | .a.b  |  <expr> | length
    Piped { src: Box<Expr>, pipe: Pipe },
    /// {k: expr, ...} — map literal com valores dinâmicos (chave IDENT|STRING)
    MapLit(Vec<(String, Expr)>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Method {
    Get,
    Post,
    Put,
    Patch,
    Delete,
    Head,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CmpOp {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    Contains,
    Like,
}

#[derive(Debug, Clone)]
pub enum Guard {
    Retry(u32),
    BudgetMs(u64),
    When(Expr),
}

#[derive(Debug, Clone)]
pub enum WriteOp {
    Set(Expr),
    Append(Expr),
    Replace { anchor: Expr, with: Expr },
}

#[derive(Debug, Clone)]
pub enum StmtKind {
    Exec {
        argv: Vec<Expr>,
        guards: Vec<Guard>,
        bind: Option<String>,
    },
    Read {
        path: Expr,
        pipes: Vec<Pipe>,
        guards: Vec<Guard>,
        bind: Option<String>,
    },
    Write {
        path: Expr,
        op: WriteOp,
        guards: Vec<Guard>,
        bind: Option<String>,
    },
    Http {
        method: Method,
        url: Expr,
        body: Option<Expr>,
        pipes: Vec<Pipe>,
        guards: Vec<Guard>,
        bind: Option<String>,
    },
    Assert {
        negate: bool,
        lhs: Expr,
        op: CmpOp,
        rhs: Expr,
    },
    Parallel {
        branches: Vec<Branch>,
        bind: Option<String>,
    },
}

#[derive(Debug, Clone)]
pub struct Branch {
    pub name: String,
    pub stmt: Box<Stmt>,
}

#[derive(Debug, Clone)]
pub struct Stmt {
    pub line: usize,
    pub kind: StmtKind,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Grant {
    ExecAny,
    ExecPrefix(String),
    ReadGlob(String),
    WriteGlob(String),
    HttpHost(String),
}

#[derive(Debug, Clone)]
pub struct Script {
    pub lang: u32,
    pub grants: Vec<Grant>,
    pub budget_ms: Option<u64>,
    pub stmts: Vec<Stmt>,
    pub ret: Expr,
}

// ===== Plano (saída de analyze; SPEC §1 pipeline) =====
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum VerbTag {
    Exec,
    Read,
    Write,
    Http,
    Assert,
    Parallel,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub enum Sched {
    Seq,
    Par(Vec<String>),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlanStep {
    pub step: usize,
    pub line: usize,
    pub verb: VerbTag,
    pub effect: String,
    pub sched: Sched,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Plan {
    pub lang: u32,
    pub steps: Vec<PlanStep>,
    pub conflicts: Vec<String>,
    pub errors: Vec<ErrJson>,
    pub gates: Vec<String>,
}

// ===== Erro (SPEC §6 — formato fixo) =====
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ErrJson {
    pub line: usize,
    pub rule: String, // parse|grant|conflict|rebind|var|gate|assert|exec|read|write|http|budget|journal
    pub expected: String,
    pub got: String,
    pub blocked_effect: String,
    pub fix_hint: String,
}

// ===== Journal (SPEC §7) =====
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JournalRecord {
    pub seq: u64,
    pub step: usize,
    /// "start" (fsync ANTES do efeito — WAL SPEC §7) | "end" (registro completo)
    pub phase: String,
    pub verb: String,
    pub effect: String,
    pub args_hash: String,
    pub attempt: u32,
    pub started_ms: u64,
    pub ended_ms: u64,
    pub nondet: Option<Value>,
    pub result: Value,
    pub spill: Option<String>,
}

// ===== Execução =====
#[derive(Debug, Clone)]
pub struct RunOpts {
    pub approve: bool,
    pub from_step: Option<usize>,
    pub run_id: String,
    pub state_dir: std::path::PathBuf,
}

#[derive(Debug, Clone)]
pub struct RunResult {
    pub code: i32,
    pub out: String,
}

// ===== Glob (SPEC §2: `*` um nível, `**` qualquer profundidade, sem curinga = literal) =====
// Endurecimento (sec-audit SEC-003/005): paths sujos nunca casam (chokepoint de grants);
// matching linear (sem backtracking exponencial).
/// Paths v0: relativos, sem segmentos `.`/`..`, sem vazio (sem absoluto, sem `//`).
pub fn path_clean(p: &str) -> bool {
    !p.is_empty()
        && !p.starts_with('/')
        && p.split('/').all(|s| !s.is_empty() && s != "." && s != "..")
}

/// Match de grant `exec:prefix*` contra argv0 (§23.1/§23.8): argv0 é nome de
/// programa — NÃO passa por path_clean (absoluto válido e recomendado), MAS tem
/// higiene própria (DELTA-1 do re-audit): sem `\0`, sem segmentos `.`/`..`,
/// sem `//` interior; `*` do grant nunca cruza `/` (prefixo confinado).
pub fn exec_match(pat: &str, argv0: &str) -> bool {
    if argv0.is_empty() || argv0.contains('\0') {
        return false;
    }
    // higiene de argv0: segmentos "."/".." proibidos; vazio só como raiz absoluta
    let bad = argv0
        .split('/')
        .enumerate()
        .any(|(i, s)| s == "." || s == ".." || (s.is_empty() && !(i == 0 && argv0.starts_with('/'))));
    if bad {
        return false;
    }
    match pat.strip_suffix('*') {
        None => pat == argv0,
        Some(pfx) => {
            if pfx.contains('*') {
                return false; // grant válida: 1 estrela, só no fim
            }
            // estrela expande apenas dentro do último segmento
            argv0.starts_with(pfx) && !argv0[pfx.len()..].contains('/')
        }
    }
}

pub fn glob_match(pat: &str, path: &str) -> bool {
    if !path_clean(path) {
        return false; // SEC-003: `dist/../x` nunca casa grant algum
    }
    if !pat.contains('*') {
        return pat == path;
    }
    fn segs(s: &str) -> Vec<String> {
        s.split('/').map(|x| x.to_string()).collect()
    }
    /// wildcard `*` dentro do segmento — algoritmo guloso linear (SEC-005)
    fn seg_match(p: &str, s: &str) -> bool {
        let (p, s) = (p.as_bytes(), s.as_bytes());
        let (mut pi, mut si) = (0usize, 0usize);
        let (mut star, mut mark) = (usize::MAX, 0usize);
        while si < s.len() {
            if pi < p.len() && p[pi] == b'*' {
                star = pi;
                mark = si;
                pi += 1;
            } else if pi < p.len() && p[pi] == s[si] {
                pi += 1;
                si += 1;
            } else if star != usize::MAX {
                mark += 1;
                si = mark;
                pi = star + 1;
            } else {
                return false;
            }
        }
        while pi < p.len() && p[pi] == b'*' {
            pi += 1;
        }
        pi == p.len()
    }
    /// `**` = wildcard no nível de segmento — mesmo algoritmo guloso
    fn walk(p: &[String], s: &[String]) -> bool {
        let (mut pi, mut si) = (0usize, 0usize);
        let (mut star, mut mark) = (usize::MAX, 0usize);
        while si < s.len() {
            if pi < p.len() && p[pi] == "**" {
                star = pi;
                mark = si;
                pi += 1;
            } else if pi < p.len() && seg_match(&p[pi], &s[si]) {
                pi += 1;
                si += 1;
            } else if star != usize::MAX {
                mark += 1;
                si = mark;
                pi = star + 1;
            } else {
                return false;
            }
        }
        while pi < p.len() && p[pi] == "**" {
            pi += 1;
        }
        pi == p.len()
    }
    walk(&segs(pat), &segs(path))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn glob_basico() {
        assert!(glob_match("dist/*", "dist/VERSION"));
        assert!(!glob_match("dist/*", "dist/a/b"));
        assert!(glob_match("dist/**", "dist/a/b"));
        assert!(glob_match("src/**", "src"));
        assert!(glob_match("Cargo.toml", "Cargo.toml"));
        assert!(!glob_match("Cargo.toml", "Cargo.lock"));
    }

    #[test]
    fn glob_endurecido_sec003() {
        // paths sujos nunca casam — nenhum grant cobre escape
        assert!(!glob_match("dist/**", "dist/../fora.txt"));
        assert!(!glob_match("**", "/etc/passwd"));
        assert!(!glob_match("**", "../../etc/shadow"));
        assert!(!glob_match("**", "src/./x"));
        assert!(!glob_match("**", ""));
        assert!(!glob_match("**", "dist//x"));
        assert!(glob_match("dist/**", "dist/a/b/c"));
    }

    #[test]
    fn glob_linear_sem_redos_sec005() {
        // padrão que era exponencial no backtracking: deve ser instantâneo
        let pat = "*a*a*a*a*a*a*a*a*a*a*b";
        let txt = "a".repeat(64);
        assert!(!glob_match(pat, &txt)); // termina rápido = passa
        let pat2 = "*".repeat(28) + "x";
        assert!(!glob_match(&pat2, &"y".repeat(64)));
    }

    #[test]
    fn glob_prefixo_exec() {
        assert!(glob_match("cargo*", "cargo"));
        assert!(glob_match("cargo*", "cargo-build-x"));
        assert!(!glob_match("cargo*", "make"));
    }


    #[test]
    fn exec_match_sem_path_clean() {
        assert!(exec_match("/bin/echo*", "/bin/echo"));
        assert!(exec_match("cargo*", "cargo"));
        assert!(exec_match("echo", "echo"));
        assert!(!exec_match("cargo*", "/bin/sh"));
    }

    #[test]
    fn exec_match_delta1_estrela_nao_cruzam_barra() {
        // PoC do re-audit: grant exec:cargo* executando cargo/../evil.sh
        assert!(!exec_match("cargo*", "cargo/../evil.sh"));
        assert!(!exec_match("cargo*", "cargo/"));
        assert!(!exec_match("*", "/bin/sh"));
        assert!(!exec_match("cargo*", ""));
        assert!(!exec_match("cargo*", "cargo//x"));
        assert!(exec_match("cargo*", "cargo-build"));
        assert!(exec_match("/bin/echo*", "/bin/echo-x"));
        assert!(!exec_match("/bin/echo*", "/bin/echo/../evil"));
    }

    #[test]
    fn valor_json() {
        let v = Value::from_json("{\"a\": [1, 2], \"b\": null}").unwrap();
        assert!(matches!(v, Value::Map(_)));
        assert_eq!(Value::Num(0.0).to_json(), "0.0");
    }
}
