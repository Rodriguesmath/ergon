lang: 1
effects: [exec:echo*]
parallel [
  a: exec echo "alpha"
  b: exec echo "beta"
] -> rs
assert $rs.a.code == 0
assert $rs.b.code == 0
return {a: $rs.a.code, b: $rs.b.code}
