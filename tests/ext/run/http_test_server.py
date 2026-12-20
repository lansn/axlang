#!/usr/bin/env python3
# 本地 HTTP 测试服务器：支持 GET/HEAD/POST/PUT/DELETE/PATCH/OPTIONS/CONNECT/TRACE，
# 将请求信息写入临时文件，供 axlang std.net.http 端到端测试使用，不依赖外网。
#
# 启动：
#   python tests/ext/run/http_test_server.py &   # 后台启动
#   dist/axc.exe run tests/ext/run/http_methods_test.ax
#   kill %1

import http.server
import socketserver
import os
import tempfile

PORT = 18765
RECEIVED_DIR = os.path.join(tempfile.gettempdir(), "axlang_http_test")
os.makedirs(RECEIVED_DIR, exist_ok=True)

class Handler(http.server.BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def _log(self, method, path, body, headers):
        safe = path.replace("/", "_").replace(":", "_")
        fname = os.path.join(RECEIVED_DIR, f"{method}_{safe}.txt")
        with open(fname, "wb") as f:
            f.write(f"Method: {method}\nPath: {path}\n".encode("utf-8"))
            f.write(f"Headers: {dict(headers)}\n".encode("utf-8"))
            f.write(f"Body: ".encode("utf-8"))
            f.write(body if body else b"")

    def _send(self, code, body=b"", extra_headers=None):
        self.send_response(code)
        self.send_header("Content-Type", "text/plain")
        if extra_headers:
            for k, v in extra_headers.items():
                self.send_header(k, v)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        if body:
            self.wfile.write(body)

    def _common(self, method):
        length = int(self.headers.get("Content-Length", 0))
        body = self.rfile.read(length) if length else b""
        self._log(method, self.path, body, self.headers)
        # 回显 Authorization 头部用于测试自定义头部
        extra = {}
        auth = self.headers.get("Authorization")
        if auth:
            extra["X-Echo-Auth"] = auth
        self._send(200, f"{method.lower()}ed".encode("utf-8"), extra)

    def do_GET(self):
        if self.path == "/setcookie":
            self._send(200, b"cookie set", {"Set-Cookie": "session=abc123; Path=/; HttpOnly"})
            return
        if self.path == "/redirect":
            self.send_response(302)
            self.send_header("Location", "/api/test")
            self.send_header("Content-Length", "0")
            self.end_headers()
            return
        self._common("GET")

    def do_HEAD(self):
        length = int(self.headers.get("Content-Length", 0))
        body = self.rfile.read(length) if length else b""
        self._log("HEAD", self.path, body, self.headers)
        # HEAD 不返回 body
        self.send_response(200)
        self.send_header("Content-Type", "text/plain")
        self.send_header("Content-Length", "0")
        self.end_headers()

    def do_POST(self):
        self._common("POST")

    def do_PUT(self):
        self._common("PUT")

    def do_DELETE(self):
        self._common("DELETE")

    def do_PATCH(self):
        self._common("PATCH")

    def do_OPTIONS(self):
        self._log("OPTIONS", self.path, b"", self.headers)
        self.send_response(200)
        self.send_header("Allow", "GET, HEAD, POST, PUT, DELETE, PATCH, OPTIONS, TRACE")
        self.send_header("Content-Length", "0")
        self.end_headers()

    def do_CONNECT(self):
        self._log("CONNECT", self.path, b"", self.headers)
        self._send(200, b"connected")

    def do_TRACE(self):
        length = int(self.headers.get("Content-Length", 0))
        body = self.rfile.read(length) if length else b""
        # TRACE 回显请求原文
        lines = [f"{self.command} {self.path} HTTP/{self.request_version}"]
        for k, v in self.headers.items():
            lines.append(f"{k}: {v}")
        lines.append("")
        if body:
            lines.append(body.decode("utf-8", errors="replace"))
        trace_body = "\r\n".join(lines).encode("utf-8", errors="replace")
        self._send(200, trace_body, {"Content-Type": "message/http"})

    def log_message(self, format, *args):
        pass

if __name__ == "__main__":
    with socketserver.TCPServer(("127.0.0.1", PORT), Handler) as httpd:
        print(f"Serving on 127.0.0.1:{PORT}", flush=True)
        httpd.serve_forever()
