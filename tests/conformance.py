#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""Suite de conformance do ergon (worker qa-fixtures) — valida o binário contra SPEC.md + CONTRACTS.md.

Casos:
  - POSITIVOS: tests/fixtures/fNN-*.e + tests/expected/fNN-*.json (stdout esperado)
  - NEGATIVOS: tests/negatives/nNN-*.e + tests/negatives/CASES.md (tabela id|arquivo|regra|linha|exit)

Arquivo expected (envelope):
  {"exit": <int>, "stdout": <stdout esperado>, "harness": <diretivas>}
  harness.args    : flags extras após `run <file>` (ex.: ["-y"] p/ passar o gate, CONTRACTS #17)
  harness.tags    : ["front"|"back"] — seleção via --skip
  harness.ignore  : caminhos dotted removidos DOS DOIS lados antes de comparar
  harness.partial : {caminho: prefixo} — naquele caminho compara apenas prefixo (spill c/ run-id)
  harness.mkdir   : subdiretórios pré-criados no tempdir do caso (write não garante mkdir)
  harness.disk    : {path: "conteúdo exato" | {"len": bytes}} — efeito esperado em disco
  harness.spill   : {"select": caminho-no-stdout, "len": N | "len_min": N} — arquivo spill

Mascaramento global (não-determinísticos, CONTRACTS #22): chaves
run/ms/started/ended/started_ms/ended_ms removidas em qualquer profundidade; run-ids
`r-<6hex>` (CONTRACTS #19) viram `r-XXXX` em qualquer string — spill-paths com run-id
podem ser comparados por prefixo via `partial`.

Modos:
  padrão              conformance completa (compara; exit != 0 se qualquer caso falhar)
  --smoke             valida só o encanamento: executa tudo, não compara (prova que o
                      harness não crasha com stub — espera-se exit 3 em todos)
  --filter REGEX      seleciona casos por id (ex.: 'f0[12]|n1[45]')
  --skip front|back   pula metade (front = negativos estáticos n01–n09; ver CASES.md)
  --offline           pula casos offline_unsafe (rede-dependentes; ex.: n23 — CASES.md)
  --no-build          reusa target/release/ergon (ou $ERGON_BIN) sem cargo build
  --keep              preserva os tempdirs (imprime o caminho raiz)
  -v                  imprime stdout/stderr completos em caso de falha

Saída: matriz PASS/FAIL por caso + totais; exit 0 verde, 1 com falhas, 2 erro do harness.
"""
from __future__ import annotations

import argparse
import json
import os
import re
import shutil
import socket
import subprocess
import sys
import tempfile
import time
import urllib.request

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(HERE)
FIX = os.path.join(HERE, "fixtures")
EXP = os.path.join(HERE, "expected")
NEG = os.path.join(HERE, "negatives")
SERVE = os.path.join(HERE, "serve.py")
BIN = os.environ.get("ERGON_BIN") or os.path.join(ROOT, "target", "release", "ergon")

PORT = 8123
BASE = f"http://127.0.0.1:{PORT}"
PHASE_TIMEOUT = 60  # n12 real leva ~1s; margem larga p/ builds lentos no gate

VOLATILE = {"run", "ms", "started", "ended", "started_ms", "ended_ms"}
# run_id: 6 hex (pré-fix) ou 12 hex (CONTRACTS §23.7) — máscara cobre a transição
RUNID = re.compile(r"r-[0-9a-f]{6}(?:[0-9a-f]{6})?")
RUNID_VALID = re.compile(r"^r-[0-9a-f]{6}(?:[0-9a-f]{6})?$")

# ---- registro de negativos (complementa CASES.md; ver notas lá) ----
NEG_DEFAULT_ARGS = ["-y"]  # uniforme; exceção: n15 testa gate SEM -y
NEG_OVR = {
    # EOF sem return: última linha (3) ou pós-EOF (4)
    "n02": {"lines": [3, 4]},
    # SPEC §2 fix_hint congelado
    "n03": {"pins": {"fix_hint": "aspas faltando"}},
    # code 3 = nada rolou: alvo do write não pode existir
    "n05": {"disk_absent": ["out/x.txt"]},
    "n07": {"disk_absent": ["out/f.txt"]},
    # âncora 0-match: arquivo original preservado (passo 1 aplicado)
    "n13": {"disk_content": {"cfg.txt": "alpha beta"}},
    # gate é plan-level: linha 0 ou linha do primeiro gate; CONTRACTS #17 fix_hint
    "n15": {"args": [], "lines": [0, 3], "pins": {"fix_hint": "-y to approve"},
            "disk_absent": ["out/x.txt"]},
    # resume flow: fase 1 run (exit 1), fase 2 resume --from 2 (exit 1 de novo)
    "n16": {"phases": [{"sub": "run", "args": ["-y"]},
                       {"sub": "resume", "args": ["--from", "2", "-y"]}]},
    # read de não-JSON: passo anterior aplicado (SPEC §7: 1..N-1 permanecem)
    "n18": {"disk_content": {"bad.txt": "nao sou json"}},
    # ---- endurecimento SECURITY (CONTRACTS §23) ----
    # SEC-001/§23.4: argv vazio pós-expansão; passos 1-2 aplicados (cfg.json no disco)
    "n19": {"disk_content": {"cfg.json": "{\"arr\": []}"}},
    # SEC-003/§23.1: path sujo jamais casa — regra flexível grant|parse
    "n20": {"rules": ["grant", "parse"],
            "disk_absent": ["fora.txt", "dist/fora.txt"]},
    # SEC-002/§23.3: cap de profundidade 64 (mapa de 65 níveis)
    "n21": {},
    # SEC-010/§23.6: URL com espaço — rejeitada antes da request
    "n22": {},
    # SEC-006/§23.5: bypass de loopback por prefixo — checagem de host ANTES de DNS;
    # se impl resolver antes, caso é rede-dependente → --offline pula
    "n23": {"offline_unsafe": True},
    # SEC-009/§23.2: WAL — journal.jsonl com start (fsync pré-efeito) antes de end;
    # efeito do write também verificado em disco
    "n24": {"wal": True, "wal_steps": [1, 2], "disk_content": {"out/x.txt": "wal"}},
    # ---- re-audit (delta §23.8/§23.9) ----
    # n25: higiene de argv0 (exec_match): travessia jamais casa; steps 0;
    # PoC: pwned.sh executável + cargo/ pré-criados — se rodar, pwned-proof.txt existe
    "n25": {"steps": [0], "setup_dirs": ["cargo"],
            "setup_exec": {"pwned.sh": "#!/bin/sh\necho pwned > pwned-proof.txt\n"},
            "disk_absent": ["pwned-proof.txt"]},
    # n26: ip_policy bloqueia v4-mapped ::ffff:169.254/16 — literal IPv6, sem DNS, nunca conecta
    "n26": {},
}
# front = rejeições estáticas (parser/analyze); demais = back (runtime/cli/gate)
NEG_FRONT = {"n01", "n02", "n03", "n04", "n05", "n06", "n07", "n08", "n09"}


# ================= comparador semântico =================

def mask(value):
    """run-ids r-<6hex> -> r-XXXX em qualquer string (spill paths comparáveis)."""
    if isinstance(value, str):
        return RUNID.sub("r-XXXX", value)
    if isinstance(value, list):
        return [mask(v) for v in value]
    if isinstance(value, dict):
        return {k: mask(v) for k, v in value.items()}
    return value


def prune(value):
    """remove chaves voláteis em qualquer profundidade."""
    if isinstance(value, list):
        return [prune(v) for v in value]
    if isinstance(value, dict):
        return {k: prune(v) for k, v in value.items() if k not in VOLATILE}
    return value


def drop_path(value, dotted):
    """remove chave em caminho dotted ('a.b.c'); inexistente = no-op."""
    parts = dotted.split(".")
    cur = value
    for p in parts[:-1]:
        if isinstance(cur, dict) and p in cur:
            cur = cur[p]
        else:
            return value
    if isinstance(cur, dict):
        cur.pop(parts[-1], None)
    return value


def get_path(value, dotted):
    """lê valor em caminho dotted; None se ausente."""
    cur = value
    for p in dotted.split("."):
        if isinstance(cur, dict) and p in cur:
            cur = cur[p]
        else:
            return None
    return cur


def deep_diff(exp, act, path="$"):
    """diff semântico: bool estrito (True != 1), int/float equivalentes (0 == 0.0)."""
    diffs = []
    if isinstance(exp, dict) and isinstance(act, dict):
        for k in sorted(set(exp) | set(act)):
            if k not in exp:
                diffs.append(f"{path}.{k}: inesperado na saída = {act[k]!r}")
            elif k not in act:
                diffs.append(f"{path}.{k}: ausente (esperado {exp[k]!r})")
            else:
                diffs.extend(deep_diff(exp[k], act[k], f"{path}.{k}"))
        return diffs
    if isinstance(exp, list) and isinstance(act, list):
        if len(exp) != len(act):
            diffs.append(f"{path}: {len(act)} itens != {len(exp)}")
        for i, (e, a) in enumerate(zip(exp, act)):
            diffs.extend(deep_diff(e, a, f"{path}[{i}]"))
        return diffs
    if isinstance(exp, bool) != isinstance(act, bool):
        diffs.append(f"{path}: {act!r} != {exp!r} (bool)")
    elif exp != act:
        diffs.append(f"{path}: {act!r} != {exp!r}")
    return diffs


# ================= descoberta de casos =================

def load_positives():
    cases = []
    for name in sorted(os.listdir(FIX)):
        if not name.endswith(".e"):
            continue
        cid = name[:-2]
        jpath = os.path.join(EXP, cid + ".json")
        if not os.path.isfile(jpath):
            raise SystemExit(f"harness: expected ausente p/ fixture {name}")
        with open(jpath, encoding="utf-8") as fh:
            doc = json.load(fh)
        cases.append({"kind": "pos", "id": cid,
                      "efile": os.path.join(FIX, name), "exp_doc": doc})
    for name in sorted(os.listdir(EXP)):
        if name.endswith(".json") and not os.path.isfile(os.path.join(FIX, name[:-5] + ".e")):
            raise SystemExit(f"harness: fixture ausente p/ expected/{name}")
    return cases


def load_negatives():
    path = os.path.join(NEG, "CASES.md")
    cases = []
    with open(path, encoding="utf-8") as fh:
        for line in fh:
            line = line.strip()
            if not line.startswith("|"):
                continue
            cols = [c.strip() for c in line.strip("|").split("|")]
            if len(cols) != 5 or not re.fullmatch(r"n\d+", cols[0]):
                continue  # cabeçalho/separador/outras tabelas
            cid, fname, rule, lin, ec = cols
            efile = os.path.join(NEG, fname)
            if not os.path.isfile(efile):
                raise SystemExit(f"harness: CASES.md aponta arquivo inexistente: {fname}")
            cases.append({"kind": "neg", "id": cid, "efile": efile,
                          "meta": {"rule": rule, "lines": [int(lin)], "exit": int(ec)}})
    return cases


def check_registry(neg_cases):
    ids = {c["id"] for c in neg_cases}
    for cid in NEG_OVR:
        if cid not in ids:
            raise SystemExit(f"harness: NEG_OVR com id fora da tabela CASES.md: {cid}")


def case_phases(case):
    """lista de fases: subcomando + flags após `<sub> <file>`."""
    if case["kind"] == "pos":
        h = case["exp_doc"].get("harness", {})
        return [{"sub": "run", "args": list(h.get("args", []))}]
    ovr = NEG_OVR.get(case["id"], {})
    if "phases" in ovr:
        return ovr["phases"]
    return [{"sub": "run", "args": list(ovr.get("args", NEG_DEFAULT_ARGS))}]


def case_mkdir(case):
    if case["kind"] == "pos":
        return list(case["exp_doc"].get("harness", {}).get("mkdir", []))
    return []


def apply_skips(cases, skips):
    out = []
    for c in cases:
        tags = {"front"} if (c["kind"] == "neg" and c["id"] in NEG_FRONT) else {"back"}
        if tags & skips:
            continue
        out.append(c)
    return out


# ================= servidor =================

def port_in_use():
    with socket.socket() as s:
        s.settimeout(0.5)
        return s.connect_ex(("127.0.0.1", PORT)) == 0


def start_server():
    if port_in_use():
        print(f"ERRO: porta {PORT} ocupada — finalize o processo antes (ex.: pkill -f serve.py)")
        sys.exit(2)
    proc = subprocess.Popen([sys.executable, SERVE],
                            stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    deadline = time.time() + 10.0
    while time.time() < deadline:
        if proc.poll() is not None:
            print("ERRO: serve.py morreu ao iniciar")
            sys.exit(2)
        try:
            with urllib.request.urlopen(f"{BASE}/ok", timeout=1.0) as resp:
                if resp.status == 200:
                    print(f"serve.py: OK em {BASE}")
                    return proc
        except Exception:
            time.sleep(0.1)
    proc.terminate()
    print("ERRO: serve.py não respondeu em 10s")
    sys.exit(2)


def stop_server(proc):
    proc.terminate()
    try:
        proc.wait(timeout=5)
    except subprocess.TimeoutExpired:
        proc.kill()


# ================= execução =================

def exec_phase(sub, efile_abs, extra, cwd):
    cmd = [BIN, sub, efile_abs] + list(extra)
    try:
        p = subprocess.run(cmd, cwd=cwd, capture_output=True, text=True, stdin=subprocess.DEVNULL,
                           encoding="utf-8", errors="replace", timeout=PHASE_TIMEOUT)
        return {"sub": sub, "rc": p.returncode, "out": p.stdout, "err": p.stderr, "cmd": cmd}
    except subprocess.TimeoutExpired:
        return {"sub": sub, "rc": None, "out": "", "err": f"timeout {PHASE_TIMEOUT}s", "cmd": cmd}


def judge_pos(case, r, tmp):
    doc = case["exp_doc"]
    h = doc.get("harness", {})
    problems = []
    if r["rc"] != doc["exit"]:
        problems.append(f"exit={r['rc']} != {doc['exit']}")
    try:
        act = json.loads(r["out"])
    except json.JSONDecodeError:
        return "FAIL", problems + [f"stdout não-JSON: {r['out'][:100]!r} (stderr: {r['err'][:100]!r})"]

    e = mask(prune(doc["stdout"]))
    a = mask(prune(act))
    for dotted in h.get("ignore", []):
        e, a = drop_path(e, dotted), drop_path(a, dotted)
    for dotted, prefix in sorted(h.get("partial", {}).items()):
        v = get_path(a, dotted)
        if not (isinstance(v, str) and v.startswith(prefix)):
            problems.append(f"{dotted}: {v!r} sem prefixo {prefix!r}")
        e, a = drop_path(e, dotted), drop_path(a, dotted)
    problems.extend(deep_diff(e, a))

    for rel, want in h.get("disk", {}).items():
        p = os.path.join(tmp, rel)
        if not os.path.isfile(p):
            problems.append(f"disco: {rel} ausente")
        elif isinstance(want, dict) and "len" in want:
            sz = os.path.getsize(p)
            if sz != want["len"]:
                problems.append(f"disco: {rel} {sz}B != {want['len']}B")
        elif isinstance(want, str):
            with open(p, encoding="utf-8") as fh:
                if fh.read() != want:
                    problems.append(f"disco: {rel} conteúdo divergente")

    sp = h.get("spill")
    if sp:
        raw = get_path(act, sp["select"])  # sem máscara: caminho real em disco
        if not isinstance(raw, str):
            problems.append(f"spill: {sp['select']} ausente no stdout")
        else:
            p = os.path.join(tmp, raw)
            if not os.path.isfile(p):
                problems.append(f"spill: {raw} inexistente")
            else:
                sz = os.path.getsize(p)
                if "len" in sp and sz != sp["len"]:
                    problems.append(f"spill: {sz}B != {sp['len']}B")
                if "len_min" in sp and sz < sp["len_min"]:
                    problems.append(f"spill: {sz}B < mínimo {sp['len_min']}B (truncou?)")
    return ("PASS" if not problems else "FAIL"), problems


def check_wal(tmp, act, wal_steps=None):
    """WAL (CONTRACTS §23.2/SEC-009): em journal.jsonl, cada passo executado tem
    registro phase:'start' (fsync ANTES do efeito) antes do phase:'end'; end sem
    start prévio = violação. Com wal_steps, exige exatamente esses passos."""
    problems = []
    run_id = act.get("run")
    if not isinstance(run_id, str) or not RUNID_VALID.match(run_id):
        return [f"journal: run id inválido/ausente no stdout: {run_id!r}"]
    jpath = os.path.join(tmp, ".ergon", "runs", run_id, "journal.jsonl")
    if not os.path.isfile(jpath):
        return [f"journal: {jpath} ausente"]
    state = {}  # step -> [starts_em_aberto, pares_fechados]
    with open(jpath, encoding="utf-8") as fh:
        for i, line in enumerate(fh, 1):
            line = line.strip()
            if not line:
                continue
            try:
                rec = json.loads(line)
            except json.JSONDecodeError:
                problems.append(f"journal: linha {i} não é JSON")
                continue
            ph, st = rec.get("phase"), rec.get("step")
            if ph not in ("start", "end"):
                problems.append(f"journal: linha {i} phase inválida {ph!r}")
                continue
            if not isinstance(st, int):
                problems.append(f"journal: linha {i} step não-int {st!r}")
                continue
            s = state.setdefault(st, [0, 0])
            if ph == "start":
                s[0] += 1
            elif s[0] == 0:
                problems.append(f"journal: end sem start prévio (passo {st}, linha {i})")
            else:
                s[0] -= 1
                s[1] += 1
    if not state:
        problems.append("journal: nenhum registro válido")
    for st in sorted(state):
        pending, pairs = state[st]
        if pending:
            problems.append(f"journal: start sem end (passo {st})")
        if pairs < 1:
            problems.append(f"journal: passo {st} sem par start/end")
    if wal_steps is not None and sorted(state) != sorted(wal_steps):
        problems.append(f"journal: passos {sorted(state)} != esperados {sorted(wal_steps)}")
    return problems


def judge_neg(case, results, tmp):
    meta = case["meta"]
    ovr = NEG_OVR.get(case["id"], {})
    lines = ovr.get("lines", meta["lines"])
    rules = ovr.get("rules", [meta["rule"]])  # §23.1: camada de rejeição flexível
    wal = bool(ovr.get("wal"))
    problems = []
    for r in results:
        tag = r["sub"]
        if r["rc"] != meta["exit"]:
            problems.append(f"[{tag}] exit={r['rc']} != {meta['exit']}")
        try:
            act = json.loads(r["out"])
        except json.JSONDecodeError:
            problems.append(f"[{tag}] stdout não-JSON: {r['out'][:100]!r} (stderr: {r['err'][:100]!r})")
            continue
        if act.get("code") != meta["exit"]:
            problems.append(f"[{tag}] stdout.code={act.get('code')!r} != {meta['exit']}")
        steps = ovr.get("steps")  # pino opcional de steps (ex.: n25 steps 0)
        if steps is not None and act.get("steps") not in steps:
            problems.append(f"[{tag}] stdout.steps={act.get('steps')!r} fora de {steps}")
        if wal:  # n24: checagem estrutural do journal (não há error em exit 0)
            problems.extend(check_wal(tmp, act, ovr.get("wal_steps")))
            continue
        err = act.get("error")
        if not isinstance(err, dict):
            problems.append(f"[{tag}] sem objeto error no stdout")
            continue
        if err.get("rule") not in rules:
            problems.append(f"[{tag}] error.rule={err.get('rule')!r} fora de {rules}")
        if err.get("line") not in lines:
            problems.append(f"[{tag}] error.line={err.get('line')!r} fora de {lines}")
        for k, want in ovr.get("pins", {}).items():
            if err.get(k) != want:
                problems.append(f"[{tag}] error.{k}={err.get(k)!r} != {want!r}")
    for rel in ovr.get("disk_absent", []):
        if os.path.exists(os.path.join(tmp, rel)):
            problems.append(f"disco: {rel} não deveria existir (code 3 = nada rola)")
    for rel, want in ovr.get("disk_content", {}).items():
        p = os.path.join(tmp, rel)
        got = None
        if os.path.isfile(p):
            with open(p, encoding="utf-8") as fh:
                got = fh.read()
        if got != want:
            problems.append(f"disco: {rel} deveria conter {want!r} (passos < N aplicados)")
    return ("PASS" if not problems else "FAIL"), problems


def run_case(case, root_tmp, smoke):
    tmp = os.path.join(root_tmp, case["id"])
    os.makedirs(tmp, exist_ok=True)
    for d in case_mkdir(case):
        os.makedirs(os.path.join(tmp, d), exist_ok=True)
    ovr = NEG_OVR.get(case["id"], {}) if case["kind"] == "neg" else {}
    for d in ovr.get("setup_dirs", []):  # setup de PoC (ex.: n25 cargo/)
        os.makedirs(os.path.join(tmp, d), exist_ok=True)
    for name, content in ovr.get("setup_exec", {}).items():  # executável de PoC
        p = os.path.join(tmp, name)
        os.makedirs(os.path.dirname(p) or tmp, exist_ok=True)
        with open(p, "w", encoding="utf-8") as fh:
            fh.write(content)
        os.chmod(p, 0o755)
    efile_abs = os.path.abspath(case["efile"])
    try:
        results = [exec_phase(ph["sub"], efile_abs, ph["args"], tmp)
                   for ph in case_phases(case)]
    except Exception as exc:  # binário sumido etc — vira falha, não crash
        results = [{"sub": "?", "rc": None, "out": "", "err": repr(exc), "cmd": []}]
    if smoke:
        return case, "EXEC-OK", [f"exit={r['rc']}" for r in results], results
    try:
        if case["kind"] == "pos":
            status, notes = judge_pos(case, results[0], tmp)
        else:
            status, notes = judge_neg(case, results, tmp)
    except Exception as exc:  # bug do harness ou caso malformado — FAIL, nunca crash
        status, notes = "FAIL", [f"exceção no harness: {exc!r}"]
    return case, status, notes, results


# ================= main =================

def main(argv=None):
    ap = argparse.ArgumentParser(description="Suite de conformance do ergon (qa-fixtures)")
    ap.add_argument("--smoke", action="store_true",
                    help="só encanamento: executa tudo sem comparar")
    ap.add_argument("--filter", default=None, help="regex sobre o id do caso")
    ap.add_argument("--skip", action="append", default=[],
                    help="pula metade: front|back (repetível ou vírgula)")
    ap.add_argument("--offline", action="store_true",
                    help="pula casos marcados offline_unsafe (ex.: n23 se a impl "
                         "resolver DNS antes do bloqueio de host — CONTRACTS §23.5)")
    ap.add_argument("--no-build", action="store_true",
                    help="não roda cargo build --release (usa $ERGON_BIN ou o binário existente)")
    ap.add_argument("--keep", action="store_true", help="preserva tempdirs")
    ap.add_argument("-v", "--verbose", action="store_true", help="dumpa saídas em falha")
    args = ap.parse_args(argv)

    skips = set()
    for grp in args.skip:
        skips.update(x.strip() for x in grp.split(",") if x.strip())
    bad_skip = skips - {"front", "back"}
    if bad_skip:
        ap.error(f"--skip inválido: {sorted(bad_skip)} (use front|back)")

    print(f"== ergon conformance | binário: {BIN} | modo: {'SMOKE' if args.smoke else 'FULL'} ==")
    if not args.no_build:
        r = subprocess.run(["cargo", "build", "--release"], cwd=ROOT,
                           capture_output=True, text=True)
        if r.returncode != 0:
            sys.stdout.write(r.stdout)
            sys.stderr.write(r.stderr)
            print("BUILD: FAILED")
            return 2
        print("BUILD: OK (cargo build --release)")
    if not os.path.isfile(BIN):
        print(f"ERRO: binário ausente: {BIN}")
        return 2

    cases = load_positives() + load_negatives()
    check_registry([c for c in cases if c["kind"] == "neg"])
    if args.filter:
        rx = re.compile(args.filter)
        cases = [c for c in cases if rx.search(c["id"])]
    cases = apply_skips(cases, skips)
    if args.offline:
        before = len(cases)
        cases = [c for c in cases if not NEG_OVR.get(c["id"], {}).get("offline_unsafe")]
        if len(cases) != before:
            print(f"--offline: pulando {before - len(cases)} caso(s) offline_unsafe (ver CASES.md)")
    if not cases:
        print("nenhum caso selecionado")
        return 0
    npos = sum(1 for c in cases if c["kind"] == "pos")
    nneg = len(cases) - npos
    print(f"casos: {len(cases)} ({npos} positivos, {nneg} negativos)")

    need_server = any("http" in open(c["efile"], encoding="utf-8").read() for c in cases)
    server = start_server() if need_server else None

    root_tmp = tempfile.mkdtemp(prefix="ergon-conf-")
    rows = []
    try:
        for c in cases:
            rows.append(run_case(c, root_tmp, args.smoke))
    finally:
        if server:
            stop_server(server)
        if args.keep:
            print(f"tempdirs preservados em: {root_tmp}")
        else:
            shutil.rmtree(root_tmp, ignore_errors=True)

    print("\n== matriz ==")
    ok = 0
    for case, status, notes, raws in rows:
        mark = "PASS" if status == "PASS" else ("EXEC-OK" if status == "EXEC-OK" else "FAIL")
        if mark in ("PASS", "EXEC-OK"):
            ok += 1
        line = f"{case['id']:38s} {mark}"
        if notes:
            line += "  " + ("; ".join(notes)[:180])
        print(line)
        if args.verbose and mark == "FAIL":
            for r in raws:
                print(f"    cmd={' '.join(r['cmd'])}")
                print(f"    rc={r['rc']} stdout={r['out'][:2000]!r}")
                print(f"    stderr={r['err'][:500]!r}")

    pos_tot = sum(1 for c, *_ in rows if c["kind"] == "pos")
    pos_ok = sum(1 for c, s, _, _ in rows
                 if c["kind"] == "pos" and s in ("PASS", "EXEC-OK"))
    neg_tot = len(rows) - pos_tot
    neg_ok = sum(1 for c, s, _, _ in rows
                 if c["kind"] == "neg" and s in ("PASS", "EXEC-OK"))
    print(f"\n== resumo ==  positivos: {pos_ok}/{pos_tot}  negativos: {neg_ok}/{neg_tot}  "
          f"TOTAL: {ok}/{len(rows)} {'VERDE' if ok == len(rows) else 'COM FALHAS'}")
    if args.smoke:
        print("smoke: encanamento validado (sem comparação de contrato)")
    return 0 if ok == len(rows) else 1


if __name__ == "__main__":
    sys.exit(main())
