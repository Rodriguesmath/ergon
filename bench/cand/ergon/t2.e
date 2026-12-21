lang: 1
effects: [exec:echo*, write:out.txt]
parallel [
  a: exec echo alpha
  b: exec echo beta
] -> rs
write out.txt = $rs.a.out
write out.txt += $rs.b.out
return {a: $rs.a.out, b: $rs.b.out}
