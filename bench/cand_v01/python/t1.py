import json
from pathlib import Path

data = json.loads(Path("in.json").read_text())
Path("out.txt").write_text(data["version"])
