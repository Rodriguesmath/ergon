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
        pipe: Option<Pipe>,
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
        pipe: Option<Pipe>,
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
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum VerbTag {
    Exec,
    Read,
    Write,
    Http,
    Assert,
    Parallel,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub enum Sched {
    Seq,
    Par(Vec<String>),
}

#[derive(Debug, Clone, Serialize)]
pub struct PlanStep {
    pub step: usize,
    pub line: usize,
    pub verb: VerbTag,
    pub effect: String,
    pub sched: Sched,
}

#[derive(Debug, Clone, Serialize)]
pub struct Plan {
    pub lang: u32,
    pub steps: Vec<PlanStep>,
    pub conflicts: Vec<String>,
    pub errors: Vec<ErrJson>,
    pub gates: Vec<String>,
}

// ===== Erro (SPEC §6 — formato fixo) =====
#[derive(Debug, Clone, Serialize)]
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
pub fn glob_match(pat: &str, path: &str) -> bool {
    if !pat.contains('*') {
        return pat == path;
    }
    fn segs(s: &str) -> Vec<String> {
        s.split('/').map(|x| x.to_string()).collect()
    }
    // dentro do segmento: '*' casa qualquer sequência SEM '/'
    fn rec(p: &[u8], s: &[u8]) -> bool {
        if p.is_empty() {
            return s.is_empty();
        }
        if p[0] == b'*' {
            for i in 0..=s.len() {
                if rec(&p[1..], &s[i..]) {
                    return true;
                }
            }
            return false;
        }
        if s.is_empty() {
            return false;
        }
        p[0] == s[0] && rec(&p[1..], &s[1..])
    }
    fn walk(p: &[String], s: &[String]) -> bool {
        if p.is_empty() {
            return s.is_empty();
        }
        if p[0] == "**" {
            for i in 0..=s.len() {
                if walk(&p[1..], &s[i..]) {
                    return true;
                }
            }
            return false;
        }
        if s.is_empty() {
            return false;
        }
        rec(p[0].as_bytes(), s[0].as_bytes()) && walk(&p[1..], &s[1..])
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
    fn glob_prefixo_exec() {
        assert!(glob_match("cargo*", "cargo"));
        assert!(glob_match("cargo*", "cargo-build-x"));
        assert!(!glob_match("cargo*", "make"));
    }

    #[test]
    fn valor_json() {
        let v = Value::from_json("{\"a\": [1, 2], \"b\": null}").unwrap();
        assert!(matches!(v, Value::Map(_)));
        assert_eq!(Value::Num(0.0).to_json(), "0.0");
    }
}
