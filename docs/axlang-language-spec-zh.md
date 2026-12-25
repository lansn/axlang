# axlang 语言详细说明书

**Git 远端**：https://github.com/lansn/axlang.git  
**Git 远端（Gitee）**：https://gitee.com/lansn/axlang.git  

**版本**：0.0.32  
**编译器**：axc（Rust 实现，生成 C11 代码，再由系统 C编译器 编译）  
**真相源**：`rust/src/` 编译器源码（相对 axc 安装目录）  
**适用**：以编译器源码为准，与之前的设计文稿和实现规格书同步更新

---

## 1. 语言概览

axlang 是一种静态类型、编译型、面向对象的系统级编程语言，编译器为单 exe（约 1.1 MB），产物为 C11 源码，再由系统 C 编译器（gcc）生成最终可执行文件。

### 1.1 编译管线

```
.ax 源码 (UTF-8)
   │ frontend::lexer   字符流 → Token 流（码点列号、插值片段化）
   ▼
Token 流
   │ frontend::parser  Token 流 → AST（错误恢复、歧义消解）
   ▼
AST Module ───────────► sema：检查结论全部写入 Sema::slots（键=节点 id）
   │
   ▼
AST + slots
   │ backend（mod / codegen_fn / codegen_expr）
   ▼
单个 C 翻译单元（纯 ASCII）+ axrt.h
   │ cli：调用系统 cc（gcc，可 --cc 指定）
   ▼
可执行文件 / 共享库 / 静态库
```

### 1.2 退出码契约（对外承诺，勿改）

| 码 | 含义 |
|----|------|
| 0  | 成功 |
| 1  | 有 error 级诊断 |
| 2  | 目标程序运行时崩溃 |

### 1.3 CLI 子命令与选项

```
axc [check|build|run|env] <file1.ax> [file2.ax] ... [选项]
```

不写子命令时，等价于 `axc run <file1.ax> [file2.ax] ...`（构建后立即执行）。多个 `.ax` 文件会独立编译为 `{文件名}.o`（带内容哈希缓存），最后全部链接在一起生成最终产物。

| 子命令 | 含义 |
|--------|------|
| `check` | 只做词法→语法→语义检查，报诊断，不生成 C（必须显式写出） |
| `build` | 生成 C11 源码并调用 cc 产出可执行文件 |
| `run`   | build 后立即执行，产物放临时目录，跑完即删（省略子命令时的默认行为） |
| `compile-core` | 预编译 axrt 运行时和标准库为 .o 缓存，后续 `axc run`/`axc build` 直接复用，无需重新编译库代码。发行包 `dist/` 已随版本打包全部预编译的 `.o` + `.hash` 缓存，用户直接使用即可，无需首次运行 `axc compile-core`。axc 启动时不自动执行预编译，若缓存缺失会回退到现场编译 |
| `compile-rtc` | 仅预编译 axrt 运行时为 .o 缓存（不含标准库） |
| `compile-std` | 仅预编译标准库为 .o 缓存（不含运行时） |
| `env`   | 显示或设置编译器环境（类似 `go env`），不需要 file 参数 |
| `targets` | 列出已知交叉编译目标与各目标工具链的可用状态 |
| `doc`   | 从 `/** */` 文档注释生成 Markdown API 文档（C3 工具链三件套之一）。`axc doc <file1.ax> [file2.ax ...] [-o out.md]`——无 `-o` 输出到 stdout，多文件 + `-o` 合并写出。只做词法/语法分析 + 源码注释扫描（零侵入，不改 lexer/parser/AST），按行号就近关联（允许隔属性行 `@xxx` 与空行）；只收录 `public` 项（函数/struct/class/interface/enum/type 别名/const 及类内 public 字段与方法），签名由 AST 重建。见 `tests/docgen/fixture.ax` |
| `fmt`   | 行级规范化格式化器（C3 工具链三件套之二）。`axc fmt <file1.ax> [file2.ax ...] [-o out]`——无 `-o` 输出到 stdout。规则：4 空格缩进、`{` 前空格、二元运算符两侧空格（`,` / `;` 后单空格）、`}` 后注释同行衔接、单行 `{ ... }` 保持原形态、顶层项之间按源码空行数折叠为至多一个空行、块注释剥离公共前导空白后重排缩进（文档注释 `*` 对齐保真）、extern 块内与括号深度 > 0 时保留原换行。词法级实现（token + 注释 span 重建），不做语义分析；幂等（fmt(fmt(x)) == fmt(x)）。见 `tests/fmt/fixture.ax` |
| `get`   | 包管理依赖拉取（GAP C1）。按当前目录 package.json 的 `deps` 段从 git 仓库克隆依赖到 `vendor/<包名>@<版本>/`，并把 `<包名> <版本> <commit-sha>` 记入 `package.lock` 版本锁定。值形如 `"<repo-url>@<tag|branch|sha>"`。lock 与 [deps] 版本一致且目录存在时不联网直接复用（`[locked]`）；版本变更时 fetch + checkout（`[updated]`）。`import <包名>.<模块>` 在常规搜索根未命中后自动到 vendor 目录解析；依赖已声明未拉取报 E3064。`vendor/` 加入 .gitignore（可重建产物），`package.lock` 必须入库（构建可复现） |
| `doctor` | 当前目标（host 或 `--target` 指定）的工具链与运行时自检：C 编译器、ar、发行包目录、.o 缓存逐项报告 ✓/✗ 并给出修复指引；退出码 0 = 全通过，1 = 有缺失 |

通用选项：

| 选项 | 别名 | 含义 |
|------|------|------|
| `-I <dir>` | `--include` | 追加模块搜索根（可多次；入口文件目录优先） |
| `-o <path>` | `--output` | 输出文件名 |
| `--emit=c` | `-c` | 只输出生成的 C 源码到 stdout |
| `--dump=ast\|hir\|types\|c` | | 打印中间产物 |
| `--diag=text\|json` | | 诊断格式，json 为 JSONL |
| `-Werror` | | 警告升级为错误 |
| `--cc=<path>` | | 指定 C 编译器（默认取 `$AX_CC`/`$CC`，或自动在 axc 同目录及系统 PATH 中查找；设置后持久化缓存到 axc 同目录 `tmp/.axc_cc_cache`） |
| `--set=KEY=VALUE` | | `axc env` 子命令专用：持久化设置编译器路径（如 `--set AX_CC=<路径>`） |
| `--target=<spec>` | | 交叉编译目标（`arm` / `riscv` / `riscv32` / `aarch64` / `aarch64-linux` / `arm-linux` / `loongarch64` / `loongarch64-linux` 或完整三元组；详见下文「交叉编译与工具链」） |
| `--freestanding` | | 裸机模式（无 OS；裸机目标自动启用） |
| `--gcc-prefix=<prefix>` | | 交叉工具链前缀覆盖（如 `arm-none-eabi-`；默认从目标三元组推导） |
| `--lang=en\|zh` | | 诊断文案语言（默认 en；也可用 `AXC_LANG` 环境变量或 `axc.toml`） |
| `-k` | `--keep` | 保留构建目录（排查生成代码用） |
| `--kind=exe\|shared\|static` | | 产物类型：exe（默认可执行文件）、shared（动态链接库 .dll/.so/.dylib）或 static（静态链接库 .lib/.a） |
| `-v` / `-V` / `--version` | | 打印版本号后退出 |
| `-h` / `--help` | | 打印帮助 |

语言解析顺序：`--lang` > 环境变量 `AXC_LANG` > `axc.toml`（顶层 `lang = "zh"`）> 默认英文。

#### 全局编译超时

为防止 `resolve_type_g` 类型循环、宏递归展开或解析器死循环导致 axc 卡死不退出，axc 主流程在后台线程运行，并设置**全局编译超时 300 秒**：

- 超时后 axc 打印诊断并以退出码 `3` 强制终止；
- 退出码契约（0 成功 / 1 有 error / 2 目标运行时崩溃 / 3 编译器自身超时）不受影响，正常编译不会触发；
- 配合 `resolve_type_g` 的类型定义循环保护（`E3003`）、宏展开深度上限（`E2018`）和块嵌套深度上限（`E2025`，`MAX_BLOCK_DEPTH=1024`），常见死循环源与栈溢出源已在语法/语义层拦截，超时作为最后兜底；
- 编译线程显式分配 64 MiB 栈（`AXC_STACK_MB` 可覆盖），承载递归下降解析的深度嵌套块。

### 交叉编译与工具链

**axc 发行版不打包任何 C 工具链**。axc 是「ax → C11 → 调用系统 C 编译器」的两段式编译器，C 工具链是运行时依赖而非组成部分——这使 axc.exe 本身只有约 2 MB。

**宿主构建**（默认，不带 `--target`）只需要一个可用的 gcc 或 clang，axc 按以下顺序发现：

1. `--cc=<path>` 显式指定（持久化到 `.axc_cc_cache`）；
2. 环境变量 `AX_CC`；
3. axc.exe 同目录及其 `bin/`、`gcc/bin/`、`clang/bin/` 子目录；
4. 系统 PATH；
5. 回退裸 `"gcc"`。

**交叉构建**（`--target=<spec>`）需要**目标平台的交叉工具链**。注意概念区分：交叉工具链 ≠ 一个 C 编译器，它是「C 编译器 + binutils（as/ld/ar）+ 目标平台 C 标准库（newlib/glibc/musl）」的集合。axc 直接调用其中两个程序：`<triple>-gcc`（编译+链接）与 `<prefix>ar`（`--kind=static` 打包）。

已知目标：

| spec | 三元组 | 类别 |
|------|--------|------|
| `arm` / `armv7` / `armv7m` | `arm-none-eabi` | 裸机（自动 `--freestanding`） |
| `riscv` / `riscv64` | `riscv64-unknown-elf` | 裸机 |
| `riscv32` | `riscv32-unknown-elf` | 裸机 |
| `aarch64` | `aarch64-none-elf` | 裸机 |
| `aarch64-linux` | `aarch64-linux-gnu` | hosted（Linux） |
| `arm-linux` | `arm-linux-gnueabihf` | hosted（Linux） |

交叉工具链发现顺序：`AXC_CROSS_GCC` 环境变量 → PATH 中的 `<prefix>gcc` → axc.exe 同目录及 `gcc-<triple>/bin`、`<triple>/bin` 子目录。也可用 `--gcc-prefix=` 覆盖前缀或 `--cc=` 直接指定。

交叉目标的运行时/标准库 .o 缓存按目标隔离（`dist/obj/<平台>/<triple>/`），首次使用前运行 `axc compile-core --target=<spec>` 预编译；宿主与交叉缓存互不混用。

**裸机目标运行时为 AX_FREESTANDING 子集**（无线程/文件系统/网络/时间等 OS 原语），产物需在目标硬件或模拟器（qemu 等）上运行。

**自检**：不确定环境是否就绪时运行 `axc doctor`（宿主）或 `axc doctor --target=<spec>`（交叉），逐项报告编译器、ar、发行包目录与 .o 缓存状态，缺失项附安装/修复指引。ar 的查找规则与构建期 `--kind=static` 完全一致（`find_ar_near_cc`）：从 gcc 文件名推导发行包实际前缀（兼容 xPack 等别名，如 `riscv-none-elf-ar.exe`），gcc 同目录实际前缀 → 规范前缀 → 裸名，再 PATH 兜底；gcc 经别名命中时 doctor 会附加〔发行包别名前缀 …〕提示：

```text
$ axc doctor --target=arm
目标: arm（裸机），工具链前缀 arm-none-eabi-

✓ C 编译器    D:\...\gcc-arm-none-eabi\bin\arm-none-eabi-gcc.exe（Arm GNU Toolchain 14.3.Rel1 ...）
✓ 归档工具 ar  D:\...\gcc-arm-none-eabi\bin\arm-none-eabi-ar.exe
✓ 运行时源码   axc/rtc
✓ 标准库桥接头 D:\...\dist\axc/lib
✓ 运行时缓存   D:\...\dist\obj\win\arm-none-eabi\rtc（22 个 .o）
✓ 标准库缓存   D:\...\dist\obj\win\arm-none-eabi\lib（51 个 .o）

自检通过（6 项）
```

**想提供「解压即用」的体验？** 主发行包之外可单独分发工具链包（如 `axc-tools-win64-arm.7z`），解压到 axc.exe 同目录即可被现有发现逻辑自动捡到，无需改任何配置。


### 环境变量

| 变量 | 含义 |
|------|------|
| `AXC_OBJ_DIR` | 预编译缓存根目录。axc 优先在此目录下查找 `rt/obj`、`stdlib/obj`（axrt 运行时与标准库 .o 缓存）。用户 `.o` 缓存不再使用此变量，而改为存放于用户项目目录下的 `cache/` 子目录。未设置时回退到 axc.exe 所在位置上溯查找。用于将编译器与缓存部署在不同目录 |
| `AXC_CC` / `CC` | 指定 C 编译器路径（`AXC_CC` 优先级更高） |
| `AXC_LANG` | 诊断文案语言（`en` / `zh`） |

---

### 1.4 axlang 铁律（Core Tenets）

axlang 以以下四条铁律作为语言设计与实现的绝对底线，任何特性、扩展或优化均不得违背：

#### 1.4.1 无运行时垃圾回收（No Runtime GC）

axlang 是系统级编程语言，**不引入运行时垃圾回收（Runtime GC）**：

- **无 GC 线程**：运行时不包含任何后台垃圾回收线程，无 STW（Stop-The-World）暂停。
- **无引用计数**：对象生命周期由程序显式控制，不自动插入 retain/release。
- **常规内存全自动**：`string`、`数组`、`map`、`result`、`object`、`drop T*` 等常规局部变量在离开作用域时由编译器自动释放，用户无需手动调用 `free`（`free()` 已废除，调用会报 `W2001`）。
- **Arena 是高级可选特性**：`Arena` / `ArenaRef<T>` 为区域分配器（一次性 bump 分配、批量释放），面向需要手动控制内存生命周期的高级用户（如批量临时对象分配、嵌入式场景），普通用户无需使用，如有特殊需求可嵌入 C 代码处理（见 §5.5.4）。
- **编译期所有权**：`move` 语义在编译期将源变量置零（数组 `len=0,data=NULL`，对象 `NULL`），防止 double free，运行时零开销。
- **链接时无用代码消除**：编译使用 `-ffunction-sections -fdata-sections -Wl,--gc-sections`，仅删除从未被调用的函数段，属于编译链优化，**不影响运行时行为**。

```ax
// 常规用法：自动释放，无需手动管理
var s = "hello"
var arr = [1, 2, 3]

// 高级用法：Arena（可选，普通用户无需使用）
arena = ax_arena_create()
defer ax_arena_free(arena)
```

#### 1.4.2 内存安全（Memory Safety）

- **静态类型系统**：在编译期捕获类型错误，杜绝运行时类型混淆。
- **move 语义**：防止 double free 和使用后释放（use-after-free）。
- **defer 保底释放**：保证资源在作用域退出时释放，防止泄漏。
- **编译期所有权分析**：运行时零开销，无运行时检查开销。

#### 1.4.3 极致性能（Extreme Performance）

- **单 exe 约 1.1 MB，零运行时依赖**：启动即运行，无需运行时环境。
- **标准 C11 代码生成**：由系统 gcc 编译，充分利用后端优化，不使用任何 GCC/Clang 扩展。
- **函数级分段 + 链接时 GC**：`-ffunction-sections -fdata-sections -Wl,--gc-sections` 删除未引用代码段。
- **标准库预编译 `.o` 缓存**：用户编译时直接链接预编译的 `.o`，无需每次重新编译标准库。
- **无 GC 线程、无引用计数**：运行时零暂停、零额外开销。

#### 1.4.4 语法简单易学（Simple Syntax, Easy to Learn — 见文知意）

- **C 风格声明**：仅支持 `Type name;`（如 `int x;`、`void draw();`），不支持 `name: Type;` 或 `var name: Type = ...`。
- **关键字精简**：约 43 个关键字，运算符最长匹配，语法结构直观。
- **一个文件 = 一个模块**：模块路径即目录结构，`import a.b` 对应 `a/b.ax`。
- **精准诊断**：错误信息精准指向行列，支持文本/JSON 诊断格式。
- **见文知意**：代码即文档，读代码就能理解其意图，无需查阅厚重手册。

---

## 2. 词法规则

### 2.1 源码规范化

- 源码必须为 UTF-8 编码。
- `\r\n` 和 `\r` 都规范化为 `\n`。
- 可选的 BOM (`\u{feff}`) 会被剥离。
- 列号按 **码点（Unicode code point）** 计算，非按字节，以避免中文内容上列号错误。

### 2.2 空白与注释

- 空白字符：空格、制表符、`\u{0b}`、`\u{0c}` 均被跳过。
- 换行 `\n` 产生 `NL` token，作为语句分隔。
- 行注释：`//` 到行尾。
- 块注释：`/* ... */`，支持嵌套。块注释内的换行仍产生 `NEWLINE`。

### 2.3 关键字（共 42 个）

| 分组 | 关键字 |
|------|--------|
| 声明 | `var` `const` `class` `struct` `union` `interface` `override` `this` `enum` `type` |
| 控制流 | `if` `else` `for` `in` `match` `case` `default` `return` `try` `catch` `finally` `throw` `defer` `import` |
| 可见性 | `private` `static` `as` `break` `continue` |
| FFI/特殊 | `extern` `unsafe` `macro` `with` `abstract` `export` `final` `ref` `is` `fn` `async` `await` |
| 并发 | `go` `select` |

`true` / `false` / `null` **不是关键字**：词法上是 `IDENT`，由编译器预设为内建字面量（布尔 / 空值，见 §3.3），语义等价于内建常量，但不能作为声明名（`E2001` G-7）。这与 §2.4 保留类型名是同一范式：不占关键字位，由编译器在解析 / 语义层预置。`alignof` / `sizeof` 同属预设内建函数（词法上 `IDENT`，语义层作为内建函数处理），不再占关键字位。

#### 2.3.1 `async` / `await` 异步编程（P6）

axlang 支持 `async` 函数与 `await` 表达式，用于异步操作。与 `go` 协程并发不同，`async`/`await` 基于 `Future<T>` 句柄，`await` 挂起当前协程直到 Future 完成，**不阻塞 OS 线程**。

##### `async` 函数

```ax
async int fetchData() {
    int result = await loadRemote()
    return result
}
```

- `async` 修饰符声明异步函数，函数返回类型自动包装为 `Future<T>` 堆句柄
- `async void` 函数返回 `Future<Void>`，`return;` 无需值
- `async` 函数只能在声明为 `async` 的函数体内使用 `await`

##### `await` 表达式

```ax
int value = await fetchData()
```

- `await` 只能出现在 `async` 函数体内（sema 层校验，否则报错）
- `await expr` 对 `expr` 求值，若 `expr` 类型为 `Future<T>`，则解包为 `T`
- `await` 阻塞当前协程直到 Future 完成，不阻塞 OS 线程

##### 与 `go` 并发的区别

| 特性 | 语法 | 语义 | 适用场景 |
|------|------|------|----------|
| `go` 并发 | `go f()` | 火并忘记，新线程启动，不等待结果 | 后台任务、生产者/消费者、无需同步返回值 |
| `async`/`await` | `async fn` / `await` | 返回 `Future<T>`，`await` 获取结果 | 需要异步操作返回值的场景 |

两者可共存：`go` 适合后台任务，`async`/`await` 适合需要异步返回值的场景。

### 2.4 保留类型名

词法上是 `IDENT`，语义上是根模块内建类型，不可重新声明：

```
bool byte int int64 int8 int16 int32 uint uint64 uint8 uint16 uint32
float float64 float32 decimal string object void result error
func map Self range Rounding Arena ArenaRef
```

### 2.5 标识符规则

- 仅允许 `[A-Za-z_][A-Za-z0-9_]*`，不允许非 ASCII 字符。
- `_` 作为独立标识符（丢弃值），可用于忽略。
- 命名风格：成员名（方法/字段/枚举成员等）**强烈建议 camelCase**，编译器不做强制性检查，不再报 `E3043`。

### 2.6 运算符（最长匹配）

| 运算符 | 说明 |
|--------|------|
| `..=` `..` | 区间（闭区间 / 半开区间） |
| `?.` `??` | 安全访问 / 空合并 |
| `<<` `>>` | 移位 |
| `<=` `>=` `==` `!=` | 关系/相等 |
| `&&` `||` | 逻辑与/或（条件用法详见 §3.3.4） |
| `+=` `-=` `*=` `/=` `%=` | 复合赋值 |
| `=>` | match 分支箭头 |
| `++` `--` | 自增/自减（仅语句级） |
| `+` `-` `*` `/` `%` `&` `\|` `^` `~` `!` `<` `>` | 算术/位/一元 |
| `=` `?` `:` `.` `,` `;` `(` `)` `[` `]` `{` `}` `@` | 分隔与标记 |
| `<-` | 通道发送/接收（`ch <- v` 发送，`v <- ch` 接收，表达式 `<-ch` 接收） |
| `:=` | ~~短变量声明（`name := init`）~~ **已废除**：请使用 `var name = init`（类型推断）或 `Type name = init`（C 风格显式类型，§3.2.1） |

### 2.7 字面量

| 类型 | 语法 | 说明 |
|------|------|------|
| 整数 | `123` `0x1F` `0b1010` `0o17` | 支持 `_` 分隔，禁止前导零十进制 |
| 浮点 | `3.14` `1.5e2` `3.14f32` | 无后缀浮点字面量为 `float`（32 位单精度，C 层 `float`）；`f32`/`F32` 后缀显式为 `float32`（与 `float` 等价）；`float64` 为 64 位双精度（C 层 `double`） |
| 十进制 | `19.99d` | `d`/`D` 后缀为 `decimal`（定点货币类型） |
| 布尔 | `true` `false` | |
| 空值 | `null` | |
| 字符串 | `"hello"` `r"raw"` `"""multi"""` | 支持转义 `\n \t \r \\ \" \0 \u{xxxx}` |
| 字符串插值 | `"val={x:.2}"` | 插值片段支持 `:.N` 小数位格式 |

### 2.8 字符串转义

| 转义 | 含义 |
|------|------|
| `\n` | 换行 |
| `\t` | 制表 |
| `\r` | 回车 |
| `\\` | 反斜杠 |
| `\"` | 双引号 |
| `\0` | NUL |
| `\u{1-6位十六进制}` | Unicode 码点（U+0000 ~ U+10FFFF，排除代理区） |

单引号 `'` 不是字符串定界符；一个字符就是长度为 1 的 `string`，请用双引号。

### 2.9 属性

`@` 后跟属性名。函数/方法属性：`@pure` `@nothrow` `@nogc` `@deprecated`、`@os`、`@arch`，以及符号控制属性 `@inline` `@noinline` `@cold`、`@section("name")` `@weak`（可叠加；经 C 层 `AX_ATTR` 宏守卫发射 GNU 属性，严格 C11 下自动降级为空）。

**ax 不支持运算符重载。** ax 不提供 `@alias("operator+")` 或任何运算符重载机制。自定义类型请使用普通函数（例如自定义类型的加法使用 `add(a, b)`，而不是 `a + b`）。


变量属性 `@volatile`：修饰全局或局部变量，在生成的 C 类型前加 `volatile` 限定符（C11 标准关键字，所有编译器生效），适用于外设寄存器、中断/线程共享标志等禁止编译器缓存优化的场景。可写为模块级 `@volatile int g = 0;` 或函数内 `@volatile int x = 0;`。`@volatile` 不接受参数、不可与 `@mmio` 叠加、不可用于函数/类型声明（`E3060`）。内存映射寄存器请用 `@mmio(addr)`——它本身就生成 `(*(volatile T*)(addr))`。

变量属性 `@threadLocal`：修饰全局或局部变量，生成 C11 `_Thread_local`——每个线程持有独立副本，互不干扰，适用于每线程独立的计数器、缓存、错误状态等场景。块作用域的 TLS 变量每线程首次执行到声明时初始化一次，因此局部 `@threadLocal` 初值必须是标量编译期常量（int/bool/float 字面量或常量表达式，`E3060`）。`@threadLocal` 不接受参数、不可与 `@volatile`/`@mmio` 叠加、不可用于函数/类型声明。

原子内存序（`std.atomic`）：除固定 seq_cst 的 `addInt`/`loadInt`/`storeInt`/`compareAndSwapInt` 外，Ord 系列原语接受显式内存序参数：`addIntOrd(addr, delta, order)`、`loadIntOrd(addr, order)`、`storeIntOrd(addr, val, order)`、`compareAndSwapIntOrd(addr, old, replacement, order)`。内存序常量为 `atomic.ordRelaxed`/`ordAcquire`/`ordRelease`/`ordAcqRel`/`ordSeqCst`（对应 C11 memory_order 枚举值）。典型用法：生产者 `storeIntOrd(&flag, 1, atomic.ordRelease)` 发布写入，消费者 `loadIntOrd(&flag, atomic.ordAcquire)` 同步后可见全部前置写入；仅计数场景可用 `ordRelaxed` 降低开销。非法 order 值运行时归一化为 seq_cst。

内建测试框架：函数前加 `@test` 属性即标记为测试用例（签名必须 `void()`，否则 `E3060`）。用 `axc test 文件.ax` 运行——编译器生成测试 runner 顺序执行所有 `@test` 函数，每个先打印 `[RUN] 名字`、通过后打印 `[ok] 名字`；断言失败即停并以退出码 1 结束。断言用 `std.assert` 模块：`assertTrue(cond, msg)`、`assertFalse(cond, msg)`、`assertEqInt(actual, expected, msg)`、`assertEqStr(actual, expected, msg)`，失败打印 `ASSERT FAILED` 详情（含期望值/实际值）。文件可以同时包含 `main`（`axc run` 按普通程序执行）与其他函数。

函数属性 `@simd`（B3，向量化友好）：标记该函数体内的数值运算发射**裸 C 运算符**（绕过 `ax_add_i64` / `ax_fadd` 等带溢出检查/位置参数的包装函数），使编译器在 `-O2` 下能自动向量化定长数组循环——x86 生成 SSE（`paddd`/`addps`）、ARM 生成 NEON、LoongArch 生成 LSX，无需 intrinsic、无 GNU 扩展、跨 ISA 通用。典型用法：

```
@simd
int vadd(int n) {
    int[16] a = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16]
    int[16] b = [10, 20, 30, 40, 50, 60, 70, 80, 90, 100, 110, 120, 130, 140, 150, 160]
    int[16] c = [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]
    for i in 0..n { c[i] = a[i] + b[i] }
    return c[0] + c[n-1]
}
```

要点：循环边界应为运行时值（`vadd(16)` 这类常量调用会被 GCC 折叠，不体现向量化）；使用定长数组 `T[N]`（发射裸 `.v[i]` 索引，可变长数组 `T[]` 走 `ax_arr_at()` 检查会阻断向量化）。`@simd` 不接受参数（`E3060`）；**语义取舍**：函数内整数/浮点算术不产生溢出陷阱，仅用于确认无溢出的热循环。

自定义分配器（B4，`std.alloc`）：把全局 `ax_alloc/ax_calloc/ax_free` 的底层从 malloc/free 整体切换为静态 bump 池——适合嵌入式固定内存 / 帧循环批量回收场景。`use(size)`（池内存由运行时一次性 malloc 建池，之后池内分配零 malloc）、`reset()`（O(1) 整体归还，bump 池下单次 free 为空操作）、`release()`（恢复默认 malloc/free 后端，池上对象仍有效）。池耗尽触发 R100（OOM），不会退回 malloc；`release()` 后作用域退出自动 drop 持有池上对象安全（释放路径按池区间识别跳过 free）。典型用法：

```ax
import std.alloc;

alloc.use(64 * 1024);        // 64KB 池，此后 map/string/数组分配全走池
var m = ...;                  // 池内分配
alloc.reset();                // 帧结束 O(1) 归还，池可复用
alloc.release();              // 恢复 malloc/free（可选）
```

C 层另有 `ax_alloc_set_backend`（自定义 alloc/calloc/free 三回调 + ctx）与 `ax_bump_use(buffer, size)`（用户自备缓冲区，纯嵌入式无 malloc 场景）。注意 `use()` 是进程级状态，应在初始化期调用一次；`--track-mem` 会把池内存如实报告为泄漏（预期行为）。

---

## 3. 语法结构

### 3.1 模块与文件

- 一个 `.ax` 文件 = 一个模块。
- 模块路径即目录结构：`import a.b` 对应入口文件同目录的 `a/b.ax`。
- 循环导入是编译错误（`E3026`）。
- 模块级只能是声明或 `import`，不能出现语句（`E2011`）。
- 入口文件的顶层语句会被自动包装成隐式 `main` 函数（`E3024` 限制：顶层不能声明变量，只能 `const`）。
- 被 import 的文件不能有顶层语句（`E3024`）。
- `main` 签名必须是 `int main()` 或 `int main(string[] args)`（`E3025`）。
- 一个模块只能有一个 `main`（`E3025`）。
- `main` 只能出现在程序入口文件（`E3028`）。

#### 3.1.1 隐式 main（顶层语句自动包装）

入口文件（即直接传给 `axc` 的 `.ax` 文件）允许在模块级直接写语句，这些语句会被编译器自动包装成隐式 `int main()` 函数（AST 中 `Item::FuncDecl.implicit = true`，文稿 9.4）。这让 axlang 适合写脚本：不需要显式声明 `main`，直接写语句即可运行。

```ax
// hello.ax —— 脚本风格，无需显式 main，直接写语句
fmt.println("hello, axlang")
```

**限制**：
- 顶层不能声明变量，只能 `const`（否则 `E3024`）。
- 被 `import` 的文件不能有顶层语句（否则 `E3024`）。
- 顶层语句与显式 `int main()` 不能同时出现在同一个入口文件（否则 `E3041`）。
- 一个模块只能有一个 `main`（`E3025`）。
- `main` 只能出现在程序入口文件（`E3028`）。

**建议**：
- 脚本或小工程：直接用顶层语句，享受隐式 main 带来的简洁。
- 大型程序：建议显式写 `int main()` 作为入口，结构更清晰，入口显而易见。

与显式 main 对比：

```ax
// script.ax —— 脚本风格，隐式 main
fmt.println("hello")

// program.ax —— 大型程序风格，显式 main
int main() {
    fmt.println("hello")
    return 0
}
```

两者在 C 代码生成层面最终都会产出 `int main()`，行为一致，可根据项目规模选择。

### 3.2 声明

#### 3.2.1 变量声明

```ax
var x = 42;           // 类型推断
int y = 10;           // 显式类型：类型 名 = 值（C 风格）
int? z = null;        // 可空
var arr = [];         // 从空数组字面量推断类型
var mp = {1: "a"};    // 从 map 字面量推断类型
```

- `:=` **已废除**：不再识别 `:=` 短变量声明。请使用 `var name = init`（类型推断）或 `Type name = init`（C 风格显式类型，§3.2.1）。
- `var` 可用于局部变量与模块级（全局变量），语法统一：`var x = 1`。模块级 `var` 生成全局变量，见 §3.2.9。
- 变量声明必须有初值（`E3002`）。
- `var` 不能从 `null` 推断类型（`E4007`）。
- C 风格显式类型声明 `Type name = init` 现已支持复合类型：`int[] arr = []`、`int* p = &a`、`int[][] m = [][]`、`map<int,string> mp = {1: "a"}`（§3.2.1）。
- 未使用的局部变量报警告 `W1005`。

#### 3.2.2 常量声明

```ax
const MAX = 100;
const float PI = 3.14;
```

- `const` 初始化器必须是常量表达式（`E3003`）。
- 不能给 `const` 赋值（`E3005`）。
- `const` 可用于局部常量与模块级（全局常量），语法统一：`const x = 1`。模块级 `const` 与语句级 `const` 同构。

#### 3.2.3 类型别名

```ax
type MyInt = int;
type Pair<K, V> = map<K, V>;
```

- 类型别名不能循环引用（`E3003`）。
- 泛型别名支持，不变型。

**const 泛型实参（B1）**：类型参数表可用 `const N` 声明编译期整数参数，类型实参位置的整数字面量即为该参数的值：

```ax
type Buffer<T, const N> = T[N]
type Matrix<T, const R, const C> = Buffer<T, C>[R]

Buffer<int, 4> b = [1, 2, 3, 4]      // T[N] → int[4]（定长数组）
Matrix<int, 2, 3> m = [[1, 2, 3], [4, 5, 6]]
```

- const 值在别名展开（`expand_alias`）时填入泛型环境，可用作定长数组长度（`T[N]`）、`sizeof`/`alignof` 等任何编译期常量位置。
- 不同的 const 实参产生不同的定长数组类型（如 `Buffer<int, 3>` 与 `Buffer<int, 4>`）；嵌套别名（外层 const 参数作内层 const 实参）同样可用。
- 非正整数长度沿用定长数组的 `E4004` 校验。当前落地范围为类型别名形态；struct/class 的 const 参数、const 泛型函数的实参推断尚未覆盖。

#### 3.2.4 枚举

```ax
enum Color { Red, Green, Blue }
```

- 枚举成员不能带初值或载荷（`E3031`）。
- 枚举成员名重复报 `E3044`。
- 枚举是 `uint32_t`，不能从整数转换，也不能转成整数（`E4019`）。
- 枚举成员名**强烈建议 camelCase**，编译器不做强制性检查。

#### 3.2.5 结构体

```ax
struct Point {
    int x;
    int y;
}
```

- 结构体成员一律 public，不能写可见性修饰词（`E3011`）。
- 结构体不能使用 `:`（`E3021`）：struct 是纯值聚合，不能继承或实现。
- 结构体不能声明构造函数（`E3033`）：struct 是纯值聚合，没有出生逻辑——用 `T(字段值...)` 按声明顺序位置初始化，或 `T()` 零值初始化后逐字段赋值。
- 结构体字段不能含 class 引用（包括容器元素）（`E3023`）。
- 结构体递归内联包含自身报 `E3022`。

#### 3.2.6 类

```ax
class Person : Entity, Drawable {
    string name;
    int age;

    Person(string name, int age) {
        this.name = name;
        this.age = age;
    }

    method greet() {
        return "Hello, " + this.name;
    }
}
```

- 类头：`class [abstract] [final] Name [generics] : Parent, If1, If2 { members }`，`:` 后跟逗号分隔的类型列表；sema 层按类型区分继承（`class` → 直接基类，最多一个，`E3020`）与实现（`interface` → `impls`）。子类成员通过 `::`（C++ 风格作用域解析）引用直接基类，如 `Base::ctor(args)`、`Base::field`、`Base::method(args)`。
- `final` 类不能被继承（`E3046`）。
- 成员默认为 **`public`**，无需写可见性修饰符。仅私有成员显式写 `private`；`protected` 已废除。
- 构造函数使用**与类同名** `Name(params)` 声明，默认 `public`，不可写可见性修饰词（`E3011`），不能是 `static` 或 `override`（`E3011`）。
- 有字段但没有构造函数的类报 `E3008`。
- 构造函数必须给所有字段赋值（`E3009`）。
- 构造函数名重复报 `E3010`（每个类仅允许一个构造函数）。
- 初始化列表 `: Base(args)` 只能调用直接父类构造函数；同类委派 `: 本类(...)` 不支持，报 `E3034`。
- 子类构造函数必须以 `: Base(args)` 初始化列表调用父类构造函数（`E3035`）。
- `Base::ctor(...)` 只能在子类构造函数内使用（`E3034`）。
- `this` 只能在 class/struct 方法体内使用（`E3034`）。
- 静态方法体内没有 `this`（`E3038`）。
- `override` 是覆写父类或 interface 方法时必须标记（`E3017`）；`override` 签名必须与父类一致（`E3019`）；`override` 没有对应的父类或 interface 方法报 `E3016`。
- 抽象方法必须在子类中实现（`E3047`）。
- 非抽象类不能声明抽象方法（`E3048`）。
- 抽象方法不能是 `static`（`E3049`）。
- 成员名**强烈建议 camelCase**，编译器不做强制性检查。

#### 3.2.7 接口

```ax
interface Drawable : Resizable {
    void draw();
    float area();
}
```

- 接口只能 `:` interface（`E3019`）。
- 方法与 interface 签名不一致报 `E3019`。
- 类必须实现所有 interface 方法（`E3019`）。
- 接口成员不能写可见性修饰词（`E3011`）。
- 接口不能有构造函数（`E3032`）。
- 接口支持默认方法体（`MethodSig.default_body`）。

#### 接口长链示例（接口多级继承）

接口可以多级 `extends`，形成 `A ← B ← C` 链。类只需声明实现最末端接口，sema 会递归展开整条 `extends` 链，要求类实现链上所有非默认方法；胖指针可沿链向上转（包括跨级直接上转）。

```ax
interface IA {
    string tag();
}

interface IB : IA {        // B 继承 A
    void stepB();
}

interface IC : IB {        // C 继承 B（间接继承 A）
    void stepC();
}

// 类只声明实现 IC，但必须实现 IA、IB、IC 的所有非默认方法
class Worker : IC {
    string n;
    Worker(string name) { this.n = name; }
    string tag()  { return this.n; }
    void stepB() { println(this.n + " stepB"); }
    void stepC() { println(this.n + " stepC"); }
}

int main() {
    IC w = Worker("w1");
    w.stepC();          // 调用 C 自身方法
    w.stepB();          // 继承链上 B 的方法
    println(w.tag());   // 继承链上 A 的方法

    IB b = w;           // IC -> IB 胖指针上转
    b.stepB();
    println(b.tag());

    IA a = w;           // IC -> IA 跨级上转（通过 extends 链）
    println(a.tag());

    return 0;
}
```

预期输出：

```
w1 stepC
w1 stepB
w1
w1 stepB
w1
w1
```

关键语义：

| 场景 | 行为 |
|------|------|
| `interface IC : IB` + `interface IB : IA` | 接口 `extends` 链，可多级 |
| `class Worker : IC` 只写了 IC | 编译器通过 `all_iface_methods` 递归展开 `IC → IB → IA`，要求 `Worker` 实现 `tag()`、`stepB()`、`stepC()` 三者 |
| `IC w = ...` → `IB b = w` | 胖指针上转，走 `iface_upcast`，`vt` 指向对应 shim 虚表 |
| `IC w = ...` → `IA a = w` | 跨级上转（跨两层 extends），同样允许 |
| 缺少某个链上方法 | 报 **E3019** “类 `{0}` 没有实现 interface 方法 `{1}`” |
| `interface` 写构造函数 | 报 **E3032** “interface 不能有构造函数” |

#### 3.2.8 外部函数（FFI）

```ax
extern "C" {
    int puts(string s);
    int printf(string fmt, ...);
}
```

- `extern` 函数不支持泛型（`E3033`）。
- 仅声明签名，无函数体。
- 调用时需包裹在 `unsafe { ... }` 块中。
- 支持 `...` 可变参数声明（如 `int printf(string fmt, ...);`），调用规则见 §3.2.10。

#### 3.2.9 全局变量与全局数组

模块级（文件顶层）可用 `var`（类型推断）、`const`（常量），或 C 风格显式类型声明（`Type name = init`）声明全局变量/常量。全局变量在 C 层生成为 `{module_prefix}__{变量名}`，读写时使用同一全局名，不会产生 `v_<name>` 这类局部变量名冲突。`global` 关键字已废除，不再使用。

```ax
var count = 0;              // 标量全局变量，类型推断为 int，C 层为 {prefix}__count
const MAX = 100;            // 全局常量，编译期求值
int buf[5];                 // 定长全局数组，显式类型，C 层为 {prefix}__buf[5]
int buf2[sizeof(int)];      // 数组长度可用 sizeof 常量表达式（见 §5.3.1）
string name = "ax";         // 引用类型全局变量，C 风格显式类型
int* p = &a;                // 指针全局变量，C 风格显式类型
map<int,string> mp = {1: "a"}; // 泛型 map 全局变量，C 风格显式类型
```

- `var` 后可省略类型（推断），也可写显式类型（如 `int buf[5]`）
- C 风格显式类型声明 `Type name = init` 同样支持（如 `string name = "ax"`、`int* p = &a`、`map<int,string> mp = {1: "a"}`），无需 `var` 关键字
- `const` 初始化器必须是常量表达式（`E3003`），不可重赋值（`E3005`）
- 数组后缀 `[expr]` 可写为固定长度 `int buf[5]`，或编译期常量表达式 `int buf[sizeof(int)]`
- 全局数组下标访问 `buf[i]` 生成 `{prefix}__buf.v[i]`（与定长数组 C 层展开一致）
- 跨模块访问全局变量需该符号标记 `public`，否则报 `E3013`

#### 3.2.10 可变参数

顶层函数、实例方法、静态方法、构造函数与 `extern "C"` 声明均支持在固定参数表末尾追加 `...`：

```ax
int sum(int first, ... int rest) {   // 命名可变参数：尾部实参打包成 int[] 传入
    int t = first
    for int i = 0; i < rest.len(); i++ { t = t + rest[i] }
    return t
}

void trace(...) {                    // 裸 `...`：0 个固定参数，任意数量实参透传
    println("trace")
}

class Logger {
    string name
    int level
    Logger(string name, ... int levels) {
        this.name = name
        this.level = levels.len()
    }
    int info(string tag, ... int xs) {
        return xs.len()
    }
    static int warn(string tag, ... int xs) {
        return xs.len()
    }
}

int main() {
    trace()
    trace(1, "x", 3.5)
    println(sum(10, 1, 2, 3))        // 16
    var log = Logger("app", 1, 2)    // 打包为 levels = [1, 2]
    println(log.level)               // 2
    println(log.info("hi", 1, 2, 3)) // 3
    println(Logger.warn("w", 42))    // 1
    return 0
}
```

- `...` 必须是参数表的最后一个元素，其后不能再跟固定参数（`E2001`）。
- 两种形式：
  - 裸 `...`：匿名可变参数，只接受任意数量实参并原样透传到 C 层 `...`；函数体内不可读取（无 `va_arg` 内建），用于声明与转调外部变参函数（如 `extern "C"` 的 `printf`）。
  - 命名 `... T name`：打包模式。调用点把超出固定形参表的实参按元素类型 `T` 逐项检查、隐式转换并收集成临时数组 `T[]`，作为末位形参传入；函数/方法体内 `name` 可正常读取（`name.len()`、`name[i]`、传给需要 `T[]` 的函数等），未传变参时为空数组（`len() == 0`）。
- 实参规则：固定参数必须完整传入（不足报 `E4031`）；命名打包位置参与类型检查与 coerce（`sum(1, "bad")` 报 `E4001`）；裸 `...` 位置不做类型检查与转换。
- `extern "C"` 限制：只支持匿名 `...`（C 层直接生成 `...` 透传）；写命名 `... T name` 报 `E2001`。
- 重载：变参函数参与重载解析，可行区间为 `[必填固定参数数, ∞)`；同前缀的固定参数候选优先于变参候选（`pick(int)` 与 `pick(int, ... int rest)` 共存时 `pick(5)` 选前者，`pick(5, 6, 7)` 选后者）。
- 构造函数：命名打包变参在构造函数体内可读（如 `Logger` 的 `levels`）；裸 `...` 构造实参仍不可读，仅影响可调用性与 C 签名。
- 所有权：命名打包的尾部实参在打包时遵循元素类型的 move 规则（引用型元素 move 进临时数组，字符串/数值按值拷贝）；临时数组由调用方作用域退出时释放，调用后源局部变量仍可安全读取。
- 虚派发：命名打包变参方法的末位形参是 `T[]`，虚表成员函数指针按普通 `T[]` 形参生成（不带 C `...`）；`override` 要求父子方法的可变参数标记与形参类型（含 `T[]`）一致（`E3019`）。裸 `...` 虚方法在虚表指针中带 `...`。
- 函数类型：`func(T1, T2, ...) R` 表示 C 变参函数类型（无固定参数写 `func(...) R`），C 层生成 `typedef R (*axfn_xxx)(T1, T2, ...);`。变参函数作为值推断为带 `...` 的函数类型；赋给不带 `...` 的函数类型报 `E4001`（函数签名不一致）。`func()` 的空参数表也可按 C 风格写 `func(void)`，两者等价。
- C 后端：裸 `...` 签名直接生成 `...`（如 `static int64_t sum(int64_t p_first, ...)`），调用点超出固定形参的实参原样列出；命名打包签名生成末位 `ax_arr` 形参，调用点用 `ax_arr_of` 临时数组传入，无额外实参时传 `((ax_arr){0, 0, NULL})`。

### 3.3 表达式

| 表达式 | 语法 | 说明 |
|--------|------|------|
| 整数字面量 | `42` `0xFF` | `int`（64 位有符号） |
| 浮点字面量 | `3.14` `3.14f32` | `float`（32 位单精度）或 `float32`（与 `float` 等价）；`float64` 为 64 位双精度 |
| 十进制字面量 | `19.99d` | `decimal` |
| 布尔字面量 | `true` `false` | `bool` |
| 空字面量 | `null` | `null` |
| 字符串 | `"hello"` | `string` |
| 路径 | `a.b.c` | 模块/类型/符号访问 |
| this | `this` | 当前实例 |
| ScopeRes | `Base::member` | 通过 `::` 作用域解析访问直接基类成员（字段 / 方法 / 构造函数） |
| 元组 | `(1, 2)` | 元组字面量 |
| 数组 | `[1, 2, 3]` | 数组字面量 |
| record | `{k: 1}` | 记录字面量（键为标识符） |
| 调用 | `f(a, b)` | 函数调用 |
| 方法调用 | `obj.method(a)` | 实例方法调用 |
| 字段访问 | `obj.field` | 字段访问 |
| 安全访问 | `obj?.field` | 可空安全访问 |
| 安全调用 | `obj?.method(a)` | 可空安全调用 |
| 下标 | `arr[i]` | 数组/ map 下标 |
| 一元 | `-x` `!x` `~x` `&x` `++x` `--x` | 一元运算 |
| 二元 | `+` `-` `*` `/` `%` `==` `!=` `<` `>` `<=` `>=` `&&` `||` `&` `\|` `^` `<<` `>>` | 二元运算 |
| 三目 | `c ? a : b` | 三目运算（即条件运算符，详见 §3.3.4） |
| 空合并 | `a ?? b` | 左侧非 null 则取左，否则取右 |
| 区间 | `0..10` `0..=10` | 区间表达式 |
| try | `try expr` | result<T> 隐式展开 |
| if 表达式 | `if c { a } else { b }` | `else` 可省略，缺省路径产出零值（`int` 0 / `string` `""`）|
| match 表达式 | `match v { ... => ... }` | match 作表达式 |
| 匿名函数 | `(int x) { return x; }` | 需要目标类型（`E4043`） |
| is 类型查询 | `is(T == Type)` | 编译期类型查询，返回 bool |
| chan 发送表达式 | `ch <- v` | 向通道发送值，ch 为 Channel 类型，返回 int（详见 §3.4.6）|
| static_assert 表达式 | `static_assert(cond, "msg")` | 编译期断言，cond 必须是编译期常量表达式，返回 int（详见 §5.3.1）|

#### 3.3.1 运算符优先级与结合性

以下表格按编译器 parser 实际实现（`rust/src/frontend/parser.rs`，`parse_expr` 及其下游递归下降函数 `parse_range`/`parse_ternary`/`parse_coalesce`/`parse_or`/`parse_and`/`parse_equality`/`parse_relational`/`parse_chan_send`/`parse_bitor`/`parse_bitxor`/`parse_bitand`/`parse_shift`/`parse_additive`/`parse_mul`/`parse_unary`/`parse_postfix`）从高到低排列：

| 优先级 | 运算符 | 说明 | 结合性 | 与 C 语言差异 |
|--------|--------|------|--------|---------------|
| 1（最高） | `.` `->` `?.` `[]` `()` | 后缀：成员访问、指针成员访问（`a->b` ≡ `(*a).b`）、安全成员访问、下标、调用 | 左结合 | 与 C 一致 |
| 2 | `!` `-` `~` `&` `*` `sizeof` `alignof` `offsetof` `<-ch` | 一元：逻辑非、负号、按位取反、取地址/借用、解引用、编译期运算符、通道接收 | 右结合 | 无前置 `++/--`（E2010）；无一元 `+` |
| 3 | `*` `/` `%` | 乘除取模 | 左结合 | 与 C 一致 |
| 4 | `+` `-` | 加减 | 左结合 | 与 C 一致 |
| 5 | `<<` `>>` | 移位 | 左结合 | 与 C 一致 |
| 6 | `&` | 按位与（二元） | 左结合 | 优先级高于关系/相等，与 C 惯例相反 |
| 7 | `^` | 按位异或 | 左结合 | 同上 |
| 8 | `\|` | 按位或 | 左结合 | 同上 |
| 9 | `ch <- v` | 通道发送（axlang 独有） | 左结合 | C 无此运算符 |
| 10 | `<` `<=` `>` `>=` | 关系比较 | 左结合 | 禁止连写 `a < b < c`（E4016） |
| 11 | `==` `!=` | 相等 | 左结合 | 与 C 一致 |
| 12 | `&&` | 逻辑与 | 左结合 | 与 C 一致 |
| 13 | `\|\|` | 逻辑或 | 左结合 | 与 C 一致 |
| 14 | `??` | 空合并（axlang 独有，左侧可空） | 右结合 | C 无此运算符；介于 `||` 和 `?:` 之间 |
| 15 | `?:` | 三元条件 `c ? a : b` | 右结合 | 与 C 一致 |
| 16（最低） | `..` `..=` | 范围 `lo..hi` / `lo..=hi`（axlang 独有） | 左结合 | C 无此运算符；优先级低于 `?:` |

**赋值 `=` / `+=` / `-=` / `*=` / `/=` / `%=` / `??=` 不是表达式运算符，而是语句层处理**（`Stmt::Simple`，`parser.rs` 第 2457 行起），只能作为独立语句出现：
- 不支持链式赋值 `a = b = c`（E4001）
- if / while / for 条件中禁止写 `a = b`（E4001，请改用 `==`）
- 后缀 `++` / `--` 只能单独成语句，不能出现在表达式内部（E2010）

> ⚠ 注意：本表以 parser 实际实现为准。`??`（空合并）优先级介于 `||` 和 `?:` 之间（`parse_ternary` 先调用 `parse_coalesce` 处理 `??`，再处理 `?:`），与旧单行描述不同，已按 parser 实现修正。按位与/异或/或的优先级高于关系/相等，与 C 语言惯例 `关系 > 相等 > 按位位运算` 相反；`<-`（通道发送）介于按位或与关系之间。此差异为 pre-existing 设计，如需与 C 对齐，须同步调整 parser 与本表，并回顾受影响的现有代码（有语义变更风险，需谨慎，待决策）。

#### 3.3.2 字符串拼接

`+` 两边必须都是 string（拼接）；数值请用 `{x}{y}` 插值（`E4010`）。

#### 3.3.3 字符串下标

支持 `s[i]`（返回 `string?`）；越界返回 `null`，编译期常量下标越界报 `E4005`。`s.at(i)` 与 `s[i]` 等价。

#### 3.3.4 条件与「或」运算（速查）

> **术语对照**：§3.3 表中的「三目」即**条件运算符** `c ? a : b`；§2.6 表中的「逻辑与/或」即 `&&` / `||`。若按「条件」「或」搜不到，先看本节。

**三种「或」不要混淆**

| 写法 | 名称 | 操作数 | 结果 | 示例 |
|------|------|--------|------|------|
| `a \|\| b` | 逻辑或 | 两侧必须 `bool` | `bool` | `false \|\| true` → `true` |
| `a \| b` | 按位或 | 整数 | 整数 | `1 \| 2` → `3` |
| `a ?? b` | 空合并 | 左侧可空 | 与左侧同型 | `null ?? "x"` → `"x"` |

**条件必须是 `bool`**（`E4002`）：`if x` 中 `x` 只能是 `bool`，不能用 `int`/`object` 做真值隐式转换（与 C 不同）。

**短路求值**：`&&`、`||` 均短路——`true || f()` 不执行 `f()`，`false && f()` 不执行 `f()`。

**if 的两种形态**

| 形态 | 语法 | 说明 |
|------|------|------|
| 语句 | `if c { ... } else { ... }` | 条件**禁止**加括号（`E2016`），**分支必须 `{}`** |
| 表达式 | `if c { a } else { b }` | `else` 可省略，缺省路径产出零值（`int` 0 / `string` `""`）|

**花括号强制规则（Rust/Go 风格）**

- `if` / `else if` / `else` 的分支体**必须用 `{}` 包裹**，即使只有一条语句。省略花括号报 `E2004`（`if ok return 1` 非法，须写 `if ok { return 1 }`）。
- 这样可彻底消除**悬空 else** 歧义：不会出现 `if a then if b then x else y` 中 `else` 归属不明的问题。
- 条件**不得加括号**：`if` / `for` / `match` / `switch` 的条件**开头**不得加括号——`if (ok)` 非法，必须写 `if ok`（`E2016`）。条件表达式**内部**的括号不受此限制（如 `if a == 1 && (b == 1 || c == 1)` 合法，括号只改变优先级）。
- 若 `if` 出现在**表达式**位置（赋值右侧等），`else` 可省略；省略时缺省路径产出零值（`int` 0 / `string` `""`）：`int x = if ok { 1 } else { 2 }` 与 `int x = if ok { 1 }` 均合法，后者 `x` 为 `0`。

**条件相关约束**

| 约束 | 诊断码 |
|------|--------|
| 条件操作数必须是 `bool` | `E4002` |
| 比较不能连写：`1 < x < 3` 应写 `1 < x && x < 3` | `E4016` |
| `float` 不能用比较运算符 | `E4011` |
| if/三目两分支类型必须一致 | `E4013` |
| if/else/for 分支体必须用 `{}` | `E2004` |
| 条件不得加括号（if/for/match/switch） | `E2016` |
| if 作表达式缺省 `else` 产出零值 | `E2005` 已废止（v0.0.32，不再报错）|
| `??` 左侧必须是可空值 | `E4022` |

**完整示例**（`tests/run/op_cond_test.ax`，已 `axc check` 与 `axc run` 验证，退出码 0）：

```ax
import std.io
import std.strconv

int sideHits = 0
bool condTrue = true
bool condFalse = false

bool touch() {
    sideHits = sideHits + 1
    return true
}

int main() {
    bool a = false
    bool b = true

    if a || b { io.writeLine("or-in-if: PASS") }           // 逻辑或作 if 条件
    if a && b || !a { io.writeLine("and-or-mix: PASS") }   // && 优先级高于 ||

    io.writeLine("bit-or: " + strconv.itoa(1 | 2))         // 按位或 → 3
    io.writeLine("ternary: " + (a ? "T" : "F"))            // 三目（条件运算符）→ F

    string? opt = null
    io.writeLine("coalesce: " + (opt ?? "fallback"))       // 空合并 → fallback

    string ie = if b { "yes" } else { "no" }               // if 表达式 → yes
    io.writeLine("if-expr: " + ie)

    sideHits = 0
    bool sc = condTrue || touch()                          // 短路：右侧不执行
    io.writeLine("short-circuit: hits=" + strconv.itoa(sideHits) + " val=" + strconv.formatBool(sc))

    sideHits = 0
    bool sc2 = condFalse || touch()                        // 非短路：右侧执行
    io.writeLine("no-short-circuit: hits=" + strconv.itoa(sideHits) + " val=" + strconv.formatBool(sc2))

    return 0
}
```

**预期输出**

```
or-in-if: PASS
and-or-mix: PASS
bit-or: 3
ternary: F
coalesce: fallback
if-expr: yes
short-circuit: hits=0 val=true
no-short-circuit: hits=1 val=true
```

### 3.4 语句

| 语句 | 语法 | 说明 |
|------|------|------|
| 块 | `{ ... }` | 语句块 |
| 变量声明 | `var x = 1;` | 局部变量 |
| 常量 | `const X = 1;` | 局部常量 |
| 表达式/赋值 | `x = 1; x += 1;` | 赋值、后缀 ++/-- |
| if | `if c { } else { }` | 条件分支 |
| match | `match v { ... }` | 模式匹配 |
| for | `for i in 0..10 { }` | 循环 |
| return | `return expr;` | 返回 |
| throw | `throw error.Variant(msg);` | 抛出错误 |
| try/catch/finally | `try { } catch (e) { } finally { }` | 错误处理 |
| defer | `defer f();` | 延迟调用 |
| break | `break;` | 跳出循环 |
| continue | `continue;` | 继续循环 |
| switch | `switch e { case ... }` | 分支选择（向 Go 靠齐，见 3.4.5） |
| unsafe | `unsafe { }` | 不安全块 |
| go | `go f();` | Go 风格并发：在新线程中启动 `f()`，不等待结果（fire-and-forget） |
| chan op | `ch <- v` / `v = <-ch` | 通道收发：向通道发送值 / 从通道接收并赋值 |

#### 3.4.1 for 循环变体

```ax
for i in 0..10 { }           // 范围循环（半开）
for i in 0..=10 { }          // 范围循环（闭区间）
for i in arr { }             // 迭代数组
for (k, v) in m { }          // 遍历 map（键值对）
for i in (0..100).Step(2) { } // 带步长（Range.Step）
for ok { }                    // 条件循环（等价于 `while ok { }`，条件不得加括号）
for var i = 0; i < 5; i++ { }     // 三段式 init：var 关键字，类型推断（推荐）
for int i = 0; i < 5; i++ { }     // 三段式 init：C 风格显式类型声明（int/string/[]/*/map<> 等）
for ; i < 5; i++ { }              // 空 init（i 需在外层已声明）
for var i = 0; i < 5; {}          // 无 step，循环体内手动控制 i
for var k = 0; k < 10; k = k + 2 {} // step 为任意赋值表达式
```

- `for` 循环有三种形态：
  - **遍历循环**：`for v in iter { }` / `for k, v in m { }`，只支持数组、map、string、range（`E4025`）。
  - **条件循环**：`for cond { }` 与 `while cond { }` 等价，条件表达式为布尔值，不得加括号（`E2016`）。
  - **三段式 C/Go 风格循环**：`for [init]; [cond]; [step] { }`。
    - **init**：可为空（`for ; cond; step { }`）、`var` 变量声明（`for var i = 0; ...`）、C 风格显式类型声明（`for int i = 0; ...`，支持 `int[]`/`int*`/`int[][]`/`map<K,V>` 等复合类型）、或表达式（`for i = 0; ...`，i 需在外层已声明）。init 声明的变量作用域限于整个 for 语句。
    - **cond**：布尔条件表达式，可为空（`for ;; { }` 为死循环，配合 `break` 退出）。
    - **step**：可为空（循环体内手动控制变量）、后缀自增/自减（`i++` / `i--`）、或任意赋值表达式（`k = k + 2`）。step 在每次循环体执行**后**求值。
    - `break`/`continue` 正常工作；`continue` 会直接跳到 step 求值。
- 不能在遍历期间修改长度（`E4026`）。
- `(k, v) in` 只能遍历 map（`E4025`）。
- `break`/`continue` 不在循环内报 `E6009`。
- `break`/`continue` 会跳出 try 块（finally 不会执行，`E6013`）。

#### 3.4.2 try/catch/finally

```ax
try {
    let f = try file.open("a.txt");
} catch (error e) {
    println("error: " + e.msg);
} catch (error.NotFound e) {
    println("not found");
} catch (NotFound e) {
    println("not found");        // 等价于 `catch (error.NotFound e)`，省略 `error.` 前缀
} catch (Invalid e) {
    println("invalid");          // 省略 `error.` 前缀，变体名直接写
} finally {
    cleanup();
}
```

- `try` 可单独出现（无 `catch`/`finally`），错误自动向上传播；`E2001` 不再在此场景报错。
- `catch` 的捕获类型必须是 `error` 或 `error.变体`（变体名由 sema 校验，未知变体报 `E3027`）。也可省略 `error.` 前缀，直接写变体名，如 `catch (NotFound e)` 等价于 `catch (error.NotFound e)`，`catch (Invalid e)` 等价于 `catch (error.Invalid e)`。
- `catch (error e)` 已捕获全部错误，后面的 catch 永远不会执行（`E6012`）。
- `catch (error.X ...)` 重复报 `E6012`。
- `throw` 只能出现在返回 `result<...>` 的函数内或 try 块内（main 除外，`E6010`）。
- `try` 只能作用于 `result<T>`（`E6011`）。
- `nothrow` 函数内不能 `throw`（`E6014`）。
- `try` 绑定最紧：`try` 之后不能再接 `.` 或 `[`（`E2009`）。

#### 3.4.3 defer

```ax
defer file.close();
defer println("cleanup");
```

- `defer` 后必须是一次调用（`E2013`）。
- 作用域退出时总是执行（与 Go 的 `defer` 一致，含抛错路径）。
- 若需区分成功/失败路径，可在被延迟调用的函数内部读取编译器内置布尔标志 `ax_scope_ok`（`throw` 时为 `false`，`catch` 后恢复为 `true`）：
  - `if (ax_scope_ok) { ... }`：仅在成功路径执行
  - `if (!ax_scope_ok) { ... }`：仅在失败路径执行
- `scope` 关键字与 `defer scope(...)` 写法已废除（`E2016`）。
- `defer(ok)` / `defer(fail)` 写法已移除，请改用上述 `ax_scope_ok` 判断。

#### 3.4.4 match 模式

| 模式 | 语法 | 说明 |
|------|------|------|
| 字面量 | `1`, `"a"`, `true` | 字面量匹配 |
| 区间 | `1..5`, `1..=5` | 区间匹配（只能用于 int，两端必须是常量，下界 ≤ 上界） |
| enum | `Color.Red` | 枚举变体匹配 |
| result | `ok(x)`, `fail(e)` | result 解构模式 |
| 类型 | `Type x` | 类型模式（class 或 interface，`object` 必须有 `_` 分支） |
| 通配符 | `_` | 匹配任意 |
| 绑定 | `x` | 绑定到变量 |
| 多值 | `1,3,6 =>` | 任意一个匹配即可 |

- match 非穷尽报 `E6001`。
- match 分支类型不一致报 `E4014`。
- match 作表达式时分支不能是 void（`E6007`）。
- `_` 之后还有分支不可达（`E6006`）。
- 类型模式不能是 interface（用具体类，`E4001`）。
- 对 object 的 match 必须有 `_` 分支（`E6002`）。

#### 3.4.5 switch 语句（向 Go 靠齐）

**值 switch**：

```ax
switch expr {              // 条件不得加括号（E2016）
    case v1, v2, ...: { ... }   // 多值 case，任意一个匹配即可
    case expr: { ... }           // 任意表达式求值（函数调用、算术表达式等）
    default: { ... }             // 兜底，至多一个
}

// 无表达式 switch（等价 if 链）
switch {
    case cond1: { ... }
    case cond2: { ... }
    default: { ... }
}
```

- 支持的判断表达式类型：`int`、`string`、`bool`、`enum`、`result`
- `int`/`enum` 且全部 case 为 int 字面量时，生成 C 原生 `switch` 语句（性能最优）
- 否则退化为 if 链（`sv == expr` / `ax_str_eq(sv, expr)`，多值用 `||`）
- 每个 case 隐式 `break`；`fallthrough` 仅在 int/enum C switch 路径允许，其他路径报 `E4040`
- 多个 `default` 报 `E4029`
- `case` 值类型与判断表达式不匹配报 `E4030`
- 重复的 int 字面量 `case` 值报 `E4031`
- 无表达式 switch 的 `case` 条件必须是 `bool`，否则 `E4030`

**类型 switch**（按运行时类型 tag 匹配）：

```ax
switch obj {             // obj 必须是 object 或 类/具名类型；条件不得加括号（E2016）
    case TypeName binding: { ... }  // tag 匹配后 ax_unbox_* 解包为 binding 变量
    case TypeName: { ... }           // 只做类型判断，不绑定变量
    default: { ... }
}
```

- 判断表达式必须是 `object` 或 类/具名类型，否则 `E4028`
- 无表达式的类型 switch 报 `E4028`
- 类型 switch 中出现 `case 值:`（Pat::Lit）报 `E4030`
- 类型 switch 中 `fallthrough` 报 `E4040`
- 多值类型 `case` 不能带绑定变量，报 `E4030`
- 仅支持 `RESERVED_TYPES` 中的内建类型（`string`/`int`/`bool` 等）作为 `Pat::Type`；用户自定义类名按值表达式处理

关键字：`switch`、`case`、`default`、`fallthrough`

#### 3.4.6 Go 风格并发（`go` 语句、`<-` 通道运算）

**`go` 语句**：启动一个新线程执行函数调用，不等待结果（fire-and-forget），等价于底层 `ax_thread_create` + 不 join。

```ax
go foo();          // 在新线程中执行 foo()
go bar(1, 2);      // 带参数的并发调用
```

- `go` 后必须是函数调用（`E2013`）。
- 被启动的函数签名须为 `void(object)` 或 `void()`，参数会自动适配。
- 不返回句柄，无法 join；如需同步，请在被启动函数内通过通道或原子变量通知主线程。

**`<-` 通道运算**：双向语法，由操作数类型自动判断方向。

```ax
ch <- v;           // 发送（语句）：将 v 发送到通道 ch（ch 为 Channel 类型）
v = <-ch;           // 接收（语句）：从通道 ch 接收一个值，赋给 v（ch 为 Channel 类型）
int x = <-ch;      // 表达式形式（接收）：从通道 ch 接收一个值作为表达式结果
ch <- v            // 表达式形式（发送）：向通道 ch 发送 v，作为更大表达式的一部分或单独成句
```

- 左操作数为 Channel → 发送（`ch <- v`）；右操作数为 Channel → 接收（`v = <-ch` 的 `ch` 为 Channel）。
- 通道元素类型为 `int`。
- 表达式形式 `<-ch` 可用于任意表达式位置，返回 `int`。
- 表达式形式 `ch <- v` 可用于任意表达式位置，返回 `int`（发送结果码，0 表示成功）。
- 发送到满缓冲通道会阻塞；从空通道接收会阻塞；对已关闭通道接收返回 0。

#### 3.5 模式

| 模式 | 语法 |
|------|------|
| Lit | `1`, `"a"` |
| Range | `1..5` |
| Enum | `Color.Red` |
| Result | `ok(x)`, `fail(e)` |
| Type | `Type x` |
| Wild | `_` |
| Bind | `x` |
| Multi | `1,3,6` |

---

## 4. 类型系统

### 4.1 基础类型

| 类型 | C 映射 | 说明 |
|------|--------|------|
| `bool` | `bool` | 布尔 |
| `byte` | `uint8_t` | 字节（uint8 别名） |
| `int`/`int64` | `int64_t` | 64 位有符号整数 |
| `int8`/`int16`/`int32` | `int8_t`/`int16_t`/`int32_t` | 定宽整数 |
| `uint`/`uint64` | `uint64_t` | 64 位无符号整数 |
| `uint8`/`uint16`/`uint32` | `uint8_t`/`uint16_t`/`uint32_t` | 定宽无符号 |
| `float` | `float` | 32 位单精度浮点（4 字节），字面量无后缀或 `f32`/`F32` 后缀，C 层对应 `float` |
| `float64` | `double` | 64 位双精度浮点（8 字节），C 层对应 `double` |
| `float32` | `float` | 32 位单精度浮点（4 字节），与 `float` 等价，字面量后缀 `f32`/`F32` |
| `decimal` | `ax_dec` | 定点十进制，适合金额，字面量后缀 `d`/`D` |
| `string` | `ax_str` | UTF-8 字符串 |
| `object` | `ax_box*` | 装箱引用类型 |
| `void` | `void` | 空类型：仅允许作函数返回类型、`void*` 基类型，以及参数表唯一元素 `(void)`（C 兼容，见下） |
| `null` | — | 空值字面量 |
| `never` | — | 不返回类型 |
| `range` | `int64_t` | 区间类型（仅 for 头） |
| `error` | `ax_err` | 错误类型 |
| `func` | `axfn_*` | 函数类型 |
| `map` | `ax_map` | 映射类型 |
| `Self` | — | 当前类/struct/interface |
| `ArenaRef<T>` | T* | arena 托管引用 |

#### `void` 的合法位置

`void` 表示"没有值"，只允许出现在三个位置：

1. **函数/方法的返回类型**：`void writeLine(string s)`——正常返回但不产出值
2. **`void*` 的基类型**：C 互操作（`void*` 不能再被解引用或做指针算术）
3. **空参数列表占位（C 兼容）**：`void` 作为参数表唯一元素时等价于空参数列表——`f(void)` ≡ `f()`、`func(void) R` ≡ `func() R`、`main(void)` ≡ `main()`，便于直接转写 C 的声明与定义（顶层函数、方法、静态方法、构造函数、`extern "C"` 声明、抽象方法均适用）。`void` 只允许单独出现：不能命名形参（`void v`）、不能与其他形参并用（`f(int a, void)`、`func(void, int)`），均报 `E4007`；`void` 后跟逗号的 `f(void, int)` 在语法阶段报 `E2001`。

其余任何"需要值"的位置都报 `E4007`。判据是**递归**的：`T[]`、`(T, U)`、`map<K, V>`、`T?`、`result<T>`、`Box<T>` 只要内层含 `void` 就整块拒绝，不必为新增的复合类型单独补检查；泛型实参另在物化入口拦截（实例化会把实参吸收进签名，上层再也看不到 `void`）。

```ax
extern "C" {
    void* malloc(int size);         // 合法：返回类型是 void*（C 互操作）
    int getpid(void);               // 合法：唯一 `void` ≡ 空参数列表，兼容 C 写法
}
int legacy(void)       // 合法：等价于 `int legacy()`
func(void) int fp      // 合法：等价于 `func() int`
void f(void v)         // E4007：形参是值位置（void 不能命名形参）
int g(int a, void)     // E4007：void 只能作为参数表唯一元素
struct S { void x }    // E4007：字段是值位置
void[] a = []          // E4007：数组元素是值位置
void x = 5             // E4007：局部变量是值位置
void g = 5             // E4007：全局变量是值位置
const void c = 5       // E4007：常量是值位置
Box<void> b            // E4007：泛型实参是值位置
func(void, int) f      // E4007：函数类型的参数位置
// func(int) void 合法：函数类型的返回位置
```

`void` 表达式也**不能作为值**参与运算或赋值：`int x = f()`（f 返回 void）都报 `E4001`——初始化表达式没有值。

与 `never` 的区别：`void` 是"正常返回但没有值"，函数调用之后的代码可达；`never` 是"控制流不返回"（`panic` / `unreachable` / 无限循环），其后的代码不可达。`never` 不对用户开放书写。

### 4.2 复合类型

| 类型 | 语法 | C 映射 |
|------|------|--------|
| 数组 | `T[]` | `ax_arr` |
| 定长数组 | `T[N]` | `axfix_T_N` |
| Map | `map<K, V>` | `ax_map` |
| 元组 | `(T1, T2)` | `axtup_*` |
| Record | `{k: T, ...}` | `axrec_*` |
| Nullable | `T?` | `axopt_T` |
| Result | `result<T>` | `axres_T` |
| Func | `func(P...) R` / `func(P..., ...) R` | `axfn_*` |

### 4.3 类型可赋值性（assignable）

全项目类型判定唯一入口：`types.rs` `assignable(src, dst, ctx, allow_unbox)`。

**隐式转换规则**：

1. 同类型直接赋值：`Yes`
2. `Unknown` / `Never` 与任何类型相容：`Yes`
3. `null` 可赋给可空类型：`Yes`
4. 非可空 → 可空：自动 nullwrap（`Conv("nullwrap")`）
5. 可空 → 非可空：不可隐式，需先判空（`No`）
6. 标量装箱到 `object`：`box`（`boxable` 标量：`bool` `int` `float` `float32` `decimal` `string`）
7. `object` 解箱：仅允许 P1..P8 位置自动解箱（`allow_unbox`）
8. 子类 → 父类：向上转型 `Yes`
9. 父类 → 子类：向下转型 `Conv("downcast")`
10. 类实现接口：赋给接口类型 `Yes`
11. `float32` → `float`：隐式扩大 `Conv("f32_to_f64")`（C 层 float 自动提升为 double）
12. 定长数组不能直接赋给可变长数组（`C-16`，需逐元素复制）
13. 数值类型间无隐式转换（需显式转换，`E4003`）

**禁止的转换**：
- `bool` 与其他类型之间没有转换（`E5001`）
- `float` 不能直接转 `decimal`（`C-6`，请用 `decimal.Parse(s)`）
- `string` 不能用 `string(x)` 转换，请用 `x.toString()`
- 枚举不能从整数转换，也不能转成整数（`E4019`）
- `record` 不能装箱到 `object`（`E4029`）

### 4.4 可空类型 `T?`

- `T?` 表示可为 null 的 T。
- `null` 只能赋给可空类型或引用类型（`E4001`）。
- 可空值不能直接用 `.` 成员访问，需先判空或用 `?.`（`E4022`）。
- `??` 左侧必须是可空值（`E4022`）。
- 可空值不能直接加格式说明符 `:.N`，先判空取出再格式化（`E4030`）。
- `void?` 不合法。

### 4.5 Result 类型 `result<T>`

- `result<T>` 表示可能成功（`ok`）或失败（`fail`）的计算。
- `throw error.Variant(msg)` 抛出错误，函数需返回 `result<...>`。
- `try expr` 对 `result<T>` 做隐式展开，失败时提前返回。
- `match` 可用 `ok(x)` / `fail(e)` 模式解构。
- `fail` 需要 1 个实参（`E4031`）。
- `ok` 需要 1 个实参（`E4031`）。

### 4.6 装箱与解箱

- `BOXABLE_SCALARS = ["bool", "int", "float", "float32", "decimal", "string"]`
- `boxable` 还包括 `Array`、`Map`、`Named`（class 实例）。
- `unboxable` 包括上述标量、`Array`、`Map`、`Nullable`、`Named`。

---

## 5. 语义规则

### 5.1 作用域与可见性

- 可见性修饰词：仅 `private`。（`public` 已不再是关键字，符号默认 public；`protected` 已废除。）
- 类成员缺少可见性修饰符默认为 **`public`** —— 无需写修饰符，仅私有成员显式写 `private`。
- `private` 只在本类内可见（`E3013`）。
- 跨模块使用非 public 符号报 `E3013`。
- 文件内符号默认 **`public`**，仅私有符号显式写 `private`（`E3030`）。
- 接口成员不能写可见性修饰词（`E3011`）。
- 结构体成员不能写可见性修饰词（一律 public，`E3011`）。

### 5.2 命名规则（camelCase，建议不强制）

- 成员名（方法、字段、枚举成员等）**强烈建议 camelCase**，编译器不做强制性检查，不再报 `E3043`。
- 不在检查范围：类型名、模块级函数、局部变量、参数、常量。
- 模块函数调用（如 `utils.add(2, 3)`）不受成员名命名规则影响，仅需匹配 `module_sig` 注册的标准库成员名（如 `io.readLine`、`math.abs`）。

### 5.3 常量折叠

- 编译期可求值的表达式会进行常量折叠。
- 除零、溢出等在常量表达式中报 `E4009`。

### 5.3.1 编译期断言 `static_assert`（B2）

语法：`static_assert(条件[, "失败消息"])`，顶层与函数体内均可使用，语句以换行结束（顶层可选 `;`）。

- 条件必须是编译期常量表达式（布尔/整数）：字面量、`const` 引用、二元/三元运算、`alignof(T)`、字符串 `.Len()` 等均可用（与 `const` 初始化器共用 `eval_const` 求值器）；运行时变量作条件报 `E3061`。
- 求值为假直接编译失败，报 `E6016`（与既有 `const bool _check = 条件;` 编译期断言同码），消息在第二个实参给出。消息必须是纯文本字符串字面量（不接受插值），否则 `E3061`。
- `static_assert` 不生成任何运行期代码——它是纯粹的编译期检查点。
- `static_assert` 也可作为**表达式**嵌套使用，如 `int x = static_assert(cond, "msg") + 1;`，表达式值为 `1`（断言已在 sema 中检查），条件同样受 `sizeof`/`offsetof` 禁列约束。

示例：

```
const int BUF_SIZE = 64
static_assert(BUF_SIZE > 16, "缓冲区不能太小")
static_assert(alignof(int) == 8)

int main() {
    static_assert(BUF_SIZE % 8 == 0, "必须是 8 的倍数")
    return 0
}
```

边界：`sizeof` 与 `offsetof(Type, field)` 的值依赖目标平台布局（由 C 编译器裁决），目前不参与 `eval_const` 折叠，因此**不能作为 `static_assert` 条件**（在 `check_static_assert` 中做显式拒绝，报 `E6018`）；但可用于编译期常量长度上下文，如 `int buf[sizeof(int)]`（由 C 编译器在生成代码阶段求值）。`alignof(T)` 由 Rust 端直接求对齐值，可参与折叠。完整 `comptime` 函数执行尚未实现。

**内建函数家族**：`sizeof(Type|expr)`、`alignof(Type|expr)`、`offsetof(Type, field)` 三者同属内建函数，不参与普通函数查找与重载决议；语义分析在 `check_call` 内按名字分发，把实参类型写入槽位，代码生成阶段按 `ckind` 直接产出 `sizeof(CType)` / `_Alignof(CType)` / `offsetof(CType, f_field)`，实参表达式本身不参与运行时求值，零调用开销。`offsetof` 已从关键字移出；`sizeof` / `alignof` 的实参允许是类型语法（如 `sizeof(int*)`、`sizeof(Box<int>)`），普通表达式解析器无法承载，故二者在词法层仍保留为保留字并走专用解析，仅语义上按内建函数处理。双形式均支持类型形式与表达式形式，消歧规则遵循 C 语义「类型优先 + 变量降级」：带括号的 `sizeof(X)` / `alignof(X)` 优先按类型处理——若 X 是已定义类型（内建标量或用户类型），按类型求大小/对齐；若 X 不是已定义类型但为变量/全局/常量名，按表达式形式降级，取其类型大小/对齐（`sizeof(v)` 中 `v` 若是变量则按表达式形式取变量类型）；若既非类型也非变量，按类型 resolve（报 `E3003` 未定义的类型）。同名变量与类型时，带括号形式优先按类型处理。

### 5.4 隐式转换位置 P1..P8

自动解箱只允许在 P1..P8 位置。

### 5.5 所有权与借用规则（Ownership & Borrowing）

axlang 在设计上吸收 Rust 的所有权与借用思想，在编译期严格检查内存安全，零运行时开销。所有规则均由编译器在编译期逐行验证，违反者直接报错，程序无法通过编译。

#### 5.5.1 核心原则

**单一所有权（Single Ownership）**
每一块内存同一时间只能有一个“主人”（所有者）。同一资源不能有多个独立所有者。

**移动语义（Move Semantics）**
变量赋值、作为函数参数传递（数组除外，见 §5.5.2）、或作为返回值时，所有权转移给接收方；源变量被置零，不可再读取或使用。

**借用检查（Borrow Checking）**
通过 `&` 对变量进行借用，获得临时访问权但不获得所有权。编译器在编译期验证：借用不能超出被借用对象的生命周期（不能悬垂、不能逃逸）；同一时间内，对同一数据要么只有一个可变访问，要么有任意多个不可变借用，二者不可共存。

**编译期严查，运行时零开销**
所有权与借用规则全部在编译期验证，运行时不插入任何引用计数、GC 或运行时检查。这与 §1.4.1 无运行时垃圾回收铁律完全一致。

#### 5.5.2 所有权转移（Move）

变量声明并初始化后，拥有其内存的所有权。发生以下情形时，所有权转移：

| 情形 | 示例 | 结果 |
|------|------|------|
| 变量赋值 | `var b = a;` | `a` 的所有权转移给 `b`，`a` 置零 |
| 函数实参（非数组） | `foo(a);` | `a` 的所有权转移给形参，`a` 置零 |
| 函数/方法/构造实参（数组） | `sort.ints(arr);` / `Bag(arr);` | 按借用视图传入，不 move；调用方保留所有权，`arr` 仍可使用 |
| 函数返回 | `return a;` | `a` 的所有权转移给调用方，`a` 置零 |

**置零规则**：被移动后的变量，数组变为 `len=0, data=NULL`，对象变为 `NULL`，标量类型（int/float/bool 等）按值拷贝，不受 move 影响。

**禁止使用已移动变量**：置零后的变量不能再读取、取地址、作为实参，否则报 `E7001`（moved value cannot be used）。

**数组实参例外**：数组 `T[]` / `T[N]` 作为函数实参（含方法、构造函数实参）时按借用视图传递，不触发 move：形参不拥有底层缓冲、也不负责释放，调用方保留所有权，因此调用后源变量仍可读取、可重复传参。形参数组元素的修改对调用方可见；在形参中重绑定新数组不影响调用方。

**借用视图源的拷贝**：形参数组与全局数组都不独占自己的缓冲（前者与调用方共享，后者由程序终点统一回收），因此当它们作为声明初值、赋值右值或返回值时，编译器不按 move 置零，而是插入深拷贝生成独立缓冲；否则源被置空，或出现共享缓冲悬垂、双重释放。典型路径：`this.data = d`（构造函数把形参数组存入堆字段）、`int[] y = xs; return y;`、返回数组形参。

变量赋值（`var b = a`，`a` 为局部数组）与返回局部数组（`return a`）仍遵循 move 语义。

```ax
var arr = [1, 2, 3];
var arr2 = arr;        // arr 的所有权转移给 arr2，arr 置零
println(arr);          // E7001：arr 已被移动，不可再用

sort.ints(arr2);       // 数组实参按借用视图传入，不 move
println(arr2[0]);      // 合法：arr2 仍归调用方所有，可继续使用
```

#### 5.5.3 借用（Borrow）

使用 `&` 前缀运算符对变量进行借用，不获得所有权，仅获得临时访问权。

**调用处 `ref` 前缀**：当函数形参声明为 `ref T`（或 `ref const T`）时，调用处也可写 `ref x`（默认可变借用，等价 `&mut x`）、`ref mut x`（等价 `&mut x`）或 `ref const x`（等价 `&x`），使调用写法与形参声明对称，例如 `io.readLine(ref line)` 对应 `int readLine(ref string out)`。借用仅在本语句内生效，不转移所有权，源变量调用后仍可继续使用。

**借用规则**：

| 规则 | 说明 | 违反诊断 |
|------|------|----------|
| 借用不转移所有权 | 被借用的变量仍由原所有者持有，可继续使用 | — |
| `&` 只能作用于可写位置 | 变量、字段、数组元素 | `E7007` |
| `&` 作为前缀运算符 | 如 `&arr`、`&obj.field` | — |
| 借用不能作为返回值 | 函数不能返回指向被借用对象的引用 | `E7003` |
| 借用不能赋给独立变量 | 不能将 `&x` 绑定到变量长期持有 | `E7003` |
| 借用不能存入容器 | 不能存入数组、map、结构体字段等 | `E7003` |
| 借用不能逃逸被借用对象生命周期 | 借用不能超出被借用变量的作用域 | `E7003` / `E7010` |
| 不能对 const 取可变借用 | `const` 变量仅支持不可变借用 | `E7009` |
| 返回局部变量引用会悬垂 | 局部变量作用域结束后引用失效 | `E7010` |
| 被借用期间不能移动/写入 | 借用存在时，原变量不可被移动或修改 | `E7004` |
| Copy 类型借用冗余 | 基础标量按值拷贝，`&` 无意义 | `W1003` |

**同一时间借用互斥**：对同一数据，要么只有一个可变访问，要么有任意多个不可变借用，二者不可共存。违反报 `E7002`（multiple borrows）。

```ax
var arr = [1, 2, 3];
var r1 = &arr;   // 不可变借用
var r2 = &arr;   // 可用，多个不可变借用允许
// arr[0] = 9;   // E7004：被借用期间不能修改
```

#### 5.5.4 Arena 与 ArenaRef

- `arena.Alloc` 只接收引用类型（class 实例）（`E7005`）
- `ArenaRef<T>` 表示 arena 托管的引用，不能逃出 arena 作用域（`E7006`）


---

## 6. 标准库

axlang 标准库分为两层，**严格互斥，不得并存**：

1. **编译器内建模块**（7 个）：无法用纯 ax 语法独立实现，长期保留在编译器 Rust 端内建，由 codegen 硬编码 axrt 调用。不涉及 `axc/std/` 下的任何 `.ax` 源码。
2. **标准库模块**（16 个）：用 ax 语法编写，位于 `axc/std/`，预转译为标准 C，通过 gcc 参与编译。ax 层仅包装 axrt C 运行时原语，通过 `extern "C"` 调用，不引入 ax 编译器内建能力。

### 6.1 编译器内建模块（INTERNAL_BUILTINS，7 个）

以下 7 个模块为编译器 Rust 端内建，无 `axc/std/` 下的 `.ax` 源码，由 codegen 硬编码 axrt 调用。用裸模块名直接使用，无需 `import`：

| 模块 | 函数 | 签名 | 说明 |
|------|------|------|------|
| db | `query(sql)` | `(string) -> result<Row>` | 数据库查询（planned，需运行时类型反射 / 数据库驱动设计） |
| fmt | `print(s)` | `(string) -> void` | 将字符串输出到标准输出，不换行 |
| fmt | `println(s)` | `(string) -> void` | 将字符串输出到标准输出并换行 |
| fmt | `printf(format, args...)` | `(string, any...) -> void` | 格式化输出，编译期核对占位符（%d/%f/%s/%.Nf/%t/%v/%%） |
| fmt | `sprintf(format, args...)` | `(string, any...) -> string` | 格式化并返回字符串 |
| fmt | `sprint(args...)` | `(any...) -> string` | 将任意参数格式化为字符串返回 |
| fmt | `fprintf(w, format, args...)` | `(File, string, any...) -> int` | 将格式化内容写入文件句柄 |
| fmt | `errorf(format, args...)` | `(string, any...) -> error` | 格式化错误信息并返回 error |
| fmt | `scanf(format, args...)` | `(string, any...) -> int` | 从 stdin 按格式读取 |
| log | `print(args...)` | 多实参 `-> void` | 打印日志到标准输出 |
| log | `printf(fmt, args...)` | `(string, ...) -> void` | 格式化日志 |
| log | `fatal(args...)` | 多实参 `-> void` | 致命日志，输出后终止进程 |
| maps | `*` | — | Map 集合工具函数（planned，运行时类型反射相关） |
| reflect | `typeOf(o)` | `(object) -> string` | 编译期类型查询，返回静态类型显示名 |
| reflect | `numField(o)` | `(object) -> int` | 结构体字段数量 |
| sort | `ints(arr)` | `(int[]) -> void` | 对 int 数组升序排序 |
| sort | `strings(arr)` | `(string[]) -> void` | 对 string 数组升序排序 |
| sort | `float64s(arr)` | `(float[]) -> void` | 对 float 数组升序排序 |
| sort | `intsAreSorted(arr)` | `(int[]) -> bool` | 判断 int 数组是否已排序 |
| sort | `stringsAreSorted(arr)` | `(string[]) -> bool` | 判断 string 数组是否已排序 |
| sort | `searchInts(arr, x)` | `(int[], int) -> int` | 二分查找 int |
| sort | `searchStrings(arr, x)` | `(string[], string) -> int` | 二分查找 string |
| sort | `slice(arr, cmp)` | `(object[], func(int,int)int) -> void` | 通用切片排序 |
| sort | `sliceStable(arr, cmp)` | `(object[], func(int,int)int) -> void` | 稳定通用切片排序 |
| unique | `Handle[T]` | 泛型类型 | 唯一句柄类型 |

### 6.2 标准库模块（STDLIB_MODULES，16 个）

所有模块位于 `axc/std/`，用 ax 语法编写，通过 `extern "C"` + `unsafe` 调用 axrt C 原语：

| 模块 | 文件 | 对应 C 运行时 |
|------|------|--------------|
| std.string | `string.ax` | `axc/rtc/string/axrt_str.c` |
| std.file | `file.ax` | `axc/rtc/file/axrt_file.c` |
| std.sync | `sync.ax` | `axc/rtc/sync/axrt_sync.c` |
| std.atomic | `atomic.ax` | `axc/rtc/atomic/axrt_atomic.c` |
| std.io | `io.ax` | `axc/rtc/io/axrt_io.c` |
| std.json | `json.ax` | `axc/rtc/json/axrt_json.c` |
| std.os | `os.ax` | `axc/rtc/os/axrt_os.c` |
| std.strconv | `strconv.ax` | `axc/rtc/string/axrt_strconv.c` |
| std.math | `math.ax` | `axc/rtc/math/axrt_math.c` |
| std.errors | `errors.ax` | `axc/rtc/errors/axrt_errors.c` |
| std.time | `time.ax` | `axc/rtc/time/axrt_time.c` |
| std.rand | `rand.ax` | `axc/rtc/rand/axrt_rand.c` |
| std.bytes | `bytes.ax` | `axc/rtc/bytes/axrt_bytes.c` |
| std.bufio | `bufio.ax` | `axc/rtc/bytes/axrt_bufio.c` |
| std.csv | `csv.ax` | `axc/rtc/csv/axrt_csv.c` |
| std.filepath | `filepath.ax` | `axc/rtc/file/axrt_filepath.c` |

**导出函数命名**：camelCase 风格（如 `readLine`、`writeLine`）。ax 层函数名一律使用 camelCase。

**示例（std/io.ax）**：

```ax
extern "C" {
    int ax_read_line(ref string out);
    void ax_write_stdout(string s);
}

int readLine(ref string out) {
    unsafe {
        return ax_read_line(out)
    }
}

void write(string s) {
    unsafe {
        ax_write_stdout(s)
    }
}
```

ax 调用端：`io.readLine(ref line)`、`io.writeLine("hello")`。


## 7. fmt 模块与格式化输出

### 7.1 fmt 模块（内建模块）

`fmt` 是编译器内建模块（`INTERNAL_BUILTINS`，无 `axc/std/fmt.ax`），**无需 `import std.fmt`**，直接用裸模块名 `fmt` 调用即可。与标准库模块严格互斥，不得并存。

| 函数 | 签名 | 说明 |
|------|------|------|
| `fmt.print` | `(string) -> void` | 将字符串输出到标准输出，不换行 |
| `fmt.println` | `(string) -> void` | 将字符串输出到标准输出并换行 |
| `fmt.printf` | `(string, any...) -> void` | 格式化输出，编译期核对占位符（%d/%f/%s/%.Nf/%t/%v/%%） |
| `fmt.sprintf` | `(string, any...) -> string` | 格式化并返回字符串 |
| `fmt.sprint` | `(any...) -> string` | 将任意参数格式化为字符串返回 |
| `fmt.fprintf` | `(File, string, any...) -> int` | 将格式化内容写入文件句柄 |
| `fmt.errorf` | `(string, any...) -> error` | 格式化错误信息并返回 error |
| `fmt.scanf` | `(string, any...) -> int` | 从 stdin 按格式读取 |

### 7.2 格式化占位符

`fmt.printf` / `fmt.sprintf` / `fmt.fprintf` / `fmt.errorf` / `fmt.scanf` 的首个参数是格式字符串，编译器在编译期对占位符与实参类型进行核对，不匹配时报 `E4032`（格式串/占位符错误）或 `E4031`（参数个数错误）。

| 占位符 | 含义 | 示例 |
|--------|------|------|
| `%d` | 有符号整数（int/int64/定宽整数） | `fmt.printf("count = %d\n", 42)` |
| `%f` | 浮点（float/float64，默认 6 位小数） | `fmt.printf("pi = %f\n", 3.14159)` |
| `%.Nf` | 浮点保留 N 位小数 | `fmt.printf("pi = %.2f\n", 3.14159)` |
| `%s` | 字符串 | `fmt.printf("name = %s\n", "axlang")` |
| `%t` | 布尔 | `fmt.printf("flag = %t\n", true)` |
| `%v` | 通用值（自动按类型格式化） | `fmt.printf("val = %v\n", x)` |
| `%%` | 字面量 `%` | `fmt.printf("100%%\n")` |

### 7.3 格式化输出示例

```ax
var pi = 3.14159
var count = 42
var name = "axlang"

fmt.print("hello\n")                   // 不换行输出
fmt.println("world")                   // 换行输出
fmt.printf("pi = %.2f\n", pi)          // 输出：pi = 3.14
fmt.printf("count = %d\n", count)      // 输出：count = 42
fmt.printf("name = %s\n", name)        // 输出：name = axlang
var s = fmt.sprintf("price = %.2f\n", 19.99d)
fmt.print(s)
```

字符串插值（§2.7）也可用于简单格式化，如 `fmt.print("pi = {pi:.2}\n")`，与 `%.2f` 占位符等价；两者可根据需要选择。

---

## 8. 诊断码

### 8.1 诊断码分级

| 前缀 | 含义 | 示例 |
|------|------|------|
| E1xxx | 词法错误 | E1001 禁止前导零 |
| E2xxx | 语法错误 | E2001 期望某 token |
| E3xxx | 语义错误（命名/可见性/模块） | E3003 未定义标识符 |
| E4xxx | 类型错误 | E4001 类型不匹配，E4003 无隐式转换 |
| E5xxx | 转换/object 错误 | E5001 bool 无转换，E5002 object 不能直接用 |
| E6xxx | 控制流/匹配错误 | E6001 match 非穷尽，E6010 throw 位置 |
| E7xxx | 所有权/借用错误 | E7001 移动后使用，E7003 借用逃逸 |
| W1xxx | 警告 | W1005 未使用局部变量 |

### 8.2 主要诊断码（部分列举，完整列表见 `docs/ERRORS.md`）

| 码 | 中文含义 | 英文含义 |
|----|----------|----------|
| E1001 | 禁止前导零十进制 | leading-zero decimal not allowed |
| E1002 | 单引号不是字符串定界符 | single quote not string delimiter |
| E1003 | 字符串/注释未闭合 | string/comment not closed |
| E1004 | 非法转义序列 | invalid escape sequence |
| E1005 | 非法数值字面量 | invalid numeric literal |
| E1006 | 非法字符 | invalid character |
| E1007 | 非法 Unicode 码点 | invalid Unicode code point |
| E1008 | 插值未闭合或为空 | unclosed/empty interpolation |
| E2001 | 语法期望项缺失 | expected token missing |
| E2002 | 语句未以换行或 ; 结束 | statement must end with newline or ; |
| E2003 | 行首不能是运算符 | operator cannot start line |
| E2004 | 必须用 {} 括起来 | must be wrapped in {} |
| E2005 | if 作表达式必须有 else | **已废止（v0.0.32）**：`else` 可省略，缺省路径产出零值 |
| E2006 | 函数存在没有 return 的路径 | function has path without return |
| E2009 | try 绑定最紧 | . or [ cannot follow try |
| E2010 | 只能单独成语句 | can only stand alone |
| E2011 | 模块级只能是声明或 import | only declarations/imports at module level |
| E2012 | 类实例化无构造函数 | class instantiation without constructor |
| E2013 | defer 后必须是调用 | defer must be followed by call |
| E2014 | 无名为 xxx 的循环标签 | no loop label named xxx |
| E2018 | 宏展开递归超过深度上限（64 层） | macro expansion depth exceeded (`MAX_MACRO_DEPTH=64`，递归宏会报此错而不导致 axc 卡死) |
| E2025 | 块嵌套深度超过 1024 层 | block nesting depth exceeds 1024 (`MAX_BLOCK_DEPTH=1024`，超限报此错而非编译线程 stack overflow) |
| E3001 | 变量遮蔽 | variable shadows outer |
| E3002 | 变量声明必须有初值 | variable declaration needs initializer |
| E3003 | 未定义标识符/类型/成员，或类型定义循环 | undefined identifier/type/member, or type definition cycle (`type A = B; type B = A;` / `type A = A;`) |
| E3004 | 重复声明 | duplicate declaration |
| E3005 | 不能给 const 赋值 | cannot assign to const |
| E3006 | var 只能用于局部变量 | var only for locals |
| E3007 | 字段不能有初值 | fields cannot have initializers |
| E3008 | 类有字段但无构造函数 | class has fields but no constructor |
| E3009 | 构造函数未给字段赋值 | constructor never assigns field |
| E3010 | 构造函数名重复 | duplicate constructor name |
| E3011 | 修饰符错误 | modifier order/visibility error |
| E3013 | 可见性错误 | not public / private |
| E3016 | override 无对应父方法 | override has no matching parent |
| E3017 | 覆写未写 override | override not marked |
| E3018 | 重名冲突 | name conflict |
| E3019 | interface 签名不匹配 | interface signature mismatch |
| E3020 | 一个类只能有一个父类 | a class can only inherit one parent class |
| E3021 | struct 不能使用 `:` | struct cannot use `:` |
| E3022 | struct 递归内联 | struct recursively contains itself |
| E3023 | struct 字段含 class 引用 | struct field cannot contain class ref |
| E3024 | 模块级不能声明变量 | variables not at module level |
| E3025 | main 签名/多个 main/缺少 main | main signature issues |
| E3026 | 循环导入 | circular import |
| E3027 | 找不到模块 | module not found |
| E3028 | main 只能在入口文件 | main only in entry file |
| E3029 | 未知属性 | unknown attribute |
| E3030 | 模块无公开成员 | module has no public member |
| E3031 | enum 成员不能带初值 | enum members no initializers |
| E3032 | interface 不能有构造函数 | interface cannot have constructor |
| E3034 | Base::member / Base::ctor 使用位置错误 | Base::member / Base::ctor usage error |
| E3035 | 子类构造函数首句必须 Base::ctor(...) | first stmt must be Base::ctor(...) |
| E3036 | static/override 不能用于字段 | static/override not for fields |
| E3037 | （保留） | （保留，不再使用） |
| E3038 | 静态方法无 this | no this in static method |
| E3039 | 模块名与内建重名 | module name conflicts with built-in |
| E3040 | 导入名称冲突 | import name conflict |
| E3041 | 主函数与顶层语句冲突 | main vs top-level statements |
| E3042 | 歧义导出类型 | ambiguous exported type |
| E3043 | ~~成员名非 camelCase~~ **已废止**：编译器不再对用户定义的成员名做 camelCase 强制性检查 | ~~member names must be camelCase~~ |
| E3044 | enum 成员名重复 | duplicate enum member |
| E3045 | 具名导入歧义 | ambiguous named import |
| E3046 | 不能继承 final 类 | cannot inherit final class |
| E3047 | 抽象方法未实现 | abstract method not implemented |
| E3048 | 非抽象类不能声明抽象方法 | non-abstract class no abstract method |
| E3049 | 抽象方法不能是 static | abstract method cannot be static |
| E4001 | 类型不匹配 | type mismatch |
| E4002 | 操作数/条件必须是 bool | operand/condition must be bool |
| E4003 | 无隐式转换 | no implicit conversion |
| E4004 | 定长数组长度必须是常量 | array length must be constant |
| E4005 | 数组下标越界 | array index out of bounds |
| E4006 | string 不支持 s[i] | **已废止（v0.0.32）**：`s[i]` 已支持，返回 `string?` |
| E4007 | 无法推断类型 | cannot infer type |
| E4008 | record 键错误 | record key error |
| E4009 | 运算符类型错误 | operator type error |
| E4010 | + 两边必须都是 string | + both sides must be string |
| E4011 | float 不能用比较运算符 | float cannot use comparison |
| E4012 | 常量移位量越界 | constant shift out of range |
| E4013 | if/三目分支类型不一致 | branch type mismatch |
| E4014 | match 分支类型不一致 | match arm type mismatch |
| E4015 | ?? 右侧类型不能赋给左侧 | ?? right type not assignable |
| E4016 | 比较不能连写 | comparisons cannot chain |
| E4017 | 不实现 Comparable | does not implement Comparable |
| E4018 | map 键必须 Hashable + Comparable | map key constraints |
| E4019 | enum 不能和数值转换 | enum no numeric conversion |
| E4020 | 元组不支持某操作 | tuples do not support op |
| E4022 | ?. / ?? 左侧必须可空 | left side must be nullable |
| E4024 | 函数值不支持某操作 | function values do not support op |
| E4025 | 只能遍历数组/map/string/range | not iterable |
| E4026 | 遍历期间不能修改长度 | cannot modify length during iteration |
| E4027 | 元组元素个数不符 | tuple element count mismatch |
| E4028 | object 不能下标/成员访问 | object cannot be indexed |
| E4029 | record 不能装箱到 object | record cannot box to object |
| E4030 | 可空值不能加格式说明符 | nullable cannot take format spec |
| E4031 | 参数个数错误 | wrong argument count |
| E4032 | 格式串/占位符错误 | format string/placeholder error |
| E4033 | record 键必须是字符串字面量 | record keys must be string literals |
| E4034 | record 不能作为参数/返回值 | record cannot be arg/return |
| E4035 | 类型参数个数错误 | wrong type argument count |
| E4036 | 类型参数不满足约束 | type param constraint unsatisfied |
| E4037 | 无法推断类型实参 | cannot infer type arguments |
| E4038 | 泛型实例化递归超过 64 层 | generic recursion too deep |
| E4039 | Self 只能用在类体内 | Self only inside class/struct/interface |
| E4041 | 定长数组过大 | fixed array too large |
| E4042 | 无构造函数 | no constructor |
| E4043 | 匿名函数需要目标类型 | anonymous function needs target type |
| E4044 | 不支持的格式占位符 | unsupported format placeholder |
| E5001 | bool 与其他类型无转换 | no conversion between bool and others |
| E5002 | object 不能直接作为条件/运算 | object cannot be used directly |
| E5003 | interface 只能从实现类构造 | interface only from implementing class |
| E5004 | 类型转换/调用错误 | type conversion/call error |
| E5005 | 单实参限制 | takes exactly one argument |
| E5006 | 插值不支持该类型 | interpolation does not support type |
| E6001 | match 非穷尽 | match not exhaustive |
| E6002 | object match 必须有 _ 分支 | match on object needs _ arm |
| E6004 | ok/fail 模式只能用于 result | ok/fail only for result |
| E6005 | 类型模式缺少绑定名 | type pattern missing binding |
| E6006 | 不可达分支 | unreachable arm |
| E6007 | match 作表达式分支不能是 void | match arms cannot be void |
| E6008 | 循环标签重复 | duplicate loop label |
| E6009 | break/continue 不在循环内 | break/continue not in loop |
| E6010 | throw/try 位置限制 | throw/try location restriction |
| E6011 | try 只能作用于 result<T> | try only on result<T> |
| E6012 | catch 重复/全捕获 | catch duplicated/all caught |
| E6013 | break/continue 跳出 try | break/continue leaves try |
| E6014 | nothrow 函数不能 throw | nothrow cannot throw |
| E6015 | pure 函数不能调用非纯函数 | pure cannot call non-pure |
| E6016 | 编译期断言失败 | compile-time assert failed |
| E6017 | @nogc 函数内不得 new | @nogc no heap allocation |
| E6018 | static_assert 条件禁止 sizeof/offsetof | static_assert condition prohibits sizeof/offsetof |
| E7001 | 移动后不可再用 | moved value cannot be used |
| E7002 | 多个借用（至少一个可变） | multiple borrows |
| E7003 | 借用不能逃逸 | borrow cannot escape |
| E7004 | 被借用时不能移动/写入 | borrowed cannot be moved/written |
| E7005 | arena.Alloc 只收引用类型 | arena.Alloc only ref types |
| E7006 | ArenaRef 不能逃出 arena | ArenaRef cannot escape arena |
| E7007 | & 只能作用于可写位置 | & only on writable places |
| E7009 | 不能对 const 取可变借用 | mutable borrow of const |
| E7010 | 返回局部变量引用会悬垂 | dangling reference to local |
| W1003 | Copy 类型借用冗余 | borrow of copy type redundant |
| W1005 | 局部变量未使用 | local variable unused |

### 8.3 诊断输出格式

- **text 模式**：1 行头 + 1 行源码 + 1 行脱字符指向错误位置。
- **json 模式**：JSONL，每行一个 JSON 对象，字段固定：`code`、`msg`、`path`、`line`、`col`、`eline`、`ecol`、`rule`、`severity`、`notes`、`suggestion`。
- 排序：`(path, line, col, code)`，去重：同一位置同一码只保留第一条。

---

## 9. 代码生成约定

### 9.1 C 类型映射

| ax 类型 | C 类型 |
|---------|--------|
| `bool` | `bool` |
| `int`/`int64` | `int64_t` |
| `uint`/`uint64` | `uint64_t` |
| `int8`/`uint8`/`int16`/`uint16`/`int32`/`uint32` | `int8_t`/`uint8_t`/`int16_t`/`uint16_t`/`int32_t`/`uint32_t` |
| `float` | `float` |
| `float64` | `double` |
| `float32` | `float` |
| `decimal` | `ax_dec` |
| `string` | `ax_str` |
| `object` | `ax_box*` |
| `void` | `void` |
| `error` | `ax_err` |
| `range` | `int64_t` |
| `enum` | `uint32_t` |
| `T[]` | `ax_arr` |
| `T[N]` | `axfix_T_N` |
| `map<K, V>` | `ax_map` |
| `T?` | `axopt_T` |
| `result<T>` | `axres_T` |
| `func(P...) R` / `func(P..., ...) R` | `axfn_*` (`typedef R (*name)(P...)` / `typedef R (*name)(P..., ...)`) |
| 类实例 | `ClassName*` |
| interface | `Iface_Name`（胖指针 `{obj, vt}`） |
| 结构体 | `struct Name` |

### 9.2 类布局

- 类引用在 C 层是 `T*` 指针。
- 类结构首两字段固定为 `vt`（虚表指针）与 `__tag`（运行时类型标签）。
- 所有实例方法经 vtable 调用；vtable 条目首参 `void*`，避免函数指针类型不兼容。
- 继承链字段按「父类在前」拉平，保证 C 布局前缀兼容。

### 9.3 运行时类型标签

- 基础类型标签 1–14：`bool=1`、`int64=2`、`int8=3`、`int16=4`、`int32=9`、`float/float64=6`、`float32=15`、`decimal=7`、`string=14`、`uint64=10`、`uint8=11`、`uint16=12`、`uint32=13`。
- 复合类型：`1000 + fnv1a32(canonical) % 100000`。

### 9.4 生成的 C 源码特征

- 纯 ASCII，非 ASCII 字符串字面量经 `cstr()` 转义为 `\ooo` 八进制（避免 `\x` 贪婪匹配问题）。
- 浮点最短往返表示，无小数点/指数时补 `.0`。
- `#include "axrt.h"` 和 `#include "axc_stdlib.h"`。
- 临时变量命名 `v_`，参数命名 `p_`，常量命名 `k_`。
- 共享库模式（`--kind=shared`）：跳过 main 包装器，导出函数加 `ax_export_` 前缀。产物为 .dll/.so/.dylib，可被外部程序动态加载调用。
- 静态库模式（`--kind=static`）：跳过 main 包装器，导出函数加 `ax_export_` 前缀。产物为 .lib/.a，通过 ar 打包，可被外部 C 程序静态链接调用。源码中不应包含 main 函数，避免与外部程序的入口点冲突。

#### 编译与链接架构

- 用户源文件独立编译为 `{文件名}.o`，带内容哈希缓存（缓存到用户项目目录下的 `cache/` 子目录），源文件未变则复用缓存 `.o`，无需重新编译。
- axrt 运行时与标准库 `.o` 直接从预编译缓存（`AXC_OBJ_DIR/rt/obj`、`AXC_OBJ_DIR/stdlib/obj`）复用，不参与哈希检查、不重新编译。
- 最终产物由 gcc 将用户 `.o` + axrt `.o` + 标准库 `.o` 一起链接生成，不再合并为单一 `unit.c` 现场编译。

### 9.5 泛型类型擦除（GTS）

- 引用类型在 C 层均为指针，可擦除为 `void*`，多种引用类型可共享同一套泛型代码。
- 值类型按大小分组共享（`i8`/`i16`/`i32`/`i64`）。
- 共享类名规则：`{模板名}_{类别键}`，如 `Box_ref`、`Box_i64`。

### 9.6 C 头文件绑定（`import C.header`，B5 轻量档）

语法：`import C.header("stdio.h")`，可写在入口文件或被导入模块中；重复的同一个头自动去重。

- 生成 C 时在 `#include "axrt.h"` / `#include "axc_stdlib.h"` 之后发射 `#include <头名>`。
- 头名必须是纯文本字符串字面量（不接受插值），且只允许字母数字与 `. _ + - /`，防止 `#include` 注入；违者报 `E3063`。
- `C.header` 不是 ax 模块——不参与模块解析、不生成 `E3027` 找不到模块诊断。
- **声明权威规则**：只要 TU（含被导入模块）存在任一 `C.header`，codegen 就**不再发射 `extern "C"` 函数原型**——声明由 C 头文件提供（ax 层签名与 C 原型常不一致，如 `int`→`int64_t`、ref→指针）。仍需在 ax 中用 `extern "C" { ... }` 声明才能通过类型检查，但 C 层调用点直接使用头文件原型。若同时需要链接未提供头文件的外部库，请放在没有 `C.header` 的独立 TU。
- 当前为轻量档：仅头文件名透传，未做 bindgen 式 C 头文件解析自动生成 ax 声明；结构体/常量仍需在 ax 中手工声明（ax 生成的类型名带前缀，与 C 头文件同名结构不冲突）。

示例：

```
import C.header("math.h")
import std.io
import std.strconv

extern "C" {
    float sqrt(float x);
}

int main() {
    io.writeLine(strconv.formatFloat(sqrt(16.0)))
    return 0
}
```

---

## 10. 内存管理

- ax 使用 arena 分配器进行内存管理。
- `arena.Alloc` 只接收引用类型（class 实例）。
- `ArenaRef<T>` 表示 arena 托管的引用，不能逃出 arena 作用域。
- 类实例在堆上分配（`ax_calloc`），通过 `ClassName(args)` 构造。
- 结构体按值传递。
- 字符串 `ax_str` 在 C 层按值传递结构体。

### 10.1 所有权与借用（跨章节规则）

axlang 的内存安全核心依赖 §5.5 所有权与借用规则：

- **单一所有权**：每一块内存同一时间只有一个所有者，移动语义在编译期将源变量置零，防止 double free 和使用后释放（use-after-free）。
- **借用检查**：通过 `&` 进行不可变借用，编译器在编译期验证借用生命周期不超出被借用对象，且不可变借用与可变访问不共存。
- **编译期严查，零运行时开销**：所有权与借用规则全部在编译期验证，运行时不插入引用计数、GC 线程或运行时检查，与 §1.4.1 无运行时垃圾回收铁律完全一致。

所有权/借用相关的诊断码为 `E7xxx` 段（见 §8.2），包括 `E7001`（移动后使用）、`E7002`（多个借用冲突）、`E7003`（借用逃逸）、`E7004`（被借用时移动/写入）、`E7007`（`&` 作用于不可写位置）、`E7009`（const 可变借用）、`E7010`（返回局部变量悬垂引用）、`E7011`（返回局部变量悬垂指针）、`E7012`（解引用须为指针类型）、`E7031`（不可释放类型）、`E7032`（`free` 只接受变量名）。

### 10.2 显式释放：free(x)

ax 无运行时 GC，长循环程序若从不释放，堆内存会持续累积。`free(x)` 是内建函数，显式释放变量当前持有的堆内存：

```ax
int[] a = [1, 2, 3]
free(a)              // 释放数组缓冲区，指针清零
// 此后读取 a 报 E7001（已被移走）；重新赋值可复活：
a = [4, 5]
println(a.len())     // 2
free(a)
```

**可释放类型与释放方式**（v0.0.31，O-21）：

| 类型 | 释放行为 |
|---|---|
| `string` | 运行时"自有缓冲区登记表"判定：由运行时分配的缓冲区真正释放；字面量（`"abc"`）与指向他人缓冲区的视图**自动退化为空操作**——绝不会 free 错内存、也不会二次释放 |
| `T[]` 数组 | 释放自身 `data`，并对每个元素递归释放（`string[]` 逐元素释放缓冲区，`T[][]` 递归进内层数组） |
| `map<K,V>` | 逐条释放 string 键/值的字节缓冲区与键值副本，再释放 `entries` / `idx` |
| `object` | 释放装箱对象本体与 payload |
| class 实例 | 释放实例整块（字段内的引用型堆块不递归，字段可能被外部变量别名持有） |
| 标量 / struct / 指针 | 不可释放，报 `E7031` |

**规则**：

1. **只能作用于变量名**（O-21）：`free(a)` 合法，`free(a[0])`、`free(obj.field)`、`free(f(x))` 报 `E7032`。
2. **free 消耗变量**：释放后变量被置为 Moved，二次 `free` 与任何读取报 `E7001`——编译期消除二次释放；循环体内的 free 由两遍检查同样捕获。重新赋值可复活。
3. **string 契约**：string 是值语义的只读视图（赋值即浅拷贝）。同一缓冲区若被多个变量引用，free 其中一个后**其余引用不可再用**（这与 C 的 free 契约一致）；登记表保证此时不会 free 错、不会二次 free，但读取已释放缓冲区仍属程序错误。`free` 把变量置空，悬垂引用会退化为空串而非崩溃。
4. `defer free(x)` 可用于"离开作用域必释放"的惯用法；`defer` 的展开顺序与常规调用一致。

**打印与临时串**：`println` / `fmt.printf` / 字符串插值产生的临时串（调用返回值、拼接结果）在写入缓冲后由编译器自动释放，无需手动管理；`free` 主要用于循环内长期存活的变量与容器。

---

## 11. 与设计文稿/规格书的同步

本说明书基于编译器 v0.0.32 源码生成，与以下文档保持一致：

- `axlang语法设计文稿.md`：§2.7.1（44 个关键字）、§3.3（44 个保留字）、§4.1（float32 类型）、§8.3（interface 默认方法体）
- `axlang编译器实现规格书.md`：§1.2 CLI 契约、§3.2 Token 全集、§3.4 关键字、§7.6 转换矩阵（C-21 float32→float）、§12.3 大小与对齐
- `CHANGELOG.md`：[0.0.31] 条目
- `ARCHITECTURE.md` §8：版本历史延长至 0.0.31

---

## 12. 示例程序

### 12.1 Hello World

```ax
import std.io;

int main() {
    io.writeLine("Hello, axlang!");
    return 0;
}
```

### 12.2 变量与类型

```ax
var x = 42;
float y = 3.14;
float32 z = 2.5f32;
decimal money = 19.99d;
string name = "axlang";
int? opt = null;

if opt != null {
    println(opt);
}
```

### 12.3 类与继承

```ax
class Animal {
    string name;
    Animal(string name) {
        this.name = name;
    }
    method speak() {
        return "???";
    }
}

class Dog : Animal {
    Dog(string name) {
        Animal::ctor(name);
    }
    override method speak() {
        return "Woof!";
    }
}

int main() {
    var d = Dog("Buddy");
    println(d.speak());
    return 0;
}
```

### 12.4 错误处理

```ax
import std.file;
import std.io;

int main() {
    var f = try file.readAll("config.txt");
    io.writeLine(f);
    return 0;
}
```

### 12.5 格式化输出

```ax
int main() {
    var pi = 3.14159;
    var count = 42;
    var name = "axlang";

    fmt.print("hello\n");
    fmt.println("world");
    fmt.printf("pi = %.2f\n", pi);      // 输出：pi = 3.14
    fmt.printf("count = %d\n", count);  // 输出：count = 42
    fmt.printf("name = %s\n", name);    // 输出：name = axlang
    return 0;
}
```

> 说明：`fmt` 是编译器内建模块，**无需 `import std.fmt`**，直接使用 `fmt.printf`/`fmt.println` 等即可。`fmt.printf` 支持编译期占位符核对（%d/%f/%s/%.Nf/%t/%v/%%）；字符串插值 `"{pi:.2}"` 也可用于简单格式化（见 §2.7 字符串字面量）。

### 12.6 多文件编译示例

axc 支持一次传入多个 `.ax` 文件，每个文件独立编译为 `{文件名}.o`（带内容哈希缓存），最后全部链接在一起。

**文件 `dist/samples/utils.ax`**（工具函数模块）：
```ax
int utils_add(int a, int b) {
    return a + b
}

int utils_sub(int a, int b) {
    return a - b
}

string utils_greet(string name) {
    return "hello, " + name
}
```

**文件 `dist/samples/13_multi_main.ax`**（主入口，导入 utils 模块）：
```ax
import std.io
import std.strconv
import utils

int main() {
    io.write("utils_add(10, 3) = ")
    io.writeLine(strconv.itoa(utils.utils_add(10, 3)))
    io.write("utils_sub(10, 3) = ")
    io.writeLine(strconv.itoa(utils.utils_sub(10, 3)))
    io.writeLine(utils.utils_greet("axlang"))
    return 0
}
```

**编译运行**：
```
axc dist/samples/13_multi_main.ax dist/samples/utils.ax
# 输出：
# axc: 用户文件 13_multi_main -> .../dist/samples/cache/13_multi_main.o (缓存)
# axc: 用户文件 utils -> .../dist/samples/cache/utils.o (缓存)
# utils_add(10, 3) = 13
# utils_sub(10, 3) = 7
# hello, axlang
```

**特点**：
- 每个 `.ax` 文件独立编译为独立的 `.o` 翻译单元
- `.o` 及 `.hash` 缓存到用户项目目录下的 `cache/` 子目录（如 `dist/samples/cache/`），不再写入编译器安装目录
- 源文件未变时复用缓存 `.o`，无需重新编译
- 支持 `--kind=exe`（默认）、`--kind=shared`、`--kind=static` 所有产物类型
- 多次运行同一命令，第二次即命中缓存，编译时间显著缩短

---

*本说明书由 axlang 编译器 v0.0.32 源码生成，如与编译器实际行为有出入，以编译器源码为准。*
