lang: 1
effects: [http:127.0.0.1]
http POST http://127.0.0.1:8123/v1/report json {status: "ok", build: "conformance"} -> r
assert $r.status == 201
assert $r.json.status == "created"
return {posted: true, status: $r.status}
