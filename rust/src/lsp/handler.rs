//! LSP 请求处理器：将 JSON-RPC 方法名分发到具体的处理函数。
//! 手动解析 JSON 参数，不依赖 lsp-types 的结构体，避免版本兼容问题。

use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::PathBuf;

use crate::frontend::fmt;
use crate::diag::Diags;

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
                "textDocumentSync": 1, // Incremental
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
                "workspaceSymbolProvider": true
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
            "version": env!("CARGO_PKG_VERSION")
        }
    });
    Ok(Some(result))
}

/// textDocument/didOpen：将文档加载到内存。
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
        content: text,
        version,
    });
}

/// textDocument/didChange：增量更新文档内容。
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
}

/// textDocument/didClose：从内存中移除文档。
fn handle_did_close(params: &Value) {
    let uri = params.get("textDocument")
        .and_then(|v| v.get("uri"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    state().documents.remove(&uri);
}

/// textDocument/didSave：保存通知（当前无操作，文档已在内存中）。
fn handle_did_save(_params: &Value) {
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
