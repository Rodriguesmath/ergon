lang: 1
effects: [exec:sh*]
exec sh -c "echo one; echo two" -> r
assert $r.code == 0
assert $r.out contains "two"
assert not $r.out contains "three"
return $r.out
