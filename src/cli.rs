//! BACK: CLI — SPEC §8, CONTRACTS 19. Uso no stderr em exit 3; state .ergon/ no cwd.

use crate::types::{Plan, RunOpts, Script};

const USAGE: &str = "\
uso: ergon <comando> [args]
  run <file> [-y]                    executa (gate interativo no plano; -y aprova)
  batch                              executa array JSON de passos via stdin em paralelo (zero DSL)
  dry <file>                         plano JSON sem executar
  resume <file> --from N [-y]        re-executa do passo N (journal/checkpoint da última run)
  journal <run-id> [--filter verb=X] [--from N]   registros JSONL da run
  grammar [--format ebnf|gbnf]       gramática embutida
  verbs                              doc viva dos 6 verbos + catálogo de erros
exit: 0 ok · 1 assert · 2 verbo · 3 parse/grant/conflito/gate";

const VERBS_DOC: &str = "\
ergon v0.1 — 6 verbos (SPEC §4)

exec SLOT+ [@retry N|@budget DUR|@when expr] [-> ident]
  efeito exec:<argv0>; grant exec:<prefix>* | exec:*
  argv de string|number|list (sem word-splitting; nunca shell string)
  retorno {out, err, code, ms}; code!=0 NÃO aborta (assert decide)
  out/err truncados 15 linhas e 2KB; restante em spill
  falhas → code 2: spawn impossível (argv0) ou budget
read PATH [| .a.b | length] -> ident
  efeito read:<path>; texto UTF-8; bind obrigatório
  pipe sobre string = coerção JSON (falha → code 2, fix_hint \"conteúdo não é JSON\")
  length: string=chars · list=elems · map=keys · null=0
write PATH = expr | PATH += expr | PATH replace ANCORa with NOVA
  efeito write:<path>; TOCTOU: grant re-checado no uso
  retorno {path, bytes, mode}; âncora exata única: 0 ou >=2 ocorrências → code 2
http METHOD URL [json expr] [| .a] -> ident
  efeito http:<host>; https implícito; http:// SOMENTE loopback (senão code 3)
  retorno {status, json, ms}; timeout 30s (@budget sobrepõe); body application/json
assert [not] expr OP expr
  zero efeitos; ops: == != < <= > >= contains like (like=glob, nunca regex)
  falha → code 1, aborta, journal registra
parallel [ nome: stmt ... ] -> ident
  retorno map por branch; conflito de escrita entre branches → code 3
  ordem de conclusão gravada como nondet; merge por nome determinístico

guards: @retry N (0-3; backoff 250ms·2^(n-1)) · @budget DUR (s|m|h) · @when expr (skip registrado)
exit: 0 ok · 1 assert falhou · 2 verbo falhou (code!=0, IO, http, budget) · 3 parse/grant/conflito/gate
erro (fixo): {line, rule, expected, got, blocked_effect, fix_hint}
rule: parse|grant|conflict|rebind|var|gate|assert|exec|read|write|http|budget|journal";

fn usage_exit3() -> i32 {
    eprintln!("{USAGE}");
    3
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// SEC-007 (§23.7): run_id = "r-" + 12 hex de RandomState (entropy do SO)
fn gen_run_id() -> String {
    use std::collections::hash_map::RandomState;
    use std::hash::{BuildHasher, Hasher};
    let mut h = RandomState::new().build_hasher();
    h.write(&now_ms().to_le_bytes());
    h.write(&std::process::id().to_le_bytes());
    format!("r-{:012x}", h.finish() & 0xffff_ffff_ffff)
}

/// SEC-007: run_id exclusivo — create_dir exclusivo, colisão regenera
fn reserve_run_dir(state: &std::path::Path) -> Result<String, std::io::Error> {
    let runs = state.join("runs");
    std::fs::create_dir_all(&runs)?;
    for _ in 0..16 {
        let id = gen_run_id();
        match std::fs::create_dir(runs.join(&id)) {
            Ok(()) => return Ok(id),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(std::io::Error::new(std::io::ErrorKind::AlreadyExists, "run_id colisões esgotadas"))
}

fn state_dir() -> std::path::PathBuf {
    std::path::PathBuf::from(".ergon")
}

/// SEC-008 (§23.3): script ≤ 1 MB
const CAP_SCRIPT: usize = 1024 * 1024;

fn read_script(path: &str) -> Result<String, String> {
    let f = std::fs::File::open(path).map_err(|e| format!("leitura de {path}: {e}"))?;
    let mut buf = String::new();
    use std::io::Read as _;
    let n = f
        .take(CAP_SCRIPT as u64 + 1)
        .read_to_string(&mut buf)
        .map_err(|e| format!("leitura de {path}: {e}"))?;
    if n > CAP_SCRIPT {
        return Err(format!("script > 1 MB ({n} bytes)"));
    }
    Ok(buf)
}

fn fail_json(code: i32, ej: &crate::types::ErrJson) -> String {
    serde_json::json!({ "code": code, "steps": 0, "run": "", "error": ej, "spill": [] }).to_string()
}

/// gate interativo: com gates no plano e sem -y, pergunta no stdin (y aprova)
fn prompt_gates(gates: &[String]) -> bool {
    use std::io::IsTerminal as _;
    // sem TTY (agente/pipe/CI) nunca bloquear: gate nega, exige -y
    if gates.is_empty() || !std::io::stdin().is_terminal() {
        return false;
    }
    eprintln!("plano exige aprovação: {}", gates.join(", "));
    eprint!("aprovar? [y/N] ");
    use std::io::Write as _;
    let _ = std::io::stderr().flush();
    let mut line = String::new();
    if std::io::stdin().read_line(&mut line).is_err() {
        return false;
    }
    line.trim() == "y" || line.trim() == "Y"
}

fn last_run_id() -> Option<String> {
    let p = state_dir().join("last_run.txt");
    let txt = std::fs::read_to_string(p).ok()?;
    let id = txt.trim().to_string();
    // SEC-007: run_id do arquivo validado antes de qualquer join
    if crate::journal::valid_run_id(&id) {
        Some(id)
    } else {
        None
    }
}

fn save_last_run(id: &str) {
    let dir = state_dir();
    if std::fs::create_dir_all(&dir).is_ok() {
        let _ = std::fs::write(dir.join("last_run.txt"), id);
    }
}

pub fn cli_main(args: Vec<String>) -> i32 {
    let Some(cmd) = args.first().map(|s| s.as_str()) else {
        return usage_exit3();
    };
    let rest = &args[1..];
    match cmd {
        "run" => cli_run(rest),
        "dry" => cli_dry(rest),
        "resume" => cli_resume(rest),
        "journal" => cli_journal(rest),
        "batch" => cli_batch(),
        "mcp" => cli_mcp(),
        "grammar" => cli_grammar(rest),
        "verbs" => {
            println!("{VERBS_DOC}");
            0
        }
        "help" | "--help" | "-h" => {
            println!("{USAGE}");
            0
        }
        _ => usage_exit3(),
    }
}

fn parse_flags(rest: &[String], allow_y: bool, need_from: bool) -> Result<(Option<String>, bool, Option<usize>), i32> {
    let mut file: Option<String> = None;
    let mut y = false;
    let mut from: Option<usize> = None;
    let mut i = 0;
    while i < rest.len() {
        let a = &rest[i];
        if a == "-y" {
            if !allow_y {
                return Err(usage_exit3());
            }
            y = true;
        } else if a == "--from" {
            let Some(v) = rest.get(i + 1) else {
                return Err(usage_exit3());
            };
            match v.parse::<usize>() {
                Ok(n) if n >= 1 => from = Some(n),
                _ => {
                    eprintln!("--from exige inteiro >= 1");
                    return Err(usage_exit3());
                }
            }
            i += 1;
        } else if a.starts_with('-') {
            return Err(usage_exit3());
        } else if file.is_none() {
            file = Some(a.clone());
        } else {
            return Err(usage_exit3());
        }
        i += 1;
    }
    if file.is_none() || (need_from && from.is_none()) {
        return Err(usage_exit3());
    }
    Ok((file, y, from))
}

/// E17: Cache validated `Plan` JSON by `sha256(script)` under `.ergon/plans/`.
fn analyze_cached(src: &str, script: &crate::types::Script) -> Plan {
    let key = crate::journal::sha256_hex(src.as_bytes());
    let dir = state_dir().join("plans");
    let path = dir.join(format!("{key}.json"));
    if let Ok(raw) = std::fs::read_to_string(&path) {
        if let Ok(p) = serde_json::from_str::<Plan>(&raw) {
            return p;
        }
    }
    let plan = crate::analyze(script);
    if plan.errors.is_empty() {
        if std::fs::create_dir_all(&dir).is_ok() {
            if let Ok(js) = serde_json::to_string(&plan) {
                let _ = std::fs::write(&path, js);
            }
        }
    }
    plan
}

fn cli_run(rest: &[String]) -> i32 {
    let Ok((Some(file), mut y, _)) = parse_flags(rest, true, false) else {
        return usage_exit3();
    };
    let src = match read_script(&file) {
        Ok(s) => s,
        Err(e) => {
            let ej = crate::verbs::err(0, "parse", "arquivo legível", e, "all", "confira o caminho do script");
            println!("{}", fail_json(3, &ej));
            eprintln!("ergon: run {file}: arquivo ilegível");
            return 3;
        }
    };
    let script = match crate::parse(&src) {
        Ok(s) => s,
        Err(ej) => {
            // front ainda stub: CLI trata Err de parse normalmente (funciona parcial)
            println!("{}", fail_json(3, &ej));
            return 3;
        }
    };
    let plan = analyze_cached(&src, &script);
    if y || prompt_gates(&plan.gates) {
        y = true;
    }
    // SEC-007: run_id 12-hex aleatório + run dir exclusivo
    let run_id = match reserve_run_dir(&state_dir()) {
        Ok(id) => id,
        Err(e) => {
            let ej = crate::verbs::err(0, "journal", "state dir gravável", e.to_string(), "all", "verifique .ergon/");
            println!("{}", fail_json(3, &ej));
            return 3;
        }
    };
    let opts = RunOpts {
        approve: y,
        from_step: None,
        run_id: run_id.clone(),
        state_dir: state_dir(),
    };
    let r = crate::runtime::run(&script, &plan, &opts);
    save_last_run(&run_id);
    println!("{}", r.out);
    r.code
}

fn cli_dry(rest: &[String]) -> i32 {
    let Ok((Some(file), _, _)) = parse_flags(rest, false, false) else {
        return usage_exit3();
    };
    let src = match read_script(&file) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("ergon: dry {file}: {e}");
            return 3;
        }
    };
    let script = match crate::parse(&src) {
        Ok(s) => s,
        Err(ej) => {
            println!("{}", serde_json::json!({ "code": 3, "errors": [ej] }).to_string());
            return 3;
        }
    };
    let plan = analyze_cached(&src, &script);
    dry_out(&plan)
}

fn dry_out(plan: &Plan) -> i32 {
    // CONTRACTS 18: exit 0 se plan.errors vazio; senão exit 3 com "errors" no topo
    if plan.errors.is_empty() {
        println!("{}", serde_json::json!({ "plan": plan }).to_string());
        0
    } else {
        println!(
            "{}",
            serde_json::json!({ "plan": plan, "errors": plan.errors, "code": 3 }).to_string()
        );
        3
    }
}

fn cli_resume(rest: &[String]) -> i32 {
    let Ok((Some(file), mut y, Some(from))) = parse_flags(rest, true, true) else {
        return usage_exit3();
    };
    let src = match read_script(&file) {
        Ok(s) => s,
        Err(e) => {
            let ej = crate::verbs::err(0, "parse", "arquivo legível", e, "all", "confira o caminho do script");
            println!("{}", fail_json(3, &ej));
            return 3;
        }
    };
    let script: Script = match crate::parse(&src) {
        Ok(s) => s,
        Err(ej) => {
            println!("{}", fail_json(3, &ej));
            return 3;
        }
    };
    let plan = crate::analyze(&script);
    if y || prompt_gates(&plan.gates) {
        y = true;
    }
    // continua a run mais recente (journal da mesma run_id continua o seq — CONTRACTS 16)
    // SEC-007: run_id de arquivo validado; sem last_run → reserva dir novo exclusivo
    let run_id = match last_run_id() {
        Some(id) if state_dir().join("runs").join(&id).exists() => id,
        _ => match reserve_run_dir(&state_dir()) {
            Ok(id) => id,
            Err(e) => {
                let ej = crate::verbs::err(0, "journal", "state dir gravável", e.to_string(), "all", "verifique .ergon/");
                println!("{}", fail_json(3, &ej));
                return 3;
            }
        },
    };
    let opts = RunOpts {
        approve: y,
        from_step: Some(from),
        run_id: run_id.clone(),
        state_dir: state_dir(),
    };
    let r = crate::runtime::resume(&script, &plan, from, &opts);
    save_last_run(&run_id);
    println!("{}", r.out);
    r.code
}

fn cli_journal(rest: &[String]) -> i32 {
    let Some(id) = rest.first().map(|s| s.as_str()) else {
        return usage_exit3();
    };
    if id.starts_with('-') {
        return usage_exit3();
    }
    // SEC-007: run_id validado (^r-[0-9a-f]{12}$) antes de QUALQUER join
    if !crate::journal::valid_run_id(id) {
        eprintln!("run-id inválido: {id} (esperado r-<12 hex>)");
        return 3;
    }
    let mut filter_verb: Option<String> = None;
    let mut only_failed = false;
    let mut from: usize = 0;
    let mut i = 1;
    while i < rest.len() {
        let a = &rest[i];
        if a == "--failed" {
            only_failed = true;
        } else if let Some(v) = a.strip_prefix("--filter") {
            // --filter verb=X ou --filter=verb=X
            let arg = v.strip_prefix('=').map(|x| x.to_string()).or_else(|| rest.get(i + 1).cloned());
            match arg {
                Some(spec) => {
                    if let Some(verb) = spec.strip_prefix("verb=") {
                        filter_verb = Some(verb.to_string());
                    } else {
                        eprintln!("filtro suportado: verb=X");
                        return usage_exit3();
                    }
                }
                None => return usage_exit3(),
            }
            if !v.starts_with('=') {
                i += 1;
            }
        } else if a == "--from" {
            match rest.get(i + 1).and_then(|v| v.parse::<usize>().ok()) {
                Some(n) if n >= 1 => from = n,
                _ => {
                    eprintln!("--from exige inteiro >= 1");
                    return usage_exit3();
                }
            }
            i += 1;
        } else if a.starts_with('-') {
            return usage_exit3();
        } else {
            return usage_exit3();
        }
        i += 1;
    }
    let path = state_dir().join("runs").join(id).join("journal.jsonl");
    let txt = match std::fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("ergon: journal {id}: {e}");
            return 3;
        }
    };
    for l in txt.lines() {
        if l.is_empty() {
            continue;
        }
        let Ok(rec) = serde_json::from_str::<crate::types::JournalRecord>(l) else {
            continue; // linha parcial de crash anterior: ignora no replay
        };
        if let Some(v) = &filter_verb {
            if &rec.verb != v {
                continue;
            }
        }
        if rec.step < from {
            continue;
        }
        if only_failed {
            let v: serde_json::Value = serde_json::from_str(&rec.result.to_json()).unwrap_or(serde_json::Value::Null);
            let code_fail = v.get("code").and_then(|x| x.as_i64()).map_or(false, |c| c != 0);
            let http_fail = v.get("status").and_then(|x| x.as_i64()).map_or(false, |s| s >= 400);
            let has_err = v.get("err").map_or(false, |x| !x.is_null() && x.as_str() != Some(""));
            if !code_fail && !http_fail && !has_err {
                continue;
            }
        }
        println!("{l}");
    }
    0
}

/// E46: Minimal stdio MCP server (JSON-RPC 2.0) exposing a single `run(script)` tool.
fn cli_mcp() -> i32 {
    use std::io::{BufRead, Write};
    let stdin = std::io::stdin();
    let stdout = std::io::stdout();
    let mut out = stdout.lock();
    for line in stdin.lock().lines() {
        let Ok(line) = line else { break };
        if line.trim().is_empty() {
            continue;
        }
        let Ok(req) = serde_json::from_str::<serde_json::Value>(&line) else {
            continue;
        };
        let id = req.get("id").cloned();
        let method = req.get("method").and_then(|m| m.as_str()).unwrap_or("");
        let resp = match method {
            "initialize" => Some(serde_json::json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": {
                    "protocolVersion": "2024-11-05",
                    "capabilities": { "tools": {} },
                    "serverInfo": { "name": "ergon", "version": env!("CARGO_PKG_VERSION") }
                }
            })),
            "notifications/initialized" => None,
            "tools/list" => Some(serde_json::json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": {
                    "tools": [{
                        "name": "run",
                        "description": "Execute a closed, capability-gated ergon action script (1 line = 1 effect, WAL journal, typed return). Call `ergon verbs` / `ergon grammar` for contract.",
                        "inputSchema": {
                            "type": "object",
                            "properties": {
                                "script": { "type": "string", "description": "Full ergon script with lang: 1 and effects: [...]" },
                                "dry": { "type": "boolean", "description": "If true, validate and return plan JSON without side-effects" }
                            },
                            "required": ["script"]
                        }
                    }]
                }
            })),
            "tools/call" => {
                let name = req.pointer("/params/name").and_then(|v| v.as_str()).unwrap_or("");
                if name != "run" {
                    Some(serde_json::json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "error": { "code": -32602, "message": format!("unknown tool: {name}") }
                    }))
                } else {
                    let src = req.pointer("/params/arguments/script").and_then(|v| v.as_str()).unwrap_or("");
                    let is_dry = req.pointer("/params/arguments/dry").and_then(|v| v.as_bool()).unwrap_or(false);
                    let (text, is_err) = match crate::parse(src) {
                        Err(ej) => (fail_json(3, &ej), true),
                        Ok(script) => {
                            let plan = crate::analyze(&script);
                            if !plan.errors.is_empty() {
                                (serde_json::to_string(&plan).unwrap_or_else(|_| "{}".into()), true)
                            } else if is_dry {
                                (serde_json::to_string(&plan).unwrap_or_else(|_| "{}".into()), false)
                            } else {
                                match reserve_run_dir(&state_dir()) {
                                    Err(e) => {
                                        let ej = crate::verbs::err(0, "journal", "state dir gravável", e.to_string(), "all", "verifique .ergon/");
                                        (fail_json(3, &ej), true)
                                    }
                                    Ok(run_id) => {
                                        let opts = RunOpts { approve: true, from_step: None, run_id: run_id.clone(), state_dir: state_dir() };
                                        let r = crate::runtime::run(&script, &plan, &opts);
                                        save_last_run(&run_id);
                                        (r.out, r.code != 0)
                                    }
                                }
                            }
                        }
                    };
                    Some(serde_json::json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": {
                            "content": [{ "type": "text", "text": text }],
                            "isError": is_err
                        }
                    }))
                }
            }
            _ => id.as_ref().map(|_| serde_json::json!({
                "jsonrpc": "2.0",
                "id": id,
                "error": { "code": -32601, "message": format!("method not found: {method}") }
            })),
        };
        if let Some(r) = resp {
            if let Ok(s) = serde_json::to_string(&r) {
                let _ = writeln!(out, "{s}");
                let _ = out.flush();
            }
        }
    }
    0
}

/// Zero-DSL parallel batch runner: reads JSON from stdin:
///   [{"id":"a","cmd":["rg","-n","foo","src"]}, {"id":"b","read":"Cargo.toml","lines":"1-20"}]
/// or {"cwd":"/repo","steps":[...]}.
fn cli_batch() -> i32 {
    use std::io::Read as _;
    let mut raw = String::new();
    if let Err(e) = std::io::stdin().lock().read_to_string(&mut raw) {
        eprintln!("{}", serde_json::json!({ "ok": false, "err": format!("stdin: {e}") }));
        return 3;
    }
    let val: serde_json::Value = match serde_json::from_str(&raw) {
        Ok(v) => v,
        Err(e) => {
            println!("{}", serde_json::json!({ "ok": false, "err": format!("invalid json: {e}") }));
            return 3;
        }
    };
    let (default_cwd, steps) = match &val {
        serde_json::Value::Array(arr) => (None, arr.clone()),
        serde_json::Value::Object(obj) => {
            let cwd = obj.get("cwd").and_then(|v| v.as_str()).map(String::from);
            let arr = obj.get("steps").and_then(|v| v.as_array()).cloned().unwrap_or_default();
            (cwd, arr)
        }
        _ => {
            println!("{}", serde_json::json!({ "ok": false, "err": "expected JSON array or {cwd?, steps:[...]}" }));
            return 3;
        }
    };
    let trunc = |s: &str| -> (String, bool) {
        let lines: Vec<&str> = s.lines().collect();
        let mut out = if lines.len() > 40 { lines[..40].join("\n") } else { s.trim_end().to_string() };
        let mut tr = lines.len() > 40;
        if out.len() > 3000 {
            let mut i = 3000;
            while i > 0 && !out.is_char_boundary(i) { i -= 1; }
            out.truncate(i);
            tr = true;
        }
        (out, tr)
    };
    let results: Vec<serde_json::Value> = std::thread::scope(|scope| {
        let mut handles = Vec::with_capacity(steps.len());
        for (idx, step) in steps.iter().enumerate() {
            let dcwd = default_cwd.clone();
            handles.push(scope.spawn(move || {
                let id = step.get("id").and_then(|v| v.as_str()).map(String::from).unwrap_or_else(|| idx.to_string());
                let cwd = step.get("cwd").and_then(|v| v.as_str()).map(String::from).or(dcwd);
                if let Some(path_s) = step.get("read").and_then(|v| v.as_str()) {
                    let p = match &cwd {
                        Some(c) => std::path::Path::new(c).join(path_s),
                        None => std::path::PathBuf::from(path_s),
                    };
                    match std::fs::read_to_string(&p) {
                        Ok(content) => {
                            let sliced = if let Some(lr) = step.get("lines").and_then(|v| v.as_str()) {
                                if let Some((a_s, b_s)) = lr.split_once('-') {
                                    let a = a_s.trim().parse::<usize>().unwrap_or(1).max(1);
                                    let b = b_s.trim().parse::<usize>().unwrap_or(usize::MAX);
                                    content.lines().enumerate()
                                        .filter(|(i, _)| i + 1 >= a && i + 1 <= b)
                                        .map(|(i, l)| format!("{}:{}", i + 1, l))
                                        .collect::<Vec<_>>().join("\n")
                                } else { content }
                            } else { content };
                            let (out, tr) = trunc(&sliced);
                            serde_json::json!({ "id": id, "ok": true, "out": out, "truncated": tr })
                        }
                        Err(e) => serde_json::json!({ "id": id, "ok": false, "err": e.to_string() }),
                    }
                } else if let Some(cmd_arr) = step.get("cmd").and_then(|v| v.as_array()) {
                    let argv: Vec<String> = cmd_arr.iter().filter_map(|v| v.as_str().map(String::from)).collect();
                    if argv.is_empty() {
                        return serde_json::json!({ "id": id, "ok": false, "err": "empty cmd" });
                    }
                    let mut c = std::process::Command::new(&argv[0]);
                    if argv.len() > 1 { c.args(&argv[1..]); }
                    if let Some(d) = &cwd { c.current_dir(d); }
                    c.stdin(std::process::Stdio::null());
                    match c.output() {
                        Ok(o) => {
                            let code = o.status.code().unwrap_or(-1);
                            let (out, tr) = trunc(&String::from_utf8_lossy(&o.stdout));
                            let err = String::from_utf8_lossy(&o.stderr).trim().to_string();
                            if err.is_empty() {
                                serde_json::json!({ "id": id, "ok": code == 0, "code": code, "out": out, "truncated": tr })
                            } else {
                                let (er, _) = trunc(&err);
                                serde_json::json!({ "id": id, "ok": code == 0, "code": code, "out": out, "err": er, "truncated": tr })
                            }
                        }
                        Err(e) => serde_json::json!({ "id": id, "ok": false, "err": e.to_string() }),
                    }
                } else {
                    serde_json::json!({ "id": id, "ok": false, "err": "step must have 'cmd' (array) or 'read' (string)" })
                }
            }));
        }
        handles.into_iter().map(|h| h.join().unwrap_or_else(|_| serde_json::json!({"ok":false,"err":"panic"}))).collect()
    });
    println!("{}", serde_json::json!({ "ok": true, "results": results }));
    0
}

fn cli_grammar(rest: &[String]) -> i32 {
    let mut fmt = String::from("ebnf");
    let mut i = 0;
    while i < rest.len() {
        let a = &rest[i];
        if let Some(v) = a.strip_prefix("--format") {
            let f = v.strip_prefix('=').map(|x| x.to_string()).or_else(|| rest.get(i + 1).cloned());
            match f {
                Some(x) => {
                    fmt = x;
                    if !v.starts_with('=') {
                        i += 1;
                    }
                }
                None => return usage_exit3(),
            }
        } else {
            return usage_exit3();
        }
        i += 1;
    }
    match fmt.as_str() {
        "ebnf" => {
            println!("{}", crate::grammar_ebnf());
            0
        }
        "gbnf" => {
            println!("{}", crate::grammar_gbnf());
            0
        }
        other => {
            eprintln!("formato inválido: {other} (use ebnf|gbnf)");
            3
        }
    }
}
