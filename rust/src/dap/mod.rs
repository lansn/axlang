//! DAP 调试器适配器（Debug Adapter Protocol）。
//! 通过 stdin/stdout JSON-RPC 与调试前端（VS Code 等）通信，
//! 协调 axc 编译器生成的带调试信息的可执行文件与底层调试器（gdb/lldb）。

pub mod server;

/// DAP 适配器入口：读取 stdin 的 JSON-RPC 消息，分发到 server，
/// 将响应写入 stdout。阻塞直到 stdin EOF。
pub fn run() -> i32 {
    server::run()
}
