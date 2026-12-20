lang: 1
effects: [exec:true*, exec:false*]
exec true -> ok
exec false -> bad
exec false @retry 2 -> flaky
assert $ok.code == 0
assert $bad.code == 1
assert $flaky.code == 1
return {ok: $ok.code, bad: $bad.code, retried: $flaky.code}
