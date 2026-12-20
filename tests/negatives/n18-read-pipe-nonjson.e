lang: 1
effects: [write:bad.txt, read:bad.txt]
write bad.txt = "nao sou json"
read bad.txt | .a -> x
return 0
