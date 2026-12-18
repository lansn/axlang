//! axc —— axlang 编译器（Rust 实现，当前唯一在维护的实现）。
//!
//! # 编译管线
//!
//! ```text
//! 源码 .ax ─► frontend::lexer ─► frontend::parser ─► sema ─► backend ─► C11(纯 ASCII) ─► cc ─► 可执行文件
//!             Tok 流              AST                诊断+槽位   生成 C
//! ```
//!
//! # 模块导览
//!
//! 分层说明：
//! - [CORE] 核心层：编译器本命，必须扎实，零容忍回归
//! - [SUP]  支撑层：基本可用，冻结，不追加新特性
//! - [EXT]  扩展层：基本可用，冻结，不追加新特性
//!
//! | 模块       | 层级 | 职责 |
//! |------------|------|------|
//! | `cli`      | CORE | 子命令分发（check/build/run/env）、cc 调用、临时目录管理、退出码契约 |
//! | `diag`     | CORE | 诊断收集 / 排序 / 输出（text 与 JSONL 两种格式）|
//! | `types`    | CORE | 类型表示、canonical 规范名、assignable 判定（全项目唯一入口）|
//! | `frontend` | CORE | 词法（lexer）、语法（parser）、AST 定义（ast）|
//! | `sema`     | CORE | 语义核心（本模块）+ 语句（stmt）/ 表达式（expr）/ 成员（member）|
//! | `backend`  | CORE | C 生成：程序级（本模块）+ 语句级 FnGen（codegen_fn）+ 表达式级（codegen_expr）|
//! | `driver`   | CORE | C 多文件编译链接驱动，运行时 / 标准库预编译缓存管理 |
//! | `binding`  | SUP  | C.header 自动绑定（cheader），基本可用，冻结 |
//! | `dap`      | SUP  | 调试适配器协议（DAP），基本可用，冻结 |
//! | `lsp`      | SUP  | 语言服务器协议（LSP），基本可用，冻结 |
//! | `fmt_spec` | EXT  | 格式化规格说明，基本可用，冻结 |
//! | `semver`   | EXT  | SemVer 版本解析，基本可用，冻结 |
//!
//! 数据单向流动：frontend 产出 AST，sema 把检查结果挂在 `Sema::slots` 上，
//! backend 只读 AST + slots，不做任何重新检查。跨阶段的公共类型
//! （`Tok`、`Type`、`Diags`）分别在 lexer / types / diag 中定义。
//!
//! # 退出码契约（对外承诺，勿改）
//!
//!   0 成功 / 1 有 error 级诊断 / 2 目标程序运行时崩溃。
//!
//! 详见仓库根 `ARCHITECTURE.md`（接手指南）与 `CHANGELOG.md`（版本变更）。

// 有意保留的未使用接口：诊断 warn/Note/Warning 预留、部分 AST 冗余字段（tok/vis）、
// 少量工具方法（canon、def_of 等）。随功能落地逐个摘除；新增死代码不要赖在这条 allow 下。
#![allow(dead_code)]

mod backend;
mod binding;
mod cli;
mod dap;
mod diag;
mod diag_msg;
mod driver;
mod fmt_spec;
mod frontend;
mod lsp;
mod sema;
mod semver;
mod types;

use std::time::{Duration, Instant};

/// axc 编译器自身超时（秒）。超时后强制退出，避免 resolve_type_g / 宏展开 /
/// 解析器死循环导致 axc.exe 卡死不退出。
const AXC_COMPILE_TIMEOUT_SECS: u64 = 300;

/// 编译线程栈大小（字节）。编译器前端是递归下降实现，栈深度随源码嵌套层数线性增长；
/// 默认 2 MiB 不足以承载深度嵌套块，显式放大到 64 MiB。
const AXC_COMPILE_STACK_BYTES: usize = 64 * 1024 * 1024;

/// 可通过 `AXC_STACK_MB` 覆盖栈大小（1..=1024），用于诊断极端嵌套源码的栈用量；
/// 未设置或非法值一律回退到默认值，避免环境噪声影响正常编译。
fn compile_stack_bytes() -> usize {
    std::env::var("AXC_STACK_MB")
        .ok()
        .and_then(|s| s.trim().parse::<usize>().ok())
        .filter(|&mb| (1..=1024).contains(&mb))
        .map(|mb| mb * 1024 * 1024)
        .unwrap_or(AXC_COMPILE_STACK_BYTES)
}

/// 在显式大栈上启动线程。parser 的递归下降、sema 的 check_stmt/check_expr、
/// backend 的表达式生成以及 AST 的递归 Drop，栈深度都随源码嵌套线性增长，
/// Rust 默认 2 MiB 线程栈在 ~200 层嵌套块（见
/// tests/core/run/perf_deep_nesting.ax）上会直接 stack overflow（rc=127，
/// "thread '<unknown>' has overflowed its stack"），且 panic=abort 下无法恢复。
/// 放大栈属于编译器自身的资源预算，不改变语言语义与生成代码。
fn spawn_big_stack<F, T>(f: F) -> std::thread::JoinHandle<T>
where
    F: FnOnce() -> T + Send + 'static,
    T: Send + 'static,
{
    std::thread::Builder::new()
        .name("axc-compile".to_string())
        .stack_size(compile_stack_bytes())
        .spawn(f)
        .unwrap_or_else(|e| {
            eprintln!("[axc] 无法启动编译线程：{e}");
            std::process::exit(1);
        })
}

fn main() {
    let argv: Vec<String> = std::env::args().skip(1).collect();

    // `axc debug`（不带子命令）启动 DAP 调试器服务器（X-P1-3）。
    // `--debug` 作为全局调试日志开关，保留原有行为。
    if argv.first().map(|s| s.as_str()) == Some("debug") {
        let debug_args: Vec<String> = argv[1..].to_vec();
        let handle = spawn_big_stack(move || cli::run_debug(&debug_args));
        std::process::exit(handle.join().unwrap_or(1));
    }

    let (debug, argv): (bool, Vec<String>) = if argv.first().map(|s| s.as_str()) == Some("debug") {
        (true, argv[1..].to_vec())
    } else {
        let d = argv.iter().any(|a| a == "--debug");
        (d, argv.into_iter().filter(|a| a != "--debug").collect())
    };
    diag::set_debug(debug);

    // 全局编译超时：若 axc 编译器自身（sema/parser/frontend）卡死，
    // 超时后强制退出，避免拖垮构建。编译逻辑运行在大栈线程上（见 spawn_big_stack）。
    let handle = spawn_big_stack(move || cli::run(&argv));
    let deadline = Instant::now() + Duration::from_secs(AXC_COMPILE_TIMEOUT_SECS);
    loop {
        if handle.is_finished() {
            match handle.join() {
                Ok(code) => std::process::exit(code),
                Err(_) => std::process::exit(1),
            }
        }
        if Instant::now() > deadline {
            eprintln!(
                "[axc] 编译超过 {} 秒未完成，疑似编译器卡死（resolve_type_g / 宏展开 / 解析器死循环），已强制终止",
                AXC_COMPILE_TIMEOUT_SECS
            );
            std::process::exit(3);
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}
