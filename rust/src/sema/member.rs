//! 语义检查——成员访问（`.field` / 下标）、方法调用与 vtable 解析、
//! match 模式、常量求值（eval_const）与二元常量折叠（const_binop）。
//! 与 `expr.rs` 的分界：走 `.` 与 `[` 的都归这里；`module_sig` 在 expr.rs。

use crate::frontend::ast;
use crate::frontend::ast::{BorrowKind, Expr, MethodKind, SPart};
use crate::sema::{const_binop, py_repr, ConstVal, ExportSym, Res, Sema};
use crate::sema::expr::{module_sig, camel_member};
use crate::types::*;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

impl<'a> Sema<'a> {
    // ---------------------------------------------------------------- 成员访问

    /// `ar.alloc(x)`（O-17）：把 x move 进区域，返回 ArenaRef<T>（copy 语义）。
    fn check_arena_method(&mut self, e: &ast::EPtr, args: &[ast::N<ast::Arg>], name: &str) -> Ty {
        if name != "alloc" {
            self.err(
                "E3003",
                &e.tok,
                "O-17",
                "`Arena` 没有 {0} 方法（只有 `Alloc`）",
                &[&name],
            );
            return t_object();
        }
        let recv = match &e.k {
            Expr::MethodCall { recv, .. } => recv,
            _ => unreachable!(),
        };
        if args.len() != 1 {
            self.err(
                "E4031",
                &e.tok,
                "O-17",
                "`arena.Alloc` 需要 1 个实参，得到 {0}",
                &[&args.len()],
            );
            return t_object();
        }
        let t = self.check_expr(&args[0].k.expr, None);
        // 只收养指针表示的类型：class 实例 / object 盒子。数组、map 在 C 层
        // 是值结构（ax_arr/ax_map），区域无法按指针收养。
        let adoptable = matches!(&*t, TyS::Object)
            || matches!(&*t, TyS::Named(DefId::Id(id), _)
                if self.typedefs.get(*id as usize).map_or(false, |d| d.kind == "class"));
        if !adoptable {
            self.err(
                "E7005",
                &args[0].k.expr.tok,
                "O-17",
                "`arena.Alloc` 只收引用类型（class 实例），得到 {0}",
                &[&self.ts(&t)],
            );
            return Rc::new(TyS::ArenaRef(t));
        }
        self.take(&args[0].k.expr);
        let s = self.sl(e.id);
        s.mkind = Some("arena_alloc");
        Rc::new(TyS::ArenaRef(t))
    }

    pub fn check_field_access(&mut self, e: &ast::EPtr, expected: Option<&Ty>) -> Ty {
        let (recv, name) = match &e.k {
            Expr::FieldAccess { recv, name } => (recv, name.clone()),
            _ => unreachable!(),
        };
        let _ = expected;
        let errs_before = self.d.error_count;
        let rt = self.check_expr(recv, None);
        if let TyS::Meta(tname) = &*rt {
            // Status.Ok 枚举成员
            if let Some(d) = self.lookup_type_name(tname, &e.tok) {
                if self.typedefs[d as usize].kind == "enum" {
                    if !self.typedefs[d as usize].variants.contains(&name) {
                        self.err("E3003", &e.tok, "文稿 6.4", "enum `{0}` 没有成员 `{1}`", &[&tname, &name]);
                        return Rc::new(TyS::Enum(d));
                    }
                    self.sl(e.id).res = Some(Res::EnumVariant(d, name.clone()));
                    self.sl(e.id).enum_variant = Some((d, name.clone()));
                    return Rc::new(TyS::Enum(d));
                }
            }
            if tname == "Rounding" {
                if !matches!(name.as_str(), "halfUp" | "halfEven" | "down") {
                    self.err("E3003", &e.tok, "N-17", "Rounding 没有成员 `{0}`", &[&name]);
                }
                self.sl(e.id).res = Some(Res::Rounding(name.clone()));
                return t_named(DefId::Name("Rounding"), Vec::new());
            }
            let row_member = tname == "Row"
                && matches!(
                    name.as_str(),
                    "empty" | "getString" | "getInt" | "getDecimal"
                );
            let file_member = tname == "File"
                && matches!(
                    name.as_str(),
                    // "close" 已移除（F-6 收口）：统一走模块形式 `file.close(&f)`
                    "read" | "readLine" | "write" | "writeLine"
                );
            if row_member || file_member {
                self.sl(e.id).res = Some(Res::StaticBuiltin(tname.clone(), name.clone()));
                return t_object();
            }
            // 函数引用（文稿 4.1）：`Type.static_method` 不加括号 → 函数值
            if let Some(d) = self.lookup_type_name(tname, &e.tok) {
                if let Some(&m) = self.typedefs[d as usize].methods.get(&name) {
                    if self.funcs[m].method_kind.is_static() {
                        let ps: Vec<Ty> = self.funcs[m].params.iter().map(|p| p.1.clone()).collect();
                        let ret = self.funcs[m].ret.clone();
                        let va = self.funcs[m].varargs && !self.funcs[m].varargs_pack;
                        self.sl(e.id).res = Some(Res::Func(m));
                        return t_fn_va(ps, ret, va);
                    }
                }
            }
            self.err("E3003", &e.tok, "N-13", "`{0}` 没有静态成员 `{1}`", &[&tname, &name]);
            return t_object();
        }
        if let TyS::ModuleT(m) = &*rt {
            // 用户模块成员（文稿 9.2）：`mod.CONST` 取常量、`mod.Type` 取类型
            // （后者返回 Meta，供 `mod.Type.method(...)` 继续静态派发）
            if let Some((canon, _)) = self.view_canon_of(m) {
                if canon != "*builtin*" {
                    return self.user_mod_member(e, m, &canon, &name);
                }
            }
            self.err("E3003", &e.tok, "文稿 9.2", "模块 `{0}` 没有成员 `{1}`（模块函数要写成 `{2}.{3}(...)`）", &[&m, &name, &m, &name]);
            return t_object();
        }
        if let TyS::Nullable(inner) = &*rt {
            // T-20：可空值不能直接取成员，必须先收窄（判空 / `?.` / `??`）
            // 报 E4022 后返回 t_unknown，不再把字段类型当作合法类型回传，
            // 防止下游 codegen 把对可空值的 `.field` 访问当成合法表达式生成 C 代码。
            self.err("E4022", &e.tok, "T-20", "`{0}` 可能为 null，不能直接用 `.{1}`；请先判空收窄或用 `?.`", &[&self.ts(&rt), &name]);
            return t_unknown();
        }
        // ArenaRef<T> 解引用：字段访问落到 T 的字段（C 层 ArenaRef<T> 就是 T*，
        // 与 class 引用同形，字段读写生成不变）
        let rt = if let TyS::ArenaRef(inner) = &*rt {
            inner.clone()
        } else {
            rt
        };
        if let TyS::Named(DefId::Id(id), _) = &*rt {
            let d = match self.typedefs.get(*id as usize) {
                Some(d) => d.clone(),
                None => return t_object(),
            };
            if d.kind == "enum" {
                // Status.Ok：与 meta 分支同路径
                if !d.variants.contains(&name) {
                    self.err("E3003", &e.tok, "文稿 6.4", "enum `{0}` 没有成员 `{1}`", &[&d.name, &name]);
                    return Rc::new(TyS::Enum(d.id));
                }
                self.sl(e.id).enum_variant = Some((d.id, name.clone()));
                return Rc::new(TyS::Enum(d.id));
            }
            let fty = self.find_field(d.id, &name);
            match fty {
                None => {
                    if d.kind == "class" && d.methods.contains_key(&name) {
                        self.err("E4001", &e.tok, "N-13", "`{0}` 是方法，调用要写 `(...)`", &[&name]);
                    } else {
                        self.err("E3003", &e.tok, "N-7", "`{0}` 没有字段 `{1}`", &[&d.name, &name]);
                    }
                    t_object()
                }
                Some(fty) => {
                    self.check_field_vis(d.id, &name, &e.tok);
                    let owner = self.find_field_owner(d.id, &name);
                    let idx = self.field_index(owner, &name);
                    let s = self.sl(e.id);
                    s.field_owner = Some(owner);
                    s.field_idx = idx;
                    fty
                }
            }
        } else if let TyS::Tuple(elems) = &*rt {
            // 元组元素直接访问：t.0、t.1 等（文稿 4.2）
            let idx: usize = match name.parse() {
                Ok(i) => i,
                Err(_) => {
                    self.err("E3003", &e.tok, "N-7", "元组索引必须是数字（如 `t.0`），得到 `{0}`", &[&name]);
                    return t_object();
                }
            };
            if idx >= elems.len() {
                self.err("E3003", &e.tok, "N-7", "元组索引越界：{0} 个元素，索引 `{1}`", &[&elems.len(), &idx]);
                return t_object();
            }
            let s = self.sl(e.id);
            s.field_idx = idx as u32;
            elems[idx].clone()
        } else if matches!(&*rt, TyS::Object) {
            // 接收者没解析成功时 `object` 只是兜底类型，真正的错因已在前面报过
            if self.d.error_count == errs_before {
                self.err("E4028", &e.tok, "文稿 6.7", "`object` 没有成员（文稿 6.7）；先解箱到具体类型", &[]);
            }
            t_object()
        } else if matches!(&*rt, TyS::BuiltinT(_)) {
            // 历史行为（测试钉死）：此处不再分支，落到最后统一报错
            self.err("E3003", &e.tok, "N-7", "{0} 没有字段 `{1}`", &[&self.ts(&rt), &name]);
            t_object()
        } else if matches!(
            &*rt,
            TyS::Named(DefId::Name("Row"), _) | TyS::Named(DefId::Name("File"), _)
        ) {
            t_object()
        } else if matches!(&*rt, TyS::Error) {
            match name.as_str() {
                "msg" => t_string(),
                "code" => t_int(),
                _ => {
                    self.err("E3003", &e.tok, "N-17", "error 只有 `msg` 字段", &[]);
                    t_string()
                }
            }
        } else if matches!(
            &*rt,
            TyS::Array(_, None) | TyS::Array(_, Some(_)) | TyS::Slice(_)
        ) {
            // P4-C：ax_arr 运行时结构体 { int64_t len, cap; void* data; }
            match name.as_str() {
                "len" | "cap" => t_int(),
                "data" => t_ptr(t_void()),
                _ => {
                    self.err("E3003", &e.tok, "N-7", "{0} 没有字段 `{1}`", &[&self.ts(&rt), &name]);
                    t_object()
                }
            }
        } else {
            self.err("E3003", &e.tok, "N-7", "{0} 没有字段 `{1}`", &[&self.ts(&rt), &name]);
            t_object()
        }
    }

    pub fn find_field(&self, d: u32, name: &str) -> Option<Ty> {
        let mut cur = Some(d);
        while let Some(c) = cur {
            if let Some(td) = self.typedefs.get(c as usize) {
                for (fn_, ft, _, _) in &td.fields {
                    if fn_ == name {
                        return Some(ft.clone());
                    }
                }
                cur = td.parent;
            } else {
                cur = None;
            }
        }
        None
    }

    pub fn find_field_owner(&self, d: u32, name: &str) -> u32 {
        let mut cur = Some(d);
        while let Some(c) = cur {
            if let Some(td) = self.typedefs.get(c as usize) {
                if td.fields.iter().any(|(fn_, _, _, _)| fn_ == name) {
                    return c;
                }
                cur = td.parent;
            } else {
                cur = None;
            }
        }
        d
    }

    pub fn field_index(&self, d: u32, name: &str) -> u32 {
        if let Some(td) = self.typedefs.get(d as usize) {
            for (i, (fn_, _, _, _)) in td.fields.iter().enumerate() {
                if fn_ == name {
                    return i as u32;
                }
            }
        }
        0
    }

    fn check_field_vis(&mut self, d: u32, name: &str, tok: &crate::frontend::lexer::Tok) {
        let owner = self.find_field_owner(d, name);
        let td = match self.typedefs.get(owner as usize) {
            Some(td) => td,
            None => return,
        };
        // struct 成员一律 public（连修饰词都不许写，E3011）——那是"公开的数据结构"，
        // 跨模块读字段不该被可见性拦下
        if td.kind == "struct" {
            return;
        }
        for (fn_, _, vis, _) in &td.fields {
            if fn_ != name {
                continue;
            }
            if vis.as_deref() != Some("private") {
                return;
            }
            let ok = self.cur_class.map_or(false, |c| c == owner);
            if !ok {
                self.err("E3013", tok, "N-9", "`{0}` 是私有的（只在本类内可见）", &[&name]);
            }
            return;
        }
    }

    pub fn check_safe_access(&mut self, e: &ast::EPtr, expected: Option<&Ty>) -> Ty {
        let (recv, name) = match &e.k {
            Expr::SafeAccess { recv, name } => (recv, name.clone()),
            _ => unreachable!(),
        };
        let rt = self.check_expr(recv, None);
        if !matches!(&*rt, TyS::Nullable(_)) {
            self.err("E4022", &recv.tok, "T-20", "`?.` 左侧必须是可空类型，得到 {0}", &[&self.ts(&rt)]);
            // 报 E4022 后返回 t_unknown，不再把字段类型错误地包装成 t_nullable(ft)；
            // 非空接收者的 `?.` 是误用，不应产生可空类型，避免下游 ?? / 嵌套 ?. 生成错误的 has/v 访问。
            return t_unknown();
        }
        let inner = match &*rt {
            TyS::Nullable(i) => i.clone(),
            _ => unreachable!(),
        };
        // 注意：不能绕过 mk_field_access + check_field_access 走 check_field_access，
        // 因为 check_field_access 会把 recv 的 Nullable 类型（User?）当成普通
        // 成员访问，在第 134 行报 E4022。这里直接查找字段，已在函数入口
        // 校验过 recv 必须是 Nullable。
        if let TyS::Named(DefId::Id(id), _) = &*inner {
            let d = match self.typedefs.get(*id as usize) {
                Some(d) => d.clone(),
                None => {
                    self.err("E3003", &e.tok, "N-7", "{0} 没有字段 `{1}`", &[&self.ts(&inner), &name]);
                    return t_object();
                }
            };
            let fty = self.find_field(*id, &name);
            match fty {
                None => {
                    if d.kind == "class" && d.methods.contains_key(&name) {
                        self.err("E4001", &e.tok, "N-13", "`{0}` 是方法，调用要写 `(...)`", &[&name]);
                    } else {
                        self.err("E3003", &e.tok, "N-7", "`{0}` 没有字段 `{1}`", &[&d.name, &name]);
                    }
                    t_object()
                }
                Some(fty) => {
                    self.check_field_vis(d.id, &name, &e.tok);
                    let owner = self.find_field_owner(*id, &name);
                    let idx = self.field_index(owner, &name);
                    let inner = self.mk_field_access(&e.tok, recv.clone(), &name);
                    let s = self.sl(e.id);
                    s.field_owner = Some(owner);
                    s.field_idx = idx;
                    s.inner_node = Some(inner);
                    t_nullable(fty)
                }
            }
        } else {
            self.err("E3003", &e.tok, "N-7", "{0} 没有字段 `{1}`", &[&self.ts(&inner), &name]);
            t_object()
        }
    }

    pub fn check_safe_call(&mut self, e: &ast::EPtr, _expected: Option<&Ty>) -> Ty {
        let (recv, name, args) = match &e.k {
            Expr::SafeCall { recv, name, args } => (recv, name.clone(), args.clone()),
            _ => unreachable!(),
        };
        let rt = self.check_expr(recv, None);
        if !matches!(&*rt, TyS::Nullable(_)) {
            self.err("E4022", &recv.tok, "T-20", "`?.` 左侧必须是可空类型，得到 {0}", &[&self.ts(&rt)]);
            return t_object();
        }
        let tmp = self.mk_method_call(&e.tok, recv.clone(), &name, args);
        self.sl(e.id).inner_node = Some(tmp.clone());
        let t = self.check_method_call_inner(&tmp, None, false);
        t_nullable(t)
    }

    fn mk_field_access(
        &mut self,
        tok: &crate::frontend::lexer::Tok,
        recv: ast::EPtr,
        name: &str,
    ) -> ast::EPtr {
        Box::new(ast::N {
            id: self.new_node_id(),
            tok: tok.clone(),
            k: Expr::FieldAccess {
                recv,
                name: name.to_string(),
            },
        })
    }

    fn mk_method_call(
        &mut self,
        tok: &crate::frontend::lexer::Tok,
        recv: ast::EPtr,
        name: &str,
        args: Vec<ast::N<ast::Arg>>,
    ) -> ast::EPtr {
        Box::new(ast::N {
            id: self.new_node_id(),
            tok: tok.clone(),
            k: Expr::MethodCall {
                recv,
                name: name.to_string(),
                targs: Vec::new(),
                args,
            },
        })
    }

    // ---------------------------------------------------------------- 下标

    pub fn check_index(&mut self, e: &ast::EPtr, _expected: Option<&Ty>) -> Ty {
        let (recv, index) = match &e.k {
            Expr::Index { recv, index } => (recv, index),
            _ => unreachable!(),
        };
        let rt = self.check_expr(recv, None);
        if let TyS::Record(fields) = &*rt {
            let key = match &index.k {
                Expr::StrLit { parts }
                    if parts.len() == 1 && matches!(&parts[0], ast::SPart::Text(_)) =>
                {
                    match &parts[0] {
                        ast::SPart::Text(t) => Some(t.clone()),
                        _ => None,
                    }
                }
                _ => None,
            };
            let key = match key {
                Some(k) => k,
                None => {
                    self.err("E4008", &index.tok, "T-26", "record 的下标必须是字符串字面量（键在类型里固定）", &[]);
                    return t_unknown();
                }
            };
            let fmap: HashMap<&String, &Ty> = fields.iter().map(|(k, t)| (k, t)).collect();
            match fmap.get(&key) {
                None => {
                    self.err("E4008", &index.tok, "T-26", "record 没有键 `{0}`（键名固定；要加键请用 map）", &[&key]);
                    t_unknown()
                }
                Some(ft) => {
                    self.sl(e.id).key = Some(key);
                    (*ft).clone()
                }
            }
        } else if let TyS::Map(kt, vt) = &*rt {
            let itt = self.check_expr(index, Some(kt));
            if itt != *kt {
                self.err("E4001", &index.tok, "T-5", "map 键类型是 {0}，得到 {1}", &[&self.ts(kt), &self.ts(&itt)]);
            }
            vt.clone()
        } else if let TyS::Array(et, len) = &*rt {
            match &index.k {
                Expr::Range { lo, hi, inclusive } => {
                    // 数组切片 m[lo..hi] / m[lo..=hi] → 返回 Slice<T>（视图，不复制底层数据）
                    // 支持动态数组 T[] 和定长数组 T[N]
                    self.check_expr(lo, Some(&t_int()));
                    self.check_expr(hi, Some(&t_int()));
                    // 对常量下标做编译期边界检查
                    if let Some(n) = len {
                        if let Expr::IntLit { value: lo_val, .. } = &lo.k {
                            if *lo_val < 0 || *lo_val >= (*n as i128) {
                                self.err("E4005", &lo.tok, "S-1", "定长数组长度为 {0}，切片下标 {1} 越界（合法范围 0..{2}）", &[&n, &lo_val, &(n - 1)]);
                            }
                        }
                        if let Expr::IntLit { value: hi_val, .. } = &hi.k {
                            let eff_hi = if *inclusive { *hi_val + 1 } else { *hi_val };
                            if eff_hi < 0 || eff_hi > (*n as i128) {
                                self.err("E4005", &hi.tok, "S-1", "定长数组长度为 {0}，切片结束下标 {1} 越界（合法范围 0..{2}）", &[&n, &eff_hi, &n]);
                            }
                        }
                    }
                    return t_slice(et.clone());
                }
                _ => {
                    let it = self.check_expr(index, Some(&t_int()));
                    if !is_int(&it) {
                        self.err("E4009", &index.tok, "文稿 3.3", "数组下标必须是 int，得到 {0}", &[&self.ts(&it)]);
                    }
                    // 获取已知长度：定长数组 T[N] 用类型上的 len；动态数组 T[] 用 VarInfo 的 known_len
                    // （由数组字面量 `[...]` 初始化时在 check_var_decl 设置），用于编译期常量下标越界检查。
                    let known_len: Option<i64> = len.map(|n| n as i64).or_else(|| {
                        match self.res_of(recv.id) {
                            Some(crate::sema::Res::Local(vi)) => vi.borrow().known_len,
                            _ => None,
                        }
                    });
                    if let (Some(n), Expr::IntLit { value, .. }) = (known_len, &index.k) {
                        if *value < 0 || *value >= (n as i128) {
                            self.err("E4005", &index.tok, "S-1", "数组长度为 {0}，常量下标 {1} 越界（合法范围 0..{2}）", &[&n, &value, &(n - 1)]);
                        }
                    }
                    et.clone()
                }
            }
        } else if let TyS::Slice(et) = &*rt {
            // P4-C：Slice<T> 下标访问 / 再切片
            match &index.k {
                Expr::Range { lo, hi, inclusive } => {
                    let _ = inclusive;
                    self.check_expr(lo, Some(&t_int()));
                    self.check_expr(hi, Some(&t_int()));
                    return t_slice(et.clone());
                }
                _ => {
                    let it = self.check_expr(index, Some(&t_int()));
                    if !is_int(&it) {
                        self.err("E4009", &index.tok, "文稿 3.3", "切片下标必须是 int，得到 {0}", &[&self.ts(&it)]);
                    }
                    return et.clone();
                }
            }
        } else if let TyS::Ptr(inner) = &*rt {
            // 指针下标 ptr[i]：语法糖，等价 *(ptr + i)，在 safe 模式下允许，
            // 由 borrow checker 检查借用生命周期，不再由 unsafe_depth 粗暴禁止。
            let it = self.check_expr(index, Some(&t_int()));
            if !is_int(&it) {
                self.err("E4009", &index.tok, "文稿 3.3", "指针下标必须是 int，得到 {0}", &[&self.ts(&it)]);
            }
            inner.clone()
        } else if matches!(&*rt, TyS::Str) {
            // s[i] → string（单字符字符串，越界返回 ""，无需 ?? ""）。
            // 编译期：负数下标直接拒绝；字符串字面量 + 常量下标做 UTF-8 码点越界检查，
            // 扼杀在编译前期。运行期 ax_str_at 越界时兜底返回空串。
            let it = self.check_expr(index, Some(&t_int()));
            if !is_int(&it) {
                self.err("E4009", &index.tok, "文稿 3.3", "string 下标必须是 int，得到 {0}", &[&self.ts(&it)]);
            }
            // 常量下标的编译期越界检查
            let lit_value = match &index.k {
                Expr::IntLit { value, .. } => Some(*value),
                // `-1` 解析为 Unary("-", IntLit(1))，需统一处理
                Expr::Unary { op, operand, .. } if *op == ast::UnaryOp::Neg => {
                    if let Expr::IntLit { value, .. } = &operand.k {
                        Some(-(*value))
                    } else {
                        None
                    }
                }
                _ => None,
            };
            if let Some(value) = lit_value {
                if value < 0 {
                    self.err("E4005", &index.tok, "S-1", "string 下标 {0} 不能为负数", &[&value]);
                } else if let Some(cp_count) = Self::str_lit_cp_count(recv) {
                    if value >= cp_count {
                        self.err("E4005", &index.tok, "S-1", "string 长度为 {0}，常量下标 {1} 越界（合法范围 0..{2}）", &[&cp_count, &value, &(cp_count - 1)]);
                    }
                }
            }
            t_string()
        } else if matches!(&*rt, TyS::Object) {
            self.err("E4028", &e.tok, "文稿 6.7", "`object` 不能下标访问；先解箱到具体类型", &[]);
            t_object()
        } else {
            self.err("E4001", &e.tok, "文稿 3.3", "{0} 不能下标访问", &[&self.ts(&rt)]);
            t_object()
        }
    }

    /// 计算字符串字面量的 UTF-8 码点数。仅当所有片段均为纯文本（无插值）且
    /// 为有效 UTF-8 时返回 `Some(n)`；否则返回 `None`（长度在运行期才可知）。
    fn str_lit_cp_count(recv: &ast::EPtr) -> Option<i128> {
        let Expr::StrLit { parts } = &recv.k else {
            return None;
        };
        let mut count: i128 = 0;
        for p in parts {
            let SPart::Text(text) = p else {
                // 插值片段：运行期长度不可知
                return None;
            };
            let bytes = text.as_bytes();
            let mut i = 0;
            while i < bytes.len() {
                let b = bytes[i];
                let step = if b < 0x80 {
                    1
                } else if (b & 0xE0) == 0xC0 {
                    2
                } else if (b & 0xF0) == 0xE0 {
                    3
                } else if (b & 0xF8) == 0xF0 {
                    4
                } else {
                    // 无效 UTF-8 起始字节，无法确定长度
                    return None;
                };
                // 续字节不足，视为无效
                if i + step > bytes.len() {
                    return None;
                }
                // 验证续字节
                let valid = (1..step).all(|k| (bytes[i + k] & 0xC0) == 0x80);
                if !valid {
                    return None;
                }
                count += 1;
                i += step;
            }
        }
        Some(count)
    }

    // ---------------------------------------------------------------- 方法调用

    pub fn check_method_call(&mut self, e: &ast::EPtr, expected: Option<&Ty>) -> Ty {
        self.check_method_call_inner(e, expected, true)
    }

    fn check_method_call_inner(&mut self, e: &ast::EPtr, expected: Option<&Ty>, report_nullable_err: bool) -> Ty {
        let (recv, name, call_targs, args) = match &e.k {
            Expr::MethodCall { recv, name, targs, args } => (recv, name.clone(), targs.clone(), args),
            _ => unreachable!(),
        };
        let _ = expected;
        let errs_before = self.d.error_count;
        let rt = self.check_expr(recv, None);
        if let TyS::Meta(tname) = &*rt {
            return self.check_static_call(e, args, tname);
        }
        if let TyS::ModuleT(m) = &*rt {
            // 用户模块函数调用 / 类型构造（文稿 9.2）：`mod.f(...)`、`mod.Ctor(...)`
            // 前缀匹配也可（如仅 import shop.inventory/shop.stock，写 shop.f() 时
            // view_canon_of 返回前缀匹配，exact 为 false，同样应走 user_mod_call）。
            if let Some((canon, _)) = self.view_canon_of(m) {
                if canon != "*builtin*" {
                    return self.user_mod_call(e, args, m, &canon);
                }
            }
            return self.check_module_call(e, args, m);
        }
        // 接收者本身没解析成功（E3003 / E3030 已报）时不再追问「object 没有成员方法」，
        // 后一条只会把真正的错因盖住（一处误用一条诊断）。
        if matches!(&*rt, TyS::Object) {
            if self.d.error_count == errs_before {
                self.err("E4028", &e.tok, "文稿 6.7", "`object` 没有成员方法；先解箱到具体类型", &[]);
            }
            return t_object();
        }
        let rt = if matches!(&*rt, TyS::Nullable(_)) {
            let rn = match &recv.k {
                Expr::Path { segs, .. } => segs[0].clone(),
                _ => "该值".to_string(),
            };
            if report_nullable_err {
                self.err("E4022", &e.tok, "T-20", "`{0}` 可能为空，先判空或用 `?.`", &[&rn]);
            }
            unnullable(&rt)
        } else {
            rt.clone()
        };
        // Arena 内建方法（O-17）：`ar.Alloc(x)` 把 x move 进区域
        if let TyS::Named(DefId::Name(nm), _) = &*rt {
            if *nm == "Arena" {
                return self.check_arena_method(e, args, &name);
            }
        }
        // ArenaRef<T> 解引用：方法调用落到 T 的方法（C 层 ArenaRef<T> 就是 T*，
        // 与 class 引用同形，虚派发生成不变）
        let rt = if let TyS::ArenaRef(inner) = &*rt {
            inner.clone()
        } else {
            rt
        };
        if let Some(intr) = self.intrinsic(e, args, &rt) {
            return intr;
        }
        // TyS::Enum(id) 与 TyS::Named(DefId::Id(id), ...) 等价，均指向 typedef，
        // 统一走下方的方法查找逻辑（enum 的 @data 方法也注册在 typedefs 中）。
        let rt = match &*rt {
            TyS::Enum(id) => Rc::new(TyS::Named(DefId::Id(*id), Vec::new())),
            _ => rt,
        };
        if let TyS::Named(DefId::Name(n), _) = &*rt {
            if *n == "Row" || *n == "File" {
                return self.check_builtin_instance(e, args, n);
            }
        }
        if let TyS::Named(DefId::Id(id), type_args) = &*rt {
            if self.typedefs.get(*id as usize).is_none() {
                return t_object();
            }
            let d = *id;

            // 接口类型参数 → 实参替换映射（如 `I<int>` 中 T → int）。
            // 仅对 interface kind 生效：class/struct 的方法已在 materialize 时
            // 替换完毕，params/ret 已是具体类型，无需再替换。
            let subst: Option<HashMap<String, Ty>> =
                self.typedefs
                    .get(d as usize)
                    .filter(|td| td.kind == "interface")
                    .and_then(|td| {
                        if type_args.is_empty() {
                            return None;
                        }
                        let mut map = HashMap::new();
                        for ((gname, _), arg) in td.generics.iter().zip(type_args.iter()) {
                            map.insert(gname.clone(), arg.clone());
                        }
                        Some(map)
                    });

            let m = match self.find_method(d, &name) {
                None => {
                    let dname = self.typedefs[d as usize].name.clone();
                    self.err("E3003", &e.tok, "N-7", "`{0}` 没有方法 `{1}`", &[&dname, &name]);
                    return t_object();
                }
                Some(m) => m,
            };
            if self.funcs[m].method_kind.is_static() {
                let dname = self.typedefs[d as usize].name.clone();
                self.err("E3013", &e.tok, "N-13", "`{0}` 是静态方法，只能用 `{1}.{2}(...)` 调用", &[&name, &dname, &name]);
            }
            self.check_member_vis(d, m, &e.tok);
            // P2 泛型方法：方法级类型形参物化（显式实参优先，否则从实参推断）。
            let mut m = m;
            if !call_targs.is_empty() && self.funcs[m].generics.is_empty() {
                let dname = self.typedefs[d as usize].name.clone();
                self.err("E4035", &e.tok, "T-16", "`{0}.{1}` 不是泛型方法，不接受显式类型实参", &[&dname, &name]);
            } else if !self.funcs[m].generics.is_empty() {
                m = self.materialize_method(d, m, args, &call_targs, e, &name);
            }
            // 对接口方法签名应用类型实参替换（如 `I<int>::setValue(T v)` → `setValue(int v)`）
            let (ptypes, ret) = if let Some(ref subst) = subst {
                let f = &self.funcs[m];
                let ptypes: Vec<Ty> = f.params.iter().map(|p| self.subst_ty(&p.1, subst)).collect();
                let ret = self.subst_ty(&f.ret, subst);
                (ptypes, ret)
            } else {
                let f = &self.funcs[m];
                let ptypes: Vec<Ty> = f.params.iter().map(|p| p.1.clone()).collect();
                let ret = f.ret.clone();
                (ptypes, ret)
            };
            let borrows: Vec<Option<BorrowKind>> =
                self.funcs[m].params.iter().map(|p| p.2.clone()).collect();
            let pack_elem: Option<Ty> = if self.funcs[m].varargs_pack {
                match ptypes.last().map(|t| &**t) {
                    Some(TyS::Array(e, _)) => Some(e.clone()),
                    _ => None,
                }
            } else {
                None
            };
            self.check_call_args_ex(args, Some(&ptypes), Some(&borrows), pack_elem.as_ref(), e.id);
            if !self.arity_ok(m, args.len()) {
                let fixed = self.fixed_param_count(m);
                self.err("E4031", &e.tok, "N-20", "`{0}` 需要 {1} 个实参，得到 {2}", &[&name, &fixed, &args.len()]);
            }
            let is_ginst = self.funcs[m].mangle.is_some();
            let owner = self.funcs[m].owner.unwrap_or(d);
            let s = self.sl(e.id);
            if is_ginst {
                s.mkind = Some("gmethod");
            } else {
                s.mkind = Some("virtual");
            }
            s.method = Some(m);
            s.method_owner = Some(owner);
            return ret;
        }
        self.err("E3003", &e.tok, "N-7", "{0} 没有方法 `{1}`", &[&self.ts(&rt), &name]);
        t_object()
    }

    fn check_builtin_instance(
        &mut self,
        e: &ast::EPtr,
        args: &[ast::N<ast::Arg>],
        name: &str,
    ) -> Ty {
        let mname = match &e.k {
            Expr::MethodCall { name, .. } => name.clone(),
            _ => unreachable!(),
        };
        let _t = |k: TyS| -> Ty { Rc::new(k) };
        let sig: Option<(Vec<Ty>, Ty)> = match (name, mname.as_str()) {
            ("Row", "empty") => Some((vec![], t_bool())),
            ("Row", "getString") => Some((vec![t_string()], t_string())),
            ("Row", "getInt") => Some((vec![t_string()], t_int())),
            ("Row", "getDecimal") => Some((vec![t_string()], t_decimal())),
            // ("File", "close") 已移除（F-6 收口）：统一走模块形式 `file.close(&f)`，
            // 成员形式无法把接收者置失效，会造成 double close UB 的绕过路径。
            ("File", "read") => Some((vec![], t_result(t_string()))),
            ("File", "readLine") => Some((vec![], t_nullable(t_string()))),
            ("File", "write") => Some((vec![t_string()], t_result(t_int()))),
            ("File", "writeLine") => Some((vec![t_string()], t_result(t_int()))),
            _ => None,
        };
        let sig = match sig {
            Some(s) => s,
            None => {
                self.err("E3003", &e.tok, "N-7", "`{0}` 没有方法 `{1}`", &[&name, &mname]);
                return t_object();
            }
        };
        let (ptypes, ret) = sig;
        self.check_call_args(args, Some(&ptypes), None, e.id);
        if args.len() != ptypes.len() {
            self.err("E4031", &e.tok, "N-20", "`{0}` 需要 {1} 个实参，得到 {2}", &[&mname, &ptypes.len(), &args.len()]);
        }
        let s = self.sl(e.id);
        s.mkind = Some("builtin_instance");
        s.bname = Some(format!("{}.{}", name.to_ascii_lowercase(), mname));
        ret
    }

    pub fn method_owner(&self, d: u32, name: &str) -> u32 {
        let mut cur = Some(d);
        while let Some(c) = cur {
            if let Some(td) = self.typedefs.get(c as usize) {
                if td.methods.contains_key(name) {
                    return c;
                }
                cur = td.parent;
            } else {
                cur = None;
            }
        }
        d
    }

    fn check_member_vis(&mut self, d: u32, m: usize, tok: &crate::frontend::lexer::Tok) {
        let owner = self.method_owner(d, &self.funcs[m].name);
        let (owner_vis, m_vis, m_name) = {
            let o = &self.typedefs[owner as usize];
            (o.vis.clone(), self.funcs[m].vis.clone(), self.funcs[m].name.clone())
        };
        if owner_vis != "private" && m_vis != "private" {
            return;
        }
        if m_vis != "private" {
            return;
        }
        let ok = self.cur_class.map_or(false, |c| c == owner);
        if !ok {
            self.err("E3013", tok, "N-9", "`{0}` 是私有的（只在本类内可见）", &[&m_name]);
        }
    }

    fn check_static_call(
        &mut self,
        e: &ast::EPtr,
        args: &[ast::N<ast::Arg>],
        type_name: &str,
    ) -> Ty {
        let name = match &e.k {
            Expr::MethodCall { name, .. } => name.clone(),
            _ => unreachable!(),
        };
        if matches!(
            type_name,
            "int" | "float" | "decimal" | "string" | "int8" | "int16" | "int32"
        ) {
            return self.check_builtin_static(e, args, type_name);
        }
        if type_name == "Rounding" {
            if !matches!(name.as_str(), "halfUp" | "halfEven" | "down") {
                self.err("E3003", &e.tok, "N-17", "Rounding 没有成员 `{0}`", &[&name]);
            }
            return t_named(DefId::Name("Rounding"), Vec::new());
        }
        if type_name == "Row" || type_name == "File" {
            let _t = |k: TyS| -> Ty { Rc::new(k) };
            let (ptypes, ret): (Vec<Ty>, Ty) = match name.as_str() {
                "empty" => (vec![], t_bool()),
                "getString" => (vec![t_string()], t_string()),
                "getInt" => (vec![t_string()], t_int()),
                "getDecimal" => (vec![t_string()], t_decimal()),
                // "close" 已移除（F-6 收口）：统一走模块形式 `file.close(&f)`
                "read" => (vec![], t_result(t_string())),
                "readLine" => (vec![], t_nullable(t_string())),
                "write" => (vec![t_string()], t_result(t_int())),
                "writeLine" => (vec![t_string()], t_result(t_int())),
                _ => {
                    self.err("E3003", &e.tok, "N-3", "`{0}` 没有静态方法 `{1}`", &[&type_name, &name]);
                    return t_object();
                }
            };
            self.check_call_args(args, Some(&ptypes), None, e.id);
            return ret;
        }
        // Meta 里的名字可能是裸名（`Product.Sample()`）或注册名（`product__Product`），
        // lookup_type_name 两档都能落定
        let d = match self.lookup_type_name(type_name, &e.tok) {
            None => {
                self.err("E3003", &e.tok, "N-7", "未定义的类型 `{0}`", &[&type_name]);
                return t_object();
            }
            Some(d) => d,
        };
        // 泛型类型的静态方法（P1 泛型特化）：`Box.wrap(13)`。
        // 语法上不能写 `Box<int>.wrap(...)`（`<` 后跟 `.` 与比较表达式冲突），
        // 故用静态方法形参中的类型形参对实参做统一推断：推全则物化实例、
        // 在实例上找方法；有推不出的类型形参报 E4037。
        let d = if self.typedefs[d as usize].generics.is_empty() {
            d
        } else {
            match self.typedefs[d as usize].methods.get(&name).copied() {
                None => d,
                Some(m0) => {
                    let names: Vec<String> = self.typedefs[d as usize]
                        .generics
                        .iter()
                        .map(|g| g.0.clone())
                        .collect();
                    let ptypes: Vec<Ty> =
                        self.funcs[m0].params.iter().map(|p| p.1.clone()).collect();
                    let mut arg_tys: Vec<Ty> = Vec::with_capacity(args.len());
                    for a in args {
                        if matches!(a.k.expr.k, Expr::AnonFunc { .. }) {
                            arg_tys.push(t_object());
                            continue;
                        }
                        arg_tys.push(self.check_expr(&a.k.expr, None));
                    }
                    let mut subst: HashMap<String, Ty> = HashMap::new();
                    for (pt, at) in ptypes.iter().zip(arg_tys.iter()) {
                        self.unify(pt, at, &names, &mut subst);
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
                            "无法推断 `{0}` 的类型实参（静态方法实参里不含类型形参）",
                            &[&dname],
                        );
                        return t_object();
                    }
                    self.materialize(d, &targs, &e.tok)
                }
            }
        };
        let mut m = self.typedefs[d as usize].methods.get(&name).copied();
        let m = match m {
            None => {
                self.err("E3003", &e.tok, "N-7", "`{0}` 没有方法 `{1}`", &[&type_name, &name]);
                return t_object();
            }
            Some(m) => m,
        };
        if !self.funcs[m].method_kind.is_static() && self.typedefs[d as usize].kind == "class" {
            self.err("E3013", &e.tok, "N-13", "`{0}` 不是静态方法，请用实例调用", &[&name]);
        }
        self.check_member_vis(d, m, &e.tok);
        // P2 泛型方法（静态）：`Holder.make<int>(...)`——静态方法带方法级
        // 类型形参。显式实参优先，否则从实参推断；实例直呼（不走虚表）。
        let call_targs: Vec<ast::TPtr> = match &e.k {
            Expr::MethodCall { targs, .. } => targs.clone(),
            _ => Vec::new(),
        };
        let mut m = m;
        if !call_targs.is_empty() && self.funcs[m].generics.is_empty() {
            let dname = self.typedefs[d as usize].name.clone();
            self.err("E4035", &e.tok, "T-16", "`{0}.{1}` 不是泛型方法，不接受显式类型实参", &[&dname, &name]);
        } else if !self.funcs[m].generics.is_empty() {
            m = self.materialize_method(d, m, args, &call_targs, e, &name);
        }
        let ptypes: Vec<Ty> = self.funcs[m].params.iter().map(|p| p.1.clone()).collect();
        let borrows: Vec<Option<BorrowKind>> =
            self.funcs[m].params.iter().map(|p| p.2.clone()).collect();
        let pack_elem: Option<Ty> = if self.funcs[m].varargs_pack {
            match ptypes.last().map(|t| &**t) {
                Some(TyS::Array(e, _)) => Some(e.clone()),
                _ => None,
            }
        } else {
            None
        };
        self.check_call_args_ex(args, Some(&ptypes), Some(&borrows), pack_elem.as_ref(), e.id);
        if !self.arity_ok(m, args.len()) {
            let fixed = self.fixed_param_count(m);
            self.err("E4031", &e.tok, "N-20", "`{0}` 需要 {1} 个实参，得到 {2}", &[&name, &fixed, &args.len()]);
        }
        let ret = self.funcs[m].ret.clone();
        let s = self.sl(e.id);
        s.mkind = Some("static");
        s.method = Some(m);
        ret
    }

    fn check_builtin_static(
        &mut self,
        e: &ast::EPtr,
        args: &[ast::N<ast::Arg>],
        type_name: &str,
    ) -> Ty {
        let name = match &e.k {
            Expr::MethodCall { name, .. } => name.clone(),
            _ => unreachable!(),
        };
        if name == "parse" {
            self.check_call_args(args, Some(&[t_string()]), None, e.id);
            if type_name == "string" {
                self.err("E3003", &e.tok, "N-17", "string 没有 parse", &[]);
                return t_string();
            }
            let tgt = builtin_scalar(type_name).unwrap_or_else(t_int);
            let s = self.sl(e.id);
            s.mkind = Some("parse");
            s.parse_to = Some(tgt.clone());
            return t_result(tgt);
        }
        if name == "truncate" && matches!(type_name, "int8" | "int16" | "int32") {
            self.check_call_args(args, Some(&[t_int()]), None, e.id);
            let tgt = builtin_scalar(type_name).unwrap();
            let s = self.sl(e.id);
            s.mkind = Some("truncate");
            s.trunc_to = Some(tgt.clone());
            return tgt;
        }
        if name == "fromCodepoint" && type_name == "string" {
            self.check_call_args(args, Some(&[t_int()]), None, e.id);
            self.sl(e.id).mkind = Some("fromCodepoint");
            return t_result(t_string());
        }
        if name == "compare" && type_name == "string" {
            self.check_call_args(args, Some(&[t_string(), t_string()]), None, e.id);
            self.sl(e.id).mkind = Some("strCompare");
            return t_int();
        }
        if name == "fields" && type_name == "string" {
            self.check_call_args(args, Some(&[t_string()]), None, e.id);
            self.sl(e.id).mkind = Some("strFields");
            return t_array(t_string(), None);
        }
        if name == "toUpperRune" && type_name == "string" {
            self.check_call_args(args, Some(&[t_int()]), None, e.id);
            self.sl(e.id).mkind = Some("toUpperRune");
            return t_int();
        }
        if name == "toLowerRune" && type_name == "string" {
            self.check_call_args(args, Some(&[t_int()]), None, e.id);
            self.sl(e.id).mkind = Some("toLowerRune");
            return t_int();
        }
        self.err("E3003", &e.tok, "N-17", "`{0}.{1}` 不存在", &[&type_name, &name]);
        t_object()
    }

    fn check_module_call(
        &mut self,
        e: &ast::EPtr,
        args: &[ast::N<ast::Arg>],
        m: &str,
    ) -> Ty {
        let name = match &e.k {
            Expr::MethodCall { name, .. } => name.clone(),
            _ => unreachable!(),
        };
        // maps.*：泛型 Map 工具，K/V 由实参 Map 类型推导（无闭包，DeleteFunc 暂不落地）
        if m == "maps" {
            return self.check_maps_module_call(e, args, &name);
        }
        // unique.*：泛型唯一句柄工具，Handle[T] 由实参类型推导（module_sig 无法表达 T → Handle[T]）
        if m == "unique" {
            return self.check_unique_module_call(e, args, &name);
        }
        // sort.slice / sort.slice_stable：泛型数组排序，第一个实参为任意类型数组 T[]，
        // 第二个实参为比较函数 func(T, T) -> int，T 由第一个实参推导。
        if m == "sort" && (name == "slice" || name == "sliceStable") {
            return self.check_sort_slice_call(e, args, &name);
        }
        // reflect.*：编译期类型查询，零运行时开销
        if m == "reflect" {
            return self.check_reflect_module_call(e, args, &name);
        }
        self.check_call_args(args, None, None, e.id);
        // 内建 fmt 模块（文稿 11.2，0.0.27）：Printf 编译期核对占位符，
        // Print/Println 与 print/println 走同一套多实参实现
        if m == "fmt" {
            return self.check_fmt_call(e, args, &name);
        }
        let sig = match module_sig(m, &name) {
            None => {
                // 模块成员一律 camelCase（文稿 2.3）：误写成小写/下划线风格时给一条精确的迁移提示，
                // 而不是笼统的「没有符号」——`io.readline` 与 `io.readLine` 差一处大小写，
                // 提示里点名正确的拼写，比让用户去翻文档有用。
                // 用户可能误写成其他风格，尝试转小写后在 module_sig 中查找
                let lower = name.to_lowercase();
                if lower != name && module_sig(m, &lower).is_some() {
                    self.err(
                        "E3003",
                        &e.tok,
                        "文稿 2.3",
                        "模块成员一律 camelCase：`{0}.{1}` 请写 `{0}.{2}`",
                        &[&m, &name, &lower],
                    );
                } else {
                    self.err("E3003", &e.tok, "文稿 9.2", "模块 `{0}` 没有符号 `{1}`", &[&m, &name]);
                }
                return t_object();
            }
            Some(s) => {
                // 模块成员命名遵循 module_sig 注册的实际名字（内建模块如 file 使用 camelCase 名，
                // std 模块使用 .ax 文件中定义的名字）。避免与 module_sig
                // 的实际注册名冲突。
                s
            }
        };
        let (ptypes, ret) = sig;
        // 实参个数校验：必选实参（签名中 Some(...) 的项）不足时报 E4031；
        // 额外实参允许（如 db.Query(sql, param...) 等可变参数场景），与
        // 原先“逐个 coerce、多余忽略”的行为保持一致，同时避免 codegen
        // 按形参下标取实参时越界 panic。
        let required = ptypes.iter().filter(|pt| pt.is_some()).count();
        if args.len() < required {
            self.err(
                "E4031",
                &e.tok,
                "N-20",
                "`{0}.{1}` 需要至少 {2} 个实参，得到 {3}",
                &[&m, &name, &required, &args.len()],
            );
            return t_object();
        }
        let ptypes_ty: Vec<Ty> = ptypes
            .iter()
            .map(|p| p.as_ref().map(|(t, _)| t.clone()).unwrap_or_else(t_unknown))
            .collect();
        let borrows: Vec<Option<BorrowKind>> = ptypes
            .iter()
            .map(|p| p.as_ref().and_then(|(_, b)| b.clone()))
            .collect();
        self.check_call_args(args, Some(&ptypes_ty), Some(&borrows), e.id);
        for (i, a) in args.iter().enumerate() {
            if let Some(Some((pt, _))) = ptypes.get(i).map(|x| x.clone()) {
                self.coerce(&a.k.expr, &pt, "实参");
            }
        }
        self.sl(e.id).mkind = Some("module");
        ret
    }

    // ---------------------------------------------------------------- sort.slice / sort.slice_stable
    //
    // sort.slice(arr, cmp) / sort.slice_stable(arr, cmp)：按自定义比较函数对任意类型数组排序。
    // module_sig 无法表达「第一个实参为 T[]，第二个实参为 func(T,T)->int，T 由第一个实参推导」
    // 的泛型签名，故在此提前拦截，自行做类型推导与检查。

    fn check_sort_slice_call(
        &mut self,
        e: &ast::EPtr,
        args: &[ast::N<ast::Arg>],
        name: &str,
    ) -> Ty {
        self.check_call_args(args, None, None, e.id);
        if args.len() < 2 {
            self.err(
                "E4031",
                &e.tok,
                "N-20",
                "`sort.{0}` 需要 2 个实参，得到 {1}",
                &[&name, &args.len()],
            );
            return t_void();
        }
        // 第一个实参必须是数组 T[]
        let arr_ty = self.check_expr(&args[0].k.expr, None);
        let et = match &*arr_ty {
            TyS::Array(et, _) => et.clone(),
            _ => {
                self.err(
                    "E4001",
                    &args[0].k.expr.tok,
                    "T-5",
                    "`sort.{0}` 第一个实参必须是数组，得到 {1}",
                    &[&name, &self.ts(&arr_ty)],
                );
                return t_void();
            }
        };
        // 第二个实参必须是 func(T, T) -> int
        let cmp_ty = self.check_expr(&args[1].k.expr, None);
        let expected_cmp = t_fn(vec![et.clone(), et.clone()], t_int());
        let r = assignable(&cmp_ty, &expected_cmp, self, true);
        if !matches!(r, AssignResult::Yes | AssignResult::Conv(_)) {
            self.err(
                "E4001",
                &args[1].k.expr.tok,
                "T-5",
                "`sort.{0}` 比较函数期望 func({1}, {1}) -> int，得到 {2}",
                &[&name, &self.ts(&et), &self.ts(&cmp_ty)],
            );
        }
        self.sl(e.id).mkind = Some("module");
        t_void()
    }

    // ---------------------------------------------------------------- reflect 模块
    //
    // reflect.* 是编译期类型查询，零运行时开销：
    // - reflect.type_of(v) -> string：返回 v 的静态类型名称字符串（与 typeof 相同）
    // - reflect.num_field(v) -> int：返回 v 的结构体字段数量

    /// 处理 reflect.* 模块调用
    fn check_reflect_module_call(
        &mut self,
        e: &ast::EPtr,
        args: &[ast::N<ast::Arg>],
        name: &str,
    ) -> Ty {
        if args.len() != 1 {
            self.err(
                "E4031",
                &e.tok,
                "N-20",
                "`reflect.{0}` 需要 1 个实参，得到 {1}",
                &[&name, &args.len()],
            );
            return match name {
            "typeOf" => t_string(),
            "numField" => t_int(),
                _ => t_object(),
            };
        }
        // 获取实参的实际类型（不 coerce 到 object，保留原始类型信息）
        let arg_ty = self.check_expr(&args[0].k.expr, None);
        self.sl(e.id).mkind = Some("module");
        match name {
            "typeOf" => {
                let type_name = self.ts(&arg_ty);
                self.sl(e.id).ckind = Some("typeOf");
                self.sl(e.id).bname = Some(type_name.clone());
                self.sl(e.id).const_value = Some(ConstVal::Str(type_name));
                t_string()
            }
            "numField" => {
                // 只支持结构体类型
                let field_count = match &*arg_ty {
                    TyS::Named(DefId::Id(did), _) => {
                        let td = self.typedefs.get(*did as usize);
                        match td {
                            Some(td) if td.kind == "struct" => td.fields.len() as i64,
                            _ => {
                                self.err(
                                    "E4001",
                                    &args[0].k.expr.tok,
                                    "T-5",
                                    "`reflect.num_field` 要求结构体类型，得到 {0}",
                                    &[&self.ts(&arg_ty)],
                                );
                                return t_int();
                            }
                        }
                    }
                    _ => {
                        self.err(
                            "E4001",
                            &args[0].k.expr.tok,
                            "T-5",
                            "`reflect.num_field` 要求结构体类型，得到 {0}",
                            &[&self.ts(&arg_ty)],
                        );
                        return t_int();
                    }
                };
                self.sl(e.id).ckind = Some("num_field");
                self.sl(e.id).const_value = Some(ConstVal::Int(field_count));
                t_int()
            }
            _ => t_object(),
        }
    }

    // ---------------------------------------------------------------- maps 模块
    //
    // maps.* 是泛型 Map 工具：module_sig 无法表达「Map<K,V> 由实参类型推导」的签名，
    // 故在 check_module_call 中提前拦截，由本方法负责类型推导与返回类型计算。
    // 因 axlang 不支持闭包，maps.DeleteFunc 暂不落地（同 sort.Slice 限制）。

    /// 从实参中解构出 Map 的 (K, V) 类型；若实参不是 Map 则返回 None。
    fn maps_arg_kv(&mut self, a: &ast::N<ast::Arg>) -> Option<(Ty, Ty)> {
        let mt = self
            .ty_of(a.k.expr.id)
            .unwrap_or_else(|| self.check_expr(&a.k.expr, None));
        match &*mt {
            TyS::Map(k, v) => Some((k.clone(), v.clone())),
            _ => None,
        }
    }

    fn check_maps_module_call(
        &mut self,
        e: &ast::EPtr,
        args: &[ast::N<ast::Arg>],
        name: &str,
    ) -> Ty {
        let ret: Ty = match name {
            // maps.Keys(m: Map<K,V>) -> K[]
            "keys" => {
                if args.is_empty() {
                    return self.maps_not_map_err(e, name);
                }
                let (kt, _vt) = match self.maps_arg_kv(&args[0]) {
                    Some(kv) => kv,
                    None => return self.maps_not_map_err(e, name),
                };
                self.sl(e.id).mkind = Some("module");
                t_array(kt, None)
            }
            // maps.Values(m: Map<K,V>) -> V[]
            "values" => {
                if args.is_empty() {
                    return self.maps_not_map_err(e, name);
                }
                let (_kt, vt) = match self.maps_arg_kv(&args[0]) {
                    Some(kv) => kv,
                    None => return self.maps_not_map_err(e, name),
                };
                self.sl(e.id).mkind = Some("module");
                t_array(vt, None)
            }
            // maps.clone(m: Map<K,V>) -> Map<K,V>
            "clone" => {
                if args.is_empty() {
                    return self.maps_not_map_err(e, name);
                }
                let (kt, vt) = match self.maps_arg_kv(&args[0]) {
                    Some(kv) => kv,
                    None => return self.maps_not_map_err(e, name),
                };
                self.sl(e.id).mkind = Some("module");
                t_map(kt, vt)
            }
            // maps.Copy(dst: Map<K,V>, src: Map<K,V>) -> void
            "copy" => {
                if args.len() < 2 {
                    return self.maps_not_map_err(e, name);
                }
                let _ = self.maps_arg_kv(&args[0]);
                let _ = self.maps_arg_kv(&args[1]);
                self.sl(e.id).mkind = Some("module");
                t_void()
            }
            // maps.Delete(m: Map<K,V>, key: K) -> void
            "delete" => {
                if args.len() < 2 {
                    return self.maps_not_map_err(e, name);
                }
                let (kt, _vt) = match self.maps_arg_kv(&args[0]) {
                    Some(kv) => kv,
                    None => return self.maps_not_map_err(e, name),
                };
                self.coerce(&args[1].k.expr, &kt, "实参");
                self.sl(e.id).mkind = Some("module");
                t_void()
            }
            // maps.DeleteFunc(m: Map<K,V>, f: func(K) bool) -> void：
            // 删除所有使 f(key) 为 true 的键值对。K 由第一个实参推导。
            "deleteFunc" => {
                if args.len() < 2 {
                    return self.maps_not_map_err(e, name);
                }
                let (kt, _vt) = match self.maps_arg_kv(&args[0]) {
                    Some(kv) => kv,
                    None => return self.maps_not_map_err(e, name),
                };
                // 第二个实参必须是 func(K) -> bool
                let f_ty = self.check_expr(&args[1].k.expr, None);
                let expected_f = t_fn(vec![kt.clone()], t_bool());
                let r = assignable(&f_ty, &expected_f, self, true);
                if !matches!(r, AssignResult::Yes | AssignResult::Conv(_)) {
                    self.err(
                        "E4001",
                        &args[1].k.expr.tok,
                        "T-5",
                        "maps.delete_func 期望 func({0}) -> bool，得到 {1}",
                        &[&self.ts(&kt), &self.ts(&f_ty)],
                    );
                }
                self.sl(e.id).mkind = Some("module");
                t_void()
            }
            // maps.Equal(m1: Map<K,V>, m2: Map<K,V>) -> bool
            "equal" => {
                if args.len() < 2 {
                    return self.maps_not_map_err(e, name);
                }
                let _ = self.maps_arg_kv(&args[0]);
                let _ = self.maps_arg_kv(&args[1]);
                self.sl(e.id).mkind = Some("module");
                t_bool()
            }
            _ => {
                self.err(
                    "E3003",
                    &e.tok,
                    "文稿 9.2",
                    "模块 `maps` 没有符号 `{0}`（可用：keys/values/clone/copy/delete/deleteFunc/equal）",
                    &[&name],
                );
                return t_object();
            }
        };
        ret
    }

    /// maps.* 实参非 map 类型时的统一报错（E4001）。
    fn maps_not_map_err(&mut self, e: &ast::EPtr, name: &str) -> Ty {
        self.err(
            "E4001",
            &e.tok,
            "T-5",
            "maps.{0} 的第一个实参必须是 map 类型",
            &[&name],
        );
        t_object()
    }

    /// unique.*：泛型唯一句柄工具。
    /// - `unique.Make(v: T) -> Handle[T]`：将值装箱并返回唯一句柄
    /// - `unique.Value(h: Handle[T]) -> T`：从句柄解出原值
    fn check_unique_module_call(
        &mut self,
        e: &ast::EPtr,
        args: &[ast::N<ast::Arg>],
        name: &str,
    ) -> Ty {
        let ret: Ty = match name {
            // unique.Make(v: T) -> Handle[T]
            "make" => {
                if args.is_empty() {
                    self.err(
                        "E4031",
                        &e.tok,
                        "N-20",
                        "`unique.make` 需要 1 个实参，得到 0",
                        &[],
                    );
                    return t_object();
                }
                let vt = self.ty_of(args[0].k.expr.id)
                    .unwrap_or_else(|| self.check_expr(&args[0].k.expr, None));
                self.sl(e.id).mkind = Some("module");
                t_named(DefId::Name("Handle"), vec![vt])
            }
            // unique.Value(h: Handle[T]) -> T
            "value" => {
                if args.is_empty() {
                    self.err(
                        "E4031",
                        &e.tok,
                        "N-20",
                        "`unique.value` 需要 1 个实参，得到 0",
                        &[],
                    );
                    return t_object();
                }
                let ht = self.ty_of(args[0].k.expr.id)
                    .unwrap_or_else(|| self.check_expr(&args[0].k.expr, None));
                let inner = match &*ht {
                    TyS::Named(DefId::Name("Handle"), args) if args.len() == 1 => {
                        args[0].clone()
                    }
                    _ => {
                        self.err(
                            "E4001",
                            &e.tok,
                            "T-5",
                            "unique.Value 的实参必须是 Handle[T] 类型",
                            &[],
                        );
                        return t_object();
                    }
                };
                self.sl(e.id).mkind = Some("module");
                inner
            }
            _ => {
                self.err(
                    "E3003",
                    &e.tok,
                    "文稿 9.2",
                    "模块 `unique` 没有符号 `{0}`（可用：make/value）",
                    &[&name],
                );
                return t_object();
            }
        };
        ret
    }

    /// 内建 `fmt` 模块（文稿 11.2，0.0.27）。
    ///
    /// - `fmt.print(args...)` / `fmt.println(args...)`：与 `print` / `println` 完全同实现
    ///   （多实参、空格分隔），只是给 C/Print 习惯留的入口，语义不二。
    /// - `fmt.printf(fmt, args...)`：格式串必须是纯字符串字面量，编译期解析占位符
    ///   （`%%` `%d` `%f` `%.Nf` `%s` `%t` `%v`）并核对个数与类型——
    ///   这是 C 风格 `printf` 在 axlang 里唯一被允许的形态：类型和个数都在编译期堵死，
    ///   `%n`/`%x` 等危险或歧义占位符根本不开放（E4044）。
    fn check_fmt_call(&mut self, e: &ast::EPtr, args: &[ast::N<ast::Arg>], name: &str) -> Ty {
        const MEMBERS: [&str; 8] = ["print", "println", "printf", "sprint", "sprintf", "fprintf", "errorf", "scanf"];
        if !MEMBERS.contains(&name) {
            let lower = name.to_lowercase();
            if lower != name && MEMBERS.contains(&lower.as_str()) {
                self.err(
                    "E3003",
                    &e.tok,
                    "文稿 2.3",
                    "模块成员一律 camelCase：`fmt.{0}` 请写 `fmt.{1}`",
                    &[&name, &lower],
                );
            } else {
                self.err(
                    "E3003",
                    &e.tok,
                    "文稿 11.2",
                    "模块 `fmt` 没有符号 `{0}`（可选 print / println / printf / sprint / sprintf / fprintf / errorf / scanf）",
                    &[&name],
                );
            }
            return t_object();
        }
        if name == "print" || name == "println" {
            // 走 print 同款实现；mkind 标 "module" 让 codegen 进 module_call 后再分派回来
            self.sl(e.id).mkind = Some("module");
            return self.call_print(e, args, &format!("fmt.{}", name));
        }
        // ---- fmt.sprint ----
        if name == "sprint" {
            // 与 Print 同款实参校验，但返回 string 而非 void
            self.sl(e.id).mkind = Some("module");
            self.call_print(e, args, &format!("fmt.{}", name));
            return t_string();
        }
        // ---- fmt.fprintf ----
        if name == "fprintf" {
            // 第 0 个实参是 Writer（File 类型），第 1 个是格式字符串，其余为占位符实参
            self.sl(e.id).mkind = Some("module");
            if args.len() < 2 {
                self.err(
                    "E4031",
                    &e.tok,
                    "文稿 11.2",
                    "`fmt.fprintf` 至少需要 2 个实参（Writer + 格式字符串），得到 {0}",
                    &[&args.len()],
                );
                return t_int();
            }
            let w_ty = self.ty_of(args[0].k.expr.id).unwrap_or_else(t_object);
            if !matches!(&*w_ty, TyS::Named(DefId::Name(n), _) if *n == "File") {
                self.err(
                    "E4032",
                    &args[0].tok,
                    "文稿 11.2",
                    "`fmt.fprintf` 的第一个实参必须是 `File`（来自 file.Open/Create/Append），得到 {0}",
                    &[&self.ts(&w_ty)],
                );
                return t_int();
            }
            let fexpr = &args[1].k.expr;
            let fmt_str: String = match &fexpr.k {
                Expr::StrLit { parts } if parts.iter().all(|p| matches!(p, ast::SPart::Text(_))) => parts
                    .iter()
                    .map(|p| match p {
                        ast::SPart::Text(t) => t.clone(),
                        _ => String::new(),
                    })
                    .collect(),
                _ => {
                    self.err(
                        "E4032",
                        &fexpr.tok,
                        "文稿 11.2",
                        "`fmt.fprintf` 的格式串必须是纯字符串字面量（不含 `{...}` 插值），才能在编译期核对占位符；得到 {1}",
                        &[&name, &self.ts(&self.ty_of(fexpr.id).unwrap_or_else(t_object))],
                    );
                    return t_int();
                }
            };
            let specs = match fmt_spec::parse(&fmt_str) {
                Ok(s) => s,
                Err((pos, ch)) => {
                    self.err(
                        "E4044",
                        &fexpr.tok,
                        "文稿 11.2",
                        "不支持的格式占位符 `%{0}`（格式串中第 {1} 个字符处）；支持 `%%` `%d` `%f` `%.Nf` `%s` `%t` `%v`——`%n` / `%x` 等危险或歧义占位符一律不开放",
                        &[&ch.to_string(), &(pos + 1).to_string()],
                    );
                    return t_int();
                }
            };
            let need = specs
                .iter()
                .filter(|s| matches!(s, fmt_spec::FmtPart::Arg { .. }))
                .count();
            let have = args.len() - 2; // 不含 Writer 和格式串本身
            if need != have {
                self.err(
                    "E4032",
                    &e.tok,
                    "文稿 11.2",
                    "格式串里有 {0} 个占位符，但实参有 {1} 个（不含 Writer 和格式串本身）",
                    &[&need.to_string(), &have.to_string()],
                );
            }
            let mut ai = 2;
            for sp in &specs {
                if let fmt_spec::FmtPart::Arg { spec, prec } = sp {
                    if ai >= args.len() {
                        break;
                    }
                    let a = &args[ai];
                    ai += 1;
                    let t = self.ty_of(a.k.expr.id).unwrap_or_else(t_object);
                    let ok = match spec {
                        'd' => matches!(&*t, TyS::Int(..)),
                        'f' => matches!(&*t, TyS::Float | TyS::Decimal),
                        's' => matches!(&*t, TyS::Str),
                        't' => matches!(&*t, TyS::Bool),
                        // `%v` 与 print 实参白名单一致（含可空：null 显示为 null）
                        'v' => {
                            !matches!(&*t, TyS::Object | TyS::Void)
                                && (crate::types::interp_supported(&t) || self.implements_printable(&t))
                        }
                        _ => true,
                    };
                    if !ok {
                        self.err(
                            "E4032",
                            &a.tok,
                            "文稿 11.2",
                            "占位符 `%{0}` 与实参类型 `{1}` 不匹配（`%d`=整数, `%f`=小数, `%s`=字符串, `%t`=布尔, `%v`=任意可打印值；可空值请用 `%v` 或先判空）",
                            &[&spec.to_string(), &self.ts(&t)],
                        );
                    }
                    if prec.is_some() && *spec != 'f' {
                        self.err(
                            "E4032",
                            &a.tok,
                            "文稿 11.2",
                            "`%.N` 精度只支持 `%f`，不支持 `%{0}`（与插值 `{x:.N}` 同规则）",
                            &[&spec.to_string()],
                        );
                    }
                    self.sl(a.k.expr.id).interp_arg = true;
                }
            }
            return t_int();
        }
        // ---- fmt.errorf ----
        if name == "errorf" {
            // 第 0 个实参是格式字符串，其余为占位符实参；返回 error
            self.sl(e.id).mkind = Some("module");
            if args.is_empty() {
                self.err(
                    "E4031",
                    &e.tok,
                    "文稿 11.2",
                    "`fmt.errorf` 至少需要 1 个实参（格式字符串）",
                    &[&name],
                );
                return t_error();
            }
            let fexpr = &args[0].k.expr;
            let fmt_str: String = match &fexpr.k {
                Expr::StrLit { parts } if parts.iter().all(|p| matches!(p, ast::SPart::Text(_))) => parts
                    .iter()
                    .map(|p| match p {
                        ast::SPart::Text(t) => t.clone(),
                        _ => String::new(),
                    })
                    .collect(),
                _ => {
                    self.err(
                        "E4032",
                        &fexpr.tok,
                        "文稿 11.2",
                        "`fmt.errorf` 的格式串必须是纯字符串字面量（不含 `{...}` 插值），才能在编译期核对占位符；得到 {1}",
                        &[&name, &self.ts(&self.ty_of(fexpr.id).unwrap_or_else(t_object))],
                    );
                    return t_error();
                }
            };
            let specs = match fmt_spec::parse(&fmt_str) {
                Ok(s) => s,
                Err((pos, ch)) => {
                    self.err(
                        "E4044",
                        &fexpr.tok,
                        "文稿 11.2",
                        "不支持的格式占位符 `%{0}`（格式串中第 {1} 个字符处）；支持 `%%` `%d` `%f` `%.Nf` `%s` `%t` `%v`——`%n` / `%x` 等危险或歧义占位符一律不开放",
                        &[&ch.to_string(), &(pos + 1).to_string()],
                    );
                    return t_error();
                }
            };
            let need = specs
                .iter()
                .filter(|s| matches!(s, fmt_spec::FmtPart::Arg { .. }))
                .count();
            let have = args.len() - 1; // 不含格式串本身
            if need != have {
                self.err(
                    "E4032",
                    &e.tok,
                    "文稿 11.2",
                    "格式串里有 {0} 个占位符，但实参有 {1} 个（不含格式串本身）",
                    &[&need.to_string(), &have.to_string()],
                );
            }
            let mut ai = 1;
            for sp in &specs {
                if let fmt_spec::FmtPart::Arg { spec, prec } = sp {
                    if ai >= args.len() {
                        break;
                    }
                    let a = &args[ai];
                    ai += 1;
                    let t = self.ty_of(a.k.expr.id).unwrap_or_else(t_object);
                    let ok = match spec {
                        'd' => matches!(&*t, TyS::Int(..)),
                        'f' => matches!(&*t, TyS::Float | TyS::Decimal),
                        's' => matches!(&*t, TyS::Str),
                        't' => matches!(&*t, TyS::Bool),
                        'v' => {
                            !matches!(&*t, TyS::Object | TyS::Void)
                                && (crate::types::interp_supported(&t) || self.implements_printable(&t))
                        }
                        _ => true,
                    };
                    if !ok {
                        self.err(
                            "E4032",
                            &a.tok,
                            "文稿 11.2",
                            "占位符 `%{0}` 与实参类型 `{1}` 不匹配（`%d`=整数, `%f`=小数, `%s`=字符串, `%t`=布尔, `%v`=任意可打印值；可空值请用 `%v` 或先判空）",
                            &[&spec.to_string(), &self.ts(&t)],
                        );
                    }
                    if prec.is_some() && *spec != 'f' {
                        self.err(
                            "E4032",
                            &a.tok,
                            "文稿 11.2",
                            "`%.N` 精度只支持 `%f`，不支持 `%{0}`（与插值 `{x:.N}` 同规则）",
                            &[&spec.to_string()],
                        );
                    }
                    self.sl(a.k.expr.id).interp_arg = true;
                }
            }
            return t_error();
        }
        // ---- fmt.scanf ----
        if name == "scanf" {
            // 从 stdin 按格式读取，返回读取的项数；格式串必须是纯字符串字面量
            self.sl(e.id).mkind = Some("module");
            if args.is_empty() {
                self.err(
                    "E4031",
                    &e.tok,
                    "文稿 11.2",
                    "`fmt.scanf` 至少需要 1 个实参（格式字符串）",
                    &[&name],
                );
                return t_int();
            }
            let fexpr = &args[0].k.expr;
            let _fmt_str: String = match &fexpr.k {
                Expr::StrLit { parts } if parts.iter().all(|p| matches!(p, ast::SPart::Text(_))) => parts
                    .iter()
                    .map(|p| match p {
                        ast::SPart::Text(t) => t.clone(),
                        _ => String::new(),
                    })
                    .collect(),
                _ => {
                    self.err(
                        "E4032",
                        &fexpr.tok,
                        "文稿 11.2",
                        "`fmt.scanf` 的格式串必须是纯字符串字面量；得到 {1}",
                        &[&name, &self.ts(&self.ty_of(fexpr.id).unwrap_or_else(t_object))],
                    );
                    return t_int();
                }
            };
            // Scanf 的实参必须是可引用的左值（变量），用于写回读取结果
            for (_i, a) in args.iter().enumerate().skip(1) {
                let t = self.ty_of(a.k.expr.id).unwrap_or_else(t_object);
                if !matches!(&*t, TyS::Int(..) | TyS::Float | TyS::Str) {
                    self.err(
                        "E4032",
                        &a.tok,
                        "文稿 11.2",
                        "`fmt.scanf` 实参仅支持 int / float / string 类型，得到 {0}",
                        &[&self.ts(&t)],
                    );
                }
            }
            return t_int();
        }
        // ---- fmt.printf / fmt.sprintf ----
        if name == "printf" || name == "sprintf" {
            self.sl(e.id).mkind = Some("module");
            if args.is_empty() {
                self.err(
                    "E4031",
                    &e.tok,
                    "文稿 11.2",
                    "`fmt.{0}` 至少需要 1 个实参（格式字符串）",
                    &[&name],
                );
                return if name == "sprintf" { t_string() } else { t_void() };
            }
        }
        let fexpr = &args[0].k.expr;
        let fmt_str: String = match &fexpr.k {
            Expr::StrLit { parts } if parts.iter().all(|p| matches!(p, ast::SPart::Text(_))) => parts
                .iter()
                .map(|p| match p {
                    ast::SPart::Text(t) => t.clone(),
                    _ => String::new(),
                })
                .collect(),
            _ => {
                self.err(
                    "E4032",
                    &fexpr.tok,
                    "文稿 11.2",
                    "`fmt.{0}` 的格式串必须是纯字符串字面量（不含 `{...}` 插值），才能在编译期核对占位符；得到 {1}",
                    &[&name, &self.ts(&self.ty_of(fexpr.id).unwrap_or_else(t_object))],
                );
                // 格式串都不是字面量，后面的个数/类型核对没有意义——一处误用只报一条
                return if name == "sprintf" { t_string() } else { t_void() };
            }
        };
        let specs = match fmt_spec::parse(&fmt_str) {
            Ok(s) => s,
            Err((pos, ch)) => {
                self.err(
                    "E4044",
                    &fexpr.tok,
                    "文稿 11.2",
                    "不支持的格式占位符 `%{0}`（格式串中第 {1} 个字符处）；支持 `%%` `%d` `%f` `%.Nf` `%s` `%t` `%v`——`%n` / `%x` 等危险或歧义占位符一律不开放",
                    &[&ch.to_string(), &(pos + 1).to_string()],
                );
                return if name == "sprintf" { t_string() } else { t_void() };
            }
        };
        let need = specs
            .iter()
            .filter(|s| matches!(s, fmt_spec::FmtPart::Arg { .. }))
            .count();
        let have = args.len() - 1;
        if need != have {
            self.err(
                "E4032",
                &e.tok,
                "文稿 11.2",
                "格式串里有 {0} 个占位符，但实参有 {1} 个（不含格式串本身）",
                &[&need.to_string(), &have.to_string()],
            );
        }
        let mut ai = 1;
        for sp in &specs {
            if let fmt_spec::FmtPart::Arg { spec, prec } = sp {
                if ai >= args.len() {
                    break;
                }
                let a = &args[ai];
                ai += 1;
                let t = self.ty_of(a.k.expr.id).unwrap_or_else(t_object);
                let ok = match spec {
                    'd' => matches!(&*t, TyS::Int(..)),
                    'f' => matches!(&*t, TyS::Float | TyS::Decimal),
                    's' => matches!(&*t, TyS::Str),
                    't' => matches!(&*t, TyS::Bool),
                    // `%v` 与 print 实参白名单一致（含可空：null 显示为 null）
                    'v' => {
                        !matches!(&*t, TyS::Object | TyS::Void)
                            && (crate::types::interp_supported(&t) || self.implements_printable(&t))
                    }
                    _ => true,
                };
                if !ok {
                    self.err(
                        "E4032",
                        &a.tok,
                        "文稿 11.2",
                        "占位符 `%{0}` 与实参类型 `{1}` 不匹配（`%d`=整数, `%f`=小数, `%s`=字符串, `%t`=布尔, `%v`=任意可打印值；可空值请用 `%v` 或先判空）",
                        &[&spec.to_string(), &self.ts(&t)],
                    );
                }
                if prec.is_some() && *spec != 'f' {
                    self.err(
                        "E4032",
                        &a.tok,
                        "文稿 11.2",
                        "`%.N` 精度只支持 `%f`，不支持 `%{0}`（与插值 `{x:.N}` 同规则）",
                        &[&spec.to_string()],
                    );
                }
                self.sl(a.k.expr.id).interp_arg = true;
            }
        }
        if name == "sprintf" { t_string() } else { t_void() }
    }

    // ------------------------------------------------------ 用户模块（文稿 9.2）

    /// 具名导入白名单校验；不通过时报 E3030。
    fn user_export_gate(&mut self, e: &ast::EPtr, view: &str, name: &str) -> bool {
        if self.export_allowed(view, name) {
            return true;
        }
        // 报错用 import 原文（短名视图下 `http` 其实来自 `import net.http`）
        let src = self.view_display(view);
        self.err("E3030", &e.tok, "文稿 9.2", "`{0}` 不在 `import {1}.{{...}}` 的具名导入清单里", &[&name, &src]);
        false
    }

    /// 用户模块的成员访问（非调用）：`mod.CONST` / `mod.Type`。
    fn user_mod_member(&mut self, e: &ast::EPtr, view: &str, canon: &str, name: &str) -> Ty {
        // 点号模块路径下钻：`import net.http` 后，`net.http` 整体是一个视图，
        // 继续返回 ModuleT 让外层 `.get()` 在完整视图上分派
        let full = format!("{}.{}", view, name);
        // `net.http.server.xxx`：`net` / `net.http` 都不是模块本身，只是已导入视图的前缀，
        // 所以按"前缀"判定而不是精确匹配，否则 3 段以上的模块路径会在这里断掉
        let is_view = {
            let pref = format!("{}.", full);
            self.active_views.contains_key(&full)
                || self.active_views.keys().any(|v| v.starts_with(&pref))
        };
        if is_view {
            self.sl(e.id).res = Some(Res::Module(full.clone()));
            return Rc::new(TyS::ModuleT(full));
        }
        if !self.user_export_gate(e, view, name) {
            return t_object();
        }
        let sym = self
            .module_exports
            .get(canon)
            .and_then(|m| m.get(name))
            .cloned();
        match sym {
            Some(ExportSym::Const) => {
                let reg = format!("{}__{}", canon, name);
                match self.consts.get(&reg).cloned() {
                    Some(c) => {
                        self.sl(e.id).res = Some(Res::Const(c.clone()));
                        let t = c.ty.borrow().clone();
                        t
                    }
                    None => t_object(),
                }
            }
            Some(ExportSym::Type(d)) => {
                let tname = self.typedefs[d as usize].name.clone();
                self.sl(e.id).res = Some(Res::Type(d));
                Rc::new(TyS::Meta(tname))
            }
            Some(ExportSym::Func(f)) => {
                // 函数引用（不加括号）→ 函数值（文稿 4.1）
                self.sl(e.id).res = Some(Res::Func(f));
                let fi = &self.funcs[f];
                t_fn_va(
                    fi.params.iter().map(|p| p.1.clone()).collect(),
                    fi.ret.clone(),
                    fi.varargs && !fi.varargs_pack,
                )
            }
            None => {
                // 回退到 codegen 内建模块签名：time.parse 等
                // canon 可能是 "std.time"（标准库多段名），需去掉 "std." 前缀后匹配 module_sig。
                let sig_mod = canon.strip_prefix("std.").unwrap_or(canon);
                if let Some((_ptypes, ret)) = super::module_sig(sig_mod, &name) {
                    self.sl(e.id).mkind = Some("module");
                    self.sl(e.id).ckind = Some("module");
                    self.sl(e.id).bname = Some(sig_mod.to_string());
                    return ret;
                }
                self.err("E3030", &e.tok, "文稿 9.1", "模块 `{0}` 没有公开成员 `{1}`（文件内符号默认私有，导出需写 `public`）", &[&view, &name]);
                t_object()
            }
        }
    }

    /// 用户模块的调用：`mod.f(...)` 函数调用 / `mod.Ctor(...)` 构造。
    fn user_mod_call(
        &mut self,
        e: &ast::EPtr,
        args: &[ast::N<ast::Arg>],
        view: &str,
        canon: &str,
    ) -> Ty {
        let name = match &e.k {
            Expr::MethodCall { name, .. } => name.clone(),
            _ => unreachable!(),
        };
        if !self.user_export_gate(e, view, &name) {
            return t_object();
        }
        let sym = self
            .module_exports
            .get(canon)
            .and_then(|m| m.get(&name))
            .cloned();
        // codegen 按 mkind=="module" 路由到 module_call，再按 ckind 生成 func/ctor
        self.sl(e.id).mkind = Some("module");
        match sym {
            Some(ExportSym::Func(f)) => self.call_func(e, f, args, &[]),
            Some(ExportSym::Type(d)) => self.conversion_named(e, args, Some(d), None),
            Some(ExportSym::Const) => {
                self.err("E3003", &e.tok, "文稿 9.2", "`{0}.{1}` 是常量，不可调用", &[&view, &name]);
                t_object()
            }
            None => {
                // 回退到 codegen 内建模块签名：time.parse 等
                // canon 可能是 "std.time"（标准库多段名），需去掉 "std." 前缀后匹配 module_sig。
                let sig_mod = canon.strip_prefix("std.").unwrap_or(canon);
                if let Some((_ptypes, ret)) = super::module_sig(sig_mod, &name) {
                    self.sl(e.id).mkind = Some("module");
                    self.sl(e.id).ckind = Some("module");
                    self.sl(e.id).bname = Some(sig_mod.to_string());
                    return ret;
                }
                self.err("E3030", &e.tok, "文稿 9.1", "模块 `{0}` 没有公开成员 `{1}`（文件内符号默认私有，导出需写 `public`）", &[&view, &name]);
                t_object()
            }
        }
    }

    // ---------------------------------------------------------------- 内建方法

    fn intrinsic(
        &mut self,
        e: &ast::EPtr,
        args: &[ast::N<ast::Arg>],
        rt: &Ty,
    ) -> Option<Ty> {
        let name = match &e.k {
            Expr::MethodCall { name, .. } => name.clone(),
            _ => return None,
        };
        let _t = |k: TyS| -> Ty { Rc::new(k) };
        let table: Option<Vec<(&str, Vec<Ty>, Ty)>> = match &**rt {
            TyS::Str => Some(vec![
                ("len",  vec![], t_int()),
                ("byteLen",  vec![], t_int()),
                ("at",  vec![t_int()], t_nullable(t_string())),
                ("chars",  vec![], t_array(t_string(), None)),
                ("codepointAt",  vec![t_int()], t_nullable(t_int())),
                ("contains",  vec![t_string()], t_bool()),
                ("containsRune",  vec![t_int()], t_bool()),
                ("containsAny",  vec![t_string()], t_bool()),
                ("split",  vec![t_string()], t_array(t_string(), None)),
                // 子串查找：按 UTF-8 码点索引返回，未找到返回 -1
                ("indexOf",  vec![t_string()], t_int()),
                ("indexAny",  vec![t_string()], t_int()),
                ("lastIndexOf",  vec![t_string()], t_int()),
                ("lastIndexAny",  vec![t_string()], t_int()),
                ("count",  vec![t_string()], t_int()),
                ("toString",  vec![], t_string()),
                ("trim",  vec![], t_string()),
                ("trimLeft",  vec![t_string()], t_string()),
                ("trimRight",  vec![t_string()], t_string()),
                ("trimPrefix",  vec![t_string()], t_string()),
                ("trimSuffix",  vec![t_string()], t_string()),
                // C# 风格字符串截取（按码点，安全处理越界）
                ("left",  vec![t_int()], t_string()),
                ("right",  vec![t_int()], t_string()),
                ("mid",  vec![t_int(), t_int()], t_string()),
                // 大小写转换、前后缀判断、连接/替换/重复
                ("upper",  vec![], t_string()),
                ("lower",  vec![], t_string()),
                ("startsWith",  vec![t_string()], t_bool()),
                ("endsWith",  vec![t_string()], t_bool()),
                ("equalFold",  vec![t_string()], t_bool()),
                ("splitN",  vec![t_string(), t_int()], t_array(t_string(), None)),
                ("splitAfter",  vec![t_string()], t_array(t_string(), None)),
                ("title",  vec![], t_string()),
                ("map",  vec![t_fn(vec![t_int()], t_int())], t_string()),
                ("join",  vec![t_array(t_string(), None)], t_string()),
                ("replace",  vec![t_string(), t_string()], t_string()),
                ("repeat",  vec![t_int()], t_string()),
                // 字符属性判断（对标 C <ctype.h>）
                ("isDigit",  vec![], t_bool()),
                ("isAlpha",  vec![], t_bool()),
                ("isSpace",  vec![], t_bool()),
                ("isLower",  vec![], t_bool()),
                ("isUpper",  vec![], t_bool()),
                ("isAlnum",  vec![], t_bool()),
            ]),
            TyS::Array(elem, _) => {
                let el = elem.clone();
                Some(vec![
                    ("len",  vec![], t_int()),
                    ("push",  vec![el.clone()], t_void()),
                    ("pop",  vec![], el.clone()),
                    ("remove",  vec![t_int()], t_void()),
                    /* 删除索引 [i, j) 范围内的元素，对标 Go slices.Delete */
                    ("delete",  vec![t_int(), t_int()], t_void()),
                    ("clear",  vec![], t_void()),
                    ("at",  vec![t_int()], t_nullable(el.clone())),
                    ("contains",  vec![el.clone()], t_bool()),
                    ("index",  vec![el.clone()], t_int()),
                    ("sort",  vec![t_fn(vec![el.clone(), el.clone()], t_int())], t_void()),
                    ("sort",  vec![], t_void()),
                    ("reverse",  vec![], t_void()),
                    /* 深拷贝返回独立副本（对标 clone 语义，原数组不受影响） */
                    ("clone",  vec![], t_array(el.clone(), None)),
                    /* 在索引 i 处插入元素 v，后续元素后移 */
                    ("insert",  vec![t_int(), el.clone()], t_void()),
                    /* 用指定值 v 填充所有元素 */
                    ("fill",  vec![el.clone()], t_void()),
                    /* 调整长度为 n，不足时零初始化，超出时截断 */
                    ("resize",  vec![t_int()], t_void()),
                    /* 数组合并：将另一个同类型数组的所有元素追加到末尾 */
                    ("merge",  vec![t_array(el.clone(), None)], t_void()),
                    /* int[]/float[] 聚合：求最小值 */
                    ("min",  vec![], el.clone()),
                    /* int[]/float[] 聚合：求最大值 */
                    ("max",  vec![], el.clone()),
                    /* int[]/float[] 聚合：求和 */
                    ("sum",  vec![], el.clone()),
                    ("toString",  vec![], t_string()),
                ])
            }
            TyS::Map(k, v) => {
                let (k1, v1) = (k.clone(), v.clone());
                Some(vec![
                    ("len",  vec![], t_int()),
                    ("get",  vec![k1.clone()], t_nullable(v1.clone())),
                    ("keys",  vec![], t_array(k1.clone(), None)),
                    ("remove",  vec![k1.clone()], t_void()),
                    ("has",  vec![k1.clone()], t_bool()),
                    ("clear",  vec![], t_void()),
                ])
            }
            TyS::Decimal => Some(vec![
                (
                    "round",
                    vec![t_int(), t_named(DefId::Name("Rounding"), Vec::new())],
                    t_decimal(),
                ),
                (
                    "divide",
                    vec![
                        t_decimal(),
                        t_int(),
                        t_named(DefId::Name("Rounding"), Vec::new()),
                    ],
                    t_decimal(),
                ),
                // 将 decimal 截断为整数，v 为目标整数位宽（8/16/32），
                // 对应 C：ax_narrow(ax_dec_to_i64(d, ...), (int)v, 1, ...)
                ("truncate",  vec![t_int()], t_int()),
                ("toString",  vec![], t_string()),
            ]),
            TyS::Int(..) | TyS::Float => {
                let camel = camel_member(&name);
                if name == "toString" || camel == "toString" {
                    Some(vec![("toString",  vec![], t_string())])
                } else if (name == "wrappingAdd" || camel == "wrappingAdd") && matches!(&**rt, TyS::Int(..)) {
                    Some(vec![("wrappingAdd",  vec![rt.clone()], rt.clone())])
                } else if (name == "round" || camel == "round") && matches!(&**rt, TyS::Float) {
                    Some(vec![("round",  vec![t_int()], t_float())])
                } else if name == "divide" || camel == "divide" {
                    Some(vec![("divide",  vec![rt.clone()], rt.clone())])
                } else {
                    None
                }
            }
            TyS::Bool | TyS::Enum(..) => {
                let camel = camel_member(&name);
                if name == "toString" || camel == "toString" {
                    Some(vec![("toString",  vec![], t_string())])
                } else {
                    None
                }
            }
            TyS::Named(DefId::Name("Rounding"), _) => None,
            TyS::Range => Some(vec![
                ("step",  vec![t_int()], t_range()),
            ]),
            TyS::Named(DefId::Name("time"), _) => Some(vec![
                ("unixMs",  vec![], t_int()),
                ("toString",  vec![], t_string()),
                ("format",  vec![t_string()], t_string()),
                ("after",  vec![t_named(DefId::Name("time"), Vec::new())], t_bool()),
                ("before",  vec![t_named(DefId::Name("time"), Vec::new())], t_bool()),
                ("equal",  vec![t_named(DefId::Name("time"), Vec::new())], t_bool()),
                ("compare",  vec![t_named(DefId::Name("time"), Vec::new())], t_int()),
                ("sub",  vec![t_named(DefId::Name("time"), Vec::new())], t_int()),
                ("add",  vec![t_int()], t_named(DefId::Name("time"), Vec::new())),
                ("round",  vec![t_int()], t_named(DefId::Name("time"), Vec::new())),
                ("truncate",  vec![t_int()], t_named(DefId::Name("time"), Vec::new())),
            ]),
            TyS::Named(DefId::Name("thread"), _) => Some(vec![
                ("join",  vec![], t_void()),
            ]),
            TyS::Named(DefId::Name("queue"), args) => {
                let elem = args.first().cloned().unwrap_or_else(t_object);
                Some(vec![
                    ("push",  vec![elem.clone()], t_void()),
                    ("pop",  vec![], t_nullable(elem.clone())),
                    ("tryPop",  vec![], t_nullable(elem.clone())),
                    ("close",  vec![], t_void()),
                ])
            }
            /* ---------------- sync 模块内建类型方法（对标 Go sync，P2） ---------------- */
            TyS::Named(DefId::Name("Mutex"), _) => Some(vec![
                ("lock",  vec![], t_void()),
                ("unlock",  vec![], t_void()),
            ]),
            TyS::Named(DefId::Name("RWMutex"), _) => Some(vec![
                ("lock",  vec![], t_void()),
                ("unlock",  vec![], t_void()),
                ("rLock",  vec![], t_void()),
                ("runlock",  vec![], t_void()),
            ]),
            TyS::Named(DefId::Name("WaitGroup"), _) => Some(vec![
                ("add",  vec![t_int()], t_void()),
                ("done",  vec![], t_void()),
                ("wait",  vec![], t_void()),
            ]),
            TyS::Named(DefId::Name("Once"), _) => Some(vec![
                ("do",  vec![], t_void()),
            ]),
            TyS::Named(DefId::Name("Semaphore"), _) => Some(vec![
                ("init",  vec![t_int()], t_void()),
                ("acquire",  vec![], t_void()),
                ("tryAcquire",  vec![], t_bool()),
                ("release",  vec![], t_void()),
            ]),
            TyS::Named(DefId::Name("Channel"), _) => Some(vec![
                ("init",  vec![t_int()], t_void()),
                ("send",  vec![t_int()], t_bool()),
                ("trySend",  vec![t_int()], t_bool()),
                ("receive",  vec![], t_int()),
                ("close",  vec![], t_void()),
                ("closed",  vec![], t_bool()),
                ("len",  vec![], t_int()),
                ("cap",  vec![], t_int()),
            ]),
            // sync 内建句柄类型是通过 typedefs 注册的 struct，类型为 TyS::Named(DefId::Id(id), _)
            // 而非 DefId::Name，因此在此单独按 typedef 名称匹配。
            TyS::Named(DefId::Id(id), _) => {
                let td = self.typedefs.get(*id as usize);
                match td.map(|d| d.name.as_str()) {
                    Some("Mutex") => Some(vec![
                        ("lock",  vec![], t_void()),
                        ("unlock",  vec![], t_void()),
                    ]),
                    Some("RWMutex") => Some(vec![
                        ("lock",  vec![], t_void()),
                        ("unlock",  vec![], t_void()),
                        ("rLock",  vec![], t_void()),
                        ("runlock",  vec![], t_void()),
                    ]),
                    Some("WaitGroup") => Some(vec![
                        ("add",  vec![t_int()], t_void()),
                        ("done",  vec![], t_void()),
                        ("wait",  vec![], t_void()),
                    ]),
                    Some("Once") => Some(vec![("do",  vec![], t_void())]),
                    Some("Semaphore") => Some(vec![
                        ("init",  vec![t_int()], t_void()),
                        ("acquire",  vec![], t_void()),
                        ("tryAcquire",  vec![], t_bool()),
                        ("release",  vec![], t_void()),
                    ]),
                    Some("Channel") => Some(vec![
                        ("init",  vec![t_int()], t_void()),
                        ("send",  vec![t_int()], t_bool()),
                        ("trySend",  vec![t_int()], t_bool()),
                        ("receive",  vec![], t_int()),
                        ("close",  vec![], t_void()),
                        ("closed",  vec![], t_bool()),
                        ("len",  vec![], t_int()),
                        ("cap",  vec![], t_int()),
                    ]),
                    _ => None,
                }
            }
            _ => None,
        };
        let table = match table {
            Some(t) => t,
            None => return None,
        };
        // 用户调用 camelCase（如 toString / after），intrinsic 表用 camelCase（toString / after）。
        // 先尝试精确匹配，再尝试把用户名转 camelCase 后匹配。
        let camel = camel_member(&name);
        let sig = table.into_iter()
            .find(|(n, ptypes, _)| (*n == name || *n == camel) && ptypes.len() == args.len());
        let (_, ptypes, ret) = match sig {
            Some(s) => s,
            None => return None,
        };
        Some(self._intr(e, args, rt, &ptypes, &ret))
    }

    fn _intr(
        &mut self,
        e: &ast::EPtr,
        args: &[ast::N<ast::Arg>],
        rt: &Ty,
        ptypes: &[Ty],
        ret: &Ty,
    ) -> Ty {
        let name = match &e.k {
            Expr::MethodCall { name, .. } => name.clone(),
            _ => unreachable!(),
        };
        self.check_call_args(args, Some(ptypes), None, e.id);
        if args.len() != ptypes.len() {
            self.err("E4031", &e.tok, "N-20", "`{0}` 需要 {1} 个实参，得到 {2}", &[&name, &ptypes.len(), &args.len()]);
        }
        {
            let s = self.sl(e.id);
            s.mkind = Some("intrinsic");
            s.recv_ty = Some(rt.clone());
        }
        // 遍历期修改长度
        let tgt = self.iter_targets.last().cloned();
        if let Some(tg) = tgt {
            if matches!(name.as_str(), "push" | "pop" | "remove" | "clear") {
                if let Expr::Path { segs, .. } = &e.k {
                    if segs[0] == tg {
                        self.err("E4026", &e.tok, "文稿 5.2", "不能在遍历 `{0}` 期间修改它的长度（`{1}`）", &[&tg, &name]);
                    }
                } else if let Expr::MethodCall { recv, .. } = &e.k {
                    if let Expr::Path { segs, .. } = &recv.k {
                        if segs[0] == tg {
                            self.err("E4026", &e.tok, "文稿 5.2", "不能在遍历 `{0}` 期间修改它的长度（`{1}`）", &[&tg, &name]);
                        }
                    }
                }
            }
        }
        if name == "Push" && !args.is_empty() {
            self.take(&args[0].k.expr);
        }
        ret.clone()
    }

    // ---------------------------------------------------------------- match

    pub fn check_match(
        &mut self,
        mid: u32,
        tok: &crate::frontend::lexer::Tok,
        n: &ast::MatchNode,
        is_expr: bool,
    ) {
        let st = match &n.scrutinee {
            Some(s) => self.check_expr(s, None),
            None => t_bool(), // 无表达式 match：视为 bool 条件链，不检查判断表达式类型
        };
        self.sl(mid).scrut_ty = Some(st.clone());

        // 是否为类型 match：任意一臂含 Pat::Type
        let is_type_match = n
            .arms
            .iter()
            .any(|arm| arm.pats.iter().any(|pat| matches!(&pat.k, ast::Pat::Type { .. })));

        // 类型 match：判断表达式必须是 object 或 类/具名类型
        if is_type_match {
            if n.scrutinee.is_none() {
                self.err(
                    "E4028",
                    tok,
                    "文稿 5.4",
                    "类型 `match` 需要一个 object/类 类型的判断表达式",
                    &[],
                );
            } else if !matches!(&*st, TyS::Object | TyS::Named(..) | TyS::Union(_)) {
                self.err(
                    "E4028",
                    tok,
                    "文稿 5.4",
                    "类型 `match` 的判断表达式必须是 object、类或联合类型，得到 {0}",
                    &[&self.ts(&st)],
                );
            }
        } else if n.scrutinee.is_some() {
            // 值 match：int/string/bool/enum/result/struct/tuple（struct/tuple 走解构模式）
            let supported = matches!(
                &*st,
                TyS::Int(..) | TyS::Str | TyS::Bool | TyS::Enum(..) | TyS::Result(_)
                    | TyS::Named(..) | TyS::Tuple(_)
            );
            if !supported {
                self.err(
                    "E4028",
                    tok,
                    "文稿 5.4",
                    "`match` 的判断表达式必须是 int/string/bool/enum/result，得到 {0}",
                    &[&self.ts(&st)],
                );
            }
        }

        let mut seen_case_vals: Vec<String> = Vec::new();
        let mut seen_enum_variants: HashSet<String> = HashSet::new();
        let mut has_default = false;
        let is_c_match = matches!(&*st, TyS::Int(..) | TyS::Enum(..));
        // 表达式 match：收集每个臂体的值类型，用于推断统一返回类型
        let mut arm_tys: Vec<Ty> = Vec::new();
        for arm in &n.arms {
            self.push_scope();
            if arm.pats.is_empty() {
                // _ 分支
                if has_default {
                    self.err(
                        "E4029",
                        &arm.tok,
                        "文稿 5.4",
                        "`match` 不能有多个 `_` 分支",
                        &[],
                    );
                }
                has_default = true;
            } else if is_type_match {
                // 类型 match：每个 pat 应为 Pat::Type，匹配运行时 tag，可选绑定变量
                for pat in &arm.pats {
                    match &pat.k {
                        ast::Pat::Type { ty, bind } => {
                            let arm_ty = self.resolve_type(ty);
                            self.sl(pat.id).ty = Some(arm_ty.clone()); // 供 codegen 读取 tag/C 类型
                            // 多值类型 case 不能带绑定变量：codegen 仅在单绑定时生成解包，
                            // 多值带绑定会产生不对称行为，统一禁止。
                            if arm.pats.len() > 1 && !bind.is_empty() {
                                self.err(
                                    "E4030",
                                    &pat.tok,
                                    "文稿 5.4",
                                    "多值类型 `case` 不能带绑定变量：{0}",
                                    &[&bind],
                                );
                            }
                            if !bind.is_empty() {
                                let _ = self.declare(bind, arm_ty.clone(), false, &pat.tok);
                            }
                        }
                        ast::Pat::Lit { .. } => {
                            self.err(
                                "E4030",
                                &pat.tok,
                                "文稿 5.4",
                                "类型 `match` 的 `case` 不能是值，应写为 `case 类型名 绑定变量:`",
                                &[],
                            );
                        }
                        _ => {
                            self.err(
                                "E4032",
                                &pat.tok,
                                "文稿 5.4",
                                "`case` 后只能是表达式或类型名",
                                &[],
                            );
                        }
                    }
                }
            } else {
                // 值 match：每个 pat 为 Pat::Lit（值）或 Pat::Enum（enum 变体）
                for pat in &arm.pats {
                    match &pat.k {
                        ast::Pat::Lit { expr } => {
                            // 检查 case 值与 scrutinee 类型匹配
                            let lit_ty = self.check_expr(expr, Some(&st));
                            if n.scrutinee.is_none() {
                                // 无表达式 match：case 条件必须是 bool
                                if !matches!(&*lit_ty, TyS::Never | TyS::Void)
                                    && !matches!(&*lit_ty, TyS::Bool)
                                {
                                    self.err(
                                        "E4030",
                                        &pat.tok,
                                        "文稿 5.4",
                                        "无表达式 `match` 的 `case` 条件必须是 bool，得到 {0}",
                                        &[&self.ts(&lit_ty)],
                                    );
                                }
                            } else if !matches!(&*lit_ty, TyS::Never | TyS::Void)
                                && *lit_ty != *st
                            {
                                self.err(
                                    "E4030",
                                    &pat.tok,
                                    "文稿 5.4",
                                    "`case` 值类型与 `match` 判断表达式不匹配：{0} vs {1}",
                                    &[&self.ts(&lit_ty), &self.ts(&st)],
                                );
                            }
                            // 重复 case 值检查（仅对 int 字面量可比较时；非字面量表达式无法编译期比较，跳过）
                            if is_c_match {
                                if let ast::Expr::IntLit { value, .. } = &expr.k {
                                    let v = value.to_string();
                                    if seen_case_vals.contains(&v) {
                                        self.err(
                                            "E4031",
                                            &pat.tok,
                                            "文稿 5.4",
                                            "重复的 `case` 值：{0}",
                                            &[&v],
                                        );
                                    }
                                    seen_case_vals.push(v);
                                }
                            }
                            // enum 变体 case（如 `case Status.Pending:`）：check_expr 已把
                            // Path 解析为 enum 成员，enum_variant 槽位里记录了 (enum_id, variant)
                            if let TyS::Enum(enum_id) = &*lit_ty {
                                if let Some((d, variant)) = self.sl(expr.id).enum_variant.clone() {
                                    if *enum_id == d {
                                        let key = format!("{}#{}", d, variant);
                                        let enum_name = self.typedefs[d as usize].name.clone();
                                        if seen_enum_variants.contains(&key) {
                                            self.err(
                                                "E6006",
                                                &pat.tok,
                                                "文稿 5.4",
                                                "该分支不可达（`{0}.{1}` 已覆盖）",
                                                &[&enum_name, &variant],
                                            );
                                        }
                                        seen_enum_variants.insert(key);
                                    }
                                }
                            }
                        }
                        ast::Pat::Enum { ty, variant } => {
                            // enum 变体 case：`case Status.Pending:`
                            let name = ty.join(".");
                            let d = match self.lookup_type_name(&name, &pat.tok) {
                                Some(d) if self.typedefs[d as usize].kind == "enum" => d,
                                _ => {
                                    self.err(
                                        "E3003",
                                        &pat.tok,
                                        "N-18",
                                        "`{0}` 不是 enum",
                                        &[&name],
                                    );
                                    continue;
                                }
                            };
                            if !self.typedefs[d as usize].variants.contains(variant) {
                                self.err(
                                    "E3003",
                                    &pat.tok,
                                    "文稿 6.4",
                                    "enum `{0}` 没有成员 `{1}`",
                                    &[&name, variant],
                                );
                                continue;
                            }
                            // 判断表达式必须是同一 enum 类型
                            match &*st {
                                TyS::Enum(enum_id) => {
                                    if *enum_id != d {
                                        self.err(
                                            "E4001",
                                            &pat.tok,
                                            "文稿 5.4",
                                            "`case {0}.{1}` 与 `match` 判断表达式类型 {2} 不匹配",
                                            &[&name, variant, &self.ts(&st)],
                                        );
                                    }
                                }
                                _ => {
                                    self.err(
                                        "E4001",
                                        &pat.tok,
                                        "文稿 5.4",
                                        "`case {0}.{1}` 要求 `match` 判断表达式为 enum 类型，得到 {2}",
                                        &[&name, variant, &self.ts(&st)],
                                    );
                                }
                            }
                            // 记录已覆盖的变体（供穷尽性检查）
                            let key = format!("{}#{}", d, variant);
                            if seen_enum_variants.contains(&key) {
                                self.err(
                                    "E6006",
                                    &pat.tok,
                                    "文稿 5.4",
                                    "该分支不可达（`{0}.{1}` 已覆盖）",
                                    &[&name, variant],
                                );
                            }
                            seen_enum_variants.insert(key);
                        }
                        ast::Pat::Struct { .. } | ast::Pat::Tuple { .. } => {
                            // 结构体/元组解构模式：委派给 check_pattern 做类型与字段检查
                            let mut seen_variants: HashSet<String> = HashSet::new();
                            let mut seen_lits: HashSet<String> = HashSet::new();
                            self.check_pattern(pat, &st, &mut seen_variants, &mut seen_lits, has_default);
                        }
                        _ => {
                            self.err(
                                "E4032",
                                &pat.tok,
                                "文稿 5.4",
                                "`case` 后只能是表达式或类型名",
                                &[],
                            );
                        }
                    }
                }
            }
            // fallthrough 仅在 int/enum C match 路径允许（类型 match / 无表达式 / if 链均禁止）
            if arm.fallthrough && !is_c_match {
                self.err(
                    "E4040",
                    &arm.tok,
                    "文稿 5.4",
                    "`fallthrough` 只能用于 int/enum 类型的 `match` 分支",
                    &[],
                );
            }
            // 表达式 match：检查臂体块的最后一条表达式作为分支值
            if is_expr {
                if let Some(arm_val_ty) = self.check_match_arm_value(&arm.body, &arm.tok) {
                    arm_tys.push(arm_val_ty);
                }
            } else {
                // 语句 match：臂体是语句块，不产生表达式类型
                self.check_block(&arm.body, true);
            }
            self.pop_scope();
        }

        // enum 穷尽性检查：scrutinee 为 enum 且无 _ 时，所有变体必须被 case 覆盖
        if let TyS::Enum(enum_id) = &*st {
            if !has_default {
                let enum_name = self.typedefs[*enum_id as usize].name.clone();
                let variants = self.typedefs[*enum_id as usize].variants.clone();
                for variant in &variants {
                    let key = format!("{}#{}", enum_id, variant);
                    if !seen_enum_variants.contains(&key) {
                        self.err(
                            "E4046",
                            tok,
                            "文稿 5.4",
                            "enum `match` 缺少对变体 `{0}.{1}` 的分支（缺少 `_` 兜底）",
                            &[&enum_name, variant],
                        );
                    }
                }
            }
        }

        if is_expr {
            // 表达式 match：推断统一返回类型
            if arm_tys.is_empty() {
                self.err(
                    "E4041",
                    tok,
                    "文稿 5.4",
                    "表达式 `match` 至少需要一个 `case` 分支",
                    &[],
                );
            } else {
                let base_ty = &arm_tys[0];
                for (i, ty) in arm_tys.iter().enumerate().skip(1) {
                    if **ty != **base_ty {
                        self.err(
                            "E4042",
                            tok,
                            "文稿 5.4",
                            "表达式 `match` 第 {0} 个分支返回值类型不一致：{1} vs {2}",
                            &[
                                &format!("{}", i + 1),
                                &self.ts(base_ty),
                                &self.ts(ty),
                            ],
                        );
                    }
                }
                self.sl(mid).ty = Some(base_ty.clone());
            }
        } else {
            self.sl(mid).ty = Some(t_void());
        }
    }

    /// 表达式 match：检查臂体块的最后一条表达式，返回其类型（出错时已记录诊断，返回 None）
    fn check_match_arm_value(
        &mut self,
        body: &ast::Block,
        tok: &crate::frontend::lexer::Tok,
    ) -> Option<Ty> {
        if body.stmts.is_empty() {
            self.err(
                "E4043",
                tok,
                "文稿 5.4",
                "表达式 `match` 的 `case` 臂体不能为空，需以表达式结尾",
                &[],
            );
            return None;
        }
        let last = &body.stmts[body.stmts.len() - 1];
        match &last.k {
            ast::Stmt::Simple { op: None, incdec: None, rhs: None, lhs } => {
                // 纯表达式语句：检查其类型作为分支值
                Some(self.check_expr(lhs, None))
            }
            _ => {
                self.err(
                    "E4043",
                    tok,
                    "文稿 5.4",
                    "表达式 `match` 的 `case` 臂体须以单一表达式结尾（如 `=> { 10 }`）",
                    &[],
                );
                None
            }
        }
    }

    fn check_pattern(
        &mut self,
        p: &ast::N<ast::Pat>,
        st: &Ty,
        seen_variants: &mut HashSet<String>,
        seen_lits: &mut HashSet<String>,
        has_wild: bool,
    ) {
        match &p.k {
            ast::Pat::Wild => {}
            ast::Pat::Lit { expr } => {
                let exp = if matches!(&**st, TyS::Object) {
                    None
                } else {
                    Some(st.clone())
                };
                let t = self.check_expr(expr, exp.as_ref());
                if !matches!(&**st, TyS::Object) && t != *st {
                    let r = assignable(&t, st, self, false);
                    if matches!(r, AssignResult::No(_)) {
                        self.err("E4001", &expr.tok, "文稿 5.3", "模式类型 {0} 与 match 值 {1} 不一致", &[&self.ts(&t), &self.ts(st)]);
                    }
                }
                if let Some(v) = self.eval_const(expr) {
                    let key = py_repr(&v);
                    if seen_lits.contains(&key) {
                        self.err("E6006", &p.tok, "文稿 5.3", "该分支不可达（重复的字面量 {0}）", &[&key]);
                    }
                    seen_lits.insert(key);
                }
                if has_wild {
                    self.err("E6006", &p.tok, "文稿 5.3", "`_` 之后还有分支，不可达", &[]);
                }
            }
            ast::Pat::Range { lo, hi, .. } => {
                let exp = if matches!(&**st, TyS::Int(..)) {
                    Some(st.clone())
                } else {
                    None
                };
                self.check_expr(lo, exp.as_ref());
                self.check_expr(hi, exp.as_ref());
                if !is_int(st) {
                    self.err("E4001", &p.tok, "文稿 5.3", "区间模式只能用于 int", &[]);
                }
                let lov = self.eval_const(lo);
                let hiv = self.eval_const(hi);
                match (lov, hiv) {
                    (Some(ConstVal::Int(a)), Some(ConstVal::Int(b))) => {
                        if a > b {
                            self.err("E4001", &p.tok, "S-1", "区间模式下界大于上界", &[]);
                        }
                    }
                    _ => {
                        self.err("E4001", &p.tok, "S-1", "区间模式两端必须是常量", &[]);
                    }
                }
                if has_wild {
                    self.err("E6006", &p.tok, "文稿 5.3", "`_` 之后还有分支，不可达", &[]);
                }
            }
            ast::Pat::Enum { ty, variant } => {
                let name = ty.join(".");
                let d = match self.lookup_type_name(&name, &p.tok) {
                    Some(d) if self.typedefs[d as usize].kind == "enum" => d,
                    _ => {
                        self.err("E3003", &p.tok, "N-18", "`{0}` 不是 enum", &[&name]);
                        return;
                    }
                };
                if !self.typedefs[d as usize].variants.contains(variant) {
                    self.err("E3003", &p.tok, "文稿 6.4", "enum `{0}` 没有成员 `{1}`", &[&name, &variant]);
                    return;
                }
                let st_ok = match &**st {
                    TyS::Enum(id) => *id == d,
                    _ => false,
                };
                if !st_ok {
                    self.err("E4001", &p.tok, "文稿 5.3", "模式 `{0}.{1}` 与 match 值类型 {2} 不一致", &[&name, &variant, &self.ts(st)]);
                }
                let key = format!("{}#{}", d, variant);
                if seen_variants.contains(&key) {
                    self.err("E6006", &p.tok, "文稿 5.3", "该分支不可达（`{0}.{1}` 已覆盖）", &[&name, &variant]);
                }
                seen_variants.insert(key);
                if has_wild {
                    self.err("E6006", &p.tok, "文稿 5.3", "`_` 之后还有分支，不可达", &[]);
                }
            }
            ast::Pat::Result { is_ok, bind } => {
                if !matches!(&**st, TyS::Result(_)) {
                    self.err("E6004", &p.tok, "文稿 10.1", "`ok(...)`/`fail(...)` 模式只能用于 result，得到 {0}", &[&self.ts(st)]);
                    self.declare(bind, t_object(), false, &p.tok);
                    return;
                }
                let key = if *is_ok { "ok" } else { "fail" };
                if seen_variants.contains(key) {
                    self.err("E6006", &p.tok, "文稿 5.3", "该分支不可达（`{0}` 已覆盖）", &[&key]);
                }
                seen_variants.insert(key.to_string());
                if *is_ok {
                    let inner = match &**st {
                        TyS::Result(i) => i.clone(),
                        _ => unreachable!(),
                    };
                    self.declare(bind, inner, false, &p.tok);
                } else {
                    self.declare(bind, t_error(), false, &p.tok);
                }
                if has_wild {
                    self.err("E6006", &p.tok, "文稿 5.3", "`_` 之后还有分支，不可达", &[]);
                }
            }
            ast::Pat::Type { ty, bind } => {
                let t = self.resolve_type(ty);
                // 语义类型挂到模式节点上供 codegen 收窄用（存 resolved Ty 而非
                // AST 类型节点，后端无法直接用；诊断行为不受影响）
                self.sl(p.id).ty = Some(t.clone());
                if !matches!(
                    &*t,
                    TyS::Named(..)
                        | TyS::Bool
                        | TyS::Int(..)
                        | TyS::Float
                        | TyS::Decimal
                        | TyS::Str
                ) {
                    self.err("E4001", &p.tok, "文稿 5.3", "类型模式必须是 class 或标量类型", &[]);
                }
                if !matches!(&**st, TyS::Object | TyS::Named(..) | TyS::Union(_)) {
                    self.err("E4001", &p.tok, "文稿 5.3", "类型模式只能用于 object、类引用或联合类型，得到 {0}", &[&self.ts(st)]);
                }
                if let TyS::Named(DefId::Id(id), _) = &*t {
                    if let Some(d) = self.typedefs.get(*id as usize) {
                        if d.kind == "interface" {
                            self.err("E4001", &p.tok, "文稿 5.3", "类型模式不能是 interface（用具体类）", &[]);
                        }
                    }
                }
                self.declare(bind, t, false, &p.tok);
                if has_wild {
                    self.err("E6006", &p.tok, "文稿 5.3", "`_` 之后还有分支，不可达", &[]);
                }
            }
            ast::Pat::Bind { name } => {
                if self.lookup_type_name(name, &p.tok).is_some() {
                    self.err("E6005", &p.tok, "G-11", "类型模式缺少绑定名（写 `{0} x`）", &[&name]);
                    return;
                }
                self.declare(name, st.clone(), false, &p.tok);
            }
            ast::Pat::Struct { ty, fields } => {
                let name = ty.join(".");
                let d = match self.lookup_type_name(&name, &p.tok) {
                    Some(d) if self.typedefs[d as usize].kind == "class"
                        || self.typedefs[d as usize].kind == "struct" => d,
                    _ => {
                        self.err("E3003", &p.tok, "N-18", "`{0}` 不是 class 或 struct", &[&name]);
                        return;
                    }
                };
                // 结构体模式的类型须与 match 值类型一致（或 match 值为 object，允许任何结构体）
                let st_ty_ok = match &**st {
                    TyS::Named(DefId::Id(sid), _) => *sid == d,
                    TyS::Object => true,
                    _ => false,
                };
                if !st_ty_ok {
                    self.err("E4001", &p.tok, "文稿 5.3", "结构体模式 `{0}` 与 match 值类型 {1} 不一致", &[&name, &self.ts(st)]);
                    // 仍继续检查字段，以便后续绑定能正确声明
                }
                let td = &self.typedefs[d as usize];
                // 先把字段类型复制出来，避免在循环中同时持有 td 的不可变借用和对 self 的可变借用
                let field_tys: Vec<Option<Ty>> = fields.iter().map(|(field_name, _)| {
                    td.fields.iter()
                        .find(|(fn_, _, _, _)| fn_ == field_name)
                        .map(|(_, ft, _, _)| ft.clone())
                }).collect();
                for (i, (field_name, field_pat)) in fields.iter().enumerate() {
                    match &field_tys[i] {
                        Some(ft) => {
                            // 每个字段用独立的 seen 集，避免不同字段上的相同字面量被误判为重复
                            let mut field_seen_variants: HashSet<String> = HashSet::new();
                            let mut field_seen_lits: HashSet<String> = HashSet::new();
                            self.check_pattern(field_pat, ft, &mut field_seen_variants, &mut field_seen_lits, has_wild);
                        }
                        None => {
                            self.err("E4001", &field_pat.tok, "文稿 5.3", "结构体 `{0}` 没有字段 `{1}`", &[&name, field_name]);
                        }
                    }
                }
                if has_wild {
                    self.err("E6006", &p.tok, "文稿 5.3", "`_` 之后还有分支，不可达", &[]);
                }
            }
            ast::Pat::Tuple { pats } => {
                let elems = match &**st {
                    TyS::Tuple(elems) => elems.clone(),
                    _ => {
                        self.err("E4001", &p.tok, "文稿 5.3", "元组模式只能用于元组类型，得到 {0}", &[&self.ts(st)]);
                        return;
                    }
                };
                if pats.len() != elems.len() {
                    self.err("E4001", &p.tok, "文稿 5.3", "元组模式元素个数 {0} 与元组类型 {1} 不一致", &[&pats.len(), &elems.len()]);
                    // 按较短的一方检查，避免越界
                    let n = pats.len().min(elems.len());
                    for i in 0..n {
                        self.check_pattern(&pats[i], &elems[i], seen_variants, seen_lits, has_wild);
                    }
                    return;
                }
                for (i, (pat, elem_ty)) in pats.iter().zip(elems.iter()).enumerate() {
                    // 每个元素用独立的 seen 集，避免不同元素上的相同字面量被误判为重复
                    let mut elem_seen_variants: HashSet<String> = HashSet::new();
                    let mut elem_seen_lits: HashSet<String> = HashSet::new();
                    self.check_pattern(pat, elem_ty, &mut elem_seen_variants, &mut elem_seen_lits, has_wild);
                }
                if has_wild {
                    self.err("E6006", &p.tok, "文稿 5.3", "`_` 之后还有分支，不可达", &[]);
                }
            }
            ast::Pat::Multi { pats } => {
                for sp in pats {
                    match &sp.k {
                        ast::Pat::Bind { .. } | ast::Pat::Type { .. } | ast::Pat::Result { .. }
                        | ast::Pat::Struct { .. } | ast::Pat::Tuple { .. } => {
                            self.err("E4001", &sp.tok, "文稿 5.3", "多值模式 `a,b,c =>` 中不允许绑定模式（`{0} x`、`ok(x)`、`类型 x`、结构体/元组解构）", &[&sp.tok.text()]);
                        }
                        _ => {}
                    }
                    self.check_pattern(sp, st, seen_variants, seen_lits, has_wild);
                }
            }
        }
    }

    // ---------------------------------------------------------------- 常量求值

    pub fn eval_const(&self, e: &ast::EPtr) -> Option<ConstVal> {        match &e.k {
            Expr::IntLit { value, .. } => {
                if *value > i64::MAX as i128 || *value < i64::MIN as i128 {
                    None // 超出 int64 范围，无法作为 ConstVal::Int 折叠
                } else {
                    Some(ConstVal::Int(*value as i64))
                }
            }
            Expr::FloatLit { value, .. } => Some(ConstVal::Float(*value)),
            Expr::DecLit { coeff, scale, .. } => Some(ConstVal::Dec(*coeff, *scale)),
            Expr::BoolLit { value } => Some(ConstVal::Bool(*value)),
            Expr::StrLit { parts } => {
                if parts.is_empty() {
                    return Some(ConstVal::Str(String::new()));
                }
                if parts.len() == 1 {
                    if let ast::SPart::Text(t) = &parts[0] {
                        return Some(ConstVal::Str(t.clone()));
                    }
                }
                None
            }
            Expr::NullLit => Some(ConstVal::Null),
            Expr::Path { segs, .. } => {
                // 优先用 res_of（sema 已通过 check_expr 解析）
                if let Some(Res::Const(c)) = self.res_of(e.id) {
                    return c.value.borrow().clone();
                }
                // 回退：按名字查 self.consts（供 static if 预评估使用，此时 res_of 尚未设置）
                if segs.len() == 1 {
                    if let Some(cell) = self.consts.get(segs[0].as_str()) {
                        return cell.value.borrow().clone();
                    }
                    // const 泛型参数：如 `type Buffer<T, const N> = T[N]` 中的 `N`。
                    // expand_alias 已把实参值（如 ConstInt(4)）绑进 generic_env，
                    // 这里把它当编译期整数常量返回，供 T[N] 的长度折叠使用。
                    if let Some(ty) = self.generic_env.get(segs[0].as_str()) {
                        if let TyS::ConstInt(v) = &**ty {
                            return Some(ConstVal::Int(*v as i64));
                        }
                    }
                }
                None
            }
            Expr::FieldAccess { .. } => {
                // Rounding / enum_variant 记录在 res/enum_variant 槽
                if let Some(slot) = self.slot(&e.id) {
                    if let Some((d, v)) = &slot.enum_variant {
                        return Some(ConstVal::Enum(*d, v.clone()));
                    }
                    if let Some(Res::Rounding(n)) = &slot.res {
                        return Some(ConstVal::Rounding(n.clone()));
                    }
                }
                None
            }
            Expr::Unary { op, operand, .. } => {
                if let Some(slot) = self.slot(&e.id) {
                    if let Some(f) = &slot.folded {
                        return Some(f.clone());
                    }
                }
                let v = self.eval_const(operand)?;
                match (op, &v) {
                    (ast::UnaryOp::Neg, ConstVal::Int(i)) => Some(ConstVal::Int(i.wrapping_neg())),
                    (ast::UnaryOp::Neg, ConstVal::Float(f)) => Some(ConstVal::Float(-f)),
                    (ast::UnaryOp::Not, ConstVal::Bool(b)) => Some(ConstVal::Bool(!b)),
                    (ast::UnaryOp::BitNot, ConstVal::Int(i)) => Some(ConstVal::Int(!i)),
                    _ => None,
                }
            }
            /// 取地址 / 解引用不是编译期常量操作
            Expr::AddrOf { .. } => None,
            Expr::Deref { .. } => None,
            Expr::Binary { op, lhs, rhs } => {
                let a = self.eval_const(lhs)?;
                let b = self.eval_const(rhs)?;
                const_binop(op, &a, &b)
            }
            Expr::Ternary { cond, then_, els } => {
                let c = self.eval_const(cond)?;
                let b = matches!(c, ConstVal::Bool(true));
                if b {
                    self.eval_const(then_)
                } else {
                    self.eval_const(els)
                }
            }
            Expr::Coalesce { lhs, rhs } => {
                let a = self.eval_const(lhs)?;
                if matches!(a, ConstVal::Null) {
                    return self.eval_const(rhs);
                }
                Some(a)
            }
            Expr::IsType { .. } => {
                // `is` 是编译期求值，结果已存入槽的 const_value
                self.slot(&e.id).and_then(|s| s.const_value.clone())
            }
            Expr::BlockLit { .. } => {
                // 块字面量只用于语句宏实参（expand 消费），不参与常量折叠
                None
            }
            Expr::SizeOf { .. } => {
                // sizeof(Type|expr)：sizeof_ty 在 check_expr 阶段已存入槽（类型形式 resolve
                // 得到，表达式形式取操作数类型），再用 ty_size_of 折叠。int* 指针=8、int=8
                // 等均可在此得到；用户定义/泛型类型返回 None，留给 codegen 运行期求值。
                self.slot(&e.id)
                    .and_then(|slot| slot.sizeof_ty.clone())
                    .and_then(|t| ty_size_of(&t))
            }
            Expr::AlignOf { ty: Some(ty), expr: None } => {
                // alignof(Type)：ast_align_of 直接作用于 ast::Ty，无需 resolve_type。
                ast_align_of(ty)
            }
            Expr::AlignOf { .. } => {
                // alignof(x) 表达式形式：返回 None，走 codegen 运行期 _Alignof(CType)。
                None
            }
            Expr::OffsetOf { .. } => {
                // offsetof(Type, field)：需要知道结构体字段布局，暂不支持编译期常量折叠，
                // 返回 None，走 codegen 运行期 offsetof(CType, f_field)。
                None
            }
            Expr::Call { callee, args } => {
                // `typeof(x)` 的结果在 check_call 时已作为常量存进槽（编译期字符串）
                if let Some(slot) = self.slot(&e.id) {
                    if let Some(v) = &slot.const_value {
                        return Some(v.clone());
                    }
                }
                let name = match &callee.k {
                    Expr::Path { segs, .. } if segs.len() == 1 => &segs[0],
                    _ => return None,
                };
                if let Some(tgt) = builtin_scalar(name) {
                    if args.len() != 1 {
                        return None;
                    }
                    let v = self.eval_const(&args[0].k.expr)?;
                    return match (tgt.as_ref(), &v) {
                        (TyS::Int(..), ConstVal::Bool(_)) => None,
                        (TyS::Int(..), ConstVal::Int(i)) => Some(ConstVal::Int(*i)),
                        (TyS::Int(..), ConstVal::Float(f)) => Some(ConstVal::Int(*f as i64)),
                        (TyS::Float, ConstVal::Int(i)) => Some(ConstVal::Float(*i as f64)),
                        (TyS::Float, ConstVal::Float(f)) => Some(ConstVal::Float(*f)),
                        (TyS::Decimal, ConstVal::Dec(c, s)) => Some(ConstVal::Dec(*c, *s)),
                        (TyS::Decimal, ConstVal::Int(i)) => Some(ConstVal::Dec(*i as i128, 0)),
                        _ => None,
                    };
                }
                // 内建函数 `sizeof(Type)` / `alignof(Type)`：编译期求类型大小/对齐。
                // 仅在实参为单段类型名（无类型实参）时可折叠；变量/表达式形式
                // 无编译期布局信息，返回 None 留给 codegen 运行期求值。
                if (name == "sizeof" || name == "alignof") && args.len() == 1 {
                    if let Expr::Path { segs: tsegs, args: targs } = &args[0].k.expr.k {
                        if tsegs.len() == 1 && targs.is_empty() {
                            let type_name = &tsegs[0];
                            if name == "sizeof" {
                                // 内建标量类型可直接折叠；用户定义类型在 ty_size_of 中返回 None
                                if let Some(t) = builtin_scalar(type_name) {
                                    return ty_size_of(&t);
                                }
                                return None;
                            } else {
                                // alignof：ast_align_of 接受 ast::Ty，无需 resolve_type
                                let ty: ast::TPtr = Box::new(ast::N {
                                    id: 0,
                                    tok: args[0].k.expr.tok.clone(),
                                    k: ast::Ty::Named {
                                        path: tsegs.clone(),
                                        args: targs.clone(),
                                    },
                                });
                                return ast_align_of(&ty);
                            }
                        }
                    }
                }
                None
            }
            Expr::MethodCall { name, recv, .. } => {
                if name == "Len" || name == "ByteLen" {
                    if let Some(ConstVal::Str(s)) = self.eval_const(recv) {
                        return Some(ConstVal::Int(if name == "Len" {
                            s.chars().count() as i64
                        } else {
                            s.len() as i64
                        }));
                    }
                }
                None
            }
            Expr::ArrayLit { elems } => {
                let mut items = Vec::with_capacity(elems.len());
                for x in elems {
                    let v = self.eval_const(x)?;
                    items.push(v);
                }
                Some(ConstVal::Array(items))
            }
            _ => None,
        }
    }
}

/// P0：从 `ast::Ty` 计算类型对齐（字节），供 `alignof` 编译期常量折叠使用。
/// 仅处理标量类型和指针；复合类型返回 None（需结构体布局信息，留给后续完善）。
fn ast_align_of(ast_ty: &ast::TPtr) -> Option<ConstVal> {
    match &ast_ty.k {
        ast::Ty::Named { path, args } => {
            if !args.is_empty() {
                return None; // 泛型实例化类型，暂不支持
            }
            let name = path.last().map(|s| s.as_str()).unwrap_or("");
            let align = match name {
                "bool" | "int8" | "uint8" => 1,
                "int16" | "uint16" => 2,
                "int32" | "uint32" | "float" | "float32" => 4,
                "int" | "int64" | "uint" | "uint64" | "float64" | "decimal" | "string" | "object" | "error" | "range" => 8,
                "void" => 1,
                _ => return None, // 用户定义的结构体/类，需布局信息
            };
            Some(ConstVal::Int(align as i64))
        }
        ast::Ty::Ptr { .. } => Some(ConstVal::Int(8)), // 指针对齐为 8（64 位平台）
        ast::Ty::Array { .. } => None, // 数组对齐=元素对齐，需递归，暂不支持
        ast::Ty::Slice { .. } => None, // P4-C：切片对齐需布局信息，暂不支持
        ast::Ty::Nullable { .. } => None, // 可空类型对齐=内层对齐，暂不支持
        ast::Ty::Func { .. } | ast::Ty::Tuple { .. } => None,
        /// 编译期整数常量：非实际类型，无对齐
        ast::Ty::ConstInt { .. } => None,
        /// P6 异步编程：`Future<T>` 对齐需运行时布局信息，暂不支持
        ast::Ty::Future { .. } => None,
        ast::Ty::Drop { inner } => ast_align_of(inner),
        /// Map 对齐需布局信息，暂不支持
        ast::Ty::Map { .. } => None,
        /// P7 联合类型：对齐需运行时布局信息，暂不支持
        ast::Ty::Union { .. } => None,
    }
}

/// P2：从 `Ty`（TyS）计算类型大小（字节），供 `sizeof` 编译期常量折叠使用。
/// 仅处理标量类型、指针、可空、定长数组；复合/用户定义类型返回 None。
fn ty_size_of(t: &Ty) -> Option<ConstVal> {
    match &**t {
        TyS::ConstInt(_) => Some(ConstVal::Int(8)), // 编译期整数常量：C 层映射为 int64_t，固定 8 字节
        TyS::Bool => Some(ConstVal::Int(1)),
        TyS::Void => None,                 // sizeof(void) 非法
        TyS::Float => Some(ConstVal::Int(8)),
        TyS::Float32 => Some(ConstVal::Int(4)),
        TyS::Decimal => Some(ConstVal::Int(16)),
        TyS::Str => Some(ConstVal::Int(16)),
        TyS::Object => Some(ConstVal::Int(8)),
        TyS::Null | TyS::Never | TyS::Unknown => None,
        TyS::Range => Some(ConstVal::Int(16)),
        TyS::Error => Some(ConstVal::Int(16)),
        TyS::Int(bits, _) => {
            if *bits > 0 && *bits % 8 == 0 {
                Some(ConstVal::Int((bits / 8) as i64))
            } else {
                None
            }
        }
        TyS::Array(elem, len) => {
            let es = ty_size_of(elem)?;
            if let ConstVal::Int(es) = es {
                match len {
                    Some(n) => Some(ConstVal::Int(es * n)),
                    None => None, // 不定长数组 T[]
                }
            } else {
                None
            }
        }
        TyS::Ptr(_) => Some(ConstVal::Int(8)), // 指针大小为 8（64 位平台）
        TyS::Nullable(inner) | TyS::Result(inner) => ty_size_of(inner),
        TyS::Drop(inner) => ty_size_of(inner),
        TyS::Enum(_) => Some(ConstVal::Int(4)), // 枚举判别值为 int32
        TyS::Record(_) => None,                 // 记录类型需布局信息
        TyS::ConstInt(_) => None,
        TyS::Named { .. }
        |         TyS::Map { .. }
        | TyS::Tuple { .. }
        | TyS::Func { .. }
        | TyS::Param { .. }
        | TyS::ArenaRef { .. }
        | TyS::Meta { .. }
        | TyS::ModuleT { .. }
        | TyS::BuiltinT { .. }
        | TyS::SuperT
        | TyS::Slice(_) => None, // 需布局信息或无固定大小（切片为视图，sizeof 不适用）
        /// P7 联合类型：大小需运行时布局信息，暂不支持
        TyS::Union(_) => None,
        /// P6 异步编程：`Future<T>` 大小需运行时布局信息，暂不支持
        TyS::Future(_) => None,
    }
}

