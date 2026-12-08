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
//! | 模块       | 职责 |
//! |------------|------|
//! | `cli`      | 子命令分发、cc 调用、临时目录管理、退出码契约 |
//! | `diag`     | 诊断收集 / 排序 / 输出（text 与 JSONL 两种格式）|
//! | `types`    | 类型表示、canonical 规范名、assignable 判定（全项目唯一入口）|
//! | `frontend` | 词法（lexer）、语法（parser）、AST 定义（ast）|
//! | `sema`     | 语义核心（本模块）+ 语句（stmt）/ 表达式（expr）/ 成员（member）|
//! | `backend`  | C 生成：程序级（本模块）+ 语句级 FnGen（codegen_fn）+ 表达式级（codegen_expr）|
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

fn main() {
    let argv: Vec<String> = std::env::args().skip(1).collect();

    // `axc debug`（不带子命令）启动 DAP 调试器服务器（X-P1-3）。
    // `--debug` 作为全局调试日志开关，保留原有行为。
    if argv.first().map(|s| s.as_str()) == Some("debug") {
        let debug_args: Vec<String> = argv[1..].to_vec();
        std::process::exit(cli::run_debug(&debug_args));
    }

    let (debug, argv): (bool, Vec<String>) = if argv.first().map(|s| s.as_str()) == Some("debug") {
        (true, argv[1..].to_vec())
    } else {
        let d = argv.iter().any(|a| a == "--debug");
        (d, argv.into_iter().filter(|a| a != "--debug").collect())
    };
    diag::set_debug(debug);

    // 全局编译超时：若 axc 编译器自身（sema/parser/frontend）卡死，
    // 超时后强制退出，避免拖垮构建。
    let handle = std::thread::spawn(move || cli::run(&argv));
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
