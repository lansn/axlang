# axlang 语法战略缩减检视报告

> 生成日期：2026-12-19  
> 依据来源：`rust/src/frontend/ast.rs`（AST 规格书 §5）、`parser.rs`、`sema/*`、标准库 `axc/std/*.ax`、测试 `tests/**/*.ax`  
> 适用对象：axlang 编译器（Rust 后端）与标准库  
> 决策权：由你决定哪些条目执行，本报告仅给检视结论与可执行的修改清单，不擅自修改代码。

---

## 一、现状速览

### 1.1 语法节点清单（臃肿）

| 类别 | 数量 | 代表节点 |
|------|------|----------|
| Item（顶层声明） | 14 种 | Import, ConstDecl, VarDecl, FuncDecl, ClassDecl, StructDecl, EnumDecl, TypeAlias, ExternBlock, StaticAssert, MacroDecl, **MacroRulesDecl**, StaticIf, ExtensionDecl |
| Stmt（语句） | 26 种 | Block, VarDecl, VarTuple, Const, Simple, TupleAssign, If, Match, **Switch**, For, **While**, **Go**, **ChanOp**, **Select**, Return, Throw, TryCatch, Defer, Break, Continue, **Unsafe**, **Arena**, **With**, StaticAssert, StaticIf, **Lock** |
| Expr（表达式） | ~45 种 | 字面量、路径、调用、访问、**Ternary(?:)**, **Coalesce(??)**, Range, Try, New, **If/Match(表达式)**, AnonFunc, BlockLit, IsType, AlignOf, SizeOf, OffsetOf, ChanRecv, ChanSend, ArrayComp, Stringify, Concat |
| Ty（类型） | 10 种 | Named, Array, Nullable(?), Func, Ptr(*), Slice, Autodrop, Map, Tuple, **Union(A\|B)** |
| Pat（模式） | 8 种 | Lit, Range, Enum, Result, Type, Wild, Bind, Multi |

语法节点总计近百种，试图同时做系统编程（class/struct/ptr/alignof/arena/unsafe）、应用编程（map/slice/for-in）、并发（go/chan/select/lock）、函数式（match/anon func/array comp）、元编程（macro/macro_rules!/static if/static_assert/alignof/sizeof/offsetof）、OOP（class/继承/interface/override/extension）、脚本友好（implicit main）。**“全家桶”导致编译器复杂度高，实际使用极度稀疏。**

### 1.2 标准库实际使用（axc/std/*.ax，约 50 个文件）

| 特性 | 标准库中出现次数 | 结论 |
|------|------------------|------|
| `for` 循环 | 15 个文件 | 核心使用，保留 |
| 三元 `?:` / 空合并 `??` | 9 个文件 | 有使用，但可替代 |
| `macro_rules!` | 0 | 零使用，可砍 |
| `go` / `chan` / `<-` / `select` | 0 | 零使用，可砍 |
| `lock(m){}` | 0 | 零使用，可砍 |
| `switch` | 0 | 零使用，可砍（统一 match） |
| `extension` / `static if` / `with` / `@arena` / `unsafe` | 0 | 零使用，可砍 |
| `defer` / `match` / `throw`/`try`/`catch` / `class`/`struct` 定义 | 0 ~ 极少 | std 完全不定义类/结构体，不用 defer/match，几乎不用异常 |

**关键发现**：标准库本身已经是一份“缩减版”的使用——只用 `for`、`?:`/`??`、基础表达式、函数/变量/常量/导入。语言定义却保留了全部重型特性。

### 1.3 测试覆盖（tests/**/*.ax）

几乎每个特性都有专门测试文件（switch_test/go_chan_test/defer_*/with_test/lock_test/static_if_*/arena_*/extension_test/match*/class_*/struct_*/error_deep/try_standalone 等）。**结论**：砍掉任何语法，都必须同步删除/迁移对应 `.ax` 测试及其 `.out/.hash` 期望输出，不能只改编译器。

---

## 二、缩减原则（SOP）

1. **库优于语言**：并发、通道、锁、上下文管理、arena 内存、FFI 安全等，应由标准库函数提供，不应是语言关键字/语句。
2. **消除重复**：同一功能只保留一种语法（switch/match、for/while/CStyle、if 表达式/?:、defer/with）。
3. **先砍零使用**：标准库未用、无核心依赖的特性优先砍掉，编译器代码量直接下降。
4. **可迁移优先**：每项砍掉的语法都给出等价替代写法，保证现有代码可机械迁移。
5. **分阶段执行**：低风险先做（阶段 A）→ 验证 → 再做阶段 B（中风险）→ 验证 → 最后阶段 C（高风险，需同步重写标准库与测试）。
6. **有风险变更前先备份**（你的偏好）：每阶段执行前，先 `cp -r` 备份 `rust/`、`axc/std/`、`tests/` 到 `.workbuddy/backups/`。

---

## 三、建议缩减清单

### 阶段 A —— 零风险，标准库零使用，立即可砍

| ID | 语法 | 建议 | 等价替代 | 主要受影响文件 |
|----|------|------|----------|----------------|
| A-1 | `macro_rules!` 模式匹配宏 | **砍掉** | 保留 `macro` 简单替换；复杂场景用常规函数 | `expand.rs`、`ast.rs`、`parser.rs`、`tests/core/run/macro_rules_test.ax` |
| A-2 | `go f()` 协程语句 | ✅ 保留 | Go 独有语法级协程，用户代码大概率在用 | — |
| A-3 | `ch <- v` / `v <- ch` / `select {case ...}` 通道语法 | ✅ 保留 | Go 独有语法级通道，用户代码大概率在用 | — |
| A-4 | `lock(m) {}` 互斥锁语句 | ⏸ 移至阶段 B 砍掉 | `m.lock(); defer { m.unlock(); }` 或 `std.mutex` 库函数 | `Stmt::Lock`、`tests/core/run/lock_test.ax` |
| A-5 | `with expr as name {}` 上下文管理器 | ✅ 保留 | Python 有 with，用户代码大概率在用 | — |
| A-6 | `@arena {}` arena 块语句 | ✅ 已砍掉 | `arena::with(ar, || {})` 或显式 `arena_alloc`/`arena_free` | `Stmt::Arena`、`tests/core/run/arena_*.ax` 迁移 |
| A-7 | `unsafe {}` 块 | ✅ 保留 | 系统语言 FFI/底层指针操作必备 | — |

---

### 阶段 A 执行状态（2026-12-19 已完成）

| ID | 语法 | 状态 | 验证结果 |
|----|------|------|----------|
| A-1 | `macro_rules!` 模式匹配宏 | ✅ 已砍掉 | `cargo check` Exit 0；`axc compile-core` 标准库 56/56，0 失败 |
| A-6 | `@arena {}` arena 块语句 | ✅ 已砍掉 | `cargo check` Exit 0；`axc compile-core` 标准库 56/56，0 失败 |

已清理 `@arena` 残留：`codegen_fn.rs` 注释、`docs/axlang-language-spec.md`、 `docs/axlang-language-spec-zh.md`、`docs/ERRORS.md`（E3029/E3060/E3063/E7016）。

阶段 A 中 A-2、A-3、A-5、A-7 确认为**保留**（用户确认，系统语言/主流语言标配或用户代码大概率在用）。A-4 `lock(m){}` 移至阶段 B 执行砍掉。

### 阶段 B —— 功能合并，中风险（需迁移测试）

| ID | 语法 | 建议 | 等价替代 | 主要受影响文件 |
|----|------|------|----------|----------------|
| B-1 | `switch {case ...; default: ...}` 语句 | ✅ 保留 | C/C++/Go/C#/JS 都有 switch 语句，无需合并 | — |
| B-2 | `for init; cond; step {}` CStyle 三段式 | ✅ 保留 | C 家族标配，用户代码大概率在用 | — |
| B-3 | `while cond {}` | ✅ 保留 | C/C++/Go/Rust/C#/JS/Python 都有 while，无需合并 | — |
| B-4 | `cond ? a : b` 三元运算符 | ✅ 保留 | C 家族/主流语言标配 | — |
| B-5 | `a ?? b` 空合并 | ✅ 保留 | C#/TS/JS 等现代语言标配，零成本语法糖 | — |
| B-6 | `static if`（顶层 + 语句级） | ✅ 已砍掉 | `#[cfg(...)]` 属性；或常规 `if` + 编译期常量求值 | `Item::StaticIf`、`Stmt::StaticIf`、`tests/core/run/static_if_*.ax` 已删除 |
| B-7 | `extension T { ... }` 扩展方法 | ✅ 已砍掉 | 顶层函数 `func ext(t: T, ...)` | `Item::ExtensionDecl`、`sema/member.rs`、`tests/core/run/extension_test.ax` 已删除 |
| B-8 | `lock(m) {}` 互斥锁语句 | ✅ 已砍掉 | `m.lock(); defer { m.unlock(); }` 或 `std.mutex` 库函数 | `Stmt::Lock`、`tests/core/run/lock_test.ax` 已删除 |

---

### 阶段 B 执行状态（2026-12-19 已完成）

| ID | 语法 | 状态 | 验证结果 |
|----|------|------|----------|
| B-6 | `static if`（顶层 + 语句级） | ✅ 已砍掉 | `cargo check` Exit 0；`axc compile-core` 标准库 56/56，0 失败 |
| B-7 | `extension T { ... }` 扩展方法 | ✅ 已砍掉 | `cargo check` Exit 0；`axc compile-core` 标准库 56/56，0 失败 |
| B-8 | `lock(m) {}` 互斥锁语句 | ✅ 已砍掉 | `cargo check` Exit 0；`axc compile-core` 标准库 56/56，0 失败 |

已清理残留：`ast.rs`（AST variant + dump_*）、`parser.rs`（解析规则）、`sema/mod.rs`（flatten_static_if + collect 分支）、`sema/stmt.rs`（stmt_leaves_loop/func + check_stmt）、`sema/recursion.rs`（7 处递归检查分支）、`expand.rs`（3 处展开逻辑）、`backend/codegen_fn.rs`（4 处 C 代码生成）。已删除 static_if/extension/lock 测试文件共 18 个（.ax/.out/.hash/.o）。

### 阶段 C —— 架构重构，高风险（必须配合标准库重写，建议最后）

| ID | 语法 | 建议 | 等价替代 | 主要受影响文件 |
|----|------|------|----------|----------------|
| C-1 | `class` 类（单继承 / override / abstract / final / ctor-init-list） | ✅ 保留 | 面向对象特性，用户确认必须保留 | — |
| C-2 | `throw` / `try` / `catch` / `finally` 异常处理 | ✅ 保留 | 经典清清楚楚，适合系统语言与应用逻辑混合场景 | — |
| C-3 | `VarTuple` / 并行元组赋值 `a, b = b, a` | ✅ 保留 | Go/Python/C# 都有元组解构，零成本语法糖 | — |
| C-4 | 泛型约束 / 默认参数 / 可变参数 | ✅ 保留 | 用户确认：必须保留，实际开发大概率在用 | — |
| C-5 | `?.` 安全访问 / 安全调用 | ✅ 保留 | C#/TS/JS/Kotlin 都有 `?.`，现代语言标配 | — |

### 阶段 C 决策汇总（2026-12-19 用户确认）

| ID | 语法 | 状态 | 备注 |
|----|------|------|------|
| C-1 | `class` 类 | ✅ 保留 | 用户确认：面向对象特性，必须保留 |
| C-2 | `throw` / `try` / `catch` / `finally` | ✅ 保留 | 用户确认：经典清清楚楚 |
| C-3 | `VarTuple` 元组赋值 | ✅ 保留 | — |
| C-4 | 泛型约束 / 默认参数 / 可变参数 | ✅ 保留 | 用户确认：必须保留 |
| C-5 | `?.` 安全访问 | ✅ 保留 | — |

### 建议保留不砍

- `for`（range/iter/kv / CStyle 三段式）、`while`、`if`（含表达式 if）、`func`、`var`/`const`、`import`、`struct`、`enum`、`map`/`slice`/指针/下标、`defer`（资源释放常用，Go 风格，可配合错误返回值使用）、`sizeof`/`alignof`（系统语言必需）、`new`、`null`、基本运算符。
- 三元 `?:`、空合并 `??`、安全访问 `?.`、元组解构 `a, b = b, a`、联合类型 `A\|B`、`is` 类型判断、`switch`、`go` 协程、`chan`/`select`/`<-` 通道、`with` 上下文管理器、`unsafe {}` 块。

---

## 四、前后对比示例（ax 代码）

### 示例 1：`switch` → `match`（B-1）

**修改前：**
```ax
switch x {
    case 1: {
        println("one")
    }
    case 2: {
        println("two")
    }
    default: {
        println("other")
    }
}
```

**修改后：**
```ax
match x {
    case 1 => println("one")
    case 2 => println("two")
    _ => println("other")
}
```

### 示例 2：`go` / `chan` / `<-` → 标准库函数（A-2、A-3）

**修改前：**
```ax
Channel unbuf

void sender(object ctx) {
    unbuf <- 42
}

int main() {
    chan.channelInit(&mut unbuf, 0)
    go sender(0)
    int v <- unbuf
    chan.channelDestroy(&mut unbuf)
    return 0
}
```

**修改后：**
```ax
import std.channel
import std.thread

int main() {
    var unbuf = channel.New[int](0)
    thread.go(func() { unbuf.Send(42) })
    var v = unbuf.Recv()
    channel.Destroy(unbuf)
    return 0
}
```

### 示例 3：`lock(m) {}` → 显式 `lock/unlock` + `defer`（A-4）

**修改前：**
```ax
Mutex m

int main() {
    lock(m) {
        println("in lock")
    }
    return 0
}
```

**修改后：**
```ax
Mutex m

int main() {
    m.lock()
    defer { m.unlock() }
    println("in lock")
    return 0
}
```

### 示例 4：三元 `?:` → `if` 表达式（B-4）

**修改前：**
```ax
var r = x > 0 ? "pos" : "neg"
```

**修改后：**
```ax
var r = if x > 0 { "pos" } else { "neg" }
```

### 示例 5：`class` → `struct` + 顶层函数（C-1）

**修改前：**
```ax
class Dog : Animal {
    public func bark() { println("woof") }
}
```

**修改后：**
```ax
struct Dog {
    animal: Animal   // 组合替代继承
}

func bark(d: Dog) {
    println("woof")
}
```

---

## 五、执行 SOP（若你决定实施）

按以下顺序修改，每阶段结束后独立验证：

### 步骤 1：备份（每阶段前必做）
```bash
# 在 D:/Project/axlang 下执行
cp -r rust .workbuddy/backups/axlang-rust-20261219
cp -r axc/std .workbuddy/backups/axlang-std-20261219
cp -r tests .workbuddy/backups/axlang-tests-20261219
```

### 步骤 2：改 AST（`rust/src/frontend/ast.rs`）
移除对应阶段的 `enum variant`（如 `Item::MacroRulesDecl`、`Stmt::Go`、`Stmt::Switch`、`Expr::Ternary`、`Item::ClassDecl` 等），并同步精简 `dump_*` 函数。

### 步骤 3：改 Parser（`rust/src/frontend/parser.rs`）
移除已砍语法的解析规则与对应 `parse_*` 函数。

### 步骤 4：改 Sema（`sema/expr.rs`、`sema/stmt.rs`、`sema/member.rs`）
移除已砍节点的语义检查、类型推导、错误码（E 开头）。

### 步骤 5：改 Backend
移除对应的 C 代码生成（如 C switch、通道、协程、lock、arena 等发射逻辑）。

### 步骤 6：同步扩展点
`frontend/fmt.rs`、`frontend/docgen.rs`、`frontend/expand.rs`（macro_rules 展开）等。

### 步骤 7：处理标准库与测试
- 若砍掉 `?:`/`??`/`defer` 等，同步重写 `axc/std/` 中使用它们的文件。
- 删除/迁移 `tests/` 中对应 `.ax` 测试及其 `.out/.hash` 期望输出。

### 步骤 8：验证
```bash
cargo check               # 期望：Exit 0，仅警告无错误
axc compile-core          # 期望：运行时 40/40 + 标准库 56/56，0 失败
```
保留的测试全部绿；删掉的语法不再出现在任何 `.ax` 源码中。

---

## 六、推荐执行顺序

```
阶段 A (A-1 → A-7)  →  cargo check + compile-core 验证  →  阶段 B (B-1 → B-7)
      ↓ 验证绿                                 ↓ 验证绿
阶段 C (C-1 → C-5，需同步重写 std + tests)  →  最终全量验证
```

**建议第一动作**：先执行阶段 A（全部零使用、零核心依赖），收益最高、风险最低，可立即缩减编译器 ~7 种语句/表达式节点及相关后端代码。

---

如你决定执行某一阶段，告诉我具体条目 ID，我可以进一步给出该阶段的精确代码修改清单（哪些函数删哪些 variant 移除）。