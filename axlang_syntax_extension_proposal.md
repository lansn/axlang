# axlang 语法扩展提案（D / Groovy / Python 对比）

**目的**：为 axlang 编译器提供可逐项落地的语法扩展方案，供后续决定哪些项纳入版本。

**核心原则**：
1. **用户写法基本不变** —— 现有 `.ax` 代码不需要修改，新语法是可选语法糖。
2. **少写代码** —— 能自动推断的不写类型，能自动清理的不写 `defer free`，能短路的不写嵌套 `if`。
3. **C11 兼容** —— 所有新语法在语义/代码生成阶段降为标准 C11，零运行时 GC，不引入 GNU/Clang 扩展。

---

## 一、特性总览表

| # | 特性 | 来源语言 | ax 现状 | 用户收益 | 落地难度 | C11 降级方式 | 主要涉及文件 | 决策 |
|---|------|----------|---------|----------|----------|--------------|--------------|------|
| 1 | `var` 局部类型推断 | Python | 必须显式写类型 | 免去重复写类型 | 低 | 语义阶段替换为推断类型 | `sema/expr.rs`, `sema/stmt.rs` | ⬜ |
| 2 | 作用域自动释放资源（免 `defer free`） | Python `with` / D `scope` | 手写 `defer free(arr)` | 免手写释放，减少泄漏 | 中 | 插入 `goto cleanup` + `free` | `sema/stmt.rs`, `backend/codegen_fn.rs` | ⬜ |
| 3 | `?.` 安全导航 + `??` 空合并 | Groovy | 嵌套 `if (ptr != NULL)` | 消除空指针嵌套判断 | 中 | 展开为嵌套 `if != NULL` | `sema/expr.rs`, `backend/codegen_expr.rs` | ⬜ |
| 4 | 元组解构与交换 `a, b = b, a` | Python | 需临时变量 `tmp` | 交换/多返回值解包更简洁 | 低 | 展开为临时变量赋值 | `sema/stmt.rs` | ⬜ |
| 5 | 范围推导式 `[expr for x in range if cond]` | Python | `for` + `push` 循环 | 数组构建一行代码 | 大 | 展开为 `for` + `push` | `sema/expr.rs`, `backend/codegen_expr.rs` | ⬜ |
| 6 | `static if` 编译期条件 | D | `#[cfg]` 属性（重复写函数体） | 泛型/平台分支更精简 | 中 | 单态化阶段剪枝死代码 | `sema/stmt.rs`, `backend/codegen_fn.rs` | ⬜ |
| 7 | `scope(failure)` / `scope(success)` | D | 仅 `defer`（无区分成功/失败） | 错误处理与正常退出清理分离 | 中 | 展开为 `goto` 标签 + 条件判断 | `sema/stmt.rs`, `backend/codegen_fn.rs` | ⬜ |
| 8 | `in` / `out` / `ref` 参数修饰 | D | 仅 `&mut` 借用 | 函数接口意图更明确 | 中 | 语义阶段标记只读/只写/读写 | `sema/expr.rs`, `backend/codegen_expr.rs` | ⬜ |
| 9 | FFI 链式声明 `extern "C" int f(...)` | Groovy/D | `extern "C" { ... }` 块 | 减少大括号样板 | 低 | 解析器接受两种写法，AST 等价 | `sema/parse.rs` | ⬜ |

> 决策列：⬜ 待决定 | ✅ 已采纳 | ❌ 已拒绝 | 🔄 部分采纳

---

## 二、详细条目

### 1. `var` 局部类型推断（Python）

**来源**：Python `x = 42`，无需声明 `int x`。

**Before（ax 现状）**：
```ax
int x = 42
string s = "hello"
Box<int> b = Box<int>(100)
```

**After（可选语法糖）**：
```ax
var x = 42
var s = "hello"
var b = Box<int>(100)
```

**C11 降级**：
- 语义分析阶段（`sema`）根据初始化表达式推断具体类型。
- `var` 关键字在生成 C 代码前已被替换为推断出的类型，C 层完全不感知。

**涉及文件**：`rust/src/sema/expr.rs`, `rust/src/sema/stmt.rs`

---

### 2. 作用域自动释放资源（免手写 `defer free`）

**来源**：Python `with` 上下文管理器、D `scope(exit)`。

**Before（ax 现状）**：
```ax
Box<int> b = Box<int>(100)
defer free(b)
io.writeLine(strconv.itoa(b.get()))
```

**After（可选语法糖）**：
```ax
var b = Box<int>(100)
io.writeLine(strconv.itoa(b.get()))
// b 在作用域 } 处自动 free
```

**arena 块内**：
```ax
// Before
arena(ar) {
    int[] arr = []
    defer free(arr)
    arr.push(1)
}

// After
arena(ar) {
    var arr = []
    arr.push(1)
    // 离开 arena 块时 arena_free 一次性回收，无需 free(arr)
}
```

**C11 降级**：
- 编译器在作用域退出处插入 `free()` 调用。
- 对 arena 块内变量，编译器不插入单独 `free`，依赖 `arena_free` 一次性回收。
- 需与现有 `VarState { Live, Moved }` 所有权追踪配合，避免二次释放。

**涉及文件**：`rust/src/sema/stmt.rs`, `rust/src/backend/codegen_fn.rs`

---

### 3. `?.` 安全导航 + `??` 空合并（Groovy）

**来源**：Groovy `user?.profile?.name ?? "guest"`。

**Before（ax 现状）**：
```ax
string name = "guest"
if (user != NULL) {
    if (user->profile != NULL) {
        name = user->profile->name
    }
}
```

**After（可选语法糖）**：
```ax
var name = user?.profile?.name ?? "guest"
```

**C11 降级**：
```c
string name = NULL;
if (user != NULL) {
    string p = user->profile;
    if (p != NULL) {
        name = p->name;
    }
}
if (name == NULL) {
    name = ax_str_lit("guest");
}
```

**涉及文件**：`rust/src/sema/expr.rs`, `rust/src/backend/codegen_expr.rs`

---

### 4. 元组解构与值交换 `a, b = b, a`（Python）

**来源**：Python `a, b = b, a`。

**Before（ax 现状）**：
```ax
int tmp = a
a = b
b = tmp
```

**After（可选语法糖）**：
```ax
a, b = b, a
```

多返回值解包：
```ax
var (ok, val) = map_get(m, "key")
```

**C11 降级**：
- 交换：编译器插入临时变量 `int t0 = a; a = b; b = t0;`
- 解构：展开为逐字段/逐元素赋值。

**涉及文件**：`rust/src/sema/stmt.rs`

---

### 5. 范围推导式 `[expr for x in range if cond]`（Python）

**来源**：Python 列表推导式。

**Before（ax 现状）**：
```ax
int[] squares = []
for i in 0..10 {
    if i % 2 == 0 {
        squares.push(i * i)
    }
}
```

**After（可选语法糖）**：
```ax
var squares = [i * i for i in 0..10 if i % 2 == 0]
```

**C11 降级**：
- 展开为 `for` 循环 + `push`，由编译器自动生成临时数组和循环体。

**涉及文件**：`rust/src/sema/expr.rs`, `rust/src/backend/codegen_expr.rs`

---

### 6. `static if` 编译期条件（D）

**来源**：D `static if (cond) { ... }`。

**Before（ax 现状）**：
```ax
#[cfg(debug)]
func log(string msg) { io.writeLine(msg) }
#[cfg(release)]
func log(string msg) { }
```

**After（可选语法糖）**：
```ax
static if (debug) {
    func log(string msg) { io.writeLine(msg) }
} else {
    func log(string msg) { }
}
```

**C11 降级**：
- 单态化/代码生成阶段直接剪枝不满足条件的分支，不生成对应 C 代码。

**涉及文件**：`rust/src/sema/stmt.rs`, `rust/src/backend/codegen_fn.rs`

---

### 7. `scope(failure)` / `scope(success)`（D）

**来源**：D `scope(failure)` / `scope(success)`。

**Before（ax 现状）**：
```ax
// 只有 defer，无法区分成功/失败退出
defer cleanup(tx)
```

**After（可选语法糖）**：
```ax
scope(exit)   { cleanup(tx); }      // 等价于当前 defer
scope(failure){ rollback(tx); }     // 仅 panic/错误退出时执行
scope(success){ commit(tx); }       // 仅正常到达作用域末尾时执行
```

**C11 降级**：
- `scope(exit)` → `goto cleanup` + `cleanup:` 标签。
- `scope(failure)` → 在 `catch`/panic 路径前插入清理。
- `scope(success)` → 在作用域正常末尾插入清理。

**涉及文件**：`rust/src/sema/stmt.rs`, `rust/src/backend/codegen_fn.rs`

---

### 8. `in` / `out` / `ref` 参数修饰（D）

**来源**：D `in x`（只读引用）、`out x`（仅输出）、`ref x`（可读写引用）。

**Before（ax 现状）**：
```ax
func process(data: &Buffer, result: &mut int) { ... }
```

**After（可选语法糖）**：
```ax
func process(in data: &Buffer, out result: &mut int) { ... }
```

- `in`：调用方保证不修改，编译器可做只读优化。
- `out`：函数入口不读取，出口必须写入（编译器可检查）。
- `ref`：可读写引用（等价于现有 `&mut`）。

**C11 降级**：
- 语义阶段标记参数属性，C 层生成 `const` 指针或普通指针，无运行时开销。

**涉及文件**：`rust/src/sema/expr.rs`, `rust/src/backend/codegen_expr.rs`

---

### 9. FFI 链式声明 `extern "C" int f(...)`（Groovy/D）

**来源**：Groovy/D 简化的外部函数声明。

**Before（ax 现状）**：
```ax
extern "C" {
    int puts(string s);
    int atoi(string s);
}
```

**After（可选语法糖）**：
```ax
extern "C" int puts(string s)
extern "C" int atoi(string s)
```

**C11 降级**：
- 解析器将两种写法归一为相同 AST，代码生成不变。

**涉及文件**：`rust/src/sema/parse.rs`

---

## 三、落地建议顺序

| 优先级 | 特性 | 推荐落地时机 | 原因 |
|--------|------|-------------|------|
| **P0** | `var` 局部类型推断 | 立即 | 实现简单，用户收益直接，无新语法歧义 |
| **P0** | FFI 链式声明 | 立即 | 解析器微改，零语义风险 |
| **P0** | 元组解构与交换 | 立即 | 元组已有基础，仅语法层展开 |
| **P1** | `?.` / `??` 空安全 | 下一版 | 需 nullable 类型系统配合，中等工作量 |
| **P1** | 作用域自动释放 | 下一版 | 需与 `VarState` 所有权追踪深度集成，避免双释放 |
| **P1** | `static if` 编译期条件 | 下一版 | 需单态化阶段支持剪枝 |
| **P2** | `scope(failure/success)` | 后续 | 错误处理路径复杂，需 panic 机制配合 |
| **P2** | `in`/`out`/`ref` 参数修饰 | 后续 | 需借用检查器细化，牵一发而动全身 |
| **P2** | 范围推导式 | 后续 | 需新增表达式语法 + 循环展开，工作量最大 |

---

## 四、不可违反的铁律（跨项目生效）

1. **所有生成的 C 代码必须是标准 C11**，禁 `__int128`、`__builtin_*`、`__attribute__`、`statement expressions` 等 GNU/Clang 扩展。
2. `if/while/switch/match` 后严禁 `(`（保持现有 ax 语法风格）。
3. 内存模型不变：无运行时 GC，显式管理；`arena(ar){}` 只是把手动 `free` 变成编译器自动插入，运行时语义一致。
4. Git 提交按文件名逐个 `git add`，严禁 `git add -A`；`.workbuddy/` 不入库。

---

## 五、后续决策模板

对每一项落地前，建议填写：

| 决策项 | 内容 |
|--------|------|
| 特性名称 | 例如：`var` 类型推断 |
| 是否采纳 | ✅ / ❌ / 🔄 |
| 采纳版本 | 例如：0.0.33 |
| 语法示例 | Before / After 代码 |
| C11 降级说明 | 一句话描述如何翻译为 C |
| 测试用例 | `tests/core/run/xxx.ax` + `.out` |
| 涉及文件 | 列出需要修改的 Rust 源文件 |

---

文档位置：`D:/Project/axlang/axlang_syntax_extension_proposal.md`
