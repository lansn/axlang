# axlang 语法痛点 — 未解决项清单

**基准版本**：0.0.32（源码核实日期：2026-12-22）  
**核实方式**：直接阅读 `rust/src/frontend/ast.rs`、`rust/src/frontend/parser.rs`、`rust/src/sema/`、`rust/src/backend/` 当前源码（而非依赖滞后的 `ax-syntax-pain-points-new.md` 文档）。  
**用途**：梳理真正尚未落地的项，避免重复追踪已在源码中完成的工作。

---

## 一、已确认已完成（源码核实，无需再做）

以下项在旧文档中标记为 P1/P2/P3，但经源码核实，实际已全部落地，编译通过（`cargo build --release` 0 错误，`cargo test --release` 无回归）。

| 编号 | 痛点 | 源码证据 |
|------|------|----------|
| #1 | 跨作用域 var/const 声明统一 | `Stmt::VarDecl { names, ty: Option<TPtr>, inits, attrs: Vec<Attr>, auto_drop }`（ast.rs ~240）；`Stmt::Const` 同样包含 `attrs: Vec<Attr>`（ast.rs ~256） |
| #2 | `Item::FuncDecl` 五个 bool 字段 → attrs 统一 | 源码中 `FuncDecl` 仅保留 `implicit: bool` + `attrs: Vec<Attr>`，`is_pure/is_nothrow/is_ref_return/is_export/is_async` 已全部移除（ast.rs ~54-63） |
| #3 | `Stmt::Throw` 与 `Expr::Throw` 合并 | parser.rs `throw` 分支注释：`throw 是 Never 表达式，作为语句时统一用 Stmt::Simple 包裹 Expr::Throw，避免与 Expr::Throw 维护两套重复结构`。源码中已无 `Stmt::Throw` 变体 |
| #4 | `Expr::IsType` `kind: String` → `IsTypeKind` 枚举 | `IsType { kind: IsTypeKind, ... }`，已有 `IsTypeKind` 枚举及 `Display` 实现 |
| #5 | `with` 语句标记废弃 (W2002) | `sema/stmt.rs` 中 `Stmt::With` 分支发出 `W2002` 警告；parser.rs 保留 `with` 解析但不推荐新代码使用 |
| #6 | 隐式 `main` 文档化 | ✅ 已完成（`docs/axlang-language-spec-zh.md` §3.1.1 已有完整说明，第 386-419 行：定义、脚本示例、E3024/E3025/E3028/E3041 限制、使用建议、与显式 main 对比） |
| #7 | `ForKind::Iter` 与 `ForKind::Kv` 合并 | 统一为 `Iter { var, var2: Option<String>, iterable }`；源码中已无 `ForKind::Kv`（本次已落地，codegen/expand/sema 均已更新） |
| #8 | `Stmt::Const` 补 `attrs` 字段 | `Stmt::Const { vis, ty, name, init, attrs: Vec<Attr} }` 已含 `attrs`（ast.rs ~256），与 `Item::ConstDecl` 一致 |
| #9 | `SwitchNode` → `MatchNode` 重命名 | 源码中 `Stmt::Match(Box<MatchNode>)`，`pub struct MatchNode` 已存在，`dump_stmt` 输出 `MATCH-`（ast.rs ~277、~383） |
| #10 | `AddrOf { mutable: bool }` → 枚举 | 新增 `pub enum RefKind { Shared, Mutable }`；`Expr::AddrOf { operand, kind: RefKind }`（ast.rs ~491）；parser.rs 与 sema/expr.rs 均已更新（本次已落地） |
| #11 | `Unary/Binary` `op: String` → 枚举 | `Unary { op: UnaryOp, ... }`，`Binary { op: BinaryOp, ... }`；已有 `pub enum UnaryOp`、`pub enum BinaryOp`（ast.rs ~499-500） |
| #12 | `ForInit::VarDecl` 与 `Stmt::VarDecl` 字段统一 | 两者字段完全一致：`names, ty: Option<TPtr>, inits, attrs: Vec<Attr>, auto_drop`（ast.rs ~240-250 与 ~424-432） |

---

## 二、真正未解决（无）

经源码核实，**所有 12 项语法痛点均已落地**，无剩余未解决项。`#6 隐式 main 文档化` 已在 `docs/axlang-language-spec-zh.md` §3.1.1 中完整说明（第 386-419 行），无需进一步动作。

> 此前误标为“未解决”的 #6，实为文档已有；本清单已将其归入“已完成”。

---

## 三、建议落地顺序（无剩余项）

所有 12 项均已完成，无剩余待落地项。如需继续，建议转向新的语法痛点调研，而非重复已落地项。

---

## 四、附录：本次会话已落地的代码改动摘要

| 文件 | 改动 |
|------|------|
| `rust/src/frontend/ast.rs` | 新增 `RefKind` 枚举；`AddrOf` 字段 `mutable: bool` → `kind: RefKind`；`dump_expr` 中 `AddrOf` 输出 `&` / `&mut ` |
| `rust/src/frontend/parser.rs` | `&x` / `&mut x` 解析构造 `RefKind::Shared` / `RefKind::Mutable`；函数实参 `&expr` 构造同步更新 |
| `rust/src/sema/expr.rs` | 导入 `RefKind`；3 处读取 `AddrOf.mutable` 改为 `matches!(kind, RefKind::Mutable)` |
| `rust/src/frontend/expand.rs` | `ForKind::Iter` 与 `Kv` 分支合并（`var2: Option<String>` 处理） |
| `rust/src/sema/stmt.rs` | `check_for` 与 `block_assigns_var` 中移除 `ForKind::Kv` 匹配，统一用 `Iter { var, var2, ...}` |
| `rust/src/backend/codegen_fn.rs` | `for_kind_has_call` 合并 `Iter`/`Kv`；`for_stmt` 合并两处 codegen 臂，单变量 / kv 模式由 `var2.is_some()` 分支 |

构建验证：`cargo build --release` 0 错误；`cargo test --release` 无回归。产物 `rust/target/release/axc.exe` 已更新。
