open("a.txt","w").write("ergon")
raw=open("a.txt").read()
open("b.txt","w").write(raw)
open("n.txt","w").write(str(len(raw)))
