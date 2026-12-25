//! 语义检查——表达式级：check_expr 及下游、函数调用、coerce（含 try 块内
//! result<T> 的隐式展开）、常量求值入口与 `module_sig`（模块签名，供 member.rs 复用）。
//! 成员访问 / 方法调用 / match / eval_const 的实现在 `member.rs`。

use crate::frontend::ast;
use crate::frontend::ast::{BorrowKind, ClassKind, Expr, IsTypeKind, MethodKind, RefKind};
use crate::sema::{INTERNAL_BUILTINS, is_builtin_type_name, is_reserved, ConstVal, ExportSym, Res, Sema, StmtUse, UseKind, VarState};
use crate::types::*;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::rc::Rc;

pub fn module_sig(mod_: &str, name: &str) -> Option<(Vec<Option<(Ty, Option<BorrowKind>)>>, Ty)> {
    let t = |k: TyS| -> Ty { Rc::new(k) };
    let none: Option<(Ty, Option<BorrowKind>)> = None;
    Some(match (mod_, name) {
        /* db 模块：纯内建，需数据库驱动（planned 状态） */
        ("db", "query") => (
            vec![Some((t_string(), None))],
            t_result(t_named(DefId::Name("Row"), Vec::new())),
        ),
        /* fmt 模块：fmt.print/println/printf，与内建 print/println 同实现 */
        ("fmt", "print") => (vec![Some((t_string(), None))], t_void()),
        ("fmt", "println") => (vec![Some((t_string(), None))], t_void()),
        ("fmt", "printf") => (vec![Some((t_string(), None)), none], t_void()),
        /* fmt 模块 P0 补齐：sprint/sprintf/fprintf/errorf/scanf，后端 codegen 已就绪，仅需 sema 签名 */
        ("fmt", "sprint") => (vec![none], t_string()),
        ("fmt", "sprintf") => (vec![Some((t_string(), None)), none], t_string()),
        ("fmt", "fprintf") => (vec![Some((t_file(), None)), Some((t_string(), None)), none], t_int()),
        ("fmt", "errorf") => (vec![Some((t_string(), None)), none], t_error()),
        ("fmt", "scanf") => (vec![Some((t_string(), None)), none], t_int()),
        /* log 模块：纯内建，Print/Fatal 走多实参 print，printf 复用 fmt.printf */
        ("log", "print") => (vec![none], t_void()),
        ("log", "printf") => (vec![Some((t_string(), None)), none], t_void()),
        ("log", "fatal") => (vec![none], t_void()),
        /* reflect 模块：编译期类型查询，零运行时开销 */
        ("reflect", "typeOf") => (vec![Some((t_object(), None))], t_string()),
        ("reflect", "numField") => (vec![Some((t_object(), None))], t_int()),
        /* string 模块（P1 freestanding）：len() 返回字节长度，at() 返回索引处字节值 */
        ("string", "len") => (vec![Some((t_string(), None))], t_int()),
        ("string", "at") => (vec![Some((t_string(), None)), Some((t_int(), None))], t_int()),
        /* sort 模块：排序原语。数组参数按 mut 引用传递（原地排序/查找），不消耗原变量，避免 E7001 */
        ("sort", "ints") => (vec![Some((t_array(t_int(), None), Some(BorrowKind::Mut)))], t_void()),
        ("sort", "strings") => (vec![Some((t_array(t_string(), None), Some(BorrowKind::Mut)))], t_void()),
        ("sort", "float64s") => (vec![Some((t_array(t_float(), None), Some(BorrowKind::Mut)))], t_void()),
        ("sort", "intsAreSorted") => (vec![Some((t_array(t_int(), None), Some(BorrowKind::Mut)))], t_bool()),
        ("sort", "stringsAreSorted") => (vec![Some((t_array(t_string(), None), Some(BorrowKind::Mut)))], t_bool()),
        ("sort", "searchInts") => (vec![Some((t_array(t_int(), None), Some(BorrowKind::Mut))), Some((t_int(), None))], t_int()),
        ("sort", "searchStrings") => (vec![Some((t_array(t_string(), None), Some(BorrowKind::Mut))), Some((t_string(), None))], t_int()),
        ("sort", "slice") => (
            vec![
                Some((t_array(t_object(), None), None)),
                Some((t_fn(vec![t_int(), t_int()], t_int()), None)),
            ],
            t_void(),
        ),
        ("sort", "sliceStable") => (
            vec![
                Some((t_array(t_object(), None), None)),
                Some((t_fn(vec![t_int(), t_int()], t_int()), None)),
            ],
            t_void(),
        ),
        /* ---------------- slices 模块（对标 Go slices） ---------------- */
        ("slices", "containsInt") => (vec![Some((t_array(t_int(), None), None)), Some((t_int(), None))], t_int()),
        ("slices", "containsString") => (
            vec![Some((t_array(t_string(), None), None)), Some((t_string(), None))],
            t_int(),
        ),
        ("slices", "indexInt") => (vec![Some((t_array(t_int(), None), None)), Some((t_int(), None))], t_int()),
        ("slices", "indexString") => (
            vec![Some((t_array(t_string(), None), None)), Some((t_string(), None))],
            t_int(),
        ),
        ("slices", "reverse") => (vec![Some((t_array(t_int(), None), None))], t_void()),
        ("slices", "reverseStr") => (vec![Some((t_array(t_string(), None), None))], t_void()),
        ("slices", "cloneInt") => (vec![Some((t_array(t_int(), None), None))], t_array(t_int(), None)),
        ("slices", "cloneStr") => (
            vec![Some((t_array(t_string(), None), None))],
            t_array(t_string(), None),
        ),
        ("slices", "fillInt") => (vec![Some((t_array(t_int(), None), None)), Some((t_int(), None))], t_void()),
        ("slices", "fillStr") => (
            vec![Some((t_array(t_string(), None), None)), Some((t_string(), None))],
            t_void(),
        ),
        ("slices", "insertInt") => (
            vec![
                Some((t_array(t_int(), None), None)),
                Some((t_int(), None)),
                Some((t_int(), None)),
            ],
            t_void(),
        ),
        ("slices", "insertStr") => (
            vec![
                Some((t_array(t_string(), None), None)),
                Some((t_int(), None)),
                Some((t_string(), None)),
            ],
            t_void(),
        ),
        ("slices", "deleteRangeInt") => (
            vec![Some((t_array(t_int(), None), None)), Some((t_int(), None)), Some((t_int(), None))],
            t_void(),
        ),
        ("slices", "deleteRangeStr") => (
            vec![Some((t_array(t_string(), None), None)), Some((t_int(), None)), Some((t_int(), None))],
            t_void(),
        ),
        ("slices", "minInt") => (vec![Some((t_array(t_int(), None), None))], t_int()),
        ("slices", "maxInt") => (vec![Some((t_array(t_int(), None), None))], t_int()),
        ("slices", "sumInt") => (vec![Some((t_array(t_int(), None), None))], t_int()),
        ("slices", "minFloat") => (vec![Some((t_array(t_float(), None), None))], t_float()),
        ("slices", "maxFloat") => (vec![Some((t_array(t_float(), None), None))], t_float()),
        ("slices", "sumFloat") => (vec![Some((t_array(t_float(), None), None))], t_float()),
        /* ---------------- base64 模块（对标 Go encoding/base64） ---------------- */
        ("base64", "encode") => (vec![Some((t_array(t_int(), None), None))], t_string()),
        ("base64", "decode") => (vec![Some((t_string(), None))], t_array(t_int(), None)),
        /* ---------------- hex 模块（对标 Go encoding/hex） ---------------- */
        ("hex", "encode") => (vec![Some((t_array(t_int(), None), None))], t_string()),
        ("hex", "decode") => (vec![Some((t_string(), None))], t_array(t_int(), None)),
        /* ---------------- encoding/xml 模块（对标 Go encoding/xml） ---------------- */
        ("xml", "marshal") => (vec![Some((t_object(), None))], t_string()),
        ("xml", "unmarshal") => (
            vec![
                Some((t_string(), None)),
                Some((t_object(), Some(BorrowKind::Mut))),
            ],
            t_int(),
        ),
        /* ---------------- crypto/md5 模块（对标 Go crypto/md5） ---------------- */
        ("md5", "sum") => (vec![Some((t_array(t_int(), None), None))], t_array(t_int(), None)),
        /* ---------------- crypto/sha1 模块（对标 Go crypto/sha1） ---------------- */
        ("sha1", "sum") => (vec![Some((t_array(t_int(), None), None))], t_array(t_int(), None)),
        /* ---------------- crypto/sha256 模块（对标 Go crypto/sha256） ---------------- */
        ("sha256", "sum") => (vec![Some((t_array(t_int(), None), None))], t_array(t_int(), None)),
        /* ---------------- env 模块（对标 Go os 环境变量增值功能） ---------------- */
        ("env", "expand") => (vec![Some((t_string(), None))], t_string()),
        ("env", "clearenv") => (vec![], t_int()),
        ("env", "exists") => (vec![Some((t_string(), None))], t_int()),
        ("env", "all") => (vec![], t_array(t_string(), None)),
        /* ---------------- os.exec 模块（对标 Go os/exec） ---------------- */
        ("os.exec", "command") => (
            vec![
                Some((t_string(), None)),
                Some((t_array(t_string(), None), None)),
            ],
            t_int(),
        ),
        ("os.exec", "run") => (vec![Some((t_int(), None))], t_int()),
        ("os.exec", "output") => (vec![Some((t_int(), None))], t_string()),
        /* ---------------- os.user 模块（对标 Go os/user，用户信息查询） ---------------- */
        ("os.user", "current") => (vec![], t_string()),
        ("os.user", "lookup") => (vec![Some((t_string(), None))], t_string()),
        /* ---------------- sync 模块（对标 Go sync） ---------------- */
        // 所有 sync 函数的首个参数均为 ref 句柄，borrow 标记为 Some(BorrowKind::Mut)，
        // codegen 会据此生成 &x 取地址调用 ax_*_lock(&m) 等。
        ("sync", "mutexLock") => (vec![Some((t_named(DefId::Name("Mutex"), Vec::new()), Some(BorrowKind::Mut)))], t_void()),
        ("sync", "mutexUnlock") => (vec![Some((t_named(DefId::Name("Mutex"), Vec::new()), Some(BorrowKind::Mut)))], t_void()),
        ("sync", "rwmutexLock") => (vec![Some((t_named(DefId::Name("RWMutex"), Vec::new()), Some(BorrowKind::Mut)))], t_void()),
        ("sync", "rwmutexUnlock") => (vec![Some((t_named(DefId::Name("RWMutex"), Vec::new()), Some(BorrowKind::Mut)))], t_void()),
        ("sync", "rwmutexRLock") => (vec![Some((t_named(DefId::Name("RWMutex"), Vec::new()), Some(BorrowKind::Mut)))], t_void()),
        ("sync", "rwmutexRunlock") => (vec![Some((t_named(DefId::Name("RWMutex"), Vec::new()), Some(BorrowKind::Mut)))], t_void()),
        ("sync", "waitgroupAdd") => (
            vec![
                Some((t_named(DefId::Name("WaitGroup"), Vec::new()), Some(BorrowKind::Mut))),
                Some((t_int(), None)),
            ],
            t_void(),
        ),
        ("sync", "waitgroupDone") => (vec![Some((t_named(DefId::Name("WaitGroup"), Vec::new()), Some(BorrowKind::Mut)))], t_void()),
        ("sync", "waitgroupWait") => (vec![Some((t_named(DefId::Name("WaitGroup"), Vec::new()), Some(BorrowKind::Mut)))], t_void()),
        ("sync", "onceDo") => (vec![Some((t_named(DefId::Name("Once"), Vec::new()), Some(BorrowKind::Mut)))], t_void()),
        /* ---------------- errors 模块（编译器内建错误原语） ---------------- */
        ("errors", "new") => (vec![Some((t_string(), None))], t_error()),
        ("errors", "is") => (vec![Some((t_error(), None)), Some((t_error(), None))], t_int()),
        ("errors", "as") => (
            vec![
                Some((t_error(), None)),
                Some((t_error(), Some(BorrowKind::Mut))),
            ],
            t_int(),
        ),
        _ => return None,
    })
}

/// `read_line` → `ReadLine`、`now_ms` → `NowMs`：只用于给旧写法一条精确的
/// 迁移提示（文稿 2.3「凡带 `.` 的调用一律 camelCase」），不参与解析。
pub fn camel_member(name: &str) -> String {
    let mut out = String::new();
    let segs: Vec<&str> = name.split('_').filter(|s| !s.is_empty()).collect();
    for (i, seg) in segs.iter().enumerate() {
        let mut chars = seg.chars();
        if let Some(c) = chars.next() {
            if i == 0 {
                // 第一个单词首字母小写
                out.extend(c.to_lowercase());
            } else {
                // 后续单词首字母大写
                out.extend(c.to_uppercase());
            }
            out.push_str(chars.as_str());
        }
    }
    out
}

impl<'a> Sema<'a> {
    // ---------------------------------------------------------------- 入口

    pub fn check_expr(&mut self, e: &ast::EPtr, expected: Option<&Ty>) -> Ty {
        let ty = self.check_expr_inner(e, expected);
        self.sl(e.id).ty = Some(ty.clone());
        ty
    }

    fn check_expr_inner(&mut self, e: &ast::EPtr, expected: Option<&Ty>) -> Ty {
        match &e.k {
            Expr::IntLit { .. } => self.check_int_lit(e, expected),
            Expr::FloatLit { is_f32, .. } => {
                if let Some(exp) = expected {
                    // 目标写 `decimal?` 时按内层 `decimal` 判：能不能落地与"可不可空"无关
                    let base = strip_nullable(exp);
                    if matches!(&**base, TyS::Decimal) {
                        self.err("E4003", &e.tok, "T-9", "float 字面量不能直接赋给 decimal（C-6）；金额请写 `19.99d`", &[]);
                        return exp.clone();
                    }
                    // 无后缀浮点字面量按期望的 float/float32 类型推断，与 `float` 关键字
                    //（现映射为 float32）保持一致；带 f32 后缀的始终为 float32，向 float64 目标
                    // 可走隐式扩大（types.rs assignable 已允许 Float32→Float）。
                    let lit_ty = if matches!(&**base, TyS::Float | TyS::Float32) && !*is_f32 {
                        base.clone()
                    } else if *is_f32 {
                        t_float32()
                    } else {
                        t_float()
                    };
                    if !matches!(&**base, TyS::Float | TyS::Float32) {
                        if is_int(base) {
                            self.err("E4001", &e.tok, "T-5", "类型不匹配：期望 {0}，得到 {1}", &[&self.ts(exp), &self.ts(&lit_ty)]);
                            return exp.clone();
                        }
                    }
                    return lit_ty;
                }
                // 无期望类型时，带 f32 后缀的字面量为 float32，其余保持 float64
                //（与 C 层 double 一致，供 sqrt/sin/cos 等 C 数学函数使用）。
                if *is_f32 { t_float32() } else { t_float() }
            }
            Expr::DecLit { .. } => {
                if let Some(exp) = expected {
                    if !matches!(&**strip_nullable(exp), TyS::Decimal) {
                        self.err("E4003", &e.tok, "T-9", "decimal 字面量只能赋给 decimal", &[]);
                        return exp.clone();
                    }
                }
                t_decimal()
            }
            Expr::BoolLit { .. } => t_bool(),
            Expr::NullLit => t_null(),
            Expr::StrLit { parts } => {
                for p in parts {
                    if let ast::SPart::Interp { expr, fmt } = p {
                        let errs_before = self.d.error_count;
                        let pt = self.check_expr(expr, None);
                        // 名字没解析成功（E3003 / E3030 已报）时不再追问「类型能不能插值」，
                        // 否则真正的错因被后一条诊断盖住（一处误用只报一条）。
                        if self.d.error_count > errs_before {
                            continue;
                        }
                        if let (Some(n), TyS::Nullable(_)) = (fmt, &*pt) {
                            // 可空数值本身是"数值或 null"，`:.N` 没有定义 null 怎么舍入——
                            // 提示先判空取出，而不是含糊地说"只能用于数值类型"。
                            self.err("E4030", &expr.tok, "文稿 11.2", "可空值 `{0}` 不能直接加格式说明符 `:.{1}`；先判空取出再格式化", &[&self.ts(&pt), &n]);
                        } else if fmt.is_some() && !is_numeric(&pt) {
                            self.err("E4030", &expr.tok, "文稿 11.2", "格式说明符 `:.{0}` 只能用于数值类型，得到 {1}", &[&fmt.unwrap(), &self.ts(&pt)]);
                        }
                        if matches!(&*pt, TyS::Object) {
                            self.err("E5002", &expr.tok, "T-10", "插值里不能直接用 object；先落成具体类型", &[]);
                        } else if !interp_supported(&pt) && !self.implements_printable(&pt) {
                            let t = self.ts(&pt);
                            self.err("E5006", &expr.tok, "文稿 11.2", "插值暂不支持 `{0}` 类型；先取其中的标量或自己拼接（实现 `Printable.ToString` 后即可直接插值）", &[&t]);
                        }
                    }
                }
                t_string()
            }
            Expr::Path { .. } => self.check_path(e),
            Expr::This => {
                let cc = match self.cur_class {
                    None => {
                        self.err("E3034", &e.tok, "G-8", "`this` 只能在 class/struct 方法体内使用", &[]);
                        return t_object();
                    }
                    Some(c) => c,
                };
                // 静态方法体内没有 this（文稿 6.1）：静态方法不属于任何对象。
                let in_static = self
                    .current_func
                    .map(|f| self.funcs[f].method_kind.is_static())
                    .unwrap_or(false);
                if in_static {
                    self.err("E3038", &e.tok, "N-21", "静态方法体内没有 `this`（静态方法不属于任何对象）\n  = 访问实例成员请改为实例方法，或通过参数把实例传进来", &[]);
                    // 返回 object 类型，避免下游对本类字段的查找再触发 E3003（一处误用恰好一条诊断）
                    return t_object();
                }
                let gs = self.typedefs[cc as usize].generics.clone();
                t_named(
                    DefId::Id(cc),
                    gs.iter()
                        .map(|(g, _)| Rc::new(TyS::Param(g.clone())) as Ty)
                        .collect(),
                )
            }
            Expr::ScopeRes { base, member } => {
                // `Base::member`：base 必须是当前类的直接父类
                let pd = match self.cur_class.and_then(|c| self.typedefs[c as usize].parent) {
                    None => {
                        self.err("E3034", &e.tok, "G-8", "`{0}::{1}` 只能用于有父类的类内", &[base, member]);
                        return t_object();
                    }
                    Some(p) => p,
                };
                let ptd_name = self.typedefs[pd as usize].name.clone();
                if ptd_name != *base {
                    self.err("E3034", &e.tok, "G-8", "`{0}` 不是 `{1}` 的直接父类", &[base, &ptd_name]);
                    return t_object();
                }
                // 查找父类字段类型
                let ptd = &self.typedefs[pd as usize];
                let field_info = ptd.fields.iter().enumerate()
                    .find(|(_, f)| f.0 == *member)
                    .map(|(i, f)| (i as u32, f.1.clone()));
                if let Some((field_idx, field_ty)) = field_info {
                    self.sl(e.id).res = Some(Res::Super);
                    self.sl(e.id).parent_def = Some(pd);
                    self.sl(e.id).field_owner = Some(pd);
                    self.sl(e.id).field_idx = field_idx;
                    return field_ty;
                }
                // 方法：在 check_call 中由 call_base_method 处理
                self.sl(e.id).res = Some(Res::Super);
                self.sl(e.id).parent_def = Some(pd);
                t_object()
            }
            Expr::TupleLit { elems } => Rc::new(TyS::Tuple(
                elems.iter().map(|x| self.check_expr(x, None)).collect(),
            )),
            Expr::ArrayLit { .. } => self.check_array_lit(e, expected),
            /// 类型字面量：`int[]`、`string[]` 等，表示该类型的空数组。
            /// 元素类型由 `parse_type` 已解析为 `Ty::Named`，此处 resolve 后包装为 `Ty::Array { elem, len: None }`。
            Expr::ArrayTypeLit { elem_ty } => {
                let et = self.resolve_type(elem_ty);
                t_array(et, None)
            }
            Expr::BraceLit { .. } => self.check_brace_lit(e, expected),
            Expr::Unary { .. } => self.check_unary(e, expected),
            /// 取地址 `&x` / 可变引用 `&mut x`：结果类型为 `Ptr(T)`，操作数必须是 place（左值）
            Expr::AddrOf { operand, kind } => {
                let t = self.check_expr(operand, None);
                if let Some(res) = self.res_of(operand.id) {
                    if matches!(res, Res::Const(_)) {
                        self.err("E7009", &e.tok, "O-16", "`const` 不能取地址，应先复制到变量", &[]);
                    }
                    // `&mut x`：操作数不能是不可变的局部变量
                    if matches!(kind, RefKind::Mutable) {
                        if let Res::Local(vi) = res {
                            let b = vi.borrow();
                            if b.is_const {
                                self.err(
                                    "E7009",
                                    &e.tok,
                                    "O-16",
                                    "不能对 const `{0}` 取可变地址",
                                    &[&b.name],
                                );
                            }
                        }
                    }
                }
                if !self.is_place(operand) {
                    self.err("E7007", &e.tok, "O-8", "`&` 只能作用于可写位置（变量、字段、元素）", &[]);
                } else {
                    self.sl(e.id).is_borrow = true;
                }
                t_ptr(t)
            }
            /// 解引用 `*p`：操作数必须是 `Ptr(T)`，结果为 `T` 的左值
            Expr::Deref { operand } => {
                let t = self.check_expr(operand, None);
                // 解引用在 safe 模式下允许，由 borrow checker（E7004/E7014/E7015）和
                // 运行期检查保证安全，不再由 unsafe_depth 粗暴禁止。
                match &*t {
                    TyS::Ptr(inner) => inner.clone(),
                    // `drop T*` 在 C 层与 `T*` 同表示，解引用应同样返回 T
                    TyS::Drop(inner) => match &**inner {
                        TyS::Ptr(pt) => pt.clone(),
                        _ => {
                            self.err("E7012", &e.tok, "O-9", "解引用操作数必须是指针类型，得到 {0}", &[&self.ts(&t)]);
                            t_int()
                        }
                    },
                    // 可空指针不能直接解引用，必须先判空
                    TyS::Nullable(inner) => {
                        if matches!(&**inner, TyS::Ptr(_)) {
                            self.err(
                                "E7012",
                                &e.tok,
                                "O-9",
                                "不能直接解引用可空指针 `{0}`，请先用 `if p != null` 判空，或使用 `p?.` 安全访问",
                                &[&self.ts(&t)],
                            );
                        } else {
                            self.err("E7012", &e.tok, "O-9", "解引用操作数必须是指针类型，得到 {0}", &[&self.ts(&t)]);
                        }
                        t_int()
                    }
                    _ => {
                        self.err("E7012", &e.tok, "O-9", "解引用操作数必须是指针类型，得到 {0}", &[&self.ts(&t)]);
                        t_int()
                    }
                }
            }
            /// 模块级全局变量引用：读取全局变量的值
            Expr::GlobalRef { name } => {
                if let Some(v) = self.globals.get(name) {
                    v.borrow_mut().is_used = true;
                    let vi = v.borrow().clone();
                    let ty = self.narrowed_ty_vi(&vi);
                    self.sl(e.id).res = Some(Res::Global(name.clone()));
                    return ty;
                }
                self.err("E3003", &e.tok, "N-7", "未定义的全局变量 `{0}`", &[&name]);
                t_object()
            }
            Expr::BlockLit { .. } => {
                // P2 宏片段：块字面量只能作为语句宏实参（`m({ ... })`），
                // 由 expand 消费；漏到这里说明调用点不是语句宏
                self.err(
                    "E2023",
                    &e.tok,
                    "L-macro",
                    "块片段实参只能用于语句宏（`m({ ... })`），不能作为普通函数实参或表达式宏实参",
                    &[],
                );
                t_object()
            }
            Expr::Binary { .. } => {
                let (op, lhs, rhs) = match &e.k {
                    Expr::Binary { op, lhs, rhs } => (op.clone(), lhs, rhs),
                    _ => unreachable!(),
                };
                self.check_binary(e.id, &op, lhs, rhs, expected)
            }
            Expr::Ternary { cond, then_, els } => {
                self.check_cond(cond, "三目");
                let tt = self.check_expr(then_, expected);
                let et = self.check_expr(els, expected);
                if tt != et && !matches!(&*tt, TyS::Never) && !matches!(&*et, TyS::Never) {
                    self.err("E4013", &e.tok, "文稿 5.1", "三目两分支类型不一致：{0} vs {1}", &[&self.ts(&tt), &self.ts(&et)]);
                    return tt;
                }
                if matches!(&*tt, TyS::Never) {
                    et
                } else {
                    tt
                }
            }
            Expr::Coalesce { lhs, rhs } => {
                let lt = self.check_expr(lhs, None);
                let inner = if matches!(&*lt, TyS::Nullable(_) | TyS::Null) {
                    match &*lt {
                        TyS::Nullable(i) => i.clone(),
                        _ => t_object(),
                    }
                } else {
                    self.err("E4022", &lhs.tok, "T-17", "`??` 左侧必须是可空值，得到 {0}", &[&self.ts(&lt)]);
                    lt.clone()
                };
                let rt = self.check_expr(rhs, Some(&inner));
                let r = assignable(&rt, &inner, self, true);
                if matches!(r, AssignResult::No(_)) {
                    self.err("E4015", &rhs.tok, "T-17", "`??` 右侧类型 {0} 不能赋给 {1}", &[&self.ts(&rt), &self.ts(&inner)]);
                }
                inner
            }
            Expr::Range { lo, hi, .. } => {
                let lt = self.check_expr(lo, Some(&t_int()));
                let ht = self.check_expr(hi, Some(&t_int()));
                if !is_int(&lt) || !is_int(&ht) {
                    self.err("E4009", &e.tok, "文稿 5.2", "range 两端必须是 int", &[]);
                }
                t_range()
            }
            Expr::Try { .. } => self.check_try(e),
            Expr::Throw { variant, msg } => {
                self.check_throw_semantics(variant, msg, &e.tok);
                t_never()
            }
            // `sizeof(Type|expr)` / `alignof(Type|expr)`：内建函数，返回 int。
            // 类型形式：resolve 实参类型，存入 sizeof_ty / align_of_ty，不再在 C 代码中出现实参。
            // 表达式形式：检查操作数，取其类型存入槽；实参本身不参与运行时求值。
            // 消歧规则（遵循 C 语义）：带括号的 `sizeof(X)` / `alignof(X)` 优先按类型处理——
            // 若 X 是已定义类型（内建标量或用户类型），按类型求大小/对齐；
            // 若 X 不是类型名但为变量/全局/常量名，按表达式形式取其类型再求大小/对齐。
            // 这样避免把变量名误当类型名 resolve（如 `sizeof(v)`、`alignof(v)`），
            // 同时当变量名与类型名同名时，带括号形式优先按类型处理，与 C 语义一致。
            Expr::SizeOf { ty: Some(ty), .. } => {
                // 单段 Named：先判是否为已定义类型，再决定类型形式还是表达式形式
                if let ast::Ty::Named { path, args } = &ty.k {
                    if path.len() == 1 && args.is_empty() {
                        let name = &path[0];
                        let is_defined_type = builtin_scalar(name).is_some()
                            || self.lookup_type_name(name, &e.tok).is_some();
                        if is_defined_type {
                            // 类型形式（C 语义优先）
                            let rt = self.resolve_type(ty);
                            if matches!(&*rt, TyS::Void | TyS::Never) {
                                self.err("E4001", &e.tok, "文稿 11.2", "`sizeof` 的实参不能是 `void`", &[]);
                                return t_int();
                            }
                            self.sl(e.id).sizeof_ty = Some(rt);
                            self.sl(e.id).ckind = Some("sizeof");
                            return t_int();
                        }
                        // 不是已定义类型，若为变量/全局/常量，按表达式形式处理
                        if self.lookup_var(name).is_some()
                            || self.globals.contains_key(name)
                            || self.consts.contains_key(name)
                        {
                            let vt = self.lookup_var(name)
                                .map(|v| v.borrow().ty.clone())
                                .or_else(|| self.globals.get(name).map(|g| g.borrow().ty.clone()))
                                .or_else(|| self.consts.get(name).map(|c| c.ty.borrow().clone()))
                                .unwrap_or_else(t_int);
                            self.sl(e.id).sizeof_ty = Some(vt);
                            self.sl(e.id).ckind = Some("sizeof");
                            return t_int();
                        }
                    }
                }
                // 多段或泛型类型：按类型形式（如未定义会在 resolve_type 内报 E3003）
                let rt = self.resolve_type(ty);
                if matches!(&*rt, TyS::Void | TyS::Never) {
                    self.err("E4001", &e.tok, "文稿 11.2", "`sizeof` 的实参不能是 `void`", &[]);
                    return t_int();
                }
                self.sl(e.id).sizeof_ty = Some(rt);
                self.sl(e.id).ckind = Some("sizeof");
                t_int()
            }
            Expr::SizeOf { ty: None, expr: Some(operand) } => {
                let t = self.check_expr(operand, None);
                if matches!(&*t, TyS::Void | TyS::Never) {
                    self.err("E4001", &e.tok, "文稿 11.2", "`sizeof` 的实参不能是 `void`", &[]);
                    return t_int();
                }
                self.sl(e.id).sizeof_ty = Some(t);
                self.sl(e.id).ckind = Some("sizeof");
                t_int()
            }
            Expr::AlignOf { ty: Some(ty), .. } => {
                // 单段 Named：同 sizeof 的消歧规则
                if let ast::Ty::Named { path, args } = &ty.k {
                    if path.len() == 1 && args.is_empty() {
                        let name = &path[0];
                        let is_defined_type = builtin_scalar(name).is_some()
                            || self.lookup_type_name(name, &e.tok).is_some();
                        if is_defined_type {
                            let rt = self.resolve_type(ty);
                            self.sl(e.id).align_of_ty = Some(rt);
                            self.sl(e.id).ckind = Some("alignof");
                            return t_int();
                        }
                        if self.lookup_var(name).is_some()
                            || self.globals.contains_key(name)
                            || self.consts.contains_key(name)
                        {
                            let vt = self.lookup_var(name)
                                .map(|v| v.borrow().ty.clone())
                                .or_else(|| self.globals.get(name).map(|g| g.borrow().ty.clone()))
                                .or_else(|| self.consts.get(name).map(|c| c.ty.borrow().clone()))
                                .unwrap_or_else(t_int);
                            self.sl(e.id).align_of_ty = Some(vt);
                            self.sl(e.id).ckind = Some("alignof");
                            return t_int();
                        }
                    }
                }
                let rt = self.resolve_type(ty);
                self.sl(e.id).align_of_ty = Some(rt);
                self.sl(e.id).ckind = Some("alignof");
                t_int()
            }
            Expr::AlignOf { ty: None, expr: Some(operand) } => {
                let t = self.check_expr(operand, None);
                self.sl(e.id).align_of_ty = Some(t);
                self.sl(e.id).ckind = Some("alignof");
                t_int()
            }
            Expr::OffsetOf { ty: Some(ty), field: Some(field) } => {
                // offsetof(Type, field)：解析类型并存入槽，供 codegen 生成 offsetof(CType, f_field)。
                // 字段存在性由 codegen 层的 C 编译器最终校验；此处仅做类型解析与槽存储。
                let rt = self.resolve_type(ty);
                self.sl(e.id).offsetof_ty = Some(rt);
                self.sl(e.id).offsetof_field = Some(field.clone());
                self.sl(e.id).ckind = Some("offsetof");
                t_int()
            }
            // 无形式参数：parser 不会产生该形状，兜底保持穷举。
            Expr::SizeOf { .. } | Expr::AlignOf { .. } | Expr::OffsetOf { .. } => t_int(),
            Expr::Call { .. } => self.check_call(e, expected),
            Expr::MethodCall { .. } => self.check_method_call(e, expected),
            Expr::FieldAccess { .. } => self.check_field_access(e, expected),
            Expr::SafeAccess { .. } => self.check_safe_access(e, expected),
            Expr::SafeCall { .. } => self.check_safe_call(e, expected),
            Expr::Index { .. } => self.check_index(e, expected),
            Expr::New { .. } => self.check_new(e, expected),
            /// P6-P2-T2 `<-ch`：从通道接收一个值，操作数必须是 Channel 类型，返回 int。
            Expr::ChanRecv { chan } => {
                let ct = self.check_expr(chan, None);
                match &*ct {
                    TyS::Named(DefId::Name("Channel"), _) => t_int(),
                    _ => {
                        self.err(
                            "E4001",
                            &e.tok,
                            "文稿 14.1",
                            "`<-` 的操作数必须是 Channel 类型，得到 {0}",
                            &[&self.ts(&ct)],
                        );
                        t_int()
                    }
                }
            }
            /// `ch <- v`：向通道发送一个值，chan 必须是 Channel，value 必须是 int，返回 int。
            Expr::ChanSend { chan, value } => {
                let ct = self.check_expr(chan, None);
                let _ = self.check_expr(value, None);
                let r = match &*ct {
                    TyS::Named(DefId::Name("Channel"), _) => {
                        self.coerce(value, &t_int(), "通道发送");
                        t_int()
                    }
                    _ => {
                        self.err(
                            "E4001",
                            &e.tok,
                            "文稿 14.1",
                            "`ch <- v` 的 ch 必须是 Channel 类型，得到 {0}",
                            &[&self.ts(&ct)],
                        );
                        t_int()
                    }
                };
                r
            }
            /// P6 异步编程：`await expr`，操作数必须是 `Future<T>`，结果为 `T`。
            /// `await` 可在任何函数体内使用：在 async 函数内生成协程挂起，
            /// 在非 async 上下文（如 int main()）生成阻塞等待 `ax_await(&future)`。
            Expr::Await { operand } => {
                let ft = self.check_expr(operand, None);
                match &*ft {
                    TyS::Future(inner) => inner.clone(),
                    _ => {
                        self.err(
                            "E4001",
                            &e.tok,
                            "文稿 14.2",
                            "`await` 的操作数必须是 Future<T> 类型，得到 {0}",
                            &[&self.ts(&ft)],
                        );
                        t_int()
                    }
                }
            }
            /// B2 `static_assert(cond, "msg")` 作为表达式：编译期断言，返回 int。
            /// 断言失败会报 E6016，非常量条件报 E3061，`sizeof`/`offsetof` 报 E6018。
            Expr::StaticAssert { cond, msg } => {
                self.check_static_assert(cond, msg.as_deref(), &e.tok);
                t_int()
            }
            Expr::IsType { .. } => self.check_is_type(e),
            Expr::If(n) => {
                self.check_if(e.id, &e.tok, n, expected);
                return self.ty_of(e.id).unwrap_or_else(t_void);
            }
            Expr::ArrayTypeLit { .. } => {
                // 类型字面量表达式（如 int[]），表示空数组，类型由期望类型推断
                expected.cloned().unwrap_or_else(t_void)
            }
            Expr::Match(n) => {
                self.check_match(e.id, &e.tok, n, true);
                return self.ty_of(e.id).unwrap_or_else(t_void);
            }
            Expr::AnonFunc { params, body } => {
                // 文稿 4.1：匿名函数是 func(...) 类型的值。需要上下文类型
                // （赋值目标 / 实参）来确定参数与返回类型，然后按普通函数
                // 完整检查函数体；codegen 为它生成一个合成的顶层函数。
                let (ps, ret) = match expected {
                    Some(t) if matches!(&**t, TyS::Func(..)) => match &**t {
                        TyS::Func(wps, wret, wva) => {
                            if *wva {
                                self.err("E4001", &e.tok, "文稿 4.1", "匿名函数不支持可变参数函数类型 `{0}`", &[&self.ts(t)]);
                            }
                            (wps.clone(), wret.clone())
                        }
                        _ => unreachable!(),
                    },
                    _ => {
                        self.err("E4043", &e.tok, "文稿 4.1", "匿名函数需要目标类型：先声明 `func(参数) 返回` 类型的变量或参数，再把匿名函数赋给它\n  = 例：`func(int) int f = (int x) { return x; }`", &[]);
                        return t_object();
                    }
                };
                if params.len() != ps.len() {
                    self.err("E4001", &e.tok, "文稿 4.1", "匿名函数有 {0} 个参数，目标类型需要 {1} 个", &[&params.len(), &ps.len()]);
                }
                // 合成 FuncInfo：不进 func_by_name（不可按名调用），进 anon_funcs。
                // body 从短命借用提升为 'a：clone 后 leak（编译器进程内可接受，
                // 总量受源程序规模约束）
                let fname = self.reg_name(&format!("anon{}", self.anon_funcs.len() + 1));
                let leaked: &'a ast::Block = Box::leak(Box::new(body.clone()));
                let f = self.funcs.len();
                self.funcs.push(crate::sema::FuncInfo {
                fn_attrs: None,
                    ctor_init: None,
                    name: fname,
                    tok: e.tok.clone(),
                    module: self.cur_mod_path.clone(),
                    owner: None,
                    params: params
                        .iter()
                        .zip(ps.iter())
                        .map(|(p, t)| (p.k.name.clone(), t.clone(), None))
                        .collect(),
                    param_defaults: vec![None; params.len()],
                    ret: ret.clone(),
                    generics: Vec::new(),
                    vis: "private".to_string(),
                    method_kind: MethodKind::Plain,
                    is_nogc: false,
                    is_deprecated: false,
                    attrs: Vec::new(),
                    implicit: false,
                gdepth: 0,
                mangle: None,
                is_extern: false,
                is_extension: false,
                parent: None,
                nested: BTreeMap::new(),
                    varargs: false,
                    varargs_pack: false,
                    acc_transform: None,
                    multi_rec_transform: None,
                    mutual_rec_transform: None,
                    body: Some(leaked),
                });
                self.anon_funcs.push(f);
                // 实例体内合成的匿名函数继承当前实例号：其体已按实例的槽键检查，
                // codegen 生成它时要取到同一批槽
                if self.cur_inst > 0 {
                    let iid = self.cur_inst;
                    self.inst_slot_of.insert(f, iid);
                }
                self.check_func(f);
                let fret = self.funcs[f].ret.clone();
                self.sl(e.id).func = Some(f);
                t_fn(ps, fret)
            }
        }
    }

    fn check_int_lit(&mut self, e: &ast::EPtr, expected: Option<&Ty>) -> Ty {
        let v = match &e.k {
            Expr::IntLit { value, .. } => *value,
            _ => unreachable!(),
        };
        if let Some(exp) = expected {
            if is_int(exp) {
                let (lo, hi) = int_range(exp);
                let vv = v as i128;
                if !(lo <= vv && vv <= hi) {
                    self.err("E4003", &e.tok, "T-9", "字面量 {0} 超出 {1} 的范围 [{2}, {3}]", &[&v, &self.ts(exp), &lo, &hi]);
                }
                return exp.clone();
            }
            if matches!(&**exp, TyS::Decimal) {
                // T-9 的推广：整数字面量在需要 decimal 的位置直接落地为 decimal
                self.sl(e.id).as_dec = true;
                return t_decimal();
            }
            if matches!(&**exp, TyS::Float | TyS::Decimal) {
                self.err("E4003", &e.tok, "T-8", "需要显式转换：写 `{0}({1})`", &[&self.ts(exp), &v]);
                return exp.clone();
            }
        }
        // 无期望类型：先尝试 int64 范围，超出则尝试 uint64 范围，推断为 uint
        let (lo, hi) = int_range(&t_int());
        let vv = v as i128;
        if lo <= vv && vv <= hi {
            t_int()
        } else {
            let (ulo, uhi) = int_range(&t_uint());
            if ulo <= vv && vv <= uhi {
                t_uint()
            } else {
                self.err("E4003", &e.tok, "T-9", "整数字面量 {0} 超出 int/uint64 范围", &[&v]);
                t_int()
            }
        }
    }

    fn check_array_lit(&mut self, e: &ast::EPtr, expected: Option<&Ty>) -> Ty {
        let elems = match &e.k {
            Expr::ArrayLit { elems } => elems,
            _ => unreachable!(),
        };
        let mut elem_ty: Option<Ty> = None;
        let mut fixed: Option<i64> = None;
        if let Some(exp) = expected {
            if let TyS::Array(et, fl) = &**exp {
                elem_ty = Some(et.clone());
                fixed = *fl;
            }
        }
        if elems.is_empty() {
            return match elem_ty {
                None => {
                    self.err("E4007", &e.tok, "T-15", "空数组 `[]` 需要目标类型", &[]);
                    t_array(t_object(), None)
                }
                Some(et) => t_array(et, fixed),
            };
        }
        for x in elems {
            self.check_expr(x, elem_ty.as_ref());
        }
        match &elem_ty {
            None => {
                let first = self.ty_of(elems[0].id).unwrap_or_else(t_object);
                for x in &elems[1..] {
                    let xt = self.ty_of(x.id).unwrap_or_else(t_object);
                    let r = assignable(&xt, &first, self, true);
                    if matches!(r, AssignResult::No(_)) {
                        self.err("E4001", &x.tok, "T-15", "数组元素类型不一致：{0} vs {1}", &[&self.ts(&first), &self.ts(&xt)]);
                        break;
                    }
                }
                elem_ty = Some(first);
            }
            Some(et) => {
                for x in elems {
                    self.coerce(x, et, "数组元素");
                }
            }
        }
        let elem_ty = elem_ty.unwrap();
        if let Some(f) = fixed {
            if elems.len() as i64 != f {
                self.err("E4001", &e.tok, "T-15", "定长数组 `{0}` 需要 {1} 个元素，得到 {2}", &[&self.ts(&elem_ty), &f, &elems.len()]);
                return t_array(elem_ty, None);
            }
        }
        t_array(elem_ty, fixed)
    }

    fn check_brace_lit(&mut self, e: &ast::EPtr, expected: Option<&Ty>) -> Ty {
        let pairs = match &e.k {
            Expr::BraceLit { pairs } => pairs,
            _ => unreachable!(),
        };
        if pairs.is_empty() {
            return match expected {
                None => {
                    self.err("E4007", &e.tok, "T-14", "空 `{}` 需要目标类型", &[]);
                    Rc::new(TyS::Record(Vec::new()))
                }
                Some(exp) => {
                    if !matches!(&**exp, TyS::Map(..) | TyS::Record(_)) {
                        self.err("E4001", &e.tok, "T-14", "`{0}` 不能赋给 {1}", &[&"{}", &self.ts(exp)]);
                    }
                    exp.clone()
                }
            };
        }
        // 有目标类型：按目标逐值检查
        if let Some(exp) = expected {
            if let TyS::Map(_, vt) = &**exp {
                for (_, v) in pairs {
                    self.check_expr(v, Some(vt));
                    self.coerce(v, vt, "map 值");
                }
                return exp.clone();
            }
            // struct/named 类型：按 Record 字段检查
            if let TyS::Named(DefId::Id(id), _) = &**exp {
                let fields_map = self.typedefs.get(*id as usize).and_then(|td| {
                    if td.kind == "struct" || td.kind == "union" {
                        Some(td.fields.iter().map(|(k, t, _, _)| (k.clone(), t.clone())).collect::<HashMap<String, Ty>>())
                    } else {
                        None
                    }
                });
                if let Some(fmap) = fields_map {
                    for (k, v) in pairs {
                        match fmap.get(k) {
                            None => {
                                self.err("E4008", &v.tok, "T-26", "record 没有键 `{0}`（键名固定；要加键请用 map）", &[&k]);
                                self.check_expr(v, None);
                            }
                            Some(ft) => {
                                self.check_expr(v, Some(ft));
                                self.coerce(v, ft, "record 字段");
                            }
                        }
                    }
                    return exp.clone();
                }
            }
            if let TyS::Record(fields) = &**exp {
                let fmap: HashMap<&String, &Ty> = fields.iter().map(|(k, t)| (k, t)).collect();
                for (k, v) in pairs {
                    match fmap.get(k) {
                        None => {
                            self.err("E4008", &v.tok, "T-26", "record 没有键 `{0}`（键名固定；要加键请用 map）", &[&k]);
                            self.check_expr(v, None);
                        }
                        Some(ft) => {
                            let ft = (*ft).clone();
                            self.check_expr(v, Some(&ft));
                            self.coerce(v, &ft, "record 字段");
                        }
                    }
                }
                return exp.clone();
            }
        }
        let mut types: Vec<Ty> = Vec::new();
        for (_, v) in pairs {
            types.push(self.check_expr(v, None));
        }
        let first = types[0].clone();
        if types.iter().all(|t| *t == first) {
            for (_, v) in pairs {
                self.coerce(v, &first, "map 值");
            }
            return t_map(t_string(), first);
        }
        let mut fields: Vec<(String, Ty)> = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();
        for ((k, v), t) in pairs.iter().zip(types.iter()) {
            if seen.contains(k) {
                self.err("E4008", &v.tok, "T-26", "record 字面量重复键 `{0}`", &[&k]);
                continue;
            }
            seen.insert(k.clone());
            fields.push((k.clone(), t.clone()));
        }
        Rc::new(TyS::Record(fields))
    }

    fn check_unary(&mut self, e: &ast::EPtr, expected: Option<&Ty>) -> Ty {
        let (op, operand) = match &e.k {
            Expr::Unary { op, operand, .. } => (op.clone(), operand),
            _ => unreachable!(),
        };
        if matches!(op, ast::UnaryOp::PreInc | ast::UnaryOp::PreDec | ast::UnaryOp::PostInc | ast::UnaryOp::PostDec) {
            // ++/--：操作数必须是可写的数值位置（place），返回操作数原类型。
            let t = self.check_expr(operand, None);
            if !self.is_place(operand) {
                self.err("E7007", &e.tok, "O-8", "`{0}` 只能作用于可写位置（变量、字段、元素），得到 {1}", &[&op.to_string(), &self.ts(&t)]);
            }
            if !matches!(&*t, TyS::Int(..) | TyS::Float | TyS::Float32 | TyS::Decimal) {
                self.err("E4009", &e.tok, "文稿 11.1", "`{0}` 只能用于数值类型，得到 {1}", &[&op.to_string(), &self.ts(&t)]);
            }
            return t;
        }
        if op == ast::UnaryOp::Neg {
            if let Expr::IntLit { value, .. } = &operand.k {
                if let Some(exp) = expected {
                    if is_int(exp) {
                        let v = value.wrapping_neg();
                        // 仅当折叠值在 int64 范围内才存储，避免 i128->i64 截断
                        if v >= i64::MIN as i128 && v <= i64::MAX as i128 {
                            self.sl(e.id).folded = Some(ConstVal::Int(v as i64));
                        }
                        let (lo, hi) = int_range(exp);
                        let vv = v as i128;
                        if !(lo <= vv && vv <= hi) {
                            // 历史行为（测试钉死）：v == -2^63 时按空操作处理，错误照报
                            self.err("E4003", &e.tok, "T-9", "字面量 {0} 超出 {1} 的范围 [{2}, {3}]", &[&v, &self.ts(exp), &lo, &hi]);
                        }
                        return exp.clone();
                    }
                }
            }
            let t = self.check_expr(operand, None);
            if let TyS::Int(bits, signed) = &*t {
                if !*signed {
                    // 无符号整数取负：允许，生成 ax_neg_u64（包装语义，环绕）
                    // 仅对 64 位无符号（uint/uint64）生成 ax_neg_u64，其余按位取反
                    return t;
                }
                let _ = bits;
                return t;
            }
            if matches!(&*t, TyS::Float | TyS::Float32 | TyS::Decimal) {
                return t;
            }
            self.err("E4009", &e.tok, "文稿 11.1", "`-` 只能用于数值，得到 {0}", &[&self.ts(&t)]);
            return t_int();
        }
        if op == ast::UnaryOp::Not {
            let t = self.check_expr(operand, Some(&t_bool()));
            if t != t_bool() {
                self.err("E4009", &e.tok, "文稿 11.1", "`!` 只能用于 bool，得到 {0}", &[&self.ts(&t)]);
            }
            return t_bool();
        }
        if op == ast::UnaryOp::BitNot {
            let t = self.check_expr(operand, None);
            if !is_int(&t) {
                self.err("E4009", &e.tok, "文稿 11.1", "`~` 只能用于整数，得到 {0}", &[&self.ts(&t)]);
                return t_int();
            }
            return t;
        }
        t_int()
    }

    pub fn check_binary(&mut self, eid: u32, op: &ast::BinaryOp, lhs: &ast::EPtr, rhs: &ast::EPtr, expected: Option<&Ty>) -> Ty {
        if *op == ast::BinaryOp::And || *op == ast::BinaryOp::Or {
            let lt = self.check_expr(lhs, Some(&t_bool()));
            if matches!(&*lt, TyS::Object) {
                self.err("E5002", &lhs.tok, "T-10", "`object` 不能直接参与逻辑运算；先落到 bool", &[]);
            } else if lt != t_bool() {
                self.err("E4002", &lhs.tok, "文稿 11.1", "`{0}` 的操作数必须是 bool，得到 {1}", &[&op.to_string(), &self.ts(&lt)]);
            }
            let saved = self.cond_narrow(lhs, *op == ast::BinaryOp::And);
            self.narrow.push(saved);
            let rt = self.check_expr(rhs, Some(&t_bool()));
            self.narrow.pop();
            if matches!(&*rt, TyS::Object) {
                self.err("E5002", &rhs.tok, "T-10", "`object` 不能直接参与逻辑运算", &[]);
            } else if rt != t_bool() {
                self.err("E4002", &rhs.tok, "文稿 11.1", "`{0}` 的操作数必须是 bool，得到 {1}", &[&op.to_string(), &self.ts(&rt)]);
            }
            return t_bool();
        }
        // 赋值表达式：`a = b`（用于 for step 部分的 `k = k + 2` 等）
        if *op == ast::BinaryOp::Assign {
            let lt = self.check_expr(lhs, None);
            let rt = self.check_expr(rhs, Some(&lt));
            // 左值检查：只允许 Path / FieldAccess / Index 作为赋值左值
            if !matches!(&lhs.k, ast::Expr::Path { .. } | ast::Expr::FieldAccess { .. } | ast::Expr::Index { .. }) {
                self.err("E4001", &lhs.tok, "文稿 3.3", "赋值左值必须是变量、字段或数组元素", &[]);
                return lt;
            }
            let r = assignable(&rt, &lt, self, true);
            if matches!(r, AssignResult::No(_)) {
                self.err("E4015", &rhs.tok, "T-17", "类型 {0} 不能赋给 {1}", &[&self.ts(&rt), &self.ts(&lt)]);
            }
            return lt;
        }
        // 算术运算时，若期望类型为 float/float32，向下传播给操作数，使裸浮点字面量
        // 按目标类型推断（如 `return 3.14 * this.r` 中 3.14 为 float32，避免 float64 向 float32
        // 无隐式转换）。比较/逻辑运算不传播。
        let arith_exp = if matches!(*op, ast::BinaryOp::Add | ast::BinaryOp::Sub | ast::BinaryOp::Mul | ast::BinaryOp::Div | ast::BinaryOp::Mod)
            && matches!(expected, Some(e) if matches!(&**e, TyS::Float | TyS::Float32))
        {
            expected
        } else {
            None
        };
        let lt = self.check_expr(lhs, arith_exp);
        let rt = self.check_expr(
            rhs,
            if *op == ast::BinaryOp::Eq || *op == ast::BinaryOp::Ne {
                Some(&lt)
            } else {
                arith_exp
            },
        );
        if matches!(&*lt, TyS::Object) {
            self.err("E5002", &lhs.tok, "T-10", "`object` 不能直接参与运算；先落到具体类型的变量，或写 `int(o)`", &[]);
            return t_object();
        }
        if matches!(&*rt, TyS::Object) {
            self.err("E5002", &rhs.tok, "T-10", "`object` 不能直接参与运算；先落到具体类型的变量，或写 `int(o)`", &[]);
            return t_object();
        }
        // P1-1：指针算术——p + n / n + p / p - n → 指针；p - q（同类型）→ int
        if matches!(*op, ast::BinaryOp::Add | ast::BinaryOp::Sub) {
            let lp = matches!(&*lt, TyS::Ptr(..));
            let rp = matches!(&*rt, TyS::Ptr(..));
            if lp || rp {
                if *op == ast::BinaryOp::Add {
                    if lp && rp {
                        self.err("E4001", &lhs.tok, "T-5", "指针不能与指针相加", &[]);
                        return lt;
                    }
                    let (pt, it) = if lp { (&lt, &rt) } else { (&rt, &lt) };
                    if !is_int(it) {
                        self.err(
                            "E4001",
                            &lhs.tok,
                            "T-5",
                            "指针只能与整数做加减运算，得到 {0}",
                            &[&self.ts(it)],
                        );
                    }
                    return pt.clone();
                }
                // op == "-"
                if lp && rp {
                    if lt != rt {
                        self.err(
                            "E4001",
                            &lhs.tok,
                            "T-5",
                            "指针相减两边类型必须一致：{0} vs {1}",
                            &[&self.ts(&lt), &self.ts(&rt)],
                        );
                    }
                    return t_int();
                }
                if lp && is_int(&rt) {
                    return lt;
                }
                self.err(
                    "E4001",
                    &lhs.tok,
                    "T-5",
                    "指针只能与整数相减，或与同类型指针相减得到元素个数",
                    &[],
                );
                return lt;
            }
        }
        if *op == ast::BinaryOp::Eq || *op == ast::BinaryOp::Ne {
            if matches!(&*lt, TyS::Null) || matches!(&*rt, TyS::Null) {
                let other = if matches!(&*lt, TyS::Null) { rt.clone() } else { lt.clone() };
                let ok = matches!(&*other, TyS::Nullable(_) | TyS::Object | TyS::Ptr(_) | TyS::Null) || self.is_ref(&other);
                if !ok {
                    self.err("E4001", &lhs.tok, "T-19", "`null` 只能与可空类型或引用类型比较", &[]);
                }
                return t_bool();
            }
            if matches!(&*lt, TyS::Float | TyS::Float32) || matches!(&*rt, TyS::Float | TyS::Float32) {
                self.err("E4011", &lhs.tok, "文稿 3.7", "`float` 不能用 `{0}`（浮点比较请用 math.Equals）", &[&op.to_string()]);
                return t_bool();
            }
            if lt != rt {
                let r = assignable(&rt, &lt, self, false);
                if matches!(r, AssignResult::No(_)) {
                    self.err("E4001", &lhs.tok, "T-5", "`{0}` 两边类型不一致：{1} vs {2}", &[&op.to_string(), &self.ts(&lt), &self.ts(&rt)]);
                }
                return t_bool();
            }
            if matches!(&*lt, TyS::Func(..)) {
                self.err("E4024", &lhs.tok, "文稿 4.1", "函数值不能用 `{0}`", &[&op.to_string()]);
            }
            return t_bool();
        }
        if matches!(*op, ast::BinaryOp::Lt | ast::BinaryOp::Le | ast::BinaryOp::Gt | ast::BinaryOp::Ge) {
            if lt != rt {
                self.err("E4001", &lhs.tok, "T-5", "比较两边类型不一致：{0} vs {1}", &[&self.ts(&lt), &self.ts(&rt)]);
                return t_bool();
            }
            if matches!(&*lt, TyS::Float32) {
                self.err("E4017", &lhs.tok, "文稿 7.1", "`float` 不支持比较（浮点比较请用 math.Compare）", &[]);
            } else if matches!(&*lt, TyS::Int(..) | TyS::Decimal | TyS::Str | TyS::Named(DefId::Name("time"), _)) {
                // 内建可比类型直接放行（time 按 Unix 毫秒数值比较）
            } else if let TyS::Named(DefId::Id(_), _) = &*lt {
                // 自定义类型比较：由 codegen 按 Comparable.compare 或运行期处理
            } else {
                // 其他类型（bool 等）按运行期处理，放行
            }
            return t_bool();
        }
        if *op == ast::BinaryOp::Add {
            if matches!(&*lt, TyS::Str) || matches!(&*rt, TyS::Str) {
                if matches!(&*lt, TyS::Param(_)) || matches!(&*rt, TyS::Param(_)) {
                    return t_string();
                }
                if !(matches!(&*lt, TyS::Str) && matches!(&*rt, TyS::Str)) {
                    self.err("E4010", &lhs.tok, "文稿 11.2", "`+` 两边必须都是 string（拼接）；数值请用 `{x}{y}` 插值", &[]);
                }
                return t_string();
            }
        }
        if matches!(*op, ast::BinaryOp::Add | ast::BinaryOp::Sub | ast::BinaryOp::Mul | ast::BinaryOp::Div | ast::BinaryOp::Mod) {
            if is_int(&lt) && is_int(&rt) {
                if lt != rt {
                    self.err("E4003", &lhs.tok, "T-8", "整数类型不一致：{0} 与 {1}（无隐式转换，请写 `{2}(x)`）", &[&self.ts(&lt), &self.ts(&rt), &self.ts(&lt)]);
                }
                if (*op == ast::BinaryOp::Div || *op == ast::BinaryOp::Mod)
                    && matches!(&rhs.k, Expr::IntLit { value: 0, .. })
                {
                    self.err("E4009", &lhs.tok, "S-3", "常量除零", &[]);
                }
                return lt;
            }
            if matches!(&*lt, TyS::Float) && matches!(&*rt, TyS::Float) {
                if *op == ast::BinaryOp::Mod {
                    self.err("E4009", &lhs.tok, "文稿 11.1", "`%` 只能用于整数", &[]);
                }
                return t_float();
            }
            // float32 + float32 → float32
            if matches!(&*lt, TyS::Float32) && matches!(&*rt, TyS::Float32) {
                if *op == ast::BinaryOp::Mod {
                    self.err("E4009", &lhs.tok, "文稿 11.1", "`%` 只能用于整数", &[]);
                }
                return t_float32();
            }
            // float32 与 float 混算：float32 隐式扩大为 float（无损）
            if (matches!(&*lt, TyS::Float32) && matches!(&*rt, TyS::Float))
                || (matches!(&*lt, TyS::Float) && matches!(&*rt, TyS::Float32))
            {
                if *op == ast::BinaryOp::Mod {
                    self.err("E4009", &lhs.tok, "文稿 11.1", "`%` 只能用于整数", &[]);
                }
                return t_float();
            }
            // float32 与 int 混算：int 隐式转为 float32（无损）
            if (matches!(&*lt, TyS::Float32) && is_int(&rt))
                || (is_int(&lt) && matches!(&*rt, TyS::Float32))
            {
                if *op == ast::BinaryOp::Mod {
                    self.err("E4009", &lhs.tok, "文稿 11.1", "`%` 只能用于整数", &[]);
                }
                return t_float32();
            }
            if matches!(&*lt, TyS::Decimal) && matches!(&*rt, TyS::Decimal) {
                if *op == ast::BinaryOp::Mod {
                    self.err("E4009", &lhs.tok, "文稿 3.2", "`decimal` 不支持 `%`（除不尽会崩），请用 `a - trunc(a/b)*b`", &[]);
                }
                if *op == ast::BinaryOp::Div {
                    if let Expr::DecLit { coeff, .. } = &rhs.k {
                        if *coeff == 0 {
                            self.err("E4009", &lhs.tok, "S-3", "常量除零", &[]);
                        }
                    }
                }
                return t_decimal();
            }
            // decimal 与整数混算：按 C-3「整数 → decimal 允许（无损）」处理
            let dec_int = (matches!(&*lt, TyS::Decimal) && is_int(&rt))
                || (is_int(&lt) && matches!(&*rt, TyS::Decimal));
            if dec_int {
                if *op == ast::BinaryOp::Mod {
                    self.err("E4009", &lhs.tok, "文稿 3.2", "`decimal` 不支持 `%`（除不尽会崩），请用 `a - trunc(a/b)*b`", &[]);
                    return t_decimal();
                }
                self.sl(eid).dec_conv = Some(if matches!(&*lt, TyS::Decimal) {
                    "rhs"
                } else {
                    "lhs"
                });
                return t_decimal();
            }
            if matches!(&*lt, TyS::Param(_)) || matches!(&*rt, TyS::Param(_)) {
                return if matches!(&*lt, TyS::Param(_)) { lt } else { rt };
            }
            self.err("E4009", &lhs.tok, "文稿 11.1", "`{0}` 的操作数类型不允许：{1} 与 {2}", &[&op.to_string(), &self.ts(&lt), &self.ts(&rt)]);
            return lt;
        }
        if matches!(*op, ast::BinaryOp::BitAnd | ast::BinaryOp::BitOr | ast::BinaryOp::BitXor) {
            if !(is_int(&lt) && is_int(&rt)) {
                self.err("E4009", &lhs.tok, "文稿 11.1", "`{0}` 只能用于整数，得到 {1} 与 {2}", &[&op.to_string(), &self.ts(&lt), &self.ts(&rt)]);
                return t_int();
            }
            if lt != rt {
                self.err("E4003", &lhs.tok, "T-8", "整数类型不一致：{0} 与 {1}", &[&self.ts(&lt), &self.ts(&rt)]);
            }
            return lt;
        }
        if matches!(*op, ast::BinaryOp::Shl | ast::BinaryOp::Shr) {
            if !is_int(&lt) || !is_int(&rt) {
                self.err("E4009", &lhs.tok, "文稿 11.1", "移位只能用于整数", &[]);
                return t_int();
            }
            if let Expr::IntLit { value, .. } = &rhs.k {
                let bits = match &*lt {
                    TyS::Int(b, _) => *b as i64,
                    _ => 64,
                };
                if *value < 0 || *value >= bits as i128 {
                    self.err("E4012", &lhs.tok, "S-1", "常量移位量 {0} 越界（0 <= n < {1}）", &[&value, &bits]);
                }
            }
            return lt;
        }
        self.err("E4009", &lhs.tok, "文稿 11.1", "未知运算符 `{0}`", &[&op.to_string()]);
        t_int()
    }

    fn check_try(&mut self, e: &ast::EPtr) -> Ty {
        let inner = match &e.k {
            Expr::Try { inner } => inner,
            _ => unreachable!(),
        };
        let t = self.check_expr(inner, None);
        match &*t {
            TyS::Result(i) => {
                if !self.in_result && !self.in_main && self.try_depth == 0 {
                    self.err("E6010", &e.tok, "文稿 10.1", "`try` 只能出现在返回 result<...> 的函数内或 try 块内（main 除外）", &[]);
                }
                i.clone()
            }
            _ => {
                self.err("E6011", &inner.tok, "文稿 10.1", "`try` 只能作用于 result<T>，得到 {0}", &[&self.ts(&t)]);
                t_object()
            }
        }
    }

    // ---------------------------------------------------------------- Path

    fn check_path(&mut self, e: &ast::EPtr) -> Ty {
        let segs = match &e.k {
            Expr::Path { segs, .. } => segs,
            _ => unreachable!(),
        };
        let name = &segs[0];
        if let Some(v) = self.lookup_var(name) {
            // 标记变量已被读取（用于 W1005 未使用变量警告）
            v.borrow_mut().is_used = true;
            if v.borrow().state == VarState::Moved {
                self.err("E7001", &e.tok, "O-2", "`{0}` 已被移走，此处不可再用（重新赋一个值可复活）", &[&name]);
            }
            self.sl(e.id).res = Some(Res::Local(v.clone()));
            let vi = v.borrow();
            return self.narrowed_ty_vi(&vi);
        }
        // 模块级全局变量：优先级低于局部变量，高于常量
        if let Some(v) = self.globals.get(name) {
            v.borrow_mut().is_used = true;
            let vi = v.borrow().clone();
            let ty = self.narrowed_ty_vi(&vi);
            self.sl(e.id).res = Some(Res::Global(name.clone()));
            return ty;
        }
        if let Some(c) = self.qual_lookup(&self.consts, name) {
            let c = c.clone();
            self.sl(e.id).res = Some(Res::Const(c.clone()));
            return c.ty.borrow().clone();
        }
        // 具名导入兜底：`import m.{c}` 之后裸 `c` 也要能解析；多模块同名时报 E3045（文稿 9.2，#15）。
        else if let Some(canon) = self.named_import_canon(name, &e.tok) {
            if let Some(c) = self.consts.get(&format!("{}__{}", canon, name)) {
                let c = c.clone();
                self.sl(e.id).res = Some(Res::Const(c.clone()));
                return c.ty.borrow().clone();
            }
        }
        if let Some(fids) = self.func_by_name.get(name) {
            // P6-P1-T1 函数重载：函数作为值时，取首个同名 fid（跨模块可见性由下方 vis 检查）
            let f = fids[0];
            let (vis, module, is_deprecated, params, ret, va) = {
                let fi = &self.funcs[f];
                (
                    fi.vis.clone(),
                    fi.module.clone(),
                    fi.is_deprecated,
                    fi.params.clone(),
                    fi.ret.clone(),
                    fi.varargs && !fi.varargs_pack,
                )
            };
            if vis != "public" && module != self.cur_mod_path {
                self.err("E3013", &e.tok, "N-8", "`{0}` 不是 public，不能跨模块使用", &[&name]);
            }
            self.sl(e.id).res = Some(Res::Func(f));
            if is_deprecated {
                self.warn("W1004", &e.tok, "文稿 9.3", "符号 `{0}` 不支持（@deprecated）", &[&name]);
            }
            return t_fn_va(params.iter().map(|p| p.1.clone()).collect(), ret, va);
        }
        // 具名导入兜底：`import m.{f}` 之后裸 `f` 也要能解析；多模块同名时报 E3045（文稿 9.2，#15）。
        else if let Some(canon) = self.named_import_canon(name, &e.tok) {
            if let Some(fids) = self.func_by_name.get(&format!("{}__{}", canon, name)) {
                // P6-P1-T1：函数作为值，取首个 fid
                let f = fids[0];
                let (vis, module, is_deprecated, params, ret, va) = {
                    let fi = &self.funcs[f];
                    (
                        fi.vis.clone(),
                        fi.module.clone(),
                        fi.is_deprecated,
                        fi.params.clone(),
                        fi.ret.clone(),
                        fi.varargs && !fi.varargs_pack,
                    )
                };
                if vis != "public" && module != self.cur_mod_path {
                    self.err("E3013", &e.tok, "N-8", "`{0}` 不是 public，不能跨模块使用", &[&name]);
                }
                self.sl(e.id).res = Some(Res::Func(f));
                if is_deprecated {
                    self.warn("W1004", &e.tok, "文稿 9.3", "符号 `{0}` 不支持（@deprecated）", &[&name]);
                }
                return t_fn_va(params.iter().map(|p| p.1.clone()).collect(), ret, va);
            }
        }
        if let Some(d) = self.lookup_type_name(name, &e.tok) {
            self.sl(e.id).res = Some(Res::Type(d));
            return Rc::new(TyS::Meta(name.clone()));
        }
        if is_builtin_type_name(name) {
            self.sl(e.id).res = Some(Res::BuiltinType(name.clone()));
            return Rc::new(TyS::Meta(name.clone()));
        }
        if name == "Row" || name == "File" {
            self.sl(e.id).res = Some(Res::BuiltinType(name.clone()));
            return Rc::new(TyS::Meta(name.clone()));
        }
        // 用户模块成员访问（文稿 9.2）：`mod.func` / `mod.CONST` / `mod.Type` /
        // `mod.Type.static_method`（经 Meta 走 check_static_call）。
        // 视图最长匹配：`import a.b` 后 `a.b.foo` 的前两段是模块视图。
        if segs.len() >= 2 {
            if let Some((k, canon)) = self.view_of(segs) {
                if canon != "*builtin*" {
                    let view = segs[..k].join(".");
                    let rest = &segs[k..];
                    if rest.len() > 2 {
                        self.err("E3003", &e.tok, "文稿 9.2", "`{0}` 之后不能继续取成员（`模块.类型.方法(...)` 最多三层）", &[&segs[..k + 2].join(".")]);
                        return t_object();
                    }
                    let export = &rest[0];
                    if !self.export_allowed(&view, export) {
                        self.err("E3030", &e.tok, "文稿 9.2", "`{0}` 不在 `import {1}.{{...}}` 的具名导入清单里", &[&export, &view]);
                        return t_object();
                    }
                    let sym = self
                        .module_exports
                        .get(&canon)
                        .and_then(|m| m.get(export))
                        .cloned();
                    return match sym {
                        Some(ExportSym::Const) => {
                            let reg = format!("{}__{}", canon, export);
                            let c = self.consts.get(&reg).cloned().unwrap();
                            self.sl(e.id).res = Some(Res::Const(c.clone()));
                            let t = c.ty.borrow().clone();
                            t
                        }
                        Some(ExportSym::Func(f)) => {
                            self.sl(e.id).res = Some(Res::Func(f));
                            let fi = &self.funcs[f];
                            t_fn_va(
                                fi.params.iter().map(|p| p.1.clone()).collect(),
                                fi.ret.clone(),
                                fi.varargs && !fi.varargs_pack,
                            )
                        }
                        Some(ExportSym::Type(d)) => {
                            if rest.len() == 2 {
                                // `mod.Type.method`：让接收者解析成限定类型名，
                                // 静态派发交给 check_static_call
                                let tname = self.typedefs[d as usize].name.clone();
                                Rc::new(TyS::Meta(tname))
                            } else {
                                self.sl(e.id).res = Some(Res::Type(d));
                                Rc::new(TyS::Meta(self.typedefs[d as usize].name.clone()))
                            }
                        }
                        None => {
                            // 回退到 codegen 内建模块签名：time.now / time.parse 等
                            // 仍由 codegen 硬编码处理，key 为 ("time", ...) 而非 ("std.time", ...)
                            // canon 可能是 "std.time"（标准库多段名）或 "time"（单段内建模块名），
                            // 需要去掉 "std." 前缀后再匹配 module_sig。
                            let sig_mod = canon.strip_prefix("std.").unwrap_or(&canon);
                            if let Some((_ptypes, ret)) = module_sig(sig_mod, export) {
                                self.sl(e.id).mkind = Some("module");
                                self.sl(e.id).ckind = Some("module");
                                return ret;
                            }
                            self.err("E3030", &e.tok, "文稿 9.1", "模块 `{0}` 没有公开成员 `{1}`（文件内符号默认私有，导出需写 `public`）", &[&view, &export]);
                            t_object()
                        }
                    };
                }
            }
        }
        // 模块视图（含点号路径的中间段）：`import net.http` 后，`net.http.get()`
        // 的接收者逐段解析——`net` 是前缀视图，`net.http` 才是完整视图
        // collect() 阶段 active_views 尚未由 set_active_module 填充：
        // 回退到当前模块的 mod_views（insert_view 已在 collect 期间写入 mod_views）。
        let canon = self.cur_mod_prefix.clone().unwrap_or_default();
        let in_active = self
            .active_views
            .keys()
            .any(|v| v == name || v.starts_with(&format!("{}.", name)));
        let in_mod_views = self
            .mod_views
            .get(&canon)
            .map(|views| {
                views
                    .keys()
                    .any(|v| v == name || v.starts_with(&format!("{}.", name)))
            })
            .unwrap_or(false);
        if in_active || in_mod_views {
            self.sl(e.id).res = Some(Res::Module(name.clone()));
            return Rc::new(TyS::ModuleT(name.clone()));
        }
// 纯内建模块（db/log/maps/reflect/sort/unique）无需 import 即可作为模块名使用，
// 如 `sort.ints(arr)` / `log.print(...)`；与裸类型名的声明位置用法不冲突。
// 标准库模块（std.io/std.math 等）必须先 `import std.xxx`，再用 `std.xxx.func()`。
        if INTERNAL_BUILTINS.contains(&name.as_str()) {
            self.sl(e.id).res = Some(Res::Module(name.clone()));
            return Rc::new(TyS::ModuleT(name.clone()));
        }
        if name == "print" || name == "println" {
            self.sl(e.id).res = Some(Res::Builtin(name.clone()));
            return t_fn(vec![t_string()], t_void());
        }
        if name == "ok" || name == "fail" {
            self.sl(e.id).res = Some(Res::Builtin(name.clone()));
            return Rc::new(TyS::BuiltinT(name.clone()));
        }
        if name == "super" {
            self.sl(e.id).res = Some(Res::Super);
            return Rc::new(TyS::SuperT);
        }
        if name == "Self" {
            return Rc::new(TyS::Meta(name.clone()));
        }
        if name == "typeof" {
            self.err(
                "E3003",
                &e.tok,
                "文稿 11.2",
                "`typeof` 是编译期函数，要写成 `typeof(表达式)`",
                &[],
            );
            return t_string();
        }
        // 编译器内置布尔标志：`throw` 时为 false，`catch` 后恢复为 true。
        // 用于在 defer 包装函数内部手动区分成功/失败路径（方案 B：单一 defer 写法）。
        if name == "ax_scope_ok" {
            self.sl(e.id).res = Some(Res::Builtin(name.clone()));
            return t_bool();
        }
        self.err("E3003", &e.tok, "N-5", "未定义的标识符 `{0}`", &[&name]);
        t_object()
    }

    // ---------------------------------------------------------------- 调用

    fn check_call(&mut self, e: &ast::EPtr, expected: Option<&Ty>) -> Ty {
        let (callee, args) = match &e.k {
            Expr::Call { callee, args } => (callee, args),
            _ => unreachable!(),
        };
        if let Expr::ScopeRes { base, member } = &callee.k {
            return self.call_base_method(e, args, base, member);
        }
        // 显式类型实参（P1 泛型特化）：`f<int>(...)` / `T<int>(...)` 构造
        let callee_targs: &[ast::TPtr] = match &callee.k {
            Expr::Path { args: targs, .. } => targs.as_slice(),
            _ => &[],
        };
        if let Expr::Path { segs, args: targs } = &callee.k {
            let name = &segs[0];
            // `queue<T>()`：创建元素类型为 T 的阻塞队列，返回 queue<T>（C 层 ax_queue*）。
            if segs.len() == 1
                && name == "queue"
                && targs.len() == 1
                && args.is_empty()
            {
                let elem_ty = self.resolve_type(&targs[0]);
                let qty = t_named(DefId::Name("queue"), vec![elem_ty.clone()]);
                self.sl(e.id).ty = Some(qty.clone());
                self.sl(e.id).ckind = Some("queue_create");
                return qty;
            }
            // 本模块限定名兜底：用户模块体内裸名调用自身的类型构造 / 顶层函数。
            // 零实参调用（如 Mutex()、RWMutex()、WaitGroup()、Once()）不走 conversion，
            // 以免被 E4031“缺少实参”拦截；应落到 res_of 匹配，由 conversion_named→construct
            // 处理零字段/非泛型结构体的零实参构造。
            let treg = self
                .lookup_type_name(name, &callee.tok)
                .map(|_| name.clone());
            if segs.len() == 1
                && !args.is_empty()
                && (is_builtin_scalar(name)
                    || treg.is_some()
                    || matches!(name.as_str(), "object" | "result" | "error" | "Rounding")
                    || name == "Row"
                    || name == "File")
            {
                // Box<int>(100)：省略 new 的类型构造，带类型实参（<int>）
                if !targs.is_empty() {
                    if let Some(d) = self.lookup_type_name(name, &callee.tok) {
                        let d = self.materialize_explicit(d, targs, &callee.tok);
                        return self.construct(e, args, d, &name);
                    }
                    self.err("E5004", &e.tok, "N-20", "`{0}` 不是类型", &[&name]);
                    return t_object();
                }
                return self.conversion(e, args, name, expected);
            }
            if segs.len() == 1 {
                // P6-P1-T1 函数重载：收集所有同名 fid，按实参签名匹配
                // 查找顺序：先当前模块限定名（module__name），再裸名（name）——与 qual_lookup 一致
                let mod_key = self.cur_mod_prefix.as_ref().map(|p| format!("{}__{}", p, name));
                let cands: Vec<usize> = mod_key
                    .as_deref()
                    .and_then(|k| self.func_by_name.get(k).cloned())
                    .unwrap_or_else(|| self.func_by_name.get(name).cloned().unwrap_or_default());
                if !cands.is_empty() {
                    let arg_count = args.len();
                    // 按参数数量筛选可行候选
                    let mut viable: Vec<usize> = Vec::new();
                    for &f in &cands {
                        // 必填参数个数：最后一个"无默认值"参数之后（含）的数量；
                        // 全部有默认值时 min_params=0（可 0 实参调用）。
                        // 可变参数占位已 pop（见 resolve_func_sig），变参只放宽上限。
                        let (min_params, max_params) = self.arity_bounds(f);
                        if arg_count >= min_params && arg_count <= max_params {
                            viable.push(f);
                        }
                    }
                    match viable.len() {
                        0 => {
                            // 候选存在但实参个数均不匹配：必须报 E4031，不能穿过
                            // 后续内建/成员解析路径静默返回 0（重载函数缺参/多参漏报）。
                            let mut min_needed = usize::MAX;
                            let mut max_allowed = 0usize;
                            let mut any_varargs = false;
                            for &f in &cands {
                                let (mn, mx) = self.arity_bounds(f);
                                if mn < min_needed {
                                    min_needed = mn;
                                }
                                if mx == usize::MAX {
                                    any_varargs = true;
                                } else if mx > max_allowed {
                                    max_allowed = mx;
                                }
                            }
                            if arg_count < min_needed {
                                self.err("E4031", &e.tok, "N-20", "`{0}` 至少需要 {1} 个实参，得到 {2}", &[&name, &min_needed, &arg_count]);
                            } else if !any_varargs {
                                self.err("E4031", &e.tok, "N-20", "`{0}` 最多需要 {1} 个实参，得到 {2}", &[&name, &max_allowed, &arg_count]);
                            }
                            return t_object();
                        }
                        1 => return self.call_func(e, viable[0], args, targs),
                        _ => {
                            // 多个候选：先预查实参类型，再按签名精确匹配
                            let mut arg_tys: Vec<Ty> = Vec::with_capacity(args.len());
                            for a in args {
                                if matches!(a.k.expr.k, Expr::AnonFunc { .. }) {
                                    arg_tys.push(t_object());
                                    continue;
                                }
                                arg_tys.push(self.check_expr(&a.k.expr, None));
                            }
                            let mut best: Option<usize> = None;
                            let mut match_count = 0usize;
                            let mut fixed_match: Option<usize> = None;
                            let mut fixed_count = 0usize;
                            for &f in &viable {
                                let fi = &self.funcs[f];
                                let params = &fi.params;
                                let mut ok = true;
                                let fixed_len = if fi.varargs_pack {
                                    params.len().saturating_sub(1)
                                } else {
                                    params.len()
                                };
                                let pack_el: Option<Ty> = if fi.varargs_pack {
                                    match params.last().map(|p| &*p.1) {
                                        Some(TyS::Array(e, _)) => Some(e.clone()),
                                        _ => None,
                                    }
                                } else {
                                    None
                                };
                                for (i, at) in arg_tys.iter().enumerate() {
                                    if i >= fixed_len {
                                        if fi.varargs {
                                            if let Some(el) = &pack_el {
                                                if el != at {
                                                    ok = false;
                                                    break;
                                                }
                                                continue;
                                            }
                                            break;
                                        } else {
                                            ok = false;
                                            break;
                                        }
                                    }
                                    let pt = &params[i].1;
                                    if pt != at {
                                        ok = false;
                                        break;
                                    }
                                }
                                if ok {
                                    match_count += 1;
                                    best = Some(f);
                                    // 固定参数候选优先于同签名的可变参数候选
                                    if !fi.varargs {
                                        fixed_count += 1;
                                        fixed_match = Some(f);
                                    }
                                }
                            }
                            if fixed_count == 1 {
                                return self.call_func(e, fixed_match.unwrap(), args, targs);
                            }
                            if match_count == 1 {
                                return self.call_func(e, best.unwrap(), args, targs);
                            } else if match_count > 1 {
                                self.err("E4040", &e.tok, "文稿 8.3", "调用 `{0}` 存在歧义：{1} 个重载与实参签名均匹配", &[&name, &match_count]);
                                return t_object();
                            }
                            // match_count == 0：无类型匹配的重载，继续往下看
                        }
                    }
                }
                // 具名导入兜底：`import m.{f}` 之后裸 `f` 也要能解析；多模块同名时报 E3045（文稿 9.2，#15）。
                if let Some(canon) = self.named_import_canon(name, &callee.tok) {
                    let canon_key = format!("{}__{}", canon, name);
                    if let Some(fids) = self.func_by_name.get(&canon_key) {
                        // P6-P1-T1：具名导入的重载同样按签名匹配
                        let arg_count = args.len();
                        let mut viable: Vec<usize> = Vec::new();
                        for &f in fids {
                            let (min_params, max_params) = self.arity_bounds(f);
                            if arg_count >= min_params && arg_count <= max_params {
                                viable.push(f);
                            }
                        }
                        if viable.is_empty() {
                            // 候选用名导入解析到但实参个数均不匹配：报 E4031，
                            // 避免静默穿过后续路径。
                            let mut min_needed = usize::MAX;
                            let mut max_allowed = 0usize;
                            let mut any_varargs = false;
                            for &f in fids {
                                let (mn, mx) = self.arity_bounds(f);
                                if mn < min_needed {
                                    min_needed = mn;
                                }
                                if mx == usize::MAX {
                                    any_varargs = true;
                                } else if mx > max_allowed {
                                    max_allowed = mx;
                                }
                            }
                            if arg_count < min_needed {
                                self.err("E4031", &e.tok, "N-20", "`{0}` 至少需要 {1} 个实参，得到 {2}", &[&name, &min_needed, &arg_count]);
                            } else if !any_varargs {
                                self.err("E4031", &e.tok, "N-20", "`{0}` 最多需要 {1} 个实参，得到 {2}", &[&name, &max_allowed, &arg_count]);
                            }
                            return t_object();
                        }
                        if viable.len() == 1 {
                            return self.call_func(e, viable[0], args, targs);
                        } else if viable.len() > 1 {
                            let mut arg_tys: Vec<Ty> = Vec::with_capacity(args.len());
                            for a in args {
                                if matches!(a.k.expr.k, Expr::AnonFunc { .. }) {
                                    arg_tys.push(t_object());
                                    continue;
                                }
                                arg_tys.push(self.check_expr(&a.k.expr, None));
                            }
                            let mut best: Option<usize> = None;
                            let mut match_count = 0usize;
                            let mut fixed_match: Option<usize> = None;
                            let mut fixed_count = 0usize;
                            for &f in &viable {
                                let fi = &self.funcs[f];
                                let params = &fi.params;
                                let mut ok = true;
                                let fixed_len = if fi.varargs_pack {
                                    params.len().saturating_sub(1)
                                } else {
                                    params.len()
                                };
                                let pack_el: Option<Ty> = if fi.varargs_pack {
                                    match params.last().map(|p| &*p.1) {
                                        Some(TyS::Array(e, _)) => Some(e.clone()),
                                        _ => None,
                                    }
                                } else {
                                    None
                                };
                                for (i, at) in arg_tys.iter().enumerate() {
                                    if i >= fixed_len {
                                        if fi.varargs {
                                            if let Some(el) = &pack_el {
                                                if el != at {
                                                    ok = false;
                                                    break;
                                                }
                                                continue;
                                            }
                                            break;
                                        } else {
                                            ok = false;
                                            break;
                                        }
                                    }
                                    let pt = &params[i].1;
                                    if pt != at {
                                        ok = false;
                                        break;
                                    }
                                }
                                if ok {
                                    match_count += 1;
                                    best = Some(f);
                                    // 固定参数候选优先于同签名的可变参数候选
                                    if !fi.varargs {
                                        fixed_count += 1;
                                        fixed_match = Some(f);
                                    }
                                }
                            }
                            if fixed_count == 1 {
                                return self.call_func(e, fixed_match.unwrap(), args, targs);
                            }
                            if match_count == 1 {
                                return self.call_func(e, best.unwrap(), args, targs);
                            } else if match_count > 1 {
                                self.err("E4040", &e.tok, "文稿 8.3", "调用 `{0}` 存在歧义：{1} 个重载与实参签名均匹配", &[&name, &match_count]);
                                return t_object();
                            }
                        }
                    }
                }
            }
            if segs.len() == 1 && (name == "ok" || name == "fail") {
                return self.call_ok_fail(e, args, name);
            }
            if segs.len() == 1 && name == "typeof" {
                return self.call_typeof(e, args);
            }
            if segs.len() == 1 && name == "free" {
                return self.call_free(e, args);
            }
            if segs.len() == 1 && name == "panic" {
                return self.call_panic(e, args);
            }
            if segs.len() == 1 && name == "recover" {
                return self.call_recover(e, args);
            }
            if segs.len() == 1 && name == "unreachable" {
                return self.call_unreachable(e, args);
            }
            if segs.len() == 1 && name == "rt_type_tag" {
                return self.call_rt_type_tag(e, args);
            }
            if segs.len() == 1 && name == "c_field" {
                return self.call_c_field(e, args, expected);
            }
            if segs.len() == 1 && name == "c_field_ptr" {
                return self.call_c_field_ptr(e, args, expected);
            }
            if segs.len() == 1 && name == "c_offset" {
                return self.call_c_offset(e, args, expected);
            }
            if segs.len() == 1 && name == "ptr_cast" {
                return self.call_ptr_cast(e, args, targs, expected);
            }
            if segs.len() == 1 && (name == "print" || name == "println") {
                return self.call_print(e, args, name);
            }
            if segs.len() == 1 && (name == "readln" || name == "readf" || name == "readInt") {
                return self.call_console(e, args, name);
            }
            if segs.len() == 1 && name == "printf" {
                return self.call_printf(e, args);
            }
            if segs.len() == 1 && name == "read" {
                return self.call_read(e, args);
            }
            if segs.len() == 1 && (name == "readFile" || name == "writeFile") {
                return self.call_file_rw(e, args, name);
            }
            if segs.len() == 1 && name == "thread" {
                return self.call_thread(e, args);
            }
            // 内建类型 Arena：`Arena()` 创建区域分配器（原 new Arena()，现省略 new）
            if segs.len() == 1 && name == "Arena" {
                for a in args {
                    self.check_expr(&a.k.expr, None);
                }
                return t_named(DefId::Name("Arena"), Vec::new());
            }
            // 内建函数 `offsetof(Type, field)`：返回 usize（int64_t）。
            // 第一个实参必须是单段类型名，第二个实参必须是单段字段名（标识符）。
            // 类型与字段的 C 名映射（模块前缀 / f_ 前缀）由 codegen 完成。
            if segs.len() == 1 && name == "offsetof" {
                if args.len() != 2 {
                    self.err(
                        "E4031",
                        &e.tok,
                        "N-20",
                        "`offsetof` 需要 2 个实参：(Type, field)，得到 {0}",
                        &[&args.len()],
                    );
                    return t_int();
                }
                let ty_arg = &args[0].k.expr;
                let field_arg = &args[1].k.expr;
                let (ty_name, field_name) = match (&ty_arg.k, &field_arg.k) {
                    (
                        Expr::Path { segs, args: targs },
                        Expr::Path { segs: fsegs, args: _ },
                    ) if segs.len() == 1 && targs.is_empty() && fsegs.len() == 1 => {
                        (segs[0].clone(), fsegs[0].clone())
                    }
                    _ => {
                        self.err(
                            "E4031",
                            &e.tok,
                            "N-20",
                            "`offsetof(Type, field)` 的第一个实参须为类型名，第二个须为字段名（标识符）",
                            &[],
                        );
                        return t_int();
                    }
                };
                // 解析类型
                let rt = match self.lookup_type_name(&ty_name, &ty_arg.tok) {
                    Some(d) => {
                        let _td = &self.typedefs[d as usize];
                        t_named(DefId::Id(d as u32), vec![])
                    }
                    None => {
                        self.err(
                            "E3003",
                            &ty_arg.tok,
                            "N-7",
                            "未定义的类型 `{0}`",
                            &[&ty_name],
                        );
                        return t_int();
                    }
                };
                // 校验字段存在（E3059）
                let mut ok = false;
                if let TyS::Named(DefId::Id(id), _) = &*rt {
                    if let Some(td) = self.typedefs.get(*id as usize) {
                        ok = td.fields.iter().any(|f| f.0 == field_name);
                    }
                }
                if !ok {
                    self.err(
                        "E3059",
                        &e.tok,
                        "L-layout",
                        "offsetof 的字段 `{0}` 不存在于类型 `{1}`",
                        &[&field_name, &self.ts(&rt)],
                    );
                    return t_int();
                }
                self.sl(e.id).offsetof_ty = Some(rt);
                self.sl(e.id).offsetof_field = Some(field_name.clone());
                self.sl(e.id).ckind = Some("offsetof");
                return t_int();
            }
            // 内建函数 `sizeof(Type|expr)`：返回实参类型的存储大小（int）。
            // 双形式：类型形式 `sizeof(int)` / `sizeof(Box<int>)`，或表达式
            // 形式 `sizeof(x)`。变量优先：单段名且无类型实参时，若命中变量
            // /全局/常量则按表达式处理（C 语义）。实参类型存入 sizeof_ty，
            // codegen 按 `sizeof(CType)` 生成；实参本身不出现在生成代码。
            if segs.len() == 1 && name == "sizeof" {
                if args.len() != 1 {
                    self.err(
                        "E4031",
                        &e.tok,
                        "N-20",
                        "`sizeof` 需要 1 个实参：(Type|expr)，得到 {0}",
                        &[&args.len()],
                    );
                    return t_int();
                }
                let arg = &args[0].k.expr;
                // 类型形式：arg 是路径表达式（类型名，可带类型实参）
                if let Expr::Path { segs: tsegs, args: targs } = &arg.k {
                    // 变量优先：无类型实参的单段名，若是变量/全局/常量则按表达式
                    if tsegs.len() == 1 && targs.is_empty() {
                        let type_name = &tsegs[0];
                        let is_var = self.lookup_var(type_name).is_some()
                            || self.globals.contains_key(type_name)
                            || self.consts.contains_key(type_name);
                        if is_var {
                            let errs_before = self.d.error_count;
                            let t = self.check_expr(arg, None);
                            if self.d.error_count > errs_before {
                                return t_int();
                            }
                            if matches!(&*t, TyS::Void | TyS::Never) {
                                self.err("E4001", &arg.tok, "文稿 11.2", "`sizeof` 的实参不能是 `void`", &[]);
                                return t_int();
                            }
                            self.sl(e.id).sizeof_ty = Some(t);
                            self.sl(e.id).ckind = Some("sizeof");
                            return t_int();
                        }
                    }
                    // 类型形式：构造 ast::Ty::Named 并 resolve
                    let ty: ast::TPtr = Box::new(ast::N {
                        id: self.new_node_id(),
                        tok: arg.tok.clone(),
                        k: ast::Ty::Named {
                            path: tsegs.clone(),
                            args: targs.clone(),
                        },
                    });
                    let rt = self.resolve_type(&ty);
                    self.sl(e.id).sizeof_ty = Some(rt);
                    self.sl(e.id).ckind = Some("sizeof");
                    return t_int();
                }
                // 表达式形式：通用表达式
                let errs_before = self.d.error_count;
                let t = self.check_expr(arg, None);
                if self.d.error_count > errs_before {
                    return t_int();
                }
                if matches!(&*t, TyS::Void | TyS::Never) {
                    self.err("E4001", &arg.tok, "文稿 11.2", "`sizeof` 的实参不能是 `void`", &[]);
                    return t_int();
                }
                self.sl(e.id).sizeof_ty = Some(t);
                self.sl(e.id).ckind = Some("sizeof");
                return t_int();
            }
            // 内建函数 `alignof(Type|expr)`：返回类型对齐（int）。
            // 双形式同 sizeof：类型形式 `alignof(int)`，或表达式形式
            // `alignof(x)`。变量优先同 sizeof。类型存入 align_of_ty，codegen
            // 按 `_Alignof(CType)` 生成。
            if segs.len() == 1 && name == "alignof" {
                if args.len() != 1 {
                    self.err(
                        "E4031",
                        &e.tok,
                        "N-20",
                        "`alignof` 需要 1 个实参：(Type|expr)，得到 {0}",
                        &[&args.len()],
                    );
                    return t_int();
                }
                let arg = &args[0].k.expr;
                // 类型形式：arg 是路径表达式（类型名，可带类型实参）
                if let Expr::Path { segs: tsegs, args: targs } = &arg.k {
                    // 变量优先：无类型实参的单段名，若是变量/全局/常量则按表达式
                    if tsegs.len() == 1 && targs.is_empty() {
                        let type_name = &tsegs[0];
                        let is_var = self.lookup_var(type_name).is_some()
                            || self.globals.contains_key(type_name)
                            || self.consts.contains_key(type_name);
                        if is_var {
                            let t = self.check_expr(arg, None);
                            self.sl(e.id).align_of_ty = Some(t);
                            self.sl(e.id).ckind = Some("alignof_var");
                            return t_int();
                        }
                    }
                    // 类型形式
                    let ty: ast::TPtr = Box::new(ast::N {
                        id: self.new_node_id(),
                        tok: arg.tok.clone(),
                        k: ast::Ty::Named {
                            path: tsegs.clone(),
                            args: targs.clone(),
                        },
                    });
                    let rt = self.resolve_type(&ty);
                    self.sl(e.id).align_of_ty = Some(rt);
                    self.sl(e.id).ckind = Some("alignof");
                    return t_int();
                }
                // 表达式形式
                let t = self.check_expr(arg, None);
                self.sl(e.id).align_of_ty = Some(t);
                self.sl(e.id).ckind = Some("alignof_expr");
                return t_int();
            }
            match self.res_of(callee.id) {
                // 模块限定 / 具名导入得到的泛型函数（`mod.f<T>(...)`）：
                // 单段路径已在上面走 call_func，多段路径在这里补上单态化
                Some(Res::Func(f)) => {
                    if !self.funcs[f].generics.is_empty() {
                        return self.call_func(e, f, args, callee_targs);
                    }
                }
                Some(Res::Type(d)) => {
                    // 显式类型实参构造：`Pair<int>()` / `Box<int>(1)`（P1 泛型特化）
                    let d = self.materialize_explicit(d, targs, &e.tok);
                    return self.conversion_named(e, args, Some(d), expected);
                }
                Some(Res::BuiltinType(bn)) => {
                    return self.conversion(e, args, &bn, expected)
                }
                _ => {}
            }
        }
        let errs_before = self.d.error_count;
        let t = self.check_expr(callee, None);
        // 模块限定 / 具名导入的泛型函数（`mod.f<T>(...)` / `mod.f(...)`）：
        // callee 的 res 要到 check_expr 之后才填好，故在此补单态化
        if matches!(&*t, TyS::Func(..)) {
            if let Some(Res::Func(f)) = self.res_of(callee.id) {
                if !self.funcs[f].generics.is_empty() {
                    return self.call_func(e, f, args, callee_targs);
                }
            }
        }
        if let TyS::Func(ps, ret, _va) = &*t {
            self.check_call_args(args, Some(ps.as_slice()), None, e.id);
            return ret.clone();
        }
        // 名字本身没解析成功时，check_expr 已经报过 E3003；不要再连着报「不是可调用对象」
        // （一处误用只报一条，否则真正的错因会被后面这条盖住）。
        if self.d.error_count > errs_before {
            return t_object();
        }
        // 类型名作为可调用目标：`Mutex()`、`RWMutex()`、`WaitGroup()`、`Once()` 等
        // 零实参构造调用。check_expr 已把 callee 的 res 设为 Res::Type(d)，返回 TyS::Meta(name)。
        // 显式类型实参构造（P1 泛型特化）：`Pair<int>()`、`Box<int>(1)`。
        if let TyS::Meta(name) = &*t {
            if let Some(d) = self.lookup_type_name(name, &callee.tok) {
                let d = self.materialize_explicit(d, callee_targs, &e.tok);
                return self.conversion_named(e, args, Some(d), expected);
            }
        }
        if matches!(
            &*t,
            TyS::Meta(_) | TyS::ModuleT(_) | TyS::BuiltinT(_) | TyS::SuperT
        ) {
            self.err("E5004", &e.tok, "N-20", "调用目标不是函数", &[]);
            return t_object();
        }
        self.err("E5004", &e.tok, "N-20", "`{0}` 不是可调用对象", &[&self.ts(&t)]);
        t_object()
    }

    /// 固定形参个数（不含打包可变参数的 `T[]` 末形参）。
    pub fn fixed_param_count(&self, fid: usize) -> usize {
        let f = &self.funcs[fid];
        if f.varargs_pack {
            f.params.len().saturating_sub(1)
        } else {
            f.params.len()
        }
    }

    /// 命名可变参数 `... T name` 的打包元素类型；裸 `...` / 非变参返回 None。
    pub fn varargs_pack_elem(&self, fid: usize) -> Option<Ty> {
        let f = &self.funcs[fid];
        if !f.varargs_pack {
            return None;
        }
        match f.params.last().map(|p| &*p.1) {
            Some(TyS::Array(e, _)) => Some(e.clone()),
            _ => None,
        }
    }

    /// 重载解析的可行实参区间 `(min_required, max_allowed)`：
    /// - `min_required`：最后一个无默认值固定形参的下标 + 1（全有默认值为 0）
    /// - `max_allowed`：固定形参数量；可变参数函数为 `usize::MAX`（无上限）
    /// 裸 `...` 占位不进入 `params`；打包变参的末位 `T[]` 形参不计入固定形参。
    pub fn arity_bounds(&self, fid: usize) -> (usize, usize) {
        let f = &self.funcs[fid];
        let fixed = if f.varargs_pack {
            f.params.len().saturating_sub(1)
        } else {
            f.param_defaults.len()
        };
        let min_required = f
            .param_defaults
            .iter()
            .take(fixed)
            .rposition(|d| d.is_none())
            .map(|i| i + 1)
            .unwrap_or(0);
        let max_allowed = if f.varargs { usize::MAX } else { f.params.len() };
        (min_required, max_allowed)
    }

    /// 可变参数感知的实参个数校验（方法 / 静态方法 / 构造函数 / 父类方法）。
    pub fn arity_ok(&self, fid: usize, argc: usize) -> bool {
        let f = &self.funcs[fid];
        if f.varargs {
            let (min_required, _) = self.arity_bounds(fid);
            argc >= min_required
        } else {
            argc == f.params.len()
        }
    }

    pub fn check_call_args(
        &mut self,
        args: &[ast::N<ast::Arg>],
        want: Option<&[Ty]>,
        borrows: Option<&[Option<BorrowKind>]>,
        eid: u32,
    ) {
        self.check_call_args_ex(args, want, borrows, None, eid);
    }

    /// 同 `check_call_args`，额外支持命名可变参数打包：`pack_elem = Some(T)` 时
    /// 超出固定形参表的实参按元素类型 `T` 检查与 coerce（打包为 `T[]` 传入）。
    pub fn check_call_args_ex(
        &mut self,
        args: &[ast::N<ast::Arg>],
        want: Option<&[Ty]>,
        borrows: Option<&[Option<BorrowKind>]>,
        pack_elem: Option<&Ty>,
        _eid: u32,
    ) {
        // 打包变参时末位形参是 `T[]` 容器，不计入固定形参表
        let fixed_len = want.map_or(0, |w| {
            if pack_elem.is_some() {
                w.len().saturating_sub(1)
            } else {
                w.len()
            }
        });
        for (i, a) in args.iter().enumerate() {
            let exp = if i < fixed_len {
                want.and_then(|w| w.get(i)).cloned()
            } else if let Some(elem) = pack_elem {
                // 命名可变参数打包区：实参按元素类型 T 检查并 coerce
                Some(elem.clone())
            } else {
                // 裸可变参数位置：不做类型期望与 coerce
                None
            };
            self.check_expr(&a.k.expr, exp.as_ref());
            let rejected = self.reject_arena_ref_arg(&a.k.expr);
            if a.k.borrow {
                // 借用强度由被调函数的形参声明决定（签名负责契约）；签名
                // 不可知（函数值调用等）时保守按可变借用处理
                let mutable = borrows
                    .and_then(|b| b.get(i))
                    .map(|b| b == &Some(BorrowKind::Mut))
                    .unwrap_or(true);
                // 用户是否显式写了 `&mut`
                let user_mutable = match &a.k.expr.k {
                    Expr::AddrOf { kind, .. } => matches!(kind, RefKind::Mutable),
                    _ => false,
                };
                // 形参要求可变借用，调用者必须显式写 `&mut`
                if mutable && !user_mutable {
                    self.err(
                        "E7013",
                        &a.k.expr.tok,
                        "O-11",
                        "可变引用参数必须使用 `&mut` 传递",
                        &[],
                    );
                }
                // 函数传参借用仅参与本语句的借用互斥（stmt_uses / scan_stmt_uses，
                // 语句出口即清空），不写入跨语句的 active_borrows，避免把正常的
                // `foo(&mut x)` 调用污染成"x 持续被借用"，从而误触 E7014/E7015。
                self.record_borrow_use(&a.k.expr, mutable);
            } else if let Some(e) = &exp {
                if !rejected {
                    self.coerce(&a.k.expr, e, "实参");
                    // 签名声明为 borrow（ref）或实参为数组时不标记 moved：
                    // 参数按借用视图传递，原变量仍可继续使用。
                    // 这对 sort.ints(arr) 等原地修改数组的内建函数至关重要。
                    let is_borrow = borrows
                        .and_then(|b| b.get(i))
                        .map(|b| b.is_some())
                        .unwrap_or(false);
                    if self.arg_moves(e, is_borrow) {
                        self.take(&a.k.expr);
                    }
                }
            }
            let at = self.ty_of(a.k.expr.id);
            self.sl(a.id).ty = at;
        }
    }

    fn check_borrow(&mut self, e: &ast::EPtr, mutable: bool) {
        match &e.k {
            Expr::AddrOf { operand, .. } => {
                // `&(&x)` / `&mut(&x)` 展开：递归检查内层操作数
                self.check_borrow(operand, mutable);
            }
            Expr::Path { segs, .. } => {
                let place = segs[0].clone();
                self.register_borrow(&place, mutable, &e.tok);
                self.record_borrow_use(e, mutable);
                if let Some(v) = self.lookup_var(&segs[0]) {
                    let (is_const, name, ty) = {
                        let b = v.borrow();
                        (b.is_const, b.name.clone(), b.ty.clone())
                    };
                    if is_const && mutable {
                        self.err("E7009", &e.tok, "O-9", "不能对 const `{0}` 取可变借用（写 `&const`）", &[&name]);
                    }
                    // O-10：对 copy 类型借用合法但无收益，等价传值 → W1003 提示
                    // 仅对纯 `&` 提示；`&mut` 对 ref 形参是必需的，不能视为多余
                    // 在 unsafe 块中抑制：C FFI 合法地需对 copy 类型取地址（如 string* 出参）
                    if !mutable && self.unsafe_depth == 0 && Self::is_copy_ty(&ty) {
                        self.warn("W1003", &e.tok, "O-10", "对 copy 类型 `{0}` 写借用等价于传值，`&` 是多余的", &[&self.ts(&ty)]);
                    }
                }
            }
            Expr::FieldAccess { .. } | Expr::Index { .. } => {
                if let Some(place) = self.place_key(e) {
                    self.register_borrow(&place, mutable, &e.tok);
                    self.record_borrow_use(e, mutable);
                }
            }
            _ => {
                self.err("E7007", &e.tok, "O-8", "`&` 只能作用于可写位置（变量、字段、元素）", &[]);
            }
        }
    }

    /// 注册一条活跃借用（跨语句持久化）：
    /// - Const + Const：允许共存（多只读借用可并行）
    /// - 其它组合：冲突，报 E7002
    /// 注册后，`free(x)` / `move(x)` / 作用域退出时会检查此表。
    fn register_borrow(&mut self, place: &str, mutable: bool, tok: &crate::frontend::lexer::Tok) {
        let kind = if mutable {
            BorrowKind::Mut
        } else {
            BorrowKind::Const
        };
        match self.active_borrows.get(place) {
            Some(existing) => {
                if *existing == BorrowKind::Const && !mutable {
                    // Const + Const 可共存，无需重复插入
                    return;
                }
                self.err(
                    "E7002",
                    tok,
                    "O-7",
                    "变量 `{0}` 已有活跃借用，不能再次借用（已有借用不可与新借用共存）",
                    {
                        let d: &dyn std::fmt::Display = &place;
                        &[d]
                    },
                );
            }
            None => {
                self.active_borrows.insert(place.to_string(), kind);
            }
        }
    }

    /// 由变量声明初值 `&x` 调用：将可释放资源 `x` 登记为活跃借用（跨语句持久化）。
    /// 仅在 `check_var_decl` 中用于 `int[]* p = &arr;` 这类“取地址赋给持有者”的场景；
    /// 函数传参 `foo(&x)` 不走此路径，避免污染 `active_borrows` 导致正常代码误触 E7014/E7015。
    pub fn register_decl_borrow(&mut self, place: &str, mutable: bool, tok: &crate::frontend::lexer::Tok) {
        self.register_borrow(place, mutable, tok);
    }
    /// O-10 判据：赋值即整份复制、不走 move 的类型（规格书 11.1 表）。
    /// 堆对象（class / T[] / map / object / ArenaRef）不在其列。
    fn is_copy_ty(t: &Ty) -> bool {
        matches!(
            &**t,
            TyS::Bool
                | TyS::Str
                | TyS::Float
                | TyS::Decimal
                | TyS::Int(..)
                | TyS::Tuple(_)
                | TyS::Func(..)
                | TyS::Record(_)
                | TyS::Enum(_)
                | TyS::Range
        )
    }

    /// O-18：ArenaRef 不能作为实参传给任何调用——"会存起来的位置"
    /// 语法上无法穷举，按规格保守全部拦截（区域内的字段赋值走
    /// check_simple，不经这里）。返回 true 表示已拦截，调用方跳过
    /// coerce（ArenaRef 与形参类型不匹配的 E4001 不再叠加）。
    fn reject_arena_ref_arg(&mut self, e: &ast::EPtr) -> bool {
        if let Some(t) = self.ty_of(e.id) {
            if matches!(&*t, TyS::ArenaRef(_)) {
                self.err(
                    "E7006",
                    &e.tok,
                    "O-18",
                    "`ArenaRef` 不能逃出 arena 的作用域（{0}）",
                    &[&"作为实参传出调用"],
                );
                return true;
            }
        }
        false
    }

    /// 记录一条借用使用（O-7）：强度来自被调函数的形参声明——
    /// 借用强度由签名负责，调用点不重复标注（文稿 8.2）。
    fn record_borrow_use(&mut self, e: &ast::EPtr, mutable: bool) {
        if let Some(place) = self.place_key(e) {
            self.stmt_uses.push(StmtUse {
                place,
                kind: if mutable {
                    UseKind::BorrowMut
                } else {
                    UseKind::BorrowConst
                },
                tok: e.tok.clone(),
            });
        }
    }

    /// 语句出口扫描（O-7/O-12，规格书 11.4 的单语句一遍扫描）：
    /// 同一 place 上借用互斥——多个 `&const` 合法共存；出现可变借用、
    /// move 或写即冲突（move 视作独占使用）。借用不跨语句：
    /// 扫描完语句即失效，这是语言设计（借用不可存储）的直接结果。
    pub fn scan_stmt_uses(&mut self) {
        let uses = std::mem::take(&mut self.stmt_uses);
        // 收集本语句的所有借用 place，语句结束后从 active_borrows 中移除，
        // 避免借用表只增不减导致 E7002/E7018 误报（见 P4 内存安全检视）。
        let borrow_places: Vec<String> = uses.iter()
            .filter(|u| matches!(u.kind, UseKind::BorrowConst | UseKind::BorrowMut))
            .map(|u| u.place.clone())
            .collect();
        if uses.len() < 2 {
            for place in &borrow_places {
                self.active_borrows.remove(place);
            }
            return;
        }
        for i in 0..uses.len() {
            for j in (i + 1)..uses.len() {
                let a = &uses[i];
                let b = &uses[j];
                if !Self::places_conflict(&a.place, &b.place) {
                    continue;
                }
                let ab = matches!(a.kind, UseKind::BorrowConst | UseKind::BorrowMut);
                let bb = matches!(b.kind, UseKind::BorrowConst | UseKind::BorrowMut);
                if ab && bb {
                    if a.kind == UseKind::BorrowConst && b.kind == UseKind::BorrowConst {
                        continue; // 多只读借用共存（O-7 明确允许）
                    }
                    self.err(
                        "E7002",
                        &b.tok,
                        "O-7",
                        "同一语句内对 `{0}` 有多个借用（至少一个是可变的）",
                        &[&a.place],
                    );
                    return;
                }
                if ab || bb {
                    // 借用期间所有者被 move / 写（O-12）
                    let place = if ab { &a.place } else { &b.place };
                    self.err(
                        "E7004",
                        &b.tok,
                        "O-12",
                        "`{0}` 正在被借用，同一语句内不能移动或写入它",
                        &[place as &dyn std::fmt::Display],
                    );
                    return;
                }
                // Move+Move：状态机已对第二个使用报 E7001，不在此重复
            }
        }
        // 语句结束，从 active_borrows 中移除本语句的借用，避免只增不减
        for place in &borrow_places {
            self.active_borrows.remove(place);
        }
    }

    /// 两个 place 是否指到同一存储：精确相等，或一个是另一个的
    /// 字段/元素前缀（借容器与写元素互斥：`&a` 与 `a[0] = 1` 冲突）。
    fn places_conflict(a: &str, b: &str) -> bool {
        if a == b {
            return true;
        }
        let (short, long) = if a.len() <= b.len() { (a, b) } else { (b, a) };
        long.starts_with(short)
            && matches!(long[short.len()..].chars().next(), Some('.') | Some('['))
    }

    /// 位置键（O-7 借用扫描用）：`x` / `x.f` / `xs[]`——
    /// 根变量名 + 字段/元素链，同根即可能同存储。
    pub fn place_key(&self, e: &ast::EPtr) -> Option<String> {
        match &e.k {
            Expr::AddrOf { operand, .. } => self.place_key(operand),
            Expr::Path { segs, .. } => Some(segs[0].clone()),
            Expr::FieldAccess { recv, name } => {
                self.place_key(recv).map(|b| b + "." + name)
            }
            Expr::Index { recv, .. } => self.place_key(recv).map(|b| b + "[]"),
            _ => None,
        }
    }

    /// `thread(func[, arg])`：在新线程中并发执行 `func(arg)`，返回线程句柄。
    /// `func` 必须是 `func(void*)` 类型（或可隐式转为该签名）。
    /// `arg` 可选，不传时默认传 NULL（0）作为上下文。
    fn call_thread(&mut self, e: &ast::EPtr, args: &[ast::N<ast::Arg>]) -> Ty {
        if args.len() < 1 || args.len() > 2 {
            self.err(
                "E4031",
                &e.tok,
                "文稿 14.1",
                "`thread` 需要 1 或 2 个实参（函数[, 上下文]），得到 {0}",
                &[&args.len()],
            );
            return t_named(DefId::Name("thread"), Vec::new());
        }
        let farg = &args[0].k.expr;
        let errs_before = self.d.error_count;
        let ft = self.check_expr(farg, None);
        if self.d.error_count > errs_before {
            return t_named(DefId::Name("thread"), Vec::new());
        }
        if !matches!(&*ft, TyS::Func(..)) {
            self.err(
                "E4001",
                &farg.tok,
                "文稿 14.1",
                "`thread` 的第一个实参必须是函数类型，得到 {0}",
                &[&self.ts(&ft)],
            );
            return t_named(DefId::Name("thread"), Vec::new());
        }
        // 上下文参数可选：1 个实参时不传 ctx（codegen 会传 NULL/0）。
        if args.len() == 2 {
            // 上下文参数，类型不限，作为 void* 传递；仍需 check_expr 以便
            // 为变量引用设置 res（否则 codegen 回落到源码名，而非 C 变量名 v_x）。
            self.check_expr(&args[1].k.expr, None);
        }
        self.sl(e.id).ckind = Some("thread");
        t_named(DefId::Name("thread"), Vec::new())
    }

    /// `typeof(表达式)`（文稿 11.2）：**编译期常量**，返回实参静态类型的显示名
    /// （`int` / `int8` / `string` / `Dog` / `int[]` / `int?` / `map<string, object>`）。
    /// 不是运行期查询——codegen 直接生成字符串字面量，零运行时开销；
    /// 运行期判别仍走 `match` 类型模式（文稿 5.3），两者不重叠。
    fn call_typeof(&mut self, e: &ast::EPtr, args: &[ast::N<ast::Arg>]) -> Ty {
        if args.len() != 1 {
            self.err(
                "E4031",
                &e.tok,
                "文稿 11.2",
                "`typeof` 需要 1 个实参（表达式），得到 {1}",
                &[&args.len()],
            );
            return t_string();
        }
        let arg = &args[0].k.expr;
        let errs_before = self.d.error_count;
        let t = self.check_expr(arg, None);
        // 实参本身有错时不再追问类型，避免一处误用两条诊断
        if self.d.error_count > errs_before {
            return t_string();
        }
        let name = self.ts(&t);
        self.sl(args[0].id).ty = Some(t);
        self.sl(e.id).ckind = Some("typeof");
        self.sl(e.id).bname = Some(name.clone());
        self.sl(e.id).const_value = Some(ConstVal::Str(name));
        t_string()
    }

    /// `rt_type_tag(v)`：运行期读取值的运行时类型标签 tag，返回 int。
    /// 实参可为任意可装箱类型（标量、数组、map、class 实例等），sema 阶段
    /// 不限制为 object，由 coerce 在 codegen 时自动装箱；codegen 生成
    /// `((ax_box*)(<boxed>))->tag`。不可装箱类型（如 func、void）报 E4001。
    fn call_rt_type_tag(&mut self, e: &ast::EPtr, args: &[ast::N<ast::Arg>]) -> Ty {
        if args.len() != 1 {
            self.err(
                "E4031",
                &e.tok,
                "文稿 11.2",
                "`rt_type_tag` 需要 1 个实参，得到 {1}",
                &[&args.len()],
            );
            return t_int();
        }
        let arg = &args[0].k.expr;
        let errs_before = self.d.error_count;
        let t = self.check_expr(arg, None);
        if self.d.error_count > errs_before {
            return t_int();
        }
        if !crate::types::boxable(&t) {
            self.err(
                "E4001",
                &arg.tok,
                "文稿 11.2",
                "`rt_type_tag` 的实参不可装箱为 object，得到 {0}",
                &[&self.ts(&t)],
            );
            return t_int();
        }
        self.sl(arg.id).ty = Some(t);
        self.sl(e.id).ckind = Some("rt_type_tag");
        t_int()
    }

    /// `free(x)`：显式释放引用型变量持有的堆内存。
    ///
    /// 只接受「引用类型」——数组 / map / object / class 实例。这些类型在赋值与
    /// 传参时按 move 处理（见 `moves` / `is_ref`），同一时刻只有一个主人，
    /// 因此释放是可靠的。`string` 是值语义的只读视图（赋值即浅拷贝，多处别名
    /// 同一块缓冲区），不在此列；标量、struct、指针没有独立堆块，也不在此列。
    ///
    /// 释放后变量置为 Moved：二次使用（含二次 free）报 E7001，从而在编译期
    /// 消除二次释放；循环体内的 free 由两遍检查同样捕获。
    fn call_free(&mut self, e: &ast::EPtr, args: &[ast::N<ast::Arg>]) -> Ty {
        if args.len() != 1 {
            self.err(
                "E4031",
                &e.tok,
                "文稿 11.2",
                "`free` 需要 1 个实参，得到 {1}",
                &[&args.len()],
            );
            return t_void();
        }
        let arg = &args[0].k.expr;
        let name = match &arg.k {
            Expr::Path { segs, .. } if segs.len() == 1 => segs[0].clone(),
            _ => {
                self.err(
                    "E7032",
                    &arg.tok,
                    "O-21",
                    "`free` 只能作用于变量名（不能是表达式、字段或元素）",
                    &[],
                );
                return t_void();
            }
        };
        let _ = self.check_expr(arg, None);
        // W2001：free 已废除，资源随作用域自动释放，无需手动调用。
        // 不再标记 Moved，不再从 active_borrows 移除，也不生成释放代码；
        // 作用域退出时由后端统一 ax_drop/ax_str_free/ax_box_free。
        self.warn(
            "W2001",
            &arg.tok,
            "O-21",
            "`free({0})` 不支持，资源随作用域自动释放，无需手动调用",
            &[&name],
        );
        t_void()
    }

    /// 消费型调用（F-6）：`std.file.close(&f)` 关闭文件后把调用方句柄置 NULL
    /// （C 层 ax_file_close_ref），ax 层同步将实参变量标记为 Moved——后续任何使用
    /// （读、写、再次 close）都在使用点报 E7001，与 `free(x)` 的释放语义对齐。
    /// 入口在 call_func（`mod.f(...)` 经 user_mod_call 到此）；仅识别模块形式，
    /// `f.close()` 成员形式已随本次收口移除。
    fn mark_consumed_args(&mut self, f: usize, args: &[ast::N<ast::Arg>]) {
        let (is_file_close, ref_param) = {
            let fi = &self.funcs[f];
            (
                // name 在联编模式下带模块前缀 mangle（"std.file__close"），
                // 兼容裸名 "close" 两种注册形态
                fi.module == "std.file" && (fi.name == "close" || fi.name == "std.file__close"),
                fi.params.first().map(|p| p.2.is_some()).unwrap_or(false),
            )
        };
        if !is_file_close || !ref_param {
            return;
        }
        if let Some(a) = args.first() {
            if !a.k.borrow {
                // ref 形参签名下漏写 `&` 会在实参类型检查时报错，此处不重复
                return;
            }
            // `&x` 在 parse 阶段已包装为 Expr::AddrOf，此处解包后再匹配 Path
            let inner = match &a.k.expr.k {
                Expr::AddrOf { operand, .. } => operand.as_ref(),
                _ => &a.k.expr,
            };
            if let Expr::Path { segs, .. } = &inner.k {
                if segs.len() == 1 {
                    let name = segs[0].clone();
                    if let Some(v) = self.lookup_var(&name) {
                        v.borrow_mut().state = VarState::Moved;
                    } else if let Some(g) = self.globals.get(&name) {
                        g.borrow_mut().state = VarState::Moved;
                    }
                }
            }
        }
    }

    /// `panic(msg)`：运行时不可恢复错误（P1-2）。打印 trap 信息后以退出码 2 终止。
    /// C 层调 ax_trap(R_PANIC, ...)（_Noreturn）。实参必须是 string。
    fn call_panic(&mut self, e: &ast::EPtr, args: &[ast::N<ast::Arg>]) -> Ty {
        if args.len() != 1 {
            self.err(
                "E4001",
                &e.tok,
                "文稿 14",
                "`panic` 需要 1 个 string 实参，得到 {1} 个",
                &[&"panic", &args.len().to_string()],
            );
            if !args.is_empty() {
                self.check_expr(&args[0].k.expr, None);
            }
            return t_void();
        }
        let t = self.check_expr(&args[0].k.expr, Some(&t_string()));
        if !matches!(&*t, TyS::Str) {
            self.err(
                "E4001",
                &args[0].tok,
                "文稿 14",
                "`panic` 实参必须是 string，得到 {0}",
                &[&self.ts(&t)],
            );
        }
        self.sl(e.id).ckind = Some("panic");
        t_void()
    }

    /// `recover()`：仅在 `defer` 调用链内合法（P6-P2-T2）。
    /// 返回当前 panic 消息（`string`），并清除 panic 状态；
    /// 若无 panic 发生，返回空字符串 `""`。
    /// 在 defer 外调用报 E6002。
    fn call_recover(&mut self, e: &ast::EPtr, args: &[ast::N<ast::Arg>]) -> Ty {
        if !args.is_empty() {
            self.err(
                "E4001",
                &e.tok,
                "文稿 14",
                "`recover` 不接受实参，得到 {1} 个",
                &[&"recover", &args.len().to_string()],
            );
            return t_string();
        }
        if self.in_defer == 0 {
            self.err(
                "E6002",
                &e.tok,
                "文稿 14",
                "`recover` 只能在 `defer` 调用链内使用",
                &[],
            );
            return t_string();
        }
        self.sl(e.id).ckind = Some("recover");
        t_string()
    }

    /// `unreachable()`：标记逻辑上不可达的分支；运行到达即 trap（P1-2）。
    fn call_unreachable(&mut self, e: &ast::EPtr, args: &[ast::N<ast::Arg>]) -> Ty {
        if !args.is_empty() {
            self.err(
                "E4001",
                &e.tok,
                "文稿 14",
                "`unreachable` 不接受实参，得到 {1} 个",
                &[&"unreachable", &args.len().to_string()],
            );
        }
        self.sl(e.id).ckind = Some("unreachable");
        t_void()
    }

    /// 可释放类型判据：数组 / map / object / class 实例 / string。
    /// string 由运行时的"自有缓冲区登记表"兜底：释放字面量或视图时
    /// ax_str_free 退化为空操作，绝不会 free 错内存、也不会二次释放。
    pub fn freeable_ty(&self, t: &Ty) -> bool {
        match &**t {
            TyS::Str | TyS::Array(..) | TyS::Map(..) | TyS::Object => true,
            TyS::Named(DefId::Id(id), _) => self
                .typedefs
                .get(*id as usize)
                .map_or(false, |d| d.kind == "class"),
            _ => false,
        }
    }

    /// 从字符串字面量表达式中提取纯文本内容。仅支持单段且无插值的字面量，
    /// 如 `"len"`、`"tag"`。带插值的字符串（如 `format!("{}", x)`）返回 None。
    fn extract_str_lit(e: &ast::EPtr) -> Option<String> {
        match &e.k {
            Expr::StrLit { parts } => {
                if parts.len() == 1 {
                    match &parts[0] {
                        crate::frontend::ast::SPart::Text(s) => Some(s.clone()),
                        _ => None,
                    }
                } else {
                    None
                }
            }
            _ => None,
        }
    }

    /// 根据 ax 类型和字段名，推断运行时结构体字段的 ax 类型。
    /// 用于 `c_field`/`c_field_ptr`：当用户未显式指定返回类型时，从 struct 定义
    /// 或运行时结构体布局中推断字段类型。
    fn rt_struct_field_type(&self, obj_ty: &Ty, field: &str) -> Option<Ty> {
        match &**obj_ty {
            // ax_arr: { int64_t len, cap; void* data; }
            TyS::Array(_, None) | TyS::Slice(_) => match field {
                "len" | "cap" => Some(t_int()),
                "data" => Some(t_ptr(t_void())),
                _ => None,
            },
            // ax_map: { int64_t len, cap; ax_mentry* entries; ... }
            TyS::Map(_, _) => match field {
                "len" | "cap" => Some(t_int()),
                "entries" => Some(t_ptr(t_ptr(t_void()))),
                _ => None,
            },
            // ax_box: { uint32_t tag; int64_t size; void* payload; }
            TyS::Object => match field {
                "tag" => Some(t_int_b(32, false)),
                "size" => Some(t_int()),
                "payload" => Some(t_ptr(t_void())),
                _ => None,
            },
            // 用户定义的 struct：从 typedef 查找字段
            TyS::Named(DefId::Id(did), _) => {
                let td = &self.typedefs[*did as usize];
                if td.kind == "struct" {
                    for (_i, (fname, fty, _, _)) in td.fields.iter().enumerate() {
                        if fname == field {
                            return Some(fty.clone());
                        }
                    }
                }
                None
            }
            _ => None,
        }
    }

    /// `c_field(obj, field_name)`：读取结构体字段值，返回字段类型。
    /// 仅在 `unsafe` 块中可用。
    fn call_c_field(&mut self, e: &ast::EPtr, args: &[ast::N<ast::Arg>], expected: Option<&Ty>) -> Ty {
        if self.unsafe_depth == 0 {
            self.err(
                "E7013",
                &e.tok,
                "文稿 11.2",
                "`c_field` 只能在 `unsafe` 块中使用",
                &[],
            );
            return t_int();
        }
        if args.len() != 2 {
            self.err(
                "E4031",
                &e.tok,
                "文稿 11.2",
                "`c_field` 需要 2 个实参：(obj, field_name)，得到 {1}",
                &[&args.len()],
            );
            return t_int();
        }
        let obj = &args[0].k.expr;
        let field_arg = &args[1].k.expr;
        let field = match Self::extract_str_lit(field_arg) {
            Some(f) => f,
            None => {
                self.err(
                    "E4031",
                    &field_arg.tok,
                    "文稿 11.2",
                    "`c_field` 的字段名必须是字符串字面量（如 `\"len\"`）",
                    &[],
                );
                return t_int();
            }
        };
        let ot = self.check_expr(obj, None);
        if self.d.error_count > 0 {
            return t_int();
        }
        // 先提取字段归属信息（在 ot 被移入 slot 之前）
        let field_owner = match &*ot {
            TyS::Named(DefId::Id(did), _) => Some(*did),
            _ => None,
        };
        let field_idx = match &*ot {
            TyS::Named(DefId::Id(did), _) => {
                let td = &self.typedefs[*did as usize];
                td.fields.iter().position(|(f, _, _, _)| f == &field).map_or(0, |i| i as u32)
            }
            _ => 0,
        };
        // 确定返回类型：优先使用 expected；否则从 struct 字段推断
        let ret_ty = expected.cloned().or_else(|| self.rt_struct_field_type(&ot, &field));
        let ret_ty = ret_ty.unwrap_or_else(|| t_object());
        self.sl(obj.id).ty = Some(ot);
        self.sl(e.id).ty = Some(ret_ty.clone());
        self.sl(e.id).ckind = Some("c_field");
        self.sl(e.id).field_owner = field_owner;
        self.sl(e.id).field_idx = field_idx;
        ret_ty
    }

    /// `c_field_ptr(obj, field_name)`：读取结构体字段的指针，返回 `T*`。
    /// 仅在 `unsafe` 块中可用。
    fn call_c_field_ptr(&mut self, e: &ast::EPtr, args: &[ast::N<ast::Arg>], expected: Option<&Ty>) -> Ty {
        if self.unsafe_depth == 0 {
            self.err(
                "E7013",
                &e.tok,
                "文稿 11.2",
                "`c_field_ptr` 只能在 `unsafe` 块中使用",
                &[],
            );
            return t_int();
        }
        if args.len() != 2 {
            self.err(
                "E4031",
                &e.tok,
                "文稿 11.2",
                "`c_field_ptr` 需要 2 个实参：(obj, field_name)，得到 {1}",
                &[&args.len()],
            );
            return t_int();
        }
        let obj = &args[0].k.expr;
        let field_arg = &args[1].k.expr;
        let field = match Self::extract_str_lit(field_arg) {
            Some(f) => f,
            None => {
                self.err(
                    "E4031",
                    &field_arg.tok,
                    "文稿 11.2",
                    "`c_field_ptr` 的字段名必须是字符串字面量（如 `\"len\"`）",
                    &[],
                );
                return t_int();
            }
        };
        let ot = self.check_expr(obj, None);
        if self.d.error_count > 0 {
            return t_int();
        }
        // 先提取字段归属信息（在 ot 被移入 slot 之前）
        let field_owner = match &*ot {
            TyS::Named(DefId::Id(did), _) => Some(*did),
            _ => None,
        };
        let field_idx = match &*ot {
            TyS::Named(DefId::Id(did), _) => {
                let td = &self.typedefs[*did as usize];
                td.fields.iter().position(|(f, _, _, _)| f == &field).map_or(0, |i| i as u32)
            }
            _ => 0,
        };
        let elem_ty = match expected {
            Some(et) => match &**et {
                TyS::Ptr(inner) => inner.clone(),
                _ => et.clone(),
            },
            None => self.rt_struct_field_type(&ot, &field).unwrap_or_else(|| t_object()),
        };
        let ret_ty = t_ptr(elem_ty.clone());
        self.sl(obj.id).ty = Some(ot);
        self.sl(e.id).ty = Some(ret_ty.clone());
        self.sl(e.id).ckind = Some("c_field_ptr");
        self.sl(e.id).field_owner = field_owner;
        self.sl(e.id).field_idx = field_idx;
        ret_ty
    }

    /// `c_offset(ptr, offset)`：指针偏移访问，返回 `T*`（指向偏移后地址的指针）。
    /// 仅在 `unsafe` 块中可用。
    fn call_c_offset(&mut self, e: &ast::EPtr, args: &[ast::N<ast::Arg>], expected: Option<&Ty>) -> Ty {
        if self.unsafe_depth == 0 {
            self.err(
                "E7013",
                &e.tok,
                "文稿 11.2",
                "`c_offset` 只能在 `unsafe` 块中使用",
                &[],
            );
            return t_int();
        }
        if args.len() != 2 {
            self.err(
                "E4031",
                &e.tok,
                "文稿 11.2",
                "`c_offset` 需要 2 个实参：(ptr, offset)，得到 {1}",
                &[&args.len()],
            );
            return t_int();
        }
        let ptr = &args[0].k.expr;
        let offset = &args[1].k.expr;
        let pt = self.check_expr(ptr, None);
        let ot = self.check_expr(offset, None);
        if self.d.error_count > 0 {
            return t_int();
        }
        // ptr 必须是 Ptr(T) 类型
        let inner = match &*pt {
            TyS::Ptr(inner) => inner.clone(),
            _ => {
                self.err(
                    "E4001",
                    &ptr.tok,
                    "文稿 11.2",
                    "`c_offset` 的第 1 个实参必须是指针类型，得到 {0}",
                    &[&self.ts(&pt)],
                );
                return t_int();
            }
        };
        // offset 必须是 int 类型
        if !matches!(&*ot, TyS::Int(..)) {
            self.err(
                "E4001",
                &offset.tok,
                "文稿 11.2",
                "`c_offset` 的第 2 个实参必须是 int 类型，得到 {0}",
                &[&self.ts(&ot)],
            );
            return t_int();
        }
        // 确定返回类型：如果 expected 已经是 Ptr(T)，直接使用；否则从 ptr 推断
        let ret_ty = match expected {
            Some(et) => match &**et {
                TyS::Ptr(inner) => et.clone(),
                _ => t_ptr(inner.clone()),
            },
            None => t_ptr(inner.clone()),
        };
        self.sl(ptr.id).ty = Some(pt);
        self.sl(offset.id).ty = Some(ot);
        self.sl(e.id).ty = Some(ret_ty.clone());
        self.sl(e.id).ckind = Some("c_offset");
        ret_ty
    }

    /// `ptr_cast<T*>(addr)`：从整数地址构造指针（P0）。
    /// `ptr_cast<int>(ptr)`：指针转回整数（P3-B）。
    /// - 类型实参 T* 必须是指针类型（Ptr(inner)），值实参必须是整数类型 → 返回 Ptr(inner)
    /// - 类型实参是整数类型，值实参必须是指针类型（Ptr(inner)） → 返回整数类型
    /// - 需在 `unsafe` 块中使用（unsafe_depth > 0），否则报 E7013
    fn call_ptr_cast(
        &mut self,
        e: &ast::EPtr,
        args: &[ast::N<ast::Arg>],
        targs: &[ast::TPtr],
        expected: Option<&Ty>,
    ) -> Ty {
        if self.unsafe_depth == 0 {
            self.err(
                "E7013",
                &e.tok,
                "文稿 11.2",
                "`ptr_cast` 只能在 `unsafe` 块中使用",
                &[],
            );
            return t_int();
        }
        if targs.len() != 1 {
            self.err(
                "E4031",
                &e.tok,
                "文稿 11.2",
                "`ptr_cast` 需要 1 个类型实参，得到 {0}",
                &[&targs.len()],
            );
            return t_int();
        }
        if args.len() != 1 {
            self.err(
                "E4031",
                &e.tok,
                "文稿 11.2",
                "`ptr_cast` 需要 1 个值实参，得到 {0}",
                &[&args.len()],
            );
            return t_int();
        }
        // 解析目标类型
        let target_ty = self.resolve_type(&targs[0]);
        // 模式 1：ptr_cast<T*>(int) → Ptr(T)（整数→指针）
        let is_ptr_target = matches!(&*target_ty, TyS::Ptr(_));
        // 模式 2：ptr_cast<int>(ptr) → int（指针→整数）
        let is_int_target = is_int(&target_ty);
        if !is_ptr_target && !is_int_target {
            self.err(
                "E4001",
                &e.tok,
                "文稿 11.2",
                "`ptr_cast` 的类型实参必须是指针类型（如 `uint16*`）或整数类型（如 `int`），得到 {0}",
                &[&self.ts(&target_ty)],
            );
            return t_int();
        }
        let addr = &args[0].k.expr;
        let at = self.check_expr(addr, None);
        if self.d.error_count > 0 {
            return t_int();
        }
        match (is_ptr_target, is_int_target) {
            (true, false) => {
                // 模式 1：值实参必须是整数
                if !is_int(&at) {
                    self.err(
                        "E4001",
                        &addr.tok,
                        "文稿 11.2",
                        "`ptr_cast<T*>` 的值实参必须是整数类型（地址），得到 {0}",
                        &[&self.ts(&at)],
                    );
                    return t_int();
                }
                self.sl(addr.id).ty = Some(at);
                self.sl(e.id).ty = Some(target_ty.clone());
                self.sl(e.id).ckind = Some("ptr_cast");
                let ret = match expected {
                    Some(et) if matches!(&**et, TyS::Ptr(_)) => et.clone(),
                    _ => target_ty,
                };
                ret
            }
            (false, true) => {
                // 模式 2：值实参必须是指针
                if !matches!(&*at, TyS::Ptr(_)) {
                    self.err(
                        "E4001",
                        &addr.tok,
                        "文稿 11.2",
                        "`ptr_cast<int>` 的值实参必须是指针类型，得到 {0}",
                        &[&self.ts(&at)],
                    );
                    return t_int();
                }
                self.sl(addr.id).ty = Some(at);
                self.sl(e.id).ty = Some(target_ty.clone());
                self.sl(e.id).ckind = Some("ptr_cast_ptr_to_int");
                // 如果 expected 已经是整数类型，直接使用；否则以推断的 target_ty 为准
                let ret = match expected {
                    Some(et) if is_int(et) => et.clone(),
                    _ => target_ty,
                };
                ret
            }
            _ => unreachable!(),
        }
    }

    /// `is(T == Type)` / `is(T : Interface)` / `is(typeof(Expr) == Type)`：编译期类型查询，
    /// 返回 bool 常量，零运行期代价。
    fn check_is_type(&mut self, e: &ast::EPtr) -> Ty {
        let (kind, ty_node, target_node, expr_node, iface_path) = match &e.k {
            Expr::IsType { kind, ty, target, expr, interface } => {
                (kind.clone(), ty.clone(), target.clone(), expr.clone(), interface.clone())
            }
            _ => return t_bool(),
        };

        let result = match kind {
            IsTypeKind::Eq => {
                let lt = self.resolve_type(ty_node.as_ref().unwrap());
                let rt = self.resolve_type(target_node.as_ref().unwrap());
                // Ty = Rc<TyS>，必须解引用后比较 TyS 的值，否则指针永远不相等
                ConstVal::Bool(*lt == *rt)
            }
            IsTypeKind::Impl => {
                let lt = self.resolve_type(ty_node.as_ref().unwrap());
                let iface_name = iface_path.as_ref().unwrap().join(".");
                // 查找 interface 定义，检查 lt 是否实现了该 interface
                let mut found = false;
                if let Some(d) = self.lookup_type_name(&iface_name, &e.tok) {
                    let td = &self.typedefs[d as usize];
                    if td.kind == "interface" {
                        if let TyS::Named(DefId::Id(src), _) = &*lt {
                            found = self.implements(*src, d);
                        }
                    }
                }
                ConstVal::Bool(found)
            }
            IsTypeKind::TypeofEq => {
                // `is(typeof(x) == Type)`：先求值确保槽被填充，再读取 typeof 的 const_value（类型名字符串）
                // 注意：parse_is_expr 已把 typeof(...) 包裹剥掉，expr_node 是内层表达式 x；
                // const_value 通常为空，回退到直接用 x 的静态类型名。
                let expr = expr_node.as_deref().unwrap();
                let et = self.check_expr(expr_node.as_ref().unwrap(), None);
                let const_value = self.sl(expr.id).const_value.clone();
                let type_name = if let Some(ConstVal::Str(s)) = &const_value {
                    s.clone()
                } else {
                    self.ts(&et)
                };
                let rt = self.resolve_type(target_node.as_ref().unwrap());
                let rt_name = self.ts(&rt);
                ConstVal::Bool(type_name == rt_name)
            }
            IsTypeKind::IsAs => {
                // `is x as Type`：若 x 的静态类型是联合且包含目标类型，则是运行时窄化：
    // 记录目标类型及其在联合成员中的索引，供 codegen 生成 tag 检查，供 cond_narrow 记录分支窄化。
    // 否则回退到编译期值比较（相同类型为 true，不同为 false）。
    let et = self.check_expr(expr_node.as_ref().unwrap(), None);
    let rt = self.resolve_type(target_node.as_ref().unwrap());
    if let TyS::Union(members) = &*et {
        if let Some(i) = members.iter().position(|m| **m == *rt) {
            let s = self.sl(e.id);
            s.is_union_narrow = Some((rt.clone(), i as u32));
            s.scrut_ty = Some(et.clone());
            // 不设 const_value，由 codegen 生成运行时 tag 检查
            return t_bool();
        }
    }
    ConstVal::Bool(*et == *rt)
}
        };

        self.sl(e.id).ty = Some(t_bool());
        self.sl(e.id).const_value = Some(result);
        t_bool()
    }

    /// `print` / `println`（文稿 11.2）：签名是 `void print(string)`，但允许
    /// 「可直接插值的单个值」直接传——语义等价于 `print("{x}")`，只是省掉花括号。
    /// 仍然只有一种格式化能力（插值），占位符与多实参依旧不支持。
    /// `print` / `println`（以及等价入口 `fmt.print` / `fmt.println`）。
    ///
    /// 文稿 11.2（0.0.27 起）：**多实参合法**，实参之间以一个空格分隔输出
    /// （FreeBASIC 风格的方便写法；分隔符固定为空格，写死在规则里就不再"没约定就不猜"）。
    /// 每个实参独立走原先单实参的规则：string 直接输出、可插值的值按插值显示、
    /// 复合类型（数组/map/元组等）仍报 E4001。0 个实参合法（`println()` 打印一个空行）。
    pub(crate) fn call_print(
        &mut self,
        e: &ast::EPtr,
        args: &[ast::N<ast::Arg>],
        name: &str,
    ) -> Ty {
        for a in args {
            if a.k.borrow {
                // `print(&x)` 沿用旧路径：按 string 强转
                let t = self.check_expr(&a.k.expr, None);
                if matches!(&*t, TyS::Str) {
                    self.sl(a.k.expr.id).ty = Some(t);
                } else {
                    self.coerce(&a.k.expr, &t_string(), "实参");
                }
                continue;
            }
            let errs_before = self.d.error_count;
            let t = self.check_expr(&a.k.expr, None);
            // 实参本身有错（E3003 等）时不再追问类型，避免一处误用两条诊断
            if self.d.error_count > errs_before {
                continue;
            }
            if matches!(&*t, TyS::Str) {
                // 常规形态：本来就是字符串，直接输出
                self.sl(a.k.expr.id).ty = Some(t);
                continue;
            }
            let interpable = !matches!(&*t, TyS::Object | TyS::Void)
                && (interp_supported(&t) || self.implements_printable(&t));
            if interpable {
                // 非 string 但可插值：标在实参节点上，codegen 按 `"{x}"` 拼串输出
                self.sl(a.k.expr.id).ty = Some(t);
                self.sl(a.k.expr.id).interp_arg = true;
                continue;
            }
            self.err(
                "E4001",
                &a.tok,
                "文稿 11.2",
                "`{0}` 的实参必须是 string，或能直接插值的值（数字 / 布尔 / 字符串 / 枚举 / 实现了 Printable 的类），得到 {1}",
                &[&name, &self.ts(&t)],
            );
        }
        self.sl(e.id).ckind = Some("builtin");
        // `fmt.print` / `fmt.println` / `fmt.printf` 与 `print` / `println` 同实现，codegen 按小写基名分派
        let base = match name {
            "fmt.print" => "print",
            "fmt.println" => "println",
            "fmt.printf" => "printf",
            other => other,
        };
        self.sl(e.id).bname = Some(base.to_string());
        t_void()
    }

    /// `readFile(path: string) -> string` / `writeFile(path: string, content: string) -> int`
    /// 内建全局函数，无需 import std.io，直接调用 axrt C 原语 ax_read_file / ax_file_write_all。
    fn call_file_rw(&mut self, e: &ast::EPtr, args: &[ast::N<ast::Arg>], name: &str) -> Ty {
        match name {
            "readFile" => {
                // readFile(path: string) -> string
                if args.len() != 1 {
                    self.err("E4031", &e.tok, "N-20", "`readFile` 需要 1 个实参，得到 {0}", &[&args.len()]);
                } else {
                    let t = self.check_expr(&args[0].k.expr, None);
                    if !matches!(&*t, TyS::Str) {
                        self.coerce(&args[0].k.expr, &t_string(), "readFile 路径实参");
                    }
                }
                self.sl(e.id).ckind = Some("builtin");
                self.sl(e.id).bname = Some("readFile".to_string());
                t_string()
            }
            "writeFile" => {
                // writeFile(path: string, content: string) -> int
                if args.len() != 2 {
                    self.err("E4031", &e.tok, "N-20", "`writeFile` 需要 2 个实参，得到 {0}", &[&args.len()]);
                } else {
                    let t0 = self.check_expr(&args[0].k.expr, None);
                    if !matches!(&*t0, TyS::Str) {
                        self.coerce(&args[0].k.expr, &t_string(), "writeFile 路径实参");
                    }
                    let t1 = self.check_expr(&args[1].k.expr, None);
                    if !matches!(&*t1, TyS::Str) {
                        self.coerce(&args[1].k.expr, &t_string(), "writeFile 内容实参");
                    }
                }
                self.sl(e.id).ckind = Some("builtin");
                self.sl(e.id).bname = Some("writeFile".to_string());
                t_int()
            }
            _ => t_void(),
        }
    }

    /// `readln()` -> string / `readf()` -> string / `readInt()` -> int
    /// 内建控制台输入，无需 import std.io。
    /// - readln()：读取一整行（不含换行），EOF 返回空字符串
    /// - readf()：读取下一个空白分隔 token（跳过前导空白），EOF 返回空字符串
    /// - readInt()：读取并解析为 int，失败返回 0
    fn call_console(&mut self, e: &ast::EPtr, args: &[ast::N<ast::Arg>], name: &str) -> Ty {
        match name {
            "readln" => {
                // readln() -> string
                if args.len() != 0 {
                    self.err("E4031", &e.tok, "N-20", "`readln` 需要 0 个实参，得到 {0}", &[&args.len()]);
                }
                self.sl(e.id).ckind = Some("builtin");
                self.sl(e.id).bname = Some("readln".to_string());
                t_string()
            }
            "readf" => {
                // readf() -> string
                if args.len() != 0 {
                    self.err("E4031", &e.tok, "N-20", "`readf` 需要 0 个实参，得到 {0}", &[&args.len()]);
                }
                self.sl(e.id).ckind = Some("builtin");
                self.sl(e.id).bname = Some("readf".to_string());
                t_string()
            }
            "readInt" => {
                // readInt() -> int
                if args.len() != 0 {
                    self.err("E4031", &e.tok, "N-20", "`readInt` 需要 0 个实参，得到 {0}", &[&args.len()]);
                }
                self.sl(e.id).ckind = Some("builtin");
                self.sl(e.id).bname = Some("readInt".to_string());
                t_int()
            }
            _ => t_void(),
        }
    }

    /// `printf(format: string, s: string) -> void`
    /// 内建全局函数，无需 import std.log，直接调用 axrt C 原语 ax_log_printf。
    /// 格式串中的 %s 占位符由 ax_log_printf 在 C 层替换为第二个参数。
    /// 支持 1 个实参（纯格式串输出）或 2 个实参（格式串 + 参数值）。
    fn call_printf(&mut self, e: &ast::EPtr, args: &[ast::N<ast::Arg>]) -> Ty {
        // printf(format: string[, s: string]) -> void
        if args.len() < 1 || args.len() > 2 {
            self.err("E4031", &e.tok, "N-20", "`printf` 需要 1 或 2 个实参，得到 {0}", &[&args.len()]);
        } else {
            let t0 = self.check_expr(&args[0].k.expr, None);
            if !matches!(&*t0, TyS::Str) {
                self.coerce(&args[0].k.expr, &t_string(), "printf 格式串实参");
            }
            if args.len() == 2 {
                let t1 = self.check_expr(&args[1].k.expr, None);
                if !matches!(&*t1, TyS::Str) {
                    self.coerce(&args[1].k.expr, &t_string(), "printf 内容实参");
                }
            }
        }
        self.sl(e.id).ckind = Some("builtin");
        self.sl(e.id).bname = Some("printf".to_string());
        t_void()
    }

    /// `read() -> string`
    /// 内建全局函数，无需 import std.io，从 stdin 一次性读取全部内容直到 EOF。
    fn call_read(&mut self, e: &ast::EPtr, args: &[ast::N<ast::Arg>]) -> Ty {
        // read() -> string
        if args.len() != 0 {
            self.err("E4031", &e.tok, "N-20", "`read` 需要 0 个实参，得到 {0}", &[&args.len()]);
        }
        self.sl(e.id).ckind = Some("builtin");
        self.sl(e.id).bname = Some("read".to_string());
        t_string()
    }

    fn call_plain(
        &mut self,
        e: &ast::EPtr,
        args: &[ast::N<ast::Arg>],
        name: &str,
        ptypes: Vec<Ty>,
        ret: Ty,
    ) -> Ty {
        self.check_call_args(args, Some(&ptypes), None, e.id);
        if args.len() != ptypes.len() {
            self.err("E4031", &e.tok, "N-20", "`{0}` 需要 {1} 个实参，得到 {2}", &[&name, &ptypes.len(), &args.len()]);
        }
        self.sl(e.id).ckind = Some("builtin");
        self.sl(e.id).bname = Some(name.to_string());
        ret
    }

    fn call_ok_fail(&mut self, e: &ast::EPtr, args: &[ast::N<ast::Arg>], which: &str) -> Ty {
        if !self.in_result && !self.in_main {
            self.err("E6010", &e.tok, "文稿 10.1", "`{0}(...)` 只能用于返回 result<...> 的函数内（main 除外）", &[&which]);
        }
        if which == "ok" {
            if args.len() != 1 {
                self.err("E4031", &e.tok, "文稿 10.1", "`ok` 需要 1 个实参", &[]);
                return t_result(t_object());
            }
            let t = self.check_expr(&args[0].k.expr, None);
            self.sl(e.id).ckind = Some("ok");
            return t_result(t);
        }
        if args.len() != 1 {
            self.err("E4031", &e.tok, "文稿 10.1", "`fail` 需要 1 个实参", &[]);
            return t_result(t_object());
        }
        let t = self.check_expr(&args[0].k.expr, None);
        if t != t_error() {
            self.err("E4001", &args[0].k.expr.tok, "文稿 10.1", "`fail` 的实参必须是 error，得到 {0}", &[&self.ts(&t)]);
        }
        self.sl(e.id).ckind = Some("fail");
        let inner = match self.current_func {
            Some(f) if matches!(&*self.funcs[f].ret, TyS::Result(_)) => {
                match &*self.funcs[f].ret {
                    TyS::Result(i) => i.clone(),
                    _ => t_object(),
                }
            }
            _ => t_object(),
        };
        t_result(inner)
    }

    pub(crate) fn call_func(
        &mut self,
        e: &ast::EPtr,
        f: usize,
        args: &[ast::N<ast::Arg>],
        callee_targs: &[ast::TPtr],
    ) -> Ty {
        let fi = &self.funcs[f];
        let fname = fi.name.clone();
        let generics = fi.generics.clone();
        // pure / notthrow：从 attrs 查询，不再读取独立 bool 字段。
        let is_pure = fi.attrs.iter().any(|a| a.name == "pure");
        let _is_nothrow = fi.attrs.iter().any(|a| a.name == "nothrow");
        // pure 函数内不能调用非纯函数
        if let Some(cur_f) = self.current_func {
            if self.funcs[cur_f].attrs.iter().any(|a| a.name == "pure") && !is_pure {
                let cur_name = self.funcs[cur_f].name.clone();
                self.err("E6015", &e.tok, "文稿 10.1", "`pure` 函数 `{0}` 不能调用非纯函数 `{1}`", &[&cur_name, &fname]);
            }
        }
        let mut generic_args: Vec<Ty> = Vec::new();
        // 推断失败（E4037）时不做实例化——object 兜底实参不该生成实例
        let mut infer_failed = false;
        // 推断路径下实参先按无期望类型预查一遍（infer_generics 依赖实参类型，
        // 而主循环的 check_expr 用替换后的形参类型作期望——顺序必须如此）
        let mut prechecked = false;
        if !callee_targs.is_empty() {
            if callee_targs.len() != generics.len() {
                self.err("E4035", &e.tok, "G-1", "`{0}` 需要 {1} 个类型实参", &[&fname, &generics.len()]);
            }
            let mut subst: HashMap<String, Ty> = HashMap::new();
            for ((g, _), a) in generics.iter().zip(callee_targs.iter()) {
                // 泛型函数的显式实参（`id<void>(1)`）同样是值位置
                let at = self.resolve_type(a);
                let at = self.void_targ_fallback(&at, &a.tok);
                subst.insert(g.clone(), at);
            }
            if !self.check_generic_constraints(&generics, &subst, &e.tok) {
                // 约束不满足：不实例化（E4036 已报），调用点按未实例化处理
                self.sl(e.id).ckind = Some("func");
                self.sl(e.id).func = Some(f);
                return t_object();
            }
            generic_args = generics
                .iter()
                .map(|(g, _)| subst.get(g).cloned().unwrap_or_else(t_object))
                .collect();
        } else if !generics.is_empty() {
            let mut arg_tys: Vec<Ty> = Vec::with_capacity(args.len());
            for a in args {
                // 匿名函数没有目标类型就报 E4043：推断期还没有形参类型可当
                // 期望，跳过它，留到主循环按替换后的形参类型检查
                if matches!(a.k.expr.k, Expr::AnonFunc { .. }) {
                    arg_tys.push(t_object());
                    continue;
                }
                arg_tys.push(self.check_expr(&a.k.expr, None));
            }
            match self.infer_generics(f, &arg_tys) {
                None => {
                    self.err("E4037", &e.tok, "T-16", "无法推断 `{0}` 的类型实参，请显式写 `{1}<...>(...)`", &[&fname, &fname]);
                    generic_args = vec![t_object(); generics.len()];
                    infer_failed = true;
                }
                Some(inf) => {
                    generic_args = inf;
                    let subst: HashMap<String, Ty> = generics
                        .iter()
                        .zip(generic_args.iter())
                        .map(|((g, _), t)| (g.clone(), t.clone()))
                        .collect();
                    if !self.check_generic_constraints(&generics, &subst, &e.tok) {
                        self.sl(e.id).ckind = Some("func");
                        self.sl(e.id).func = Some(f);
                        return t_object();
                    }
                }
            }
            prechecked = true;
        }
        self.sl(e.id).generic_args = generic_args.clone();
        // 参数替换
        let mut params = self.funcs[f].params.clone();
        let f_varargs = self.funcs[f].varargs;
        let f_pack = self.funcs[f].varargs_pack;
        let mut ret;
        if !generics.is_empty() && !generic_args.is_empty() {
            let subst: HashMap<String, Ty> = generics
                .iter()
                .zip(generic_args.iter())
                .map(|((g, _), t)| (g.clone(), t.clone()))
                .collect();
            params = params
                .into_iter()
                .map(|(n, t, b)| {
                    let t2 = self.subst_ty(&t, &subst);
                    (n, self.concretize(&t2, &e.tok), b)
                })
                .collect();
            let r2 = self.subst_ty(&self.funcs[f].ret, &subst);
            ret = self.concretize(&r2, &e.tok);
        } else {
            ret = self.funcs[f].ret.clone();
            // collect() 阶段：register_func 先用 t_void() 占位，真实返回类型在 resolve_decls 解析。
            // 若仍是 void 占位，回退到 func_ret_ast 中记录的原始 AST 重解析，
            // 以便 `var t = time.now()` 等类型推断能得到真实返回类型（如 time 而非 void）。
            if matches!(&*ret, TyS::Void) {
                if let Some(ret_ast) = self.func_ret_ast.get(&f) {
                    ret = self.resolve_type(ret_ast);
                }
            }
        }
        // —— 单态化（GAP 泛型 #1，GX-01/02/09）：每个 (函数, 类型实参) 组合
        // 生成一份 FuncInfo 实例（参数/返回已替换、体共享 AST），实例体在
        // drain_insts 里按具体类型重查；调用点指向实例，codegen 只生成实例。
        let mut target_f = f;
        if !generics.is_empty() && !generic_args.is_empty() && !infer_failed {
            let mangle = self.mangle_inst(&fname, &generic_args);
            if let Some(&inst) = self.inst_registry.get(&mangle) {
                target_f = inst;
            } else {
                let depth = self.cur_gdepth + 1;
                // 深度超限：报一次 E4038，实例照常物化（签名具体、调用点类型
                // 正确、后续收敛不级联），只是不再查它的函数体
                let check_body = depth <= 64;
                if !check_body && !self.depth_err_reported {
                    self.err(
                        "E4038",
                        &e.tok,
                        "T-37",
                        "泛型实例化递归超过 64 层：`{0}`",
                        &[&mangle],
                    );
                    self.depth_err_reported = true;
                }
                if self.inst_registry.contains_key(&mangle) {
                    target_f = self.inst_registry[&mangle];
                } else {
                    let fi = &self.funcs[f];
                    let inst_fi = crate::sema::FuncInfo {
                fn_attrs: None,
                        ctor_init: None,
                        name: fi.name.clone(),
                        tok: fi.tok.clone(),
                        module: fi.module.clone(),
                        owner: fi.owner,
                        params: params.clone(),
                        param_defaults: fi.param_defaults.clone(),
                        ret: ret.clone(),
                        generics: Vec::new(),
                        vis: fi.vis.clone(),
                        method_kind: fi.method_kind,
                        is_nogc: fi.is_nogc,
                        is_deprecated: fi.is_deprecated,
                        body: fi.body,
                        implicit: false,
                        gdepth: depth,
                        mangle: Some(mangle.clone()),
                        is_extension: fi.is_extension,
                        is_extern: fi.is_extern,
                        attrs: fi.attrs.clone(),
                        parent: None,
                        nested: BTreeMap::new(),
                        varargs: fi.varargs,
                        varargs_pack: fi.varargs_pack,
                        acc_transform: None,
                        multi_rec_transform: None,
                        mutual_rec_transform: None,
                    };
                    let inst = self.funcs.len();
                    self.funcs.push(inst_fi);
                    let iid = self.next_inst;
                    self.next_inst += 1;
                    self.inst_registry.insert(mangle, inst);
                    self.inst_slot_of.insert(inst, iid);
                    let env: HashMap<String, Ty> = generics
                        .iter()
                        .zip(generic_args.iter())
                        .map(|((g, _), t)| (g.clone(), t.clone()))
                        .collect();
                    self.inst_env.insert(inst, env);
                    if check_body {
                        self.pending_insts.push(inst);
                    }
                    target_f = inst;
                }
            }
        }
        // 实参个数：必填参数 = 最后一个"无默认值"固定参数之后（含）的数量；
        // 所有固定参数都有默认值时 min_required = 0（可 0 实参调用）
        let fixed_count = if f_pack {
            params.len().saturating_sub(1)
        } else {
            params.len()
        };
        let pack_elem: Option<Ty> = if f_pack {
            match params.last().map(|p| &*p.1) {
                Some(TyS::Array(e, _)) => Some(e.clone()),
                _ => None,
            }
        } else {
            None
        };
        let min_required = self.arity_bounds(f).0;
        if args.len() < min_required {
            self.err("E4031", &e.tok, "N-20", "`{0}` 至少需要 {1} 个实参，得到 {2}", &[&fname, &min_required, &args.len()]);
        }
        // 对缺失的可选实参：检查默认值存在性并做类型检查，并构造含默认值的完整实参向量
        let mut all_args: Vec<ast::N<ast::Arg>> = args.to_vec();
        for i in args.len()..params.len() {
            if let Some(default_expr) = self.funcs[f].param_defaults.get(i).and_then(|o| o.clone()) {
                let param_ty = params.get(i).map(|p| p.1.clone());
                self.check_expr(&default_expr, param_ty.as_ref());
                all_args.push(ast::N {
                    id: 0,
                    tok: default_expr.tok.clone(),
                    k: ast::Arg { expr: default_expr, borrow: false },
                });
            }
        }
        for (i, a) in all_args.iter().enumerate() {
            // 命名可变参数打包区：按元素类型 T 检查并 coerce；裸 `...` 位置：
            // 不做类型期望与 coerce
            let exp = if f_pack && i >= fixed_count {
                pack_elem.clone()
            } else if f_varargs && !f_pack && i >= params.len() {
                None
            } else {
                params.get(i).map(|p| p.1.clone())
            };
            if !prechecked {
                self.check_expr(&a.k.expr, exp.as_ref());
            } else if matches!(a.k.expr.k, Expr::AnonFunc { .. }) {
                self.check_expr(&a.k.expr, exp.as_ref());
            }
            let rejected = self.reject_arena_ref_arg(&a.k.expr);
            if a.k.borrow {
                let mutable = params.get(i).map(|p| p.2 == Some(BorrowKind::Mut)).unwrap_or(false);
                // 用户是否显式写了 `&mut`
                let user_mutable = match &a.k.expr.k {
                    Expr::AddrOf { kind, .. } => matches!(kind, RefKind::Mutable),
                    _ => false,
                };
                // 形参要求可变借用，调用者必须显式写 `&mut`
                if mutable && !user_mutable {
                    self.err(
                        "E7013",
                        &a.k.expr.tok,
                        "O-11",
                        "可变引用参数必须使用 `&mut` 传递",
                        &[],
                    );
                }
                // 函数传参借用仅参与本语句的借用互斥（stmt_uses / scan_stmt_uses，
                // 语句出口即清空），不写入跨语句的 active_borrows。
                self.record_borrow_use(&a.k.expr, mutable);
            } else if let Some(ex) = &exp {
                if !rejected {
                    self.coerce(&a.k.expr, ex, "实参");
                    // 数组实参按借用视图传入（不 move），调用方变量仍可用；
                    // 其余引用型维持 move 语义。
                    let is_borrow = params.get(i).map(|p| p.2.is_some()).unwrap_or(false);
                    if self.arg_moves(ex, is_borrow) {
                        self.take(&a.k.expr);
                    }
                }
            }
            let at = self.ty_of(a.k.expr.id);
            let s = self.sl(a.id);
            s.ty = at;
            s.decl_ty = exp;
        }
        let s = self.sl(e.id);
        s.ckind = Some("func");
        s.func = Some(target_f);
        // 消费型调用（F-6）：`std.file.close(&f)` 关闭后实参变量置 Moved
        self.mark_consumed_args(target_f, args);
        ret
    }

    /// 实例 mangle 名：`函数名$类型mangle…`。稳定（同名同实参必同串）、
    /// 去 C 标识符以外字符，用于实例注册表去重与 C 函数名。
    pub(crate) fn mangle_inst(&self, fname: &str, args: &[Ty]) -> String {
        let parts: Vec<String> = args.iter().map(|t| self.mangle_ty(t)).collect();
        format!("{}${}", fname, parts.join("_"))
    }

    /// P2 泛型方法：物化方法实例（接收者类 `d` 上的方法 `m`）。
    /// 镜像 `call_func` 的函数实例化：显式类型实参（`obj.m<int>(...)`）优先，
    /// 否则从实参推断（`infer_generics`）；mangle 键带类名前缀防跨类同名
    /// 方法撞实例表。实例体入 `pending_insts` 按具体类型重查——env 取
    /// 「类实例 env（泛型类的方法克隆已带类替换）∪ 方法实参替换」。
    /// 返回实例 func id（推不出/违约时返回模板 `m`，由调用点继续报错）。
    pub(crate) fn materialize_method(
        &mut self,
        d: u32,
        m: usize,
        args: &[ast::N<ast::Arg>],
        call_targs: &[ast::TPtr],
        e: &ast::EPtr,
        name: &str,
    ) -> usize {
        let generics = self.funcs[m].generics.clone();
        let fname = self.funcs[m].name.clone();
        // 1. 确定类型实参：显式优先，否则推断
        let generic_args: Vec<Ty>;
        if !call_targs.is_empty() {
            if call_targs.len() != generics.len() {
                self.err(
                    "E4035",
                    &e.tok,
                    "T-16",
                    "`{0}` 期望 {1} 个类型实参，得到 {2}",
                    &[&name, &generics.len(), &call_targs.len()],
                );
                return m;
            }
            generic_args = call_targs.iter().map(|t| self.resolve_type(t)).collect();
        } else {
            let mut arg_tys: Vec<Ty> = Vec::with_capacity(args.len());
            for a in args {
                // 匿名函数没有目标类型就报 E4043：推断期跳过，留到主循环检查
                if matches!(a.k.expr.k, Expr::AnonFunc { .. }) {
                    arg_tys.push(t_object());
                    continue;
                }
                arg_tys.push(self.check_expr(&a.k.expr, None));
            }
            match self.infer_generics(m, &arg_tys) {
                None => {
                    let dname = self.typedefs[d as usize].name.clone();
                    self.err(
                        "E4037",
                        &e.tok,
                        "T-16",
                        "无法推断 `{0}.{1}` 的类型实参，请显式写 `{1}<...>(...)`",
                        &[&dname, &name],
                    );
                    return m;
                }
                Some(inf) => generic_args = inf,
            }
        }
        // 2. 约束检查（方法级类型形参同样支持 `T: Comparable`）
        let subst: HashMap<String, Ty> = generics
            .iter()
            .zip(generic_args.iter())
            .map(|((g, _), t)| (g.clone(), t.clone()))
            .collect();
        if !self.check_generic_constraints(&generics, &subst, &e.tok) {
            return m;
        }
        // 3. mangle：registry 键带类名前缀（防跨类同名方法撞实例表），
        //    FuncInfo.mangle 只含方法名——fn_name_idx 对 owner 方法自动
        //    拼类前缀，实例后缀拼在方法名后（`Holder__pick_int`）
        let parts: Vec<String> = generic_args.iter().map(|t| self.mangle_ty(t)).collect();
        let dname = self.typedefs[d as usize].name.clone();
        let reg_key = format!("{}__{}${}", dname, fname, parts.join("_"));
        let fn_mangle = format!("{}${}", fname, parts.join("_"));
        if let Some(&inst) = self.inst_registry.get(&reg_key) {
            return inst;
        }
        // 4. 克隆 FuncInfo（参数/返回按方法实参替换；body 共享 AST）
        let depth = self.cur_gdepth + 1;
        let check_body = depth <= 64;
        if !check_body && !self.depth_err_reported {
            self.err(
                "E4038",
                &e.tok,
                "T-37",
                "泛型实例化递归超过 64 层：`{0}`",
                &[&reg_key],
            );
            self.depth_err_reported = true;
        }
        let (f_tok, f_mod, f_params, f_ret, f_vis, f_method_kind, f_nogc, f_deprecated, f_attrs, f_body, f_parent, f_varargs, f_varargs_pack) = {
            let fi = &self.funcs[m];
            (
                fi.tok.clone(),
                fi.module.clone(),
                fi.params.clone(),
                fi.ret.clone(),
                fi.vis.clone(),
                fi.method_kind,
                fi.is_nogc,
                fi.is_deprecated,
                fi.attrs.clone(),
                fi.body,
                fi.parent,
                fi.varargs,
                fi.varargs_pack,
            )
        };
        // pure / notthrow / ref 返回：从 attrs 查询，不再读取独立 bool 字段。
        let f_pure = f_attrs.iter().any(|a| a.name == "pure");
        let f_nothrow = f_attrs.iter().any(|a| a.name == "nothrow");
        let f_refret = f_attrs.iter().any(|a| a.name == "ref");
        let mut params = f_params;
        for p in params.iter_mut() {
            let t2 = self.subst_ty(&p.1, &subst);
            p.1 = self.concretize(&t2, &e.tok);
        }
        let r2 = self.subst_ty(&f_ret, &subst);
        let ret = self.concretize(&r2, &e.tok);
        let inst_fi = crate::sema::FuncInfo {
                fn_attrs: None,
            ctor_init: None,
            name: fname.clone(),
            tok: f_tok,
            module: f_mod,
            owner: Some(d),
            params,
            param_defaults: self.funcs[m].param_defaults.clone(),
            ret,
            generics: Vec::new(),
            vis: f_vis,
            method_kind: f_method_kind,
            is_nogc: f_nogc,
            is_deprecated: f_deprecated,
            attrs: f_attrs,
            body: f_body,
            implicit: false,
            gdepth: depth,
            mangle: Some(fn_mangle.clone()),
            is_extension: self.funcs[m].is_extension,
            is_extern: false,
            parent: f_parent,
            nested: BTreeMap::new(),
            varargs: f_varargs,
            varargs_pack: f_varargs_pack,
            acc_transform: None,
            multi_rec_transform: None,
            mutual_rec_transform: None,
        };
        let inst = self.funcs.len();
        self.funcs.push(inst_fi);
        let iid = self.next_inst;
        self.next_inst += 1;
        self.inst_registry.insert(reg_key, inst);
        self.inst_slot_of.insert(inst, iid);
        // env = 类实例 env（泛型类的方法克隆已带类替换）∪ 方法实参替换
        let mut env: HashMap<String, Ty> =
            self.inst_env.get(&m).cloned().unwrap_or_default();
        for ((g, _), t) in generics.iter().zip(generic_args.iter()) {
            env.insert(g.clone(), t.clone());
        }
        self.inst_env.insert(inst, env);
        if check_body {
            self.pending_insts.push(inst);
        }
        inst
    }

    /// 类型 → C 安全的 mangle 片段（`int` / `uint8` / `map_string_int` /
    /// `Dog_Animal` / `opt_int` …）。与显示名分离：显示名给人看，这个给 C。
    pub(crate) fn mangle_ty(&self, t: &Ty) -> String {
        match &**t {
            TyS::Bool => "bool".to_string(),
            TyS::Str => "string".to_string(),
            TyS::Float => "float".to_string(),
            TyS::Float32 => "float".to_string(),
            TyS::Decimal => "decimal".to_string(),
            TyS::Object => "object".to_string(),
            TyS::Null => "null".to_string(),
            TyS::Int(w, s) => format!("{}int{}", if *s { "" } else { "u" }, w),
            TyS::Array(e, None) => format!("arr_{}", self.mangle_ty(e)),
            TyS::Array(e, Some(n)) => format!("fix{}_{}", n, self.mangle_ty(e)),
            TyS::Map(k, v) => format!("map_{}_{}", self.mangle_ty(k), self.mangle_ty(v)),
            TyS::Nullable(i) => format!("opt_{}", self.mangle_ty(i)),
            TyS::Result(r) => format!("res_{}", self.mangle_ty(r)),
            TyS::Tuple(elems) => {
                let ps: Vec<String> = elems.iter().map(|t| self.mangle_ty(t)).collect();
                format!("tuple_{}", ps.join("_"))
            }
            TyS::Func(ps, r, va) => {
                let mut all: Vec<String> = ps.iter().map(|t| self.mangle_ty(t)).collect();
                all.push(self.mangle_ty(r));
                if *va {
                    all.push("va".to_string());
                }
                format!("fn_{}", all.join("_"))
            }
            TyS::Named(DefId::Id(id), as_) => {
                let base = self
                    .typedefs
                    .get(*id as usize)
                    .map(|d| d.name.clone())
                    .or_else(|| self.inst_names.get(id).cloned())
                    .unwrap_or_else(|| "t".to_string());
                if as_.is_empty() {
                    base
                } else {
                    let ps: Vec<String> = as_.iter().map(|t| self.mangle_ty(t)).collect();
                    format!("{}_{}", base, ps.join("_"))
                }
            }
            TyS::Named(DefId::Name(n), as_) => {
                if as_.is_empty() {
                    n.to_string()
                } else {
                    let ps: Vec<String> = as_.iter().map(|t| self.mangle_ty(t)).collect();
                    format!("{}_{}", n, ps.join("_"))
                }
            }
            TyS::Enum(id) => self
                .typedefs
                .get(*id as usize)
                .map(|d| d.name.clone())
                .unwrap_or_else(|| "enum".to_string()),
            TyS::Param(n) => format!("T_{}", n),
            _ => {
                let d = self.ts(t);
                d.chars()
                    .map(|c| if c.is_ascii_alphanumeric() || c == '_' { c } else { '_' })
                    .collect()
            }
        }
    }

    /// 校验类型实参是否满足约束；返回 false 表示有 `E4036`（调用方据此
    /// 跳过实例化——类型不合法的实例不该生成，也不该再查它的体）。
    pub(crate) fn check_generic_constraints(
        &mut self,
        generics: &[(String, Vec<String>)],
        subst: &HashMap<String, Ty>,
        tok: &crate::frontend::lexer::Tok,
    ) -> bool {
        let mut ok = true;
        for (name, ty) in subst {
            let cons = generics
                .iter()
                .find(|(g, _)| g == name)
                .map(|(_, c)| c.clone())
                .unwrap_or_default();
            for c in &cons {
                let is_builtin = matches!(c.as_str(), "Comparable" | "Hashable" | "Printable");
                // 约束必须是 interface 名：内置约束（内建 interface 预置在根
                // 模块 types 表）或可解析的类型（含跨模块导入）
                let constraint_def = if !is_builtin {
                    self.lookup_type_name(c, tok)
                } else {
                    self.types.get(c.as_str()).copied()
                };
                if !is_builtin && constraint_def.is_none() {
                    self.err("E4036", tok, "T-31", "约束 `{0}` 必须是 interface", &[&c]);
                    ok = false;
                    continue;
                }
                if matches!(&**ty, TyS::Param(_)) {
                    continue;
                }
                // 内建约束的标量满足规则（文稿 7.1）；None = 非标量，
                // 回落下方接口实现检查（class/struct 实现 Comparable 等）
                if is_builtin {
                    if let Some(verdict) = builtin_scalar_verdict(c, ty) {
                        if !verdict {
                            if c == "Comparable" && matches!(&**ty, TyS::Float | TyS::Float32) {
                                self.err("E4036", tok, "T-33", "`float` 不实现 Comparable", &[]);
                            } else {
                                self.err("E4036", tok, "T-36", "{0} 不满足约束 `{1}`", &[&self.ts(ty), &c]);
                            }
                            ok = false;
                        }
                        continue;
                    }
                } else if !matches!(&**ty, TyS::Named(DefId::Id(_), _)) {
                    // 非内建 interface 约束：标量/数组/可空等一律不满足
                    self.err("E4036", tok, "T-36", "{0} 不满足约束 `{1}`", &[&self.ts(ty), &c]);
                    ok = false;
                    continue;
                }
                if let Some(ctid) = constraint_def {
                    if let TyS::Named(DefId::Id(id), _) = &**ty {
                        let impl_ok = self.implements(*id, ctid);
                        if !impl_ok {
                            self.err("E4036", tok, "T-36", "{0} 不满足约束 `{1}`", &[&self.ts(ty), &c]);
                            ok = false;
                        }
                    }
                }
            }
        }
        ok
    }

    fn infer_generics(&mut self, f: usize, arg_tys: &[Ty]) -> Option<Vec<Ty>> {
        let names: Vec<String> = self.funcs[f].generics.iter().map(|g| g.0.clone()).collect();
        let params = self.funcs[f].params.clone();
        let mut subst: HashMap<String, Ty> = HashMap::new();
        for (i, aty) in arg_tys.iter().enumerate() {
            if i >= params.len() {
                break;
            }
            let pty = params[i].1.clone();
            self.unify(&pty, aty, &names, &mut subst);
        }
        if subst.len() != names.len() {
            return None;
        }
        Some(names.iter().map(|n| subst[n].clone()).collect())
    }

    pub(crate) fn unify(&self, p: &Ty, a: &Ty, names: &[String], subst: &mut HashMap<String, Ty>) {
        if let TyS::Param(pn) = &**p {
            if names.contains(pn) {
                subst.entry(pn.clone()).or_insert_with(|| a.clone());
                return;
            }
        }
        match (&**p, &**a) {
            // 泛型类形参 `Box<T>` 对实例实参 `Box$int`：形参 id 是模板、实参
            // id 是实例，按 mat_of 回到模板再逐个统一类型实参
            (
                TyS::Named(DefId::Id(pid), pargs),
                TyS::Named(DefId::Id(aid), aargs),
            ) if *pid != *aid => {
                let same_tmpl = self.mat_of.get(aid).map(|(t, _)| *t == *pid);
                let inst_targs = self.mat_of.get(aid).map(|(_, t)| t.clone());
                if same_tmpl == Some(true) && pargs.len() == inst_targs.as_ref().map(|t| t.len()).unwrap_or(0) {
                    let it = inst_targs.unwrap();
                    for (pp, aa) in pargs.iter().zip(it.iter()) {
                        self.unify(pp, aa, names, subst);
                    }
                }
            }
            (TyS::Named(DefId::Id(pid), pargs), TyS::Named(DefId::Id(aid), aargs))
                if *pid == *aid =>
            {
                for (pp, aa) in pargs.iter().zip(aargs.iter()) {
                    self.unify(pp, aa, names, subst);
                }
            }
            (TyS::Array(p1, _), TyS::Array(a1, _)) => self.unify(p1, a1, names, subst),
            (TyS::Map(p1, p2), TyS::Map(a1, a2)) => {
                self.unify(p1, a1, names, subst);
                self.unify(p2, a2, names, subst);
            }
            (TyS::Nullable(p1), TyS::Nullable(a1)) => self.unify(p1, a1, names, subst),
            (TyS::Result(p1), TyS::Result(a1)) => self.unify(p1, a1, names, subst),
            (TyS::Func(ps, r, _), TyS::Func(ps2, r2, _)) => {
                for (p, a) in ps.iter().zip(ps2.iter()) {
                    self.unify(p, a, names, subst);
                }
                self.unify(r, r2, names, subst);
            }
            _ => {}
        }
    }

    /// 类型树里是否还有未替换的 `Param`（深查——`Box<Box<T>>` 的外层实参
    /// 是 Named 而内层才是 Param，浅查会把模板误物化）
    pub fn ty_contains_param(&self, t: &Ty) -> bool {
        match &**t {
            TyS::Param(_) => true,
            TyS::Named(_, args) => args.iter().any(|a| self.ty_contains_param(a)),
            TyS::Array(e, _) => self.ty_contains_param(e),
            TyS::Map(k, v) => self.ty_contains_param(k) || self.ty_contains_param(v),
            TyS::Nullable(i) => self.ty_contains_param(i),
            TyS::Result(i) => self.ty_contains_param(i),
            TyS::Tuple(elems) => elems.iter().any(|a| self.ty_contains_param(a)),
            TyS::Func(ps, r, _) => {
                ps.iter().any(|a| self.ty_contains_param(a)) || self.ty_contains_param(r)
            }
            _ => false,
        }
    }

    /// 把类型里所有"泛型模板 + 具体实参"的 Named 落成实例（GX-04）。
    /// subst_ty 只做词法替换，替换结果仍指向模板；实例化统一在这里收口。
    pub fn concretize(&mut self, t: &Ty, tok: &crate::frontend::lexer::Tok) -> Ty {
        match &**t {
            TyS::Named(DefId::Id(id), args) if !args.is_empty() => {
                let tmpl_gen = self.typedefs.get(*id as usize).map(|d| d.generics.len());
                let kind = self.typedefs.get(*id as usize).map(|d| d.kind);
                if tmpl_gen == Some(args.len())
                    && matches!(kind, Some("class") | Some("struct"))
                    && !args.iter().any(|a| self.ty_contains_param(a))
                {
                    let args2: Vec<Ty> =
                        args.iter().map(|a| self.concretize(a, tok)).collect();
                    let inst = self.materialize(*id, &args2, tok);
                    return t_named(DefId::Id(inst), Vec::new());
                }
                let args2: Vec<Ty> = args.iter().map(|a| self.concretize(a, tok)).collect();
                t_named(DefId::Id(*id), args2)
            }
            TyS::Named(DefId::Id(_), _) => t.clone(),
            TyS::Named(DefId::Name(n), args) => {
                let args2: Vec<Ty> = args.iter().map(|a| self.concretize(a, tok)).collect();
                t_named(DefId::Name(*n), args2)
            }
            TyS::Array(e, l) => t_array(self.concretize(e, tok), *l),
            TyS::Map(k, v) => t_map(self.concretize(k, tok), self.concretize(v, tok)),
            TyS::Nullable(i) => t_nullable(self.concretize(i, tok)),
            TyS::Result(i) => t_result(self.concretize(i, tok)),
            _ => t.clone(),
        }
    }

    /// 泛型 class/struct 单态化：以模板为蓝本生成实例 typedef（字段、ctor、
    /// 方法签名全部替换为具体类型），方法体入队按实例重查。同名同实参只
    /// 物化一次（注册表去重），递归深度超 64 报 `E4038`（GX-09）。
    pub fn materialize(&mut self, tmpl_id: u32, targs: &[Ty], tok: &crate::frontend::lexer::Tok) -> u32 {
        // void 是「没有值」的类型，不能作泛型实参。实例化会把实参吸收进
        // 字段/方法签名，返回的实例类型是 `Named(Id, [])`——上层
        // `reject_void_value` 再也看不到 void，所以必须在本入口拦截。
        // 兜底成 object：否则实例会生成 `void v` 字段，交给 gcc 报
        // "variable or field declared void"。
        let targs_buf: Vec<Ty> = targs.iter().map(|t| self.void_targ_fallback(t, tok)).collect();
        let targs = targs_buf.as_slice();
        // 泛型约束检查（P1 泛型约束完善）：模板形参带约束时逐个校验类型实参。
        // 放在 materialize 内部，`new` 推断（infer_new_targs/infer_struct_targs）、
        // 类型注解（`Box<int> b`）与嵌套物化等全部物化路径统一覆盖；
        // 违约报 E4036，编译在 sema 末尾统一失败，实例无需跳过物化。
        let tmpl_generics = self.typedefs[tmpl_id as usize].generics.clone();
        if tmpl_generics.iter().any(|(_, c)| !c.is_empty()) && tmpl_generics.len() == targs.len() {
            let subst: HashMap<String, Ty> = tmpl_generics
                .iter()
                .zip(targs.iter())
                .map(|((g, _), t)| (g.clone(), t.clone()))
                .collect();
            self.check_generic_constraints(&tmpl_generics, &subst, tok);
        }
        let tmpl = self.typedefs[tmpl_id as usize].clone();
        let parts: Vec<String> = targs.iter().map(|t| self.mangle_ty(t)).collect();
        let mangle = format!("{}${}", tmpl.name, parts.join("_"));
        if let Some(&inst) = self.mat_registry.get(&mangle) {
            return inst;
        }
        // 链深取两者较大：物化递归期间看 cur_mat_depth；实例体检查期间
        // cur_mat_depth 已还原，看当前实例的 gdepth（check_func 会带上）。
        // 深度超限：报一次 E4038，实例照常物化（签名具体、类型不级联），
        // 只是方法体不再按实例重查。
        let depth = self.cur_mat_depth.max(self.cur_gdepth) + 1;
        let check_body = depth <= 64;
        if !check_body && !self.depth_err_reported {
            self.err("E4038", tok, "T-37", "泛型实例化递归超过 64 层：`{0}`", &[&mangle]);
            self.depth_err_reported = true;
        }
        let saved_depth = self.cur_mat_depth;
        self.cur_mat_depth = depth;
        // 实例号先占位登记：构造字段/方法签名时的自引用（`Node<Node<T>>` 的
        // 内层就是自己）直接命中注册表返回本实例，不再入递归
        let inst = self.typedefs.len() as u32;
        self.mat_registry.insert(mangle.clone(), inst);
        self.inst_names.insert(inst, mangle.clone());
        // 骨架 typedef 立即入表：构造期间的递归物化（自引用/嵌套实参）再算
        // typedefs.len() 时不会撞上同一个 id
        self.typedefs.push(crate::sema::TypeDef {
            id: inst,
            name: mangle.clone(),
            kind: tmpl.kind,
            tok: tmpl.tok.clone(),
            vis: tmpl.vis.clone(),
            generics: Vec::new(),
            class_kind: ClassKind::Regular,
            fields: Vec::new(),
            methods: std::collections::BTreeMap::new(),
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
            field_inits: Vec::new(),
            alias_target: None,
            alias_node: None,
            nested: std::collections::BTreeMap::new(),
            expanding: false,
            is_data: false,
        });
        let tmod0 = self.typedef_mod.get(tmpl_id as usize).cloned().flatten();
        self.typedef_mod.push(tmod0);
        let subst: HashMap<String, Ty> = tmpl
            .generics
            .iter()
            .zip(targs.iter())
            .map(|((g, _), t)| (g.clone(), t.clone()))
            .collect();
        let env: HashMap<String, Ty> = subst.clone();
        // 实例号：该类实例的所有方法共享一个槽隔离空间
        let iid = self.next_inst;
        self.next_inst += 1;
        let mut fields = Vec::new();
        for (i, (fn_, ft, vis, idx)) in tmpl.fields.iter().enumerate() {
            let mut ft2 = self.subst_ty(ft, &subst);
            let mut ft2 = self.concretize(&ft2, tok);
            fields.push((fn_.clone(), ft2, vis.clone(), *idx));
        }
        // 方法 / ctor：签名替换，体共享 AST，入队按实例重查。
        // 方法级类型形参（P2 泛型方法）保留：实例方法在调用点继续物化
        let mut methods = tmpl.methods.clone();
        for (mn, fid) in tmpl.methods.iter() {
            let (fname, ftok, fmod, fparams, fret, fvis, fmethod_kind, fbody, fpure, fnothrow, frefret, fnogc, fdeprecated, f_attrs, fgens) = {
                let fi = &self.funcs[*fid];
                (
                    fi.name.clone(),
                    fi.tok.clone(),
                    fi.module.clone(),
                    fi.params.clone(),
                    fi.ret.clone(),
                    fi.vis.clone(),
                    fi.method_kind,
                    fi.body,
                    fi.attrs.iter().any(|a| a.name == "pure"),
                    fi.attrs.iter().any(|a| a.name == "nothrow"),
                    fi.attrs.iter().any(|a| a.name == "ref"),
                    fi.is_nogc,
                    fi.is_deprecated,
                    fi.attrs.clone(),
                    fi.generics.clone(),
                )
            };
            let fi_gens_is_empty = fgens.is_empty();
            let mut params = fparams;
            for p in params.iter_mut() {
                p.1 = self.subst_ty(&p.1, &subst);
                p.1 = self.concretize(&p.1, tok);
            }
            let ret = self.subst_ty(&fret, &subst);
            let ret = self.concretize(&ret, tok);
            let nfid = self.funcs.len();
            self.funcs.push(crate::sema::FuncInfo {
                fn_attrs: None,
                ctor_init: None,
                name: fname,
                tok: ftok,
                module: fmod,
                owner: None, // 先占位，实例 typedef 建好后再改指
                params,
                param_defaults: self.funcs[*fid].param_defaults.clone(),
                ret,
                generics: fgens,
                vis: fvis,
                method_kind: fmethod_kind,
                is_nogc: fnogc,
                is_deprecated: fdeprecated,
                attrs: f_attrs,
                body: fbody,
                implicit: false,
                gdepth: depth,
                mangle: None,
                is_extern: false,
                is_extension: false,
                parent: None,
                nested: BTreeMap::new(),
                varargs: false,
                varargs_pack: false,
                acc_transform: None,
                multi_rec_transform: None,
                mutual_rec_transform: None,
            });
            self.inst_slot_of.insert(nfid, iid);
            self.inst_env.insert(nfid, env.clone());
            if check_body && fi_gens_is_empty {
                // 带方法级类型形参的克隆不查体：形参名未定（U 还是 Param），
                // 体在方法实例（materialize_method）里按具体类型重查
                self.pending_insts.push(nfid);
            }
            methods.insert(mn.clone(), nfid);
        }
        let mut ctors = HashMap::new();
        for (cname, &cf) in &tmpl.ctors {
            let (fname, ftok, fmod, fparams, fret, fvis, fstatic, foverride, fbody, fpure, fnothrow, frefret, fnogc, fdeprecated, f_attrs) = {
                let fi = &self.funcs[cf];
                (
                    fi.name.clone(),
                    fi.tok.clone(),
                    fi.module.clone(),
                    fi.params.clone(),
                    fi.ret.clone(),
                    fi.vis.clone(),
                    fi.method_kind.is_static(),
                    fi.method_kind.is_override(),
                    fi.body,
                    fi.attrs.iter().any(|a| a.name == "pure"),
                    fi.attrs.iter().any(|a| a.name == "nothrow"),
                    fi.attrs.iter().any(|a| a.name == "ref"),
                    fi.is_nogc,
                    fi.is_deprecated,
                    fi.attrs.clone(),
                )
            };
            let mut params = fparams;
            for p in params.iter_mut() {
                p.1 = self.subst_ty(&p.1, &subst);
                p.1 = self.concretize(&p.1, tok);
            }
            let nfid = self.funcs.len();
            self.funcs.push(crate::sema::FuncInfo {
                fn_attrs: None,
                ctor_init: None,
                name: fname,
                tok: ftok,
                module: fmod,
                owner: None,
                params,
                param_defaults: self.funcs[cf].param_defaults.clone(),
                ret: fret,
                generics: Vec::new(),
                vis: fvis,
                method_kind: if foverride { MethodKind::Override } else if fstatic { MethodKind::Static } else { MethodKind::Plain },
                is_nogc: fnogc,
                is_deprecated: fdeprecated,
                attrs: f_attrs,
                body: fbody,
                implicit: false,
                gdepth: depth,
                mangle: None,
                is_extern: false,
                is_extension: false,
                parent: None,
                nested: BTreeMap::new(),
                varargs: false,
                varargs_pack: false,
                acc_transform: None,
                multi_rec_transform: None,
                mutual_rec_transform: None,
            });
            self.inst_slot_of.insert(nfid, iid);
            self.inst_env.insert(nfid, env.clone());
            if check_body {
                self.pending_insts.push(nfid);
            }
            ctors.insert(cname.clone(), nfid);
        }
        // 父类：泛型父类按同一组实参实例化（`Box<T> extend Container<T>`）
        let parent = match tmpl.parent {
            Some(p) => {
                let pgen = self.typedefs.get(p as usize).map(|d| d.generics.len());
                if pgen == Some(0) {
                    Some(p)
                } else if pgen.is_some() && pgen == Some(targs.len()) {
                    let pi = self.materialize(p, targs, tok);
                    Some(pi)
                } else {
                    Some(p)
                }
            }
            None => None,
        };
        let method_fids: Vec<usize> = methods.values().copied().collect();
        for nfid in &method_fids {
            self.funcs[*nfid].owner = Some(inst);
        }
        // 为所有单态化后的 constructor 设置 owner
        for (_cname, &nfid) in &ctors {
            self.funcs[nfid].owner = Some(inst);
        }
        // 将模板 impls 中的类型实参按替换映射展开（如 Box<T>：I<T> → Box$int：I<int>）
        let new_impls: Vec<(u32, Vec<Ty>)> = tmpl
            .impls
            .iter()
            .map(|&(iface_id, ref args)| {
                (
                    iface_id,
                    args.iter().map(|arg| self.subst_ty(arg, &subst)).collect(),
                )
            })
            .collect();
        {
            let d = &mut self.typedefs[inst as usize];
            d.fields = fields;
            d.methods = methods;
            d.ctors = ctors;
            d.parent = parent;
            d.impls = new_impls;
            d.extends = tmpl.extends.clone();
            d.is_packed = tmpl.is_packed;
            d.alignment = tmpl.alignment;
            d.is_union = tmpl.is_union;
            d.bit_widths = tmpl.bit_widths.clone();
            d.field_volatile = tmpl.field_volatile.clone();
            d.field_inits = tmpl.field_inits.clone();
            d.is_data = tmpl.is_data;
        }
        self.mat_of.insert(inst, (tmpl_id, targs.to_vec()));
        self.cur_mat_depth = saved_depth;
        inst
    }

    pub fn subst_ty(&self, t: &Ty, subst: &HashMap<String, Ty>) -> Ty {
        match &**t {
            TyS::Param(pn) => subst.get(pn).cloned().unwrap_or_else(|| t.clone()),
            TyS::Array(e, l) => t_array(self.subst_ty(e, subst), *l),
            TyS::Map(k, v) => t_map(self.subst_ty(k, subst), self.subst_ty(v, subst)),
            TyS::Nullable(i) => t_nullable(self.subst_ty(i, subst)),
            TyS::Result(i) => t_result(self.subst_ty(i, subst)),
            TyS::Tuple(elems) => Rc::new(TyS::Tuple(
                elems.iter().map(|x| self.subst_ty(x, subst)).collect(),
            )),
            TyS::Func(ps, r, va) => t_fn_va(
                ps.iter().map(|x| self.subst_ty(x, subst)).collect(),
                self.subst_ty(r, subst),
                *va,
            ),
            TyS::Named(id, args) => t_named(
                id.clone(),
                args.iter().map(|x| self.subst_ty(x, subst)).collect(),
            ),
            TyS::Record(fields) => Rc::new(TyS::Record(
                fields
                    .iter()
                    .map(|(n, x)| (n.clone(), self.subst_ty(x, subst)))
                    .collect(),
            )),
            TyS::ArenaRef(i) => Rc::new(TyS::ArenaRef(self.subst_ty(i, subst))),
            _ => t.clone(),
        }
    }

    /// 处理 `Base::method(args)`：父类方法调用
    fn call_base_method(&mut self, e: &ast::EPtr, args: &[ast::N<ast::Arg>], base: &str, member: &str) -> Ty {
        let pd = match self.cur_class.and_then(|c| self.typedefs[c as usize].parent) {
            None => {
                self.err("E3034", &e.tok, "G-8", "`{0}::{1}` 只能用于有父类的类内", &[&base, &member]);
                return t_object();
            }
            Some(p) => p,
        };
        let ptd = &self.typedefs[pd as usize];
        let ptd_name = ptd.name.clone();
        // 泛型实例化父类的 typedef 名会带类型实参后缀（如 Box$int64），
        // 用户写的 base 是裸类名（Box），需兼容 `Base$...` 前缀匹配。
        let base_matches = ptd_name == base || ptd_name.starts_with(&format!("{}$", base));
        if !base_matches {
            self.err("E3034", &e.tok, "G-8", "`{0}` 不是 `{1}` 的直接父类", &[&base, &ptd_name]);
            return t_object();
        }
        // 查找父类方法：通过父类 typedef 的 methods 映射（key 为原始方法名，如 "desc"）
        let fid = match ptd.methods.get(member) {
            Some(&fid) => fid,
            None => {
                self.err("E3003", &e.tok, "G-8", "父类 `{0}` 没有方法 `{1}`", &[&base, &member]);
                return t_object();
            }
        };
        let f = &self.funcs[fid];
        let ptypes: Vec<Ty> = f.params.iter().map(|p| p.1.clone()).collect();
        let borrows: Vec<Option<BorrowKind>> = f.params.iter().map(|p| p.2.clone()).collect();
        let param_count = self.fixed_param_count(fid);
        let ret = f.ret.clone();
        let pack_elem = self.varargs_pack_elem(fid);
        self.check_call_args_ex(args, Some(&ptypes), Some(&borrows), pack_elem.as_ref(), e.id);
        if !self.arity_ok(fid, args.len()) {
            self.err("E4031", &e.tok, "文稿 6.2", "`{0}::{1}` 需要 {2} 个实参，得到 {3}", &[&base, &member, &param_count, &args.len()]);
        }
        let s = self.sl(e.id);
        s.ckind = Some("base_method");
        s.parent_def = Some(pd);
        s.method = Some(fid);
        s.method_owner = Some(pd);
        ret
    }

    // ---------------------------------------------------------------- 转换/构造

    fn conversion(
        &mut self,
        e: &ast::EPtr,
        args: &[ast::N<ast::Arg>],
        name: &str,
        expected: Option<&Ty>,
    ) -> Ty {
        if args.is_empty() {
            self.err("E4031", &e.tok, "N-20", "`{0}(...)` 缺少实参", &[&name]);
            return t_object();
        }
        if args.len() != 1 {
            // 构造（class/struct）走 conversion_named
            if let Some(d) = self.lookup_type_name(name, &e.tok) {
                return self.conversion_named(e, args, Some(d), expected);
            }
            self.err("E5005", &e.tok, "C-1", "`{0}(x)` 只能有一个实参（构造请用构造调用）", &[&name]);
            for a in args {
                self.check_expr(&a.k.expr, None);
            }
            return t_object();
        }
        let arg = &args[0].k.expr;
        let at = self.check_expr(arg, None);
        if let Some(dst) = builtin_scalar(name) {
            return self.numeric_conv(e, arg, &at, &dst, name);
        }
        match name {
            "object" => {
                let dst = t_object();
                let r = assignable(&at, &dst, self, false);
                if matches!(r, AssignResult::No(_)) {
                    self.err("E4029", &e.tok, "T-6", "{0} 不能装箱到 object", &[&self.ts(&at)]);
                } else {
                    self.sl(e.id).conv = Some("box");
                }
                dst
            }
            "string" => {
                // P7：Union 类型可转 string，要求每个成员都能转 string（运行时按 tag 窄化）
                if let TyS::Union(members) = &*at {
                    let all_str = members.iter().all(|m| {
                        matches!(&**m, TyS::Str) || matches!(&**m, TyS::Int(..)) || matches!(&**m, TyS::Float | TyS::Float32 | TyS::Decimal | TyS::Bool)
                    });
                    if all_str {
                        self.sl(e.id).conv = Some("cast");
                        self.sl(e.id).cast_to = Some(t_string());
                        return t_string();
                    }
                }
                self.err("E5001", &e.tok, "C-8", "不能用 `string(x)` 转字符串；请写 `x.toString()`，码点用 `string.FromCodepoint`", &[]);
                t_string()
            }
            "Row" | "File" => {
                if let Some(d) = self.lookup_type_name(name, &e.tok) {
                    return self.conversion_named(e, args, Some(d), expected);
                }
                self.conversion_named(e, args, None, expected)
            }
            "Rounding" => {
                self.err("E4019", &e.tok, "C-17", "Rounding 是 enum，不能从数值转换", &[]);
                t_named(DefId::Name("Rounding"), Vec::new())
            }
            _ => {
                if let Some(d) = self.lookup_type_name(name, &e.tok) {
                    return self.conversion_named(e, args, Some(d), expected);
                }
                self.err("E5004", &e.tok, "N-20", "`{0}` 不是类型", &[&name]);
                at
            }
        }
    }

    fn numeric_conv(&mut self, e: &ast::EPtr, _arg: &ast::EPtr, at: &Ty, dst: &Ty, name: &str) -> Ty {
        {
            let s = self.sl(e.id);
            s.conv = Some("cast");
            s.cast_to = Some(dst.clone());
        }
        if matches!(&**at, TyS::Object) {
            self.sl(e.id).conv = Some("unbox");
            return dst.clone();
        }
        if matches!(&**at, TyS::Str) {
            self.err("E5001", &e.tok, "C-9", "不能用 `{0}(x)` 解析字符串；请用 `{1}.Parse(s)`（返回 result）", &[&name, &name]);
            return dst.clone();
        }
        if matches!(&**at, TyS::Bool) {
            self.err("E5001", &e.tok, "C-10", "bool 与其他类型之间没有转换", &[]);
            return dst.clone();
        }
        if matches!(&**at, TyS::Enum(..)) {
            // P0-4：enum → 整数转换（判别值即整数值）。conv/cast_to 已在
            // numeric_conv 开头设为 cast，直接放行。
            return dst.clone();
        }
        if let TyS::Named(DefId::Id(d), _) = &**at {
            if self.typedefs.get(*d as usize).map_or(false, |td| td.kind == "enum") {
                // enum 类型变量 → 整数（如 `int(this)`），与 TyS::Enum 分支同义。
                return dst.clone();
            }
        }
        // P7：Union 类型作为转换的源——Union 中至少有一个成员能赋给目标
        //（运行时按 tag 窄化，不匹配则 trap）。目标可以是数值类型或 string。
        if let TyS::Union(members) = &**at {
            let dst_is_str = matches!(&**dst, TyS::Str);
            if !is_numeric(dst) && !dst_is_str {
                self.err("E5004", &e.tok, "C-1", "`{0}(x)` 的实参类型 {1} 不能转换", &[&name, &self.ts(at)]);
                return dst.clone();
            }
            let has_match = members.iter().any(|m| {
                matches!(assignable(m, dst, self, false), AssignResult::Yes | AssignResult::Conv(_))
            });
            if !has_match {
                self.err("E5004", &e.tok, "C-1", "`{0}(x)` 的实参类型 {1} 不能转换", &[&name, &self.ts(at)]);
                return dst.clone();
            }
            self.sl(e.id).conv = Some("cast");
            self.sl(e.id).cast_to = Some(dst.clone());
            return dst.clone();
        }
        if matches!(&**at, TyS::Float) && matches!(dst.as_ref(), TyS::Decimal) {
            self.err("E5001", &e.tok, "C-6", "float 不能直接转 decimal（C-6）；请用 `decimal.Parse(s)`", &[]);
            return dst.clone();
        }
        if matches!(dst.as_ref(), TyS::Str) {
            self.err("E5001", &e.tok, "C-8", "不能用 `string(x)` 转字符串", &[]);
            return dst.clone();
        }
        if !is_numeric(at) || !is_numeric(dst) {
            self.err("E5004", &e.tok, "C-1", "`{0}(x)` 的实参类型 {1} 不能转换", &[&name, &self.ts(at)]);
            return dst.clone();
        }
        if at == dst {
            self.sl(e.id).conv = None;
        }
        dst.clone()
    }

    pub(crate) fn conversion_named(
        &mut self,
        e: &ast::EPtr,
        args: &[ast::N<ast::Arg>],
        d: Option<u32>,
        _expected: Option<&Ty>,
    ) -> Ty {
        let d = match d {
            Some(d) => d,
            None => {
                self.err("E5004", &e.tok, "N-20", "未知类型转换", &[]);
                return t_object();
            }
        };
        let (kind, dname) = {
            let td = &self.typedefs[d as usize];
            (td.kind, td.name.clone())
        };
        if kind == "class" {
            // ClassName(args) 应优先作为构造函数调用（原 new ClassName(args)）。
            // 仅当无匹配 constructor 时，单实参形式才当作上转/下转。
            let td = &self.typedefs[d as usize];
            // 模块类构造兜底：ctor 以书写名注册，dname 是模块限定名；先按限定名查，
            // 未命中再去掉 `模块__` 前缀按书写名查一次。
            let ctor_lookup = |ctors: &HashMap<String, usize>| -> Option<usize> {
                if let Some(&fid) = ctors.get(&dname) {
                    return Some(fid);
                }
                let stripped = match dname.rfind("__") {
                    Some(pos) => &dname[pos + 2..],
                    None => &dname[..],
                };
                ctors.get(stripped).copied()
            };
            if let Some(ctor_fid) = ctor_lookup(&td.ctors) {
                let params = &self.funcs[ctor_fid].params;
                // 变参构造函数（裸 `...` 或命名打包）一律走 construct 校验实参；
                // 避免单实参调用被下面的上/下转分支抢走
                if args.len() == params.len() || self.funcs[ctor_fid].varargs {
                    return self.construct(e, args, d, &dname);
                }
            }
            if args.len() == 1 {
                let at = self.check_expr(&args[0].k.expr, None);
                if let TyS::Named(DefId::Id(src), _) = &*at {
                    let src_known = self
                        .typedefs
                        .get(*src as usize)
                        .map_or(false, |sd| sd.kind == "class" || sd.kind == "interface");
                if src_known && *src != d {
                    let src_name = self.typedefs[*src as usize].name.clone();
                    let src_kind = self.typedefs[*src as usize].kind;
                    if self.is_subclass(*src, d) {
                        // 源是目标的子类：这其实是上转，值已是目标类型，恒成立
                        let s = self.sl(e.id);
                        s.conv = Some("upcast");
                        s.cast_to = Some(t_named(DefId::Id(d), Vec::new()));
                        return t_named(DefId::Id(d), Vec::new());
                    }
                    // 合法下转 = 源是目标的父类，或源是 interface（文稿 3.1：
                    // 父类/interface → 派生类写 `Dog(a)`，运行时检查）。
                    // 互不为父子的两个 class 下转不可能成立，编译期就拒绝。
                    let impossible = src_kind == "class" && !self.is_subclass(d, *src);
                    if impossible {
                        self.err("E5003", &e.tok, "C-14", "向下转型的目标必须是 `{0}` 的子类（`{1}` 与它没有继承关系）", &[&src_name, &dname]);
                    }
                    let s = self.sl(e.id);
                    s.conv = Some("downcast");
                    s.cast_to = Some(t_named(DefId::Id(d), Vec::new()));
                    return t_named(DefId::Id(d), Vec::new());
                }
                }
            }
            return self.construct(e, args, d, &dname);
        }
        if kind == "struct" {
            if args.len() == 1 {
                let at = self.check_expr(&args[0].k.expr, None);
                if let TyS::Record(fields) = &*at {
                    let fmap: HashMap<&String, &Ty> =
                        fields.iter().map(|(k, t)| (k, t)).collect();
                    let need: Vec<(String, Ty)> = self.typedefs[d as usize]
                        .fields
                        .iter()
                        .map(|f| (f.0.clone(), f.1.clone()))
                        .collect();
                    let need_keys: HashSet<&String> = need.iter().map(|(k, _)| k).collect();
                    let fmap_keys: HashSet<&String> = fmap.keys().copied().collect();
                    if need_keys != fmap_keys {
                        let mut need_sorted: Vec<String> =
                            need.iter().map(|(k, _)| k.clone()).collect();
                        need_sorted.sort();
                        let mut got_sorted: Vec<String> =
                            fmap.keys().map(|k| (*k).clone()).collect();
                        got_sorted.sort();
                        self.err(
                            "E4034",
                            &e.tok,
                            "C-15",
                            "record 与 struct `{0}` 字段不匹配（需要 {1}，得到 {2}）",
                            &[
                                &dname,
                                &format!("{:?}", need_sorted),
                                &format!("{:?}", got_sorted),
                            ],
                        );
                    } else {
                        for (n, t) in &need {
                            let got = fmap.get(n).unwrap();
                            if **got != *t {
                                self.err("E4034", &e.tok, "C-15", "字段 `{0}` 类型不匹配：{1} vs {2}", &[&n, &self.ts(t), &self.ts(got)]);
                            }
                        }
                    }
                    self.sl(e.id).conv = Some("record2struct");
                    return t_named(DefId::Id(d), Vec::new());
                }
            }
            // 泛型 struct：从实参按位对应字段推断类型实参（GX-04）
            let d = self.infer_struct_targs(e, d, args);
            let dname = self.typedefs[d as usize].name.clone();
            return self.construct(e, args, d, &dname);
        }
        if kind == "enum" {
            // P0-4：整数 → enum 转换（`Color(5)`）；值域校验交给运行时/用户
            if args.len() == 1 {
                let at = self.check_expr(&args[0].k.expr, None);
                if matches!(&*at, TyS::Int(..)) {
                    let s = self.sl(e.id);
                    s.conv = Some("cast");
                    s.cast_to = Some(Rc::new(TyS::Enum(d)));
                    return Rc::new(TyS::Enum(d));
                }
            }
            self.err("E4019", &e.tok, "C-17", "enum 只能从整数转换（写 `{0}(整数)`）", &[&dname]);
            return Rc::new(TyS::Enum(d));
        }
        if kind == "interface" {
            if args.len() == 1 {
                let at = self.check_expr(&args[0].k.expr, None);
                if let TyS::Named(DefId::Id(src), _) = &*at {
                    if self.implements(*src, d) {
                        self.sl(e.id).conv = Some("upcast");
                        return t_named(DefId::Id(d), Vec::new());
                    }
                }
            }
            self.err("E5003", &e.tok, "C-14", "interface 只能从实现它的类构造", &[]);
            return t_named(DefId::Id(d), Vec::new());
        }
        self.err("E5004", &e.tok, "N-20", "`{0}` 不是可构造类型", &[&dname]);
        t_object()
    }

    fn construct(&mut self, e: &ast::EPtr, args: &[ast::N<ast::Arg>], d: u32, ctor_name: &str) -> Ty {
        let (dname, dkind, dgenerics) = {
            let td = &self.typedefs[d as usize];
            (td.name.clone(), td.kind, td.generics.clone())
        };
        // constructor 是实例化的唯一通行证：没有声明 constructor 的类不可 new。
        // 与 E3008（有字段必须有 constructor）分工：有字段没构造 → 只报 E3008（在声明处，
        // 教用户补构造）；零字段没构造 → 只报 E4042（在 new 处，教用户改用静态调用）。
        // 一处误用恰好一条诊断，两条规则合起来"有 constructor ⇔ 可 new"。
        // 只对 class 生效——struct/enum 没有 constructor 概念，维持原判定。
        let td = &self.typedefs[d as usize];
        let is_class = td.kind == "class";
        let has_ctor = !td.ctors.is_empty();
        let has_fields = !td.fields.is_empty();
        if is_class && !has_ctor && !has_fields {
            self.err("E4042", &e.tok, "N-20", "`{0}` 没有 constructor，不能 new\n  = 它的静态方法请直接用类名调用：`{1}.xxx(...)`\n  = 如果确实需要实例，请先为 `{2}` 添加 constructor", &[&dname, &dname, &dname]);
            return t_object();
        }
        if is_class {
            // 只有 class 才需要查找/检查 constructor
            // self.err 会产生可变借用，td 的不可变借用在此点结束；下面重新获取
            let td = &self.typedefs[d as usize];
            let ctor_fid = match td.ctors.get(ctor_name) {
                Some(&fid) => fid,
                None => {
                    // 模块类构造兜底：ctor 在 ctors 表中以书写名注册（如 `Template`），
                    // 而模块内/跨模块构造调用传进来的是模块限定名（如 `template__Template`）。
                    // 去掉 `模块__` 前缀后重查一次，命中则按原 ctor 处理。
                    let stripped = match ctor_name.rfind("__") {
                        Some(pos) => &ctor_name[pos + 2..],
                        None => ctor_name,
                    };
                    match (stripped != ctor_name).then(|| td.ctors.get(stripped)).flatten() {
                        Some(&fid) => fid,
                        None => {
                            // 没有任何 constructor：E3008（有字段）或 E4042（零字段）已在别处报告
                            if !has_ctor {
                                return t_object();
                            }
                            // 有 constructor 但名字不匹配：报 E4043
                            self.err("E4043", &e.tok, "N-20", "类 `{0}` 没有名为 `{1}` 的构造函数", &[&dname, &ctor_name]);
                            return t_object();
                        }
                    }
                }
            };
            let params: Vec<(String, Ty, Option<BorrowKind>)> = self.funcs[ctor_fid].params.clone();
            let ctor_pack = self.funcs[ctor_fid].varargs_pack;
            let fixed_count = if ctor_pack {
                params.len().saturating_sub(1)
            } else {
                params.len()
            };
            let pack_elem = self.varargs_pack_elem(ctor_fid);
            if !self.arity_ok(ctor_fid, args.len()) {
                self.err("E4031", &e.tok, "N-20", "`{0}` 的构造函数 `{1}` 需要 {2} 个实参，得到 {3}", &[&dname, &ctor_name, &fixed_count, &args.len()]);
            }
            for (i, a) in args.iter().enumerate() {
                let exp = if ctor_pack && i >= fixed_count {
                    pack_elem.clone()
                } else {
                    params.get(i).map(|p| p.1.clone())
                };
                self.check_expr(&a.k.expr, exp.as_ref());
                if let Some(ex) = &exp {
                    self.coerce(&a.k.expr, ex, "构造实参");
                    // 与普通函数调用一致：数组实参按「借用视图」传入（不 move），
                    // 调用方保留所有权，源变量构造后仍可继续使用；其余引用型
                    // （Map / Object / class / Nullable(引用)）维持 move，避免构造
                    // 函数把指针存入堆字段后与源变量双重释放（nullsafe_test.ax
                    // 的 User(Profile? p) double free 根因）。数组入字段时后端
                    // assign_ast 走 container_elem_dup 深拷贝，独占堆缓冲。
                    let is_borrow = a.k.borrow
                        || params.get(i).map(|p| p.2.is_some()).unwrap_or(false);
                    if self.arg_moves(ex, is_borrow) {
                        self.take(&a.k.expr);
                    }
                }
            }
        } else {
            // struct/enum：只需给每个实参做类型检查，以便后续 struct_literal 能正确生成嵌套初始化
            for a in args {
                self.check_expr(&a.k.expr, None);
            }
        }
        let s = self.sl(e.id);
        s.ckind = Some("ctor");
        if dkind == "enum" {
            return Rc::new(TyS::Enum(d));
        }
        t_named(
            DefId::Id(d),
            dgenerics
                .iter()
                .map(|(g, _)| Rc::new(TyS::Param(g.clone())) as Ty)
                .collect(),
        )
    }

    fn check_new(&mut self, e: &ast::EPtr, expected: Option<&Ty>) -> Ty {
        // @nogc：函数体内不得出现 `new` 表达式（堆分配）
        if let Some(f) = self.current_func {
            if self.funcs[f].is_nogc {
                let fname = self.funcs[f].name.clone();
                self.err(
                    "E6017",
                    &e.tok,
                    "文稿 9.3",
                    "`@nogc` 函数 `{0}` 内不得出现 `new` 表达式（堆分配）",
                    &[&fname],
                );
                return t_object();
            }
        }
        let (path, targs, args) = match &e.k {
            Expr::New { path, targs, args } => (path, targs, args),
            _ => unreachable!(),
        };
        // `new Type<T>(...)` 已废除：泛型类构造请使用 `Type<T>(...)`（省略 new 关键字）
        if !targs.is_empty() {
            let type_path = path.join(".");
            self.err(
                "E5006",
                &e.tok,
                "N-20",
                "`new {0}<...>(...)` 不支持，请写成 `{0}<...>(...)`（省略 new 关键字）",
                &[&type_path],
            );
            return t_object();
        }
        // 从 path 中提取类型名和 constructor 名：
        //   ClassName()          → type="ClassName", ctor="ClassName"
        //   ClassName.from_json() → type="ClassName", ctor="from_json"
        //   mod.Type()           → type="Type" (module qualified), ctor="Type"
        //   mod.Type.from_json()  → type="Type", ctor="from_json"
        let type_name = if path.len() == 1 {
            path[0].clone()
        } else {
            // 多段路径：默认最后一段为类型名（兼容 mod.Type / Outer.Inner）。
            // 若后续类型查找失败，再回退：把最后一段当 constructor 名，
            // path[..len-1] 当类型路径。
            path.last().unwrap().clone()
        };
        let mut ctor_name = type_name.clone();
        let mut type_path = path.clone();

        // 1) 模块限定：`new mod.Type(...)`（文稿 9.2）
        // 模块路径可多段（`new shop.model.Product(...)`），末段才是类型名
        let mut d: Option<u32> = None;
        let mut module_qualified = false;
        if type_path.len() >= 2 {
            if let Some((k, canon)) = self.view_of(&type_path) {
                if canon != "*builtin*" {
                    if k + 1 == type_path.len() {
                        // `new mod.Type(...)`：最后一段是类型名
                        module_qualified = true;
                        let view = type_path[..k].join(".");
                        let export = &type_path[k];
                        if !self.export_allowed(&view, export) {
                            let src = self.view_display(&view);
                            self.err("E3030", &e.tok, "文稿 9.2", "`{0}` 不在 `import {1}.{{...}}` 的具名导入清单里", &[&export, &src]);
                            return t_object();
                        }
                        d = self
                            .module_exports
                            .get(&canon)
                            .and_then(|m| m.get(export))
                            .and_then(|s| match s {
                                ExportSym::Type(d) => Some(*d),
                                _ => None,
                            });
                        if d.is_none() {
                            self.err("E3030", &e.tok, "文稿 9.1", "模块 `{0}` 没有公开类型 `{1}`", &[&view, &export]);
                            return t_object();
                        }
                    } else if k + 1 < type_path.len() {
                        // `new mod.Outer.Inner(...)`：模块类型 + 嵌套类型
                        // 或者 `new mod.ClassName.ctorName(...)`：模块类型 + 命名 constructor
                        // 先按嵌套类型处理；若失败，再按命名 constructor 处理
                        let view = type_path[..k].join(".");
                        let export = &type_path[k];
                        if !self.export_allowed(&view, export) {
                            let src = self.view_display(&view);
                            self.err("E3030", &e.tok, "文稿 9.2", "`{0}` 不在 `import {1}.{{...}}` 的具名导入清单里", &[&export, &src]);
                            return t_object();
                        }
                        let sym = self
                            .module_exports
                            .get(&canon)
                            .and_then(|m| m.get(export));
                        match sym {
                            Some(ExportSym::Type(d0)) => {
                                module_qualified = true;
                                // 沿 nested 表逐段查找嵌套类型
                                let mut cur = *d0;
                                let mut found = true;
                                for i in (k + 1)..type_path.len() {
                                    let inner = self.typedefs[cur as usize].nested.get(&type_path[i]).copied();
                                    match inner {
                                        Some(iid) => cur = iid,
                                        None => {
                                            found = false;
                                            break;
                                        }
                                    }
                                }
                                if found {
                                    d = Some(cur);
                                } else {
                                    // 回退：把最后一段当 constructor 名
                                    if type_path.len() >= 3 {
                                        ctor_name = type_path[type_path.len() - 1].clone();
                                        type_path = type_path[..type_path.len() - 1].to_vec();
                                        // 重新用 type_path 做模块限定查找
                                        if let Some((k2, canon2)) = self.view_of(&type_path) {
                                            if canon2 != "*builtin*" {
                                                let view2 = type_path[..k2].join(".");
                                                let export2 = &type_path[k2];
                                                if self.export_allowed(&view2, export2) {
                                                    if let Some(sym2) = self.module_exports.get(&canon2).and_then(|m| m.get(export2)) {
                                                        match sym2 {
                                                            ExportSym::Type(d0) => {
                                                                let mut cur = *d0;
                                                                let mut found2 = true;
                                                                for i in (k2 + 1)..type_path.len() {
                                                                    let inner = self.typedefs[cur as usize].nested.get(&type_path[i]).copied();
                                                                    match inner {
                                                                        Some(iid) => cur = iid,
                                                                        None => { found2 = false; break; }
                                                                    }
                                                                }
                                                                if found2 {
                                                                    d = Some(cur);
                                                                }
                                                            }
                                                            _ => {}
                                                        }
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                            _ => {
                                self.err("E3030", &e.tok, "文稿 9.1", "模块 `{0}` 没有公开类型 `{1}`", &[&view, &export]);
                                return t_object();
                            }
                        }
                    }
                }
            }
        }
        // 2) 裸名 / 本模块限定名
        if d.is_none() {
            d = self.lookup_type_name(&type_name, &e.tok);
        }
        if type_path.len() > 1 && !module_qualified && d.is_none() {
            // 尝试嵌套类型：Outer.Inner
            d = self
                .types
                .get(&type_path[0])
                .and_then(|o| self.typedefs[*o as usize].nested.get(&type_path[1]).copied());
        }
        // 3) 若仍未找到类型，且 path 有 2+ 段，回退：最后一段为 constructor 名
        if d.is_none() && path.len() >= 2 {
            ctor_name = path[path.len() - 1].clone();
            let type_path_trimmed = &path[..path.len() - 1];
            if type_path_trimmed.len() == 1 {
                d = self.lookup_type_name(&type_path_trimmed[0], &e.tok);
            } else {
                d = self
                    .types
                    .get(&type_path_trimmed[0])
                    .and_then(|o| self.typedefs[*o as usize].nested.get(&type_path_trimmed[1]).copied());
            }
        }
        if type_name == "Arena" {
            for a in args {
                self.check_expr(&a.k.expr, None);
            }
            return t_named(DefId::Name("Arena"), Vec::new());
        }
        let d = match d {
            None => {
                if is_reserved(&type_name) {
                    self.err("E2012", &e.tok, "G-9", "`new` 不能用于内建类型 `{0}`", &[&type_name]);
                } else {
                    self.err("E3003", &e.tok, "N-7", "未定义的类型 `{0}`", &[&type_name]);
                }
                return t_object();
            }
            Some(d) => d,
        };
        if self.typedefs[d as usize].kind != "class" {
            self.err("E2012", &e.tok, "G-9", "`new` 只能用于 class（struct/enum/interface 不需要 new）", &[]);
            return t_object();
        }
        if self.typedefs[d as usize].class_kind.is_abstract() {
            let cls_name = self.typedefs[d as usize].name.clone();
            self.err("E4001", &e.tok, "T-5", "抽象类 `{0}` 不能直接 `new` 实例化，只能作为基类被继承", &[&cls_name]);
            return t_object();
        }
        // 泛型类实例化（GX-04 / P1 泛型特化）：
        // 1) 显式类型实参 `new Box<int>(1)` → 直接物化该实例；
        // 2) 否则从期望类型或 ctor 实参推断 `new Box(1)`。
        let d = if targs.is_empty() {
            self.infer_new_targs(e, d, args, expected)
        } else {
            self.materialize_explicit(d, targs, &e.tok)
        };
        self.construct(e, args, d, &ctor_name)
    }

    /// 显式类型实参 → 具体实例（P1 泛型特化）：
    /// `T<args>(...)` 构造与 `T<args>.静态方法(...)` 的公共入口。
    /// 非泛型类型写了实参、或实参个数不符，报 `E4035` 并返回原模板
    /// （让后续检查继续走非泛型路径，避免连锁报错）；空实参直接返回原 id。
    pub(crate) fn materialize_explicit(
        &mut self,
        d: u32,
        targs: &[ast::TPtr],
        tok: &crate::frontend::lexer::Tok,
    ) -> u32 {
        if targs.is_empty() {
            return d;
        }
        let tys: Vec<Ty> = targs.iter().map(|t| self.resolve_type(t)).collect();
        let (ngen, dname) = {
            let td = &self.typedefs[d as usize];
            (td.generics.len(), td.name.clone())
        };
        if ngen == 0 {
            self.err("E4035", tok, "G-1", "`{0}` 不是泛型类型，不能写类型实参", &[&dname]);
            return d;
        }
        if ngen != tys.len() {
            self.err(
                "E4035",
                tok,
                "G-1",
                "`{0}` 需要 {1} 个类型实参，实际得到 {2} 个",
                &[&dname, &ngen, &tys.len()],
            );
            return d;
        }
        self.materialize(d, &tys, tok)
    }

    /// 泛型 struct 的构造推断：实参按位对应模板字段，统一出 `T` → 实例。
    fn infer_struct_targs(
        &mut self,
        e: &ast::EPtr,
        d: u32,
        args: &[ast::N<ast::Arg>],
    ) -> u32 {
        let ngen = self.typedefs[d as usize].generics.len();
        if ngen == 0 {
            return d;
        }
        let fields: Vec<Ty> = self.typedefs[d as usize]
            .fields
            .iter()
            .map(|f| f.1.clone())
            .collect();
        let names: Vec<String> = self.typedefs[d as usize]
            .generics
            .iter()
            .map(|g| g.0.clone())
            .collect();
        let mut arg_tys: Vec<Ty> = Vec::with_capacity(args.len());
        for a in args {
            if matches!(a.k.expr.k, Expr::AnonFunc { .. }) {
                arg_tys.push(t_object());
                continue;
            }
            arg_tys.push(self.check_expr(&a.k.expr, None));
        }
        let mut subst: HashMap<String, Ty> = HashMap::new();
        for (i, aty) in arg_tys.iter().enumerate() {
            if let Some(fty) = fields.get(i) {
                self.unify(fty, aty, &names, &mut subst);
            }
        }
        let targs: Vec<Ty> = names
            .iter()
            .map(|n| subst.get(n).cloned().unwrap_or_else(t_object))
            .collect();
        if targs.iter().any(|t| matches!(&**t, TyS::Object)) {
            let dname = self.typedefs[d as usize].name.clone();
            self.err(
                "E4037",
                &e.tok,
                "T-16",
                "无法推断 `{0}` 的类型实参；给变量标注类型，或把构造实参写成具体类型",
                &[&dname],
            );
            return d;
        }
        self.materialize(d, &targs, &e.tok)
    }

    /// 泛型类的 `new` 目标解析：期望类型命中实例 → 直接用；否则用 ctor
    /// 形参（含 `Param`）对实参做统一；推不出报 `E4037`。
    fn infer_new_targs(
        &mut self,
        e: &ast::EPtr,
        d: u32,
        args: &[ast::N<ast::Arg>],
        expected: Option<&Ty>,
    ) -> u32 {
        let ngen = self.typedefs[d as usize].generics.len();
        if ngen == 0 {
            return d;
        }
        // 1) ctor 形参统一推断（匿名函数没有目标类型会报 E4043，推断期跳过）。
        //    实参推断优先于期望类型：`Box<int> b = new Box(new Box(1))` 这类
        //    写错实参的代码要报"实参与 T 不符"，而不是被期望类型悄悄带过。
        // 2) 推不出再看期望类型是否已是本模板的实例（零参构造等场景）。
        let dname = self.typedefs[d as usize].name.clone();
        let ctor_params: Vec<(String, Ty, Option<BorrowKind>)> = match self.typedefs[d as usize].ctors.get(&dname).copied() {
            Some(c) => self.funcs[c].params.clone(),
            None => Vec::new(),
        };
        let mut arg_tys: Vec<Ty> = Vec::with_capacity(args.len());
        for a in args {
            if matches!(a.k.expr.k, Expr::AnonFunc { .. }) {
                arg_tys.push(t_object());
                continue;
            }
            arg_tys.push(self.check_expr(&a.k.expr, None));
        }
        let names: Vec<String> = self.typedefs[d as usize]
            .generics
            .iter()
            .map(|g| g.0.clone())
            .collect();
        let mut subst: HashMap<String, Ty> = HashMap::new();
        for (i, aty) in arg_tys.iter().enumerate() {
            if let Some(p) = ctor_params.get(i) {
                self.unify(&p.1, aty, &names, &mut subst);
            }
        }
        let targs: Vec<Ty> = names
            .iter()
            .map(|n| subst.get(n).cloned().unwrap_or_else(t_object))
            .collect();
        if !targs.iter().any(|t| matches!(&**t, TyS::Object)) {
            return self.materialize(d, &targs, &e.tok);
        }
        // 2) 期望类型兜底
        if let Some(t) = expected {
            if let TyS::Named(DefId::Id(id), _) = &**t {
                if let Some((tmpl, _)) = self.mat_of.get(id) {
                    if *tmpl == d {
                        return *id;
                    }
                }
            }
        }
        let dname = self.typedefs[d as usize].name.clone();
        self.err(
            "E4037",
            &e.tok,
            "T-16",
            "无法推断 `{0}` 的类型实参；给变量标注类型，或把构造实参写成具体类型",
            &[&dname],
        );
        d
    }
}

/// 内建约束（文稿 7.1）对标量类型的满足判定；`None` 表示非标量，
/// 由调用方回落到接口实现（`implements`）检查：
/// - `Comparable`：int/uint/bool/string/decimal/enum 满足；float/float32 不满足
/// - `Hashable`：同 `Comparable` 的标量集（对齐 map 键 E4018 白名单）
/// - `Printable`：全部标量（含 float，均有内建 toString/显示路径）
fn builtin_scalar_verdict(c: &str, ty: &Ty) -> Option<bool> {
    let scalar = matches!(
        &**ty,
        TyS::Bool | TyS::Str | TyS::Decimal | TyS::Int(..) | TyS::Enum(_)
    );
    match c {
        "Comparable" | "Hashable" => Some(match &**ty {
            TyS::Float | TyS::Float32 => false,
            t if scalar => true,
            _ => return None,
        }),
        "Printable" => Some(scalar || matches!(&**ty, TyS::Float | TyS::Float32)),
        _ => None,
    }
}
