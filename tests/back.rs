//! BACK: testes de integração — ASTs construídas à mão (crate::types), tempdir manual.
//! Cobertura: verbos, guards, retry, budget, gate, parallel, journal/checkpoint, spill,
//! resume --from, CLI. Hermes: só /bin/echo, /bin/true, /bin/false, /bin/sh, /bin/cat.

use ergon::types::*;
use ergon::{cli_main, runtime, RunOpts};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

// ===== helpers =====
fn lit(s: &str) -> Expr {
    Expr::Literal(Value::Str(s.to_string()))
}
fn litn(n: f64) -> Expr {
    Expr::Literal(Value::Num(n))
}
fn var(name: &str) -> Expr {
    Expr::Var { name: name.to_string(), path: vec![] }
}
fn varp(name: &str, path: Vec<PathSeg>) -> Expr {
    Expr::Var { name: name.to_string(), path }
}
fn key(k: &str) -> PathSeg {
    PathSeg::Key(k.to_string())
}
fn idx(n: usize) -> PathSeg {
    PathSeg::Index(n)
}

fn exec_stmt(line: usize, argv: Vec<Expr>, bind: Option<&str>, guards: Vec<Guard>) -> Stmt {
    Stmt {
        line,
        kind: StmtKind::Exec { argv, guards, bind: bind.map(|s| s.to_string()) },
    }
}
fn read_stmt(line: usize, path: Expr, pipe: Option<Pipe>, bind: &str, guards: Vec<Guard>) -> Stmt {
    // v0.2: campo pipes (Vec); helper aceita Option para compat dos testes antigos
    Stmt {
        line,
        kind: StmtKind::Read { path, pipes: pipe.into_iter().collect(), guards, bind: Some(bind.to_string()) },
    }
}
/// read com pipes encadeados (v0.2)
fn read_stmt_pipes(line: usize, path: Expr, pipes: Vec<Pipe>, bind: &str, guards: Vec<Guard>) -> Stmt {
    Stmt {
        line,
        kind: StmtKind::Read { path, pipes, guards, bind: Some(bind.to_string()) },
    }
}
fn write_set(line: usize, path: Expr, val: Expr, bind: Option<&str>) -> Stmt {
    Stmt {
        line,
        kind: StmtKind::Write { path, op: WriteOp::Set(val), guards: vec![], bind: bind.map(|s| s.to_string()) },
    }
}
fn write_append(line: usize, path: Expr, val: Expr) -> Stmt {
    Stmt {
        line,
        kind: StmtKind::Write { path, op: WriteOp::Append(val), guards: vec![], bind: None },
    }
}
fn write_replace(line: usize, path: Expr, anchor: Expr, with: Expr) -> Stmt {
    Stmt {
        line,
        kind: StmtKind::Write { path, op: WriteOp::Replace { anchor, with }, guards: vec![], bind: None },
    }
}
fn http_stmt(line: usize, method: Method, url: Expr, body: Option<Expr>, pipe: Option<Pipe>, bind: &str, guards: Vec<Guard>) -> Stmt {
    Stmt {
        line,
        kind: StmtKind::Http { method, url, body, pipes: pipe.into_iter().collect(), guards, bind: Some(bind.to_string()) },
    }
}
fn assert_stmt(line: usize, negate: bool, lhs: Expr, op: CmpOp, rhs: Expr) -> Stmt {
    Stmt {
        line,
        kind: StmtKind::Assert { negate, lhs, op, rhs },
    }
}
fn par_stmt(line: usize, branches: Vec<(&str, Stmt)>, bind: &str) -> Stmt {
    Stmt {
        line,
        kind: StmtKind::Parallel {
            branches: branches
                .into_iter()
                .map(|(n, s)| Branch { name: n.to_string(), stmt: Box::new(s) })
                .collect(),
            bind: Some(bind.to_string()),
        },
    }
}

fn script(grants: Vec<Grant>, budget: Option<u64>, stmts: Vec<Stmt>, ret: Expr) -> Script {
    let mut line = 1;
    let _ = &mut line;
    Script { lang: 1, grants, budget_ms: budget, stmts, ret }
}
fn plan(gates: Vec<String>) -> Plan {
    Plan { lang: 1, steps: vec![], conflicts: vec![], errors: vec![], gates }
}
fn opts(state: &Path, approve: bool, run_id: &str) -> RunOpts {
    RunOpts { approve, from_step: None, run_id: run_id.to_string(), state_dir: state.to_path_buf() }
}
fn jout(r: &RunResult) -> serde_json::Value {
    serde_json::from_str(&r.out).unwrap_or_else(|e| panic!("stdout não é JSON: {e}: {}", r.out))
}
fn mapv(pairs: Vec<(&str, Value)>) -> Value {
    let mut m = BTreeMap::new();
    for (k, v) in pairs {
        m.insert(k.to_string(), v);
    }
    Value::Map(m)
}

/// tempdir manual (sem crate nova) com cleanup no Drop
struct Tmp(PathBuf);
impl Tmp {
    fn new(tag: &str) -> Tmp {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static N: AtomicUsize = AtomicUsize::new(0);
        let n = N.fetch_add(1, Ordering::SeqCst);
        let p = std::env::temp_dir().join(format!("ergon-back-{}-{n}-{}", tag, std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap_or_else(|e| panic!("tmpdir: {e}"));
        Tmp(p)
    }
    fn path(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
}
impl Drop for Tmp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// chdir no tmpdir serializado (paths de script são relativos pós-§23.1);
/// Drop restaura o cwd anterior e libera o lock.
use std::sync::{Mutex, MutexGuard, OnceLock};
fn cwd_lock() -> &'static Mutex<()> {
    static M: OnceLock<Mutex<()>> = OnceLock::new();
    M.get_or_init(|| Mutex::new(()))
}
struct Cwd {
    _g: MutexGuard<'static, ()>,
    prev: PathBuf,
}
fn chdir(t: &Tmp) -> Cwd {
    let g = cwd_lock().lock().unwrap_or_else(|e| e.into_inner());
    let prev = std::env::current_dir().unwrap_or_default();
    std::env::set_current_dir(&t.0).expect("chdir tmpdir");
    Cwd { _g: g, prev }
}
impl Drop for Cwd {
    fn drop(&mut self) {
        let _ = std::env::set_current_dir(&self.prev);
    }
}

fn journal_records(state: &Path, run_id: &str) -> Vec<serde_json::Value> {
    let p = state.join("runs").join(run_id).join("journal.jsonl");
    let txt = std::fs::read_to_string(p).unwrap_or_default();
    txt.lines()
        .filter(|l| !l.is_empty())
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect()
}

/// run_id válido determinístico: "r-" + 12 hex do sha256 do seed (SEC-007)
fn rid(seed: &str) -> String {
    format!("r-{}", &ergon::journal::sha256_hex(seed.as_bytes())[..12])
}

/// records com phase "end" (WAL §23.2)
fn ends(state: &Path, run_id: &str) -> Vec<serde_json::Value> {
    journal_records(state, run_id)
        .into_iter()
        .filter(|r| r["phase"] == "end")
        .collect()
}

/// mini-servidor HTTP loopback (std-only) — uma conexao por chamada
fn serve_once<F>(handler: F) -> u16
where
    F: FnOnce(std::net::TcpStream) + Send + 'static,
{
    let l = std::net::TcpListener::bind("127.0.0.1:0").expect("bind loopback");
    let port = l.local_addr().expect("local addr").port();
    std::thread::spawn(move || {
        if let Ok((s, _)) = l.accept() {
            handler(s);
        }
    });
    port
}

/// le request HTTP completo (headers + Content-Length body) — sem deadlock
fn read_request(s: &mut std::net::TcpStream) -> String {
    use std::io::Read;
    let mut buf: Vec<u8> = Vec::new();
    let mut chunk = [0u8; 4096];
    for _ in 0..200 {
        match s.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                buf.extend_from_slice(&chunk[..n]);
                let txt = String::from_utf8_lossy(&buf).into_owned();
                if let Some(h) = txt.find("\r\n\r\n") {
                    let cl = txt
                        .to_ascii_lowercase()
                        .lines()
                        .find_map(|l| l.strip_prefix("content-length:").map(|v| v.trim().parse::<usize>().ok()))
                        .flatten()
                        .unwrap_or(0);
                    if buf.len() >= h + 4 + cl {
                        break;
                    }
                }
            }
            Err(_) => break,
        }
    }
    String::from_utf8_lossy(&buf).into_owned()
}

fn http_resp(status: u16, body: &str) -> String {
    format!(
        "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
}

// ===== exec =====

#[test]
fn exec_ok_journal_e_checkpoint() {
    let t = Tmp::new("exec-ok");
    let s = script(
        vec![Grant::ExecPrefix("echo*".into())],
        None,
        vec![
            exec_stmt(1, vec![lit("echo"), lit("hi")], Some("r"), vec![]),
            assert_stmt(2, false, varp("r", vec![key("code")]), CmpOp::Eq, litn(0.0)),
        ],
        varp("r", vec![key("out")]),
    );
    let o = opts(&t.path("st"), true, &rid("r-a1b2c3"));
    let r = runtime::run(&s, &plan(vec![]), &o);
    let j = jout(&r);
    assert_eq!(r.code, 0, "{}", r.out);
    assert_eq!(j["code"], 0);
    assert_eq!(j["steps"], 2);
    assert_eq!(j["run"], rid("r-a1b2c3"));
    assert_eq!(j["return"], "hi\n");
    // journal WAL (§23.2): start ANTES do efeito + end depois; assert sem efeito = end only
    let recs = journal_records(&t.path("st"), &rid("r-a1b2c3"));
    assert_eq!(recs.len(), 3);
    assert_eq!(recs[0]["phase"], "start");
    assert_eq!(recs[0]["verb"], "exec");
    assert_eq!(recs[0]["effect"], "exec:echo");
    assert_eq!(recs[0]["result"], serde_json::Value::Null);
    assert!(recs[0]["args_hash"].as_str().unwrap().starts_with("sha256:"));
    assert_eq!(recs[0]["args_hash"].as_str().unwrap().len(), 71);
    assert_eq!(recs[1]["phase"], "end");
    assert_eq!(recs[1]["verb"], "exec");
    // par start/end: mesmo dedupe key (args_hash)
    assert_eq!(recs[0]["args_hash"], recs[1]["args_hash"]);
    assert_eq!(recs[2]["verb"], "assert");
    assert_eq!(recs[2]["phase"], "end");
    // checkpoint {step, seq, idents, spill}
    let cp: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(t.path("st").join("runs").join(rid("r-a1b2c3")).join("checkpoint.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(cp["step"], 2);
    assert!(cp["idents"]["r"].is_object());
}

#[test]
fn exec_code_diferente_nao_aborta() {
    let t = Tmp::new("exec-nz");
    let s = script(
        vec![Grant::ExecPrefix("false".into())],
        None,
        vec![
            exec_stmt(1, vec![lit("false")], Some("r"), vec![]),
            assert_stmt(2, false, varp("r", vec![key("code")]), CmpOp::Eq, litn(1.0)),
        ],
        varp("r", vec![key("code")]),
    );
    let r = runtime::run(&s, &plan(vec![]), &opts(&t.path("st"), true, &rid("r-nz01")));
    let j = jout(&r);
    assert_eq!(r.code, 0, "{}", r.out);
    assert_eq!(j["return"], 1.0);
}

#[test]
fn exec_trunca_15_linhas_e_spilla() {
    let t = Tmp::new("exec-trunc");
    let _cwd = chdir(&t);
    let loop30 = "i=0; while [ $i -lt 30 ]; do echo linha$i; i=$((i+1)); done";
    let s = script(
        vec![Grant::ExecPrefix("sh*".into())],
        None,
        vec![exec_stmt(1, vec![lit("sh"), lit("-c"), lit(loop30)], Some("r"), vec![])],
        varp("r", vec![key("out")]),
    );
    let r = runtime::run(&s, &plan(vec![]), &opts(&t.path("st"), true, &rid("r-tr01")));
    let j = jout(&r);
    assert_eq!(r.code, 0, "{}", r.out);
    let out = j["return"].as_str().unwrap();
    assert_eq!(out.lines().count(), 15);
    assert!(out.starts_with("linha0"));
    // spill: arquivo com 30 linhas + referencia no micro-schema e no journal
    let spills = j["spill"].as_array().unwrap();
    assert_eq!(spills.len(), 1);
    let sp = spills[0].as_str().unwrap();
    assert!(sp.ends_with("step1.out"), "spill path: {sp}");
    let full = std::fs::read_to_string(sp).unwrap();
    assert_eq!(full.lines().count(), 30);
    let ends_tr = ends(&t.path("st"), &rid("r-tr01"));
    assert_eq!(ends_tr[0]["spill"], sp);
    let all = journal_records(&t.path("st"), &rid("r-tr01"));
    assert_eq!(all[0]["phase"], "start"); // WAL antes do efeito
}

#[test]
fn exec_argv_string_number_lista() {
    let t = Tmp::new("exec-argv");
    let s = script(
        vec![Grant::ExecPrefix("echo*".into())],
        None,
        vec![
            exec_stmt(
                1,
                vec![lit("echo"), Expr::Literal(Value::List(vec![lit_str("a"), Value::Num(7.0)])), litn(42.0)],
                Some("r"),
                vec![],
            ),
            assert_stmt(2, false, varp("r", vec![key("code")]), CmpOp::Eq, litn(0.0)),
        ],
        varp("r", vec![key("out")]),
    );
    let r = runtime::run(&s, &plan(vec![]), &opts(&t.path("st"), true, &rid("r-ar01")));
    let j = jout(&r);
    assert_eq!(r.code, 0, "{}", r.out);
    assert_eq!(j["return"], "a 7 42\n");
}
fn lit_str(s: &str) -> Value {
    Value::Str(s.to_string())
}

#[test]
fn exec_estrutura_em_argv_e_erro_fix_hint() {
    let t = Tmp::new("exec-map-argv");
    let s = script(
        vec![Grant::ExecAny],
        None,
        vec![exec_stmt(1, vec![lit("echo"), Expr::Literal(Value::Bool(true))], None, vec![])],
        lit("ok"),
    );
    let r = runtime::run(&s, &plan(vec![]), &opts(&t.path("st"), true, &rid("r-ar02")));
    assert_eq!(r.code, 2);
    let j = jout(&r);
    assert_eq!(j["error"]["rule"], "exec");
    assert!(j["error"]["fix_hint"].as_str().unwrap().contains("| .path"));
}

#[test]
fn exec_argv0_inexistente_code2() {
    let t = Tmp::new("exec-missing");
    let s = script(
        vec![Grant::ExecAny],
        None,
        vec![exec_stmt(1, vec![lit("/nao/existe/bin")], Some("r"), vec![])],
        lit("ok"),
    );
    let r = runtime::run(&s, &plan(vec![]), &opts(&t.path("st"), true, &rid("r-ms01")));
    assert_eq!(r.code, 2);
    let j = jout(&r);
    assert_eq!(j["error"]["rule"], "exec");
    assert_eq!(j["steps"], 1);
}

#[test]
fn exec_sem_grant_code3() {
    let t = Tmp::new("exec-grant");
    let s = script(
        vec![Grant::ExecPrefix("cargo".into())],
        None,
        vec![exec_stmt(1, vec![lit("echo")], Some("r"), vec![])],
        lit("ok"),
    );
    let r = runtime::run(&s, &plan(vec![]), &opts(&t.path("st"), true, &rid("r-gr01")));
    assert_eq!(r.code, 3);
    let j = jout(&r);
    assert_eq!(j["error"]["rule"], "grant");
}

#[test]
fn exec_budget_kill_no_deadline() {
    let t = Tmp::new("exec-budget");
    let s = script(
        vec![Grant::ExecPrefix("sh*".into())],
        None,
        vec![exec_stmt(1, vec![lit("sh"), lit("-c"), lit("sleep 1")], Some("r"), vec![Guard::BudgetMs(150)])],
        lit("ok"),
    );
    let t0 = std::time::Instant::now();
    let r = runtime::run(&s, &plan(vec![]), &opts(&t.path("st"), true, &rid("r-bd01")));
    assert_eq!(r.code, 2);
    let j = jout(&r);
    assert_eq!(j["error"]["rule"], "budget");
    assert!(t0.elapsed().as_millis() < 900, "deveria matar no deadline ~150ms");
}

#[test]
fn budget_global_do_header() {
    let t = Tmp::new("budget-global");
    let s = script(
        vec![Grant::ExecPrefix("sh*".into())],
        Some(120),
        vec![exec_stmt(1, vec![lit("sh"), lit("-c"), lit("sleep 2")], Some("r"), vec![])],
        lit("ok"),
    );
    let t0 = std::time::Instant::now();
    let r = runtime::run(&s, &plan(vec![]), &opts(&t.path("st"), true, &rid("r-bd02")));
    assert_eq!(r.code, 2);
    assert_eq!(jout(&r)["error"]["rule"], "budget");
    assert!(t0.elapsed().as_millis() < 1000);
}

#[test]
fn retry_so_em_falha_de_verbo_com_backoff() {
    let t = Tmp::new("retry");
    let _cwd = chdir(&t);
    // (a) falha de verbo (IO) com @retry 2 → 3 tentativas, backoff 250+500ms
    let ms = "quem-sabe-dia-11.txt".to_string();
    let s = script(
        vec![Grant::ReadGlob("**".into())],
        None,
        vec![read_stmt(1, lit(&ms), None, "r", vec![Guard::Retry(2)])],
        var("r"),
    );
    let t0 = std::time::Instant::now();
    let r = runtime::run(&s, &plan(vec![]), &opts(&t.path("st"), true, &rid("r-rt01")));
    assert_eq!(r.code, 2, "{}", r.out);
    assert_eq!(jout(&r)["error"]["rule"], "read");
    assert!(t0.elapsed().as_millis() >= 700, "backoff 250+500ms obrigatório: {:?}", t0.elapsed());
    // 3 tentativas = 3 pares start/end (WAL)
    let all = journal_records(&t.path("st"), &rid("r-rt01"));
    assert_eq!(all.len(), 6);
    let recs = ends(&t.path("st"), &rid("r-rt01"));
    assert_eq!(recs.len(), 3);
    assert_eq!(recs[0]["attempt"], 1);
    assert_eq!(recs[1]["attempt"], 2);
    assert_eq!(recs[2]["attempt"], 3);
    assert_eq!(recs[2]["result"]["ok"], false);
    // (b) exit code != 0 NÃO é falha de verbo: sem retry, valor carrega o code
    let f = "count.txt".to_string();
    let sh = format!("n=$(cat {f} 2>/dev/null || echo 0); n=$((n+1)); echo $n > {f}; exit 1");
    let s2 = script(
        vec![Grant::ExecPrefix("sh*".into())],
        None,
        vec![exec_stmt(1, vec![lit("sh"), lit("-c"), lit(&sh)], Some("r"), vec![Guard::Retry(3)])],
        varp("r", vec![key("code")]),
    );
    let t0 = std::time::Instant::now();
    let r2 = runtime::run(&s2, &plan(vec![]), &opts(&t.path("st"), true, &rid("r-rt02")));
    assert_eq!(r2.code, 0, "{}", r2.out);
    assert_eq!(jout(&r2)["return"], 1.0);
    assert!(t0.elapsed().as_millis() < 400, "sem retry quando o verbo tem sucesso");
    // 1 tentativa apenas = 1 par start/end
    let recs2 = journal_records(&t.path("st"), &rid("r-rt02"));
    assert_eq!(recs2.len(), 2, "1 tentativa apenas");
    // (c) sucesso na 1ª com @retry 3: 1 tentativa
    let s3 = script(
        vec![Grant::ReadGlob("**".into())],
        None,
        vec![read_stmt(1, lit("count.txt"), None, "r", vec![Guard::Retry(3)])],
        var("r"),
    );
    let r3 = runtime::run(&s3, &plan(vec![]), &opts(&t.path("st"), true, &rid("r-rt03")));
    assert_eq!(r3.code, 0, "{}", r3.out);
    assert_eq!(journal_records(&t.path("st"), &rid("r-rt03")).len(), 2);
}

// ===== read =====

#[test]
fn read_utf8_pipe_json_e_length() {
    let t = Tmp::new("read-pipe");
    let _cwd = chdir(&t);
    let jtxt = r#"{"a": [10, 20], "b": "x"}"#;
    std::fs::write("j.json", jtxt).unwrap();
    let s = script(
        vec![Grant::ReadGlob("**".into())],
        None,
        vec![
            read_stmt(
                1,
                lit("j.json"),
                Some(Pipe::Path(vec![key("a"), idx(1)])),
                "v",
                vec![],
            ),
            assert_stmt(2, false, var("v"), CmpOp::Eq, litn(20.0)),
            // read | length sobre string = chars do conteudo (SPEC: pipe sobre string)
            read_stmt(3, lit("j.json"), Some(Pipe::Length), "n", vec![]),
            assert_stmt(4, false, var("n"), CmpOp::Eq, litn(jtxt.chars().count() as f64)),
        ],
        var("v"),
    );
    let r = runtime::run(&s, &plan(vec![]), &opts(&t.path("st"), true, &rid("r-rp01")));
    assert_eq!(r.code, 0, "{}", r.out);
    assert_eq!(jout(&r)["return"], 20.0);
}

#[test]
fn read_pipe_sobre_texto_nao_json_code2() {
    let t = Tmp::new("read-nojson");
    let _cwd = chdir(&t);
    std::fs::write("x.txt", "texto puro sem json").unwrap();
    let s = script(
        vec![Grant::ReadGlob("**".into())],
        None,
        vec![read_stmt(1, lit("x.txt"), Some(Pipe::Path(vec![key("a")])), "v", vec![])],
        var("v"),
    );
    let r = runtime::run(&s, &plan(vec![]), &opts(&t.path("st"), true, &rid("r-rp02")));
    assert_eq!(r.code, 2);
    let j = jout(&r);
    assert_eq!(j["error"]["rule"], "read");
    assert!(j["error"]["fix_hint"].as_str().unwrap().contains("conteúdo não é JSON"));
}

#[test]
fn read_binario_fora_do_v0() {
    let t = Tmp::new("read-bin");
    let _cwd = chdir(&t);
    std::fs::write("b.bin", [0xffu8, 0xfe, 0x00, 0x81]).unwrap();
    let s = script(
        vec![Grant::ReadGlob("**".into())],
        None,
        vec![read_stmt(1, lit("b.bin"), None, "v", vec![])],
        var("v"),
    );
    let r = runtime::run(&s, &plan(vec![]), &opts(&t.path("st"), true, &rid("r-rb01")));
    assert_eq!(r.code, 2);
    assert_eq!(jout(&r)["error"]["rule"], "read");
}

#[test]
fn read_sem_grant_code3() {
    let t = Tmp::new("read-grant");
    let _cwd = chdir(&t);
    std::fs::write("x.txt", "abc").unwrap();
    let s = script(
        vec![Grant::ReadGlob("src/*".into())],
        None,
        vec![read_stmt(1, lit("x.txt"), None, "v", vec![])],
        var("v"),
    );
    let r = runtime::run(&s, &plan(vec![]), &opts(&t.path("st"), true, &rid("r-rg01")));
    assert_eq!(r.code, 3);
    assert_eq!(jout(&r)["error"]["rule"], "grant");
}

// ===== write =====

#[test]
fn write_set_append_e_replace() {
    let t = Tmp::new("write-ops");
    let _cwd = chdir(&t);
    let fs = "out/VERSION".to_string();
    let s = script(
        vec![Grant::WriteGlob("**".into())],
        None,
        vec![
            write_set(1, lit(&fs), lit("1.2.3"), Some("w1")),
            write_set(2, lit(&fs), lit("2.0.0"), Some("w2")),
            write_append(3, lit(&fs), lit("-rc1")),
            write_replace(4, lit(&fs), lit("2.0.0-rc1"), lit("3.0.0")),
        ],
        lit("done"),
    );
    let r = runtime::run(&s, &plan(vec![]), &opts(&t.path("st"), true, &rid("r-wr01")));
    assert_eq!(r.code, 0, "{}", r.out);
    let txt = std::fs::read_to_string("out/VERSION").unwrap();
    assert_eq!(txt, "3.0.0");
    let ends_wr = ends(&t.path("st"), &rid("r-wr01"));
    assert_eq!(ends_wr.len(), 4);
    assert_eq!(ends_wr[0]["result"]["mode"], "create");
    assert_eq!(ends_wr[1]["result"]["mode"], "replace");
    assert_eq!(ends_wr[2]["result"]["mode"], "append");
    assert_eq!(ends_wr[3]["result"]["mode"], "edit");
    assert_eq!(ends_wr[3]["result"]["bytes"], 5.0);
}

#[test]
fn write_ancora_duas_ocorrencias_falha() {
    let t = Tmp::new("write-ancora");
    let _cwd = chdir(&t);
    std::fs::write("cfg.txt", "X=1\nX=1\n").unwrap();
    let fs = "cfg.txt".to_string();
    let s = script(
        vec![Grant::WriteGlob("**".into())],
        None,
        vec![write_replace(1, lit(&fs), lit("X=1"), lit("X=2"))],
        lit("done"),
    );
    let r = runtime::run(&s, &plan(vec![]), &opts(&t.path("st"), true, &rid("r-wr02")));
    assert_eq!(r.code, 2);
    let j = jout(&r);
    assert_eq!(j["error"]["rule"], "write");
    assert!(j["error"]["got"].as_str().unwrap().contains("2"));
    // 0 ocorrencias idem
    std::fs::write("cfg.txt", "nada\n").unwrap();
    let r2 = runtime::run(&s, &plan(vec![]), &opts(&t.path("st"), true, &rid("r-wr03")));
    assert_eq!(r2.code, 2);
    assert!(jout(&r2)["error"]["got"].as_str().unwrap().contains("0"));
}

#[test]
fn write_toctou_recheca_grant_no_uso() {
    let t = Tmp::new("write-toctou");
    let _cwd = chdir(&t);
    let fs = "out/f.txt".to_string();
    let s = script(
        vec![Grant::WriteGlob("dist/*".into())],
        None,
        vec![write_set(1, lit(&fs), lit("x"), None)],
        lit("done"),
    );
    let r = runtime::run(&s, &plan(vec![]), &opts(&t.path("st"), true, &rid("r-to01")));
    assert_eq!(r.code, 3);
    assert_eq!(jout(&r)["error"]["rule"], "grant");
    assert!(!std::path::Path::new("out/f.txt").exists(), "efeito não deve rolar sem grant");
}

// ===== assert =====

#[test]
fn assert_operacoes() {
    let t = Tmp::new("assert-ops");
    let mk = |negate: bool, lhs: Expr, op: CmpOp, rhs: Expr| {
        script(vec![], None, vec![assert_stmt(1, negate, lhs, op, rhs)], lit("ok"))
    };
    let o = |s: &Script| runtime::run(s, &plan(vec![]), &opts(&t.path("st"), true, &rid("r-as01"))).code;
    // structural
    assert_eq!(o(&mk(false, lit("a"), CmpOp::Eq, lit("a"))), 0);
    assert_eq!(o(&mk(false, lit("a"), CmpOp::Ne, lit("b"))), 0);
    assert_eq!(o(&mk(false, litn(1.0), CmpOp::Lt, litn(2.0))), 0);
    assert_eq!(o(&mk(false, litn(2.0), CmpOp::Ge, litn(2.0))), 0);
    // contains: substring | elemento de lista | chave de map
    assert_eq!(o(&mk(false, lit("erro fatal"), CmpOp::Contains, lit("fatal"))), 0);
    assert_eq!(
        o(&mk(false, Expr::Literal(Value::List(vec![Value::Num(3.0)])), CmpOp::Contains, litn(3.0))),
        0
    );
    assert_eq!(
        o(&mk(false, Expr::Literal(Value::Null), CmpOp::Eq, Expr::Literal(Value::Null))),
        0
    );
    // map contains chave
    let mp = Expr::Literal(Value::Map(BTreeMap::from([("k".to_string(), Value::Num(1.0))])));
    assert_eq!(o(&mk(false, mp, CmpOp::Contains, lit("k"))), 0);
    // like: glob, nunca regex
    assert_eq!(o(&mk(false, lit("arquivo-10.txt"), CmpOp::Like, lit("arquivo-*.txt"))), 0);
    // not
    assert_eq!(o(&mk(true, lit("x"), CmpOp::Contains, lit("erro"))), 0);
    // num entre nao-numeros: code 2
    assert_eq!(o(&mk(false, lit("1"), CmpOp::Lt, litn(2.0))), 2);
}

#[test]
fn assert_falha_code1_aborta_e_journal_registra() {
    let t = Tmp::new("assert-fail");
    let out_file = t.path("side.txt");
    let ofs = out_file.to_string_lossy().to_string();
    let s = script(
        vec![Grant::WriteGlob("**".into())],
        None,
        vec![
            assert_stmt(1, false, litn(1.0), CmpOp::Eq, litn(2.0)),
            write_set(2, lit(&ofs), lit("nao deveria rolar"), None),
        ],
        lit("nunca"),
    );
    let r = runtime::run(&s, &plan(vec![]), &opts(&t.path("st"), true, &rid("r-af01")));
    assert_eq!(r.code, 1);
    let j = jout(&r);
    assert_eq!(j["error"]["rule"], "assert");
    assert_eq!(j["steps"], 1);
    // nada rolou apos o assert falho
    assert!(!out_file.exists());
    let recs = journal_records(&t.path("st"), &rid("r-af01"));
    assert_eq!(recs.len(), 1);
    assert_eq!(recs[0]["result"]["ok"], false);
}

// ===== guards: when =====

#[test]
fn when_falso_skip_registrado_sem_efeito() {
    let t = Tmp::new("when-skip");
    let _cwd = chdir(&t);
    let ofs = "skip.txt".to_string();
    let s = script(
        vec![Grant::WriteGlob("**".into()), Grant::ExecPrefix("echo*".into())],
        None,
        vec![
            write_set(1, lit(&ofs), lit("antes"), Some("w")),
            exec_stmt(2, vec![lit("echo"), lit("x")], None, vec![Guard::When(Expr::Literal(Value::Bool(false)))]),
        ],
        varp("w", vec![key("mode")]),
    );
    let r = runtime::run(&s, &plan(vec![]), &opts(&t.path("st"), true, &rid("r-wh01")));
    assert_eq!(r.code, 0, "{}", r.out);
    // $w = retorno do write {path,bytes,mode}
    assert_eq!(jout(&r)["return"], "create");
    assert_eq!(std::fs::read_to_string("skip.txt").unwrap(), "antes");
    // WAL: write = start+end; skip do exec = end com {"skipped":true}
    let all_wh = journal_records(&t.path("st"), &rid("r-wh01"));
    assert_eq!(all_wh.len(), 3);
    let ends_wh = ends(&t.path("st"), &rid("r-wh01"));
    let skip = ends_wh.iter().find(|r| r["verb"] == "exec").expect("record do exec");
    assert_eq!(skip["result"]["skipped"], true);
    // quando true: verbo rola
    let s2 = script(
        vec![Grant::WriteGlob("**".into()), Grant::ExecPrefix("echo*".into())],
        None,
        vec![exec_stmt(1, vec![lit("echo"), lit("rolou")], None, vec![Guard::When(Expr::Literal(Value::Bool(true)))])],
        lit("ok"),
    );
    let r2 = runtime::run(&s2, &plan(vec![]), &opts(&t.path("st"), true, &rid("r-wh02")));
    assert_eq!(r2.code, 0);
    assert_eq!(ends(&t.path("st"), &rid("r-wh02"))[0]["verb"], "exec");
}

// ===== vars/rebind =====

#[test]
fn rebind_e_var_indefinida_code3() {
    let t = Tmp::new("rebind");
    let s = script(
        vec![Grant::ExecPrefix("echo*".into())],
        None,
        vec![
            exec_stmt(1, vec![lit("echo"), lit("a")], Some("x"), vec![]),
            exec_stmt(2, vec![lit("echo"), lit("b")], Some("x"), vec![]),
        ],
        lit("ok"),
    );
    let r = runtime::run(&s, &plan(vec![]), &opts(&t.path("st"), true, &rid("r-rb01")));
    assert_eq!(r.code, 3);
    assert_eq!(jout(&r)["error"]["rule"], "rebind");
    // var indefinida
    let s2 = script(vec![], None, vec![], var("fantasma"));
    let r2 = runtime::run(&s2, &plan(vec![]), &opts(&t.path("st"), true, &rid("r-rb02")));
    assert_eq!(r2.code, 3);
    assert_eq!(jout(&r2)["error"]["rule"], "var");
}

// ===== parallel =====

#[test]
fn parallel_map_por_nome_e_nondet() {
    let t = Tmp::new("parallel");
    let s = script(
        vec![Grant::ExecPrefix("echo*".into())],
        None,
        vec![
            par_stmt(
                1,
                vec![
                    ("a", exec_stmt(2, vec![lit("echo"), lit("A")], Some("ra"), vec![])),
                    ("b", exec_stmt(3, vec![lit("echo"), lit("B")], Some("rb"), vec![])),
                ],
                "rs",
            ),
            assert_stmt(4, false, varp("rs", vec![key("a"), key("code")]), CmpOp::Eq, litn(0.0)),
            assert_stmt(5, false, varp("rs", vec![key("b"), key("out")]), CmpOp::Eq, lit("B\n")),
        ],
        var("rs"),
    );
    let r = runtime::run(&s, &plan(vec![]), &opts(&t.path("st"), true, &rid("r-pl01")));
    assert_eq!(r.code, 0, "{}", r.out);
    let j = jout(&r);
    let ret = j["return"].as_object().unwrap();
    assert!(ret.contains_key("a") && ret.contains_key("b"));
    // journal: par start/end do parallel; nondet (ordem de conclusao) no end
    let recs = journal_records(&t.path("st"), &rid("r-pl01"));
    let par = recs.iter().find(|x| x["verb"] == "parallel" && x["phase"] == "end").expect("record parallel end");
    let order = par["nondet"]["order"].as_array().unwrap();
    assert_eq!(order.len(), 2);
    assert!(order.contains(&serde_json::json!("a")) && order.contains(&serde_json::json!("b")));
    assert_eq!(par["result"]["a"]["code"], 0.0);
    // start do parallel presente antes do end (WAL)
    assert!(recs.iter().any(|x| x["verb"] == "parallel" && x["phase"] == "start"));
}

#[test]
fn parallel_branch_ve_ident_externo() {
    let t = Tmp::new("parallel-env");
    let _cwd = chdir(&t);
    let s = script(
        vec![Grant::ExecPrefix("echo*".into()), Grant::WriteGlob("**".into())],
        None,
        vec![
            exec_stmt(1, vec![lit("echo"), lit("Z")], Some("z"), vec![]),
            par_stmt(
                2,
                vec![(
                    "w",
                    write_set(3, lit("br.txt"), varp("z", vec![key("out")]), Some("lw")),
                )],
                "rs",
            ),
        ],
        varp("rs", vec![key("w"), key("mode")]),
    );
    let r = runtime::run(&s, &plan(vec![]), &opts(&t.path("st"), true, &rid("r-pl02")));
    assert_eq!(r.code, 0, "{}", r.out);
    // branch leu $z.out do escopo externo (clone)
    assert_eq!(std::fs::read_to_string("br.txt").unwrap(), "Z\n");
    assert_eq!(jout(&r)["return"], "create");
}

// ===== spill no return =====

#[test]
fn return_grande_vira_spill_com_referencia() {
    let t = Tmp::new("spill-ret");
    let grande = (0..20).map(|i| format!("linha{i}")).collect::<Vec<_>>().join("\n");
    let s = script(vec![], None, vec![], Expr::Literal(Value::Str(grande.clone())));
    let r = runtime::run(&s, &plan(vec![]), &opts(&t.path("st"), true, &rid("r-sp01")));
    assert_eq!(r.code, 0, "{}", r.out);
    let j = jout(&r);
    let sp = j["return"]["spill"].as_str().expect("return com referencia spill");
    assert!(sp.ends_with("return.out"));
    let conteudo = std::fs::read_to_string(sp).unwrap();
    assert!(conteudo.contains("linha19"));
    assert_eq!(j["spill"].as_array().unwrap().len(), 1);
    // valor pequeno: inline, sem spill
    let s2 = script(vec![], None, vec![], lit("pequeno"));
    let r2 = runtime::run(&s2, &plan(vec![]), &opts(&t.path("st"), true, &rid("r-sp02")));
    assert_eq!(jout(&r2)["return"], "pequeno");
    assert_eq!(jout(&r2)["spill"].as_array().unwrap().len(), 0);
}

// ===== resume =====

#[test]
fn resume_from_recarrega_checkpoint_e_continua_seq() {
    let t = Tmp::new("resume");
    let _cwd = chdir(&t);
    let ms = "data.txt".to_string();
    let s = script(
        vec![Grant::ExecPrefix("echo*".into()), Grant::ReadGlob("**".into()), Grant::WriteGlob("**".into())],
        None,
        vec![
            exec_stmt(1, vec![lit("echo"), lit("ok1")], Some("a"), vec![]),
            read_stmt(2, lit(&ms), None, "b", vec![]),
            // passo 3 usa $a.out: prova que o checkpoint do passo 1 foi restaurado
            write_set(3, lit("eco.txt"), varp("a", vec![key("out")]), None),
        ],
        var("b"),
    );
    // run 1: falha no passo 2 (arquivo falta)
    let r1 = runtime::run(&s, &plan(vec![]), &opts(&t.path("st"), true, &rid("r-res01")));
    assert_eq!(r1.code, 2, "{}", r1.out);
    assert_eq!(jout(&r1)["steps"], 2);
    // agente corrige o mundo externo e retoma do passo 2
    std::fs::write("data.txt", "conteudo-corrigido").unwrap();
    let r2 = runtime::resume(&s, &plan(vec![]), 2, &opts(&t.path("st"), true, &rid("r-res01")));
    assert_eq!(r2.code, 0, "{}", r2.out);
    let j = jout(&r2);
    assert_eq!(j["return"], "conteudo-corrigido");
    // $a do passo 1 restaurado do checkpoint (write do passo 3 usou)
    assert_eq!(std::fs::read_to_string("eco.txt").unwrap(), "ok1\n");
    // journal da mesma run continua o seq (nao recomeca em 1)
    let recs = journal_records(&t.path("st"), &rid("r-res01"));
    assert!(recs.len() >= 3, "records: {}", recs.len());
    let seqs: Vec<u64> = recs.iter().map(|x| x["seq"].as_u64().unwrap()).collect();
    assert_eq!(seqs, (1..=seqs.len() as u64).collect::<Vec<u64>>());
    // checkpoint avancou para o passo 3
    let cp: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(t.path("st").join("runs").join(rid("r-res01")).join("checkpoint.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(cp["step"], 3);
    assert_eq!(cp["idents"]["b"], "conteudo-corrigido");
}

// ===== gate =====

#[test]
fn gate_sem_aprovacao_code3_com_plano() {
    let t = Tmp::new("gate");
    let _cwd = chdir(&t);
    let s = script(
        vec![Grant::WriteGlob("**".into())],
        None,
        vec![write_set(1, lit("out/f.txt"), lit("x"), None)],
        lit("done"),
    );
    let gates = vec!["write:out/f".to_string()];
    // sem -y: code 3, rule gate, plano no stdout, nada rolou
    let r = runtime::run(&s, &plan(gates.clone()), &opts(&t.path("st"), false, &rid("r-gt01")));
    assert_eq!(r.code, 3);
    let j = jout(&r);
    assert_eq!(j["error"]["rule"], "gate");
    assert_eq!(j["error"]["fix_hint"], "-y to approve");
    assert!(j.get("plan").is_some(), "stdout deve carregar o plano");
    assert!(!std::path::Path::new("out/f.txt").exists());
    // com -y: roda
    let r2 = runtime::run(&s, &plan(gates), &opts(&t.path("st"), true, &rid("r-gt02")));
    assert_eq!(r2.code, 0, "{}", r2.out);
    assert!(std::path::Path::new("out/f.txt").exists());
}

// ===== http (loopback std-only) =====

#[test]
fn http_get_loopback_json_e_pipe() {
    let t = Tmp::new("http-get");
    let port = serve_once(|mut s| {
        let _req = read_request(&mut s);
        let resp = http_resp(200, r#"{"tag": "v1.2.3", "n": 8}"#);
        let _ = std::io::Write::write_all(&mut s, resp.as_bytes());
    });
    let url = format!("http://127.0.0.1:{port}/releases/latest");
    let s = script(
        vec![Grant::HttpHost("127.0.0.1".into())],
        None,
        vec![
            http_stmt(1, Method::Get, lit(&url), None, Some(Pipe::Path(vec![key("tag")])), "tag", vec![]),
            assert_stmt(2, false, var("tag"), CmpOp::Eq, lit("v1.2.3")),
        ],
        var("tag"),
    );
    let r = runtime::run(&s, &plan(vec![]), &opts(&t.path("st"), true, &rid("r-ht01")));
    assert_eq!(r.code, 0, "{}", r.out);
    assert_eq!(jout(&r)["return"], "v1.2.3");
}

#[test]
fn http_post_body_json_sem_pipe() {
    let t = Tmp::new("http-post");
    let port = serve_once(|mut s| {
        let req = read_request(&mut s);
        let body = req.split("\r\n\r\n").nth(1).unwrap_or("");
        let resp = http_resp(201, &format!(r#"{{"ok": true, "echo": {body}}}"#));
        let _ = std::io::Write::write_all(&mut s, resp.as_bytes());
    });
    let url = format!("http://127.0.0.1:{port}/v1/report");
    let s = script(
        vec![Grant::HttpHost("127.0.0.1".into())],
        None,
        vec![
            http_stmt(
                1,
                Method::Post,
                lit(&url),
                Some(Expr::Literal(mapv(vec![("status", Value::Str("ok".into())), ("build", Value::Str("main-42".into()))]))),
                None,
                "r",
                vec![],
            ),
            assert_stmt(2, false, varp("r", vec![key("status")]), CmpOp::Eq, litn(201.0)),
            assert_stmt(3, false, varp("r", vec![key("json"), key("echo"), key("build")]), CmpOp::Eq, lit("main-42")),
        ],
        varp("r", vec![key("json"), key("ok")]),
    );
    let r = runtime::run(&s, &plan(vec![]), &opts(&t.path("st"), true, &rid("r-ht02")));
    assert_eq!(r.code, 0, "{}", r.out);
    assert_eq!(jout(&r)["return"], true);
}

#[test]
fn http_plain_remoto_code3_sem_rede() {
    let t = Tmp::new("http-plain");
    let s = script(
        vec![Grant::HttpHost("example.com".into())],
        None,
        vec![http_stmt(1, Method::Get, lit("http://example.com/x"), None, None, "r", vec![])],
        var("r"),
    );
    // nenhuma rede: a validacao plain-http precede connect
    let r = runtime::run(&s, &plan(vec![]), &opts(&t.path("st"), true, &rid("r-ht03")));
    assert_eq!(r.code, 3, "{}", r.out);
    assert_eq!(jout(&r)["error"]["rule"], "http");
}

#[test]
fn http_sem_grant_de_host_code3() {
    let t = Tmp::new("http-grant");
    let s = script(
        vec![Grant::HttpHost("api.github.com".into())],
        None,
        vec![http_stmt(1, Method::Get, lit("https://outro.example.com/x"), None, None, "r", vec![])],
        var("r"),
    );
    let r = runtime::run(&s, &plan(vec![]), &opts(&t.path("st"), true, &rid("r-ht04")));
    assert_eq!(r.code, 3);
    assert_eq!(jout(&r)["error"]["rule"], "grant");
}

#[test]
fn http_timeout_budget_code2() {
    let t = Tmp::new("http-timeout");
    let port = serve_once(|mut s| {
        let _req = read_request(&mut s);
        std::thread::sleep(std::time::Duration::from_millis(1500)); // nunca responde
    });
    let url = format!("http://127.0.0.1:{port}/x");
    let s = script(
        vec![Grant::HttpHost("127.0.0.1".into())],
        None,
        vec![http_stmt(1, Method::Get, lit(&url), None, None, "r", vec![Guard::BudgetMs(200)])],
        var("r"),
    );
    let t0 = std::time::Instant::now();
    let r = runtime::run(&s, &plan(vec![]), &opts(&t.path("st"), true, &rid("r-ht05")));
    assert_eq!(r.code, 2, "{}", r.out);
    assert!(t0.elapsed().as_millis() < 1000);
    assert_eq!(jout(&r)["error"]["rule"], "budget");
}

// ===== MapLit (amendo de interface: valores dinâmicos em map literal) =====

#[test]
fn map_lit_return_com_var_resolvida() {
    let t = Tmp::new("maplit");
    let s = script(
        vec![Grant::ExecPrefix("echo*".into())],
        None,
        vec![exec_stmt(1, vec![lit("echo"), lit("v")], Some("x"), vec![])],
        // return {k: $x.out} → stdout return {"k":"v\n"}
        Expr::MapLit(vec![("k".to_string(), varp("x", vec![key("out")]))]),
    );
    let r = runtime::run(&s, &plan(vec![]), &opts(&t.path("st"), true, &rid("r-ml01")));
    assert_eq!(r.code, 0, "{}", r.out);
    let j = jout(&r);
    assert_eq!(j["return"]["k"], "v\n");
    // map vazio e aninhado com literal
    let s2 = script(
        vec![],
        None,
        vec![],
        Expr::MapLit(vec![
            ("a".to_string(), lit("x")),
            ("b".to_string(), Expr::MapLit(vec![("c".to_string(), litn(3.0))])),
        ]),
    );
    let r2 = runtime::run(&s2, &plan(vec![]), &opts(&t.path("st"), true, &rid("r-ml02")));
    assert_eq!(r2.code, 0);
    let j2 = jout(&r2);
    assert_eq!(j2["return"]["a"], "x");
    assert_eq!(j2["return"]["b"]["c"], 3.0);
}

#[test]
fn map_lit_http_body_resolvido() {
    let t = Tmp::new("maplit-http");
    let port = serve_once(|mut s| {
        let req = read_request(&mut s);
        let body = req.split("\r\n\r\n").nth(1).unwrap_or("");
        let resp = http_resp(200, &format!(r#"{{"echo": {body}}}"#));
        let _ = std::io::Write::write_all(&mut s, resp.as_bytes());
    });
    let url = format!("http://127.0.0.1:{port}/x");
    let s = script(
        vec![Grant::HttpHost("127.0.0.1".into()), Grant::ExecPrefix("echo*".into())],
        None,
        vec![
            exec_stmt(1, vec![lit("echo"), lit("main-42")], Some("b"), vec![]),
            // http POST json {build: $b.out} — body serializa o valor RESOLVIDO
            http_stmt(
                2,
                Method::Post,
                lit(&url),
                Some(Expr::MapLit(vec![("build".to_string(), varp("b", vec![key("out")]))])),
                None,
                "r",
                vec![],
            ),
        ],
        varp("r", vec![key("json"), key("echo"), key("build")]),
    );
    let r = runtime::run(&s, &plan(vec![]), &opts(&t.path("st"), true, &rid("r-ml03")));
    assert_eq!(r.code, 0, "{}", r.out);
    assert_eq!(jout(&r)["return"], "main-42\n");
}

// ===== CLI =====

#[test]
fn cli_uso_e_subcomandos_basicos() {
    // sem args / comando invalido / flags invalidas → exit 3 + uso no stderr
    assert_eq!(cli_main(vec![]), 3);
    assert_eq!(cli_main(vec!["nao-existe".into()]), 3);
    assert_eq!(cli_main(vec!["run".into()]), 3);
    assert_eq!(cli_main(vec!["run".into(), "f.e".into(), "--xi".into()]), 3);
    assert_eq!(cli_main(vec!["grammar".into(), "--format".into(), "xml".into()]), 3);
    // verbs: doc viva (exit 0)
    assert_eq!(cli_main(vec!["verbs".into()]), 0);
    // grammar: API congelada do front (stub por enquanto — CLI funciona parcial)
    assert_eq!(cli_main(vec!["grammar".into()]), 0);
    assert_eq!(cli_main(vec!["grammar".into(), "--format".into(), "gbnf".into()]), 0);
    // help
    assert_eq!(cli_main(vec!["--help".into()]), 0);
}

#[test]
fn cli_run_arquivo_inexistente_e_parse_invalido() {
    let t = Tmp::new("cli-run");
    let _cwd = chdir(&t);
    // arquivo inexistente → exit 3
    assert_eq!(cli_main(vec!["run".into(), "/nao/existe.e".into()]), 3);
    // dialeto fechado: verbo inexistente = erro de parse SEMPRE → exit 3 (API congelada do front,
    // seja stub ou real; o CLI trata Err de parse normalmente)
    let t = Tmp::new("cli-parse");
    let f = t.path("s.e");
    std::fs::write(&f, "lang: 1\neffects: [exec:cargo]\nverbo_inexistente foo\nreturn 1\n").unwrap();
    let fs = f.to_string_lossy().to_string();
    assert_eq!(cli_main(vec!["run".into(), fs.clone()]), 3);
    assert_eq!(cli_main(vec!["dry".into(), fs.clone()]), 3);
    assert_eq!(cli_main(vec!["resume".into(), fs, "--from".into(), "2".into()]), 3);
    // resume sem --from → exit 3
    let t2 = Tmp::new("cli-resume-args");
    let f2 = t2.path("s.e");
    std::fs::write(&f2, "return 1\n").unwrap();
    assert_eq!(cli_main(vec!["resume".into(), f2.to_string_lossy().to_string()]), 3);
}

#[test]
fn cli_journal_filtra_e_imprime() {
    // journal no cwd do teste; cleanup no Drop
    let t = Tmp::new("cli-jrnl");
    let _cwd = chdir(&t);
    let jid = rid("jrn1");
    let run_dir = std::path::Path::new(".ergon/runs").join(&jid);
    std::fs::create_dir_all(&run_dir).expect("mkdir runs");
    let mk = |seq: u64, step: usize, verb: &str| {
        serde_json::json!({
            "seq": seq, "step": step, "verb": verb, "effect": format!("{verb}:x"),
            "args_hash": format!("sha256:{verb}"), "attempt": 1, "phase": "end",
            "started_ms": 1u64, "ended_ms": 2u64, "nondet": serde_json::Value::Null,
            "result": serde_json::Value::Null, "spill": serde_json::Value::Null
        })
        .to_string()
    };
    std::fs::write(
        run_dir.join("journal.jsonl"),
        format!("{}\n{}\n{}\n", mk(1, 1, "exec"), mk(2, 2, "read"), mk(3, 2, "exec")),
    )
    .unwrap();
    // todos
    assert_eq!(cli_main(vec!["journal".into(), jid.clone()]), 0);
    // filtro verb=exec
    assert_eq!(
        cli_main(vec!["journal".into(), jid.clone(), "--filter".into(), "verb=exec".into()]),
        0
    );
    // --from step
    assert_eq!(
        cli_main(vec!["journal".into(), jid.clone(), "--from".into(), "2".into()]),
        0
    );
    // run inexistente → exit 3
    assert_eq!(cli_main(vec!["journal".into(), "r-naoexiste".into()]), 3);
    let _ = &t;
    let _ = std::fs::remove_dir_all(run_dir);
}

#[test]
fn micro_schema_formatos() {
    // ok: {code, steps, run, return, spill} — 1 linha
    let t = Tmp::new("schema");
    let s = script(vec![], None, vec![], lit("fim"));
    let r = runtime::run(&s, &plan(vec![]), &opts(&t.path("st"), true, &rid("r-msch")));
    assert_eq!(r.out.lines().count(), 1, "micro-schema em 1 linha");
    let j = jout(&r);
    for k in ["code", "steps", "run", "return", "spill"] {
        assert!(j.get(k).is_some(), "campo {k} ausente: {}", r.out);
    }
    // falha: {code, steps, run, error, spill}
    let s2 = script(vec![], None, vec![assert_stmt(1, false, lit("x"), CmpOp::Eq, lit("y"))], lit("fim"));
    let r2 = runtime::run(&s2, &plan(vec![]), &opts(&t.path("st"), true, &rid("r-msc2")));
    let j2 = jout(&r2);
    for k in ["code", "steps", "run", "error", "spill"] {
        assert!(j2.get(k).is_some(), "campo {k} ausente: {}", r2.out);
    }
    assert_eq!(j2["error"]["line"], 1);
}

// ===== hardening SEC (§23) =====

#[test]
fn sec001_exec_lista_vazia_sem_panic() {
    let t = Tmp::new("sec001");
    // $xs resolve para lista vazia → argv vazio pós-expansão → code 2, nunca panic
    let s = script(
        vec![Grant::ExecAny],
        None,
        vec![exec_stmt(1, vec![Expr::Literal(Value::List(vec![]))], Some("r"), vec![])],
        lit("ok"),
    );
    let r = runtime::run(&s, &plan(vec![]), &opts(&t.path("st"), true, &rid("s001")));
    assert_eq!(r.code, 2, "{}", r.out);
    let j = jout(&r);
    assert_eq!(j["error"]["rule"], "exec");
    assert!(j["error"]["expected"].as_str().unwrap().contains("1+ elementos"));
}

#[test]
fn sec003_path_sujo_nunca_casa_grant() {
    let t = Tmp::new("sec003");
    let _cwd = chdir(&t);
    // glob_match rejeita path sujo: `..` não escapa do grant (SEC-003)
    let _ = ();
    let s = script(
        vec![Grant::WriteGlob("dist/**".into()), Grant::ReadGlob("src/**".into())],
        None,
        vec![
            write_set(1, lit("dist/../fora.txt"), lit("escape"), None),
        ],
        lit("done"),
    );
    let r = runtime::run(&s, &plan(vec![]), &opts(&t.path("st"), true, &rid("s003")));
    assert_eq!(r.code, 3, "{}", r.out);
    assert_eq!(jout(&r)["error"]["rule"], "grant");
    assert!(!std::path::Path::new("fora.txt").exists(), "nada pode rolar fora do grant");
    // read idem: path sujo nunca casa grant (mesmo **)
    let s2 = script(
        vec![Grant::ReadGlob("**".into())],
        None,
        vec![read_stmt(1, lit("/etc/passwd"), None, "v", vec![])],
        var("v"),
    );
    let r2 = runtime::run(&s2, &plan(vec![]), &opts(&t.path("st"), true, &rid("s003b")));
    assert_eq!(r2.code, 3);
    assert_eq!(jout(&r2)["error"]["rule"], "grant");
}

#[cfg(unix)]
#[test]
fn sec004_symlink_no_componente_final_bloqueado() {
    let t = Tmp::new("sec004");
    let _cwd = chdir(&t);
    std::fs::write("alvo.txt", "conteudo\n").unwrap();
    std::os::unix::fs::symlink("alvo.txt", "link.txt").unwrap();
    // write via symlink → O_NOFOLLOW recusa (SEC-004)
    let s = script(
        vec![Grant::WriteGlob("**".into())],
        None,
        vec![write_set(1, lit("link.txt"), lit("hijack"), None)],
        lit("done"),
    );
    let r = runtime::run(&s, &plan(vec![]), &opts(&t.path("st"), true, &rid("s004")));
    assert_eq!(r.code, 2, "{}", r.out);
    assert_eq!(jout(&r)["error"]["rule"], "write");
    assert_eq!(std::fs::read_to_string("alvo.txt").unwrap(), "conteudo\n");
    // read via symlink pós-DELTA-3: grants confinem o ALVO RESOLVIDO —
    // alvo resolvido DENTRO do grant → permite (code 0, arquivo intacto);
    // alvo resolvido FORA do cwd/grant → code 3 rule grant
    let s2 = script(
        vec![Grant::ReadGlob("**".into())],
        None,
        vec![read_stmt(1, lit("link.txt"), None, "v", vec![])],
        var("v"),
    );
    let r2 = runtime::run(&s2, &plan(vec![]), &opts(&t.path("st"), true, &rid("s004b")));
    assert_eq!(r2.code, 0, "{}", r2.out);
    assert_eq!(std::fs::read_to_string("alvo.txt").unwrap(), "conteudo\n");
    std::fs::write("../fora-sec004.txt", "segredo\n").unwrap();
    std::os::unix::fs::symlink("../fora-sec004.txt", "link2.txt").unwrap();
    let s3 = script(
        vec![Grant::ReadGlob("**".into())],
        None,
        vec![read_stmt(1, lit("link2.txt"), None, "v", vec![])],
        var("v"),
    );
    let r3 = runtime::run(&s3, &plan(vec![]), &opts(&t.path("st"), true, &rid("s004c")));
    assert_eq!(r3.code, 3, "{}", r3.out);
    assert_eq!(jout(&r3)["error"]["rule"], "grant");
    let _ = std::fs::remove_file("../fora-sec004.txt");
}

#[test]
fn sec006_loopback_estrito_e_ips_bloqueados() {
    let t = Tmp::new("sec006");
    let mk = |url: &str, host: &str| {
        script(
            vec![Grant::HttpHost(host.into())],
            None,
            vec![http_stmt(1, Method::Get, lit(url), None, None, "r", vec![])],
            var("r"),
        )
    };
    // bypass por prefixo morto: 127.0.0.1.evil.com não é host exato
    let r = runtime::run(&mk("http://127.0.0.1.evil.com/x", "127.0.0.1.evil.com"), &plan(vec![]), &opts(&t.path("st"), true, &rid("s006a")));
    assert_eq!(r.code, 3, "{}", r.out);
    assert_eq!(jout(&r)["error"]["rule"], "http");
    // cloud metadata 169.254.169.254 bloqueado no IP final (resolve offline, bloqueia antes de conectar)
    let r2 = runtime::run(&mk("https://169.254.169.254/latest/meta-data", "169.254.169.254"), &plan(vec![]), &opts(&t.path("st"), true, &rid("s006b")));
    assert_eq!(r2.code, 3, "{}", r2.out);
    assert!(jout(&r2)["error"]["got"].as_str().unwrap().contains("169.254"));
    // 0.0.0.0/8 bloqueado
    let r3 = runtime::run(&mk("https://0.0.0.1/x", "0.0.0.1"), &plan(vec![]), &opts(&t.path("st"), true, &rid("s006c")));
    assert_eq!(r3.code, 3);
    // plain-http com host loopback exato REAL continua funcionando
    // (localhost resolve ::1 primeiro no Linux — server escuta no mesmo addr)
    let l6 = std::net::TcpListener::bind("[::1]:0").expect("bind ::1");
    let port6 = l6.local_addr().expect("addr6").port();
    std::thread::spawn(move || {
        if let Ok((mut s, _)) = l6.accept() {
            let _req = read_request(&mut s);
            let _ = std::io::Write::write_all(&mut s, http_resp(200, r#"{"ok":1}"#).as_bytes());
        }
    });
    let port = port6;
    let s4 = script(
        vec![Grant::HttpHost("localhost".into())],
        None,
        vec![http_stmt(1, Method::Get, lit(&format!("http://localhost:{port}/x")), None, None, "r", vec![])],
        varp("r", vec![key("status")]),
    );
    let r4 = runtime::run(&s4, &plan(vec![]), &opts(&t.path("st"), true, &rid("s006d")));
    assert_eq!(r4.code, 0, "{}", r4.out);
    assert_eq!(jout(&r4)["return"], 200.0);
}

#[test]
fn sec010_url_com_controle_rejeitada() {
    let t = Tmp::new("sec010");
    // espaço no path → rejeitado ANTES de montar request (porta 1: nada escuta)
    let s = script(
        vec![Grant::HttpHost("127.0.0.1".into())],
        None,
        vec![http_stmt(1, Method::Get, lit("http://127.0.0.1:1/a b"), None, None, "r", vec![])],
        var("r"),
    );
    let r = runtime::run(&s, &plan(vec![]), &opts(&t.path("st"), true, &rid("s010a")));
    assert_eq!(r.code, 2, "{}", r.out);
    let j = jout(&r);
    assert_eq!(j["error"]["rule"], "http");
    assert!(j["error"]["expected"].as_str().unwrap().contains("path/query"));
    // CR idem (request-line íntegra)
    let s2 = script(
        vec![Grant::HttpHost("127.0.0.1".into())],
        None,
        vec![http_stmt(1, Method::Get, lit("http://127.0.0.1:1/a\r\nX-Inject: 1"), None, None, "r", vec![])],
        var("r"),
    );
    let r2 = runtime::run(&s2, &plan(vec![]), &opts(&t.path("st"), true, &rid("s010b")));
    assert_eq!(r2.code, 2);
    assert_eq!(jout(&r2)["error"]["rule"], "http");
}

#[test]
fn sec007_run_id_validado_e_estado_exclusivo() {
    // validador ^r-[0-9a-f]{12}$ (SEC-007)
    assert!(ergon::journal::valid_run_id(&rid("x")));
    assert!(ergon::journal::valid_run_id("r-0123456789ab"));
    assert!(!ergon::journal::valid_run_id("r-0123456789a")); // 11 hex
    assert!(!ergon::journal::valid_run_id("r-ABCDEF012345")); // maiúsculas
    assert!(!ergon::journal::valid_run_id("../../etc"));
    assert!(!ergon::journal::valid_run_id("r-0123456789ab/.."));
    assert!(!ergon::journal::valid_run_id(""));
    // CLI journal rejeita id inválido antes de qualquer join
    assert_eq!(cli_main(vec!["journal".into(), "../../x".into()]), 3);
    assert_eq!(cli_main(vec!["journal".into(), "r-xyz".into()]), 3);
    assert_eq!(cli_main(vec!["journal".into(), "r-0123456789AB".into()]), 3);
    // run com run_id inválido via API → journal recusa (code 3 rule journal), sem efeito
    let t = Tmp::new("sec007");
    let _cwd = chdir(&t);
    let _ = ();
    let s = script(
        vec![Grant::WriteGlob("**".into())],
        None,
        vec![write_set(1, lit("s.txt"), lit("x"), None)],
        lit("done"),
    );
    let r = runtime::run(&s, &plan(vec![]), &opts(&t.path("st"), true, "r-curto"));
    assert_eq!(r.code, 3, "{}", r.out);
    assert_eq!(jout(&r)["error"]["rule"], "journal");
    assert!(!std::path::Path::new("s.txt").exists(), "sem journal não rola efeito");
}

#[test]
fn sec008_caps_de_memoria() {
    let t = Tmp::new("sec008");
    let _cwd = chdir(&t);
    // read > 8 MB → code 2 com a medida no got
    std::fs::write("big.bin", vec![b'x'; 8 * 1024 * 1024 + 1]).unwrap();
    let s = script(
        vec![Grant::ReadGlob("**".into())],
        None,
        vec![read_stmt(1, lit("big.bin"), None, "v", vec![])],
        var("v"),
    );
    let r = runtime::run(&s, &plan(vec![]), &opts(&t.path("st"), true, &rid("s008a")));
    assert_eq!(r.code, 2, "{}", r.out);
    let j = jout(&r);
    assert_eq!(j["error"]["rule"], "read");
    assert!(j["error"]["got"].as_str().unwrap().contains("bytes"));
    // body > 2 MB → rejeitado ANTES de conectar (porta 1)
    let fat = Value::Str("y".repeat(2 * 1024 * 1024 + 1));
    let s2 = script(
        vec![Grant::HttpHost("127.0.0.1".into())],
        None,
        vec![http_stmt(1, Method::Post, lit("http://127.0.0.1:1/x"), Some(Expr::Literal(fat)), None, "r", vec![])],
        var("r"),
    );
    let r2 = runtime::run(&s2, &plan(vec![]), &opts(&t.path("st"), true, &rid("s008b")));
    assert_eq!(r2.code, 2, "{}", r2.out);
    let j2 = jout(&r2);
    assert_eq!(j2["error"]["rule"], "http");
    assert!(j2["error"]["expected"].as_str().unwrap().contains("body"));
    // resposta > 2 MB → capturada com cap
    let port = serve_once(|mut s| {
        let _req = read_request(&mut s);
        let body = "z".repeat(2 * 1024 * 1024 + 16);
        let _ = std::io::Write::write_all(&mut s, http_resp(200, &body).as_bytes());
    });
    let s3 = script(
        vec![Grant::HttpHost("127.0.0.1".into())],
        None,
        vec![http_stmt(1, Method::Get, lit(&format!("http://127.0.0.1:{port}/x")), None, None, "r", vec![])],
        var("r"),
    );
    let r3 = runtime::run(&s3, &plan(vec![]), &opts(&t.path("st"), true, &rid("s008c")));
    assert_eq!(r3.code, 2, "{}", r3.out);
    assert!(jout(&r3)["error"]["expected"].as_str().unwrap().contains("resposta"));
    // captura exec out > 8 MB → kill + code 2 com a medida
    let s4 = script(
        vec![Grant::ExecPrefix("sh*".into())],
        None,
        vec![exec_stmt(1, vec![lit("sh"), lit("-c"), lit("yes 0123456789 | head -c 9000000")], Some("r"), vec![Guard::BudgetMs(10_000)])],
        varp("r", vec![key("code")]),
    );
    let r4 = runtime::run(&s4, &plan(vec![]), &opts(&t.path("st"), true, &rid("s008d")));
    assert_eq!(r4.code, 2, "{}", r4.out);
    let j4 = jout(&r4);
    assert_eq!(j4["error"]["rule"], "exec");
    assert!(j4["error"]["expected"].as_str().unwrap().contains("8 MB"));
}

// ===== v0.2: pipes explícitos (Pipe::Json, pipes encadeados) =====

#[test]
fn v02_read_lista_pipe_json_length() {
    let t = Tmp::new("v02-lista");
    let _cwd = chdir(&t);
    std::fs::write("lista.json", "[3, 1, 4, 1, 5]").unwrap();
    // exemplo 11 do SPEC: read lista.json | . | length → 5 itens
    let s = script(
        vec![Grant::ReadGlob("lista.json".into())],
        None,
        vec![read_stmt_pipes(1, lit("lista.json"), vec![Pipe::Json, Pipe::Length], "n", vec![])],
        var("n"),
    );
    let r = runtime::run(&s, &plan(vec![]), &opts(&t.path("st"), true, &rid("v02a")));
    assert_eq!(r.code, 0, "{}", r.out);
    assert_eq!(jout(&r)["return"], 5.0);
}

#[test]
fn v02_read_texto_plano_length_sem_coercao() {
    let t = Tmp::new("v02-chars");
    let _cwd = chdir(&t);
    std::fs::write("x.txt", "abcdef").unwrap();
    // | length sobre string = caracteres SEMPRE (sem coerção JSON)
    let s = script(
        vec![Grant::ReadGlob("x.txt".into())],
        None,
        vec![read_stmt(1, lit("x.txt"), Some(Pipe::Length), "n", vec![])],
        var("n"),
    );
    let r = runtime::run(&s, &plan(vec![]), &opts(&t.path("st"), true, &rid("v02b")));
    assert_eq!(r.code, 0, "{}", r.out);
    assert_eq!(jout(&r)["return"], 6.0);
}

#[test]
fn v02_read_nao_json_pipe_ponto_erro() {
    let t = Tmp::new("v02-naojson");
    let _cwd = chdir(&t);
    std::fs::write("x.txt", "texto puro sem json").unwrap();
    // "| ." = parse JSON EXPLÍCITO: texto não-JSON → code 2 rule read
    let s = script(
        vec![Grant::ReadGlob("x.txt".into())],
        None,
        vec![read_stmt(1, lit("x.txt"), Some(Pipe::Json), "v", vec![])],
        var("v"),
    );
    let r = runtime::run(&s, &plan(vec![]), &opts(&t.path("st"), true, &rid("v02c")));
    assert_eq!(r.code, 2, "{}", r.out);
    let j = jout(&r);
    assert_eq!(j["error"]["rule"], "read");
    assert!(j["error"]["fix_hint"].as_str().unwrap().contains("conteúdo não é JSON"));
}

#[test]
fn v02_expr_piped_aninhado_2_pipes() {
    let t = Tmp::new("v02-expr");
    let _cwd = chdir(&t);
    std::fs::write("lista.json", "[3, 1, 4, 1, 5]").unwrap();
    // $l | . | length via Expr::Piped aninhado (expr com pipe* = Piped em Piped)
    let piped = Expr::Piped {
        src: Box::new(Expr::Piped { src: Box::new(var("l")), pipe: Pipe::Json }),
        pipe: Pipe::Length,
    };
    let s = script(
        vec![Grant::ReadGlob("lista.json".into())],
        None,
        vec![read_stmt(1, lit("lista.json"), None, "l", vec![])],
        piped,
    );
    let r = runtime::run(&s, &plan(vec![]), &opts(&t.path("st"), true, &rid("v02d")));
    assert_eq!(r.code, 0, "{}", r.out);
    assert_eq!(jout(&r)["return"], 5.0);
    // compat: | .a sobre string mantém coerção implícita
    std::fs::write("obj.json", r#"{"a": {"b": 42}}"#).unwrap();
    let s2 = script(
        vec![Grant::ReadGlob("obj.json".into())],
        None,
        vec![read_stmt(1, lit("obj.json"), Some(Pipe::Path(vec![key("a"), key("b")])), "v", vec![])],
        var("v"),
    );
    let r2 = runtime::run(&s2, &plan(vec![]), &opts(&t.path("st"), true, &rid("v02e")));
    assert_eq!(r2.code, 0, "{}", r2.out);
    assert_eq!(jout(&r2)["return"], 42.0);
}

#[test]
fn v02_http_pipes_encadeados_sobre_body() {
    let t = Tmp::new("v02-http");
    let port = serve_once(|mut s| {
        let _req = read_request(&mut s);
        let _ = std::io::Write::write_all(&mut s, http_resp(200, r#"{"tag": "v2.0", "n": 3}"#).as_bytes());
    });
    let url = format!("http://127.0.0.1:{port}/x");
    let s = script(
        vec![Grant::HttpHost("127.0.0.1".into())],
        None,
        vec![
            // http GET ... | . | .tag → parse explícito do body + navegação
            read_stmt_pipes_http(1, &url, vec![Pipe::Json, Pipe::Path(vec![key("tag")])], "tag"),
            assert_stmt(2, false, var("tag"), CmpOp::Eq, lit("v2.0")),
        ],
        var("tag"),
    );
    let r = runtime::run(&s, &plan(vec![]), &opts(&t.path("st"), true, &rid("v02f")));
    assert_eq!(r.code, 0, "{}", r.out);
    assert_eq!(jout(&r)["return"], "v2.0");
}

/// http com pipes encadeados (v0.2)
fn read_stmt_pipes_http(line: usize, url: &str, pipes: Vec<Pipe>, bind: &str) -> Stmt {
    Stmt {
        line,
        kind: StmtKind::Http {
            method: Method::Get,
            url: lit(url),
            body: None,
            pipes,
            guards: vec![],
            bind: Some(bind.to_string()),
        },
    }
}
