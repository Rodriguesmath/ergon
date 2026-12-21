import json

with open("in.json") as f:
    data = json.load(f)

with open("out.txt", "w") as f:
    f.write(data["version"])
