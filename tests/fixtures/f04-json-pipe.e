lang: 1
effects: [write:cfg.json, read:cfg.json]
write cfg.json = "{\"tag\": \"v1.2.3\", \"ok\": true}"
read cfg.json | .tag -> v
assert $v == "v1.2.3"
assert $v like "v*"
return $v
