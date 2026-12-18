//! 宏展开（P1 宏系统 v1 表达式宏 / v2 语句宏 + 卫生性）。
//!
//! 声明形式：
//! ```text
//! macro max2(a, b) { a > b ? a : b }              // 表达式宏（v1）
//! macro swap(a, b) { int t = a; a = b; b = t; }   // 语句宏（v2）
//! ```
//! 两种体由 parser 用 mark/reset 试探判定：表达式解析成功且紧跟 `}` 为
//! 表达式宏，否则按语句块解析。
//!
//! 调用点：
//! - 表达式宏：`max2(x, y)` 出现在任意表达式位置——用实参表达式替换宏体
//!   形参（单段裸 `Path`），结果原位放回。
//! - 语句宏：`name(args);` 作为一条语句——宏体语句序列整体 splice 到所在
//!   块（可含多条语句、局部变量声明、控制流），随后逐条继续展开。
//!
//! 卫生性（v2）：宏体内声明的局部名字（变量/元组解构/局部 const、for 变量、
//! match 与 switch 绑定、catch 绑定、匿名函数形参）在展开时统一 gensym
//! 重命名为唯一名 `__axm<展开号>_<原名>`，体内引用按作用域栈同步改写。
//! 因此宏内临时变量既不与调用点同名变量冲突，也不会捕获调用点的同名变量；
//! 宏体内**未声明**的自由标识符保持原样，在调用点上下文中求值（与 C 宏一致，
//! 但避免了 C 宏的变量捕获坑）。
//!
//! 规则（文稿 L-macro）：
//! - 宏文件内有效；宏表在解析完成后统一收集（表内全部可见）
//! - 形参替换只作用于宏体中形参名的裸标识符
//! - 实参可能被求值多次（与 C 宏一致），带副作用的实参要小心
//! - 递归宏由展开深度上限兜底（`MAX_MACRO_DEPTH`，超限报 E2018）
//! - 宏名与函数名冲突时宏优先（展开先于 sema）
//! - 错误码：E2017 实参个数、E2018 深度、E2019 重名、E2020 空宏体、
//!   E2021 语句宏用在表达式位置
//!
//! 展开产生的节点（表达式**与语句**）整体重新编号（`next_id`），避免克隆体
//! 与原声明共享节点 id 导致 sema 槽位串写——语句 id 同样承载 sema 槽位
//! （varinfo / ty / const_value），必须一并重编号。

use std::collections::HashMap;

use crate::diag::Diags;
use crate::frontend::ast::{
    Block, CatchArm, Delimiter, EPtr, Expr, FragmentSpec, ForInit, ForKind, ForStep, IfNode, IfTail,
    Item, MacroBody, MacroRule, MatchNode, Member, Module, Pat, RepeatKind, SPart, SPtr, Stmt,
    SwitchNode, TokenTree, TryCatchNode, Ty,
};
use crate::frontend::lexer::{Lexer, StrPart, Tok, TokVal};
use crate::frontend::parser::Parser;

/// 宏递归展开深度上限
const MAX_MACRO_DEPTH: u32 = 64;

#[derive(Clone)]
struct MacroDef {
    params: Vec<String>,
    body: MacroBody,
}

/// macro_rules! 定义：一组规则，按顺序尝试匹配。
#[derive(Clone)]
struct MacroRulesDef {
    rules: Vec<MacroRule>,
}

/// 宏展开器：持有宏表、文件路径、节点 id 分配器与展开号计数器。
struct Expander<'a> {
    table: HashMap<String, MacroDef>,
    /// macro_rules! 表：名 → 规则列表
    macro_rules_table: HashMap<String, MacroRulesDef>,
    path: &'a str,
    next_id: u32,
    /// 宏展开序号：每次展开自增，作为 gensym 前缀，保证同一宏多次展开互不冲突
    exp_id: u32,
}

impl<'a> Expander<'a> {
    fn diag(&self, d: &mut Diags, code: &str, tok: &Tok, msg: String) {
        d.error(code, msg, self.path, tok.line, tok.col, tok.eline, tok.ecol, "L-macro");
    }

    // ---------------- 模块级 ----------------

    fn expand_module(&mut self, m: &mut Module, d: &mut Diags) {
        for it in &mut m.items {
            match &mut it.k {
                Item::FuncDecl { body, .. } => self.expand_block(body, d, 0),
                Item::ConstDecl { init, .. } => self.expand_expr(init, d, 0),
                Item::VarDecl { inits, .. } => {
                    for e in inits.iter_mut() {
                        self.expand_expr(e, d, 0);
                    }
                }
                Item::ClassDecl { members, .. } => {
                    for mem in members.iter_mut() {
                        match &mut mem.k {
                            Member::Ctor { body, .. } | Member::Method { body, .. } => {
                                self.expand_block(body, d, 0)
                            }
                            _ => {}
                        }
                    }
                }
                _ => {}
            }
        }
    }

    // ---------------- 语句展开（含语句宏 splice） ----------------

    fn expand_block(&mut self, b: &mut Block, d: &mut Diags, depth: u32) {
        let old = std::mem::take(&mut b.stmts);
        b.stmts = self.expand_stmts(old, d, depth);
    }

    /// 展开一组语句：命中语句宏的调用点按语句序列 splice（可能一进多出），
    /// 其余语句递归展开其内部表达式与嵌套块。
    fn expand_stmts(&mut self, stmts: Vec<SPtr>, d: &mut Diags, depth: u32) -> Vec<SPtr> {
        let mut out: Vec<SPtr> = Vec::with_capacity(stmts.len());
        for mut s in stmts {
            let inv = self.stmt_macro_invocation(&s);
            let mut spliced = false;
            if let Some((name, arg_exprs)) = inv {
                let def = self.table[&name].clone();
                if let MacroBody::Block(blk) = &def.body {
                    spliced = true;
                    if depth >= MAX_MACRO_DEPTH {
                        let msg = crate::diag_msg::tr(
                            d.lang,
                            "E2018",
                            "宏 `{0}` 展开深度超过 {1}（疑似递归宏）",
                            &[&name, &MAX_MACRO_DEPTH],
                        );
                        self.diag(d, "E2018", &s.tok, msg);
                    } else if def.params.len() != arg_exprs.len() {
                        let msg = crate::diag_msg::tr(
                            d.lang,
                            "E2017",
                            "宏 `{0}` 期望 {1} 个参数，实际得到 {2} 个",
                            &[&name, &def.params.len(), &arg_exprs.len()],
                        );
                        self.diag(d, "E2017", &s.tok, msg);
                    } else {
                        // 1. 实参先各自展开（底向上）
                        let mut args: Vec<EPtr> = Vec::with_capacity(arg_exprs.len());
                        for mut a in arg_exprs {
                            self.expand_expr(&mut a, d, depth);
                            args.push(a);
                        }
                        // 1.5 片段实参拆分（P2 宏片段）：BlockLit 实参对应的
                        //     形参为片段参数（整块 splice），其余沿用值替换
                        let mut frag_map: HashMap<String, Block> = HashMap::new();
                        let mut expr_params: Vec<String> = Vec::new();
                        let mut expr_args: Vec<EPtr> = Vec::new();
                        for (i, a) in args.into_iter().enumerate() {
                            match a.k {
                                Expr::BlockLit { body } => {
                                    frag_map.insert(def.params[i].clone(), body);
                                }
                                _ => {
                                    expr_params.push(def.params[i].clone());
                                    expr_args.push(a);
                                }
                            }
                        }
                        // 2. 克隆宏体 → 卫生性重命名 → 片段 splice → 形参替换
                        //    → 重编号
                        let mut body = blk.clone();
                        self.exp_id += 1;
                        Hyg::new(self.exp_id).run_block(&mut body);
                        if !frag_map.is_empty() {
                            // 片段 splice + 表达式位置检查（单次遍历）
                            self.splice_frags(&mut body, &frag_map, d);
                        }
                        subst_block(&mut body, &expr_params, &expr_args);
                        renumber_block(&mut body, &mut self.next_id);
                        // 3. 展开出的语句继续展开（含嵌套语句宏，深度 +1）
                        out.extend(self.expand_stmts(body.stmts, d, depth + 1));
                    }
                }
            }
            if spliced {
                continue;
            }
            let mut v = vec![s];
            self.expand_stmt(&mut v[0], d, depth);
            out.extend(v);
        }
        out
    }

    /// 判定语句是否为语句宏调用：`name(args);`（无赋值/自增，callee 为单段裸 Path）
    fn stmt_macro_invocation(&self, s: &SPtr) -> Option<(String, Vec<EPtr>)> {
        if let Stmt::Simple { lhs, op: None, rhs: None, incdec: None } = &s.k {
            if let Expr::Call { callee, args } = &lhs.k {
                if let Expr::Path { segs, args: tyargs } = &callee.k {
                    if segs.len() == 1 && tyargs.is_empty() && self.table.contains_key(&segs[0]) {
                        return Some((
                            segs[0].clone(),
                            args.iter().map(|a| a.k.expr.clone()).collect(),
                        ));
                    }
                }
            }
        }
        None
    }

    fn expand_stmt(&mut self, s: &mut SPtr, d: &mut Diags, depth: u32) {
        match &mut s.k {
            Stmt::Block(b) => self.expand_block(b, d, depth),
            Stmt::VarDecl { explicit_ty, inits, .. } => {
                if let Some(t) = explicit_ty {
                    walk_ty(t, &mut |x| self.expand_expr(x, d, depth));
                }
                for e in inits.iter_mut() {
                    self.expand_expr(e, d, depth);
                }
            }
            Stmt::VarTuple { init, .. } => self.expand_expr(init, d, depth),
            Stmt::Const { ty, init, .. } => {
                if let Some(t) = ty {
                    walk_ty(t, &mut |x| self.expand_expr(x, d, depth));
                }
                self.expand_expr(init, d, depth);
            }
            Stmt::Simple { lhs, rhs, .. } => {
                self.expand_expr(lhs, d, depth);
                if let Some(r) = rhs {
                    self.expand_expr(r, d, depth);
                }
            }
            Stmt::TupleAssign { lhs, rhs } => {
                for e in lhs.iter_mut() {
                    self.expand_expr(e, d, depth);
                }
                for e in rhs.iter_mut() {
                    self.expand_expr(e, d, depth);
                }
            }
            Stmt::If(n) => self.expand_if_node(n, d, depth),
            Stmt::Match(m) => {
                self.expand_expr(&mut m.scrutinee, d, depth);
                for arm in &mut m.arms {
                    walk_pat(&mut arm.pat.k, &mut |x| self.expand_expr(x, d, depth));
                    self.expand_expr(&mut arm.body, d, depth);
                }
            }
            Stmt::Switch(sw) => {
                if let Some(scr) = &mut sw.scrutinee {
                    self.expand_expr(scr, d, depth);
                }
                for arm in &mut sw.arms {
                    for p in &mut arm.pats {
                        walk_pat(&mut p.k, &mut |x| self.expand_expr(x, d, depth));
                    }
                    self.expand_block(&mut arm.body, d, depth);
                }
            }
            Stmt::For { label: _, kind, body } => {
                match kind {
                    ForKind::Range { lo, hi, step, .. } => {
                        self.expand_expr(lo, d, depth);
                        self.expand_expr(hi, d, depth);
                        if let Some(e) = step { self.expand_expr(e, d, depth); }
                    }
                    ForKind::Iter { iterable, .. } | ForKind::Kv { iterable, .. } => {
                        self.expand_expr(iterable, d, depth);
                    }
                    ForKind::CStyle { init, cond, step } => {
                        if let Some(init) = init {
                            match init {
                                ForInit::Expr { expr } => self.expand_expr(expr, d, depth),
                                ForInit::VarDecl { names: _, inits, .. } => {
                                    for e in inits {
                                        self.expand_expr(e, d, depth);
                                    }
                                }
                            }
                        }
                        if let Some(e) = cond { self.expand_expr(e, d, depth); }
                        if let Some(step) = step {
                            match step {
                                ForStep::IncDec { lhs, .. } => self.expand_expr(lhs, d, depth),
                                ForStep::Expr { expr } => self.expand_expr(expr, d, depth),
                            }
                        }
                    }
                }
                self.expand_block(body, d, depth);
            }
            Stmt::While { cond, body, .. } => {
                self.expand_expr(cond, d, depth);
                self.expand_block(body, d, depth);
            }
            Stmt::Return { value: Some(v) } => self.expand_expr(v, d, depth),
            Stmt::Throw { msg, .. } => self.expand_expr(msg, d, depth),
            Stmt::TryCatch(n) => {
                self.expand_block(&mut n.body, d, depth);
                for c in &mut n.catches {
                    self.expand_block(&mut c.body, d, depth);
                }
                if let Some(f) = &mut n.finally {
                    self.expand_block(f, d, depth);
                }
            }
            Stmt::Defer { scope: _, call } => self.expand_expr(call, d, depth),
            Stmt::Unsafe { body } => self.expand_block(body, d, depth),
            Stmt::Arena { arena_var: _, body } => self.expand_block(body, d, depth),
            Stmt::With { expr, name: _, body } => {
                self.expand_expr(expr, d, depth);
                self.expand_block(body, d, depth);
            }
            Stmt::Lock { expr, body } => {
                self.expand_expr(expr, d, depth);
                self.expand_block(body, d, depth);
            }
            Stmt::StaticAssert { cond, .. } => self.expand_expr(cond, d, depth),
            Stmt::StaticIf { cond, then_stmts, else_stmts, .. } => {
                self.expand_expr(cond, d, depth);
                for sp in then_stmts.iter_mut().chain(else_stmts.iter_mut()) {
                    self.expand_stmt(sp, d, depth);
                }
            }
            Stmt::Break { .. } | Stmt::Continue { .. } | Stmt::Return { value: None } => {}
            Stmt::Go { call } => self.expand_expr(call, d, depth),
            Stmt::ChanOp { lhs, rhs, .. } => {
                self.expand_expr(lhs, d, depth);
                self.expand_expr(rhs, d, depth);
            }
            Stmt::Select { cases, default: _ } => {
                for c in cases.iter_mut() {
                    self.expand_expr(&mut c.lhs, d, depth);
                    self.expand_expr(&mut c.rhs, d, depth);
                    self.expand_block(&mut c.body, d, depth);
                }
            }
        }
    }

    fn expand_if_node(&mut self, n: &mut IfNode, d: &mut Diags, depth: u32) {
        self.expand_expr(&mut n.cond, d, depth);
        self.expand_block(&mut n.then_, d, depth);
        if let Some(tail) = &mut n.els {
            match tail {
                IfTail::Block(b) => self.expand_block(b, d, depth),
                IfTail::If(nn) => self.expand_if_node(&mut nn.k, d, depth),
            }
        }
    }

    // ---------------- 表达式展开 ----------------

    /// 片段 splice + 表达式位置检查（单次遍历，P2 宏片段）：
    /// - 片段形参的裸语句使用点（`b;`）→ 整块替换为片段语句。每个使用点
    ///   独立克隆片段块并独立 Hyg（前缀 `__axm<新展开号>_`），片段内声明的
    ///   局部名在多次使用点之间、与宏体、与调用点都互不冲突；
    /// - 片段形参的其他出现（表达式位置：`b + 1` / `b()` 等）→ E2024。
    /// 遍历先于 splice 进行（片段内容来自调用点，其中的自由标识符即便与
    /// 片段形参同名也不该被检查），因此不会误报。
    fn splice_frags(&mut self, b: &mut Block, frags: &HashMap<String, Block>, d: &mut Diags) {
        let old = std::mem::take(&mut b.stmts);
        let mut out: Vec<SPtr> = Vec::with_capacity(old.len());
        for mut s in old {
            if let Some(fname) = bare_frag_param(&s, frags) {
                let mut fb = frags[&fname].clone();
                self.exp_id += 1;
                Hyg::new(self.exp_id).run_block(&mut fb);
                out.extend(fb.stmts);
                continue;
            }
            self.splice_stmt(&mut s, frags, d);
            out.push(s);
        }
        b.stmts = out;
    }

    fn splice_stmt(&mut self, s: &mut SPtr, frags: &HashMap<String, Block>, d: &mut Diags) {
        // 带嵌套语句块的语句：逐个进入块递归（裸片段语句在其中同样合法），
        // 其余子表达式按表达式位置检查
        match &mut s.k {
            Stmt::Block(bb) => self.splice_frags(bb, frags, d),
            Stmt::If(n) => self.splice_if(n, frags, d),
            Stmt::While { cond, body, .. } => {
                self.splice_tree(cond, frags, d);
                self.splice_frags(body, frags, d);
            }
            Stmt::For { kind, body, .. } => {
                match kind {
                    ForKind::Range { lo, hi, step, .. } => {
                        self.splice_tree(lo, frags, d);
                        self.splice_tree(hi, frags, d);
                        if let Some(e) = step { self.splice_tree(e, frags, d); }
                    }
                    ForKind::Iter { iterable, .. } | ForKind::Kv { iterable, .. } => {
                        self.splice_tree(iterable, frags, d);
                    }
                    ForKind::CStyle { init, cond, step } => {
                        if let Some(init) = init {
                            match init {
                                ForInit::Expr { expr } => self.splice_tree(expr, frags, d),
                                ForInit::VarDecl { names: _, inits, .. } => {
                                    for e in inits {
                                        self.splice_tree(e, frags, d);
                                    }
                                }
                            }
                        }
                        if let Some(e) = cond { self.splice_tree(e, frags, d); }
                        if let Some(step) = step {
                            match step {
                                ForStep::IncDec { lhs, .. } => self.splice_tree(lhs, frags, d),
                                ForStep::Expr { expr } => self.splice_tree(expr, frags, d),
                            }
                        }
                    }
                }
                self.splice_frags(body, frags, d);
            }
            Stmt::Switch(sw) => {
                if let Some(scr) = &mut sw.scrutinee {
                    self.splice_tree(scr, frags, d);
                }
                for arm in &mut sw.arms {
                    for p in &mut arm.pats {
                        let mut g = |x: &mut EPtr| self.splice_tree(x, frags, d);
                        walk_pat(&mut p.k, &mut g);
                    }
                    self.splice_frags(&mut arm.body, frags, d);
                }
            }
            Stmt::Match(m) => {
                self.splice_tree(&mut m.scrutinee, frags, d);
                for arm in &mut m.arms {
                    walk_pat(&mut arm.pat.k, &mut |x| self.splice_tree(x, frags, d));
                    self.splice_tree(&mut arm.body, frags, d);
                }
            }
            Stmt::TryCatch(n) => {
                self.splice_frags(&mut n.body, frags, d);
                for c in &mut n.catches {
                    self.splice_frags(&mut c.body, frags, d);
                }
                if let Some(fb) = &mut n.finally {
                    self.splice_frags(fb, frags, d);
                }
            }
            Stmt::Unsafe { body } => self.splice_frags(body, frags, d),
            // 无嵌套语句块的语句：全部子表达式按表达式位置检查
            _ => {
                let mut f = |e: &mut EPtr| self.splice_tree(e, frags, d);
                walk_stmt_children(&mut s.k, &mut f);
            }
        }
    }

    fn splice_if(&mut self, n: &mut IfNode, frags: &HashMap<String, Block>, d: &mut Diags) {
        self.splice_tree(&mut n.cond, frags, d);
        self.splice_frags(&mut n.then_, frags, d);
        if let Some(tail) = &mut n.els {
            match tail {
                IfTail::Block(tb) => self.splice_frags(tb, frags, d),
                IfTail::If(nn) => self.splice_if(&mut nn.k, frags, d),
            }
        }
    }

    /// 表达式位置的片段形参检查（E2024）+ 表达式内嵌块的 splice 递归
    fn splice_tree(&mut self, e: &mut EPtr, frags: &HashMap<String, Block>, d: &mut Diags) {
        if let Expr::Path { segs, args } = &e.k {
            if args.is_empty() && segs.len() == 1 && frags.contains_key(&segs[0]) {
                let msg = crate::diag_msg::tr(
                    d.lang,
                    "E2024",
                    "宏体内的片段参数 `{0}` 只能作为独立语句使用（整块 splice），不能用在表达式位置",
                    &[&segs[0]],
                );
                self.diag(d, "E2024", &e.tok, msg);
                return;
            }
        }
        // 表达式内嵌块：语句位置延续——匿名函数体 / if 表达式分支 /
        // 块字面量（内层宏调用的片段实参，`m({ blk })` 转发语义）中，
        // 片段形参的裸语句同样合法，走块级 splice
        match &mut e.k {
            Expr::AnonFunc { body, .. } => {
                self.splice_frags(body, frags, d);
                return;
            }
            Expr::BlockLit { body } => {
                self.splice_frags(body, frags, d);
                return;
            }
            Expr::If(n) => {
                self.splice_if(n, frags, d);
                return;
            }
            _ => {}
        }
        let mut f = |x: &mut EPtr| self.splice_tree(x, frags, d);
        walk_children(&mut e.k, &mut f);
    }

    fn expand_expr(&mut self, e: &mut EPtr, d: &mut Diags, depth: u32) {
        // 该节点是否为宏调用：callee 是单段裸 Path 且命中宏表
        let call_name: Option<String> = match &e.k {
            Expr::Call { callee, .. } => match &callee.k {
                Expr::Path { segs, args } if segs.len() == 1 && args.is_empty() => {
                    if self.table.contains_key(&segs[0]) {
                        Some(segs[0].clone())
                    } else {
                        None
                    }
                }
                _ => None,
            },
            _ => None,
        };
        // 该节点是否为宏调用：callee 是单段裸 Path 且命中普通宏表或 macro_rules! 表
        let call_name: Option<String> = match &e.k {
            Expr::Call { callee, .. } => match &callee.k {
                Expr::Path { segs, args } if segs.len() == 1 && args.is_empty() => {
                    if self.table.contains_key(&segs[0]) || self.macro_rules_table.contains_key(&segs[0])
                    {
                        Some(segs[0].clone())
                    } else {
                        None
                    }
                }
                _ => None,
            },
            _ => None,
        };
        if let Some(name) = call_name {
            // 普通 macro 处理
            if self.table.contains_key(&name) {
                // 块片段实参（P2 宏片段）：表达式宏不接受块实参（E2023）。
                if let Expr::Call { args, .. } = &e.k {
                    if args.iter().any(|a| matches!(a.k.expr.k, Expr::BlockLit { .. })) {
                        let msg = crate::diag_msg::tr(
                            d.lang,
                            "E2023",
                            "块片段实参只能用于语句宏（`m({ ... })`），不能作为普通函数实参或表达式宏实参",
                            &[],
                        );
                        self.diag(d, "E2023", &e.tok, msg);
                        return;
                    }
                }
                // 语句宏不能用在表达式位置（E2021）
                if matches!(&self.table[&name].body, MacroBody::Block(_)) {
                    let msg = crate::diag_msg::tr(
                        d.lang,
                        "E2021",
                        "`{0}` 是语句宏，不能用在表达式位置（只能作为独立语句 `{0}(...);` 调用）",
                        &[&name],
                    );
                    self.diag(d, "E2021", &e.tok, msg);
                    return;
                }
                if depth >= MAX_MACRO_DEPTH {
                    let msg = crate::diag_msg::tr(
                        d.lang,
                        "E2018",
                        "宏 `{0}` 展开深度超过 {1}（疑似递归宏）",
                        &[&name, &MAX_MACRO_DEPTH],
                    );
                    self.diag(d, "E2018", &e.tok, msg);
                    return;
                }
                // 1. 先展开实参内部的宏调用（底向上）
                if let Expr::Call { args, .. } = &mut e.k {
                    for a in args.iter_mut() {
                        self.expand_expr(&mut a.k.expr, d, depth);
                    }
                }
                // 2. 取宏定义并核对实参个数
                let def = self.table[&name].clone();
                let arg_exprs: Vec<EPtr> = match &e.k {
                    Expr::Call { args, .. } => args.iter().map(|a| a.k.expr.clone()).collect(),
                    _ => unreachable!(),
                };
                if def.params.len() != arg_exprs.len() {
                    let msg = crate::diag_msg::tr(
                        d.lang,
                        "E2017",
                        "宏 `{0}` 期望 {1} 个参数，实际得到 {2} 个",
                        &[&name, &def.params.len(), &arg_exprs.len()],
                    );
                    self.diag(d, "E2017", &e.tok, msg);
                    return; // 保留原调用点，让 sema 按常规调用继续检查
                }
                // 3. 克隆宏体 → 卫生性重命名 → 形参替换 → 重编号 → 原位替换调用点
                let mut body: EPtr = match &def.body {
                    MacroBody::Expr(x) => Box::new((**x).clone()),
                    MacroBody::Block(_) => unreachable!(),
                };
                self.exp_id += 1;
                Hyg::new(self.exp_id).run_expr(&mut body);
                subst(&mut body, &def.params, &arg_exprs);
                renumber(&mut body, &mut self.next_id);
                *e = body;
                // 4. 宏体内可能嵌套其他宏调用，继续展开
                self.expand_expr(e, d, depth + 1);
                return;
            }
            // macro_rules! 模式匹配宏处理
            let macro_rules = self.macro_rules_table.get(&name).map(|d| d.rules.clone());
            if let Some(rules) = macro_rules {
                if depth >= MAX_MACRO_DEPTH {
                    let msg = crate::diag_msg::tr(
                        d.lang,
                        "E2018",
                        "宏 `{0}` 展开深度超过 {1}（疑似递归宏）",
                        &[&name, &MAX_MACRO_DEPTH],
                    );
                    self.diag(d, "E2018", &e.tok, msg);
                    return;
                }
                // 先展开实参内部的宏调用（底向上）
                if let Expr::Call { args, .. } = &mut e.k {
                    for a in args.iter_mut() {
                        self.expand_expr(&mut a.k.expr, d, depth);
                    }
                }
                // 将实参转换为 TokenTree 序列：实参之间插入逗号 token，
                // 使 matcher 中的字面量逗号（如 `$x:expr, $y:expr`）能正常匹配。
                let comma_tt = TokenTree::Token(crate::frontend::lexer::Tok {
                    kind: ",".to_string(),
                    val: crate::frontend::lexer::TokVal::Ident(",".to_string()),
                    line: 0, col: 0, eline: 0, ecol: 0, i0: 0, i1: 0,
                });
                let arg_tts: Vec<TokenTree> = match &e.k {
                    Expr::Call { args, .. } => {
                        let mut result = Vec::new();
                        for (i, a) in args.iter().enumerate() {
                            if i > 0 {
                                result.push(comma_tt.clone());
                            }
                            result.extend(expr_to_tts(&a.k.expr));
                        }
                        result
                    }
                    _ => unreachable!(),
                };
                // 逐条尝试匹配规则
                let mut expanded = None;
                for rule in &rules {
                    let mut bindings: HashMap<String, Vec<TokenTree>> = HashMap::new();
                    if match_tts(&rule.matcher, &arg_tts, &mut bindings) {
                        let body_tts = expand_tts(&rule.body, &bindings);
                        expanded = Some(body_tts);
                        break;
                    }
                }
                match expanded {
                    Some(body_tts) => {
                        let new_e = match tts_to_expr(&body_tts, d, &e.tok, self.exp_id, &mut self.next_id) {
                            Some(ne) => ne,
                            None => return, // 重新解析失败，保留原调用点
                        };
                        *e = new_e;
                        // 宏体内可能嵌套其他宏调用，继续展开
                        self.expand_expr(e, d, depth + 1);
                        return;
                    }
                    None => {
                        // 没有规则匹配：保留原调用点，让 sema 报错
                        return;
                    }
                }
            }
        }
        // 非宏调用节点：递归子表达式
        let mut f = |x: &mut EPtr| self.expand_expr(x, d, depth);
        walk_children(&mut e.k, &mut f);
    }
}

/// 收集模块内所有 `macro` 声明并展开全部调用点。
/// 由 `parse_module` 在解析完成后调用（对每个文件独立执行，宏文件内有效）。
pub fn expand_macros(m: &mut Module, d: &mut Diags, path: &str, next_id: &mut u32) {
    // 1. 按声明顺序收集宏表；重名报 E2019（后一个保留，便于继续解析）
    let mut table: HashMap<String, MacroDef> = HashMap::new();
    // macro_rules! 表：名 → 规则列表
    let mut macro_rules_table: HashMap<String, MacroRulesDef> = HashMap::new();
    for it in &m.items {
        match &it.k {
            Item::MacroDecl { name, params, body } => {
                if table.contains_key(name) {
                    let msg = crate::diag_msg::tr(d.lang, "E2019", "宏 `{0}` 重复定义", &[name]);
                    d.error("E2019", msg, path, it.tok.line, it.tok.col, it.tok.eline, it.tok.ecol, "L-macro");
                } else {
                    table.insert(
                        name.clone(),
                        MacroDef { params: params.clone(), body: body.clone() },
                    );
                }
            }
            Item::MacroRulesDecl { name, rules } => {
                if macro_rules_table.contains_key(name) {
                    let msg = crate::diag_msg::tr(d.lang, "E2019", "宏 `{0}` 重复定义", &[name]);
                    d.error("E2019", msg, path, it.tok.line, it.tok.col, it.tok.eline, it.tok.ecol, "L-macro");
                } else {
                    macro_rules_table.insert(
                        name.clone(),
                        MacroRulesDef { rules: rules.clone() },
                    );
                }
            }
            _ => {}
        }
    }
    if table.is_empty() && macro_rules_table.is_empty() {
        return;
    }
    let mut ex = Expander {
        table,
        macro_rules_table,
        path,
        next_id: *next_id,
        exp_id: 0,
    };
    ex.expand_module(m, d);
    *next_id = ex.next_id;
}

// ---------------- 卫生性（gensym 重命名） ----------------

/// 宏体卫生化：把宏体内声明的局部名字换成唯一名，并同步改写体内引用。
///
/// 前缀 `__axm<展开号>_` 由每次展开分配，故
/// 1) 同一宏在同一块内多次展开各自的名字不冲突；
/// 2) 宏内临时变量不会与调用点的同名变量互相干扰（既不捕获也不外泄）。
struct Hyg {
    prefix: String,
    scopes: Vec<HashMap<String, String>>,
}

impl Hyg {
    fn new(exp_id: u32) -> Self {
        Self { prefix: format!("__axm{}_", exp_id), scopes: vec![HashMap::new()] }
    }

    /// 查找名字最近一次的 gensym 映射（作用域栈由内向外）
    fn resolve(&self, n: &str) -> Option<String> {
        for s in self.scopes.iter().rev() {
            if let Some(v) = s.get(n) {
                return Some(v.clone());
            }
        }
        None
    }

    /// 声明一个局部名字：返回唯一名并登记到当前作用域
    fn declare(&mut self, n: &str) -> String {
        let fresh = format!("{}{}", self.prefix, n);
        if let Some(s) = self.scopes.last_mut() {
            s.insert(n.to_string(), fresh.clone());
        }
        fresh
    }

    fn push(&mut self) {
        self.scopes.push(HashMap::new());
    }

    fn pop(&mut self) {
        self.scopes.pop();
    }

    fn run_block(&mut self, b: &mut Block) {
        self.push();
        self.block(b);
        self.pop();
    }

    fn run_expr(&mut self, e: &mut EPtr) {
        self.expr(e);
    }

    fn block(&mut self, b: &mut Block) {
        // 逐条推进：声明在后的语句才看得见新名字（与词法作用域一致）
        for st in b.stmts.iter_mut() {
            self.stmt(st);
        }
    }

    fn stmt(&mut self, s: &mut SPtr) {
        match &mut s.k {
            Stmt::Block(b) => {
                self.push();
                self.block(b);
                self.pop();
            }
            Stmt::VarDecl { explicit_ty, names, inits, .. } => {
                if let Some(t) = explicit_ty {
                    self.ty(t);
                }
                for e in inits.iter_mut() {
                    self.expr(e); // 初始化表达式先于声明生效
                }
                for n in names.iter_mut() {
                    *n = self.declare(n);
                }
            }
            Stmt::VarTuple { names, init } => {
                self.expr(init);
                for n in names.iter_mut() {
                    *n = self.declare(n);
                }
            }
            Stmt::Const { ty, name, init, .. } => {
                if let Some(t) = ty {
                    self.ty(t);
                }
                self.expr(init);
                *name = self.declare(name);
            }
            Stmt::Simple { lhs, rhs, .. } => {
                self.expr(lhs);
                if let Some(r) = rhs {
                    self.expr(r);
                }
            }
            Stmt::TupleAssign { lhs, rhs } => {
                for e in lhs.iter_mut() {
                    self.expr(e);
                }
                for e in rhs.iter_mut() {
                    self.expr(e);
                }
            }
            Stmt::If(n) => self.if_node(n),
            Stmt::Match(m) => self.match_node(m),
            Stmt::Switch(sw) => self.switch_node(sw),
            Stmt::For { label: _, kind, body } => {
                match kind {
                    ForKind::Range { var, lo, hi, .. } => {
                        self.expr(lo);
                        self.expr(hi);
                        self.push();
                        *var = self.declare(var);
                        self.block(body);
                        self.pop();
                    }
                    ForKind::Iter { var, iterable } => {
                        self.expr(iterable);
                        self.push();
                        *var = self.declare(var);
                        self.block(body);
                        self.pop();
                    }
                    ForKind::Kv { var, var2, iterable } => {
                        self.expr(iterable);
                        self.push();
                        *var = self.declare(var);
                        let v2 = self.declare(var2);
                        *var2 = v2;
                        self.block(body);
                        self.pop();
                    }
                    ForKind::CStyle { init, cond, step } => {
                        if let Some(init) = init {
                            match init {
                                ForInit::Expr { expr } => self.expr(expr),
                                ForInit::VarDecl { names: _, inits, .. } => {
                                    for e in inits {
                                        self.expr(e);
                                    }
                                }
                            }
                        }
                        if let Some(e) = cond { self.expr(e); }
                        if let Some(step) = step {
                            match step {
                                ForStep::IncDec { lhs, .. } => self.expr(lhs),
                                ForStep::Expr { expr } => self.expr(expr),
                            }
                        }
                        self.push();
                        self.block(body);
                        self.pop();
                    }
                }
            }
            Stmt::While { cond, body, .. } => {
                self.expr(cond);
                self.push();
                self.block(body);
                self.pop();
            }
            Stmt::Return { value: Some(v) } => self.expr(v),
            Stmt::Throw { msg, .. } => self.expr(msg),
            Stmt::TryCatch(n) => {
                self.try_catch(n);
            }
            Stmt::Defer { scope: _, call } => self.expr(call),
            Stmt::Unsafe { body } => {
                self.push();
                self.block(body);
                self.pop();
            }
            Stmt::Arena { arena_var: _, body } => {
                self.push();
                self.block(body);
                self.pop();
            }
            Stmt::With { expr, name: _, body } => {
                self.push();
                self.expr(expr);
                self.block(body);
                self.pop();
            }
            Stmt::Lock { expr, body } => {
                self.push();
                self.expr(expr);
                self.block(body);
                self.pop();
            }
            Stmt::StaticAssert { cond, .. } => self.expr(cond),
            Stmt::StaticIf { cond, then_stmts, else_stmts, .. } => {
                self.expr(cond);
                for sp in then_stmts.iter_mut().chain(else_stmts.iter_mut()) {
                    self.stmt(sp);
                }
            }
            Stmt::Break { .. } | Stmt::Continue { .. } | Stmt::Return { value: None } => {}
            Stmt::Go { call } => self.expr(call),
            Stmt::ChanOp { lhs, rhs, .. } => {
                self.expr(lhs);
                self.expr(rhs);
            }
            Stmt::Select { cases, default: _ } => {
                for c in cases.iter_mut() {
                    self.expr(&mut c.lhs);
                    self.expr(&mut c.rhs);
                }
            }
        }
    }

    fn if_node(&mut self, n: &mut IfNode) {
        self.expr(&mut n.cond);
        self.push();
        self.block(&mut n.then_);
        self.pop();
        if let Some(tail) = &mut n.els {
            match tail {
                IfTail::Block(b) => {
                    self.push();
                    self.block(b);
                    self.pop();
                }
                IfTail::If(nn) => self.if_node(&mut nn.k),
            }
        }
    }

    fn match_node(&mut self, m: &mut MatchNode) {
        self.expr(&mut m.scrutinee);
        for arm in m.arms.iter_mut() {
            self.push();
            self.pat(&mut arm.pat.k);
            self.expr(&mut arm.body);
            self.pop();
        }
    }

    fn switch_node(&mut self, sw: &mut SwitchNode) {
        if let Some(scr) = &mut sw.scrutinee {
            self.expr(scr);
        }
        for arm in sw.arms.iter_mut() {
            self.push();
            for p in arm.pats.iter_mut() {
                self.pat(&mut p.k);
            }
            self.block(&mut arm.body);
            self.pop();
        }
    }

    fn try_catch(&mut self, n: &mut TryCatchNode) {
        self.push();
        self.block(&mut n.body);
        self.pop();
        for c in n.catches.iter_mut() {
            self.catch_arm(c);
        }
        if let Some(f) = &mut n.finally {
            self.push();
            self.block(f);
            self.pop();
        }
    }

    fn catch_arm(&mut self, c: &mut CatchArm) {
        self.push();
        let fresh = self.declare(&c.name);
        c.name = fresh;
        self.block(&mut c.body);
        self.pop();
    }

    /// 模式绑定名重命名（match / switch / is 模式）
    fn pat(&mut self, p: &mut Pat) {
        match p {
            Pat::Lit { expr } => self.expr(expr),
            Pat::Range { lo, hi, .. } => {
                self.expr(lo);
                self.expr(hi);
            }
            Pat::Result { bind, .. } => {
                if !bind.is_empty() && bind != "_" {
                    *bind = self.declare(bind);
                }
            }
            Pat::Type { bind, .. } => {
                if !bind.is_empty() && bind != "_" {
                    *bind = self.declare(bind);
                }
            }
            Pat::Bind { name } => {
                if name != "_" {
                    *name = self.declare(name);
                }
            }
            Pat::Multi { pats } => {
                for q in pats.iter_mut() {
                    self.pat(&mut q.k);
                }
            }
            Pat::Enum { .. } | Pat::Wild => {}
        }
    }

    fn expr(&mut self, e: &mut EPtr) {
        // 块字面量（P2 宏片段实参）：片段内声明在 splice 时用独立前缀
        // 做卫生化（每个使用点一份），此处跳过（避免双重 gensym）
        if let Expr::BlockLit { .. } = &e.k {
            return;
        }
        // 单段裸标识符引用：命中映射则改名
        if let Expr::Path { segs, args } = &mut e.k {
            if segs.len() == 1 && args.is_empty() {
                if let Some(fresh) = self.resolve(&segs[0]) {
                    segs[0] = fresh;
                }
            }
        }
        // 匿名函数：形参是新的绑定，进入独立作用域
        if let Expr::AnonFunc { params, body } = &mut e.k {
            self.push();
            for p in params.iter_mut() {
                p.k.name = self.declare(&p.k.name);
            }
            self.block(body);
            self.pop();
            return;
        }
        // if / match 表达式：分支体是新的绑定作用域
        match &mut e.k {
            Expr::If(n) => {
                self.if_node(n);
                return;
            }
            Expr::Match(m) => {
                self.match_node(m);
                return;
            }
            _ => {}
        }
        let mut f = |x: &mut EPtr| self.expr(x);
        walk_children(&mut e.k, &mut f);
    }

    /// 类型里的数组长度表达式（可能引用局部 const）
    fn ty(&mut self, t: &mut crate::frontend::ast::N<Ty>) {
        let mut f = |x: &mut EPtr| self.expr(x);
        walk_ty(t, &mut f);
    }
}

// ---------------- 语句遍历 ----------------

fn walk_pat(p: &mut Pat, f: &mut dyn FnMut(&mut EPtr)) {
    match p {
        Pat::Lit { expr } => f(expr),
        Pat::Range { lo, hi, .. } => {
            f(lo);
            f(hi);
        }
        Pat::Multi { pats } => {
            for q in pats.iter_mut() {
                walk_pat(&mut q.k, f);
            }
        }
        _ => {}
    }
}

fn walk_ty(t: &mut crate::frontend::ast::N<Ty>, f: &mut dyn FnMut(&mut EPtr)) {
    match &mut t.k {
        // B1：const 泛型实参无表达式子树
        Ty::ConstArg { .. } => {}
        Ty::Array { elem, len } => {
            walk_ty(elem, f);
            if let Some(l) = len {
                f(l);
            }
        }
        Ty::Slice { elem } => walk_ty(elem, f), // P4-C：递归进入切片元素类型
        /// B3：递归进入向量元素类型
        Ty::Vector { elem, .. } => walk_ty(elem, f),
        Ty::Nullable { inner } => walk_ty(inner, f),
        Ty::Ptr { inner } => walk_ty(inner, f),
        Ty::Tuple { elems } => {
            for e in elems {
                walk_ty(e, f);
            }
        }
        Ty::Func { params, ret } => {
            for p in params {
                walk_ty(p, f);
            }
            walk_ty(ret, f);
        }
        Ty::Named { args, .. } => {
            for a in args {
                walk_ty(a, f);
            }
        }
        /// P6-P2-T1：递归进入 Future 元素类型
        Ty::Future { inner } => walk_ty(inner, f),
        Ty::Autodrop { inner } => walk_ty(inner, f),
        /// Map：递归进入 key/value 类型
        Ty::Map { k, v } => {
            walk_ty(k, f);
            walk_ty(v, f);
        }
        /// P7 联合类型：递归进入每个成员类型
        Ty::Union { members } => {
            for m in members {
                walk_ty(m, f);
            }
        }
    }
}

// ---------------- 形参替换 ----------------

/// 形参替换：把 `body` 中所有与形参同名的裸标识符（单段 Path）替换为实参。
/// 实参在替换前已完成展开，替换后不再向下递归（避免重复展开）。
fn subst(body: &mut EPtr, params: &[String], args: &[EPtr]) {
    // C 预处理器 `#` 字符串化：`#param` → 将形参值转为字符串字面量
    if let Expr::Stringify { target } = &mut body.k {
        // 若 target 本身就是形参，先替换为实参
        if let Expr::Path { segs, args: tyargs } = &target.k {
            if tyargs.is_empty() && segs.len() == 1 {
                if let Some(i) = params.iter().position(|p| *p == segs[0]) {
                    *target = args[i].clone();
                }
            }
        }
        // 替换 target 内部的形参
        let mut f = |x: &mut EPtr| subst(x, params, args);
        walk_children(&mut target.k, &mut f);
        // 将 target 的文本表示转为字符串字面量
        let s = expr_to_str(target);
        let tok = body.tok.clone();
        let id = body.id;
        *body = Box::new(crate::frontend::ast::N {
            id,
            tok,
            k: Expr::StrLit { parts: vec![crate::frontend::ast::SPart::Text(s)] },
        });
        return;
    }
    // C 预处理器 `##` token 拼接：`lhs##rhs` → 拼接为一个标识符
    if let Expr::Concat { lhs, rhs } = &mut body.k {
        // 若 lhs/rhs 本身就是形参，先替换为实参
        for t in [&mut lhs.k, &mut rhs.k] {
            if let Expr::Path { segs, args: tyargs } = t {
                if tyargs.is_empty() && segs.len() == 1 {
                    if let Some(i) = params.iter().position(|p| *p == segs[0]) {
                        *t = args[i].k.clone();
                    }
                }
            }
        }
        // 替换两侧内部的形参
        let mut f = |x: &mut EPtr| subst(x, params, args);
        walk_children(&mut lhs.k, &mut f);
        walk_children(&mut rhs.k, &mut f);
        // 拼接两侧的文本表示
        let lhs_s = expr_to_str(lhs);
        let rhs_s = expr_to_str(rhs);
        let tok = body.tok.clone();
        let id = body.id;
        *body = Box::new(crate::frontend::ast::N {
            id,
            tok,
            k: Expr::Path { segs: vec![format!("{}{}", lhs_s, rhs_s)], args: vec![] },
        });
        return;
    }
    // 命中形参：整体替换
    if let Expr::Path { segs, args: tyargs } = &body.k {
        if tyargs.is_empty() && segs.len() == 1 {
            if let Some(i) = params.iter().position(|p| *p == segs[0]) {
                *body = args[i].clone();
                return;
            }
        }
    }
    let mut f = |x: &mut EPtr| subst(x, params, args);
    walk_children(&mut body.k, &mut f);
}

/// 将表达式转为其源码文本表示（用于 `#` 字符串化和 `##` 拼接）。
/// 仅处理简单的常量/标识符表达式；复杂表达式返回调试占位符。
fn expr_to_str(e: &EPtr) -> String {
    match &e.k {
        Expr::Path { segs, args: tyargs } if tyargs.is_empty() && segs.len() == 1 => {
            segs[0].clone()
        }
        Expr::IntLit { value, .. } => value.to_string(),
        Expr::FloatLit { value, .. } => value.to_string(),
        Expr::BoolLit { value } => value.to_string(),
        Expr::NullLit => "null".to_string(),
        Expr::StrLit { parts } => {
            parts.iter().map(|p| match p {
                crate::frontend::ast::SPart::Text(t) => t.clone(),
                crate::frontend::ast::SPart::Interp { expr, .. } => format!("{{{:?}}}", expr.k),
            }).collect()
        }
        _ => format!("{:?}", e.k),
    }
}

/// 语句块内的形参替换（宏体为语句块时）
fn subst_block(b: &mut Block, params: &[String], args: &[EPtr]) {
    for st in b.stmts.iter_mut() {
        let mut f = |x: &mut EPtr| subst(x, params, args);
        walk_stmt_children(&mut st.k, &mut f);
    }
}

// ---------------- 重编号 ----------------

/// 语句是否为片段形参的裸使用点（`b;` 形态：Simple 语句 lhs 为单段裸
/// Path 且命中片段表，无赋值/自增）
fn bare_frag_param(s: &SPtr, frags: &HashMap<String, Block>) -> Option<String> {
    if let Stmt::Simple { lhs, op: None, rhs: None, incdec: None } = &s.k {
        if let Expr::Path { segs, args: tyargs } = &lhs.k {
            if tyargs.is_empty() && segs.len() == 1 {
                if frags.contains_key(&segs[0]) {
                    return Some(segs[0].clone());
                }
            }
        }
    }
    None
}

/// 为展开产生的表达式子树重新分配唯一 id
fn renumber(e: &mut EPtr, next_id: &mut u32) {
    e.id = *next_id;
    *next_id += 1;
    let mut f = |x: &mut EPtr| renumber(x, next_id);
    walk_children(&mut e.k, &mut f);
    // 匿名函数体 / 块字面量（宏片段）里的语句节点同样要重编号
    if let Expr::AnonFunc { body, .. } = &mut e.k {
        renumber_block(body, next_id);
    }
    if let Expr::BlockLit { body } = &mut e.k {
        renumber_block(body, next_id);
    }
}

/// 语句块内所有语句节点（含嵌套块）重编号
fn renumber_block(b: &mut Block, next_id: &mut u32) {
    for st in b.stmts.iter_mut() {
        renumber_stmt(st, next_id);
    }
}

fn renumber_stmt(s: &mut SPtr, next_id: &mut u32) {
    s.id = *next_id;
    *next_id += 1;
    // 子表达式
    {
        let mut f = |x: &mut EPtr| renumber(x, next_id);
        walk_stmt_children(&mut s.k, &mut f);
    }
    // 子语句节点（嵌套块 / 分支体 / 循环体）
    renumber_child_stmts(&mut s.k, next_id);
}

/// 访问语句的直接子语句节点（各自递归 renumber_stmt）
fn renumber_child_stmts(k: &mut Stmt, next_id: &mut u32) {
    match k {
        Stmt::Block(b) => renumber_block(b, next_id),
        Stmt::If(n) => renumber_if_stmts(n, next_id),
        Stmt::Switch(sw) => {
            for arm in sw.arms.iter_mut() {
                renumber_block(&mut arm.body, next_id);
            }
        }
        Stmt::For { label: _, body, .. } => renumber_block(body, next_id),
        Stmt::While { body, .. } => renumber_block(body, next_id),
        Stmt::TryCatch(n) => {
            renumber_block(&mut n.body, next_id);
            for c in n.catches.iter_mut() {
                renumber_block(&mut c.body, next_id);
            }
            if let Some(f) = &mut n.finally {
                renumber_block(f, next_id);
            }
        }
        Stmt::Unsafe { body } => renumber_block(body, next_id),
        _ => {}
    }
}

fn renumber_if_stmts(n: &mut IfNode, next_id: &mut u32) {
    renumber_block(&mut n.then_, next_id);
    if let Some(tail) = &mut n.els {
        match tail {
            IfTail::Block(b) => renumber_block(b, next_id),
            IfTail::If(nn) => renumber_if_stmts(&mut nn.k, next_id),
        }
    }
}

// ---------------- 子节点遍历 ----------------

/// 遍历 `Expr` 节点的全部子表达式，对每个子表达式节点调用 `f`。
/// 字符串插值、类型中的数组长度表达式同样覆盖。
fn walk_children(e: &mut Expr, f: &mut dyn FnMut(&mut EPtr)) {
    match e {
        Expr::TupleLit { elems } => {
            for x in elems {
                f(x);
            }
        }
        Expr::ArrayLit { elems } => {
            for x in elems {
                f(x);
            }
        }
        Expr::ArrayComp { elem, iter, cond, .. } => {
            f(elem);
            f(iter);
            if let Some(c) = cond {
                f(c);
            }
        }
        Expr::BraceLit { pairs } => {
            for (_, v) in pairs {
                f(v);
            }
        }
        Expr::Call { callee, args } => {
            f(callee);
            for a in args {
                f(&mut a.k.expr);
            }
        }
        Expr::MethodCall { recv, args, .. } => {
            f(recv);
            for a in args {
                f(&mut a.k.expr);
            }
        }
        Expr::FieldAccess { recv, .. } | Expr::SafeAccess { recv, .. } => f(recv),
        Expr::SafeCall { recv, args, .. } => {
            f(recv);
            for a in args {
                f(&mut a.k.expr);
            }
        }
        Expr::Index { recv, index } => {
            f(recv);
            f(index);
        }
        Expr::AddrOf { operand, .. } | Expr::Deref { operand } => f(operand),
        Expr::Unary { operand, .. } => f(operand),
        Expr::Binary { lhs, rhs, .. } => {
            f(lhs);
            f(rhs);
        }
        Expr::Ternary { cond, then_, els } => {
            f(cond);
            f(then_);
            f(els);
        }
        Expr::Coalesce { lhs, rhs } => {
            f(lhs);
            f(rhs);
        }
        Expr::Range { lo, hi, .. } => {
            f(lo);
            f(hi);
        }
        Expr::Try { inner } => f(inner),
        Expr::New { args, .. } => {
            for a in args {
                f(&mut a.k.expr);
            }
        }
        Expr::If(n) => {
            walk_if_node(n, f);
        }
        Expr::Match(m) => {
            f(&mut m.scrutinee);
            for arm in &mut m.arms {
                walk_pat(&mut arm.pat.k, f);
                f(&mut arm.body);
            }
        }
        Expr::AnonFunc { body, .. } => walk_block_children(body, f),
        Expr::BlockLit { body } => walk_block_children(body, f),
        Expr::IsType { expr: Some(x), .. } => f(x),
        Expr::InlineAsm { outputs, inputs, .. } => {
            for op in outputs.iter_mut().chain(inputs.iter_mut()) {
                f(&mut op.expr);
            }
        }
        Expr::StrLit { parts } => {
            for p in parts {
                if let SPart::Interp { expr, .. } = p {
                    f(expr);
                }
            }
        }
        Expr::Stringify { target } => f(target),
        Expr::Concat { lhs, rhs } => {
            f(lhs);
            f(rhs);
        }
        _ => {}
    }
}

/// IfNode 子表达式遍历（语句与表达式的 if 共用；`els` 链递归）
fn walk_if_node(n: &mut IfNode, f: &mut dyn FnMut(&mut EPtr)) {
    f(&mut n.cond);
    walk_block_children(&mut n.then_, f);
    if let Some(tail) = &mut n.els {
        match tail {
            IfTail::Block(b) => walk_block_children(b, f),
            IfTail::If(nn) => walk_if_node(&mut nn.k, f),
        }
    }
}

fn walk_block_children(b: &mut Block, f: &mut dyn FnMut(&mut EPtr)) {
    for st in &mut b.stmts {
        walk_stmt_children(&mut st.k, f);
    }
}

fn walk_stmt_children(s: &mut Stmt, f: &mut dyn FnMut(&mut EPtr)) {
    match s {
        Stmt::Block(b) => walk_block_children(b, f),
        Stmt::VarDecl { explicit_ty, inits, .. } => {
            if let Some(t) = explicit_ty {
                walk_ty(t, f);
            }
            for e in inits.iter_mut() {
                f(e);
            }
        }
        Stmt::VarTuple { init, .. } => f(init),
        Stmt::Const { ty, init, .. } => {
            if let Some(t) = ty {
                walk_ty(t, f);
            }
            f(init);
        }
        Stmt::Simple { lhs, rhs, .. } => {
            f(lhs);
            if let Some(r) = rhs {
                f(r);
            }
        }
        Stmt::TupleAssign { lhs, rhs } => {
            for e in lhs.iter_mut() {
                f(e);
            }
            for e in rhs.iter_mut() {
                f(e);
            }
        }
        Stmt::If(n) => {
            f(&mut n.cond);
            walk_block_children(&mut n.then_, f);
            if let Some(tail) = &mut n.els {
                match tail {
                    IfTail::Block(b) => walk_block_children(b, f),
                    IfTail::If(nn) => walk_if_node(&mut nn.k, f),
                }
            }
        }
        Stmt::Match(m) => {
            f(&mut m.scrutinee);
            for arm in &mut m.arms {
                walk_pat(&mut arm.pat.k, f);
                f(&mut arm.body);
            }
        }
        Stmt::Switch(sw) => {
            if let Some(scr) = &mut sw.scrutinee {
                f(scr);
            }
            for arm in &mut sw.arms {
                for p in &mut arm.pats {
                    walk_pat(&mut p.k, f);
                }
                walk_block_children(&mut arm.body, f);
            }
        }
        Stmt::For { label: _, kind, body } => {
            match kind {
                ForKind::Range { lo, hi, step, .. } => {
                    f(lo);
                    f(hi);
                    if let Some(e) = step { f(e); }
                }
                ForKind::Iter { iterable, .. } | ForKind::Kv { iterable, .. } => f(iterable),
                    ForKind::CStyle { init, cond, step } => {
                    if let Some(init) = init {
                        match init {
                            ForInit::Expr { expr } => f(expr),
                            ForInit::VarDecl { names: _, inits, .. } => {
                                for e in inits {
                                    f(e);
                                }
                            }
                        }
                    }
                    if let Some(e) = cond { f(e); }
                    if let Some(step) = step {
                        match step {
                            ForStep::IncDec { lhs, .. } => f(lhs),
                            ForStep::Expr { expr } => f(expr),
                        }
                    }
                }
            }
            walk_block_children(body, f);
        }
        Stmt::While { cond, body, .. } => {
            f(cond);
            walk_block_children(body, f);
        }
        Stmt::Return { value: Some(v) } => f(v),
        Stmt::Throw { msg, .. } => f(msg),
        Stmt::TryCatch(n) => {
            walk_block_children(&mut n.body, f);
            for c in &mut n.catches {
                walk_block_children(&mut c.body, f);
            }
            if let Some(fb) = &mut n.finally {
                walk_block_children(fb, f);
            }
        }
        Stmt::Defer { scope: _, call } => f(call),
        Stmt::StaticAssert { cond, .. } => f(cond),
        Stmt::StaticIf { cond, then_stmts, else_stmts } => {
            f(cond);
            for stmt in then_stmts.iter_mut() {
                walk_stmt_children(&mut stmt.k, f);
            }
            for stmt in else_stmts.iter_mut() {
                walk_stmt_children(&mut stmt.k, f);
            }
        }
        Stmt::Unsafe { body } => walk_block_children(body, f),
        Stmt::Arena { arena_var: _, body } => walk_block_children(body, f),
        Stmt::With { expr, name: _, body } => {
            f(expr);
            walk_block_children(body, f);
        }
        Stmt::Lock { expr, body } => {
            f(expr);
            walk_block_children(body, f);
        }
        Stmt::Break { .. } | Stmt::Continue { .. } | Stmt::Return { value: None } => {}
        Stmt::Go { call } => f(call),
        Stmt::ChanOp { lhs, rhs, .. } => {
            f(lhs);
            f(rhs);
        }
        Stmt::Select { cases, default: _ } => {
            for c in cases.iter_mut() {
                f(&mut c.lhs);
                f(&mut c.rhs);
            }
        }
    }
}

// ================================================================
// macro_rules! 模式匹配与展开辅助函数
// ================================================================

/// 将表达式转换为 TokenTree 序列（用于 macro_rules! 实参捕获）。
/// 简单常量/标识符产生单个 Token；复杂表达式递归产生可 round-trip 的 token 序列。
/// 真正无法转换的节点（如内联汇编、类型查询等）降级为单个 `__complex_expr__` token。
fn expr_to_tts(e: &EPtr) -> Vec<TokenTree> {
    use crate::frontend::lexer::{StrPart, TokVal};
    let mk_tok = |kind: &str, text: &str, e: &EPtr| {
        let mut tok = e.tok.clone();
        tok.kind = kind.to_string();
        tok.val = TokVal::Ident(text.to_string());
        TokenTree::Token(tok)
    };
    match &e.k {
        Expr::IntLit { value, raw, .. } => {
            let mut tok = e.tok.clone();
            tok.kind = "IntLit".to_string();
            tok.val = TokVal::Int { value: *value, raw: raw.clone() };
            vec![TokenTree::Token(tok)]
        }
        Expr::FloatLit { value, raw, is_f32, .. } => {
            let mut tok = e.tok.clone();
            tok.kind = "FloatLit".to_string();
            tok.val = TokVal::Float { value: *value, raw: raw.clone(), is_f32: *is_f32 };
            vec![TokenTree::Token(tok)]
        }
        Expr::DecLit { coeff, scale, raw, .. } => {
            let mut tok = e.tok.clone();
            tok.kind = "DecLit".to_string();
            tok.val = TokVal::Dec { coeff: *coeff, scale: *scale, raw: raw.clone() };
            vec![TokenTree::Token(tok)]
        }
        Expr::BoolLit { value, .. } => {
            let s = if *value { "true" } else { "false" };
            let mut tok = e.tok.clone();
            tok.kind = s.to_string();
            tok.val = TokVal::Ident(s.to_string());
            vec![TokenTree::Token(tok)]
        }
        Expr::NullLit => {
            let mut tok = e.tok.clone();
            tok.kind = "null".to_string();
            tok.val = TokVal::Ident("null".to_string());
            vec![TokenTree::Token(tok)]
        }
        Expr::StrLit { parts, .. } => {
            let mut tok = e.tok.clone();
            tok.kind = "StrLit".to_string();
            let lex_parts: Vec<StrPart> = parts.iter().map(|p| match p {
                crate::frontend::ast::SPart::Text(t) => StrPart::Text(t.clone()),
                crate::frontend::ast::SPart::Interp { expr, fmt } => {
                    StrPart::Interp {
                        src: format!("{:?}", expr.k),
                        line: 0,
                        col: 0,
                        fmt: *fmt,
                    }
                }
            }).collect();
            tok.val = TokVal::Str(lex_parts);
            vec![TokenTree::Token(tok)]
        }
        Expr::Path { segs, args, .. } if args.is_empty() && segs.len() == 1 => {
            let mut tok = e.tok.clone();
            tok.kind = "IDENT".to_string();
            tok.val = TokVal::Ident(segs[0].clone());
            vec![TokenTree::Token(tok)]
        }
        Expr::Path { segs, .. } => {
            // 多段路径：strconv.itoa → [strconv, ., itoa]
            let mut result = Vec::new();
            for (i, seg) in segs.iter().enumerate() {
                if i > 0 {
                    result.push(mk_tok(".", ".", e));
                }
                result.push(mk_tok("IDENT", seg, e));
            }
            result
        }
        Expr::This => {
            let mut tok = e.tok.clone();
            tok.kind = "this".to_string();
            tok.val = TokVal::Ident("this".to_string());
            vec![TokenTree::Token(tok)]
        }
        Expr::ScopeRes { base, member, .. } => {
            vec![
                mk_tok("IDENT", base, e),
                mk_tok("::", "::", e),
                mk_tok("IDENT", member, e),
            ]
        }
        Expr::Unary { op, operand, .. } => {
            let mut result = vec![mk_tok(op, op, e)];
            result.extend(expr_to_tts(operand));
            result
        }
        Expr::Binary { op, lhs, rhs, .. } => {
            let mut result = expr_to_tts(lhs);
            result.push(mk_tok(op, op, e));
            result.extend(expr_to_tts(rhs));
            result
        }
        Expr::Ternary { cond, then_, els, .. } => {
            let mut result = expr_to_tts(cond);
            result.push(mk_tok("?", "?", e));
            result.extend(expr_to_tts(then_));
            result.push(mk_tok(":", ":", e));
            result.extend(expr_to_tts(els));
            result
        }
        Expr::Coalesce { lhs, rhs, .. } => {
            let mut result = expr_to_tts(lhs);
            result.push(mk_tok("??", "??", e));
            result.extend(expr_to_tts(rhs));
            result
        }
        Expr::Call { callee, args, .. } => {
            let mut result = expr_to_tts(callee);
            result.push(mk_tok("(", "(", e));
            for (i, a) in args.iter().enumerate() {
                if i > 0 {
                    result.push(mk_tok(",", ",", e));
                }
                result.extend(expr_to_tts(&a.k.expr));
            }
            result.push(mk_tok(")", ")", e));
            result
        }
        Expr::MethodCall { recv, name, args, .. } => {
            let mut result = expr_to_tts(recv);
            result.push(mk_tok(".", ".", e));
            result.push(mk_tok("IDENT", name, e));
            result.push(mk_tok("(", "(", e));
            for (i, a) in args.iter().enumerate() {
                if i > 0 {
                    result.push(mk_tok(",", ",", e));
                }
                result.extend(expr_to_tts(&a.k.expr));
            }
            result.push(mk_tok(")", ")", e));
            result
        }
        Expr::FieldAccess { recv, name, .. } => {
            let mut result = expr_to_tts(recv);
            result.push(mk_tok(".", ".", e));
            result.push(mk_tok("IDENT", name, e));
            result
        }
        Expr::SafeAccess { recv, name, .. } => {
            let mut result = expr_to_tts(recv);
            result.push(mk_tok("?.", "?.", e));
            result.push(mk_tok("IDENT", name, e));
            result
        }
        Expr::SafeCall { recv, name, args, .. } => {
            let mut result = expr_to_tts(recv);
            result.push(mk_tok("?.", "?.", e));
            result.push(mk_tok("IDENT", name, e));
            result.push(mk_tok("(", "(", e));
            for (i, a) in args.iter().enumerate() {
                if i > 0 {
                    result.push(mk_tok(",", ",", e));
                }
                result.extend(expr_to_tts(&a.k.expr));
            }
            result.push(mk_tok(")", ")", e));
            result
        }
        Expr::Index { recv, index, .. } => {
            let mut result = expr_to_tts(recv);
            result.push(mk_tok("[", "[", e));
            result.extend(expr_to_tts(index));
            result.push(mk_tok("]", "]", e));
            result
        }
        Expr::AddrOf { operand, mutable, .. } => {
            let op = if *mutable { "&mut" } else { "&" };
            let mut result = vec![mk_tok(op, op, e)];
            result.extend(expr_to_tts(operand));
            result
        }
        Expr::Deref { operand, .. } => {
            let mut result = vec![mk_tok("*", "*", e)];
            result.extend(expr_to_tts(operand));
            result
        }
        Expr::GlobalRef { name, .. } => {
            vec![mk_tok("IDENT", name, e)]
        }
        Expr::Range { lo, hi, inclusive, .. } => {
            let mut result = expr_to_tts(lo);
            if *inclusive {
                result.push(mk_tok("..=", "..=", e));
            } else {
                result.push(mk_tok("..", "..", e));
            }
            result.extend(expr_to_tts(hi));
            result
        }
        Expr::TupleLit { elems, .. } => {
            let mut result = vec![mk_tok("(", "(", e)];
            for (i, elem) in elems.iter().enumerate() {
                if i > 0 {
                    result.push(mk_tok(",", ",", e));
                }
                result.extend(expr_to_tts(elem));
            }
            result.push(mk_tok(")", ")", e));
            result
        }
        Expr::ArrayLit { elems, .. } => {
            let mut result = vec![mk_tok("[", "[", e)];
            for (i, elem) in elems.iter().enumerate() {
                if i > 0 {
                    result.push(mk_tok(",", ",", e));
                }
                result.extend(expr_to_tts(elem));
            }
            result.push(mk_tok("]", "]", e));
            result
        }
        // 其余复杂表达式（If/Match/AnonFunc/BlockLit/IsType/InlineAsm/AlignOf/SizeOf/
        // OffsetOf/ChanRecv/ChanSend/StaticAssert/ArrayComp/Stringify/Concat/New/Await/Try）
        // 降级为单个不可 round-trip 的 token
        _ => {
            let mut tok = e.tok.clone();
            tok.kind = "__complex_expr__".to_string();
            tok.val = TokVal::Ident(format!("{:?}", e.k));
            vec![TokenTree::Token(tok)]
        }
    }
}

/// 将 TokenTree 序列转换为源码字符串（用于重新解析）。
fn tts_to_string(tts: &[TokenTree]) -> String {
    tts.iter().map(tt_to_string).collect::<Vec<_>>().join(" ")
}

/// 将单个 TokenTree 转换为字符串。
fn tt_to_string(tt: &TokenTree) -> String {
    match tt {
        TokenTree::Token(tok) => match tok.kind.as_str() {
            "IDENT" => tok.text().to_string(),
            "IntLit" | "FloatLit" | "DecLit" | "INT" | "FLOAT" | "DEC" => tok.text().to_string(),
            "StrLit" => {
                match &tok.val {
                    crate::frontend::lexer::TokVal::Str(parts) => {
                        let s: String = parts.iter().map(|p| match p {
                            crate::frontend::lexer::StrPart::Text(t) => t.clone(),
                            crate::frontend::lexer::StrPart::Interp { .. } => "{...}".to_string(),
                        }).collect();
                        format!("\"{}\"", s)
                    }
                    _ => tok.text().to_string(),
                }
            }
            _ => tok.kind.clone(),
        },
        TokenTree::Group { delim, tts } => {
            let (open, close) = match delim {
                Delimiter::Paren => ("(", ")"),
                Delimiter::Bracket => ("[", "]"),
                Delimiter::Brace => ("{", "}"),
            };
            format!("{}{}{}", open, tts_to_string(tts), close)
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
            format!("$({}{}{})", tts_to_string(tts), sep, rep)
        }
    }
}

/// 模式匹配：将 matcher 与 args 逐节点比对，成功则将捕获的变量绑定写入 bindings。
/// matcher 中的 `$name` / `$name:spec` 捕获对应 arg；`$(...)*` / `$(...)+` 重复匹配。
///
/// 顶层括号透明：matcher 中的 `($x:expr, $y:expr)` 等形态里的 `()` 只是分组，
/// 不要求调用点实参本身带括号；若 matcher 只含一个 Paren Group，则直接匹配其内部。
fn match_tts(
    matcher: &[TokenTree],
    args: &[TokenTree],
    bindings: &mut HashMap<String, Vec<TokenTree>>,
) -> bool {
    // 顶层单组括号透明：`($x:expr)` / `($x:expr, $y:expr)` 中的 `()` 只是分组
    if matcher.len() == 1 {
        if let TokenTree::Group { delim: Delimiter::Paren, tts: inner } = &matcher[0] {
            return match_tts_inner(inner, args, 0, 0, bindings);
        }
    }
    match_tts_inner(matcher, args, 0, 0, bindings)
}

fn match_tts_inner(
    matcher: &[TokenTree],
    args: &[TokenTree],
    mi: usize,
    ai: usize,
    bindings: &mut HashMap<String, Vec<TokenTree>>,
) -> bool {
    // matcher 已耗尽：args 也必须耗尽
    if mi >= matcher.len() {
        return ai >= args.len();
    }
    // args 已耗尽但 matcher 还有：只有 matcher 剩余全是可匹配零次的 Repeat 才行
    if ai >= args.len() {
        return matcher[mi..].iter().all(|t| {
            matches!(t, TokenTree::Repeat { kind: RepeatKind::Star, .. })
        });
    }

    match &matcher[mi] {
        TokenTree::Var { name, spec: _ } => {
            // 检查下一个 matcher 是否是 Repeat
            if mi + 1 < matcher.len() {
                if let TokenTree::Repeat { kind, tts: rep_tts, .. } = &matcher[mi + 1] {
                    // $(...)* 或 $(...)+ 重复：$name 绑定到重复中的每一项
                    // 简化处理：$name 捕获当前 arg，重复由下一层处理
                    let existing = bindings.entry(name.clone()).or_default();
                    existing.push(args[ai].clone());
                    // 跳过 matcher 中的 Var 和 Repeat
                    return match_tts_inner(matcher, args, mi + 2, ai + 1, bindings);
                }
            }
            // 普通变量绑定：$name 捕获当前 arg
            let existing = bindings.entry(name.clone()).or_default();
            existing.push(args[ai].clone());
            match_tts_inner(matcher, args, mi + 1, ai + 1, bindings)
        }
        TokenTree::Token(mtok) => {
            match &args[ai] {
                TokenTree::Token(atok) => {
                    if mtok.kind == atok.kind {
                        match_tts_inner(matcher, args, mi + 1, ai + 1, bindings)
                    } else {
                        false
                    }
                }
                _ => false,
            }
        }
        TokenTree::Group { delim, tts: mtts } => {
            match &args[ai] {
                TokenTree::Group { delim: adelim, tts: atts } => {
                    if *delim == *adelim && match_tts_inner(mtts, atts, 0, 0, bindings) {
                        match_tts_inner(matcher, args, mi + 1, ai + 1, bindings)
                    } else {
                        false
                    }
                }
                _ => false,
            }
        }
        TokenTree::Repeat { kind, separator, tts: rep_tts } => {
            // 重复：匹配零个或多个（Star）或一个或多个（Plus） rep_tts 序列
            // 若 separator 为 true，重复项之间需消费一个分隔符 token（如逗号）
            let mut count = 0;
            let mut next_ai = ai;
            loop {
                // 尝试在 args[next_ai..] 匹配 rep_tts
                if next_ai + rep_tts.len() > args.len() {
                    break;
                }
                let mut saved_bindings = bindings.clone();
                if match_tts_inner(rep_tts, &args[next_ai..next_ai + rep_tts.len()], 0, 0, &mut saved_bindings) {
                    // 合并绑定
                    for (k, v) in saved_bindings {
                        bindings.entry(k).or_default().extend(v);
                    }
                    count += 1;
                    next_ai += rep_tts.len();
                    // 消费分隔符（如 `,`），再继续下一轮
                    if *separator && next_ai < args.len() {
                        match &args[next_ai] {
                            TokenTree::Token(tok) if tok.kind == "," => {
                                next_ai += 1;
                            }
                            _ => break, // 期望分隔符但没看到，停止重复
                        }
                    }
                    if *kind == RepeatKind::Star {
                        continue;
                    } else {
                        continue;
                    }
                } else {
                    break;
                }
            }
            let min_count = match kind { RepeatKind::Star => 0, RepeatKind::Plus => 1 };
            if count >= min_count {
                match_tts_inner(matcher, args, mi + 1, next_ai, bindings)
            } else {
                false
            }
        }
    }
}

/// 展开：用 bindings 替换 body 中的 $var 引用，处理 $(...)* 重复。
fn expand_tts(
    body: &[TokenTree],
    bindings: &HashMap<String, Vec<TokenTree>>,
) -> Vec<TokenTree> {
    let mut result: Vec<TokenTree> = Vec::new();
    let mut i = 0;
    while i < body.len() {
        match &body[i] {
            TokenTree::Var { name, .. } => {
                if let Some(v) = bindings.get(name) {
                    result.extend(v.clone());
                }
                i += 1;
            }
            TokenTree::Group { delim, tts: inner } => {
                // 递归展开 Group 内部的 $var 引用，如 { $x * $x } 中的 $x
                let expanded_inner = expand_tts(inner, bindings);
                result.push(TokenTree::Group { delim: delim.clone(), tts: expanded_inner });
                i += 1;
            }
            TokenTree::Repeat { kind: _, separator, tts: rep_tts } => {
                // 重复展开：先基于原始 rep_tts 计算重复次数（此时 $var 仍为 Var，可被 repeat_count_from 识别）
                let repeat_count = repeat_count_from(rep_tts, bindings);
                for r in 0..repeat_count {
                    // 构造第 r 次重复的绑定：每个变量只取第 r 个值
                    let bindings_r: HashMap<String, Vec<TokenTree>> = bindings
                        .iter()
                        .filter_map(|(k, v)| v.get(r).map(|tt| (k.clone(), vec![tt.clone()])))
                        .collect();
                    for tt in rep_tts {
                        match tt {
                            TokenTree::Var { name, .. } => {
                                if let Some(v) = bindings.get(name) {
                                    if r < v.len() {
                                        result.push(v[r].clone());
                                    }
                                }
                            }
                            TokenTree::Group { delim, tts: inner } => {
                                // 递归展开 Group 内部（如 $( { $x } )* 中的 Group），使用第 r 次绑定
                                let expanded_inner = expand_tts(inner, &bindings_r);
                                result.push(TokenTree::Group { delim: delim.clone(), tts: expanded_inner });
                            }
                            _ => result.push(tt.clone()),
                        }
                    }
                    if r < repeat_count - 1 {
                        if *separator {
                            result.push(TokenTree::Token(crate::frontend::lexer::Tok {
                                kind: ",".to_string(),
                                val: crate::frontend::lexer::TokVal::Ident(",".to_string()),
                                line: 0, col: 0, eline: 0, ecol: 0, i0: 0, i1: 0,
                            }));
                        }
                    }
                }
                i += 1;
            }
            _ => {
                result.push(body[i].clone());
                i += 1;
            }
        }
    }
    result
}

/// 根据 repeat 内引用的变量绑定数量确定重复次数。
fn repeat_count_from(
    rep_tts: &[TokenTree],
    bindings: &HashMap<String, Vec<TokenTree>>,
) -> usize {
    let mut max_count = 0;
    for tt in rep_tts {
        if let TokenTree::Var { name, .. } = tt {
            if let Some(v) = bindings.get(name) {
                max_count = max_count.max(v.len());
            }
        }
    }
    max_count
}

/// 将 TokenTree 序列重新解析为表达式 AST。
fn tts_to_expr(
    tts: &[TokenTree],
    d: &mut Diags,
    tok: &Tok,
    exp_id: u32,
    next_id: &mut u32,
) -> Option<EPtr> {
    use crate::frontend::lexer::lex;

    // 特殊处理：单个 Group(Brace) 作为表达式分组（如宏体 `{ $x * $x }`）
    // 去掉外层大括号，只解析内部作为表达式；避免被 parser 误当作 BraceLit 对象字面量导致 E4033
    // 同时也不包装为 BlockLit，避免 sema 阶段报 E2023（BlockLit 仅限语句宏位置）
    if tts.len() == 1 {
        if let TokenTree::Group {
            delim: Delimiter::Brace,
            tts: inner,
        } = &tts[0]
        {
            let src = tts_to_string(inner);
            eprintln!("[DEBUG tts_to_expr] brace inner src='{}'", src);
            let path = tok.text().to_string();
            let toks = lex(&src, &path, d);
            let mut parser = Parser::new(toks, path, d, *next_id);
            let inner_expr = parser.parse_expr().ok()?;
            *next_id = parser.next_id();
            return Some(Box::new(crate::frontend::ast::N {
                id: exp_id,
                tok: tok.clone(),
                k: inner_expr.k,
            }));
        }
    }

    let src = tts_to_string(tts);
    eprintln!("[DEBUG tts_to_expr] general src='{}'", src);
    let path = tok.text().to_string();
    let toks = lex(&src, &path, d);
    let mut parser = Parser::new(toks, path, d, *next_id);
    let result = parser.parse_expr().ok()?;
    *next_id = parser.next_id();
    Some(result)
}
