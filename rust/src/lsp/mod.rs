//! C3 工具链三件套之三：LSP（语言服务器协议）。
//!
//! Phase 1（本阶段）：Sema 增量化基础。
//! - 文件级语义缓存（`SemanticCache`）：缓存每个文件的 AST、Sema 诊断、语义槽
//! - 符号索引（`SymbolIndex`）：从 Sema 结果提取符号定义位置，支持按名查找定义
//! - `axc lsp` 子命令骨架：JSON-RPC 消息读写，支持 initialize / initialized / shutdown / exit
//!
//! 后续阶段：
//! - Phase 2：textDocument/didOpen/didChange/didClose、publishDiagnostics、go to definition、hover
//! - Phase 3：completion、rename、code action

pub mod cache;
pub mod server;
pub mod symbols;
