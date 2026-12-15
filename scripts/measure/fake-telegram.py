#!/usr/bin/env python3
"""A Bot API stand-in for scripts/measure-resources.sh: HTTPS on 127.0.0.1:443 with the
certificate it is given. getUpdates waits for its `timeout` (a long poll with no update), as
Telegram does for a quiet chat; every other method answers true. Only for measurements in a
network namespace of its own; it never reaches Telegram.

Usage: fake-telegram.py CERT KEY
Prints the name of each method it answers, one a line.
"""
import json
import ssl
import sys
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer


class Handler(BaseHTTPRequestHandler):
    def do_POST(self):
        body = self.rfile.read(int(self.headers.get("Content-Length", "0")) or 0)
        method = self.path.rsplit("/", 1)[-1]
        print(method, flush=True)
        if method == "getUpdates":
            try:
                wait = min(int(json.loads(body or b"{}").get("timeout", 0)), 60)
            except ValueError:
                wait = 0
            time.sleep(wait)
            result = []
        else:
            result = True
        out = json.dumps({"ok": True, "result": result}).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(out)))
        self.end_headers()
        self.wfile.write(out)

    def log_message(self, *args):
        pass


def main():
    server = ThreadingHTTPServer(("127.0.0.1", 443), Handler)
    ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    ctx.load_cert_chain(sys.argv[1], sys.argv[2])
    server.socket = ctx.wrap_socket(server.socket, server_side=True)
    server.serve_forever()


if __name__ == "__main__":
    main()
