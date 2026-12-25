//! FnGen 的表达式级 C 生成 + match 语句。
//!
//! 借用约定：所有节点都从 `&'a` 的 AST 借用（不 clone EPtr——clone 出来的
//! 盒子的生命周期只有函数栈帧，无法传给需要 `&'a` 的递归 gen）。

use crate::frontend::ast::{self, BorrowKind, Expr, Pat, SPart, Stmt};
use crate::backend::{cstr, san, tag_of, AX_FAIL, AX_OK};
use crate::sema::{ConstVal, camel_member};
use crate::types::*;

use super::codegen_fn::{BinInfo, DeferAction, FnGen, err_kind_code};

/// enum 变体 → 判别值的 C 常量（显式判别值优先，回退到下标；P0-4）。
fn variant_val(td: Option<&crate::sema::TypeDef>, var: &str) -> u32 {
    let idx = td
        .and_then(|t| t.variants.iter().position(|v| v == var))
        .unwrap_or(0);
    match td.and_then(|t| t.variant_vals.get(idx)) {
        Some(v) => *v as u32,
        None => idx as u32,
    }
}

impl<'s, 'a, 'c> FnGen<'s, 'a, 'c> {
    // ---------- 统一出口 ----------

    /// 兼容入口：转换已统一到 gen 的出口，这里只做一次转发，不要重复 coerce。
    pub fn gen_to(&mut self, e: &'a ast::EPtr, want: &Ty) -> String {
        self.gen(e, Some(want), false, false)
    }

    /// ref 形参实参：字段链 / 数组元素 / 解引用是真实左值，必须传其地址，
    /// 不能走 `gen()` 的值拷贝临时——否则 `bump(o.inner.x)`、`bump(&o.inner.x)`
    /// 把修改落到副本上，原对象不变（与赋值路径的 lvalue_expr 修复配套）。
    /// 返回 None 表示非左值链，调用方维持原有兜底。
    /// map 索引返回副本（写不回容器），刻意排除。
    fn ref_lvalue_arg(&mut self, e: &'a ast::EPtr) -> Option<String> {
        match &e.k {
            // `*p` 的地址就是 p 本身；recv_c 会把它 hoist 成值临时，必须绕开
            Expr::Deref { operand } => {
                let pt = self.ty_or_int(operand.id);
                let pv = self.gen(operand, None, false, false);
                return Some(self.declare(&pt, &pv));
            }
            Expr::FieldAccess { .. } => {}
            Expr::Index { recv, .. } => {
                if matches!(&*self.ty_or_int(recv.id), TyS::Map(..)) {
                    return None;
                }
            }
            _ => return None,
        }
        let (lv, is_ptr) = self.lvalue_expr(e);
        // class 实例的 C 形态本身就是指针，ref 形参直接收该指针，不再取 &
        Some(if is_ptr { lv } else { format!("&({})", lv) })
    }

    /// ref 实参的统一入口：Path（局部变量 / ref 形参 / 全局变量）与左值链
    /// 全部在此判定。返回 None 表示需要走调用点的"值拷贝临时"兜底。
    fn ref_arg_c(&mut self, e: &'a ast::EPtr, ty: &Ty) -> Option<String> {
        if let Expr::Path { .. } = &e.k {
            let mut by_value_param = false;
            if let Some(crate::sema::Res::Local(vi)) = self.res_of(e.id) {
                let b = vi.borrow();
                let (base, _) = self.var_c(e);
                if b.is_param && b.borrow.is_some() {
                    return Some(base);
                } else if !b.is_param {
                    // class/handle/Object 等在 C 层已是指针，ref 形参直接收该指针，
                    // 不再取 &，避免生成 ax_file** 而期望 ax_file*。
                    if self.cg.is_ref_type(ty) {
                        return Some(base);
                    }
                    return Some(format!("&{}", base));
                }
                by_value_param = true;
            }
            if !by_value_param {
                if let Some(crate::sema::Res::Global(name)) = self.res_of(e.id) {
                    return Some(format!("&{}__{}", self.cg.module_prefix, san(&name)));
                }
            }
            // 按值形参：沿用原语义（落临时再取地址，不把修改写回局部形参）
            return None;
        }
        // `&x` / `&mut x` 作为 ref 形参实参：AddrOf 已包装取地址，
        // 直接生成 &operand。但若 operand 本身已是 ref 形参（C 层已是指针），
        // self.gen(operand) 已返回指针值，不再额外取地址，避免双重引用。
        if let Expr::AddrOf { operand, .. } = &e.k {
            // 操作数是字段链 / 数组元素等左值时，用 ref_lvalue_arg 生成真实地址，
            // 避免 gen() 把中间层 hoist 成值副本导致修改不写回原对象
            if matches!(&operand.k, Expr::FieldAccess { .. } | Expr::Index { .. }) {
                if let Some(v) = self.ref_lvalue_arg(operand) {
                    return Some(v);
                }
            }
            let v = self.gen(operand, None, false, false);
            // v 是操作数的值（如 v_tmp），需加 & 才得到地址（如 &v_tmp = ax_str*）
            return Some(format!("&{}", v));
        }
        let _ = ty;
        self.ref_lvalue_arg(e)
    }

    /// method_call 各子分支（static / gmethod / super / virtual）的实参转换：
    /// ref 形参统一走 ref_arg_c，非 ref 维持原 gen 转换。
    /// 命名可变参数 `... T name` 打包：把 `args[from..]` 按元素类型 `T` 收集为
    /// `T[]` 临时数组（`ax_arr_of`），无额外实参时传空数组。
    /// `temp_decls = Some` 时声明收集到调用前的批次，否则立即 emit；
    /// 临时数组登记当前块退出时 drop。
    fn pack_varargs_c(
        &mut self,
        elem: &Ty,
        args: &'a [ast::N<ast::Arg>],
        from: usize,
        mut temp_decls: Option<&mut Vec<String>>,
    ) -> String {
        let n = args.len().saturating_sub(from);
        if n == 0 {
            return "((ax_arr){0, 0, NULL})".to_string();
        }
        let etc = self.cg.ct(elem);
        let mut vals = Vec::with_capacity(n);
        for a in &args[from..] {
            vals.push(self.gen(&a.k.expr, Some(elem), false, false));
        }
        let lit = format!(
            "ax_arr_of(({}[]){{ {} }}, {}, (int64_t)sizeof({}))",
            etc,
            vals.join(", "),
            n,
            etc
        );
        let arr_ty = t_array(elem.clone(), None);
        let (temp, decl) = self.declare_deferred(&arr_ty, &lit);
        match temp_decls.as_deref_mut() {
            Some(v) => v.push(decl),
            None => self.emit(decl),
        }
        if let Some(h) = self.cg.drop_helper(&arr_ty) {
            if let Some(d) = self.defers.last_mut() {
                d.push(DeferAction::DropHelper(h, temp.clone()));
            }
        }
        temp
    }

    /// 方法/构造/父类方法调用的实参列表：固定形参按原有 `method_arg_c` 生成，
    /// 命名可变参数（`varargs_pack`）把尾部实参打包为末位 `T[]` 实参。
    fn call_args_packed(
        &mut self,
        fid: usize,
        params: &[(String, Ty, Option<BorrowKind>)],
        args: &'a [ast::N<ast::Arg>],
    ) -> Vec<String> {
        let pack = self.cg.s.funcs[fid].varargs_pack;
        let fixed = if pack {
            params.len().saturating_sub(1)
        } else {
            params.len()
        };
        let mut out = Vec::new();
        for (i, a) in args.iter().take(fixed).enumerate() {
            out.push(self.method_arg_c(params.get(i), &a.k.expr));
        }
        if pack {
            let elem = match params.last().map(|p| &*p.1) {
                Some(TyS::Array(e, _)) => e.clone(),
                _ => t_object(),
            };
            out.push(self.pack_varargs_c(&elem, args, fixed, None));
        }
        out
    }

    fn method_arg_c(
        &mut self,
        p: Option<&(String, Ty, Option<BorrowKind>)>,
        e: &'a ast::EPtr,
    ) -> String {
        if let Some(p) = p {
            if p.2.is_some() {
                if let Some(v) = self.ref_arg_c(e, &p.1) {
                    return v;
                }
                let val = self.gen(e, Some(&p.1), false, false);
                let temp = self.declare(&p.1, &val);
                return format!("&{}", temp);
            }
            // 按值形参：若实参已显式取地址（&x）且类型在 C 层已是指针（如 File），
            // 直接传 x，避免生成 &x（ax_file**）而期望 ax_file*。
            if matches!(&e.k, Expr::AddrOf { .. }) && self.cg.is_ref_type(&p.1) {
                if let Expr::AddrOf { operand, .. } = &e.k {
                    return self.gen(operand, None, false, false);
                }
            }
            return self.gen(e, Some(&p.1), false, false);
        }
        self.gen(e, None, false, false)
    }

    fn coerce_c(
        &mut self,
        v: String,
        src: &Ty,
        dst: &Ty,
        tok: &'a crate::frontend::lexer::Tok,
    ) -> String {
        if let TyS::Nullable(dinner) = &**dst {
            if src == dinner {
                return format!("({}){{ 1, {} }}", self.cg.ct(dst), v);
            }
        }
        if let (TyS::Result(dinner), TyS::Result(sinner)) = (&**dst, &**src) {
            if sinner == dinner {
                return v;
            }
            // result<null> / result<T> 统一到目标载荷类型
            let inner = dinner.clone();
            if matches!(&**sinner, TyS::Null) {
                let zero = if matches!(&*inner, TyS::Nullable(_)) {
                    format!("({}){{0}}", self.cg.ct(&inner))
                } else {
                    "0".to_string()
                };
                let dstc = self.cg.ct(dst);
                return format!("({}){{ .tag = {}, .u.ok = {} }}", dstc, AX_OK, zero);
            }
        }
        if matches!(&**dst, TyS::Object) && !matches!(&**src, TyS::Object) {
            // null → object：Object 在 C 层是 ax_box* 指针，可直接用 NULL，
            // 无需装箱（装箱会生成非法的 int64_t t1 = NULL;，导致 gcc 失败）。
            if matches!(&**src, TyS::Null) {
                return "NULL".to_string();
            }
            return self.box_(v, src);
        }
        // 解箱（object → 具体类型，文稿 6.7）：目标类型已知时自动进行，
        // 运行时核对盒内类型标签，不符即终止。装箱的逆操作，与 cast 表达式
        // 的显式 `T(o)` 检查完全相同。
        if matches!(&**src, TyS::Object) && !matches!(&**dst, TyS::Object) {
            return self.unbox(v, dst, tok);
        }
        // 上转到 interface（GAP #13）：组装胖指针 { obj, vt }，vt 指向
        // (类, interface) 专属 shim 虚表；接收者调用时经 tv.vt 动态派发。
        if let Some(fat) = self.iface_upcast(&v, src, dst) {
            return fat;
        }
        // 上转（子类实例 → 父类指针）：布局兼容（父类字段排在最前），
        // 但 C 看到的是两个不同的 struct 指针类型，不显式强转会刷
        // -Wincompatible-pointer-types（GAP #14）。
        if let Some(target) = self.upcast_target(src, dst) {
            return format!("({}){}", self.cg.ct(&target), v);
        }
        // P7：联合类型转换
        // 1) 单类型 → Union：打标签，封装为 Union_<hash> 结构体
        if let TyS::Union(dst_members) = &**dst {
            if !matches!(&**src, TyS::Union(_)) {
                if let Some(i) = dst_members.iter().position(|m| **m == **src) {
                    let tv = self.tmpn();
                    let dstc = self.cg.ct(dst);
                    self.emit(format!("{} {};", dstc, tv));
                    self.emit(format!("{}.tag = {}u;", tv, i as u32));
                    let member = &dst_members[i];
                    let memberc = self.cg.ct(member);
                    let coerced = self.coerce_c(v, src, member, tok);
                    self.emit(format!("{}.u.v{} = {};", tv, i, coerced));
                    return tv;
                }
            }
        }
        // 2) Union → 单类型：运行时检查标签，提取对应字段
        if let TyS::Union(src_members) = &**src {
            if !matches!(&**dst, TyS::Union(_)) {
                if let Some(i) = src_members.iter().position(|m| **m == **dst) {
                    let tv = self.declare(src, &v);
                    let pa = self.pos_args(tok);
                    self.emit(format!(
                        "if ({}.tag != {}u) ax_trap(108, {}, \"union type mismatch\");",
                        tv, i as u32, pa
                    ));
                    let dstc = self.cg.ct(dst);
                    return format!("({}){}.u.v{}", dstc, tv, i);
                }
            }
        }
        // 3) Union → Union：按源 tag 提取，再按目标成员重新打标签
        if let (TyS::Union(src_members), TyS::Union(dst_members)) = (&**src, &**dst) {
            let tv = self.declare(src, &v);
            let dstc = self.cg.ct(dst);
            let rv = self.tmpn();
            self.emit(format!("{} {};", dstc, rv));
            for (si, sm) in src_members.iter().enumerate() {
                if let Some(di) = dst_members.iter().position(|dm| **dm == **sm) {
                    let memberc = self.cg.ct(&dst_members[di]);
                    let extracted = format!("{}.u.v{}", tv, si);
                    let coerced = self.coerce_c(extracted, sm, &dst_members[di], tok);
                    self.emit(format!(
                        "if ({}.tag == {}u) {{ {}.tag = {}u; {}.u.v{} = ({}){}; }}",
                        tv, si as u32,
                        rv, di as u32,
                        rv, di,
                        memberc, coerced
                    ));
                }
            }
            let pa = self.pos_args(tok);
            self.emit(format!(
                "if ({}.tag >= {}u) ax_trap(108, {}, \"union type mismatch\");",
                tv, src_members.len() as u32, pa
            ));
            return rv;
        }
        v
    }

    /// src 类实现 dst interface 时返回 Some(胖指针 C 形态)；dst 也可以是
    /// 可空 interface（外面包一层 axopt）。
    fn iface_upcast(&mut self, v: &str, src: &Ty, dst: &Ty) -> Option<String> {
        let (d, dst_args, nullable) = match &**dst {
            TyS::Named(DefId::Id(i), args) => (*i, args.clone(), false),
            TyS::Nullable(inner) => match &**inner {
                TyS::Named(DefId::Id(i), args) => (*i, args.clone(), true),
                _ => return None,
            },
            _ => return None,
        };
        let s = match &**src {
            TyS::Named(DefId::Id(c), _) => *c,
            _ => return None,
        };
        if d == s {
            return None;
        }
        let dd = self.cg.s.typedefs.get(d as usize)?;
        if dd.kind != "interface" {
            return None;
        }
        let sd = self.cg.s.typedefs.get(s as usize)?;
        if sd.kind != "class" || !self.cg.s.implements(s, d) {
            return None;
        }
        // 胖指针本体为接口类型本身（如 Iface_FSFile），不可空；若 dst 是可空接口，
        // 外层再包一层 axopt_opt_<Iface>。内层不可用 axopt 结构体，否则 has/v
        // 字段会被误当成 obj/vt，导致 C 初始化类型不兼容。
        let sd_name = san(&sd.name);
        let vt_base = self.cg.iface_base_name(dd, &dst_args);
        let iface_ty = t_named(DefId::Id(d), dst_args.clone());
        let fat_ct = self.cg.ct(&iface_ty);
        let vt = format!("{}__{}__VT_", sd_name, vt_base);
        let fat = format!("({}){{ (void*){}, &{} }}", fat_ct, v, vt);
        if nullable {
            let outer = self.cg.ct(dst);
            Some(format!("({}){{ 1, {} }}", outer, fat))
        } else {
            Some(fat)
        }
    }

    /// src 是 dst 的严格子类时返回 Some(dst)，其余返回 None。仅限 class →
    /// class 的裸指针场景（可空目标是 axopt 结构体、interface 是胖指针
    /// ——分别属另一套表示与 GAP #13，不走这条强转）。
    fn upcast_target(&self, src: &Ty, dst: &Ty) -> Option<Ty> {
        let d = match &**dst {
            TyS::Named(DefId::Id(i), _) => *i,
            _ => return None,
        };
        let s = match &**src {
            TyS::Named(DefId::Id(i), _) => *i,
            _ => return None,
        };
        if d == s {
            return None;
        }
        let dd = self.cg.s.typedefs.get(d as usize)?;
        if dd.kind != "class" {
            return None;
        }
        // src 沿 super 链向上找 dst；链上出现非 class（不该发生）即停。
        let mut cur = self.cg.s.typedefs.get(s as usize).and_then(|t| t.parent);
        while let Some(i) = cur {
            if i == d {
                return Some(dst.clone());
            }
            cur = self
                .cg
                .s
                .typedefs
                .get(i as usize)
                .filter(|t| t.kind == "class")
                .and_then(|t| t.parent);
        }
        None
    }

    pub fn gen(
        &mut self,
        e: &'a ast::EPtr,
        want: Option<&Ty>,
        inline: bool,
        discard: bool,
    ) -> String {
        // try 块内的隐式展开：这个节点的静态类型是 T，但表达式本身产出 result<T>。
        // 先生成 result 值，再按"失败跳 catch"展开，等价于用户写了 `expr try`。
        if !self.suppress_implicit
            && self
                .cg
                .slot(&e.id)
                .map_or(false, |s| s.implicit_try)
        {
            self.suppress_implicit = true;
            let v = self._gen(e, None, false, false);
            let slot = self.cg.slot(&e.id).cloned().unwrap_or_default();
            // coerce 会把槽的 ty 改成目标类型；原始 result<T> 存在 implicit_try_res，
            // 用它声明 C 变量，避免把 axres_res_* 误声明成内层类型（如 ax_str）。
            let res_ty = slot
                .implicit_try_res
                .clone()
                .unwrap_or_else(|| t_result(self.ty_or_int(e.id)));
            let inner = match &*res_ty {
                TyS::Result(i) => i.clone(),
                _ => self.ty_or_int(e.id),
            };
            // Void/Never 内层类型：Result 无实际值，直接返回生成的值，无需包装为 result 结构体
            let is_void = matches!(&*inner, TyS::Void | TyS::Never);
            self.suppress_implicit = false;
            if is_void {
                return v;
            }
            let rv = self.declare(&res_ty, &v);
            self.emit_try_branch(&rv, &res_ty);
            return format!("{}.u.ok", rv);
        }
        // 统一出口：先生成表达式的 C 形态，再补 src→want 的表示层转换。
        // 各表达式分支自己只负责"按自己的类型生成值"，不要把 want 再往里塞——
        // 否则同一个转换会在内外两层各做一次（装箱会套两层盒子，可空会包两层结构体）。
        let v = self._gen(e, want, inline, discard);
        let want = match want {
            Some(w) => w,
            None => return v,
        };
        let src = match self.ty_opt(e.id) {
            Some(t) => t,
            None => return v,
        };
        // 若表达式是对局部变量的路径引用，且 slot.ty 已被 is x as Type 窄化（如 Union→int），
        // 则用 VarInfo 的原始类型作为 src，使 coerce_c 能插入联合体→单类型的运行时提取。
        // 否则 v_z（C 层仍是 Union 结构体）会直接被当作 int 使用，导致 gcc 类型不兼容。
        let src_for_coerce = if let Expr::Path { segs, .. } = &e.k {
            if segs.len() == 1 {
                if let Some(crate::sema::Res::Local(vi)) = self.res_of(e.id) {
                    let b = vi.borrow();
                    if b.ty != src {
                        b.ty.clone()
                    } else {
                        src.clone()
                    }
                } else {
                    src.clone()
                }
            } else {
                src.clone()
            }
        } else {
            src.clone()
        };
        if src_for_coerce == *want {
            return v;
        }
        let result = self.coerce_c(v, &src_for_coerce, want, &e.tok);
        // 向 Object 装箱（如 int/float/string → object 传给 compare/less 等 stdlib 函数）：
        // box_() 在堆上分配 ax_box，若不登记 scope-exit drop 则泄漏。
        // 将 box 结果绑定到局部变量，块退出时 ax_box_free 释放。
        if matches!(&**want, TyS::Object) {
            let temp = self.declare(want, &result);
            if let Some(h) = self.cg.drop_helper(want) {
                self.defers
                    .last_mut()
                    .unwrap()
                    .push(DeferAction::DropHelper(h, temp.clone()));
            }
            return temp;
        }
        result
    }

    fn _gen(
        &mut self,
        e: &'a ast::EPtr,
        want: Option<&Ty>,
        inline: bool,
        discard: bool,
    ) -> String {
        match &e.k {
            Expr::IntLit { value, .. } => {
                let ty = self.ty_opt(e.id);
                if *value > i64::MAX as i128 {
                    // 大于 int64 范围的 uint64 字面量使用 UINT64_C 宏
                    format!("UINT64_C({})", value)
                } else if let Some(t) = &ty {
                    if matches!(&**t, TyS::Decimal) {
                        return format!("ax_dec_from_i64(INT64_C({}))", value);
                    }
                    format!("INT64_C({})", value)
                } else {
                    format!("INT64_C({})", value)
                }
            }
            Expr::FloatLit { value, is_f32, .. } => {
                let mut s = super::float_repr(*value);
                if *is_f32 {
                    // C 的 float 字面量需加 f 后缀，否则默认为 double
                    if !s.ends_with('f') && !s.ends_with('F') {
                        s.push('f');
                    }
                }
                s
            }
            Expr::DecLit { coeff, scale, .. } => {
                format!("ax_dec_lit(\"{}\", {})", coeff, scale)
            }
            Expr::BoolLit { value } => {
                if *value {
                    "true".to_string()
                } else {
                    "false".to_string()
                }
            }
            Expr::NullLit => {
                let w_owned = self.ty_opt(e.id);
                let w: Option<&Ty> = want.or(w_owned.as_ref());
                match w {
                    Some(t) if matches!(&**t, TyS::Nullable(_)) => {
                        let tc = self.cg.ct(t);
                        format!("({}){{0}}", tc)
                    }
                    Some(t) => {
                        // 值类型结构体（kind: "struct"，如 Mutex/RWMutex/WaitGroup/Once）
                        // 不能用 `= NULL` 初始化（C 标准禁止），改为 `({ct}){0}` 零初始化。
                        // Object / class / interface 仍走 `NULL`（它们在 C 层是指针/胖指针）。
                        let is_struct = if let TyS::Named(DefId::Name(name), _) = &**t {
                            self.cg
                                .s
                                .types
                                .get(&**name)
                                .map(|&id| self.cg.s.typedefs[id as usize].kind)
                                == Some("struct")
                        } else {
                            false
                        };
                        let tc = self.cg.ct(t);
                        if is_struct {
                            format!("({}){{0}}", tc)
                        } else {
                            "NULL".to_string()
                        }
                    }
                    None => "NULL".to_string(),
                }
            }
            Expr::StrLit { .. } => self.str_lit(e),
            Expr::Path { .. } => self.path(e),
            Expr::This => "self".to_string(),
            Expr::ScopeRes { base, member } => {
                // `Base::field`：父类字段访问，生成 self->字段（类布局扁平化，父类字段在前）
                if member != "ctor" {
                    return format!("self->{}", san(member));
                }
                // `Base::ctor` 不应作为独立表达式出现，仅在 Call 中处理
                "NULL".to_string()
            }
            Expr::TupleLit { elems } => {
                let ty = self.ty_or_int(e.id);
                let mut vals = Vec::new();
                for (i, x) in elems.iter().enumerate() {
                    let v = self.gen(x, None, false, false);
                    vals.push(format!(".f{} = {}", i, v));
                }
                let tyc = self.cg.ct(&ty);
                format!("({}){{{}}}", tyc, vals.join(", "))
            }
            Expr::ArrayLit { .. } => self.array_lit(e, want),
            /// 类型字面量 `int[]` 等：空数组，生成零初始化的 ax_arr
            Expr::ArrayTypeLit { .. } => "((ax_arr){0, 0, NULL})".to_string(),
            Expr::BraceLit { .. } => self.brace_lit(e),
            Expr::Unary { .. } | Expr::AddrOf { .. } | Expr::Deref { .. } => self.unary(e),
            Expr::GlobalRef { name } => {
                // 模块级全局变量引用：生成 C 层全局名 {module_prefix}__{name}
                format!("{}__{}", self.cg.module_prefix, san(name))
            }
            Expr::Binary { .. } => self.binary(e),
            Expr::Ternary { cond, then_, els } => {
                // 两分支不在这里转 want：转换统一由 gen 的出口做一次，
                // 否则装箱/可空会被内外各包一层
                let c = self.gen(cond, None, true, false);
                let a2 = self.gen(then_, None, true, false);
                let b2 = self.gen(els, None, true, false);
                format!("({} ? {} : {})", c, a2, b2)
            }
            Expr::Coalesce { lhs, rhs } => {
                let lty = self.ty_or_int(lhs.id);
                // hoist 把非 lvalue（如函数调用）结果绑定到局部临时变量，并登记 scope-exit drop，
                // 避免 ax_drop_1(&func_call()) 这种非法 C 代码（函数调用不是 lvalue）。
                let l = self.hoist(lhs, &lty);
                // 右侧要转成可空的内层类型再参与三目（object? 的兜底值要装箱）
                let inner = match &*lty {
                    TyS::Nullable(i) => i.clone(),
                    _ => lty.clone(),
                };
                let r = self.gen(rhs, Some(&inner), false, false);
                format!("({}.has ? {}.v : {})", l, l, r)
            }
            Expr::Range { .. } => "0".to_string(),
            Expr::Try { .. } => self.try_expr(e),
            Expr::Throw { .. } => {
                if inline {
                    return "0".to_string();
                }
                self.throw_expr(e)
            }
            Expr::SizeOf { .. } | Expr::AlignOf { .. } | Expr::OffsetOf { .. } => self.call(e, want),
            Expr::Call { .. } => {
                self.call(e, want)
            }
            Expr::MethodCall { .. } => self.method_call(e),
            Expr::SafeCall { .. } => self.safe_call(),
            Expr::FieldAccess { .. } => self.field_access(e),
            Expr::SafeAccess { .. } => self.safe_access(e),
            Expr::Index { .. } => self.index(e),
            Expr::New { .. } => self.new_expr(e),
            /// `<-ch`：从通道接收一个值，生成 `ax_channel_receive(&ch)`，返回 int。
            Expr::ChanRecv { chan } => {
                let ch = self.gen(chan, None, false, false);
                format!("ax_channel_receive(&{})", ch)
            }
            /// `ch <- v`：向通道发送一个值，生成 `ax_channel_send(&ch, v)`，返回 int。
            Expr::ChanSend { chan, value } => {
                let ch = self.gen(chan, None, false, false);
                let v = self.gen(value, Some(&t_int()), false, false);
                format!("ax_channel_send(&{}, {})", ch, v)
            }
            /// P6 异步编程：`await expr`。
            /// - 非 async 上下文：生成 `ax_await(&future)`，阻塞等待（供 go/线程模式使用）。
            /// - async 上下文：生成协程挂起 —— 若子 future 未完成则设置 stage 并 return；
            ///   完成后通过 ax_future_result 拷贝结果到栈临时量并作为表达式值返回。
            Expr::Await { operand } => {
                let f = self.gen(operand, None, false, false);
                let inner_ty = self.ty_or_int(e.id);
                let is_void = matches!(&*inner_ty, TyS::Void);
                if !is_void {
                    let result_temp = self.tmpn();
                    let result_ct = self.cg.ct(&inner_ty);
                    self.emit(format!(
                        "{} {} = {{0}};",
                        result_ct, result_temp
                    ));
                    if self.async_mode {
                        // async for 循环体内 await：resume 时已由 for_stmt 在循环体开头
                        // 跳转到 t1_await_resume，这里直接从 yield 处继续执行。
                        self.emit(format!(
                            "if (!ax_future_is_done({})) {{ f->loop_first = 0; ax_sched_yield(fut); return; }}",
                            f
                        ));
                        if let Some(label) = &self.loop_await_resume_label {
                            self.emit(format!("{}:;", label));
                        }
                        // resume 路径：子 future 可能尚未被调度器处理（FIFO 下应已完成，
                        // 但兜底检查避免 ax_future_result 阻塞自旋导致死锁）
                        self.emit(format!(
                            "if (!ax_future_is_done({})) {{ f->loop_first = 0; ax_sched_yield(fut); return; }}",
                            f
                        ));
                        self.emit(format!(
                            "ax_future_result({}, &{});",
                            f, result_temp
                        ));
                    } else {
                        // 非 async 上下文：先阻塞等待 future 完成，再获取结果
                        self.emit(format!("ax_await(&{});", f));
                        match &*inner_ty {
                            TyS::Int(..) => {
                                self.emit(format!(
                                    "ax_future_result_int({}, &{});",
                                    f, result_temp
                                ));
                            }
                            _ => {
                                self.emit(format!(
                                    "ax_future_result({}, &{});",
                                    f, result_temp
                                ));
                            }
                        }
                    }
                    result_temp
                } else {
                    // Future<Void>：无结果值，仅等待完成
                    if self.async_mode {
                        // async for 循环体内 await：resume 时已由 for_stmt 在循环体开头
                        // 跳转到 t1_await_resume，这里直接从 yield 处继续执行。
                        self.emit(format!(
                            "if (!ax_future_is_done({})) {{ f->loop_first = 0; ax_sched_yield(fut); return; }}",
                            f
                        ));
                        if let Some(label) = &self.loop_await_resume_label {
                            self.emit(format!("{}:;", label));
                        }
                    } else {
                        self.emit(format!("ax_await(&{});", f));
                    }
                    "0".to_string()
                }
            }
            /// B2 `static_assert(cond, "msg")` 作为表达式：编译期断言已在 sema 中检查，
            /// 此处仅生成 int 值（断言通过为 1）。
            Expr::StaticAssert { .. } => "1".to_string(),
            Expr::If(n) => {
                if inline {
                    return "0".to_string();
                }
                let ty: Ty = match want {
                    Some(w) => w.clone(),
                    None => self.ty_or_int(e.id),
                };
                // 语句位置且 if 无值（void/never）：直接生成语句本身。
                // 否则会声明 `void tN;`（宏展开出的单条 if 语句即此路径）。
                if discard && matches!(&*ty, TyS::Void | TyS::Never) {
                    self.if_stmt(n, e.id, None, None);
                    return String::new();
                }
                let tv = self.tmpn();
                let tyc = self.cg.ct(&ty);
                self.emit(format!("{} {};", tyc, tv));
                self.emit(format!("memset(&{}, 0, sizeof({}));", tv, tv));
                self.if_stmt(n, e.id, Some(&ty), Some(&tv));
                tv
            }
            Expr::Match(n) => {
                if inline {
                    return "0".to_string();
                }
                let ty: Ty = match want {
                    Some(w) => w.clone(),
                    None => self.ty_or_int(e.id),
                };
                let tv = self.tmpn();
                let tyc = self.cg.ct(&ty);
                self.emit(format!("{} {};", tyc, tv));
                self.emit(format!("memset(&{}, 0, sizeof({}));", tv, tv));
                self.match_stmt(n, e.id, Some(&ty), Some(&tv));
                tv
            }
            Expr::AnonFunc { .. } => {
                // 文稿 4.1：匿名函数值 = 合成顶层函数的地址（不捕获环境）
                let fid = self
                    .cg
                    .slot(&e.id)
                    .and_then(|sl| sl.func)
                    .unwrap_or(0);
                self.cg.fn_name_idx(fid)
            }
            Expr::IsType { .. } => {
                // `is x as Type` 对联合类型的运行时窄化：生成 {expr}.tag == {index}u
                if let Some(slot) = self.cg.slot(&e.id) {
                    if let Some((_, idx)) = slot.is_union_narrow {
                        // 匹配 IsType 的内层表达式
                        if let Expr::IsType { expr: Some(inner), .. } = &e.k {
                            let st = slot
                                .scrut_ty
                                .clone()
                                .unwrap_or_else(t_object);
                            let v = self.gen(inner, None, false, false);
                            let sv = if self.is_simple(inner) {
                                v
                            } else {
                                self.declare(&st, &v)
                            };
                            return format!("{}.tag == {}u", sv, idx);
                        }
                    }
                    if let Some(cv) = slot.const_value.clone() {
                        match cv {
                            ConstVal::Bool(b) => {
                                if b { "true".to_string() } else { "false".to_string() }
                            }
                            _ => "false".to_string(),
                        }
                    } else {
                        "false".to_string()
                    }
                } else {
                    "false".to_string()
                }
            }
        Expr::BlockLit { .. } => {
            // 块字面量只用于语句宏实参（expand 消费）；sema 已报 E2023，
            // 到不了这里——占位返回
            "((void)0)".to_string()
        }
        Expr::ArrayTypeLit { .. } => {
            // 类型字面量表达式（如 int[]），表示空数组，作为表达式值无直接 C 对应
            "((void)0)".to_string()
        }
        }
    }

    pub fn path(&mut self, e: &'a ast::EPtr) -> String {
        let segs: &'a [String] = match &e.k {
            Expr::Path { segs, .. } => segs,
            _ => &[],
        };
        // 单段名：优先作为局部变量/参数解析，返回 C 层名称（v_x / p_x）。
        // var_c 已按是否为参数返回 pv_x / lv_x，直接使用 base 即可。
        if segs.len() == 1 {
            // 函数引用（如 thread(producer, q1) 中的 producer）：直接返回函数名，无 v_ 前缀
            if let Some(crate::sema::Res::Func(fid)) = self.res_of(e.id) {
                // 单态化实例：slot.func 指向实例，使用实例名（GX-04 泛型函数值实例化）
                if let Some(inst_fid) = self.cg.slot(&e.id).and_then(|sl| sl.func) {
                    return self.cg.fn_name_idx(inst_fid);
                }
                return self.cg.fn_name_idx(fid);
            }
            // 模块级常量（如 const PART = ...）：直接内联常量值
            if let Some(crate::sema::Res::Const(c)) = self.res_of(e.id) {
                let value = c.value.borrow().clone();
                let ty = c.ty.borrow().clone();
                return match value {
                    Some(v) => self.cg.const_c(&v, &ty),
                    None => "0".to_string(),
                };
            }
            // 模块级全局变量（如 count, mu）：返回 C 层全局名
            if let Some(crate::sema::Res::Global(name)) = self.res_of(e.id) {
                return format!("{}__{}", self.cg.module_prefix, san(&name));
            }
            let (base, v) = self.var_c(e);
            // ref 参数（如 &const int[] xs）：C 层是指针，需解引用才能访问 .len/.data/.v 等字段。
            // 若 base 已带 .v（可空拆箱），需只对基名解引用：(*p_s).v 而非 (*p_s.v)。
            if let Some(vi) = &v {
                let b = vi.borrow();
                if b.is_param && b.borrow.is_some() {
                    if let Some(base_name) = base.strip_suffix(".v") {
                        return format!("(*{}).v", base_name);
                    }
                    return format!("(*{})", base);
                }
            }
            return base;
        }
        let res = self.res_of(e.id);
        match res {
            Some(crate::sema::Res::Local(_)) => {
                let (base, v) = self.var_c(e);
                // ref 参数：C 层是指针，读取值时需解引用。加括号避免 * 与 . / [ 等后缀运算符优先级冲突：
                // (*p_xs).len 正确，*p_xs.len 会被解析为 *(p_xs.len)。
                // 若 base 已带 .v（可空拆箱），需只对基名解引用：(*p_s).v 而非 (*p_s.v)。
                if let Some(vi) = &v {
                    let b = vi.borrow();
                    if b.is_param && b.borrow.is_some() {
                        if let Some(base_name) = base.strip_suffix(".v") {
                            return format!("(*{}).v", base_name);
                        }
                        return format!("(*{})", base);
                    }
                }
                return base;
            }
            Some(crate::sema::Res::Const(c)) => {
                let value = c.value.borrow().clone();
                let ty = c.ty.borrow().clone();
                return match value {
                    Some(v) => self.cg.const_c(&v, &ty),
                    None => "0".to_string(),
                };
            }
            Some(crate::sema::Res::Func(fid)) => {
                // 单态化实例：slot.func 指向实例，使用实例名（GX-04 泛型函数值实例化）
                if let Some(inst_fid) = self.cg.slot(&e.id).and_then(|sl| sl.func) {
                    return self.cg.fn_name_idx(inst_fid);
                }
                return self.cg.fn_name_idx(fid);
            }
            Some(crate::sema::Res::Global(name)) => {
                return format!("{}__{}", self.cg.module_prefix, san(&name));
            }
            Some(crate::sema::Res::EnumVariant(d, var)) => {
                return format!(
                    "{}u",
                    variant_val(self.cg.s.typedefs.get(d as usize), &var)
                );
            }
            Some(crate::sema::Res::Rounding(name)) => {
                return match name.as_str() {
                    "halfUp" => "0".to_string(),
                    "halfEven" => "1".to_string(),
                    "down" => "2".to_string(),
                    _ => "0".to_string(),
                };
            }
            Some(crate::sema::Res::Builtin(b)) => {
                return b;
            }
            _ => {}
        }
        segs.first().cloned().unwrap_or_default()
    }

    /// 把一个值按类型追加进字符串缓冲。
    ///
    /// 可空值单独成一支：有值追加内部值的显示形式，无值追加 `null`——
    /// 插值只做"显示"，不产生可空值逃逸，因此不触发 E4001（与赋值/传参不同）。
    /// 其余标量与 `enum` 各有直接对应；`fmt`（`:.N`）只对数值生效，sema 已保证。
    fn push_interp(
        &mut self,
        sb: &str,
        val: &str,
        ty: &Ty,
        fmt: Option<u32>,
        expr: &'a ast::EPtr,
    ) {
        if let TyS::Nullable(inner) = &**ty {
            let inner = inner.clone();
            let v = self.declare(ty, val);
            self.emit(format!("if ({}.has) {{", v));
            self.ind += 1;
            self.push_interp(sb, &format!("{}.v", v), &inner, fmt, expr);
            self.ind -= 1;
            self.emit("} else {".to_string());
            self.ind += 1;
            self.emit(format!(
                "ax_sb_push(&{}, ax_str_from_cstr(\"null\"));",
                sb
            ));
            self.ind -= 1;
            self.emit("}".to_string());
            return;
        }
        match fmt {
            Some(f) => match &**ty {
                TyS::Decimal => self.emit(format!("ax_sb_push_dec_n(&{}, {}, {});", sb, val, f)),
                TyS::Float | TyS::Float32 => self.emit(format!("ax_sb_push_f64_n(&{}, {}, {});", sb, val, f)),
                _ => self.emit(format!("ax_sb_push_int(&{}, {});", sb, val)),
            },
            None => match &**ty {
                TyS::Str => {
                    if self.str_temp_owned(expr) {
                        let t = self.tmpn();
                        self.emit(format!("ax_str {} = {};", t, val));
                        self.emit(format!("ax_sb_push(&{}, {});", sb, t));
                        self.emit(format!("ax_borrow_check(ax_str_data({}));", t));
                        self.emit(format!("ax_str_free(&{});", t));
                        self.emit(format!("ax_borrow_release((void*)ax_str_data({}));", t));
                    } else {
                        self.emit(format!("ax_sb_push(&{}, {});", sb, val));
                    }
                }
                TyS::Decimal => {
                    let t = self.tmpn();
                    self.emit(format!("ax_str {} = ax_dec_to_str({});", t, val));
                    self.emit(format!("ax_sb_push(&{}, {});", sb, t));
                    self.emit(format!("ax_borrow_check(ax_str_data({}));", t));
                    self.emit(format!("ax_str_free(&{});", t));
                    self.emit(format!("ax_borrow_release((void*)ax_str_data({}));", t));
                }
                TyS::Float | TyS::Float32 => self.emit(format!("ax_sb_push_f64(&{}, {});", sb, val)),
                TyS::Bool => self.emit(format!("ax_sb_push(&{}, ax_str_of_bool({}));", sb, val)),
                TyS::Enum(_) => {
                    let en = self.enum_name_expr(expr, val);
                    self.emit(format!("ax_sb_push(&{}, {});", sb, en))
                }
                TyS::Int(..) => self.emit(format!("ax_sb_push_int(&{}, (int64_t)({}));", sb, val)),
                TyS::Array(elem, _) => self.push_arr_interp(sb, val, elem),
                TyS::Map(kt, vt) => self.push_map_interp(sb, val, kt, vt),
                TyS::Tuple(elems) => self.push_tuple_interp(sb, val, elems),
                TyS::Named(did, _) => {
                    // Printable（文稿 7.1）：实现类/struct 直接调 toString；
                    // Printable 类型变量本身经虚表动态派发。可空形式已在
                    // 上面的 Nullable 分支拆包，落到这里的内层值。
                    let printable = self.cg.s.types.get("Printable").copied();
                    let handled = match (printable, did) {
                        (Some(p), DefId::Id(c)) => {
                            let c = *c;
                            let td = self.cg.s.typedefs[c as usize].clone();
                            if td.kind == "class" && self.cg.s.implements(c, p) {
                                let fid = match td.methods.get("toString") {
                                    Some(&f) => f,
                                    None => 0,
                                };
                                let fname = self.cg.fn_name_idx(fid);
                                self.emit(format!("ax_sb_push(&{}, {}({}));", sb, fname, val));
                                true
                            } else if td.kind == "struct" && self.cg.s.implements(c, p) {
                                let fid = match td.methods.get("toString") {
                                    Some(&f) => f,
                                    None => 0,
                                };
                                let fname = self.cg.fn_name_idx(fid);
                                self.emit(format!("ax_sb_push(&{}, {}(&{}));", sb, fname, val));
                                true
                            } else if td.kind == "interface" && c == p {
                                let iname = format!("Iface_{}", san(super::strip_std_prefix(&td.name)));
                                self.emit(format!(
                                    "ax_sb_push(&{sb}, (({iname}_VT*){val}.vt)->toString((void*){val}.obj));",
                                    sb = sb,
                                    iname = iname,
                                    val = val
                                ));
                                true
                            } else {
                                false
                            }
                        }
                        _ => false,
                    };
                    if !handled {
                        // 兜底：sema 应已拦下（E5006）。留注释而非静默 `?`，便于定位漏网类型。
                        let name = self.cg.ct(ty);
                        self.emit(format!(
                            "ax_sb_push(&{}, ax_str_from_cstr(\"?\")); /* 插值未覆盖: {} */",
                            sb, name
                        ));
                    }
                }
                // 兜底：sema 应已拦下（E5006）。留注释而非静默 `?`，便于定位漏网类型。
                _ => {
                    let name = self.cg.ct(ty);
                    self.emit(format!(
                        "ax_sb_push(&{}, ax_str_from_cstr(\"?\")); /* 插值未覆盖: {} */",
                        sb, name
                    ))
                }
            },
        }
    }

    /// 将单个值表达式 `expr`（类型 `ty`）转为字符串，推入 `sb`。
    /// 仅覆盖标量；复合嵌套与 box 对象输出 `?`。
    fn push_one_to_sb(&mut self, sb: &str, expr: &str, ty: &Ty, src: Option<&'a ast::EPtr>) {
        match &**ty {
            TyS::Int(..) => self.emit(format!("ax_sb_push_int(&{}, (int64_t)({}));", sb, expr)),
            TyS::Float => self.emit(format!("ax_sb_push_f64(&{}, {});", sb, expr)),
            TyS::Decimal => {
                // ax_dec_to_str 恒为堆临时，入串后立即释放
                let t = self.tmpn();
                self.emit(format!("ax_str {} = ax_dec_to_str({});", t, expr));
                self.emit(format!("ax_sb_push(&{}, {});", sb, t));
                self.emit(format!("ax_borrow_check(ax_str_data({}));", t));
                self.emit(format!("ax_str_free(&{});", t));
                self.emit(format!("ax_borrow_release((void*)ax_str_data({}));", t));
            }
            TyS::Bool => self.emit(format!("ax_sb_push(&{}, ax_str_of_bool({}));", sb, expr)),
            TyS::Str => {
                if src.map_or(false, |e| self.str_temp_owned(e)) {
                    // 调用/拼接等表达式产生的堆临时：入串后立即释放；
                    // 变量/元素/字段视图不动（所有权归其持有者）
                    let t = self.tmpn();
                    self.emit(format!("ax_str {} = {};", t, expr));
                    self.emit(format!("ax_sb_push(&{}, {});", sb, t));
                    self.emit(format!("ax_borrow_check(ax_str_data({}));", t));
                    self.emit(format!("ax_str_free(&{});", t));
                    self.emit(format!("ax_borrow_release((void*)ax_str_data({}));", t));
                } else {
                    self.emit(format!("ax_sb_push(&{}, {});", sb, expr));
                }
            }
            TyS::Enum(_) => self.emit(format!("ax_sb_push(&{}, ax_str_from_cstr(\"?\"));", sb)),
            _ => self.emit(format!("ax_sb_push(&{}, ax_str_from_cstr(\"?\"));", sb)),
        }
    }

    /// 该字符串表达式是否为"本次调用新产生的堆临时"（可安全入串后释放）。
    /// 路径/索引/字段是别人的视图，不动；其余（调用、拼接、带插值字面量）
    /// 恒为新分配。即便误判，ax_str_free 的登记表也会让释放退化为空操作。
    /// `??` 拆箱不复制缓冲（`lv.has ? lv.v : r`），所有权随左支流过：
    /// 左支是自有临时（at()/调用链）则整体自有可释放；左支是路径视图则
    /// 释放会提前杀死活变量缓冲，必须返回 false。
    pub(crate) fn str_temp_owned(&self, e: &ast::EPtr) -> bool {
        match &e.k {
            Expr::Path { .. } | Expr::Index { .. } | Expr::FieldAccess { .. } => false,
            Expr::Binary { op, .. } => *op == ast::BinaryOp::Add,
            Expr::Coalesce { lhs, .. } => self.str_temp_owned(lhs),
            Expr::StrLit { parts } => parts.iter().any(|p| matches!(p, crate::frontend::ast::SPart::Interp { .. })),
            Expr::Call { .. } | Expr::MethodCall { .. } | Expr::Try { .. } => true,
            _ => false,
        }
    }

    /// 该表达式是否为"堆临时量"（非变量/视图/字面量），其值若为可释放类型，
    /// 调用后须在块退出时 drop。Path/Index/FieldAccess 是活变量或视图，不属临时；
    /// Call/MethodCall/Try/New/Binary/Coalesce/StrLit(插值) 产生堆临时，所有权
    /// 随值转移，未被消费则泄漏。
    pub(crate) fn drop_temp_owned(&self, e: &ast::EPtr) -> bool {
        match &e.k {
            Expr::Path { .. } | Expr::Index { .. } | Expr::FieldAccess { .. } => false,
            Expr::Call { .. }
            | Expr::MethodCall { .. }
            | Expr::Try { .. }
            | Expr::New { .. }
            | Expr::Binary { .. } => true,
            Expr::Coalesce { lhs, .. } => self.drop_temp_owned(lhs),
            Expr::StrLit { parts } => parts
                .iter()
                .any(|p| matches!(p, crate::frontend::ast::SPart::Interp { .. })),
            _ => false,
        }
    }

    /// 该字符串表达式是否为"活变量的视图"（路径/索引/字段）——copy 语义赋值
    /// 目标需 ax_str_dup 深拷贝以独占缓冲。字面量是静态存储（free 空操作，
    /// 无需复制），调用/拼接/插值是堆临时（所有权随值转移，无需复制）。
    pub(crate) fn str_view_src(e: &ast::EPtr) -> bool {
        matches!(
            &e.k,
            Expr::Path { .. } | Expr::Index { .. } | Expr::FieldAccess { .. }
        )
    }

    /// Map 读取路径（下标读 / has / get / remove）的 string 键临时登记块出口
    /// 释放：put 会把键缓冲转移给 map（drop 时随 entry 释放），而读取路径
    /// 只读不存——键若是拼接/调用产生的堆临时，不登记则缓冲悬空泄漏
    /// （thread_leak_test 每轮 1 条 3-5 字节即此因）。键为视图/字面量时不
    /// 登记；即便误判，ax_str_free 的登记表也让释放退化为空操作。
    fn defer_map_str_key(&mut self, kv: &str, kt: &Ty, key_ast: Option<&'a ast::EPtr>) {
        if matches!(&**kt, TyS::Str) && key_ast.is_some_and(|k| self.str_temp_owned(k)) {
            if let Some(fr) = self.defers.last_mut() {
                fr.push(DeferAction::StrFree(kv.to_string()));
            }
        }
    }

    /// 容器元素入存的深拷贝包装：string → ax_str_dup；数组 → 生成的
    /// ax_adup_N 深拷贝助手。仅"视图源"需要复制（堆临时所有权随值转移，
    /// 字面量为静态存储）。不匹配返回 None（调用方沿用原表达式）。
    pub(crate) fn container_elem_dup(&mut self, et: &Ty, src: &ast::EPtr, expr: &str) -> Option<String> {
        if !Self::str_view_src(src) {
            return None;
        }
        match &**et {
            TyS::Str => Some(format!("ax_str_dup({})", expr)),
            TyS::Array(..) => self.cg.dup_helper(et).map(|h| format!("{}(&({}))", h, expr)),
            _ => None,
        }
    }

    /// 数组默认显示：`[e0, e1, ...]`
    fn push_arr_interp(&mut self, sb: &str, val: &str, elem: &Ty) {
        let etc = self.cg.ct(elem);
        let tmp = self.tmpn();
        let i = self.tmpn();
        let lb = format!("AX_S({})", cstr("["));
        let rb = format!("AX_S({})", cstr("]"));
        let comma = format!("AX_S({})", cstr(", "));
        self.emit(format!("ax_sb {}; ax_sb_init(&{});", tmp, tmp));
        self.emit(format!("ax_sb_push(&{}, {});", tmp, lb));
        self.emit(format!("int64_t {};", i));
        self.emit(format!("for ({} = 0; {} < {}.len; {}++) {{", i, i, val, i));
        self.ind += 1;
        self.emit(format!("if ({} > 0) ax_sb_push(&{}, {});", i, tmp, comma));
        let elem_expr = format!("(({}*){}.data)[{}]", etc, val, i);
        self.push_one_to_sb(&tmp, &elem_expr, elem, None);
        self.ind -= 1;
        self.emit("}".to_string());
        self.emit(format!("ax_sb_push(&{}, {});", tmp, rb));
        self.emit_sb_absorb(&sb, &tmp);
    }

    /// 把嵌套容器拼好的临时串并入外层 StringBuilder，并入后立即释放临时副本。
    /// `ax_sb_finish` 返回堆副本，若直接作为 `ax_sb_push` 的实参，每打印一个
    /// 嵌套数组/map/元组就漏一份。
    fn emit_sb_absorb(&mut self, sb: &str, tmp: &str) {
        let f = self.tmpn();
        self.emit(format!("ax_str {} = ax_sb_finish(&{});", f, tmp));
        self.emit(format!("ax_sb_push(&{}, {});", sb, f));
        self.emit(format!("ax_borrow_check(ax_str_data({}));", f));
        self.emit(format!("ax_str_free(&{});", f));
        self.emit(format!("ax_borrow_release((void*)ax_str_data({}));", f));
    }

    /// map 默认显示：`{k0: v0, k1: v1, ...}`
    fn push_map_interp(&mut self, sb: &str, val: &str, kt: &Ty, vt: &Ty) {
        let tmp = self.tmpn();
        let i = self.tmpn();
        let lb = format!("AX_S({})", cstr("{"));
        let rb = format!("AX_S({})", cstr("}"));
        let comma = format!("AX_S({})", cstr(", "));
        let colon = format!("AX_S({})", cstr(":"));
        self.emit(format!("ax_sb {}; ax_sb_init(&{});", tmp, tmp));
        self.emit(format!("ax_sb_push(&{}, {});", tmp, lb));
        self.emit(format!("int64_t {};", i));
        self.emit(format!("for ({} = 0; {} < {}.len; {}++) {{", i, i, val, i));
        self.ind += 1;
        self.emit(format!("if ({} > 0) ax_sb_push(&{}, {});", i, tmp, comma));
        let ktc = self.cg.ct(kt);
        let key_expr = format!("(*({}*){}.entries[{}].k)", ktc, val, i);
        self.push_one_to_sb(&tmp, &key_expr, kt, None);
        self.emit(format!("ax_sb_push(&{}, {});", tmp, colon));
        let vtc = self.cg.ct(vt);
        let val_expr = format!("(*({}*){}.entries[{}].v)", vtc, val, i);
        self.push_one_to_sb(&tmp, &val_expr, vt, None);
        self.ind -= 1;
        self.emit("}".to_string());
        self.emit(format!("ax_sb_push(&{}, {});", tmp, rb));
        self.emit_sb_absorb(&sb, &tmp);
    }

    /// 元组默认显示：`(e0, e1, ...)`
    fn push_tuple_interp(&mut self, sb: &str, val: &str, elems: &[Ty]) {
        let tmp = self.tmpn();
        let lp = format!("AX_S({})", cstr("("));
        let rp = format!("AX_S({})", cstr(")"));
        let comma = format!("AX_S({})", cstr(", "));
        self.emit(format!("ax_sb {}; ax_sb_init(&{});", tmp, tmp));
        self.emit(format!("ax_sb_push(&{}, {});", tmp, lp));
        for (idx, elem_ty) in elems.iter().enumerate() {
            if idx > 0 {
                self.emit(format!("ax_sb_push(&{}, {});", tmp, comma));
            }
            let field_expr = format!("{}.f{}", val, idx);
            self.push_one_to_sb(&tmp, &field_expr, elem_ty, None);
        }
        self.emit(format!("ax_sb_push(&{}, {});", tmp, rp));
        self.emit(format!("ax_sb_push(&{}, ax_sb_finish(&{}));", sb, tmp));
    }

    fn str_lit(&mut self, e: &'a ast::EPtr) -> String {
        let parts: &'a [SPart] = match &e.k {
            Expr::StrLit { parts } => parts,
            _ => &[],
        };
        if parts.len() == 1 {
            if let SPart::Text(t) = &parts[0] {
                return format!("AX_S({})", cstr(t));
            }
        }
        if parts.is_empty() {
            return "AX_S(\"\")".to_string();
        }
        let sb = self.tmpn();
        self.emit(format!("ax_sb {}; ax_sb_init(&{});", sb, sb));
        for p in parts {
            match p {
                SPart::Text(t) => {
                    if !t.is_empty() {
                        let lit = format!("AX_S({})", cstr(t));
                        self.emit(format!("ax_sb_push(&{}, {});", sb, lit));
                    }
                }
                SPart::Interp { expr, fmt } => {
                    let ty = self.ty_or_int(expr.id);
                    let val = self.gen(expr, None, false, false);
                    self.push_interp(&sb, &val, &ty, *fmt, expr);
                }
            }
        }
        let t = self.tmpn();
        self.emit(format!("ax_str {} = ax_sb_finish(&{});", t, sb));
        t
    }

    fn enum_name_expr(&mut self, expr: &'a ast::EPtr, val: &str) -> String {
        let ty = self.ty_or_int(expr.id);
        let d = match &*ty {
            TyS::Enum(id) => self.cg.s.typedefs.get(*id as usize).cloned(),
            _ => None,
        };
        let d = match d {
            Some(d) => d,
            None => return "ax_str_from_cstr(\"?\")".to_string(),
        };
        let mut parts = Vec::new();
        for (i, v) in d.variants.iter().enumerate() {
            // P0-4：显式判别值优先，回退到下标（与 variant_val 保持一致）
            let cval = d
                .variant_vals
                .get(i)
                .copied()
                .unwrap_or(i as i64) as u32;
            parts.push(format!(
                "({} == {} ? ax_str_from_cstr({}) : ",
                val,
                cval,
                cstr(v)
            ));
        }
        parts.push("ax_str_from_cstr(\"?\")".to_string());
        parts.push(")".repeat(d.variants.len()));
        parts.concat()
    }

    /// 数组字面量 codegen。
    ///
    /// `want` 是期望类型：当目标是定长数组 `T[N]`（如 struct 字段、ctor 实参、变量声明）时，
    /// 优先按 `want` 生成定长数组初始化 `(axfix_<T N>){ .v = { ... } }`，而不要回退成
    /// `ax_arr_of(...)` 动态数组——否则 C 层会把 `int[4]` 字段初始化成 `ax_arr`，导致
    /// `incompatible types when initializing` 编译失败（P6-P0-T1）。
    fn array_lit(&mut self, e: &'a ast::EPtr, want: Option<&Ty>) -> String {
        let elems: &'a [ast::EPtr] = match &e.k {
            Expr::ArrayLit { elems } => elems,
            _ => &[],
        };
        let self_ty = self.ty_or_int(e.id);
        // 优先采用期望的定长数组类型（want），回落到字面量自身推断类型（self_ty）。
        // fixed 为 true 时，arr_ty 为要生成的定长数组 C 类型（用于 ct()）。
        let (et, fixed, arr_ty) = match want {
            Some(w) if matches!(&**w, TyS::Array(_, Some(_))) => match &**w {
                TyS::Array(elem, _) => (elem.clone(), true, Some(w.clone())),
                _ => unreachable!(),
            },
            _ => match &*self_ty {
                TyS::Array(elem, Some(_)) => (elem.clone(), true, Some(self_ty.clone())),  // 定长数组：有 .v 字段
                TyS::Array(elem, None) => (elem.clone(), false, None),                     // 变长数组：走 ax_arr_of
                _ => (t_int(), false, None),
            },
        };
        if fixed {
            let vals: Vec<String> = elems
                .iter()
                .map(|x| self.gen(x, Some(&et), false, false))
                .collect();
            let tyc = self.cg.ct(arr_ty.as_ref().unwrap());
            return format!("({}){{ .v = {{ {} }} }}", tyc, vals.join(", "));
        }
        if elems.is_empty() {
            return "((ax_arr){0, 0, NULL})".to_string();
        }
        let vals: Vec<String> = elems
            .iter()
            .map(|x| self.gen(x, Some(&et), false, false))
            .collect();
        let etc = self.cg.ct(&et);
        format!(
            "ax_arr_of(({}[]){{ {} }}, {}, (int64_t)sizeof({}))",
            etc,
            vals.join(", "),
            elems.len(),
            etc
        )
    }

    /// Python 列表推导式 `[expr for var in range [if cond]]` 的 C 代码生成。
    fn brace_lit(&mut self, e: &'a ast::EPtr) -> String {
        let ty = self.ty_or_int(e.id);
        let pairs: &'a [(String, ast::EPtr)] = match &e.k {
            Expr::BraceLit { pairs } => pairs,
            _ => &[],
        };
        if let TyS::Map(kt, vt) = &*ty {
            let kt = kt.clone();
            let vt = vt.clone();
            let n = self.tmpn();
            let ktc = self.cg.ct(&kt);
            let vtc = self.cg.ct(&vt);
            let kind = self.map_kind(&kt);

            self.emit(format!(
                "ax_map {}; ax_map_init(&{}, {}, (int64_t)sizeof({}), (int64_t)sizeof({}));",
                n, n, kind, ktc, vtc
            ));
            for (kk, v) in pairs {
                let klit = format!("AX_S({})", cstr(kk));
                let kc = self.declare(&t_string(), &klit);
                let vc = self.gen(v, Some(&vt), false, false);
                // string/数组值入 map 深拷贝（视图源才需；临时/字面量直接入存）
                let vc = self
                    .container_elem_dup(&vt, v, &vc)
                    .unwrap_or(vc);
                let vc = self.declare(&vt, &vc);
                self.emit(format!("ax_map_put(&{}, &{}, &{});", n, kc, vc));
            }
            return n;
        }
        // record
        let mut fields: Vec<String> = Vec::new();
        for (kk, v) in pairs {
            let g = self.gen(v, None, false, false);
            fields.push(format!(".f_{} = {}", san(kk), g));
        }
        let tyc = self.cg.ct(&ty);
        format!("({}){{ {} }}", tyc, fields.join(", "))
    }

    fn map_kind(&self, kty: &Ty) -> u32 {
        match &**kty {
            TyS::Str => 1,
            TyS::Bool => 2,
            TyS::Decimal => 3,
            TyS::Enum(_) => 4,
            TyS::Object => 5,
            TyS::Named(did, _) => {
                let is_class = self.cg.def_of(did).map_or(false, |d| d.kind == "class");
                if is_class {
                    5
                } else {
                    0
                }
            }
            _ => 0,
        }
    }

    fn unary(&mut self, e: &'a ast::EPtr) -> String {
        match &e.k {
            Expr::AddrOf { operand, .. } => {
                // 取地址 / 可变引用：C 层面均生成 &operand，mutability 仅在语义层区分。
                // &ptr[idx] 等价于 ptr + idx，直接生成指针偏移，避免 &(*(ptr + idx)) 类型不匹配。
                if let Expr::Index { recv, index } = &operand.k {
                    let rt = self.ty_or_int(recv.id);
                    if matches!(&*rt, TyS::Ptr(_)) {
                        let m = self.hoist(recv, &rt);
                        let idx = self.gen(index, None, false, false);
                        let iv = self.declare(&t_int(), &idx);
                        return format!("({} + {})", m, iv);
                    }
                    // &arr[i]：数组/切片元素的地址（而不是 index() 生成的解引用值）。
                    // 动态数组/切片的 index() 生成 `(*((T*)ax_arr_at(...)))`，必须去掉外层 *。
                    if let TyS::Array(et, _) | TyS::Slice(et) = &*rt {
                        // 登记根对象 borrow，以便 free(arr) 时检测 &arr 命中 → R_BORROW_ACTIVE（113）
                        if let Expr::Path { .. } = &recv.k {
                            let (recv_base, _) = self.var_c(recv);
                            self.emit(format!("ax_borrow_register(&{}, -1, 0);", recv_base));
                        }
                        let m = self.hoist(recv, &rt);
                        let idx = self.gen(index, None, false, false);
                        let iv = self.declare(&t_int(), &idx);
                        let etc = self.cg.ct(et);
                        let pa = self.pos_args(&e.tok);
                        return format!("({}*)ax_arr_at(&{}, {}, (int64_t)sizeof({}), {})", etc, m, iv, etc, pa);
                    }
                }
                // P2：&obj.field —— 登记根对象 borrow（recv 为 Path 时），以便 free(obj) 时
                // R_BORROW_ACTIVE（113）。与 &arr[i] 的 Path receiver 做法保持一致。
                if let Expr::FieldAccess { recv, .. } = &operand.k {
                    if let Expr::Path { .. } = &recv.k {
                        let (recv_base, _) = self.var_c(recv);
                        self.emit(format!("ax_borrow_register(&{}, -1, 0);", recv_base));
                    }
                }
                // 若 operand 已是指针表达式（如 ref 参数已解引用后的结果），避免双重取地址。
                let v = self.gen(operand, None, false, false);
                if v.starts_with('&') || v.starts_with("(*") {
                    return v;
                }
                // 运行期 borrow tracking：登记取地址借用（size=-1 表示仅精确基址匹配）
                self.emit(format!("ax_borrow_register(&{}, -1, 0);", v));
                // 不加额外括号：C 中 &v_tmp 对简单变量无歧义，且调用方（arg.k.borrow 分支）
                // 会以 val.starts_with('&') 判断是否已取地址，避免 &(&x)。
                return format!("&{}", v);
            }
            Expr::Deref { operand } => {
                // 解引用：先检查空指针和已释放，再生成 C 层 *operand
                let pt = self.ty_or_int(operand.id);
                let pv = self.hoist(operand, &pt);
                let pa = self.pos_args(&e.tok);
                self.emit(format!(
                    "if ({} == NULL) ax_trap(R_NULL_DEREF, {}, {}, {}, \"null pointer dereference\");",
                    pv, pa, pa, pa
                ));
                self.emit(format!(
                    "ax_ptr_check({}, {});",
                    pv, pa
                ));
                format!("(*{})", pv)
            }
            Expr::Unary { op, operand, postfix } => {
                if let Some(crate::sema::ConstVal::Int(v)) = self.slot_folded(e.id) {
                    return format!("INT64_C({})", v);
                }
                let v = self.gen(operand, None, false, false);
                if *op == ast::UnaryOp::Neg {
                    let t = self.ty_or_int(e.id);
                    match &*t {
                        TyS::Int(64, false) => {
                            return format!("ax_neg_u64({})", v);
                        }
                        TyS::Int(..) => {
                            let pa = self.pos_args(&e.tok);
                            return format!("ax_neg_i64({}, {})", v, pa);
                        }
                        TyS::Float | TyS::Float32 => return format!("(-{})", v),
                        _ => return format!("ax_dec_sub(ax_dec_from_i64(0), {})", v),
                    }
                }
                if *op == ast::UnaryOp::Not {
                    return format!("(!{})", v);
                }
                if *op == ast::UnaryOp::BitNot {
                    return format!("(~{})", v);
                }
                if matches!(*op, ast::UnaryOp::PreInc | ast::UnaryOp::PreDec | ast::UnaryOp::PostInc | ast::UnaryOp::PostDec) {
                    let t = self.ty_or_int(e.id);
                    let is_float = matches!(&*t, TyS::Float | TyS::Float32);
                    let step = if is_float { "1.0" } else { "1" };
                    if *postfix {
                        // 后置 x++ / x--：返回旧值，副作用为操作数递增/递减
                        // 使用 GCC 语句表达式保证操作数只求值一次
                        let inc_op = if *op == ast::UnaryOp::PreInc || *op == ast::UnaryOp::PostInc { "+" } else { "-" };
                        return format!(
                            "({{ __auto_type __t = {}; {} = {} {} {}; __t; }})",
                            v, v, v, inc_op, step
                        );
                    } else {
                        // 前置 ++x / --x：先递增/递减，返回新值
                        let pre_op = if *op == ast::UnaryOp::PreInc || *op == ast::UnaryOp::PostInc { "++" } else { "--" };
                        return format!("{}{}", pre_op, v);
                    }
                }
                v
            }
            _ => unreachable!(),
        }
    }

    fn slot_folded(&self, id: u32) -> Option<crate::sema::ConstVal> {
        self.cg.slot(&id).and_then(|s| s.folded.clone())
    }

    fn binary(&mut self, e: &'a ast::EPtr) -> String {
        let (op, lhs, rhs) = match &e.k {
            Expr::Binary { op, lhs, rhs } => (op, lhs, rhs),
            _ => unreachable!(),
        };
        let lt = self.ty_or_int(lhs.id);
        let rt = self.ty_or_int(rhs.id);
        if *op == ast::BinaryOp::And || *op == ast::BinaryOp::Or {
            let a = self.gen(lhs, None, false, false);
            let b = self.gen(rhs, None, true, false);
            return format!("({} {} {})", a, op, b);
        }
        let a = self.gen(lhs, None, false, false);
        let b = self.gen(rhs, None, true, false);
        // 内存泄漏治理 Phase 1：string 拼接的操作数若是堆临时（itoa/调用返回/
        // 嵌套拼接/插值），先物化、拼接后立即释放——否则每次拼接漏一份缓冲。
        // 视图与字面量原样传入（concat 只读拷贝字节，不持有实参）。
        if *op == ast::BinaryOp::Add && matches!(&*lt, TyS::Str) {
            let ta = if self.str_temp_owned(lhs) {
                Some(self.declare(&t_string(), &a))
            } else {
                None
            };
            let tb = if self.str_temp_owned(rhs) {
                Some(self.declare(&t_string(), &b))
            } else {
                None
            };
            let concat = format!(
                "ax_str_concat({}, {})",
                ta.clone().unwrap_or(a),
                tb.clone().unwrap_or(b)
            );
            let tr = self.declare(&t_string(), &concat);
            if let Some(x) = ta {
                self.emit(format!("ax_borrow_check(ax_str_data({}));", x));
                self.emit(format!("ax_str_free(&{});", x));
                self.emit(format!("ax_borrow_release((void*)ax_str_data({}));", x));
            }
            if let Some(x) = tb {
                self.emit(format!("ax_borrow_check(ax_str_data({}));", x));
                self.emit(format!("ax_str_free(&{});", x));
                self.emit(format!("ax_borrow_release((void*)ax_str_data({}));", x));
            }
            // 结果 tr 是堆临时，由上层消费者处置：赋值/声明直接接管（struct
            // 拷贝共享、随后本临时死亡）；入串路径（sb/push_one_to_sb）按
            // str_temp_owned 物化后释放；作为未消费实参的泄漏属 Phase 2。
            return tr;
        }
        let info = BinInfo {
            tok: &e.tok,
            dec_conv: self.cg.slot(&e.id).and_then(|s| s.dec_conv),
            null_lhs: matches!(&lhs.k, Expr::NullLit),
            null_rhs: matches!(&rhs.k, Expr::NullLit),
        };
        self.binop_c(op, a, b, &lt, &info, Some(&rt))    }

    pub fn binop_c(
        &mut self,
        op: &ast::BinaryOp,
        a: String,
        b: String,
        ty: &Ty,
        node: &BinInfo,
        rt: Option<&Ty>,
    ) -> String {
        let _rt = rt.unwrap_or(ty);
        // decimal 与整数混算（文稿 §12 `this.price * count`）：整数在运行期精确升为 decimal
        let (mut a, mut b) = (a, b);
        if let Some(conv) = node.dec_conv {
            if conv == "rhs" {
                b = format!("ax_dec_from_i64((int64_t)({}))", b);
            } else if conv == "lhs" {
                a = format!("ax_dec_from_i64((int64_t)({}))", a);
            }
        }
        let k: &TyS = ty;
        match k {
            TyS::Str => match *op {
                ast::BinaryOp::Add => format!("ax_str_concat({}, {})", a, b),
                ast::BinaryOp::Eq => format!("ax_str_eq({}, {})", a, b),
                ast::BinaryOp::Ne => format!("(!ax_str_eq({}, {}))", a, b),
                ast::BinaryOp::Lt | ast::BinaryOp::Le | ast::BinaryOp::Gt | ast::BinaryOp::Ge => {
                    format!("(ax_str_cmp({}, {}) {} 0)", a, b, op)
                }
                _ => format!("({} {} {})", a, op, b),
            },
            TyS::Array(et, _) => match *op {
                ast::BinaryOp::Eq => format!(
                    "ax_arr_eq(&{}, &{}, (int64_t)sizeof({}))",
                    a,
                    b,
                    self.cg.ct(&et.clone())
                ),
                ast::BinaryOp::Ne => format!(
                    "(!ax_arr_eq(&{}, &{}, (int64_t)sizeof({})))",
                    a,
                    b,
                    self.cg.ct(&et.clone())
                ),
                _ => format!("({} {} {})", a, op, b),
            },
            TyS::Tuple(elems) => match *op {
                ast::BinaryOp::Eq => {
                    let mut conds = Vec::new();
                    for (i, et) in elems.iter().enumerate() {
                        let fa = format!("{}.f{}", a, i);
                        let fb = format!("{}.f{}", b, i);
                        conds.push(self.gen_tuple_field_eq(&fa, &fb, et));
                    }
                    format!("({})", conds.join(" && "))
                }
                ast::BinaryOp::Ne => {
                    let mut conds = Vec::new();
                    for (i, et) in elems.iter().enumerate() {
                        let fa = format!("{}.f{}", a, i);
                        let fb = format!("{}.f{}", b, i);
                        conds.push(self.gen_tuple_field_ne(&fa, &fb, et));
                    }
                    format!("({})", conds.join(" || "))
                }
                _ => format!("({} {} {})", a, op, b),
            },
            // 实现 Comparable 的类（文稿 7.1）：`a > b` 按 `a.compare(b) > 0`
            TyS::Named(DefId::Id(d), _) if matches!(*op, ast::BinaryOp::Lt | ast::BinaryOp::Le | ast::BinaryOp::Gt | ast::BinaryOp::Ge) => {
                let mut cur = Some(*d);
                let mut cfid = None;
                while let Some(c) = cur {
                    let td = self.cg.s.typedefs.get(c as usize);
                    if td.map(|t| t.kind == "class") != Some(true) {
                        break;
                    }
                    if let Some(&fid) = td.and_then(|t| t.methods.get("compare")) {
                        cfid = Some(fid);
                        break;
                    }
                    cur = td.and_then(|t| t.parent);
                }
                match cfid {
                    Some(fid) => {
                        let cn = self.cg.fn_name_idx(fid);
                        format!("({}({}, {}) {} 0)", cn, a, b, op)
                    }
                    None => format!("({} {} {})", a, op, b),
                }
            }
            TyS::Decimal => match *op {
                ast::BinaryOp::Add => format!("ax_dec_add({}, {})", a, b),
                ast::BinaryOp::Sub => format!("ax_dec_sub({}, {})", a, b),
                ast::BinaryOp::Mul => format!("ax_dec_mul({}, {})", a, b),
                ast::BinaryOp::Div => {
                    let pa = self.pos_args(node.tok);
                    format!("ax_dec_div_exact({}, {}, {})", a, b, pa)
                }
                ast::BinaryOp::Eq => format!("(ax_dec_cmp({}, {}) == 0)", a, b),
                ast::BinaryOp::Ne => format!("(ax_dec_cmp({}, {}) != 0)", a, b),
                ast::BinaryOp::Lt | ast::BinaryOp::Le | ast::BinaryOp::Gt | ast::BinaryOp::Ge => {
                    format!("(ax_dec_cmp({}, {}) {} 0)", a, b, op)
                }
                ast::BinaryOp::Mod => format!("ax_dec_rem({}, {})", a, b),
                _ => format!("({} {} {})", a, op, b),
            },
            TyS::Float => {
                match *op {
                    ast::BinaryOp::Add => format!("ax_fadd({}, {})", a, b),
                    ast::BinaryOp::Sub => format!("ax_fsub({}, {})", a, b),
                    ast::BinaryOp::Mul => format!("ax_fmul({}, {})", a, b),
                    ast::BinaryOp::Div => {
                        let pa = self.pos_args(node.tok);
                        format!("ax_fdiv({}, {}, {})", a, b, pa)
                    }
                    _ => format!("({} {} {})", a, op, b),
                }
            }
            TyS::Float32 => {
                match *op {
                    ast::BinaryOp::Add => format!("ax_fadd({}, {})", a, b),
                    ast::BinaryOp::Sub => format!("ax_fsub({}, {})", a, b),
                    ast::BinaryOp::Mul => format!("ax_fmul({}, {})", a, b),
                    ast::BinaryOp::Div => {
                        let pa = self.pos_args(node.tok);
                        format!("ax_fdiv({}, {}, {})", a, b, pa)
                    }
                    _ => format!("({} {} {})", a, op, b),
                }
            }
            TyS::Bool => {
                if *op == ast::BinaryOp::Eq {
                    return format!("({} == {})", a, b);
                }
                if *op == ast::BinaryOp::Ne {
                    return format!("({} != {})", a, b);
                }
                format!("({} {} {})", a, op, b)
            }
            TyS::Int(bits, signed) => {
                let is64 = *bits == 64;
                if is64 && !*signed {
                    // uint64：无溢出陷阱，使用 ax_add_u64 / ax_sub_u64 等包装语义原语
                    match *op {
                        ast::BinaryOp::Add => format!("ax_add_u64({}, {})", a, b),
                        ast::BinaryOp::Sub => format!("ax_sub_u64({}, {})", a, b),
                        ast::BinaryOp::Mul => format!("ax_mul_u64({}, {})", a, b),
                        ast::BinaryOp::Div => format!("ax_div_u64({}, {})", a, b),
                        ast::BinaryOp::Mod => format!("ax_mod_u64({}, {})", a, b),
                        ast::BinaryOp::BitAnd | ast::BinaryOp::BitOr | ast::BinaryOp::BitXor => {
                            format!("({} {} {})", a, op, b)
                        }
                        ast::BinaryOp::Shl => format!("ax_shl_u64({}, {})", a, b),
                        ast::BinaryOp::Shr => format!("ax_shr_u64({}, {})", a, b),
                        _ => format!("({} {} {})", a, op, b),
                    }
                } else {
                    // int64（有符号）及非 64 位整数：原有逻辑
                    match *op {
                        ast::BinaryOp::Add | ast::BinaryOp::Sub | ast::BinaryOp::Mul => {
                            let f = match *op {
                                ast::BinaryOp::Add => "ax_add_i64",
                                ast::BinaryOp::Sub => "ax_sub_i64",
                                _ => "ax_mul_i64",
                            };
                            if is64 {
                                let pa = self.pos_args(node.tok);
                                format!("{}({}, {}, {})", f, a, b, pa)
                            } else {
                                format!("({} {} {})", a, op, b)
                            }
                        }
                        ast::BinaryOp::Div => {
                            if is64 {
                                let pa = self.pos_args(node.tok);
                                format!("ax_div_i64({}, {}, {})", a, b, pa)
                            } else {
                                format!("({} / {})", a, b)
                            }
                        }
                        ast::BinaryOp::Mod => {
                            if is64 {
                                let pa = self.pos_args(node.tok);
                                format!("ax_mod_i64({}, {}, {})", a, b, pa)
                            } else {
                                format!("({} % {})", a, b)
                            }
                        }
                        ast::BinaryOp::BitAnd | ast::BinaryOp::BitOr | ast::BinaryOp::BitXor => {
                            format!("({} {} {})", a, op, b)
                        }
                        ast::BinaryOp::Shl => {
                            if is64 {
                                let pa = self.pos_args(node.tok);
                                format!("ax_shl_i64({}, {}, {})", a, b, pa)
                            } else {
                                format!("({} << {})", a, b)
                            }
                        }
                        ast::BinaryOp::Shr => {
                            if is64 {
                                let pa = self.pos_args(node.tok);
                                format!("ax_shr_i64({}, {}, {})", a, b, pa)
                            } else {
                                format!("({} >> {})", a, b)
                            }
                        }
                        _ => format!("({} {} {})", a, op, b),
                    }
                }
            }
            TyS::Enum(_) => format!("({} {} {})", a, op, b),
            TyS::Nullable(_) => {
                if *op == ast::BinaryOp::Eq {
                    format!("(!{}.has)", a)
                } else if *op == ast::BinaryOp::Ne {
                    format!("({}.has)", a)
                } else {
                    format!("({} {} {})", a, op, b)
                }
            }
            _ => {
                // 历史行为（测试钉死）：nullable 分支外的 NullLit 兜底
                if node.null_lhs || node.null_rhs {
                    // 只有左操作数是 Nullable 时才生成 .has 检查；
                    // 指针/Object 与 null 比较直接用 == NULL / != NULL
                    if matches!(k, TyS::Nullable(_)) {
                        if *op == ast::BinaryOp::Eq {
                            return format!("(!{}.has)", a);
                        }
                        if *op == ast::BinaryOp::Ne {
                            return format!("({}.has)", a);
                        }
                    } else {
                        if *op == ast::BinaryOp::Eq {
                            return format!("({} == {})", a, b);
                        }
                        if *op == ast::BinaryOp::Ne {
                            return format!("({} != {})", a, b);
                        }
                    }
                }
                if matches!(k, TyS::Object | TyS::Named(..)) {
                    if *op == ast::BinaryOp::Eq {
                        return format!("({} == {})", a, b);
                    }
                    if *op == ast::BinaryOp::Ne {
                        return format!("({} != {})", a, b);
                    }
                }
                format!("({} {} {})", a, op, b)
            }
        }
    }

    /// 生成两个元组字段的相等比较表达式，支持递归（嵌套元组）。
    fn gen_tuple_field_eq(&mut self, fa: &str, fb: &str, et: &Ty) -> String {
        match &**et {
            TyS::Tuple(_) => {
                // 递归：元组字段仍是元组，需逐字段比较
                let elems = match &**et {
                    TyS::Tuple(es) => es,
                    _ => unreachable!(),
                };
                let mut conds = Vec::new();
                for (i, sub) in elems.iter().enumerate() {
                    let fa2 = format!("{}.f{}", fa, i);
                    let fb2 = format!("{}.f{}", fb, i);
                    conds.push(self.gen_tuple_field_eq(&fa2, &fb2, sub));
                }
                format!("({})", conds.join(" && "))
            }
            TyS::Str => format!("ax_str_eq({}, {})", fa, fb),
            _ => format!("({} == {})", fa, fb),
        }
    }

    /// 生成两个元组字段的不等比较表达式，支持递归（嵌套元组）。
    fn gen_tuple_field_ne(&mut self, fa: &str, fb: &str, et: &Ty) -> String {
        match &**et {
            TyS::Tuple(_) => {
                let elems = match &**et {
                    TyS::Tuple(es) => es,
                    _ => unreachable!(),
                };
                let mut conds = Vec::new();
                for (i, sub) in elems.iter().enumerate() {
                    let fa2 = format!("{}.f{}", fa, i);
                    let fb2 = format!("{}.f{}", fb, i);
                    conds.push(self.gen_tuple_field_ne(&fa2, &fb2, sub));
                }
                format!("({})", conds.join(" || "))
            }
            TyS::Str => format!("(!ax_str_eq({}, {}))", fa, fb),
            _ => format!("({} != {})", fa, fb),
        }
    }

    fn try_expr(&mut self, e: &'a ast::EPtr) -> String {
        let inner = match &e.k {
            Expr::Try { inner } => inner,
            _ => unreachable!(),
        };
        let inner_c = self.gen(inner, None, false, false);
        let res_ty = self.ty_or_int(inner.id);
        let rv = self.declare(&res_ty, &inner_c);
        self.emit_try_branch(&rv, &res_ty);
        format!("{}.u.ok", rv)
    }

    /// `throw error.Variant("msg")` 作为表达式（Never 类型）。
    /// 生成与 `throw_stmt` 相同的 C 块（ax_err + goto/return），但不负责 defers
    ///（由调用方 return_stmt 或 throw_stmt 自行处理），返回 dummy `"0"`。
    pub fn throw_expr(&mut self, e: &'a ast::EPtr) -> String {
        let (variant, msg) = match &e.k {
            Expr::Throw { variant, msg } => (variant, msg),
            _ => unreachable!(),
        };
        let code: u32 = err_kind_code(variant);
        let msg_c = self.gen(msg, Some(&t_string()), false, false);
        self.emit("{".to_string());
        self.ind += 1;
        self.emit("ax_scope_ok = false;".to_string());
        self.emit(format!("ax_err e_ = ax_err_new({}, {});", code, msg_c));
        if let Some((err_var, target, depth)) = self
            .try_stack
            .last()
            .map(|c| (c.err_var.clone(), c.target.clone(), c.defers_depth))
        {
            // 有就地捕获目标：展开块内 defers，把错误交给 catch，不离开函数
            self.emit_defers_from(depth);
            self.emit(format!("{} = e_;", err_var));
            self.emit(format!("goto {};", target));
        } else if self.is_main {
            self.emit("ax_write_stderr(e_.msg); ax_write_stderr(AX_S(\"\\n\"));".to_string());
            self.emit("return 1;".to_string());
        } else {
            let rt = self.f.ret.clone();
            let rtc = self.cg.ct(&rt);
            self.emit(format!("{} r_ = {{0}};", rtc));
            self.emit(format!("r_.tag = {}; r_.u.err = e_;", crate::backend::AX_FAIL));
            self.emit("return r_;".to_string());
        }
        self.ind -= 1;
        self.emit("}".to_string());
        "0".to_string()
    }

    /// 展开失败时的分支：在 `try` 块内跳 catch，否则照旧返回 `fail`（main 打印后退出 1）。
    pub fn emit_try_branch(&mut self, rv: &str, res_ty: &Ty) {
        let ctx = self.try_stack.last().map(|c| {
            (
                c.err_var.clone(),
                c.target.clone(),
                c.defers_depth,
            )
        });
        if let Some((err_var, target, depth)) = ctx {
            self.emit(format!("if ({}.tag == {}) {{", rv, AX_FAIL));
            self.ind += 1;
            self.emit_defers_from(depth);
            self.emit(format!("{} = {}.u.err;", err_var, rv));
            self.emit(format!("goto {};", target));
            self.ind -= 1;
            self.emit("}".to_string());
            return;
        }
        self.emit(format!("if ({}.tag == {}) {{", rv, AX_FAIL));
        self.ind += 1;
        self.emit_defers(None);
        if self.is_main {
            self.emit(format!("ax_write_stderr({}.u.err.msg);", rv));
            self.emit("ax_write_stderr(AX_S(\"\\n\"));".to_string());
            self.emit("return 1;".to_string());
        } else if matches!(&*self.f.ret, TyS::Result(_)) {
            let retc = self.cg.ct(&self.f.ret);
            self.emit(format!(
                "return ({}){{ .tag = {}, .u.err = {}.u.err }};",
                retc, AX_FAIL, rv
            ));
        } else {
            // 函数返回类型不是 Result，无法返回结构体错误；ax_trap 为 _Noreturn，
            // 不要额外生成与返回类型冲突的 `return 0;`。
            self.emit(format!(
                "ax_trap(1, {}, 0, 0, \"%s\", (const char*)ax_str_data({}.u.err.msg));",
                cstr(&self.cg.path), rv
            ));
        }
        self.ind -= 1;
        self.emit("}".to_string());
    }

    // ---------- 调用 ----------

    /// 实参被 sema 标记为 move（take）时，登记源变量待语句末尾置零。
    /// 置零按「源变量自身类型」而非形参期望类型：Nullable 形参接收的 class 值
    /// 变量源类型是 Profile*（应发 `v_p = NULL;`），形参的 axopt_opt_Profile
    /// 结构体类型不能用于置零。ctor 与 func 两条实参生成路径共用。
    pub(crate) fn record_move_zero(&mut self, expr: &'a ast::EPtr) {
        if self.is_move(expr.id) && matches!(&expr.k, Expr::Path { .. }) {
            let src_ty = self.ty_or_int(expr.id);
            self.pending_move_zeros.push((expr, src_ty));
        }
    }

    fn call(&mut self, e: &'a ast::EPtr, want: Option<&Ty>) -> String {
        let args: &'a [ast::N<ast::Arg>] = match &e.k {
            Expr::Call { args, .. } => args,
            _ => &[],
        };
        let ck = self
            .cg
            .slot(&e.id)
            .and_then(|s| s.ckind)
            .unwrap_or("");
        if let Expr::Call { callee, .. } = &e.k {
            if let Expr::Path { segs, .. } = &callee.k {
                if segs.len() == 1 {
                    let res = self.res_of(callee.id);
                    if let Some(crate::sema::Res::Local(_v)) = &res {
                        let ct = self.ty_or_int(callee.id);
                        if matches!(&*ct, TyS::Func(..)) {
                            let (nm, _vi) = self.var_c(callee);
                            let mut a: Vec<String> = Vec::new();
                            for x in args {
                                a.push(self.gen(&x.k.expr, None, false, false));
                            }
                            return format!("{}({})", nm, a.join(", "));
                        }
                    }
                }
            }
        }
        let ck = self
            .cg
            .slot(&e.id)
            .and_then(|s| s.ckind)
            .unwrap_or("");
        if ck == "arena" {
            // O-20：`Arena()` 创建区域分配器（原 new Arena()）
            return "ax_arena_create()".to_string();
        }
        if ck == "offsetof" {
            // offsetof(Type, field) → C11 offsetof(CType, f_field)。
            // 类型与字段的 C 名映射由 sema 已完成（offsetof_ty / offsetof_field）。
            let sl = self.cg.slot(&e.id).cloned().unwrap_or_default();
            let sty = sl.offsetof_ty.unwrap_or_else(|| t_void());
            let field = sl.offsetof_field.unwrap_or_default();
            return format!("offsetof({}, f_{})", self.cg.ct(&sty), san(&field));
        }
        if ck == "sizeof" {
            // sizeof(Type|expr) → C11 sizeof(CType)。类型已在 sema 槽 sizeof_ty 中定形，
            // 实参本身不出现在生成代码。
            let sl = self.cg.slot(&e.id).cloned().unwrap_or_default();
            let sty = sl.sizeof_ty.unwrap_or_else(|| t_void());
            return format!("((int64_t)sizeof({}))", self.cg.ct(&sty));
        }
        if ck == "alignof" {
            // alignof(Type|expr) → C11 _Alignof(CType)。类型已在 sema 槽 align_of_ty
            // 中定形（变量/表达式形式已消歧为具体类型），`_Alignof(x)` 对变量是
            // GNU 扩展，必须生成 `_Alignof(CType)`。
            let sl = self.cg.slot(&e.id).cloned().unwrap_or_default();
            let aty = sl.align_of_ty.unwrap_or_else(|| t_void());
            return format!("((int64_t)_Alignof({}))", self.cg.ct(&aty));
        }
        if ck == "ctor" {
            // ctor_def 槽在 Rust 侧由 e.ty 反推（Named(Id(d))/Enum(d)）
            let ty = self.ty_or_int(e.id);
            let d: u32 = match &*ty {
                TyS::Named(DefId::Id(d), _) => *d,
                TyS::Enum(d) => *d,
                _ => 0,
            };
            let td = self.cg.s.typedefs[d as usize].clone();
            if td.kind == "struct" {
                return self.struct_literal(&ty, &td, args);
            }
            // 方案 B：构造函数名即类名，ctors map 最多有一个条目（类名→fid）
            let ctor_fid = td.ctors.get(&td.name)
                .copied()
                .or_else(|| td.ctors.values().next().copied());
            let nm = match ctor_fid {
                Some(fid) => {
                    let fname = &self.cg.s.funcs[fid].name;
                    format!("{}__new_{}", self.cg.class_name(td.id, &td), fname)
                }
                None => format!("{}__new", self.cg.class_name(td.id, &td)),
            };
            let params: Vec<(String, Ty, Option<BorrowKind>)> = match ctor_fid {
                Some(c) => self.cg.s.funcs[c].params.clone(),
                None => Vec::new(),
            };
            let ctor_pack = ctor_fid.map_or(false, |c| self.cg.s.funcs[c].varargs_pack);
            let ctor_fixed = if ctor_pack {
                params.len().saturating_sub(1)
            } else {
                params.len()
            };
            let mut out = Vec::new();
            for (i, arg) in args.iter().take(ctor_fixed).enumerate() {
                self.record_move_zero(&arg.k.expr);
                let wt = params.get(i).map(|p| p.1.clone());
                let mut v = match &wt {
                    Some(w) => self.gen(&arg.k.expr, Some(w), false, false),
                    None => self.gen(&arg.k.expr, None, false, false),
                };
                // 可空类型实参包装：形参是 Nullable(inner)，实参类型不是 Nullable
                if let Some(et) = &wt {
                    if let TyS::Nullable(_) = &**et {
                        let arg_ty = self.ty_or_int(arg.k.expr.id);
                        if !matches!(&*arg_ty, TyS::Nullable(_) | TyS::Null) {
                            let field_ct = self.cg.ct(et);
                            v = format!("({}){{1, {}}}", field_ct, v);
                        }
                    }
                }
                out.push(v);
            }
            if ctor_pack {
                let elem = match params.last().map(|p| &*p.1) {
                    Some(TyS::Array(e, _)) => e.clone(),
                    _ => t_object(),
                };
                let v = self.pack_varargs_c(&elem, args, ctor_fixed, None);
                out.push(v);
            }
            return format!("{}({})", nm, out.join(", "));
        }
        if ck == "ok" {
            let ty = self.ty_or_int(e.id);
            let rt: Ty = match want {
                Some(w) if matches!(&**w, TyS::Result(_)) => w.clone(),
                _ => ty.clone(),
            };
            let inner: Ty = match &*rt {
                TyS::Result(i) => i.clone(),
                _ => match &*ty {
                    TyS::Result(i) => i.clone(),
                    _ => t_object(),
                },
            };
            let v = self.gen_to(&args[0].k.expr, &inner);
            let rtc = self.cg.ct(&rt);
            return format!("({}){{ .tag = {}, .u.ok = {} }}", rtc, AX_OK, v);
        }
        if ck == "fail" {
            let v = self.gen(&args[0].k.expr, Some(&t_error()), false, false);
            let rt = if matches!(&*self.f.ret, TyS::Result(_)) {
                self.f.ret.clone()
            } else {
                self.ty_or_int(e.id)
            };
            let rtc = self.cg.ct(&rt);
            return format!("({}){{ .tag = {}, .u.err = {} }}", rtc, AX_FAIL, v);
        }
        if ck == "base_method" {
            let sl = self.cg.slot(&e.id).cloned().unwrap_or_default();
            let fid = sl.method.unwrap_or(0);
            let (params, fname) = {
                let f = &self.cg.s.funcs[fid];
                (f.params.clone(), f.name.clone())
            };
            let pd = sl.method_owner.unwrap_or(0);
            let ptd = self.cg.s.typedefs[pd as usize].clone();
            let mut out = vec!["(void*)self".to_string()];
            out.extend(self.call_args_packed(fid, &params, args));
            return format!(
                "{}__{}({})",
                self.cg.class_name(ptd.id, &ptd),
                san(&fname),
                out.join(", ")
            );
        }
        if ck == "unreachable" {
            // unreachable()：逻辑不可达分支，运行到达即 trap
            return "ax_trap(R_PANIC, \"<ax>\", 0, 0, \"unreachable reached\")".to_string();
        }
        if ck == "rt_type_tag" {
            // rt_type_tag(v) -> int：实参先按 object 装箱（coerce_c -> box_()），
            // 然后生成 C 代码 ((ax_box*)<boxed>)->tag 读取运行时类型标签。
            let arg = &args[0].k.expr;
            let v = self.gen_to(arg, &t_object());
            return format!("((int64_t)((ax_box*)({}))->tag)", v);
        }
        if ck == "c_field" {
            // c_field(obj, field_name) -> 字段值：生成 ((CType*)(&obj))->field
            // 若 obj 的 C 类型已是指针（如 ax_box*），则不再取地址。
            // 用户 struct 的 C 字段名为 f_<name>（与 field_access 一致）；
            // 运行时结构体（ax_arr/ax_map/ax_box）使用原始字段名。
            let obj_arg = &args[0].k.expr;
            let field_arg = &args[1].k.expr;
            let ov = self.gen(obj_arg, None, false, false);
            let ot = self.ty_or_int(obj_arg.id);
            let octy = self.cg.ct(&ot);
            let field = self.cg_extract_str_lit(field_arg);
            let slot = self.cg.slot(&e.id);
            let is_user_struct = slot.and_then(|s| s.field_owner).is_some();
            let c_field = if is_user_struct { format!("f_{}", san(&field)) } else { field };
            let (ptr_cast, addr) = if octy.ends_with('*') {
                (octy.clone(), ov)
            } else {
                (format!("{}*", octy), format!("&({})", ov))
            };
            return format!("(({})({}))->{}", ptr_cast, addr, c_field);
        }
        if ck == "c_field_ptr" {
            // c_field_ptr(obj, field_name) -> 字段地址 &field：生成 &((CType*)(&obj))->field
            let obj_arg = &args[0].k.expr;
            let field_arg = &args[1].k.expr;
            let ov = self.gen(obj_arg, None, false, false);
            let ot = self.ty_or_int(obj_arg.id);
            let octy = self.cg.ct(&ot);
            let field = self.cg_extract_str_lit(field_arg);
            let slot = self.cg.slot(&e.id);
            let is_user_struct = slot.and_then(|s| s.field_owner).is_some();
            let c_field = if is_user_struct { format!("f_{}", san(&field)) } else { field };
            let (ptr_cast, addr) = if octy.ends_with('*') {
                (octy.clone(), ov)
            } else {
                (format!("{}*", octy), format!("&({})", ov))
            };
            return format!("&(({})({}))->{}", ptr_cast, addr, c_field);
        }
        if ck == "c_offset" {
            // c_offset(ptr, offset) -> T*：生成 ((T*)((char*)ptr + offset))
            let ptr_arg = &args[0].k.expr;
            let offset_arg = &args[1].k.expr;
            let pv = self.gen(ptr_arg, None, false, false);
            let pt = self.ty_or_int(ptr_arg.id);
            let inner = match &*pt {
                TyS::Ptr(inner) => inner.clone(),
                _ => t_object(),
            };
            let icty = self.cg.ct(&inner);
            let offv = self.gen(offset_arg, None, false, false);
            return format!("(({icty}*)((char*)({pv}) + {offv}))");
        }
        if ck == "ptr_cast" {
            // ptr_cast<T*>(addr) -> T*：生成 ((T*)(uintptr_t)addr)
            // 需要 uintptr_t typedef（无 stdint.h 时手动定义，见 kernel.c）
            let addr_arg = &args[0].k.expr;
            let av = self.gen(addr_arg, None, false, false);
            let target_ty = self.ty_or_int(e.id);
            let inner = match &*target_ty {
                TyS::Ptr(inner) => inner.clone(),
                _ => t_object(),
            };
            let icty = self.cg.ct(&inner);
            return format!("(({icty}*)(uintptr_t)({av}))");
        }
        if ck == "ptr_cast_ptr_to_int" {
            // ptr_cast<int>(ptr) -> int：生成 (uintptr_t)(ptr)
            let addr_arg = &args[0].k.expr;
            let av = self.gen(addr_arg, None, false, false);
            return format!("((uintptr_t)({av}))");
        }
        if ck == "typeof" {
            // 编译期常量：直接生成字符串字面量，实参根本不出现在生成代码里
            let name = self
                .cg
                .slot(&e.id)
                .and_then(|s| s.bname.clone())
                .unwrap_or_default();
            return format!("AX_S({})", cstr(&name));
        }
        if ck == "thread" {
            // thread(func, arg) -> ax_thread_create(func, arg)
            // func 必须是 func 类型，arg 作为 void* 上下文传入
            let args: &'a [ast::N<ast::Arg>] = match &e.k {
                Expr::Call { args, .. } => args,
                _ => return "0".to_string(),
            };
            let fv = if args.is_empty() {
                "NULL".to_string()
            } else {
                self.gen(&args[0].k.expr, None, false, false)
            };
            let av = if args.len() < 2 {
                "NULL".to_string()
            } else {
                let arg_ty = self.cg.s.ty_of(args[1].k.expr.id);
                let av = self.gen(&args[1].k.expr, None, false, false);
                // 句柄/对象类型（非标量）：取地址并转为 void*，避免 struct 值直接传给 void* 参数
                let needs_addr = arg_ty.as_ref().map_or(false, |t| {
                    // 非标量类型（句柄、对象、数组、map 等）：取地址并转为 void*
                    matches!(
                        &**t,
                        TyS::Named(_, _) | TyS::Object | TyS::Array(_, _) | TyS::Map(_, _)
                    )
                });
                if needs_addr {
                    format!("(void*)&{}", av)
                } else {
                    format!("(void*)(int64_t){}", av)
                }
            };
            return format!("ax_thread_create((ax_thread_fn){}, {})", fv, av);
        }
        if ck == "queue_create" {
            // queue<T>() -> ax_queue_create((int64_t)sizeof(T))
            let ty = self.ty_or_int(e.id);
            let elem_ty = match &*ty {
                TyS::Named(DefId::Name("queue"), args) => {
                    args.first().cloned().unwrap_or_else(t_object)
                }
                _ => t_object(),
            };
            let etc = self.cg.ct(&elem_ty);
            return format!("ax_queue_create((int64_t)sizeof({}))", etc);
        }
        if ck == "builtin" {
            let bname = self
                .cg
                .slot(&e.id)
                .and_then(|s| s.bname.clone())
                .unwrap_or_default();
            if bname == "print" || bname == "println" {
                self.emit_print(args, bname == "println");
                return "0".to_string();
            }
            if bname == "readFile" {
                // readFile(path: string) -> string
                // 生成: ax_str result = AX_S(""); ax_read_file(path, &result);
                let path_val = self.gen(&args[0].k.expr, None, false, false);
                let t = self.tmpn();
                self.emit(format!("ax_str {} = AX_S(\"\");", t));
                self.emit(format!("ax_read_file({}, &{});", path_val, t));
                return t;
            }
            if bname == "writeFile" {
                // writeFile(path: string, content: string) -> int
                let path_val = self.gen(&args[0].k.expr, None, false, false);
                let content_val = self.gen(&args[1].k.expr, None, false, false);
                return format!("ax_file_write_all({}, {})", path_val, content_val);
            }
            if bname == "printf" {
                // printf(format: string[, s: string]) -> void —— 输出到 stdout，支持 %s 替换
                let format_val = self.gen(&args[0].k.expr, None, false, false);
                if args.len() == 2 {
                    let content_val = self.gen(&args[1].k.expr, None, false, false);
                    let f = self.tmpn();
                    let s = self.tmpn();
                    self.emit(format!("ax_str {} = {};", f, format_val));
                    self.emit(format!("ax_str {} = {};", s, content_val));
                    self.emit(format!("{{ for (int64_t __i = 0; __i < ax_str_len({}); __i++) {{ if (ax_str_data({})[__i] == '%' && __i + 1 < ax_str_len({}) && ax_str_data({})[__i + 1] == 's') {{ ax_write_stdout({}); __i++; }} else {{ fputc(ax_str_data({})[__i], stdout); }} }} fflush(stdout); }}", f, f, f, f, s, f));
                } else {
                    self.emit(format!("ax_write_stdout({});", format_val));
                }
                return "0".to_string();
            }
            if bname == "read" {
                // read() -> string —— 从 stdin 一次性读取全部内容直到 EOF
                let t = self.tmpn();
                self.emit(format!("ax_str {} = AX_S(\"\");", t));
                let mut s = String::from("{{ char __buf[4096]; size_t __n; while ((__n = fread(__buf, 1, sizeof(__buf), stdin)) > 0) {{ ");
                s.push_str(&t);
                s.push_str(" = ax_str_concat(");
                s.push_str(&t);
                s.push_str(", ");
                s.push_str("ax_str_from_bytes((const uint8_t*)__buf, (int64_t)__n)); }} }}");
                self.emit(s);
                return t;
            }
            if bname == "readln" {
                // readLn() -> string —— 内联实现：从 stdin 读一行（不含换行），EOF 返回空字符串
                // 生成：ax_str __t = AX_S(""); { char __buf[256]; int __i=0,__ch; while((__ch=fgetc(stdin))!=EOF&&__ch!='\\n'){if(__i<255)__buf[__i++]=(char)__ch;} if(!(__ch==EOF&&__i==0)){__buf[__i]='\\0';__t=ax_str_from_bytes((const uint8_t*)__buf,(int64_t)__i);} }
                let t = self.tmpn();
                self.emit(format!("ax_str {} = AX_S(\"\");", t));
                let mut s = String::from("{{ char __buf[256]; int __i=0,__ch; while((__ch=fgetc(stdin))!=EOF&&__ch!='\\n'){{if(__i<255)__buf[__i++]=(char)__ch;}} if(!(__ch==EOF&&__i==0)){{__buf[__i]='\\0';");
                s.push_str(&t);
                s.push_str(" = ax_str_from_bytes((const uint8_t*)__buf,(int64_t)__i);}} }}");
                self.emit(s);
                return t;
            }
            if bname == "readf" {
                // readf() -> string —— 内联实现：跳过前导空白，读取下一个空白分隔 token，EOF 返回空字符串
                let t = self.tmpn();
                self.emit(format!("ax_str {} = AX_S(\"\");", t));
                let mut s = String::from("{{ char __buf[256]; int __i=0,__ch; do {{ __ch = fgetc(stdin); }} while (__ch != EOF && (__ch==' '||__ch=='\\t'||__ch=='\\n'||__ch=='\\r')); if (__ch != EOF) {{ __buf[__i++] = (char)__ch; while ((__ch=fgetc(stdin))!=EOF && __ch!=' '&&__ch!='\\t'&&__ch!='\\n'&&__ch!='\\r') {{ if(__i<255)__buf[__i++]=(char)__ch; }} }} if (!(__i==0 && __ch==EOF)) {{ __buf[__i]='\\0'; ");
                s.push_str(&t);
                s.push_str(" = ax_str_from_bytes((const uint8_t*)__buf,(int64_t)__i); }} }}");
                self.emit(s);
                return t;
            }
            if bname == "readInt" {
                // readInt() -> int —— 内联实现：从 stdin 读一行并解析为 int，失败返回 0
                let t = self.tmpn();
                self.emit(format!("int {} = 0;", t));
                let mut s = String::from("{{ char __buf[256]; int __i=0,__ch; while((__ch=fgetc(stdin))!=EOF&&__ch!='\\n'){{if(__i<255)__buf[__i++]=(char)__ch;}} if(!(__ch==EOF&&__i==0)){{__buf[__i]='\\0'; int __s=1; const char* __p=__buf; if(*__p=='-'){{__s=-1;__p++;}} int __v=0; while(*__p>='0'&&*__p<='9'){{__v=__v*10+(*__p-'0');__p++;}} ");
                s.push_str(&t);
                s.push_str(" = __v*__s;}} }}");
                self.emit(s);
                return t;
            }
            return "0".to_string();
        }
        if ck == "module" {
            // std.time.now() / std.time.parse() 等代码生成内建（Call + 路径形式）：
            // 从 callee 路径中提取模块名，去掉 "std." 前缀后匹配 codegen builtin。
            if let Expr::Call { callee, args } = &e.k {
                if let Expr::Path { segs, .. } = &callee.k {
                    if segs.len() >= 3 && segs[0] == "std" {
                        let mod_name = segs[1].clone();
                        let fn_name = segs.last().unwrap().clone();
                        let ptypes = crate::sema::module_sig(&mod_name, &fn_name).map(|(ps, _)| ps);
                        let mut a: Vec<String> = Vec::new();
                        for (i, x) in args.iter().enumerate() {
                            let pt = ptypes.as_ref().and_then(|ps| ps.get(i).cloned().flatten());
                            let v = match pt {
                                Some((ty, _)) => self.gen(&x.k.expr, Some(&ty), false, false),
                                None => self.gen(&x.k.expr, None, false, false),
                            };
                            a.push(v);
                        }
                        return match (mod_name.as_str(), fn_name.as_str()) {
                            ("time", "now") => "ax_now_ms()".to_string(),
                            ("time", "from_unix_ms") => a[0].clone(),
                            ("time", "parse") => {
                                format!("ax_time_parse_result({}, {})", a[0], a[1])
                            }
                            _ => "0".to_string(),
                        };
                    }
                }
            }
            return "0".to_string();
        }
        if ck == "func" {
            let fid = self
                .cg
                .slot(&e.id)
                .and_then(|s| s.func)
                .unwrap_or(0);
            let f = &self.cg.s.funcs[fid];
            let nm = self.cg.fn_name_idx(fid);
            // extern "C" 与 C 库交互：
            //   - axrt 函数（名以 ax_ 开头，如 ax_str_cmp）：期望 ax_str 结构体，直接传递，不转换
            //   - C 库函数（如 puts）：期望 const char*，将 ax_str 转为 (const char*)ax_str_data({})
            let is_extern_c_lib = f.is_extern && !nm.starts_with("ax_");
            let ret_is_str = matches!(&*f.ret, TyS::Str);
            let params = f.params.clone();
            let f_varargs = f.varargs;
            let f_pack = f.varargs_pack;
            let fixed_param_count = if f_pack {
                params.len().saturating_sub(1)
            } else {
                params.len()
            };
            // axrt 函数的 extern 声明由 axrt.h 提供（已通过 #include 引入），
            // 无需在生成代码中重复声明，避免与 axrt.h 中的类型不一致（如 int vs int64_t、缺少 volatile）。
            // C 库函数（如 puts）已在标准头文件中声明，同样无需重复声明。
            let mut out = Vec::new();
            self.hoisted_call_args.clear();
            // P3 函数重载优化：收集所有参数临时变量声明，统一在函数调用前 emit，
            // 避免声明与参数值生成交织，使生成的 C 代码更紧凑。
            let mut temp_decls: Vec<String> = Vec::new();
            for (i, arg) in args.iter().enumerate() {
                // 命名可变参数打包区：由 pack_varargs_c 统一收集为末位数组实参
                if f_pack && i >= fixed_param_count {
                    continue;
                }
                self.record_move_zero(&arg.k.expr);
                // 裸可变参数位置（超出固定形参的实参）：不做类型期望，直接传递
                let expect_ty = if f_varargs && !f_pack && i >= fixed_param_count {
                    None
                } else {
                    params.get(i).map(|p| p.1.clone())
                };
                // 预计算可空类型信息，避免在 match 后再次借用 expect_ty
                let expect_is_nullable = expect_ty
                    .as_ref()
                    .map_or(false, |et| matches!(&**et, TyS::Nullable(_)));
                let expect_ct = expect_ty.as_ref().map(|et| self.cg.ct(et));
                let mut v = match expect_ty {
                    Some(ty) => {
                        let p = &params[i];
                        // ref 形参：实参需传地址。
                        //   - 局部变量：取 &var
                        //   - 本身是 ref 形参：直接传指针（var_c 取 base，不走 path() 的 *ptr）
                        //   - 字面量/复杂表达式：先落临时变量，再取其地址
                        if p.2.is_some() {
                            if let Some(v) = self.ref_arg_c(&arg.k.expr, &ty) {
                                out.push(v);
                                continue;
                            }
                            if let Expr::Path { .. } = &arg.k.expr.k {
                                if let Some(crate::sema::Res::Local(vi)) = self.res_of(arg.k.expr.id) {
                                    let b = vi.borrow();
                                    let (base, _) = self.var_c(&arg.k.expr);
                                    if b.is_param && b.borrow.is_some() {
                                        out.push(base);
                                        continue;
                                    } else if !b.is_param {
                                        out.push(format!("&{}", base));
                                        continue;
                                    }
                                }
                                // 模块级全局变量（如 `Semaphore sem` 后传 &sem）：
                                // 直接取 C 层全局名地址；不可落入下方"非左值"兜底——
                                // 兜底会先把结构体拷贝到临时再取地址，导致 init/加锁/
                                // 计数全部作用在副本上（P1-3 修复，原 Mutex 同受影响）。
                                if let Some(crate::sema::Res::Global(name)) = self.res_of(arg.k.expr.id) {
                                    out.push(format!("&{}__{}", self.cg.module_prefix, san(&name)));
                                    continue;
                                }
                            }
                            // 非左值实参：创建临时变量，传其地址。
                            // 若实参已是 &x（AddrOf），gen 已生成 &v，直接传 val，
                            // 避免 &(&x) 产生 ax_str** 而非 ax_str*。
                            let val = self.gen(&arg.k.expr, Some(&ty), false, false);
                            if val.starts_with('&') || val.starts_with("(*") {
                                out.push(val);
                                continue;
                            }
                            let (temp, decl) = self.declare_deferred(&ty, &val);
                            temp_decls.push(decl);
                            if matches!(&*ty, TyS::Array(_, None)) {
                                if let Some(h) = self.cg.drop_helper(&ty) {
                                    self.defers
                                        .last_mut()
                                        .unwrap()
                                        .push(DeferAction::DropHelper(h, temp.clone()));
                                }
                            }
                            out.push(format!("&{}", temp));
                            continue;
                        }
                        let mut val = {
                            // 对按值传递的句柄/对象类型（C 层已是指针，如 File），若实参
                            // 已显式取地址（&x）：
                            //   - 操作数本身已是指针类型（如 File 句柄）：直接传 x（ax_file*），
                            //     避免生成 ax_file**；
                            //   - 操作数是值类型（如 string）：需取地址 &gen(x)，如 &v_tmp = ax_str*。
                            // 判断依据是操作数类型而非形参类型，避免把 string* 形参的 &tmp
                            // 误生成 v_tmp（ax_str）而非 &v_tmp（ax_str*），这会导致
                            // ax_net_socket_recv(sock, v_tmp, ...) 类型不匹配。
                            if matches!(&arg.k.expr.k, Expr::AddrOf { .. }) {
                                if let Expr::AddrOf { operand, .. } = &arg.k.expr.k {
                                    let ot = self.ty_or_int(operand.id);
                                    if self.cg.is_ref_type(&ot) {
                                        let operand_val = self.gen(operand, None, false, false);
                                        // 对句柄类型（File/queue/thread/Handle）的 &x 传参
                                        // （如 file.close(&f)），调用后将 x 置 NULL，避免后续
                                        // ax_drop_2 对已释放句柄的 double close（tar_test.ax UAF 根因）。
                                        if matches!(&*ot, TyS::Named(DefId::Name(n), _) if matches!(*n, "File" | "queue" | "thread" | "Handle")) {
                                            self.emit(format!("{} = NULL;", operand_val));
                                        }
                                        operand_val
                                    } else {
                                        format!("&{}", self.gen(operand, None, false, false))
                                    }
                                } else {
                                    self.gen(&arg.k.expr, Some(&ty), false, false)
                                }
                            } else {
                                self.gen(&arg.k.expr, Some(&ty), false, false)
                            }
                        };
                        // 动态数组临时量：绑定到局部变量并登记 scope-exit drop，
                        // 释放 ax_arr_of(...) 产生的堆 data 缓冲区（#67 bytes_test 泄漏根因）。
                        // Path 变量（如 `fnv32(data)` 中的 `data`）直接传递，由原变量的
                        // scope-exit drop 负责释放，避免 `t54 = v_data` 浅拷贝后对同一 data
                        // 指针双重释放（fnv32String/fnv64String RC=-1073740940 根因）。
                        if matches!(&*ty, TyS::Array(_, None)) {
                            if let Some(h) = self.cg.drop_helper(&ty) {
                                if !matches!(&arg.k.expr.k, Expr::Path { .. }) {
                                    let (temp, decl) = self.declare_deferred(&ty, &val);
                                    temp_decls.push(decl);
                                    self.defers
                                        .last_mut()
                                        .unwrap()
                                        .push(DeferAction::DropHelper(h, temp.clone()));
                                    val = temp;
                                }
                            }
                        }
                        // 由值传入的 string 堆临时（如 os.tempDir() 结果）：在 .p 转换前
                        // 物化成局部变量，调用后在块退出时 ax_str_free。形参 ParamGuard
                        // 仅在 p.p != init 时释放，临时量 move 进形参后 p.p == init，
                        // 不释放，会泄漏。视图/变量/字面量不物化（str_temp_owned 为 false）。
                        if matches!(&*ty, TyS::Str)
                            && self.str_temp_owned(&arg.k.expr)
                        {
                            let (t, decl) = self.declare_deferred(&t_string(), &val);
                            temp_decls.push(decl);
                            self.defers
                                .last_mut()
                                .unwrap()
                                .push(DeferAction::StrFree(t.clone()));
                            val = t;
                        }
                        // 由值传入的 class/Handle 等引用类型堆临时（如 new Point(1)）：
                        // 物化成局部变量并登记 scope-exit DropHelper。若该临时量
                        // 与返回值别名，var_decl 会在声明后空指针化，避免 double free。
                        if self.cg.drop_supported(&ty)
                            && self.cg.is_ref_type(&ty)
                            && !matches!(&*ty, TyS::Str | TyS::Array(..) | TyS::Object)
                            && self.drop_temp_owned(&arg.k.expr)
                        {
                            let (temp, decl) = self.declare_deferred(&ty, &val);
                            temp_decls.push(decl);
                            if let Some(h) = self.cg.drop_helper(&ty) {
                                self.defers
                                    .last_mut()
                                    .unwrap()
                                    .push(DeferAction::DropHelper(h, temp.clone()));
                                self.hoisted_call_args.push(temp.clone());
                            }
                            val = temp;
                        }
                        if arg.k.borrow {
                            // ref 实参：优先使用 ref_arg_c，对句柄类型（C 层已是指针，
                            // 如 File）不再重复取地址；若 ref_arg_c 返回 None，则按原
                            // 逻辑补上 &。避免对 File 句柄生成 ax_file** 而期望 ax_file*。
                            if let Some(v) = self.ref_arg_c(&arg.k.expr, &ty) {
                                val = v;
                            } else if !val.starts_with('&') && !val.starts_with("(*") {
                                val = format!("&({})", val);
                            }
                        }
                        if is_extern_c_lib && matches!(&*ty, TyS::Str) {
                            // ax_str -> const char*：取底层指针（AX_S 等字面量已空终止）
                            val = format!("(const char*)ax_str_data({})", val);
                        }
                        val
                    }
                    None => {
                        let mut v = self.gen(&arg.k.expr, None, false, false);
                        let arg_ty = self.ty_opt(arg.k.expr.id);
                        let result = if let Some(ty) = &arg_ty {
                            if matches!(&**ty, TyS::Array(_, None)) {
                                if let Some(h) = self.cg.drop_helper(ty) {
                                    // Path 变量直接传递，避免浅拷贝双重释放
                                    if !matches!(&arg.k.expr.k, Expr::Path { .. }) {
                                            let (temp, decl) = self.declare_deferred(ty, &v);
                                            temp_decls.push(decl);
                                            self.defers
                                                .last_mut()
                                                .unwrap()
                                                .push(DeferAction::DropHelper(h, temp.clone()));
                                            temp
                                        } else {
                                            v
                                        }
                                } else {
                                    v
                                }
                            } else {
                                v
                            }
                        } else {
                            v
                        };
                        // 由值传入的 string 堆临时（无期望类型分支）：物化为局部变量，
                        // 调用后在块退出时 ax_str_free。
                        if matches!(&arg_ty, Some(ty) if matches!(&**ty, TyS::Str))
                            && self.str_temp_owned(&arg.k.expr)
                        {
                            let (t, decl) = self.declare_deferred(&t_string(), &result);
                            temp_decls.push(decl);
                            self.defers
                                .last_mut()
                                .unwrap()
                                .push(DeferAction::StrFree(t.clone()));
                            v = t;
                        } else {
                            v = result;
                        }
                        // 由值传入的 class/Handle 等引用类型堆临时（如 new Point(1)）：
                        // 物化成局部变量并登记 scope-exit DropHelper。若该临时量
                        // 与返回值别名，var_decl 会在声明后空指针化，避免 double free。
                        if let Some(ty) = &arg_ty {
                                if self.cg.drop_supported(ty)
                                    && self.cg.is_ref_type(ty)
                                    && !matches!(&**ty, TyS::Str | TyS::Array(..) | TyS::Object)
                                    && self.drop_temp_owned(&arg.k.expr)
                                {
                                    let (temp, decl) = self.declare_deferred(ty, &v);
                                    temp_decls.push(decl);
                                    if let Some(h) = self.cg.drop_helper(ty) {
                                        self.defers
                                            .last_mut()
                                            .unwrap()
                                            .push(DeferAction::DropHelper(h, temp.clone()));
                                        self.hoisted_call_args.push(temp.clone());
                                    }
                                    v = temp;
                                }
                        }
                        v
                    }
                };
                // 可空类型实参包装：形参是 Nullable(inner)，实参类型不是 Nullable
                //（如 if 窄化后 f: File? → File），需要将裸指针包装为
                // (axopt_opt_<inner>){1, v}，否则 C 层类型不兼容。
                if expect_is_nullable {
                    if let Some(field_ct) = &expect_ct {
                        let arg_ty = self.ty_or_int(arg.k.expr.id);
                        if !matches!(&*arg_ty, TyS::Nullable(_) | TyS::Null) {
                            v = format!("({}){{1, {}}}", field_ct, v);
                        }
                    }
                }
                out.push(v);
            }
            // 缺失的可选实参：用默认值表达式补全（C++ 风格 `int x = 0`）。
            // 仅当 args.len() < params.len() 且对应位置有 default 时触发。
            // 先 clone 出 defaults 避免 f 对 self.cg.s.funcs 的不可变借用与
            // self.gen 的可变借用冲突；gen 仅在调用期读取 expr，unsafe 提升
            // 生命周期到 'a 是安全的（不跨调用保存引用）。
            let defaults: Vec<Option<ast::EPtr>> = f.param_defaults.clone();
            for i in args.len()..params.len() {
                if let Some(default_expr) = &defaults[i] {
                    let expect_ty = params.get(i).map(|p| p.1.clone());
                    let expr_a: &'a ast::EPtr = unsafe { &*(default_expr as *const ast::EPtr) };
                    let v = match expect_ty {
                        Some(ty) => self.gen(expr_a, Some(&ty), false, false),
                        None => self.gen(expr_a, None, false, false),
                    };
                    out.push(v);
                }
            }
            // 命名可变参数：尾部实参打包成 T[] 追加为末位实参
            if f_pack {
                let elem = match params.last().map(|p| &*p.1) {
                    Some(TyS::Array(e, _)) => e.clone(),
                    _ => t_object(),
                };
                let v = self.pack_varargs_c(&elem, args, fixed_param_count, Some(&mut temp_decls));
                out.push(v);
            }
            // P3 函数重载优化：一次性 emit 所有参数临时变量声明，再生成函数调用，
            // 使声明集中在调用语句之前，C 代码更紧凑。
            for decl in &temp_decls {
                self.emit(decl.clone());
            }
            let mut call = format!("{}({})", nm, out.join(", "));
            if f.attrs.iter().any(|a| a.name == "ref") {
                // ref 返回值：解引用指针返回（*{...}）
                call = format!("*({})", call);
            }
            if is_extern_c_lib && ret_is_str {
                // const char* -> ax_str
                call = format!("ax_str_from_cstr({})", call);
            }
            return call;
        }
        // 转换 / 构造外的情况
        self.convert_call(e)
    }

    fn convert_call(&mut self, e: &'a ast::EPtr) -> String {
        let args: &'a [ast::N<ast::Arg>] = match &e.k {
            Expr::Call { args, .. } => args,
            _ => &[],
        };
        let conv = self.cg.slot(&e.id).and_then(|s| s.conv);
        let arg = match args.first() {
            Some(a) => &a.k.expr,
            None => return "0".to_string(),
        };
        let src_ty = self.ty_or_int(arg.id);
        let cast_to = self
            .cg
            .slot(&e.id)
            .and_then(|s| s.cast_to.clone());
        let dst = cast_to.unwrap_or_else(|| self.ty_or_int(e.id));
        let v = match conv {
            // upcast（含 interface 胖指针组装）交给 gen 出口的 coerce_c
            Some("upcast") => self.gen(arg, Some(&dst), false, false),
            Some(_) => self.gen(arg, None, false, false),
            None => {
                let d = dst.clone();
                self.gen(arg, Some(&d), false, false)
            }
        };
        match conv {
            // P7：Union → 单类型转换，由 coerce_c 生成运行时 tag 检查与字段提取
            Some("cast") if matches!(&*src_ty, TyS::Union(_)) => {
                self.coerce_c(v, &src_ty, &dst, &e.tok)
            }
            Some("cast") => self.cast(v, &src_ty, &dst, &e.tok),
            Some("unbox") => self.unbox(v, &dst, &e.tok),
            Some("box") => self.box_(v, &src_ty),
            Some("downcast") => {
                let tid = tag_of(&dst);
                let tv = self.declare(&src_ty, &v);
                let dstc = self.cg.ct(&dst);
                // 源是 interface（胖指针）时先取 .obj——对象指针在盒子里
                let obj = match self.cg.def_of(&match &*src_ty {
                    TyS::Named(d, _) => d.clone(),
                    _ => DefId::Id(0),
                }) {
                    Some(d) if d.kind == "interface" => format!("(({}){}.obj)", dstc, tv),
                    _ => tv.clone(),
                };
                let pa = self.pos_args(&e.tok);
                self.emit(format!(
                    "if ({} == NULL || {}->__tag != {}u) ax_trap(107, {}, \"downcast\");",
                    obj, obj, tid, pa
                ));
                format!("({}){}", dstc, obj)
            }
            Some("record2struct") => {
                let rv = self.declare(&src_ty, &v);
                let did = match &*dst {
                    TyS::Named(d, _) => d.clone(),
                    _ => DefId::Id(0),
                };
                let fields: Vec<String> = match self.cg.def_of(&did) {
                    Some(d) => d.fields.iter().map(|(n, _, _, _)| n.clone()).collect(),
                    None => Vec::new(),
                };
                let n = self.tmpn();
                let dstc = self.cg.ct(&dst);
                self.emit(format!(
                    "{} {}; memset(&{}, 0, sizeof({}));",
                    dstc, n, n, n
                ));
                for fname in &fields {
                    self.emit(format!(
                        "{}.f_{} = {}.f_{};",
                        n,
                        san(fname),
                        rv,
                        san(fname)
                    ));
                }
                n
            }
            _ => v,
        }
    }

    fn cast(&mut self, v: String, src: &Ty, dst: &Ty, tok: &'a crate::frontend::lexer::Tok) -> String {
        if src == dst {
            return v;
        }
        match (&**dst, &**src) {
            (TyS::Int(dbits, dsigned), TyS::Int(sbits, ssigned)) => {
                if (*dbits, *dsigned) == (64, true) && *sbits == 64 && *ssigned {
                    return v;
                }
                let pa = self.pos_args(tok);
                format!(
                    "ax_narrow((int64_t)({}), {}, {}, {})",
                    v,
                    dbits,
                    if *dsigned { 1 } else { 0 },
                    pa
                )
            }
            (TyS::Int(..), TyS::Float) => format!("((int64_t)({}))", v),
            (TyS::Int(..), TyS::Decimal) => {
                let pa = self.pos_args(tok);
                format!("ax_dec_to_i64({}, {})", v, pa)
            }
            (TyS::Float, TyS::Float) => v,
            (TyS::Float, TyS::Decimal) => format!("ax_dec_to_f64({})", v),
            (TyS::Float, _) => format!("((double)({}))", v),
            (TyS::Float32, _) => format!("((double)({}))", v),
            (TyS::Decimal, TyS::Decimal) => v,
            (TyS::Decimal, TyS::Int(..)) => format!("ax_dec_from_i64((int64_t)({}))", v),
            // P0-4：enum ↔ 整数转换。enum 在 C 层是 uint32_t；
            // → int 恒无损（uint32 ⊂ int64），int → enum 允许回绕（C 语义）
            (TyS::Int(..), TyS::Enum(_)) => format!("((int64_t)({}))", v),
            (TyS::Enum(_), TyS::Int(..)) => format!("((uint32_t)({}))", v),
            _ => v,
        }
    }

    fn unbox(&mut self, v: String, dst: &Ty, tok: &'a crate::frontend::lexer::Tok) -> String {
        let tv = self.declare(&t_object(), &v);
        let pa = self.pos_args(tok);
        match &**dst {
            TyS::Int(..) => format!("ax_unbox_int({}, {})", tv, pa),
            TyS::Float => format!("ax_unbox_f64({}, {})", tv, pa),
            TyS::Decimal => format!("ax_unbox_dec({}, {})", tv, pa),
            TyS::Str => format!("ax_unbox_str({}, {})", tv, pa),
            TyS::Bool => format!("ax_unbox_bool({}, {})", tv, pa),
            TyS::Nullable(inner) => {
                let inner = inner.clone();
                let tn = self.tmpn();
                let dstc = self.cg.ct(dst);
                self.emit(format!("{} {};", dstc, tn));
                self.emit(format!("{}.has = {} != NULL;", tn, tv));
                let tag = tag_of(&inner);
                let innerc = self.cg.ct(&inner);
                self.emit(format!(
                    "if ({0}.has) {0}.v = ({1})ax_unbox_ref({2}, {3}u, {4});",
                    tn, innerc, tv, tag, pa
                ));
                tn
            }
            _ => {
                let dstc = self.cg.ct(dst);
                self.emit(format!("/* unbox to {} */", dstc));
                let tag = tag_of(dst);
                format!("({})ax_unbox_ref({}, {}u, {})", dstc, tv, tag, pa)
            }
        }
    }

    fn box_(&mut self, v: String, src: &Ty) -> String {
        // 若源类型已是 Object，v 已经是 ax_box*，无需重复装箱
        if matches!(&**src, TyS::Object) {
            return v;
        }
        // 若 v 已经是 ax_box_new(...)（如递归 gen 已装箱），无需再次装箱，直接返回
        if v.starts_with("ax_box_new") {
            return v;
        }
        let tv = self.declare(src, &v);
        let srcc = self.cg.ct(src);
        format!(
            "ax_box_new({}u, &{}, (int64_t)sizeof({}))",
            tag_of(src),
            tv,
            srcc
        )
    }

    // ---------- 方法调用 ----------

    /// 生成 stdlib ax 层函数调用（P2-1）：从 module_call 的 func 分支与尾部 `_`
    /// 兜底分支共用。生成 `{mod}__{bare}` 符号、stdlib 定义时补 extern 前置声明、
    /// ref 形参传地址（局部/全局/非左值三路，P1-3 修复保持）。
    fn gen_stdlib_func_call(&mut self, f: usize, e: &'a ast::EPtr, args: &'a [ast::N<ast::Arg>]) -> String {
        let params = self.cg.s.funcs[f].params.clone();
        // 跨模块调用：f.name 已是 reg_name 结果（如 "big__add"，已带目标模块前缀），
        // 直接使用；同模块调用才走 fn_name_idx 加当前 module_prefix。
        // 单态化实例（P1 泛型特化）：C 名必须带实例后缀，交给 fn_name_idx
        // 统一生成（手工拼 `{mod}__{bare}` 会丢掉 mangle 后缀，
        // 跨模块调用泛型实例时会指向不存在的模板符号）
        let nm = if self.cg.s.funcs[f].mangle.is_some() {
            self.cg.fn_name_idx(f)
        } else if !self.cg.s.funcs[f].module.is_empty()
            && self.cg.s.funcs[f].module != format!("std.{}", self.cg.module_prefix)
            && self.cg.s.funcs[f].module != self.cg.module_prefix
        {
            // 跨模块调用：f.name = reg_name 输出（如 "std.math.big__add"），含点，
            // 不能直接用作 C 标识符。需构造 C 层函数名：
            //   {file_stem}__{bare_func_name}
            // 其中 file_stem 由 canon 推导：去掉 "std." 前缀后，只取最后一段
            // 路径组件（如 "std.math.big" → "big"），与 precompile_lib() 的
            // lib_mod_name()/file stem 一致。
            let canon = &self.cg.s.funcs[f].module;
            let rest = canon.strip_prefix("std.").unwrap_or(canon);
            let c_mod_prefix = rest.split('.').last().unwrap_or(rest);
            // 从 f.name 中提取 bare func name（reg_name 格式：{canon}__{bare_name}）
            let fname = &self.cg.s.funcs[f].name;
            let parts: Vec<&str> = fname.split("__").collect();
            let bare = parts.last().copied().unwrap_or(fname.as_str());
            format!("{}__{}", c_mod_prefix, bare)
        } else {
            self.cg.fn_name_idx(f)
        };
        // extern 前置声明只为「定义不在本 TU」的预编译 stdlib 函数生成；
        // 用户模块（import 的本地 .ax）函数会随入口 TU 一起生成定义
        //（fn_name_idx 同名），若再声明 extern（external linkage）
        // 会与后随的 static 定义冲突（C11 6.2.2p4：同标识符内外链接性混用）。
        let fmod = self.cg.s.funcs[f].module.clone();
        let is_stdlib_def = !fmod.is_empty()
            && crate::sema::STDLIB_MODULES.iter().any(|m| {
                *m == fmod.as_str() || m.ends_with(&format!(".{}", fmod))
            });
        if is_stdlib_def {
            // 返回/形参类型必须取函数声明的完整签名（funcs[f] 的 ret/params/borrow/varargs），
            // 不能取调用节点的槽类型 ty_or_int(e.id)：① try 块内隐式 result 展开（如
            // `time t = f()`）会把节点槽类型改写成解包后的内层类型 T（slot.implicit_try_res
            // 保留原 result<T>）；② 期望类型 / coerce 也可能改写槽类型。
            // extern 声明还必须与定义处 decl() 生成的 C 签名逐项一致，否则 gcc 报
            // conflicting types：
            //   - result<T> 定义处为 axres_* 结构体，不能写成 int64_t；
            //   - @ref 返回定义处为 T*；
            //   - ref const 形参定义处为 const T*，不能写成 T*（其他 ref 为 T*）；
            //   - varargs 形参定义处末尾带 `...`；
            //   - 无固定形参定义处为 `(void)`，extern 保持一致（避免 -Wstrict-prototypes）。
            let (ret_ty, has_ref_attr, f_varargs) = {
                let fi = &self.cg.s.funcs[f];
                (
                    fi.ret.clone(),
                    fi.attrs.iter().any(|a| a.name == "ref"),
                    fi.varargs,
                )
            };
            let mut ret_c = self.cg.ct(&ret_ty);
            if has_ref_attr {
                ret_c = format!("{}*", ret_c);
            }
            let mut param_cs: Vec<String> = params
                .iter()
                .map(|(_, pt, borrow)| {
                    let base = self.cg.ct(pt);
                    match borrow {
                        Some(BorrowKind::Const) => format!("const {}*", base),
                        Some(_) => format!("{}*", base),
                        None => base,
                    }
                })
                .collect();
            if f_varargs {
                param_cs.push("...".to_string());
            }
            let param_list = if param_cs.is_empty() {
                "void".to_string()
            } else {
                param_cs.join(", ")
            };
            self.cg.fn_decls.push(format!(
                "extern {} {}({});",
                ret_c, nm, param_list
            ));
        }
        let mut a: Vec<String> = Vec::new();
        for (i, x) in args.iter().enumerate() {
            let v = match params.get(i) {
                Some(p) => {
                    if p.2.is_some() {
                        // ref 形参：实参需传地址
                        if let Some(v) = self.ref_arg_c(&x.k.expr, &p.1) {
                            a.push(v);
                            continue;
                        }
                        if let Expr::Path { .. } = &x.k.expr.k {
                            if let Some(crate::sema::Res::Local(vi)) = self.res_of(x.k.expr.id) {
                                let b = vi.borrow();
                                let (base, _) = self.var_c(&x.k.expr);
                                if b.is_param && b.borrow.is_some() {
                                    base
                                } else if !b.is_param {
                                    format!("&{}", base)
                                } else {
                                    let val = self.gen(&x.k.expr, Some(&p.1), false, false);
                                    let temp = self.declare(&p.1, &val);
                                    format!("&{}", temp)
                                }
                            } else if let Some(crate::sema::Res::Global(name)) = self.res_of(x.k.expr.id) {
                                // 模块级全局变量：直接取 C 层全局名地址（P1-3 修复）
                                format!("&{}__{}", self.cg.module_prefix, san(&name))
                            } else {
                                let val = self.gen(&x.k.expr, Some(&p.1), false, false);
                                let temp = self.declare(&p.1, &val);
                                format!("&{}", temp)
                            }
                        } else {
                            let val = self.gen(&x.k.expr, Some(&p.1), false, false);
                            let temp = self.declare(&p.1, &val);
                            format!("&{}", temp)
                        }
                    } else {
                        let mut v = {
                            // 对按值传递的句柄/对象类型（C 层已是指针，如 File），若实参
                            // 已显式取地址（&x），直接传 x，避免生成 &x（ax_file**）而
                            // 期望 ax_file*。
                            if matches!(&x.k.expr.k, Expr::AddrOf { .. }) && self.cg.is_ref_type(&p.1) {
                                if let Expr::AddrOf { operand, .. } = &x.k.expr.k {
                                    let operand_val = self.gen(operand, None, false, false);
                                    // 对句柄类型（File/queue/thread/Handle）的 &x 传参
                                    // （如 file.close(&f)），调用后将 x 置 NULL，避免后续
                                    // ax_drop_2 对已释放句柄的 double close（tar_test.ax UAF 根因）。
                                    if matches!(&*p.1, TyS::Named(DefId::Name(n), _) if matches!(*n, "File" | "queue" | "thread" | "Handle")) {
                                        self.emit(format!("{} = NULL;", operand_val));
                                    }
                                    operand_val
                                } else {
                                    self.gen(&x.k.expr, Some(&p.1), false, false)
                                }
                            } else {
                                self.gen(&x.k.expr, Some(&p.1), false, false)
                            }
                        };
                        // 动态数组临时量：绑定到局部变量并登记 scope-exit drop，
                        // 释放 ax_arr_of(...) 产生的堆 data 缓冲区（#67 bytes_test 泄漏根因）。
                        // Path 变量（如 `hmac.sum(mac, ...)` 中的 `mac`）直接传递，由原变量的
                        // scope-exit drop 负责释放，避免 `t8 = v_mac` 浅拷贝后对同一 data
                        // 指针双重释放（crypto_test.ax RC=-1073740940 根因）。
                        // Str → Object / int → Object 等装箱临时量由 gen() 的 coerce_c 分支
                        // 统一绑定到局部变量并注册 DropHelper，此处无需重复处理。
                        if matches!(&*p.1, TyS::Array(_, None)) {
                            if let Some(h) = self.cg.drop_helper(&p.1) {
                                // 豁免所有"视图源"（Path/FieldAccess/Index）：变量有
                                // 自己的 scope-exit drop；字段副本归对象管（drop 副本
                                // 会 free 字段 data，二次访问 double free——
                                // html_template_test 二次 execute 崩溃根因）；
                                // m[k] 副本指向 map entry，drop 会悬垂 map 内部缓冲。
                                if !Self::str_view_src(&x.k.expr) {
                                    let temp = self.declare(&p.1, &v);
                                    self.defers
                                        .last_mut()
                                        .unwrap()
                                        .push(DeferAction::DropHelper(h, temp.clone()));
                                    v = temp;
                                }
                            }
                        }
                        v
                    }
                }
                None => {
                    let v = self.gen(&x.k.expr, None, false, false);
                    let result = if let Some(ty) = self.ty_opt(x.k.expr.id) {
                        if matches!(&*ty, TyS::Array(_, None)) {
                            if let Some(h) = self.cg.drop_helper(&ty) {
                                // 同上：豁免全部视图源（Path/FieldAccess/Index），
                                // 仅真堆临时（调用/字面量物化）登记 scope-exit drop
                                if !Self::str_view_src(&x.k.expr) {
                                    let temp = self.declare(&ty, &v);
                                    self.defers
                                        .last_mut()
                                        .unwrap()
                                        .push(DeferAction::DropHelper(h, temp.clone()));
                                    temp
                                } else {
                                    v
                                }
                            } else {
                                v
                            }
                        } else {
                            v
                        }
                    } else {
                        v
                    };
                    result
                }
            };
            // 由值传入的 string 堆临时（如 os.tempDir() 结果）：物化为局部变量，
            // 调用后在块退出时 ax_str_free。形参 ParamGuard 不释放初值（p.p == init），
            // 否则临时串 never 被释放，泄漏。视图/变量/字面量不物化（str_temp_owned 为 false）。
            let arg_ty = self.ty_opt(x.k.expr.id);
            let should_hoist = matches!(&arg_ty, Some(ty) if matches!(&**ty, TyS::Str))
                && self.str_temp_owned(&x.k.expr);
            if should_hoist {
                let t = self.declare(&t_string(), &v);
                // defer 调用展开时 self.defers 可能已 pop 当前帧；此时 StrFree
                // 无法注册，接受轻微泄漏（defer 执行于函数返回前，OS 会回收栈）。
                if let Some(last) = self.defers.last_mut() {
                    last.push(DeferAction::StrFree(t.clone()));
                }
                a.push(t);
            } else {
                a.push(v);
            }
        }
        format!("{}({})", nm, a.join(", "))
    }

    fn method_call(&mut self, e: &'a ast::EPtr) -> String {
        let (recv, args): (&'a ast::EPtr, &'a [ast::N<ast::Arg>]) = match &e.k {
            Expr::MethodCall { recv, args, .. } => (recv, args),
            _ => unreachable!(),
        };
        let sl = self.cg.slot(&e.id).cloned().unwrap_or_default();
        let mk = sl.mkind.unwrap_or("");
        if mk == "module" {
            return self.module_call(e);
        }
        if mk == "intrinsic" {
            return self.intrinsic(e);
        }
        if mk == "builtin_instance" {
            return self.builtin_instance(e);
        }
        if mk == "static" {
            let fid = sl.method.unwrap_or(0);
            let (params, cname) = {
                let f = &self.cg.s.funcs[fid];
                (f.params.clone(), self.cg.fn_name_idx(fid))
            };
            let out = self.call_args_packed(fid, &params, args);
            return format!("{}({})", cname, out.join(", "));
        }
        if mk == "gmethod" {
            // P2 泛型方法实例直呼：同一方法名可有多个实例，虚表槽无法承载，
            // 不查虚表；接收者作首参（与 virtual 同形），C 名走 fn_name_idx
            //（含实例 mangle 后缀，如 Holder__pick_int）
            let fid = sl.method.unwrap_or(0);
            let (params, cname) = {
                let f = &self.cg.s.funcs[fid];
                (f.params.clone(), self.cg.fn_name_idx(fid))
            };
            let recv_ty = self.ty_or_int(recv.id);
            let rv = self.gen(recv, None, false, false);
            let tv = self.declare(&recv_ty, &rv);
            // 临时接收者（如 f().method()）若为可释放堆临时，登记块退出 drop，
            // 避免泄漏。drop_temp_owned 仅对真临时量为 true，变量/视图不受影响。
            // 例外：MethodCall 接收者若返回 this.<field>（如 Box<T>.get() 返回 this.v），
            // 其值是接收者对象内部字段的借用指针，独立登记 drop 会与对象自身的 drop
            // 双重释放同一堆块（generic_mono_test.ax nest.get().get() 退出时崩溃）。
            if self.drop_temp_owned(recv)
                && !self.is_method_returning_this_field(recv)
            {
                if let Some(h) = self.cg.drop_helper(&recv_ty) {
                    self.defers
                        .last_mut()
                        .unwrap()
                        .push(DeferAction::DropHelper(h, tv.clone()));
                }
            }
            let mut out = vec![format!("(void*){}", tv)];
            out.extend(self.call_args_packed(fid, &params, args));
            return format!("{}({})", cname, out.join(", "));
        }
        if mk == "super" {
            let fid = sl.method.unwrap_or(0);
            let (params, fname) = {
                let f = &self.cg.s.funcs[fid];
                (f.params.clone(), f.name.clone())
            };
            let pd = sl.method_owner.unwrap_or(0);
            let ptd = self.cg.s.typedefs[pd as usize].clone();
            let mut out = vec!["(void*)self".to_string()];
            out.extend(self.call_args_packed(fid, &params, args));
            return format!(
                "{}__{}({})",
                self.cg.class_name(ptd.id, &ptd),
                san(&fname),
                out.join(", ")
            );
        }
        if mk == "parse" {
            return self.parse_call(e);
        }
        if mk == "truncate" {
            let v = self.gen(&args[0].k.expr, None, false, false);
            let bits = match &*sl.trunc_to.clone().unwrap_or_else(t_int) {
                TyS::Int(b, _) => *b,
                _ => 64,
            };
            let pa = self.pos_args(&e.tok);
            return format!("ax_narrow((int64_t)({}), {}, 1, {})", v, bits, pa);
        }
        if mk == "fromCodepoint" {
            return self.from_codepoint(e);
        }
        if mk == "strCompare" {
            // `string.compare(a, b)` 是模块级静态方法，接收者 `string` 仅是命名空间，
            // 不是 string 值，故直接取两个实参，不使用 recv。
            let a0 = self.gen(&args[0].k.expr, None, false, false);
            let a1 = self.gen(&args[1].k.expr, None, false, false);
            return format!("ax_str_cmp({}, {})", a0, a1);
        }
        if mk == "strFields" {
            // `string.fields(s)` 同理，接收者 `string` 仅是命名空间。
            let a0 = self.gen(&args[0].k.expr, None, false, false);
            return format!("ax_str_fields({})", a0);
        }
        if mk == "toUpperRune" {
            // `string.to_upper_rune(c)`：接收者 `string` 仅是命名空间，取单个 int 实参。
            let a0 = self.gen(&args[0].k.expr, None, false, false);
            return format!("ax_str_to_upper_rune({})", a0);
        }
        if mk == "toLowerRune" {
            // `string.to_lower_rune(c)`：接收者 `string` 仅是命名空间，取单个 int 实参。
            let a0 = self.gen(&args[0].k.expr, None, false, false);
            return format!("ax_str_to_lower_rune({})", a0);
        }
        if mk == "arena_alloc" {
            // O-17：`ar.Alloc(x)` —— 区域收养对象指针，返回值即 ArenaRef<T>
            //（C 层 T*）。实参在 sema 已按 move 处理。
            let recv = match &e.k {
                Expr::MethodCall { recv, .. } => recv,
                _ => unreachable!(),
            };
            let ar = self.gen(recv, None, false, false);
            let x = self.gen(&args[0].k.expr, None, false, false);
            let inner = match &*self.ty_or_int(e.id) {
                TyS::ArenaRef(i) => self.cg.ct(i),
                _ => "void*".to_string(),
            };
            return format!("(({})ax_arena_adopt({}, {}))", inner, ar, x);
        }
        // virtual
        let fid = match sl.method {
            Some(f) => f,
            None => return "0".to_string(),
        };
        let (params, fname) = {
            let f = &self.cg.s.funcs[fid];
            (f.params.clone(), f.name.clone())
        };
        let recv_ty = self.ty_or_int(recv.id);
        let rv = self.gen(recv, None, false, false);
        let tv = self.declare(&recv_ty, &rv);
        // 临时接收者（如 f().method()）若为可释放堆临时，登记块退出 drop，
        // 避免泄漏。drop_temp_owned 仅对真临时量为 true，变量/视图不受影响。
        // 例外：MethodCall 接收者若返回 this.<field>（如 Box<T>.get() 返回 this.v），
        // 其值是接收者对象内部字段的借用指针，独立登记 drop 会与对象自身的 drop
        // 双重释放同一堆块（generic_mono_test.ax nest.get().get() 退出时崩溃）。
        if self.drop_temp_owned(recv)
            && !self.is_method_returning_this_field(recv)
        {
            if let Some(h) = self.cg.drop_helper(&recv_ty) {
                self.defers
                    .last_mut()
                    .unwrap()
                    .push(DeferAction::DropHelper(h, tv.clone()));
            }
        }
        // 扩展方法：直接调用独立 C 函数 {TypeName}__{methodName}，不走虚表。
        // 接收者按目标类型传递：class 为指针（void* self_），struct/enum/interface 为值（取地址传入，函数内解引用）。
        if self.cg.s.funcs[fid].is_extension {
            let od = self.cg.s.typedefs[sl.method_owner.unwrap_or(0) as usize].clone();
            let cname = self.cg.class_name(od.id, &od);
            let recv_arg = match od.kind {
                "class" => format!("(void*){}", tv),
                _ => format!("&{}", tv),
            };
            let mut out = vec![recv_arg];
            out.extend(self.call_args_packed(fid, &params, args));
            return format!("{}__{}({})", cname, san(&fname), out.join(", "));
        }
        let mut out = vec![format!("(void*){}", tv)];
        out.extend(self.call_args_packed(fid, &params, args));
        let owner = sl.method_owner.unwrap_or(0);
        let od = self.cg.s.typedefs[owner as usize].clone();
        if od.kind == "interface" {
            // 方法落在 interface 上（接收者是 interface，或类接收者调用
            // interface 独有方法——类虚表里没有这个条目）。
            let (recv_def, recv_args) = match self.ty_opt(recv.id) {
                Some(t) => match &*t {
                    TyS::Named(DefId::Id(c), args) => (Some(*c), Some(args.clone())),
                    _ => (None, None),
                },
                None => (None, None),
            };
            match recv_def {
                Some(c) if self.cg.s.typedefs[c as usize].kind == "class" => {
                    // 类接收者：直接取该类的 shim 地址（override 已按类静态落定）
                    let cd = self.cg.s.typedefs[c as usize].clone();
                    // 接口类型实参：从该类对 od 的 impls 查找（如 `Box<T>:I<T>` → T 的实参）
                    let iface_args = cd
                        .impls
                        .iter()
                        .find(|&&(fid, _)| fid == od.id)
                        .map(|(_, a)| a.clone())
                        .unwrap_or_default();
                    let base = self.cg.iface_base_name(&od, &iface_args);
                    let iname = format!("Iface_{}", base);
                    let vt = format!("{}__{}__VT_", self.cg.class_name(cd.id, &cd), base);
                    return format!(
                        "(({}_VT*)&{})->{}({})",
                        iname,
                        vt,
                        san(&fname),
                        out.join(", ")
                    );
                }
                Some(i) => {
                    // interface 接收者（胖指针）：按**接收者的静态 interface** 取
                    // 虚表布局（方法可能来自其 extends 链，owner 与接收者不是同
                    // 一个 interface，布局不能混用），经 tv.vt 运行时派发。
                    // 泛型接口按接收者的静态类型实参单态化（如 `I<string>`）。
                    let rd = &self.cg.s.typedefs[i as usize];
                    let base = match &recv_args {
                        Some(args) => self.cg.iface_base_name(rd, args),
                        None => self.cg.iface_base_name(rd, &[]),
                    };
                    let iname = format!("Iface_{}", base);
                    out[0] = format!("(void*){}.obj", tv);
                    return format!(
                        "(({}_VT*){}.vt)->{}({})",
                        iname,
                        tv,
                        san(&fname),
                        out.join(", ")
                    );
                }
                _ => return "0".to_string(),
            }
        }
        if od.kind == "enum" {
            // enum：C 层为 uint32_t，直接调用 C 函数，无 vtable
            // 函数名与 gen_type_methods 中的 {}__{} 保持一致
            // self 参数取地址（&tv），其余参数按正常方式
            let cname = self.cg.class_name(od.id, &od);
            let mut out2: Vec<String> = vec![format!("&{}", tv)];
            out2.extend(out.into_iter().skip(1));
            return format!("{}__{}({})", cname, san(&fname), out2.join(", "));
        }
        let vt_ty = format!("{}_VT", self.cg.class_name(od.id, &od));
        format!(
            "((({}*){}->vt)->{})({})",
            vt_ty,
            tv,
            san(&fname),
            out.join(", ")
        )
    }

    /// 表达式是否是一条以变量/this 为根的左值链（可安全取地址）。
    /// 只认不会产生临时对象的形态：临时对象的字段不是左值，C 里取址非法。
    fn is_lvalue(e: &'a ast::EPtr) -> bool {
        match &e.k {
            ast::Expr::Path { .. } | ast::Expr::This => true,
            ast::Expr::FieldAccess { recv, .. } => Self::is_lvalue(recv),
            _ => false,
        }
    }

    /// 检查方法调用表达式 `e` 是否返回 `this.<field>`（借用接收者内部字段的指针）。
    /// 若是，其返回值不应独立登记 drop，避免与所有者对象的 drop 双重释放同一堆块。
    /// 例如 `Box<T>.get() { return this.v }` 返回 `this.v`，借用自 `this`。
    fn is_method_returning_this_field(&self, e: &ast::EPtr) -> bool {
        let Expr::MethodCall { .. } = &e.k else { return false };
        let Some(slot) = self.cg.slot(&e.id) else { return false };
        let Some(fid) = slot.method else { return false };
        let f = match self.cg.s.funcs.get(fid) {
            Some(f) => f,
            None => return false,
        };
        let Some(body) = &f.body else { return false };
        let last = match body.stmts.last() {
            Some(l) => l,
            None => return false,
        };
        match &last.k {
            Stmt::Return { value: Some(ret_expr) } => match &ret_expr.k {
                Expr::FieldAccess { recv, .. } => matches!(&recv.k, Expr::This),
                _ => false,
            },
            _ => false,
        }
    }

    fn builtin_instance(&mut self, e: &'a ast::EPtr) -> String {
        let (recv, args): (&'a ast::EPtr, &'a [ast::N<ast::Arg>]) = match &e.k {
            Expr::MethodCall { recv, args, .. } => (recv, args),
            _ => unreachable!(),
        };
        let rv = self.gen(recv, None, false, false);
        let recv_ty = self.ty_or_int(recv.id);
        let tv = self.declare(&recv_ty, &rv);
        // 临时接收者（如 f().method()）若为可释放堆临时，登记块退出 drop，
        // 避免泄漏。
        if self.drop_temp_owned(recv) {
            if let Some(h) = self.cg.drop_helper(&recv_ty) {
                self.defers
                    .last_mut()
                    .unwrap()
                    .push(DeferAction::DropHelper(h, tv.clone()));
            }
        }
        let b = self
            .cg
            .slot(&e.id)
            .and_then(|s| s.bname.clone())
            .unwrap_or_default();
        match b.as_str() {
            "row.empty" => format!("ax_row_empty({})", tv),
            "row.getString" => {
                let a = self.gen(&args[0].k.expr, None, false, false);
                format!("ax_row_get({}, {})", tv, a)
            }
            "row.getInt" => {
                let a = self.gen(&args[0].k.expr, None, false, false);
                format!("str_to_i64(ax_row_get({}, {}))", tv, a)
            }
            "row.getDecimal" => {
                let a = self.gen(&args[0].k.expr, None, false, false);
                format!(
                    "ax_dec_parse_or(ax_row_get({}, {}), ax_dec_from_i64(0))",
                    tv, a
                )
            }
            // "file.close" 成员形式已移除（F-6 收口）：统一走模块形式
            // file.close(&f) → ax_file_close_ref，成员形式无法置失效接收者。
            "file.read" => {
                let tyc = self.cg.ct(&self.ty_or_int(e.id));
                format!(
                    "({{ {tyc} r_; ax_str o_; if (ax_file_read_all({tv}, &o_) == 0) {{ r_.tag = 1; r_.u.ok = o_; }} else {{ r_.tag = 0; r_.u.err = ax_err_new(4, AX_S(\"read failed\")); }} r_; }})",
                    tyc = tyc,
                    tv = tv
                )
            }
            "file.readLine" => {
                let tyc = self.cg.ct(&self.ty_or_int(e.id));
                format!(
                    "({{ {tyc} r_; ax_str o_; if (ax_file_read_line({tv}, &o_) == 0) {{ r_.has = 1; r_.v = o_; }} else {{ r_.has = 0; r_.v = ax_str_empty(); }} r_; }})",
                    tyc = tyc,
                    tv = tv
                )
            }
            "file.write" | "file.writeLine" => {
                let tyc = self.cg.ct(&self.ty_or_int(e.id));
                let a = self.gen(&args[0].k.expr, Some(&t_string()), false, false);
                // string 实参若是堆临时（拼接/插值/调用返回），物化后写入、
                // 语句表达式内释放——否则每次写入漏一份缓冲
                let (a, free_line) = if self.str_temp_owned(&args[0].k.expr) {
                    let t = self.declare(&t_string(), &a);
                    let fl = format!(
                        "ax_borrow_check(ax_str_data({})); ax_str_free(&{}); ax_borrow_release((void*)ax_str_data({}));",
                        t, t, t
                    );
                    (t, fl)
                } else {
                    (a, String::new())
                };
                let call = if b == "file.write" {
                    format!("ax_file_write({}, {})", tv, a)
                } else {
                    format!("ax_file_write_line({}, {})", tv, a)
                };
                format!(
                    "({{ int64_t n_ = {call}; {free} {tyc} r_; if (n_ >= 0) {{ r_.tag = 1; r_.u.ok = n_; }} else {{ r_.tag = 0; r_.u.err = ax_err_new(4, AX_S(\"write failed\")); }} r_; }})",
                    call = call,
                    free = free_line,
                    tyc = tyc
                )
            }
            /* ---------------- sync 模块方法（对标 Go sync，P2） ----------------
             * recv 在 C 层为 ax_mutex/ax_rwmutex/ax_waitgroup/ax_once 指针，直接传入。
             * 通过 ax_std_* 标准库 C 接口调用（由 axc/stdlib/sync.ax 预转译生成）。 */
            "mutex.lock" => { self.emit(format!("ax_std_mutex_lock(&{});", tv)); "0".to_string() }
            "mutex.unlock" => { self.emit(format!("ax_std_mutex_unlock(&{});", tv)); "0".to_string() }
            "rwmutex.lock" => { self.emit(format!("ax_std_rwmutex_lock(&{});", tv)); "0".to_string() }
            "rwmutex.unlock" => { self.emit(format!("ax_std_rwmutex_unlock(&{});", tv)); "0".to_string() }
            "rwmutex.rlock" => { self.emit(format!("ax_std_rwmutex_rlock(&{});", tv)); "0".to_string() }
            "rwmutex.runlock" => { self.emit(format!("ax_std_rwmutex_runlock(&{});", tv)); "0".to_string() }
            "waitgroup.add" => format!("ax_std_waitgroup_add(&{}, {})", tv, self.gen(&args[0].k.expr, Some(&t_int()), false, false)),
            "waitgroup.done" => { self.emit(format!("ax_std_waitgroup_done(&{});", tv)); "0".to_string() }
            "waitgroup.wait" => { self.emit(format!("ax_std_waitgroup_wait(&{});", tv)); "0".to_string() }
            "once.do" => { self.emit(format!("ax_std_once_do(&{});", tv)); "0".to_string() }
            _ => "0".to_string(),
        }
    }

    fn module_call(&mut self, e: &'a ast::EPtr) -> String {
        let (recv, name, args): (&'a ast::EPtr, &'a String, &'a [ast::N<ast::Arg>]) = match &e.k
        {
            Expr::MethodCall { recv, name, args, targs: _ } => (recv, name, args),
            _ => unreachable!(),
        };
        // 先解析模块名，用于判断是否为 C 包装型内建模块
        let module = match &recv.k {
            Expr::Path { segs, .. } => segs.join("."),
            _ => String::new(),
        };
        // `std.time.xxx()` / `std.string.xxx()` 等标准库多段名，需去掉 "std." 前缀
        // 后再匹配 codegen 内建模块签名（key 为 ("time", ...)、("string", ...) 等）。
        // 若 recv 是嵌套 MethodCall（如 (std.time).parse()），module 为空，则从 sema slot 的 bname 获取。
        let module = if module.is_empty() {
            self.cg
                .slot(&e.id)
                .and_then(|sl| sl.bname.clone())
                .unwrap_or_default()
        } else {
            module.strip_prefix("std.").unwrap_or(&module).to_string()
        };

        // C 包装型内建模块（strconv/io/flag 等）：直接走内建 C 符号映射，
        // 不走 fn_name_idx（会把跨模块函数名错误地 mangled 为 {module_prefix}__{已 mangled 的函数名}，
        // 如 big__std_strconv__parseInt 而非 ax_parse_int_base）。
        const BUILTIN_C_MODULES: &[&str] = &[
            "mutex", "rwmutex", "waitgroup", "once",
            "fmt", "log", "io", "time", "string", "env",
            "os.exec", "os.user", "strconv", "filepath", "maps",
            "unique", "base64", "hex", "xml",
            "md5", "sha1", "sha256", "sync",
        ];
        let is_builtin_c_module = BUILTIN_C_MODULES.contains(&module.as_str());

        // 用户模块调用（文稿 9.2）：sema 已把符号解析为 func/ctor，
        // 这里按 slot 标记生成——顶层函数直接调用，类型走构造
        // C 包装型内建模块跳过此路径，避免 fn_name_idx 错误地 mangled 跨模块符号
        //（此类模块的函数优先由下方尾部 match 硬编码 C 符号映射生成；
        //  match 无条目且 sema 解析为具体 stdlib ax 函数时，由 `_` 兜底分支
        //  走 gen_stdlib_func_call 生成，见 P2-1 修复说明）
        if !is_builtin_c_module {
            let sl = self.cg.slot(&e.id).cloned().unwrap_or_default();
            if sl.ckind.as_deref() == Some("func") {
                if let Some(f) = sl.func {
                    return self.gen_stdlib_func_call(f, e, args);
                }
            }
            if sl.ckind.as_deref() == Some("ctor") {
                let ty = self.ty_or_int(e.id);
                let d: u32 = match &*ty {
                    TyS::Named(DefId::Id(d), _) => *d,
                    TyS::Enum(d) => *d,
                    _ => 0,
                };
                let td = self.cg.s.typedefs[d as usize].clone();
                if td.kind == "struct" {
                    return self.struct_literal(&ty, &td, args);
                }
                let params: Vec<(String, Ty, Option<BorrowKind>)> = match td.ctors.get(&td.name).copied().or_else(|| td.ctors.values().next().copied()) {
                    Some(c) => self.cg.s.funcs[c].params.clone(),
                    None => Vec::new(),
                };
                let nm = match td.ctors.get(&td.name).copied().or_else(|| td.ctors.values().next().copied()) {
                    Some(fid) => {
                        let fname = &self.cg.s.funcs[fid].name;
                        format!("{}__new_{}", self.cg.class_name(td.id, &td), fname)
                    }
                    None => format!("{}__new", self.cg.class_name(td.id, &td)),
                };
                let mut a: Vec<String> = Vec::new();
                for (i, x) in args.iter().enumerate() {
                    let v = match params.get(i) {
                        Some(p) => self.gen(&x.k.expr, Some(&p.1), false, false),
                        None => self.gen(&x.k.expr, None, false, false),
                    };
                    a.push(v);
                }
                return format!("{}({})", nm, a.join(", "));
            }
        }
        // fmt.printf 在 sema 已被解析并核对，这里直接展开成插值式拼接——
        // 要赶在下面的通用实参 gen 循环之前，避免格式串字面量被多生成一份未使用的临时串
        if module == "fmt" && name == "printf" {
            return self.fmt_printf(e);
        }
        // fmt.print / fmt.println：sema 走的是 print 同款（多实参、空格分隔）
        if module == "fmt" && (name == "print" || name == "println") {
            self.emit_print(args, name == "println");
            return "0".to_string();
        }
        // fmt.sprint：与 Print 同款实参拼串，但返回 ax_str 而非写 stdout
        if module == "fmt" && name == "sprint" {
            return self.fmt_sprint(args);
        }
        // fmt.sprintf：与 Printf 同款格式解析，但返回 ax_str 而非写 stdout
        if module == "fmt" && name == "sprintf" {
            return self.fmt_sprintf(e);
        }
        // fmt.fprintf：与 fmt_sprintf 同款格式解析，但将结果写入 ax_file*（Writer），返回写入字节数
        if module == "fmt" && name == "fprintf" {
            return self.fmt_fprintf(e);
        }
        // fmt.errorf：与 fmt_sprintf 同款格式解析，但返回 ax_err（error），对标 Go fmt.errorf / C 错误构造
        if module == "fmt" && name == "errorf" {
            return self.fmt_errorf(e);
        }
        // fmt.scanf：从 stdin 按格式读取，返回读取的项数，对标 Go fmt.scanf / C scanf
        if module == "fmt" && name == "scanf" {
            return self.fmt_scanf(e);
        }
        // log.Print / log.Fatal：对标 Go log.Print / log.Fatal，多实参，空格分隔，
        // Fatal 额外调用 os.Exit(1)。不加日期时间前缀（axlang 极简风格，用户可自行加前缀）。
        if module == "log" && (name == "print" || name == "fatal") {
            self.emit_print(args, false);
            if name == "fatal" {
                self.emit("ax_write_stdout(AX_S(\"\\n\"));".to_string());
                self.emit("ax_os_exit(1);".to_string());
            }
            return "0".to_string();
        }
        // log.printf：对标 Go log.printf，复用 fmt.printf 的格式化（编译期核对占位符）。
        if module == "log" && name == "printf" {
            return self.fmt_printf(e);
        }
        let mut a: Vec<String> = Vec::new();
        // 实参按模块签名声明的形参类型转换（map → object 要装箱，等等）——
        // 与用户函数调用走同一套 coerce 规则
        let ptypes = crate::sema::module_sig(&module, &name).map(|(ps, _)| ps);
        for (i, x) in args.iter().enumerate() {
            let pt = ptypes.as_ref().and_then(|ps| ps.get(i).cloned().flatten());
            let v = match pt {
                // ref 形参：实参需传地址。
                //   - 局部变量：取 &var
                //   - 本身是 ref 形参：直接传指针（var_c 取 base，不走 path() 的 *ptr）
                //   - 字面量/复杂表达式：先落临时变量，再取其地址
                Some((ty, borrow)) if borrow.is_some() => {
                    if let Some(v) = self.ref_arg_c(&x.k.expr, &ty) {
                        a.push(v);
                        continue;
                    }
                    if let Expr::Path { .. } = &x.k.expr.k {
                        if let Some(crate::sema::Res::Local(vi)) = self.res_of(x.k.expr.id) {
                            let b = vi.borrow();
                            let (base, _) = self.var_c(&x.k.expr);
                            if b.is_param && b.borrow.is_some() {
                                base
                            } else if !b.is_param {
                                format!("&{}", base)
                            } else {
                                let val = self.gen(&x.k.expr, Some(&ty), false, false);
                                let temp = self.declare(&ty, &val);
                                format!("&{}", temp)
                            }
                        } else if let Some(crate::sema::Res::Global(name)) = self.res_of(x.k.expr.id) {
                            // 模块级全局变量：直接取 C 层全局名地址（P1-3 修复）。
                            // 兜底路径会先拷贝结构体到临时，init/加锁/计数全部落在副本上。
                            format!("&{}__{}", self.cg.module_prefix, san(&name))
                        } else {
                            let val = self.gen(&x.k.expr, Some(&ty), false, false);
                            let temp = self.declare(&ty, &val);
                            format!("&{}", temp)
                        }
                    } else {
                        // AddrOf 已通过 unary 生成 &operand，避免重复取地址导致双重引用
                        if matches!(&x.k.expr.k, Expr::AddrOf { .. }) {
                            return self.gen(&x.k.expr, Some(&ty), false, false);
                        }
                        let val = self.gen(&x.k.expr, Some(&ty), false, false);
                        let temp = self.declare(&ty, &val);
                        format!("&{}", temp)
                    }
                }
                Some((ty, _)) => self.gen(&x.k.expr, Some(&ty), false, false),
                None => self.gen(&x.k.expr, None, false, false),
            };
            // 由值传入的 string 堆临时（如 os.tempDir() 结果）：物化为局部变量，
            // 调用后在块退出时 ax_str_free。形参 ParamGuard 不释放初值（p.p == init），
            // 否则会泄漏。视图/变量/字面量不物化（str_temp_owned 为 false）。
            let arg_ty = self.ty_opt(x.k.expr.id);
            let should_hoist = matches!(&arg_ty, Some(ty) if matches!(&**ty, TyS::Str))
                && self.str_temp_owned(&x.k.expr);
            if should_hoist {
                let t = self.declare(&t_string(), &v);
                // defer 调用展开时 self.defers 可能已 pop 当前帧；此时 StrFree
                // 无法注册，接受轻微泄漏（defer 执行于函数返回前，OS 会回收栈）。
                if let Some(last) = self.defers.last_mut() {
                    last.push(DeferAction::StrFree(t.clone()));
                }
                a.push(t);
            } else {
                a.push(v);
            }
        }
        match (module.as_str(), name.as_str()) {
            // 返回值走 axrt 的 out 参数形态：read_line 给 string?（EOF → has=0），
            // read_file 给 result<string>（失败 → fail）。原先按单值/无参生成，
            // 与 axrt.h 的签名不符，C 编译直接失败（此前没有用例覆盖）
            ("io", "readLine") => {
                let tyc = self.cg.ct(&self.ty_or_int(e.id));
                format!(
                    "({{ {tyc} r_; ax_str o_; if (ax_read_line(&o_) == 0) {{ r_.has = 1; r_.v = o_; }} else {{ r_.has = 0; r_.v = ax_str_empty(); }} r_; }})",
                    tyc = tyc
                )
            }
            ("io", "readFile") => {
                let tyc = self.cg.ct(&self.ty_or_int(e.id));
                format!(
                    "({{ {tyc} r_; ax_str o_; if (ax_read_file({p}, &o_) == 0) {{ r_.tag = 1; r_.u.ok = o_; }} else {{ r_.tag = 0; r_.u.err = ax_err_new(4, AX_S(\"read failed\")); }} r_; }})",
                    tyc = tyc,
                    p = a[0]
                )
            }
            ("io", "write") => {
                // string 实参若是堆临时，已在上方参数预处理中 hoist 成临时变量
                // 并注册 scope-exit ax_str_free，此处直接输出即可，避免重复
                // hoist 导致的浅拷贝双重释放（如 io.writeLine(strconv.itoa(...))）。
                self.emit(format!("ax_write_stdout({});", a[0]));
                "0".to_string()
            }
            ("io", "writeLine") => {
                // string 实参若是堆临时，已在上方参数预处理中 hoist 成临时变量
                // 并注册 scope-exit ax_str_free，此处直接输出即可，避免重复
                // hoist 导致的浅拷贝双重释放（如 io.writeLine(strconv.itoa(...))）。
                self.emit(format!("ax_write_stdout({});", a[0]));
                self.emit("ax_write_stdout(AX_S(\"\\n\"));".to_string());
                "0".to_string()
            }
            ("math", "equals") => {
                format!("(fabs(({}) - ({})) <= ({}))", a[0], a[1], a[2])
            }
            ("math", "compare") => format!(
                "((({0}) < ({1})) ? -1 : ((({0}) > ({1})) ? 1 : 0))",
                a[0], a[1]
            ),
            ("math", "abs") => format!("(fabs({}))", a[0]),
            ("math", "max") => format!("(fmax({}, {}))", a[0], a[1]),
            ("math", "min") => format!("(fmin({}, {}))", a[0], a[1]),
            ("math", "sqrt") => format!("(sqrt({}))", a[0]),
            ("math", "pow") => format!("(pow({}, {}))", a[0], a[1]),
            ("math", "exp") => format!("(exp({}))", a[0]),
            ("math", "log") => format!("(log({}))", a[0]),
            ("math", "sin") => format!("(sin({}))", a[0]),
            ("math", "cos") => format!("(cos({}))", a[0]),
            ("math", "tan") => format!("(tan({}))", a[0]),
            ("math", "ceil") => format!("(ceil({}))", a[0]),
            ("math", "floor") => format!("(floor({}))", a[0]),
            ("math", "round") => format!("(round({}))", a[0]),
            ("math", "sign") => format!("ax_math_sign({})", a[0]),
            ("math", "mod") => format!("ax_math_mod({}, {})", a[0], a[1]),
            ("math", "exp2") => format!("(exp2({}))", a[0]),
            ("math", "log2") => format!("(log2({}))", a[0]),
            ("math", "log10") => format!("(log10({}))", a[0]),
            ("math", "log1p") => format!("(log1p({}))", a[0]),
            ("math", "isNaN") => format!("ax_math_isnan({})", a[0]),
            ("math", "isInf") => format!("ax_math_isinf({}, {})", a[0], a[1]),
            ("math", "sinh") => format!("(sinh({}))", a[0]),
            ("math", "cosh") => format!("(cosh({}))", a[0]),
            ("math", "tanh") => format!("(tanh({}))", a[0]),
            ("math", "asin") => format!("(asin({}))", a[0]),
            ("math", "acos") => format!("(acos({}))", a[0]),
            ("math", "atan") => format!("(atan({}))", a[0]),
            ("math", "atan2") => format!("(atan2({}, {}))", a[0], a[1]),
            ("math", "hypot") => format!("(hypot({}, {}))", a[0], a[1]),
            ("math", "cbrt") => format!("(cbrt({}))", a[0]),
            ("math", "trunc") => format!("(trunc({}))", a[0]),
            ("db", "query") => {
                let arg = if a.len() > 1 {
                    a[1].clone()
                } else {
                    "AX_S(\"\")".to_string()
                };
                format!("ax_db_query_result({}, {})", a[0], arg)
            }
            ("json", "parse") => format!("ax_json_parse_result({})", a[0]),
            ("json", "stringify") => format!("ax_json_stringify({})", a[0]),
            ("json", "marshalIndent") => format!("ax_json_marshal_indent({}, {}, {})", a[0], a[1], a[2]),
            ("json", "valid") => format!("ax_json_valid({})", a[0]),
            /* file 模块（单段名，向后兼容；std.file 现已改为 axc/std/file.ax） */
            ("file", "open") => format!("ax_file_open_result({}, 0)", a[0]),
            ("file", "create") => format!("ax_file_open_result({}, 1)", a[0]),
            ("file", "append") => format!("ax_file_open_result({}, 2)", a[0]),
            ("file", "remove") => format!("ax_file_remove({})", a[0]),
            ("file", "rename") => format!("ax_file_rename({}, {})", a[0], a[1]),
            ("file", "exists") => format!("ax_file_exists({})", a[0]),
            ("file", "mkdir") => format!("ax_dir_create({})", a[0]),
            ("file", "isDir") => format!("ax_file_is_dir({})", a[0]),
            ("file", "isFile") => format!("ax_file_is_file({})", a[0]),
            ("file", "size") => format!("ax_file_size({})", a[0]),
            ("file", "modTime") => format!("ax_file_modtime({})", a[0]),
            ("file", "readAll") => {
                let tyc = self.cg.ct(&self.ty_or_int(e.id));
                format!(
                    "({{ {tyc} r_; ax_str o_; if (ax_read_file({p}, &o_) == 0) {{ r_.tag = 1; r_.u.ok = o_; }} else {{ r_.tag = 0; r_.u.err = ax_err_new(4, AX_S(\"read failed\")); }} r_; }})",
                    tyc = tyc,
                    p = a[0]
                )
            }
            ("file", "writeAll") => format!("ax_file_write_all({}, {})", a[0], a[1]),
            ("file", "chmod") => format!("ax_file_chmod({}, {})", a[0], a[1]),
            ("file", "chtimes") => format!("ax_file_chtimes({}, {}, {})", a[0], a[1], a[2]),
            ("file", "tempFile") => format!("ax_file_tempfile({}, {})", a[0], a[1]),
            ("time", "nowMs") => "ax_now_ms()".to_string(),
            ("time", "now") => "ax_now_ms()".to_string(),
            ("time", "fromUnixMs") => a[0].clone(),
            ("time", "sleep") => {
                self.emit(format!("ax_time_sleep({});", a[0]));
                "0".to_string()
            }
            ("time", "unix") => format!("ax_time_from_unix({}, {})", a[0], a[1]),
            ("time", "unixMilli") => format!("ax_time_from_unix_ms({})", a[0]),
            ("time", "unixMicro") => format!("ax_time_from_unix_us({})", a[0]),
            ("time", "unixNano") => format!("ax_time_from_unix_ns({})", a[0]),
            ("time", "since") => format!("ax_time_since({})", a[0]),
            ("time", "date") => format!("ax_time_date({}, {}, {}, {}, {}, {}, {})",
                                        a[0], a[1], a[2], a[3], a[4], a[5], a[6]),
            ("time", "until") => format!("ax_time_until({})", a[0]),
            ("time", "parse") => format!("ax_time_parse_result({}, {})", a[0], a[1]),
            /* ---------------- os 模块 ---------------- */
            ("os", "getenv") => format!("ax_os_getenv({})", a[0]),
            ("os", "exit") => {
                self.emit(format!("ax_os_exit({});", a[0]));
                "0".to_string()
            }
            ("os", "args") => "ax_os_args()".to_string(),
            ("os", "getwd") => "ax_os_getwd()".to_string(),
            ("os", "chdir") => format!("ax_os_chdir({})", a[0]),
            ("os", "getpid") => "ax_os_getpid()".to_string(),
            ("os", "getppid") => "ax_os_getppid()".to_string(),
            ("os", "hostname") => "ax_os_hostname()".to_string(),
            ("os", "environ") => "ax_os_environ()".to_string(),
            ("os", "setenv") => format!("ax_os_setenv({}, {})", a[0], a[1]),
            ("os", "unsetenv") => format!("ax_os_unsetenv({})", a[0]),
            ("os", "userHomeDir") => "ax_os_user_home_dir()".to_string(),
            /* atomic 模块（单段名，向后兼容；std.atomic 现已改为 axc/std/atomic.ax） */
            ("atomic", "addInt") => format!("ax_std_atomic_add_int(&{}, {})", a[0], a[1]),
            ("atomic", "loadInt") => format!("ax_std_atomic_load_int(&{})", a[0]),
            ("atomic", "storeInt") => {
                self.emit(format!("ax_std_atomic_store_int(&{}, {});", a[0], a[1]));
                "0".to_string()
            }
            ("atomic", "compareAndSwapInt") => {
                format!("ax_std_atomic_compare_and_swap_int(&{}, {}, {})", a[0], a[1], a[2])
            }
            /* atomic 内存序扩展（A6）：ord 系列末参为 C11 memory_order 枚举值 */
            ("atomic", "addIntOrd") => {
                format!("ax_std_atomic_add_ord_int(&{}, {}, {})", a[0], a[1], a[2])
            }
            ("atomic", "loadIntOrd") => {
                format!("ax_std_atomic_load_ord_int(&{}, {})", a[0], a[1])
            }
            ("atomic", "storeIntOrd") => {
                self.emit(format!("ax_std_atomic_store_ord_int(&{}, {}, {});", a[0], a[1], a[2]));
                "0".to_string()
            }
            ("atomic", "compareAndSwapIntOrd") => {
                format!("ax_std_atomic_compare_and_swap_ord_int(&{}, {}, {}, {})", a[0], a[1], a[2], a[3])
            }
            /* ---------------- sort 模块 ---------------- */
            ("sort", "ints") => {
                let arr = if a[0].starts_with('&') {
                    a[0].trim_start_matches('&').to_string()
                } else {
                    self.declare(&t_array(t_int(), None), &a[0])
                };
                format!("ax_sort_int((int64_t*){}.data, {}.len)", arr, arr)
            }
            ("sort", "strings") => {
                let arr = if a[0].starts_with('&') {
                    a[0].trim_start_matches('&').to_string()
                } else {
                    self.declare(&t_array(t_string(), None), &a[0])
                };
                format!("ax_sort_str((ax_str*){}.data, {}.len)", arr, arr)
            }
            ("sort", "float64s") => {
                let arr = if a[0].starts_with('&') {
                    a[0].trim_start_matches('&').to_string()
                } else {
                    self.declare(&t_array(t_float(), None), &a[0])
                };
                format!("ax_sort_float((double*){}.data, {}.len)", arr, arr)
            }
            ("sort", "intsAreSorted") => {
                let arr = if a[0].starts_with('&') {
                    a[0].trim_start_matches('&').to_string()
                } else {
                    self.declare(&t_array(t_int(), None), &a[0])
                };
                format!("ax_sort_ints_are_sorted((int64_t*){}.data, {}.len)", arr, arr)
            }
            ("sort", "stringsAreSorted") => {
                let arr = if a[0].starts_with('&') {
                    a[0].trim_start_matches('&').to_string()
                } else {
                    self.declare(&t_array(t_string(), None), &a[0])
                };
                format!("ax_sort_strings_are_sorted((ax_str*){}.data, {}.len)", arr, arr)
            }
            ("sort", "searchInts") => {
                let arr = if a[0].starts_with('&') {
                    a[0].trim_start_matches('&').to_string()
                } else {
                    self.declare(&t_array(t_int(), None), &a[0])
                };
                format!("ax_sort_search_ints((int64_t*){}.data, {}.len, {})", arr, arr, a[1])
            }
            ("sort", "searchStrings") => {
                let arr = if a[0].starts_with('&') {
                    a[0].trim_start_matches('&').to_string()
                } else {
                    self.declare(&t_array(t_string(), None), &a[0])
                };
                format!("ax_sort_search_strings((ax_str*){}.data, {}.len, {})", arr, arr, a[1])
            }
            /* sort.slice / sort.slice_stable：按自定义比较函数对任意类型数组排序。
               底层复用 qsort + 文件级比较函数适配器（与 arr.sort(cmp) 相同）。 */
            ("sort", "slice") | ("sort", "sliceStable") => {
                let arr_ty = self.ty_or_int(args[0].k.expr.id);
                let et = match &*arr_ty {
                    TyS::Array(et, _) => et.clone(),
                    _ => t_object(),
                };
                let etc = self.cg.ct(&et);
                let tv = self.declare(&arr_ty, &a[0]);
                let uid = self.tmpn();
                let ctx = format!("axsort_ctx_{}", uid);
                let cmpfn = format!("axsort_cmp_{}", uid);
                let fnty_ty = t_fn(vec![et.clone(), et.clone()], t_int());
                self.cg.need(&fnty_ty);
                let fnty = format!("axfn_{}", self.cg.cn(&fnty_ty));
                self.cg
                    .fn_decls
                    .push(format!("static int {}(const void*, const void*);", cmpfn));
                self.cg
                    .fn_decls
                    .push(format!("static {} {};", fnty, ctx));
                self.cg.extra_fns.push(format!(
                    "static int {cmpfn}(const void* a_, const void* b_) {{\n  {etc} va_; {etc} vb_;\n  memcpy(&va_, a_, sizeof({etc}));\n  memcpy(&vb_, b_, sizeof({etc}));\n  return (int){ctx}(va_, vb_);\n}}",
                    cmpfn = cmpfn,
                    ctx = ctx,
                    etc = etc
                ));
                self.emit(format!("{ctx} = {cmp};", ctx = ctx, cmp = a[1]));
                self.emit(format!(
                    "qsort({0}.data, (size_t){0}.len, (size_t)sizeof({1}), {2});",
                    tv, etc, cmpfn
                ));
                "0".to_string()
            }
            ("reflect", "typeOf") => {
                // 编译期常量：直接生成字符串字面量，实参根本不出现在生成代码里
                let name = self
                    .cg
                    .slot(&e.id)
                    .and_then(|s| s.bname.clone())
                    .unwrap_or_default();
                format!("AX_S({})", cstr(&name))
            }
            ("reflect", "numField") => {
                // 编译期常量：直接生成整数字面量
                let n = self
                    .cg
                    .slot(&e.id)
                    .and_then(|s| s.const_value.clone())
                    .and_then(|cv| match cv {
                        ConstVal::Int(n) => Some(n),
                        _ => None,
                    })
                    .unwrap_or(0);
                format!("{}", n)
            }
            ("errors", "new") => format!("ax_err_new(1, {})", a[0]),
            // errors.Is(err, target) -> bool：对标 Go errors.Is，比较 code 和 msg 是否相等
            ("errors", "is") => format!("ax_err_is({}, {})", a[0], a[1]),
            // errors.As(err, target) -> bool：对标 Go errors.As，将 err 复制到 target（target 必须是 error 左值）
            ("errors", "as") => {
                // target 必须是 error 左值。若它是 `ref error` 参数（VarInfo.borrow
                // 非空，C 侧已是 ax_err*）或调用方显式写了 `&x`，直接传指针，
                // 否则会生成 ax_err** 造成 incompatible pointer type。
                let already_ptr = match &args[1].k.expr.k {
                    ast::Expr::Path { .. } => self
                        .cg
                        .slot(&args[1].k.expr.id)
                        .and_then(|s| match &s.res {
                            Some(crate::sema::Res::Local(vi)) => Some(vi.borrow().borrow.is_some()),
                            _ => None,
                        })
                        .unwrap_or(false),
                    ast::Expr::AddrOf { .. } => true,
                    _ => false,
                };
                let tgt = if already_ptr {
                    a[1].clone()
                } else if Self::is_lvalue(&args[1].k.expr) {
                    format!("&{}", a[1])
                } else {
                    let tmp = self.declare(&t_error(), &a[1]);
                    format!("&{}", tmp)
                };
                format!("ax_err_as({}, {})", a[0], tgt)
            }
            /* ---------------- env 模块（对标 Go os 环境变量增值功能） ---------------- */
            // 注意：C 层实现在 axc/rtc/env/axrt_env.c，函数名是 ax_env_*（无 std_）。
            // 历史上映射写成 ax_std_env_*（ax 层包装的 mangle 前缀），而 ax 层包装
            // 又被本映射拦截不生成，导致链接期 undefined reference。
            ("env", "expand") => format!("ax_env_expand({})", a[0]),
            ("env", "clearenv") => {
                self.emit("ax_env_clearenv();".to_string());
                "0".to_string()
            }
            ("env", "exists") => format!("ax_env_exists({})", a[0]),
            ("env", "all") => "ax_env_all()".to_string(),
            /* ---------------- os.exec 模块（对标 Go os/exec） ---------------- */
            ("os.exec", "command") => format!("ax_os_exec_command({}, {})", a[0], a[1]),
            ("os.exec", "run") => { self.emit(format!("ax_os_exec_run({});", a[0])); "0".to_string() }
            ("os.exec", "output") => format!("ax_os_exec_output({})", a[0]),
            /* ---------------- os.user 模块（对标 Go os/user，用户信息查询） ---------------- */
            ("os.user", "current") => "ax_os_user_current()".to_string(),
            ("os.user", "lookup") => format!("ax_os_user_lookup({})", a[0]),
            /* ---------------- strconv 模块 ---------------- */
            ("strconv", "atoi") => {
                format!("({{ int64_t v_; ax_parse_i64({}, &v_) ? v_ : 0; }})", a[0])
            }
            ("strconv", "itoa") => format!("ax_str_of_int({})", a[0]),
            ("strconv", "parseFloat") => {
                format!("({{ double v_; ax_parse_f64({}, &v_) ? v_ : 0.0; }})", a[0])
            }
            ("strconv", "formatFloat") => format!("ax_str_of_f64({})", a[0]),
            ("strconv", "parseInt") => format!("ax_parse_int_base({}, {})", a[0], a[1]),
            ("strconv", "formatInt") => format!("ax_str_of_int_base({}, {})", a[0], a[1]),
            ("strconv", "parseBool") => format!("ax_parse_bool({})", a[0]),
            ("strconv", "formatBool") => format!("ax_str_of_bool({})", a[0]),
            ("strconv", "parseUint") => format!("ax_parse_uint_base({}, {})", a[0], a[1]),
            ("strconv", "formatUint") => format!("ax_str_of_uint_base({}, {})", a[0], a[1]),
            ("strconv", "canBackquote") => format!("ax_str_can_backquote({})", a[0]),
            ("strconv", "quote") => format!("ax_str_quote({})", a[0]),
            ("strconv", "unquote") => format!("ax_str_unquote({})", a[0]),
            /* string 模块（单段名，向后兼容；std.string 现已改为 axc/std/string.ax） */
            ("string", "compare") => format!("ax_str_cmp({}, {})", a[0], a[1]),
            ("string", "fields") => format!("ax_str_fields({})", a[0]),
            ("string", "toUpperRune") => format!("ax_str_to_upper_rune({})", a[0]),
            ("string", "toLowerRune") => format!("ax_str_to_lower_rune({})", a[0]),
            /* P1 freestanding 字符串：len() 返回字节长度，at() 返回索引处字节值（越界 -1） */
            ("string", "len") => format!("ax_str_byte_len({})", a[0]),
            ("string", "at") => format!("ax_str_byte_at({}, {})", a[0], a[1]),
            /* ---------------- filepath 模块 ---------------- */
            ("filepath", "join") => {
                let arr = &a[0];
                format!(
                    "ax_filepath_join({arr})",
                    arr = arr
                )
            }
            ("filepath", "dir") => format!("ax_filepath_dir({})", a[0]),
            ("filepath", "base") => format!("ax_filepath_base({})", a[0]),
            ("filepath", "ext") => format!("ax_filepath_ext({})", a[0]),
            ("filepath", "split") => format!("ax_filepath_split({})", a[0]),
            ("filepath", "clean") => format!("ax_filepath_clean({})", a[0]),
            ("filepath", "abs") => format!("ax_filepath_abs({})", a[0]),
            ("filepath", "isAbs") => format!("ax_filepath_is_abs({})", a[0]),
            ("filepath", "evalSymlinks") => format!("ax_filepath_eval_symlinks({})", a[0]),
            ("filepath", "glob") => format!("ax_filepath_glob({})", a[0]),
            ("filepath", "walk") => format!("ax_filepath_walk({})", a[0]),
            /* ---------------- maps 模块（对标 Go maps，K/V 由实参 Map 类型推导） ---------------- */
            // maps.Keys(m) -> K[]：返回键数组（按插入顺序）
            ("maps", "keys") => {
                let map_ty = self.ty_or_int(args[0].k.expr.id);
                let tv = self.declare(&map_ty, &a[0]);
                let n = self.tmpn();
                self.emit(format!("ax_arr {} = ax_map_keys(&{});", n, tv));
                n
            }
            // maps.Values(m) -> V[]：返回值数组（按插入顺序）
            ("maps", "values") => {
                let map_ty = self.ty_or_int(args[0].k.expr.id);
                let _vt = match &*map_ty {
                    TyS::Map(_, v) => v.clone(),
                    _ => t_string(),
                };
                let tv = self.declare(&map_ty, &a[0]);
                let n = self.tmpn();
                self.emit(format!("ax_arr {} = ax_map_values(&{});", n, tv));
                n
            }
            // maps.Clone(m) -> Map：返回独立副本
            ("maps", "clone") => {
                let map_ty = self.ty_or_int(args[0].k.expr.id);
                let tv = self.declare(&map_ty, &a[0]);
                let n = self.tmpn();
                self.emit(format!("ax_map {} = ax_map_clone(&{});", n, tv));
                n
            }
            // maps.Copy(dst, src) -> void：将 src 复制到 dst（dst 必须是左值才会生效）
            ("maps", "copy") => {
                let dst_ty = self.ty_or_int(args[0].k.expr.id);
                let src_ty = self.ty_or_int(args[1].k.expr.id);
                let dstv = if Self::is_lvalue(&args[0].k.expr) {
                    a[0].clone()
                } else {
                    self.declare(&dst_ty, &a[0])
                };
                let srcv = self.declare(&src_ty, &a[1]);
                self.emit(format!("ax_map_copy_into(&{}, &{});", dstv, srcv));
                "0".to_string()
            }
            // maps.Delete(m, key: K) -> void：从 m 中删除 key（m 必须是左值才会生效）
            ("maps", "delete") => {
                let map_ty = self.ty_or_int(args[0].k.expr.id);
                let kt = match &*map_ty {
                    TyS::Map(k, _) => k.clone(),
                    _ => t_int(),
                };
                let tv = if Self::is_lvalue(&args[0].k.expr) {
                    a[0].clone()
                } else {
                    self.declare(&map_ty, &a[0])
                };
                let kv = self.declare(&kt, &a[1]);
                self.emit(format!("ax_map_remove(&{}, &{});", tv, kv));
                "0".to_string()
            }
            // maps.DeleteFunc(m, f: func(K) bool) -> void：
            // 删除所有使 f(key) 为 true 的键值对。K 由第一个实参推导。
            ("maps", "deleteFunc") => {
                let map_ty = self.ty_or_int(args[0].k.expr.id);
                let kt = match &*map_ty {
                    TyS::Map(k, _) => k.clone(),
                    _ => t_int(),
                };
                let etc = self.cg.ct(&kt);
                let tv = if Self::is_lvalue(&args[0].k.expr) {
                    a[0].clone()
                } else {
                    self.declare(&map_ty, &a[0])
                };
                let uid = self.tmpn();
                let ctx = format!("axmap_delete_ctx_{}", uid);
                let cb = format!("axmap_delete_cb_{}", uid);
                let fnty = t_fn(vec![kt.clone()], t_bool());
                self.cg.need(&fnty);
                let fnty_name = format!("axfn_{}", self.cg.cn(&fnty));
                self.cg
                    .fn_decls
                    .push(format!("static int {}(const void*, void*);", cb));
                self.cg
                    .fn_decls
                    .push(format!("static {} {};", fnty_name, ctx));
                self.cg.extra_fns.push(format!(
                    "static int {cb}(const void* k_, void* ctx_) {{\n  {etc} k;\n  memcpy(&k, k_, sizeof({etc}));\n  return (int){ctx}(k);\n}}",
                    cb = cb, etc = etc, ctx = ctx
                ));
                self.emit(format!("{ctx} = {f};", ctx = ctx, f = a[1]));
                self.emit(format!(
                    "ax_map_delete_func(&{}, {}, NULL);",
                    tv, cb
                ));
                "0".to_string()
            }
            // maps.Equal(m1, m2) -> bool：判断两个 map 是否相等
            ("maps", "equal") => {
                let map1_ty = self.ty_or_int(args[0].k.expr.id);
                let map2_ty = self.ty_or_int(args[1].k.expr.id);
                let tv1 = if Self::is_lvalue(&args[0].k.expr) {
                    a[0].clone()
                } else {
                    self.declare(&map1_ty, &a[0])
                };
                let tv2 = if Self::is_lvalue(&args[1].k.expr) {
                    a[1].clone()
                } else {
                    self.declare(&map2_ty, &a[1])
                };
                format!("ax_map_equal(&{}, &{})", tv1, tv2)
            }
            /* ---------------- unique 模块（对标 Go unique，Handle[T] 装箱/解箱） ---------------- */
            // unique.Make(v: T) -> Handle[T]：将值装箱为 ax_box*，句柄即 box 指针（void*）
            ("unique", "make") => {
                let v_ty = self.ty_or_int(args[0].k.expr.id);
                let tv = self.declare(&v_ty, &a[0]);
                let tag = tag_of(&v_ty);
                let vtc = self.cg.ct(&v_ty);
                format!("ax_box_new({}u, &{}, (int64_t)sizeof({}))", tag, tv, vtc)
            }
            // unique.Value(h: Handle[T]) -> T：从句柄（ax_box*）解出原值
            ("unique", "value") => {
                let h_ty = self.ty_or_int(args[0].k.expr.id);
                let inner_ty = match &*h_ty {
                    TyS::Named(DefId::Name("Handle"), args) if args.len() == 1 => args[0].clone(),
                    _ => t_int(),
                };
                let tv = self.declare(&t_object(), &a[0]);
                let pa = self.pos_args(&e.tok);
                match &*inner_ty {
                    TyS::Int(..) => format!("ax_unbox_int({}, {})", tv, pa),
                    TyS::Float => format!("ax_unbox_f64({}, {})", tv, pa),
                    TyS::Decimal => format!("ax_unbox_dec({}, {})", tv, pa),
                    TyS::Str => format!("ax_unbox_str({}, {})", tv, pa),
                    TyS::Bool => format!("ax_unbox_bool({}, {})", tv, pa),
                    _ => {
                        let tag = tag_of(&inner_ty);
                        let innerc = self.cg.ct(&inner_ty);
                        format!("({})ax_unbox_ref({}, {}u, {})", innerc, tv, tag, pa)
                    }
                }
            }
            /* ---------------- slices 模块（对标 Go slices，ax_arr 形式） ---------------- */
            ("slices", "containsInt") => format!("ax_std_slice_contains_int({}, {})", a[0], a[1]),
            ("slices", "containsString") => format!("ax_std_slice_contains_string({}, {})", a[0], a[1]),
            ("slices", "indexInt") => format!("ax_std_slice_index_int({}, {})", a[0], a[1]),
            ("slices", "indexString") => format!("ax_std_slice_index_string({}, {})", a[0], a[1]),
            ("slices", "reverse") => {
                self.emit(format!("ax_std_slice_reverse_int(&{});", a[0]));
                "0".to_string()
            }
            ("slices", "reverseStr") => {
                self.emit(format!("ax_std_slice_reverse_str(&{});", a[0]));
                "0".to_string()
            }
            ("slices", "cloneInt") => format!("ax_std_slice_clone_int({})", a[0]),
            ("slices", "cloneStr") => format!("ax_std_slice_clone_str({})", a[0]),
            ("slices", "fillInt") => {
                self.emit(format!("ax_std_slice_fill_int(&{}, {});", a[0], a[1]));
                "0".to_string()
            }
            ("slices", "fillStr") => {
                self.emit(format!("ax_std_slice_fill_str(&{}, {});", a[0], a[1]));
                "0".to_string()
            }
            ("slices", "insertInt") => {
                self.emit(format!("ax_std_slice_insert_int(&{}, {}, {});", a[0], a[1], a[2]));
                "0".to_string()
            }
            ("slices", "insertStr") => {
                self.emit(format!("ax_std_slice_insert_str(&{}, {}, {});", a[0], a[1], a[2]));
                "0".to_string()
            }
            ("slices", "deleteRangeInt") => {
                self.emit(format!("ax_std_slice_delete_range_int(&{}, {}, {});", a[0], a[1], a[2]));
                "0".to_string()
            }
            ("slices", "deleteRangeStr") => {
                self.emit(format!("ax_std_slice_delete_range_str(&{}, {}, {});", a[0], a[1], a[2]));
                "0".to_string()
            }
            ("slices", "minInt") => format!("ax_std_slice_min_int({})", a[0]),
            ("slices", "maxInt") => format!("ax_std_slice_max_int({})", a[0]),
            ("slices", "sumInt") => format!("ax_std_slice_sum_int({})", a[0]),
            ("slices", "minFloat") => format!("ax_std_slice_min_float({})", a[0]),
            ("slices", "maxFloat") => format!("ax_std_slice_max_float({})", a[0]),
            ("slices", "sumFloat") => format!("ax_std_slice_sum_float({})", a[0]),
            /* ---------------- base64 模块（对标 Go encoding/base64） ---------------- */
            ("base64", "encode") => format!("ax_base64_encode({})", a[0]),
            ("base64", "decode") => format!("ax_base64_decode({})", a[0]),
            /* ---------------- hex 模块（对标 Go encoding/hex） ---------------- */
            ("hex", "encode") => format!("ax_hex_encode({})", a[0]),
            ("hex", "decode") => format!("ax_hex_decode({})", a[0]),
            /* ---------------- encoding/xml 模块（对标 Go encoding/xml） ---------------- */
            ("xml", "marshal") => format!("ax_std_encoding_xml_marshal({})", a[0]),
            ("xml", "unmarshal") => format!("ax_std_encoding_xml_unmarshal({}, {})", a[0], a[1]),
            /* ---------------- crypto/md5 模块（对标 Go crypto/md5） ---------------- */
            ("md5", "sum") => format!("ax_md5_sum({})", a[0]),
            /* ---------------- crypto/sha1 模块（对标 Go crypto/sha1） ---------------- */
            ("sha1", "sum") => format!("ax_sha1_sum({})", a[0]),
            /* ---------------- crypto/sha256 模块（对标 Go crypto/sha256） ---------------- */
            ("sha256", "sum") => format!("ax_sha256_sum({})", a[0]),
            /* ---------------- sync 模块（对标 Go sync） ---------------- */
            // 所有 sync 函数返回 void，以 self.emit 作为语句生成，表达式值返回 "0"。
            // 第一个实参均为 ref 句柄，已在上面的实参循环中生成 &x 取地址。
            ("sync", "mutexLock") => { self.emit(format!("ax_mutex_lock({});", a[0])); "0".to_string() }
            ("sync", "mutexUnlock") => { self.emit(format!("ax_mutex_unlock({});", a[0])); "0".to_string() }
            ("sync", "rwmutexLock") => { self.emit(format!("ax_rwmutex_lock({});", a[0])); "0".to_string() }
            ("sync", "rwmutexUnlock") => { self.emit(format!("ax_rwmutex_unlock({});", a[0])); "0".to_string() }
            ("sync", "rwmutexRLock") => { self.emit(format!("ax_rwmutex_rlock({});", a[0])); "0".to_string() }
            ("sync", "rwmutexRunlock") => { self.emit(format!("ax_rwmutex_runlock({});", a[0])); "0".to_string() }
            ("sync", "waitgroupAdd") => { self.emit(format!("ax_waitgroup_add({}, {})", a[0], a[1])); "0".to_string() }
            ("sync", "waitgroupDone") => { self.emit(format!("ax_waitgroup_done({});", a[0])); "0".to_string() }
            ("sync", "waitgroupWait") => { self.emit(format!("ax_waitgroup_wait({});", a[0])); "0".to_string() }
            ("sync", "onceDo") => { self.emit(format!("ax_once_do({});", a[0])); "0".to_string() }
            _ => {
                // P2-1 修复：尾部 match 无硬编码条目、且 sema 解析为具体 stdlib ax 函数
                //（module_exports 注册，如两段式 `sync.channelSend(...)`）时走 func 生成——
                // 否则调用会被静默丢弃（三段式 std.sync.xxx 走 Call/Res::Func 路径不受影响）。
                // 有条目的函数（如 xml.marshal → ax_std_encoding_xml_marshal）保持硬编码映射优先，
                // ax 层 stub 包装不抢占（encoding_xml 回归依赖此语义）。
                let sl = self.cg.slot(&e.id).cloned().unwrap_or_default();
                if sl.ckind.as_deref() == Some("func") {
                    if let Some(f) = sl.func {
                        return self.gen_stdlib_func_call(f, e, args);
                    }
                }
                "0".to_string()
            }
        }
    }

    /// `print` / `println` / `fmt.print` / `fmt.println` 的公共生成（0.0.27 起支持多实参）：
    /// 统一走字符串缓冲，实参之间以一个空格分隔；可插值的实参（sema 标在实参节点上的
    /// interp_arg）按 `"{x}"` 拼串，string 实参直接 push。0 个实参时输出空串（`println()` 打印空行）。
    fn emit_print(&mut self, args: &'a [ast::N<ast::Arg>], newline: bool) {
        let sb = self.tmpn();
        self.emit(format!("ax_sb {}; ax_sb_init(&{});", sb, sb));
        for (i, arg) in args.iter().enumerate() {
            if i > 0 {
                self.emit(format!("ax_sb_push(&{}, AX_S(\" \"));", sb));
            }
            let interp = self
                .cg
                .slot(&arg.k.expr.id)
                .map(|s| s.interp_arg)
                .unwrap_or(false);
            if interp {
                let aty = self.ty_or_int(arg.k.expr.id);
                let av = self.gen(&arg.k.expr, None, false, false);
                self.push_interp(&sb, &av, &aty, None, &arg.k.expr);
            } else {
                let aty = self.ty_or_int(arg.k.expr.id);
                let av = self.gen(&arg.k.expr, None, false, false);
                self.push_one_to_sb(&sb, &av, &aty, Some(&arg.k.expr));
            }
        }
        let t = self.tmpn();
        self.emit(format!("ax_str {} = ax_sb_finish(&{});", t, sb));
        self.emit(format!("ax_write_stdout({});", t));
        if newline {
            self.emit("ax_write_stdout(AX_S(\"\\n\"));".to_string());
        }
        // 拼好的整串写出去后即无用：ax_sb_finish 返回的是堆副本，不释放则
        // 每次 print 都漏一份完整输出（字符串字面量本身仍走 AX_S 只读段）。
        self.emit(format!("ax_borrow_check(ax_str_data({}));", t));
        self.emit(format!("ax_str_free(&{});", t));
        self.emit(format!("ax_borrow_release((void*)ax_str_data({}));", t));
    }

    /// `fmt.printf("%d 件\n", n)`（文稿 11.2）：格式串在 sema 已被编译期解析并核对
    /// （个数/类型/精度，非法占位符 E4044），这里把占位符展开成与字符串插值完全相同的
    /// `ax_sb` 拼接——运行时没有任何格式串解析，`%.Nf` 复用插值的 `:.N` 生成。
    fn fmt_printf(&mut self, e: &'a ast::EPtr) -> String {
        let args: &'a [ast::N<ast::Arg>] = match &e.k {
            Expr::MethodCall { args, .. } => args,
            _ => return "0".to_string(),
        };
        if args.is_empty() {
            return "0".to_string();
        }
        let parts: &'a [SPart] = match &args[0].k.expr.k {
            Expr::StrLit { parts } => parts,
            _ => return "0".to_string(),
        };
        let fmt_str: String = parts
            .iter()
            .filter_map(|p| match p {
                SPart::Text(t) => Some(t.as_str()),
                _ => None,
            })
            .collect();
        let specs = fmt_spec::parse(&fmt_str).unwrap_or_default();
        let sb = self.tmpn();
        self.emit(format!("ax_sb {}; ax_sb_init(&{});", sb, sb));
        let mut ai = 1;
        for sp in &specs {
            match sp {
                fmt_spec::FmtPart::Text(t) => {
                    if !t.is_empty() {
                        let lit = format!("AX_S({})", cstr(t));
                        self.emit(format!("ax_sb_push(&{}, {});", sb, lit));
                    }
                }
                fmt_spec::FmtPart::Pct => {
                    self.emit(format!("ax_sb_push(&{}, AX_S(\"%\"));", sb));
                }
                fmt_spec::FmtPart::Arg { spec, prec } => {
                    if ai >= args.len() {
                        break;
                    }
                    let arg = &args[ai];
                    ai += 1;
                    let aty = self.ty_or_int(arg.k.expr.id);
                    let v = self.gen(&arg.k.expr, None, false, false);
                    // `%.Nf` → 插值的 `:.N`；其余占位符无精度走默认显示。
                    // sema 已核对类型与个数，push_interp 按类型分派即可。
                    let f = if *spec == 'f' { prec.or(Some(6)) } else { None };
                    self.push_interp(&sb, &v, &aty, f, &arg.k.expr);
                }
            }
        }
        let t = self.tmpn();
        self.emit(format!("ax_str {} = ax_sb_finish(&{});", t, sb));
        self.emit(format!("ax_write_stdout({});", t));
        self.emit(format!("ax_borrow_check(ax_str_data({}));", t));
        self.emit(format!("ax_str_free(&{});", t));
        self.emit(format!("ax_borrow_release((void*)ax_str_data({}));", t));
        "0".to_string()
    }

    /// `fmt.sprint(args...)`：与 `emit_print` 同款空格分隔拼串，但返回 `ax_str` 而非写 stdout。
    fn fmt_sprint(&mut self, args: &'a [ast::N<ast::Arg>]) -> String {
        let sb = self.tmpn();
        self.emit(format!("ax_sb {}; ax_sb_init(&{});", sb, sb));
        for (i, arg) in args.iter().enumerate() {
            if i > 0 {
                self.emit(format!("ax_sb_push(&{}, AX_S(\" \"));", sb));
            }
            let interp = self
                .cg
                .slot(&arg.k.expr.id)
                .map(|s| s.interp_arg)
                .unwrap_or(false);
            if interp {
                let aty = self.ty_or_int(arg.k.expr.id);
                let av = self.gen(&arg.k.expr, None, false, false);
                self.push_interp(&sb, &av, &aty, None, &arg.k.expr);
            } else {
                let aty = self.ty_or_int(arg.k.expr.id);
                let av = self.gen(&arg.k.expr, None, false, false);
                self.push_one_to_sb(&sb, &av, &aty, Some(&arg.k.expr));
            }
        }
        let t = self.tmpn();
        self.emit(format!("ax_str {} = ax_sb_finish(&{});", t, sb));
        t
    }

    /// `fmt.sprintf(fmt, args...)`：与 `fmt_printf` 同款格式解析，但返回 `ax_str` 而非写 stdout。
    fn fmt_sprintf(&mut self, e: &'a ast::EPtr) -> String {
        let args: &'a [ast::N<ast::Arg>] = match &e.k {
            Expr::MethodCall { args, .. } => args,
            _ => return "AX_S(\"\")".to_string(),
        };
        if args.is_empty() {
            return "AX_S(\"\")".to_string();
        }
        let parts: &'a [SPart] = match &args[0].k.expr.k {
            Expr::StrLit { parts } => parts,
            _ => return "AX_S(\"\")".to_string(),
        };
        let fmt_str: String = parts
            .iter()
            .filter_map(|p| match p {
                SPart::Text(t) => Some(t.as_str()),
                _ => None,
            })
            .collect();
        let specs = fmt_spec::parse(&fmt_str).unwrap_or_default();
        let sb = self.tmpn();
        self.emit(format!("ax_sb {}; ax_sb_init(&{});", sb, sb));
        let mut ai = 1;
        for sp in &specs {
            match sp {
                fmt_spec::FmtPart::Text(t) => {
                    if !t.is_empty() {
                        let lit = format!("AX_S({})", cstr(t));
                        self.emit(format!("ax_sb_push(&{}, {});", sb, lit));
                    }
                }
                fmt_spec::FmtPart::Pct => {
                    self.emit(format!("ax_sb_push(&{}, AX_S(\"%\"));", sb));
                }
                fmt_spec::FmtPart::Arg { spec, prec } => {
                    if ai >= args.len() {
                        break;
                    }
                    let arg = &args[ai];
                    ai += 1;
                    let aty = self.ty_or_int(arg.k.expr.id);
                    let v = self.gen(&arg.k.expr, None, false, false);
                    let f = if *spec == 'f' { prec.or(Some(6)) } else { None };
                    self.push_interp(&sb, &v, &aty, f, &arg.k.expr);
                }
            }
        }
        let t = self.tmpn();
        self.emit(format!("ax_str {} = ax_sb_finish(&{});", t, sb));
        t
    }

    /// `fmt.fprintf(w, fmt, args...)`：与 `fmt_sprintf` 同款格式解析，但将结果写入
    /// `ax_file*`（Writer），返回写入字节数。Writer 是 file.Open/Create/Append 得到的 File 值。
    fn fmt_fprintf(&mut self, e: &'a ast::EPtr) -> String {
        let args: &'a [ast::N<ast::Arg>] = match &e.k {
            Expr::MethodCall { args, .. } => args,
            _ => return "0".to_string(),
        };
        if args.len() < 2 {
            return "0".to_string();
        }
        // args[0] = Writer（File，C 层为 ax_file*），args[1] = 格式字符串，args[2..] = 占位符实参
        let wv = self.gen(&args[0].k.expr, None, false, false);
        let parts: &'a [SPart] = match &args[1].k.expr.k {
            Expr::StrLit { parts } => parts,
            _ => return "0".to_string(),
        };
        let fmt_str: String = parts
            .iter()
            .filter_map(|p| match p {
                SPart::Text(t) => Some(t.as_str()),
                _ => None,
            })
            .collect();
        let specs = fmt_spec::parse(&fmt_str).unwrap_or_default();
        let sb = self.tmpn();
        self.emit(format!("ax_sb {}; ax_sb_init(&{});", sb, sb));
        let mut ai = 2;
        for sp in &specs {
            match sp {
                fmt_spec::FmtPart::Text(t) => {
                    if !t.is_empty() {
                        let lit = format!("AX_S({})", cstr(t));
                        self.emit(format!("ax_sb_push(&{}, {});", sb, lit));
                    }
                }
                fmt_spec::FmtPart::Pct => {
                    self.emit(format!("ax_sb_push(&{}, AX_S(\"%\"));", sb));
                }
                fmt_spec::FmtPart::Arg { spec, prec } => {
                    if ai >= args.len() {
                        break;
                    }
                    let arg = &args[ai];
                    ai += 1;
                    let aty = self.ty_or_int(arg.k.expr.id);
                    let v = self.gen(&arg.k.expr, None, false, false);
                    let f = if *spec == 'f' { prec.or(Some(6)) } else { None };
                    self.push_interp(&sb, &v, &aty, f, &arg.k.expr);
                }
            }
        }
        let t = self.tmpn();
        self.emit(format!("ax_str {} = ax_sb_finish(&{});", t, sb));
        let n = self.tmpn();
        self.emit(format!("int {} = ax_file_write({}, {});", n, wv, t));
        self.emit(format!("ax_borrow_check(ax_str_data({}));", t));
        self.emit(format!("ax_str_free(&{});", t));
        self.emit(format!("ax_borrow_release((void*)ax_str_data({}));", t));
        n
    }

    /// `fmt.errorf(format, args...)`：与 `fmt_sprintf` 同款格式解析，但返回 `ax_err`（error），
    /// 对标 Go `fmt.errorf`。构造一个带错误码 1 的错误值，消息为格式化后的字符串。
    fn fmt_errorf(&mut self, e: &'a ast::EPtr) -> String {
        let args: &'a [ast::N<ast::Arg>] = match &e.k {
            Expr::MethodCall { args, .. } => args,
            _ => return "ax_err_new(1, AX_S(\"fmt.errorf: no format\"))".to_string(),
        };
        if args.is_empty() {
            return "ax_err_new(1, AX_S(\"fmt.errorf: no format\"))".to_string();
        }
        let parts: &'a [SPart] = match &args[0].k.expr.k {
            Expr::StrLit { parts } => parts,
            _ => return "ax_err_new(1, AX_S(\"fmt.errorf: bad format\"))".to_string(),
        };
        let fmt_str: String = parts
            .iter()
            .filter_map(|p| match p {
                SPart::Text(t) => Some(t.as_str()),
                _ => None,
            })
            .collect();
        let specs = fmt_spec::parse(&fmt_str).unwrap_or_default();
        let sb = self.tmpn();
        self.emit(format!("ax_sb {}; ax_sb_init(&{});", sb, sb));
        let mut ai = 1;
        for sp in &specs {
            match sp {
                fmt_spec::FmtPart::Text(t) => {
                    if !t.is_empty() {
                        let lit = format!("AX_S({})", cstr(t));
                        self.emit(format!("ax_sb_push(&{}, {});", sb, lit));
                    }
                }
                fmt_spec::FmtPart::Pct => {
                    self.emit(format!("ax_sb_push(&{}, AX_S(\"%\"));", sb));
                }
                fmt_spec::FmtPart::Arg { spec, prec } => {
                    if ai >= args.len() {
                        break;
                    }
                    let arg = &args[ai];
                    ai += 1;
                    let aty = self.ty_or_int(arg.k.expr.id);
                    let v = self.gen(&arg.k.expr, None, false, false);
                    let f = if *spec == 'f' { prec.or(Some(6)) } else { None };
                    self.push_interp(&sb, &v, &aty, f, &arg.k.expr);
                }
            }
        }
        let t = self.tmpn();
        self.emit(format!("ax_str {} = ax_sb_finish(&{});", t, sb));
        // 返回 ax_err：使用 C11 复合字面量，code=1, msg=格式化后的字符串
        format!("(ax_err){{ .code = 1, .msg = {} }}", t)
    }

    /// `fmt.scanf(format, args...)`：从 stdin 按格式读取，返回成功解析的项数。
    /// 对标 Go `fmt.scanf` / C `scanf`。目前支持 `%d`、`%f`、`%s`，实参必须是 int / float / string 变量。
    fn fmt_scanf(&mut self, e: &'a ast::EPtr) -> String {
        let args: &'a [ast::N<ast::Arg>] = match &e.k {
            Expr::MethodCall { args, .. } => args,
            _ => return "0".to_string(),
        };
        if args.is_empty() {
            return "0".to_string();
        }
        let parts: &'a [SPart] = match &args[0].k.expr.k {
            Expr::StrLit { parts } => parts,
            _ => return "0".to_string(),
        };
        let fmt_str: String = parts
            .iter()
            .filter_map(|p| match p {
                SPart::Text(t) => Some(t.as_str()),
                _ => None,
            })
            .collect();
        // 读取一行输入到缓冲区
        let line = self.tmpn();
        self.emit(format!("ax_str {}; if (ax_read_line(&{}) != 0) {{ {} = ax_str_empty(); }}", line, line, line));
        // 按空白符分割输入行，得到 token 列表
        let tokens = self.tmpn();
        self.emit(format!("ax_arr {} = ax_str_fields({});", tokens, line));
        let count = self.tmpn();
        self.emit(format!("int64_t {} = 0;", count));
        let mut ti = 0; // token 下标
        let mut ai = 1; // args 下标（跳过格式串）
        let specs: Vec<fmt_spec::FmtPart> = fmt_spec::parse(&fmt_str).unwrap_or_default();
        for sp in &specs {
            match sp {
                fmt_spec::FmtPart::Text(_) => {
                    // 文本部分在 scanf 中不消耗 token（可选：可做严格匹配，此处简化为跳过）
                }
                fmt_spec::FmtPart::Pct => {
                    // %% 表示字面量 %，不消耗 token
                }
                fmt_spec::FmtPart::Arg { spec, .. } => {
                    if ai >= args.len() {
                        break;
                    }
                    let arg = &args[ai];
                    ai += 1;
                    if ti >= 0 {
                        // 获取 token 数组长度
                        let len_var = self.tmpn();
                        self.emit(format!("int64_t {} = {}.len;", len_var, tokens));
                        // 检查是否还有 token
                        let ok_var = self.tmpn();
                        self.emit(format!("int {} = ({} < {}) ? 1 : 0;", ok_var, ti, len_var));
                        // 只有有 token 时才解析
                        self.emit(format!("if ({}) {{", ok_var));
                        // 获取 token 字符串
                        let tok_var = self.tmpn();
                        let tok_ptr = self.tmpn();
                        self.emit(format!("ax_str* {} = (ax_str*)ax_arr_at(&{}, {}, (int64_t)sizeof(ax_str), __FILE__, __LINE__, 0);", tok_ptr, tokens, ti));
                        self.emit(format!("ax_str {} = *{};", tok_var, tok_ptr));
                        // 根据 spec 解析
                        match spec {
                            'd' => {
                                let out_var = self.tmpn();
                                self.emit(format!("int64_t {} = 0;", out_var));
                                self.emit(format!("if (ax_parse_i64({}, &{})) {{", tok_var, out_var));
                                // 写回变量：arg.k.expr 是左值，gen 后得到 C 表达式
                                let lv = self.gen(&arg.k.expr, None, false, false);
                                self.emit(format!("{} = {};", lv, out_var));
                                self.emit(format!("{} += 1;", count));
                                self.emit("} else {".to_string());
                                self.emit(format!("{} = ax_str_empty();", tok_var));
                                self.emit("}".to_string());
                            }
                            'f' => {
                                let out_var = self.tmpn();
                                self.emit(format!("double {} = 0.0;", out_var));
                                self.emit(format!("if (ax_parse_f64({}, &{})) {{", tok_var, out_var));
                                let lv = self.gen(&arg.k.expr, None, false, false);
                                self.emit(format!("{} = {};", lv, out_var));
                                self.emit(format!("{} += 1;", count));
                                self.emit("} else {".to_string());
                                self.emit(format!("{} = ax_str_empty();", tok_var));
                                self.emit("}".to_string());
                            }
                            's' => {
                                let lv = self.gen(&arg.k.expr, None, false, false);
                                self.emit(format!("{} = {};", lv, tok_var));
                                self.emit(format!("{} += 1;", count));
                            }
                            _ => {
                                // 不支持的 spec，跳过
                            }
                        }
                        self.emit("}".to_string()); // if ok_var
                        ti += 1;
                    }
                }
            }
        }
        format!("(int){}", count)
    }

    fn intrinsic(&mut self, e: &'a ast::EPtr) -> String {
        let (recv, name, args): (&'a ast::EPtr, &'a String, &'a [ast::N<ast::Arg>]) = match &e.k
        {
            Expr::MethodCall { recv, name, args, targs: _ } => (recv, name, args),
            _ => unreachable!(),
        };
        // 用户调用可能是小写（如 to_string），intrinsic 表和 codegen 分支用 camelCase（toString）。
        let name_pc = camel_member(name);
        let rt = self.ty_or_int(recv.id);
        let rv = self.gen(recv, None, false, false);
        let mut a: Vec<String> = Vec::new();
        for x in args {
            let v = self.gen(&x.k.expr, None, false, false);
            a.push(v);
        }
        match &*rt {
        TyS::Str => {
            let tv = self.declare(&rt, &rv);
            // 临时接收者（如 get_str().len()）若为可释放堆临时，登记块退出 drop。
            if self.drop_temp_owned(recv) {
                if let Some(h) = self.cg.drop_helper(&rt) {
                    self.defers
                        .last_mut()
                        .unwrap()
                        .push(DeferAction::DropHelper(h, tv.clone()));
                }
            }
            match name_pc.as_str() {
                "len" => format!("ax_str_len_cp({})", tv),
                    "byteLen" => format!("ax_str_len({})", tv),
                    "toString" => tv,
                    "trim" => format!("ax_str_trim({})", tv),
                    "trimLeft" => format!("ax_str_trim_left({}, {})", tv, a[0]),
                    "trimRight" => format!("ax_str_trim_right({}, {})", tv, a[0]),
                    "trimPrefix" => format!("ax_str_trim_prefix({}, {})", tv, a[0]),
                    "trimSuffix" => format!("ax_str_trim_suffix({}, {})", tv, a[0]),
                    "contains" => format!("ax_str_contains({}, {})", tv, a[0]),
                    "containsRune" => format!("ax_str_contains_rune({}, {})", tv, a[0]),
                    "containsAny" => format!("ax_str_contains_any({}, {})", tv, a[0]),
                    // 子串查找：按 UTF-8 码点索引返回，未找到返回 -1
                    "indexOf" => format!("ax_str_index_of({}, {})", tv, a[0]),
                    "indexAny" => format!("ax_str_index_any({}, {})", tv, a[0]),
                    "lastIndexOf" => format!("ax_str_last_index_of({}, {})", tv, a[0]),
                    "lastIndexAny" => format!("ax_str_last_index_any({}, {})", tv, a[0]),
                    "count" => format!("ax_str_count({}, {})", tv, a[0]),
                    // C# 风格字符串截取（按码点，安全处理越界，复用 ax_str_slice_cp）
                    "left" => {
                        let n = self.tmpn();
                        self.emit(format!(
                            "ax_str {} = ax_str_slice_cp({}, 0, {});",
                            n, tv, a[0]
                        ));
                        n
                    }
                    "right" => {
                        let len = self.tmpn();
                        let start = self.tmpn();
                        let n = self.tmpn();
                        self.emit(format!(
                            "int64_t {} = ax_str_len_cp({});",
                            len, tv
                        ));
                        self.emit(format!(
                            "int64_t {} = {} - {};",
                            start, len, a[0]
                        ));
                        self.emit(format!(
                            "ax_str {} = ax_str_slice_cp({}, {}, {});",
                            n, tv, start, len
                        ));
                        n
                    }
                    "mid" => {
                        let start = a[0].clone();
                        let count = a[1].clone();
                        let len = self.tmpn();
                        let end = self.tmpn();
                        let n = self.tmpn();
                        self.emit(format!(
                            "int64_t {} = ax_str_len_cp({});",
                            len, tv
                        ));
                        self.emit(format!(
                            "int64_t {} = {} + {};",
                            end, start, count
                        ));
                        self.emit(format!(
                            "if ({} > {}) {{ {} = {}; }}",
                            end, len, end, len
                        ));
                        self.emit(format!(
                            "ax_str {} = ax_str_slice_cp({}, {}, {});",
                            n, tv, start, end
                        ));
                        n
                    }
                    // 大小写转换
                    "upper" => format!("ax_str_to_upper({})", tv),
                    "lower" => format!("ax_str_to_lower({})", tv),
                    // 前缀/后缀判断
                    "startsWith" => format!("ax_str_starts_with({}, {})", tv, a[0]),
                    "endsWith" => format!("ax_str_ends_with({}, {})", tv, a[0]),
                    "equalFold" => format!("ax_str_equal_fold({}, {})", tv, a[0]),
                    // 按分隔符分割最多 n 份
                    "splitN" => {
                        let n = self.tmpn();
                        let cnt = self.tmpn();
                        self.emit(format!("int64_t {} = 0;", cnt));
                        let split_stmt = format!(
                            "ax_str* {0}_raw = ax_str_split_n({1}, {2}, {3}, &{4}); ax_arr {0}; ax_arr_from(&{0}, {0}_raw, {1}, (int64_t)sizeof(ax_str)); ax_free({0}_raw);",
                            n, tv, a[0], a[1], cnt
                        );
                        self.emit(split_stmt);
                        n
                    }
                    // 分割并保留分隔符
                    "splitAfter" => {
                        let n = self.tmpn();
                        let cnt = self.tmpn();
                        self.emit(format!("int64_t {} = 0;", cnt));
                        let split_stmt = format!(
                            "ax_str* {0}_raw = ax_str_split_after({1}, {2}, &{3}); ax_arr {0}; ax_arr_from(&{0}, {0}_raw, {3}, (int64_t)sizeof(ax_str)); ax_free({0}_raw);",
                            n, tv, a[0], cnt
                        );
                        self.emit(split_stmt);
                        n
                    }
                    // 每个单词首字母大写
                    "title" => format!("ax_str_title({})", tv),
                    // 字符映射
                    "map" => format!("ax_str_map({}, {})", tv, a[0]),
                    // 用 s 作为分隔符连接字符串数组
                    "join" => {
                        let arr_ty = t_array(t_string(), None);
                        let arr = self.declare(&arr_ty, &a[0]);
                        let result = self.tmpn();
                        self.emit(format!(
                            "ax_str {} = ax_str_join({}, (ax_str*){}.data, {}.len);",
                            result, tv, arr, arr
                        ));
                        result
                    }
                    // 替换所有出现
                    "replace" => {
                        format!("ax_str_replace({}, {}, {})", tv, a[0], a[1])
                    }
                    // 重复 n 次
                    "repeat" => {
                        format!("ax_str_repeat({}, {})", tv, a[0])
                    }
                    // 字符属性判断（对标 C <ctype.h>）
                    "isDigit" => format!("ax_str_is_digit({})", tv),
                    "isAlpha" => format!("ax_str_is_alpha({})", tv),
                    "isSpace" => format!("ax_str_is_space({})", tv),
                    "isLower" => format!("ax_str_is_lower({})", tv),
                    "isUpper" => format!("ax_str_is_upper({})", tv),
                    "isAlnum" => format!("ax_str_is_alnum({})", tv),
                    "at" => {
                        let n = self.tmpn();
                        let tmp = self.tmpn();
                        let ety = self.ty_or_int(e.id);
                        let tc = self.cg.ct(&ety);
                        self.emit(format!(
                            "{} {}; memset(&{}, 0, sizeof({}));",
                            tc, n, n, n
                        ));
                        // ax_str_at 的输出先写入独立的 ax_str tmp，再 move 给结果变量 n。
                        // move 后 detach tmp（p=NULL, len=0），随后 ax_str_free(&tmp) 退化为空操作，
                        // 避免 tmp 缓冲区因不进入 str_temp_owned/drop_temp_owned 路径而泄漏
                        //（每次泄漏 2 字节，见 axrt_core.c:378 ax_str_from_bytes）。
                        self.emit(format!(
                            "ax_str {0}; memset(&{0}, 0, sizeof({0})); if (ax_str_at({1}, {2}, &{0}) == 0) {{ {3}.has = 1; {3}.v = {0}; {0} = ax_str_empty(); }}",
                            tmp, tv, a[0], n
                        ));
                        self.emit(format!("ax_borrow_check(ax_str_data({}));", tmp));
                        self.emit(format!("ax_str_free(&{});", tmp));
                        self.emit(format!("ax_borrow_release((void*)ax_str_data({}));", tmp));
                        n
                    }
                    "codepointAt" => {
                        let n = self.tmpn();
                        let iv = self.tmpn();
                        let ety = self.ty_or_int(e.id);
                        let tc = self.cg.ct(&ety);
                        self.emit(format!(
                            "{} {}; memset(&{}, 0, sizeof({}));",
                            tc, n, n, n
                        ));
                        self.emit(format!("int32_t {};", iv));
                        self.emit(format!(
                            "if (ax_str_codepoint_at({1}, {2}, &{0}) == 0) {{ {3}.has = 1; {3}.v = (int64_t){0}; }}",
                            iv, tv, a[0], n
                        ));
                        n
                    }
                    "chars" => self.str_chars(&tv),
                    "split" => {
                        let n = self.tmpn();
                        let cnt = self.tmpn();
                        self.emit(format!("int64_t {} = 0;", cnt));
                        let split_stmt = format!(
                            "ax_str* {0}_raw = ax_str_split({1}, {2}, &{3}); ax_arr {0}; ax_arr_from(&{0}, {0}_raw, {3}, (int64_t)sizeof(ax_str)); ax_free({0}_raw);",
                            n, tv, a[0], cnt
                        );
                        self.emit(split_stmt);
                        n
                    }
                    _ => "0".to_string(),
                }
            }
            TyS::Array(et, _) => {
                let et = et.clone();
                // 修改接收者的方法必须作用在左值上：接收者是左值链（变量 / this /
                // 字段访问）时直接寻址；否则 declare 出来的临时副本被改完即弃
                // （ax_arr 按值赋，改副本不影响原变量），表现为 push/pop 静默失效。
                let tv = if matches!(
                    name_pc.as_str(),
                    "push" | "pop" | "remove" | "delete" | "clear" | "sort" | "insert" | "fill" | "resize" | "merge"
                ) && Self::is_lvalue(recv)
                {
                    format!("({})", rv)
                } else {
                    self.declare(&rt, &rv)
                };
                // 临时接收者（如 f().len() / f().push() 等）若为可释放堆临时，
                // 登记块退出 drop，避免泄漏。is_lvalue 的路径（变量）drop_temp_owned 为 false，
                // 故不会对普通变量接收者造成双释放。
                if self.drop_temp_owned(recv) {
                    if let Some(h) = self.cg.drop_helper(&rt) {
                        self.defers
                            .last_mut()
                            .unwrap()
                            .push(DeferAction::DropHelper(h, tv.clone()));
                    }
                }
                match name_pc.as_str() {
                    // 定长数组没有 .len 成员：长度是类型的一部分，直接编译期常数
                    "len" => match &*rt {
                        TyS::Array(_, Some(n)) => format!("((int64_t){})", n),
                        _ => format!("{}.len", tv),
                    },
                    "push" => {
                        // string/数组元素 push 深拷贝：容器持有独立缓冲，
                        // 源变量作用域 drop 不影响容器内容（视图源才需复制，
                        // 堆临时/字面量直接入存）
                        let arg_expr = args.first().map(|x| &x.k.expr);
                        let a0 = arg_expr
                            .and_then(|x| self.container_elem_dup(&et, x, &a[0]))
                            .unwrap_or_else(|| a[0].clone());
                        let v = self.declare(&et, &a0);
                        let etc = self.cg.ct(&et);
                        let push_stmt = format!("ax_arr_push(&{}, &{}, (int64_t)sizeof({}));", tv, v, etc);
                        self.emit(push_stmt);
                        "0".to_string()
                    }
                    "pop" => {
                        let n = self.tmpn();
                        let etc = self.cg.ct(&et);
                        self.emit(format!("{} {};", etc, n));
                        let pa = self.pos_args(&e.tok);
                        self.emit(format!(
                            "ax_arr_pop(&{}, &{}, (int64_t)sizeof({}), {});",
                            tv, n, etc, pa
                        ));
                        n
                    }
                    "remove" => {
                        let etc = self.cg.ct(&et);
                        let pa = self.pos_args(&e.tok);
                        self.emit(format!(
                            "ax_arr_remove(&{}, {}, (int64_t)sizeof({}), {});",
                            tv, a[0], etc, pa
                        ));
                        "0".to_string()
                    }
                    "delete" => {
                        // 删除索引 [i, j) 范围内的元素，对标 Go slices.Delete
                        let etc = self.cg.ct(&et);
                        let pa = self.pos_args(&e.tok);
                        self.emit(format!(
                            "ax_arr_delete_range(&{}, {}, {}, (int64_t)sizeof({}), {});",
                            tv, a[0], a[1], etc, pa
                        ));
                        "0".to_string()
                    }
                    "clear" => {
                        self.emit(format!("ax_arr_clear(&{});", tv));
                        "0".to_string()
                    }
                    "contains" => {
                        let x = &a[0];
                        if matches!(&*et, TyS::Int(..)) {
                            format!("ax_slice_contains_int((const int64_t*){}.data, {}.len, {})", tv, tv, x)
                        } else if matches!(&*et, TyS::Str) {
                            format!("ax_slice_contains_string((const ax_str*){}.data, {}.len, {})", tv, tv, x)
                        } else {
                            "0".to_string()
                        }
                    }
                    "index" => {
                        let x = &a[0];
                        if matches!(&*et, TyS::Int(..)) {
                            format!("ax_slice_index_int((const int64_t*){}.data, {}.len, {})", tv, tv, x)
                        } else if matches!(&*et, TyS::Str) {
                            format!("ax_slice_index_string((const ax_str*){}.data, {}.len, {})", tv, tv, x)
                        } else {
                            "-1".to_string()
                        }
                    }
                    "sort" => {
                        if args.is_empty() {
                            // 无参数：默认升序排序（仅对 int[] / string[] 有默认序）
                            if matches!(&*et, TyS::Int(..)) {
                                self.emit(format!("ax_sort_int((int64_t*){}.data, {}.len);", tv, tv));
                            } else if matches!(&*et, TyS::Str) {
                                self.emit(format!("ax_sort_str((ax_str*){}.data, {}.len);", tv, tv));
                            }
                            "0".to_string()
                        } else {
                            // 带比较函数：GAP #10，qsort + 文件级适配器
                            let et = et.clone();
                            let etc = self.cg.ct(&et);
                            let uid = self.tmpn();
                            let ctx = format!("axsort_ctx_{}", uid);
                            let cmpfn = format!("axsort_cmp_{}", uid);
                            let fnty_ty = t_fn(vec![et.clone(), et.clone()], t_int());
                            self.cg.need(&fnty_ty);
                            let fnty = format!("axfn_{}", self.cg.cn(&fnty_ty));
                            self.cg
                                .fn_decls
                                .push(format!("static int {}(const void*, const void*);", cmpfn));
                            self.cg
                                .fn_decls
                                .push(format!("static {} {};", fnty, ctx));
                            self.cg.extra_fns.push(format!(
                                "static int {cmpfn}(const void* a_, const void* b_) {{\n  {etc} va_; {etc} vb_;\n  memcpy(&va_, a_, sizeof({etc}));\n  memcpy(&vb_, b_, sizeof({etc}));\n  return (int){ctx}(va_, vb_);\n}}",
                                cmpfn = cmpfn,
                                ctx = ctx,
                                etc = etc
                            ));
                            self.emit(format!(
                                "{ctx} = {cmp};",
                                ctx = ctx,
                                cmp = a[0]
                            ));
                            self.emit(format!(
                                "qsort({0}.data, (size_t){0}.len, (size_t)sizeof({1}), {2});",
                                tv, etc, cmpfn
                            ));
                            "0".to_string()
                        }
                    }
                    "reverse" => {
                        // 原地反转：对标 Go slices.Reverse，任意元素类型均可
                        let etc = self.cg.ct(&et);
                        self.emit(format!(
                            "ax_arr_reverse({}.data, (int64_t){}.len, (int64_t)sizeof({}));",
                            tv, tv, etc
                        ));
                        "0".to_string()
                    }
                    "clone" => {
                        // 深拷贝返回独立副本（对标 clone 语义，原数组不受影响）
                        let etc = self.cg.ct(&et);
                        let n = self.tmpn();
                        self.emit(format!(
                            "ax_arr {} = ax_arr_clone(&{}, (int64_t)sizeof({}));",
                            n, tv, etc
                        ));
                        n
                    }
                    "insert" => {
                        // 在索引 i 处插入元素 v，后续元素后移（深拷贝同 push）
                        let etc = self.cg.ct(&et);
                        let pa = self.pos_args(&e.tok);
                        let a1 = args
                            .get(1)
                            .and_then(|x| self.container_elem_dup(&et, &x.k.expr, &a[1]))
                            .unwrap_or_else(|| a[1].clone());
                        let v = self.declare(&et, &a1);
                        let insert_stmt = format!(
                            "ax_arr_insert(&{}, {}, &{}, (int64_t)sizeof({}), {});",
                            tv, a[0], v, etc, pa
                        );
                        self.emit(insert_stmt);
                        "0".to_string()
                    }
                    "fill" => {
                        // 用指定值 v 填充所有元素
                        let etc = self.cg.ct(&et);
                        let v = self.declare(&et, &a[0]);
                        self.emit(format!(
                            "ax_arr_fill(&{}, &{}, (int64_t)sizeof({}));",
                            tv, v, etc
                        ));
                        "0".to_string()
                    }
                    "resize" => {
                        // 调整长度为 n，不足时零初始化，超出时截断
                        let etc = self.cg.ct(&et);
                        let resize_stmt = format!("ax_arr_resize(&{}, {}, (int64_t)sizeof({}));", tv, a[0], etc);
                        self.emit(resize_stmt);
                        "0".to_string()
                    }
                    "merge" => {
                        // 数组合并：将另一个同类型数组的所有元素追加到末尾
                        let etc = self.cg.ct(&et);
                        let b = self.declare(&rt, &a[0]);
                        let merge_stmt = format!(
                            "ax_arr_merge(&{}, &{}, (int64_t)sizeof({}));",
                            tv, b, etc
                        );
                        self.emit(merge_stmt);
                        "0".to_string()
                    }
                    "min" => {
                        // int[]/float[] 聚合：求最小值，空数组返回 0
                        if matches!(&*et, TyS::Int(..)) {
                            format!("ax_arr_min_int((const int64_t*){}.data, {}.len)", tv, tv)
                        } else if matches!(&*et, TyS::Float) {
                            format!("ax_arr_min_float((const double*){}.data, {}.len)", tv, tv)
                        } else {
                            "0".to_string()
                        }
                    }
                    "max" => {
                        // int[]/float[] 聚合：求最大值，空数组返回 0
                        if matches!(&*et, TyS::Int(..)) {
                            format!("ax_arr_max_int((const int64_t*){}.data, {}.len)", tv, tv)
                        } else if matches!(&*et, TyS::Float) {
                            format!("ax_arr_max_float((const double*){}.data, {}.len)", tv, tv)
                        } else {
                            "0".to_string()
                        }
                    }
                    "sum" => {
                        // int[]/float[] 聚合：求和，空数组返回 0
                        if matches!(&*et, TyS::Int(..)) {
                            format!("ax_arr_sum_int((const int64_t*){}.data, {}.len)", tv, tv)
                        } else if matches!(&*et, TyS::Float) {
                            format!("ax_arr_sum_float((const double*){}.data, {}.len)", tv, tv)
                        } else {
                            "0".to_string()
                        }
                    }
                    "at" => {
                        let n = self.tmpn();
                        let ety = self.ty_or_int(e.id);
                        let tc = self.cg.ct(&ety);
                        let etc = self.cg.ct(&et);
                        self.emit(format!(
                            "{} {}; memset(&{}, 0, sizeof({}));",
                            tc, n, n, n
                        ));
                        self.emit(format!(
                            "{0}.has = ax_arr_try_at(&{1}, {2}, (int64_t)sizeof({3}), &{0}.v) == 0;",
                            n, tv, a[0], etc
                        ));
                        n
                    }
                    "toString" => "AX_S(\"[array]\")".to_string(),
                    _ => "0".to_string(),
                }
            }
            TyS::Map(kt, vt) => {
                let kt = kt.clone();
                let vt = vt.clone();
                // map 方法统一走原地址（map_recv_addr）：字段 map 的 has/get/len/
                // remove/clear 若作用在结构体副本上，put 后副本 idx/len 与本体脱钩
                //（读取 miss、len 旧值、remove/clear 落空）。
                let tv = self.map_recv_addr(recv);
                // 临时接收者（如 f().len()）若为可释放堆临时，登记块退出 drop。
                if self.drop_temp_owned(recv) {
                    if let Some(h) = self.cg.drop_helper(&rt) {
                        self.defers
                            .last_mut()
                            .unwrap()
                            .push(DeferAction::DropHelper(h, tv.clone()));
                    }
                }
                match name.as_str() {
                    "len" => format!("({})->len", tv),
                    "has" => {
                        let kv = self.declare(&kt, &a[0]);
                        self.defer_map_str_key(&kv, &kt, args.first().map(|x| &x.k.expr));
                        format!("ax_map_has({}, &{})", tv, kv)
                    }
                    "get" => {
                        let kv = self.declare(&kt, &a[0]);
                        self.defer_map_str_key(&kv, &kt, args.first().map(|x| &x.k.expr));
                        let n = self.tmpn();
                        let ety = self.ty_or_int(e.id);
                        let tc = self.cg.ct(&ety);
                        let vtc = self.cg.ct(&vt);
                        self.emit(format!(
                            "{} {}; memset(&{}, 0, sizeof({}));",
                            tc, n, n, n
                        ));
                        self.emit(format!(
                            "{{ void* p_ = ax_map_get({0}, &{1}); if (p_) {{ {2}.has = 1; memcpy(&{2}.v, p_, sizeof({3})); }} }}",
                            tv, kv, n, vtc
                        ));
                        n
                    }
                    "remove" => {
                        let kv = self.declare(&kt, &a[0]);
                        self.defer_map_str_key(&kv, &kt, args.first().map(|x| &x.k.expr));
                        self.emit(format!(
                            "ax_map_remove({}, &{});",
                            tv, kv
                        ));
                        "0".to_string()
                    }
                    "keys" => {
                        let etc = self.cg.ct(&kt);
                        let n = self.tmpn();
                        self.emit(format!(
                            "ax_arr {} = ax_map_keys({});",
                            n, tv
                        ));
                        n
                    }
                    "clear" => {
                        self.emit(format!("ax_map_clear({});", tv));
                        "0".to_string()
                    }
                    _ => "0".to_string(),
                }
            }
            TyS::Decimal => {
                let tv = self.declare(&rt, &rv);
                match name_pc.as_str() {
                    "toString" => format!("ax_dec_to_str({})", tv),
                    "round" => format!(
                        "ax_dec_round({}, (int32_t)({}), (int)({}))",
                        tv, a[0], a[1]
                    ),
                    "divide" => format!(
                        "ax_dec_div_round({}, {}, (int32_t)({}), (int)({}))",
                        tv, a[0], a[1], a[2]
                    ),
                    "truncate" => {
                        let pa = self.pos_args(&e.tok);
                        format!(
                            "ax_narrow(ax_dec_to_i64({}, {}), (int)({}), 1, {})",
                            tv, pa, a[0], pa
                        )
                    }
                    _ => "0".to_string(),
                }
            }
            TyS::Int(..) => {
                let tv = self.declare(&rt, &rv);
                match name_pc.as_str() {
                    "toString" => format!("ax_str_of_int((int64_t){})", tv),
                    "wrappingAdd" => {
                        format!("(int64_t)((uint64_t){} + (uint64_t)({}))", tv, a[0])
                    }
                    "divide" => {
                        format!("({} / {})", tv, a[0])
                    }
                    _ => "0".to_string(),
                }
            }
            TyS::Float => {
                let tv = self.declare(&rt, &rv);
                match name_pc.as_str() {
                    "toString" => format!("ax_str_of_f64({})", tv),
                    "round" => {
                        format!("round({} * pow(10.0, {})) / pow(10.0, {})", tv, a[0], a[0])
                    }
                    "divide" => {
                        format!("({} / {})", tv, a[0])
                    }
                    _ => "0".to_string(),
                }
            }
            TyS::Bool => {
                let tv = self.declare(&rt, &rv);
                match name_pc.as_str() {
                    "toString" => format!("ax_str_of_bool({})", tv),
                    _ => "0".to_string(),
                }
            }
            TyS::Enum(_) => {
                let tv = self.declare(&rt, &rv);
                match name_pc.as_str() {
                    "toString" => self.enum_name_expr(recv, &tv),
                    _ => "0".to_string(),
                }
            }
            TyS::Named(DefId::Name("time"), _) => {
                let tv = self.declare(&rt, &rv);
                match name_pc.as_str() {
                    "unixMs" => tv,
                    "toString" => format!("ax_time_to_str({})", tv),
                    "format" => {
                        let fmt = self.declare(&t_string(), &a[0]);
                        format!("ax_time_format({}, (const char*)ax_str_data({}))", tv, fmt)
                    }
                    "after" => format!("({} > {})", tv, a[0]),
                    "before" => format!("({} < {})", tv, a[0]),
                    "equal" => format!("({} == {})", tv, a[0]),
                    "compare" => format!("({} < {} ? -1 : {} > {} ? 1 : 0)", tv, a[0], tv, a[0]),
                    "sub" => format!("({} - {})", tv, a[0]),
                    "add" => format!("({} + {})", tv, a[0]),
                    "round" => format!("ax_time_round({}, {})", tv, a[0]),
                    "truncate" => format!("ax_time_truncate({}, {})", tv, a[0]),
                    _ => "0".to_string(),
                }
            }
            TyS::Named(DefId::Name("thread"), _) => {
                let tv = self.declare(&rt, &rv);
                match name.as_str() {
                    // join 后置失效原句柄，避免作用域退出时 auto-drop 双重释放
                    "join" => {
                        self.emit(format!("{} = NULL;", rv));
                        format!("ax_thread_join_ref(&{})", tv)
                    }
                    _ => "0".to_string(),
                }
            }
            TyS::Named(DefId::Name("queue"), args) => {
                let tv = self.declare(&rt, &rv);
                let elem = args.first().cloned().unwrap_or_else(t_object);
                match name.as_str() {
                    "push" => {
                        let v = self.declare(&elem, &a[0]);
                        format!("ax_queue_push({}, &{})", tv, v)
                    }
                    "pop" => {
                        let out = self.tmpn();
                        let tmp = self.tmpn();
                        let elem_ty = args.first().cloned().unwrap_or_else(t_object);
                        let nullable_ty = t_nullable(elem_ty.clone());
                        let etc = self.cg.ct(&nullable_ty);
                        let etc_elem = self.cg.ct(&elem_ty);
                        self.emit(format!("{} {}; memset(&{}, 0, sizeof({}));", etc, out, out, out));
                        self.emit(format!("{} {};", etc_elem, tmp));
                        let pop_ok = self.tmpn();
                        self.emit(format!(
                            "int {} = ax_queue_pop({}, &{});",
                            pop_ok, tv, tmp
                        ));
                        self.emit(format!(
                            "if ({} == 0) {{ {}.has = 1; {}.v = {}; }}",
                            pop_ok, out, out, tmp
                        ));
                        out
                    }
                    "tryPop" => {
                        let out = self.tmpn();
                        let tmp = self.tmpn();
                        let elem_ty = args.first().cloned().unwrap_or_else(t_object);
                        let nullable_ty = t_nullable(elem_ty.clone());
                        let etc = self.cg.ct(&nullable_ty);
                        let etc_elem = self.cg.ct(&elem_ty);
                        self.emit(format!("{} {}; memset(&{}, 0, sizeof({}));", etc, out, out, out));
                        self.emit(format!("{} {};", etc_elem, tmp));
                        let try_ok = self.tmpn();
                        self.emit(format!(
                            "int {} = ax_queue_try_pop({}, &{});",
                            try_ok, tv, tmp
                        ));
                        self.emit(format!(
                            "if ({} == 0) {{ {}.has = 1; {}.v = {}; }}",
                            try_ok, out, out, tmp
                        ));
                        out
                    }
                    "close" => {
                        // close 后置失效原句柄，避免作用域退出时 auto-drop 双重释放
                        self.emit(format!("{} = NULL;", rv));
                        format!("ax_queue_close_ref(&{})", tv)
                    }
                    _ => "0".to_string(),
                }
            }
            // sync 内建句柄类型（DefId::Name 形式：sema/mod.rs 中 Mutex/RWMutex/WaitGroup/Once/Semaphore/Channel
            // 均为 DefId::Name，故需单独分支；DefId::Id 形式由 typedefs 注册的类型走下一分支）
            TyS::Named(DefId::Name(type_name), _) => {
                let tv = self.tmpn();
                let ct = self.cg.ct(&rt);
                self.emit(format!("{}* {} = &{};", ct, tv, rv));
                match *type_name {
                    "Mutex" => match name.as_str() {
                        "lock" => { self.emit(format!("ax_std_mutex_lock({});", tv)); "0".to_string() }
                        "unlock" => { self.emit(format!("ax_std_mutex_unlock({});", tv)); "0".to_string() }
                        _ => "0".to_string(),
                    },
                    "RWMutex" => match name.as_str() {
                        "lock" => { self.emit(format!("ax_std_rwmutex_lock({});", tv)); "0".to_string() }
                        "unlock" => { self.emit(format!("ax_std_rwmutex_unlock({});", tv)); "0".to_string() }
                        "rLock" => { self.emit(format!("ax_std_rwmutex_rlock({});", tv)); "0".to_string() }
                        "runlock" => { self.emit(format!("ax_std_rwmutex_runlock({});", tv)); "0".to_string() }
                        _ => "0".to_string(),
                    },
                    "WaitGroup" => match name.as_str() {
                        "add" => format!("ax_std_waitgroup_add({}, {})", tv, self.gen(&args[0].k.expr, Some(&t_int()), false, false)),
                        "done" => { self.emit(format!("ax_std_waitgroup_done({});", tv)); "0".to_string() }
                        "wait" => { self.emit(format!("ax_std_waitgroup_wait({});", tv)); "0".to_string() }
                        _ => "0".to_string(),
                    },
                    "Once" => match name.as_str() {
                        "do" => { self.emit(format!("ax_std_once_do({});", tv)); "0".to_string() }
                        _ => "0".to_string(),
                    },
                    "Semaphore" => match name.as_str() {
                        "init" => format!("ax_std_semaphore_init({}, {})", tv, self.gen(&args[0].k.expr, Some(&t_int()), false, false)),
                        "acquire" => { self.emit(format!("ax_std_semaphore_acquire({});", tv)); "0".to_string() }
                        "tryAcquire" => format!("ax_std_semaphore_try_acquire({})", tv),
                        "release" => { self.emit(format!("ax_std_semaphore_release({});", tv)); "0".to_string() }
                        _ => "0".to_string(),
                    },
                    "Channel" => match name.as_str() {
                        "init" => format!("ax_std_channel_init({}, {})", tv, self.gen(&args[0].k.expr, Some(&t_int()), false, false)),
                        "send" => format!("ax_std_channel_send({}, {})", tv, self.gen(&args[0].k.expr, Some(&t_int()), false, false)),
                        "trySend" => format!("ax_std_channel_try_send({}, {})", tv, self.gen(&args[0].k.expr, Some(&t_int()), false, false)),
                        "receive" => format!("ax_std_channel_receive({})", tv),
                        "close" => { self.emit(format!("ax_std_channel_close({});", tv)); "0".to_string() }
                        "closed" => format!("ax_std_channel_closed({})", tv),
                        "len" => format!("ax_std_channel_len({})", tv),
                        "cap" => format!("ax_std_channel_cap({})", tv),
                        _ => "0".to_string(),
                    },
                    _ => "0".to_string(),
                }
            }
            // sync 内建句柄类型：通过 typedefs 注册，类型为 TyS::Named(DefId::Id(id), _)
            TyS::Named(DefId::Id(id), _) => {
                let td = self.cg.s.typedefs.get(*id as usize);
                // 句柄类型为值类型结构体：方法必须作用于原对象本身，声明指针临时
                // 而非拷贝结构体（拷贝会使锁/计数落在副本上，语义错误，P1-3 修复）。
                let tv = self.tmpn();
                let ct = self.cg.ct(&rt);
                self.emit(format!("{}* {} = &{};", ct, tv, rv));
                match td.map(|d| d.name.as_str()) {
                    Some("Mutex") => match name.as_str() {
                        "lock" => { self.emit(format!("ax_std_mutex_lock({});", tv)); "0".to_string() }
                        "unlock" => { self.emit(format!("ax_std_mutex_unlock({});", tv)); "0".to_string() }
                        _ => "0".to_string(),
                    },
                    Some("RWMutex") => match name.as_str() {
                        "lock" => { self.emit(format!("ax_std_rwmutex_lock({});", tv)); "0".to_string() }
                        "unlock" => { self.emit(format!("ax_std_rwmutex_unlock({});", tv)); "0".to_string() }
                        "rLock" => { self.emit(format!("ax_std_rwmutex_rlock({});", tv)); "0".to_string() }
                        "runlock" => { self.emit(format!("ax_std_rwmutex_runlock({});", tv)); "0".to_string() }
                        _ => "0".to_string(),
                    },
                    Some("WaitGroup") => match name.as_str() {
                        "add" => format!("ax_std_waitgroup_add({}, {})", tv, self.gen(&args[0].k.expr, Some(&t_int()), false, false)),
                        "done" => { self.emit(format!("ax_std_waitgroup_done({});", tv)); "0".to_string() }
                        "wait" => { self.emit(format!("ax_std_waitgroup_wait({});", tv)); "0".to_string() }
                        _ => "0".to_string(),
                    },
                    Some("Once") => match name.as_str() {
                        "do" => { self.emit(format!("ax_std_once_do({});", tv)); "0".to_string() }
                        _ => "0".to_string(),
                    },
                    Some("Semaphore") => match name.as_str() {
                        "init" => format!("ax_std_semaphore_init({}, {})", tv, self.gen(&args[0].k.expr, Some(&t_int()), false, false)),
                        "acquire" => { self.emit(format!("ax_std_semaphore_acquire({});", tv)); "0".to_string() }
                        "tryAcquire" => format!("ax_std_semaphore_try_acquire({})", tv),
                        "release" => { self.emit(format!("ax_std_semaphore_release({});", tv)); "0".to_string() }
                        _ => "0".to_string(),
                    },
                    // P2-1 通道：元素 int64，cap=0 为无缓冲 rendezvous
                    Some("Channel") => match name.as_str() {
                        "init" => format!("ax_std_channel_init({}, {})", tv, self.gen(&args[0].k.expr, Some(&t_int()), false, false)),
                        "send" => format!("ax_std_channel_send({}, {})", tv, self.gen(&args[0].k.expr, Some(&t_int()), false, false)),
                        "trySend" => format!("ax_std_channel_try_send({}, {})", tv, self.gen(&args[0].k.expr, Some(&t_int()), false, false)),
                        "receive" => format!("ax_std_channel_receive({})", tv),
                        "close" => { self.emit(format!("ax_std_channel_close({});", tv)); "0".to_string() }
                        "closed" => format!("ax_std_channel_closed({})", tv),
                        "len" => format!("ax_std_channel_len({})", tv),
                        "cap" => format!("ax_std_channel_cap({})", tv),
                        _ => "0".to_string(),
                    },
                    _ => "0".to_string(),
                }
            }
            TyS::Range => {
                let tv = self.declare(&rt, &rv);
                match name.as_str() {
                    // Range 以 int64_t 表示，且只能出现在 for 头（parser 已转为 ForKind::Step），
                    // 作为独立表达式出现时 sema 会拦截（E4007），此分支仅防止 codegen 返回 "0" 占位符。
                    "step" => tv,
                    _ => "0".to_string(),
                }
            }
            _ => "0".to_string(),
        }
    }

    pub fn str_chars(&mut self, tv: &str) -> String {
        let n = self.tmpn();
        let i = self.tmpn();
        self.emit(format!("int64_t {} = ax_str_len_cp({});", i, tv));
        self.emit(format!("ax_arr {}; ax_arr_init(&{});", n, n));
        let chars_push = format!(
            "for (int64_t k_ = 0; k_ < {0}; k_++) {{ ax_str c_; if (ax_str_at({1}, k_, &c_) == 0) ax_arr_push(&{2}, &c_, (int64_t)sizeof(ax_str)); }}",
            i, tv, n
        );
        self.emit(chars_push);
        n
    }

    fn parse_call(&mut self, e: &'a ast::EPtr) -> String {
        let args: &'a [ast::N<ast::Arg>] = match &e.k {
            Expr::MethodCall { args, .. } => args,
            _ => &[],
        };
        let s = self.gen(&args[0].k.expr, Some(&t_string()), false, false);
        let sl = self.cg.slot(&e.id).cloned().unwrap_or_default();
        let target = sl.parse_to.unwrap_or_else(t_object);
        let rt = self.ty_or_int(e.id);
        let n = self.tmpn();
        let rtc = self.cg.ct(&rt);
        self.emit(format!("{} {};", rtc, n));
        let ov = self.tmpn();
        match &*target {
            TyS::Int(..) => {
                self.emit(format!("int64_t {} = 0;", ov));
                self.emit(format!(
                    "if (ax_parse_i64({1}, &{0})) {{ {2}.tag = 1; {2}.u.ok = {0}; }} else {{ {2}.tag = 0; {2}.u.err = ax_err_new(2, AX_S(\"parse failed\")); }}",
                    ov, s, n
                ));
            }
            TyS::Float => {
                self.emit(format!("double {} = 0;", ov));
                self.emit(format!(
                    "if (ax_parse_f64({1}, &{0})) {{ {2}.tag = 1; {2}.u.ok = {0}; }} else {{ {2}.tag = 0; {2}.u.err = ax_err_new(2, AX_S(\"parse failed\")); }}",
                    ov, s, n
                ));
            }
            _ => {
                let okv = self.tmpn();
                self.emit(format!(
                    "ax_dec {0} = ax_dec_from_i64(0); int {2} = 0; {0} = ax_dec_parse({1}, &{2});",
                    ov, s, okv
                ));
                self.emit(format!(
                    "if ({2}) {{ {0}.tag = 1; {0}.u.ok = {1}; }} else {{ {0}.tag = 0; {0}.u.err = ax_err_new(2, AX_S(\"parse failed\")); }}",
                    n, ov, okv
                ));
            }
        }
        n
    }

    fn from_codepoint(&mut self, e: &'a ast::EPtr) -> String {
        let args: &'a [ast::N<ast::Arg>] = match &e.k {
            Expr::MethodCall { args, .. } => args,
            _ => &[],
        };
        let v = self.gen(&args[0].k.expr, None, false, false);
        let n = self.tmpn();
        // fromCodepoint 的语义返回类型恒为 result<string>。try 块内 coerce 会把
        // 槽的 ty 覆盖成目标类型 string，不能用它声明 C 变量，否则会把
        // axres_res_string 误声明成 ax_str（.tag/.u 访问直接编译失败）。
        let ety = self
            .cg
            .slot(&e.id)
            .and_then(|s| s.implicit_try_res.clone())
            .unwrap_or_else(|| t_result(t_string()));
        let tc = self.cg.ct(&ety);
        self.emit(format!("{} {};", tc, n));
        self.emit(format!(
            "{{ ax_str s_; if (ax_str_from_codepoint((int32_t)({0}), &s_) == 0) {{ {1}.tag = 1; {1}.u.ok = s_; }} else {{ {1}.tag = 0; {1}.u.err = ax_err_new(2, AX_S(\"bad codepoint\")); }} }}",
            v, n
        ));
        n
    }

    // ---------- 字段 / 下标 / 安全访问 ----------

    fn field_access(&mut self, e: &'a ast::EPtr) -> String {
        let (recv, name): (&'a ast::EPtr, &'a String) = match &e.k {
            Expr::FieldAccess { recv, name } => (recv, name),
            _ => unreachable!(),
        };
        let res = self.res_of(e.id);
        match res {
            // 用户模块成员（文稿 9.2）：常量按值内联
            Some(crate::sema::Res::Const(c)) => {
                let value = c.value.borrow().clone();
                let ty = c.ty.borrow().clone();
                return match value {
                    Some(v) => self.cg.const_c(&v, &ty),
                    None => "0".to_string(),
                };
            }
            Some(crate::sema::Res::EnumVariant(d, var)) => {
                return format!(
                    "{}u",
                    variant_val(self.cg.s.typedefs.get(d as usize), &var)
                );
            }
            // 函数引用（文稿 4.1）：`Type.static_method` / `mod.func` 不加括号
            Some(crate::sema::Res::Func(fid)) => {
                // 单态化实例：slot.func 指向实例，使用实例名（GX-04 泛型函数值实例化）
                if let Some(inst_fid) = self.cg.slot(&e.id).and_then(|sl| sl.func) {
                    return self.cg.fn_name_idx(inst_fid);
                }
                return self.cg.fn_name_idx(fid);
            }
            Some(crate::sema::Res::Rounding(n)) => {
                return match n.as_str() {
                    "halfUp" => "0".to_string(),
                    "halfEven" => "1".to_string(),
                    "down" => "2".to_string(),
                    _ => "0".to_string(),
                };
            }
            _ => {}
        }
        let rt = self.ty_or_int(recv.id);
        if let TyS::Tuple(elems) = &*rt {
            // 元组元素直接访问：t.0、t.1 等，C 层字段为 f0、f1 …（与 var_tuple 一致）
            let idx: usize = name.parse().unwrap_or(0);
            if idx < elems.len() {
                let (recv_c, deref) = self.recv_c(recv);
                let sep = if deref { "->" } else { "." };
                return format!("{}{}f{}", recv_c, sep, idx);
            }
        }
        if matches!(&*rt, TyS::Error) {
            let (recv_c, deref) = self.recv_c(recv);
            let sep = if deref { "->" } else { "." };
            return format!("{}{}{}", recv_c, sep, name);
        }
        if matches!(
            &*rt,
            TyS::Array(_, None) | TyS::Array(_, Some(_)) | TyS::Slice(_)
        ) {
            // P4-C：ax_arr 运行时结构体 { int64_t len, cap; void* data; }，使用原始字段名
            let (recv_c, deref) = self.recv_c(recv);
            let sep = if deref { "->" } else { "." };
            return format!("{}{}{}", recv_c, sep, name);
        }
        let (recv_c, deref) = self.recv_c(recv);
        let sep = if deref { "->" } else { "." };
        format!("{}{}f_{}", recv_c, sep, san(name))
    }

    fn safe_access(&mut self, e: &'a ast::EPtr) -> String {
        let (recv, name): (&'a ast::EPtr, &'a String) = match &e.k {
            Expr::SafeAccess { recv, name } => (recv, name),
            _ => unreachable!(),
        };
        let rt = self.ty_or_int(recv.id);
        let rv = self.gen(recv, None, false, false);
        let tv = self.declare(&rt, &rv);
        let n = self.tmpn();
        let ety = self.ty_or_int(e.id);
        let tc = self.cg.ct(&ety);
        self.emit(format!("{} {}; memset(&{}, 0, sizeof({}));", tc, n, n, n));
        // recv 内层类型若为 class，C 层 tv.v 是指针，字段访问需用 ->；否则用 .
        // 判断字段本身是否可空：通过 slot 的 field_owner/field_idx 查找字段类型。
        // 若字段类型是 Nullable（如 Profile?），字段值是 axopt_opt_X 结构体，用结构体拷贝 n = ...；
        // 若字段类型是非空（如 string），字段值是 X，需 n.has=1; n.v=...。
        let field_is_nullable = self.cg.slot(&e.id).and_then(|slot| {
            let owner = slot.field_owner?;
            let idx = slot.field_idx as usize;
            let td = self.cg.def_of(&DefId::Id(owner))?;
            let fty = td.fields.get(idx)?.1.clone();
            Some(matches!(&*fty, TyS::Nullable(_)))
        }).unwrap_or(false);
        let inner = match &*rt {
            TyS::Nullable(i) => i.clone(),
            _ => rt.clone(),
        };
        let sep = match &*inner {
            TyS::Named(ref defid, _) => {
                if self.cg.def_of(defid).map_or(false, |d| d.kind == "class") {
                    "->"
                } else {
                    "."
                }
            }
            TyS::Object => "->",
            _ => ".",
        };
        if field_is_nullable {
            self.emit(format!(
                "if ({0}.has) {{ {1} = {2}.v{3}f_{4}; }}",
                tv, n, tv, sep, san(name)
            ));
        } else {
            self.emit(format!(
                "if ({0}.has) {{ {1}.has = 1; {1}.v = {2}.v{3}f_{4}; }}",
                tv, n, tv, sep, san(name)
            ));
        }
        n
    }

    fn safe_call(&mut self) -> String {
        // 历史行为（测试钉死）：SafeCall 的生成恒返回 "0"，不做"顺手修正"
        "0".to_string()
    }

    fn index(&mut self, e: &'a ast::EPtr) -> String {
        let (recv, index): (&'a ast::EPtr, &'a ast::EPtr) = match &e.k {
            Expr::Index { recv, index } => (recv, index),
            _ => unreachable!(),
        };
        let rt = self.ty_or_int(recv.id);
        match &*rt {
            TyS::Record(_) => {
                let (recv_c, deref) = self.recv_c(recv);
                let key = self
                    .cg
                    .slot(&e.id)
                    .and_then(|s| s.key.clone())
                    .unwrap_or_default();
                let sep = if deref { "->" } else { "." };
                format!("{}{}f_{}", recv_c, sep, san(&key))
            }
            TyS::Map(kt, vt) => {
                let kt = kt.clone();
                let vt = vt.clone();
                // 下标读走原地址（map_recv_addr）：字段 map 副本上的 idx/entries
                // 指针可能与本体脱钩（put rehash 替换），读旧副本指针悬垂。
                let m = self.map_recv_addr(recv);
                let k = self.gen(index, Some(&kt), false, false);
                let kv = self.declare(&kt, &k);
                // 键临时若是堆串（拼接/调用结果），登记块出口释放（读取路径
                // 不像 put 那样把键缓冲转移给 map，不登记则悬空泄漏）
                self.defer_map_str_key(&kv, &kt, Some(index));
                let pa = self.pos_args(&e.tok);
                let vtc = self.cg.ct(&vt);
                // keydesc：string 键传实际键值，使 R101 崩溃消息里显示真实键
                //（如 `key not found: b`）；其余类型保留类型描述，避免 %s 读
                // 非字符串内存。
                let keydesc = match &*kt {
                    TyS::Str => format!("(const char*)ax_str_data({})", kv),
                    _ => cstr("key"),
                };
                format!(
                    "*({}*)ax_map_get_chk({}, &{}, {}, {})",
                    vtc,
                    m,
                    kv,
                    pa,
                    keydesc
                )
            }
            TyS::Array(et, _) | TyS::Slice(et) => {
                let et = et.clone();
                let len = match &*rt { TyS::Array(_, l) => *l, _ => None };
                match &index.k {
                    Expr::Range { lo, hi, inclusive } => {
                        // 数组切片 m[lo..hi] / m[lo..=hi] → 生成一个新的 ax_arr
                        // Slice<T> 视图切片：深度复制（与动态数组一致，避免悬垂）
                        let m = self.hoist(recv, &rt);
                        let lo_c = self.gen(lo, None, false, false);
                        let hi_c = self.gen(hi, None, false, false);
                        let lo_var = self.declare(&t_int(), &lo_c);
                        let hi_var = self.declare(&t_int(), &hi_c);
                        let etc = self.cg.ct(&et);
                        let slice_var = self.tmpn();
                        let eff_hi = if *inclusive {
                            format!("({} + 1)", hi_var)
                        } else {
                            hi_var.clone()
                        };
                        let slice_len = format!("({} - {})", eff_hi, lo_var);
                        let pa = self.pos_args(&e.tok);

                        // 运行期边界检查：Slice 和动态数组用 m.len，定长数组用编译期常数 n
                        let bound_check = match &len {
                            Some(n) => {
                                format!("({} < 0 || {} > {})", lo_var, eff_hi, n)
                            }
                            None => format!("({} < 0 || {} > ({}).len)", lo_var, eff_hi, m),
                        };
                        self.emit(format!(
                            "if ({}) ax_trap(R_INDEX, {}, {}, {}, \"slice out of range\");",
                            bound_check, pa, pa, pa
                        ));

                        if len.is_some() {
                            // 定长数组 T[N]：深度复制到堆（ax_alloc + 逐元素复制）
                            self.emit(format!(
                                "ax_arr {}; ax_arr_init(&{});",
                                slice_var, slice_var
                            ));
                            self.emit(format!(
                                "{}.data = ax_alloc((int64_t){} * (int64_t)sizeof({}));",
                                slice_var, slice_len, etc
                            ));
                            self.emit(format!(
                                "{}.len = {}; {}.cap = {};",
                                slice_var, slice_len, slice_var, slice_len
                            ));
                            self.emit(format!(
                                "for (int64_t i_ = 0; i_ < {}; i_++) {{ (({}*){}.data)[i_] = {}.v[{} + i_]; }}",
                                slice_len, etc, slice_var, m, lo_var
                            ));
                        } else {
                            // 动态数组 T[] 或 Slice<T>：深拷贝，避免共享 data 导致双重释放
                            self.emit(format!(
                                "ax_arr {}; ax_arr_init(&{});",
                                slice_var, slice_var
                            ));
                            self.emit(format!(
                                "{}.data = ax_alloc((int64_t)({}) * (int64_t)sizeof({}));",
                                slice_var, slice_len, etc
                            ));
                            self.emit(format!(
                                "{}.len = {}; {}.cap = {};",
                                slice_var, slice_len, slice_var, slice_len
                            ));
                            self.emit(format!(
                                "memcpy({}.data, (const uint8_t*)({}).data + (int64_t){} * (int64_t)sizeof({}), (size_t)(({}) * (int64_t)sizeof({})));",
                                slice_var, m, lo_var, etc, slice_len, etc
                            ));
                        }
                        return format!("{}", slice_var);
                    }
                    _ => {}
                }
                if len.is_some() {
                    // 只要接收者本身是数组下标表达式（多维数组中间层或最内层读取），
                    // 就递归生成嵌套读取，不 hoist 中间层，避免复制整个数组。
                    if matches!(&recv.k, Expr::Index { .. }) {
                        let base = self.array_index_rhs(recv);
                        let idx = self.gen(index, None, false, false);
                        return format!("{}.v[{}]", base, idx);
                    }
                    let idx = self.gen(index, None, false, false);
                    // 定长数组在 C 里展开成 `T v_x[N]` 或 struct 成员 `.v[N]`；
                    // 模块级全局数组的声明端用 global_name（module_prefix__name），
                    // 读端必须同名，否则生成未定义的 v_<name> 导致 C 编译失败。
                    // 局部/参数数组继续走 recv_c（lv/pv）。
                    let base = if let Expr::Path { .. } = &recv.k {
                        if let Some(crate::sema::Res::Global(name)) = self.res_of(recv.id) {
                            format!("{}__{}", self.cg.module_prefix, san(&name))
                        } else {
                            let (r, _) = self.recv_c(recv);
                            r
                        }
                    } else {
                        let (r, _) = self.recv_c(recv);
                        r
                    };
                    return format!("{}.v[{}]", base, idx);
                }
                let m = self.hoist(recv, &rt);
                let idx = self.gen(index, None, false, false);
                let iv = self.declare(&t_int(), &idx);
                let etc = self.cg.ct(&et);
                let pa = self.pos_args(&e.tok);
                format!(
                    "(*({0}*)ax_arr_at(&{1}, {2}, (int64_t)sizeof({0}), {3}))",
                    etc, m, iv, pa
                )
            }
            TyS::Ptr(_inner) => {
                // 指针下标 ptr[i] → C 标准形式 *(ptr + i)，与 *(ptr + offset) 习惯一致
                let m = self.hoist(recv, &rt);
                let idx = self.gen(index, None, false, false);
                let iv = self.declare(&t_int(), &idx);
                let pa = self.pos_args(&e.tok);
                self.emit(format!(
                    "if ({} == NULL) ax_trap(R_NULL_DEREF, {}, {}, {}, \"null pointer dereference\");",
                    m, pa, pa, pa
                ));
                // 负索引会导致指针回退到缓冲区之前（下溢），属于内存安全问题
                self.emit(format!(
                    "if ({} < 0) ax_trap(R_INDEX, {}, {}, {}, \"pointer index out of range\");",
                    iv, pa, pa, pa
                ));
                // 计算地址并检查是否指向已释放内存（use-after-free）
                let addr = self.declare(&rt, &format!("({} + {})", m, iv));
                self.emit(format!(
                    "ax_ptr_check({}, {});",
                    addr, pa
                ));
                format!("(*{})", addr)
            }
            /// s[i] → string：单字符字符串，越界返回 ""，无需 ?? ""。
            // 与 s.at(i) 同一套运行时逻辑（ax_str_at 按 UTF-8 码点索引），
            // 直接返回 ax_str，越界时兜底空串。
            TyS::Str => {
                let m = self.hoist(recv, &rt);
                let idx = self.gen(index, None, false, false);
                let iv = self.declare(&t_int(), &idx);
                let n = self.tmpn();
                self.emit(format!(
                    "ax_str {} = ax_str_empty(); if (ax_str_at({}, {}, &{}) != 0) {{ {} = ax_str_empty(); }}",
                    n, m, iv, n, n
                ));
                n
            }
            _ => "0".to_string(),
        }
    }

    /// struct 的位置构造 `Point(3, 4)` → C 复合字面量。
    /// struct 是值语义、没有出生逻辑（不像 class 要跑 constructor），所以不需要 `__new`
    /// 函数，按声明顺序做 designated initializer 即可（求值顺序与书写一致，文稿 8.6）。
    fn struct_literal(
        &mut self,
        ty: &Ty,
        td: &crate::sema::TypeDef,
        args: &'a [ast::N<ast::Arg>],
    ) -> String {
        let cty = self.cg.ct(ty);
        let mut parts: Vec<String> = Vec::new();
        for (i, (fname, fty, _, _)) in td.fields.iter().enumerate() {
            let v = match args.get(i) {
                Some(a) => self.gen(&a.k.expr, Some(fty), false, false),
                None => "0".to_string(),
            };
            parts.push(format!(".f_{} = {}", san(fname), v));
        }
        if parts.is_empty() {
            return format!("(({}){{ 0 }})", cty);
        }
        format!("(({}){{ {} }})", cty, parts.join(", "))
    }

    fn new_expr(&mut self, e: &'a ast::EPtr) -> String {
        let (args, path): (&'a [ast::N<ast::Arg>], &[String]) = match &e.k {
            Expr::New { path, args, .. } => (args, path.as_slice()),
            _ => (&[], &[]),
        };
        let ck = self
            .cg
            .slot(&e.id)
            .and_then(|s| s.ckind)
            .unwrap_or("");
        if ck == "arena" {
            // O-20：`new Arena()` 创建区域分配器；区域变量离开作用域时
            // 由块尾的 ax_arena_free 整体释放（codegen_fn 的 var_decl 挂钩）
            return "ax_arena_create()".to_string();
        }
        let ty = self.ty_or_int(e.id);
        let d: u32 = match &*ty {
            TyS::Named(DefId::Id(d), _) => *d,
            TyS::Enum(d) => *d,
            _ => 0,
        };
        let td = self.cg.s.typedefs[d as usize].clone();
        // 方案 B：构造函数名即类名，ctors map 最多有一个条目（类名→fid）
        let last = path.last().cloned().unwrap_or_default();
        let ctor_name = if td.ctors.contains_key(&last) {
            last
        } else {
            td.name.clone()
        };
        let ctor_fid = td.ctors.get(&ctor_name).copied();
        let nm = match ctor_fid {
            Some(fid) => {
                let fname = &self.cg.s.funcs[fid].name;
                format!("{}__new_{}", self.cg.class_name(td.id, &td), fname)
            }
            None => format!("{}__new", self.cg.class_name(td.id, &td)),
        };
        // 构造函数形参类型，用于对实参做隐式转换（如 Profile -> Profile? 包装为 axopt_opt_Profile）
        let ctor_params = ctor_fid.map(|fid| self.cg.s.funcs[fid].params.clone());
        let mut out = Vec::new();
        for (i, a) in args.iter().enumerate() {
            let expect_ty = ctor_params
                .as_ref()
                .and_then(|ps| ps.get(i))
                .map(|p| p.1.clone());
            let v = self.gen(&a.k.expr, expect_ty.as_ref(), false, false);
            out.push(v);
        }
        format!("{}({})", nm, out.join(", "))
    }

    // ---------- match ----------

    pub fn match_stmt_stmt(&mut self, s: &'a ast::N<Stmt>) {
        let n = match &s.k {
            Stmt::Match(n) => n,
            _ => unreachable!(),
        };
        self.match_stmt(n, s.id, None, None);
    }

    pub fn match_stmt(
        &mut self,
        n: &'a ast::MatchNode,
        node_id: u32,
        want: Option<&Ty>,
        out_var: Option<&str>,
    ) {
        let st = self
            .cg
            .slot(&node_id)
            .and_then(|s| s.scrut_ty.clone())
            .unwrap_or_else(t_object);

        // 是否为无表达式 match（`match { case cond: ... }`）
        let exprless = n.scrutinee.is_none();

        // 有表达式时：生成 scrutinee 变量（供 C switch 或 if 链使用）
        let sv_opt = if let Some(s) = &n.scrutinee {
            let v = self.gen(s, None, false, false);
            let sv = if self.is_simple(s) {
                v.clone()
            } else {
                self.declare(&st, &v)
            };
            Some(sv)
        } else {
            None
        };

        // 判断是否所有 case 都是 int 字面量（可用于 C switch；default 视为兼容）
        let all_int_lits = n.arms.iter().all(|arm| {
            arm.pats.is_empty()
                || arm.pats.iter().all(|pat| {
                    matches!(&pat.k, Pat::Lit { expr } if matches!(&expr.k, Expr::IntLit { .. }))
                })
        });

        // int / enum + 有表达式 + 全部 int 字面量 case：生成 C switch 语句
        if !exprless
            && matches!(&*st, TyS::Int(..) | TyS::Enum(..))
            && all_int_lits
        {
            let sv = sv_opt.unwrap();
            self.emit(format!("switch ({}) {{", sv));
            for arm in &n.arms {
                if arm.pats.is_empty() {
                    self.emit("default: {".to_string());
                } else {
                    // 多值 case：只有最后一个 case 后面开块，其余直穿（Go 风格 case v1, v2:）
                    let last = arm.pats.len() - 1;
                    for (i, pat) in arm.pats.iter().enumerate() {
                        let is_last = i == last;
                        match &pat.k {
                            ast::Pat::Lit { expr } => {
                                match &expr.k {
                                    Expr::IntLit { value, .. } => {
                                        let lit = value.to_string();
                                        if is_last {
                                            self.emit(format!("case {}: {{", lit));
                                        } else {
                                            self.emit(format!("case {}:", lit));
                                        }
                                    }
                                    _ => unreachable!(), // all_int_lits 已保证
                                }
                            }
                            _ => unreachable!(),
                        }
                    }
                }
                self.ind += 1;
                if let (Some(w), Some(ov)) = (want, out_var) {
                    // 表达式上下文：臂体块的最后一条表达式会被 block 自动赋给 out_var
                    self.block(Some(&arm.body), Some(w), Some(ov));
                } else {
                    for sp in &arm.body.stmts {
                        self.stmt(sp);
                    }
                }
                if !arm.fallthrough {
                    self.emit("break;".to_string());
                }
                self.ind -= 1;
                self.emit("}".to_string());
            }
            self.emit("}".to_string());
            return;
        }

        // 类型 match：按运行时 tag 比较，匹配后解包绑定变量。
        // 判断表达式可为 object/类（ax_box*，tag 字段、ax_unbox_ref 解包）或
        // 联合类型（Union_<hash> 按值结构体：tag 为成员索引，用 .tag / .u.v{i} 取载荷）。
        let is_type_match = n.arms.iter().any(|arm| {
            arm.pats
                .iter()
                .any(|pat| matches!(&pat.k, ast::Pat::Type { .. }))
        });
        if is_type_match {
            let sv = sv_opt.expect("类型 match 的判断表达式不应为空");
            let is_union = matches!(&*st, TyS::Union(_));
            let union_members = match &*st {
                TyS::Union(members) => members.clone(),
                _ => Vec::new(),
            };
            let mut first = true;
            for arm in &n.arms {
                if arm.pats.is_empty() {
                    // default -> else
                    let kw = if first { "{" } else { "else {" };
                    self.emit(kw.to_string());
                    first = false;
                } else {
                    let conds: Vec<String> = arm
                        .pats
                        .iter()
                        .map(|pat| match &pat.k {
                            ast::Pat::Type { ty: _, bind: _ } => {
                                let arm_ty = self
                                    .cg
                                    .slot(&pat.id)
                                    .and_then(|s| s.ty.clone())
                                    .unwrap_or_else(t_object);
                                if is_union {
                                    // 联合类型 tag 为成员索引（0,1,...），sv 是按值结构体：用 .tag
                                    let idx = union_members
                                        .iter()
                                        .position(|m| **m == *arm_ty)
                                        .unwrap_or(0) as u32;
                                    format!("({}.tag == {}u)", sv, idx)
                                } else {
                                    let tag = tag_of(&arm_ty);
                                    format!("({}->tag == {}u)", sv, tag)
                                }
                            }
                            _ => unreachable!("类型 match 的 case 由 sema 限定为 Pat::Type"),
                        })
                        .collect();
                    let cond = conds.join(" || ");
                    let kw = if first {
                        format!("if ({}) {{", cond)
                    } else {
                        format!("else if ({}) {{", cond)
                    };
                    self.emit(kw);
                    first = false;
                }
                self.ind += 1;
                // 单绑定：声明并解包绑定变量
                if arm.pats.len() == 1 {
                    if let ast::Pat::Type { ty: _, bind } = &arm.pats[0].k {
                        if !bind.is_empty() {
                            let arm_ty = self
                                .cg
                                .slot(&arm.pats[0].id)
                                .and_then(|s| s.ty.clone())
                                .unwrap_or_else(t_object);
                            let ct = self.cg.ct(&arm_ty);
                            let lv = self.lv(bind);
                            // object/类用 ax_unbox_ref；联合类型直接按成员索引取载荷 u.v{i}。
                            let unbox = if is_union {
                                let idx = union_members
                                    .iter()
                                    .position(|m| **m == *arm_ty)
                                    .unwrap_or(0);
                                format!("({}){}.u.v{}", ct, sv, idx)
                            } else {
                                let tag = tag_of(&arm_ty);
                                let pa = self.pos_args(&arm.tok);
                                match &*arm_ty {
                                    TyS::Int(..) => format!("ax_unbox_int({}, {})", sv, pa),
                                    TyS::Float => format!("ax_unbox_f64({}, {})", sv, pa),
                                    TyS::Decimal => format!("ax_unbox_dec({}, {})", sv, pa),
                                    TyS::Str => format!("ax_unbox_str({}, {})", sv, pa),
                                    TyS::Bool => format!("ax_unbox_bool({}, {})", sv, pa),
                                    TyS::Object | TyS::Named(..) => {
                                        format!("({})ax_unbox_ref({}, {}u, {})", ct, sv, tag, pa)
                                    }
                                    _ => format!("ax_unbox_ref({}, {}u, {})", sv, tag, pa),
                                }
                            };
                            self.emit(format!("{} {} = {};", ct, lv, unbox));
                        }
                    }
                }
                // 为 case 分支 push defer 帧，避免 hoist 生成的临时量 DropHelper
                // 在函数层级被 emit 而变量已超出作用域（switch_type.ax t4/t8 undeclared 根因）。
                if let (Some(w), Some(ov)) = (want, out_var) {
                    self.block(Some(&arm.body), Some(w), Some(ov));
                } else {
                    self.defers.push(Vec::new());
                    for sp in &arm.body.stmts {
                        self.stmt(sp);
                    }
                    // case 分支退出前先展开 defer（ax_str_free 等），再闭合块。
                    let frame: Vec<DeferAction<'a>> = self.defers.pop().unwrap_or_default();
                    for act in frame.iter().rev() {
                        self.emit_defer_action(act);
                    }
                }
                self.ind -= 1;
                self.emit("}".to_string());
            }
            return;
        }

        // 无表达式 match / string / bool / result / 其他 / 含非字面量 case：生成 if 链
        let sv = sv_opt.as_deref().unwrap_or("");
        let mut chain_open = false;
        for arm in &n.arms {
            // 结构体/元组解构模式：需绑定字段/元素变量，条件由子模式中的字面量决定
            if arm.pats.iter().any(|pat| {
                matches!(&pat.k, ast::Pat::Struct { .. } | ast::Pat::Tuple { .. })
            }) {
                let mut conds: Vec<String> = Vec::new();
                for pat in &arm.pats {
                    match &pat.k {
                        ast::Pat::Struct { ty: _, fields } => {
                            for (field_name, field_pat) in fields {
                                if let Some(c) = self.pat_cond_at(&sv, field_name, field_pat) {
                                    conds.push(c);
                                }
                            }
                        }
                        ast::Pat::Tuple { pats: inner } => {
                            for (i, elem_pat) in inner.iter().enumerate() {
                                if let Some(c) = self.pat_cond_at_idx(&sv, i, elem_pat, &st) {
                                    conds.push(c);
                                }
                            }
                        }
                        _ => {}
                    }
                }
                let cond = if conds.is_empty() {
                    None
                } else {
                    Some(conds.join(" && "))
                };
                let kw = match &cond {
                    None => {
                        if chain_open {
                            "else {".to_string()
                        } else {
                            "{".to_string()
                        }
                    }
                    Some(c) => {
                        if chain_open {
                            format!("else if ({}) {{", c)
                        } else {
                            format!("if ({}) {{", c)
                        }
                    }
                };
                self.emit(kw);
                self.ind += 1;
                // 绑定字段/元素变量
                for pat in &arm.pats {
                    match &pat.k {
                        ast::Pat::Struct { ty: _, fields } => {
                            self.emit_struct_field_binds(&sv, &st, fields);
                        }
                        ast::Pat::Tuple { pats: inner } => {
                            self.emit_tuple_elem_binds(&sv, &st, inner);
                        }
                        _ => {}
                    }
                }
                if let (Some(w), Some(ov)) = (want, out_var) {
                    self.block(Some(&arm.body), Some(w), Some(ov));
                } else {
                    for sp in &arm.body.stmts {
                        self.stmt(sp);
                    }
                }
                self.ind -= 1;
                self.emit("}".to_string());
                chain_open = true;
                continue;
            }

            let cond: Option<String> = if arm.pats.is_empty() {
                None // default -> else
            } else {
                // 多值 case：sv == v1 || sv == v2 || ...（无表达式 match 时 cond 本身）
                let conds: Vec<String> = arm
                    .pats
                    .iter()
                    .map(|pat| match &pat.k {
                        ast::Pat::Lit { expr } => {
                            let lit = self.gen(expr, None, false, false);
                            if exprless {
                                // 无表达式 match：条件表达式本身即为条件（必须是 bool）
                                lit
                            } else if let Some(sv) = &sv_opt {
                                if matches!(&*st, TyS::Str) {
                                    format!("ax_str_eq({}, {})", sv, lit)
                                } else {
                                    format!("{} == {}", sv, lit)
                                }
                            } else {
                                lit
                            }
                        }
                        ast::Pat::Enum { ty: _, variant } => {
                            // enum 变体 case：sv == <判别值>（C 层 enum 为 uint32_t，变体值即判别值）
                            let discr = match &*st {
                                TyS::Enum(enum_id) => {
                                    let td = self.cg.s.typedefs.get(*enum_id as usize);
                                    match td {
                                        Some(td) => {
                                            let idx = td
                                                .variants
                                                .iter()
                                                .position(|v| v == variant)
                                                .unwrap_or(0);
                                            let val = td
                                                .variant_vals
                                                .get(idx)
                                                .copied()
                                                .unwrap_or(idx as i64);
                                            val.to_string()
                                        }
                                        None => "0".to_string(),
                                    }
                                }
                                _ => "0".to_string(),
                            };
                            format!("{} == {}", sv, discr)
                        }
                        _ => unreachable!(), // parser 已保证都是 Pat::Lit 或 Pat::Enum
                    })
                    .collect();
                Some(conds.join(" || "))
            };

            let kw = match cond {
                None => {
                    if chain_open {
                        "else {".to_string()
                    } else {
                        "{".to_string()
                    }
                }
                Some(c) => {
                    if chain_open {
                        format!("else if ({}) {{", c)
                    } else {
                        format!("if ({}) {{", c)
                    }
                }
            };
            self.emit(kw);
            self.ind += 1;
            if let (Some(w), Some(ov)) = (want, out_var) {
                self.block(Some(&arm.body), Some(w), Some(ov));
            } else {
                for sp in &arm.body.stmts {
                    self.stmt(sp);
                }
            }
            self.ind -= 1;
            self.emit("}".to_string());
            chain_open = true;
        }
    }

    // ---------- 结构体/元组解构模式：辅助代码生成 ----------

    /// 计算结构体字段模式在访问路径 `sv.f_<field_name>` 处的条件表达式。
    /// 仅对字面量子模式生成等式检查；绑定/通配符子模式返回 None（总是匹配）。
    fn pat_cond_at(
        &mut self,
        sv: &str,
        field_name: &str,
        pat: &'a ast::N<ast::Pat>,
    ) -> Option<String> {
        let access = format!("{}.f_{}", sv, san(field_name));
        match &pat.k {
            ast::Pat::Wild | ast::Pat::Bind { .. } => None,
            ast::Pat::Lit { expr } => {
                let lit = self.gen(expr, None, false, false);
                Some(format!("{} == {}", access, lit))
            }
            _ => None,
        }
    }

    /// 计算元组元素模式在访问路径 `sv.f<idx>` 处的条件表达式。
    fn pat_cond_at_idx(
        &mut self,
        sv: &str,
        idx: usize,
        pat: &'a ast::N<ast::Pat>,
        _st: &Ty,
    ) -> Option<String> {
        let access = format!("{}.f{}", sv, idx);
        match &pat.k {
            ast::Pat::Wild | ast::Pat::Bind { .. } => None,
            ast::Pat::Lit { expr } => {
                let lit = self.gen(expr, None, false, false);
                Some(format!("{} == {}", access, lit))
            }
            _ => None,
        }
    }

    /// 为结构体模式的各字段声明绑定变量：`ctype bind = sv.f_<field>;`
    /// 仅对 `Pat::Bind` 子模式生成声明，`Pat::Wild` 跳过，其余子模式不绑定。
    fn emit_struct_field_binds(
        &mut self,
        sv: &str,
        st: &Ty,
        fields: &[(String, ast::N<ast::Pat>)],
    ) {
        // 从 scrutinee 类型推断字段类型
        let td_id = match &**st {
            TyS::Named(crate::types::DefId::Id(id), _) => Some(*id),
            _ => None,
        };
        for (field_name, field_pat) in fields {
            let field_ty = td_id
                .and_then(|id| self.cg.s.typedefs.get(id as usize))
                .and_then(|td| {
                    td.fields.iter().find(|(fn_, _, _, _)| fn_ == field_name).map(|(_, ft, _, _)| ft.clone())
                })
                .unwrap_or_else(|| t_object());
            match &field_pat.k {
                ast::Pat::Bind { name } => {
                    let ct = self.cg.ct(&field_ty);
                    let lv = self.lv(name);
                    self.emit(format!(
                        "{} {} = {}.f_{};",
                        ct,
                        lv,
                        sv,
                        san(field_name)
                    ));
                }
                ast::Pat::Wild => {}
                _ => {}
            }
        }
    }

    /// 为元组模式的各元素声明绑定变量：`ctype bind = sv.f<idx>;`
    fn emit_tuple_elem_binds(
        &mut self,
        sv: &str,
        st: &Ty,
        pats: &[ast::N<ast::Pat>],
    ) {
        let elems = match &**st {
            TyS::Tuple(elems) => elems.clone(),
            _ => Vec::new(),
        };
        for (i, elem_pat) in pats.iter().enumerate() {
            let elem_ty = elems.get(i).cloned().unwrap_or_else(|| t_object());
            match &elem_pat.k {
                ast::Pat::Bind { name } => {
                    let ct = self.cg.ct(&elem_ty);
                    let lv = self.lv(name);
                    self.emit(format!("{} {} = {}.f{};", ct, lv, sv, i));
                }
                ast::Pat::Wild => {}
                _ => {}
            }
        }
    }

    fn is_simple(&self, e: &'a ast::EPtr) -> bool {
        matches!(
            &e.k,
            Expr::Path { .. } | Expr::IntLit { .. } | Expr::StrLit { .. }
        )
    }

    /// 从字符串字面量表达式中提取纯文本内容。仅支持单段且无插值的字面量，
    /// 如 `"len"`、`"tag"`。若提取失败，返回空字符串。
    fn cg_extract_str_lit(&self, e: &'a ast::EPtr) -> String {
        match &e.k {
            Expr::StrLit { parts } => {
                if parts.len() == 1 {
                    match &parts[0] {
                        SPart::Text(s) => s.clone(),
                        _ => String::new(),
                    }
                } else {
                    String::new()
                }
            }
            _ => String::new(),
        }
    }
}

/// P0：将 `ast::Ty` (TPtr) 转换为 C 类型名字符串，供 `alignof` / `offsetof` 使用。
/// 不依赖 `types::TyS`，避免在 codegen 阶段调用需要 `&mut Sema` 的 `resolve_type`。
fn ast_ty_to_c(ast_ty: &ast::TPtr) -> String {
    match &ast_ty.k {
        ast::Ty::Named { path, args } => {
            if !args.is_empty() {
                // 泛型实例化类型：按基名映射（如 `Box<int>` → `void*`）
                let base = path.last().map(|s| s.as_str()).unwrap_or("");
                match base {
                    "Box" => "void*".to_string(),
                    "Pair" => "void*".to_string(),
                    _ => format!("{}*", path.join("__")),
                }
            } else {
                let name = path.last().map(|s| s.as_str()).unwrap_or("");
                match name {
                    "bool" => "bool".to_string(),
                    "int" | "int64" => "int64_t".to_string(),
                    "uint" | "uint64" => "uint64_t".to_string(),
                    "int8" => "int8_t".to_string(),
                    "int16" => "int16_t".to_string(),
                    "int32" => "int32_t".to_string(),
                    "uint8" => "uint8_t".to_string(),
                    "uint16" => "uint16_t".to_string(),
                    "uint32" => "uint32_t".to_string(),
                    "float" | "float64" => "double".to_string(),
                    "float32" => "float".to_string(),
                    "decimal" => "ax_dec".to_string(),
                    "string" => "ax_str".to_string(),
                    "void" => "void".to_string(),
                    "object" => "ax_box*".to_string(),
                    "error" => "ax_err".to_string(),
                    "range" => "int64_t".to_string(),
                    _ => {
                        // 普通结构体/类名：直接作为 C 类型名
                        path.join("__")
                    }
                }
            }
        }
        ast::Ty::Ptr { inner } => format!("{}*", ast_ty_to_c(inner)),
        ast::Ty::Array { .. } => "ax_arr".to_string(),
        ast::Ty::Slice { .. } => "ax_arr".to_string(), // P4-C：Slice 映射为 ax_arr，与动态数组相同
        ast::Ty::Nullable { inner } => format!("axopt_{}", ast_ty_to_c(inner)),
        ast::Ty::Func { .. } => "void*".to_string(),
        /// P6 异步编程：`Future<T>` 映射为 `ax_future*` 句柄指针（与 axrt.h 定义一致）
        ast::Ty::Future { .. } => "ax_future*".to_string(),
        ast::Ty::Tuple { .. } => "void*".to_string(),
        ast::Ty::Drop { inner } => ast_ty_to_c(inner),
        /// Map 在 C 层为 ax_map 句柄指针
        ast::Ty::Map { .. } => "ax_map".to_string(),
        /// P7 联合类型：AST 层无法确定运行时标签结构体名，此处兜底为 void*；
        /// 真正的联合体 C 结构体由 backend `need()` 生成。
        ast::Ty::Union { .. } => "void*".to_string(),
        /// 编译期整数常量：不应出现在 C 类型转换中，兜底为 int64_t
        ast::Ty::ConstInt { .. } => "int64_t".to_string(),
    }
}
