//! BACK: implementacao dos verbos de efeito — SPEC §4, CONTRACTS 9-13.
//! Verbo = funcao pura Value→Value; escopo/eval/grants ficam no runtime.

use crate::types::{ErrJson, Method, Pipe, Value};
use std::io::{Read, Write};
use std::net::TcpStream;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// Falha de verbo com codigo de saida explicito (3 grant/uso, 2 acao, 1 assert).
#[derive(Debug, Clone)]
pub struct VFail {
    pub code: i32,
    pub ej: ErrJson,
}

pub fn err(
    line: usize,
    rule: impl std::fmt::Display,
    expected: impl std::fmt::Display,
    got: impl std::fmt::Display,
    blocked: impl std::fmt::Display,
    hint: impl std::fmt::Display,
) -> ErrJson {
    ErrJson {
        line,
        rule: rule.to_string(),
        expected: expected.to_string(),
        got: got.to_string(),
        blocked_effect: blocked.to_string(),
        fix_hint: hint.to_string(),
    }
}

fn vfail(code: i32, ej: ErrJson) -> VFail {
    VFail { code, ej }
}

/// num → string humana (30.0 → "30", 1.5 → "1.5") para argv e conteudo.
pub fn fmt_num(n: f64) -> String {
    if n.fract() == 0.0 && n.abs() < 9.0e15 {
        format!("{}", n as i64)
    } else {
        n.to_string()
    }
}

/// valor → texto de conteudo (write)
pub fn value_to_text(v: &Value) -> String {
    match v {
        Value::Str(s) => s.clone(),
        Value::Num(n) => fmt_num(*n),
        Value::Bool(b) => if *b { "true" } else { "false" }.to_string(),
        Value::Null => "null".to_string(),
        _ => v.to_json(),
    }
}

// ===== exec (CONTRACTS 9) =====
pub struct ExecRet {
    /// valor inline (out/err truncados)
    pub value: Value,
    /// spills (nome, conteudo completo)
    pub spills: Vec<(String, String)>,
}

pub fn exec(line: usize, argv: &[Value], budget_ms: Option<u64>, spill_base: &str) -> Result<ExecRet, VFail> {
    if argv.is_empty() {
        return Err(vfail(2, err(line, "exec", "argv com 1+ elementos", "argv vazio", "exec:", "declare ao menos o programa")));
    }
    // coercao argv: string | number | list<string|number> (SPEC §3)
    let mut args: Vec<String> = Vec::with_capacity(argv.len());
    for v in argv {
        match v {
            Value::Str(s) => args.push(s.clone()),
            Value::Num(n) => args.push(fmt_num(*n)),
            Value::List(items) => {
                for it in items {
                    match it {
                        Value::Str(s) => args.push(s.clone()),
                        Value::Num(n) => args.push(fmt_num(*n)),
                        other => {
                            return Err(vfail(2, err(line, "exec", "string|number em argv", format!("{} em lista", other.type_name()), "exec:", "extraia com | .path")))
                        }
                    }
                }
            }
            other => {
                return Err(vfail(2, err(line, "exec", "string|number|list em argv", other.type_name(), "exec:", "extraia com | .path")))
            }
        }
    }
    // SEC-001: argv vazio pós-expansão de lista → code 2 (nunca indexar sem guarda)
    if args.is_empty() {
        return Err(vfail(2, err(line, "exec", "argv com 1+ elementos após expansão de lista", "lista vazia", "exec:", "verifique a fonte da lista (| .path) antes de expandir")));
    }
    let argv0 = args[0].clone();
    let effect = format!("exec:{argv0}");
    let t0 = Instant::now();
    let mut cmd = Command::new(&args[0]);
    cmd.args(&args[1..]).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = cmd.spawn().map_err(|e| {
        vfail(2, err(line, "exec", format!("spawn de {argv0}"), e.to_string(), &effect, "confira argv[0] (caminho absoluto ou no PATH)"))
    })?;
    // leitores em threads com cap 8MB (SEC-008); cap estourado → kill no poll
    let capped = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let mut so = child.stdout.take();
    let mut se = child.stderr.take();
    let ho = {
        let capped = capped.clone();
        std::thread::spawn(move || read_pipe_cap(&mut so, &capped))
    };
    let he = {
        let capped = capped.clone();
        std::thread::spawn(move || read_pipe_cap(&mut se, &capped))
    };
    // poll try_wait 10ms; kill no deadline
    let deadline = budget_ms.map(|b| t0 + Duration::from_millis(b));
    let code: i32;
    let mut nap_us = 100u64; // backoff 100µs→10ms: exec curto não paga 10ms fixos
    loop {
        if let Some(dl) = deadline {
            if Instant::now() >= dl {
                let _ = child.kill();
                let _ = child.wait();
                return Err(vfail(2, err(line, "budget", "exec dentro do orçamento", format!("excedido ({:?} de {:?})", t0.elapsed(), budget_ms.map(Duration::from_millis).unwrap_or_default()), &effect, "aumente @budget ou verifique travamento do processo")));
            }
        }
        if capped.load(std::sync::atomic::Ordering::SeqCst) {
            // captura > 8MB (SEC-008): mata para não travar o poll
            let _ = child.kill();
            let _ = child.wait();
            return Err(vfail(2, err(line, "exec", "captura ≤ 8 MB", "out/err excederam 8 MB", &effect, "reduza a saída do processo (filtre com | .path)")));
        }
        match child.try_wait() {
            Ok(Some(st)) => {
                code = st.code().unwrap_or(-1);
                break;
            }
            Ok(None) => {
                std::thread::sleep(Duration::from_micros(nap_us));
                nap_us = (nap_us * 2).min(10_000);
            }
            Err(e) => {
                return Err(vfail(2, err(line, "exec", "processo monitorado", e.to_string(), &effect, "reaplique com @retry")))
            }
        }
    }
    let out = ho.join().unwrap_or_default();
    let errtxt = he.join().unwrap_or_default();
    if out.len() > CAP_EXEC as usize || errtxt.len() > CAP_EXEC as usize {
        return Err(vfail(2, err(line, "exec", "captura ≤ 8 MB", format!("out {} B / err {} B", out.len(), errtxt.len()), &effect, "reduza a saída do processo (filtre com | .path)")));
    }
    let ms = t0.elapsed().as_millis() as u64;
    // trunc 15 linhas E 2KB SOMENTE se oversize; restante em spill (SPEC §4)
    let mut spills = Vec::new();
    let out_inline = if crate::spill::oversize(&out) {
        spills.push((format!("{spill_base}.out"), out.clone()));
        crate::spill::inline(&out)
    } else {
        out
    };
    let err_inline = if crate::spill::oversize(&errtxt) {
        spills.push((format!("{spill_base}.err"), errtxt.clone()));
        crate::spill::inline(&errtxt)
    } else {
        errtxt
    };
    let mut m = std::collections::BTreeMap::new();
    m.insert("out".to_string(), Value::Str(out_inline));
    m.insert("err".to_string(), Value::Str(err_inline));
    m.insert("code".to_string(), Value::Num(code as f64));
    m.insert("ms".to_string(), Value::Num(ms as f64));
    Ok(ExecRet { value: Value::Map(m), spills })
}

/// caps anti-DoS (CONTRACTS §23.3)
pub const CAP_READ: u64 = 8 * 1024 * 1024; // read de arquivo
pub const CAP_EXEC: u64 = 8 * 1024 * 1024; // captura out/err do exec
pub const CAP_HTTP_RESP: u64 = 2 * 1024 * 1024; // resposta http
pub const CAP_HTTP_BODY: usize = 2 * 1024 * 1024; // body http

fn read_pipe_cap<R: Read>(p: &mut Option<R>, capped: &std::sync::atomic::AtomicBool) -> String {
    match p {
        Some(h) => {
            let mut buf = Vec::new();
            let mut t = h.take(CAP_EXEC + 1);
            let _ = t.read_to_end(&mut buf);
            if buf.len() as u64 > CAP_EXEC {
                capped.store(true, std::sync::atomic::Ordering::SeqCst);
            }
            String::from_utf8_lossy(&buf).into_owned()
        }
        None => String::new(),
    }
}

/// abre leitura com O_NOFOLLOW no componente final (SEC-004, CONTRACTS §23.1)
fn open_read_nofollow(path: &str) -> std::io::Result<std::fs::File> {
    let mut oo = std::fs::OpenOptions::new();
    oo.read(true);
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::OpenOptionsExt;
        oo.custom_flags(0x20000); // O_NOFOLLOW
    }
    oo.open(path)
}

/// abre escrita com O_NOFOLLOW no componente final (SEC-004); create_new na 1ª escrita (SEC-007)
fn open_write_nofollow(path: &str, create: bool, create_new: bool, truncate: bool, append: bool) -> std::io::Result<std::fs::File> {
    let mut oo = std::fs::OpenOptions::new();
    oo.write(true).create(create).create_new(create_new).truncate(truncate).append(append);
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::OpenOptionsExt;
        oo.custom_flags(0x20000); // O_NOFOLLOW
    }
    oo.open(path)
}

// ===== read (CONTRACTS 12) =====
/// DELTA-3: path canônico relativo ao cwd (resolve symlinks de TODOS os componentes).
/// current_dir() POR CHAMADA (sem cache): processos podem chdir entre verbos.
fn canon_rel(canon: &std::path::Path) -> String {
    let cwd = std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."));
    match canon.strip_prefix(&cwd) {
        Ok(rel) => rel.to_string_lossy().into_owned(),
        Err(_) => canon.to_string_lossy().into_owned(), // fora do cwd → nunca casa grant relativo
    }
}

/// DELTA-3: grant re-verificado no path RESOLVIDO antes de abrir (symlink de qualquer nível)
fn canon_grant_ok(line: usize, verb: &str, path: &str, canon: &std::path::Path, grants: &[String], effect: &str) -> Result<String, VFail> {
    let rel = canon_rel(canon);
    if !grants.iter().any(|g| crate::types::glob_match(g, &rel)) {
        return Err(vfail(3, err(line, "grant", format!("{verb}:{path} dentro do grant"), format!("path resolvido: {rel} (symlink?)"), effect, "declare o path real em effects ou remova o symlink")));
    }
    Ok(canon.to_string_lossy().into_owned())
}

/// v0.2: aplicação de UM pipe (SPEC §2 notes). Left-to-right; valor atual entra.
/// Json: parse explícito ("| .") — exige string; erro se não for JSON.
/// Path: navegação; mantém coerção JSON implícita quando o valor é string (compat §D26).
/// Length: sem coerção (string=chars sempre, list=itens, map=chaves, null=0).
pub fn apply_pipe(line: usize, v: Value, pipe: &Pipe, rule: &str, effect: &str) -> Result<Value, VFail> {
    match pipe {
        Pipe::Json => match v {
            Value::Str(s) => Value::from_json(&s).map_err(|_| {
                vfail(2, err(line, rule, "JSON válido", "conteúdo não é JSON", effect, "conteúdo não é JSON"))
            }),
            other => Err(vfail(2, err(line, rule, "string para | .", other.type_name(), effect, "| . exige string; use | .a para navegar"))),
        },
        Pipe::Path(segs) => match v {
            Value::Str(s) => {
                let j = Value::from_json(&s).map_err(|_| {
                    vfail(2, err(line, rule, "JSON válido", "conteúdo não é JSON", effect, "conteúdo não é JSON"))
                })?;
                Ok(nav(j, segs))
            }
            other => Ok(nav(other, segs)),
        },
        Pipe::Length => Ok(length_value(line, &v, effect)),
    }
}

pub fn read(line: usize, path: &str, pipes: &[Pipe], grants: &[String]) -> Result<Value, VFail> {
    let effect = format!("read:{path}");
    let canon = std::fs::canonicalize(path)
        .map_err(|e| vfail(2, err(line, "read", path, e.to_string(), &effect, "confira o caminho do arquivo")))?;
    let cpath = canon_grant_ok(line, "read", path, &canon, grants, &effect)?;
    let f = open_read_nofollow(&cpath)
        .map_err(|e| vfail(2, err(line, "read", path, e.to_string(), &effect, "confira o caminho do arquivo")))?;
    // SEC-008: read ≤ 8 MB
    let mut buf = Vec::new();
    let n = {
        let mut t = f.take(CAP_READ + 1);
        t.read_to_end(&mut buf)
            .map_err(|e| vfail(2, err(line, "read", path, e.to_string(), &effect, "confira o caminho do arquivo")))? as u64
    };
    let _ = n;
    if buf.len() as u64 > CAP_READ {
        return Err(vfail(2, err(line, "read", "≤ 8 MB", format!("{} bytes", buf.len()), &effect, "leia por partes ou filtre com | .path")));
    }
    let s = String::from_utf8(buf).map_err(|_| {
        vfail(2, err(line, "read", "texto UTF-8", "binário", &effect, "v0: somente texto UTF-8"))
    })?;
    // v0.2: pipes aplicados da esquerda para a direita sobre o conteúdo (string inicial)
    let mut v = Value::Str(s);
    for p in pipes {
        v = apply_pipe(line, v, p, "read", &effect)?;
    }
    Ok(v)
}

/// pipe length: string=chars, list=elems, map=keys, null=0
pub fn length_value(line: usize, v: &Value, effect: &str) -> Value {
    match v {
        Value::Str(s) => Value::Num(s.chars().count() as f64),
        Value::List(xs) => Value::Num(xs.len() as f64),
        Value::Map(m) => Value::Num(m.len() as f64),
        Value::Null => Value::Num(0.0),
        other => {
            // nao pânico: valor sem length definida → 0 + registro no tipo
            let _ = (line, other, effect);
            Value::Num(0.0)
        }
    }
}

/// navegacao jq-like: ausencia → Null; nunca pânico
pub fn nav(mut v: Value, segs: &[crate::types::PathSeg]) -> Value {
    use crate::types::PathSeg;
    let mut i = 0;
    while i < segs.len() {
        match (&segs[i], &v) {
            (PathSeg::Key(k), Value::Map(m)) => match m.get(k) {
                Some(x) => v = x.clone(),
                None => return Value::Null,
            },
            (PathSeg::Index(n), Value::List(xs)) => match xs.get(*n) {
                Some(x) => v = x.clone(),
                None => return Value::Null,
            },
            (PathSeg::Wild, Value::List(xs)) => {
                // [] projeta o restante do path sobre cada elemento
                let rest = &segs[i + 1..];
                return Value::List(xs.iter().map(|x| nav(x.clone(), rest)).collect());
            }
            _ => return Value::Null,
        }
        i += 1;
    }
    v
}

// ===== write (CONTRACTS 10) =====
pub enum WVal {
    Set(String),
    Append(String),
    Replace { anchor: String, with: String },
}

pub fn write(line: usize, path: &str, op: &WVal, grants: &[String]) -> Result<Value, VFail> {
    let effect = format!("write:{path}");
    // parent dirs: agente escreve dist/VERSION sem cerimônia (mkdir -p semântico)
    if let Some(parent) = std::path::Path::new(path).parent() {
        if !parent.as_os_str().is_empty() {
            if let Err(e) = std::fs::create_dir_all(parent) {
                return Err(vfail(2, err(line, "write", parent.to_string_lossy(), e.to_string(), &effect, "confira caminho/permissão")));
            }
        }
    }
    // DELTA-3: resolve parent (symlink de qualquer nível) + filename; grant no path real
    let cpath = {
        let p = std::path::Path::new(path);
        let parent = p.parent().filter(|x| !x.as_os_str().is_empty()).unwrap_or_else(|| std::path::Path::new("."));
        let canon = std::fs::canonicalize(parent)
            .map_err(|e| vfail(2, err(line, "write", path, e.to_string(), &effect, "confira caminho/permissão")))?;
        canon_grant_ok(line, "write", path, &canon.join(p.file_name().unwrap_or_default()), grants, &effect)?
    };
    let path = cpath.as_str(); // abre sempre pelo path resolvido
    let (bytes, mode) = match op {
        WVal::Set(c) => {
            let existia = std::path::Path::new(path).exists();
            let mut f = open_write_nofollow(path, true, false, true, false)
                .map_err(|e| vfail(2, err(line, "write", path, e.to_string(), &effect, "confira caminho/permissão")))?;
            use std::io::Write as _;
            f.write_all(c.as_bytes())
                .and_then(|_| f.flush())
                .map_err(|e| vfail(2, err(line, "write", path, e.to_string(), &effect, "confira caminho/permissão")))?;
            (c.len(), if existia { "replace" } else { "create" })
        }
        WVal::Append(c) => {
            use std::io::Write as _;
            let mut f = open_write_nofollow(path, true, false, false, true)
                .map_err(|e| vfail(2, err(line, "write", path, e.to_string(), &effect, "confira caminho/permissão")))?;
            f.write_all(c.as_bytes())
                .and_then(|_| f.flush())
                .map_err(|e| vfail(2, err(line, "write", path, e.to_string(), &effect, "confira caminho/permissão")))?;
            let total = f.metadata().map(|m| m.len()).unwrap_or(0) as usize;
            (total, "append")
        }
        WVal::Replace { anchor, with } => {
            // lê via O_NOFOLLOW (SEC-004)
            let mut f = open_read_nofollow(path)
                .map_err(|e| vfail(2, err(line, "write", path, e.to_string(), &effect, "confira caminho/permissão")))?;
            let mut cur = String::new();
            f.read_to_string(&mut cur)
                .map_err(|e| vfail(2, err(line, "write", path, e.to_string(), &effect, "confira caminho/permissão")))?;
            let n = cur.matches(anchor).count();
            if n != 1 {
                return Err(vfail(2, err(line, "write", "exatamente 1 ocorrência da âncora", format!("{n} ocorrências"), &effect, "âncora exata única; ajuste o trecho ou use write = expr")));
            }
            let novo = cur.replacen(anchor, with, 1);
            let mut f = open_write_nofollow(path, false, false, true, false)
                .map_err(|e| vfail(2, err(line, "write", path, e.to_string(), &effect, "confira caminho/permissão")))?;
            f.write_all(novo.as_bytes())
                .and_then(|_| f.flush())
                .map_err(|e| vfail(2, err(line, "write", path, e.to_string(), &effect, "confira caminho/permissão")))?;
            (novo.len(), "edit")
        }
    };
    let mut m = std::collections::BTreeMap::new();
    m.insert("path".to_string(), Value::Str(path.to_string()));
    m.insert("bytes".to_string(), Value::Num(bytes as f64));
    m.insert("mode".to_string(), Value::Str(mode.to_string()));
    Ok(Value::Map(m))
}

// ===== http (CONTRACTS 11) =====
use std::sync::{Arc, OnceLock};

fn tls_config() -> Result<Arc<rustls::ClientConfig>, String> {
    static CFG: OnceLock<Result<Arc<rustls::ClientConfig>, String>> = OnceLock::new();
    CFG.get_or_init(|| {
        // RootCertStore: Extend<TrustAnchor> (rustls 0.23.49)
        let mut roots = rustls::RootCertStore::empty();
        roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        rustls::ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .map_err(|e| format!("rustls versions: {e}"))
            .map(|b| b.with_root_certificates(roots).with_no_client_auth())
            .map(|c| Arc::new(c))
    })
    .clone()
}

pub fn http(line: usize, method: Method, url: &str, body: Option<&Value>, budget_ms: u64, pipes: &[Pipe]) -> Result<Value, VFail> {
    let mname = method_name(method);
    let (https, host, port, pathq) = parse_url(line, url)?;
    let effect = format!("http:{host}");
    // SEC-010: path/query e host sem espaço/CR/LF/controle antes de montar a request
    check_url_clean(line, &host, &pathq, &effect)?;
    let budget = Duration::from_millis(budget_ms.max(1));
    let t0 = Instant::now();
    // SEC-008: body ≤ 2 MB — validado ANTES de conectar
    let body_json = match body {
        Some(b) => {
            let js = b.to_json();
            if js.len() > CAP_HTTP_BODY {
                return Err(vfail(2, err(line, "http", "body ≤ 2 MB", format!("{} bytes", js.len()), &effect, "reduza o body do POST")));
            }
            Some(js)
        }
        None => None,
    };
    // resolve + connect (deadline = budget do verbo)
    let addr_txt = format!("{host}:{port}");
    let addr = addr_txt
        .to_socket_addrs()
        .map_err(|e| vfail(2, err(line, "http", &host, e.to_string(), &effect, "confira o host")))?
        .next()
        .ok_or_else(|| vfail(2, err(line, "http", &host, "endereço não resolvido", &effect, "confira o host")))?;
    // SEC-006: política no IP FINAL resolvido — sem bypass por prefixo/DNS
    ip_policy(line, addr.ip(), https, &host, &effect)?;
    let mut sock = TcpStream::connect_timeout(&addr, budget).map_err(|e| {
        if e.kind() == std::io::ErrorKind::TimedOut {
            vfail(2, err(line, "budget", "conexão dentro do orçamento", format!("timeout conectando {host}:{port}"), &effect, "aumente @budget ou confira o host"))
        } else {
            vfail(2, err(line, "http", "conexão estabelecida", format!("rede/recusada em {host}:{port}: {e}"), &effect, "confira host/porta e se o servidor está no ar"))
        }
    })?;
    let rest = budget.saturating_sub(t0.elapsed());
    let _ = sock.set_read_timeout(Some(rest));
    let _ = sock.set_write_timeout(Some(rest));
    // request HTTP/1.1
    let mut req = format!("{mname} {pathq} HTTP/1.1\r\nHost: {host}\r\nUser-Agent: ergon/0.1\r\nAccept: application/json\r\nConnection: close\r\n");
    if let Some(js) = body_json {
        req.push_str("Content-Type: application/json\r\n");
        req.push_str(&format!("Content-Length: {}\r\n", js.len()));
        req.push_str("\r\n");
        req.push_str(&js);
    } else {
        req.push_str("\r\n");
    }
    let resp = if https {
        let server = server_name(line, &host, &effect)?;
        let cfg = tls_config()
            .map_err(|e| vfail(2, err(line, "http", "config TLS", e, &effect, "ambiente TLS indisponível")))?;
        let conn = rustls::ClientConnection::new(cfg, server)
            .map_err(|e| vfail(2, err(line, "http", "handshake TLS", e.to_string(), &effect, "confira o host/servidor")))?;
        let mut tls = rustls::StreamOwned::new(conn, sock);
        tls.conn
            .complete_io(&mut tls.sock)
            .map_err(|e| vfail(2, err(line, "http", "handshake TLS", e.to_string(), &effect, "confira o host/servidor")))?;
        tls.write_all(req.as_bytes())
            .and_then(|_| tls.flush())
            .map_err(|e| vfail(2, err(line, "http", "envio", e.to_string(), &effect, "reaplique com @retry")))?;
        let mut buf = Vec::new();
        {
            // SEC-008: resposta ≤ 2 MB
            let mut t = (&mut tls).take(CAP_HTTP_RESP + 1);
            match t.read_to_end(&mut buf) {
                Ok(_) => buf,
                Err(e) if is_timeout(&e) => {
                    return Err(vfail(2, err(line, "budget", "resposta dentro do orçamento", format!("timeout lendo {host}"), &effect, "aumente @budget")))
                }
                Err(e) => return Err(vfail(2, err(line, "http", "resposta", e.to_string(), &effect, "reaplique com @retry"))),
            }
        }
    } else {
        sock.write_all(req.as_bytes())
            .and_then(|_| sock.flush())
            .map_err(|e| vfail(2, err(line, "http", "envio", e.to_string(), &effect, "reaplique com @retry")))?;
        let mut buf = Vec::new();
        {
            // SEC-008: resposta ≤ 2 MB
            let mut t = (&mut sock).take(CAP_HTTP_RESP + 1);
            match t.read_to_end(&mut buf) {
                Ok(_) => buf,
                Err(e) if is_timeout(&e) => {
                    return Err(vfail(2, err(line, "budget", "resposta dentro do orçamento", format!("timeout lendo {host}"), &effect, "aumente @budget")))
                }
                Err(e) => return Err(vfail(2, err(line, "http", "resposta", e.to_string(), &effect, "reaplique com @retry"))),
            }
        }
    };
    if resp.len() as u64 > CAP_HTTP_RESP {
        return Err(vfail(2, err(line, "http", "resposta ≤ 2 MB", format!("{} bytes capturados", resp.len()), &effect, "reduza a resposta do servidor")));
    }
    let ms = t0.elapsed().as_millis() as u64;
    let (status, body_txt) = parse_resp(line, &resp, &effect, method)?;
    // v0.2: pipes aplicam-se sobre o BODY cru (string) da esquerda para a direita;
    // sem pipes → wrapper {status, json, ms} (json = Value|Null)
    if !pipes.is_empty() {
        let mut v = Value::Str(body_txt);
        for p in pipes {
            v = apply_pipe(line, v, p, "http", &effect)?;
        }
        return Ok(v);
    }
    let json = Value::from_json(&body_txt).unwrap_or(Value::Null);
    let mut m = std::collections::BTreeMap::new();
    m.insert("status".to_string(), Value::Num(status as f64));
    m.insert("json".to_string(), json);
    m.insert("ms".to_string(), Value::Num(ms as f64));
    Ok(Value::Map(m))
}

fn is_timeout(e: &std::io::Error) -> bool {
    matches!(
        e.kind(),
        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
    )
}

fn method_name(m: Method) -> &'static str {
    match m {
        Method::Get => "GET",
        Method::Post => "POST",
        Method::Put => "PUT",
        Method::Patch => "PATCH",
        Method::Delete => "DELETE",
        Method::Head => "HEAD",
    }
}

fn server_name(line: usize, host: &str, effect: &str) -> Result<rustls::pki_types::ServerName<'static>, VFail> {
    use rustls::pki_types::ServerName;
    // TryFrom<String> cobre DNS e IP (pki_types 1.16)
    ServerName::try_from(host.to_string())
        .map_err(|e| vfail(2, err(line, "http", "ServerName DNS/IP", e.to_string(), effect, "confira o host")))
}

/// URL → (https?, host, port, path+query). https implicito; http:// só loopback (code 3).
fn parse_url(line: usize, url: &str) -> Result<(bool, String, u16, String), VFail> {
    let (https, rest) = if let Some(r) = url.strip_prefix("https://") {
        (true, r)
    } else if let Some(r) = url.strip_prefix("http://") {
        (false, r)
    } else {
        (true, url)
    };
    let (hostport, pathq) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, "/"),
    };
    let (raw_host, port) = split_host_port(hostport);
    let host = raw_host.trim_start_matches('[').trim_end_matches(']').to_string();
    if !https && !is_loopback(&host) {
        return Err(vfail(3, err(line, "http", "https (plain-http somente em loopback)", url.to_string(), &format!("http:{host}"), "use https:// ou loopback (127.0.0.1, localhost, ::1)")));
    }
    let default_port: u16 = if https { 443 } else { 80 };
    Ok((https, host, port.unwrap_or(default_port), pathq.to_string()))
}

fn split_host_port(s: &str) -> (&str, Option<u16>) {
    if s.starts_with('[') {
        // ipv6 [::1]:8123
        if let Some(i) = s.find(']') {
            let h = &s[..=i];
            let rest = &s[i + 1..];
            if let Some(p) = rest.strip_prefix(':') {
                return (h, p.parse::<u16>().ok());
            }
            return (h, None);
        }
        return (s, None);
    }
    match s.rsplit_once(':') {
        Some((h, p)) => (h, p.parse::<u16>().ok()),
        None => (s, None),
    }
}

/// SEC-006: loopback = host EXATO {127.0.0.1, localhost, ::1} (sem prefixo)
fn is_loopback(host: &str) -> bool {
    host == "localhost" || host == "127.0.0.1" || host == "::1"
}

/// SEC-006: política no IP FINAL resolvido — bloqueia metadata/link-local/ unspecified e re-checa loopback p/ plain-http
fn ip_policy(line: usize, ip: std::net::IpAddr, https: bool, host: &str, effect: &str) -> Result<(), VFail> {
    let (block, why) = match ip {
        std::net::IpAddr::V4(v4) => {
            let o = v4.octets();
            if o[0] == 169 && o[1] == 254 {
                (true, "169.254.0.0/16 (cloud metadata) bloqueado")
            } else if o[0] == 0 {
                (true, "0.0.0.0/8 bloqueado")
            } else {
                (false, "")
            }
        }
        std::net::IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                let o = v4.octets();
                if o[0] == 169 && o[1] == 254 {
                    (true, "::ffff:169.254.0.0/16 (metadata v4-mapped) bloqueado")
                } else if o[0] == 0 {
                    (true, "::ffff:0.0.0.0/8 bloqueado")
                } else {
                    (false, "")
                }
            } else if (v6.segments()[0] & 0xffc0) == 0xfe80 {
                (true, "fe80::/10 (link-local IPv6) bloqueado")
            } else if v6.is_unspecified() {
                (true, ":: (unspecified) bloqueado")
            } else {
                (false, "")
            }
        }
    };
    if block {
        return Err(vfail(3, err(line, "http", "IP destino permitido", format!("{host} → {ip}: {why}"), effect, "use um host público/granted")));
    }
    if !https && !ip.is_loopback() {
        return Err(vfail(3, err(line, "http", "plain-http somente em loopback (IP resolvido)", format!("{host} → {ip}"), effect, "use https:// ou um host loopback real")));
    }
    Ok(())
}

/// SEC-010: host e path/query sem espaço/CR/LF/controle (request-line íntegra)
fn check_url_clean(line: usize, host: &str, pathq: &str, effect: &str) -> Result<(), VFail> {
    let dirty = |s: &str| s.bytes().any(|b| b == b' ' || b == b'\r' || b == b'\n' || b < 0x21 || b == 0x7f);
    if dirty(host) {
        return Err(vfail(2, err(line, "http", "host sem espaço/controle", host.to_string(), effect, "confira a URL")));
    }
    if dirty(pathq) {
        return Err(vfail(2, err(line, "http", "path/query sem espaço/CR/LF/controle", pathq.to_string(), effect, "encode os caracteres (%20, %0D)")));
    }
    Ok(())
}

/// resposta HTTP/1.1 bruta → (status, body-texto)
fn parse_resp(line: usize, resp: &[u8], effect: &str, method: Method) -> Result<(u16, String), VFail> {
    let txt = String::from_utf8_lossy(resp);
    let (head, body) = match txt.find("\r\n\r\n") {
        Some(i) => (&txt[..i], txt[i + 4..].to_string()),
        None => (txt.as_ref(), String::new()),
    };
    let mut lines = head.lines();
    let status_line = lines.next().unwrap_or("");
    let status: u16 = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    if status == 0 {
        return Err(vfail(2, err(line, "http", "status HTTP válido", status_line.to_string(), effect, "servidor respondeu fora do protocolo")));
    }
    let mut chunked = false;
    let mut clen: Option<usize> = None;
    for h in lines {
        let lower = h.to_ascii_lowercase();
        if let Some(v) = lower.strip_prefix("transfer-encoding:") {
            if v.trim() == "chunked" {
                chunked = true;
            }
        } else if let Some(v) = lower.strip_prefix("content-length:") {
            clen = v.trim().parse::<usize>().ok();
        }
    }
    if method == Method::Head {
        return Ok((status, String::new()));
    }
    let body = if chunked {
        dechunk(&body)
    } else if let Some(n) = clen.filter(|n| *n <= body.len()) {
        body[..n].to_string()
    } else {
        body
    };
    Ok((status, body))
}

fn dechunk(s: &str) -> String {
    let mut out = String::new();
    let mut rest = s;
    loop {
        let Some(i) = rest.find("\r\n") else { break };
        let sz = usize::from_str_radix(rest[..i].trim(), 16).unwrap_or(0);
        if sz == 0 {
            break;
        }
        let start = i + 2;
        let end = (start + sz).min(rest.len());
        out.push_str(&rest[start..end]);
        if end + 2 <= rest.len() {
            rest = &rest[end + 2..];
        } else {
            break;
        }
    }
    out
}

use std::net::ToSocketAddrs as _;
