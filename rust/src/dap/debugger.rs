//! DAP 调试器后端：将 DAP 请求翻译为 gdb/lldb MI 命令，管理被调试进程生命周期。
//!
//! 职责：
//! - launch / attach：启动或附加被调试进程
//! - setBreakpoints：在 ax 源码行号处设置断点（通过 #line 映射到 C 源码，再映射到二进制地址）
//! - continue / next / stepIn / stepOut / pause：执行控制
//! - threads / stackTrace / scopes / variables：状态查询
//! - disconnect：结束调试

use crate::dap::mi::MiClient;
use crate::dap::protocol::*;
use std::collections::HashMap;
use std::path::Path;

/// 调试器会话状态
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DebuggerState {
    /// 未初始化
    Uninitialized,
    /// 已准备好 launch/attach
    Prepared,
    /// 正在运行被调试进程
    Running,
    /// 被调试进程停止（断点/单步/暂停）
    Stopped,
    /// 已结束
    Terminated,
}

/// 单个断点记录
#[derive(Debug, Clone)]
struct BreakpointRecord {
    id: u64,
    source_path: String,
    line: u64,
    mi_number: Option<String>, // gdb 分配的断点编号
    verified: bool,
}

/// 调试器核心
pub struct Debugger {
    pub state: DebuggerState,
    pub mi: Option<MiClient>,
    pub exe_path: Option<String>,
    pub breakpoints: HashMap<u64, BreakpointRecord>, // DAP id -> record
    pub next_bp_id: u64,
    pub current_thread_id: u64,
    pub stopped_frame_id: u64,
    pub seq: u64,
    pub stop_reason: Option<String>,
    pub stop_thread_id: Option<u64>,
    pub stop_hit_bp_ids: Vec<u64>,
    pub output_tx: Option<std::sync::mpsc::Sender<String>>,
    /// 栈帧 ID → 该帧的局部变量列表（由 stack-info-locals 填充）
    pub frame_variables: HashMap<u64, Vec<Variable>>,
    /// 函数断点：名称 -> (DAP id, verified)
    pub function_breakpoints: HashMap<String, (u64, bool)>,
    pub next_func_bp_id: u64,
    /// 变量引用：variablesReference -> 变量表达式（用于 setVariable）
    pub var_refs: HashMap<u64, String>,
    /// 变量引用：variablesReference -> 子变量列表（用于变量子项展开，var-list-children）
    pub var_children: HashMap<u64, Vec<Variable>>,
    /// 变量引用 -> gdb 变量对象名（用于 disconnect 时的 -var-delete 清理）
    pub gdb_var_objects: HashMap<u64, String>,
    pub next_var_ref: u64,
    /// 栈帧 ID -> (源码路径, 行号)，供 stepInTargets 用于目标解析
    pub frame_locations: HashMap<u64, (String, u64)>,
}

impl Debugger {
    pub fn new() -> Self {
        Self {
            state: DebuggerState::Uninitialized,
            mi: None,
            exe_path: None,
            breakpoints: HashMap::new(),
            next_bp_id: 1,
            current_thread_id: 1,
            stopped_frame_id: 1,
            seq: 0,
            stop_reason: None,
            stop_thread_id: None,
            stop_hit_bp_ids: Vec::new(),
            output_tx: None,
            frame_variables: HashMap::new(),
            function_breakpoints: HashMap::new(),
            next_func_bp_id: 1,
            var_refs: HashMap::new(),
            var_children: HashMap::new(),
            gdb_var_objects: HashMap::new(),
            next_var_ref: 1,
            frame_locations: HashMap::new(),
        }
    }

    fn next_seq(&mut self) -> u64 {
        self.seq += 1;
        self.seq
    }

    // -----------------------------------------------------------------------
    // 生命周期
    // -----------------------------------------------------------------------

    /// 处理 initialize 请求
    pub fn handle_initialize(&mut self, _args: &InitializeRequestArgs) -> InitializeResponseBody {
        self.state = DebuggerState::Prepared;
        InitializeResponseBody::default()
    }

    /// 处理 launch 请求：启动被调试进程（通过 gdb MI）
    pub fn handle_launch(&mut self, args: &LaunchRequestArgs) -> Result<serde_json::Value, String> {
        let program = args
            .program
            .as_deref()
            .ok_or("launch 缺少 program")?;
        if !Path::new(program).exists() {
            return Err(format!("可执行文件不存在：{}", program));
        }

        // 启动 gdb MI 客户端
        let mut mi = MiClient::new("gdb").map_err(|e| format!("MI 客户端启动失败：{}", e))?;
        mi.exec_and_symbols(program)?;

        // 设置已注册的断点
        for bp in self.breakpoints.values() {
            if bp.mi_number.is_some() {
                // 已有 MI 编号，无需重复设置（gdb 会保留）
                continue;
            }
            let res = mi.break_insert(&bp.source_path, bp.line, None)?;
            if res.result_class == "done" {
                let _mi_num = res
                    .variables
                    .iter()
                    .find(|(k, _)| k == "bkpt")
                    .map(|(_, v)| v.to_string());
                let _ = _mi_num;
            }
        }

        // 设置已登记的函数断点
        for (func_name, (_bp_id, _verified)) in self.function_breakpoints.iter() {
            let _ = mi.break_insert_func(func_name);
        }
        self.function_breakpoints.clear();

        // 启动进程
        let args_vec = args.args.as_deref().unwrap_or(&[]);
        let _run_res = mi.exec_run(Some(args_vec))?;

        self.mi = Some(mi);
        self.exe_path = Some(program.to_string());
        self.state = DebuggerState::Running;
        self.stop_reason = Some("entry".to_string());
        self.stop_thread_id = Some(self.current_thread_id);

        // 返回线程信息（launch 后通常停止在入口）
        Ok(serde_json::json!({
            "allThreadsContinued": false,
            "body": null,
            "threadId": self.current_thread_id
        }))
    }

    /// 处理 attach 请求（预留：附加到已运行进程）
    pub fn handle_attach(&mut self, _args: &AttachRequestArgs) -> Result<serde_json::Value, String> {
        Err("attach 暂未实现，请使用 launch".to_string())
    }

    /// 处理 disconnect 请求：清理 gdb 变量对象后退出。
    pub fn handle_disconnect(&mut self, _args: &DisconnectRequestArgs) -> Result<serde_json::Value, String> {
        // 先清理所有通过 var-create 创建的 gdb 变量对象，避免资源泄漏
        if let Some(ref mut mi) = self.mi {
            let var_names: Vec<String> = self.gdb_var_objects.values().cloned().collect();
            for name in var_names {
                let _ = mi.var_delete(&name);
            }
            self.gdb_var_objects.clear();
        }

        if let Some(mut mi) = self.mi.take() {
            let _ = mi.gdb_exit();
        }
        self.state = DebuggerState::Terminated;
        Ok(serde_json::json!({}))
    }

    // -----------------------------------------------------------------------
    // 断点
    // -----------------------------------------------------------------------

    /// 处理 setBreakpoints 请求
    pub fn handle_set_breakpoints(
        &mut self,
        args: &SetBreakpointsRequestArgs,
    ) -> Result<SetBreakpointsResponseBody, String> {
        let default_source = Source::default();
        let source = args.source.as_ref().unwrap_or(&default_source);
        let source_path = source.path.as_deref().unwrap_or("").to_string();
        let requested = args.breakpoints.as_deref().unwrap_or(&[]);

        let mut result = Vec::new();

        for req_bp in requested {
            let bp_id = self.next_bp_id;
            self.next_bp_id += 1;

            // 如果 gdb MI 已可用，直接设置 MI 断点（支持条件）
            let mi_number = if let Some(ref mut mi) = self.mi {
                match mi.break_insert(&source_path, req_bp.line, req_bp.condition.as_deref()) {
                    Ok(res) if res.result_class == "done" => {
                        res.variables
                            .iter()
                            .find(|(k, _)| k == "bkpt")
                            .map(|(_, v)| v.to_string())
                    }
                    Ok(_) => None,
                    Err(_) => None,
                }
            } else {
                None
            };

            let verified = mi_number.is_some();
            let record = BreakpointRecord {
                id: bp_id,
                source_path: source_path.clone(),
                line: req_bp.line,
                mi_number: mi_number.clone(),
                verified,
            };
            self.breakpoints.insert(bp_id, record);

            result.push(Breakpoint {
                verified,
                line: req_bp.line,
                column: req_bp.column,
                id: Some(bp_id),
            });
        }

        Ok(SetBreakpointsResponseBody { breakpoints: result })
    }

    /// 处理 setFunctionBreakpoints 请求：按函数名设置断点。
    pub fn handle_function_breakpoints(
        &mut self,
        args: &SetFunctionBreakpointsRequestArgs,
    ) -> Result<SetFunctionBreakpointsResponseBody, String> {
        let requested = args.breakpoints.as_deref().unwrap_or(&[]);
        let mut result = Vec::new();

        for req_bp in requested {
            let bp_id = self.next_func_bp_id;
            self.next_func_bp_id += 1;

            let func_name = req_bp.name.as_deref().unwrap_or("");
            if func_name.is_empty() {
                result.push(FunctionBreakpointDto {
                    verified: Some(false),
                    id: Some(bp_id),
                });
                continue;
            }

            let verified = if let Some(ref mut mi) = self.mi {
                match mi.break_insert_func(func_name) {
                    Ok(res) if res.result_class == "done" => true,
                    _ => false,
                }
            } else {
                // gdb 尚未启动，先登记，launch 时再设置
                self.function_breakpoints.insert(func_name.to_string(), (bp_id, false));
                true
            };

            if verified {
                self.function_breakpoints.insert(func_name.to_string(), (bp_id, true));
            }

            result.push(FunctionBreakpointDto {
                verified: Some(verified),
                id: Some(bp_id),
            });
        }

        Ok(SetFunctionBreakpointsResponseBody { breakpoints: result })
    }

    // -----------------------------------------------------------------------
    // 执行控制
    // -----------------------------------------------------------------------

    /// 处理 configurationDone 请求：开始运行（或继续）
    pub fn handle_configuration_done(&mut self) -> Result<serde_json::Value, String> {
        if self.state == DebuggerState::Prepared {
            // 首次配置完成，启动进程（需要在 launch 中已设置 exe）
            // 这里简化：launch 已启动，配置完成后继续
            self.state = DebuggerState::Running;
        }
        Ok(serde_json::json!({}))
    }

    /// 处理 continue 请求
    pub fn handle_continue(&mut self, args: &ContinueRequestArgs) -> Result<serde_json::Value, String> {
        if let Some(ref mut mi) = self.mi {
            let res = mi.exec_continue()?;
            self.state = DebuggerState::Running;
            // 解析停止原因
            if let Some(reason) = self.parse_stop_reason(&res) {
                self.stop_reason = Some(reason);
                self.state = DebuggerState::Stopped;
            }
            Ok(serde_json::json!({
                "allThreadsContinued": true,
                "threadId": args.threadId
            }))
        } else {
            Err("未启动调试会话".to_string())
        }
    }

    /// 处理 next 请求（单步过）
    pub fn handle_next(&mut self, args: &NextRequestArgs) -> Result<serde_json::Value, String> {
        if let Some(ref mut mi) = self.mi {
            let res = mi.exec_next()?;
            self.state = DebuggerState::Running;
            if let Some(reason) = self.parse_stop_reason(&res) {
                self.stop_reason = Some(reason);
                self.state = DebuggerState::Stopped;
            }
            Ok(serde_json::json!({
                "allThreadsContinued": true,
                "threadId": args.threadId
            }))
        } else {
            Err("未启动调试会话".to_string())
        }
    }

    /// 处理 stepIn 请求（单步进入）
    pub fn handle_step_in(&mut self, args: &StepInRequestArgs) -> Result<serde_json::Value, String> {
        if let Some(ref mut mi) = self.mi {
            let res = mi.exec_step()?;
            self.state = DebuggerState::Running;
            if let Some(reason) = self.parse_stop_reason(&res) {
                self.stop_reason = Some(reason);
                self.state = DebuggerState::Stopped;
            }
            Ok(serde_json::json!({
                "allThreadsContinued": true,
                "threadId": args.threadId
            }))
        } else {
            Err("未启动调试会话".to_string())
        }
    }

    /// 处理 stepOut 请求（单步退出）
    pub fn handle_step_out(&mut self, args: &StepOutRequestArgs) -> Result<serde_json::Value, String> {
        if let Some(ref mut mi) = self.mi {
            let res = mi.exec_finish()?;
            self.state = DebuggerState::Running;
            if let Some(reason) = self.parse_stop_reason(&res) {
                self.stop_reason = Some(reason);
                self.state = DebuggerState::Stopped;
            }
            Ok(serde_json::json!({
                "allThreadsContinued": true,
                "threadId": args.threadId
            }))
        } else {
            Err("未启动调试会话".to_string())
        }
    }

    /// 处理 pause 请求
    pub fn handle_pause(&mut self, args: &PauseRequestArgs) -> Result<serde_json::Value, String> {
        if let Some(ref mut mi) = self.mi {
            let _ = mi.exec_interrupt()?;
            self.state = DebuggerState::Stopped;
            self.stop_reason = Some("pause".to_string());
            self.stop_thread_id = Some(args.threadId);
            Ok(serde_json::json!({
                "allThreadsStopped": true,
                "threadId": args.threadId
            }))
        } else {
            Err("未启动调试会话".to_string())
        }
    }

    /// 从 MI 响应中解析停止原因
    fn parse_stop_reason(&self, _res: &crate::dap::mi::MiResult) -> Option<String> {
        // 检查异步事件中的停止信息
        if let Some(event) = self.mi.as_ref().and_then(|m| m.poll_event()) {
            if event.event_class == "stopped" {
                let reason = event
                    .variables
                    .iter()
                    .find(|(k, _)| k == "reason")
                    .map(|(_, v)| v.clone())
                    .unwrap_or_else(|| "breakpoint".to_string());
                return Some(reason);
            }
        }
        None
    }

    // -----------------------------------------------------------------------
    // 状态查询
    // -----------------------------------------------------------------------

    /// 处理 threads 请求
    pub fn handle_threads(&mut self) -> ThreadsResponseBody {
        ThreadsResponseBody {
            threads: vec![Thread {
                id: self.current_thread_id,
                name: "thread 1".to_string(),
            }],
        }
    }

    /// 处理 stackTrace 请求
    pub fn handle_stack_trace(&mut self, _args: &StackTraceRequestArgs) -> StackTraceResponseBody {
        if self.state != DebuggerState::Stopped {
            return StackTraceResponseBody {
                stackFrames: vec![],
                totalFrames: Some(0),
            };
        }

        // 分两步获取 MI 数据，避免 self.mi 的可变借用与 self 的不可变借用冲突
        let frames_result: Option<crate::dap::mi::MiResult> =
            if let Some(ref mut mi) = self.mi { mi.stack_info_frames().ok() } else { None };
        // mi 借用已释放

        let frames = match frames_result {
            Some(res) => self.parse_stack_frames(&res),
            None => vec![],
        };

        // 填充帧位置映射，供 stepInTargets 用于目标解析
        for frame in &frames {
            if let Some(ref source) = frame.source {
                if let Some(ref path) = source.path {
                    if let Some(line) = frame.line {
                        self.frame_locations.insert(frame.id, (path.clone(), line));
                    }
                }
            }
        }

        let locals_opt: Option<crate::dap::mi::MiResult> =
            if let Some(ref mut mi) = self.mi { mi.stack_info_locals().ok() } else { None };
        // mi 借用已释放

        if let Some(locals_res) = locals_opt {
            self.cache_frame_locals(&locals_res);
        }

        let n = frames.len() as u64;
        StackTraceResponseBody {
            stackFrames: frames,
            totalFrames: Some(n),
        }
    }

    /// 解析 MI stack-info-frames 响应
    fn parse_stack_frames(&self, res: &crate::dap::mi::MiResult) -> Vec<StackFrame> {
        let raw = &res.raw;
        let mut frames: Vec<StackFrame> = Vec::new();

        // 找到 "stack={" 的位置
        let stack_marker = "stack={";
        let stack_start = match raw.find(stack_marker) {
            Some(p) => p + stack_marker.len(),
            None => return vec![self.placeholder_frame()],
        };

        // 逐个解析 frame={...} 对象（需处理嵌套的 {}，如 args=[{...}]）
        let mut pos = stack_start;
        let mut frame_idx: u64 = 0;
        while pos < raw.len() {
            // 跳过非 { 字符
            if raw[pos..].chars().next() != Some('{') {
                pos += 1;
                continue;
            }

            // 查找 "frame=" 前缀
            let before = &raw[..pos];
            if !before.ends_with("frame=") {
                pos += 1;
                continue;
            }

            // 用花括号计数找到匹配的 }
            let mut depth = 0;
            let mut frame_end = pos;
            let mut in_string = false;
            let mut escaped = false;
            for (i, c) in raw[pos..].char_indices() {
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
                    '{' => depth += 1,
                    '}' => {
                        depth -= 1;
                        if depth == 0 {
                            frame_end = pos + i + 1;
                            break;
                        }
                    }
                    _ => {}
                }
            }

            if depth != 0 {
                break;
            }

            let frame_str = &raw[pos..frame_end];
            if let Some(frame) = self.parse_single_frame(frame_str, frame_idx) {
                frames.push(frame);
                frame_idx += 1;
            }

            pos = frame_end;
        }

        if frames.is_empty() {
            vec![self.placeholder_frame()]
        } else {
            frames
        }
    }

    /// 解析单个 frame={...} 对象，提取 level/func/addr。
    fn parse_single_frame(&self, frame_str: &str, index: u64) -> Option<StackFrame> {
        let level = self.extract_mi_str(frame_str, "level").and_then(|s| s.parse::<u64>().ok());
        let func = self.extract_mi_str(frame_str, "func").unwrap_or_else(|| format!("frame{}", index));
        let _addr = self.extract_mi_str(frame_str, "addr");

        let frame_id = self.stopped_frame_id + index;
        Some(StackFrame {
            id: frame_id,
            name: func,
            source: Some(Source {
                name: Some("main.ax".to_string()),
                path: None,
                sourceReference: None,
            }),
            line: level.map(|l| l + 1),
            column: Some(1),
        })
    }

    /// 从 MI 键值对中提取指定键的字符串值（如 func="main"）。
    fn extract_mi_str(&self, s: &str, key: &str) -> Option<String> {
        let pattern = format!("{}=", key);
        let mut pos = 0;
        while let Some(found) = s[pos..].find(&pattern) {
            let abs = pos + found + pattern.len();
            let rest = &s[abs..];
            if rest.starts_with('"') {
                let val = &rest[1..];
                let end = val.find('"')?;
                return Some(val[..end].to_string());
            }
            pos = abs + 1;
        }
        None
    }

    /// 返回占位栈帧（解析失败时的回退）。
    fn placeholder_frame(&self) -> StackFrame {
        StackFrame {
            id: self.stopped_frame_id,
            name: "main".to_string(),
            source: Some(Source {
                name: Some("main.ax".to_string()),
                path: None,
                sourceReference: None,
            }),
            line: Some(1),
            column: Some(1),
        }
    }

    /// 解析 MI stack-info-locals 响应，缓存到 frame_variables（key = 停止帧 ID）。
    /// 同时为每个变量创建 gdb 变量对象并获取子项，缓存到 var_children（用于变量子项展开）。
    /// MI 响应格式简例：^done,locals={name="x",value="1",type="int",name="y",value="2",type="float"}
    fn cache_frame_locals(&mut self, res: &crate::dap::mi::MiResult) {
        let mut vars: Vec<Variable> = Vec::new();
        let raw = &res.raw;

        // 简单扫描：查找 name="..." 和 value="..." 对
        let mut pos = 0;
        while let Some(name_start) = raw[pos..].find("name=\"") {
            let abs_name_start = pos + name_start + 6; // 跳过 name="
            let name_end = match raw[abs_name_start..].find('"') {
                Some(e) => abs_name_start + e,
                None => break,
            };
            let name = &raw[abs_name_start..name_end];

            // 在 name 之后查找 value="
            let after_name = &raw[name_end..];
            let value_start = match after_name.find("value=\"") {
                Some(v) => name_end + v + 7, // 跳过 value="
                None => {
                    pos = name_end + 1;
                    continue;
                }
            };
            let value_end = match raw[value_start..].find('"') {
                Some(e) => value_start + e,
                None => break,
            };
            let value = &raw[value_start..value_end];

            // 查找 type="
            let after_value = &raw[value_end..];
            let type_start = after_value.find("type=\"").map(|v| value_end + v + 6);
            let type_str = type_start.and_then(|ts| {
                raw[ts..].find('"').map(|e| &raw[ts..ts + e])
            });

            // 为每个变量分配 variablesReference（用于 setVariable）
            let var_ref = self.next_var_ref;
            self.next_var_ref += 1;
            self.var_refs.insert(var_ref, name.to_string());

            // 尝试创建 gdb 变量对象并获取子项（用于变量子项展开：struct/数组/指针等）
            let mut num_children: Option<u64> = None;
            if let Some(ref mut mi) = self.mi {
                let var_obj_name = format!("axv{}", var_ref);
                if let Ok(create_res) = mi.var_create(&var_obj_name, "*", name) {
                    // 从 var-create 响应中提取 gdb 变量对象名（如 name="1"）
                    if let Some(gdb_var_name) = create_res
                        .variables
                        .iter()
                        .find(|(k, _)| k == "name")
                        .map(|(_, v)| v.clone())
                    {
                        // 记录 gdb 变量对象名，用于 disconnect 时的 -var-delete 清理
                        self.gdb_var_objects.insert(var_ref, gdb_var_name.clone());
                        // 获取子项列表（-var-list-children --all-values <gdb_var>）
                        if let Ok(children_res) = mi.var_list_children(&gdb_var_name) {
                            if let Ok(children) = parse_var_list_children(&children_res) {
                                num_children = Some(children.len() as u64);
                                // 为每个子项分配 variablesReference 并缓存到 var_children
                                let mut child_vars: Vec<Variable> = Vec::new();
                                for child in children {
                                    let child_ref = self.next_var_ref;
                                    self.next_var_ref += 1;
                                    self.var_refs.insert(child_ref, child.name.clone());
                                    child_vars.push(Variable {
                                        name: child.name,
                                        value: child.value,
                                        type_: child.type_,
                                        variablesReference: if child.num_children.unwrap_or(0) > 0 {
                                            Some(child_ref)
                                        } else {
                                            None
                                        },
                                        indexedVariables: child.num_children,
                                        namedVariables: None,
                                    });
                                }
                                self.var_children.insert(var_ref, child_vars);
                            }
                        }
                    }
                }
            }

            vars.push(Variable {
                name: name.to_string(),
                value: Some(value.to_string()),
                type_: type_str.map(|s| s.to_string()),
                variablesReference: if num_children.unwrap_or(0) > 0 {
                    Some(var_ref)
                } else {
                    None
                },
                indexedVariables: num_children,
                namedVariables: None,
            });

            pos = value_end + 1;
        }

        self.frame_variables.insert(self.stopped_frame_id, vars);
    }

    /// 处理 scopes 请求：返回当前停止帧的作用域，variablesReference 指向帧 ID。
    pub fn handle_scopes(&mut self) -> ScopesResponseBody {
        let frame_id = self.stopped_frame_id;
        ScopesResponseBody {
            scopes: vec![Scope {
                name: "局部".to_string(),
                variablesReference: frame_id,
                expensive: Some(false),
            }],
        }
    }

    /// 处理 variables 请求：根据 variablesReference 返回变量列表。
    /// 优先从 var_children 返回子项（变量子项展开），否则回退到 frame_variables 的一级变量。
    pub fn handle_variables(&mut self, args: &VariablesRequestArgs) -> VariablesResponseBody {
        let ref_id = args.variablesReference;

        // 优先检查子项缓存（变量展开：struct/数组/指针等的子项）
        if let Some(children) = self.var_children.get(&ref_id) {
            let vars = children.clone();
            let start = args.start.unwrap_or(0) as usize;
            let count = args.count.map(|c| c as usize).unwrap_or(vars.len());
            let end = (start + count).min(vars.len());
            let page: Vec<Variable> = vars.get(start..end).unwrap_or(&[]).to_vec();
            return VariablesResponseBody { variables: page };
        }

        // 回退到帧局部变量
        let vars = self.frame_variables.get(&ref_id).cloned().unwrap_or_default();

        // 应用分页
        let start = args.start.unwrap_or(0) as usize;
        let count = args.count.map(|c| c as usize).unwrap_or(vars.len());
        let end = (start + count).min(vars.len());
        let page: Vec<Variable> = vars.get(start..end).unwrap_or(&[]).to_vec();

        VariablesResponseBody { variables: page }
    }

    /// 处理 evaluate 请求：求值表达式（gdb -data-evaluate-expression）。
    pub fn handle_evaluate(&mut self, args: &EvaluateRequestArgs) -> Result<EvaluateResponseBody, String> {
        if let Some(ref mut mi) = self.mi {
            let res = mi.data_evaluate_expression(&args.expression)?;
            if res.result_class != "done" {
                return Err(format!("表达式求值失败：{}", res.message.unwrap_or_default()));
            }

            // 从 MI 响应中提取 value 和 type
            let result = extract_quoted(&res.raw, "value=\"");
            let type_ = extract_quoted(&res.raw, "type=\"");

            Ok(EvaluateResponseBody {
                result,
                type_,
                variablesReference: None,
                indexedVariables: None,
                namedVariables: None,
            })
        } else {
            Err("调试会话未启动".to_string())
        }
    }

    /// 处理 completions 请求（DAP：代码补全，用于调试会话中的表达式补全等场景）。
    /// axlang 当前返回空补全列表（补全能力由 LSP 层提供，DAP 层预留接口）。
    pub fn handle_completions(
        &mut self,
        _args: &CompletionsRequestArgs,
    ) -> Result<CompletionsResponseBody, String> {
        Ok(CompletionsResponseBody {
            targets: vec![],
        })
    }

    /// 处理 breakpointLocations 请求（DAP：查找某行可设置断点的位置）。
    /// axlang 当前返回该行本身作为可设置断点位置（预留接口，后续可细化为语句起始行等）。
    pub fn handle_breakpoint_locations(
        &mut self,
        args: &BreakpointLocationsRequestArgs,
    ) -> Result<BreakpointLocationsResponseBody, String> {
        Ok(BreakpointLocationsResponseBody {
            breakpoints: vec![BreakpointLocation {
                line: args.line,
                column: args.column,
            }],
        })
    }

    /// 处理 stepInTargets 请求（DAP：返回给定栈帧可单步进入的目标）。
    /// 根据帧 ID 查找源码位置，读取该行源码，解析其中的函数调用作为单步进入目标。
    pub fn handle_step_in_targets(
        &mut self,
        args: &StepInTargetsRequestArgs,
    ) -> Result<StepInTargetsResponseBody, String> {
        let (path, line) = match self.frame_locations.get(&args.frameId) {
            Some(loc) => loc.clone(),
            None => return Ok(StepInTargetsResponseBody { targets: vec![] }),
        };

        let source_line = match read_source_line(&path, line) {
            Some(l) => l,
            None => return Ok(StepInTargetsResponseBody { targets: vec![] }),
        };

        let targets = extract_call_targets(&source_line)
            .into_iter()
            .enumerate()
            .map(|(i, name)| StepInTarget {
                id: args.frameId * 1000 + i as u64 + 1,
                label: Some(name),
            })
            .collect();

        Ok(StepInTargetsResponseBody { targets })
    }

    /// 处理 gotoTargets 请求（DAP：返回给定源位置可跳转的目标）。
    /// 读取指定行源码，若含函数定义则返回函数入口；同时始终返回当前位置本身作为跳转目标。
    pub fn handle_goto_targets(
        &mut self,
        args: &GotoTargetsRequestArgs,
    ) -> Result<GotoTargetsResponseBody, String> {
        let path = match args.source.as_ref().and_then(|s| s.path.as_deref()) {
            Some(p) => p.to_string(),
            None => return Ok(GotoTargetsResponseBody { targets: vec![] }),
        };

        let source_line = match read_source_line(&path, args.line) {
            Some(l) => l,
            None => return Ok(GotoTargetsResponseBody { targets: vec![] }),
        };

        let file_name = std::path::Path::new(&path)
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .to_string();

        let mut targets: Vec<GotoTarget> = Vec::new();

        // 若该行包含函数定义，返回函数入口作为跳转目标
        if let Some(func_name) = extract_func_def(&source_line) {
            targets.push(GotoTarget {
                id: args.line,
                label: Some(format!("函数定义：{}", func_name)),
                source: Some(Source {
                    name: Some(file_name.clone()),
                    path: Some(path.clone()),
                    sourceReference: None,
                }),
                line: Some(args.line),
                column: args.column,
            });
        }

        // 始终返回当前位置本身作为跳转目标
        targets.push(GotoTarget {
            id: args.line * 1000 + 1,
            label: Some(format!("第 {} 行", args.line)),
            source: Some(Source {
                name: Some(file_name),
                path: Some(path),
                sourceReference: None,
            }),
            line: Some(args.line),
            column: args.column,
        });

        Ok(GotoTargetsResponseBody { targets })
    }

    /// 处理 setVariable 请求：修改变量值。
    pub fn handle_set_variable(
        &mut self,
        args: &SetVariableRequestArgs,
    ) -> Result<SetVariableResponseBody, String> {
        // 根据 variablesReference 查找变量名
        let var_name = self.var_refs.get(&args.variablesReference).cloned();
        let var_name = match var_name {
            Some(n) => n,
            None => return Err(format!("未知的 variablesReference: {}", args.variablesReference)),
        };

        let new_value = args.value.as_deref().unwrap_or("");
        if let Some(ref mut mi) = self.mi {
            let _ = mi.exec_assign(&var_name, new_value)?;
        }

        // 重新读取该帧的局部变量，以获取更新后的值
        if let Some(ref mut mi) = self.mi {
            if let Ok(locals_res) = mi.stack_info_locals() {
                self.cache_frame_locals(&locals_res);
            }
        }

        Ok(SetVariableResponseBody {
            value: Some(new_value.to_string()),
            type_: None,
            variablesReference: None,
            indexedVariables: None,
            namedVariables: None,
        })
    }

    /// 处理 setExceptionBreakpoints 请求：设置异常断点过滤器。
    pub fn handle_set_exception_breakpoints(
        &mut self,
        _args: &SetExceptionBreakpointsRequestArgs,
    ) -> Result<SetExceptionBreakpointsResponseBody, String> {
        // 当前 axlang 运行时未集成异常断点机制，预留接口
        Ok(SetExceptionBreakpointsResponseBody {})
    }

    // -----------------------------------------------------------------------
    // 事件生成
    // -----------------------------------------------------------------------

    /// 生成 initialized 事件
    pub fn initialized_event(&mut self) -> Event {
        Event::new(self.next_seq(), "initialized", None)
    }

    /// 生成 stopped 事件
    pub fn stopped_event(&mut self) -> Event {
        Event::new(
            self.next_seq(),
            "stopped",
            Some(serde_json::json!({
                "reason": self.stop_reason.as_deref().unwrap_or("breakpoint"),
                "threadId": self.stop_thread_id.unwrap_or(self.current_thread_id),
                "allThreadsStopped": true,
                "hitBreakpointIds": self.stop_hit_bp_ids
            })),
        )
    }

    /// 生成 continued 事件
    pub fn continued_event(&mut self, thread_id: u64) -> Event {
        Event::new(
            self.next_seq(),
            "continued",
            Some(serde_json::json!({
                "threadId": thread_id,
                "allThreadsContinued": true
            })),
        )
    }

    /// 生成 terminated 事件
    pub fn terminated_event(&mut self) -> Event {
        Event::new(self.next_seq(), "terminated", None)
    }

    /// 生成 output 事件
    pub fn output_event(category: &str, output: &str) -> Event {
        Event::new(
            0,
            "output",
            Some(serde_json::json!({
                "category": category,
                "output": output
            })),
        )
    }
}

impl Default for Debugger {
    fn default() -> Self {
        Self::new()
    }
}

/// -var-list-children --all-values 解析出的单个子变量
#[derive(Debug, Clone)]
struct ChildVar {
    name: String,
    value: Option<String>,
    type_: Option<String>,
    num_children: Option<u64>,
}

/// 从原始字符串中提取 marker 之后的双引号字符串值（如 name="x" → "x"）。
fn extract_quoted(raw: &str, marker: &str) -> Option<String> {
    let start = raw.find(marker)? + marker.len();
    let end = raw[start..].find('"')?;
    Some(raw[start..start + end].to_string())
}

/// 解析 gdb MI `-var-list-children --all-values <var>` 的响应。
/// 响应格式简例：
///   ^done,children=[child={name="a",value="1",type="int",numchild="0"},child={name="b",value="2",type="int",numchild="1"}]
fn parse_var_list_children(res: &crate::dap::mi::MiResult) -> Result<Vec<ChildVar>, String> {
    let raw = &res.raw;

    // 找到 children=[ 的位置
    let marker = "children=[";
    let start = match raw.find(marker) {
        Some(p) => p + marker.len(),
        None => return Ok(vec![]),
    };

    let mut children: Vec<ChildVar> = Vec::new();
    let mut pos = start;

    while pos < raw.len() {
        // 找到下一个 child={
        if let Some(child_start_rel) = raw[pos..].find("child={") {
            let abs_child_start = pos + child_start_rel + 7; // 跳过 child={
            // 用花括号计数找到匹配的 }（需处理字符串内的 { }）
            let mut depth = 1;
            let mut in_string = false;
            let mut escaped = false;
            let mut child_end = abs_child_start;
            for (i, c) in raw[abs_child_start..].char_indices() {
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
                    '{' => depth += 1,
                    '}' => {
                        depth -= 1;
                        if depth == 0 {
                            child_end = abs_child_start + i + 1;
                            break;
                        }
                    }
                    _ => {}
                }
            }

            let child_raw = &raw[abs_child_start..child_end];
            let child = ChildVar {
                name: extract_quoted(child_raw, "name=\"").unwrap_or_default(),
                value: extract_quoted(child_raw, "value=\""),
                type_: extract_quoted(child_raw, "type=\""),
                num_children: extract_quoted(child_raw, "numchild=\"")
                    .and_then(|s| s.parse::<u64>().ok()),
            };
            children.push(child);
            pos = child_end;
        } else {
            break;
        }
    }

    Ok(children)
}

/// 读取源码文件的指定行（1-based 行号）。
fn read_source_line(path: &str, line: u64) -> Option<String> {
    use std::fs::File;
    use std::io::{BufRead, BufReader};

    let file = File::open(path).ok()?;
    let reader = BufReader::new(file);
    for (i, l) in reader.lines().enumerate() {
        let ok_line = l.ok()?;
        if (i as u64) + 1 == line {
            return Some(ok_line);
        }
    }
    None
}

/// 从源码行中提取函数调用目标（如 `foo(a, b)` → `foo`，`obj.method(...)` → `method`）。
/// 跳过字符串字面量、字符字面量和行注释。
fn extract_call_targets(line: &str) -> Vec<String> {
    let mut targets: Vec<String> = Vec::new();
    let bytes = line.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i].is_ascii_whitespace() {
            i += 1;
            continue;
        }
        // 跳过字符串字面量
        if bytes[i] == b'"' {
            i += 1;
            while i < bytes.len() && bytes[i] != b'"' {
                if bytes[i] == b'\\' {
                    i += 2;
                    continue;
                }
                i += 1;
            }
            i += 1;
            continue;
        }
        // 跳过字符字面量
        if bytes[i] == b'\'' {
            i += 1;
            while i < bytes.len() && bytes[i] != b'\'' {
                if bytes[i] == b'\\' {
                    i += 2;
                    continue;
                }
                i += 1;
            }
            i += 1;
            continue;
        }
        // 跳过行注释
        if i + 1 < bytes.len() && bytes[i] == b'/' && bytes[i + 1] == b'/' {
            break;
        }
        // 读取标识符
        if bytes[i].is_ascii_alphabetic() || bytes[i] == b'_' {
            let start = i;
            while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            let ident = &line[start..i];
            // 跳过空白
            while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            // 如果后面是 `(`，说明是函数调用
            if i < bytes.len() && bytes[i] == b'(' {
                targets.push(ident.to_string());
            }
        } else {
            i += 1;
        }
    }
    targets
}

/// 从源码行中提取函数定义名（如 `func foo(...)` → `foo`）。
fn extract_func_def(line: &str) -> Option<String> {
    let pos = line.find("func")?;
    let after = &line[pos + 4..];
    let trimmed = after.trim_start();
    if trimmed.is_empty() {
        return None;
    }
    let ident_end = trimmed
        .char_indices()
        .find(|(_, c)| !c.is_alphanumeric() && *c != '_')?;
    Some(trimmed[..ident_end.0].to_string())
}
