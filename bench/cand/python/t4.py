import json

with open("lista.json") as f:
    data = json.load(f)

with open("out.txt", "w") as f:
    f.write(str(len(data)))
