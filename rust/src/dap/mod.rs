//! X-P1-3 调试器集成：DAP (Debug Adapter Protocol) 服务器。
//!
//! DAP 是 VS Code 等 IDE 与调试器之间的标准协议（JSON-RPC over stdio/socket）。
//! axc 实现一个 DAP 服务器（`axc debug` 子命令），IDE 作为 DAP 客户端连入，
//! 实现断点、单步、变量查看、栈回溯等调试能力，后端通过 gdb/lldb MI
//! 控制被调试进程，并利用 `--debug-info` 生成的 `#line` 指令将二进制地址
//! 映射回 ax 源码行号。
//!
//! 阶段 1（本阶段）：DAP 协议栈 + 服务器骨架 + launch/attach/breakpoint/continue
//! 阶段 2：栈回溯、作用域/变量、单步（next/stepIn/stepOut）
//! 阶段 3：gdb/lldb MI 后端集成 + 覆盖率剖析

pub mod debugger;
pub mod mi;
pub mod protocol;
pub mod server;

#[cfg(test)]
mod tests {
    #[test]
    fn dap_module_compiles() {
        // 占位：确保模块可编译
    }
}
