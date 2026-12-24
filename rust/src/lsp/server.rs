//! LSP JSON-RPC 服务器底层：读取 stdin 的 Content-Length 分帧消息，
//! 解析为 JSON-RPC 请求/通知，分发到 handler，将响应写入 stdout。

use std::io::{self, Read, Write};
use serde_json::{Value, json};
use crate::lsp::handler;

/// 从 stdin 读取一条完整的 LSP 消息（Content-Length 分帧）。
/// 返回消息体字符串，EOF 时返回 None。
fn read_message() -> io::Result<Option<String>> {
    let mut stdin = io::stdin();
    let mut header_buf = String::new();

    // 逐字节读取头部，直到空行（\r\n\r\n 或 \n\n）
    loop {
        let mut byte = [0u8; 1];
        let n = stdin.read(&mut byte)?;
        if n == 0 {
            return Ok(None); // EOF
        }
        let c = byte[0] as char;
        header_buf.push(c);

        // 检测空行：\r\n\r\n 或 \n\n
        if header_buf.ends_with("\r\n\r\n") || header_buf.ends_with("\n\n") {
            break;
        }
        // 防止头部过长
        if header_buf.len() > 8192 {
            return Ok(None);
        }
    }

    // 解析 Content-Length
    let content_length = header_buf
        .lines()
        .find_map(|l| {
            let (key, val) = l.split_once(':')?;
            if key.trim().eq_ignore_ascii_case("Content-Length") {
                Some(val.trim().parse::<usize>().ok()?)
            } else {
                None
            }
        });

    let len = match content_length {
        Some(l) if l > 0 => l,
        _ => return Ok(None),
    };

    // 读取正文
    let mut body = vec![0u8; len];
    let mut stdin = io::stdin();
    let mut remaining = len;
    let mut offset = 0;
    while remaining > 0 {
        let n = stdin.read(&mut body[offset..offset + remaining])?;
        if n == 0 {
            return Ok(None); // 提前 EOF
        }
        offset += n;
        remaining -= n;
    }

    Ok(Some(String::from_utf8_lossy(&body).to_string()))
}

/// 向 stdout 写入一条 LSP 响应消息（Content-Length 分帧）。
fn write_message(payload: &Value) -> io::Result<()> {
    let body = serde_json::to_string(payload).unwrap();
    let stdout = io::stdout();
    let mut out = stdout.lock();
    write!(out, "Content-Length: {}\r\n\r\n{}", body.len(), body)?;
    out.flush()?;
    Ok(())
}

/// 向 stdout 写入空响应（用于通知不需要返回结果，但某些客户端期望空响应）。
fn write_empty_response(id: &Value) -> io::Result<()> {
    write_message(&json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": Value::Null
    }))
}

/// 向 stdout 写入 LSP 通知（无 id，客户端无需响应）。
pub fn write_notification(method: &str, params: &Value) -> io::Result<()> {
    write_message(&json!({
        "jsonrpc": "2.0",
        "method": method,
        "params": params
    }))
}

/// 向 stdout 写入错误响应。
fn write_error_response(id: &Value, code: i32, message: &str) -> io::Result<()> {
    write_message(&json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": {
            "code": code,
            "message": message,
        }
    }))
}

/// 主循环：读取 stdin 消息 → 分发到 handler → 写入 stdout 响应。
pub fn run() -> i32 {
    loop {
        match read_message() {
            Ok(Some(body)) => {
                let req: Value = match serde_json::from_str(&body) {
                    Ok(v) => v,
                    Err(e) => {
                        let _ = writeln!(io::stderr(), "axc lsp: 无法解析 JSON-RPC 消息: {e}");
                        continue;
                    }
                };

                let is_notification = req.get("id").is_none();
                let method = req.get("method").and_then(|v| v.as_str()).unwrap_or("");
                let params = req.get("params").cloned().unwrap_or(Value::Null);
                let id = req.get("id").cloned();

                // 分发到 handler
                let result = handler::handle(method, &params);

                if is_notification {
                    // 通知不需要响应
                    continue;
                }

                match result {
                    Ok(Some(result_value)) => {
                        let _ = write_message(&json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "result": result_value
                        }));
                    }
                    Ok(None) => {
                        let _ = write_empty_response(&id.unwrap_or(Value::Null));
                    }
                    Err((code, message)) => {
                        let _ = write_error_response(&id.unwrap_or(Value::Null), code, &message);
                    }
                }
            }
            Ok(None) => {
                // stdin EOF，正常退出
                break;
            }
            Err(e) => {
                let _ = writeln!(io::stderr(), "axc lsp: 读取错误: {e}");
                break;
            }
        }
    }
    0
}
