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
                format!("## `{}`\n\n函数定义，文件 `{}`, 行 {}，列 {}。", symbol_name, def.path, def.line, def.col)
            }
            SymbolKind::Type => {
                format!("## `{}`\n\n类型定义，文件 `{}`, 行 {}。", symbol_name, def.path, def.line)
            }
            SymbolKind::Const => {
                format!("## `{}`\n\n常量定义，文件 `{}`, 行 {}。", symbol_name, def.path, def.line)
            }
            SymbolKind::GlobalVar => {
                format!("## `{}`\n\n全局变量，文件 `{}`, 行 {}。", symbol_name, def.path, def.line)
            }
            SymbolKind::Parameter => {
                format!("## `{}`\n\n参数，文件 `{}`, 行 {}，列 {}。", symbol_name, def.path, def.line, def.col)
            }
            SymbolKind::LocalVar => {
                format!("## `{}`\n\n局部变量，文件 `{}`, 行 {}，列 {}。", symbol_name, def.path, def.line, def.col)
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

        // 提取光标处的完整标识符（作为过滤前缀和替换文本）。
        let (start_col, end_col, prefix) = self.identifier_at(&fc.source, line, character);

        // 收集候选：axlang 关键字 + 缓存中的所有符号。
        let mut items: Vec<(String, u32, String)> = Vec::new(); // (label, kind, detail)

        // 关键字（kind=14 Keyword）。
        for kw in AXLANG_KEYWORDS {
            if kw.starts_with(&prefix) {
                items.push((kw.to_string(), 14, "关键字".to_string()));
            }
        }

        // 缓存中的符号。
        let index = SymbolIndex::new(&self.cache);
        for name in index.list_symbols() {
            if name.starts_with(&prefix) {
                let kind = self.symbol_completion_kind(&name);
                let detail = self.symbol_detail(&name).to_string();
                items.push((name, kind, detail));
            }
        }

        items.sort_by(|a, b| a.0.cmp(&b.0));
        items.dedup_by(|a, b| a.0 == b.0);

        // LSP 是 0-based character；start_col/end_col 已是 0-based 字节偏移。
        // 对 ASCII 标识符，字节偏移等于字符索引。
        let start_lsp = start_col as u32;
        let end_lsp = end_col as u32;

        let mut out = String::new();
        out.push_str("{\"isIncomplete\":false,\"items\":[");
        for (i, (label, kind, detail)) in items.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            out.push_str("{\"label\":");
            out.push_str(&diag::json_str(label));
            out.push_str(",\"kind\":");
            out.push_str(&kind.to_string());
            out.push_str(",\"detail\":");
            out.push_str(&diag::json_str(detail));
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

    /// 返回空的补全列表。
    fn completion_empty(&self) -> String {
        "{\"isIncomplete\":false,\"items\":[]}".to_string()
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
        let range = extract_json_obj(params, "range");
        let start_line = extract_json_u32(&range, "start").and_then(|_| None).unwrap_or(0);
        let _ = start_line;
        let _ = range;
        let _ = uri;

        let path = uri_to_path(extract_json_string_value(&text_doc, "uri").as_deref());
        let diags = match self.cache.diagnostics(&path) {
            Some(d) => d,
            None => return "[]".to_string(),
        };

        let mut actions: Vec<(String, String, String)> = Vec::new(); // (title, kind, command)

        for d in diags.iter() {
            // 仅处理 "找不到模块" 类诊断，提供 "导入模块" 动作。
            if d.code == "E3027" {
                // 从消息中提取模块名：如 "找不到模块 `std.io`（...）"
                let msg = &d.msg;
                if let Some(mod_name) = extract_module_name(msg) {
                    let title = format!("导入模块 `{}`", mod_name);
                    let cmd = format!("import {}", mod_name);
                    actions.push((title, "quickfix".to_string(), cmd));
                }
            }
        }

        let mut out = String::new();
        out.push('[');
        for (i, (title, kind, _cmd)) in actions.iter().enumerate() {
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
    "try", "catch", "finally", "throw", "defer", "import", "public", "protected", "private",
    "error", "func", "map", "Self", "range", "Rounding", "Arena", "ArenaRef", "Socket",
    "int", "float", "bool", "string", "true", "false", "null",
];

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
    "codeActionProvider": true
  },
  "serverInfo": {
    "name": "axlang-lsp",
    "version": "0.0.31"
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
