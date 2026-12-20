# AXLANG 减法计划（Reduction Plan）

**版本**：0.1.0（草案）  
**适用**：axlang 编译器 `axc`（Rust 实现，生成标准 C11）  
**状态**：待执行  
**相关文档**：`docs/axlang-language-spec-zh.md`、`docs/STDLIB-ACTUAL.md`、`README.md`

---

## 一、核心原则

> **ax 语言核心做减法，ax 标准库做加法（齐全、薄包装）。**  
> ax 层只保留“语言本身必需”的语法；复杂特性下放到 C 层或由用户通过 `extern "C"` + `unsafe {}` 嵌入 C 补充；axc/std/ 下的 54 个标准库模块全部保留（`os.exec`、`os.user` 为无 `std.` 前缀的例外），通过 ax 薄包装对 C 底层提供简洁、统一、见文知义的 API。

### 不可违背的铁律（不动）

1. **无运行时 GC**：无 GC 线程、无引用计数、无 STW 暂停。
2. **内存安全**：静态类型 + move 语义 + defer 自动释放 + 编译期所有权分析，零运行时开销，编译期拦截 double free / use-after-free。
3. **极致性能**：单 exe，零运行时依赖；生成标准 C11（无 GNU/Clang 扩展）；链接时无用代码消除。
4. **语法简单**：C 风格声明 `Type name;`，约 48 关键字，一文件一模块，见文知义。
5. **FFI 桥梁**：`extern "C" { ... }` + `unsafe { ... }` 是嵌入 C 的唯一标准通道。

---

## 二、现状诊断：哪里臃肿

### 2.1 语言特性层（rust/src）—— 主要减法对象

| 臃肿特性                                      | 实现位置                               | 问题                                | 处理                                    |
| ----------------------------------------- | ---------------------------------- | --------------------------------- | ------------------------------------- |
| `async`/`await` + `Future<T>`             | `sema/mod.rs`, `backend/*`         | 协程状态机让编译器和运行时臃肿，与“语法简单”冲突         | **砍掉**，用户通过 FFI 调用 C 线程库/协程库          |
| SIMD `vector<T,N>` / `@simd`              | `backend/*`, AST 节点                | 平台相关，C 编译器原生支持 intrinsics，ax 无需内置 | **砍掉**，用户写 C 文件，ax 通过 `extern "C"` 调用 |
| `panic`/`recover`（`setjmp`/`longjmp`）     | `axrt.c`, `backend/*`              | 非局部跳转与 `defer` 交互复杂，运行时沉重         | **砍掉**，改为返回码 + `errors` 模块            |
| 运算符重载 `@alias("operator+")`               | `sema`, `backend`                  | 导致 name mangling 和解析歧义，违背“见文知义”   | **砍掉**，改为普通函数 `add(a, b)`             |
| `inline asm`                              | `backend/mod.rs` `Expr::InlineAsm` | 极少用，破坏纯 C11 生成原则                  | **砍掉**，用户写独立 `.c`/`.S` 文件链接           |
| 多重继承 / 接口 / 复杂 vtable                     | `backend/mod.rs` 类扁平化              | 类扁平化和 vtable 生成是编译器复杂度大户          | **砍掉多重继承和接口**，保留单继承                   |
| const 泛型 `type Buffer<T, const N> = T[N]` | `sema/mod.rs`                      | 编译期求值链路复杂，`pending_insts` 易卡死     | **砍掉 ax 层语法**，固定长度数组由 C 层 `T[N]` 直接处理 |
| `C.header` 自动绑定 (`cheader`)               | `rust/src/binding/`                | ax 与 C 声明重复，边界模糊                  | **砍掉**，用户手写 `extern "C" { ... }`      |

### 2.2 标准库层（axc/std/）—— 全保留，薄包装

- 共 54 个模块，全部保留（**不移出、不砍**；`os.exec`、`os.user` 为无 `std.` 前缀的例外)。
- 每个模块重构为“ax 薄包装 + C 底层”：ax 层暴露简洁 API，底层通过 `extern "C"` 调用 `ax_*` C 原语或系统 C 库（OpenSSL、zlib、SQLite 等）。
- 资源由 ax 的 `defer` 绑定，作用域退出自动释放，编译器拦截泄漏。
- 错误通过返回码或 `errors` 模块返回，不使用 `panic/recover`。

### 2.3 工具链层（rust/src）—— 移出编译器本体

| 项                 | 处理                             |
| ----------------- | ------------------------------ |
| DAP (`dap/`)      | 移出 `rust/src/`，不再编译进 `axc.exe` |
| LSP (`lsp/`)      | 移出 `rust/src/`，不再编译进 `axc.exe` |
| `fmt_spec`        | 移出，不再随编译器发布                    |
| `semver`          | 移出，不再随编译器发布                    |
| `binding/cheader` | 移出，砍掉 C.header 自动绑定            |

---

## 三、减法清单（可执行）

### 3.1 语言特性：砍掉或简化

| ID | 特性                                        | 当前状态    | 目标状态                                 | 替代方案                                             |
| -- | ----------------------------------------- | ------- | ------------------------------------ | ------------------------------------------------ |
| R1 | `async`/`await` + `Future<T>`             | 已移除 | 移除 AST 节点与代码生成                       | 用户通过 `extern "C"` 调用 C pthread/WinThread/libuv 等 |
| R2 | SIMD `vector<T,N>` / `@simd`              | 已移除 | 移除类型与 intrinsic 支持                   | 用户写 C 文件，ax 声明 `extern "C"` 调用                   |
| R3 | `panic`/`recover` (`setjmp`/`longjmp`)    | 已移除 | 移除运行时恢复点栈                            | 返回码 + `errors` 模块；极端情况 `os.exit()`               |
| R4 | 运算符重载 `@alias("operator+")`               | 已移除     | 移除，保留函数重载                            | 调用点显式写 `add(a, b)`                               |
| R5 | `inline asm`                              | 已移除     | 移除 `Expr::InlineAsm`                 | 用户写独立 `.c`/`.S` 文件链接                             |
| R6 | 多重继承 / 接口                                 | 已移除 | 保留单继承 `class Dog : Animal`，移除多重继承和接口 | 组合或显式接口对象                                        |
| R7 | const 泛型 `type Buffer<T, const N> = T[N]` | 已移除 | 移除 ax 层 const 泛型语法                   | 普通泛型；固定长度数组由 C 层处理                               |
| R8 | `C.header` 自动绑定                           | 已移除     | `cheader` 模块已移除，用户改用手写 `extern "C" { ... }`                        |

### 3.2 标准库：全保留，重构为薄包装

| 模块组         | 模块示例                                                                                                                                                                                                         | ax 层职责               | C 层职责                           |
| ----------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ | -------------------- | ------------------------------- |
| 基础 I/O      | `std.io`, `std.os`, `std.file`, `std.filepath`, `std.path`                                                                                                                                                   | 简洁 ax API，配合 `defer` | `ax_*` C 原语，系统文件 I/O            |
| 字符串与转换      | `std.string`, `std.strconv`, `std.bytes`, `std.bufio`                                                                                                                                                        | 简洁 ax API            | `ax_*` 字符串原语                    |
| 数学          | `std.math`, `std.math.cmp`, `std.math.big`                                                                                                                                                                   | 简洁 ax API            | C 标准库 `math.h`                  |
| 错误与日志       | `std.errors`, `std.log`, `std.assert`                                                                                                                                                                        | 简洁 ax API            | C 标准库 / axrt                    |
| 同步底层        | `std.sync`, `std.atomic`                                                                                                                                                                                     | 简洁 ax API            | `ax_*` 同步原语（mutex 等）            |
| 加密          | `std.crypto.aes`, `std.crypto.hmac`, `std.crypto.sha256`, `std.crypto.tls` 等                                                                                                                                 | 简洁 ax API            | OpenSSL (`libcrypto`, `libssl`) |
| 压缩          | `std.compress.gzip`, `std.compress.zlib`, `std.compress.bzip2`, `std.compress.zip`, `std.compress.tar`                                                                                                       | 简洁 ax API            | zlib, libbzip2 等                |
| 网络          | `std.net.http`, `std.net.socket`, `std.net.url`                                                                                                                                                              | 简洁 ax API            | BSD socket / WinSock / libcurl  |
| 数据库         | `std.db.sqlite`                                                                                                                                                                                              | 简洁 ax API            | SQLite3 (`libsqlite3`)          |
| 编码与 Unicode | `std.encoding.base32`, `std.encoding.xml`, `std.unicode.utf8`, `std.unicode.utf16`                                                                                                                           | 简洁 ax API            | expat / libxml2 / ICU / 自行实现    |
| 其他          | `std.rand`, `std.time`, `std.hash`, `std.base64`, `std.hex`, `std.csv`, `std.locale`, `std.signal`, `std.iter`, `std.slices`, `std.unique`, `std.alloc`, `std.flag`, `std.env`, `std.os.exec`, `std.os.user` | 简洁 ax API            | C 标准库 / POSIX / WinAPI          |

### 3.3 工具链：移出

| ID | 项                 | 目标                    |
| -- | ----------------- | --------------------- |
| T1 | `dap/`            | 移出 `rust/src/`，独立工具仓库 |
| T2 | `lsp/`            | 移出 `rust/src/`，独立工具仓库 |
| T3 | `fmt_spec`        | 移出                    |
| T4 | `semver`          | 移出                    |
| T5 | `binding/cheader` | 移出，砍掉 C.header 自动绑定   |

### 3.4 标准库链接依赖透传

axc/std/ 下部分模块依赖第三方 C 库（OpenSSL、zlib、SQLite 等）。为保持 ax 用户无感知，标准库模块可在 ax 源码头部声明链接依赖，axc `driver` 在链接时自动透传对应的 `-l` / `-L` 参数，用户无需手动添加 `--link-arg`。

示例（ax 层声明，底层 C 调用 OpenSSL）：

```ax
// axc/std/crypto/aes.ax
// link_deps: ["crypto"]
extern "C" {
    int AES_set_encrypt_key(const unsigned char* userKey, const int bits, void* key);
    ...
}
```

**原则**：标准库先补齐链接依赖声明，用户只需 `import std.crypto.aes` 即可，axc 自动带上 `-lcrypto`。

### 3.5 本次不动的模块与特性

- **`std.math` 下的 `decimal`**：采用编译器自实现的 128 位定点数（`ax_i128`），本次减法不触碰，后续单独评估。
- **单继承 `class`**：保留，仅砍掉多重继承和接口。

---

## 四、嵌入 C（FFI）作为补充

当 ax 标准库仍不覆盖某个极特殊需求时，用户通过 `extern "C"` + `unsafe {}` 嵌入 C：

```ax
extern "C" {
    int my_special_init(void);
    int my_special_compute(int x, int y);
}

fn main() {
    unsafe {
        my_special_init()
        var r: int
        r = my_special_compute(3, 4)
        io.writeLine(strconv.itoa(r))
    }
}
```

**原则**：标准库先补齐；真正不够的，才让用户嵌入 C。ax 编译器本身不内置 async/await、SIMD 等复杂特性，用户需要这些时，自己写 C 模块，通过 FFI 调用。

---

## 五、Before / After 代码对比

### 场景 1：加密（标准库齐全，ax 薄包装）

**Before（ax 层可能暴露 C 指针，用户手动管理生命周期）：**

```ax
import std.crypto.aes
var ctx: *void
ctx = aes_ctx_new()
defer aes_ctx_free(ctx)
var enc: string
enc = aes_encrypt_raw(ctx, "hello world", key)
```

**After（ax 层薄包装，一句话，C 层复杂度隐藏）：**

```ax
import std.crypto.aes

fn main() {
    var key: [32]unsigned char
    var enc: string
    enc = crypto.aes.encrypt("hello world", key)  // ax 层简洁 API
    io.writeLine(enc)
}
```

### 场景 2：并发（ax 不再内置 async/await，用户通过 FFI 嵌入 C 线程库）

**Before（ax 内置 async/await，编译器复杂）：**

```ax
async fn fetch(url: string) -> string {
    var data = await http.get(url)
    return data
}
```

**After（ax 语法极简，并发下放到 C 层，用户通过 FFI 调用）：**

```ax
extern "C" {
    int pthread_create(void* thread, void* attr, void* (*start_routine)(void*), void* arg);
    void* pthread_join(void* thread, void** retval);
}

fn threadEntry(arg: *void) -> *void {
    return null
}

fn main() {
    var tid: *void
    unsafe {
        pthread_create(tid, null, threadEntry, null)
        pthread_join(tid, null)
    }
}
```

---

## 六、执行路线图（分阶段）

### Phase 1：审计与标记（v0.0.33）

- 遍历 `rust/src/`：给每个语言特性打“保留/砍掉”标签。
- 遍历 `axc/std/`：确认 54 个模块全部保留，检查每个模块是否为“薄包装”形式（ax 层 API 简洁，底层 C 调用）。
- 遍历 `axc/rtc/`：确认 C 运行时只保留核心（内存分配、基础字符串、文件 I/O、setjmp 基础），移除对第三方 C 库的封装（`axrt_aes.c`、`axrt_hmac.c`、`axrt_gzip.c`、`axrt_zlib.c`、`axrt_sqlite.c`、`axrt_tls.c` 等）。
- 写出本计划文档 `docs/AXLANG_REDUCTION_PLAN.md`，钉死清单。
- 冻结语言规范：不再添加新语言特性描述；同步删除 `docs/axlang-language-spec-*.md` 中对应的已移除特性章节。

**产出**：`docs/AXLANG_REDUCTION_PLAN.md`（本文件），砍减标签清单。

### Phase 2：语言特性收缩（v0.0.34–v0.0.35）

- 移除 `async`/`await`、`Future<T>` 相关 AST 节点和代码生成。
- 移除 `vector<T,N>`、`@simd`、SIMD intrinsics 支持。
- 移除 `panic`/`recover` 的 setjmp/longjmp 运行时；改为返回码/`errors` 模块。
- 移除 `inline asm` (`Expr::InlineAsm`)。
- 砍掉运算符重载 `@alias("operator+")`，保留函数重载。
- 简化类系统：砍掉多重继承和接口，保留单继承。
- 砍掉 const 泛型 `type Buffer<T, const N> = T[N]` 这类 ax 层语法。
- 移除 `binding/cheader`（C.header 自动绑定）。
- 同步移除 `tests/` 下对应的已移除特性测试用例，并更新 `tests/runtests.py` 预期通过列表。

**产出**：更精简的 `rust/src/`，`axc.exe` 不再包含上述特性代码。

### Phase 3：标准库薄包装完善（v0.0.36–v0.0.37，与 Phase 2 并行）

- 所有 54 个标准库模块保留，重构为“ax 薄包装 + C 底层”。
- 检查每个模块的 ax API：是否简洁？是否见文知义？是否配合 `defer`/`move`？
- 底层 C 原语（`ax_*`）保持在 `axc/rtc/`，对第三方库（OpenSSL/zlib/SQLite）的绑定保留在 C 层。
- 新增 `docs/FFI-GUIDE.md`：教用户如何通过 `extern "C"` + `unsafe` 嵌入 C 补充标准库未覆盖的功能。

**产出**：`axc/std/` 全部模块为薄包装形式；`docs/FFI-GUIDE.md`。

### Phase 4：编译器工具链精简（v0.0.38+）

- 将 `dap/`、`lsp/`、`fmt_spec/`、`semver/` 移出 `rust/src/`，不再编译进 `axc.exe`。
- `axc.exe` 只保留 `cli`、`diag`、`types`、`frontend`、`sema`、`backend`、`driver` 核心模块。
- 二进制体积目标：从 ~1.1 MB 进一步压缩，启动更快，编译更稳定。

**产出**：更轻量的 `axc.exe`，仅含编译器核心。

### Phase 5：验证与发布

- 运行 `python tests/runtests.py` 全量测试，确保核心功能无回归。
- 预留不兼容项清单：旧代码若用到 async/await、SIMD、运算符重载、多重继承、const 泛型，需手动迁移。
- 发布精简版 axlang（建议标记为 v1.0.0-minimal 或 v0.1.0-minimal）。

**产出**：发布版本 + 迁移指南。

---

## 七、内存安全与“编译器拦截”如何保证

砍减法后，ax 靠以下机制保证内存安全不泄漏、编译期拦截错误：

| 机制                | 作用                                         | 砍减法后的变化    |
| ----------------- | ------------------------------------------ | ---------- |
| 静态类型系统            | 编译期捕获类型错误，无运行时类型混淆                         | 不变，继续保留    |
| move 语义           | 变量赋值后源变量置零，防止 double free / use-after-free | 不变，继续保留    |
| defer             | 作用域退出自动释放资源，防止泄漏                           | 不变，继续保留    |
| 编译期所有权分析          | 零运行时开销，无 GC 线程、无引用计数                       | 不变，继续保留    |
| 链接时无用代码消除         | 只保留被调用的函数段，二进制体积小                          | 不变，继续保留    |
| 返回码 / `errors` 模块 | 替代 panic/recover，错误在调用点显式处理                | 新增为主错误处理方式 |

**关键变化**：砍掉 `panic/recover` 的 `setjmp/longjmp` 后，ax 不再在运行时维护恢复点栈；错误通过返回码或 `errors` 模块在编译期/调用点显式处理，进一步简化了运行时，也消除了与 `defer` 交互的复杂性。

---

## 八、风险与 Trade-off

| 风险           | 说明                               | 应对                                                                                                      |
| ------------ | -------------------------------- | ------------------------------------------------------------------------------------------------------- |
| 向后兼容性破坏      | 砍掉后，旧代码无法直接编译                    | 提供迁移指南（含 const 泛型、多重继承等具体迁移示例，见下文「迁移示例」），将移除特性的旧代码示例归档到 `archive/stdlib-removed/`（避免与既有 `legacy/` 归档混淆） |
| 标准库重构工作量大    | 54 个模块都要检查是否为“薄包装”形式             | 分批进行，每批完成后跑全量测试                                                                                         |
| 用户并发需求       | 移除 async/await 后，高并发 I/O 需用户自行处理 | 推荐通过 C 线程库（pthread/WinThread）或用户态状态机实现，ax 层提供 `sync`/`atomic` 基础原语                                      |
| 编译器自身复杂度未立即降 | 砍语言特性不一定立即减少 Rust 代码量            | 分阶段删除死代码，`main.rs` 已标注 `#![allow(dead_code)]` 可逐步清理                                                     |
| 用户使用门槛提高     | 用户需要自己写 C 绑定调用 OpenSSL/zlib 等    | 提供 `FFI-GUIDE.md` 和常用 C 库的绑定模板；标准库薄包装已覆盖大部分需求                                                           |


### 迁移示例

**const 泛型 → 普通泛型**

Before（已移除）：
```ax
type Buffer<T, const N> = T[N]
var buf: Buffer<int, 1024>
```

After：
```ax
// 方案 A：普通切片（运行时长度，由 ax 内存管理）
var buf: []int
// 方案 B：固定长度数组由 C 层 T[N] 处理，ax 层不再提供 const 泛型语法
```

**多重继承 → 单继承 + 组合**

Before（已移除）：
```ax
class A : B, C {
    // 从 B 和 C 继承
}
```

After：
```ax
class A : B {
    var c: C  // 组合替代多重继承
}
```

**运算符重载 → 普通函数**

Before（已移除）：
```ax
@alias("operator+")
fn add(a: MyType, b: MyType) -> MyType { ... }

var c = a + b
```

After：
```ax
fn add(a: MyType, b: MyType) -> MyType { ... }

var c = add(a, b)
```

---

## 九、验收标准

- [ ] `docs/AXLANG_REDUCTION_PLAN.md` 完成并评审通过
- [x] `async`/`await`、`Future<T>` 相关代码从 `rust/src/` 完全移除，编译通过
- [x] SIMD `vector<T,N>`、`@simd` 相关代码从 `rust/src/` 完全移除，编译通过
- [x] `panic`/`recover` 的 setjmp/longjmp 运行时移除，改为返回码/`errors`
- [x] `inline asm` (`Expr::InlineAsm`) 移除
- [x] 运算符重载 `@alias("operator+")` 移除，保留函数重载
- [x] 多重继承和接口移除，保留单继承
- [x] const 泛型 `type Buffer<T, const N> = T[N]` ax 层语法移除
- [x] `binding/cheader`（C.header 自动绑定）移除
- [x] `dap/`、`lsp/`、`fmt_spec/`、`semver/` 移出 `rust/src/`，不再编译进 `axc.exe`
- [ ] `axc/std/` 54 个模块全部保留，每个模块为 ax 薄包装形式
- [ ] `python tests/runtests.py` 全量测试通过，无新回归
- [ ] `docs/FFI-GUIDE.md` 完成，教用户通过 `extern "C"` + `unsafe` 嵌入 C

---

## 十、建议下一步

1. **评审本计划文档**，确认“语言特性砍什么 / 标准库全保留但薄包装 / FFI 作为补充”符合预期。
2. **优先砍语言特性**：从 SIMD、inline asm、运算符重载、const 泛型 这些使用率低、改动风险小的开始；async/await 和 panic/recover 最后处理（牵动运行时，风险最高）。
3. **并行重构标准库**：检查 `axc/std/` 下每个模块，确保 ax 层 API 简洁、底层 C 调用、配合 `defer`/`move`。
4. **每阶段后跑全量测试** (`python tests/runtests.py`)，确保核心铁律（无 GC、内存安全、极致性能、语法简单）不被破坏。

---

*本文件为 axlang 减法计划的源文件，执行过程中如有调整，应在此文件中同步更新版本号与变更记录。*