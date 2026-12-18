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

#[derive(Clone, Debug)]
pub enum Item {
    Import {
        path: Vec<String>,
        alias: Option<String>,
        names: Option<Vec<String>>,
        /// B5：`import C.header("stdio.h")` 的 C 头文件名；普通模块导入为 None。
        /// sema 不解析该导入（无 ax 模块），backend 发射 `#include <header>`。
        c_header: Option<String>,
        /// X-P1-4：`import C.bind("foo.h")` 的 C 头文件名；自动绑定模式。
        /// sema 收集后由 backend 解析头文件并发射 C 结构体/常量/函数原型声明。
        c_bind: Option<String>,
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
        /// D 语言风格属性：pure 函数无副作用、不调用非纯函数
        is_pure: bool,
        /// D 语言风格属性：nothrow 函数不抛出错误，不调用可能 throw 的函数
        is_nothrow: bool,
        /// P6-P2-T1：异步函数标记，调用点需用 await 获取结果，返回类型自动包装为 Future<T>
        is_async: bool,
        /// D 语言风格：ref 返回值，按引用返回
        is_ref_return: bool,
        /// 导出符号：shared library 模式下会被放进导出列表（def/version script）
        is_export: bool,
    },
    ClassDecl {
        vis: Option<String>,
        is_abstract: bool,
        is_final: bool,
        name: String,
        generics: Vec<TypeParam>,
        impls: Vec<TPtr>,
        members: Vec<N<Member>>,
        /// 顶层 @attr（P0-5：仅占位透传；@packed/@align 仅 struct 支持）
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
    InterfaceDecl {
        vis: Option<String>,
        name: String,
        generics: Vec<TypeParam>,
        extends: Vec<TPtr>,
        methods: Vec<N<MethodSig>>,
        /// 顶层属性（如 #[cfg(target = "arm")] 条件编译）
        attrs: Vec<Attr>,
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
    /// 每个元素为 `Item::FuncDecl`（body 为空，implicit=false）。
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
    /// `macro_rules! name { ($pat) => $body; ... }`：模式匹配宏（Rust 风格，P2）。
    /// 与 `macro` 简单替换宏不同，macro_rules! 按 token 树模式匹配调用点，
    /// 支持 `$变量:spec` 片段捕获和 `$(...)*` 重复展开。
    MacroRulesDecl {
        name: String,
        rules: Vec<MacroRule>,
    },
    /// D 语言风格 `static if` 编译期条件编译。
    /// `static if (cond) { items } else { items }`，cond 必须是编译期常量布尔表达式。
    /// sema 只检查选中分支的 items，未选分支完全跳过（不注册符号、不报错、不生成代码）。
    /// backend 只发射选中分支的 C 代码。
    StaticIf {
        cond: EPtr,
        then_items: Vec<N<Item>>,
        else_items: Vec<N<Item>>,
    },
    /// Kotlin/Swift 风格扩展方法：`extension String { fun ext() { ... } }`。
    /// 为已存在的目标类型追加方法，不修改原类定义。ex methods 注册到
    /// 目标 typedef 的 methods 表中，由 find_method 查找；不进入 vtable，
    /// 后端生成独立 C 函数 `{TypeName}__{methodName}`，首参为接收者 `void* self_`。
    ExtensionDecl {
        /// 被扩展的目标类型（如 `String`、`Point`）
        target_ty: TPtr,
        /// 扩展方法列表（均为 Member::Method 实例方法，不含 static/override/abstract）
        methods: Vec<N<Member>>,
        /// 顶层属性
        attrs: Vec<Attr>,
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

// ------------------------------------------------------------------ macro_rules!（P2 模式匹配宏）

/// macro_rules! 的 token 树节点。调用点的 token 流先被解析为 TokenTree 序列，
/// 再与规则的 matcher 逐节点匹配；展开时按 body 重建 token 流。
#[derive(Clone, Debug)]
pub enum TokenTree {
    /// 单个词法 token
    Token(Tok),
    /// 分隔符包裹的子树：`(...)`, `[...]`, `{...}`
    Group {
        delim: Delimiter,
        tts: Vec<TokenTree>,
    },
    /// 宏变量引用：`$name` 或 `$name:spec`
    Var {
        name: String,
        spec: FragmentSpec,
    },
    /// 重复：`$(...)*` 或 `$(...),+` / `$(...)+`
    Repeat {
        separator: bool,
        kind: RepeatKind,
        tts: Vec<TokenTree>,
    },
}

/// 重复种类
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RepeatKind {
    /// 零次或多次：`$(...)*`
    Star,
    /// 一次或多次：`$(...)+`
    Plus,
}

/// 分隔符种类
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Delimiter {
    Paren,   // ( )
    Bracket, // [ ]
    Brace,   // { }
}

/// macro_rules! 片段说明符：决定如何从调用点捕获实参。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FragmentSpec {
    /// 无说明符，默认按 expr 捕获（`$x`）
    None,
    /// 表达式片段（`$x:expr`）
    Expr,
    /// 语句片段（`$x:stmt`）
    Stmt,
    /// 标识符片段（`$x:ident`）
    Ident,
    /// 类型片段（`$x:ty`）
    Ty,
    /// 块片段（`$x:block`）
    Block,
}

/// macro_rules! 单条规则：matcher + body。
/// matcher 中 `$name:spec` 或 `$name` 为占位符，body 中 `$name` 为引用。
/// `$(...)*` / `$(...),+` 重复在 matcher 和 body 中用 `Repeat` 标记节点表示。
#[derive(Clone, Debug)]
pub struct MacroRule {
    /// 匹配模式 token 树序列（含 $name:spec 占位符）
    pub matcher: Vec<TokenTree>,
    /// 展开体 token 树序列（含 $name 引用和 $(...)* 重复）
    pub body: Vec<TokenTree>,
}

/// `macro_rules! name { ... }`：编译期模式匹配宏（Rust 风格）。
/// 文件内有效、先声明后使用；调用点在 expand 阶段按规则逐条尝试匹配，
/// 匹配成功后展开为对应的 token 序列，再重新解析为 AST。
///
/// 调用形式：`name!(arg1, arg2)`（表达式位置）或 `name!(...);`（语句位置）。
#[derive(Clone, Debug)]
pub struct MacroRulesDecl {
    pub name: String,
    pub rules: Vec<MacroRule>,
}

#[derive(Clone, Debug)]
pub enum Member {
    Field {
        vis: Option<String>,
        ty: TPtr,
        name: String,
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
        is_static: bool,
        is_override: bool,
        is_abstract: bool,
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
    pub constraints: Vec<String>,
    /// B1：const 泛型参数（如 `const N`），其值由实例化时的整数实参给出
    pub is_const: bool,
}

#[derive(Clone, Debug)]
pub struct Param {
    pub borrow: Option<String>, // None | "mut" | "const"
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

/// `defer` 的执行条件（由 `defer(ok)` / `defer(fail)` 指定，省略则 Exit）。
/// - Exit：作用域退出时总是执行（与传统 defer 一致）
/// - Success：仅在成功路径（未抛错）执行
/// - Failure：仅在失败路径（抛错）执行
#[derive(Clone, Debug, PartialEq)]
pub enum ScopeKind {
    Exit,
    Success,
    Failure,
}

impl Default for ScopeKind {
    fn default() -> Self {
        ScopeKind::Exit
    }
}

/// `select` 的单个分支：`case <chanop> { body }`。`op` 为 `"<-"`，方向由
/// sema/codegen 按操作数类型判断（lhs 为 Channel 发送，rhs 为 Channel 接收）。
#[derive(Clone, Debug)]
pub struct SelectCase {
    pub op: String,
    pub lhs: EPtr,
    pub rhs: EPtr,
    pub body: Block,
}

#[derive(Clone, Debug)]
pub enum Stmt {
    Block(Block),
    VarDecl {
        explicit_ty: Option<TPtr>,
        is_var: bool,
        names: Vec<String>,
        inits: Vec<EPtr>,
        /// A4 语句级变量属性（如 @volatile）；顶层/局部共用。
        attrs: Vec<Attr>,
    },
    VarTuple {
        names: Vec<String>,
        init: EPtr,
    },
    /// 语句级 const（与模块级 ConstDecl 同构；sema 走 check_local_const）
    Const {
        vis: Option<String>,
        ty: Option<TPtr>,
        name: String,
        init: EPtr,
    },
    /// 表达式语句 / 赋值 / 后缀 ++ --
    Simple {
        lhs: EPtr,
        op: Option<String>,
        rhs: Option<EPtr>,
        incdec: Option<String>,
    },
    /// 并行元组赋值：`a, b = b, a` / `x, y = f()`（右侧先全部求值，再按位置解构给左侧）
    /// 借鉴 Python `a, b = b, a`，编译期展开为临时变量 + 逐个赋值，C11 后端无感知。
    TupleAssign {
        lhs: Vec<EPtr>,
        rhs: Vec<EPtr>,
    },
    If(Box<IfNode>),
    Match(Box<MatchNode>),
    Switch(Box<SwitchNode>),
    For {
        label: Option<String>,
        kind: ForKind,
        body: Block,
    },
    While {
        cond: EPtr,
        body: Block,
    },
    /// `go f()`：Go 风格协程启动语句，在新线程中执行 `call`，不等待结果（fire-and-forget）。
    /// 与 `thread(f, ctx)` + `handle.join()` 的多步调用对等，用户层面只需一行。
    Go {
        call: EPtr,
    },
    /// `lhs <- rhs`：通道收发语句。方向由 sema 按操作数类型判断：
    ///   lhs 为 Channel → 发送 rhs 进通道（`ch <- v`）；
    ///   rhs 为 Channel → 从通道接收并赋给 lhs（`v <- ch`）。
    ChanOp {
        op: String,
        lhs: EPtr,
        rhs: EPtr,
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
    Throw {
        variant: String,
        msg: EPtr,
    },
    /// `try { } catch (error e) { } catch (error.Variant e) { } finally { }`
    ///
    /// 块内 `throw` 与失败展开都跳到本块的 catch 链，而不是返回调用方。
    TryCatch(Box<TryCatchNode>),
    /// `defer call`：作用域退出时总是执行。
    /// `defer(ok) call`：仅在成功路径（未抛错）执行。
    /// `defer(fail) call`：仅在失败路径（抛错）执行。
    /// `scope` 关键字已废除，条件由 codegen 在 defer 调用内部用条件表达式包裹。
    Defer {
        scope: ScopeKind,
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
    /// `@arena(ar) { ... }`：arena 块，块内容器（map/slice）构造使用指定 arena 分配，
    /// 内存由 arena_free 一次性释放（B4 Phase 3：按容器指定 arena）。
    /// arena 从关键字移出，改为 `@arena` 属性语法。
    Arena {
        arena_var: String,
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
    /// D 语言风格 `static if` 编译期条件编译（语句级）。
    /// `static if <编译期常量布尔表达式> { stmts } else { stmts }`，可用于函数体内、
    /// 类/struct 方法体内等任意语句作用域。cond 必须是编译期常量布尔表达式。
    /// sema 只检查选中分支的语句，未选分支完全跳过（不注册符号、不报错、不生成代码）。
    /// backend 只发射选中分支的 C 代码。
    StaticIf {
        cond: EPtr,
        then_stmts: Vec<SPtr>,
        else_stmts: Vec<SPtr>,
    },
    /// C# 风格 `lock(m) { body }` 互斥锁语句（P1 并发基础）。
    /// 在 body 执行前对 mutex 加锁，body 执行后（含正常退出、return/break/continue
    /// 等）均自动解锁。C 层生成 `ax_std_mutex_lock(&m)` / `ax_std_mutex_unlock(&m)`，
    /// 中间用 defer 保证解锁总被执行。
    /// expr 必须是 Mutex 类型（或实现 lock/unlock 的对象）。
    Lock {
        expr: EPtr,
        body: Block,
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

#[derive(Clone, Debug)]
pub struct MatchNode {
    pub scrutinee: EPtr,
    pub arms: Vec<Arm>,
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

#[derive(Clone, Debug)]
pub struct Arm {
    pub tok: Tok,
    pub pat: N<Pat>,
    pub body: EPtr,
}

/// `switch (expr) { case v: ...; default: ...; }` 语句节点。
/// 分支体为语句块（Block），与 match 的单表达式臂体不同。
/// `scrutinee: None` 表示无表达式的 switch（`switch { case cond: ... }`，等价 if 链）。
#[derive(Clone, Debug)]
pub struct SwitchNode {
    pub scrutinee: Option<EPtr>,
    pub arms: Vec<SwitchArm>,
}

#[derive(Clone, Debug)]
pub struct SwitchArm {
    pub tok: Tok,
    /// 空 vec 表示 `default` 分支；非空表示 `case v1, v2, ...:`（值 switch，pat 为 Pat::Lit）
    /// 或 `case T [x]:`（类型 switch，pat 为 Pat::Type，可选绑定变量 x）
    pub pats: Vec<N<Pat>>,
    pub body: Block,
    /// `fallthrough`：落入下一个分支（仅 int/enum C switch 路径有效；无表达式 switch / if 链路径禁止）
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
    Iter {
        var: String,
        iterable: EPtr,
    },
    Kv {
        var: String,
        var2: String,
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
    VarDecl { explicit_ty: Option<TPtr>, is_var: bool, names: Vec<String>, inits: Vec<EPtr> },
}

/// for 的 step 部分：支持 `i++` / `i--` 以及普通表达式（如 `i = i + 1`）。
#[derive(Clone, Debug)]
pub enum ForStep {
    IncDec { lhs: EPtr, op: String },
    Expr { expr: EPtr },
}

// ---------------------------------------------------------------- 表达式

#[derive(Clone, Debug)]
pub enum SPart {
    Text(String),
    Interp { expr: EPtr, fmt: Option<u32> },
}

/// 内联汇编操作数（P1-5）：`"约束"(表达式)` 或旧形式裸标识符
#[derive(Clone, Debug)]
pub struct AsmOperand {
    /// 约束串（如 "=r"、"r"）；None 表示旧形式裸标识符
    pub constraint: Option<String>,
    /// 操作数表达式（旧形式为单段 Path 标识符）
    pub expr: EPtr,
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
    /// 取地址 `&x` / 可变引用 `&mut x`；mutable 记录用户是否显式写了 `mut`
    AddrOf { operand: EPtr, mutable: bool },
    /// 解引用 `*p`
    Deref { operand: EPtr },
    /// 模块级全局变量引用：读取全局变量的值
    GlobalRef { name: String },
    Unary { op: String, operand: EPtr },
    Binary { op: String, lhs: EPtr, rhs: EPtr },
    Ternary { cond: EPtr, then_: EPtr, els: EPtr },
    Coalesce { lhs: EPtr, rhs: EPtr },
    Range { lo: EPtr, hi: EPtr, inclusive: bool },
    Try { inner: EPtr },
    /// `await expr`：在 async 函数内等待异步结果，仅限 async 函数体内出现（sema 校验）
    Await { inner: EPtr },
    /// `new T(...)` / `new T<args>(...)`（P1 泛型特化：显式类型实参）
    New { path: Vec<String>, targs: Vec<TPtr>, args: Vec<N<Arg>> },
    If(Box<IfNode>),
    Match(Box<MatchNode>),
    AnonFunc { params: Vec<N<Param>>, body: Block },
    /// 块字面量 `{ 语句... }`（P2 宏片段）：只允许作为语句宏的实参
    /// （`m({ ... })`），展开时整块 splice 到宏体内片段形参的使用点。
    /// 出现在其他位置（普通函数实参 / 表达式宏实参 / 表达式位置）由
    /// sema 报 E2023。
    BlockLit { body: Block },
    /// `is(T == Type)` / `is(T : Interface)` / `is(typeof(Expr) == Type)`：编译期类型查询，返回 bool
    IsType {
        /// 检查方式："eq" (==), "impl" (:), "typeof_eq" (typeof(Expr) == Type)
        kind: String,
        /// 类型（或左侧类型）
        ty: Option<TPtr>,
        /// 右侧类型（用于 eq/impl）
        target: Option<TPtr>,
        /// 表达式（用于 typeof_eq）
        expr: Option<EPtr>,
        /// 接口名（用于 impl）
        interface: Option<Vec<String>>,
    },
    /// 内联汇编 `asm [volatile] "模板" : 输出操作数 : 输入操作数 : clobber`
    /// 操作数两种形式（P1-5）：
    ///   新形式：`"约束"(表达式)`，constraint 为 Some
    ///   旧形式：裸标识符，constraint 为 None（输出推断 "=r"，输入推断 "r"）
    InlineAsm {
        asm_str: String,
        volatile: bool,
        outputs: Vec<AsmOperand>,
        inputs: Vec<AsmOperand>,
        clobbers: Vec<String>,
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
    /// B2 `static_assert(cond, "msg")` 作为表达式：编译期断言，cond 必须是编译期常量表达式。
    /// 返回 int（断言通过为 1，失败为 0，且会产生编译错误）。
    StaticAssert { cond: EPtr, msg: Option<String> },
    /// Python 列表推导式：`[expr for var in range [if cond]]`
    /// iter 期望为 Expr::Range，cond 可选。var 作用域限制在推导式内部。
    ArrayComp {
        elem: EPtr,   // 推导式产出的元素表达式
        var: String,  // 循环变量名
        iter: EPtr,   // 迭代源（Expr::Range）
        cond: Option<EPtr>, // 可选过滤条件
    },
    /// C 预处理器 `#` 字符串化运算符（宏展开时使用）：`#param` 将形参值转为字符串字面量。
    /// 仅在宏体内合法，由 parse_macro_decl 的宏体解析阶段识别并生成。
    Stringify { target: EPtr },
    /// C 预处理器 `##` token 拼接运算符（宏展开时使用）：`lhs##rhs` 将两个 token 拼接。
    /// 仅在宏体内合法，由 parse_macro_decl 的宏体解析阶段识别并生成。
    Concat { lhs: EPtr, rhs: EPtr },
}

// ---------------------------------------------------------------- 类型

#[derive(Clone, Debug)]
pub enum Ty {
    Named { path: Vec<String>, args: Vec<TPtr> },
    /// B1 const 泛型实参：类型参数位置的整数常量（如 `Buffer<int, 4>` 的 4）
    ConstArg { value: i128 },
    Array { elem: TPtr, len: Option<EPtr> },
    Nullable { inner: TPtr },
    Func { params: Vec<TPtr>, ret: TPtr },
    /// 指针类型 `T*`
    Ptr { inner: TPtr },
    /// P4-C 切片类型 `Slice<T>`：数组/动态数组的视图（指针+长度，不拥有底层数据）
    Slice { elem: TPtr },
    /// B3 显式 SIMD 向量类型 `vector<T, N>`：N 路相同元素类型的向量（完整档）。
    /// C 层按 struct { T data[N]; } 表示，运算由 ax_simd_* 运行期原语或裸 C 运算符实现。
    Vector { elem: TPtr, lanes: i64 },
    /// P6-P2-T1：`Future<T>` 异步句柄类型，表示一个将产生 T 类型结果的异步计算。
    /// C 层按 `typedef struct { int state; int done; T result; } ax_future_<T>;` 表示。
    Future { inner: TPtr },
    /// `autodrop T*`：带作用域自动释放的指针。离开作用域时由编译器自动生成
    /// `ax_free(*ptr)`，用户无需手动 `free`。仅对显式标记的指针生效。
    Autodrop { inner: TPtr },
    /// Map 类型 `map<K, V>`，如 `map<string, int>`、`map<int, string[]>`
    Map { k: TPtr, v: TPtr },
    Tuple { elems: Vec<TPtr> },
    /// P7 联合类型 `A | B | C`：成员类型列表，去重后顺序保留
    Union { members: Vec<TPtr> },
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
    /// 子模式仅限非绑定模式（Lit / Range / Enum / Wild），不含 Bind/Type/Result
    Multi { pats: Vec<N<Pat>> },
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
            ..
        } => {
            w(
                out,
                ind,
                format!(
                    "FUNC {} vis={} ret={} generics={}",
                    name,
                    vis_s(vis),
                    ex_ty(ret),
                    dump_generics(generics)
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
        Item::StructDecl { name, members, is_union, .. } => {
            let kw = if *is_union { "UNION" } else { "STRUCT" };
            w(out, ind, format!("{} {}", kw, name));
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
        Item::MacroRulesDecl { name, rules } => {
            w(out, ind, format!("MACRO_RULES {} rules={}", name, rules.len()));
            for r in rules {
                w(out, ind + 1, "RULE:".to_string());
                w(out, ind + 2, format!("matcher={}", dump_tts(&r.matcher)));
                w(out, ind + 2, format!("body={}", dump_tts(&r.body)));
            }
        }
        Item::StaticIf { cond, then_items, else_items } => {
            w(out, ind, format!("STATIC_IF {}", ex(cond)));
            w(out, ind + 1, "THEN:".to_string());
            for it in then_items {
                dump_item(&it.k, &it.tok, ind + 2, out);
            }
            if !else_items.is_empty() {
                w(out, ind + 1, "ELSE:".to_string());
                for it in else_items {
                    dump_item(&it.k, &it.tok, ind + 2, out);
                }
            }
        }
        Item::ExtensionDecl { target_ty, methods, .. } => {
            w(out, ind, format!("EXTENSION {} methods={}", ex_ty(target_ty), methods.len()));
            for m in methods {
                dump_member(&m.k, ind + 1, out);
            }
        }
    }
    let _ = tok;
}

/// 将 TokenTree 序列格式化为字符串（用于 dump）。
pub fn dump_tts(tts: &[TokenTree]) -> String {
    tts.iter().map(dump_tt).collect::<Vec<_>>().join(" ")
}

/// 将单个 TokenTree 格式化为字符串（用于 dump）。
fn dump_tt(tt: &TokenTree) -> String {
    match tt {
        TokenTree::Token(tok) => {
            // kind 为 "IDENT"/"IntLit"/"FloatLit"/"StrLit" 时用 text()，其余直接用 kind
            match tok.kind.as_str() {
                "IDENT" => tok.text().to_string(),
                "IntLit" => tok.text().to_string(),
                "FloatLit" => tok.text().to_string(),
                "StrLit" => {
                    match &tok.val {
                        crate::frontend::lexer::TokVal::Str(parts) => {
                    let s: String = parts.iter().cloned().map(|p| match p {
                        crate::frontend::lexer::StrPart::Text(t) => t.to_string(),
                        crate::frontend::lexer::StrPart::Interp { .. } => "{...}".to_string(),
                    }).collect();
                            format!("\"{}\"", s)
                        }
                        _ => tok.text().to_string(),
                    }
                }
                _ => tok.kind.clone(),
            }
        }
        TokenTree::Group { delim, tts } => {
            let (open, close) = match delim {
                Delimiter::Paren => ("(", ")"),
                Delimiter::Bracket => ("[", "]"),
                Delimiter::Brace => ("{", "}"),
            };
            format!("{}{}{}", open, dump_tts(tts), close)
        }
        TokenTree::Var { name, spec } => {
            let s = match spec {
                FragmentSpec::None => format!("${}", name),
                FragmentSpec::Expr => format!("${}:expr", name),
                FragmentSpec::Stmt => format!("${}:stmt", name),
                FragmentSpec::Ident => format!("${}:ident", name),
                FragmentSpec::Ty => format!("${}:ty", name),
                FragmentSpec::Block => format!("${}:block", name),
            };
            s
        }
        TokenTree::Repeat { separator, kind, tts } => {
            let rep = match kind {
                RepeatKind::Star => "*",
                RepeatKind::Plus => "+",
            };
            let sep = if *separator { "," } else { "" };
            format!("$({}{}{})", dump_tts(tts), sep, rep)
        }
    }
}

fn dump_member(m: &Member, ind: usize, out: &mut Vec<String>) {
    match m {
        Member::Field { vis, ty, name, bit_width, volatile } => w(
            out,
            ind,
            format!(
                "FIELD {} vis={} ty={}{}{}",
                name,
                vis_s(vis),
                ex_ty(ty),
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
            is_static,
            is_override,
            is_abstract,
            ret,
            name,
            targs: _,
            params,
            body,
        } => {
            w(
                out,
                ind,
                format!(
                    "METHOD {}{}{}{} vis={} ret={}",
                    name,
                    if *is_static { " is_static" } else { "" },
                    if *is_override { " override" } else { "" },
                    if *is_abstract { " abstract" } else { "" },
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
            explicit_ty,
            names,
            inits,
            ..
        } => w(
            out,
            ind,
            format!(
                "VAR {} ty={} inits=[{}]",
                names.join(","),
                explicit_ty
                    .as_ref()
                    .map_or("<infer>".to_string(), |t| ex_ty(t)),
                inits.iter().map(|e| ex(e)).collect::<Vec<_>>().join(",")
            ),
        ),
        Stmt::VarTuple { names, init } => w(
            out,
            ind,
            format!("VAR_TUPLE ({}) = {}", names.join(","), ex(init)),
        ),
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
                w(out, ind, format!("EXPR {}{}", ex(lhs), d));
            } else if let Some(op) = op {
                w(
                    out,
                    ind,
                    format!("{} {} {}", ex(lhs), op, rhs.as_ref().map(ex).unwrap_or_default()),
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
        Stmt::Match(n) => dump_match(n, ind, out),
        Stmt::Switch(n) => {
            w(out, ind, format!("SWITCH cond={}", n.scrutinee.as_ref().map_or_else(|| "<none>".to_string(), |e| ex(e))));
            for arm in &n.arms {
                if arm.pats.is_empty() {
                    w(out, ind + 1, "DEFAULT".to_string());
                } else {
            let cases: Vec<String> = arm.pats.iter().map(|p| match &p.k {
                Pat::Lit { expr } => format!("CASE {}", ex(expr)),
                Pat::Type { ty, bind } => {
                    if bind.is_empty() {
                        format!("CASE {}", ex_ty(ty))
                    } else {
                        format!("CASE {} {}", ex_ty(ty), bind)
                    }
                }
                _ => "CASE ?".to_string(),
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
        Stmt::While { cond, body, .. } => {
            let kw = if tok.text() == "for" { "for" } else { "while" };
            w(out, ind, format!("WHILE({}) cond={}", kw, ex(cond)));
            dump_block(body, ind + 1, out);
        }
        Stmt::Return { value } => w(
            out,
            ind,
            format!("RETURN {}", value.as_ref().map_or(String::new(), ex)),
        ),
        Stmt::Throw { variant, msg } => {
            w(out, ind, format!("THROW error.{}({})", variant, ex(msg)));
        }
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
        Stmt::Defer { scope, call } => {
            let scope_str = match scope {
                ScopeKind::Exit => "EXIT",
                ScopeKind::Success => "SUCCESS",
                ScopeKind::Failure => "FAILURE",
            };
            w(out, ind, format!("DEFER {} {}", scope_str, ex(call)))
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
        Stmt::Arena { arena_var, body } => {
            w(out, ind, format!("ARENA {} {{", arena_var));
            dump_block(body, ind + 1, out);
            w(out, ind, "}".to_string());
        }
        Stmt::With { expr, name, body } => {
            w(out, ind, format!("WITH {} AS {} {{", ex(expr), name));
            dump_block(body, ind + 1, out);
            w(out, ind, "}".to_string());
        }
        Stmt::Go { call } => w(out, ind, format!("GO {}", ex(call))),
        Stmt::ChanOp { op, lhs, rhs } => {
            w(out, ind, format!("CHANOP {} {} {}", op, ex(lhs), ex(rhs)))
        }
        Stmt::Select { cases, default } => {
            w(out, ind, "SELECT".to_string());
            for c in cases {
                w(out, ind + 1, format!("CASE {} {} {}", c.op, ex(&c.lhs), ex(&c.rhs)));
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
        Stmt::StaticIf { cond, then_stmts, else_stmts, .. } => {
            w(out, ind, format!("STATIC_IF cond={}", ex(cond)));
            for sp in then_stmts.iter() {
                dump_stmt(&sp.k, &sp.tok, ind + 1, out);
            }
            w(out, ind, "ELSE".to_string());
            for sp in else_stmts.iter() {
                dump_stmt(&sp.k, &sp.tok, ind + 1, out);
            }
        }
        Stmt::Lock { expr, body } => {
            w(out, ind, format!("LOCK {} {{", ex(expr)));
            dump_block(body, ind + 1, out);
            w(out, ind, "}".to_string());
        }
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

fn dump_match(n: &MatchNode, ind: usize, out: &mut Vec<String>) {
    w(out, ind, format!("MATCH {}", ex(&n.scrutinee)));
    for a in &n.arms {
        w(out, ind + 1, format!("ARM {} => {}", dump_pat(&a.pat), ex(&a.body)));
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
        ForKind::Iter { var, iterable } => format!("{} in {}", var, ex(iterable)),
        ForKind::Kv { var, var2, iterable } => {
            format!("({}, {}) in {}", var, var2, ex(iterable))
        }
        ForKind::CStyle { init, cond, step } => {
            let init_s = init.as_ref().map_or_else(|| "".to_string(), |i| match i {
                ForInit::Expr { expr } => ex(expr),
                ForInit::VarDecl { explicit_ty, is_var, names, inits } => {
                    let ty_s = explicit_ty.as_ref().map_or_else(|| "".to_string(), |t| format!("{} ", ex_ty(t)));
                    let var_kw = if *is_var { "var " } else { "" };
                    let ns = names.join(", ");
                    let is: Vec<String> = inits.iter().map(|e| ex(e)).collect();
                    format!("{}{}{} := {}", ty_s, var_kw, ns, is.join(", "))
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
            let pre = match p.k.borrow.as_deref() {
                Some("const") => "&const ",
                Some("mut") => "&",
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
        Ty::ConstArg { value } => value.to_string(),
        Ty::Array { elem, len } => match len {
            None => format!("{}[]", ex_ty(elem)),
            Some(e) => format!("{}[{}]", ex_ty(elem), ex(e)),
        },
        Ty::Nullable { inner } => format!("{}?", ex_ty(inner)),
        Ty::Func { params, ret } => format!(
            "func({}) {}",
            params.iter().map(ex_ty).collect::<Vec<_>>().join(","),
            ex_ty(ret)
        ),
        Ty::Ptr { inner } => format!("{}*", ex_ty(inner)),
        Ty::Slice { elem } => format!("slice<{}>", ex_ty(elem)),
        /// B3 显式 SIMD 向量类型 `vector<T, N>`
        Ty::Vector { elem, lanes } => format!("vector<{}, {}>", ex_ty(elem), lanes),
        /// P6-P2-T1 `Future<T>`
        Ty::Future { inner } => format!("future<{}>", ex_ty(inner)),
        Ty::Autodrop { inner } => format!("autodrop<{}>", ex_ty(inner)),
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
        Expr::ArrayComp { elem, var, iter, cond } => format!(
            "[{} for {} in {}{}]",
            ex(elem),
            var,
            ex(iter),
            cond.as_ref().map_or_else(String::new, |c| format!(" if {}", ex(c)))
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
        Expr::AddrOf { operand, .. } => format!("&{}", ex(operand)),
        Expr::Deref { operand } => format!("*{}", ex(operand)),
        Expr::GlobalRef { name } => format!("GLOBAL({})", name),
        Expr::Unary { op, operand } => format!("({}{})", op, ex(operand)),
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
        /// P6-P2-T1 `await expr`
        Expr::Await { inner } => format!("AWAIT({})", ex(inner)),
        /// `<-ch`：从通道接收一个值
        Expr::ChanRecv { chan } => format!("RECV({})", ex(chan)),
        /// `ch <- v`：向通道发送一个值
        Expr::ChanSend { chan, value } => format!("SEND({}, {})", ex(chan), ex(value)),
        /// `static_assert(cond, "msg")` 作为表达式
        Expr::StaticAssert { cond, msg } => {
            let m = msg.as_deref().unwrap_or("");
            format!("STATIC_ASSERT({}, {})", ex(cond), m)
        }
        Expr::If(n) => format!("IF({}){{...}}", ex(&n.cond)),
        Expr::Match(n) => format!("MATCH({}){{...}}", ex(&n.scrutinee)),
        Expr::AnonFunc { params, .. } => format!("ANON{}", dump_params(params)),
        Expr::BlockLit { .. } => "BLOCK-LIT".to_string(),
        Expr::IsType { kind, .. } => format!("is({})", kind),
        Expr::InlineAsm { asm_str, volatile, outputs, inputs, clobbers } => {
            let vol = if *volatile { "volatile " } else { "" };
            let fmt_ops = |ops: &[AsmOperand]| {
                ops.iter()
                    .map(|o| match &o.constraint {
                        Some(c) => format!("\"{}\"({})", c, ex(&o.expr)),
                        None => ex(&o.expr),
                    })
                    .collect::<Vec<_>>()
                    .join(",")
            };
            format!(
                "asm {}@\"{}\" : {} : {} : {}",
                vol,
                asm_str,
                fmt_ops(outputs),
                fmt_ops(inputs),
                clobbers.join(",")
            )
        }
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
        Expr::Stringify { target } => format!("#{}", ex(target)),
        Expr::Concat { lhs, rhs } => format!("({}##{})", ex(lhs), ex(rhs)),
    }
}
