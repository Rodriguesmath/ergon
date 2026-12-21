import shutil

with open("a.txt", "w") as f:
    f.write("ergon")

shutil.copyfile("a.txt", "b.txt")

with open("a.txt") as f:
    n = len(f.read())

with open("n.txt", "w") as f:
    f.write(str(n))
