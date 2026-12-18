//! LSP 服务器（Phase 3：补全、重命名、代码动作）。
//!
//! 使用标准库手动实现 JSON-RPC 分帧（Content-Length），不依赖 serde_json 等外部 crate。
//!
//! 流程：
//!   textDocument/didOpen / textDocument/didChange
//!     → check_file()（lex → parse → sema::analyze → cache.upsert_from_sema）
//!     → publish_diagnostics()（textDocument/publishDiagnostics 通知）
//!   textDocument/definition → cache.find_symbol + SymbolIndex → Location
//!   textDocument/hover     → cache.find_symbol + 种类感知 Markdown → Hover
//!   textDocument/completion → 符号 + 关键字候选列表
//!   textDocument/rename     → 符号引用定位 + WorkspaceEdit
//!   textDocument/codeAction → 基于诊断的修复建议

use crate::diag::{self, Diags, Severity};
use crate::frontend::lexer;
use crate::frontend::parser;
use crate::sema;
use crate::lsp::cache::{SemanticCache, SymbolKind};
use crate::lsp::symbols::SymbolIndex;
use std::io::{self, BufRead, Write};
use std::process;

pub struct LspServer {
    /// 语义缓存（文件级检查结果）。
    pub cache: SemanticCache,
    /// 客户端能力（initialize 请求中携带，原始 JSON 字符串）。
    pub client_capabilities: Option<String>,
    /// 服务器能力（initialize 响应中返回）。
    pub server_capabilities: ServerCapabilities,
    /// 是否已收到 initialized 通知。
    pub initialized: bool,
}

/// LSP 服务器能力。
#[derive(Clone, Debug)]
pub struct ServerCapabilities {
    /// 是否支持文本文档同步（didOpen/didChange/didClose）。
    pub text_document_sync: bool,
    /// 是否支持 go-to-definition。
    pub definition_provider: bool,
    /// 是否支持 hover。
    pub hover_provider: bool,
    /// 是否支持补全。
    pub completion_provider: bool,
    /// 是否支持重命名。
    pub rename_provider: bool,
    /// 是否支持代码动作。
    pub code_action_provider: bool,
    /// 是否支持签名帮助（signatureHelp）。
    pub signature_help_provider: bool,
    /// 是否支持工作区符号搜索（workspace/symbol）。
    pub workspace_symbol_provider: bool,
    /// 是否支持文档格式化（documentFormatting）。
    pub document_formatting_provider: bool,
}

impl Default for ServerCapabilities {
    fn default() -> Self {
        Self {
            text_document_sync: true,
            definition_provider: true,
            hover_provider: true,
            completion_provider: true,
            rename_provider: true,
            code_action_provider: true,
            signature_help_provider: true,
            workspace_symbol_provider: true,
            document_formatting_provider: true,
        }
    }
}

impl LspServer {
    pub fn new() -> Self {
        Self {
            cache: SemanticCache::new(),
            client_capabilities: None,
            server_capabilities: ServerCapabilities::default(),
            initialized: false,
        }
    }

    /// 主循环：读取 stdin 的 JSON-RPC 消息，处理并写入 stdout。
    pub fn run(&mut self) -> io::Result<()> {
        let stdin = io::stdin();
        let mut stdin = stdin.lock();
        let stdout = io::stdout();
        let mut stdout = stdout.lock();

        loop {
            // 读取一个完整的 JSON-RPC 消息（Content-Length 分帧）。
            let msg = match read_message(&mut stdin) {
                Ok(Some(m)) => m,
                Ok(None) => break, // EOF
                Err(e) => {
                    let _ = writeln!(io::stderr(), "axc lsp: 读取消息失败：{e}");
                    break;
                }
            };

            let response = self.handle_message(&msg);
            if let Some(resp) = response {
                write_message(&mut stdout, &resp)?;
            }
        }

        Ok(())
    }

    /// 处理单条 JSON-RPC 消息（手动解析，不依赖 serde_json）。
    fn handle_message(&mut self, msg: &str) -> Option<String> {
        let trimmed = msg.trim();
        if trimmed.is_empty() {
            return None;
        }

        // 简单判断是否为通知（没有 id 字段）或请求（有 id 字段）。
        // 提取 method。
        let method = extract_json_str(trimmed, "method");
        let id = extract_json_value(trimmed, "id"); // 返回原始 JSON 值字符串

        let method = method.as_deref();

        match method {
            Some("initialize") => {
                let params = extract_json_obj(trimmed, "params");
                let caps = extract_json_str(&params, "capabilities");
                self.client_capabilities = caps;
                Some(rpc_response(&id, &initialize_result()))
            }
            Some("initialized") => {
                self.initialized = true;
                None // 通知，无需响应
            }
            Some("shutdown") => {
                Some(rpc_response(&id, "null"))
            }
            Some("exit") => {
                process::exit(0);
            }
            Some("textDocument/didOpen") => {
                self.handle_did_open(trimmed);
                None
            }
            Some("textDocument/didChange") => {
                self.handle_did_change(trimmed);
                None
            }
            Some("textDocument/didClose") => {
                self.handle_did_close(trimmed);
                None
            }
            Some("textDocument/definition") => {
                let params = extract_json_obj(trimmed, "params");
                let id_val = extract_json_value(trimmed, "id");
                let result = self.handle_definition(&params);
                Some(rpc_response(&id_val, &result))
            }
            Some("textDocument/hover") => {
                let params = extract_json_obj(trimmed, "params");
                let id_val = extract_json_value(trimmed, "id");
                let result = self.handle_hover(&params);
                Some(rpc_response(&id_val, &result))
            }
            Some("textDocument/completion") => {
                let params = extract_json_obj(trimmed, "params");
                let id_val = extract_json_value(trimmed, "id");
                let result = self.handle_completion(&params);
                Some(rpc_response(&id_val, &result))
            }
            Some("textDocument/rename") => {
                let params = extract_json_obj(trimmed, "params");
                let id_val = extract_json_value(trimmed, "id");
                let result = self.handle_rename(&params);
                Some(rpc_response(&id_val, &result))
            }
            Some("textDocument/codeAction") => {
                let params = extract_json_obj(trimmed, "params");
                let id_val = extract_json_value(trimmed, "id");
                let result = self.handle_code_action(&params);
                Some(rpc_response(&id_val, &result))
            }
            Some("textDocument/documentSymbol") => {
                let params = extract_json_obj(trimmed, "params");
                let id_val = extract_json_value(trimmed, "id");
                let result = self.handle_document_symbol(&params);
                Some(rpc_response(&id_val, &result))
            }
            Some("textDocument/signatureHelp") => {
                let params = extract_json_obj(trimmed, "params");
                let id_val = extract_json_value(trimmed, "id");
                let result = self.handle_signature_help(&params);
                Some(rpc_response(&id_val, &result))
            }
            Some("textDocument/formatting") => {
                let params = extract_json_obj(trimmed, "params");
                let id_val = extract_json_value(trimmed, "id");
                let result = self.handle_document_formatting(&params);
                Some(rpc_response(&id_val, &result))
            }
            Some("workspace/symbol") => {
                let params = extract_json_obj(trimmed, "params");
                let id_val = extract_json_value(trimmed, "id");
                let result = self.handle_workspace_symbol(&params);
                Some(rpc_response(&id_val, &result))
            }
            Some("axlang/evaluate") => {
                let params = extract_json_obj(trimmed, "params");
                let id_val = extract_json_value(trimmed, "id");
                let result = self.handle_evaluate(&params);
                Some(rpc_response(&id_val, &result))
            }
            Some("textDocument/references") => {
                let params = extract_json_obj(trimmed, "params");
                let id_val = extract_json_value(trimmed, "id");
                let result = self.handle_references(&params);
                Some(rpc_response(&id_val, &result))
            }
            Some("textDocument/documentHighlight") => {
                let params = extract_json_obj(trimmed, "params");
                let id_val = extract_json_value(trimmed, "id");
                let result = self.handle_document_highlight(&params);
                Some(rpc_response(&id_val, &result))
            }
            Some("textDocument/prepareRename") => {
                let params = extract_json_obj(trimmed, "params");
                let id_val = extract_json_value(trimmed, "id");
                let result = self.handle_prepare_rename(&params);
                Some(rpc_response(&id_val, &result))
            }
            Some(m) => {
                // 未知方法：返回方法未找到错误
                let err = format!(
                    r#"{{
  "jsonrpc": "2.0",
  "id": {},
  "error": {{ "code": -32601, "message": "Method not found: {m}" }}
}}"#,
                    id_value_or_null(&id)
                );
                Some(err)
            }
            None => {
                // 无法识别的消息
                None
            }
        }
    }

    // ---------------- 具体方法处理 ----------------

    /// didOpen：对文件做全量语义检查，写入缓存，下发诊断。
    fn handle_did_open(&mut self, msg: &str) {
        let params = extract_json_obj(msg, "params");
        let text_doc = extract_json_obj(&params, "textDocument");
        let uri = extract_json_string_value(&text_doc, "uri");
        let text = extract_json_string_value(&text_doc, "text");

        let path = uri_to_path(uri.as_deref());
        if let Some(text) = text {
            self.check_file(&path, &text);
        }
    }

    /// didChange：取最后一个 contentChanges 的文本作为全量文本，重新检查。
    fn handle_did_change(&mut self, msg: &str) {
        let params = extract_json_obj(msg, "params");
        let text_doc = extract_json_obj(&params, "textDocument");
        let uri = extract_json_string_value(&text_doc, "uri");
        let path = uri_to_path(uri.as_deref());

        let new_text = extract_last_change_text(&params);
        if let Some(text) = new_text {
            self.check_file(&path, &text);
        }
    }

    /// didClose：从缓存移除文件，并下发空诊断清除旧诊断。
    fn handle_did_close(&mut self, msg: &str) {
        let params = extract_json_obj(msg, "params");
        let text_doc = extract_json_obj(&params, "textDocument");
        let uri = extract_json_string_value(&text_doc, "uri");
        let path = uri_to_path(uri.as_deref());

        self.cache.remove(&path);
        self.publish_diagnostics(&path);
    }

    /// 核心：对单个文件运行 lex/parse/sema，写入缓存，下发诊断。
    fn check_file(&mut self, path: &str, source: &str) {
        let mut d = Diags::new();
        let toks = lexer::lex(source, path, &mut d);
        let mod_ = parser::parse_module(toks, path, &mut d, 0);
        let s = sema::analyze(&mod_, &mut d, path, false);
        self.cache.upsert_from_sema(path, &s, source.to_string());
        self.publish_diagnostics(path);
    }

    /// 下发 textDocument/publishDiagnostics 通知。
    fn publish_diagnostics(&self, path: &str) {
        let uri = path_to_uri(path);
        let diags = match self.cache.diagnostics(path) {
            Some(d) => d,
            None => return,
        };

        let mut items = String::new();
        for (i, d) in diags.iter().enumerate() {
            if i > 0 {
                items.push(',');
            }
            let start_line = d.line.saturating_sub(1);
            let start_col = d.col.saturating_sub(1);
            let end_line = d.eline.saturating_sub(1);
            let end_col = d.ecol.saturating_sub(1);
            let severity = match d.severity {
                Severity::Error => 1,
                Severity::Warning => 2,
            };
            items.push_str("{\"range\":{\"start\":{\"line\":");
            items.push_str(&start_line.to_string());
            items.push_str(",\"character\":");
            items.push_str(&start_col.to_string());
            items.push_str("},\"end\":{\"line\":");
            items.push_str(&end_line.to_string());
            items.push_str(",\"character\":");
            items.push_str(&end_col.to_string());
            items.push_str("}},\"message\":");
            items.push_str(&diag::json_str(&d.msg));
            items.push_str(",\"severity\":");
            items.push_str(&severity.to_string());
            items.push_str(",\"code\":");
            items.push_str(&diag::json_str(&d.code));
            items.push_str(",\"source\":\"axlang\"}");
        }

        let notification = format!(
            r#"{{
  "jsonrpc": "2.0",
  "method": "textDocument/publishDiagnostics",
  "params": {{
    "uri": {},
    "diagnostics": [{items}]
  }}
}}"#,
            diag::json_str(&uri)
        );

        let mut stdout = io::stdout().lock();
        let _ = write_message(&mut stdout, &notification);
    }

    /// textDocument/definition：按当前光标下标识符查找定义位置。
    /// 仅返回 result 内容，外层 jsonrpc/id/result 由 rpc_response 包装。
    fn handle_definition(&self, params: &str) -> String {
        let text_doc = extract_json_obj(params, "textDocument");
        let uri = extract_json_string_value(&text_doc, "uri");
        let position = extract_json_obj(params, "position");
        let line = extract_json_u32(&position, "line").unwrap_or(0);
        let character = extract_json_u32(&position, "character").unwrap_or(0);

        let path = uri_to_path(uri.as_deref());
        let fc = match self.cache.get(&path) {
            Some(fc) => fc,
            None => return "null".to_string(),
        };

        let symbol_name = match find_identifier_at(&fc.source, line, character) {
            Some(name) => name,
            None => return "null".to_string(),
        };

        let index = SymbolIndex::new(&self.cache);
        match index.find_definition(&symbol_name) {
            Some(loc) => {
                let target_uri = path_to_uri(&loc.path);
                let start_line = loc.line.saturating_sub(1);
                let start_col = loc.col.saturating_sub(1);
                let end_col = start_col + symbol_name.len() as u32;
                let mut out = String::new();
                out.push_str("{\"uri\":");
                out.push_str(&diag::json_str(&target_uri));
                out.push_str(",\"range\":{\"start\":{\"line\":");
                out.push_str(&start_line.to_string());
                out.push_str(",\"character\":");
                out.push_str(&start_col.to_string());
                out.push_str("},\"end\":{\"line\":");
                out.push_str(&start_line.to_string());
                out.push_str(",\"character\":");
                out.push_str(&end_col.to_string());
                out.push_str("}}}");
                out
            }
            None => "null".to_string(),
        }
    }

    /// textDocument/hover：返回符号的种类感知 Markdown 说明。
    /// 仅返回 result 内容，外层 jsonrpc/id/result 由 rpc_response 包装。
    fn handle_hover(&self, params: &str) -> String {
        let text_doc = extract_json_obj(params, "textDocument");
        let uri = extract_json_string_value(&text_doc, "uri");
        let position = extract_json_obj(params, "position");
        let line = extract_json_u32(&position, "line").unwrap_or(0);
        let character = extract_json_u32(&position, "character").unwrap_or(0);

        let path = uri_to_path(uri.as_deref());
        let fc = match self.cache.get(&path) {
            Some(fc) => fc,
            None => return "null".to_string(),
        };

        let symbol_name = match find_identifier_at(&fc.source, line, character) {
            Some(name) => name,
            None => return "null".to_string(),
        };

        let def = match self.cache.find_symbol(&symbol_name) {
            Some(d) => d,
            None => return "null".to_string(),
        };

        let contents = match def.kind {
            SymbolKind::Function => {
                // 尝试获取函数签名信息（参数列表）。
                let sig = self.cache.get(&path).and_then(|fc| fc.func_params.get(&symbol_name));
                let params_str = match sig {
                    Some(params) if !params.is_empty() => {
                        let mut s = String::from("(");
                        for (i, (name, ty)) in params.iter().enumerate() {
                            if i > 0 {
                                s.push_str(", ");
                            }
                            s.push_str(name);
                            s.push_str(": ");
                            s.push_str(ty);
                        }
                        s.push_str(")");
                        s
                    }
                    _ => "()".to_string(),
                };
                // 获取函数返回类型，用于显示完整签名
                let ret_ty = self.cache.get(&path).and_then(|fc| fc.func_ret_types.get(&symbol_name));
                let ret_str = match ret_ty {
                    Some(t) => format!(": {}", t),
                    None => String::new(),
                };
                format!("## `{}`\n\n函数定义，签名 `{}{}{}`，文件 `{}`, 行 {}，列 {}。", symbol_name, symbol_name, params_str, ret_str, def.path, def.line, def.col)
            }
            SymbolKind::Type => {
                format!("## `{}`\n\n类型定义，文件 `{}`, 行 {}。", symbol_name, def.path, def.line)
            }
            SymbolKind::Const => {
                // 尝试获取常量值和类型。
                let const_val = self.cache.get(&path).and_then(|fc| fc.const_values.get(&symbol_name));
                let var_ty = self.cache.get(&path).and_then(|fc| fc.var_types.get(&symbol_name));
                let detail = match (const_val, var_ty) {
                    (Some(v), Some(t)) => format!("，值 `{}`，类型 `{}`", v, t),
                    (Some(v), None) => format!("，值 `{}`", v),
                    (None, Some(t)) => format!("，类型 `{}`", t),
                    (None, None) => String::new(),
                };
                format!("## `{}`\n\n常量定义{}，文件 `{}`, 行 {}。", symbol_name, detail, def.path, def.line)
            }
            SymbolKind::GlobalVar => {
                let var_ty = self.cache.get(&path).and_then(|fc| fc.var_types.get(&symbol_name));
                let ty_str = match var_ty {
                    Some(t) => format!("，类型 `{}`", t),
                    None => String::new(),
                };
                format!("## `{}`\n\n全局变量{}，文件 `{}`, 行 {}。", symbol_name, ty_str, def.path, def.line)
            }
            SymbolKind::Parameter => {
                let var_ty = self.cache.get(&path).and_then(|fc| fc.var_types.get(&symbol_name));
                let ty_str = match var_ty {
                    Some(t) => format!("，类型 `{}`", t),
                    None => String::new(),
                };
                format!("## `{}`\n\n参数{}，文件 `{}`, 行 {}，列 {}。", symbol_name, ty_str, def.path, def.line, def.col)
            }
            SymbolKind::LocalVar => {
                let var_ty = self.cache.get(&path).and_then(|fc| fc.var_types.get(&symbol_name));
                let ty_str = match var_ty {
                    Some(t) => format!("，类型 `{}`", t),
                    None => String::new(),
                };
                format!("## `{}`\n\n局部变量{}，文件 `{}`, 行 {}，列 {}。", symbol_name, ty_str, def.path, def.line, def.col)
            }
        };

        let start_line = def.line.saturating_sub(1);
        let start_col = def.col.saturating_sub(1);
        let end_col = start_col + symbol_name.len() as u32;

        let mut out = String::new();
        out.push_str("{\"contents\":{\"kind\":\"markdown\",\"value\":");
        out.push_str(&diag::json_str(&contents));
        out.push_str("},\"range\":{\"start\":{\"line\":");
        out.push_str(&start_line.to_string());
        out.push_str(",\"character\":");
        out.push_str(&start_col.to_string());
        out.push_str("},\"end\":{\"line\":");
        out.push_str(&start_line.to_string());
        out.push_str(",\"character\":");
        out.push_str(&end_col.to_string());
        out.push_str("}}}");
        out
    }

    /// textDocument/completion：根据光标位置返回补全候选列表。
    /// 支持上下文感知：
    /// - `import` 后 → 补全标准库模块名（std.io, std.net 等）
    /// - `.`  后 → 补全该类型的字段和方法
    /// - 类型声明位置（var/const/func 参数/返回类型） → 补全类型名
    /// - 否则 → 关键字 + 符号（原有行为，按前缀过滤）
    /// 仅返回 result 内容，外层 jsonrpc/id/result 由 rpc_response 包装。
    fn handle_completion(&self, params: &str) -> String {
        let text_doc = extract_json_obj(params, "textDocument");
        let uri = extract_json_string_value(&text_doc, "uri");
        let position = extract_json_obj(params, "position");
        let line = extract_json_u32(&position, "line").unwrap_or(0);
        let character = extract_json_u32(&position, "character").unwrap_or(0);

        let path = uri_to_path(uri.as_deref());
        let fc = match self.cache.get(&path) {
            Some(fc) => fc,
            None => return self.completion_empty(),
        };

        let source_lines: Vec<&str> = fc.source.split('\n').collect();
        let line_text = match source_lines.get(line as usize) {
            Some(l) => *l,
            None => return self.completion_empty(),
        };

        // 提取光标处的完整标识符（作为过滤前缀和替换文本）。
        let (start_col, end_col, prefix) = self.identifier_at(&fc.source, line, character);

        // 检查光标前最近的非空白字符，用于上下文判断。
        let prev_char = self.prev_non_space_char(line_text, character as usize);

        // =====================================================================
        // 上下文 1：`import` 关键字后 → 补全模块名
        // =====================================================================
        if let Some(prev_word) = self.prev_word(line_text, character as usize) {
            if prev_word == "import" {
                return self.completion_modules(&prefix, start_col, end_col, line, start_col as u32, end_col as u32);
            }
        }

        // =====================================================================
        // 上下文 2：`.` 后 → 补全该类型的字段和方法（精确类型过滤）
        // =====================================================================
        if prev_char == Some('.') {
            // 提取 `.` 前面的标识符（如 `obj` 在 `obj.` 中）
            if let Some(ident_before_dot) = self.prev_identifier(line_text, character as usize) {
                return self.completion_members(
                    fc,
                    &ident_before_dot,
                    &prefix,
                    start_col,
                    end_col,
                    line,
                    start_col as u32,
                    end_col as u32,
                );
            }
            // 没有可识别的对象名，返回空
            return self.completion_empty();
        }

        // =====================================================================
        // 上下文 3：类型声明位置 → 补全类型名
        // =====================================================================
        if let Some(prev_word) = self.prev_word(line_text, character as usize) {
            // `var x: ` / `const x: ` / `func foo(x: ` 等位置不应允许 void；
            // `->` 返回类型位置允许 void。
            let allow_void = prev_word == "->";
            let is_type_pos = matches!(
                prev_word.as_str(),
                "var" | "const" | "func"
            ) || prev_word.ends_with(':')
                || prev_word == "->";
            if is_type_pos {
                return self.completion_types(
                    &prefix, start_col, end_col, line,
                    start_col as u32, end_col as u32,
                    allow_void,
                );
            }
        }

        // =====================================================================
        // 上下文 4：函数调用参数位置 → 根据期望参数类型过滤补全
        // =====================================================================
        if let Some((func_start, func_end, func_name)) = self.find_func_name_at(line_text, character) {
            // 确认函数名后紧跟 `(`，且光标位于参数列表内部（`(` 之后，`)` 之前）。
            if let Some(open_paren) = line_text[func_end..].find('(').map(|o| func_end + o) {
                if character as usize > open_paren {
                    if let Some(close_paren) = self.find_matching_close_paren(line_text, open_paren) {
                        if (character as usize) < close_paren {
                            // 排除字符串字面量内部的情况
                            if !self.is_inside_string(line_text, open_paren + 1, character as usize) {
                                return self.completion_func_args(
                                    fc,
                                    &func_name,
                                    open_paren,
                                    character as usize,
                                    start_col,
                                    end_col,
                                    &prefix,
                                    line,
                                    start_col as u32,
                                    end_col as u32,
                                );
                            }
                        }
                    }
                }
            }
        }

        // =====================================================================
        // 默认：关键字 + 符号（原有行为，按前缀过滤）
        // =====================================================================
        let mut items: Vec<(String, u32, String, String)> = Vec::new(); // (label, kind, detail, sort_text)

        // 关键字（kind=14 Keyword）。
        for kw in AXLANG_KEYWORDS {
            if kw.starts_with(&prefix) {
                items.push((kw.to_string(), 14, "关键字".to_string(), "01".to_string()));
            }
        }

        // 编译器预设内置字面量（kind=21 Constant），词法上是 IDENT，非关键字。
        for lit in AXLANG_PRESET_LITERALS {
            if lit.starts_with(&prefix) {
                items.push((lit.to_string(), 21, "编译器预设内置".to_string(), "01".to_string()));
            }
        }

        // 缓存中的符号。
        let index = SymbolIndex::new(&self.cache);
        for name in index.list_symbols() {
            if name.starts_with(&prefix) {
                let kind = self.symbol_completion_kind(&name);
                let detail = self.symbol_detail(&name).to_string();
                let sort_text = match kind {
                    3 => "03",   // 函数
                    6 => "04",   // 变量/字段
                    22 => "05",  // 类型
                    _ => "06",   // 其他
                };
                items.push((name, kind, detail, sort_text.to_string()));
            }
        }

        items.sort_by(|a, b| a.0.cmp(&b.0));
        items.dedup_by(|a, b| a.0 == b.0);

        self.completion_render(items, start_col as u32, end_col as u32, line)
    }

    /// completion：import 后的模块名补全（来自 STDLIB_MODULES）。
    fn completion_modules(
        &self,
        prefix: &str,
        start_col: usize,
        end_col: usize,
        line: u32,
        start_lsp: u32,
        end_lsp: u32,
    ) -> String {
        let mut items: Vec<(String, u32, String, String)> = Vec::new();
        for mod_name in sema::STDLIB_MODULES {
            if mod_name.starts_with(prefix) {
                items.push((mod_name.to_string(), 5, "模块".to_string(), "02".to_string())); // kind=5 Module, sortText=02
            }
        }
        items.sort_by(|a, b| a.0.cmp(&b.0));
        items.dedup_by(|a, b| a.0 == b.0);
        self.completion_render(items, start_lsp, end_lsp, line)
    }

    /// completion：`.` 后的成员补全（字段 + 方法）。
    /// 精确类型过滤：优先根据 obj_name 的实际类型（从 var_types 缓存或类型定义）查找成员，
    /// 只显示该类型拥有的字段和方法；若无法确定类型，回退到显示所有类型的成员。
    fn completion_members(
        &self,
        fc: &crate::lsp::cache::FileCache,
        obj_name: &str,
        prefix: &str,
        start_col: usize,
        end_col: usize,
        line: u32,
        start_lsp: u32,
        end_lsp: u32,
    ) -> String {
        let mut items: Vec<(String, u32, String, String)> = Vec::new();

        // 确定 obj_name 对应的类型名：
        // 1. 先检查是否是类型定义名（在 type_fields / type_methods 中）。
        // 2. 再检查是否是全局变量（从 var_types 获取其类型名）。
        let type_name = if fc.type_fields.contains_key(obj_name) || fc.type_methods.contains_key(obj_name) {
            // obj_name 本身就是类型定义名。
            Some(obj_name.to_string())
        } else if let Some(ty) = fc.var_types.get(obj_name) {
            // obj_name 是全局变量，获取其类型名。
            Some(ty.clone())
        } else {
            // 遍历所有文件缓存的 var_types，查找同名全局变量。
            let mut found = None;
            for path in self.cache.files() {
                if let Some(other_fc) = self.cache.get(path.as_str()) {
                    if let Some(ty) = other_fc.var_types.get(obj_name) {
                        found = Some(ty.clone());
                        break;
                    }
                }
            }
            found
        };

        // 根据确定的类型名，只显示该类型的字段和方法。
        if let Some(ref tn) = type_name {
            // 当前文件缓存。
            if let Some(fields) = fc.type_fields.get(tn) {
                for (field_name, field_ty) in fields {
                    if field_name.starts_with(prefix) {
                        items.push((
                            field_name.clone(),
                            6, // Variable
                            format!("字段: {}", field_ty),
                            "04".to_string(), // sortText=04 变量/字段
                        ));
                    }
                }
            }
            if let Some(methods) = fc.type_methods.get(tn) {
                for method_name in methods {
                    if method_name.starts_with(prefix) {
                        items.push((method_name.clone(), 3, "方法".to_string(), "03".to_string())); // kind=3 Function, sortText=03
                    }
                }
            }

            // 遍历所有文件缓存，查找该类型在其他文件中的定义。
            for path in self.cache.files() {
                if let Some(other_fc) = self.cache.get(path.as_str()) {
                    if std::ptr::eq(other_fc, fc) {
                        continue; // 当前文件已处理
                    }
                    if let Some(fields) = other_fc.type_fields.get(tn) {
                        for (field_name, field_ty) in fields {
                            if field_name.starts_with(prefix) {
                                items.push((
                                    field_name.clone(),
                                    6, // Variable
                                    format!("字段: {} (来自 {})", field_ty, tn),
                                    "04".to_string(), // sortText=04
                                ));
                            }
                        }
                    }
                    if let Some(methods) = other_fc.type_methods.get(tn) {
                        for method_name in methods {
                            if method_name.starts_with(prefix) {
                                items.push((method_name.clone(), 3, format!("方法 (来自 {})", tn), "03".to_string())); // kind=3 Function, sortText=03
                            }
                        }
                    }
                }
            }

            items.sort_by(|a, b| a.0.cmp(&b.0));
            items.dedup_by(|a, b| a.0 == b.0);
            return self.completion_render(items, start_lsp, end_lsp, line);
        }

        // 如果无法确定 obj_name 的类型，回退：显示所有已知类型的字段和方法（按类型名限定）。
        for path in self.cache.files() {
            if let Some(other_fc) = self.cache.get(path.as_str()) {
                for (type_name, fields) in &other_fc.type_fields {
                    for (field_name, field_ty) in fields {
                        if field_name.starts_with(prefix) {
                            items.push((
                                format!("{}.{}", type_name, field_name),
                                6,
                                format!("字段: {} (来自 {})", field_ty, type_name),
                                "04".to_string(), // sortText=04
                            ));
                        }
                    }
                }
                for (type_name, methods) in &other_fc.type_methods {
                    for method_name in methods {
                        if method_name.starts_with(prefix) {
                            items.push((
                                format!("{}.{}", type_name, method_name),
                                3,
                                format!("方法 (来自 {})", type_name),
                                "03".to_string(), // sortText=03
                            ));
                        }
                    }
                }
            }
        }

        items.sort_by(|a, b| a.0.cmp(&b.0));
        items.dedup_by(|a, b| a.0 == b.0);
        self.completion_render(items, start_lsp, end_lsp, line)
    }

    /// completion：类型声明位置的类型名补全（内建 + 用户定义）。
    /// `allow_void` 控制是否包含 `void` 类型（变量声明位置不应允许 void，函数返回类型位置应允许）。
    fn completion_types(
        &self,
        prefix: &str,
        start_col: usize,
        end_col: usize,
        line: u32,
        start_lsp: u32,
        end_lsp: u32,
        allow_void: bool,
    ) -> String {
        let mut items: Vec<(String, u32, String, String)> = Vec::new();

        // 内建标量类型。
        for ty in ["int", "float", "bool", "string", "object", "result", "error", "map", "func", "range"] {
            if ty.starts_with(prefix) {
                items.push((ty.to_string(), 22, "内建类型".to_string(), "05".to_string())); // kind=22 Struct, sortText=05
            }
        }
        // void 仅在允许时（如函数返回类型位置）出现。
        if allow_void && "void".starts_with(prefix) {
            items.push(("void".to_string(), 22, "内建类型".to_string(), "05".to_string()));
        }

        // 用户定义的类型（从缓存符号中）。
        for path in self.cache.files() {
            if let Some(fc) = self.cache.get(&path) {
                for sym in &fc.symbols {
                    if sym.kind == crate::lsp::cache::SymbolKind::Type {
                        if sym.name.starts_with(prefix) {
                            items.push((sym.name.clone(), 22, "用户类型".to_string(), "05".to_string()));
                        }
                    }
                }
            }
        }

        items.sort_by(|a, b| a.0.cmp(&b.0));
        items.dedup_by(|a, b| a.0 == b.0);
        self.completion_render(items, start_lsp, end_lsp, line)
    }

    /// completion：函数调用参数位置 → 根据期望参数类型过滤补全候选。
    /// 从 `func_params` 获取函数签名，计算活跃参数索引，只返回类型匹配的符号。
    fn completion_func_args(
        &self,
        fc: &crate::lsp::cache::FileCache,
        func_name: &str,
        open_paren: usize,
        cursor: usize,
        start_col: usize,
        end_col: usize,
        prefix: &str,
        line: u32,
        start_lsp: u32,
        end_lsp: u32,
    ) -> String {
        // 从源码中提取当前行文本。
        let line_text = fc.source.lines().nth(line as usize).unwrap_or("");

        // 获取函数参数列表。
        let params_info = fc.func_params.get(func_name);
        let param_count = params_info.map(|p| p.len()).unwrap_or(0);

        // 计算活跃参数索引（光标前出现的顶层逗号数量）。
        let active_param = self.count_active_param(line_text, open_paren + 1, cursor);

        // 确定期望参数类型。
        let expected_type = params_info.and_then(|params| {
            params.get(active_param as usize).map(|(_, ty)| ty.clone())
        });

        let mut items: Vec<(String, u32, String, String)> = Vec::new();

        // 遍历所有缓存符号，按期望类型过滤。
        let index = SymbolIndex::new(&self.cache);
        for name in index.list_symbols() {
            if !name.starts_with(prefix) {
                continue;
            }

            let sym = self.cache.find_symbol(name.as_str());
            let kind = sym.map(|s| s.kind.clone());

            // 类型匹配检查：若有期望类型，只保留类型匹配的符号。
            if let Some(ref exp_ty) = expected_type {
                let type_match = match kind {
                    Some(SymbolKind::GlobalVar) => {
                        fc.var_types.get(name.as_str()).map_or(false, |vt| vt == exp_ty)
                    }
                    Some(SymbolKind::Const) => {
                        fc.const_values.get(name.as_str()).map_or(false, |cv| {
                            self.infer_const_type(cv) == *exp_ty
                        })
                    }
                    Some(SymbolKind::Function) => {
                        fc.func_ret_types.get(name.as_str()).map_or(false, |rt| rt == exp_ty)
                    }
                    _ => false,
                };
                if !type_match {
                    continue;
                }
            }

            let kind_num = match kind {
                Some(SymbolKind::Function) => 3,
                Some(SymbolKind::Type) => 22,
                Some(SymbolKind::Const) => 21,
                Some(SymbolKind::GlobalVar) => 6,
                Some(SymbolKind::Parameter) => 6,
                Some(SymbolKind::LocalVar) => 6,
                None => 1,
            };
            let detail = self.symbol_detail(name.as_str()).to_string();
            let sort_text = match kind_num {
                3 => "03",
                6 => "04",
                22 => "05",
                _ => "06",
            };
            items.push((name, kind_num, detail, sort_text.to_string()));
        }

        items.sort_by(|a, b| a.0.cmp(&b.0));
        items.dedup_by(|a, b| a.0 == b.0);
        self.completion_render(items, start_lsp, end_lsp, line)
    }

    /// completion 渲染：将 (label, kind, detail) 列表序列化为 LSP 响应。
    fn completion_render(
        &self,
        items: Vec<(String, u32, String, String)>,
        start_lsp: u32,
        end_lsp: u32,
        line: u32,
    ) -> String {
        let mut out = String::new();
        out.push_str("{\"isIncomplete\":false,\"items\":[");
        for (i, (label, kind, detail, sort_text)) in items.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            out.push_str("{\"label\":");
            out.push_str(&diag::json_str(label));
            out.push_str(",\"kind\":");
            out.push_str(&kind.to_string());
            out.push_str(",\"detail\":");
            out.push_str(&diag::json_str(detail));
            out.push_str(",\"sortText\":");
            out.push_str(&diag::json_str(sort_text));
            out.push_str(",\"textEdit\":{\"range\":{\"start\":{\"line\":");
            out.push_str(&line.to_string());
            out.push_str(",\"character\":");
            out.push_str(&start_lsp.to_string());
            out.push_str("},\"end\":{\"line\":");
            out.push_str(&line.to_string());
            out.push_str(",\"character\":");
            out.push_str(&end_lsp.to_string());
            out.push_str("}},\"newText\":");
            out.push_str(&diag::json_str(label));
            out.push_str("}}");
        }
        out.push_str("]}");
        out
    }

    /// 判断光标位置是否在字符串字面量内部（用于排除字符串内的误触发）。
    fn is_inside_string(&self, line_text: &str, start: usize, end: usize) -> bool {
        let mut in_string = false;
        let mut escaped = false;
        for (i, c) in line_text[start..end].char_indices() {
            if escaped {
                escaped = false;
                continue;
            }
            if c == '\\' {
                escaped = true;
                continue;
            }
            if c == '"' {
                in_string = !in_string;
            }
        }
        in_string
    }

    /// 根据常量值推断其类型（用于参数位置的常量类型匹配）。
    fn infer_const_type(&self, value: &str) -> String {
        if value == "true" || value == "false" {
            "bool".to_string()
        } else if value.chars().all(|c| c.is_ascii_digit()) {
            "int".to_string()
        } else if value.parse::<f64>().is_ok() && value.contains('.') {
            "float".to_string()
        } else if value.starts_with('"') && value.ends_with('"') {
            "string".to_string()
        } else {
            "unknown".to_string()
        }
    }

    /// 返回空的补全列表。
    fn completion_empty(&self) -> String {
        "{\"isIncomplete\":false,\"items\":[]}".to_string()
    }

    /// 提取光标前最近的非空白字符。
    fn prev_non_space_char(&self, line_text: &str, char_idx: usize) -> Option<char> {
        let mut idx = char_idx;
        while idx > 0 {
            idx -= 1;
            let ch = line_text[idx..].chars().next()?;
            if !ch.is_whitespace() {
                return Some(ch);
            }
        }
        None
    }

    /// 提取光标前最近的完整单词（标识符或关键字）。
    fn prev_word(&self, line_text: &str, char_idx: usize) -> Option<String> {
        // 向左跳过空白
        let mut end = char_idx;
        while end > 0 {
            let prev_ch = line_text[..end].chars().last()?;
            if prev_ch.is_whitespace() {
                end -= prev_ch.len_utf8();
            } else {
                break;
            }
        }
        if end == 0 {
            return None;
        }
        // 向左扩展到单词起始
        let mut start = end;
        while start > 0 {
            let prev_ch = line_text[..start].chars().last()?;
            if is_ident_char(prev_ch) {
                start -= prev_ch.len_utf8();
            } else {
                break;
            }
        }
        Some(line_text[start..end].to_string())
    }

    /// 提取 `.` 前面的完整标识符（如 `obj` 在 `obj.` 中，char_idx 指向 `.` 之后的位置）。
    fn prev_identifier(&self, line_text: &str, char_idx: usize) -> Option<String> {
        // char_idx 应该是 `.` 之后的位置。先向左找到 `.`。
        let mut dot_pos = char_idx;
        while dot_pos > 0 {
            dot_pos -= 1;
            let ch = line_text[dot_pos..].chars().next()?;
            if ch == '.' {
                break;
            }
        }
        if dot_pos == 0 && line_text[0..1].chars().next() != Some('.') {
            return None;
        }
        // 在 `.` 之前向左提取标识符
        let mut end = dot_pos;
        while end > 0 {
            let prev_ch = line_text[..end].chars().last()?;
            if prev_ch.is_whitespace() {
                end -= prev_ch.len_utf8();
            } else {
                break;
            }
        }
        let mut start = end;
        while start > 0 {
            let prev_ch = line_text[..start].chars().last()?;
            if is_ident_char(prev_ch) {
                start -= prev_ch.len_utf8();
            } else {
                break;
            }
        }
        if start == end {
            None
        } else {
            Some(line_text[start..end].to_string())
        }
    }

    /// 遍历所有文件缓存，返回 (path, FileCache) 迭代器。
    fn cache_files_iter(&self) -> impl Iterator<Item = (String, &crate::lsp::cache::FileCache)> {
        self.cache
            .files()
            .into_iter()
            .filter_map(move |path| self.cache.get(&path).map(|fc| (path.clone(), fc)))
    }

    /// 在源码指定行/列处查找完整标识符范围（字节偏移，0-based）。
    /// 返回 (start_byte, end_byte, name)。若光标不在标识符上，返回 (character, character, "")。
    fn identifier_at(&self, source: &str, line: u32, character: u32) -> (usize, usize, String) {
        let lines: Vec<&str> = source.split('\n').collect();
        let line_text = match lines.get(line as usize) {
            Some(l) => l,
            None => return (character as usize, character as usize, String::new()),
        };
        if character as usize >= line_text.len() {
            return (character as usize, character as usize, String::new());
        }
        let first_ch = line_text[character as usize..].chars().next().unwrap_or('\0');
        if !is_ident_char(first_ch) {
            return (character as usize, character as usize, String::new());
        }
        // 向左扩展到标识符起始
        let mut start = character as usize;
        while start > 0 {
            let prev_ch = line_text[..start].chars().last().unwrap();
            if is_ident_char(prev_ch) {
                start -= prev_ch.len_utf8();
            } else {
                break;
            }
        }
        // 向右扩展到标识符结束
        let mut end = character as usize + first_ch.len_utf8();
        while end < line_text.len() {
            let next_ch = line_text[end..].chars().next().unwrap();
            if is_ident_char(next_ch) {
                end += next_ch.len_utf8();
            } else {
                break;
            }
        }
        (start, end, line_text[start..end].to_string())
    }

    /// 根据符号名推断补全项种类。
    fn symbol_completion_kind(&self, name: &str) -> u32 {
        // 优先在全局符号索引中查找种类
        let index = SymbolIndex::new(&self.cache);
        // 遍历所有文件查找匹配的符号
        for path in self.cache.files() {
            if let Some(fc) = self.cache.get(&path) {
                for sym in &fc.symbols {
                    if sym.name == name {
                        return match sym.kind {
                            SymbolKind::Function => 3,   // Function
                            SymbolKind::Type => 22,      // Struct
                            SymbolKind::Const => 21,     // Constant
                            SymbolKind::GlobalVar => 6,  // Variable
                            SymbolKind::Parameter => 6,  // Variable
                            SymbolKind::LocalVar => 6,   // Variable
                        };
                    }
                }
            }
        }
        1 // Text
    }

    /// 获取符号的详细描述。
    fn symbol_detail(&self, name: &str) -> &str {
        for path in self.cache.files() {
            if let Some(fc) = self.cache.get(&path) {
                for sym in &fc.symbols {
                    if sym.name == name {
                        return match sym.kind {
                            SymbolKind::Function => "函数",
                            SymbolKind::Type => "类型",
                            SymbolKind::Const => "常量",
                            SymbolKind::GlobalVar => "全局变量",
                            SymbolKind::Parameter => "参数",
                            SymbolKind::LocalVar => "局部变量",
                        };
                    }
                }
            }
        }
        "符号"
    }

    /// textDocument/rename：重命名符号，返回 WorkspaceEdit。
    /// 仅返回 result 内容，外层 jsonrpc/id/result 由 rpc_response 包装。
    fn handle_rename(&self, params: &str) -> String {
        let text_doc = extract_json_obj(params, "textDocument");
        let uri = extract_json_string_value(&text_doc, "uri");
        let position = extract_json_obj(params, "position");
        let line = extract_json_u32(&position, "line").unwrap_or(0);
        let character = extract_json_u32(&position, "character").unwrap_or(0);
        let new_name = extract_json_string_value(params, "newName");

        let new_name = match new_name {
            Some(n) => n,
            None => return "null".to_string(),
        };

        let path = uri_to_path(uri.as_deref());
        let fc = match self.cache.get(&path) {
            Some(fc) => fc,
            None => return "null".to_string(),
        };

        let symbol_name = match find_identifier_at(&fc.source, line, character) {
            Some(name) => name,
            None => return "null".to_string(),
        };

        // 确保符号有定义（可重命名）。
        if self.cache.find_symbol(&symbol_name).is_none() {
            return "null".to_string();
        }

        // 查找所有引用位置。
        let index = SymbolIndex::new(&self.cache);
        let references = index.find_references(&symbol_name);

        // 构建 WorkspaceEdit：按文件分组的 TextEdit。
        let mut changes = String::new();
        let mut file_edits: std::collections::BTreeMap<String, Vec<(u32, u32, u32, u32, &str)>> =
            std::collections::BTreeMap::new();

        for ref_loc in &references {
            let end_col = ref_loc.col + symbol_name.len() as u32 - 1;
            file_edits
                .entry(ref_loc.path.clone())
                .or_default()
                .push((
                    ref_loc.line.saturating_sub(1),
                    ref_loc.col.saturating_sub(1),
                    ref_loc.line.saturating_sub(1),
                    end_col,
                    &new_name,
                ));
        }

        let mut first = true;
        for (file_path, edits) in &file_edits {
            if !first {
                changes.push(',');
            }
            first = false;
            changes.push_str(&diag::json_str(&path_to_uri(file_path)));
            changes.push_str(":[");
            for (i, (s_line, s_col, e_line, e_col, new_text)) in edits.iter().enumerate() {
                if i > 0 {
                    changes.push(',');
                }
                changes.push_str("{\"range\":{\"start\":{\"line\":");
                changes.push_str(&s_line.to_string());
                changes.push_str(",\"character\":");
                changes.push_str(&s_col.to_string());
                changes.push_str("},\"end\":{\"line\":");
                changes.push_str(&e_line.to_string());
                changes.push_str(",\"character\":");
                changes.push_str(&e_col.to_string());
                changes.push_str("}},\"newText\":");
                changes.push_str(&diag::json_str(new_text));
                changes.push('}');
            }
            changes.push(']');
        }

        let mut out = String::new();
        out.push_str("{\"changes\":{");
        out.push_str(&changes);
        out.push_str("}}");
        out
    }

    /// textDocument/codeAction：基于诊断返回代码动作列表。
    /// 仅返回 result 内容，外层 jsonrpc/id/result 由 rpc_response 包装。
    fn handle_code_action(&self, params: &str) -> String {
        let text_doc = extract_json_obj(params, "textDocument");
        let uri = extract_json_string_value(&text_doc, "uri");
        let path = uri_to_path(extract_json_string_value(&text_doc, "uri").as_deref());
        let diags = match self.cache.diagnostics(&path) {
            Some(d) => d,
            None => return "[]".to_string(),
        };

        let mut actions: Vec<(String, String)> = Vec::new(); // (title, kind)

        for d in diags.iter() {
            match d.code.as_str() {
                // "找不到模块 `std.io`" -> 提供 "导入模块" 动作。
                "E3027" => {
                    if let Some(mod_name) = extract_module_name(&d.msg) {
                        actions.push((format!("导入模块 `{}`", mod_name), "quickfix".to_string()));
                    }
                }
                // 变量未释放 -> 建议添加 free()。
                "E7013" => {
                    actions.push(("添加 `free()` 释放资源".to_string(), "quickfix".to_string()));
                }
                // 变量被借用不能释放 -> 建议先结束借用。
                "E7014" => {
                    actions.push(("先结束对变量的借用再释放".to_string(), "quickfix".to_string()));
                }
                // 使用已移动的变量 -> 无自动修复，仅提示。
                "E7001" => {
                    actions.push(("变量已被移动，不可再次使用".to_string(), "quickfix".to_string()));
                }
                // 重复借用 -> 无自动修复。
                "E7002" => {
                    actions.push(("变量已有活跃借用，不可再次借用".to_string(), "quickfix".to_string()));
                }
                _ => {}
            }
        }

        let mut out = String::new();
        out.push('[');
        for (i, (title, kind)) in actions.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            out.push_str("{\"title\":");
            out.push_str(&diag::json_str(title));
            out.push_str(",\"kind\":");
            out.push_str(&diag::json_str(kind));
            out.push_str(",\"diagnostics\":[]");
            out.push('}');
        }
        out.push(']');
        out
    }

    /// textDocument/documentSymbol：返回当前文件的所有符号，供 IDE 显示大纲。
    /// 仅返回 result 内容，外层 jsonrpc/id/result 由 rpc_response 包装。
    fn handle_document_symbol(&self, params: &str) -> String {
        let text_doc = extract_json_obj(params, "textDocument");
        let uri = extract_json_string_value(&text_doc, "uri");
        let path = uri_to_path(uri.as_deref());

        let fc = match self.cache.get(&path) {
            Some(fc) => fc,
            None => return "[]".to_string(),
        };

        let mut out = String::new();
        out.push('[');
        let mut first = true;
        for sym in &fc.symbols {
            if !first {
                out.push(',');
            }
            first = false;

            let lsp_kind = match sym.kind {
                crate::lsp::cache::SymbolKind::Function => 12,   // Function
                crate::lsp::cache::SymbolKind::Type => 23,       // Struct
                crate::lsp::cache::SymbolKind::Const => 14,      // Constant
                crate::lsp::cache::SymbolKind::GlobalVar => 13,  // Variable
                crate::lsp::cache::SymbolKind::Parameter => 13,  // Variable
                crate::lsp::cache::SymbolKind::LocalVar => 13,   // Variable
            };

            let start_line = sym.line.saturating_sub(1);
            let start_col = sym.col.saturating_sub(1);
            let name_len = sym.name.len() as u32;
            let end_col = start_col + name_len;

            out.push_str("{\"name\":");
            out.push_str(&diag::json_str(&sym.name));
            out.push_str(",\"kind\":");
            out.push_str(&lsp_kind.to_string());
            out.push_str(",\"range\":{\"start\":{\"line\":");
            out.push_str(&start_line.to_string());
            out.push_str(",\"character\":");
            out.push_str(&start_col.to_string());
            out.push_str("},\"end\":{\"line\":");
            out.push_str(&start_line.to_string());
            out.push_str(",\"character\":");
            out.push_str(&end_col.to_string());
            out.push_str("}},\"selectionRange\":{\"start\":{\"line\":");
            out.push_str(&start_line.to_string());
            out.push_str(",\"character\":");
            out.push_str(&start_col.to_string());
            out.push_str("},\"end\":{\"line\":");
            out.push_str(&start_line.to_string());
            out.push_str(",\"character\":");
            out.push_str(&end_col.to_string());
            out.push_str("}}}");
        }
        out.push(']');
        out
    }

    /// textDocument/signatureHelp：返回光标处函数调用的签名信息（参数列表、活跃参数）。
    /// 仅返回 result 内容，外层 jsonrpc/id/result 由 rpc_response 包装。
    fn handle_signature_help(&self, params: &str) -> String {
        let text_doc = extract_json_obj(params, "textDocument");
        let uri = extract_json_string_value(&text_doc, "uri");
        let position = extract_json_obj(params, "position");
        let line = extract_json_u32(&position, "line").unwrap_or(0);
        let character = extract_json_u32(&position, "character").unwrap_or(0);

        let path = uri_to_path(uri.as_deref());
        let fc = match self.cache.get(&path) {
            Some(fc) => fc,
            None => return self.signature_help_empty(),
        };

        let source_lines: Vec<&str> = fc.source.split('\n').collect();
        let line_text = match source_lines.get(line as usize) {
            Some(l) => *l,
            None => return self.signature_help_empty(),
        };

        // 向左扫描，找到最近的标识符（作为候选函数名），并确认其后紧跟 `(`。
        let (func_start, func_end, func_name) = match self.find_func_name_at(line_text, character) {
            Some(t) => t,
            None => return self.signature_help_empty(),
        };

        // 确认光标位于 `func_name(` 之后，且在匹配的 `)` 之前（即在参数列表内）。
        let open_paren = match line_text[func_end..].find('(') {
            Some(o) => func_end + o,
            None => return self.signature_help_empty(),
        };
        if character as usize <= open_paren {
            return self.signature_help_empty();
        }
        let close_paren = match self.find_matching_close_paren(line_text, open_paren) {
            Some(c) => c,
            None => return self.signature_help_empty(),
        };
        if character as usize > close_paren {
            return self.signature_help_empty();
        }

        // 从缓存查找函数签名。
        let sig = match self.cache.find_symbol(&func_name) {
            Some(d) if d.kind == crate::lsp::cache::SymbolKind::Function => d,
            _ => return self.signature_help_empty(),
        };

        // 获取函数的真实参数信息（名称 + 类型字符串）。
        let params_info = self.cache.get(&path).and_then(|fc| fc.func_params.get(&func_name));
        let param_count = params_info.map(|p| p.len() as u64).unwrap_or(0);

        // 计算活跃参数索引：统计光标前已出现的参数分隔符 `,` 数量（不在嵌套括号内）。
        let active_param = self.count_active_param(line_text, open_paren + 1, character as usize);

        let mut out = String::new();
        out.push_str("{\"signatures\":[");
        out.push_str("{\"label\":\"");
        out.push_str(&diag::json_str(&func_name));
        out.push_str("(\"");
        // 使用真实参数名和类型生成签名标签。
        if let Some(params) = params_info {
            for (i, (name, ty)) in params.iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                out.push_str(name);
                out.push_str(": ");
                out.push_str(ty);
            }
        } else {
            // 退化为按参数位置占位。
            for i in 0..param_count {
                if i > 0 {
                    out.push_str(", ");
                }
                out.push_str("arg");
                out.push_str(&(i + 1).to_string());
            }
        }
        out.push_str(")\",");
        out.push_str("\"documentation\":\"函数 `");
        out.push_str(&func_name);
        out.push_str("` 的签名帮助\",");
        out.push_str("\"parameters\":[");
        if let Some(params) = params_info {
            for (i, (name, ty)) in params.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                out.push_str("{\"label\":\"");
                out.push_str(&diag::json_str(name));
                out.push_str("\",\"documentation\":\"");
                out.push_str(ty);
                out.push_str("\"}");
            }
        } else {
            for i in 0..param_count {
                if i > 0 {
                    out.push(',');
                }
                out.push_str("{\"label\":\"arg");
                out.push_str(&(i + 1).to_string());
                out.push_str("\",\"documentation\":\"参数 ");
                out.push_str(&(i + 1).to_string());
                out.push_str("\"}");
            }
        }
        out.push_str("],\"activeParameter\":");
        out.push_str(&active_param.to_string());
        out.push_str("}");
        out.push_str("],\"activeSignature\":0}");
        out
    }

    /// 空的 signatureHelp 结果。
    fn signature_help_empty(&self) -> String {
        "{\"signatures\":[],\"activeSignature\":null}".to_string()
    }

    /// 在行文本中查找光标附近的函数名：向左扫描到标识符，要求其后紧跟 `(`。
    /// 返回 (func_name_start_byte, func_name_end_byte, func_name)。
    fn find_func_name_at(&self, line_text: &str, character: u32) -> Option<(usize, usize, String)> {
        let ch = character as usize;
        if ch >= line_text.len() {
            return None;
        }
        // 光标应位于标识符之后、`(` 之前或之间。
        // 向左找到最近的标识符结束边界。
        let mut end = ch;
        while end > 0 {
            let prev = &line_text[..end];
            let prev_ch = prev.chars().last()?;
            if is_ident_char(prev_ch) {
                end -= prev_ch.len_utf8();
            } else {
                break;
            }
        }
        if end == ch {
            // 光标恰好在非标识符字符上，尝试向左一个标识符
            return None;
        }
        let mut start = end;
        while start > 0 {
            let prev = &line_text[..start];
            let prev_ch = prev.chars().last()?;
            if is_ident_char(prev_ch) {
                start -= prev_ch.len_utf8();
            } else {
                break;
            }
        }
        let name = line_text[start..end].to_string();
        Some((start, end, name))
    }

    /// 查找与 open_paren 位置匹配的右括号 `)`（处理嵌套括号和字符串）。
    fn find_matching_close_paren(&self, line_text: &str, open_paren: usize) -> Option<usize> {
        let mut depth = 0u32;
        let mut in_string = false;
        let mut escaped = false;
        for (i, c) in line_text[open_paren..].char_indices() {
            if escaped {
                escaped = false;
                continue;
            }
            if c == '\\' {
                escaped = true;
                continue;
            }
            if in_string {
                if c == '"' {
                    in_string = false;
                }
                continue;
            }
            match c {
                '"' => in_string = true,
                '(' => depth += 1,
                ')' => {
                    depth -= 1;
                    if depth == 0 {
                        return Some(open_paren + i);
                    }
                }
                _ => {}
            }
        }
        None
    }

    /// 统计光标前已出现的参数分隔符数量（不在嵌套括号/字符串内），作为活跃参数索引。
    fn count_active_param(&self, line_text: &str, start: usize, cursor: usize) -> u64 {
        let mut depth = 0u32;
        let mut in_string = false;
        let mut escaped = false;
        let mut comma_count = 0u64;
        for c in line_text[start..cursor].chars() {
            if escaped {
                escaped = false;
                continue;
            }
            if c == '\\' {
                escaped = true;
                continue;
            }
            if in_string {
                if c == '"' {
                    in_string = false;
                }
                continue;
            }
            match c {
                '"' => in_string = true,
                '(' | '[' | '{' => depth += 1,
                ')' | ']' | '}' => {
                    if depth > 0 {
                        depth -= 1;
                    }
                }
                ',' if depth == 0 => comma_count += 1,
                _ => {}
            }
        }
        comma_count
    }

    /// textDocument/workspace/symbol：返回全工作区符号列表，供 IDE 跨文件符号跳转。
    /// 查询参数中的 `query` 可用于模糊过滤（当前实现返回全部符号，前端可自行过滤）。
    fn handle_workspace_symbol(&self, params: &str) -> String {
        let _query = extract_json_string_value(params, "query");

        let mut out = String::new();
        out.push('[');
        let mut first = true;
        // 遍历所有文件缓存，收集符号（已去重，按名称排序）。
        let mut all: Vec<(String, u32, String, String)> = Vec::new(); // (name, kind, path, container)
        for path in self.cache.files() {
            if let Some(fc) = self.cache.get(&path) {
                for sym in &fc.symbols {
                    let lsp_kind = match sym.kind {
                        crate::lsp::cache::SymbolKind::Function => 12,
                        crate::lsp::cache::SymbolKind::Type => 23,
                        crate::lsp::cache::SymbolKind::Const => 14,
                        crate::lsp::cache::SymbolKind::GlobalVar => 13,
                        crate::lsp::cache::SymbolKind::Parameter => 13,
                        crate::lsp::cache::SymbolKind::LocalVar => 13,
                    };
                    all.push((sym.name.clone(), lsp_kind, path.clone(), String::new()));
                }
            }
        }
        all.sort_by(|a, b| a.0.cmp(&b.0));
        all.dedup_by(|a, b| a.0 == b.0);

        for (name, kind, path, _container) in all {
            if !first {
                out.push(',');
            }
            first = false;
            // 查找该符号在缓存中的定义位置，填充真实的 range。
            let (start_line, start_col, end_line, end_col) = self.cache.files()
                .iter()
                .filter_map(|p| self.cache.get(p))
                .flat_map(|fc| fc.symbols.iter())
                .find(|sym| sym.name == name)
                .map(|sym| {
                    let s_line = sym.line.saturating_sub(1);
                    let s_col = sym.col.saturating_sub(1);
                    let e_line = s_line;
                    let e_col = s_col + sym.name.len() as u32;
                    (s_line, s_col, e_line, e_col)
                })
                .unwrap_or((0, 0, 0, 0));
            let uri = path_to_uri(&path);
            out.push_str("{\"name\":");
            out.push_str(&diag::json_str(&name));
            out.push_str(",\"kind\":");
            out.push_str(&kind.to_string());
            out.push_str(",\"location\":{\"uri\":");
            out.push_str(&diag::json_str(&uri));
            out.push_str(",\"range\":{\"start\":{\"line\":");
            out.push_str(&start_line.to_string());
            out.push_str(",\"character\":");
            out.push_str(&start_col.to_string());
            out.push_str("},\"end\":{\"line\":");
            out.push_str(&end_line.to_string());
            out.push_str(",\"character\":");
            out.push_str(&end_col.to_string());
            out.push_str("}}}");
        }
        out.push(']');
        out
    }

    /// textDocument/references：返回符号在所有缓存文件中的引用位置。
    /// 仅返回 result 内容，外层 jsonrpc/id/result 由 rpc_response 包装。
    fn handle_references(&self, params: &str) -> String {
        let text_doc = extract_json_obj(params, "textDocument");
        let uri = extract_json_string_value(&text_doc, "uri");
        let position = extract_json_obj(params, "position");
        let line = extract_json_u32(&position, "line").unwrap_or(0);
        let character = extract_json_u32(&position, "character").unwrap_or(0);

        let path = uri_to_path(uri.as_deref());
        let fc = match self.cache.get(&path) {
            Some(fc) => fc,
            None => return "[]".to_string(),
        };

        let symbol_name = match find_identifier_at(&fc.source, line, character) {
            Some(name) => name,
            None => return "[]".to_string(),
        };

        // 确保符号有定义。
        if self.cache.find_symbol(&symbol_name).is_none() {
            return "[]".to_string();
        }

        let index = SymbolIndex::new(&self.cache);
        let refs = index.find_references(&symbol_name);

        let mut out = String::new();
        out.push('[');
        for (i, ref_loc) in refs.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            let target_uri = path_to_uri(&ref_loc.path);
            let start_line = ref_loc.line.saturating_sub(1);
            let start_col = ref_loc.col.saturating_sub(1);
            let end_col = start_col + symbol_name.len() as u32;
            out.push_str("{\"uri\":");
            out.push_str(&diag::json_str(&target_uri));
            out.push_str(",\"range\":{\"start\":{\"line\":");
            out.push_str(&start_line.to_string());
            out.push_str(",\"character\":");
            out.push_str(&start_col.to_string());
            out.push_str("},\"end\":{\"line\":");
            out.push_str(&start_line.to_string());
            out.push_str(",\"character\":");
            out.push_str(&end_col.to_string());
            out.push_str("}}}");
        }
        out.push(']');
        out
    }

    /// textDocument/documentHighlight：返回光标处符号在当前文件中的所有高亮范围。
    /// 仅返回 result 内容，外层 jsonrpc/id/result 由 rpc_response 包装。
    fn handle_document_highlight(&self, params: &str) -> String {
        let text_doc = extract_json_obj(params, "textDocument");
        let uri = extract_json_string_value(&text_doc, "uri");
        let position = extract_json_obj(params, "position");
        let line = extract_json_u32(&position, "line").unwrap_or(0);
        let character = extract_json_u32(&position, "character").unwrap_or(0);

        let path = uri_to_path(uri.as_deref());
        let fc = match self.cache.get(&path) {
            Some(fc) => fc,
            None => return "null".to_string(),
        };

        let symbol_name = match find_identifier_at(&fc.source, line, character) {
            Some(name) => name,
            None => return "null".to_string(),
        };

        // 确保符号有定义。
        if self.cache.find_symbol(&symbol_name).is_none() {
            return "null".to_string();
        }

        // 查找当前文件中该符号的所有出现位置。
        let index = SymbolIndex::new(&self.cache);
        let refs = index.find_references(&symbol_name);

        let mut out = String::new();
        out.push('[');
        let mut first = true;
        for ref_loc in refs.iter() {
            if ref_loc.path != path {
                continue; // 仅当前文件
            }
            if !first {
                out.push(',');
            }
            first = false;
            let start_line = ref_loc.line.saturating_sub(1);
            let start_col = ref_loc.col.saturating_sub(1);
            let end_col = start_col + symbol_name.len() as u32;
            // kind: 1=Text, 2=Read, 3=Write；此处简单文本匹配，统一用 Text。
            out.push_str("{\"range\":{\"start\":{\"line\":");
            out.push_str(&start_line.to_string());
            out.push_str(",\"character\":");
            out.push_str(&start_col.to_string());
            out.push_str("},\"end\":{\"line\":");
            out.push_str(&start_line.to_string());
            out.push_str(",\"character\":");
            out.push_str(&end_col.to_string());
            out.push_str("}},\"kind\":1}");
        }
        out.push(']');
        out
    }

    /// textDocument/prepareRename：为重命名操作做准备，返回重命名范围和占位符。
    /// 仅返回 result 内容，外层 jsonrpc/id/result 由 rpc_response 包装。
    fn handle_prepare_rename(&self, params: &str) -> String {
        let text_doc = extract_json_obj(params, "textDocument");
        let uri = extract_json_string_value(&text_doc, "uri");
        let position = extract_json_obj(params, "position");
        let line = extract_json_u32(&position, "line").unwrap_or(0);
        let character = extract_json_u32(&position, "character").unwrap_or(0);

        let path = uri_to_path(uri.as_deref());
        let fc = match self.cache.get(&path) {
            Some(fc) => fc,
            None => return "null".to_string(),
        };

        let symbol_name = match find_identifier_at(&fc.source, line, character) {
            Some(name) => name,
            None => return "null".to_string(),
        };

        // 确保符号有定义（可重命名）。
        if self.cache.find_symbol(&symbol_name).is_none() {
            return "null".to_string();
        }

        // 查找符号定义位置，作为重命名范围。
        let index = SymbolIndex::new(&self.cache);
        match index.find_definition(&symbol_name) {
            Some(loc) => {
                let start_line = loc.line.saturating_sub(1);
                let start_col = loc.col.saturating_sub(1);
                let end_col = start_col + symbol_name.len() as u32;
                let mut out = String::new();
                out.push_str("{\"range\":{\"start\":{\"line\":");
                out.push_str(&start_line.to_string());
                out.push_str(",\"character\":");
                out.push_str(&start_col.to_string());
                out.push_str("},\"end\":{\"line\":");
                out.push_str(&start_line.to_string());
                out.push_str(",\"character\":");
                out.push_str(&end_col.to_string());
                out.push_str("}},\"placeholder\":");
                out.push_str(&diag::json_str(&symbol_name));
                out.push('}');
                out
            }
            None => "null".to_string(),
        }
    }

    /// axlang/evaluate：表达式求值（自定义请求）。
    /// 根据当前文件的语义缓存，尝试求值表达式并返回结果和类型。
    /// 支持：常量字面量（数字/字符串/布尔/null）、已定义的常量、变量、函数名。
    /// 仅返回 result 内容，外层 jsonrpc/id/result 由 rpc_response 包装。
    fn handle_evaluate(&self, params: &str) -> String {
        let expression = extract_json_string_value(params, "expression").unwrap_or_default();
        let text_doc = extract_json_obj(params, "textDocument");
        let uri = extract_json_string_value(&text_doc, "uri");
        let path = uri_to_path(uri.as_deref());

        let fc = match self.cache.get(&path) {
            Some(fc) => fc,
            None => return self.evaluate_result(&expression, "unknown", None),
        };

        let expr = expression.trim();

        // 1. 尝试解析为常量字面量
        if let Some((value, type_)) = self.eval_literal(expr) {
            return self.evaluate_result(&value, &type_, None);
        }

        // 2. 尝试在缓存中查找标识符（常量/变量/函数/类型）
        if Self::is_ident_start(expr.chars().next().unwrap_or('\0')) {
            // 常量值
            if let Some(const_val) = fc.const_values.get(expr) {
                return self.evaluate_result(const_val, "const", None);
            }
            // 符号定义（变量/函数/类型等）
            if let Some(def) = self.cache.find_symbol(expr) {
                let type_str = match def.kind {
                    SymbolKind::Function => "func".to_string(),
                    SymbolKind::Type => "type".to_string(),
                    SymbolKind::Const => "const".to_string(),
                    SymbolKind::GlobalVar => "global var".to_string(),
                    SymbolKind::Parameter => "param".to_string(),
                    SymbolKind::LocalVar => "local var".to_string(),
                };
                return self.evaluate_result(expr, &type_str, None);
            }
        }

        // 3. 无法求值，返回表达式本身
        self.evaluate_result(expr, "unknown", None)
    }

    /// 尝试将表达式解析为常量字面量，返回 (值字符串, 类型字符串)。
    fn eval_literal(&self, expr: &str) -> Option<(String, String)> {
        // 布尔
        if expr == "true" {
            return Some(("true".to_string(), "bool".to_string()));
        }
        if expr == "false" {
            return Some(("false".to_string(), "bool".to_string()));
        }
        if expr == "null" {
            return Some(("null".to_string(), "null".to_string()));
        }
        // 整数
        if expr.chars().all(|c| c.is_ascii_digit()) || (expr.starts_with('-') && expr[1..].chars().all(|c| c.is_ascii_digit())) {
            return Some((expr.to_string(), "int".to_string()));
        }
        // 浮点数
        if expr.parse::<f64>().is_ok() && expr.contains('.') {
            return Some((expr.to_string(), "float".to_string()));
        }
        // 字符串（双引号包裹）
        if expr.starts_with('"') && expr.ends_with('"') && expr.len() >= 2 {
            return Some((expr.to_string(), "string".to_string()));
        }
        None
    }

    /// 构造 evaluate 结果 JSON。
    fn evaluate_result(&self, result: &str, type_: &str, variables_reference: Option<u64>) -> String {
        let mut out = String::new();
        out.push_str("{\"result\":");
        out.push_str(&diag::json_str(result));
        out.push_str(",\"type\":");
        out.push_str(&diag::json_str(type_));
        if let Some(vref) = variables_reference {
            out.push_str(",\"variablesReference\":");
            out.push_str(&vref.to_string());
        }
        out.push('}');
        out
    }

    /// 判断字符是否可作为标识符起始。
    fn is_ident_start(ch: char) -> bool {
        ch.is_alphabetic() || ch == '_'
    }

    /// textDocument/formatting：格式化整个文档，返回 TextEdit 列表（全文替换）。
    /// 调用 axfmt 的 `format_source` 生成格式化后的文本，与原文本对比生成单个全文 TextEdit。
    /// 仅返回 result 内容，外层 jsonrpc/id/result 由 rpc_response 包装。
    fn handle_document_formatting(&self, params: &str) -> String {
        let text_doc = extract_json_obj(params, "textDocument");
        let uri = extract_json_string_value(&text_doc, "uri");
        let path = uri_to_path(uri.as_deref());

        let fc = match self.cache.get(&path) {
            Some(fc) => fc,
            None => return "[]".to_string(),
        };

        let mut d = crate::diag::Diags::new();
        let formatted = crate::frontend::fmt::format_source(&fc.source, &path, &mut d);

        // 如果格式化后与原文本相同，返回空数组（无需编辑）。
        if formatted == fc.source {
            return "[]".to_string();
        }

        // 生成单个全文 TextEdit：[0,0] 到 [行数-1, 末尾列]
        let line_count = fc.source.lines().count() as u64;
        let last_line = fc.source.lines().last().unwrap_or("");
        let end_character = last_line.len() as u64;

        let mut out = String::new();
        out.push_str("[{\"range\":{\"start\":{\"line\":0,\"character\":0},\"end\":{\"line\":");
        out.push_str(&(line_count.saturating_sub(1)).to_string());
        out.push_str(",\"character\":");
        out.push_str(&end_character.to_string());
        out.push_str("}},\"newText\":");
        out.push_str(&diag::json_str(&formatted));
        out.push('}');
        out.push(']');
        out
    }
}

/// 从诊断消息中提取模块名（如 "找不到模块 `std.io`" -> "std.io"）。
fn extract_module_name(msg: &str) -> Option<String> {
    let backtick = msg.find('`')?;
    let after = &msg[backtick + 1..];
    let end = after.find('`')?;
    Some(after[..end].to_string())
}

// ---------------- 辅助 ----------------

/// axlang 关键字列表（用于补全候选）。
const AXLANG_KEYWORDS: &[&str] = &[
    "var", "const", "class", "struct", "union", "interface", "extend",
    "if", "else", "for", "while", "in", "match", "switch", "case", "default", "return",
    "try", "catch", "finally", "throw", "defer", "import", "private",
    "error", "func", "map", "Self", "range", "Rounding", "Arena", "ArenaRef", "Socket",
    "int", "float", "bool", "string",
];

/// 编译器预设内置字面量：词法上是 IDENT，不占关键字位；补全中按常量（kind=21）给出。
const AXLANG_PRESET_LITERALS: &[&str] = &["true", "false", "null"];

/// 在源码指定（0-based）行/列处查找光标下的标识符全名。
fn find_identifier_at(source: &str, line: u32, character: u32) -> Option<String> {
    let lines: Vec<&str> = source.split('\n').collect();
    let line_text = lines.get(line as usize)?;
    if character as usize >= line_text.len() {
        return None;
    }

    // 定位到 character 处的字符起始字节索引
    let mut byte_idx = 0;
    let mut target_ch = '\0';
    let mut found = false;
    for (i, (bi, ch)) in line_text.char_indices().enumerate() {
        if i == character as usize {
            byte_idx = bi;
            target_ch = ch;
            found = true;
            break;
        }
    }
    if !found || !is_ident_char(target_ch) {
        return None;
    }

    // 向左扩展到标识符起始
    let mut start = byte_idx;
    while start > 0 {
        let prev = &line_text[..start];
        let prev_ch = prev.chars().last()?;
        if is_ident_char(prev_ch) {
            start -= prev_ch.len_utf8();
        } else {
            break;
        }
    }

    // 向右扩展到标识符结束
    let mut end = byte_idx + target_ch.len_utf8();
    while end < line_text.len() {
        let next_ch = line_text[end..].chars().next()?;
        if is_ident_char(next_ch) {
            end += next_ch.len_utf8();
        } else {
            break;
        }
    }

    Some(line_text[start..end].to_string())
}

fn is_ident_char(ch: char) -> bool {
    ch.is_alphanumeric() || ch == '_'
}

/// 从 JSON 对象中提取指定键的字符串值（支持转义，不依赖 serde_json）。
fn extract_json_string_value(json: &str, key: &str) -> Option<String> {
    let pattern = format!("\"{key}\"");
    let pos = json.find(&pattern)?;
    let after = &json[pos + pattern.len()..];
    let after = after.trim_start();
    if !after.starts_with(':') {
        return None;
    }
    let after = after[1..].trim_start();
    if !after.starts_with('"') {
        return None;
    }
    let s = &after[1..];
    // 扫描到第一个非转义的双引号
    let mut end = 0;
    let mut escaped = false;
    for (i, c) in s.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if c == '\\' {
            escaped = true;
            continue;
        }
        if c == '"' {
            end = i;
            break;
        }
    }
    let raw = &s[..end];
    // 反转义
    let mut result = String::with_capacity(raw.len());
    let mut chars = raw.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.next() {
                Some('"') => result.push('"'),
                Some('\\') => result.push('\\'),
                Some('/') => result.push('/'),
                Some('n') => result.push('\n'),
                Some('r') => result.push('\r'),
                Some('t') => result.push('\t'),
                Some('b') => result.push('\u{0008}'),
                Some('f') => result.push('\u{000c}'),
                Some('u') => {
                    let mut hex = String::new();
                    for _ in 0..4 {
                        if let Some(h) = chars.next() {
                            hex.push(h);
                        }
                    }
                    if let Ok(code) = u32::from_str_radix(&hex, 16) {
                        if let Some(ch) = char::from_u32(code) {
                            result.push(ch);
                        }
                    }
                }
                Some(other) => result.push(other),
                None => result.push('\\'),
            }
        } else {
            result.push(c);
        }
    }
    Some(result)
}

/// 保留原 `extract_json_str` 语义（用于 method 等不含转义的短值）。
fn extract_json_str(json: &str, key: &str) -> Option<String> {
    extract_json_string_value(json, key)
}

/// 从 JSON 对象中提取指定键的 u32 值。
fn extract_json_u32(json: &str, key: &str) -> Option<u32> {
    let pattern = format!("\"{key}\"");
    let pos = json.find(&pattern)?;
    let after = &json[pos + pattern.len()..];
    let after = after.trim_start();
    if !after.starts_with(':') {
        return None;
    }
    let after = after[1..].trim_start();
    let end = after
        .find(|c: char| c == ',' || c == '}' || c == ']' || c.is_whitespace())
        .unwrap_or(after.len());
    after[..end].trim().parse::<u32>().ok()
}

/// 从 contentChanges 中提取最后一个 change 的文本（作为全量文本）。
fn extract_last_change_text(params: &str) -> Option<String> {
    let changes = extract_json_arr(params, "contentChanges")?;
    let mut last: Option<String> = None;
    let mut pos = 0;
    while let Some(found) = changes[pos..].find("\"text\"") {
        let abs = pos + found;
        let after = &changes[abs + 6..];
        let after = after.trim_start();
        if after.starts_with(':') {
            let after = after[1..].trim_start();
            if after.starts_with('"') {
                let s = &after[1..];
                let mut end = 0;
                let mut escaped = false;
                for (i, c) in s.char_indices() {
                    if escaped {
                        escaped = false;
                        continue;
                    }
                    if c == '\\' {
                        escaped = true;
                        continue;
                    }
                    if c == '"' {
                        end = i;
                        break;
                    }
                }
                let raw = &s[..end];
                let mut result = String::with_capacity(raw.len());
                let mut chars = raw.chars().peekable();
                while let Some(c) = chars.next() {
                    if c == '\\' {
                        match chars.next() {
                            Some('"') => result.push('"'),
                            Some('\\') => result.push('\\'),
                            Some('/') => result.push('/'),
                            Some('n') => result.push('\n'),
                            Some('r') => result.push('\r'),
                            Some('t') => result.push('\t'),
                            Some(other) => result.push(other),
                            None => result.push('\\'),
                        }
                    } else {
                        result.push(c);
                    }
                }
                last = Some(result);
            }
        }
        pos = abs + 1;
    }
    last
}

/// 将本地路径转为 file:// URI（Windows: C:/... -> file:///C:/...）。
fn path_to_uri(path: &str) -> String {
    let p = path.replace('\\', "/");
    if p.len() >= 2 && p.as_bytes().get(1) == Some(&b':') {
        format!("file:///{}", p)
    } else {
        format!("file://{}", p)
    }
}

/// 将 file:// URI 转为本地路径（Windows: file:///C:/... -> C:/...）。
fn uri_to_path(uri: Option<&str>) -> String {
    let uri = match uri {
        Some(u) => u,
        None => return String::new(),
    };
    if uri.starts_with("file://") {
        let p = &uri[7..];
        // Windows: file:///C:/Users/... -> C:/Users/...
        if p.starts_with('/') && p.len() > 2 && p.as_bytes()[2] == b':' {
            return p[1..].to_string();
        }
        return p.to_string();
    }
    uri.to_string()
}

/// id 值或 null（用于响应构造）。
fn id_value_or_null(id: &Option<&str>) -> String {
    match id {
        Some(v) if !v.is_empty() => v.to_string(),
        _ => "null".to_string(),
    }
}

/// 构造 JSON-RPC 响应。
fn rpc_response(id: &Option<&str>, result: &str) -> String {
    format!(
        r#"{{
  "jsonrpc": "2.0",
  "id": {},
  "result": {}
}}"#,
        id_value_or_null(id),
        result
    )
}

/// initialize 响应结果。
fn initialize_result() -> String {
    r#"{
  "capabilities": {
    "textDocumentSync": {
      "openClose": true,
      "change": 2
    },
    "definitionProvider": true,
    "hoverProvider": true,
    "completionProvider": {
      "triggerCharacters": [".", ":", " "]
    },
    "renameProvider": true,
    "codeActionProvider": true,
    "documentSymbolProvider": true,
    "signatureHelpProvider": {
      "triggerCharacters": ["(", ",", "<"],
      "retriggerCharacters": [")"]
    },
    "workspaceSymbolProvider": true,
    "referencesProvider": true,
    "documentFormattingProvider": true
  },
  "serverInfo": {
    "name": "axlang-lsp",
    "version": "0.0.32"
  }
}"#
    .to_string()
}

/// 读取一条 Content-Length 分帧的 JSON-RPC 消息。
fn read_message<R: BufRead>(reader: &mut R) -> io::Result<Option<String>> {
    let mut content_len: Option<usize> = None;

    // 读取头部，直到空行
    loop {
        let mut line = String::new();
        let n = reader.read_line(&mut line)?;
        if n == 0 {
            return Ok(None); // EOF
        }
        let line = line.trim_end_matches(&['\r', '\n'][..]);
        if line.is_empty() {
            break;
        }
        if let Some(len) = line.strip_prefix("Content-Length:") {
            content_len = Some(len.trim().parse::<usize>().unwrap_or(0));
        }
    }

    let len = match content_len {
        Some(l) => l,
        None => return Ok(None),
    };

    let mut body = vec![0u8; len];
    reader.read_exact(&mut body)?;
    Ok(Some(String::from_utf8_lossy(&body).to_string()))
}

/// 写入一条 Content-Length 分帧的 JSON-RPC 消息。
fn write_message<W: Write>(writer: &mut W, msg: &str) -> io::Result<()> {
    let bytes = msg.as_bytes();
    writeln!(writer, "Content-Length: {}", bytes.len())?;
    writeln!(writer)?; // 空行分隔头与体
    writer.write_all(bytes)?;
    writer.flush()?;
    Ok(())
}

/// 从 JSON 对象中提取指定键的子对象原始文本。
fn extract_json_obj(json: &str, key: &str) -> String {
    let pattern = format!("\"{key}\"");
    if let Some(pos) = json.find(&pattern) {
        let after = &json[pos + pattern.len()..];
        let after = after.trim_start();
        if after.starts_with(':') {
            let after = after[1..].trim_start();
            if after.starts_with('{') {
                // 简单匹配花括号，跳过字符串内部
                let mut depth = 0;
                for (i, c) in after.char_indices() {
                    match c {
                        '{' => depth += 1,
                        '}' => {
                            depth -= 1;
                            if depth == 0 {
                                return after[..=i].to_string();
                            }
                        }
                        '"' => {
                            // 跳过字符串
                            let mut j = i + 1;
                            while j < after.len() {
                                if after.as_bytes()[j] == b'\\' {
                                    j += 2;
                                } else if after.as_bytes()[j] == b'"' {
                                    break;
                                } else {
                                    j += 1;
                                }
                            }
                        }
                        _ => {}
                    }
                }
            }
        }
    }
    String::new()
}

/// 从 JSON 对象中提取指定键的数组原始文本。
fn extract_json_arr(json: &str, key: &str) -> Option<String> {
    let pattern = format!("\"{key}\"");
    if let Some(pos) = json.find(&pattern) {
        let after = &json[pos + pattern.len()..];
        let after = after.trim_start();
        if after.starts_with(':') {
            let after = after[1..].trim_start();
            if after.starts_with('[') {
                let mut depth = 0;
                for (i, c) in after.char_indices() {
                    match c {
                        '[' => depth += 1,
                        ']' => {
                            depth -= 1;
                            if depth == 0 {
                                return Some(after[..=i].to_string());
                            }
                        }
                        '"' => {
                            let mut j = i + 1;
                            while j < after.len() {
                                if after.as_bytes()[j] == b'\\' {
                                    j += 2;
                                } else if after.as_bytes()[j] == b'"' {
                                    break;
                                } else {
                                    j += 1;
                                }
                            }
                        }
                        _ => {}
                    }
                }
            }
        }
    }
    None
}

/// 提取 id 字段，若存在返回其原始 JSON 值，否则返回 None。
fn extract_json_value<'a>(json: &'a str, key: &str) -> Option<&'a str> {
    let pattern = format!("\"{key}\"");
    let pos = json.find(&pattern)?;
    let after = &json[pos + pattern.len()..];
    let after = after.trim_start();
    if !after.starts_with(':') {
        return None;
    }
    let after = after[1..].trim_start();
    // 返回原始值（直到逗号或右括号）
    let end = after
        .find(|c| c == ',' || c == '}' || c == ']')
        .unwrap_or(after.len());
    Some(&after[..end].trim())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_extract_json_str() {
        let json = r#"{"method":"initialize","params":{}}"#;
        assert_eq!(extract_json_str(json, "method"), Some("initialize".to_string()));
    }

    #[test]
    fn test_extract_json_string_value_with_escapes() {
        let json = r#"{"text":"line1\nline2\t\"quoted\""}"#;
        assert_eq!(
            extract_json_string_value(json, "text"),
            Some("line1\nline2\t\"quoted\"".to_string())
        );
    }

    #[test]
    fn test_uri_to_path() {
        assert_eq!(uri_to_path("file:///C:/Users/test.ax"), "C:/Users/test.ax");
        assert_eq!(uri_to_path("file:///home/user/test.ax"), "/home/user/test.ax");
    }

    #[test]
    fn test_path_to_uri() {
        assert_eq!(path_to_uri("C:/Users/test.ax"), "file:///C:/Users/test.ax");
        assert_eq!(path_to_uri("/home/user/test.ax"), "file:///home/user/test.ax");
    }

    #[test]
    fn test_rpc_response() {
        let id = Some(&"1" as &str);
        let resp = rpc_response(&id, "null");
        assert!(resp.contains("\"id\":1"));
        assert!(resp.contains("\"result\":null"));
    }

    #[test]
    fn test_find_identifier_at() {
        let src = "int add(int a, int b) {";
        assert_eq!(find_identifier_at(src, 0, 5), Some("add".to_string()));
        assert_eq!(find_identifier_at(src, 0, 12), Some("a".to_string()));
        assert_eq!(find_identifier_at(src, 0, 17), Some("int".to_string()));
        // 非标识符位置返回 None
        assert_eq!(find_identifier_at(src, 0, 11), None); // ' '
        assert_eq!(find_identifier_at(src, 0, 16), None); // ','
    }
}
