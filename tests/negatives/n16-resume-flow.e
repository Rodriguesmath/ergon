lang: 1
effects: [exec:/bin/false*]
exec /bin/false -> f
assert $f.code == 0
return "nunca"
