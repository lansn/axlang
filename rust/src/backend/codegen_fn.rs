//! FnGen：单个函数的语句级 C 生成——控制流、defer、trap，以及
//! try/catch/finally 的展开（`try_stack` 记录错误变量与跳转标签；
//! return 前先按内→外跑 finally 链；只写 finally 也生成 rethrow 段，不吞错误）。
//! 语义槽统一读 `Sema::slots`（键 = 节点 id）。

use crate::frontend::ast::{self, Attr, Expr, Stmt};
use crate::backend::{cstr, san, AX_FAIL};
use crate::frontend::lexer::Tok;
use crate::sema::{Res, VarInfo};
use crate::types::*;
use std::cell::RefCell;
use std::rc::Rc;

use super::CodeGen;

/// binop_c 需要的节点最小信息集（tok + 转换标记），避免向深处传整个 AST 节点。
pub struct BinInfo<'t> {
    pub tok: &'t Tok,
    pub dec_conv: Option<&'static str>,
    pub null_lhs: bool,
    pub null_rhs: bool,
}

/// 一层 `try` 块的生成上下文。
///
/// `target` 是块内 `throw` / 展开失败要跳去的标签：try 体内指向 catch 链入口，
/// catch 体内指向 finally 入口（catch 里再抛不该被自己重新捕获）。
pub struct TryCtx<'a> {
    pub err_var: String,
    pub target: String,
    /// 进入 try 块前的 `defers.len()`：跳转时只展开块内的 defer，块外的留给函数出口。
    pub defers_depth: usize,
    /// 本层的 finally 体：`return` 离开函数前要按内→外补跑一遍。
    pub finally: Option<&'a ast::Block>,
}

/// 块尾清理动作：用户 `defer` 调用，或 arena 变量的整体释放（O-20：
/// 区域变量离开作用域时 `ax_arena_free` 一次性释放区域内全部对象）。
#[derive(Clone)]
pub enum DeferAction<'a> {
    /// 用户 `defer scope(...) <call>`：scope 决定在成功/失败/退出时是否执行
    Call { call: &'a ast::EPtr, scope: ast::ScopeKind },
    /// 局部 string 变量离开作用域自动释放（内存泄漏治理 Phase 1）
    StrFree(String),
    /// 局部数组变量离开作用域自动释放（Phase 2：drop_helper 名 + C 左值）
    DropHelper(String, String),
    /// Str 形参初值指针守卫（Phase 3）：形参初始缓冲归调用方所有，退出时
    /// 槽位指针 ≠ 初值（重赋值后的独占缓冲）才释放。
    ParamGuard { name: String, init: String },
}

/// 单个函数的 C 生成器。`defers` / `loop_labels` / `try_stack` 三个栈分别
/// 对应 defer、带标签循环、try 块的嵌套展开——跳转与 return 前要按栈序
/// 补跑 finally / defer；`try_seq` 给标签与临时量编号去重。
pub struct FnGen<'s, 'a, 'c> {
    pub cg: &'c mut CodeGen<'s, 'a>,
    pub f: &'s crate::sema::FuncInfo<'a>,
    pub cname: String,
    pub owner: Option<u32>,
    pub lines: Vec<String>,
    pub ind: usize,
    pub defers: Vec<Vec<DeferAction<'a>>>,
    pub loop_labels: Vec<(Option<String>, usize, String)>,
    pub try_stack: Vec<TryCtx<'a>>,
    pub try_seq: usize,
    /// 生成隐式展开时置位，避免同一节点反复进入隐式处理分支。
    pub suppress_implicit: bool,
    pub is_ctor: bool,
    pub is_main: bool,
    /// 函数体内是否存在对自身的直接尾递归调用；为 true 时，body() 会以
    /// `while (1) { ... }` 包装函数体，return_stmt 会将尾递归返回改写为
    /// 参数重绑 + continue，实现尾递归优化（TCO）。
    pub has_tail_recursion: bool,
    /// 显式栈模式下的栈帧指针前缀（如 "f->"）。为 Some 时，var_c 生成的
    /// 变量名会加此前缀，使参数/局部变量引用栈帧字段而非局部变量。
    pub stack_prefix: Option<String>,
    /// Str 形参的初值捕获变量（Phase 3 形参守卫）：函数体生成前先发射
    /// `const uint8_t* ax_pinit_N = (p_x).p;`，赋值点与退出守卫都引用它。
    pub param_init: std::collections::HashMap<String, String>,
    /// 待挂到函数最外层 defer 帧的形参守卫动作（body() 填充，首个 block() 接收）。
    pub pending_param_guards: Vec<DeferAction<'a>>,
    /// 当前 call_expr 内被 hoist 的引用类型实参临时变量名：用于在 var_decl
    /// 发布 `lv = f(t1, t2);` 后做别名空指针化，避免 t1/t2 与 lv 指向同一
    /// 堆块时的 double free。call_expr 起始处清零，var_decl 使用后清零。
    pub hoisted_call_args: Vec<String>,
    /// P6-P2-T2：panic 恢复点标签，在 body() 中设置，block() 中用于在 defer
    /// 前插入标签，以便 else 分支 goto 过去执行 defer。
    pub panic_defer_label: Option<String>,
    /// P1 叶子函数优化：true 时函数不发 setjmp/ax_panic_push，return_stmt
    /// 也就不应发 ax_panic_pop，否则 panic 栈被损坏。
    pub no_setjmp: bool,
    /// B4 Phase 3：当前 arena 上下文。Some(arena 变量 C 名) 表示正在 arena 块内，
    /// 代码生成器据此在容器构造时使用 arena 分配。
    pub current_arena: Option<String>,
    /// 函数调用实参被 sema 标记为 move（take）的 Path 源变量：在语句生成完毕后
    /// 统一 emit_zero 置空，避免源变量与新所有者（如构造函数字段）在作用域退出时
    /// 各自 drop 同一堆块。call_expr 生成实参时填充，stmt() 末尾 flush。
    pub pending_move_zeros: Vec<(&'a ast::EPtr, Ty)>,
}

impl<'s, 'a, 'c> FnGen<'s, 'a, 'c> {
    pub fn new(
        cg: &'c mut CodeGen<'s, 'a>,
        f: &'s crate::sema::FuncInfo<'a>,
        cname: String,
        owner: Option<u32>,
        is_ctor: bool,
    ) -> Self {
        let is_main = !is_ctor && f.name == "main";
        FnGen {
            cg,
            f,
            cname,
            owner,
            lines: Vec::new(),
            ind: 1,
            defers: Vec::new(),
            loop_labels: Vec::new(),
            try_stack: Vec::new(),
            try_seq: 0,
            suppress_implicit: false,
            is_ctor,
            is_main,
            has_tail_recursion: false,
            stack_prefix: None,
            param_init: std::collections::HashMap::new(),
            pending_param_guards: Vec::new(),
            hoisted_call_args: Vec::new(),
            panic_defer_label: None,
            current_arena: None,
            no_setjmp: false,
            pending_move_zeros: Vec::new(),
        }
    }

    // ---------- 语义槽快捷访问 ----------

    pub fn s(&self) -> &'s crate::sema::Sema<'a> {
        self.cg.s
    }

    pub fn ty_opt(&self, id: u32) -> Option<Ty> {
        self.slot(id).and_then(|s| s.ty.clone())
    }

    /// 节点没有类型结论时按 int 兜底（如已报错的表达式）。
    pub fn ty_or_int(&self, id: u32) -> Ty {
        self.ty_opt(id).unwrap_or_else(t_int)
    }

    /// 以 `(id, &'a ast::Expr)` 生成 C 表达式（供 acc_transform / multi_rec_transform 使用）。
    /// 内部包装成临时 `Box<N<Expr>>` 并安全地调用 `gen()` —— gen() 仅在调用期间读取节点，
    /// 不跨调用保存引用，因此 transmute 生命周期到 'a 是安全的。
    /// 若 `self.stack_prefix` 为 Some（如 "f->"），生成的路径表达式会加此前缀，
    /// 用于显式栈模式下引用栈帧字段。
    pub fn gen_expr_ref(&mut self, id: u32, expr: &'a ast::N<ast::Expr>, want: Option<&Ty>) -> String {
        let tmp = ast::N {
            id,
            tok: expr.tok.clone(),
            k: expr.k.clone(),
        };
        let boxed: ast::EPtr = Box::new(tmp);
        // SAFETY: gen() 只在调用期间读取节点引用，boxed 在 gen() 返回前仍然存活。
        let eptr_ref: &'a ast::EPtr = unsafe { std::mem::transmute(&boxed) };
        let mut fg = FnGen::new(self.cg, self.f, self.cname.clone(), self.owner, false);
        fg.stack_prefix = self.stack_prefix.clone();
        fg.gen(eptr_ref, want, false, false)
    }

    pub fn res_of(&self, id: u32) -> Option<Res> {
        self.slot(id).and_then(|s| s.res.clone())
    }

    fn slot(&self, id: u32) -> Option<&crate::sema::Slot> {
        self.cg.slot(&id)
    }

    pub fn is_move(&self, id: u32) -> bool {
        self.slot(id).map_or(false, |s| s.is_move)
    }

    // ---------- 输出 ----------

    pub fn emit(&mut self, line: String) {
        self.lines.push(format!("{}{}", "  ".repeat(self.ind), line));
    }

    pub fn raw(&mut self, line: &str) {
        self.lines.push(line.to_string());
    }

    pub fn tmpn(&mut self) -> String {
        self.cg.tmp_n += 1;
        format!("t{}", self.cg.tmp_n)
    }

    pub fn declare_deferred(&mut self, ty: &Ty, expr: &str) -> (String, String) {
        let n = self.tmpn();
        let ct = self.cg.ct(ty);
        // result<T> 在 C 层为结构体（ax_res_*），不能用整数 0 初始化，改为 {0}。
        let init = if matches!(&**ty, TyS::Result(_)) && expr == "0" {
            "{0}".to_string()
        } else {
            expr.to_string()
        };
        let decl = format!("{} {} = {};", ct, &n, init);
        (n, decl)
    }

    pub fn declare(&mut self, ty: &Ty, expr: &str) -> String {
        let (n, decl) = self.declare_deferred(ty, expr);
        self.emit(decl);
        n
    }

    pub fn pos_args(&self, tok: &Tok) -> String {
        format!("{}, {}, {}", cstr(&self.cg.path), tok.line, tok.col)
    }

    // ---------- 签名 / 函数体 ----------

    pub fn decl(&mut self) -> String {
        let ret = self.f.ret.clone();
        let erase = self.owner.map_or(false, |o| self.cg.is_erased_class(o));
        let mut ret = if erase && self.cg.is_ref_type(&ret) {
            "void*".to_string()
        } else {
            self.cg.ct(&ret)
        };
        // ref 返回值：C 层为指针返回类型（T* 或 const T*）
        if self.f.is_ref_return {
            ret = format!("{}*", ret);
        }
        let mut ps: Vec<String> = Vec::new();
        let mut self_param: Option<String> = None;
        if self.owner.is_some() && !self.f.is_static {
            self_param = Some("void* self_".to_string());
        }
        for (name, ty, borrow) in self.f.params.clone() {
            let is_ref = borrow.is_some();
            let ct_str = if is_ref {
                // ref 参数：按引用传递，C 层为指针（T* 或 const T*）
                let base = if erase && self.cg.is_ref_type(&ty) {
                    "void*".to_string()
                } else {
                    self.cg.ct(&ty)
                };
                match borrow.as_deref() {
                    Some("const") => format!("const {}*", base),
                    _ => format!("{}*", base),
                }
            } else {
                if erase && self.cg.is_ref_type(&ty) {
                    "void*".to_string()
                } else {
                    self.cg.ct(&ty)
                }
            };
            ps.push(format!("{} {}", ct_str, self.pv(&name)));
        }
        if let Some(sp) = self_param {
            ps.insert(0, sp);
        }
        // 可变参数：固定参数后追加 C 的 `...`
        if self.f.varargs {
            ps.push("...".to_string());
        }
        if ps.is_empty() {
            ps.push("void".to_string());
        }
        // A3 函数属性前缀（AX_ATTR 宏守卫，gcc 下生效）；@weak 需要外部
        // 链接才能被覆盖，强制取消 static
        let attr = crate::backend::fn_attr_prefix(self.f.fn_attrs.as_ref());
        // @weak/@alias 都要求真身外部链接：weak 要可被覆盖，alias 的别名
        // 符号目标必须是外部可见对象（gcc 对 static 目标报错）
        let needs_external = self
            .f
            .fn_attrs
            .as_ref()
            .map_or(false, |a| a.weak || a.alias.is_some());
        let static_kw = if self.f.is_export || self.cg.compile_stdlib_mod.is_some() || needs_external { "" } else { "static" };
        let decl = if static_kw.is_empty() {
            format!("{}{} {}({});", attr, ret, self.cname, ps.join(", "))
        } else {
            format!("static {}{} {}({});", attr, ret, self.cname, ps.join(", "))
        };
        decl
    }

    /// 引用类型在 C 层均为指针，参数/返回值统一擦除为 `void*`，以便
    /// 可擦除泛型类的多个实例共享同一方法代码（GTS）。
    /// `erase` 为 true 时，仅对该类为可擦除泛型实例的成员方法生效。
    fn ct_conv(&mut self, ty: &Ty, erase: bool) -> String {
        if erase && self.cg.is_ref_type(ty) {
            "void*".to_string()
        } else {
            self.cg.ct(ty)
        }
    }

    pub fn signature(&mut self) -> String {
        let ret = self.f.ret.clone();
        let erase = self.owner.map_or(false, |o| self.cg.is_erased_class(o));
        let mut ret = self.ct_conv(&ret, erase);
        // ref 返回值：C 层为指针返回类型（T* 或 const T*）
        if self.f.is_ref_return {
            ret = format!("{}*", ret);
        }
        let mut ps: Vec<String> = Vec::new();
        if self.owner.is_some() && !self.f.is_static {
            ps.push("void* self_".to_string());
        }
        for (name, ty, borrow) in self.f.params.clone() {
            let is_ref = borrow.is_some();
            let ct_str = if is_ref {
                let base = self.ct_conv(&ty, erase);
                match borrow.as_deref() {
                    Some("const") => format!("const {}*", base),
                    _ => format!("{}*", base),
                }
            } else {
                self.ct_conv(&ty, erase)
            };
            ps.push(format!("{} {}", ct_str, self.pv(&name)));
        }
        // 可变参数：固定参数后追加 C 的 `...`
        if self.f.varargs {
            ps.push("...".to_string());
        }
        if ps.is_empty() {
            ps.push("void".to_string());
        }
        // P0-9：@interrupt 中断服务程序——freestanding 模式下放 .text.isr 节区，
        // 并去掉 static（中断向量表按外部符号引用）
        let is_isr = self.cg.freestanding
            && self
                .cg
                .s
                .interrupt_funcs
                .iter()
                .any(|&i| self.cg.s.funcs[i].name == self.f.name);
        // A3 函数属性前缀；@weak/@interrupt 同理需外部链接（弱符号要被覆盖）
        let attr = crate::backend::fn_attr_prefix(self.f.fn_attrs.as_ref());
        let needs_external = self
            .f
            .fn_attrs
            .as_ref()
            .map_or(false, |a| a.weak || a.alias.is_some());
        let static_kw = if self.f.is_export || self.cg.compile_stdlib_mod.is_some() || is_isr || needs_external { "" } else { "static" };
        let sig = if static_kw.is_empty() {
            format!("{}{} {}({}) {{", attr, ret, self.cname, ps.join(", "))
        } else {
            format!("static {}{} {}({}) {{", attr, ret, self.cname, ps.join(", "))
        };
        if is_isr {
            return format!("__attribute__((section(\".text.isr\"))) {}", sig);
        }
        sig
    }

    pub fn pv(&self, name: &str) -> String {
        self.cg.pv(name)
    }

    pub fn lv(&self, name: &str) -> String {
        self.cg.lv(name)
    }

    pub fn body(&mut self, _want_ret: bool) -> String {
        self.lines = vec![self.signature()];
        self.ind = 1;
        // 若函数中有 defer(ok|fail)、throw 或 try/catch，需在入口声明 ax_scope_ok 标志
        if self.f.body.map_or(false, |b| Self::needs_ax_scope_ok(b)) {
            self.emit("bool ax_scope_ok = true;".to_string());
        }
        // P2-2 栈溢出检测：--stack-check 时每个用户函数 prologue 插桩。
        // 探针为 volatile 局部变量（取其地址近似当前栈位置，volatile 防 -O2 消除）；
        // main/线程首个插桩函数在 C 层懒初始化栈基准，其余函数超限即 trap。
        if self.cg.stack_check {
            let probe = self.tmpn();
            self.emit(format!(
                "volatile char ax_sp_probe_{} = 0; (void)ax_sp_probe_{};",
                probe, probe
            ));
            let limit = self.cg.stack_limit;
            self.emit(format!(
                "ax_stack_check_point((volatile void*)&ax_sp_probe_{}, {});",
                probe, limit
            ));
        }
        if self.owner.is_some() && !self.f.is_static {
            // interface 默认方法没有 this（semantics：签名落到 funcs，body 不引用字段），
            // 只有 class 才做 self_ → 具体类型指针的收窄
            let od = &self.s().typedefs[self.owner.unwrap() as usize];
            if self.f.is_extension {
                // 扩展方法：所有目标类型均从 void* self_ 收窄出 self，
                // 使方法体内的 `this` 能正确解析为目标类型实例
                match od.kind {
                    "class" => {
                        let cn = self.cg.class_name(od);
                        self.emit(format!(
                            "{0}* self = ({0}*)self_; (void)self;",
                            cn
                        ));
                    }
                    "struct" => {
                        let cn = self.cg.class_name(od);
                        self.emit(format!(
                            "{0} self = *({0}*)self_; (void)self;",
                            cn
                        ));
                    }
                    "interface" => {
                        let iface_name = format!("Iface_{}", self.cg.iface_base_name(od, &[]));
                        self.emit(format!(
                            "{0} self = *({0}*)self_; (void)self;",
                            iface_name
                        ));
                    }
                    "enum" => {
                        self.emit("uint32_t self = *(uint32_t*)self_; (void)self;".to_string());
                    }
                    _ => self.emit("(void)self_;".to_string()),
                }
            } else if od.kind == "class" {
                let cn = self.cg.class_name(od);
                self.emit(format!(
                    "{0}* self = ({0}*)self_; (void)self;",
                    cn
                ));
            } else {
                self.emit("(void)self_;".to_string());
            }
        }
        // Phase 3：Str 形参初值指针守卫。形参初始缓冲归调用方所有（登记表按
        // 指针判属，形参槽位直接 free 会误伤调用方变量），因此：
        //   退出守卫——槽位指针 ≠ 初值（重赋值后的独占缓冲）才释放；
        //   重赋值处同样守卫释放旧值 + 视图源深拷贝（否则块出口 defer 释放
        //   局部缓冲后形参视图悬垂——std.math bigAddAbs 交换 a/b 暴露）。
        // 擦除泛型成员方法的引用型形参 C 层是 void*，不参与。
        self.pending_param_guards.clear();
        let erase_owner = self
            .owner
            .map_or(false, |o| self.cg.is_erased_class(o));
        if !erase_owner {
            for (name, ty, borrow) in self.f.params.clone() {
                if borrow.is_some() || !matches!(&*ty, TyS::Str) {
                    continue;
                }
                let pn = self.pv(&name);
                let init = format!("ax_pinit_{}", self.param_init.len() + 1);
                self.emit(format!("const uint8_t* {} = ax_str_data({});", init, pn));
                self.param_init.insert(pn.clone(), init.clone());
                self.pending_param_guards
                    .push(DeferAction::ParamGuard { name: pn, init });
            }
        }
        let body = self.f.body;
        let ret_ty = &self.f.ret;
        let is_void = matches!(&**ret_ty, TyS::Void);
        let ends_with_return = body
            .and_then(|b| b.stmts.last())
            .map(|sp| matches!(&sp.k, Stmt::Return { .. }))
            .unwrap_or(false);
        // 非 main、非 void 函数若以可产出值的表达式语句结尾且无显式 return，
        // 则末尾表达式的值即为函数返回值（与 sema 的 block_value_type / block_returns
        // 隐式返回语义一致）。可产出值的语句包括：表达式语句（Simple）、
        // if 表达式、match 表达式、unsafe 块。
        let last_is_value_stmt = body
            .and_then(|b| b.stmts.last())
            .map(|sp| {
                matches!(&sp.k,
                    Stmt::Simple { op: None, incdec: None, .. }
                        | Stmt::If(_)
                        | Stmt::Match(_)
                        | Stmt::Unsafe { .. }
                )
            })
            .unwrap_or(false);

        // ---------- 尾递归检测 ----------
        // 若函数体内存在对自身的直接尾递归调用，以 `while (1) { ... }` 包装函数体，
        // 并在 return_stmt 中将尾递归返回改写为参数重绑 + continue。
        self.has_tail_recursion = body.map_or(false, |b| self.detect_tail_recursion(b));
        if self.has_tail_recursion {
            self.emit("while (1) {".to_string());
            self.ind += 1;
        }

        // P6-P2-T2：panic 恢复点。@inline 函数不设 setjmp（GCC 无法内联含 setjmp 的函数；
        // panic 由调用方的 setjmp 捕获）。P1 叶子函数优化：不含任何函数调用的
        // 纯叶子函数同样不设 setjmp，panic 由最近的祖先恢复点通过 longjmp 捕获。
        let has_inline = self.f.fn_attrs.as_ref().map_or(false, |a| a.inline);
        let is_leaf = !has_inline && self.is_leaf_function();
        let no_setjmp = has_inline || is_leaf;
        self.no_setjmp = no_setjmp;

        if no_setjmp {
            // 无 setjmp 路径：直接生成函数体，panic 由调用方恢复点捕获。
            if !self.is_main && !is_void && !ends_with_return && last_is_value_stmt {
                let tv = self.tmpn();
                let tyc = self.cg.ct(ret_ty);
                self.emit(format!("{} {};", tyc, tv));
                self.block(body, Some(ret_ty), Some(&tv));
                self.emit(format!("return {};", tv));
            } else {
                self.block(body, None, None);
                // 只有 main 允许末尾省略 `return`（文稿 9.4）——等价 `return 0`。
                if self.is_main && self.f.ret == t_int() {
                    if !ends_with_return {
                        self.emit("return 0;".to_string());
                    }
                }
            }
        } else {
            // 有 setjmp 路径：每个入口设置恢复点。
            let jmp_id = self.tmpn();
            let jmp_var = format!("ax_panic_jmp_{}", jmp_id);
            let defer_label = format!("L_defer_{}", jmp_id);
            self.emit(format!("jmp_buf {};", jmp_var));
            self.emit(format!("if (setjmp({}) == 0) {{", jmp_var));
            self.ind += 1;
            self.emit(format!("ax_panic_push(&{});", jmp_var));
            self.panic_defer_label = Some(defer_label.clone());

            if !self.is_main && !is_void && !ends_with_return && last_is_value_stmt {
                let tv = self.tmpn();
                let tyc = self.cg.ct(ret_ty);
                self.emit(format!("{} {};", tyc, tv));
                self.block(body, Some(ret_ty), Some(&tv));
                // 正常返回位于 `if (setjmp==0)` 块内，必须先弹出 panic 栈帧，否则每函数泄漏一帧。
                self.emit("ax_panic_pop();".to_string());
                self.emit(format!("return {};", tv));
            } else {
                self.block(body, None, None);
                // 只有 main 允许末尾省略 `return`（文稿 9.4）——等价 `return 0`。
                if self.is_main && self.f.ret == t_int() {
                    if !ends_with_return {
                        self.emit("ax_panic_pop();".to_string());
                        self.emit("return 0;".to_string());
                    }
                }
            }

            // 正常路径或 panic 路径（经 goto 到达）都会执行到这里：
            // 先弹出当前 jmp_buf，再检查是否有未被 recover 消费的 panic 需要传播。
            self.emit("ax_panic_pop();".to_string());
            self.emit("if (ax_panic_active) {".to_string());
            self.ind += 1;
            self.emit("ax_panic_rethrow();".to_string());
            self.ind -= 1;
            self.emit("}".to_string());

            self.ind -= 1;
            self.emit("} else {".to_string());
            self.ind += 1;
            self.emit(format!("goto {};", defer_label));
            self.ind -= 1;
            self.emit("}".to_string());

            if self.has_tail_recursion {
                self.ind -= 1;
                self.emit("}".to_string());
            }
        }

        self.raw("}");
        self.lines.join("\n")
    }

    pub fn ctor_body(&mut self, d: &crate::sema::TypeDef, _nm: &str, body: Option<&'a ast::Block>) -> String {
        self.lines = vec![self.signature()];
        self.ind = 1;
        // P2-2 栈溢出检测：构造函数与普通函数同一套插桩
        if self.cg.stack_check {
            let probe = self.tmpn();
            self.emit(format!(
                "volatile char ax_sp_probe_{} = 0; (void)ax_sp_probe_{};",
                probe, probe
            ));
            let limit = self.cg.stack_limit;
            self.emit(format!(
                "ax_stack_check_point((volatile void*)&ax_sp_probe_{}, {});",
                probe, limit
            ));
        }
        let cn = self.cg.class_name(d);
        self.emit(format!("{0}* self = ({0}*)self_; (void)self;", cn));
        // C++ 风格初始化列表 `: Base(args)`：在构造函数体执行前，先调用直接父类构造函数。
        // 生成 `ParentClass__init_ctorName((void*)self, args...);`。
        // 先把 ctor_init 引用拷贝到局部（仅拷贝引用），结束对 self.f 的不可变借用，
        // 以便后续调用 &mut self 的 self.gen。
        let ctor_init = self.f.ctor_init;
        if let Some((_base, args)) = ctor_init {
            if let Some(pd) = d.parent {
                let ptd = &self.cg.s.typedefs[pd as usize];
                let ctor_name = ptd
                    .ctors
                    .keys()
                    .next()
                    .cloned()
                    .unwrap_or_else(|| ptd.name.clone());
                let parent_cname = self.cg.class_name(ptd);
                // ptd 对 self.cg.s 的不可变借用在此结束，随后 self.gen 需要可变借用 self
                let mut parts = vec!["(void*)self".to_string()];
                for arg in args {
                    parts.push(self.gen(&arg.k.expr, None, false, false));
                }
                self.emit(format!(
                    "{}__init_{}({});",
                    parent_cname,
                    ctor_name,
                    parts.join(", ")
                ));
            }
        }
        if let Some(b) = body {
            self.block(Some(b), None, None);
        } else {
            self.block(None, None, None);
        }
        self.raw("}");
        self.lines.join("\n")
    }

    // ---------- 语句 ----------

    pub fn block(
        &mut self,
        b: Option<&'a ast::Block>,
        want_value: Option<&Ty>,
        out_var: Option<&str>,
    ) {
        self.emit("{".to_string());
        self.ind += 1;
        self.defers.push(Vec::new());
        // body() 预置的 Str 形参守卫挂到函数最外层帧（仅首个 block 接收）
        if !self.pending_param_guards.is_empty() {
            let guards = std::mem::take(&mut self.pending_param_guards);
            self.defers.last_mut().unwrap().extend(guards);
        }
        let stmts: &[std::boxed::Box<ast::N<Stmt>>] = match b {
            Some(bb) => &bb.stmts,
            None => &[],
        };
        let n = stmts.len();
        for (i, sp) in stmts.iter().enumerate() {
            let last = i == n - 1;
            if last && want_value.is_some() && out_var.is_some() {
                let is_plain_simple = matches!(
                    &sp.k,
                    Stmt::Simple {
                        op: None,
                        incdec: None,
                        ..
                    }
                );
                if is_plain_simple {
                    let lhs = match &sp.k {
                        Stmt::Simple { lhs, .. } => lhs,
                        _ => unreachable!(),
                    };
                    let v = self.gen(lhs, want_value, false, false);
                    // 值块出口：string/数组结果若是活变量的视图，深拷贝进 out_var——
                    // 块退出会 drop 局部变量，浅拷贝会让 out_var 悬垂
                    let out_dup = want_value
                        .filter(|t| {
                            matches!(&***t, TyS::Str)
                                || (matches!(&***t, TyS::Array(..))
                                    && FnGen::array_drop_safe(t))
                        })
                        .and_then(|t| self.container_elem_dup(t, lhs, &v));
                    match out_dup {
                        Some(dup) => self.emit(format!("{} = {};", out_var.unwrap(), dup)),
                        None => self.emit(format!("{} = {};", out_var.unwrap(), v)),
                    }
                    continue;
                }
                if matches!(&sp.k, Stmt::If(_) | Stmt::Match(_) | Stmt::Unsafe { .. }) {
                    self.gen_value_stmt(sp, want_value.unwrap(), out_var.unwrap());
                    continue;
                }
            }
            self.stmt(sp);
        }
        let frame: Vec<DeferAction<'a>> = self.defers.pop().unwrap_or_default();
        // P6-P2-T2：若本层为函数体级 block 且设置了 panic 恢复标签，
        // 在 defer 前插入标签，以便 panic 路径的 else 分支 goto 过来执行 defer。
        if let Some(label) = self.panic_defer_label.take() {
            self.emit(format!("{}:;", label));
        }
        for act in frame.iter().rev() {
            self.emit_defer_action(act);
        }
        self.ind -= 1;
        self.emit("}".to_string());
    }

    fn gen_value_stmt(&mut self, s: &'a ast::N<Stmt>, want: &Ty, out_var: &str) {
        match &s.k {
            Stmt::If(n) => self.if_stmt(n, s.id, Some(want), Some(out_var)),
            Stmt::Match(n) => self.match_stmt(n, s.id, Some(want), Some(out_var)),
            Stmt::Unsafe { body } => {
                self.block(Some(body), Some(want), Some(out_var));
            }
            _ => unreachable!(),
        }
    }

    pub fn stmt(&mut self, s: &'a ast::N<Stmt>) {
        match &s.k {
            Stmt::Block(_) => {
                let b = match &s.k {
                    Stmt::Block(b) => b,
                    _ => unreachable!(),
                };
                self.block(Some(b), None, None);
            }
            Stmt::VarDecl { .. } => self.var_decl(s),
            Stmt::VarTuple { .. } => self.var_tuple(s),
            Stmt::Simple { .. } => self.simple(s),
            Stmt::TupleAssign { .. } => self.tuple_assign(s),
            Stmt::If(_) => self.if_stmt_stmt(s),
            Stmt::Match(_) => self.match_stmt_stmt(s),
            Stmt::Switch(_) => self.switch_stmt_stmt(s),
            Stmt::For { .. } => self.for_stmt(s),
            Stmt::While { .. } => self.while_stmt(s),
            Stmt::Go { call } => self.go_stmt(s, call),
            Stmt::ChanOp { op, lhs, rhs } => self.chanop_stmt(s, op, lhs, rhs),
            Stmt::Select { cases, default } => self.select_stmt(s, cases, default),
            Stmt::Unsafe { .. } => self.unsafe_stmt(s),
            Stmt::Return { .. } => self.return_stmt(s),
            Stmt::Throw { .. } => self.throw_stmt(s),
            Stmt::TryCatch(_) => self.try_catch_stmt(s),
            Stmt::Defer { scope, call } => {
                self.defers.last_mut().unwrap().push(DeferAction::Call {
                    call,
                    scope: scope.clone(),
                });
            }
            Stmt::Break { .. } => self.break_stmt(s, true),
            Stmt::Continue { .. } => self.break_stmt(s, false),
            Stmt::Const { .. } => self.var_decl(s),
            // B2 编译期断言：sema 已求值校验，C 层不发射任何代码
            Stmt::StaticAssert { .. } => {}
            // D 语言风格 `static if` 编译期条件编译（语句级）：
            // sema 已评估条件并只检查选中分支，这里只需生成选中分支的 C 代码，
            // 未选分支完全不发射。
            Stmt::StaticIf { cond, then_stmts, else_stmts } => {
                let take_true = self.s().eval_const(cond).map_or(false, |v| matches!(v, crate::sema::ConstVal::Bool(true)));
                let selected = if take_true { then_stmts } else { else_stmts };
                for sp in selected {
                    self.stmt(sp);
                }
            }
            // C# 风格 `lock(m) { body }`：生成
            //   ax_std_mutex_lock(&m);
            //   { ... body ... }
            //   ax_std_mutex_unlock(&m);   // 由 defer 保证在块退出时执行
            Stmt::Lock { expr, body } => {
                let expr_val = self.gen(expr, None, false, false);
                self.emit(format!("ax_std_mutex_lock(&{});", expr_val));
                self.emit("{".to_string());
                self.ind += 1;
                self.defers.push(Vec::new());
                for sp in &body.stmts {
                    self.stmt(sp);
                }
                self.emit(format!("ax_std_mutex_unlock(&{});", expr_val));
                let frame = self.defers.pop().unwrap_or_default();
                for act in frame.iter().rev() {
                    self.emit_defer_action(act);
                }
                self.ind -= 1;
                self.emit("}".to_string());
            }
            // B4 Phase 3：@arena(ar) { ... } 块。将 current_arena 设为 arena 变量的 C 名，
            // 代码生成块体（块内 map/slice 字面量将走 arena 分配路径），随后恢复。
            // 块退出时自动 ax_arena_free，实现一次性回收，无需 hand-write free。
            Stmt::Arena { arena_var, body } => {
                let prev = self.current_arena.clone();
                let arena_cname = self.lv(arena_var);
                self.current_arena = Some(arena_cname.clone());
                // 手动生成 C 块，确保 ax_arena_free 在块退出时执行
                self.emit("{".to_string());
                self.ind += 1;
                self.defers.push(Vec::new());
                for sp in &body.stmts {
                    self.stmt(sp);
                }
                // 离开 arena 块时一次性释放 arena 内全部对象
                self.emit(format!("ax_arena_free({});", arena_cname));
                // 置 NULL，避免外层块 defer DropHelper 对已释放 arena 的 double free
                self.emit(format!("{} = NULL;", arena_cname));
                let frame = self.defers.pop().unwrap_or_default();
                for act in frame.iter().rev() {
                    self.emit_defer_action(act);
                }
                self.ind -= 1;
                self.emit("}".to_string());
                self.current_arena = prev;
            }
            // `with expr as name { body }`：Python 风格上下文管理器。
            // 生成：t_ctx = expr; name = t_ctx.enter(); { body } t_ctx.exit();
            // 对象方法经 vtable 调用：((ClassName_VT*)t_ctx->vt)->method((void*)t_ctx)
            Stmt::With { expr, name, body } => {
                let t_ctx = self.tmpn();
                let lv_name = self.lv(name);
                let ctx_val = self.gen(expr, None, false, false);
                let ctx_ty = self.ty_or_int(expr.id);
                let ctx_ct = self.cg.ct(&ctx_ty);
                // 声明上下文对象临时变量（对象在 C 层是指针）
                self.emit(format!("{} {} = {};", ctx_ct, t_ctx, ctx_val));
                // 查找 name 变量的类型（enter() 的返回类型，由 sema 已声明）
                // codegen 阶段作用域可能已退栈，优先从 slot 读取
                let name_ty = self
                    .slot(s.id)
                    .and_then(|sl| sl.varinfo.clone())
                    .map(|v| v.borrow().ty.clone())
                    .or_else(|| {
                        self.cg
                            .s
                            .lookup_var(name)
                            .map(|v| v.borrow().ty.clone())
                    })
                    .unwrap_or_else(|| t_void());
                let name_ct = self.cg.ct(&name_ty);
                // 生成 enter() 虚表调用
                if let Some(enter_call) = self.vtable_call(&ctx_ty, &t_ctx, "enter", &[]) {
                    self.emit(format!("{} {} = {};", name_ct, lv_name, enter_call));
                } else {
                    self.emit(format!("{} {} = 0;", name_ct, lv_name));
                }
                // 进入新作用域，生成 body
                self.emit("{".to_string());
                self.ind += 1;
                self.defers.push(Vec::new());
                for sp in &body.stmts {
                    self.stmt(sp);
                }
                // 离开 with 块时调用 exit() 清理
                if let Some(exit_call) = self.vtable_call(&ctx_ty, &t_ctx, "exit", &[]) {
                    self.emit(exit_call + ";");
                }
                let frame = self.defers.pop().unwrap_or_default();
                for act in frame.iter().rev() {
                    self.emit_defer_action(act);
                }
                self.ind -= 1;
                self.emit("}".to_string());
            }
        }
        // 语句级统一 flush：实参被 move 的源变量在调用之后置空，
        // 避免其 scope-exit DropHelper 与新所有者重复释放同一堆块。
        self.flush_move_zeros();
    }

    /// 生成 class 类型对象的 vtable 方法调用：`((ClassName_VT*)ptr->vt)->method((void*)ptr, args...)`
    /// 仅对 `TyS::Named(DefId::Id(d), _)` 的 class 类型有效；其返回 None。
    fn vtable_call(&self, ty: &Ty, ptr: &str, method: &str, extra_args: &[&str]) -> Option<String> {
        match &**ty {
            TyS::Named(crate::types::DefId::Id(d), _) => {
                let td = &self.cg.s.typedefs[*d as usize];
                let class_name = self.cg.class_name(td);
                let vt_ty = format!("{}_VT", class_name);
                let mut args = vec![format!("(void*){}", ptr)];
                args.extend(extra_args.iter().map(|s| s.to_string()));
                Some(format!(
                    "(({}*){}->vt)->{}({})",
                    vt_ty, ptr, method, args.join(", ")
                ))
            }
            _ => None,
        }
    }

    fn var_decl(&mut self, s: &'a ast::N<Stmt>) {
        // 局部 `const` 与 `var` 同一条生成路径
        let (names, inits, attrs, is_const): (Vec<&String>, Vec<Option<&'a ast::EPtr>>, &Vec<Attr>, bool) = match &s.k {
            Stmt::VarDecl { names, inits, attrs, .. } => {
                let name_refs: Vec<&String> = names.iter().collect();
                let init_refs: Vec<Option<&'a ast::EPtr>> = inits.iter().map(|i| Some(i)).collect();
                (name_refs, init_refs, attrs, false)
            }
            Stmt::Const { name, init, .. } => {
                (vec![name], vec![Some(init)], &Vec::new(), true)
            }
            _ => unreachable!(),
        };
        if names.is_empty() {
            return;
        }
        // 逐个处理每个 (name, init) 对
        for (i, name) in names.iter().enumerate() {
            let init = inits.get(i).cloned().unwrap_or(None);
            // 类型来源优先级：语句槽逐变量 varinfos（多变量声明精确）>
            // 语句槽 varinfo（单变量声明精确）> 符号表查找（fallback）>
            // 从初值推断（last resort）
            let varinfo = self.slot(s.id).and_then(|sl| {
                sl.varinfos.get(i).cloned().or_else(|| sl.varinfo.clone())
            });
            let ty: Ty = match varinfo {
                Some(v) => v.borrow().ty.clone(),
                None => match self.cg.s.lookup_var(name) {
                    Some(v) => v.borrow().ty.clone(),
                    None => match init {
                        Some(i) => self.ty_or_int(i.id),
                        None => t_int(),
                    },
                },
            };
            // A4 局部变量 @volatile：从语句属性读取，volatile 是 C11 关键字无需宏守卫。
            let (vol, tl) = match &s.k {
                Stmt::VarDecl { attrs, .. } => (
                    crate::backend::var_volatile_qual(attrs),
                    crate::backend::var_thread_local_prefix(attrs),
                ),
                _ => ("", ""),
            };
            let lv = self.lv(name);
            let ct = self.cg.ct(&ty);
            if !tl.is_empty() {
                // A5 局部 threadLocal：C11 块作用域 `_Thread_local` 必须带 static，
                // 且静态存储期初始化器须为常量表达式。sema 已校验初值必须常量，
                // 这里用 folding 后的常量发成 C 字面量（INT64_C(0) 等），
                // 语义=每线程首次执行到声明时初始化一次、各线程独立副本。
                let const_init = init
                    .as_ref()
                    .and_then(|i| self.slot(i.id))
                    .and_then(|sl| sl.folded.clone())
                    .map(|v| self.cg.const_c(&v, &ty))
                    .unwrap_or_else(|| self.gen_to(init.as_ref().unwrap(), &ty));
                self.emit(format!("static {}{}{} {} = {};", tl, vol, ct, lv, const_init));
            } else {
                // 方案 B：无初值局部变量，C11 零初始化 = {0}，并按类型注册自动释放
                // （string/array/map/result/autodrop/object/class/interface/句柄等）。
                // 无初值变量天然不持有外部缓冲，无需 init_is_param_view 豁免检查。
                if init.is_none() {
                    self.emit(format!("{}{} {} = {{0}};", vol, ct, lv));
                    if tl.is_empty() && self.current_arena.is_none() {
                        let is_class_iface = match &*ty {
                            TyS::Named(DefId::Id(id), _) => self
                                .cg
                                .s
                                .typedefs
                                .get(*id as usize)
                                .map_or(false, |d| d.kind == "class" || d.kind == "interface"),
                            _ => false,
                        };
                        let is_builtin_handle =
                            matches!(&*ty, TyS::Named(DefId::Name("Handle"), _));
                        let need_drop = matches!(&*ty, TyS::Object | TyS::Error | TyS::Slice(_))
                            || is_class_iface
                            || is_builtin_handle;
                        match &*ty {
                            TyS::Str => {
                                self.defers
                                    .last_mut()
                                    .unwrap()
                                    .push(DeferAction::StrFree(lv.clone()));
                            }
                            TyS::Nullable(_) => {
                                if let Some(h) = self.cg.drop_helper(&ty) {
                                    self.defers
                                        .last_mut()
                                        .unwrap()
                                        .push(DeferAction::DropHelper(h, lv.clone()));
                                }
                            }
                            TyS::Array(..) if Self::array_drop_safe(&ty) => {
                                if let Some(h) = self.cg.drop_helper(&ty) {
                                    self.defers
                                        .last_mut()
                                        .unwrap()
                                        .push(DeferAction::DropHelper(h, lv.clone()));
                                }
                            }
                            TyS::Map(kt, vt) => {
                                if let Some(h) = self.cg.drop_helper(&ty) {
                                    self.defers
                                        .last_mut()
                                        .unwrap()
                                        .push(DeferAction::DropHelper(h, lv.clone()));
                                }
                                // 零初始化的 map entries 为 NULL，首次写入前须调用
                                // ax_map_init 分配 entries/idx，否则 m["k"]=v 会读写空指针。
                                let khash = match &**kt {
                                    TyS::Str => 1u32,
                                    TyS::Bool => 2,
                                    TyS::Decimal => 3,
                                    TyS::Enum(_) => 4,
                                    TyS::Object => 5,
                                    TyS::Named(did, _) => {
                                        let is_class = self
                                            .cg
                                            .def_of(did)
                                            .map_or(false, |d| d.kind == "class");
                                        if is_class {
                                            5
                                        } else {
                                            0
                                        }
                                    }
                                    _ => 0,
                                };
                                let ktc = self.cg.ct(&kt);
                                let vtc = self.cg.ct(&vt);
                                self.emit(format!(
                                    "ax_map_init(&{}, {}, (int64_t)sizeof({}), (int64_t)sizeof({}));",
                                    lv, khash, ktc, vtc
                                ));
                            }
                            TyS::Result(..) => {
                                if let Some(h) = self.cg.drop_helper(&ty) {
                                    self.defers
                                        .last_mut()
                                        .unwrap()
                                        .push(DeferAction::DropHelper(h, lv.clone()));
                                }
                            }
                            TyS::Autodrop(_) => {
                                if let Some(h) = self.cg.drop_helper(&ty) {
                                    self.defers
                                        .last_mut()
                                        .unwrap()
                                        .push(DeferAction::DropHelper(h, lv.clone()));
                                }
                            }
                            _ if need_drop => {
                                if let Some(h) = self.cg.drop_helper(&ty) {
                                    self.defers
                                        .last_mut()
                                        .unwrap()
                                        .push(DeferAction::DropHelper(h, lv.clone()));
                                }
                            }
                            _ => {}
                        }
                    }
                    continue;
                }

                let expr = self.gen_to(init.as_ref().unwrap(), &ty);
                // copy 语义落实：string/数组声明初值为活变量的视图（路径/索引/字段）时
                // 深拷贝，目标独占缓冲——作用域 drop 互不影响。字面量（AX_S 静态
                // 存储，free 空操作）与调用/拼接产生的堆临时（所有权随值转移）直取。
                let expr = if !self.is_move(init.as_ref().unwrap().id)
                    && Self::str_view_src(init.as_ref().unwrap())
                {
                    match &*ty {
                        TyS::Str => format!("ax_str_dup({})", expr),
                        TyS::Array(..) if Self::array_drop_safe(&ty) => {
                            match self.cg.dup_helper(&ty) {
                                Some(h) => format!("{}(&({}))", h, expr),
                                None => expr,
                            }
                        }
                        _ => expr,
                    }
                } else {
                    expr
                };
                self.emit(format!("{}{} {} = {};", vol, ct, lv, expr));
                // 若初值是编译器生成的临时变量（tN，如 hoist 为 ax_box_new 等创建的），
                // 声明后将其置 NULL，避免块退出时临时量的 DropHelper 与目标变量的
                // DropHelper 双重释放同一堆块（switch_type.ax 的 object 变量双释放根因）。
                // 注意：检查 gen_to() 的返回值 expr（C 表达式字符串），而非 AST 初值，
                // 因为 tN 临时量由代码生成阶段引入，AST 中可能是 StrLit/IntLit 等。
                // 仅当 expr != lv 时才置零：expr == lv 说明 tN 是本次声明的目标本身（如
                // `t8 = ax_str_of_int(...)`），此时不可置零，否则会清零刚生成的值。
                // 仅对 C 层指针类型（ct 以 '*' 结尾，如 ax_box*、ax_file*）生成 "tN = NULL;"，
                // 避免对 ax_str/ax_map/ax_arr 等结构体类型发出非法的 "tN = NULL;"。
                if expr.starts_with('t') && expr.len() > 1 && expr[1..].chars().all(|c| c.is_ascii_digit()) && expr != lv && ct.ends_with('*') {
                    self.emit(format!("{} = NULL;", expr));
                }
                // 字段读取赋值给新变量：若目标可释放且初值是字段访问，零化源字段
                // 转移所有权，避免目标变量与原字段双重释放同一堆块
                //（generic_mono_test.ax Node<int>? t = n1.next → v_t 与 v_n1->f_next 共享指针）。
                if let Some(i) = init {
                    if matches!(&i.k, Expr::FieldAccess { .. }) {
                        let i_ty = self.ty_or_int(i.id);
                        let is_ref_inner = match &*i_ty {
                            TyS::Nullable(inner) => matches!(&**inner, TyS::Named(DefId::Id(_), _) | TyS::Object),
                            TyS::Named(DefId::Id(_), _) | TyS::Object => true,
                            _ => false,
                        };
                        if is_ref_inner {
                            let ct_inner = self.cg.ct(&i_ty);
                            self.emit(format!("{} = ({}){{0}};", expr, ct_inner));
                        }
                    }
                }
                // 别名空指针化：若本次 var_decl 的初值是调用，call() 期间 hoisted
                // 的引用类型实参临时量可能与 lv 别名（函数返回了某个实参）。
                // 空指针化别名的临时量，避免其 defer 与 lv 自身的 DropHelper
                // 重复释放同一堆块（double free）。
                if !self.hoisted_call_args.is_empty() {
                    let temps: Vec<String> = self.hoisted_call_args.clone();
                    self.hoisted_call_args.clear();
                    for temp in temps {
                        self.emit(format!("if ({} == {}) {{ {} = NULL; }}", temp, lv, temp));
                    }
                }
            }
            // Arena 生命周期由用户通过 arena_create()/arena_free() 显式管理，
            // 不自动 drop（否则与显式 arena_free 双重释放；且 arena_alloc 返回的
            // 内存指针也被类型为 Arena，不应单独 free）。
            // 内存泄漏治理：局部 string（Phase 1）/数组（Phase 2）离开作用域自动释放。
            // 走 defer 清理栈：块正常出口、break/continue（emit_defers）都会触发；
            // return 后的 drop 是死代码不执行（所有权随返回值转移）。
            // moved 变量已被 emit_zero 置零，free 退化为空操作。
            // threadLocal（static 存储，跨调用存活）不参与作用域释放。
            //
            // 若初值是参数路径（非 move），本地变量仅为对调用方数据的别名，
            // 不拥有底层缓冲，不得 drop（否则会与调用方的 drop 双重释放）。
            // 形参不经过 var_decl，但从形参初值的局部副本会走这里，需豁免。
            let init_is_param_view = init.map_or(false, |i| {
                matches!(
                    self.res_of(i.id),
                    Some(crate::sema::Res::Local(v)) if v.borrow().is_param
                )
            });
            // B4 Phase 3：@arena(ar) {} 块内，arena 统一拥有所有容器/字符串内存，
            // 由 arena_free() 一次性回收。此处不再注册任何 DropHelper/StrFree，
            // 避免 ax_drop_N / ax_map_free 对 arena 内存的二次释放（double free）。
            if tl.is_empty() && self.current_arena.is_none() {
                match &*ty {
                    TyS::Str => {
                        if !init_is_param_view {
                            self.defers
                                .last_mut()
                                .unwrap()
                                .push(DeferAction::StrFree(lv.clone()));
                        }
                    }
                    TyS::Nullable(_) => {
                        if !init_is_param_view {
                            if let Some(h) = self.cg.drop_helper(&ty) {
                                self.defers
                                    .last_mut()
                                    .unwrap()
                                    .push(DeferAction::DropHelper(h, lv.clone()));
                            }
                        }
                    }
                    TyS::Array(..) if Self::array_drop_safe(&ty) => {
                        if !init_is_param_view {
                            if let Some(h) = self.cg.drop_helper(&ty) {
                                self.defers
                                    .last_mut()
                                    .unwrap()
                                    .push(DeferAction::DropHelper(h, lv.clone()));
                            }
                        }
                    }
                    // Phase 3：局部 map 离开作用域整体释放（键/值副本 + entries/idx）。
                    // 形参不经过 var_decl，天然豁免——形参 map 归调用方所有；
                    // move 进来的源变量已被 emit_zero 置零，drop 容空安全。
                    TyS::Map(..) => {
                        if let Some(h) = self.cg.drop_helper(&ty) {
                            self.defers
                                .last_mut()
                                .unwrap()
                                .push(DeferAction::DropHelper(h, lv.clone()));
                        }
                    }
                    // Stage 3：局部 result<T> 离开作用域整体释放。tag==AX_OK 时释放
                    // 内层值（若内层可释放）；tag==AX_FAIL 时释放错误消息字符串。
                    // Void/Never 内层的 Result 被 typedef 为 void，drop_helper 返回 None，安全无操作。
                    TyS::Result(..) => {
                        if let Some(h) = self.cg.drop_helper(&ty) {
                            self.defers
                                .last_mut()
                                .unwrap()
                                .push(DeferAction::DropHelper(h, lv.clone()));
                        }
                    }
                    // `autodrop T*`：离开作用域自动 ax_free 所持堆指针，置 NULL，重复 drop 空操作。
                    // autodrop 是显式标记的指针修饰符，只有用户主动标记的才会自动释放。
                    TyS::Autodrop(_) => {
                        if !init_is_param_view {
                            if let Some(h) = self.cg.drop_helper(&ty) {
                                self.defers
                                    .last_mut()
                                    .unwrap()
                                    .push(DeferAction::DropHelper(h, lv.clone()));
                            }
                        }
                    }
                    // 其余可释放类型：为 Object、Error、Slice 及 class/interface 实例、
                    // 以及 Handle/queue/thread/File 等内建句柄挂 drop（Phase 3 内存治理）。
                    // Str/Array/Map/Result 已在上方单独处理；math_big 等大整数/基本类型不在此处 drop，
                    // 避免其释放开销过大导致追踪模式超时。
                    _ => {
                        let is_class_iface = match &*ty {
                            TyS::Named(DefId::Id(id), _) => self
                                .cg
                                .s
                                .typedefs
                                .get(*id as usize)
                                .map_or(false, |d| d.kind == "class" || d.kind == "interface"),
                            _ => false,
                        };
                        let is_builtin_handle = matches!(&*ty, TyS::Named(DefId::Name("Handle"), _));
                        if matches!(&*ty, TyS::Object | TyS::Error | TyS::Slice(_))
                            || is_class_iface
                            || is_builtin_handle
                        {
                            if let Some(h) = self.cg.drop_helper(&ty) {
                                // Object 装箱去双重释放：gen() 第 313-321 行在 want=Object 时
                                // 会为装箱结果（如 `object obj = 42` 的 ax_box_new 临时量 t5）
                                // 创建局部变量并登记 DropHelper。var_decl 再生成 `v_obj = t5`
                                // 浅拷贝，若再为 v_obj 登记 drop，块退出时两个 ax_drop_2 会
                                // 双重释放同一 ax_box（c_field_test.ax RC=-1073740940 根因）。
                                // 判据：初值表达式类型若已是 Object，gen 不会额外装箱，
                                // 需由 var_decl 登记；否则 gen 已登记，此处跳过。
                                let init_is_object = init
                                    .as_ref()
                                    .and_then(|i| self.ty_opt(i.id))
                                    .map_or(false, |t| matches!(&*t, TyS::Object));
                                if matches!(&*ty, TyS::Object) && !init_is_object {
                                    // gen 已为装箱临时量登记 drop，跳过，避免 double free
                                } else {
                                    self.defers
                                        .last_mut()
                                        .unwrap()
                                        .push(DeferAction::DropHelper(h, lv.clone()));
                                }
                            }
                        }
                    }
                }
            }
            // 初值为 Path 时，对可释放引用类型置零源变量，转移所有权
            if let Some(i) = init {
                if self.is_move(i.id) && matches!(&i.k, Expr::Path { .. }) {
                    self.emit_zero(i, &ty);
                } else if matches!(&i.k, Expr::Path { .. }) {
                    // 变量声明初值为另一个变量的 Path（如 `object o = t3`），
                    // 两者别指同一堆对象。对可释放引用类型（Object/class/interface/句柄）
                    // 无条件置零源变量，转移所有权，避免作用域退出时双重释放
                    // （switch_type.ax / generic_mono_test.ax 同类根因）。
                    self.emit_zero(i, &ty);
                }
            }
        }
    }

    /// Str 形参重赋值前的守卫释放：槽位指针 ≠ 初值（已持有重赋值的独占缓冲）
    /// 才释放；仍持有初值（调用方缓冲）则不动——登记表按指针判属，
    /// 直接 free 会误伤调用方变量。
    fn param_guard_release(&mut self, name: &str) {
        if let Some(init) = self.param_init.get(name).cloned() {
            self.emit(format!(
                "if (ax_str_data({0}) != NULL && ax_str_data({0}) != {1}) {{ ax_str_free(&({0})); }}",
                name, init
            ));
        }
    }

    /// 语句生成完毕后，统一置空本语句内被 move 的 Path 实参源变量。
    /// 置零必须在调用语句 emit 之后（实参值已写入调用表达式），故由 stmt() 末尾
    /// 统一 flush，而不是在 call() 生成实参时立即 emit。
    pub(crate) fn flush_move_zeros(&mut self) {
        if self.pending_move_zeros.is_empty() {
            return;
        }
        let items = std::mem::take(&mut self.pending_move_zeros);
        for (node, ty) in items {
            self.emit_zero(node, &ty);
        }
    }

    /// move 之后把源变量置空（drop 容空，消除 double free 一类问题）。
    pub(crate) fn emit_zero(&mut self, node: &'a ast::EPtr, ty: &Ty) {
        if let Expr::Path { segs, .. } = &node.k {
            // 参数被 move 时置空要写参数名 p_x，不是局部变量名 v_x
            let (_, v) = self.var_c(node);
            let is_param = v.map(|x| x.borrow().is_param).unwrap_or(false);
            let name = if is_param {
                self.pv(&segs[0])
            } else {
                self.lv(&segs[0])
            };
            // 使用源变量的原始类型（未窄化）来决定置零方式。is x as Type
            // 窄化会把 Union 变量在分支内当作单类型使用，但 C 层变量仍是
            // Union 结构体，不应按窄化后的类型（如 string）生成 ax_str_empty()。
            let zero_ty = if let Some(crate::sema::Res::Local(vi)) = self.res_of(node.id) {
                vi.borrow().ty.clone()
            } else {
                ty.clone()
            };
            match &*zero_ty {
                TyS::Str => {
                    // moved string 置空：消除 move 后源变量仍持指针、
                    // 作用域 drop 与新所有者双重释放的隐患
                    self.emit(format!("{0} = ax_str_empty();", name));
                }
                TyS::Array(..) => {
                    self.emit(format!(
                        "{0}.len = 0; {0}.cap = 0; {0}.data = NULL;",
                        name
                    ));
                }
                TyS::Map(..) => {
                    self.emit(format!(
                        "{0}.len = 0; {0}.cap = 0; {0}.entries = NULL; {0}.idx = NULL; {0}.idxcap = 0;",
                        name
                    ));
                }
                TyS::Object => {
                    self.emit(format!("{} = NULL;", name));
                }
                TyS::Named(did, _) => {
                    let is_class = self
                        .cg
                        .def_of(did)
                        .map_or(false, |d| d.kind == "class");
                    if is_class {
                        self.emit(format!("{} = NULL;", name));
                    } else if self
                        .cg
                        .def_of(did)
                        .map_or(false, |d| d.kind == "interface")
                    {
                        // interface 是胖指针值，move 后整体清零
                        let ct = self.cg.ct(&ty);
                        self.emit(format!("{} = ({}){{0}};", name, ct));
                    }
                }
                _ => {}
            }
        }
    }

    /// 数组是否可安全自动 drop：Phase 3 起全部变长数组可 drop。原先豁免
    /// 标量元素数组，是因为 regexp.compile 的 int[] 句柄 data 直接是
    /// regex_t*（auto drop 与显式 regexp.free 双重释放）；句柄已改为
    /// 真包装数组（auto drop 释放包装块，regexp.free 释放 regex_t，
    /// 互不重叠），findIndex 的静态缓冲也改堆分配，豁免不再需要。
    fn array_drop_safe(ty: &Ty) -> bool {
        matches!(&**ty, TyS::Array(_, None))
    }

    fn var_tuple(&mut self, s: &'a ast::N<Stmt>) {
        let (names, init) = match &s.k {
            Stmt::VarTuple { names, init } => (names, init),
            _ => unreachable!(),
        };
        let t = self.gen(init, None, false, false);
        let n = self.tmpn();
        let ty = self.ty_or_int(init.id);
        let ct = self.cg.ct(&ty);
        self.emit(format!("{} {} = {};", ct, n, t));
        for (i, name) in names.iter().enumerate() {
            // `_` 占位符不绑定变量，不生成 C 代码
            if name == "_" {
                continue;
            }
            let et: Ty = match &*ty {
                TyS::Tuple(elems) => elems[i].clone(),
                _ => t_int(),
            };
            let etc = self.cg.ct(&et);
            let lv = self.lv(name);
            self.emit(format!("{} {} = {}.f{};", etc, lv, n, i));
        }
    }

    fn simple(&mut self, s: &'a ast::N<Stmt>) {
        let (lhs, op, rhs, incdec) = match &s.k {
            Stmt::Simple {
                lhs,
                op,
                rhs,
                incdec,
            } => (lhs, op, rhs, incdec),
            _ => unreachable!(),
        };
        if incdec.is_some() {
            self.incdec(s);
            return;
        }
        if op.is_none() {
            let v = self.gen(lhs, None, false, true);
            // 有些"表达式"其实是语句级副作用（super(...) 的父类构造调用、
            // 返回结构体的方法调用）——它们的值必须落成一条语句，不能丢。
            if !v.is_empty() && v != "0" {
                // `(void)` 抑制"值未被使用"的 C 警告：语句位置的 `expr try` 会展开成
                // `tN.u.ok`，直接落成语句会触发 -Wunused-value。
                self.emit(format!("(void)({});", v));
            }
            // Phase 3：语句级未消费的堆临时——调用返回 string/数组/map 且
            // 结果被丢弃（如 `regexp.split(...)` 单独成句）时立即释放。
            // 视图（变量/元素/字段）不属于本次求值，不动。
            let ty = self.ty_or_int(lhs.id);
            match &*ty {
                TyS::Str if self.str_temp_owned(lhs) => {
                    if !v.is_empty() && v != "0" {
                        let t = self.declare(&t_string(), &v);
                        self.emit(format!("ax_str_free(&{});", t));
                    }
                }
                TyS::Array(..) | TyS::Map(..) => {
                    if !v.is_empty()
                        && v != "0"
                        && matches!(
                            &lhs.k,
                            Expr::Call { .. } | Expr::MethodCall { .. }
                        )
                    {
                        let t = self.declare(&ty, &v);
                        if let Some(h) = self.cg.drop_helper(&ty) {
                            self.emit(format!("{}(&{});", h, t));
                        }
                    }
                }
                // Stage 3：result<T> 表达式级自动 drop。result 作为语句且未被
                // `?` / match 消费时，tag==AX_OK 下释放内层值，tag==AX_FAIL 下
                // 释放错误消息字符串（ax_str_free 对字面量/视图退化为空操作）。
                TyS::Result(inner) => {
                    if !matches!(&**inner, TyS::Void | TyS::Never)
                        && !v.is_empty()
                        && v != "0"
                        && matches!(
                            &lhs.k,
                            Expr::Call { .. } | Expr::MethodCall { .. }
                        )
                    {
                        let t = self.declare(&ty, &v);
                        if let Some(h) = self.cg.drop_helper(&ty) {
                            self.emit(format!("{}(&{});", h, t));
                        }
                    }
                }
                _ => {}
            }
            return;
        }
        // ??= 空合并赋值：lhs ??= rhs ≡ if (!lhs.has) { lhs.v = rhs; lhs.has = 1; }
        // sema 已保证 lhs 为可空类型且可写
        if op.as_deref() == Some("??=") {
            let r = rhs.as_ref().unwrap();
            let (lv, _) = self.lvalue_expr(lhs);
            let rv = self.gen(r, None, false, false);
            self.emit(format!("if (!{}.has) {{ {}.v = {}; {}.has = 1; }}", lv, lv, rv, lv));
            return;
        }
        // 范围赋值：arr[lo..hi] = rhs / arr[lo..=hi] = rhs
        if op.as_deref() == Some("=") {
            if let Expr::Index { recv, index } = &lhs.k {
                if let Expr::Range { lo, hi, inclusive } = &index.k {
                    let r = rhs.as_ref().unwrap();
                    self.gen_range_assign(recv, lo, hi, *inclusive, r, &lhs.tok);
                    return;
                }
            }
        }
        let lty = self.ty_or_int(lhs.id);
        let opc = op.as_ref().unwrap().as_bytes()[0] as char;
        if opc == '=' && op.as_ref().unwrap().len() == 1 {
            let r = rhs.as_ref().unwrap();
            // 内存泄漏治理：string（Phase 1）/数组（Phase 2）变量赋值——先释放
            // 旧缓冲（登记表/容量归零判定，视图/字面量/已置零均为空操作），
            // 视图源深拷贝、堆临时接管。纯标量元素数组可能是 opaque 句柄，
            // 不参与（见 array_drop_safe）。
            // 豁免：模块全局（Phase 3）、被 move 的源（emit_zero 随后置零）。
            // 形参也是豁免对象：形参缓冲归调用方所有，覆盖时只换指针不释放。
            let droppable = matches!(&*lty, TyS::Str | TyS::Map(..) | TyS::Object)
                || (matches!(&*lty, TyS::Array(..)) && Self::array_drop_safe(&lty))
                || matches!(
                    &*lty,
                    TyS::Named(DefId::Name(n), _)
                        if matches!(*n, "queue" | "thread" | "File")
                )
                || matches!(&*lty, TyS::Named(DefId::Id(_), _));
            if droppable && !self.is_move(r.id) {
                if let Expr::Path { segs, .. } = &lhs.k {
                    let is_global = matches!(
                        self.res_of(lhs.id),
                        Some(crate::sema::Res::Global(_))
                    );
                    let rv = self.gen(r, Some(&lty), false, false);
                    if is_global {
                        // Phase 3：全局引用型变量覆盖赋值——先物化 RHS（同局部：
                        // 内联调用可能引用旧值），再释放旧堆块（初值字面量/
                        // 静态视图 → 登记表 no-op），程序终点由 main 包装器统一
                        // 回收最终值。
                        let gname =
                            format!("{}__{}", self.cg.module_prefix, san(&segs[0]));
                        let assign_rhs =
                            self.container_elem_dup(&lty, r, &rv).unwrap_or_else(|| rv.clone());
                        let tv = self.declare(&lty, &assign_rhs);
                        match &*lty {
                            TyS::Str => {
                                self.emit(format!("ax_str_free(&{});", gname))
                            }
                            _ => {
                                if let Some(h) = self.cg.drop_helper(&lty) {
                                    self.emit(format!("{}(&{});", h, gname));
                                }
                            }
                        }
                        self.emit(format!("{} = {};", gname, tv));
                        return;
                    }
                    {
                        let (lv_c, vh) = self.var_c(lhs);
                        let is_param = vh
                            .as_ref()
                            .map(|v| v.borrow().is_param)
                            .unwrap_or(false);
                        if is_param {
                            // 形参豁免（修正版）：形参 C 名是 p_x（lv() 会生成未声明的
                            // v_x——math_big 编译失败暴露）。Str 形参走初值指针守卫：
                            //   旧值 ≠ 初值才释放（初值归调用方）；视图源深拷贝
                            // （dup 出的缓冲归形参独占，退出守卫释放——直接视图赋值
                            // 会在块出口 defer 释放局部源缓冲后悬垂）。
                            let pn = self.pv(&segs[0]);
                            let borrowed = vh
                                .as_ref()
                                .map(|v| v.borrow().borrow.clone())
                                .unwrap_or(None);
                            let lhs_expr = if borrowed.is_some() {
                                match pn.strip_suffix(".v") {
                                    Some(base) => format!("(*{}).v", base),
                                    None => format!("*{}", pn),
                                }
                            } else {
                                pn.clone()
                            };
                            if borrowed.is_none() && matches!(&*lty, TyS::Str) {
                                self.param_guard_release(&pn);
                                let assign_rhs =
                                    self.container_elem_dup(&lty, r, &rv).unwrap_or(rv);
                                self.emit(format!("{} = {};", lhs_expr, assign_rhs));
                            } else {
                                // 非守卫类型（数组/map/擦除泛型）：维持 Phase 2 豁免
                                //——视图赋值不 dup 不释放（已知边界：堆临时入形参
                                // 退出不释放，如实泄漏，见泄漏专项节）。
                                self.emit(format!("{} = {};", lhs_expr, rv));
                            }
                            return;
                        }
                        // 先物化 RHS（调用表达式可能是内联文本，引用着即将被
                        // 释放的旧值——bigDivAbs 的 `r = bigSubAbs(r, b)` 循环
                        // 暴露）：临时落定后再释放旧值、赋新值。
                        let assign_rhs =
                            self.container_elem_dup(&lty, r, &rv).unwrap_or_else(|| rv.clone());
                        let tv = self.declare(&lty, &assign_rhs);
                        {
                            match &*lty {
                                TyS::Str => {
                                    self.emit(format!("ax_str_free(&{});", lv_c))
                                }
                                TyS::Array(..) => {
                                    if let Some(h) = self.cg.drop_helper(&lty) {
                                        self.emit(format!("{}(&{});", h, lv_c));
                                    }
                                }
                                // Phase 3：map 变量覆盖赋值先释放旧堆块（键/值副本 +
                                // entries/idx）。move 赋值（m2 = m1）不走本分支——
                                // 与数组同款：旧值随 move 转移所有权语义豁免。
                                TyS::Map(..) => {
                                    if let Some(h) = self.cg.drop_helper(&lty) {
                                        self.emit(format!("{}(&{});", h, lv_c));
                                    }
                                }
                                // Stage 2：句柄类型（queue/thread/File）覆盖赋值前释放旧值。
                                // drop_helper 为其生成 ax_drop_N，函数体内分别调用
                                // ax_queue_close / ax_thread_join / ax_file_close_ref 并置 NULL。
                                TyS::Named(DefId::Name(n), _)
                                    if matches!(*n, "queue" | "thread" | "File") =>
                                {
                                    if let Some(h) = self.cg.drop_helper(&lty) {
                                        self.emit(format!("{}(&{});", h, lv_c));
                                    }
                                }
                                _ => {}
                            }
                        }
                        self.emit(format!("{} = {};", lv_c, tv));
                        return;
                    }
                }
            }
            let rv = self.gen(r, Some(&lty), false, false);
            // Move-assignment（is_move）：覆盖前释放 LHS 旧值，与非移动分支（lines 926-955）
            // 对称，防止旧堆块（数组 buffer / string 缓冲 / map entries）泄漏。
            // move 后 RHS 由下一行 emit_zero 置零。
            if droppable {
                if let Expr::Path { segs, .. } = &lhs.k {
                    let is_global = matches!(
                        self.res_of(lhs.id),
                        Some(crate::sema::Res::Global(_))
                    );
                    if !is_global {
                        let (_, vh) = self.var_c(lhs);
                        let is_param = vh
                            .as_ref()
                            .map(|v| v.borrow().is_param)
                            .unwrap_or(false);
                        if !is_param {
                            let lv_c = self.lv(&segs[0]);
                            match &*lty {
                                TyS::Str => {
                                    self.emit(format!("ax_str_free(&{});", lv_c));
                                }
                                _ => {
                                    if let Some(h) = self.cg.drop_helper(&lty) {
                                        self.emit(format!("{}(&{});", h, lv_c));
                                    }
                                }
                            }
                        }
                    }
                }
            }
            self.assign_ast(lhs, rv, &lty, Some(r));
            if self.is_move(r.id) && matches!(&r.k, Expr::Path { .. }) {
                self.emit_zero(r, &lty);
            }
            return;
        }
        if opc == '+' && matches!(&*lty, TyS::Str) {
            let cur = self.gen(lhs, None, false, false);
            let r = rhs.as_ref().unwrap();
            let rv = self.gen(r, None, false, false);
            let concat = format!("ax_str_concat({}, {})", cur, rv);
            // 拼接结果先物化，再释放旧值、赋新值——`s += ...` 的旧缓冲由
            // 本变量独占（声明时深拷贝保证），释放安全。
            if let Expr::Path { segs, .. } = &lhs.k {
                let is_global = matches!(
                    self.res_of(lhs.id),
                    Some(crate::sema::Res::Global(_))
                );
                if is_global {
                    // Phase 3：全局 string += ——拼接临时物化后释放旧值再赋新
                    let gname =
                        format!("{}__{}", self.cg.module_prefix, san(&segs[0]));
                    let t = self.declare(&t_string(), &concat);
                    self.emit(format!("ax_str_free(&{});", gname));
                    self.emit(format!("{} = {};", gname, t));
                    return;
                }
                {
                    let (_, vh) = self.var_c(lhs);
                    let is_param = vh
                        .as_ref()
                        .map(|v| v.borrow().is_param)
                        .unwrap_or(false);
                    let lv_c = self.lv(&segs[0]);
                    let t = self.declare(&t_string(), &concat);
                    if is_param {
                        // Str 形参 += ：守卫释放旧值（同 '=' 分支，修正 lv() 对
                        // 形参生成未声明 v_x 名的 Phase 2 潜伏 bug）
                        let pn = self.pv(&segs[0]);
                        self.param_guard_release(&pn);
                        self.emit(format!("{} = {};", pn, t));
                        return;
                    }
                    self.emit(format!("ax_str_free(&{});", lv_c));
                    self.emit(format!("{} = {};", lv_c, t));
                    return;
                }
            }
            self.assign_ast(lhs, concat, &lty, Some(r));
            return;
        }
        let cur = self.gen(lhs, None, false, false);
        let r = rhs.as_ref().unwrap();
        let rv = self.gen(r, Some(&lty), false, false);
        let info = self.bin_info(s.id, &s.tok, Some(lhs), Some(r));
        let val = self.binop_c(&opc.to_string(), cur, rv, &lty, &info, None);
        self.assign_ast(lhs, val, &lty, Some(r));
    }

    /// 并行元组赋值代码生成：`a, b = rhs1, rhs2`
    /// 借鉴 Python 语义：右侧所有表达式先全部求值到临时变量，
    /// 再按顺序赋给左侧，避免 `a, b = b, a` 这类交换场景中求值顺序干扰。
    fn tuple_assign(&mut self, s: &'a ast::N<Stmt>) {
        let (lhs, rhs) = match &s.k {
            Stmt::TupleAssign { lhs, rhs } => (lhs, rhs),
            _ => unreachable!(),
        };
        let n = lhs.len();
        assert_eq!(n, rhs.len(), "TupleAssign lhs/rhs 长度应在 sema 阶段已校验");

        // 第一步：先求值所有右侧表达式，结果存入临时变量
        // （避免 `a, b = b, a` 中左侧赋值影响右侧尚未求值的表达式）
        let mut tmp_vars: Vec<String> = Vec::with_capacity(n);
        for (i, r) in rhs.iter().enumerate() {
            let ty = self.ty_or_int(r.id);
            let rv = self.gen(r, Some(&ty), false, false);
            let tname = self.declare(&ty, &rv);
            tmp_vars.push(tname);
        }

        // 第二步：按顺序将临时变量赋给左侧
        for (i, l) in lhs.iter().enumerate() {
            let ty = self.ty_or_int(l.id);
            let (lv, is_ptr) = self.lvalue_expr(l);
            let rv = &tmp_vars[i];
            // 若左值是指针形态（class/ArenaRef/object），直接赋值即可；
            // 否则按普通值赋值。
            if is_ptr {
                self.emit(format!("{} = {};", lv, rv));
            } else {
                // 使用 assign_ast 处理类型转换、move 语义等
                self.assign_ast(l, rv.clone(), &ty, None);
            }
        }
    }

    /// 汇总 binop_c 需要的节点信息（dec_conv 槽 + NullLit 判断）。
    fn bin_info(
        &self,
        id: u32,
        tok: &'a Tok,
        lhs: Option<&'a ast::EPtr>,
        rhs: Option<&'a ast::EPtr>,
    ) -> BinInfo<'a> {
        BinInfo {
            tok,
            dec_conv: self.slot(id).and_then(|s| s.dec_conv),
            null_lhs: lhs.map_or(false, |e| matches!(&e.k, Expr::NullLit)),
            null_rhs: rhs.map_or(false, |e| matches!(&e.k, Expr::NullLit)),
        }
    }

    fn incdec(&mut self, s: &'a ast::N<Stmt>) {
        let lhs = match &s.k {
            Stmt::Simple { lhs, incdec, .. } => {
                let _ = incdec;
                lhs
            }
            _ => unreachable!(),
        };
        let dir = match &s.k {
            Stmt::Simple { incdec, .. } => incdec.clone().unwrap(),
            _ => unreachable!(),
        };
        let lty = self.ty_or_int(lhs.id);
        let cur = self.gen(lhs, None, false, false);
        let info = self.bin_info(s.id, &s.tok, Some(lhs), None);
        let val = self.binop_c(
            if dir == "++" { "+" } else { "-" },
            cur,
            "1".to_string(),
            &lty,
            &info,
            None,
        );
        self.assign(lhs, val, &lty);
    }

    fn assign(&mut self, lhs: &'a ast::EPtr, rhs: String, lty: &Ty) {
        self.assign_ast(lhs, rhs, lty, None)
    }

    /// 范围赋值代码生成：`arr[lo..hi] = rhs` / `arr[lo..=hi] = rhs`
    /// 生成边界检查 + 逐元素赋值循环。
    fn gen_range_assign(
        &mut self,
        recv: &'a ast::EPtr,
        lo: &'a ast::EPtr,
        hi: &'a ast::EPtr,
        inclusive: bool,
        rhs: &'a ast::EPtr,
        tok: &Tok,
    ) {
        let rt = self.ty_or_int(recv.id);
        let (et, arr_len) = match &*rt {
            TyS::Array(elem, len) => (elem.clone(), *len),
            TyS::Slice(elem) => (elem.clone(), None),
            _ => return, // sema 已检查，不应到达
        };
        let etc = self.cg.ct(&et);
        let is_fixed = arr_len.is_some();

        // hoist recv 为临时变量（避免多次求值副作用）
        let m = self.hoist(recv, &rt);

        // 生成 lo, hi 并落为变量
        let lo_c = self.gen(lo, None, false, false);
        let hi_c = self.gen(hi, None, false, false);
        let lo_var = self.declare(&t_int(), &lo_c);
        let hi_var = self.declare(&t_int(), &hi_c);

        let eff_hi = if inclusive {
            format!("({} + 1)", hi_var)
        } else {
            hi_var.clone()
        };
        let slice_len = format!("({} - {})", eff_hi, lo_var);
        let pa = self.pos_args(tok);

        // 运行期边界检查
        let bound_check = match arr_len {
            Some(n) => format!("({} < 0 || {} > {})", lo_var, eff_hi, n),
            None => format!("({} < 0 || {} > ({}).len)", lo_var, eff_hi, m),
        };
        self.emit(format!(
            "if ({}) ax_trap(R_INDEX, {}, {}, {}, \"slice out of range\");",
            bound_check, pa, pa, pa
        ));

        // 生成 rhs 并落为变量
        let rhs_ty = self.ty_or_int(rhs.id);
        let rhs_is_fixed = matches!(&*rhs_ty, TyS::Array(_, Some(_)));
        let rhs_c = self.gen(rhs, Some(&rhs_ty), false, false);
        let rhs_var = self.declare(&rhs_ty, &rhs_c);

        // 运行期长度检查：若 rhs 是动态数组，长度须等于范围长度
        if !rhs_is_fixed {
            self.emit(format!(
                "if ({}.len != {}) ax_trap(R_INDEX, {}, {}, {}, \"range assign length mismatch\");",
                rhs_var, slice_len, pa, pa, pa
            ));
        }

        // 逐元素赋值循环
        if is_fixed && rhs_is_fixed {
            // 定长数组 T[N] = 定长数组 T[N]：C 层均为 axfix_<name>，数据字段 .v[N]
            self.emit(format!(
                "for (int64_t i_ = 0; i_ < {}; i_++) {{ {}.v[{}+i_] = {}.v[i_]; }}",
                slice_len, m, lo_var, rhs_var
            ));
        } else if is_fixed && !rhs_is_fixed {
            // 定长数组 T[N] = 动态数组 T[]：rhs 元素通过 ax_arr_at 访问
            self.emit(format!(
                "for (int64_t i_ = 0; i_ < {}; i_++) {{ {}.v[{}+i_] = (*({}*)ax_arr_at(&{}, i_, (int64_t)sizeof({}), {})); }}",
                slice_len, m, lo_var, etc, rhs_var, etc, pa
            ));
        } else if !is_fixed && rhs_is_fixed {
            // 动态数组 T[] = 定长数组 T[N]：lhs 元素通过 ax_arr_at 访问，rhs 直接 .v[i_]
            self.emit(format!(
                "for (int64_t i_ = 0; i_ < {}; i_++) {{ (*({}*)ax_arr_at(&{}, {}+i_, (int64_t)sizeof({}), {})) = {}.v[i_]; }}",
                slice_len, etc, m, lo_var, etc, pa, rhs_var
            ));
        } else {
            // 动态数组 T[] = 动态数组 T[]：双方均通过 ax_arr_at 访问
            self.emit(format!(
                "for (int64_t i_ = 0; i_ < {}; i_++) {{ (*({}*)ax_arr_at(&{}, {}+i_, (int64_t)sizeof({}), {})) = (*({}*)ax_arr_at(&{}, i_, (int64_t)sizeof({}), {})); }}",
                slice_len, etc, m, lo_var, etc, pa, etc, rhs_var, etc, pa
            ));
        }
        // 范围赋值右侧临时变量（如动态数组字面量 [50, 60]）离开 gen_range_assign 作用域后释放，
        // 防止临时 ax_arr 堆对象泄漏。仅对动态数组（堆分配 data）挂 drop；定长数组数据内嵌，无需释放。
        if matches!(&*rhs_ty, TyS::Array(_, None)) {
            if let Some(h) = self.cg.drop_helper(&rhs_ty) {
                self.defers
                    .last_mut()
                    .unwrap()
                    .push(DeferAction::DropHelper(h, rhs_var.clone()));
            }
        }
    }

    /// `rhs_ast`：赋值右侧的 AST 节点（可选）。string 值进入 map/数组容器时
    /// 需要判断源是否为活变量的视图——是则 ax_str_dup 深拷贝（容器持独立
    /// 缓冲，源变量作用域 drop 不影响容器内容）。
    fn assign_ast(
        &mut self,
        lhs: &'a ast::EPtr,
        rhs: String,
        lty: &Ty,
        rhs_ast: Option<&'a ast::EPtr>,
    ) {
        match &lhs.k {
            Expr::Path { segs, .. } => {
                let res = self.res_of(lhs.id);
                // 模块级全局变量：直接写入 C 层全局名，无需局部临时变量
                if let Some(crate::sema::Res::Global(name)) = res {
                    self.emit(format!(
                        "{} = {};",
                        format!("{}__{}", self.cg.module_prefix, san(&name)),
                        rhs
                    ));
                    return;
                }
                let v: Option<Rc<RefCell<VarInfo>>> = match res {
                    Some(Res::Local(v)) => Some(v),
                    _ => None,
                };
                let (is_param, v_nullable, v_borrow) = match &v {
                    Some(v) => {
                        let b = v.borrow();
                        (b.is_param, matches!(&*b.ty, TyS::Nullable(_)), b.borrow.clone())
                    }
                    None => (false, false, None),
                };
                let name = if v.is_some() && is_param {
                    self.pv(&segs[0])
                } else {
                    // auto-counter 变量使用独特的 C 层名字（v_{name}_ac），避免与外层同名变量冲突
                    let (nc, _) = self.var_c(lhs);
                    nc
                };
                let lty_nonopt = !matches!(&**lty, TyS::Nullable(_));
                // ref 参数写入：通过指针写（*p_a = ...）。
                // 若 name 已带 .v（可空拆箱），需解引用基名再取 .v：(*p_s).v = ... 而非 *p_s.v = ...
                let lhs_expr = if is_param && v_borrow.is_some() {
                    if let Some(base_name) = name.strip_suffix(".v") {
                        format!("(*{}).v", base_name)
                    } else {
                        format!("*{}", name)
                    }
                } else {
                    name
                };
                if v.is_some() && v_nullable && lty_nonopt {
                    self.emit(format!("{}.v = {}; {}.has = 1;", lhs_expr, rhs, lhs_expr));
                } else {
                    self.emit(format!("{} = {};", lhs_expr, rhs));
                }
            }
            Expr::FieldAccess { .. } => {
                // 左值链整链生成（保持原地址）：中间段逐层 `.f_x` / `->f_x`，
                // 绝不 hoist 值拷贝——否则 `o.inner.a = 5` 写到副本上丢失。
                let (lv_expr, _rp) = self.lvalue_expr(lhs);
                // Phase 3：引用型字段赋值先释放旧值（初值 calloc 置零 → no-op；
                // 上次赋值 dup 的堆缓冲 → 释放），视图源深拷贝——与容器元素
                // 入存同款。否则源变量作用域 drop 后字段悬垂、覆盖赋值泄漏。
                let fty = self.ty_or_int(lhs.id);
                let droppable = matches!(&*fty, TyS::Str | TyS::Map(..) | TyS::Object)
                    || (matches!(&*fty, TyS::Array(..)) && Self::array_drop_safe(&fty))
                    || matches!(
                        &*fty,
                        TyS::Named(DefId::Name(n), _)
                            if matches!(*n, "queue" | "thread" | "File")
                    )
                    || matches!(&*fty, TyS::Named(DefId::Id(_), _));
                if droppable && rhs_ast.map_or(false, |r| !self.is_move(r.id)) {
                    // 先物化 RHS 到临时（内联调用可能引用旧字段值），再释放旧值
                    let dup = rhs_ast
                        .and_then(|r| self.container_elem_dup(&fty, r, &rhs));
                    let rhs2 = dup.unwrap_or_else(|| rhs.to_string());
                    let tv = self.declare(&fty, &rhs2);
                    match &*fty {
                        TyS::Str => self.emit(format!("ax_str_free(&{});", lv_expr)),
                        _ => {
                            if let Some(h) = self.cg.drop_helper(&fty) {
                                self.emit(format!("{}(&{});", h, lv_expr));
                            }
                        }
                    }
                    self.emit(format!("{} = {};", lv_expr, tv));
                } else {
                    self.emit(format!("{} = {};", lv_expr, rhs));
                    // 移动/引用型赋值入字段：置零 RHS 源变量，避免块退出时与字段内副本
                    // 双重释放同一堆块（generic_mono_test.ax n1.next = n2 导致 v_n2 双 drop）。
                    // sema 不会在字段赋值中标记 is_move，故对引用类型（class/Object/句柄）
                    // 的 Path 实参也无条件置零；emit_zero 对非 class/interface 类型为 no-op。
                    if let Some(r) = rhs_ast {
                        let rty = self.ty_or_int(r.id);
                        let rhs_is_ref = matches!(&*rty, TyS::Object)
                            || matches!(&*rty, TyS::Named(DefId::Id(_), _))
                            || matches!(
                                &*rty,
                                TyS::Named(DefId::Name(n), _)
                                    if matches!(*n, "queue" | "thread" | "File" | "Handle")
                            );
                        if matches!(&r.k, Expr::Path { .. })
                            && (self.is_move(r.id) || rhs_is_ref)
                        {
                            self.emit_zero(r, &rty);
                        }
                    }
                }
            }
            Expr::Index {
                recv,
                index,
            } => {
                let rt = self.ty_or_int(recv.id);
                match &*rt {
                    TyS::Record(_) => {
                        let (lv_expr, _rp) = self.lvalue_expr(lhs);
                        self.emit(format!("{} = {};", lv_expr, rhs));
                    }
                    TyS::Map(kt, vt) => {
                        let kt = kt.clone();
                        let vt = vt.clone();
                        let m = self.hoist(recv, &rt);
                        let k = self.gen(index, None, false, false);
                        // 键同样深拷贝：ax_map_put 只复制 ax_str 结构体（p/len），
                        // map 内部持有的是调用方缓冲的视图——Phase 2 起 string 变量
                        // 作用域退出会释放缓冲，视图键会变悬垂。视图源键必须 dup。
                        let k = self
                            .container_elem_dup(&kt, index, &k)
                            .unwrap_or(k);
                        let kv = self.declare(&kt, &k);
                        // string/数组值入 map 深拷贝：容器持有独立缓冲，
                        // 源变量作用域 drop 不影响容器内容
                        let dup_expr = rhs_ast
                            .and_then(|r| self.container_elem_dup(&vt, r, &rhs));
                        let rhs_expr = dup_expr.unwrap_or(rhs);
                        let vt_v = self.declare(&vt, &rhs_expr);
                        self.emit(format!("ax_map_put(&{}, &{}, &{});", m, kv, vt_v));
                    }
                    TyS::Array(_, len) => {
                        if len.is_some() {
                            // 固定长度数组：生成嵌套左值，如 base.v[i].v[j]
                            // 不 hoist 中间层，确保修改作用于原数组（值语义）
                            let base = self.array_index_lhs(recv);
                            let idx = self.gen(index, None, false, false);
                            // string/数组元素入数组深拷贝（同 map put）
                            let et = match &*rt {
                                TyS::Array(et, _) => et.clone(),
                                _ => t_int(),
                            };
                            let dup_expr = rhs_ast
                                .and_then(|r| self.container_elem_dup(&et, r, &rhs));
                            let rhs_expr = dup_expr.unwrap_or(rhs);
                            self.emit(format!("{}.v[{}] = {};", base, idx, rhs_expr));
                            return;
                        }
                        let m = self.hoist(recv, &rt);
                        let idx = self.gen(index, None, false, false);
                        let iv = self.declare(&t_int(), &idx);
                        let et = match &*rt {
                            TyS::Array(e, _) => e.clone(),
                            _ => t_int(),
                        };
                        // string/数组元素入运行期数组深拷贝（同 map put）
                        let dup_expr = rhs_ast
                            .and_then(|r| self.container_elem_dup(&et, r, &rhs));
                        let rhs_expr = dup_expr.unwrap_or(rhs);
                        let etc = self.cg.ct(&et);
                        let pa = self.pos_args(&lhs.tok);
                        self.emit(format!(
                            "*({0}*)ax_arr_at(&{1}, {2}, (int64_t)sizeof({0}), {3}) = {4};",
                            etc, m, iv, pa, rhs_expr
                        ));
                    }
                    TyS::Ptr(inner) => {
                        // 指针下标赋值 p[i] = value → *(ptr + i) = value
                        let m = self.hoist(recv, &rt);
                        let idx = self.gen(index, None, false, false);
                        let iv = self.declare(&t_int(), &idx);
                        let rhs_expr = rhs_ast
                            .and_then(|r| self.container_elem_dup(inner, r, &rhs))
                            .unwrap_or(rhs);
                        self.emit(format!("(*({} + {})) = {};", m, iv, rhs_expr));
                    }
                    _ => {
                        self.emit("/* unsupported assign */".to_string());
                    }
                }
            }
            // 解引用赋值 `*p = value`：生成 C 层 *ptr = value
            Expr::Deref { operand } => {
                let ptr = if matches!(&operand.k, Expr::Path { .. }) {
                    self.path(operand)
                } else {
                    let et = self.ty_or_int(operand.id);
                    let e = self.gen(operand, None, false, false);
                    self.declare(&et, &e)
                };
                self.emit(format!("*{} = {};", ptr, rhs));
            }
            _ => {
                self.emit("/* unsupported assign */".to_string());
            }
        }
    }

    /// 为固定长度数组生成左值表达式，如 `mm.v[1].v[0]`。
    /// 递归穿透嵌套的 `Expr::Index`，不 hoist 中间层，确保修改作用于原数组
    /// （固定长度数组在 C 层是嵌套 struct，按值语义，hoist 到临时变量会修改副本）。
    fn array_index_lhs(&mut self, e: &'a ast::EPtr) -> String {
        match &e.k {
            Expr::Path { segs, .. } => {
                let res = self.res_of(e.id);
                // 模块级全局变量：带 module_prefix 前缀
                if let Some(crate::sema::Res::Global(name)) = res {
                    return format!("{}__{}", self.cg.module_prefix, san(&name));
                }
                let v = match res {
                    Some(crate::sema::Res::Local(v)) => Some(v),
                    _ => None,
                };
                let (is_param, _) = match &v {
                    Some(v) => {
                        let b = v.borrow();
                        (b.is_param, b.borrow.clone())
                    }
                    None => (false, None),
                };
                if is_param {
                    self.pv(&segs[0])
                } else {
                    self.lv(&segs[0])
                }
            }
            Expr::Index { recv, index } => {
                let base = self.array_index_lhs(recv);
                let idx = self.gen(index, None, false, false);
                format!("{}.v[{}]", base, idx)
            }
            _ => {
                // 兜底：hoist（仅用于非数组类型的接收者）
                let ty = self.ty_or_int(e.id);
                self.hoist(e, &ty)
            }
        }
    }

    /// 递归生成多维数组的嵌套读取表达式，如 `mm.v[1].v[0]`。
    /// 不 hoist 中间层，避免复制整个数组（值语义下 O(N) 不必要开销）。
    /// 与 `array_index_lhs` 对应，用于 rvalue 场景。
    pub(crate) fn array_index_rhs(&mut self, e: &'a ast::EPtr) -> String {
        match &e.k {
            Expr::Path { segs, .. } => {
                let res = self.res_of(e.id);
                // 模块级全局变量：带 module_prefix 前缀
                if let Some(crate::sema::Res::Global(name)) = res {
                    return format!("{}__{}", self.cg.module_prefix, san(&name));
                }
                let v = match res {
                    Some(crate::sema::Res::Local(v)) => Some(v),
                    _ => None,
                };
                let (is_param, _) = match &v {
                    Some(v) => {
                        let b = v.borrow();
                        (b.is_param, b.borrow.clone())
                    }
                    None => (false, None),
                };
                if is_param {
                    self.pv(&segs[0])
                } else {
                    self.lv(&segs[0])
                }
            }
            Expr::Index { recv, index } => {
                let base = self.array_index_rhs(recv);
                let idx = self.gen(index, None, false, false);
                format!("{}.v[{}]", base, idx)
            }
            _ => {
                // 兜底：hoist（仅用于非数组类型的接收者）
                let ty = self.ty_or_int(e.id);
                self.hoist(e, &ty)
            }
        }
    }

    pub fn hoist(&mut self, node: &'a ast::EPtr, ty: &Ty) -> String {
        if matches!(&node.k, Expr::Path { .. }) {
            return self.path(node);
        }
        let expr = self.gen(node, None, true, false);
        let n = self.declare(ty, &expr);
        // 复杂接收者（如 f().field / f()[i] / f().method()）若为可释放堆临时，
        // 登记块退出 drop，避免泄漏。drop_temp_owned 仅对真临时量为 true，
        // 变量/视图不受影响，故不会对普通变量接收者造成双释放。
        if self.drop_temp_owned(node) {
            if let Some(h) = self.cg.drop_helper(ty) {
                self.defers
                    .last_mut()
                    .unwrap()
                    .push(DeferAction::DropHelper(h, n.clone()));
            }
        }
        n
    }

    /// 把 Path 节点落到 C 变量名，返回 (名字, VarInfo 或 None)。
    pub fn var_c(&mut self, node: &'a ast::EPtr) -> (String, Option<Rc<RefCell<VarInfo>>>) {
        let res = self.res_of(node.id);
        let v = match res {
            Some(Res::Local(v)) => Some(v),
            _ => None,
        };
        let name = match &node.k {
            Expr::Path { segs, .. } => segs[0].clone(),
            _ => String::new(),
        };
        let is_param = v
            .as_ref()
            .map(|v| v.borrow().is_param)
            .unwrap_or(false);
        let mut base = if v.is_some() && is_param {
            let n = self.pv(&name);
            match &self.stack_prefix {
                Some(p) => format!("{}{}", p, n),
                None => n,
            }
        } else {
            let mut n = self.lv(&name);
            // auto-counter 变量使用独特的 C 层名字（v_{name}_ac），避免与外层同名变量冲突
            if let Some(vi) = &v {
                if vi.borrow().auto_counter {
                    n = format!("v_{}_ac", san(&name));
                }
            }
            match &self.stack_prefix {
                Some(p) => format!("{}{}", p, n),
                None => n,
            }
        };
        let v_nullable = v
            .as_ref()
            .map(|v| matches!(&*v.borrow().ty, TyS::Nullable(_)))
            .unwrap_or(false);
        let node_nullable = self
            .ty_opt(node.id)
            .map(|t| matches!(&*t, TyS::Nullable(_)))
            .unwrap_or(false);
        if v.is_some() && v_nullable && !node_nullable {
            base += ".v";
        }
        (base, v)
    }

    /// 返回 (C 表达式, 是否指针)。
    pub fn recv_c(&mut self, node: &'a ast::EPtr) -> (String, bool) {
        match &node.k {
            Expr::Path { .. } => {
                let (name, v) = self.var_c(node);
                let ty = self.ty_or_int(node.id);
                // ref 参数：C 层是指针，字段/方法访问需先解引用，(*p_a)->field
                // 若 name 已带 .v（可空拆箱），需只对基名解引用：(*p_s).v 而非 (*p_s.v)。
                let recv_name = if let Some(vi) = &v {
                    let b = vi.borrow();
                    if b.is_param && b.borrow.is_some() {
                        if let Some(base_name) = name.strip_suffix(".v") {
                            format!("(*{}).v", base_name)
                        } else {
                            format!("(*{})", name)
                        }
                    } else {
                        name
                    }
                } else {
                    name
                };
                match &*ty {
                    TyS::Nullable(_) => (recv_name, false),
                    // ArenaRef<T> 在 C 层就是 T*，与 class 引用同形
                    TyS::ArenaRef(_) => (recv_name, true),
                    TyS::Named(did, _) => {
                        let is_class = self.cg.def_of(did).map_or(false, |d| d.kind == "class");
                        if is_class {
                            (recv_name, true)
                        } else {
                            (recv_name, false)
                        }
                    }
                    TyS::Object => (recv_name, true),
                    _ => (recv_name, false),
                }
            }
            Expr::This => {
                // 扩展方法中，struct/enum/interface 的 self 是值类型（已在 body() 中解引用），
                // 字段访问应使用 . 而非 ->；class 的 self 仍是指针，使用 ->
                if self.f.is_extension {
                    if let Some(owner_id) = self.owner {
                        let od = &self.s().typedefs[owner_id as usize];
                        if od.kind == "class" {
                            ("self".to_string(), true)
                        } else {
                            ("self".to_string(), false)
                        }
                    } else {
                        ("self".to_string(), true)
                    }
                } else {
                    ("self".to_string(), true)
                }
            }
            _ => {
                let ty = self.ty_or_int(node.id);
                // 复杂接收者（下标、字段链、调用结果……）落临时变量再取成员：
                // 裸表达式（如 `*(T**)ax_arr_at(...)`）直接接 `->field` 会被 C
                // 解析成 `*(...->field)`——一元 `*` 低于后缀 `->`。
                let expr = self.hoist(node, &ty);
                if let TyS::Named(did, _) = &*ty {
                    let is_class = self.cg.def_of(did).map_or(false, |d| d.kind == "class");
                    if is_class {
                        return (expr, true);
                    }
                }
                // ArenaRef<T> 的临时变量就是 T 的指针形态，同样走 ->
                if matches!(&*ty, TyS::ArenaRef(_)) {
                    return (expr, true);
                }
                (expr, false)
            }
        }
    }

    /// 生成赋值目标的左值 C 表达式（保持原地址，不拷贝中间值）。
    /// 返回 (C 表达式, 该表达式是否指针形态)。
    ///
    /// 与 `recv_c` 的区别：recv_c 对复杂接收者 hoist 成值拷贝临时——读场景无碍，
    /// 但写中间层字段时会落到副本上（`o.inner.a = 5` 写丢，读回仍是旧值）。
    /// 左值链必须逐层拼接原地址（`.f_x` / `->f_x` / 数组元素解引用），
    /// 保证写入作用于原变量本体。
    pub(crate) fn lvalue_expr(&mut self, node: &'a ast::EPtr) -> (String, bool) {
        match &node.k {
            Expr::Path { .. } | Expr::This => self.recv_c(node),
            Expr::FieldAccess { recv, name } => {
                let (r, rp) = self.lvalue_expr(recv);
                let (r, rp) = self.unwrap_nullable_lvalue(recv, r, rp);
                let sep = if rp { "->" } else { "." };
                let ty = self.ty_or_int(node.id);
                let is_ptr = self.ty_is_ref(&ty);
                (format!("{}{}f_{}", r, sep, san(name)), is_ptr)
            }
            Expr::Index { recv, index } => {
                let rt = self.ty_or_int(recv.id);
                match &*rt {
                    TyS::Record(_) => {
                        let (r, rp) = self.lvalue_expr(recv);
                        let key = self
                            .slot(node.id)
                            .and_then(|s| s.key.clone())
                            .unwrap_or_default();
                        let sep = if rp { "->" } else { "." };
                        let ty = self.ty_or_int(node.id);
                        let is_ptr = self.ty_is_ref(&ty);
                        (format!("{}{}f_{}", r, sep, san(&key)), is_ptr)
                    }
                    TyS::Array(_, Some(_)) => {
                        // 固定长度数组：base.v[i] 本身就是元素左值（不 hoist 中间层）
                        let base = self.array_index_lhs(recv);
                        let idx = self.gen(index, None, false, false);
                        let et = match &*rt {
                            TyS::Array(e, _) => e.clone(),
                            _ => t_int(),
                        };
                        let is_ptr = self.ty_is_ref(&et);
                        (format!("{}.v[{}]", base, idx), is_ptr)
                    }
                    TyS::Array(elem, None) => {
                        let et = elem.clone();
                        let m = self.hoist(recv, &rt);
                        let idx = self.gen(index, None, false, false);
                        let iv = self.declare(&t_int(), &idx);
                        let etc = self.cg.ct(&et);
                        let pa = self.pos_args(&node.tok);
                        // *(T*)ax_arr_at(...) 解引用后就是元素本体左值；
                        // 必须整体加括号——一元 * 优先级低于后缀 . / ->，
                        // 裸写 `*(T*)p.f_x` 会被 C 解析成 *((T*)(p.f_x))
                        let is_ptr = self.ty_is_ref(&et);
                        (
                            format!(
                                "(*({0}*)ax_arr_at(&{1}, {2}, (int64_t)sizeof({0}), {3}))",
                                etc, m, iv, pa
                            ),
                            is_ptr,
                        )
                    }
                    TyS::Ptr(_) => {
                        // 指针下标 p[i] 作为左值：*(p + i)
                        let m = self.hoist(recv, &rt);
                        let idx = self.gen(index, None, false, false);
                        let iv = self.declare(&t_int(), &idx);
                        (format!("(*({} + {}))", m, iv), false)
                    }
                    _ => self.recv_c(node),
                }
            }
            _ => self.recv_c(node),
        }
    }

    /// 值形态 nullable（`{v, has}`）的中间层拆箱：recv 声明为 Nullable 时
    /// 真实值在 `.v` 里；拆箱后若内层是 class/ArenaRef 则变指针形态。
    fn unwrap_nullable_lvalue(
        &mut self,
        recv: &'a ast::EPtr,
        r: String,
        rp: bool,
    ) -> (String, bool) {
        let rt = self.ty_or_int(recv.id);
        if let TyS::Nullable(inner) = &*rt {
            let inner_ptr = self.ty_is_ref(inner);
            let inner_r = if rp {
                format!("{}->v", r)
            } else {
                format!("{}.v", r)
            };
            (inner_r, inner_ptr)
        } else {
            (r, rp)
        }
    }

    /// 该类型在 C 层是否指针形态（class 实例 / object / ArenaRef）。
    fn ty_is_ref(&self, t: &Ty) -> bool {
        match &**t {
            TyS::Object | TyS::ArenaRef(_) => true,
            TyS::Named(did, _) => self.cg.def_of(did).map_or(false, |d| d.kind == "class"),
            _ => false,
        }
    }

    pub fn if_stmt(&mut self, n: &'a ast::IfNode, _id: u32, want: Option<&Ty>, out_var: Option<&str>) {
        let cond = self.cond(&n.cond);
        self.emit(format!("if ({}) {{", cond));
        self.ind += 1;
        let then_ = &n.then_;
        self.block(Some(then_), want, out_var);
        self.ind -= 1;
        match &n.els {
            Some(ast::IfTail::Block(b)) => {
                self.emit("} else {".to_string());
                self.ind += 1;
                self.block(Some(b), want, out_var);
                self.ind -= 1;
                self.emit("}".to_string());
            }
            Some(ast::IfTail::If(inner)) => {
                self.emit("} else {".to_string());
                self.ind += 1;
                self.if_stmt(&inner.k, inner.id, want, out_var);
                self.ind -= 1;
                self.emit("}".to_string());
            }
            None => {
                self.emit("}".to_string());
            }
        }
    }

    fn if_stmt_stmt(&mut self, s: &'a ast::N<Stmt>) {
        let n = match &s.k {
            Stmt::If(n) => n,
            _ => unreachable!(),
        };
        self.if_stmt(n, s.id, None, None);
    }

    fn cond(&mut self, e: &'a ast::EPtr) -> String {
        let t = self.ty_or_int(e.id);
        if matches!(&*t, TyS::Nullable(_)) {
            let v = self.gen(e, None, false, false);
            return format!("{}.has", v);
        }
        self.gen(e, None, false, false)
    }

    fn return_stmt(&mut self, s: &'a ast::N<Stmt>) {
        let value = match &s.k {
            Stmt::Return { value } => value,
            _ => unreachable!(),
        };

        // ---------- 直接尾递归优化 (TCO) ----------
        // 若函数被标记为含尾递归，且本条 return 的值直接是对当前函数自身的调用，
        // 则不生成 `return`，而是将新参数值绑定到临时变量、赋回参数、continue 跳回 while(1) 开头。
        // 前提：无 try_stack（避免与 finally/错误展开交互）、无 defers（避免提前展开）。
        if self.has_tail_recursion
            && self.try_stack.is_empty()
            && self.defers.iter().all(|f| f.is_empty())
        {
            if let Some(v) = value {
                if let Some(args) = self.is_self_tail_call(v) {
                    self.emit_tail_recursion(args);
                    return;
                }
            }
        }

        let ret = self.f.ret.clone();
        // Phase 3 内存治理：统一"先求值落临时 → finally/defer → return"。
        // defers 会释放局部 string/array/map（StrFree/DropHelper），若返回值
        // 表达式仍引用它们（`return s` / `return a + b` / `return f(aAbs, bAbs)`
        // ——math_big bigAddAbs 返回空串即此因），必须先把值物化成临时：
        //   视图源局部（Path/Index/FieldAccess）深拷贝（copy 语义，登记表
        //   使重复释放安全）；move 类型源（array/map/class）置零转移所有权，
        //   defers 容空。原先 defers 在求值前展开，返回值读到的是已释放/
        //   已置零的局部。
        let saved: Option<String> = match value {
            Some(v) if !self.f.is_ref_return => {
                let vt = if self.f.is_async {
                    match &*ret {
                        TyS::Future(inner) => inner.clone(),
                        _ => ret.clone(),
                    }
                } else if matches!(&*ret, TyS::Void) {
                    t_int()
                } else {
                    ret.clone()
                };
                let vc = if matches!(&*ret, TyS::Void) {
                    self.gen(v, None, false, false)
                } else {
                    self.gen(v, Some(&ret), false, false)
                };
                let vc = if !self.is_move(v.id) {
                    self.container_elem_dup(&vt, v, &vc).unwrap_or(vc)
                } else {
                    vc
                };
                Some(self.declare(&vt, &vc))
            }
            Some(v) => {
                // ref 返回值：保存指针到临时变量（C 层为 T*）
                let ct = format!("{}*", self.cg.ct(&ret));
                let vc = format!("&{}", self.gen(v, None, false, false));
                let n = self.tmpn();
                self.emit(format!("{} {} = {};", ct, n, vc));
                Some(n)
            }
            None => None,
        };
        // move 返回（array/map/class 局部直接返回）：源变量置空，defers 容空，
        // 缓冲随返回值转移给调用方，无双重释放。
        if let Some(v) = value {
            if self.is_move(v.id) && matches!(&v.k, Expr::Path { .. }) {
                self.emit_zero(v, &ret);
            }
        }
        self.emit_finally_chain();
        self.emit_defers(None);
            if let Some(tmp) = saved {
            if self.f.is_ref_return {
                if !self.no_setjmp {
                    self.emit("ax_panic_pop();".to_string());
                }
                self.emit(format!("return {};", tmp));
            } else if self.is_main && ret != t_int() {
                if !self.no_setjmp {
                    self.emit("ax_panic_pop();".to_string());
                }
                self.emit(format!("return (int64_t)({});", tmp));
            } else if matches!(&*ret, TyS::Void) {
                self.emit(format!("(void)({});", tmp));
                if !self.no_setjmp {
                    self.emit("ax_panic_pop();".to_string());
                }
                self.emit("return;".to_string());
            } else if self.f.is_async {
                // P6-P2-T1 async 函数：将返回值包装为 Future<T> 堆句柄
                // C: { ax_future_<m>* __fut = malloc(sizeof(ax_future_<m>));
                //      __fut->state = -1; __fut->done = 1; __fut->result = tmp;
                //      return __fut; }
                // P3：若在 @arena(ar){} 块内，Future 句柄在 arena 内 bump 分配，
                // 由 arena_free 一次性回收，避免每次 async 返回触碰 malloc/free。
                let fut_ptr_ty = self.cg.ct(&ret); // ax_future_<m>*
                // 去掉末尾的 * 得到 struct 名：ax_future_<m>
                let fut_struct_name = fut_ptr_ty.strip_suffix('*').unwrap_or(&fut_ptr_ty);
                let inner_ty = match &*ret {
                    TyS::Future(t) => t.clone(),
                    _ => ret.clone(),
                };
                let result_ct = self.cg.ct(&inner_ty);
                let n = format!("__fut_{}", self.tmpn());
                if let Some(ar) = &self.current_arena {
                    self.emit(format!("{} {} = ({})ax_arena_alloc({}, sizeof({}));", fut_ptr_ty, n, fut_ptr_ty, ar, fut_struct_name));
                } else {
                    self.emit(format!("{} {} = ({})malloc(sizeof({}));", fut_ptr_ty, n, fut_ptr_ty, fut_struct_name));
                }
                self.emit(format!("{}->state = -1;", n));
                self.emit(format!("{}->done = 1;", n));
                self.emit(format!("{}->result = {};", n, tmp));
                if !self.no_setjmp {
                    self.emit("ax_panic_pop();".to_string());
                }
                self.emit(format!("return {};", n));
            } else {
                if !self.no_setjmp {
                    self.emit("ax_panic_pop();".to_string());
                }
                self.emit(format!("return {};", tmp));
            }
            return;
        }
        if value.is_none() {
            if self.f.is_async {
                // P6-P2-T1 async 函数无返回值：返回完成的 Future<Void>
                let fut_ptr_ty = self.cg.ct(&ret); // ax_future_void*
                let fut_struct_name = fut_ptr_ty.strip_suffix('*').unwrap_or(&fut_ptr_ty);
                let n = format!("__fut_{}", self.tmpn());
                if let Some(ar) = &self.current_arena {
                    self.emit(format!("{} {} = ({})ax_arena_alloc({}, sizeof({}));", fut_ptr_ty, n, fut_ptr_ty, ar, fut_struct_name));
                } else {
                    self.emit(format!("{} {} = ({})malloc(sizeof({}));", fut_ptr_ty, n, fut_ptr_ty, fut_struct_name));
                }
                self.emit(format!("{}->state = -1;", n));
                self.emit(format!("{}->done = 1;", n));
                if !self.no_setjmp {
                    self.emit("ax_panic_pop();".to_string());
                }
                self.emit(format!("return {};", n));
            } else if self.is_main {
                if !self.no_setjmp {
                    self.emit("ax_panic_pop();".to_string());
                }
                self.emit("return 0;".to_string());
            } else {
                if !self.no_setjmp {
                    self.emit("ax_panic_pop();".to_string());
                }
                self.emit("return;".to_string());
            }
            return;
        }
        let v = if self.f.is_ref_return {
            // ref 返回值：返回变量的地址（&value），不做类型强制转换
            format!("&{}", self.gen(value.as_ref().unwrap(), None, false, false))
        } else if !matches!(&*ret, TyS::Void) {
            self.gen(value.as_ref().unwrap(), Some(&ret), false, false)
        } else {
            self.gen(value.as_ref().unwrap(), None, false, false)
        };
        if self.f.is_ref_return {
            if !self.no_setjmp {
                self.emit("ax_panic_pop();".to_string());
            }
            self.emit(format!("return {};", v));
            return;
        }
        if self.is_main && ret != t_int() {
            if !self.no_setjmp {
                self.emit("ax_panic_pop();".to_string());
            }
            self.emit(format!("return (int64_t)({});", v));
            return;
        }
        if matches!(&*ret, TyS::Void) {
            self.emit(format!("(void)({});", v));
            if !self.no_setjmp {
                self.emit("ax_panic_pop();".to_string());
            }
            self.emit("return;".to_string());
            return;
        }
        if !self.no_setjmp {
            self.emit("ax_panic_pop();".to_string());
        }
        self.emit(format!("return {};", v));
    }

    /// ---------- 尾递归优化 (TCO) 辅助方法 ----------

    /// 检测块中是否存在对当前函数的直接尾递归调用。
    /// 仅处理最常见的情况：`return` 语句的值直接是 `self_name(args)`。
    fn detect_tail_recursion(&self, block: &'a ast::Block) -> bool {
        for sp in &block.stmts {
            if self.check_stmt_tail_recursion(sp) {
                return true;
            }
        }
        false
    }

    /// 检查单条语句是否包含直接尾递归。
    fn check_stmt_tail_recursion(&self, s: &'a ast::N<Stmt>) -> bool {
        match &s.k {
            Stmt::Return { value } => {
                if let Some(v) = value {
                    self.is_self_tail_call(v).is_some()
                } else {
                    false
                }
            }
            Stmt::If(n) => {
                if self.detect_tail_recursion(&n.then_) {
                    return true;
                }
                // 检查 else if 链
                let mut els = &n.els;
                loop {
                    match els {
                        Some(ast::IfTail::Block(b)) => {
                            if self.detect_tail_recursion(b) {
                                return true;
                            }
                            break;
                        }
                        Some(ast::IfTail::If(inner)) => {
                            if self.detect_tail_recursion(&inner.k.then_) {
                                return true;
                            }
                            els = &inner.k.els;
                        }
                        None => break,
                    }
                }
                false
            }
            Stmt::Block(b) => self.detect_tail_recursion(b),
            Stmt::While { body, .. } => self.detect_tail_recursion(body),
            Stmt::For { body, .. } => self.detect_tail_recursion(body),
            _ => false,
        }
    }

    /// 检查表达式是否是对当前函数的直接尾递归调用。
    /// 若是，返回调用的实参列表。
    fn is_self_tail_call(&self, e: &'a ast::EPtr) -> Option<&'a [ast::N<ast::Arg>]> {
        match &e.k {
            Expr::Call { callee, args } => {
                if let Expr::Path { segs, .. } = &callee.k {
                    if segs.len() == 1 && segs[0] == self.f.name {
                        if let Some(crate::sema::Res::Func(fid)) = self.res_of(callee.id) {
                            if self.cg.s.funcs[fid].name == self.f.name {
                                return Some(args);
                            }
                        }
                    }
                }
                None
            }
            _ => None,
        }
    }

    /// 为直接尾递归调用生成 C 代码：先计算所有新参数值（存入临时变量），
    /// 再将新值赋回参数变量，最后 `continue` 跳回 while(1) 循环开头。
    /// 两遍式确保新值表达式中的旧参数值不被提前覆盖。
    fn emit_tail_recursion(&mut self, args: &'a [ast::N<ast::Arg>]) {
        // 第一遍：计算所有新参数值，存入临时变量
        let mut bound: Vec<(String, Ty, Option<String>, String)> = Vec::new();
        for (i, arg) in args.iter().enumerate() {
            let (pname, pty, borrow) = self
                .f
                .params
                .get(i)
                .cloned()
                .unwrap_or_else(|| (String::new(), t_int(), None));
            let v = self.gen(&arg.k.expr, Some(&pty), false, false);
            let temp = self.declare(&pty, &v);
            bound.push((pname, pty, borrow, temp));
        }
        // 第二遍：将新值赋回参数
        for (pname, pty, borrow, temp) in &bound {
            match borrow.as_deref() {
                Some("mut") | Some("const") => {
                    // ref 参数：通过指针写入
                    let is_nullable = matches!(&**pty, TyS::Nullable(_));
                    if is_nullable {
                        self.emit(format!("(*{}).v = {};", self.pv(pname), temp));
                        self.emit(format!("(*{}).has = 1;", self.pv(pname)));
                    } else {
                        self.emit(format!("*{} = {};", self.pv(pname), temp));
                    }
                }
                _ => {
                    // 普通参数（按值传递）。Str 形参先守卫释放旧值（TCO 循环内
                    // 反复重绑，不释放则每轮泄漏一份缓冲）
                    if matches!(&**pty, TyS::Str) {
                        let pn = self.pv(pname);
                        self.param_guard_release(&pn);
                    }
                    self.emit(format!("{} = {};", self.pv(pname), temp));
                }
            }
        }
        self.emit("continue;".to_string());
    }

    // ---------- P1：叶子函数免 setjmp 检测 ----------

    /// 判断当前函数是否为纯叶子函数：函数体内不含任何函数调用（Call/MethodCall/SafeCall/New）。
    /// 纯叶子函数不会触发 `ax_panic_begin`（longjmp 式 panic），因此可安全跳过 setjmp；
    ///  panic 若发生，会由最近的带 setjmp 的祖先恢复点捕获。
    /// `throw`/`try` 使用常规返回/跳转（不涉及 longjmp），`ax_trap`（除零、越界）直接 exit，
    /// 都不依赖 setjmp，故无需保护。
    pub fn is_leaf_function(&self) -> bool {
        let body = match self.f.body {
            Some(b) => b,
            None => return true, // 无函数体（仅声明），视为无调用
        };
        !self.block_has_call(body)
    }

    /// 检查函数体中是否需要声明 ax_scope_ok 标志。
    /// 需要声明的情况：含 defer(ok|fail)、含 throw、或含 try/catch。
    pub fn needs_ax_scope_ok(block: &'a ast::Block) -> bool {
        Self::block_needs_ax_scope_ok(block)
    }

    fn block_needs_ax_scope_ok(block: &'a ast::Block) -> bool {
        for sp in &block.stmts {
            if Self::stmt_needs_ax_scope_ok(sp) {
                return true;
            }
        }
        false
    }

    fn stmt_needs_ax_scope_ok(s: &'a ast::N<ast::Stmt>) -> bool {
        match &s.k {
            ast::Stmt::Block(b) => Self::block_needs_ax_scope_ok(b),
            ast::Stmt::Defer { scope, .. } => {
                matches!(scope, ast::ScopeKind::Success | ast::ScopeKind::Failure)
            }
            ast::Stmt::Throw { .. } => true,
            ast::Stmt::TryCatch { .. } => true,
            ast::Stmt::If(n) => {
                Self::block_needs_ax_scope_ok(&n.then_)
                    || n.els.as_ref().map_or(false, |e| Self::if_tail_needs_ax_scope_ok(e))
            }
            ast::Stmt::For { body, .. } => Self::block_needs_ax_scope_ok(body),
            ast::Stmt::While { body, .. } => Self::block_needs_ax_scope_ok(body),
            ast::Stmt::Unsafe { body } => Self::block_needs_ax_scope_ok(body),
            ast::Stmt::Arena { body, .. } => Self::block_needs_ax_scope_ok(body),
            ast::Stmt::With { body, .. } => Self::block_needs_ax_scope_ok(body),
            _ => false,
        }
    }

    fn if_tail_needs_ax_scope_ok(tail: &'a ast::IfTail) -> bool {
        match tail {
            ast::IfTail::Block(b) => Self::block_needs_ax_scope_ok(b),
            ast::IfTail::If(inner) => {
                Self::block_needs_ax_scope_ok(&inner.k.then_)
                    || inner.k.els.as_ref().map_or(false, |e| Self::if_tail_needs_ax_scope_ok(e))
            }
        }
    }

    fn block_has_scope_defer(block: &'a ast::Block) -> bool {
        for sp in &block.stmts {
            if Self::stmt_has_scope_defer(sp) {
                return true;
            }
        }
        false
    }

    fn stmt_has_scope_defer(s: &'a ast::N<ast::Stmt>) -> bool {
        match &s.k {
            ast::Stmt::Block(b) => Self::block_has_scope_defer(b),
            ast::Stmt::Defer { scope, .. } => {
                matches!(scope, ast::ScopeKind::Success | ast::ScopeKind::Failure)
            }
            ast::Stmt::If(n) => {
                Self::block_has_scope_defer(&n.then_)
                    || n.els.as_ref().map_or(false, |e| Self::if_tail_has_scope_defer(e))
            }
            ast::Stmt::TryCatch(n) => {
                Self::block_has_scope_defer(&n.body)
                    || n.catches.iter().any(|c| Self::block_has_scope_defer(&c.body))
                    || n.finally.as_ref().map_or(false, |f| Self::block_has_scope_defer(f))
            }
            ast::Stmt::StaticIf { then_stmts, else_stmts, .. } => {
                then_stmts.iter().any(|sp| Self::stmt_has_scope_defer(sp))
                    || else_stmts.iter().any(|sp| Self::stmt_has_scope_defer(sp))
            }
            ast::Stmt::For { body, .. } => Self::block_has_scope_defer(body),
            ast::Stmt::While { body, .. } => Self::block_has_scope_defer(body),
            ast::Stmt::Unsafe { body } => Self::block_has_scope_defer(body),
            ast::Stmt::Arena { body, .. } => Self::block_has_scope_defer(body),
            ast::Stmt::With { body, .. } => Self::block_has_scope_defer(body),
            _ => false,
        }
    }

    fn if_tail_has_scope_defer(tail: &'a ast::IfTail) -> bool {
        match tail {
            ast::IfTail::Block(b) => Self::block_has_scope_defer(b),
            ast::IfTail::If(inner) => {
                Self::block_has_scope_defer(&inner.k.then_)
                    || inner.k.els.as_ref().map_or(false, |e| Self::if_tail_has_scope_defer(e))
            }
        }
    }

    fn block_has_call(&self, block: &'a ast::Block) -> bool {
        for sp in &block.stmts {
            if self.stmt_has_call(sp) {
                return true;
            }
        }
        false
    }

    fn stmt_has_call(&self, s: &'a ast::N<ast::Stmt>) -> bool {
        match &s.k {
            ast::Stmt::Block(b) => self.block_has_call(b),
            ast::Stmt::VarDecl { inits, .. } => {
                inits.iter().any(|e| self.expr_has_call(e))
            }
            ast::Stmt::VarTuple { init, .. } => self.expr_has_call(init),
            ast::Stmt::Const { init, .. } => self.expr_has_call(init),
            ast::Stmt::Simple { lhs, rhs, .. } => {
                self.expr_has_call(lhs)
                    || rhs.as_ref().map_or(false, |e| self.expr_has_call(e))
            }
            ast::Stmt::TupleAssign { lhs, rhs } => {
                lhs.iter().any(|e| self.expr_has_call(e))
                    || rhs.iter().any(|e| self.expr_has_call(e))
            }
            ast::Stmt::If(n) => {
                self.expr_has_call(&n.cond)
                    || self.block_has_call(&n.then_)
                    || self.if_tail_has_call(&n.els)
            }
            ast::Stmt::Match(n) => {
                self.expr_has_call(&n.scrutinee)
                    || n.arms.iter().any(|arm| self.expr_has_call(&arm.body))
            }
            ast::Stmt::Switch(n) => {
                n.scrutinee
                    .as_ref()
                    .map_or(false, |e| self.expr_has_call(e))
                    || n.arms.iter().any(|arm| self.switch_arm_has_call(arm))
            }
            ast::Stmt::For { kind, body, .. } => {
                self.for_kind_has_call(kind) || self.block_has_call(body)
            }
            ast::Stmt::While { cond, body, .. } => {
                self.expr_has_call(cond) || self.block_has_call(body)
            }
            ast::Stmt::Return { value } => {
                value.as_ref().map_or(false, |e| self.expr_has_call(e))
            }
            ast::Stmt::Throw { msg, .. } => self.expr_has_call(msg),
            ast::Stmt::TryCatch(n) => {
                self.block_has_call(&n.body)
                    || n.catches.iter().any(|c| self.block_has_call(&c.body))
                    || n.finally.as_ref().map_or(false, |f| self.block_has_call(f))
            }
            ast::Stmt::Defer { scope: _, call } => self.expr_has_call(call),
            ast::Stmt::Break { .. } | ast::Stmt::Continue { .. } => false,
            ast::Stmt::Unsafe { body } => self.block_has_call(body),
            ast::Stmt::Arena { body, .. } => self.block_has_call(body),
            ast::Stmt::With { expr, body, .. } => {
                self.expr_has_call(expr) || self.block_has_call(body)
            }
            ast::Stmt::Lock { expr, body } => {
                self.expr_has_call(expr) || self.block_has_call(body)
            }
            ast::Stmt::StaticAssert { cond, .. } => self.expr_has_call(cond),
            ast::Stmt::StaticIf { then_stmts, else_stmts, .. } => {
                then_stmts.iter().any(|sp| self.stmt_has_call(sp))
                    || else_stmts.iter().any(|sp| self.stmt_has_call(sp))
            }
            ast::Stmt::Go { call } => self.expr_has_call(call),
            ast::Stmt::ChanOp { lhs, rhs, .. } => {
                self.expr_has_call(lhs) || self.expr_has_call(rhs)
            }
            ast::Stmt::Select { cases, default } => {
                cases.iter().any(|c| {
                    self.expr_has_call(&c.lhs)
                        || self.expr_has_call(&c.rhs)
                        || self.block_has_call(&c.body)
                }) || default
                    .as_ref()
                    .map_or(false, |d| self.block_has_call(d))
            }
        }
    }

    /// tail 是 `&Option<IfTail>`（sema/ast 中 els 为 Option）。None 表示无 else 分支。
    fn if_tail_has_call(&self, tail: &'a Option<ast::IfTail>) -> bool {
        match tail {
            Some(t) => match t {
                ast::IfTail::Block(b) => self.block_has_call(b),
                ast::IfTail::If(inner) => {
                    self.expr_has_call(&inner.k.cond)
                        || self.block_has_call(&inner.k.then_)
                        || self.if_tail_has_call(&inner.k.els)
                }
            },
            None => false,
        }
    }

    fn switch_arm_has_call(&self, arm: &'a ast::SwitchArm) -> bool {
        self.block_has_call(&arm.body)
    }

    fn for_kind_has_call(&self, kind: &'a ast::ForKind) -> bool {
        match kind {
            ast::ForKind::Range { lo, hi, .. } => {
                self.expr_has_call(lo) || self.expr_has_call(hi)
            }
            ast::ForKind::Iter { iterable, .. } => self.expr_has_call(iterable),
            ast::ForKind::Kv { iterable, .. } => self.expr_has_call(iterable),
            ast::ForKind::CStyle { init, cond, step } => {
                let init_has_call = match init {
                    Some(ast::ForInit::Expr { expr }) => self.expr_has_call(expr),
                    Some(ast::ForInit::VarDecl { names: _, inits, .. }) => {
                        inits.iter().any(|e| self.expr_has_call(e))
                    }
                    None => false,
                };
                let cond_has_call = cond.iter().any(|e| self.expr_has_call(e));
                let step_has_call = match step {
                    Some(ast::ForStep::IncDec { lhs, .. }) => self.expr_has_call(lhs),
                    Some(ast::ForStep::Expr { expr }) => self.expr_has_call(expr),
                    None => false,
                };
                init_has_call || cond_has_call || step_has_call
            }
        }
    }

    fn expr_has_call(&self, e: &'a ast::EPtr) -> bool {
        match &e.k {
            ast::Expr::Call { .. }
            | ast::Expr::MethodCall { .. }
            | ast::Expr::SafeCall { .. }
            | ast::Expr::New { .. } => true,
            ast::Expr::IntLit { .. }
            | ast::Expr::FloatLit { .. }
            | ast::Expr::DecLit { .. }
            | ast::Expr::BoolLit { .. }
            | ast::Expr::NullLit
            | ast::Expr::Path { .. }
            | ast::Expr::This
            | ast::Expr::ScopeRes { .. }
            | ast::Expr::GlobalRef { .. } => false,
            ast::Expr::StrLit { parts } => parts.iter().any(|p| {
                if let ast::SPart::Interp { expr, .. } = p {
                    self.expr_has_call(expr)
                } else {
                    false
                }
            }),
            ast::Expr::TupleLit { elems } => elems.iter().any(|e| self.expr_has_call(e)),
            ast::Expr::ArrayLit { elems } => elems.iter().any(|e| self.expr_has_call(e)),
            ast::Expr::ArrayComp { elem, iter, cond, .. } => {
                self.expr_has_call(elem) || self.expr_has_call(iter) || cond.iter().any(|c| self.expr_has_call(c))
            }
            ast::Expr::BraceLit { pairs } => pairs.iter().any(|(_, v)| self.expr_has_call(v)),
            ast::Expr::FieldAccess { recv, .. }
            | ast::Expr::SafeAccess { recv, .. }
            | ast::Expr::Index { recv, .. } => self.expr_has_call(recv),
            ast::Expr::AddrOf { operand, .. } | ast::Expr::Deref { operand, .. } => {
                self.expr_has_call(operand)
            }
            ast::Expr::Unary { operand, .. } => self.expr_has_call(operand),
            ast::Expr::Binary { lhs, rhs, .. } => {
                self.expr_has_call(lhs) || self.expr_has_call(rhs)
            }
            ast::Expr::Ternary { cond, then_, els } => {
                self.expr_has_call(cond)
                    || self.expr_has_call(then_)
                    || self.expr_has_call(els)
            }
            ast::Expr::Coalesce { lhs, rhs } => {
                self.expr_has_call(lhs) || self.expr_has_call(rhs)
            }
            ast::Expr::Range { lo, hi, .. } => self.expr_has_call(lo) || self.expr_has_call(hi),
            ast::Expr::Try { inner } => self.expr_has_call(inner),
            ast::Expr::Await { inner } => self.expr_has_call(inner),
            ast::Expr::ChanRecv { chan } => self.expr_has_call(chan),
            ast::Expr::ChanSend { chan, value } => {
                self.expr_has_call(chan) || self.expr_has_call(value)
            }
            ast::Expr::StaticAssert { cond, .. } => self.expr_has_call(cond),
            ast::Expr::If(n) => {
                self.expr_has_call(&n.cond)
                    || self.block_has_call(&n.then_)
                    || self.if_tail_has_call(&n.els)
            }
            ast::Expr::Match(n) => {
                self.expr_has_call(&n.scrutinee)
                    || n.arms.iter().any(|arm| self.expr_has_call(&arm.body))
            }
            ast::Expr::AnonFunc { body, .. } => self.block_has_call(body),
            ast::Expr::BlockLit { body } => self.block_has_call(body),
            ast::Expr::InlineAsm { outputs, inputs, .. } => {
                outputs.iter().any(|o| self.expr_has_call(&o.expr))
                    || inputs.iter().any(|i| self.expr_has_call(&i.expr))
            }
            ast::Expr::AlignOf { expr, .. } | ast::Expr::SizeOf { expr, .. } => {
                expr.as_ref().map_or(false, |e| self.expr_has_call(e))
            }
            ast::Expr::OffsetOf { .. } => false,
            ast::Expr::IsType { expr, .. } => expr.as_ref().map_or(false, |e| self.expr_has_call(e)),
            ast::Expr::Stringify { target } => self.expr_has_call(target),
            ast::Expr::Concat { lhs, rhs } => {
                self.expr_has_call(lhs) || self.expr_has_call(rhs)
            }
        }
    }

    /// 按内→外生成各层 finally 的代码（`return` 离开函数时补跑）。
    /// 生成期间临时清空 try 栈 —— finally 里的 `throw` 属于外层，不该被本层 catch 接住。
    fn emit_finally_chain(&mut self) {
        if self.try_stack.is_empty() {
            return;
        }
        let fins: Vec<Option<&'a ast::Block>> =
            self.try_stack.iter().rev().map(|c| c.finally).collect();
        let saved = std::mem::take(&mut self.try_stack);
        for f in fins.into_iter().flatten() {
            self.block(Some(f), None, None);
        }
        self.try_stack = saved;
    }

    fn throw_stmt(&mut self, s: &'a ast::N<Stmt>) {
        let (variant, msg) = match &s.k {
            Stmt::Throw { variant, msg } => (variant, msg),
            _ => unreachable!(),
        };
        let code: u32 = err_kind_code(variant);
        let msg_c = self.gen(msg, Some(&t_string()), false, false);
        self.emit("{".to_string());
        self.ind += 1;
        // 抛错：标记当前路径为失败，使 defer(fail) 生效、defer(ok) 跳过
        self.emit("ax_scope_ok = false;".to_string());
        self.emit(format!("ax_err e_ = ax_err_new({}, {});", code, msg_c));
        if let Some((err_var, target, depth)) = self
            .try_stack
            .last()
            .map(|c| (c.err_var.clone(), c.target.clone(), c.defers_depth))
        {
            // 有就地捕获目标：把错误交给本块的 catch / finally，不离开函数
            self.emit_defers_from(depth);
            self.emit(format!("{} = e_;", err_var));
            self.emit(format!("goto {};", target));
        } else if self.is_main {
            self.emit_defers(None);
            self.emit("ax_write_stderr(e_.msg); ax_write_stderr(AX_S(\"\\n\"));".to_string());
            self.emit("return 1;".to_string());
        } else {
            self.emit_defers(None);
            let rt = self.f.ret.clone();
            let rtc = self.cg.ct(&rt);
            self.emit(format!("{} r_ = {{0}};", rtc));
            self.emit(format!("r_.tag = {}; r_.u.err = e_;", AX_FAIL));
            self.emit("return r_;".to_string());
        }
        self.ind -= 1;
        self.emit("}".to_string());
    }

    /// `try { } catch (error e) { } catch (error.NotFound e) { } finally { }`
    ///
    /// 生成形态（`ax_err` 的 `code == 0` 表示"无错"）：
    ///
    /// ```c
    /// { ax_err t_err_N = {0};
    ///   <try 体，throw/展开失败 → t_err_N = e; goto L_C_N;>
    /// L_C_N:;
    ///   if (t_err_N.code == 1) { t_err_N.code = 0; <catch1> goto L_F_N; }
    ///   else if (t_err_N.code != 0) { t_err_N.code = 0; <catch2> goto L_F_N; }
    /// L_F_N:;
    ///   <finally>
    ///   if (t_err_N.code != 0) { <向外传播> }
    /// }
    /// ```
    fn try_catch_stmt(&mut self, s: &'a ast::N<Stmt>) {
        let n = match &s.k {
            Stmt::TryCatch(n) => n,
            _ => unreachable!(),
        };
        let id = self.try_seq;
        self.try_seq += 1;
        let err_var = format!("t_err_{}", id);
        let catch_label = format!("L_catch_{}", id);
        let fin_label = format!("L_fin_{}", id);
        let depth = self.defers.len();

        self.emit("{".to_string());
        self.ind += 1;
        self.emit(format!("ax_err {} = {{0}};", err_var));

        self.try_stack.push(TryCtx {
            err_var: err_var.clone(),
            target: catch_label.clone(),
            defers_depth: depth,
            finally: n.finally.as_ref(),
        });
        self.block(Some(&n.body), None, None);
        self.try_stack.pop();

        // label 只为 goto 存在；try 体里没有跳转时它会"定义未使用"
        self.emit(format!("{}:;", catch_label));
        for (i, c) in n.catches.iter().enumerate() {
            let cond = match &c.variant {
                Some(v) => format!("{}.code == {}", err_var, err_kind_code(v)),
                None => format!("{}.code != 0", err_var),
            };
            let kw = if i == 0 { "if" } else { "else if" };
            self.emit(format!("{} ({}) {{", kw, cond));
            self.ind += 1;
            self.emit(format!("{}.code = 0;", err_var));
            let vt = self.cg.ct(&t_error());
            let vn = self.cg.lv(&c.name);
            self.emit(format!("{} {} = {};", vt, vn, err_var));
            self.emit(format!("(void){};", vn));
            self.try_stack.push(TryCtx {
                err_var: err_var.clone(),
                target: fin_label.clone(),
                defers_depth: depth,
                finally: n.finally.as_ref(),
            });
            self.block(Some(&c.body), None, None);
            self.try_stack.pop();
            // catch 已捕获错误：标记恢复成功，使后续 defer(ok) 生效
            self.emit("ax_scope_ok = true;".to_string());
            self.emit(format!("goto {};", fin_label));
            self.ind -= 1;
            self.emit("}".to_string());
        }

        self.emit(format!("{}:;", fin_label));
        // finally 里的 throw 走外层上下文（本层已经收尾）
        if let Some(f) = &n.finally {
            self.block(Some(f), None, None);
        }

        // 没有 catch 接住（或 catch 里又抛）→ 交给外层 try 或调用方。
        // 只写 finally 的块也必须生成这段：错误在这里"过一手"但不能被吞掉。
        self.emit(format!("if ({}.code != 0) {{", err_var));
        self.ind += 1;
        self.emit_rethrow(&err_var, depth);
        self.ind -= 1;
        self.emit("}".to_string());
        // 只写 finally 不写 catch 时，错误槽没有读者，显式消掉 -Wunused-variable
        self.emit(format!("(void){};", err_var));
        self.ind -= 1;
        self.emit("}".to_string());
    }

    /// 把 `err_var` 里的错误交给上一层：外层 `try` 存在就转给它，
    /// 否则按原路径离开函数（main 打印并退出 1，其余返回 `fail`）。
    fn emit_rethrow(&mut self, err_var: &str, depth: usize) {
        let ev = err_var.to_string();
        if let Some((outer_err, outer_target)) = self
            .try_stack
            .last()
            .map(|c| (c.err_var.clone(), c.target.clone()))
        {
            // 仍在函数内，外层 defer 不展开（它自己的出口会处理）
            self.emit(format!("{} = {};", outer_err, ev));
            self.emit(format!("goto {};", outer_target));
            return;
        }
        self.emit_defers(Some(depth.min(self.defers.len())));
        if self.is_main {
            self.emit(format!("ax_write_stderr({}.msg);", ev));
            self.emit("ax_write_stderr(AX_S(\"\\n\"));".to_string());
            self.emit("return 1;".to_string());
        } else {
            let rt = self.f.ret.clone();
            // 仅当返回类型为 result<T> 时才能将错误包装为返回值；
            // 否则（基本类型、结构体等）无法包装，改为打印错误并返回 1。
            if matches!(&*rt, TyS::Result(_)) {
                let rtc = self.cg.ct(&rt);
                self.emit(format!("{} r_ = {{0}};", rtc));
                self.emit(format!("r_.tag = {}; r_.u.err = {};", AX_FAIL, ev));
                self.emit("return r_;".to_string());
            } else {
                // 返回类型不是 result<T>，不能包装错误为返回值；也不能 `return 1`
                // （返回类型可能是 ax_str 等结构体）。ax_trap 是 _Noreturn，直接中止。
                self.emit(format!(
                    "ax_trap(1, {}, 0, 0, \"%s\", (const char*)ax_str_data({}.msg));",
                    cstr(&self.cg.path), ev
                ));
            }
        }
    }

    pub fn emit_defers(&mut self, upto: Option<usize>) {
        let n = self.defers.len();
        let end = upto.unwrap_or(n);
        let frames: Vec<Vec<DeferAction<'a>>> = self.defers[..end].to_vec();
        for frame in frames.iter().rev() {
            for act in frame.iter().rev() {
                self.emit_defer_action(act);
            }
        }
    }

    /// 只展开 `from` 之后（块内）的 defer，块的正常出口会自己展开自己那层。
    pub fn emit_defers_from(&mut self, from: usize) {
        let n = self.defers.len();
        let start = from.min(n);
        let frames: Vec<Vec<DeferAction<'a>>> = self.defers[start..].to_vec();
        for frame in frames.iter().rev() {
            for act in frame.iter().rev() {
                self.emit_defer_action(act);
            }
        }
    }

    pub(super) fn emit_defer_action(&mut self, a: &DeferAction<'a>) {
        match a {
            DeferAction::Call { call, scope } => self.emit_defer_call_with_scope(call, scope),
            DeferAction::StrFree(v) => {
                self.emit(format!("ax_str_free(&{});", v));
            }
            DeferAction::DropHelper(h, v) => {
                self.emit(format!("{}(&{});", h, v));
            }
            DeferAction::ParamGuard { name, init } => {
                self.emit(format!(
                    "if (ax_str_data({0}) != NULL && ax_str_data({0}) != {1}) {{ ax_str_free(&({0})); }}",
                    name, init
                ));
            }
        }
    }

    fn emit_defer_call_with_scope(&mut self, call: &'a ast::EPtr, scope: &ast::ScopeKind) {
        let v = self.gen(call, None, false, true);
        if v.is_empty() || v == "0" {
            return;
        }
        match scope {
            ast::ScopeKind::Exit => {
                // 传统 defer：作用域退出时总是执行
                self.emit(format!("(void)({});", v));
            }
            ast::ScopeKind::Success => {
                // defer(ok)：仅在成功路径（未抛错）执行；条件表达式包在调用内部
                self.emit(format!("if (ax_scope_ok) {{ (void)({}); }}", v));
            }
            ast::ScopeKind::Failure => {
                // defer(fail)：仅在失败路径（抛错）执行；条件表达式包在调用内部
                self.emit(format!("if (!ax_scope_ok) {{ (void)({}); }}", v));
            }
        }
    }

    fn break_stmt(&mut self, s: &'a ast::N<Stmt>, is_break: bool) {
        let label = match &s.k {
            Stmt::Break { label } | Stmt::Continue { label } => label.clone(),
            _ => unreachable!(),
        };
        // 找到目标循环帧
        let mut target: Option<usize> = None;
        for i in (0..self.loop_labels.len()).rev() {
            if label.is_none() || self.loop_labels[i].0 == label {
                target = Some(i);
                break;
            }
        }
        let target = match target {
            Some(t) => t,
            None => {
                self.emit("/* break outside loop */".to_string());
                return;
            }
        };
        let frame_depth = self.loop_labels[target].1;
        let lab = self.loop_labels[target].2.clone();
        // break/continue 跳出本层循环：只展开循环入口**之后**创建的帧
        // （循环体块帧及其内部块帧的局部清理）；函数作用域帧（frame 0 及
        // 循环外的块帧）不展开——它们由函数正常出口/return 处理。
        // 旧实现 emit_defers(Some(depth+1)) 展开的是 [0..depth+1)（外层帧），
        // 方向反了：continue 会把函数级 string/array/map 局部提前 drop
        // （path.clean 的 parts 被清零后 parts[1] 越界，Phase 2/3 落地后爆发）。
        self.emit_defers_from(frame_depth);
        self.emit(format!(
            "goto {};",
            if is_break {
                format!("{}_brk", lab)
            } else {
                format!("{}_cont", lab)
            }
        ));
    }

    fn for_stmt(&mut self, s: &'a ast::N<Stmt>) {
        let (label, kind, body) = match &s.k {
            Stmt::For { label, kind, body } => (label.clone(), kind, body),
            _ => unreachable!(),
        };
        match kind {
            ast::ForKind::Range {
                var,
                lo,
                hi,
                inclusive,
                step,
            } => {
                let lo_c = self.gen(lo, Some(&t_int()), false, false);
                let hi_c = self.gen(hi, Some(&t_int()), false, false);
                self.emit("{".to_string());
                self.ind += 1;
                let liv = self.declare(&t_int(), &lo_c);
                let hiv = self.declare(&t_int(), &hi_c);
                let v = self.lv(var);
                self.emit(format!("int64_t {} = {};", v, liv));
                let lab = self.tmpn();
                // 步长：显式 .step(N) 时求值一次缓存到临时变量，避免重复求值。
                // 缺省 step 为 0：循环变量不会自动递增，循环体内若不手动写 i++ 则死循环（用户责任）。
                // 写了 i++ 则 i 递增，条件最终为假，正常退出。
                // 若同时写了 .step(N) 和 i++，则两者累加。
                let step_c = match step.as_ref() {
                    Some(e) => self.gen(e, Some(&t_int()), false, false),
                    None => "0".to_string(),
                };
                let stepv = self.declare(&t_int(), &step_c);
                // 条件运算符：正步长用 <= / <；若步长为负，改用 >= / > 以支持反向遍历。
                // step 缺省（None）时，stepv = 0，使用正步长条件；步进为 0 导致 i 不自增，
                // 循环体内不写 i++ 则死循环（用户责任）；写了 i++ 则 i 递增，正常退出。
                let (op_pos, op_neg) = if *inclusive { ("<=", ">=") } else { ("<", ">") };
                let cond = match step {
                    None => format!("{} {} {}", v, op_pos, hiv),
                    Some(_) => format!("({} > 0 ? {} {} {} : {} {} {})", stepv, v, op_pos, hiv, v, op_neg, hiv),
                };
                self.emit(format!("for (; {}; {} = {} + {}) {{", cond, v, v, stepv));
                self.loop_labels
                    .push((label.clone(), self.defers.len(), lab.clone()));
                self.ind += 1;
                self.block(Some(body), None, None);
                self.emit(format!("{}_cont: ;", lab));
                self.ind -= 1;
                self.emit("}".to_string());
                self.loop_labels.pop();
                self.emit(format!("{}_brk: ;", lab));
                self.ind -= 1;
                self.emit("}".to_string());
            }
            ast::ForKind::CStyle { init, cond, step } => {
                // init：在循环块之外执行。支持表达式或变量声明（Go `i := 0`、C `int i = 0`、ax `var i = 0`）
                if let Some(init) = init {
                    match init {
                        ast::ForInit::Expr { expr } => {
                            // 表达式形式的 init（如 `j`、`i = 0`），直接生成表达式语句
                            let init_c = self.gen(expr, None, false, false);
                            self.emit(format!("{};", init_c));
                        }
                        ast::ForInit::VarDecl { explicit_ty: _, is_var: _, names, inits } => {
                            for (i, name) in names.iter().enumerate() {
                                // 从符号表查找已解析的类型（sema 已在检查阶段完成类型解析）
                                let var_ty = self.cg.s.lookup_var(name)
                                    .map(|v| v.borrow().ty.clone())
                                    .unwrap_or_else(|| t_int());
                                let ct = self.cg.ct(&var_ty);
                                let init_c = if i < inits.len() {
                                    self.gen(&inits[i], None, false, false)
                                } else {
                                    "0".to_string()
                                };
                                let c_name = self.lv(name);
                                self.emit(format!("{} {} = {};", ct, c_name, init_c));
                            }
                        }
                    }
                }
                let lab = self.tmpn();
                let lab_head = format!("{}_head", lab);
                let lab_cont = format!("{}_cont", lab);
                let lab_brk = format!("{}_brk", lab);
                // 循环块：block() 自身会生成 { ... }
                self.emit(format!("{}:;", lab_head));
                // cond 检查（可选，省略表示死循环）
                if let Some(cond_expr) = cond {
                    let cond_c = self.cond(cond_expr);
                    let cond_tmp = self.tmpn();
                    self.emit(format!("int64_t {} = ({});", cond_tmp, cond_c));
                    self.emit(format!("if (!({})) goto {};", cond_tmp, lab_brk));
                }
                self.loop_labels
                    .push((label.clone(), self.defers.len(), lab.clone()));
                self.ind += 1;
                self.block(Some(body), None, None);
                // continue 跳到这里：执行 step 后回到条件检查
                self.emit(format!("{}:;", lab_cont));
                if let Some(step) = step {
                    match step {
                        ast::ForStep::IncDec { lhs, op } => {
                            // i++ → i = i + 1；i-- → i = i - 1
                            let lhs_c = self.gen(lhs, None, false, false);
                            let delta = if op == "++" { " + 1" } else { " - 1" };
                            self.emit(format!("{} = {} {};", lhs_c, lhs_c, delta));
                        }
                        ast::ForStep::Expr { expr } => {
                            // 普通表达式作为 step（如 `i = i + 1`）
                            let step_c = self.gen(expr, None, false, false);
                            self.emit(format!("{};", step_c));
                        }
                    }
                }
                self.emit(format!("goto {};", lab_head));
                // lab_brk 标签在块内（block 生成的 } 之后，但在当前作用域内）
                self.emit(format!("{}:;", lab_brk));
                self.ind -= 1;
                self.loop_labels.pop();
            }
            ast::ForKind::Iter { var, iterable } => {
                let it = iterable;
                let ty = self.ty_or_int(it.id);
                self.emit("{".to_string());
                self.ind += 1;
                if let TyS::Str = &*ty {
                    let itc = self.gen(it, None, false, false);
                    let arr_ty = t_array(t_string(), None);
                    let arr = self.str_chars(&itc);
                    let arr = self.declare(&arr_ty, &arr);
                    let v = self.lv(var);
                    self.emit(format!("int64_t {}_i = 0;", v));
                    self.emit(format!("for (; {0}_i < {1}.len; {0}_i++) {{", v, arr));
                    self.ind += 1;
                    self.emit(format!(
                        "ax_str {} = ((ax_str*){}.data)[{}_i];",
                        v, arr, v
                    ));
                    let lab = self.tmpn();
                    self.loop_labels
                        .push((label.clone(), self.defers.len(), lab.clone()));
                    self.block(Some(body), None, None);
                self.emit(format!("{}_cont: ;", lab));
                    self.loop_labels.pop();
                    self.ind -= 1;
                    self.emit("}".to_string());
                self.emit(format!("{}_brk: ;", lab));
                    self.ind -= 1;
                    self.emit("}".to_string());
                    return;
                }
                if let TyS::Map(..) = &*ty {
                    let m = self.hoist(it, &ty);
                    let (kt, _vt) = match &*ty {
                        TyS::Map(k, v) => (k.clone(), v.clone()),
                        _ => unreachable!(),
                    };
                    let v = self.lv(var);
                    self.emit(format!("int64_t {}_i = 0;", v));
                    self.emit(format!("for (; {0}_i < {1}.len; {0}_i++) {{", v, m));
                    self.ind += 1;
                    let ktc = self.cg.ct(&kt);
                    self.emit(format!(
                        "{0} {1} = *({0}*){2}.entries[{1}_i].k;",
                        ktc, v, m
                    ));
                    let lab = self.tmpn();
                    self.loop_labels
                        .push((label.clone(), self.defers.len(), lab.clone()));
                    self.block(Some(body), None, None);
                self.emit(format!("{}_cont: ;", lab));
                    self.loop_labels.pop();
                    self.ind -= 1;
                    self.emit("}".to_string());
                self.emit(format!("{}_brk: ;", lab));
                    self.ind -= 1;
                    self.emit("}".to_string());
                    return;
                }
                // 数组
                let a = self.hoist(it, &ty);
                let (et, fixed) = match &*ty {
                    TyS::Array(e, l) => (e.clone(), *l),
                    _ => (t_int(), None),
                };
                let v = self.lv(var);
                self.emit(format!("int64_t {}_i = 0;", v));
                // 定长数组的长度在类型里，没有 .len 字段；变长数组才取运行时长度
                let hi = match fixed {
                    Some(n) => format!("{}", n),
                    None => format!("{}.len", a),
                };
                self.emit(format!("for (; {0}_i < {1}; {0}_i++) {{", v, hi));
                self.ind += 1;
                let etc = self.cg.ct(&et);
                if fixed.is_some() {
                    self.emit(format!("{} {} = {}.v[{}_i];", etc, v, a, v));
                } else {
                    self.emit(format!(
                        "{0} {1} = (({0}*){2}.data)[{1}_i];",
                        etc, v, a
                    ));
                }
                let lab = self.tmpn();
                self.loop_labels
                    .push((label.clone(), self.defers.len(), lab.clone()));
                self.block(Some(body), None, None);
                self.emit(format!("{}_cont: ;", lab));
                self.loop_labels.pop();
                self.ind -= 1;
                self.emit("}".to_string());
                self.emit(format!("{}_brk: ;", lab));
                self.ind -= 1;
                self.emit("}".to_string());
            }
            ast::ForKind::Kv {
                var,
                var2,
                iterable,
            } => {
                let it = iterable;
                let ty = self.ty_or_int(it.id);
                self.emit("{".to_string());
                self.ind += 1;
                let (kt, vt, is_arr, fixed_len) = match &*ty {
                    TyS::Map(k, v) => (k.clone(), v.clone(), false, None),
                    TyS::Array(e, l) => (t_int(), e.clone(), true, *l),
                    _ => (t_int(), t_int(), false, None),
                };
                let m = self.hoist(it, &ty);
                let v = self.lv(var);
                let v2 = self.lv(var2);
                self.emit(format!("int64_t {}_i = 0;", v));
                if is_arr {
                    let hi = match fixed_len {
                        Some(n) => format!("{}", n),
                        None => format!("{}.len", m),
                    };
                    self.emit(format!("for (; {0}_i < {1}; {0}_i++) {{", v, hi));
                } else {
                    self.emit(format!("for (; {0}_i < {1}.len; {0}_i++) {{", v, m));
                }
                self.ind += 1;
                let ktc = self.cg.ct(&kt);
                let vtc = self.cg.ct(&vt);
                if is_arr {
                    // 数组：索引即循环计数器，值从 .data / .v 中读取
                    self.emit(format!("{} {} = {}_i;", ktc, v, v));
                    if fixed_len.is_some() {
                        self.emit(format!("{0} {1} = {2}.v[{3}_i];", vtc, v2, m, v));
                    } else {
                        self.emit(format!("{0} {1} = (({0}*){2}.data)[{3}_i];", vtc, v2, m, v));
                    }
                } else {
                    self.emit(format!("{0} {1} = *({0}*){2}.entries[{1}_i].k;", ktc, v, m));
                    self.emit(format!("{0} {1} = *({0}*){2}.entries[{3}_i].v;", vtc, v2, m, v));
                }
                self.emit(format!("(void){};", v2));
                let lab = self.tmpn();
                self.loop_labels
                    .push((label.clone(), self.defers.len(), lab.clone()));
                self.block(Some(body), None, None);
                self.emit(format!("{}_cont: ;", lab));
                self.loop_labels.pop();
                self.ind -= 1;
                self.emit("}".to_string());
                self.emit(format!("{}_brk: ;", lab));
                self.ind -= 1;
                self.emit("}".to_string());
            }
        }
    }

    /// while 循环：前测条件 `while (cond) { body }`。
    /// continue 跳到 `_cont` 后落到 `}`，再重新判断条件；break 跳到 `_brk` 退出循环。
    /// `while` 节点本身不携带标签，因此只承接 unlabeled break/continue。
    ///
    /// 结构上必须把条件求值放进循环体：`cond()` 对复杂子表达式（数组/字符串/map
    /// 元素读取等）会先 emit 临时再引用（如 `tN = v_i; ... ax_arr_at(..., tN)`)。
    /// 若临时落在 `while (...)` 之外，下标等求值结果会被快照成循环入口时的旧值，
    /// 循环体内对下标变量的更新不生效（历史 bug：`while r[i] == 0` 永远读 r[0]）。
    /// 改写为 `while (1) { <cond temps>; if (!(cond)) goto brk; <body>; cont: ; }`
    /// 后，每轮迭代都重新求值。
    fn while_stmt(&mut self, s: &'a ast::N<Stmt>) {
        let (cond, body) = match &s.k {
            Stmt::While { cond, body, .. } => (cond, body),
            _ => unreachable!(),
        };

        // 普通条件循环：`while cond { ... }` 或 `for cond {}`
        // 不再对 `for i < expr` / `for i <= expr` 做自动计数器代码生成。
        self.emit("while (1) {".to_string());
        let lab = self.tmpn();
        // 为条件表达式压入 defer 帧，收集条件中产生的临时变量（如 at() 返回的
        // string?）。条件求值后立即物化为布尔临时、释放该帧，再分支；这样
        // break/continue/条件为假 的路径都不会跳过条件临时的 drop。
        // 循环体自身的帧由 block() 在出口时展开；break/continue 通过
        // emit_defers_from(loop_labels depth) 展开尚未弹出的体帧。
        self.defers.push(Vec::new());
        let cond_frame_depth = self.defers.len() - 1;
        self.loop_labels
            .push((None, cond_frame_depth, lab.clone()));
        self.ind += 1;
        let cond_c = self.cond(cond);
        // 将条件结果物化为布尔临时，以便在释放条件帧（连同其中的条件临时）
        // 后仍可据此分支，避免条件临时超出作用域或被 goto 跳过。
        let cond_tmp = self.tmpn();
        self.emit(format!("int64_t {} = ({});", cond_tmp, cond_c));
        // 释放条件帧：条件临时（如 at() 的 string?）在此 drop，不随循环迭代累积。
        let cond_frame = self.defers.pop().unwrap();
        for act in cond_frame.iter().rev() {
            self.emit_defer_action(&act);
        }
        self.emit(format!("if (!({})) goto {}_brk;", cond_tmp, lab));
        self.block(Some(body), None, None);
        // continue 跳到这里：回到 while(1) 顶部重新求值条件
        self.emit(format!("{}_cont: ;", lab));
        self.ind -= 1;
        self.emit("}".to_string());
        self.loop_labels.pop();
        self.emit(format!("{}_brk: ;", lab));
    }

    /// `unsafe { ... }`：不安全块，在 C 层直接展开块内容（C 本身即不安全）。
    fn unsafe_stmt(&mut self, s: &'a ast::N<Stmt>) {
        let body = match &s.k {
            Stmt::Unsafe { body } => body,
            _ => unreachable!(),
        };
        self.block(Some(body), None, None);
    }

    /// `go f(arg)`：Go 风格协程启动语句。生成
    /// `ax_thread_create((ax_thread_fn)f, (void*)(int64_t)arg);`，
    /// 在新线程中执行 f(arg)，不等待结果（fire-and-forget）。
    /// `f` 必须是函数调用（sema 已校验），返回值被丢弃。无实参时传 NULL。
    fn go_stmt(&mut self, s: &'a ast::N<Stmt>, call: &'a ast::EPtr) {
        let (callee, args) = match &call.k {
            ast::Expr::Call { callee, args } => {
                // 优先从 Call 节点的语义槽取函数 fid（check_call 已在 sl(e.id).func 中存储），
                // 避免直接 gen(Path) 因 res_of 为 None 而回落到变量名生成。
                let callee_code = if let Some(fid) = self.cg.slot(&call.id).and_then(|sl| sl.func) {
                    self.cg.fn_name_idx(fid)
                } else {
                    // 回落：直接 gen callee 表达式（应为函数 Path）
                    self.gen(callee, None, false, false)
                };
                (callee_code, args.as_slice())
            }
            ast::Expr::MethodCall { recv, name, .. } => {
                // 方法调用：生成 recv.method 的函数指针表达式
                let recv_code = self.gen(recv, None, false, false);
                (format!("({}).{}", recv_code, name), &[] as &[ast::N<ast::Arg>])
            }
            _ => {
                // sema 已在 check_go 中报错，这里生成占位避免崩溃
                self.emit("/* go: 非函数调用（已由 sema 报错） */".to_string());
                return;
            }
        };

        // 第一个实参作为线程入口的 void* 上下文；无实参则传 NULL。
        // 非标量实参（句柄/对象/数组/map）按地址传入，标量按 (void*)(int64_t) 传入，
        // 与 rtc 线程 trampoline 的 unpack 约定一致（见 axrt_sync.c ax_thread_proc）。
        let av = if args.is_empty() {
            "NULL".to_string()
        } else {
            let arg_ty = self.cg.s.ty_of(args[0].k.expr.id);
            let av = self.gen(&args[0].k.expr, None, false, false);
            let needs_addr = arg_ty.as_ref().map_or(false, |t| {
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

        self.emit(format!("ax_thread_create((ax_thread_fn){}, {});", callee, av));
    }

    /// `lhs <- rhs`：通道收发语句。
    ///   lhs 为 Channel → 发送 rhs 进通道（`ch <- v`）；
    ///   rhs 为 Channel → 从通道接收 int 并赋给 lhs（`v <- ch`）。
    fn chanop_stmt(&mut self, s: &'a ast::N<Stmt>, op: &str, lhs: &'a ast::EPtr, rhs: &'a ast::EPtr) {
        let lt = self.ty_or_int(lhs.id);
        let rt = self.ty_or_int(rhs.id);
        match (&*lt, &*rt) {
            (TyS::Named(DefId::Name("Channel"), _), _) => {
                // 发送：ch <- v，rhs 必须是 int（sema 已 coerce）
                let ch = self.gen(lhs, None, false, false);
                let v = self.gen(rhs, Some(&t_int()), false, false);
                self.emit(format!("ax_channel_send(&{}, {});", ch, v));
            }
            (_, TyS::Named(DefId::Name("Channel"), _)) => {
                // 接收：v <- ch，结果为 int，赋给 lhs 左值
                let ch = self.gen(rhs, None, false, false);
                let (lv, _) = self.lvalue_expr(lhs);
                self.emit(format!("{} = ax_channel_receive(&{});", lv, ch));
            }
            _ => {
                // sema 已在 check_chanop 中报错，这里生成占位
                self.emit("/* chanop: 一侧必须是 Channel（已由 sema 报错） */".to_string());
            }
        }
    }

    /// `select { case ...; default: ... }`：Go 风格通道多路复用。
    /// 生成 C：先把所有分支的 channel 与发送值求值进临时数组（Go 语义：所有
    /// channel 表达式先求值），再调用 ax_channel_select 多路复用；被选中的
    /// recv 分支把收到的值赋给 lhs 左值，再执行对应块体；无就绪且有 default
    /// 则执行 default，否则阻塞直到有分支就绪。
    fn select_stmt(
        &mut self,
        s: &'a ast::N<Stmt>,
        cases: &'a [ast::SelectCase],
        default: &'a Option<ast::Block>,
    ) {
        let n = cases.len();
        if n == 0 {
            // 无 case：只有 default 可执行，否则空语句
            if let Some(d) = default {
                self.block(Some(d), None, None);
            }
            return;
        }

        // 1. 逐个分支求出 channel 与发送值（Go 语义：所有 channel 表达式先求值）；
        //    接收分支预先声明一个 int64_t 接收输出量，用于在被选中后赋给 lhs。
        //    所有临时变量带 stmt id 后缀，避免同一函数内多个 select 重名。
        let mut is_send: Vec<bool> = Vec::with_capacity(n);
        let mut ch_code: Vec<String> = Vec::with_capacity(n);
        let mut val_code: Vec<String> = Vec::with_capacity(n);
        let mut out_code: Vec<String> = Vec::with_capacity(n); // 发送分支填 "NULL"

        let sfx = s.id;
        // 接收输出数组：每个分支一个 int64_t 槽（发送分支未用）
        self.emit(format!(
            "int64_t _sel_out_{}[{}] = {{ {} }};",
            sfx,
            n,
            (0..n).map(|_| "0").collect::<Vec<_>>().join(", ")
        ));

        for (i, c) in cases.iter().enumerate() {
            let lt = self.ty_or_int(c.lhs.id);
            let rt = self.ty_or_int(c.rhs.id);
            let send = matches!(&*lt, TyS::Named(DefId::Name("Channel"), _));
            is_send.push(send);
            let ch = if send {
                self.gen(&c.lhs, None, false, false)
            } else {
                self.gen(&c.rhs, None, false, false)
            };
            ch_code.push(format!("&{}", ch));
            if send {
                let v = self.gen(&c.rhs, Some(&t_int()), false, false);
                val_code.push(v);
                out_code.push("NULL".to_string());
            } else {
                val_code.push("0".to_string());
                out_code.push(format!("&_sel_out_{}[{}]", sfx, i));
            }
        }

        // 2. ax_channel_sel 描述符数组
        let entries: Vec<String> = (0..n)
            .map(|i| {
                format!(
                    "{{ {}, {}, {}, {} }}",
                    ch_code[i],
                    val_code[i],
                    out_code[i],
                    if is_send[i] { "1" } else { "0" }
                )
            })
            .collect();
        self.emit(format!(
            "ax_channel_sel _sel_sels_{}[{}] = {{ {} }};",
            sfx,
            n,
            entries.join(", ")
        ));

        let blocking = default.is_none();
        self.emit(format!(
            "int _sel_chosen_{} = ax_channel_select(_sel_sels_{}, {}, {});",
            sfx,
            sfx,
            n,
            if blocking { 1 } else { 0 }
        ));

        // 3. 按选中结果执行：无就绪且有 default → default；否则执行选中分支。
        self.emit(format!("if (_sel_chosen_{} < 0) {{", sfx));
        self.ind += 1;
        if let Some(d) = default {
            self.block(Some(d), None, None);
        }
        self.ind -= 1;
        self.emit("}".to_string());

        for (i, c) in cases.iter().enumerate() {
            let send = is_send[i];
            self.emit(format!("else if (_sel_chosen_{} == {}) {{", sfx, i));
            self.ind += 1;
            if !send {
                // 接收：把收到的值赋给 lhs 左值，再执行块体
                let (lv, _) = self.lvalue_expr(&c.lhs);
                self.emit(format!("{} = _sel_out_{}[{}];", lv, sfx, i));
            }
            self.block(Some(&c.body), None, None);
            self.ind -= 1;
            self.emit("}".to_string());
        }
    }
}

/// `error` 变体在运行时 `ax_err.kind` 里的编号（与 `ax_err_new` 的调用点一致）。
pub fn err_kind_code(variant: &str) -> u32 {
    match variant {
        "NotFound" => 1,
        "Invalid" => 2,
        "Money" => 3,
        "IO" => 4,
        _ => 2,
    }
}
