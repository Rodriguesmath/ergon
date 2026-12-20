//! BACK: executor — SPEC §1, §4-§7; CONTRACTS 14-18.
//! Loop de steps; when-skip registrado; retry 250ms·2^(n-1) só em falha de verbo;
//! budget global (header) + por-verbo; gate code 3; stdout micro-schema; spill no return.

use crate::types::*;
use crate::{journal, spill, verbs};
use std::collections::BTreeMap;
use std::sync::mpsc;
use std::time::{Duration, Instant};

pub use crate::types::RunOpts;

// ===== infra =====
fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn vmap(pairs: Vec<(&str, Value)>) -> Value {
    let mut m = BTreeMap::new();
    for (k, v) in pairs {
        m.insert(k.to_string(), v);
    }
    Value::Map(m)
}

/// registro de journal por tentativa de passo
struct StepRec {
    step: usize,
    verb: &'static str,
    effect: String,
    args: Value,
    result: Value,
    spills: Vec<(String, String)>,
    nondet: Option<Value>,
    started_ms: u64,
    ended_ms: u64,
    attempt: u32,
    spill_path: Option<String>,
}

struct RFail {
    code: i32,
    ej: ErrJson,
    recs: Vec<StepRec>,
}

struct StepVal {
    /// None = skipped (quando falso)
    val: Option<Value>,
    recs: Vec<StepRec>,
}

/// contexto de execução (grants + budgets + blocked_effect corrente)
#[derive(Clone, Copy)]
struct Ctx<'a> {
    grants: &'a [Grant],
    header_budget: Option<u64>,
    gdl: Option<Instant>,
    blocked: &'a str,
}

// ===== eval (checagem online de variáveis — Synchromesh C03) =====
fn eval(e: &Expr, env: &BTreeMap<String, Value>, line: usize, blocked: &str) -> Result<Value, RFail> {
    match e {
        Expr::Literal(v) => Ok(v.clone()),
        Expr::Var { name, path } => {
            let base = match env.get(name) {
                Some(v) => v.clone(),
                None => {
                    return Err(RFail {
                        code: 3,
                        ej: verbs::err(line, "var", format!("${name}"), "ident não declarado", blocked, "declare com -> ident antes de usar"),
                        recs: vec![],
                    })
                }
            };
            Ok(verbs::nav(base, path))
        }
        Expr::Piped { src, pipe } => {
            let v = eval(src, env, line, blocked)?;
            match pipe {
                Pipe::Path(segs) => match &v {
                    // pipe sobre string = coercao JSON (SPEC §3)
                    Value::Str(s) => {
                        let j = Value::from_json(s).map_err(|e| RFail {
                            code: 2,
                            ej: verbs::err(line, "read", "JSON válido", e, blocked, "conteúdo não é JSON"),
                            recs: vec![],
                        })?;
                        Ok(verbs::nav(j, segs))
                    }
                    _ => Ok(verbs::nav(v, segs)),
                },
                Pipe::Length => Ok(verbs::length_value(line, &v, blocked)),
            }
        }
        // map literal: valores resolvidos recursivamente no ambiente atual (SPEC §2 map)
        Expr::MapLit(pairs) => {
            let mut m = BTreeMap::new();
            for (k, e) in pairs {
                let v = eval(e, env, line, blocked)?;
                m.insert(k.clone(), v);
            }
            Ok(Value::Map(m))
        }
    }
}

fn truthy(v: &Value) -> bool {
    match v {
        Value::Bool(b) => *b,
        Value::Num(n) => *n != 0.0,
        Value::Str(s) => !s.is_empty(),
        Value::Null => false,
        Value::List(xs) => !xs.is_empty(),
        Value::Map(m) => !m.is_empty(),
    }
}

fn op_str(op: CmpOp) -> &'static str {
    match op {
        CmpOp::Eq => "==",
        CmpOp::Ne => "!=",
        CmpOp::Lt => "<",
        CmpOp::Le => "<=",
        CmpOp::Gt => ">",
        CmpOp::Ge => ">=",
        CmpOp::Contains => "contains",
        CmpOp::Like => "like",
    }
}

/// assert ops — CONTRACTS 13
fn cmp_op(a: &Value, op: CmpOp, b: &Value, line: usize, blocked: &str) -> Result<bool, RFail> {
    let bad = |exp: &str, got: &str| RFail {
        code: 2,
        ej: verbs::err(line, "assert", exp, got, blocked, "ajuste os operandos (tipo incompatível com a operação)"),
        recs: vec![],
    };
    match op {
        CmpOp::Eq => Ok(a == b),
        CmpOp::Ne => Ok(a != b),
        CmpOp::Lt | CmpOp::Le | CmpOp::Gt | CmpOp::Ge => match (a, b) {
            (Value::Num(x), Value::Num(y)) => Ok(match op {
                CmpOp::Lt => x < y,
                CmpOp::Le => x <= y,
                CmpOp::Gt => x > y,
                _ => x >= y,
            }),
            _ => Err(bad("numbers", format!("{:?} {:?} {} {}", a.type_name(), b.type_name(), op_str(op), "?").as_str())),
        },
        CmpOp::Contains => match a {
            Value::Str(s) => match b {
                Value::Str(n) => Ok(s.contains(n.as_str())),
                _ => Err(bad("string contains string", format!("{} contains {}", a.type_name(), b.type_name()).as_str())),
            },
            Value::List(xs) => Ok(xs.contains(b)),
            Value::Map(m) => match b {
                Value::Str(k) => Ok(m.contains_key(k)),
                _ => Err(bad("map contains chave string", format!("{}", b.type_name()).as_str())),
            },
            _ => Err(bad("string|list|map", a.type_name())),
        },
        CmpOp::Like => match (a, b) {
            (Value::Str(t), Value::Str(p)) => Ok(glob_match(p, t)),
            _ => Err(bad("string like glob", format!("{:?} like {:?}", a.type_name(), b.type_name()).as_str())),
        },
    }
}

// ===== guards =====
fn guards_of(stmt: &Stmt) -> &[Guard] {
    match &stmt.kind {
        StmtKind::Exec { guards, .. }
        | StmtKind::Read { guards, .. }
        | StmtKind::Write { guards, .. }
        | StmtKind::Http { guards, .. } => guards,
        _ => &[],
    }
}

fn when_guard(g: &[Guard]) -> Option<&Expr> {
    g.iter().find_map(|x| if let Guard::When(e) = x { Some(e) } else { None })
}

fn retry_guard(g: &[Guard]) -> u32 {
    g.iter().find_map(|x| if let Guard::Retry(n) = x { Some(*n) } else { None }).unwrap_or(0)
}

fn budget_guard(g: &[Guard]) -> Option<u64> {
    g.iter().find_map(|x| if let Guard::BudgetMs(ms) = x { Some(*ms) } else { None })
}

/// budget do verbo: @budget > header > (http: 30s default) — sempre limitado ao global restante
fn verb_budget(stmt: &Stmt, ctx: &Ctx, is_http: bool) -> Option<u64> {
    let vb = budget_guard(guards_of(stmt))
        .or(ctx.header_budget)
        .or(if is_http { Some(30_000) } else { None });
    match ctx.gdl {
        Some(dl) => {
            let rest = dl.saturating_duration_since(Instant::now()).as_millis() as u64;
            Some(vb.map_or(rest, |b| b.min(rest)))
        }
        None => vb,
    }
}

fn bind_of(stmt: &Stmt) -> Option<&String> {
    match &stmt.kind {
        StmtKind::Exec { bind, .. }
        | StmtKind::Read { bind, .. }
        | StmtKind::Write { bind, .. }
        | StmtKind::Http { bind, .. }
        | StmtKind::Parallel { bind, .. } => bind.as_ref(),
        StmtKind::Assert { .. } => None,
    }
}

/// efeito estático aproximado (literals) — para blocked_effect e records de skip
fn effect_hint(stmt: &Stmt) -> String {
    match &stmt.kind {
        StmtKind::Exec { argv, .. } => match argv.first() {
            Some(Expr::Literal(Value::Str(s))) => format!("exec:{s}"),
            _ => "exec:<expr>".to_string(),
        },
        StmtKind::Read { path, .. } => match path {
            Expr::Literal(Value::Str(s)) => format!("read:{s}"),
            _ => "read:<expr>".to_string(),
        },
        StmtKind::Write { path, .. } => match path {
            Expr::Literal(Value::Str(s)) => format!("write:{s}"),
            _ => "write:<expr>".to_string(),
        },
        StmtKind::Http { url, .. } => match url {
            Expr::Literal(Value::Str(s)) => format!("http:{}", host_of(s)),
            _ => "http:<expr>".to_string(),
        },
        StmtKind::Assert { .. } => "assert".to_string(),
        StmtKind::Parallel { .. } => "parallel".to_string(),
    }
}

/// o que NAO rolou: efeitos dos steps [idx..] (include_self) ate o fim
fn blocked_effects(script: &Script, idx: usize, include_self: bool) -> String {
    let from = if include_self { idx } else { idx + 1 };
    let from = from.min(script.stmts.len());
    script.stmts[from..]
        .iter()
        .map(effect_hint)
        .collect::<Vec<_>>()
        .join(",")
        .trim()
        .to_string()
}

fn host_of(url: &str) -> String {
    let rest = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
        .unwrap_or(url);
    let hp = rest.split('/').next().unwrap_or(rest);
    let h = if hp.starts_with('[') {
        match hp.find(']') {
            Some(i) => &hp[1..i],
            None => hp,
        }
    } else {
        match hp.rsplit_once(':') {
            Some((h, _)) => h,
            None => hp,
        }
    };
    h.to_string()
}

// ===== grants re-check no uso (TOCTOU — CONTRACTS 3/10) =====
fn grant_exec_ok(grants: &[Grant], argv0: &str) -> bool {
    grants.iter().any(|g| match g {
        Grant::ExecAny => true,
        Grant::ExecPrefix(p) => crate::types::exec_match(p, argv0),
        _ => false,
    })
}

fn grant_read_ok(grants: &[Grant], path: &str) -> bool {
    grants.iter().any(|g| match g {
        Grant::ReadGlob(gg) => glob_match(gg, path),
        _ => false,
    })
}

fn grant_write_ok(grants: &[Grant], path: &str) -> bool {
    grants.iter().any(|g| match g {
        Grant::WriteGlob(gg) => glob_match(gg, path),
        _ => false,
    })
}

fn grant_http_ok(grants: &[Grant], host: &str) -> bool {
    grants.iter().any(|g| match g {
        Grant::HttpHost(h) => h == host,
        _ => false,
    })
}

// ===== records =====
fn rec_ok(step: usize, verb: &'static str, effect: String, args: Value, result: Value, spills: Vec<(String, String)>, started: u64) -> StepRec {
    StepRec {
        step,
        verb,
        effect,
        args,
        result,
        spills,
        nondet: None,
        started_ms: started,
        ended_ms: now_ms(),
        attempt: 1,
        spill_path: None,
    }
}

fn rec_fail(step: usize, verb: &'static str, effect: String, args: Value, ej: &ErrJson, started: u64) -> StepRec {
    StepRec {
        step,
        verb,
        effect,
        args,
        result: vmap(vec![
            ("ok", Value::Bool(false)),
            ("rule", Value::Str(ej.rule.clone())),
            ("got", Value::Str(ej.got.clone())),
        ]),
        spills: vec![],
        nondet: None,
        started_ms: started,
        ended_ms: now_ms(),
        attempt: 1,
        spill_path: None,
    }
}

fn rec_skip(step: usize, verb: &'static str, effect: String) -> StepRec {
    StepRec {
        step,
        verb,
        effect,
        args: Value::Null,
        result: vmap(vec![("skipped", Value::Bool(true))]),
        spills: vec![],
        nondet: None,
        started_ms: now_ms(),
        ended_ms: now_ms(),
        attempt: 1,
        spill_path: None,
    }
}

fn as_fail(step: usize, verb: &'static str, effect: String, args: Value, started: u64, vf: &verbs::VFail) -> RFail {
    RFail {
        code: vf.code,
        ej: vf.ej.clone(),
        recs: vec![rec_fail(step, verb, effect, args, &vf.ej, started)],
    }
}

// ===== verbos: 1 tentativa =====
/// SEC-009/WAL (§23.2): registro "start" com fsync ANTES do efeito
fn wal_start(
    jr: &mut Option<&mut journal::Journal>,
    step: usize,
    verb: &'static str,
    effect: &str,
    args: &Value,
    attempt: u32,
    started_ms: u64,
    line: usize,
    blocked: &str,
) -> Result<(), RFail> {
    if let Some(j) = jr.as_deref_mut() {
        let rec = JournalRecord {
            seq: j.next_seq,
            phase: "start".into(),
            step,
            verb: verb.to_string(),
            effect: effect.to_string(),
            args_hash: journal::args_hash(verb, effect, args),
            attempt,
            started_ms,
            ended_ms: started_ms,
            nondet: None,
            result: Value::Null,
            spill: None,
        };
        if let Err(e) = j.append(&rec) {
            // sem registro start, sem efeito (WAL: nunca aplica sem testemunho)
            return Err(RFail {
                code: 3,
                ej: verbs::err(line, "journal", "journal gravável (registro start)", e, blocked, "verifique o state dir .ergon/"),
                recs: vec![],
            });
        }
        j.next_seq += 1;
    }
    Ok(())
}

fn verb_one_shot(stmt: &Stmt, step: usize, env: &BTreeMap<String, Value>, ctx: &Ctx, spill_base: &str, attempt: u32, jr: &mut Option<&mut journal::Journal>) -> Result<StepVal, RFail> {
    let line = stmt.line;
    let started = now_ms();
    match &stmt.kind {
        StmtKind::Exec { argv, .. } => {
            let mut vals = Vec::new();
            for e in argv {
                vals.push(eval(e, env, line, ctx.blocked).map_err(|mut rf| {
                    rf.recs = vec![rec_fail(step, "exec", effect_hint(stmt), Value::Null, &rf.ej, started)];
                    rf
                })?);
            }
            let argv0 = match vals.first() {
                Some(v) => verbs::value_to_text(v),
                None => String::new(),
            };
            let effect = format!("exec:{argv0}");
            let args = Value::List(vals.clone());
            if !grant_exec_ok(ctx.grants, &argv0) {
                let vf = verbs::VFail {
                    code: 3,
                    ej: verbs::err(line, "grant", format!("exec:{argv0}* (ou exec:*)"), argv0.clone(), ctx.blocked, "adicione o efeito ao header effects:"),
                };
                return Err(as_fail(step, "exec", effect, args, started, &vf));
            }
            // WAL: start fsync ANTES do spawn
            wal_start(jr, step, "exec", &effect, &args, attempt, started, line, ctx.blocked)?;
            let budget = verb_budget(stmt, ctx, false);
            match verbs::exec(line, &vals, budget, spill_base) {
                Ok(r) => {
                    let mut rec = rec_ok(step, "exec", effect, args, r.value.clone(), r.spills, started);
                    rec.attempt = attempt;
                    Ok(StepVal { val: Some(r.value), recs: vec![rec] })
                }
                Err(vf) => {
                    let mut rf = as_fail(step, "exec", effect, args, started, &vf);
                    rf.ej.blocked_effect = ctx.blocked.to_string();
                    if let Some(r) = rf.recs.first_mut() {
                        r.attempt = attempt;
                    }
                    Err(rf)
                }
            }
        }
        StmtKind::Read { path, pipe, .. } => {
            let pv = eval(path, env, line, ctx.blocked).map_err(|mut rf| {
                rf.recs = vec![rec_fail(step, "read", effect_hint(stmt), Value::Null, &rf.ej, started)];
                rf
            })?;
            let p = verbs::value_to_text(&pv);
            let effect = format!("read:{p}");
            let args = Value::Str(p.clone());
            if !grant_read_ok(ctx.grants, &p) {
                let vf = verbs::VFail {
                    code: 3,
                    ej: verbs::err(line, "grant", format!("read:{p} coberto por glob de grant"), p.clone(), ctx.blocked, "adicione read:... ao header effects:"),
                };
                return Err(as_fail(step, "read", effect, args, started, &vf));
            }
            // WAL: start fsync ANTES do fs::read
            wal_start(jr, step, "read", &effect, &args, attempt, started, line, ctx.blocked)?;
            let rglobs: Vec<String> = ctx
                .grants
                .iter()
                .filter_map(|g| if let crate::types::Grant::ReadGlob(gg) = g { Some(gg.clone()) } else { None })
                .collect();
            match verbs::read(line, &p, pipe.as_ref(), &rglobs) {
                Ok(v) => {
                    let mut rec = rec_ok(step, "read", effect, args, v.clone(), vec![], started);
                    rec.attempt = attempt;
                    Ok(StepVal { val: Some(v), recs: vec![rec] })
                }
                Err(vf) => {
                    let mut rf = as_fail(step, "read", effect, args, started, &vf);
                    rf.ej.blocked_effect = ctx.blocked.to_string();
                    if let Some(r) = rf.recs.first_mut() {
                        r.attempt = attempt;
                    }
                    Err(rf)
                }
            }
        }
        StmtKind::Write { path, op, .. } => {
            let pv = eval(path, env, line, ctx.blocked).map_err(|mut rf| {
                rf.recs = vec![rec_fail(step, "write", effect_hint(stmt), Value::Null, &rf.ej, started)];
                rf
            })?;
            let p = verbs::value_to_text(&pv);
            let effect = format!("write:{p}");
            if !grant_write_ok(ctx.grants, &p) {
                let vf = verbs::VFail {
                    code: 3,
                    ej: verbs::err(line, "grant", format!("write:{p} coberto por glob de grant"), p.clone(), ctx.blocked, "adicione write:... ao header effects:"),
                };
                return Err(as_fail(step, "write", effect, Value::Str(p), started, &vf));
            }
            let wv = match op {
                WriteOp::Set(e) => {
                    let v = eval(e, env, line, ctx.blocked).map_err(|mut rf| {
                        rf.recs = vec![rec_fail(step, "write", effect.clone(), Value::Null, &rf.ej, started)];
                        rf
                    })?;
                    verbs::WVal::Set(verbs::value_to_text(&v))
                }
                WriteOp::Append(e) => {
                    let v = eval(e, env, line, ctx.blocked).map_err(|mut rf| {
                        rf.recs = vec![rec_fail(step, "write", effect.clone(), Value::Null, &rf.ej, started)];
                        rf
                    })?;
                    verbs::WVal::Append(verbs::value_to_text(&v))
                }
                WriteOp::Replace { anchor, with } => {
                    let a = eval(anchor, env, line, ctx.blocked).map_err(|mut rf| {
                        rf.recs = vec![rec_fail(step, "write", effect.clone(), Value::Null, &rf.ej, started)];
                        rf
                    })?;
                    let w = eval(with, env, line, ctx.blocked).map_err(|mut rf| {
                        rf.recs = vec![rec_fail(step, "write", effect.clone(), Value::Null, &rf.ej, started)];
                        rf
                    })?;
                    verbs::WVal::Replace { anchor: verbs::value_to_text(&a), with: verbs::value_to_text(&w) }
                }
            };
            let args = vmap(vec![("path", Value::Str(p.clone())), ("op", Value::Str(match op {
                WriteOp::Set(_) => "set".to_string(),
                WriteOp::Append(_) => "append".to_string(),
                WriteOp::Replace { .. } => "replace".to_string(),
            }))]);
            // WAL: start fsync ANTES do fs::write (valores já resolvidos)
            wal_start(jr, step, "write", &effect, &args, attempt, started, line, ctx.blocked)?;
            let wglobs: Vec<String> = ctx
                .grants
                .iter()
                .filter_map(|g| if let crate::types::Grant::WriteGlob(gg) = g { Some(gg.clone()) } else { None })
                .collect();
            match verbs::write(line, &p, &wv, &wglobs) {
                Ok(v) => {
                    let mut rec = rec_ok(step, "write", effect, args, v.clone(), vec![], started);
                    rec.attempt = attempt;
                    Ok(StepVal { val: Some(v), recs: vec![rec] })
                }
                Err(vf) => {
                    let mut rf = as_fail(step, "write", effect, args, started, &vf);
                    rf.ej.blocked_effect = ctx.blocked.to_string();
                    if let Some(r) = rf.recs.first_mut() {
                        r.attempt = attempt;
                    }
                    Err(rf)
                }
            }
        }
        StmtKind::Http { method, url, body, pipe, .. } => {
            let uv = eval(url, env, line, ctx.blocked).map_err(|mut rf| {
                rf.recs = vec![rec_fail(step, "http", effect_hint(stmt), Value::Null, &rf.ej, started)];
                rf
            })?;
            let u = verbs::value_to_text(&uv);
            let host = host_of(&u);
            let effect = format!("http:{host}");
            let args = vmap(vec![("url", Value::Str(u.clone()))]);
            if !grant_http_ok(ctx.grants, &host) {
                let vf = verbs::VFail {
                    code: 3,
                    ej: verbs::err(line, "grant", format!("http:{host}"), host.clone(), ctx.blocked, "adicione http:host ao header effects:"),
                };
                return Err(as_fail(step, "http", effect, args, started, &vf));
            }
            let b = match body {
                Some(e) => Some(eval(e, env, line, ctx.blocked).map_err(|mut rf| {
                    rf.recs = vec![rec_fail(step, "http", effect.clone(), Value::Null, &rf.ej, started)];
                    rf
                })?),
                None => None,
            };
            let budget = verb_budget(stmt, ctx, true);
            // WAL: start fsync ANTES da rede
            wal_start(jr, step, "http", &effect, &args, attempt, started, line, ctx.blocked)?;
            match verbs::http(line, *method, &u, b.as_ref(), budget.unwrap_or(30_000)) {
                Ok(hv) => {
                    // pipe do http aplica-se ao campo json do retorno (SPEC ex.3)
                    let v = match pipe.as_ref() {
                        Some(Pipe::Path(segs)) => match &hv {
                            Value::Map(m) => verbs::nav(m.get("json").cloned().unwrap_or(Value::Null), segs),
                            _ => Value::Null,
                        },
                        Some(Pipe::Length) => match &hv {
                            Value::Map(m) => verbs::length_value(line, m.get("json").unwrap_or(&Value::Null), &effect),
                            _ => Value::Null,
                        },
                        None => hv.clone(),
                    };
                    let mut rec = rec_ok(step, "http", effect, args, hv, vec![], started);
                    rec.attempt = attempt;
                    Ok(StepVal { val: Some(v), recs: vec![rec] })
                }
                Err(vf) => {
                    let mut rf = as_fail(step, "http", effect, args, started, &vf);
                    rf.ej.blocked_effect = ctx.blocked.to_string();
                    if let Some(r) = rf.recs.first_mut() {
                        r.attempt = attempt;
                    }
                    Err(rf)
                }
            }
        }
        StmtKind::Assert { .. } | StmtKind::Parallel { .. } => {
            // tratado por do_assert/do_parallel — inalcançável aqui
            Err(RFail {
                code: 3,
                ej: verbs::err(line, "parse", "verbo com efeito", "assert/parallel em verb_one_shot", ctx.blocked, "erro interno"),
                recs: vec![],
            })
        }
    }
}

/// verbo com guards: when-skip, retry 250ms·2^(n-1), budget por tentativa
fn verb_with_guards(stmt: &Stmt, step: usize, env: &BTreeMap<String, Value>, ctx: &Ctx, spill_base: &str, jr: &mut Option<&mut journal::Journal>) -> Result<StepVal, RFail> {
    let line = stmt.line;
    let guards = guards_of(stmt);
    // when ANTES do verbo (CONTRACTS 8)
    if let Some(ge) = when_guard(guards) {
        let b = truthy(&eval(ge, env, line, ctx.blocked).map_err(|mut rf| {
            rf.recs = vec![rec_fail(step, verb_tag(stmt), effect_hint(stmt), Value::Null, &rf.ej, now_ms())];
            rf
        })?);
        if !b {
            return Ok(StepVal {
                val: None,
                recs: vec![rec_skip(step, verb_tag(stmt), effect_hint(stmt))],
            });
        }
    }
    let retry_max = retry_guard(guards);
    let mut attempt: u32 = 1;
    let mut recs: Vec<StepRec> = Vec::new();
    loop {
        // budget global entre tentativas
        if let Some(dl) = ctx.gdl {
            if Instant::now() >= dl {
                return Err(RFail {
                    code: 2,
                    ej: verbs::err(line, "budget", "execução dentro do orçamento global", "excedido", ctx.blocked, "aumente budget: no header"),
                    recs,
                });
            }
        }
        match verb_one_shot(stmt, step, env, ctx, spill_base, attempt, jr) {
            Ok(mut sv) => {
                recs.append(&mut sv.recs);
                return Ok(StepVal { val: sv.val, recs });
            }
            Err(mut rf) => {
                recs.append(&mut rf.recs);
                // retry só em falha de verbo code 2 que não seja budget (CONTRACTS 8)
                let retriable = rf.code == 2 && rf.ej.rule != "budget";
                if retriable && attempt < 1 + retry_max {
                    let backoff_ms = 250u64 * (1u64 << (attempt - 1).min(30));
                    std::thread::sleep(Duration::from_millis(backoff_ms));
                    attempt += 1;
                    continue;
                }
                rf.recs = recs;
                return Err(rf);
            }
        }
    }
}

fn verb_tag(stmt: &Stmt) -> &'static str {
    match &stmt.kind {
        StmtKind::Exec { .. } => "exec",
        StmtKind::Read { .. } => "read",
        StmtKind::Write { .. } => "write",
        StmtKind::Http { .. } => "http",
        StmtKind::Assert { .. } => "assert",
        StmtKind::Parallel { .. } => "parallel",
    }
}

/// assert — oráculo (SPEC §4); falha → code 1, aborta, journal registra
fn do_assert(stmt: &Stmt, step: usize, env: &BTreeMap<String, Value>, blocked: &str) -> Result<StepVal, RFail> {
    let StmtKind::Assert { negate, lhs, op, rhs } = &stmt.kind else {
        return Err(RFail { code: 3, ej: verbs::err(stmt.line, "parse", "assert", "stmt não-assert", blocked, "erro interno"), recs: vec![] });
    };
    let line = stmt.line;
    let started = now_ms();
    let l = eval(lhs, env, line, blocked).map_err(|mut rf| {
        rf.recs = vec![rec_fail(step, "assert", "assert".into(), Value::Null, &rf.ej, started)];
        rf
    })?;
    let r = eval(rhs, env, line, blocked).map_err(|mut rf| {
        rf.recs = vec![rec_fail(step, "assert", "assert".into(), Value::Null, &rf.ej, started)];
        rf
    })?;
    let base = cmp_op(&l, *op, &r, line, blocked).map_err(|mut rf| {
        rf.ej.blocked_effect = blocked.to_string();
        rf.recs = vec![rec_fail(step, "assert", "assert".into(), Value::Null, &rf.ej, started)];
        rf
    })?;
    let ok = if *negate { !base } else { base };
    let expr_str = format!("{} {} {}", l.to_json(), op_str(*op), r.to_json());
    if !ok {
        let ej = verbs::err(line, "assert", expr_str, l.to_json(), blocked, "objetivo não atingido; inspecione o valor e reaplique");
        let rec = rec_fail(step, "assert", "assert".into(), Value::Null, &ej, started);
        return Err(RFail { code: 1, ej, recs: vec![rec] });
    }
    let rec = StepRec {
        step,
        verb: "assert",
        effect: "assert".into(),
        args: Value::List(vec![l.clone(), r.clone()]),
        result: vmap(vec![("ok", Value::Bool(true))]),
        spills: vec![],
        nondet: None,
        started_ms: started,
        ended_ms: now_ms(),
        attempt: 1,
        spill_path: None,
    };
    Ok(StepVal {
        val: Some(Value::Bool(true)),
        recs: vec![rec],
    })
}

/// parallel — std::thread por branch; ordem de conclusão = nondet; merge por nome (CONTRACTS 14)
fn do_parallel(stmt: &Stmt, step: usize, env: &BTreeMap<String, Value>, ctx: &Ctx, jr: &mut Option<&mut journal::Journal>) -> Result<StepVal, RFail> {
    let StmtKind::Parallel { branches, .. } = &stmt.kind else {
        return Err(RFail { code: 3, ej: verbs::err(stmt.line, "parse", "parallel", "stmt não-parallel", ctx.blocked, "erro interno"), recs: vec![] });
    };
    let started = now_ms();
    let args = Value::Map(
        branches
            .iter()
            .map(|b| (b.name.clone(), Value::Str(effect_hint(&b.stmt))))
            .collect(),
    );
    // WAL: start fsync ANTES de spawnar branches
    wal_start(jr, step, "parallel", "parallel", &args, 1, started, stmt.line, ctx.blocked)?;
    let (tx, rx) = mpsc::channel::<(String, Result<StepVal, RFail>)>();
    std::thread::scope(|s| {
        for b in branches {
            let tx = tx.clone();
            s.spawn(move || {
                let mut benv = env.clone();
                let bctx = Ctx {
                    grants: ctx.grants,
                    header_budget: ctx.header_budget,
                    gdl: ctx.gdl,
                    blocked: ctx.blocked,
                };
                let spill_base = format!("step{step}-{}", b.name);
                // bind local: rebind de ident externo/loal = code 3 (checagem online)
                if let Some(name) = bind_of(&b.stmt) {
                    if benv.contains_key(name) {
                        let rf = RFail {
                            code: 3,
                            ej: verbs::err(b.stmt.line, "rebind", format!("ident novo {name} no branch {}", b.name), "rebinding", bctx.blocked, "renomeie o bind do branch"),
                            recs: vec![],
                        };
                        let _ = tx.send((b.name.clone(), Err(rf)));
                        return;
                    }
                }
                let res = match &b.stmt.kind {
                    StmtKind::Parallel { .. } => Err(RFail {
                        code: 3,
                        ej: verbs::err(b.stmt.line, "parse", "parallel top-level", "parallel aninhado", bctx.blocked, "v0: parallel dentro de branch não suportado"),
                        recs: vec![],
                    }),
                    StmtKind::Assert { .. } => do_assert(&b.stmt, step, &benv, bctx.blocked),
                    _ => verb_with_guards(&b.stmt, step, &benv, &bctx, &spill_base, &mut None),
                };
                let out = match res {
                    Ok(sv) => {
                        // bind local NÃO consome o valor: o map do parallel carrega o valor do stmt
                        if let (Some(name), Some(v)) = (bind_of(&b.stmt), sv.val.clone()) {
                            benv.insert(name.clone(), v);
                        }
                        Ok(sv)
                    }
                    Err(rf) => Err(rf),
                };
                let _ = tx.send((b.name.clone(), out));
            });
        }
    });
    // ordem de conclusão = não-determinismo gravado (journal nondet)
    let mut order: Vec<String> = Vec::new();
    let mut byname: BTreeMap<String, Result<StepVal, RFail>> = BTreeMap::new();
    for _ in 0..branches.len() {
        if let Ok((name, res)) = rx.recv() {
            order.push(name.clone());
            byname.insert(name, res);
        }
    }
    let mut vals: BTreeMap<String, Value> = BTreeMap::new();
    let mut spills_all: Vec<(String, String)> = Vec::new();
    let mut first_fail: Option<RFail> = None;
    for b in branches {
        match byname.remove(&b.name) {
            Some(Ok(mut sv)) => {
                for rec in &mut sv.recs {
                    spills_all.append(&mut rec.spills);
                }
                let v = sv
                    .val
                    .take()
                    .unwrap_or_else(|| vmap(vec![("skipped", Value::Bool(true))]));
                vals.insert(b.name.clone(), v);
            }
            Some(Err(rf)) => {
                if first_fail.is_none() {
                    first_fail = Some(rf);
                }
            }
            None => {}
        }
    }
    // ordem de conclusão = não-determinismo gravado (SPEC §7: nondet {"order": [...]})
    let nondet = vmap(vec![(
        "order",
        Value::List(order.iter().map(|n| Value::Str(n.clone())).collect()),
    )]);
    let mut base_rec = StepRec {
        step,
        verb: "parallel",
        effect: "parallel".into(),
        args,
        result: Value::Null,
        spills: spills_all,
        nondet: Some(nondet),
        started_ms: started,
        ended_ms: now_ms(),
        attempt: 1,
        spill_path: None,
    };
    match first_fail {
        Some(mut rf) => {
            base_rec.result = vmap(vec![
                ("ok", Value::Bool(false)),
                ("rule", Value::Str(rf.ej.rule.clone())),
                ("got", Value::Str(rf.ej.got.clone())),
            ]);
            rf.ej.blocked_effect = ctx.blocked.to_string();
            rf.recs = vec![base_rec];
            Err(rf)
        }
        None => {
            base_rec.result = Value::Map(vals.clone());
            Ok(StepVal {
                val: Some(Value::Map(vals)),
                recs: vec![base_rec],
            })
        }
    }
}

// ===== Rt: journal + checkpoint + binds + micro-schema =====
struct Rt<'a> {
    script: &'a Script,
    plan: &'a Plan,
    opts: &'a RunOpts,
    idents: BTreeMap<String, Value>,
    spills: Vec<String>,
    journal: Option<journal::Journal>,
    steps_done: usize,
}

fn materialize(state: &std::path::Path, run: &str, recs: &mut [StepRec]) -> Result<Vec<String>, String> {
    let mut all = Vec::new();
    for rec in recs.iter_mut() {
        let mut first = None;
        let taken = std::mem::take(&mut rec.spills);
        for (nome, conteudo) in taken {
            let p = spill::write(state, run, &nome, &conteudo)?;
            let ps = p.display().to_string();
            if first.is_none() {
                first = Some(ps.clone());
            }
            all.push(ps);
        }
        rec.spill_path = first;
    }
    Ok(all)
}

impl<'a> Rt<'a> {
    fn new(script: &'a Script, plan: &'a Plan, opts: &'a RunOpts) -> Rt<'a> {
        let journal = journal::Journal::open(&opts.state_dir, &opts.run_id).ok();
        Rt {
            script,
            plan,
            opts,
            idents: BTreeMap::new(),
            spills: Vec::new(),
            journal,
            steps_done: 0,
        }
    }

    fn out_json(&self, code: i32, error: Option<&ErrJson>, ret: Option<&Value>, with_plan: bool) -> String {
        let steps = if code == 0 { self.script.stmts.len() } else { self.steps_done };
        let mut obj = serde_json::json!({
            "code": code,
            "steps": steps,
            "run": self.opts.run_id,
            "spill": self.spills,
        });
        if let Some(e) = error {
            obj["error"] = serde_json::to_value(e).unwrap_or(serde_json::Value::Null);
        }
        if let Some(v) = ret {
            obj["return"] = serde_json::to_value(v).unwrap_or(serde_json::Value::Null);
        }
        if with_plan {
            obj["plan"] = serde_json::to_value(self.plan).unwrap_or(serde_json::Value::Null);
        }
        obj.to_string()
    }

    fn flush_recs(&mut self, recs: Vec<StepRec>) -> Result<(), String> {
        let mut recs = recs;
        let paths = materialize(&self.opts.state_dir, &self.opts.run_id, &mut recs)?;
        self.spills.extend(paths);
        let mut next = 1u64;
        if let Some(j) = self.journal.as_mut() {
            let mut seq = j.next_seq;
            for rec in &recs {
                let jr = JournalRecord {
                    seq,
                    phase: "end".into(),
                    step: rec.step,
                    verb: rec.verb.to_string(),
                    effect: rec.effect.clone(),
                    args_hash: journal::args_hash(rec.verb, &rec.effect, &rec.args),
                    attempt: rec.attempt,
                    started_ms: rec.started_ms,
                    ended_ms: rec.ended_ms,
                    nondet: rec.nondet.clone(),
                    result: rec.result.clone(),
                    spill: rec.spill_path.clone(),
                };
                j.append(&jr)?;
                seq += 1;
            }
            j.next_seq = seq;
            next = seq;
        }
        // checkpoint fsync antes do passo N+1 (CONTRACTS 15)
        let cp = journal::Checkpoint {
            step: recs.last().map(|r| r.step).unwrap_or(0),
            seq: next,
            idents: self.idents.clone(),
            spill: self.spills.clone(),
        };
        journal::write_checkpoint(&self.opts.state_dir, &self.opts.run_id, &cp)
    }

    fn fail(&mut self, rf: RFail) -> RunResult {
        // recs de tentativas falhas → journal (best-effort: o erro original prevalece)
        if !rf.recs.is_empty() {
            let mut recs = rf.recs;
            if let Ok(paths) = materialize(&self.opts.state_dir, &self.opts.run_id, &mut recs) {
                self.spills.extend(paths);
            }
            if let Some(j) = self.journal.as_mut() {
                let mut seq = j.next_seq;
                for rec in &recs {
                    let jr = JournalRecord {
                        seq,
                        phase: "end".into(),
                        step: rec.step,
                        verb: rec.verb.to_string(),
                        effect: rec.effect.clone(),
                        args_hash: journal::args_hash(rec.verb, &rec.effect, &rec.args),
                        attempt: rec.attempt,
                        started_ms: rec.started_ms,
                        ended_ms: rec.ended_ms,
                        nondet: rec.nondet.clone(),
                        result: rec.result.clone(),
                        spill: rec.spill_path.clone(),
                    };
                    if j.append(&jr).is_err() {
                        break;
                    }
                    seq += 1;
                }
                j.next_seq = seq;
            }
        }
        RunResult {
            code: rf.code,
            out: self.out_json(rf.code, Some(&rf.ej), None, false),
        }
    }

    fn exec_from(mut self, from: usize) -> RunResult {
        // plan com erros de análise → nunca executou (SPEC §1)
        if let Some(e0) = self.plan.errors.first() {
            return RunResult {
                code: 3,
                out: self.out_json(3, Some(e0), None, false),
            };
        }
        // journal indisponível → nada rola (rule journal)
        if self.journal.is_none() {
            let ej = verbs::err(0, "journal", format!("{}/runs gravável", self.opts.state_dir.display()), "journal indisponível", "all", "verifique permissão do state dir .ergon/");
            return RunResult {
                code: 3,
                out: self.out_json(3, Some(&ej), None, false),
            };
        }
        // gate (CONTRACTS 17): gates não-vazio sem aprovação → code 3 + plano no stdout
        if !self.plan.gates.is_empty() && !self.opts.approve {
            let ej = verbs::err(
                0,
                "gate",
                "aprovação do plano (-y)",
                format!("gates: {}", self.plan.gates.join(", ")),
                "all",
                "-y to approve",
            );
            return RunResult {
                code: 3,
                out: self.out_json(3, Some(&ej), None, true),
            };
        }
        let gdl = self
            .script
            .budget_ms
            .map(|b| Instant::now() + Duration::from_millis(b));
        let base_ctx = Ctx {
            grants: &self.script.grants,
            header_budget: self.script.budget_ms,
            gdl,
            blocked: "",
        };
        for (i, stmt) in self.script.stmts.iter().enumerate() {
            let step_no = i + 1;
            if step_no < from {
                continue; // resume: passos < N já aplicados (decisão explícita)
            }
            let blocked_self = blocked_effects(self.script, i, true);
            let ctx = Ctx { blocked: &blocked_self, ..base_ctx };
            // rebind online ANTES do efeito
            if let Some(name) = bind_of(stmt) {
                if self.idents.contains_key(name) {
                    let ej = verbs::err(stmt.line, "rebind", format!("ident novo {name}"), "rebinding", &blocked_self, "renomeie o bind");
                    self.steps_done += 1;
                    return RunResult {
                        code: 3,
                        out: self.out_json(3, Some(&ej), None, false),
                    };
                }
            }
            let res = {
                let mut jr = self.journal.as_mut();
                match &stmt.kind {
                    StmtKind::Assert { .. } => {
                        let blocked_next = blocked_effects(self.script, i, false);
                        do_assert(stmt, step_no, &self.idents, &blocked_next)
                    }
                    StmtKind::Parallel { .. } => do_parallel(stmt, step_no, &self.idents, &ctx, &mut jr),
                    _ => verb_with_guards(stmt, step_no, &self.idents, &ctx, &format!("step{step_no}"), &mut jr),
                }
            };
            self.steps_done += 1;
            match res {
                Err(rf) => return self.fail(rf),
                Ok(sv) => {
                    // bind ANTES do flush: checkpoint {step, idents} reflete o estado pós-passo
                    let val = sv.val;
                    if let (Some(name), Some(v)) = (bind_of(stmt), val) {
                        self.idents.insert(name.clone(), v);
                    }
                    if let Err(e) = self.flush_recs(sv.recs) {
                        let ej = verbs::err(stmt.line, "journal", "journal gravável", e, &blocked_self, "verifique o state dir .ergon/");
                        return RunResult {
                            code: 3,
                            out: self.out_json(3, Some(&ej), None, false),
                        };
                    }
                }
            }
        }
        // return (SPEC §5) — obrigatório; >15 linhas ou >2KB → spill + referência
        let rline = self.script.stmts.last().map(|s| s.line + 1).unwrap_or(1);
        let rv = match eval(&self.script.ret, &self.idents, rline, "return") {
            Ok(v) => v,
            Err(rf) => return self.fail(rf),
        };
        // render do valor: string crua; estruturas em JSON pretty (linhas de verdade)
        let render = match &rv {
            Value::Str(s) => s.clone(),
            other => serde_json::to_string_pretty(other).unwrap_or_else(|_| other.to_json()),
        };
        let mut final_ret = rv.clone();
        if spill::oversize(&render) {
            match spill::write(&self.opts.state_dir, &self.opts.run_id, "return.out", &render) {
                Ok(p) => {
                    let ps = p.display().to_string();
                    self.spills.push(ps.clone());
                    let mut m = BTreeMap::new();
                    m.insert("spill".to_string(), Value::Str(ps));
                    final_ret = Value::Map(m);
                }
                Err(e) => {
                    let ej = verbs::err(rline, "journal", "spill do return gravável", e, "return", "verifique o state dir .ergon/");
                    return RunResult {
                        code: 3,
                        out: self.out_json(3, Some(&ej), None, false),
                    };
                }
            }
        }
        RunResult {
            code: 0,
            out: self.out_json(0, None, Some(&final_ret), false),
        }
    }
}

// ===== API pública (CONTRACTS: assinaturas congeladas) =====
pub fn run(script: &Script, plan: &Plan, opts: &RunOpts) -> RunResult {
    let rt = Rt::new(script, plan, opts);
    rt.exec_from(1)
}

pub fn resume(script: &Script, plan: &Plan, from_step: usize, opts: &RunOpts) -> RunResult {
    let mut rt = Rt::new(script, plan, opts);
    // recarrega checkpoint (idents + spill-refs); journal continua seq (CONTRACTS 16)
    if let Some(cp) = journal::read_checkpoint(&opts.state_dir, &opts.run_id) {
        rt.idents = cp.idents;
        rt.spills = cp.spill;
    }
    rt.exec_from(from_step.max(1))
}
