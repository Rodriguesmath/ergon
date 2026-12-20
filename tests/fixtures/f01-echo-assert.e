lang: 1
effects: [exec:/bin/echo*]
# comentário em linha própria (SPEC §2)
exec /bin/echo "hello ergon" -> r  # comentário inline (CONTRACTS §6)
assert $r.code == 0
assert $r.out contains "hello"
exec /bin/echo "always" when true -> w
assert $w.out contains "always"
return {out: $r.out, code: $r.code}
