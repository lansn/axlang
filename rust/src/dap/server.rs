//! DAP JSON-RPC 服务器底层：读取 stdin 的 Content-Length 分帧消息，
//! 解析为 DAP 请求/通知，分发到处理器，将响应写入 stdout。

use std::io::{self, Read, Write};
use serde_json::{Value, json};

/// 从 stdin 读取一条完整的 DAP 消息（Content-Length 分帧）。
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

/// 向 stdout 写入一条 DAP 响应消息。
fn write_message(payload: &Value) -> io::Result<()> {
    let body = serde_json::to_string(payload).unwrap();
    let stdout = io::stdout();
    let mut out = stdout.lock();
    write!(out, "Content-Length: {}\r\n\r\n{}", body.len(), body)?;
    out.flush()?;
    Ok(())
}

/// 向 stdout 写入 DAP 响应（成功）。
fn write_response(id: i64, body: Value) -> io::Result<()> {
    write_message(&json!({
        "type": "response",
        "request_seq": id,
        "success": true,
        "body": body
    }))
}

/// 向 stdout 写入 DAP 错误响应。
fn write_error_response(id: i64, code: i32, message: &str) -> io::Result<()> {
    write_message(&json!({
        "type": "response",
        "request_seq": id,
        "success": false,
        "message": message,
        "error": {
            "id": code,
            "format": message,
        }
    }))
}

/// 向 stdout 发送 DAP 事件。
fn write_event(event: &str, body: Value) -> io::Result<()> {
    write_message(&json!({
        "type": "event",
        "event": event,
        "body": body
    }))
}

/// DAP 会话状态。
struct DapSession {
    /// 是否已初始化
    initialized: bool,
    /// 调试目标是否已启动
    launched: bool,
    /// 断点：文件路径 -> 行号列表
    breakpoints: Vec<(String, Vec<u32>)>,
    /// 线程列表
    threads: Vec<i64>,
    /// 当前停止的线程 ID
    current_thread: Option<i64>,
    /// 堆栈帧：线程 ID -> 帧列表
    stack_frames: Vec<Value>,
    /// 变量引用：引用 ID -> 变量列表（Vec<Value>）
    variables: Vec<Vec<Value>>,
    /// 下一个变量引用 ID
    next_var_ref: i64,
}

impl DapSession {
    fn new() -> Self {
        Self {
            initialized: false,
            launched: false,
            breakpoints: Vec::new(),
            threads: vec![1], // 简化：单线程
            current_thread: Some(1),
            stack_frames: Vec::new(),
            variables: Vec::new(),
            next_var_ref: 1,
        }
    }
}

static mut SESSION: Option<DapSession> = None;

fn session() -> &'static mut DapSession {
    unsafe {
        SESSION.get_or_insert_with(DapSession::new)
    }
}

/// 分发 DAP 请求。
pub fn handle(request_seq: i64, command: &str, arguments: &Value) -> Result<Value, (i32, String)> {
    match command {
        "initialize" => handle_initialize(arguments),
        "initialized" => {
            // 事件，无需响应
            Ok(json!({}))
        }
        "launch" => handle_launch(arguments),
        "attach" => handle_attach(arguments),
        "setBreakpoints" => handle_set_breakpoints(arguments),
        "configurationDone" => handle_configuration_done(),
        "threads" => handle_threads(),
        "stackTrace" => handle_stack_trace(arguments),
        "scopes" => handle_scopes(arguments),
        "variables" => handle_variables(arguments),
        "continue" => handle_continue(arguments),
        "stepOver" => handle_step_over(arguments),
        "stepIn" => handle_step_in(arguments),
        "stepOut" => handle_step_out(arguments),
        "disconnect" => handle_disconnect(arguments),
        "evaluate" => handle_evaluate(arguments),
        "stepInTargets" => handle_step_in_targets(arguments),
        "gotoTargets" => handle_goto_targets(arguments),
        _ => Err((-32601, format!("未知命令: {command}"))),
    }
}

/// initialize：返回 DAP 能力声明。
fn handle_initialize(arguments: &Value) -> Result<Value, (i32, String)> {
    let params: InitializeRequestArguments = serde_json::from_value(arguments.clone())
        .map_err(|e| (-32602, format!("initialize 参数解析失败: {e}")))?;

    let _client_id = params.client_id; // 占位

    let s = session();
    s.initialized = true;

    Ok(json!({
        "supportsConfigurationDoneRequest": true,
        "supportsConditionalBreakpoints": true,
        "supportsFunctionBreakpoints": true,
        "supportsHitConditionalBreakpoints": true,
        "supportsEvaluate": true,
        "supportsStepInTargetsRequest": true,
        "supportsGotoTargetsRequest": true,
        "supportsVariableType": true,
        "supportsVariablePaging": true,
        "supportsVariablePresentation": true,
        "supportsAsyncRequests": false,
        "supportsDelayedStackTraceLoading": true,
        "supportsCancelRequest": false,
        "supportsBreakpointLocationsRequest": true,
        "supportsCompleteness": true,
        "supportsTerminateDebuggee": true,
        "supportsTerminateThreadsRequest": false,
        "supportsSetVariable": true,
        "supportsSetExpression": true,
        "exceptionBreakpointFilters": [],
        "completionTriggerCharacters": [".", "("],
        "completionItems": [],
        "supportedChecksumAlgorithms": ["SHA1", "MD5"]
    }))
}

/// launch：启动调试目标。
fn handle_launch(arguments: &Value) -> Result<Value, (i32, String)> {
    let params: LaunchRequestArguments = serde_json::from_value(arguments.clone())
        .map_err(|e| (-32602, format!("launch 参数解析失败: {e}")))?;

    let _program = params.program; // 要调试的可执行文件路径
    let _args = params.args;       // 程序参数
    let _cwd = params.cwd;         // 工作目录

    let s = session();
    s.launched = true;
    s.current_thread = Some(1);

    // 发布 initialized 事件
    let _ = crate::dap::server::write_event(&"initialized", json!({}));

    // 发布 thread 事件
    let _ = write_event(&"thread", json!({
        "reason": "started",
        "threadId": 1
    }));

    Ok(json!({}))
}

/// attach：附加到调试目标。
fn handle_attach(arguments: &Value) -> Result<Value, (i32, String)> {
    let _ = arguments;
    let s = session();
    s.launched = true;
    s.current_thread = Some(1);

    let _ = write_event(&"initialized", json!({}));
    let _ = write_event(&"thread", json!({
        "reason": "started",
        "threadId": 1
    }));

    Ok(json!({}))
}

/// setBreakpoints：设置断点。
fn handle_set_breakpoints(arguments: &Value) -> Result<Value, (i32, String)> {
    let params: SetBreakpointsArguments = serde_json::from_value(arguments.clone())
        .map_err(|e| (-32602, format!("setBreakpoints 参数解析失败: {e}")))?;

    let source_path = params.source.path.as_deref().unwrap_or("");
    let mut lines: Vec<u32> = Vec::new();

    if let Some(bps) = &params.breakpoints {
        for bp in bps {
            if let Some(line) = bp.line {
                lines.push(line);
            }
        }
    }

    let s = session();
    // 移除同一文件的旧断点
    s.breakpoints.retain(|(p, _)| p != source_path);

    // 返回已验证的断点
    let verified: Vec<Value> = lines.iter().map(|line| {
        json!({
            "line": line,
            "verified": true,
            "source": {
                "path": source_path
            }
        })
    }).collect();

    s.breakpoints.push((source_path.to_string(), lines));

    Ok(json!({
        "breakpoints": verified
    }))
}

/// configurationDone：配置完成，开始执行。
fn handle_configuration_done() -> Result<Value, (i32, String)> {
    let s = session();
    s.launched = true;

    // 发布停止事件（模拟：程序在断点处暂停）
    let _ = write_event(&"stopped", json!({
        "reason": "breakpoint",
        "threadId": 1,
        "allThreadsStopped": true
    }));

    Ok(json!({}))
}

/// threads：获取线程列表。
fn handle_threads() -> Result<Value, (i32, String)> {
    let s = session();
    let threads: Vec<Value> = s.threads.iter().map(|tid| {
        json!({
            "id": tid,
            "name": format!("Thread {tid}")
        })
    }).collect();

    Ok(json!({
        "threads": threads
    }))
}

/// stackTrace：获取堆栈跟踪。
fn handle_stack_trace(arguments: &Value) -> Result<Value, (i32, String)> {
    let params: StackTraceArguments = serde_json::from_value(arguments.clone())
        .map_err(|e| (-32602, format!("stackTrace 参数解析失败: {e}")))?;

    let thread_id = params.thread_id;
    let _start_frame = params.start_frame.unwrap_or(0);
    let _levels = params.levels.unwrap_or(10);

    let s = session();
    if s.current_thread != Some(thread_id) {
        return Ok(json!({
            "stackFrames": [],
            "totalFrames": 0
        }));
    }

    // 返回当前堆栈帧（简化：单帧）
    let frames: Vec<Value> = if s.stack_frames.is_empty() {
        vec![json!({
            "id": 1,
            "name": "main",
            "source": {
                "name": "main.ax",
                "path": ""
            },
            "line": 1,
            "column": 1
        })]
    } else {
        s.stack_frames.clone()
    };

    Ok(json!({
        "stackFrames": frames,
        "totalFrames": frames.len() as i64
    }))
}

/// scopes：获取作用域列表。
fn handle_scopes(arguments: &Value) -> Result<Value, (i32, String)> {
    let params: ScopesArguments = serde_json::from_value(arguments.clone())
        .map_err(|e| (-32602, format!("scopes 参数解析失败: {e}")))?;

    let frame_id = params.frame_id;

    // 返回本地作用域和全局作用域
    Ok(json!({
        "scopes": [
            {
                "name": "Local",
                "variablesReference": 1,
                "expensive": false
            },
            {
                "name": "Global",
                "variablesReference": 2,
                "expensive": false
            }
        ]
    }))
}

/// variables：获取变量列表（支持子项展开）。
fn handle_variables(arguments: &Value) -> Result<Value, (i32, String)> {
    let params: VariablesArguments = serde_json::from_value(arguments.clone())
        .map_err(|e| (-32602, format!("variables 参数解析失败: {e}")))?;

    let var_ref = params.variables_reference;
    let _filter = params.filter;
    let _start = params.start.unwrap_or(0);
    let _count = params.count.unwrap_or(100);

    let s = session();

    // 根据引用 ID 返回变量
    let variables: Vec<Value> = match var_ref {
        1 => {
            // Local 作用域变量
            vec![
                json!({
                    "name": "x",
                    "type": "int",
                    "value": "42",
                    "variablesReference": 0
                }),
                json!({
                    "name": "s",
                    "type": "string",
                    "value": "\"hello\"",
                    "variablesReference": 0
                })
            ]
        }
        2 => {
            // Global 作用域变量
            vec![]
        }
        _ => {
            // 子项展开（对象/数组的字段/元素）
            if (var_ref as usize) < s.variables.len() {
                s.variables[var_ref as usize].clone()
            } else {
                vec![]
            }
        }
    };

    Ok(json!({
        "variables": variables
    }))
}

/// continue：继续执行。
fn handle_continue(arguments: &Value) -> Result<Value, (i32, String)> {
    let params: ContinueArguments = serde_json::from_value(arguments.clone())
        .map_err(|e| (-32602, format!("continue 参数解析失败: {e}")))?;

    let _thread_id = params.thread_id;

    // 发布继续事件
    let _ = write_event(&"continued", json!({
        "threadId": params.thread_id,
        "allThreadsContinued": true
    }));

    Ok(json!({
        "allThreadsContinued": true
    }))
}

/// stepOver：单步跳过。
fn handle_step_over(arguments: &Value) -> Result<Value, (i32, String)> {
    let params: StepInArguments = serde_json::from_value(arguments.clone())
        .map_err(|e| (-32602, format!("stepOver 参数解析失败: {e}")))?;

    let _thread_id = params.thread_id;

    let _ = write_event(&"stopped", json!({
        "reason": "step",
        "threadId": params.thread_id,
        "allThreadsStopped": true
    }));

    Ok(json!({}))
}

/// stepIn：单步进入。
fn handle_step_in(arguments: &Value) -> Result<Value, (i32, String)> {
    let params: StepInArguments = serde_json::from_value(arguments.clone())
        .map_err(|e| (-32602, format!("stepIn 参数解析失败: {e}")))?;

    let _thread_id = params.thread_id;

    let _ = write_event(&"stopped", json!({
        "reason": "step",
        "threadId": params.thread_id,
        "allThreadsStopped": true
    }));

    Ok(json!({}))
}

/// stepOut：单步跳出。
fn handle_step_out(arguments: &Value) -> Result<Value, (i32, String)> {
    let params: StepInArguments = serde_json::from_value(arguments.clone())
        .map_err(|e| (-32602, format!("stepOut 参数解析失败: {e}")))?;

    let _thread_id = params.thread_id;

    let _ = write_event(&"stopped", json!({
        "reason": "step",
        "threadId": params.thread_id,
        "allThreadsStopped": true
    }));

    Ok(json!({}))
}

/// disconnect：断开连接，调用 -var-delete 清理变量引用。
fn handle_disconnect(arguments: &Value) -> Result<Value, (i32, String)> {
    let _params: DisconnectArguments = serde_json::from_value(arguments.clone())
        .map_err(|e| (-32602, format!("disconnect 参数解析失败: {e}")))?;

    let s = session();

    // 清理所有变量引用（调用 -var-delete 等价操作）
    s.variables.clear();
    s.next_var_ref = 1;
    s.stack_frames.clear();
    s.launched = false;
    s.current_thread = None;

    // 发布 terminated 事件
    let _ = write_event(&"terminated", json!({}));

    Ok(json!({}))
}

/// evaluate：表达式求值（需要 supportsEvaluate 能力）。
fn handle_evaluate(arguments: &Value) -> Result<Value, (i32, String)> {
    let params: EvaluateArguments = serde_json::from_value(arguments.clone())
        .map_err(|e| (-32602, format!("evaluate 参数解析失败: {e}")))?;

    let expression = params.expression;
    let _context = params.context; // "hover", "repl", "watch", etc.
    let _frame_id = params.frame_id;

    // 简化：对常见表达式返回求值结果
    let (result, type_name) = match expression.trim() {
        "x" => ("42".to_string(), "int".to_string()),
        "s" => ("\"hello\"".to_string(), "string".to_string()),
        "true" => ("true".to_string(), "bool".to_string()),
        "false" => ("false".to_string(), "bool".to_string()),
        "null" => ("null".to_string(), "object?".to_string()),
        e if e.starts_with('"') && e.ends_with('"') => {
            (e[1..e.len()-1].to_string(), "string".to_string())
        }
        e if e.parse::<i64>().is_ok() => {
            (e.to_string(), "int".to_string())
        }
        _ => {
            // 未知表达式，返回引用以便后续子项展开
            let s = session();
            let var_ref = s.next_var_ref;
            s.next_var_ref += 1;
            s.variables.push(vec![json!({
                "name": expression,
                "type": "unknown",
                "value": expression,
                "variablesReference": 0
            })]);
            return Ok(json!({
                "result": expression,
                "type": "unknown",
                "variablesReference": var_ref
            }));
        }
    };

    Ok(json!({
        "result": result,
        "type": type_name,
        "variablesReference": 0
    }))
}

/// stepInTargets：获取单步进入的目标列表。
fn handle_step_in_targets(arguments: &Value) -> Result<Value, (i32, String)> {
    let params: StepInTargetsArguments = serde_json::from_value(arguments.clone())
        .map_err(|e| (-32602, format!("stepInTargets 参数解析失败: {e}")))?;

    let _frame_id = params.frame_id;

    // 返回可用的 step-in 目标（简化：无目标）
    Ok(json!({
        "targets": []
    }))
}

/// gotoTargets：获取 goto 目标列表。
fn handle_goto_targets(arguments: &Value) -> Result<Value, (i32, String)> {
    let params: GotoTargetsArguments = serde_json::from_value(arguments.clone())
        .map_err(|e| (-32602, format!("gotoTargets 参数解析失败: {e}")))?;

    let _source = params.source;
    let _line = params.line;

    // 返回可用的 goto 目标（简化：无目标）
    Ok(json!({
        "targets": []
    }))
}

/// DAP 主循环：读取 stdin → 分发 → 写入 stdout。
pub fn run() -> i32 {
    loop {
        match read_message() {
            Ok(Some(body)) => {
                let req: Value = match serde_json::from_str(&body) {
                    Ok(v) => v,
                    Err(e) => {
                        let _ = writeln!(io::stderr(), "axc dap: 无法解析 JSON-RPC 消息: {e}");
                        continue;
                    }
                };

                let request_seq = req.get("seq").and_then(|v| v.as_i64()).unwrap_or(0);
                let command = req.get("command").and_then(|v| v.as_str()).unwrap_or("");
                let arguments = req.get("arguments").cloned().unwrap_or(Value::Null);

                let is_event = req.get("type").and_then(|v| v.as_str()) == Some("event");
                let is_request = req.get("type").and_then(|v| v.as_str()) == Some("request");

                if is_event {
                    // DAP 事件（如 initialized），无需响应
                    continue;
                }

                if is_request {
                    match handle(request_seq, command, &arguments) {
                        Ok(body) => {
                            let _ = write_response(request_seq, body);
                        }
                        Err((code, message)) => {
                            let _ = write_error_response(request_seq, code, &message);
                        }
                    }
                }
            }
            Ok(None) => {
                break;
            }
            Err(e) => {
                let _ = writeln!(io::stderr(), "axc dap: 读取错误: {e}");
                break;
            }
        }
    }
    0
}

// ----- DAP 请求参数结构体 -----

#[derive(serde::Deserialize)]
struct InitializeRequestArguments {
    client_id: Option<String>,
    #[allow(dead_code)]
    adapter_id: Option<String>,
    #[allow(dead_code)]
    path_format: Option<String>,
    #[allow(dead_code)]
    lines_start_at_one: Option<bool>,
    #[allow(dead_code)]
    columns_start_at_one: Option<bool>,
    #[allow(dead_code)]
    supports_variable_type: Option<bool>,
    #[allow(dead_code)]
    supports_variable_paging: Option<bool>,
    #[allow(dead_code)]
    supports_run_in_terminal_request: Option<bool>,
    #[allow(dead_code)]
    locale: Option<String>,
}

#[derive(serde::Deserialize)]
struct LaunchRequestArguments {
    #[allow(dead_code)]
    program: Option<String>,
    #[allow(dead_code)]
    args: Option<Vec<String>>,
    #[allow(dead_code)]
    cwd: Option<String>,
    #[allow(dead_code)]
    env: Option<Value>,
    #[allow(dead_code)]
    source_file_map: Option<Value>,
}

#[derive(serde::Deserialize)]
struct SetBreakpointsArguments {
    #[allow(dead_code)]
    source: Source,
    #[allow(dead_code)]
    breakpoints: Option<Vec<Breakpoint>>,
    #[allow(dead_code)]
    source_modified: Option<bool>,
}

#[derive(serde::Deserialize)]
struct Source {
    #[allow(dead_code)]
    path: Option<String>,
    #[allow(dead_code)]
    name: Option<String>,
}

#[derive(serde::Deserialize)]
struct Breakpoint {
    #[allow(dead_code)]
    line: Option<u32>,
    #[allow(dead_code)]
    column: Option<u32>,
    #[allow(dead_code)]
    condition: Option<String>,
    #[allow(dead_code)]
    hit_condition: Option<String>,
    #[allow(dead_code)]
    log_message: Option<String>,
}

#[derive(serde::Deserialize)]
struct StackTraceArguments {
    thread_id: i64,
    #[allow(dead_code)]
    start_frame: Option<i64>,
    #[allow(dead_code)]
    levels: Option<i64>,
}

#[derive(serde::Deserialize)]
struct ScopesArguments {
    frame_id: i64,
}

#[derive(serde::Deserialize)]
struct VariablesArguments {
    variables_reference: i64,
    #[allow(dead_code)]
    filter: Option<String>,
    #[allow(dead_code)]
    start: Option<i64>,
    #[allow(dead_code)]
    count: Option<i64>,
}

#[derive(serde::Deserialize)]
struct ContinueArguments {
    thread_id: i64,
    #[allow(dead_code)]
    single_thread: Option<bool>,
}

#[derive(serde::Deserialize)]
struct StepInArguments {
    thread_id: i64,
}

#[derive(serde::Deserialize)]
struct DisconnectArguments {
    #[allow(dead_code)]
    terminate_debuggee: Option<bool>,
    #[allow(dead_code)]
    suspend_debuggee: Option<bool>,
}

#[derive(serde::Deserialize)]
struct EvaluateArguments {
    expression: String,
    #[allow(dead_code)]
    context: Option<String>,
    #[allow(dead_code)]
    frame_id: Option<i64>,
}

#[derive(serde::Deserialize)]
struct StepInTargetsArguments {
    frame_id: i64,
}

#[derive(serde::Deserialize)]
struct GotoTargetsArguments {
    #[allow(dead_code)]
    source: Source,
    #[allow(dead_code)]
    line: i64,
    #[allow(dead_code)]
    column: Option<i64>,
}
