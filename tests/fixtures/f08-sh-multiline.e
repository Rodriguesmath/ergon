lang: 1
effects: [exec:/bin/sh*]
exec /bin/sh -c "echo one; echo two" -> r
assert $r.code == 0
assert $r.out contains "two"
assert not $r.out contains "three"
return $r.out
