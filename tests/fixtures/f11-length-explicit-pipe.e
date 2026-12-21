lang: 1
effects: [write:l.json, read:l.json]
write l.json = "[3,1,4,1,5]"
read l.json | length -> c
read l.json | . | length -> n
assert $c == 11
assert $n == 5
return {chars: $c, items: $n}
