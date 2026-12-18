# axc — axlang 编译器

**Git 远端**: https://github.com/lansn/axlang.git  
**Git 远端（Gitee）**: https://gitee.com/lansn/axlang.git  

**版本**: 0.0.32  

axlang 是一种静态类型、编译型、面向对象的系统级编程语言。编译器 `axc` 用 Rust 实现，生成标准 C11 代码，最终由系统 C 编译器进行代码生成。编译器、标准库和文档都在同一个仓库中开发。

语言真相唯一来源是 `docs/axlang-language-spec-zh.md`（中文）/ `docs/axlang-language-spec.md`（英文）。缺口与偏差见 `docs/AXLANG_PEER_GAP_ANALYSIS.md`。

> **实现语言：Rust**（`rust/`，单个 exe 约 1.1 MB，零运行时依赖）。
>
> **接手本项目**：先读 `docs/axlang-language-spec-zh.md`。

---

## axlang 铁律（Core Tenets）

axlang 以以下四条铁律作为语言设计与实现的绝对底线，任何特性、扩展或优化均不得违背：

### 1. 无运行时垃圾回收（No Runtime GC）

axlang 是系统级编程语言，**不引入运行时垃圾回收（Runtime GC）**：

- **无 GC 线程**：运行时不包含任何后台垃圾回收线程，无 STW（Stop-The-World）暂停。
- **无引用计数**：对象生命周期由程序显式控制，不自动插入 retain/release。
- **手动内存管理**：分配使用 `malloc` / arena，释放使用 `free` / `ax_arena_free` / `defer`，全部由程序显式完成。
- **编译期所有权**：`move` 语义在编译期将源变量置零（数组 `len=0,data=NULL`，对象 `NULL`），防止 double free，运行时零开销。
- **链接时无用代码消除**：编译使用 `-ffunction-sections -fdata-sections -Wl,--gc-sections`，仅删除从未被调用的函数段，属于编译链优化，**不影响运行时行为**。

```ax
// 示例：显式 arena 管理，defer 保证释放
arena = ax_arena_create()
defer ax_arena_free(arena)
```

### 2. 内存安全（Memory Safety）

- **静态类型系统**：在编译期捕获类型错误，杜绝运行时类型混淆。
- **move 语义**：防止 double free 和使用后释放（use-after-free）。
- **defer 保底释放**：保证资源在作用域退出时释放，防止泄漏。
- **编译期所有权分析**：运行时零开销，无运行时检查开销。

### 3. 极致性能（Extreme Performance）

- **单 exe 约 1.1 MB，零运行时依赖**：启动即运行，无需运行时环境。
- **标准 C11 代码生成**：由系统 C 编译器编译，充分利用后端优化，不使用任何 GCC/Clang 扩展（`__int128`、`__builtin_*`、`__attribute__` 均禁止）。
- **函数级分段 + 链接时 GC**：`-ffunction-sections -fdata-sections -Wl,--gc-sections` 删除未引用代码段。
- **标准库预编译 `.o` 缓存**：用户编译时通过 `axc compile-std` / `axc compile-core` 直接链接预编译的 `.o` 文件，无需每次重新编译标准库。
- **无 GC 线程、无引用计数**：运行时零暂停、零额外开销。

### 4. 语法简单易学（Simple Syntax, Easy to Learn — 见文知意）

- **C 风格声明**：仅支持 `Type name;`（如 `int x;`、`void draw();`），不支持 `name: Type;` 或 `var name: Type = ...`。
- **关键字精简**：约 48 个关键字，运算符最长匹配，语法结构直观。
- **一个文件 = 一个模块**：模块路径即目录结构，`import a.b` 对应 `a/b.ax`。
- **精准诊断**：错误信息精准指向行列，支持文本/JSON 诊断格式。
- **见文知意**：代码即文档，读代码就能理解其意图，无需查阅厚重手册。

---

## 关键特性落地进度（v0.0.32）

| 领域 | 状态 | 详情 |
|------|------|------|
| 函数 | ✅ | `@inline` / `@noinline` / `@cold` / `@section` / `@weak` / `@alias` / `@volatile` / `@threadLocal` 属性；按参数数量+类型的函数重载；通过 `@alias("operator+")` 进行运算符重载 |
| 泛型 | ✅ | 完整泛型 X-P0-3：函数级 `fn<T>(...)`、结构体字段泛型 `struct Box<T>`、单态化完整链路（模板物化、mangle、实例注册表、`pending_insts` 重查）；`struct Foo { int arr[5] }` 字段数组已修复 |
| const 泛型 | ✅ | `type Buffer<T, const N> = T[N]`；数组长度先 `eval_const` 后 `check_expr` |
| async/await | ✅ | 轻量协程：`async`/`await`、`Future<T>`、C 代码生成 stub |
| panic/recover | ✅ | `setjmp`/`longjmp` 恢复点栈；`recover()` 在 defer 内合法；未 recover 回退到 `ax_trap(R_PANIC)` exit(2) |
| SIMD | ✅ | 向量类型 `vector<T, N>` / `TyS::Vector(Ty, i64)`；`splat`/`extract`/`insert`/`len` intrinsic；`ax_simd_*` 助手函数；`@simd` 属性 |
| 链接控制 | ✅ | `-l` / `-L` / `--link-arg`；Windows 链接 `-lcrypt32 -lbcrypt -lmsvcrt -lmsvcrt-os` |
| C.header 绑定 | ✅ | `C.header` 声明权威规则；`is_extern_c_lib` 守卫 `ax_*` 运行时函数 |
| 内存追踪 | ✅ | `AXC_TRACK_MEM=1` → `-DAX_TRACK_MEM`；`ax_alloc → ax_alloc_tracked`；通过 `tests/leak_scan.sh` 泄漏扫描 |
| 交叉编译 | ✅ | host mingw64 16.2.0；ARM / RISC-V / AArch64 / 龙芯工具链（会话内 export PATH） |
| OpenSSL + zlib | ✅ | `axrt_aes.c` / `axrt_hmac.c`（OpenSSL EVP/HMAC，`#ifdef HAVE_OPENSSL`）；`axrt_gzip.c` / `axrt_zlib.c` / `axrt_flate.c`（zlib，`#ifdef HAVE_ZLIB_H`）；编译时探测 `probe_openssl_available()` / `probe_zlib_available()` |
| 全局编译超时 | ✅ | 300 秒后强制退出，退出码 3，作为 `resolve_type_g` / 宏展开 / 解析器死循环的最后兜底 |
| 宏深度限制 | ✅ | `MAX_MACRO_DEPTH = 64`，超限报 `E2018` |
| 块嵌套深度限制 | ✅ | `MAX_BLOCK_DEPTH = 1024`，超限报 `E2025`；编译逻辑运行在 64 MiB 大栈线程（`AXC_STACK_MB` 可覆盖） |
| 类语法简化 | ✅ | 成员默认 `public`，仅私有显式写 `private`；废除 `protected`；构造函数用类名同名 `Name(params)`，废除 `constructor` 关键字和命名构造 `constructor.Name`；继承/实现统一用 `:`（`class Dog : Animal`、`class MyRect : ShapeBase, Shape`）；`struct` 不能写 `:` |

---

## 用法

```bash
dist\axc.exe check samples\01_hello.ax        # 词法 / 语法 / 语义检查
dist\axc.exe build samples\01_hello.ax -o hi  # 生成 C11 + 调用系统 C 编译器产出可执行文件
dist\axc.exe run   samples\01_hello.ax        # build 后立即执行
```

选项：`-o <path>`、`--emit=c`、`--dump=ast|types|c`、`--diag=text|json`、`-Werror`、`--cc=<path>`、`--keep`、`--lang=en|zh`（诊断语言，默认英文；亦可 `AXC_LANG` 或 `axc.toml`）、`-V/--version`。

退出码：`0` 成功、`1` 有 error 级诊断、`2` 目标程序运行时崩溃（R101–R107）、`3` 全局编译超时。

### 标准库预编译

```bash
dist\axc.exe compile-core    # 预编译 axrt 运行时 + 标准库为 .o 缓存（--track-mem 为追踪变体）
dist\axc.exe compile-rtc     # 仅预编译 axrt 运行时
dist\axc.exe compile-std     # 仅预编译标准库
```

`dist/` 发行包已随版本打包全部预编译的 `.o` + `.hash` 缓存，用户可直接使用，无需首次运行预编译。`axc` 启动时不自动执行预编译，若缓存缺失会回退到现场编译。

---

## 构建

```bash
cd rust && cargo build --release    # → rust/target/release/axc.exe（约 1.1 MB）
cp target/release/axc.exe ../dist/axc.exe
```

`rust\build.cmd` 是 cmd 下的等价脚本（先查 PATH，查不到回落 `~/.cargo/bin`——Windows 的环境变量在进程启动时就固定了，rustup 装完后**已开着的**终端里 `cargo` 仍不可见）。工具链配置（本机缺 `link.exe`，改用 GNU target + `rust-lld`）记在脚本头部。

部署：`cargo build --release` 后，将 `axc.exe` 复制到 `dist/`，同步 `rt/`/`std/`/`lib/`，然后 `md5sum` 双校验。

---

## 示例

`samples/` 下有 12 个可直接运行的程序 + `samples/demo/` 下的多模块工程，覆盖类型、控制流、类与接口、错误处理（`result` + `match`、`try`/`catch`/`finally`）、容器、金额、`defer`、崩溃演示和完整业务示例：

```bash
python samples/run_all.py     # 一次跑完，打印每个程序的输出
```

详见 `samples/README.md`。

---

## 结构

```
axc/rtc/axrt.{h,c}           运行时：字符串、decimal、数组、map（插入序），
                             控制台 UTF-8（ax_console_utf8，仅交互式终端切换代码页）
rust/src/main.rs             入口 + crate 级导览（管线、模块职责、退出码契约、
                             编译超时）
rust/src/cli.rs              子命令、C 编译、执行、退出码、运行时目录探测、
                             OpenSSL/zlib/sqlite 探测
rust/src/diag.rs             诊断收集 + text/JSONL 输出（排序键 path,line,col,code）
rust/src/types.rs            类型表示、canonical、assignable 唯一入口
rust/src/frontend/           前端：lexer.rs 词法，parser.rs 语法，
                             ast.rs AST 节点 + --dump=ast 序列化
rust/src/sema/               语义：mod.rs 主类与语义槽 slots，
                             stmt.rs 语句级，expr.rs 表达式级，
                             member.rs 成员访问/方法调用/常量求值
rust/src/backend/            C11 后端：mod.rs 程序级（类拉平、vtable、main 包装），
                             codegen_fn.rs 语句级（defer/try/catch 展开、while 条件帧 drop），
                             codegen_expr.rs 表达式级 + match
dist/axc.exe                 分发产物（release 构建的拷贝）
legacy/                      已归档的 Python 参照实现（zip，不参与构建）
samples/                     可直接运行的示例 + run_all.py
tests/                       用例：lex/parse/sema/own/run/mod（mod 为多文件模块用例：
                             tests/mod/<ID>/main.ax）
tests/runtests.py            用例驱动器
```

每个源文件头部的 `//!` 注释写明职责、输入输出与关键不变量，是深入了解的第一入口。

运行时 `axc/rtc/` 与实现语言无关：生成代码 `#include "axrt.h"`，`build` 时会把它拷进临时目录一起编译。

---

## 内存管理 / 无运行时 GC

axlang 是系统级编程语言，**不引入运行时垃圾回收（Runtime GC）**：

- **无 GC 线程**：运行时不包含任何后台垃圾回收线程，无 STW（Stop-The-World）暂停。
- **无引用计数**：对象生命周期由程序显式控制，不自动插入 retain/release。
- **手动内存管理**：分配使用 `malloc` / arena，释放使用 `free` / `ax_arena_free` / `defer`，全部由程序显式完成。
- **编译期所有权**：`move` 语义在编译期将源变量置零（数组 `len=0,data=NULL`，对象 `NULL`），防止 double free，运行时零开销。
- **链接时无用代码消除**：编译使用 `-ffunction-sections -fdata-sections -Wl,--gc-sections`，仅删除从未被调用的函数段，属于编译链优化，**不影响运行时行为**。

```ax
// 示例：显式 arena 管理，defer 保证释放
arena = ax_arena_create()
defer ax_arena_free(arena)
```

内存泄漏追踪：使用 `AXC_TRACK_MEM=1` 构建以启用 `-DAX_TRACK_MEM`；`ax_alloc` 路由到 `ax_alloc_tracked`；运行 `tests/leak_scan.sh` 扫描泄漏分配。

---

## FFI / unsafe

axlang 支持 `extern "C" { ... }` 声明外部 C 函数，以及 `unsafe { ... }` 块调用它们。设计遵循“一看代码就能懂”原则：`extern` 函数仅签名声明、无函数体；`unsafe` 块在 C 后端直接展开块内容（C 本身即不安全），无额外运行时开销。

```ax
extern "C" {
    int puts(string s);
}

int main() {
    unsafe {
        puts("hello from axlang FFI")
    }
    return 0
}
```

- `extern "C" { int foo(string s); }`：声明外部 C 函数，`ret` 与 `params` 按 axlang 类型系统解析；函数不得有函数体（否则 `E3046`）。
- `unsafe { ... }`：包裹对 extern 函数的调用，直接生成 C 层调用，无包装、无运行时检查。
- 测试：`tests/run/FFI-1.ax` + `FFI-1.out`。

---

## 测试

```bash
python tests/runtests.py            # 全量（自动探测编译器）
python tests/runtests.py run -v     # 只看端到端，逐条打印
python tests/runtests.py --axc=xxx  # 指定编译器（默认 rust/target/release → dist）
```

- 负例（`lex|parse|sema|own`）：首行 `// EXPECT: E4001`，断言**恰好一条**诊断且 code 相符；`// EXPECT: PASS` 表示应无错误。
- 正例（`run`）：同目录放 `<ID>.fixture`（`AX_DB_FIXTURE`）、`<ID>.out`（期望 stdout，逐字节）、`<ID>.exit`、`<ID>.errsub`、`<ID>.args`。
- 泄漏扫描：`tests/leak_scan.sh dist/axc.exe tests/run`（在 `AXC_TRACK_MEM=1` 下运行每个 `.ax`）。

当前：测试套件通过，v0.0.31 代码生成变更（while 条件帧 off-by-one + 条件临时立即 drop）未引入新回归。预先存在的泄漏/崩溃用例（如 `Robust-RT-*`、`channel_test`、`db_sqlite_test`、`file_handle_test`、`crypto_test`、`c_field_test`）单独跟踪，与本版本无关。

---

## 标准库（Stdlib）

axlang 标准库源码以 ax 语法编写，位于 `axc/std/`（随编译器发布至 `dist/axc/std/`）。`axc` 编译器解析其语义并生成 C11 代码。标准库 `.c` 文件预编译为 `.o` 目标文件，缓存至 `dist/obj/win/lib/`（以及生成的 C 在 `dist/axc/lib/gen/`），用户编译时由系统 C 编译器链接所有 `.o` 文件，避免每次重新编译标准库。

详细落地状态见 `docs/STDLIB-ACTUAL.md`。

### 发行包布局（`dist/`）

- `axc.exe` — 编译器可执行文件（位于 `dist/` 根目录）
- `gcc/bin/` — 平台随发的 gcc（Windows 为 `gcc.exe`），axc 优先在此查找，未找到再回落到 `$PATH`
- `axc/rtc/` — C 运行时源码（`axrt.h`、`axrt_core.c`、`axrt_str.c`、`axrt_file.c`、`axrt_json.c`、`axrt_os.c`、`axrt_sync.c`、`axrt_atomic.c`、`axrt_time.c`、`axrt_strconv.c`、`axrt_csv.c`、`axrt_decimal.c`、`axrt_filepath.c`、`axrt_rand.c`、`axrt_sort.c`、`axrt_aes.c`、`axrt_hmac.c`、`axrt_gzip.c`、`axrt_zlib.c`、`axrt_flate.c`、`axrt_tls.c`、`axrt_sqlite.c` 等）
- `axc/stdlib/` — 标准库 C 声明头文件 `axc_stdlib.h`
- `axc/obj/win/lib/` / `dist/axc/lib/gen/` — 预编译 `.o` + `.hash` 缓存（用户编译时复用）
- `axc/std/` — 标准库 ax 源码文件（`io.ax`、`json.ax`、`os.ax`、`strconv.ax`、`math.ax`、`errors.ax`、`string.ax`、`file.ax`、`sync.ax`、`atomic.ax`、`net/url.ax`、`crypto/tls.ax`、`db/sqlite.ax` 等）

### 已落地模块（版本 0.0.31，按优先级 P0→P3）

io、math、json、file、os、strconv、string、sync、atomic、errors、decimal、Int/Float/Bool/Enum、Array、Map、Range、thread/queue、filepath、rand、sort、slices、bytes、unique、bufio、csv、log、net.url、crypto.tls、db.sqlite。

标准库函数名统一采用 camelCase 风格，例如：

- `io.readLine`、`io.readFile`、`io.write`、`io.writeLine`
- `math.abs`、`math.max`、`math.sqrt`、`math.pow`、`math.sin`、`math.cos`、`math.tan`、`math.exp`、`math.log`、`math.isNaN`、`math.isInf`
- `json.parse`、`json.stringify`、`json.marshalIndent`、`json.valid`
- `os.getenv`、`os.exit`、`os.getwd`、`os.chdir`、`os.getpid`、`os.getppid`、`os.hostname`、`os.setenv`、`os.unsetenv`
- `strconv.atoi`、`strconv.itoa`、`strconv.parseBool`、`strconv.formatBool`、`strconv.parseFloat`、`strconv.formatFloat`、`strconv.parseInt`、`strconv.formatInt`、`strconv.parseUint`、`strconv.formatUint`、`strconv.canBackquote`、`strconv.quote`、`strconv.unquote`
- `string.compare`、`string.contains`、`string.indexOf`、`string.trim`、`string.toUpper`、`string.toLower`、`string.repeat`、`string.replace`、`string.startswith`、`string.endswith`、`string.isDigit`、`string.isAlpha`、`string.isSpace`、`string.isLower`、`string.isUpper`、`string.isAlnum`
- `file.open`、`file.create`、`file.append`、`file.remove`、`file.rename`、`file.exists`、`file.mkdir`、`file.isDir`、`file.isFile`、`file.size`、`file.modTime`、`file.writeAll`、`file.chmod`、`file.chtimes`、`file.tempFile`
- `sync.mutexLock`、`sync.mutexUnlock`、`sync.rwmutexLock`、`sync.rwmutexUnlock`、`sync.rwmutexRLock`、`sync.rwmutexRunlock`、`sync.waitgroupAdd`、`sync.waitgroupDone`、`sync.waitgroupWait`、`sync.onceDo`
- `atomic.addInt`、`atomic.loadInt`、`atomic.storeInt`、`atomic.compareAndSwapInt`
- `errors.newError`、`errors.errorIs`、`errors.errorAs`
- `net.url.encode`、`net.url.decode`（通过 `std.net.url`）
- `crypto.tls.ctxNew`、`crypto.tls.ctxSetCaFile`、`crypto.tls.ctxFree`、`crypto.tls.connect`、`crypto.tls.send`、`crypto.tls.recv`、`crypto.tls.close`（通过 `std.crypto.tls`，`#ifdef HAVE_OPENSSL`）
- `db.sqlite.open`、`db.sqlite.exec`、`db.sqlite.prepare`、`db.sqlite.bindText`、`db.sqlite.bindInt`、`db.sqlite.step`、`db.sqlite.columnText`、`db.sqlite.columnInt`、`db.sqlite.columnCount`、`db.sqlite.finalize`、`db.sqlite.close`（通过 `std.db.sqlite`，`#ifdef HAVE_SQLITE3`）

所有 ax 源码通过 `extern "C"` 声明底层 `ax_*` C 原语，由 `unsafe {}` 块调用，底层依赖 `axc/rtc/axrt.h` / `axrt_*.c` 提供的 C 运行时原语。

### OpenSSL / zlib / SQLite 可用性

`HAVE_OPENSSL` / `HAVE_ZLIB_H` / `HAVE_SQLITE3` 仅在编译时检测到对应系统开发库时通过 `-D` 传递（`probe_openssl_available()` / `probe_zlib_available()` / `probe_sqlite3_available()`）。未安装时受影响模块降级为 stub，无链接错误。

---

## 注意

- 需要 C 编译器（可用 `--cc` 或 `$AX_CC` 指定）。`dist\axc.exe` 是 Rust 编译的独立程序，不依赖 Python。
- 跑 `tests/runtests.py` / `samples/run_all.py` 需要 Python 3（只是驱动脚本，不是编译器实现）。
- `decimal` 用标准 C11 struct `ax_dec`（`ax_i128 { int64_t hi; uint64_t lo }` 系数 + `int32_t scale`，24 字节实际/32 字节对齐；`CONFLICT-5` 收口），语义是 128 位十进制定点，无任何 GCC/Clang 扩展。
- 未实现清单（完整借用生命周期、arena、匿名函数后端、time 模块）见 `docs/AXLANG_PEER_GAP_ANALYSIS.md`。
- Git：`git push github main` + `git push origin main:master`；`.workbuddy/` 不入库；并发会话共享工作树，严禁 `git add -A`，按文件名逐个 add。

---

## Windows 中文显示

生成的可执行文件在 Windows 控制台里输出中文不需要手动 `chcp`：`main` 入口会调用 `ax_console_utf8()`，把控制台代码页从系统默认（中文系统是 936/GBK）切到 UTF-8，退出时（含运行时崩溃 `exit(2)`）自动恢复原值。

- 只在**真正连着控制台**时切换（`_isatty` 判断）。重定向到文件或管道时字节原样写出，代码页不动，所以 `axc run x.ax > out.txt` 得到的是纯 UTF-8 文本，测试里的逐字节比对也不受影响。
- 若某个终端仍显示方块/问号，那是**控制台字体**没有中文字形（选 Consolas 或新宋体即可），不是编码问题。
- **源文件必须是 UTF-8**。用记事本「ANSI」或 GBK 保存的 `.ax` 会直接报 `axc: 源文件不是合法 UTF-8`（这是有意的：不猜编码，避免静默产出乱码字符串）。

---

## 交叉编译工具链（会话内需 export PATH）

- host：mingw64 16.2.0
- ARM：`portable/arm-toolchain/bin`
- RISC-V：`portable/riscv-toolchain/bin`
- AArch64：`portable/aarch64-toolchain/bin`
- 龙芯：`portable/loongarch-toolchain`