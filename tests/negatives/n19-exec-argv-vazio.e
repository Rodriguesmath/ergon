lang: 1
effects: [write:cfg.json, read:cfg.json, exec]
write cfg.json = "{\"arr\": []}"
read cfg.json | .arr -> xs
exec $xs
return 0
