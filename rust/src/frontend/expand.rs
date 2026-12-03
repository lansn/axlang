//! 宏展开（P1 宏系统 v1）。
//!
//! `macro name(a, b) { expr }` 声明编译期表达式宏：调用 `name(x, y)` 时，
//! 用实参表达式替换宏体中的形参标识符（单段裸 `Path`），把结果表达式
//! 原位放回调用点。展开发生在 sema 之前——sema 与 backend 只看到展开
//! 后的表达式，完全不感知宏的存在。
//!
//! 规则（文稿 L-macro）：
//! - 宏文件内有效、先声明后使用（后声明的宏调用点展开时已在表内，
//!   但宏体中出现晚声明的宏调用不会被展开——保持简单的线性语义）
//! - 形参替换只作用于宏体中形参名的裸标识符；宏体中的其他自由
//!   标识符在调用点上下文中求值
//! - 实参可能被求值多次（与 C 宏一致），带副作用的实参要小心
//! - 递归宏由展开深度上限兜底（`MAX_MACRO_DEPTH`，超限报 E2018）
//! - 宏名与函数名冲突时宏优先（展开先于 sema）
//!
//! 展开替换产生的 AST 节点整体重新编号（`next_id`），避免克隆体与
//! 原声明共享节点 id 导致 sema 槽位串写。

use std::collections::HashMap;

use crate::diag::Diags;
use crate::frontend::ast::{
    Block, EPtr, Expr, IfTail, Item, Member, Module, Pat, SPart, Stmt, Ty, ForKind,
};

/// 宏递归展开深度上限
const MAX_MACRO_DEPTH: u32 = 64;

struct MacroDef {
    params: Vec<String>,
    body: EPtr,
}

/// 收集模块内所有 `macro` 声明并展开全部调用点。
/// 由 `parse_module` 在解析完成后调用（对每个文件独立执行，宏文件内有效）。
pub fn expand_macros(m: &mut Module, d: &mut Diags, path: &str, next_id: &mut u32) {
    // 1. 按声明顺序收集宏表；重名报 E2019（后一个保留，便于继续解析）
    let mut table: HashMap<String, MacroDef> = HashMap::new();
    for it in &m.items {
        if let Item::MacroDecl { name, params, body } = &it.k {
            if table.contains_key(name) {
                let msg = crate::diag_msg::tr(
                    d.lang,
                    "E2019",
                    "宏 `{0}` 重复定义",
                    &[name],
                );
                d.error("E2019", msg, path, it.tok.line, it.tok.col, it.tok.eline, it.tok.ecol, "L-macro");
            } else {
                table.insert(
                    name.clone(),
                    MacroDef { params: params.clone(), body: body.clone() },
                );
            }
        }
    }
    if table.is_empty() {
        return;
    }
    // 2. 展开所有项中的表达式（函数体、const/var 初始化、类方法与构造体）
    for it in &mut m.items {
        match &mut it.k {
            Item::FuncDecl { body, .. } => expand_block(body, &table, d, path, next_id, 0),
            Item::ConstDecl { init, .. } => expand_expr(init, &table, d, path, next_id, 0),
            Item::VarDecl { init: Some(e), .. } => {
                expand_expr(e, &table, d, path, next_id, 0)
            }
            Item::ClassDecl { members, .. } => {
                for mem in members.iter_mut() {
                    match &mut mem.k {
                        Member::Ctor { body, .. } | Member::Method { body, .. } => {
                            expand_block(body, &table, d, path, next_id, 0)
                        }
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }
}

// ---------------- 语句遍历 ----------------

fn expand_block(b: &mut Block, table: &HashMap<String, MacroDef>, d: &mut Diags, path: &str, next_id: &mut u32, depth: u32) {
    for st in &mut b.stmts {
        expand_stmt(st, table, d, path, next_id, depth);
    }
}

fn expand_stmt(s: &mut crate::frontend::ast::N<Stmt>, table: &HashMap<String, MacroDef>, d: &mut Diags, path: &str, next_id: &mut u32, depth: u32) {
    match &mut s.k {
        Stmt::Block(b) => expand_block(b, table, d, path, next_id, depth),
        Stmt::VarDecl { explicit_ty, init, .. } => {
            if let Some(t) = explicit_ty {
                walk_ty(t, &mut |x| expand_expr(x, table, d, path, next_id, depth));
            }
            if let Some(e) = init {
                expand_expr(e, table, d, path, next_id, depth);
            }
        }
        Stmt::VarTuple { init, .. } => expand_expr(init, table, d, path, next_id, depth),
        Stmt::Const { ty, init, .. } => {
            if let Some(t) = ty {
                walk_ty(t, &mut |x| expand_expr(x, table, d, path, next_id, depth));
            }
            expand_expr(init, table, d, path, next_id, depth);
        }
        Stmt::Simple { lhs, rhs, .. } => {
            expand_expr(lhs, table, d, path, next_id, depth);
            if let Some(r) = rhs {
                expand_expr(r, table, d, path, next_id, depth);
            }
        }
        Stmt::If(n) => {
            expand_expr(&mut n.cond, table, d, path, next_id, depth);
            expand_block(&mut n.then_, table, d, path, next_id, depth);
            if let Some(tail) = &mut n.els {
                match tail {
                    IfTail::Block(b) => expand_block(b, table, d, path, next_id, depth),
                    IfTail::If(nn) => {
                        expand_if_node(nn, table, d, path, next_id, depth)
                    }
                }
            }
        }
        Stmt::Match(m) => {
            expand_expr(&mut m.scrutinee, table, d, path, next_id, depth);
            for arm in &mut m.arms {
                walk_pat(&mut arm.pat.k, &mut |x| {
                    expand_expr(x, table, d, path, next_id, depth)
                });
                expand_expr(&mut arm.body, table, d, path, next_id, depth);
            }
        }
        Stmt::Switch(sw) => {
            if let Some(scr) = &mut sw.scrutinee {
                expand_expr(scr, table, d, path, next_id, depth);
            }
            for arm in &mut sw.arms {
                for p in &mut arm.pats {
                    walk_pat(&mut p.k, &mut |x| {
                        expand_expr(x, table, d, path, next_id, depth)
                    });
                }
                expand_block(&mut arm.body, table, d, path, next_id, depth);
            }
        }
        Stmt::For { label: _, kind, body } => {
            match kind {
                ForKind::Range { lo, hi, .. } => {
                    expand_expr(lo, table, d, path, next_id, depth);
                    expand_expr(hi, table, d, path, next_id, depth);
                }
                ForKind::Step { lo, hi, step, .. } => {
                    expand_expr(lo, table, d, path, next_id, depth);
                    expand_expr(hi, table, d, path, next_id, depth);
                    expand_expr(step, table, d, path, next_id, depth);
                }
                ForKind::Iter { iterable, .. } | ForKind::Kv { iterable, .. } => {
                    expand_expr(iterable, table, d, path, next_id, depth);
                }
                ForKind::Cond => {}
            }
            expand_block(body, table, d, path, next_id, depth);
        }
        Stmt::While { cond, body } => {
            expand_expr(cond, table, d, path, next_id, depth);
            expand_block(body, table, d, path, next_id, depth);
        }
        Stmt::Return { value: Some(v) } => expand_expr(v, table, d, path, next_id, depth),
        Stmt::Throw { msg, .. } => expand_expr(msg, table, d, path, next_id, depth),
        Stmt::TryCatch(n) => {
            expand_block(&mut n.body, table, d, path, next_id, depth);
            for c in &mut n.catches {
                expand_block(&mut c.body, table, d, path, next_id, depth);
            }
            if let Some(f) = &mut n.finally {
                expand_block(f, table, d, path, next_id, depth);
            }
        }
        Stmt::Defer { call } => expand_expr(call, table, d, path, next_id, depth),
        Stmt::Unsafe { body } => expand_block(body, table, d, path, next_id, depth),
        Stmt::GlobalAssign { value, .. } => {
            expand_expr(value, table, d, path, next_id, depth)
        }
        Stmt::Break { .. } | Stmt::Continue { .. } | Stmt::Return { value: None } => {}
    }
}

fn expand_if_node(n: &mut crate::frontend::ast::N<crate::frontend::ast::IfNode>, table: &HashMap<String, MacroDef>, d: &mut Diags, path: &str, next_id: &mut u32, depth: u32) {
    expand_expr(&mut n.k.cond, table, d, path, next_id, depth);
    expand_block(&mut n.k.then_, table, d, path, next_id, depth);
    if let Some(tail) = &mut n.k.els {
        match tail {
            IfTail::Block(b) => expand_block(b, table, d, path, next_id, depth),
            IfTail::If(nn) => expand_if_node(nn, table, d, path, next_id, depth),
        }
    }
}

fn walk_pat(p: &mut Pat, f: &mut dyn FnMut(&mut EPtr)) {
    match p {
        Pat::Lit { expr } => f(expr),
        Pat::Range { lo, hi, .. } => {
            f(lo);
            f(hi);
        }
        _ => {}
    }
}

fn walk_ty(t: &mut crate::frontend::ast::N<Ty>, f: &mut dyn FnMut(&mut EPtr)) {
    match &mut t.k {
        Ty::Array { elem, len } => {
            walk_ty(elem, f);
            if let Some(l) = len {
                f(l);
            }
        }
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
    }
}

// ---------------- 表达式展开 ----------------

/// 递归展开表达式 `e` 中的所有宏调用。`depth` 为当前展开深度
/// （顶层调用点为 0，宏体内嵌套调用逐层 +1）。
fn expand_expr(e: &mut EPtr, table: &HashMap<String, MacroDef>, d: &mut Diags, path: &str, next_id: &mut u32, depth: u32) {
    // 该节点是否为宏调用：callee 是单段裸 Path 且命中宏表
    let call_name: Option<String> = match &e.k {
        Expr::Call { callee, .. } => match &callee.k {
            Expr::Path { segs, args } if segs.len() == 1 && args.is_empty() => {
                if table.contains_key(&segs[0]) {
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
        if depth >= MAX_MACRO_DEPTH {
            let msg = crate::diag_msg::tr(
                d.lang,
                "E2018",
                "宏 `{0}` 展开深度超过 {1}（疑似递归宏）",
                &[&name, &MAX_MACRO_DEPTH],
            );
            d.error("E2018", msg, path, e.tok.line, e.tok.col, e.tok.eline, e.tok.ecol, "L-macro");
            return;
        }
        // 1. 先展开实参内部的宏调用（底向上）
        if let Expr::Call { args, .. } = &mut e.k {
            for a in args.iter_mut() {
                expand_expr(&mut a.k.expr, table, d, path, next_id, depth);
            }
        }
        // 2. 取宏定义并核对实参个数
        let def = table.get(&name).unwrap();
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
            d.error("E2017", msg, path, e.tok.line, e.tok.col, e.tok.eline, e.tok.ecol, "L-macro");
            return; // 保留原调用点，让 sema 按常规调用继续检查
        }
        // 3. 实参替换进宏体副本，重编号，原位替换调用点
        let mut body: EPtr = Box::new((*def.body).clone());
        subst(&mut body, &def.params, &arg_exprs);
        renumber(&mut body, next_id);
        *e = body;
        // 4. 宏体内可能嵌套其他宏调用，继续展开
        expand_expr(e, table, d, path, next_id, depth + 1);
        return;
    }
    // 非宏调用节点：递归子表达式
    let mut f = |x: &mut EPtr| expand_expr(x, table, d, path, next_id, depth);
    walk_children(&mut e.k, &mut f);
}

/// 形参替换：把 `body` 中所有与形参同名的裸标识符（单段 Path）替换为实参。
/// 实参在替换前已完成展开，替换后不再向下递归（避免重复展开）。
fn subst(body: &mut EPtr, params: &[String], args: &[EPtr]) {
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

/// 为展开产生的节点子树重新分配唯一 id（克隆体不得与原声明共享 id，
/// 否则 sema 槽位会串写）。
fn renumber(e: &mut EPtr, next_id: &mut u32) {
    e.id = *next_id;
    *next_id += 1;
    let mut f = |x: &mut EPtr| renumber(x, next_id);
    walk_children(&mut e.k, &mut f);
}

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
        Expr::AddrOf { operand } | Expr::Deref { operand } => f(operand),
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
        _ => {}
    }
}

/// IfNode 子表达式遍历（语句与表达式的 if 共用；`els` 链递归）
fn walk_if_node(n: &mut crate::frontend::ast::IfNode, f: &mut dyn FnMut(&mut EPtr)) {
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
        Stmt::VarDecl { explicit_ty, init, .. } => {
            if let Some(t) = explicit_ty {
                walk_ty(t, f);
            }
            if let Some(e) = init {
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
                ForKind::Range { lo, hi, .. } => {
                    f(lo);
                    f(hi);
                }
                ForKind::Step { lo, hi, step, .. } => {
                    f(lo);
                    f(hi);
                    f(step);
                }
                ForKind::Iter { iterable, .. } | ForKind::Kv { iterable, .. } => f(iterable),
                ForKind::Cond => {}
            }
            walk_block_children(body, f);
        }
        Stmt::While { cond, body } => {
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
        Stmt::Defer { call } => f(call),
        Stmt::Unsafe { body } => walk_block_children(body, f),
        Stmt::GlobalAssign { value, .. } => f(value),
        Stmt::Break { .. } | Stmt::Continue { .. } | Stmt::Return { value: None } => {}
    }
}
