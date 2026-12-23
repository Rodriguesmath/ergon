//! High-throughput zero-DSL batch/DAG executor for LLM agents.
//!
//! Features:
//! - Bounded worker pool sized to hardware parallelism (`std::thread::available_parallelism`)
//! - Topological DAG execution via `"after": ["id", ...]` with cycle detection & failure skip
//! - Zero-fork/exec in-process verbs: `read`, `grep`, `ls`, atomic `replace` (`tmp+rename`)
//! - Direct `cmd` exec with optional per-step `timeout_ms` (never hangs)
//! - Automatic spill to `.ergon/spill/<id>.log` when output exceeds 40 lines / 3 KB

use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const MAX_LINES: usize = 40;
const MAX_BYTES: usize = 3000;
const MAX_GREP_FILES: usize = 2000;

struct Step {
    id: String,
    cwd: Option<String>,
    after: Vec<String>,
    timeout_ms: Option<u64>,
    raw: Value,
}

fn truncate_or_spill(id: &str, text: &str, spill_dir: Option<&Path>) -> (String, bool, Option<String>) {
    let lines: Vec<&str> = text.lines().collect();
    let over_lines = lines.len() > MAX_LINES;
    let over_bytes = text.len() > MAX_BYTES;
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
    let mut out = if over_lines { lines[..MAX_LINES].join("\n") } else { text.trim_end().to_string() };
    if out.len() > MAX_BYTES {
        let mut i = MAX_BYTES;
        while i > 0 && !out.is_char_boundary(i) {
            i -= 1;
        }
        out.truncate(i);
    }
    (out, true, spill_path)
}

fn exec_read(step: &Value, cwd: Option<&str>, id: &str, spill_dir: Option<&Path>) -> Value {
    let path_s = step.get("read").and_then(Value::as_str).unwrap_or("");
    let p = match cwd {
        Some(c) => Path::new(c).join(path_s),
        None => PathBuf::from(path_s),
    };
    match fs::read_to_string(&p) {
        Ok(content) => {
            let sliced = if let Some(lr) = step.get("lines").and_then(Value::as_str) {
                if let Some((a_s, b_s)) = lr.split_once('-') {
                    let a = a_s.trim().parse::<usize>().unwrap_or(1).max(1);
                    let b = b_s.trim().parse::<usize>().unwrap_or(usize::MAX);
                    content
                        .lines()
                        .enumerate()
                        .filter(|(i, _)| i + 1 >= a && i + 1 <= b)
                        .map(|(i, l)| format!("{}:{}", i + 1, l))
                        .collect::<Vec<_>>()
                        .join("\n")
                } else {
                    content
                }
            } else {
                content
            };
            let (out, tr, sp) = truncate_or_spill(id, &sliced, spill_dir);
            let mut v = json!({ "id": id, "ok": true, "out": out, "truncated": tr });
            if let Some(s) = sp {
                v["spill"] = json!(s);
            }
            v
        }
        Err(e) => json!({ "id": id, "ok": false, "err": e.to_string() }),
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

fn exec_grep(step: &Value, cwd: Option<&str>, id: &str, spill_dir: Option<&Path>) -> Value {
    let pat = step.get("grep").and_then(Value::as_str).unwrap_or("");
    if pat.is_empty() {
        return json!({ "id": id, "ok": false, "err": "empty grep pattern" });
    }
    let ci = step.get("ci").and_then(Value::as_bool).unwrap_or(true);
    let limit = step.get("limit").and_then(Value::as_u64).unwrap_or(40) as usize;
    let rel_root = step.get("path").and_then(Value::as_str).unwrap_or(".");
    let base = match cwd {
        Some(c) => Path::new(c).to_path_buf(),
        None => PathBuf::from("."),
    };
    let target = base.join(rel_root);
    let mut files = Vec::new();
    if target.is_file() {
        files.push(target);
    } else if target.is_dir() {
        collect_files(&target, &mut files, MAX_GREP_FILES);
        files.sort();
    } else {
        return json!({ "id": id, "ok": false, "err": format!("path not found: {}", target.display()) });
    }
    let needle = if ci { pat.to_ascii_lowercase() } else { pat.to_string() };
    let mut hits = Vec::new();
    let mut total_hits = 0usize;
    for fp in files {
        let Ok(bytes) = fs::read(&fp) else { continue };
        if bytes.len() > 1_048_576 || bytes.iter().take(512).any(|&b| b == 0) {
            continue;
        }
        let Ok(text) = std::str::from_utf8(&bytes) else { continue };
        let disp = fp.strip_prefix(&base).unwrap_or(&fp).to_string_lossy().replace('\\', "/");
        for (i, line) in text.lines().enumerate() {
            let matched = if ci {
                line.to_ascii_lowercase().contains(&needle)
            } else {
                line.contains(&needle)
            };
            if matched {
                total_hits += 1;
                if hits.len() < limit {
                    hits.push(format!("{disp}:{}:{}", i + 1, line.trim()));
                }
            }
        }
    }
    let body = hits.join("\n");
    let (out, tr, sp) = truncate_or_spill(id, &body, spill_dir);
    let mut v = json!({ "id": id, "ok": true, "hits": total_hits, "out": out, "truncated": tr });
    if let Some(s) = sp {
        v["spill"] = json!(s);
    }
    v
}

fn exec_ls(step: &Value, cwd: Option<&str>, id: &str) -> Value {
    let rel = step.get("ls").and_then(Value::as_str).unwrap_or(".");
    let limit = step.get("limit").and_then(Value::as_u64).unwrap_or(100) as usize;
    let p = match cwd {
        Some(c) => Path::new(c).join(rel),
        None => PathBuf::from(rel),
    };
    let Ok(rd) = fs::read_dir(&p) else {
        return json!({ "id": id, "ok": false, "err": format!("cannot read dir: {}", p.display()) });
    };
    let mut items: Vec<String> = rd
        .flatten()
        .map(|e| {
            let mut n = e.file_name().to_string_lossy().to_string();
            if e.path().is_dir() {
                n.push('/');
            }
            n
        })
        .collect();
    items.sort();
    let tr = items.len() > limit;
    items.truncate(limit);
    json!({ "id": id, "ok": true, "out": items.join("\n"), "truncated": tr })
}

fn exec_replace(step: &Value, cwd: Option<&str>, id: &str) -> Value {
    let rel = step.get("replace").and_then(Value::as_str).unwrap_or("");
    let Some(old_s) = step.get("old").and_then(Value::as_str) else {
        return json!({ "id": id, "ok": false, "err": "replace requires 'old' string" });
    };
    let Some(new_s) = step.get("new").and_then(Value::as_str) else {
        return json!({ "id": id, "ok": false, "err": "replace requires 'new' string" });
    };
    if old_s.is_empty() {
        return json!({ "id": id, "ok": false, "err": "'old' must be non-empty" });
    }
    let p = match cwd {
        Some(c) => Path::new(c).join(rel),
        None => PathBuf::from(rel),
    };
    let content = match fs::read_to_string(&p) {
        Ok(c) => c,
        Err(e) => return json!({ "id": id, "ok": false, "err": e.to_string() }),
    };
    let count = content.matches(old_s).count();
    if count != 1 {
        return json!({ "id": id, "ok": false, "err": format!("anchor must match exactly once (found {count})") });
    }
    let updated = content.replacen(old_s, new_s, 1);
    let tmp = p.with_extension(format!("ergon.tmp.{}", std::process::id()));
    if let Err(e) = fs::write(&tmp, &updated) {
        return json!({ "id": id, "ok": false, "err": format!("write tmp: {e}") });
    }
    if let Err(e) = fs::rename(&tmp, &p) {
        let _ = fs::remove_file(&tmp);
        return json!({ "id": id, "ok": false, "err": format!("rename: {e}") });
    }
    json!({ "id": id, "ok": true, "path": rel, "bytes": updated.len() })
}

fn exec_cmd(step: &Value, cwd: Option<&str>, id: &str, timeout_ms: Option<u64>, spill_dir: Option<&Path>) -> Value {
    let Some(cmd_arr) = step.get("cmd").and_then(Value::as_array) else {
        return json!({ "id": id, "ok": false, "err": "step must have cmd, read, grep, ls, or replace" });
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
    // Drain stdout & stderr concurrently BEFORE waiting to prevent >64KB pipe-buffer deadlock.
    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();
    let out_h = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(mut s) = stdout_pipe {
            let _ = s.read_to_end(&mut buf);
        }
        buf
    });
    let err_h = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(mut s) = stderr_pipe {
            let _ = s.read_to_end(&mut buf);
        }
        buf
    });

    let deadline = timeout_ms.map(Duration::from_millis);
    let mut timed_out = false;
    let status = if let Some(max_d) = deadline {
        let mut backoff = Duration::from_micros(100);
        loop {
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
        }
    } else {
        child.wait().ok()
    };
    let out_b = out_h.join().unwrap_or_default();
    let err_b = err_h.join().unwrap_or_default();
    if timed_out {
        return json!({ "id": id, "ok": false, "timeout": true, "err": format!("timeout after {}ms", timeout_ms.unwrap()) });
    }
    let code = status.and_then(|s| s.code()).unwrap_or(-1);
    let ms = t0.elapsed().as_secs_f64() * 1000.0;
    let (out, tr, sp) = truncate_or_spill(id, &String::from_utf8_lossy(&out_b), spill_dir);
    let err_raw = String::from_utf8_lossy(&err_b).trim().to_string();
    let mut v = json!({
        "id": id,
        "ok": code == 0,
        "code": code,
        "ms": (ms * 10.0).round() / 10.0,
        "out": out,
        "truncated": tr
    });
    if let Some(s) = sp {
        v["spill"] = json!(s);
    }
    if !err_raw.is_empty() {
        let (er, _, _) = truncate_or_spill(&format!("{id}_err"), &err_raw, spill_dir);
        v["err"] = json!(er);
    }
    v
}

fn run_step(step: &Step, spill_dir: Option<&Path>) -> Value {
    let cwd = step.cwd.as_deref();
    if step.raw.get("read").is_some() {
        exec_read(&step.raw, cwd, &step.id, spill_dir)
    } else if step.raw.get("grep").is_some() {
        exec_grep(&step.raw, cwd, &step.id, spill_dir)
    } else if step.raw.get("ls").is_some() {
        exec_ls(&step.raw, cwd, &step.id)
    } else if step.raw.get("replace").is_some() {
        exec_replace(&step.raw, cwd, &step.id)
    } else {
        exec_cmd(&step.raw, cwd, &step.id, step.timeout_ms, spill_dir)
    }
}

/// Execute a JSON batch/DAG payload (array of steps or `{cwd?, spill?, steps:[...]}`).
pub fn execute_value(val: &Value) -> (Value, i32) {
    let (default_cwd, use_spill, raw_steps) = match val {
        Value::Array(arr) => (None, false, arr.clone()),
        Value::Object(obj) => {
            let cwd = obj.get("cwd").and_then(Value::as_str).map(String::from);
            let spill = obj.get("spill").and_then(Value::as_bool).unwrap_or(false);
            let arr = obj.get("steps").and_then(Value::as_array).cloned().unwrap_or_default();
            (cwd, spill, arr)
        }
        _ => return (json!({ "ok": false, "err": "expected JSON array or {cwd?, spill?, steps:[...]}" }), 3),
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
        let timeout_ms = raw.get("timeout_ms").and_then(Value::as_u64);
        steps.push(Step { id, cwd, after, timeout_ms, raw });
    }
    // Validate dependency references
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

    while !pending.is_empty() {
        let mut ready = Vec::new();
        let mut skipped = Vec::new();
        let mut still = Vec::new();
        for idx in pending {
            let st = &steps[idx];
            if st.after.iter().all(|d| done.contains_key(d)) {
                let dep_failed = st.after.iter().any(|d| done[d].get("ok").and_then(Value::as_bool) != Some(true));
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
                            (st.id.clone(), run_step(st, sp_ref))
                        }).collect::<Vec<_>>()
                    }));
                }
                hs.into_iter().map(|h| h.join().unwrap_or_default()).collect()
            });
            for batch in wave_out {
                for (id, v) in batch {
                    done.insert(id, v);
                }
            }
        }
        pending = still;
    }

    let ordered: Vec<Value> = steps.iter().map(|st| done.remove(&st.id).unwrap()).collect();
    let all_ok = ordered.iter().all(|v| v.get("ok").and_then(Value::as_bool) == Some(true));
    (json!({ "ok": all_ok, "results": ordered }), if all_ok { 0 } else { 2 })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dag_inproc_verbs_replace_and_spill_work() {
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
                { "id": "edit", "replace": "src/b.txt", "old": "beta", "new": "BETA" },
                { "id": "verify", "read": "src/b.txt", "after": ["edit"] }
            ]
        });
        let (out, code) = execute_value(&payload);
        assert_eq!(code, 0, "got: {out}");
        let res = out["results"].as_array().unwrap();
        assert!(res[0]["out"].as_str().unwrap().contains("a.txt"));
        assert_eq!(res[1]["hits"].as_u64(), Some(1));
        assert_eq!(res[2]["truncated"].as_bool(), Some(true));
        assert!(res[2]["spill"].as_str().unwrap().contains("read_big.log"));
        assert!(res[4]["out"].as_str().unwrap().contains("alpha BETA"));
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn dag_skips_dependents_on_failure_and_rejects_cycles() {
        let fail_dag = json!([
            { "id": "bad", "replace": "/no/such/file", "old": "a", "new": "b" },
            { "id": "child", "ls": ".", "after": ["bad"] }
        ]);
        let (out, code) = execute_value(&fail_dag);
        assert_eq!(code, 2);
        assert_eq!(out["results"][1]["skipped"].as_bool(), Some(true));

        let cycle = json!([
            { "id": "a", "ls": ".", "after": ["b"] },
            { "id": "b", "ls": ".", "after": ["a"] }
        ]);
        let (cout, ccode) = execute_value(&cycle);
        assert_eq!(ccode, 3);
        assert!(cout["err"].as_str().unwrap().contains("cycle"));
    }

    #[test]
    fn cmd_timeout_triggers_cleanly() {
        let payload = json!([{ "id": "slow", "cmd": ["sleep", "5"], "timeout_ms": 80 }]);
        let (out, code) = execute_value(&payload);
        assert_eq!(code, 2);
        assert_eq!(out["results"][0]["timeout"].as_bool(), Some(true));
    }

    #[test]
    fn cmd_large_stdout_and_stderr_do_not_deadlock() {
        let payload = json!([{
            "id": "bigpipe",
            "cmd": ["python3", "-c", "import sys; sys.stdout.write('A'*262144); sys.stderr.write('E'*131072)"],
            "timeout_ms": 5000
        }]);
        let (out, code) = execute_value(&payload);
        assert_eq!(code, 0, "got: {out}");
        assert_eq!(out["results"][0]["truncated"].as_bool(), Some(true));
    }

    #[test]
    fn hostile_batch_inputs_fail_cleanly() {
        assert_eq!(execute_value(&json!("not-array-or-obj")).1, 3);
        assert_eq!(execute_value(&json!([{"id":"a","ls":"."},{"id":"a","ls":"."}])).1, 3);
        assert_eq!(execute_value(&json!([{"id":"a","ls":".","after":["missing"]}])).1, 3);
        assert_eq!(execute_value(&json!([{"id":"e","cmd":[]}])).1, 2);
        assert_eq!(execute_value(&json!([{"id":"g","grep":"x","path":"/no/such/dir"}])).1, 2);

        // Ambiguous replace anchor (2 occurrences) must be rejected without mutating file
        let tmp = std::env::temp_dir().join(format!("ergon_ambig_{}", std::process::id()));
        fs::write(&tmp, "dup\ndup\n").unwrap();
        let (rout, rcode) = execute_value(&json!([{"id":"r","replace":tmp.to_string_lossy(),"old":"dup","new":"ok"}]));
        assert_eq!(rcode, 2, "got: {rout}");
        assert!(rout["results"][0]["err"].as_str().unwrap().contains("found 2"));
        assert_eq!(fs::read_to_string(&tmp).unwrap(), "dup\ndup\n");
        let _ = fs::remove_file(&tmp);
    }
}
