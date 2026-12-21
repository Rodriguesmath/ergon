lang: 1
effects: [exec:echo*, write:out.txt]
parallel [
 a: exec echo alpha
 b: exec echo beta
] -> r
write out.txt = $r.a.out
write out.txt += $r.b.out
return 1
