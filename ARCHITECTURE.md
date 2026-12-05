# axlang 编译器架构文档（ARCHITECTURE.md）

本文档是 axlang 编译器（axc）的接手指南与架构总览。所有 ax 语法示例、关键词、CLI 参数、类型名、错误码、内建函数签名均以 `rust/src/` 实际源码为真相源；文档中的 ax 示例必须可通过 `axc check` 验证（退出码 0）。

---

## 1. 项目概览

axlang 是一门静态类型编译型语言，编译器由 Rust 实现，单 exe 约 1.1 MB，零运行时依赖。生成标准 C11 代码，由系统 gcc 编译，不使用任何 GNU/Clang 扩展（`__int128`、`__builtin_*_overflow`、`__attribute__` 等），以便跨平台编译。

```
axc (Rust) → C11 源码 → gcc → 可执行文件
```

运行时库 `axc/rtc/axrt.{h,c}` 提供字符串、十进制定点（decimal 128 位）、数组、map、控制台 UTF-8 等原语，生成代码 `#include "axrt.h"` 并链接它。

---

## 2. 四条铁律（不可违反）

1. **无运行时 GC**：无 GC 线程、无引用计数、无自动内存回收；内存显式分配/释放（malloc/free、arena、defer），所有权在编译期完成（move 置零源变量）。
2. **标准 C11**：生成的 C 代码仅使用 C11 特性，不得出现 GNU/Clang 扩展。
3. **编译期所有权**：每块内存同一时间只有一个主人，借用检查在编译期严查，零运行时开销（E7001~E7012）。
4. **字段与方法声明语法**：仅支持 `Type name;`，不支持 `name: Type;` 或 `var name: Type = ...`。

---

## 3. 编译器模块划分

| 模块 | 路径 | 职责 |
|------|------|------|
| 入口 | `rust/src/main.rs` | 程序入口 + crate 级导览（pipeline、模块职责、退出码契约） |
| CLI | `rust/src/cli.rs` | 子命令（check/build/run）、C 编译、执行、退出码、运行时目录探测 |
| 诊断 | `rust/src/diag.rs` | 诊断收集 + 文本/JSONL 输出（排序键 path,line,col,code） |
| 类型系统 | `rust/src/types.rs` | 类型表示、规范化、可赋值性，单一入口点 |
| 词法 | `rust/src/frontend/lexer.rs` | 词法分析，39 个关键字（后加 extern/unsafe/exit 等共 44 个），三类字符串 + 插值片段化，码点计列 |
| 语法 | `rust/src/frontend/parser.rs` | 语法分析（nl/expect_term 划分，G-10…G-16 解析与恢复） |
| AST | `rust/src/frontend/ast.rs` | AST 节点定义 + `--dump=ast` 序列化 |
| 语义 | `rust/src/sema/mod.rs` | Sema 主类与公共入口，语义槽 `slots: HashMap<u32, Slot>` |
| 语句语义 | `rust/src/sema/stmt.rs` | 语句级检查（含 try/catch） |
| 表达式语义 | `rust/src/sema/expr.rs` | 表达式级检查、coerce、常量求值入口、`module_sig` |
| 成员访问 | `rust/src/sema/member.rs` | 成员访问、方法调用、match、常量求值 |
| 递归检测 | `rust/src/sema/recursion.rs` | Scheme A 线性递归（累加器）、Scheme B 多递归（显式栈）、Scheme B 扩展（互递归显式栈） |
| 后端主类 | `rust/src/backend/mod.rs` | C11 代码生成主类（程序级结构、main 包装、运行时拼接、`gen_func`/`gen_func_with_acc`/`gen_func_with_stack`/`gen_func_with_mutual_stack`） |
| 语句代码生成 | `rust/src/backend/codegen_fn.rs` | 语句级生成（defer/try/catch 展开） |
| 表达式代码生成 | `rust/src/backend/codegen_expr.rs` | 表达式级生成 + match |

---

## 4. 关键字与内建模块

### 4.1 关键词（KEYWORDS，共 44 个）

`rust/src/frontend/lexer.rs` `KEYWORDS` 数组（按声明顺序）：

```
var, const, class, struct, interface, extend,
implement, override, parent, this, enum, type,
if, else, for, while, in, match, switch, case, default, return,
try, catch, finally, throw, defer, import, public, protected, private,
static, new, as, break, continue, constructor,
extern, unsafe,
abstract,
export,
final,
ref,
is,
true, false, null
```

### 4.2 内建模块（INTERNAL_BUILTINS，共 8 个）

`rust/src/sema/mod.rs` `INTERNAL_BUILTINS`，这些模块无法用纯 ax 语法独立实现，长期保留在编译器 Rust 端内建，不涉及 `axc/std/` 下的任何 `.ax` 源码，与标准库模块互斥：

```
db, errors, fmt, log, maps, reflect, sort, unique
```

- **db**：数据库驱动（`db.query`，planned 状态）
- **errors**：编译器内建错误原语（`errors.new`/`errors.is`/`errors.as`，对应 axlang `result<T>`、`try/catch`、`throw` 语言核心功能，必须编译器内建支持）
- **fmt**：格式化输出（`fmt.print`/`fmt.println`/`fmt.printf`，与内建 `print`/`println` 同实现）
- **log**：日志（`log.print`/`log.printf`/`log.fatal`）
- **maps**：Map 集合工具（`maps.*`）
- **reflect**：运行时类型反射（`reflect.typeOf`/`reflect.numField`，零运行时开销）
- **sort**：排序原语（`sort.ints`/`sort.strings`/`sort.float64s` 等，数组按 mut 引用传递，避免 E7001）
- **unique**：唯一句柄（`unique.Handle[T]`）

### 4.3 标准库模块（STDLIB_MODULES，共 48 个）

用 ax 语法编写，预转译为标准 C，随编译器发布，通过 gcc 参与编译。模块名以 `std.` 前缀开头，如 `std.string`、`std.file`、`std.io`、`std.strconv`、`std.math.big` 等。`BUILTIN_MODULES` 已清空（长度为 0），不保留单段兼容别名。

#### 实现模式

标准库模块采用两种实现模式，按 `stdlib-plan.json` 中的 `impl` 字段标注：

| 模式 | 说明 | 适用场景 | 示例 |
|------|------|----------|------|
| `pure_ax` | 纯 ax 语法实现，无 `extern "C"`，无需修改编译器 Rust 源码 | 纯算法、字符串工具、集合操作等无系统依赖模块 | `std.math.big`、`std.hash`、`std.errors`、`std.encoding.base32`、`std.unicode.utf8`、`std.iter` |
| `c_wrapper` | ax 层仅做 `extern "C"` 声明 + 薄包装，真实逻辑在 C 层（axrt） | 依赖系统 API（文件、网络、进程）或性能极其敏感模块 | `std.csv`、`std.slices`、`std.flag`、`std.net.http`、`std.os.exec`、`std.encoding.xml` |

#### 实现方式选择原则

标准库模块的实现方式遵循以下原则：

1. **C 原语实现的位置**：C 原语包装型模块的 C 层实现位于 `axc/rtc/` 目录（如 `axrt_hash.c`、`axrt_str.c`），是运行时 C 源码，预编译为 `.o` 缓存，**不在编译器 Rust 源码中**。编译器 Rust 源码只负责模块签名注册（`module_sig()`、`INTERNAL_BUILTINS`、`STDLIB_MODULES`）和 C 代码生成映射。

2. **是否设计为编译器内建**：只有**语言核心运行时功能**（无法用纯 ax 语法独立实现的，如 `result<T>`、`try/catch`、`throw`、`db.query`、`fmt.print`、`sort.ints`）才设计为编译器内建（`INTERNAL_BUILTINS`）。普通标准库功能一律作为 `STDLIB_MODULES` 模块，通过 `import std.xxx` 导入使用。

3. **纯 ax 实现优先**：纯算法、字符串工具、集合操作等无系统依赖的模块，优先用纯 ax 实现（无 `extern "C"`，无需修改编译器 Rust 源码），以保持功能纯粹性和结构合理性。

4. **C 原语包装作为补充**：需要调用 axrt 原语（内存、字符串底层操作）、系统 API（文件、网络、进程）、或性能极其敏感的模块，才采用 C 原语包装型（ax 层 `extern "C"` + C 层 axrt 原语）。

`errors` 模块为特例：axlang 的错误系统（`result<T>`、`try/catch`、`throw`）是语言核心功能，`errors.new/is/as` 必须由编译器内建支持，因此 `errors` 列入 `INTERNAL_BUILTINS`；同时 `std.errors.ax` 作为薄包装层，直接调用 `errors.new/is/as`，无需 `extern "C"`。

`INTERNAL_BUILTINS`（`db`, `errors`, `fmt`, `log`, `maps`, `reflect`, `sort`, `unique`）为编译器 Rust 端内建，无 ax 源码，与标准库模块互斥。

---

## 5. 所有权与借用规则（§5.5）

借鉴 Rust 所有权与借用：每块内存同一时间只有一个主人，别人只能借，编译器编译期严查，零运行时开销。

- **VarState**：Live / Moved
- **borrow 标记**：`Some("mut")` / `Some("const")` / `None`
- **诊断码**：E7001~E7012（E7003 已移除，`&` 不再被拦截为返回值/赋值/容器存储；E7011 禁止 `return &local` 悬垂指针；E7012 要求解引用操作数为 `Ptr(T)`）
- **指针类型** `TyS::Ptr(T)`：`int*`、`string*` 等，`*` 作为类型后缀
- **`Expr::AddrOf` / `Expr::Deref`**：`&x` 取地址、`*p` 解引用，`*` 可作语句行首（`*p = 200`）
- **`&x` 一等公民**：可赋给变量（`int* p = &x`）、作为函数参数（`foo(&x)`）、作为返回值（`return &global`）

---

### 5.6. `ax_str` 运行时所有权契约（0.0.32 起）

`ax_str` 是 `{ const uint8_t* p; int64_t len; }` 的值类型视图，运行时存在三种形式，仅凭 `p` 无法判断是否可释放，因此引入**自有缓冲区登记表**（`axrt_str.c` 开放寻址哈希表）作为 `ax_str_free` 的安全网：

| 形式 | 来源 | 是否登记 | `ax_str_free` 行为 |
|------|------|---------|------------------|
| 字面量 | `AX_S("...")` 宏 | 否（只读段） | 空操作（绝不 free） |
| 堆分配 | `ax_str_from_bytes` / `ax_str_from_cstr` | 是（分配时登记） | 注销 + `ax_free` 缓冲区，置 `s` 为空 |
| 视图 | `ax_str_at` / 字段 / 索引 / 切片 | 否（指向他人缓冲区） | 空操作（绝不 free 他人内存） |

**登记表规则**：
- `ax_str_from_bytes`/`ax_str_from_cstr` 分配堆缓冲区后立即 `ax_str_owned_remember(p)` 登记
- `ax_str_free(s)` 只在登记表中查到 `s.p` 时才 `ax_free(p)`，未登记（字面量/视图）直接空操作
- 释放后把 `s.p = NULL, s.len = 0`，重复 free 与同一缓冲区的其他视图再 free 都是空操作
- `ax_free` 统一走 `ax_str_owned_forget` 注销，任何释放路径都不会在表里留下悬空登记
- `arena.adopt` 收养的块同样注销（改由 arena 统一释放，`free(s)` 对它退化为空操作）
- 表内部使用裸 `malloc/free`（分配器元数据），不能走 `ax_alloc`/`ax_free`，避免持锁路径重入自锁

**codegen 层零泄漏保证**（由编译器自动落实，ax 层代码无需手动调用 `ax_str_free`）：
1. **变量赋值 / 容器元素入存**：对 `string` 源发 `ax_str_dup` 深拷贝，源与目标各持独立缓冲，作用域 drop 互不影响（空串/空视图原样返回）
2. **局部 string 离开作用域**：自动 `ax_str_free`（defer 栈，`break/continue/return` 提前退出路径同样触发）
3. **语句级未消费临时**（被丢弃的表达式结果）：即时释放
4. **移动语义**：`move` 后源变量置零（`emit_zero`，`p = NULL; len = 0`），防止作用域 drop 与新所有者双重释放
5. **被移动的变量再次使用**：报 `E7001`（所有权已转移）

**ax 语言层语义**：`string` 是 copy 类型，赋值/参数传递/容器存储都执行深拷贝，调用方与被调方各持独立缓冲，互不影响。无运行时 GC，无引用计数，所有权在编译期通过 VarState/borrow 严查，零运行时开销。

### ax_str 自动回收（等效 GC）行为

axlang 跨项目铁律明确禁止运行时 GC（无 GC 线程、无引用计数、无自动内存回收），但 ax_str 通过**编译期所有权分析 + 运行时登记表 + 作用域退出自动释放**，实现了与 GC 等效的内存安全和无泄漏保证，且零运行时开销、无 STW、无引用计数开销：

| 回收场景 | 触发时机 | 具体行为 | 对应机制 |
|---------|---------|---------|---------|
| 局部 string 离开作用域 | 块正常出口 / `break` / `continue` / `return` | 自动 `ax_str_free(s)` | codegen `defer` 栈（`emit_defers_from`） |
| 语句级未消费临时 | 被丢弃的表达式结果（如 `foo(bar())` 中 `bar()` 的返回串） | 表达式求值后即时释放 | `simple()` Phase 3 语句级 temp release |
| 变量被 move | `move` 赋值或函数参数 move | 源变量置零 `p = NULL; len = 0` | `emit_zero()`，防止旧值被再次释放 |
| 被移动变量再使用 | move 后读取/再次 move / 再次 close | 编译期报 `E7001` | sema VarState Moved 检查 |
| 字面量 / 视图 free | 任何 `ax_str_free` 对未登记指针 | 空操作（绝不 free） | 登记表 `ax_strreg_take` 未命中 |
| 重复 free | 同一缓冲区被两次 `ax_str_free` | 第二次空操作 | 释放后置 `s.p = NULL`，墓碑机制 |
| arena 收养的块 | `ax_arena_adopt` 收养后 | `free(s)` 退化为空操作，由 arena 统一释放 | `ax_str_owned_forget` 注销 |

**与传统 GC 的对比**：
- 传统 GC：运行时扫描堆、引用计数、标记清理，有 STW 和 CPU/内存开销
- axlang ax_str：编译期 VarState/borrow 严查所有权，运行时仅在分配/释放时各一次 O(1) 登记表操作，释放时机由编译器在作用域边界确定，无运行时扫描、无引用计数、无 STW

**登记表安全网**：开放寻址哈希表记录所有由 `ax_str_from_bytes`/`ax_str_from_cstr` 分配的堆缓冲区指针。`ax_str_free` 只释放登记在册的块，字面量（只读段）与视图（指向他人缓冲区）不在册，调用为空操作，绝不会 `free` 错内存。表内部使用裸 `malloc/free`（分配器元数据），不走 `ax_alloc`/`ax_free`，避免持锁路径重入自锁。

---

## 6. 模块与可见性

- 一个 `.ax` 文件 = 一个模块，模块路径即目录结构（`import a.b` → 入口文件同目录的 `a/b.ax`）
- 支持 `import mod` / 具名导入 `mod.{a, b}` / `as` 别名
- 文件内符号默认私有，`public` 导出；未导出被引用报 `E3030`
- 循环导入编译错误（`E3026`）；非入口文件声明 `main` 报 `E3028`
- 裸类型名支持三段以上模块路径（`shop.model.Product`），按最长视图匹配、末段为类型名
- `import` 默认绑定末段短名；`as` 独占；短名冲突报 `E3040`

---

## 7. 诊断与多语言

- 错误文案支持英文与中文：`--lang=en|zh` / 环境变量 `AXC_LANG` / 工作目录 `axc.toml`（顶层 `lang = "zh"`），默认英文
- 全部报错调用点改写为 `(code, tok, rule, zh模板, &[实参])` 签名，实参与模板分离
- `docs/ERRORS.md` 由 `tools/gen_errdoc.py` 生成（多语言错误清单，含中文/英文释义与出处 rule）
- `docs/STDLIB.md` 由 `tools/gen_stdlib_doc.py` 从 sema 内建签名表自动抽取

---

## 8. 非尾递归自动转迭代（架构 §8）

本节描述 axlang 如何将非尾递归函数自动转换为迭代形式，避免 C 栈溢出。实现分三个方案，按覆盖范围从窄到广：

### 8.1 方案 A：累加器自动引入（Accumulator Auto-Introduction）

**适用范围**：线性递归（每条执行路径最多一个直接递归调用，递归调用在算术表达式中，不涉及所有权转移的参数）。

**核心思想**：自动引入累加器参数，将线性递归重写为尾递归，复用现有尾递归优化（TCO）。

**示例** `fact(n) = n * fact(n-1)`：

```ax
// 原代码（非尾递归）
int fact(int n) {
    if n <= 1 { return 1 }
    return n * fact(n - 1)
}

// 转换后（尾递归 + 累加器，由编译器自动生成）
int fact(int n) {
    return fact_acc(n, 1)
}
int fact_acc(int n, int acc) {
    if n <= 1 { return acc }
    return fact_acc(n - 1, n * acc)  // 尾递归 → TCO 自动转为 while 循环
}
```

**数据结构**：`AccTransform` 存入 `FuncInfo.acc_transform`，包含 `acc_name`、`acc_func_name`、`acc_ty`、`base_cond_id`、`base_expr_id`、`rec_arg_ids`、`other_side_id`、`binop_op`、`rec_is_left`。

**代码生成**：`gen_func_with_acc` 生成原函数 wrapper（`return f_acc(params..., init_acc);`）和辅助尾递归函数 `f_acc`，TCO 自动将其转为 `while(1)` 循环。

**限制**：不覆盖多递归调用（`fib(n-1) + fib(n-2)`）、递归调用在循环体中、涉及数组/对象参数的 move、函数有 defer 或 try/catch/finally。

---

### 8.2 方案 B：多递归显式栈转换（Explicit Stack, 单函数多递归）

**适用范围**：单函数内包含 ≥2 个直接递归调用的多递归模式，如斐波那契 `fib(n-1) + fib(n-2)`。

**核心思想**：将函数体重写为 `while(1) + switch(stage)` 状态机，使用显式栈 `Frame stack[1024]` 模拟调用栈，避免 C 栈溢出。

**示例** `fib(n)`：

```ax
int fib(int n) {
    if n <= 1 { return n }
    return fib(n - 1) + fib(n - 2)
}
```

**数据结构**：`MultiRecTransform` 存入 `FuncInfo.multi_rec_transform`，包含 `base_cond_id`、`base_expr_id`、`rec_sites`（`Vec<RecSite>`，按求值顺序）、`ret_ty`、`tmp_count`。

`RecSite` 字段：`enter_stage`、`return_stage`、`arg_ids`、`save_to_tmp`、`tmp_idx`、`combine_op`、`combine_left_tmp`。

**代码生成**：`gen_func_with_stack` 生成单函数显式栈版本。栈帧字段为 `p0..pN`（参数，`int64_t`）、`stage`、`tmp0..tmpN`，字段间用 `;` 分隔。生成的 C 代码形态：

```c
static int fib(int n) {
    typedef struct { int64_t p0; int stage; int tmp0; } Frame;
    Frame stack[1024];
    int sp = 0;
    int result = 0;
    stack[sp++] = (Frame){ .p0 = n, .stage = 0, .tmp0 = 0 };
    while (sp > 0) {
        Frame *f = &stack[sp - 1];
        switch (f->stage) {
        case 0:
            if (f->p0 <= 1) { result = f->p0; sp--; break; }
            f->stage = 1;
            stack[sp++] = (Frame){ .p0 = f->p0 - 1, .stage = 0, .tmp0 = 0 };
            break;
        case 1:
            f->tmp0 = result;
            f->stage = 2;
            stack[sp++] = (Frame){ .p0 = f->p0 - 2, .stage = 0, .tmp0 = 0 };
            break;
        case 2:
            result = f->tmp0 + result;
            sp--;
            break;
        }
    }
    return result;
}
```

**stage 编号**：stage 0 为基准检查 + 进入第 0 个调用；stage 1..k-1 为前一个调用返回后保存到 tmp、进入下一个调用；stage k 为最后一个调用返回后合并结果、`sp--`。

**限制**：当前仅支持二元表达式中左右操作数均为递归调用的模式；函数有 defer/try 时不转换；参数和返回值必须为标量。

---

### 8.3 方案 B 扩展：互递归显式栈转换（Mutual Recursion, ≥2 函数环）

**适用范围**：≥2 个函数构成的互递归强连通分量（SCC，大小 ≥ 2），包括：
- **≥3 函数互递归环中单函数多站点调用**（如 `f1` 在 3 函数环中同时调用 `f2` 和 `f3`，形如 `return f2(n-1) + f3(n-1)`）
- **互递归中混合自递归和互递归**（环中某函数既调用自身又调用环内其他函数，形如 `return f1(n-1) + f2(n-1)`）

**核心思想**：将互递归环中的所有函数合并为一个统一的 `while(1) + switch(stage)` 状态机：
- **外层 `switch (f->func_id)`** 按函数索引分派
- **内层 `switch (f->stage)`** 按阶段执行各函数逻辑
- **所有函数共享 `Frame stack[1024]`**，跨帧返回通过 `ret_func_id`/`ret_stage` 恢复调用者帧

**检测**：`detect_mutual_recursion` 在 `Sema::run()` 中所有 `check_func` 完成之后、结构体递归检查之后调用。使用 Tarjan 算法找出所有大小 ≥ 2 的强连通分量，对每个 SCC 检查每个函数是否有基准情况（`if cond { return base; }`）和对环内函数的调用站点。

**`collect_callee_fids` 与 `collect_mut_rec_sites_from_expr` 的回退查找**：在 `detect_mutual_recursion` 阶段 `res_of(callee.id)` 可能返回 `None`（因 `skey` 依赖 `cur_inst`，在 `run()` 结束时与 `check_func` 阶段不同），已通过 `func_by_name` + Path segs 回退查找解决。

**数据结构**：`MutualRecTransform` 存入环内每个函数的 `FuncInfo.mutual_rec_transform`，包含：

| 字段 | 类型 | 说明 |
|------|------|------|
| `func_ids` | `Vec<usize>` | 环内函数 fid 列表（按检测顺序，索引 0 为入口函数） |
| `base_cond_ids` | `Vec<u32>` | 每个函数的基准情况条件表达式节点 id |
| `base_expr_ids` | `Vec<u32>` | 每个函数的基准情况返回表达式节点 id |
| `rec_sites_per_func` | `Vec<Vec<MutRecSite>>` | 每个函数的调用站点（按函数索引对齐，站点内按求值顺序） |
| `ret_ty` | `Ty` | 返回类型（环内所有函数必须相同） |
| `param_count` | `usize` | 每个函数的参数数量（环内函数假设同签名） |
| `tmp_count` | `usize` | 需要的 tmp 字段总数（取各函数所需 tmp 最大值） |

`MutRecSite` 字段：`enter_stage`、`return_stage`、`target_func_idx`、`target_fid`、`arg_ids`、`save_to_tmp`、`tmp_idx`、`combine_op`、`combine_left_tmp`。

**`assign_mutual_stages`**：为每个站点分配 stage、tmp_idx、combine 字段，每个函数独立编号 stage（stage 0 为基准检查 + 进入第一个调用，stage k 为最后一个站点返回后合并）。`tmp_count` 必须在 `assign_mutual_stages` 之后计算，因为 `save_to_tmp` 才在那里被设置。

**代码生成**：`gen_func_with_mutual_stack` 为每个环内函数生成一份完整的状态机（函数签名保持不变，外部调用无感知），仅初始 `func_id` 不同（等于该函数在环内的索引 `entry_idx`）。环内互相调用通过压栈/出栈实现，不通过 C 函数调用，从而避免栈溢出。

栈帧 `Frame` 结构体字段（字段间用 `;` 分隔）：

```c
typedef struct {
    int func_id;
    int64_t p0;          // 第 0 个参数（pv(name) 映射，如 p_n）
    int64_t p1;          // 第 1 个参数
    // ... 更多参数 ...
    int stage;
    int64_t tmp0;        // 第 0 个 tmp 字段（如需要）
    // ... 更多 tmp 字段 ...
    int ret_func_id;     // 调用者函数索引（-1 表示外部入口）
    int ret_stage;       // 调用者 stage
} Frame;
```

`pv(name)`：`format!("p_{}", san(name))`，将参数名映射为 C 结构体字段名（如 `p_n`、`p_result`）。

生成的 C 代码形态（以 even/odd 互递归为例）：

```c
static int even(int n) {
    typedef struct { int func_id; int64_t p0; int stage; int64_t tmp0; int ret_func_id; int ret_stage; } Frame;
    Frame stack[1024];
    int sp = 0;
    int result = 0;
    stack[sp++] = (Frame){ .func_id = 0, .p0 = n, .stage = 0, .tmp0 = 0, .ret_func_id = -1, .ret_stage = 0 };
    while (sp > 0) {
        Frame *f = &stack[sp - 1];
        switch (f->func_id) {
        case 0: switch (f->stage) {
            case 0:
                if (f->p0 <= 0) { result = 1; if (f->ret_func_id >= 0) { ... } else { sp--; } break; }
                f->stage = 1;
                stack[sp++] = (Frame){ .func_id = 1, .p0 = f->p0 - 1, .stage = 0, .tmp0 = 0, .ret_func_id = 0, .ret_stage = 1 };
                break;
            case 1:
                f->tmp0 = result;
                f->stage = 2;
                break;
        } break;
        case 1: switch (f->stage) {
            case 0:
                if (f->p0 <= 0) { result = 0; ... }
                f->stage = 1;
                stack[sp++] = (Frame){ .func_id = 0, .p0 = f->p0 - 1, .stage = 0, .tmp0 = 0, .ret_func_id = 1, .ret_stage = 1 };
                break;
            case 1:
                // result = result (odd(n) = even(n-1)，直接返回)
                if (f->ret_func_id >= 0) { ... } else { sp--; }
                break;
        } break;
        }
    }
    return result;
}
```

**关键修正点**（与源码一致）：
1. C 结构体字段分隔符为 `;`（`frame_fields.join("; ")`，而非 `, `）
2. stage 0 的“进入第一个调用”改为 `if/else` 结构：基准情况返回后不再落入压栈逻辑（之前缺 `else` 导致死循环）
3. 硬编码的 `"result"` 改为 `result_name`（`p_result`，即 `pv("result")`），修复 `f->tmp0 = result` 编译错误
4. 递归调用帧字段从 `.p{j}` 改为 `.pv(name)`（使用原始参数名，避免 `p_n` 与 `p0` 不一致）
5. `tmp_count` 计算移至 `assign_mutual_stages` 之后，确保 `save_to_tmp` 已设置，Frame 正确生成 `tmp0..tmpN` 字段
6. Binary 分支 borrow 冲突修复：先在不可变借用下统计 `tmp_count_before`，再执行 `sites.last_mut()` 可变借用设置 `combine_op` 和 `combine_left_tmp`

**测试**：
- `tests/run/mutual_recursion_multi_site_pass.ax/.out`：3 函数环中单函数多站点调用（f1 同时调用 f2 和 f3）
- `tests/run/mutual_recursion_mixed_pass.ax/.out`：f1 既自递归又互递归的混合测试

---

## 9. 文件布局（发布包 `dist/`）

```
axc.exe              编译器可执行文件（dist/ 根目录）
gcc/bin/             平台随发的 gcc（Windows 为 gcc.exe），axc 优先在此查找，未找到回落到 $PATH
axc/rtc/              C 运行时源码（axrt.h、axrt_core.c、axrt_str.c、axrt_file.c、axrt_json.c、axrt_os.c、axrt_sync.c、axrt_atomic.c、axrt_time.c、axrt_strconv.c、axrt_csv.c、axrt_decimal.c、axrt_filepath.c、axrt_rand.c、axrt_sort.c 等）
axc/lib/             标准库 C 层桥梁
  axc_stdlib.h       ax 层与 rt 层唯一桥梁头文件（置于 lib/ 根目录，不得放入 src/）
  lib/src/           预转译 .c（由 lib_gen_dir() 返回，直接 join 文件名，禁止重复嵌套 "generated"）
  lib/obj/           预编译 .o + .hash（由 lib_obj_dir() 返回）
axc/std/             标准库 ax 源码文件（io.ax、json.ax、os.ax、strconv.ax、math.ax、errors.ax、string.ax、file.ax、sync.ax、atomic.ax 等）
```

`cargo build --release` 完成后，复制 `axc.exe` 到 `dist/`，并将 `rt/`、`std/`、`lib/` 文件复制到 `dist\axc\`，确保 `dist/` 可独立运行；复制后需验证 `dist/axc.exe` 可正常运行。`dist/axc/lib/src/` 与 `dist/axc/lib/obj/` 中的 .c 和 .o 必须一一对应，缺失任一者会导致链接失败或 dist 不可独立运行。

---

## 10. 测试体系

```
tests/runtests.py    §16 测试驱动（auto-detects compiler）
tests/lex/           词法测试（11 个）
tests/parse/         语法测试（10 个）
tests/sema/          语义测试（31 个，E1xxx/E2xxx/E3xxx/E4xxx 等诊断码）
tests/own/           所有权/借用测试（5 个，E7001~E7012）
tests/run/           端到端运行测试（46 + 44 .out，含基础语法、标准库模块、flow/switch、多递归、互递归等）
tests/mod/           多文件模块测试（4 个子目录：Mod-Basic/Mod-Cycle/Mod-Builtin/Mod-NegImport）
samples/             12 个 .ax 示例（01_hello 到 12_purenothrow，全部使用短名调用）
```

全量回归基线（v0.0.29 编译器）：**179/191 通过，12 跳过，0 失败**。

测试文件示例（互递归相关）：
- `tests/run/mutual_recursion_multi_site_pass.ax/.out`
- `tests/run/mutual_recursion_mixed_pass.ax/.out`

---

## 11. 版本策略

- 雏形期从 **0.0.1** 起步，每达成一个里程碑 +0.0.1
- **1.0 及以上永远保留给语法冻结**（语言设计不再做破坏性变更）之后
- 阶段进位条件见本文档；版本历史详见 `CHANGELOG.md`
- 文档与代码同步：版本升级需同步更新 `CHANGELOG.md`、`ARCHITECTURE.md` §8
- 文档生成铁律：编译器源码为真相源；所有 ax 语法示例、关键词、CLI 参数、类型名、错误码、内建函数签名以 `rust/src/` 实际源码为准；所有示例必须 `axc check` 验证通过；命名风格统一为 camelCase

---

## 12. 相关文档

| 文档 | 内容 |
|------|------|
| `CHANGELOG.md` | 版本变更记录（Keep a Changelog 格式） |
| `docs/NON_TAIL_RECURSION_TO_ITERATION_DESIGN.md` | 非尾递归自动转迭代设计方案（方案 A/B/C 对比、实施路径） |
| `docs/GTS-DESIGN.md` | 泛型类型擦除共享设计文档 |
| `docs/ERRORS.md` | 多语言错误清单（由 tools/gen_errdoc.py 生成） |
| `docs/STDLIB.md` | 内置库与标准库说明（由 tools/gen_stdlib_doc.py 生成） |
| `README.md` | 使用说明、构建、结构、测试、标准库 |
| `README.zh.md` | 中文版自述 |
| `axlang语言详细说明书.md` | 语言详细规格说明 |
