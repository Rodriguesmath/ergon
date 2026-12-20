lang: 1
effects: [exec:/bin/false*]
exec /bin/false -> r
assert $r.code == 0
return "nunca"
