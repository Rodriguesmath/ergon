import shutil
from pathlib import Path

Path("a.txt").write_text("ergon")
shutil.copyfile("a.txt", "b.txt")
Path("n.txt").write_text(str(len(Path("b.txt").read_text())))
