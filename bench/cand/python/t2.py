import subprocess as s
from concurrent.futures import ThreadPoolExecutor as T
with T() as x: r=list(x.map(lambda w:s.run(["echo",w],capture_output=True,text=True).stdout,["alpha","beta"]))
open("out.txt","w").write("".join(r))
