lang: 1
effects: [write:data.txt, read:data.txt, write:copy.txt, exec:cat*]
write data.txt = "ergon conformance"
read data.txt -> raw
read data.txt | length -> n
write copy.txt = $raw
exec cat data.txt -> c
assert $n == 17
assert $n > 10
assert $c.out == "ergon conformance"
return {raw: $raw, n: $n}
