lang: 1
effects: [exec:false*]
exec false -> f
assert $f.code == 0
return "nunca"
