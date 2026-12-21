# axlang 语法繁琐点 — 未解决待办清单

**用途**：从 axlang 源码角度（`rust/src/frontend/ast.rs`、`rust/src/frontend/parser.rs` 等）找出语法中“繁琐啰嗦”的地方，对标主流语言，逐个落地简化。  
**基准版本**：0.0.32（HEAD = 4be4a2ac）  
**规则**：已落地的 P1-P5 不再出现；本清单仅列**尚未解决**的项，每项可独立解决、独立验证、独立提交。  
**落地流程**（每项统一）：改 `parser.rs`/`ast.rs` → 必要时改 `sema` + `codegen` → 同步 `docs/axlang-language-spec-zh.md` → 跑 `tests/verify_tests.sh dist/axc.exe <层>` 与 `tests/run_all_tests.ps1 -ExecutionPolicy Bypass` → `cargo build --release` 部署 `dist/axc.exe` → 按文件名逐个 `git add` → commit → `git push github main` + `git push origin main:master` → 追加工作日志。

---

## T-3 match 臂体只能是单表达式（P1，建议先做）

### 现状
`match expr { pat => expr }` 的臂体由 `parser.rs` `parse_match` 用 `parse_expr()` 解析（约第 2945 行），只能是单表达式，无法直接写多语句块。需要多语句时必须另写函数或套一层立即执行，写起来啰嗦。

### 问题
与 Rust / Swift / Kotlin 的 `match`/`switch` 臂体均为块 `{ ... }` 不一致，实际写代码时最常遇到的语法痛点之一。

### 建议方案
- 方案 A：`match` 臂体允许块 `{ stmt... }`，块内最后一条表达式作为臂体值（若 `match` 用作表达式）；若 `match` 作语句，块内语句任意。
- 方案 B：保留单表达式臂体，新增 `=> { ... }` 块形式，两者并存。

推荐方案 A，与 `switch` 臂体块风格统一。

### 涉及文件
- `rust/src/frontend/parser.rs` `parse_match`
- `rust/src/frontend/ast.rs` `MatchNode` / `Arm`（`body` 从 `EPtr` 改为 `Block` 或新增块字段）
- `rust/src/sema/` `check_match`
- `rust/src/backend/codegen_fn.rs` `match_stmt`
- `rust/src/backend/mod.rs` `dump_match` / 代码生成分支

### 验收标准
可编译通过 `match x { 1 => { a = 1; b = 2; } _ => { c = 3; } }` 并产生正确 C 代码；回归测试无新失败。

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

## T-2 条件循环两个关键字完全等价（P2）

### 现状
`for cond { }` 与 `while cond { }` 并入同一 `Stmt::While { cond, body }`（`ast.rs` 约 308-311 行；`parser.rs` `parse_for` 约 2814-2824 行，`parse_while` 约 2596-2608 行）。两个关键字语义完全一样。

### 问题
Go 只用 `for` 一种关键字覆盖全部循环；Rust `loop`/`while`/`for` 三种各有明确区别。ax 两个关键字完全等价，没有分工价值，只是冗余。

### 建议方案
- 方案 A：砍掉 `for cond { }`，统一用 `while cond { }`；`for` 仅保留三段式和区间遍历。
- 方案 B：砍掉 `while`，统一用 `for`（Go 风格，源码层面一个关键字覆盖死循环/条件循环/遍历循环）。

推荐方案 A（改动小，`while` 语义更直白）。

### 涉及文件
- `rust/src/frontend/parser.rs` `parse_for`、`parse_while`
- `rust/src/frontend/ast.rs` `Stmt::While` / `Stmt::For`
- `rust/src/sema/` `check_while` / `check_for`
- `rust/src/backend/codegen_fn.rs` `while_stmt` / `for_stmt`
- `rust/src/frontend/lexer.rs` `KEYWORDS`（如砍 `while` 则移除）
- `docs/axlang-language-spec-zh.md` 循环章节

### 验收标准
选定一方案后，另一关键字可被废弃或移除；回归测试无新失败；`--dump=ast` 输出一致。

---

## T-5 通道收发三种写法（P2）

### 现状
语句 `ch <- v` / `v <- ch`（`Stmt::ChanOp`，`parser.rs` 约 2443-2454 行）；表达式 `<-ch`（`Expr::ChanRecv`，`ast.rs` 约 584 行）；表达式 `ch <- v`（`Expr::ChanSend`，`ast.rs` 约 585-588 行）。三种写法并存，语句与表达式形式分离。

### 问题
Go 中 `<-ch` 接收、`ch <- v` 发送，既可作语句也可作表达式，形式统一。ax 语句形式与表达式形式分离，写起来重复。

### 建议方案
统一为“表达式即语句”两种形式（与 Go 对齐）：表达式形式 `<-ch` / `ch <- v` 可直接当语句用，去掉 `Stmt::ChanOp` 的单独分支，或让 `Stmt::ChanOp` 复用表达式节点。

### 涉及文件
- `rust/src/frontend/parser.rs` `parse_stmt` 中 `ChanOp` 分支、`parse_chan_send`
- `rust/src/frontend/ast.rs` `Stmt::ChanOp` / `Expr::ChanRecv` / `Expr::ChanSend`
- `rust/src/sema/stmt.rs` `check_chanop`
- `rust/src/sema/expr.rs` `ChanRecv` / `ChanSend`
- `rust/src/backend/codegen_fn.rs` / `codegen_expr.rs` 通道代码生成

### 验收标准
`ch <- v` 和 `<-ch` 作为语句和表达式均可编译；语义与现行一致；回归测试无新失败。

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

## T-6 sizeof / alignof 双形式消歧复杂（P3）

### 现状
`sizeof(T)` 类型形式 vs `sizeof(x)` 表达式形式，采用类型优先 + 变量降级，parser+sema 双层消歧（`ast.rs` 约 571-577 行，`parser.rs` `parse_sizeof`/`parse_alignof`，`sema/expr.rs` 消歧逻辑）。

### 问题
C 也是双形式，但 C 类型语法与表达式语法天然可区分；ax 中类型可作表达式前缀，容易歧义，消歧逻辑复杂且易错。

### 建议方案
- 方案 A：保留双形式，规格书明确消歧优先级（类型优先 + 变量降级），现行逻辑已够用，仅文档固化。
- 方案 B：增加 `sizeof(typeof(x))` 显式表达式形式，减少歧义场景。

推荐方案 A（改动小，现行已落地消歧，只需文档固化）。

### 涉及文件
- `rust/src/frontend/parser.rs` `parse_sizeof` / `parse_alignof`
- `rust/src/frontend/ast.rs` `SizeOf` / `AlignOf`
- `rust/src/sema/expr.rs` 双形式消歧
- `docs/axlang-language-spec-zh.md` §5.3.1

### 验收标准
`sizeof(int*)` 与 `sizeof(variable)`（变量非类型名）行为与 C 一致；文档中消歧规则明确；回归测试无新失败。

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
4. **T-5** 通道收发统一 —— P2，语句与表达式分离重复。
5. **T-4 / T-6 / T-7 / T-8 / T-9 / T-10 / T-11** —— P3，可按需逐个落地。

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