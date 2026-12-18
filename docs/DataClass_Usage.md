# @data 数据类使用说明

## 概述

`@data` 是 axlang 编译器提供的类/结构体/接口/枚举标记属性，参考 Kotlin `data class` 和 Python `@dataclass` 风格。给类型标记 `@data` 后，编译器会自动生成以下三个方法：

- `equals(other)` — 比较两个实例是否相等
- `hashCode()` — 基于实例内容计算哈希码
- `toString()` — 生成字符串表示

如果用户已显式定义了同名方法，**用户定义优先**，编译器不会覆盖。

## 语法

```ax
@data
class 类名 {
    字段类型 字段名
    ...
    构造函数(...)
    ...
}

@data
struct 结构体名 {
    字段类型 字段名
    ...
}

@data
interface 接口名 {
    方法签名;
    ...
}

@data
enum 枚举名 {
    成员1,
    成员2,
    ...
}
```

## 示例

### 基本用法（class）

```ax
@data
class Point {
    int x
    int y
    Point(int a, int b) {
        this.x = a
        this.y = b
    }
}

int main() {
    Point p1 = Point(3, 4)
    Point p2 = Point(3, 4)
    Point p3 = Point(5, 6)

    if p1.equals(p2) {
        println("p1 == p2: true")
    } else {
        println("p1 == p2: false")
    }
    if p1.equals(p3) {
        println("p1 == p3: true")
    } else {
        println("p1 == p3: false")
    }

    println("hashCode(p1) = " + strconv.itoa(p1.hashCode()))
    println("hashCode(p2) = " + strconv.itoa(p2.hashCode()))
    println("hashCode(p3) = " + strconv.itoa(p3.hashCode()))

    println("toString(p1) = " + p1.toString())
    println("toString(p3) = " + p3.toString())

    return 0
}
```

### 结构体（struct）

```ax
@data
struct Rect {
    int w
    int h
}

int main() {
    Rect r1 = Rect(10, 20)
    Rect r2 = Rect(10, 20)
    if r1.equals(r2) {
        println("r1 == r2: true")
    }
    println(r1.toString())  // 输出：Rect{w=10, h=20}
    return 0
}
```

### 接口（interface）

`@data` 标记的接口会自动生成基于胖指针 `{obj, vt}` 的 equals/hashCode/toString：

- `equals(other)`：比较 `self->obj == o.obj && self->vt == o.vt`（同一对象的同一接口引用相等）
- `hashCode()`：`(int64_t)(uintptr_t)self->obj ^ (int64_t)(uintptr_t)self->vt`
- `toString()`：`IfaceName{obj=..., vt=...}`

```ax
import std.strconv

interface Drawable {
    void draw();
    float area();
}

@data
interface Shape {
    void draw();
    float area();
}

class Circle : Shape {
    float r
    Circle(float r) {
        this.r = r
    }
    void draw() { println("circle") }
    float area() { return 3.14 * this.r * this.r }
    bool equals(Shape other) { return true }
    int hashCode() { return 42 }
    string toString() { return "Circle" }
}

int main() {
    Shape s1 = Circle(2.0)
    Shape s2 = Circle(2.0)

    if s1.equals(s2) {
        println("s1 == s2: true")
    }
    println("hashCode(s1) = " + strconv.itoa(s1.hashCode()))
    println("toString(s1) = " + s1.toString())

    return 0
}
```

> 注意：实现 `@data` 接口的类需要自行提供 `equals`/`hashCode`/`toString` 的实现（或继承接口的默认行为）。接口层面的自动生成方法作用于胖指针本身，而非底层实现对象。

### 枚举（enum）

`@data` 标记的枚举会自动生成基于 `uint32_t` 值的 equals/hashCode/toString：

- `equals(other)`：直接比较 `*self == o`（uint32_t 值比较）
- `hashCode()`：返回 `(int64_t)*self`
- `toString()`：返回枚举值的十进制字符串，如 `Red` → `"0"`

```ax
import std.strconv

@data
enum Color {
    Red,
    Green,
    Blue
}

int main() {
    Color c1 = Color.Red
    Color c2 = Color.Red
    Color c3 = Color.Blue

    if c1.equals(c2) {
        println("c1 == c2: true")
    }
    if c1.equals(c3) {
        println("c1 == c3: true")
    } else {
        println("c1 == c3: false")
    }

    println("hashCode(c1) = " + strconv.itoa(c1.hashCode()))
    println("hashCode(c3) = " + strconv.itoa(c3.hashCode()))

    println("toString(c1) = " + c1.toString())
    println("toString(c3) = " + c3.toString())

    return 0
}
```

### 用户自定义方法覆盖

用户可以显式定义 `equals`、`hashCode` 或 `toString`，编译器会保留用户定义，不生成自动版本：

```ax
@data
class Person {
    string name
    int age
    Person(string n, int a) {
        this.name = n
        this.age = a
    }
    // 覆盖自动生成的 toString
    string toString() {
        return "Person(" + this.name + "," + strconv.itoa(this.age) + ")"
    }
}
```

## 字段类型支持

自动生成的方法支持以下字段类型（仅 class/struct）：

| 类型 | equals 比较 | hashCode 哈希 | toString 格式化 |
|------|------------|---------------|----------------|
| `int` / `int64_t` | `==` | 异或组合 | `ax_sb_push_int` |
| `string` (`ax_str`) | `ax_str_eq` | `ax_str_len` | `ax_sb_push` |
| `bool` | `==` | 异或组合 | `ax_sb_push_int` |
| 其他整型 | `==` | 异或组合 | `ax_sb_push_int` |

> 注意：目前不支持嵌套对象、数组、映射等复杂类型的字段，这些字段的比较和哈希行为未定义。

## 规则与限制

1. **适用对象**：`@data` 可以标记 `class`、`struct`、`interface`、`enum`。
2. **方法不覆盖**：若类型中已显式定义 `equals`、`hashCode` 或 `toString`，编译器跳过该方法的自动生成。
3. **接口实现**：实现 `@data` 接口的类需要自行提供 `equals`/`hashCode`/`toString` 实现。
4. **抽象类**：`@data` 类不能是抽象类（自动生成的方法有具体实现，不需要抽象）。
5. **构造函数**：`@data` 类应提供构造函数以初始化字段，否则字段可能为零值。
6. **移动语义**：`equals` 接收 `const` 引用参数（class/struct）或按值参数（enum/interface），不会移动传入的实例。
7. **interface 的 equals**：比较胖指针 `{obj, vt}`，即同一对象通过同一接口的引用才相等。
8. **enum 的 equals**：直接比较 `uint32_t` 枚举值，不同枚举类型之间不应比较。

## 测试

测试文件：
- `tests/core/run/data_class_test.ax` — class/struct @data 测试
- `tests/core/run/data_class_interface.ax` — interface @data 测试
- `tests/core/run/data_class_interface_enum.ax` — enum @data 测试

基线文件：
- `tests/core/run/data_class_test.out`
- `tests/core/run/data_class_interface.out`
- `tests/core/run/data_class_interface_enum.out`

运行测试：
```
axc run tests/core/run/data_class_test.ax
axc run tests/core/run/data_class_interface.ax
axc run tests/core/run/data_class_interface_enum.ax
```

预期输出与对应的 `.out` 基线文件一致。

## 实现原理

1. **语法层**：parser 识别 `@data` 属性，不再报 E3029 未知属性错误。
2. **语义层（sema）**：`register_type` 检测 `@data` 属性，设置 `TypeDef.is_data = true`，并在类成员处理后自动注册 `equals`/`hashCode`/`toString` 方法签名（`is_abstract: true`，`body: None`，用户若已定义同名则跳过）。E4001 检查中对 `@data` 自动生成方法做豁免，避免误报非抽象类声明抽象方法。
3. **后端层（codegen）**：`gen_type_methods` 检测到 `is_data` 且方法名为 equals/hashCode/toString 且 `body: None` 时，调用 `gen_data_class_method_decl` 和 `gen_data_class_method_body` 生成 C 定义，跳过普通 `gen_func`（避免生成空函数体）。支持四种类型：
   - **class**：按指针传递，通过 `o->f_x` 访问字段
   - **struct**：按值传递，通过 `o.f_x` 访问字段
   - **interface**：胖指针 `{obj, vt}` 按值传递，比较 `self->obj == o.obj && self->vt == o.vt`
   - **enum**：`uint32_t` 按值传递，直接 `*self == o` 比较

## 相关文件

- `rust/src/frontend/parser.rs` — `@data` 属性解析
- `rust/src/sema/mod.rs` — `TypeDef.is_data` 字段、自动注册方法、E4001 豁免
- `rust/src/sema/member.rs` — `TyS::Enum` → `TyS::Named` 转换，使 enum 能走 `find_method`
- `rust/src/backend/mod.rs` — `gen_data_class_method_decl` / `gen_data_class_method_body` C 代码生成
- `rust/src/backend/codegen_expr.rs` — enum 方法调用生成直接函数调用（非 vtable）
- `tests/core/run/data_class_test.ax` — class/struct 功能测试
- `tests/core/run/data_class_test.out` — 预期输出基线
- `tests/core/run/data_class_interface.ax` — interface 功能测试
- `tests/core/run/data_class_interface.out` — 预期输出基线
- `tests/core/run/data_class_interface_enum.ax` — enum 功能测试
- `tests/core/run/data_class_interface_enum.out` — 预期输出基线
