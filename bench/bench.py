#!/usr/bin/env python3
"""Harness minimo ergon vs python. Uso: bench.py [lang...]  (default: ergon python)
Candidatos: cand/<lang>/<id>.{e,py}  (escritos pelo LLM; refs incluidas p/ smoke).
Mede: passou?, bytes, tokens~ (proxy regex), ms. Sem LLM aqui."""
import json, os, re, subprocess, sys, tempfile, time, shutil
HERE = os.path.dirname(os.path.abspath(__file__))
ERGON = os.path.join(HERE, "..", "target", "release", "ergon")
tok = lambda s: len(re.findall(r"[A-Za-z]+|\d+|\n|[^\sA-Za-z\d]", s))
rd = lambda d, f: open(os.path.join(d, f)).read()
# id: (prompt, setup{file:content}, check(dir)->bool)
TASKS = {
 "t1": ("Leia version de in.json e escreva em out.txt.",
        {"in.json": '{"version":"1.2.3"}'}, lambda d: rd(d, "out.txt") == "1.2.3"),
 "t2": ("Rode 'echo alpha' e 'echo beta' em paralelo; escreva os dois stdout (um por linha, ordem a,b) em out.txt.",
        {}, lambda d: rd(d, "out.txt").split() == ["alpha", "beta"]),
 "t3": ("Escreva 'ergon' em a.txt, copie para b.txt, e escreva em n.txt o tamanho do conteudo.",
        {}, lambda d: rd(d, "b.txt") == "ergon" and rd(d, "n.txt").strip() == "5"),
 "t4": ("Leia lista.json (array de numeros), escreva em out.txt o numero de itens.",
        {"lista.json": "[3,1,4,1,5]"}, lambda d: rd(d, "out.txt").strip() == "5"),
}
def run(lang, tid):
    ext = "e" if lang == "ergon" else "py"
    src = os.path.join(HERE, "cand", lang, f"{tid}.{ext}")
    if not os.path.exists(src): return None
    d = tempfile.mkdtemp()
    for f, c in TASKS[tid][1].items(): open(os.path.join(d, f), "w").write(c)
    shutil.copy(src, d)
    cmd = [ERGON, "run", f"{tid}.e", "-y"] if lang == "ergon" else [sys.executable, f"{tid}.py"]
    t = time.time()
    try: p = subprocess.run(cmd, cwd=d, capture_output=True, text=True, stdin=subprocess.DEVNULL, timeout=30); rc = p.returncode
    except subprocess.TimeoutExpired: rc = -9
    ms = (time.time() - t) * 1000
    try: ok = rc == 0 and TASKS[tid][2](d)
    except Exception: ok = False
    s = open(src).read()
    return ok, len(s), tok(s), ms
if __name__ == "__main__":
    argv = sys.argv[1:]
    passk = 1
    if "--passk" in argv:
        i = argv.index("--passk")
        passk = max(1, int(argv[i + 1]))
        argv = argv[:i] + argv[i + 2:]
    langs = argv or ["ergon", "python"]
    print("prompts:"); [print(f"  {k}: {v[0]}") for k, v in TASKS.items()]
    tot = {l: [0, 0, 0, 0] for l in langs}
    print(f"{'task':5}" + "".join(f"{l:>26}" for l in langs))
    for tid in TASKS:
        row = f"{tid:5}"
        for l in langs:
            runs = [run(l, tid) for _ in range(passk)]
            if runs[0] is None: row += f"{'-':>26}"; continue
            all_ok = all(r[0] for r in runs)
            avg_ms = sum(r[3] for r in runs) / passk
            t = runs[0][2]
            tot[l][0] += runs[0][0]; tot[l][1] += t; tot[l][2] += 1; tot[l][3] += all_ok
            lbl = ("PASS" if all_ok else "FAIL") + (f"^{passk}" if passk > 1 else "")
            row += f"{lbl+f' {t}tok {avg_ms:.0f}ms':>26}"
        print(row)
    for l, (p, t, n, pk) in tot.items():
        extra = f", pass^{passk}: {pk}/{n}" if passk > 1 else ""
        print(f"{l}: {p}/{n} pass, {t} tok~ total{extra}")
