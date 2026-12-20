lang: 1
effects: [exec:/bin/echo*]
exec /bin/echo ok -> x
assert $y == 0
return 0
