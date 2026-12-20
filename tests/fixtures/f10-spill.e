lang: 1
effects: [exec:/bin/sh*, read:big.txt]
exec /bin/sh -c "head -c 3000 /dev/zero | tr '\\0' 'x' > big.txt" -> p
assert $p.code == 0
read big.txt -> s
return $s
