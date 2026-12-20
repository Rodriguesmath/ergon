lang: 1
effects: [exec:false*]
exec false -> r
assert $r.code == 0
return "nunca"
