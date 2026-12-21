# axlang 语法繁琐点 — 未解决待办清单

**用途**：从 axlang 源码角度（`rust/src/frontend/ast.rs`、`rust/src/frontend/parser.rs` 等）找出语法中“繁琐啰嗦”的地方，对标主流语言，逐个落地简化。  
**基准版本**：0.0.32（HEAD = 4be4a2ac）  
**规则**：已落地的 P1-P5 不再出现；本清单仅列**尚未解决**的项，每项可独立解决、独立验证、独立提交。  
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

**第 4 步（待做）：结构体/元组解构模式**
- 新增 `Pat::Struct` / `Pat::Tuple`，支持 `Color.Red =>` 风格的模式扩展
- 预期语法：`match p { Point{x, y} => { ... } (a, b) => { ... } }`

---

## T-4 match 与 select 分工（P3，已基本统一）

### 现状（已统一）
`match` 是唯一的条件分支语句（值/类型/枚举/穷尽性）。`select` 保留 `case`/`default` 用于通道多路复用，两者语义边界清晰。

### 已完成
- `switch` 关键字已移除，统一为 `match`
- `case` 关键字已从 match 分支移除（仅保留在 `select` 中）
- `default` 改为 `_`（match 中），`select` 中保留 `default`


---

## T-1 变量声明四种写法并存（P2）

### 现状
`var x = 1`（推断，必须初值） / `int x = 1`（显式类型） / `x := 1`（短变量，仅语句级） / `const x = 1`（常量）四种并存。`Stmt::VarDecl` 的 `is_var`/`explicit_ty` 字段（`ast.rs` 约 265-275 行），`parser.rs` `parse_stmt` 中有三条分支（约 2227-2340 行）。

### 问题
Go 仅 `var`/`:=`；Rust 仅 `let`/`let mut`/`const`；Swift 仅 `var`/`let`。ax 四种写法认知负担高，且 `var` 与 `:=` 功能高度重复。

### 建议方案
- 方案 A：砍掉 `:=`，统一用 `var x = 1`（推断）+` var`+`const`；`:=` 作语法糖保留或彻底移除。
- 方案 B：统一为 `let`/`var` + `const`（Rust/Swift 风格），砍掉 `var` 与 `:=` 并存。

推荐方案 A（改动最小，兼容现有代码）。

### 涉及文件
- `rust/src/frontend/parser.rs` `parse_stmt` 中 `var`、`:=`、`const` 三条分支
- `rust/src/frontend/ast.rs` `Stmt::VarDecl` / `Stmt::Const`
- `rust/src/sema/` `check_var_decl` / `check_local_const`
- `rust/src/backend/codegen_fn.rs` 变量声明代码生成

### 验收标准
选定方案后，相关写法能正常编译；回归测试无新失败；`docs/axlang-language-spec-zh.md` 同步更新声明语法章节。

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

## T-4 switch 与 match 分工重叠（P3）

### 现状
`switch`：值/类型 switch，块臂体，支持 `fallthrough`；`match`：模式匹配，单表达式臂体。两者都做条件分支，边界模糊。

### 问题
各语言通常只有一种分支语句（Rust `match`，Go `switch`，Swift `switch`）。ax 两者并存，用户容易选错，语言设计上也重复。

### 建议方案
明确分工：`match` = 代数数据类型/模式匹配（臂体可为块，配合 T-3）；`switch` = 整数/enum 值分派（块臂体，保留 `fallthrough`）。或逐步统一为一种。

### 涉及文件
- `rust/src/frontend/parser.rs` `parse_match` / `parse_switch`
- `rust/src/frontend/ast.rs` `MatchNode` / `SwitchNode`
- `rust/src/sema/` `check_match` / `check_switch`
- `rust/src/backend/codegen_fn.rs` `match_stmt` / `switch_stmt`
- `docs/axlang-language-spec-zh.md` 分支章节

### 验收标准
两者语义边界清晰，文档说明明确；回归测试无新失败。

---

## T-7 引用参数两种写法并存（P3）

### 现状
`ref` 与 `&mut` / `&const` 并存（`parser.rs` `parse_params` 约 1092-1118 行，注释称 `&` 为旧写法）。

### 问题
Rust 仅 `&mut`/`&const`，无 `ref` 关键字。两种写法功能重复，用户困惑该用哪个。

### 建议方案
废除 `&mut`/`&const` 旧写法，统一 `ref mut` / `ref const`；或反过来，砍掉 `ref` 统一 `&mut`/`&const`。推荐统一为 `ref mut`/`ref const`（与 ax 现有 `ref` 关键字体系一致）。

### 涉及文件
- `rust/src/frontend/parser.rs` `parse_params`
- `rust/src/frontend/ast.rs` `Param`
- `rust/src/sema/` 参数类型检查
- `rust/src/backend/codegen_fn.rs` 函数签名代码生成
- `docs/axlang-language-spec-zh.md` 函数参数章节

### 验收标准
选定一种写法后，另一种废弃或移除；函数引用参数能正常编译；回归测试无新失败。

---

## T-8 属性两种语法并存（P3）

### 现状
`@os` / `@packed` 等用 `@attr(args)`；`#[cfg(...)]` 用 `#[ ]`（`parser.rs` `parse_top_item` 约 348-467 行）。

### 问题
Rust 只用 `#[...]`。两种属性语法并存，风格不统一。

### 建议方案
统一为 `#[...]`，或统一为 `@...`。推荐统一为 `#[...]`（与 Rust 生态一致，且 `cfg` 条件编译已用此形式）。

### 涉及文件
- `rust/src/frontend/parser.rs` 属性解析入口
- `rust/src/frontend/ast.rs` `Attr`
- `rust/src/sema/` 属性语义检查
- `docs/axlang-language-spec-zh.md` 属性章节

### 验收标准
属性语法统一；现有属性（`@volatile`、`@threadLocal`、`@arena`、`@os`、`@packed` 等）均可用统一语法表达；回归测试无新失败。

---

## T-9 元组声明须强制括号（P3）

### 现状
`var (a, b) = f()`（`Stmt::VarTuple`，`parser.rs` 约 2229-2239 行），括号强制。

### 问题
Python `a, b = f()` 无括号；ax 已有 `var a,b=1,2` 多变量声明，元组声明强制括号显得啰嗦。

### 建议方案
允许 `var a, b = f()` 无括号形式，与多变量声明合并；保留 `var (a, b) = f()` 作为兼容写法或直接砍掉。

### 涉及文件
- `rust/src/frontend/parser.rs` `parse_stmt` 中 `var` 分支、`Stmt::VarTuple`
- `rust/src/frontend/ast.rs` `Stmt::VarTuple`
- `rust/src/sema/` 元组解构语义检查
- `rust/src/backend/codegen_fn.rs` 元组声明代码生成

### 验收标准
`var a, b = f()` 可编译并正确解构；回归测试无新失败。

---

## T-10 return 不能直接接 throw（P3）

### 现状
`return throw ...` 禁止（`parser.rs` 约 2137-2141 行，E2015）。

### 问题
Swift / Kotlin 支持将 `throw` 表达式化后直接 `return`。ax 禁止，写起来需要拆成两条语句，啰嗦。

### 建议方案
放宽允许 `return throw expr`，将 `throw` 视为表达式（若尚未表达式化则先做表达式化）。

### 涉及文件
- `rust/src/frontend/parser.rs` `parse_stmt` 中 `return` 分支
- `rust/src/frontend/ast.rs` `Expr::Throw`（如尚无则新增）
- `rust/src/sema/` `check_return` / `check_throw`
- `rust/src/backend/codegen_fn.rs` `return_stmt` /  throw 代码生成

### 验收标准
`return throw expr` 可编译并正确传播错误；回归测试无新失败。

---

## T-11 defer 三种作用域（P3）

### 现状
`defer` / `defer(ok)` / `defer(fail)`（`ast.rs` `ScopeKind` Exit/Success/Failure；`parser.rs` 约 2158-2204 行）。

### 问题
Go 仅 `defer`；Zig `defer` / `errdefer` 两种。ax 三种作用域语义各异，实际有用，但对初学者来说选项较多，略显繁琐。

### 建议方案
- 方案 A：精简为 `defer` + `errdefer`（Zig 风格，两种）。
- 方案 B：保留三种（语义各异，实际有用，不改动）。

推荐方案 B（现行三种各有明确语义，改动收益小），或按用户偏好精简为两种。

### 涉及文件
- `rust/src/frontend/parser.rs` `parse_stmt` 中 `defer` 分支
- `rust/src/frontend/ast.rs` `Stmt::Defer` / `ScopeKind`
- `rust/src/sema/` `check_defer`
- `rust/src/backend/codegen_fn.rs` `defer` 代码生成
- `docs/axlang-language-spec-zh.md` defer 章节

### 验收标准
选定方案后，defer 语义保持正确；回归测试无新失败。

---

## 建议优先落地顺序

1. **T-3** `match` 臂体允许块 —— P1，实际写代码痛点最大，改动相对集中。
2. **T-1** 变量声明合并 —— P2，认知负担高。
3. **T-2** 条件循环关键字统一 —— P2，关键字冗余。
4. **T-5** 通道收发统一 —— P2，已完成（语句与表达式统一，移除 `Stmt::ChanOp`）。
5. **T-4 / T-7 / T-8 / T-9 / T-10 / T-11** —— P3，可按需逐个落地。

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

请选定第一个要解决的项（建议从 T-3 开始），我直接着手改代码。