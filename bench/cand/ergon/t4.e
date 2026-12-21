lang: 1
effects: [read:lista.json, write:out.txt]
read lista.json | . | length -> n
write out.txt = $n
return $n
