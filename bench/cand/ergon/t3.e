lang: 1
effects: [write:a.txt, write:b.txt, write:n.txt, read:a.txt, read:b.txt]
write a.txt = "ergon"
read a.txt -> c
write b.txt = $c
read b.txt | length -> n
write n.txt = $n
return $n
