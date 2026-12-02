# axlang 路线 B：ax 语言原语扩展设计方案

**版本**：0.0.30  
**日期**：2026-12-01  
**目标**：使 `std.flag` 和 `std.net.http` 能够从 `c_wrapper` 迁移为 `pure_ax`，通过扩展 ax 语言原生支持**模块级可变全局变量**和 **Socket 类型/TCP 原语**。  
**约束**：所有生成的 C 代码必须使用标准 C11，不得使用 GNU/Clang 扩展（`__int128`、`__builtin_*_overflow`、`__attribute__` 等）；无运行时 GC；命名遵循 camelCase。

---

## 1. 设计目标与范围

| 模块 | 当前状态 | 阻塞原因 | 目标状态 |
|------|---------|---------|---------|
| `std.flag` | `c_wrapper`（`extern "C"` + `unsafe`） | ax 层无模块级可变全局状态，无法实现标志注册表 | `pure_ax`（模块级全局变量 + `std.maps`） |
| `std.net.http` | `c_wrapper`（`extern "C"` + `unsafe`） | ax 层无 TCP Socket 原语 | `pure_ax`（Socket 类型 + `std.net.socket_*` 原语） |

**非目标**：本阶段不改动 `std.path`、`std.csv`、`std.slices` 等已完成或可在当前 ax 能力内实现的模块；不引入 async/await、闭包、线程共享可变对象。

---

## 2. ax 语法层扩展

### 2.1 模块级可变全局变量

新增声明语法（模块顶层）：

```
global 类型 变量名 = 初始值;
```

**语义**：
- 全局变量在模块作用域内可见，可在模块内任意函数中读写
- 静态存储期，程序全生命周期存在
- 初始值必须是编译期常量（字面量、已声明的全局常量）
- 支持所有 ax 类型：`int`、`string`、`float`、`bool`、`T[]`、`Socket` 等
- 命名风格：camelCase（如 `g_flagRegistry`、`defaultTimeout`）
- 函数内的 `类型 名 = 值;` 继续作为局部变量，不受影响

**示例**：

```ax
// axc/std/flag.ax 中
global int[] g_flagKeys = []
global string[] g_flagValues = []

public int defineBool(string name, int defVal, string usage) {
    // 使用全局数组存储标志
    g_flagKeys.push(name)
    g_flagValues.push(string(defVal))
    return 0
}
```

### 2.2 Socket 内建类型

新增内建类型 `Socket`：

- 表示 TCP 连接句柄，底层对应 C 层的 `int64_t`（socket fd）
- 值语义传递（拷贝句柄整数值），无字面量
- 只能通过内建函数创建和操作
- 类名：`Socket`（PascalCase，与 `File` 保持一致）

**示例**：

```ax
Socket s = std.net.socketConnect("example.com", 80)
std.net.socketSend(s, "GET / HTTP/1.1\r\nHost: example.com\r\n\r\n")
string resp = std.net.socketRecv(s, 4096)
std.net.socketClose(s)
```

---

## 3. 网络原语函数（对应 C 层 axrt）

在 `std.net` 模块（或作为内建函数）提供以下原语，ax 层通过 `extern "C"` 声明调用（过渡期）或未来直接内建：

| 函数签名 | 功能 | C 对应 |
|---------|------|--------|
| `socketConnect(host: string, port: int) -> Socket` | 建立 TCP 连接，返回句柄；失败返回 -1 | `ax_net_socket_connect` |
| `socketSend(s: Socket, data: string) -> int` | 发送数据，返回已发送字节数；失败返回 -1 | `ax_net_socket_send` |
| `socketRecv(s: Socket, maxLen: int) -> string` | 接收数据，返回字符串；失败返回空串 | `ax_net_socket_recv` |
| `socketClose(s: Socket) -> void` | 关闭连接 | `ax_net_socket_close` |

---

## 4. 编译器 Rust 源码改动

### 4.1 `rust/src/frontend/lexer.rs`

- 新增关键字：`global`（加入关键字集合，避免被当作标识符）
- `Socket` 加入内建类型名表（与 `File`、`int`、`string` 并列）

### 4.2 `rust/src/frontend/parser.rs`

- 模块级声明 `Type name = 初始值;` 解析为 `Decl::Global`（全局变量声明）
- 函数内声明 `Type name = 初始值;` 继续解析为 `Decl::Local`（局部变量）
- 新增 AST 节点：
  - `Expr::GlobalRef(String)`：引用全局变量
  - `Stmt::GlobalAssign(String, Expr)`：全局变量赋值语句
- 解析 `global` 关键字引导的全局变量声明

### 4.3 `rust/src/sema/mod.rs`

- 符号表新增 `GlobalVar` 条目，记录：名称、类型、初始值表达式、是否已初始化
- 全局变量作用域为模块级，函数内名称解析时优先查找局部，再查找全局
- 全局变量不允许重复声明（同名报错）

### 4.4 `rust/src/sema/expr.rs`

- `GlobalRef` 类型检查：确保变量已声明，返回声明时的类型
- Socket 类型作为函数参数/返回值时的类型兼容性检查
- 禁止对全局变量取地址（若当前不支持 `&` 对全局变量）

### 4.5 `rust/src/sema/stmt.rs`

- `GlobalAssign` 语义检查：左值必须是已声明的全局变量；右值类型必须与左值匹配（或可隐式转换）
- 禁止对常量、函数名、模块名赋值

### 4.6 `rust/src/backend/codegen_expr.rs`

**全局变量读取**：生成 C 代码，变量名加前缀 `g_` 避免与局部变量/函数冲突：

```rust
// ax: int c = g_flagCount
// C: int64_t c = g_g_flagCount;
```

**全局变量赋值**：

```rust
// ax: g_flagCount = g_flagCount + 1
// C: g_g_flagCount = g_g_flagCount + 1;
```

**Socket 操作调用**：在 `module_call()` 中处理 `std.net.socketConnect` 等，生成 C 原语调用：

```rust
// ax: Socket s = std.net.socketConnect("example.com", 80)
// C: int64_t s = ax_net_socket_connect(ax_str_from_cstr("example.com"), 80);
```

**`BUILTIN_C_MODULES`**：添加 `"net"`，使 `std.net.socket_*` 调用走内建 C 符号映射路径（与 `std.slices` 迁移前类似，但 socket 原语是 ax 语言无法自实现的，需保留 C 原语）。

### 4.7 `rust/src/backend/codegen_fn.rs`

- 模块初始化：在生成的 `main` 包装器或模块初始化函数中，为所有全局变量生成初始化代码（若初始值非零）
- 全局变量声明生成：`static <ctype> g_<name> = <init>;`（C 层静态存储期）

### 4.8 `rust/src/driver/compile.rs`

- `precompile_lib()`：已自动扫描 `axc/std/` 下所有 `.ax` 文件，重写后的 `flag.ax`、`net/http.ax` 将被自动预编译，无需额外改动
- `stdlib_prefixes`：如需按需链接 net 模块，添加 `"net"` 前缀

---

## 5. axrt C 运行时改动

### 5.1 `axc/rtc/axrt.h`

新增 Socket 原语声明（在文末 `net/http` 部分扩展）：

```c
/* ---------------- net 模块 Socket 原语（对标 Go net）--------------- */
/* 建立 TCP 连接，成功返回 socket fd（>=0），失败返回 -1 */
int64_t ax_net_socket_connect(ax_str host, int64_t port);
/* 发送数据，返回已发送字节数，失败返回 -1 */
int64_t ax_net_socket_send(int64_t fd, ax_str data);
/* 接收数据，最多 maxLen 字节，返回字符串；失败返回空字符串 */
ax_str  ax_net_socket_recv(int64_t fd, int64_t max_len);
/* 关闭连接，0=成功，1=失败 */
int     ax_net_socket_close(int64_t fd);
```

### 5.2 `axc/rtc/net/axrt_net.c`（新建）

实现上述函数，基于标准 C Socket API，条件编译区分平台：

**Windows**（Winsock2）：
- `#include <winsock2.h>`, `#include <ws2tcpip.h>`
- 链接 `ws2_32.lib`
- `socket()`、`connect()`、`send()`、`recv()`、`closesocket()`

**Unix/Linux/macOS**（BSD socket）：
- `#include <sys/socket.h>`, `#include <netinet/in.h>`, `#include <arpa/inet.h>`, `#include <unistd.h>`
- `socket()`、`connect()`、`send()`、`recv()`、`close()`

**约束**：
- 仅使用标准 C11 + 平台 Socket API，不使用 GNU/Clang 扩展
- 错误处理：返回 -1 或空字符串，不抛异常（ax 层通过返回值判断）
- `ax_str` 类型与 axrt.h 现有定义一致

---

## 6. 标准库 ax 源码重写

### 6.1 `axc/std/flag.ax`（重写为 pure_ax）

**设计思路**：
- 使用模块级全局数组 `g_flagNames`、`g_flagValues` 存储标志注册表
- 使用 `std.maps`（内建模块）或全局数组实现名称到值的映射
- 无 `extern "C"`，无 `unsafe`，纯 ax 语法

**关键代码示例**：

```ax
import std.maps

// 模块级全局状态：标志注册表
global maps.Map g_flagTable = maps.newMap()

public int defineBool(string name, int defVal, string usage) {
    if g_flagTable.has(name) {
        return 1
    }
    g_flagTable.set(name, string(defVal))
    return 0
}

public int getBool(string name) {
    string val = g_flagTable.get(name)
    if val == "" {
        return 0
    }
    return std.strconv.parseInt(val, 10)
}

public int parse() {
    string[] args = std.os.args()
    int i = 0
    while i < args.len() {
        string arg = args[i]
        if arg.startsWith("-") {
            int eqIdx = arg.indexOf("=")
            if eqIdx > 0 {
                string name = arg.slice(1, eqIdx)
                string val = arg.slice(eqIdx + 1)
                g_flagTable.set(name, val)
            } else {
                string name = arg.slice(1)
                if i + 1 < args.len() {
                    g_flagTable.set(name, args[i + 1])
                    i = i + 1
                }
            }
        }
        i = i + 1
    }
    return 0
}
```

### 6.2 `axc/std/net/http.ax`（重写为 pure_ax）

**设计思路**：
- 使用 `std.net.socketConnect`/`socketSend`/`socketRecv`/`socketClose` 建立 TCP 连接
- 手动构造 HTTP 请求字符串（GET/POST）
- 手动解析 HTTP 响应头和状态码
- 无 `extern "C"`，无 `unsafe`，纯 ax 语法

**关键代码示例**：

```ax
public string get(string url) {
    Socket s = std.net.socketConnect(url, 80)  // 简化，实际需解析 URL
    string req = "GET / HTTP/1.1\r\nHost: example.com\r\nConnection: close\r\n\r\n"
    std.net.socketSend(s, req)
    string resp = std.net.socketRecv(s, 8192)
    std.net.socketClose(s)
    return resp
}

public int getStatus(string url) {
    string resp = get(url)
    // 解析状态码，如 "HTTP/1.1 200 OK" -> 200
    int sp1 = resp.indexOf(" ")
    int sp2 = resp.indexOf(" ", sp1 + 1)
    if sp1 > 0 && sp2 > sp1 {
        string codeStr = resp.slice(sp1 + 1, sp2)
        return std.strconv.parseInt(codeStr, 10)
    }
    return -1
}
```

---

## 7. 代码生成关键示例（before/after）

### 7.1 全局变量声明

**ax 源码**：

```ax
global int g_flagCount = 0
```

**生成 C 代码**：

```c
static int64_t g_g_flagCount = 0;
```

### 7.2 全局变量读写

**ax 源码**：

```ax
g_flagCount = g_flagCount + 1
int c = g_flagCount
```

**生成 C 代码**：

```c
g_g_flagCount = g_g_flagCount + 1;
int64_t c = g_g_flagCount;
```

### 7.3 Socket 连接

**ax 源码**：

```ax
Socket s = std.net.socketConnect("example.com", 80)
```

**生成 C 代码**：

```c
int64_t s = ax_net_socket_connect(ax_str_from_cstr("example.com"), 80);
```

---

## 8. 文件改动清单

### 8.1 新建文件

| 路径 | 内容 |
|------|------|
| `axc/rtc/net/axrt_net.c` | Socket 原语 C 实现（Windows Winsock2 / Unix BSD socket） |

### 8.2 修改文件

| 路径 | 修改内容 |
|------|---------|
| `axc/rtc/axrt.h` | 新增 `ax_net_socket_connect/send/recv/close` 声明 |
| `axc/std/flag.ax` | 重写为 pure_ax，移除 `extern "C"` 和 `unsafe`，使用模块级全局变量 |
| `axc/std/net/http.ax` | 重写为 pure_ax，移除 `extern "C"` 和 `unsafe`，使用 `std.net.socket_*` |
| `rust/src/frontend/lexer.rs` | 新增 `global` 关键字、`Socket` 内建类型名 |
| `rust/src/frontend/parser.rs` | 新增全局变量声明解析、`GlobalRef`、`GlobalAssign` AST 节点 |
| `rust/src/sema/mod.rs` | 符号表新增 `GlobalVar` 条目 |
| `rust/src/sema/expr.rs` | 全局变量引用类型检查、Socket 类型检查 |
| `rust/src/sema/stmt.rs` | 全局变量赋值语义检查 |
| `rust/src/backend/codegen_expr.rs` | 全局变量读写代码生成、`module_call` 处理 `std.net.socket_*` |
| `rust/src/backend/codegen_fn.rs` | 全局变量初始化代码生成 |
| `stdlib-plan.json` | `std.flag`、`std.net.http` 添加 `"impl": "pure_ax"`，更新函数签名 |

---

## 9. 验证计划

### 9.1 单元测试

**flag 纯 ax 测试** (`tests/flag_pure_ax_test.ax`)：

```ax
import std.flag

public int main() {
    std.flag.defineBool("verbose", 0, "enable verbose output")
    std.flag.defineInt("port", 8080, "server port")
    std.flag.defineString("host", "localhost", "server host")
    
    // 默认值检查
    assert std.flag.getBool("verbose") == 0
    assert std.flag.getInt("port") == 8080
    assert std.flag.getString("host") == "localhost"
    
    return 0
}
```

**net.http 纯 ax 测试** (`tests/net_http_pure_ax_test.ax`)：

```ax
import std.net.http

public int main() {
    string resp = std.net.http.get("http://example.com/")
    int status = std.net.http.getStatus("http://example.com/")
    assert status == 200
    assert resp.len() > 0
    return 0
}
```

### 9.2 回归测试

- 执行 `cargo build --release`，确保无错误、无新增 warning
- 运行全量回归测试，确保失败数不增加（基线：179/202，8 个预先存在环境问题）
- 运行 `flag_pure_ax_test.ax` 和 `net_http_pure_ax_test.ax`，确保通过

### 9.3 dist 同步与发布

- 复制 `axc.exe` 到 `dist/`，同步 `rt/`、`std/`、`lib/` 到 `dist/axc/`
- 验证 `dist/axc.exe` 可独立运行
- 删除重复嵌套目录（如 `dist/axc/lib/lib`）

---

## 10. 风险与已知限制

| 风险 | 说明 | 缓解措施 |
|------|------|---------|
| 全局变量初始化顺序 | 跨模块全局变量初始化顺序未定义 | 限制全局变量初始值为编译期常量，避免跨模块依赖 |
| Socket 阻塞 I/O | `socketRecv` 可能阻塞 | 文档说明为阻塞式，后续版本可加超时参数 |
| URL 解析简化 | `http.get` 需先解析 URL 提取 host/port | 分步实现：先支持 `host:port` 形式，再支持完整 URL |
| Windows Winsock 初始化 | 需调用 `WSAStartup` | 在 `ax_net_socket_connect` 首次调用时进行懒初始化 |

---

## 11. 里程碑与交付物

| 阶段 | 任务 | 交付物 |
|------|------|---------|
| P1 | 编译器扩展：全局变量 + Socket 类型 | 修改后的 Rust 源码，`cargo build --release` 通过 |
| P2 | axrt 运行时：Socket 原语 C 实现 | `axc/rtc/net/axrt_net.c`，`axrt.h` 新增声明 |
| P3 | 标准库重写：flag.ax、net/http.ax | 纯 ax 实现，无 `extern "C"` / `unsafe` |
| P4 | 测试与验证 | 纯 ax 测试用例，回归测试无新失败 |
| P5 | dist 同步与发布 | `dist/axc/` 可独立运行，git 提交推送 |

---

**注**：本设计严格遵循跨项目铁律——C11 标准，无 GNU/Clang 扩展，无运行时 GC。所有 ax 语法示例必须通过 `axc check` 验证（退出码 0）后才能写入文档。