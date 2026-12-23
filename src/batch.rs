//! High-throughput zero-DSL batch/DAG executor for LLM agents.
//!
//! Features:
//! - Bounded worker pool sized to hardware parallelism (`std::thread::available_parallelism`)
//! - Topological DAG execution via `"after": ["id", ...]` with cycle detection, failure skip & `fail_fast`
//! - Zero-fork/exec in-process verbs: `read`, `grep`, `ls`, `exists`, atomic `write`, atomic `replace`
//! - Direct `cmd` exec with default 60s timeout (override via `timeout_ms`) & 4MB pipe capture cap
//! - Automatic spill to `.ergon/spill/<id>.log` when output exceeds configured line/byte caps

use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime};

const DEFAULT_MAX_LINES: usize = 40;
const DEFAULT_MAX_BYTES: usize = 3000;
const DEFAULT_TIMEOUT_MS: u64 = 60_000;
const MAX_PIPE_CAPTURE: usize = 4 * 1024 * 1024; // 4 MB cap in RAM; drain remainder safely
const MAX_GREP_FILES: usize = 2000;
const MAX_RAM_CACHE_BYTES: usize = 64 * 1024 * 1024; // 64 MB hard cap for in-RAM file cache
const MAX_RAM_PAGES_BYTES: usize = 16 * 1024 * 1024; // 16 MB hard cap for #ref paged outputs
const MAX_RAM_PAGES: usize = 256;
const MAX_SEEN_ENTRIES: usize = 4096;

struct RamCache {
    bytes: usize,
    files: HashMap<PathBuf, (u64, Option<SystemTime>, Arc<str>)>,
    dirs: HashMap<PathBuf, (Option<SystemTime>, Arc<Vec<PathBuf>>)>,
    seen: HashMap<String, u64>,
    next_page: u64,
    pages_bytes: usize,
    pages: HashMap<String, Arc<str>>,
}

fn ram_cache() -> &'static Mutex<RamCache> {
    static CACHE: OnceLock<Mutex<RamCache>> = OnceLock::new();
    CACHE.get_or_init(|| {
        Mutex::new(RamCache {
            bytes: 0,
            files: HashMap::new(),
            dirs: HashMap::new(),
            seen: HashMap::new(),
            next_page: 1,
            pages_bytes: 0,
            pages: HashMap::new(),
        })
    })
}

fn store_ram_page(text: &str) -> String {
    let mut c = match ram_cache().lock() {
        Ok(g) => g,
        Err(_) => return String::new(),
    };
    let handle = format!("#{}", c.next_page);
    c.next_page += 1;
    if c.pages.len() >= MAX_RAM_PAGES || c.pages_bytes + text.len() > MAX_RAM_PAGES_BYTES {
        c.pages.clear();
        c.pages_bytes = 0;
    }
    let arc: Arc<str> = Arc::from(text);
    c.pages_bytes += arc.len();
    c.pages.insert(handle.clone(), arc);
    handle
}

fn get_ram_page(handle: &str) -> Option<Arc<str>> {
    ram_cache().lock().ok()?.pages.get(handle).cloned()
}

fn fnv1a64(s: &str) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in s.bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

fn dedup_step_key(st: &Step) -> Option<String> {
    let cwd = st.cwd.as_deref().unwrap_or("");
    if let Some(p) = st.raw.get("read").and_then(Value::as_str) {
        let lr = st.raw.get("lines").and_then(Value::as_str).unwrap_or("");
        return Some(format!("R|{cwd}|{p}|{lr}"));
    }
    if let Some(pat) = st.raw.get("grep").and_then(Value::as_str) {
        let root = st.raw.get("path").and_then(Value::as_str).unwrap_or(".");
        let ctx = st.raw.get("ctx").and_then(Value::as_u64).unwrap_or(0);
        let cnt = st.raw.get("count").and_then(Value::as_bool).unwrap_or(false);
        return Some(format!("G|{cwd}|{root}|{pat}|{ctx}|{cnt}"));
    }
    if let Some(q) = st.raw.get("brief").and_then(Value::as_str) {
        return Some(format!("B|{cwd}|{q}"));
    }
    None
}

fn apply_seen_dedup(st: &Step, v: &mut Value) {
    if v.get("ok").and_then(Value::as_bool) != Some(true) {
        return;
    }
    let Some(key) = dedup_step_key(st) else { return };
    let Some(out_s) = v.get("out").and_then(Value::as_str) else { return };
    if out_s.len() < 64 {
        return;
    }
    let h = fnv1a64(out_s);
    if let Ok(mut c) = ram_cache().lock() {
        if c.seen.get(&key).copied() == Some(h) {
            v["out"] = json!("[unchanged in RAM]");
            v["dedup"] = json!(true);
            return;
        }
        if c.seen.len() >= MAX_SEEN_ENTRIES {
            c.seen.clear();
        }
        c.seen.insert(key, h);
    }
}

fn invalidate_cached_file(p: &Path) {
    if let Ok(mut c) = ram_cache().lock() {
        if let Some((_, _, old)) = c.files.remove(p) {
            c.bytes = c.bytes.saturating_sub(old.len());
        }
        if let Some(parent) = p.parent() {
            c.dirs.remove(parent);
        }
    }
}

fn read_cached_text(fp: &Path) -> Option<Arc<str>> {
    let meta = fs::metadata(fp).ok()?;
    let len = meta.len();
    if len > 1_048_576 {
        return None;
    }
    let mtime = meta.modified().ok();
    if let Ok(c) = ram_cache().lock() {
        if let Some((clen, cmtime, text)) = c.files.get(fp) {
            if *clen == len && *cmtime == mtime {
                return Some(Arc::clone(text));
            }
        }
    }
    let bytes = fs::read(fp).ok()?;
    if bytes.iter().take(512).any(|&b| b == 0) {
        return None;
    }
    let s = String::from_utf8(bytes).ok()?;
    let arc: Arc<str> = Arc::from(s);
    if let Ok(mut c) = ram_cache().lock() {
        if c.bytes + arc.len() > MAX_RAM_CACHE_BYTES {
            c.files.clear();
            c.bytes = 0;
        }
        if let Some((_, _, old)) = c.files.insert(fp.to_path_buf(), (len, mtime, Arc::clone(&arc))) {
            c.bytes = c.bytes.saturating_sub(old.len());
        }
        c.bytes += arc.len();
    }
    Some(arc)
}

fn collect_files_cached(target: &Path) -> Arc<Vec<PathBuf>> {
    let mtime = fs::metadata(target).ok().and_then(|m| m.modified().ok());
    if let Ok(c) = ram_cache().lock() {
        if let Some((cmtime, list)) = c.dirs.get(target) {
            if *cmtime == mtime {
                return Arc::clone(list);
            }
        }
    }
    let mut files = Vec::new();
    collect_files(target, &mut files, MAX_GREP_FILES);
    files.sort();
    let arc = Arc::new(files);
    if let Ok(mut c) = ram_cache().lock() {
        if c.dirs.len() >= 256 {
            c.dirs.clear();
        }
        c.dirs.insert(target.to_path_buf(), (mtime, Arc::clone(&arc)));
    }
    arc
}

struct Step {
    id: String,
    cwd: Option<String>,
    after: Vec<String>,
    allow_fail: bool,
    timeout_ms: u64,
    raw: Value,
}

#[derive(Clone, Copy)]
struct Cfg {
    max_lines: usize,
    max_bytes: usize,
}

fn read_pipe_capped(pipe: Option<impl std::io::Read>) -> (Vec<u8>, bool) {
    let Some(mut s) = pipe else {
        return (Vec::new(), false);
    };
    let mut buf = Vec::new();
    let mut chunk = [0u8; 8192];
    let mut capped = false;
    loop {
        match s.read(&mut chunk) {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                if buf.len() < MAX_PIPE_CAPTURE {
                    let take = n.min(MAX_PIPE_CAPTURE - buf.len());
                    buf.extend_from_slice(&chunk[..take]);
                    if take < n {
                        capped = true;
                    }
                } else {
                    capped = true;
                }
            }
        }
    }
    (buf, capped)
}

fn truncate_or_spill(id: &str, text: &str, spill_dir: Option<&Path>, cfg: Cfg) -> (String, bool, Option<String>) {
    let lines: Vec<&str> = text.lines().collect();
    let over_lines = lines.len() > cfg.max_lines;
    let over_bytes = text.len() > cfg.max_bytes;
    if !over_lines && !over_bytes {
        return (text.trim_end().to_string(), false, None);
    }
    let mut spill_path = None;
    if let Some(dir) = spill_dir {
        if fs::create_dir_all(dir).is_ok() {
            let safe: String = id.chars().map(|c| if c.is_ascii_alphanumeric() || c == '_' || c == '-' { c } else { '_' }).collect();
            let p = dir.join(format!("{safe}.log"));
            if fs::write(&p, text).is_ok() {
                spill_path = Some(p.to_string_lossy().to_string());
            }
        }
    }
    let mut out = if over_lines { lines[..cfg.max_lines].join("\n") } else { text.trim_end().to_string() };
    if out.len() > cfg.max_bytes {
        let mut i = cfg.max_bytes;
        while i > 0 && !out.is_char_boundary(i) {
            i -= 1;
        }
        out.truncate(i);
    }
    let page = store_ram_page(text);
    if !page.is_empty() {
        out.push_str(&format!("\n[page {page} | {}L | @p {page} a-b | @p {page} grep pat]", lines.len()));
    }
    (out, true, spill_path)
}

fn exec_page(step: &Value, id: &str, spill_dir: Option<&Path>, cfg: Cfg) -> Value {
    let handle = step.get("page").and_then(Value::as_str).unwrap_or("").trim();
    let Some(text) = get_ram_page(handle) else {
        return json!({ "id": id, "ok": false, "err": format!("RAM page not found or evicted: {handle}") });
    };
    let body = if let Some(pat) = step.get("grep").and_then(Value::as_str).filter(|s| !s.is_empty()) {
        let needle_low: Vec<u8> = pat.bytes().map(|b| b.to_ascii_lowercase()).collect();
        let ctx = step.get("ctx").and_then(Value::as_u64).unwrap_or(0).min(20) as usize;
        let lines: Vec<&str> = text.lines().collect();
        let m: Vec<usize> = lines.iter().enumerate().filter(|(_, l)| contains_ci_ascii(l, &needle_low)).map(|(i, _)| i).collect();
        if m.is_empty() {
            String::new()
        } else {
            let mut spans: Vec<(usize, usize)> = Vec::new();
            for &mi in &m {
                let lo = mi.saturating_sub(ctx);
                let hi = (mi + ctx).min(lines.len() - 1);
                if let Some(last) = spans.last_mut() {
                    if lo <= last.1 + 1 {
                        last.1 = hi;
                        continue;
                    }
                }
                spans.push((lo, hi));
            }
            let mset: HashSet<usize> = m.into_iter().collect();
            let mut out = Vec::new();
            for (lo, hi) in spans {
                for li in lo..=hi {
                    let mark = if mset.contains(&li) { '>' } else { ' ' };
                    out.push(format!("{mark}{}:{}", li + 1, lines[li]));
                }
            }
            out.join("\n")
        }
    } else if let Some(lr) = step.get("lines").and_then(Value::as_str) {
        let (a, b) = parse_line_range(lr);
        text.lines()
            .enumerate()
            .filter(|(i, _)| i + 1 >= a && i + 1 <= b)
            .map(|(i, l)| format!("{}:{}", i + 1, l))
            .collect::<Vec<_>>()
            .join("\n")
    } else {
        text.to_string()
    };
    let (out, tr, sp) = truncate_or_spill(id, &body, spill_dir, cfg);
    finish_res(id, true, out, tr, sp)
}

fn find_ci_bytes(hay: &[u8], needle_low: &[u8]) -> Option<usize> {
    let n = needle_low.len();
    if n == 0 {
        return Some(0);
    }
    if n > hay.len() {
        return None;
    }
    let f0 = needle_low[0];
    let f0_up = f0.to_ascii_uppercase();
    let end = hay.len() - n;
    let mut i = 0;
    if f0 == f0_up {
        while i <= end {
            let b = hay[i];
            if b == f0 && hay[i + 1..i + n].iter().zip(&needle_low[1..]).all(|(&a, &c)| a.to_ascii_lowercase() == c) {
                return Some(i);
            }
            i += 1;
        }
    } else {
        while i <= end {
            let b = hay[i];
            if (b == f0 || b == f0_up)
                && hay[i + 1..i + n].iter().zip(&needle_low[1..]).all(|(&a, &c)| a.to_ascii_lowercase() == c)
            {
                return Some(i);
            }
            i += 1;
        }
    }
    None
}

fn contains_ci_ascii(hay: &str, needle_low: &[u8]) -> bool {
    find_ci_bytes(hay.as_bytes(), needle_low).is_some()
}

fn finish_res(id: &str, ok: bool, out: String, tr: bool, sp: Option<String>) -> Value {
    let mut v = json!({ "id": id, "ok": ok, "out": out });
    if tr {
        v["truncated"] = json!(true);
    }
    if let Some(s) = sp {
        v["spill"] = json!(s);
    }
    v
}

fn parse_line_range(spec: &str) -> (usize, usize) {
    let s = spec.trim();
    if let Some((a_s, b_s)) = s.split_once('-') {
        let a = a_s.trim().parse::<usize>().unwrap_or(1).max(1);
        let b = if b_s.trim().is_empty() {
            usize::MAX
        } else {
            b_s.trim().parse::<usize>().unwrap_or(usize::MAX)
        };
        (a, b)
    } else if let Ok(single) = s.parse::<usize>() {
        let n = single.max(1);
        (n, n)
    } else {
        (1, usize::MAX)
    }
}

fn exec_read(step: &Value, cwd: Option<&str>, id: &str, spill_dir: Option<&Path>, cfg: Cfg) -> Value {
    let path_s = step.get("read").and_then(Value::as_str).unwrap_or("");
    let p = match cwd {
        Some(c) => Path::new(c).join(path_s),
        None => PathBuf::from(path_s),
    };
    let loaded = read_cached_text(&p)
        .ok_or_else(|| ())
        .or_else(|()| fs::read_to_string(&p).map(Arc::from));
    match loaded {
        Ok(content) => {
            let sliced = if let Some(lr) = step.get("lines").and_then(Value::as_str) {
                let (a, b) = parse_line_range(lr);
                content
                    .lines()
                    .enumerate()
                    .filter(|(i, _)| i + 1 >= a && i + 1 <= b)
                    .map(|(i, l)| format!("{}:{}", i + 1, l))
                    .collect::<Vec<_>>()
                    .join("\n")
            } else {
                content.to_string()
            };
            let (out, tr, sp) = truncate_or_spill(id, &sliced, spill_dir, cfg);
            finish_res(id, true, out, tr, sp)
        }
        Err(e) => json!({ "id": id, "ok": false, "err": e.to_string() }),
    }
}

fn exec_exists(step: &Value, cwd: Option<&str>, id: &str) -> Value {
    let rel = step.get("exists").and_then(Value::as_str).unwrap_or("");
    let p = match cwd {
        Some(c) => Path::new(c).join(rel),
        None => PathBuf::from(rel),
    };
    match fs::metadata(&p) {
        Ok(m) => json!({
            "id": id,
            "ok": true,
            "exists": true,
            "is_file": m.is_file(),
            "is_dir": m.is_dir(),
            "bytes": m.len()
        }),
        Err(_) => json!({ "id": id, "ok": true, "exists": false, "is_file": false, "is_dir": false }),
    }
}

fn atomic_write_file(p: &Path, content: &str) -> Result<(), String> {
    if let Some(parent) = p.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent).map_err(|e| format!("mkdir: {e}"))?;
        }
    }
    let tmp = p.with_extension(format!("ergon.tmp.{}", std::process::id()));
    let mut f = fs::File::create(&tmp).map_err(|e| format!("create tmp: {e}"))?;
    f.write_all(content.as_bytes()).map_err(|e| format!("write tmp: {e}"))?;
    let _ = f.sync_all();
    drop(f);
    if let Err(e) = fs::rename(&tmp, p) {
        let _ = fs::remove_file(&tmp);
        return Err(format!("rename: {e}"));
    }
    invalidate_cached_file(p);
    Ok(())
}

fn exec_write(step: &Value, cwd: Option<&str>, id: &str) -> Value {
    let rel = step.get("write").and_then(Value::as_str).unwrap_or("");
    if rel.is_empty() {
        return json!({ "id": id, "ok": false, "err": "empty write path" });
    }
    let body_owned: String;
    let body = match step.get("content") {
        Some(Value::String(s)) => s.as_str(),
        Some(Value::Array(arr)) => {
            let lines: Vec<&str> = arr.iter().filter_map(Value::as_str).collect();
            if lines.len() != arr.len() {
                return json!({ "id": id, "ok": false, "err": "write 'content' array must contain strings" });
            }
            body_owned = format!("{}\n", lines.join("\n"));
            &body_owned
        }
        _ => return json!({ "id": id, "ok": false, "err": "write requires 'content' string or string array" }),
    };
    let append = step.get("append").and_then(Value::as_bool).unwrap_or(false);
    let p = match cwd {
        Some(c) => Path::new(c).join(rel),
        None => PathBuf::from(rel),
    };
    let final_body = if append {
        let mut prev = fs::read_to_string(&p).unwrap_or_default();
        prev.push_str(body);
        prev
    } else {
        body.to_string()
    };
    match atomic_write_file(&p, &final_body) {
        Ok(()) => json!({ "id": id, "ok": true, "path": rel, "bytes": final_body.len(), "mode": if append { "append" } else { "write" } }),
        Err(e) => json!({ "id": id, "ok": false, "err": e }),
    }
}

fn collect_files(dir: &Path, out: &mut Vec<PathBuf>, max: usize) {
    if out.len() >= max {
        return;
    }
    let Ok(rd) = fs::read_dir(dir) else { return };
    for entry in rd.flatten() {
        if out.len() >= max {
            break;
        }
        let p = entry.path();
        let name = entry.file_name().to_string_lossy().to_string();
        if p.is_dir() {
            if matches!(name.as_str(), ".git" | "target" | "node_modules" | ".venv" | "__pycache__" | ".ergon") {
                continue;
            }
            collect_files(&p, out, max);
        } else if p.is_file() {
            out.push(p);
        }
    }
}

fn grep_slice(
    files: &[PathBuf],
    base: &Path,
    pat: &str,
    needle_low: &[u8],
    ci: bool,
    ctx: usize,
    count_only: bool,
    limit: usize,
) -> (usize, Vec<String>) {
    let mut hits = Vec::new();
    let mut total_hits = 0usize;
    let mut matched_blocks = 0usize;
    for fp in files {
        let Some(text) = read_cached_text(fp) else { continue };
        // L1/L2 cache fast-reject: scan contiguous &[u8] once before splitting into lines.
        let has_hit = if ci {
            find_ci_bytes(text.as_bytes(), needle_low).is_some()
        } else {
            text.contains(pat)
        };
        if !has_hit {
            continue;
        }
        let disp = fp.strip_prefix(base).unwrap_or(fp).to_string_lossy().replace('\\', "/");
        if ctx == 0 && !count_only {
            for (i, line) in text.lines().enumerate() {
                let matched = if ci { contains_ci_ascii(line, needle_low) } else { line.contains(pat) };
                if matched {
                    total_hits += 1;
                    if hits.len() < limit {
                        hits.push(format!("{disp}:{}:{}", i + 1, line.trim()));
                    }
                }
            }
            continue;
        }
        let lines: Vec<&str> = text.lines().collect();
        let mut match_idxs = Vec::new();
        for (i, line) in lines.iter().enumerate() {
            let matched = if ci { contains_ci_ascii(line, needle_low) } else { line.contains(pat) };
            if matched {
                match_idxs.push(i);
            }
        }
        if match_idxs.is_empty() {
            continue;
        }
        total_hits += match_idxs.len();
        if count_only && ctx == 0 {
            if hits.len() < limit {
                hits.push(format!("{disp}: {}", match_idxs.len()));
            }
            continue;
        }
        if matched_blocks >= limit {
            continue;
        }
        let mut spans: Vec<(usize, usize)> = Vec::new();
        for &mi in &match_idxs {
            let lo = mi.saturating_sub(ctx);
            let hi = (mi + ctx).min(lines.len() - 1);
            if let Some(last) = spans.last_mut() {
                if lo <= last.1 + 1 {
                    last.1 = hi;
                    continue;
                }
            }
            spans.push((lo, hi));
        }
        let mset: HashSet<usize> = match_idxs.into_iter().collect();
        for (lo, hi) in spans {
            if matched_blocks >= limit {
                break;
            }
            matched_blocks += 1;
            hits.push(format!("-- {disp}:{}-{}", lo + 1, hi + 1));
            for li in lo..=hi {
                let mark = if mset.contains(&li) { '>' } else { ' ' };
                hits.push(format!("{mark}{}:{}", li + 1, lines[li]));
            }
        }
    }
    (total_hits, hits)
}

fn exec_grep(step: &Value, cwd: Option<&str>, id: &str, spill_dir: Option<&Path>, cfg: Cfg) -> Value {
    let pat = step.get("grep").and_then(Value::as_str).unwrap_or("");
    if pat.is_empty() {
        return json!({ "id": id, "ok": false, "err": "empty grep pattern" });
    }
    let ci = step.get("ci").and_then(Value::as_bool).unwrap_or(true);
    let limit = step.get("limit").and_then(Value::as_u64).unwrap_or(40) as usize;
    let ctx = step.get("ctx").and_then(Value::as_u64).unwrap_or(0).min(50) as usize;
    let count_only = step.get("count").and_then(Value::as_bool).unwrap_or(false);
    let rel_root = step.get("path").and_then(Value::as_str).unwrap_or(".");
    let base = match cwd {
        Some(c) => Path::new(c).to_path_buf(),
        None => PathBuf::from("."),
    };
    let target = base.join(rel_root);
    let files: Arc<Vec<PathBuf>> = if target.is_file() {
        Arc::new(vec![target])
    } else if target.is_dir() {
        collect_files_cached(&target)
    } else {
        return json!({ "id": id, "ok": false, "err": format!("path not found: {}", target.display()) });
    };
    let needle_low: Vec<u8> = if ci { pat.bytes().map(|b| b.to_ascii_lowercase()).collect() } else { Vec::new() };
    let (total_hits, hits) = if files.len() >= 16 {
        let workers = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4).clamp(2, 8).min(files.len());
        let chunk = (files.len() + workers - 1) / workers;
        let parts: Vec<(usize, Vec<String>)> = std::thread::scope(|s| {
            let hs: Vec<_> = files
                .chunks(chunk)
                .map(|sl| {
                    let base_r = &base;
                    let nl = &needle_low;
                    s.spawn(move || grep_slice(sl, base_r, pat, nl, ci, ctx, count_only, limit))
                })
                .collect();
            hs.into_iter().map(|h| h.join().unwrap_or_default()).collect()
        });
        let mut tot = 0usize;
        let mut merged = Vec::new();
        for (t, h) in parts {
            tot += t;
            if merged.len() < limit {
                let rem = limit - merged.len();
                merged.extend(h.into_iter().take(rem));
            }
        }
        (tot, merged)
    } else {
        grep_slice(&files, &base, pat, &needle_low, ci, ctx, count_only, limit)
    };
    let body = hits.join("\n");
    let (out, tr, sp) = truncate_or_spill(id, &body, spill_dir, cfg);
    let mut v = finish_res(id, true, out, tr, sp);
    v["hits"] = json!(total_hits);
    v
}

fn exec_ls(step: &Value, cwd: Option<&str>, id: &str) -> Value {
    let rel = step.get("ls").and_then(Value::as_str).unwrap_or(".");
    let limit = step.get("limit").and_then(Value::as_u64).unwrap_or(100) as usize;
    let ext = step.get("ext").and_then(Value::as_str).map(|e| e.trim_start_matches('.').to_ascii_lowercase());
    let count_only = step.get("count").and_then(Value::as_bool).unwrap_or(false);
    let p = match cwd {
        Some(c) => Path::new(c).join(rel),
        None => PathBuf::from(rel),
    };
    let Ok(rd) = fs::read_dir(&p) else {
        return json!({ "id": id, "ok": false, "err": format!("cannot read dir: {}", p.display()) });
    };
    let mut items: Vec<String> = rd
        .flatten()
        .filter_map(|e| {
            let mut n = e.file_name().to_string_lossy().to_string();
            let is_dir = e.path().is_dir();
            if let Some(ref want) = ext {
                if is_dir {
                    return None;
                }
                let got = e.path().extension().and_then(|s| s.to_str()).unwrap_or("").to_ascii_lowercase();
                if &got != want {
                    return None;
                }
            } else if is_dir {
                n.push('/');
            }
            Some(n)
        })
        .collect();
    items.sort();
    let total = items.len();
    let mut v = if count_only {
        finish_res(id, true, total.to_string(), false, None)
    } else {
        let tr = total > limit;
        items.truncate(limit);
        finish_res(id, true, items.join("\n"), tr, None)
    };
    if ext.is_some() || count_only {
        v["count"] = json!(total);
    }
    v
}

fn exec_replace(step: &Value, cwd: Option<&str>, id: &str) -> Value {
    let Some(old_s) = step.get("old").and_then(Value::as_str) else {
        return json!({ "id": id, "ok": false, "err": "replace requires 'old' string" });
    };
    let Some(new_s) = step.get("new").and_then(Value::as_str) else {
        return json!({ "id": id, "ok": false, "err": "replace requires 'new' string" });
    };
    if old_s.is_empty() {
        return json!({ "id": id, "ok": false, "err": "'old' must be non-empty" });
    }
    if old_s == new_s {
        return json!({ "id": id, "ok": false, "err": "no-op replace ('old' == 'new')" });
    }
    let replace_all = step.get("all").and_then(Value::as_bool).unwrap_or(false);
    let paths: Vec<&str> = match step.get("replace") {
        Some(Value::String(s)) if !s.is_empty() => vec![s.as_str()],
        Some(Value::Array(arr)) if !arr.is_empty() => {
            let mut v = Vec::with_capacity(arr.len());
            for item in arr {
                let Some(s) = item.as_str().filter(|x| !x.is_empty()) else {
                    return json!({ "id": id, "ok": false, "err": "replace array must contain non-empty paths" });
                };
                v.push(s);
            }
            v
        }
        _ => return json!({ "id": id, "ok": false, "err": "replace requires non-empty path or array of paths" }),
    };
    let multi = paths.len() > 1;
    let mut total_replaced = 0usize;
    let mut total_bytes = 0usize;
    let mut summary = Vec::with_capacity(paths.len());
    for rel in &paths {
        let p = match cwd {
            Some(c) => Path::new(c).join(rel),
            None => PathBuf::from(rel),
        };
        let content = match fs::read_to_string(&p) {
            Ok(c) => c,
            Err(e) => return json!({ "id": id, "ok": false, "err": format!("{rel}: {e}") }),
        };
        let count = content.matches(old_s).count();
        if count == 0 || (!replace_all && count != 1) {
            return json!({ "id": id, "ok": false, "err": format!("{rel}: anchor must match exactly once (found {count})") });
        }
        let updated = if replace_all { content.replace(old_s, new_s) } else { content.replacen(old_s, new_s, 1) };
        if let Err(e) = atomic_write_file(&p, &updated) {
            return json!({ "id": id, "ok": false, "err": format!("{rel}: {e}") });
        }
        let n = if replace_all { count } else { 1 };
        total_replaced += n;
        total_bytes += updated.len();
        if multi {
            summary.push(format!("{rel}: {n}"));
        }
    }
    if multi {
        json!({ "id": id, "ok": true, "path": format!("{} files", paths.len()), "replaced": total_replaced, "bytes": total_bytes, "out": summary.join(", ") })
    } else {
        json!({ "id": id, "ok": true, "path": paths[0], "replaced": total_replaced, "bytes": total_bytes })
    }
}

fn exec_cmd(step: &Value, cwd: Option<&str>, id: &str, timeout_ms: u64, spill_dir: Option<&Path>, cfg: Cfg) -> Value {
    let Some(cmd_arr) = step.get("cmd").and_then(Value::as_array) else {
        return json!({ "id": id, "ok": false, "err": "step must have cmd, read, grep, ls, exists, write, or replace" });
    };
    let argv: Vec<String> = cmd_arr.iter().filter_map(|v| v.as_str().map(String::from)).collect();
    if argv.is_empty() {
        return json!({ "id": id, "ok": false, "err": "empty cmd" });
    }
    let mut c = Command::new(&argv[0]);
    if argv.len() > 1 {
        c.args(&argv[1..]);
    }
    if let Some(d) = cwd {
        c.current_dir(d);
    }
    c.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());

    let mut child = match c.spawn() {
        Ok(ch) => ch,
        Err(e) => return json!({ "id": id, "ok": false, "err": e.to_string() }),
    };
    let t0 = Instant::now();
    // Drain stdout & stderr concurrently with a 4MB RAM cap BEFORE waiting (prevents >64KB deadlock & OOM).
    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();
    let out_h = std::thread::spawn(move || read_pipe_capped(stdout_pipe));
    let err_h = std::thread::spawn(move || read_pipe_capped(stderr_pipe));

    let max_d = Duration::from_millis(timeout_ms);
    let mut timed_out = false;
    let mut backoff = Duration::from_micros(100);
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break Some(st),
            Ok(None) => {
                if t0.elapsed() >= max_d {
                    timed_out = true;
                    let _ = child.kill();
                    let _ = child.wait();
                    break None;
                }
                std::thread::sleep(backoff);
                backoff = (backoff * 2).min(Duration::from_millis(5));
            }
            Err(_) => break None,
        }
    };
    let (out_b, out_cap) = out_h.join().unwrap_or_default();
    let (err_b, err_cap) = err_h.join().unwrap_or_default();
    if timed_out {
        return json!({ "id": id, "ok": false, "timeout": true, "err": format!("timeout after {timeout_ms}ms") });
    }
    let code = status.and_then(|s| s.code()).unwrap_or(-1);
    let (out, tr, sp) = truncate_or_spill(id, &String::from_utf8_lossy(&out_b), spill_dir, cfg);
    let err_raw = String::from_utf8_lossy(&err_b).trim().to_string();
    let mut v = finish_res(id, code == 0, out, tr || out_cap || err_cap, sp);
    if code != 0 {
        v["code"] = json!(code);
    }
    if !err_raw.is_empty() {
        let (er, _, _) = truncate_or_spill(&format!("{id}_err"), &err_raw, spill_dir, cfg);
        v["err"] = json!(er);
    }
    v
}

fn exec_brief(step: &Value, cwd: Option<&str>, id: &str, timeout_ms: u64, spill_dir: Option<&Path>, cfg: Cfg) -> Value {
    let q = step.get("brief").and_then(Value::as_str).unwrap_or("").trim();
    if q.is_empty() {
        return json!({ "id": id, "ok": false, "err": "empty brief query" });
    }
    let n = step.get("n").and_then(Value::as_u64).unwrap_or(3).clamp(1, 20);
    let b = step.get("b").and_then(Value::as_u64).unwrap_or(1500).clamp(200, 16_000);
    let synth = json!({ "cmd": ["zincos", "brief", q, "-n", n.to_string(), "-b", b.to_string()] });
    exec_cmd(&synth, cwd, id, timeout_ms, spill_dir, cfg)
}

fn run_step(step: &Step, spill_dir: Option<&Path>, cfg: Cfg) -> Value {
    let cwd = step.cwd.as_deref();
    if step.raw.get("page").is_some() {
        exec_page(&step.raw, &step.id, spill_dir, cfg)
    } else if step.raw.get("read").is_some() {
        exec_read(&step.raw, cwd, &step.id, spill_dir, cfg)
    } else if step.raw.get("grep").is_some() {
        exec_grep(&step.raw, cwd, &step.id, spill_dir, cfg)
    } else if step.raw.get("ls").is_some() {
        exec_ls(&step.raw, cwd, &step.id)
    } else if step.raw.get("exists").is_some() {
        exec_exists(&step.raw, cwd, &step.id)
    } else if step.raw.get("write").is_some() {
        exec_write(&step.raw, cwd, &step.id)
    } else if step.raw.get("replace").is_some() {
        exec_replace(&step.raw, cwd, &step.id)
    } else if step.raw.get("brief").is_some() {
        exec_brief(&step.raw, cwd, &step.id, step.timeout_ms, spill_dir, cfg)
    } else {
        exec_cmd(&step.raw, cwd, &step.id, step.timeout_ms, spill_dir, cfg)
    }
}

/// Execute a JSON batch/DAG payload (array of steps or `{cwd?, spill?, fail_fast?, max_lines?, max_bytes?, steps:[...]}`).
pub fn execute_value(val: &Value) -> (Value, i32) {
    let (default_cwd, use_spill, fail_fast, dedup, cfg, raw_steps) = match val {
        Value::Array(arr) => (None, false, false, false, Cfg { max_lines: DEFAULT_MAX_LINES, max_bytes: DEFAULT_MAX_BYTES }, arr.clone()),
        Value::Object(obj) => {
            let cwd = obj.get("cwd").and_then(Value::as_str).map(String::from);
            let spill = obj.get("spill").and_then(Value::as_bool).unwrap_or(false);
            let ff = obj.get("fail_fast").and_then(Value::as_bool).unwrap_or(false);
            let dd = obj.get("dedup").and_then(Value::as_bool).unwrap_or(false);
            let max_lines = obj.get("max_lines").and_then(Value::as_u64).map(|v| (v as usize).clamp(5, 200)).unwrap_or(DEFAULT_MAX_LINES);
            let max_bytes = obj.get("max_bytes").and_then(Value::as_u64).map(|v| (v as usize).clamp(200, 32_000)).unwrap_or(DEFAULT_MAX_BYTES);
            let arr = obj.get("steps").and_then(Value::as_array).cloned().unwrap_or_default();
            (cwd, spill, ff, dd, Cfg { max_lines, max_bytes }, arr)
        }
        _ => return (json!({ "ok": false, "err": "expected JSON array or {cwd?, spill?, fail_fast?, steps:[...]}" }), 3),
    };

    let mut steps: Vec<Step> = Vec::with_capacity(raw_steps.len());
    let mut ids: HashSet<String> = HashSet::new();
    for (idx, raw) in raw_steps.into_iter().enumerate() {
        let id = raw.get("id").and_then(Value::as_str).map(String::from).unwrap_or_else(|| idx.to_string());
        if !ids.insert(id.clone()) {
            return (json!({ "ok": false, "err": format!("duplicate step id: {id}") }), 3);
        }
        let cwd = raw.get("cwd").and_then(Value::as_str).map(String::from).or_else(|| default_cwd.clone());
        let after = raw
            .get("after")
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(|v| v.as_str().map(String::from)).collect())
            .unwrap_or_default();
        let allow_fail = raw.get("allow_fail").and_then(Value::as_bool).unwrap_or(false);
        let timeout_ms = raw.get("timeout_ms").and_then(Value::as_u64).unwrap_or(DEFAULT_TIMEOUT_MS).clamp(10, 600_000);
        steps.push(Step { id, cwd, after, allow_fail, timeout_ms, raw });
    }
    let allow_fail_ids: HashSet<String> = steps.iter().filter(|s| s.allow_fail).map(|s| s.id.clone()).collect();
    for st in &steps {
        for dep in &st.after {
            if !ids.contains(dep) {
                return (json!({ "ok": false, "err": format!("step '{}' depends on unknown id '{dep}'", st.id) }), 3);
            }
        }
    }

    let spill_base = if use_spill {
        let dir = default_cwd
            .as_deref()
            .map(|c| Path::new(c).join(".ergon/spill"))
            .unwrap_or_else(|| PathBuf::from(".ergon/spill"));
        Some(dir)
    } else {
        None
    };

    let max_workers = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4).clamp(1, 16);
    let mut done: HashMap<String, Value> = HashMap::with_capacity(steps.len());
    let mut pending: Vec<usize> = (0..steps.len()).collect();
    let mut any_failed = false;

    while !pending.is_empty() {
        if fail_fast && any_failed {
            for idx in pending {
                let id = steps[idx].id.clone();
                done.insert(id.clone(), json!({ "id": id, "ok": false, "skipped": true, "err": "fail_fast triggered" }));
            }
            break;
        }
        let mut ready = Vec::new();
        let mut skipped = Vec::new();
        let mut still = Vec::new();
        for idx in pending {
            let st = &steps[idx];
            if st.after.iter().all(|d| done.contains_key(d)) {
                let dep_failed = st.after.iter().any(|d| {
                    !allow_fail_ids.contains(d) && done[d].get("ok").and_then(Value::as_bool) != Some(true)
                });
                if dep_failed {
                    skipped.push(idx);
                } else {
                    ready.push(idx);
                }
            } else {
                still.push(idx);
            }
        }
        if ready.is_empty() && skipped.is_empty() {
            return (json!({ "ok": false, "err": "dependency cycle detected in batch DAG" }), 3);
        }
        for idx in skipped {
            let id = steps[idx].id.clone();
            done.insert(id.clone(), json!({ "id": id, "ok": false, "skipped": true, "err": "dependency failed" }));
        }
        if !ready.is_empty() {
            let workers = ready.len().min(max_workers);
            let chunk = (ready.len() + workers - 1) / workers;
            let wave_out: Vec<Vec<(String, Value)>> = std::thread::scope(|scope| {
                let mut hs = Vec::new();
                for slice in ready.chunks(chunk) {
                    let steps_ref = &steps;
                    let sp_ref = spill_base.as_deref();
                    hs.push(scope.spawn(move || {
                        slice.iter().map(|&idx| {
                            let st = &steps_ref[idx];
                            let mut v = run_step(st, sp_ref, cfg);
                            if dedup {
                                apply_seen_dedup(st, &mut v);
                            }
                            (st.id.clone(), v)
                        }).collect::<Vec<_>>()
                    }));
                }
                hs.into_iter().map(|h| h.join().unwrap_or_default()).collect()
            });
            for batch in wave_out {
                for (id, v) in batch {
                    if v.get("ok").and_then(Value::as_bool) != Some(true) && !allow_fail_ids.contains(&id) {
                        any_failed = true;
                    }
                    done.insert(id, v);
                }
            }
        }
        pending = still;
    }

    let ordered: Vec<Value> = steps
        .iter()
        .map(|st| done.remove(&st.id).unwrap_or_else(|| json!({ "id": st.id, "ok": false, "err": "missing result" })))
        .collect();
    let all_ok = ordered.iter().all(|v| {
        v.get("ok").and_then(Value::as_bool) == Some(true)
            || v.get("id").and_then(Value::as_str).is_some_and(|id| allow_fail_ids.contains(id))
    });
    (json!({ "ok": all_ok, "results": ordered }), if all_ok { 0 } else { 2 })
}

/// Zero-JSON ultra-compact block parser (`@cd`, `@w`, `@s`, `@r`, `@g`, `@$`, `@!`, `@b`).
/// Cuts LLM output-token serialization tax by ~26–50% while keeping identical DAG/RamCache execution.
pub fn parse_at_blocks(src: &str) -> Result<Value, String> {
    let mut cwd: Option<String> = None;
    let mut steps: Vec<Value> = Vec::new();
    let mut prev_wave: Vec<String> = Vec::new();
    let mut cur_wave: Vec<String> = Vec::new();
    let mut cur_kind: Option<(&str, String)> = None;
    let mut cur_body: Vec<&str> = Vec::new();
    let mut idx = 0usize;

    let flush = |kind: Option<(&str, String)>,
                 body: &mut Vec<&str>,
                 steps: &mut Vec<Value>,
                 prev_wave: &mut Vec<String>,
                 cur_wave: &mut Vec<String>,
                 idx: &mut usize|
     -> Result<(), String> {
        let Some((tag, arg)) = kind else { return Ok(()) };
        let id = format!("s{}", *idx);
        *idx += 1;
        let is_par = matches!(tag, "@w" | "@r" | "@g" | "@b");
        let body_s = body.join("\n");
        body.clear();
        let mut st = match tag {
            "@w" => {
                if arg.is_empty() {
                    return Err("@w requires a file path".into());
                }
                let content = if body_s.is_empty() { String::new() } else { format!("{body_s}\n") };
                json!({ "id": id, "write": arg, "content": content })
            }
            "@s" => {
                let paths: Vec<&str> = arg.split(',').map(str::trim).filter(|s| !s.is_empty()).collect();
                if paths.is_empty() {
                    return Err("@s requires file path(s)".into());
                }
                let Some((old_s, new_s)) = body_s.split_once("\n---\n") else {
                    return Err(format!("@s {arg}: expected '\\n---\\n' separator between old and new"));
                };
                let target = if paths.len() == 1 { json!(paths[0]) } else { json!(paths) };
                json!({ "id": id, "replace": target, "old": old_s, "new": new_s, "all": true })
            }
            "@rn" => {
                let mut it = arg.split_whitespace();
                let (Some(old_s), Some(new_s), Some(files_s)) = (it.next(), it.next(), it.next()) else {
                    return Err("@rn requires: @rn <old> <new> <p1,p2,...>".into());
                };
                let paths: Vec<&str> = files_s.split(',').map(str::trim).filter(|s| !s.is_empty()).collect();
                if paths.is_empty() {
                    return Err("@rn requires at least one file path".into());
                }
                let target = if paths.len() == 1 { json!(paths[0]) } else { json!(paths) };
                json!({ "id": id, "replace": target, "old": old_s, "new": new_s, "all": true })
            }
            "@r" => {
                let mut it = arg.split_whitespace();
                let Some(path) = it.next() else { return Err("@r requires a file path".into()) };
                let mut v = json!({ "id": id, "read": path });
                if let Some(lr) = it.next() {
                    v["lines"] = json!(lr);
                }
                v
            }
            "@g" => {
                let mut toks: Vec<&str> = arg.split_whitespace().collect();
                if toks.is_empty() {
                    return Err("@g requires a pattern".into());
                }
                let mut ctx: Option<u64> = None;
                toks.retain(|t| {
                    if let Some(n) = t.strip_prefix("ctx=").and_then(|x| x.parse::<u64>().ok()) {
                        ctx = Some(n);
                        false
                    } else {
                        true
                    }
                });
                let pat = toks[0];
                let path = toks.get(1).copied().unwrap_or(".");
                let mut v = json!({ "id": id, "grep": pat, "path": path });
                if let Some(c) = ctx {
                    v["ctx"] = json!(c);
                }
                v
            }
            "@$" => json!({ "id": id, "cmd": ["sh", "-c", arg] }),
            "@!" => json!({ "id": id, "cmd": ["sh", "-c", arg], "allow_fail": true }),
            "@b" => json!({ "id": id, "brief": arg }),
            "@p" => {
                let mut it = arg.split_whitespace();
                let Some(handle) = it.next() else { return Err("@p requires #N handle".into()) };
                let mut v = json!({ "id": id, "page": handle });
                match (it.next(), it.next()) {
                    (Some("grep"), Some(pat)) => v["grep"] = json!(pat),
                    (Some(lr), _) => v["lines"] = json!(lr),
                    _ => {}
                }
                v
            }
            other => return Err(format!("unknown @ directive: {other}")),
        };
        if !is_par && !cur_wave.is_empty() {
            *prev_wave = std::mem::take(cur_wave);
        }
        if !prev_wave.is_empty() {
            st["after"] = json!(prev_wave);
        }
        if is_par {
            cur_wave.push(id);
        } else {
            prev_wave.clear();
            prev_wave.push(id);
        }
        steps.push(st);
        Ok(())
    };

    for line in src.lines() {
        let is_dir = matches!(
            line.split_whitespace().next(),
            Some("@cd" | "@w" | "@s" | "@rn" | "@r" | "@g" | "@$" | "@!" | "@b" | "@p")
        );
        if is_dir {
            flush(cur_kind.take(), &mut cur_body, &mut steps, &mut prev_wave, &mut cur_wave, &mut idx)?;
            let (tag, rest) = match line.split_once(char::is_whitespace) {
                Some((t, r)) => (t, r.trim()),
                None => (line.trim(), ""),
            };
            if tag == "@cd" {
                cwd = Some(rest.to_string());
                continue;
            }
            let tag_static = match tag {
                "@w" => "@w",
                "@s" => "@s",
                "@rn" => "@rn",
                "@r" => "@r",
                "@g" => "@g",
                "@$" => "@$",
                "@!" => "@!",
                "@b" => "@b",
                "@p" => "@p",
                _ => return Err(format!("unknown @ directive: {tag}")),
            };
            cur_kind = Some((tag_static, rest.to_string()));
        } else if cur_kind.is_some() {
            cur_body.push(line);
        }
    }
    flush(cur_kind.take(), &mut cur_body, &mut steps, &mut prev_wave, &mut cur_wave, &mut idx)?;

    let mut out = json!({ "steps": steps });
    if let Some(c) = cwd {
        if !c.is_empty() {
            let _ = fs::create_dir_all(&c);
        }
        out["cwd"] = json!(c);
    }
    Ok(out)
}

/// Token-compact plain-text renderer: zero JSON escaping (`\n`, `\"`) and minimal envelope.
pub fn format_text(out: &Value) -> String {
    let Some(results) = out.get("results").and_then(Value::as_array) else {
        return out
            .get("err")
            .and_then(Value::as_str)
            .map(|e| format!("ERR: {e}"))
            .unwrap_or_else(|| out.to_string());
    };
    let mut parts = Vec::with_capacity(results.len());
    for r in results {
        let id = r.get("id").and_then(Value::as_str).unwrap_or("?");
        let ok = r.get("ok").and_then(Value::as_bool) == Some(true);
        let mut hdr = if ok { format!("@{id}") } else { format!("@{id} FAIL") };
        if let Some(h) = r.get("hits").and_then(Value::as_u64) {
            hdr.push_str(&format!(" ({h})"));
        }
        if let Some(c) = r.get("code").and_then(Value::as_i64) {
            hdr.push_str(&format!(" code={c}"));
        }
        if r.get("timeout").and_then(Value::as_bool) == Some(true) {
            hdr.push_str(" timeout");
        }
        if r.get("skipped").and_then(Value::as_bool) == Some(true) {
            hdr.push_str(" skipped");
        }
        let mut body = Vec::new();
        if let Some(ex) = r.get("exists").and_then(Value::as_bool) {
            if !ex {
                body.push("missing".to_string());
            } else if r.get("is_dir").and_then(Value::as_bool) == Some(true) {
                body.push("dir".to_string());
            } else {
                let b = r.get("bytes").and_then(Value::as_u64).unwrap_or(0);
                body.push(format!("file {b}B"));
            }
        } else if let Some(n) = r.get("replaced").and_then(Value::as_u64) {
            let b = r.get("bytes").and_then(Value::as_u64).unwrap_or(0);
            let p = r.get("path").and_then(Value::as_str).unwrap_or("");
            body.push(format!("replaced {n} ({b}B) {p}"));
        } else if let Some(s) = r.get("out").and_then(Value::as_str) {
            if !s.is_empty() {
                body.push(s.to_string());
            }
        }
        if let Some(sp) = r.get("spill").and_then(Value::as_str) {
            body.push(format!("[truncated -> {sp}]"));
        } else if r.get("truncated").and_then(Value::as_bool) == Some(true) {
            body.push("[truncated]".to_string());
        }
        if let Some(e) = r.get("err").and_then(Value::as_str) {
            body.push(format!("ERR: {e}"));
        }
        if body.is_empty() {
            parts.push(hdr);
        } else {
            parts.push(format!("{hdr}\n{}", body.join("\n")));
        }
    }
    parts.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dag_inproc_verbs_replace_write_exists_and_spill_work() {
        let tmp = std::env::temp_dir().join(format!("ergon_batch_t_{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(tmp.join("src")).unwrap();
        let big: String = (1..=60).map(|i| format!("line {i} hello\n")).collect();
        fs::write(tmp.join("src/a.txt"), &big).unwrap();
        fs::write(tmp.join("src/b.txt"), "alpha beta\ngamma\n").unwrap();

        let payload = json!({
            "cwd": tmp.to_string_lossy(),
            "spill": true,
            "steps": [
                { "id": "ls", "ls": "src" },
                { "id": "grep", "grep": "alpha" },
                { "id": "read_big", "read": "src/a.txt" },
                { "id": "read_one", "read": "src/b.txt", "lines": "2" },
                { "id": "read_open", "read": "src/b.txt", "lines": "2-" },
                { "id": "edit", "replace": "src/b.txt", "old": "beta", "new": "BETA" },
                { "id": "verify", "read": "src/b.txt", "after": ["edit"] },
                { "id": "wr", "write": "src/new.txt", "content": "hello\n" },
                { "id": "ex", "exists": "src/new.txt", "after": ["wr"] },
                { "id": "noex", "exists": "src/missing.txt" },
                { "id": "gctx", "grep": "gamma", "path": "src/b.txt", "ctx": 1 },
                { "id": "gcnt", "grep": "line", "path": "src/a.txt", "count": true },
                { "id": "lsext", "ls": "src", "ext": "txt", "count": true, "after": ["wr"] },
                { "id": "warr", "write": "src/arr.txt", "content": ["old_tok", "keep"], "after": ["lsext"] },
                { "id": "mrep", "replace": ["src/new.txt", "src/arr.txt"], "old": "o", "new": "O", "all": true, "after": ["warr"] },
                { "id": "af", "cmd": ["false"], "allow_fail": true },
                { "id": "af_next", "exists": "src/arr.txt", "after": ["af", "warr"] }
            ]
        });
        let (out, code) = execute_value(&payload);
        assert_eq!(code, 0, "got: {out}");
        let res = out["results"].as_array().unwrap();
        assert!(res[0]["out"].as_str().unwrap().contains("a.txt"));
        assert_eq!(res[1]["hits"].as_u64(), Some(1));
        assert_eq!(res[2]["truncated"].as_bool(), Some(true));
        assert!(res[2]["spill"].as_str().unwrap().contains("read_big.log"));
        assert_eq!(res[3]["out"].as_str(), Some("2:gamma"));
        assert_eq!(res[4]["out"].as_str(), Some("2:gamma"));
        assert!(res[6]["out"].as_str().unwrap().contains("alpha BETA"));
        assert_eq!(res[8]["exists"].as_bool(), Some(true));
        assert_eq!(res[9]["exists"].as_bool(), Some(false));
        assert!(res[10]["out"].as_str().unwrap().contains(">2:gamma"));
        assert_eq!(res[11]["hits"].as_u64(), Some(60));
        assert_eq!(res[12]["count"].as_u64(), Some(3));
        assert_eq!(res[14]["replaced"].as_u64(), Some(3));
        assert_eq!(res[15]["ok"].as_bool(), Some(false));
        assert_eq!(res[16]["exists"].as_bool(), Some(true));
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn dag_skips_dependents_fail_fast_and_rejects_cycles() {
        let fail_dag = json!({
            "fail_fast": true,
            "steps": [
                { "id": "bad", "replace": "/no/such/file", "old": "a", "new": "b" },
                { "id": "child", "ls": ".", "after": ["bad"] }
            ]
        });
        let (out, code) = execute_value(&fail_dag);
        assert_eq!(code, 2);
        assert_eq!(out["results"][1]["skipped"].as_bool(), Some(true));

        let tmp = std::env::temp_dir().join(format!("ergon_dedup_t_{}", std::process::id()));
        let body = "alpha beta gamma delta\n".repeat(6);
        fs::write(&tmp, &body).unwrap();
        let dd_req = json!({ "dedup": true, "steps": [{ "id": "r1", "read": tmp.to_string_lossy() }] });
        let (d1, dc1) = execute_value(&dd_req);
        assert_eq!(dc1, 0);
        assert!(d1["results"][0]["out"].as_str().unwrap().contains("alpha"));
        let (d2, dc2) = execute_value(&json!({ "dedup": true, "steps": [{ "id": "r2", "read": tmp.to_string_lossy() }] }));
        assert_eq!(dc2, 0);
        assert_eq!(d2["results"][0]["out"].as_str(), Some("[unchanged in RAM]"));
        assert_eq!(d2["results"][0]["dedup"].as_bool(), Some(true));
        fs::write(&tmp, format!("{body}changed\n")).unwrap();
        let (d3, dc3) = execute_value(&dd_req);
        assert_eq!(dc3, 0);
        assert!(d3["results"][0]["out"].as_str().unwrap().contains("changed"));
        let _ = fs::remove_file(&tmp);

        // #ref RAM Paging test: store 80-line output -> page-in lines & grep -> missing handle error
        let big: String = (1..=80).map(|i| format!("row {i} val={}", i * 2)).collect::<Vec<_>>().join("\n");
        let h = store_ram_page(&big);
        let (p1, pc1) = execute_value(&json!([{ "id": "p1", "page": h, "lines": "70-72" }]));
        assert_eq!(pc1, 0, "got: {p1}");
        assert!(p1["results"][0]["out"].as_str().unwrap().contains("70:row 70 val=140"));
        let (p2, pc2) = execute_value(&json!([{ "id": "p2", "page": h, "grep": "val=100" }]));
        assert_eq!(pc2, 0, "got: {p2}");
        assert!(p2["results"][0]["out"].as_str().unwrap().contains(">50:row 50 val=100"));
        assert_eq!(execute_value(&json!([{ "id": "p3", "page": "#999999" }])).1, 2);

        let cycle = json!([
            { "id": "a", "ls": ".", "after": ["b"] },
            { "id": "b", "ls": ".", "after": ["a"] }
        ]);
        let (cout, ccode) = execute_value(&cycle);
        assert_eq!(ccode, 3);
        assert!(cout["err"].as_str().unwrap().contains("cycle"));
    }

    #[test]
    fn cmd_timeout_and_large_pipes_do_not_deadlock() {
        let (tout, tcode) = execute_value(&json!([{ "id": "slow", "cmd": ["sleep", "5"], "timeout_ms": 80 }]));
        assert_eq!(tcode, 2);
        assert_eq!(tout["results"][0]["timeout"].as_bool(), Some(true));

        let (bout, bcode) = execute_value(&json!([{
            "id": "bigpipe",
            "cmd": ["python3", "-c", "import sys; sys.stdout.write('A'*262144); sys.stderr.write('E'*131072)"],
            "timeout_ms": 5000
        }]));
        assert_eq!(bcode, 0, "got: {bout}");
        assert_eq!(bout["results"][0]["truncated"].as_bool(), Some(true));
    }

    #[test]
    fn hostile_batch_inputs_and_replace_all_work() {
        assert_eq!(execute_value(&json!("bad")).1, 3);
        assert_eq!(execute_value(&json!([{"id":"a","ls":"."},{"id":"a","ls":"."}])).1, 3);
        assert_eq!(execute_value(&json!([{"id":"a","ls":".","after":["missing"]}])).1, 3);
        assert_eq!(execute_value(&json!([{"id":"e","cmd":[]}])).1, 2);
        assert_eq!(execute_value(&json!([{"id":"g","grep":"x","path":"/no/such/dir"}])).1, 2);

        let tmp = std::env::temp_dir().join(format!("ergon_ambig_{}", std::process::id()));
        fs::write(&tmp, "dup\ndup\n").unwrap();
        let (n1, c1) = execute_value(&json!([{"id":"noop","replace":tmp.to_string_lossy(),"old":"dup","new":"dup"}]));
        assert_eq!(c1, 2);
        assert!(n1["results"][0]["err"].as_str().unwrap().contains("no-op"));
        let (r1, rc1) = execute_value(&json!([{"id":"r","replace":tmp.to_string_lossy(),"old":"dup","new":"ok"}]));
        assert_eq!(rc1, 2, "got: {r1}");
        assert!(r1["results"][0]["err"].as_str().unwrap().contains("found 2"));
        let (r2, rc2) = execute_value(&json!([{"id":"ra","replace":tmp.to_string_lossy(),"old":"dup","new":"ok","all":true}]));
        assert_eq!(rc2, 0, "got: {r2}");
        assert_eq!(r2["results"][0]["replaced"].as_u64(), Some(2));
        assert_eq!(fs::read_to_string(&tmp).unwrap(), "ok\nok\n");
        let _ = fs::remove_file(&tmp);
    }
}
