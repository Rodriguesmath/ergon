#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""Servidor http de conformance do ergon (qa-fixtures) — SPEC §4 http em loopback.

Contrato (CONTRACTS #22): stdlib apenas; porta fixa 8123 em 127.0.0.1; log silencioso.
Endpoints:
  GET  /tag        -> 200 {"tag_name": "v1.2.3"}
  GET  /ok         -> 200 {"ok": true}
  POST /v1/report  -> 201 {"status": "created"}
  demais           -> 404 {"error": "not found"}
Loopback plain-http é a única forma http aceita pelo verbo (SPEC §4); este servidor
existe para os fixtures f05/f06 e negativos n06/n14/n17. Sem estado, sem rede externa.
"""
import json
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

HOST = "127.0.0.1"
PORT = 8123


class Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"  # keep-alive com Content-Length explicito

    def _send(self, code, obj):
        body = json.dumps(obj).encode("utf-8")
        self.send_response(code)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.send_header("Connection", "close")  # cliente simples: fecha por resposta
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self):
        if self.path == "/tag":
            self._send(200, {"tag_name": "v1.2.3"})
        elif self.path == "/ok":
            self._send(200, {"ok": True})
        else:
            self._send(404, {"error": "not found"})

    def do_POST(self):
        # body é lido e descartado: contrato fixo 201 p/ /v1/report
        try:
            n = int(self.headers.get("Content-Length") or 0)
        except ValueError:
            n = 0
        if n > 0:
            self.rfile.read(n)
        if self.path == "/v1/report":
            self._send(201, {"status": "created"})
        else:
            self._send(404, {"error": "not found"})

    def log_message(self, fmt, *args):
        pass  # silencioso por contrato


if __name__ == "__main__":
    ThreadingHTTPServer((HOST, PORT), Handler).serve_forever()
