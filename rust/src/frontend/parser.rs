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
            "var", "const", "class", "type", "if", "for", "while", "match", "return", "try",
            "throw", "defer", "import", "static", "as",
            "in", "else", "this",
            "interface", "struct", "union", "enum", "override",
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
                is_pure: false,
                is_nothrow: false,
                is_ref_return: false,
                is_async: false,
                is_export: false,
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
            if t.text() != "os" && t.text() != "arch" && t.text() != "pure" && t.text() != "nothrow" && t.text() != "nogc" && t.text() != "deprecated" && t.text() != "packed" && t.text() != "align" && t.text() != "interrupt" && t.text() != "mmio" && t.text() != "inline" && t.text() != "noinline" && t.text() != "cold" && t.text() != "section" && t.text() != "weak" && t.text() != "alias" && t.text() != "volatile" && t.text() != "threadLocal" && t.text() != "test" && t.text() != "simd" && t.text() != "data" {
                self.err("E3029", Some(&t), "L-23", "未知属性 `@{0}`（只支持 @os、@arch、@pure、@nothrow、@nogc、@deprecated、@packed、@align、@interrupt、@mmio、@inline、@noinline、@cold、@section、@weak、@alias、@volatile、@threadLocal、@test、@simd、@data）", &[&t.text()]);
            }
            let mut args = Vec::new();
            if self.accept("(").is_some() {
                self.nl();
                if !self.at(")") {
                    // 属性参数允许标识符、整数字面量（如 @align(16）或字符串字面量
                    // （如 @section(".text.isr")、@alias("legacy_name")，A3 函数属性）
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
            attrs.push(Attr { tok: t.clone(), name: t.text().to_string(), args });
            self.nl();
        }
        // #[cfg(...)] 条件编译属性；中断服务程序使用 @interrupt 属性（P2）：复用 Attr 结构
        // @interrupt 不带参数，sema 端按 name=="interrupt" 识别并注册到 interrupt_funcs。
        while self.at("POUND") {
            let pound_tok = self.advance();
            self.expect("[", None)?;
            let attr_tok = self.expect_ident("属性名")?;
            let attr_name = attr_tok.text().to_string();
            if attr_name == "cfg" {
                // #[cfg(freestanding) / #[cfg(not(freestanding))] 条件编译
                let mut cond = String::new();
                self.expect("(", None)?;
                self.nl();
                if !self.at(")") {
                    // 读取条件原文直到匹配的 ')'（支持嵌套括号，如 not(all(...))）
                    let mut depth: u32 = 1;
                    while depth > 0 && !self.at("EOF") {
                        let t = self.advance();
                        if t.is("(") { depth += 1; }
                        else if t.is(")") { depth -= 1; }
                        if depth > 0 {
                            if !cond.is_empty() { cond.push(' '); }
                            // STR 字面量：t.text() 返回空，需从 TokVal::Str 中取文本并加引号
                            let s = if t.is("STR") {
                                if let TokVal::Str(parts) = &t.val {
                                    if parts.len() == 1 {
                                        if let StrPart::Text(txt) = &parts[0] {
                                            format!("\"{}\"", txt)
                                        } else { t.text().to_string() }
                                    } else { t.text().to_string() }
                                } else { t.text().to_string() }
                            } else {
                                t.text().to_string()
                            };
                            cond.push_str(&s);
                        }
                        self.nl();
                    }
                }
                // while 循环已读取并消耗匹配的 ')'，无需再 expect(")")
                self.expect("]", None)?;
                attrs.push(Attr { tok: pound_tok.clone(), name: "cfg".to_string(), args: vec![cond] });
            } else {
                self.err("E3029", Some(&attr_tok), "L-23", "未知属性 #[{0}]（只支持 #[cfg(...)]）", &[&attr_name]);
            }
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
        // D 语言风格 `static if` 编译期条件编译：
        // `static if (cond) { items } else { items }`，cond 必须是编译期常量布尔。
        if self.at("static") && self.tok(1).is("if") {
            return self.parse_static_if(attrs);
        }
        let mut vis: Option<String> = None;
        let mut is_abstract = false;
        let mut is_final = false;
        let mut is_export = false;
        if self.at("abstract") {
            self.advance();
            is_abstract = true;
        }
        if self.at("final") {
            self.advance();
            is_final = true;
        }
        if self.at("export") {
            self.advance();
            is_export = true;
        }
        if self.at("const") {
            return Ok(vec![self.parse_const(vis, attrs.clone())?]);
        }
        if self.at("class") {
            return Ok(vec![self.parse_class(vis, is_abstract, is_final, attrs)?]);
        }
        if self.at("struct") || self.at("union") {
            let is_union = self.at("union");
            return Ok(vec![self.parse_struct(vis, attrs, is_union)?]);
        }
        if self.at("interface") {
            return Ok(vec![self.parse_interface(vis, attrs.clone())?]);
        }
        if self.at("enum") {
            return Ok(vec![self.parse_enum(vis, attrs.clone())?]);
        }
        // Kotlin/Swift 风格扩展方法：`extension String { ... }`
        if self.at("extension") {
            return Ok(vec![self.parse_extension(attrs.clone())?]);
        }
        if self.at("type") {
            return Ok(vec![self.parse_type_alias(vis, attrs.clone())?]);
        }
        if self.at("extern") {
            return Ok(vec![self.parse_extern_block(vis, attrs.clone())?]);
        }
        // `macro_rules! name { ... }`：模式匹配宏（Rust 风格，P2）。
        // macro_rules 被词法器读作单个 IDENT token，故先检测 IDENT("macro_rules") + "!"。
        if self.tok(0).is("IDENT") && self.tok(0).text() == "macro_rules" && self.tok(1).is("!") {
            return Ok(vec![self.parse_macro_rules_decl()?]);
        }
        // `macro name(a, b) { expr }`：编译期表达式宏（P1 宏系统）
        // `macro rules ! name { ... }`：模式匹配宏（macro 关键字 + rules 标识符，空格分隔写法）。
        if self.at("macro") {
            if self.tok(1).kind == "rules" && self.tok(2).kind == "!" {
                return Ok(vec![self.parse_macro_rules_decl()?]);
            }
            return Ok(vec![self.parse_macro_decl()?]);
        }
        // 模块级全局变量声明：var name = init / var ty name = init / ty name = init / ty name
        if self.at("var") {
            return self.parse_module_var_or_top_stmt(vis, attrs);
        }
        // 显式类型但无 var 关键字：int count = 0 / Mutex mu / public int count = 0
        // int buf[5] / int buf[sizeof(int)]：数组长度表达式也属于变量声明，非函数
        if self.tok(0).is("IDENT") && self.tok(1).is("IDENT") {
            let third = self.tok(2).kind.clone();
            if third == "=" || third == "NL" || third == ";" || third == "}" || third == "EOF" || third == "[" {
                return self.parse_module_var_or_top_stmt(vis, attrs);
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
            // 模块级显式类型变量声明：int count = 0 / string[] flagNames = []
            // 避免进入 parse_stmt 生成 Stmt::VarDecl 后被 E3024 拦截
            if self.is_module_var_decl() {
                return self.parse_module_var_or_top_stmt(vis, attrs);
            }
            let st = match self.parse_stmt() {
                Ok(Some(st)) => st,
                Ok(None) => return Ok(vec![]),
                Err(e) => return Err(e),
            };
            // 模块级变量声明：
            // - `:=` 短变量声明（is_var: true）在模块级合法，因为顶层语句会被包成隐式 main，
            //   等价于在 main 内部写 `sum := 0`。
            // - 显式类型的模块级变量声明（is_var: false，如 `int sum = 0`）→ E3024。
            if let Stmt::VarDecl { names, is_var, .. } = &st.k {
                let first = names.first().and_then(|n| n.chars().next());
                if first.map_or(false, |c| c.is_ascii_uppercase()) {
                    let first_name = names.first().map(|s| s.as_str()).unwrap_or("");
                    self.err("E3030", Some(&st.tok), "文稿 9.1",
                        "模块 `{0}` 没有公开符号 `{1}`（文件内符号默认私有，导出需写 `public`）",
                        &[&first_name, &""]);
                    self.sync();
                    return Ok(vec![]);
                }
                if *is_var {
                    // `:=` 短变量声明：加入顶层语句，由后续包成 main 的逻辑处理
                    self.top_stmts.push(st);
                    self.expect_term();
                    return Ok(vec![]);
                }
                self.err("E3024", Some(&st.tok), "文稿 9.4",
                    "模块级不能声明变量（只能 const）；入口文件的顶层语句会被包成 main，不能带可见性修饰词",
                    &[]);
                self.sync();
                return Ok(vec![]);
            }
            self.top_stmts.push(st);
            self.expect_term();
            return Ok(vec![]);
        }
        // 函数
        match self.parse_func(attrs, vis, is_export) {
            Ok(it) => Ok(vec![it]),
            Err(e) => {
                if self.at("if") || self.at("for") || self.at("while") || self.at("return") {
                    self.err("E2011", Some(&e.tok), "文稿 9.1", "模块级只能是声明或 import，不能出现语句", &[]);
                }
                Err(e)
            }
        }
    }

    /// 顶层这一行是「语句」而不是「声明」吗？
    /// 入口文件允许顶层语句（文稿 9.4），所以要能把 `int x = 1`、`f(...)`、`a.b = 1`、`x++`
    /// 与 `int f(...)`、`map<string, int> m = {}` 区分开——先跳类型前缀，再看后面是什么。
    fn top_is_stmt(&self) -> bool {
        const KW: &[&str] = &[
            "if", "for", "while", "go", "select", "unsafe", "with", "match", "return", "break", "continue", "defer", "throw", "try", "var", "static",
        ];
        if KW.iter().any(|k| self.at(k)) {
            return true;
        }
        if !self.tok(0).is("IDENT") {
            return false;
        }
        // 跳类型前缀：`int`、`int[]`、`T?`、`map<K, V>`、`a.b.C`
        let mut k = 1usize;
        loop {
            if self.tok(k).is("[") && self.tok(k + 1).is("]") {
                k += 2;
            } else if self.tok(k).is("?") {
                k += 1;
            } else if self.tok(k).is("*") {
                k += 1;
            } else if self.tok(k).is("<") {
                let mut depth = 0usize;
                loop {
                    if self.tok(k).is("EOF") {
                        return false;
                    }
                    if self.tok(k).is("<") {
                        depth += 1;
                    } else if self.tok(k).is(">") {
                        depth -= 1;
                        if depth == 0 {
                            k += 1;
                            break;
                        }
                    }
                    k += 1;
                }
            } else if self.tok(k).is(".") && self.tok(k + 1).is("IDENT") {
                k += 2;
            } else {
                break;
            }
        }
        // `类型 名 =` → 局部变量声明（语句）；`类型 名 (` → 函数声明
        if self.tok(k).is("IDENT") {
            return self.tok(k + 1).is("=");
        }
        true
    }

    fn parse_func(&mut self, attrs: Vec<Attr>, vis: Option<String>, is_export: bool) -> PResult<N<Item>> {
        let is_async = self.at("async");
        if is_async {
            self.advance(); // 消耗 `async` 修饰符
        }
        let is_ref_return = self.at("ref") || self.at("&");
        if is_ref_return {
            self.advance(); // 消耗 `ref` 或 `&` 返回值修饰符
        }
        let ret = self.parse_type()?;
        let name = self.expect_ident("函数名")?;
        let generics = self.parse_generics()?;
        let params = self.parse_params()?;
        self.nl();
        let body = self.parse_block()?;
        // 从属性中读取 pure/nothrow 标记
        let is_pure = attrs.iter().any(|a| a.name == "pure");
        let is_nothrow = attrs.iter().any(|a| a.name == "nothrow");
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
                is_pure,
                is_nothrow,
                is_ref_return,
                is_async,
                is_export,
            },
        ))
    }

    fn parse_import(&mut self) -> PResult<N<Item>> {
        let t = self.expect("import", None)?;
        let mut path = vec![self.expect_ident("模块名")?.text().to_string()];
        while self.at(".") && self.tok(1).is("IDENT") {
            self.advance(); // 吃掉 "."
            // 模块路径段可以是任何标识符文本（包括保留字如 string、file 等），
            // 以支持 `import std.string` 这样的多级标准库模块路径。
            let seg = self.tok(0).clone();
            let name = seg.text();
            path.push(name.to_string());
            self.advance();
        }
        // B5 C 头文件绑定：`import C.header("stdio.h")` —— 声明式透传 #include，
        // 不作为 ax 模块解析。头名只接受纯文本字符串字面量（无插值）。
        let mut c_header = None;
        // X-P1-4 C 自动绑定：`import C.bind("foo.h")` —— 解析 C 头文件并自动生成
        // ax extern 声明与 C 结构体/常量/函数原型。
        let mut c_bind = None;
        if path.len() == 2 && path[0] == "C" && (path[1] == "header" || path[1] == "bind") {
            if !self.at("(") {
                let mode = if path[1] == "header" { "C.header" } else { "C.bind" };
                self.err("E3063", Some(&t), "B5/X-P1-4", &format!("`{}` 需要头文件名参数：`import {}(\"stdio.h\")`", mode, mode), &[]);
            } else {
                self.advance();
                let h = self.advance();
                let parsed_name = if h.is("STR") {
                    if let TokVal::Str(parts) = &h.val {
                        if parts.len() == 1 {
                            if let StrPart::Text(x) = &parts[0] {
                                Some(x.clone())
                            } else { None }
                        } else { None }
                    } else { None }
                } else { None };
                let mode = if path[1] == "header" { "C.header" } else { "C.bind" };
                match parsed_name {
                    Some(name) => {
                        if path[1] == "header" {
                            c_header = Some(name);
                        } else {
                            c_bind = Some(name);
                        }
                    }
                    None => {
                        self.err("E3063", Some(&h), "B5/X-P1-4", &format!("`{}` 的参数必须是纯文本字符串字面量（无插值）", mode), &[]);
                    }
                }
                self.expect(")", None)?;
            }
        }
        let mut alias = None;
        let mut names = None;
        if self.at("as") {
            self.advance();
            alias = Some(self.expect_ident("别名")?.text().to_string());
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
            names = Some(ns);
        }
        // 消耗可选的语句终止符（`;` 或换行），使 `import std.string;` 能正常结束
        if self.at(";") {
            self.advance();
        } else {
            self.nl();
        }
        Ok(self.nn(t, Item::Import { path, alias, names, c_header, c_bind }))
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
                alias: None,
                names: None,
                c_header: None,
                c_bind: None,
            }));
            self.nl();
        }
        self.expect("}", None)?;
        Ok(items)
    }

    fn parse_const(&mut self, vis: Option<String>, attrs: Vec<Attr>) -> PResult<N<Item>> {
        let t = self.expect("const", None)?;
        let mut ty: Option<TPtr> = None;
        let m = self.mark();
        match self.parse_type() {
            Ok(cand) => {
                if self.at("IDENT") {
                    ty = Some(cand);
                } else {
                    self.reset(m);
                }
            }
            Err(_) => self.reset(m),
        }
        let name = self.expect_ident("常量名")?;
        self.expect("=", None)?;
        self.nl();
        let init = self.parse_expr()?;
        Ok(self.nn(
            t,
            Item::ConstDecl { vis, ty, name: name.text().to_string(), init, attrs },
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

    /// 模块级全局变量声明：
    /// - `var count = 0`：类型推断，必须有初值（var 仅用于推断，不带显式类型）
    /// - `int count = 0`：无 var 关键字，显式类型
    /// - `Mutex mu`：无初始化表达式，C 静态存储期零初始化
    fn parse_module_var(&mut self, vis: Option<String>, attrs: Vec<Attr>) -> PResult<N<Item>> {
        let t = self.tok(0).clone();
        let mut ty: Option<TPtr> = None;
        if self.at("var") {
            // var 仅用于类型推断：var count = 0，必须有初值，不允许 var int count = 0
            self.advance(); // 吃掉 var
            let name = self.expect_ident("变量名")?;
            let init = if self.accept("=").is_some() {
                self.nl();
                vec![self.parse_expr()?]
            } else {
                let tk = self.tok(0).clone();
                self.err("E3002", Some(&tk), "文稿 3.3", "变量声明必须有初值", &[]);
                vec![]
            };
            let nm = name.text().to_string();
            self.expect_term();
            Ok(self.nn(
                t,
                Item::VarDecl { vis, ty: None, names: vec![nm], inits: init, attrs },
            ))
        } else {
            // 无 var 关键字：必须是类型名 ty name [= init]
            ty = Some(self.parse_type()?);
            let name = self.expect_ident("变量名")?;
            // 数组后缀：`int buf[5]` / `int buf[sizeof(int)]` —— [len] 属于类型，不是表达式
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
                if let Some(t) = ty.take() {
                    ty = Some(self.ne(tok, Ty::Array { elem: t, len })?);
                }
            }
            let init = if self.accept("=").is_some() {
                self.nl();
                vec![self.parse_expr()?]
            } else {
                vec![]
            };
            let nm = name.text().to_string();
            self.expect_term();
            Ok(self.nn(
                t,
                Item::VarDecl { vis, ty, names: vec![nm], inits: init, attrs },
            ))
        }
    }

/// 解析模块级变量声明。如果初始化表达式无法作为 C 静态常量初始化器
/// （如数组字面量 `[1,2,3]` 需 ax_arr_of 运行时调用），则将其转换为
/// 隐式 main 内的局部变量，避免全局变量零初始化后未被赋值的问题。
fn parse_module_var_or_top_stmt(&mut self, vis: Option<String>, attrs: Vec<Attr>) -> PResult<Vec<N<Item>>> {
    let item = self.parse_module_var(vis, attrs)?;
    if let Item::VarDecl { names, inits, attrs, ty, .. } = &item.k {
        let needs_runtime_init = inits.iter().any(|init| !Self::is_static_const_init(&init.k));
        if needs_runtime_init {
            for (name, init) in names.iter().zip(inits.iter()) {
                let st = Stmt::VarDecl {
                    explicit_ty: ty.clone(),
                    is_var: false,
                    names: vec![name.clone()],
                    inits: vec![init.clone()],
                    attrs: attrs.clone(),
                };
                let node = self.nn(item.tok.clone(), st);
                self.top_stmts.push(node);
            }
            return Ok(vec![]);
        }
    }
    Ok(vec![item])
}

/// 判断表达式是否可以作为 C 静态常量初始化器。
/// 目前仅支持 IntLit、BoolLit、NullLit。其余（如 ArrayLit 需 ax_arr_of 运行时调用）
/// 均转为隐式 main 内的局部变量初始化。
fn is_static_const_init(e: &Expr) -> bool {
    match e {
        Expr::IntLit { .. } | Expr::BoolLit { .. } | Expr::NullLit => true,
        // 空数组字面量 [] 可视为静态常量初始化器（零元素，无运行时分配），
        // 避免模块级 `string[] flagNames = []` 被误转为顶层语句导致 E3024/E3003。
        Expr::ArrayLit { elems } if elems.is_empty() => true,
        _ => false,
    }
}

/// 判断当前位置是否为模块级显式类型变量声明：`int count = 0` / `string[] flagNames = []`
    /// 用于区分“模块级变量声明（应生成 Item::VarDecl）”与“语句表达式（应生成 Stmt + E3024）”。
    fn is_module_var_decl(&self) -> bool {
        if !self.tok(0).is("IDENT") {
            return false;
        }
        let mut k = 1usize;
        // 跳过类型前缀（同 top_is_stmt）：int / int[] / T? / *T / map<K, V> / a.b.C
        loop {
            if self.tok(k).is("[") && self.tok(k + 1).is("]") {
                k += 2;
            } else if self.tok(k).is("?") {
                k += 1;
            } else if self.tok(k).is("*") {
                k += 1;
            } else if self.tok(k).is("<") {
                let mut depth = 0usize;
                loop {
                    if self.tok(k).is("EOF") {
                        return false;
                    }
                    if self.tok(k).is("<") {
                        depth += 1;
                    } else if self.tok(k).is(">") {
                        depth -= 1;
                        if depth == 0 {
                            k += 1;
                            break;
                        }
                    }
                    k += 1;
                }
            } else if self.tok(k).is(".") && self.tok(k + 1).is("IDENT") {
                k += 2;
            } else {
                break;
            }
        }
        // 类型后面必须是 IDENT（变量名）
        if !self.tok(k).is("IDENT") {
            return false;
        }
        // 变量名后面必须是 = 或语句终止符
        let third = self.tok(k + 1).kind.clone();
        third == "=" || third == "NL" || third == ";" || third == "}" || third == "EOF"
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
            let is_const = if self.at("const") {
                self.advance();
                true
            } else {
                false
            };
            let n = self.expect_ident(if is_const { "const 泛型参数名" } else { "类型参数名" })?;
            let mut cons = Vec::new();
            if self.accept(":").is_some() {
                self.nl();
                cons.push(self.expect_ident("约束（interface 名）")?.text().to_string());
                while self.accept("+").is_some() {
                    self.nl();
                    cons.push(self.expect_ident("约束（interface 名）")?.text().to_string());
                }
            }
            gs.push(TypeParam { tok: n.clone(), name: n.text().to_string(), constraints: cons, is_const });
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
        let mut prev_borrow: Option<String> = None;
        while !self.at(")") {
            self.nl();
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
            let (borrow, ty, name): (Option<String>, TPtr, Tok) = if self.at("ref") {
                // ref 参数：按引用传递，避免拷贝
                self.advance();
                let b = if self.at("const") {
                    self.advance();
                    Some("const".to_string())
                } else {
                    Some("mut".to_string())
                };
                self.nl();
                let t = self.parse_type()?;
                let n = self.expect_ident("参数名")?;
                (b, t, n)
            } else if self.at("&") {
                // 旧写法：带 borrow 修饰符 & 或 &const
                self.advance();
                let b = if self.at("const") {
                    self.advance();
                    Some("const".to_string())
                } else {
                    Some("mut".to_string())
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

    fn parse_class(&mut self, vis: Option<String>, is_abstract: bool, is_final: bool, attrs: Vec<Attr>) -> PResult<N<Item>> {
        let t = self.expect("class", None)?;
        let name = self.expect_ident("类名")?;
        let generics = self.parse_generics()?;
        let mut impls: Vec<TPtr> = Vec::new();
        // 方案 A：`extend`/`implement` 统一为 `:`，所有超类型统一写在 `:` 后，
        // 由 sema 层按类型（class/interface）分拣到 super / impls。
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
            Item::ClassDecl { vis, is_abstract, is_final, name: name.text().to_string(), generics, impls, members, attrs },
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
            || self.at("struct")
            || self.at("union")
            || self.at("interface")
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
                self.parse_class(sub_vis, false, false, Vec::new())?
            } else if self.at("struct") {
                self.parse_struct(sub_vis, Vec::new(), false)?
            } else if self.at("union") {
                self.parse_struct(sub_vis, Vec::new(), true)?
            } else if self.at("interface") {
                self.parse_interface(sub_vis, Vec::new())?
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
            return Ok(Some(self.nn(
                name.clone(),
                Member::Method {
                    vis,
                    is_static: stat,
                    is_override,
                    is_abstract,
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
            self.err("E3007", None, "文稿 3.3", "字段不能有初值（在构造函数里赋值）", &[]);
            self.advance();
            self.nl();
            self.parse_expr()?;
        }
        self.expect_term();
        Ok(Some(self.nn(
            name.clone(),
            Member::Field { vis, ty, name: name.text().to_string(), bit_width: None, volatile: false },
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
            || self.at("struct")
            || self.at("union")
            || self.at("interface")
            || self.at("enum")
            || self.at("type")
        {
            let it = if self.at("class") {
                self.parse_class(None, false, false, Vec::new())?
            } else if self.at("struct") {
                self.parse_struct(None, Vec::new(), false)?
            } else if self.at("union") {
                self.parse_struct(None, Vec::new(), true)?
            } else if self.at("interface") {
                self.parse_interface(None, Vec::new())?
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
                    is_static: false,
                    is_override: false,
                    is_abstract: false,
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
            Member::Field { vis: None, ty, name: nm.text().to_string(), bit_width, volatile },
        )))
    }

    fn parse_interface(&mut self, vis: Option<String>, attrs: Vec<Attr>) -> PResult<N<Item>> {
        let t = self.expect("interface", None)?;
        let name = self.expect_ident("interface 名")?;
        let generics = self.parse_generics()?;
        let mut extends = Vec::new();
        self.nl();
        // 方案 A：interface 继承也统一用 `：`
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
        // interface 成员一律 public，无需可见性修饰词（不再识别 public 关键字）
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
    fn parse_extension(&mut self, attrs: Vec<Attr>) -> PResult<N<Item>> {
        let t = self.expect("extension", None)?;
        let target_ty = self.parse_type()?;
        self.nl();
        self.expect("{", None)?;
        let mut methods: Vec<N<Member>> = Vec::new();
        loop {
            self.nl();
            if self.at("}") || self.at("EOF") {
                break;
            }
            // 扩展成员只解析方法，复用类成员解析的逻辑但限制修饰词
            let m = self.parse_extension_member()?;
            match m {
                Some(m) => methods.push(m),
                None => {}
            }
        }
        self.expect("}", None)?;
        Ok(self.nn(
            t,
            Item::ExtensionDecl { target_ty, methods, attrs },
        ))
    }

    /// 解析扩展块内的单个成员：仅允许方法声明。
    fn parse_extension_member(&mut self) -> PResult<Option<N<Member>>> {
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
        }
        if stat || is_override || is_abstract {
            let t = mod_tok.unwrap_or_else(|| self.tok(0).clone());
            self.err(
                "E3036",
                Some(&t),
                "文稿 6.1",
                "扩展方法不能是 `static`/`override`/`abstract`",
                &[],
            );
        }
        let ty = self.parse_type()?;
        let name = self.expect_ident("方法名")?;
        // 扩展方法不支持方法级泛型（虚派发不支持，扩展方法亦不支持）
        if self.at("<") {
            let _ = self.parse_generics()?;
            self.nl();
            let t = self.tok(0).clone();
            self.err(
                "E2022",
                Some(&t),
                "G-8",
                "扩展方法不能有类型形参",
                &[],
            );
        }
        if self.at("(") {
            let params = self.parse_params()?;
            self.nl();
            let body = self.parse_block()?;
            return Ok(Some(self.nn(
                name.clone(),
                Member::Method {
                    vis: Some("public".to_string()),
                    is_static: stat,
                    is_override: is_override,
                    is_abstract: is_abstract,
                    ret: ty,
                    name: name.text().to_string(),
                    targs: Vec::new(),
                    params,
                    body,
                },
            )));
        }
        self.expect_term();
        Ok(None)
    }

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
                is_pure: false,
                is_nothrow: false,
                is_ref_return: false,
                is_async: false,
                is_export: false,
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

    // ---------------- macro_rules!（P2 模式匹配宏） ----------------

    /// `macro_rules! name { ($pat) => $body; ... }`：模式匹配宏声明。
    /// 调用点的 token 流与 matcher 逐条匹配，匹配成功后展开为 body。
    fn parse_macro_rules_decl(&mut self) -> PResult<N<Item>> {
        let start_tok = self.tok(0).clone();
        if self.at("macro") {
            // `macro rules ! name { ... }`（macro 关键字 + rules 标识符）
            self.expect("macro", None)?;
            self.expect_ident("rules")?;
        } else {
            // `macro_rules ! name { ... }`（macro_rules 作为单个 IDENT token，词法器未拆分）
            self.expect_ident("宏关键字")?;
        }
        self.expect("!", None)?;
        let name = self.expect_ident("宏名")?.text().to_string();
        self.expect("{", None)?;
        self.nl();

        let mut rules: Vec<MacroRule> = Vec::new();
        while !self.at("}") {
            // 解析 matcher：token 序列直到 `=>`
            let matcher = self.parse_tts_until("=>")?;
            self.expect("=>", None)?;
            // 解析 body：token 序列直到 `;` 或 `}`
            let body = self.parse_tts_until_semi_or_brace()?;
            // 接受可选的 `;`
            self.accept(";");
            self.nl();
            rules.push(MacroRule { matcher, body });
        }
        self.expect("}", None)?;
        self.nl();

        Ok(self.nn(
            start_tok,
            Item::MacroRulesDecl { name, rules },
        ))
    }

    /// 解析 TokenTree 序列，直到遇到指定的停止 token 种类（不在分隔符内）。
    fn parse_tts_until(&mut self, stop: &str) -> PResult<Vec<TokenTree>> {
        let mut tts: Vec<TokenTree> = Vec::new();
        while !self.at(stop) && !self.at("}") && !self.at("EOF") {
            tts.push(self.parse_one_tt()?);
        }
        Ok(tts)
    }

    /// 解析 TokenTree 序列，直到遇到 `;` 或 `}`（不在分隔符内）。
    fn parse_tts_until_semi_or_brace(&mut self) -> PResult<Vec<TokenTree>> {
        let mut tts: Vec<TokenTree> = Vec::new();
        while !self.at(";") && !self.at("}") && !self.at("EOF") {
            tts.push(self.parse_one_tt()?);
        }
        Ok(tts)
    }

    /// 解析单个 TokenTree：普通 token、分隔符组、$变量、或 $(...)* 重复。
    fn parse_one_tt(&mut self) -> PResult<TokenTree> {
        // 分隔符组：( ... ) [ ... ] { ... }
        if self.at("(") || self.at("[") || self.at("{") {
            let delim = if self.at("(") {
                Delimiter::Paren
            } else if self.at("[") {
                Delimiter::Bracket
            } else {
                Delimiter::Brace
            };
            let open = self.advance();
            let mut inner: Vec<TokenTree> = Vec::new();
            let close = match delim {
                Delimiter::Paren => ")",
                Delimiter::Bracket => "]",
                Delimiter::Brace => "}",
            };
            while !self.at(close) && !self.at("EOF") {
                inner.push(self.parse_one_tt()?);
            }
            self.expect(close, None)?;
            return Ok(TokenTree::Group { delim, tts: inner });
        }

        // $ 变量：$name 或 $name:spec 或 $(...)* / $(...),+
        if self.at("$") {
            let dollar = self.advance();
            if self.at("(") {
                // $(...)* / $(...),+ 重复
                let open = self.advance(); // consume "("
                let mut inner: Vec<TokenTree> = Vec::new();
                while !self.at(")") && !self.at("EOF") {
                    inner.push(self.parse_one_tt()?);
                }
                self.expect(")", None)?;
                let sep = self.accept(","); // 可选分隔符
                let rep = self.expect_one_of(&["*", "+"])?;
                return Ok(TokenTree::Repeat {
                    separator: sep.is_some(),
                    kind: if rep.kind == "*" { RepeatKind::Star } else { RepeatKind::Plus },
                    tts: inner,
                });
            }
            // $name 或 $name:spec
            let name_tok = self.expect_ident("宏变量名")?;
            let spec = if self.at(":") {
                // 只有 `:` 后跟已知片段说明符时，才按 `$name:spec` 处理；
                // 否则 `:` 是普通运算符（如三元表达式 `$x : $y` 中的 `:`），
                // $name 当作无说明符的变量捕获，`:` 留给后续 TokenTree::Token 解析。
                let is_spec = self.tok(1).is("IDENT") && matches!(
                    self.tok(1).text(),
                    "expr" | "stmt" | "ident" | "ty" | "block"
                );
                if is_spec {
                    self.accept(":");
                    let spec_tok = self.expect_ident("片段说明符")?;
                    match spec_tok.text() {
                        "expr" => FragmentSpec::Expr,
                        "stmt" => FragmentSpec::Stmt,
                        "ident" => FragmentSpec::Ident,
                        "ty" => FragmentSpec::Ty,
                        "block" => FragmentSpec::Block,
                        _ => unreachable!(),
                    }
                } else {
                    FragmentSpec::None
                }
            } else {
                FragmentSpec::None
            };
            return Ok(TokenTree::Var {
                name: name_tok.text().to_string(),
                spec,
            });
        }

        // 普通 token
        Ok(TokenTree::Token(self.advance()))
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
            while !self.at(")") {
                self.nl();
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
            return self.ne(t, Ty::Func { params: ps, ret });
        }
        // P0：`auto` 关键字已废除，类型推断统一使用 `var`
        if self.at("auto") || (self.at("IDENT") && self.tok(0).text() == "auto") {
            let t = self.advance();
            return self.fail::<TPtr>("E4001", &t, "P0-1", "`auto` 关键字已废除，请使用 `var` 进行类型推断", &[]);
        }
        // `autodrop T*`：带作用域自动释放的指针修饰符。离开作用域自动 ax_free。
        if self.at("autodrop") || (self.at("IDENT") && self.tok(0).text() == "autodrop") {
            let t = self.advance(); // 消耗 "autodrop"
            let inner = self.parse_type()?; // 解析完整内层类型（含 * 等后缀）
            return self.ne(t, Ty::Autodrop { inner });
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
        // B3 SIMD 向量类型：`vector<T, N>`，如 `vector<int,4>`、`vector<float,4>`
        if self.at("IDENT") && self.tok(0).text() == "vector" && self.tok(1).is("<") {
            let t = self.advance(); // 消耗 "vector"
            self.expect("<", None)?;
            self.nl();
            let elem = self.parse_type()?;
            self.nl();
            self.expect(",", None)?;
            self.nl();
            if !self.at("INT") {
                return self.fail("E4036", self.tok(0), "B3", "vector 类型第二个实参必须是整数车道数（如 vector<int,4>）", &[]);
            }
            let lanes_tok = self.advance();
            let lanes = if let TokVal::Int { value, .. } = &lanes_tok.val {
                *value as i64
            } else {
                unreachable!()
            };
            self.nl();
            self.expect_gt()?;
            if lanes <= 0 {
                return self.fail("E4036", &lanes_tok, "B3", "vector 车道数必须是正整数", &[]);
            }
            return self.ne(t, Ty::Vector { elem, lanes });
        }
        // P6-P2-T1 Future 类型：`Future<T>`，如 `Future<string>`、`Future<int>`
        if self.at("IDENT") && self.tok(0).text() == "Future" && self.tok(1).is("<") {
            let t = self.advance(); // 消耗 "Future"
            self.expect("<", None)?;
            self.nl();
            let inner = self.parse_type()?;
            self.nl();
            self.expect_gt()?;
            return self.ne(t, Ty::Future { inner });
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
            // B1：整数类型实参 → const 泛型实参（如 `Buffer<int, 4>`）
            if self.at("INT") {
                let t = self.advance();
                let value = if let TokVal::Int { value, .. } = &t.val {
                    *value
                } else {
                    unreachable!()
                };
                args.push(self.ne(t, Ty::ConstArg { value })?);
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
                    // 支持 `Type v <- ch` 声明+接收合并语法（Go 风格糖）：
                    //   `int v <- ch` 等价于 `int v` + `v <- ch`
                    // 仅对“无初值、单变量”的显式类型声明生效，避免与 `int v = ...` 歧义。
                    if let Stmt::VarDecl { explicit_ty: Some(_), inits, names, .. } = &s.k {
                        if inits.is_empty() && names.len() == 1 && self.at("<-") {
                            let var_name = names[0].clone();
                            let op_tok = self.tok(0).clone(); // 保存 <- 的位置
                            self.advance(); // 吃掉 <-
                            self.nl();
                            let rhs = self.parse_expr()?;
                            let lhs = self.ne(op_tok.clone(), Expr::Path { segs: vec![var_name.clone()], args: Vec::new() })?;
                            let chan_op = Stmt::ChanOp {
                                op: "<-".to_string(),
                                lhs,
                                rhs,
                            };
                            stmts.push(Box::new(s));
                            stmts.push(Box::new(self.nn(op_tok, chan_op)));
                            self.expect_term();
                            continue;
                        }
                    }
                    stmts.push(Box::new(s));
                    self.expect_term();
                }
                Ok(None) => {
                    // 语句被同步跳过（如不支持的 switch 已报 E2010 并跳过整个块），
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
            // `@asm` 是内联汇编前缀（asm 关键字已废除），不属于声明属性白名单，
            // 留给 parse_unary 解析成 Expr::InlineAsm。
            if self.tok(0).text() == "asm" {
                break;
            }
            let at = self.advance();
            if at.text() != "volatile" && at.text() != "threadLocal" && at.text() != "arena" {
                self.err("E3029", Some(&at), "L-23", "语句级只支持 `@volatile` / `@threadLocal` / `@arena` 属性（`@{0}` 只能用于函数或模块级声明）", &[&at.text()]);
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
            // @arena 只能修饰块语句；@volatile/@threadLocal 只能修饰变量声明。
            let is_arena = stmt_attrs.iter().any(|a| a.name == "arena");
            if is_arena {
                if !self.at("{") {
                    let at = &stmt_attrs[0].tok;
                    self.err("E3060", Some(at), "文稿 14", "`@arena` 只能修饰块语句（如 `@arena(ar) { ... }`）", &[]);
                }
            } else if !(self.at("IDENT") || k == "var") {
                let at = &stmt_attrs[0].tok;
                self.err("E3060", Some(at), "文稿 14", "`@volatile` / `@threadLocal` 只能修饰变量声明", &[]);
            }
        }
        if k == "{" {
            // @arena(ar) { ... }：arena 属性块，由 @arena 属性触发（arena 已非关键字）。
            if let Some(arena_attr) = stmt_attrs.iter().find(|a| a.name == "arena") {
                if arena_attr.args.len() != 1 {
                    return self.fail("E3063", &arena_attr.tok, "G-1", "@arena 需要 1 个 arena 变量名，如 `@arena(ar) { ... }`", &[]).map(Some);
                }
                let arena_var = arena_attr.args[0].clone();
                let b = self.parse_block()?;
                return Ok(Some(self.nn(t, Stmt::Arena { arena_var, body: b })));
            }
            let b = self.parse_block()?;
            return Ok(Some(self.nn(t, Stmt::Block(b))));
        }
        if k == "if" {
            let n = self.parse_if()?;
            return Ok(Some(self.nn(t, Stmt::If(Box::new(n)))));
        }
        if k == "match" {
            let n = self.parse_match()?;
            return Ok(Some(self.nn(t, Stmt::Match(Box::new(n)))));
        }
        if k == "static" {
            // D 语言风格 `static if` 编译期条件编译（语句级）。
            // `static if <cond> { stmts } else { stmts }`，可用于函数体内等任意语句作用域。
            let next = self.tok(1).clone();
            if next.is("if") {
                return self.parse_static_if_stmt();
            }
            // `static` 单独出现且后面不是 `if`：交由后续逻辑处理（如报错）
        }
        if k == "switch" {
            let n = self.parse_switch()?;
            return Ok(Some(self.nn(t, Stmt::Switch(Box::new(n)))));
        }
        if k == "for" {
            let f = self.parse_for(None)?;
            return Ok(Some(self.nn(t, f.k)));
        }
        if k == "while" {
            let w = self.parse_while()?;
            return Ok(Some(self.nn(t, w.k)));
        }
        if k == "go" {
            // `go f()`：Go 风格协程启动，在新线程中执行调用，不等待返回。
            self.advance();
            self.nl();
            let call = self.parse_expr()?;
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
        // `lock(m) { body }`：C# 风格互斥锁语句，等价于 lock(m)；{ body }；unlock(m)
        if k == "lock" {
            self.advance();
            self.nl();
            self.expect("(", None)?;
            self.nl();
            let expr = self.parse_expr()?;
            self.nl();
            self.expect(")", None)?;
            self.nl();
            let body = self.parse_block()?;
            return Ok(Some(self.nn(t, Stmt::Lock { expr, body })));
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
                let tk = self.tok(0).clone();
                return self.fail("E2001", &tk, "G-15", "`throw` 本身是语句，不能作为 return 的表达式", &[])
                .map(Some);
            }
            let v = self.parse_expr()?;
            return Ok(Some(self.nn(t, Stmt::Return { value: Some(v) })));
        }
        if k == "throw" {
            self.advance();
            self.nl();
            // Swift/Kotlin 风格：`throw "msg"` 自动包装为 error.Invalid，返回 result<T> 失败值
            // 保留原有语法：`throw error.NotFound("msg")` 显式指定错误变体
            if self.at("IDENT") && self.tok(0).text() == "error" {
                let (variant, msg) = self.parse_error_ctor_parts()?;
                return Ok(Some(self.nn(t, Stmt::Throw { variant, msg })));
            } else {
                let msg = self.parse_expr()?;
                return Ok(Some(self.nn(t, Stmt::Throw { variant: String::new(), msg })));
            }
        }
        if k == "defer" {
            self.advance();
            self.nl();
            // `defer call`（总执行）/ `defer(ok) call`（仅成功路径）/
            // `defer(fail) call`（仅失败路径）。`scope` 关键字已废除，ok/fail
            // 由 codegen 用条件表达式包在 defer 调用内部处理。
            let scope = if self.accept("(").is_some() {
                self.nl();
                let kind = if self.at("IDENT") {
                    let tk = self.tok(0).clone();
                    match tk.text() {
                        "ok" => { self.advance(); ScopeKind::Success }
                        "fail" => { self.advance(); ScopeKind::Failure }
                        _ => {
                            self.err("E2016", Some(&tk), "D2-01", "`defer(...)` 只接受 ok / fail", &[]);
                            self.advance(); // 消费非法参数，避免级联 E2001
                            ScopeKind::Exit
                        }
                    }
                } else {
                    let tk = self.tok(0).clone();
                    self.err("E2016", Some(&tk), "D2-01", "`defer(...)` 只接受 ok / fail", &[]);
                    ScopeKind::Exit
                };
                self.nl();
                self.expect(")", None)?;
                self.nl();
                kind
            } else if self.at("IDENT") && self.tok(0).text() == "scope" {
                // 旧写法 `defer scope(ok|fail|exit) call` 已废除：给明确迁移提示，
                // 并消费掉整个 scope(...) 以免后面产生级联错误。
                let tk = self.tok(0).clone();
                self.err("E2016", Some(&tk), "D2-01", "`defer scope(...)` 已废除，请改用 `defer(ok|fail) call`（或省略括号直接 `defer call`）", &[]);
                self.advance();
                if self.accept("(").is_some() {
                    self.nl();
                    while !self.at(")") && !self.at("EOF") { self.advance(); }
                    self.expect(")", None)?;
                }
                self.nl();
                ScopeKind::Exit
            } else {
                ScopeKind::Exit
            };
            let call = self.parse_expr()?;
            return Ok(Some(self.nn(t, Stmt::Defer { scope, call })));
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
        if k == "var" {
            self.advance();
            if self.at("(") {
                self.advance();
                let mut names = vec![self.expect_ident_or_underscore_name("变量名")?];
                while self.accept(",").is_some() {
                    names.push(self.expect_ident_or_underscore_name("变量名")?);
                }
                self.expect(")", None)?;
                self.expect("=", None)?;
                self.nl();
                let init = self.parse_expr()?;
                return Ok(Some(self.nn(t, Stmt::VarTuple { names, init })));
            }
            // 支持 `var a,b=1,2`：多个变量名（逗号分隔）+ 多个初值（逗号分隔）
            // `var` 是类型推断关键字，必须有初值（否则无法推断，E3002）。
            let mut names = vec![self.expect_ident("变量名")?.text().to_string()];
            while self.accept(",").is_some() {
                self.nl();
                names.push(self.expect_ident("变量名")?.text().to_string());
            }
            if !self.at("=") {
                let tk = self.tok(0).clone();
                self.err("E3002", Some(&tk), "文稿 3.3", "变量声明必须有初值", &[]);
            }
            self.expect("=", None)?;
            self.nl();
            let mut inits = vec![self.parse_expr()?];
            while self.accept(",").is_some() {
                self.nl();
                inits.push(self.parse_expr()?);
            }
            if names.len() != inits.len() {
                let tk = self.tok(0).clone();
                self.err(
                    "E4027",
                    Some(&tk),
                    "T-38",
                    "变量个数与初值个数不符：{0} 个变量，{1} 个初值",
                    &[&names.len(), &inits.len()],
                );
            }
            return Ok(Some(self.nn(
                t,
                Stmt::VarDecl {
                    explicit_ty: None,
                    is_var: true,
                    names,
                    inits,
                    attrs: stmt_attrs,
                },
            )));
        }
        // `:=` 短变量声明（Go 风格）：`name := init` / `a, b := 1, 2`。
        // 复用 VarDecl 的类型推断路径（explicit_ty: None, is_var: true），
        // sema/codegen 零改动；仅语句级（模块级仍用 var 或显式类型）。
        // 用 mark/reset 投机：`IDENT` 开头但后面不是 `:=` 时必须完整回滚，
        // 否则会吃掉表达式语句的 token 或误吞标签语法 `label: for`。
        if k == "IDENT" {
            let m = self.mark();
            let mut short_names = vec![t.text().to_string()];
            self.advance(); // 吃掉第一个名字
            while self.accept(",").is_some() {
                self.nl();
                if !self.at("IDENT") {
                    break;
                }
                short_names.push(self.tok(0).text().to_string());
                self.advance();
            }
            if self.at(":=") {
                self.advance();
                self.nl();
                // `:=` 后必须有初值；允许续行（`i :=\n  42`），但若续行后已是
                // 下一条语句/块结尾，则给 E3002 而不是让 parse_expr 报 E2001。
                const STMT_START: &[&str] = &[
                    "return", "if", "for", "while", "match", "var", "const", "defer",
                    "throw", "break", "continue", "}", ";", "EOF",
                ];
                if STMT_START.contains(&self.tok(0).kind.as_str()) {
                    let tk = self.tok(0).clone();
                    self.err("E3002", Some(&tk), "文稿 3.3", "变量声明必须有初值", &[]);
                    return Ok(None);
                }
                let mut inits = vec![self.parse_expr()?];
                while self.accept(",").is_some() {
                    self.nl();
                    inits.push(self.parse_expr()?);
                }
                if short_names.len() != inits.len() {
                    let tk = self.tok(0).clone();
                    self.err(
                        "E4027",
                        Some(&tk),
                        "T-38",
                        "变量个数与初值个数不符：{0} 个变量，{1} 个初值",
                        &[&short_names.len(), &inits.len()],
                    );
                }
                return Ok(Some(self.nn(
                    t,
                    Stmt::VarDecl {
                        explicit_ty: None,
                        is_var: true,
                        names: short_names,
                        inits,
                        attrs: stmt_attrs,
                    },
                )));
            }
            self.reset(m);
        }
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
        // 显式类型声明（投机）。一旦吃到 `=`，就已是声明而非"以类型名开头的表达式"，
        // 此后的语法错误必须保留（否则 `int n = g() try.len()` 会丢掉 E2009）
        let m = self.mark();
        match self.parse_type() {
            Ok(ty) => {
                if self.at("IDENT") {
                    // 支持 `int a,b=1,2`：多个变量名（逗号分隔）+ 多个初值（逗号分隔）
                    let mut names: Vec<String> = Vec::new();
                    loop {
                        names.push(self.expect_ident("变量名")?.text().to_string());
                        if !self.accept(",").is_some() {
                            break;
                        }
                        self.nl();
                        if !self.at("IDENT") {
                            // `int a, ` 后面不是变量名：回滚，走表达式路径
                            self.reset(m);
                            break;
                        }
                    }
                    if names.is_empty() {
                        self.reset(m);
                    } else if self.at("=") {
                        // 已提交为多变量声明：此后任何解析错误都必须向上传播
                        self.advance(); // 吃掉 '='
                        self.nl();
                        let mut inits: Vec<EPtr> = Vec::new();
                        loop {
                            inits.push(self.parse_expr()?);
                            if !self.accept(",").is_some() {
                                break;
                            }
                            self.nl();
                        }
                        if names.len() != inits.len() {
                            let tk = self.tok(0).clone();
                            self.err(
                                "E4027",
                                Some(&tk),
                                "T-38",
                                "变量个数与初值个数不符：{0} 个变量，{1} 个初值",
                                &[&names.len(), &inits.len()],
                            );
                        }
                        return Ok(Some(self.nn(
                            t,
                            Stmt::VarDecl {
                                explicit_ty: Some(ty),
                                is_var: false,
                                names,
                                inits,
                                attrs: stmt_attrs,
                            },
                        )));
                    } else {
                        // 没有 `=`：方案 B 允许无初值，inits 为空，零初始化
                        // 仅当后继是语句终止符时才作为变量声明，否则回滚走表达式路径
                        // `int v <- ch`：后继是 `<-` 表示声明+接收合并，也生成 VarDecl（由 parse_block_inner 补齐 ChanOp）
                        if self.at("NL") || self.at(";") || self.at("}") || self.at("EOF") || self.at("<-") {
                            return Ok(Some(self.nn(
                                t.clone(),
                                Stmt::VarDecl {
                                    explicit_ty: Some(ty),
                                    is_var: false,
                                    names,
                                    inits: vec![],
                                    attrs: stmt_attrs,
                                },
                            )));
                        }
                        // 有后续 token 但不是 `=`：回滚，走表达式路径
                        self.reset(m);
                    }
                }
                self.reset(m);
            }
            Err(_) => self.reset(m),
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
        // `lhs <- rhs`：通道收发语句（Go 风格）。方向由 sema 按类型判断：
        //   lhs 为 Channel → 发送（`ch <- v`）；rhs 为 Channel → 接收赋值（`v <- ch`）。
        if self.at("<-") {
            self.advance();
            self.nl();
            let rhs = self.parse_expr()?;
            return Ok(Some(self.nn(
                t,
                Stmt::ChanOp {
                    op: "<-".to_string(),
                    lhs,
                    rhs,
                },
            )));
        }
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
        if self.at("=")
            || self.at("+=")
            || self.at("-=")
            || self.at("*=")
            || self.at("/=")
            || self.at("%=")
            || self.at("??=")
        {
            let op = self.advance().kind.clone();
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
            let op = self.advance().kind.clone();
            return Ok(Some(self.nn(
                t,
                Stmt::Simple { lhs, op: None, rhs: None, incdec: Some(op) },
            )));
        }
        Ok(Some(self.nn(t, Stmt::Simple { lhs, op: None, rhs: None, incdec: None })))
    }

    /// 语句级 `const`：与模块级 ConstDecl 同构（sema 走 check_local_const）。
    fn parse_const_stmt(&mut self) -> PResult<N<Stmt>> {
        let t = self.expect("const", None)?;
        let mut ty: Option<TPtr> = None;
        let m = self.mark();
        match self.parse_type() {
            Ok(cand) => {
                if self.at("IDENT") {
                    ty = Some(cand);
                } else {
                    self.reset(m);
                }
            }
            Err(_) => self.reset(m),
        }
        let name = self.expect_ident("常量名")?;
        self.expect("=", None)?;
        self.nl();
        let init = self.parse_expr()?;
        Ok(self.nn(
            t,
            Stmt::Const { vis: None, ty, name: name.text().to_string(), init },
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
        // if 条件不得加括号，强制只保留 `if 条件 {{ ... }}` 的写法
        if self.at("(") {
            let tk = self.tok(0).clone();
            self.err("E2016", Some(&tk), "文稿 5.1", "if 条件不得加括号，请写成 `if 条件 {{ ... }}`", &[]);
            // 跳过括号内的表达式，直到 { 或 行尾，避免级联错误
            self.advance(); // consume '('
            while !self.at("{") && !self.at("NL") && !self.at("EOF") {
                self.advance();
            }
            if self.at(")") {
                self.advance(); // consume ')'
            }
        }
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

    /// `static if (cond) { items } else { items }`：编译期条件编译。
    /// cond 必须是编译期常量布尔表达式；分支体内是模块级项（Item 列表）。
    fn parse_static_if(&mut self, attrs: Vec<Attr>) -> PResult<Vec<N<Item>>> {
        let t = self.advance(); // consume 'static'
        let _ = attrs; // static if 不携带顶层属性
        self.expect("if", None)?;
        self.nl();
        // static if 条件不得加括号，与常规 if 保持一致
        if self.at("(") {
            let tk = self.tok(0).clone();
            self.err("E2016", Some(&tk), "文稿 5.1", "static if 条件不得加括号，请写成 `static if 条件 {{ ... }}`", &[]);
            self.advance(); // consume '('
            while !self.at("{") && !self.at("NL") && !self.at("EOF") {
                self.advance();
            }
            if self.at(")") {
                self.advance(); // consume ')'
            }
        }
        let cond = self.parse_expr()?;
        self.nl();
        let then_items = self.parse_static_if_branch("static if 的 then 分支体")?;
        let mut else_items: Vec<N<Item>> = Vec::new();
        let save = self.p;
        self.nl();
        if self.at("else") {
            self.advance();
            self.nl();
            if self.at("if") {
                // static if ... else static if ... 链式
                let inner = self.parse_static_if(Vec::new())?;
                else_items = inner;
            } else {
                else_items = self.parse_static_if_branch("static if 的 else 分支体")?;
            }
        } else {
            self.p = save;
        }
        let _ = t;
        Ok(vec![self.nn(t, Item::StaticIf { cond, then_items, else_items })])
    }

    /// 解析 `static if` 分支体 `{ ... }`，内部是模块级项（Item 列表）。
    fn parse_static_if_branch(&mut self, what: &str) -> PResult<Vec<N<Item>>> {
        let t = self.expect("{", None)?;
        let mut items: Vec<N<Item>> = Vec::new();
        loop {
            self.nl();
            if self.at("}") || self.at("EOF") {
                break;
            }
            match self.parse_top_item() {
                Ok(mut its) => items.append(&mut its),
                Err(e) => {
                    self.report(&e);
                    self.sync();
                }
            }
            if self.errors >= MAX_PARSE_ERRORS {
                break;
            }
        }
        self.expect("}", None)?;
        let _ = t;
        let _ = what;
        Ok(items)
    }

    /// 解析语句级 `static if`：`static if <cond> { stmts } else { stmts }`。
    /// 条件不得加括号；分支体为语句块（可包含普通语句）。
    fn parse_static_if_stmt(&mut self) -> PResult<Option<N<Stmt>>> {
        let t_static = self.advance(); // consume 'static'
        self.expect("if", None)?;
        self.nl();
        // static if 条件不得加括号
        if self.at("(") {
            let tk = self.tok(0).clone();
            self.err("E2016", Some(&tk), "文稿 5.1", "static if 条件不得加括号，请写成 `static if 条件 {{ ... }}`", &[]);
            self.advance(); // consume '('
            while !self.at("{") && !self.at("NL") && !self.at("EOF") {
                self.advance();
            }
            if self.at(")") {
                self.advance(); // consume ')'
            }
        }
        let cond = self.parse_expr()?;
        self.nl();
        let then_block = self.parse_block()?; // { stmts }
        let mut else_stmts: Vec<SPtr> = Vec::new();
        let save = self.p;
        self.nl();
        if self.at("else") {
            self.advance();
            self.nl();
            if self.at("if") {
                // static if ... else static if ... 链式
                if let Some(inner) = self.parse_static_if_stmt()? {
                    // 将内层 static if 作为 else 分支的单条语句
                    else_stmts = vec![Box::new(inner)];
                }
            } else {
                let else_block = self.parse_block()?;
                else_stmts = else_block.stmts;
            }
        } else {
            self.p = save;
        }
        let _ = t_static;
        Ok(Some(self.nn(t_static, Stmt::StaticIf {
            cond,
            then_stmts: then_block.stmts,
            else_stmts,
        })))
    }

    fn parse_while(&mut self) -> PResult<N<Stmt>> {
        let t = self.expect("while", None)?;
        self.nl();
        // while 条件不得加括号，强制只保留 `while 条件 {{ ... }}` 的写法
        if self.at("(") {
            let tk = self.tok(0).clone();
            self.err("E2016", Some(&tk), "文稿 5.1", "while 条件不得加括号，请写成 `while 条件 {{ ... }}`", &[]);
            self.advance(); // consume '('
            while !self.at("{") && !self.at("NL") && !self.at("EOF") {
                self.advance();
            }
            if self.at(")") {
                self.advance(); // consume ')'
            }
        }
        let cond = self.parse_expr()?;
        self.nl();
        let body = self.parse_branch("while 的分支体")?;
        Ok(self.nn(
            t,
            Stmt::While { cond, body },
        ))
    }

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
                    op: "<-".to_string(),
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
            // `for { }` 死循环并入 Stmt::While，cond 为恒真布尔字面量
            // 先 clone tok，再移动 t 给 nn，避免 E0382
            let cond_tok = t.clone();
            return Ok(self.nn(
                t,
                Stmt::While {
                    cond: Box::new(N {
                        id: 0,
                        tok: cond_tok,
                        k: Expr::BoolLit { value: true },
                    }),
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
            // 相同（死循环），并入 Stmt::While，避免两条无限循环 AST/语义/代码生成路径。
            if init.is_none() && cond.is_none() && step.is_none() {
                let cond_tok = t.clone();
                return Ok(self.nn(
                    t,
                    Stmt::While {
                        cond: Box::new(N {
                            id: 0,
                            tok: cond_tok,
                            k: Expr::BoolLit { value: true },
                        }),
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
                Stmt::For { label, kind: ForKind::Kv { var: v1, var2: v2, iterable: it }, body },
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
                    _ => ForKind::Iter { var: v, iterable: it },
                }
            }
            Expr::Range { lo, hi, inclusive } => {
                let mut step = None;
                let mut actual_hi = hi.clone();
                if let Expr::MethodCall { recv, name, args, .. } = &hi.k {
                    if name == "step" && args.len() == 1 {
                        step = Some(args[0].k.expr.clone());
                        actual_hi = recv.clone();
                    }
                }
                ForKind::Range {
                    var: v,
                    lo: lo.clone(),
                    hi: actual_hi,
                    inclusive: *inclusive,
                    step,
                }
            }
            _ => ForKind::Iter { var: v, iterable: it },
        };
            Ok(self.nn(t, Stmt::For { label, kind, body }))
        } else {
            // 条件循环：`for cond { ... }`，等价于旧 `while cond { ... }`
            // for 条件不得加括号，与 while/if/match/switch 保持一致（E2016）
            if self.at("(") {
                let tk = self.tok(0).clone();
                self.err("E2016", Some(&tk), "文稿 5.1", "for 条件不得加括号，请写成 `for 条件 {{ ... }}`", &[]);
                self.advance(); // consume '('
                while !self.at("{") && !self.at("NL") && !self.at("EOF") {
                    self.advance();
                }
                if self.at(")") {
                    self.advance(); // consume ')'
                }
            }
            let cond = self.parse_expr()?;
            // 彻底取消 `for IDENT < expr` / `for IDENT <= expr` 自动计数器写法：
            // 即使 IDENT 已声明，也不再接受此形式，改用 `while IDENT < expr {}`。
            if let Expr::Binary { op, lhs, rhs: _ } = &cond.k {
                if (op == "<" || op == "<=") {
                    if let Expr::Path { segs, .. } = &lhs.k {
                        if segs.len() == 1 {
                            return self.fail(
                                "E3062",
                                &cond.tok,
                                "N-17",
                                "`for {0} {1}` 已取消，循环变量需先声明，或改用 `while {0} {1}` 条件循环",
                                &[&segs[0], &op],
                            );
                        }
                    }
                }
            }
            self.nl();
            let body = self.parse_block()?;
            Ok(self.nn(t, Stmt::While { cond, body }))
        }
    }

    /// 解析三段式 for 的 init 部分（在 `;` 之前）。
    /// 支持：
    ///   - 空（下一个是 `;`）→ 返回 None
    ///   - `var name = expr`
    ///   - `type name = expr`（如 `int i = 0`）
    ///   - `name := expr`（Go 风格）
    ///   - 普通表达式（如 `j`、`i = 0`）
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
                explicit_ty: None,
                is_var: true,
                names: vec![name],
                inits: vec![init],
            }));
        }
        // `type name = expr`（如 `int i = 0`）：试探性解析类型，确认后面跟 `IDENT =`
        let m = self.mark();
        if let Ok(ty) = self.parse_type() {
            self.nl();
            if self.at("IDENT") {
                let name_tok = self.tok(0).clone();
                let name = name_tok.text().to_string();
                self.advance(); // 变量名
                self.nl();
                if self.accept("=").is_some() {
                    self.nl();
                    let init = self.parse_expr()?;
                    return Ok(Some(ForInit::VarDecl {
                        explicit_ty: Some(ty),
                        is_var: false,
                        names: vec![name],
                        inits: vec![init],
                    }));
                }
            }
        }
        self.reset(m);

        // `name := expr`（Go 风格短变量声明）
        if self.at("IDENT") && self.tok(1).is(":=") {
            let name = self.expect_ident("循环变量")?.text().to_string();
            self.advance(); // :=
            self.nl();
            let init_expr = self.parse_expr()?;
            return Ok(Some(ForInit::VarDecl {
                explicit_ty: None,
                is_var: false,
                names: vec![name],
                inits: vec![init_expr],
            }));
        }

        // 普通表达式 init（如 `j`、`i = 0`）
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
            let op = op_tok.kind.clone();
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
            let assign = self.ne(lhs_tok, Expr::Binary { op: "=".to_string(), lhs, rhs })?;
            return Ok(ForStep::Expr { expr: assign });
        }
        // 普通表达式
        let expr = self.parse_expr()?;
        Ok(ForStep::Expr { expr })
    }

    fn parse_match(&mut self) -> PResult<MatchNode> {
        let t = self.expect("match", None)?;
        self.nl();
        // match 条件不得加括号，强制只保留 `match 值 {{ ... }}` 的写法
        if self.at("(") {
            let tk = self.tok(0).clone();
            self.err("E2016", Some(&tk), "文稿 5.1", "match 条件不得加括号，请写成 `match 值 {{ ... }}`", &[]);
            self.advance(); // consume '('
            while !self.at("{") && !self.at("NL") && !self.at("EOF") {
                self.advance();
            }
            if self.at(")") {
                self.advance(); // consume ')'
            }
        }
        let scrut = self.parse_expr()?;
        self.nl();
        self.expect("{", None)?;
        let mut arms = Vec::new();
        loop {
            self.nl();
            if self.at("}") {
                break;
            }
            let pat = self.parse_pattern()?;
            let ptok = pat.tok.clone();
            self.nl();
            self.expect("=>", None)?;
            self.nl();
            let body = self.parse_expr()?;
            arms.push(Arm { tok: ptok.clone(), pat, body });
            self.nl();
            if self.accept(",").is_none() {
                break;
            }
        }
        self.nl();
        self.expect("}", None)?;
        let _ = t;
        Ok(MatchNode { scrutinee: scrut, arms })
    }

    fn parse_switch(&mut self) -> PResult<SwitchNode> {
        let t = self.expect("switch", None)?;
        self.nl();

        // switch 条件不得加括号，强制只保留 `switch 值 {{ ... }}` 或 `switch {{ ... }}` 的写法
        if self.at("(") {
            let tk = self.tok(0).clone();
            self.err("E2016", Some(&tk), "文稿 5.1", "switch 条件不得加括号，请写成 `switch 值 {{ ... }}` 或 `switch {{ ... }}`", &[]);
            self.advance(); // consume '('
            while !self.at("{") && !self.at("NL") && !self.at("EOF") {
                self.advance();
            }
            if self.at(")") {
                self.advance(); // consume ')'
            }
        }

        // 判断是否有表达式：
        //   `switch {` —— expressionless（无表达式 switch）
        //   `switch expr {` —— 有表达式但省略括号（Go 风格）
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
            // default 分支
            if self.at("default") {
                let dtk = self.advance();
                self.nl();
                self.expect(":", None)?;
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
                arms.push(SwitchArm { tok: dtk, pats: Vec::new(), body, fallthrough });
                self.nl();
                continue;
            }
            // case 分支：case v1, v2, ...: （值 switch，每个值可为任意表达式）
            //       或 case T [x]: （类型 switch，T 为类型名，可选绑定名 x）
            let ctk = self.expect("case", None)?;
            self.nl();

            let mut pats: Vec<N<Pat>> = Vec::new();
            loop {
                // 类型 switch：case 后跟 RESERVED_TYPES 中的类型名
                if self.at("IDENT") && RESERVED_TYPES.contains(&self.tok(0).text()) {
                    let ty = self.parse_type()?;
                    // 可选绑定名：case string x: 或 case string x,
                    let bind = if self.at("IDENT")
                        && (self.tok(1).is(":") || self.tok(1).is(","))
                    {
                        Some(self.advance().text().to_string())
                    } else {
                        None
                    };
                    pats.push(self.nn(ctk.clone(), Pat::Type { ty, bind: bind.unwrap_or_default() }));
                } else {
                    // 值 switch：case 后接受任意表达式
                    let expr = self.parse_expr()?;
                    pats.push(self.nn(ctk.clone(), Pat::Lit { expr }));
                }
                self.nl();
                if self.accept(",").is_none() {
                    break;
                }
                self.nl();
            }

            self.nl();
            self.expect(":", None)?;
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

            arms.push(SwitchArm { tok: ctk, pats, body, fallthrough });
            self.nl();
        }
        self.nl();
        self.expect("}", None)?;
        let _ = t;
        Ok(SwitchNode { scrutinee, arms })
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
            lhs = self.ne(tok, Expr::Binary { op: "||".to_string(), lhs, rhs })?;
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
            lhs = self.ne(tok, Expr::Binary { op: "&&".to_string(), lhs, rhs })?;
        }
        Ok(lhs)
    }

    fn parse_equality(&mut self) -> PResult<EPtr> {
        let mut lhs = self.parse_relational()?;
        while self.at("==") || self.at("!=") {
            let op = self.advance().kind.clone();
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
            let op = self.advance().kind.clone();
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
            lhs = self.ne(tok, Expr::Binary { op: "|".to_string(), lhs, rhs })?;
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
            lhs = self.ne(tok, Expr::Binary { op: "^".to_string(), lhs, rhs })?;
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
            lhs = self.ne(tok, Expr::Binary { op: "&".to_string(), lhs, rhs })?;
        }
        Ok(lhs)
    }

    fn parse_shift(&mut self) -> PResult<EPtr> {
        let mut lhs = self.parse_additive()?;
        while self.at("<<") || self.at(">>") {
            let op = self.advance().kind.clone();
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
            let op = self.advance().kind.clone();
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
            let op = self.advance().kind.clone();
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
            return self.ne(t.clone(), Expr::Unary { op: t.kind.clone(), operand });
        }
        if t.is("&") {
            // 取地址 `&x` 或可变引用 `&mut x`
            self.advance();
            let mutable = if self.at("IDENT") && self.tok(0).text() == "mut" {
                self.advance(); // 消耗 `mut` 关键字
                true
            } else {
                false
            };
            let operand = self.parse_unary()?;
            return self.ne(t.clone(), Expr::AddrOf { operand, mutable });
        }
        if t.is("*") {
            // 解引用 `*p`
            self.advance();
            let operand = self.parse_unary()?;
            return self.ne(t.clone(), Expr::Deref { operand });
        }
        if t.is("ATTR") && t.text() == "asm" {
            // 内联汇编前缀：`@asm "模板" : 输出 : 输入 : clobber`
            // （`asm` 关键字已废除，改由 @asm 属性前缀承载；AST 仍是 Expr::InlineAsm）
            return self.parse_asm(t);
        }
        if t.is("IDENT") && t.text() == "asm" {
            self.err("E2016", Some(&t), "A-1", "`asm` 关键字已废除，请改用 `@asm` 属性前缀（如 `@asm \"nop\"`）", &[]);
            // 仍按旧语法解析完，避免级联 E2001；错误已记，编译会失败
            return self.parse_asm(t);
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
            self.err("E2010", Some(&t), "文稿 11.1", "不支持前缀 `{0}`，请写成语句 `x {1}`", &[&t.kind, &t.kind]);
            self.advance();
            let operand = self.parse_unary()?;
            return self.ne(t.clone(), Expr::Unary { op: t.kind.clone(), operand });
        }
        // C 预处理器 `#` 字符串化运算符（宏体内）：`#param` → 将形参转为字符串字面量
        if t.is("POUND") {
            self.advance();
            let target = self.parse_unary()?;
            return self.ne(t.clone(), Expr::Stringify { target });
        }
        // P6-P2-T1 `await expr`：仅限 async 函数体内（sema 后续校验）
        if t.is("await") {
            self.advance();
            let inner = self.parse_unary()?;
            return self.ne(t.clone(), Expr::Await { inner });
        }
        // `<-ch`：从通道接收一个值（表达式形式），用于 `x = <-ch`。
        if t.is("<-") {
            self.advance();
            let chan = self.parse_unary()?;
            return self.ne(t.clone(), Expr::ChanRecv { chan });
        }
        self.parse_postfix()
    }

    // ---------------- P0：内联汇编 / alignof / offsetof ----------------

    /// `asm "模板" : 输出操作数 : 输入操作数 : clobber`
    /// （`volatile` 关键字已废除，改用 `@volatile` 属性；此处不再解析 volatile 修饰符）
    fn parse_asm(&mut self, asm_tok: Tok) -> PResult<EPtr> {
        self.advance(); // consume `asm`
        let volatile = false;
        // 模板字符串可带可不带括号：`asm("..." : ...)` 或 `asm "..." : ...`
        let paren = self.accept("(").is_some();
        let asm_str = if self.at("STR") {
            let t = self.advance();
            self.asm_string_text(&t)
        } else {
            let t = self.tok(0).clone();
            return self.fail("E2001", &t, "G-2", "期望汇编模板字符串", &[]);
        };
        let mut outputs: Vec<AsmOperand> = Vec::new();
        let mut inputs: Vec<AsmOperand> = Vec::new();
        let mut clobbers: Vec<String> = Vec::new();
        if self.at(":") {
            self.advance();
            outputs = self.parse_asm_operands()?;
        }
        if self.at(":") {
            self.advance();
            inputs = self.parse_asm_operands()?;
        }
        if self.at(":") {
            self.advance();
            clobbers = self.parse_asm_clobbers()?;
        }
        if paren {
            self.expect(")", None)?;
        }
        self.ne(asm_tok, Expr::InlineAsm { asm_str, volatile, outputs, inputs, clobbers })
    }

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

    /// 从字符串字面量 Token 提取纯文本（仅单段纯 Text 的字面量），否则返回空串
    fn asm_string_text(&self, t: &Tok) -> String {
        match &t.val {
            crate::frontend::lexer::TokVal::Str(parts) => {
                if parts.len() == 1 {
                    match &parts[0] {
                        StrPart::Text(txt) => txt.clone(),
                        _ => String::new(),
                    }
                } else {
                    String::new()
                }
            }
            _ => String::new(),
        }
    }

    /// 解析汇编输出/输入操作数列表（逗号分隔）：
    ///   新形式 `"约束"(表达式)`，如 `"=r"(dst)`、`"r"(src)`
    ///   旧形式裸标识符（P1-5 前语法，constraint 记 None，codegen 推断默认约束）
    fn parse_asm_operands(&mut self) -> PResult<Vec<AsmOperand>> {
        let mut list = Vec::new();
        loop {
            self.nl();
            if self.at(":") || self.at(")") || self.at("EOF") {
                break;
            }
            if self.at("STR") {
                let t = self.advance();
                let constraint = self.asm_string_text(&t);
                self.expect("(", None)?;
                let expr = self.parse_expr()?;
                self.expect(")", None)?;
                list.push(AsmOperand { constraint: Some(constraint), expr });
            } else {
                let t = self.expect_ident("汇编操作数")?;
                let name = t.text().to_string();
                let expr = self.ne(t, Expr::Path { segs: vec![name], args: Vec::new() })?;
                list.push(AsmOperand { constraint: None, expr });
            }
            self.nl();
            if self.accept(",").is_none() {
                break;
            }
        }
        Ok(list)
    }

    /// 解析 clobber 列表（裸标识符或字符串，如 `memory` / `"memory"` / `cc`）
    fn parse_asm_clobbers(&mut self) -> PResult<Vec<String>> {
        let mut list = Vec::new();
        loop {
            self.nl();
            if self.at(":") || self.at(")") || self.at("EOF") {
                break;
            }
            if self.at("STR") {
                let t = self.advance();
                list.push(self.asm_string_text(&t));
            } else {
                let t = self.expect_ident("clobber 名称")?;
                list.push(t.text().to_string());
            }
            self.nl();
            if self.accept(",").is_none() {
                break;
            }
        }
        Ok(list)
    }

    fn parse_postfix(&mut self) -> PResult<EPtr> {
        // `++`/`--` 只认**语句最外层**的 postfix 链：进入本函数时把标志一次性
        // 消费掉，之后任何嵌套表达式（实参、下标、括号、数组元素）里再遇到
        // `++` 都走 E2010。否则 `print(a++)` 里的 `++` 会被语句层当成尾巴吞掉，
        // 只剩一串同一位置的恢复错误。
        let top = std::mem::replace(&mut self.allow_incdec, false);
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
            // C 预处理器 `##` token 拼接运算符（宏体内）：`lhs##rhs` → 拼接为一个标识符/表达式
            if self.at("DOUBLE_POUND") {
                let op_tok = self.advance();
                let rhs = self.parse_primary()?;
                let tok = e.tok.clone();
                e = self.ne(tok, Expr::Concat { lhs: e, rhs })?;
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
                if top {
                    break;
                }
                let op = self.tok(0).kind.clone();
                self.err("E2010", None, "文稿 11.1", "`{0}` 只能单独成语句，不能出现在表达式内部", &[&op]);
                self.advance();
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
        if self.at("&") && !self.tok(1).is("{") {
            // `&{ ... }`：块字面量不可借用，`&` 不与块实参组合
            self.advance();
            borrow = true;
            // `&mut expr`：显式可变引用
            if self.at("IDENT") && self.tok(0).text() == "mut" {
                self.advance(); // 消耗 `mut`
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
                e = self.ne(tok, Expr::AddrOf { operand: e, mutable: arg_mutable })?;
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
            return self.fail("E5006", &tk, "N-20", "`new` 关键字已废除，请省略 new，直接写成 `{0}(args)`", &[&tk.text()]);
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
            // 解析第一个元素表达式，随后检查是否为列表推导式 `for` 分支
            let first = self.parse_expr()?;
            self.nl();
            // Python 风格列表推导式：[expr for var in range [if cond]]
            if self.at("for") {
                self.advance(); // consume 'for'
                self.nl();
                let var_tok = self.expect_ident("推导式变量名")?;
                let var = var_tok.text().to_string();
                self.nl();
                self.expect("in", None)?;
                self.nl();
                let iter = self.parse_range()?;
                self.nl();
                let cond = if self.at("if") {
                    self.advance();
                    self.nl();
                    Some(self.parse_expr()?)
                } else {
                    None
                };
                self.nl();
                self.expect("]", None)?;
                return self.ne(t, Expr::ArrayComp {
                    elem: first,
                    var,
                    iter,
                    cond,
                });
            }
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
                let key: String;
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
                // 标识符键带冒号：`{ a: 1 }`，自动把标识符当作字符串键
                if kt.is("IDENT") && self.tok(1).is(":") {
                    key = kt.text().to_string();
                    self.advance(); // consume IDENT
                    self.nl();
                    self.expect(":", None)?;
                    self.nl();
                    let v = self.parse_expr()?;
                    pairs.push((key, v));
                    self.nl();
                    if self.accept(",").is_none() {
                        break;
                    }
                    self.nl();
                    continue;
                }
                // 字符串键 `{ "a": 1 }` 已废除（L1），请改用标识符键 `{ a: 1 }`
                self.err("E4033", Some(&kt), "L1-01", "`{...}` 的字符串键已废除，请改用标识符键 `{ a: 1 }`", &[]);
                key = String::new();
                self.advance();
                self.nl();
                self.expect(":", None)?;
                self.nl();
                let v = self.parse_expr()?;
                pairs.push((key, v));
                self.nl();
                if self.accept(",").is_none() {
                    break;
                }
                self.nl();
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
                kind: "is_as".to_string(),
                ty: None,
                target: Some(target),
                expr: Some(expr),
                interface: None,
            });
        }
        // 原来的 `is(...)` 形式
        self.expect("(", None)?; // consume `(`
        self.nl();
        let left_ty = self.parse_type()?;
        self.nl();
        if self.at("==") {
            self.advance();
            self.nl();
            let right_ty = self.parse_type()?;
            self.nl();
            self.expect(")", None)?;
            return self.ne(t, Expr::IsType {
                kind: "eq".to_string(),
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
                kind: "impl".to_string(),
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
                let mut borrow = None;
                if self.at("&") {
                    self.advance();
                    borrow = Some("mut".to_string());
                    if self.at("const") {
                        self.advance();
                        borrow = Some("const".to_string());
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
