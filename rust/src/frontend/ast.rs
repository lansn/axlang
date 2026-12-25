//! AST 节点（规格书 §5）。
//!
//! 节点用枚举承载，每个节点统一带 `id`（sema 阶段挂语义槽的键，全局唯一）
//! 与 `tok`（报诊断用）。`dump` 序列化格式自 v0.9 固定，改动需同步
//! `tests/` 中相关期望输出。

use crate::frontend::lexer::Tok;

pub type SPtr = Box<N<Stmt>>;
pub type EPtr = Box<N<Expr>>;
pub type TPtr = Box<N<Ty>>;

/// 统一节点包装：id 供 sema 侧表使用，tok 供诊断定位。
#[derive(Clone, Debug)]
pub struct N<T> {
    pub id: u32,
    pub tok: Tok,
    pub k: T,
}

#[derive(Clone, Debug, Default)]
pub struct Module {
    pub items: Vec<N<Item>>,
    pub parse_errors: u32,
}

// ---------------------------------------------------------------- 声明

/// 类种类：普通类 / 抽象类 / final 类。三者互斥，用枚举替代 is_abstract/is_final 两个 bool。
#[derive(Clone, Debug, PartialEq, Eq, Copy)]
pub enum ClassKind {
    Regular,
    Abstract,
    Final,
}

impl ClassKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            ClassKind::Regular => "class",
            ClassKind::Abstract => "abstract class",
            ClassKind::Final => "final class",
        }
    }

    pub fn is_abstract(&self) -> bool {
        matches!(self, ClassKind::Abstract)
    }

    pub fn is_final(&self) -> bool {
        matches!(self, ClassKind::Final)
    }
}

/// `import` 语句的导入形式，三者互斥，用枚举替代 `alias`+`names` 两个 Option。
#[derive(Clone, Debug)]
pub enum ImportKind {
    /// `import a.b`：整体导入模块，可用路径全名或末段短名。
    All,
    /// `import a.b as x`：别名导入，绑定名为 x。
    As(String),
    /// `import a.b { x, y }`：选择性导入，仅绑定列出的名字。
    Names(Vec<String>),
}

#[derive(Clone, Debug)]
pub enum Item {
    Import {
        path: Vec<String>,
        /// 互斥导入形式：整体 / as 别名 / 选择性名列表，取代原 `alias`+`names` 两个 Option。
        kind: ImportKind,
    },
    ConstDecl {
        vis: Option<String>,
        ty: Option<TPtr>,
        name: String,
        init: EPtr,
        /// 顶层属性（如 #[cfg(freestanding)] 条件编译）
        attrs: Vec<Attr>,
    },
    /// 模块级全局变量声明：`[public] [var] [ty] name[, name2...] [= init[, init2...]]`
    /// 无初始化表达式时依赖 C 静态存储期零初始化。
    /// attrs：顶层属性（如 @mmio(addr) 内存映射 IO 寄存器声明，P1-4）。
    VarDecl {
        vis: Option<String>,
        ty: Option<TPtr>,
        names: Vec<String>,
        inits: Vec<EPtr>,
        attrs: Vec<Attr>,
    },
    FuncDecl {
        vis: Option<String>,
        ret: TPtr,
        name: String,
        generics: Vec<TypeParam>,
        params: Vec<N<Param>>,
        body: Block,
        attrs: Vec<Attr>,
        /// 由入口文件的顶层语句自动包出来的隐式 `main`（文稿 9.4）
        implicit: bool,
        // 标记性属性统一由 attrs 承载（@pure / @nothrow / @ref / @export / @async 等），
        // sema 与 backend 通过 `attrs.iter().any(|a| a.name == "...")` 查询，不再保留独立 bool 字段。
    },
    ClassDecl {
        vis: Option<String>,
        class_kind: ClassKind,
        name: String,
        generics: Vec<TypeParam>,
        /// `:` 后的超类型列表：最多一个 class 父类，其余只能是 interface。
        /// 由 sema 按 kind 分拣：class → parent（单继承），interface → impls。
        impls: Vec<TPtr>,
        members: Vec<N<Member>>,
        /// 顶层 @attr（P0-5：仅占位透传；@packed/@align 仅 struct 支持）
        attrs: Vec<Attr>,
    },
    InterfaceDecl {
        vis: Option<String>,
        name: String,
        generics: Vec<TypeParam>,
        extends: Vec<TPtr>,
        methods: Vec<N<MethodSig>>,
        /// 顶层属性（如 #[cfg(target = "arm")] 条件编译）
        attrs: Vec<Attr>,
    },
    StructDecl {
        vis: Option<String>,
        name: String,
        generics: Vec<TypeParam>,
        members: Vec<N<Member>>,
        /// `@packed` / `@align(N)` 布局控制（P0-5，仅 struct）
        attrs: Vec<Attr>,
        /// P0-7：true 表示这是 `union` 声明（成员共享同一存储），kind 仍为 "struct"
        is_union: bool,
    },
    EnumDecl {
        vis: Option<String>,
        name: String,
        variants: Vec<String>,
        /// 显式判别值（`Red = 1`）；None 表示自动（前值 + 1，首个为 0）
        variant_vals: Vec<Option<i128>>,
        /// 顶层属性（如 #[cfg(target = "arm")] 条件编译）
        attrs: Vec<Attr>,
    },
    TypeAlias {
        vis: Option<String>,
        name: String,
        generics: Vec<TypeParam>,
        target: TPtr,
        /// 顶层属性（如 #[cfg(freestanding)] 条件编译）
        attrs: Vec<Attr>,
    },
    /// `extern "C" { ... }`：模块级外部 C 函数声明块（FFI）。
    /// attrs：顶层属性（如 #[cfg(target = "arm")] 条件编译）
    ExternBlock {
        funcs: Vec<N<Item>>,
        attrs: Vec<Attr>,
    },
    /// B2 编译期断言：`static_assert(cond, "msg")`（轻量档，顶层可用）。
    /// cond 须为编译期常量表达式（eval_const 求值：布尔/整数）；sema 求值为假报 E6016，
    /// 非常量报 E3061。C 层不发射（axc check 是权威检查点）。
    StaticAssert {
        cond: EPtr,
        msg: Option<String>,
    },
    /// `macro name(a, b) { ... }`：编译期宏（P1 宏系统 v1 / v2 语句宏）。
    /// 文件内有效、先声明后使用；调用点在解析完成后由 expand.rs 统一展开，
    /// sema 与 backend 不感知宏的存在（只看到展开后的 AST）。
    ///
    /// 宏体两种形态由 parser 按内容判定：
    /// - `MacroBody::Expr`：单个表达式（v1），用在表达式位置
    /// - `MacroBody::Block`：语句块（v2），用在语句位置，展开时按语句序列
    ///   就地 splice 到所在块（可含多条语句、局部变量、返回值判断等）
    MacroDecl {
        name: String,
        /// 形参名列表（无类型——宏是 AST 级替换，类型由调用点决定）
        params: Vec<String>,
        body: MacroBody,
    },
}

/// 宏体形态（P1 宏系统 v2）：表达式宏 or 语句块宏。
#[derive(Clone, Debug)]
pub enum MacroBody {
    /// 单表达式宏体：`macro max2(a, b) { a > b ? a : b }`
    Expr(EPtr),
    /// 语句块宏体：`macro swap(a, b) { int t = a; a = b; b = t; }`
    Block(Block),
}

/// 方法种类：普通方法 / static / override / abstract。四者互斥，用枚举替代 is_static/is_override/is_abstract 三个 bool。
#[derive(Clone, Debug, PartialEq, Eq, Copy)]
pub enum MethodKind {
    Plain,
    Static,
    Override,
    Abstract,
}

impl MethodKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            MethodKind::Plain => "method",
            MethodKind::Static => "static method",
            MethodKind::Override => "override method",
            MethodKind::Abstract => "abstract method",
        }
    }

    pub fn is_static(&self) -> bool {
        matches!(self, MethodKind::Static)
    }

    pub fn is_override(&self) -> bool {
        matches!(self, MethodKind::Override)
    }

    pub fn is_abstract(&self) -> bool {
        matches!(self, MethodKind::Abstract)
    }
}

#[derive(Clone, Debug)]
pub enum Member {
    Field {
        vis: Option<String>,
        ty: TPtr,
        name: String,
        /// 字段定义时的初始值（如 `class Foo { int x = 10; }` 的 `10`）。
        /// None 表示无定义时初始值，需在构造函数中显式赋值。
        init: Option<EPtr>,
        /// P0-8：位域宽度（`int x : 3`）；None 表示普通字段
        bit_width: Option<u32>,
        /// A4：`@volatile` 字段，C 层生成 `volatile` 类型限定符，禁止编译器优化该字段的读写
        volatile: bool,
    },
    Ctor {
        name: String,
        params: Vec<N<Param>>,
        /// C++ 风格构造函数初始化列表 `: Base(args)`，在构造函数体执行前调用直接父类构造函数
        init: Option<(String, Vec<N<Arg>>)>,
        body: Block,
    },

    Method {
        vis: Option<String>,
        method_kind: MethodKind,
        ret: TPtr,
        name: String,
        /// 方法级类型形参（P2 泛型方法）：`public T pick<T>(T a, T b)`——
        /// 调用点物化到方法实例（虚派发不支持泛型，抽象/接口方法仍报 E2022）
        targs: Vec<TypeParam>,
        params: Vec<N<Param>>,
        body: Block,
    },
    /// 类/struct/interface/enum/type 别名 嵌套在类里
    Item(Box<N<Item>>),
}

#[derive(Clone, Debug)]
pub struct MethodSig {
    pub ret: TPtr,
    pub name: String,
    pub params: Vec<N<Param>>,
    pub default_body: Option<Block>,
}

#[derive(Clone, Debug)]
pub struct TypeParam {
    pub tok: Tok,
    pub name: String,
    /// true 表示这是 const 泛型参数（如 `const N`），其值为编译期整数，而非类型
    pub is_const: bool,
    pub constraints: Vec<String>,
}

#[derive(Clone, Debug)]
pub struct Param {
    /// None 表示普通按值参数；Some(BorrowKind::Const) 表示 `ref const`；Some(BorrowKind::Mut) 表示 `ref` / `ref mut`。
    pub borrow: Option<BorrowKind>,
    pub ty: TPtr,
    pub name: String,
    pub varargs: bool,          // true 表示该参数为可变参数 (...)，须为最后一个参数
    /// 函数参数默认值（C++ 风格 `int x = 0`）：None 表示必传，Some 表示可选
    pub default: Option<EPtr>,
}

#[derive(Clone, Debug)]
pub struct Arg {
    pub expr: EPtr,
    pub borrow: bool,
}

/// `@os(...)` / `@arch(...)`
#[derive(Clone, Debug)]
pub struct Attr {
    pub tok: Tok,
    pub name: String,
    pub args: Vec<String>,
}

// ---------------------------------------------------------------- 语句

#[derive(Clone, Debug)]
pub struct Block {
    pub tok: Tok,
    pub stmts: Vec<SPtr>,
}

/// `select` 的单个分支：`case <chanop> { body }`。
/// 通道方向（发送/接收）由 sema/codegen 按 lhs/rhs 的静态类型判断，无需在 AST 中冗余存储 op 字符串。
#[derive(Clone, Debug)]
pub struct SelectCase {
    pub lhs: EPtr,
    pub rhs: EPtr,
    pub body: Block,
}

/// 赋值运算符：`=`、`+=`、`-=`、`*=`、`/=`、`%=`、`??=`。
/// 复合赋值的首字符可映射为等价的 BinaryOp（用于 codegen 复用 binop_c）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AssignOp {
    Assign,       // =
    AddAssign,    // +=
    SubAssign,    // -=
    MulAssign,    // *=
    DivAssign,    // /=
    ModAssign,    // %=
    NullAssign,   // ??=
}

impl AssignOp {
    /// 映射为等价的 BinaryOp（复合赋值可复用二元运算 codegen）
    pub fn to_binop(&self) -> Option<BinaryOp> {
        match self {
            AssignOp::AddAssign => Some(BinaryOp::Add),
            AssignOp::SubAssign => Some(BinaryOp::Sub),
            AssignOp::MulAssign => Some(BinaryOp::Mul),
            AssignOp::DivAssign => Some(BinaryOp::Div),
            AssignOp::ModAssign => Some(BinaryOp::Mod),
            _ => None,
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            AssignOp::Assign => "=",
            AssignOp::AddAssign => "+=",
            AssignOp::SubAssign => "-=",
            AssignOp::MulAssign => "*=",
            AssignOp::DivAssign => "/=",
            AssignOp::ModAssign => "%=",
            AssignOp::NullAssign => "??=",
        }
    }

    /// 从 token kind 字符串解析赋值运算符。
    pub fn from_str(s: &str) -> Option<Self> {
        match s {
            "=" => Some(AssignOp::Assign),
            "+=" => Some(AssignOp::AddAssign),
            "-=" => Some(AssignOp::SubAssign),
            "*=" => Some(AssignOp::MulAssign),
            "/=" => Some(AssignOp::DivAssign),
            "%=" => Some(AssignOp::ModAssign),
            "??=" => Some(AssignOp::NullAssign),
            _ => None,
        }
    }
}

/// 自增/自减运算符：`++x` / `--x` / `x++` / `x--`。
/// 当前 parser 只产出后置（PostInc/PostDec），前置由一元运算符路径处理，
/// 枚举保留全量以供将来扩展。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum IncDecOp {
    PreInc,
    PreDec,
    PostInc,
    PostDec,
}

impl IncDecOp {
    pub fn as_str(&self) -> &'static str {
        match self {
            IncDecOp::PreInc => "++",
            IncDecOp::PreDec => "--",
            IncDecOp::PostInc => "++",
            IncDecOp::PostDec => "--",
        }
    }

    pub fn is_inc(&self) -> bool {
        matches!(self, IncDecOp::PreInc | IncDecOp::PostInc)
    }

    /// 从 token kind 字符串解析自增自减运算符（parser 中为后置形式）。
    pub fn from_str(s: &str) -> Option<Self> {
        match s {
            "++" => Some(IncDecOp::PostInc),
            "--" => Some(IncDecOp::PostDec),
            _ => None,
        }
    }
}

impl std::fmt::Display for IncDecOp {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.as_str())
    }
}

#[derive(Clone, Debug)]
pub enum Stmt {
    Block(Block),
    VarDecl {
        names: Vec<String>,
        /// 可选显式类型注解（`var x: int = 1`）；None 表示类型推断。
        ty: Option<TPtr>,
        inits: Vec<EPtr>,
        /// A4 语句级变量属性（如 @volatile）；顶层/局部共用。
        attrs: Vec<Attr>,
        /// 阶段 1 自动释放：若类型为 string/bytes/数组等需释放类型，作用域退出时自动调用对应释放函数。
        /// 由 sema 在 check_var_decl 中根据类型自动设置，用户无需手动写 defer free()。
        auto_drop: bool,
    },
    VarTuple {
        /// 元组解构绑定：`Pat::Tuple { pats: [Bind(a), Bind(b)] }`，`_` 为 `Pat::Wild`。
        /// 取代旧的 `names: Vec<String>`，与 `Pat::Tuple` 统一，支持通用模式绑定。
        pat: Pat,
        init: EPtr,
    },
    /// 语句级 const（与模块级 ConstDecl 同构；sema 走 check_local_const）
    Const {
        vis: Option<String>,
        ty: Option<TPtr>,
        name: String,
        init: EPtr,
        attrs: Vec<Attr>,
    },
    /// 表达式语句 / 赋值 / 后缀 ++ --
    Simple {
        lhs: EPtr,
        op: Option<AssignOp>,
        rhs: Option<EPtr>,
        incdec: Option<IncDecOp>,
    },
    /// 并行元组赋值：`a, b = b, a` / `x, y = f()`（右侧先全部求值，再按位置解构给左侧）
    /// 借鉴 Python `a, b = b, a`，编译期展开为临时变量 + 逐个赋值，C11 后端无感知。
    TupleAssign {
        lhs: Vec<EPtr>,
        rhs: Vec<EPtr>,
    },
    If(Box<IfNode>),
    Match(Box<MatchNode>),
    For {
        label: Option<String>,
        kind: ForKind,
        body: Block,
    },
    /// `go f()`：Go 风格协程启动语句，在新线程中执行 `call`，不等待结果（fire-and-forget）。
    /// 与 `thread(f, ctx)` + `handle.join()` 的多步调用对等，用户层面只需一行。
    Go {
        call: EPtr,
    },
    /// `select { case ch <- v: { ... }; case v <- ch: { ... }; default: { ... } }`：
    /// Go 风格通道多路复用。就绪分支随机选一个执行，无就绪时执行 default（有则），
    /// 否则阻塞直到有分支就绪。方向与 ChanOp 一致：lhs 为 Channel 为发送，rhs 为
    /// Channel 为接收。
    Select {
        cases: Vec<SelectCase>,
        default: Option<Block>,
    },
    Return {
        value: Option<EPtr>,
    },
    /// `try { } catch (error e) { } catch (error.Variant e) { } finally { }`
    ///
    /// 块内 `throw` 与失败展开都跳到本块的 catch 链，而不是返回调用方。
    TryCatch(Box<TryCatchNode>),
    /// `defer call`：作用域退出时总是执行（与 Go 的 defer 一致）。
    /// 若需区分成功/失败路径，可在被延迟调用的函数内部读取
    /// 编译器内置布尔标志 `ax_scope_ok`（`throw` 时为 `false`，`catch` 后恢复为 `true`）。
    Defer {
        call: EPtr,
    },
    Break {
        label: Option<String>,
    },
    Continue {
        label: Option<String>,
    },
    /// `unsafe { ... }`：不安全块，包裹调用 extern 函数等操作。
    Unsafe {
        body: Block,
    },
    /// `with expr as name { body }`：Python 风格上下文管理器。
    /// 求值 expr，调用其 `enter()` 方法将结果绑定给 name，
    /// 执行 body，无论正常结束还是异常都调用 `exit()`。
    With {
        expr: EPtr,
        name: String,
        body: Block,
    },
    /// B2 块级编译期断言（与 Item::StaticAssert 同构；sema 走 check_static_assert）
    StaticAssert {
        cond: EPtr,
        msg: Option<String>,
    },
}

/// IfNode 语句与表达式两用（if 作表达式是语言特性）。
#[derive(Clone, Debug)]
pub struct IfNode {
    pub cond: EPtr,
    pub then_: Block,
    pub els: Option<IfTail>,
}

#[derive(Clone, Debug)]
pub enum IfTail {
    Block(Block),
    If(Box<N<IfNode>>),
}

/// `try` 块的语法节点。`catches` 为空表示只写了 `finally`。
#[derive(Clone, Debug)]
pub struct TryCatchNode {
    pub body: Block,
    pub catches: Vec<CatchArm>,
    pub finally: Option<Block>,
}

#[derive(Clone, Debug)]
pub struct CatchArm {
    /// `None` 表示 `catch (error e)`，捕获任意变体；
    /// `Some("NotFound")` 表示 `catch (error.NotFound e)`。
    pub variant: Option<String>,
    /// 变体名（或 `error` 本身）的位置，报诊断时指这里。
    pub variant_tok: Tok,
    pub name: String,
    pub name_tok: Tok,
    pub body: Block,
}

/// `match (expr) { v => ...; _ => ...; }` 语句节点。
/// 分支体为语句块（Block），与 match 的单表达式臂体不同。
/// `scrutinee: None` 表示无表达式的 match（`match { cond => ... }`，等价 if 链）。
#[derive(Clone, Debug)]
pub struct MatchNode {
    pub scrutinee: Option<EPtr>,
    pub arms: Vec<MatchArm>,
}

#[derive(Clone, Debug)]
pub struct MatchArm {
    pub tok: Tok,
    /// 空 vec 表示 `_`（通配符/兜底）分支；非空表示 `v1, v2, ... =>`（值 match，pat 为 Pat::Lit）
    /// 或 `T [x] =>`（类型 match，pat 为 Pat::Type，可选绑定变量 x）
    pub pats: Vec<N<Pat>>,
    pub body: Block,
    /// `fallthrough`：落入下一个分支（仅 int/enum C match 路径有效；无表达式 match / if 链路径禁止）
    pub fallthrough: bool,
}

#[derive(Clone, Debug)]
pub enum ForKind {
    Range {
        var: String,
        lo: EPtr,
        hi: EPtr,
        inclusive: bool,
        step: Option<EPtr>,
    },
    /// 遍历循环：`for v in iter`（var2=None）或 `for k, v in iter`（var2=Some）
    Iter {
        var: String,
        var2: Option<String>,
        iterable: EPtr,
    },
    /// C 风格三段式 for：`for init; cond; step { }`
    /// init/step 可省略（为 None），cond 可省略（表示死循环，等价于 `for { }`）
    /// init 可为表达式或变量声明（Go 风格 `i := 0` / C 风格 `int i = 0` / axlang 风格 `var i = 0`）
    /// step 可为表达式或自增后缀（`i++` / `i--`）
    CStyle {
        init: Option<ForInit>,
        cond: Option<EPtr>,
        step: Option<ForStep>,
    },
}

/// C 风格 for 的 init 部分：表达式或变量声明。
/// 表达式形式：`for j; ...`（空 init 由 Option<ForInit> 的 None 表示）
/// 变量声明用于支持 Go 风格 `for i := 0; ...`、C 风格 `for int i = 0; ...`
/// 和 axlang 风格 `for var i = 0; ...`。
#[derive(Clone, Debug)]
pub enum ForInit {
    Expr { expr: EPtr },
    /// 与 Stmt::VarDecl 保持同款字段（names/inits/auto_drop/ty/attrs），
    /// 供三段式 for 的变量声明 init 使用（`for var i = 0; ...`）。
    VarDecl {
        names: Vec<String>,
        /// 可选显式类型注解（`for var i: int = 0`）；None 表示类型推断。
        ty: Option<TPtr>,
        inits: Vec<EPtr>,
        /// 顶层属性（如 @volatile）。
        attrs: Vec<Attr>,
        /// 阶段 1 自动释放：由 sema 在检查阶段根据类型自动设置。
        auto_drop: bool,
    },
}

/// for 的 step 部分：支持 `i++` / `i--` 以及普通表达式（如 `i = i + 1`）。
#[derive(Clone, Debug)]
pub enum ForStep {
    IncDec { lhs: EPtr, op: IncDecOp },
    Expr { expr: EPtr },
}

// ---------------------------------------------------------------- 表达式

#[derive(Clone, Debug)]
pub enum SPart {
    Text(String),
    Interp { expr: EPtr, fmt: Option<u32> },
}

/// 引用类型：`&x`（共享/只读）或 `&mut x`（可变）。
/// 取代 `Expr::AddrOf` 中原有的 `mutable: bool`，语义更自明，且支持穷尽性检查。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RefKind {
    /// `&x`：共享引用，只读。
    Shared,
    /// `&mut x`：可变引用，可读写。
    Mutable,
}

/// 参数 / 变量的引用修饰：None 表示普通按值传递，Some 表示按引用传递。
/// 与 `RefKind` 并列，语义上 `Const` 对应 `ref const`（只读引用），`Mut` 对应 `ref` / `ref mut`（可变引用）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BorrowKind {
    Const,
    Mut,
}

impl std::fmt::Display for BorrowKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            BorrowKind::Const => write!(f, "ref const "),
            BorrowKind::Mut => write!(f, "ref mut "),
        }
    }
}

#[derive(Clone, Debug)]
pub enum Expr {
    IntLit { value: i128, raw: String },
    FloatLit { value: f64, raw: String, is_f32: bool },
    DecLit { coeff: i128, scale: i32, raw: String },
    BoolLit { value: bool },
    NullLit,
    StrLit { parts: Vec<SPart> },
    Path { segs: Vec<String>, args: Vec<TPtr> },
    This,
    /// `Base::member` 作用域解析：访问直接父类 Base 的成员（字段/方法/构造函数）
    /// 用于替代原 `super` 关键字，C++ 风格 `::` 作用域解析运算符。
    ScopeRes { base: String, member: String },
    TupleLit { elems: Vec<EPtr> },
    ArrayLit { elems: Vec<EPtr> },
    /// 类型字面量表达式：`int[]`、`string[]` 等，表示该类型的空数组（方案 A：var x = int[]）
    ArrayTypeLit { elem_ty: TPtr },
    BraceLit { pairs: Vec<(String, EPtr)> },
    Call { callee: EPtr, args: Vec<N<Arg>> },
    MethodCall {
        recv: EPtr,
        name: String,
        /// 显式类型实参（P2 泛型方法）：`obj.m<int>(...)`——仅当 `<...>`
        /// 解析成功且紧跟 `(` 时才填充，否则为空（`a.b < c` 不误判）
        targs: Vec<TPtr>,
        args: Vec<N<Arg>>,
    },
    FieldAccess { recv: EPtr, name: String },
    SafeAccess { recv: EPtr, name: String },
    SafeCall { recv: EPtr, name: String, args: Vec<N<Arg>> },
    Index { recv: EPtr, index: EPtr },
    /// 取地址 `&x` / 可变引用 `&mut x`：结果类型为 `Ptr(T)`，操作数必须是 place（左值）
    AddrOf { operand: EPtr, kind: RefKind },
    /// 解引用 `*p`
    Deref { operand: EPtr },
    /// 模块级全局变量引用：读取全局变量的值
    GlobalRef { name: String },
    /// `++x` / `--x`（前置，postfix=false）或 `x++` / `x--`（后置，postfix=true）。
    /// 前置返回递增/递减后的新值；后置返回递增/递减前的旧值。
    Unary { op: UnaryOp, operand: EPtr, postfix: bool },
    Binary { op: BinaryOp, lhs: EPtr, rhs: EPtr },
    Ternary { cond: EPtr, then_: EPtr, els: EPtr },
    Coalesce { lhs: EPtr, rhs: EPtr },
    Range { lo: EPtr, hi: EPtr, inclusive: bool },
    Try { inner: EPtr },
    /// `throw error.Variant("msg")` 作为表达式（类型为 Never，不产出正常值）。
    /// 用于 `return throw expr` 等语法位置。
    Throw { variant: String, msg: EPtr },
    /// `new T(...)` / `new T<args>(...)`（P1 泛型特化：显式类型实参）
    New { path: Vec<String>, targs: Vec<TPtr>, args: Vec<N<Arg>> },
    If(Box<IfNode>),
    /// `match expr { ... => ... }` 作为表达式：每个臂体块的最后一条表达式作为分支值，
    /// 整个 match 产生一个值。与 Stmt::Match 复用 MatchNode，sema/codegen
    /// 根据上下文区分语句形式（void）与表达式形式（有返回值）。
    Match(Box<MatchNode>),
    AnonFunc { params: Vec<N<Param>>, body: Block },
    /// 块字面量 `{ 语句... }`（P2 宏片段）：只允许作为语句宏的实参
    /// （`m({ ... })`），展开时整块 splice 到宏体内片段形参的使用点。
    /// 出现在其他位置（普通函数实参 / 表达式宏实参 / 表达式位置）由
    /// sema 报 E2023。
    BlockLit { body: Block },
    /// `is(T == Type)` / `is(T : Interface)` / `is(typeof(Expr) == Type)`：编译期类型查询，返回 bool
    IsType {
        /// 检查方式：Eq (==), Impl (:), TypeofEq (typeof(Expr) == Type), IsAs (x as Type)
        kind: IsTypeKind,
        /// 类型（或左侧类型）
        ty: Option<TPtr>,
        /// 右侧类型（用于 eq/impl）
        target: Option<TPtr>,
        /// 表达式（用于 typeof_eq / IsAs）
        expr: Option<EPtr>,
        /// 接口名（用于 impl）
        interface: Option<Vec<String>>,
    },
    /// `alignof(T)`：编译期求类型对齐，返回 usize（C11 `_Alignof(T)`）。
    /// 双形式（P1 收尾）：类型形式 `alignof(int)`（ty），或表达式形式
    /// `alignof(x)`（expr，取变量类型再生成 `_Alignof(CType)`）。
    /// 消歧规则（遵循 C 语义）：带括号的 `alignof(X)` 优先按类型处理——若 X 是
    /// 已定义类型（内建标量或用户类型），按类型求对齐；若 X 不是类型名但为
    /// 变量/全局/常量名，按表达式形式降级，取其类型对齐；若既非类型也非变量，
    /// 按类型 resolve（由既有规则报错）。
    AlignOf { ty: Option<TPtr>, expr: Option<EPtr> },
    /// `sizeof(T)`：编译期取实参类型的存储大小，返回 int（C11 `sizeof(CType)`）。
    /// 双形式同 alignof（P2 收尾）：类型形式 `sizeof(int)` / 泛型实例
    /// `sizeof(Box<int>)`（ty），或表达式形式 `sizeof(x)`（expr）。
    /// 消歧规则同 alignof：带括号的 `sizeof(X)` 优先按类型处理，X 为已定义类型
    /// 时按类型求大小；X 为变量/全局/常量名时按表达式形式降级，取其类型大小。
    SizeOf { ty: Option<TPtr>, expr: Option<EPtr> },
    /// `offsetof(Type, field)`：编译期求字段在结构体/类中的字节偏移量（C11 `offsetof`）。
    /// 第一个实参为类型（ty），第二个实参为字段名（field，标识符，非表达式）。
    /// 返回 int（size_t）。
    OffsetOf { ty: Option<TPtr>, field: Option<String> },
    /// `<-ch`：从通道接收一个值（表达式形式），用于 `x = <-ch` 或 `<-ch` 单独成句。
    /// 结果类型为通道元素类型（当前 Channel 为 int）。
    ChanRecv { chan: EPtr },
    /// `ch <- v`：向通道发送一个值（表达式形式），用于 `ch <- v;` 或作为更大表达式的一部分。
    /// `chan` 必须是 Channel 类型，`value` 必须是 int（或可强制转为 int）。
    /// 返回 int（发送结果码，0 表示成功）。
    ChanSend { chan: EPtr, value: EPtr },
    /// P6 异步编程：`await expr` 表达式。await 只能出现在 async 函数体内，
    /// 对 Future<T> 求值并解包为 T，挂起当前协程直到 Future 完成。
    Await { operand: EPtr },
    /// B2 `static_assert(cond, "msg")` 作为表达式：编译期断言，cond 必须是编译期常量表达式。
    /// 返回 int（断言通过为 1，失败为 0，且会产生编译错误）。
    StaticAssert { cond: EPtr, msg: Option<String> },
}

// C 预处理器 `#` / `##` 运算符已砍掉，ax 不保留任何宏操作，
// 需要时内嵌 C 代码实现字符串化或 token 拼接。

// ---------------------------------------------------------------- 类型

#[derive(Clone, Debug)]
pub enum Ty {
    Named { path: Vec<String>, args: Vec<TPtr> },
    /// 编译期整数常量（const 泛型实参，如 `Buffer<int, 4>` 中的 `4`）
    ConstInt { value: i128 },
    Array { elem: TPtr, len: Option<EPtr> },
    Nullable { inner: TPtr },
    /// 函数类型 `func(T1, ...) R`：`varargs` 为 true 表示末尾带 `...`
    Func { params: Vec<TPtr>, ret: TPtr, varargs: bool },
    /// P6 异步编程：`Future<T>` 类型，表示一个异步计算的句柄
    Future { inner: TPtr },
    /// 指针类型 `T*`
    Ptr { inner: TPtr },
    /// P4-C 切片类型 `Slice<T>`：数组/动态数组的视图（指针+长度，不拥有底层数据）
    Slice { elem: TPtr },
    /// `drop T*`：带作用域自动释放的指针。离开作用域时由编译器自动生成
    /// `ax_free(*ptr)`，用户无需手动 `free`。仅对显式标记的指针生效。
    Drop { inner: TPtr },
    /// Map 类型 `map<K, V>`，如 `map<string, int>`、`map<int, string[]>`
    Map { k: TPtr, v: TPtr },
    Tuple { elems: Vec<TPtr> },
    /// P7 联合类型 `A | B | C`：成员类型列表，去重后顺序保留
    Union { members: Vec<TPtr> },
}

/// `is` 表达式的检查方式，替代原先的魔法字符串，保证类型安全并便于静态检查。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum IsTypeKind {
    /// `is(T == Type)`：两个类型相等
    Eq,
    /// `is(T : Interface)`：类型实现接口
    Impl,
    /// `is(typeof(Expr) == Type)`：表达式的 typeof 与类型相等
    TypeofEq,
    /// `is x as Type`：表达式 x 窄化为目标类型
    IsAs,
}

impl std::fmt::Display for IsTypeKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            IsTypeKind::Eq => write!(f, "eq"),
            IsTypeKind::Impl => write!(f, "impl"),
            IsTypeKind::TypeofEq => write!(f, "typeof_eq"),
            IsTypeKind::IsAs => write!(f, "is_as"),
        }
    }
}

/// 一元运算符，替代原先的魔法字符串，保证类型安全并便于静态检查。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UnaryOp {
    /// `!` 逻辑非
    Not,
    /// `-` 算术取负
    Neg,
    /// `~` 按位取反
    BitNot,
    /// `++x` 前置自增
    PreInc,
    /// `--x` 前置自减
    PreDec,
    /// `x++` 后置自增
    PostInc,
    /// `x--` 后置自减
    PostDec,
}

impl std::fmt::Display for UnaryOp {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            UnaryOp::Not => write!(f, "!"),
            UnaryOp::Neg => write!(f, "-"),
            UnaryOp::BitNot => write!(f, "~"),
            UnaryOp::PreInc => write!(f, "++"),
            UnaryOp::PreDec => write!(f, "--"),
            UnaryOp::PostInc => write!(f, "++"),
            UnaryOp::PostDec => write!(f, "--"),
        }
    }
}

impl UnaryOp {
    /// 从 token kind 字符串解析一元运算符。
    pub fn from_str(s: &str) -> Option<Self> {
        match s {
            "!" => Some(UnaryOp::Not),
            "-" => Some(UnaryOp::Neg),
            "~" => Some(UnaryOp::BitNot),
            "++" => Some(UnaryOp::PreInc),
            "--" => Some(UnaryOp::PreDec),
            _ => None,
        }
    }
}

/// 二元运算符，替代原先的魔法字符串，保证类型安全并便于静态检查。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BinaryOp {
    /// `=` 赋值
    Assign,
    /// `||` 逻辑或
    Or,
    /// `&&` 逻辑与
    And,
    /// `==` 相等
    Eq,
    /// `!=` 不等
    Ne,
    /// `<` 小于
    Lt,
    /// `<=` 小于等于
    Le,
    /// `>` 大于
    Gt,
    /// `>=` 大于等于
    Ge,
    /// `|` 按位或
    BitOr,
    /// `^` 按位异或
    BitXor,
    /// `&` 按位与
    BitAnd,
    /// `<<` 左移
    Shl,
    /// `>>` 右移
    Shr,
    /// `+` 加
    Add,
    /// `-` 减
    Sub,
    /// `*` 乘
    Mul,
    /// `/` 除
    Div,
    /// `%` 取模
    Mod,
}

impl std::fmt::Display for BinaryOp {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            BinaryOp::Assign => write!(f, "="),
            BinaryOp::Or => write!(f, "||"),
            BinaryOp::And => write!(f, "&&"),
            BinaryOp::Eq => write!(f, "=="),
            BinaryOp::Ne => write!(f, "!="),
            BinaryOp::Lt => write!(f, "<"),
            BinaryOp::Le => write!(f, "<="),
            BinaryOp::Gt => write!(f, ">"),
            BinaryOp::Ge => write!(f, ">="),
            BinaryOp::BitOr => write!(f, "|"),
            BinaryOp::BitXor => write!(f, "^"),
            BinaryOp::BitAnd => write!(f, "&"),
            BinaryOp::Shl => write!(f, "<<"),
            BinaryOp::Shr => write!(f, ">>"),
            BinaryOp::Add => write!(f, "+"),
            BinaryOp::Sub => write!(f, "-"),
            BinaryOp::Mul => write!(f, "*"),
            BinaryOp::Div => write!(f, "/"),
            BinaryOp::Mod => write!(f, "%"),
        }
    }
}

impl BinaryOp {
    /// 从 token kind 字符串解析二元运算符。
    pub fn from_str(s: &str) -> Option<Self> {
        match s {
            "=" => Some(BinaryOp::Assign),
            "||" => Some(BinaryOp::Or),
            "&&" => Some(BinaryOp::And),
            "==" => Some(BinaryOp::Eq),
            "!=" => Some(BinaryOp::Ne),
            "<" => Some(BinaryOp::Lt),
            "<=" => Some(BinaryOp::Le),
            ">" => Some(BinaryOp::Gt),
            ">=" => Some(BinaryOp::Ge),
            "|" => Some(BinaryOp::BitOr),
            "^" => Some(BinaryOp::BitXor),
            "&" => Some(BinaryOp::BitAnd),
            "<<" => Some(BinaryOp::Shl),
            ">>" => Some(BinaryOp::Shr),
            "+" => Some(BinaryOp::Add),
            "-" => Some(BinaryOp::Sub),
            "*" => Some(BinaryOp::Mul),
            "/" => Some(BinaryOp::Div),
            "%" => Some(BinaryOp::Mod),
            _ => None,
        }
    }
}

// ---------------------------------------------------------------- 模式

#[derive(Clone, Debug)]
pub enum Pat {
    Lit { expr: EPtr },
    Range { lo: EPtr, hi: EPtr, inclusive: bool },
    Enum { ty: Vec<String>, variant: String },
    Result { is_ok: bool, bind: String },
    Type { ty: TPtr, bind: String },
    Wild,
    Bind { name: String },
    /// 多值替代模式：`1,3,6 =>` 表示任意一个匹配即可
    /// 子模式仅限非绑定模式（Lit / Range / Enum / Wild），不含 Bind/Type/Result/Struct/Tuple
    Multi { pats: Vec<N<Pat>> },
    /// 结构体解构模式：`Point { x: 1, y: p }`
    /// ty 为类型全路径（如 ["geom", "Point"]），fields 为字段名到子模式的映射
    Struct { ty: Vec<String>, fields: Vec<(String, N<Pat>)> },
    /// 元组解构模式：`(a, b, c)` 或 `(1, 2)`
    Tuple { pats: Vec<N<Pat>> },
}

// ---------------------------------------------------------------- dump

fn vis_s(v: &Option<String>) -> &str {
    v.as_deref().unwrap_or("private")
}

pub fn dump_module(mod_: &Module) -> String {
    let mut out: Vec<String> = Vec::new();
    for it in &mod_.items {
        dump_item(&it.k, &it.tok, 1, &mut out);
    }
    out.join("\n")
}

fn w(out: &mut Vec<String>, ind: usize, s: String) {
    out.push(format!("{}{}", "  ".repeat(ind), s));
}

fn dump_item(it: &Item, tok: &Tok, ind: usize, out: &mut Vec<String>) {
    match it {
        Item::Import { path, .. } => w(out, ind, format!("IMPORT {}", path.join("."))),
        Item::ConstDecl { name, ty, init, .. } => w(
            out,
            ind,
            format!(
                "CONST {} ty={} init={}",
                name,
                ty.as_ref().map_or("<infer>".to_string(), |t| ex_ty(t)),
                ex(init)
            ),
        ),
        Item::VarDecl { names, ty, inits, .. } => w(
            out,
            ind,
            format!(
                "VAR {} ty={} inits=[{}]",
                names.join(","),
                ty.as_ref().map_or("<infer>".to_string(), |t| ex_ty(t)),
                inits.iter().map(|e| ex(e)).collect::<Vec<_>>().join(",")
            ),
        ),
        Item::FuncDecl {
            vis,
            ret,
            name,
            generics,
            params,
            body,
            attrs,
            ..
        } => {
            let attr_s = if attrs.is_empty() {
                String::new()
            } else {
                format!(" attrs=[{}]", attrs.iter().map(|a| format!("@{}{}", a.name, if a.args.is_empty() { String::new() } else { format!("({})", a.args.join(",")) })).collect::<Vec<_>>().join(" "))
            };
            w(
                out,
                ind,
                format!(
                    "FUNC {} vis={} ret={} generics={}{}",
                    name,
                    vis_s(vis),
                    ex_ty(ret),
                    dump_generics(generics),
                    attr_s
                ),
            );
            w(out, ind + 1, format!("PARAMS {}", dump_params(params)));
            dump_block(body, ind + 1, out);
        }
        Item::ClassDecl {
            vis,
            name,
            impls,
            members,
            ..
        } => {
            let mut s = format!("CLASS {} vis={}", name, vis_s(vis));
            if !impls.is_empty() {
                s += &format!(
                    " : {}",
                    impls.iter().map(ex_ty).collect::<Vec<_>>().join(",")
                );
            }
            w(out, ind, s);
            for m in members {
                dump_member(&m.k, ind + 1, out);
            }
        }
        Item::InterfaceDecl {
            name,
            extends,
            methods,
            ..
        } => {
            w(
                out,
                ind,
                format!(
                    "INTERFACE {} :={}",
                    name,
                    extends.iter().map(ex_ty).collect::<Vec<_>>().join(",")
                ),
            );
            for m in methods {
                w(
                    out,
                    ind + 1,
                    format!(
                        "SIG {}{} ret={}",
                        m.k.name,
                        dump_params(&m.k.params),
                        ex_ty(&m.k.ret)
                    ),
                );
            }
        }
        Item::StructDecl { name, members, is_union, .. } => {
            let kw = if *is_union { "UNION" } else { "STRUCT" };
            w(out, ind, format!("{} {}", kw, name));
            for m in members {
                dump_member(&m.k, ind + 1, out);
            }
        }
        Item::EnumDecl { name, variants, variant_vals, .. } => {
            let vals: Vec<String> = variants
                .iter()
                .zip(variant_vals)
                .map(|(v, val)| match val {
                    Some(x) => format!("{}={}", v, x),
                    None => v.clone(),
                })
                .collect();
            w(out, ind, format!("ENUM {} variants={}", name, vals.join(",")));
        }
        Item::TypeAlias { name, target, .. } => {
            w(out, ind, format!("TYPE {} = {}", name, ex_ty(target)));
        }
        Item::ExternBlock { funcs, .. } => {
            w(out, ind, format!("EXTERN_BLOCK n_funcs={}", funcs.len()));
            for f in funcs {
                if let Item::FuncDecl { name, ret, params, .. } = &f.k {
                    w(out, ind + 1, format!("FUNC {} ret={} params={}", name, ex_ty(ret), dump_params(params)));
                }
            }
        }
        Item::StaticAssert { cond, msg } => w(
            out,
            ind,
            format!(
                "STATIC_ASSERT {} msg={}",
                ex(cond),
                msg.as_deref().unwrap_or("<none>")
            ),
        ),
        Item::MacroDecl { name, params, body } => {
            match body {
                MacroBody::Expr(e) => w(
                    out,
                    ind,
                    format!("MACRO {}({}) body={}", name, params.join(", "), ex(e)),
                ),
                MacroBody::Block(b) => {
                    w(out, ind, format!("MACRO {}({}) stmt-body", name, params.join(", ")));
                    dump_block(b, ind + 1, out);
                }
            }
        }
    }
    let _ = tok;
}

fn dump_member(m: &Member, ind: usize, out: &mut Vec<String>) {
    match m {
        Member::Field { vis, ty, name, init, bit_width, volatile } => w(
            out,
            ind,
            format!(
                "FIELD {} vis={} ty={}{}{}{}",
                name,
                vis_s(vis),
                ex_ty(ty),
                init.as_ref().map(|i| format!(" = {}", ex(i))).unwrap_or_default(),
                if *volatile { " volatile" } else { "" },
                bit_width.map(|b| format!(" : {}", b)).unwrap_or_default()
            ),
        ),
        Member::Ctor { name, params, init, body } => {
            w(out, ind, format!("CTOR {} params={}", name, dump_params(params)));
            if let Some((base, args)) = init {
                w(out, ind + 1, format!("INIT : {} ({} args)", base, args.len()));
            }
            dump_block(body, ind + 1, out);
        }
        Member::Method {
            vis,
            method_kind,
            ret,
            name,
            targs: _,
            params,
            body,
        } => {
            let kind_s = match method_kind {
                MethodKind::Static => " static",
                MethodKind::Override => " override",
                MethodKind::Abstract => " abstract",
                MethodKind::Plain => "",
            };
            w(
                out,
                ind,
                format!(
                    "METHOD{} {} vis={} ret={}",
                    name,
                    kind_s,
                    vis_s(vis),
                    ex_ty(ret)
                ),
            );
            w(out, ind + 1, format!("PARAMS {}", dump_params(params)));
            dump_block(body, ind + 1, out);
        }
        Member::Item(it) => dump_item(&it.k, &it.tok, ind, out),
    }
}

fn dump_block(b: &Block, ind: usize, out: &mut Vec<String>) {
    for s in &b.stmts {
        dump_stmt(&s.k, &s.tok, ind, out);
    }
}

fn dump_stmt(s: &Stmt, tok: &Tok, ind: usize, out: &mut Vec<String>) {
    match s {
        Stmt::Block(b) => {
            w(out, ind, "BLOCK".to_string());
            dump_block(b, ind + 1, out);
        }
        Stmt::VarDecl {
            names,
            inits,
            ..
        } => w(
            out,
            ind,
            format!(
                "VAR {} inits=[{}]",
                names.join(","),
                inits.iter().map(|e| ex(e)).collect::<Vec<_>>().join(",")
            ),
        ),
        Stmt::VarTuple { pat, init } => {
            let pat_s = match &pat {
                Pat::Tuple { pats } => format!("({})", pats.iter().map(dump_pat).collect::<Vec<_>>().join(", ")),
                _ => format!("{:?}", pat),
            };
            w(out, ind, format!("VAR_TUPLE {} = {}", pat_s, ex(init)))
        }
        Stmt::Const { name, ty, init, .. } => w(
            out,
            ind,
            format!(
                "CONST {} ty={} init={}",
                name,
                ty.as_ref().map_or("<infer>".to_string(), |t| ex_ty(t)),
                ex(init)
            ),
        ),
        Stmt::Simple {
            lhs,
            op,
            rhs,
            incdec,
        } => {
            if let Some(d) = incdec {
                w(out, ind, format!("EXPR {}{}", ex(lhs), d.as_str()));
            } else if let Some(op) = op {
                w(
                    out,
                    ind,
                    format!(
                        "{} {} {}",
                        ex(lhs),
                        op.as_str(),
                        rhs.as_ref().map(ex).unwrap_or_default()
                    ),
                );
            } else {
                w(out, ind, format!("EXPR {}", ex(lhs)));
            }
        }
        Stmt::TupleAssign { lhs, rhs } => {
            let lhs_str: Vec<String> = lhs.iter().map(ex).collect();
            let rhs_str: Vec<String> = rhs.iter().map(ex).collect();
            w(
                out,
                ind,
                format!(
                    "TUPLE_ASSIGN [{}] = [{}]",
                    lhs_str.join(", "),
                    rhs_str.join(", ")
                ),
            );
        }
        Stmt::If(n) => dump_if(n, ind, out),
        Stmt::Match(n) => {
            w(out, ind, format!("MATCH cond={}", n.scrutinee.as_ref().map_or_else(|| "<none>".to_string(), |e| ex(e))));
            for arm in &n.arms {
                if arm.pats.is_empty() {
                    w(out, ind + 1, "_".to_string());
                } else {
            let cases: Vec<String> = arm.pats.iter().map(|p| match &p.k {
                Pat::Lit { expr } => format!("{}", ex(expr)),
                Pat::Type { ty, bind } => {
                    if bind.is_empty() {
                        format!("{}", ex_ty(ty))
                    } else {
                        format!("{} {}", ex_ty(ty), bind)
                    }
                }
                _ => "?".to_string(),
            }).collect();
                    w(out, ind + 1, cases.join(", "));
                }
                if arm.fallthrough {
                    w(out, ind + 1, "FALLTHROUGH".to_string());
                }
                dump_block(&arm.body, ind + 2, out);
            }
        }
        Stmt::For { label, kind, body } => {
            let _ = label;
            w(out, ind, format!("FOR {}", dump_for_kind(kind)));
            dump_block(body, ind + 1, out);
        }
        Stmt::Return { value } => w(
            out,
            ind,
            format!("RETURN {}", value.as_ref().map_or(String::new(), ex)),
        ),
        Stmt::TryCatch(n) => {
            w(out, ind, "TRY".to_string());
            dump_block(&n.body, ind + 1, out);
            for c in &n.catches {
                let pat = match &c.variant {
                    Some(v) => format!("error.{} {}", v, c.name),
                    None => format!("error {}", c.name),
                };
                w(out, ind, format!("CATCH ({})", pat));
                dump_block(&c.body, ind + 1, out);
            }
            if let Some(f) = &n.finally {
                w(out, ind, "FINALLY".to_string());
                dump_block(f, ind + 1, out);
            }
        }
        Stmt::Defer { call } => {
            w(out, ind, format!("DEFER {}", ex(call)))
        }
        Stmt::Break { label } => w(
            out,
            ind,
            format!("BREAK {}", label.as_deref().unwrap_or("")),
        ),
        Stmt::Continue { label } => w(
            out,
            ind,
            format!("CONTINUE {}", label.as_deref().unwrap_or("")),
        ),
        Stmt::Unsafe { body } => {
            w(out, ind, "UNSAFE".to_string());
            dump_block(body, ind + 1, out);
        }
        Stmt::With { expr, name, body } => {
            w(out, ind, format!("WITH {} AS {} {{", ex(expr), name));
            dump_block(body, ind + 1, out);
            w(out, ind, "}".to_string());
        }
        Stmt::Go { call } => w(out, ind, format!("GO {}", ex(call))),
        Stmt::Select { cases, default } => {
            w(out, ind, "SELECT".to_string());
            for c in cases {
                w(out, ind + 1, format!("CASE <- {} {}", ex(&c.lhs), ex(&c.rhs)));
                dump_block(&c.body, ind + 2, out);
            }
            if let Some(d) = default {
                w(out, ind + 1, "DEFAULT".to_string());
                dump_block(d, ind + 2, out);
            }
            w(out, ind, "END".to_string());
        }
        Stmt::StaticAssert { cond, msg } => w(
            out,
            ind,
            format!(
                "STATIC_ASSERT {} msg={}",
                ex(cond),
                msg.as_deref().unwrap_or("<none>")
            ),
        ),
    }
    let _ = tok;
}

fn dump_if(n: &IfNode, ind: usize, out: &mut Vec<String>) {
    w(out, ind, format!("IF cond={}", ex(&n.cond)));
    dump_block(&n.then_, ind + 1, out);
    if let Some(els) = &n.els {
        w(out, ind, "ELSE".to_string());
        match els {
            IfTail::Block(b) => dump_block(b, ind + 1, out),
            IfTail::If(inner) => dump_if(&inner.k, ind + 1, out),
        }
    }
}

fn dump_for_kind(s: &ForKind) -> String {
    match s {
        ForKind::Range {
            var,
            lo,
            hi,
            inclusive,
            step,
        } => {
            let step_s = step.as_ref().map_or_else(|| "".to_string(), |e| format!(".step({})", ex(e)));
            format!(
                "{} in {}{}{}{}",
                var,
                ex(lo),
                if *inclusive { "..=" } else { ".." },
                ex(hi),
                step_s
            )
        }
        ForKind::Iter { var, var2, iterable } => match var2 {
            Some(v2) => format!("({}, {}) in {}", var, v2, ex(iterable)),
            None => format!("{} in {}", var, ex(iterable)),
        },
        ForKind::CStyle { init, cond, step } => {
            let init_s = init.as_ref().map_or_else(|| "".to_string(), |i| match i {
                ForInit::Expr { expr } => ex(expr),
                ForInit::VarDecl { names, inits, .. } => {
                    let ns = names.join(", ");
                    let is: Vec<String> = inits.iter().map(|e| ex(e)).collect();
                    format!("var {} = {}", ns, is.join(", "))
                }
            });
            let cond_s = cond.as_ref().map_or_else(|| "".to_string(), |e| ex(e));
            let step_s = step.as_ref().map_or_else(|| "".to_string(), |s| match s {
                ForStep::IncDec { lhs, op } => format!("{}{}", ex(lhs), op),
                ForStep::Expr { expr } => ex(expr),
            });
            format!("for {}; {}; {} {{ }}", init_s, cond_s, step_s)
        }
    }
}

fn dump_pat(p: &N<Pat>) -> String {
    match &p.k {
        Pat::Lit { expr } => ex(expr),
        Pat::Range { lo, hi, inclusive } => format!(
            "{}{}{}",
            ex(lo),
            if *inclusive { "..=" } else { ".." },
            ex(hi)
        ),
        Pat::Enum { ty, variant } => format!("{}.{}", ty.join("."), variant),
        Pat::Result { is_ok, bind } => {
            format!("{}({})", if *is_ok { "ok" } else { "fail" }, bind)
        }
        Pat::Type { ty, bind } => format!("{} {}", ex_ty(ty), bind),
        Pat::Wild => "_".to_string(),
        Pat::Bind { name } => name.clone(),
        Pat::Multi { pats } => {
            pats.iter().map(dump_pat).collect::<Vec<_>>().join(",")
        }
        Pat::Struct { ty, fields } => {
            let fs: Vec<String> = fields
                .iter()
                .map(|(name, pat)| format!("{}: {}", name, dump_pat(pat)))
                .collect();
            format!("{} {{ {} }}", ty.join("."), fs.join(", "))
        }
        Pat::Tuple { pats } => {
            format!("({})", pats.iter().map(dump_pat).collect::<Vec<_>>().join(", "))
        }
    }
}

fn dump_generics(gs: &[TypeParam]) -> String {
    if gs.is_empty() {
        return "[]".to_string();
    }
    let parts: Vec<String> = gs
        .iter()
        .map(|g| {
            if g.constraints.is_empty() {
                g.name.clone()
            } else {
                format!("{}:{}", g.name, g.constraints.join("+"))
            }
        })
        .collect();
    format!("[{}]", parts.join(","))
}

fn dump_params(ps: &[N<Param>]) -> String {
    let out: Vec<String> = ps
        .iter()
        .map(|p| {
            let pre = match p.k.borrow.as_ref() {
                Some(BorrowKind::Const) => "ref const ",
                Some(BorrowKind::Mut) => "ref mut ",
                _ => "",
            };
            let var = if p.k.varargs { "..." } else { "" };
            format!("({}{},{}{})", pre, ex_ty(&p.k.ty), p.k.name, var)
        })
        .collect();
    format!("[{}]", out.join(","))
}

pub fn ex_ty(t: &TPtr) -> String {
    match &t.k {
        Ty::Named { path, args } => {
            let mut s = path.join(".");
            if !args.is_empty() {
                s += &format!("<{}>", args.iter().map(ex_ty).collect::<Vec<_>>().join(","));
            }
            s
        }
        Ty::Array { elem, len } => match len {
            None => format!("{}[]", ex_ty(elem)),
            Some(e) => format!("{}[{}]", ex_ty(elem), ex(e)),
        },
        Ty::Nullable { inner } => format!("{}?", ex_ty(inner)),
        /// 编译期整数常量（const 泛型实参）
        Ty::ConstInt { value } => value.to_string(),
        Ty::Func { params, ret, varargs } => format!(
            "func({}{}) {}",
            params.iter().map(ex_ty).collect::<Vec<_>>().join(","),
            if *varargs { ",..." } else { "" },
            ex_ty(ret)
        ),
        /// P6 异步编程：`Future<T>`
        Ty::Future { inner } => format!("Future<{}>", ex_ty(inner)),
        Ty::Ptr { inner } => format!("{}*", ex_ty(inner)),
        Ty::Slice { elem } => format!("slice<{}>", ex_ty(elem)),
        Ty::Drop { inner } => format!("drop<{}>", ex_ty(inner)),
        /// Map 类型 `map<K, V>`
        Ty::Map { k, v } => format!("map<{}, {}>", ex_ty(k), ex_ty(v)),
        Ty::Tuple { elems } => format!(
            "({})",
            elems.iter().map(ex_ty).collect::<Vec<_>>().join(",")
        ),
        /// P7 联合类型 `A | B`
        Ty::Union { members } => format!(
            "({})",
            members.iter().map(ex_ty).collect::<Vec<_>>().join(" | ")
        ),
    }
}

pub fn ex(e: &EPtr) -> String {
    match &e.k {
        Expr::IntLit { raw, .. } => raw.clone(),
        Expr::FloatLit { raw, .. } => raw.clone(),
        Expr::DecLit { raw, .. } => raw.clone(),
        Expr::BoolLit { value } => if *value { "true" } else { "false" }.to_string(),
        Expr::NullLit => "null".to_string(),
        Expr::StrLit { parts } => {
            let mut s = String::from("\"");
            for p in parts {
                match p {
                    SPart::Text(t) => s += &t.replace('\n', "\\n"),
                    SPart::Interp { expr, fmt } => {
                        s += "{";
                        s += &ex(expr);
                        if let Some(f) = fmt {
                            s += &format!(":.{}", f);
                        }
                        s += "}";
                    }
                }
            }
            s + "\""
        }
        Expr::Path { segs, args } => {
            let mut s = segs.join(".");
            if !args.is_empty() {
                s += &format!("<{}>", args.iter().map(ex_ty).collect::<Vec<_>>().join(","));
            }
            s
        }
        Expr::This => "this".to_string(),
        Expr::ScopeRes { base, member } => format!("{}::{}", base, member),
        Expr::TupleLit { elems } => format!(
            "({})",
            elems.iter().map(ex).collect::<Vec<_>>().join(",")
        ),
        Expr::ArrayLit { elems } => format!(
            "[{}]",
            elems.iter().map(ex).collect::<Vec<_>>().join(",")
        ),
        Expr::ArrayTypeLit { elem_ty } => format!(
            "{}[]",
            ex_ty(elem_ty)
        ),
        Expr::BraceLit { pairs } => format!(
            "{{{}}}",
            pairs
                .iter()
                .map(|(k, v)| format!("\"{}\":{}", k, ex(v)))
                .collect::<Vec<_>>()
                .join(",")
        ),
        Expr::Call { callee, args } => format!(
            "CALL({}) args=[{}]",
            ex(callee),
            args.iter().map(|a| ex(&a.k.expr)).collect::<Vec<_>>().join(",")
        ),
        Expr::MethodCall { recv, name, targs, args } => format!(
            "MCALL({}.{}{}) args=[{}]",
            ex(recv),
            name,
            if targs.is_empty() {
                String::new()
            } else {
                format!(
                    "<{}>",
                    targs.iter().map(|t| ex_ty(t)).collect::<Vec<_>>().join(",")
                )
            },
            args.iter().map(|a| ex(&a.k.expr)).collect::<Vec<_>>().join(",")
        ),
        Expr::FieldAccess { recv, name } => format!("{}.{}", ex(recv), name),
        Expr::SafeAccess { recv, name } => format!("{}?.{}", ex(recv), name),
        Expr::SafeCall { recv, name, args } => format!(
            "{}?.{} args=[{}]",
            ex(recv),
            name,
            args.iter().map(|a| ex(&a.k.expr)).collect::<Vec<_>>().join(",")
        ),
        Expr::Index { recv, index } => format!("{}[{}]", ex(recv), ex(index)),
        Expr::AddrOf { operand, kind } => {
            let prefix = match kind {
                RefKind::Shared => "&",
                RefKind::Mutable => "&mut ",
            };
            format!("{}{}", prefix, ex(operand))
        },
        Expr::Deref { operand } => format!("*{}", ex(operand)),
        Expr::GlobalRef { name } => format!("GLOBAL({})", name),
        Expr::Unary { op, operand, postfix } => {
            if *postfix {
                format!("({}{})", ex(operand), op)
            } else {
                format!("({}{})", op, ex(operand))
            }
        }
        Expr::Binary { op, lhs, rhs } => format!("({} {} {})", ex(lhs), op, ex(rhs)),
        Expr::Ternary { cond, then_, els } => {
            format!("({} ? {} : {})", ex(cond), ex(then_), ex(els))
        }
        Expr::Coalesce { lhs, rhs } => format!("({} ?? {})", ex(lhs), ex(rhs)),
        Expr::Range { lo, hi, inclusive } => format!(
            "({}{}{})",
            ex(lo),
            if *inclusive { "..=" } else { ".." },
            ex(hi)
        ),
        Expr::Try { inner } => format!("TRY({})", ex(inner)),
        Expr::Throw { variant, msg } => format!("THROW error.{}({})", variant, ex(msg)),
        Expr::New { path, targs, args } => {
            let ta = if targs.is_empty() {
                String::new()
            } else {
                format!("<{}>", targs.iter().map(ex_ty).collect::<Vec<_>>().join(","))
            };
            format!(
                "NEW {}{} args=[{}]",
                path.join("."),
                ta,
                args.iter().map(|a| ex(&a.k.expr)).collect::<Vec<_>>().join(",")
            )
        }
        Expr::ChanRecv { chan } => format!("RECV({})", ex(chan)),
        /// `ch <- v`：向通道发送一个值
        Expr::ChanSend { chan, value } => format!("SEND({}, {})", ex(chan), ex(value)),
        /// P6 异步编程：`await expr`
        Expr::Await { operand } => format!("AWAIT({})", ex(operand)),
        /// `static_assert(cond, "msg")` 作为表达式
        Expr::StaticAssert { cond, msg } => {
            let m = msg.as_deref().unwrap_or("");
            format!("STATIC_ASSERT({}, {})", ex(cond), m)
        }
        Expr::If(n) => format!("IF({}){{...}}", ex(&n.cond)),
        Expr::Match(n) => format!("MATCH-EXPR cond={}", n.scrutinee.as_ref().map_or_else(|| "<none>".to_string(), |e| ex(e))),
        Expr::AnonFunc { params, .. } => format!("ANON{}", dump_params(params)),
        Expr::BlockLit { .. } => "BLOCK-LIT".to_string(),
        Expr::IsType { kind, .. } => format!("is({})", kind),
        Expr::AlignOf { ty, expr } => match (ty, expr) {
            (Some(t), _) => format!("alignof({})", ex_ty(t)),
            (_, Some(x)) => format!("alignof({})", ex(x)),
            _ => "alignof()".to_string(),
        },
        Expr::SizeOf { ty, expr } => match (ty, expr) {
            (Some(t), _) => format!("sizeof({})", ex_ty(t)),
            (_, Some(x)) => format!("sizeof({})", ex(x)),
            _ => "sizeof()".to_string(),
        },
        Expr::OffsetOf { ty, field } => match (ty, field) {
            (Some(t), Some(f)) => format!("offsetof({}, {})", ex_ty(t), f),
            (Some(t), None) => format!("offsetof({}, <field>)", ex_ty(t)),
            (None, Some(f)) => format!("offsetof(<type>, {})", f),
            _ => "offsetof()".to_string(),
        },
    }
}
