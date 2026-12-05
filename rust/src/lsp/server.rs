//! LSP 服务器骨架（Phase 1）。
//!
//! 使用标准库手动实现 JSON-RPC 分帧（Content-Length），不依赖 serde_json 等外部 crate。
//! 当前支持：initialize / initialized / shutdown / exit，以及 didOpen/didChange/didClose 骨架。

use crate::lsp::cache::SemanticCache;
use std::io::{self, BufRead, Write};
use std::process;

/// LSP 服务器状态。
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
}

impl Default for ServerCapabilities {
    fn default() -> Self {
        Self {
            text_document_sync: true,
            definition_provider: true,
            hover_provider: true,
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
                let result = self.handle_definition(&params);
                Some(rpc_response(&id, &result))
            }
            Some("textDocument/hover") => {
                let params = extract_json_obj(trimmed, "params");
                let result = self.handle_hover(&params);
                Some(rpc_response(&id, &result))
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

    fn handle_did_open(&mut self, msg: &str) {
        let params = extract_json_obj(msg, "params");
        let text_doc = extract_json_obj(&params, "textDocument");
        let uri = extract_json_str(&text_doc, "uri");
        let text = extract_json_str(&text_doc, "text");

        let path = uri_to_path(uri.as_deref());
        if let Some(text) = text {
            // 将源码写入缓存（先存 source，实际 sema 检查由 cli 层或后续阶段集成）
            // 这里仅记录文件已打开，诊断为空；后续集成 sema 后填充 diagnostics。
            let mut entry = crate::lsp::cache::FileCache {
                source: text.clone(),
                version: self.cache.next_version,
                diagnostics: Vec::new(),
                symbols: Vec::new(),
            };
            self.cache.next_version += 1;
            self.cache.files.insert(path.clone(), entry);
        }
        let _ = path;
    }

    fn handle_did_change(&mut self, msg: &str) {
        let params = extract_json_obj(msg, "params");
        let text_doc = extract_json_obj(&params, "textDocument");
        let uri = extract_json_str(&text_doc, "uri");
        let path = uri_to_path(uri.as_deref());

        // 内容变更：取 contentChanges 最后一个增量的文本作为全量文本（简化处理）
        if let Some(changes) = extract_json_arr(&params, "contentChanges") {
            if let Some(last) = changes.split("}").last() {
                // 简化：不做增量 diff，直接标记文件需重检
                let _ = last;
            }
        }

        if self.cache.files.contains_key(&path) {
            // 标记版本递增，外部检测到版本变化后重新 sema 检查
            if let Some(fc) = self.cache.files.get_mut(&path) {
                fc.version = self.cache.next_version;
                self.cache.next_version += 1;
            }
        }
        let _ = path;
    }

    fn handle_did_close(&mut self, msg: &str) {
        let params = extract_json_obj(msg, "params");
        let text_doc = extract_json_obj(&params, "textDocument");
        let uri = extract_json_str(&text_doc, "uri");
        let path = uri_to_path(uri.as_deref());
        self.cache.remove(&path);
        let _ = path;
    }

    fn handle_definition(&self, _params: &str) -> String {
        // Phase 1 简化版：返回空结果（后续集成 symbol 索引后填充）
        "null".to_string()
    }

    fn handle_hover(&self, _params: &str) -> String {
        "null".to_string()
    }
}

/// 从 JSON 字符串中提取指定键的字符串值（不依赖 serde_json）。
fn extract_json_str(json: &str, key: &str) -> Option<String> {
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
    let end = s.find('"')?;
    Some(s[..end].to_string())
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
                // 简单匹配花括号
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
    "hoverProvider": true
  },
  "serverInfo": {
    "name": "axlang-lsp",
    "version": "0.0.31"
  }
}"#
    .to_string()
}

/// 将 file:// URI 转换为本地路径（简化版，仅处理 Windows 和常见情况）。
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_extract_json_str() {
        let json = r#"{"method":"initialize","params":{}}"#;
        assert_eq!(extract_json_str(json, "method"), Some("initialize".to_string()));
    }

    #[test]
    fn test_uri_to_path() {
        assert_eq!(uri_to_path("file:///C:/Users/test.ax"), "C:/Users/test.ax");
        assert_eq!(uri_to_path("file:///home/user/test.ax"), "/home/user/test.ax");
    }

    #[test]
    fn test_rpc_response() {
        let id = Some(&"1" as &str);
        let resp = rpc_response(&id, "null");
        assert!(resp.contains("\"id\":1"));
        assert!(resp.contains("\"result\":null"));
    }
}
