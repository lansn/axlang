//! C11 代码生成（规格书 §12–§13）：AST + 语义槽 → 单个 C 翻译单元。
//!
//! 生成约定：
//!   * 类引用是 `T*`，类结构首两字段固定为 `vt` 与 `__tag`（前缀一致保证上转）。
//!   * 所有实例方法经 vtable 调用；vtable 条目首参 `void*`，避免函数指针类型不兼容。
//!   * 求值顺序：每个子表达式在生成时立即落临时变量，语句顺序即求值顺序。
//!   * 生成的 C 为纯 ASCII（非 ASCII 字符串字面量经 `cstr()` 转义为 `\xHH`），
//!     运行时按 UTF-8 输出，Windows 控制台代码页由 `axc/rtc/axrt.c` 的
//!     `ax_console_utf8()` 处理（仅交互式终端，见 README「Windows 中文显示」）。
//!
//! 分工：本文件是 `CodeGen` 主类（程序级结构、main 包装、运行时拼接）；
//! 语句级生成（含 try/catch/defer 展开）在 `codegen_fn.rs`，
//! 表达式级生成与 match 语句在 `codegen_expr.rs`。
//! 运行时库在仓库 `axc/rtc/axrt.{h,c}`，生成代码 `#include "axrt.h"` 并链接它。

mod codegen_expr;
mod codegen_fn;

use crate::frontend::ast::{self, BorrowKind, MethodKind};
use crate::sema::{
    ConstVal, MultiRecTransform, MutualRecTransform, Sema, TypeDef, STDLIB_MODULES,
};
use crate::types::*;
use std::collections::{HashMap, HashSet};
use std::cell::RefCell;
use std::rc::Rc;

pub const AX_OK: u32 = 1;
pub const AX_FAIL: u32 = 0;

/// 节点种类名，用于生成 `"0 /* kind */"` 式的调试注释。
pub fn kind_name(e: &ast::Expr) -> &'static str {
    match e {
        ast::Expr::IntLit { .. } => "IntLit",
        ast::Expr::FloatLit { .. } => "FloatLit",
        ast::Expr::DecLit { .. } => "DecLit",
        ast::Expr::BoolLit { .. } => "BoolLit",
        ast::Expr::NullLit => "NullLit",
        ast::Expr::StrLit { .. } => "StrLit",
        ast::Expr::Path { .. } => "Path",
        ast::Expr::This => "This",
        ast::Expr::ScopeRes { .. } => "ScopeRes",
        ast::Expr::TupleLit { .. } => "TupleLit",
        ast::Expr::ArrayLit { .. } => "ArrayLit",
        ast::Expr::BraceLit { .. } => "BraceLit",
        ast::Expr::Call { .. } => "Call",
        ast::Expr::MethodCall { .. } => "MethodCall",
        ast::Expr::FieldAccess { .. } => "FieldAccess",
        ast::Expr::SafeAccess { .. } => "SafeAccess",
        ast::Expr::SafeCall { .. } => "SafeCall",
        ast::Expr::Index { .. } => "Index",
        ast::Expr::Unary { .. } => "Unary",
        ast::Expr::AddrOf { .. } => "AddrOf",
        ast::Expr::Deref { .. } => "Deref",
        ast::Expr::Binary { .. } => "Binary",
        ast::Expr::Ternary { .. } => "Ternary",
        ast::Expr::Coalesce { .. } => "Coalesce",
        ast::Expr::Range { .. } => "Range",
        ast::Expr::Try { .. } => "Try",
        ast::Expr::Throw { .. } => "Throw",
        ast::Expr::New { .. } => "New",
        ast::Expr::If(_) => "IfExpr",
        ast::Expr::AnonFunc { .. } => "AnonFunc",
        ast::Expr::IsType { .. } => "IsType",
        ast::Expr::GlobalRef { .. } => "GlobalRef",
        ast::Expr::AlignOf { .. } => "AlignOf",
        ast::Expr::SizeOf { .. } => "SizeOf",
        ast::Expr::OffsetOf { .. } => "OffsetOf",
        ast::Expr::BlockLit { .. } => "BlockLit",
        ast::Expr::ChanRecv { .. } => "ChanRecv",
        ast::Expr::ChanSend { .. } => "ChanSend",
        /// P6 异步编程：`await expr`
        ast::Expr::Await { .. } => "Await",
        ast::Expr::StaticAssert { .. } => "StaticAssert",
        ast::Expr::ArrayTypeLit { .. } => "ArrayTypeLit",
        ast::Expr::Match(_) => "Match",
    }
}

/// 判断 C 类型串是否为聚合按值类型（extern 原型发射启发式用）。
/// ax 结构体按值映射（string→ax_str、decimal→ax_decimal）与 C 库头真实
/// 签名冲突风险高（如 puts(string) vs puts(const char*)）；指针形式
/// （ax_str*）是标量语义，不算聚合。
pub fn ct_is_aggregate(ct: &str) -> bool {
    let t = ct.trim();
    t.starts_with("struct ") || (t.starts_with("ax_") && !t.ends_with('*'))
}

/// A3 函数属性 → C 前缀。属性经生成文件顶部的 `AX_ATTR` 宏守卫发射
/// （gcc/clang 展开为 __attribute__，严格 C11 编译器展开为空仍可编译）。
/// 返回形如 `AX_ATTR((cold, noinline)) ` 的前缀串（含尾空格），无属性为空。
/// 注意：@inline 仅映射 always_inline 属性，**不加 C `inline` 关键字**——
/// C99 的 inline 定义不产生外部符号；always_inline 属性单独即可强制内联。
pub fn fn_attr_prefix(attrs: Option<&crate::sema::FnAttrs>) -> String {
    let Some(a) = attrs else {
        return String::new();
    };
    let mut parts: Vec<String> = Vec::new();
    if a.weak {
        parts.push("weak".to_string());
    }
    if a.cold {
        parts.push("cold".to_string());
    }
    if a.noinline {
        parts.push("noinline".to_string());
    }
    if a.inline {
        parts.push("always_inline".to_string());
    }
    if let Some(sec) = &a.section {
        parts.push(format!("section(\"{}\")", sec.replace('"', "\\\"")));
    }
    let mut out = String::new();
    if !parts.is_empty() {
        out.push_str(&format!("AX_ATTR(({})) ", parts.join(", ")));
    }
    out
}

/// 剥离 std 模块类的 reg_name 前缀：`"std.html.template__Template"` → `"Template"`。
/// precompile TU（入口视角）的类以裸名注册，生成的符号（方法/虚表/ctor）不含前缀；
/// 用户 TU（extras 视角）的类 reg_name 带 canon 前缀。C 名必须与预编译 .o 中的
/// 全局符号一致，否则链接报 undefined reference。规则：前缀含 `.`（canon 多段，
/// 即 std/os 库模块）才剥；用户模块 canon 是文件 stem（单段，如 "utils"），
/// 保留前缀以维持跨模块符号隔离。
fn strip_std_prefix(name: &str) -> &str {
    if let Some(pos) = name.find("__") {
        let prefix = &name[..pos];
        if prefix.contains('.') {
            return &name[pos + 2..];
        }
    }
    name
}

/// A4 变量属性 `@volatile` → C 类型限定符前缀。
/// `volatile` 是 C11 **标准关键字**（非 GNU 扩展），因此不走 `AX_ATTR` 宏守卫，
/// 直接拼在 C 类型前。返回 `"volatile "`（含尾空格）或空串。
/// 语义：加在被指向数据/对象上（与 `@mmio` 的 `(*(volatile T*)(addr))` 一致），
/// 适用于外设寄存器、中断/线程共享标志等禁止编译器缓存优化的场景。
/// 合法用法必须无参数（`@volatile`）；带参数由 sema 报错，这里保守忽略。
pub fn var_volatile_qual(attrs: &[crate::frontend::ast::Attr]) -> &'static str {
    if attrs
        .iter()
        .any(|a| a.name == "volatile" && a.args.is_empty())
    {
        "volatile "
    } else {
        ""
    }
}

/// A5 变量属性 `@threadLocal` → C 存储类前缀。
/// `_Thread_local` 是 C11 **标准关键字**（非 GNU 扩展），不走 `AX_ATTR` 宏守卫。
/// 返回 `"_Thread_local "`（含尾空格）或空串。
/// C11 规则：`_Thread_local` 可与 static 组合用于文件作用域与块作用域；
/// 块作用域的每个线程首次执行到声明时初始化一次、各线程独立副本。
/// 发射方负责补 `static`（文件作用域本就 static；块作用域必须 static）。
/// 合法用法必须无参数（`@threadLocal`）；带参数由 sema 报错，这里保守忽略。
pub fn var_thread_local_prefix(attrs: &[crate::frontend::ast::Attr]) -> &'static str {
    if attrs
        .iter()
        .any(|a| a.name == "threadLocal" && a.args.is_empty())
    {
        "_Thread_local "
    } else {
        ""
    }
}

/// 把任意标识符/文件名压成合法的 C 标识符片段。
/// C 标识符不能以数字开头（`01_hello.ax` → `01_hello__main`），以数字开头时补 `_`。
pub fn san(s: &str) -> String {
    let mut out = String::new();
    for ch in s.chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' {
            out.push(ch);
        } else {
            out.push('_');
        }
    }
    if out.is_empty() {
        return "_".to_string();
    }
    let first = out.as_bytes()[0];
    if first.is_ascii_digit() {
        return format!("_{}", out);
    }
    out
}

/// 把 UTF-8 文本写成 C 字符串字面量（非 ASCII 一律 `\ooo` 八进制转义）。
///
/// 用八进制而非十六进制：C 的 `\x` 是**贪婪**的，`"\xe8\xa1\x8c1"` 会把
/// `\x8c1` 读成一个十六进制转义（0x8c1，越界）。中文后面紧跟 ASCII 数字或
/// a–f 时就会静默损坏（例：`"行1"`）。八进制固定吃 3 位，后随任何字符都安全。
pub fn cstr(text: &str) -> String {
    let mut out = String::from("\"");
    for b in text.as_bytes() {
        match *b {
            0x22 => out.push_str("\\\""),
            0x5C => out.push_str("\\\\"),
            0x0A => out.push_str("\\n"),
            0x09 => out.push_str("\\t"),
            0x0D => out.push_str("\\r"),
            32..=126 => out.push(*b as char),
            _ => out.push_str(&format!("\\{:03o}", b)),
        }
    }
    out.push('"');
    out
}

/// 浮点最短往返表示：无小数点/指数时补 `.0`。
pub fn float_repr(f: f64) -> String {
    if f.is_nan() {
        return "nan".to_string();
    }
    if f.is_infinite() {
        return if f > 0.0 { "inf" } else { "-inf" }.to_string();
    }
    let s = format!("{}", f);
    if s.contains('.') || s.contains('e') {
        s
    } else {
        s + ".0"
    }
}

/// 运行时类型标签：基础类型 1–14，复合类型 1000 + fnv1a32(canonical) % 100000。
/// 注意：这里刻意用不带 namer 的 canonical——具名类型须落到数字 id，
/// 否则跨编译单元的标签对不上；改动会破坏 ABI 兼容。
pub fn tag_of(ty: &Ty) -> u32 {    match &**ty {
        TyS::Bool => 1,
        TyS::Int(bits, signed) => {
            if *bits == 64 {
                if *signed {
                    2
                } else {
                    10
                }
            } else {
                match (bits, signed) {
                    (8, true) => 3,
                    (8, false) => 11,
                    (16, true) => 4,
                    (16, false) => 12,
                    (32, true) => 9,
                    (32, false) => 13,
                    _ => 1000 + fnv1a32(&canonical(ty, None)) % 100000,
                }
            }
        }
        TyS::Float => 6,
        TyS::Float32 => 15,
        TyS::Decimal => 7,
        TyS::Str => 14,
        // 数组/映射：返回基于元素/值类型的标签，供 xml_marshal_box 等 C 层函数识别
        // tag 20-24：原始数组元素类型（int[], uint64[], float[], bool[], string[]）
        // tag 30：map（primitive values，如 map<string,int>）
        // tag 40-44：嵌套数组，元素是 ax_arr 结构体（如 int[][]），内层 tag = outer_tag - 20
        // tag 45：嵌套数组，元素是 ax_arr 且内层也是嵌套复合类型（如 int[][][]）
        // tag 46：嵌套数组，元素是 ax_map 结构体
        // tag 50-54：map 值是 ax_arr 结构体（如 map<string,int[]>），内层 tag = outer_tag - 30
        // tag 55：map 值是 ax_arr 且内层也是嵌套复合类型（如 map<string,int[][]>）
        // tag 56：map 值是 ax_map 结构体
        TyS::Array(elem, _) => match &**elem {
            TyS::Int(64, true)  => 20,  // int[]
            TyS::Int(64, false) => 21,  // uint64[]
            TyS::Float          => 22,  // float[]
            TyS::Bool           => 23,  // bool[]
            TyS::Str            => 24,  // string[]
            TyS::Array(_, _)    => 40,  // 元素是 ax_arr（如 int[][]），C 层按 sizeof(ax_arr) 步长
            TyS::Map(_, _)      => 46,  // 元素是 ax_map
            _                   => 1000 + fnv1a32(&canonical(ty, None)) % 100000,
        },
        TyS::Map(_, v) => match &**v {
            TyS::Array(_, _)    => 50,  // 值是 ax_arr（如 map<string,int[]>），C 层按 sizeof(ax_arr) 步长
            TyS::Map(_, _)      => 56,  // 值是 ax_map
            _                   => 30,  // map<K, V> primitive values
        },
        _ => 1000 + fnv1a32(&canonical(ty, None)) % 100000,
    }
}

// ---------------------------------------------------------------- CodeGen
/// 程序级 C 生成器：类型/类/接口定义、vtable、函数声明与定义、
/// main 包装（含 `ax_console_utf8()` 初始化）、运行时拼接。
/// `tmp_n` 为临时变量编号；`emitted` 去重已生成 C 定义的类型。
pub struct CodeGen<'s, 'a> {
    pub s: &'s Sema<'a>,
    /// 当前生成中的单态化实例号（槽表键的高 32 位；0 = 非泛型世界）
    pub cur_inst: u32,
    pub path: String,
    /// 入口文件模块前缀：取文件名 stem（sanitized）。入口文件顶层符号（cur_mod_prefix=None）
    /// 在 C 层需加此前缀，避免与 wrapper 生成的 `main` 符号冲突。
    pub module_prefix: String,
    /// 产物类型："exe"（默认）或 "shared"。shared 模式下跳过 gen_main_wrapper，
    /// 并给导出函数加 `ax_export_` 前缀。
    pub kind: String,
    pub emitted: HashSet<Ty>,
    pub emitted_defs: HashSet<u32>,
    /// 已生成胖指针 / vtable 类型的泛型接口实例：(接口 id, 类型实参)。
    pub emitted_iface_inst: HashSet<(u32, Vec<Ty>)>,
    /// 已 emit 到 type_defs 的接口 C 类型名（如 `Iface_Shape`）。
    /// `need_iface_inst` 与 `need_typedef` 的 interface 分支是两条独立路径，
    /// 同一接口可能两边都走到；若不去重会生成重复 typedef，C 报
    /// `redefinition of 'struct Iface_X_VT'`。此处按最终 C 名做最后一道去重。
    pub emitted_iface_defs: HashSet<String>,
    pub type_defs: Vec<String>,
    pub forward: Vec<String>,
    pub fn_decls: Vec<String>,
    /// 函数体生成期间临时派生的文件级定义（如 `Sort(cmp)` 的 qsort 适配器），
    /// 拼接时排在 fns 之后（其引用的 axfn_/元素类型定义在 type_defs，先于此处）。
    pub extra_fns: Vec<String>,
    /// `free(x)` 的类型专用释放函数：类型键（TyS 的 Debug 形式）→ C 函数名。
    /// 同名函数只生成一次，供同一 TU 内多处 free 复用。
    pub drop_names: HashMap<String, String>,
    /// 释放函数体（定义），拼接时排在 fns 之后；原型已随 fn_decls 先出。
    pub drop_fns: Vec<String>,
    /// 入口文件中 data 字段指向静态数组（而非堆）的动态数组全局名。
    /// 此类全局在程序退出清理时不得 ax_free(data)，否则会非法释放静态内存。
    pub static_data_globals: HashSet<String>,
    /// 入口文件全局变量的运行时初始化语句（如 `t = ax_now_ms();`）。
    /// 由 gen_globals 收集（init_c 为 None 但 init_expr 为 Some 的情况），
    /// 在 gen_main_wrapper 中在用户 main 调用之前执行，确保全局变量在
    /// 用户代码运行前已被正确初始化（如 time.now() 返回当前时间戳而非 0）。
    pub global_init_stmts: Vec<String>,
    pub tmp_n: u32,
    /// 泛型类型擦除映射：typedef id → 共享类名。仅对“所有字段均可擦除为引用类型”
    /// 的泛型实例化类生效（如 `Box<int>` → `Box_ref`），用于合并重复的 struct/方法/vtable。
    pub erased_map: HashMap<u32, String>,
    /// 已为其生成完整 C 代码（struct/方法/vtable）的共享类名集合，避免重复生成。
    pub emitted_shared: HashSet<String>,
    /// 共享库模式下收集的导出函数 C 名，用于生成链接器导出列表。
    pub export_names: Vec<String>,
    /// 跳过标准库模块（STDLIB_MODULES）的 C 代码生成。
    /// 为 true 时，标准库函数的定义将由预编译的 .o 文件提供，避免与 unit.c 重复定义。
    pub skip_stdlib: bool,
    /// 当 skip_stdlib=true 且此字段为 Some 时，仅为指定的标准库模块生成 C 代码，
    /// 用于预编译单个标准库模块为独立的 .o 文件。None 表示跳过所有标准库模块。
    pub compile_stdlib_mod: Option<String>,
    /// freestanding/bare metal 目标：生成节区控制、中断向量表、链接器脚本
    pub freestanding: bool,
    /// 目标平台：arm / x86_64 / riscv 等，决定链接器脚本 MEMORY 地址
    pub target: Option<String>,
    /// P2-2 栈溢出检测：--stack-check 开启时用户函数 prologue 插桩 ax_stack_check_point
    pub stack_check: bool,
    /// 栈使用量上限（字节，0 = 运行时默认 1 MiB）
    pub stack_limit: u64,
    /// C2 测试框架：axc test 模式——生成测试 runner 替代用户 main
    pub test_mode: bool,
    /// `--debug-info`：生成 `#line` 指令将 ax 源码行号映射到生成的 C，
    /// 配合 gcc `-g` 使 gdb/lldb 能直接显示 ax 源码、断点、单步（P1-6）
    pub debug_info: bool,
    /// P3 函数重载优化：fn_name_idx 结果缓存，fid → 已 mangle 的 C 符号名。
    /// 避免同一函数在多处调用点重复计算 overload_suffix + mangle_ty。
    pub fn_name_cache: RefCell<HashMap<usize, String>>,
}

impl<'s, 'a> CodeGen<'s, 'a> {
    /// 槽表键控读取：按当前实例号取（与 Sema::skey 同一公式）。
    pub fn slot(&self, id: &u32) -> Option<&crate::sema::Slot> {
        let k = ((self.cur_inst as u64) << 32) | *id as u64;
        self.s.slots.get(&k)
    }

    pub fn new(s: &'s Sema<'a>, path: &str, kind: &str) -> Self {
        // 入口文件模块前缀取文件名 stem（sanitized），用于 C 层符号前缀。
        let module_prefix = std::path::Path::new(path)
            .file_stem()
            .map(|x| san(x.to_string_lossy().as_ref()))
            .unwrap_or_else(|| "unit".to_string());
        CodeGen {
            s,
            path: path.to_string(),
            module_prefix,
            kind: kind.to_string(),
            cur_inst: 0,
            emitted: HashSet::new(),
            emitted_defs: HashSet::new(),
            emitted_iface_inst: HashSet::new(),
            emitted_iface_defs: HashSet::new(),
            type_defs: Vec::new(),
            forward: Vec::new(),
            fn_decls: Vec::new(),
            extra_fns: Vec::new(),
            drop_names: HashMap::new(),
            drop_fns: Vec::new(),
            static_data_globals: HashSet::new(),
            global_init_stmts: Vec::new(),
            tmp_n: 0,
            erased_map: HashMap::new(),
            emitted_shared: HashSet::new(),
            export_names: Vec::new(),
            skip_stdlib: false,
            compile_stdlib_mod: None,
            freestanding: false,
            target: None,
            stack_check: false,
            stack_limit: 0,
            test_mode: false,
            debug_info: false,
            fn_name_cache: RefCell::new(HashMap::new()),
        }
    }

    // ------------------------------------------------------------ 类型

    pub fn def_of(&self, defid: &DefId) -> Option<&'s TypeDef> {
        match defid {
            DefId::Id(i) => self.s.typedefs.get(*i as usize),
            DefId::Name(_) => None,
        }
    }

    // ------------------------------------------------------------ 释放帮助函数

    /// 该类型能否释放：string / 数组 / map / object / class 实例 / queue /
    /// thread / File 句柄（与 sema `freeable_ty` 一致）。string 由运行时
    /// 登记表兜底，释放字面量/视图退化为空操作。queue/thread/File 在
    /// C 层均为指针句柄，drop 时分别调 ax_queue_close / ax_thread_join /
    /// ax_file_close_ref，释放后置 NULL，重复 drop 退化为空操作。
    pub fn drop_supported(&self, ty: &Ty) -> bool {
        match &**ty {
            TyS::Str | TyS::Nullable(_) | TyS::Array(..) | TyS::Slice(_) | TyS::Map(..) | TyS::Object | TyS::Error | TyS::Result(_) | TyS::Drop(_) | TyS::Union(_) => true,
            TyS::Named(DefId::Name(n), _) => match *n {
                "queue" | "thread" | "File" | "Handle" => true,
                _ => false,
            },
            TyS::Named(DefId::Id(id), _) => self
                .s
                .typedefs
                .get(*id as usize)
                .map_or(false, |d| d.kind == "class" || d.kind == "interface"),
            _ => false,
        }
    }

    /// 按类型生成（并缓存）释放函数，返回其 C 名；不可释放类型返回 None。
    ///
    /// 生成的函数签名统一为 `static void ax_drop_N(T* v)`，调用侧传 `&变量`：
    /// string 走 `ax_str_free`（登记表判定，字面量/视图空操作），数组释放
    /// `data`（元素若本身可释放则逐个递归），map 先深释放 string 键值缓冲区
    /// 再 `ax_map_free`，object 走 `ax_box_free`，class 实例释放整块。释放后
    /// 把指针/长度清零——重复调用退化为对 NULL 的空操作。
    pub fn drop_helper(&mut self, ty: &Ty) -> Option<String> {
        if !self.drop_supported(ty) {
            return None;
        }
        let key = format!("{:?}", &**ty);
        if let Some(n) = self.drop_names.get(&key) {
            return Some(n.clone());
        }
        let name = format!("ax_drop_{}", self.drop_names.len() + 1);
        // 先登记名字再生成函数体：数组元素类型可能是自身（如 array<array<T>>），
        // 递归调用要靠这条占位拿到同一个函数名，否则会无限展开。
        self.drop_names.insert(key, name.clone());
        let ct = self.ct(ty);
        self.fn_decls
            .push(format!("static void {}({}* v);", name, ct));
        let body = self.drop_body(ty);
        self.drop_fns
            .push(format!("static void {}({}* v) {{\n{}}}", name, ct, body));
        Some(name)
    }

    /// 按类型生成（并缓存）深拷贝函数，返回其 C 名；Phase 2 仅覆盖 array。
    /// 生成的签名 `static ax_arr ax_adup_N(const ax_arr* v)`：复制数据缓冲，
    /// string 元素逐个 ax_str_dup、嵌套数组递归深拷贝——目标数组独有全部
    /// 缓冲，源数组 drop 不影响副本。map 的内部哈希存储克隆留给 Phase 3。
    pub fn dup_helper(&mut self, ty: &Ty) -> Option<String> {
        let elem = match &**ty {
            // 仅变长数组需要深拷贝；定长数组（[N]T）内嵌存储，
            // struct 拷贝本身即是深拷贝，无需助手
            TyS::Array(elem, None) => elem.clone(),
            _ => return None,
        };
        let key = format!("dup:{:?}", &**ty);
        if let Some(n) = self.drop_names.get(&key) {
            return Some(n.clone());
        }
        let name = format!("ax_adup_{}", self.drop_names.len() + 1);
        self.drop_names.insert(key, name.clone());
        let etc = self.ct(&elem);
        // 元素深拷贝语句：string / 嵌套数组递归；其余按值类型已随 memcpy 复制
        let elem_dup = if matches!(&*elem, TyS::Str) {
            Some(format!(
                "    (({0}*)r.data)[i] = ax_str_dup((({0}*)r.data)[i]);",
                etc
            ))
        } else if matches!(&*elem, TyS::Array(..)) {
            self.dup_helper(&elem).map(|h| {
                format!("    (({0}*)r.data)[i] = {1}(&((({0}*)r.data)[i]));", etc, h)
            })
        } else {
            None
        };
        let elem_dup = elem_dup.unwrap_or_default();
        let decl = format!("static ax_arr {}(const ax_arr* v);", name);
        let body = format!(
            "static ax_arr {name}(const ax_arr* v) {{\n  ax_arr r; r.len = v->len; r.cap = v->len; r.data = NULL;\n  if (v->len > 0) {{\n    r.data = ax_alloc((int64_t)(v->len * (int64_t)sizeof({etc})));\n    memcpy(r.data, v->data, (size_t)(v->len * (int64_t)sizeof({etc})));\n    for (int64_t i = 0; i < v->len; i++) {{\n{elem_dup}\n    }}\n  }}\n  return r;\n}}",
        );
        self.fn_decls.push(decl);
        self.drop_fns.push(body);
        Some(name)
    }

    fn drop_body(&mut self, ty: &Ty) -> String {
        match &**ty {
            // string：交运行时登记表判定——在册堆缓冲区释放，字面量/视图空操作
            TyS::Str => "  ax_str_free(v);\n".to_string(),
            TyS::Array(elem, Some(n)) => {
                // 定长数组：元素若可释放则逐个 drop；数组本身内嵌存储，不 free data
                if let Some(h) = self.drop_helper(elem) {
                    let ect = self.ct(elem);
                    let mut s = String::new();
                    s.push_str(&format!(
                        "  {{ {0}* e = ({0}*)v; for (int64_t i = 0; i < {1}; i++) {{ {2}(&e[i]); }} }}\n",
                        ect, n, h
                    ));
                    s
                } else {
                    String::new()
                }
            }
            TyS::Array(elem, None) => {
                // 变长数组 T[]：ax_arr* 句柄，元素可释放则逐个 drop，再 free data
                let mut s = String::new();
                if let Some(h) = self.drop_helper(elem) {
                    let ect = self.ct(elem);
                    s.push_str(&format!(
                        "  if (v->data) {{ {0}* e = ({0}*)v->data; for (int64_t i = 0; i < v->len; i++) {1}(&e[i]); }}\n",
                        ect, h
                    ));
                }
                s.push_str("  ax_free(v->data); v->data = NULL; v->len = 0; v->cap = 0;\n");
                s
            }
            // slice<T>：与变长数组同款，data 为 heap 分配，离开作用域释放 data 缓冲。
            // 切片视图（arr[lo..hi] 不拥有数据）在移动后会被 emit_zero 置零，drop 退化为空操作。
            TyS::Slice(elem) => {
                let mut s = String::new();
                if let Some(h) = self.drop_helper(elem) {
                    let ect = self.ct(elem);
                    s.push_str(&format!(
                        "  if (v->data) {{ {0}* e = ({0}*)v->data; for (int64_t i = 0; i < v->len; i++) {1}(&e[i]); }}\n",
                        ect, h
                    ));
                }
                s.push_str("  ax_free(v->data); v->data = NULL; v->len = 0; v->cap = 0;\n");
                s
            }
            TyS::Map(kt, vt) => {
                // 键/值副本由 ax_map_free 释放；若键/值是 string，其字节缓冲区
                // 另经由登记表释放（字面量键自动空操作）。登记表使重复键缓冲区、
                // 二次 free 都安全。
                let mut s = String::new();
                if let Some(hk) = self.drop_helper(kt) {
                    let kct = self.ct(kt);
                    s.push_str(&format!(
                        "  for (int64_t i = 0; i < v->len; i++) {0}(({1}*)v->entries[i].k);\n",
                        hk, kct
                    ));
                }
                if let Some(hv) = self.drop_helper(vt) {
                    let vct = self.ct(vt);
                    s.push_str(&format!(
                        "  for (int64_t i = 0; i < v->len; i++) {0}(({1}*)v->entries[i].v);\n",
                        hv, vct
                    ));
                }
                s.push_str("  ax_map_free(v);\n");
                s
            }
            TyS::Object => "  if (*v) { ax_box_free(*v); *v = NULL; }\n".to_string(),
            // drop T*：离开作用域自动 ax_free 所持堆指针，置 NULL，重复 drop 空操作。
            TyS::Drop(_) => "  if (*v) { ax_free(*v); *v = NULL; }\n".to_string(),
            // 内建句柄类型（queue/thread/File）：C 层均为指针，drop 时调用
            // 对应的运行时释放函数并置 NULL，重复 drop 退化为空操作。
            TyS::Named(DefId::Name(n), _) => match *n {
                "queue" => "  if (*v) { ax_queue_close(*v); *v = NULL; }\n".to_string(),
                "thread" => "  if (*v) { ax_thread_join(*v); *v = NULL; }\n".to_string(),
                "File" => "  if (*v) { ax_file_close_ref(*v); *v = NULL; }\n".to_string(),
                "Handle" => "  if (*v) { ax_box_free(*v); *v = NULL; }\n".to_string(),
                _ => "  if (*v) { ax_free(*v); *v = NULL; }\n".to_string(),
            },
            // class 实例（Phase 3）：先递归 drop 引用型字段（string/数组/map/
            // 嵌套类实例/object——字段缓冲由赋值时深拷贝独占，见 assign_ast
            // 字段分支），再整块释放对象。多态场景（父类引用持子类对象）按
            // 静态类型 drop：子类自有堆字段不在静态字段集内（留待 vtable
            // 析构特性），对象块本身总是整块释放，不泄漏主体。
            // interface 引用持有 object box，走 ax_box_free 递归释放 box 内部
            // payload（string/嵌套 box 等），再释放 box 本身。
            TyS::Named(DefId::Id(id), _) => {
                let mut s = String::new();
                let td = self.s.typedefs.get(*id as usize).cloned();
                if let Some(td) = td {
                    if td.kind == "class" {
                        for (fname, ft) in self.flat_fields(&td) {
                            if let Some(h) = self.drop_helper(&ft) {
                                s.push_str(&format!(
                                    "  if (*v) {{ {0}(&((*v)->f_{1})); }}\n",
                                    h,
                                    san(&fname)
                                ));
                            }
                        }
                        s.push_str("  if (*v) { ax_free(*v); *v = NULL; }\n");
                    } else if td.kind == "interface" {
                        // interface 是胖指针 { obj, vt }，obj 持接口实现类的类实例（由
                        // ax_calloc 分配的原始结构体，而非 object box）；释放对象块本身，
                        // 再清空两字段，重复 drop 退化为空操作。（GAP #13 泛型接口）
                        s.push_str("  if ((*v).obj) { ax_free((*v).obj); (*v).obj = NULL; (*v).vt = NULL; }\n");
                    } else {
                        s.push_str("  if (*v) { ax_free(*v); *v = NULL; }\n");
                    }
                } else {
                    s.push_str("  if (*v) { ax_free(*v); *v = NULL; }\n");
                }
                s
            }
            // result<T>：tag == AX_OK 时释放内层值（若内层可释放）；
            // tag == AX_FAIL 时释放错误消息字符串（ax_err.msg 为 ax_str，
            // 可能是堆缓冲，ax_str_free 对字面量/视图退化为空操作）。
            // Void/Never 内层的 Result 被 typedef 为 void，无实际值，无需释放。
            TyS::Result(inner) => {
                if matches!(&**inner, TyS::Void | TyS::Never) {
                    return String::new();
                }
                let mut s = String::new();
                if let Some(h) = self.drop_helper(inner) {
                    s.push_str(&format!(
                        "  if (v->tag == {AX_OK}) {{ {h}(&v->u.ok); }}\n",
                    ));
                }
                s.push_str(&format!(
                    "  if (v->tag == {AX_FAIL}) {{ ax_str_free(&v->u.err.msg); }}\n",
                ));
                s
            }
            // error：ax_err 栈结构体本身不释放，仅释放其 .msg 字符串堆缓冲。
            // ax_str_free 对字面量/视图/已空字符串退化为空操作，安全无操作。
            TyS::Error => "  ax_str_free(&v->msg); v->msg = ax_str_empty();\n".to_string(),
            // Nullable<T>（axopt_T，栈上结构体 { uint8_t has; T v; }）：若 has，释放内层值。
            // 对 Nullable(Str) 即 ax_str_free(&v->v)；ax_str_free 幂等，若缓冲区已被
            // 他方（如 ca/tb 的拷贝）先释放，这里退化为空操作，不会双释放。
            TyS::Nullable(inner) => {
                let mut s = String::new();
                if let Some(h) = self.drop_helper(inner) {
                    s.push_str(&format!("  if (v->has) {{ {h}(&v->v); v->has = 0; }}\n"));
                }
                s
            }
            // P7 联合类型：按 tag 释放对应的成员字段，无需释放 union 本身（栈内嵌）。
            TyS::Union(members) => {
                let mut s = String::new();
                for (i, m) in members.iter().enumerate() {
                    if let Some(h) = self.drop_helper(m) {
                        let mct = self.ct(m);
                        s.push_str(&format!(
                            "  if (v->tag == {tag}u) {{ {h}(({mct}*)&v->u.v{idx}); }}\n",
                            tag = i as u32,
                            mct = mct,
                            idx = i,
                            h = h
                        ));
                    }
                }
                s
            }
            _ => "  if (*v) { ax_free(*v); *v = NULL; }\n".to_string(),
        }
    }

    pub fn cn(&self, ty: &Ty) -> String {
        let s = self.s;
        san(&canonical(ty, Some(&|d| s.namer_name(d))))
    }

    // ------------------------------------------------------------ 泛型类型擦除（GTS）

    /// 判断类型是否为“引用类型”：在 C 层均为指针（`void*` / `T*`），
    /// 可擦除为 `void*`，多种引用类型可共享同一套泛型代码。
    ///
    /// 注意：`string`（`ax_str`）在 C 层是按值传递的结构体，不是指针，
    /// `Nullable<T>`（`axopt_T`）也是结构体值，均不属于引用类型。
    pub fn is_ref_type(&self, ty: &Ty) -> bool {
        match &**ty {
            TyS::Object => true,
            TyS::Named(nm, _) => match nm {
                DefId::Name("queue") | DefId::Name("thread") | DefId::Name("File") | DefId::Name("Handle") => true,
                DefId::Id(i) => {
                    // class 实例：在 C 层为 T* 指针，可擦除为 void*。
                    // interface 在 C 层是胖指针结构体 { obj, vt }，按值传递，不是指针，
                    // 不应擦除为 void*。
                    self.s
                        .typedefs
                        .get(*i as usize)
                        .map(|d| d.kind == "class")
                        .unwrap_or(false)
                }
                _ => false,
            },
            TyS::ArenaRef(inner) => self.is_ref_type(inner),
            _ => false,
        }
    }

    /// 返回类型在 GTS 中的类别键：`ref`（引用类型，共享一套代码）或
    /// `i8/i16/i32/i64`（值类型，按大小分组共享）。返回 `None` 表示不可擦除。
    pub fn type_class_key(&self, ty: &Ty) -> Option<&'static str> {
        match &**ty {
            TyS::Int(bits, _) => match bits {
                8 => Some("i8"),
                16 => Some("i16"),
                32 => Some("i32"),
                _ => Some("i64"),
            },
            TyS::Float => Some("i64"),
            TyS::Float32 => Some("i32"),
            TyS::Decimal => Some("i64"),
            _ if self.is_ref_type(ty) => Some("ref"),
            _ => None,
        }
    }

    /// 若给定 class typedef 是“可擦除的泛型实例”（类名含 `$` 且所有字段均可擦除），
    /// 返回其共享类名；否则返回 `None`。
    ///
    /// 共享名规则：`{模板名}_{类别键}`，如 `Box_ref`、`Box_i64`、`Pair_i64`。
    pub fn shared_class_name(&self, d: &TypeDef) -> Option<String> {
        // 仅对泛型实例化后的类（名中含 '$'）考虑擦除
        if !d.name.contains('$') {
            return None;
        }
        // 所有字段必须可擦除
        let flats = self.flat_fields(d);
        if flats.iter().any(|(_, ft)| !self.is_ref_type(ft)) {
            return None;
        }
        // 从类名中提取类型实参，确定类别键
        // 类名形如 `Box$int`：取 '$' 后的第一段作为类型标识
        let suffix = d.name.split('$').nth(1).unwrap_or("");
        let key = if suffix.is_empty() {
            "ref"
        } else {
            // 尝试将后缀解析为具体类型，推断其类别键
            // 这里按保守策略：只要是引用类型相关后缀，统一用 "ref"
            // 值类型后缀（int/string 等）需更精确的类型环境，暂保守处理
            match suffix {
                "int" | "i64" | "i32" | "i16" | "i8" | "float" | "decimal" => {
                    // 值类型后缀：但字段全为引用类型，实际运行时仍为指针，用 ref
                    "ref"
                }
                "string" | "str" => "ref",
                _ => "ref",
            }
        };
        Some(format!("{}_g_{}", san(&d.name.split('$').next().unwrap_or(&d.name)), key))
    }

    /// 引用类型在 C 层均为指针，参数/返回值统一擦除为 `void*`，以便
    /// 可擦除泛型类的多个实例共享同一方法代码（GTS）。
    /// `erase` 为 true 时，仅对该类为可擦除泛型实例的成员方法生效。
    pub fn ct_conv(&mut self, ty: &Ty, erase: bool) -> String {
        if erase && self.is_ref_type(ty) {
            "void*".to_string()
        } else {
            self.ct(ty)
        }
    }

    /// 判断给定类是否为可擦除的泛型实例（GTS 共享目标）。
    pub fn is_erased_class(&self, owner_id: u32) -> bool {
        let od = &self.s.typedefs[owner_id as usize];
        od.kind == "class" && self.shared_class_name(od).is_some()
    }

    /// 将 `Ty` 映射为对应的 C 类型名字符串（如 `int64_t`、`ax_str`、`T*`、`ax_map`）。
    /// 该方法只做类型→C 类型名的映射，不负责 `need_typedef` 式的前置声明。
    pub fn ct(&mut self, ty: &Ty) -> String {
        self.need(ty);
        match &**ty {
            TyS::Bool => "bool".to_string(),
            TyS::Int(bits, signed) => {
                if *bits == 64 {
                    if *signed {
                        "int64_t".to_string()
                    } else {
                        "uint64_t".to_string()
                    }
                } else if *signed {
                    format!("int{}_t", bits)
                } else {
                    format!("uint{}_t", bits)
                }
            }
            TyS::Float => "double".to_string(),
            TyS::Float32 => "float".to_string(),
            TyS::Decimal => "ax_dec".to_string(),
            TyS::Str => "ax_str".to_string(),
            TyS::Void => "void".to_string(),
            TyS::Object => "ax_box*".to_string(),
            TyS::Error => "ax_err".to_string(),
            TyS::Range => "int64_t".to_string(),
            TyS::Never => "void".to_string(),
            TyS::Array(elem, len) => match len {
                None => "ax_arr".to_string(),
                Some(_) => {
                    let _ = elem;
                    format!("axfix_{}", self.cn(ty))
                }
            },
            /// P4-C：Slice<T> 在 C 层与 T[] 相同，均为 ax_arr（视图，不拥有底层数据）
            TyS::Slice(_) => "ax_arr".to_string(),
            /// 指针类型 `T*` 映射为 C 层 `T*`，如 `int64_t*`、`ax_str*`、`ax_box**`
            TyS::Ptr(inner) => format!("{}*", self.ct(inner)),
            TyS::Map(..) => "ax_map".to_string(),
            TyS::Tuple(_) => format!("axtup_{}", self.cn(ty)),
            TyS::Record(_) => format!("axrec_{}", self.cn(ty)),
            TyS::Func(..) => format!("axfn_{}", self.cn(ty)),
            TyS::Nullable(_) => format!("axopt_{}", self.cn(ty)),
            TyS::Result(_) => format!("axres_{}", self.cn(ty)),
            /// P7 联合类型 `A | B | C`：运行时带标签联合体 `Union_<hash>`。
            /// `need()` 已先生成 `typedef struct { uint8_t tag; union { ... } u; } Union_<hash>;`。
            TyS::Union(_) => format!("Union_{}", self.cn(ty)),
            // ArenaRef<T> 的 C 类型就是 T 的指针形态：class 实例本来就是
            // 指针（Node*），区域收养的正是这个指针；不再额外加 *。
            TyS::ArenaRef(inner) => self.ct(inner),
            // drop T* 的 C 类型就是 T* 本身（drop 是修饰符，不改变指针表示）。
            TyS::Drop(inner) => self.ct(inner),
            /// P6 异步编程：`Future<T>` 在 C 层映射为 `ax_future*`（opaque 句柄，定义在 axrt.h）。
            TyS::Future(_) => "ax_future*".to_string(),
            TyS::Enum(_) => "uint32_t".to_string(),
            TyS::Param(_) => "int64_t".to_string(),
            TyS::Meta(_) | TyS::ModuleT(_) => "int64_t".to_string(),
            TyS::Named(nm, args) => {
                match nm {
                    DefId::Name("Row") => return "ax_row".to_string(),
                    DefId::Name("File") => return "ax_file*".to_string(),
                    DefId::Name("Arena") => return "ax_arena*".to_string(),
                    DefId::Name("Rounding") => return "int32_t".to_string(),
                    DefId::Name("time") => return "int64_t".to_string(),
                    DefId::Name("thread") => return "ax_thread*".to_string(),
                    DefId::Name("queue") => return "ax_queue*".to_string(),
                    // 内建句柄类型为值类型（结构体），按值传递、C 层取地址后用
                    DefId::Name("Mutex") => return "ax_mutex".to_string(),
                    DefId::Name("RWMutex") => return "ax_rwmutex".to_string(),
                    DefId::Name("WaitGroup") => return "ax_waitgroup".to_string(),
                    DefId::Name("Once") => return "ax_once".to_string(),
                    DefId::Name("Semaphore") => return "ax_semaphore".to_string(),
                    DefId::Name("Channel") => return "ax_channel".to_string(),
                    _ => {}
                }
                match self.def_of(nm) {
                    None => "void*".to_string(),
                    Some(d) => {
                        let d = d.clone();
                        // DefId::Id 路径：按 typedef 名称映射内建句柄类型（值类型）
                        match d.name.as_str() {
                            "Mutex" => return "ax_mutex".to_string(),
                            "RWMutex" => return "ax_rwmutex".to_string(),
                            "WaitGroup" => return "ax_waitgroup".to_string(),
                            "Once" => return "ax_once".to_string(),
                            "Semaphore" => return "ax_semaphore".to_string(),
                            "Channel" => return "ax_channel".to_string(),
                            _ => {}
                        }
                        if d.kind == "class" {
                            format!("{}*", self.class_name(d.id, &d))
                        } else if d.kind == "interface" {
                            // interface 是胖指针 { obj, vt }（GAP #13）；泛型实例按类型实参单态化
                            //（如 `Iface_I_g_int`，与 `build_iface_vtables` 的结构体类名保持一致）
                            format!("Iface_{}", self.iface_base_name(d.id, &d, args))
                        } else if d.kind == "enum" {
                            // enum 在 C 层为 uint32_t，无 typedef
                            "uint32_t".to_string()
                        } else {
                            self.struct_name(d.id, &d)
                        }
                    }
                }
            }
            _ => "int64_t".to_string(),
        }
    }

    /// 将类 typedef 映射为 C 类型名。若类是可擦除泛型实例（GTS），返回共享名（如 `Box_ref`）；
    /// 否则返回模板名（泛型模板追加 `_g` 后缀，如 `Box_g`），普通类返回原名。
    /// 会加上所属模块前缀（如 `std_encoding_pem__Block`），避免不同模块同名类在 C 层重定义。
    pub fn class_name(&self, id: u32, d: &TypeDef) -> String {
        // 泛型类型擦除：可擦除的泛型实例共用同一套 C 代码，类名使用共享名
        if let Some(shared) = self.shared_class_name(d) {
            return shared;
        }
        let mut base = san(strip_std_prefix(&d.name));
        if !d.generics.is_empty() {
            base += "_g";
        }
        // 加模块前缀，避免不同模块同名类在 C 层重定义（如 pem.Block 与 cipher.Block）
        if let Some(owner) = self.s.typedef_mod.get(id as usize).cloned().flatten() {
            let mod_prefix = san(strip_std_prefix(&owner));
            if !mod_prefix.is_empty() {
                return format!("{}__{}", mod_prefix, base);
            }
        }
        base
    }

    pub fn struct_name(&self, id: u32, d: &TypeDef) -> String {
        let base = san(strip_std_prefix(&d.name));
        // 加模块前缀，避免不同模块同名类在 C 层重定义
        if let Some(owner) = self.s.typedef_mod.get(id as usize).cloned().flatten() {
            let mod_prefix = san(strip_std_prefix(&owner));
            if !mod_prefix.is_empty() {
                return format!("{}__{}", mod_prefix, base);
            }
        }
        base
    }

    /// 将接口 typedef 及其类型实参映射为 C 层的“接口基名”（不含 `Iface_` 前缀和 `_VT` 后缀）。
    /// 无实参时返回 `I`；有实参时返回 `I_g_int` / `I_g_Str` 等（与 `cn` 的具名类型规则一致），
    /// 确保 ct()、胖指针组装、vtable 结构体类型与实例名完全对齐（GAP #13 泛型接口单态化）。
    /// 接口名会加上所属模块前缀，避免跨模块同名接口在 C 层冲突。
    fn iface_base_name(&self, id: u32, d: &TypeDef, args: &[Ty]) -> String {
        let mut base = san(strip_std_prefix(&d.name));
        // 加模块前缀，避免跨模块同名接口在 C 层冲突
        if let Some(owner) = self.s.typedef_mod.get(id as usize).cloned().flatten() {
            let mod_prefix = san(strip_std_prefix(&owner));
            if !mod_prefix.is_empty() {
                base = format!("{}__{}", mod_prefix, base);
            }
        }
        if args.is_empty() {
            base
        } else {
            let parts: Vec<String> = args.iter().map(|a| self.cn(a)).collect();
            format!("{}_g_{}", base, parts.join("_"))
        }
    }

    pub fn need(&mut self, ty: &Ty) {
        if self.emitted.contains(ty) {
            return;
        }
        let k: &TyS = ty;
        self.emitted.insert(ty.clone());
        match k {
            TyS::Bool
            | TyS::Int(..)
            | TyS::Float
            | TyS::Float32
            | TyS::Decimal
            | TyS::Str
            | TyS::Void
            | TyS::Object
            | TyS::Error
            | TyS::Range
            | TyS::Never
            | TyS::Param(_)
            | TyS::Meta(_)
            | TyS::ModuleT(_)
            | TyS::BuiltinT(_)
            | TyS::SuperT
            | TyS::Null
            | TyS::Enum(_)
            | TyS::Unknown
            | TyS::ConstInt(_) => {}
            /// P6 异步编程：`Future<T>` 需要递归处理内层类型
            TyS::Future(inner) => {
                self.need(inner);
            }
            TyS::Ptr(inner) => {
                self.need(inner);
            }
            TyS::Array(elem, len) => {
                self.need(elem);
                if let Some(n) = len {
                    let name = format!("axfix_{}", self.cn(ty));
                    let et = self.ct(elem);
                    self.type_defs
                        .push(format!("typedef struct {{ {} v[{}]; }} {};", et, n, name));
                }
            }
            TyS::Slice(elem) => {
                self.need(elem);
            } // P4-C：Slice 无 C 结构体定义（复用 ax_arr），仅确保元素类型被发射
            // drop 仅为指针修饰符，C 层复用内层类型，无需额外 typedef；仅确保内层类型被发射
            TyS::Drop(inner) => {
                self.need(inner);
            }
            TyS::Map(k2, v2) => {
                self.need(k2);
                self.need(v2);
            }
            TyS::Nullable(inner) => {
                self.need(inner);
                let name = format!("axopt_{}", self.cn(ty));
                let it = self.ct(inner);
                self.type_defs
                    .push(format!("typedef struct {{ uint8_t has; {} v; }} {};", it, name));
            }
            TyS::Result(inner) => {
                self.need(inner);
                let name = format!("axres_{}", self.cn(ty));
                // 当 inner 为 Void 或 Never 时，Result 无实际值，直接 typedef 为 void，避免生成非法的 `void ok` 字段
                if matches!(&**inner, TyS::Void | TyS::Never) {
                    self.type_defs.push(format!("typedef void {};", name));
                    return;
                }
                let row = matches!(&**inner, TyS::Named(DefId::Name("Row"), args) if args.is_empty());
                if row {
                    // 运行时已定义同形结构（axrt.h 的 ax_res_row）
                    self.type_defs.push(format!("typedef ax_res_row {};", name));
                    return;
                }
                let file_ = matches!(&**inner, TyS::Named(DefId::Name("File"), args) if args.is_empty());
                if file_ {
                    // 运行时已定义同形结构（axrt.h 的 ax_res_file）
                    self.type_defs.push(format!("typedef ax_res_file {};", name));
                    return;
                }
                let json_map = matches!(&**inner, TyS::Map(k, v)
                    if matches!(&**k, TyS::Str) && matches!(&**v, TyS::Object));
                if json_map {
                    // json.Parse 的返回形态：运行时已定义同形结构（axrt.h 的 ax_res_map）
                    self.type_defs.push(format!("typedef ax_res_map {};", name));
                    return;
                }
                let time_ = matches!(&**inner, TyS::Named(DefId::Name("time"), args) if args.is_empty());
                if time_ {
                    // time.Parse 的返回形态：运行时已定义同形结构（axrt.h 的 ax_res_time）
                    self.type_defs.push(format!("typedef ax_res_time {};", name));
                    return;
                }
                let it = self.ct(inner);
                self.type_defs.push(format!(
                    "typedef struct {{ uint8_t tag; union {{ {} ok; ax_err err; }} u; }} {};",
                    it, name
                ));
            }
            TyS::Tuple(elems) => {
                let mut fs = Vec::new();
                for (i, et) in elems.iter().enumerate() {
                    self.need(et);
                    fs.push(format!("  {} f{};", self.ct(et), i));
                }
                let name = format!("axtup_{}", self.cn(ty));
                self.type_defs
                    .push(format!("typedef struct {{\n{}\n}} {};", fs.join("\n"), name));
            }
            TyS::Record(fields) => {
                // record 是匿名 struct：键在类型里固定，同名同型的 record 共用一个 typedef
                let mut fs = Vec::new();
                for (key, ft) in fields {
                    self.need(ft);
                    fs.push(format!("  {} f_{};", self.ct(ft), san(key)));
                }
                if fs.is_empty() {
                    fs.push("  uint8_t _dummy;".to_string());
                }
                let name = format!("axrec_{}", self.cn(ty));
                self.type_defs
                    .push(format!("typedef struct {{\n{}\n}} {};", fs.join("\n"), name));
            }
            TyS::Func(ps, ret, va) => {
                for p in ps {
                    self.need(p);
                }
                self.need(ret);
                let name = format!("axfn_{}", self.cn(ty));
                let mut pnames: Vec<String> = ps.iter().map(|p| self.ct(p)).collect();
                if *va {
                    // 可变参数函数类型：C 函数指针末尾带 `...`；无固定参数时即 `(...)`
                    pnames.push("...".to_string());
                }
                let ps2 = if pnames.is_empty() {
                    "void".to_string()
                } else {
                    pnames.join(", ")
                };
                let retc = self.ct(ret);
                self.type_defs
                    .push(format!("typedef {} (*{})({});", retc, name, ps2));
            }
            TyS::ArenaRef(inner) => {
                self.need(inner);
            }
            /// P7 联合类型 `A | B | C`：运行时带标签联合体
            /// `typedef struct { uint8_t tag; union { T1 v0; T2 v1; ... } u; } Union_<hash>;`
            TyS::Union(members) => {
                for m in members {
                    self.need(m);
                }
                let mut fields = Vec::new();
                for (i, m) in members.iter().enumerate() {
                    fields.push(format!("  {} v{};", self.ct(m), i));
                }
                if fields.is_empty() {
                    fields.push("  uint8_t _dummy;".to_string());
                }
                let name = format!("Union_{}", self.cn(ty));
                self.type_defs.push(format!(
                    "typedef struct {{ uint8_t tag; union {{\n{}\n}} u; }} {};",
                    fields.join("\n"),
                    name
                ));
            }
            TyS::Named(nm, args) => {
                if matches!(nm, DefId::Name("Row" | "File" | "Arena" | "Rounding")) {
                    return;
                }
                if let Some(d) = self.def_of(nm) {
                    let d = d.clone();
                    // 泛型接口实例化（如 `I<int>`）：按 (接口, 实参) 生成胖指针类型与
                    // vtable 结构体类型，字段按类型实参替换后的接口方法签名生成，
                    // 避免把 `ax_str` 等非标量类型擦除为 `int64_t`（GAP #13）。
                    if d.kind == "interface" && !args.is_empty() {
                        self.need_iface_inst(&d, args);
                    }
                    self.need_typedef(&d);
                }
            }
        }
    }

    /// 为泛型接口的某个实例化（如 `I<int>`）生成胖指针类型与 vtable 结构体类型：
    ///
    ///   typedef struct Iface_I_g_int { void* obj; Iface_I_g_int_VT* vt; } Iface_I_g_int;
    ///   typedef struct Iface_I_g_int_VT {
    ///       int64_t (*getValue)(void*);
    ///       void (*setValue)(void*, int64_t);
    ///   } Iface_I_g_int_VT;
    ///
    /// 字段类型按类型实参替换后的接口方法签名生成，避免把 `ax_str` 等非标量类型
    /// 擦除为 `int64_t`，从而与实现类的真实函数指针类型匹配（GAP #13）。
    fn need_iface_inst(&mut self, d: &TypeDef, args: &[Ty]) {
        let base = self.iface_base_name(d.id, d, args);
        let iname = format!("Iface_{}", base);
        // 按最终 C 类型名去重：与 need_typedef 的 interface 分支共用同一集合，
        // 避免同名 Iface_X / Iface_X_VT 被 typedef 两次（C 层 redefinition）。
        if !self.emitted_iface_defs.insert(iname.clone()) {
            return;
        }
        let inst_key = (d.id, args.to_vec());
        if self.emitted_iface_inst.contains(&inst_key) {
            return;
        }
        self.emitted_iface_inst.insert(inst_key);

        // 接口类型形参 -> 类型实参替换映射（如 `I<T>` 中 T → int / string）
        let mut subst: HashMap<String, Ty> = HashMap::new();
        for ((gname, _), arg) in d.generics.iter().zip(args.iter()) {
            subst.insert(gname.clone(), arg.clone());
        }

        let entries = self.iface_entries(d);
        let mut fields = Vec::new();
        for (name, ret, ptys, fid) in &entries {
            let sub_ret = self.s.subst_ty(ret, &subst);
            let sub_params: Vec<Ty> = ptys
                .iter()
                .map(|p| self.s.subst_ty(p, &subst))
                .collect();
            // ref/borrow 修饰的参数：C 层多一层指针，VT 函数指针签名必须与
            // 实际实现函数一致。
            let f = &self.s.funcs[*fid];
            let borrows: Vec<Option<BorrowKind>> = f.params.iter().map(|p| p.2.clone()).collect();
            let mut ps = vec!["void*".to_string()];
            for (p, borrow) in sub_params.iter().zip(borrows.iter()) {
                let ct = self.ct_conv(p, false);
                let pt = match borrow {
                    Some(BorrowKind::Const) => format!("const {}*", ct),
                    Some(_) => format!("{}*", ct),
                    None => ct,
                };
                ps.push(pt);
            }
            fields.push(format!(
                "  {} (*{})({});",
                self.ct(&sub_ret),
                san(name),
                ps.join(", ")
            ));
        }
        if fields.is_empty() {
            fields.push("  uint8_t _empty;".to_string());
        }
        self.type_defs.push(format!(
            "typedef struct {0}_VT {{\n{1}\n}} {0}_VT;",
            iname,
            fields.join("\n")
        ));
        self.type_defs.push(format!(
            "typedef struct {0} {{\n  void* obj;\n  {0}_VT* vt;\n}} {0};",
            iname
        ));
    }

    /// 继承链上的字段按「父类在前」拉平（C 布局前缀兼容）。
    pub fn flat_fields(&self, d: &TypeDef) -> Vec<(String, Ty)> {
        let mut out = Vec::new();
        if let Some(p) = d.parent {
            if let Some(pd) = self.s.typedefs.get(p as usize) {
                out.extend(self.flat_fields(pd));
            }
        }
        for (fname, ft, _vis, _dflt) in &d.fields {
            out.push((fname.clone(), ft.clone()));
        }
        out
    }

    pub fn need_typedef(&mut self, d: &TypeDef) {
        if self.emitted_defs.contains(&d.id) {
            return;
        }
        self.emitted_defs.insert(d.id);
        if d.kind == "class" {
            // 泛型类型擦除（GTS）：可擦除的泛型实例共用共享类的 C 代码。
            // 第一个遇到的实例作为蓝本，生成完整 struct；后续实例仅生成 typedef 别名。
            if let Some(shared) = self.shared_class_name(d) {
                let inst_name = self.struct_name(d.id, &d);
                self.erased_map.insert(d.id, shared.clone());
                if self.emitted_shared.insert(shared.clone()) {
                    // 第一个实例：以共享名为结构体名生成完整 struct
                    let cname = shared.clone();
                    let flats = self.flat_fields(d);
                    let mut fs = vec![
                        format!("  {}_VT* vt;", cname),
                        "  uint32_t __tag;".to_string(),
                    ];
                    for (fname, ft) in &flats {
                        fs.push(format!("  {} f_{};", self.ct(ft), san(fname)));
                    }
                    if fs.len() == 2 {
                        fs.push("  uint8_t _dummy;".to_string());
                    }
                    self.type_defs.push(format!(
                        "typedef struct {} {{\n{}\n}} {};",
                        cname,
                        fs.join("\n"),
                        cname
                    ));
                } else {
                    // 后续实例：生成 typedef 别名
                    self.type_defs
                        .push(format!("typedef {} {};", shared, inst_name));
                }
                return;
            }
            // 字段先就位（值语义字段要求被依赖的 struct 已定义）
            let flats = self.flat_fields(d);
            for (_, ft) in &flats {
                self.need(ft);
            }
            let cname = self.struct_name(d.id, &d);
            let mut fs = vec![
                format!("  {}_VT* vt;", cname),
                "  uint32_t __tag;".to_string(),
            ];
            for (fname, ft) in &flats {
                fs.push(format!("  {} f_{};", self.ct(ft), san(fname)));
            }
            if fs.len() == 2 {
                fs.push("  uint8_t _dummy;".to_string());
            }
            self.type_defs.push(format!(
                "typedef struct {} {{\n{}\n}} {};",
                cname,
                fs.join("\n"),
                cname
            ));
        } else if d.kind == "struct" {
            for (_, ft, _, _) in &d.fields {
                self.need(ft);
            }
            let mut fs: Vec<String> = d
                .fields
                .iter()
                .enumerate()
                .map(|(i, (fname, ft, _, _))| {
                    let vol = if d.field_volatile.get(i).copied().unwrap_or(false) {
                        "volatile "
                    } else {
                        ""
                    };
                    // P0-8：位域成员生成 `Type name : N;`
                    match d.bit_widths.get(i).copied().flatten() {
                        Some(w) => format!("  {} {}f_{} : {};", self.ct(ft), vol, san(fname), w),
                        None => format!("  {} {}f_{};", self.ct(ft), vol, san(fname)),
                    }
                })
                .collect();
            if fs.is_empty() {
                fs.push("  uint8_t _dummy;".to_string());
            }
            // P0-5：@align(N) → 首个成员 _Alignas(N)（标准 C11 6.7.2.1）
            if let Some(al) = d.alignment {
                if let Some(first) = fs.first_mut() {
                    let body = first.trim_start().to_string();
                    *first = format!("  _Alignas({}) {}", al, body);
                }
            }
            // P0-7：union 生成 typedef union（字段访问语法与 struct 相同，
            // C 层成员共享同一存储）；struct 生成 typedef struct
            let kw = if d.is_union { "union" } else { "struct" };
            let body = format!(
                "typedef {} {{\n{}\n}} {};",
                kw,
                fs.join("\n"),
                self.struct_name(d.id, &d)
            );
            // P0-5：@packed → #pragma pack(push, 1)（标准 C 编译器通用 pragma，
            // 非 GNU 扩展；MSVC/GCC/Clang 均支持）
            if d.is_packed {
                self.type_defs.push("#pragma pack(push, 1)".to_string());
                self.type_defs.push(body);
                self.type_defs.push("#pragma pack(pop)".to_string());
            } else {
                self.type_defs.push(body);
            }
        } else if d.kind == "enum" {
            // enum 落成 uint32_t，无 typedef
        } else if d.kind == "interface" {
            // interface 落成胖指针：obj 指向实现类实例，vt 指向该 (类, interface)
            // 组合专属的 shim 虚表（GAP #13）。方法序 = all_iface_methods（自身在前、
            // extend 的追加在后），与 shim 初始化、调用点按字段名访问保持一致。
            let entries = self.iface_entries(&d);
            for (_, ret, ptys, _) in &entries {
                self.need(ret);
                for p in ptys {
                    self.need(p);
                }
            }
            let iname = format!("Iface_{}", self.iface_base_name(d.id, d, &[]));
            let mut lines: Vec<String> = Vec::new();
            for (name, ret, ptys, fid) in &entries {
                let mut ps = vec!["void*".to_string()];
                // ref/borrow 修饰的参数：C 层多一层指针，VT 函数指针签名必须与
                // 实际实现函数一致（如 `ref string` → `ax_str*`）。
                let f = &self.s.funcs[*fid];
                let borrows: Vec<Option<BorrowKind>> = f.params.iter().map(|p| p.2.clone()).collect();
                for (p, borrow) in ptys.iter().zip(borrows.iter()) {
                    let ct = self.ct_conv(p, false);
                    let pt = match borrow {
                        Some(BorrowKind::Const) => format!("const {}*", ct),
                        Some(_) => format!("{}*", ct),
                        None => ct,
                    };
                    ps.push(pt);
                }
                lines.push(format!(
                    "  {} (*{})({});",
                    self.ct_conv(ret, false),
                    san(name),
                    ps.join(", ")
                ));
            }
            if lines.is_empty() {
                lines.push("  uint8_t _empty;".to_string());
            }
            // 与 need_iface_inst 共用同一去重集合，避免同一接口 C 类型被 emit 两次。
            if self.emitted_iface_defs.insert(iname.clone()) {
                self.type_defs.push(format!(
                    "typedef struct {0}_VT {{\n{1}\n}} {0}_VT;",
                    iname,
                    lines.join("\n")
                ));
                self.type_defs.push(format!(
                    "typedef struct {0} {{\n  void* obj;\n  {0}_VT* vt;\n}} {0};",
                    iname
                ));
            }
        }
    }

    /// interface 的虚表条目（拉平 extends 链）：方法名 → (返回类型，参数类型，签名 fid)。
    pub fn iface_entries(&self, d: &TypeDef) -> Vec<(String, Ty, Vec<Ty>, usize)> {
        self.s
            .all_iface_methods(d.id)
            .into_iter()
            .map(|(name, fid)| {
                let f = &self.s.funcs[fid];
                (
                    name,
                    f.ret.clone(),
                    f.params.iter().map(|p| p.1.clone()).collect(),
                    fid,
                )
            })
            .collect()
    }

    // ------------------------------------------------------------ 入口

    /// 生成完整的 C 源码：前置声明所有 class/interface、生成 vtable、方法体、main 包装器，
    /// 最后拼接运行时库 `axrt.h`，输出可被 C11 编译器编译的纯 ASCII C 文件。
    pub fn run(&mut self) -> String {
        let s = self.s;
        // extern "C" 原型发射（A2 链接控制场景：用户 TU 调用 -l 外部库符号）。
        // gcc 14+ 把隐式函数声明当错误，纯标量签名的 extern 必须发射原型。
        // 两种情况跳过发射（调用点依赖库头已有声明）：
        // 1. stdlib 模块的 extern——签名与 axrt.h/axc_stdlib.h 存在 ax 层视角
        //    差异（ref 参数写成值），声明由库头提供；
        // 2. 签名含聚合按值类型（string→ax_str 等）——多为 libc 调用
        //    （puts(string) 的 ax 签名与 int puts(const char*) 冲突），发射
        //    会覆盖库头正确原型导致 C 编译失败。
        let extern_ids: Vec<usize> = (0..s.funcs.len())
            .filter(|&i| s.funcs[i].is_extern && s.funcs[i].owner.is_none())
            .filter(|&i| self.should_gen_func(i))
            // 标准库预编译（compile_stdlib_mod=Some）：extern "C" 全部是
            // axrt.h/axc_stdlib.h 的桥接声明，而 ax 层签名与库头存在系统性
            // 差异（int→int64_t、float→double、ref→按值），发射原型必与库头
            // 冲突。gen/*.c 已 include 两个库头，声明由库头提供，整体跳过。
            .filter(|_| self.compile_stdlib_mod.is_none())
            .collect();
        for fid in extern_ids {
            let f = &s.funcs[fid];
            // 3. 形参带 ref/borrow 修饰——ax 层类型按值表示（指针性在 borrow
            //    字段），发射出的按值原型会与库头指针形态（常带 volatile）
            //    冲突（atomic/io/sync 的 extern 均属此类）。此类 extern 依赖
            //    库头/链接方声明方可工作，跳过发射即可。
            if f.params.iter().any(|(_, _, b)| b.is_some()) {
                continue;
            }
            let ret_ct = self.ct(&f.ret);
            let param_cts: Vec<String> =
                f.params.iter().map(|(_, ty, _)| self.ct(ty)).collect();
            let agg = ct_is_aggregate(&ret_ct) || param_cts.iter().any(|t| ct_is_aggregate(t));
            if agg {
                continue;
            }
            // extern 调用点直接使用原始 C 函数名（不加 mangle），声明保持一致；
            // 参数名用 ax 层名字的 C 安全形式，匿名参数退化为无参命名
            let params: Vec<String> = f
                .params
                .iter()
                .enumerate()
                .map(|(idx, (name, _, _))| {
                    let nm = if name.is_empty() {
                        format!("a{}", idx)
                    } else {
                        self.pv(name)
                    };
                    format!("{} {}", param_cts[idx], nm)
                })
                .collect();
            self.forward
                .push(format!("{} {}({});", ret_ct, f.name, params.join(", ")));
        }
        // 前向声明所有 class 及其虚表（泛型模板不生成，只生成实例；
        // 可擦除的泛型实例已由 need_typedef 生成 typedef 别名，此处跳过）
        for d in &s.typedefs {
            if d.kind == "class" && d.generics.is_empty() {
                let n = self.struct_name(d.id, d);
                if let Some(shared) = self.shared_class_name(d) {
                    // 可擦除实例：生成共享名的 vtable 前向声明
                    self.forward
                        .push(format!("typedef struct {0}_VT {0}_VT;", shared));
                } else {
                    self.forward
                        .push(format!("typedef struct {0} {0};", n));
                    self.forward
                        .push(format!("typedef struct {0}_VT {0}_VT;", n));
                }
            }
            if d.kind == "interface" {
                let n = format!("Iface_{}", self.iface_base_name(d.id, d, &[]));
                self.forward
                    .push(format!("typedef struct {0}_VT {0}_VT;", n));
                self.forward
                    .push(format!("typedef struct {0} {0};", n));
            }
        }
        // 结构体 / 类体定义（泛型模板跳过）
        for d in &s.typedefs {
            if (d.kind == "class" || d.kind == "struct") && d.generics.is_empty() {
                let d = d.clone();
                self.need_typedef(&d);
            }
        }
        // interface 结构（即使没被当类型引用，(类, interface) shim 虚表也需要它）
        for d in &s.typedefs {
            if d.kind == "interface" {
                let d = d.clone();
                self.need_typedef(&d);
            }
        }
        // 收集所有用到的类型（泛型模板跳过——实例各自收集）
        for d in &s.typedefs {
            if (d.kind == "class" || d.kind == "struct") && d.generics.is_empty() {
                let d = d.clone();
                for (_, ft, _, _) in &d.fields {
                    self.need(ft);
                }
                if let Some(c) = d.ctors.values().next().copied() {
                    for (_, pt, _b) in self.s.funcs[c].params.clone() {
                        self.need(&pt);
                    }
                }
                let method_ids: Vec<usize> = d.methods.values().copied().collect();
                for fid in method_ids {
                    let f = &s.funcs[fid];
                    for (_, pt, _b) in f.params.clone() {
                        self.need(&pt);
                    }
                    let ret = f.ret.clone();
                    self.need(&ret);
                }
            }
        }
        for f in &s.funcs {
            if f.owner.is_some() {
                continue;
            }
            for (_, pt, _b) in f.params.clone() {
                self.need(&pt);
            }
            let ret = f.ret.clone();
            self.need(&ret);
        }
        let const_names: Vec<String> = s.consts.keys().cloned().collect();
        for n in &const_names {
            let c = s.consts[n].clone();
            let ty = c.ty.borrow().clone();
            self.need(&ty);
        }
        // 常量
        let consts_c = self.gen_consts();
        // 全局变量
        let globals_c = self.gen_globals();
        // 函数
        let mut fns: Vec<String> = Vec::new();
        let free_ids: Vec<usize> = (0..s.funcs.len())
            .filter(|&i| s.funcs[i].owner.is_none())
            // 泛型模板不生成（GX-01/02）：只生成单态化实例
            .filter(|&i| s.funcs[i].generics.is_empty())
            // extern "C" 函数不生成 C 定义，调用点直接使用原 C 函数名
            .filter(|&i| !s.funcs[i].is_extern)
            // 跳过标准库模块函数：定义由预编译的 .o 文件提供
            .filter(|&i| self.should_gen_func(i))
            .collect();
        for fid in free_ids {
            let cname = self.fn_name_idx(fid);
            if self.s.funcs[fid].attrs.iter().any(|a| a.name == "export") {
                self.export_names.push(cname.clone());
            }
            let func_c = self.gen_func(fid, cname, None);
            if self.debug_info {
                fns.push(format!(
                    "#line {} \"{}\"\n{}",
                    self.s.funcs[fid].tok.line, self.path, func_c
                ));
            } else {
                fns.push(func_c);
            }
        }
        let mut method_shared_done: HashSet<String> = HashSet::new();
        for d in &s.typedefs {
            if (d.kind == "class" || d.kind == "struct" || d.kind == "enum" || d.kind == "interface") && d.generics.is_empty() {
                // 可擦除的泛型实例：仅首个实例生成方法（使用共享名），其余跳过
                if let Some(shared) = self.shared_class_name(d) {
                    if !method_shared_done.insert(shared.clone()) {
                        continue;
                    }
                    // 首个实例：继续生成，但方法名会通过 class_name → 共享名
                }
                let d = d.clone();
                let debug_info = self.debug_info;
                let path = self.path.clone();
                fns.extend(self.gen_type_methods(&d, debug_info, &path));
            }
        }
        // P2 泛型方法实例：方法实例不在任何 typedef 的 methods 表里（同一
        // 方法名可有多个实例，虚表槽无法承载），按 func id 单独发射；
        // C 名走 fn_name_idx（`Holder__pick_int`，含实例 mangle 后缀）
        for i in 0..s.funcs.len() {
            let f = &s.funcs[i];
            if f.owner.is_none() || f.mangle.is_none() || !f.generics.is_empty() || f.is_extern {
                continue;
            }
            if self.skip_stdlib && !self.should_gen_func(i) {
                continue;
            }
            let d_id = f.owner.unwrap();
            let cname = self.fn_name_idx(i);
            let func_c = self.gen_func(i, cname, Some(d_id));
            if self.debug_info {
                fns.push(format!(
                    "#line {} \"{}\"\n{}",
                    self.s.funcs[i].tok.line, self.path, func_c
                ));
            } else {
                fns.push(func_c);
            }
        }
        // interface 默认方法（带方法体的）：只在被 shim 引用时才有意义，
        // 但统一生成声明 + 定义最简单——无 body 的纯声明不生成。
        // 扩展方法在 gen_type_methods 中单独生成独立 C 函数，此处需跳过以避免重复定义。
        for d in &s.typedefs {
            if d.kind == "interface" {
                // 标准库预编译时跳过接口默认方法生成：Comparable__compare、
                // Hashable__hash、Printable__toString 等在每个 stdlib 模块中都会
                // 生成相同签名的全局函数，全部链接时 multiple definition。
                // 这些默认实现仅在用户入口模块生成（static 链接，无冲突）。
                if self.compile_stdlib_mod.is_some() {
                    continue;
                }
                let d = d.clone();
                for (_, fid) in &d.methods {
                    if self.s.funcs[*fid].is_extension {
                        continue;
                    }
                    if self.s.funcs[*fid].body.is_some() {
                        let nm = format!(
                            "{}__{}",
                            self.class_name(d.id, &d),
                            san(&self.s.funcs[*fid].name)
                        );
                        let func_c = self.gen_func(*fid, nm, Some(d.id));
                        if self.debug_info {
                            fns.push(format!(
                                "#line {} \"{}\"\n{}",
                                self.s.funcs[*fid].tok.line, self.path, func_c
                            ));
                        } else {
                            fns.push(func_c);
                        }
                    }
                }
            }
        }
        // vtable 定义（含 (类, interface) shim 虚表）
        let mut vts = self.build_vtables();
        vts.extend(self.build_iface_vtables());
        let base = std::path::Path::new(&self.path)
            .file_name()
            .map(|x| x.to_string_lossy().to_string())
            .unwrap_or_default();
        let mut body: Vec<String> = Vec::new();
        body.push(format!(
            "/* generated by axc {} from {} -- do not edit */",
            option_env!("AXC_PKG_VERSION").unwrap_or(env!("CARGO_PKG_VERSION")),
            base
        ));
        body.push("#include \"axrt.h\"".to_string());
        body.push("#include \"axc_stdlib.h\"".to_string());
        body.push(String::new());
        // --debug-info：锚定 ax 源码文件，后续 #line 指令在此基础上映射行号
        if self.debug_info {
            let ax_file = self.path.clone();
            body.push(format!("#line 1 \"{}\"", ax_file));
        }
        // 历史行为（v0.9 起测试钉死）：forward 为空时也占一行，保持输出逐字节稳定
        body.push(String::new());
        // Phase 3：先预热全局清理用到的 drop helper——main 包装器在 drop_fns
        // 拼接之后才生成，若此时才创建 helper 会成为孤儿符号（ptr_ops_pass
        // 暴露：ax_drop_1 隐式声明）。提前调用 drop_helper 让 decl/body 落位。
        let _ = self.entry_global_cleanup_lines();
        body.push(self.forward.join("\n"));
        body.push(String::new());
        body.extend(self.type_defs.iter().cloned());
        body.push(String::new());
        body.extend(self.fn_decls.iter().cloned());
        body.push(String::new());
        body.extend(vts);
        body.push(String::new());
        body.extend(consts_c);
        body.push(String::new());
        body.extend(globals_c);
        body.push(String::new());
        body.extend(fns);
        body.extend(self.extra_fns.iter().cloned());
        body.extend(self.drop_fns.iter().cloned());
        body.push(String::new());
        // 共享库模式不生成 main 包装器；freestanding 模式生成复位入口+中断向量表
        if self.kind != "shared" {
            if self.freestanding {
                body.push(self.gen_freestanding_entry());
            } else {
                body.push(self.gen_main_wrapper());
            }
        }
        body.join("\n")
    }

    /// freestanding 入口：生成中断向量表 + 复位处理程序。
    /// 中断向量表放在 `.isr_vector` 节区，供 bootloader / 硬件在复位时读取。
    /// 复位处理程序初始化 .data/.bss 后调用 ax_main（用户 main）。
    fn gen_freestanding_entry(&mut self) -> String {
        let s = self.s;
        // P0-9：@interrupt ISR 列表（注册顺序 = 向量表槽位 16 起，最多 8 个）
        let isrs: Vec<String> = s
            .interrupt_funcs
            .iter()
            .take(8)
            .map(|&i| self.fn_name_idx(i))
            .collect();
        // 查找用户 main 函数
        let main_fid = s.funcs.iter().enumerate().find(|(_, f)| f.name == "main").map(|(i, _)| i);
        let main_call = match main_fid {
            Some(fid) => {
                let nm = self.fn_name_idx(fid);
                let np = s.funcs[fid].params.len();
                if np == 0 {
                    format!("  ax_main_ret = {}();", nm)
                } else {
                    format!("  ax_main_ret = {}(0, 0);", nm)
                }
            }
            None => "  /* no main found */".to_string(),
        };

        let mut out: Vec<String> = Vec::new();

        // ---------- 复位处理程序前置声明（供 ISR 向量表引用）----------
        out.push("void Reset_Handler(void);".to_string());
        // P0-9：@interrupt ISR 前置声明（供向量表取地址；签名已校验为 void(void)）
        for isr in &isrs {
            out.push(format!("void {}(void);", isr));
        }
        out.push(String::new());

        // ---------- 中断向量表（.isr_vector 节区）----------
        out.push("/* ===== 中断向量表（ISR Vector Table）===== */".to_string());
        out.push(r#"__attribute__((section(".isr_vector")))
const void* const __isr_vector[] = {"#.to_string());
        out.push("  /* 0: 初始栈顶 */".to_string());
        out.push("  (void*)0x2000FFFC,".to_string()); // RAM 顶部，示例值
        out.push("  /* 1: 复位处理程序 */".to_string());
        out.push("  (void*)Reset_Handler,".to_string());
        out.push("  /* 2-15: NMI, HardFault, MemManage, BusFault, UsageFault, 保留 */".to_string());
        out.push("  (void*)0, (void*)0, (void*)0, (void*)0,".to_string());
        out.push("  (void*)0, (void*)0, (void*)0, (void*)0,".to_string());
        out.push("  (void*)0, (void*)0, (void*)0, (void*)0,".to_string());
        out.push("  /* 16+: 外部中断，@interrupt 标记的 ISR 按注册顺序填入 */".to_string());
        for isr in &isrs {
            out.push(format!("  (void*){},", isr));
        }
        for _ in isrs.len()..8 {
            out.push("  (void*)0,".to_string());
        }
        out.push("};" .to_string());
        out.push(String::new());

        // ---------- 软中断服务程序弱定义----------
        out.push("/* ===== 弱中断服务程序（可被用户覆盖）===== */".to_string());
        out.push("__attribute__((weak)) void __irq_handler(void) { /* 默认什么都不做 */ }".to_string());
        out.push(String::new());

        // ---------- 复位处理程序----------
        out.push("/* ===== 复位处理程序（Reset Handler）===== */".to_string());
        out.push(r#"__attribute__((section(".text.reset")))
void Reset_Handler(void) {
  /* 1. 禁用中断（平台相关，此处留钩子） */
  /* 2. 复制 .data 从 FLASH 到 RAM */
  extern uint8_t _sdata, _edata, _sidata;
  uint8_t *dst = &_sdata;
  const uint8_t *src = &_sidata;
  while (dst < &_edata) {
    *dst++ = *src++;
  }
  /* 3. 清零 .bss */
  extern uint8_t _sbss, _ebss;
  dst = &_sbss;
  while (dst < &_ebss) {
    *dst++ = 0;
  }
  /* 4. 初始化 ax 运行时 */
  ax_console_utf8();
  /* 5. 调用 ax_main */
  int64_t ax_main_ret = 0;
"#.to_string());
        out.push(main_call);
        out.push(r#"
  /* 6. main 返回后进入死循环 */
  while (1) {
    __irq_handler();
  }
}
"#.to_string());

        out.join("\n")
    }

    // ------------------------------------------------------------ 命名

    pub fn fn_name_idx(&self, fid: usize) -> String {
        let f = &self.s.funcs[fid];
        // extern "C" 函数直接使用原始 C 函数名（如 `puts`），不加 mangle
        if f.is_extern {
            return f.name.clone();
        }
        // P3 函数重载优化：命中缓存则直接返回，避免重复计算 overload_suffix + mangle_ty
        if let Some(cached) = self.fn_name_cache.borrow().get(&fid) {
            return cached.clone();
        }
        // P6-P1-T1 函数重载：同名多个时，基于参数类型生成 mangle 后缀，
        // 避免 C 层符号冲突（如 add(int,int) vs add(int,int,int)）。
        let overload_suffix = if self
            .s
            .func_by_name
            .get(&f.name)
            .map_or(false, |v| v.len() > 1)
        {
            if f.params.is_empty() {
                "_void".to_string()
            } else {
                let sig: Vec<String> = f
                    .params
                    .iter()
                    .map(|(_, ty, _)| self.s.mangle_ty(ty))
                    .collect();
                format!("_{}", sig.join("_"))
            }
        } else {
            String::new()
        };
        // 单态化实例：函数名后拼 mangle 后缀（`max$int` → `ax__max_int`）
        let inst_suffix = match &f.mangle {
            Some(m) => format!("_{}", san(&m.replace('$', "_"))),
            None => String::new(),
        };
        let base = match f.owner {
            Some(o) => {
                let d = self.s.typedefs[o as usize].clone();
                format!(
                    "{}__{}{}{}",
                    self.class_name(d.id, &d),
                    san(&f.name),
                    overload_suffix,
                    inst_suffix
                )
            }
            None => {
                if f.module.is_empty() {
                    // 入口文件函数：f.name 为裸名（如 `main`），
                    // 加 module_prefix（入口文件 stem）前缀避免与 C wrapper 冲突。
                    format!(
                        "{}__{}{}{}",
                        self.module_prefix,
                        san(&f.name),
                        overload_suffix,
                        inst_suffix
                    )
                } else {
                    // extras（用户 import 的本地模块，如 `import utils`）：
                    // f.name 已是 reg_name 输出（如 "utils__sayHello"，含 canon 前缀）。
                    // C 名须与 module_call 的跨模块调用命名一致：
                    //   {canon 末段}__{bare}（如 "utils__sayHello"），
                    // 否则定义与调用符号不一致，链接期报 undefined reference。
                    let canon = f.module.strip_prefix("std.").unwrap_or(&f.module);
                    let c_mod_prefix = canon.split('.').last().unwrap_or(canon);
                    let bare = f.name.split("__").last().unwrap_or(&f.name);
                    format!(
                        "{}__{}{}{}",
                        c_mod_prefix,
                        bare,
                        overload_suffix,
                        inst_suffix
                    )
                }
            }
        };
        // 导出函数加 ax_export_ 前缀，便于 cc_compile 扫描并生成链接器导出列表
        if f.attrs.iter().any(|a| a.name == "export") {
            let result = format!("ax_export_{}", base);
            self.fn_name_cache.borrow_mut().insert(fid, result.clone());
            return result;
        }
        self.fn_name_cache.borrow_mut().insert(fid, base.clone());
        base
    }

    pub fn const_name(&self, name: &str) -> String {
        // reg_name 已按 cur_mod_prefix 加了前缀；入口文件常量为裸名，需加 module_prefix。
        let base = if name.starts_with(&format!("{}__", self.module_prefix)) {
            san(name)
        } else {
            format!("{}__{}", self.module_prefix, san(name))
        };
        format!("k_{}", base)
    }

    /// 模块级全局变量的 C 层标识符，如 `thread_stress__count`。
    pub fn global_name(&self, name: &str) -> String {
        let base = if name.starts_with(&format!("{}__", self.module_prefix)) {
            san(name)
        } else {
            format!("{}__{}", self.module_prefix, san(name))
        };
        base
    }

    /// 将全局变量初始化表达式转换为 C 常量表达式。仅处理字面量，复杂表达式返回 None（零初始化）。
    fn global_init_c(&self, init: &'a ast::Expr) -> Option<String> {
        match init {
            ast::Expr::IntLit { value, .. } => {
                if *value > i64::MAX as i128 {
                    Some(format!("UINT64_C({})", value))
                } else {
                    Some(format!("{}", value))
                }
            }
            ast::Expr::BoolLit { value } => {
                Some(if *value { "true".to_string() } else { "false".to_string() })
            }
            ast::Expr::NullLit => Some("0".to_string()),
            // if 作表达式，常量条件 + 整数字面量分支：编译期求值，生成 C 静态常量。
            // 仅处理单条 IntLit 分支的情况，其余返回 None 走 C 零初始化。
            ast::Expr::If(n) => {
                let cond_true = match &n.cond.k {
                    ast::Expr::Binary { op, lhs, rhs } => {
                        let l = match &lhs.k { ast::Expr::IntLit { value, .. } => Some(*value as i64), _ => None };
                        let r = match &rhs.k { ast::Expr::IntLit { value, .. } => Some(*value as i64), _ => None };
                        match (l, r, op) {
                            (Some(a), Some(b), &ast::BinaryOp::Gt) => Some(a > b),
                            (Some(a), Some(b), &ast::BinaryOp::Lt) => Some(a < b),
                            (Some(a), Some(b), &ast::BinaryOp::Ge) => Some(a >= b),
                            (Some(a), Some(b), &ast::BinaryOp::Le) => Some(a <= b),
                            (Some(a), Some(b), &ast::BinaryOp::Eq) => Some(a == b),
                            (Some(a), Some(b), &ast::BinaryOp::Ne) => Some(a != b),
                            _ => None,
                        }
                    }
                    _ => None,
                };
                let branch_val = |b: &ast::Block| -> Option<i64> {
                    let stmts = &b.stmts;
                    if stmts.len() != 1 { return None; }
                    match &stmts[0].k {
                        ast::Stmt::Simple { lhs, op, .. } => {
                            if op.is_some() { return None; }
                            match &lhs.k {
                                ast::Expr::IntLit { value, .. } => Some(*value as i64),
                                _ => None,
                            }
                        }
                        _ => None,
                    }
                };
                match (cond_true, branch_val(&n.then_)) {
                    (Some(true), Some(v)) => Some(format!("{}", v)),
                    (Some(false), Some(_)) => {
                        match &n.els {
                            Some(ast::IfTail::Block(b)) => branch_val(b).map(|v| format!("{}", v)),
                            _ => None,
                        }
                    }
                    _ => None,
                }
            }
            // 数组字面量：仅当所有元素均为静态常量时，生成 C 聚合初始化 {e1, e2, ...}。
            // 否则返回 None，走全局变量零初始化（无运行时赋值）。
            ast::Expr::ArrayLit { elems } => {
                self.array_lit_elems_c(elems)
                    .map(|inits| format!("{{{}}}", inits.join(", ")))
            }
            _ => None,
        }
    }

    /// 数组字面量各元素的 C 常量表达式；全部为静态常量才返回 Some，否则 None。
    /// 被 `global_init_c` 的 ArrayLit 分支与 `gen_globals` 的动态数组全局分支复用。
    fn array_lit_elems_c(&self, elems: &'a [ast::EPtr]) -> Option<Vec<String>> {
        let mut inits = Vec::with_capacity(elems.len());
        for e in elems {
            match self.global_init_c(&e.k) {
                Some(v) => inits.push(v),
                None => return None,
            }
        }
        Some(inits)
    }

    /// 生成模块级全局变量的 C 静态定义，如 `static int64_t thread_stress__count = 0;`。
    /// 仅生成入口文件（decl_mod 为 None）的全局变量；导入模块的全局变量在各自 C 文件中定义。
    pub fn gen_globals(&mut self) -> Vec<String> {
        let mut out = Vec::new();
        let s = self.s;
        // 收集全局变量名及其所属模块（decl_mod：None=入口文件，Some=导入模块）
        let global_mods: Vec<(&String, Option<&String>, Option<&Vec<crate::frontend::ast::Attr>>)> = s
            .decl_order
            .iter()
            .zip(s.decl_mod.iter())
            .flat_map(|(item, modc)| match &item.k {
                ast::Item::VarDecl { names, attrs, .. } => names
                    .iter()
                    .map(|name| (name, modc.as_ref(), Some(attrs)))
                    .collect(),
                _ => Vec::new(),
            })
            .collect();
        let mut names: Vec<&String> = s.globals.keys().collect();
        names.sort();
        for n in names {
            let global_mod = global_mods
                .iter()
                .find(|(name, _, _)| name.as_str() == n.as_str())
                .map(|(_, modc, attrs)| (modc.map(|m| m.as_str()), *attrs));
            // global_mod: Option<Option<&str>>。外层 Some 表示在 decl_order 中找到该变量；
            // 内层 None 表示入口文件（decl_mod=None），内层 Some 表示导入模块。
            let should_skip = match &global_mod {
                None => true,           // 未在 decl_order 中找到，保守跳过
                Some((mod_opt, _)) => mod_opt.is_some(), // 入口文件(None)不跳过，导入模块(Some)跳过
            };
            if should_skip {
                continue;
            }
            let v = s.globals[n].borrow();
            let ty = v.ty.clone();
            let name = n.clone();
            drop(v);
            let cname = self.global_name(&name);
            let ctype = self.ct(&ty);
            // @mmio(addr) 内存映射 IO（P1-4）：不发 static 定义，改为文本宏——
            // 宏展开为 volatile 指针解引用左值，所有引用点（cname）零改动即可读写寄存器。
            // sema 已校验（E3055~E3057）：整数类型、单整数地址、无初始化。
            let mmio_addr = global_mod.as_ref()
                .and_then(|(_, attrs)| attrs.and_then(|as_| {
                    as_.iter().find(|a| a.name == "mmio").map(|a| a.args.first().cloned())
                }))
                .flatten();
            if let Some(addr_arg) = mmio_addr {
                let addr_c = match crate::sema::parse_mmio_addr(&addr_arg) {
                    Some(v) => {
                        // 0x 十六进制原样保留；十进制加 u 后缀避免 int 有符号性干扰
                        if addr_arg.trim().to_ascii_lowercase().starts_with("0x") {
                            format!("{}u", addr_arg.trim())
                        } else {
                            format!("{}u", v)
                        }
                    }
                    None => format!("{}u", addr_arg.trim()),
                };
                out.push(format!("#define {} (*(volatile {}*)({}))", cname, ctype, addr_c));
                continue;
            }
            // A4 用户级 volatile：@volatile 全局变量的 C 声明在类型前加 volatile 限定符。
            // 从 Item::VarDecl.attrs 读取（与 @mmio 同源）；volatile 是 C11 标准关键字，
            // 无需宏守卫。@mmio 已在上方 continue，二者不会叠加。
            let attrs_ref = global_mod.as_ref().and_then(|(_, attrs)| *attrs);
            let vol = attrs_ref
                .map(|a| crate::backend::var_volatile_qual(a))
                .unwrap_or("");
            // A5 用户级 threadLocal：static _Thread_local <ctype>（C11 关键字，无需宏守卫）
            let tl = attrs_ref
                .map(|a| crate::backend::var_thread_local_prefix(a))
                .unwrap_or("");
            // 查找初始化表达式（保留 EPtr，以便判断是否为动态数组的数组字面量）。
            let init_expr: Option<&ast::EPtr> = s
                .decl_order
                .iter()
                .find_map(|item| match &item.k {
                    ast::Item::VarDecl { names, inits, .. } => {
                        names.iter().zip(inits.iter()).find_map(|(nm, init)| {
                            if nm.as_str() == name.as_str() {
                                Some(init)
                            } else {
                                None
                            }
                        })
                    }
                    _ => None,
                });
            let init_c = init_expr.as_ref().and_then(|init| self.global_init_c(&init.k));

            // 动态数组全局（T[] / ax_arr）用数组字面量初始化时，不能生成
            // `static ax_arr g = {1, 2, 3}`——会把整数塞进 void* data 字段。
            // 改为先生成静态数据数组，再让 ax_arr 指向它，并登记不 drop
            //（data 指向静态内存，程序退出 ax_free 会崩溃）。
            match (&init_c, init_expr, &*ty) {
                (Some(init_str), Some(init), TyS::Array(_, None)) => {
                    if let ast::Expr::ArrayLit { elems } = &init.k {
                        if let Some(inits) = self.array_lit_elems_c(elems) {
                            let et = match &*ty {
                                TyS::Array(elem, _) => elem.clone(),
                                _ => unreachable!(),
                            };
                            let etc = self.ct(&et);
                            let n = elems.len() as i64;
                            let data_name = format!("{}_data", cname);
                            out.push(format!(
                                "static {} {}[] = {{{}}};",
                                etc,
                                data_name,
                                inits.join(", ")
                            ));
                            out.push(format!(
                                "static {}{}{} {} = {{{n}, {n}, {data_name}}};",
                                tl, vol, ctype, cname
                            ));
                            self.static_data_globals.insert(name.clone());
                        } else {
                            out.push(format!(
                                "static {}{}{} {} = {};",
                                tl, vol, ctype, cname, init_str
                            ));
                        }
                    } else {
                        out.push(format!(
                            "static {}{}{} {} = {};",
                            tl, vol, ctype, cname, init_str
                        ));
                    }
                }
                (Some(init_str), _, _) => {
                    out.push(format!("static {}{}{} {} = {};", tl, vol, ctype, cname, init_str))
                }
                // init_c 为 None（非常量表达式，如 time.now()）但 init_expr 为 Some：
                // 生成零初始化的 static 定义，并把运行时初始化语句收集到
                // global_init_stmts 中，由 gen_main_wrapper 在用户 main 之前执行。
                (None, Some(init), _) => {
                    out.push(format!("static {}{}{} {};", tl, vol, ctype, cname));
                    if !self.s.funcs.is_empty() {
                        let dummy_fid = self
                            .s
                            .funcs
                            .iter()
                            .position(|f| f.name == "main")
                            .unwrap_or(0);
                        let dummy_f = &self.s.funcs[dummy_fid];
                        let mut fg = crate::backend::codegen_fn::FnGen::new(
                            self, dummy_f, String::new(), None, false,
                        );
                        let init_node: &ast::N<ast::Expr> = &**init;
                        let expr_c =
                            fg.gen_expr_ref(init_node.id, init_node, Some(&ty));
                        self
                            .global_init_stmts
                            .push(format!("{} = {};", cname, expr_c));
                    }
                }
                (None, None, _) => out.push(format!("static {}{}{} {};", tl, vol, ctype, cname)),
            }
        }
        out
    }

    pub fn lv(&self, name: &str) -> String {
        format!("v_{}", san(name))
    }

    pub fn pv(&self, name: &str) -> String {
        format!("p_{}", san(name))
    }

    // ------------------------------------------------------------ 常量

    /// 只生成入口文件自己定义的常量的 C 静态定义。导入模块的常量在各自的 C
    /// 文件中已有定义，且常量引用在 codegen 中已内联为字面量（const_c），
    //  不会引用 k_* 变量，因此若为导入常量也生成定义会触发 -Wunused-const-variable。
    pub fn gen_consts(&mut self) -> Vec<String> {
        let mut out = Vec::new();
        let s = self.s;
        // 收集常量名及其所属模块（decl_mod：None=入口文件，Some=导入模块）
        let const_mods: Vec<(&String, Option<&String>)> = s
            .decl_order
            .iter()
            .zip(s.decl_mod.iter())
            .filter_map(|(item, modc)| match &item.k {
                ast::Item::ConstDecl { name, .. } => Some((name, modc.as_ref())),
                _ => None,
            })
            .collect();
        let mut names: Vec<&String> = s.consts.keys().collect();
        names.sort();
        for n in names {
            // 查找常量所属模块
            let const_mod = const_mods
                .iter()
                .find(|(name, _)| name.as_str() == n.as_str())
                .map(|(_, modc)| modc.map(|m| m.as_str()));

            let should_skip = if self.skip_stdlib {
                match &self.compile_stdlib_mod {
                    None => const_mod.is_some(), // skip_stdlib 且无目标模块：跳过导入（标准库）常量，保留入口常量
                    Some(target_mod) => const_mod != Some(Some(target_mod.as_str())), // 非目标模块跳过
                }
            } else {
                // 正常编译：只生成入口文件（decl_mod 为 None）的常量
                const_mod.is_some()
            };

            if should_skip {
                continue;
            }
            let c = s.consts[n].clone();
            let value = c.value.borrow().clone();
            let ty = c.ty.borrow().clone();
            let value = match value {
                Some(v) => v,
                None => continue,
            };
            // decimal 常量没有 C 静态初始化式（ax_dec_lit / ax_dec_from_i64 都是函数
            // 调用），而所有引用点本来就内联 const_c 的表达式，所以不落 C 变量。
            if matches!(&*ty, TyS::Decimal) {
                continue;
            }
            out.push(format!(
                "static const {} {} = {};",
                self.ct(&ty),
                self.const_name(n),
                self.const_c(&value, &ty)
            ));
        }
        out
    }

    pub fn const_c(&self, v: &ConstVal, ty: &Ty) -> String {
        match (&**ty, v) {
            (TyS::Str, ConstVal::Str(x)) => {
                let n = x.len();
                let inner = if n == 0 {
                    "0ULL, (const uint8_t*)0, {0,0,0,0,0,0,0,0,0,0,0,0,0,0,0}".to_string()
                } else if n <= 15 {
                    // SSO 内嵌模式：tag=n（低6位=长度，bit63=0），heap=NULL，buf=字节+0填充
                    let bytes: Vec<String> = x.bytes().map(|b| b.to_string()).collect();
                    let padding: Vec<String> = vec!["0".to_string(); 15 - n];
                    let all: Vec<String> = bytes.into_iter().chain(padding).collect();
                    format!("(uint64_t){}, (const uint8_t*)0, {{{}}}", n, all.join(","))
                } else {
                    // 堆模式：tag=AX_STR_HEAP_FLAG|n，heap=指向字面量，buf=0
                    format!("(uint64_t)(AX_STR_HEAP_FLAG | (uint64_t){}), (const uint8_t*){}, {{{}}}",
                        n, cstr(x), "0,0,0,0,0,0,0,0,0,0,0,0,0,0,0")
                };
                // 生成复合字面量 (ax_str){...}，既可用于 static const 初始化，也可用作表达式
                format!("(ax_str){{{}}}", inner)
            }
            (TyS::Str, _) => "(ax_str){0ULL, (const uint8_t*)0, {0,0,0,0,0,0,0,0,0,0,0,0,0,0,0}}".to_string(),
            (TyS::Bool, ConstVal::Bool(b)) => {
                if *b {
                    "true".to_string()
                } else {
                    "false".to_string()
                }
            }
            (TyS::Bool, ConstVal::Int(i)) => {
                if *i != 0 {
                    "true".to_string()
                } else {
                    "false".to_string()
                }
            }
            (TyS::Int(..), ConstVal::Int(i)) => format!("INT64_C({})", i),
            (TyS::Int(..), ConstVal::Bool(b)) => format!("INT64_C({})", *b as i64),
            (TyS::Float, ConstVal::Float(f)) => float_repr(*f),
            (TyS::Decimal, ConstVal::Dec(c, sc)) => {
                format!("ax_dec_lit(\"{}\", {})", c, sc)
            }
            (TyS::Decimal, ConstVal::Int(i)) => format!("ax_dec_from_i64({})", i),
            _ => "0".to_string(),
        }
    }

    // ------------------------------------------------------------ 函数

    /// 为给定函数 fid 生成 C 函数定义（签名 + 函数体）。`cname` 为生成的 C 函数名，
    /// `owner` 为所属类 id（None 表示顶层函数）。
    pub fn gen_func(&mut self, fid: usize, cname: String, owner: Option<u32>) -> String {
        // self.s 是 &'s Sema，这里取到的 &'s FuncInfo 与 &mut self 互不冲突
        let s = self.s;
        // 槽表按实例号隔离：生成实例函数体时切到该实例的槽
        self.cur_inst = s.inst_slot_of.get(&fid).copied().unwrap_or(0);
        let f: &'s crate::sema::FuncInfo<'a> = &s.funcs[fid];

        // P1：非尾递归自动转迭代（Scheme A）——生成辅助尾递归函数 f_acc，
        // 原函数改为 wrapper `return f_acc(args..., init_acc);`，
        // 辅助函数的尾递归由现有 TCO 自动转为 while(1) 循环。
        if let Some(acc) = &f.acc_transform {
            return self.gen_func_with_acc(fid, cname, owner, acc);
        }

        // P6 异步编程：async fn 生成协程状态机（帧结构体 + entry + resume 函数）。
        // 返回类型已由 sema 包装为 Future<T>，C 层映射为 ax_future_t*。
        if f.attrs.iter().any(|a| a.name == "async") {
            return self.gen_async_func(fid, cname, owner);
        }

        // P1：非尾递归自动转迭代（Scheme B）——多递归显式栈转换，
        // 将函数体重写为 while(1)+switch(stage) 状态机，使用显式栈模拟调用栈。
        if let Some(mrt) = &f.multi_rec_transform {
            return self.gen_func_with_stack(fid, cname, owner, mrt);
        }

        // P1：非尾递归自动转迭代（Scheme B 扩展）——互递归显式栈转换，
        // 将互递归环中的所有函数合并为一个统一的 while(1)+switch(stage) 状态机，
        // 外层 switch 按 func_id 分派，内层 switch 按 stage 执行各函数逻辑，
        // 所有函数共享 Frame stack[1024]，避免 C 栈溢出。
        if let Some(mrt) = &f.mutual_rec_transform {
            let entry_idx = mrt
                .func_ids
                .iter()
                .position(|&x| x == fid)
                .unwrap_or(0);
            return self.gen_func_with_mutual_stack(fid, cname, owner, mrt, entry_idx);
        }

        let mut fg = crate::backend::codegen_fn::FnGen::new(self, f, cname, owner, false);
        let decl = fg.decl();
        let body = fg.body(true);
        self.fn_decls.push(decl);
        body
    }
    // ------------------------------------------------------------ async fn 协程状态机

    /// 为 `async fn` 生成 C 协程状态机。产出两部分：
    /// 1. 帧结构体 `async_<cname>_frame_t`（推入 type_defs）
    /// 2. Entry + Resume 函数定义（作为返回字符串，由调用者推入 fns）
    /// 声明（entry + resume）推入 fn_decls。
    fn gen_async_func(&mut self, fid: usize, cname: String, owner: Option<u32>) -> String {
        let s = self.s;
        let f = &s.funcs[fid];
        let body = f.body.as_ref().expect("async fn requires function body");
        let ret_ty = &f.ret; // 已是 Future<T>（sema 已包装）
        // 剥离 Future<T> 获取内层类型 T
        let inner_ty = match &**ret_ty {
            crate::types::TyS::Future(inner) => inner.clone(),
            _ => ret_ty.clone(),
        };
        let inner_ct = self.ct(&inner_ty);
        let frame_name = format!("{}_frame", cname);
        let resume_cname = format!("{}__resume", cname);

        // ---------- 1. 帧结构体字段 ----------
        let mut frame_fields: Vec<String> = Vec::new();
        frame_fields.push("int stage;".to_string());                      // 0=开始，-1=完成，N>0=第 N 个 await 恢复点
        frame_fields.push("ax_future* await_child;".to_string());          // 当前 await 的子 future
        frame_fields.push("int loop_first;".to_string());                 // for 循环恢复时是否需先执行 step（首次为 1）
        // 参数
        for (name, ty, _borrow) in &f.params {
            let ct = self.ct(ty);
            frame_fields.push(format!("{} {};", ct, self.pv(name)));
        }
        // 局部变量：从 body 中扫描 VarDecl 名称，类型从 sema 槽表查找
        let local_names = self.collect_async_locals(body);
        for name in &local_names {
            let ty = self.lookup_async_local_ty(s, body, name);
            let ct = self.ct(&ty);
            frame_fields.push(format!("{} {};", ct, self.lv(name)));
        }
        // 结果：Future(Void) 时不生成 result 字段（void 字段非法 C 语法）
        if !matches!(&*inner_ty, TyS::Void) {
            frame_fields.push(format!("{} result;", inner_ct));
        }

        let frame_def = format!(
            "typedef struct {{\n{}\n}} {};",
            frame_fields
                .iter()
                .map(|fld| format!("    {}", fld))
                .collect::<Vec<_>>()
                .join("\n"),
            frame_name
        );
        self.type_defs.push(frame_def);

        // ---------- 2. Entry 函数 ----------
        let entry_params: Vec<String> = f
            .params
            .iter()
            .map(|(name, ty, borrow)| {
                let ct = if borrow.is_some() {
                    match borrow.as_ref() {
                        Some(BorrowKind::Const) => format!("const {}*", self.ct(ty)),
                        _ => format!("{}*", self.ct(ty)),
                    }
                } else {
                    self.ct(ty)
                };
                format!("{} {}", ct, self.pv(name))
            })
            .collect();
        let entry_params_str = if entry_params.is_empty() {
            "void".to_string()
        } else {
            entry_params.join(", ")
        };
        let ret_ct = self.ct(ret_ty); // ax_future_t*
        let static_kw = if f.attrs.iter().any(|a| a.name == "export") || self.compile_stdlib_mod.is_some() {
            ""
        } else {
            "static"
        };

        let mut entry_body_lines: Vec<String> = Vec::new();
        entry_body_lines.push(format!(
            "{} fut = ax_future_create(sizeof({}));",
            ret_ct, frame_name
        ));
        entry_body_lines.push(format!("ax_future_set_resume(fut, {}__resume);", cname));
        entry_body_lines.push(format!("{}* f = ({}*)fut->data;", frame_name, frame_name));
        entry_body_lines.push("f->stage = 0;".to_string());
        entry_body_lines.push("f->await_child = NULL;".to_string());
        entry_body_lines.push("f->loop_first = 1;".to_string());
        for (name, _, _) in &f.params {
            entry_body_lines.push(format!(
                "f->{} = {};",
                self.pv(name),
                self.pv(name)
            ));
        }
        entry_body_lines.push(format!("ax_sched_yield(fut);"));
        entry_body_lines.push("return fut;".to_string());

        let entry_fn = format!(
            "{static_kw} {ret_ct} {cname}({entry_params_str}) {{\n{entry_body}\n}}",
            static_kw = static_kw,
            ret_ct = ret_ct,
            cname = cname,
            entry_params_str = entry_params_str,
            entry_body = entry_body_lines
                .iter()
                .map(|l| format!("    {}", l))
                .collect::<Vec<_>>()
                .join("\n")
        );

        // ---------- 3. Resume 函数声明 ----------
        self.fn_decls.push(format!(
            "static void {}(ax_future* fut);",
            resume_cname
        ));
        self.fn_decls.push(format!(
            "{static_kw} {ret_ct} {cname}({entry_params_str});",
            static_kw = static_kw,
            ret_ct = ret_ct,
            cname = cname,
            entry_params_str = entry_params_str
        ));

        // ---------- 4. Resume 函数体 ----------
        // 按 await 拆分函数体为多个 stage
        let stages = self.split_async_body_by_await(body);
        let mut resume_body_lines: Vec<String> = Vec::new();
        resume_body_lines.push(format!("{}* f = ({}*)fut->data;", frame_name, frame_name));

        let num_stages = stages.len();
        for (stage_idx, stage_stmts) in stages.iter().enumerate() {
            resume_body_lines.push(format!("if (f->stage == {}) {{", stage_idx));
            // 为该 stage 创建一个独立的 FnGen（生成 C 代码行）
            let mut fg = crate::backend::codegen_fn::FnGen::new(
                self, f, format!("{}_s{}", resume_cname, stage_idx), owner, false,
            );
            fg.ind = 2;
            fg.set_async_mode(true);
            fg.set_frame_ptr("f".to_string());
            for sp in stage_stmts {
                let saved_lines = std::mem::take(&mut fg.lines);
                fg.stmt(sp);
                let stage_lines = std::mem::replace(&mut fg.lines, saved_lines);
                for line in &stage_lines {
                    resume_body_lines.push(line.clone());
                }
            }
            // 若本 stage 内所有 await 均已完成（同步路径），则推进到下一 stage，
            // 避免同步完成时阶段不前移导致后续 stage 代码永远不执行。
            if stage_idx + 1 < num_stages {
                resume_body_lines.push(format!("f->stage = {};", stage_idx + 1));
            }
            resume_body_lines.push("}".to_string());
        }

        // 最后标记完成
        resume_body_lines.push("f->stage = -1;".to_string());
        if matches!(&*inner_ty, TyS::Void) {
            resume_body_lines.push("ax_future_complete(fut, NULL, 0);".to_string());
        } else {
            resume_body_lines.push(format!(
                "ax_future_complete(fut, &f->result, sizeof(f->result));"
            ));
        }

        let resume_fn = format!(
            "static void {resume_cname}(ax_future* fut) {{\n{resume_body}\n}}",
            resume_cname = resume_cname,
            resume_body = resume_body_lines
                .iter()
                .map(|l| format!("    {}", l))
                .collect::<Vec<_>>()
                .join("\n")
        );

        format!("{entry_fn}\n\n{resume_fn}")
    }

    /// 扫描函数体中的 VarDecl 语句，收集局部变量名称（用于 async 帧结构体字段）。
    fn collect_async_locals(&self, body: &crate::frontend::ast::Block) -> Vec<String> {
        let mut names: Vec<String> = Vec::new();
        self.collect_locals_from_stmts(&body.stmts, &mut names);
        names
    }

    fn collect_locals_from_stmts(
        &self,
        stmts: &[std::boxed::Box<crate::frontend::ast::N<crate::frontend::ast::Stmt>>],
        names: &mut Vec<String>,
    ) {
        for sp in stmts {
            match &sp.k {
                crate::frontend::ast::Stmt::VarDecl { names: vn, .. } => {
                    for n in vn {
                        if !names.contains(n) {
                            names.push(n.clone());
                        }
                    }
                }
                crate::frontend::ast::Stmt::Const { name, .. } => {
                    if !names.contains(name) {
                        names.push(name.clone());
                    }
                }
                crate::frontend::ast::Stmt::Block(b) => {
                    self.collect_locals_from_stmts(&b.stmts, names);
                }
                crate::frontend::ast::Stmt::If(n) => {
                    self.collect_locals_from_stmts(&n.then_.stmts, names);
                    if let Some(els) = &n.els {
                        match els {
                            crate::frontend::ast::IfTail::Block(bb) => {
                                self.collect_locals_from_stmts(&bb.stmts, names);
                            }
                            crate::frontend::ast::IfTail::If(inner) => {
                                self.collect_locals_from_stmts(&inner.k.then_.stmts, names);
                            }
                        }
                    }
                }
                crate::frontend::ast::Stmt::For { body, .. } => {
                    self.collect_locals_from_stmts(&body.stmts, names);
                }
                crate::frontend::ast::Stmt::TryCatch(_) => {}
                crate::frontend::ast::Stmt::Unsafe { body } => {
                    self.collect_locals_from_stmts(&body.stmts, names);
                }
                _ => {}
            }
        }
    }

    /// 查找局部变量类型（从 sema 槽表或符号表）。
    /// 使用 `self.cur_inst`（CodeGen 的实例号）计算槽键，确保与 sema 阶段写入时的键一致。
    fn lookup_async_local_ty(
        &self,
        s: &crate::sema::Sema,
        body: &crate::frontend::ast::Block,
        name: &str,
    ) -> crate::types::Ty {
        // 遍历 body 中的 VarDecl，匹配名称并从槽表读取类型
        if let Some(ty) = self.find_local_ty_in_stmts(s, &body.stmts, name) {
            return ty;
        }
        // 回退：从对应 VarDecl 的初值表达式推断类型（如 var f = get_value() → Future<int>）
        for sp in &body.stmts {
            if let crate::frontend::ast::Stmt::VarDecl { names, inits, .. } = &sp.k {
                for (i, n) in names.iter().enumerate() {
                    if n == name {
                        if let Some(init) = inits.get(i) {
                            // 从初值表达式的 sema 槽读取类型（使用 CodeGen.cur_inst 计算键）
                            let key = ((self.cur_inst as u64) << 32) | init.id as u64;
                            if let Some(slot) = s.slots.get(&key) {
                                if let Some(ty) = &slot.ty {
                                    return ty.clone();
                                }
                            }
                            // 再兜底：从 sema 查找变量声明的类型
                            if let Some(v) = s.lookup_var(n) {
                                return v.borrow().ty.clone();
                            }
                        }
                    }
                }
            }
        }
        crate::types::t_int()
    }

    fn find_local_ty_in_stmts(
        &self,
        s: &crate::sema::Sema,
        stmts: &[std::boxed::Box<crate::frontend::ast::N<crate::frontend::ast::Stmt>>],
        name: &str,
    ) -> Option<crate::types::Ty> {
        for sp in stmts {
            match &sp.k {
                crate::frontend::ast::Stmt::VarDecl { names, inits, .. } => {
                    for (i, n) in names.iter().enumerate() {
                        if n == name {
                            // 使用 CodeGen.cur_inst 计算槽键，与 sema 阶段一致
                            let key = ((self.cur_inst as u64) << 32) | sp.id as u64;
                            return s
                                .slots.get(&key)
                                .and_then(|sl| {
                                    sl.varinfos.get(i).cloned().or_else(|| sl.varinfo.clone())
                                })
                                .map(|v| v.borrow().ty.clone());
                        }
                    }
                }
                crate::frontend::ast::Stmt::Const { name: n, .. } => {
                    if n == name {
                        return s
                            .slot(&sp.id)
                            .and_then(|sl| sl.varinfo.clone())
                            .map(|v| v.borrow().ty.clone());
                    }
                }
                crate::frontend::ast::Stmt::Block(b) => {
                    if let Some(t) = self.find_local_ty_in_stmts(s, &b.stmts, name) {
                        return Some(t);
                    }
                }
                crate::frontend::ast::Stmt::If(n) => {
                    if let Some(t) =
                        self.find_local_ty_in_stmts(s, &n.then_.stmts, name)
                    {
                        return Some(t);
                    }
                    if let Some(els) = &n.els {
                        match els {
                            crate::frontend::ast::IfTail::Block(bb) => {
                                if let Some(t) =
                                    self.find_local_ty_in_stmts(s, &bb.stmts, name)
                                {
                                    return Some(t);
                                }
                            }
                            crate::frontend::ast::IfTail::If(inner) => {
                                if let Some(t) =
                                    self.find_local_ty_in_stmts(s, &inner.k.then_.stmts, name)
                                {
                                    return Some(t);
                                }
                            }
                        }
                    }
                }
                // for / unsafe 块内的局部变量也要能查出类型，与 collect_locals_from_stmts
                // 的扫描范围保持一致；否则 async 帧字段会回退成 int64_t，导致
                // `var f = async_fn()` 在 for 循环体内被误按整型处理。
                crate::frontend::ast::Stmt::For { body, .. } => {
                    if let Some(t) =
                        self.find_local_ty_in_stmts(s, &body.stmts, name)
                    {
                        return Some(t);
                    }
                }
                crate::frontend::ast::Stmt::Unsafe { body } => {
                    if let Some(t) =
                        self.find_local_ty_in_stmts(s, &body.stmts, name)
                    {
                        return Some(t);
                    }
                }
                _ => {}
            }
        }
        None
    }

    /// 按 await 表达式拆分函数体语句为多个 stage。
    /// 每个包含 await 的语句独占一个 stage，避免 await 检查与 ax_future_result
    /// 被困在同一 stage：若 await 挂起，stage 不前移，恢复后重新进入该 stage
    /// 重新检查并读取结果，防止结果丢失。
    fn split_async_body_by_await(
        &self,
        body: &'a crate::frontend::ast::Block,
    ) -> Vec<Vec<&'a crate::frontend::ast::N<crate::frontend::ast::Stmt>>> {
        let mut stages: Vec<Vec<&'a crate::frontend::ast::N<crate::frontend::ast::Stmt>>> =
            Vec::new();
        let mut current: Vec<&'a crate::frontend::ast::N<crate::frontend::ast::Stmt>> = Vec::new();

        for sp in &body.stmts {
            let has_await = self.stmt_contains_await(sp);
            if has_await {
                if !current.is_empty() {
                    stages.push(std::mem::take(&mut current));
                }
                stages.push(vec![sp]);
            } else {
                current.push(sp);
            }
        }
        if !current.is_empty() {
            stages.push(current);
        }
        stages
    }

    /// 判断语句（或其子表达式）是否包含 await。
    fn stmt_contains_await(&self, sp: &crate::frontend::ast::N<crate::frontend::ast::Stmt>) -> bool {
        match &sp.k {
            crate::frontend::ast::Stmt::Simple { lhs, rhs, .. } => {
                self.expr_contains_await(lhs)
                    || rhs.as_ref().map_or(false, |e| self.expr_contains_await(e))
            }
            crate::frontend::ast::Stmt::Return { value, .. } => {
                value.as_ref().map_or(false, |e| self.expr_contains_await(e))
            }
            crate::frontend::ast::Stmt::If(n) => {
                self.if_node_contains_await(n)
            }
            crate::frontend::ast::Stmt::For { body, .. } => self.stmts_contain_await(&body.stmts),
            crate::frontend::ast::Stmt::Unsafe { body } => self.stmts_contain_await(&body.stmts),
            crate::frontend::ast::Stmt::VarDecl { inits, .. } => {
                inits.iter().any(|e| self.expr_contains_await(e))
            }
            _ => false,
        }
    }

    fn stmts_contain_await(
        &self,
        stmts: &[std::boxed::Box<crate::frontend::ast::N<crate::frontend::ast::Stmt>>],
    ) -> bool {
        stmts.iter().any(|sp| self.stmt_contains_await(sp))
    }

    /// 递归检查 IfNode 链（包含 else-if）是否包含 await。
    fn if_node_contains_await(
        &self,
        node: &crate::frontend::ast::IfNode,
    ) -> bool {
        self.expr_contains_await(&node.cond)
            || self.stmts_contain_await(&node.then_.stmts)
            || match &node.els {
                Some(crate::frontend::ast::IfTail::Block(bb)) => {
                    self.stmts_contain_await(&bb.stmts)
                }
                Some(crate::frontend::ast::IfTail::If(inner)) => {
                    self.if_node_contains_await(&inner.k)
                }
                None => false,
            }
    }

    fn expr_contains_await(&self, e: &crate::frontend::ast::EPtr) -> bool {
        match &e.k {
            crate::frontend::ast::Expr::Await { .. } => true,
            crate::frontend::ast::Expr::Binary { lhs, rhs, .. } => {
                self.expr_contains_await(lhs) || self.expr_contains_await(rhs)
            }
            crate::frontend::ast::Expr::Unary { operand, .. } => self.expr_contains_await(operand),
            crate::frontend::ast::Expr::Call { callee, args, .. } => {
                self.expr_contains_await(callee)
                    || args.iter().any(|a| self.expr_contains_await(&a.k.expr))
            }
            _ => false,
        }
    }

    /// 为带有 `acc_transform` 的函数生成 C 代码：
    /// 1. 原函数作为 wrapper：`T f(params) { return f_acc(params..., init_acc); }`
    /// 2. 辅助尾递归函数：`T f_acc(params..., T acc) { while(1) { if cond { return acc; } rebind; continue; } }`
    fn gen_func_with_acc(
        &mut self,
        fid: usize,
        cname: String,
        owner: Option<u32>,
        acc: &crate::sema::AccTransform,
    ) -> String {
        let s = self.s;
        let f = &s.funcs[fid];
        let body = f.body.as_ref().expect("acc_transform requires function body");
        let acc_cname = format!("{}_acc", cname);
        let ret_ct = self.ct(&f.ret);
        let acc_name_c = self.pv(&acc.acc_name);

        // ---------- 辅助函数 f_acc 的参数列表 ----------
        let mut acc_params: Vec<String> = Vec::new();
        for (name, ty, borrow) in &f.params {
            let ct_str = if borrow.is_some() {
                match borrow.as_ref() {
                    Some(BorrowKind::Const) => format!("const {}*", self.ct(ty)),
                    _ => format!("{}*", self.ct(ty)),
                }
            } else {
                self.ct(ty)
            };
            acc_params.push(format!("{} {}", ct_str, self.pv(name)));
        }
        acc_params.push(format!("{} {}", self.ct(&acc.acc_ty), acc_name_c));

        // ---------- 辅助函数声明 ----------
        let static_kw = if f.attrs.iter().any(|a| a.name == "export") || self.compile_stdlib_mod.is_some() {
            ""
        } else {
            "static"
        };
        let acc_decl = if static_kw.is_empty() {
            format!("{} {}({});", ret_ct, acc_cname, acc_params.join(", "))
        } else {
            format!("static {} {}({});", ret_ct, acc_cname, acc_params.join(", "))
        };
        self.fn_decls.push(acc_decl);

        // ---------- 查找关键表达式 AST 节点（按节点 id 定位） ----------
        let base_cond_expr = s
            .find_expr_by_id(body, acc.base_cond_id)
            .expect("base_cond_id not found in function body");
        let base_expr_node = s
            .find_expr_by_id(body, acc.base_expr_id)
            .expect("base_expr_id not found in function body");
        let other_side_expr = s
            .find_expr_by_id(body, acc.other_side_id)
            .expect("other_side_id not found in function body");
        let rec_arg_exprs: Vec<&'a ast::N<ast::Expr>> = acc
            .rec_arg_ids
            .iter()
            .map(|&id| {
                s.find_expr_by_id(body, id)
                    .expect("rec_arg id not found in function body")
            })
            .collect();

        // ---------- 生成辅助函数体：while(1) { if cond { return acc; } rebind; continue; } ----------
        let aux_body = {
            let mut fg = crate::backend::codegen_fn::FnGen::new(
                self,
                f,
                acc_cname.clone(),
                owner,
                false,
            );
            fg.emit(format!(
                "static {} {}({}) {{",
                ret_ct, acc_cname, acc_params.join(", ")
            ));
            fg.emit("  while (1) {".to_string());

            // if cond { return acc; }
            let cond_c = fg.gen_expr_ref(acc.base_cond_id, base_cond_expr, None);
            fg.emit(format!("    if ({}) {{", cond_c));
            fg.emit("      return acc;".to_string());
            fg.emit("    }".to_string());

            // 计算新参数值到临时变量（两遍式：先算所有新值，再赋回，避免旧值被覆盖）
            let mut bound: Vec<(String, String)> = Vec::new();
            for (i, rec_arg_expr) in rec_arg_exprs.iter().enumerate() {
                let (pname, pty, _) = &f.params[i];
                let val_c = fg.gen_expr_ref(acc.rec_arg_ids[i], rec_arg_expr, Some(pty));
                let temp = fg.declare(pty, &val_c);
                bound.push((pname.clone(), temp));
            }

            // 累加器更新表达式：other_side op acc 或 acc op other_side
            let other_side_c =
                fg.gen_expr_ref(acc.other_side_id, other_side_expr, None);
            let acc_update_c = if acc.rec_is_left {
                format!("{} {} {}", acc_name_c, acc.binop_op, other_side_c)
            } else {
                format!("{} {} {}", other_side_c, acc.binop_op, acc_name_c)
            };
            let acc_temp = fg.declare(&acc.acc_ty, &acc_update_c);

            // 赋回参数
            for (pname, temp) in &bound {
                let pname_c = format!("p_{}", san(pname));
                fg.emit(format!("      {} = {};", pname_c, temp));
            }
            // 赋回累加器
            fg.emit(format!("      {} = {};", acc_name_c, acc_temp));
            fg.emit("      continue;".to_string());

            fg.emit("  }".to_string());
            fg.emit("}".to_string());

            fg.lines.join("\n")
        };

        // ---------- 原函数作为 wrapper：return f_acc(args..., init_acc); ----------
        // 生成 init_acc（基准情况表达式的 C 代码）
        let init_acc_c = {
            let mut fg = crate::backend::codegen_fn::FnGen::new(
                self,
                f,
                cname.clone(),
                owner,
                false,
            );
            fg.gen_expr_ref(acc.base_expr_id, base_expr_node, None)
        };

        // 原函数签名（与 decl() 相同，但不推入 fn_decls，由调用方统一处理）
        let mut orig_params: Vec<String> = Vec::new();
        for (name, ty, borrow) in &f.params {
            let ct_str = if borrow.is_some() {
                match borrow.as_ref() {
                    Some(BorrowKind::Const) => format!("const {}*", self.ct(ty)),
                    _ => format!("{}*", self.ct(ty)),
                }
            } else {
                self.ct(ty)
            };
            orig_params.push(format!("{} {}", ct_str, self.pv(name)));
        }
        let orig_sig = if static_kw.is_empty() {
            format!("{} {}({}) {{", ret_ct, cname, orig_params.join(", "))
        } else {
            format!("static {} {}({}) {{", ret_ct, cname, orig_params.join(", "))
        };

        // 原函数调用 f_acc：传递原始参数 + init_acc
        let mut call_args: Vec<String> = Vec::new();
        for (name, _, _) in &f.params {
            call_args.push(self.pv(name));
        }
        call_args.push(init_acc_c);

        let orig_body = format!(
            "{}\n    return {}({});\n  }}",
            orig_sig,
            acc_cname,
            call_args.join(", ")
        );

        // 返回两个函数的定义，用空行分隔
        format!("{}\n\n{}", aux_body, orig_body)
    }

    /// 为带有 `multi_rec_transform` 的函数生成显式栈版本的 C 代码（Scheme B）。
    ///
    /// 将多递归函数体重写为 `while(1) + switch(stage)` 状态机，使用显式栈
    /// 模拟调用栈，避免栈溢出。适用于 fib 等多递归模式。
    ///
    /// 生成的 C 代码形态：
    /// ```c
    /// static int fib(int n) {
    ///     typedef struct { int n; int stage; int tmp0; } Frame;
    ///     Frame stack[1024];
    ///     int sp = 0;
    ///     int result = 0;
    ///     stack[sp++] = (Frame){ .n = n, .stage = 0, .tmp0 = 0 };
    ///     while (sp > 0) {
    ///         Frame *f = &stack[sp - 1];
    ///         switch (f->stage) {
    ///         case 0:
    ///             if (f->n <= 1) { result = f->n; sp--; break; }
    ///             f->stage = 1;
    ///             stack[sp++] = (Frame){ .n = f->n - 1, .stage = 0, .tmp0 = 0 };
    ///             break;
    ///         case 1:
    ///             f->tmp0 = result;
    ///             f->stage = 2;
    ///             stack[sp++] = (Frame){ .n = f->n - 2, .stage = 0, .tmp0 = 0 };
    ///             break;
    ///         case 2:
    ///             result = f->tmp0 + result;
    ///             sp--;
    ///             break;
    ///         }
    ///     }
    ///     return result;
    /// }
    /// ```
    fn gen_func_with_stack(
        &mut self,
        fid: usize,
        cname: String,
        owner: Option<u32>,
        mrt: &MultiRecTransform,
    ) -> String {
        let s = self.s;
        let f = &s.funcs[fid];
        let body = f.body.as_ref().expect("multi_rec_transform requires function body");
        let ret_ct = self.ct(&f.ret);
        let result_name = self.pv("result");
        let k = mrt.rec_sites.len(); // 递归调用数量（≥2）

        // ---------- 栈帧结构体字段 ----------
        let mut frame_fields: Vec<String> = Vec::new();
        for (name, ty, _) in &f.params {
            let ct = self.ct(ty);
            frame_fields.push(format!("{} {}", ct, self.pv(name)));
        }
        frame_fields.push("int stage".to_string());
        for i in 0..mrt.tmp_count {
            frame_fields.push(format!("int tmp{}", i));
        }
        let frame_fields_str = frame_fields.join(", ");

        // ---------- 初始栈帧初始化值 ----------
        let mut init_values: Vec<String> = Vec::new();
        for (name, _, _) in &f.params {
            init_values.push(self.pv(name));
        }
        init_values.push("0".to_string()); // stage
        for _ in 0..mrt.tmp_count {
            init_values.push("0".to_string()); // tmp
        }
        let init_values_str = init_values.join(", ");

        // ---------- 生成每个 rec_site 的参数 C 表达式（引用栈帧 f->param） ----------
        let mut rec_arg_c_exprs: Vec<Vec<String>> = Vec::new();
        for site in &mrt.rec_sites {
            let mut args: Vec<String> = Vec::new();
            for &arg_id in &site.arg_ids {
                let arg_expr = s
                    .find_expr_by_id(body, arg_id)
                    .expect("rec_arg id not found in function body");
                let arg_c = {
                    let mut fg = crate::backend::codegen_fn::FnGen::new(
                        self, f, cname.clone(), owner, false);
                    fg.stack_prefix = Some("f->".to_string());
                    fg.gen_expr_ref(arg_id, arg_expr, None)
                };
                args.push(arg_c);
            }
            rec_arg_c_exprs.push(args);
        }

        // ---------- 生成基准条件和基准表达式的 C 代码 ----------
        let base_cond_expr = s
            .find_expr_by_id(body, mrt.base_cond_id)
            .expect("base_cond_id not found in function body");
        let base_expr_node = s
            .find_expr_by_id(body, mrt.base_expr_id)
            .expect("base_expr_id not found in function body");
        let base_cond_c = {
            let mut fg = crate::backend::codegen_fn::FnGen::new(
                self, f, cname.clone(), owner, false);
            fg.stack_prefix = Some("f->".to_string());
            fg.gen_expr_ref(mrt.base_cond_id, base_cond_expr, None)
        };
        let base_expr_c = {
            let mut fg = crate::backend::codegen_fn::FnGen::new(
                self, f, cname.clone(), owner, false);
            fg.stack_prefix = Some("f->".to_string());
            fg.gen_expr_ref(mrt.base_expr_id, base_expr_node, None)
        };

        // ---------- 函数签名 ----------
        let static_kw = if f.attrs.iter().any(|a| a.name == "export") || self.compile_stdlib_mod.is_some() {
            ""
        } else {
            "static"
        };
        let mut params_str: Vec<String> = Vec::new();
        for (name, ty, borrow) in &f.params {
            let ct = self.ct(ty);
            let ct_str = if borrow.is_some() {
                match borrow.as_ref() {
                    Some(BorrowKind::Const) => format!("const {}*", ct),
                    _ => format!("{}*", ct),
                }
            } else {
                ct
            };
            params_str.push(format!("{} {}", ct_str, self.pv(name)));
        }
        if params_str.is_empty() {
            params_str.push("void".to_string());
        }
        let sig = if static_kw.is_empty() {
            format!("{} {}({}) {{", ret_ct, cname, params_str.join(", "))
        } else {
            format!("static {} {}({}) {{", ret_ct, cname, params_str.join(", "))
        };

        // ---------- 生成 C 代码 ----------
        let mut code: Vec<String> = Vec::new();
        code.push(sig);

        // 结构体定义
        code.push(format!("    typedef struct {{ {}; }} Frame;", frame_fields_str));
        code.push("    Frame stack[1024];".to_string());
        code.push("    int sp = 0;".to_string());
        code.push(format!("    {} {} = 0;", ret_ct, result_name));
        code.push(format!(
            "    stack[sp++] = (Frame){{ {} }};",
            init_values_str
        ));
        code.push("    while (sp > 0) {".to_string());
        code.push("        Frame *f = &stack[sp - 1];".to_string());
        code.push("        switch (f->stage) {".to_string());

        // stage 0: 检查基准情况，否则进入第一个递归调用
        code.push("        case 0:".to_string());
        code.push(format!("            if ({}) {{", base_cond_c));
        code.push(format!("                {} = {};", result_name, base_expr_c));
        code.push("                sp--;".to_string());
        code.push("                break;".to_string());
        code.push("            }".to_string());
        code.push(format!(
            "            f->stage = {};",
            mrt.rec_sites[0].return_stage
        ));
        code.push("            stack[sp++] = (Frame){".to_string());
        for (j, arg_c) in rec_arg_c_exprs[0].iter().enumerate() {
            let (pname, _, _) = &f.params[j];
            code.push(format!(
                "                .{} = {},",
                self.pv(pname), arg_c
            ));
        }
        code.push("                .stage = 0,".to_string());
        for i in 0..mrt.tmp_count {
            code.push(format!("                .tmp{} = 0,", i));
        }
        code.push("            };".to_string());
        code.push("            break;".to_string());

        // stage 1..k-1: 从前一个递归调用返回，保存到 tmp，进入下一个调用
        for i in 1..k {
            let site = &mrt.rec_sites[i];
            let prev_site = &mrt.rec_sites[i - 1];
            code.push(format!("        case {}:", i));
            // 保存前一个调用结果到 tmp
            if prev_site.save_to_tmp {
                if let Some(tmp_idx) = prev_site.tmp_idx {
                    code.push(format!("            f->tmp{} = result;", tmp_idx));
                }
            }
            code.push(format!(
                "            f->stage = {};",
                site.return_stage
            ));
            // 压入下一个递归调用
            code.push("            stack[sp++] = (Frame){".to_string());
            for (j, arg_c) in rec_arg_c_exprs[i].iter().enumerate() {
                let (pname, _, _) = &f.params[j];
                code.push(format!(
                    "                .{} = {},",
                    self.pv(pname), arg_c
                ));
            }
            code.push("                .stage = 0,".to_string());
            for ti in 0..mrt.tmp_count {
                code.push(format!("                .tmp{} = 0,", ti));
            }
            code.push("            };".to_string());
            code.push("            break;".to_string());
        }

        // stage k: 最后一个递归调用返回，合并结果，sp--
        let last_site = &mrt.rec_sites[k - 1];
        code.push(format!("        case {}:", k));
        if let (Some(op), Some(left_tmp)) = (&last_site.combine_op, last_site.combine_left_tmp) {
            code.push(format!(
                "            {} = f->tmp{} {} {};",
                result_name, left_tmp, op, result_name
            ));
        } else {
            code.push("            /* no combine op */".to_string());
        }
        code.push("            sp--;".to_string());
        code.push("            break;".to_string());

        code.push("        }".to_string()); // switch
        code.push("    }".to_string()); // while
        code.push(format!("    return {};", result_name));
        code.push("}".to_string());

        code.join("\n")
    }

    /// 为带有 `mutual_rec_transform` 的函数生成互递归显式栈版本的 C 代码（Scheme B 扩展）。
    ///
    /// 将互递归环中的所有函数合并为一个统一的 `while(1) + switch(stage)` 状态机：
    /// - 外层 `switch (f->func_id)` 按函数索引分派
    /// - 内层 `switch (f->stage)` 按阶段执行各函数逻辑
    /// - 所有函数共享 `Frame stack[1024]`，栈帧含 `func_id`、`stage`、`tmp*`、`ret_func_id`、`ret_stage`
    ///
    /// 每个互递归函数都生成一份完整的状态机（函数签名保持不变，外部调用无感知），
    /// 仅初始 `func_id` 不同（等于该函数在环内的索引 `entry_idx`）。环内互相调用通过
    /// 压栈/出栈实现，不通过 C 函数调用，从而避免栈溢出。
    ///
    /// 生成的 C 代码形态（以 even/odd 互递归为例）：
    /// ```c
    /// static int even(int n) {
    ///     typedef struct { int func_id; int64_t p0; int stage; int64_t tmp0; int ret_func_id; int ret_stage; } Frame;
    ///     Frame stack[1024];
    ///     int sp = 0;
    ///     int result = 0;
    ///     stack[sp++] = (Frame){ .func_id = 0, .p0 = n, .stage = 0, .tmp0 = 0, .ret_func_id = -1, .ret_stage = 0 };
    ///     while (sp > 0) {
    ///         Frame *f = &stack[sp - 1];
    ///         switch (f->func_id) {
    ///         case 0: switch (f->stage) {
    ///             case 0:
    ///                 if (f->n <= 0) { result = 1; if (f->ret_func_id >= 0) { int rf=f->ret_func_id; int rs=f->ret_stage; sp--; f=&stack[sp-1]; f->func_id=rf; f->stage=rs; } else { sp--; } break; }
    ///                 f->stage = 1;
    ///                 stack[sp++] = (Frame){ .func_id = 1, .p0 = f->n - 1, .stage = 0, .tmp0 = 0, .ret_func_id = 0, .ret_stage = 1 };
    ///                 break;
    ///             case 1:
    ///                 f->tmp0 = result;
    ///                 f->stage = 2;
    ///                 break; // 无更多调用，直接返回（odd 只调用 even，even 的 base 处理返回）
    ///         } break;
    ///         case 1: switch (f->stage) {
    ///             case 0:
    ///                 if (f->n <= 0) { result = 0; ... }
    ///                 f->stage = 1;
    ///                 stack[sp++] = (Frame){ .func_id = 0, .p0 = f->n - 1, ... };
    ///                 break;
    ///             case 1:
    ///                 result = result; // odd(n) = even(n-1)，直接返回 result
    ///                 if (f->ret_func_id >= 0) { ... } else { sp--; }
    ///                 break;
    ///         } break;
    ///         }
    ///     }
    ///     return result;
    /// }
    /// ```
    fn gen_func_with_mutual_stack(
        &mut self,
        fid: usize,
        cname: String,
        owner: Option<u32>,
        mrt: &MutualRecTransform,
        entry_idx: usize,
    ) -> String {
        let s = self.s;
        let f = &s.funcs[fid];
        let body = f.body.as_ref().expect("mutual_rec_transform requires function body");
        let ret_ct = self.ct(&f.ret);
        let result_name = self.pv("result");
        let env_count = mrt.func_ids.len(); // 环内函数数量 (≥2)
        let param_count = mrt.param_count;
        let tmp_count = mrt.tmp_count;

        // ---------- 栈帧结构体字段 ----------
        let mut frame_fields: Vec<String> = Vec::new();
        frame_fields.push("int func_id".to_string());
        for (name, _, _) in &f.params {
            frame_fields.push(format!("int64_t {}", self.pv(name)));
        }
        frame_fields.push("int stage".to_string());
        for i in 0..tmp_count {
            frame_fields.push(format!("int64_t tmp{}", i));
        }
        frame_fields.push("int ret_func_id".to_string());
        frame_fields.push("int ret_stage".to_string());
        let frame_fields_str = frame_fields.join("; ");

        // ---------- 初始栈帧初始化值（用于外部入口） ----------
        // 注意：实际初始值由调用站点动态构造，这里只给出结构模板
        let init_p_values: Vec<String> = (0..param_count).map(|i| format!("p{}", i)).collect();
        let init_p_str = init_p_values.join(", ");

        // ---------- 收集每个环内函数的表达式节点引用（仅不可变借用 self.s） ----------
        let mut base_cond_nodes: Vec<&'a ast::N<ast::Expr>> = Vec::new();
        let mut base_expr_nodes: Vec<&'a ast::N<ast::Expr>> = Vec::new();
        let mut all_rec_arg_nodes: Vec<Vec<Vec<&'a ast::N<ast::Expr>>>> = Vec::new();

        for env_idx in 0..env_count {
            let env_fid = mrt.func_ids[env_idx];
            let env_f = &s.funcs[env_fid];
            let env_body = env_f.body.as_ref().expect("mutual_rec requires body");

            let bc_node = s
                .find_expr_by_id(env_body, mrt.base_cond_ids[env_idx])
                .expect("base_cond_id not found");
            let be_node = s
                .find_expr_by_id(env_body, mrt.base_expr_ids[env_idx])
                .expect("base_expr_id not found");
            base_cond_nodes.push(bc_node);
            base_expr_nodes.push(be_node);

            let mut func_rec_arg_nodes: Vec<Vec<&'a ast::N<ast::Expr>>> = Vec::new();
            for site in &mrt.rec_sites_per_func[env_idx] {
                let mut arg_nodes: Vec<&'a ast::N<ast::Expr>> = Vec::new();
                for &arg_id in &site.arg_ids {
                    let arg_node = s
                        .find_expr_by_id(env_body, arg_id)
                        .expect("rec_arg id not found");
                    arg_nodes.push(arg_node);
                }
                func_rec_arg_nodes.push(arg_nodes);
            }
            all_rec_arg_nodes.push(func_rec_arg_nodes);
        }

        // ---------- 生成带 f-> 前缀的 C 表达式字符串（每次独立可变借用 self，内联 FnGen） ----------
        let mut base_cond_cs: Vec<String> = Vec::new();
        let mut base_expr_cs: Vec<String> = Vec::new();
        let mut all_rec_arg_cs: Vec<Vec<Vec<String>>> = Vec::new();

        let saved_cur_inst = self.cur_inst;
        for env_idx in 0..env_count {
            let env_fid = mrt.func_ids[env_idx];
            let env_f = &s.funcs[env_fid];
            // 槽键按函数隔离后，生成环内其他函数的表达式必须切到该函数的实例号，
            // 否则 slot(id) 查不到 Res::Local，参数会被误生成 v_n（Frame 字段实际是 p_n）。
            self.cur_inst = s.inst_slot_of.get(&env_fid).copied().unwrap_or(0);

            let bc = {
                let mut fg = crate::backend::codegen_fn::FnGen::new(
                    self, env_f, cname.clone(), owner, false);
                fg.stack_prefix = Some("f->".to_string());
                fg.gen_expr_ref(base_cond_nodes[env_idx].id, base_cond_nodes[env_idx], None)
            };
            base_cond_cs.push(bc);

            let be = {
                let mut fg = crate::backend::codegen_fn::FnGen::new(
                    self, env_f, cname.clone(), owner, false);
                fg.stack_prefix = Some("f->".to_string());
                fg.gen_expr_ref(base_expr_nodes[env_idx].id, base_expr_nodes[env_idx], None)
            };
            base_expr_cs.push(be);

            let mut func_rec_args: Vec<Vec<String>> = Vec::new();
            for site_idx in 0..mrt.rec_sites_per_func[env_idx].len() {
                let mut args: Vec<String> = Vec::new();
                for arg_node in &all_rec_arg_nodes[env_idx][site_idx] {
                    let arg_c = {
                        let mut fg = crate::backend::codegen_fn::FnGen::new(
                            self, env_f, cname.clone(), owner, false);
                        fg.stack_prefix = Some("f->".to_string());
                        fg.gen_expr_ref(arg_node.id, *arg_node, None)
                    };
                    args.push(arg_c);
                }
                func_rec_args.push(args);
            }
            all_rec_arg_cs.push(func_rec_args);
        }
        self.cur_inst = saved_cur_inst;

        // ---------- 函数签名（保持原签名，外部调用无感知） ----------
        let static_kw = if f.attrs.iter().any(|a| a.name == "export") || self.compile_stdlib_mod.is_some() {
            ""
        } else {
            "static"
        };
        let mut params_str: Vec<String> = Vec::new();
        for (name, ty, borrow) in &f.params {
            let ct = self.ct(ty);
            let ct_str = if borrow.is_some() {
                match borrow.as_ref() {
                    Some(BorrowKind::Const) => format!("const {}*", ct),
                    _ => format!("{}*", ct),
                }
            } else {
                ct
            };
            params_str.push(format!("{} {}", ct_str, self.pv(name)));
        }
        if params_str.is_empty() {
            params_str.push("void".to_string());
        }
        let sig = if static_kw.is_empty() {
            format!("{} {}({}) {{", ret_ct, cname, params_str.join(", "))
        } else {
            format!("static {} {}({}) {{", ret_ct, cname, params_str.join(", "))
        };

        // ---------- 生成 C 代码 ----------
        let mut code: Vec<String> = Vec::new();
        code.push(sig);

        // 结构体定义
        code.push(format!("    typedef struct {{ {}; }} Frame;", frame_fields_str));
        code.push("    Frame stack[1024];".to_string());
        code.push("    int sp = 0;".to_string());
        code.push(format!("    {} {} = 0;", ret_ct, result_name));

        // 初始栈帧：func_id = entry_idx, 参数 = 调用传入的参数, stage = 0, tmp = 0, ret_func_id = -1, ret_stage = 0
        let mut init_vals: Vec<String> = Vec::new();
        init_vals.push(format!("{}", entry_idx)); // func_id
        for i in 0..param_count {
            init_vals.push(self.pv(&f.params[i].0)); // p0 = arg0, ...
        }
        init_vals.push("0".to_string()); // stage
        for _ in 0..tmp_count {
            init_vals.push("0".to_string()); // tmp
        }
        init_vals.push("-1".to_string()); // ret_func_id = -1 (外部入口)
        init_vals.push("0".to_string()); // ret_stage
        code.push(format!(
            "    stack[sp++] = (Frame){{ {} }};",
            init_vals.join(", ")
        ));
        code.push("    while (sp > 0) {".to_string());
        code.push("        Frame *f = &stack[sp - 1];".to_string());
        code.push("        switch (f->func_id) {".to_string());

        // 为每个环内函数生成 case 分支
        for env_idx in 0..env_count {
            let sites = &mrt.rec_sites_per_func[env_idx];
            let k = sites.len();
            code.push(format!("        case {}: {{", env_idx));
            code.push("            switch (f->stage) {".to_string());

            // stage 0: 基准检查，否则进入第一个调用
            code.push("                case 0:".to_string());
            code.push(format!(
                "                    if ({}) {{",
                base_cond_cs[env_idx]
            ));
            code.push(format!("                        {} = {};", result_name, base_expr_cs[env_idx]));
            // 返回：若有调用者，恢复到调用者帧；否则出栈
            code.push("                        if (f->ret_func_id >= 0) {".to_string());
            code.push("                            int rf = f->ret_func_id;".to_string());
            code.push("                            int rs = f->ret_stage;".to_string());
            code.push("                            sp--;".to_string());
            code.push("                            f = &stack[sp - 1];".to_string());
            code.push("                            f->func_id = rf;".to_string());
            code.push("                            f->stage = rs;".to_string());
            code.push("                        } else {".to_string());
            code.push("                            sp--;".to_string());
            code.push("                        }".to_string());
            code.push("                    }".to_string()); // if base_cond
            code.push("                    else {".to_string()); // else: enter first call

            if k > 0 {
                // 进入第一个调用站点
                let site0 = &sites[0];
                code.push(format!(
                    "                    f->stage = {};",
                    site0.return_stage
                ));
                code.push("                    stack[sp++] = (Frame){".to_string());
                code.push(format!("                        .func_id = {},", site0.target_func_idx));
                for (j, arg_c) in all_rec_arg_cs[env_idx][0].iter().enumerate() {
                    let pname = &f.params[j].0;
                    code.push(format!("                        .{} = {},", self.pv(pname), arg_c));
                }
                code.push("                        .stage = 0,".to_string());
                for i in 0..tmp_count {
                    code.push(format!("                        .tmp{} = 0,", i));
                }
                code.push(format!("                        .ret_func_id = {},", env_idx));
                code.push(format!("                        .ret_stage = {},", site0.return_stage));
                code.push("                    };".to_string());
                code.push("                    }".to_string()); // close else
            }
            code.push("                    break;".to_string());

            // stage 1..k-1: 从前一个站点返回，保存到 tmp，进入下一个调用
            for i in 1..k {
                let site = &sites[i];
                let prev_site = &sites[i - 1];
                code.push(format!("                case {}:", i));
                // 保存前一个调用结果到 tmp
                if prev_site.save_to_tmp {
                    if let Some(tmp_idx) = prev_site.tmp_idx {
                        code.push(format!("                    f->tmp{} = {};", tmp_idx, result_name));
                    }
                }
                code.push(format!(
                    "                    f->stage = {};",
                    site.return_stage
                ));
                // 压入下一个调用
                code.push("                    stack[sp++] = (Frame){".to_string());
                code.push(format!("                        .func_id = {},", site.target_func_idx));
                for (j, arg_c) in all_rec_arg_cs[env_idx][i].iter().enumerate() {
                    let pname = &f.params[j].0;
                    code.push(format!("                        .{} = {},", self.pv(pname), arg_c));
                }
                code.push("                        .stage = 0,".to_string());
                for ti in 0..tmp_count {
                    code.push(format!("                        .tmp{} = 0,", ti));
                }
                code.push(format!("                        .ret_func_id = {},", env_idx));
                code.push(format!("                        .ret_stage = {},", site.return_stage));
                code.push("                    };".to_string());
                code.push("                    break;".to_string());
            }

            // stage k: 最后一个站点返回，合并结果，返回给调用者
            if k > 0 {
                let last_site = &sites[k - 1];
                code.push(format!("                case {}:", k));
                if let (Some(op), Some(left_tmp)) =
                    (&last_site.combine_op, last_site.combine_left_tmp)
                {
                    code.push(format!(
                        "                    {} = f->tmp{} {} {};",
                        result_name, left_tmp, op, result_name
                    ));
                }
                // 返回给调用者
                code.push("                    if (f->ret_func_id >= 0) {".to_string());
                code.push("                        int rf = f->ret_func_id;".to_string());
                code.push("                        int rs = f->ret_stage;".to_string());
                code.push("                        sp--;".to_string());
                code.push("                        f = &stack[sp - 1];".to_string());
                code.push("                        f->func_id = rf;".to_string());
                code.push("                        f->stage = rs;".to_string());
                code.push("                    } else {".to_string());
                code.push("                        sp--;".to_string());
                code.push("                    }".to_string());
                code.push("                    break;".to_string());
            }

            code.push("            }".to_string()); // switch (f->stage)
            code.push("        } break;".to_string()); // case env_idx
        }

        code.push("        }".to_string()); // switch (f->func_id)
        code.push("    }".to_string()); // while
        code.push(format!("    return {};", result_name));
        code.push("}".to_string());

        code.join("\n")
    }

    pub fn gen_type_methods(
        &mut self,
        d: &TypeDef,
        debug_info: bool,
        path: &str,
    ) -> Vec<String> {
        let mut out = Vec::new();
        // 为每个构造函数生成 init + new 函数（ctor 名即类名，方案 B）
        for (ctor_name, &ctor_fid) in &d.ctors {
            // 标准库预编译时，只生成目标模块的构造函数
            if self.skip_stdlib && !self.should_gen_func(ctor_fid) {
                continue;
            }
            let ctor_c = self.gen_ctor(d, ctor_name, ctor_fid);
            if debug_info {
                // ctor_fid 对应的 FuncInfo 行号
                out.push(format!(
                    "#line {} \"{}\"\n{}",
                    self.s.funcs[ctor_fid].tok.line, path, ctor_c
                ));
            } else {
                out.push(ctor_c);
            }
        }
        let method_ids: Vec<usize> = d.methods.values().copied().collect();
        for fid in &method_ids {
            // 接口方法：抽象方法无 C 定义，默认方法由 run() 的 interface 默认方法
            // 循环统一输出；仅 @data 自动生成的方法需在此生成。
            if d.kind == "interface"
                && !(d.is_data
                    && self.s.funcs[*fid].body.is_none()
                    && matches!(
                        self.s.funcs[*fid].name.as_str(),
                        "equals" | "hashCode" | "toString"
                    ))
            {
                continue;
            }
            // 标准库预编译时，只生成目标模块的方法
            if self.skip_stdlib && !self.should_gen_func(*fid) {
                continue;
            }
            // 扩展方法不进入虚表，不走 gen_func 的常规路径，单独生成独立 C 函数
            if self.s.funcs[*fid].is_extension {
                continue;
            }
            let nm = format!(
                "{}__{}",
                self.class_name(d.id, d),
                san(&self.s.funcs[*fid].name)
            );
            // @data 自动生成的 equals/hashCode/toString：直接生成 C 代码，
            // 体为 None 的 FuncInfo 不适合走 gen_func（会生成空函数体）。
            // 用户若已显式定义同名方法，body 非 None，应走正常 gen_func 路径。
            if d.is_data
                && self.s.funcs[*fid].body.is_none()
                && matches!(
                    self.s.funcs[*fid].name.as_str(),
                    "equals" | "hashCode" | "toString"
                )
            {
                let decl = self.gen_data_class_method_decl(d, &self.s.funcs[*fid], &nm);
                self.fn_decls.push(decl);
                let body = self.gen_data_class_method_body(d, &self.s.funcs[*fid], &nm);
                if debug_info {
                    out.push(format!(
                        "#line {} \"{}\"\n{}",
                        self.s.funcs[*fid].tok.line, path, body
                    ));
                } else {
                    out.push(body);
                }
                continue;
            }
            let func_c = self.gen_func(*fid, nm, Some(d.id));
            if debug_info {
                out.push(format!(
                    "#line {} \"{}\"\n{}",
                    self.s.funcs[*fid].tok.line, path, func_c
                ));
            } else {
                out.push(func_c);
            }
        }
        // 扩展方法：生成独立 C 函数 {TypeName}__{methodName}，首参为接收者 void* self_，
        // 不进入虚表。与普通方法同命名约定，由 codegen_expr 生成直接调用。
        for fid in &method_ids {
            if self.skip_stdlib && !self.should_gen_func(*fid) {
                continue;
            }
            if !self.s.funcs[*fid].is_extension {
                continue;
            }
            let nm = format!(
                "{}__{}",
                self.class_name(d.id, d),
                san(&self.s.funcs[*fid].name)
            );
            let func_c = self.gen_func(*fid, nm, Some(d.id));
            if debug_info {
                out.push(format!(
                    "#line {} \"{}\"\n{}",
                    self.s.funcs[*fid].tok.line, path, func_c
                ));
            } else {
                out.push(func_c);
            }
        }
        out
    }

    /// 为 @data 数据类生成 equals/hashCode/toString 的 C 函数声明（推入 fn_decls）。
    /// 签名与 gen_func 的 decl() 保持一致：首参 `void* self_`，其后为方法形参。
    fn gen_data_class_method_decl(&mut self, d: &TypeDef, f: &crate::sema::FuncInfo<'a>, cname: &str) -> String {
        let is_class = d.kind == "class";
        let ret_c = self.ct(&f.ret);
        let mut ps: Vec<String> = vec!["void*".to_string()]; // self_
        for (pname, pty, _borrow) in &f.params {
            let pt = if is_class && self.is_ref_type(pty) {
                if let Some(shared) = self.shared_class_name(d) {
                    format!("{}*", shared)
                } else {
                    format!("{}*", self.class_name(d.id, d))
                }
            } else {
                self.ct(pty)
            };
            ps.push(format!("{} {}", pt, self.pv(pname)));
        }
        format!("static {} {}({});", ret_c, cname, ps.join(", "))
    }

    /// 为 @data 数据类生成 equals/hashCode/toString 的 C 函数定义。
    /// 支持 class/struct（字段比较）、interface（胖指针 obj/vt 比较）、enum（uint32_t 直接比较）。
    fn gen_data_class_method_body(&mut self, d: &TypeDef, f: &crate::sema::FuncInfo<'a>, cname: &str) -> String {
        let is_class = d.kind == "class";
        let is_struct = d.kind == "struct";
        let is_enum = d.kind == "enum";
        let is_interface = d.kind == "interface";
        let ret_c = self.ct(&f.ret);
        let fields: &[(String, Ty, Option<String>, u32)] = &d.fields;

        // 参数声明（用于函数体中的形参列表）
        let param_decls: Vec<String> = f.params.iter().map(|(pname, pty, _)| {
            let pt = if is_class && self.is_ref_type(pty) {
                if let Some(shared) = self.shared_class_name(d) {
                    format!("{}*", shared)
                } else {
                    format!("{}*", self.class_name(d.id, d))
                }
            } else {
                self.ct(pty)
            };
            format!("{} {}", pt, self.pv(pname))
        }).collect();
        let param_str = if param_decls.is_empty() {
            "void".to_string()
        } else {
            param_decls.join(", ")
        };

        match f.name.as_str() {
            "equals" => {
                // 比较体
                let cmp_body: String;
                // self 声明
                let self_decl: String;
                // other 声明（other 形参名固定为 p_other）
                let other_decl: String;

                if is_enum {
                    // enum：C 层为 uint32_t，直接按值比较
                    self_decl = "uint32_t* self = (uint32_t*)self_;".to_string();
                    other_decl = "uint32_t o = p_other;".to_string();
                    cmp_body = "return *self == o;".to_string();
                } else if is_interface {
                    // interface：胖指针 { void* obj; Iface_Xxx_VT* vt; }，按值传递
                    let iface_name = format!("Iface_{}", self.iface_base_name(d.id, d, &[]));
                    self_decl = format!("{}* self = ({}*)self_;", iface_name, iface_name);
                    other_decl = format!("{} o = p_other;", iface_name);
                    cmp_body = "return self->obj == o.obj && self->vt == o.vt;".to_string();
                } else if is_struct {
                    // struct：按值传递 other，通过 .f_x 访问字段
                    let cn = self.class_name(d.id, d);
                    self_decl = format!("{}* self = ({}*)self_;", cn, cn);
                    other_decl = format!("{} o = p_other;", cn);
                    let mut comps: Vec<String> = Vec::new();
                    for (fname, fty, _, _) in fields {
                        let fc = san(fname);
                        if matches!(&**fty, TyS::Str) {
                            comps.push(format!("ax_str_eq(self->f_{}, o.f_{})", fc, fc));
                        } else {
                            comps.push(format!("self->f_{} == o.f_{}", fc, fc));
                        }
                    }
                    cmp_body = if comps.is_empty() {
                        "return true;".to_string()
                    } else {
                        format!("return {};", comps.join(" && "))
                    };
                } else {
                    // class：other 是指针，通过 o->f_x 访问字段
                    let cn = self.class_name(d.id, d);
                    self_decl = format!("{}* self = ({}*)self_;", cn, cn);
                    other_decl = format!("{}* o = ({}*)p_other;", cn, cn);
                    let mut comps: Vec<String> = Vec::new();
                    for (fname, fty, _, _) in fields {
                        let fc = san(fname);
                        if matches!(&**fty, TyS::Str) {
                            comps.push(format!("ax_str_eq(self->f_{}, o->f_{})", fc, fc));
                        } else {
                            comps.push(format!("self->f_{} == o->f_{}", fc, fc));
                        }
                    }
                    cmp_body = if comps.is_empty() {
                        "return true;".to_string()
                    } else {
                        format!("return {};", comps.join(" && "))
                    };
                }

                format!(
                    "static {} {}(void* self_, {}) {{\n    {}\n    {}\n    {}\n}}",
                    ret_c, cname, param_str,
                    self_decl, other_decl, cmp_body
                )
            }
            "hashCode" => {
                let body: String;
                let self_decl: String;

                if is_enum {
                    self_decl = "uint32_t* self = (uint32_t*)self_;".to_string();
                    body = "return (int64_t)*self;".to_string();
                } else if is_interface {
                    let iface_name = format!("Iface_{}", self.iface_base_name(d.id, d, &[]));
                    self_decl = format!("{}* self = ({}*)self_;", iface_name, iface_name);
                    body = format!(
                        "return (int64_t)(uintptr_t)self->obj ^ (int64_t)(uintptr_t)self->vt;"
                    );
                } else {
                    let cn = self.class_name(d.id, d);
                    self_decl = format!("{}* self = ({}*)self_;", cn, cn);
                    let mut terms: Vec<String> = Vec::new();
                    for (fname, fty, _, _) in fields {
                        let fc = san(fname);
                        if matches!(&**fty, TyS::Str) {
                            terms.push(format!("(int64_t)ax_str_len(self->f_{})", fc));
                        } else {
                            terms.push(format!("(int64_t)self->f_{}", fc));
                        }
                    }
                    body = if terms.is_empty() {
                        "return 0;".to_string()
                    } else {
                        format!("return {};", terms.join(" ^ "))
                    };
                }

                format!(
                    "static {} {}(void* self_) {{\n    {}\n    {}\n}}",
                    ret_c, cname, self_decl, body
                )
            }
            "toString" => {
                let body_lines: Vec<String>;
                let self_decl: String;

                if is_enum {
                    self_decl = "uint32_t* self = (uint32_t*)self_;".to_string();
                    body_lines = vec![
                        "ax_sb_push_int(&sb, (int64_t)*self);".to_string(),
                        "return ax_sb_finish(&sb);".to_string(),
                    ];
                } else if is_interface {
                    let iface_name = format!("Iface_{}", self.iface_base_name(d.id, d, &[]));
                    self_decl = format!("{}* self = ({}*)self_;", iface_name, iface_name);
                    body_lines = vec![
                        format!("ax_sb_push(&sb, AX_S(\"{}{{\"));", iface_name),
                        "ax_sb_push_cstr(&sb, \"obj=\");".to_string(),
                        "ax_sb_push_int(&sb, (int64_t)(uintptr_t)self->obj);".to_string(),
                        "ax_sb_push(&sb, AX_S(\", vt=\"));".to_string(),
                        "ax_sb_push_int(&sb, (int64_t)(uintptr_t)self->vt);".to_string(),
                        "ax_sb_push(&sb, AX_S(\"}}\"));".to_string(),
                        "return ax_sb_finish(&sb);".to_string(),
                    ];
                } else {
                    let cn = self.class_name(d.id, d);
                    self_decl = format!("{}* self = ({}*)self_;", cn, cn);
                    let mut pushes: Vec<String> = Vec::new();
                    pushes.push(format!("ax_sb_push(&sb, AX_S(\"{}{{\"));", cn));
                    for (i, (fname, fty, _, _)) in fields.iter().enumerate() {
                        let fc = san(fname);
                        if i > 0 {
                            pushes.push(format!("ax_sb_push(&sb, AX_S(\", \"));"));
                        }
                        pushes.push(format!("ax_sb_push_cstr(&sb, \"{}=\");", fname));
                        if matches!(&**fty, TyS::Str) {
                            pushes.push(format!("ax_sb_push(&sb, self->f_{});", fc));
                        } else {
                            pushes.push(format!("ax_sb_push_int(&sb, (int64_t)self->f_{});", fc));
                        }
                    }
                    pushes.push(format!("ax_sb_push(&sb, AX_S(\"}}\"));"));
                    pushes.push("return ax_sb_finish(&sb);".to_string());
                    body_lines = pushes;
                }

                let body = body_lines.join("\n    ");
                format!(
                    "static {} {}(void* self_) {{\n    ax_sb sb;\n    ax_sb_init(&sb);\n    {}\n    {}\n}}",
                    ret_c, cname, self_decl, body
                )
            }
            _ => String::new(),
        }
    }

    /// 为给定类 d 生成构造函数 C 定义（init_* + new_*）。`ctor_name` 为构造函数名，
    /// `ctor_fid` 为构造函数在 funcs 表中的索引。
    pub fn gen_ctor(&mut self, d: &TypeDef, ctor_name: &str, ctor_fid: usize) -> String {
        let mut out = Vec::new();
        let nm = format!("{}__init_{}", self.class_name(d.id, d), ctor_name);
        // 槽键：实例类的 ctor 是实例函数，用它的实例号；普通类回 0
        self.cur_inst = self.s.inst_slot_of.get(&ctor_fid).copied().unwrap_or(0);
        let ctor_params: Vec<(String, Ty, Option<BorrowKind>)> = self.s.funcs[ctor_fid].params.clone();
        let ctor_varargs = self.s.funcs[ctor_fid].varargs && !self.s.funcs[ctor_fid].varargs_pack;
        let erase = self.shared_class_name(d).is_some();
        let mut ps = vec!["void* self_".to_string()];
        for (n, t, _b) in &ctor_params {
            ps.push(format!("{} {}", self.ct_conv(t, erase), self.pv(n)));
        }
        if ctor_varargs {
            ps.push("...".to_string());
        }
        self.fn_decls
            .push(format!("static void {}({});", nm, ps.join(", ")));
        let f: &'s crate::sema::FuncInfo<'a> = &self.s.funcs[ctor_fid];
        let ctor_body_opt = f.body;
        let mut fg = crate::backend::codegen_fn::FnGen::new(self, f, nm.clone(), Some(d.id), true);
        out.push(fg.ctor_body(d, &nm, ctor_body_opt));
        // new —— 仅 class 生成：struct/union 是纯值聚合，没有 vt/__tag 对象头，
        // 生成 class 式 __new（写 `t->__tag`）会产生非法 C（历史 bug）。
        if d.kind != "class" {
            return out.join("\n");
        }
        let nm2 = format!("{}__new_{}", self.class_name(d.id, d), ctor_name);
        let mut ps2 = Vec::new();
        for (n, t, _b) in &ctor_params {
            ps2.push(format!("{} {}", self.ct_conv(t, erase), self.pv(n)));
        }
        // 变参构造函数：`__new_` 声明/定义同样带 `...`，接受任意多个实参
        //（构造体内读不到可变参数，多余实参直接忽略，与顶层/方法一致）。
        if ctor_varargs {
            ps2.push("...".to_string());
        }
        let ps2 = if ps2.is_empty() {
            "void".to_string()
        } else {
            ps2.join(", ")
        };
        self.fn_decls
            .push(format!("static {}* {}({});", self.class_name(d.id, d), nm2, ps2));
        let mut call = vec!["(void*)t".to_string()];
        for (n, _, _) in &ctor_params {
            call.push(self.pv(n));
        }
        let gargs: Vec<Ty> = d
            .generics
            .iter()
            .map(|g| Rc::new(TyS::Param(g.0.clone())) as Ty)
            .collect();
        let tag = tag_of(&t_named(DefId::Id(d.id), gargs));
        let cname_c = self.class_name(d.id, d);
        out.push(format!(
            "static {0}* {1}({2}) {{\n  {0}* t = ({0}*)ax_calloc(1, (int64_t)sizeof({0}));\n  t->vt = &{3}__VT_;\n  t->__tag = {4}u;\n  {5}({6});\n  return t;\n}}",
            cname_c,
            nm2,
            ps2,
            cname_c,
            tag,
            nm,
            call.join(", ")
        ));
        out.join("\n")
    }

    /// 为所有非泛型类生成 C 虚表（struct ..._VT）。可擦除的泛型实例共用同一套 vtable，
    /// 仅首次生成并通过 `vt_shared_done` 去重。
    pub fn build_vtables(&mut self) -> Vec<String> {
        let mut out = Vec::new();
        let mut vt_shared_done: HashSet<String> = HashSet::new();
        for (ti, d) in self.s.typedefs.iter().enumerate() {
            if d.kind != "class" || !d.generics.is_empty() {
                continue;
            }
            // stdlib 预编译模式（compile_stdlib_mod=Some）：联合环境的 typedefs
            // 含 extras 各模块的类，其方法体不在本 TU；为它们生成 vtable 会产生
            // 未定义引用（0.0.32 compile-std 大面积 .o 失败的根因）。只保留
            // 入口模块自己的类（联合编译时入口 typedef_mod=None）。
            if self.compile_stdlib_mod.is_some() {
                let owner = self.s.typedef_mod.get(ti).cloned().flatten();
                if owner.is_some() {
                    continue;
                }
            }
            // 可擦除的泛型实例：使用共享名生成 vtable，仅首次生成
            let cname = if let Some(shared) = self.shared_class_name(d) {
                if !vt_shared_done.insert(shared.clone()) {
                    continue; // 该共享名的 vtable 已由前一个实例生成
                }
                shared
            } else {
                san(strip_std_prefix(&d.name))
            };
            let d = d.clone();
            let erase = self.shared_class_name(&d).is_some();
            let entries = self.vt_entries(&d);
            let mut lines = vec![
                format!("typedef struct {0}_VT {0}_VT;", cname),
                format!("struct {}_VT {{", cname),
            ];
            for (name, ret, ptys, va) in &entries {
                let mut ps = vec!["void*".to_string()];
                for (p, borrow) in ptys {
                    let ct = self.ct_conv(p, erase);
                    let pt = match borrow {
                        Some(BorrowKind::Const) => format!("const {}*", ct),
                        Some(_) => format!("{}*", ct),
                        None => ct,
                    };
                    ps.push(pt);
                }
                // 变参虚方法：成员函数指针必须带 `...`，否则调用点传额外实参
                // 时 C 编译器报 "too many arguments"，且与实现函数（含 `...`）类型不兼容。
                if *va {
                    ps.push("...".to_string());
                }
                lines.push(format!("  {} (*{})({});", self.ct_conv(ret, erase), san(name), ps.join(", ")));
            }
            if entries.is_empty() {
                lines.push("  uint8_t _empty;".to_string());
            }
            lines.push("};".to_string());
            // 方法不在本 TU 生成（skip_stdlib 跳过，定义由预编译 .o 的全局符号
            // 提供）时，vtable 初始化器里的函数名必须先有声明，否则 C 编译器
            // 报 "undeclared here"（C11 禁止隐式函数声明）。
            let mut extern_decls: Vec<String> = Vec::new();
            lines.push(format!("static {}_VT {}__VT_ = {{", cname, cname));
            for (i, (name, ret, ptys, va)) in entries.iter().enumerate() {
                let owner = self.vt_impl_owner(&d, name);
                let owner_d = self.s.typedefs[owner as usize].clone();
                let impl_ = format!(
                    "{}__{}",
                    self.class_name(owner_d.id, &owner_d),
                    san(name)
                );
                if let Some(fid) = owner_d.methods.get(name.as_str()).copied() {
                    if self.skip_stdlib && !self.should_gen_func(fid) {
                        let mut ps = vec!["void*".to_string()];
                        for (p, borrow) in ptys {
                            let ct = self.ct_conv(p, erase);
                            let pt = match borrow {
                                Some(BorrowKind::Const) => format!("const {}*", ct),
                                Some(_) => format!("{}*", ct),
                                None => ct,
                            };
                            ps.push(pt);
                        }
                        if *va {
                            ps.push("...".to_string());
                        }
                        extern_decls.push(format!(
                            "{} {}({});",
                            self.ct_conv(ret, erase),
                            impl_,
                            ps.join(", ")
                        ));
                    }
                }
                let sep = if i + 1 < entries.len() { "," } else { "" };
                lines.push(format!("  {}{}", impl_, sep));
            }
            if entries.is_empty() {
                lines.push("  0".to_string());
            }
            lines.push("};".to_string());
            if !extern_decls.is_empty() {
                out.push(extern_decls.join("\n"));
            }
            out.push(lines.join("\n"));
        }
        out
    }

    /// (类, interface) shim 虚表：把实现类的方法（沿继承链找 override）按
    /// interface 方法序填进 `Iface_X_VT`。interface 接收者调用时经
    /// `tv.vt` 走到这里，实现动态派发（GAP #13）。
    pub fn build_iface_vtables(&mut self) -> Vec<String> {
        let mut out = Vec::new();
        for (ti, d) in self.s.typedefs.iter().enumerate() {
            if d.kind != "class" || !d.generics.is_empty() {
                continue;
            }
            // stdlib 预编译模式（compile_stdlib_mod=Some）：只保留入口模块自己的类，
            // 避免为其他标准库模块的类生成引用跨模块函数的 interface VT（如 alloc.c
            // 里出现 context 模块的 emptyCtx__Context__VT_ 却找不到 emptyCtx__deadline）。
            if self.compile_stdlib_mod.is_some() {
                let owner = self.s.typedef_mod.get(ti).cloned().flatten();
                if owner.is_some() {
                    continue;
                }
            }
            let d = d.clone();
            // 本类 + 各级父类直接 implement 的 interface 全集
            let mut ifaces: Vec<u32> = Vec::new();
            let mut cur = Some(d.id);
            while let Some(c) = cur {
                let cd = &self.s.typedefs[c as usize];
                for &(i, _) in &cd.impls {
                    ifaces.push(i);
                }
                cur = cd.parent;
            }
            ifaces.sort();
            ifaces.dedup();
            // implement Pet 蕴含也实现 Pet extends 链上的所有父 interface，
            // 每个都要有 shim（`Animal a = new Dog()` 用的是 Dog__Animal__VT_）
            let mut expanded: Vec<u32> = Vec::new();
            for i in ifaces {
                let mut stack = vec![i];
                while let Some(x) = stack.pop() {
                    if expanded.contains(&x) {
                        continue;
                    }
                    expanded.push(x);
                    if let Some(td) = self.s.typedefs.get(x as usize) {
                        for &e in &td.extends {
                            stack.push(e);
                        }
                    }
                }
            }
            expanded.sort();
            expanded.dedup();
            // interface id → 类型实参映射（用于泛型接口单态化：Box$int64 : I<int>）
            let impl_args_map: HashMap<u32, Vec<Ty>> = d
                .impls
                .iter()
                .map(|&(iface_id, ref args)| (iface_id, args.clone()))
                .collect();

            for i in expanded {
                let id = self.s.typedefs[i as usize].clone();
                let entries = self.iface_entries(&id);
                let args = impl_args_map
                    .get(&i)
                    .cloned()
                    .unwrap_or_default();
                // 确保 per-instantiation 接口胖指针类型与 vtable 结构体类型已生成
                //（如 `Iface_I_g_int` / `Iface_I_g_int_VT`），字段按实参替换后的签名定型。
                self.need_iface_inst(&id, &args);
                let base = self.iface_base_name(id.id, &id, &args);
                let iname = format!("Iface_{}", base);
                let vt_name = format!("{}__{}__VT_", self.class_name(d.id, &d), base);
                let mut lines = vec![format!(
                    "static {}_VT {} = {{",
                    iname, vt_name
                )];

                // 构建 interface 类型参数 → 实参替换映射（如 `I<int>` 中 T → int）
                let subst: Option<HashMap<String, Ty>> = impl_args_map
                    .get(&i)
                    .and_then(|args| {
                        let id_td = &self.s.typedefs[i as usize];
                        if args.len() != id_td.generics.len() {
                            return None;
                        }
                        let mut map = HashMap::new();
                        for ((gname, _), arg) in id_td.generics.iter().zip(args.iter()) {
                            map.insert(gname.clone(), arg.clone());
                        }
                        Some(map)
                    });

                for (k, (mname, sig_ret, sig_params, _sig_fid)) in entries.iter().enumerate() {
                    let sep = if k + 1 < entries.len() { "," } else { "" };

                    // 对接口方法签名应用类型实参替换（如 `I<int>::getValue()` 返回 int 而非 T）
                    let (sub_ret, sub_params) = match &subst {
                        Some(s) => (
                            self.s.subst_ty(sig_ret, s),
                            sig_params
                                .iter()
                                .map(|p| self.s.subst_ty(p, s))
                                .collect::<Vec<_>>(),
                        ),
                        None => (sig_ret.clone(), sig_params.clone()),
                    };

                    let entry = match self.class_impl_owner(&d, mname) {
                        Some(owner) => {
                            let od = self.s.typedefs[owner as usize].clone();
                            let impl_fid = match od.methods.get(mname) {
                                Some(&f) => f,
                                None => usize::MAX,
                            };
                            let direct = format!(
                                "{}__{}",
                                self.class_name(od.id, &od),
                                san(mname)
                            );
                            // Self 适配（文稿 7.1）：签名参数声明为 interface
                            // （Self），实现参数是实现类——C 函数指针类型不同，
                            // 生成转换 thunk（取胖指针 obj 落到实现类指针）。
                            let adapter = match (impl_fid != usize::MAX)
                                .then(|| ())
                                .map(|_| {
                                    let impl_f = &self.s.funcs[impl_fid];
                                    (
                                        impl_f.params.iter().map(|p| p.1.clone()).collect::<Vec<_>>(),
                                        sub_params.clone(),
                                        sub_ret.clone(),
                                    )
                                }) {
                                Some((ipts, spts, ret)) if ipts != spts => {
                                    let ad = format!(
                                        "{}__{}__ad",
                                        self.class_name(od.id, &od),
                                        san(mname)
                                    );
                                    let erase = self.is_erased_class(od.id);
                                    let ret_c = self.ct_conv(&ret, erase);
                                    let mut ps_decl = vec!["void* self_".to_string()];
                                    let mut args = vec!["self_".to_string()];
                                    for (j, (sp, ip)) in spts.iter().zip(ipts.iter()).enumerate() {
                                        let pn = format!("p{}_{}", j, k);
                                        ps_decl.push(format!("{} {}", self.ct_conv(sp, erase), pn));
                                        let conv = match (&**sp, &**ip) {
                                            (
                                                TyS::Named(DefId::Id(i), _),
                                                TyS::Named(DefId::Id(c), _),
                                            ) => {
                                                let is_iface = self
                                                    .s
                                                    .typedefs
                                                    .get(*i as usize)
                                                    .map_or(false, |td| td.kind == "interface");
                                                let is_class = self
                                                    .s
                                                    .typedefs
                                                    .get(*c as usize)
                                                    .map_or(false, |td| td.kind == "class");
                                                if is_iface && is_class {
                                                    format!("({}){}.obj", self.ct(ip), pn)
                                                } else {
                                                    pn.clone()
                                                }
                                            }
                                            _ => pn.clone(),
                                        };
                                        args.push(conv);
                                    }
                                    let proto = format!(
                                        "static {} {}(void*, {});",
                                        ret_c,
                                        ad,
                                        spts
                                            .iter()
                                            .map(|p| self.ct_conv(p, erase))
                                            .collect::<Vec<_>>()
                                            .join(", ")
                                    );
                                    let def = format!(
                                        "static {} {}({}) {{\n  return {}({});\n}}",
                                        ret_c,
                                        ad,
                                        ps_decl.join(", "),
                                        direct,
                                        args.join(", ")
                                    );
                                    self.fn_decls.push(proto);
                                    self.extra_fns.push(def);
                                    ad
                                }
                                _ => direct,
                            };
                            adapter
                        }
                        None => {
                            // 类链上没有实现：用 interface 默认方法体
                            format!(
                                "{}__{}",
                                self.class_name(id.id, &id),
                                san(mname)
                            )
                        }
                    };
                    lines.push(format!("  {}{}", entry, sep));
                }
                if entries.is_empty() {
                    lines.push("  0".to_string());
                }
                lines.push("};".to_string());
                out.push(lines.join("\n"));
            }
        }
        out
    }

    /// (类, interface) shim 虚表：把实现类的方法（沿继承链找 override）按
    /// 实现方法在继承链上的落点（不含 interface 默认）；没有则 None。
    fn class_impl_owner(&self, d: &TypeDef, name: &str) -> Option<u32> {
        let mut cur = Some(d.id);
        while let Some(c) = cur {
            let cd = &self.s.typedefs[c as usize];
            if let Some(&fid) = cd.methods.get(name) {
                if !self.s.funcs[fid].method_kind.is_static() {
                    return Some(c);
                }
            }
            cur = cd.parent;
        }
        None
    }

    /// 父类在前，子类新增在后；override 替换实现。
    /// 返回 (方法名, 返回类型, 固定形参 (类型, borrow修饰) 列表, 是否可变参数)
    pub fn vt_entries(&self, d: &TypeDef) -> Vec<(String, Ty, Vec<(Ty, Option<BorrowKind>)>, bool)> {
        let mut chain = Vec::new();
        let mut cur = Some(d.id);
        while let Some(c) = cur {
            chain.push(c);
            cur = self.s.typedefs[c as usize].parent;
        }
        chain.reverse();
        let mut names: Vec<String> = Vec::new();
        let mut rets: HashMap<String, Ty> = HashMap::new();
        let mut ptys: HashMap<String, Vec<(Ty, Option<BorrowKind>)>> = HashMap::new();
        let mut vars: HashMap<String, bool> = HashMap::new();
        for c in chain {
            let cd = self.s.typedefs[c as usize].clone();
            for (name, &fid) in &cd.methods {
                let f = &self.s.funcs[fid];
                if f.method_kind.is_static() {
                    continue;
                }
                // 扩展方法不进入虚表
                if f.is_extension {
                    continue;
                }
                if !names.contains(name) {
                    names.push(name.clone());
                }
                rets.insert(name.clone(), f.ret.clone());
                ptys.insert(
                    name.clone(),
                    f.params.iter().map(|p| (p.1.clone(), p.2.clone())).collect(),
                );
                vars.insert(name.clone(), f.varargs && !f.varargs_pack);
            }
        }
        names
            .into_iter()
            .map(|n| {
                (
                    n.clone(),
                    rets[&n].clone(),
                    ptys.get(&n).cloned().unwrap_or_default(),
                    *vars.get(&n).unwrap_or(&false),
                )
            })
            .collect()
    }

    pub fn vt_impl_owner(&self, d: &TypeDef, name: &str) -> u32 {
        let mut cur = Some(d.id);
        while let Some(c) = cur {
            let cd = &self.s.typedefs[c as usize];
            if let Some(&fid) = cd.methods.get(name) {
                if !self.s.funcs[fid].method_kind.is_static() && !self.s.funcs[fid].is_extension {
                    return c;
                }
            }
            cur = cd.parent;
        }
        d.id
    }

    /// 入口模块引用型全局变量的程序终点清理行（Phase 3）。
    /// 同时起到预热 drop helper 缓存的作用（main 包装器生成晚于 drop_fns
    /// 拼接，helper 必须在此之前创建——见 run() 内的预热调用）。
    pub fn entry_global_cleanup_lines(&mut self) -> Vec<String> {
        let mut cleanup: Vec<String> = Vec::new();
        let s = self.s;
        let global_mods: Vec<(String, Option<&String>, Option<&Vec<crate::frontend::ast::Attr>>)> = s
            .decl_order
            .iter()
            .zip(s.decl_mod.iter())
            .flat_map(|(item, modc)| match &item.k {
                ast::Item::VarDecl { names, attrs, .. } => names
                    .iter()
                    .map(|name| (name.clone(), modc.as_ref(), Some(attrs)))
                    .collect(),
                _ => Vec::new(),
            })
            .collect();
        let mut names: Vec<&String> = s.globals.keys().collect();
        names.sort();
        let mut tys: Vec<(String, Ty)> = Vec::new();
        for n in names {
            let gm = global_mods
                .iter()
                .find(|(name, _, _)| name.as_str() == n.as_str())
                .map(|(_, modc, attrs)| (modc.map(|m| m.as_str()), *attrs));
            let should_skip = match &gm {
                None => true,
                Some((mod_opt, _)) => mod_opt.is_some(),
            };
            if should_skip {
                continue;
            }
            let attrs = gm.and_then(|(_, a)| a);
            // @mmio（宏解引用寄存器）与 @threadLocal（每线程静态存储）跳过
            let is_mmio = attrs
                .map(|a| a.iter().any(|at| at.name == "mmio"))
                .unwrap_or(false);
            let is_tl = attrs
                .map(|a| !crate::backend::var_thread_local_prefix(a).is_empty())
                .unwrap_or(false);
            if is_mmio || is_tl {
                continue;
            }
            let v = s.globals[n].borrow();
            tys.push((n.clone(), v.ty.clone()));
            drop(v);
        }
        for (name, ty) in tys {
            // data 指向静态数组的动态数组全局，程序退出时不得 ax_free(data)。
            if self.static_data_globals.contains(&name) {
                continue;
            }
            if let Some(h) = self.drop_helper(&ty) {
                cleanup.push(format!("  {}(&{});", h, self.global_name(&name)));
            }
        }
        cleanup
    }

    pub fn gen_main_wrapper(&mut self) -> String {
        // C2：axc test 模式——生成测试 runner（顺序执行 @test 函数），忽略用户 main。
        if self.test_mode {
            return self.gen_test_runner();
        }
        // 入口文件的 main 始终是裸名（无 package 前缀）。
        let main_fid = match self
            .s
            .funcs
            .iter()
            .enumerate()
            .find(|(_, f)| f.name == "main")
            .map(|(i, _)| i)
        {
            Some(f) => f,
            None => return String::new(),
        };
        let nm = self.fn_name_idx(main_fid);
        let np = self.s.funcs[main_fid].params.len();
        let call = if np == 0 {
            format!("{}()", nm)
        } else {
            format!("{}(args)", nm)
        };
        // Phase 3 内存治理：程序终点回收入口模块的引用型全局变量
        // （string/array/map/class 实例/object 装箱）。@mmio 是寄存器宏、
        // @threadLocal 是静态存储，均不参与；导入模块的全局由其自身 TU 管。
        let cleanup = self.entry_global_cleanup_lines();
        let mut lines: Vec<String> = vec![
            "int main(int argc, char** argv) {".to_string(),
            "  ax_console_utf8();".to_string(),
            "  ax_arr args;".to_string(),
            "  ax_arr_init(&args);".to_string(),
            "  for (int i = 1; i < argc; i++) {".to_string(),
            "    ax_str s = ax_str_from_cstr(argv[i]);".to_string(),
            "    ax_arr_push(&args, &s, (int64_t)sizeof(ax_str));".to_string(),
            "  }".to_string(),
        "  ax_os_set_args(&args);".to_string(),
        ];
        // 入口文件全局变量的运行时初始化（如 time.now() → ax_now_ms()）：
        // 在用户 main 调用之前执行，确保全局变量已被正确初始化。
        // 这些语句由 gen_globals 收集（init_c 为 None 但 init_expr 为 Some）。
        for stmt in &self.global_init_stmts {
            lines.push(format!("  {}", stmt));
        }
        lines.push(format!("  int64_t rc = {};", call));
        lines.push("  ax_sched_run();".to_string());
        lines.push("  if (rc < 0) rc = 1;".to_string());
        lines.push("  if (rc > 255) rc = 255;".to_string());
        if !cleanup.is_empty() {
            lines.push(
                "  /* 程序终点回收引用型全局变量，泄漏报告只反映运行期真实遗漏 */".to_string(),
            );
            lines.extend(cleanup);
        }
        lines.extend([
            "  /* 程序终点统一回收 argv 注册表字符串与数组缓冲，泄漏报告只反映真实遗漏 */".to_string(),
            "  for (int64_t i_ = 0; i_ < args.len; i_++) ax_str_free(&((ax_str*)args.data)[i_]);".to_string(),
            "  ax_free(args.data); args.data = NULL; args.len = 0; args.cap = 0;".to_string(),
            "  ax_rt_dump_leaks();".to_string(),
            "  return (int)rc;".to_string(),
            "}".to_string(),
        ]);
        lines.join("\n")
    }

    /// C2：生成测试 runner main。顺序执行所有 @test 函数：
    /// 每个 [RUN] 提示后调用，断言失败由 std.assert 打印详情并 exit(1)（失败即停），
    /// 全部通过则逐个打印 [ok] 并返回 0。
    fn gen_test_runner(&self) -> String {
        let mut lines: Vec<String> = vec![
            "int main(int argc, char** argv) {".to_string(),
            "  (void)argc; (void)argv;".to_string(),
            "  ax_console_utf8();".to_string(),
        ];
        let mut n_tests = 0usize;
        for (i, f) in self.s.funcs.iter().enumerate() {
            if !f.fn_attrs.as_ref().is_some_and(|a| a.test) {
                continue;
            }
            if !self.should_gen_func(i) {
                continue;
            }
            n_tests += 1;
            let nm = self.fn_name_idx(i);
            let disp = &f.name;
            lines.push(format!("  printf(\"[RUN] {}\\n\");", disp));
            lines.push(format!("  {}();", nm));
            lines.push(format!("  printf(\"[ok] {}\\n\");", disp));
        }
        if n_tests == 0 {
            // 无 @test 函数：runner 报错退出（cli 层据此给非零退出码）
            lines.push("  printf(\"axc test: no @test functions found\\n\");".to_string());
            lines.push("  return 1;".to_string());
            lines.push("}".to_string());
            return lines.join("\n");
        }
        lines.push("  ax_rt_dump_leaks();".to_string());
        lines.push("  return 0;".to_string());
        lines.push("}".to_string());
        lines.join("\n")
    }

    /// 判断给定函数 fid 是否应生成 C 定义。
    /// 用于标准库预编译：skip_stdlib=true 且 compile_stdlib_mod 为 Some 时，
    /// 仅生成指定标准库模块的函数；None 时跳过所有标准库函数。
    fn should_gen_func(&self, fid: usize) -> bool {
        let s = self.s;
        let mod_name = &s.funcs[fid].module;
        if !self.skip_stdlib {
            return true;
        }
        match &self.compile_stdlib_mod {
            None => {
                // skip_stdlib 且无目标模块：用于用户程序编译。
                // 跳过标准库模块函数（定义由预编译的 .o 提供），保留用户/入口函数，
                // 以免入口 main 的前置声明缺失而导致隐式函数声明错误。
                //
                // 注意：sema 中 imported 模块的 `module` 字段为文件 stem（如 "time"），
                // 而 STDLIB_MODULES 条目带 "std." 前缀（如 "std.time"）；需同时匹配
                // 直名和以 ".{name}" 结尾的条目（如 "os.exec" → "exec"）。
                let name = mod_name.as_str();
                let is_stdlib = STDLIB_MODULES.iter().any(|m| {
                    *m == name || m.ends_with(&format!(".{}", name))
                });
                !is_stdlib
            }
            Some(target_mod) => mod_name == target_mod.as_str() || mod_name.is_empty(), // 仅生成目标模块（无 package 声明的 ax 标准库文件 module 为空）
        }
    }

    /// 顶层入口：生成整份 C 源码。`kind` 为 "exe"（默认）或 "shared"。
    /// `skip_stdlib` 为 true 时，跳过标准库模块（STDLIB_MODULES）的函数 C 代码生成，
    /// 这些函数的定义由预编译的 .o 文件提供。
    /// `compile_stdlib_mod` 为 Some 时，skip_stdlib 生效但仅为指定的标准库模块生成代码，
    /// 用于预编译单个标准库模块为独立的 .o 文件。
    pub fn build_c(s: &'s Sema<'a>, path: &str, kind: &str, skip_stdlib: bool, compile_stdlib_mod: Option<&str>, freestanding: bool, target: Option<&str>) -> String {
        let mut cg = CodeGen::new(s, path, kind);
        cg.skip_stdlib = skip_stdlib;
        cg.compile_stdlib_mod = compile_stdlib_mod.map(|m| m.to_string());
        cg.freestanding = freestanding;
        cg.target = target.map(|t| t.to_string());
        cg.run()
    }

    /// 栈检测变体（P2-2）：--stack-check 时由 driver 调用，用户 TU 函数插桩。
    /// `test_mode`（C2）：axc test 子命令——生成测试 runner 替代用户 main。
    pub fn build_c_stack_check(s: &'s Sema<'a>, path: &str, kind: &str, skip_stdlib: bool, compile_stdlib_mod: Option<&str>, freestanding: bool, target: Option<&str>, stack_check: bool, stack_limit: u64, test_mode: bool, debug_info: bool) -> String {
        let mut cg = CodeGen::new(s, path, kind);
        cg.skip_stdlib = skip_stdlib;
        cg.compile_stdlib_mod = compile_stdlib_mod.map(|m| m.to_string());
        cg.freestanding = freestanding;
        cg.target = target.map(|t| t.to_string());
        cg.stack_check = stack_check;
        cg.stack_limit = stack_limit;
        cg.test_mode = test_mode;
        cg.debug_info = debug_info;
        cg.run()
    }

    /// 生成 freestanding 链接器脚本（.ld 文件内容）。
    /// 定义内存布局、节区、入口点、中断向量表位置。
    /// 根据 self.target 生成不同平台的 MEMORY 地址布局。
    pub fn gen_linker_script(&self) -> String {
        let entry = format!("{}__{}", self.module_prefix, san("main"));
        // 根据目标平台确定内存布局
        let (flash_origin, flash_len, ram_origin, ram_len) = match self.target.as_deref() {
            Some("arm") | Some("armv7") | Some("armv7m") | None => {
                // 默认/ARM Cortex-M (STM32 等)
                ("0x08000000", "256K", "0x20000000", "64K")
            }
            Some("x86_64") => {
                // x86_64 裸机：低地址代码段，高地址栈
                ("0x100000", "1M", "0x200000", "4M")
            }
            Some("riscv") | Some("riscv64") => {
                // RISC-V 通用布局
                ("0x80000000", "256K", "0x80200000", "64K")
            }
            Some(other) => {
                // 未知目标：回退到 ARM 默认，并在注释中标注
                eprintln!("axc: 未知目标平台 `{}`，使用默认 ARM 内存布局", other);
                ("0x08000000", "256K", "0x20000000", "64K")
            }
        };
        format!(
            r#"/* axlang freestanding linker script
 * Generated by axc {version} from {path}
 * Target: bare metal (no OS, no standard library)
 * Platform: {platform}
 */

ENTRY({entry})

/* 内存区域：可根据目标芯片调整 */
MEMORY
{{
  FLASH (rx)  : ORIGIN = {flash_origin}, LENGTH = {flash_len}
  RAM   (rwx) : ORIGIN = {ram_origin}, LENGTH = {ram_len}
}}

/* 节区定义 */
SECTIONS
{{
  /* 中断向量表：放在 FLASH 起始处，供 bootloader / 硬件读取 */
  .isr_vector :
  {{
    KEEP(*(.isr_vector))
    . = ALIGN(4);
  }} > FLASH

  /* 代码段 */
  .text :
  {{
    *(.text)
    *(.text*)
    . = ALIGN(4);
  }} > FLASH

  /* 只读数据 */
  .rodata :
  {{
    *(.rodata)
    *(.rodata*)
    . = ALIGN(4);
  }} > FLASH

  /* 初始化/终结数组（C++ 风格，兼容） */
  .init_array :
  {{
    KEEP(*(.init_array))
    . = ALIGN(4);
  }} > FLASH

  .fini_array :
  {{
    KEEP(*(.fini_array))
    . = ALIGN(4);
  }} > FLASH

  /* 已初始化数据：FLASH 中存初始值，启动时拷贝到 RAM */
  .data :
  {{
    . = ALIGN(4);
    _sdata = .;
    *(.data)
    *(.data*)
    _edata = .;
    . = ALIGN(4);
  }} > RAM AT > FLASH

  /* 未初始化数据（BSS） */
  .bss :
  {{
    . = ALIGN(4);
    _sbss = .;
    *(.bss)
    *(.bss*)
    *(COMMON)
    _ebss = .;
    . = ALIGN(4);
  }} > RAM

  /* 堆栈顶 */
  _estack = ORIGIN(RAM) + LENGTH(RAM);
  _min_stack_size = 0x400;

  /* 供启动代码使用的符号 */
  _sidata = LOADADDR(.data);
  _sdata = .;
  _edata = .;
  _sbss = .;
  _ebss = .;
}}
        "#,
            version = option_env!("AXC_PKG_VERSION").unwrap_or(env!("CARGO_PKG_VERSION")),
            path = self.path,
            platform = self.target.as_deref().unwrap_or("arm"),
            flash_origin = flash_origin,
            flash_len = flash_len,
            ram_origin = ram_origin,
            ram_len = ram_len,
        )
    }
}

