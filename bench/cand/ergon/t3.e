lang: 1
effects: [write:a.txt, write:b.txt, write:n.txt, read:a.txt]
write a.txt = "ergon"
read a.txt -> raw
write b.txt = $raw
read a.txt | length -> n
write n.txt = $n
return $n
