lang: 1
effects: [exec:/bin/true*, exec:/bin/false*]
exec /bin/true -> ok
exec /bin/false -> bad
exec /bin/false @retry 2 -> flaky
assert $ok.code == 0
assert $bad.code == 1
assert $flaky.code == 1
return {ok: $ok.code, bad: $bad.code, retried: $flaky.code}
