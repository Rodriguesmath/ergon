import json
from pathlib import Path

data = json.loads(Path("lista.json").read_text())
Path("out.txt").write_text(str(len(data)))
