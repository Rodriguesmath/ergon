//! FRONT (impl-front): testes de integração — lexer/parser/analyze.
//! SPEC §9: os 10 padrões canônicos em comandos herméticos (echo/true via PATH,
//! 127.0.0.1:8123 do tests/serve.py; argv0 RELATIVO — path_clean é chokepoint
//! de grants, absoluto nunca casa ExecPrefix). Front não executa nada:
//! só parse + analyze (CONTRACTS: testes do back constroem AST à mão).
//! Hardening: SEC-002 (profundidade 64), SEC-008 (1MB/64KB), §23.1 (grants limpos).

use ergon::analyze::analyze;
use ergon::parser::{grammar_ebnf, grammar_gbnf, parse};
use ergon::types::*;

fn ok(src: &str) -> Script {
    parse(src).unwrap_or_else(|e| panic!("parse falhou: {e:?}"))
}
fn plan(src: &str) -> Plan {
    analyze(&ok(src))
}
fn clean(p: &Plan, ctx: &str) {
    assert!(p.errors.is_empty(), "{ctx}: erros inesperados: {:?}", p.errors);
}
fn bad(src: &str) -> ErrJson {
    parse(src).unwrap_err()
}

// ===== os 10 padrões da SPEC §9 (herméticos) =====

const P1: &str = "\
lang: 1
effects: [exec:echo*]
exec echo building -> b
assert $b.code == 0
exec echo testing -> t
assert $t.code == 0
return {tests: $t.out}";

const P2: &str = "\
lang: 1
effects: [read:Cargo.toml, write:dist/*]
read Cargo.toml | .package.version -> v
write dist/VERSION = $v
return $v";

const P3: &str = "\
lang: 1
effects: [http:127.0.0.1, write:dist/*]
http GET 127.0.0.1:8123/repos/zincos/releases/latest | .tag_name -> tag
write dist/TAG = $tag
return $tag";

const P4: &str = "\
lang: 1
effects: [http:127.0.0.1]
http POST 127.0.0.1:8123/v1/report json {status: \"ok\", build: \"main-42\"} -> r
assert $r.status == 201
return {posted: true}";

const P5: &str = "\
lang: 1
effects: [write:src/config.rs]
write src/config.rs replace \"TIMEOUT_SECS: 30\" with \"TIMEOUT_SECS: 60\"
return \"edited\"";

const P6: &str = "\
lang: 1
effects: [exec:echo*]
parallel [
  unit: exec echo u
  e2e: exec echo e @budget 120s
] -> rs
assert $rs.unit.code == 0
return {unit: $rs.unit.code, e2e: $rs.e2e.code}";

const P7: &str = "\
lang: 1
effects: [exec:echo*, read:target/report.json]
exec echo rerun @retry 3 @budget 90s -> f
assert $f.code == 0
read target/report.json | .summary.passed -> p
return $p";

const P8: &str = "\
lang: 1
effects: [read:build.log]
read build.log -> log
assert not $log contains \"error:\"
return {clean: true}";

const P9: &str = "\
lang: 1
effects: [read:package.json]
read package.json | .dependencies -> deps
assert $deps contains \"zincos\"
return $deps";

const P10: &str = "\
lang: 1
effects: [exec:echo*, http:127.0.0.1, write:dist/*]
exec echo step1
http GET 127.0.0.1:8123/deploy | .ok -> ok
write dist/done = $ok
return $ok";

#[test]
fn padrao_1_build_test() {
    let s = ok(P1);
    assert_eq!(s.stmts.len(), 4);
    let p = plan(P1);
    clean(&p, "P1");
    assert_eq!(p.steps.len(), 4); // return não é step
    assert_eq!(p.steps[0].effect, "exec:echo");
    assert_eq!(p.steps[1].effect, "assert");
    assert!(matches!(p.steps[0].verb, VerbTag::Exec));
    assert!(p.gates.is_empty()); // sem write/http
    // return com valor dinâmico real: {tests: $t.out} → MapLit com Var
    match &s.ret {
        Expr::MapLit(pairs) => {
            assert_eq!(pairs.len(), 1);
            assert!(matches!(&pairs[0], (k, Expr::Var { name, path }) if k == "tests" && name == "t"
                    && path == &vec![PathSeg::Key("out".into())]));
        }
        _ => panic!("return deveria ser MapLit"),
    }
}

#[test]
fn padrao_2_read_write() {
    let s = ok(P2);
    assert_eq!(s.stmts.len(), 2);
    match &s.stmts[0].kind {
        StmtKind::Read { pipes, bind, .. } => {
            assert_eq!(pipes, &vec![Pipe::Path(vec![PathSeg::Key("package".into()), PathSeg::Key("version".into())])]);
            assert_eq!(bind.as_deref(), Some("v"));
        }
        _ => panic!("read mal formado"),
    }
    let p = plan(P2);
    clean(&p, "P2");
    assert_eq!(p.steps[0].effect, "read:Cargo.toml");
    assert_eq!(p.steps[1].effect, "write:dist/VERSION");
    assert_eq!(p.gates, vec!["write:dist/VERSION".to_string()]);
}

#[test]
fn padrao_3_http_get_pipe() {
    let p = plan(P3);
    clean(&p, "P3");
    assert_eq!(p.steps[0].effect, "http:127.0.0.1");
    assert_eq!(p.gates, vec!["http:127.0.0.1".to_string(), "write:dist/TAG".to_string()]);
}

#[test]
fn padrao_4_http_post_json_map() {
    let s = ok(P4);
    match &s.stmts[0].kind {
        StmtKind::Http { method: Method::Post, body: Some(Expr::MapLit(pairs)), .. } => {
            assert_eq!(pairs[0], ("status".to_string(), Expr::Literal(Value::Str("ok".into()))));
            assert_eq!(pairs[1], ("build".to_string(), Expr::Literal(Value::Str("main-42".into()))));
        }
        _ => panic!("http POST mal formado"),
    }
    let p = plan(P4);
    clean(&p, "P4");
    assert_eq!(p.gates, vec!["http:127.0.0.1".to_string()]);
}

#[test]
fn padrao_5_replace_ancora() {
    let p = plan(P5);
    clean(&p, "P5");
    assert_eq!(p.steps[0].effect, "write:src/config.rs");
    assert_eq!(p.gates, vec!["write:src/config.rs".to_string()]);
}

#[test]
fn padrao_6_parallel_nomeado() {
    let p = plan(P6);
    clean(&p, "P6");
    assert_eq!(p.steps.len(), 2); // parallel + assert (return não é step)
    assert_eq!(p.steps[0].effect, "parallel");
    match &p.steps[0].sched {
        Sched::Par(names) => assert_eq!(names, &vec!["unit".to_string(), "e2e".to_string()]),
        _ => panic!("esperava Par"),
    }
    // branches sem bind cruzado; asserts enxergam $rs
    assert!(p.conflicts.is_empty());
}

#[test]
fn padrao_7_guards_retry_budget() {
    let s = ok(P7);
    match &s.stmts[0].kind {
        StmtKind::Exec { guards, bind, .. } => {
            assert_eq!(guards.len(), 2);
            assert!(matches!(guards[0], Guard::Retry(3)));
            assert!(matches!(guards[1], Guard::BudgetMs(90_000)));
            assert_eq!(bind.as_deref(), Some("f"));
        }
        _ => panic!("exec com guards mal formado"),
    }
    let p = plan(P7);
    clean(&p, "P7");
}

#[test]
fn padrao_8_assert_negativo_contains() {
    let s = ok(P8);
    match &s.stmts[1].kind {
        StmtKind::Assert { negate: true, op: CmpOp::Contains, .. } => {}
        _ => panic!("assert not … contains mal formado"),
    }
    let p = plan(P8);
    clean(&p, "P8");
    assert_eq!(p.steps[1].effect, "assert");
}

#[test]
fn padrao_9_read_only() {
    // SPEC §9 ex.9 (corrigido): read com grant declarado — plano limpo
    let p = plan(P9);
    clean(&p, "P9");
    assert_eq!(p.steps[0].effect, "read:package.json");
    // read sem grant (effects: []) continua sendo erro grant (CONTRACTS 3):
    // frame fechado — efeito não declarado não existe (SPEC §0.2)
    let p = plan("lang: 1\neffects: []\nread package.json -> deps\nreturn $deps");
    assert_eq!(p.errors.len(), 1);
    assert_eq!(p.errors[0].rule, "grant");
    assert_eq!(p.errors[0].fix_hint, "{\"read\": \"package.json\"} added to effects");
}

#[test]
fn padrao_10_fluxo_falha_resume() {
    let p = plan(P10);
    clean(&p, "P10");
    assert_eq!(p.steps.len(), 3);
    assert_eq!(p.steps[1].effect, "http:127.0.0.1");
    assert_eq!(p.steps[2].effect, "write:dist/done");
    assert_eq!(p.gates.len(), 2);
}

// ===== negativos: parse =====

#[test]
fn neg_verbo_alucinado() {
    let e = bad("lang: 1\neffects: [http:x]\nfetch http://x/y\nreturn 1");
    assert_eq!(e.line, 3);
    assert_eq!(e.rule, "parse");
    assert_eq!(e.blocked_effect, "all (script nunca executou)");
    assert_eq!(e.fix_hint, "verbo \"fetch\" não existe; use http");
}

#[test]
fn neg_controle_de_fluxo_fora_do_v0() {
    let e = bad("lang: 1\neffects: []\nif $x == 1\nreturn 1");
    assert!(e.fix_hint.contains("fora do v0"));
    let e = bad("lang: 1\neffects: []\nfor x in $list\nreturn 1");
    assert!(e.fix_hint.contains("fora do v0"));
}

#[test]
fn neg_estrutura_script() {
    // sem return
    assert!(bad("lang: 1\neffects: []\nexec echo x -> v").expected.contains("return"));
    // statement após return
    assert!(bad("lang: 1\neffects: [exec:echo*]\nexec echo x -> v\nreturn 1\nexec echo y -> w").expected.contains("última linha"));
    // zero statements
    assert!(bad("lang: 1\neffects: []\nreturn 1").expected.contains("statement"));
    // sem header
    assert!(bad("exec echo x\nreturn 1").expected.contains("lang"));
    // lang errado
    assert!(bad("lang: 2\neffects: []\nexec echo x -> v\nreturn 1").fix_hint.contains("lang: 1"));
    // verbo no lugar do header
    assert!(bad("effects: []\nlang: 1\nexec echo x -> v\nreturn 1").expected.contains("lang"));
}

#[test]
fn neg_lexico_basico() {
    // string sem fechar
    assert_eq!(bad("lang: 1\neffects: []\nexec echo \"x -> v\nreturn 1").rule, "parse");
    // $ sem ident
    let e = bad("lang: 1\neffects: [exec:echo*]\nexec echo $ -> v\nreturn 1");
    assert!(e.expected.contains("$ident"));
    // DUR inválida em guard
    assert!(bad("lang: 1\neffects: [exec:echo*]\nexec echo x @budget 90 -> v\nreturn 1").expected.contains("DUR"));
    // retry > 3
    assert!(bad("lang: 1\neffects: [exec:echo*]\nexec echo x @retry 5 -> v\nreturn 1").expected.contains("0-3"));
    // bind em palavra reservada
    assert!(bad("lang: 1\neffects: [read:**]\nread x -> with\nreturn 1").fix_hint.contains("reservada"));
}

#[test]
fn neg_bareword_em_expr() {
    let e = bad("lang: 1\neffects: []\nassert $x == cargo\nreturn 1");
    assert_eq!(e.fix_hint, "aspas faltando");
    assert_eq!(e.line, 3);
}

#[test]
fn neg_interpolacao_composta() {
    // "$v" isolado ok; "a$v" composto = erro (slot é 1 valor)
    let e = bad("lang: 1\neffects: [exec:echo*]\nexec echo x -> v\nreturn \"a$v\"");
    assert!(e.fix_hint.contains("slot próprio"));
}

#[test]
fn neg_gramatica_por_verbo() {
    // read sem bind
    assert!(bad("lang: 1\neffects: [read:**]\nread Cargo.toml\nreturn 1").expected.contains("bind obrigatório em read"));
    // http sem bind
    assert!(bad("lang: 1\neffects: [http:h]\nhttp GET h/x\nreturn 1").expected.contains("bind obrigatório em http"));
    // parallel vazio
    assert!(bad("lang: 1\neffects: []\nparallel [] -> rs\nreturn 1").expected.contains("branch"));
    // parallel sem bind
    assert!(bad("lang: 1\neffects: []\nparallel [\n  a: exec echo 1\n]\nreturn 1").expected.contains("bind obrigatório em parallel"));
    // assert com guard
    assert!(bad("lang: 1\neffects: []\nassert $x == 1 @retry 1\nreturn 1").fix_hint.contains("zero-efeito"));
    // exec sem slot
    assert!(bad("lang: 1\neffects: [exec:*]\nexec\nreturn 1").expected.contains("slot"));
    // método http minúsculo
    assert!(bad("lang: 1\neffects: [http:h]\nhttp get h/x -> r\nreturn 1").expected.contains("METHOD"));
    // pipe sem path
    assert!(bad("lang: 1\neffects: [read:**]\nread x | \nreturn 1").expected.contains("path"));
}

// ===== negativos: analyze =====

#[test]
fn neg_analyze_grant_write_sem_grant() {
    let p = plan("lang: 1\neffects: [read:**]\nread x -> v\nwrite dist/out = $v\nreturn 1");
    assert_eq!(p.errors.len(), 1);
    let e = &p.errors[0];
    assert_eq!(e.rule, "grant");
    assert_eq!(e.line, 4); // linha do write
    assert_eq!(e.fix_hint, "{\"write\": \"dist/out\"} added to effects");
    // blocked: efeitos que não rodariam a partir do passo
    assert_eq!(e.blocked_effect, "write:dist/out");
}

#[test]
fn neg_analyze_exec_var_sem_exec_any() {
    // grant faltante + var indefinida são 2 problemas reais (ambos listados)
    let p = plan("lang: 1\neffects: [exec:echo*]\nexec $cmd build -> v\nreturn 1");
    let g = p.errors.iter().find(|e| e.rule == "grant").expect("grant error");
    assert_eq!(g.fix_hint, "{\"exec\": \"*\"} added to effects");
    assert_eq!(g.blocked_effect, "exec:$cmd");
    assert!(p.errors.iter().any(|e| e.rule == "var" && e.got == "$cmd"));
}

#[test]
fn neg_analyze_var_indefinida() {
    let p = plan("lang: 1\neffects: [write:**]\nwrite dist/x = $nada\nreturn 1");
    assert_eq!(p.errors.len(), 1);
    assert_eq!(p.errors[0].rule, "var");
    assert_eq!(p.errors[0].line, 3);
    assert!(p.errors[0].fix_hint.contains("-> nada"));
    assert_eq!(p.errors[0].blocked_effect, "write:dist/x");
}

#[test]
fn neg_analyze_rebind() {
    let p = plan("lang: 1\neffects: [read:**]\nread a -> v\nread b -> v\nreturn $v");
    assert_eq!(p.errors.len(), 1);
    assert_eq!(p.errors[0].rule, "rebind");
    assert_eq!(p.errors[0].line, 4);
}

#[test]
fn neg_analyze_conflito_paralelo() {
    let src = "\
lang: 1
effects: [write:dist/*]
parallel [
  a: write dist/x = \"1\"
  b: write dist/x = \"2\"
] -> rs
return 1";
    let p = plan(src);
    assert_eq!(p.errors.len(), 1);
    assert_eq!(p.errors[0].rule, "conflict");
    assert_eq!(p.errors[0].line, 3); // linha do parallel (construto do conflito)
    assert_eq!(p.conflicts.len(), 1);
    assert!(p.conflicts[0].contains("write:dist/x"));
    // gates incluem o write da branch
    assert_eq!(p.gates, vec!["write:dist/x".to_string()]);
}

#[test]
fn neg_analyze_http_var_url() {
    // grant válido (host exato); URL var → erro grant (MVP: http exige URL literal)
    let p = plan("lang: 1\neffects: [http:x.com]\nhttp GET $u -> r\nreturn 1");
    let g = p.errors.iter().find(|e| e.rule == "grant").expect("grant error");
    assert!(g.fix_hint.contains("URL literal"));
}

#[test]
fn neg_analyze_read_var_sem_glob_duplo() {
    // grant + var indefinida: grant vem primeiro (path com var exige **)
    let p = plan("lang: 1\neffects: [read:src/**]\nread $p -> r\nreturn 1");
    assert_eq!(p.errors[0].rule, "grant");
    assert_eq!(p.errors[0].fix_hint, "{\"read\": \"**\"} added to effects");
    assert!(p.errors.iter().any(|e| e.rule == "var" && e.got == "$p"));
}

#[test]
fn neg_analyze_map_lit_var_indefinida() {
    // {k: $indefinida} → rule var (percurso via AST dentro do MapLit)
    let p = plan("lang: 1\neffects: [exec:echo*]\nexec echo x -> v\nreturn {k: $indefinida}");
    assert_eq!(p.errors.len(), 1, "{:?}", p.errors);
    assert_eq!(p.errors[0].rule, "var");
    assert_eq!(p.errors[0].got, "$indefinida");
    // nested
    let p = plan("lang: 1\neffects: [exec:echo*]\nexec echo x -> v\nreturn {a: {b: $indef}}");
    assert!(p.errors.iter().any(|e| e.rule == "var" && e.got == "$indef"));
    // definida: limpo
    let p = plan("lang: 1\neffects: [exec:echo*]\nexec echo x -> v\nreturn {k: $v}");
    clean(&p, "map lit var definida");
}

#[test]
fn neg_parse_chave_duplicada_map() {
    let e = bad("lang: 1\neffects: [exec:echo*]\nexec echo x -> v\nreturn {a: 1, a: 2}");
    assert_eq!(e.rule, "parse");
    assert!(e.fix_hint.contains("duplicada"));
}

#[test]
fn analyze_blocked_lista_do_passo_adiante() {
    // erro no passo 2 → blocked = efeitos 2..N
    let src = "\
lang: 1
effects: [exec:echo*, read:**]
exec echo a
read $p -> r
assert $r == 1
return 1";
    let p = plan(src);
    assert_eq!(p.errors.len(), 1);
    assert_eq!(p.errors[0].blocked_effect, "read:$p,assert");
}

// ===== hardening (sec-audit SEC-002/008 + §23.1 grants) =====

#[test]
fn neg_profundidade_map_65() {
    // 70 maps aninhados → depth > 64 → rule parse, fix exato
    let src = format!(
        "lang: 1\neffects: [exec:echo*]\nexec echo x -> v\nreturn {}",
        format!("{}{}{}", "{a: ".repeat(70), "1", "}".repeat(70))
    );
    let e = bad(&src);
    assert_eq!(e.rule, "parse");
    assert_eq!(e.fix_hint, "profundidade maxima 64");
    // dentro do limite: parseia
    let src = format!(
        "lang: 1\neffects: [exec:echo*]\nexec echo x -> v\nreturn {}",
        format!("{}{}{}", "{a: ".repeat(50), "1", "}".repeat(50))
    );
    assert!(parse(&src).is_ok());
}

#[test]
fn neg_profundidade_parallel_65() {
    // 70 parallels aninhados → depth > 64
    let mut inner = "exec echo hi\n".to_string();
    for _ in 0..70 {
        inner = format!("parallel [\n  a: {inner}] -> rs\n");
    }
    let src = format!("lang: 1\neffects: [exec:echo*]\n{inner}return 1");
    let e = bad(&src);
    assert_eq!(e.rule, "parse");
    assert_eq!(e.fix_hint, "profundidade maxima 64");
}

#[test]
fn neg_linha_64kb() {
    // linha > 64 KB → rule parse com a medida no got
    let src = format!("lang: 1\neffects: [exec:echo*]\nexec echo {} -> v\nreturn 1", "x".repeat(70_000));
    let e = bad(&src);
    assert_eq!(e.rule, "parse");
    assert_eq!(e.line, 3);
    assert!(e.expected.contains("64 KB"));
    assert!(e.got.contains("70015 chars"), "got={}", e.got);
}

#[test]
fn neg_script_1mb() {
    // script > 1 MB → rule parse com a medida (bytes) no got
    let src = format!("lang: 1\n{}", format!("# {}\n", "c".repeat(62)).repeat(17_000));
    let n = src.len();
    assert!(n > 1_048_576);
    let e = bad(&src);
    assert_eq!(e.rule, "parse");
    assert!(e.got.contains("bytes"), "got={}", e.got);
    assert!(e.got.contains(&format!("{n}")));
    // linhas curtas dentro do cap: o erro é do script, não da linha
    assert!(!e.expected.contains("linha"));
}

#[test]
fn neg_grant_glob_sujo() {
    // SEC-003 (§23.1): grant glob com `..`/`.`/absoluto/`//` rejeitado na origem
    let e = bad("lang: 1\neffects: [write:../esc/*]\nexec echo x -> v\nreturn 1");
    assert_eq!(e.rule, "parse");
    assert!(e.got.contains("write:../esc/*"));
    assert!(e.fix_hint.contains(".."));
    let e = bad("lang: 1\neffects: [read:/etc/*]\nexec echo x -> v\nreturn 1");
    assert_eq!(e.rule, "parse");
    let e = bad("lang: 1\neffects: [write:./x]\nexec echo x -> v\nreturn 1");
    assert_eq!(e.rule, "parse");
    let e = bad("lang: 1\neffects: [read:dist//x]\nexec echo x -> v\nreturn 1");
    assert_eq!(e.rule, "parse");
    // globs limpos continuam ok
    assert!(parse("lang: 1\neffects: [read:src/**, write:dist/*]\nexec echo x -> v\nreturn 1").is_ok());
}

#[test]
fn neg_path_sujo_em_stmt() {
    // path sujo literal em read/write: chokepoint path_clean — analyze dá erro
    // honesto (sem sugerir grant que jamais casaria)
    let p = plan("lang: 1\neffects: [write:dist/**]\nwrite dist/../fora.txt = \"x\"\nreturn 1");
    assert_eq!(p.errors.len(), 1);
    assert_eq!(p.errors[0].rule, "grant");
    assert!(p.errors[0].fix_hint.contains("relativo limpo"));
    assert!(p.errors[0].blocked_effect.contains("write:dist/../fora.txt"));
}

#[test]
fn neg_parallel_65_branches() {
    // CONTRACTS §23.3: branches ≤ 64
    let mut src = String::from("lang: 1\neffects: [exec:echo*]\nparallel [\n");
    for i in 0..65 {
        src.push_str(&format!("  b{i}: exec echo {i}\n"));
    }
    src.push_str("] -> rs\nreturn 1");
    let e = bad(&src);
    assert_eq!(e.rule, "parse");
    assert!(e.got.contains("65 branches"), "got={}", e.got);
    // 64 branches: ok
    let mut src = String::from("lang: 1\neffects: [exec:echo*]\nparallel [\n");
    for i in 0..64 {
        src.push_str(&format!("  b{i}: exec echo {i}\n"));
    }
    src.push_str("] -> rs\nreturn 1");
    assert!(parse(&src).is_ok());
}

// ===== exemplos canônicos: SPEC §9 + examples/build.e devem parsear =====

#[test]
fn exemplos_spec9_e_build_e_parseiam() {
    // SPEC §9 ex.1-9 + 11 (ex.10 é fluxo de CLI, não é script)
    let exemplos: &[(&str, &str)] = &[
        ("ex1", "lang: 1\neffects: [exec:cargo*]\nexec cargo build --release -> b\nassert $b.code == 0\nexec cargo test -> t\nassert $t.code == 0\nreturn {tests: $t.out}"),
        ("ex2", "lang: 1\neffects: [read:Cargo.toml, write:dist/*]\nread Cargo.toml | .package.version -> v\nwrite dist/VERSION = $v\nreturn $v"),
        ("ex3", "lang: 1\neffects: [http:api.github.com, write:dist/*]\nhttp GET api.github.com/repos/Rodriguesmath/zincos/releases/latest | .tag_name -> tag\nwrite dist/TAG = $tag\nreturn $tag"),
        ("ex4", "lang: 1\neffects: [http:status.example.com]\nhttp POST status.example.com/v1/report json {status: \"ok\", build: \"main-42\"} -> r\nassert $r.status == 201\nreturn {posted: true}"),
        ("ex5", "lang: 1\neffects: [write:src/config.rs]\nwrite src/config.rs replace \"TIMEOUT_SECS: 30\" with \"TIMEOUT_SECS: 60\"\nreturn \"edited\""),
        ("ex6", "lang: 1\neffects: [exec:make*]\nparallel [\n  unit: exec make test-unit\n  e2e: exec make test-e2e @budget 120s\n] -> rs\nassert $rs.unit.code == 0\nassert $rs.e2e.code == 0\nreturn {unit: $rs.unit.code, e2e: $rs.e2e.code}"),
        ("ex7", "lang: 1\neffects: [exec:flake-runner*, read:target/report.json]\nexec flake-runner --rerun-failed @retry 3 @budget 90s -> f\nassert $f.code == 0\nread target/report.json | .summary.passed -> p\nreturn $p"),
        ("ex8", "lang: 1\neffects: [read:build.log]\nread build.log -> log\nassert not $log contains \"error:\"\nreturn {clean: true}"),
        ("ex9", "lang: 1\neffects: [read:package.json]\nread package.json | .dependencies -> deps\nassert $deps contains \"zincos\"\nreturn $deps"),
        ("ex11", "lang: 1\neffects: [read:lista.json, write:out.txt]\nread lista.json | . | length -> n\nwrite out.txt = $n\nreturn $n"),
    ];
    for (nome, src) in exemplos {
        parse(src).unwrap_or_else(|e| panic!("{nome} não parseou: {e:?}"));
    }
    // examples/build.e
    let src = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/examples/build.e"))
        .expect("examples/build.e");
    parse(&src).unwrap_or_else(|e| panic!("build.e não parseou: {e:?}"));
}

// ===== v0.2: pipes explícitos e encadeáveis =====

#[test]
fn pipes_encadeados_explicitos() {
    // SPEC §9.11: read lista.json | . | length -> n → pipes [Json, Length]
    let s = ok("lang: 1\neffects: [read:lista.json, write:out.txt]\nread lista.json | . | length -> n\nwrite out.txt = $n\nreturn $n");
    match &s.stmts[0].kind {
        StmtKind::Read { pipes, bind, .. } => {
            assert_eq!(pipes, &vec![Pipe::Json, Pipe::Length]);
            assert_eq!(bind.as_deref(), Some("n"));
        }
        _ => panic!("read mal formado"),
    }
    let p = plan("lang: 1\neffects: [read:lista.json, write:out.txt]\nread lista.json | . | length -> n\nwrite out.txt = $n\nreturn $n");
    clean(&p, "pipes encadeados");
    // expr com 2 pipes: left-assoc ((x | p1) | p2)
    let s = ok("lang: 1\neffects: [exec:echo*]\nexec echo x -> r\nreturn $r | . | length");
    match &s.ret {
        Expr::Piped { src, pipe: Pipe::Length } => {
            assert!(matches!(&**src, Expr::Piped { src: inner, pipe: Pipe::Json } if matches!(&**inner, Expr::Var { name, .. } if name == "r")));
        }
        _ => panic!("return deveria ser Piped aninhado left-assoc"),
    }
    // read/http sem pipe = pipes vazio (pipe* — SPEC §2 corrigido)
    let s = ok("lang: 1\neffects: [read:**]\nread Cargo.toml -> v\nreturn 1");
    assert!(matches!(&s.stmts[0].kind, StmtKind::Read { pipes, .. } if pipes.is_empty()));
    let s = ok("lang: 1\neffects: [http:h]\nhttp GET h/x -> r\nreturn 1");
    assert!(matches!(&s.stmts[0].kind, StmtKind::Http { pipes, .. } if pipes.is_empty()));
}

// ===== gramáticas =====

#[test]
fn grammar_docs_embutidas() {
    assert!(grammar_ebnf().starts_with("script"));
    assert!(grammar_ebnf().contains("exec_     ::= \"exec\" SLOT+ guard*"));
    assert!(grammar_ebnf().contains("OP        ::= \"==\""));
    assert!(grammar_gbnf().starts_with("# ergon"));
    assert!(grammar_gbnf().contains("root ::= script"));
    assert!(grammar_gbnf().contains("parallel-stmt"));
    assert!(grammar_gbnf().contains("assert-stmt"));
}

// ===== bônus: idempotência e casamento dos invariants de erro =====

#[test]
fn erro_parse_formato_fixo() {
    // todo ErrJson de parse tem blocked_effect fixo e rule parse
    for src in [
        "lang: 1\neffects: []\nfetch x\nreturn 1",
        "lang: 1\neffects: []\nexec echo \"ab\nreturn 1",
        "lang: 1",
    ] {
        let e = bad(src);
        assert_eq!(e.rule, "parse", "src: {src}");
        assert_eq!(e.blocked_effect, "all (script nunca executou)", "src: {src}");
        assert!(e.line >= 1, "line 1-based: {src}");
        assert!(!e.fix_hint.is_empty(), "fix_hint de 1 passo: {src}");
    }
}

#[test]
fn comentario_e_linhas_em_branco() {
    let src = "\
lang: 1
# comentário entre header e corpo
effects: [exec:echo*]

# corpo
exec echo x -> v

assert $v.code == 0
return {ok: true}";
    let p = plan(src);
    clean(&p, "comentários");
    assert_eq!(p.steps.len(), 2);
}
