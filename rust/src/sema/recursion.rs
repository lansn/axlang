//! 线性递归检测 + 累加器推导（Scheme A，P0 阶段）和
//! 多递归显式栈转换（Scheme B，P0 阶段）。
//!
//! Scheme A 检测形如：
//! ```ax
//! int fact(int n) {
//!     if n <= 1 { return 1 }
//!     return n * fact(n - 1)
//! }
//!```
//! 的线性递归模式，推导累加器类型、初始值、更新表达式。
//!
//! Scheme B 检测形如：
//! ```ax
//! int fib(int n) {
//!     if n <= 1 { return n }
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
                Stmt::StaticIf { then_stmts, else_stmts, .. } => {
                    // static if 是编译期条件编译，两个分支均可能被选中（保守处理）
                    for sp2 in then_stmts.iter().chain(else_stmts.iter()) {
                        match &sp2.k {
                            Stmt::If(n) => {
                                if let Some(base_id) = self.extract_base_return_id(&n.then_) {
                                    base_cond_id = Some(n.cond.id);
                                    base_expr_id = Some(base_id);
                                }
                            }
                            Stmt::Return { value } => {
                                if let Some(expr) = value {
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
            Stmt::StaticIf { cond, then_stmts, else_stmts } => {
                if cond.id == id {
                    return Some(&**cond);
                }
                for sp in then_stmts.iter().chain(else_stmts.iter()) {
                    if let Some(e) = Self::find_expr_in_stmt(&sp.k, id) {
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
                Stmt::StaticIf { then_stmts, else_stmts, .. } => {
                    for sp in then_stmts.iter().chain(else_stmts.iter()) {
                        let blk = ast::Block { tok: sp.tok.clone(), stmts: vec![sp.clone()] };
                        if self.has_defer_or_try(&blk) {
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
    ///     if n <= 1 { return n }
    ///     return fib(n - 1) + fib(n - 2)
    /// }
    /// ```
    /// 即：基准情况 `if cond { return base; }` + 递归情况 `return expr;`，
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
                Stmt::StaticIf { then_stmts, else_stmts, .. } => {
                    // static if 是编译期条件编译，两个分支均可能被选中（保守处理）
                    for sp2 in then_stmts.iter().chain(else_stmts.iter()) {
                        match &sp2.k {
                            Stmt::If(n) => {
                                if let Some(base_id) = self.extract_base_return_id(&n.then_) {
                                    base_cond_id = Some(n.cond.id);
                                    base_expr_id = Some(base_id);
                                }
                            }
                            Stmt::Return { value } => {
                                if let Some(expr) = value {
                                    if let Some(sites) = self.extract_multi_rec_sites(expr, f) {
                                        rec_sites = Some(sites);
                                    }
                                }
                            }
                            _ => {}
                        }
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

// ========================================================================
// Scheme B 扩展：互递归显式栈转换
// ========================================================================

/// 互递归调用站点：调用环内另一个函数。
/// 每个站点记录目标函数、实参、返回后的 stage 及 tmp 保存信息。
#[derive(Clone, Debug)]
pub struct MutRecSite {
    /// 进入此调用前的 stage 编号
    pub enter_stage: u32,
    /// 从此调用返回后的 stage 编号
    pub return_stage: u32,
    /// 目标函数在环内的索引（0..func_ids.len()-1）
    pub target_func_idx: usize,
    /// 目标函数的 fid
    pub target_fid: usize,
    /// 实参节点 id 列表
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

/// 互递归环转换信息（Scheme B 扩展：显式栈）。
///
/// codegen 阶段据此生成一个统一的 while(1)+switch(stage) 状态机，
/// 外层 switch 按 func_id 分派，内层 switch 按 stage 执行各函数逻辑，
/// 所有互递归函数共享一个显式栈 `Frame stack[1024]`，避免 C 栈溢出。
#[derive(Clone, Debug)]
pub struct MutualRecTransform {
    /// 环内函数 fid 列表（按检测顺序，索引 0 为入口函数）
    pub func_ids: Vec<usize>,
    /// 每个函数的基准情况条件表达式节点 id（如 `n <= 0`）
    pub base_cond_ids: Vec<u32>,
    /// 每个函数的基准情况返回表达式节点 id（如 `1` 或 `0`）
    pub base_expr_ids: Vec<u32>,
    /// 每个函数的调用站点（按函数索引对齐，站点内按求值顺序）
    pub rec_sites_per_func: Vec<Vec<MutRecSite>>,
    /// 返回类型（环内所有函数必须相同）
    pub ret_ty: Ty,
    /// 每个函数的参数数量（环内函数假设同签名，取第一个函数的参数数）
    pub param_count: usize,
    /// 需要的 tmp 字段总数（取各函数所需 tmp 最大值）
    pub tmp_count: usize,
}

impl<'a> Sema<'a> {
    /// 检测所有函数中的互递归环（强连通分量，大小 ≥ 2）。
    /// 调用点：`Sema::run()` 中所有 `check_func` 完成之后、结构体递归检查之后。
    /// 对每个互递归环，若每个函数都有基准情况且包含对环内函数的调用，
    /// 则生成 `MutualRecTransform` 存入对应函数的 `mutual_rec_transform`。
    pub fn detect_mutual_recursion(&mut self) {
        // 收集所有有函数体的非泛型顶层函数 fid
        let func_fids: Vec<usize> = (0..self.funcs.len())
            .filter(|&f| {
                let fi = &self.funcs[f];
                fi.body.is_some() && fi.generics.is_empty() && fi.owner.is_none()
            })
            .collect();

        // 建立 fid -> 节点索引的映射
        let mut fid_to_idx: std::collections::HashMap<usize, usize> = std::collections::HashMap::new();
        for (i, &fid) in func_fids.iter().enumerate() {
            fid_to_idx.insert(fid, i);
        }
        let n = func_fids.len();

        // 对每个函数，扫描函数体，收集它直接调用的函数 fid（仅限 func_fids 中的函数）
        let mut adj: Vec<Vec<usize>> = vec![Vec::new(); n];
        for (i, &fid) in func_fids.iter().enumerate() {
            let fi = &self.funcs[fid];
            let body = match &fi.body {
                Some(b) => b,
                None => continue,
            };
            let called = self.collect_callee_fids(body);
            crate::axc_debug!("[DEBUG mutual] fid={} name={} called={:?}", fid, fi.name, called);
            for &target in &called {
                if let Some(&ti) = fid_to_idx.get(&target) {
                    // 只加入互递归候选环中的函数（排除自身，自身由 Scheme B 单函数多递归处理）
                    if ti != i {
                        adj[i].push(ti);
                        crate::axc_debug!("[DEBUG mutual]   edge {} -> {} (idx {} -> {})", fid, target, i, ti);
                    }
                }
            }
        }

        // Tarjan 强连通分量
        let mut index = 0;
        let mut stack: Vec<usize> = Vec::new();
        let mut on_stack = vec![false; n];
        let mut indices = vec![None; n];
        let mut lowlink = vec![0; n];
        let mut sccs: Vec<Vec<usize>> = Vec::new();

        fn strongconnect(
            v: usize,
            adj: &[Vec<usize>],
            index: &mut usize,
            stack: &mut Vec<usize>,
            on_stack: &mut Vec<bool>,
            indices: &mut Vec<Option<u32>>,
            lowlink: &mut Vec<u32>,
            sccs: &mut Vec<Vec<usize>>,
        ) {
            indices[v] = Some(*index as u32);
            lowlink[v] = *index as u32;
            *index += 1;
            stack.push(v);
            on_stack[v] = true;

            for &w in &adj[v] {
                if indices[w].is_none() {
                    strongconnect(w, adj, index, stack, on_stack, indices, lowlink, sccs);
                    lowlink[v] = lowlink[v].min(lowlink[w]);
                } else if on_stack[w] {
                    lowlink[v] = lowlink[v].min(indices[w].unwrap());
                }
            }

            if lowlink[v] == indices[v].unwrap() {
                let mut comp = Vec::new();
                loop {
                    let w = stack.pop().unwrap();
                    on_stack[w] = false;
                    comp.push(w);
                    if w == v {
                        break;
                    }
                }
                sccs.push(comp);
            }
        }

        for v in 0..n {
            if indices[v].is_none() {
                strongconnect(v, &adj, &mut index, &mut stack, &mut on_stack, &mut indices, &mut lowlink, &mut sccs);
            }
        }

        // 调试：打印 SCC 检测结果
        crate::axc_debug!("[DEBUG mutual] sccs: {:?}", sccs);
        crate::axc_debug!("[DEBUG mutual] func_fids: {:?}", func_fids);

        // 对每个大小 ≥ 2 的 SCC，尝试构建互递归 transform
        for comp in &sccs {
            if comp.len() < 2 {
                continue;
            }
            // comp 中的节点索引（0..n），映射回 fid
            let comp_fids: Vec<usize> = comp.iter().map(|&i| func_fids[i]).collect();

            // 为 comp 内的每个 fid 分配环内索引
            let mut func_idx_in_env: std::collections::HashMap<usize, usize> = std::collections::HashMap::new();
            for (pos, &fid) in comp_fids.iter().enumerate() {
                func_idx_in_env.insert(fid, pos);
            }

            // 检查每个函数是否有基准情况和对环内函数的调用
            let mut base_cond_ids: Vec<u32> = Vec::new();
            let mut base_expr_ids: Vec<u32> = Vec::new();
            let mut rec_sites_per_func: Vec<Vec<MutRecSite>> = Vec::new();
            let mut ret_ty: Option<Ty> = None;
            let mut param_count: Option<usize> = None;
            let mut ok = true;

            for &fid in &comp_fids {
                let fi = &self.funcs[fid];
                let body = fi.body.as_ref().expect("mutual_rec requires body");

                // 基准情况
                let (bc, be) = match self.extract_base_cond_expr(body) {
                    Some((b, e)) => (b, e),
                    None => { ok = false; break; }
                };
                base_cond_ids.push(bc);
                base_expr_ids.push(be);

                // 返回类型和参数数
                if ret_ty.is_none() {
                    ret_ty = Some(fi.ret.clone());
                    param_count = Some(fi.params.len());
                } else if ret_ty.as_ref().unwrap() != &fi.ret {
                    // 返回类型不一致，暂不支持
                    ok = false;
                    break;
                }

                // 收集该函数对环内其他函数的调用站点
                let sites = self.extract_mut_rec_sites(body, fid, &func_idx_in_env);
                if sites.is_empty() {
                    ok = false;
                    break;
                }
                rec_sites_per_func.push(sites);
            }

            if !ok {
                continue;
            }

            let ret_ty = ret_ty.unwrap();
            let param_count = param_count.unwrap();

            // 为每个站点分配 stage、tmp_idx、combine 字段（会设置 save_to_tmp）
            self.assign_mutual_stages(&mut rec_sites_per_func, 0);

            // 计算 tmp_count（各函数非最后站点数的最大值）
            // 必须在 assign_mutual_stages 之后，因为 save_to_tmp 才在那里被设置。
            let mut tmp_count = 0usize;
            for sites in &rec_sites_per_func {
                let cnt = sites.iter().filter(|s| s.save_to_tmp).count();
                tmp_count = tmp_count.max(cnt);
            }

            let mrt = MutualRecTransform {
                func_ids: comp_fids.clone(),
                base_cond_ids,
                base_expr_ids,
                rec_sites_per_func,
                ret_ty,
                param_count,
                tmp_count,
            };

            crate::axc_debug!("[DEBUG mutual] created mrt for comp={:?}, func_ids={:?}", comp, comp_fids);

            // 存入环内每个函数的 mutual_rec_transform
            for &fid in &comp_fids {
                self.funcs[fid].mutual_rec_transform = Some(mrt.clone());
                crate::axc_debug!("[DEBUG mutual] set mutual_rec_transform for fid={}", fid);
            }
        }
    }

    /// 扫描语句块，收集所有直接调用的函数 fid。
    fn collect_callee_fids(&self, block: &ast::Block) -> Vec<usize> {
        let mut fids = Vec::new();
        for sp in &block.stmts {
            self.collect_callee_fids_from_stmt(&sp.k, &mut fids);
        }
        fids
    }

    fn collect_callee_fids_from_stmt(&self, stmt: &ast::Stmt, fids: &mut Vec<usize>) {
        match stmt {
            ast::Stmt::Return { value } => {
                if let Some(v) = value {
                    self.collect_callee_fids_from_expr(v, fids);
                }
            }
            ast::Stmt::If(n) => {
                self.collect_callee_fids_from_expr(&n.cond, fids);
                self.collect_callee_fids_from_block(&n.then_, fids);
                if let Some(ast::IfTail::Block(b)) = &n.els {
                    self.collect_callee_fids_from_block(b, fids);
                }
            }
            ast::Stmt::StaticIf { then_stmts, else_stmts, .. } => {
                // static if 是编译期条件编译，两个分支均可能被选中（保守收集）
                for sp2 in then_stmts.iter().chain(else_stmts.iter()) {
                    self.collect_callee_fids_from_stmt(&sp2.k, fids);
                }
            }
            ast::Stmt::Block(b) => self.collect_callee_fids_from_block(b, fids),
            ast::Stmt::While { cond, body, .. } => {
                self.collect_callee_fids_from_expr(cond, fids);
                self.collect_callee_fids_from_block(body, fids);
            }
            ast::Stmt::For { body, .. } => self.collect_callee_fids_from_block(body, fids),
            _ => {}
        }
    }

    fn collect_callee_fids_from_block(&self, block: &ast::Block, fids: &mut Vec<usize>) {
        for sp in &block.stmts {
            self.collect_callee_fids_from_stmt(&sp.k, fids);
        }
    }

    fn collect_callee_fids_from_expr(&self, expr: &'a ast::N<ast::Expr>, fids: &mut Vec<usize>) {
        match &expr.k {
            ast::Expr::Call { callee, args } => {
                // 优先用 res_of 查找；若失败，通过 Path segs + func_by_name 回退
                let mut resolved_fid: Option<usize> = None;
                if let Some(crate::sema::Res::Func(fid)) = self.res_of(callee.id) {
                    resolved_fid = Some(fid);
                } else if let ast::Expr::Path { segs, .. } = &callee.k {
                    if segs.len() == 1 {
                        if let Some(fids) = self.func_by_name.get(segs[0].as_str()) {
                            // P6-P1-T1：函数重载，取首个 fid 作为递归检测回退
                            if let Some(&fid) = fids.first() {
                                resolved_fid = Some(fid);
                            }
                        }
                    }
                }
                if let Some(fid) = resolved_fid {
                    fids.push(fid);
                }
                for a in args {
                    self.collect_callee_fids_from_expr(&a.k.expr, fids);
                }
                // callee 本身也可能是表达式（如函数指针），递归查找
                self.collect_callee_fids_from_expr(callee, fids);
            }
            ast::Expr::Binary { lhs, rhs, .. } => {
                self.collect_callee_fids_from_expr(lhs, fids);
                self.collect_callee_fids_from_expr(rhs, fids);
            }
            ast::Expr::Unary { operand, .. } => {
                self.collect_callee_fids_from_expr(operand, fids);
            }
            ast::Expr::Ternary { cond, then_, els, .. } => {
                self.collect_callee_fids_from_expr(cond, fids);
                self.collect_callee_fids_from_expr(then_, fids);
                self.collect_callee_fids_from_expr(els, fids);
            }
            ast::Expr::If(if_node) => {
                self.collect_callee_fids_from_expr(&if_node.cond, fids);
                self.collect_callee_fids_from_block(&if_node.then_, fids);
                if let Some(ast::IfTail::Block(b)) = &if_node.els {
                    self.collect_callee_fids_from_block(b, fids);
                }
            }
            ast::Expr::Index { recv, index, .. } => {
                self.collect_callee_fids_from_expr(recv, fids);
                self.collect_callee_fids_from_expr(index, fids);
            }
            ast::Expr::FieldAccess { recv, .. } => {
                self.collect_callee_fids_from_expr(recv, fids);
            }
            ast::Expr::SafeAccess { recv, .. } => {
                self.collect_callee_fids_from_expr(recv, fids);
            }
            ast::Expr::MethodCall { recv, args, .. } => {
                self.collect_callee_fids_from_expr(recv, fids);
                for a in args {
                    self.collect_callee_fids_from_expr(&a.k.expr, fids);
                }
            }
            ast::Expr::SafeCall { recv, args, .. } => {
                self.collect_callee_fids_from_expr(recv, fids);
                for a in args {
                    self.collect_callee_fids_from_expr(&a.k.expr, fids);
                }
            }
            ast::Expr::New { args, .. } => {
                for a in args {
                    self.collect_callee_fids_from_expr(&a.k.expr, fids);
                }
            }
            ast::Expr::TupleLit { elems } => {
                for e in elems {
                    self.collect_callee_fids_from_expr(e, fids);
                }
            }
            ast::Expr::ArrayLit { elems } => {
                for e in elems {
                    self.collect_callee_fids_from_expr(e, fids);
                }
            }
            ast::Expr::BraceLit { pairs } => {
                for (_, e) in pairs {
                    self.collect_callee_fids_from_expr(e, fids);
                }
            }
            _ => {}
        }
    }

    /// 从函数体中提取基准情况条件和基准表达式：要求 `if cond { return base; }`。
    fn extract_base_cond_expr(&self, block: &ast::Block) -> Option<(u32, u32)> {
        for sp in &block.stmts {
            if let ast::Stmt::If(n) = &sp.k {
                if let Some(base_id) = self.extract_base_return_id(&n.then_) {
                    return Some((n.cond.id, base_id));
                }
            }
            if let ast::Stmt::StaticIf { then_stmts, else_stmts, .. } = &sp.k {
                for sp2 in then_stmts.iter().chain(else_stmts.iter()) {
                    if let ast::Stmt::If(n) = &sp2.k {
                        if let Some(base_id) = self.extract_base_return_id(&n.then_) {
                            return Some((n.cond.id, base_id));
                        }
                    }
                }
            }
        }
        None
    }

    /// 从函数体中提取对环内函数的调用站点，按左到右求值顺序。
    fn extract_mut_rec_sites(
        &self,
        block: &ast::Block,
        fid: usize,
        func_idx_in_env: &std::collections::HashMap<usize, usize>,
    ) -> Vec<MutRecSite> {
        let mut sites: Vec<MutRecSite> = Vec::new();
        self.collect_mut_rec_sites_from_block(block, fid, func_idx_in_env, &mut sites);
        sites
    }

    fn collect_mut_rec_sites_from_expr(
        &self,
        expr: &'a ast::N<ast::Expr>,
        fid: usize,
        func_idx_in_env: &std::collections::HashMap<usize, usize>,
        sites: &mut Vec<MutRecSite>,
    ) {
        match &expr.k {
            ast::Expr::Call { callee, args } => {
                // 优先用 res_of 查找；若失败，通过 Path segs + func_by_name 回退
                let mut target_fid: Option<usize> = None;
                if let Some(crate::sema::Res::Func(fid2)) = self.res_of(callee.id) {
                    target_fid = Some(fid2);
                } else if let ast::Expr::Path { segs, .. } = &callee.k {
                    if segs.len() == 1 {
                        if let Some(fids) = self.func_by_name.get(segs[0].as_str()) {
                            // P6-P1-T1：函数重载，取首个 fid 作为递归检测回退
                            if let Some(&fid2) = fids.first() {
                                target_fid = Some(fid2);
                            }
                        }
                    }
                }
                if let Some(target_fid) = target_fid {
                    // 记录对环内函数的调用（包括自身，自身由显式栈模拟自递归）
                    if let Some(&target_idx) = func_idx_in_env.get(&target_fid) {
                        let arg_ids: Vec<u32> = args
                            .iter()
                            .map(|a| a.k.expr.id)
                            .collect();
                        sites.push(MutRecSite {
                            enter_stage: 0,
                            return_stage: 0,
                            target_func_idx: target_idx,
                            target_fid,
                            arg_ids,
                            save_to_tmp: false,
                            tmp_idx: None,
                            combine_op: None,
                            combine_left_tmp: None,
                        });
                    }
                }
                // 继续递归查找嵌套调用
                for a in args {
                    self.collect_mut_rec_sites_from_expr(&a.k.expr, fid, func_idx_in_env, sites);
                }
            }
            ast::Expr::Binary { op, lhs, rhs } => {
                let sites_before = sites.len();
                self.collect_mut_rec_sites_from_expr(lhs, fid, func_idx_in_env, sites);
                self.collect_mut_rec_sites_from_expr(rhs, fid, func_idx_in_env, sites);
                // 为最后添加的站点设置合并运算符（如 "f1(n-1) + f2(n-1)" 中的 "+"）
                if sites.len() > sites_before {
                    // 先在不可变借用下统计前面站点中需保存到 tmp 的数量，
                    // 避免与随后的 sites.last_mut() 可变借用冲突。
                    let tmp_count_before = sites[..sites.len()-1].iter().filter(|s| s.save_to_tmp).count();
                    if let Some(last) = sites.last_mut() {
                        last.combine_op = Some(op.clone());
                        if tmp_count_before > 0 {
                            last.combine_left_tmp = Some(0);
                        }
                    }
                }
            }
            ast::Expr::Unary { operand, .. } => {
                self.collect_mut_rec_sites_from_expr(operand, fid, func_idx_in_env, sites);
            }
            ast::Expr::Ternary { cond, then_, els, .. } => {
                self.collect_mut_rec_sites_from_expr(cond, fid, func_idx_in_env, sites);
                self.collect_mut_rec_sites_from_expr(then_, fid, func_idx_in_env, sites);
                self.collect_mut_rec_sites_from_expr(els, fid, func_idx_in_env, sites);
            }
            ast::Expr::If(if_node) => {
                self.collect_mut_rec_sites_from_expr(&if_node.cond, fid, func_idx_in_env, sites);
                self.collect_mut_rec_sites_from_block(&if_node.then_, fid, func_idx_in_env, sites);
                if let Some(ast::IfTail::Block(b)) = &if_node.els {
                    self.collect_mut_rec_sites_from_block(b, fid, func_idx_in_env, sites);
                }
            }
            ast::Expr::Index { recv, index, .. } => {
                self.collect_mut_rec_sites_from_expr(recv, fid, func_idx_in_env, sites);
                self.collect_mut_rec_sites_from_expr(index, fid, func_idx_in_env, sites);
            }
            ast::Expr::FieldAccess { recv, .. } => {
                self.collect_mut_rec_sites_from_expr(recv, fid, func_idx_in_env, sites);
            }
            ast::Expr::SafeAccess { recv, .. } => {
                self.collect_mut_rec_sites_from_expr(recv, fid, func_idx_in_env, sites);
            }
            ast::Expr::MethodCall { recv, args, .. } => {
                self.collect_mut_rec_sites_from_expr(recv, fid, func_idx_in_env, sites);
                for a in args {
                    self.collect_mut_rec_sites_from_expr(&a.k.expr, fid, func_idx_in_env, sites);
                }
            }
            ast::Expr::SafeCall { recv, args, .. } => {
                self.collect_mut_rec_sites_from_expr(recv, fid, func_idx_in_env, sites);
                for a in args {
                    self.collect_mut_rec_sites_from_expr(&a.k.expr, fid, func_idx_in_env, sites);
                }
            }
            ast::Expr::New { args, .. } => {
                for a in args {
                    self.collect_mut_rec_sites_from_expr(&a.k.expr, fid, func_idx_in_env, sites);
                }
            }
            ast::Expr::TupleLit { elems } => {
                for e in elems {
                    self.collect_mut_rec_sites_from_expr(e, fid, func_idx_in_env, sites);
                }
            }
            ast::Expr::ArrayLit { elems } => {
                for e in elems {
                    self.collect_mut_rec_sites_from_expr(e, fid, func_idx_in_env, sites);
                }
            }
            ast::Expr::BraceLit { pairs } => {
                for (_, e) in pairs {
                    self.collect_mut_rec_sites_from_expr(e, fid, func_idx_in_env, sites);
                }
            }
            _ => {}
        }
    }

    fn collect_mut_rec_sites_from_block(
        &self,
        block: &ast::Block,
        fid: usize,
        func_idx_in_env: &std::collections::HashMap<usize, usize>,
        sites: &mut Vec<MutRecSite>,
    ) {
        for sp in &block.stmts {
            match &sp.k {
                ast::Stmt::Return { value } => {
                    if let Some(v) = value {
                        self.collect_mut_rec_sites_from_expr(v, fid, func_idx_in_env, sites);
                    }
                }
                ast::Stmt::If(n) => {
                    self.collect_mut_rec_sites_from_expr(&n.cond, fid, func_idx_in_env, sites);
                    self.collect_mut_rec_sites_from_block(&n.then_, fid, func_idx_in_env, sites);
                    if let Some(ast::IfTail::Block(b)) = &n.els {
                        self.collect_mut_rec_sites_from_block(b, fid, func_idx_in_env, sites);
                    }
                }
                ast::Stmt::StaticIf { then_stmts, else_stmts, .. } => {
                    // static if 是编译期条件编译，两个分支均可能被选中（保守收集）
                    for sp2 in then_stmts.iter().chain(else_stmts.iter()) {
                        let blk = ast::Block { tok: sp2.tok.clone(), stmts: vec![sp2.clone()] };
                        self.collect_mut_rec_sites_from_block(&blk, fid, func_idx_in_env, sites);
                    }
                }
                ast::Stmt::Block(b) => {
                    self.collect_mut_rec_sites_from_block(b, fid, func_idx_in_env, sites);
                }
                ast::Stmt::While { body, .. } | ast::Stmt::For { body, .. } => {
                    self.collect_mut_rec_sites_from_block(body, fid, func_idx_in_env, sites);
                }
                _ => {}
            }
        }
    }

    /// 为互递归环的每个站点分配 stage、tmp_idx、combine 字段。
    /// 逻辑与单函数多递归相同，但每个函数独立编号 stage。
    fn assign_mutual_stages(
        &self,
        rec_sites_per_func: &mut Vec<Vec<MutRecSite>>,
        tmp_count: usize,
    ) {
        for sites in rec_sites_per_func.iter_mut() {
            let k = sites.len();
            let mut tmp_count_local = 0usize;
            for (i, site) in sites.iter_mut().enumerate() {
                site.enter_stage = i as u32;
                site.return_stage = (i + 1) as u32;
                if i < k - 1 {
                    site.save_to_tmp = true;
                    site.tmp_idx = Some(tmp_count_local);
                    tmp_count_local += 1;
                } else {
                    site.save_to_tmp = false;
                    site.tmp_idx = None;
                    if tmp_count_local > 0 {
                        site.combine_left_tmp = Some(0);
                    }
                }
            }
        }
    }
}
