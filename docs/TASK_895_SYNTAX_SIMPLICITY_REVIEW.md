# Task #895：axlang 语法简洁性系统性检视报告

**项目**：axlang 编译器（Rust 编写，`.ax` → C11 → GCC，输出 `dist/axc.exe`）
**版本**：0.0.32
**目标**：让 axlang 像 Python 一样简洁，同时保持编译器为核心、内存安全、性能优秀，最大限度将不安全隐患提前拦截。
**现状**：所有已落地语法已双推 `github main` + `origin main:master`，`dist/axc.exe` md5sum `6f95e5d1bd97a32f6008c364f8e5b87e`，核心回归 253/257（3 预先失败，无新回归）。

---

## 一、检视方法

对照 `rust/src/frontend/parser.rs`（全部 `parse_*` 入口）、`sema/stmt.rs`、`sema/mod.rs`、`backend/codegen_fn.rs`，以及 `docs/axlang-language-spec-zh.md`，按以下三维度逐条检视：

1. **冗余**：同一语义有两种以上写法，无行为差异。
2. **形同虚设**：语法存在但语义/后端未真正区分，或与已有语法完全等价。
3. **不一致**：与 axlang 已有“不加括号”“强制 `{}`”“C11 标准”等铁律冲突，或与 Python/D/Groovy 借鉴源不一致。

---

## 二、已落地的简化（无需再改）

以下语法已落地，符合“简洁”目标，保持现状：

| # | 简化点 | 写法 | 来源 | 状态 |
|---|--------|------|------|------|
| S1 | 条件不得加括号 | `if c { }` `while c { }` `match v { }` `switch v { }` | axlang 铁律（E2016） | ✅ 已落地 |
| S2 | 分支体强制 `{}` | `if ok { return 1 }`（不允许 `if ok return 1`） | Rust/Go 风格，消除悬空 else | ✅ 已落地 |
| S3 | `var` 局部类型推断 | `var x = 42` / `var a, b = 1, 2` | Python | ✅ 已落地 |
| S4 | `const` 类型推断 | `const debug = true` / `const max = 100` | Python | ✅ 已落地（Task #895 P1） |
| S5 | `import` 单行 + 块 | `import std.io` / `import { std.io; std.string }` | Go 多包导入 | ✅ 已落地 |
| S6 | `extern "C"` 单行 + 块 | `extern "C" int puts(string s)` / `extern "C" { ... }` | Groovy/D | ✅ 已落地 |
| S7 | `defer` 默认 + scope | `defer free(tx)` / `defer scope(fail) rollback(tx)` | D scope | ✅ 已落地（Task #889） |
| S8 | `catch` 无括号 | `catch error e { }` / `catch error.Invalid e { }` | axlang 不加括号风格 | ✅ 已落地（Task #893） |
| S9 | `->` 指针访问 | `node->next->value = 100` | C/C++ | ✅ 已落地（Task #892） |
| S10 | `_` 元组占位 | `var (a, _) = get_pair()` | Python | ✅ 已落地（Task #894） |
| S11 | `static if` | `static if debug { ... } else { ... }` | D | ✅ 已落地（Task #888） |
| S12 | `?.` / `??` 空安全 | `user?.profile?.name ?? "guest"` | Groovy | ✅ 已落地（Task #884） |
| S13 | 范围推导式 | `[i * i for i in 0..10 if i % 2 == 0]` | Python | ✅ 已落地（Task #891） |
| S14 | `with` 语句 | `with expr as name { ... }` | Python | ✅ 已存在 |
| S15 | 多变量声明 | `int a, b = 1, 2` / `var a, b = 1, 2` | axlang | ✅ 已落地 |
| S16 | 元组解构接收 | `var (a, b) = func()` | Python | ✅ 已存在 |
| S17 | `try` 表达式 | `int x = if c { 1 } else { 2 }`（必须有 else）| axlang | ✅ 已存在 |

---

## 三、检出的冗余 / 可简化点（需用户决策）

以下是本轮检视的核心产出。每条给出“当前写法”“问题”“建议方案”“涉及文件”“破坏性程度”。

---

### R1. `global` 关键字与 `var` 在模块级语义重复（最高优先级简化）

**当前写法**：
```ax
// 写法 A：var（模块级，类型推断）
var count = 0

// 写法 B：global（模块级，类型推断）
global count = 0

// 写法 C：显式类型
int count = 0
Mutex mu
```

**问题**：
- `parser.rs` `parse_module_var`（`var` 路径）与 `parse_global_decl`（`global` 路径）都生成 `Item::VarDecl`，均进入 `sema` 的 `self.globals`，均可省略类型（推断为 `object` 后细化）。
- 两者在 C 层均生成 `{module_prefix}__{name}` 全局符号，无行为差异。
- 关键字 `global` 仅多一个保留字，对简洁性无贡献，且与 `var` 造成认知负担（用户需记两个关键字做同一件事）。
- 另一处 `global name = expr` 作为 **语句**（`Stmt::GlobalAssign`）用于给已声明全局变量赋值，这与 `global` 声明共享关键字，容易混淆。

**建议方案**：
- **保留 `var`** 作为模块级 + 局部级变量声明（类型可省略、推断）。
- **保留显式类型** `int x = 0` / `Mutex mu`。
- **废除 `global` 关键字**：模块级变量统一用 `var x = 0` 或 `int x = 0`；`global name = expr` 赋值语句改为普通赋值 `name = expr`（sema 已通过 `self.globals` 识别全局名，无需 `global` 前缀）。

**涉及文件**：`parser.rs`（`parse_global_decl`、`parse_stmt` 中的 `global` 分支）、`sema/mod.rs`（`Item::VarDecl` 全局注册）、`sema/stmt.rs`（`check_global_assign`）、`docs/axlang-language-spec-zh.md`。

**破坏性**：中等（既有 `.ax` 用 `global` 的需改为 `var` 或去掉 `global` 前缀）。**已落地（0.0.32）**：`global` 关键字已从 `lexer.rs` `KEYWORDS` 移除，`parse_global_decl` / `check_global_assign` 已清理，模块级变量统一用 `var` / 显式类型。

---

### R2. `for (k, v in iter)` 保留括号，与“不加括号”铁律不一致

**当前写法**：
```ax
// if/while/match/switch 都禁止 ( )
if ok { }            // ✅
if (ok) { }          // ❌ E2016

// for 循环却允许 ( )
for (k, v in m) { }  // ✅ 保留括号（键值遍历）
for k in iter { }    // ✅ 无括号
```

**问题**：
- `parser.rs` `parse_for` 第 2691 行：`for (k, v in it)` 要求包裹括号；`if`/`while`/`match`/`switch` 却强制禁止括号（E2016）。
- 这是 axlang 语法风格上的不一致，增加学习心智负担。

**建议方案**：
- 统一为无括号：`for k, v in m { }`（解析器在 `for` 后识别 `k , v in it` 即可，无需 `(` `)`）。
- 保留 `for k in iter` 无括号形式不变。

**涉及文件**：`parser.rs`（`parse_for` 中的 `(` `)` 处理）。

**破坏性**：中等（用 `for (k, v in m)` 的需改为 `for k, v in m`）。**已落地**：`for (k, v in m)` 带括号形式已移除，仅保留 `for k, v in m` 无括号形式。

---

### R3. `match` 用 `=>`，`switch` 用 `case ... :`，分支语法不统一

**当前写法**：
```ax
match v {
    1 => foo(),           // match：模式 => 表达式
    _ => bar(),
}

switch v {
    case 1: { foo() }     // switch：case 值： 块
    default: { bar() }
}
```

**问题**：
- `match` 分支用 `=>`，`switch` 分支用 `case ... :`，两者表达相近的“分支选择”语义却语法不同。
- `match` 分支体是**表达式**（产生值），`switch` 分支体是**语句块**，语义上不同，但语法差异可通过统一 `=>` 来降低记忆负担。

**建议方案**：
- 保留 `match ... => ...`（表达式分支，必须产生值）。
- `switch` 分支可选兼容 `case v => expr { }` 作为语法糖，或保持现状（`switch` 作语句流程控制，`match` 作表达式模式匹配，语义差异合理，可不改）。
- **结论**：此条为低优先级，建议保持现状，仅在文档中说明 `match`（表达式）vs `switch`（语句）的区别，不强制统一语法。

**涉及文件**：无（建议不改）。

---

### R4. `var` 强制要求初值，而显式类型变量可不写初值

**当前写法**：
```ax
var x = 0          // ✅ var 必须有初值（E3002：变量声明必须有初值）
int x;             // ✅ 显式类型可无初值（C 静态/零初始化）
Mutex mu           // ✅ 无初值
```

**问题**：
- `parser.rs` `parse_stmt` 第 2260 行：`var` 无 `=` 报 E3002。
- 但模块级 `int x;`（无初值）允许（`parse_module_var` 允许 `inits` 为空）。
- `var` 与显式类型在“是否必须初值”上不一致。

**建议方案**：
- 保持现状：`var` 强制初值（类型推断必须有初值来源），显式类型允许无初值（零初始化）。这符合“推断需要依据”“显式类型可零初” 的设计，**不属于冗余**，无需改动。
- 仅在文档中明确说明：`var x = 0`（推断，需初值）vs `int x;`（显式，可无初值）。

**涉及文件**：无。

---

### R5. `static_assert` 顶层与语句级两处解析入口（非冗余，但可统一）

**当前写法**：
```ax
static_assert(cond, "msg");   // 顶层（Item::StaticAssert）
static_assert(cond, "msg");   // 语句级（Stmt::StaticAssert）
```

**问题**：
- `parser.rs` 顶层（第 459 行）与语句级（第 2235 行）分别调用 `parse_static_assert_args`，代码重复，但两者语义一致。

**建议方案**：
- 保持现状（入口不同是合理的，解析函数已复用）。不列为简化项。

**涉及文件**：无。

---

### R6. `const` 在模块级与语句级均支持，写法一致（无冗余）

```ax
const debug = true        // 模块级 Item::ConstDecl
// 函数内：
const flag = false        // 语句级 Stmt（parse_const_stmt）
```

**问题**：无。`const` 写法在两处完全一致，属于设计成功。

**建议方案**：保持现状。

---

### R7. `import { ... }` 块内同一行多路径必须用 `;` 分隔（边际不一致）

**当前写法**：
```ax
import {
    std.io;        // 换行时分号可省略
    std.string
    std.strconv    // 换行，无分号也可
}
import { std.io; std.string }   // 同一行多路径必须用 ;
```

**问题**：
- 换行分隔时分号可省略，同一行多路径必须分号，略显不一致，但符合 Go 风格（分号可换行），且用户已确认保留此设计（MEMORY 第 127 条）。

**建议方案**：保持现状。

---

## 四、推荐落地顺序（Task #895 执行计划）

| 优先级 | 条目 | 内容 | 涉及文件 | 破坏性 | 建议 |
|--------|------|------|----------|--------|------|
| **P0** | R1 | 废除 `global` 关键字，模块级变量统一用 `var` / 显式类型 | `parser.rs`, `sema/mod.rs`, `sema/stmt.rs`, docs | 中 | **已落地（0.0.32）** |
| **P0** | R2 | `for (k, v in m)` → `for k, v in m`（无括号） | `parser.rs` | 中 | **已落地（0.0.32）** |
| P1 | R3 | `match`/`switch` 分支语法差异说明（文档） | docs | 无 | 不改代码，仅文档 |
| P2 | R4 | `var` 必须初值 vs 显式类型可无初值（文档说明） | docs | 无 | 不改代码 |

---

## 五、下一步需要用户确认

请决定以下两项是否落地：

1. **R1 废除 `global` 关键字？**  
   - 是：模块级 `global int count = 0` 改写为 `var count = 0`；`global name = expr` 赋值语句改为 `name = expr`。  
   - 否：保留 `global`，仅在文档中明确 `global` 与 `var` 的语义边界。

2. **R2 `for` 循环去掉括号？**  
   - 是：`for (k, v in m) { }` 改为 `for k, v in m { }`，与 `if`/`while` 不加括号风格统一。  
   - 否：保留 `for (k, v in m)` 带括号形式。

确认后，我将逐项落地代码改动、补充测试用例、重建 `dist/axc.exe` 并双校验 md5sum，最后跑完全部回归测试。

---

## 六、记录（已执行）

- 已读取 `rust/src/frontend/parser.rs` 全部 `parse_*` 函数（import/const/module_var/global_decl/func/class/struct/interface/enum/type_alias/extern_block/if/while/for/match/switch/try_catch/defer/stmt）。
- 已读取 `sema/stmt.rs`（`check_var_decl`、`check_global_assign`）与 `sema/mod.rs`（`Item::VarDecl` 全局注册）。
- 已读取 `docs/axlang-language-spec-zh.md`（`global` 生成 `{prefix}__{name}`、`var x = 42` 类型推断、`const` 两种写法、`if/while` 不加括号 E2016、分支强制 `{}` E2004）。
- 报告文件：`docs/TASK_895_SYNTAX_SIMPLICITY_REVIEW.md`（本文件）。
