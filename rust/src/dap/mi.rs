//! gdb/lldb MI (Machine Interface) 客户端。
//!
//! 通过子进程启动 `gdb --interpreter=mi2`（或 `lldb --mi`），发送 MI 命令、
//! 解析 MI 响应/事件，为 DAP 服务器提供底层进程控制能力。
//!
//! MI 是 gdb/lldb 的机器可读接口，每条命令带 token，响应以 `^done` / `^error` /
//! `*` (异步事件) 结尾，适合从 Rust 程序驱动。

use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc;
use std::thread;

/// MI 响应结果记录
#[derive(Debug, Clone)]
pub struct MiResult {
    pub token: Option<String>,
    pub result_class: String, // "done" | "running" | "connected" | "error" | "exit"
    pub message: Option<String>,
    pub variables: Vec<(String, String)>, // (name, value) 元组
    pub raw: String,
}

/// MI 异步事件（来自 gdb 的未请求通知）
#[derive(Debug, Clone)]
pub struct MiEvent {
    pub event_class: String, // "stopped" | "continued" | "exited" | "breakpoint-created" 等
    pub variables: Vec<(String, String)>,
    pub raw: String,
}

/// MI 客户端：管理与 gdb/lldb 的 stdio 通信
pub struct MiClient {
    child: Option<Child>,
    stdin: Option<ChildStdin>,
    reader: Option<BufReader<std::process::ChildStdout>>,
    next_token: u64,
    event_rx: Option<mpsc::Receiver<MiEvent>>,
}

impl MiClient {
    /// 启动 gdb/lldb MI 子进程
    pub fn new(gdb_path: &str) -> Result<Self, String> {
        let mut child = Command::new(gdb_path)
            .arg("--interpreter=mi2")
            .arg("--quiet")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("启动 {} 失败：{}", gdb_path, e))?;

        let stdin = child.stdin.take().ok_or_else(|| "无法获取 gdb stdin".to_string())?;
        let stdout = child.stdout.take().ok_or_else(|| "无法获取 gdb stdout".to_string())?;
        let reader = BufReader::new(stdout);

        // 启动后台线程读取异步事件
        let (tx, rx) = mpsc::channel();
        let mut event_reader = BufReader::new(
            child.stderr.take().ok_or_else(|| "无法获取 gdb stderr".to_string())?,
        );
        let reader_clone = event_reader;
        thread::spawn(move || {
            Self::read_events(reader_clone, tx);
        });

        Ok(Self {
            child: Some(child),
            stdin: Some(stdin),
            reader: Some(reader),
            next_token: 1,
            event_rx: Some(rx),
        })
    }

    /// 后台读取异步事件（从 stderr）
    fn read_events(mut reader: BufReader<std::process::ChildStderr>, tx: mpsc::Sender<MiEvent>) {
        let mut line = String::new();
        loop {
            line.clear();
            match reader.read_line(&mut line) {
                Ok(0) => break, // EOF
                Ok(_) => {
                    let trimmed = line.trim();
                    if trimmed.is_empty() {
                        continue;
                    }
                    if let Some(event) = Self::parse_event(trimmed) {
                        let _ = tx.send(event);
                    }
                }
                Err(_) => break,
            }
        }
    }

    /// 发送 MI 命令并等待结果
    pub fn send(&mut self, command: &str) -> Result<MiResult, String> {
        let token = self.next_token;
        self.next_token += 1;
        let cmd_line = format!("{token} {command}\n");
        let stdin = self.stdin.as_mut().ok_or_else(|| "gdb stdin 已关闭".to_string())?;
        stdin
            .write_all(cmd_line.as_bytes())
            .map_err(|e| format!("写入 gdb 失败：{}", e))?;
        stdin.flush().map_err(|e| format!("flush 失败：{}", e))?;

        // 读取响应行，直到遇到 ^done / ^error / *stopped 等终止标记
        let reader = self.reader.as_mut().ok_or_else(|| "gdb stdout 已关闭".to_string())?;
        let mut response = String::new();
        let mut line = String::new();

        loop {
            line.clear();
            match reader.read_line(&mut line) {
                Ok(0) => return Err("gdb 输出提前结束".to_string()),
                Ok(_) => {
                    let trimmed = line.trim();
                    if trimmed.is_empty() {
                        continue;
                    }
                    response.push_str(trimmed);
                    response.push('\n');
                    // MI 响应以 ^opened / ^done / ^error 等开头，或 * (异步)
                    if trimmed.starts_with('^') || trimmed.starts_with('*') {
                        break;
                    }
                }
                Err(e) => return Err(format!("读取 gdb 响应失败：{}", e)),
            }
        }

        Ok(Self::parse_result(token.to_string(), &response))
    }

    /// 解析 MI 结果记录
    fn parse_result(token: String, raw: &str) -> MiResult {
        let mut result_class = "unknown".to_string();
        let mut message: Option<String> = None;
        let mut variables: Vec<(String, String)> = Vec::new();

        // 简易解析：^done,"bkpt"=>{number="1",type="breakpoint",...}
        // 或 ^done
        let trimmed = raw.trim();
        if let Some(rest) = trimmed.strip_prefix('^') {
            let parts: Vec<&str> = rest.splitn(2, ',').collect();
            result_class = parts[0].trim().to_string();
            if parts.len() > 1 {
                message = Some(parts[1].trim().to_string());
                // 尝试提取键值对
                for kv in parts[1].split(',') {
                    let kv = kv.trim();
                    if let Some(eq) = kv.find('=') {
                        let name = kv[..eq].trim();
                        let val = kv[eq + 1..].trim().trim_matches('"');
                        variables.push((name.to_string(), val.to_string()));
                    }
                }
            }
        }

        MiResult {
            token: Some(token),
            result_class,
            message,
            variables,
            raw: raw.to_string(),
        }
    }

    /// 解析异步事件
    fn parse_event(raw: &str) -> Option<MiEvent> {
        let trimmed = raw.trim();
        if !trimmed.starts_with('*') {
            return None;
        }
        let rest = &trimmed[1..];
        let parts: Vec<&str> = rest.splitn(2, ',').collect();
        let event_class = parts[0].trim().to_string();
        let mut variables: Vec<(String, String)> = Vec::new();
        if parts.len() > 1 {
            for kv in parts[1].split(',') {
                let kv = kv.trim();
                if let Some(eq) = kv.find('=') {
                    let name = kv[..eq].trim();
                    let val = kv[eq + 1..].trim().trim_matches('"');
                    variables.push((name.to_string(), val.to_string()));
                }
            }
        }
        Some(MiEvent {
            event_class,
            variables,
            raw: raw.to_string(),
        })
    }

    /// 尝试接收一个异步事件（非阻塞）
    pub fn poll_event(&self) -> Option<MiEvent> {
        self.event_rx.as_ref()?.try_recv().ok()
    }

    /// 加载可执行文件及符号
    pub fn exec_and_symbols(&mut self, exe: &str) -> Result<MiResult, String> {
        self.send(&format!("-file-exec-and-symbols \"{}\"", exe))
    }

    /// 设置断点（文件:行），支持条件表达式（gdb -break-insert -c "cond"）。
    pub fn break_insert(&mut self, file: &str, line: u64, condition: Option<&str>) -> Result<MiResult, String> {
        match condition {
            Some(cond) => self.send(&format!("-break-insert -f -c \"{}\" \"{}:{}\"", cond, file, line)),
            None => self.send(&format!("-break-insert -f \"{}:{}\"", file, line)),
        }
    }

    /// 设置函数断点（gdb -break-insert -f function_name）。
    pub fn break_insert_func(&mut self, func_name: &str) -> Result<MiResult, String> {
        self.send(&format!("-break-insert -f \"{}\"", func_name))
    }

    /// 变量赋值（gdb -var-assign name = expr）。
    pub fn var_assign(&mut self, var_name: &str, expr: &str) -> Result<MiResult, String> {
        self.send(&format!("-var-assign {} = {}", var_name, expr))
    }

    /// 执行赋值（gdb -exec-assign var = expr）。
    pub fn exec_assign(&mut self, var_name: &str, expr: &str) -> Result<MiResult, String> {
        self.send(&format!("-exec-assign {} {}", var_name, expr))
    }

    /// 列出断点
    pub fn break_list(&mut self) -> Result<MiResult, String> {
        self.send("-break-list")
    }

    /// 删除断点
    pub fn break_delete(&mut self, bp_number: &str) -> Result<MiResult, String> {
        self.send(&format!("-break-delete {}", bp_number))
    }

    /// 开始运行
    pub fn exec_run(&mut self, args: Option<&[String]>) -> Result<MiResult, String> {
        match args {
            Some(a) if !a.is_empty() => {
                let args_str = a.iter().map(|s| format!("\"{}\"", s)).collect::<Vec<_>>().join(" ");
                self.send(&format!("-exec-run -- {}", args_str))
            }
            _ => self.send("-exec-run"),
        }
    }

    /// 继续执行
    pub fn exec_continue(&mut self) -> Result<MiResult, String> {
        self.send("-exec-continue")
    }

    /// 单步执行（下一行）
    pub fn exec_next(&mut self) -> Result<MiResult, String> {
        self.send("-exec-next")
    }

    /// 单步进入
    pub fn exec_step(&mut self) -> Result<MiResult, String> {
        self.send("-exec-step")
    }

    /// 单步退出
    pub fn exec_finish(&mut self) -> Result<MiResult, String> {
        self.send("-exec-finish")
    }

    /// 中断（暂停）
    pub fn exec_interrupt(&mut self) -> Result<MiResult, String> {
        self.send("-exec-interrupt")
    }

    /// 栈帧信息
    pub fn stack_info_frames(&mut self) -> Result<MiResult, String> {
        self.send("-stack-info-frames")
    }

    /// 局部变量
    pub fn stack_info_locals(&mut self) -> Result<MiResult, String> {
        self.send("-stack-info-locals")
    }

    /// 变量创建
    pub fn var_create(&mut self, name: &str, frame: &str, expr: &str) -> Result<MiResult, String> {
        self.send(&format!("-var-create {} {} \"{}\"", name, frame, expr))
    }

    /// 变量删除（gdb -var-delete <name>）。
    pub fn var_delete(&mut self, name: &str) -> Result<MiResult, String> {
        self.send(&format!("-var-delete {}", name))
    }

    /// 变量子项列表
    pub fn var_list_children(&mut self, var: &str) -> Result<MiResult, String> {
        self.send(&format!("-var-list-children --all-values {}", var))
    }

    /// 表达式求值（gdb -data-evaluate-expression <expr>）。
    pub fn data_evaluate_expression(&mut self, expr: &str) -> Result<MiResult, String> {
        self.send(&format!("-data-evaluate-expression \"{}\"", expr))
    }

    /// 退出 gdb
    pub fn gdb_exit(&mut self) -> Result<(), String> {
        let _ = self.send("-gdb-exit");
        if let Some(mut child) = self.child.take() {
            let _ = child.wait();
        }
        Ok(())
    }
}

impl Drop for MiClient {
    fn drop(&mut self) {
        let _ = self.gdb_exit();
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn mi_client_struct_exists() {
        // 占位：确保模块可编译
    }
}
