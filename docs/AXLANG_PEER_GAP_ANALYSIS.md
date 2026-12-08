# axlang 对标主流同级语言缺失项分析报告

**版本基线**：axlang 0.0.31（GAP-ANALYSIS.json 基线提交 7bfbd4f8），当前工作树已合入 P6 阶段全部子项（P6-P0/P6-P1/P6-P2）、内存泄漏 Phase 3 治理、OpenSSL/zlib 真实加密压缩、net/http 相关 `&tmp` 取地址缺陷修复（2026-12-08）。  
**报告日期**：2026-12-08  
**编写依据**：`docs/GAP-ANALYSIS.json`、`tasks/stdlib-plan.json`、`ARCHITECTURE.md`、`README.md`、`README.zh.md`、`docs/STDLIB-ACTUAL.md`、`docs/STDLIB.md`（2026-12-08 自动重新生成）、`rust/src/` 实际源码。

---

## 一、 axlang 当前能力基线（已落地）

### 1.1 计划内差距：14/14 已闭合

依据 `docs/GAP-ANALYSIS.json`（version 1.0，lastUpdated 2026-12-04），14 个差距项全部标记 `done`：

| 类别 | ID | 标题 | 优先级 | 核心落地证据 |
|------|-----|------|--------|--------------|
| A C ABI / 硬件 | A1 | 真交叉编译（arm/riscv 工具链接线） | P0 | `rust/src/driver/target.rs` TargetInfo/TargetOs，`--gcc-prefix/--cc`，按目标缓存 `dist/obj/<平台>/<triple>`，baremetal 白名单 22 文件 + `axrt_bm.c`；ARM/RISC-V/AArch64/LoongArch 端到端验证通过 |
| A | A2 | 外部库链接控制（`-l/-L/--link-arg`） | P0 | CLI 三选项 + `axc.toml [link]`，`extern "C"` 原型发射，回归 `link_control_test.ax` 264/264 |
| A | A3 | 函数属性与符号控制（`@inline/@noinline/@cold/@section/@weak/@alias`） | P1 | 六属性可叠加，`AX_ATTR` 宏守卫（纯 C11 降级），新错误码 `E3060`，回归 267/267 |
| A | A4 | 用户级 `volatile` 变量声明 | P1 | 全局/局部发射 `volatile` 限定符，C11 标准关键字（非 GNU 扩展），`E3060` 校验，回归 270/270 |
| A | A5 | 用户级 `threadLocal` 变量 | P1 | `_Thread_local` 发射，块作用域必须 `static` 且初值为标量编译期常量，回归 283/283 |
| A | A6 | 原子内存序（acquire/release/acq_rel/relaxed） | P1 | `axrt_atomic.c` 纯 C11 `atomic_*_explicit`，`atomic.ax` Ord 系列包装，`atomic_ord_test.ax` 验证 |
| B 语言表达力 | B1 | const 泛型（`Array<T, N>`） | P2 | `type Buffer<T, const N> = T[N]`，`TyS::ConstArg`，`eval_const`，嵌套别名，`const_generic_test.ax` |
| B | B2 | 编译期执行（`static_assert`） | P2 | 顶层+块级 `static_assert`，复用 `eval_const`，`E6016`/`E3061`，不发射 C 代码 |
| B | B3 | SIMD/向量类型 | P2 | `@simd` 函数属性，定长数组 `.v[i]` 裸索引，依赖编译器自动向量化（GCC/Clang -O2 → SSE/NEON/LSX），`simd_test.ax` |
| B | B4 | 自定义分配器 | P2 | `ax_alloc_set_backend` 三回调钩子，bump 静态池，`std.alloc` 三函数（use/reset/release），`alloc_test.ax` |
| B | B5 | C 头文件绑定（`C.header`） | P2 | `import C.header("stdio.h")` 透传 `#include`，含 C.header 的 TU 跳过 `extern "C"` 原型发射，`E3063` |
| C 生态与工程化 | C1 | 包管理（依赖解析/版本锁定） | P2 | `axc.toml [deps]`，`axc get` git 浅克隆 + `.ax_pkgs.lock`，`E3064` |
| C | C2 | 内建测试框架（`@test` / `axc test`） | P2 | `@test` 属性 + `std.assert`（assertTrue/assertFalse/assertEqInt/assertEqStr）+ `axc test` 子命令 |
| C | C3 | 工具链三件套（axfmt/docgen/LSP） | P2 | `axc doc`（30 模块 299 API 项），`axc fmt`（136 文件幂等），`axc lsp`（JSON-RPC，端到端 11/11 全绿） |

### 1.2 语言与编译器核心特性

- **编译链**：Rust 实现单 exe（约 1.1 MB，零运行时依赖）→ 标准 C11 源码 → 系统 gcc 编译 → 可执行文件；不使用任何 GNU/Clang 扩展（`__int128`、`__builtin_*`、`__attribute__` 等）。
- **四条铁律**：无运行时 GC、标准 C11、编译期所有权、仅 `Type name;` 声明语法。
- **类型与控制流**：struct/class/interface/extend/implement/override/enum/type 别名、nullable 类型（`TyS::Nullable`）、match 模式匹配、macro v1 expr/v2 block、result<T>/try/catch/finally/throw、defer、unsafe、extern "C"、varargs、指针算术/AddrOf/Deref、offsetof/alignof/sizeof、union/bitfield/内联汇编、@interrupt/@mmio/@packed/@align、非尾递归自动转迭代（Scheme A/B/C）、cfg 条件编译/freestanding。
- **所有权与借用**：VarState(Live/Moved) + borrow，E7001~E7012；move 编译期置零源变量；E7011 禁 return &local；`drop_supported()`/`drop_helper()`/`drop_body()` 代码生成自动 drop；`DeferAction::DropHelper` scope-exit 统一触发（块正常出口/break/continue/return）。
- **并发与系统**：线程 + Mutex/Semaphore/WaitGroup/Channel、`--stack-check`、std.signal、文件/时间/网络全套 stdlib。
- **标准库**：`stdlib-plan.json` 统计 51 个已实现模块、335 个已实现函数（含 `std.compress.*`、`std.crypto.*`、`std.unicode.*` 子模块）；`docs/STDLIB-ACTUAL.md` 按扁平 `axc/std/*.ax` 统计 17 个顶层模块、约 151 个 public 函数（该文档已补入 `std.net.url`，但模块总数未随子模块拆分同步，以 `stdlib-plan.json` / 自动生成的 `docs/STDLIB.md` 为准，后者显示标准库模块 52、待补充 10）。内建模块 8 个（db/errors/fmt/log/maps/reflect/sort/unique），其中 `db` 为 planned 状态。
- **跨平台**：ARM/RISC-V/AArch64/LoongArch 真交叉工具链；LoongArch hosted (loongarch64-linux) 89/89 全量运行时 + ELF64；ARM/RISC-V 裸机 ELF32/EABI5；aarch64-linux/arm-linux hosted 待工具链；baremetal 自动 `--freestanding`，`axc run` 拒绝交叉目标。
- **工具链子命令**：`check`/`build`/`run`/`doc`/`fmt`/`lsp`/`test`/`get`/`targets`/`doctor`/`librtcompile`/`libcompile`/`rtcompile`；诊断文本/JSON；`--dump=ast\|types\|c`；`AX_TRACK_MEM=1` 泄漏追踪；`tests/run_all_tests.sh` 27/27 回归通过（当前会话验证）。

---

## 二、对标对手与维度

选取与 axlang 处于同一“系统级/应用级静态编译语言”层级的主流语言作为对标对象：

| 对手 | 定位 | 内存模型 | 代表特征 |
|------|------|----------|----------|
| **C** | 系统级基准 | 手动 malloc/free | 无类型安全，无泛型（C23 起部分），预处理器宏，编译器/平台覆盖最广 |
| **C++** | 系统级通用 | 手动 + RAII/智能指针 | 类/模板/重载/异常，STL，编译器多样 |
| **Rust** | 系统级安全 | 无 GC，所有权+借用检查器（lifetimes） | trait、monomorphization 泛型、Cargo/crates.io、wasm、unsafe |
| **Go** | 应用级/云原生 | GC | 接口（结构化）、goroutine/channel、defer、go modules、标准库极大 |
| **Zig** | 系统级替代 C | 手动 + 编译期分配器 | comptime 执行/反射、defer/errdefer、`@cImport` C 互op、跨编译内置、wasm |
| **Swift** | 应用级（Apple 首席） | ARC | optionals、协议+协议扩展、泛型约束、async/await+actors、SwiftPM、SourceKit-LSP |
| **C#** | 应用级通用 | GC | LINQ、async/await (Task)、属性/事件/委托、NuGet/Roslyn、.NET、wasm (Blazor) |

对标维度：**语言特性与表达力**、**内存管理模型**、**标准库**、**工具链与开发体验**、**跨平台与 ABI**、**生态与工程化**。

---

## 三、维度对标与缺失项

### 3.1 语言特性与表达力

| 特性 | axlang（0.0.31） | Rust | Go | Zig | Swift | C# | axlang 差距 | 优先级 |
|------|------------------|------|-----|-----|-------|-----|-------------|--------|
| 泛型 | 轻量版：仅类型别名 `type Buffer<T, const N> = T[N]`，无函数级/结构体字段泛型推断，monomorphization 链路不完整，结构体字段定长数组有待修复（GAP-ANALYSIS B1 notes） | 完整（trait 约束、monomorphization） | 1.18+ 类型形参，无运行时代码膨胀控制 | comptime 类型，无传统泛型 | 完整（关联类型、where 约束） | 完整 | **缺失完整泛型**（函数泛型 `fn<T>(...)`, `struct Box<T>`、`Vec<T>` 风格容器泛型） | P0 |
| const 泛型 | 已落地轻量版（类型别名数组长度参数化） | 部分（const generics stable 进行中） | 无 | comptime | 无（静态数组长度为语法糖） | 无 | 已覆盖主流需求，结构体字段扩展待做 | — |
| 编译期执行 | `static_assert` 轻量版，复用 `eval_const`，无完整 comptime 解释器/自调用 | const fn + 过程宏 | 无 | comptime（强大） | 无（属性包装器等编译期能力有限） | 源生成器/反射发射 | **缺失完整 comptime**（编译期代码执行、类型作为值） | P1 |
| trait/接口 | interface + implement/override，单继承，无 trait object / `dyn` / impl Trait | trait（核心）、trait object | interface（结构化、隐式实现） | 无（面向接口约束通过 comptime） | protocol + 协议扩展 | interface + 抽象类 | 接口能力偏弱：无默认方法、无动态分发对象、无约束泛型 | P1 |
| 算子重载 | 已落地（`operator<op>`，`@alias("operator+")`，后端 `ckind="oper"`） | 支持 | 不支持 | 支持（有限） | 支持 | 支持 | 已覆盖 | — |
| match 模式匹配 | 已落地 | 完整 | 无（switch 仅） | 不支持模式匹配 | 支持 | switch 模式（C# 8+） | 已覆盖主流 | — |
| 宏系统 | macro v1 expr / v2 block | 过程宏+声明宏 | `go generate`（外部） | 无（comptime 替代） | 无（属性包装器） | 源生成器 | 已覆盖基础需求 | — |
| async/await | 轻量协程（`async`/`await`、`Future<T>`，C 代码生成 stub），无运行时调度器 | async/await + 运行时生态（tokio/async-std） | goroutine（并非 async/await 语法） | 无（库级） | async/await + actors | async/await (Task) | **缺失 async 运行时调度器**（当前为轻量级协程 stub） | P1 |
| panic/恢复 | `setjmp/longjmp` 恢复点栈，`recover()` 在 defer 内合法，未 recover 回退 `ax_trap(R_PANIC)` exit(2) | `panic!`/`catch_unwind` | `panic`+`recover`（无跨 goroutine） | 错误联合（无 panic 概念） | `try`/`throw` | 异常 | 已覆盖基础 | — |
| 可空类型 | `TyS::Nullable`（`int?` 等） | `Option<T>` | 指针可 nil（无语法级可空，泛型可用装箱） | 可选指针/错误联合 | `Optional`/`T?` | `T?` 可空值类型 | 已覆盖 | — |
| 内联汇编/unsafe | `unsafe {}`、`extern "C"`、内联汇编 | `unsafe` + `asm!` | `unsafe`（工具链级） | `inline asm`、`unsafe` 无（Zig 无 unsafe 概念） | 无 | `unsafe` + P/Invoke | 已覆盖 | — |
| defer | 已落地（scope-exit 保证释放） | `scope guard` 库级 | `defer`（语言级） | `defer`/`errdefer` | `defer`（Swift 5.9+） | `using`/try-finally | 已覆盖 | — |
| 所有权/借用 | 编译期 VarState+borrow，move 置零，零运行时开销 | 所有权+借用检查器（lifetimes + NLL） | 无（GC） | 无（手动） | ARC（自动） | GC | 与 Rust 不同：无 lifetime 标注语法，检查更简单，对新手友好但表达力弱一些 | — |
| 运行时反射 | `reflect.typeOf`/`reflect.numField`（零运行时开销） | `Any`/`TypeId`（有限）、过程宏 | `reflect` 包（运行时） | comptime 类型反射 | `Mirror`（废弃）/类型元数据 | 完整反射 | **缺失运行时反射**（仅零成本静态反射） | P2 |
| property/event/delegate | 无 | 无 | 无 | 无 | 属性（get/set）、事件 | 属性/事件/委托（核心语法） | **缺失**（应用级开发常用） | P2 |
| 多重继承/接口默认方法 | 单继承 interface | trait 默认方法 | 接口无默认方法（Go 不支持） | 无 | 协议扩展 | 接口默认方法（C# 8+） | 缺失默认方法/多重行为复用 | P2 |
| REPL/交互式解释器 | 无 | 无官方 REPL（rustc 编译型） | 无官方（有第三方 gorepl） | 无（编译型） | Swift REPL | 无官方（C# interactive 由 Roslyn 提供） | **缺失** | P2 |
| 格式化字符串编译期检查 | `fmt.printf` 编译期占位符检查（README） | 无内建（格式宏 crate） | `fmt` 运行时 | 无内建 | 无内建 | 字符串插值编译期检查 | axlang 优于多数对手 | — |

**小结**：axlang 已覆盖“系统级语言”必须项（所有权、defer、match、unsafe/extern、inline asm、@simd、重载、const 泛型轻量版、static_assert）。与主流对手相比，**最缺失的是完整泛型（T 类型参数）、完整 comptime、async 运行时调度器、运行时反射、接口默认方法/多重行为复用**；其中完整泛型直接影响 `Vec<T>`/`HashMap<K,V>` 这类标准库容器的泛型化，建议 P0-P1 补齐。

### 3.2 内存管理模型

| 项目 | axlang | Rust | Go | Zig | Swift | C# | axlang 差距 | 优先级 |
|------|--------|------|-----|-----|-------|-----|-------------|--------|
| 运行时 GC | 无（铁律） | 无 | 有 | 无 | ARC | 有 | 设计取舍，非缺失 | — |
| 引用计数/ARC | 无 | 无（Rc/Arc 库级） | 无（GC 内部） | 无 | 有 | 无 | 设计取舍，非缺失 | — |
| 编译期所有权 | 有（VarState+borrow，move 置零） | 有（borrow checker+lifetimes） | 无 | 无 | 无（ARC） | 无 | 与 Rust 对比缺 lifetime 标注语法，表达力稍弱，但安全性目标一致 | P2（可选） |
| 自动释放机制 | defer（scope-exit） | Drop trait | defer（函数作用域） | defer/errdefer | defer | using/try-finally | 已覆盖 | — |
| 全局分配器替换 | 已落地（`ax_alloc_set_backend` 三回调） | Allocator trait（夜间） | 无（runtime 固定） | 编译期分配器参数 | 无 | 无 | 已覆盖 | — |
| 按容器指定分配器/arena | bump 静态池（全局），`std.alloc` 三函数；**无 per-container arena**（GAP-ANALYSIS B1/B4 notes 建议下一步） | 无内建（typed arena crate） | 无 | 合成分配器传入函数 | 无 | ArrayPool | **缺失 per-container arena**（map/slice 构造函数加分配器参数） | P1 |
| lifetime 标注 | 无（简化 VarState+borrow） | `&'a T` | 无 | 无 | 无 | 无 | 故意简化，非缺失；复杂自引用结构需用户显式管理 | — |

**小结**：axlang 内存模型与 Rust 最接近（无 GC、编译期所有权），但检查规则更简单（无 lifetimes）。与 Go/Zig 相比多了编译期所有权保证；与 Swift/C# 对比失去了自动内存管理的开发效率，这是 axlang 面向系统级场景的故意取舍。**建议 P1 补齐：per-container arena / 按容器指定分配器**，使 `std.map`/`std.slice` 等容器可复用 bump 池而非强制全局分配。

### 3.3 标准库

axlang 现有标准库（按 `stdlib-plan.json` / `STDLIB-ACTUAL.md` 核对）：`std.string`、`std.io`、`std.file`、`std.os`、`std.math`、`std.hash`（adler32/crc32/crc64/fnv32/fnv64）、`std.log`、`std.unicode.utf8/utf16`、`std.signal`、`std.regexp`、`std.compress.gzip/zlib/flate`、`std.crypto.aes/hmac`、`std.errors`、`std.env`、`std.flag`、`std.sync`、`std.time`、`std.strconv`、`std.bytes`、`std.bufio`、`std.csv`、`std.filepath`、`std.atomic`、`std.alloc`、`std.net.url`；内建 8 个（db planned）。

与主流对手对标的**缺失项**：

| 领域 | axlang 现状 | Go 对标 | Rust 对标 | C# 对标 | 缺失程度 | 优先级 |
|------|-------------|---------|-----------|---------|----------|--------|
| HTTP 客户端/服务器 | `std.net` 仅 `std.net.url`（URL 解析+百分比编码），**无 http 客户端/服务器** | `net/http`（完整客户端+服务器） | `reqwest`/`hyper`（社区） | `HttpClient`/`ASP.NET` | 完全缺失 | P0 |
| TLS/HTTPS | `std.crypto` 仅 AES/HMAC（OpenSSL 封装），**无 TLS 握手/证书验证** | `crypto/tls` | `rustls`/`native-tls` | `SslStream` | 完全缺失 | P0 |
| 数据库驱动 | `db` 内建标注 planned，无 `axc/std/db` | `database/sql` + 驱动 | `sqlx`/`diesel`（社区） | `EF Core`/`Dapper` | 完全缺失 | P0 |
| JSON 序列化 | `std.json`（parse/stringify/marshalIndent/valid），**无 Schema/宏代码生成** | `encoding/json` | `serde`（社区） | `System.Text.Json` | 基础已有，高级缺失 | P2 |
| 日期与时区 | `std.time` 基础（now/sleep/date/toString/round/truncate），**无时区/日历/农历** | `time` | `chrono`/`time`（社区） | `DateTimeOffset` | 基础已有，时区缺失 | P2 |
| base64/UUID | `std.encoding` 文档提及 base32（纯 ax），**无 base64/UUID 标准模块** | `encoding/base64`，`google/uuid`（社区） | `base64`/`uuid`（社区） | `Convert.ToBase64String`/`Guid` | 缺失 | P2 |
| HTML/XML 解析 | 无 | `encoding/xml` | `quick-xml`/`roxmltree`（社区） | `System.Xml` | 缺失 | P2 |
| 正则表达式 | `std.regexp`（regcomp/regexec 封装，Windows 存根） | `regexp`（RE2） | `regex`（社区） | `Regex` | 基础已有 | — |
| 压缩/归档 | `std.compress.gzip/zlib/flate`（zlib 真实实现），tar（gen 文件中有 tar，见 Phase 3 修复记录） | `compress/{gzip,zlib,flate,tar}` | 社区 crates | `System.IO.Compression` | 已覆盖主流 | — |
| 加密/哈希 | `std.crypto.aes/hmac`（OpenSSL 真实），`std.hash`（纯 ax） | `crypto/`（标准） | 社区 crates | `System.Security.Cryptography` | 已覆盖主流 | — |
| 文件/网络/进程/时间 | `std.file`/`std.net`/`std.os`/`std.time` 较完整 | `os`/`net`/`os/exec`/`time` | `std::{fs,net,process,time}` | `System.IO`/`System.Net`/`System.Diagnostics.Process` | 基本对齐 | — |
| 容器（泛型集合） | `map`（内建，插入顺序）、数组、slice；**无泛型 Vec/HashMap 模块** | `slice`/`map`（内建） | `std::collections`（Vec/HashMap/BTreeMap） | `System.Collections.Generic` | 受限于无完整泛型，间接缺失 | P0（随泛型补齐） |

**小结**：标准库在“系统级必备”（文件/网络/进程/时间/同步/加密/压缩/正则/编码）上已基本对齐 Go/Rust 主流能力；**应用级关键缺口是 HTTP 客户端/服务器、TLS/HTTPS、数据库驱动**，这三项直接决定 axlang 能否用于网络服务和数据驱动应用，建议列为 P0。

### 3.4 工具链与开发体验

| 项目 | axlang | Rust | Go | Zig | Swift | C# | axlang 差距 | 优先级 |
|------|--------|------|-----|-----|-------|-----|-------------|--------|
| 编译器单文件 | 单 exe 约 1.1 MB，零运行时依赖 | rustc（工具链较重） | go（单文件但随标准库） | zig（单文件） | swiftc（依赖 Xcode/Linux 工具链）| dotnet/SDK | axlang 优势 | — |
| 包管理 | `axc get`（git 直连，`.ax_pkgs.lock`，无中心化注册表，无 SemVer 自动解析） | Cargo + crates.io（锁文件 + SemVer） | go modules + proxy.golang.org | 无内建包管理（依赖 git/本地） | SwiftPM + Git | NuGet | **缺失包注册表 + SemVer 依赖解析** | P0 |
| 构建缓存/增量 | 标准库 `.o` 预编译缓存，`dist/obj` 按目标缓存 | target/ 增量编译 | 构建缓存 | 增量编译 | SwiftPM 增量 | 增量编译 | 已覆盖基础 | — |
| 格式化 | `axc fmt`（词法级，幂等） | `rustfmt` | `gofmt` | `zig fmt` | `swift-format` | `dotnet format` | 已覆盖 | — |
| 文档生成 | `axc doc`（`/** */` 注释扫描，30 模块 299 API） | `cargo doc` | `go doc` | 无内建（社区） | `swift-doc`（社区） | 无内建（XML doc） | 已覆盖 | — |
| LSP/IDE | `axc lsp`（JSON-RPC，go to def/hover/completion/rename/codeAction，11/11 e2e） | rust-analyzer | gopls | zls | SourceKit-LSP | Roslyn/OmniSharp | LSP 已落地，**VS Code/IDE 插件市场集成未提及** | P1 |
| 测试框架 | `@test` + `std.assert`，`axc test`（顺序执行，失败即停） | `#[test]` + cargo test | `go test` | `zig test` | XCTest | MSTest/xUnit/NUnit | 基础已有，**无 setjmp/longjmp 多用例续跑、无 -v 计时、无目录扫描**（C2 notes） | P2 |
| 性能剖析/覆盖率 | 无内建 profiler/coverage | `cargo profiler`/tarpaulin | `go test -cover`/pprof | 无内建 | Instruments | Visual Studio Profiler/dotnet-trace | **缺失 profiler/coverage/fuzzing** | P2 |
| 调试器 | 无内建调试器（依赖系统 gdb/lldb，无 DAP 集成） | GDB/LLDB + rust-gdb | Delve | GDB/LLDB | LLDB/XCode | Visual Studio debugger | **缺失调试器集成/DAP** | P1 |
| REPL/交互式 | 无 | 无官方 | 无官方 | 无 | Swift REPL | C# Interactive | **缺失 REPL** | P2 |
| 诊断格式 | 文本 + JSONL（path,line,col,code 排序） | rustc JSON | 无 JSON 诊断标准 | 无 | 无 | Roslyn 诊断 | axlang 差异化优势 | — |
| 泄漏追踪 | `AX_TRACK_MEM=1`，`ax_rt_dump_leaks()` 退出前报告 | Valgrind/AddressSanitizer | 无内建 | 无内建 | Instruments | 无内建 | axlang 差异化优势（面向系统级） | — |

**小结**：工具链核心链路（fmt/doc/lsp/test/包管理 v1）已闭合，**差距主要在包注册表/SemVer、调试器/DAP 集成、profiler/coverage、REPL、IDE 插件**。对系统级语言而言，调试器和包注册表优先级最高。

### 3.5 跨平台与 ABI

| 项目 | axlang | Rust | Go | Zig | Swift | C# | axlang 差距 | 优先级 |
|------|--------|------|-----|-----|-------|-----|-------------|--------|
| 目标平台 | ARM/RISC-V/AArch64/LoongArch（交叉），baremetal（ARM/RISC-V 裸机 ELF32），LoongArch hosted；**无 wasm32、无 macOS/iOS hosted、无 Android NDK 一级支持** | wasm、所有主流平台 | wasm（js/wasm）、所有主流 | wasm、所有主流、跨编译内置 | Apple 平台一流，Linux 有限 | Windows 主流，Linux/macOS，wasm（Blazor） | **缺 wasm 目标** | P1 |
| 宿主工具链 | gcc 为主（MinGW Windows），`--cc`/`-Wl` 透传，`-l/-L/--link-arg` | rustc + 链接器多样 | gc（自带链接器） | zig 自带 | clang/swiftc | MSVC/clang | axlang 仅 gcc 路径，**MSVC/clang 未适配链接器参数**（C11 源码理论可通用，但 axc 未针对 cl.exe 优化） | P2 |
| C 互op/FFI | `extern "C"`、`unsafe`、`C.header`（`#include` 透传，手工声明）、varargs | 优秀（`extern "C"`、`libc`、`bindgen`） | cgo（重） | `@cImport`（优秀，零成本） | 不佳 | P/Invoke（成熟） | **C.header 为手工声明，无 bindgen 式自动解析**（GAP-ANALYSIS B5 notes：轻量档） | P1 |
| 目标探测/诊断 | `axc targets`/`axc doctor` | `rustup target list` | `go toolchain list`（部分） | `zig targets` | 无等价 | `dotnet --info` | axlang 差异化优势 | — |
| freestanding/裸机 | 已落地（baremetal 白名单 22 文件 + `axrt_bm.c`、`AX_FREESTANDING` 宏） | `#![no_std]` | 无 | 无标准库模式 | 无 | .NET Native（有限） | axlang 优势 | — |

**小结**：axlang 在**嵌入式/裸机/交叉编译**方向与 Rust/Zig 同级，已是优势领域；**缺 wasm 目标平台**是对标现代云原生/边缘场景的明显短板；macOS/iOS 宿主工具链和 Android NDK 一级支持属于长尾（P2）。

### 3.6 生态与工程化

| 项目 | axlang | Rust | Go | Zig | Swift | C# | axlang 差距 | 优先级 |
|------|--------|------|-----|-----|-------|-----|-------------|--------|
| 第三方包生态 | `axc get` git 直连 v1，包生态极小 | crates.io 极大 | Go module 代理极大 | 社区包较少 | SwiftPM 包中等 | NuGet 极大 | **包生态极小，无中心化索引** | P0（随包管理升级） |
| 中文社区/文档 | 中文为主，README 英文版存在，诊断默认英文（`--lang=en\|zh`） | 英文主导 | 英文主导 | 英文主导 | 英文主导 | 英文主导 | axlang 中文文档完整是差异化优势 | — |
| 在线 Playground | 无 | Rust Playground | Go Playground | 无（Zig 有试验性） | 无 | .NET Fiddle | **缺失在线 Playground** | P2 |
| CI/CD 模板 | 无官方模板 | GitHub Actions 模板丰富 | 无官方但社区丰富 | 无 | GitHub Actions | Azure DevOps/GitHub Actions | **缺失 CI 模板与覆盖率集成** | P2 |
| 版本兼容性承诺 | 无 edition/兼容性承诺文档 | edition + 稳定性承诺 | Go 兼容性承诺 | 无稳定性承诺 | Swift 演变快 | .NET 支持策略 | **缺失版本兼容性承诺** | P2 |
| 认证/培训/商业支持 | 无 | 无官方认证（社区证书） | 无 | 无 | 无 | Microsoft 认证 | 处于早期生态，正常 | — |

---

## 四、缺失项汇总（按优先级排序）

### P0 —— 建议尽早补齐（直接影响系统级/应用级可用性）

1. **HTTP 客户端/服务器 + TLS/HTTPS**：`std.net` 当前仅 `std.net.url`；无 `std.net.http`，无 TLS 握手/证书验证。对标 Go `net/http`+`crypto/tls`、Rust `reqwest`/`hyper`+`rustls`、C# `HttpClient`。
2. **数据库驱动**：`db` 内建标注 planned，无 `axc/std/db` 及常用驱动（MySQL/PostgreSQL/SQLite）。对标 Go `database/sql`、Rust `sqlx`/`diesel`、C# `EF Core`/`Dapper`。
3. **完整泛型（T 类型参数）**：当前仅 `type Buffer<T, const N> = T[N]` 类型别名轻量版；缺函数级泛型、结构体字段泛型、monomorphization 完整链路；结构体字段定长数组有待修复。这是 `Vec<T>`/`HashMap<K,V>` 泛型容器的前提。
4. **包注册表 + SemVer 依赖解析**：`axc get` v1 仅 git 直连 + `.ax_pkgs.lock`，无中心化索引（类 crates.io/NuGet），无语义版本自动解析与锁定升级策略。

### P1 —— 建议下一阶段（影响开发体验与部署范围）

5. **按容器指定分配器/per-container arena**：`std.alloc` 仅全局 bump 池；建议 map/slice 构造函数加分配器参数。对标 Zig 编译期分配器、Rust `Allocator` trait。
6. **wasm32 目标平台**：当前 ARM/RISC-V/AArch64/LoongArch + baremetal，无 wasm，无法面向浏览器/边缘函数场景。
7. **调试器集成/DA P + 性能剖析**：axc 无内建调试器，无 profiler/coverage/fuzzing，DAP 集成空白。
8. **C.header 自动绑定（bindgen 式）**：当前手工声明 C 头文件中的结构体/常量，无自动解析生成 ax 声明。

### P2 —— 长尾/锦上添花

9. **REPL / 交互式解释器**。
10. **macOS/iOS hosted 工具链**（aarch64-linux-gnu/arm-linux hosted 待工具链，见 GAP-ANALYSIS A1 notes）。
11. **MSVC/clang 主编译器适配**（链接器参数、MSVC 运行时）。
12. **Android NDK 一级支持 / JNI 互op**。
13. **base64/UUID/HTML/XML 解析、时区/日历、JSON Schema**。
14. **在线 Playground、VS Code/IDE 插件、CI/CD 模板、版本兼容性承诺文档**。

### 设计取舍（故意不做，非缺失，无需补齐）

以下项因 axlang 四条铁律与设计目标而**故意缺失**，应在报告中明确标注，避免误读为遗漏：

- **运行时 GC / 引用计数 / ARC**：无运行时 GC 是铁律；内存由编译期所有权 + move + defer 管理。
- **`name: Type;` / `var name: Type = ...` 声明语法**：仅支持 `Type name;`（四条铁律）。
- **trait / `dyn` 动态分发 / impl Trait**：axlang 用 interface + implement/override（单继承），无 trait object。
- **完整 comptime 解释器**：仅 `static_assert` 轻量版，不引入 Zig 式编译期代码执行。
- **运行时反射**：`reflect` 为零运行时开销（`typeOf`/`numField`），无运行时类型查询。
- **运行时 async 调度器**：`async`/`await` 为轻量协程 stub（P6-P2-T1），无 tokio/goroutine 级调度。
- **property / event / delegate、多重继承**：未纳入语法设计。

---

## 五、证据与可追溯性

| 事实 | 来源文件与位置 |
|------|----------------|
| 14/14 差距项全部 done | `docs/GAP-ANALYSIS.json` categories A/B/C，`summary.done: 14` |
| 标准库 51 模块 / 335 函数 | `tasks/stdlib-plan.json` `summary.implementedModules: 51`、`implementedFunctions: 335` |
| 内建模块 8 个（db planned） | `ARCHITECTURE.md` §4.2 `INTERNAL_BUILTINS` |
| 标准库模块 48（架构层声明）/ 52（STDLIB.md 自动生成）/ 17 扁平（STDLIB-ACTUAL） | `ARCHITECTURE.md` §4.3、`docs/STDLIB.md`（2026-12-08 regen）、`docs/STDLIB-ACTUAL.md` |
| 关键字 44 个 | `ARCHITECTURE.md` §4.1 `KEYWORDS` |
| const 泛型轻量版、结构体字段定长数组待修复 | `docs/GAP-ANALYSIS.json` B1 notes |
| `@simd` 依赖自动向量化，无显式向量类型 | `docs/GAP-ANALYSIS.json` B3 notes |
| per-container arena 建议 | `docs/GAP-ANALYSIS.json` B4 notes |
| C.header 为轻量档，无 bindgen | `docs/GAP-ANALYSIS.json` B5 notes |
| axc test 顺序执行，失败即停，无多用例续跑 | `docs/GAP-ANALYSIS.json` C2 notes |
| 裸机白名单 22 文件 + axrt_bm.c；LoongArch hosted 89/89；aarch64-linux/arm-linux 待工具链 | `docs/GAP-ANALYSIS.json` A1 notes |
| 泄漏追踪 `AX_TRACK_MEM=1`，`ax_rt_dump_leaks()` | `rust/src/backend/mod.rs` `drop_body()`/`drop_supported()`；`docs/GAP-ANALYSIS.json` 概念说明 |

---

## 六、建议后续行动（与现有 SOP 对齐）

1. **新增/更新差距清单**：将本报告 P0-P2 缺失项写入 `docs/GAP-ANALYSIS.json` 作为“横向对标缺失项”附录，或以本文件 `docs/AXLANG_PEER_GAP_ANALYSIS.md` 作为附录保留；`stdlib-plan.json` 中新增 `std.net.http`、`std.crypto.tls`、`std.db` 等模块条目，状态标记 `planned`。
2. **制定 P0 补齐计划并拆任务**：按顺序推进（1）HTTP+TLS →（2）数据库驱动 →（3）完整泛型 →（4）包注册表+SemVer；每项任务按现有测试 SOP 配套 `tests/run/*.ax` + `.out`，负用例首行 `// EXPECT: E码`。
3. **每项落地后同步元数据**：`GAP-ANALYSIS.json` 更新 `status`/`priority`/`updatedAt` 并追加 `changelog`；`stdlib-plan.json` 更新 `summary` 计数；如涉及 codegen/rtc 变更，按“测试与缓存铁律”刷新 `dist/axc/lib/gen/*.c` + `dist/obj/win/lib/*.o|*.hash`，部署后 md5sum 双校验。
4. **完成 leak_scan 全量统计**：当前沙箱 fork 限制下 `tests/leak_scan.sh` 无法全量运行，已分批验证约 40 个关键测试文件（全部 `no leaks detected`）；最终 zero-leak / leaky / crash 统计需在本地完整环境运行 `tests/leak_scan.sh dist/axc.exe tests/run` 获取。
5. **回归验证**：每次补齐后执行 `bash tests/run_all_tests.sh`，退出码检查须在 `.out` 检查之前。

---

> 本报告基于 2026-12-08 的工作树状态编写，所有对标结论均以上述项目文档与 `rust/src/` 实际源码为证；语言对手特征（Rust/Go/Zig/Swift/C#）为该领域公共常识，用于相对差距判断，非 axlang 实现承诺。
