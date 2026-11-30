//! 线性递归检测 + 累加器推导（Scheme A，P0 阶段）。
//!
//! 检测形如：
//! ```ax
//! int fact(int n) {
//!     if (n <= 1) return 1
//!     return n * fact(n - 1)
//! }
//!```
//! 的线性递归模式，推导累加器类型、初始值、更新表达式。
//!
//! 检测通过后，`AccTransform` 存入 `FuncInfo.acc_transform`，由 codegen 阶段
//! 生成辅助尾递归函数并复用现有 TCO 转为 while 循环。
//!
//! 所有表达式均以节点 id（u32）存储，由 codegen 阶段通过 `find_expr_by_id`
//! 在函数体 AST 中定位并生成 C 代码。

use crate::frontend::ast::{self, Expr, Stmt};
use crate::sema::{AccTransform, FuncInfo, Sema, Ty};
use crate::types::TyS;

impl<'a> Sema<'a> {
    /// 检查函数是否为线性递归，若是则返回 `AccTransform`。
    /// 调用点：`check_func` 中 `check_block` 之后。
    pub fn detect_linear_recursion(&self, f: &FuncInfo<'a>) -> Option<AccTransform> {
        let body = f.body.as_ref()?;

        // 快速前置检查：有 defer/try 的函数不转换（与 TCO 禁用条件一致）
        if self.has_defer_or_try(body) {
            return None;
        }

        // 参数必须全部是标量（可安全按值传递，不涉及数组/对象 move）
        if !f.params.iter().all(|(_, ty, _)| self.is_scalar_ty(ty)) {
            return None;
        }

        // 返回类型必须是标量（累加器类型 = 返回类型）
        if !self.is_scalar_ty(&f.ret) {
            return None;
        }

        let mut base_cond_id: Option<u32> = None;
        let mut base_expr_id: Option<u32> = None;
        let mut rec_arg_ids: Option<Vec<u32>> = None;
        let mut other_side_id: Option<u32> = None;
        let mut binop_op: Option<String> = None;
        let mut rec_is_left: Option<bool> = None;

        for sp in &body.stmts {
            match &sp.k {
                Stmt::If(n) => {
                    // 检查 then 分支是否为 `return base_expr;`
                    if let Some(base_id) = self.extract_base_return_id(&n.then_) {
                        base_cond_id = Some(n.cond.id);
                        base_expr_id = Some(base_id);
                    }
                }
                Stmt::Return { value } => {
                    if let Some(expr) = value {
                        // 检查是否为 `X op rec_call(args)` 或 `rec_call(args) op X`
                        if let Some((os_id, op, ril, arg_ids)) =
                            self.extract_recursive_binop(expr, f)
                        {
                            other_side_id = Some(os_id);
                            binop_op = Some(op);
                            rec_is_left = Some(ril);
                            rec_arg_ids = Some(arg_ids);
                        }
                    }
                }
                _ => {}
            }
        }

        let (
            base_cond_id,
            base_expr_id,
            rec_arg_ids,
            other_side_id,
            binop_op,
            rec_is_left,
        ) = (
            base_cond_id?,
            base_expr_id?,
            rec_arg_ids?,
            other_side_id?,
            binop_op?,
            rec_is_left?,
        );

        let acc_name = "acc".to_string();
        let acc_func_name = format!("{}_acc", f.name);

        Some(AccTransform {
            acc_name,
            acc_func_name,
            acc_ty: f.ret.clone(),
            base_cond_id,
            base_expr_id,
            rec_arg_ids,
            other_side_id,
            binop_op,
            rec_is_left,
        })
    }

    /// 从 `if` 分支块中提取基准情况返回表达式的节点 id：要求块只有一条 `return base;` 语句。
    fn extract_base_return_id(&self, block: &ast::Block) -> Option<u32> {
        let stmts = &block.stmts;
        if stmts.len() != 1 {
            return None;
        }
        match &stmts[0].k {
            Stmt::Return { value } => value.as_ref().map(|e| e.id),
            _ => None,
        }
    }

    /// 从返回表达式中提取线性递归模式：`X op rec_call(args)` 或 `rec_call(args) op X`。
    /// 返回：(非递归一侧节点 id, 二元运算符, 递归调用是否在左侧, 递归调用实参节点 id 列表)
    fn extract_recursive_binop(
        &self,
        expr: &'a ast::Expr,
        f: &FuncInfo<'a>,
    ) -> Option<(u32, String, bool, Vec<u32>)> {
        match &expr.k {
            Expr::Binary { op, lhs, rhs } => {
                // 检查左侧是否为自递归调用
                if let Some(arg_ids) = self.extract_self_call_arg_ids(lhs, f) {
                    return Some((rhs.id, op.clone(), true, arg_ids));
                }
                // 检查右侧是否为自递归调用
                if let Some(arg_ids) = self.extract_self_call_arg_ids(rhs, f) {
                    return Some((lhs.id, op.clone(), false, arg_ids));
                }
                None
            }
            _ => None,
        }
    }

    /// 检查表达式是否是对当前函数自身的直接调用，若是返回实参节点 id 列表。
    /// 与 codegen 层 `is_self_tail_call` 保持一致：同时校验路径名和解析后的函数 id。
    fn extract_self_call_arg_ids(
        &self,
        expr: &'a ast::Expr,
        f: &FuncInfo<'a>,
    ) -> Option<Vec<u32>> {
        match &expr.k {
            Expr::Call { callee, args } => {
                if let Expr::Path { segs, .. } = &callee.k {
                    if segs.len() == 1 && segs[0] == f.name {
                        if let Some(crate::sema::Res::Func(fid)) = self.res_of(callee.id) {
                            if self.funcs[fid].name == f.name {
                                return Some(args.iter().map(|a| a.k.expr.id).collect());
                            }
                        }
                    }
                }
                None
            }
            _ => None,
        }
    }

    /// 在函数体块中按节点 id 查找 `&'a ast::Expr` 引用，供 codegen 生成 C 代码时使用。
    pub fn find_expr_by_id(&self, block: &'a ast::Block, id: u32) -> Option<&'a ast::Expr> {
        for sp in &block.stmts {
            if let Some(e) = Self::find_expr_in_stmt(&sp.k, id) {
                return Some(e);
            }
        }
        None
    }

    fn find_expr_in_stmt<'b>(stmt: &'b ast::Stmt, id: u32) -> Option<&'b ast::Expr> {
        match stmt {
            Stmt::Return { value } => {
                if let Some(v) = value {
                    if v.id == id {
                        return Some(&v.k);
                    }
                    Self::find_expr_in_expr(&v.k, id)
                } else {
                    None
                }
            }
            Stmt::If(n) => {
                if n.cond.id == id {
                    return Some(&n.cond.k);
                }
                if let Some(e) = Self::find_expr_in_block(&n.then_, id) {
                    return Some(e);
                }
                if let Some(ast::IfTail::Block(b)) = &n.els {
                    if let Some(e) = Self::find_expr_in_block(b, id) {
                        return Some(e);
                    }
                }
                None
            }
            Stmt::Block(b) => Self::find_expr_in_block(b, id),
            Stmt::While { cond, body, .. } => {
                if cond.id == id {
                    return Some(&cond.k);
                }
                Self::find_expr_in_block(body, id)
            }
            Stmt::For { body, .. } => Self::find_expr_in_block(body, id),
            _ => None,
        }
    }

    fn find_expr_in_block<'b>(block: &'b ast::Block, id: u32) -> Option<&'b ast::Expr> {
        for sp in &block.stmts {
            if let Some(e) = Self::find_expr_in_stmt(&sp.k, id) {
                return Some(e);
            }
        }
        None
    }

    fn find_expr_in_expr<'b>(expr: &'b ast::Expr, id: u32) -> Option<&'b ast::Expr> {
        if expr.id == id {
            return Some(expr);
        }
        match expr {
            Expr::Binary { lhs, rhs, .. } => {
                Self::find_expr_in_expr(lhs, id).or_else(|| Self::find_expr_in_expr(rhs, id))
            }
            Expr::Call { callee, args } => {
                Self::find_expr_in_expr(callee, id).or_else(|| {
                    args.iter().find_map(|a| Self::find_expr_in_expr(&a.k.expr.k, id))
                })
            }
            Expr::Unary { operand, .. } => Self::find_expr_in_expr(operand, id),
            Expr::Ternary { cond, then_, els, .. } => {
                Self::find_expr_in_expr(cond, id)
                    .or_else(|| Self::find_expr_in_expr(then_, id))
                    .or_else(|| Self::find_expr_in_expr(els, id))
            }
            Expr::If(if_node) => {
                Self::find_expr_in_expr(&if_node.cond.k, id)
                    .or_else(|| Self::find_expr_in_block(&if_node.then_, id))
                    .or_else(|| {
                        if let Some(ast::IfTail::Block(b)) = &if_node.els {
                            Self::find_expr_in_block(b, id)
                        } else {
                            None
                        }
                    })
            }
            Expr::Index { recv, index, .. } => {
                Self::find_expr_in_expr(recv, id)
                    .or_else(|| Self::find_expr_in_expr(index, id))
            }
            Expr::FieldAccess { recv, .. } => Self::find_expr_in_expr(recv, id),
            Expr::SafeAccess { recv, .. } => Self::find_expr_in_expr(recv, id),
            Expr::MethodCall { recv, args, .. } => {
                Self::find_expr_in_expr(recv, id).or_else(|| {
                    args.iter().find_map(|a| Self::find_expr_in_expr(&a.k.expr.k, id))
                })
            }
            Expr::SafeCall { recv, args, .. } => {
                Self::find_expr_in_expr(recv, id).or_else(|| {
                    args.iter().find_map(|a| Self::find_expr_in_expr(&a.k.expr.k, id))
                })
            }
            Expr::New { args, .. } => args.iter().find_map(|a| Self::find_expr_in_expr(&a.k.expr.k, id)),
            Expr::TupleLit { elems } => {
                elems.iter().find_map(|e| Self::find_expr_in_expr(&e.k, id))
            }
            Expr::ArrayLit { elems } => {
                elems.iter().find_map(|e| Self::find_expr_in_expr(&e.k, id))
            }
            Expr::BraceLit { pairs } => {
                pairs.iter().find_map(|(_, e)| Self::find_expr_in_expr(e, id))
            }
            _ => None,
        }
    }

    /// 函数体中是否包含 defer 或 try/catch：包含则不转换。
    fn has_defer_or_try(&self, block: &ast::Block) -> bool {
        for sp in &block.stmts {
            match &sp.k {
                Stmt::Defer { .. } => return true,
                Stmt::TryCatch(_) => return true,
                Stmt::If(n) => {
                    if self.has_defer_or_try(&n.then_) {
                        return true;
                    }
                    if let Some(ast::IfTail::Block(b)) = &n.els {
                        if self.has_defer_or_try(b) {
                            return true;
                        }
                    }
                }
                Stmt::Block(b) => {
                    if self.has_defer_or_try(b) {
                        return true;
                    }
                }
                Stmt::While { body, .. } | Stmt::For { body, .. } => {
                    if self.has_defer_or_try(body) {
                        return true;
                    }
                }
                _ => {}
            }
        }
        false
    }

    /// 类型是否为标量（可安全按值传递，不涉及 move 的数组/对象）。
    fn is_scalar_ty(&self, ty: &Ty) -> bool {
        match &**ty {
            TyS::Bool | TyS::Int(..) | TyS::Float | TyS::Float32 | TyS::Decimal => true,
            TyS::Nullable(inner) => self.is_scalar_ty(inner),
            _ => false,
        }
    }
}
