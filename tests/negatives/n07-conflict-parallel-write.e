lang: 1
effects: [write:out/*]
parallel [
  a: write out/f.txt = "um"
  b: write out/f.txt = "dois"
] -> rs
return 0
