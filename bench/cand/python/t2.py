import subprocess

pa = subprocess.Popen(["echo", "alpha"], stdout=subprocess.PIPE, text=True)
pb = subprocess.Popen(["echo", "beta"], stdout=subprocess.PIPE, text=True)
outa, _ = pa.communicate()
outb, _ = pb.communicate()

with open("out.txt", "w") as f:
    f.write(outa.strip() + "\n" + outb.strip() + "\n")
