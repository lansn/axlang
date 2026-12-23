//! LSP 语言服务器（文稿 D-04，C3 工具链三件套之一）。
//! 通过 stdin/stdout 走 JSON-RPC，供 VS Code / Vim / Emacs 等编辑器调用。
//! 仅依赖 serde_json + lsp-types，不引入 lsp-server 等重型框架，
//! 保持 axc 二进制体积可控。

pub mod server;
pub mod handler;
pub mod completion;

/// LSP 服务器入口：读取 stdin 的 JSON-RPC 消息，分发到 handler，
/// 将响应写入 stdout。阻塞直到 stdin EOF。
pub fn run() -> i32 {
    server::run()
}
