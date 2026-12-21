//! FRONT (impl-front): análise estática — SPEC §1 pipeline; CONTRACTS 2-5, 14.
//! steps 1-indexed top-level (return NÃO é step); efeitos por verbo;
//! grants estáticos (argv0 literal vs var; read/write por glob; http por host);
//! conflitos de escrita entre branches irmãs; var (uso indefinido) e rebind
//! (escopo linear + binds locais por branch); gates write/http.
//! Nunca pânico: todo problema vira ErrJson em Plan.errors.
//! blocked_effect de análise = efeitos que NÃO rodariam a partir do passo.

use crate::types::*;
use std::collections::BTreeSet;

pub fn analyze(s: &Script) -> Plan {
    // efeitos top-level (p/ blocked_effect das análises)
    let effs: Vec<String> = s.stmts.iter().map(stmt_effect).collect();
    let mut an = An { grants: &s.grants, errors: Vec::new(), conflicts: Vec::new(), gates: Vec::new() };
    let mut defined: BTreeSet<String> = BTreeSet::new();
    let mut steps: Vec<PlanStep> = Vec::with_capacity(s.stmts.len());
    for (i, st) in s.stmts.iter().enumerate() {
        let blocked = blocked_from(&effs, i);
        an.stmt(st, &defined, &blocked);
        steps.push(PlanStep {
            step: i + 1,
            line: st.line,
            verb: verb_of(st),
            effect: effs[i].clone(),
            sched: sched_of(st),
        });
        if let Some(b) = bind_of(st) {
            if defined.contains(b) {
                an.err(st.line, "rebind", "ident novo (rebind é proibido)", &format!("-> {b}"), &blocked, "rebind é proibido (SPEC §4); use outro nome");
            }
            defined.insert(b.clone());
        }
    }
    // return: linha aproximada (types.rs não carrega line do return)
    let rline = s.stmts.last().map(|st| st.line + 1).unwrap_or(1);
    an.expr(&s.ret, &defined, rline, "return");
    Plan { lang: s.lang, steps, conflicts: an.conflicts, errors: an.errors, gates: an.gates }
}

/// efeitos que não rodariam a partir do passo i (join por vírgula)
fn blocked_from(effs: &[String], i: usize) -> String {
    if i >= effs.len() {
        return String::new();
    }
    effs[i..].join(",")
}

// ===== efeitos por verbo (CONTRACTS 2) =====
fn disp(e: &Expr) -> String {
    match e {
        Expr::Literal(Value::Str(s)) => s.clone(),
        Expr::Var { name, .. } => format!("${name}"),
        other => crate::parser::expr_raw(other),
    }
}

fn is_var(e: &Expr) -> bool {
    matches!(e, Expr::Var { .. })
}

/// host de uma URL: sem esquema, sem path, sem porta (grant é por host)
fn extract_host(u: &str) -> String {
    let mut s = u;
    if let Some(r) = s.strip_prefix("https://") {
        s = r;
    } else if let Some(r) = s.strip_prefix("http://") {
        s = r;
    }
    if let Some(i) = s.find('/') {
        s = &s[..i];
    }
    if let Some(rest) = s.strip_prefix('[') {
        if let Some(j) = rest.find(']') {
            return rest[..j].to_string();
        }
    }
    if let Some(i) = s.rfind(':') {
        let (h, p) = (&s[..i], &s[i + 1..]);
        if !h.contains(':') && !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()) {
            return h.to_string();
        }
    }
    s.to_string()
}

fn http_disp(url: &Expr) -> String {
    match url {
        Expr::Literal(Value::Str(u)) => extract_host(u),
        Expr::Var { name, .. } => format!("${name}"),
        other => crate::parser::expr_raw(other),
    }
}

fn stmt_effect(st: &Stmt) -> String {
    match &st.kind {
        StmtKind::Exec { argv, .. } => {
            format!("exec:{}", argv.first().map(disp).unwrap_or_default())
        }
        StmtKind::Read { path, .. } => format!("read:{}", disp(path)),
        StmtKind::Write { path, .. } => format!("write:{}", disp(path)),
        StmtKind::Http { url, .. } => format!("http:{}", http_disp(url)),
        StmtKind::Assert { .. } => "assert".to_string(),
        StmtKind::Parallel { .. } => "parallel".to_string(),
    }
}

fn verb_of(st: &Stmt) -> VerbTag {
    match &st.kind {
        StmtKind::Exec { .. } => VerbTag::Exec,
        StmtKind::Read { .. } => VerbTag::Read,
        StmtKind::Write { .. } => VerbTag::Write,
        StmtKind::Http { .. } => VerbTag::Http,
        StmtKind::Assert { .. } => VerbTag::Assert,
        StmtKind::Parallel { .. } => VerbTag::Parallel,
    }
}

fn sched_of(st: &Stmt) -> Sched {
    match &st.kind {
        StmtKind::Parallel { branches, .. } => Sched::Par(branches.iter().map(|b| b.name.clone()).collect()),
        _ => Sched::Seq,
    }
}

fn bind_of(st: &Stmt) -> Option<&String> {
    match &st.kind {
        StmtKind::Exec { bind, .. }
        | StmtKind::Read { bind, .. }
        | StmtKind::Write { bind, .. }
        | StmtKind::Http { bind, .. }
        | StmtKind::Parallel { bind, .. } => bind.as_ref(),
        StmtKind::Assert { .. } => None,
    }
}

// ===== walker =====
struct An<'a> {
    grants: &'a [Grant],
    errors: Vec<ErrJson>,
    conflicts: Vec<String>,
    gates: Vec<String>,
}

impl<'a> An<'a> {
    fn err(&mut self, line: usize, rule: &str, expected: &str, got: &str, blocked: &str, fix: &str) {
        self.errors.push(ErrJson {
            line,
            rule: rule.to_string(),
            expected: expected.to_string(),
            got: crate::lexer::trunc(got),
            blocked_effect: blocked.to_string(),
            fix_hint: fix.to_string(),
        });
    }

    fn gate(&mut self, g: String) {
        if !self.gates.contains(&g) {
            self.gates.push(g);
        }
    }

    fn stmt(&mut self, st: &Stmt, defined: &BTreeSet<String>, blocked: &str) {
        match &st.kind {
            StmtKind::Exec { argv, guards, .. } => {
                if let Some(a0) = argv.first() {
                    self.grant_exec(st.line, a0, blocked);
                }
                for e in argv {
                    if matches!(e, Expr::MapLit(_)) {
                        self.err(
                            st.line,
                            "parse",
                            "argv escalar (string|number|list)",
                            "map literal em argv",
                            blocked,
                            "extraia com | .path",
                        );
                    }
                    self.expr(e, defined, st.line, blocked);
                }
                self.guards(guards, defined, st.line, blocked);
            }
            StmtKind::Read { path, guards, .. } => {
                self.grant_rw(st.line, "read", path, blocked);
                self.expr(path, defined, st.line, blocked);
                self.guards(guards, defined, st.line, blocked);
            }
            StmtKind::Write { path, op, guards, .. } => {
                self.grant_rw(st.line, "write", path, blocked);
                self.gate(format!("write:{}", disp(path)));
                match op {
                    WriteOp::Set(e) | WriteOp::Append(e) => {
                        self.expr(e, defined, st.line, blocked);
                    }
                    WriteOp::Replace { anchor, with } => {
                        self.expr(anchor, defined, st.line, blocked);
                        self.expr(with, defined, st.line, blocked);
                    }
                }
                self.guards(guards, defined, st.line, blocked);
            }
            StmtKind::Http { url, body, guards, .. } => {
                self.grant_http(st.line, url, blocked);
                self.gate(format!("http:{}", http_disp(url)));
                self.expr(url, defined, st.line, blocked);
                if let Some(b) = body {
                    self.expr(b, defined, st.line, blocked);
                }
                self.guards(guards, defined, st.line, blocked);
            }
            StmtKind::Assert { lhs, rhs, .. } => {
                self.expr(lhs, defined, st.line, blocked);
                self.expr(rhs, defined, st.line, blocked);
            }
            StmtKind::Parallel { branches, .. } => {
                self.parallel(st.line, branches, defined, blocked);
            }
        }
    }

    // ===== grants (CONTRACTS 3) =====
    fn grant_exec(&mut self, line: usize, a0: &Expr, blocked: &str) {
        match a0 {
            Expr::Literal(Value::Str(a)) => {
                let ok = self.grants.iter().any(|g| match g {
                    Grant::ExecAny => true,
                    Grant::ExecPrefix(p) => crate::types::exec_match(p, a),
                    _ => false,
                });
                if !ok {
                    self.err(
                        line,
                        "grant",
                        "grant exec para argv[0] em effects",
                        &format!("argv[0] = \"{a}\""),
                        blocked,
                        &format!("{{\"exec\": \"{a}*\"}} added to effects"),
                    );
                }
            }
            Expr::Var { name, .. } => {
                let ok = self.grants.iter().any(|g| matches!(g, Grant::ExecAny));
                if !ok {
                    self.err(
                        line,
                        "grant",
                        "effects com {\"exec\": \"*\"}",
                        &format!("argv[0] = ${name} (var)"),
                        blocked,
                        "{\"exec\": \"*\"} added to effects",
                    );
                }
            }
            _ => {}
        }
    }

    fn grant_rw(&mut self, line: usize, kind: &str, path: &Expr, blocked: &str) {
        match path {
            Expr::Literal(Value::Str(p)) => {
                // SEC-003: path sujo nunca casa grant (chokepoint path_clean);
                // erro honesto — não sugerir grant que jamais casaria
                if !path_clean(p) {
                    self.err(
                        line,
                        "grant",
                        "path relativo limpo (sem `..`/`.`/absoluto/`//`)",
                        &format!("path = \"{p}\""),
                        blocked,
                        "v0 só aceita path relativo limpo (SEC-003)",
                    );
                    return;
                }
                let ok = self.grants.iter().any(|g| match g {
                    Grant::ReadGlob(gg) if kind == "read" => glob_match(gg, p),
                    Grant::WriteGlob(gg) if kind == "write" => glob_match(gg, p),
                    _ => false,
                });
                if !ok {
                    self.err(
                        line,
                        "grant",
                        &format!("grant {kind} para o path em effects"),
                        &format!("path = \"{p}\""),
                        blocked,
                        &format!("{{\"{kind}\": \"{p}\"}} added to effects"),
                    );
                }
            }
            Expr::Var { name, .. } => {
                // path com var exige glob "**" (read: **; write: **)
                let want = format!("{kind}:**");
                let ok = self.grants.iter().any(|g| match g {
                    Grant::ReadGlob(gg) if kind == "read" => gg == "**",
                    Grant::WriteGlob(gg) if kind == "write" => gg == "**",
                    _ => false,
                });
                if !ok {
                    self.err(
                        line,
                        "grant",
                        &format!("effects com {want} (path com var)"),
                        &format!("path = ${name} (var)"),
                        blocked,
                        &format!("{{\"{kind}\": \"**\"}} added to effects"),
                    );
                }
            }
            _ => {}
        }
    }

    fn grant_http(&mut self, line: usize, url: &Expr, blocked: &str) {
        match url {
            Expr::Literal(Value::Str(u)) => {
                let h = extract_host(u);
                let ok = self.grants.iter().any(|g| matches!(g, Grant::HttpHost(x) if *x == h));
                if !ok {
                    self.err(
                        line,
                        "grant",
                        &format!("grant http para o host em effects"),
                        &format!("URL = \"{u}\" (host {h})"),
                        blocked,
                        &format!("{{\"http\": \"{h}\"}} added to effects"),
                    );
                }
            }
            Expr::Var { name, .. } => {
                // MVP: http exige URL literal
                self.err(
                    line,
                    "grant",
                    "http com URL literal",
                    &format!("URL = ${name} (var)"),
                    blocked,
                    "http exige URL literal no v0 (MVP)",
                );
            }
            _ => {}
        }
    }

    // ===== parallel (CONTRACTS 5 e 14) =====
    fn parallel(&mut self, line: usize, branches: &[Branch], outer: &BTreeSet<String>, blocked: &str) {
        let mut names: BTreeSet<String> = BTreeSet::new();
        let mut sib: BTreeSet<String> = BTreeSet::new();
        let mut writes: Vec<Vec<(String, bool, usize)>> = Vec::new();
        let mut reads: Vec<Vec<(String, bool, usize)>> = Vec::new();
        for br in branches {
            if !names.insert(br.name.clone()) {
                self.err(line, "rebind", "nome de branch único", &format!("branch \"{}\" duplicada", br.name), blocked, "renomeie a branch");
            }
            // escopo local: vê externos (leitura); bind é local
            let mut local = outer.clone();
            if let Some(b) = bind_of(&br.stmt) {
                if outer.contains(b) || sib.contains(b) {
                    self.err(
                        br.stmt.line,
                        "rebind",
                        "ident novo (rebind é proibido)",
                        &format!("-> {b} (branch {})", br.name),
                        blocked,
                        "branches não rebindam idents entre si (SPEC §4); renomeie",
                    );
                }
                sib.insert(b.clone());
                local.insert(b.clone());
            }
            self.stmt(&br.stmt, &local, blocked);
            let mut w: Vec<(String, bool, usize)> = Vec::new();
            collect_writes(&br.stmt, &mut w);
            writes.push(w);
            let mut r: Vec<(String, bool, usize)> = Vec::new();
            collect_reads(&br.stmt, &mut r);
            reads.push(r);
        }
        // conflito: escrita sobreposta (write×write) OU read-after-write (write×read) entre branches irmãs (E21)
        for i in 0..writes.len() {
            for j in (i + 1)..writes.len() {
                for (p1, v1, _) in &writes[i] {
                    for (p2, v2, _) in &writes[j] {
                        let overlap = *v1 || *v2 || p1 == p2;
                        if overlap {
                            let c = format!("write:{p1} × write:{p2} (parallel linha {line})");
                            if !self.conflicts.contains(&c) {
                                self.conflicts.push(c.clone());
                                self.err(
                                    line,
                                    "conflict",
                                    "branches irmãs sem escrita sobreposta",
                                    &format!("write:{p1} e write:{p2}"),
                                    blocked,
                                    "serialize os writes (fora do parallel) ou separe os paths",
                                );
                            }
                        }
                    }
                }
            }
            for j in 0..reads.len() {
                if i == j {
                    continue;
                }
                for (pw, vw, _) in &writes[i] {
                    for (pr, vr, _) in &reads[j] {
                        if (*vw || *vr) && pw == pr || (!*vw && !*vr && pw == pr) {
                            let c = format!("write:{pw} × read:{pr} (parallel linha {line})");
                            if !self.conflicts.contains(&c) {
                                self.conflicts.push(c.clone());
                                self.err(
                                    line,
                                    "conflict",
                                    "branches irmãs sem read-after-write no mesmo path",
                                    &format!("write:{pw} e read:{pr}"),
                                    blocked,
                                    "serialize o write antes do read (fora do parallel) ou separe os paths",
                                );
                            }
                        }
                    }
                }
            }
        }
    }

    // ===== vars =====
    fn expr(&mut self, e: &Expr, defined: &BTreeSet<String>, line: usize, blocked: &str) {
        match e {
            Expr::Var { name, .. } => {
                if !defined.contains(name) {
                    self.err(
                        line,
                        "var",
                        "ident definido antes do uso",
                        &format!("${name}"),
                        blocked,
                        &format!("declare ${name} com \"-> {name}\" em um passo anterior"),
                    );
                }
            }
            Expr::Piped { src, .. } => self.expr(src, defined, line, blocked),
            // map literal: valores são Expr completos — percorre vars via AST
            Expr::MapLit(pairs) => {
                for (_, v) in pairs {
                    self.expr(v, defined, line, blocked);
                }
            }
            _ => {}
        }
    }

    fn guards(&mut self, gs: &[Guard], defined: &BTreeSet<String>, line: usize, blocked: &str) {
        for g in gs {
            if let Guard::When(e) = g {
                self.expr(e, defined, line, blocked);
            }
        }
    }
}

/// reads do subtree (flatten, incl. parallels aninhados) — E21 read-after-write
fn collect_reads(st: &Stmt, out: &mut Vec<(String, bool, usize)>) {
    match &st.kind {
        StmtKind::Read { path, .. } => out.push((disp(path), is_var(path), st.line)),
        StmtKind::Parallel { branches, .. } => {
            for b in branches {
                collect_reads(&b.stmt, out);
            }
        }
        _ => {}
    }
}

/// writes do subtree (flatten, incl. parallels aninhados)
fn collect_writes(st: &Stmt, out: &mut Vec<(String, bool, usize)>) {
    match &st.kind {
        StmtKind::Write { path, .. } => out.push((disp(path), is_var(path), st.line)),
        StmtKind::Parallel { branches, .. } => {
            for b in branches {
                collect_writes(&b.stmt, out);
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // ASTs construídos à mão (CONTRACTS: front não executa nada)
    fn s(ident: &str) -> Expr {
        Expr::Literal(Value::Str(ident.into()))
    }
    fn v(name: &str) -> Expr {
        Expr::Var { name: name.into(), path: vec![] }
    }
    fn script(grants: Vec<Grant>, stmts: Vec<Stmt>, ret: Expr) -> Script {
        Script { lang: 1, grants, budget_ms: None, stmts, ret }
    }
    fn stmt(line: usize, kind: StmtKind) -> Stmt {
        Stmt { line, kind }
    }

    #[test]
    fn steps_1_indexed_sem_return() {
        let sc = script(
            vec![Grant::ReadGlob("Cargo.toml".into())],
            vec![
                stmt(3, StmtKind::Read { path: s("Cargo.toml"), pipes: vec![Pipe::Json], guards: vec![], bind: Some("v".into()) }),
                stmt(4, StmtKind::Assert { negate: false, lhs: v("v"), op: CmpOp::Eq, rhs: Expr::Literal(Value::Num(1.0)) }),
            ],
            v("v"),
        );
        let p = analyze(&sc);
        assert!(p.errors.is_empty(), "{:?}", p.errors);
        assert_eq!(p.steps.len(), 2); // return NÃO é step
        assert_eq!(p.steps[0].step, 1);
        assert_eq!(p.steps[0].line, 3);
        assert_eq!(p.steps[0].effect, "read:Cargo.toml");
        assert!(matches!(p.steps[0].sched, Sched::Seq));
        assert_eq!(p.steps[1].effect, "assert");
    }

    #[test]
    fn parallel_e_1_step_sched_par() {
        let br = |name: &str, kind: StmtKind| Branch { name: name.into(), stmt: Box::new(stmt(4, kind)) };
        let sc = script(
            vec![Grant::ExecPrefix("echo*".into())],
            vec![stmt(3, StmtKind::Parallel {
                branches: vec![
                    br("unit", StmtKind::Exec { argv: vec![s("echo")], guards: vec![], bind: None }),
                    br("e2e", StmtKind::Exec { argv: vec![s("echo")], guards: vec![], bind: Some("in".into()) }),
                ],
                bind: Some("rs".into()),
            })],
            Expr::Var { name: "rs".into(), path: vec![PathSeg::Key("unit".into())] },
        );
        let p = analyze(&sc);
        assert!(p.errors.is_empty(), "{:?}", p.errors);
        assert_eq!(p.steps.len(), 1);
        assert_eq!(p.steps[0].effect, "parallel");
        match &p.steps[0].sched {
            Sched::Par(names) => assert_eq!(names, &vec!["unit".to_string(), "e2e".to_string()]),
            _ => panic!("esperava Par"),
        }
    }

    #[test]
    fn grants_exec_literal_vs_var() {
        // literal sem grant → erro com fix do grant específico
        let sc = script(vec![], vec![stmt(2, StmtKind::Exec { argv: vec![s("cargo"), s("build")], guards: vec![], bind: None })], Expr::Literal(Value::Num(0.0)));
        let p = analyze(&sc);
        assert_eq!(p.errors.len(), 1);
        assert_eq!(p.errors[0].rule, "grant");
        assert_eq!(p.errors[0].fix_hint, "{\"exec\": \"cargo*\"} added to effects");
        // argv0 var sem ExecAny → fix EXATO do contrato
        let sc = script(vec![], vec![stmt(2, StmtKind::Exec { argv: vec![v("c")], guards: vec![], bind: None })], Expr::Literal(Value::Num(0.0)));
        let p = analyze(&sc);
        assert_eq!(p.errors[0].fix_hint, "{\"exec\": \"*\"} added to effects");
        // com prefixo ok
        let sc = script(vec![Grant::ExecPrefix("cargo*".into())], vec![stmt(2, StmtKind::Exec { argv: vec![s("cargo"), s("test")], guards: vec![], bind: None })], Expr::Literal(Value::Num(0.0)));
        assert!(analyze(&sc).errors.is_empty());
        // com ExecAny: argv0 var ok (var precisa estar definida por passo anterior)
        let sc = script(
            vec![Grant::ExecAny],
            vec![
                stmt(2, StmtKind::Exec { argv: vec![s("/bin/true")], guards: vec![], bind: Some("c".into()) }),
                stmt(3, StmtKind::Exec { argv: vec![v("c")], guards: vec![], bind: None }),
            ],
            Expr::Literal(Value::Num(0.0)),
        );
        assert!(analyze(&sc).errors.is_empty(), "{:?}", analyze(&sc).errors);
    }

    #[test]
    fn grants_read_write_glob_e_var() {
        // literal fora do glob → erro
        let sc = script(vec![Grant::ReadGlob("src/**".into())], vec![stmt(2, StmtKind::Read { path: s("dist/x"), pipes: vec![Pipe::Json], guards: vec![], bind: Some("r".into()) })], v("r"));
        let p = analyze(&sc);
        assert_eq!(p.errors[0].rule, "grant");
        assert_eq!(p.errors[0].fix_hint, "{\"read\": \"dist/x\"} added to effects");
        // path var exige **
        let sc = script(vec![Grant::ReadGlob("src/**".into())], vec![stmt(2, StmtKind::Read { path: v("p"), pipes: vec![Pipe::Json], guards: vec![], bind: Some("r".into()) })], v("r"));
        let p = analyze(&sc);
        assert_eq!(p.errors[0].fix_hint, "{\"read\": \"**\"} added to effects");
        // com ** e var definida em passo anterior: limpo
        let sc = script(
            vec![Grant::ReadGlob("**".into()), Grant::ExecAny],
            vec![
                stmt(2, StmtKind::Exec { argv: vec![s("/bin/true")], guards: vec![], bind: Some("p".into()) }),
                stmt(3, StmtKind::Read { path: v("p"), pipes: vec![Pipe::Json], guards: vec![], bind: Some("r".into()) }),
            ],
            v("r"),
        );
        let p = analyze(&sc);
        assert!(p.errors.is_empty(), "{:?}", p.errors);
        // write idem + gate
        let sc = script(vec![Grant::WriteGlob("dist/*".into())], vec![stmt(2, StmtKind::Write { path: s("dist/x"), op: WriteOp::Set(Expr::Literal(Value::Num(1.0))), guards: vec![], bind: None })], Expr::Literal(Value::Num(1.0)));
        let p = analyze(&sc);
        assert!(p.errors.is_empty());
        assert_eq!(p.gates, vec!["write:dist/x".to_string()]);
    }

    #[test]
    fn grants_http_host() {
        let sc = script(vec![Grant::HttpHost("127.0.0.1".into())], vec![stmt(2, StmtKind::Http { method: Method::Get, url: s("127.0.0.1:8123/x"), body: None, pipes: vec![Pipe::Json], guards: vec![], bind: Some("r".into()) })], v("r"));
        let p = analyze(&sc);
        assert!(p.errors.is_empty(), "{:?}", p.errors);
        assert_eq!(p.steps[0].effect, "http:127.0.0.1"); // porta fora do efeito
        assert_eq!(p.gates, vec!["http:127.0.0.1".to_string()]);
        // host errado
        let sc = script(vec![Grant::HttpHost("api.github.com".into())], vec![stmt(2, StmtKind::Http { method: Method::Get, url: s("127.0.0.1:8123/x"), body: None, pipes: vec![Pipe::Json], guards: vec![], bind: Some("r".into()) })], v("r"));
        let p = analyze(&sc);
        assert_eq!(p.errors[0].fix_hint, "{\"http\": \"127.0.0.1\"} added to effects");
        // URL var → erro grant (MVP)
        let sc = script(vec![Grant::HttpHost("x".into())], vec![stmt(2, StmtKind::Http { method: Method::Get, url: v("u"), body: None, pipes: vec![Pipe::Json], guards: vec![], bind: Some("r".into()) })], v("r"));
        assert!(analyze(&sc).errors[0].fix_hint.contains("URL literal"));
    }

    #[test]
    fn var_indefinida_e_blocked_effect() {
        // uso de var indefinida → rule var; blocked = efeitos a partir do passo
        let sc = script(
            vec![Grant::ReadGlob("**".into()), Grant::WriteGlob("dist/*".into())],
            vec![
                stmt(2, StmtKind::Read { path: s("a"), pipes: vec![Pipe::Json], guards: vec![], bind: Some("ok".into()) }),
                stmt(3, StmtKind::Write { path: s("dist/x"), op: WriteOp::Set(v("undef")), guards: vec![], bind: None }),
            ],
            v("ok"),
        );
        let p = analyze(&sc);
        assert_eq!(p.errors.len(), 1);
        let e = &p.errors[0];
        assert_eq!(e.rule, "var");
        assert_eq!(e.line, 3);
        assert_eq!(e.blocked_effect, "write:dist/x");
        // com passo seguinte: lista completa a partir do passo
        let sc = script(
            vec![Grant::WriteGlob("dist/*".into())],
            vec![
                stmt(2, StmtKind::Write { path: s("dist/x"), op: WriteOp::Set(v("undef")), guards: vec![], bind: None }),
                stmt(3, StmtKind::Assert { negate: false, lhs: v("x"), op: CmpOp::Eq, rhs: v("x") }),
            ],
            Expr::Literal(Value::Null),
        );
        let p = analyze(&sc);
        assert_eq!(p.errors[0].rule, "var");
        assert_eq!(p.errors[0].blocked_effect, "write:dist/x,assert");
    }

    #[test]
    fn rebind_top_level_e_branches() {
        let sc = script(
            vec![Grant::ReadGlob("**".into())],
            vec![
                stmt(2, StmtKind::Read { path: s("a"), pipes: vec![Pipe::Json], guards: vec![], bind: Some("x".into()) }),
                stmt(3, StmtKind::Read { path: s("b"), pipes: vec![Pipe::Json], guards: vec![], bind: Some("x".into()) }),
            ],
            v("x"),
        );
        let p = analyze(&sc);
        assert_eq!(p.errors.len(), 1);
        assert_eq!(p.errors[0].rule, "rebind");
        assert_eq!(p.errors[0].line, 3);
        // entre branches irmãs
        let br = |name: &str, kind: StmtKind, line: usize| Branch { name: name.into(), stmt: Box::new(stmt(line, kind)) };
        let sc = script(
            vec![Grant::ReadGlob("**".into())],
            vec![stmt(2, StmtKind::Parallel {
                branches: vec![
                    br("a", StmtKind::Read { path: s("a"), pipes: vec![Pipe::Json], guards: vec![], bind: Some("r".into()) }, 3),
                    br("b", StmtKind::Read { path: s("b"), pipes: vec![Pipe::Json], guards: vec![], bind: Some("r".into()) }, 4),
                ],
                bind: Some("rs".into()),
            })],
            v("rs"),
        );
        let p = analyze(&sc);
        assert_eq!(p.errors.len(), 1);
        assert_eq!(p.errors[0].rule, "rebind");
    }

    #[test]
    fn conflito_escrita_branches_irmas() {
        let br = |name: &str, path: &str, line: usize| Branch {
            name: name.into(),
            stmt: Box::new(stmt(line, StmtKind::Write { path: s(path), op: WriteOp::Set(Expr::Literal(Value::Num(1.0))), guards: vec![], bind: None })),
        };
        // mesmo path literal → conflito
        let sc = script(
            vec![Grant::WriteGlob("dist/*".into())],
            vec![stmt(2, StmtKind::Parallel {
                branches: vec![br("a", "dist/x", 3), br("b", "dist/x", 4)],
                bind: Some("rs".into()),
            })],
            Expr::Literal(Value::Null),
        );
        let p = analyze(&sc);
        assert_eq!(p.errors.len(), 1);
        assert_eq!(p.errors[0].rule, "conflict");
        assert_eq!(p.errors[0].line, 2); // linha do parallel
        assert_eq!(p.conflicts.len(), 1);
        assert!(p.conflicts[0].contains("write:dist/x"));
        // paths distintos → sem conflito
        let sc = script(
            vec![Grant::WriteGlob("dist/*".into())],
            vec![stmt(2, StmtKind::Parallel {
                branches: vec![br("a", "dist/x", 3), br("b", "dist/y", 4)],
                bind: Some("rs".into()),
            })],
            Expr::Literal(Value::Null),
        );
        let p = analyze(&sc);
        assert!(p.errors.is_empty(), "{:?}", p.errors);
        // var path (**) → sobreposição desconhecida = conflito
        let brv = |name: &str, path: Expr, line: usize| Branch {
            name: name.into(),
            stmt: Box::new(stmt(line, StmtKind::Write { path, op: WriteOp::Set(Expr::Literal(Value::Num(1.0))), guards: vec![], bind: None })),
        };
        let sc = script(
            vec![Grant::WriteGlob("**".into())],
            vec![stmt(2, StmtKind::Parallel {
                branches: vec![brv("a", v("p"), 3), brv("b", s("dist/y"), 4)],
                bind: Some("rs".into()),
            })],
            Expr::Literal(Value::Null),
        );
        let p = analyze(&sc);
        assert_eq!(p.errors.len(), 1);
        assert_eq!(p.errors[0].rule, "conflict");
        // sequencial mesmo path: permitido (sem parallel)
        let sc = script(
            vec![Grant::WriteGlob("dist/*".into())],
            vec![
                stmt(2, StmtKind::Write { path: s("dist/x"), op: WriteOp::Set(Expr::Literal(Value::Num(1.0))), guards: vec![], bind: None }),
                stmt(3, StmtKind::Write { path: s("dist/x"), op: WriteOp::Set(Expr::Literal(Value::Num(2.0))), guards: vec![], bind: None }),
            ],
            Expr::Literal(Value::Num(2.0)),
        );
        let p = analyze(&sc);
        assert!(p.errors.is_empty(), "{:?}", p.errors);
        assert_eq!(p.steps.len(), 2);
    }

    #[test]
    fn gates_dedup_write_http() {
        let sc = script(
            vec![Grant::WriteGlob("dist/*".into()), Grant::HttpHost("h".into())],
            vec![
                stmt(2, StmtKind::Write { path: s("dist/x"), op: WriteOp::Set(Expr::Literal(Value::Num(1.0))), guards: vec![], bind: None }),
                stmt(3, StmtKind::Write { path: s("dist/x"), op: WriteOp::Set(Expr::Literal(Value::Num(2.0))), guards: vec![], bind: None }),
                stmt(4, StmtKind::Http { method: Method::Get, url: s("h/p"), body: None, pipes: vec![Pipe::Json], guards: vec![], bind: Some("r".into()) }),
                stmt(5, StmtKind::Assert { negate: false, lhs: v("r"), op: CmpOp::Eq, rhs: Expr::Literal(Value::Num(1.0)) }),
            ],
            v("r"),
        );
        let p = analyze(&sc);
        assert!(p.errors.is_empty(), "{:?}", p.errors);
        assert_eq!(p.gates, vec!["write:dist/x".to_string(), "http:h".to_string()]); // dedup
        // assert não gera gate
    }

    #[test]
    fn map_lit_var_via_ast() {
        // {k: $indefinida} no return → rule var (percurso via AST, não string)
        let ret = Expr::MapLit(vec![
            ("ok".to_string(), v("y")),
            ("k".to_string(), v("indefinida")),
        ]);
        let sc = script(
            vec![Grant::ExecAny],
            vec![stmt(2, StmtKind::Exec { argv: vec![s("/bin/true")], guards: vec![], bind: Some("y".into()) })],
            ret,
        );
        let p = analyze(&sc);
        assert_eq!(p.errors.len(), 1, "{:?}", p.errors);
        assert_eq!(p.errors[0].rule, "var");
        assert_eq!(p.errors[0].got, "$indefinida");
        // $y definida: sem erro
        let ret = Expr::MapLit(vec![("ok".to_string(), v("y"))]);
        let sc = script(
            vec![Grant::ExecAny],
            vec![stmt(2, StmtKind::Exec { argv: vec![s("/bin/true")], guards: vec![], bind: Some("y".into()) })],
            ret,
        );
        let p = analyze(&sc);
        assert!(p.errors.is_empty(), "{:?}", p.errors);
        // nested: {a: {b: $indefinida}}
        let ret = Expr::MapLit(vec![(
            "a".to_string(),
            Expr::MapLit(vec![("b".to_string(), v("indefinida"))]),
        )]);
        let sc = script(
            vec![Grant::ExecAny],
            vec![stmt(2, StmtKind::Exec { argv: vec![s("/bin/true")], guards: vec![], bind: Some("y".into()) })],
            ret,
        );
        let p = analyze(&sc);
        assert_eq!(p.errors[0].rule, "var");
    }

    #[test]
    fn extract_host_casos() {
        assert_eq!(extract_host("127.0.0.1:8123/x"), "127.0.0.1");
        assert_eq!(extract_host("api.github.com/repos/x"), "api.github.com");
        assert_eq!(extract_host("https://x.com/a"), "x.com");
        assert_eq!(extract_host("localhost:8123"), "localhost");
        assert_eq!(extract_host("::1"), "::1");
        assert_eq!(extract_host("[::1]:8123/x"), "::1");
    }
}
