lang: 1
effects: [write:cfg.txt, read:cfg.txt]
write cfg.txt = "timeout=30"
write cfg.txt replace "timeout=30" with "timeout=60" -> w
read cfg.txt -> c
assert $w.mode == "edit"
return $c
