#!/usr/bin/env python3
"""Simulate an LSP client to test axc lsp Phase 2/3: incremental check, publishDiagnostics, definition, hover, completion, rename, codeAction.

Windows-safe: uses a reader thread + queue instead of select() (select() does not work on
non-socket file descriptors on Windows, raising OSError [WinError 10038]).
"""
import subprocess
import json
import sys
import time
import threading
import queue

AXC = r"D:\Project\axlang\dist\axc.exe"
TEST_FILE = r"D:\Project\axlang\test_lsp_input.ax"

with open(TEST_FILE, "r", encoding="utf-8") as f:
    content = f.read()

uri = "file:///" + TEST_FILE.replace("\\", "/")


def make_frame(body: str) -> bytes:
    body_bytes = body.encode("utf-8")
    header = f"Content-Length: {len(body_bytes)}\r\n\r\n".encode("ascii")
    return header + body_bytes


class LspClient:
    def __init__(self, proc):
        self.proc = proc
        self.queue = queue.Queue()
        self._stop = False
        self._thread = threading.Thread(target=self._reader, daemon=True)
        self._thread.start()

    def _reader(self):
        while not self._stop:
            try:
                content_len = None
                while not self._stop:
                    line = self.proc.stdout.readline()
                    if not line:
                        self.queue.put(None)  # EOF
                        return
                    line = line.decode("ascii", errors="replace").strip()
                    if line == "":
                        break
                    if line.lower().startswith("content-length:"):
                        content_len = int(line.split(":", 1)[1].strip())
                if content_len is None:
                    continue
                body = self.proc.stdout.read(content_len)
                if body:
                    self.queue.put(body.decode("utf-8", errors="replace"))
            except Exception as e:
                self.queue.put(f"ERROR: {e}")
                break

    def send(self, frame_bytes):
        if isinstance(frame_bytes, str):
            frame_bytes = frame_bytes.encode("utf-8")
        self.proc.stdin.write(frame_bytes)
        self.proc.stdin.flush()

    def send_request(self, body_str, timeout_sec=5.0):
        self.send(make_frame(body_str))
        results = []
        deadline = time.time() + timeout_sec
        while time.time() < deadline:
            try:
                item = self.queue.get(timeout=0.1)
                if item is None:
                    break
                results.append(item)
            except queue.Empty:
                continue
        return results

    def send_notification(self, body_str):
        self.send(make_frame(body_str))

    def drain(self, timeout_sec=2.0):
        results = []
        deadline = time.time() + timeout_sec
        while time.time() < deadline:
            try:
                item = self.queue.get(timeout=0.1)
                if item is None:
                    break
                results.append(item)
            except queue.Empty:
                continue
        return results

    def close(self):
        self._stop = True
        try:
            self.proc.stdin.close()
        except Exception:
            pass


proc = subprocess.Popen(
    [AXC, "lsp"],
    stdin=subprocess.PIPE,
    stdout=subprocess.PIPE,
    stderr=subprocess.PIPE,
)

client = LspClient(proc)

# 1. initialize (request)
resps = client.send_request(json.dumps({
    "jsonrpc": "2.0", "id": 1, "method": "initialize",
    "params": {"capabilities": {}}
}))
print("=== Initialize ===")
for r in resps:
    print(r)

# 2. initialized (notification)
client.send_notification(json.dumps({
    "jsonrpc": "2.0", "method": "initialized", "params": {}
}))
time.sleep(0.3)

# 3. didOpen (notification) -> expect textDocument/publishDiagnostics
did_open_body = json.dumps({
    "jsonrpc": "2.0", "method": "textDocument/didOpen",
    "params": {
        "textDocument": {
            "uri": uri,
            "languageId": "ax",
            "version": 1,
            "text": content
        }
    }
})
client.send_notification(did_open_body)
time.sleep(2.0)
resps = client.drain(2.0)
print("\n=== Publish Diagnostics (after didOpen) ===")
for r in resps:
    print(r)

# 4. definition request at `add` (ax line 6 = 0-based line 5, `add` starts at character 4)
resps = client.send_request(json.dumps({
    "jsonrpc": "2.0", "id": 2, "method": "textDocument/definition",
    "params": {
        "textDocument": {"uri": uri},
        "position": {"line": 5, "character": 4}
    }
}))
print("\n=== Definition (at 'add' on line 6) ===")
for r in resps:
    print(r)

# 5. hover request at `add`
resps = client.send_request(json.dumps({
    "jsonrpc": "2.0", "id": 3, "method": "textDocument/hover",
    "params": {
        "textDocument": {"uri": uri},
        "position": {"line": 5, "character": 4}
    }
}))
print("\n=== Hover (at 'add' on line 6) ===")
for r in resps:
    print(r)

# 6. completion request at line 5 (int add(...)), character 4 (on 'add')
resps = client.send_request(json.dumps({
    "jsonrpc": "2.0", "id": 4, "method": "textDocument/completion",
    "params": {
        "textDocument": {"uri": uri},
        "position": {"line": 5, "character": 4}
    }
}))
print("\n=== Completion (at 'add' on line 6) ===")
for r in resps:
    print(r)

# 7. completion request at empty line 4, character 0 (should list keywords + symbols)
resps = client.send_request(json.dumps({
    "jsonrpc": "2.0", "id": 5, "method": "textDocument/completion",
    "params": {
        "textDocument": {"uri": uri},
        "position": {"line": 4, "character": 0}
    }
}))
print("\n=== Completion (empty line 5, char 0) ===")
for r in resps:
    print(r)

# 8. rename request at `add` (line 5, char 4), rename to "add2"
resps = client.send_request(json.dumps({
    "jsonrpc": "2.0", "id": 6, "method": "textDocument/rename",
    "params": {
        "textDocument": {"uri": uri},
        "position": {"line": 5, "character": 4},
        "newName": "add2"
    }
}))
print("\n=== Rename (at 'add' -> 'add2') ===")
for r in resps:
    print(r)

# 9. codeAction request (current file has no diagnostics, expect empty array)
resps = client.send_request(json.dumps({
    "jsonrpc": "2.0", "id": 7, "method": "textDocument/codeAction",
    "params": {
        "textDocument": {"uri": uri},
        "range": {"start": {"line": 0, "character": 0}, "end": {"line": 7, "character": 0}},
        "context": {"diagnostics": []}
    }
}))
print("\n=== CodeAction (no diagnostics) ===")
for r in resps:
    print(r)

# 10. shutdown (request)
resps = client.send_request(json.dumps({
    "jsonrpc": "2.0", "id": 8, "method": "shutdown"
}))
print("\n=== Shutdown ===")
for r in resps:
    print(r)

# 11. exit (notification)
client.send_notification(json.dumps({"jsonrpc": "2.0", "method": "exit"}))

client.close()
try:
    proc.wait(timeout=5)
except subprocess.TimeoutExpired:
    proc.kill()
print(f"\n=== Exit code: {proc.returncode} ===")
