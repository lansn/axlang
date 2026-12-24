log_path = r"D:/Project/axlang/.workbuddy/memory/2026-12-23.md"

with open(log_path, "r", encoding="utf-8") as f:
    content = f.read()

# 找到上次损坏的条目开始位置
marker = "### 完成：实现 LSP 语言服务器和 DAP 调试器适配器（C3 工具链三件套）"
idx = content.find(marker)
if idx == -1:
    print("未找到 marker，可能日志未损坏或已修复")
    # 找到上一个条目的结束位置
    prev_marker = "### 完成：错误消息'已废除/已废弃'表述改为'不支持'；while 提示语改为'for cond { }'"
    prev_idx = content.find(prev_marker)
    if prev_idx != -1:
        # 找到 prev_marker 后的所有内容，直到文件末尾或下一个 ---
        lines = content[prev_idx:].split("\n")
        # 保留到上一个条目的结束（第一个空行后的 --- 或文件末尾）
        print("找到上一个条目，位置:", prev_idx)
else:
    print("找到 LSP/DAP 条目，位置:", idx)

# 查找文件中最后一个完整的条目边界
lines = content.split("\n")
# 找到最后一个 "---" 分隔符的位置
last_sep = -1
for i in range(len(lines) - 1, -1, -1):
    if lines[i].strip() == "---":
        last_sep = i
        break

print("最后一个分隔符位置:", last_sep)
print("文件总行数:", len(lines))

# 如果找到损坏的条目，截断到最后一个完整分隔符后重新写入
if last_sep >= 0:
    # 保留到 last_sep 行（包括）
    kept_lines = lines[:last_sep + 1]
    new_entry = """

---

### 完成：实现 LSP 语言服务器和 DAP 调试器适配器（C3 工具链三件套）

**新增文件**：
1. `rust/src/lsp/mod.rs` - LSP 模块入口
2. `rust/src/lsp/server.rs` - LSP JSON-RPC 服务器（Content-Length 分帧，stdin/stdout 通信）
3. `rust/src/lsp/handler.rs` - LSP 请求处理器（initialize/didOpen/didChange/didClose/didSave/completion/signatureHelp/documentFormatting/definition/hover/workspaceSymbol）
4. `rust/src/lsp/completion.rs` - 上下文感知补全（关键字/标识符/成员/类型/函数参数类型过滤）、签名帮助、定义跳转、悬停信息
5. `rust/src/dap/mod.rs` - DAP 模块入口
6. `rust/src/dap/server.rs` - DAP JSON-RPC 服务器（initialize/launch/attach/setBreakpoints/configurationDone/threads/stackTrace/scopes/variables/continue/stepOver/stepIn/stepOut/disconnect/evaluate/stepInTargets/gotoTargets）

**修改文件**：
1. `rust/src/main.rs` - 添加 `mod lsp; mod dap;` 模块声明
2. `rust/src/cli.rs` - `run()` 增加 `lsp`/`dap` 子命令分发；`parse_args()` 增加 `dap` 命令解析
3. `dist/axc.exe` - 重新编译部署

**关键能力声明**：
- LSP：textDocumentSync(Incremental)、completionProvider、signatureHelpProvider、documentFormattingProvider、definitionProvider、hoverProvider、workspaceSymbolProvider
- DAP：supportsConfigurationDoneRequest、supportsEvaluate、supportsStepInTargetsRequest、supportsGotoTargetsRequest、supportsVariableType/Paging/Presentation、supportsSetVariable/SetExpression 等

**验证**：
- `cargo build --release`：0 errors，127 预存在 warnings
- LSP initialize：返回 capabilities + serverInfo (axc-lsp v0.0.32) ✓
- LSP completion：返回 isIncomplete/items ✓
- DAP initialize：返回能力声明 + success=true ✓
- 逐字节读取 stdin（避免 BufRead/Read 混用缓冲问题）

**Git**：提交 `08a693be`，推送 `origin master:master`（gitee，已完成）。`github master:main` 因网络代理 502 失败，待网络恢复后重推。
"""
    with open(log_path, "w", encoding="utf-8") as f:
        f.write("\n".join(kept_lines))
        f.write(new_entry)
    print("日志修复完成")
else:
    print("未找到分隔符，无法安全修复")
