# axlang 语法层精简决策 SOP

## 目的

基于「一个问题一个解决方法」原则，逐项决策 ax 语法层仍存在的冗余写法。本文档仅用于记录方案与用户决策，**不自动修改任何代码**。每项决策确认后，再按对应步骤实施（parser 修改 → 测试用例同步 → 回归测试 → 提交双推）。

## 决策状态说明

- `[ ] 未决`：尚未决定，待用户勾选 A / B / 其他
- `[ ] 已决：A` / `[ ] 已决：B`：用户已确认，进入实施队列
- `[ ] 已实施`：代码已修改、测试通过、已提交双推

---

## 已落地项（供参考，不再决策）

| 项        | 保留唯一写法                         | 已废除                                | 提交         |
| -------- | ------------------------------ | ---------------------------------- | ---------- |
| Box/泛型构造 | `Box<T>(x)`（省略 `new`）          | `Box{x}`、`new Box<T>(x)`（报 E5006）  | `44b4cf76` |
| 模块级变量    | `var` / 显式类型                   | `global` 关键字                       | `44b4cf76` |
| for 键值遍历 | `for k, v in m`（无括号）           | `for (k, v in m)` + `in_condition` | `44b4cf76` |
| 编译期类型查询  | `is x as Type`（前置）             | `typeof(x) is Type`（中缀）            | `44b4cf76` |
| 控制流括号    | `if/while/match/switch` 严禁 `(` | 带括号写法（报 E2016）                     | `44b4cf76` |

---

## 待决策项清单

| 序号 | 项名             | 冗余写法                                       | 状态       |
| -- | -------------- | ------------------------------------------ | -------- |
| V1 | 语句级变量声明        | `var int x = 1` vs `int x = 1`             | [x] 已决：A |
| V2 | 模块级变量声明        | `var string[] x = []` vs `string[] x = []` | [x] 已决：A |
| V3 | 多变量声明          | `var a, b = 1, 2` vs `int a, b = 1, 2`     | [x] 其他：两种都保留 |
| N1 | 普通 `new` 关键字   | `new Node(7)` vs `Node(7)`                 | [x] 已实施：A        |
| T1 | 编译期类型查询        | `is (typeof(x) == Type)` vs `is x as Type` | [x] 已实施：A        |
| L1 | 块字面量键          | `{ "a": 1 }` vs `{ a: 1 }`                 | [x] 已实施：A        |
| D1 | defer 默认 scope | `defer scope(exit) call` vs `defer call`   | [x] 已实施：A        |
| I1 | import 形式      | `import { ... }` 块 vs 单条 `import`          | [x] 其他：两种都保留 | 不修改代码，记录决策即可 |
| X1 | extern "C" 形式  | 块形式 vs 链式单函数                               | [x] 其他：两种都保留 | 不修改代码，记录决策即可 |
| E1 | 类/interface 继承实现 | `extend` / `implement` 关键字 vs 统一 `:` 符号 | [x] 已决：A | 已实施：统一 `:` 符号，sema 层按类型区分继承 vs 实现 |



---

## 逐项详细方案

### V1 语句级变量声明：`var int x = 1` vs `int x = 1`

#### 现状

- `parser.rs:2175-2227`：`k == "var"` 分支，支持 `var int x = 1`（显式类型 + `var` 关键字）。
- `parser.rs:2240-2291`：无 `var` 投机路径，支持 `int x = 1`。
- 两者均生成 `Stmt::VarDecl { explicit_ty: Some(ty), ... }`，语义完全相同，仅差一个 `var` 关键字。

#### 写法对比

```
var int x = 1   // parser.rs:2175 路径，冗余
int x = 1       // parser.rs:2240 路径
var x = 1       // 类型推断，与上述不同，应保留
```

#### 方案 A：保留 `int x = 1`，废除 `var int x = 1`

- 只保留显式类型 `int x = 1`（可选初值）和类型推断 `var x = 1`（必须初值）。
- 删除 `parser.rs:2175-2227` 中 `var <type> <name> = ...` 路径，保留 `var <name> = ...` 推断路径。
- **优势**：与模块级已有 `int AX_FLAG_BOOL = 1` 先例一致；更简洁，无多余关键字。
- **风险**：需逐个检查 `tests/` 与 `axc/std/` 中的 `var <type> <name> = ...` 写法并改写。

#### 方案 B：保留 `var int x = 1`，废除 `int x = 1`

- 只保留 `var int x = 1`（显式类型）和 `var x = 1`（推断）。
- 删除 `parser.rs:2240-2291` 中无 `var` 的显式类型投机路径。
- **优势**：`var` 显式标志「可变变量」，语义更明确。
- **风险**：改动面更广；与「见文知义」的简洁性背道而驰。

#### 决策

- [ ] A：保留 `int x = 1` + `var x = 1`，废除 `var int x = 1`
- [ ] B：保留 `var int x = 1` + `var x = 1`，废除 `int x = 1`
- [ ] 其他：\______________________

---

### V2 模块级变量声明：`var string[] x = []` vs `string[] x = []`

#### 现状

- `parser.rs:531`：`if self.at("var")` → `parse_module_var`。
- `parser.rs:536-540`：`tok(0).is("IDENT") && tok(1).is("IDENT")` 投机路径 → `parse_module_var`。
- 两者均走 `parse_module_var`（`parser.rs:866`），仅差 `var` 关键字。

#### 写法对比

```
var string[] flagNames = []   // parser.rs:531 路径
string[] flagNames = []        // parser.rs:536 路径（当 flagNames 为 IDENT）
```

#### 方案 A：模块级只保留 `string[] x = []`，废除 `var string[] x = []`

- 模块级显式类型直接写 `<type> <name> = ...`；推断写 `var <name> = ...`。
- 受影响：`axc/std/flag.ax` 中当前 10 处已改为 `var ... = []`，若选 A 需再改回无 `var`。

#### 方案 B：模块级只保留 `var string[] x = []`，废除 `string[] x = []`

- 所有模块级变量均需 `var` 关键字。

#### 决策

- [ ] A：保留 `string[] x = []` + `var x = []`，废除 `var string[] x = []`
- [ ] B：保留 `var string[] x = []` + `var x = []`，废除 `string[] x = []`
- [ ] 其他：\______________________

---

### V3 多变量声明：`var a, b = 1, 2` vs `int a, b = 1, 2`

#### 现状

- `parser.rs:2191`：`var` 路径支持 `var a, b = 1, 2`。
- `parser.rs:2245`：无 `var` 路径支持 `int a, b = 1, 2`。
- 与 V1/V2 同源，统一后自然一致。

#### 决策

- [ ] A：随 V1/V2 决策，保留 `int a, b = 1, 2`，废除 `var a, b = 1, 2`
- [ ] B：随 V1/V2 决策，保留 `var a, b = 1, 2`，废除 `int a, b = 1, 2`
- [ ] 其他：\______________________

---

### N1 普通 `new` 关键字：`new Node(7)` vs `Node(7)`

#### 现状

- `parser.rs:3610`：`k == "new"` → `Expr::New { path, targs, args }`。
- `parser.rs:3788`：`k == "IDENT"` → `Expr::Path { segs, args }`，即 `Box<T>(x)` / `Node(7)` 写法。
- 当前 `new Node(7)`（targs 为空）仍被接受；仅 `new Type<T>(args)`（targs 非空）报 E5006。

#### 写法对比

```
new Node(7)   // parser.rs:3610，仍被接受，冗余
Node(7)        // parser.rs:3788，已推荐
```

#### 方案 A：彻底废除 `new` 关键字在类型构造中的用法

- `new Node(7)` → `Node(7)`；parser 遇到 `new` 直接报错提示「请省略 new」。
- 保留 `check_new` 的 E5006 作为兜底（防止遗漏）。
- **优势**：「构造一个值」只有一种写法 `T(args)`；无需在 sema 中维护两套构造路径。
- **风险**：需确认 `new` 在非类型构造场景（如作为普通标识符）是否受影响；`tests/` 中 `new Xxx(...)` 需逐个改。

#### 方案 B：保留 `new Node(7)` 作为「显式堆分配」语义

- 与 `Node(7)` 区分；sema 需明确两者运行时差异。
- **优势**：若 `new` 有真正的运行时差异（如强制堆分配），保留有其必要。
- **风险**：与「一个问题一个解决方法」冲突；需在 sema 中给出不同生成代码的证据。

#### 决策

- [ ] A：废除 `new` 关键字，统一用 `T(args)`
- [ ] B：保留 `new Node(7)` 与 `Node(7)`，由 sema 区分语义
- [ ] 其他：\______________________

---

### T1 编译期类型查询：`is (typeof(x) == Type)` 应同步废除

#### 现状

- `parser.rs:3812` `parse_is_expr`：`is (` 后若遇到 `typeof(...)`，生成 `Expr::IsType { kind: "typeof_eq" }`（`parser.rs:3834-3854`）。
- 这与已废除的中缀 `typeof` 决策不一致——用户仍可写 `is (typeof(x) == Type)` 绕过前置形式。

#### 写法对比

```
is x as Type              // 保留，parser.rs:3816-3828
is (typeof(x) == Type)    // parser.rs:3834-3854，应废除
is (Type1 == Type2)       // 两个类型比较，语义不同，保留
is (Type : Interface)     // 接口实现检查，语义不同，保留
```

#### 方案 A：移除 `typeof` 分支

- 删除 `parser.rs:3834-3854`；`is (` 后仅允许 `Type == Type` 或 `Type : Interface`。
- **优势**：类型查询只有一种前置写法 `is x as Type`；与已废除的中缀形式彻底断裂。
- **风险**：使用 `is (typeof(...))` 的测试/代码需改写。

#### 方案 B：保留 `is (typeof(x) == Type)` 作为兼容写法

- 不做改动。
- **优势**：对旧代码兼容。
- **风险**：与「一个问题一个解决方法」冲突。

#### 决策

- [ ] A：废除 `is (typeof(x) == Type)`，只保留 `is x as Type`
- [ ] B：保留兼容写法
- [ ] 其他：\______________________

---

### L1 块字面量键：`{ "a": 1 }` vs `{ a: 1 }`

#### 现状

- `parser.rs:3707-3720`：标识符键带冒号，自动当字符串键（`{ a: 1 }`）。
- `parser.rs:3725-3753`：字符串键（`{ "a": 1 }`）。
- 两者生成相同 `Expr::BraceLit { pairs }`，sema/codegen 无差别。

#### 写法对比

```
{ a: 1 }      // 简写，key="a"，parser.rs:3707
{ "a": 1 }    // 显式，key="a"，parser.rs:3725
{ a }         // 简写字段，key=value=变量 a，parser.rs:3691，语义不同，保留
```

#### 方案 A：废除 `{ "a": 1 }`，只保留 `{ a: 1 }`

- 所有键为合法标识符的情况均用 `{ a: 1 }`。
- **优势**：极致简洁，语法层只有一种 map/struct 字面量写法。
- **风险**：无法表示含空格、特殊字符的 map key（如 `"a b"`）；现有 `{ "a": 1 }` 用法需全部改写。

#### 方案 B：保留两者，但文档规定优先级

- 键为合法标识符时优先用 `{ a: 1 }`；仅当 key 含空格/特殊字符/需转义时才用 `{ "a": 1 }`。
- **优势**：务实，字符串键可表示标识符无法表达的 key。
- **风险**：表面上仍有两种写法，但有明确优先级，不算「两种解决同一问题」。

#### 决策

- [x] A：废除 `{ "a": 1 }`，只保留 `{ a: 1 }`
- [ ] B：保留两者，标识符键优先 `{ a: 1 }`，特殊 key 用 `{ "a": 1 }`
- [ ] 其他：\______________________

---

### D1 defer 默认 scope：`defer scope(exit) call` vs `defer call`

#### 现状

- `parser.rs:2113-2149`：`scope(exit)` 是默认值（`else` 分支 `ScopeKind::Exit`）。
- `defer scope(exit) call` 与 `defer call` 行为完全相同。

#### 写法对比

```
defer call                    // parser.rs:2147-2149，默认 exit
defer scope(exit) call        // parser.rs:2129，与上完全相同
defer scope(ok) call          // 语义不同（成功时执行），保留
defer scope(fail) call        // 语义不同（失败时执行），保留
```

#### 方案 A：废除 `scope(exit)` 显式写法

|   |   |
| - | - |

- 只保留 `defer call`（默认 exit）与 `defer scope(ok|fail) call`。
- **优势**：「延迟执行」只有一种默认写法；`scope(ok|fail)` 保留真正不同的语义。
- **风险**：使用 `defer scope(exit)` 的代码需改写。

#### 方案 B：保留 `defer scope(exit) call` 作为显式写法

- 不做改动。
- **优势**：显式写法对新手更友好。
- **风险**：冗余。

#### 决策

|   |   |
| - | - |

- [x] A：废除 `scope(exit)`，只保留 `defer call` + `defer scope(ok|fail) call`
- [ ] B：保留 `defer scope(exit) call`
- [ ] 其他：\______________________

---

### I1 import 形式：`import { ... }` 块 vs 单条 `import`

#### 现状

- `parser.rs:468-473`：`import std.io` 与 `import { std.io; std.string }` 语义相同，块形式只是分组语法糖。

#### 写法对比

```
import std.io                       // 单条
import { std.io; std.string; ... }  // 块形式
```

#### 方案 A：只保留单条 `import`

- 废除块形式 `import { ... }`；多个 import 写多行单条。
- **优势**：单条是最基础写法，块形式可由用户手动拆分。
- **风险**：使用 `import {}` 的代码需拆分为多行。

#### 方案 B：保留块形式为主

- 单条 `import` 可写成块内单条；或保留两者但文档规定优先级。
- **优势**：视觉上更紧凑，适合大量 import。
- **风险**：表面上仍有两种写法。

#### 决策

- [ ] A：只保留单条 `import`，废除块形式
- [ ] B：保留块形式，单条可视为块内单条
- [x] 其他：两种都保留 `import { ... }` 块与单条 `import`

---

### X1 extern "C"：块形式 vs 链式单函数

#### 现状

- 摘要提到 "`extern "C"` 支持块形式与链式单函数语法糖"，两者语义相同。

#### 写法对比

```
extern "C" { func(); ... }   // 块形式
extern "C" func()             // 链式单函数
```

#### 方案 A：只保留块形式

- 单函数也可写成 `extern "C" { func(); }`。
- **优势**：块形式更通用，单函数也可放入块中，统一为一种写法。
- **风险**：链式用法需改为块内单条。

#### 方案 B：只保留链式单函数

- 多函数需重复 `extern "C"`。
- **优势**：链式更简洁，适合单函数声明。
- **风险**：多函数场景啰嗦。

#### 决策

- [ ] A：只保留块形式 `extern "C" { ... }`
- [ ] B：只保留链式单函数 `extern "C" func()`
- [x] 其他：块形式与链式单函数两种都保留

---

### E1 类/interface 继承实现：`extend`/`implement` 关键字 vs 统一 `:` 符号

#### 现状

- `parser.rs:1151-1168`：`class` 定义中 `extend Parent`（单继承）与 `implement If1, If2`（多实现）是两个独立关键字。
- `parser.rs:1505-1513`：`interface` 定义中也支持 `extend I1, I2`（interface 继承 interface）。
- `&` 已被按位与运算符占用（`parser.rs` `parse_bitand`），不可复用；`+`/`-` 等也是算术运算符，不适合作为类型关系符号。

#### 写法对比

```
class Child extend Parent implement If1, If2   // 当前：两个关键字
class Child : Parent, If1, If2                  // 方案 A：统一用 `:`，sema 层按类型区分
interface I1 extend I2, I3                      // 当前
interface I1 : I2, I3                            // 方案 A
```

#### 方案 A：统一用 `:`，由 sema 层自动区分继承 vs 实现

- `class Child : Parent, If1, If2` —— `Parent` 若是类则为继承，`If1`/`If2` 若是接口则为实现；sema 层根据类型定义自动分派到 `parent` 字段或 `impls` 字段。
- `interface I1 : I2, I3` —— 统一用 `:` 表示 interface 继承。
- 移除 `extend`/`implement` 关键字识别，`:` 后跟逗号分隔的类型列表。
- **优势**：一个符号搞定所有类型关系声明，与 C#/Kotlin/Swift 主流做法一致；parser 层无需关心类型种类，由 sema 层在类型检查阶段区分，无歧义。
- **风险**：单看代码无法立即判断哪个是继承、哪个是实现，需查类型定义（轻微牺牲「见文知义」）；需同步改写所有使用 `extend`/`implement` 的测试用例和 std 库。

#### 决策

- [x] A：统一用 `:`，sema 层按类型区分继承 vs 实现
- [ ] B：保留 `extend`/`implement` 关键字，不修改
- [ ] 其他：\______________________

---

## 决策记录表（由用户填写）

| 序号 | 项名             | 决策                       | 备注                                                 |
| -- | -------------- | ------------------------ | -------------------------------------------------- |
| V1 | 语句级变量声明        | [x] A [ ] B [ ] 其他       | 已实施：commit 中包含 parser.rs 修改，flag.ax 已同步            |
| V2 | 模块级变量声明        | [x] A [ ] B [ ] 其他       | 已实施：commit 中包含 parser.rs 修改，flag.ax 已同步            |
| V3 | 多变量声明          | [ ] A [ ] B [x] 其他：两种都保留 | 不修改代码，记录决策即可                                       |
| N1 | 普通 `new` 关键字   | [x] A [ ] B [ ] 其他       | 已实施：commit 中包含 parser.rs 修改，15 个测试文件已同步        |
| T1 | 编译期类型查询        | [x] A [ ] B [ ] 其他       | 已实施：commit 中包含 parser.rs 移除 typeof_eq 分支              |
| L1 | 块字面量键          | [x] A [ ] B [ ] 其他       | 已实施：移除字符串键 `{ "a": 1 }`，只保留 `{ a: 1 }`             |
| D1 | defer 默认 scope | [x] A [ ] B [ ] 其他       | 已实施：移除 `defer scope(exit)`，只保留 `defer call` + `defer scope(ok|fail)` |
| I1 | import 形式      | [ ] A [ ] B [x] 其他：两种都保留 | 不修改代码，记录决策即可                                       |
| X1 | extern "C" 形式  | [ ] A [ ] B [x] 其他：两种都保留 | 不修改代码，记录决策即可                                       |
| E1 | 类/interface 继承实现 | [x] A [ ] B [ ] 其他           | 已实施：统一 `:` 符号，sema 层按类型区分继承 vs 实现             |

---

## 实施流程（每项决策后执行）

1. **修改 `rust/src/frontend/parser.rs`**：移除冗余分支，新增错误码提示。
2. **同步测试用例**：逐个 `grep` `tests/` 和 `axc/std/`，把旧写法改为新写法。
3. **回归测试**：`bash tests/verify_tests.sh dist/axc.exe tests/core/run tests/ext/run tests/sup/run`，确认无新回归。
4. **重建部署**：`dist/axc.exe` 重建 + md5sum 双校验。
5. **提交双推**：按文件名逐个 `git add`（严禁 `git add -A`），`git push github main` + `git push origin main:master`。
6. **更新文档**：`MEMORY.md` 与 `2026-12-12.md` 记录决策与实施结果。

---

## 代码定位索引

| 位置           | 内容                          | 文件:行号                 |
| ------------ | --------------------------- | --------------------- |
| 语句级 var 声明   | `var int x = 1` 路径          | `parser.rs:2175-2227` |
| 语句级显式类型      | `int x = 1` 投机路径            | `parser.rs:2240-2291` |
| 模块级 var 声明   | `var ...` 分支                | `parser.rs:531`       |
| 模块级显式类型      | `IDENT IDENT ...` 投机        | `parser.rs:536-540`   |
| 模块级变量实现      | `parse_module_var`          | `parser.rs:866-917`   |
| 普通 new       | `Expr::New`                 | `parser.rs:3610-3624` |
| 类型构造 Path    | `Expr::Path { segs, args }` | `parser.rs:3788-3807` |
| is 表达式       | `parse_is_expr`             | `parser.rs:3812-3892` |
| typeof_eq 分支 | `is (typeof(...))`          | `parser.rs:3834-3854` |
| 块字面量标识符键     | `{ a: 1 }`                  | `parser.rs:3707-3720` |
| 块字面量字符串键     | `{ "a": 1 }`                | `parser.rs:3725-3753` |
| defer scope  | `defer scope(...) call`     | `parser.rs:2113-2149` |
| import 块     | `import { ... }`            | `parser.rs:468-473`   |

---

> 决策后请将上述 `[ ]` 改为 `[x]` 并告诉我选定的方案，我再按项实施代码修改与提交。
