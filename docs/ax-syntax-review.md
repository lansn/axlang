# axlang 语法改进空间检视报告

**基于版本**：0.0.32（以 `rust/src/` 源码为准，HEAD = 7ec4c725，已双推）  
**检视范围**：关键字 / 条件循环 / 通道收发 / sizeof/alignof/offsetof / static_assert / 错误消息 / 类型系统 / 模块与导入 / 控制流一致性  
**检视依据**：`rust/src/frontend/lexer.rs`、`parser.rs`、`ast.rs`、`sema/stmt.rs`、`sema/mod.rs`、`sema/expr.rs`、`backend/codegen_fn.rs`、`backend/mod.rs`、`default_errors.json`；`docs/axlang-language-spec-zh.md`  
**结论**：P1-P5 旧建议已全部落地；新发现的 P1 `sizeof`/`alignof` 歧义（类型优先 + 变量降级：带括号 `sizeof(X)`/`alignof(X)` 优先按类型，X 非已定义类型但为变量时降级为表达式形式，运行时与 C 语义一致）、P3 `ChanRecv` 发送对等体、P3 `static_assert` 表达式形式、P4 错误消息中心化、轻微 P3 两种无限循环统一均已落地。本次重新检视 ax 语法，寻找剩余改进空间。

---

## 0. 旧建议落地状态（P1-P5，已全部完成）

| 编号 | 建议                                                         | 状态     | 落地摘要                                                                                              |
| -- | ---------------------------------------------------------- | ------ | ------------------------------------------------------------------------------------------------- |
| P1 | 将 `while` 写入规格书关键字表，调整 §3.4.1 表述                           | ✅ Done | `lexer.rs` KEYWORDS 共 43 个，含 `while`；spec §2.3 已加入；§3.4.1 改为 "`for cond {}` 与 `while cond {}` 等价" |
| P2 | 统一条件循环 AST，消除 `Stmt::For/Cond` 与 `Stmt::While/is_for` 双重表示 | ✅ Done | 废除 `ForKind::Cond`，移除 `Stmt::While.is_for`；`for {}` 死循环并入 `Stmt::While { cond: BoolLit(true) }`   |
| P3 | 移除 `Stmt::While.is_for` 字段                                 | ✅ Done | `ast.rs` `Stmt::While` 仅保留 `cond`、`body`                                                          |
| P4 | `--dump=ast` 保留 `for`/`while` 来源区分                         | ✅ Done | `dump_stmt` 输出 `WHILE(for) cond=...` / `WHILE(while) cond=...`                                    |
| P5 | 规格书 §3.4.1 重复段落清理                                          | ✅ Done | 删除重复的“遍历循环”“条件循环”段落，保留一份完整描述                                                                      |

**构建与验证**：`cargo build --release` 0 errors；`dist/axc.exe` 已部署；core/ext/sup 回归测试通过（失败项均为预存在，无新失败）；`git push github main` + `git push origin main:master` 双成功（commit `d2757092`）。

---

## 1. 现状概览

### 1.1 关键字 `while`（已落地）

`lexer.rs` `KEYWORDS` 已包含 `"while"`，共 43 个关键字，控制流组含 `if else for while in match switch case default return try catch finally throw defer import`。  
`parser.rs` `parse_stmt` 已分发 `for` → `parse_for` 与 `while` → `parse_while`。  
spec §2.3 已同步（43 个关键字，含 `while`）。

### 1.2 条件循环的三种源码写法 → 一套 AST（已落地）

| 源码写法                 | AST 节点                                      | 语义   |
| -------------------- | ------------------------------------------- | ---- |
| `for { }`（无条件）       | `Stmt::While { cond: BoolLit(true), body }` | 死循环  |
| `for cond { }`（条件）   | `Stmt::While { cond, body }`                | 条件循环 |
| `while cond { }`（条件） | `Stmt::While { cond, body }`                | 条件循环 |

三者均进入 `check_while` 与 `while_stmt` 统一处理，不再走 `Stmt::For` / `ForKind::Cond` 路径。

### 1.3 `Stmt::While.is_for` 已移除（已落地）

`ast.rs` `Stmt::While` 仅保留 `cond: EPtr`、`body: Block`。  
auto-counter（`for IDENT < expr`）已被 `E3062` 废除，`is_for` 无任何语义差异，已整体移除。

### 1.4 规格书与实现已对齐（已落地）

spec §2.3 关键字表含 `while`（43 个）；§3.4.1 表述为 `for cond {}` 与 `while cond {}` 等价；重复段落已清理。

---

## 2. 本次检视发现的新问题（按优先级）

### P1：`sizeof` / `alignof` 类型-变量歧义 ✅ Done

**现状**：`parse_alignof` / `parse_sizeof` (`parser.rs:3847-3907`) 原采用**类型优先**：先试探 `parse_type()`，若成功且紧跟 `)`，即按类型形式处理；只有类型解析失败才回滚为表达式形式。

**问题**：AST 注释（`ast.rs:619-633`）和规格书（§5.3.1）曾声称“C 语义：变量优先”——即 `sizeof(x)` / `alignof(x)` 若 `x` 既是类型名又是变量名，应按**变量**求大小/对齐。实际解析器按**类型**处理，与文档和 C 语义冲突。进一步的 sema 层“变量优先”消歧又会把同名变量误按变量处理，导致 `sizeof(int*)` 等合法类型形式解析失败。

**修复（类型优先 + 变量降级，已落地）**：

- `parser.rs`：`parse_alignof`/`parse_sizeof` 先试探 `parse_type()`，若成功且紧跟 `)`，即按类型形式处理；若类型形式不可解析，回滚为表达式形式。
- `sema/expr.rs`：对单段 `Named(x)`，若 x 是已定义类型（内建标量或用户类型），按类型求大小/对齐；若 x 不是已定义类型但为变量/全局/常量名，按表达式形式降级，取其类型；若既非类型也非变量，按类型 resolve（由既有规则报错）。
- `ast.rs`：`AlignOf` / `SizeOf` 注释已同步更新为“类型优先，变量降级”。
- 运行时行为与 C 语义一致：`sizeof(Type)` 按类型大小、`sizeof(variable)`（variable 非类型名）按变量类型大小；同名变量与类型时，带括号优先按类型。

**涉及文件**：`parser.rs:3847-3907`（`parse_alignof`、`parse_sizeof`）、`sema/expr.rs:527-574`（`SizeOf`/`AlignOf` 消歧）、`ast.rs:619-633`（`AlignOf` / `SizeOf` 注释）

---

### P3：`ChanRecv` 表达式形式只有接收，无发送对等体 ✅ Done

**现状**：`Expr::ChanRecv { chan }` (`ast.rs:619`) 支持 `<-ch` 作为表达式（如 `int x = <-ch;`），只处理**接收**。

**修复**：新增 `Expr::ChanSend { chan, value }` (`ast.rs:619-625`)，支持 `ch <- v` 作为表达式。

- `parser.rs`：在 `parse_chan_send` 中将 `ch <- v` 解析为 `Expr::ChanSend`（二元操作符 `<-`，优先级介于关系比较与按位或之间）；`<-ch` 前缀接收保持不变。
- `sema/expr.rs`：`ChanSend` 检查 `chan` 为 Channel 类型，`value` 强制转为 int，返回 `t_int()`。
- `codegen_expr.rs`：生成 `ax_channel_send(&ch, v)`。
- `codegen_fn.rs`：`expr_has_call` 处理 `ChanSend`。
- `backend/mod.rs`：match 分支添加 `ChanSend`。
- `ast.rs`：dump 输出 `SEND(chan, value)`。

**涉及文件**：`ast.rs`、`parser.rs`、`sema/expr.rs`、`codegen_expr.rs`、`codegen_fn.rs`、`backend/mod.rs`

---

### P3：`static_assert` 仅语句形式，无表达式形式 ✅ Done

**现状**：`static_assert(cond, "msg")` 只在 `parse_stmt` (`parser.rs:2345-2349`) 作为语句解析，生成 `Stmt::StaticAssert`。

**修复**：新增 `Expr::StaticAssert { cond, msg }` (`ast.rs`)，支持 `static_assert(...)` 作为表达式嵌套使用。

- `ast.rs`：新增 `Expr::StaticAssert { cond: EPtr, msg: Option<String> }`，dump 输出 `STATIC_ASSERT(cond, msg)`。
- `parser.rs`：在 `parse_unary` 中，当 `static_assert` 后跟 `(` 时，解析为 `Expr::StaticAssert`（复用 `parse_static_assert_args`）。
- `sema/expr.rs`：调用 `self.check_static_assert(cond, msg, &e.tok)`，返回 `t_int()`。
- `codegen_expr.rs`：生成 `1`（int，断言已在 sema 中检查）。
- `codegen_fn.rs`：`expr_has_call` 处理 `StaticAssert`。
- `backend/mod.rs`：match 分支添加 `StaticAssert`。

**涉及文件**：`ast.rs`、`parser.rs`、`sema/expr.rs`、`codegen_expr.rs`、`codegen_fn.rs`、`backend/mod.rs`

---

### P2：`static_assert` 条件中显式禁用 `sizeof`/`offsetof` ✅ Done

|                                                                                                                                          |                                                                                    |
| ---------------------------------------------------------------------------------------------------------------------------------------- | ---------------------------------------------------------------------------------- |
| **现状**：`check_static_assert` (`sema/mod.rs:3492-3502`) 在 `check_expr` / `eval_const` 之前，通过 \`matches!(\&cond.k, ast::Expr::SizeOf { .. } | ast::Expr::OffsetOf { .. })`显式检查条件表达式根节点，若命中直接报`E6018`并返回，不再依赖`eval_const\` 的内部行为。 |

**修复**：在 `sema/mod.rs` 的 `check_static_assert` 中增加显式拒绝，与 spec §5.3.1 对齐（“`sizeof` 与 `offsetof(Type, field)` … 不能作为 `static_assert` 条件”）。`alignof(T)` 由 Rust 端直接求对齐值，可参与折叠，故不在禁列内。

**涉及文件**：`sema/mod.rs:3492-3502`

---

### P4：错误/警告消息散落各处，无中心化 `diag_msg.rs` ✅ Done

**现状**：`diag_msg.rs` (`rust/src/diag_msg.rs`) 实际上已存在，提供多语言目录、模板展开、`{0}`/`{1}` 占位符，并被 `Sema::err`、`Parser::err`、`cli.rs` 等广泛调用。错误消息模板已通过 `rust/src/default_errors.json` 集中管理。

**修复**：

1. 确认 `diag_msg.rs` 已存在并正常工作（多语言 zh/en、外部 `messages.json` 覆盖、内嵌 `default_errors.json` 回退）。
2. 代码中使用的全部 173 个错误码已与 `default_errors.json` 核对，补全 8 个缺失条目：E2003、E2017、E2018、E2021、E2024、E3026、E3039、E6018。
3. `diag_msg::catalog_entries()` 可直接用于生成 `ERRORS.md`，实现审计与本地化中心化。

**涉及文件**：`rust/src/diag_msg.rs`、`rust/src/default_errors.json`

---

### P3（轻微）：两种无限循环写法产生不同 AST ✅ Done

**现状**：`for { }` 已统一为 `Stmt::While { cond: BoolLit(true) }`，但 `for ; ; { }`（CStyle，`init/cond/step` 皆为 `None`）仍生成 `Stmt::For { CStyle { … } }`。

**修复**：在 `parse_for` (`parser.rs:2917-2932` 中，`for ; ; { }`（`init.is_none() && cond.is_none() && step.is_none()`）生成 `Stmt::While { cond: BoolLit(true), body }`，与 `for { }` 完全一致。`Stmt::For` / `ForKind::CStyle` 保留，仅用于非空 CStyle 三段式 `for`。

**涉及文件**：`parser.rs`

---

## 3. 代码引用索引（当前源码）

| 位置                        | 内容                                                                                                                                |
| ------------------------- | --------------------------------------------------------------------------------------------------------------------------------- |
| `lexer.rs`                | `KEYWORDS`（43 个，含 `while`）；`PRESET_LITERALS = ["true", "false", "null"]`；`PRESET_BUILTIN_FNS = ["sizeof", "alignof", "offsetof"]` |
| `parser.rs:2214-2221`     | `parse_stmt` 分发 `for` → `parse_for`，`while` → `parse_while`                                                                       |
| `parser.rs:2842-2864`     | `parse_while`，生成 `Stmt::While { cond, body }`，`(` 报 `E2016`                                                                       |
| `parser.rs:2866-2885`     | `parse_for`：`for { }` → `Stmt::While { cond: BoolLit(true) }`                                                                     |
| `parser.rs:2887-2917`     | 三段式 `for`；`for ; ; { }` 生成 `Stmt::For { CStyle { … } }`                                                                           |
| `parser.rs:2938-3004`     | `for cond { }` → `Stmt::While { cond, body }`；`for IDENT < expr` 报 `E3062`                                                        |
| `parser.rs:3677-3682`     | `<-ch` 解析为 `Expr::ChanRecv { chan }`（仅接收）                                                                                         |
| `parser.rs:3757-3781`     | `parse_alignof`：表达式优先双形式（方案 A）                                                                                                    |
| `parser.rs:3783-3807`     | `parse_sizeof`：表达式优先双形式（方案 A）                                                                                                     |
| `parser.rs:3775-3788`     | `parse_offsetof`：固定 `(类型, 字段名)` 两位置实参                                                                                             |
| `parser.rs:2345-2349`     | `static_assert` 作为语句解析，生成 `Stmt::StaticAssert`                                                                                    |
| `parser.rs:839-870`       | `parse_static_assert_args`：`static_assert(cond[, "msg"])`                                                                         |
| `ast.rs:311-321`          | `Stmt::For` / `Stmt::While { cond, body }` 定义（`is_for` 已移除）                                                                       |
| `ast.rs:462-505`          | `ForKind` 枚举：Range / Iter / Kv / CStyle（`Cond` 已移除）                                                                               |
| `ast.rs:602-619`          | `AlignOf` / `SizeOf` / `OffsetOf` / `ChanRecv` 表达式定义                                                                              |
| `ast.rs:996-1015`         | `dump_stmt`：`FOR …` / `WHILE(for)/WHILE(while) cond=…`                                                                            |
| `sema/stmt.rs:824-835`    | `check_while`：统一处理全部 `Stmt::While`                                                                                                |
| `sema/stmt.rs:862-908`    | `check_chanop`：`<-` 通道收发语义检查                                                                                                      |
| `sema/stmt.rs:1595-1817`  | `check_for`：Range / CStyle / Iter / Kv 四种                                                                                         |
| `sema/mod.rs:3491-3521`   | `check_static_assert`：`eval_const` 校验，无 `sizeof`/`offsetof` 显式禁用                                                                  |
| `codegen_fn.rs:3536-3584` | `while_stmt`：`while (1) { … }` 结构，条件帧独立展开                                                                                         |
| `codegen_fn.rs:3264-3534` | `for_stmt`：Range / CStyle / Iter / Kv 四种代码生成                                                                                      |

---

## 4. 下一步建议

（所有已识别问题均已落地：P1 sizeof/alignof 歧义（类型优先 + 变量降级）、P2 static_assert sizeof/offsetof 禁用、P3 ChanRecv 发送对等体、P3 static_assert 表达式形式、P4 错误消息中心化、轻微 P3 两种无限循环统一。当前无待处理事项。）

**后续可考虑**：无。

---


## 5. 本次重新检视：语法繁琐 / 啰嗦点（基于 rust/src/frontend/ast.rs + parser.rs 源码）

**检视角度**：不再查文档与源码的出入差错，而是从语法本身找“写得啰嗦、选得多、认知负担高”的地方，对标 C / Go / Rust / Swift / Kotlin / Zig / Python。

|  |  |
| --- | --- |
**总体结论**：ax 已覆盖主流语言的核心特性（泛型、单继承、`go` 协程、通道、`select`、`defer(ok|fail)`、`try/catch/finally`、`match`/`switch`、区间循环、C 风格 `for`、宏、`@asm` 内联汇编），剩余改进空间主要在**写法冗余与语义重复**，而非功能缺失。

下表均为“待决策”，需用户确认具体落地哪一项，再改代码、跑回归、双推。

| 编号 | 繁琐点 | 现状（源码位置） | 对主流语言的对比 | 简化建议 | 优先级 |
|---|---|---|---|---|---|
| T-1 | 变量声明四种写法并存 | `var x = 1`（推断，必须初值）/ `int x = 1`（显式类型）/ `x := 1`（短变量，仅语句级）/ `const x = 1`（常量）；`Stmt::VarDecl` 的 `is_var`/`explicit_ty`（ast.rs:265-275），parser.rs parse_stmt 三条分支（2227-2340） | Go 仅 `var`/`:=`；Rust 仅 `let`/`let mut`/`const`；Swift 仅 `var`/`let` | `var` 与 `:=` 合并：`var x = 1` 已可推断，`:=` 作为语法糖保留或砍掉；或统一为 `let`/`var` + `const` | P2 |
| T-2 | 条件循环两个关键字完全等价 | `for cond { }` 与 `while cond { }` 并入同一 `Stmt::While { cond, body }`（ast.rs:308-311；parser.rs parse_for 2814-2824，parse_while 2596-2608） | Go 只用 `for` 一种关键字覆盖全部循环；Rust `loop`/`while`/`for` 三种各有区别 | 砍掉 `for cond { }`，统一用 `while cond { }`；或砍掉 `while`，统一用 `for`（Go 风格，源码层面一个关键字覆盖死循环/条件循环） | P2 |
| T-3 | match 臂体只能是单表达式 | `match expr { pat => expr }`，parser.rs parse_match 2945 用 `parse_expr` 解析臂体，无法直接写多语句块 | Rust/Swift/Kotlin 的 `match`/`switch` 臂体均为块 `{ ... }` | match 臂体允许块 `{ ... }`（与 switch 臂体统一），或引入块表达式 | P1 |
| T-4 | switch 与 match 分工重叠 | switch：值/类型 switch，块臂体，fallthrough；match：模式匹配，单表达式臂体；两者都做条件分支 | 各语言通常只有一种分支语句（Rust match，Go switch，Swift switch） | 明确分工：match = 代数数据类型/模式匹配（表达式臂体）；switch = 整数/enum 值分派（块臂体，fallthrough）；或逐步统一 | P3 |
| T-5 | 通道收发三种写法 | 语句 `ch <- v` / `v <- ch`（Stmt::ChanOp，parser.rs 2443-2454）；表达式 `<-ch`（Expr::ChanRecv，ast.rs:584）；表达式 `ch <- v`（Expr::ChanSend，ast.rs:585-588） | Go：`<-ch` 接收、`ch <- v` 发送，既可作语句也可作表达式 | 统一为“表达式即语句”两种形式（与 Go 对齐）：表达式形式可直接当语句用，去掉 Stmt::ChanOp 的单独分支 | P2 |
| T-6 | sizeof/alignof 双形式消歧复杂 | `sizeof(T)` 类型形式 vs `sizeof(x)` 表达式形式，类型优先 + 变量降级，parser+sema 双层消歧（ast.rs:571-577） | C 也是双形式，但 C 类型语法与表达式语法天然可区分，ax 这种类型可作表达式前缀的语言里容易歧义 | 保留双形式（C 兼容），规格书明确消歧优先级；或增加 `sizeof(typeof(x))` 显式表达式形式减少歧义 | P3 |
| T-7 | 引用参数两种写法并存 | `ref` 与 `&mut` / `&const` 并存（parser.rs parse_params 1092-1118，注释称 `&` 为旧写法） | Rust 仅 `&mut`/`&const`，无 `ref` 关键字 | 废除 `&mut`/`&const` 旧写法，统一 `ref mut` / `ref const` | P3 |
| T-8 | 属性两种语法并存 | `@os` / `@packed` 等用 `@attr(args)`；`#[cfg(...)]` 用 `#[ ]`（parser.rs parse_top_item 348-467） | Rust 只用 `#[...]` | 统一为 `#[...]`，或统一为 `@...` | P3 |
| T-9 | 元组声明须强制括号 | `var (a, b) = f()`（Stmt::VarTuple，parser.rs 2229-2239），括号强制 | Python `a, b = f()` 无括号；ax 已有 `var a,b=1,2` 多变量声明 | 允许 `var a, b = f()` 无括号形式，与多变量声明合并 | P3 |
| T-10 | return 不能直接接 throw | `return throw ...` 禁止（parser.rs 2137-2141，E2015） | Swift/Kotlin 支持将 throw 表达式化后直接 return | 放宽允许 `return throw expr` | P3 |
| T-11 | defer 三种作用域 | `defer` / `defer(ok)` / `defer(fail)`（ast.rs ScopeKind Exit/Success/Failure；parser.rs 2158-2204） | Go 仅 `defer`；Zig `defer` / `errdefer` 两种 | 精简为 `defer` + `errdefer`（Zig 风格），或保留三种（语义各异，实际有用） | P3 |
| T-12 | 导入两种形式 | 单行 `import std.io` / 块 `import { std.io; std.string }`（parser.rs 702-780） | Go 块导入；Rust 单行 `use` | 保留两种，各有场景，无需改动 | — |
| T-13 | static_assert 三处定义 | Item::StaticAssert（顶层）/ Stmt::StaticAssert（语句）/ Expr::StaticAssert（表达式） | 各语言一般只有一种断言位置 | 保留，三处各有用途，语法一致 | — |

**暂不建议改动（非繁琐，设计选择）**：
- `if`/`while` 强制花括号（与 Go/Rust 一致，消除悬空 else）。
- `for i in 0..n.step(2)` 链式步长（语法糖，可保留）。
- `Base::member` 作用域解析（替代 super，C++ 风格，清晰）。
- `go f()` 裸函数名自动补括号（单向语法糖，无歧义）。

**落地流程**（用户选定 T 项后执行）：按项修改 parser.rs/ast.rs，必要时改 sema + codegen，同步更新 docs/axlang-language-spec-zh.md 相关章节，跑 `tests/verify_tests.sh dist/axc.exe <层>` 与 `tests/run_all_tests.ps1 -ExecutionPolicy Bypass` 回归，`cargo build --release` 部署 `dist/axc.exe`，按文件名逐个 `git add` → commit → `git push github main` + `git push origin main:master` 双推，最后追加工作日志。

请从 T-1…T-13 中选定要落地的项（可多选），或告诉我调整后的优先级，我再着手改代码。
