lang: 1
effects: [read:in.json, write:out.txt]
read in.json | . | .version -> v
write out.txt = $v
return $v
