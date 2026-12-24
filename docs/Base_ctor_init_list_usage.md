# axlang 类继承 `: Base(args)` 构造函数初始化列表 — 使用说明

`: Base(args)` 是 C++ 风格的构造函数初始化列表（constructor initializer list），用于在子类构造函数中向**直接父类**构造函数传递初始化参数。它出现在子类构造函数的参数列表之后、函数体花括号 `{` 之前。

它替代了早期的 `super()` / `Base::ctor()` 语句形式，语法更贴近 C++ 习惯，且由编译器在构造函数体执行前自动插入父类构造调用。

---

## 1. 语法概览

```ax
class 子类名 : 父类名 {
    子类形参列表 : 父类名(实参列表) {
        // 构造函数体
    }
}
```

| 位置 | 含义 |
|------|------|
| `class 子类名 : 父类名` | 类继承声明，子类继承自直接父类 |
| `子类形参列表 : 父类名(实参列表)` | 构造函数初始化列表，在进入函数体前调用父类构造函数 |
| `{ ... }` | 构造函数体，在父类构造完成后执行 |

### 对比：两种形式

| 风格 | 语法 | 说明 |
|------|------|------|
| **C++ 风格（当前实现）** | `Dog(string n) : Animal(n) { ... }` | `: Base(args)` 初始化列表，编译器自动插入父类构造调用 |
| 语句体形式 | `Dog(string n) { Animal::ctor(n) }` | `Base::ctor()` 作为函数体首条语句（属 `Base::` 作用域解析运算符，另一文档说明） |

---

## 2. 使用规则

1. **`Base` 必须是直接父类名**  
   不能是祖父类、不能是接口名。写错会报 **E3034**：`"{0}" 不是 "{1}" 的直接父类`。

2. **只能在有父类的类内使用**  
   无父类的类中出现 `: Base(args)` 会报 **E3034**：`: Base(...)` 只能在有直接父类的类构造函数中使用。

3. **不支持同类委派构造函数**  
   `Robot() : Robot(0) {}` 这类同类委派写法会报 **E3034**：`不支持同类委派构造函数 : Robot(...)…`。axlang 每个类仅允许一个构造函数（同名重载报 `E3010`），不存在另一个可委派的构造函数；初始化列表只能调用直接父类构造函数。

4. **必须紧跟在构造函数参数列表之后**  
   语法形如 `CtorName(params) : Base(args) { ... }`，`:` 后面直接跟父类名和实参列表。

5. **实参数量必须与父类构造函数形参一致**  
   不一致会报 **E4031**：`"{0}::{1}" 需要 {2} 个实参，得到 {3}`。

6. **父类必须有匹配的构造函数**  
   若父类没有对应签名的构造函数，会报相应的解析/语义错误。

7. **单继承**  
   axlang 目前支持单继承，一个类最多有一个直接父类（由 `TypeDef.parent: Option<u32>` 追踪）。

---

## 3. 示例

### 3.1 基础单继承

```ax
class Animal {
    string name
    Animal(string n) {
        this.name = n
    }
    string speak() {
        return "Animal sound"
    }
}

class Dog : Animal {
    Dog(string n) : Animal(n) {
    }
    override string speak() {
        return this.name + " says woof"
    }
}

int main() {
    Animal a = Dog("Rex")
    println(a.speak())   // 输出: Rex says woof
    free(a)
    return 0
}
```

**编译运行：**
```
$ axc class_inherit.ax
Rex says woof
Exit Code: 0
```

### 3.2 多层继承（Base 指向直接父类）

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
}

class GeoRect : GeoShape {
    int width
    int height
    GeoRect(int w, int h) : GeoShape(w * h, "red") {
        this.width = w
        this.height = h
    }
    override string desc() {
        return "GeoRect(w={this.width}, h={this.height}, {GeoShape::desc()})"
    }
}

class GeoColoredRect : GeoRect {
    string border
    GeoColoredRect(int w, int h, string b) : GeoRect(w, h) {
        this.border = b
    }
    override string desc() {
        return "GeoColoredRect(border={this.border}, {GeoRect::desc()})"
    }
}

int main() {
    GeoRect r = GeoRect(5, 10)
    println(r.desc())
    // 输出: GeoRect(w=5, h=10, GeoShape(area=50, color=red))

    GeoColoredRect cr = GeoColoredRect(3, 4, "blue")
    println(cr.desc())
    // 输出: GeoColoredRect(border=blue, GeoRect(w=3, h=4, GeoShape(area=12, color=red)))

    return 0
}
```

多层继承中，`: GeoRect(w, h)` 始终指向**直接父类** `GeoRect`，不会自动越过到 `GeoShape`。

---

## 4. 编译器底层行为

编译器在构造函数体执行前自动插入父类构造调用。生成的 C 代码形如：

```c
ParentClass__init_ctorName((void*)self, arg1, arg2, ...);
```

具体流程：

1. Parser 解析 `: Base(args)`，将 `(Base名, 实参列表)` 存入 `Member::Ctor.init`。
2. Sema 将 `ctor_init` 存入 `FuncInfo.ctor_init`，并验证父类存在且非 `final`。
3. Codegen 在构造函数体开头发出 `ParentClass__init_ctorName((void*)self, args...)` 调用。

---

## 5. 错误码参考

| 码 | 含义 | 触发场景 |
|----|------|----------|
| E3034 | `"{0}::{1}" 只能用于有父类的类内` | 无父类的类中使用 `: Base(args)` 或 `Base::` |
| E3034 | `"{0}" 不是 "{1}" 的直接父类` | `: Base` 后的名不是直接父类 |
| E3035 | 子类 constructor 的第一条语句必须是 `Base::ctor(...)` | 子类 constructor 首句不是初始化列表（若强制要求） |
| E3046 | 不能继承 final 类 `"{0}"` | 父类被标记 `final` |
| E4031 | `"{0}::{1}" 需要 {2} 个实参，得到 {3}` | `: Base(args)` 实参数量与父类构造函数形参不匹配 |
| E3020 | 一个类只能继承一个父类 | `:` 后出现多个 class 类型 |

---

## 6. 注意事项

1. **类名避坑**：不要使用与 Windows API 或 C 标准库同名的类名（如 `Rectangle` 是 Windows GDI 函数名），会导致 C 编译冲突。
2. **多层继承**：`: Base(args)` 始终指向**直接父类**，不会自动越过多层。如需初始化祖父类成员，需通过中间父类的构造函数链式传递。
3. **字段初始化顺序**：父类构造在子类构造体执行前完成，因此子类体内可安全访问由父类构造初始化的字段。
4. **`this.` 前缀**：类内访问自身字段需用 `this.字段名`；通过 `: Base(args)` 初始化的父类字段，在子类体内仍可用 `this.字段名` 访问（布局扁平化）。

---

## 7. 相关测试

- `tests/core/run/class_inherit.ax` — 基础单继承 + `: Animal(n)` 构造函数初始化列表 + 方法覆盖 + vtable 多态
- 预期输出（`tests/core/run/class_inherit.out`）：`Rex says woof`

编译运行命令：

```
$ axc tests/core/run/class_inherit.ax
```
