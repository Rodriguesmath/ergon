lang: 1
effects: [exec:/bin/echo*]
parallel [
  a: exec /bin/echo "alpha"
  b: exec /bin/echo "beta"
] -> rs
assert $rs.a.code == 0
assert $rs.b.code == 0
return {a: $rs.a.code, b: $rs.b.code}
