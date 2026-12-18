//! 语义检查（规格书 §6–§11）：名称解析、类型检查、所有权、错误处理。
//!
//! 结构：
//! - 本文件是 `Sema` 主类与公共入口；语句级检查在 `stmt.rs`，
//!   表达式级与 coerce 在 `expr.rs`，成员访问 / 方法调用 / match / 常量求值在 `member.rs`。
//! - 语义槽统一放 `slots: HashMap<u32, Slot>`，键为节点 id（每个 `N<T>` 的 id
//!   全局唯一）；backend 只读 slots，不再重新检查。
//! - 类型一律用 `types::Ty`（`Rc<TyS>`），结构相等即可作 key；可赋值性只走
//!   `types::assignable`。
//!
//! 行为契约（一经发布不改，细则与沿革见根目录 CHANGELOG.md）：
//! - 诊断码与文案一经发布不改字；测试以期望输出钉死。
//! - E7008 永不触发——该检查自首次发布即不可达，为行为兼容保留，
//!   不要"顺手修正"。

mod expr;
mod member;
mod stmt;
pub mod recursion;

/// 后端查内建模块签名用（`json.Stringify` 的实参要按声明类型装箱）
pub use expr::{module_sig, camel_member};

use crate::binding::cheader;
use crate::frontend::ast;
use crate::frontend::ast::{EPtr, Expr, Item, N, Stmt};
use crate::diag::Diags;
use crate::frontend::lexer::Tok;
use crate::frontend::lexer::TokVal;
use crate::types::*;
use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::rc::Rc;

pub use crate::sema::recursion::{MultiRecTransform, MutualRecTransform};

pub const RESERVED_EXTRA: [&str; 9] = [
    "func", "map", "Self", "result", "error", "range", "Rounding", "Arena", "ArenaRef",
];

pub fn is_reserved(name: &str) -> bool {
    is_builtin_scalar(name) || RESERVED_EXTRA.contains(&name)
}

/// axlang 内建模块（INTERNAL_BUILTINS）：无法用纯 ax 语法独立实现，长期保留在编译器
/// Rust 端内建。不涉及 axc/std/ 下的任何 .ax 源码，与标准库模块互斥，不得并存。
/// 包括：数据库驱动（db.query）、日志（log.print/printf/fatal）、Map 集合工具（maps.*）、
/// 运行时类型反射（reflect.typeOf/numField）、排序原语（sort.ints/strings/slice 等）、
/// 唯一句柄（unique.Handle[T]）、格式化输出（fmt.print/println/printf/sprintf/fprintf/scanf）。
pub const INTERNAL_BUILTINS: [&str; 8] = [
    "db", "errors", "fmt", "log", "maps", "reflect", "sort", "unique",
];

/// axlang 标准库模块（STDLIB_MODULES）：用 ax 语法编写，预转译为标准 C，随编译器发布，
/// 通过 gcc 参与编译。ax 层仅包装 axrt C 运行时原语，通过 extern "C" 调用，
/// 不引入 ax 编译器内建能力。codegen 将模块方法调用映射为 ax_std_* 标准库 C 接口调用。
/// 模块名统一以 `std.` 前缀开头，如 `std.string`、`std.file`、`std.sync`、`std.atomic`，
/// 与用户库 import/use 方式一致。每个模块对应 axc/std/ 下的同名 .ax 文件。
pub const STDLIB_MODULES: [&str; 54] = ["std.string", "std.file", "std.sync", "std.atomic", "std.io", "std.json", "std.os", "std.strconv", "std.math", "std.errors", "std.flag", "std.env", "std.time", "std.rand", "std.bytes", "std.bufio", "std.csv", "std.filepath", "std.slices", "std.base64", "std.hex", "std.crypto.sha1", "std.crypto.sha256", "std.hash", "std.log", "std.unicode.utf8", "std.unicode.utf16", "std.signal", "std.regexp", "std.compress.gzip", "std.compress.zlib", "std.compress.bzip2", "std.compress.flate", "std.compress.zip", "std.compress.tar", "std.crypto.md5", "std.crypto.aes", "std.crypto.hmac", "std.crypto.tls", "std.db.sqlite", "std.math.cmp", "std.encoding.base32", "std.path", "std.locale", "std.encoding.xml", "std.math.big", "std.net.url", "os.exec", "os.user", "std.iter", "std.net.http", "std.net.socket", "std.assert", "std.alloc"];

/// 兼容别名列表（现已清空）。编译器处于剧烈变动阶段，不保留单段兼容名：
/// 用户必须统一使用 `std.*` 多段名导入标准库模块（如 `import std.file` 而非 `import file`）。
/// 空数组保留该常量名以避免 cli.rs 引用处编译失败，后续可彻底移除。
pub const BUILTIN_MODULES: [&str; 0] = [];

pub fn is_builtin_type_name(name: &str) -> bool {
    is_builtin_scalar(name)
        || matches!(
            name,
            "object" | "result" | "map" | "func" | "error" | "Rounding" | "range" | "Arena"
                | "ArenaRef" | "string" | "Handle"
        )
}

/// 解析 @mmio 地址实参：支持 0x 十六进制与十进制字面量，返回数值（None 表示非法）。
/// sema 校验（E3056）与 backend codegen 生成地址表达式共用。
pub fn parse_mmio_addr(s: &str) -> Option<u64> {
    let t = s.trim();
    if let Some(hex) = t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")) {
        u64::from_str_radix(hex, 16).ok()
    } else {
        t.parse::<u64>().ok()
    }
}

// ---------------------------------------------------------------- 常量值

/// 常量求值（eval_const）产出的动态值。
#[derive(Clone, Debug, PartialEq)]
pub enum ConstVal {
    Int(i64),
    Float(f64),
    Bool(bool),
    Str(String),
    Dec(i128, i32),
    Null,
    Rounding(String),
    Enum(u32, String),
    Array(Vec<ConstVal>),
}

/// 常量值的 repr 字符串（repr 语义），E6006 的重复字面量文案里会用到。
pub fn py_repr(v: &ConstVal) -> String {
    match v {
        ConstVal::Int(i) => i.to_string(),
        ConstVal::Float(f) => {
            if f.is_finite() {
                let s = format!("{}", f);
                if s.contains('.') || s.contains('e') {
                    s
                } else {
                    s + ".0"
                }
            } else if f.is_nan() {
                "nan".to_string()
            } else if *f > 0.0 {
                "inf".to_string()
            } else {
                "-inf".to_string()
            }
        }
        ConstVal::Bool(true) => "True".to_string(),
        ConstVal::Bool(false) => "False".to_string(),
        ConstVal::Str(s) => {
            let mut o = String::from("'");
            for c in s.chars() {
                match c {
                    '\\' => o.push_str("\\\\"),
                    '\'' => o.push_str("\\'"),
                    '\n' => o.push_str("\\n"),
                    '\r' => o.push_str("\\r"),
                    '\t' => o.push_str("\\t"),
                    c => o.push(c),
                }
            }
            o.push('\'');
            o
        }
        ConstVal::Dec(c, s) => format!("('dec', {}, {})", c, s),
        ConstVal::Null => "('null',)".to_string(),
        ConstVal::Rounding(n) => format!("('rounding', '{}')", n),
        ConstVal::Enum(id, n) => format!("('enum', {}, '{}')", id, n),
        ConstVal::Array(items) => {
            let mut o = String::from("[");
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    o.push_str(", ");
                }
                o.push_str(&py_repr(item));
            }
            o.push(']');
            o
        }
    }
}

enum Num {
    I(i128),
    F(f64),
}

fn as_num(v: &ConstVal) -> Option<Num> {
    match v {
        ConstVal::Int(i) => Some(Num::I(*i as i128)),
        ConstVal::Float(f) => Some(Num::F(*f)),
        ConstVal::Bool(b) => Some(Num::I(*b as i128)),
        _ => None,
    }
}

fn truthy(v: &ConstVal) -> bool {
    match v {
        ConstVal::Int(i) => *i != 0,
        ConstVal::Float(f) => *f != 0.0,
        ConstVal::Bool(b) => *b,
        ConstVal::Str(s) => !s.is_empty(),
        _ => true,
    }
}

fn num_eq(x: &Num, y: &Num) -> bool {
    num_cmp(x, y) == Some(std::cmp::Ordering::Equal)
}

/// 数值比较；类型不可比时返回 None（调用方按"非常量"处理，不报错）。
fn num_cmp(x: &Num, y: &Num) -> Option<std::cmp::Ordering> {
    match (x, y) {
        (Num::I(a), Num::I(b)) => Some(a.cmp(b)),
        _ => {
            let xf = match x {
                Num::I(i) => *i as f64,
                Num::F(f) => *f,
            };
            let yf = match y {
                Num::I(i) => *i as f64,
                Num::F(f) => *f,
            };
            xf.partial_cmp(&yf)
        }
    }
}

/// 常量二元折叠；任何类型不匹配返回 None（调用方放弃折叠，运行期再算）。
pub fn const_binop(op: &str, a: &ConstVal, b: &ConstVal) -> Option<ConstVal> {
    if op == "+" {
        if let (ConstVal::Str(x), ConstVal::Str(y)) = (a, b) {
            return Some(ConstVal::Str(x.clone() + y));
        }
    }
    match op {
        "==" => {
            if let (Some(x), Some(y)) = (as_num(a), as_num(b)) {
                return Some(ConstVal::Bool(num_eq(&x, &y)));
            }
            Some(ConstVal::Bool(match (a, b) {
                (ConstVal::Str(x), ConstVal::Str(y)) => x == y,
                (ConstVal::Dec(c1, s1), ConstVal::Dec(c2, s2)) => c1 == c2 && s1 == s2,
                (ConstVal::Null, ConstVal::Null) => true,
                (ConstVal::Rounding(x), ConstVal::Rounding(y)) => x == y,
                (ConstVal::Enum(i1, n1), ConstVal::Enum(i2, n2)) => i1 == i2 && n1 == n2,
                _ => false,
            }))
        }
        "!=" => match const_binop("==", a, b) {
            Some(ConstVal::Bool(x)) => Some(ConstVal::Bool(!x)),
            _ => None,
        },
        "<" | "<=" | ">" | ">=" => {
            let ord = match (as_num(a), as_num(b)) {
                (Some(x), Some(y)) => num_cmp(&x, &y)?,
                (None, None) => match (a, b) {
                    (ConstVal::Str(x), ConstVal::Str(y)) => x.cmp(y),
                    (ConstVal::Dec(c1, s1), ConstVal::Dec(c2, s2)) => (c1, s1).cmp(&(c2, s2)),
                    _ => return None,
                },
                _ => return None,
            };
            use std::cmp::Ordering::*;
            let r = match op {
                "<" => ord == Less,
                "<=" => ord != Greater,
                ">" => ord == Greater,
                _ => ord != Less,
            };
            Some(ConstVal::Bool(r))
        }
        "&&" => Some(ConstVal::Bool(truthy(a) && truthy(b))),
        "||" => Some(ConstVal::Bool(truthy(a) || truthy(b))),
        _ => {
            let (x, y) = (as_num(a)?, as_num(b)?);
            match (x, y) {
                (Num::I(x), Num::I(y)) => {
                    let r = match op {
                        "+" => x.wrapping_add(y),
                        "-" => x.wrapping_sub(y),
                        "*" => x.wrapping_mul(y),
                        "/" => {
                            if y == 0 {
                                return None;
                            }
                            let q = x.abs() / y.abs();
                            if (x >= 0) == (y >= 0) {
                                q
                            } else {
                                -q
                            }
                        }
                        "%" => {
                            if y == 0 {
                                return None;
                            }
                            let mut q = x.abs() / y.abs();
                            if (x >= 0) != (y >= 0) {
                                q = -q;
                            }
                            x - q * y
                        }
                        "&" => x & y,
                        "|" => x | y,
                        "^" => x ^ y,
                        "<<" => {
                            if !(0..=120).contains(&y) {
                                return None;
                            }
                            x.wrapping_shl(y as u32)
                        }
                        ">>" => {
                            if !(0..=120).contains(&y) {
                                return None;
                            }
                            x.wrapping_shr(y as u32)
                        }
                        _ => return None,
                    };
                    Some(ConstVal::Int(r as i64))
                }
                (x, y) => {
                    let xf = match x {
                        Num::F(f) => f,
                        Num::I(i) => i as f64,
                    };
                    let yf = match y {
                        Num::F(f) => f,
                        Num::I(i) => i as f64,
                    };
                    let r = match op {
                        "+" => xf + yf,
                        "-" => xf - yf,
                        "*" => xf * yf,
                        "/" => {
                            if yf == 0.0 {
                                return None;
                            }
                            xf / yf
                        }
                        "%" => {
                            if yf == 0.0 {
                                return None;
                            }
                            xf - (xf / yf).floor() * yf
                        }
                        _ => return None,
                    };
                    Some(ConstVal::Float(r))
                }
            }
        }
    }
}

// ---------------------------------------------------------------- 符号

/// 变量所有权状态（Move 语义追踪）。
#[derive(Clone, Debug, PartialEq)]
pub enum VarState {
    /// 可用
    Live,
    /// 已被移走，再使用报所有权错误
    Moved,
}

/// 一个变量（局部/参数/常量绑定）的全部静态信息。
#[derive(Clone, Debug)]
pub struct VarInfo {
    pub name: String,
    pub ty: Ty,
    pub is_const: bool,
    pub state: VarState,
    pub decl_line: u32,
    pub is_param: bool,
    /// 该变量是否已被读取（用于 W1005 未使用变量警告）
    pub is_used: bool,
    /// `ref` / `ref const` 参数的 borrow 标记：`Some("mut")` 或 `Some("const")`，`None` 表示普通按值参数
    pub borrow: Option<String>,
    pub idx: usize,
    /// ArenaRef 变量绑定的 region id（`ar.Alloc(x)` 的来源区域）。
    /// 所有使用点必须位于该 region 的 arena 声明块内（O-18/E7006）。
    pub arena_region: Option<u32>,
    /// 是否为 `for k < expr` / `for k <= expr` 的隐式 auto-counter 循环变量。
    /// 为 true 时，codegen 会生成 `v_k = 0` 初始化和循环体末尾的 `v_k++` 自动递增。
    pub auto_counter: bool,
    /// 若该动态数组由字面量 `[...]` 初始化，记录其已知长度（元素个数），用于
    /// 编译期常量下标越界检查（E4005）。定长数组 `T[N]` 走类型本身的 `len`，
    /// 此字段仅对 `T[]` 有效。None 表示编译期未知（只能保留运行时检查）。
    pub known_len: Option<i64>,
}

pub struct ConstCell {
    pub ty: RefCell<Ty>,
    pub value: RefCell<Option<ConstVal>>,
}

impl std::fmt::Debug for ConstCell {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ConstCell").finish()
    }
}

    /// A3 函数属性集合（@inline/@noinline/@cold/@section/@weak/@alias）。
    /// None 表示无属性——绝大多数函数走 None，构造点零成本。
    #[derive(Clone, Debug, Default)]
    pub struct FnAttrs {
        /// @inline：生成 always_inline 提示
        pub inline: bool,
        /// @noinline：禁止编译器内联
        pub noinline: bool,
        /// @cold：冷路径提示（优化器将热路径做分支预测倾斜）
        pub cold: bool,
        /// @section("name")：自定义节区（如 ".text.isr"）
        pub section: Option<String>,
        /// @weak：弱符号（可被其他 TU 覆盖；裸机默认 handler 场景）
        pub weak: bool,
        /// @alias("name")：额外导出别名符号指向本函数（符号兼容层）
        pub alias: Option<String>,
        /// @test：测试用例函数（axc test 收集执行；无参、void 返回）
        pub test: bool,
        /// @simd：向量化友好函数（B3）——函数体内数值运算发射裸 C 运算符，
        /// 绕过 ax_add_i64 等溢出检查包装，使 GCC -O2 能自动向量化定长数组循环。
        /// 语义取舍：@simd 函数内的算术不产生溢出陷阱。
        pub simd: bool,
    }

    pub struct FuncInfo<'a> {
    pub name: String,
    pub tok: Tok,
    pub module: String,
    pub owner: Option<u32>,
    pub params: Vec<(String, Ty, Option<String>)>,
    /// 函数参数默认值（与 params 同索引）：None 表示必传，Some 表示可选，codegen 用于补全缺失实参
    pub param_defaults: Vec<Option<EPtr>>,
    pub ret: Ty,
    pub generics: Vec<(String, Vec<String>)>,
    pub vis: String,
    pub is_static: bool,
    pub is_override: bool,
    pub is_abstract: bool,
    /// D 语言风格：pure 函数无副作用，不调用非纯函数
    pub is_pure: bool,
    /// D 语言风格：nothrow 函数不抛出错误，不调用可能 throw 的函数
    pub is_nothrow: bool,
    /// D 语言风格：ref 返回值，按引用返回
    pub is_ref_return: bool,
    /// @nogc：函数体内零堆分配（不出现 `new` 表达式），ax 本来无 GC，此处作为静态承诺
    pub is_nogc: bool,
    /// @deprecated：函数已弃用，引用时发 W1004 警告
    pub is_deprecated: bool,
    /// P6-P2-T1：异步函数标记
    pub is_async: bool,
    pub body: Option<&'a ast::Block>,
    /// 构造函数初始化列表 `: Base(args)`：直接父类名 + 实参（引用 AST 节点，生命周期 'a），
    /// codegen 在构造函数体开头发出父类构造调用；非构造函数为 None。
    pub ctor_init: Option<&'a (String, Vec<ast::N<ast::Arg>>)>,
    /// 隐式 `main`：入口文件的顶层语句包出来的（文稿 9.4）
    pub implicit: bool,
    /// 单态化链深：模板 0；实例 = 创建时的 `cur_gdepth + 1`（GX-09 上限 64）
    pub gdepth: u32,
    /// 单态化实例的 mangle 后缀（如 `Some("int")` → C 名 `max$int`）；模板 None
    pub mangle: Option<String>,
    /// 是否为 `extern "C"` 外部函数：不生成函数定义，调用点直接使用 C 函数名。
    pub is_extern: bool,
    /// 导出符号：shared library 模式下会被放进导出列表（def/version script）
    pub is_export: bool,
    /// 扩展方法标记：扩展方法不进入 vtable，后端生成独立 C 函数，首参为接收者。
    pub is_extension: bool,
    /// A3 函数属性；None = 无属性
    pub fn_attrs: Option<FnAttrs>,
    /// 所属父函数（嵌套函数）；模块级函数为 None。
    pub parent: Option<usize>,
    /// 该函数体内直接声明的嵌套函数：源码名 → fid（供裸名调用解析）。
    pub nested: BTreeMap<String, usize>,
    /// 可变参数：最后一个形参为 `...` 时为 true，调用时允许任意数量实参
    pub varargs: bool,
    /// 累加器自动引入转换信息（Scheme A）：None 表示不适用或未检测到线性递归
    pub acc_transform: Option<AccTransform>,
    /// 多递归显式栈转换信息（Scheme B）：None 表示不适用或未检测到多递归
    pub multi_rec_transform: Option<MultiRecTransform>,
    /// 互递归显式栈转换信息（Scheme B 扩展）：None 表示不适用或未检测到互递归
    pub mutual_rec_transform: Option<MutualRecTransform>,
}

/// 累加器自动引入（Scheme A）的转换信息。
/// sema 阶段检测线性递归并推导累加器，codegen 阶段据此生成辅助尾递归函数。
#[derive(Clone)]
pub struct AccTransform {
    /// 累加器参数名（如 "acc"）
    pub acc_name: String,
    /// 辅助尾递归函数名（如 "fact_acc"）
    pub acc_func_name: String,
    /// 累加器类型（等于函数返回类型）
    pub acc_ty: Ty,
    /// 基准情况条件表达式的节点 id（如 `n <= 1`），codegen 通过 find_expr_by_id 定位
    pub base_cond_id: u32,
    /// 基准情况返回表达式的节点 id，即累加器初始值（如 `1`）
    pub base_expr_id: u32,
    /// 递归调用的实参节点 id 列表（如 [`n - 1`]）
    pub rec_arg_ids: Vec<u32>,
    /// 累加器更新表达式中非递归一侧的节点 id（如 `n` 在 `n * fact(n-1)` 中）
    pub other_side_id: u32,
    /// 二元运算符（如 `*`）
    pub binop_op: String,
    /// 递归调用是否在二元表达式的左侧（true 表示 `rec_call(op) other_side`，false 表示 `other_side op rec_call`）
    pub rec_is_left: bool,
}

#[derive(Clone)]
pub struct TypeDef {
    pub id: u32,
    pub name: String,
    pub kind: &'static str, // class | struct | interface | enum | alias
    pub tok: Tok,
    pub vis: String,
    pub generics: Vec<(String, Vec<String>)>,
    /// 抽象类：禁止直接 `new` 实例化，只能作为基类被继承
    pub is_abstract: bool,
    /// final 类：禁止被其他类 `extend` 继承
    pub is_final: bool,
    pub fields: Vec<(String, Ty, Option<String>, u32)>,
    pub methods: BTreeMap<String, usize>,
    pub ctors: HashMap<String, usize>,
    pub parent: Option<u32>,
    pub impls: Vec<(u32, Vec<Ty>)>,
    pub extends: Vec<u32>,
    pub variants: Vec<String>,
    /// enum 判别值：显式值或自动递增（前值 + 1，首个为 0）。与 variants 按下标对齐。
    pub variant_vals: Vec<i64>,
    /// @packed：struct 打包布局（C 层 #pragma pack(push, 1)）
    pub is_packed: bool,
    /// @align(N)：struct 最小对齐（C 层成员 _Alignas(N)）
    pub alignment: Option<u32>,
    /// P0-7：union 声明（C 层 typedef union；字段访问语法与 struct 相同）
    pub is_union: bool,
    /// P0-8：位域宽度，与 fields 按下标对齐（None 表示普通字段）
    pub bit_widths: Vec<Option<u32>>,
    /// A4：`@volatile` 字段标志，与 fields 按下标对齐（true 表示 C 层生成 volatile 限定符）
    pub field_volatile: Vec<bool>,
    /// B1 const 泛型数组长度：与 fields 按下标对齐，Some(参数名) 表示该字段
    /// 的定长数组长度由该 const 泛型参数提供（声明期占位 None，materialize 填充）。
    pub field_const_params: Vec<Option<String>>,
    pub alias_target: Option<Ty>,
    pub alias_node: Option<ast::TPtr>,
    pub nested: BTreeMap<String, u32>,
    pub expanding: bool,
    /// @data：数据类，自动生成 equals/hashCode/toString
    pub is_data: bool,
}

pub struct ScopeNode {
    pub parent: Option<Rc<RefCell<ScopeNode>>>,
    pub names: HashMap<String, Rc<RefCell<VarInfo>>>,
}

// ---------------------------------------------------------------- 语义槽

/// 名称解析结果：一个标识符最终解析到什么（局部变量 / 常量 / 函数 / 类型 /
/// 内建 / 模块 / 枚举变体……），决定 backend 走哪条生成路径。
#[derive(Clone, Debug)]
pub enum Res {
    Local(Rc<RefCell<VarInfo>>),
    Const(Rc<ConstCell>),
    Func(usize),
    Global(String),
    Type(u32),
    BuiltinType(String),
    Module(String),
    Builtin(String),
    Super,
    EnumVariant(u32, String),
    Rounding(String),
    StaticBuiltin(String, String),
}

/// 节点上挂的语义槽：sema 检查的全部结论（类型、名称解析结果、转换方式、
/// 常量折叠值……）按节点 id 写在这里，backend 只读取不再检查。
/// 字段多为 Option——按节点种类部分填充，见各检查点的写入处。
#[derive(Clone, Default, Debug)]
pub struct Slot {
    pub ty: Option<Ty>,
    pub res: Option<Res>,
    pub conv: Option<&'static str>,
    pub conv_to: Option<Ty>,
    pub cast_to: Option<Ty>,
    pub dec_conv: Option<&'static str>,
    pub folded: Option<ConstVal>,
    pub as_dec: bool,
    pub is_move: bool,
    /// 本表达式是 `&x` 借用表达式（& 作为一等值，可赋给变量/作为参数/作为返回值）。
    /// 由 check_unary 设置；E7003 已移除，不再因 is_borrow 拦截，悬垂指针由 E7011 兜底。
    pub is_borrow: bool,
    pub ckind: Option<&'static str>,
    pub bname: Option<String>,
    pub func: Option<usize>,
    pub generic_args: Vec<Ty>,
    pub mkind: Option<&'static str>,
    pub method: Option<usize>,
    pub method_owner: Option<u32>,
    pub field_owner: Option<u32>,
    pub field_idx: u32,
    pub recv_ty: Option<Ty>,
    pub scrut_ty: Option<Ty>,
    pub parse_to: Option<Ty>,
    pub trunc_to: Option<Ty>,
    pub parent_def: Option<u32>,
    pub decl_ty: Option<Ty>,
    pub inner_node: Option<ast::EPtr>,
    pub key: Option<String>,
    pub varinfo: Option<Rc<RefCell<VarInfo>>>,
    /// 多变量声明（`var a, b = ...` / `a, b := ...`）逐个变量的类型信息。
    /// `varinfo` 只保留最后一个变量，codegen 生成多个局部变量时会用错类型，
    /// 故按 names 顺序另存一份；单变量声明时为空（沿用 varinfo）。
    pub varinfos: Vec<Rc<RefCell<VarInfo>>>,
    pub enum_variant: Option<(u32, String)>,
    pub const_value: Option<ConstVal>,
    /// 在 `try` 块内，本节点的 `result<T>` 被隐式展开为 `T`（等价于自动加了 `try`）。
    /// codegen 见到此标记时按"失败跳 catch"生成。
    pub implicit_try: bool,
    /// `alignof(变量)`（类型形式消歧为变量，P1 收尾）：消歧出的变量类型，
    /// codegen 据此生成 `_Alignof(CType)`（不能生成 `_Alignof(x)`——那是 GNU 扩展）。
    pub align_of_ty: Option<Ty>,
    /// `sizeof(T)`（类型形式，P2）：解析出的实参类型（含泛型实例与变量消歧
    /// 结果），codegen 据此生成 `sizeof(CType)`——实参本身不出现在生成代码里。
    pub sizeof_ty: Option<Ty>,
    /// `offsetof(T, field)`：解析出的宿主类型，codegen 据此生成
    /// `offsetof(CType, f_field)`（C 名映射 + 字段前缀，不能把 ax 名原样塞进宏）。
    pub offsetof_ty: Option<Ty>,
    /// `offsetof(T, field)` 的字段名，与 `offsetof_ty` 配对使用。
    pub offsetof_field: Option<String>,
    /// 隐式展开前节点的原始 `result<T>` 类型。`coerce` 会把 `ty` 改成目标类型，
    /// 但 codegen 生成原值（如 `string.fromCodepoint`）时仍需此类型声明 C 变量，
    /// 否则会把 `axres_res_string` 误声明成 `ax_str`。
    pub implicit_try_res: Option<Ty>,
    /// `Print(x)` / `Println(x)` 的实参不是字符串但可直接插值：codegen 按
    /// `"{x}"` 的方式拼串输出（等价于隐式插值，不新增格式化能力）。
    pub interp_arg: bool,
    /// 本表达式所属的 arena region（`new Arena()` 与 `ar.Alloc(x)` 记录；
    /// ArenaRef 变量声明/赋值据此绑定 region 做逃逸检测）。
    pub arena_region: Option<u32>,
    /// `is x as Type` 对联合类型的运行时窄化：目标类型及其在联合成员中的索引（0-based）。
    /// sema 在 check_is_type 中填写，codegen 据此生成 `{expr}.tag == {index}u`；
    /// sema 也据此在 cond_narrow 中记录变量在分支内的窄化类型。
    pub is_union_narrow: Option<(Ty, u32)>,
}

// ---------------------------------------------------------------- Sema

/// 语义检查主上下文：类型表、函数表、常量表、作用域链、
/// 收窄状态、控制流深度（loop/try），以及最终的语义槽 `slots`。
/// 单语句内的"使用"记录（O-7/O-12 单语句一遍扫描）。
/// 借用不跨语句（借用不可存储，文稿 8.2），所以每个语句结束前
/// 把本语句收集的使用按 place 分组互查，语句结束全部失效。
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum UseKind {
    /// `&const` 实参（只读借用，可多个共存）
    BorrowConst,
    /// `&` 实参且形参声明为可变借用（同一时刻最多一个）
    BorrowMut,
    /// move（值被存进某个地方：实参、赋值、返回、初始化）
    Move,
    /// 写（赋值左侧的 place）
    Write,
}

pub struct StmtUse {
    pub place: String,
    pub kind: UseKind,
    pub tok: Tok,
}

/// 借用强度：跟踪哪些变量当前有活跃借用，用于检查
/// 1) `free(x)` 时 x 是否正在被借用（E7014）
/// 2) 借用是否越过了作用域边界（E7015）
/// 3) move/写入是否越过了活跃借用（E7004 跨语句版本）
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum BorrowKind {
    Const,   // &x —— 只读借用，多个可共存
    Mut,     // &mut x —— 可变借用，独占
}

pub struct Sema<'a> {
    pub mod_: &'a ast::Module,
    pub d: &'a mut Diags,
    pub path: String,
    pub require_main: bool,
    pub types: HashMap<String, u32>,
    pub typedefs: Vec<TypeDef>,
    pub funcs: Vec<FuncInfo<'a>>,
    /// 函数名 → 所有同名重载的 fid 列表（P6-P1-T1 函数重载：同名不同签名可共存）
    pub func_by_name: HashMap<String, Vec<usize>>,
    pub consts: HashMap<String, Rc<ConstCell>>,
    pub globals: HashMap<String, Rc<RefCell<VarInfo>>>,
    pub imports: HashSet<String>,
    /// B5：`import C.header("h")` 收集的去重头文件列表（发射 `#include <h>`）
    pub c_headers: Vec<String>,
    /// X-P1-4：`import C.bind("h")` 收集的去重头文件列表（解析头文件，发射 C 结构体/常量/函数原型）
    pub c_bind_headers: Vec<String>,
    pub decl_order: Vec<&'a ast::N<Item>>,
    pub scope: Option<Rc<RefCell<ScopeNode>>>,
    pub current_func: Option<usize>,
    pub cur_class: Option<u32>,
    pub generic_env: HashMap<String, Ty>,
    /// 当前 class/struct 的 const 泛型参数名集合，供 `resolve_type_g` 判断
    /// 数组长度表达式是否为 const 参数标识符（声明期 N 无具体值，允许占位）。
    pub const_param_names: HashSet<String>,
    /// 最近一次被 `resolve_type_g` 标记为 const 参数占位的数组长度参数名，
    /// 由 `resolve_typedef` 字段循环立即消费（写入 field_const_params）。
    pub last_array_const_param: Option<String>,
    pub generic_cons: HashMap<String, Vec<String>>,
    pub narrow: Vec<HashMap<String, Ty>>,
    pub in_result: bool,
    pub in_main: bool,
    /// P6-P2-T1：当前是否在 async 函数体内，>0 时允许使用 await
    pub in_async_fn: u32,
    /// `try { }` 块的嵌套深度。>0 时 `throw` / `try` 有就地捕获目标，
    /// 不再要求所在函数返回 `result<...>`；同时 `result<T>` 可隐式展开为 `T`。
    pub try_depth: usize,
    /// P6-P2-T2：当前是否在 defer 调用链内，>0 时允许使用 recover()
    pub in_defer: u32,
    /// 每层 try 块进入时的 `loop_depth`（E6013 判据基准）。
    /// `break`/`continue` 若当前 `loop_depth` 不深于该基准，说明目标是 try 块
    /// **之外**的循环，跳转会越过 finally —— 那时报 E6013。
    /// 注意只能用 `loop_depth`：`loop_labels` 只在带标签的循环上入栈，
    /// 无标签循环不占位，用它会把合法的 `try { for { break } }` 误判。
    pub try_loop_base: Vec<u32>,
    pub loop_depth: u32,
    pub loop_labels: Vec<String>,
    pub iter_targets: Vec<String>,
    /// 当前 `unsafe` 块的嵌套深度。>0 时允许使用 `c_field`/`c_field_ptr`/`c_offset`
    /// 等直接访问内存布局的原语；=0 时使用这些原语报 E7013。
    pub unsafe_depth: usize,
    pub next_type_id: u32,
    /// 语义槽：键 = `(实例号 << 32) | 节点 id`。实例号 0 是"非泛型世界"；
    /// 泛型函数的每个单态化实例有独立实例号，同一份 AST 体按不同类型实参
    /// 重查时互不覆盖（GAP 泛型 #1）。
    pub slots: HashMap<u64, Slot>,
    /// 当前检查中的单态化实例号（`check_func` 对实例函数时 > 0）
    pub cur_inst: u32,
    /// 实例 fid → 其类型实参环境（`T` → 具体类型）。实例体内再写
    /// `sink<T[]>` 这类引用模板参数的类型时，按此映射落成具体类型。
    pub inst_env: HashMap<usize, HashMap<String, Ty>>,
    /// 泛型 class/struct 实例注册表：mangle 名 → 实例 typedef id（GX-04）
    pub mat_registry: HashMap<String, u32>,
    /// 实例 typedef id → (模板 id, 类型实参)——`new Box(...)` 按期望类型
    /// 回查实参用
    pub mat_of: HashMap<u32, (u32, Vec<Ty>)>,
    /// 当前泛型类实例化链深（GX-09 与函数共用 64 上限）
    pub cur_mat_depth: u32,
    /// E4038 已报过一次（函数链与类型链各自触顶时只报第一条，避免一屏重复）
    pub depth_err_reported: bool,
    /// 类型定义递归保护：记录当前正在 resolve_type_g 的 typedef id，
    /// 防止 `type A = B; type B = A;` 这类循环导致 resolve_type_g 无限递归。
    type_resolving: HashSet<u32>,
    /// 实例 typedef id → 实例名。实例在构造期间（typedef 尚未 push）被
    /// 自引用时，命名与显示从此表取，避免退化成 `type#4`。
    pub inst_names: HashMap<u32, String>,
    /// 实例注册表：`mangle 名 → 实例 FuncInfo 下标`（去重保证同名同实参只查/生成一次）
    pub inst_registry: HashMap<String, usize>,
    /// 实例 FuncInfo 下标 → 实例号（codegen 读取槽表时按此取键）
    pub inst_slot_of: HashMap<usize, u32>,
    pub next_inst: u32,
    /// 待查函数体的实例（调用点发现新实例时入队，`drain_insts` 消费）
    pub pending_insts: Vec<usize>,
    /// 当前函数的单态化链深（模板 0；实例 = 创建它时的链深 + 1，GX-09 上限 64）
    pub cur_gdepth: u32,
    /// 当前语句收集的使用（O-7/O-12）。`check_stmt` 入口清空、出口扫描；
    /// 借用互斥只在同一条语句内成立——语句结束借用即失效。
    pub stmt_uses: Vec<StmtUse>,
    /// 活跃借用表：place -> 借用强度（跨语句持久化，用于 free/作用域边界检查）
    pub active_borrows: HashMap<String, BorrowKind>,
    /// 当前 arena 上下文：Some(arena_var 名) 表示正在 arena 块内，
    /// 代码生成器据此在容器构造时使用 arena 分配（B4 Phase 3）。
    pub current_arena: Option<String>,
    /// 探测模式（O-5 循环第一遍）：只收集"体内会 move 哪些外层变量"的
    /// 状态变化，不产出诊断、不计错误数。第二遍按最保守合并后的状态
    /// 正式检查，此时 use-after-move 才会在使用点报 E7001。
    pub probe: bool,
    /// arena region 注册表：region id → 声明所在作用域（O-18 逃逸检测：
    /// ArenaRef 的使用点必须在 region 作用域内或其后代）。
    pub arena_regions: HashMap<u32, Rc<RefCell<ScopeNode>>>,
    pub next_region: u32,
    pub checked_funcs: HashSet<usize>,
    /// 匿名函数合成的 FuncInfo 下标（文稿 4.1；codegen 据此生成顶层函数）
    pub anon_funcs: Vec<usize>,
    /// 导入的用户模块（cli 的 loader 加载，拓扑序：被导入者在前）
    pub extras: Vec<ExtraMod<'a>>,
    /// 导入写法（"utils" / "a.b"，取 alias 或完整路径）→ 规范前缀。
    /// 全局表：loader 保证同一写法只指向一个模块文件。
    pub path_canon: HashMap<String, String>,
    /// 规范前缀 → 导出表（仅 `public` 顶层符号；具名导入在解析处过滤）
    pub module_exports: HashMap<String, HashMap<String, ExportSym>>,
    /// 规范前缀 → 该模块全部顶层符号（含私有，供模块自身裸名解析）
    mod_syms: HashMap<String, Vec<(String, ExportSym)>>,
    /// 规范前缀 → 该模块的导入视图（view → canon 或 "*builtin*"）
    mod_views: HashMap<String, HashMap<String, String>>,
    /// 规范前缀 → 该模块的具名导入限制（view → 白名单；无限制为 None）
    mod_view_names: HashMap<String, HashMap<String, Option<Vec<String>>>>,
    /// `模块|视图` → 产生该视图的 import 原文（短名冲突时给出"被谁占了"）
    view_src: HashMap<String, String>,
    /// 规范前缀 → 模块文件路径（诊断归属）
    mod_paths: HashMap<String, String>,
    /// 已报过的裸类型名歧义（`文件:行:名字`）——同一行既有类型标注又有 `new` 时只报一次
    bare_type_ambig: HashSet<String>,
    /// 当前正在检查的模块：None = 入口文件，Some = 用户模块前缀。
    /// 决定裸名解析的限定名与模块级符号的注册名。
    pub cur_mod_prefix: Option<String>,
    /// 入口模块的规范前缀（precompile_lib 传入模块 canon；cli 用户入口传入 None）。
    /// 当 cur_mod_prefix 为 None（入口文件）时，作为 module_exports / mod_syms 的注册 key 兜底，
    /// 确保入口模块的 public 符号也能被跨模块引用（如 std.net.socket → http.ax 的 E3030）。
    entry_canon: Option<String>,
    /// 当前模块的文件路径（诊断归属；FuncInfo.module 现存储 cur_mod_prefix 规范名）
    cur_mod_path: String,
    /// 当前模块生效的导入视图
    active_views: HashMap<String, String>,
    /// 当前模块生效的具名导入限制
    active_view_names: HashMap<String, Option<Vec<String>>>,
    /// decl_order 平行的所属模块（None = 入口文件）
    pub(crate) decl_mod: Vec<Option<String>>,
    /// typedefs 平行的所属模块
    pub typedef_mod: Vec<Option<String>>,
    next_node_id: u32,
    /// 目标平台（--target），用于 cfg(target = "...") 条件编译
    pub target: Option<String>,
    /// 是否 freestanding 模式（--freestanding），用于 cfg(freestanding) 条件编译
    pub freestanding: bool,
    /// P0-9：`@interrupt` 标记的函数下标（注册顺序即中断向量表槽位 16 起）
    pub interrupt_funcs: Vec<usize>,
}

/// 用户模块的导出符号（模块内 `public` 的顶层声明）。
#[derive(Clone, Debug)]
pub enum ExportSym {
    /// 顶层函数在 `funcs` 表中的下标（注册名已带 `模块__` 前缀）
    Func(usize),
    /// 模块级 `const`
    Const,
    /// 类型（class/struct/interface/enum/alias）在 `typedefs` 表中的下标
    Type(u32),
}

/// cli 阶段加载好的一个用户模块（文稿 9.1：一个 .ax 文件 = 一个模块）。
pub struct ExtraMod<'a> {
    /// 规范前缀：C 符号与 sema 注册名的前缀（取文件名 sanitized，冲突时加序号）
    pub canon: String,
    /// 模块文件路径（诊断定位 + `FuncInfo.module`，用于跨模块可见性判定）
    pub file_path: String,
    /// 已解析的模块 AST
    pub module: &'a ast::Module,
}

pub fn dummy_tok() -> Tok {
    Tok {
        kind: String::new(),
        val: TokVal::Text(String::new()),
        line: 1,
        col: 1,
        eline: 1,
        ecol: 2,
        i0: 0,
        i1: 0,
    }
}

impl<'a> Sema<'a> {
    pub fn new(mod_: &'a ast::Module, d: &'a mut Diags, path: &str, require_main: bool, entry_canon: Option<String>, target: Option<String>, freestanding: bool) -> Self {
        let mut sema = Sema {
            mod_,
            d,
            path: path.to_string(),
            require_main,
            types: HashMap::new(),
            typedefs: Vec::new(),
            funcs: Vec::new(),
            func_by_name: HashMap::new(),
            consts: HashMap::new(),
            globals: HashMap::new(),
            imports: HashSet::new(),
            c_headers: Vec::new(),
            c_bind_headers: Vec::new(),
            decl_order: Vec::new(),
            scope: None,
            current_func: None,
            cur_class: None,
            generic_env: HashMap::new(),
            const_param_names: HashSet::new(),
            last_array_const_param: None,
            generic_cons: HashMap::new(),
            narrow: Vec::new(),
            in_result: false,
            in_main: false,
            in_async_fn: 0,
            in_defer: 0,
            try_depth: 0,
            try_loop_base: Vec::new(),
            loop_depth: 0,
            loop_labels: Vec::new(),
            iter_targets: Vec::new(),
            unsafe_depth: 0,
            next_type_id: 1,
            slots: HashMap::new(),
            cur_inst: 0,
            inst_env: HashMap::new(),
            mat_registry: HashMap::new(),
            mat_of: HashMap::new(),
            cur_mat_depth: 0,
            depth_err_reported: false,
            type_resolving: HashSet::new(),
            inst_names: HashMap::new(),
            inst_registry: HashMap::new(),
            inst_slot_of: HashMap::new(),
            next_inst: 1,
            pending_insts: Vec::new(),
            cur_gdepth: 0,
            stmt_uses: Vec::new(),
            /// 活跃借用表：place -> 借用强度
            /// 借用在取地址 `&x` 时加入，在 `free(x)` 或作用域退出时移除
            /// 跨语句持久化（不随 scan_stmt_uses 清空）
            active_borrows: HashMap::new(),
            current_arena: None,
            probe: false,
            arena_regions: HashMap::new(),
            next_region: 1,
            checked_funcs: HashSet::new(),
            anon_funcs: Vec::new(),
            extras: Vec::new(),
            path_canon: HashMap::new(),
            module_exports: HashMap::new(),
            mod_syms: HashMap::new(),
            mod_views: HashMap::new(),
            mod_view_names: HashMap::new(),
            view_src: HashMap::new(),
            mod_paths: HashMap::new(),
            cur_mod_prefix: None,
            entry_canon,
            cur_mod_path: String::new(),
            active_views: HashMap::new(),
            active_view_names: HashMap::new(),
            decl_mod: Vec::new(),
            typedef_mod: Vec::new(),
            bare_type_ambig: HashSet::new(),
            next_node_id: 1_000_000_000,
            target,
            freestanding,
            interrupt_funcs: Vec::new(),
        };
        sema.seed_builtin_ifaces();
        // 内建句柄类型（对标 Go sync，P2）：零字段结构体，支持 `Mutex()` / `RWMutex()` /
        // `WaitGroup()` / `Once()` / `Semaphore()` 零初始化构造，在表达式中作为类型名可被 lookup_type_name 解析。
        for name in ["Mutex", "RWMutex", "WaitGroup", "Once", "Semaphore", "Channel"] {
            let id = sema.typedefs.len() as u32;
            sema.next_type_id += 1;
            sema.typedefs.push(TypeDef {
                id,
                name: name.to_string(),
                kind: "struct",
                tok: dummy_tok(),
                vis: "public".to_string(),
                generics: Vec::new(),
                is_abstract: false,
                is_final: false,
                fields: Vec::new(),
                methods: BTreeMap::new(),
                ctors: HashMap::new(),
                parent: None,
                impls: Vec::new(),
                extends: Vec::new(),
                variants: Vec::new(),
                variant_vals: Vec::new(),
                is_packed: false,
                alignment: None,
                is_union: false,
                bit_widths: Vec::new(),
                field_volatile: Vec::new(),
                field_const_params: Vec::new(),
                alias_target: None,
                alias_node: None,
                nested: BTreeMap::new(),
                expanding: false,
                is_data: false,
            });
            sema.typedef_mod.push(None);
            sema.types.insert(name.to_string(), id);
        }
        sema
    }

    /// 内建 interface（文稿 7.1）：`Comparable` / `Hashable` / `Printable`
    /// 预置在根模块，无需 import，用户不可重名声明（types 表占用 → E3018）。
    /// 方法签名是占位 FuncInfo（无 body）：实现类必须提供实现，
    /// `Comparable.compare(Self other)` 的 Self 在实现方写实现类类型即可（见
    /// implement 签名对照处的 Self 放宽）。
    fn seed_builtin_ifaces(&mut self) {
        let mut ids: HashMap<&str, u32> = HashMap::new();
        for name in ["Comparable", "Hashable", "Printable"] {
            // id 约定 == typedefs 下标（见 new_typedef），预置的三条占 0..3
            let id = self.typedefs.len() as u32;
            self.next_type_id += 1;
            self.typedefs.push(TypeDef {
                id,
                name: name.to_string(),
                kind: "interface",
                tok: dummy_tok(),
                vis: "public".to_string(),
                generics: Vec::new(),
                is_abstract: false,
                is_final: false,
                fields: Vec::new(),
                methods: BTreeMap::new(),
                ctors: HashMap::new(),
                parent: None,
                impls: Vec::new(),
                extends: Vec::new(),
                variants: Vec::new(),
                variant_vals: Vec::new(),
                is_packed: false,
                alignment: None,
                is_union: false,
                bit_widths: Vec::new(),
                field_volatile: Vec::new(),
                field_const_params: Vec::new(),
                alias_target: None,
                alias_node: None,
                nested: BTreeMap::new(),
                expanding: false,
                is_data: false,
            });
            // typedef_mod 与 typedefs 平行：预置的三条都属于根模块
            self.typedef_mod.push(None);
            self.types.insert(name.to_string(), id);
            ids.insert(name, id);
        }
        let sigs: [(&str, &str, Vec<(&str, Ty)>, Ty); 3] = [
            (
                "Comparable",
                "compare",
                vec![(
                    "other",
                    t_named(
                        DefId::Id(*ids.get("Comparable").unwrap()),
                        Vec::new(),
                    ),
                )],
                t_int(),
            ),
            ("Hashable", "hash", vec![], t_uint()),
            ("Printable", "toString", vec![], t_string()),
        ];
        for (iname, mname, params, ret) in sigs {
            let owner = *ids.get(iname).unwrap();
            let param_count = params.len();
            let f = FuncInfo {
            fn_attrs: None,
                name: mname.to_string(),
                tok: dummy_tok(),
                module: String::new(),
                owner: Some(owner),
                params: params
                    .iter()
                    .map(|(n, t)| (n.to_string(), t.clone(), None))
                    .collect(),
                param_defaults: vec![None; param_count],
                ret,
                generics: Vec::new(),
                vis: "public".to_string(),
                is_static: false,
                is_override: false,
                is_abstract: false,
                is_pure: false,
                is_nothrow: false,
                is_ref_return: false,
                is_nogc: false,
                is_deprecated: false,
                is_async: false,
                body: None,
                ctor_init: None,
                implicit: false,
                gdepth: 0,
                mangle: None,
                is_extern: false,
                is_export: false,
                is_extension: false,
                parent: None,
                nested: BTreeMap::new(),
                varargs: false,
                acc_transform: None,
                multi_rec_transform: None,
                mutual_rec_transform: None,
            };
            self.funcs.push(f);
            let fid = self.funcs.len() - 1;
            self.typedefs[owner as usize]
                .methods
                .insert(mname.to_string(), fid);
        }
    }

    // ------------------------------------------------------ 用户模块（文稿 9）

    /// 注册名：入口文件符号保持裸名；用户模块符号带 `模块__` 前缀，
    /// 避免跨模块同名冲突（文稿 9.1：文件内符号默认私有，`public` 导出）。
    fn reg_name(&self, name: &str) -> String {
        match &self.cur_mod_prefix {
            Some(p) => format!("{}__{}", p, name),
            None => name.to_string(),
        }
    }

    /// 裸名解析的兜底限定：先查裸名（入口符号 / 局部名），再查当前模块的限定名。
    /// 注意本函数只持有 `&self`，因此不在此处调用 `named_import_canon`（需 `&mut self` 并携带 `tok`
    /// 以报 `E3045`）；具名导入的兜底由各 `&mut self` 调用方在 `qual_lookup` 为 `None` 后补充（文稿 9.2，#15）。
    fn qual_lookup<'m, V>(&'m self, map: &'m HashMap<String, V>, name: &str) -> Option<&'m V> {
        // 当前模块的同名符号必须优先于裸名：analyze_multi 同时分析多个 std 模块时，
        // 入口模块的函数以裸名注册（`std.string` 的 isAlpha 等），若先查裸名，
        // 其他模块里调用自己的同名函数会误绑到入口模块的版本（参数类型不匹配）。
        if let Some(p) = &self.cur_mod_prefix {
            if let Some(v) = map.get(&format!("{}__{}", p, name)) {
                return Some(v);
            }
        }
        map.get(name)
    }

    /// 具名导入引入的名字 → 所属模块的 canon。
    /// 多个模块具名导入同名符号时报 `E3045` 歧义；若不报错（调用方选择忽略），
    /// 则按视图名字典序取第一个，行为确定、不随 HashMap 顺序漂移（#15）。
    /// 只有来自不同源模块（canon 不同）的具名导入才算真正歧义；同一模块的多个
    /// 视图（全路径/短名/as）不构成歧义，静默取字典序第一个。
    fn named_import_canon(&mut self, name: &str, tok: &Tok) -> Option<String> {
        let mut hits: Vec<(&String, &String)> = self
            .active_view_names
            .iter()
            .filter(|(_, names)| matches!(names, Some(ns) if ns.iter().any(|n| n == name)))
            .filter_map(|(view, _)| self.active_views.get(view).map(|c| (view, c)))
            .collect();
        hits.sort_by(|a, b| a.0.cmp(b.0));
        // 先把兜底 canon 克隆为自有 String，以便在释放 hits（对 self 的不可变借用）后再报错。
        let canon = hits.first().map(|(_, c)| (*c).clone());
        // 统计涉及的不同源模块数（canon 去重）：同一模块的多个视图不构成歧义。
        let mut distinct_canons: Vec<&String> = Vec::new();
        for (_, c) in &hits {
            if !distinct_canons.contains(c) {
                distinct_canons.push(c);
            }
        }
        if distinct_canons.len() > 1 {
            let mut srcs: Vec<String> = Vec::new();
            for (v, _) in &hits {
                let s = self.view_display(v);
                if !srcs.contains(&s) {
                    srcs.push(s);
                }
            }
            // hits 仅持有 self 的不可变借用，必须在 self.err(&mut self) 前释放。
            drop(hits);
            let name_owned = name.to_string();
            let srcs_join = srcs.join(" 与 ");
            let first = srcs[0].clone();
            self.err(
                "E3045",
                tok,
                "文稿 9.2",
                "`{0}` 有歧义：{1} 都通过具名导入引入了同名符号；请写全路径或使用 `import {2} as 别名` 加以区分",
                &[&name_owned, &srcs_join, &first],
            );
        }
        canon
    }

    /// 裸类型名解析（文稿 9.2）：入口/本模块符号 → 具名导入 → 已导入模块的公开同名类型。
    /// 最后一档是"`import catalog.product` 之后直接写 `Product`"，
    /// 与 `catalog.product.Product` / 末段短名 `product.Product` 三者等价。
    pub(crate) fn lookup_type_name(&mut self, name: &str, tok: &Tok) -> Option<u32> {
        let hit = self.types.get(name);
        if let Some(&d) = hit {
            return Some(d);
        }
        if let Some(p) = self.cur_mod_prefix.clone() {
            if let Some(&d) = self.types.get(&format!("{}__{}", p, name)) {
                return Some(d);
            }
        }
        if let Some(c) = self.named_import_canon(name, tok) {
            if let Some(&d) = self.types.get(&format!("{}__{}", c, name)) {
                return Some(d);
            }
        }
        self.imported_type_bare(name, tok)
    }

    /// 在已导入模块的公开导出里找同名类型。唯一命中直接用；
    /// 两个模块都导出同名类型时不再报歧义，按导入视图名字典序取第一个，
    /// 行为确定、不随 HashMap 顺序漂移（文稿 9.2，#11 具名导入歧义）。
    fn imported_type_bare(&mut self, name: &str, _tok: &Tok) -> Option<u32> {
        let views: Vec<(String, String)> = {
            let mut v: Vec<(String, String)> = self
                .active_views
                .iter()
                .map(|(k, c)| (k.clone(), c.clone()))
                .collect();
            v.sort();
            v
        };
        // (视图名, typedef id)，同一模块的多个视图（全路径 / 短名 / as）只算一次
        let mut hits: Vec<(String, u32)> = Vec::new();
        let mut seen: Vec<String> = Vec::new();
        for (view, canon) in views {
            if canon == "*builtin*" || seen.contains(&canon) {
                continue;
            }
            if !self.export_allowed(&view, name) {
                continue;
            }
            if let Some(ExportSym::Type(d)) = self.module_exports.get(&canon).and_then(|m| m.get(name)) {
                seen.push(canon);
                hits.push((view, *d));
            }
        }
        if hits.is_empty() {
            return None;
        }
        // 多个模块导出同名类型时，不报歧义，按导入视图名字典序取第一个
        Some(hits[0].1)
    }

    /// decl_mod/typedef_mod 元素（所属模块）→ 恢复该模块的检查环境。
    /// 之后所有裸名解析经 qual_lookup 落到 `canon__name`，导入视图也随之生效。
    fn set_active_module(&mut self, canon: &Option<String>) {
        match canon {
            None => {
                self.cur_mod_prefix = None;
                self.cur_mod_path = self.path.clone();
                // 入口文件的视图存在 canon="" 下
                self.active_views = self.mod_views.get("").cloned().unwrap_or_default();
                self.active_view_names = self
                    .mod_view_names
                    .get("")
                    .cloned()
                    .unwrap_or_default();
            }
            Some(c) => {
                self.cur_mod_prefix = Some(c.clone());
                self.cur_mod_path = self.mod_paths.get(c).cloned().unwrap_or_default();
                self.active_views = self.mod_views.get(c).cloned().unwrap_or_default();
                self.active_view_names = self
                    .mod_view_names
                    .get(c)
                    .cloned()
                    .unwrap_or_default();
            }
        }
    }

    /// 导出用的 canon：优先 `cur_mod_prefix`（非入口模块），入口文件（None）时回退到 `entry_canon`。
    /// 这确保入口模块的 public 符号也能写入 module_exports，供他模块 import 引用。
    fn export_canon(&self) -> Option<String> {
        self.cur_mod_prefix.clone().or_else(|| self.entry_canon.clone())
    }

    /// 模块视图解析：精确匹配优先，其次点号路径前缀（`import net.http` 时
    /// `net` 也是合法的中间视图）。返回 (canon, 是否精确匹配)。
    /// 前缀匹配时，所有以 `m.` 开头的视图键必须指向同一 canon，否则返回 None（歧义）。
    pub(crate) fn view_canon_of(&self, m: &str) -> Option<(String, bool)> {
        if let Some(c) = self.active_views.get(m) {
            return Some((c.clone(), true));
        }
        let dot = format!("{}.", m);
        // 文稿 9.2（file-is-module 模式）：前缀匹配时若多个子模块属于不同 canon，
        // 不再视为歧义，返回首个匹配的 canon。具体子模块由 user_mod_member
        // 通过 `m.name` 精确视图匹配进一步消歧。
        let mut found_canon: Option<String> = None;
        for v in self.active_views.keys() {
            if v.starts_with(&dot) {
                let c = self.active_views.get(v).unwrap();
                match &found_canon {
                    None => found_canon = Some(c.clone()),
                    Some(_) => {} // 已有 canon，保留第一个（确定性由用户最终写全路径保证）
                }
            }
        }
        if let Some(c) = found_canon {
            return Some((c, false));
        }
        None
    }

    /// 解析表达式路径前缀指向的导入模块：返回 (匹配段数, 规范前缀)。
    /// 视图名取 alias 或完整导入路径，最长匹配优先（`import a.b` → `a.b.foo`）。
    /// 前缀匹配：`import a.b` / `import a.c` 后，若 `a.b` 和 `a.c` 同属 canon `a`，
    /// 则 `a.foo` 能解析到 canon `a`（同包多文件互见场景）。
    fn view_of(&self, segs: &[String]) -> Option<(usize, String)> {
        for k in (1..=segs.len()).rev() {
            let v = segs[..k].join(".");
            // 1) 精确匹配
            if let Some(c) = self.active_views.get(&v) {
                return Some((k, c.clone()));
            }
            // 2) 前缀匹配：查找以 v + "." 开头的键，所有匹配键必须指向同一 canon
            let prefix = format!("{}.", v);
            let mut found_canon: Option<String> = None;
            for (view, canon) in &self.active_views {
                if view.starts_with(&prefix) {
                    match &found_canon {
                        None => found_canon = Some(canon.clone()),
                        Some(c) if c == canon => {} // 同一 canon，无歧义
                        Some(_) => return None,     // 不同 canon，有歧义，放弃
                    }
                }
            }
            if let Some(c) = found_canon {
                return Some((k, c));
            }
        }
        None
    }

    /// 登记一条导入视图（全路径 / `as` 别名 / 末段短名）。
    /// 同一模块里两个 `import` 抢同一个顶层名字时报 `E3040`：末段短名是编译器自动生成的，
    /// 静默覆盖会让 `http.ping()` 悄悄指到另一个模块，这种错查起来极费劲。
    fn insert_view(
        &mut self,
        owner: &str,
        view: &str,
        canon: &str,
        names: Option<&Vec<String>>,
        tok: &Tok,
        src: &str,
    ) -> bool {
        let key = format!("{}|{}", owner, view);
        if let Some(old) = self
            .mod_views
            .get(owner)
            .and_then(|m| m.get(view))
            .cloned()
        {
            if old != canon {
                let prev = self.view_src.get(&key).cloned().unwrap_or_default();
                self.err(
                    "E3040",
                    tok,
                    "文稿 9.2",
                    "`{0}` 这个名字已经被 `import {1}` 占用，`import {2}` 不能再使用；请写成 `import {3} as 别名` 加以区分",
                    &[&view, &prev, &src, &src],
                );
                return false;
            }
        }
        self.mod_views
            .entry(owner.to_string())
            .or_default()
            .insert(view.to_string(), canon.to_string());
        if let Some(ns) = names {
            self.mod_view_names
                .entry(owner.to_string())
                .or_default()
                .insert(view.to_string(), Some(ns.clone()));
        }
        self.view_src.entry(key).or_insert_with(|| src.to_string());
        true
    }

    /// 视图名 → 产生它的 import 原文（诊断用；短名视图显示全路径）。
    pub(crate) fn view_display(&self, view: &str) -> String {
        let owner = self.cur_mod_prefix.clone().unwrap_or_default();
        self.view_src
            .get(&format!("{}|{}", owner, view))
            .cloned()
            .unwrap_or_else(|| view.to_string())
    }

    /// 导出符号的白名单校验（具名导入 `import m.{a, b}` 只放行列出的名字）。
    fn export_allowed(&self, view: &str, export: &str) -> bool {
        match self.active_view_names.get(view) {
            Some(Some(names)) => names.iter().any(|n| n == export),
            _ => true,
        }
    }

    // ---------------------------------------------------------------- 工具

    pub fn err(
        &mut self,
        code: &str,
        tok: &Tok,
        rule: &str,
        zh: &str,
        args: &[&dyn std::fmt::Display],
    ) {
        // 诊断归属当前正在检查的模块文件（用户模块的错误行号对应模块文件本身）
        if self.probe {
            return;
        }
        let path = if self.cur_mod_path.is_empty() {
            self.path.clone()
        } else {
            self.cur_mod_path.clone()
        };
        let msg = crate::diag_msg::tr(self.d.lang, code, zh, args);
        self.d
            .error(code, msg, &path, tok.line, tok.col, tok.eline, tok.ecol, rule);
    }

    pub fn err_dummy(
        &mut self,
        code: &str,
        rule: &str,
        zh: &str,
        args: &[&dyn std::fmt::Display],
    ) {
        let t = dummy_tok();
        self.err(code, &t, rule, zh, args);
    }

    /// 警告（W 组）：只提示，不算错误、不影响退出码（文稿 0.4"能否降级为 linter 警告"）。
    pub fn warn(
        &mut self,
        code: &str,
        tok: &Tok,
        rule: &str,
        zh: &str,
        args: &[&dyn std::fmt::Display],
    ) {
        if self.probe {
            return;
        }
        let path = if self.cur_mod_path.is_empty() {
            self.path.clone()
        } else {
            self.cur_mod_path.clone()
        };
        let msg = crate::diag_msg::tr(self.d.lang, code, zh, args);
        self.d
            .warn(code, msg, &path, tok.line, tok.col, tok.eline, tok.ecol, rule);
    }

    /// 槽表键：`(实例号 << 32) | 节点 id`。非泛型世界实例号恒 0，键值与
    /// 旧版 `u32` 节点 id 一致，现有代码零成本。
    pub fn skey(&self, id: u32) -> u64 {
        ((self.cur_inst as u64) << 32) | id as u64
    }

    pub fn sl(&mut self, id: u32) -> &mut Slot {
        let k = self.skey(id);
        self.slots.entry(k).or_default()
    }

    /// 键控只读读取（`eval_const` 等不持有 cur_inst 写权限的场景用）
    pub fn slot(&self, id: &u32) -> Option<&Slot> {
        self.slots.get(&self.skey(*id))
    }

    pub fn ty_of(&self, id: u32) -> Option<Ty> {
        self.slots.get(&self.skey(id)).and_then(|s| s.ty.clone())
    }

    pub fn res_of(&self, id: u32) -> Option<Res> {
        self.slots.get(&self.skey(id)).and_then(|s| s.res.clone())
    }

    pub fn new_node_id(&mut self) -> u32 {
        self.next_node_id += 1;
        self.next_node_id
    }

    pub fn namer_name(&self, defid: DefId) -> String {
        match defid {
            DefId::Name(s) => s.to_string(),
            DefId::Id(i) => match self.typedefs.get(i as usize) {
                Some(d) => d.name.clone(),
                None => match self.inst_names.get(&i) {
                    Some(n) => n.clone(),
                    None => format!("type#{}", i),
                },
            },
        }
    }

    pub fn canon(&self, ty: &Ty) -> String {
        canonical(ty, Some(&|d| self.namer_name(d)))
    }

    pub fn ts(&self, ty: &Ty) -> String {
        ty_str(ty, Some(&|d| self.namer_name(d)))
    }

    fn new_typedef(&mut self, name: &str, kind: &'static str, tok: &Tok, is_abstract: bool, is_final: bool) -> u32 {
        let id = self.typedefs.len() as u32;
        self.typedef_mod.push(self.cur_mod_prefix.clone());
        self.typedefs.push(TypeDef {
            id,
            name: name.to_string(),
            kind,
            tok: tok.clone(),
            vis: "public".to_string(),
            generics: Vec::new(),
            is_abstract,
            is_final,
            fields: Vec::new(),
            methods: BTreeMap::new(),
            ctors: HashMap::new(),
            parent: None,
            impls: Vec::new(),
            extends: Vec::new(),
            variants: Vec::new(),
                variant_vals: Vec::new(),
                is_packed: false,
                alignment: None,
                is_union: false,
                bit_widths: Vec::new(),
                field_volatile: Vec::new(),
            field_const_params: Vec::new(),
            alias_target: None,
            alias_node: None,
            nested: BTreeMap::new(),
            expanding: false,
            is_data: false,
        });
        self.next_type_id += 1;
        id
    }

    pub fn is_subclass(&self, sub_id: u32, super_id: u32) -> bool {
        let mut cur = self.typedefs.get(sub_id as usize).and_then(|d| d.parent);
        while let Some(p) = cur {
            if p == super_id {
                return true;
            }
            cur = self.typedefs.get(p as usize).and_then(|d| d.parent);
        }
        false
    }

    pub fn implements(&self, class_id: u32, iface_id: u32) -> bool {
        let mut cur = Some(class_id);
        while let Some(c) = cur {
            if let Some(d) = self.typedefs.get(c as usize) {
                for &(iface_id_val, _) in &d.impls {
                    if iface_id_val == iface_id {
                        return true;
                    }
                    if let Some(id) = self.typedefs.get(iface_id_val as usize) {
                        if id.extends.iter().any(|&e| e == iface_id) {
                            return true;
                        }
                    }
                }
                cur = d.parent;
            } else {
                cur = None;
            }
        }
        false
    }

    /// 该类型的值能否直接进字符串插值——在 interp_supported 之外，
    /// class / struct（含可空形式）实现内建 `Printable`（`toString()`）即可
    /// （文稿 7.1 / 11.2，GAP #12 剩余部分的接入点）。
    pub fn implements_printable(&self, t: &Ty) -> bool {
        let cid = match &**t {
            TyS::Named(DefId::Id(i), _) => *i,
            TyS::Nullable(inner) => match &**inner {
                TyS::Named(DefId::Id(i), _) => *i,
                _ => return false,
            },
            _ => return false,
        };
        let pd = match self.types.get("Printable") {
            Some(&p) => p,
            None => return false,
        };
        let td = match self.typedefs.get(cid as usize) {
            Some(td) => td,
            None => return false,
        };
        // Printable 类型变量本身（接口引用，动态派发 to_string）
        if td.kind == "interface" && cid == pd {
            return true;
        }
        (td.kind == "class" || td.kind == "struct") && self.implements(cid, pd)
    }

    // ---------------------------------------------------------------- 收集

    /// 从声明的 attrs 中提取 `#[cfg(condition)]` 的条件原文；没有则返回 None。
    /// 支持 FuncDecl / ConstDecl / InterfaceDecl / EnumDecl / TypeAlias / ExternBlock。
    fn cfg_attr<'b>(&self, item: &'b ast::N<Item>) -> Option<&'b str> {
        match &item.k {
            ast::Item::FuncDecl { attrs, .. }
            | ast::Item::ConstDecl { attrs, .. }
            | ast::Item::InterfaceDecl { attrs, .. }
            | ast::Item::EnumDecl { attrs, .. }
            | ast::Item::TypeAlias { attrs, .. }
            | ast::Item::ExternBlock { attrs, .. } => {
                attrs.iter().find(|a| a.name == "cfg").map(|a| a.args[0].as_str())
            }
            _ => None,
        }
    }

    /// 判断 cfg 条件是否匹配当前编译目标。
    /// 支持：cfg(freestanding), cfg(target = "arm"), cfg(not(...))。
    /// 条件原文形如 `freestanding`、`target = "arm"`、`not(freestanding)`（parser 会保留空格）。
    fn cfg_matches(&self, cond: &str) -> bool {
        // 去掉所有空格，规范化条件字符串
        let cond: String = cond.chars().filter(|c| !c.is_whitespace()).collect();
        let cond = cond.as_str();
        if cond.is_empty() {
            return true;
        }
        // not(...)
        if let Some(inner) = cond.strip_prefix("not(").and_then(|s| s.strip_suffix(')')) {
            return !self.cfg_matches(inner);
        }
        // bare flag: freestanding
        if cond == "freestanding" {
            return self.freestanding;
        }
        // key="value"：当前仅支持 target
        if let Some((key, val)) = cond.split_once('=') {
            let key = key;
            let val = val.trim_matches('"');
            if key == "target" {
                return self.target.as_deref() == Some(val);
            }
        }
        false
    }

    /// 递归展开 `static if`：评估编译期条件，只保留选中分支的 items 到 out，
    /// 未选分支完全丢弃。嵌套的 `static if` 会被继续递归展开。
    fn flatten_static_if(&mut self, items: &[&'a ast::N<Item>], out: &mut Vec<&'a ast::N<Item>>) {
        for it in items {
            match &it.k {
                ast::Item::StaticIf { cond, then_items, else_items } => {
                    let take_true = match self.eval_const(cond) {
                        Some(crate::sema::ConstVal::Bool(b)) => b,
                        Some(_) => {
                            self.err(
                                "E4002",
                                &it.tok,
                                "文稿 5.1",
                                "`static if` 条件必须是编译期常量布尔值",
                                &[],
                            );
                            false
                        }
                        None => {
                            self.err(
                                "E3061",
                                &it.tok,
                                "文稿 5.1",
                                "`static if` 条件必须是编译期常量表达式",
                                &[],
                            );
                            false
                        }
                    };
                    let selected = if take_true { then_items } else { else_items };
                    // 将选中分支的 items 按引用收集，继续递归展开（处理嵌套 static if）
                    let selected_refs: Vec<&'a ast::N<Item>> = selected.iter().collect();
                    self.flatten_static_if(&selected_refs, out);
                }
                _ => out.push(it),
            }
        }
    }

    fn collect(&mut self) {
        // 模块处理顺序：extras（拓扑序，被导入者在前）→ 入口文件。
        // extras 的顶层符号以 `canon__name` 注册进共享表并记入导出表；
        // 入口文件符号保持裸名。
        let mut order: Vec<(Option<String>, &'a ast::Module, String)> = self
            .extras
            .iter()
            .map(|e| (Some(e.canon.clone()), e.module, e.file_path.clone()))
            .collect();
        order.push((None, self.mod_, self.path.clone()));

        for (prefix, m, fpath) in order {
            self.cur_mod_prefix = prefix.clone();
            self.cur_mod_path = fpath.clone();
            let canon = prefix.clone().unwrap_or_default();
            if let Some(p) = prefix.clone() {
                self.mod_paths.insert(p, fpath);
            }
            // 预处理：展开 static if（D 语言风格编译期条件编译），只保留选中分支的 items，
            // 未选分支完全跳过（不注册符号、不进入 decl_order，backend 也不会生成代码）。
            let item_refs: Vec<&'a ast::N<Item>> = m.items.iter().collect();
            let mut flat_items: Vec<&'a ast::N<Item>> = Vec::new();
            self.flatten_static_if(&item_refs, &mut flat_items);
            for item in flat_items {
                // 条件编译：#[cfg(...)] 条件不匹配则跳过该声明（不注册、不进入 decl_order，
                // 因此 backend 也不会为其生成 C 代码）。
                if let Some(cond) = self.cfg_attr(item) {
                    if !self.cfg_matches(cond) {
                        continue;
                    }
                }
                // A4 @volatile 只修饰变量声明：非 VarDecl 顶层项误用则诊断。
                //（VarDecl 分支内部另有参数校验，避免重复报同类错误）
                let top_attrs: &[crate::frontend::ast::Attr] = match &item.k {
                    Item::FuncDecl { attrs, .. }
                    | Item::ClassDecl { attrs, .. }
                    | Item::StructDecl { attrs, .. }
                    | Item::ConstDecl { attrs, .. }
                    | Item::InterfaceDecl { attrs, .. }
                    | Item::EnumDecl { attrs, .. }
                    | Item::TypeAlias { attrs, .. }
                    | Item::ExternBlock { attrs, .. } => attrs,
                    _ => &[],
                };
                if top_attrs.iter().any(|a| a.name == "volatile") {
                    self.err("E3060", &item.tok, "文稿 14",
                        "`@volatile` 只能修饰变量声明，不能用于函数或类型声明", &[]);
                }
                if top_attrs.iter().any(|a| a.name == "threadLocal") {
                    self.err("E3060", &item.tok, "文稿 14",
                        "`@threadLocal` 只能修饰变量声明，不能用于函数或类型声明", &[]);
                }
                match &item.k {
                    Item::Import { path, alias, names, c_header, c_bind } => {
                        // B5 C 头文件透传：不注册模块视图，直接记录（去重）供 C 层发射。
                        // 头名只允许 C 头文件常见字符，防止 #include 注入。
                        if let Some(h) = c_header {
                            if h.is_empty()
                                || !h.chars().all(|c| c.is_ascii_alphanumeric() || "._+-/".contains(c))
                            {
                                self.err("E3063", &item.tok, "B5",
                                    "`C.header` 头名 `{0}` 非法（只允许字母数字与 . _ + - /）", &[h]);
                            } else if !self.c_headers.contains(h) {
                                self.c_headers.push(h.clone());
                            }
                            continue;
                        }
                        // X-P1-4 C 自动绑定：收集 bound 头文件名，并解析头文件将其中的
                        // 函数注册为 ax `extern "C"` 外部函数，使 ax 代码可直接调用。
                        if let Some(h) = c_bind {
                            if h.is_empty()
                                || !h.chars().all(|c| c.is_ascii_alphanumeric() || "._+-/".contains(c))
                            {
                                self.err("E3063", &item.tok, "X-P1-4",
                                    "`C.bind` 头名 `{0}` 非法（只允许字母数字与 . _ + - /）", &[h]);
                            } else if !self.c_bind_headers.contains(h) {
                                self.c_bind_headers.push(h.clone());
                                // 解析头文件，注册 extern 函数
                                self.register_c_bind_functions(h, item);
                            }
                            continue;
                        }
                        let joined = path.join(".");
                        let view = alias.clone().unwrap_or_else(|| joined.clone());
                        // 标准库模块使用多段名（如 "std.string"），完整匹配 STDLIB_MODULES；
                        // 内建模块使用单段名（如 "sort", "log"），匹配 INTERNAL_BUILTINS。
                        let builtin = INTERNAL_BUILTINS.contains(&path[0].as_str());
                        let is_stdlib = STDLIB_MODULES.contains(&joined.as_str());
                        let target = if builtin {
                            // 单段内建模块（io/fmt/math 等），不从文件系统加载
                            "*builtin*".to_string()
                        } else {
                            // 标准库模块（std.string 等）与用户库一样，从 path_canon 查找 canon
                            match self.path_canon.get(&joined) {
                                Some(c) => c.clone(),
                                None => {
                                    // loader 没加载到：文件缺失或写法未注册
                                    let hint = if is_stdlib {
                                        "（标准库模块，应位于 axc/std/ 目录下）"
                                    } else {
                                        "（模块路径即目录结构：`import a.b` 对应入口文件同目录的 `a/b.ax`）"
                                    };
                                    self.err("E3027", &item.tok, "文稿 9.2", "找不到模块 `{0}`{1}", &[&joined, &hint]);
                                    continue;
                                }
                            }
                        };
                        // 全路径（或 `as` 别名）永远可用
                        let ok = self.insert_view(&canon, &view, &target, names.as_ref(), &item.tok, &joined);
                        // 末段短名：`import std.string` 之后 `string.compare()` 也能写（文稿 9.2）。
                        // `as` 给了就只留别名——别名是"我要的名字"，不再自动生成第二个。
                        // 对于标准库多段名（path.len() > 1），生成末段短名视图，与用户库一致。
                        if ok && !builtin && alias.is_none() && path.len() > 1 {
                            let short = path.last().unwrap().clone();
                            self.insert_view(&canon, &short, &target, names.as_ref(), &item.tok, &joined);
                        }
                    }
                    Item::FuncDecl { .. } => {
                        self.decl_order.push(item);
                        self.decl_mod.push(prefix.clone());
                        self.register_func(item);
                    }
                    Item::ClassDecl { .. }
                    | Item::StructDecl { .. }
                    | Item::InterfaceDecl { .. }
                    | Item::EnumDecl { .. }
                    | Item::TypeAlias { .. } => {
                        self.decl_order.push(item);
                        self.decl_mod.push(prefix.clone());
                        self.register_type(item);
                    }
                    Item::ConstDecl { .. } => {
                        self.decl_order.push(item);
                        self.decl_mod.push(prefix.clone());
                    }
                    Item::ExtensionDecl { .. } => {
                        self.decl_order.push(item);
                        self.decl_mod.push(prefix.clone());
                    }
                    // B2 顶层编译期断言：无符号注册，仅记录以便常量求值后统一检查
                    Item::StaticAssert { .. } => {
                        self.decl_order.push(item);
                        self.decl_mod.push(prefix.clone());
                    }
                    Item::VarDecl { vis: _, ty, names, inits, attrs } => {
                        self.decl_order.push(item);
                        self.decl_mod.push(prefix.clone());
                        // 解析类型（无显式类型时推断为 object，后续由 check_expr 细化）
                        let resolved_ty = match ty {
                            Some(t) => {
                                // 全局变量是值位置；报错后降级 object，
                                // 避免后续初始化检查与 codegen 级联。
                                let (rt, rejected) = self.resolve_value_type(t, &t.tok, "全局变量");
                                if rejected {
                                    t_object()
                                } else {
                                    rt
                                }
                            }
                            None => t_object(),
                        };
                        // @mmio(addr) 内存映射 IO（P1-4）：寄存器声明约束校验。
                        // E3055：类型必须是整数类型；E3056：必须且只能有 1 个整数地址实参；
                        // E3057：不能有初始化表达式（寄存器地址编译期确定，无存储空间）。
                        let is_mmio = attrs.iter().any(|a| a.name == "mmio");
                        if is_mmio {
                            let mmio_attr = attrs.iter().find(|a| a.name == "mmio").unwrap();
                            if !matches!(&*resolved_ty, TyS::Int(..)) {
                                self.err("E3055", &item.tok, "P1-4",
                                    "`@mmio` 变量必须是整数类型（寄存器宽度），`{0}` 不是整数类型",
                                    &[&self.ts(&resolved_ty)]);
                            }
                            if mmio_attr.args.len() != 1
                                || !parse_mmio_addr(&mmio_attr.args[0]).is_some()
                            {
                                self.err("E3056", &item.tok, "P1-4",
                                    "`@mmio` 需要 1 个整数地址实参（如 @mmio(0x40020000)）",
                                    &[]);
                            }
                            if !inits.is_empty() {
                                self.err("E3057", &item.tok, "P1-4",
                                    "`@mmio` 变量不能有初始化表达式（寄存器映射到固定地址，无静态存储）",
                                    &[]);
                            }
                        }
                        // A4 @volatile（变量属性）：不接受参数、不可与 @mmio 叠加
                        //（@mmio 已是 volatile 指针宏，叠加无意义）。
                        if let Some(va) = attrs.iter().find(|a| a.name == "volatile") {
                            if !va.args.is_empty() {
                                self.err("E3060", &item.tok, "文稿 14",
                                    "`@volatile` 不接受参数", &[]);
                            }
                            if is_mmio {
                                self.err("E3060", &item.tok, "文稿 14",
                                    "`@volatile` 不能与 `@mmio` 叠加（@mmio 本身即 volatile 寄存器）", &[]);
                            }
                        }
                        // A5 @threadLocal（变量属性）：不接受参数；不可与 @volatile/@mmio 叠加
                        //（存储类语义互斥：TLS 是独立存储期，volatile 是类型限定，二者叠加无意义）。
                        if let Some(ta) = attrs.iter().find(|a| a.name == "threadLocal") {
                            if !ta.args.is_empty() {
                                self.err("E3060", &item.tok, "文稿 14",
                                    "`@threadLocal` 不接受参数", &[]);
                            }
                            if attrs.iter().any(|a| a.name == "volatile") {
                                self.err("E3060", &item.tok, "文稿 14",
                                    "`@threadLocal` 不能与 `@volatile` 叠加", &[]);
                            }
                            if is_mmio {
                                self.err("E3060", &item.tok, "文稿 14",
                                    "`@threadLocal` 不能与 `@mmio` 叠加", &[]);
                            }
                        }
                        // 逐个注册每个全局变量
                        for (i, name) in names.iter().enumerate() {
                            let init_expr = inits.get(i);
                            let final_ty = if let Some(init_expr) = init_expr {
                                let checked = self.check_expr(init_expr, Some(&resolved_ty));
                                if resolved_ty == t_object() && !matches!(&*checked, TyS::Object | TyS::Null) {
                                    checked
                                } else {
                                    resolved_ty.clone()
                                }
                            } else {
                                resolved_ty.clone()
                            };
                            if self.globals.contains_key(name) {
                                self.err("E3001", &item.tok, "N-3", "全局变量 `{0}` 重复声明", &[name]);
                            } else {
                                let v = Rc::new(RefCell::new(VarInfo {
                                    name: name.clone(),
                                    ty: final_ty.clone(),
                                    is_const: false,
                                    state: VarState::Live,
                                    decl_line: item.tok.line,
                                    is_param: false,
                                    is_used: false,
                                    borrow: None,
                                    idx: 0,
                                    arena_region: None,
                                    auto_counter: false,
                                    known_len: None,
                                }));
                                self.globals.insert(name.clone(), v.clone());
                                self.sl(item.id).varinfo = Some(v);
                                self.sl(item.id).res = Some(Res::Global(name.clone()));
                            }
                        }
                    }
                    Item::ExternBlock { funcs, .. } => {
                        self.decl_order.push(item);
                        self.decl_mod.push(prefix.clone());
                        for f in funcs {
                            if let Item::FuncDecl { name, ret, params, .. } = &f.k {
                                self.register_extern_func(item, name, ret, params);
                            }
                        }
                    }
                    // 宏声明：调用点已在 parse_module 后的宏展开阶段替换为
                    // 展开后的表达式，sema 不感知宏（P1 宏系统）
                    Item::MacroDecl { .. } => {}
                    // macro_rules! 声明：同样在宏展开阶段处理，sema 不感知
                    Item::MacroRulesDecl { .. } => {}
                    Item::StaticIf { .. } => {} // 已在 flatten_static_if 中展开，此处不应遇到
                }
            }
        }
        self.cur_mod_prefix = None;
        self.cur_mod_path = String::new();
        self.active_views.clear();
    }

    fn declare_name(&mut self, name: &str, tok: &Tok, is_type: bool) -> bool {
        if is_reserved(name) {
            self.err("E3018", tok, "N-15", "`{0}` 是内建类型名，不能重新声明", &[&name]);
            return false;
        }
        // main 允许重名，由 check_main 统一报 E3025（多个 main 或缺少 main）
        if name == "main" {
            return true;
        }
        if self.types.contains_key(name) {
            self.err("E3018", tok, "N-14", "`{0}` 与已声明的类型名重名（类型名与函数名共用一个命名空间）", &[&name]);
            return false;
        }
        true
    }

    fn register_type(&mut self, item: &'a ast::N<Item>) {
        let (name, vis, generics, kind, is_abstract, is_final, attrs) = match &item.k {
            Item::ClassDecl { vis, name, generics, is_abstract, is_final, attrs, .. } => {
                (name, vis, generics, "class", *is_abstract, *is_final, Some(attrs.as_slice()))
            }
            Item::StructDecl { vis, name, generics, attrs, .. } => {
                (name, vis, generics, "struct", false, false, Some(attrs.as_slice()))
            }
            Item::InterfaceDecl { vis, name, generics, attrs, .. } => {
                (name, vis, generics, "interface", false, false, Some(attrs.as_slice()))
            }
            Item::EnumDecl { vis, name, attrs, .. } => {
                (name, vis, &Vec::new(), "enum", false, false, Some(attrs.as_slice()))
            }
            Item::TypeAlias { vis, name, generics, .. } => {
                (name, vis, generics, "alias", false, false, None)
            }
            _ => return,
        };
        let is_public = vis.is_none();
        let reg = self.reg_name(name);
        if !self.declare_name(&reg, &item.tok, true) {
            return;
        }
        let id = self.new_typedef(&reg, kind, &item.tok, is_abstract, is_final);
        let g: Vec<(String, Vec<String>)> = generics
            .iter()
            .map(|g| (g.name.clone(), g.constraints.clone()))
            .collect();
        {
            let d = &mut self.typedefs[id as usize];
            d.vis = vis.clone().unwrap_or_else(|| "public".to_string());
            d.generics = g;
            // @data：数据类，自动生成 equals/hashCode/toString
            if let Some(attrs) = attrs {
                if attrs.iter().any(|a| a.name == "data") {
                    d.is_data = true;
                }
            }
        }
        self.types.insert(reg.clone(), id);
        if let Some(canon) = self.export_canon() {
            self.mod_syms
                .entry(canon.clone())
                .or_default()
                .push((name.clone(), ExportSym::Type(id)));
            if is_public {
                self.module_exports
                    .entry(canon)
                    .or_default()
                    .insert(name.clone(), ExportSym::Type(id));
            }
        }
    }

    fn register_func(&mut self, item: &'a ast::N<Item>) {
        let (name, vis, generics, body, implicit, attrs, is_ref_return, is_async, is_export) =
            match &item.k {
                Item::FuncDecl {
                    vis,
                    name,
                    generics,
                    body,
                    implicit,
                    attrs,
                    is_ref_return,
                    is_async,
                    is_export,
                    ..
                } => (
                    name,
                    vis,
                    generics,
                    body,
                    *implicit,
                    attrs,
                    *is_ref_return,
                    *is_async,
                    *is_export,
                ),
                _ => return,
            };
        // 文稿 9.4：全工程只能有一个 int main——非入口文件声明 main 直接报错。
        // 隐式 main 是"顶层语句"包出来的，被 import 的模块里出现它要说清楚是"不能写语句"。
        // `main` 只能在入口文件声明。入口文件即使有 `package` 声明，cur_mod_path
        // 也等于 self.path；被 import 的模块 cur_mod_path 不等于 self.path。
        if self.cur_mod_prefix.is_some() && name == "main" && self.cur_mod_path != self.path {
            if implicit {
                self.err(
                    "E3024",
                    &item.tok,
                    "文稿 9.4",
                    "被 import 的文件不能有顶层语句（语句只能写在函数体内）；顶层代码只允许出现在程序入口文件",
                    &[],
                );
                return;
            }
            self.err("E3028", &item.tok, "文稿 9.4", "`main` 只能出现在程序入口文件（被导入的模块不能声明 main）", &[]);
        }
        let is_public = vis.is_none();
        let reg = self.reg_name(name);
        // 隐式 main 与显式 main 撞车：这是"两处入口"，不是"重名"，要说清楚。
        // 隐式 main 由 parser 追加在 items 末尾，所以显式 main 总在前面。
        if implicit && self.cur_mod_prefix.is_none() && self.func_by_name.contains_key(&reg) {
            self.err(
                "E3041",
                &item.tok,
                "文稿 9.4",
                "既有 `int main()` 又有顶层语句（顶层语句会自动包成 `main`）；二者只留一个——要么把语句搬进 `main`，要么删掉 `main`",
                &[],
            );
            return;
        }
        if !self.declare_name(&reg, &item.tok, false) {
            return;
        }
        // 从属性中读取 pure/nothrow 标记（@pure / @nothrow）
        let is_pure = attrs.iter().any(|a| a.name == "pure");
        let is_nothrow = attrs.iter().any(|a| a.name == "nothrow");
        let is_nogc = attrs.iter().any(|a| a.name == "nogc");
        let is_deprecated = attrs.iter().any(|a| a.name == "deprecated");
        // A3 函数属性：@inline/@noinline/@cold/@section("x")/@weak/@alias("x")
        let mut fn_attrs = crate::sema::FnAttrs::default();
        let mut has_fn_attr = false;
        for a in attrs.iter() {
            match a.name.as_str() {
                "inline" | "noinline" | "cold" | "weak" => {
                    if !a.args.is_empty() {
                        self.err(
                            "E3060",
                            &item.tok,
                            "文稿 14",
                            "`@{0}` 不接受参数",
                            &[&a.name],
                        );
                    }
                    has_fn_attr = true;
                    match a.name.as_str() {
                        "inline" => fn_attrs.inline = true,
                        "noinline" => fn_attrs.noinline = true,
                        "cold" => fn_attrs.cold = true,
                        "weak" => fn_attrs.weak = true,
                        _ => {}
                    }
                }
                "test" => {
                    if !a.args.is_empty() {
                        self.err(
                            "E3060",
                            &item.tok,
                            "文稿 14",
                            "`@test` 不接受参数",
                            &[],
                        );
                    }
                    has_fn_attr = true;
                    fn_attrs.test = true;
                }
                "simd" => {
                    if !a.args.is_empty() {
                        self.err(
                            "E3060",
                            &item.tok,
                            "B3",
                            "`@simd` 不接受参数",
                            &[],
                        );
                    }
                    has_fn_attr = true;
                    fn_attrs.simd = true;
                }
                "section" | "alias" => {
                    if a.args.len() != 1 {
                        self.err(
                            "E3060",
                            &item.tok,
                            "文稿 14",
                            "`@{0}` 需要恰好 1 个参数（字符串字面量，如 @{0}(\"name\")）",
                            &[&a.name],
                        );
                    } else {
                        has_fn_attr = true;
                        let v = a.args[0].clone();
                        if a.name == "section" {
                            fn_attrs.section = Some(v);
                        } else {
                            fn_attrs.alias = Some(v);
                        }
                    }
                }
                _ => {}
            }
        }
        let fn_attrs = if has_fn_attr {
            Some(fn_attrs)
        } else {
            None
        };
        // P0-9：@interrupt 中断服务程序——签名必须是 void(void)
        let is_interrupt = attrs.iter().any(|a| a.name == "interrupt");
        if is_interrupt {
            let (np, is_void_ret) = match &item.k {
                Item::FuncDecl { params, ret, .. } => (
                    params.len(),
                    matches!(&ret.k, crate::frontend::ast::Ty::Named { path, args } if args.is_empty() && path.len() == 1 && path[0] == "void"),
                ),
                _ => (0, false),
            };
            if np != 0 {
                self.err(
                    "E3054",
                    &item.tok,
                    "文稿 14",
                    "`@interrupt` 函数不能有参数（中断服务程序签名必须是 void(void)）",
                    &[],
                );
            }
            if !is_void_ret {
                self.err(
                    "E3054",
                    &item.tok,
                    "文稿 14",
                    "`@interrupt` 函数返回类型必须是 void（中断服务程序签名必须是 void(void)）",
                    &[],
                );
            }
        }
        // C2：@test 测试用例——签名必须是 void(void)（axc test runner 顺序调用）
        if fn_attrs.as_ref().is_some_and(|a| a.test) {
            let (np, is_void_ret) = match &item.k {
                Item::FuncDecl { params, ret, .. } => (
                    params.len(),
                    matches!(&ret.k, crate::frontend::ast::Ty::Named { path, args } if args.is_empty() && path.len() == 1 && path[0] == "void"),
                ),
                _ => (0, false),
            };
            if np != 0 {
                self.err(
                    "E3060",
                    &item.tok,
                    "文稿 14",
                    "`@test` 函数不能有参数（测试用例签名必须是 void(void)）",
                    &[],
                );
            }
            if !is_void_ret {
                self.err(
                    "E3060",
                    &item.tok,
                    "文稿 14",
                    "`@test` 函数返回类型必须是 void（测试用例签名必须是 void(void)）",
                    &[],
                );
            }
        }
        // P6-P1-T1：在 fn_attrs 被 move 进 FuncInfo 前，先保存 alias 用于 func_by_name 注册
        let oper_alias = fn_attrs.as_ref().and_then(|fa| fa.alias.clone());
        let f = FuncInfo {
            name: reg.clone(),
            tok: item.tok.clone(),
            module: self.cur_mod_prefix.clone().unwrap_or_default(),
            owner: None,
            params: Vec::new(),
            param_defaults: Vec::new(),
            ret: t_void(),
            generics: generics
                .iter()
                .map(|g| (g.name.clone(), g.constraints.clone()))
                .collect(),
            vis: vis.clone().unwrap_or_else(|| "public".to_string()),
            is_static: false,
            is_override: false,
            is_abstract: false,
            is_pure,
            is_nothrow,
            is_ref_return,
            is_nogc,
            is_deprecated,
            is_async: is_async,
            body: Some(body),
            ctor_init: None,
            implicit,
            gdepth: 0,
            mangle: None,
            is_extern: false,
            is_export,
            fn_attrs,
            is_extension: false,
            parent: None,
            nested: BTreeMap::new(),
            varargs: false,
            acc_transform: None,
            multi_rec_transform: None,
            mutual_rec_transform: None,
        };
        self.funcs.push(f);
        // P0-9：记录 @interrupt 函数下标（注册顺序 = 向量表槽位 16 起）
        if is_interrupt {
            self.interrupt_funcs.push(self.funcs.len() - 1);
        }
        self.func_by_name.entry(reg.clone()).or_default().push(self.funcs.len() - 1);
        // P6-P1-T1：@alias("operator<op>") 也注册到 func_by_name，供 try_binary_operator_overload 查找
        if let Some(alias_name) = oper_alias {
            let areg = self.reg_name(&alias_name);
            self.func_by_name.entry(areg).or_default().push(self.funcs.len() - 1);
        }
        if let Some(canon) = self.export_canon() {
            self.mod_syms
                .entry(canon.clone())
                .or_default()
                .push((name.clone(), ExportSym::Func(self.funcs.len() - 1)));
            if is_public {
                self.module_exports
                    .entry(canon)
                    .or_default()
                    .insert(name.clone(), ExportSym::Func(self.funcs.len() - 1));
            }
        }
    }

    /// 注册 `extern "C"` 外部函数：无函数体，body=None，不检查 main 限制。
    /// 返回类型与参数类型会被真正解析，以便后续调用点做类型检查与 C 代码生成。
    fn register_extern_func(&mut self, item: &'a ast::N<Item>, name: &str, ret: &ast::TPtr, params: &Vec<N<ast::Param>>) {
        let reg = name.to_string();
        // 避免重复注册：C.bind 自动绑定与显式 extern "C" 块可能声明同一函数，
        // C 层不支持重载，同名即跳过后续注册。
        if self.func_by_name.contains_key(&reg) {
            return;
        }
        if !self.declare_name(&reg, &item.tok, false) {
            return;
        }
        let ret_ty = self.resolve_type(ret);
        let mut param_tys: Vec<(String, Ty, Option<String>)> = Vec::new();
        let mut param_defaults: Vec<Option<EPtr>> = Vec::new();
        for p in params {
            let pt = self.resolve_param_type(&p.k.ty, &p.k.ty.tok, p.k.varargs);
            param_tys.push((p.k.name.clone(), pt, p.k.borrow.clone()));
            param_defaults.push(p.k.default.clone());
        }
        let f = FuncInfo {
            fn_attrs: None,
            name: reg.clone(),
            tok: item.tok.clone(),
            module: self.cur_mod_prefix.clone().unwrap_or_default(),
            owner: None,
            params: param_tys,
            param_defaults,
            ret: ret_ty,
            generics: Vec::new(),
            vis: "public".to_string(),
            is_static: false,
            is_override: false,
            is_abstract: false,
            is_pure: false,
            is_nothrow: false,
            is_ref_return: false,
            is_nogc: false,
            is_deprecated: false,
            is_async: false,
            body: None,
            ctor_init: None,
            implicit: false,
            gdepth: 0,
            mangle: None,
            is_extern: true,
            is_export: false,
            is_extension: false,
            parent: None,
            nested: BTreeMap::new(),
            varargs: false,
            acc_transform: None,
            multi_rec_transform: None,
            mutual_rec_transform: None,
        };
        self.funcs.push(f);
        self.func_by_name.entry(reg.clone()).or_default().push(self.funcs.len() - 1);
        if let Some(canon) = self.export_canon() {
            self.mod_syms
                .entry(canon.clone())
                .or_default()
                .push((name.to_string(), ExportSym::Func(self.funcs.len() - 1)));
            self.module_exports
                .entry(canon)
                .or_default()
                .insert(name.to_string(), ExportSym::Func(self.funcs.len() - 1));
        }
    }

    // ---------------------------------------------------------------- X-P1-4 C.bind 自动绑定

    /// 将 C 类型字符串转换为 ast::Ty（供 register_c_bind_functions 构造 FuncInfo 用）。
    /// 映射规则与 cheader::c_to_ax_type 保持一致，指针类型递归处理。
    fn c_type_to_ty(&self, ct: &str, tok: &Tok) -> ast::Ty {
        let t = ct.trim();
        // 指针类型：int*, char*, void *
        if let Some(inner) = t.strip_suffix('*') {
            let inner = inner.trim();
            let inner_ty = if inner.is_empty() {
                ast::Ty::Named { path: vec!["void".to_string()], args: vec![] }
            } else {
                self.c_type_to_ty(inner, tok)
            };
            return ast::Ty::Ptr { inner: Box::new(N { id: 0, tok: tok.clone(), k: inner_ty }) };
        }
        match t {
            "void" => ast::Ty::Named { path: vec!["void".to_string()], args: vec![] },
            "int" | "signed" | "signed int" | "unsigned" | "unsigned int" => {
                ast::Ty::Named { path: vec!["int".to_string()], args: vec![] }
            }
            "short" | "signed short" | "unsigned short"
            | "long" | "signed long" | "unsigned long" | "long long"
            | "int8_t" | "int16_t" | "int32_t" | "int64_t"
            | "uint8_t" | "uint16_t" | "uint32_t" | "uint64_t" => {
                ast::Ty::Named { path: vec!["int".to_string()], args: vec![] }
            }
            "float" => ast::Ty::Named { path: vec!["float".to_string()], args: vec![] },
            "double" => ast::Ty::Named { path: vec!["float".to_string()], args: vec![] },
            "size_t" | "ssize_t" => ast::Ty::Named { path: vec!["int".to_string()], args: vec![] },
            "char" | "signed char" | "unsigned char" => {
                ast::Ty::Named { path: vec!["int".to_string()], args: vec![] }
            }
            _ => ast::Ty::Named { path: vec![t.to_string()], args: vec![] },
        }
    }

    /// 将 C 类型字符串转换为 ast::TPtr（Box<N<ast::Ty>>）。
    fn c_type_to_tptr(&self, ct: &str, tok: &Tok) -> ast::TPtr {
        Box::new(N { id: 0, tok: tok.clone(), k: self.c_type_to_ty(ct, tok) })
    }

    /// 解析 C.bind 头文件，将其中的函数注册为 ax `extern "C"` 外部函数，
    /// 使后续 ax 代码可直接调用绑定的 C 函数并通过类型检查。
    fn register_c_bind_functions(&mut self, header_name: &str, item: &'a ast::N<Item>) {
        let header_path = match find_bound_header(header_name, &self.path) {
            Some(p) => p,
            None => {
                self.err(
                    "E3063",
                    &item.tok,
                    "X-P1-4",
                    &format!("无法找到 C.bind 头文件 `{}`", header_name),
                    &[],
                );
                return;
            }
        };
        let content = match std::fs::read_to_string(&header_path) {
            Ok(c) => c,
            Err(e) => {
                self.err(
                    "E3063",
                    &item.tok,
                    "X-P1-4",
                    &format!(
                        "无法读取 C.bind 头文件 `{}`：{}",
                        header_path.display(),
                        e
                    ),
                    &[],
                );
                return;
            }
        };
        let decl = cheader::parse_header(&content);

        for f in &decl.functions {
            let name = &f.name;
            // 避免重复注册（C 头不支持重载，同名即跳过）
            if self.func_by_name.contains_key(name) {
                continue;
            }
            let ret_ty = self.c_type_to_tptr(&f.ret, &item.tok);
            let mut params: Vec<N<ast::Param>> = Vec::new();
            for (idx, (ctype, pname)) in f.params.iter().enumerate() {
                let param_ty = self.c_type_to_tptr(ctype, &item.tok);
                let param_name = if pname.is_empty() {
                    format!("arg{}", idx)
                } else {
                    pname.clone()
                };
                params.push(N {
                    id: 0,
                    tok: item.tok.clone(),
                    k: ast::Param {
                        borrow: None,
                        ty: param_ty,
                        name: param_name,
                        varargs: false,
                        default: None,
                    },
                });
            }
            self.register_extern_func(item, name, &ret_ty, &params);
        }
    }

    // ---------------------------------------------------------------- 类型解析

    pub fn resolve_type(&mut self, ast: &ast::TPtr) -> Ty {
        let env = self.generic_env.clone();
        self.resolve_type_g(ast, &env)
    }

    fn resolve_type_g(&mut self, ast: &ast::TPtr, env: &HashMap<String, Ty>) -> Ty {
        match &ast.k {
            ast::Ty::Named { path, args } => {
                if path.len() == 1 {
                    let n = &path[0];
                    // 泛型环境：模板里是 Param 占位，实例里是具体类型——都按实参用
                    if let Some(t) = env.get(n) {
                        return t.clone();
                    }
                    if let Some(t) = builtin_scalar(n) {
                        return t;
                    }
                    match n.as_str() {
                        "map" => {
                            if args.len() != 2 {
                                self.err("E4035", &ast.tok, "G-1", "`map` 需要 2 个类型实参（键、值）", &[]);
                                return t_object();
                            }
                            let key = self.resolve_type_g(&args[0], env);
                            let val = self.resolve_type_g(&args[1], env);
                            let bad = matches!(
                                &*key,
                                TyS::Object
                                    | TyS::Float
                                    | TyS::Nullable(_)
                                    | TyS::Void
                                    | TyS::Array(..)
                                    | TyS::Tuple(_)
                                    | TyS::Func(..)
                                    | TyS::Range
                            );
                            if bad {
                                self.err("E4018", &ast.tok, "文稿 3.3", "map 键类型必须是 Hashable + Comparable（不能是 {0}）", &[&self.ts(&key)]);
                            }
                            return t_map(key, val);
                        }
                        "result" => {
                            if args.len() != 1 {
                                self.err("E4035", &ast.tok, "G-1", "`result` 需要 1 个类型实参", &[]);
                                return t_result(t_object());
                            }
                            return t_result(self.resolve_type_g(&args[0], env));
                        }
                        "ArenaRef" => {
                            if args.len() != 1 {
                                self.err("E4035", &ast.tok, "G-1", "`ArenaRef` 需要 1 个类型实参", &[]);
                                return Rc::new(TyS::ArenaRef(t_object()));
                            }
                            return Rc::new(TyS::ArenaRef(self.resolve_type_g(&args[0], env)));
                        }
                        "Handle" => {
                            if args.len() != 1 {
                                self.err("E4035", &ast.tok, "G-1", "`Handle` 需要 1 个类型实参", &[]);
                                return t_named(DefId::Name("Handle"), vec![t_object()]);
                            }
                            return t_named(DefId::Name("Handle"), vec![self.resolve_type_g(&args[0], env)]);
                        }
                        "func" => {
                            self.err("E2001", &ast.tok, "G-1", "`func` 类型请写成 `func(参数) 返回`", &[]);
                            return t_object();
                        }
                        "Self" => {
                            let cc = match self.cur_class {
                                None => {
                                    self.err("E4039", &ast.tok, "N-19", "`Self` 只能用在 class/struct/interface 体内", &[]);
                                    return t_object();
                                }
                                Some(c) => c,
                            };
                            let gs = self.typedefs[cc as usize].generics.clone();
                            return t_named(
                                DefId::Id(cc),
                                gs.iter()
                                    .map(|(g, _)| Rc::new(TyS::Param(g.clone())) as Ty)
                                    .collect(),
                            );
                        }
                        "Row" => return t_named(DefId::Name("Row"), Vec::new()),
                        "File" => return t_named(DefId::Name("File"), Vec::new()),
                        "error" => return t_error(),
                        "void" => return t_void(),
                        "range" => return t_range(),
                        "Arena" => return t_named(DefId::Name("Arena"), Vec::new()),
                        "Rounding" => return t_named(DefId::Name("Rounding"), Vec::new()),
                        "bytes" => return t_array(t_int_b(8, false), None),
                        "Mutex" => return t_named(DefId::Name("Mutex"), Vec::new()),
                        "RWMutex" => return t_named(DefId::Name("RWMutex"), Vec::new()),
                        "WaitGroup" => return t_named(DefId::Name("WaitGroup"), Vec::new()),
                        "Once" => return t_named(DefId::Name("Once"), Vec::new()),
                        "Semaphore" => return t_named(DefId::Name("Semaphore"), Vec::new()),
                        "Channel" => return t_named(DefId::Name("Channel"), Vec::new()),
                        "time" => return t_named(DefId::Name("time"), Vec::new()),
                        "thread" => return t_named(DefId::Name("thread"), Vec::new()),
                        "Socket" => return t_int_b(64, true),
                        "queue" => {
                            if args.len() != 1 {
                                self.err("E4035", &ast.tok, "G-1", "`queue` 需要 1 个类型实参（如 `queue<int>`）", &[]);
                                return t_object();
                            }
                            let elem = self.resolve_type_g(&args[0], env);
                            return t_named(DefId::Name("queue"), vec![elem]);
                        }
                        _ => {}
                    }
                    if let Some(id) = self.lookup_type_name(n, &ast.tok) {
                        let dkind = self.typedefs[id as usize].kind;
                        let is_alias = dkind == "alias";
                        // 递归保护：仅对类型别名启用。`type A = B; type B = A;` 这类
                        // 别名循环会在 expand_alias 递归调用 resolve_type_g 时触顶；
                        // class/struct/enum 的嵌套实参（如 Box<Box<int>>）不是别名循环，
                        // 不应被同一 typedef id 的重入阻塞，否则会误杀合法的嵌套泛型实例化。
                        if is_alias && !self.type_resolving.insert(id) {
                            self.err("E3003", &ast.tok, "N-22", "类型定义循环引用 `{0}`", &[&n]);
                            return t_object();
                        }
                        let args: Vec<Ty> =
                            args.iter().map(|a| self.resolve_type_g(a, env)).collect();
                        let (ngen, dname) = {
                            let d = &self.typedefs[id as usize];
                            (d.generics.len(), d.name.clone())
                        };
                        if args.len() != ngen {
                            self.err("E4035", &ast.tok, "G-1", "`{0}` 需要 {1} 个类型实参", &[&dname, &ngen]);
                        }
                        let result = if dkind == "alias" {
                            self.expand_alias(id, args)
                        } else if dkind == "enum" {
                            Rc::new(TyS::Enum(id))
                        } else if (dkind == "class" || dkind == "struct")
                            && ngen > 0
                            && args.len() == ngen
                            && !args.iter().any(|a| self.ty_contains_param(a))
                        {
                            let inst = self.materialize(id, &args, &ast.tok);
                            t_named(DefId::Id(inst), Vec::new())
                        } else {
                            t_named(DefId::Id(id), args)
                        };
                        if is_alias {
                            self.type_resolving.remove(&id);
                        }
                        return result;
                    }
                    if self.active_views.contains_key(n) {
                        self.err("E4035", &ast.tok, "N-20", "`{0}` 是模块，不是类型", &[&n]);
                        return t_object();
                    }
                    self.err("E3003", &ast.tok, "N-7", "未定义的类型 `{0}`", &[&n]);
                    return t_object();
                }
                // 多段：模块.Type 或 Outer.Inner
                // 模块路径可以多段（`shop.model.Product`），所以用最长视图匹配，
                // 剩下最后一段才是类型名——不能只看 `path.len() == 2`
                if path.len() >= 2 {
                    // 用户模块导出类型：`mod.Type` 或 `mod.Outer.Inner`（嵌套类型跨模块访问）
                    if let Some((k, canon)) = self.view_of(&path) {
                        if canon != "*builtin*" {
                            if k + 1 == path.len() {
                                // `mod.Type`：最后一段是类型名
                                let view = path[..k].join(".");
                                let export = &path[k];
                                if !self.export_allowed(&view, export) {
                                    let src = self.view_display(&view);
                                    self.err("E3030", &ast.tok, "文稿 9.2", "`{0}` 不在 `import {1}.{{...}}` 的具名导入清单里", &[&export, &src]);
                                    return t_object();
                                }
                                let sym = self
                                    .module_exports
                                    .get(&canon)
                                    .and_then(|m| m.get(export))
                                    .cloned();
                                let result = match sym {
                                    Some(ExportSym::Type(d)) => {
                                        let dkind = self.typedefs[d as usize].kind;
                                        let is_alias = dkind == "alias";
                                        // 同上：仅别名需递归保护，class/struct/enum 的嵌套
                                        // 实参重入不应误判为类型定义循环。
                                        if is_alias && !self.type_resolving.insert(d) {
                                            self.err("E3003", &ast.tok, "N-22", "类型定义循环引用 `{0}`", &[&export]);
                                            t_object()
                                        } else {
                                            let rargs: Vec<Ty> =
                                                args.iter().map(|a| self.resolve_type_g(a, env)).collect();
                                            let (ngen, dname) = {
                                                let d2 = &self.typedefs[d as usize];
                                                (d2.generics.len(), d2.name.clone())
                                            };
                                            if rargs.len() != ngen {
                                                self.err("E4035", &ast.tok, "G-1", "`{0}` 需要 {1} 个类型实参", &[&dname, &ngen]);
                                            }
                                            let result = if dkind == "alias" {
                                                self.expand_alias(d, rargs)
                                            } else if dkind == "enum" {
                                                Rc::new(TyS::Enum(d))
                                            } else if (dkind == "class" || dkind == "struct")
                                                && ngen > 0
                                                && rargs.len() == ngen
                                                && !rargs.iter().any(|a| self.ty_contains_param(a))
                                            {
                                                let inst = self.materialize(d, &rargs, &ast.tok);
                                                t_named(DefId::Id(inst), Vec::new())
                                            } else {
                                                self.named_of(d, rargs)
                                            };
                                            if is_alias {
                                                self.type_resolving.remove(&d);
                                            }
                                            result
                                        }
                                    }
                                    _ => {
                                        self.err("E3030", &ast.tok, "文稿 9.1", "模块 `{0}` 没有公开类型 `{1}`（文件内符号默认私有，导出需写 `public`）", &[&view, &export]);
                                        t_object()
                                    }
                                };
                                return result;
                            } else if k + 1 < path.len() {
                                // `mod.Outer.Inner`：模块类型 + 嵌套类型
                                let view = path[..k].join(".");
                                let export = &path[k];
                                if !self.export_allowed(&view, export) {
                                    let src = self.view_display(&view);
                                    self.err("E3030", &ast.tok, "文稿 9.2", "`{0}` 不在 `import {1}.{{...}}` 的具名导入清单里", &[&export, &src]);
                                    return t_object();
                                }
                                let sym = self
                                    .module_exports
                                    .get(&canon)
                                    .and_then(|m| m.get(export))
                                    .cloned();
                                let d = match sym {
                                    Some(ExportSym::Type(d)) => d,
                                    _ => {
                                        self.err("E3030", &ast.tok, "文稿 9.1", "模块 `{0}` 没有公开类型 `{1}`（文件内符号默认私有，导出需写 `public`）", &[&view, &export]);
                                        return t_object();
                                    }
                                };
                                // 沿 nested 表逐段查找嵌套类型
                                let mut cur = d;
                                for i in (k + 1)..path.len() {
                                    let inner = self.typedefs[cur as usize].nested.get(&path[i]).copied();
                                    match inner {
                                        Some(iid) => cur = iid,
                                        None => {
                                            self.err("E3003", &ast.tok, "N-7", "`{0}` 里没有类型 `{1}`", &[&path.join("."), &path[i]]);
                                            return t_object();
                                        }
                                    }
                                }
                                let rargs: Vec<Ty> =
                                    args.iter().map(|a| self.resolve_type_g(a, env)).collect();
                                let ngen = self.typedefs[cur as usize].generics.len();
                                let dname = self.typedefs[cur as usize].name.clone();
                                if rargs.len() != ngen {
                                    self.err("E4035", &ast.tok, "G-1", "`{0}` 需要 {1} 个类型实参", &[&dname, &ngen]);
                                }
                                return self.named_of(cur, rargs);
                            }
                        }
                    }
                    if let Some(oid) = self.lookup_type_name(&path[0], &ast.tok) {
                        let inner = self.typedefs[oid as usize].nested.get(&path[1]).copied();
                        return match inner {
                            Some(iid) => self.named_of(iid, Vec::new()),
                            None => {
                                self.err("E3003", &ast.tok, "N-7", "`{0}` 里没有类型 `{1}`", &[&path[0], &path[1]]);
                                t_object()
                            }
                        };
                    }
                }
                self.err("E3003", &ast.tok, "N-7", "未定义的类型 `{0}`", &[&path.join(".")]);
                t_object()
            }
            ast::Ty::ConstArg { value } => {
                if *value > i64::MAX as i128 || *value < i64::MIN as i128 {
                    self.err("E4035", &ast.tok, "B1", "const 泛型实参超出 int64 范围", &[]);
                    return Rc::new(TyS::ConstArg(0));
                }
                Rc::new(TyS::ConstArg(*value as i64))
            }
            ast::Ty::Array { elem, len } => {
                let elem = self.resolve_type_g(elem, env);
                let len = match len {
                    None => return t_array(elem, None),
                    Some(v) => v,
                };
                // 先尝试编译期常量折叠：const 泛型参数（如 N/R/C）已在 generic_env 中，
                // eval_const 可直接读出，无需走 check_expr（否则标识符会按变量查找
                // 并报 E3003 未定义）。仅在折叠失败时再走 check_expr（如 sizeof(T)
                // 需语义检查填充槽，供 eval_const 二次读取）。
                let v = match self.eval_const(&len) {
                    Some(ConstVal::Int(i)) => i,
                    _ => {
                        // B1 const 泛型参数作为数组长度：声明期 N 无具体值（存为 TyS::Param 占位），
                        // eval_const 找不到；若 len 是单段标识符且为 const 泛型参数名，
                        // 声明期返回 None 作为占位（materialize 单态化时再按 const 实参填充）。
                        if let ast::Expr::Path { segs, .. } = &len.k {
                            if segs.len() == 1 && self.const_param_names.contains(&segs[0]) {
                                self.last_array_const_param = Some(segs[0].clone());
                                return t_array(elem, None);
                            }
                        }
                        let _ = self.check_expr(&len, None);
                        match self.eval_const(&len) {
                            Some(ConstVal::Int(i)) => i,
                            _ => {
                                self.err("E4004", &len.tok, "S-1", "定长数组的长度必须是常量表达式", &[]);
                                return t_array(elem, Some(0));
                            }
                        }
                    }
                };
                if v <= 0 {
                    self.err("E4004", &len.tok, "S-1", "定长数组长度必须是正整数", &[]);
                    return t_array(elem, Some(1));
                }
                if v > (1i64 << 31) - 1 {
                    self.err("E4004", &len.tok, "S-1", "定长数组长度超出上限", &[]);
                    return t_array(elem, Some(1));
                }
                if let Some(size) = self.type_size(&elem) {
                    if size * v > 8 * 1024 * 1024 {
                        self.err("E4041", &ast.tok, "GAP-10", "定长数组过大（{0} × {1} 字节 > 8 MiB）", &[&v, &size]);
                    }
                }
                t_array(elem, Some(v))
            }
            ast::Ty::Nullable { inner } => {
                let inner = self.resolve_type_g(inner, env);
                if matches!(&*inner, TyS::Void) {
                    self.err("E2001", &ast.tok, "G-1", "`void?` 不合法", &[]);
                    return t_object();
                }
                t_nullable(inner)
            }
            ast::Ty::Func { params, ret } => {
                let ps: Vec<Ty> = params.iter().map(|p| self.resolve_type_g(p, env)).collect();
                let r = self.resolve_type_g(ret, env);
                t_fn(ps, r)
            }
            ast::Ty::Tuple { elems } => Rc::new(TyS::Tuple(
                elems.iter().map(|e| self.resolve_type_g(e, env)).collect(),
            )),
            ast::Ty::Ptr { inner } => {
                let inner = self.resolve_type_g(inner, env);
                t_ptr(inner)
            }
            ast::Ty::Autodrop { inner } => {
                let inner = self.resolve_type_g(inner, env);
                t_autodrop(inner)
            }
            ast::Ty::Slice { elem } => {
                let elem = self.resolve_type_g(elem, env);
                t_slice(elem)
            }
            ast::Ty::Vector { elem, lanes } => {
                let elem = self.resolve_type_g(elem, env);
                t_vector(elem, *lanes)
            }
            ast::Ty::Future { inner } => {
                let inner = self.resolve_type_g(inner, env);
                t_future(inner)
            }
            ast::Ty::Map { k, v } => {
                let key = self.resolve_type_g(k, env);
                let val = self.resolve_type_g(v, env);
                t_map(key, val)
            }
            ast::Ty::Union { members } => {
                let ms: Vec<Ty> = members.iter().map(|m| self.resolve_type_g(m, env)).collect();
                t_union(ms)
            }
        }
    }

    pub fn named_of(&self, d: u32, args: Vec<Ty>) -> Ty {
        match self.typedefs.get(d as usize).map(|d| d.kind) {
            Some("enum") => Rc::new(TyS::Enum(d)),
            Some("alias") => match self.typedefs[d as usize].alias_target.clone() {
                Some(t) => t,
                None => t_object(),
            },
            _ => t_named(DefId::Id(d), args),
        }
    }

    fn expand_alias(&mut self, d: u32, args: Vec<Ty>) -> Ty {
        if self.typedefs[d as usize].expanding {
            let (name, tok) = {
                let td = &self.typedefs[d as usize];
                (td.name.clone(), td.tok.clone())
            };
            self.err("E3003", &tok, "N-21", "类型别名循环引用 `{0}`", &[&name]);
            return t_object();
        }
        self.typedefs[d as usize].expanding = true;
        let mut env = self.generic_env.clone();
        let gs = self.typedefs[d as usize].generics.clone();
        for (i, (gname, _)) in gs.iter().enumerate() {
            if let Some(a) = args.get(i) {
                env.insert(gname.clone(), a.clone());
            }
        }
        let target = self.typedefs[d as usize].alias_node.clone();
        let saved_env = self.generic_env.clone();
        self.generic_env = env.clone();
        let ty = match target {
            Some(t) => self.resolve_type_g(&t, &env),
            None => t_object(),
        };
        self.generic_env = saved_env;
        self.typedefs[d as usize].expanding = false;
        self.typedefs[d as usize].alias_target = Some(ty.clone());
        ty
    }

    pub fn type_size(&self, ty: &Ty) -> Option<i64> {
        match &**ty {
            TyS::Bool => Some(1),
            TyS::Int(bits, _) => Some(std::cmp::max(1, *bits as i64 / 8)),
            TyS::Float | TyS::Object => Some(8),
            TyS::Str => Some(16),
            TyS::Decimal => Some(32),
            TyS::Array(elem, len) => match len {
                None => Some(24),
                Some(n) => {
                    let es = self.type_size(elem)?;
                    Some(es * n)
                }
            },
            TyS::Slice(_) => Some(24),
            TyS::Map(..) => Some(48),
            _ => None,
        }
    }

    pub fn contains_class(&self, ty: &Ty) -> bool {
        match &**ty {
            TyS::Named(DefId::Id(id), _) => {
                self.typedefs
                    .get(*id as usize)
                    .map_or(false, |d| d.kind == "class")
            }
            // ArenaRef 是指向区域对象的指针：struct 值复制会共享它，
            // struct 又可能活得比区域久 → 与 class 引用同等禁止（T-29）
            TyS::ArenaRef(_) => true,
            TyS::Array(e, _) => self.contains_class(e),
            TyS::Slice(e) => self.contains_class(e),
            TyS::Map(k, v) => self.contains_class(k) || self.contains_class(v),
            TyS::Tuple(elems) => elems.iter().any(|x| self.contains_class(x)),
            TyS::Nullable(inner) => self.contains_class(inner),
            _ => false,
        }
    }

    // ---------------------------------------------------------------- 声明解析

    fn resolve_decls(&mut self) {
        let items: Vec<&'a ast::N<Item>> = self.decl_order.clone();
        let mods = self.decl_mod.clone();
        // P6-P1-T1：同名函数重载，resolve_decls 需按注册顺序将每个 FuncDecl item
        // 对应到 func_by_name vec 中的对应 fid（避免同名不同签名互相覆盖 params/ret）。
        let mut func_decl_idx: HashMap<String, usize> = HashMap::new();
        for (item, modc) in items.into_iter().zip(mods.iter()) {
            self.set_active_module(modc);
            match &item.k {
                Item::FuncDecl { name, .. } => {
                    let reg = self.reg_name(name);
                    let count = func_decl_idx.entry(reg.clone()).or_insert(0);
                    let fids = self.func_by_name.get(&reg).cloned().unwrap_or_default();
                    if *count < fids.len() {
                        let f = fids[*count];
                        *count += 1;
                        self.resolve_func_sig(Some(f), item);
                    }
                }
                Item::ClassDecl { name, .. }
                | Item::StructDecl { name, .. }
                | Item::InterfaceDecl { name, .. }
                | Item::EnumDecl { name, .. }
                | Item::TypeAlias { name, .. } => {
                    let reg = self.reg_name(name);
                    if let Some(&id) = self.types.get(&reg) {
                        self.resolve_typedef(id, item);
                    }
                }
                Item::ConstDecl { .. } => self.resolve_const_decl(item),
                Item::ExtensionDecl { target_ty, methods, .. } => {
                    self.resolve_extension_decl(target_ty, methods, item);
                }
                Item::StaticAssert { .. } => {}
                Item::StaticIf { .. } => {} // 已在 collect 的 flatten_static_if 中展开，此处无需处理
                Item::VarDecl { .. } => {}
                Item::Import { .. } => {}
                Item::ExternBlock { funcs, .. } => {
                        // P6-P1-T1：同名 extern 函数重载，按注册顺序对应 fid
                        let mut ext_idx: HashMap<String, usize> = HashMap::new();
                        for fn_item in funcs {
                            if let Item::FuncDecl { name, .. } = &fn_item.k {
                                let reg = self.reg_name(name);
                                let count = ext_idx.entry(reg.clone()).or_insert(0);
                                let fids = self.func_by_name.get(&reg).cloned().unwrap_or_default();
                                if *count < fids.len() {
                                    let fid = fids[*count];
                                    *count += 1;
                                    self.resolve_func_sig(Some(fid), fn_item);
                                }
                            }
                        }
                    }
                Item::MacroDecl { .. } => {}
                // macro_rules! 声明：在宏展开阶段处理，sema 不感知
                Item::MacroRulesDecl { .. } => {}
            }
        }
        self.set_active_module(&None);
    }

    fn resolve_func_sig(&mut self, f: Option<usize>, item: &'a ast::N<Item>) {
        let f = match f {
            Some(f) => f,
            None => return,
        };
        let (params, ret, generics, is_async) = match &item.k {
            Item::FuncDecl { params, ret, generics, is_async, .. } => (params, ret, generics, *is_async),
            _ => return,
        };
        let old = self.generic_env.clone();
        self.generic_env = generics
            .iter()
            .map(|g| (g.name.clone(), Rc::new(TyS::Param(g.name.clone())) as Ty))
            .collect();
        let mut ps = Vec::new();
        let mut defaults: Vec<Option<EPtr>> = Vec::new();
        let mut varargs = false;
        for p in params {
            let ty = self.resolve_param_type(&p.k.ty, &p.k.ty.tok, p.k.varargs);
            ps.push((p.k.name.clone(), ty, p.k.borrow.clone()));
            defaults.push(p.k.default.clone());
            if p.k.varargs {
                varargs = true;
            }
        }
        // 可变参数占位符（void 类型）仅用于标记 varargs，不进入 C 形参列表；
        // C 层通过 `...` 后缀表达，调用时超出固定参数的实参直接透传。
        if varargs {
            ps.pop();
            defaults.pop();
        }
        self.funcs[f].params = ps;
        self.funcs[f].param_defaults = defaults;
        self.funcs[f].varargs = varargs;
        let ret_ty = self.resolve_type(ret);
        self.funcs[f].ret = if is_async { t_future(ret_ty) } else { ret_ty };
        // 声明期校验：约束必须是 interface 名（GX-07）
        // 裸名约束需经 lookup_type_name 解析，才能识别跨模块导入的接口（#9）
        for gp in generics {
            for c in &gp.constraints {
                if matches!(c.as_str(), "Comparable" | "Hashable" | "Printable") {
                    continue;
                }
                let d = self.lookup_type_name(c, &item.tok);
                match d {
                    None => {
                        self.err("E4036", &item.tok, "T-31", "约束 `{0}` 必须是 interface", &[&c]);
                    }
                    Some(did) => {
                        if self.typedefs[did as usize].kind != "interface" {
                            self.err("E4036", &item.tok, "T-31", "约束 `{0}` 必须是 interface", &[&c]);
                        }
                    }
                }
            }
        }
        self.generic_env = old;
    }

    fn resolve_typedef(&mut self, d: u32, item: &'a ast::N<Item>) {
        // TypeAlias：声明期校验 target 可解析（泛型别名带自身参数环境，
        // `type Table<T> = map<string, T>` 合法——GX-05；真正展开在使用处
        // expand_alias）
        if let Item::TypeAlias { target, generics, .. } = &item.k {
            self.typedefs[d as usize].alias_node = Some(target.clone());
            // B1：含 const 泛型参数的别名（如 `type Buffer<T, const N> = T[N]`）
            // 在声明期 N 无具体值，target 的定长数组长度不可折叠——跳过此处
            // 校验，真正展开在使用处 expand_alias 完成。
            if generics.iter().any(|g| g.is_const) {
                return;
            }
            let old = self.generic_env.clone();
            self.generic_env = generics
                .iter()
                .map(|g| (g.name.clone(), Rc::new(TyS::Param(g.name.clone())) as Ty))
                .collect();
            let _ = self.resolve_type(target);
            self.generic_env = old;
            return;
        }
        let kind = self.typedefs[d as usize].kind;
        let generics: Vec<ast::TypeParam> = match &item.k {
            Item::ClassDecl { generics, .. } | Item::StructDecl { generics, .. } | Item::InterfaceDecl { generics, .. } => generics.clone(),
            _ => Vec::new(),
        };
        self.generic_env = generics
            .iter()
            .map(|g| (g.name.clone(), Rc::new(TyS::Param(g.name.clone())) as Ty))
            .collect();
        // B1 const 泛型参数名集：声明期解析字段 `T[N]` 时，N 作为数组长度
        // 标识符可被识别（无具体值，允许占位，materialize 再填充）。
        self.const_param_names = generics
            .iter()
            .filter(|g| g.is_const)
            .map(|g| g.name.clone())
            .collect();
        // 类型参数约束校验：约束必须是 interface（#9 跨模块泛型约束）
        for gp in &generics {
            for c in &gp.constraints {
                if matches!(c.as_str(), "Comparable" | "Hashable" | "Printable") {
                    continue;
                }
                let did = self.lookup_type_name(c, &item.tok);
                match did {
                    None => {
                        self.err("E4036", &item.tok, "T-31", "约束 `{0}` 必须是 interface", &[&c]);
                    }
                    Some(did) => {
                        if self.typedefs[did as usize].kind != "interface" {
                            self.err("E4036", &item.tok, "T-31", "约束 `{0}` 必须是 interface", &[&c]);
                        }
                    }
                }
            }
        }
        self.cur_class = Some(d);
        if kind == "class" {
            if let Item::ClassDecl { impls, .. } = &item.k {
                // 方案 A：`:` 后所有超类型统一在 impls 中，由 sema 层按 kind 分拣：
                // class 类型 → parent（最多一个）；interface 类型 → impls。
                let mut class_parent: Option<u32> = None;
                for st in impls {
                    let it = self.resolve_type(st);
                    match &*it {
                        TyS::Named(DefId::Id(id), args) => {
                            match self.typedefs.get(*id as usize) {
                                Some(td) => match td.kind {
                                    "class" => {
                                        if class_parent.is_some() {
                                            self.err(
                                                "E3020",
                                                &st.tok,
                                                "文稿 6.2",
                                                "一个类只能继承一个父类",
                                                &[],
                                            );
                                        } else if td.is_final {
                                            let parent_name = td.name.clone();
                                            self.err(
                                                "E3046",
                                                &st.tok,
                                                "文稿 6.2",
                                                "不能继承 final 类 `{0}`",
                                                &[&parent_name],
                                            );
                                        } else {
                                            class_parent = Some(*id);
                                        }
                                    }
                                    "interface" => {
                                        self.typedefs[d as usize]
                                            .impls
                                            .push((*id, args.clone()));
                                    }
                                    _ => {
                                        self.err(
                                            "E3020",
                                            &st.tok,
                                            "文稿 6.2",
                                            "`:` 后面必须是 class 或 interface",
                                            &[],
                                        );
                                    }
                                },
                                None => {
                                    self.err(
                                        "E3020",
                                        &st.tok,
                                        "文稿 6.2",
                                        "无法解析类型",
                                        &[],
                                    );
                                }
                            }
                        }
                        _ => {
                            self.err(
                                "E3020",
                                &st.tok,
                                "文稿 6.2",
                                "无法解析类型",
                                &[],
                            );
                        }
                    }
                }
                self.typedefs[d as usize].parent = class_parent;
            }
        }
        if kind == "interface" {
            if let Item::InterfaceDecl { extends, .. } = &item.k {
                for ext in extends {
                    let it = self.resolve_type(ext);
                    let idd = match &*it {
                        TyS::Named(DefId::Id(id), _) => match self.typedefs.get(*id as usize) {
                            Some(idd) if idd.kind == "interface" => Some(idd.id),
                            _ => None,
                        },
                        _ => None,
                    };
                    match idd {
                        Some(idd) => self.typedefs[d as usize].extends.push(idd),
                        None => self.err("E3019", &ext.tok, "文稿 6.3", "interface 只能 extend interface", &[]),
                    }
                }
            }
        }
        if kind == "enum" {
            if let Item::EnumDecl { variants, variant_vals, .. } = &item.k {
                let mut sorted = variants.clone();
                sorted.sort();
                sorted.dedup();
                if sorted.len() != variants.len() {
                    self.err("E3044", &item.tok, "文稿 6.4", "enum 成员名重复", &[]);
                }
                // 判别值：显式值优先，否则前值 + 1（首个为 0）；i64 溢出用饱和运算兜底
                let mut vals: Vec<i64> = Vec::with_capacity(variants.len());
                let mut prev: i64 = 0;
                for (i, v) in variant_vals.iter().enumerate() {
                    let val = match v {
                        Some(x) => {
                            if *x > i64::MAX as i128 || *x < i64::MIN as i128 {
                                self.err(
                                    "E3050",
                                    &item.tok,
                                    "文稿 6.4",
                                    "enum 判别值超出 int64 范围",
                                    &[],
                                );
                                0
                            } else {
                                *x as i64
                            }
                        }
                        None => {
                            if i == 0 {
                                0
                            } else {
                                prev.saturating_add(1)
                            }
                        }
                    };
                    prev = val;
                    vals.push(val);
                }
                self.typedefs[d as usize].variants = variants.clone();
                self.typedefs[d as usize].variant_vals = vals;
            }
        }
        if kind == "class" || kind == "struct" {
            // P0-5：@packed / @align 布局控制（仅 struct；class 有 box 头部，禁用）
            let attrs: &[ast::Attr] = match &item.k {
                Item::ClassDecl { attrs, .. } | Item::StructDecl { attrs, .. } => attrs,
                _ => &[],
            };
            let packed = attrs.iter().find(|a| a.name == "packed").is_some();
            let align = attrs
                .iter()
                .find(|a| a.name == "align")
                .and_then(|a| a.args.first())
                .and_then(|s| s.parse::<u32>().ok());
            if kind == "class" && (packed || align.is_some()) {
                self.err(
                    "E3029",
                    &item.tok,
                    "文稿 6.5",
                    "@packed/@align 仅 struct 支持（class 有运行时头部，不能改布局）",
                    &[],
                );
            }
            if let Some(al) = align {
                if !al.is_power_of_two() {
                    self.err(
                        "E3046",
                        &item.tok,
                        "文稿 6.5",
                        "@align 参数必须是 2 的幂（1、2、4、8、16…）",
                        &[],
                    );
                    // 无效对齐回退为 None，避免生成非法 C
                    self.typedefs[d as usize].alignment = None;
                } else {
                    self.typedefs[d as usize].alignment = Some(al);
                }
            } else {
                self.typedefs[d as usize].alignment = None;
            }
            self.typedefs[d as usize].is_packed = packed && kind == "struct";
            // P0-7：union 声明（Item::StructDecl is_union=true）
            self.typedefs[d as usize].is_union = matches!(&item.k, Item::StructDecl { is_union: true, .. });
            if let Item::ClassDecl { members, .. } | Item::StructDecl { members, .. } = &item.k {
                let mut idx = 0u32;
                for m in members {
                    match &m.k {
                        ast::Member::Field { vis, ty, name, bit_width, volatile } => {
                            // 字段是值位置：void（含 void[] / Box<void>）在 C 层无表示
                            let (ft, _) = self.resolve_value_type(ty, &m.tok, "字段");
                            // P0-8：位域校验——class 字段禁止；宽度 ≥ 1；仅整数类型
                            if let Some(w) = bit_width {
                                if kind == "class" {
                                    self.err("E3051", &m.tok, "文稿 6.5", "class 字段不能声明位域（class 有运行时头部）；位域仅 struct/union 支持", &[]);
                                }
                                if *w == 0 {
                                    self.err("E3052", &m.tok, "文稿 6.5", "位域宽度必须 ≥ 1，得到 {0}", &[&w.to_string()]);
                                }
                                if !is_int(&ft) {
                                    self.err("E3053", &m.tok, "文稿 6.5", "位域字段必须是整数类型，`{0}` 是 {1}", &[&name, &self.ts(&ft)]);
                                }
                            }
                            let dup = self.typedefs[d as usize]
                                .fields
                                .iter()
                                .any(|(fn_, _, _, _)| fn_ == name);
                            if dup {
                                self.err("E3004", &m.tok, "N-4", "字段 `{0}` 重复声明", &[&name]);
                            }
                            let cp = self.last_array_const_param.take();
                            self.typedefs[d as usize].fields.push((
                                name.clone(),
                                ft.clone(),
                                vis.clone(),
                                idx,
                            ));
                            self.typedefs[d as usize].field_const_params.push(cp);
                            self.typedefs[d as usize].bit_widths.push(*bit_width);
                            self.typedefs[d as usize].field_volatile.push(*volatile);
                            self.sl(m.id).field_idx = idx;
                            idx += 1;
                            if kind == "struct" && self.contains_class(&ft) {
                                self.err("E3023", &m.tok, "T-29", "struct 字段不能含 class 引用（包括容器元素）：`{0}` 是 {1}", &[&name, &self.ts(&ft)]);
                            }
                        }
                        ast::Member::Method {
                            vis,
                            is_static,
                            is_override,
                            is_abstract,
                            ret,
                            name,
                            targs,
                            params,
                            body,
                        } => {
                            let f = FuncInfo {
            fn_attrs: None,
                                name: name.clone(),
                                tok: m.tok.clone(),
                                module: self.cur_mod_prefix.clone().unwrap_or_default(),
                                owner: Some(d),
                                params: Vec::new(),
                                param_defaults: Vec::new(),
                                ret: t_void(),
                                // P2 泛型方法：方法级类型形参进 generics，
                                // 调用点物化到方法实例（check_method_call）
                                generics: targs
                                    .iter()
                                    .map(|tp| (tp.name.clone(), tp.constraints.clone()))
                                    .collect(),
                                vis: vis.clone().unwrap_or_else(|| "public".to_string()),
                                is_static: *is_static,
                                is_override: *is_override,
                                is_abstract: *is_abstract,
                                is_pure: false,
                                is_nothrow: false,
                                is_ref_return: false,
                                is_nogc: false,
                                is_deprecated: false,
                                is_async: false,
                                implicit: false,
                                gdepth: 0,
                                mangle: None,
                                is_extern: false,
                                is_export: false,
                                is_extension: false,
                                parent: Some(d as usize),
                                nested: BTreeMap::new(),
                                varargs: false,
                                acc_transform: None,
                                multi_rec_transform: None,
                                mutual_rec_transform: None,
                                body: Some(body),
                                ctor_init: None,
                            };
                            self.funcs.push(f);
                            let fid = self.funcs.len() - 1;
                            let mut ps = Vec::new();
                            let mut defaults: Vec<Option<EPtr>> = Vec::new();
                            // 方法级类型形参进 generic_env（类形参已在环境里，
                            // P2 泛型方法在类环境上叠加方法形参），签名期
                            // `T`/`U` 解析为 Param 占位
                            let saved_env = self.generic_env.clone();
                            for tp in targs {
                                self.generic_env.insert(
                                    tp.name.clone(),
                                    Rc::new(TyS::Param(tp.name.clone())) as Ty,
                                );
                            }
                            for p in params {
                                let ty = self.resolve_param_type(&p.k.ty, &p.k.ty.tok, p.k.varargs);
                                ps.push((p.k.name.clone(), ty, p.k.borrow.clone()));
                                defaults.push(p.k.default.clone());
                            }
                            self.funcs[fid].params = ps;
                            self.funcs[fid].param_defaults = defaults;
                            self.funcs[fid].ret = self.resolve_type(ret);
                            self.generic_env = saved_env;
                            // 方法级约束校验（同 resolve_func_sig：约束必须是 interface）
                            for tp in targs {
                                for c in &tp.constraints {
                                    if matches!(c.as_str(), "Comparable" | "Hashable" | "Printable") {
                                        continue;
                                    }
                                    let cd = self.lookup_type_name(c, &m.tok);
                                    match cd {
                                        None => {
                                            self.err("E4036", &m.tok, "T-31", "约束 `{0}` 必须是 interface", &[&c]);
                                        }
                                        Some(did) => {
                                            if self.typedefs[did as usize].kind != "interface" {
                                                self.err("E4036", &m.tok, "T-31", "约束 `{0}` 必须是 interface", &[&c]);
                                            }
                                        }
                                    }
                                }
                            }
                            let dup = self.typedefs[d as usize].methods.contains_key(name);
                            if dup {
                                self.err("E3004", &m.tok, "N-4", "方法 `{0}` 重复声明", &[&name]);
                            }
                            self.typedefs[d as usize].methods.insert(name.clone(), fid);
                        }
                        ast::Member::Ctor { name, params, init, body } => {
                            if self.typedefs[d as usize].ctors.contains_key(name.as_str()) {
                                self.err("E3010", &m.tok, "文稿 6.1", "构造函数名 `{0}` 重复", &[&name]);
                            }
                            let f = FuncInfo {
            fn_attrs: None,
                                name: name.clone(),
                                tok: m.tok.clone(),
                                module: self.cur_mod_prefix.clone().unwrap_or_default(),
                                owner: Some(d),
                                params: Vec::new(),
                                param_defaults: Vec::new(),
                                ret: t_void(),
                                generics: Vec::new(),
                                vis: "public".to_string(),
                                is_static: false,
                                is_override: false,
                                is_abstract: false,
                                is_pure: false,
                                is_nothrow: false,
                                is_ref_return: false,
                                is_nogc: false,
                                is_deprecated: false,
                                is_async: false,
                                implicit: false,
                                gdepth: 0,
                                mangle: None,
                                is_extern: false,
                                is_export: false,
                                is_extension: false,
                                parent: Some(d as usize),
                                nested: BTreeMap::new(),
                                varargs: false,
                                acc_transform: None,
                                multi_rec_transform: None,
                                mutual_rec_transform: None,
                                body: Some(body),
                                ctor_init: init.as_ref(),
                            };
                            self.funcs.push(f);
                            let fid = self.funcs.len() - 1;
                            let mut ps = Vec::new();
                            let mut defaults: Vec<Option<EPtr>> = Vec::new();
                            for p in params {
                                let ty = self.resolve_param_type(&p.k.ty, &p.k.ty.tok, p.k.varargs);
                                ps.push((p.k.name.clone(), ty, p.k.borrow.clone()));
                                defaults.push(p.k.default.clone());
                            }
                            self.funcs[fid].params = ps;
                            self.funcs[fid].param_defaults = defaults;
                            // 验证 C++ 风格初始化列表 `: Base(args)`：在父类构造调用前做类型与签名校验
                            if let Some((base, args)) = &init {
                                let pd = match self.typedefs[d as usize].parent {
                                    None => {
                                        self.err("E3034", &m.tok, "G-8", "`: {0}(...)` 只能在有直接父类的类构造函数中使用", &[base]);
                                        None
                                    }
                                    Some(p) => Some(p),
                                };
                                if let Some(pd) = pd {
                                    let ptd = &self.typedefs[pd as usize];
                                    let ptd_name = ptd.name.clone();
                                    let base_matches = ptd_name == *base || ptd_name.starts_with(&format!("{}$", base));
                                    if !base_matches {
                                        self.err("E3034", &m.tok, "G-8", "`{0}` 不是 `{1}` 的直接父类", &[base, &ptd_name]);
                                    } else {
                                        // 基类名已匹配；`: Base(args)` 实参的类型与签名校验
                                        // 推迟到 check_func（参数已进 scope 后）再做，避免 E3003
                                    }
                                }
                            }
                            self.typedefs[d as usize].ctors.insert(name.clone(), fid);
                        }
                        ast::Member::Item(_) => {}
                    }
                }
            }
        }
        // @data：自动生成 equals/hashCode/toString（用户若已显式定义同名方法则不覆盖）
        if self.typedefs[d as usize].is_data
            && (kind == "class" || kind == "struct" || kind == "interface" || kind == "enum")
        {
            // enum 在 C 层为 uint32_t，其 Ty 是 TyS::Enum；其余使用 TyS::Named
            let self_ty: Ty = if kind == "enum" {
                Rc::new(TyS::Enum(d))
            } else {
                t_named(DefId::Id(d), Vec::new())
            };
            let tok = self.typedefs[d as usize].tok.clone();
            let module = self.cur_mod_prefix.clone().unwrap_or_default();
            let specs: &[(String, Ty, Vec<(String, Ty, Option<String>)>)] = &[
                (
                    "equals".to_string(),
                    t_bool(),
                    if kind == "enum" || kind == "interface" {
                        // enum：C 层为 uint32_t，interface：C 层为胖指针 struct，other 都按值传递，不带 borrow
                        vec![("other".to_string(), self_ty.clone(), None)]
                    } else {
                        vec![("other".to_string(), self_ty.clone(), Some("const".to_string()))]
                    },
                ),
                ("hashCode".to_string(), t_int(), vec![]),
                ("toString".to_string(), t_string(), vec![]),
            ];
            for (mname, mret, mparams) in specs.iter() {
                if self.typedefs[d as usize].methods.contains_key(mname) {
                    continue;
                }
                let f = FuncInfo {
                    fn_attrs: None,
                    name: mname.clone(),
                    tok: tok.clone(),
                    module: module.clone(),
                    owner: Some(d),
                    params: mparams.clone(),
                    param_defaults: Vec::new(),
                    ret: mret.clone(),
                    generics: Vec::new(),
                    vis: "public".to_string(),
                    is_static: false,
                    is_override: false,
                    is_abstract: true,
                    is_pure: false,
                    is_nothrow: false,
                    is_ref_return: false,
                    is_nogc: false,
                    is_deprecated: false,
                    is_async: false,
                    implicit: false,
                    gdepth: 0,
                    mangle: None,
                    is_extern: false,
                    is_export: false,
                    is_extension: false,
                    parent: Some(d as usize),
                    nested: BTreeMap::new(),
                    varargs: false,
                    acc_transform: None,
                    multi_rec_transform: None,
                    mutual_rec_transform: None,
                    body: None,
                    ctor_init: None,
                };
                self.funcs.push(f);
                let fid = self.funcs.len() - 1;
                self.typedefs[d as usize].methods.insert(mname.clone(), fid);
            }
        }
        if kind == "interface" {
            if let Item::InterfaceDecl { methods, .. } = &item.k {
                for m in methods {
                    let f = FuncInfo {
            fn_attrs: None,
                        name: m.k.name.clone(),
                        tok: m.tok.clone(),
                        module: self.cur_mod_prefix.clone().unwrap_or_default(),
                        owner: Some(d),
                        params: Vec::new(),
                        param_defaults: Vec::new(),
                        ret: t_void(),
                        generics: Vec::new(),
                        vis: "public".to_string(),
                        is_static: false,
                        is_override: false,
                        is_abstract: false,
                        is_pure: false,
                        is_nothrow: false,
                        is_ref_return: false,
                        is_nogc: false,
                        is_deprecated: false,
                        is_async: false,
                        implicit: false,
                gdepth: 0,
                mangle: None,
                is_extern: false,
                is_export: false,
                is_extension: false,
                parent: Some(d as usize),
                nested: BTreeMap::new(),
                        body: m.k.default_body.as_ref(),
                        ctor_init: None,
                        varargs: false,
                        acc_transform: None,
                        multi_rec_transform: None,
                        mutual_rec_transform: None,
                    };
                    self.funcs.push(f);
                    let fid = self.funcs.len() - 1;
                    let mut ps = Vec::new();
                    let mut defaults: Vec<Option<EPtr>> = Vec::new();
                    for p in &m.k.params {
                        let ty = self.resolve_param_type(&p.k.ty, &p.k.ty.tok, p.k.varargs);
                        ps.push((p.k.name.clone(), ty, p.k.borrow.clone()));
                        defaults.push(p.k.default.clone());
                    }
                    self.funcs[fid].params = ps;
                    self.funcs[fid].param_defaults = defaults;
                    self.funcs[fid].ret = self.resolve_type(&m.k.ret);
                    self.typedefs[d as usize]
                        .methods
                        .insert(m.k.name.clone(), fid);
                }
            }
        }
        // 嵌套类型
        let members_opt: Option<&Vec<ast::N<ast::Member>>> = match &item.k {
            Item::ClassDecl { members, .. } | Item::StructDecl { members, .. } => Some(members),
            _ => None,
        };
        if let Some(members) = members_opt {
            for m in members {
                if let ast::Member::Item(inner) = &m.k {
                    let (name, kind, generics, is_abstract, is_final) = match &inner.k {
                        Item::ClassDecl { name, generics, is_abstract, is_final, .. } => {
                            (name, "class", generics, *is_abstract, *is_final)
                        }
                        Item::StructDecl { name, generics, .. } => (name, "struct", generics, false, false),
                        Item::InterfaceDecl { name, generics, .. } => (name, "interface", generics, false, false),
                        Item::EnumDecl { name, .. } => (name, "enum", &Vec::new(), false, false),
                        Item::TypeAlias { name, generics, .. } => (name, "alias", generics, false, false),
                        _ => continue,
                    };
                    let nid = self.new_typedef(name, kind, &inner.tok, is_abstract, is_final);
                    let g: Vec<(String, Vec<String>)> = generics
                        .iter()
                        .map(|g| (g.name.clone(), g.constraints.clone()))
                        .collect();
                    self.typedefs[nid as usize].generics = g;
                    if kind == "alias" {
                        if let Item::TypeAlias { target, .. } = &inner.k {
                            self.typedefs[nid as usize].alias_node = Some(target.clone());
                        }
                    }
                    self.typedefs[d as usize].nested.insert(name.clone(), nid);
                    // 递归处理嵌套类型的成员（字段、方法、ctor、更深层嵌套类型等），
                    // 否则嵌套类型的 constructor/字段不会被注册，导致 new 时报 E4042。
                    let saved_cur_class = self.cur_class;
                    let saved_generic_env = self.generic_env.clone();
                    self.cur_class = Some(nid);
                    self.resolve_typedef(nid, inner);
                    self.cur_class = saved_cur_class;
                    self.generic_env = saved_generic_env;
                }
            }
        }
        self.generic_env = HashMap::new();
        self.cur_class = None;
    }

    /// 解析扩展方法声明：为目标类型注册扩展方法。
    /// 扩展方法注册到目标 typedef 的 methods 表中，由 find_method 查找；
    /// 不进入 vtable，is_extension=true 供 backend 识别并生成独立 C 函数。
    fn resolve_extension_decl(
        &mut self,
        target_ty: &ast::TPtr,
        methods: &'a Vec<ast::N<ast::Member>>,
        item: &'a ast::N<Item>,
    ) {
        // 解析目标类型
        let target_ty_resolved = self.resolve_type(target_ty);
        let target_id = match &*target_ty_resolved {
            TyS::Named(DefId::Id(id), _) | TyS::Enum(id) => {
                if self.typedefs.get(*id as usize).is_none() {
                    self.err("E3003", &item.tok, "N-7", "扩展目标类型不存在", &[]);
                    return;
                }
                *id
            }
            _ => {
                self.err("E3003", &item.tok, "N-7", "扩展目标必须是类/struct/interface/enum 类型", &[]);
                return;
            }
        };
        let td = &self.typedefs[target_id as usize];
        if td.kind != "class" && td.kind != "struct" && td.kind != "interface" && td.kind != "enum" {
            self.err("E3003", &item.tok, "N-7", "扩展目标必须是类/struct/interface/enum 类型", &[]);
            return;
        }
        let module = self.cur_mod_prefix.clone().unwrap_or_default();
        let tok = item.tok.clone();

        // 保存并设置 cur_class，使扩展方法体内的 `this` 解析为目标类型
        let saved_cur_class = self.cur_class;
        self.cur_class = Some(target_id);

        for m in methods {
            // 扩展成员只允许 Member::Method
            let ast::Member::Method { vis: _, is_static: _, is_override: _, is_abstract: _, ret, name, targs, params, body } = &m.k else {
                self.err("E3036", &m.tok, "文稿 6.1", "扩展块内只能声明方法", &[]);
                continue;
            };
            let name = name.clone();
            // 扩展方法不允许与目标类型已有同名方法冲突（成员方法优先级更高）
            if self.typedefs[target_id as usize].methods.contains_key(&name) {
                self.err(
                    "E3004",
                    &m.tok,
                    "N-4",
                    "方法 `{0}` 重复声明（目标类型已有同名成员，扩展方法无法覆盖）",
                    &[&name],
                );
                continue;
            }

            let mut method_targs: Vec<ast::TypeParam> = Vec::new();
            if !targs.is_empty() {
                method_targs = targs.clone();
                self.err(
                    "E2022",
                    &m.tok,
                    "G-8",
                    "扩展方法不能有类型形参",
                    &[],
                );
            }

            let f = FuncInfo {
                fn_attrs: None,
                name: name.clone(),
                tok: m.tok.clone(),
                module: module.clone(),
                owner: Some(target_id),
                params: Vec::new(),
                param_defaults: Vec::new(),
                ret: t_void(),
                generics: method_targs
                    .iter()
                    .map(|tp| (tp.name.clone(), tp.constraints.clone()))
                    .collect(),
                vis: "public".to_string(),
                is_static: false,
                is_override: false,
                is_abstract: false,
                is_pure: false,
                is_nothrow: false,
                is_ref_return: false,
                is_nogc: false,
                is_deprecated: false,
                is_async: false,
                body: Some(body),
                ctor_init: None,
                implicit: false,
                gdepth: 0,
                mangle: None,
                is_extern: false,
                is_export: false,
                is_extension: true,
                parent: Some(target_id as usize),
                nested: BTreeMap::new(),
                varargs: false,
                acc_transform: None,
                multi_rec_transform: None,
                mutual_rec_transform: None,
            };
            self.funcs.push(f);
            let fid = self.funcs.len() - 1;

            // 解析参数类型
            let mut ps: Vec<(String, Ty, Option<String>)> = Vec::new();
            let mut defaults: Vec<Option<EPtr>> = Vec::new();
            for p in params {
                let ty = self.resolve_param_type(&p.k.ty, &p.k.ty.tok, p.k.varargs);
                ps.push((p.k.name.clone(), ty, p.k.borrow.clone()));
                defaults.push(p.k.default.clone());
            }
            self.funcs[fid].params = ps;
            self.funcs[fid].param_defaults = defaults;
            self.funcs[fid].ret = self.resolve_type(ret);

            self.typedefs[target_id as usize]
                .methods
                .insert(name.clone(), fid);
        }

        self.cur_class = saved_cur_class;
        self.generic_env = HashMap::new();
    }

    /// B2 static_assert：cond 须为编译期常量表达式（布尔/整数），求值为假报 E6016
    ///（与既有 `const bool _check = ...` 编译期断言同码），非常量/用法错误报 E3061。先 check_expr 填充解析槽，再 eval_const 求值。
    /// 可引用 const 常量路径、alignof(T)、字符串 Len 等 eval_const 支持的全部形式。
    /// spec §5.3.1：`sizeof` / `offsetof` 不能作为 `static_assert` 条件，在此做显式拒绝。
    /// 仅对条件表达式的根节点做检查；嵌套使用（如 `1 == sizeof(int)`）会由 `eval_const`
    /// 失败后报 E3061 捕获。
    fn check_static_assert(&mut self, cond: &ast::EPtr, msg: Option<&str>, tok: &Tok) {
        if matches!(&cond.k, ast::Expr::SizeOf { .. } | ast::Expr::OffsetOf { .. }) {
            self.err(
                "E6018",
                tok,
                "文稿 10.1",
                "`static_assert` 条件中禁止使用 `sizeof` 或 `offsetof`",
                &[],
            );
            return;
        }
        self.check_expr(cond, None);
        let v = self.eval_const(cond);
        let truth = match v {
            Some(ConstVal::Bool(b)) => Some(b),
            Some(ConstVal::Int(i)) => Some(i != 0),
            _ => None,
        };
        match truth {
            None => {
                self.err(
                    "E3061",
                    tok,
                    "B2",
                    "`static_assert` 条件必须是编译期常量表达式（布尔或整数；可引用 const、alignof 等），运行时值不合法",
                    &[],
                );
            }
            Some(false) => {
                let what = msg.unwrap_or("static assertion failed");
                self.err(
                    "E6016",
                    tok,
                    "文稿 10.1",
                    "static_assert 编译期断言失败：{0}",
                    &[&what],
                );
            }
            Some(true) => {}
        }
    }

    /// 语句级 `static if` 语义检查：评估编译期条件，只检查选中分支的语句，
    /// 未选分支完全跳过（不注册符号、不报错、不生成代码）。
    fn check_static_if_stmt(&mut self, _id: u32, tok: &Tok, cond: &ast::EPtr, then_stmts: &[ast::SPtr], else_stmts: &[ast::SPtr]) {
        let take_true = match self.eval_const(cond) {
            Some(ConstVal::Bool(b)) => b,
            Some(_) => {
                self.err("E4002", tok, "文稿 5.1", "`static if` 条件必须是编译期常量布尔值", &[]);
                false
            }
            None => {
                self.err("E3061", tok, "文稿 5.1", "`static if` 条件必须是编译期常量表达式", &[]);
                false
            }
        };
        let selected = if take_true { then_stmts } else { else_stmts };
        // 只检查选中分支的语句，未选分支完全跳过
        if !selected.is_empty() {
            let block = ast::Block { tok: tok.clone(), stmts: selected.to_vec() };
            self.check_block(&block, true);
        }
    }


    fn resolve_const_decl(&mut self, item: &'a ast::N<Item>) {
        let (name, ty) = match &item.k {
            Item::ConstDecl { name, ty, .. } => (name, ty),
            _ => return,
        };
        let reg = self.reg_name(name);
        // 若 pre_eval_consts 已预注册（供 static if 条件引用 const），此处静默跳过，
        // 避免重复声明报 E3004。
        if self.consts.contains_key(&reg) {
            return;
        }
        let t = match ty {
            Some(t) => {
                // 常量是值位置。报错后降级 int，避免 const 初始化检查与 codegen 级联。
                let (rt, rejected) = self.resolve_value_type(t, &t.tok, "常量");
                if rejected {
                    t_int()
                } else {
                    rt
                }
            }
            // 无显式类型（如 `const debug = true`）：实际类型已在 pre_eval_consts
            // 中从 init 表达式推断（bool/int/string 等）。此处仅作兜底默认 int，
            // 实际类型会在 pre_eval_consts 或第二遍遍历中被推断覆盖。
            None => t_int(),
        };
        let cell = Rc::new(ConstCell {
            ty: RefCell::new(t),
            value: RefCell::new(None),
        });
        self.consts.insert(reg.clone(), cell);
                if let Some(canon) = self.export_canon() {
            self.mod_syms
                .entry(canon.clone())
                .or_default()
                .push((name.clone(), ExportSym::Const));
            if self.cur_mod_is_public_const(item) {
                self.module_exports
                    .entry(canon)
                    .or_default()
                    .insert(name.clone(), ExportSym::Const);
            }
        }
    }

    /// 模块级 const 的 `public` 可见性（Item::ConstDecl 的 vis 字段）
    fn cur_mod_is_public_const(&self, item: &'a ast::N<Item>) -> bool {
        matches!(&item.k, Item::ConstDecl { vis, .. } if vis.is_none())
    }

    /// 预注册模块级 const 并求值，供 `static if` 条件中的 const 引用使用。
    ///
    /// 在 `collect()` / `flatten_static_if()` 之前执行，确保：
    /// 1. const 名已注册到 `self.consts`（名字可查）；
    /// 2. const 值已求值并存入 `cell.value`（`eval_const` 可取到值）。
    ///
    /// 处理所有模块（extras + 入口文件）的顶层 `Item::ConstDecl`，按源码顺序求值，
    /// 这样后续定义的 const 可引用前面已定义的 const。
    fn pre_eval_consts(&mut self) {
        // 收集所有模块的顶层 items（extras 被导入者在前，入口文件在后，保持拓扑序）
        let mut all_items: Vec<&'a ast::N<Item>> = Vec::new();
        for m in &self.extras {
            all_items.extend(m.module.items.iter());
        }
        all_items.extend(self.mod_.items.iter());

        for item in all_items {
            if let Item::ConstDecl { name, ty, init, .. } = &item.k {
                let reg = self.reg_name(name);
                // 注册到 self.consts（若已存在则报重复声明 E3004）
                if !self.consts.contains_key(&reg) {
                    let t = match ty {
                        Some(t) => {
                            let (rt, rejected) = self.resolve_value_type(t, &t.tok, "常量");
                            if rejected {
                                t_int()
                            } else {
                                rt
                            }
                        }
                        None => t_int(),
                    };
                    let cell = Rc::new(ConstCell {
                        ty: RefCell::new(t),
                        value: RefCell::new(None),
                    });
                    self.consts.insert(reg.clone(), cell);
                } else {
                    self.err("E3004", &item.tok, "N-4", "const `{0}` 重复声明", &[&name]);
                }
                // 求值并存值
                let cell = self.consts.get(&reg).unwrap().clone();
                let declared = if ty.is_some() {
                    Some(cell.ty.borrow().clone())
                } else {
                    None
                };
                let t2 = self.check_expr(init, declared.as_ref());
                if declared.is_none() {
                    if matches!(&*t2, TyS::Null | TyS::Void | TyS::Range | TyS::Never) {
                        self.err("E4007", &init.tok, "T-12", "无法从初始化器推断 const 类型", &[]);
                        *cell.ty.borrow_mut() = t_int();
                    } else {
                        *cell.ty.borrow_mut() = t2;
                    }
                } else {
                    let dst = declared.clone().unwrap();
                    self.coerce(init, &dst, "const 初始化");
                }
                let v = self.eval_const(init);
                if v.is_none() {
                    self.err("E3003", &init.tok, "S-2", "const 初始化器必须是常量表达式", &[]);
                }
                *cell.value.borrow_mut() = v;
            }
        }
    }

    // ---------------------------------------------------------------- 入口

    pub fn run(&mut self) {
        // 第 0 步：预注册模块级 const 并求值，供后续 static if 条件中的 const 引用使用。
        // 此时尚未进入 collect/flatten_static_if，const 已有名字注册与值，
        // 静态 if 条件可通过 eval_const 引用已定义的 const/enum 变量。
        self.pre_eval_consts();
        self.collect();
        self.resolve_decls();
        // 常量（跳过 pre_eval_consts 已求值的 const，避免重复处理）
        let items: Vec<&'a ast::N<Item>> = self.decl_order.clone();
        let mods = self.decl_mod.clone();
        for (item, modc) in items.iter().zip(mods.iter()) {
            self.set_active_module(modc);
            if let Item::ConstDecl { ty, name, init, .. } = &item.k {
                let reg = self.reg_name(name);
                let cell = match self.consts.get(&reg) {
                    Some(c) => c.clone(),
                    None => continue,
                };
                // 若 pre_eval_consts 已经求值，则跳过（避免重复 check_expr/coerce/eval_const）
                if cell.value.borrow().is_some() {
                    continue;
                }
                let declared = if ty.is_some() {
                    Some(cell.ty.borrow().clone())
                } else {
                    None
                };
                let t2 = self.check_expr(init, declared.as_ref());
                if declared.is_none() {
                    if matches!(&*t2, TyS::Null | TyS::Void | TyS::Range | TyS::Never) {
                        self.err("E4007", &init.tok, "T-12", "无法从初始化器推断 const 类型", &[]);
                        *cell.ty.borrow_mut() = t_int();
                    } else {
                        *cell.ty.borrow_mut() = t2;
                    }
                } else {
                    let dst = declared.clone().unwrap();
                    self.coerce(init, &dst, "const 初始化");
                }
                let v = self.eval_const(init);
                if v.is_none() {
                    self.err("E3003", &init.tok, "S-2", "const 初始化器必须是常量表达式", &[]);
                }
                *cell.value.borrow_mut() = v;
            }
        }
        // B2 编译期断言（static_assert）：常量求值之后检查，cond 可引用 const 与 alignof。
        for (item, modc) in items.iter().zip(mods.iter()) {
            self.set_active_module(modc);
            if let Item::StaticAssert { cond, msg } = &item.k {
                self.check_static_assert(cond, msg.as_deref(), &item.tok);
            }
        }
        // 函数体（泛型模板的体不在此查——按实例重查，GX-01/02）
        // P6-P1-T1：同名函数重载，按注册顺序对应 fid
        let mut check_func_idx: HashMap<String, usize> = HashMap::new();
        for (item, modc) in items.iter().zip(mods.iter()) {
            self.set_active_module(modc);
            if let Item::FuncDecl { name, .. } = &item.k {
                let reg = self.reg_name(name);
                let count = check_func_idx.entry(reg.clone()).or_insert(0);
                let fids = self.func_by_name.get(&reg).cloned().unwrap_or_default();
                if *count < fids.len() {
                    let f = fids[*count];
                    *count += 1;
                    if self.funcs[f].generics.is_empty() {
                        self.check_func(f);
                    }
                }
            }
        }
        // 扩展方法体：扩展方法作为 Item::ExtensionDecl 注册，不会被上方的 FuncDecl 循环检查，
        // 需在此统一语义检查，确保方法体内的 `this.<方法>`、`this.<字段>` 能正确解析到目标
        // 类型的成员（尤其接口扩展方法里的 this.draw() 走 vtable 派发）。
        for f in 0..self.funcs.len() {
            let fi = &self.funcs[f];
            if fi.is_extension && fi.body.is_some() {
                self.set_active_module(&Some(fi.module.clone()));
                self.check_func(f);
            }
        }
        self.set_active_module(&None);
        // Phase 1: 先检查类（跳过 E3037/E3008，避免无 main 时掩盖其他类错误）
        let n = self.typedefs.len() as u32;
        for id in 0..n {
            let modc = self.typedef_mod.get(id as usize).cloned().unwrap_or(None);
            self.set_active_module(&modc);
            match self.typedefs[id as usize].kind {
                "class" | "struct" => self.check_class(id, false),
                _ => {}
            }
        }
        self.set_active_module(&None);
        // Phase 2: 检查 main 入口
        let has_main = self.check_main();
        // Phase 3: 如果有 main，再补查 E3037/E3008
        if has_main {
            for id in 0..n {
                let modc = self.typedef_mod.get(id as usize).cloned().unwrap_or(None);
                self.set_active_module(&modc);
                match self.typedefs[id as usize].kind {
                    "class" | "struct" => self.check_class(id, true),
                    _ => {}
                }
            }
            self.set_active_module(&None);
        }
        // 泛型实例：check_main / 常量求值期间又可能发现新实例，drain 循环到空
        self.drain_insts();
        self.check_struct_recursion();
        // Scheme B 扩展：互递归显式栈转换检测（所有函数 check_func 完成后统一建立调用图）
        self.detect_mutual_recursion();
    }

    /// 消费待查实例队列：实例体检查中再发现新实例会继续入队，直到收敛。
    /// 每个实例恢复其所属模块的检查环境（`FuncInfo.module`）。
    fn drain_insts(&mut self) {
        while let Some(f) = self.pending_insts.pop() {
            let m = self.funcs[f].module.clone();
            let modc = if m.is_empty() { None } else { Some(m) };
            self.set_active_module(&modc);
            self.check_func(f);
        }
        self.set_active_module(&None);
    }

    // ---------------------------------------------------------------- 函数体

    /// 类型是否在「值位置」上含 void：数组元素、元组元素、可空内部、map 键值、
    /// result 内部、泛型实参，逐层递归。
    ///
    /// 两个位置放行，不放行就没有语言了：
    /// - `T*` 的基类型：`void*` 是 C 互操作的标准写法（axrt 的 extern 声明里大量使用）
    /// - 函数返回类型：`func(int) void` 是合法的回调类型，故 `Func` 只递归查参数
    fn ty_void_in_value(&self, t: &Ty) -> bool {
        match &**t {
            TyS::Void => true,
            // `void*`：基类型放行。函数类型：只查参数（值位置），返回类型放行
            // ——`func(int) void` 是合法的回调类型。
            TyS::Ptr(_) => false,
            TyS::Func(ps, _) => ps.iter().any(|p| self.ty_void_in_value(p)),
            TyS::Array(e, _) => self.ty_void_in_value(e),
            TyS::Nullable(i) | TyS::Result(i) => self.ty_void_in_value(i),
            TyS::Tuple(es) => es.iter().any(|e| self.ty_void_in_value(e)),
            TyS::Map(k, v) => self.ty_void_in_value(k) || self.ty_void_in_value(v),
            TyS::Named(_, args) => args.iter().any(|a| self.ty_void_in_value(a)),
            _ => false,
        }
    }

    /// 值位置专用类型解析入口：`resolve_type` + `reject_void_value` 一体化。
    ///
    /// 判据在 `ty_void_in_value`、拒绝动作在 `reject_void_value`，但二者历史上
    /// 由多个调用点各自拼接——新增"值位置"声明点（trait 关联类型、闭包形参
    /// 注解等）容易漏调，void 会漏到 C 后端生成非法代码。
    /// 今后所有值位置声明（全局变量 / 常量 / 字段 / 形参）一律走本入口，
    /// 解析与拒绝一次完成；返回 `(类型, 是否已报错)`，调用方可据此降级兜底类型
    /// 避免级联诊断。
    fn resolve_value_type(&mut self, ast: &ast::TPtr, tok: &Tok, what: &str) -> (Ty, bool) {
        let t = self.resolve_type(ast);
        let rejected = self.reject_void_value(&t, tok, what);
        (t, rejected)
    }

    /// 形参类型解析入口：`...`（varargs）占位不查 void，其余按值位置拒绝。
    fn resolve_param_type(&mut self, ast: &ast::TPtr, tok: &Tok, varargs: bool) -> Ty {
        let t = self.resolve_type(ast);
        if !varargs {
            self.reject_void_value(&t, tok, "形参");
        }
        t
    }

    /// 值位置（变量 / 形参 / 字段 / 数组元素 / 泛型实参）拒绝 void。
    ///
    /// void 是「没有值」的类型，只允许出现在返回类型与 `void*` 基类型两个位置；
    /// 一旦作为值类型出现，C 后端无法表示（`void v_x;`、`void f(void v)`），
    /// 旧实现靠 gcc 报错兜底，诊断信息对用户毫无意义。已报错返回 true。
    fn reject_void_value(&mut self, t: &Ty, tok: &Tok, what: &str) -> bool {
        if self.ty_void_in_value(t) {
            self.err(
                "E4007",
                tok,
                "T-11",
                "{0}的类型不能包含 void（void 只允许作函数返回类型或 void* 的基类型），得到 {1}",
                &[&what, &self.ts(t)],
            );
            return true;
        }
        false
    }

    /// 泛型实参不能是 void：报 E4007 并返回 object 兜底类型。
    ///
    /// 所有显式类型实参入口（类型注解的 `Box<void>`、`new Box<void>(..)`、
    /// 泛型函数的 `f<void>(..)`）都走这里——物化会把实参吸收进实例签名，
    /// 上层无法再看到 void，所以必须在入口拦。
    fn void_targ_fallback(&mut self, t: &Ty, tok: &Tok) -> Ty {
        if self.ty_void_in_value(t) {
            self.err(
                "E4007",
                tok,
                "T-11",
                "{0}的类型不能包含 void（void 只允许作函数返回类型或 void* 的基类型），得到 {1}",
                &[&"泛型实参", &self.ts(t)],
            );
            return t_object();
        }
        t.clone()
    }

    fn check_func(&mut self, f: usize) {
        if self.checked_funcs.contains(&f) {
            return;
        }
        self.checked_funcs.insert(f);
        let (params, ret, name, tok, owner, generics, body) = {
            let fi = &self.funcs[f];
            (
                fi.params.clone(),
                fi.ret.clone(),
                fi.name.clone(),
                fi.tok.clone(),
                fi.owner,
                fi.generics.clone(),
                fi.body,
            )
        };
        let fi_gdepth = self.funcs[f].gdepth;
        let saved_gdepth = self.cur_gdepth;
        let saved_ctx = (
            self.scope.clone(),
            self.current_func,
            self.cur_class,
            self.generic_env.clone(),
            self.generic_cons.clone(),
        );
        self.current_func = Some(f);
        self.cur_class = owner;
        self.cur_gdepth = fi_gdepth;
        // 实例函数的槽写入按实例号隔离（同一模板的多个实例互不覆盖）
        let saved_inst = self.cur_inst;
        let saved_try_depth = self.try_depth;
        // 槽键 skey(id) = (cur_inst << 32) | id。若所有函数都取 0，
        // 不同函数（以及 analyze_multi 中同批分析的 import 模块）里相同的 node id
        // 会共享同一个 Slot，导致 implicit_try / 类型信息跨函数串味（典型症状：
        // 普通加法被当成 result<T> 展开，生成 C 里出现 `axres_res_int x = ax_add_i64(...)`）。
        // 因此为每个函数分配唯一槽键，并登记到 inst_slot_of——codegen 从同一张表取键。
        let iid = match self.inst_slot_of.get(&f).copied() {
            Some(i) => i,
            None => {
                let i = self.next_inst;
                self.next_inst += 1;
                self.inst_slot_of.insert(f, i);
                i
            }
        };
        self.cur_inst = iid;
        self.generic_env = generics
            .iter()
            .map(|(g, _)| (g.clone(), Rc::new(TyS::Param(g.clone())) as Ty))
            .collect();
        // 实例：模板参数名 → 具体类型（GX-09 递归实例化时体里写 `T[]` 等）
        if let Some(env) = self.inst_env.get(&f) {
            self.generic_env = env.clone();
        }
        self.generic_cons = generics.iter().cloned().collect();
        self.scope = Some(Rc::new(RefCell::new(ScopeNode {
            parent: None,
            names: HashMap::new(),
        })));
        for (i, (pname, pty, borrow)) in params.iter().enumerate() {
            let dup = {
                let scope = self.scope.as_ref().unwrap();
                scope.borrow().names.contains_key(pname)
            };
            if dup {
                self.err("E3004", &tok, "N-4", "参数 `{0}` 重复", &[&pname]);
            }
            let scope = self.scope.as_ref().unwrap();
            scope.borrow_mut().names.insert(
                pname.clone(),
                Rc::new(RefCell::new(VarInfo {
                    name: pname.clone(),
                    ty: pty.clone(),
                    is_const: false,
                    state: VarState::Live,
                    decl_line: 0,
                    is_param: true,
                    is_used: false,
                    borrow: borrow.clone(),
                    idx: i,
                    arena_region: None,
                    auto_counter: false,
                    known_len: None,
                })),
            );
        }
        let saved_narrow = std::mem::replace(&mut self.narrow, vec![HashMap::new()]);
        let saved_in_result = self.in_result;
        let saved_in_main = self.in_main;
        let saved_in_async = self.in_async_fn;
        let saved_in_defer = self.in_defer;
        let saved_loop_depth = self.loop_depth;
        let saved_labels = std::mem::take(&mut self.loop_labels);
        let saved_iters = std::mem::take(&mut self.iter_targets);
        self.in_result = matches!(&*ret, TyS::Result(_));
        self.in_main = name == "main";
        self.in_async_fn = if self.funcs[f].is_async { 1 } else { 0 };
        self.in_defer = 0;
        self.loop_depth = 0;
        // ctor：子类若有直接父类，构造函数必须通过 `: Base(args)` 初始化列表
        // 调用父类构造函数（ctor_init 在注册阶段已填入）。
        if let Some(o) = owner {
            if self.typedefs[o as usize].ctors.contains_key(&name) {
                if self.typedefs[o as usize].parent.is_some() {
                    if self.funcs[f].ctor_init.is_none() {
                        self.err("E3035", &tok, "文稿 6.2", "子类 constructor 必须以 `: Base(args)` 初始化列表调用父类构造函数", &[]);
                    }
                }
            }
        }
        // ctor_init 实参类型与签名校验：此时构造函数参数已声进 scope（3931-3957行），
        // `: Base(args)` 实参中的标识符（如构造函数参数名）方可被解析。
        if let Some(owner_id) = owner {
            let ctor_init = self.funcs[f].ctor_init;
            if let Some((_base, args)) = ctor_init {
                let pd = self.typedefs[owner_id as usize].parent.expect("ctor class must have parent");
                let ptd = &self.typedefs[pd as usize];
                let parent_name = ptd.name.clone();
                let ptypes: Vec<Ty> = self.typedefs[pd as usize].ctors.get(&parent_name)
                    .map(|&c| self.funcs[c].params.iter().map(|p| p.1.clone()).collect())
                    .unwrap_or_default();
                let borrows: Vec<Option<String>> = self.typedefs[pd as usize].ctors.get(&parent_name)
                    .map(|&c| self.funcs[c].params.iter().map(|p| p.2.clone()).collect())
                    .unwrap_or_default();
                self.check_call_args(args, Some(&ptypes), Some(&borrows), 0);
            }
        }
        if let Some(b) = body {
            self.check_block(b, false);
            // P0：非尾递归自动转迭代（Scheme A）——线性递归检测 + 累加器推导
            if let Some(acc) = self.detect_linear_recursion(&self.funcs[f]) {
                self.funcs[f].acc_transform = Some(acc);
            }
            // P0：非尾递归自动转迭代（Scheme B）——多递归检测 + 显式栈转换
            // 仅在 Scheme A 未命中时检测（线性递归和多递归互斥）
            if self.funcs[f].acc_transform.is_none() {
                if let Some(mrt) = self.detect_multi_recursion(&self.funcs[f]) {
                    self.funcs[f].multi_rec_transform = Some(mrt);
                }
            }
        }
        // E7013：函数体作用域退出前，检查仍持有可释放资源的局部变量。
        // `free(x)` / 移值 / 已被 defer 接管的变量 state 为 Moved，仅剩 Live 的才会触发。
        // 注意：`defer free(x)` 目前由 backend 在作用域末尾插入 ax_drop 调用，
        // sema 尚未标记其 state 为 Moved，会伴随一次 E7013 误报（已知限制，见 P6-P2-T3 后续）。
        if !self.probe {
            let mut undropped: Vec<(String, u32, Ty)> = Vec::new();
            if let Some(s) = &self.scope {
                let names: Vec<String> = s.borrow().names.keys().cloned().collect();
                for name in names {
                    if let Some(v) = s.borrow().names.get(&name) {
                        let vi = v.borrow();
                        if vi.is_param || vi.is_const || vi.name.starts_with('_') {
                            continue;
                        }
                        // autodrop 指针由后端在作用域退出时自动 ax_free，不触发 E7013。
                        // 此外，backend var_decl 已为 Str/Nullable/变长数组/Map/Result/
                        // Object/Error/Slice/class/interface/内建句柄等注册 defer DropHelper/StrFree，
                        // 作用域退出时自动释放，无需用户手写 free/defer free，故也不触发 E7013。
                        // 唯一不需要且不应触发的是定长数组 [N]T（数据内嵌，无独立 heap 缓冲）。
                        let ty_no_auto_drop = matches!(&*vi.ty, TyS::Array(_, Some(_)));
                        if self.moves(&vi.ty) && vi.state == VarState::Live
                            && !self.ty_auto_drop_backend(&vi.ty)
                            && !ty_no_auto_drop
                        {
                            undropped.push((vi.name.clone(), vi.decl_line, vi.ty.clone()));
                        }
                    }
                }
            }
            for (name, line, ty) in undropped {
                let mut tok = dummy_tok();
                tok.line = line;
                tok.col = 1;
                tok.eline = line;
                tok.ecol = 2;
                self.err(
                    "E7013",
                    &tok,
                    "O-22",
                    "变量 `{0}` 的类型 {1} 是可释放资源，离开作用域时仍未释放，请在离开前调用 `free({0})`、`defer free({0})`，或将其移交给他人",
                    &[&name, &self.ts(&ty)],
                );
            }
        }

        // E7015：活跃借用不能越过函数体作用域边界（变量被销毁时仍有借用指向它）
        if !self.probe {
            if let Some(s) = &self.scope {
                let scope_names: Vec<String> = s.borrow().names.keys().cloned().collect();
                // 先 collect 出独立副本，避免可变/不可变借用冲突（E0502）
                let entries: Vec<(String, BorrowKind)> = self
                    .active_borrows
                    .iter()
                    .map(|(p, k)| (p.clone(), *k))
                    .collect();
                let mut to_remove: Vec<String> = Vec::new();
                for (place, kind) in entries.iter() {
                    let root = place.split('.').next().unwrap_or(place).split('[').next().unwrap_or(place);
                    if scope_names.iter().any(|n| n == root) {
                        let k = match kind {
                            BorrowKind::Const => "只读",
                            BorrowKind::Mut => "可变",
                        };
                        let mut tok = dummy_tok();
                        tok.line = 1;
                        tok.col = 1;
                        tok.eline = 1;
                        tok.ecol = 2;
                        self.err(
                            "E7015",
                            &tok,
                            "O-22",
                            "变量 `{0}` 的{1}借用越过了作用域边界，会导致悬垂引用",
                            &[
                                &place as &dyn std::fmt::Display,
                                &k,
                            ],
                        );
                        to_remove.push(place.clone());
                    }
                }
                for place in to_remove {
                    self.active_borrows.remove(&place);
                }
            }
        }

        let is_void = matches!(&*ret, TyS::Void);
        let is_abs = self.funcs[f].is_abstract;
        if !is_abs && !is_void && !self.in_main && !self.block_returns(body) {
            self.err("E2006", &tok, "文稿 9.4", "函数 `{0}` 存在没有 return 的路径", &[&name]);
        }
        self.narrow = saved_narrow;
        self.in_result = saved_in_result;
        self.in_main = saved_in_main;
        self.in_async_fn = saved_in_async;
        self.in_defer = saved_in_defer;
        self.loop_depth = saved_loop_depth;
        self.loop_labels = saved_labels;
        self.iter_targets = saved_iters;
        // W1005：函数体作用域即将销毁前，检查未使用的局部变量（跳过参数和 const）
        let mut unused: Vec<(String, u32)> = Vec::new();
        if !self.probe {
            if let Some(s) = &self.scope {
                let names: Vec<String> = s.borrow().names.keys().cloned().collect();
                for name in names {
                    if let Some(v) = s.borrow().names.get(&name) {
                        let vi = v.borrow();
                        if vi.is_param || vi.is_const || vi.is_used || vi.name.starts_with('_') {
                            continue;
                        }
                        unused.push((vi.name.clone(), vi.decl_line));
                    }
                }
            }
        }
        for (name, line) in unused {
            let mut tok = dummy_tok();
            tok.line = line;
            tok.col = 1;
            tok.eline = line;
            tok.ecol = 2;
            self.warn("W1005", &tok, "N-17", "局部变量 `{0}` 声明后未被使用", &[&name]);
        }
        // 恢复调用方上下文：check_func 也会被匿名函数合成在表达式检查中途调用，
        // 此时 scope / current_func / 泛型环境属于外层函数，必须原样还回去，
        // 否则匿名函数体检查完，外层局部变量会全部"消失"（E3003）。
        self.scope = saved_ctx.0;
        self.current_func = saved_ctx.1;
        self.cur_class = saved_ctx.2;
        self.generic_env = saved_ctx.3;
        self.generic_cons = saved_ctx.4;
        self.cur_inst = saved_inst;
        self.cur_gdepth = saved_gdepth;
        self.try_depth = saved_try_depth;
    }

    /// 诊断里给人看的类型名：模块内的类型注册成 `模块__类名`（C 侧要唯一），
    /// 但用户没见过这个前缀，报错时去掉它。
    fn disp_tyname(&self, d: u32) -> String {
        let td = &self.typedefs[d as usize];
        if self.typedef_mod.get(d as usize).cloned().flatten().is_some() {
            if let Some(p) = td.name.rfind("__") {
                return td.name[p + 2..].to_string();
            }
        }
        td.name.clone()
    }

    fn check_class(&mut self, d: u32, check_ctor_vis: bool) {
        let (kind, name, tok) = {
            let td = &self.typedefs[d as usize];
            (td.kind, td.name.clone(), td.tok.clone())
        };
        if kind == "class" {
            // 把字段拷出来，避免在 err 调用中与 typedefs 的不可变借用冲突
            let fields = self.typedefs[d as usize].fields.clone();
            let has_fields = !fields.is_empty();
            // E3037 / E3008 仅在 check_ctor_vis 为 true 时检查：
            // - check_main 前先不检查，避免无 main 时 E3008 掩盖 E3025
            // - 有 main 后再补查
            if has_fields && check_ctor_vis {
                // 方案 B：成员默认 public，不再检查 vis 缺失（E3037 已废除）
                let no_ctor = self.typedefs[d as usize].ctors.is_empty();
                if no_ctor && !self.typedefs[d as usize].is_final {
                    // E3008: 类有字段但没有 constructor（final 类不可被 extend，无需强制 constructor）
                    let disp = self.disp_tyname(d);
                    self.err("E3008", &tok, "文稿 6.1", "类 `{0}` 有字段但没有 constructor", &[&disp]);
                }
            }
            // 先把 ctor 条目拷出来，避免在循环体中 self.err 与 ctors 的不可变借用冲突
            let ctor_entries: Vec<(String, usize)> = {
                let ctors = &self.typedefs[d as usize].ctors;
                ctors.iter().map(|(k, v)| (k.clone(), *v)).collect()
            };
            for (ctor_name, cf) in ctor_entries {
                let mut assigned = HashSet::new();
                if let Some(b) = self.funcs[cf].body {
                    self.collect_this_assign(b, &mut assigned);
                }
                let fields = self.typedefs[d as usize].fields.clone();
                let ctor_tok = self.funcs[cf].tok.clone();
                for (fn_, fty, _, _) in &fields {
                    if assigned.contains(fn_) {
                        continue;
                    }
                    // ArenaRef 字段豁免：构造期还没有区域可借（arena 在使用点
                    // 才创建），C 层 calloc 清零即空指针；逃逸检查保证使用
                    // 时不指向已释放的区域
                    if matches!(&**fty, TyS::ArenaRef(_)) {
                        continue;
                    }
                    self.err("E3009", &ctor_tok, "文稿 6.1", "constructor `{0}` 没有给字段 `{1}` 赋值", &[&ctor_name, &fn_]);
                }
            }
            // override 检查（父类方法优先，其次 interface 声明）
            let mut iface_names = HashSet::new();
            let impls = self.typedefs[d as usize].impls.clone();
            for &(iface_id, _) in &impls {
                for (n, _) in self.all_iface_methods(iface_id) {
                    iface_names.insert(n);
                }
            }
            let parent = self.typedefs[d as usize].parent;
            let methods: Vec<(String, usize)> = self.typedefs[d as usize]
                .methods
                .iter()
                .map(|(k, v)| (k.clone(), *v))
                .collect();
            for (mname, m) in &methods {
                let fi = &self.funcs[*m];
                let m_tok = fi.tok.clone();
                // 非抽象类不能声明抽象方法
                // @data 自动生成的 equals/hashCode/toString 后端会生成真实 C 实现，不视为真正的抽象方法
                let is_data_autogen = self.typedefs[d as usize].is_data
                    && matches!(mname.as_str(), "equals" | "hashCode" | "toString");
                if !self.typedefs[d as usize].is_abstract && fi.is_abstract && !is_data_autogen {
                    self.err("E4001", &m_tok, "文稿 6.2", "非抽象类不能声明抽象方法 `{0}`", &[mname]);
                }
                let pm = match parent {
                    Some(p) => self.find_method(p, mname),
                    None => None,
                };
                let (m_ov, m_tok) = {
                    let fi = &self.funcs[*m];
                    (fi.is_override, fi.tok.clone())
                };
                if let Some(pm) = pm {
                    if !m_ov {
                        self.err("E3017", &m_tok, "文稿 6.2", "方法 `{0}` 覆写了父类方法但没写 `override`", &[&mname]);
                    } else {
                        let same = {
                            let a = &self.funcs[pm];
                            let b = &self.funcs[*m];
                            a.ret == b.ret
                                && a.params
                                    .iter()
                                    .map(|p| &p.1)
                                    .collect::<Vec<_>>()
                                    == b.params
                                        .iter()
                                        .map(|p| &p.1)
                                        .collect::<Vec<_>>()
                        };
                        if !same {
                            self.err("E3019", &m_tok, "文稿 6.2", "覆写 `{0}` 的签名与父类不一致", &[&mname]);
                        }
                    }
                } else if m_ov && !iface_names.contains(mname) {
                    self.err("E3016", &m_tok, "文稿 6.2", "`override` 没有对应的父类或 interface 方法", &[]);
                }
            }
            // 非抽象类必须实现父类的所有抽象方法
            if !self.typedefs[d as usize].is_abstract {
                if let Some(p) = parent {
                    let parent_abs: Vec<(String, usize)> = self.typedefs[p as usize]
                        .methods
                        .iter()
                        .filter(|(_, &mi)| self.funcs[mi].is_abstract)
                        .map(|(n, &mi)| (n.clone(), mi))
                        .collect();
                    for (pn, pi) in &parent_abs {
                        let overridden = methods.iter().any(|(n, mi)| n == pn && self.funcs[*mi].is_override);
                        if !overridden {
                            let ptok = self.funcs[*pi].tok.clone();
                            self.err("E3047", &ptok, "文稿 6.2", "抽象方法 `{0}` 未在子类 `{1}` 中实现", &[pn, &name]);
                        }
                    }
                }
            }
            // interface 实现
            for &(iface_id, ref iface_args) in &impls {
                // 构建接口类型形参 → 实参的替换映射：
                // interface I<T> 中的 T 被替换为 class Box<T> 声明处的 T，
                // 或 class BoxInt : I<int> 中的 int，以便与类方法签名比较。
                let iface_td = &self.typedefs[iface_id as usize];
                let subst: HashMap<String, Ty> = iface_td
                    .generics
                    .iter()
                    .zip(iface_args.iter())
                    .map(|((name, _), arg)| (name.clone(), arg.clone()))
                    .collect();
                for (iname, sig) in self.all_iface_methods(iface_id) {
                    // 只沿父类链找实现——不能用 find_method：它的兜底会把
                    // interface 方法签名本身返回回来（类接收者调 interface
                    // 独有方法的路径），缺实现检测会被它骗成 Some。
                    let mut m: Option<usize> = None;
                    let mut cur = Some(d);
                    while let Some(c) = cur {
                        let td = &self.typedefs[c as usize];
                        if let Some(&x) = td.methods.get(&iname) {
                            m = Some(x);
                            break;
                        }
                        cur = td.parent;
                    }
                    // 对 interface 方法签名应用类型实参替换，再与类方法比较。
                    let iface_func = &self.funcs[sig];
                    let sub_params: Vec<(String, Ty, Option<String>)> = iface_func
                        .params
                        .iter()
                        .map(|(pn, ty, borrow)| {
                            (pn.clone(), self.subst_ty(ty, &subst), borrow.clone())
                        })
                        .collect();
                    let sub_ret = self.subst_ty(&iface_func.ret, &subst);
                    match m {
                        None => {
                            if self.funcs[sig].body.is_none() {
                                self.err("E3019", &tok, "文稿 6.3", "类 `{0}` 没有实现 interface 方法 `{1}`", &[&name, &iname]);
                            }
                        }
                        Some(m) => {
                            let same = {
                                let a = &self.funcs[m];
                                let params_match =
                                    a.params.len() == sub_params.len()
                                        && a.params.iter().zip(sub_params.iter()).all(
                                            |(pa, pb)| {
                                                if pa.1 == pb.1 {
                                                    return true;
                                                }
                                                match (&*pa.1, &*pb.1) {
                                                    (
                                                        TyS::Named(DefId::Id(c), _),
                                                        TyS::Named(DefId::Id(i), _),
                                                    ) => {
                                                        *c == d
                                                            && self
                                                                .typedefs
                                                                .get(*i as usize)
                                                                .map_or(
                                                                    false,
                                                                    |td| {
                                                                        td.kind
                                                                            == "interface"
                                                                    },
                                                                )
                                                    }
                                                    _ => false,
                                                }
                                            },
                                        );
                                params_match && a.ret == sub_ret
                            };
                            if !same {
                                let m_tok = self.funcs[m].tok.clone();
                                self.err("E3019", &m_tok, "文稿 6.3", "方法 `{0}` 与 interface 签名不一致", &[&iname]);
                            }
                        }
                    }
                }
            }
        }
        if kind == "struct" {
            let names: Vec<String> = self.typedefs[d as usize]
                .fields
                .iter()
                .map(|f| f.0.clone())
                .collect();
            let mut sorted = names.clone();
            sorted.sort();
            sorted.dedup();
            if sorted.len() != names.len() {
                self.err("E3004", &tok, "N-4", "struct 字段重名", &[]);
            }
        }
        // 方法体（泛型模板的体不在此查——实例化后按具体类型重查，GX-04）
        let is_template = !self.typedefs[d as usize].generics.is_empty();
        if !is_template {
            let mut holders: Vec<usize> = self
                .typedefs[d as usize]
                .methods
                .values()
                .copied()
                .collect();
            for &cf in self.typedefs[d as usize].ctors.values() {
                holders.push(cf);
            }
            if kind == "interface" {
                for (_, sig) in self.all_iface_methods(d) {
                    holders.push(sig);
                }
            }
            for f in holders {
                self.check_func(f);
            }
        }
    }

    pub fn all_iface_methods(&self, d: u32) -> Vec<(String, usize)> {
        let mut out: Vec<(String, usize)> = Vec::new();
        let mut seen = HashSet::new();
        self.all_iface_methods_rec(d, &mut seen, &mut out);
        out
    }

    fn all_iface_methods_rec(
        &self,
        d: u32,
        seen: &mut HashSet<u32>,
        out: &mut Vec<(String, usize)>,
    ) {
        if !seen.insert(d) {
            return;
        }
        if let Some(td) = self.typedefs.get(d as usize) {
            for (name, m) in &td.methods {
                match out.iter_mut().find(|(n, _)| n == name) {
                    Some(e) => e.1 = *m,
                    None => out.push((name.clone(), *m)),
                }
            }
            for &e in &td.extends {
                self.all_iface_methods_rec(e, seen, out);
            }
        }
    }

    pub fn find_method(&self, d: u32, name: &str) -> Option<usize> {
        let mut cur = Some(d);
        while let Some(c) = cur {
            if let Some(td) = self.typedefs.get(c as usize) {
                if let Some(&m) = td.methods.get(name) {
                    return Some(m);
                }
                cur = td.parent;
            } else {
                cur = None;
            }
        }
        // interface 自身的 extends 链也是方法来源（B extend A 时 b.a_method()）
        if let Some(td) = self.typedefs.get(d as usize) {
            if td.kind == "interface" {
                let exts = td.extends.clone();
                for e in exts {
                    if let Some(m) = self.find_method(e, name) {
                        return Some(m);
                    }
                }
            }
        }
        if let Some(td) = self.typedefs.get(d as usize) {
            for &(i, _) in &td.impls {
                for (n, m) in self.all_iface_methods(i) {
                    if n == name {
                        return Some(m);
                    }
                }
            }
        }
        None
    }

    fn collect_this_assign(&self, block: &ast::Block, out: &mut HashSet<String>) {
        for s in &block.stmts {
            match &s.k {
                Stmt::Simple { lhs, op, .. } if op.as_deref() == Some("=") => {
                    if let Expr::FieldAccess { recv, name } = &lhs.k {
                        if matches!(recv.k, Expr::This) {
                            out.insert(name.clone());
                        }
                    }
                }
                Stmt::If(n) => {
                    self.collect_this_assign(&n.then_, out);
                    if let Some(ast::IfTail::Block(b)) = &n.els {
                        self.collect_this_assign(b, out);
                    }
                }
                Stmt::Block(b) => self.collect_this_assign(b, out),
                _ => {}
            }
        }
    }

    fn check_main(&mut self) -> bool {
        let mains: Vec<usize> = self
            .funcs
            .iter()
            .enumerate()
            // 入口文件的 main 始终是裸名（无 package 前缀）。
            .filter(|(_, f)| f.name == "main")
            .map(|(i, _)| i)
            .collect();
        if mains.is_empty() {
            // 只有在没有其他错误且工程中有带字段的 class/struct 时，
            // 缺少 main 才报 E3025；纯函数库模块（如 G-14）不要求 main。
            // 只检查有字段的类/结构体，避免 result/error 等内建类型被误判。
            let has_class_with_fields = self.typedefs.iter().any(|td| {
                (td.kind == "class" || td.kind == "struct") && !td.fields.is_empty()
            });
            if self.d.error_count == 0 && has_class_with_fields {
                self.err_dummy("E3025", "文稿 9.4", "缺少 `int main()` 入口", &[]);
            }
            return false;
        }
        if mains.len() > 1 {
            // 显式 main + 顶层语句 → 两处入口意图冲突，直接说清楚怎么改；
            // 两个显式 main 才用「有多个 main」。
            let imp = mains.iter().copied().find(|i| self.funcs[*i].implicit);
            let tok = self.funcs[*mains.last().unwrap()].tok.clone();
            match imp {
                Some(_) => self.err(
                    "E3041",
                    &tok,
                    "文稿 9.4",
                    "既有 `int main()` 又有顶层语句（顶层语句会自动包成 `main`）；二者只留一个——要么把语句搬进 `main`，要么删掉 `main`",
                    &[],
                ),
                None => self.err("E3025", &tok, "文稿 9.4", "有多个 `main`", &[]),
            }
            return true;
        }
        let f = mains[0];
        let (ret, params) = {
            let fi = &self.funcs[f];
            (fi.ret.clone(), fi.params.clone())
        };
        let mut ok = ret == t_int();
        if ok {
            if params.len() == 1 {
                let pty = &params[0].1;
                ok = match &**pty {
                    TyS::Array(e, None) => **e == *t_string(),
                    _ => false,
                };
            }
        }
        if !ok {
            let tok = self.funcs[f].tok.clone();
            self.err("E3025", &tok, "文稿 9.4", "`main` 签名必须是 `int main()` 或 `int main(string[] args)`", &[]);
        }
        true
    }

    fn check_struct_recursion(&mut self) {
        let n = self.typedefs.len() as u32;
        for id in 0..n {
            if self.typedefs[id as usize].kind != "struct" {
                continue;
            }
            let mut seen = HashSet::new();
            if self.recursive_struct(id, id, &mut seen) {
                let (name, tok) = {
                    let td = &self.typedefs[id as usize];
                    (td.name.clone(), td.tok.clone())
                };
                self.err("E3022", &tok, "T-30", "struct `{0}` 递归内联包含自身", &[&name]);
            }
        }
    }

    fn recursive_struct(&self, start: u32, d: u32, seen: &mut HashSet<u32>) -> bool {
        let fields = match self.typedefs.get(d as usize) {
            Some(td) => td.fields.clone(),
            None => return false,
        };
        for (_, ft, _, _) in &fields {
            if let TyS::Named(DefId::Id(id), _) = &**ft {
                let nd = match self.typedefs.get(*id as usize) {
                    Some(nd) => nd,
                    None => continue,
                };
                if nd.id == start {
                    return true;
                }
                if nd.kind == "struct" && !seen.contains(&nd.id) {
                    seen.insert(nd.id);
                    if self.recursive_struct(start, nd.id, seen) {
                        return true;
                    }
                }
            }
        }
        false
    }

    // ---------------------------------------------------------------- HIR dump（§1.2 --dump=hir）

    /// 输出语义检查后的高级中间表示（HIR）：模块、导入、类型定义、
    /// 函数签名、常量表。供 `--dump=hir` 打印用。
    pub fn dump_hir(&self) -> String {
        let mut out: Vec<String> = Vec::new();
        out.push(format!("// HIR dump — module: {}", self.path));
        out.push(String::new());

        // 导入
        out.push("// ===== imports =====".to_string());
        let mut imports: Vec<&String> = self.imports.iter().collect();
        imports.sort();
        for imp in &imports {
            out.push(format!("import {imp};"));
        }
        out.push(String::new());

        // 类型定义
        out.push("// ===== type definitions =====".to_string());
        for td in &self.typedefs {
            out.push(format!(
                "type {} {} {}",
                td.vis, td.kind, td.name
            ));
            if !td.generics.is_empty() {
                let gs: Vec<String> = td
                    .generics
                    .iter()
                    .map(|(n, cons)| format!("{n}({})", cons.join(" + ")))
                    .collect();
                out.push(format!("  generics: {}", gs.join(", ")));
            }
            if let Some(p) = td.parent {
                if let Some(pd) = self.typedefs.get(p as usize) {
                    out.push(format!("  extends: {}", pd.name));
                }
            }
            if !td.impls.is_empty() {
                let ifs: Vec<String> = td
                    .impls
                    .iter()
                    .filter_map(|&(i, _)| self.typedefs.get(i as usize).map(|d| d.name.clone()))
                    .collect();
                out.push(format!("  implements: {}", ifs.join(", ")));
            }
            for (fname, fty, _, _) in &td.fields {
                out.push(format!("  field {}: {}", fname, self.ts(fty)));
            }
            out.push(String::new());
        }

        // 函数
        out.push("// ===== functions =====".to_string());
        let mut func_ids: Vec<usize> = (0..self.funcs.len()).collect();
        func_ids.sort_by_key(|&f| self.funcs[f].name.clone());
        for f in &func_ids {
            let fi = &self.funcs[*f];
            out.push(format!(
                "func {}{}({}) -> {}",
                fi.vis,
                fi.name,
                fi.params
                    .iter()
                    .map(|(n, t, _)| format!("{n}: {}", self.ts(t)))
                    .collect::<Vec<_>>()
                    .join(", "),
                self.ts(&fi.ret)
            ));
            if !fi.generics.is_empty() {
                let gs: Vec<String> = fi
                    .generics
                    .iter()
                    .map(|(n, cons)| format!("{n}({})", cons.join(" + ")))
                    .collect();
                out.push(format!("  generics: {}", gs.join(", ")));
            }
            if fi.is_static {
                out.push("  static".to_string());
            }
            if fi.is_override {
                out.push("  override".to_string());
            }
            if let Some(owner) = fi.owner {
                if let Some(od) = self.typedefs.get(owner as usize) {
                    out.push(format!("  owner: {}", od.name));
                }
            }
            out.push(String::new());
        }

        // 常量
        out.push("// ===== constants =====".to_string());
        let mut const_names: Vec<&String> = self.consts.keys().collect();
        const_names.sort();
        for name in &const_names {
            let cc = self.consts.get(*name).unwrap();
            let ty = cc.ty.borrow();
            let val = cc.value.borrow();
            out.push(format!(
                "const {}: {} = {};",
                name,
                self.ts(&*ty),
                val.as_ref()
                    .map(|v| match v {
                        ConstVal::Int(i) => i.to_string(),
                        ConstVal::Float(f) => f.to_string(),
                        ConstVal::Bool(b) => b.to_string(),
                        ConstVal::Str(s) => format!("\"{}\"", s),
                        ConstVal::Dec(c, sc) => format!("{}d@{}", c, sc),
                        ConstVal::Rounding(n) => format!("rounding({n})"),
                        ConstVal::Enum(id, n) => format!("enum({id}, {n})"),
                        ConstVal::Null => "null".to_string(),
                        ConstVal::Array(items) => {
                            let mut o = String::from("[");
                            for (i, item) in items.iter().enumerate() {
                                if i > 0 {
                                    o.push_str(", ");
                                }
                                o.push_str(&py_repr(item));
                            }
                            o.push(']');
                            o
                        }
                    })
                    .unwrap_or_else(|| "<?unresolved>".to_string())
            ));
        }
        out.push(String::new());
        out.push("// ===== end HIR =====".to_string());
        out.join("\n")
    }
}

// ---------------------------------------------------------------- 可赋值上下文

impl<'a> AssignCtx for Sema<'a> {
    fn def_of(&self, _id: u32) -> bool {
        self.typedefs.get(_id as usize).is_some()
    }
    fn def_kind(&self, id: u32) -> &'static str {
        self.typedefs.get(id as usize).map(|d| d.kind).unwrap_or("")
    }
    fn is_subclass(&self, sub_id: u32, super_id: u32) -> bool {
        Sema::is_subclass(self, sub_id, super_id)
    }
    fn implements(&self, class_id: u32, iface_id: u32) -> bool {
        Sema::implements(self, class_id, iface_id)
    }
}

// ---------------------------------------------------------------- 入口

pub fn analyze<'a>(
    mod_: &'a ast::Module,
    d: &'a mut Diags,
    path: &str,
    require_main: bool,
) -> Sema<'a> {
    analyze_multi(mod_, d, path, require_main, Vec::new(), HashMap::new(), "", None, false)
}

/// 多模块入口：`extras` 为 cli loader 按拓扑序（被导入者在前）加载的用户模块，
/// `path_canon` 为导入写法 → 规范前缀的映射。
pub fn analyze_multi<'a>(
    mod_: &'a ast::Module,
    d: &'a mut Diags,
    path: &str,
    require_main: bool,
    extras: Vec<ExtraMod<'a>>,
    path_canon: HashMap<String, String>,
    entry_canon: &str,
    target: Option<String>,
    freestanding: bool,
) -> Sema<'a> {
    let mut s = Sema::new(mod_, d, path, require_main, Some(entry_canon.to_string()), target, freestanding);
    s.extras = extras;
    s.path_canon = path_canon;
    s.run();
    s
}

/// X-P1-4：查找 C.bind 头文件。
/// 搜索顺序：入口文件所在目录 → 当前工作目录 → axc 同目录的 axc/ 标准库目录。
fn find_bound_header(header_name: &str, entry_path: &str) -> Option<std::path::PathBuf> {
    let candidates: Vec<std::path::PathBuf> = vec![
        // 入口文件所在目录
        std::path::Path::new(entry_path)
            .parent()
            .unwrap_or(std::path::Path::new("."))
            .join(header_name),
        // 当前工作目录
        std::path::Path::new(".").join(header_name),
        // axc 同目录的 axc/ 标准库目录
        {
            let mut p = std::env::current_exe().ok()?;
            p.pop(); // exe 所在目录
            p.join("axc").join(header_name)
        },
    ];
    for cand in candidates {
        if cand.is_file() {
            return Some(cand);
        }
    }
    None
}
