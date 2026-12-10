//! DAP 服务器：JSON-RPC 消息循环，接收 IDE 发来的 DAP 请求，分发到 Debugger，
//! 并将响应/事件写回 stdout。
//!
//! 参考 rust/src/lsp/server.rs 的设计，但使用 serde_json 进行序列化。

use crate::dap::debugger::Debugger;
use crate::dap::protocol::*;
use serde_json::Value;
use std::io::{self, BufRead, Write};

/// DAP 服务器主循环
pub struct DapServer {
    pub debugger: Debugger,
    pub seq: u64,
}

impl DapServer {
    pub fn new() -> Self {
        Self {
            debugger: Debugger::new(),
            seq: 0,
        }
    }

    /// 主循环：读取 stdin 的 Content-Length 分帧 JSON-RPC 消息，处理并写回 stdout。
    pub fn run(&mut self) -> io::Result<()> {
        let stdin = io::stdin();
        let mut stdin = stdin.lock();
        let stdout = io::stdout();
        let mut stdout = stdout.lock();

        // 发送 initialized 事件（告知客户端服务器已就绪）
        let init_event = self.debugger.initialized_event();
        self.send_event(&mut stdout, init_event)?;

        loop {
            let msg = match read_message(&mut stdin) {
                Ok(Some(m)) => m,
                Ok(None) => break, // EOF
                Err(e) => {
                    let _ = writeln!(io::stderr(), "axc dap: 读取消息失败：{e}");
                    break;
                }
            };

            if let Some(response) = self.handle_message(&msg) {
                write_message(&mut stdout, &response)?;
            }
        }

        Ok(())
    }

    /// 处理单条客户端消息
    fn handle_message(&mut self, msg: &str) -> Option<ServerMessage> {
        let trimmed = msg.trim();
        if trimmed.is_empty() {
            return None;
        }

        let method_or_command = extract_field(trimmed, "command");
        let r#type = extract_field(trimmed, "type");
        let id = extract_json_id(trimmed);

        match r#type.as_deref() {
            Some("request") => {
                let command = method_or_command?;
                let arguments = extract_field(trimmed, "arguments").unwrap_or_default();
                self.handle_request(command.as_str(), &arguments, id)
            }
            Some("event") => {
                // 客户端发来的事件（如 terminated），通常无需响应
                None
            }
            _ => None,
        }
    }

    /// 处理 DAP 请求
    fn handle_request(
        &mut self,
        command: &str,
        arguments: &str,
        request_seq: u64,
    ) -> Option<ServerMessage> {
        let response_seq = self.next_seq();
        let cmd = command.to_string();

        macro_rules! resp_ok {
            ($body:expr) => {{
                Some(ServerMessage::Response(Response::success(
                    response_seq,
                    request_seq,
                    Some(&cmd),
                    Some(serde_json::to_value($body).unwrap_or(Value::Null)),
                )))
            }};
        }

        macro_rules! resp_err {
            ($msg:expr) => {{
                Some(ServerMessage::Response(Response::error(
                    response_seq,
                    request_seq,
                    Some(&cmd),
                    $msg,
                )))
            }};
        }

        let result = match command {
            "initialize" => {
                let args: InitializeRequestArgs = serde_json::from_str(arguments).unwrap_or_default();
                let body = self.debugger.handle_initialize(&args);
                resp_ok!(body)
            }
            "launch" => {
                let args: LaunchRequestArgs =
                    serde_json::from_str(arguments).unwrap_or_default();
                match self.debugger.handle_launch(&args) {
                    Ok(body) => resp_ok!(body),
                    Err(e) => resp_err!(&e),
                }
            }
            "attach" => {
                let args: AttachRequestArgs =
                    serde_json::from_str(arguments).unwrap_or_default();
                match self.debugger.handle_attach(&args) {
                    Ok(body) => resp_ok!(body),
                    Err(e) => resp_err!(&e),
                }
            }
            "setBreakpoints" => {
                let args: SetBreakpointsRequestArgs =
                    serde_json::from_str(arguments).unwrap_or_default();
                match self.debugger.handle_set_breakpoints(&args) {
                    Ok(body) => resp_ok!(body),
                    Err(e) => resp_err!(&e),
                }
            }
            "configurationDone" => {
                match self.debugger.handle_configuration_done() {
                    Ok(body) => resp_ok!(body),
                    Err(e) => resp_err!(&e),
                }
            }
            "threads" => {
                let body = self.debugger.handle_threads();
                resp_ok!(body)
            }
            "stackTrace" => {
                let args: StackTraceRequestArgs =
                    serde_json::from_str(arguments).unwrap_or_default();
                let body = self.debugger.handle_stack_trace(&args);
                resp_ok!(body)
            }
            "scopes" => {
                let body = self.debugger.handle_scopes();
                resp_ok!(body)
            }
            "variables" => {
                let args: VariablesRequestArgs =
                    serde_json::from_str(arguments).unwrap_or_default();
                let body = self.debugger.handle_variables(&args);
                resp_ok!(body)
            }
            "evaluate" => {
                let args: EvaluateRequestArgs =
                    serde_json::from_str(arguments).unwrap_or_default();
                match self.debugger.handle_evaluate(&args) {
                    Ok(body) => resp_ok!(body),
                    Err(e) => resp_err!(&e),
                }
            }
            "setVariable" => {
                let args: SetVariableRequestArgs =
                    serde_json::from_str(arguments).unwrap_or_default();
                match self.debugger.handle_set_variable(&args) {
                    Ok(body) => resp_ok!(body),
                    Err(e) => resp_err!(&e),
                }
            }
            "setFunctionBreakpoints" => {
                let args: SetFunctionBreakpointsRequestArgs =
                    serde_json::from_str(arguments).unwrap_or_default();
                match self.debugger.handle_function_breakpoints(&args) {
                    Ok(body) => resp_ok!(body),
                    Err(e) => resp_err!(&e),
                }
            }
            "setExceptionBreakpoints" => {
                let args: SetExceptionBreakpointsRequestArgs =
                    serde_json::from_str(arguments).unwrap_or_default();
                match self.debugger.handle_set_exception_breakpoints(&args) {
                    Ok(body) => resp_ok!(body),
                    Err(e) => resp_err!(&e),
                }
            }
            "continue" => {
                let args: ContinueRequestArgs =
                    serde_json::from_str(arguments).unwrap_or_default();
                match self.debugger.handle_continue(&args) {
                    Ok(body) => resp_ok!(body),
                    Err(e) => resp_err!(&e),
                }
            }
            "next" => {
                let args: NextRequestArgs =
                    serde_json::from_str(arguments).unwrap_or_default();
                match self.debugger.handle_next(&args) {
                    Ok(body) => resp_ok!(body),
                    Err(e) => resp_err!(&e),
                }
            }
            "stepIn" => {
                let args: StepInRequestArgs =
                    serde_json::from_str(arguments).unwrap_or_default();
                match self.debugger.handle_step_in(&args) {
                    Ok(body) => resp_ok!(body),
                    Err(e) => resp_err!(&e),
                }
            }
            "stepOut" => {
                let args: StepOutRequestArgs =
                    serde_json::from_str(arguments).unwrap_or_default();
                match self.debugger.handle_step_out(&args) {
                    Ok(body) => resp_ok!(body),
                    Err(e) => resp_err!(&e),
                }
            }
            "pause" => {
                let args: PauseRequestArgs =
                    serde_json::from_str(arguments).unwrap_or_default();
                match self.debugger.handle_pause(&args) {
                    Ok(body) => resp_ok!(body),
                    Err(e) => resp_err!(&e),
                }
            }
            "disconnect" => {
                let args: DisconnectRequestArgs =
                    serde_json::from_str(arguments).unwrap_or_default();
                match self.debugger.handle_disconnect(&args) {
                    Ok(body) => resp_ok!(body),
                    Err(e) => resp_err!(&e),
                }
            }
            "completions" => {
                let args: CompletionsRequestArgs =
                    serde_json::from_str(arguments).unwrap_or_default();
                match self.debugger.handle_completions(&args) {
                    Ok(body) => resp_ok!(body),
                    Err(e) => resp_err!(&e),
                }
            }
            "breakpointLocations" => {
                let args: BreakpointLocationsRequestArgs =
                    serde_json::from_str(arguments).unwrap_or_default();
                match self.debugger.handle_breakpoint_locations(&args) {
                    Ok(body) => resp_ok!(body),
                    Err(e) => resp_err!(&e),
                }
            }
            "stepInTargets" => {
                let args: StepInTargetsRequestArgs =
                    serde_json::from_str(arguments).unwrap_or_default();
                match self.debugger.handle_step_in_targets(&args) {
                    Ok(body) => resp_ok!(body),
                    Err(e) => resp_err!(&e),
                }
            }
            "gotoTargets" => {
                let args: GotoTargetsRequestArgs =
                    serde_json::from_str(arguments).unwrap_or_default();
                match self.debugger.handle_goto_targets(&args) {
                    Ok(body) => resp_ok!(body),
                    Err(e) => resp_err!(&e),
                }
            }
            _ => resp_err!(&format!("未知 DAP 命令：{command}")),
        };

        result
    }

    /// 向客户端发送事件
    fn send_event<W: Write>(&mut self, stdout: &mut W, event: Event) -> io::Result<()> {
        write_message(stdout, &ServerMessage::Event(event))
    }

    fn next_seq(&mut self) -> u64 {
        self.seq += 1;
        self.seq
    }
}

/// 从 JSON 字符串中提取指定键的字符串值（不处理转义，适用于 command/type 等短字段）
fn extract_field(json: &str, key: &str) -> Option<String> {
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
    Some(s[..end].to_string())
}

/// 提取 id 字段
fn extract_json_id(json: &str) -> u64 {
    let pattern = "\"id\"";
    let pos = match json.find(&pattern) {
        Some(p) => p,
        None => return 0,
    };
    let after = &json[pos + pattern.len()..];
    let after = after.trim_start();
    if !after.starts_with(':') {
        return 0;
    }
    let after = after[1..].trim_start();
    let end = after
        .find(|c: char| c == ',' || c == '}' || c == ']' || c.is_whitespace())
        .unwrap_or(after.len());
    after[..end].trim().parse::<u64>().unwrap_or(0)
}

/// 读取一条 Content-Length 分帧的 JSON-RPC 消息
fn read_message<R: BufRead>(reader: &mut R) -> io::Result<Option<String>> {
    let mut content_len: Option<usize> = None;
    loop {
        let mut line = String::new();
        let n = reader.read_line(&mut line)?;
        if n == 0 {
            return Ok(None);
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

/// 写入一条 Content-Length 分帧的 JSON-RPC 消息
fn write_message<W: Write>(writer: &mut W, msg: &ServerMessage) -> io::Result<()> {
    let bytes = serde_json::to_string(msg).unwrap_or_else(|_| "{}".to_string());
    let b = bytes.as_bytes();
    writeln!(writer, "Content-Length: {}", b.len())?;
    writeln!(writer)?;
    writer.write_all(b)?;
    writer.flush()
}
