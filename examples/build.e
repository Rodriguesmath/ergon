lang: 1
effects: [read:Cargo.toml, exec:cargo*, write:dist/*, http:status.example.com]

# estado local: 1 efeito declarado (read)
read Cargo.toml | .package.version -> ver

# build e testes em paralelo nomeado; ramos não escrevem → conflito impossível
parallel [
  build: exec cargo build --release @budget 180s
  test:  exec cargo test --release @retry 2 @budget 120s
] -> rs

# verificação é do runtime, não do modelo
assert $rs.build.code == 0
assert $rs.test.code == 0

# artefato versionado
write dist/VERSION = $ver

# reporte (https implícito no verbo; body validado no parse)
http POST status.example.com/v1/builds json {repo: "zincos", version: $ver, status: "ok"} -> r
assert $r.status == 201

# retorno tipado obrigatório; >15 linhas vira spill + referência
return {version: $ver, build_ms: $rs.build.ms, test_ms: $rs.test.ms}
