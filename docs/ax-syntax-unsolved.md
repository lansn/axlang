# axlang 语法繁琐点 — 未解决待办清单

**用途**：从 axlang 源码角度（`rust/src/frontend/ast.rs`、`rust/src/frontend/parser.rs` 等）找出语法中“繁琐啰嗦”的地方，对标主流语言，逐个落地简化。  
**基准版本**：0.0.32（HEAD = 4be4a2ac）  
**规则**：已落地的 P1-P5 不再出现；本清单仅列**尚未解决**的项，每项可独立解决、独立验证、独立提交。已解决的项保留在清单末尾作为历史记录，标记 `（已解决）`。  
**落地流程**（每项统一）：改 `parser.rs`/`ast.rs` → 必要时改 `sema` + `codegen` → 同步 `docs/axlang-language-spec-zh.md` → 跑 `tests/verify_tests.sh dist/axc.exe <层>` 与 `tests/run_all_tests.ps1 -ExecutionPolicy Bypass` → `cargo build --release` 部署 `dist/axc.exe` → 按文件名逐个 `git add` → commit → `git push github main` + `git push origin main:master` → 追加工作日志。

---

## T-3 match 分支语法（P1，已落地）

### 现状（已统一）
`match` 已取代 `switch` 作为条件分支关键字：
- `match v { 1 => { ... } 2 => { ... } _ => { ... } }`：值分支，`_` 为通配符/兜底（原 `default`）
- `match v { 1, 2 => { ... } }`：多值分支（原 `case 1, 2:`）
- `match { cond => { ... } _ => { ... } }`：无表达式 match（if 链）
- `match obj { Type bind => { ... } }`：类型 match（原 `case Type bind:`）
- `:` 改为 `=>` 分隔模式与臂体

### 问题（已解决）
原 `switch`/`case`/`default` 三关键字语法与主流 `match` 语言（Rust/Swift/Kotlin）不一致，现已统一为 `match` + `=>` + `_`。

### 落地进度

**第 1 步：match 表达式形式 —— 已完成**
- `match` 可作为表达式使用：`var x = match v { 1 => { 10 } 2 => { 20 } _ => { 0 } }`
- 每个臂体块的最后一条表达式作为该分支的值；整个 match 产生一个值
- 各分支返回值类型必须一致，否则报 E4042
- 臂体块必须非空且以单一表达式结尾，否则报 E4043
- 语句形式 `match v { ... }` 保持不变（void 类型）
- 涉及文件：
  - `ast.rs`：`Expr::Switch(Box<SwitchNode>)` 变体 + dump（输出 `MATCH`/`MATCH-EXPR`）
  - `lexer.rs`：关键字 `switch`→`match`，移除 `case`/`default`
  - `parser.rs`：`parse_primary` 识别 `match` 关键字；`parse_match` 解析 `v => { body }`、`_ => { body }`
  - `sema/member.rs`：`check_switch` 新增 `is_expr` 参数，表达式上下文推断返回类型
  - `sema/expr.rs`：`check_expr_inner` 处理 `Expr::Switch`
  - `codegen_expr.rs`：`_gen` 处理 `Expr::Switch`；`switch_stmt` 新增 `want`/`out_var` 参数
  - `codegen_fn.rs`：`gen_value_stmt` 处理 `Stmt::Switch`
  - `expand.rs`：`expr`/`walk_children` 处理 `Expr::Switch`，新增 `walk_switch_node`
  - `backend/mod.rs`：`kind_name` 新增 `Switch` 分支
- 验收：`tests/core/run/switch_expr_test.ax` 通过，输出 `x=20, y=100, z=30`

**第 2 步：match 臂体允许块（多语句） —— 已完成（随第 1 步一并落地）**
- `match` 臂体块即 `{ stmt... }`，块内可写多条语句
- 表达式上下文时，块须以单一表达式结尾（E4043）

**第 3 步：基于 enum 的穷尽性检查 —— 已完成**
- 当 `scrutinee` 是 enum 类型时，sema 检查所有变体是否被 `=>` 分支覆盖
- `Color.Red =>` 形式的 enum 变体分支被语义检查并记录已覆盖变体
- 若无 `_` 且缺少变体，报 E4046：`enum `match` 缺少对变体 `{0}.{1}` 的分支（缺少 `_` 兜底）`
- 有 `_` 时视为穷尽，不再检查缺少变体
- 重复变体报 E6006（不可达）
- 后端 `switch_stmt` if 链路径支持 `Pat::Enum`，生成 `sv == <判别值>` 比较
- 涉及文件：
  - `rust/src/sema/member.rs`：`check_switch` 新增 `Pat::Enum` 处理 + enum 穷尽性检查（E4046）
  - `rust/src/backend/codegen_expr.rs`：`switch_stmt` if 链路径处理 `Pat::Enum`，生成 enum 判别值比较
- 验收：
  - `tests/core/run/switch_enum.ax` 通过，输出 `green\ndefault2\ndefault-only\ndone`
  - `tests/core/run/sema_switch_missing_default.ax` 报 E4046（负用例，EXPECT 已更新）
  - `tests/core/run/switch_expr_test.ax` 回归通过（输出 `x=20, y=100, z=30`）
  - `cargo build --release` 部署 `dist/axc.exe`，回归测试无新失败

**第 4 步：结构体/元组解构模式 —— 已解决**
- 已落地 `Pat::Struct` / `Pat::Tuple`，支持 `Point { x: 0, y: 0 }`、`(0, 0)` 等解构模式
- 语法：`match p { Point { x: 0, y: 0 } => { ... } (a, b) => { ... } }`，字段可简写为 `x`（等价 `x: x`），`_` 为通配符
- 落地文件：
  - `rust/src/frontend/ast.rs`：`Pat` 枚举新增 `Pat::Struct` / `Pat::Tuple` + `dump_pat` 序列化
  - `rust/src/frontend/parser.rs`：`parse_single_pattern` 支持 `(p1, p2, ...)` 和 `Type { f: p }`；`parse_match` 值分支优先调用 `parse_single_pattern`
  - `rust/src/sema/member.rs`：`check_pattern` 新增 Struct/Tuple 语义检查；`check_switch` 支持 `Named`/`Tuple` scrutinee；修复 borrow 冲突与重复字面量误判
  - `rust/src/backend/codegen_expr.rs`：if-chain 路径生成解构模式 C 代码，新增 `pat_cond_at` / `pat_cond_at_idx` / `emit_struct_field_binds` / `emit_tuple_elem_binds`
  - `rust/src/frontend/expand.rs`：`pat()` gensym 新增 Struct/Tuple 递归处理
- 测试：`tests/core/run/struct_tuple_pattern.ax` + `struct_tuple_pattern.out`（输出与基线完全一致）
- 提交：`5fab2fc1`（`git push github main` 已推送）

---

## T-4 match 与 select 分工（P3，已基本统一）

### 现状（已统一）
`match` 是唯一的条件分支语句（值/类型/枚举/穷尽性）。`select` 保留 `case`/`default` 用于通道多路复用，两者语义边界清晰。

### 已完成
- `switch` 关键字已移除，统一为 `match`
- `case` 关键字已从 match 分支移除（仅保留在 `select` 中）
- `default` 改为 `_`（match 中），`select` 中保留 `default`


---

## T-1 变量声明四种写法并存（P2）—— 已解决（方案 A）

### 现状（已统一）
`var x = 1`（推断，必须初值） / `int x = 1`（C 风格显式类型） / `const x = 1`（常量）三种并存。`:=` 短变量声明已彻底废除。`Stmt::VarDecl` 的 `is_var`/`explicit_ty` 字段（`ast.rs` 约 265-275 行），`parser.rs` `parse_stmt` 中 `var`、显式类型、const 三条分支（`:=` 分支已移除）。

### 问题（已解决）
Go 仅 `var`/`:=`；Rust 仅 `let`/`let mut`/`const`；Swift 仅 `var`/`let`。ax 四种写法认知负担高，且 `var` 与 `:=` 功能高度重复。现按方案 A，`:=` 已彻底移除。

### 方案
方案 A（已落地）：砍掉 `:=`，统一用 `var x = 1`（推断）+` int x = 1`（C 风格显式类型）+` const x = 1`（常量）。

### 落地进度
- `rust/src/frontend/parser.rs` `parse_stmt`：移除 `:=` 短变量声明分支；`IDENT` 开头的 `name := init` 现统一按表达式路径处理（会报 `E4001` 显式类型声明已废除，或按普通赋值表达式处理）
- `rust/src/frontend/parser.rs` `parse_for_init`：`for` 三段式 init 支持 `for var i = 0;`（类型推断）、`for int i = 0;`（C 风格显式类型，含 `int[]`/`int*`/`int[][]`/`map<K,V>` 等复合类型）、`for i = 0;`（i 外层已声明）、或空 init；不再支持废除的 `for i := 0;`
- `rust/src/frontend/parser.rs` `parse_top_item`：模块级 C 风格显式类型变量声明支持 `int g = 10`、`string[] names = []`、`int* p = &a`、`map<int,string> mp = {1: "a"}` 等，通过试探性 `parse_type()` + `mark()`/`reset()` 回溯解析，匹配后生成 `Item::VarDecl`（真正的全局变量），否则回退为顶层语句（隐式 main 内局部变量）
- `rust/src/frontend/parser.rs` `parse_module_var`：保留 `var name [: type] = init` 写法，无变更
- `rust/src/frontend/ast.rs` `Stmt::VarDecl` / `Stmt::Const` / `Item::VarDecl`：保留现有结构，无变更
- `rust/src/sema/` `check_var_decl` / `check_local_const`：无变更
- `rust/src/backend/codegen_fn.rs` 变量声明代码生成：无变更
- `docs/axlang-language-spec-zh.md` / `docs/axlang-language-spec.md` §3.2.1：移除 `:=` 相关说明，改为 `var name = init` / `Type name = init`
- `docs/axlang-language-spec-zh.md` / `docs/axlang-language-spec.md` §3.2.9：补充模块级 C 风格显式类型声明说明（`int* p = &a`、`map<K,V> mp = {1:"a"}` 等）
- `docs/axlang-language-spec-zh.md` §3.4.1：`for` 三段式 init 示例同步更新，包含 `for var i = 0;` 和 `for int i = 0;`

### 验收
- `cargo build` 通过
- `x := 1` 不再被识别为变量声明，改为表达式/赋值处理
- `var x = 1`、`int x = 1`、`const x = 1` 正常编译
- `for var i = 0; i < 5; i++ { }` 正常工作；`for int i = 0; i < 5; i++ { }` 正常工作；`for i := 0; ...` 不再被识别
- 模块级 `int g = 10;`、`string[] names = [];`、`int* p = &a;` 等 C 风格显式类型声明正常编译为全局变量（`Item::VarDecl`）
- 回归测试无新失败
- `docs/axlang-language-spec-zh.md` §3.2.1、§3.2.9、§3.4.1 已同步更新

---

## T-2 条件循环关键字统一（P2）—— 已解决（方案 A）

### 现状（已统一）
axlang 只保留 `for` 一个循环关键字，覆盖所有循环形式：
- `for cond { }`：条件循环，等价于其他语言的 `while cond { }`
- `for v in iter { }`：单变量遍历
- `for k, v in iter { }`：键值遍历
- `for init; cond; step { }`：三段式 C 风格循环
- `for { }`：死循环

`while` / `loop` / `until` / `repeat` / `do` 等多余循环关键字均未提供。

### 问题（已解决）
`while` 此前处于"悬空"状态：在 `parser.rs` `expect_ident` 的保留字列表里（不能作为变量名），但 lexer 里不是关键字，没有 `parse_while`，无法写 `while cond { }`。这不是干净的语法设计。

### 落地进度
- `rust/src/frontend/parser.rs`：`expect_ident` 的 `KEYWORDS` 常量中移除了 "`while`"，`while` 现可作为普通标识符使用
- 所有测试文件均已使用 `for` 表达循环，无 `while` 关键字实际使用（仅在注释中作为概念提及）

### 验收
- `var while = 42` 可正常编译并运行（`while` 作为普通变量名）
- `for cond { }` 条件循环正常工作（`tests/ext/run/for_while_cond_test.ax`、`for_cond_regression_test.ax` 通过）
- 回归测试无新失败

---


## T-5 通道收发三种写法（P2） —— 已完成

### 现状（已统一）
已移除 `Stmt::ChanOp`。通道收发仅保留“表达式即语句”两种形式（与 Go 对齐）：
- `<-ch`：`Expr::ChanRecv`，可独立成句（`<-ch;`）或作为表达式（`x = <-ch;`）
- `ch <- v`：`Expr::ChanSend`，可独立成句（`ch <- v;`）或作为表达式

`select` 的 `case lhs <- rhs:` 保持不变，`SelectCase.lhs/rhs` 仍为独立表达式，方向由 sema 按操作数类型判断。

### 变更文件
- `rust/src/frontend/ast.rs`：移除 `Stmt::ChanOp` 变体及其 dump 分支
- `rust/src/frontend/parser.rs`：`parse_stmt` 移除 `lhs <- rhs` → `Stmt::ChanOp` 分支；`parse_block_inner` 移除 `Type v <- ch` 声明+接收合并语法（现写为 `int v; v = <-ch;`）
- `rust/src/sema/stmt.rs`：移除 `check_chanop` 函数及 `check_stmt` 中的 `Stmt::ChanOp` 分发
- `rust/src/backend/codegen_fn.rs`：移除 `chanop_stmt` 函数、`gen_stmt` 中的 `Stmt::ChanOp` 分支、`expr_has_call` 中的 ChanOp match
- `rust/src/frontend/expand.rs`：移除 3 处 `Stmt::ChanOp` 分支
- `tests/core/run/go_chan_test.ax`、`go_ctx_test.ax`、`go_ctx_bare_test.ax`：`int v <- ch` 迁移为 `int v; v = <-ch;`

### 验收
`select_test.ax` 通过，验证 `ch <- v` 发送、`v = <-ch` 接收、`case ... <- ...` select 分支均正确工作。

---

## T-4 switch 与 match 分工重叠（P3）—— 已解决

### 现状（已统一）
`switch`/`case`/`default` 关键字已从 lexer 中移除，`match` 统一为条件分支关键字。AST 节点命名仍为 `SwitchNode`/`Switch` 属遗留命名，不影响语法。

### 问题（已解决）
原 `switch` 与 `match` 两者并存，边界模糊。现 `switch` 关键字已彻底移除，`match` 覆盖所有条件分支场景（值/类型/枚举/穷尽性/结构体元组解构），语义边界清晰。

### 落地进度
- `rust/src/frontend/lexer.rs`：移除 `switch`/`case`/`default` 关键字
- `rust/src/frontend/parser.rs`：`parse_match` 统一处理所有分支，无 `parse_switch` 分支
- `rust/src/sema/member.rs`：`check_switch` 统一处理 match 语义检查
- `rust/src/backend/codegen_expr.rs`：`switch_stmt` 统一生成 match 代码

### 验收
- `switch`/`case`/`default` 无法作为关键字使用（lexer 不再识别）
- 所有 match 相关测试通过（`switch_expr_test.ax`、`switch_enum.ax`、`struct_tuple_pattern.ax` 等）
- 回归测试无新失败

---

## T-7 引用参数两种写法并存（P3）—— 已解决

### 现状（已统一）
函数参数层面仅保留 `ref mut` / `ref const`，`&mut`/`&const` 作为参数修饰符已移除（表达式层面的 `&x` 取地址另议，不冲突）。

### 问题（已解决）
原 `ref` 与 `&mut`/`&const` 并存，两种写法功能重复。现统一为 `ref mut` / `ref const`，与 ax 现有 `ref` 关键字体系一致。

### 落地进度
- `rust/src/frontend/parser.rs` `parse_params`：仅识别 `ref` 关键字作为参数 borrow 修饰符（`ref mut` / `ref const` / `ref`），不再识别 `&mut`/`&const`
- `rust/src/frontend/lexer.rs`：`&` 仅作为运算符（取地址/按位与），非关键字，不参与参数修饰符解析
- `rust/src/frontend/ast.rs` `Param.borrow`：保留 `None` | `"mut"` | `"const"`

### 验收
- `fn foo(ref mut x: int)` / `fn foo(ref const x: int)` 可正常编译
- `fn foo(&mut x: int)` 等旧写法不再被识别为参数修饰符
- 回归测试无新失败

---

## T-8 属性两种语法并存（P3）—— 已解决

### 现状（已统一）
属性语法统一为 `@attr(args)`，`#[cfg]` 已被 `@cfg` 取代，无 `#[...]` 解析。

### 问题（已解决）
原 `@os`/`@packed` 等用 `@attr(args)`，`#[cfg(...)]` 用 `#[ ]`，两种属性语法并存。现统一为 `@attr(args)`。

### 落地进度
- `rust/src/frontend/parser.rs` `parse_top_item`：仅识别 `ATTR` token（`@attr(args)` 形式），不再解析 `#[...]` 语法
- `@cfg(freestanding)` 等条件编译属性已迁移为 `@attr(args)` 形式

### 验收
- `@volatile`、`@threadLocal`、`@arena`、`@os`、`@packed`、`@cfg` 等属性均可用 `@attr(args)` 形式表达
- `#[...]` 语法不再被识别
- 回归测试无新失败

---

## T-9 元组声明须强制括号（P3）—— 已解决

### 现状（已统一）
`var a, b = f()` 无括号形式已支持，`Stmt::VarTuple` 由无括号语法触发；已砍掉 `var (a, b) = f()` 的强制括号路径。

### 落地进度
- `parser.rs` `parse_stmt` 中 `var` 分支：当 `names.len() > 1` 且 `inits.len() == 1` 时，作为元组解构 `var a, b = f()`，构造 `Stmt::VarTuple { names, init }`；无需强制括号
- `ast.rs`：保留 `Stmt::VarTuple { names, init }` 变体 + dump

验收：
- `var a, b = f()` 可编译并正确解构；回归测试无新失败。

---

## T-10 return 不能直接接 throw（P3）—— 已解决

### 现状（已统一）
`return throw expr` 已放宽允许：`throw` 被表达式化为 `Expr::Never` 类型，可直接用于 `return` 位置，与 Swift/Kotlin 一致。

### 落地进度
**任务 #201 已完成**
- `return throw error.Invalid("msg")` —— 显式错误变体，调用方 try/catch 捕获
- `return throw "auto fail"` —— 自动包装为 error.Invalid，调用方 try/catch 捕获
- 正常 `return ok(v)` 不受影响（无回归）

涉及文件：
- `rust/src/frontend/ast.rs`：新增 `Expr::Throw { variant: String, msg: EPtr }` 变体 + dump（输出 `THROW error.{}({})`）
- `rust/src/frontend/parser.rs`：`return` 分支识别 `throw`，解析 `error.Variant("msg")` 或裸字符串，构造 `Expr::Throw`，包裹为 `Stmt::Return { value: Some(Box::new(throw_node)) }`；移除了原 E2001/G-15 拒绝块
- `rust/src/sema/stmt.rs`：`check_throw` 提取 `check_throw_semantics` 共享逻辑（nothrow 检查、auto_wrap E6010、变体验证 E3027、消息字符串检查 E4001），`Expr::Throw` 类型槽设为 `t_never()`
- `rust/src/sema/expr.rs`：`check_expr_inner` 新增 `Expr::Throw` 处理，返回 `t_never()`
- `rust/src/backend/codegen_expr.rs`：新增 `throw_expr()` 生成 C 块（ax_err 创建、goto catch 目标或 `return r_` 结果失败），`try` 块内调用 `emit_defers_from(depth)`，返回 dummy `"0"`
- `rust/src/backend/codegen_fn.rs`：`return_stmt` 中 `Expr::Throw` 特例——跳过 saved-temp 路径，只运行 finally/defers（try_stack 为空时），然后 `throw_expr`，提前返回；`expr_has_call` 新增 `Expr::Throw { .. } => false`
- `rust/src/backend/mod.rs`：`kind_name` 新增 `Throw` 分支

验收：
- `tests/core/run/return_throw.ax` + `return_throw.out`：通过，输出 `caught explicit: bad input / caught auto: auto wrap fail / ok_value passed / return_throw_ok`
- `cargo check` 通过，仅有预先存在的 warning
- `dist/axc.exe` release 二进制已构建（未单独 commit）

---

## T-11 defer 三种作用域（P3）—— 已解决（方案 B）

### 现状（已统一）
精简为单一 `defer f()` 写法，与 Go 保持最大语法一致。移除了 `ScopeKind` 枚举（Exit/Success/Failure），`Stmt::Defer` 仅保留 `call` 字段。`defer(ok)` / `defer(fail)` 语法已移除。

### 问题（已解决）
Go 仅 `defer`；Zig `defer` / `errdefer` 两种。ax 原三种作用域语义各异，对初学者选项较多，略显繁琐。现精简为单一 `defer`。

### 落地进度
- `ast.rs`：移除 `ScopeKind` 枚举；`Stmt::Defer { scope, call }` 改为 `Stmt::Defer { call }`；`dump_stmt` 同步更新
- `parser.rs`：移除 `defer(ok)` / `defer(fail)` 括号参数解析，只保留 `defer call`；移除 E2016 关于 `defer(...)` 的检查
- `sema/stmt.rs`：`check_defer` 匹配 `Stmt::Defer { call }`，不再匹配 `scope`
- `backend/codegen_fn.rs`：`DeferAction::Call` 去掉 `scope` 字段；`emit_defer_call_with_scope` 退化为 `emit_defer_call`，只生成 `(void)(call);`；`stmt_needs_ax_scope_ok` / `stmt_has_scope_defer` 中 Defer 分支返回 `false`
- `sema/expr.rs`：`ax_scope_ok` 注册为内置布尔标志，可在 ax 源码中读取
- `tests/core/run/defer_simple.ax` / `defer_scope_exit.ax`：无需改动（本就是无条件 defer）
- `tests/core/run/defer_scope_success.ax` / `defer_scope_failure.ax` / `defer_scope_recursive.ax`：重写为 `defer` + 包装函数内部 `if (ax_scope_ok)` / `if (!ax_scope_ok)`
- `tests/parse/DeferArg-neg-1.ax` / `DeferScope-neg-1.ax`：重写为测试 E2013（defer 后必须是调用）
- `docs/axlang-language-spec-zh.md` / `docs/axlang-language-spec.md` §3.4.3：移除 `defer(ok)` / `defer(fail)` 说明，改为说明 `ax_scope_ok` 用法

### 验收
- `cargo build` 通过
- `axc check`：defer_simple / defer_scope_exit / defer_scope_success / defer_scope_failure / defer_scope_recursive 退出码 0
- `axc check`：DeferArg-neg / DeferScope-neg 报 E2013
- 无 `.ax` 文件残留 `defer(ok)` / `defer(fail)` 写法

---

## 建议优先落地顺序

已解决（供参考，不再重复落地）：
- **T-1** 变量声明合并（P2）—— 方案 A 已落地，`:=` 已彻底废除，统一用 `var x = 1` / `int x = 1` / `const x = 1`
- **T-2** 条件循环关键字统一（P2）—— 只保留 `for` 一个循环关键字，`while` 移出保留字列表，可作普通标识符
- **T-3** match 分支语法（P1）—— 全四步已落地（表达式形式、臂体块、enum 穷尽性检查、结构体/元组解构模式）
- **T-4** match 与 select 分工（P3）—— `match` 唯一条件分支，`select` 保留通道多路复用
- **T-4** switch 与 match 分工重叠（P3）—— `switch`/`case`/`default` 关键字已从 `match` 中移除，`match` 统一为条件分支关键字；AST 节点命名仍为 `SwitchNode`/`Switch` 属遗留命名，不影响语法
- **T-7** 引用参数两种写法并存（P3）—— 函数参数层面仅保留 `ref mut` / `ref const`，`&mut`/`&const` 作为参数修饰符已移除（表达式层面的 `&x` 取地址另议，不冲突）
- **T-8** 属性两种语法并存（P3）—— 属性语法统一为 `@attr(args)`，`#[cfg]` 已被 `@cfg` 取代，无 `#[...]` 解析
- **T-5** 通道收发三种写法（P2）—— 已统一，移除 `Stmt::ChanOp`
- **T-9** 元组声明强制括号（P3）—— 已支持 `var a, b = f()` 无括号
- **T-10** return 不能直接接 throw（P3）—— 已支持 `return throw expr`（任务 #201）
- **T-11** defer 三种作用域（P3）—— 已解决，精简为单一 `defer f()`，与 Go 语法一致

---

## 使用方法

每次解决一项：
1. 在本清单中将该项状态改为 `进行中`。
2. 按“涉及文件”修改代码。
3. 同步更新 `docs/axlang-language-spec-zh.md`。
4. 运行回归测试，确认无新失败。
5. `cargo build --release` → 部署 `dist/axc.exe` → md5sum 校验。
6. 按文件名逐个 `git add` → commit → `git push github main` + `git push origin main:master`。
7. 在本清单中将该项状态改为 `已解决`，并追加工作日志。

## 工作日志

- 2026-12-21：T-3 第 4 步（结构体/元组解构模式 `Pat::Struct` / `Pat::Tuple`）全部落地并提交 `5fab2fc1`，已推送 GitHub `main`。随同提交 `dist/axc.exe` release 二进制 `6e1cd751`。本清单已将 T-3 第 4 步标记为已解决，并移至历史记录。
- 2026-12-21：将 T-4（switch 与 match 分工重叠）、T-7（引用参数两种写法并存）、T-8（属性两种语法并存）标记为已解决。源码核实确认：`switch`/`case`/`default` 已从 `match` 中移除；函数参数仅保留 `ref mut`/`ref const`；属性统一为 `@attr(args)`，无 `#[...]` 解析。提交 `b4a26620` 已随文档一并推送。

请选定第一个要解决的项（建议从 T-1 开始），我直接着手改代码。