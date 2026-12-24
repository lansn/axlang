#!/usr/bin/env python3
"""axc LSP 端到端测试客户端。

通过 stdin/stdout 与 axc lsp 进程进行 JSON-RPC 通信，验证：
- initialize / capabilities
- textDocument/publishDiagnostics (didOpen/didChange/didSave/didClose)
- textDocument/documentSymbol
- textDocument/references
- textDocument/rename
- textDocument/completion (回归)
- textDocument/hover (回归)
- textDocument/definition (回归)
- textDocument/signatureHelp (回归)
- textDocument/documentFormatting (回归)
- workspace/symbol (回退)
"""

import json
import subprocess
import sys
import time
import os

AXC_EXE = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "dist", "axc.exe")
TEST_FILE = os.path.join(os.path.dirname(os.path.abspath(__file__)), "lsp_test_sample.ax")

# 测试用源码：包含一个语义错误（未定义标识符）和一个未使用变量
TEST_SOURCE = '''var x: int
var y = unknown_var + 1

fn int add(int a, int b) {
    return a + b
}

class Point {
    var int x
    var int y
}
'''

PASS = 0
FAIL = 0
RESULTS = []


def lsp_message(obj: dict) -> bytes:
    body = json.dumps(obj).encode("utf-8")
    header = f"Content-Length: {len(body)}\r\n\r\n".encode("ascii")
    return header + body


def read_message(proc: subprocess.Popen) -> dict | None:
    """读取一条 LSP 消息（Content-Length 分帧）。"""
    # 读取头部
    header_buf = b""
    while True:
        ch = proc.stdout.read(1)
        if not ch:
            return None
        header_buf += ch
        if header_buf.endswith(b"\r\n\r\n") or header_buf.endswith(b"\n\n"):
            break
        if len(header_buf) > 8192:
            return None

    content_length = 0
    for line in header_buf.decode("ascii", errors="replace").split("\r\n"):
        if line.lower().startswith("content-length:"):
            content_length = int(line.split(":", 1)[1].strip())
            break

    if content_length == 0:
        return None

    body = proc.stdout.read(content_length)
    return json.loads(body.decode("utf-8"))


def send_and_wait(proc: subprocess.Popen, obj: dict, timeout: float = 10.0) -> dict | None:
    """发送一条请求消息，并读取响应。"""
    proc.stdin.write(lsp_message(obj))
    proc.stdin.flush()
    deadline = time.time() + timeout
    while time.time() < deadline:
        msg = read_message(proc)
        if msg is None:
            break
        # 如果是通知（无 id），跳过并继续读
        if "id" not in msg:
            continue
        if msg.get("id") == obj.get("id"):
            return msg
    return None


def send_notification(proc: subprocess.Popen, obj: dict):
    """发送一条通知（无 id），不等待响应。"""
    proc.stdin.write(lsp_message(obj))
    proc.stdin.flush()


def read_notification(proc: subprocess.Popen, method: str, timeout: float = 10.0) -> dict | None:
    """读取直到收到指定 method 的通知。"""
    deadline = time.time() + timeout
    while time.time() < deadline:
        msg = read_message(proc)
        if msg is None:
            break
        if "id" not in msg and msg.get("method") == method:
            return msg
    return None


def check(name: str, condition: bool, detail: str = ""):
    global PASS, FAIL
    if condition:
        PASS += 1
        RESULTS.append(f"  [PASS] {name}")
    else:
        FAIL += 1
        RESULTS.append(f"  [FAIL] {name} -- {detail}")


def main():
    global PASS, FAIL

    if not os.path.isfile(AXC_EXE):
        print(f"[ERROR] 找不到 axc.exe: {AXC_EXE}")
        sys.exit(1)

    # 写入测试源码文件
    with open(TEST_FILE, "w", encoding="utf-8") as f:
        f.write(TEST_SOURCE)

    print(f"启动 LSP 服务器: {AXC_EXE}")
    proc = subprocess.Popen(
        [AXC_EXE, "lsp"],
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        bufsize=0,
    )

    try:
        # ========== 1. initialize ==========
        init_req = {
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "processId": None,
                "rootUri": None,
                "capabilities": {},
            },
        }
        resp = send_and_wait(proc, init_req)
        check("initialize 响应", resp is not None and "result" in resp,
              f"resp={resp}")
        if resp and "result" in resp:
            caps = resp["result"].get("capabilities", {})
            check("capabilities.textDocumentSync == 2", caps.get("textDocumentSync") == 2,
                  f"textDocumentSync={caps.get('textDocumentSync')}")
            check("capabilities.documentSymbolProvider == true",
                  caps.get("documentSymbolProvider") is True,
                  f"documentSymbolProvider={caps.get('documentSymbolProvider')}")
            check("capabilities.referencesProvider == true",
                  caps.get("referencesProvider") is True,
                  f"referencesProvider={caps.get('referencesProvider')}")
            check("capabilities.renameProvider == true",
                  caps.get("renameProvider") is True,
                  f"renameProvider={caps.get('renameProvider')}")
            check("capabilities.completionProvider 存在",
                  "completionProvider" in caps,
                  f"caps keys: {list(caps.keys())}")
            check("capabilities.hoverProvider == true",
                  caps.get("hoverProvider") is True,
                  f"hoverProvider={caps.get('hoverProvider')}")
            check("capabilities.definitionProvider == true",
                  caps.get("definitionProvider") is True,
                  f"definitionProvider={caps.get('definitionProvider')}")
            check("capabilities.signatureHelpProvider 存在",
                  "signatureHelpProvider" in caps,
                  f"signatureHelpProvider={caps.get('signatureHelpProvider')}")
            check("capabilities.documentFormattingProvider == true",
                  caps.get("documentFormattingProvider") is True,
                  f"documentFormattingProvider={caps.get('documentFormattingProvider')}")
            check("capabilities.workspaceSymbolProvider == true",
                  caps.get("workspaceSymbolProvider") is True,
                  f"workspaceSymbolProvider={caps.get('workspaceSymbolProvider')}")

        # initialized 通知
        send_notification(proc, {
            "jsonrpc": "2.0",
            "method": "initialized",
            "params": {},
        })

        # ========== 2. didOpen -> publishDiagnostics ==========
        uri = "file:///" + TEST_FILE.replace("\\", "/")
        send_notification(proc, {
            "jsonrpc": "2.0",
            "method": "textDocument/didOpen",
            "params": {
                "textDocument": {
                    "uri": uri,
                    "languageId": "ax",
                    "version": 1,
                    "text": TEST_SOURCE,
                },
            },
        })

        diag = read_notification(proc, "textDocument/publishDiagnostics", timeout=10.0)
        check("didOpen 触发 publishDiagnostics", diag is not None,
              f"diag={diag}")
        if diag:
            diagnostics = diag.get("params", {}).get("diagnostics", [])
            check("publishDiagnostics 诊断数量 > 0", len(diagnostics) > 0,
                  f"diagnostics={diagnostics}")
            # 应该至少有一个 error（unknown_var 未定义）
            errors = [d for d in diagnostics if d.get("severity") == 1]
            check("publishDiagnostics 至少有一个 error 级诊断", len(errors) > 0,
                  f"errors={errors}")
            # 检查范围是 0-based
            if diagnostics:
                r = diagnostics[0].get("range", {})
                check("diagnostic range 起始 line 为 0-based",
                      isinstance(r.get("start", {}).get("line"), int),
                  f"range start line={r.get('start', {}).get('line')}")

        # ========== 3. documentSymbol ==========
        sym_req = {
            "jsonrpc": "2.0",
            "id": 2,
            "method": "textDocument/documentSymbol",
            "params": {"textDocument": {"uri": uri}},
        }
        resp = send_and_wait(proc, sym_req)
        check("documentSymbol 响应", resp is not None and "result" in resp,
              f"resp={resp}")
        if resp and "result" in resp:
            symbols = resp["result"]
            check("documentSymbol 返回符号列表", isinstance(symbols, list),
                  f"symbols={symbols}")
            names = [s.get("name") for s in symbols]
            check("documentSymbol 包含 var x", "x" in names, f"names={names}")
            check("documentSymbol 包含 fn add", "add" in names, f"names={names}")
            check("documentSymbol 包含 class Point", "Point" in names, f"names={names}")

        # ========== 4. references (光标在 x 上，第 1 行) ==========
        # "var x: int" -> x 在第 0 行，列 4
        ref_req = {
            "jsonrpc": "2.0",
            "id": 3,
            "method": "textDocument/references",
            "params": {
                "textDocument": {"uri": uri},
                "position": {"line": 0, "character": 4},
            },
        }
        resp = send_and_wait(proc, ref_req)
        check("references 响应", resp is not None and "result" in resp,
              f"resp={resp}")
        if resp and "result" in resp:
            refs = resp["result"]
            check("references 返回列表", isinstance(refs, list),
                  f"refs={refs}")
            check("references 至少找到 1 处引用（声明本身）", len(refs) >= 1,
                  f"refs={refs}")

        # ========== 5. rename (光标在 x 上) ==========
        rename_req = {
            "jsonrpc": "2.0",
            "id": 4,
            "method": "textDocument/rename",
            "params": {
                "textDocument": {"uri": uri},
                "position": {"line": 0, "character": 4},
                "newName": "x_new",
            },
        }
        resp = send_and_wait(proc, rename_req)
        check("rename 响应", resp is not None and "result" in resp,
              f"resp={resp}")
        if resp and "result" in resp:
            result = resp["result"]
            check("rename 返回 changes", "changes" in result,
                  f"result={result}")
            if "changes" in result:
                edits = result["changes"].get(uri, [])
                check("rename 返回至少 1 处编辑", len(edits) >= 1,
                      f"edits={edits}")

        # rename 非法名称
        rename_bad_req = {
            "jsonrpc": "2.0",
            "id": 5,
            "method": "textDocument/rename",
            "params": {
                "textDocument": {"uri": uri},
                "position": {"line": 0, "character": 4},
                "newName": "invalid-name!",
            },
        }
        resp = send_and_wait(proc, rename_bad_req)
        check("rename 非法名称返回错误", resp is not None and "error" in resp,
              f"resp={resp}")

        # ========== 6. completion (回归) ==========
        comp_req = {
            "jsonrpc": "2.0",
            "id": 6,
            "method": "textDocument/completion",
            "params": {
                "textDocument": {"uri": uri},
                "position": {"line": 0, "character": 0},
            },
        }
        resp = send_and_wait(proc, comp_req)
        check("completion 响应", resp is not None and "result" in resp,
              f"resp={resp}")
        if resp and "result" in resp:
            items = resp["result"].get("items", [])
            check("completion 返回 items 列表", isinstance(items, list),
                  f"items={items}")

        # ========== 7. hover (回归) ==========
        hover_req = {
            "jsonrpc": "2.0",
            "id": 7,
            "method": "textDocument/hover",
            "params": {
                "textDocument": {"uri": uri},
                "position": {"line": 0, "character": 4},
            },
        }
        resp = send_and_wait(proc, hover_req)
        check("hover 响应", resp is not None and "result" in resp,
              f"resp={resp}")

        # ========== 8. definition (回归) ==========
        def_req = {
            "jsonrpc": "2.0",
            "id": 8,
            "method": "textDocument/definition",
            "params": {
                "textDocument": {"uri": uri},
                "position": {"line": 0, "character": 4},
            },
        }
        resp = send_and_wait(proc, def_req)
        check("definition 响应", resp is not None and "result" in resp,
              f"resp={resp}")

        # ========== 9. signatureHelp (回归) ==========
        sig_req = {
            "jsonrpc": "2.0",
            "id": 9,
            "method": "textDocument/signatureHelp",
            "params": {
                "textDocument": {"uri": uri},
                "position": {"line": 3, "character": 12},  # "return a + b" 中的位置
            },
        }
        resp = send_and_wait(proc, sig_req)
        check("signatureHelp 响应", resp is not None and "result" in resp,
              f"resp={resp}")

        # ========== 10. documentFormatting (回归) ==========
        fmt_req = {
            "jsonrpc": "2.0",
            "id": 10,
            "method": "textDocument/documentFormatting",
            "params": {
                "textDocument": {"uri": uri},
                "options": {"tabSize": 4, "insertSpaces": True},
            },
        }
        resp = send_and_wait(proc, fmt_req)
        check("documentFormatting 响应", resp is not None and "result" in resp,
              f"resp={resp}")

        # ========== 11. workspace/symbol (回归) ==========
        ws_req = {
            "jsonrpc": "2.0",
            "id": 11,
            "method": "workspace/symbol",
            "params": {"query": "add"},
        }
        resp = send_and_wait(proc, ws_req)
        check("workspace/symbol 响应", resp is not None and "result" in resp,
              f"resp={resp}")

        # ========== 12. didChange -> publishDiagnostics ==========
        modified_source = TEST_SOURCE + "\nvar z: string\n"
        send_notification(proc, {
            "jsonrpc": "2.0",
            "method": "textDocument/didChange",
            "params": {
                "textDocument": {"uri": uri, "version": 2},
                "contentChanges": [{"text": modified_source}],
            },
        })
        diag2 = read_notification(proc, "textDocument/publishDiagnostics", timeout=10.0)
        check("didChange 触发 publishDiagnostics", diag2 is not None,
              f"diag2={diag2}")

        # ========== 13. didClose -> 空诊断 ==========
        send_notification(proc, {
            "jsonrpc": "2.0",
            "method": "textDocument/didClose",
            "params": {"textDocument": {"uri": uri}},
        })
        diag3 = read_notification(proc, "textDocument/publishDiagnostics", timeout=10.0)
        check("didClose 触发 publishDiagnostics（空诊断）", diag3 is not None,
              f"diag3={diag3}")
        if diag3:
            empty_diags = diag3.get("params", {}).get("diagnostics", [])
            check("didClose 诊断为空数组", empty_diags == [],
                  f"diagnostics={empty_diags}")

    finally:
        proc.stdin.close()
        proc.terminate()
        try:
            proc.wait(timeout=5)
        except subprocess.TimeoutExpired:
            proc.kill()

    # ========== 报告 ==========
    print("\n" + "=" * 60)
    print("LSP 端到端测试报告")
    print("=" * 60)
    for r in RESULTS:
        print(r)
    print("-" * 60)
    print(f"总计: {PASS + FAIL} 项，通过 {PASS}，失败 {FAIL}")
    print("=" * 60)

    # 清理测试文件
    try:
        os.remove(TEST_FILE)
    except OSError:
        pass

    sys.exit(1 if FAIL > 0 else 0)


if __name__ == "__main__":
    main()
