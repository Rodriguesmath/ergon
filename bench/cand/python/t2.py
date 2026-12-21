import subprocess
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

cmds = ["echo alpha", "echo beta"]


def run(cmd):
    return subprocess.run(cmd, shell=True, capture_output=True, text=True).stdout.strip()


with ThreadPoolExecutor(max_workers=2) as ex:
    results = list(ex.map(run, cmds))

Path("out.txt").write_text("\n".join(results))
