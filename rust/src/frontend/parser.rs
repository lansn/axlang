//! 语法分析（规格书 §4，G-1…G-16）。
//!
//! 两个换行入口的分工（语句终止规则 G-2/G-4 的关键）：
//!   nl()          —— 纯跳过 NEWLINE（G-4 的插入点）
//!   expect_term() —— 必须有一个语句边界（G-2）
//! 六处歧义按 G-10…G-15 消解；语法层不判定 T(x) 与 {...}（留给 sema）。
//!
//! 实现细节备忘：try/catch 头部解析会临时吃掉换行再回退（save/restore `self.p`），
//! 这样 `try {...}` 后无换行时 expect_term 仍能拿到语句边界。

use crate::frontend::ast::*;
use crate::diag::Diags;
use crate::frontend::lexer::{Lexer, PRESET_LITERALS, RESERVED_TYPES, StrPart, Tok, TokVal};

pub struct ParseError {
    pub code: &'static str,
    pub msg: String,
    pub tok: Tok,
    pub rule: &'static str,
}

const MAX_PARSE_ERRORS: u32 = 20;

/// 块嵌套深度上限。parser 的 parse_block、sema 的 check_stmt、backend 的 stmt
/// 都是递归下降，编译线程栈用量随嵌套层数线性增长；超过此值直接报 E2025 并停止
/// 解析，而不是让编译线程 stack overflow（见 main.rs 的 64 MiB 编译线程栈）。
/// 实测 64 MiB 可承载 4000 层，取 1024 层（约 1/4）留足余量。
const MAX_BLOCK_DEPTH: usize = 1024;

/// G-5：这些 token 不能出现在语句行首（上一行已是完整语句）。
/// `-` `!` `~` 不列入：它们可以作为一元运算符开一个合法表达式。
/// `*` 也不列入：作为一元解引用 `*p` 也可以合法开一行（如 `*p = 200`）。
/// 乘法 `*` 的跨行续行仍靠行末运算符规则（`a *` 换行 `b`）。
const LINE_START_ILLEGAL: &[&str] = &[
    "+", "/", "%", "==", "!=", "<", "<=", ">", ">=", "&&", "||",
    "&", "|", "^", "<<", ">>", "=", "+=", "-=", "*=", "/=", "%=", "?", "=>",
];

/// mark 快照：token 位置 + 诊断条数 + 错误计数（reset 时一并回滚）。
#[derive(Clone, Copy)]
struct Mark {
    p: usize,
    ndiags: usize,
    errors: u32,
}

/// Tok 流 → AST。`Mark` 支持回溯试探（歧义消解 G-10…G-15 的手段）；
/// `errors` 达到上限即停止，避免错误雪崩刷屏。
pub struct Parser<'a> {
    toks: Vec<Tok>,
    p: usize,
    d: &'a mut Diags,
    path: String,
    errors: u32,
    allow_incdec: bool,
    next_id: u32,
    /// 顶层语句（入口文件允许，结束时包成隐式 `main`；文稿 9.4）
    top_stmts: Vec<N<Stmt>>,
    /// 当前 parse_block 递归深度（只在 parse_block 出入口增减，不受 mark/reset 回溯影响）
    block_depth: usize,
    /// 已触发 E2025：停止继续解析，避免级联诊断与继续吃栈
    depth_exceeded: bool,
}

type PResult<T> = Result<T, ParseError>;

impl<'a> Parser<'a> {
    pub fn new(toks: Vec<Tok>, path: String, d: &'a mut Diags, next_id: u32) -> Self {
        Parser {
            toks, p: 0, d, path, errors: 0, allow_incdec: false, next_id,
            top_stmts: Vec::new(), block_depth: 0, depth_exceeded: false,
        }
    }

    /// 获取当前已分配的下一个节点 id（供宏展开器重新编号使用）。
    pub fn next_id(&self) -> u32 {
        self.next_id
    }

    // ---------------- 基础 ----------------

    fn tok(&self, k: usize) -> &Tok {
        let i = self.p + k;
        if i >= self.toks.len() {
            return self.toks.last().unwrap();
        }
        &self.toks[i]
    }

    fn at(&self, kind: &str) -> bool {
        self.tok(0).is(kind)
    }

    fn advance(&mut self) -> Tok {
        let t = self.tok(0).clone();
        if self.p < self.toks.len() - 1 {
            self.p += 1;
        }
        t
    }

    fn accept(&mut self, kind: &str) -> Option<Tok> {
        if self.at(kind) {
            Some(self.advance())
        } else {
            None
        }
    }

    fn nl(&mut self) {
        while self.at("NL") {
            self.advance();
        }
    }

    fn err(
        &mut self,
        code: &'static str,
        tok: Option<&Tok>,
        rule: &'static str,
        zh: &str,
        args: &[&dyn std::fmt::Display],
    ) {
        let t = tok.cloned().unwrap_or_else(|| self.tok(0).clone());
        let msg = crate::diag_msg::tr(self.d.lang, code, zh, args);
        self.d
            .error(code, msg, &self.path, t.line, t.col, t.eline, t.ecol, rule);
        self.errors += 1;
    }

    fn fail<T>(
        &self,
        code: &'static str,
        tok: &Tok,
        rule: &'static str,
        zh: &str,
        args: &[&dyn std::fmt::Display],
    ) -> PResult<T> {
        // 语言在本次运行内固定：构造 ParseError 时就展开成最终文案
        let msg = crate::diag_msg::tr(self.d.lang, code, zh, args);
        Err(ParseError { code, msg, tok: tok.clone(), rule })
    }

    fn expect(&mut self, kind: &str, what: Option<&str>) -> PResult<Tok> {
        if self.at(kind) {
            return Ok(self.advance());
        }
        let t = self.tok(0).clone();
        let want = what.unwrap_or(&format!("`{}`", kind)).to_string();
        let got = display_tok(&t);
        self.fail("E2001", &t, "G-1", "期望 {0}，得到 {1}", &[&want, &got])
    }

    fn expect_string_lit(&mut self, want_val: &str, what: Option<&str>) -> PResult<Tok> {
        let t = self.tok(0).clone();
        if t.is("STR") {
            if let TokVal::Str(parts) = &t.val {
                // 简单字符串：单个 Text 片段
                if parts.len() == 1 {
                    if let StrPart::Text(s) = &parts[0] {
                        if s == want_val {
                            return Ok(self.advance());
                        }
                    }
                }
            }
        }
        let what = what.unwrap_or(&format!("字符串 `{}`", want_val)).to_string();
        let got = display_tok(&t);
        self.fail("E2001", &t, "G-1", "期望 {0}，得到 {1}", &[&what, &got])
    }

    fn expect_ident(&mut self, what: &str) -> PResult<Tok> {
        let t = self.tok(0).clone();
        // 编译器预设内置名（true/false/null）词法上是 IDENT，但语义上由解析器
        // 预设为字面量，不可作为声明名（否则变量引用与字面量无法区分）。
        if t.is("IDENT") && PRESET_LITERALS.contains(&t.text()) {
            let w = t.text().to_string();
            return self.fail("E2001", &t, "G-7", "编译器预设内置名 `{0}` 不能作{1}", &[&w, &what]);
        }
        if t.is("IDENT") {
            return Ok(self.advance());
        }
        const KEYWORDS: &[&str] = &[
            "var", "const", "class", "type", "if", "for", "return", "try",
            "throw", "defer", "import", "static", "as",
            "in", "else", "this",
            "struct", "union", "enum", "override",
            "abstract", "final", "export", "macro",
            "break", "continue",
        ];
        if KEYWORDS.contains(&t.kind.as_str()) {
            return self.fail("E2001", &t, "G-7", "关键字 `{0}` 不能作{1}", &[&t.kind, &what]);
        }
        self.fail("E2001", &t, "G-1", "期望{0}，得到 `{1}`", &[&what, &display_tok(&t)])
    }

    /// 期望标识符或 `_` 占位符（用于元组解构忽略字段），返回变量名字符串。
    /// `_` 占位符返回 `"_"`。
    fn expect_ident_or_underscore_name(&mut self, what: &str) -> PResult<String> {
        let t = self.tok(0).clone();
        if t.is("IDENT") {
            return Ok(self.advance().text().to_string());
        }
        if t.is("_") {
            self.advance();
            return Ok("_".to_string());
        }
        self.fail("E2001", &t, "G-1", "期望{0}，得到 `{1}`", &[&what, &display_tok(&t)])
    }
    fn expect_term(&mut self) {
        let mut consumed = false;
        if self.at(";") {
            self.advance();
            consumed = true;
        }
        while self.at("NL") {
            self.advance();
            consumed = true;
        }
        if self.at(";") && consumed {
            self.advance();
            while self.at("NL") {
                self.advance();
            }
            return;
        }
        if consumed || self.at("}") || self.at("EOF") {
            return;
        }
        let t = self.tok(0).clone();
        self.err("E2002", Some(&t), "G-2", "语句未以换行或 `;` 结束（同一行不能写两条语句）", &[]);
        // 恢复：吞掉当前 token，避免死循环
        self.advance();
    }

    fn mark(&self) -> Mark {
        Mark { p: self.p, ndiags: self.d.items.len(), errors: self.errors }
    }

    fn reset(&mut self, m: Mark) {
        self.p = m.p;
        self.d.truncate_to(m.ndiags);
        self.d.error_count = self
            .d
            .items
            .iter()
            .filter(|x| matches!(x.severity, crate::diag::Severity::Error))
            .count();
        self.errors = m.errors;
    }

    fn sync(&mut self) {
        let mut depth = 0usize;
        while !self.at("EOF") {
            let k = self.tok(0).kind.clone();
            if k == "(" || k == "[" || k == "{" {
                depth += 1;
            } else if k == ")" || k == "]" || k == "}" {
                if depth == 0 {
                    return;
                }
                depth -= 1;
            } else if (k == "NL" || k == ";") && depth == 0 {
                self.advance();
                return;
            }
            self.advance();
        }
    }

    fn nn<T>(&mut self, tok: Tok, k: T) -> N<T> {
        let id = self.next_id;
        self.next_id += 1;
        N { id, tok, k }
    }

    fn ne<T>(&mut self, tok: Tok, k: T) -> PResult<Box<N<T>>> {
        Ok(Box::new(self.nn(tok, k)))
    }

    // ---------------- 模块 ----------------

    pub fn parse(&mut self) -> Module {
        let mut items = Vec::new();
        loop {
            self.nl();
            if self.at("EOF") {
                break;
            }
            match self.parse_top_item() {
                Ok(mut it) => items.append(&mut it),
                Err(e) => {
                    self.report(&e);
                    self.sync();
                }
            }
            if self.errors >= MAX_PARSE_ERRORS {
                self.err("E2015", None, "G-16", "语法错误过多（已达 {0} 条），停止解析", &[&MAX_PARSE_ERRORS]);
                break;
            }
        }
        // 顶层语句包成隐式 `main`：`Println("hi")` 单独一行就是完整程序（文稿 9.4）。
        // 是否允许由 sema 判：被 import 的模块里出现它要报 E3024。
        if !self.top_stmts.is_empty() {
            let tok = self.top_stmts[0].tok.clone();
            let stmts = std::mem::take(&mut self.top_stmts);
            let ret = Box::new(self.nn(tok.clone(), Ty::Named {
                path: vec!["int".to_string()],
                args: Vec::new(),
            }));
            let f = self.nn(tok.clone(), Item::FuncDecl {
                vis: None,
                ret,
                name: "main".to_string(),
                generics: Vec::new(),
                params: Vec::new(),
                body: Block { tok, stmts: stmts.into_iter().map(Box::new).collect() },
                attrs: Vec::new(),
                implicit: true,
            });
            items.push(f);
        }
        Module { items, parse_errors: self.errors }
    }

    fn report(&mut self, e: &ParseError) {
        self.d.error(
            e.code,
            e.msg.clone(),
            &self.path,
            e.tok.line,
            e.tok.col,
            e.tok.eline,
            e.tok.ecol,
            e.rule,
        );
        self.errors += 1;
    }

    fn parse_top_item(&mut self) -> PResult<Vec<N<Item>>> {
        let mut attrs: Vec<Attr> = Vec::new();
        while self.at("ATTR") {
            let t = self.advance();
            let name = t.text().to_string();
            // @cfg(freestanding) / @cfg(not(freestanding)) / @cfg(target = "arm") —— 条件编译
            if name == "cfg" {
                self.expect("(", None)?;
                self.nl();
                let mut cond = String::new();
                if !self.at(")") {
                    let mut depth: u32 = 1;
                    while depth > 0 && !self.at("EOF") {
                        let tk = self.advance();
                        if tk.is("(") { depth += 1; }
                        else if tk.is(")") { depth -= 1; }
                        if depth > 0 {
                            if !cond.is_empty() { cond.push(' '); }
                            let s = if tk.is("STR") {
                                if let TokVal::Str(parts) = &tk.val {
                                    if parts.len() == 1 {
                                        if let StrPart::Text(txt) = &parts[0] {
                                            format!("\"{}\"", txt)
                                        } else { tk.text().to_string() }
                                    } else { tk.text().to_string() }
                                } else { tk.text().to_string() }
                            } else {
                                tk.text().to_string()
                            };
                            cond.push_str(&s);
                        }
                        self.nl();
                    }
                } else {
                    self.advance(); // consume ')'
                }
                attrs.push(Attr { tok: t.clone(), name: "cfg".to_string(), args: vec![cond] });
                self.nl();
                continue;
            }
            if name != "os" && name != "arch" && name != "pure" && name != "nothrow" && name != "nogc" && name != "deprecated" && name != "packed" && name != "align" && name != "interrupt" && name != "mmio" && name != "inline" && name != "noinline" && name != "cold" && name != "section" && name != "weak" && name != "volatile" && name != "threadLocal" && name != "test" && name != "data" && name != "ref" && name != "export" && name != "async" {
                self.err("E3029", Some(&t), "L-23", "未知属性 `@{0}`（只支持 @os、@arch、@pure、@nothrow、@nogc、@deprecated、@packed、@align、@interrupt、@mmio、@inline、@noinline、@cold、@section、@weak、@volatile、@threadLocal、@test、@data、@cfg）", &[&name]);
            }
            let mut args = Vec::new();
            if self.accept("(").is_some() {
                self.nl();
                if !self.at(")") {
                    // 属性参数允许标识符、整数字面量（如 @align(16）或字符串字面量
                    // （如 @section(".text.isr")，A3 函数属性）
                    if self.at("STR") {
                        let t0 = self.advance();
                        let txt = match &t0.val {
                            TokVal::Str(parts) => {
                                // 仅支持纯文本字符串（无插值）；插值属性参数无意义
                                let mut s = String::new();
                                for p in parts {
                                    if let StrPart::Text(t) = p {
                                        s.push_str(t);
                                    }
                                }
                                s
                            }
                            _ => t0.text().to_string(),
                        };
                        args.push(txt);
                    } else if self.at("INT") {
                        let t0 = self.advance();
                        let txt = match &t0.val {
                            TokVal::Int { raw, .. } => raw.clone(),
                            _ => t0.text().to_string(),
                        };
                        args.push(txt);
                    } else {
                        args.push(self.expect_ident("属性参数")?.text().to_string());
                    }
                    while self.accept(",").is_some() {
                        self.nl();
                        if self.at(")") {
                            break;
                        }
                        if self.at("STR") {
                            let t0 = self.advance();
                            let txt = match &t0.val {
                                TokVal::Str(parts) => {
                                    let mut s = String::new();
                                    for p in parts {
                                        if let StrPart::Text(t) = p {
                                            s.push_str(t);
                                        }
                                    }
                                    s
                                }
                                _ => t0.text().to_string(),
                            };
                            args.push(txt);
                        } else if self.at("INT") {
                            let t0 = self.advance();
                            let txt = match &t0.val {
                                TokVal::Int { raw, .. } => raw.clone(),
                                _ => t0.text().to_string(),
                            };
                            args.push(txt);
                        } else {
                            args.push(self.expect_ident("属性参数")?.text().to_string());
                        }
                    }
                }
                self.expect(")", None)?;
            }
            attrs.push(Attr { tok: t.clone(), name, args });
            self.nl();
        }
        // B2 编译期断言：`static_assert(cond, "msg");`（顶层，轻量档）。
        // static_assert 是保留构造，不参与类型投机解析。
        if self.tok(0).is("IDENT") && self.tok(0).text() == "static_assert" && self.tok(1).is("(") {
            let t = self.advance();
            let (cond, msg) = self.parse_static_assert_args()?;
            if self.at(";") {
                self.advance();
            }
            self.nl();
            return Ok(vec![self.nn(t, Item::StaticAssert { cond, msg })]);
        }
        if self.at("import") {
            // import {} 块形式：一次导入多个包（借鉴 Go 多包导入，axlang 用花括号块）
            if self.tok(1).is("{") {
                return self.parse_import_block();
            }
            return Ok(vec![self.parse_import()?]);
        }
        let mut vis: Option<String> = None;
        let mut class_kind = ClassKind::Regular;
        if self.at("abstract") {
            self.advance();
            class_kind = ClassKind::Abstract;
        }
        if self.at("final") {
            self.advance();
            class_kind = ClassKind::Final;
        }
        // `export` 关键字：统一记为 @export 属性，sema/codegen 通过 attrs 查询。
        if self.at("export") {
            let et = self.advance();
            attrs.push(Attr { tok: et, name: "export".to_string(), args: Vec::new() });
        }
        if self.at("const") {
            return Ok(vec![self.parse_const(vis, attrs.clone())?]);
        }
        if self.at("class") {
            return Ok(vec![self.parse_class(vis, class_kind, attrs)?]);
        }
        if self.at("interface") {
            return Ok(vec![self.parse_interface(vis, attrs.clone())?]);
        }
        if self.at("struct") || self.at("union") {
            let is_union = self.at("union");
            return Ok(vec![self.parse_struct(vis, attrs, is_union)?]);
        }
        if self.at("enum") {
            return Ok(vec![self.parse_enum(vis, attrs.clone())?]);
        }
        if self.at("type") {
            return Ok(vec![self.parse_type_alias(vis, attrs.clone())?]);
        }
        if self.at("extern") {
            return Ok(vec![self.parse_extern_block(vis, attrs.clone())?]);
        }
        // `macro name(a, b) { expr }`：编译期表达式宏（P1 宏系统）
        if self.at("macro") {
            return Ok(vec![self.parse_macro_decl()?]);
        }
        // 模块级全局变量声明：var name = init
        if self.at("var") {
            return self.parse_module_var_or_top_stmt(vis, attrs);
        }
        // `while` 关键字已废除（模块级和函数内部均不支持），避免被误当作类型名解析
        if self.at("IDENT") && self.tok(0).text() == "while" {
            let t = self.advance();
            self.err("E2011", Some(&t), "文稿 9.1", "`while` 不支持，请使用 `for cond { }`", &[]);
            self.sync();
            return Ok(vec![]);
        }
        // 模块级 C 风格显式类型变量声明：`int g = 10`、`string[] names = []`、`int* p = &a` 等
        // 试探性解析：先尝试 parse_type 解析完整类型（含 [] / * / 泛型后缀），
        // 若后面紧跟 IDENT =，则视为模块级变量声明（Item::VarDecl，真正的全局变量）；
        // 否则回退，由 top_is_stmt / parse_stmt 处理为顶层语句（隐式 main 内局部变量）。
        if self.at("IDENT") {
            let m = self.mark();
            if let Ok(ast_ty) = self.parse_type() {
                if self.tok(0).is("IDENT") && self.tok(1).is("=") {
                    let first_tok = self.tok(0).clone();
                    let mut names: Vec<String> = Vec::new();
                    let mut inits: Vec<EPtr> = Vec::new();
                    loop {
                        let name_tok = self.expect_ident("变量名")?;
                        names.push(name_tok.text().to_string());
                        self.expect("=", None)?;
                        self.nl();
                        let init = self.parse_expr()?;
                        inits.push(init);
                        if self.accept(",").is_none() {
                            break;
                        }
                    }
                    self.expect_term();
                    return Ok(vec![self.nn(
                        first_tok,
                        Item::VarDecl {
                            vis,
                            ty: Some(ast_ty),
                            names,
                            inits,
                            attrs,
                        },
                    )]);
                }
                // 不是变量声明模式（如 `foo()` 调用、`x = 1` 赋值），回退
                self.reset(m);
            }
        }
        // 顶层语句：入口文件里合法（包成隐式 `main`），被 import 的模块里由 sema 报 E3024。
        // 放在 parse_func 之前，避免先把 `Println("x")` 当函数声明去解析再报一条莫名其妙的错。
        if self.top_is_stmt() {
            // `public int x = 0`：先吞了修饰词才发现是语句——用户想声明模块级变量，
            // 而语句又不可能有可见性，直接按"模块级不能声明变量"报，别把它悄悄当成局部变量。
            if vis.is_some() {
                let t = self.tok(0).clone();
                self.err("E3024", Some(&t), "文稿 9.4", "模块级不能声明变量（只能 const）；入口文件的顶层语句会被包成 main，不能带可见性修饰词", &[]);
                self.sync();
                return Ok(vec![]);
            }
            let st = match self.parse_stmt() {
                Ok(Some(st)) => st,
                Ok(None) => return Ok(vec![]),
                Err(e) => return Err(e),
            };
            if let Stmt::VarDecl { names, .. } = &st.k {
                let first = names.first().and_then(|n| n.chars().next());
                if first.map_or(false, |c| c.is_ascii_uppercase()) {
                    let first_name = names.first().map(|s| s.as_str()).unwrap_or("");
                    self.err("E3030", Some(&st.tok), "文稿 9.1",
                        "模块 `{0}` 没有公开符号 `{1}`（文件内符号默认私有，导出需写 `public`）",
                        &[&first_name, &""]);
                    self.sync();
                    return Ok(vec![]);
                }
                // 顶层 `var name = init`：加入顶层语句，由隐式 main 包成局部变量处理
                self.top_stmts.push(st);
                self.expect_term();
                return Ok(vec![]);
            }
            self.top_stmts.push(st);
            self.expect_term();
            return Ok(vec![]);
        }
        // `async fn`：`async` 统一记为 @async 属性，sema/codegen 通过 attrs 查询。
        if self.at("async") {
            let atok = self.advance(); // 消耗 `async`
            if self.at("fn") {
                attrs.push(Attr { tok: atok, name: "async".to_string(), args: Vec::new() });
            } else {
                // `async` 后面不是 `fn`，回退报错
                let t = self.tok(0).clone();
                self.err("E2001", Some(&t), "文稿 9.1", "`async` 后必须跟 `fn`，如 `async fn foo() { ... }`", &[]);
                self.sync();
                return Ok(vec![]);
            }
        }
        // 函数
        match self.parse_func(attrs, vis) {
            Ok(it) => Ok(vec![it]),
            Err(e) => {
                if self.at("if") || self.at("for") || self.at("return") {
                    self.err("E2011", Some(&e.tok), "文稿 9.1", "模块级只能是声明或 import，不能出现语句", &[]);
                }
                Err(e)
            }
        }
    }

    /// 顶层这一行是「语句」而不是「声明」吗？
    /// 入口文件允许顶层语句（文稿 9.4），所以要能把 `int x = 1`、`f(...)`、`a.b = 1`、`x++`
    /// 顶层这一行是「语句」而不是「声明」吗？
    /// 入口文件允许顶层语句（文稿 9.4），如 `Println("x")`、`x = 1`、`f()` 等。
    /// `var name = init` 和 `const NAME = ...` 已在 parse_top_item 中单独处理，
    /// 不需在此识别。
    fn top_is_stmt(&self) -> bool {
        const KW: &[&str] = &[
            "if", "for", "go", "select", "unsafe", "with", "match", "return", "break", "continue", "defer", "throw", "try", "var",
        ];
        if KW.iter().any(|k| self.at(k)) {
            return true;
        }
        // IDENT 开头：表达式语句（Println("x")、x = 1、f() 等）或标签（label: for）
        if self.tok(0).is("IDENT") {
            // 标签语法：label: for
            if self.tok(1).is(":") && self.tok(2).is("for") {
                return true;
            }
            // 试探：是否为函数声明 `TypeName funcName(...)` 或 `TypeName funcName<T>(...)`？
            // 返回类型可为任意形式（int / int* / int[] / string[][] / Future<int> / map<K,V>? 等）。
            // 模式：IDENT [*|[]|?]* IDENT [<...>] ( —— 用 token 形状直接判断。
            // 注意：<...> 只作为函数级泛型形参时出现在函数名和 ( 之间；
            //       若作为返回类型的类型实参（如 Box<int>），则 <...> 紧跟在类型名后，
            //       后面不会是 IDENT (
            let mut idx = 1usize;
            // 跳过返回类型的后缀（* ? [] <...>）
            // `<...>` 在这里表示返回类型的泛型类型实参（如 Pair<int>、Box<Box<int>>）；
            // 函数级泛型形参（如 id<T>）在函数名之后单独处理。
            loop {
                if self.tok(idx).is("*") || self.tok(idx).is("?") {
                    idx += 1;
                } else if self.tok(idx).is("[") && self.tok(idx + 1).is("]") {
                    idx += 2;
                } else if self.tok(idx).is("<") {
                    let mut depth = 1i32;
                    idx += 1;
                    while depth > 0 {
                        if self.tok(idx).is("<") { depth += 1; }
                        else if self.tok(idx).is(">") { depth -= 1; }
                        idx += 1;
                    }
                } else {
                    break;
                }
            }
            // 此时 tok(idx) 应为函数名（IDENT）
            if self.tok(idx).is("IDENT") {
                let mut gen_idx = idx + 1;
                // 跳过可选的函数级泛型形参 <...>
                if self.tok(gen_idx).is("<") {
                    let mut depth = 1i32;
                    gen_idx += 1;
                    while depth > 0 {
                        if self.tok(gen_idx).is("<") { depth += 1; }
                        else if self.tok(gen_idx).is(">") { depth -= 1; }
                        gen_idx += 1;
                    }
                }
                // 泛型形参之后应为 (
                if self.tok(gen_idx).is("(") {
                    return false;
                }
            }
            return true;
        }
        false
    }

    fn parse_func(&mut self, mut attrs: Vec<Attr>, vis: Option<String>) -> PResult<N<Item>> {
        // `ref` 返回值修饰符：按引用返回，统一记为 @ref 属性；移除 `&` 作为返回修饰符的识别，
        // 避免与 `&x` 取地址混淆。
        if self.at("ref") {
            let rtok = self.advance(); // 消耗 `ref`
            attrs.push(Attr { tok: rtok, name: "ref".to_string(), args: Vec::new() });
        }
        // `async fn`：`async` 已在 parse_top_item 中以 @async 属性形式进入 attrs，这里只消耗 `fn` 关键字。
        if self.at("fn") {
            self.advance();
        }
        let ret = self.parse_type()?;
        let name = self.expect_ident("函数名")?;
        let generics = self.parse_generics()?;
        let params = self.parse_params()?;
        self.nl();
        let body = self.parse_block()?;
        Ok(self.nn(
            name.clone(),
            Item::FuncDecl {
                implicit: false,
                vis,
                ret,
                name: name.text().to_string(),
                generics,
                params,
                body,
                attrs,
            },
        ))
    }

    fn parse_import(&mut self) -> PResult<N<Item>> {
        let t = self.expect("import", None)?;
        let mut path = vec![self.expect_ident("模块名")?.text().to_string()];
        while self.at(".") {
            self.advance(); // 吃掉 "."
            // 模块路径段可以是任何标识符文本（包括保留字如 async、await、string、file 等），
            // 以支持 `import std.async` 这样的多级标准库模块路径。
            let seg = self.tok(0).clone();
            let name = seg.text();
            path.push(name.to_string());
            self.advance();
        }
        let mut kind = ImportKind::All;
        if self.at("as") {
            self.advance();
            kind = ImportKind::As(self.expect_ident("别名")?.text().to_string());
        } else if self.at(".") && self.tok(1).is("{") {
            self.advance();
            self.advance();
            let mut ns = vec![self.expect_ident("导出名")?.text().to_string()];
            while self.accept(",").is_some() {
                self.nl();
                if self.at("}") {
                    break;
                }
                ns.push(self.expect_ident("导出名")?.text().to_string());
            }
            self.expect("}", None)?;
            kind = ImportKind::Names(ns);
        }
        // 消耗可选的语句终止符（`;` 或换行），使 `import std.string;` 能正常结束
        if self.at(";") {
            self.advance();
        } else {
            self.nl();
        }
        Ok(self.nn(t, Item::Import { path, kind }))
    }

    /// `import { std.io; std.string; std.file }`：块形式多包导入（借鉴 Go 多包导入）。
    /// 块内每行一个模块路径；换行时分号可省略，同一行多个路径必须用 `;` 分隔；
    /// 每个路径生成独立的 Item::Import。
    /// 不支持 as 别名、选择性导入 {names}、C.header/C.bind（如需请用单行 import）。
    fn parse_import_block(&mut self) -> PResult<Vec<N<Item>>> {
        let t = self.expect("import", None)?;
        self.expect("{", None)?;
        self.nl();
        let mut items: Vec<N<Item>> = Vec::new();
        while !self.at("}") && !self.at("EOF") {
            self.nl();
            if self.at("}") || self.at("EOF") {
                break;
            }
            // 解析单个模块路径：std.io / std.string 等多级标识符
            let mut path = vec![self.expect_ident("模块名")?.text().to_string()];
            while self.at(".") && self.tok(1).is("IDENT") {
                self.advance(); // 吃掉 "."
                let seg = self.tok(0).clone();
                let name = seg.text();
                path.push(name.to_string());
                self.advance();
            }
            // 可选分号
            if self.at(";") {
                self.advance();
            } else {
                self.nl();
            }
            items.push(self.nn(t.clone(), Item::Import {
                path,
                kind: ImportKind::All,
            }));
            self.nl();
        }
        self.expect("}", None)?;
        Ok(items)
    }

    /// 模块级常量声明（统一 const 语法）：
    /// - `const MAX = 100`：类型推断
    /// - `const MAX: int = 100`：显式类型（冒号形式）
    /// 已废除 `const int MAX = 100`（类型名直接跟在 const 后）。
    fn parse_const(&mut self, vis: Option<String>, attrs: Vec<Attr>) -> PResult<N<Item>> {
        let t = self.expect("const", None)?;
        self.nl();

        let name = self.expect_ident("常量名")?;
        // 可选显式类型注解：const MAX: int = 100
        let ty = if self.at(":") {
            self.advance(); // 吃掉 ":"
            self.nl();
            Some(self.parse_type()?)
        } else {
            None
        };
        self.expect("=", None)?;
        self.nl();
        let init = self.parse_expr()?;
        Ok(self.nn(
            t,
            Item::ConstDecl {
                vis,
                ty,
                name: name.text().to_string(),
                init,
                attrs,
            },
        ))
    }

    /// B2：`static_assert(cond[, "msg"])` 的实参解析（顶层与语句级共用）。
    /// 调用点已吃掉 static_assert 标识符；本函数解析 (...)，不消费语句终止符。
    fn parse_static_assert_args(&mut self) -> PResult<(EPtr, Option<String>)> {
        self.expect("(", None)?;
        self.nl();
        let cond = self.parse_expr()?;
        let mut msg = None;
        if self.accept(",").is_some() {
            self.nl();
            let t = self.advance();
            if t.is("STR") {
                if let TokVal::Str(parts) = &t.val {
                    // 仅支持纯文本消息（无插值）；编译期消息插值无意义
                    let mut s = String::new();
                    for p in parts {
                        if let StrPart::Text(x) = p {
                            s.push_str(x);
                        }
                    }
                    msg = Some(s);
                }
            } else {
                self.err(
                    "E3061",
                    Some(&t),
                    "B2",
                    "`static_assert` 第二个实参必须是字符串字面量（编译期消息不能是运行时表达式），得到 {0}",
                    &[&t.kind],
                );
            }
        }
        self.expect(")", None)?;
        Ok((cond, msg))
    }

    /// 模块级全局变量声明（统一 var 语法）：
    /// - `var count = 0`：类型推断，必须有初值
    /// - `var count: int = 0`：显式类型（冒号形式），必须有初值
    /// - `var mu: Mutex`：显式类型，无初始化表达式，C 静态存储期零初始化
    /// - `var a, b = 1, 2`：多变量多初值
    /// - `var a, b = f()`：元组解构（多个名，单个表达式初值）
    fn parse_module_var(&mut self, vis: Option<String>, attrs: Vec<Attr>) -> PResult<N<Item>> {
        let t = self.tok(0).clone();
        self.expect("var", None)?;
        self.nl();

        // 解析多个变量名，每个可带可选类型注解：var x: int, y: string
        // 语法：var name [: type] [, name2 [: type2] ...] [= init]
        let mut names: Vec<String> = Vec::new();
        let mut tys: Vec<Option<TPtr>> = Vec::new();
        loop {
            self.nl();
            let name = self.expect_ident("变量名")?;
            // 可选类型注解：var x: int
            let ty = if self.at(":") {
                self.advance(); // 吃掉 ":"
                self.nl();
                Some(self.parse_type()?)
            } else {
                None
            };
            names.push(name.text().to_string());
            tys.push(ty);
            self.nl();
            if self.accept(",").is_none() {
                break;
            }
        }

        // 可选初值：var x = 1, y = 2 或 var a, b = f()
        let inits = if self.accept("=").is_some() {
            self.nl();
            let mut inits = vec![self.parse_expr()?];
            while self.accept(",").is_some() {
                self.nl();
                inits.push(self.parse_expr()?);
            }
            inits
        } else {
            Vec::new()
        };

        // 元组解构：var a, b = f()（多个名，单个表达式初值）
        if names.len() > 1 && inits.len() == 1 {
            let init = inits.into_iter().next().unwrap();
            self.expect_term();
            return Ok(self.nn(
                t,
                Item::VarDecl {
                    vis,
                    ty: None,
                    names,
                    inits: vec![init.clone()],
                    attrs,
                },
            ));
        }

        if names.len() != inits.len() && !inits.is_empty() {
            let tk = self.tok(0).clone();
            self.err(
                "E4027",
                Some(&tk),
                "T-38",
                "变量个数与初值个数不符：{0} 个变量，{1} 个初值",
                &[&names.len(), &inits.len()],
            );
        }

        self.expect_term();
        Ok(self.nn(
            t,
            Item::VarDecl {
                vis,
                ty: tys.into_iter().next().flatten(), // 单变量时保留类型；多变量时类型由 sema 逐个推断
                names,
                inits,
                attrs,
            },
        ))
    }

/// 解析模块级变量声明。如果初始化表达式无法作为 C 静态常量初始化器
/// （如数组字面量 `[1,2,3]` 需 ax_arr_of 运行时调用），则将其转换为
/// 隐式 main 内的局部变量，避免全局变量零初始化后未被赋值的问题。
fn parse_module_var_or_top_stmt(&mut self, vis: Option<String>, attrs: Vec<Attr>) -> PResult<Vec<N<Item>>> {
    let item = self.parse_module_var(vis, attrs)?;
    // 始终返回 Item::VarDecl，使模块级 var 成为真正的全局变量。
    // 需要运行时初始化的变量（如字符串、非空数组）在 backend 的 gen_globals / gen_main_wrapper
    // 中处理，避免被转为隐式 main 内的局部变量导致 E3041（既有 main 又有顶层语句）。
    Ok(vec![item])
}

/// 判断表达式是否可以作为 C 静态常量初始化器。
/// 目前仅支持 IntLit、BoolLit、NullLit。其余（如 ArrayLit 需 ax_arr_of 运行时调用）
/// 均转为隐式 main 内的局部变量初始化。
fn is_static_const_init(e: &Expr) -> bool {
    match e {
        Expr::IntLit { .. } | Expr::BoolLit { .. } | Expr::NullLit => true,
        // 空数组字面量 [] 可视为静态常量初始化器（零元素，无运行时分配）。
        // 非空数组字面量：仅当所有元素均为静态常量时，可在模块级作为真正的全局变量（C 聚合初始化）。
        Expr::ArrayLit { elems } => elems.iter().all(|e| Self::is_static_const_init(&e.k)),
        _ => false,
    }
}

    fn parse_generics(&mut self) -> PResult<Vec<TypeParam>> {
        let mut gs = Vec::new();
        if !self.at("<") {
            return Ok(gs);
        }
        self.advance();
        self.nl();
        loop {
            self.nl();
            if self.at(">") {
                break;
            }
            // 可选 const 关键字：`const N` 表示编译期整数泛型参数
            let is_const = self.accept("const").is_some();
            if is_const {
                self.nl();
            }
            let n = self.expect_ident("类型参数名")?;
            let mut cons = Vec::new();
            if self.accept(":").is_some() {
                self.nl();
                cons.push(self.expect_ident("约束（interface 名）")?.text().to_string());
                while self.accept("+").is_some() {
                    self.nl();
                    cons.push(self.expect_ident("约束（interface 名）")?.text().to_string());
                }
            }
            gs.push(TypeParam { tok: n.clone(), name: n.text().to_string(), is_const, constraints: cons });
            self.nl();
            if self.accept(",").is_none() {
                break;
            }
        }
        self.nl();
        self.expect_gt()?;
        Ok(gs)
    }

    /// 处理 `>>` 作为两个 `>`（嵌套泛型 map<string, Box<int>>）。
    fn expect_gt(&mut self) -> PResult<Tok> {
        if self.at(">") {
            return Ok(self.advance());
        }
        if self.at(">>") {
            let t = self.tok(0).clone();
            // 拆成两个 >
            let half = Tok {
                kind: ">".to_string(),
                val: TokVal::Text(">".to_string()),
                line: t.line,
                col: t.col,
                eline: t.line,
                ecol: t.col + 1,
                i0: t.i0,
                i1: t.i0 + 1,
            };
            let rest = Tok {
                kind: ">".to_string(),
                val: TokVal::Text(">".to_string()),
                line: t.line,
                col: t.col + 1,
                eline: t.eline,
                ecol: t.ecol,
                i0: t.i0 + 1,
                i1: t.i1,
            };
            self.toks[self.p] = half;
            self.toks.insert(self.p + 1, rest);
            return Ok(self.advance());
        }
        let t = self.tok(0).clone();
        self.fail("E2001", &t, "G-1", "期望 `>`，得到 `{0}`", &[&display_tok(&t)])
    }

    fn parse_params(&mut self) -> PResult<Vec<N<Param>>> {
        let mut ps = Vec::new();
        self.expect("(", None)?;
        self.nl();
        // 连续同类型参数语法糖（§15 项 8 方案 1）：`int a, b` 等价于 `int a, int b`
        // 旧写法 `int a, int b` 保持完全兼容。
        let mut prev_ty: Option<TPtr> = None;
        let mut prev_borrow: Option<BorrowKind> = None;
        while !self.at(")") {
            self.nl();
            // C 兼容：`void` 作为参数表唯一元素（`f(void)`）等价于空参数表 `f()`，
            // 便于 C 头文件/源码转写。仅在 `void` 为首个参数且其后紧跟 `)` 时生效；
            // 非首位裸 `void`（`f(int a, void)`）仍按 void 值位置报 E4007，
            // `void v` 保持原有 E4007（由 sema 检查形参类型）。
            if self.at("IDENT") && self.tok(0).text() == "void" {
                let vtok = self.tok(0).clone();
                let save = self.p;
                self.advance();
                self.nl();
                if self.at(")") {
                    if ps.is_empty() {
                        break;
                    }
                    self.err(
                        "E4007",
                        Some(&vtok),
                        "T-11",
                        "形参的类型不能包含 void（void 只允许作函数返回类型或 void* 的基类型），得到 void",
                        &[],
                    );
                    break;
                }
                self.p = save;
            }
            // 可变参数标记 `...`：须为最后一个参数，后面紧跟 `)`
            if self.at("...") {
                self.advance(); // 吃掉 "..."
                self.nl();
                if self.at(")") {
                    // 裸 `...`：不命名可变参数，用占位符类型 void + 名称 "args"
                    let tok = self.tok(0).clone();
                    let void_ty = Box::new(self.nn(tok.clone(), Ty::Named { path: vec!["void".to_string()], args: Vec::new() }));
                    ps.push(self.nn(
                        tok,
                        Param { borrow: None, ty: void_ty, name: "args".to_string(), varargs: true, default: None },
                    ));
                    break;
                }
                // `... int args`：带名可变参数（ax 扩展，实际调用时仍按 C ... 处理）
                let ty = self.parse_type()?;
                let name = self.expect_ident("可变参数名")?;
                ps.push(self.nn(
                    name.clone(),
                    Param { borrow: None, ty, name: name.text().to_string(), varargs: true, default: None },
                ));
                self.nl();
                break;
            }
            let (borrow, ty, name): (Option<BorrowKind>, TPtr, Tok) = if self.at("ref") {
                // ref 参数：按引用传递，避免拷贝
                self.advance();
                let b = if self.at("const") {
                    self.advance();
                    Some(BorrowKind::Const)
                } else if self.tok(0).is("IDENT") && self.tok(0).text() == "mut" {
                    self.advance();
                    Some(BorrowKind::Mut)
                } else {
                    Some(BorrowKind::Mut)
                };
                self.nl();
                let t = self.parse_type()?;
                let n = self.expect_ident("参数名")?;
                (b, t, n)
            } else if self.at("IDENT") && matches!(
                self.tok(1).kind.as_str(),
                "," | ")" | "NL" | "EOF" | ";"
            ) {
                // 新写法：当前标识符是参数名，复用前一个参数的类型与 borrow
                // 判断依据：下一个 token 是参数分隔符（不是 `类型 名字` 的旧写法模式）
                let t = match prev_ty.clone() {
                    Some(t) => t,
                    None => return self.fail("E2001", &self.tok(0), "G-1", "期望参数类型", &[]),
                };
                let b = prev_borrow.clone();
                let n = self.advance();
                (b, t, n)
            } else {
                // 旧写法：类型 名字
                let t = self.parse_type()?;
                let n = self.expect_ident("参数名")?;
                (None, t, n)
            };
            prev_ty = Some(ty.clone());
            prev_borrow = borrow.clone();
            // 可选默认值：`int x = 0`，解析 `=` 后的表达式（至 `,` 或 `)` 为止）
            let default = if self.accept("=").is_some() {
                Some(self.parse_expr()?)
            } else {
                None
            };
            ps.push(self.nn(
                name.clone(),
                Param { borrow, ty, name: name.text().to_string(), varargs: false, default },
            ));
            self.nl();
            if self.accept(",").is_none() {
                break;
            }
            self.nl();
        }
        self.expect(")", None)?;
        Ok(ps)
    }

    fn parse_class(&mut self, vis: Option<String>, class_kind: ClassKind, attrs: Vec<Attr>) -> PResult<N<Item>> {
        let t = self.expect("class", None)?;
        let name = self.expect_ident("类名")?;
        let generics = self.parse_generics()?;
        let mut impls: Vec<TPtr> = Vec::new();
        // 方案 A：`:` 后是所有超类型的统一列表，由 sema 按 kind 分拣：
        // class 类型 → parent（至多一个，单继承）；interface 类型 → impls（可多个）。
        self.nl();
        if self.at(":") {
            self.advance();
            impls.push(self.parse_type()?);
            while self.accept(",").is_some() {
                self.nl();
                impls.push(self.parse_type()?);
            }
        }
        self.nl();
        self.expect("{", None)?;
        let mut members = Vec::new();
        loop {
            self.nl();
            if self.at("}") || self.at("EOF") {
                break;
            }
            match self.parse_class_member(name.text()) {
                Ok(Some(m)) => members.push(m),
                Ok(None) => {}
                Err(e) => {
                    self.report(&e);
                    let before = self.p;
                    self.sync();
                    if self.p == before {
                        // sync 未前进（如停在 `)`/`]`/`}` 上），强制跳过一个 token，避免死循环
                        self.advance();
                    }
                }
            }
        }
        self.expect("}", None)?;
        Ok(self.nn(
            t,
            Item::ClassDecl { vis, class_kind, name: name.text().to_string(), generics, impls, members, attrs },
        ))
    }

    fn parse_class_member(&mut self, class_name: &str) -> PResult<Option<N<Member>>> {
        let mut vis: Option<String> = None;
        let mut vis_explicit = false;
        if self.at("private") {
            vis_explicit = true;
            vis = Some("private".to_string());
        }
        // 成员默认 public，仅私有显式写 private
        if vis.is_none() {
            vis = Some("public".to_string());
        }
        let mut stat = false;
        let mut is_override = false;
        let mut is_abstract = false;
        let mut mod_tok: Option<Tok> = None;
        while self.at("static") || self.at("override") || self.at("abstract") {
            let mt = self.advance();
            mod_tok = Some(mt.clone());
            if mt.is("static") {
                stat = true;
            } else if mt.is("override") {
                is_override = true;
            } else {
                is_abstract = true;
            }
            if self.at("private") {
                self.err("E3012", None, "文稿 6.1", "修饰符顺序错误：可见性应写在 `static`/`override`/`abstract` 之前", &[]);
                vis = Some("private".to_string());
            }
        }
        // 方案 B：类名同名构造，无 `constructor` 关键字，无命名构造
        // 形如：Point(int x, int y) { ... }
        if self.tok(0).is("IDENT") && self.tok(0).text() == class_name && self.tok(1).is("(") {
            let ctor_tok = self.advance();
            if vis_explicit {
                self.err("E3011", Some(&ctor_tok), "N-11", "构造函数不能写可见性修饰词（默认 public）", &[]);
            }
            if stat || is_override {
                self.err("E3011", Some(&ctor_tok), "N-11", "构造函数不能是 `static` 或 `override`", &[]);
            }
            let params = self.parse_params()?;
            // C++ 风格构造函数初始化列表：`ClassName(args) : Base(args) { ... }`
            let init = if self.at(":") {
                self.advance(); // consume ':'
                let base_tok = self.expect_ident("父类名")?;
                let base = base_tok.text().to_string();
                let args = self.parse_call_args()?;
                Some((base, args))
            } else {
                None
            };
            self.nl();
            let body = self.parse_block()?;
            return Ok(Some(self.nn(ctor_tok.clone(), Member::Ctor { name: class_name.to_string(), params, init, body })));
        }
        if self.at("class")
            || self.at("interface")
            || self.at("struct")
            || self.at("union")
            || self.at("enum")
            || self.at("type")
        {
            // 嵌套类型可见性与成员一致，默认 public
            let sub_vis = match vis.take() {
                Some(v) => Some(v),
                None => {
                    if self.at("private") {
                        Some("private".to_string())
                    } else {
                        Some("public".to_string())
                    }
                }
            };
            let it = if self.at("class") {
                self.parse_class(sub_vis, ClassKind::Regular, Vec::new())?
            } else if self.at("interface") {
                self.parse_interface(sub_vis, Vec::new())?
            } else if self.at("struct") {
                self.parse_struct(sub_vis, Vec::new(), false)?
            } else if self.at("union") {
                self.parse_struct(sub_vis, Vec::new(), true)?
            } else if self.at("enum") {
                self.parse_enum(sub_vis, Vec::new())?
            } else {
                self.parse_type_alias(sub_vis, Vec::new())?
            };
            return Ok(Some(self.nn(it.tok.clone(), Member::Item(Box::new(it)))));
        }
        let ty = self.parse_type()?;
        let name = self.expect_ident("成员名")?;
        // P2 泛型方法：方法级类型形参 `public T pick<T>(T a, T b)`。
        // 抽象/接口方法不支持泛型（虚派发按方法名落虚表槽，泛型实例无法
        // 承载），仍报 E2022；具体方法把形参记入 Member::Method.targs，
        // 调用点物化到方法实例。
        let mut method_targs: Vec<TypeParam> = Vec::new();
        if self.at("<") {
            method_targs = self.parse_generics()?;
            self.nl();
            if is_abstract && !method_targs.is_empty() {
                let tk = self.tok(0).clone();
                self.err(
                    "E2022",
                    Some(&tk),
                    "G-8",
                    "抽象/接口方法不能有类型形参：虚派发不支持泛型，请把类型形参提到 interface 上（`interface I<T> { ... }`）",
                    &[],
                );
            }
        }
        // 类成员不写可见性修饰词时 vis 保持 None，由 sema 阶段报 E3037；
        // codegen 中该字段被忽略（字段访问可见性由 check_field_vis 统一处理）。
        if self.at("(") {
            let params = self.parse_params()?;
            self.nl();
            let body = if is_abstract {
                // 抽象方法无方法体，以 `;`、`}` 或换行结束（接口/抽象类方法）
                if self.at(";") {
                    self.advance();
                } else if !self.at("}") {
                    self.nl();
                }
                Block { tok: name.clone(), stmts: Vec::new() }
            } else {
                self.parse_block()?
            };
            if is_abstract && stat {
                let t = mod_tok.unwrap_or_else(|| name.clone());
                self.err("E3049", Some(&t), "文稿 6.1", "抽象方法不能是 `static`", &[]);
            }
            let method_kind = if is_abstract {
                MethodKind::Abstract
            } else if stat {
                MethodKind::Static
            } else if is_override {
                MethodKind::Override
            } else {
                MethodKind::Plain
            };
            return Ok(Some(self.nn(
                name.clone(),
                Member::Method {
                    vis,
                    method_kind,
                    ret: ty,
                    name: name.text().to_string(),
                    targs: method_targs,
                    params,
                    body,
                },
            )));
        }
        if stat || is_override {
            let t = mod_tok.unwrap_or_else(|| name.clone());
            self.err("E3036", Some(&t), "文稿 6.1", "`static`/`override` 不能用于字段", &[]);
        }
        if self.at("=") {
            self.advance(); // 吃掉 "="
            self.nl();
            let init = self.parse_expr()?;
            self.expect_term();
            return Ok(Some(self.nn(
                name.clone(),
                Member::Field { vis, ty, name: name.text().to_string(), init: Some(init), bit_width: None, volatile: false },
            )));
        }
        self.expect_term();
        Ok(Some(self.nn(
            name.clone(),
            Member::Field { vis, ty, name: name.text().to_string(), init: None, bit_width: None, volatile: false },
        )))
    }

    fn parse_struct(&mut self, vis: Option<String>, attrs: Vec<Attr>, is_union: bool) -> PResult<N<Item>> {
        let t = if is_union {
            self.expect("union", None)?
        } else {
            self.expect("struct", None)?
        };
        let name = self.expect_ident("struct 名")?;
        let generics = self.parse_generics()?;
        self.nl();
        if self.at(":") {
            self.err("E3021", None, "文稿 6.5", "struct 不能 `:`, 只能定义字段和方法", &[]);
            self.advance();
            self.parse_type()?;
        }
        self.expect("{", None)?;
        let mut members = Vec::new();
        loop {
            self.nl();
            if self.at("}") || self.at("EOF") {
                break;
            }
            match self.parse_struct_member(name.text()) {
                Ok(Some(m)) => members.push(m),
                Ok(None) => {}
                Err(e) => {
                    self.report(&e);
                    self.sync();
                }
            }
        }
        self.expect("}", None)?;
        Ok(self.nn(
            t,
            Item::StructDecl { vis, name: name.text().to_string(), generics, members, attrs, is_union },
        ))
    }

    fn parse_struct_member(&mut self, struct_name: &str) -> PResult<Option<N<Member>>> {
        // struct 成员一律 public，无需可见性修饰词（E3011 已废除：不再识别 public 关键字）
        // 方案 B：struct 不能有构造函数（类名同名语法）
        if self.tok(0).is("IDENT") && self.tok(0).text() == struct_name && self.tok(1).is("(") {
            let ct = self.advance();
            self.err(
                "E3033",
                Some(&ct),
                "文稿 6.5",
                "struct 不能有构造函数（struct 是纯值聚合：用 `T(字段值...)` 位置初始化或 `T()` 后逐字段赋值）",
                &[],
            );
            self.parse_params()?;
            self.nl();
            let _body = self.parse_block()?;
            return Ok(None);
        }
        if self.at("class")
            || self.at("interface")
            || self.at("struct")
            || self.at("union")
            || self.at("enum")
            || self.at("type")
        {
            let it = if self.at("class") {
                self.parse_class(None, ClassKind::Regular, Vec::new())?
            } else if self.at("interface") {
                self.parse_interface(None, Vec::new())?
            } else if self.at("struct") {
                self.parse_struct(None, Vec::new(), false)?
            } else if self.at("union") {
                self.parse_struct(None, Vec::new(), true)?
            } else if self.at("enum") {
                self.parse_enum(None, Vec::new())?
            } else {
                self.parse_type_alias(None, Vec::new())?
            };
            return Ok(Some(self.nn(it.tok.clone(), Member::Item(Box::new(it)))));
        }
        // A4：`@volatile` 字段属性（仅 struct 字段支持）
        let mut volatile = false;
        if self.at("ATTR") {
            let at = self.advance();
            if at.text() == "volatile" {
                volatile = true;
                self.nl();
            } else {
                self.err("E3029", Some(&at), "L-23", "结构体字段只支持 `@volatile` 属性（`@{0}` 不能用于字段）", &[&at.text()]);
            }
        }
        let mut ty = self.parse_type()?;
        let nm = self.expect_ident("成员名")?;
        // 数组后缀：`int arr[5]` / `int arr[]` —— [len] 属于字段类型，不是表达式
        if self.at("[") {
            let tok = self.tok(0).clone();
            self.advance();
            self.nl();
            let len = if self.at("]") {
                self.advance();
                None
            } else {
                let e = self.parse_expr()?;
                self.nl();
                self.expect("]", None)?;
                Some(e)
            };
            ty = self.ne(tok, Ty::Array { elem: ty, len })?;
        }
        // P2 泛型方法（同 class 成员解析）：方法级类型形参记入 Member::Method.targs
        let method_targs = if self.at("<") {
            let gs = self.parse_generics()?;
            self.nl();
            gs
        } else {
            Vec::new()
        };
        if self.at("(") {
            let params = self.parse_params()?;
            self.nl();
            let body = self.parse_block()?;
            return Ok(Some(self.nn(
                nm.clone(),
                Member::Method {
                    vis: None,
                    method_kind: MethodKind::Plain,
                    ret: ty,
                    name: nm.text().to_string(),
                    targs: method_targs,
                    params,
                    body,
                },
            )));
        }
        if self.at("=") {
            self.err("E3007", None, "文稿 3.3", "字段不能有初值（在构造函数里赋值）", &[]);
            self.advance();
            self.nl();
            self.parse_expr()?;
        }
        // P0-8：位域宽度（仅 struct/union 成员：`int x : 3`）
        let mut bit_width: Option<u32> = None;
        if self.at(":") {
            self.advance();
            self.nl();
            let bt = self.expect("INT", None)?;
            let raw = match &bt.val {
                TokVal::Int { raw, .. } => raw.clone(),
                _ => bt.text().to_string(),
            };
            bit_width = Some(raw.parse::<u32>().unwrap_or(0));
        }
        self.expect_term();
        Ok(Some(self.nn(
            nm.clone(),
            Member::Field { vis: None, ty, name: nm.text().to_string(), init: None, bit_width, volatile },
        )))
    }

    fn parse_interface(&mut self, vis: Option<String>, attrs: Vec<Attr>) -> PResult<N<Item>> {
        let t = self.expect("interface", None)?;
        let name = self.expect_ident("interface 名")?;
        let generics = self.parse_generics()?;
        let mut extends = Vec::new();
        self.nl();
        // 方案 A：interface 继承也统一用 `:`
        if self.at(":") {
            self.advance();
            extends.push(self.parse_type()?);
            while self.accept(",").is_some() {
                self.nl();
                extends.push(self.parse_type()?);
            }
        }
        self.nl();
        self.expect("{", None)?;
        let mut methods = Vec::new();
        loop {
            self.nl();
            if self.at("}") || self.at("EOF") {
                break;
            }
            match self.parse_interface_member(name.text()) {
                Ok(Some(m)) => methods.push(m),
                Ok(None) => {}
                Err(e) => {
                    self.report(&e);
                    self.sync();
                }
            }
        }
        self.expect("}", None)?;
        Ok(self.nn(
            t,
            Item::InterfaceDecl { vis, name: name.text().to_string(), generics, extends, methods, attrs },
        ))
    }

    fn parse_interface_member(&mut self, interface_name: &str) -> PResult<Option<N<MethodSig>>> {
        // interface 成员一律 public，无需可见性修饰词
        // 方案 B：interface 不能有构造函数（类名同名语法）
        if self.tok(0).is("IDENT") && self.tok(0).text() == interface_name && self.tok(1).is("(") {
            let bad = self.advance();
            self.err("E3032", Some(&bad), "文稿 6.3", "interface 不能有构造函数", &[]);
            self.parse_params()?;
            return Ok(None);
        }
        let ty = self.parse_type()?;
        let nm = self.expect_ident("方法名")?;
        let params = self.parse_params()?;
        let mut body = None;
        self.nl();
        if self.at("{") {
            body = Some(self.parse_block()?);
        }
        self.expect_term();
        Ok(Some(self.nn(
            nm.clone(),
            MethodSig { ret: ty, name: nm.text().to_string(), params, default_body: body },
        )))
    }

    fn parse_enum(&mut self, vis: Option<String>, attrs: Vec<Attr>) -> PResult<N<Item>> {
        let t = self.expect("enum", None)?;
        let name = self.expect_ident("enum 名")?;
        self.nl();
        self.expect("{", None)?;
        let mut variants = Vec::new();
        let mut variant_vals: Vec<Option<i128>> = Vec::new();
        loop {
            self.nl();
            if self.at("}") {
                break;
            }
            let v = self.expect_ident("枚举成员")?;
            // 显式判别值：`Red = 1`、`FLAG = 0x10`、`NEG = -3`。P0 仅接受整数字面量
            // （可带一元负号）；表达式、常量引用与载荷 `(` 仍不支持（E3031）。
            let mut vval: Option<i128> = None;
            if self.at("=") {
                self.advance();
                let neg = if self.at("-") { self.advance(); true } else { false };
                let vt = self.expect("INT", Some("枚举判别值必须是整数字面量（如 `= 1`、`= 0x10`）"))?;
                let value = match &vt.val {
                    TokVal::Int { value, .. } => *value,
                    _ => 0,
                };
                vval = Some(if neg { -value } else { value });
            } else if self.at("(") {
                self.err("E3031", None, "文稿 6.4", "enum 成员不能带载荷（tagged enum 暂不支持）", &[]);
                self.accept("(");
                while !self.at(")") && !self.at("EOF") {
                    self.advance();
                }
                self.expect(")", None)?;
            }
            variants.push(v.text().to_string());
            variant_vals.push(vval);
            self.nl();
            if self.accept(",").is_none() {
                break;
            }
        }
        self.nl();
        self.expect("}", None)?;
        Ok(self.nn(
            t,
            Item::EnumDecl { vis, name: name.text().to_string(), variants, variant_vals, attrs },
        ))
    }

    fn parse_type_alias(&mut self, vis: Option<String>, attrs: Vec<Attr>) -> PResult<N<Item>> {
        let t = self.expect("type", None)?;
        let name = self.expect_ident("类型名")?;
        let generics = self.parse_generics()?;
        self.expect("=", None)?;
        self.nl();
        let target = self.parse_type()?;
        Ok(self.nn(
            t,
            Item::TypeAlias {
                vis,
                name: name.text().to_string(),
                generics,
                target,
                attrs,
            },
        ))
    }

    /// `extension String { ... }`：为已存在类型追加实例方法。
    /// 成员只能是方法（不含字段、构造函数、嵌套类型），且不允许 static/override/abstract。
    /// `extern "C" { int puts(string s); ... }`：外部 C 函数声明块。
    /// `extern "C" { int puts(string s); ... }`：外部 C 函数声明块（原有块形式）。
    /// 链式单函数语法糖（借鉴 Groovy/D）：`extern "C" int puts(string s)`（无大括号）。
    /// 链式形式下分号可选，每个声明生成一个单函数 ExternBlock，sema 统一注册 is_extern。
    fn parse_extern_block(&mut self, _vis: Option<String>, attrs: Vec<Attr>) -> PResult<N<Item>> {
        let t = self.expect("extern", None)?;
        self.expect_string_lit("C", None)?;
        self.nl();

        // 链式单函数声明：extern "C" int puts(string s)  （无大括号）
        if !self.at("{") {
            let func = self.parse_extern_func_single()?;
            self.nl();
            let _ = self.accept(";"); // 链式形式分号可选
            self.nl();
            return Ok(self.nn(t, Item::ExternBlock { funcs: vec![func], attrs }));
        }

        // 块形式：extern "C" { int puts(string s); ... }
        self.expect("{", None)?;
        self.nl();
        let mut funcs: Vec<N<Item>> = Vec::new();
        while !self.at("}") && !self.at("EOF") {
            funcs.push(self.parse_extern_func_single()?);
            self.nl();
            if self.accept(";").is_none() {
                let tk = self.tok(0).clone();
                self.err("E3047", Some(&tk), "文稿 15.1", "`extern` 函数声明后缺少 `;`", &[]);
            }
            self.nl();
        }
        self.expect("}", None)?;
        Ok(self.nn(t, Item::ExternBlock { funcs, attrs }))
    }

    /// 解析单个 extern "C" 函数声明：`int puts(string s)`（无函数体，不处理分号）。
    fn parse_extern_func_single(&mut self) -> PResult<N<Item>> {
        let ret = self.parse_type()?;
        let name = self.expect_ident("函数名")?;
        let generics = self.parse_generics()?;
        if !generics.is_empty() {
            self.err("E3033", Some(&name), "文稿 15.1", "`extern` 函数不支持泛型", &[]);
        }
        let params = self.parse_params()?;
        self.nl();
        if self.at("{") {
            let tk = self.tok(0).clone();
            self.err("E3046", Some(&tk), "文稿 15.1", "`extern` 函数不能有函数体，只能声明", &[]);
            // 跳过函数体以便同步
            let _ = self.parse_block();
        }
        self.nl();
        Ok(self.nn(
            name.clone(),
            Item::FuncDecl {
                implicit: false,
                vis: None,
                ret,
                name: name.text().to_string(),
                generics,
                params,
                body: Block { tok: name.clone(), stmts: Vec::new() },
                attrs: Vec::new(),
            },
        ))
    }

    /// `macro name(a, b) { ... }`：编译期宏（P1 宏系统 v1/v2）。
    /// 形参是裸标识符（无类型——宏是 AST 级替换，类型由调用点决定）；
    /// 宏体两种形态（P1 v2 语句宏）：
    /// - 体为单个表达式且其后紧跟 `}` → 表达式宏（v1，表达式位置调用）
    /// - 否则按语句块解析 → 语句宏（v2，语句位置调用，可含多条语句）
    /// 判定用 mark/reset 试探：先试表达式，`}` 不紧跟则回退走块解析。
    /// 调用点展开由 expand.rs 统一完成。
    fn parse_macro_decl(&mut self) -> PResult<N<Item>> {
        let t = self.expect("macro", None)?;
        let name = self.expect_ident("宏名")?;
        self.expect("(", None)?;
        self.nl();
        let mut params: Vec<String> = Vec::new();
        while !self.at(")") {
            self.nl();
            let p = self.expect_ident("宏参数")?;
            params.push(p.text().to_string());
            self.nl();
            if self.accept(",").is_none() {
                break;
            }
        }
        self.nl();
        self.expect(")", None)?;
        self.nl();
        // 试探 1：单表达式宏体（`{ 表达式 }`，表达式解析成功且紧跟 `}`）
        // 失败则回退到 `{` 之前，按语句块整体重解析（复用 parse_block 的错误恢复）
        let m = self.mark();
        let expr_body = {
            self.expect("{", None)?;
            self.nl();
            match self.parse_expr() {
                Ok(e) => {
                    self.nl();
                    if self.at("}") {
                        self.expect("}", None)?;
                        Some(e)
                    } else {
                        None
                    }
                }
                Err(_) => None,
            }
        };
        let body = match expr_body {
            Some(e) => crate::frontend::ast::MacroBody::Expr(e),
            None => {
                self.reset(m);
                let blk = self.parse_block()?;
                if blk.stmts.is_empty() {
                    let tk = self.tok(0).clone();
                    self.err("E2020", Some(&tk), "L-macro",
                        "宏体不能为空（单表达式 `{ 表达式 }` 或语句块 `{ 语句; ... }`）", &[]);
                }
                crate::frontend::ast::MacroBody::Block(blk)
            }
        };
        Ok(self.nn(
            t,
            Item::MacroDecl { name: name.text().to_string(), params, body },
        ))
    }

    /// 期望当前 token 为给定种类之一。
    fn expect_one_of(&mut self, kinds: &[&str]) -> PResult<Tok> {
        let t = self.tok(0).clone();
        for k in kinds {
            if t.kind == *k {
                return Ok(self.advance());
            }
        }
        self.fail("E2001", &t, "G-1", "期望 {0}，得到 `{1}`",
            &[&kinds.join("/"), &display_tok(&t)])
    }

    // ---------------- 类型 ----------------

    fn parse_type(&mut self) -> PResult<TPtr> {
        let mut t = self.parse_prim_type()?;
        loop {
            if self.at("?") {
                let tok = t.tok.clone();
                self.advance();
                t = self.ne(tok, Ty::Nullable { inner: t })?;
            } else if self.at("[") {
                let tok = t.tok.clone();
                self.advance();
                self.nl();
                if self.at("]") {
                    self.advance();
                    t = self.ne(tok, Ty::Array { elem: t, len: None })?;
                } else {
                    let e = self.parse_expr()?;
                    self.nl();
                    self.expect("]", None)?;
                    t = self.ne(tok, Ty::Array { elem: t, len: Some(e) })?;
                }
            } else if self.at("*") {
                // 指针类型后缀：`int*`、`int[]*`、`int*?`
                let tok = t.tok.clone();
                self.advance();
                t = self.ne(tok, Ty::Ptr { inner: t })?;
            } else if self.at("|") {
                // P7 联合类型 `A | B | C`：扁平成员列表，去重由 t_union 处理
                let tok = t.tok.clone();
                self.advance(); // 消耗 "|"
                self.nl();
                let mut members: Vec<TPtr> = match &t.k {
                    Ty::Union { members } => members.clone(),
                    _ => vec![t],
                };
                loop {
                    let rhs = self.parse_prim_type()?;
                    match &rhs.k {
                        Ty::Union { members: rhs_members } => members.extend(rhs_members.clone()),
                        _ => members.push(rhs),
                    }
                    if !self.at("|") {
                        break;
                    }
                    self.advance();
                    self.nl();
                }
                t = self.ne(tok, Ty::Union { members })?;
            } else {
                break;
            }
        }
        Ok(t)
    }

    fn parse_prim_type(&mut self) -> PResult<TPtr> {
        // `func` 在词法上是 IDENT（保留类型名表），这里按文本识别——
        // 语法：`func(参数类型...) 返回类型`（文稿 4.1）
        let at_func = self.at("func") || (self.at("IDENT") && self.tok(0).text() == "func");
        if at_func {
            let t = self.advance();
            self.expect("(", None)?;
            self.nl();
            let mut ps = Vec::new();
            let mut variadic = false;
            while !self.at(")") {
                self.nl();
                // C 兼容：`func(void) R` 等价于 `func() R`（`void` 是唯一参数时）
                if ps.is_empty() && self.at("IDENT") && self.tok(0).text() == "void" {
                    let save = self.p;
                    self.advance();
                    self.nl();
                    if self.at(")") {
                        break;
                    }
                    self.p = save;
                }
                // 函数类型末尾 `...`：C 变参函数类型（如 `func(string, ...) int`）
                if self.at("...") {
                    self.advance();
                    variadic = true;
                    self.nl();
                    let _ = self.accept(",");
                    self.nl();
                    break;
                }
                ps.push(self.parse_type()?);
                self.nl();
                if self.accept(",").is_none() {
                    break;
                }
                self.nl();
            }
            self.expect(")", None)?;
            self.nl();
            let ret = self.parse_type()?;
            return self.ne(t, Ty::Func { params: ps, ret, varargs: variadic });
        }
        // P0：`auto` 关键字已废除，类型推断统一使用 `var`
        if self.at("auto") || (self.at("IDENT") && self.tok(0).text() == "auto") {
            let t = self.advance();
            return self.fail::<TPtr>("E4001", &t, "P0-1", "`auto` 关键字不支持，请使用 `var` 进行类型推断", &[]);
        }
        // `drop T*`：带作用域自动释放的指针修饰符。离开作用域自动 ax_free。
        if self.at("drop") || (self.at("IDENT") && self.tok(0).text() == "drop") {
            let t = self.advance(); // 消耗 "drop"
            let inner = self.parse_type()?; // 解析完整内层类型（含 * 等后缀）
            return self.ne(t, Ty::Drop { inner });
        }
        // P4-C 切片类型：`slice<T>`，如 `slice<int>`、`slice<string>`
        if self.at("IDENT") && self.tok(0).text() == "slice" && self.tok(1).is("<") {
            let t = self.advance(); // 消耗 "slice"
            self.expect("<", None)?;
            self.nl();
            let elem = self.parse_type()?;
            self.nl();
            self.expect_gt()?;
            return self.ne(t, Ty::Slice { elem });
        }
        // Map 类型：`map<K, V>`，如 `map<string, int>`、`map<int, string[]>`
        if self.at("IDENT") && self.tok(0).text() == "map" && self.tok(1).is("<") {
            let t = self.advance(); // 消耗 "map"
            self.expect("<", None)?;
            self.nl();
            let k = self.parse_type()?;
            self.nl();
            self.expect(",", None)?;
            self.nl();
            let v = self.parse_type()?;
            self.nl();
            self.expect_gt()?;
            return self.ne(t, Ty::Map { k, v });
        }
        if self.at("(") {
            let t = self.advance();
            self.nl();
            let first = self.parse_type()?;
            self.nl();
            if self.at(",") {
                let mut elems = vec![first];
                while self.accept(",").is_some() {
                    self.nl();
                    if self.at(")") {
                        break;
                    }
                    elems.push(self.parse_type()?);
                    self.nl();
                }
                self.expect(")", None)?;
                return self.ne(t, Ty::Tuple { elems });
            }
            self.expect(")", None)?;
            return Ok(first);
        }
        let t = self.tok(0).clone();
        let mut path = vec![self.expect_ident("类型名")?.text().to_string()];
        while self.at(".") && self.tok(1).is("IDENT") {
            self.advance();
            path.push(self.advance().text().to_string());
        }
        let mut args = Vec::new();
        if self.at("<") {
            args = self.parse_type_args()?;
        }
        self.ne(t.clone(), Ty::Named { path, args })
    }

    fn parse_type_args(&mut self) -> PResult<Vec<TPtr>> {
        self.expect("<", None)?;
        self.nl();
        let mut args = Vec::new();
        while !self.at(">") {
            self.nl();
            // const 泛型实参：整数字面量（如 `Buffer<int, 4>` 中的 `4`）
            if self.at("INT") {
                let t = self.advance();
                let val: i128 = t.text().parse().unwrap_or(0);
                args.push(self.ne(t.clone(), Ty::ConstInt { value: val })?);
            } else {
                args.push(self.parse_type()?);
            }
            self.nl();
            if self.accept(",").is_none() {
                break;
            }
        }
        self.nl();
        self.expect_gt()?;
        Ok(args)
    }

    // ---------------- 语句 ----------------

    /// 块解析入口：负责嵌套深度计数与上限截断。计数放在包装层（而非 inner 内），
    /// 保证 `?` 提前返回也不会泄漏 block_depth；mark/reset 回溯不影响该计数。
    fn parse_block(&mut self) -> PResult<Block> {
        // 已触发 E2025：不再递归、不再报错，逐层返回空块直到解栈完成。
        if self.depth_exceeded {
            return Ok(Block { tok: self.tok(0).clone(), stmts: Vec::new() });
        }
        if self.block_depth >= MAX_BLOCK_DEPTH {
            self.depth_exceeded = true;
            let t = self.tok(0).clone();
            self.err(
                "E2025",
                Some(&t),
                "G-16",
                "块嵌套深度超过 {0} 层（编译器递归解析上限），请拆分函数或减少嵌套",
                &[&MAX_BLOCK_DEPTH],
            );
            // 推到 EOF：上层 parse_block_inner 的循环会自然 break 并跳过 expect("}")，
            // 于是逐层返回空块，既不产生级联诊断，也不再增长栈深度。
            self.p = self.toks.len().saturating_sub(1);
            return Ok(Block { tok: t, stmts: Vec::new() });
        }
        self.block_depth += 1;
        let r = self.parse_block_inner();
        self.block_depth -= 1;
        r
    }

    fn parse_block_inner(&mut self) -> PResult<Block> {
        let t = self.expect("{", None)?;
        let mut stmts: Vec<SPtr> = Vec::new();
        loop {
            self.nl();
            if self.at("}") || self.at("EOF") {
                break;
            }
            // G-5：上一行已是完整语句，本行却以运算符开头 → E2003
            if LINE_START_ILLEGAL.contains(&self.tok(0).kind.as_str()) {
                let tk = self.tok(0).clone();
                let msg = crate::diag_msg::tr(
                    self.d.lang,
                    "E2003",
                    "行首不能是运算符 `{0}`（上一行已是完整语句；续行请把运算符留在行末）",
                    &[&tk.kind],
                );
                self.d.error(
                    "E2003",
                    msg,
                    &self.path,
                    tk.line,
                    tk.col,
                    tk.eline,
                    tk.ecol,
                    "G-5",
                );
                self.errors += 1;
                while !(self.at("NL") || self.at("EOF")) {
                    self.advance();
                }
                continue;
            }
            match self.parse_stmt() {
                // 历史行为（测试钉死）：expect_term 在 try 块内，出错恢复后不执行
                Ok(Some(s)) => {
                    stmts.push(Box::new(s));
                    self.expect_term();
                }
                Ok(None) => {
                    // 语句被同步跳过（如不支持的 match 已报 E2010 并跳过整个块），
                    // 不再 expect_term，避免把下一条语句的起始 token 误报为 E2002。
                    self.nl();
                }
                Err(e) => {
                    self.report(&e);
                    self.sync();
                }
            }
            if self.errors >= MAX_PARSE_ERRORS {
                break;
            }
        }
        // 触发深度上限后 token 流已推到 EOF，跳过 expect("}") 以免级联 E2001。
        if !self.depth_exceeded {
            self.expect("}", None)?;
        }
        Ok(Block { tok: t, stmts })
    }

    fn parse_stmt(&mut self) -> PResult<Option<N<Stmt>>> {
        // A4 语句级变量属性：@volatile int x = 0;（仅 @volatile 可用在语句级）。
        // 精简单独解析——顶层属性解析（parse_top_item）不复用，避免触碰 cfg 交织逻辑。
        let mut stmt_attrs: Vec<Attr> = Vec::new();
        while self.at("ATTR") {
            let at = self.advance();
            if at.text() != "volatile" && at.text() != "threadLocal" {
                self.err("E3029", Some(&at), "L-23", "语句级只支持 `@volatile` / `@threadLocal` 属性（`@{0}` 只能用于函数或模块级声明）", &[&at.text()]);
            }
            let mut args = Vec::new();
            if self.accept("(").is_some() {
                self.nl();
                if !self.at(")") {
                    loop {
                        if self.at("STR") {
                            let t0 = self.advance();
                            let txt = match &t0.val {
                                TokVal::Str(parts) => {
                                    let mut s = String::new();
                                    for p in parts {
                                        if let StrPart::Text(x) = p {
                                            s.push_str(x);
                                        }
                                    }
                                    s
                                }
                                _ => t0.text().to_string(),
                            };
                            args.push(txt);
                        } else if self.at("INT") {
                            let t0 = self.advance();
                            let txt = match &t0.val {
                                TokVal::Int { raw, .. } => raw.clone(),
                                _ => t0.text().to_string(),
                            };
                            args.push(txt);
                        } else {
                            args.push(self.expect_ident("属性参数")?.text().to_string());
                        }
                        if self.accept(",").is_none() {
                            break;
                        }
                        self.nl();
                        if self.at(")") {
                            break;
                        }
                    }
                }
                self.expect(")", None)?;
            }
            stmt_attrs.push(Attr { tok: at.clone(), name: at.text().to_string(), args });
            self.nl();
        }
        let t = self.tok(0).clone();
        let k = t.kind.clone();
        if !stmt_attrs.is_empty() {
            // @volatile/@threadLocal 只能修饰变量声明。
            if !(self.at("IDENT") || k == "var") {
                let at = &stmt_attrs[0].tok;
                self.err("E3060", Some(at), "文稿 14", "`@volatile` / `@threadLocal` 只能修饰变量声明", &[]);
            }
        }
        if k == "{" {
            let b = self.parse_block()?;
            return Ok(Some(self.nn(t, Stmt::Block(b))));
        }
        // `while` 关键字已废除，模块级和函数内部均不支持
        if k == "while" {
            self.err("E2011", Some(&t), "文稿 9.1", "`while` 不支持，请使用 `for cond { }`", &[]);
            self.sync();
            return Ok(Some(self.nn(t.clone(), Stmt::Block(Block { tok: t.clone(), stmts: Vec::new() }))));
        }
        if k == "if" {
            let n = self.parse_if()?;
            return Ok(Some(self.nn(t, Stmt::If(Box::new(n)))));
        }
        if k == "match" {
            let n = self.parse_match()?;
            return Ok(Some(self.nn(t, Stmt::Match(Box::new(n)))));
        }
        if k == "for" {
            let f = self.parse_for(None)?;
            return Ok(Some(self.nn(t, f.k)));
        }
        if k == "go" {
            // `go f()` / `go f`：Go 风格协程启动，在新线程中执行调用，不等待返回。
            // `ctx` 参数可选：不传实参时由 codegen 传 NULL（0）作为上下文。
            self.advance();
            self.nl();
            let mut call = self.parse_expr()?;
            // 支持裸函数名 `go producer`，自动补括号为 `producer()`
            if matches!(&call.k, Expr::Path { .. }) {
                let args: Vec<N<Arg>> = vec![];
                call = self.ne(call.tok.clone(), Expr::Call { callee: call, args })?;
            }
            return Ok(Some(self.nn(t, Stmt::Go { call })));
        }
        if k == "select" {
            return Ok(Some(self.parse_select()?));
        }
        if k == "unsafe" {
            self.advance();
            self.nl();
            let body = self.parse_block()?;
            return Ok(Some(self.nn(t, Stmt::Unsafe { body })));
        }
        if k == "with" {
            self.advance();
            self.nl();
            let expr = self.parse_expr()?;
            if !self.at("as") {
                return self.fail("E3064", &self.tok(0), "G-1", "with 语句需要 `as` 绑定变量，如 `with expr as name { ... }`", &[]).map(Some);
            }
            self.advance();
            self.nl();
            let name_tok = self.expect_ident("with 绑定变量名")?;
            let name = name_tok.text().to_string();
            self.nl();
            let body = self.parse_block()?;
            return Ok(Some(self.nn(t, Stmt::With { expr, name, body })));
        }
        if k == "try" {
            let s = self.parse_try_catch(&t)?;
            return Ok(Some(self.nn(t, s)));
        }
        if k == "return" {
            self.advance();
            self.nl();
            if self.at("NL") || self.at(";") || self.at("}") || self.at("EOF") {
                return Ok(Some(self.nn(t, Stmt::Return { value: None })));
            }
            if self.at("throw") {
                self.advance(); // consume 'throw'
                self.nl();
                let tt = t.clone();
                // `throw` 作为表达式：throw error.Variant("msg") 或 throw "msg"
                let (variant, msg) = if self.at("IDENT") && self.tok(0).text() == "error" {
                    let (variant, msg) = self.parse_error_ctor_parts()?;
                    (variant, msg)
                } else {
                    let msg = self.parse_expr()?;
                    (String::new(), msg)
                };
                let throw_node = self.nn(tt, Expr::Throw { variant, msg });
                return Ok(Some(self.nn(t, Stmt::Return {
                    value: Some(Box::new(throw_node)),
                })));
            }
            let v = self.parse_expr()?;
            return Ok(Some(self.nn(t, Stmt::Return { value: Some(v) })));
        }
        if k == "throw" {
            self.advance();
            self.nl();
            // Swift/Kotlin 风格：`throw "msg"` 自动包装为 error.Invalid，返回 result<T> 失败值
            // 保留原有语法：`throw error.NotFound("msg")` 显式指定错误变体
            // throw 是 Never 表达式，作为语句时统一用 Stmt::Simple 包裹 Expr::Throw，
            // 避免与 Expr::Throw 维护两套重复结构。
            if self.at("IDENT") && self.tok(0).text() == "error" {
                let (variant, msg) = self.parse_error_ctor_parts()?;
                let throw_node = self.nn(t.clone(), Expr::Throw { variant, msg });
                return Ok(Some(self.nn(t.clone(), Stmt::Simple {
                    lhs: Box::new(throw_node),
                    op: None,
                    rhs: None,
                    incdec: None,
                })));
            } else {
                let msg = self.parse_expr()?;
                let throw_node = self.nn(t.clone(), Expr::Throw { variant: String::new(), msg });
                return Ok(Some(self.nn(t.clone(), Stmt::Simple {
                    lhs: Box::new(throw_node),
                    op: None,
                    rhs: None,
                    incdec: None,
                })));
            }
        }
        if k == "defer" {
            self.advance();
            self.nl();
            // `defer call`：作用域退出时总是执行（与 Go 的 defer 一致）。
            // 若需区分成功/失败路径，可在被延迟调用的函数内部读取 ax_scope_ok 标志。
            let call = self.parse_expr()?;
            return Ok(Some(self.nn(t, Stmt::Defer { call })));
        }
        if k == "break" {
            self.advance();
            let mut label = None;
            if self.at("IDENT") {
                label = Some(self.advance().text().to_string());
            }
            return Ok(Some(self.nn(t, Stmt::Break { label })));
        }
        if k == "continue" {
            self.advance();
            let mut label = None;
            if self.at("IDENT") {
                label = Some(self.advance().text().to_string());
            }
            return Ok(Some(self.nn(t, Stmt::Continue { label })));
        }
        // B2 块级编译期断言：`static_assert(cond, "msg");`（轻量档，语句级）。
        if k == "IDENT" && t.text() == "static_assert" && self.tok(1).is("(") {
            self.advance();
            let (cond, msg) = self.parse_static_assert_args()?;
            return Ok(Some(self.nn(t, Stmt::StaticAssert { cond, msg })));
        }
        // C 风格显式类型变量声明：`int y = 10`、`float x = 2.25`、`string s = "hello"`、
        // `int[] arr = []`、`int* p = &a`、`int[][] m = [][]`、`map<int,string> mp = {1: "a"}` 等
        // 也支持无初值声明：`int y;`、`string s;`（各类型按零值预设，sema 回填默认初值）
        // 试探性解析：先尝试 parse_type 解析完整类型（含 [] / * / 泛型后缀），
        // 若后面紧跟 IDENT，则视为变量声明；若 IDENT 后是 `(`，则是函数声明，回退。
        if k == "IDENT" {
            let m = self.mark();
            let ty_result = self.parse_type();
            match ty_result {
                Ok(ast_ty) => {
                    if self.tok(0).is("IDENT") {
                        // `TypeName funcName(...)` 是函数声明，回退
                        if self.tok(1).is("(") {
                            self.reset(m);
                    } else {
                        // C 风格多变量声明：`Type a = 1, b = 2, ...`
                        // 每个变量都必须有独立的初值，缺少任一初值时报 E3002。
                        let mut names: Vec<String> = Vec::new();
                        let mut inits: Vec<EPtr> = Vec::new();
                        loop {
                            let name_tok = self.expect_ident("变量名")?;
                            let name = name_tok.text().to_string();
                            names.push(name);
                            if !self.at("=") {
                                self.err(
                                    "E3002",
                                    Some(&name_tok),
                                    "文稿 3.3",
                                    "变量声明必须有初值",
                                    &[],
                                );
                                // 不 reset：self.reset(m) 会 truncate_to 删除刚报的 E3002。
                                return Ok(None);
                            }
                            self.advance();
                            self.nl();
                            let init = self.parse_expr()?;
                            inits.push(init);
                            if self.accept(",").is_none() {
                                break;
                            }
                            self.nl();
                        }
                        return Ok(Some(self.nn(t, Stmt::VarDecl {
                            names,
                            ty: Some(ast_ty),
                            inits,
                            attrs: vec![],
                            auto_drop: false,
                        })));
                    }
                    }
                    // 不是变量声明模式（如 foo() 函数调用、x = 1 赋值），回退
                    self.reset(m);
                }
                Err(_) => {
                    // 类型解析失败（如 if、for 等关键字不是类型名），回退
                    self.reset(m);
                }
            }
        }
        if k == "var" {
            self.advance();
            // 第一个变量名，带可选的 `: type` 类型注解
            let name = self.expect_ident_or_underscore_name("变量名")?;
            let ty = if self.at(":") {
                self.advance(); // 吃掉 ":"
                self.nl();
                Some(self.parse_type()?)
            } else {
                None
            };

            // ---------- 模式 B：`var name = init, name2 = init2, ...` ----------
            // 每个变量独立绑定初值。读完第一个变量名后，若下一个是 `=`，进入模式 B；
            // 若下一个是 `,`，进入模式 A（先读全部变量名，再统一读全部初值）。
            // 两者互斥，无歧义；100% 兼容现有语法：
            //   `var a, b = f()` 元组解构、`var a, b = 1, 2` 等均走模式 A，不受影响。
            if self.at("=") {
                let mut names = vec![name];
                let mut inits: Vec<EPtr> = Vec::new();
                self.advance(); // =
                self.nl();
                let init = self.parse_expr()?;
                inits.push(init);
                while self.accept(",").is_some() {
                    self.nl();
                    let next_name = self.expect_ident_or_underscore_name("变量名")?;
                    names.push(next_name);
                    self.expect("=", None)?;
                    self.nl();
                    let next_init = self.parse_expr()?;
                    inits.push(next_init);
                }
                // 单变量时保留类型注解；多变量时由 sema 逐个推断
                let var_ty = if names.len() == 1 { ty } else { None };
                return Ok(Some(self.nn(
                    t,
                    Stmt::VarDecl {
                        names,
                        ty: var_ty,
                        inits,
                        attrs: stmt_attrs,
                        auto_drop: false,
                    },
                )));
            }

            // ---------- 模式 A：原有逻辑 ----------
            // 支持 `var a, b = 1, 2`：多个变量名（逗号分隔）+ 多个初值（逗号分隔）
            // 支持 `var name [: type] = init`：可选的冒号类型注解
            // `var x: int;` 无初值但有显式类型，按类型零值预设（int→0, string→"", bool→false 等）
            // `var x;` 无类型无初值，无法推断，报 E3002
            // 当 names.len() > 1 且 inits.len() == 1 时，作为元组解构：var a, b = f()
            let mut names = vec![name];
            while self.accept(",").is_some() {
                self.nl();
                // 后续变量名暂不支持单独类型注解（与 Item::VarDecl 保持一致：单变量时保留类型）
                names.push(self.expect_ident_or_underscore_name("变量名")?);
            }
            // 必须有初值：var x = 1, y = 2 或 var a, b = f()
            // 无初值直接报 E3002
            let mut inits: Vec<EPtr> = Vec::new();
            self.expect("=", None)?;
            self.nl();
            inits.push(self.parse_expr()?);
            while self.accept(",").is_some() {
                self.nl();
                inits.push(self.parse_expr()?);
            }
            // 元组解构：var a, b = f()（多个名字，单个表达式初值）
            if names.len() > 1 && inits.len() == 1 {
                let init = inits.into_iter().next().unwrap();
                let pats: Vec<N<Pat>> = names
                    .into_iter()
                    .map(|name| {
                        let k = if name == "_" { Pat::Wild } else { Pat::Bind { name } };
                        self.nn(t.clone(), k)
                    })
                    .collect();
                let pat = Pat::Tuple { pats };
                return Ok(Some(self.nn(t, Stmt::VarTuple { pat, init })));
            }

            if names.len() != inits.len() && !inits.is_empty() {
                let tk = self.tok(0).clone();
                self.err(
                    "E4027",
                    Some(&tk),
                    "T-38",
                    "变量个数与初值个数不符：{0} 个变量，{1} 个初值",
                    &[&names.len(), &inits.len()],
                );
            }
            // 单变量时保留类型注解；多变量时由 sema 逐个推断（与 Item::VarDecl 一致）
            let var_ty = if names.len() == 1 { ty } else { None };
            return Ok(Some(self.nn(
                t,
                Stmt::VarDecl {
                    names,
                    ty: var_ty,
                    inits,
                    attrs: stmt_attrs,
                    auto_drop: false,
                },
            )));
        }
        // IDENT 开头的语句仅走表达式路径（赋值、函数调用等）。
        // `:=` 短变量声明已废除，统一用 `var name = init`。
        if k == "const" {
            return Ok(Some(self.parse_const_stmt()?));
        }
        // 标签：IDENT ':' for
        if k == "IDENT" && self.tok(1).is(":") && self.tok(2).is("for") {
            let label = self.advance().text().to_string();
            self.advance();
            let f = self.parse_for(Some(label))?;
            return Ok(Some(self.nn(t, f.k)));
        }
        // C 风格显式类型局部变量声明：`int x = 1`、`string s = "hello"` 等
        // 与 `var x : T = init` 等价，类型从显式注解获得（不靠推断）。
        // 若不匹配 `Type name = init` 形态，则回退并走表达式路径。
        if k == "IDENT" && self.tok(1).is("IDENT") {
            let m = self.mark();
            if let Ok(ast_ty) = self.parse_type() {
                if self.at("IDENT") {
                    let name_tok = self.tok(0).clone();
                    let name = name_tok.text().to_string();
                    self.advance();
                    if self.at("=") {
                        self.advance();
                        self.nl();
                        if let Ok(init) = self.parse_expr() {
                            return Ok(Some(self.nn(
                                t.clone(),
                                Stmt::VarDecl {
                                    names: vec![name],
                                    ty: Some(ast_ty),
                                    inits: vec![init],
                                    attrs: vec![],
                                    auto_drop: false,
                                },
                            )));
                        }
                    }
                    // 注意：缺少初值的情况由第 2148 行的 `if k == "IDENT"` 块统一报 E3002，
                    // 这里无需重复。
                }
            }
            self.reset(m);
        }
        // 兜底：属性未被声明消费（走到表达式路径）→ @volatile/@threadLocal 误用
        if !stmt_attrs.is_empty() {
            let at = &stmt_attrs[0].tok;
            self.err("E3060", Some(at), "文稿 14", "`@volatile` / `@threadLocal` 只能修饰变量声明", &[]);
        }
        // 表达式语句 / 赋值
        self.allow_incdec = true;
        let lhs = self.parse_expr();
        self.allow_incdec = false;
        let lhs = lhs?;
        // 检测多目标赋值：`a, b = rhs1, rhs2`（借鉴 Python 元组解构赋值）
        // 当 lhs 表达式后紧跟 `,` 且后面不是 `=` 时，进入多目标解析
        if self.at(",") {
            let mut lhs_vec = vec![lhs];
            while self.accept(",").is_some() {
                self.nl();
                let next_lhs = self.parse_expr()?;
                lhs_vec.push(next_lhs);
            }
            // 期望赋值操作符 `=`
            if !self.at("=") {
                let tk = self.tok(0).clone();
                self.err("E4001", Some(&tk), "文稿 3.3", "多目标赋值缺少 `=` 操作符", &[]);
            }
            let op = self.advance().kind.clone();
            self.nl();
            // 解析多个 rhs 表达式（逗号分隔），构建并行赋值
            let mut rhs_vec = vec![self.parse_expr()?];
            while self.accept(",").is_some() {
                self.nl();
                rhs_vec.push(self.parse_expr()?);
            }
            if lhs_vec.len() != rhs_vec.len() {
                let tk = self.tok(0).clone();
                self.err("E4027", Some(&tk), "T-38", "元组赋值左右两侧个数不符：{0} 个目标，{1} 个值", &[&lhs_vec.len(), &rhs_vec.len()]);
            }
            return Ok(Some(self.nn(
                t,
                Stmt::TupleAssign { lhs: lhs_vec, rhs: rhs_vec },
            )));
        }
        // `:=` 短变量声明已废除：`sum := 0`、`i := 0` 等应明确报错，而非误报 E2002。
        if self.at(":") {
            let tk = self.tok(0).clone();
            self.err(
                "E2001",
                Some(&tk),
                "文稿 3.3",
                "不支持 `:=` 语法，请使用 `var name = init` 或 `int name = init`",
                &[],
            );
            // 消费 `:` 和可能的 `=`，避免级联错误
            self.advance();
            if self.at("=") {
                self.advance();
            }
            self.nl();
            // 尝试解析 rhs 以同步，避免把后续 token 当成新语句
            let _ = self.parse_expr();
            return Ok(Some(self.nn(t, Stmt::Simple { lhs, op: None, rhs: None, incdec: None })));
        }

        if self.at("=")
            || self.at("+=")
            || self.at("-=")
            || self.at("*=")
            || self.at("/=")
            || self.at("%=")
            || self.at("??=")
        {
            let op = AssignOp::from_str(&self.advance().kind).expect("赋值运算符 token 应始终可解析");
            self.nl();
            let rhs = self.parse_expr()?;
            // G-19：链式赋值 a = b = c，a = (b = c) 中 b = c 用作表达式，应报 E4001
            if self.at("=") || self.at("+=") || self.at("-=") || self.at("*=") || self.at("/=") || self.at("%=") {
                let tk = self.tok(0).clone();
                self.err("E4001", Some(&tk), "文稿 3.3", "赋值不能作为表达式（不支持链式赋值 `a = b = c`）", &[]);
                self.advance();
                self.nl();
                let _ = self.parse_expr();
            }
            return Ok(Some(self.nn(
                t,
                Stmt::Simple { lhs, op: Some(op), rhs: Some(rhs), incdec: None },
            )));
        }
        if self.at("++") || self.at("--") {
            let op = IncDecOp::from_str(&self.advance().kind).expect("自增自减运算符 token 应始终可解析");
            return Ok(Some(self.nn(
                t,
                Stmt::Simple { lhs, op: None, rhs: None, incdec: Some(op) },
            )));
        }
        Ok(Some(self.nn(t, Stmt::Simple { lhs, op: None, rhs: None, incdec: None })))
    }

    /// 语句级 `const`：与模块级 ConstDecl 同构（sema 走 check_local_const）。
    /// - `const MAX = 100`：类型推断
    /// - `const MAX: int = 100`：显式类型（冒号形式）
    /// 已废除 `const int MAX = 100`（类型名直接跟在 const 后）。
    fn parse_const_stmt(&mut self) -> PResult<N<Stmt>> {
        let t = self.expect("const", None)?;
        self.nl();

        let name = self.expect_ident("常量名")?;
        // 可选显式类型注解：const MAX: int = 100
        let ty = if self.at(":") {
            self.advance(); // 吃掉 ":"
            self.nl();
            Some(self.parse_type()?)
        } else {
            None
        };
        self.expect("=", None)?;
        self.nl();
        let init = self.parse_expr()?;
        Ok(self.nn(
            t,
            Stmt::Const { vis: None, ty, name: name.text().to_string(), init, attrs: Vec::new() },
        ))
    }

    fn parse_branch(&mut self, what: &str) -> PResult<Block> {
        if self.at("{") {
            return self.parse_block();
        }
        // 强制花括号（Rust/Go 风格）：所有 if/else/while 分支体必须用 `{}` 括起来。
        // 消除悬空 else 歧义，降低学习心智负担；单语句分支也不再允许省略。
        let t = self.tok(0).clone();
        self.fail("E2004", &t, "G-1", "{0} 必须用 `{{}}` 括起来（即使只有一条语句）", &[&what])
    }

    fn parse_if(&mut self) -> PResult<IfNode> {
        let t = self.expect("if", None)?;
        self.nl();
        // if 条件支持子表达式括号（如 `if (a+b)*c || d`），
        // 括号由表达式解析器（parse_paren_or_anon）正常处理。
        let cond = self.parse_expr()?;
        self.nl();
        // G-18：if 条件中不能出现赋值表达式（if a = b），应报 E4001 而非 E2004
        if self.at("=") || self.at("+=") || self.at("-=") || self.at("*=") || self.at("/=") || self.at("%=") {
            let tk = self.tok(0).clone();
            self.err("E4001", Some(&tk), "文稿 3.3", "赋值不能作为表达式（if 条件中不能写 `a = b`，请改为 `a == b`）", &[]);
            // 跳过赋值右侧表达式，直到 { 或 行尾，避免后续 parse_branch 误报 E2004
            while !self.at("{") && !self.at("NL") && !self.at("EOF") {
                self.advance();
            }
        }
        self.nl();
        let then_ = self.parse_branch("if 的分支体")?;
        let mut els = None;
        let save = self.p;
        self.nl();
        if self.at("else") {
            self.advance();
            self.nl();
            if self.at("if") {
                let inner = self.parse_if()?;
                let itok = self.tok(0).clone();
                els = Some(IfTail::If(Box::new(self.nn(itok, inner))));
            } else {
                els = Some(IfTail::Block(self.parse_branch("else 的分支体")?));
            }
        } else {
            self.p = save;
        }
        let _ = t;
        Ok(IfNode { cond, then_, els })
    }

    // ---------------- D 语言风格 static if ----------------

    /// `select { case ch <- v: { ... }; case v <- ch: { ... }; default: { ... } }`：
    /// Go 风格通道多路复用。每个 case 为一个通道收发操作 + 块体，default 为可选的
    /// 就绪为空时的分支。方向与 ChanOp 一致：lhs 为 Channel 为发送，rhs 为
    /// Channel 为接收。
    fn parse_select(&mut self) -> PResult<N<Stmt>> {
        let t = self.expect("select", None)?;
        self.nl();
        self.expect("{", None)?;
        self.nl();
        let mut cases: Vec<SelectCase> = Vec::new();
        let mut default: Option<Block> = None;
        loop {
            self.nl();
            if self.at("}") {
                break;
            }
            if self.at("case") {
                self.advance();
                self.nl();
                // lhs/rhs 仅为单边表达式，不可用 parse_expr（其 parse_chan_send 会把
                // `lhs <- rhs` 整个贪吃为 Expr::ChanSend，导致下文的 `<-` 检查失效）。
                let lhs = self.parse_bitor()?;
                if !self.at("<-") {
                    let tk = self.tok(0).clone();
                    return self.fail(
                        "E2001",
                        &tk,
                        "G-1",
                        "select case 需要 `<-` 通道操作，如 `case ch <- v: ...`",
                        &[],
                    );
                }
                self.advance(); // 消费 `<-`
                self.nl();
                let rhs = self.parse_expr()?;
                self.nl();
                self.expect(":", None)?;
                self.nl();
                let body = self.parse_block()?;
                cases.push(SelectCase {
                    lhs,
                    rhs,
                    body,
                });
            } else if self.at("default") {
                if default.is_some() {
                    let tk = self.tok(0).clone();
                    return self.fail("E2001", &tk, "G-1", "select 至多只能有一个 default 分支", &[]);
                }
                self.advance();
                self.nl();
                self.expect(":", None)?;
                self.nl();
                let body = self.parse_block()?;
                default = Some(body);
            } else {
                let tk = self.tok(0).clone();
                return self.fail("E2001", &tk, "G-1", "select 分支需以 `case` 或 `default` 开头", &[]);
            }
            self.nl();
        }
        self.expect("}", None)?;
        // 注意：不在此处 nl()，由调用方（parse_block_inner 的 expect_term）统一
        // 消费 `}` 后的换行；若在此处提前消费，会导致下一条语句被误报 E2002。
        Ok(self.nn(
            t,
            Stmt::Select { cases, default },
        ))
    }

    fn parse_for(&mut self, label: Option<String>) -> PResult<N<Stmt>> {
        let t = self.expect("for", None)?;
        self.nl();
        if self.at("{") {
            let body = self.parse_block()?;
            // `for { }` 死循环：CStyle 全空，cond=None 表示恒真（由 codegen 生成死循环）
            return Ok(self.nn(
                t,
                Stmt::For {
                    label,
                    kind: ForKind::CStyle { init: None, cond: None, step: None },
                    body,
                },
            ));
        }

        // ---------- 三段式 for：`for init; cond; step { }` ----------
        // 先保存位置，以便在不是三段式时回退到遍历/条件循环解析。
        let save = self.p;
        let init = self.parse_for_init()?;
        if self.accept(";").is_some() {
            // 确实是三段式 for，继续解析 cond 和 step
            self.nl();
            let cond = if self.at(";") {
                None
            } else {
                Some(self.parse_expr()?)
            };
            self.nl();
            self.expect(";", None)?;
            self.nl();
            let step = if self.at("{") {
                None
            } else {
                Some(self.parse_for_step()?)
            };
            self.nl();
            let body = self.parse_block()?;
            // `for ; ; { }`（CStyle 全空，init/cond/step 均为 None）语义与 `for { }`
            // 相同（死循环），直接生成 Stmt::For::CStyle 全空。
            if init.is_none() && cond.is_none() && step.is_none() {
                return Ok(self.nn(
                    t,
                    Stmt::For {
                        label,
                        kind: ForKind::CStyle { init: None, cond: None, step: None },
                        body,
                    },
                ));
            }
            return Ok(self.nn(
                t,
                Stmt::For {
                    label,
                    kind: ForKind::CStyle { init, cond, step },
                    body,
                },
            ));
        }
        // 不是三段式 for，回退到现有的遍历 / 条件循环解析。
        self.p = save;

        // 键值遍历：`for k, v in iter { ... }` 无括号，与 if/while 不加括号风格统一
        if self.at("IDENT") && self.tok(1).is(",") && self.tok(2).is("IDENT") {
            let v1 = self.expect_ident("循环变量")?.text().to_string();
            self.expect(",", None)?;
            self.nl();
            let v2 = self.expect_ident("循环变量")?.text().to_string();
            self.expect("in", None)?;
            self.nl();
            let it = self.parse_expr()?;
            self.nl();
            let body = self.parse_block()?;
            return Ok(self.nn(
                t,
                Stmt::For { label, kind: ForKind::Iter { var: v1, var2: Some(v2), iterable: it }, body },
            ));
        }
        // 单变量遍历：`for v in iter { ... }`
        if self.at("IDENT") && self.tok(1).is("in") {
            let v = self.expect_ident("循环变量")?.text().to_string();
            self.expect("in", None)?;
            self.nl();
            let it = self.parse_expr()?;
            self.nl();
        let body = self.parse_block()?;
        let kind = match &it.k {
            // `for i in lo..hi.step(N)`：Range 带显式步长
            Expr::MethodCall { recv, name, args, .. }
                if name == "step" && args.len() == 1 =>
            {
                match &recv.k {
                    Expr::Range { lo, hi, inclusive } => ForKind::Range {
                        var: v,
                        lo: lo.clone(),
                        hi: hi.clone(),
                        inclusive: *inclusive,
                        step: Some(args[0].k.expr.clone()),
                    },
                    _ => ForKind::Iter { var: v, var2: None, iterable: it },
                }
            }
            Expr::Range { lo, hi, inclusive } => {
                // 未显式写 .step(N) 时，默认步长为 1，避免 codegen 产生 i = i + 0 的死循环
                let mut step: Option<EPtr> = None;
                let mut actual_hi = hi.clone();
                if let Expr::MethodCall { recv, name, args, .. } = &hi.k {
                    if name == "step" && args.len() == 1 {
                        step = Some(args[0].k.expr.clone());
                        actual_hi = recv.clone();
                    }
                }
                let step = step.unwrap_or_else(|| Box::new(self.nn(t.clone(), Expr::IntLit { value: 1, raw: "1".to_string() })));
                ForKind::Range {
                    var: v,
                    lo: lo.clone(),
                    hi: actual_hi,
                    inclusive: *inclusive,
                    step: Some(step),
                }
            }
            _ => ForKind::Iter { var: v, var2: None, iterable: it },
        };
            Ok(self.nn(t, Stmt::For { label, kind, body }))
        } else {
            // 条件循环：`for cond { ... }`，等价于旧 `while cond { ... }`
            // 条件表达式支持子表达式括号（如 `for (a+b)*c || d`），
            // 括号由表达式解析器（parse_paren_or_anon）正常处理。
            // `for cond { }` 是条件循环，生成 CStyle { init: None, cond: Some(cond), step: None }；
            // 所有关系运算符（> >= < <= != == 等）均可作为条件，不再区别对待。
            let cond = self.parse_expr()?;
            self.nl();
            let body = self.parse_block()?;
            Ok(self.nn(
                t,
                Stmt::For {
                    label,
                    kind: ForKind::CStyle { init: None, cond: Some(cond), step: None },
                    body,
                },
            ))
        }
    }

    /// 解析三段式 for 的 init 部分（在 `;` 之前）。
    /// 支持：
    ///   - 空（下一个是 `;`）→ 返回 None
    ///   - `var name = expr`
    ///   - `Type name = expr`（C 风格显式类型，如 `int i = 0`、`int[] arr = []`）
    ///   - 普通表达式（如 `j`、`i = 0`，i 需在外层已声明）
    fn parse_for_init(&mut self) -> PResult<Option<ForInit>> {
        // 空 init：下一个是 `;`
        if self.at(";") {
            return Ok(None);
        }
        // `var name = expr`
        if self.at("var") {
            self.advance(); // var
            self.nl();
            let name = self.expect_ident("循环变量")?.text().to_string();
            self.nl();
            self.expect("=", None)?;
            self.nl();
            let init = self.parse_expr()?;
            return Ok(Some(ForInit::VarDecl {
                names: vec![name],
                ty: None,
                inits: vec![init],
                attrs: vec![],
                auto_drop: false,
            }));
        }
        // `:=` 短变量声明已废除：`for j := 0;` 应明确报错，避免被 parse_type 误当作类型名
        if self.at("IDENT") && self.tok(1).is(":") {
            let tk = self.tok(1).clone();
            self.err(
                "E2001",
                Some(&tk),
                "文稿 3.3",
                "不支持 `:=` 语法，请使用 `var name = init` 或 `int name = init`",
                &[],
            );
            // 消费 `:` 和 `=`，同步到表达式结束（分行或 `;`）
            self.advance(); // :
            if self.at("=") {
                self.advance(); // =
            }
            while !self.at(";") && !self.at("NL") && !self.at("EOF") {
                self.advance();
            }
            // 返回占位符，避免上层级联错误
            let dummy_expr = Box::new(N { id: 0, tok: tk.clone(), k: Expr::Path { segs: vec!["_".to_string()], args: Vec::new() } });
            return Ok(Some(ForInit::Expr { expr: dummy_expr }));
        }
        // C 风格显式类型声明：`int i = 0`、`int[] arr = []`、`int* p = &a` 等
        // 试探性解析：先尝试 parse_type 解析完整类型（含 [] / * / 泛型后缀），
        // 若后面紧跟 IDENT =，则视为变量声明；否则回退，按普通表达式处理。
        // 注意：parse_type 可能在遇到 `Type < x` 这种非泛型形态时部分消耗 token 后报错，
        // 因此无论 Ok 还是 Err，只要不是 `Type name = init` 形态，都必须 reset(m)。
        if self.at("IDENT") {
            let m = self.mark();
            let ty_result = self.parse_type();
            match ty_result {
                Ok(ast_ty) => {
                    if self.tok(0).is("IDENT") && self.tok(1).is("=") {
                        let name_tok = self.expect_ident("循环变量")?;
                        let name = name_tok.text().to_string();
                        self.expect("=", None)?;
                        self.nl();
                        let init = self.parse_expr()?;
                        return Ok(Some(ForInit::VarDecl {
                            names: vec![name],
                            ty: Some(ast_ty),
                            inits: vec![init],
                            attrs: vec![],
                            auto_drop: false,
                        }));
                    }
                }
                Err(_) => {}
            }
            // 不是变量声明模式（或 parse_type 失败），回退到标记位置
            self.reset(m);
        }

        // 普通表达式 init（如 `j`、`i = 0`，i 需在外层已声明）
        // 先检查 `IDENT = expr` 赋值表达式（parse_expr 不处理 `=` 作为中缀运算符）
        if self.at("IDENT") && self.tok(1).is("=") {
            let lhs_tok = self.tok(0).clone();
            let lhs_name = self.expect_ident("循环变量")?.text().to_string();
            self.advance(); // =
            self.nl();
            let rhs = self.parse_expr()?;
            let lhs = self.ne(lhs_tok.clone(), Expr::Path { segs: vec![lhs_name], args: Vec::new() })?;
            let assign = self.ne(lhs_tok, Expr::Binary { op: BinaryOp::Assign, lhs, rhs })?;
            return Ok(Some(ForInit::Expr { expr: assign }));
        }
        // `:=` 短变量声明已废除：`for j := 0;` 应明确报错
        if self.at("IDENT") && self.tok(1).is(":") {
            let tk = self.tok(1).clone();
            self.err(
                "E2001",
                Some(&tk),
                "文稿 3.3",
                "不支持 `:=` 语法，请使用 `var name = init` 或 `int name = init`",
                &[],
            );
            // 消费 `:` 和可能的 `=`，同步到表达式结束
            self.advance(); // :
            if self.at("=") {
                self.advance(); // =
            }
            self.nl();
            let _ = self.parse_expr();
            // 返回一个占位符，避免上层继续解析产生级联错误
            let dummy = self.ne(
                tk.clone(),
                Expr::Path { segs: vec![tk.text().to_string()], args: Vec::new() },
            );
            return Ok(Some(ForInit::Expr { expr: dummy.unwrap_or_else(|_| {
                // 构造一个最小的错误占位符
                Box::new(N { id: 0, tok: tk.clone(), k: Expr::Path { segs: vec!["_".to_string()], args: Vec::new() } })
            })}));
        }
        let expr = self.parse_expr()?;
        Ok(Some(ForInit::Expr { expr }))
    }

    /// 解析三段式 for 的 step 部分（在第二个 `;` 和 `{` 之间）。
    /// 支持 `i++` / `i--` 以及普通表达式（如 `i = i + 1`）。
    fn parse_for_step(&mut self) -> PResult<ForStep> {
        if self.at("IDENT") && (self.tok(1).is("++") || self.tok(1).is("--")) {
            let step_name = self.expect_ident("循环变量")?.text().to_string();
            let op_tok = self.advance(); // ++ 或 --
            let lhs = self.ne(op_tok.clone(), Expr::Path { segs: vec![step_name], args: Vec::new() })?;
            let op = IncDecOp::from_str(&op_tok.kind).unwrap_or(IncDecOp::PostInc);
            return Ok(ForStep::IncDec { lhs, op });
        }
        // 赋值表达式：`IDENT = expr`（如 `k = k + 2`）
        if self.at("IDENT") && self.tok(1).is("=") {
            let lhs_tok = self.tok(0).clone();
            let lhs_name = self.expect_ident("循环变量")?.text().to_string();
            self.advance(); // =
            self.nl();
            let rhs = self.parse_expr()?;
            let lhs = self.ne(lhs_tok.clone(), Expr::Path { segs: vec![lhs_name], args: Vec::new() })?;
            let assign = self.ne(lhs_tok, Expr::Binary { op: BinaryOp::Assign, lhs, rhs })?;
            return Ok(ForStep::Expr { expr: assign });
        }
        // 普通表达式
        let expr = self.parse_expr()?;
        Ok(ForStep::Expr { expr })
    }

    fn parse_match(&mut self) -> PResult<MatchNode> {
        let t = self.expect("match", None)?;
        self.nl();

        // match 条件支持子表达式括号（如 `match (a+b) { ... }`），
        // 括号由表达式解析器（parse_paren_or_anon）正常处理。
        // `match {` 仍表示 expressionless match（无条件表达式，等价 if 链）。

        // 判断是否有表达式：
        //   `match {` —— expressionless（无表达式 match）
        //   `match expr {` —— 有表达式但省略括号
        let scrutinee = if self.at("{") {
            None
        } else {
            let s = self.parse_expr()?;
            self.nl();
            Some(s)
        };

        self.nl();
        self.expect("{", None)?;
        let mut arms = Vec::new();
        loop {
            self.nl();
            if self.at("}") {
                break;
            }
            // _ 分支（通配符，原 default）：pats 为空表示兜底
            if self.at("_") {
                let wtk = self.advance();
                self.nl();
                self.expect("=>", None)?;
                self.nl();
                let mut body = self.parse_block()?;
                let mut fallthrough = false;
                if let Some(last) = body.stmts.last() {
                    if let Stmt::Simple { lhs, op: None, rhs: None, incdec: None } = &last.k {
                        if let Expr::Path { segs, .. } = &lhs.k {
                            if segs.len() == 1 && segs[0] == "fallthrough" {
                                fallthrough = true;
                                body.stmts.pop();
                            }
                        }
                    }
                }
                arms.push(MatchArm { tok: wtk, pats: Vec::new(), body, fallthrough });
                self.nl();
                continue;
            }
            // 值分支：v1, v2, ... => { body }
            // 或者类型分支：T [x] => { body }（类型 match，T 为类型名，可选绑定名 x）
            let mut pats: Vec<N<Pat>> = Vec::new();
            loop {
                // 类型 match：值后跟 RESERVED_TYPES 中的类型名
                if self.at("IDENT") && RESERVED_TYPES.contains(&self.tok(0).text()) {
                    let ty = self.parse_type()?;
                    // 可选绑定名：int x => 或 int x,
                    let bind = if self.at("IDENT")
                        && (self.tok(1).is("=>") || self.tok(1).is(","))
                    {
                        Some(self.advance().text().to_string())
                    } else {
                        None
                    };
                    pats.push(self.nn(t.clone(), Pat::Type { ty, bind: bind.unwrap_or_default() }));
                } else {
                    // 值 match：接受任意表达式
                    // 若是结构体/元组解构模式（`Type { ... }` 或 `(p, p, ...)`），优先按模式解析
                    let pat = if self.at("(")
                        || (self.at("IDENT") && self.tok(1).is("{"))
                    {
                        self.parse_single_pattern()?
                    } else {
                        let expr = self.parse_expr()?;
                        self.nn(t.clone(), Pat::Lit { expr })
                    };
                    pats.push(pat);
                }
                self.nl();
                if self.accept(",").is_none() {
                    break;
                }
                self.nl();
            }

            self.nl();
            self.expect("=>", None)?;
            self.nl();
            let mut body = self.parse_block()?;

            // 检查 fallthrough：分支体最后一条语句若为 `fallthrough` 标识符，则移除并标记
            let mut fallthrough = false;
            if let Some(last) = body.stmts.last() {
                if let Stmt::Simple { lhs, op: None, rhs: None, incdec: None } = &last.k {
                    if let Expr::Path { segs, .. } = &lhs.k {
                        if segs.len() == 1 && segs[0] == "fallthrough" {
                            fallthrough = true;
                            body.stmts.pop();
                        }
                    }
                }
            }

            arms.push(MatchArm { tok: t.clone(), pats, body, fallthrough });
            self.nl();
        }
        self.nl();
        self.expect("}", None)?;
        let _ = t;
        Ok(MatchNode { scrutinee, arms })
    }

    fn parse_pattern(&mut self) -> PResult<N<Pat>> {
        let t = self.tok(0).clone();
        let first = self.parse_single_pattern()?;
        // 多值替代：`1,3,6 =>` 表示任意一个匹配即可
        if self.accept(",").is_some() {
            let mut pats = vec![first];
            loop {
                self.nl();
                if self.at("=>") || self.at("}") || self.at("EOF") {
                    break;
                }
                pats.push(self.parse_single_pattern()?);
                if self.accept(",").is_none() {
                    break;
                }
            }
            return Ok(self.nn(t, Pat::Multi { pats }));
        }
        Ok(first)
    }

    /// 解析单个模式（不含逗号分隔的多值）
    fn parse_single_pattern(&mut self) -> PResult<N<Pat>> {
        let t = self.tok(0).clone();
        if self.at("_") {
            self.advance();
            return Ok(self.nn(t, Pat::Wild));
        }
        if t.is("INT") || t.is("FLOAT") || t.is("DEC") || t.is("STR")
            || (t.is("IDENT") && PRESET_LITERALS.contains(&t.text()))
        {
            let lo = self.parse_primary()?;
            if self.at("..") || self.at("..=") {
                let incl = self.advance().is("..=");
                self.nl();
                let hi = self.parse_primary()?;
                return Ok(self.nn(t, Pat::Range { lo, hi, inclusive: incl }));
            }
            return Ok(self.nn(t, Pat::Lit { expr: lo }));
        }
        // 元组解构模式：`(p1, p2, ...)`；单元素括号 `(p)` 降级为内层模式
        if self.at("(") {
            self.advance();
            let mut pats = Vec::new();
            loop {
                self.nl();
                if self.at(")") {
                    break;
                }
                pats.push(self.parse_single_pattern()?);
                self.nl();
                if self.accept(",").is_none() {
                    break;
                }
            }
            self.nl();
            self.expect(")", None)?;
            if pats.len() == 1 {
                return Ok(pats.into_iter().next().unwrap());
            }
            return Ok(self.nn(t, Pat::Tuple { pats }));
        }
        if t.is("IDENT") {
            // ok(x) / fail(x)
            if (t.text() == "ok" || t.text() == "fail") && self.tok(1).is("(") {
                self.advance();
                self.advance();
                let bind = self.expect_ident("绑定名")?.text().to_string();
                self.expect(")", None)?;
                let is_ok = t.text() == "ok";
                return Ok(self.nn(t, Pat::Result { is_ok, bind }));
            }
            // 结构体解构模式：`Type { f1: p1, f2: p2 }` 或 `mod.Type { f1: p1 }`
            // 先尝试解析类型路径，若紧跟 `{` 则为结构体模式，否则回溯
            let m = self.mark();
            let mut path = vec![self.advance().text().to_string()];
            while self.at(".") && self.tok(1).is("IDENT") {
                self.advance();
                path.push(self.advance().text().to_string());
            }
            if self.at("{") {
                self.advance(); // {
                let mut fields = Vec::new();
                loop {
                    self.nl();
                    if self.at("}") {
                        break;
                    }
                    let field_name_tok = self.expect_ident("字段名")?;
                    let field_name = field_name_tok.text().to_string();
                    let pat = if self.accept(":").is_some() {
                        self.parse_single_pattern()?
                    } else {
                        // 字段简写：`x` 等价于 `x: x`
                        self.nn(field_name_tok, Pat::Bind { name: field_name.clone() })
                    };
                    fields.push((field_name, pat));
                    self.nl();
                    if self.accept(",").is_none() {
                        break;
                    }
                }
                self.nl();
                self.expect("}", None)?;
                return Ok(self.nn(t, Pat::Struct { ty: path, fields }));
            }
            self.reset(m);
            // 枚举成员：Path '.' ident
            if self.tok(1).is(".") {
                let save = self.p;
                let mut path = vec![self.advance().text().to_string()];
                while self.at(".") && self.tok(1).is("IDENT") {
                    self.advance();
                    path.push(self.advance().text().to_string());
                }
                if path.len() >= 2 {
                    let variant = path.pop().unwrap();
                    return Ok(self.nn(t, Pat::Enum { ty: path, variant }));
                }
                self.p = save;
            }
            // 类型模式 vs 绑定（G-11）
            let m = self.mark();
            match self.parse_type() {
                Ok(ty) => {
                    if self.at("IDENT") {
                        let bind = self.advance().text().to_string();
                        return Ok(self.nn(t, Pat::Type { ty, bind }));
                    }
                    self.reset(m);
                }
                Err(_) => self.reset(m),
            }
            let name = self.expect_ident("模式")?;
            return Ok(self.nn(t, Pat::Bind { name: name.text().to_string() }));
        }
        self.fail("E2001", &t, "G-1", "非法的 match 模式", &[])
    }

    /// `try { } catch (error[.Variant] e) { } ... finally { }`
    fn parse_try_catch(&mut self, try_tok: &Tok) -> PResult<Stmt> {
        self.advance(); // try
        self.nl();
        let body = self.parse_block()?;
        let mut catches: Vec<crate::frontend::ast::CatchArm> = Vec::new();
        let mut finally: Option<Block> = None;
        loop {
            // 先记住位置：没有 catch/finally 时要把行尾换行留给 expect_term，
            // 否则上一条语句会被判成"未以换行或 `;` 结束"。
            let save = self.p;
            self.nl();
            if self.at("catch") {
                self.advance();
                self.nl();
                // catch 语法简化：
                //   catch error e { }           // 捕获全部错误（variant = None）
                //   catch error.NotFound e { }   // 捕获特定变体（variant = Some("NotFound")）
                //   catch NotFound e { }         // 省略 error. 前缀，等价于 catch error.NotFound e { }
                let first = self.tok(0).clone();
                if self.at("IDENT") && first.text() == "error" {
                    self.advance();
                    self.nl();
                    let mut variant_tok = first.clone();
                    let mut variant = None;
                    if self.at(".") {
                        self.advance();
                        self.nl();
                        let vt = self.expect_ident("错误变体")?;
                        variant = Some(vt.text().to_string());
                        variant_tok = vt;
                        self.nl();
                    }
                    let name_tok = self.expect_ident("catch 变量名")?;
                    let name = name_tok.text().to_string();
                    self.nl();
                    let b = self.parse_block()?;
                    catches.push(crate::frontend::ast::CatchArm {
                        variant,
                        variant_tok,
                        name,
                        name_tok,
                        body: b,
                    });
                    continue;
                }
                if self.at("IDENT") {
                    // 省略 error. 前缀：直接写变体名，如 `catch NotFound e`
                    let variant_name = first.text().to_string();
                    self.advance();
                    self.nl();
                    let name_tok = self.expect_ident("catch 变量名")?;
                    let name = name_tok.text().to_string();
                    self.nl();
                    let b = self.parse_block()?;
                    catches.push(crate::frontend::ast::CatchArm {
                        variant: Some(variant_name),
                        variant_tok: first,
                        name,
                        name_tok,
                        body: b,
                    });
                    continue;
                }
                return self.fail("E2001", &first, "文稿 10.2", "`catch` 的捕获类型必须是 `error`、`error.变体` 或直接写变体名（如 `NotFound`）", &[]);
            }
            if self.at("finally") {
                self.advance();
                self.nl();
                finally = Some(self.parse_block()?);
            } else {
                self.p = save;
            }
            break;
        }
        // 允许 `try { }` 单独出现（无 catch/finally）：错误自动向上传播
        // catches 为空时，codegen 会在 try 块后生成 rethrow 逻辑
        Ok(Stmt::TryCatch(Box::new(crate::frontend::ast::TryCatchNode {
            body,
            catches,
            finally,
        })))
    }

    fn parse_error_ctor_parts(&mut self) -> PResult<(String, EPtr)> {
        let t = self.tok(0).clone();
        if !(self.at("IDENT") && t.text() == "error") {
            return self.fail("E2001", &t, "文稿 10.1", "`throw` 后必须是 `error.变体(消息)`", &[]);
        }
        self.advance();
        self.expect(".", None)?;
        let variant = self.expect_ident("错误变体")?.text().to_string();
        self.expect("(", None)?;
        self.nl();
        let msg = self.parse_expr()?;
        self.nl();
        self.expect(")", None)?;
        Ok((variant, msg))
    }

    // ---------------- 表达式 ----------------

    pub(crate) fn parse_expr(&mut self) -> PResult<EPtr> {
        self.parse_range()
    }

    fn parse_range(&mut self) -> PResult<EPtr> {
        let lo = self.parse_ternary()?;
        if self.at("..") || self.at("..=") {
            let incl = self.advance().is("..=");
            self.nl();
            let hi = self.parse_ternary()?;
            let tok = lo.tok.clone();
            return self.ne(tok, Expr::Range { lo, hi, inclusive: incl });
        }
        Ok(lo)
    }

    fn parse_ternary(&mut self) -> PResult<EPtr> {
        let c = self.parse_coalesce()?;
        if self.at("?") {
            self.advance();
            self.nl();
            let th = self.parse_expr()?;
            self.nl();
            self.expect(":", None)?;
            self.nl();
            let el = self.parse_ternary()?;
            let tok = c.tok.clone();
            return self.ne(tok, Expr::Ternary { cond: c, then_: th, els: el });
        }
        Ok(c)
    }

    fn parse_coalesce(&mut self) -> PResult<EPtr> {
        let lhs = self.parse_or()?;
        if self.at("??") {
            self.advance();
            self.nl();
            let rhs = self.parse_coalesce()?;
            let tok = lhs.tok.clone();
            return self.ne(tok, Expr::Coalesce { lhs, rhs });
        }
        Ok(lhs)
    }

    fn parse_or(&mut self) -> PResult<EPtr> {
        let mut lhs = self.parse_and()?;
        while self.at("||") {
            self.advance();
            self.nl();
            let rhs = self.parse_and()?;
            let tok = lhs.tok.clone();
            lhs = self.ne(tok, Expr::Binary { op: BinaryOp::Or, lhs, rhs })?;
        }
        Ok(lhs)
    }

    fn parse_and(&mut self) -> PResult<EPtr> {
        let mut lhs = self.parse_equality()?;
        while self.at("&&") {
            self.advance();
            self.nl();
            let rhs = self.parse_equality()?;
            let tok = lhs.tok.clone();
            lhs = self.ne(tok, Expr::Binary { op: BinaryOp::And, lhs, rhs })?;
        }
        Ok(lhs)
    }

    fn parse_equality(&mut self) -> PResult<EPtr> {
        let mut lhs = self.parse_relational()?;
        while self.at("==") || self.at("!=") {
            let op = match self.advance().kind.as_str() {
                "==" => BinaryOp::Eq,
                "!=" => BinaryOp::Ne,
                _ => unreachable!(),
            };
            self.nl();
            let rhs = self.parse_relational()?;
            let tok = lhs.tok.clone();
            lhs = self.ne(tok, Expr::Binary { op, lhs, rhs })?;
        }
        Ok(lhs)
    }

    fn parse_relational(&mut self) -> PResult<EPtr> {
        let lhs = self.parse_chan_send()?;
        if self.at("<") || self.at("<=") || self.at(">") || self.at(">=") {
            let op = match self.advance().kind.as_str() {
                "<" => BinaryOp::Lt,
                "<=" => BinaryOp::Le,
                ">" => BinaryOp::Gt,
                ">=" => BinaryOp::Ge,
                _ => unreachable!(),
            };
            self.nl();
            let rhs = self.parse_chan_send()?;
            let tok = lhs.tok.clone();
            let node = self.ne(tok, Expr::Binary { op, lhs, rhs })?;
            if self.at("<") || self.at("<=") || self.at(">") || self.at(">=") {
                self.err("E4016", None, "文稿 11.1", "比较不能连写（`a < b < c` 请写成 `a < b && b < c`）", &[]);
                self.advance();
                self.nl();
                self.parse_bitor()?;
            }
            return Ok(node);
        }
        Ok(lhs)
    }

    fn parse_chan_send(&mut self) -> PResult<EPtr> {
        let mut lhs = self.parse_bitor()?;
        while self.at("<-") {
            self.advance();
            self.nl();
            let rhs = self.parse_bitor()?;
            let tok = lhs.tok.clone();
            lhs = self.ne(tok, Expr::ChanSend { chan: lhs, value: rhs })?;
        }
        Ok(lhs)
    }

    fn parse_bitor(&mut self) -> PResult<EPtr> {
        let mut lhs = self.parse_bitxor()?;
        while self.at("|") {
            self.advance();
            self.nl();
            let rhs = self.parse_bitxor()?;
            let tok = lhs.tok.clone();
            lhs = self.ne(tok, Expr::Binary { op: BinaryOp::BitOr, lhs, rhs })?;
        }
        Ok(lhs)
    }

    fn parse_bitxor(&mut self) -> PResult<EPtr> {
        let mut lhs = self.parse_bitand()?;
        while self.at("^") {
            self.advance();
            self.nl();
            let rhs = self.parse_bitand()?;
            let tok = lhs.tok.clone();
            lhs = self.ne(tok, Expr::Binary { op: BinaryOp::BitXor, lhs, rhs })?;
        }
        Ok(lhs)
    }

    fn parse_bitand(&mut self) -> PResult<EPtr> {
        let mut lhs = self.parse_shift()?;
        while self.at("&") {
            self.advance();
            self.nl();
            let rhs = self.parse_shift()?;
            let tok = lhs.tok.clone();
            lhs = self.ne(tok, Expr::Binary { op: BinaryOp::BitAnd, lhs, rhs })?;
        }
        Ok(lhs)
    }

    fn parse_shift(&mut self) -> PResult<EPtr> {
        let mut lhs = self.parse_additive()?;
        while self.at("<<") || self.at(">>") {
            let op = match self.advance().kind.as_str() {
                "<<" => BinaryOp::Shl,
                ">>" => BinaryOp::Shr,
                _ => unreachable!(),
            };
            self.nl();
            let rhs = self.parse_additive()?;
            let tok = lhs.tok.clone();
            lhs = self.ne(tok, Expr::Binary { op, lhs, rhs })?;
        }
        Ok(lhs)
    }

    fn parse_additive(&mut self) -> PResult<EPtr> {
        let mut lhs = self.parse_mul()?;
        while self.at("+") || self.at("-") {
            let op = match self.advance().kind.as_str() {
                "+" => BinaryOp::Add,
                "-" => BinaryOp::Sub,
                _ => unreachable!(),
            };
            self.nl();
            let rhs = self.parse_mul()?;
            let tok = lhs.tok.clone();
            lhs = self.ne(tok, Expr::Binary { op, lhs, rhs })?;
        }
        Ok(lhs)
    }

    fn parse_mul(&mut self) -> PResult<EPtr> {
        let mut lhs = self.parse_unary()?;
        while self.at("*") || self.at("/") || self.at("%") {
            let op = match self.advance().kind.as_str() {
                "*" => BinaryOp::Mul,
                "/" => BinaryOp::Div,
                "%" => BinaryOp::Mod,
                _ => unreachable!(),
            };
            self.nl();
            let rhs = self.parse_unary()?;
            let tok = lhs.tok.clone();
            lhs = self.ne(tok, Expr::Binary { op, lhs, rhs })?;
        }
        Ok(lhs)
    }

    fn parse_unary(&mut self) -> PResult<EPtr> {
        let t = self.tok(0).clone();
        if t.is("!") || t.is("-") || t.is("~") {
            self.advance();
            let operand = self.parse_unary()?;
            return self.ne(t.clone(), Expr::Unary { op: match t.kind.as_str() {
                "!" => UnaryOp::Not,
                "-" => UnaryOp::Neg,
                "~" => UnaryOp::BitNot,
                _ => unreachable!(),
            }, operand, postfix: false });
        }
        if t.is("&") {
            // 取地址 `&x` 或可变引用 `&mut x`
            self.advance();
            let kind = if self.at("IDENT") && self.tok(0).text() == "mut" {
                self.advance(); // 消耗 `mut` 关键字
                RefKind::Mutable
            } else {
                RefKind::Shared
            };
            let operand = self.parse_unary()?;
            return self.ne(t.clone(), Expr::AddrOf { operand, kind });
        }
        if t.is("*") {
            // 解引用 `*p`
            self.advance();
            let operand = self.parse_unary()?;
            return self.ne(t.clone(), Expr::Deref { operand });
        }
        if t.is("IDENT") && t.text() == "alignof" {
            // P0 alignof(T)
            return self.parse_alignof(t);
        }
        if t.is("IDENT") && t.text() == "sizeof" {
            // P2 sizeof(T) / sizeof(表达式)：与 alignof 同构的双形式试探，
            // 支持泛型实例 `sizeof(Box<int>)`（旧实现走普通调用解析，
            // `Box<int>` 被当表达式试探 reset 成链式比较而报 E4016）
            return self.parse_sizeof(t);
        }
        if t.is("IDENT") && t.text() == "offsetof" {
            // P0 offsetof(Type, field)：编译期求字段偏移量。
            return self.parse_offsetof(t);
        }
        if t.is("IDENT") && t.text() == "static_assert" && self.tok(1).is("(") {
            // B2 static_assert 作为表达式：`static_assert(cond, "msg")`
            self.advance(); // consume `static_assert`
            let (cond, msg) = self.parse_static_assert_args()?;
            return self.ne(t.clone(), Expr::StaticAssert { cond, msg });
        }
        if t.is("++") || t.is("--") {
            // 前置 ++/--：++x / --x，返回递增/递减后的新值
            self.advance();
            let operand = self.parse_unary()?;
            return self.ne(t.clone(), Expr::Unary { op: match t.kind.as_str() {
                "++" => UnaryOp::PreInc,
                "--" => UnaryOp::PreDec,
                _ => unreachable!(),
            }, operand, postfix: false });
        }
        // `<-ch`：从通道接收一个值（表达式形式），用于 `x = <-ch`。
        if t.is("<-") {
            self.advance();
            let chan = self.parse_unary()?;
            return self.ne(t.clone(), Expr::ChanRecv { chan });
        }
        // P6 异步编程：`await expr`，只能出现在 async 函数体内（sema 层校验）
        if t.is("await") {
            self.advance();
            let operand = self.parse_unary()?;
            return self.ne(t.clone(), Expr::Await { operand });
        }
        self.parse_postfix()
    }

    // ---------------- P0：alignof / offsetof ----------------

    /// `alignof(T)` / `alignof(表达式)`（P1 收尾双形式）。
    /// 消歧规则（遵循 C 语义）：带括号的 `alignof(X)` 优先按类型处理——若 X 是
    /// 已定义类型（内建标量或用户类型），按类型求对齐；若 X 不是类型名但为
    /// 变量/全局/常量名，按表达式形式降级；若既非类型也非变量，按类型 resolve
    ///（由既有规则报错）。
    fn parse_alignof(&mut self, alignof_tok: Tok) -> PResult<EPtr> {
        self.advance(); // consume `alignof`
        self.expect("(", None)?;
        let m = self.mark();

        // 检测类型形式是否可解析（用于歧义判断：类型优先，表达式降级）
        let ty_viable = {
            let r = self.parse_type();
            let hit = r.is_ok() && self.at(")");
            self.reset(m);
            hit
        };

        let expr = self.parse_expr();
        if let Ok(e) = expr {
            if self.at(")") && !ty_viable {
                // 仅表达式可解析（如 alignof(variable)，variable 非类型名），按表达式形式处理
                self.expect(")", None)?;
                return self.ne(alignof_tok, Expr::AlignOf { ty: None, expr: Some(e) });
            }
            self.reset(m);
        }

        // 类型形式（含歧义：单段 Named 若非已定义类型但为变量，sema 会降级为表达式形式）
        let ty = self.parse_type()?;
        self.expect(")", None)?;
        self.ne(alignof_tok, Expr::AlignOf { ty: Some(ty), expr: None })
    }

    /// `sizeof(T)` / `sizeof(表达式)`（P2 收尾，与 alignof 同构的双形式）。
    /// 消歧规则同 alignof：带括号的 `sizeof(X)` 优先按类型处理，X 为已定义类型
    /// 时按类型求大小；X 为变量/全局/常量名时按表达式形式降级，取其类型大小。
    fn parse_sizeof(&mut self, sizeof_tok: Tok) -> PResult<EPtr> {
        self.advance(); // consume `sizeof`
        self.expect("(", None)?;
        let m = self.mark();

        // 检测类型形式是否可解析（用于歧义判断：类型优先，表达式降级）
        let ty_viable = {
            let r = self.parse_type();
            let hit = r.is_ok() && self.at(")");
            self.reset(m);
            hit
        };

        let expr = self.parse_expr();
        if let Ok(e) = expr {
            if self.at(")") && !ty_viable {
                // 仅表达式可解析（如 sizeof(variable)，variable 非类型名），按表达式形式处理
                self.expect(")", None)?;
                return self.ne(sizeof_tok, Expr::SizeOf { ty: None, expr: Some(e) });
            }
            self.reset(m);
        }

        // 类型形式（含歧义：单段 Named 若非已定义类型但为变量，sema 会降级为表达式形式）
        let ty = self.parse_type()?;
        self.expect(")", None)?;
        self.ne(sizeof_tok, Expr::SizeOf { ty: Some(ty), expr: None })
    }

    /// `offsetof(Type, field)`：编译期求字段在结构体/类中的字节偏移量。
    /// 第一个实参为类型，第二个实参为字段名（标识符，非表达式）。
    /// 与 sizeof/alignof 不同，offsetof 永远是 (类型, 字段名) 两个位置实参。
    fn parse_offsetof(&mut self, offsetof_tok: Tok) -> PResult<EPtr> {
        self.advance(); // consume `offsetof`
        self.expect("(", None)?;
        // 第一个实参：类型
        let ty = self.parse_type()?;
        self.expect(",", None)?;
        // 第二个实参：字段名（标识符）
        let field_tok = self.expect_ident("字段名")?;
        let field_name = field_tok.text().to_string();
        self.expect(")", None)?;
        self.ne(offsetof_tok, Expr::OffsetOf { ty: Some(ty), field: Some(field_name) })
    }

    fn parse_postfix(&mut self) -> PResult<EPtr> {
        // `++`/`--` 只认**语句最外层**的 postfix 链：进入本函数时把标志一次性
        // 消费掉，之后任何嵌套表达式（实参、下标、括号、数组元素）里再遇到
        // `++` 都走 E2010。否则 `print(a++)` 里的 `++` 会被语句层当成尾巴吞掉，
        // 只剩一串同一位置的恢复错误。
        let _ = std::mem::replace(&mut self.allow_incdec, false);
        let mut e = self.parse_primary()?;
        loop {
            // a->b 等价于 (*a).b，指针成员访问语法糖（借鉴 C/C++）
            if self.at("->") {
                self.advance(); // consume '->'
                let name = self.expect_ident("成员名")?.text().to_string();
                let tok = e.tok.clone();
                // a->b 等价于 (*a).b，先构造内层解引用，再包为字段访问
                let deref = self.ne(tok.clone(), Expr::Deref { operand: e })?;
                e = self.ne(tok, Expr::FieldAccess {
                    recv: deref,
                    name,
                })?;
                continue;
            }
            if self.at(".") {
                let next = &self.tok(1);
                // 成员名可为标识符，也可为关键字（如 errors.new() 中的 new）；
                // 排除标点/运算符（如 .( .) .} 等），避免把非成员访问误解析。
                let is_word = next.is("IDENT")
                    || next.kind.chars().next().map_or(false, |c| c.is_alphabetic());
                if !is_word {
                    break;
                }
                self.advance();
                let name = self.advance().text().to_string();
                // P2 泛型方法调用 `obj.m<int>(...)`：仅当 `<...>` 解析成功且
                // 紧跟 `(` 时认定并保留类型实参，否则回退（`a.b < c` 这类
                // 比较不能被误判）
                let mut call_targs: Vec<TPtr> = Vec::new();
                if self.at("<") {
                    let m = self.mark();
                    let is_generic_call = match self.parse_type_args() {
                        Ok(targs) => {
                            self.nl();
                            let hit = self.at("(");
                            if !hit {
                                self.reset(m);
                            } else {
                                call_targs = targs;
                            }
                            hit
                        }
                        Err(_) => {
                            self.reset(m);
                            false
                        }
                    };
                    let _ = is_generic_call;
                }
                if self.at("(") {
                    let args = self.parse_call_args()?;
                    let tok = e.tok.clone();
                    e = self.ne(tok, Expr::MethodCall { recv: e, name, targs: call_targs, args })?;
                } else {
                    let tok = e.tok.clone();
                    e = self.ne(tok, Expr::FieldAccess { recv: e, name })?;
                }
            } else if self.at("?.") {
                self.advance();
                let name = self.expect_ident("成员名")?.text().to_string();
                if self.at("(") {
                    let args = self.parse_call_args()?;
                    let tok = e.tok.clone();
                    e = self.ne(tok, Expr::SafeCall { recv: e, name, args })?;
                } else {
                    let tok = e.tok.clone();
                    e = self.ne(tok, Expr::SafeAccess { recv: e, name })?;
                }
            } else if self.at("[") {
                // 类型字面量：`int[]`、`string[]`、`int[][]` 等空数组初始化（方案 A）
                // 当 receiver 为单段 Path（类型名）且紧跟 `[]` 时，解析为 ArrayTypeLit。
                // 支持多维：`int[][]` → ArrayTypeLit { elem_ty: Ty::Array { elem: Ty::Named("int"), len: None }, len: None }。
                // 否则进入下面的 Index 分支（数组/切片下标访问）。
                if let Expr::Path { segs, .. } = &e.k {
                    if segs.len() == 1 && self.tok(1).is("]") {
                        // 解析基础类型名（如 `int`、`string`）
                        let mut elem_ty = self.ne(
                            e.tok.clone(),
                            Ty::Named {
                                path: vec![segs[0].clone()],
                                args: Vec::new(),
                            },
                        )?;
                        // 循环消费连续的 []，构建多维空数组类型（int[][]、string[][] 等）
                        while self.at("[") && self.tok(1).is("]") {
                            self.advance(); // consume '['
                            self.nl();
                            self.expect("]", None)?;
                            let inner = elem_ty;
                            elem_ty = self.ne(
                                e.tok.clone(),
                                Ty::Array { elem: inner, len: None },
                            )?;
                        }
                        let tok = e.tok.clone();
                        return self.ne(tok, Expr::ArrayTypeLit { elem_ty });
                    }
                }
                self.advance();
                self.nl();
                let idx = self.parse_expr()?;
                self.nl();
                self.expect("]", None)?;
                let tok = e.tok.clone();
                e = self.ne(tok, Expr::Index { recv: e, index: idx })?;
            } else if self.at("(") {
                let args = self.parse_call_args()?;
                let tok = e.tok.clone();
                e = self.ne(tok, Expr::Call { callee: e, args })?;
            } else if self.at("!") && self.tok(1).kind == "(" {
                // macro_rules! 调用：name!(args) —— 在 expand 阶段做模式匹配展开
                self.advance(); // consume "!"
                let args = self.parse_call_args()?;
                let tok = e.tok.clone();
                e = self.ne(tok, Expr::Call { callee: e, args })?;
                continue;
            } else if self.at("try") {
                let t = self.advance();
                let tok = t.clone();
                e = self.ne(tok, Expr::Try { inner: e })?;
                if self.at(".") || self.at("[") {
                    let tk = self.tok(0).clone();
                    return self.fail("E2009", &tk, "文稿 10.1", "`try` 之后不能再接 `.` 或 `[`（`try` 绑定最紧）", &[]);
                }
            } else if self.at("++") || self.at("--") {
                // 后置 ++/--：x++ / x--，返回递增/递减前的旧值。
                // 不再区分语句层还是表达式层：x++; 可作为独立语句，
                // print(x++) 等也可作为表达式嵌套使用。
                let op = match self.tok(0).kind.as_str() {
                    "++" => UnaryOp::PostInc,
                    "--" => UnaryOp::PostDec,
                    _ => unreachable!(),
                };
                self.advance();
                e = self.ne(e.tok.clone(), Expr::Unary { op, operand: e, postfix: true })?;
                continue;
            } else {
                break;
            }
        }
        Ok(e)
    }

    fn parse_call_args(&mut self) -> PResult<Vec<N<Arg>>> {
        self.expect("(", None)?;
        self.nl();
        let mut args = Vec::new();
        while !self.at(")") {
            self.nl();
        let mut borrow = false;
        let mut arg_mutable = false;
        let is_amp = self.at("&") && !self.tok(1).is("{");
        // `ref expr` / `ref const expr` / `ref mut expr`：调用处借用实参，
        // 与 `&mut expr` / `&expr` 等价。`ref` 默认可变，与形参 `ref T` 对称，
        // 使规范写法 `io.readLine(ref line)` 与 `int readLine(ref string out)` 一致。
        let is_ref = self.at("ref");
        if is_amp || is_ref {
            // `&{ ... }`：块字面量不可借用，`&` 不与块实参组合
            self.advance();
            borrow = true;
            if self.at("IDENT") && self.tok(0).text() == "mut" {
                self.advance(); // 消耗 `mut`
                arg_mutable = true;
            } else if is_ref && self.at("const") {
                self.advance(); // `ref const expr`：只读借用
                arg_mutable = false;
            } else if is_ref {
                // `ref expr`：默认可变借用（匹配形参 `ref T`）
                arg_mutable = true;
            }
            self.nl();
        }
            let mut e = if self.at("{") {
                // P2 宏片段：块字面量实参 `m({ ... })`——`{` 在普通实参
                // 位置是非法语法，此处接受无歧义；sema/expand 校验它只能
                // 用于语句宏调用
                let bt = self.tok(0).clone();
                let body = self.parse_block()?;
                self.ne(bt, Expr::BlockLit { body })?
            } else {
                self.parse_expr()?
            };
            // `&expr` 作为实参：borrow 标志已在上面消耗，此处将表达式包装为
            // Expr::AddrOf，使后续语义检查（如 ptr_cast<int>(&x)）能看到 Ptr(T)
            // 而不是裸的操作数类型。
            if borrow {
                let tok = e.tok.clone();
                e = self.ne(tok, Expr::AddrOf {
                    operand: e,
                    kind: if arg_mutable { RefKind::Mutable } else { RefKind::Shared },
                })?;
            }
            let tok = e.tok.clone();
            args.push(self.nn(tok, Arg { expr: e, borrow }));
            self.nl();
            if self.accept(",").is_none() {
                break;
            }
            self.nl();
        }
        self.nl();
        self.expect(")", None)?;
        Ok(args)
    }

    fn parse_primary(&mut self) -> PResult<EPtr> {
        let t = self.tok(0).clone();
        let k = t.kind.clone();
        if k == "INT" {
            self.advance();
            let (value, raw) = match &t.val {
                TokVal::Int { value, raw } => (*value, raw.clone()),
                _ => unreachable!(),
            };
            return self.ne(t, Expr::IntLit { value, raw });
        }
        if k == "FLOAT" {
            self.advance();
            let (value, raw, is_f32) = match &t.val {
                TokVal::Float { value, raw, is_f32 } => (*value, raw.clone(), *is_f32),
                _ => unreachable!(),
            };
            return self.ne(t, Expr::FloatLit { value, raw, is_f32 });
        }
        if k == "DEC" {
            self.advance();
            let (coeff, scale, raw) = match &t.val {
                TokVal::Dec { coeff, scale, raw } => (*coeff, *scale, raw.clone()),
                _ => unreachable!(),
            };
            return self.ne(t, Expr::DecLit { coeff, scale, raw });
        }
        // 编译器预设内置字面量：词法上是 IDENT（非关键字），由解析器预设识别为
        // bool / null 字面量；AST 节点与原先关键字形式完全一致。
        if k == "IDENT" && PRESET_LITERALS.contains(&t.text()) {
            let w = t.text().to_string();
            self.advance();
            if w == "null" {
                return self.ne(t, Expr::NullLit);
            }
            return self.ne(t, Expr::BoolLit { value: w == "true" });
        }
        if k == "STR" {
            self.advance();
            return self.build_str(t);
        }
        if k == "new" {
            // `new` 关键字已废除，类型构造统一用 `T(args)` 写法，如 `Node(7)`、`Box<int>(100)`
            let tk = self.advance();
            return self.fail("E5006", &tk, "N-20", "`new` 不支持，请省略 new，直接写成 `{0}(args)`", &[&tk.text()]);
        }
        if k == "(" {
            return self.parse_paren_or_anon();
        }
        if k == "[" {
            self.advance();
            self.nl();
            // 空数组字面量 `[]`
            if self.at("]") {
                self.expect("]", None)?;
                return self.ne(t, Expr::ArrayLit { elems: Vec::new() });
            }
            let first = self.parse_expr()?;
            self.nl();
            // 普通数组字面量：继续解析剩余元素
            let mut elems = vec![first];
            while !self.at("]") {
                self.nl();
                if self.accept(",").is_none() {
                    break;
                }
                self.nl();
                elems.push(self.parse_expr()?);
                self.nl();
            }
            self.expect("]", None)?;
            return self.ne(t, Expr::ArrayLit { elems });
        }
        if k == "{" {
            self.advance();
            self.nl();
            let mut pairs: Vec<(String, EPtr)> = Vec::new();
            while !self.at("}") {
                self.nl();
                let kt = self.tok(0).clone();
                // 简写字段：`{ x, y }` ≡ `{ x: x, y: y }`——当键为标识符且
                // 后面没有 `:` 时，视为简写字段，key 和 value 均为该标识符。
                if kt.is("IDENT") && !self.tok(1).is(":") {
                    let key = kt.text().to_string();
                    self.advance();
                    let v = self.ne(
                        kt.clone(),
                        Expr::Path { segs: vec![key.clone()], args: Vec::new() },
                    )?;
                    pairs.push((key, v));
                    self.nl();
                    if self.accept(",").is_none() {
                        break;
                    }
                    self.nl();
                    continue;
                }
                // 键值对：`{ key: value }`，key 支持简单表达式（数字/字符串/标识符等）
                if self.tok(1).is(":") {
                    let key_tok = self.advance(); // 消耗 key token
                    let key_str = key_tok.text().to_string();
                    self.nl();
                    self.expect(":", None)?;
                    self.nl();
                    let v = self.parse_expr()?;
                    pairs.push((key_str, v));
                    self.nl();
                    if self.accept(",").is_none() {
                        break;
                    }
                    self.nl();
                    continue;
                }
                // 否则报错
                self.err("E4033", Some(&kt), "L1-01", "`{...}` 语法错误，期望 `{ x, y }` 或 `{ key: value }`", &[]);
                // 消耗当前 token，避免死循环
                self.advance();
                self.nl();
                if self.at("}") {
                    break;
                }
            }
            self.expect("}", None)?;
            return self.ne(t, Expr::BraceLit { pairs });
        }
        if k == "if" {
            let n = self.parse_if()?;
            return self.ne(t, Expr::If(Box::new(n)));
        }
        if k == "match" {
            let n = self.parse_match()?;
            return self.ne(t, Expr::Match(Box::new(n)));
        }
        if k == "this" {
            self.advance();
            return self.ne(t, Expr::This);
        }
        if k == "is" {
            return self.parse_is_expr(t);
        }
        if k == "IDENT" {
            self.advance();
            let base = t.text().to_string();
            // `Base::member` 作用域解析：C++ 风格 :: 运算符，访问直接父类成员
            if self.at("::") {
                self.advance(); // consume '::'
                let mt = self.expect_ident("成员名")?;
                let member = mt.text().to_string();
                return self.ne(t, Expr::ScopeRes { base, member });
            }
            let segs = vec![base];
            // 显式泛型实参：f<int>(...)（函数调用 / 类型构造）。
            // 注意：`T<int>.staticMethod(...)` 在语法上与比较 `a < b.x` 冲突
            // （`<` 后跟 `.` 有歧义），故泛型类型的静态方法不写类型实参，
            // 由 sema 从静态方法实参/期望类型推断（见 check_static_call）。
            if self.at("<") {
                let m = self.mark();
                match self.parse_type_args() {
                    Ok(args) => {
                        if self.at("(") {
                            return self.ne(t, Expr::Path { segs, args });
                        }
                        self.reset(m);
                    }
                    Err(_) => self.reset(m),
                }
            }
            return self.ne(t, Expr::Path { segs, args: Vec::new() });
        }
        self.fail("E2001", &t, "G-1", "非法的表达式起点 `{0}`", &[&display_tok(&t)])
    }

    fn parse_is_expr(&mut self, t: Tok) -> PResult<EPtr> {
        self.advance(); // consume `is`
        self.nl();
        // `is x as Type`：前置形式，检查表达式 x 是否为指定类型
        if !self.at("(") {
            let expr = self.parse_expr()?;
            self.nl();
            self.expect("as", None)?;
            self.nl();
            let target = self.parse_type()?;
            return self.ne(t, Expr::IsType {
                kind: IsTypeKind::IsAs,
                ty: None,
                target: Some(target),
                expr: Some(expr),
                interface: None,
            });
        }
        // 原来的 `is(...)` 形式
        self.expect("(", None)?; // consume `(`
        self.nl();
        // `is(typeof(expr) == Type)`：编译期类型查询（typeof 形式）
        if self.at("IDENT") && self.tok(0).text() == "typeof" {
            self.advance(); // consume `typeof`
            self.nl();
            self.expect("(", None)?; // consume inner `(`
            self.nl();
            let inner = self.parse_expr()?;
            self.nl();
            self.expect(")", None)?; // consume inner `)`
            self.nl();
            self.expect("==", None)?;
            self.nl();
            let target = self.parse_type()?;
            self.nl();
            self.expect(")", None)?; // consume outer `)`
            return self.ne(t, Expr::IsType {
                kind: IsTypeKind::TypeofEq,
                ty: Some(target),
                target: None,
                expr: Some(inner),
                interface: None,
            });
        }
        let left_ty = self.parse_type()?;
        self.nl();
        if self.at("==") {
            self.advance();
            self.nl();
            let right_ty = self.parse_type()?;
            self.nl();
            self.expect(")", None)?;
            return self.ne(t, Expr::IsType {
                kind: IsTypeKind::Eq,
                ty: Some(left_ty),
                target: Some(right_ty),
                expr: None,
                interface: None,
            });
        }
        if self.at(":") {
            self.advance();
            self.nl();
            let mut path = vec![self.expect_ident("接口名")?.text().to_string()];
            while self.at(".") && self.tok(1).is("IDENT") {
                self.advance();
                path.push(self.advance().text().to_string());
            }
            self.nl();
            self.expect(")", None)?;
            return self.ne(t, Expr::IsType {
                kind: IsTypeKind::Impl,
                ty: Some(left_ty),
                target: None,
                expr: None,
                interface: Some(path),
            });
        }
        let tk = self.tok(0).clone();
        return self.fail("E2001", &tk, "G-1", "期望 `==` 或 `:` 或 `typeof(` 在 `is(` 之后", &[]);
    }

    fn build_str(&mut self, t: Tok) -> PResult<EPtr> {
        let mut parts: Vec<SPart> = Vec::new();
        let segs = match &t.val {
            TokVal::Str(s) => s.clone(),
            _ => Vec::new(),
        };
        for p in &segs {
            match p {
                StrPart::Text(txt) => parts.push(SPart::Text(txt.clone())),
                StrPart::Interp { src, line, col, fmt } => {
                    let (expr, nid) = parse_interp(src, &self.path, self.d, *line, *col, self.next_id)?;
                    self.next_id = nid;
                    parts.push(SPart::Interp { expr, fmt: *fmt });
                }
            }
        }
        self.ne(t, Expr::StrLit { parts })
    }

    fn parse_paren_or_anon(&mut self) -> PResult<EPtr> {
        let t = self.expect("(", None)?;
        let m = self.mark();
        // G-10：投机解析参数列表 + '{'
        match self.try_anon() {
            Ok(Some(node)) => return Ok(node),
            _ => self.reset(m),
        }
        self.nl();
        let first = self.parse_expr()?;
        self.nl();
        if self.at(",") {
            let mut elems = vec![first];
            while self.accept(",").is_some() {
                self.nl();
                if self.at(")") {
                    break;
                }
                elems.push(self.parse_expr()?);
                self.nl();
            }
            self.expect(")", None)?;
            return self.ne(t, Expr::TupleLit { elems });
        }
        self.expect(")", None)?;
        Ok(first)
    }

    /// G-10 的投机分支：像不像匿名函数。返回 None 表示不像（调用方 reset）。
    fn try_anon(&mut self) -> PResult<Option<EPtr>> {
        let t = self.tok(0).clone(); // "("
        let mut params: Vec<N<Param>> = Vec::new();
        self.nl();
        if !self.at(")") {
            loop {
                self.nl();
                let mut borrow: Option<BorrowKind> = None;
                if self.at("&") {
                    self.advance();
                    borrow = Some(BorrowKind::Mut);
                    if self.at("const") {
                        self.advance();
                        borrow = Some(BorrowKind::Const);
                    }
                    self.nl();
                }
                let ty = self.parse_type()?;
                if !self.at("IDENT") {
                    return Ok(None);
                }
                let nm = self.advance();
                params.push(self.nn(
                    nm.clone(),
                    Param { borrow, ty, name: nm.text().to_string(), varargs: false, default: None },
                ));
                self.nl();
                if self.accept(",").is_none() {
                    break;
                }
                self.nl();
            }
        }
        if self.at(")") {
            self.advance();
            self.nl();
            if self.at("{") {
                let body = self.parse_block()?;
                return Ok(Some(
                    self.ne(t, Expr::AnonFunc { params, body })?,
                ));
            }
        }
        Ok(None)
    }
}

/// 解析字符串插值片段里的表达式（与主解析器共享诊断与 id 计数）。
fn parse_interp(
    src: &str,
    path: &str,
    d: &mut Diags,
    line: u32,
    col: u32,
    next_id: u32,
) -> PResult<(EPtr, u32)> {
    let chars: Vec<char> = src.chars().collect();
    let mut lx = Lexer::new(chars, path, d, line, col);
    let toks = lx.run();
    let mut sp = Parser::new(toks, path.to_string(), d, next_id);
    let expr = sp.parse_expr()?;
    if !sp.at("EOF") {
        let t = sp.tok(0).clone();
        sp.err("E2001", Some(&t), "L-18", "插值表达式后有多余内容", &[]);
    }
    Ok((expr, sp.next_id))
}

fn display_tok(t: &Tok) -> String {
    if t.is("EOF") {
        return "文件结束".to_string();
    }
    format!("`{}`", t.text())
}

/// 模块入口：解析全文 + 回填错误数给调用方。
/// 解析完成后立即执行宏展开（P1 宏系统）：`macro` 声明的调用点在此
/// 统一替换为展开后的表达式，sema/backend 只看到展开结果。
pub fn parse_module(toks: Vec<Tok>, path: &str, d: &mut Diags, id_base: u32) -> Module {
    let mut p = Parser::new(toks, path.to_string(), d, id_base);
    let mut m = p.parse();
    m.parse_errors = p.errors;
    let mut next_id = p.next_id;
    crate::frontend::expand::expand_macros(&mut m, d, path, &mut next_id);
    m
}
