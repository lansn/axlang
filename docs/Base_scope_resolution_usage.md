# axlang `Base::` 作用域解析运算符 — 使用说明

`Base::` 是 C++ 风格的作用域解析运算符（`::`），用于在类继承体系中访问**直接父类**的成员。它替代了早期的 `super` 关键字，语法更贴近 C++ 习惯。

---

## 1. 语法概览

| 语法 | 含义 | 使用位置 |
|------|------|----------|
| `Base::ctor(args...)` | 调用直接父类的构造函数 | 子类 constructor 的**首条语句** |
| `Base::field` | 访问直接父类的字段 | 类方法体内（作为表达式或左值） |
| `Base::method(args...)` | 调用直接父类的普通方法 | 类方法体内 |

规则：
- `Base` 必须是**直接父类**的类名（不能是祖父类、不能是接口名）。
- `Base::` 只能在**有父类的类内部**使用（单继承或通过 `:` 继承的类）。
- `Base::ctor(...)` 必须是子类 constructor 的第一条语句（E3035 强制）。
- 字符串拼接使用 `{x}` 插值语法，`+` 仅支持 `string + string`。

---

## 2. `Base::ctor(args...)` — 调用父类构造函数

子类 constructor 必须在第一条语句调用 `Base::ctor(...)` 向父类传递初始化参数。如果不写，编译器报 **E3035**：“子类 constructor 的第一条语句必须是 `Base::ctor(...)`”。

### 示例

```ax
class Animal {
    string name
    Animal(string n) {
        this.name = n
    }
}

class Dog : Animal {
    Dog(string n) {
        Animal::ctor(n)      // 调用父类构造函数，传入 name
    }
    override string speak() {
        return this.name + " says woof"
    }
}
```

### 限制

- `Base::ctor` 只能出现在子类 constructor 内，不能在普通方法或静态方法中使用（E3034）。
- `Base` 必须是直接父类名，写错会报 **E3034**：“`{0}` 不是 `{1}` 的直接父类”。
- 实参数量必须与父类构造函数形参一致，否则报 **E4031**。

---

## 3. `Base::field` — 访问父类字段

由于 axlang 类布局扁平化（父类字段在前，子类字段在后），`Base::field` 生成的 C 代码直接访问 `self->字段名`。在方法体内可以直接用 `Base::field` 读写父类字段。

### 示例

```ax
class Shape {
    int area
    string color
    Shape(int a, string c) {
        this.area = a
        this.color = c
    }
}

class Rect : Shape {
    int width
    int height
    Rect(int w, int h) {
        Shape::ctor(w * h, "red")
        this.width = w
        this.height = h
    }
    int total_area() {
        // 通过父类方法间接访问父类字段
        return Shape::get_area() + this.width * this.height
    }
}
```

> 注：`Base::field` 作为独立表达式时，直接生成 `self-><field>`。更常见的模式是通过 `Base::method()` 间接访问父类字段（如上例的 `Shape::get_area()`）。

---

## 4. `Base::method(args...)` — 调用父类普通方法

调用直接父类的非构造函数方法。支持多层继承，`Base::` 始终指向**直接父类**。

### 示例（单继承）

```ax
class Shape {
    string desc() {
        return "Shape(area={this.area})"
    }
}

class Rect : Shape {
    override string desc() {
        return "Rect(..., {Shape::desc()})"   // 调用父类 desc()
    }
}
```

### 示例（多层继承）

```ax
class A {
    string m() { return "A::m" }
}
class B : A {
    override string m() { return "B::m({A::m()})" }   // A::m 指向直接父类 A
}
class C : B {
    override string m() { return "C::m({B::m()})" }   // B::m 指向直接父类 B（不是 A！）
}
```

输出：`C::m(B::m(A::m))`

---

## 5. 完整可运行示例

文件：`tests/core/run/base_scope_test.ax`

```ax
class GeoShape {
    int area
    string color
    GeoShape(int a, string c) {
        this.area = a
        this.color = c
    }
    string desc() {
        return "GeoShape(area={this.area}, color={this.color})"
    }
    int get_area() {
        return this.area
    }
}

class GeoRect : GeoShape {
    int width
    int height
    GeoRect(int w, int h) {
        GeoShape::ctor(w * h, "red")    // Base::ctor
        this.width = w
        this.height = h
    }
    override string desc() {
        return "GeoRect(w={this.width}, h={this.height}, {GeoShape::desc()})"  // Base::method
    }
    int total_area() {
        return GeoShape::get_area() + this.width * this.height  // Base::method + 字段
    }
}

class GeoColoredRect : GeoRect {
    string border
    GeoColoredRect(int w, int h, string b) {
        GeoRect::ctor(w, h)             // Base::ctor（多层：指向直接父类 GeoRect）
        this.border = b
    }
    override string desc() {
        return "GeoColoredRect(border={this.border}, {GeoRect::desc()})"  // Base::method（多层）
    }
}

int main() {
    GeoRect r = GeoRect(5, 10)
    println("r.desc() = ", r.desc())
    // 输出: GeoRect(w=5, h=10, GeoShape(area=50, color=red))

    println("r.total_area() = ", r.total_area())
    // 输出: 100   （GeoShape::get_area()=50 + 5*10=50）

    GeoColoredRect cr = GeoColoredRect(3, 4, "blue")
    println("cr.desc() = ", cr.desc())
    // 输出: GeoColoredRect(border=blue, GeoRect(w=3, h=4, GeoShape(area=12, color=red)))
    // 多层继承中 GeoRect::desc() 正确指向直接父类 GeoRect，不越过到 GeoShape

    return 0
}
```

编译运行：

```
$ axc base_scope_test.ax
r.desc() = GeoRect(w=5, h=10, GeoShape(area=50, color=red))
r.total_area() = 100
cr.desc() = GeoColoredRect(border=blue, GeoRect(w=3, h=4, GeoShape(area=12, color=red)))
axc: 编译耗时 2.227 ms
axc: 程序运行时间 202.095 ms
Exit Code: 0
```

---

## 6. 错误码参考

| 码 | 含义 | 触发场景 |
|----|------|----------|
| E3034 | `{0}::{1}` 只能用于有父类的类内 | 无父类的类中使用 `Base::` |
| E3034 | `{0}` 不是 `{1}` 的直接父类 | `Base` 名不是直接父类 |
| E3035 | 子类 constructor 的第一条语句必须是 `Base::ctor(...)` | 子类 constructor 首句不是 `Base::ctor` |
| E3003 | 父类 `{0}` 没有方法 `{1}` | `Base::method` 调用不存在的父类方法 |
| E4031 | `{0}::{1}` 需要 {2} 个实参，得到 {3} | `Base::ctor` / `Base::method` 实参数量不匹配 |

---

## 7. 注意事项

1. **类名避坑**：不要使用与 Windows API 或 C 标准库同名的类名（如 `Rectangle` 是 Windows GDI 函数名），会导致 C 编译冲突。
2. **多层继承**：`Base::` 始终指向**直接父类**，不会自动越过多层。如需访问祖父类成员，需通过中间父类的方法间接访问。
3. **字符串拼接**：`+` 仅支持 `string + string`；数值与字符串拼接请使用 `{x}` 插值语法。
4. **`this.` 前缀**：类内访问自身字段需用 `this.字段名`，`Base::字段名` 访问父类字段。
