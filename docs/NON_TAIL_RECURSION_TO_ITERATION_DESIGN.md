# axlang 非尾递归自动转迭代设计方案

## 1. 现状与问题

### 1.1 当前 TCO 实现（已落地）

编译器在 `rust/src/backend/codegen_fn.rs` 中实现了直接尾递归优化：

- `has_tail_recursion` 标记：`body()` 调用 `detect_tail_recursion()` 检测函数体内是否存在对自身的直接尾递归调用（`return self_name(args)`）。
- 若检测到，函数体被包装在 `while (1) { ... }` 中。
- `return_stmt()` 拦截尾递归返回，改写为“参数重绑 + `continue`”，跳回循环开头。
- TCO 禁用条件：`try_stack` 非空（try/catch/finally）或 `defers` 非空（defer 语句）。

### 1.2 局限性

当前 TCO 只处理**直接尾递归**，即递归调用必须出现在 `return` 语句的值位置，且没有任何后续运算。以下常见模式**不被优化**：

```ax
// 非尾递归：递归调用后还有乘法运算
int fact(int n) {
    if n <= 1 { return 1 }
    return n * fact(n - 1)   // fact 调用后还要 * n
}

// 非尾递归：双递归调用
int fib(int n) {
    if n <= 1 { return n }
    return fib(n - 1) + fib(n - 2)  // 两个递归调用
}

// 非尾递归：递归调用在 if/else 分支中，非 return 直接位置
int search(int[] arr, int target, int i) {
    if i >= arr.len() { return -1 }
    if arr[i] == target { return i }
    return search(arr, target, i + 1)  // 这是尾递归，可优化
}
```

对于 `fact(100000)` 这类非尾递归，栈深度为 O(n)，会栈溢出。

---

## 2. 设计目标

| 目标 | 说明 |
|------|------|
| 自动检测 | 编译器自动识别非尾递归，无需用户手动重写 |
| 零运行时开销 | 转换后的迭代版本应与手写等效，无额外堆分配 |
| 语义保持 | 转换前后程序行为完全一致（所有权、借用、defer、try-catch 均正确） |
| 分阶段实施 | 先解决最常见模式（线性递归），再扩展到一般递归 |

---

## 3. 方案对比

### 方案 A：累加器自动引入（Accumulator Auto-Introduction）

**核心思想**：对于线性递归（单递归调用，且递归调用在表达式中），自动引入累加器参数，将其重写为尾递归，复用现有 TCO。

**示例** `fact(n) = n * fact(n-1)`：

```ax
// 原代码（非尾递归）
int fact(int n) {
    if n <= 1 { return 1 }
    return n * fact(n - 1)
}

// 转换后（尾递归 + 累加器）
int fact(int n) {
    return fact_acc(n, 1)   // 编译器自动生成
}
int fact_acc(int n, int acc) {
    if n <= 1 { return acc }
    return fact_acc(n - 1, n * acc)  // 尾递归 → TCO 优化为 while 循环
}
```

**适用范围**：
- ✅ 线性递归（每条路径最多一个递归调用）
- ✅ 递归调用在算术表达式中（`n * fact(n-1)`, `acc + n` 等）
- ✅ 递归调用在条件表达式中
- ❌ 多递归调用（`fib(n-1) + fib(n-2)`）
- ❌ 递归调用在循环体中
- ❌ 涉及所有权转移的递归（数组作为参数被 move）

**优点**：
- 复用现有 TCO 实现，无需新增运行时机制
- 生成的代码与手写尾递归完全等价，零运行时开销
- 实现相对简单（AST 层面的函数签名 + 表达式重写）

**缺点**：
- 仅覆盖线性递归，对多递归无效
- 需要符号表达式重组（将 `n * fact(n-1)` 重组为 `fact(n-1, n*acc)`）

**可行性评估**：⭐⭐⭐⭐（高，建议优先实施）

---

### 方案 B：显式栈模拟（Explicit Stack）

**核心思想**：将递归函数体重写为使用显式栈的 while 循环，每个栈帧存储参数、局部变量、执行状态（程序计数器）。

**示例** `fact(n)`：

```c
// 转换后的 C 伪代码
int fact(int n) {
    typedef struct { int n; int stage; int tmp; } Frame;
    Frame stack[1024];
    int sp = 0;
    stack[sp++] = (Frame){ n, 0, 0 };
    int result = 0;
    while (sp > 0) {
        Frame *f = &stack[sp - 1];
        switch (f->stage) {
        case 0: // 入口
            if (f->n <= 1) { result = 1; sp--; break; }
            f->stage = 1;
            stack[sp++] = (Frame){ f->n - 1, 0, 0 };
            break;
        case 1: // 递归返回后，result 是 fact(n-1) 的结果
            result = f->n * result;
            sp--;
            break;
        }
    }
    return result;
}
```

**适用范围**：所有形式的递归（线性、多递归、互递归）

**优点**：通用，覆盖所有递归模式

**缺点**：
- 实现极其复杂，需要对函数体进行 CPS 样式的状态机重写
- 所有权/借用：栈帧中的值需要正确处理 move 和 drop
- defer：每个栈帧可能有 defer，需要在弹出时按 LIFO 执行
- try-catch-finally：需要模拟错误展开，与显式栈交互极其复杂
- 性能：栈操作有运行时开销，不如直接 TCO

**可行性评估**：⭐⭐⭐⭐（高，已落地）。方案 B 显式栈已实现并集成到编译器：
- 单函数多递归：`gen_func_with_stack`（`fib(n-1)+fib(n-2)` 等）
- 互递归：`gen_func_with_mutual_stack`（≥2 函数环，含 ≥3 函数环多站点调用和混合自递归+互递归）
- 限制：函数有 defer 或 try/catch/finally 时不转换；参数和返回值必须为标量

---

### 方案 C：Trampoline（蹦床）

**核心思想**：递归函数不直接调用自身，而是返回一个 thunk（闭包）。一个 while 循环不断调用 thunk，直到得到最终结果。

**优点**：不需要修改函数体控制流
**缺点**：需要堆分配和闭包支持，axlang 目前无相关运行时；性能开销大；与所有权系统交互复杂

**可行性评估**：⭐（极低，不建议）

---

## 4. 推荐方案：方案 A（累加器自动引入）

### 4.1 实施路径

#### 第一阶段：线性递归检测（sema 阶段）

在 `rust/src/sema/` 中增加递归检测：

1. **递归调用检测**：在函数体中查找对自身的调用（与 TCO 现有 `is_self_tail_call` 复用逻辑）。
2. **线性递归判定**：
   - 每条执行路径最多包含一个直接递归调用
   - 递归调用不出现在循环体内
   - 递归调用不涉及所有权转移的参数（标量可，数组/对象不可）
   - 递归调用位于表达式中（非 return 直接位置）

3. **累加器推导**：
   - 分析递归调用在表达式中的位置
   - 确定累加器类型（与函数返回类型相同）
   - 确定累加器初始值（基准情况的返回值）
   - 确定累加器更新表达式（将递归调用替换为累加器，外层运算作用于累加器）

#### 第二阶段：AST 转换（codegen 阶段）

在 `rust/src/backend/codegen_fn.rs` 中：

1. 生成辅助尾递归函数 `fact_acc`，签名为 `(original_params..., acc: RetType)`
2. 原函数体改为 `return fact_acc(args..., initial_acc)`
3. 辅助函数体中，将递归调用 `expr_with_recursive_call` 替换为 `fact_acc(new_args, updated_acc)`
4. 现有 TCO 自动处理辅助函数的尾递归

### 4.2 转换规则

对于函数：
```ax
T f(P1 p1, ..., Pn pn) {
    if cond { return base_expr }  // 基准情况
    return combine(recursive_call(args'), ...)  // 递归情况
}
```

转换为：
```ax
T f(P1 p1, ..., Pn pn) {
    return f_acc(p1, ..., pn, base_expr_typed)  // 初始累加器
}

T f_acc(P1 p1, ..., Pn pn, T acc) {
    if cond { return acc }
    return f_acc(args', combine_with_acc(...))  // 尾递归
}
```

其中 `combine_with_acc` 将递归调用位置替换为 `acc`，原有的 combine 运算作用于新计算的 acc。

### 4.3 示例转换

**阶乘**：
```ax
// 之前
int fact(int n) {
    if n <= 1 { return 1 }
    return n * fact(n - 1)
}

// 之后（编译器自动生成）
int fact(int n) {
    return fact_acc(n, 1)
}
int fact_acc(int n, int acc) {
    if n <= 1 { return acc }
    return fact_acc(n - 1, n * acc)  // TCO → while 循环
}
```

**数组求和**：
```ax
// 之前
int sum(int[] arr, int i) {
    if i >= arr.len() { return 0 }
    return arr[i] + sum(arr, i + 1)
}

// 之后
int sum(int[] arr, int i) {
    return sum_acc(arr, i, 0)
}
int sum_acc(int[] arr, int i, int acc) {
    if i >= arr.len() { return acc }
    return sum_acc(arr, i + 1, arr[i] + acc)  // TCO → while 循环
}
```

---

## 5. 限制与边界

| 情况 | 处理方式 |
|------|----------|
| 多递归调用（`fib(n-1)+fib(n-2)`） | 已支持（方案 B 显式栈），`rust/src/sema/recursion.rs` `detect_multi_recursion` + `rust/src/backend/mod.rs` `gen_func_with_stack`，生成 `while(1)+switch(stage)` 状态机，显式栈 `Frame stack[1024]` |
| 递归调用在循环中 | 不转换 |
| 涉及数组/对象参数的 move | 不转换（所有权系统无法安全转换） |
| 函数有 defer | 不转换（defer 与累加器语义冲突） |
| 函数有 try/catch/finally | 不转换 |
| 互递归（A 调用 B，B 调用 A，≥2 函数环） | 已支持（方案 B 扩展，互递归显式栈），`rust/src/sema/recursion.rs` `detect_mutual_recursion` + `rust/src/backend/mod.rs` `gen_func_with_mutual_stack`，支持 ≥3 函数环中单函数多站点调用和混合自递归+互递归；Tarjan SCC 检测，统一 `while(1)+switch(func_id)+switch(stage)` 状态机，所有函数共享 `Frame stack[1024]` |

---

## 6. 与现有 TCO 的关系

- 方案 A 产生的辅助函数是**尾递归**，现有 TCO 会自动将其转换为 `while (1) { ... }` 循环
- 无需修改现有 TCO 代码
- 用户可见行为：调用 `fact(100000)` 不再栈溢出（通过累加器 + TCO）

---

## 7. 实施优先级

1. **P0**（已完成）：sema 阶段实现线性递归检测 + 累加器推导（方案 A）
2. **P1**（已完成）：codegen 阶段实现 AST 转换（生成辅助尾递归函数，方案 A）
3. **P2**（已完成）：添加测试（fact, sum, 线性查找等）
4. **P3**（已完成）：方案 B 显式栈扩展到多递归（`gen_func_with_stack`）和互递归（`gen_func_with_mutual_stack`），含 ≥3 函数环多站点调用和混合自递归+互递归；测试 `tests/run/mutual_recursion_multi_site_pass.ax/.out`、`tests/run/mutual_recursion_mixed_pass.ax/.out`

---

## 8. 文件影响

- `rust/src/sema/recursion.rs`：线性递归检测（方案 A `detect_linear_recursion`）、多递归检测（方案 B `detect_multi_recursion`）、互递归检测（方案 B 扩展 `detect_mutual_recursion`，Tarjan SCC）；`AccTransform`、`MultiRecTransform`、`MutualRecTransform`、`RecSite`、`MutRecSite` 数据结构
- `rust/src/backend/mod.rs`：代码生成主类；`gen_func_with_acc`（方案 A）、`gen_func_with_stack`（方案 B 单函数多递归显式栈）、`gen_func_with_mutual_stack`（方案 B 扩展互递归显式栈）；`gen_func` 中按 `acc_transform` / `multi_rec_transform` / `mutual_rec_transform` 分派
- `tests/run/mutual_recursion_multi_site_pass.ax/.out`：3 函数环中单函数多站点调用测试
- `tests/run/mutual_recursion_mixed_pass.ax/.out`：混合自递归+互递归测试
- `tests/run/filepath_test.out`：更新 glob/walk 文件计数
- `docs/ERRORS.md`：如需新增诊断码
