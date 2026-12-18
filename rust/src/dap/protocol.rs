//! DAP (Debug Adapter Protocol) 报文类型。
//!
//! 参考：https://microsoft.github.io/debug-adapter-protocol/
//! 所有结构体均可 serde_json 序列化/反序列化，用于 stdio JSON-RPC 传输。

use serde::{Deserialize, Serialize};

// ============================================================================
// 顶层 JSON-RPC 信封
// ============================================================================

/// 客户端 → 服务器的请求或通知
#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "type", content = "body")]
pub enum ClientMessage {
    #[serde(rename = "request")]
    Request(Request),
}

/// 服务器 → 客户端的响应或事件
#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "type", content = "body")]
pub enum ServerMessage {
    #[serde(rename = "response")]
    Response(Response),
    #[serde(rename = "event")]
    Event(Event),
}

/// JSON-RPC 请求封装
#[derive(Debug, Serialize, Deserialize)]
pub struct Request {
    pub seq: u64,
    #[serde(rename = "type")]
    pub r#type: String, // 永远是 "request"
    pub command: String,
    pub arguments: serde_json::Value,
}

/// JSON-RPC 响应封装
#[derive(Debug, Serialize, Deserialize)]
pub struct Response {
    pub seq: u64,
    #[serde(rename = "type")]
    pub r#type: String, // 永远是 "response"
    pub request_seq: u64,
    pub success: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub body: Option<serde_json::Value>,
}

/// DAP 事件封装
#[derive(Debug, Serialize, Deserialize)]
pub struct Event {
    pub seq: u64,
    #[serde(rename = "type")]
    pub r#type: String, // 永远是 "event"
    pub event: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub body: Option<serde_json::Value>,
}

// ============================================================================
// 通用类型
// ============================================================================

/// 源码位置（1-based 行/列）
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct Source {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sourceReference: Option<u64>,
}

/// 断点位置
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SourceBreakpoint {
    pub line: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub column: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub condition: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hitCondition: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub logMessage: Option<String>,
}

/// 实际设置的断点
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Breakpoint {
    pub verified: bool,
    pub line: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub column: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<u64>,
}

/// 函数断点请求
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FunctionBreakpoint {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub condition: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hitCondition: Option<String>,
}

/// 函数断点实际设置结果
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FunctionBreakpointDto {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub verified: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<u64>,
}

/// 线程
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Thread {
    pub id: u64,
    pub name: String,
}

/// 栈帧
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StackFrame {
    pub id: u64,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<Source>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub line: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub column: Option<u64>,
}

/// 变量
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Variable {
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub type_: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub variablesReference: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub indexedVariables: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub namedVariables: Option<u64>,
}

/// 作用域
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Scope {
    pub name: String,
    pub variablesReference: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expensive: Option<bool>,
}

// ============================================================================
// 请求参数与响应体
// ============================================================================

/// initialize 请求参数
#[derive(Debug, Default, Deserialize)]
pub struct InitializeRequestArgs {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub clientID: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub clientName: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub adapterID: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pathFormat: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub linesStartAt1: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub columnsStartAt1: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub supportsVariableType: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub supportsVariablePaging: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub supportsRunInTerminalRequest: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub locale: Option<String>,
}

/// initialize 响应体（服务器能力）
#[derive(Debug, Serialize)]
pub struct InitializeResponseBody {
    #[serde(rename = "supportsConfigurationDoneRequest")]
    pub supports_configuration_done_request: bool,
    #[serde(rename = "supportsFunctionBreakpoints")]
    pub supports_function_breakpoints: bool,
    #[serde(rename = "supportsConditionalBreakpoints")]
    pub supports_conditional_breakpoints: bool,
    #[serde(rename = "supportsBreakpointLocationsRequest")]
    pub supports_breakpoint_locations_request: bool,
    #[serde(rename = "supportsStackTraceRequest")]
    pub supports_stack_trace_request: bool,
    #[serde(rename = "supportsScopesRequest")]
    pub supports_scopes_request: bool,
    #[serde(rename = "supportsVariablesRequest")]
    pub supports_variables_request: bool,
    #[serde(rename = "supportsStepInTargetsRequest")]
    pub supports_step_in_targets_request: bool,
    #[serde(rename = "supportsGotoTargetsRequest")]
    pub supports_goto_targets_request: bool,
    pub supports_completions_request: bool,
    #[serde(rename = "supportsModulesRequest")]
    pub supports_modules_request: bool,
    #[serde(rename = "supportsTerminateDebuggee")]
    pub supports_terminate_debuggee: bool,
    #[serde(rename = "supportsDelayedStackTraceParsing")]
    pub supports_delayed_stack_trace_parsing: bool,
    #[serde(rename = "supportsTerminateThreadsRequest")]
    pub supports_terminate_threads_request: bool,
    #[serde(rename = "supportsSetVariable")]
    pub supports_set_variable: bool,
    #[serde(rename = "supportsEvaluate")]
    pub supports_evaluate: bool,
    #[serde(rename = "supportsStepBack")]
    pub supports_step_back: bool,
    #[serde(rename = "supportsRestartFrame")]
    pub supports_restart_frame: bool,
    #[serde(rename = "exceptionBreakpointFilters")]
    pub exception_breakpoint_filters: Vec<serde_json::Value>,
}

impl Default for InitializeResponseBody {
    fn default() -> Self {
        Self {
            supports_configuration_done_request: true,
            supports_function_breakpoints: true,
            supports_conditional_breakpoints: true,
            supports_breakpoint_locations_request: true,
            supports_stack_trace_request: true,
            supports_scopes_request: true,
            supports_variables_request: true,
            supports_step_in_targets_request: true,
            supports_completions_request: true,
            supports_modules_request: false,
            supports_terminate_debuggee: true,
            supports_delayed_stack_trace_parsing: false,
            supports_terminate_threads_request: false,
            supports_set_variable: true,
            supports_evaluate: true,
            supports_step_back: false,
            supports_restart_frame: false,
            supports_goto_targets_request: true,
            exception_breakpoint_filters: vec![
                serde_json::json!({
                    "filter": "all",
                    "label": "所有异常",
                    "supportsCondition": true
                })
            ],
        }
    }
}

/// completions 请求参数（DAP：代码补全，用于调试会话中的表达式补全等场景）
#[derive(Debug, Default, Deserialize)]
pub struct CompletionsRequestArgs {
    pub text: String,
    pub column: u64,
    pub line: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub frameId: Option<u64>,
}

/// 补全项
#[derive(Debug, Serialize)]
pub struct CompletionItem {
    pub label: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub insertText: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub type_: Option<String>,
}

/// completions 响应体
#[derive(Debug, Serialize)]
pub struct CompletionsResponseBody {
    pub targets: Vec<CompletionItem>,
}

/// breakpointLocations 请求参数（DAP：查找某行可设置断点的位置）
#[derive(Debug, Default, Deserialize)]
pub struct BreakpointLocationsRequestArgs {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<Source>,
    pub line: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub column: Option<u64>,
}

/// 断点位置
#[derive(Debug, Serialize)]
pub struct BreakpointLocation {
    pub line: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub column: Option<u64>,
}

/// breakpointLocations 响应体
#[derive(Debug, Serialize)]
pub struct BreakpointLocationsResponseBody {
    pub breakpoints: Vec<BreakpointLocation>,
}

/// stepInTargets 请求参数（DAP：查找给定栈帧可单步进入的目标）。
#[derive(Debug, Default, Deserialize)]
pub struct StepInTargetsRequestArgs {
    pub frameId: u64,
}

/// 单步进入目标。
#[derive(Debug, Serialize)]
pub struct StepInTarget {
    pub id: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

/// stepInTargets 响应体。
#[derive(Debug, Serialize)]
pub struct StepInTargetsResponseBody {
    pub targets: Vec<StepInTarget>,
}

/// gotoTargets 请求参数（DAP：查找给定源位置可跳转的目标）。
#[derive(Debug, Default, Deserialize)]
pub struct GotoTargetsRequestArgs {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<Source>,
    pub line: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub column: Option<u64>,
}

/// 跳转目标。
#[derive(Debug, Serialize)]
pub struct GotoTarget {
    pub id: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<Source>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub line: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub column: Option<u64>,
}

/// gotoTargets 响应体。
#[derive(Debug, Serialize)]
pub struct GotoTargetsResponseBody {
    pub targets: Vec<GotoTarget>,
}

/// launch 请求参数
#[derive(Debug, Default, Deserialize)]
pub struct LaunchRequestArgs {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub program: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub args: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stopOnEntry: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub env: Option<serde_json::Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sourceFileMap: Option<serde_json::Value>,
}

/// attach 请求参数
#[derive(Debug, Default, Deserialize)]
pub struct AttachRequestArgs {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub processId: Option<u64>,
}

/// setBreakpoints 请求参数
#[derive(Debug, Default, Deserialize)]
pub struct SetBreakpointsRequestArgs {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<Source>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub breakpoints: Option<Vec<SourceBreakpoint>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lines: Option<Vec<u64>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sourceModified: Option<bool>,
}

/// setBreakpoints 响应体
#[derive(Debug, Serialize)]
pub struct SetBreakpointsResponseBody {
    pub breakpoints: Vec<Breakpoint>,
}

/// setFunctionBreakpoints 请求参数
#[derive(Debug, Default, Deserialize)]
pub struct SetFunctionBreakpointsRequestArgs {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub breakpoints: Option<Vec<FunctionBreakpoint>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub filterOptions: Option<Vec<serde_json::Value>>,
}

/// setFunctionBreakpoints 响应体
#[derive(Debug, Serialize)]
pub struct SetFunctionBreakpointsResponseBody {
    pub breakpoints: Vec<FunctionBreakpointDto>,
}

/// configurationDone 请求（无参数）

/// setVariable 请求参数
#[derive(Debug, Default, Deserialize)]
pub struct SetVariableRequestArgs {
    pub variablesReference: u64,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub frameId: Option<u64>,
}

/// setVariable 响应体
#[derive(Debug, Serialize)]
pub struct SetVariableResponseBody {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub type_: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub variablesReference: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub indexedVariables: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub namedVariables: Option<u64>,
}

/// setExceptionBreakpoints 请求参数
#[derive(Debug, Default, Deserialize)]
pub struct SetExceptionBreakpointsRequestArgs {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub filters: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub filterOptions: Option<Vec<serde_json::Value>>,
}

/// setExceptionBreakpoints 响应体
#[derive(Debug, Serialize)]
pub struct SetExceptionBreakpointsResponseBody {}

/// configurationDone 请求（无参数）

/// threads 响应体
#[derive(Debug, Serialize)]
pub struct ThreadsResponseBody {
    pub threads: Vec<Thread>,
}

/// stackTrace 请求参数
#[derive(Debug, Default, Deserialize)]
pub struct StackTraceRequestArgs {
    pub threadId: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub startFrame: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub levels: Option<u64>,
}

/// stackTrace 响应体
#[derive(Debug, Serialize)]
pub struct StackTraceResponseBody {
    pub stackFrames: Vec<StackFrame>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub totalFrames: Option<u64>,
}

/// scopes 请求参数
#[derive(Debug, Default, Deserialize)]
pub struct ScopesRequestArgs {
    pub frameId: u64,
}

/// scopes 响应体
#[derive(Debug, Serialize)]
pub struct ScopesResponseBody {
    pub scopes: Vec<Scope>,
}

/// variables 请求参数
#[derive(Debug, Default, Deserialize)]
pub struct VariablesRequestArgs {
    pub variablesReference: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub filter: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub start: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub count: Option<u64>,
}

/// variables 响应体
#[derive(Debug, Serialize)]
pub struct VariablesResponseBody {
    pub variables: Vec<Variable>,
}

/// evaluate 请求参数
#[derive(Debug, Default, Deserialize)]
pub struct EvaluateRequestArgs {
    pub expression: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub frameId: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub context: Option<String>, // "repl" | "hover" | "watch" | "variableResultPreview"
}

/// evaluate 响应体
#[derive(Debug, Serialize)]
pub struct EvaluateResponseBody {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub type_: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub variablesReference: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub indexedVariables: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub namedVariables: Option<u64>,
}

/// continue 请求参数
#[derive(Debug, Default, Deserialize)]
pub struct ContinueRequestArgs {
    pub threadId: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub singleThread: Option<bool>,
}

/// next 请求参数
#[derive(Debug, Default, Deserialize)]
pub struct NextRequestArgs {
    pub threadId: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub singleThread: Option<bool>,
}

/// stepIn 请求参数
#[derive(Debug, Default, Deserialize)]
pub struct StepInRequestArgs {
    pub threadId: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub singleThread: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub targetId: Option<u64>,
}

/// stepOut 请求参数
#[derive(Debug, Default, Deserialize)]
pub struct StepOutRequestArgs {
    pub threadId: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub singleThread: Option<bool>,
}

/// pause 请求参数
#[derive(Debug, Default, Deserialize)]
pub struct PauseRequestArgs {
    pub threadId: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub allThreads: Option<bool>,
}

/// disconnect 请求参数
#[derive(Debug, Default, Deserialize)]
pub struct DisconnectRequestArgs {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub terminateDebuggee: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub suspend: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub restart: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub arguments: Option<serde_json::Value>,
}

// ============================================================================
// 事件体
// ============================================================================

/// initialized 事件体
#[derive(Debug, Serialize)]
pub struct InitializedEventBody {}

/// thread 事件体
#[derive(Debug, Serialize)]
pub struct ThreadEventBody {
    #[serde(rename = "reason")]
    pub reason: String,
    pub thread: Thread,
}

/// stopped 事件体
#[derive(Debug, Serialize)]
pub struct StoppedEventBody {
    #[serde(rename = "reason")]
    pub reason: String, // "breakpoint" | "step" | "pause" | "entry" | "exception"
    #[serde(skip_serializing_if = "Option::is_none")]
    pub threadId: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub allThreadsStopped: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hitBreakpointIds: Option<Vec<u64>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
}

/// continued 事件体
#[derive(Debug, Serialize)]
pub struct ContinuedEventBody {
    pub threadId: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub allThreadsContinued: Option<bool>,
}

/// terminated 事件体
#[derive(Debug, Serialize)]
pub struct TerminatedEventBody {}

/// output 事件体
#[derive(Debug, Serialize)]
pub struct OutputEventBody {
    #[serde(rename = "category")]
    pub category: String, // "console" | "stdout" | "stderr" | "telemetry"
    pub output: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<Source>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub line: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub column: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub body: Option<serde_json::Value>,
}

// ============================================================================
// 辅助构造函数
// ============================================================================

impl Request {
    pub fn new(seq: u64, command: &str, arguments: serde_json::Value) -> Self {
        Self {
            seq,
            r#type: "request".to_string(),
            command: command.to_string(),
            arguments,
        }
    }
}

impl Response {
    pub fn success(seq: u64, request_seq: u64, command: Option<&str>, body: Option<serde_json::Value>) -> Self {
        Self {
            seq,
            r#type: "response".to_string(),
            request_seq,
            success: true,
            command: command.map(|s| s.to_string()),
            message: None,
            body,
        }
    }

    pub fn error(seq: u64, request_seq: u64, command: Option<&str>, message: &str) -> Self {
        Self {
            seq,
            r#type: "response".to_string(),
            request_seq,
            success: false,
            command: command.map(|s| s.to_string()),
            message: Some(message.to_string()),
            body: None,
        }
    }
}

impl Event {
    pub fn new(seq: u64, event: &str, body: Option<serde_json::Value>) -> Self {
        Self {
            seq,
            r#type: "event".to_string(),
            event: event.to_string(),
            body,
        }
    }
}

impl Default for ServerMessage {
    fn default() -> Self {
        ServerMessage::Event(Event::new(0, "terminated", None))
    }
}
