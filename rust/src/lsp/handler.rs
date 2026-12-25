//! LSP 请求处理器：将 JSON-RPC 方法名分发到具体的处理函数。
//! 手动解析 JSON 参数，不依赖 lsp-types 的结构体，避免版本兼容问题。

use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::PathBuf;

use crate::frontend::{fmt, lexer, parser, ast};
use crate::sema;
use crate::diag::Diags;
use crate::lsp::server;

/// LSP 补全项种类常量（与 LSP 规范一致）。
mod kind {
    pub const KEYWORD: u32 = 1;
    pub const VARIABLE: u32 = 6;
    pub const FUNCTION: u32 = 12;
    pub const CLASS: u32 = 5;
    pub const STRUCT: u32 = 15;
    pub const PROPERTY: u32 = 9;
    pub const METHOD: u32 = 12;
    pub const NUMBER: u32 = 7;
    pub const STRING: u32 = 14;
    pub const BOOLEAN: u32 = 10;
    pub const TYPE_PARAMETER: u32 = 19;
}

/// 打开的文档状态（内存中，会话生命周期内有效）。
struct Document {
    /// 文件路径
    path: PathBuf,
    /// 源码内容
    content: String,
    /// 版本号
    version: i32,
}

/// 全局会话状态。
struct LspState {
    /// 文档 URI -> 文档内容
    documents: HashMap<String, Document>,
    /// 服务器能力（initialize 返回）
    capabilities: Value,
}

impl LspState {
    fn new() -> Self {
        Self {
            documents: HashMap::new(),
            capabilities: json!({
                "textDocumentSync": 2, // Incremental（增量同步，支持 publishDiagnostics）
                "completionProvider": {
                    "resolveProvider": false,
                    "triggerCharacters": [".", "(", ",", " "]
                },
                "signatureHelpProvider": {
                    "triggerCharacters": ["(", ","]
                },
                "documentFormattingProvider": true,
                "definitionProvider": true,
                "hoverProvider": true,
                "workspaceSymbolProvider": true,
                "documentSymbolProvider": true,
                "referencesProvider": true,
                "renameProvider": true
            }),
        }
    }

    fn get_doc(&self, uri: &str) -> Option<&Document> {
        self.documents.get(uri)
    }

    fn uri_to_path(&self, uri: &str) -> Option<PathBuf> {
        if uri.starts_with("file://") {
            let p = uri.strip_prefix("file://").unwrap_or(uri);
            Some(PathBuf::from(p))
        } else {
            None
        }
    }
}

/// 全局状态（单线程，LSP 同步处理）。
static mut STATE: Option<LspState> = None;

fn state() -> &'static mut LspState {
    unsafe {
        STATE.get_or_insert_with(LspState::new)
    }
}

/// 分发 LSP 请求。
/// 返回 Ok(Some(value)) / Ok(None) / Err((code, msg))。
pub fn handle(method: &str, params: &Value) -> Result<Option<Value>, (i32, String)> {
    match method {
        "initialize" => handle_initialize(params),
        "initialized" => {
            // 通知，无需响应
            Ok(None)
        }
        "textDocument/didOpen" => {
            handle_did_open(params);
            Ok(None)
        }
        "textDocument/didChange" => {
            handle_did_change(params);
            Ok(None)
        }
        "textDocument/didClose" => {
            handle_did_close(params);
            Ok(None)
        }
        "textDocument/didSave" => {
            handle_did_save(params);
            Ok(None)
        }
        "textDocument/completion" => {
            Ok(Some(handle_completion(params)?))
        }
        "textDocument/signatureHelp" => {
            Ok(Some(handle_signature_help(params)?))
        }
        "textDocument/documentFormatting" => {
            Ok(Some(handle_document_formatting(params)?))
        }
        "textDocument/definition" => {
            Ok(Some(handle_definition(params)?))
        }
        "textDocument/documentSymbol" => {
            Ok(Some(handle_document_symbol(params)?))
        }
        "textDocument/references" => {
            Ok(Some(handle_references(params)?))
        }
        "textDocument/rename" => {
            Ok(Some(handle_rename(params)?))
        }
        "textDocument/hover" => {
            Ok(Some(handle_hover(params)?))
        }
        "workspace/symbol" => {
            Ok(Some(handle_workspace_symbol(params)?))
        }
        _ => Err((-32601, format!("未知方法: {method}"))),
    }
}

/// initialize：返回服务器能力。
fn handle_initialize(_params: &Value) -> Result<Option<Value>, (i32, String)> {
    let st = state();
    let result = json!({
        "capabilities": st.capabilities,
        "serverInfo": {
            "name": "axc-lsp",
            "version": option_env!("AXC_PKG_VERSION").unwrap_or(env!("CARGO_PKG_VERSION"))
        }
    });
    Ok(Some(result))
}

/// textDocument/didOpen：将文档加载到内存，并运行语义分析发布诊断。
fn handle_did_open(params: &Value) {
    let uri = params.get("textDocument")
        .and_then(|v| v.get("uri"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let text = params.get("textDocument")
        .and_then(|v| v.get("text"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let version = params.get("textDocument")
        .and_then(|v| v.get("version"))
        .and_then(|v| v.as_i64())
        .unwrap_or(0) as i32;

    let path = state().uri_to_path(&uri).unwrap_or(PathBuf::from(&uri));
    state().documents.insert(uri.clone(), Document {
        path,
        content: text.clone(),
        version,
    });

    // 运行语义分析并发布诊断
    if let Some(doc) = state().documents.get(&uri) {
        run_sema_and_publish(&uri, &doc.content, &doc.path);
    }
}

/// textDocument/didChange：增量更新文档内容，并重新发布诊断。
fn handle_did_change(params: &Value) {
    let uri = params.get("textDocument")
        .and_then(|v| v.get("uri"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let version = params.get("textDocument")
        .and_then(|v| v.get("version"))
        .and_then(|v| v.as_i64())
        .unwrap_or(0) as i32;

    let st = state();
    let doc = match st.documents.get_mut(&uri) {
        Some(d) => d,
        None => return,
    };

    let content_changes: &Vec<Value> = match params.get("contentChanges").and_then(|v| v.as_array()) {
        Some(arr) => arr,
        None => &Vec::new(),
    };

    for change in content_changes {
        // 支持全量替换（text 字段）或增量替换（range + text）
        if let Some(text) = change.get("text").and_then(|v| v.as_str()) {
            doc.content = text.to_string();
            doc.version = version;
        }
    }

    // 重新运行语义分析并发布诊断
    if let Some(doc) = state().documents.get(&uri) {
        let path = doc.path.clone();
        run_sema_and_publish(&uri, &doc.content, &path);
    }
}

/// textDocument/didClose：从内存中移除文档，并清空诊断。
fn handle_did_close(params: &Value) {
    let uri = params.get("textDocument")
        .and_then(|v| v.get("uri"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    state().documents.remove(&uri);
    // 发布空诊断，清空客户端侧的错误标记
    let _ = server::write_notification("textDocument/publishDiagnostics", &json!({
        "uri": uri,
        "diagnostics": Value::Array(Vec::new())
    }));
}

/// textDocument/didSave：保存通知，重新发布诊断。
fn handle_did_save(params: &Value) {
    let uri = params.get("textDocument")
        .and_then(|v| v.get("uri"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    if let Some(doc) = state().documents.get(&uri) {
        let path = doc.path.clone();
        run_sema_and_publish(&uri, &doc.content, &path);
    }
    // 无需持久化，编辑器负责写盘
}

/// textDocument/completion：上下文感知的补全。
fn handle_completion(params: &Value) -> Result<Value, (i32, String)> {
    let uri = params.get("textDocument")
        .and_then(|v| v.get("uri"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let position = params.get("position")
        .ok_or_else(|| (-32602, "缺少 position 参数".to_string()))?;

    let line = position.get("line").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
    let character = position.get("character").and_then(|v| v.as_u64()).unwrap_or(0) as usize;

    let st = state();
    let doc = match st.documents.get(&uri) {
        Some(d) => d,
        None => return Ok(json!({ "isIncomplete": false, "items": Value::Array(Vec::new()) })),
    };

    let path = doc.path.to_string_lossy().to_string();
    let content = &doc.content;

    // 计算字节偏移
    let byte_offset = utf16_col_to_byte(content, line, character);

    // 使用 axc 的补全逻辑
    let items = crate::lsp::completion::complete(content, byte_offset, &path);

    Ok(json!({
        "isIncomplete": false,
        "items": items
    }))
}

/// textDocument/signatureHelp：函数调用签名帮助。
fn handle_signature_help(params: &Value) -> Result<Value, (i32, String)> {
    let uri = params.get("textDocument")
        .and_then(|v| v.get("uri"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let position = params.get("position")
        .ok_or_else(|| (-32602, "缺少 position 参数".to_string()))?;

    let line = position.get("line").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
    let character = position.get("character").and_then(|v| v.as_u64()).unwrap_or(0) as usize;

    let st = state();
    let doc = match st.documents.get(&uri) {
        Some(d) => d,
        None => return Ok(json!({ "signatures": Value::Array(Vec::new()), "activeSignature": 0, "activeParameter": 0 })),
    };

    let path = doc.path.to_string_lossy().to_string();
    let content = &doc.content;
    let byte_offset = utf16_col_to_byte(content, line, character);

    let sigs = crate::lsp::completion::signature_help(content, byte_offset, &path);

    Ok(json!({
        "signatures": sigs,
        "activeSignature": 0,
        "activeParameter": 0
    }))
}

/// textDocument/documentFormatting：文档格式化。
fn handle_document_formatting(params: &Value) -> Result<Value, (i32, String)> {
    let uri = params.get("textDocument")
        .and_then(|v| v.get("uri"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();

    let st = state();
    let doc = match st.documents.get(&uri) {
        Some(d) => d,
        None => return Ok(Value::Array(Vec::new())),
    };

    let content = &doc.content;
    let mut d = Diags::new();
    let formatted = fmt::format_source(content, &doc.path.to_string_lossy(), &mut d);

    if formatted == *content {
        return Ok(Value::Array(Vec::new()));
    }

    let line_count = content.lines().count();
    Ok(json!([{
        "range": {
            "start": { "line": 0, "character": 0 },
            "end": { "line": line_count as u32, "character": 0 }
        },
        "newText": formatted
    }]))
}

/// textDocument/definition：跳转到定义。
fn handle_definition(params: &Value) -> Result<Value, (i32, String)> {
    let uri = params.get("textDocument")
        .and_then(|v| v.get("uri"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let position = params.get("position")
        .ok_or_else(|| (-32602, "缺少 position 参数".to_string()))?;

    let line = position.get("line").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
    let character = position.get("character").and_then(|v| v.as_u64()).unwrap_or(0) as usize;

    let st = state();
    let doc = match st.documents.get(&uri) {
        Some(d) => d,
        None => return Ok(Value::Null),
    };

    let path = doc.path.to_string_lossy().to_string();
    let content = &doc.content;
    let byte_offset = utf16_col_to_byte(content, line, character);

    if let Some((def_line, def_col)) = crate::lsp::completion::find_definition(content, byte_offset, &path) {
        let resolved_uri = st.uri_to_path(&uri)
            .map(|p| p.to_string_lossy().to_string())
            .unwrap_or(uri);
        return Ok(json!([{
            "uri": resolved_uri,
            "range": {
                "start": { "line": def_line as u32, "character": def_col as u32 },
                "end": { "line": def_line as u32, "character": def_col as u32 + 1 }
            }
        }]));
    }

    Ok(Value::Null)
}

/// textDocument/hover：悬停提示。
fn handle_hover(params: &Value) -> Result<Value, (i32, String)> {
    let uri = params.get("textDocument")
        .and_then(|v| v.get("uri"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let position = params.get("position")
        .ok_or_else(|| (-32602, "缺少 position 参数".to_string()))?;

    let line = position.get("line").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
    let character = position.get("character").and_then(|v| v.as_u64()).unwrap_or(0) as usize;

    let st = state();
    let doc = match st.documents.get(&uri) {
        Some(d) => d,
        None => return Ok(json!({ "contents": "" })),
    };

    let path = doc.path.to_string_lossy().to_string();
    let content = &doc.content;
    let byte_offset = utf16_col_to_byte(content, line, character);

    if let Some((info, range)) = crate::lsp::completion::hover_info(content, byte_offset, &path) {
        return Ok(json!({
            "contents": {
                "kind": "markdown",
                "value": info
            },
            "range": {
                "start": { "line": range.0 as u32, "character": range.1 as u32 },
                "end": { "line": range.0 as u32, "character": range.1 as u32 + 1 }
            }
        }));
    }

    Ok(json!({ "contents": "" }))
}

/// workspace/symbol：工作区符号查找。
fn handle_workspace_symbol(params: &Value) -> Result<Value, (i32, String)> {
    let query = params.get("query").and_then(|v| v.as_str()).unwrap_or("");
    let st = state();

    let mut symbols: Vec<Value> = Vec::new();
    for (uri, doc) in &st.documents {
        for (line_idx, line) in doc.content.lines().enumerate() {
            let trimmed = line.trim();
            if trimmed.starts_with("fn ") || trimmed.starts_with("func ") {
                if query.is_empty() || trimmed.contains(query) {
                    let name = trimmed.split_whitespace().nth(1).unwrap_or("");
                    symbols.push(json!({
                        "name": name,
                        "kind": 12, // Function
                        "location": {
                            "uri": uri,
                            "range": {
                                "start": { "line": line_idx as u32, "character": 0 },
                                "end": { "line": line_idx as u32, "character": trimmed.len() as u32 }
                            }
                        }
                    }));
                }
            }
        }
    }

    Ok(json!(symbols))
}

/// 运行给定文档的词法/语法/语义分析，并将诊断通过 publishDiagnostics 发布到客户端。
fn run_sema_and_publish(uri: &str, content: &str, path: &PathBuf) {
    let path_str = path.to_string_lossy().to_string();

    // 1. 词法分析
    let mut d = Diags::new();
    d.lang = crate::diag_msg::Lang::resolve(None);
    let normalized = lexer::normalize(content);
    d.add_source(&path_str, &normalized);
    let toks = lexer::lex(content, &path_str, &mut d);

    // 若有词法错误，直接发布诊断，跳过后续阶段（避免级联）
    if d.has_error() {
        let diagnostics = diags_to_lsp_diagnostics(&d, uri);
        let _ = server::write_notification("textDocument/publishDiagnostics", &json!({
            "uri": uri,
            "diagnostics": diagnostics
        }));
        return;
    }

    // 2. 语法分析
    let module = parser::parse_module(toks, &path_str, &mut d, 0);

    // 若有语法错误，直接发布诊断，跳过语义分析
    if d.has_error() {
        let diagnostics = diags_to_lsp_diagnostics(&d, uri);
        let _ = server::write_notification("textDocument/publishDiagnostics", &json!({
            "uri": uri,
            "diagnostics": diagnostics
        }));
        return;
    }

    // 3. 语义分析（require_main=false，LSP 模式下不强制 main 函数）
    let _s = sema::analyze(&module, &mut d, &path_str, false);

    // 4. 将 Diags 转换为 LSP Diagnostic 并发布
    let diagnostics = diags_to_lsp_diagnostics(&d, uri);
    let _ = server::write_notification("textDocument/publishDiagnostics", &json!({
        "uri": uri,
        "diagnostics": diagnostics
    }));
}

/// 将 axc Diags 转换为 LSP Diagnostic 数组。
fn diags_to_lsp_diagnostics(d: &Diags, uri: &str) -> Vec<Value> {
    let mut out: Vec<Value> = Vec::new();
    for diag in &d.items {
        let severity = match diag.severity {
            crate::diag::Severity::Error => 1,   // Error
            crate::diag::Severity::Warning => 2, // Warning
        };
        out.push(json!({
            "uri": uri,
            "range": {
                "start": {
                    "line": diag.line.saturating_sub(1), // LSP 行号从 0 开始
                    "character": diag.col.saturating_sub(1),
                },
                "end": {
                    "line": diag.eline.saturating_sub(1),
                    "character": diag.ecol.saturating_sub(1),
                },
            },
            "severity": severity,
            "code": diag.code,
            "source": "axc",
            "message": diag.msg,
        }));
    }
    out
}

/// textDocument/documentSymbol：文档符号大纲。
fn handle_document_symbol(params: &Value) -> Result<Value, (i32, String)> {
    let uri = params.get("textDocument")
        .and_then(|v| v.get("uri"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();

    let st = state();
    let doc = match st.documents.get(&uri) {
        Some(d) => d,
        None => return Ok(Value::Array(Vec::new())),
    };

    let content = &doc.content;
    let mut symbols: Vec<Value> = Vec::new();

    for (line_idx, line) in content.lines().enumerate() {
        let trimmed = line.trim();
        let line_start = line.len() - trimmed.len();

        // class name { ... }
        if let Some(rest) = trimmed.strip_prefix("class ") {
            if let Some(name) = extract_class_name(rest) {
                symbols.push(json!({
                    "name": name,
                    "kind": 5, // Class
                    "location": {
                        "uri": uri,
                        "range": {
                            "start": { "line": line_idx as u32, "character": line_start as u32 + 7 },
                            "end": { "line": line_idx as u32, "character": (line_start as u32 + 7 + name.len() as u32) }
                        }
                    }
                }));
            }
            continue;
        }

        // struct name { ... }
        if let Some(rest) = trimmed.strip_prefix("struct ") {
            if let Some(name) = extract_ident_before_brace_or_space(rest) {
                symbols.push(json!({
                    "name": name,
                    "kind": 15, // Struct
                    "location": {
                        "uri": uri,
                        "range": {
                            "start": { "line": line_idx as u32, "character": line_start as u32 + 8 },
                            "end": { "line": line_idx as u32, "character": (line_start as u32 + 8 + name.len() as u32) }
                        }
                    }
                }));
            }
            continue;
        }

        // enum name { ... }
        if let Some(rest) = trimmed.strip_prefix("enum ") {
            if let Some(name) = extract_ident_before_brace_or_space(rest) {
                symbols.push(json!({
                    "name": name,
                    "kind": 5, // Enum ≈ Class
                    "location": {
                        "uri": uri,
                        "range": {
                            "start": { "line": line_idx as u32, "character": line_start as u32 + 6 },
                            "end": { "line": line_idx as u32, "character": (line_start as u32 + 6 + name.len() as u32) }
                        }
                    }
                }));
            }
            continue;
        }

        // interface name { ... }
        if let Some(rest) = trimmed.strip_prefix("interface ") {
            if let Some(name) = extract_ident_before_brace_or_space(rest) {
                symbols.push(json!({
                    "name": name,
                    "kind": 5, // Interface ≈ Class
                    "location": {
                        "uri": uri,
                        "range": {
                            "start": { "line": line_idx as u32, "character": line_start as u32 + 11 },
                            "end": { "line": line_idx as u32, "character": (line_start as u32 + 11 + name.len() as u32) }
                        }
                    }
                }));
            }
            continue;
        }

        // fn ret name(params) { 或 ret name(params) {
        if let Some(name) = extract_fn_name(trimmed) {
            let name_start = trimmed.find(name).unwrap_or(0);
            symbols.push(json!({
                "name": name,
                "kind": 12, // Function
                "location": {
                    "uri": uri,
                    "range": {
                        "start": { "line": line_idx as u32, "character": (line_start as u32 + name_start as u32) },
                        "end": { "line": line_idx as u32, "character": (line_start as u32 + name_start as u32 + name.len() as u32) }
                    }
                }
            }));
            continue;
        }

        // var name ...
        if let Some(rest) = trimmed.strip_prefix("var ") {
            let name_len = rest
                .find(|c: char| c == '=' || c == ':' || c == ';' || c.is_whitespace())
                .unwrap_or(rest.len());
            let name = rest[..name_len].trim();
            if !name.is_empty() && name.chars().all(|c| c.is_alphanumeric() || c == '_') {
                symbols.push(json!({
                    "name": name,
                    "kind": 6, // Variable
                    "location": {
                        "uri": uri,
                        "range": {
                            "start": { "line": line_idx as u32, "character": (line_start as u32 + 4) },
                            "end": { "line": line_idx as u32, "character": (line_start as u32 + 4 + name.len() as u32) }
                        }
                    }
                }));
            }
            continue;
        }
    }

    Ok(json!(symbols))
}

/// textDocument/references：查找光标下标识符的所有引用位置。
fn handle_references(params: &Value) -> Result<Value, (i32, String)> {
    let uri = params.get("textDocument")
        .and_then(|v| v.get("uri"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let position = params.get("position")
        .ok_or_else(|| (-32602, "缺少 position 参数".to_string()))?;
    let line = position.get("line").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
    let character = position.get("character").and_then(|v| v.as_u64()).unwrap_or(0) as usize;

    let st = state();
    let doc = match st.documents.get(&uri) {
        Some(d) => d,
        None => return Ok(Value::Array(Vec::new())),
    };

    let content = &doc.content;
    let ident = crate::lsp::completion::ident_at(content, line, character);

    let ident = match ident {
        Some(i) => i,
        None => return Ok(Value::Array(Vec::new())),
    };

    let mut locations: Vec<Value> = Vec::new();
    for (line_idx, line) in content.lines().enumerate() {
        let mut search_from = 0;
        while let Some(pos) = line[search_from..].find(&ident) {
            let abs_pos = search_from + pos;
            // 确保是完整的标识符匹配（前后不是字母数字或下划线）
            let before_ok = abs_pos == 0 || !is_ident_char(line, abs_pos - 1);
            let after = abs_pos + ident.len();
            let after_ok = after >= line.len() || !is_ident_char(line, after);
            if before_ok && after_ok {
                locations.push(json!({
                    "uri": uri,
                    "range": {
                        "start": { "line": line_idx as u32, "character": abs_pos as u32 },
                        "end": { "line": line_idx as u32, "character": (abs_pos + ident.len()) as u32 }
                    }
                }));
            }
            search_from = abs_pos + 1;
        }
    }

    Ok(json!(locations))
}

/// textDocument/rename：重命名符号，提供工作区编辑。
fn handle_rename(params: &Value) -> Result<Value, (i32, String)> {
    let uri = params.get("textDocument")
        .and_then(|v| v.get("uri"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let position = params.get("position")
        .ok_or_else(|| (-32602, "缺少 position 参数".to_string()))?;
    let new_name = params.get("newName")
        .and_then(|v| v.as_str())
        .ok_or_else(|| (-32602, "缺少 newName 参数".to_string()))?;

    let line = position.get("line").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
    let character = position.get("character").and_then(|v| v.as_u64()).unwrap_or(0) as usize;

    let st = state();
    let doc = match st.documents.get(&uri) {
        Some(d) => d,
        None => return Ok(Value::Null),
    };

    let content = &doc.content;
    let ident = crate::lsp::completion::ident_at(content, line, character);

    let ident = match ident {
        Some(i) => i,
        None => return Ok(Value::Null),
    };

    // 验证 new_name 是合法标识符
    if new_name.is_empty() || !new_name.chars().all(|c| c.is_alphanumeric() || c == '_') {
        return Err((-32603, "新名称不是合法标识符".to_string()));
    }

    // 收集所有需要修改的位置（同一文件内）
    let mut edits: Vec<Value> = Vec::new();
    for (line_idx, line) in content.lines().enumerate() {
        let mut search_from = 0;
        while let Some(pos) = line[search_from..].find(&ident) {
            let abs_pos = search_from + pos;
            let before_ok = abs_pos == 0 || !is_ident_char(line, abs_pos - 1);
            let after = abs_pos + ident.len();
            let after_ok = after >= line.len() || !is_ident_char(line, after);
            if before_ok && after_ok {
                edits.push(json!({
                    "range": {
                        "start": { "line": line_idx as u32, "character": abs_pos as u32 },
                        "end": { "line": line_idx as u32, "character": (abs_pos + ident.len()) as u32 }
                    },
                    "newText": new_name
                }));
            }
            search_from = abs_pos + 1;
        }
    }

    if edits.is_empty() {
        return Ok(Value::Null);
    }

    Ok(json!({
        "changes": {
            uri: edits
        }
    }))
}

/// 从 rest 中提取紧跟关键字后的标识符名（截止于空白、{ 或行尾）。
fn extract_ident_before_brace_or_space(rest: &str) -> Option<&str> {
    let name_len = rest
        .find(|c: char| c.is_whitespace() || c == '{')
        .unwrap_or(rest.len());
    let name = rest[..name_len].trim();
    if name.is_empty() || !name.chars().all(|c| c.is_alphanumeric() || c == '_') {
        return None;
    }
    Some(name)
}

/// 从 class/struct/enum/interface 后的 rest 中提取标识符名。
fn extract_class_name(rest: &str) -> Option<&str> {
    let name_len = rest
        .find(|c: char| c.is_whitespace() || c == '{' || c == ':')
        .unwrap_or(rest.len());
    let name = rest[..name_len].trim();
    if name.is_empty() || !name.chars().all(|c| c.is_alphanumeric() || c == '_') {
        return None;
    }
    Some(name)
}

/// 从行中提取函数名（支持 fn 关键字和无 fn 关键字两种形式）。
fn extract_fn_name(trimmed: &str) -> Option<&str> {
    // fn ret name(params) 或 fn name(params)
    if let Some(rest) = trimmed.strip_prefix("fn ") {
        let after_fn = rest.trim_start();
        let paren_pos = after_fn.find('(')?;
        let before = after_fn[..paren_pos].trim_end();
        // 可能有返回类型：fn int foo() -> 取最后一个词
        let (_, name) = before.rsplit_once(char::is_whitespace)?;
        if name.is_empty() || !name.chars().all(|c| c.is_alphanumeric() || c == '_') {
            return None;
        }
        return Some(name);
    }

    // ret name(params) { —— 无 fn 关键字
    if let Some(paren_pos) = trimmed.find('(') {
        let before_paren = trimmed[..paren_pos].trim_end();
        if let Some((_, name)) = before_paren.rsplit_once(char::is_whitespace) {
            if !name.is_empty()
                && name.chars().all(|c| c.is_alphanumeric() || c == '_')
                && name != "fn" && name != "struct" && name != "class" && name != "enum" && name != "interface"
            {
                return Some(name);
            }
        }
    }

    None
}

/// 检查给定位置字符是否是标识符字符（字母数字或下划线）。
fn is_ident_char(s: &str, pos: usize) -> bool {
    s.chars().nth(pos).map_or(false, |c| c.is_alphanumeric() || c == '_')
}

/// 将 UTF-16 列号转换为字节偏移。
fn utf16_col_to_byte(content: &str, line: usize, character: usize) -> usize {
    let mut byte_offset = 0;
    for (i, l) in content.lines().enumerate() {
        if i == line {
            let mut chars = 0;
            for ch in l.chars() {
                if chars >= character {
                    break;
                }
                byte_offset += ch.len_utf8();
                chars += 1;
            }
            return byte_offset;
        }
        byte_offset += l.len() + 1;
    }
    byte_offset
}
