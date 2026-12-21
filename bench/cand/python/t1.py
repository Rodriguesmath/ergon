import json
open("out.txt","w").write(json.load(open("in.json"))["version"])
