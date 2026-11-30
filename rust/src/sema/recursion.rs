//! 线性递归检测 + 累加器推导（Scheme A，P0 阶段）和
//! 多递归显式栈转换（Scheme B，P0 阶段）。
//!
//! Scheme A 检测形如：
//! ```ax
//! int fact(int n) {
//!     if (n <= 1) return 1
//!     return n * fact(n - 1)
//! }
//!```
//! 的线性递归模式，推导累加器类型、初始值、更新表达式。
//!
//! Scheme B 检测形如：
//! ```ax
//! int fib(int n) {
//!     if (n <= 1) return n
//!     return fib(n - 1) + fib(n - 2)
//! }
//!```
//! 的多递归模式，推导显式栈转换所需信息（基准条件、递归调用站点、
//! stage 编号、tmp 字段等）。
//!
//! 检测通过后，`AccTransform` 存入 `FuncInfo.acc_transform`（Scheme A），
//! `MultiRecTransform` 存入 `FuncInfo.multi_rec_transform`（Scheme B），
//! 由 codegen 阶段生成对应的 C 代码。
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
        expr: &'a ast::N<ast::Expr>,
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
        expr: &'a ast::N<ast::Expr>,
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

    /// 在函数体块中按节点 id 查找 `&'a ast::N<ast::Expr>` 引用，供 codegen 生成 C 代码时使用。
    pub fn find_expr_by_id(&self, block: &'a ast::Block, id: u32) -> Option<&'a ast::N<ast::Expr>> {
        for sp in &block.stmts {
            if let Some(e) = Self::find_expr_in_stmt(&sp.k, id) {
                return Some(e);
            }
        }
        None
    }

    fn find_expr_in_stmt<'b>(stmt: &'b ast::Stmt, id: u32) -> Option<&'b ast::N<ast::Expr>> {
        match stmt {
            Stmt::Return { value } => {
                if let Some(v) = value {
                    if v.id == id {
                        return Some(v);
                    }
                    Self::find_expr_in_expr(v, id)
                } else {
                    None
                }
            }
            Stmt::If(n) => {
                if n.cond.id == id {
                    return Some(&n.cond);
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
                    return Some(&cond);
                }
                Self::find_expr_in_block(body, id)
            }
            Stmt::For { body, .. } => Self::find_expr_in_block(body, id),
            _ => None,
        }
    }

    fn find_expr_in_block<'b>(block: &'b ast::Block, id: u32) -> Option<&'b ast::N<ast::Expr>> {
        for sp in &block.stmts {
            if let Some(e) = Self::find_expr_in_stmt(&sp.k, id) {
                return Some(e);
            }
        }
        None
    }

    fn find_expr_in_expr<'b>(expr: &'b ast::N<ast::Expr>, id: u32) -> Option<&'b ast::N<ast::Expr>> {
        if expr.id == id {
            return Some(expr);
        }
        match &expr.k {
            Expr::Binary { lhs, rhs, .. } => {
                Self::find_expr_in_expr(lhs, id).or_else(|| Self::find_expr_in_expr(rhs, id))
            }
            Expr::Call { callee, args } => {
                Self::find_expr_in_expr(callee, id).or_else(|| {
                    args.iter().find_map(|a| Self::find_expr_in_expr(&a.k.expr, id))
                })
            }
            Expr::Unary { operand, .. } => Self::find_expr_in_expr(operand, id),
            Expr::Ternary { cond, then_, els, .. } => {
                Self::find_expr_in_expr(cond, id)
                    .or_else(|| Self::find_expr_in_expr(then_, id))
                    .or_else(|| Self::find_expr_in_expr(els, id))
            }
            Expr::If(if_node) => {
                Self::find_expr_in_expr(&if_node.cond, id)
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
                    args.iter().find_map(|a| Self::find_expr_in_expr(&a.k.expr, id))
                })
            }
            Expr::SafeCall { recv, args, .. } => {
                Self::find_expr_in_expr(recv, id).or_else(|| {
                    args.iter().find_map(|a| Self::find_expr_in_expr(&a.k.expr, id))
                })
            }
            Expr::New { args, .. } => args.iter().find_map(|a| Self::find_expr_in_expr(&a.k.expr, id)),
            Expr::TupleLit { elems } => {
                elems.iter().find_map(|e| Self::find_expr_in_expr(e, id))
            }
            Expr::ArrayLit { elems } => {
                elems.iter().find_map(|e| Self::find_expr_in_expr(e, id))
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

    // ========================================================================
    // Scheme B：多递归显式栈转换
    // ========================================================================

    /// 检查函数是否为多递归（≥2 个对自身的递归调用），若是则返回 `MultiRecTransform`。
    /// 调用点：`check_func` 中 `check_block` 之后，在 `detect_linear_recursion` 之后。
    ///
    /// 适用模式：
    /// ```ax
    /// int fib(int n) {
    ///     if (n <= 1) return n
    ///     return fib(n - 1) + fib(n - 2)
    /// }
    /// ```
    /// 即：基准情况 `if (cond) return base;` + 递归情况 `return expr;`，
    /// 其中 expr 包含 ≥2 个对当前函数的直接递归调用。
    ///
    /// 当前仅支持二元表达式中左右操作数均为递归调用的模式（如 `fib(n-1) + fib(n-2)`）。
    pub fn detect_multi_recursion(&self, f: &FuncInfo<'a>) -> Option<MultiRecTransform> {
        let body = f.body.as_ref()?;

        // 快速前置检查：有 defer/try 的函数不转换（与 TCO 禁用条件一致）
        if self.has_defer_or_try(body) {
            return None;
        }

        // 参数必须全部是标量（可安全按值传递，不涉及数组/对象 move）
        if !f.params.iter().all(|(_, ty, _)| self.is_scalar_ty(ty)) {
            return None;
        }

        // 返回类型必须是标量
        if !self.is_scalar_ty(&f.ret) {
            return None;
        }

        let mut base_cond_id: Option<u32> = None;
        let mut base_expr_id: Option<u32> = None;
        let mut rec_sites: Option<Vec<RecSite>> = None;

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
                        // 检查是否为包含多个递归调用的表达式
                        if let Some(sites) = self.extract_multi_rec_sites(expr, f) {
                            rec_sites = Some(sites);
                        }
                    }
                }
                _ => {}
            }
        }

        let (base_cond_id, base_expr_id, mut rec_sites) =
            (base_cond_id?, base_expr_id?, rec_sites?);

        // 多递归要求 ≥2 个递归调用站点
        if rec_sites.len() < 2 {
            return None;
        }

        // 分配 stage 编号和 tmp 字段索引
        // stage 0: 基准检查 + 进入第 0 个调用
        // stage 1: 第 0 个调用返回，保存到 tmp0，进入第 1 个调用
        // stage 2: 第 1 个调用返回，保存到 tmp1，进入第 2 个调用
        // ...
        // stage k-1: 第 k-1 个调用返回，合并结果，sp--
        // 共 k 个 stage（0 ~ k-1），其中 k = rec_sites.len()
        let rec_count = rec_sites.len();
        let mut tmp_count = 0usize;
        for (i, site) in rec_sites.iter_mut().enumerate() {
            site.enter_stage = i as u32;
            site.return_stage = (i + 1) as u32;
            if i < rec_count - 1 {
                // 非最后一个调用：返回后保存结果到 tmp 字段
                site.save_to_tmp = true;
                site.tmp_idx = Some(tmp_count);
                tmp_count += 1;
            } else {
                // 最后一个调用：返回后合并所有结果，不需要保存
                site.save_to_tmp = false;
                site.tmp_idx = None;
                // 合并时左操作数来自第一个保存的 tmp（即 tmp0）
                if tmp_count > 0 {
                    site.combine_left_tmp = Some(0);
                }
            }
        }

        Some(MultiRecTransform {
            base_cond_id,
            base_expr_id,
            rec_sites,
            ret_ty: f.ret.clone(),
            tmp_count,
        })
    }

    /// 从返回表达式中提取多递归调用站点，按左到右求值顺序排列。
    /// 当前仅支持 `rec_call(args) op rec_call(args)` 这种二元表达式模式。
    /// 返回：按求值顺序排列的 RecSite 列表。
    fn extract_multi_rec_sites(
        &self,
        expr: &'a ast::N<ast::Expr>,
        f: &FuncInfo<'a>,
    ) -> Option<Vec<RecSite>> {
        match &expr.k {
            Expr::Binary { op, lhs, rhs } => {
                let mut sites: Vec<RecSite> = Vec::new();

                // 检查左侧是否为递归调用
                if let Some(arg_ids) = self.extract_self_call_arg_ids(lhs, f) {
                    sites.push(RecSite {
                        enter_stage: 0,
                        return_stage: 0, // 由 detect_multi_recursion 重新分配
                        arg_ids,
                        save_to_tmp: false,
                        tmp_idx: None,
                        combine_op: None,
                        combine_left_tmp: None,
                    });
                }
                // 检查右侧是否为递归调用
                if let Some(arg_ids) = self.extract_self_call_arg_ids(rhs, f) {
                    sites.push(RecSite {
                        enter_stage: 0,
                        return_stage: 0,
                        arg_ids,
                        save_to_tmp: false,
                        tmp_idx: None,
                        combine_op: None,
                        combine_left_tmp: None,
                    });
                }

                if sites.len() >= 2 {
                    // 为最后一个站点记录合并运算符（如 "+"）
                    if let Some(last) = sites.last_mut() {
                        last.combine_op = Some(op.clone());
                    }
                    Some(sites)
                } else {
                    None
                }
            }
            _ => None,
        }
    }
}

/// 单个递归调用站点信息（Scheme B：显式栈）。
#[derive(Clone, Debug)]
pub struct RecSite {
    /// 进入此递归调用前的 stage 编号
    pub enter_stage: u32,
    /// 从此递归调用返回后的 stage 编号
    pub return_stage: u32,
    /// 递归调用的实参节点 id 列表
    pub arg_ids: Vec<u32>,
    /// 是否需要将此调用结果保存到 tmp 字段（非最后一个调用需要保存）
    pub save_to_tmp: bool,
    /// tmp 字段索引（save_to_tmp 为 true 时有效）
    pub tmp_idx: Option<usize>,
    /// 合并运算符（仅最后一个调用有效，如 "+"），用于生成 `tmp_left op result`
    pub combine_op: Option<String>,
    /// 合并时左操作数来自哪个 tmp 字段（仅最后一个调用有效）
    pub combine_left_tmp: Option<usize>,
}

/// 多递归转换信息（Scheme B：显式栈）。
///
/// codegen 阶段据此生成显式栈的 while(1)+switch(stage) 状态机，
/// 将多递归函数体重写为迭代形式，避免栈溢出。
#[derive(Clone, Debug)]
pub struct MultiRecTransform {
    /// 基准情况条件表达式的节点 id（如 `n <= 1`）
    pub base_cond_id: u32,
    /// 基准情况返回表达式的节点 id（如 `n`）
    pub base_expr_id: u32,
    /// 递归调用站点，按求值顺序排列
    pub rec_sites: Vec<RecSite>,
    /// 返回类型
    pub ret_ty: Ty,
    /// 需要的 tmp 字段数量（= 非最后一个调用的数量）
    pub tmp_count: usize,
}
