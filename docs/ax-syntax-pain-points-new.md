# axlang 新发现的语法痛点清单

**基准版本**：0.0.32（HEAD = 4be4a2ac）  
**来源**：对 `rust/src/frontend/lexer.rs`、`rust/src/frontend/parser.rs`、`rust/src/frontend/ast.rs` 的二次审查  
**用途**：在已落地 T-1/T-2/T-3/T-4/T-7/T-8/T-9/T-10/T-11 之后，继续识别语法上仍显啰嗦或学习混乱的地方，供后续落地简化参考。

---

## 1. 跨作用域变量声明语法不一致（T-1 的尾巴）

### 现状

- **局部（`parse_stmt`，parser.rs ~2051）**：`int x = 1` 直接报 E4001，必须写 `var x = 1`（推断，必须初值）；`const x = 1` 走 `parse_const_stmt`。
- **模块级（`parse_module_var`，parser.rs ~808）**：`int count = 0` **合法**（无 `var`，显式类型，可无初值）；`var count = 0` 合法（推断，必须初值）；`Mutex mu` 合法（无初值，C 零初始化）。
- **模块级 const（`parse_const`，parser.rs ~745）**：`const int x = 1` 合法（可带显式类型前缀）。

### 问题

同一个 `int x = 1` 在局部非法、在模块级合法；`var`/`const` 在不同作用域对“显式类型前缀”的态度不一，初学者很难记住“哪里能写类型、哪里不能”，认知负担高。

### 建议方案

统一为 `var` + 可选显式类型（`var x: int = 1` 或 `var x = 1`），模块级 `int count = 0` 这种无 `var` 的显式类型写法废除，改为 `var count: int = 0`；无初值的模块级变量写 `var mu: Mutex`。与 T-1 已废除的局部 `int x = 1` 保持一致。

### 涉及文件

- `rust/src/frontend/parser.rs`：`parse_module_var`、`parse_const`、`parse_const_stmt`
- `rust/src/frontend/ast.rs`：`Item::VarDecl` / `Item::ConstDecl` / `Stmt::Const`
- `rust/src/sema/`：相关变量声明检查
- `rust/src/backend/codegen_fn.rs`：变量声明代码生成

### 难度

中（需同步 sema 与 codegen，测试文件较多，需仔细回归）

---

## 2. `Item::FuncDecl` 五个标记性 bool 字段与 attrs 双轨制

### 现状（ast.rs ~54-74）

```rust
FuncDecl {
    vis: Option<String>,
    ret: TPtr,
    name: String,
    generics: Vec<TypeParam>,
    params: Vec<N<Param>>,
    body: Block,
    attrs: Vec<Attr>,
    implicit: bool,
    is_pure: bool,      // D 风格 pure 函数
    is_nothrow: bool,   // D 风格 nothrow 函数
    is_ref_return: bool, // ref 返回值
    is_export: bool,    // 导出符号
    is_async: bool,     // async 函数
}
```

- `is_pure`/`is_nothrow`：结构体有 bool 字段，但 `parse_func`（parser.rs ~643-644）实际是从 `attrs`（`@pure`/`@nothrow`）读取，结构体字段本质是双重书记。
- `is_ref_return`：通过 `ref` 或 `&` 前缀解析（parser.rs ~628），`&` 与表达式取地址 `&x` 共用同一符号，容易混淆。
- `is_async`/`is_export`：由 `parse_top_item` 参数传入，非 attrs 驱动。
- `dump_item`（ast.rs ~647）对 FuncDecl 用 `..` 跳过了全部这些字段，`--dump=ast` 输出里看不出 pure/nothrow/ref-return/async/export。

### 问题

五个 bool 字段分散在三种来源（attrs、前缀语法、参数传递），心智负担高，且 dump 不可见，调试不便。

### 建议方案

将所有标记性属性统一到 `attrs` 系统，从 `Item::FuncDecl` 中移除 `is_pure`/`is_nothrow`/`is_ref_return`/`is_export`/`is_async` 等独立 bool 字段，sema/codegen 直接查 `attrs`。`ref` 返回值统一用 `ref` 关键字（已支持），移除 `&` 作为返回修饰符的识别，避免与 `&x` 取地址混淆。

### 涉及文件

- `rust/src/frontend/ast.rs`：`Item::FuncDecl`
- `rust/src/frontend/parser.rs`：`parse_func`、`parse_top_item`
- `rust/src/sema/`、`rust/src/backend/`：按 bool 字段判断的地方改为查 attrs

### 难度

中（需遍历 sema/codegen 改查 attrs）

---

## 3. `Stmt::Throw` 与 `Expr::Throw` 结构重复

### 现状（ast.rs ~304-307, ~498）

- `Stmt::Throw { variant: String, msg: EPtr }` —— `throw` 单独成句。
- `Expr::Throw { variant: String, msg: EPtr }` —— `throw` 作为表达式（Never 类型），用于 `return throw expr`。

两者字段完全一样，只是一个是语句变体、一个是表达式变体。

### 问题

`throw` 在 Swift/Kotlin 中本就是表达式（Never 类型），可以直接当作表达式语句使用。保留一套独立的 `Stmt::Throw` 是结构重复，解析与 codegen 需维护两套几乎相同的逻辑。

### 建议方案

移除 `Stmt::Throw`，`throw` 单独成句时统一构造 `Stmt::Simple`（或新增 `Stmt::Expr`）包裹 `Expr::Throw`；codegen 对 `Expr::Throw` 已有处理，语句层直接复用。

### 涉及文件

- `rust/src/frontend/ast.rs`：`Stmt` 枚举
- `rust/src/frontend/parser.rs`：`parse_stmt` 中的 `throw` 分支（~2008）
- `rust/src/sema/stmt.rs`、`rust/src/backend/codegen_fn.rs`：`Stmt::Throw` 分支

### 难度

低-中（改动集中，逻辑简单）

---

## 4. `Expr::IsType` 的 `kind: String` 使用魔法字符串

### 现状（ast.rs ~513-524）

```rust
IsType {
    /// 检查方式："eq" (==), "impl" (:), "typeof_eq" (typeof(Expr) == Type)
    kind: String,
    ty: Option<TPtr>,
    target: Option<TPtr>,
    expr: Option<EPtr>,
    interface: Option<Vec<String>>,
}
```

### 问题

`kind` 用 `"eq"`/`"impl"`/`"typeof_eq"` 三个字符串区分，拼写错误在编译期不可见，类型安全差，refactor 时难以静态检查。

### 建议方案

改为枚举：

```rust
enum IsTypeKind { Eq, Impl, TypeofEq }
```

与 `match` 等已用枚举的风格对齐。

### 涉及文件

- `rust/src/frontend/ast.rs`：`Expr::IsType`
- `rust/src/frontend/parser.rs`：`parse_is_expr`
- `rust/src/sema/expr.rs`、`rust/src/backend/codegen_expr.rs`：按 `kind` 字符串比较的地方

### 难度

低（机械替换）

---

## 5. `with expr as name { }` 与 defer/try-catch 清理语义重叠

### 现状（ast.rs ~331-335，parser.rs ~1963）

`with` 是 Python 风格上下文管理器，要求目标对象有 `enter()`/`exit()` 方法，正常或异常退出都调用 `exit()`。

### 调研结果

代码库中仅 **1 个测试文件** 使用 `with`：`tests/core/run/with_test.ax`（第 21 行 `with f as file { ... }`）。未在示例、文档或其他测试中发现使用。使用率极低。

### 问题

这与 `defer`（作用域退出清理）和 `try/catch/finally`（异常清理）在“资源释放”语义上有重叠，却引入了一套独立的 `enter/exit` 协议，对初学者是额外的概念负担。属于“重特性轻使用”。

### 等价替代（defer 写法）

```ax
// with 写法（语法糖，不推荐新代码使用）
with open("file.txt") as f {
    f.read()
}

// 等价 defer 写法（推荐，仅多一行，复用已有语法）
var ctx = open("file.txt")
var f = ctx.enter()
defer ctx.exit()
f.read()
```

### 建议方案

**保留 `with` 语法（不破坏现有代码），但标记为“语法糖 / 不推荐新代码使用”。**

1. 在 `parser.rs` 解析 `with` 时，发出一条 W20xx 级别的不推荐警告，提示改用 `defer` + `enter/exit`
2. 在 `docs/axlang-language-spec-zh.md` 中文档化：“`with` 是语法糖，等价于 `var ctx = expr; var name = ctx.enter(); defer ctx.exit(); { body }`，新代码优先使用 `defer` 写法”
3. 不移除 `with`，避免破坏现有代码

### 涉及文件

- `rust/src/frontend/ast.rs`：`Stmt::With`
- `rust/src/frontend/parser.rs`：`parse_stmt` `with` 分支（添加废弃警告）
- `rust/src/sema/`、`rust/src/backend/codegen_fn.rs`、`rust/src/frontend/expand.rs`

### 难度

低（添加警告 + 文档化，不移除语法）

---

## 6. 顶层隐式 `main` 机制（隐式魔法）

### 现状（ast.rs ~62-63）

`Item::FuncDecl.implicit: bool`，文件顶层语句自动包成隐式 `int main()`（文稿 9.4）。

### 问题

对脚本友好，但对初学者是隐式魔法——顶层直接写语句就能运行，不明白入口在哪，与显式 `fn main()` 的模型不一致。

### 建议方案

保留（用户友好），但在 `docs/axlang-language-spec-zh.md` 中显式说明“顶层语句自动包入隐式 main”，并建议大型程序显式写 `fn main()`；不做代码改动，仅文档化。

### 涉及文件

- `docs/axlang-language-spec-zh.md`：补充隐式 main 说明

### 难度

低（仅文档）

---

## 建议落地优先级

| 优先级 | 项 | 原因 |
|--------|-----|------|
| P1 | **#4 `Expr::IsType` kind 字符串→枚举** | 改动最小、风险最低、立即获得类型安全 |
| P2 | **#3 `Stmt::Throw` 与 `Expr::Throw` 合并** | 结构重复明显，逻辑简单，改动集中 |
| P2 | **#2 `FuncDecl` 五个 bool 字段→attrs 统一** | 收益高（消除双轨制），但需遍历 sema/codegen，工作量中等 |
| P3 | **#1 跨作用域变量声明统一** | 涉及测试文件多，需仔细回归，建议放在后面单独专项 |
| P3 | **#5 `with` 标记为已废弃** | ✅ 已完成（W2002 警告） |
| 文档 | **#6 隐式 main 文档化** | 无代码改动，仅补充文档 |

---

## 7. `ForKind::Iter` 与 `ForKind::Kv` 结构重复（P3）

### 现状（ast.rs ~393-419）

```rust
pub enum ForKind {
    Range { var, lo, hi, inclusive, step },
    Iter { var, iterable },           // `for v in iter`
    Kv { var, var2, iterable },       // `for k, v in iter`——仅比 Iter 多 var2
    CStyle { init, cond, step },
}
```

### 问题

`Iter` 和 `Kv` 仅差 `var2` 是否存在，结构高度重复。解析、sema、codegen 需分别处理两个变体，增加代码量和认知负担。

### 建议方案

合并为单一变体：

```rust
Iter { var, var2: Option<String>, iterable }
```

`var2` 为 `None` 表示单变量遍历 `for v in iter`，为 `Some` 表示键值遍历 `for k, v in iter`。

### 涉及文件

- `rust/src/frontend/ast.rs`：`ForKind` 枚举
- `rust/src/frontend/parser.rs`：`parse_for` 中的 Iter/Kv 分支
- `rust/src/sema/`、`rust/src/backend/`：按 Iter/Kv 匹配的地方

### 难度

低（机械合并）

---

## 8. `Stmt::Const` 缺少 `attrs` 字段，与 `Item::ConstDecl` 不一致（P3）

### 现状（ast.rs ~36-43, ~256-261）

- `Item::ConstDecl`: `vis, ty, name, init, attrs`（有 attrs）
- `Stmt::Const`: `vis, ty, name, init`（缺少 attrs）

### 问题

两者结构本应同构（都是常量声明），但 `Stmt::Const` 缺少 `attrs` 字段，导致局部 const 无法携带属性（如 `@volatile`），与模块级 const 不一致。

### 建议方案

给 `Stmt::Const` 添加 `attrs: Vec<Attr>` 字段，与 `Item::ConstDecl` 保持一致。

### 涉及文件

- `rust/src/frontend/ast.rs`：`Stmt::Const`
- `rust/src/frontend/parser.rs`：`parse_const_stmt`
- `rust/src/sema/stmt.rs`：`check_local_const`

### 难度

低（添加字段）

---

## 9. `SwitchNode` / `Stmt::Switch` 命名与 `match` 关键字不一致（P3）

### 现状（ast.rs ~372-390, parser.rs ~2644）

- 语法关键字已统一为 `match`（T-4 已落地）
- 但 AST 节点仍命名为 `SwitchNode`、`Stmt::Switch`、`Expr::Switch`
- `dump` 输出仍显示 `MATCH-EXPR` / `MATCH cond=`

### 问题

关键字是 `match`，但 AST 内部名称是 `Switch`，命名不一致，初学者阅读代码和 dump 输出时会困惑。

### 建议方案

将 AST 节点重命名为 `MatchNode`、`Stmt::Match`、`Expr::Match`，与 `match` 关键字保持一致。

### 涉及文件

- `rust/src/frontend/ast.rs`：`SwitchNode`, `SwitchArm`, `Stmt::Switch`, `Expr::Switch`
- `rust/src/frontend/parser.rs`：`parse_match`（已命名 match），`Stmt::Switch` 构造点
- `rust/src/sema/`、`rust/src/backend/`：`Stmt::Switch` / `Expr::Switch` 匹配点
- `rust/src/frontend/ast.rs`：`dump_stmt` / `dump_expr` 中的 `MATCH` 字符串

### 难度

中（涉及重命名，需同步所有匹配点）

---

## 10. `AddrOf { mutable: bool }` 使用 bool 而非枚举（P3）

### 现状（ast.rs ~478）

```rust
AddrOf { operand: EPtr, mutable: bool },
```

### 问题

`mutable: bool` 语义不直观（true 表示 `&mut`，false 表示 `&`），且易混淆与 `&mut` 引用的概念。使用枚举更清晰：

```rust
AddrOf { operand: EPtr, kind: RefKind }  // RefKind::Shared / RefKind::Mutable
```

### 涉及文件

- `rust/src/frontend/ast.rs`：`Expr::AddrOf`
- `rust/src/frontend/parser.rs`：`&` / `&mut` 解析
- `rust/src/sema/`、`rust/src/backend/`：`mutable` 字段使用点

### 难度

低-中（引入枚举，替换 bool）

---

## 11. `Unary { op: String }` / `Binary { op: String }` 使用字符串表示操作符（P3）

### 现状（ast.rs ~485-486）

```rust
Unary { op: String, operand: EPtr, postfix: bool },
Binary { op: String, lhs: EPtr, rhs: EPtr },
```

### 问题

操作符用字符串表示（如 `"+"`, `"-"`, `"=="`），拼写错误在编译期不可见，refactor 时难以静态检查。与 `IsTypeKind` 枚举化形成对比。

### 建议方案

引入 `UnaryOp` / `BinaryOp` 枚举，替代字符串。

### 涉及文件

- `rust/src/frontend/ast.rs`：`Expr::Unary`, `Expr::Binary`
- `rust/src/frontend/parser.rs`：操作符解析
- `rust/src/sema/expr.rs`、`rust/src/backend/codegen_expr.rs`：按 op 字符串比较的地方

### 难度

中（涉及多处字符串比较，需改为枚举匹配）

---

## 12. `ForInit::VarDecl` 与 `Stmt::VarDecl` 结构几乎相同（P3）

### 现状（ast.rs ~426-429, ~248-250）

```rust
// ForInit::VarDecl
VarDecl { names: Vec<String>, inits: Vec<EPtr>, auto_drop: bool }

// Stmt::VarDecl
VarDecl { names, ty, inits, attrs, auto_drop }
```

### 问题

两者都有 `names`, `inits`, `auto_drop`，结构高度重复。可以考虑复用或统一。

### 建议方案

评估是否可统一为同一结构，或至少保持字段顺序和命名一致。

### 涉及文件

- `rust/src/frontend/ast.rs`：`ForInit::VarDecl`, `Stmt::VarDecl`

### 难度

低-中

---

## 建议落地优先级（更新）

| 优先级 | 项 | 原因 |
|--------|-----|------|
| P1 | **#4 `Expr::IsType` kind 字符串→枚举** | ✅ 已完成 |
| P2 | **#3 `Stmt::Throw` 与 `Expr::Throw` 合并** | 结构重复明显，逻辑简单 |
| P2 | **#2 `FuncDecl` 五个 bool 字段→attrs 统一** | 收益高，但工作量中等 |
| P3 | **#7 `ForKind::Iter` 与 `Kv` 合并** | 改动小，风险低 |
| P3 | **#8 `Stmt::Const` 添加 `attrs` 字段** | 改动小，一致性收益 |
| P3 | **#1 跨作用域变量声明统一** | ✅ 已完成 |
| P3 | **#5 `with` 标记为已废弃** | ✅ 已完成 |
| P3 | **#10 `AddrOf` bool→枚举** | 改动小，语义更清晰 |
| P3 | **#9 `SwitchNode`→`MatchNode` 重命名** | 一致性收益，但需同步多处 |
| P3 | **#11 `Unary/Binary` op 字符串→枚举** | 收益高，但工作量中等 |
| P3 | **#12 `ForInit::VarDecl` 与 `Stmt::VarDecl` 统一** | 改动中等，收益中等 |
| 文档 | **#6 隐式 main 文档化** | 无代码改动，仅补充文档 |

---

## 下一步建议

建议优先落地 **#7 `ForKind::Iter` 与 `Kv` 合并** 和 **#8 `Stmt::Const` 添加 `attrs` 字段**（都是 P3，改动小、风险低）。随后可处理 **#3 `Stmt::Throw` 合并**（P2，结构重复明显）。每项落地按统一流程：改 `parser.rs`/`ast.rs` → 必要时改 `sema` + `codegen` → 跑回归测试 → `cargo build --release` → commit → push。
