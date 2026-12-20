lang: 1
effects: [exec:echo*, write:out/x.txt]
exec echo "wal" -> a
write out/x.txt = "wal"
return {code: $a.code}
