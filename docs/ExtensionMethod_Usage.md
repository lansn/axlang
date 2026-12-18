# axlang 扩展方法使用说明

## 概述

扩展方法（Extension Method）允许为已存在的类型（class/struct/interface/enum）添加方法，而无需修改原类型的定义。参考 Kotlin `fun String.ext()` 和 Swift `extension` 风格。

扩展方法的特点：
- **非侵入**：不修改原类型定义，无需重新编译原类型
- **独立 C 函数**：后端为每个扩展方法生成独立的 C 函数 `{TypeName}__{methodName}`，首参为接收者 `void* self_`
- **不进入 vtable**：扩展方法标记 `is_extension = true`，不进入虚表，调用时直接函数调用（非 vtable 派发）
- **this 绑定**：扩展方法体内的 `this` 解析为目标类型的实例

## 语法

```ax
extension 目标类型名 {
    返回类型 方法名(参数列表) {
        方法体
    }
    ...
}
```

### 规则与限制

1. **目标类型**：只能是 `class`、`struct`、`interface`、`enum`。其他类型（如 type alias、基本类型）不可作为扩展目标。
2. **成员限制**：扩展块内只能声明方法（`Member::Method`），不能声明字段、构造函数、嵌套类型等。
3. **修饰符限制**：扩展方法不能声明 `static`、`override`、`abstract`。
4. **泛型限制**：扩展方法不能有类型形参（泛型方法）。
5. **名称冲突**：扩展方法不允许与目标类型已有的同名成员方法冲突。成员方法优先级高于扩展方法，若目标类型已有同名方法，编译器报错 E3004。
6. **重载**：扩展方法支持重载（同名不同参数），但不能与目标类型已有方法同名。

## 示例

### 1. 为 class 添加扩展方法

```ax
class Person {
    string name
    Person(string n) { this.name = n }
    string greet() { return "Hello, I am " + this.name }
}

// 为 Person 添加 say_goodbye 方法
extension Person {
    string say_goodbye() { return "Goodbye from " + this.name }
    int name_len() { return this.name.len() }
}

int main() {
    Person p = Person("Alice")
    println(p.greet())          // Hello, I am Alice
    println(p.say_goodbye())    // Goodbye from Alice
    return 0
}
```

### 2. 为 struct 添加扩展方法

```ax
struct Point {
    int x
    int y
}

// 为 Point 添加 sum 和 to_str 方法
extension Point {
    int sum() { return this.x + this.y }
    string to_str() { return "(" + str(this.x) + "," + str(this.y) + ")" }
}

import std.strconv

int main() {
    Point pt = Point(3, 4)
    println(strconv.itoa(pt.sum()))   // 7
    return 0
}
```

> 结构体的扩展方法中，`self` 是值类型（已在 C 层从 `void* self_` 解引用），字段访问使用 `.` 运算符（如 `this.x`）。

### 3. 为 interface 添加扩展方法

```ax
interface Drawable {
    void draw()
}

// 为 Drawable 添加 draw_twice 方法
extension Drawable {
    void draw_twice() { this.draw(); this.draw() }
}

class Circle : Drawable {
    float r
    Circle(float rr) { this.r = rr }
    void draw() { println("Circle r=" + strconv.itoa(int(this.r * 10.0))) }
}

import std.strconv

int main() {
    Drawable d = Circle(5.0)
    d.draw_twice()   // 输出两行 "Circle r=50"
    return 0
}
```

> 接口扩展方法通过接口引用（fat pointer `{obj, vt}`）调用，`this.draw()` 走接口 vtable 多态派发。

### 4. 为 enum 添加扩展方法

```ax
enum Color { Red, Green, Blue }

// 为 Color 添加 to_int 方法
extension Color {
    int to_int() {
        if this == 0 { return 0 }
        if this == 1 { return 1 }
        return 2
    }
}

import std.strconv

int main() {
    Color col = Color.Green
    println(strconv.itoa(col.to_int()))   // 1
    return 0
}
```

> 枚举的扩展方法中，`self` 是 `uint32_t` 值，直接比较即可。

## 调用约定

扩展方法的调用与普通方法调用语法相同，使用点号：`receiver.method(args)`。编译器在语义分析阶段通过 `find_method` 解析方法，若找到扩展方法，后端生成直接函数调用：

```c
// 类扩展方法调用：Person__say_goodbye((void*)&p, ...)
// 结构体扩展方法调用：Point__sum(&pt)
// 枚举扩展方法调用：Color__to_int(&col)
```

## C 代码生成原理

### 后端生成

`gen_type_methods` 在生成类型方法时：
1. 第一轮：跳过 `is_extension` 方法，为普通方法生成 vtable 条目和 C 函数
2. 第二轮：仅生成 `is_extension` 方法的独立 C 函数，命名为 `{TypeName}__{methodName}`

### 接收者传递

| 目标类型 | C 层接收者类型 | 传递方式 | 字段访问 |
|---------|-------------|---------|---------|
| class | `TypeName*` | 指针 `(void*)self_` | `->` |
| struct | `TypeName` | 值 `*(TypeName*)self_` | `.` |
| interface | `IfaceName` | 值 `*(IfaceName*)self_` | `.`（胖指针字段） |
| enum | `uint32_t` | 值 `*(uint32_t*)self_` | 直接比较 |

## 测试

测试文件：
- `tests/core/run/extension_test.ax` — class/struct/enum 扩展方法功能测试

基线文件：
- `tests/core/run/extension_test.out` — 预期输出基线

运行测试：
```
axc run tests/core/run/extension_test.ax
```

预期输出：
```
Goodbye from Alice
7
1
```

## 相关文件

- `rust/src/frontend/lexer.rs` — 添加 `extension` 关键字
- `rust/src/frontend/ast.rs` — `Item::ExtensionDecl` AST 节点
- `rust/src/frontend/parser.rs` — `parse_extension()` / `parse_extension_member()` 解析函数
- `rust/src/sema/mod.rs` — `FuncInfo.is_extension` 字段，`resolve_extension_decl()` 语义分析，`find_method` 查找路径
- `rust/src/sema/expr.rs` — 泛型实例化的 `FuncInfo` 构造（补充 `is_extension: false`）
- `rust/src/sema/stmt.rs` — 泛型实例化的 `FuncInfo` 构造（补充 `is_extension: false`）
- `rust/src/backend/mod.rs` — `gen_type_methods()` 扩展方法独立 C 函数生成，`vt_entries()`/`vt_impl_owner()` 跳过扩展方法
- `rust/src/backend/codegen_expr.rs` — 扩展方法调用生成直接函数调用
- `rust/src/backend/codegen_fn.rs` — 扩展方法 `self_` 收窄逻辑（class 指针 / struct/enum/interface 值解引用）
- `tests/core/run/extension_test.ax` — 功能测试
- `tests/core/run/extension_test.out` — 预期输出基线

## 已知限制

1. 枚举扩展方法中使用 `match this` 分支可能因类型擦除（`this` 为 `uint32_t`）而无法正确识别枚举变体，建议使用 `if-else` 链代替。
2. 接口扩展方法需通过接口引用（fat pointer）调用，直接在实现类实例上调用可能无法正确进行 vtable 派发。
