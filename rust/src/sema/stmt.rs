//! 语义检查——语句级：作用域进出、变量声明/赋值与收窄、控制流（if/loop/while/for）、
//! defer、trap，以及 try/catch/finally（E6012 未捕获变体、E3027 兜底顺序、
//! E6013 break/continue 跨 try 边界——判据是 `loop_depth` 是否深于进入 try 时的
//! `try_loop_base`，不能用 loop_labels.len()）。
//! 每个入口把结果写进 `Sema::slots`（键 = 节点 id），backend 只读不查。

use crate::frontend::ast;
use crate::frontend::ast::{AssignOp, Expr, IfTail, IncDecOp, IsTypeKind, MethodKind, Pat, Stmt};
use crate::frontend::lexer::Tok;
use crate::sema::{BorrowKind, ConstVal, Res, ScopeNode, Sema, StmtUse, UseKind, VarInfo, VarState};
use crate::types::*;
use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::rc::Rc;

impl<'a> Sema<'a> {
    // ---------------------------------------------------------------- 作用域

    /// 当前 `break`/`continue` 是否会跨出某一层 try 块（从而跳过它的 finally）。
    fn crosses_try_boundary(&self) -> bool {
        match self.try_loop_base.last() {
            // 注意用 loop_depth：loop_labels 只在带标签的循环上入栈，无标签循环不占位
            Some(&base) => self.loop_depth <= base,
            None => false,
        }
    }

    pub fn push_scope(&mut self) {
        self.scope = Some(Rc::new(RefCell::new(ScopeNode {
            parent: self.scope.take(),
            names: HashMap::new(),
        })));
        self.narrow.push(HashMap::new());
    }

    pub fn pop_scope(&mut self) {
        // W1005：在作用域弹出前，检查当前作用域中声明但未使用的局部变量
        let mut unused: Vec<(String, u32)> = Vec::new();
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
        // 释放所有不可变借用后再发出可变调用（warn）
        if !self.probe {
            for (name, line) in unused {
                let mut tok = super::dummy_tok();
                tok.line = line;
                tok.col = 1;
                tok.eline = line;
                tok.ecol = 2;
                self.warn("W1005", &tok, "N-17", "局部变量 `{0}` 声明后未被使用", &[&name]);
            }
        }

        // E7018：自动释放前无活跃借用（可释放资源若仍被借用，作用域退出释放会导致悬垂引用）。
        // 仅检查 backend 会自动释放的类型（ty_auto_drop_backend 为 true），且 state 仍为 Live。
        // 注意：先将违规项收集到独立 Vec，再统一报错，避免 s.borrow() 与 self.err() 的可变/不可变借用冲突（E0502）。
        if !self.probe {
            let mut violations: Vec<(String, u32)> = Vec::new();
            if let Some(s) = &self.scope {
                let names: Vec<String> = s.borrow().names.keys().cloned().collect();
                // 在持有 scope 不可变借用期间，把需要的字段复制出来；
                // 之后立即释放借用，避免与 self.err() 的可变借用冲突（E0502）。
                let mut candidates: Vec<(String, Ty, VarState, u32, bool)> = Vec::new();
                for name in &names {
                    if let Some(v) = s.borrow().names.get(name) {
                        let vi = v.borrow();
                        candidates.push((
                            name.clone(),
                            vi.ty.clone(),
                            vi.state.clone(),
                            vi.decl_line,
                            vi.is_param || vi.is_const || vi.name.starts_with('_'),
                        ));
                    }
                }
                // 作用域借用在此处结束（s 离开作用域）
                for (name, ty, state, decl_line, skip) in candidates {
                    if skip {
                        continue;
                    }
                    if state == VarState::Live
                        && self.ty_auto_drop_backend(&ty)
                        && !matches!(&*ty, TyS::Array(_, Some(_)))
                    {
                        let root = name.split('.').next().unwrap_or(name.as_str()).split('[').next().unwrap_or(name.as_str());
                        if self.active_borrows.contains_key(root) {
                            violations.push((name, decl_line));
                        }
                    }
                }
            }
            for (name, line) in violations {
                let mut tok = super::dummy_tok();
                tok.line = line;
                tok.col = 1;
                tok.eline = line;
                tok.ecol = 2;
                self.err(
                    "E7018",
                    &tok,
                    "O-22",
                    "变量 `{0}` 自动释放时仍有活跃借用，会导致悬垂引用；请先结束所有借用",
                    &[&name],
                );
            }
        }

        // E7015：活跃借用不能越过作用域边界（变量被销毁时仍有借用指向它）
        if !self.probe {
            if let Some(s) = &self.scope {
                let scope_names: Vec<String> = s.borrow().names.keys().cloned().collect();
                // 先 collect 出独立副本，避免可变/不可变借用冲突（E0502）
                let entries: Vec<(String, BorrowKind)> = self
                    .active_borrows
                    .iter()
                    .map(|(p, k)| (p.clone(), k.clone()))
                    .collect();
                let mut to_remove: Vec<String> = Vec::new();
                for (place, kind) in entries.iter() {
                    let root = place.split('.').next().unwrap_or(place).split('[').next().unwrap_or(place);
                    if scope_names.iter().any(|n| n == root) {
                        let k = match kind {
                            BorrowKind::Const => "只读",
                            BorrowKind::Mut => "可变",
                        };
                        let mut tok = super::dummy_tok();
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

        let s = self.scope.take();
        self.scope = s.and_then(|s| s.borrow().parent.clone());
        self.narrow.pop();
    }

    pub fn declare(
        &mut self,
        name: &str,
        ty: Ty,
        is_const: bool,
        tok: &crate::frontend::lexer::Tok,
    ) -> Rc<RefCell<VarInfo>> {
        // 先查整条作用域链，命中即报遮蔽（decl_line 永不为 -1，必报）
        if let Some(v) = self.lookup_var(name) {
            let dl = v.borrow().decl_line;
            self.err("E3001", tok, "N-3", "变量 `{0}` 遮蔽了外层同名变量（第 {1} 行）", &[&name, &if dl == 0 { 1 } else { dl }]);
            return Rc::new(RefCell::new(VarInfo {
                name: name.to_string(),
                ty,
                is_const,
                state: VarState::Live,
                decl_line: tok.line,
                is_param: false,
                is_used: false,
                borrow: None,
                idx: 0,
                auto_counter: false,
                known_len: None,
                init_addr_of_local: None,
            }));
        }
        if self.lookup_type_name(name, tok).is_some() {
            self.err("E3018", tok, "N-16", "变量与类型同名 `{0}`，`T(x)` 无法判定是转换还是调用", &[&name]);
        }
        let v = Rc::new(RefCell::new(VarInfo {
            name: name.to_string(),
            ty,
            is_const,
            state: VarState::Live,
            decl_line: tok.line,
            is_param: false,
            is_used: false,
            borrow: None,
            idx: 0,
            auto_counter: false,
            known_len: None,
            init_addr_of_local: None,
        }));
        if let Some(s) = &self.scope {
            s.borrow_mut().names.insert(name.to_string(), v.clone());
        }
        v
    }

    pub fn lookup_var(&self, name: &str) -> Option<Rc<RefCell<VarInfo>>> {
        let mut cur = self.scope.clone();
        while let Some(s) = cur {
            if let Some(v) = s.borrow().names.get(name) {
                return Some(v.clone());
            }
            cur = s.borrow().parent.clone();
        }
        None
    }

    pub fn narrowed_ty_vi(&self, vi: &VarInfo) -> Ty {
        for frame in self.narrow.iter().rev() {
            if let Some(narrowed_ty) = frame.get(&vi.name) {
                return narrowed_ty.clone();
            }
        }
        vi.ty.clone()
    }

    pub fn reset_narrow(&mut self, name: &str) {
        for frame in self.narrow.iter_mut() {
            frame.remove(name);
        }
    }

    // ------------------------------------------------------ 所有权状态合并（O-4/O-5）

    /// 变量状态快照：沿作用域链收集全部 (变量, 当前状态)。
    /// 分支/循环检查前拍快照，各路径从快照出发独立检查。
    pub fn var_states_snapshot(&self) -> Vec<(Rc<RefCell<VarInfo>>, VarState)> {
        let mut out = Vec::new();
        let mut cur = self.scope.clone();
        while let Some(s) = cur {
            for v in s.borrow().names.values() {
                out.push((v.clone(), v.borrow().state.clone()));
            }
            cur = s.borrow().parent.clone();
        }
        out
    }

    /// 把所有变量恢复到快照状态（分支检查互不泄漏）。
    pub fn restore_var_states(snap: &[(Rc<RefCell<VarInfo>>, VarState)]) {
        for (v, st) in snap {
            v.borrow_mut().state = st.clone();
        }
    }

    /// 一条路径结束时哪些变量处于 Moved（相对快照变量集）。
    /// 返回与快照同序的 bool 列表：true = 该路径把变量 move 了且未复活。
    fn moved_flags(snap: &[(Rc<RefCell<VarInfo>>, VarState)]) -> Vec<bool> {
        snap.iter()
            .map(|(v, _)| v.borrow().state == VarState::Moved)
            .collect()
    }

    /// 按最保守合并应用结果（GAP-13：任一可达路径把变量 move 了，
    /// 汇合点即视为 Moved；全部路径都复活才回到 Live）。
    /// `paths`：每个可达路径的 moved 标志列表（与快照同序同长）。
    fn apply_merged_states(snap: &[(Rc<RefCell<VarInfo>>, VarState)], paths: &[Vec<bool>]) {
        for (i, (v, _)) in snap.iter().enumerate() {
            let moved = paths.iter().any(|p| p.get(i).copied().unwrap_or(false));
            v.borrow_mut().state = if moved {
                VarState::Moved
            } else {
                VarState::Live
            };
        }
    }

    /// 循环体两遍检查（O-5，规格书 11.2）：
    /// 第一遍 **probe**——抑制诊断，只收集"体内会把哪些外层变量 move 掉"；
    /// 第二遍把这些变量按 Moved 状态入场正式检查——下一轮迭代看到的
    /// 就是移走后的状态，use-after-move 在使用点报 E7001。
    /// 体尾永远离开循环（return/throw/break，continue 算回头）时不回卷，
    /// 跳过两遍。`loop_vars` 是循环头声明的迭代变量（每轮重新绑定，
    /// 不参与合并，否则 `for d in dogs { feed(d) }` 会被误报）。
    fn check_loop_body(&mut self, body: &ast::Block, loop_vars: &[String]) {
        if !self.block_leaves_loop(body) {
            let snap = self.var_states_snapshot();
            self.probe = true;
            self.check_block(body, true);
            self.probe = false;
            let flags = Self::moved_flags(&snap);
            Sema::restore_var_states(&snap);
            for (i, (v, _)) in snap.iter().enumerate() {
                if flags[i] && !loop_vars.contains(&v.borrow().name) {
                    v.borrow_mut().state = VarState::Moved;
                }
            }
        }
        self.check_block(body, true);
    }

    /// 循环体尾部是否必然离开循环（不回来）。`continue` 回到循环头，
    /// 不算离开；`return`/`throw`/`break` 离开。
    fn block_leaves_loop(&self, b: &ast::Block) -> bool {
        match b.stmts.last() {
            None => false,
            Some(l) => self.stmt_leaves_loop(l),
        }
    }

    fn stmt_leaves_loop(&self, s: &ast::SPtr) -> bool {
        match &s.k {
            Stmt::Return { .. } | Stmt::Break { .. } => true,
            Stmt::Simple { lhs, .. } => matches!(&lhs.k, Expr::Throw { .. }),
            Stmt::Continue { .. } => false,
            Stmt::For { .. } => false,
            Stmt::Block(b) => self.block_leaves_loop(b),
            Stmt::If(n) => {
                let then_ok = self.block_leaves_loop(&n.then_);
                match &n.els {
                    Some(IfTail::Block(b)) => then_ok && self.block_leaves_loop(b),
                    Some(IfTail::If(inner)) => then_ok && self.ifnode_leaves_loop(&inner.k),
                    None => false,
                }
            }
            _ => false,
        }
    }

    fn ifnode_leaves_loop(&self, n: &ast::IfNode) -> bool {
        let els = match &n.els {
            None => return false,
            Some(e) => e,
        };
        let then_ok = self.block_leaves_loop(&n.then_);
        match els {
            IfTail::Block(b) => then_ok && self.block_leaves_loop(b),
            IfTail::If(inner) => then_ok && self.ifnode_leaves_loop(&inner.k),
        }
    }

    /// 分支汇合用"必然离开函数"判定（O-4）：只有 return/throw（及
    /// 两支都离开的 if/try）才算。**不含** `stmt_must_exit` 把任意调用
    /// 语句当作退出的历史近似——`sink(b)` 这类普通调用语句之后代码
    /// 照常执行，它的 move 必须参与合并。break/continue 跳去循环
    /// 边界，保守视为可达。
    fn block_leaves_func(&self, b: &ast::Block) -> bool {
        match b.stmts.last() {
            None => false,
            Some(l) => self.stmt_leaves_func(l),
        }
    }

    fn stmt_leaves_func(&self, s: &ast::SPtr) -> bool {
        match &s.k {
            Stmt::Return { .. } => true,
            Stmt::Simple { lhs, .. } => matches!(&lhs.k, Expr::Throw { .. }),
            Stmt::Block(b) => self.block_leaves_func(b),
            Stmt::If(n) => self.ifnode_leaves_func(n),
            Stmt::TryCatch(n) => {
                if let Some(f) = &n.finally {
                    if self.block_leaves_func(f) {
                        return true;
                    }
                }
                self.block_leaves_func(&n.body)
                    && !n.catches.is_empty()
                    && n.catches.iter().all(|c| self.block_leaves_func(&c.body))
            }
            _ => false,
        }
    }

    fn ifnode_leaves_func(&self, n: &ast::IfNode) -> bool {
        let els = match &n.els {
            None => return false,
            Some(e) => e,
        };
        let then_ok = self.block_leaves_func(&n.then_);
        match els {
            IfTail::Block(b) => then_ok && self.block_leaves_func(b),
            IfTail::If(inner) => then_ok && self.ifnode_leaves_func(&inner.k),
        }
    }

    // ---------------------------------------------------------------- 语句

    pub fn check_block(&mut self, b: &ast::Block, new_scope: bool) {
        if new_scope {
            self.push_scope();
        }
        for s in &b.stmts {
            self.check_stmt(s);
        }
        if new_scope {
            self.pop_scope();
        }
    }

    pub fn check_stmt(&mut self, s: &ast::SPtr) {
        // O-7/O-12：单语句借用扫描。入口清空上一语句遗留的使用记录，
        // 出口按 place 分组互查；借用不跨语句，语句结束即失效。
        self.stmt_uses.clear();
        match &s.k {
            Stmt::Block(b) => self.check_block(b, true),
            Stmt::VarDecl { .. } => self.check_var_decl(s),
            Stmt::VarTuple { pat, init } => {
                let t = self.check_expr(init, None);
                let pats = match &pat {
                    Pat::Tuple { pats } => pats,
                    _ => {
                        self.err("E4027", &init.tok, "T-38", "解构右侧必须是元组", &[]);
                        return;
                    }
                };
                match &*t {
                    TyS::Tuple(elems) => {
                        if pats.len() > elems.len() {
                            // 变量多于元素：axlang 变量必须有初值、无零值概念，
                            // 无法为缺失元素提供默认值，保持 E4027 报错。
                            self.err("E4027", &s.tok, "T-38", "元组元素个数不符：{0} 个变量，{1} 个元素", &[&pats.len(), &elems.len()]);
                            for p in pats {
                                if let Pat::Bind { name } = &p.k {
                                    self.declare(name, t_object(), false, &s.tok);
                                }
                            }
                        } else {
                            // 变量数 <= 元素数：逐个绑定，多余元素忽略；
                            // `_` (Pat::Wild) 占位符不绑定变量。
                            for (p, et) in pats.iter().zip(elems.iter()) {
                                if let Pat::Bind { name } = &p.k {
                                    self.declare(name, et.clone(), false, &s.tok);
                                }
                            }
                        }
                    }
                    _ => {
                        self.err("E4027", &init.tok, "T-38", "解构右侧必须是元组", &[]);
                        for p in pats {
                            if let Pat::Bind { name } = &p.k {
                                self.declare(name, t_object(), false, &s.tok);
                            }
                        }
                    }
                }
            }
            Stmt::Simple { .. } => self.check_simple(s),
            Stmt::TupleAssign { lhs, rhs } => self.check_tuple_assign(s, lhs, rhs),
            Stmt::If(n) => {
                self.check_if(s.id, &s.tok, n, None);
            }
            Stmt::Match(n) => {
                self.check_match(s.id, &s.tok, n, false);
            }
            Stmt::For { .. } => self.check_for(s),
            Stmt::Go { call } => self.check_go(s, call),
            Stmt::Select { cases, default } => self.check_select(s, cases, default),
            Stmt::Unsafe { body } => {
                self.unsafe_depth += 1;
                // snapshot active borrows before entering the unsafe block so we can
                // clear any borrows created inside (they must not escape the block;
                // otherwise E7015 fires when the enclosing scope pops).
                let before: Vec<String> = self.active_borrows.keys().cloned().collect();
                self.check_block(body, true);
                self.unsafe_depth -= 1;
                let to_remove: Vec<String> = self
                    .active_borrows
                    .keys()
                    .filter(|k| !before.contains(*k))
                    .cloned()
                    .collect();
                for k in to_remove {
                    self.active_borrows.remove(&k);
                }
            }
            Stmt::With { expr, name, body } => {
                // `with` 是语法糖，等价于 `var ctx = expr; var name = ctx.enter(); defer ctx.exit(); { body }`，
                // 资源清理统一由 defer 管理，不推荐新代码使用 `with`。
                self.warn(
                    "W2002",
                    &s.tok,
                    "文稿 9.x",
                    "`with` 不支持，建议改用 `var ctx = expr; var name = ctx.enter(); defer ctx.exit(); { body }`，资源清理统一由 defer 管理",
                    &[],
                );
                // `with expr as name { body }`：Python 风格上下文管理器。
                // 1. 求值 expr，获得上下文对象；
                // 2. 查找其 `enter()` 方法，返回值绑定给 name；
                // 3. 检查 body（name 在 body 作用域内可见）；
                // 4. 退出时调用 `exit()`（由 codegen 发射）。
                let ctx_ty = self.check_expr(expr, None);
                // 查找 enter 方法：仅支持具名类型（class）
                let enter_ret_ty = match &*ctx_ty {
                    crate::types::TyS::Named(crate::types::DefId::Id(d), _) => {
                        self.find_method(*d, "enter")
                            .map(|fid| self.funcs[fid].ret.clone())
                    }
                    _ => None,
                };
                match enter_ret_ty {
                    Some(ret_ty) => {
                        // 在 body 作用域中声明 name 变量
                        let mut name_tok = super::dummy_tok();
                        name_tok.line = s.tok.line;
                        name_tok.col = 1;
                        let vi = self.declare(name, ret_ty.clone(), false, &name_tok);
                        vi.borrow_mut().state = VarState::Live;
                        vi.borrow_mut().is_used = true;
                        // 将 name 变量的类型注册到 slot，供 codegen 读取（lookup_var 在 codegen 阶段作用域已退栈）
                        self.sl(s.id).varinfo = Some(vi.clone());
                        self.push_scope();
                        self.check_block(body, true);
                        self.pop_scope();
                    }
                    None => {
                        self.err(
                            "E7017",
                            &s.tok,
                            "B4-P3",
                            "`with` 表达式的类型 `{0}` 没有 `enter()` 方法，无法用作上下文管理器",
                            &[&self.ts(&ctx_ty)],
                        );
                    }
                }
            }
            Stmt::Return { .. } => self.check_return(s),
            Stmt::TryCatch(_) => self.check_try_catch(s),
            Stmt::Defer { .. } => self.check_defer(s),
            Stmt::Break { label } => {
                if self.crosses_try_boundary() {
                    self.err("E6013", &s.tok, "文稿 10.2", "`break` 会跳出 try 块（finally 不会执行）；把循环移到 try 外面", &[]);
                } else if self.loop_depth == 0 {
                    self.err("E6009", &s.tok, "文稿 5.2", "`break` 不在循环内", &[]);
                } else if let Some(l) = label {
                    if !self.loop_labels.contains(l) {
                        self.err("E2014", &s.tok, "文稿 5.2", "没有名为 `{0}` 的循环标签", &[&l]);
                    }
                }
            }
            Stmt::Continue { label } => {
                if self.crosses_try_boundary() {
                    self.err("E6013", &s.tok, "文稿 10.2", "`continue` 会跳出 try 块（finally 不会执行）；把循环移到 try 外面", &[]);
                } else if self.loop_depth == 0 {
                    self.err("E6009", &s.tok, "文稿 5.2", "`continue` 不在循环内", &[]);
                } else if let Some(l) = label {
                    if !self.loop_labels.contains(l) {
                        self.err("E2014", &s.tok, "文稿 5.2", "没有名为 `{0}` 的循环标签", &[&l]);
                    }
                }
            }
            Stmt::Const { .. } => self.check_local_const(s),
            Stmt::StaticAssert { cond, msg } => {
                self.check_static_assert(cond, msg.as_deref(), &s.tok);
            }
        }
        self.scan_stmt_uses();
    }

    fn check_local_const(&mut self, s: &ast::SPtr) {
        let (ty_node, name, init) = match &s.k {
            Stmt::Const { ty, name, init, .. } => (ty, name, init),
            _ => return,
        };
        let mut ty: Option<Ty> = None;
        if let Some(t) = ty_node {
            let rt = self.resolve_type(t);
            // void 只能作返回类型或 void* 基类型；局部常量是值位置。
            // 报错后降级 int，避免初始化检查与 codegen 级联。
            ty = Some(if self.reject_void_value(&rt, &t.tok, "常量") {
                t_int()
            } else {
                rt
            });
        }
        let t = self.check_expr(init, ty.as_ref());
        if ty.is_none() {
            if matches!(&*t, TyS::Null | TyS::Void | TyS::Range) {
                self.err("E4007", &init.tok, "T-12", "无法推断 const 类型", &[]);
                ty = Some(t_int());
            } else {
                ty = Some(t);
            }
        } else {
            let dst = ty.clone().unwrap();
            self.coerce(init, &dst, "const 初始化");
        }
        let ty = ty.unwrap();
        let v = self.eval_const(init);
        if v.is_none() {
            self.err("E3003", &init.tok, "S-2", "const 初始化器必须是常量表达式", &[]);
        }
        // 编译期断言语义：`const bool _check = 条件;` 若条件在编译期求值为 false，
        // 直接编译失败（复用 E6016），不生成任何运行期代码。
        if matches!(&*ty, TyS::Bool) && matches!(v, Some(ConstVal::Bool(false))) {
            self.err("E6016", &s.tok, "文稿 10.1", "编译期断言失败：常量条件为 false", &[]);
        }
        self.sl(s.id).const_value = v;
        self.declare(name, ty, true, &s.tok);
    }

    fn check_var_decl(&mut self, s: &ast::SPtr) {
        let (names, inits, attrs, ty_opt) = match &s.k {
            Stmt::VarDecl { names, inits, attrs, ty, auto_drop: _ } => (names, inits, attrs, ty),
            _ => return,
        };
        if names.is_empty() {
            self.err("E3002", &s.tok, "文稿 3.3", "变量声明至少需要一个变量名", &[]);
            return;
        }
        if !inits.is_empty() && inits.len() != names.len() {
            self.err(
                "E4027",
                &s.tok,
                "T-38",
                "变量个数与初值个数不符：{0} 个变量，{1} 个初值",
                &[&names.len(), &inits.len()],
            );
            // 尽量声明已有名字，避免级联错误（无初值时按 object 兜底）
            for nm in names {
                let v = self.declare(nm, t_object(), false, &s.tok);
                self.sl(s.id).varinfo = Some(v.clone());
            }
            return;
        }

        // A4 @volatile（局部变量属性）：不接受参数
        if let Some(va) = attrs.iter().find(|a| a.name == "volatile") {
            if !va.args.is_empty() {
                self.err("E3060", &s.tok, "文稿 14", "`@volatile` 不接受参数", &[]);
            }
        }
        // A5 @threadLocal（局部变量属性）：不接受参数；不可与 @volatile 叠加
        let is_tl = attrs.iter().any(|a| a.name == "threadLocal");
        if let Some(ta) = attrs.iter().find(|a| a.name == "threadLocal") {
            if !ta.args.is_empty() {
                self.err("E3060", &s.tok, "文稿 14", "`@threadLocal` 不接受参数", &[]);
            }
            if attrs.iter().any(|a| a.name == "volatile") {
                self.err("E3060", &s.tok, "文稿 14", "`@threadLocal` 不能与 `@volatile` 叠加", &[]);
            }
        }
        // `var` 只能用于局部变量（模块级 var 已在 parser 阶段转为 Item::VarDecl）
        if self.current_func.is_none() {
            self.err("E3006", &s.tok, "T-13", "`var` 只能用于局部变量", &[]);
        }

        // 逐个处理每个 name。
        // 有初值时：类型从初值推断（或显式类型注解）。
        // 无初值时：要求显式类型（ty_opt / explicit_ty），按类型零值预设（int→0, string→"", bool→false 等）。
        // C 风格 `int y = 10` 或 `var y: int = 10` 时 ty_opt 为 Some，以显式类型为准。
        let explicit_ty: Option<Ty> = match ty_opt {
            // 值位置统一拒绝 void（含 `void[]` 等递归包含 void 的类型），
            // 与全局变量 / 字段 / 形参走同一入口。
            Some(ast_ty) => Some(self.resolve_value_type(ast_ty, &s.tok, "变量").0),
            None => None,
        };
        let mut declared: Vec<(String, Rc<RefCell<VarInfo>>)> = Vec::with_capacity(names.len());
        for (i, nm) in names.iter().enumerate() {
            // 必须有初值（parser 已强制，sema 做兜底；不可达分支仅作类型检查器安抚）
            let init = inits.get(i).cloned().expect("internal: var decl without init");
            let t = self.check_expr(&init, explicit_ty.as_ref());
            let mut final_ty: Ty = t_object();
            match &explicit_ty {
                Some(et) => {
                    // 显式类型：检查初值可赋给显式类型，以显式类型为准
                    self.coerce(&init, et, "变量初始化");
                    final_ty = et.clone();
                }
                None => {
                    // 推断类型（从初值推断，无显式类型）
                    match &*t {
                        TyS::Null => {
                            self.err("E4007", &init.tok, "T-11", "`var` 不能从 null 推断类型", &[]);
                            final_ty = t_object()
                        }
                        TyS::Void => {
                            self.err("E4007", &init.tok, "T-11", "`var` 不能从 void 表达式推断类型", &[]);
                            final_ty = t_object()
                        }
                        TyS::Range => {
                            self.err("E4007", &init.tok, "T-11", "`var` 不能持有 range（range 只能用于 for 头）", &[]);
                            final_ty = t_int()
                        }
                        TyS::Never => final_ty = t_object(),
                        _ => final_ty = t,
                    }
                }
            }

            // 阶段 2：由 sema 层控制 auto_drop。Object / Error / Slice / Handle 等兜底类型
            // 设置 Slot.auto_drop = true，由 codegen 在 var_decl() 中读取该标记，仅在 true 时
            // push DropHelper。class / interface 类型保留 codegen 侧原有的无条件 drop 行为，
            // 避免 math_big 等带有自定义内存管理的 class 类型被误释放。
            let needs_auto_drop = match &*final_ty {
                TyS::Str | TyS::Object | TyS::Error | TyS::Drop(_) => true,
                TyS::Array(_, _) | TyS::Nullable(_) | TyS::Map(..) | TyS::Result(..) | TyS::Slice(_) => true,
                TyS::Named(DefId::Name(name), _) => name.to_string() == "Handle",
                _ => false,
            };
            if needs_auto_drop {
                self.sl(s.id).auto_drop = true;
            }

            // 有初值时的 null / void / coerce 检查（parser 已强制每个变量都有初值）
            if let Some(init) = Some(&init) {
                let init_ty = self.ty_of(init.id).unwrap_or_else(|| t_object());
                if matches!(&*init_ty, TyS::Null) {
                    let dst_is_nullable = matches!(&*final_ty, TyS::Nullable(_));
                    let dst_is_object = matches!(&*final_ty, TyS::Object);
                    let dst_is_drop = matches!(&*final_ty, TyS::Drop(_));
                    let dst_is_struct = if let TyS::Named(DefId::Name(dn), _) = &*final_ty {
                        self.types
                            .get(&**dn)
                            .map(|&id| self.typedefs[id as usize].kind)
                            == Some("struct")
                    } else {
                        false
                    };
                    if !dst_is_nullable && !dst_is_object && !dst_is_drop && !dst_is_struct {
                        self.err("E4001", &init.tok, "T-5", "null 只能赋给可空类型、object 或结构体类型，得到 {0}", &[&self.ts(&final_ty)]);
                    }
                } else if matches!(&*init_ty, TyS::Void) {
                    self.err(
                        "E4001",
                        &init.tok,
                        "T-5",
                        "初始化表达式没有值（void 表达式不能作为变量初值），`{0}` 是 {1}",
                        &[nm, &self.ts(&final_ty)],
                    );
                } else if !matches!(&*init_ty, TyS::Range | TyS::Never) {
                    self.coerce(init, &final_ty, "变量初始化");
                }
            }

            // @threadLocal 常量检查（仅有初值时检查）
            if is_tl {
                if let Some(init) = Some(&init) {
                    let const_ok = matches!(
                        self.eval_const(init),
                        Some(crate::sema::ConstVal::Int(_))
                            | Some(crate::sema::ConstVal::Bool(_))
                            | Some(crate::sema::ConstVal::Float(_))
                    );
                    if !const_ok {
                        self.err("E3060", &s.tok, "文稿 14",
                            "`@threadLocal` 局部变量的初值必须是标量编译期常量（int/bool/float 字面量或其常量表达式）", &[]);
                    }
                } else {
                    self.err("E3060", &s.tok, "文稿 14",
                        "`@threadLocal` 局部变量必须有标量编译期常量初值", &[]);
                }
            }

            let v = self.declare(nm, final_ty.clone(), false, &s.tok);
            declared.push((nm.clone(), v.clone()));
            self.sl(s.id).varinfo = Some(v.clone());
            self.sl(s.id).varinfos.push(v.clone());
            if let Some(init) = Some(&init) {
                if self.moves(&final_ty) && !self.skip_array_move(&final_ty, init) {
                    self.take(init);
                }
                // 数组字面量初始化动态数组：记录已知长度，供编译期常量下标越界检查（E4005）
                if let ast::Expr::ArrayLit { elems } = &init.k {
                    if let TyS::Array(_, None) = &*final_ty {
                        v.borrow_mut().known_len = Some(elems.len() as i64);
                    }
                }
                // 若初值为 `&<local 非参变量>`（含 `&arr[0]`、`&obj.field`、`&&x`），记录该局部变量名，
                // 供 check_return 拒绝局部地址逃逸（E7011）。
                if let ast::Expr::AddrOf { operand, .. } = &init.k {
                    let pk = self.place_key(operand);
                    let base = pk
                        .as_deref()
                        .and_then(|s| s.split(|c| c == '.' || c == '[').next());
                    if let Some(b) = base {
                        if let Some(vb) = self.lookup_var(&b) {
                            let vib = vb.borrow();
                            if !vib.is_param && !vib.is_const {
                                v.borrow_mut().init_addr_of_local = Some(b.to_string());
                            }
                        }
                    }
                }
            }
        }
        // 将最后一个变量的 varinfo 挂在语句 id 上（供 codegen 查找类型）
        if let Some((_, last_v)) = declared.last() {
            self.sl(s.id).varinfo = Some(last_v.clone());
        }
    }

    // ---------------------------------------------------------------- go (协程启动)

    /// `go f()`：在新线程中执行调用，不等待结果（fire-and-forget）。
    /// `f` 必须是函数调用，其返回值被丢弃。
    fn check_go(&mut self, s: &ast::SPtr, call: &ast::EPtr) {
        match &call.k {
            ast::Expr::Call { .. } | ast::Expr::MethodCall { .. } => {}
            _ => {
                self.err(
                    "E4001",
                    &call.tok,
                    "文稿 14.1",
                    "`go` 后必须是函数调用（如 `go f()` 或 `go obj.method()`）",
                    &[],
                );
            }
        }
        self.check_expr(call, None);
    }

    /// 校验 `select` 单个 case 的通道收发操作（与 check_select_chanop 同向判定），
    /// 返回 true 表示发送（lhs 为 Channel），false 表示接收（rhs 为 Channel）。
    fn check_select_chanop(
        &mut self,
        lhs: &ast::EPtr,
        rhs: &ast::EPtr,
        s_tok: &crate::frontend::lexer::Tok,
    ) -> bool {
        let is_chan = |t: &Ty| matches!(&**t, TyS::Named(DefId::Name("Channel"), _));
        let lt = self.check_expr(lhs, None);
        let rt = self.check_expr(rhs, None);
        if is_chan(&lt) {
            // 发送：rhs 必须是 int（或可强制转为 int）
            self.coerce(rhs, &t_int(), "通道发送");
            if self.is_place(rhs) {
                if let Some(place) = self.place_key(rhs) {
                    self.stmt_uses.push(StmtUse {
                        place,
                        kind: UseKind::Move,
                        tok: rhs.tok.clone(),
                    });
                }
            }
            true
        } else if is_chan(&rt) {
            // 接收：lhs 必须是可写位置，结果为 int
            if !self.is_place(lhs) {
                self.err("E4001", &lhs.tok, "文稿 11.1", "通道接收左侧必须是可写位置", &[]);
            } else {
                self.coerce(lhs, &t_int(), "通道接收");
                if let Some(place) = self.place_key(lhs) {
                    self.stmt_uses.push(StmtUse {
                        place,
                        kind: UseKind::Write,
                        tok: lhs.tok.clone(),
                    });
                }
            }
            false
        } else {
            self.err(
                "E4001",
                s_tok,
                "文稿 14.1",
                "`select` 的 `case` 一侧必须是 Channel（如 `case ch <- v` 发送、`case v <- ch` 接收）",
                &[],
            );
            false
        }
    }

    /// `select { case ...; default: ... }`：逐个校验 case 的通道操作与块体，
    /// default 块体如存在也一并校验。
    fn check_select(
        &mut self,
        s: &ast::SPtr,
        cases: &[ast::SelectCase],
        default: &Option<ast::Block>,
    ) {
        for c in cases {
            self.check_select_chanop(&c.lhs, &c.rhs, &s.tok);
            self.check_block(&c.body, true);
        }
        if let Some(d) = default {
            self.check_block(d, true);
        }
        self.sl(s.id).ty = Some(t_void());
    }

    pub fn check_simple(&mut self, s: &ast::SPtr) {
        let (lhs, op, rhs, incdec) = match &s.k {
            Stmt::Simple { lhs, op, rhs, incdec } => (lhs, op, rhs, incdec),
            _ => return,
        };
        if let Some(d) = incdec {
            let t = self.check_expr(lhs, None);
            if !(is_int(&t) || matches!(&*t, TyS::Float | TyS::Decimal)) {
                self.err("E4009", &lhs.tok, "文稿 11.1", "`{0}` 只能用于数值", &[&d.as_str()]);
            }
            if let Expr::Path { segs, .. } = &lhs.k {
                if let Some(v) = self.lookup_var(&segs[0]) {
                    if v.borrow().is_const {
                        let vn = v.borrow().name.clone();
                        self.err("E3005", &lhs.tok, "文稿 3.3", "不能给 const `{0}` 赋值", &[&vn]);
                    }
                    v.borrow_mut().state = VarState::Live;
                    self.reset_narrow(&segs[0]);
                }
            } else if !self.is_place(lhs) {
                self.err("E4001", &lhs.tok, "文稿 11.1", "`{0}` 左侧必须是可写位置", &[&d.as_str()]);
            }
            return;
        }
        // O-3：重新赋值可复活。对直接变量左值先放回 Live 再取类型——
        // 否则"读左值"本身就触发 E7001，而 `b = new Buf(4)` 恰是复活动作。
        // 字段/元素左值不在此列：对已 move 的对象写字段仍是 use-after-move。
        if matches!(op, Some(AssignOp::Assign)) {
            if let Expr::Path { segs, .. } = &lhs.k {
                if let Some(v) = self.lookup_var(&segs[0]) {
                    if v.borrow().state == VarState::Moved {
                        v.borrow_mut().state = VarState::Live;
                    }
                }
            }
        }
        // 范围赋值：arr[lo..hi] = rhs / arr[lo..=hi] = rhs
        if matches!(op, Some(AssignOp::Assign)) {
            if let Expr::Index { recv, index } = &lhs.k {
                if let Expr::Range { lo, hi, inclusive } = &index.k {
                    let rhs = rhs.as_ref().unwrap();
                    self.check_range_assign(lhs, recv, lo, hi, *inclusive, rhs, &s.tok, s.id);
                    return;
                }
            }
        }
        let t = self.check_expr(lhs, None);
        let op = match op {
            None => {
                // try 块内的裸表达式语句：若表达式类型为 result<T>，自动检查 error tag，
                // 失败时跳转到 catch，等价于显式 try
                let t_clone = t.clone();
                self.sl(s.id).ty = Some(t);
                if self.try_depth > 0 {
                    if let TyS::Result(inner) = &*t_clone {
                        if !matches!(&**inner, TyS::Void | TyS::Never) {
                            let expr_slot = self.sl(lhs.id);
                            expr_slot.implicit_try = true;
                            expr_slot.implicit_try_res = Some(t_clone);
                        }
                    }
                }
                return;
            }
            Some(o) => o.clone(),
        };
        if !self.is_place(lhs) && matches!(op, AssignOp::Assign | AssignOp::NullAssign) {
            self.err("E4001", &lhs.tok, "文稿 11.1", "赋值左侧必须是可写位置", &[]);
        }
        // const 不可写
        if let Expr::Path { segs, .. } = &lhs.k {
            if let Some(v) = self.lookup_var(&segs[0]) {
                if v.borrow().is_const {
                    let vn = v.borrow().name.clone();
                    self.err("E3005", &lhs.tok, "文稿 3.3", "不能给 const `{0}` 赋值", &[&vn]);
                }
            }
        }
        let rhs = rhs.as_ref().unwrap();
        // ??= 空合并赋值：lhs ??= rhs ≡ if (!lhs.has) { lhs = rhs; }
        // lhs 必须是可空类型（Nullable/Null）且为可写位置（已在上一行 is_place 检查）
        if matches!(op, AssignOp::NullAssign) {
            let inner = match &*t {
                TyS::Nullable(i) => i.clone(),
                TyS::Null => t_object(),
                _ => {
                    self.err("E4022", &lhs.tok, "T-17", "`??=` 左侧必须是可空值，得到 {0}", &[&self.ts(&t)]);
                    return;
                }
            };
            self.check_expr(rhs, Some(&inner));
            let rt = self.ty_of(rhs.id).expect("rhs 已 check_expr");
            let r = assignable(&rt, &inner, self, true);
            if matches!(r, AssignResult::No(_)) {
                self.err("E4015", &rhs.tok, "T-17", "`??=` 右侧类型 {0} 不能赋给 {1}", &[&self.ts(&rt), &self.ts(&inner)]);
            }
            // 写入也是独占使用（O-7）
            if self.is_place(lhs) {
                if let Some(place) = self.place_key(lhs) {
                    self.stmt_uses.push(StmtUse {
                        place,
                        kind: UseKind::Write,
                        tok: lhs.tok.clone(),
                    });
                }
            }
            // 重新赋值复活
            if let Expr::Path { segs, .. } = &lhs.k {
                if let Some(v) = self.lookup_var(&segs[0]) {
                    v.borrow_mut().state = VarState::Live;
                    self.reset_narrow(&segs[0]);
                }
            }
            self.sl(s.id).ty = Some(inner);
            return;
        }
        let rhs_exp = if matches!(op, AssignOp::Assign) { Some(t.clone()) } else { None };
        self.check_expr(rhs, rhs_exp.as_ref());
        if matches!(op, AssignOp::Assign) {
            self.coerce(rhs, &t, "赋值");
            if self.moves(&t) && !self.skip_array_move(&t, rhs) {
                self.take(rhs);
            }
            // 写入也是独占使用（O-7：`f(&x, x = 1)` 一类冲突由语句扫描覆盖）
            if self.is_place(lhs) {
                if let Some(place) = self.place_key(lhs) {
                    self.stmt_uses.push(StmtUse {
                        place,
                        kind: UseKind::Write,
                        tok: lhs.tok.clone(),
                    });
                }
            }
            if let Expr::Path { segs, .. } = &lhs.k {
                if let Some(v) = self.lookup_var(&segs[0]) {
                    v.borrow_mut().state = VarState::Live;
                    self.reset_narrow(&segs[0]);
                }
            }
            self.sl(s.id).ty = Some(t);
            return;
        }
        // 组合赋值：按等价的二元运算检查，转换信息随之丢弃（历史行为，测试钉死）
        if let Some(binop) = op.to_binop() {
            let _ = self.check_binary(s.id, &binop, lhs, rhs, None);
        }
        self.coerce(rhs, &t, "组合赋值");
        self.sl(s.id).ty = Some(t);
        if let Expr::Path { segs, .. } = &lhs.k {
            if self.lookup_var(&segs[0]).is_some() {
                self.reset_narrow(&segs[0]);
            }
        }
    }

    /// 并行元组赋值语义检查：`a, b = rhs1, rhs2`
    /// 右侧所有表达式先求值并类型检查，再按位置与左侧逐个匹配赋值。
    fn check_tuple_assign(&mut self, s: &ast::SPtr, lhs: &[ast::EPtr], rhs: &[ast::EPtr]) {
        if lhs.len() != rhs.len() {
            self.err(
                "E4027",
                &s.tok,
                "T-38",
                "元组赋值左右两侧个数不符：{0} 个目标，{1} 个值",
                &[&lhs.len(), &rhs.len()],
            );
            // 仍按最小个数继续检查，避免级联错误
            let n = lhs.len().min(rhs.len());
            for i in 0..n {
                self.check_tuple_assign_one(s, &lhs[i], &rhs[i]);
            }
            return;
        }
        for i in 0..lhs.len() {
            self.check_tuple_assign_one(s, &lhs[i], &rhs[i]);
        }
    }

    /// 单个元组赋值目标-值对的类型检查
    fn check_tuple_assign_one(&mut self, s: &ast::SPtr, lhs: &ast::EPtr, rhs: &ast::EPtr) {
        // O-3：重新赋值可复活。对直接变量左值先放回 Live。
        if let Expr::Path { segs, .. } = &lhs.k {
            if let Some(v) = self.lookup_var(&segs[0]) {
                if v.borrow().state == VarState::Moved {
                    v.borrow_mut().state = VarState::Live;
                }
            }
        }
        // 左值必须是可写位置
        if !self.is_place(lhs) {
            self.err("E4001", &lhs.tok, "文稿 11.1", "赋值左侧必须是可写位置", &[]);
        }
        // const 不可写
        if let Expr::Path { segs, .. } = &lhs.k {
            if let Some(v) = self.lookup_var(&segs[0]) {
                if v.borrow().is_const {
                    let vn = v.borrow().name.clone();
                    self.err("E3005", &lhs.tok, "文稿 3.3", "不能给 const `{0}` 赋值", &[&vn]);
                }
            }
        }
        // 求值右值类型
        let t = self.check_expr(lhs, None);
        self.check_expr(rhs, Some(&t));
        // 类型兼容性检查 + coerce
        self.coerce(rhs, &t, "元组赋值");
        if self.moves(&t) && !self.skip_array_move(&t, rhs) {
            self.take(rhs);
        }
        // 标记写入
        if self.is_place(lhs) {
            if let Some(place) = self.place_key(lhs) {
                self.stmt_uses.push(StmtUse {
                    place,
                    kind: UseKind::Write,
                    tok: lhs.tok.clone(),
                });
            }
        }
        // 重新赋值复活
        if let Expr::Path { segs, .. } = &lhs.k {
            if let Some(v) = self.lookup_var(&segs[0]) {
                v.borrow_mut().state = VarState::Live;
                self.reset_narrow(&segs[0]);
            }
        }
        self.sl(s.id).ty = Some(t);
    }

    /// 范围赋值：`arr[lo..hi] = rhs` / `arr[lo..=hi] = rhs`
    /// 左侧必须是数组，右侧必须是与范围长度相等的数组，元素类型可赋值。
    fn check_range_assign(
        &mut self,
        lhs: &ast::EPtr,
        recv: &ast::EPtr,
        lo: &ast::EPtr,
        hi: &ast::EPtr,
        inclusive: bool,
        rhs: &ast::EPtr,
        tok: &crate::frontend::lexer::Tok,
        sid: u32,
    ) {
        // 1. 左侧必须是数组或切片
        let rt = self.check_expr(recv, None);
        let (et, arr_len) = match &*rt {
            TyS::Array(elem, len) => (elem.clone(), *len),
            TyS::Slice(elem) => (elem.clone(), None),
            _ => {
                self.err(
                    "E4001",
                    tok,
                    "文稿 5.2",
                    "范围赋值左侧必须是数组或切片，得到 {0}",
                    &[&self.ts(&rt)],
                );
                return;
            }
        };

        // 2. 范围两端必须是 int
        self.check_expr(lo, Some(&t_int()));
        self.check_expr(hi, Some(&t_int()));

        // 3. 右侧必须是数组或切片
        self.check_expr(rhs, Some(&t_array(et.clone(), None)));
        let rhs_ty = self.ty_of(rhs.id).expect("rhs 已 check_expr");
        let (r_et, r_len) = match &*rhs_ty {
            TyS::Array(elem, len) => (elem.clone(), *len),
            TyS::Slice(elem) => (elem.clone(), None),
            _ => {
                self.err(
                    "E4001",
                    &rhs.tok,
                    "文稿 5.2",
                    "范围赋值右侧必须是数组或切片，得到 {0}",
                    &[&self.ts(&rhs_ty)],
                );
                return;
            }
        };
        // 当右侧是数组字面量但推断为动态数组（len=None）时，用字面量元素个数作为长度，
        // 以便编译期比较范围长度（如 `arr[1..3] = [10,20,30]` 应报长度不匹配）。
        let r_len = match r_len {
            Some(n) => Some(n),
            None => match &rhs.k {
                ast::Expr::ArrayLit { elems } => Some(elems.len() as i64),
                _ => None,
            },
        };

        // 4. 元素类型可赋值
        let r = assignable(&r_et, &et, self, true);
        if matches!(r, AssignResult::No(_)) {
            self.err(
                "E4015",
                &rhs.tok,
                "T-17",
                "范围赋值元素类型 {0} 不能赋给 {1}",
                &[&self.ts(&r_et), &self.ts(&et)],
            );
        }

        // 5. 长度匹配（编译期常量可直接比较；动态数组长度留给运行期 Codegen 检查）
        let range_len = self.calc_range_len_const(lo, hi, inclusive, arr_len);
        if let (Some(rl), Some(rn)) = (range_len, r_len) {
            if rl != rn {
                self.err(
                    "E4001",
                    &rhs.tok,
                    "文稿 5.2",
                    "范围长度 {0} 与右侧数组长度 {1} 不匹配",
                    &[&rl.to_string(), &rn.to_string()],
                );
            }
        }

        // 6. 写入使用记录（O-7）
        if let Some(place) = self.place_key(lhs) {
            self.stmt_uses.push(StmtUse {
                place,
                kind: UseKind::Write,
                tok: lhs.tok.clone(),
            });
        }

        self.sl(sid).ty = Some(t_void());
    }

    /// 计算范围长度的编译期常量（lo/hi 皆为 IntLit 时）；否则返回 None
    fn calc_range_len_const(
        &self,
        lo: &ast::EPtr,
        hi: &ast::EPtr,
        inclusive: bool,
        arr_len: Option<i64>,
    ) -> Option<i64> {
        let lo_val = match &lo.k {
            ast::Expr::IntLit { value, .. } => *value as i64,
            _ => return None,
        };
        let hi_val = match &hi.k {
            ast::Expr::IntLit { value, .. } => *value as i64,
            _ => return None,
        };
        let eff_hi = if inclusive { hi_val + 1 } else { hi_val };
        let len = eff_hi - lo_val;
        // 边界检查（针对定长数组）
        if let Some(n) = arr_len {
            if lo_val < 0 || lo_val >= n || eff_hi < 0 || eff_hi > n {
                return None; // 越界，交给运行期/已在 check_index 中报错
            }
        }
        Some(len)
    }

    pub fn is_place(&self, e: &ast::EPtr) -> bool {
        match &e.k {
            Expr::Path { segs, .. } => self.lookup_var(&segs[0]).is_some() || self.globals.contains_key(&segs[0]),
            Expr::FieldAccess { .. } | Expr::Index { .. } => true,
            // 解引用 `*p` 是可写位置（指针指向的对象可通过 *p 读写）
            Expr::Deref { .. } => true,
            _ => false,
        }
    }

    // ---------------------------------------------------------------- if

    pub fn check_if(
        &mut self,
        sid: u32,
        tok: &crate::frontend::lexer::Tok,
        n: &ast::IfNode,
        expected: Option<&Ty>,
    ) {
        self.check_cond(&n.cond, "if");
        let then_narrow = self.cond_narrow(&n.cond, true);
        let else_narrow = self.cond_narrow(&n.cond, false);
        // O-4 分支汇合：两支各自从进入前的状态快照出发独立检查
        // （否则 then 里的 move 会泄漏进 else，造成误报 E7001）；
        // 结束后按最保守合并——任一可达路径把变量 move 了，汇合点即 Moved。
        // 永远离开（return/throw/break）的分支不可达，不参与合并。
        let snap = self.var_states_snapshot();
        self.narrow.push(then_narrow);
        self.check_block(&n.then_, true);
        self.narrow.pop();
        let then_exits = self.block_leaves_func(&n.then_);
        let mut paths: Vec<Vec<bool>> = Vec::new();
        if !then_exits {
            paths.push(Self::moved_flags(&snap));
        }
        Sema::restore_var_states(&snap);
        match &n.els {
            Some(els) => {
                self.narrow.push(else_narrow);
                match els {
                    IfTail::Block(b) => self.check_block(b, true),
                    IfTail::If(inner) => self.check_if(inner.id, &inner.tok, &inner.k, None),
                }
                self.narrow.pop();
                let else_exits = match els {
                    IfTail::Block(b) => self.block_leaves_func(b),
                    IfTail::If(inner) => self.ifnode_leaves_func(&inner.k),
                };
                if !else_exits {
                    paths.push(Self::moved_flags(&snap));
                }
            }
            None => {
                // 没有 else：跳过整个 if 是一条可达路径，状态即快照；
                // else 路径产出零值（sema 下层已按期望类型归类，codegen 会 memset out_var 为 0，
                // string 则为 "" 空值），表达式位置的 `if` 可省略 else 与三目运算互补。
                paths.push(snap.iter().map(|(_, st)| *st == VarState::Moved).collect());
                if then_exits {
                    let frame = self.narrow.last_mut().unwrap();
                    for (k, v) in &else_narrow {
                        frame.insert(k.clone(), v.clone());
                    }
                }
            }
        }
        // O-4：汇合点状态 = 各可达路径的保守合并
        Sema::apply_merged_states(&snap, &paths);
        // 类型
        let is_expr = expected.map_or(false, |t| !matches!(&**t, TyS::Void));
        if is_expr && n.els.is_some() {
            let tt = self.block_value_type(&n.then_);
            let et = match &n.els {
                Some(IfTail::Block(b)) => self.block_value_type(b),
                Some(IfTail::If(inner)) => self.ty_of(inner.id),
                None => None,
            };
            if let (Some(tt), Some(et)) = (&tt, &et) {
                if tt != et && !matches!(&**tt, TyS::Never) && !matches!(&**et, TyS::Never) {
                    self.err("E4013", tok, "文稿 5.1", "`if` 两分支类型不一致：{0} vs {1}", &[&self.ts(tt), &self.ts(et)]);
                }
            }
            let ty = tt.unwrap_or_else(|| expected.unwrap().clone());
            self.sl(sid).ty = Some(ty);
        } else if is_expr {
            // 缺 else：else 路径产出零值（期望类型的零初始化，string 为 ""），
            // 类型直接沿用期望类型，不再追加"两分支类型不一致"的假错误。
            self.sl(sid).ty = Some(expected.unwrap().clone());
        } else {
            self.sl(sid).ty = Some(t_void());
        }
    }

    pub fn block_must_exit_block(&self, b: &ast::Block) -> bool {
        match b.stmts.last() {
            None => false,
            Some(last) => self.stmt_must_exit(last),
        }
    }

    pub fn stmt_must_exit(&self, s: &ast::SPtr) -> bool {
        match &s.k {
            Stmt::Return { .. } | Stmt::Break { .. } | Stmt::Continue { .. } => true,
            Stmt::Simple { lhs, .. } => matches!(&lhs.k, Expr::Throw { .. }),
            Stmt::Block(b) => self.block_must_exit_block(b),
            Stmt::If(n) => self.ifnode_must_exit(n),
            Stmt::Match(n) => {
                // match 有 default 且所有分支都必须退出时，整体才算退出；
                // 无 default 时存在“无命中”落空路径，保守返回 false。
                n.arms.iter().any(|a| a.pats.is_empty())
                    && !n.arms.is_empty()
                    && n.arms.iter().all(|a| self.block_must_exit_block(&a.body))
            }
            Stmt::Simple { lhs, .. } => matches!(&lhs.k, Expr::Call { .. }),
            Stmt::Unsafe { body } => self.block_must_exit_block(body),
            // try/catch 一定离开函数，当且仅当：finally 自己离开，或
            // 「没有 finally」且 try 体与每个 catch 体都离开
            //（未匹配的 catch 会按原路径 return fail，也算离开）。
            Stmt::TryCatch(n) => {
                if let Some(f) = &n.finally {
                    if self.block_must_exit_block(f) {
                        return true;
                    }
                }
                self.block_must_exit_block(&n.body)
                    && !n.catches.is_empty()
                    && n.catches.iter().all(|c| self.block_must_exit_block(&c.body))
            }
            _ => false,
        }
    }

    fn ifnode_must_exit(&self, n: &ast::IfNode) -> bool {
        let els = match &n.els {
            None => return false,
            Some(e) => e,
        };
        let then_ok = self.block_must_exit_block(&n.then_);
        match els {
            IfTail::Block(b) => then_ok && self.block_must_exit_block(b),
            IfTail::If(inner) => then_ok && self.ifnode_must_exit(&inner.k),
        }
    }

    pub fn expr_must_exit(&self, e: &ast::EPtr) -> bool {
        match &e.k {
            Expr::Call { .. } => true,
            Expr::If(n) => self.ifnode_must_exit(n),
            _ => false,
        }
    }

    pub fn block_returns(&self, b: Option<&ast::Block>) -> bool {
        match b {
            None => false,
            Some(b) => self.block_must_exit_block(b),
        }
    }

    pub fn block_value_type(&self, b: &ast::Block) -> Option<Ty> {
        let last = b.stmts.last()?;
        match &last.k {
            Stmt::Simple {
                lhs,
                op: None,
                rhs: None,
                incdec: None,
            } => self.ty_of(lhs.id),
            Stmt::If(..) | Stmt::Match(..) => self.ty_of(last.id),
            _ => Some(t_void()),
        }
    }

    pub fn cond_narrow(&mut self, cond: &ast::EPtr, truth: bool) -> HashMap<String, Ty> {
        let mut out = HashMap::new();
        match &cond.k {
            Expr::Binary { op, lhs, rhs } if *op == ast::BinaryOp::Eq || *op == ast::BinaryOp::Ne => {
                if let (Expr::Path { segs, .. }, Expr::NullLit) = (&lhs.k, &rhs.k) {
                    if (*op == ast::BinaryOp::Eq && !truth) || (*op == ast::BinaryOp::Ne && truth) {
                        // x == null 为假 / x != null 为真：x 不为 null，若是可空则窄化为内层类型
                        let name = segs[0].clone();
                        if let Some(ty) = self.slot(&lhs.id).and_then(|s| s.ty.as_ref()) {
                            if let TyS::Nullable(inner) = &**ty {
                                out.insert(name, inner.clone());
                            }
                        }
                    }
                }
                if let (Expr::Path { segs, .. }, Expr::NullLit) = (&rhs.k, &lhs.k) {
                    if (*op == ast::BinaryOp::Eq && !truth) || (*op == ast::BinaryOp::Ne && truth) {
                        let name = segs[0].clone();
                        if let Some(ty) = self.slot(&rhs.id).and_then(|s| s.ty.as_ref()) {
                            if let TyS::Nullable(inner) = &**ty {
                                out.insert(name, inner.clone());
                            }
                        }
                    }
                }
            }
            Expr::IsType { kind: IsTypeKind::IsAs, expr, target, .. } if truth => {
                // `is x as Type` 为真：若 x 是联合且包含目标类型，窄化 x 为目标类型
                if let Some(inner) = expr {
                    if let Expr::Path { segs, .. } = &inner.k {
                        if segs.len() == 1 {
                            let name = segs[0].clone();
                            if let Some(et) = self.slot(&inner.id).and_then(|s| s.ty.clone()) {
                                if let TyS::Union(members) = &*et {
                                    if let Some(target) = target {
                                        let rt = self.resolve_type(target);
                                        if members.iter().any(|m| **m == *rt) {
                                            out.insert(name, rt);
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
            Expr::Unary { op, operand, .. } if *op == ast::UnaryOp::Not => {
                return self.cond_narrow(operand, !truth);
            }
            _ => {}
        }
        out
    }

    pub fn check_cond(&mut self, e: &ast::EPtr, what: &str) {
        let t = self.check_expr(e, Some(&t_bool()));
        if matches!(&*t, TyS::Object) {
            self.err("E5002", &e.tok, "T-10", "`object` 不能直接作为条件；先落到 bool 变量或写 `bool(o)`", &[]);
        } else if t != t_bool() {
            self.err("E4002", &e.tok, "文稿 5.1", "`{0}` 的条件必须是 bool，得到 {1}", &[&what, &self.ts(&t)]);
        }
    }

    // ---------------------------------------------------------------- for

    fn check_for(&mut self, s: &ast::SPtr) {
        let (label, kind, body) = match &s.k {
            Stmt::For { label, kind, body } => (label, kind, body),
            _ => return,
        };
        match kind {
            ast::ForKind::Range { var, lo, hi, inclusive, step } => {
                self.check_expr(lo, Some(&t_int()));
                self.check_expr(hi, Some(&t_int()));
                let lo_t = self.ty_of(lo.id).unwrap_or_else(t_object);
                let hi_t = self.ty_of(hi.id).unwrap_or_else(t_object);
                if !(is_int(&lo_t) && is_int(&hi_t)) {
                    self.err("E4009", &s.tok, "文稿 5.2", "range 两端必须是 int", &[]);
                }
                // 步长检查：必须是 int，且不能为 0（0 步长会导致死循环或无进展）。
                if let Some(step_expr) = step {
                    self.check_expr(step_expr, Some(&t_int()));
                    let step_t = self.ty_of(step_expr.id).unwrap_or_else(t_object);
                    if !is_int(&step_t) {
                        self.err("E4010", &step_expr.tok, "文稿 5.2", "range 步长必须是 int", &[]);
                    } else if let ast::Expr::IntLit { value, .. } = &step_expr.k {
                        if *value == 0 {
                            self.err("E4011", &step_expr.tok, "文稿 5.2", "range 步长不能为 0", &[]);
                        }
                    }
                }
                self.loop_depth += 1;
                if let Some(l) = label {
                    if self.loop_labels.contains(l) {
                        self.err("E6008", &s.tok, "文稿 5.2", "循环标签 `{0}` 重复", &[&l]);
                    }
                    self.loop_labels.push(l.clone());
                }
                self.push_scope();
                let vi = self.declare(var, t_int(), false, &s.tok);
                vi.borrow_mut().is_used = true; // 循环变量隐式被 for 控制使用，不报 W1005
                self.check_loop_body(body, std::slice::from_ref(var));
                // 警告：隐式 step=1 时，循环体内若再手动给循环变量赋值，实际步长会变为 2，容易跳过值。
                if step.is_none() {
                    if self.block_assigns_var(body, var) {
                        self.warn("W1010", &s.tok, "文稿 5.2",
                            "循环变量 `{0}` 已由 for 隐式自增（step=1），循环体内再手动赋值会导致实际步长为 2，请检查是否意图如此",
                            &[var]);
                    }
                }
                self.pop_scope();
                if label.is_some() {
                    self.loop_labels.pop();
                }
                self.loop_depth -= 1;
            }
            ast::ForKind::CStyle { init, cond, step } => {
                // 检查 init：支持表达式或变量声明（Go `i := 0`、C `int i = 0`、ax `var i = 0`）
                if let Some(init) = init {
                    match init {
                        ast::ForInit::Expr { expr } => {
                            // 表达式形式的 init（如 `j`、`i = 0`），仅做类型检查
                            self.check_expr(expr, None);
                        }
                        ast::ForInit::VarDecl { names, inits, .. } => {
                            if names.is_empty() {
                                self.err("E3002", &s.tok, "文稿 3.3", "变量声明至少需要一个变量名", &[]);
                            } else if !inits.is_empty() && inits.len() != names.len() {
                                self.err(
                                    "E4027",
                                    &s.tok,
                                    "T-38",
                                    "变量个数与初值个数不符：{0} 个变量，{1} 个初值",
                                    &[&names.len(), &inits.len()],
                                );
                            } else {
                                for (i, name) in names.iter().enumerate() {
                                    // 先检查初值表达式并推断类型（for 循环变量始终推断，无显式类型）
                                    let var_ty = if i < inits.len() {
                                        let inferred_ty = self.check_expr(&inits[i], None);
                                        if matches!(&*inferred_ty, TyS::Null | TyS::Void | TyS::Range | TyS::Never) {
                                            t_object()
                                        } else {
                                            inferred_ty
                                        }
                                    } else {
                                        t_object()
                                    };
                                    let vi = self.declare(name, var_ty.clone(), false, &s.tok);
                                    vi.borrow_mut().is_used = true; // for 循环控制变量，不报 W1005
                                    if i < inits.len() {
                                        self.coerce(&inits[i], &var_ty, "for 循环变量初始化");
                                    }
                                }
                            }
                        }
                    }
                }
                // 检查 cond（可选，省略表示死循环）
                if let Some(cond_expr) = cond {
                    self.check_expr(cond_expr, None);
                }
                // 检查 step：支持 `i++` / `i--` 以及普通表达式
                if let Some(step) = step {
                    match step {
                        ast::ForStep::IncDec { lhs, op } => {
                            self.check_expr(lhs, None);
                            // 操作数必须是简单变量路径
                            if let ast::Expr::Path { segs, .. } = &lhs.k {
                                if segs.len() != 1 {
                                    self.err("E4001", &lhs.tok, "文稿 3.3", "`{0}` 只能作用于简单变量", &[&op.as_str()]);
                                }
                            } else {
                                self.err("E4001", &lhs.tok, "文稿 3.3", "`{0}` 只能作用于简单变量", &[&op.as_str()]);
                            }
                        }
                        ast::ForStep::Expr { expr } => {
                            self.check_expr(expr, None);
                        }
                    }
                }
                self.loop_depth += 1;
                if let Some(l) = label {
                    if self.loop_labels.contains(l) {
                        self.err("E6008", &s.tok, "文稿 5.2", "循环标签 `{0}` 重复", &[&l]);
                    }
                    self.loop_labels.push(l.clone());
                }
                self.check_loop_body(body, &[]);
                if label.is_some() {
                    self.loop_labels.pop();
                }
                self.loop_depth -= 1;
            }
            ast::ForKind::Iter { var, var2, iterable } => {
                let kv = var2.is_some();
                let t = self.check_expr(iterable, None);
                let elem: Ty;
                let mut elem2: Ty = t_int();
                if kv {
                    match &*t {
                        TyS::Map(k, v) => {
                            elem = k.clone();
                            elem2.clone_from(v);
                        }
                        TyS::Array(e, _) => {
                            elem = t_int(); // 索引为 int
                            elem2 = e.clone(); // 值为数组元素类型
                        }
                        _ => {
                            self.err("E4025", &iterable.tok, "文稿 5.2", "`(k, v) in` 只能遍历 map 或数组，得到 {0}", &[&self.ts(&t)]);
                            elem = t_int();
                        }
                    }
                } else {
                    elem = match &*t {
                        TyS::Array(e, _) => e.clone(),
                        TyS::Str => t_string(),
                        TyS::Map(k, _) => k.clone(),
                        TyS::Range => t_int(),
                        _ => {
                            self.err("E4025", &iterable.tok, "文稿 5.2", "{0} 不能遍历（只支持数组、map、string、range）", &[&self.ts(&t)]);
                            t_object()
                        }
                    };
                }
                let target = match &iterable.k {
                    Expr::Path { segs, .. } => Some(segs[0].clone()),
                    _ => None,
                };
                if let Some(tg) = &target {
                    self.iter_targets.push(tg.clone());
                }
                self.loop_depth += 1;
                if let Some(l) = label {
                    if self.loop_labels.contains(l) {
                        self.err("E6008", &s.tok, "文稿 5.2", "循环标签 `{0}` 重复", &[&l]);
                    }
                    self.loop_labels.push(l.clone());
                }
                self.push_scope();
                if kv {
                    let (v1, v2) = (var.clone(), var2.clone().unwrap());
                    let vi1 = self.declare(&v1, elem, false, &s.tok);
                    vi1.borrow_mut().is_used = true; // 循环变量隐式被 for 控制使用，不报 W1005
                    let vi2 = self.declare(&v2, elem2, false, &s.tok);
                    vi2.borrow_mut().is_used = true; // 循环变量隐式被 for 控制使用，不报 W1005
                } else {
                    let vi = self.declare(var, elem, false, &s.tok);
                    vi.borrow_mut().is_used = true; // 循环变量隐式被 for 控制使用，不报 W1005
                }
                let mut lv: Vec<String> = Vec::new();
                if kv {
                    lv.push(var.clone());
                    lv.push(var2.clone().unwrap());
                } else {
                    lv.push(var.clone());
                }
                self.check_loop_body(body, &lv);
                self.pop_scope();
                if label.is_some() {
                    self.loop_labels.pop();
                }
                self.loop_depth -= 1;
                if target.is_some() {
                    self.iter_targets.pop();
                }
            }
        }
    }

    /// 递归检查块内是否对指定变量名做了直接赋值（`v = ...` 或 `v += ...` 等）。
    /// 用于检测 Range for 隐式 step 时，循环体内是否又手动修改循环变量。
    fn block_assigns_var(&self, body: &ast::Block, var: &str) -> bool {
        for s in &body.stmts {
            if self.stmt_assigns_var(s, var) {
                return true;
            }
        }
        false
    }

    fn stmt_assigns_var(&self, s: &ast::SPtr, var: &str) -> bool {
        match &s.k {
            ast::Stmt::Simple { lhs, op, .. } => {
                if op.is_some() {
                    if let ast::Expr::Path { segs, .. } = &lhs.k {
                        if segs.first() == Some(&var.to_string()) {
                            return true;
                        }
                    }
                }
                false
            }
            ast::Stmt::Block(b) => self.block_assigns_var(b, var),
            ast::Stmt::If(n) => {
                self.block_assigns_var(&n.then_, var)
                    || n.els.as_ref().map_or(false, |e| match e {
                        ast::IfTail::Block(b) => self.block_assigns_var(b, var),
                        ast::IfTail::If(inner) => self.ifnode_assigns_var(inner, var),
                    })
            }
            ast::Stmt::For { kind, body, .. } => {
                match kind {
                    ast::ForKind::Range { var: lv, .. }
                    | ast::ForKind::Iter { var: lv, .. } => {
                        // 内层 for 的循环变量会 shadow 外层同名变量，不算对外层 var 的赋值；
                        // 但若内层 for 循环体内又赋了外层 var，仍需继续检查。
                        lv != var && self.block_assigns_var(body, var)
                    }
                    _ => self.block_assigns_var(body, var),
                }
            }
            _ => false,
        }
    }

    fn ifnode_assigns_var(&self, node: &ast::N<ast::IfNode>, var: &str) -> bool {
        self.block_assigns_var(&node.k.then_, var)
            || node.k.els.as_ref().map_or(false, |e| match e {
                ast::IfTail::Block(b) => self.block_assigns_var(b, var),
                ast::IfTail::If(inner) => self.ifnode_assigns_var(inner, var),
            })
    }

    // ---------------------------------------------------------------- return/throw/defer

    fn check_return(&mut self, s: &ast::SPtr) {
        let value = match &s.k {
            Stmt::Return { value } => value,
            _ => return,
        };
        let ret = match self.current_func {
            Some(f) => self.funcs[f].ret.clone(),
            None => t_void(),
        };

        // P6 async：async fn 的返回类型是 Future<T>，return expr 的 expr 类型应为 T；
        // bare return 仅在 Future(Void) 时合法。
        let (check_ty, _skip_coerce) = if self.in_async {
            let inner = match &*ret {
                TyS::Future(inner) => inner.clone(),
                _ => ret.clone(),
            };
            if matches!(&*inner, TyS::Void) {
                (None, false)
            } else {
                (Some(inner), false)
            }
        } else if matches!(&*ret, TyS::Void) {
            (None, false)
        } else {
            (Some(ret.clone()), false)
        };

        let value = match value {
            None => {
                let needs_value = if self.in_async {
                    match &*ret {
                        TyS::Future(inner) => !matches!(&**inner, TyS::Void),
                        _ => true,
                    }
                } else {
                    !matches!(&*ret, TyS::Void)
                };
                if needs_value && !self.in_main {
                    self.err("E4001", &s.tok, "T-5", "函数需要返回 {0}，但 `return` 没有值", &[&self.ts(&ret)]);
                }
                return;
            }
            Some(v) => v,
        };
        let t = self.check_expr(value, check_ty.as_ref());
        // E7010：ref 返回函数不得返回局部变量的引用（会悬垂，局部变量随函数结束而释放）
        if let Some(f) = self.current_func {
            // ref 返回：从 attrs 查询 @ref 属性
            if self.funcs[f].attrs.iter().any(|a| a.name == "ref") {
                if let Expr::Path { segs, .. } = &value.k {
                    if let Some(v) = self.lookup_var(&segs[0]) {
                        let vi = v.borrow();
                        if !vi.is_param {
                            self.err(
                                "E7010",
                                &value.tok,
                                "O-10",
                                "返回局部变量 `{0}` 的引用会悬垂（局部变量随函数结束而释放）",
                                &[&vi.name],
                            );
                        }
                    }
                }
            }
        }
        // E7011：禁止返回指向局部变量的指针（会悬垂，局部变量随函数结束而释放）
        // 覆盖 `&x`、`&&x`、`&arr[0]`、`&obj.field` 及 `var p = &x; return p;`。
        self.check_return_addr_escape(&value);
        // P6 async：async fn 的 ret 是 Future<T>，return expr 的实际类型应为 T
        let actual_ret_ty = if self.in_async {
            match &*ret {
                TyS::Future(inner) => inner.clone(),
                _ => ret.clone(),
            }
        } else {
            ret.clone()
        };

        if matches!(&*actual_ret_ty, TyS::Void) {
            if self.in_main {
                if t != t_int() {
                    self.coerce(value, &t_int(), "main 返回值");
                }
            } else if !matches!(&*t, TyS::Void | TyS::Never) {
                self.err("E4001", &value.tok, "T-5", "void 函数不能返回值", &[]);
            }
            return;
        }
        if self.in_main && actual_ret_ty != t_int() && t == t_int() {
            return;
        }
        self.coerce(value, &actual_ret_ty, "return");
        // 返回数组形参/全局时不能按 move 置零源：形参与调用方共享底层缓冲，
        // 调用方仍持有所有权。跳过 take 让后端走 container_elem_dup 深拷贝，
        // 返回独立缓冲，避免调用方变量与返回值双重释放。
        let ret_is_borrowed_array = self.skip_array_move(&actual_ret_ty, value);
        if self.moves(&actual_ret_ty) && !ret_is_borrowed_array {
            self.take(value);
        }
    }

    /// 检查 `return <expr>` 是否会把指向局部变量的地址逃逸出函数。
    /// 命中则报 E7011。覆盖：
    ///   - `return &x;` / `return &&x;`（x 为非参数局部变量）
    ///   - `return &arr[0];` / `return &obj.field;`（arr/obj 为非参数局部变量）
    ///   - `var p = &x; return p;`（p 的初值为局部地址，记于 `VarInfo.init_addr_of_local`）
    fn check_return_addr_escape(&mut self, value: &ast::EPtr) {
        match &value.k {
            Expr::AddrOf { operand, .. } => {
                // 直接 &x：res_of 为 Res::Local（保持既有行为；Res::Const 为 Res::Const，不在此处重复报错）
                let direct_target: Option<String> =
                    if let Some(Res::Local(vi)) = self.res_of(operand.id) {
                        let vi = vi.borrow();
                        if !vi.is_param {
                            Some(vi.name.clone())
                        } else {
                            None
                        }
                    } else {
                        None
                    };
                if let Some(name) = direct_target {
                    self.err_e7011(value, &name);
                    return;
                }
                // 递归/间接：&&x、&arr[0]、&obj.field —— 透过 place_key 找基础变量
                let pk = self.place_key(operand);
                if let Some(pk) = pk {
                    let base: Option<&str> = pk.split(|c| c == '.' || c == '[').next();
                    if let Some(b) = base {
                        let should_err = self.lookup_var(b).map_or(false, |v| {
                            let vi = v.borrow();
                            !vi.is_param && !vi.is_const
                        });
                        if should_err {
                            self.err_e7011(value, b);
                        }
                    }
                }
            }
            Expr::Path { segs, .. } => {
                // return p，其中 p 是由 `&<local>` 初始化的局部指针变量
                if segs.len() == 1 {
                    let target: Option<String> = self.lookup_var(&segs[0]).and_then(|v| {
                        let vi = v.borrow();
                        if !vi.is_param {
                            vi.init_addr_of_local.clone()
                        } else {
                            None
                        }
                    });
                    if let Some(t) = target {
                        self.err_e7011(value, &t);
                    }
                }
            }
            _ => {}
        }
    }

    fn err_e7011(&mut self, value: &ast::EPtr, target: &str) {
        self.err(
            "E7011",
            &value.tok,
            "O-11",
                        "返回指向局部变量 `{0}` 的指针会悬垂（局部变量随函数结束而释放）",
                        &[&target],
        );
    }

    /// 共享的 throw 语义检查（供 `Expr::Throw` 复用）。
    /// 检查：nothrow 函数禁止、auto_wrap 要求 result<T>/try 块、错误变体合法性、
    /// 消息必须为 string。不设置类型槽，由调用方自行设置。
    pub(crate) fn check_throw_semantics(&mut self, variant: &str, msg: &ast::EPtr, tok: &Tok) {
        let auto_wrap = variant.is_empty();
        if let Some(f) = self.current_func {
            // notthrow：从 attrs 查询 @nothrow 属性
            if self.funcs[f].attrs.iter().any(|a| a.name == "nothrow") {
                let fname = self.funcs[f].name.clone();
                self.err("E6014", tok, "文稿 10.1", "`nothrow` 函数 `{0}` 内不能 `throw`", &[&fname]);
                return;
            }
        }
        if auto_wrap {
            // `throw "msg"` 自动包装：
            // - 在 try 块内：错误通过 goto 跳转到 catch，不要求函数返回 result<T>
            // - 在 try 块外：必须在返回 result<T> 的函数内，自动包装为失败值返回
            if self.try_depth == 0 && !self.in_result {
                self.err("E6010", tok, "文稿 10.1", "`throw \"msg\"` 自动包装要求所在函数返回 result<...>（或在 try 块内使用）", &[]);
                return;
            }
        } else if !self.in_result && !self.in_main && self.try_depth == 0 {
            self.err("E6010", tok, "文稿 10.1", "`throw` 只能出现在返回 result<...> 的函数内或 try 块内（main 除外）", &[]);
        }
        let t = self.check_expr(msg, Some(&t_string()));
        if t != t_string() {
            self.err("E4001", &msg.tok, "T-5", "`throw` 的消息必须是 string", &[]);
        }
        if !auto_wrap {
            if !matches!(variant, "NotFound" | "Invalid" | "Money" | "IO") {
                self.err("E3027", tok, "文稿 10.1", "未知的错误变体 `error.{0}`（可用：NotFound/Invalid/Money/IO）", &[&variant]);
            }
        }
    }

    /// `try { } catch (error e) { } finally { }`
    ///
    /// try 体内 `try_depth` +1：`throw` 与失败展开有就地捕获目标，
    /// 不再要求所在函数返回 `result<...>`。
    /// catch 体按**外层**的 `try_depth` 检查 —— catch 里的 `throw` 不会被子句重新捕获
    /// （否则 `catch (error e) { throw e }` 会自己吃自己），只能交给外层或函数出口。
    fn check_try_catch(&mut self, s: &ast::SPtr) {
        let n = match &s.k {
            Stmt::TryCatch(n) => n,
            _ => return,
        };
        self.sl(s.id).ty = Some(t_void());

        self.push_scope();
        self.try_depth += 1;
        self.try_loop_base.push(self.loop_depth);
        for st in &n.body.stmts {
            self.check_stmt(st);
        }
        self.try_loop_base.pop();
        self.try_depth -= 1;
        self.pop_scope();

        let mut seen: Vec<String> = Vec::new();
        let mut fallback_at: Option<usize> = None;
        for (i, c) in n.catches.iter().enumerate() {
            if let Some(k) = fallback_at {
                self.err("E6012", &c.variant_tok, "文稿 10.2", "`catch (error e)` 已捕获全部错误，后面的 catch 永远不会执行", &[]);
                let _ = k;
            }
            match &c.variant {
                None => fallback_at = Some(i),
                Some(v) => {
                    if !matches!(v.as_str(), "NotFound" | "Invalid" | "Money" | "IO") {
                        self.err("E3027", &c.variant_tok, "文稿 10.1", "未知的错误变体 `error.{0}`（可用：NotFound/Invalid/Money/IO）", &[&v]);
                    } else if seen.iter().any(|x| x == v) {
                        self.err("E6012", &c.variant_tok, "文稿 10.2", "`catch (error.{0} ...)` 重复，前一个已经接住这类错误", &[&v]);
                    } else {
                        seen.push(v.clone());
                    }
                }
            }
            self.push_scope();
            self.declare(&c.name, t_error(), true, &c.name_tok);
            self.try_loop_base.push(self.loop_depth);
            for st in &c.body.stmts {
                self.check_stmt(st);
            }
            self.try_loop_base.pop();
            self.pop_scope();
        }

        if let Some(f) = &n.finally {
            self.try_loop_base.push(self.loop_depth);
            self.check_block(f, true);
            self.try_loop_base.pop();
        }
    }

    fn check_defer(&mut self, s: &ast::SPtr) {
        let call = match &s.k {
            Stmt::Defer { call } => call,
            _ => return,
        };
        if !matches!(&call.k, Expr::Call { .. } | Expr::MethodCall { .. } | Expr::SafeCall { .. }) {
            self.err("E2013", &call.tok, "文稿 5.4", "`defer` 后必须是一次调用", &[]);
        }
        self.in_defer += 1;
        self.check_expr(call, None);
        self.in_defer -= 1;
        self.sl(s.id).ty = Some(t_void());
        // E7008：此检查自首次发布即不可达（见 sema/mod.rs 行为契约），保留不触发
    }

    // ---------------------------------------------------------------- coerce / take

    pub fn coerce(&mut self, node: &ast::EPtr, dst: &Ty, what: &str) {
        // &x 现在作为一等值传递（赋值、参数、返回）：不再因 is_borrow 拦截，
        // 类型兼容性由 assignable 检查；悬垂指针由 E7011（return &local）兜底。
        let src = match self.ty_of(node.id) {
            Some(t) => t,
            None => return,
        };
        if matches!(&**dst, TyS::Void) {
            return;
        }
        if matches!(&*src, TyS::Never) {
            return;
        }
        // try 块内的隐式展开：`int x = f()` 中 f 返回 result<int>，
        // 等价于自动补了 `try` —— 失败跳到本块的 catch。
        if self.try_depth > 0 {
            if let TyS::Result(inner) = &*src {
                let inner = inner.clone();
                if !matches!(&*inner, TyS::Void | TyS::Never) {
                    let r2 = assignable(&inner, dst, self, true);
                    if !matches!(r2, AssignResult::No(_)) {
                        let s = self.sl(node.id);
                        s.ty = Some(dst.clone());
                        s.implicit_try = true;
                        s.implicit_try_res = Some(src.clone());
                        if let AssignResult::Conv(kind) = r2 {
                            s.conv = Some(kind);
                            s.conv_to = Some(dst.clone());
                        }
                        return;
                    }
                }
            }
        }
        let r = assignable(&src, dst, self, true);
        // 泛型函数值实例化：`func(int) int f = id` 其中 id 是含 TyS::Param 的泛型函数
        // 按 dst 的具体 func(ps, ret) 统一导出类型实参、单态化实例、写回 slot。
        if matches!(r, AssignResult::No(_))
            && matches!(&**dst, TyS::Func(..))
            && !self.ty_contains_param(dst)
            && matches!(&*src, TyS::Func(..))
            && self.ty_contains_param(&src)
        {
            let (f, fname, module, generics, params, ret, vis, is_static, is_override, is_nogc, is_deprecated, attrs, body, owner, parent) = {
                if let Some(Res::Func(fid)) = self.sl(node.id).res.clone() {
                    let fi = &self.funcs[fid];
                    if fi.generics.is_empty() {
                        // 非泛型函数不走此分支
                        (0, String::new(), String::new(), Vec::new(), Vec::new(), t_void(), String::new(), false, false, false, false, Vec::new(), None, None, None)
                    } else {
                        (
                            fid,
                            fi.name.clone(),
                            fi.module.clone(),
                            fi.generics.clone(),
                            fi.params.clone(),
                            fi.ret.clone(),
                            fi.vis.clone(),
                            fi.method_kind.is_static(),
                            fi.method_kind.is_override(),
                            fi.is_nogc,
                            fi.is_deprecated,
                            fi.attrs.clone(),
                            fi.body,
                            fi.owner,
                            fi.parent,
                        )
                    }
                } else {
                    (0, String::new(), String::new(), Vec::new(), Vec::new(), t_void(), String::new(), false, false, false, false, Vec::new(), None, None, None)
                }
            };

            if generics.is_empty() {
                // 无泛型参数，跳过实例化，走正常错误路径
            } else {
                let names: Vec<String> = generics.iter().map(|g| g.0.clone()).collect();
                let (dst_ps, dst_ret) = match &**dst {
                    TyS::Func(ps, ret, _) => (ps, ret),
                    _ => unreachable!(),
                };
                let (src_ps, src_ret) = match &*src {
                    TyS::Func(ps, ret, _) => (ps, ret),
                    _ => unreachable!(),
                };
                let mut subst: HashMap<String, Ty> = HashMap::new();
                self.unify(src_ret, dst_ret, &names, &mut subst);
                for (sp, dp) in src_ps.iter().zip(dst_ps.iter()) {
                    self.unify(sp, dp, &names, &mut subst);
                }
                let all_resolved = names.iter().all(|n| subst.contains_key(n));
                if all_resolved {
                    let generic_args: Vec<Ty> = names.iter().map(|n| subst[n].clone()).collect();
                    // 若类型实参不满足泛型约束，不实例化、不写回 slot，走下面的 AssignResult 错误路径
                    if self.check_generic_constraints(&generics, &subst, &node.tok) {
                        let mangle = self.mangle_inst(&fname, &generic_args);
                        let mut target_f = f;
                        if let Some(&inst) = self.inst_registry.get(&mangle) {
                            target_f = inst;
                        } else if self.inst_registry.contains_key(&mangle) {
                            target_f = self.inst_registry[&mangle];
                        } else {
                            let depth = self.cur_gdepth + 1;
                            let check_body = depth <= 64;
                            if !check_body && !self.depth_err_reported {
                                self.err(
                                    "E4038",
                                    &node.tok,
                                    "T-37",
                                    "泛型实例化递归超过 64 层：`{0}`",
                                    &[&mangle],
                                );
                                self.depth_err_reported = true;
                            }
                            if self.inst_registry.contains_key(&mangle) {
                                target_f = self.inst_registry[&mangle];
                            } else {
                                let subst_map: HashMap<String, Ty> = generics
                                    .iter()
                                    .zip(generic_args.iter())
                                    .map(|((g, _), t)| (g.clone(), t.clone()))
                                    .collect();
                                let params2: Vec<(String, Ty, Option<BorrowKind>)> = params
                                    .iter()
                                    .map(|(n, t, b)| {
                                        let t2 = self.subst_ty(t, &subst_map);
                                        (n.clone(), self.concretize(&t2, &node.tok), b.clone())
                                    })
                                    .collect();
                                let r2 = self.subst_ty(&ret, &subst_map);
                                let ret2 = self.concretize(&r2, &node.tok);
                                let inst_fi = crate::sema::FuncInfo {
                    fn_attrs: None,
                                    ctor_init: None,
                                    name: fname.clone(),
                                    tok: node.tok.clone(),
                                    module,
                                    owner,
                                    params: params2,
                                    param_defaults: self.funcs[f].param_defaults.clone(),
                                    ret: ret2,
                                    generics: Vec::new(),
                                    vis,
                                    method_kind: if is_override { MethodKind::Override } else if is_static { MethodKind::Static } else { MethodKind::Plain },
                                is_nogc: is_nogc,
                                is_deprecated: is_deprecated,
                                attrs: self.funcs[f].attrs.clone(),
                                body,
                                    implicit: false,
                                    gdepth: depth,
                                    mangle: Some(mangle.clone()),
                                    is_extension: self.funcs[f].is_extension,
                                    is_extern: false,
                                    parent,
                                    nested: BTreeMap::new(),
                                    varargs: false,
                                    varargs_pack: false,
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
                        let s = self.sl(node.id);
                        s.func = Some(target_f);
                        s.ty = Some(dst.clone());
                        s.generic_args = generic_args;
                        return;
                    }
                    // 约束不满足（E4036 已由 check_generic_constraints 报告），
                    // 不实例化，不写回 target_f，避免落到 match r 报告重复的 E4001
                    let s = self.sl(node.id);
                    s.func = Some(f);
                    s.ty = Some(dst.clone());
                    return;
                }
            }
        }
        match r {
            AssignResult::Yes => {
                if matches!(&*src, TyS::Nullable(_)) && matches!(&**dst, TyS::Nullable(_)) && src != *dst {
                    self.sl(node.id).conv = Some("nullwrap");
                }
            }
            AssignResult::Conv(kind) => {
                let s = self.sl(node.id);
                s.conv = Some(kind);
                s.conv_to = Some(dst.clone());
            }
            AssignResult::No(_) => {
                if matches!(&*src, TyS::Record(_)) && matches!(&**dst, TyS::Object) {
                    self.err("E4029", &node.tok, "T-28", "record 不能装箱到 object", &[]);
                    return;
                }
                if matches!(&*src, TyS::Record(_)) {
                    self.err("E4034", &node.tok, "T-27", "record 不能作为参数/返回值/赋给 {0}；请定义命名 struct", &[&self.ts(dst)]);
                    return;
                }
                if matches!(&*src, TyS::Nullable(_)) {
                    self.err("E4001", &node.tok, "T-19", "可空值 `{0}` 不能直接赋给 `{1}`，请先判空", &[&self.ts(&src), &self.ts(dst)]);
                    return;
                }
                if matches!(&*src, TyS::Object) && !matches!(&**dst, TyS::Object) {
                    self.err("E5002", &node.tok, "T-10", "`object` 不能直接当 {0} 用；先落到具体类型的变量，或写 `{1}(o)`", &[&self.ts(dst), &self.ts(dst)]);
                    return;
                }
                if is_numeric(&src) && is_numeric(dst) && src != *dst {
                    self.err("E4003", &node.tok, "T-8", "{0} 与 {1} 之间没有隐式转换，请写 `{2}(x)`", &[&self.ts(&src), &self.ts(dst), &self.ts(dst)]);
                    return;
                }
                self.err("E4001", &node.tok, "T-5", "类型不匹配：期望 {0}，得到 {1}（{2}）", &[&self.ts(dst), &self.ts(&src), &what]);
            }
        }
    }

    pub fn take(&mut self, node: &ast::EPtr) {
        match &node.k {
            Expr::Path { segs, .. } => {
                if let Some(v) = self.lookup_var(&segs[0]) {
                    // O-12：move 前检查是否有活跃借用，防止移动被借用的对象
                    if let Some(kind) = self.active_borrows.get(&segs[0]) {
                        let k = match kind {
                            BorrowKind::Const => "只读",
                            BorrowKind::Mut => "可变",
                        };
                        self.err(
                            "E7004",
                            &node.tok,
                            "O-12",
                            "变量 `{0}` 正在被{1}借用，不能移动或写入",
                            &[
                                &segs[0] as &dyn std::fmt::Display,
                                &k,
                            ],
                        );
                    }
                    v.borrow_mut().state = VarState::Moved;
                }
                self.sl(node.id).is_move = true;
            }
            Expr::FieldAccess { .. } | Expr::Index { .. } => {
                self.sl(node.id).is_move = true;
            }
            _ => {}
        }
        // O-12：move 视作独占使用，参与单语句借用冲突扫描
        if let Some(place) = self.place_key(node) {
            self.stmt_uses.push(StmtUse {
                place,
                kind: UseKind::Move,
                tok: node.tok.clone(),
            });
        }
    }

    /// 该表达式是否为「借用视图数组源」：形参数组或全局数组的路径。
    ///
    /// 形参数组按借用视图传递，与调用方共享底层缓冲、不拥有所有权；全局数组
    /// 由程序终点统一回收。二者作为赋值/声明初值/返回源时都不能按 move 置零
    /// （否则源被置空或出现共享缓冲悬垂），应跳过 take 让后端
    /// container_elem_dup / dup_helper 深拷贝出独立缓冲。
    /// 调用方需自行确认目标类型是 TyS::Array。
    fn is_borrowed_array_view(&self, e: &ast::EPtr) -> bool {
        matches!(&e.k, ast::Expr::Path { .. })
            && match self.res_of(e.id) {
                Some(Res::Local(vi)) => vi.borrow().is_param,
                Some(Res::Global(_)) => true,
                _ => false,
            }
    }

    /// 数组赋值/初始化是否应跳过 move（源为借用视图时走后端深拷贝）。
    fn skip_array_move(&self, t: &Ty, src: &ast::EPtr) -> bool {
        matches!(&**t, TyS::Array(..)) && self.is_borrowed_array_view(src)
    }

    pub fn moves(&self, t: &Ty) -> bool {
        // Phase 3 内存治理：map 与数组同为引用型容器——赋值/传参/返回一律 move，
        // 杜绝 struct 浅拷贝共享 entries/idx 堆块带来的双重释放。需要副本的用户
        // 显式调 maps.clone（ax_map_clone 深拷贝）。
        // Nullable(inner) 的载荷仍是引用型时同样必须 move：例如 User(Profile? p)
        // 把 Profile* 存进堆对象字段，若源变量不 move，退出作用域时局部变量与
        // 对象字段会各自 drop 同一指针（nullsafe_test.ax double free 根因）。
        matches!(&**t, TyS::Object | TyS::Map(..) | TyS::Drop(_))
            || self.is_ref(t)
            || match &**t {
                TyS::Nullable(inner) => self.moves(inner),
                _ => false,
            }
    }

    /// 函数实参是否触发所有权转移（move）。
    ///
    /// 数组实参按「借用视图」传递：形参不负责 drop，调用方保留所有权，
    /// 源变量调用后仍可继续使用（数组元素修改对调用方可见）；其余引用型
    /// （Map / Object / class / Nullable(引用)）维持 move，与赋值/返回语义一致。
    pub fn arg_moves(&self, expected: &Ty, is_borrow: bool) -> bool {
        if is_borrow || matches!(&**expected, TyS::Array(..)) {
            false
        } else {
            self.moves(expected)
        }
    }

    pub fn is_ref(&self, t: &Ty) -> bool {
        match &**t {
            TyS::Array(..) | TyS::Map(..) => true,
            TyS::Named(DefId::Id(id), _) => self
                .typedefs
                .get(*id as usize)
                .map_or(false, |d| d.kind == "class"),
            _ => false,
        }
    }

    /// 后端 var_decl 已为该类型注册 DropHelper/StrFree，作用域退出自动释放，
    /// 无需用户手写 free/defer free，故不触发 E7013。
    /// 覆盖：Object、Map、Drop、Error、Str、Nullable、Result、Slice、Handle、
    /// 所有 Array（固定数组无堆缓冲也无需释放）、
    /// class 类型、以及 is_ref 为 true 的引用类型。
    pub fn ty_auto_drop_backend(&self, t: &Ty) -> bool {
        // Nullable(_) 在 backend var_decl 中同样注册 DropHelper（ax_drop_N 递归
        // 释放 has 时的载荷），作用域退出即自动释放，不触发 E7013。
        matches!(&**t,
            TyS::Object | TyS::Map(..) | TyS::Drop(_) | TyS::Str | TyS::Nullable(_)
            | TyS::Error | TyS::Result(..) | TyS::Slice(_)
        ) || self.is_ref(t)
            || matches!(&**t, TyS::Named(DefId::Name("Handle"), _))
    }
}
