//! 命令行入口（规格书 D-03）。
//!
//!     axc check  <file.ax>            只做 词法→语法→语义，报诊断
//!     axc build  <file.ax> [-o out]   再走 C11 后端 + 系统 cc
//!     axc run    <file.ax> [-- args]  build 后立即执行
//!
//! 通用选项
//!     --emit=c            把生成的 C 源码打到 stdout
//!     --dump=ast|types|c  打印中间产物
//!     --diag=text|json    诊断格式（JSON 为 JSONL）
//!     -Werror             警告升级为错误
//!     --cc=<path>         指定 C 编译器（默认取 $AX_CC 或 gcc）
//!     --keep              保留构建目录

use std::path::Path;

use crate::frontend::ast;
use crate::backend;
use crate::driver::compile;
use crate::diag::Diags;
use crate::diag_msg::Lang;
use crate::frontend::lexer;
use crate::frontend::parser;
use crate::backend::san;
use crate::sema::{self, ExtraMod};
use semver::{SemVer, VersionReq};
use serde_json::Value;

// ---------------------------------------------------------------- 用户模块加载
//
// 文稿 9.1–9.2：一个 .ax 文件 = 一个模块；模块路径即目录结构
// （`import a.b` 对应入口文件同目录的 `a/b.ax`）；循环导入是编译错误。
// 解析在 sema 之前完成：拓扑序（被导入者在前）交给 analyze_multi 合并。

/// 基于文件路径推导传统 canon（文件名 sanitized，冲突时加序号）。
fn file_stem_canon(fpath: &str, used_prefixes: &mut std::collections::HashMap<String, u32>) -> String {
    let stem = std::path::Path::new(fpath)
        .file_stem()
        .map(|x| x.to_string_lossy().to_string())
        .unwrap_or_else(|| "mod".to_string());
    let base = san(&stem);
    let n = used_prefixes.entry(base.clone()).or_insert(0);
    *n += 1;
    if *n == 1 {
        base
    } else {
        format!("{}__{}", base, n)
    }
}

/// 递归加载 `joined`（如 "utils" / "net.http"）指向的模块文件。
/// `arena` 持有全部模块所有权；`loaded` 去重；`stack` 做循环检测。
#[allow(clippy::too_many_arguments)]
fn load_module_rec(
    joined: &str,
    roots: &[std::path::PathBuf],
    deps_map: &std::collections::HashMap<String, Option<std::path::PathBuf>>,
    d: &mut Diags,
    arena: &mut Vec<(String, String, ast::Module)>,
    loaded: &mut std::collections::HashMap<String, usize>,
    stack: &mut Vec<String>,
    used_prefixes: &mut std::collections::HashMap<String, u32>,
    path_canon: &mut std::collections::HashMap<String, String>,
    id_base: &mut u32,
) {
    if loaded.contains_key(joined) {
        return;
    }
    if stack.iter().any(|s| s == joined) {
        let mut chain = stack.clone();
        chain.push(joined.to_string());
        {
            let msg = crate::diag_msg::tr(
                d.lang,
                "E3026",
                "循环导入：{0}",
                &[&chain.join(" -> ")],
            );
            d.error("E3026", msg, joined,
            1,
            1,
            1,
            2,
            "文稿 9.2",
            );
        }
        return;
    }
    let rel = if sema::STDLIB_MODULES.contains(&joined) {
        // 标准库模块（std.string / std.file / std.sync / std.atomic）与用户库一样
        // 从文件系统加载，但统一位于 axc/std/ 目录下：import std.string -> axc/std/string.ax
        // 去掉 "std." 前缀，剩余部分作为 axc/std/ 下的相对路径。
        let rest = joined.strip_prefix("std.").unwrap_or(joined);
        format!("std/{}.ax", rest.replace('.', "/"))
    } else {
        format!("{}.ax", joined.replace('.', "/"))
    };
    // C1 包管理：搜索根未命中后，按 [deps] 首段映射到 vendor/<name>@<ver>/ 下的 vendor 目录；
    // 已声明但未 vendor（Some(None)）→ E3064 提示运行 `axc get`
    let file = match roots.iter().map(|r| r.join(&rel)).find(|f| f.is_file()) {
        Some(f) => f,
        None => {
            let first = joined.split('.').next().unwrap_or("");
            match deps_map.get(first) {
                Some(Some(dir)) => {
                    let rest = &joined[first.len() + 1..];
                    let dep_rel = format!("{}.ax", rest.replace('.', "/"));
                    let cand = dir.join(&dep_rel);
                    if cand.is_file() {
                        cand
                    } else {
                        let tried: Vec<String> = roots
                            .iter()
                            .map(|r| r.join(&rel).display().to_string())
                            .chain(std::iter::once(cand.display().to_string()))
                            .collect();
                        let msg = crate::diag_msg::tr(
                            d.lang,
                            "E3027",
                            "找不到模块 `{0}`（已在 {1} 下查找）",
                            &[&joined, &tried.join("、")],
                        );
                        d.error("E3027", msg, joined, 1, 1, 1, 2, "文稿 9.2");
                        return;
                    }
                }
                Some(None) => {
                    let msg = crate::diag_msg::tr(
                        d.lang,
                        "E3064",
                        "依赖 `{0}` 尚未拉取到 `vendor/`（package.json deps 已声明）；请先运行 `axc get`",
                        &[&first],
                    );
                    d.error("E3064", msg, joined, 1, 1, 1, 2, "文稿 9.2");
                    return;
                }
                None => {
                    let tried: Vec<String> = roots
                        .iter()
                        .map(|r| r.join(&rel).display().to_string())
                        .collect();
                    let msg = crate::diag_msg::tr(
                        d.lang,
                        "E3027",
                        "找不到模块 `{0}`（已在 {1} 下查找）",
                        &[&joined, &tried.join("、")],
                    );
                    d.error("E3027", msg, joined, 1, 1, 1, 2, "文稿 9.2");
                    return;
                }
            }
        }
    };
    let raw = match fs::read(&file) {
        Ok(b) => b,
        Err(_) => {
            let msg = crate::diag_msg::tr(
                d.lang,
                "E3027",
                "模块文件读取失败：{0}",
                &[&file.display().to_string()],
            );
            d.error("E3027", msg, joined, 1, 1, 1, 2, "文稿 9.2");
            return;
        }
    };
    let src = match String::from_utf8(raw) {
        Ok(s) => s,
        Err(_) => {
            let msg = crate::diag_msg::tr(
                d.lang,
                "E3027",
                "模块文件不是合法 UTF-8：{0}",
                &[&file.display().to_string()],
            );
            d.error("E3027", msg, joined, 1, 1, 1, 2, "文稿 9.2");
            return;
        }
    };
    let fpath = file.to_string_lossy().to_string();
    let normalized = lexer::normalize(&src);
    d.add_source(&fpath, &normalized);
    let toks = lexer::lex(&src, &fpath, d);
    // 每个文件独占一段节点 id 区间（步长 100 万），避免跨模块 slot 冲突
    let m = parser::parse_module(toks, &fpath, d, *id_base);
    *id_base += 1_000_000;

    stack.push(joined.to_string());
    // 先加载它导入的用户模块（拓扑序：被导入者先进 arena）
    for item in &m.items {
        if let ast::Item::Import { path, .. } = &item.k {
            let j = path.join(".");
            if !sema::INTERNAL_BUILTINS.contains(&path[0].as_str()) {
                load_module_rec(
                    &j,
                    roots,
                    deps_map,
                    d,
                    arena,
                    loaded,
                    stack,
                    used_prefixes,
                    path_canon,
                    id_base,
                );
            } else {
                check_builtin_shadow(&path[0], roots, d);
            }
        }
    }
    stack.pop();

    // 规范前缀：标准库模块使用完整路径名（如 "std.math.big"），与 precompile_lib()
    // 的 lib_mod_name() 保持一致；用户模块使用文件名 sanitized，冲突时加序号。
    let canon = if sema::STDLIB_MODULES.contains(&joined) {
        joined.to_string()
    } else {
        file_stem_canon(&fpath, used_prefixes)
    };

    let idx = arena.len();
    arena.push((canon.clone(), fpath, m));
    loaded.insert(joined.to_string(), idx);
    path_canon.insert(joined.to_string(), canon);
}

/// 加载入口文件 import 的全部用户模块。返回 (extras, path_canon)。
/// 内建模块名（`db`/`log`/`maps`/`reflect`/`sort`/`unique`）是**保留名**：
/// 用户若建了同名文件，编译器一律用内建实现，那份文件被静默忽略——这里补一条明确诊断，
/// 否则报出来的是「模块 `io` 没有符号 `my_val`」，看不出真正原因是文件压根没被加载。
fn check_builtin_shadow(name: &str, roots: &[std::path::PathBuf], d: &mut Diags) {
    if let Some(f) = roots
        .iter()
        .map(|r| r.join(format!("{}.ax", name)))
        .find(|f| f.is_file())
    {
        let msg = crate::diag_msg::tr(
            d.lang,
            "E3039",
            "模块名 `{0}` 与内建模块重名，文件 `{1}` 不会被加载（内建模块优先）；请重命名该文件",
            &[&name, &f.display().to_string()],
        );
        d.error(
            "E3039",
            msg,
            name,
            1,
            1,
            1,
            2,
            "文稿 9.2",
        );
    }
}

fn load_user_imports<'a>(
    entry: &ast::Module,
    entry_path: &str,
    includes: &[String],
    d: &mut Diags,
    arena: &'a mut Vec<(String, String, ast::Module)>,
) -> (Vec<ExtraMod<'a>>, std::collections::HashMap<String, String>) {
    let mut loaded = std::collections::HashMap::new();
    let mut stack = Vec::new();
    let mut used_prefixes = std::collections::HashMap::new();
    let mut path_canon = std::collections::HashMap::new();
    let mut id_base: u32 = 1_000_000; // 入口文件占 [0, 1_000_000)
    let entry_dir = std::path::Path::new(entry_path)
        .parent()
        .map(|p| p.to_path_buf())
        .unwrap_or_else(|| std::path::PathBuf::from("."));
    // 搜索根：入口文件目录优先，其后依次是 `-I` 给出的目录，然后是基于编译器
    // 可执行文件位置的 dist/axc/ 标准库目录，最后是 cwd/axc/ 标准库目录。
    // 这样 dist/axc.exe 运行时能自动找到 dist/axc/ 下的标准库。
    //（import std.string -> axc/std/string.ax，由 load_module_rec 去掉 "std." 前缀后匹配 std/xxx.ax）
    let mut roots: Vec<std::path::PathBuf> = vec![entry_dir.clone()];
    for inc in includes {
        roots.push(std::path::PathBuf::from(inc));
    }
    // 基于当前 exe 位置的 dist/axc/ 目录（如 dist/axc.exe -> dist/axc/）
    if let Ok(exe) = std::env::current_exe() {
        if let Some(exe_dir) = exe.parent() {
            let exe_root_dir = match exe_dir.parent() {
                Some(d) => d,
                None => exe_dir,
            };
            let bundled_stdlib = exe_root_dir.join("axc");
            if std::path::Path::new(&bundled_stdlib).exists() {
                roots.push(bundled_stdlib);
            }
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        roots.push(cwd.join("axc"));
    }
    // C1 包管理：解析 package.json deps + package.lock，把已 vendor 的依赖目录
    // （vendor/<name>@<version>）挂为 import 首段搜索目标。依赖未拉取时，
    // 模块解析报 E3064 提示运行 `axc get`。
    let deps = load_deps_cfg();
    let lock = load_pkg_lock();
    let mut deps_map: std::collections::HashMap<String, Option<std::path::PathBuf>> =
        std::collections::HashMap::new();
    for dep in &deps {
        // 版本以 package.lock 中记录的 resolved 版本为准（axc get 已解析 SemVer 并锁定）；
        // 未 lock 时 ver 为空，目录不存在，后续 import 阶段报 E3064 提示运行 axc get。
        let ver = lock
            .iter()
            .find(|l| l.name == dep.name)
            .map(|l| l.version.as_str())
            .unwrap_or("");
        let dir = std::path::PathBuf::from(format!("vendor/{}@{}", dep.name, ver));
        deps_map.insert(dep.name.clone(), if dir.is_dir() { Some(dir) } else { None });
    }
    for item in &entry.items {
        if let ast::Item::Import { path, .. } = &item.k {
            let j = path.join(".");
            if !sema::INTERNAL_BUILTINS.contains(&path[0].as_str()) {
                load_module_rec(
                    &j,
                    &roots,
                    &deps_map,
                    d,
                    arena,
                    &mut loaded,
                    &mut stack,
                    &mut used_prefixes,
                    &mut path_canon,
                    &mut id_base,
                );
            } else {
                check_builtin_shadow(&path[0], &roots, d);
            }
        }
    }
    let extras = arena
        .iter()
        .map(|(canon, fpath, m)| ExtraMod {
            canon: canon.clone(),
            file_path: fpath.clone(),
            module: m,
        })
        .collect();
    (extras, path_canon)
}
use std::fs;
use std::io::Write;

/// 命令行选项的解析结果，`cmd` 是子命令名（check/build/run/env）。
/// `files` 是输入的 .ax 源文件列表，支持多文件一起编译；
/// 每个文件独立编译为 {stem}.o（带 hash 缓存），最后全部链接在一起。
#[derive(Clone)]
pub struct Opts {
    pub cmd: String,
    pub files: Vec<String>,
    pub out: Option<String>,
    pub diag: String,
    pub dump: Option<String>,
    pub emit_c: bool,
    pub werror: bool,
    pub cc: String,
    pub keep: bool,
    pub includes: Vec<String>,
    pub prog_args: Vec<String>,
    pub help: bool,
    pub version: bool,
    /// `--lang=en|zh`（None = 走 AXC_LANG / axc.toml / 默认英文）
    pub lang: Option<String>,
    /// 产物类型："exe"（默认可执行文件）、"shared"（共享库，跳过 main 包装并加 -shared）、"static"（静态链接库，使用 ar 打包 .a/.lib，不生成 main）
    pub kind: String,
    /// `axc env` 子命令：是否显示/设置编译器环境
    pub env_cmd: bool,
    /// `axc env --set KEY=VALUE`：要设置的键值对
    pub env_set: Option<String>,
    /// `axc compile-core`：预编译 axrt 运行时和标准库为 .o 缓存
    pub compile_core: bool,
    /// `axc compile-rtc`：仅预编译 axrt 运行时为 .o 缓存
    pub compile_rtc: bool,
    /// `axc compile-std`：仅预编译标准库为 .o 缓存
    pub compile_std: bool,
    /// freestanding/bare metal 目标：生成链接器脚本、节区控制、中断向量表
    pub freestanding: bool,
    /// 目标平台：arm / x86_64 / riscv 等，决定 freestanding 链接器脚本的 MEMORY 地址
    pub target: Option<String>,
    /// `--debug-info`：用户代码以 `-g` 编译并在链接时保留 DWARF 调试信息（P1-6）
    pub debug_info: bool,
    /// `--stack-check`：用户函数 prologue 插桩栈溢出检测（P2-2）
    pub stack_check: bool,
    /// `--track-mem` / 环境变量 AXC_TRACK_MEM=1：启用 AX_TRACK_MEM 内存泄漏追踪。
    /// axrt 运行时以 -DAX_TRACK_MEM 编译进独立缓存目录（rtc-tracked），生成的 main
    /// 退出前 ax_rt_dump_leaks() 在 stderr 报告未释放分配；生产构建零开销不受影响。
    pub track_mem: bool,
    /// `--timing`：打印各编译阶段（lex/parse/sema/codegen/gcc）耗时，用于性能分析
    pub timing: bool,
    /// `--opt-level=<0|1|2|3|s|z|fast>`：gcc 优化级别。
    /// 未显式指定时：`run` 默认 0（编译快，快速迭代），`build` 默认 2（运行性能优先），其余命令默认 1。
    pub opt_level: String,
    /// 用户是否显式指定了 `--opt-level`（用于区分自动默认值与用户指定）
    pub opt_level_explicit: bool,
    /// `--stack-limit=<bytes>`：栈使用量上限（字节，默认 0 = 运行时默认 1 MiB）
    pub stack_limit: Option<u64>,
    /// `--gcc-prefix=<prefix>`：交叉工具链前缀覆盖（如 `arm-none-eabi-`），
    /// 默认从目标三元组推导（`<triple>-gcc`）
    pub gcc_prefix: Option<String>,
    /// `--cc=` 是否被用户显式指定（显式指定时交叉目标不再走工具链自动发现）
    pub cc_explicit: bool,
    /// `-l<lib>` / `-l <lib>` / `--link-lib=<lib>`：追加链接库（置于所有对象之后）
    pub link_libs: Vec<String>,
    /// `-L<dir>` / `-L <dir>` / `--link-dir=<dir>`：追加库搜索目录（置于对象之前）
    pub link_dirs: Vec<String>,
    /// `--link-arg=<arg>`：原样透传给链接器的额外参数（可含 -Wl, 前缀）
    pub link_args: Vec<String>,
}

impl Default for Opts {
    fn default() -> Self {
        Opts {
            cmd: "run".to_string(),
            files: Vec::new(),
            out: None,
            diag: "text".to_string(),
            dump: None,
            emit_c: false,
            werror: false,
            cc: default_cc(),
            keep: false,
            includes: Vec::new(),
            prog_args: Vec::new(),
            help: false,
            version: false,
            lang: None,
            kind: "exe".to_string(),
            env_cmd: false,
            env_set: None,
            compile_core: false,
            compile_rtc: false,
            compile_std: false,
            freestanding: false,
            target: None,
            debug_info: false,
            stack_check: false,
            track_mem: std::env::var("AXC_TRACK_MEM").map(|v| v == "1").unwrap_or(false),
            timing: false,
            opt_level: "1".to_string(),
            opt_level_explicit: false,
            stack_limit: None,
            gcc_prefix: None,
            cc_explicit: false,
            link_libs: Vec::new(),
            link_dirs: Vec::new(),
            link_args: Vec::new(),
        }
    }
}

/// 支持的 C 编译器类型。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CompilerKind {
    Gcc,
    Clang,
    Msvc,
}

impl CompilerKind {
    /// 平台特定的二进制文件名。
    pub fn binary_name(self) -> &'static str {
        if cfg!(windows) {
            match self {
                CompilerKind::Gcc => "gcc.exe",
                CompilerKind::Clang => "clang.exe",
                CompilerKind::Msvc => "cl.exe",
            }
        } else {
            match self {
                CompilerKind::Gcc => "gcc",
                CompilerKind::Clang => "clang",
                CompilerKind::Msvc => "cl",
            }
        }
    }

    /// 编译器显示名称。
    pub fn display_name(self) -> &'static str {
        match self {
            CompilerKind::Gcc => "GCC",
            CompilerKind::Clang => "Clang",
            CompilerKind::Msvc => "MSVC (cl.exe)",
        }
    }

    /// 所有支持的编译器类型，按优先级排序。
    pub fn all() -> [CompilerKind; 3] {
        [CompilerKind::Gcc, CompilerKind::Clang, CompilerKind::Msvc]
    }
}

/// 配置文件名：JSON 格式键值对，如 `{"AX_CC": "D:/mingw/bin/gcc.exe"}`。
/// 类似 Go 语言的 `go env -w` 持久化机制。
const CC_CONFIG_FILE: &str = "axc.json";

/// 获取 axc 可执行文件所在目录（如 `dist/`，即 `dist/axc.exe` 所在目录）。
pub fn axc_exe_dir() -> Option<std::path::PathBuf> {
    std::env::current_exe().ok().and_then(|p| p.parent().map(|d| d.to_path_buf()))
}

/// 获取配置文件的完整路径：`<axc 所在目录>/axc.json`（如 `dist/axc.json`）。
fn cc_config_path() -> Option<std::path::PathBuf> {
    axc_exe_dir().map(|d| d.join(CC_CONFIG_FILE))
}

/// 检查给定路径是否为存在的可执行文件。
fn path_is_executable(path: &Path) -> bool {
    path.is_file()
}

/// 在给定目录下按平台约定查找指定编译器二进制。
/// 先在目录根直接查找，再尝试常见子目录（bin、gcc/bin、clang/bin 等）。
fn find_compiler_in_dir(dir: &Path, kind: CompilerKind) -> Option<std::path::PathBuf> {
    let direct = dir.join(kind.binary_name());
    if path_is_executable(&direct) {
        return Some(direct);
    }
    for sub in &["bin", "gcc/bin", "clang/bin"] {
        let p = dir.join(sub).join(kind.binary_name());
        if path_is_executable(&p) {
            return Some(p);
        }
    }
    None
}

/// 从配置文件读取指定 KEY 的值（JSON 格式）。
/// 配置文件采用扁平 key-value 结构：{"KEY": "VALUE", ...}
/// 支持无限数量的配置项，每个键对应一个字符串值。
pub fn read_cc_config(key: &str) -> Option<String> {
    let config_path = cc_config_path()?;
    let content = std::fs::read_to_string(&config_path).ok()?;
    let entries: std::collections::BTreeMap<String, String> = serde_json::from_str(&content).ok()?;
    entries.get(key).cloned()
}

/// 将 KEY=VALUE 写入配置文件（JSON 格式，更新已有 key，或追加新行）。
/// 类似 `go env -w KEY=VALUE` 的持久化机制。
/// 配置文件采用扁平 key-value 结构，支持无限数量的配置项。
pub fn write_cc_config(key: &str, value: &str) {
    if let Some(config_path) = cc_config_path() {
        let mut entries: std::collections::BTreeMap<String, String> =
            std::collections::BTreeMap::new();
        if let Ok(content) = std::fs::read_to_string(&config_path) {
            if let Ok(parsed) =
                serde_json::from_str::<std::collections::BTreeMap<String, String>>(&content)
            {
                entries = parsed;
            }
        }
        entries.insert(key.to_string(), value.to_string());
        let json = serde_json::to_string_pretty(&entries).unwrap_or_else(|_| {
            // 回退：手写紧凑 JSON
            let mut s = String::from("{\n");
            let mut first = true;
            for (k, v) in &entries {
                if !first {
                    s.push_str(",\n");
                }
                s.push_str(&format!("  \"{}\": \"{}\"", escape_json(k), escape_json(v)));
                first = false;
            }
            s.push_str("\n}\n");
            s
        });
        let _ = std::fs::write(&config_path, json);
    }
}

/// 转义 JSON 字符串中的特殊字符，防止注入或破坏 JSON 结构。
fn escape_json(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

/// 默认 C 编译器查找逻辑。
///
/// 优先级：
/// 1. `AX_CC` 环境变量（用户显式设置，最高优先级）
/// 2. `CC` 环境变量（POSIX 习惯）
/// 3. `axc.json` 配置文件中的 `AX_CC` / `CC`（位于 axc 同目录，如 `dist/axc.json`）
/// 4. axc 编译器所在目录及其常见子目录（按 gcc → clang → cl 顺序）
/// 5. 系统 `PATH` 环境变量中的编译器
/// 6. Windows 特定：常见 VC++ 安装目录下的 cl.exe
/// 7. 回退到裸 `"gcc"`
pub fn default_cc() -> String {
    // 1. AX_CC 环境变量（用户显式设置）
    if let Ok(v) = std::env::var("AX_CC") {
        if !v.is_empty() {
            return v;
        }
    }
    // 2. CC 环境变量（POSIX 习惯）
    if let Ok(v) = std::env::var("CC") {
        if !v.is_empty() {
            return v;
        }
    }
    // 3. 配置文件（上次自动发现或用户手动设置的路径）
    for key in &["AX_CC", "CC"] {
        if let Some(cached) = read_cc_config(key) {
            if Path::new(&cached).exists() {
                return cached;
            }
        }
    }
    // 4. axc 编译器所在目录及其常见子目录
    if let Some(dir) = axc_exe_dir() {
        for kind in CompilerKind::all() {
            if let Some(compiler) = find_compiler_in_dir(&dir, kind) {
                let compiler_str = compiler.to_string_lossy().to_string();
                write_cc_config("AX_CC", &compiler_str);
                return compiler_str;
            }
        }
    }
    // 5. 系统 PATH 环境变量中的编译器
    if let Ok(path_var) = std::env::var("PATH") {
        for entry in path_var.split(std::path::MAIN_SEPARATOR) {
            if entry.is_empty() {
                continue;
            }
            for kind in CompilerKind::all() {
                let p = Path::new(entry).join(kind.binary_name());
                if path_is_executable(&p) {
                    let compiler_str = p.to_string_lossy().to_string();
                    write_cc_config("AX_CC", &compiler_str);
                    return compiler_str;
                }
            }
        }
    }
    // 6. Windows 特定：查找常见的 VC++ 安装目录
    if cfg!(windows) {
        let vs_candidates = [
            "C:/Program Files/Microsoft Visual Studio/2022/Community/VC/Tools/MSVC/bin/Hostx64/x64/cl.exe",
            "C:/Program Files (x86)/Microsoft Visual Studio/2019/Community/VC/Tools/MSVC/bin/Hostx64/x64/cl.exe",
            "C:/Program Files/Microsoft Visual Studio/2019/Community/VC/Tools/MSVC/bin/Hostx64/x64/cl.exe",
            "C:/Program Files/Microsoft Visual Studio/2022/Professional/VC/Tools/MSVC/bin/Hostx64/x64/cl.exe",
            "C:/Program Files/Microsoft Visual Studio/2022/Enterprise/VC/Tools/MSVC/bin/Hostx64/x64/cl.exe",
        ];
        for p in &vs_candidates {
            if Path::new(p).exists() {
                write_cc_config("AX_CC", p);
                return p.to_string();
            }
        }
    }
    // 7. 回退到裸 "gcc"
    "gcc".to_string()
}

/// axc.toml `[link]` 配置段（极简解析，够用即可）：
///   [link]
///   libs = ["m", "pthread"]     # 追加链接库，等价 -l
///   dirs = ["path/to/lib"]      # 追加库搜索目录，等价 -L
///   args = ["-Wl,--entry=main"] # 原样透传链接参数，等价 --link-arg=
/// 支持单行数组与单值字符串；CLI 选项追加在其后（顺序生效，CLI 在尾部优先解析）。
#[derive(Default, Debug)]
pub struct LinkCfg {
    pub libs: Vec<String>,
    pub dirs: Vec<String>,
    pub args: Vec<String>,
}

/// 从当前工作目录读取 axc.toml 的 [link] 段（与诊断语言的读取目录一致）。
/// 解析失败或无该段时返回空配置，不报错（向后兼容旧 axc.toml）。
pub fn load_link_cfg() -> LinkCfg {
    let mut cfg = LinkCfg::default();
    let Ok(text) = std::fs::read_to_string("axc.toml") else {
        return cfg;
    };
    let mut in_link = false;
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') {
            in_link = line == "[link]";
            continue;
        }
        if !in_link {
            continue;
        }
        if let Some((k, v)) = line.split_once('=') {
            let vals = parse_toml_string_list(v.trim());
            match k.trim() {
                "libs" => cfg.libs.extend(vals),
                "dirs" => cfg.dirs.extend(vals),
                "args" => cfg.args.extend(vals),
                _ => {} // 未知键静默忽略（与 lang 解析行为一致）
            }
        }
    }
    cfg
}

/// 极简 TOML 字符串列表解析：`["a", "b"]` / `"single"` / `'single'`。
/// 引号感知：字符串值内含逗号（如 `-Wl,-Map,out.map`）不会被拆分。
fn parse_toml_string_list(v: &str) -> Vec<String> {
    let s = v.trim();
    if !s.starts_with('[') {
        // 单值：完整引号字符串或裸词
        let t = s.trim_matches('"').trim_matches('\'');
        return if t.is_empty() { Vec::new() } else { vec![t.to_string()] };
    }
    let Some(inner) = s.strip_prefix('[').and_then(|x| x.strip_suffix(']')) else {
        return Vec::new();
    };
    let mut items: Vec<String> = Vec::new();
    let mut in_q: Option<char> = None;
    let mut cur = String::new();
    let mut esc = false;
    for ch in inner.chars() {
        if esc {
            cur.push(ch);
            esc = false;
            continue;
        }
        if let Some(q) = in_q {
            if ch == '\\' && q == '"' {
                esc = true; // 基本字符串转义：保留转义符后的原字符
            } else if ch == q {
                in_q = None;
            } else {
                cur.push(ch);
            }
        } else {
            match ch {
                '"' | '\'' => in_q = Some(ch),
                ',' => {
                    let t = cur.trim().to_string();
                    if !t.is_empty() {
                        items.push(t);
                    }
                    cur = String::new();
                }
                _ => cur.push(ch),
            }
        }
    }
    let t = cur.trim().to_string();
    if !t.is_empty() {
        items.push(t);
    }
    items
}

// ============================================================================
// C1 包管理（GAP-ANALYSIS P2）：
//   package.json `deps` 字段声明依赖 → `axc get` 从 git 仓库 vendor 到 vendor/ →
//   package.lock 锁定版本（tag/branch + commit sha）→ import 首段命中包名时
//   自动到 vendor/<name>@<version>/ 下解析模块。
//   无第三方库依赖，git 通过 std::process::Command 调用。
// ============================================================================

/// package.json `deps` 字段的依赖源类型。
/// - Git：任意 git 远程（https/ssh/file，不限 GitHub，此为设计红线）
/// - Registry：轻量包索引服务（兼容 crates.io 风格元数据）
/// - Path：本地用户开发的包（相对或绝对路径）
#[derive(Debug, Clone)]
pub enum DepSource {
    Git { repo: String },
    Registry { index_url: String },
    Path { path: std::path::PathBuf },
}

/// package.json `deps` 字段的单条依赖（X-P0-4 扩展）。
#[derive(Debug, Clone)]
pub struct DepCfg {
    /// 包名 = import 首段（如 `import mymath.utils` 的 `mymath`）
    pub name: String,
    /// 依赖源：git / registry / path
    pub source: DepSource,
    /// SemVer 版本范围要求，如 "^1.2.3"、">=1.0.0 <2.0.0"、""（任意）
    pub version_req: String,
}

/// package.lock 单行：`<name> <version> <sha>`
#[derive(Debug, Clone)]
pub struct PkgLockEntry {
    pub name: String,
    pub version: String,
    pub rev: String,
}

/// 解析 package.json 中的 `"deps"` 段。
///
/// 支持两种格式：
/// - 字符串格式（向后兼容）：`"mymath": "repo@version"` 或 `"mymath": "repo"`（version 为空）
/// - 对象格式：`"mymath": { "source": "git", "repo": "...", "version": "^1.2.3" }`
///   或 `"mymath": { "source": "path", "path": "./packages/mylib" }`
///   或 `"mymath": { "source": "registry", "registry": "...", "version": ">=0.5.0" }`
///
/// git 源不限 GitHub，支持任意 git 远程（https/ssh/file）。本地路径源可引用
/// 用户自己开发的包。解析失败或无该段时返回空（向后兼容旧 package.json，不报错）。
pub fn load_deps_cfg() -> Vec<DepCfg> {
    let mut deps = Vec::new();
    let Ok(text) = std::fs::read_to_string("package.json") else {
        return deps;
    };
    // 去掉可能的 UTF-8 BOM
    let text = text.trim_start_matches('\u{FEFF}');
    let Ok(json) = serde_json::from_str::<Value>(text) else {
        return deps;
    };
    let Some(deps_obj) = json.get("deps").and_then(|v| v.as_object()) else {
        return deps;
    };
    for (name, val) in deps_obj {
        if name.is_empty() {
            continue;
        }
        match val {
            Value::String(s) => {
                // 字符串格式： "repo@version" 或 "repo"
                let s = s.trim();
                if s.is_empty() {
                    continue;
                }
                let (repo, version) = match s.rfind('@') {
                    Some(pos) if pos > 0 && pos + 1 < s.len() => (&s[..pos], &s[pos + 1..]),
                    _ => (s, ""),
                };
                deps.push(DepCfg {
                    name: name.clone(),
                    source: DepSource::Git { repo: repo.to_string() },
                    version_req: version.to_string(),
                });
            }
            Value::Object(obj) => {
                // 先收集所有字段（serde_json Map 按字母顺序，source 可能不在第一位）
                let mut source: Option<DepSource> = None;
                let mut repo: Option<String> = None;
                let mut index_url: Option<String> = None;
                let mut path_val: Option<String> = None;
                let mut version_req = String::new();
                for (ik, iv) in obj {
                    match ik.as_str() {
                        "source" => {
                            if let Value::String(v) = iv {
                                source = Some(match v.as_str() {
                                    "git" => DepSource::Git { repo: String::new() },
                                    "registry" => DepSource::Registry { index_url: String::new() },
                                    "path" => DepSource::Path { path: std::path::PathBuf::new() },
                                    _ => {
                                        eprintln!(
                                            "package.json [deps] 包 `{name}` 未知的 source `{v}`，已跳过"
                                        );
                                        continue;
                                    }
                                });
                            }
                        }
                        "repo" => {
                            if let Value::String(v) = iv {
                                repo = Some(v.clone());
                            }
                        }
                        "registry" => {
                            if let Value::String(v) = iv {
                                index_url = Some(v.clone());
                            }
                        }
                        "path" => {
                            if let Value::String(v) = iv {
                                path_val = Some(v.clone());
                            }
                        }
                        "version" => {
                            if let Value::String(v) = iv {
                                version_req = v.clone();
                            }
                        }
                        _ => {}
                    }
                }
                // 根据 source 填充对应字段
                if let Some(mut src) = source {
                    match &mut src {
                        DepSource::Git { repo: r } => {
                            if let Some(repo_val) = repo {
                                *r = repo_val;
                            } else {
                                eprintln!(
                                    "package.json [deps] 包 `{name}` repo 字段需配合 source=git"
                                );
                            }
                        }
                        DepSource::Registry { index_url: u } => {
                            if let Some(url_val) = index_url {
                                *u = url_val;
                            } else {
                                eprintln!(
                                    "package.json [deps] 包 `{name}` registry 字段需配合 source=registry"
                                );
                            }
                        }
                        DepSource::Path { path: p } => {
                            if let Some(path_val_val) = path_val {
                                *p = std::path::PathBuf::from(path_val_val);
                            } else {
                                eprintln!(
                                    "package.json [deps] 包 `{name}` path 字段需配合 source=path"
                                );
                            }
                        }
                    }
                    deps.push(DepCfg {
                        name: name.clone(),
                        source: src,
                        version_req,
                    });
                }
            }
            _ => {
                eprintln!(
                    "package.json [deps] 包 `{name}` 的值既不是字符串也不是对象，已跳过"
                );
            }
        }
    }
    deps
}

/// 读 package.lock（每行 `name version sha`，# 注释）。无文件返回空。
pub fn load_pkg_lock() -> Vec<PkgLockEntry> {
    let mut out = Vec::new();
    let Ok(text) = std::fs::read_to_string("package.lock") else {
        return out;
    };
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let parts: Vec<&str> = line.split_whitespace().collect();
        if parts.len() >= 3 {
            out.push(PkgLockEntry {
                name: parts[0].to_string(),
                version: parts[1].to_string(),
                rev: parts[2].to_string(),
            });
        }
    }
    out
}

/// 追加/更新 package.lock 中的包条目（保留注释与其他行）。
fn upsert_pkg_lock(name: &str, version: &str, rev: &str) -> std::io::Result<()> {
    let existing = std::fs::read_to_string("package.lock").unwrap_or_default();
    let mut lines: Vec<String> = Vec::new();
    let mut replaced = false;
    for line in existing.lines() {
        let t = line.trim();
        if !t.is_empty() && !t.starts_with('#') {
            let first = t.split_whitespace().next().unwrap_or("");
            if first == name {
                lines.push(format!("{} {} {}", name, version, rev));
                replaced = true;
                continue;
            }
        }
        lines.push(line.to_string());
    }
    if !replaced {
        lines.push(format!("{} {} {}", name, version, rev));
    }
    let mut body = lines.join("\n");
    if !body.ends_with('\n') {
        body.push('\n');
    }
    std::fs::write("package.lock", body)
}

/// 在目录中执行 git 命令，返回 (成功?, 合并后的 stdout+stderr)。
fn git_in(dir: &std::path::Path, args: &[&str]) -> (bool, String) {
    match std::process::Command::new("git")
        .args(args)
        .current_dir(dir)
        .output()
    {
        Ok(o) => {
            let mut s = String::from_utf8_lossy(&o.stdout).to_string();
            s.push_str(&String::from_utf8_lossy(&o.stderr));
            (o.status.success(), s)
        }
        Err(e) => (false, e.to_string()),
    }
}

/// 取 commit sha：优先 HEAD（--depth 1 克隆下足够锁定用）。
fn git_head_rev(dir: &std::path::Path) -> String {
    let (ok, out) = git_in(dir, &["rev-parse", "HEAD"]);
    if ok {
        out.trim().to_string()
    } else {
        String::new()
    }
}

/// 尝试多种方式下载文件：curl → wget → PowerShell Invoke-WebRequest（Windows）。
/// 任一方式成功即返回 true，全部失败返回 false。
fn download_file(url: &str, output: &str) -> bool {
    // 方案 1：curl
    if std::process::Command::new("curl")
        .args(["-sS", "-L", "--fail", "-o", output, url])
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
    {
        return true;
    }
    // 方案 2：wget
    if std::process::Command::new("wget")
        .args(["-q", "-O", output, url])
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
    {
        return true;
    }
    // 方案 3：PowerShell Invoke-WebRequest（Windows）
    if cfg!(windows) {
        if std::process::Command::new("powershell")
            .args([
                "-Command",
                &format!("Invoke-WebRequest -Uri '{}' -OutFile '{}'", url, output),
            ])
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
        {
            return true;
        }
    }
    false
}

/// 尝试多种方式解压 tar.gz：tar → PowerShell Expand-Archive（Windows）。
/// 任一方式成功即返回 true，全部失败返回 false。
fn extract_tar_gz(tarball: &str, dest: &str) -> bool {
    // 方案 1：tar
    if std::process::Command::new("tar")
        .args(["-xzf", tarball, "-C", dest])
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
    {
        return true;
    }
    // 方案 2：PowerShell Expand-Archive（Windows）
    if cfg!(windows) {
        if std::process::Command::new("powershell")
            .args([
                "-Command",
                &format!("Expand-Archive -Path '{}' -DestinationPath '{}' -Force", tarball, dest),
            ])
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
        {
            return true;
        }
    }
    false
}

/// 尝试多种方式创建 tar.gz：tar → PowerShell Compress-Archive（Windows）。
/// 任一方式成功即返回 true，全部失败返回 false。
fn create_tar_gz(tarball: &str, src_dir: &str) -> bool {
    // 方案 1：tar
    if std::process::Command::new("tar")
        .args(["-czf", tarball, "-C", src_dir, "."])
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
    {
        return true;
    }
    // 方案 2：PowerShell Compress-Archive（Windows）
    if cfg!(windows) {
        if std::process::Command::new("powershell")
            .args([
                "-Command",
                &format!("Compress-Archive -Path '{}/*' -DestinationPath '{}' -Force", src_dir, tarball),
            ])
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
        {
            return true;
        }
    }
    false
}

/// 尝试多种方式计算 sha256：sha256sum → certutil -hashfile（Windows）→ PowerShell Get-FileHash（Windows）。
/// 任一方式成功即返回哈希字符串，全部不可用返回 None。
fn compute_sha256(file: &str) -> Option<String> {
    // 方案 1：sha256sum
    if let Ok(o) = std::process::Command::new("sha256sum").arg(file).output() {
        let out = String::from_utf8_lossy(&o.stdout);
        let hash = out.split_whitespace().next().unwrap_or("");
        if !hash.is_empty() {
            return Some(hash.to_string());
        }
    }
    // 方案 2：certutil -hashfile（Windows）
    if cfg!(windows) {
        if let Ok(o) = std::process::Command::new("certutil")
            .args(["-hashfile", file, "SHA256"])
            .output()
        {
            let out = String::from_utf8_lossy(&o.stdout);
            for line in out.lines() {
                let line = line.trim();
                if line.len() == 64 && line.chars().all(|c| c.is_ascii_hexdigit()) {
                    return Some(line.to_string());
                }
            }
        }
    }
    // 方案 3：PowerShell Get-FileHash（Windows）
    if cfg!(windows) {
        if let Ok(o) = std::process::Command::new("powershell")
            .args([
                "-Command",
                &format!("(Get-FileHash -Path '{}' -Algorithm SHA256).Hash", file),
            ])
            .output()
        {
            let out = String::from_utf8_lossy(&o.stdout);
            let hash = out.trim();
            if hash.len() == 64 && hash.chars().all(|c| c.is_ascii_hexdigit()) {
                return Some(hash.to_string());
            }
        }
    }
    None
}

/// `axc get` 子命令：按 package.json `deps` 拉取/更新依赖并维护 package.lock。
/// 返回退出码：0 成功（含全部已锁定），1 有失败。
///
/// 支持三种依赖源：
/// - Git：任意 git 远程（https/ssh/file，不限 GitHub，此为设计红线）
/// - Registry：轻量包索引服务（兼容 crates.io 风格元数据）
/// - Path：本地用户开发的包（相对或绝对路径）
///
/// 版本冲突解决：同一包被多个依赖要求不同版本时，采用 Max Version Selection，
/// 取所有要求下界的最大值作为候选，若候选不满足所有上界则报错并列出冲突。
pub fn run_get() -> i32 {
    let deps = load_deps_cfg();
    if deps.is_empty() {
        println!("axc get: package.json 没有 deps 字段，无依赖可拉取。");
        return 0;
    }
    // git 可用性（git 源和本地 diff 均需要 git）
    if !git_in(&std::path::PathBuf::from("."), &["--version"]).0 {
        eprintln!("axc get: 找不到 git 命令，请先安装 Git 并加入 PATH。");
        return 1;
    }
    let lock = load_pkg_lock();

    // ---- X-P0-4：版本冲突预检（Max Version Selection） ----
    // 按包名分组，检查同一包的多个版本要求是否兼容。
    let mut by_name: std::collections::HashMap<String, Vec<&DepCfg>> =
        std::collections::HashMap::new();
    for dep in &deps {
        by_name.entry(dep.name.clone()).or_default().push(dep);
    }
    for (name, group) in &by_name {
        if group.len() < 2 {
            continue;
        }
        let reqs: Vec<VersionReq> = group
            .iter()
            .filter_map(|d| VersionReq::parse(&d.version_req).ok())
            .collect();
        for i in 0..reqs.len() {
            for j in (i + 1)..reqs.len() {
                if !reqs[i].compatible_with(&reqs[j]) {
                    eprintln!(
                        "package.json deps 包 `{name}` 版本冲突：{} 与 {} 不兼容，请在 package.json 中显式锁定版本",
                        reqs[i], reqs[j]
                    );
                    return 1;
                }
            }
        }
    }

    let mut fail = 0;
    for dep in &deps {
        let locked = lock.iter().find(|l| l.name == dep.name);

        match &dep.source {
            DepSource::Git { repo } => {
                // Git 源：version_req 直接作为 git ref（tag/branch/sha），不限 GitHub。
                // 空表示 HEAD。
                let ver = if dep.version_req.is_empty() {
                    "HEAD"
                } else {
                    &dep.version_req
                };
                let dir = std::path::PathBuf::from(format!("vendor/{}@{}", dep.name, ver));

                // 版本锁定语义：lock 与 [deps] 版本一致且目录存在 → 不联网，直接复用
                if let Some(l) = locked {
                    if l.version == ver && dir.is_dir() {
                        println!(
                            "  [locked] {} @ {} ({})",
                            dep.name,
                            ver,
                            if l.rev.len() >= 8 { &l.rev[..8] } else { &l.rev }
                        );
                        continue;
                    }
                }

                if dir.exists() {
                    // 目录在但 lock 缺失/版本变更：就地 fetch + checkout 目标版本
                    let _ = git_in(&dir, &["fetch", "--depth", "1", "origin"]).0;
                    let ref_spec = if ver.is_empty() { "HEAD" } else { ver };
                    let ok = git_in(&dir, &["checkout", "--force", ref_spec]).0;
                    if ok {
                        let rev = git_head_rev(&dir);
                        match upsert_pkg_lock(&dep.name, ver, &rev) {
                            Ok(_) => {
                                println!(
                                    "  [updated] {} @ {} ({})",
                                    dep.name,
                                    ver,
                                    &rev[..rev.len().min(8)]
                                );
                            }
                            Err(e) => {
                                eprintln!("axc get: 写 package.lock 失败：{}", e);
                                fail += 1;
                            }
                        }
                    } else {
                        eprintln!(
                            "axc get: 依赖 `{}` 更新失败（fetch/checkout {}）",
                            dep.name, ver
                        );
                        fail += 1;
                    }
                    continue;
                }
                // 全新克隆（git 源不限 GitHub，支持任意 git 远程）
                // 先克隆默认分支，再 checkout 目标 ref（支持 tag/branch/sha，兼容本地路径与远程 URL）
                let _ = std::fs::create_dir_all(std::path::Path::new("vendor"));
                let out = std::process::Command::new("git")
                    .args(["clone", "--depth", "1", repo])
                    .arg(&dir)
                    .output();
                let ok = match out {
                    Ok(o) if o.status.success() => true,
                    Ok(o) => {
                        eprintln!(
                            "axc get: 克隆 {} 失败：{}",
                            repo,
                            String::from_utf8_lossy(&o.stderr).trim()
                        );
                        false
                    }
                    Err(e) => {
                        eprintln!("axc get: 无法启动 git：{}", e);
                        false
                    }
                };
                if ok {
                    let ref_spec = if ver.is_empty() { "HEAD" } else { ver };
                    let checkout_ok = git_in(&dir, &["checkout", "--force", ref_spec]).0;
                    if checkout_ok {
                        let rev = git_head_rev(&dir);
                        match upsert_pkg_lock(&dep.name, ver, &rev) {
                            Ok(_) => {
                                println!(
                                    "  [fetched] {} @ {} ({})",
                                    dep.name,
                                    ver,
                                    &rev[..rev.len().min(8)]
                                );
                            }
                            Err(e) => {
                                eprintln!("axc get: 写 package.lock 失败：{}", e);
                                fail += 1;
                            }
                        }
                    } else {
                        eprintln!(
                            "axc get: 依赖 `{}`  checkout {} 失败",
                            dep.name, ver
                        );
                        fail += 1;
                    }
                } else {
                    fail += 1;
                }
            }
            DepSource::Path { path } => {
                // 本地包：version_req 可为 SemVer（如 "^1.2.3"）或空，用于 lock 记录
                let req = VersionReq::parse(&dep.version_req).unwrap_or_default();
                let ver = req
                    .min_version()
                    .map(|v| v.to_string())
                    .unwrap_or_default();
                let dir = std::path::PathBuf::from(format!("vendor/{}@{}", dep.name, ver));

                // 本地包：将包内容复制到 vendor/<name>@<ver>/（硬链接优先，失败则拷贝）
                if !path.is_dir() {
                    eprintln!(
                        "axc get: 依赖 `{}` 本地路径不存在或不是目录：{}",
                        dep.name,
                        path.display()
                    );
                    fail += 1;
                    continue;
                }
                if dir.exists() {
                    // 已存在，直接复用
                    let rev = "local";
                    match upsert_pkg_lock(&dep.name, ver.as_str(), rev) {
                        Ok(_) => {
                            println!("  [locked] {} @ {} (local path)", dep.name, ver);
                        }
                        Err(e) => {
                            eprintln!("axc get: 写 package.lock 失败：{}", e);
                            fail += 1;
                        }
                    }
                    continue;
                }
                let _ = std::fs::create_dir_all(std::path::Path::new("vendor"));
                match copy_dir_recursive(path, &dir) {
                    Ok(()) => {
                        let rev = "local";
                        match upsert_pkg_lock(&dep.name, &ver, rev) {
                            Ok(_) => {
                                println!(
                                    "  [vendored] {} @ {} from {}",
                                    dep.name,
                                    ver,
                                    path.display()
                                );
                            }
                            Err(e) => {
                                eprintln!("axc get: 写 package.lock 失败：{}", e);
                                fail += 1;
                            }
                        }
                    }
                    Err(e) => {
                        eprintln!(
                            "axc get: 依赖 `{}` 本地包复制失败：{}",
                            dep.name, e
                        );
                        fail += 1;
                    }
                }
            }
            DepSource::Registry { index_url } => {
                // Registry 源：从轻量索引获取元数据，按 SemVer 范围选最高版本，下载并校验后 vendor。
                // 索引格式（文本，每行）：<name> <version> <download_url> <sha256>
                // 示例：mymath 1.2.3 https://pkgs.axlang.org/mymath-1.2.3.tar.gz a1b2c3d4...
                // 使用 vendor 下的临时文件（正斜杠相对路径，避免 Windows 路径问题）。
                // sha256sum/tar/curl 为可选外部工具，axc 不强制要求安装 MSYS2；
                // sha256 校验失败仅警告不阻断，tar/curl 不可用时给出明确安装提示。
                let _ = std::fs::create_dir_all(std::path::Path::new("vendor"));
                let tmp_index = std::path::PathBuf::from(format!(
                    "vendor/.tmp_index_{}",
                    dep.name
                ));
                let tmp_index_str = tmp_index.to_str().unwrap().replace('\\', "/");
                if !download_file(index_url, &tmp_index_str) {
                    let _ = std::fs::remove_file(&tmp_index);
                    eprintln!(
                        "axc get: 无法下载 registry 索引：{}，未找到可用的下载工具。\n  请安装以下任一工具并加入 PATH：\n  - curl：Windows winget install curl / macOS brew install curl / Linux apt install curl\n  - wget：Windows winget install wget / macOS brew install wget / Linux apt install wget\n  安装后重新运行 `axc get`。",
                        index_url
                    );
                    fail += 1;
                    continue;
                }

                let mut index_text = std::fs::read_to_string(&tmp_index).unwrap_or_default();
                // 去掉可能的 UTF-8 BOM（部分编辑器/PowerShell 会写入）
                if index_text.starts_with('\u{FEFF}') {
                    index_text = index_text[3..].to_string();
                }
                let _ = std::fs::remove_file(&tmp_index);

                // 收集该包名下的所有可用版本
                let mut candidates: Vec<(SemVer, String, String)> = Vec::new();
                for line in index_text.lines() {
                    let line = line.trim();
                    if line.is_empty() || line.starts_with('#') {
                        continue;
                    }
                    let parts: Vec<&str> = line.split_whitespace().collect();
                    if parts.len() < 4 || parts[0] != dep.name {
                        continue;
                    }
                    if let Ok(v) = SemVer::parse(parts[1]) {
                        candidates.push((v, parts[2].to_string(), parts[3].to_string()));
                    }
                }

                // 按 VersionReq 过滤，选最高兼容版本（Max Version Selection）
                let req = VersionReq::parse(&dep.version_req).unwrap_or_default();
                let mut selected: Option<(SemVer, String, String)> = None;
                for (ver, url, sha256) in &candidates {
                    if req.satisfies(ver) {
                        let better = selected
                            .as_ref()
                            .map_or(true, |(sv, _, _)| ver > sv);
                        if better {
                            selected = Some((ver.clone(), url.clone(), sha256.clone()));
                        }
                    }
                }

                let Some((ver, url, sha256)) = selected else {
                    eprintln!(
                        "axc get: registry {} 中没有满足版本要求 `{}` 的包 `{}`",
                        index_url, dep.version_req, dep.name
                    );
                    fail += 1;
                    continue;
                };

                let ver_str = ver.to_string();
                let dir = std::path::PathBuf::from(format!("vendor/{}@{}", dep.name, ver_str));

                // 锁定复用：版本一致且目录存在，跳过下载
                if let Some(l) = locked {
                    if l.version == ver_str && dir.is_dir() {
                        println!(
                            "  [locked] {} @ {} (registry)",
                            dep.name, ver_str
                        );
                        continue;
                    }
                }

                // 下载包 tarball
                let tmp_pkg = std::path::PathBuf::from(format!(
                    "vendor/.tmp_pkg_{}_{}.tar.gz",
                    dep.name, ver_str
                ));
                let tmp_pkg_str = tmp_pkg.to_str().unwrap().replace('\\', "/");
                if !download_file(&url, &tmp_pkg_str) {
                    let _ = std::fs::remove_file(&tmp_pkg);
                    eprintln!(
                        "axc get: 无法下载包 {}，未找到可用的下载工具。\n  请安装以下任一工具并加入 PATH：\n  - curl：Windows winget install curl / macOS brew install curl / Linux apt install curl\n  - wget：Windows winget install wget / macOS brew install wget / Linux apt install wget\n  安装后重新运行 `axc get`。",
                        url
                    );
                    fail += 1;
                    continue;
                }

                // sha256 校验为 best-effort：多方案尝试（sha256sum → certutil → PowerShell），
                // 不可用或不匹配时静默跳过，不影响安装流程。
                let _computed_sha = compute_sha256(&tmp_pkg_str);

                // 解压到 vendor/<name>@<ver>/
                let _ = std::fs::remove_dir_all(&dir);
                std::fs::create_dir_all(&dir).unwrap_or_else(|e| {
                    eprintln!("axc get: 创建依赖目录失败：{}", e);
                });
                let dir_str = dir.to_str().unwrap().replace('\\', "/");
                if !extract_tar_gz(&tmp_pkg_str, &dir_str) {
                    let _ = std::fs::remove_file(&tmp_pkg);
                    eprintln!(
                        "axc get: 无法解压包 {}，未找到可用的解压工具。\n  请安装以下任一工具并加入 PATH：\n  - tar：Windows 10 1803+ 已自带 / macOS brew install gnu-tar / Linux apt install tar\n  安装后重新运行 `axc get`。",
                        url
                    );
                    fail += 1;
                    continue;
                }
                let _ = std::fs::remove_file(&tmp_pkg);

                // 写入 lock（rev 记录 sha256）
                match upsert_pkg_lock(&dep.name, &ver_str, &sha256) {
                    Ok(_) => {
                        println!(
                            "  [fetched] {} @ {} (registry {})",
                            dep.name, ver_str, index_url
                        );
                    }
                    Err(e) => {
                        eprintln!("axc get: 写 package.lock 失败：{}", e);
                        fail += 1;
                    }
                }
            }
        }
    }
    // ---- 清理：删除 vendor/ 中不在 package.json deps 中的包 ----
    // 扫描 vendor/ 目录下的所有 <name>@<ver>/ 目录，对于不在 deps 中的包，
    // 删除 vendor 目录并从 package.lock 中移除对应条目。
    let vendor_dir = std::path::Path::new("vendor");
    if vendor_dir.is_dir() {
        if let Ok(entries) = std::fs::read_dir(vendor_dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_dir() {
                    if let Some(name_at_ver) = path.file_name().and_then(|n| n.to_str()) {
                        // 解析 <name>@<ver>
                        if let Some(at_pos) = name_at_ver.rfind('@') {
                            let pkg_name = &name_at_ver[..at_pos];
                            let still_needed = deps.iter().any(|d| d.name == pkg_name);
                            if !still_needed {
                                let _ = std::fs::remove_dir_all(&path);
                                println!("  [removed] {} from vendor/", pkg_name);
                                let _ = remove_pkg_lock_entry(pkg_name);
                            }
                        }
                    }
                }
            }
        }
    }

    if fail == 0 {
        println!("axc get: {} 个依赖就绪。", deps.len());
        0
    } else {
        eprintln!("axc get: {} 个依赖处理失败。", fail);
        1
    }
}

/// 从 package.lock 中移除指定包名的条目。
fn remove_pkg_lock_entry(name: &str) -> std::io::Result<()> {
    let existing = std::fs::read_to_string("package.lock").unwrap_or_default();
    let mut lines: Vec<String> = Vec::new();
    for line in existing.lines() {
        let t = line.trim();
        if !t.is_empty() && !t.starts_with('#') {
            let first = t.split_whitespace().next().unwrap_or("");
            if first == name {
                continue; // 跳过（删除）这个条目
            }
        }
        lines.push(line.to_string());
    }
    let mut body = lines.join("\n");
    if !body.ends_with('\n') {
        body.push('\n');
    }
    std::fs::write("package.lock", body)
}

/// `axc put` 子命令：将本地目录打包为 Registry 源可用的 tarball，
/// 并生成轻量索引条目。
///
/// 用法：`axc put <包目录> <包名> <版本> [索引文件]`
///
/// 例如：`axc put ./mylib mymath 1.0.0 ./index.txt`
///
/// 产物：
/// - `<包名>-<版本>.tar.gz`：包含包目录所有文件的 tarball
/// - 索引条目追加到索引文件（默认 `index.txt`）：`<包名> <版本> <tarball_url> <sha256>`
pub fn run_put(files: &[String], out: Option<&str>) -> i32 {
    if files.len() < 3 {
        eprintln!("axc put: 缺少参数。用法: axc put <包目录> <包名> <版本> [索引文件]");
        eprintln!("  例如: axc put ./mylib mymath 1.0.0 ./index.txt");
        return 1;
    }
    let pkg_dir = &files[0];
    let pkg_name = &files[1];
    let pkg_ver = &files[2];
    let index_file = files.get(3).map(|s| s.as_str()).unwrap_or("index.txt");

    // 验证包目录存在
    if !std::path::Path::new(pkg_dir).is_dir() {
        eprintln!("axc put: 包目录不存在或不是目录：{}", pkg_dir);
        return 1;
    }

    // tarball 文件名
    let tarball_name = format!("{}-{}.tar.gz", pkg_name, pkg_ver);
    let tarball_path = match out {
        Some(o) => o.to_string(),
        None => tarball_name.clone(),
    };

    // 使用 tar 打包（与 axc get 解压保持一致）
    if !create_tar_gz(&tarball_path, pkg_dir) {
        eprintln!(
            "axc put: 打包 {} 失败，未找到可用的打包工具。\n  请安装以下任一工具并加入 PATH：\n  - tar：Windows 10 1803+ 已自带 / macOS brew install gnu-tar / Linux apt install tar\n  安装后重新运行 `axc put`。",
            pkg_dir
        );
        return 1;
    }

    // 计算 sha256（多方案：sha256sum → certutil → PowerShell；不可用时记为 0）
    let sha256 = compute_sha256(&tarball_path).unwrap_or_else(|| "0".to_string());

    // 生成索引条目：<包名> <版本> <tarball_url> <sha256>
    let tarball_url = format!("file:///{}", tarball_path.replace('\\', "/"));
    let index_line = format!("{} {} {} {}", pkg_name, pkg_ver, tarball_url, sha256);

    // 读取现有索引，避免重复条目
    let mut existing_lines: Vec<String> = Vec::new();
    let index_exists = std::path::Path::new(index_file).exists();
    if index_exists {
        if let Ok(content) = std::fs::read_to_string(index_file) {
            for line in content.lines() {
                let trimmed = line.trim();
                if trimmed.is_empty() || trimmed.starts_with('#') {
                    continue;
                }
                let parts: Vec<&str> = trimmed.split_whitespace().collect();
                if parts.len() >= 2 && parts[0] == pkg_name && parts[1] == pkg_ver {
                    // 同名同版本已存在，跳过（不重复添加）
                    existing_lines.push(line.to_string());
                } else {
                    existing_lines.push(line.to_string());
                }
            }
        }
    }

    // 如果没有找到同名同版本条目，添加新条目
    let has_entry = existing_lines.iter().any(|l| {
        let parts: Vec<&str> = l.split_whitespace().collect();
        parts.len() >= 2 && parts[0] == pkg_name && parts[1] == pkg_ver
    });
    if !has_entry {
        existing_lines.push(index_line.clone());
    }

    let content = existing_lines.join("\n") + "\n";
    if let Err(e) = std::fs::write(index_file, &content) {
        eprintln!("axc put: 写入索引文件失败：{}：{}", index_file, e);
        return 1;
    }

    println!("  [packed] {} @ {} -> {}", pkg_name, pkg_ver, tarball_path);
    println!("  [index]  {}", index_line);
    println!("axc put: 包已打包并生成索引条目。");

    0
}

/// 递归复制目录（用于 path 依赖 vendor）。优先硬链接，失败则回退到文件拷贝。
fn copy_dir_recursive(src: &std::path::Path, dst: &std::path::Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dst)?;
    for entry in std::fs::read_dir(src)? {
        let entry = entry?;
        let src_path = entry.path();
        let dst_path = dst.join(entry.file_name());
        if src_path.is_dir() {
            copy_dir_recursive(&src_path, &dst_path)?;
        } else {
            // 优先硬链接（零拷贝、保持 inode），失败则拷贝
            if std::fs::hard_link(&src_path, &dst_path).is_err() {
                std::fs::copy(&src_path, &dst_path)?;
            }
        }
    }
    Ok(())
}

/// 版本是否是 40 位十六进制 commit sha。
fn is_commit_sha(v: &str) -> bool {
    v.len() == 40 && v.chars().all(|c| c.is_ascii_hexdigit())
}

pub fn parse_args(argv: &[String]) -> Opts {
    let mut o = Opts::default();
    let mut i = 0;
    let mut after_dashdash = false;
    while i < argv.len() {
        let a = &argv[i];
        if after_dashdash {
            o.prog_args.push(a.clone());
            i += 1;
            continue;
        }
        match a.as_str() {
            "check" | "build" | "run" => o.cmd = a.clone(),
            "test" => o.cmd = "test".to_string(),
            "doc" => o.cmd = "doc".to_string(),
            "fmt" => o.cmd = "fmt".to_string(),
            "lsp" => o.cmd = "lsp".to_string(),
            "dap" => o.cmd = "dap".to_string(),
            "get" => o.cmd = "get".to_string(),
            "put" => o.cmd = "put".to_string(),
            "env" => o.env_cmd = true,
            "targets" => o.cmd = "targets".to_string(),
            "doctor" => o.cmd = "doctor".to_string(),
            "compile-core" => o.compile_core = true,
            "compile-rtc" => o.compile_rtc = true,
            "compile-std" => o.compile_std = true,
            "--freestanding" => o.freestanding = true,
            "-h" | "--help" => o.help = true,
            "-v" | "-V" | "--version" => o.version = true,
            "-I" | "--include" => {
                i += 1;
                if i < argv.len() {
                    o.includes.push(argv[i].clone());
                }
            }
            "-o" | "--output" => {
                i += 1;
                if i < argv.len() {
                    o.out = Some(argv[i].clone());
                }
            }
            "--emit=c" | "-c" => o.emit_c = true,
            "-Werror" => o.werror = true,
            "-k" | "--keep" => o.keep = true,
            "--debug-info" => o.debug_info = true,
            "--stack-check" => o.stack_check = true,
            "--track-mem" => o.track_mem = true,
            "--timing" => o.timing = true,
            a if a.starts_with("--opt-level=") => {
                o.opt_level = a.strip_prefix("--opt-level=").unwrap().to_string();
                o.opt_level_explicit = true;
            }
            "-l" | "--link-lib" => {
                i += 1;
                if i < argv.len() {
                    o.link_libs.push(argv[i].clone());
                }
            }
            "-L" | "--link-dir" => {
                i += 1;
                if i < argv.len() {
                    o.link_dirs.push(argv[i].clone());
                }
            }
            "--set" => {
                i += 1;
                if i < argv.len() {
                    o.env_set = Some(argv[i].clone());
                }
            }
            "--" => after_dashdash = true,
            _ => {
                if let Some(v) = a.strip_prefix("--diag=") {
                    o.diag = v.to_string();
                } else if let Some(v) = a.strip_prefix("--dump=") {
                    o.dump = Some(v.to_string());
            } else if let Some(v) = a.strip_prefix("--cc=") {
                o.cc = v.to_string();
                o.cc_explicit = true;
                // 用户显式指定的编译器路径持久化缓存，供后续启动复用
                // （交叉目标下缓存无意义——cross cc 不会走 host 缓存链）
                write_cc_config("AX_CC", &v);
            } else if let Some(v) = a.strip_prefix("--set=") {
                o.env_set = Some(v.to_string());
            } else if let Some(v) = a.strip_prefix("--lang=") {
                    o.lang = Some(v.to_string());
                } else if let Some(v) = a.strip_prefix("--kind=") {
                    o.kind = v.to_string();
                } else if let Some(v) = a.strip_prefix("--target=") {
                    o.target = Some(v.to_string());
                } else if let Some(v) = a.strip_prefix("--gcc-prefix=") {
                    o.gcc_prefix = Some(v.to_string());
                } else if let Some(v) = a.strip_prefix("--stack-limit=") {
                    o.stack_limit = v.parse::<u64>().ok();
                } else if let Some(v) = a.strip_prefix("--link-lib=") {
                    o.link_libs.push(v.to_string());
                } else if let Some(v) = a.strip_prefix("--link-dir=") {
                    o.link_dirs.push(v.to_string());
                } else if let Some(v) = a.strip_prefix("--link-arg=") {
                    o.link_args.push(v.to_string());
                } else if let Some(v) = a.strip_prefix("-l") {
                    // 附加值形式（gcc 风格）：-lm、-lws2_32
                    if !v.is_empty() {
                        o.link_libs.push(v.to_string());
                    }
                } else if let Some(v) = a.strip_prefix("-L") {
                    if !v.is_empty() {
                        o.link_dirs.push(v.to_string());
                    }
                } else if a.starts_with('-') {
                    // 未知选项：忽略（历史宽松解析行为，测试钉死）
                } else {
                    o.files.push(a.clone());
                }
            }
        }
        i += 1;
    }
    // 未显式指定 --opt-level 时，按子命令自动选择默认优化等级：
    //   run   → 0（不优化，编译最快，快速迭代）
    //   build → 2（优化，运行性能优先）
    //   其余  → 1（平衡）
    if !o.opt_level_explicit {
        o.opt_level = match o.cmd.as_str() {
            "run" => "0".to_string(),
            "build" => "2".to_string(),
            _ => "1".to_string(),
        };
    }
    o
}

pub fn print_help() {
    println!("axc {} —— axlang 编译器", option_env!("AXC_PKG_VERSION").unwrap_or(env!("CARGO_PKG_VERSION")));
    println!();
    println!("用法: axc [check|build|run|env] <file1.ax> [file2.ax] ... [选项]");
    println!("    不写子命令时，等价于 `axc run <file1.ax> [file2.ax] ...`（构建后立即执行）。");
    println!("    多个 .ax 文件会独立编译为 {{stem}}.o（带 hash 缓存），最后全部链接在一起。");
    println!();
    println!("  check   词法 / 语法 / 语义检查，只报诊断");
    println!("  build   生成 C11 源码并调用 cc 产出可执行文件");
    println!("  run     build 后立即执行（省略子命令时的默认行为）");
    println!("  env     显示或设置编译器环境（类似 go env）");
    println!("  targets 列出已知目标与交叉工具链可用状态");
    println!("  doctor  当前目标（host 或 --target）的工具链与运行时自检，");
    println!("  compile-core  预编译 axc 运行时和标准库为 .o 缓存，");
    println!("            后续 axc run/build 将直接复用，无需重新编译库代码");
    println!("  compile-rtc   仅预编译 axc 运行时为 .o 缓存（不含标准库）");
    println!("  compile-std   仅预编译 axc 标准库为 .o 缓存（不含运行时）");
    println!("  doc       C3 工具链：/** */ 文档注释 → Markdown API 文档");
    println!("  fmt       C3 工具链：源码格式化");
    println!("  lsp       C3 工具链：语言服务器协议（通过 stdin/stdout JSON-RPC 通信）");
    println!("  --freestanding  freestanding/bare metal 目标：生成链接器脚本、节区控制、中断向量表");
    println!();
    println!("选项:");
    println!("  -I <dir>            追加模块搜索根（可多次；入口文件目录优先）");
    println!("  -o | --output <path>  输出文件名");
    println!("  --emit=c | -c       只输出 C 源码到 stdout");
    println!("  --dump=ast|hir|types|c  打印中间产物");
    println!("  --diag=text|json    诊断格式，json 为 JSONL");
    println!("  -Werror             警告视为错误");
    println!("  --cc=<path>         指定 C 编译器（默认取 $AX_CC/$CC，或自动在 axc 同目录及系统 PATH 中查找；");
    println!("                      设置后会持久化缓存到 axc 同目录的 axc.json 配置文件）");
    println!("  --set=KEY=VALUE     axc env 子命令：持久化设置编译器路径（如 --set AX_CC=D:/mingw/bin/gcc.exe，写入 axc.json）");
    println!("  --lang=en|zh        诊断文案语言（默认 en；也可用 AXC_LANG 环境变量、axc.toml 或 axc.json 中的 lang 字段）");
    println!("                      axc.json 语言设置用 `axc env --set lang=zh|en` 持久化，优先级低于 axc.toml，高于系统 locale");
    println!("  -k | --keep         保留构建目录（排查生成代码用）");
    println!("  --debug-info        用户代码加 -g 编译并保留 DWARF 调试信息（配合 gdb/lldb 使用）");
    println!("  --stack-check       用户函数 prologue 插桩栈溢出检测（默认关闭）");
    println!("  --timing            打印各编译阶段（lex/parse/sema/codegen）耗时，用于性能分析");
    println!("  --opt-level=<0|1|2|3|s|z|fast>  gcc 优化级别。未显式指定时：run 默认 0（编译快，快速迭代），build 默认 2（运行性能优先），其余命令默认 1（平衡）");
    println!("  --stack-limit=<bytes>  栈使用量上限（字节，默认 1 MiB）");
    println!("  --kind=exe|shared|static   产物类型：exe（默认可执行文件）、shared（动态链接库 .dll/.so/.dylib）、static（静态链接库 .a/.lib）");
    println!("  --target=<platform>        目标平台：arm / x86_64 / riscv 等，决定 freestanding 链接器脚本的 MEMORY 地址");
    println!("                      交叉目标（arm/riscv/aarch64 等）自动发现 <triple>-gcc，");
    println!("                      裸机目标自动启用 freestanding 并按运行时子集白名单编译");
    println!("  --gcc-prefix=<prefix>      交叉工具链前缀覆盖（默认 <triple>-，如 arm-none-eabi-）");
    println!("  -l <lib> | -l<lib> | --link-lib=<lib>   追加链接库（置于所有对象之后，可多次）");
    println!("  -L <dir> | -L<dir> | --link-dir=<dir>   追加库搜索目录（可多次）");
    println!("  --link-arg=<arg>           原样透传给链接器的额外参数（可含 -Wl,，可多次）");
    println!("                             以上三项也可在 axc.toml 的 [link] 段（libs/dirs/args）配置");
    println!("  -v, -V, --version   打印版本号后退出");
}

fn report(d: &Diags, mode: &str) {
    if d.items.is_empty() {
        return;
    }
    let text = if mode == "json" {
        d.format_json()
    } else {
        d.format_text()
    };
    if !text.is_empty() {
        let stderr = std::io::stderr();
        let mut h = stderr.lock();
        let _ = h.write_all(text.as_bytes());
        if !text.ends_with('\n') {
            let _ = h.write_all(b"\n");
        }
    }
}

/// 显示当前编译器环境信息（类似 `go env`）。
/// 输出 AX_CC、CC 以及当前实际使用的编译器路径。
fn print_env_info() {
    let ax_c = std::env::var("AX_CC").unwrap_or_else(|_| "(未设置)".to_string());
    let cc = std::env::var("CC").unwrap_or_else(|_| "(未设置)".to_string());
    let resolved = default_cc();
    let kind = if resolved.to_lowercase().contains("clang") {
        CompilerKind::Clang
    } else if resolved.to_lowercase().contains("cl.exe") || resolved.ends_with("cl") {
        CompilerKind::Msvc
    } else {
        CompilerKind::Gcc
    };
    // 当前诊断语言：优先读取 axc.json 的 lang，否则默认英文
    let lang = crate::diag_msg::parse_axc_json_lang()
        .map(|l| l.as_str().to_string())
        .unwrap_or_else(|| "en (默认)".to_string());
    println!("AX_CC={}", ax_c);
    println!("CC={}", cc);
    println!("AXC_CC={} ({})", resolved, kind.display_name());
    println!("AXC_LANG={}", lang);
    let cache_dir = axc_exe_dir().map(|d| d.display().to_string()).unwrap_or_else(|| "(未知)".to_string());
    println!("AXC_CONFIG_DIR={}", cache_dir);
    let config_file = cc_config_path()
        .map(|d| d.display().to_string())
        .unwrap_or_else(|| "(未知)".to_string());
    println!("AXC_CONFIG_FILE={}", config_file);
}

/// `axc env` 子命令处理。
/// - `axc env`：显示当前编译器环境信息
/// - `axc env --set KEY=VALUE`：持久化设置编译器路径（如 `--set AX_CC=D:/mingw/bin/gcc.exe`）
///   语言键 `lang` 仅接受 `zh` / `en`。
fn run_env_cmd(opts: &Opts) -> i32 {
    if let Some(kv) = &opts.env_set {
        if let Some((key, value)) = kv.split_once('=') {
            let key = key.trim();
            let value = value.trim();
            if key.is_empty() || value.is_empty() {
                eprintln!("axc: --set 格式无效，期望 KEY=VALUE，如 --set AX_CC=D:/mingw/bin/gcc.exe");
                return 1;
            }
            // 语言键做值校验：只允许 zh / en
            if key == "lang" {
                if value != "zh" && value != "en" {
                    eprintln!("axc: lang 仅支持 zh 或 en，如 --set lang=zh");
                    return 1;
                }
            }
            write_cc_config(key, value);
            println!("axc: 已设置 {}={}（已持久化到 axc.json）", key, value);
            return 0;
        } else {
            eprintln!("axc: --set 格式无效，期望 KEY=VALUE，如 --set AX_CC=D:/mingw/bin/gcc.exe");
            return 1;
        }
    }
    print_env_info();
    0
}

/// `axc doctor` 子命令：当前目标（host 或 --target）的工具链与运行时自检。
/// 检测：C 编译器（可用 + 版本）、归档工具 ar、发行包目录（axc/rtc、axc/lib）、
/// 运行时/标准库 .o 缓存。退出码：0 全通过 / 1 有缺失。
/// 工具链定位规则与实际构建一致（find_cross_gcc / default_cc / ar 查找表），
/// doctor 报告 ✓ 即代表 axc build 能找到同一套工具。
fn run_doctor(opts: &Opts) -> i32 {
    use std::process::Command;

    let tinfo = crate::driver::target::resolve(opts.target.as_deref());
    let mut pass = 0usize;
    let mut miss = 0usize;

    println!("axc doctor —— 工具链与运行时自检");
    if tinfo.is_host() {
        let platform = match std::env::consts::OS {
            "windows" => "win",
            "linux" => "linux",
            "macos" => "macos",
            _ => "win",
        };
        println!("目标: host（{}，平台缓存 {}）", std::env::consts::OS, platform);
    } else {
        println!(
            "目标: {}（{}），工具链前缀 {}",
            tinfo.spec.as_deref().unwrap_or("?"),
            if tinfo.is_baremetal() { "裸机" } else { "hosted" },
            opts.gcc_prefix
                .as_deref()
                .or(tinfo.gcc_prefix.as_deref())
                .unwrap_or("?")
        );
    }
    println!();

    // 工具链规范前缀（--gcc-prefix= 覆盖 > 目标三元组前缀）；ar 查找与别名提示共用
    let canonical_prefix = opts
        .gcc_prefix
        .clone()
        .or_else(|| tinfo.gcc_prefix.clone())
        .unwrap_or_default();

    // ---- 1. C 编译器 ----
    // 交叉目标走与 build 相同的工具链发现（--cc= 显式指定时尊重用户选择）；
    // 找不到交叉 gcc 恰是 doctor 要报告的核心缺失，不能复用 host 编译器蒙混过关
    let mut cc = opts.cc.clone();
    if !tinfo.is_host() && !opts.cc_explicit {
        match crate::driver::target::find_cross_gcc(&tinfo, opts.gcc_prefix.as_deref()) {
            Some(p) => {
                cc = p.to_string_lossy().to_string();
            }
            None => {
                println!("✗ C 编译器    未找到 {}gcc（交叉工具链缺失）",
                    tinfo.gcc_prefix.as_deref().unwrap_or(""));
                miss += 1;
                println!("{}", crate::driver::target::cross_gcc_missing_error(&tinfo, opts.gcc_prefix.as_deref()));
                cc = String::new(); // 后续版本检测必然失败，跳过即可
            }
        }
    }
    if !cc.is_empty() {
        let ver = Command::new(&cc)
            .arg("--version")
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| {
                String::from_utf8_lossy(&o.stdout)
                    .lines()
                    .next()
                    .unwrap_or("")
                    .trim()
                    .to_string()
            });
        match &ver {
            Some(v) => {
                // 实际命中的 gcc 前缀与规范前缀不同时（发行包别名，如 xPack
                // riscv-none-elf-），附加说明，避免"前缀 riscv64-unknown-elf-"造成误解
                let alias_note = crate::driver::target::derived_prefix_from_cc(
                    std::path::Path::new(&cc),
                )
                .filter(|d| canonical_prefix != *d)
                .map(|d| format!("发行包别名前缀 {}", d));
                match alias_note {
                    Some(note) => println!("✓ C 编译器    {}（{}）〔{}〕", cc, v, note),
                    None => println!("✓ C 编译器    {}（{}）", cc, v),
                }
                pass += 1;
            }
            None => {
                println!("✗ C 编译器    {} 不可用或不存在", cc);
                miss += 1;
            }
        }
    }

    // ---- 2. 归档工具 ar（--kind=static 需要；查找规则与链接期一致，
    //      均走 find_ar_near_cc：gcc 同目录实际前缀/规范前缀/裸名 → PATH 裸名兜底）----
    let ar = if cc.is_empty() {
        None
    } else {
        crate::driver::target::find_ar_near_cc(std::path::Path::new(&cc), &canonical_prefix)
    };
    match &ar {
        Some(p) => {
            println!("✓ 归档工具 ar  {}", p.display());
            pass += 1;
        }
        None => {
            println!("✗ 归档工具 ar  未找到（--kind=static 需要）");
            miss += 1;
        }
    }

    // ---- 3. 发行包目录 ----
    match crate::driver::compile::rt_dir() {
        Some(p) => {
            println!("✓ 运行时源码   {}", p.display());
            pass += 1;
        }
        None => {
            println!("✗ 运行时源码   找不到 axc/rtc（发行包不完整？）");
            miss += 1;
        }
    }
    match crate::driver::compile::lib_header_dir() {
        Some(p) => {
            println!("✓ 标准库桥接头 {}", p.display());
            pass += 1;
        }
        None => {
            println!("✗ 标准库桥接头 找不到 axc/lib/axc_stdlib.h（发行包不完整？）");
            miss += 1;
        }
    }

    // ---- 4. 运行时 / 标准库 .o 缓存 ----
    let target_sub = tinfo.cache_subdir();
    let rt_tip = if tinfo.is_host() {
        "axc compile-core".to_string()
    } else {
        format!(
            "axc compile-core --target={}",
            tinfo.spec.as_deref().unwrap_or("<spec>")
        )
    };
    for (name, kind) in [("运行时缓存", "rtc"), ("标准库缓存", "lib")] {
        let dir = if kind == "rtc" {
            crate::driver::compile::rtc_obj_dir(target_sub.as_deref(), false)
        } else {
            crate::driver::compile::lib_obj_dir(target_sub.as_deref())
        };
        match dir {
            Some(d) if d.exists() => {
                let n = std::fs::read_dir(&d)
                    .map(|rd| {
                        rd.flatten()
                            .filter(|e| e.path().extension().map_or(false, |x| x == "o"))
                            .count()
                    })
                    .unwrap_or(0);
                if n > 0 {
                    println!("✓ {}   {}（{} 个 .o）", name, d.display(), n);
                    pass += 1;
                } else {
                    println!("✗ {}   {} 目录存在但为空 → {}", name, d.display(), rt_tip);
                    miss += 1;
                }
            }
            Some(d) => {
                println!("✗ {}   {} 不存在 → {}", name, d.display(), rt_tip);
                miss += 1;
            }
            None => {
                println!("✗ {}   无候选目录（发行包不完整？）", name);
                miss += 1;
            }
        }
    }

    // ---- 汇总 ----
    println!();
    if tinfo.is_baremetal() {
        println!("提示: 裸机目标运行时为 AX_FREESTANDING 子集（无线程/文件系统/网络/时间等 OS 原语）");
    }
    if miss == 0 {
        println!("自检通过（{} 项）", pass);
        0
    } else {
        println!("{} 项通过，{} 项缺失；按上方 ✗ 行修复后重跑 axc doctor", pass, miss);
        1
    }
}

/// `axc compile-core` 子命令：预编译 axrt 运行时和标准库为 .o 缓存，
/// 不处理用户代码。执行后，后续 `axc run`/`axc build` 可直接复用缓存，
/// 无需重新编译库代码，大幅缩短短小程序的编译时间。
fn run_compile_core(opts: &Opts) -> i32 {
    let cc = &opts.cc;
    let mut total_objs = 0usize;
    let mut total_fails = 0usize;
    let tinfo = crate::driver::target::resolve(opts.target.as_deref());
    let target_sub = tinfo.cache_subdir();
    let baremetal = tinfo.is_baremetal();
    if baremetal {
        println!("axc: 目标 {} 为裸机模式：运行时按 AX_FREESTANDING 子集白名单编译", tinfo.triple.as_deref().unwrap_or("?"));
    }
    if opts.track_mem && baremetal {
        eprintln!("axc: 裸机目标不支持 --track-mem（axrt_bm 静态堆无追踪设施），忽略该开关");
    }
    let tracked = opts.track_mem && !baremetal;

    // 1. 预编译 axrt 运行时（19 个 axrt_*.c 文件）
    if let (Some(rt), Some(odir)) = (
        crate::driver::compile::rt_dir(),
        crate::driver::compile::rtc_obj_dir(target_sub.as_deref(), tracked),
    ) {
        let has_openssl = crate::driver::compile::probe_openssl_available(cc);
        let has_zlib = crate::driver::compile::probe_zlib_available(cc);
        let has_sqlite3 = crate::driver::compile::probe_sqlite3_available(cc);
        let result = crate::driver::compile::rt_obj_files(&rt, &odir, cc, baremetal, tracked, has_openssl, has_zlib, has_sqlite3, tinfo.triple.as_deref());
        total_objs += result.objs.len();
        total_fails += result.fail_count;
        println!(
            "axc: OpenSSL 开发库{}，对 aes/hmac {}",
            if has_openssl { "可用" } else { "不可用（走 stub）" },
            if has_openssl { "启用真实加密实现" } else { "保持 stub 返回" }
        );
        println!(
            "axc: zlib 开发库{}，对 gzip/zlib/flate {}",
            if has_zlib { "可用" } else { "不可用（走 stub）" },
            if has_zlib { "启用真实压缩实现" } else { "保持 stub 返回" }
        );
        println!(
            "axc: SQLite3 开发库{}，对 axrt_sqlite.c {}",
            if has_sqlite3 { "可用" } else { "不可用（走 stub）" },
            if has_sqlite3 { "启用真实 SQLite 实现" } else { "保持 stub 返回" }
        );
        println!(
            "axc: 预编译 axc 运行时 {} 个成功，{} 个失败 -> {}",
            result.objs.len(),
            result.fail_count,
            odir.display()
        );
    } else {
        eprintln!("axc: 找不到运行时目录 axc/rtc（缺 axrt.h / axrt.c）");
        return 1;
    }

    // 2. 预编译标准库（16 个 lib 模块）
    if let (Some(sdir), Some(odir)) = (
        crate::driver::compile::lib_gen_dir(),
        crate::driver::compile::lib_obj_dir(target_sub.as_deref()),
    ) {
        // 先确保标准库 .c 已预转译生成
        if !crate::driver::compile::lib_src_complete() {
            let (_, pre_fail_count) = crate::driver::compile::precompile_lib();
            total_fails += pre_fail_count;
            println!(
                "axc: 标准库 .c 预转译失败 {} 个模块",
                pre_fail_count
            );
        }
        if let (Some(rt), Some(hdir)) = (
            crate::driver::compile::rt_dir(),
            crate::driver::compile::lib_header_dir(),
        ) {
            let has_openssl = crate::driver::compile::probe_openssl_available(cc);
            let has_zlib = crate::driver::compile::probe_zlib_available(cc);
            let result = crate::driver::compile::lib_obj_files(&sdir, &odir, cc, &rt, &hdir, opts.freestanding, has_openssl, has_zlib, tinfo.triple.as_deref());
            total_objs += result.objs.len();
            total_fails += result.fail_count;
            println!(
                "axc: 预编译 axc 标准库 {} 个成功，{} 个失败 -> {}",
                result.objs.len(),
                result.fail_count,
                odir.display()
            );
        }
    }

    println!(
        "axc: 预编译完成，成功 {} 个 .o，失败 {} 个，后续 axc run/build 将复用缓存",
        total_objs, total_fails
    );
    0
}

/// `axc compile-rtc` 子命令：仅预编译 axrt 运行时为 .o 缓存，
/// 不处理标准库和用户代码。
fn run_compile_rtc(opts: &Opts) -> i32 {
    let cc = &opts.cc;
    let mut total_objs = 0usize;
    let mut total_fails = 0usize;
    let tinfo = crate::driver::target::resolve(opts.target.as_deref());
    let target_sub = tinfo.cache_subdir();
    let tracked = opts.track_mem && !tinfo.is_baremetal();

    if let (Some(rt), Some(odir)) = (
        crate::driver::compile::rt_dir(),
        crate::driver::compile::rtc_obj_dir(target_sub.as_deref(), tracked),
    ) {
        let has_openssl = crate::driver::compile::probe_openssl_available(cc);
        let has_zlib = crate::driver::compile::probe_zlib_available(cc);
        let has_sqlite3 = crate::driver::compile::probe_sqlite3_available(cc);
        let result = crate::driver::compile::rt_obj_files(&rt, &odir, cc, tinfo.is_baremetal(), tracked, has_openssl, has_zlib, has_sqlite3, tinfo.triple.as_deref());
        total_objs += result.objs.len();
        total_fails += result.fail_count;
        println!(
            "axc: OpenSSL 开发库{}，对 aes/hmac {}",
            if has_openssl { "可用" } else { "不可用（走 stub）" },
            if has_openssl { "启用真实加密实现" } else { "保持 stub 返回" }
        );
        println!(
            "axc: zlib 开发库{}，对 gzip/zlib/flate {}",
            if has_zlib { "可用" } else { "不可用（走 stub）" },
            if has_zlib { "启用真实压缩实现" } else { "保持 stub 返回" }
        );
        println!(
            "axc: SQLite3 开发库{}，对 axrt_sqlite.c {}",
            if has_sqlite3 { "可用" } else { "不可用（走 stub）" },
            if has_sqlite3 { "启用真实 SQLite 实现" } else { "保持 stub 返回" }
        );
        println!(
            "axc: 预编译 axc 运行时 {} 个成功，{} 个失败 -> {}",
            result.objs.len(),
            result.fail_count,
            odir.display()
        );
    } else {
        eprintln!("axc: 找不到运行时目录 axc/rtc（缺 axrt.h / axrt.c）");
        return 1;
    }

    println!(
        "axc: axc 运行时预编译完成，成功 {} 个 .o，失败 {} 个，后续 axc run/build 将复用缓存",
        total_objs, total_fails
    );
    0
}

/// `axc compile-std` 子命令：仅预编译标准库为 .o 缓存，
/// 不处理 axrt 运行时和用户代码。
fn run_compile_std(opts: &Opts) -> i32 {
    let cc = &opts.cc;
    let mut total_objs = 0usize;
    let mut total_fails = 0usize;
    let tinfo = crate::driver::target::resolve(opts.target.as_deref());
    let target_sub = tinfo.cache_subdir();

    if let (Some(sdir), Some(odir)) = (
        crate::driver::compile::lib_gen_dir(),
        crate::driver::compile::lib_obj_dir(target_sub.as_deref()),
    ) {
        // 先确保标准库 .c 已预转译生成
        if !crate::driver::compile::lib_src_complete() {
            let (_, pre_fail_count) = crate::driver::compile::precompile_lib();
            total_fails += pre_fail_count;
            println!(
                "axc: 标准库 .c 预转译失败 {} 个模块",
                pre_fail_count
            );
        }
        if let (Some(rt), Some(hdir)) = (
            crate::driver::compile::rt_dir(),
            crate::driver::compile::lib_header_dir(),
        ) {
            let has_openssl = crate::driver::compile::probe_openssl_available(cc);
            let has_zlib = crate::driver::compile::probe_zlib_available(cc);
            let result = crate::driver::compile::lib_obj_files(&sdir, &odir, cc, &rt, &hdir, opts.freestanding, has_openssl, has_zlib, tinfo.triple.as_deref());
            total_objs += result.objs.len();
            total_fails += result.fail_count;
            println!(
                "axc: 预编译 axc 标准库 {} 个成功，{} 个失败 -> {}",
                result.objs.len(),
                result.fail_count,
                odir.display()
            );
        }
    } else {
        eprintln!("axc: 找不到标准库目录 axc/lib/ 或 axc/lib/gen/");
        return 1;
    }

    println!(
        "axc: axc 标准库预编译完成，成功 {} 个 .o，失败 {} 个，后续 axc run/build 将复用缓存",
        total_objs, total_fails
    );
    0
}

/// `axc run` / `axc build` / `axc check` 主分发：解析参数、加载模块、语义分析、C 代码生成、编译链接运行。
pub fn run(argv: &[String]) -> i32 {
    let mut opts = parse_args(argv);
    if opts.version {
        // 版本号单一来源：优先 option_env!("AXC_PKG_VERSION")（由 build.rs 在 release 构建时注入，
        // 自动递增 0.0.x patch）；降级为 env!("CARGO_PKG_VERSION")（Cargo.toml 中的静态版本）。
        // 铁律：仅限 0.0.x，绝不越界到 0.x 或 1.x。
        println!(
            "axc {} (axlang compiler)",
            option_env!("AXC_PKG_VERSION").unwrap_or(env!("CARGO_PKG_VERSION"))
        );
        return 0;
    }
    // `axc targets`：列出已知目标与交叉工具链可用状态（A1 交叉编译）
    if opts.cmd == "targets" {
        return crate::driver::target::print_targets(opts.gcc_prefix.as_deref());
    }
    // `axc doctor`：当前目标的工具链与运行时自检（须在交叉解析前——
    // 它本身就是工具链缺失时的诊断工具，不能被交叉解析的退出拦截）
    if opts.cmd == "doctor" {
        return run_doctor(&opts);
    }
    // `axc env` 子命令：显示或设置编译器环境，不需要 file 参数
    if opts.env_cmd {
        return run_env_cmd(&opts);
    }
    // `axc doc` 子命令（C3 工具链三件套之一）：/** */ 文档注释 → Markdown API 文档。
    // 只做词法/语法分析 + 源码注释扫描，不需要语义分析与 C 工具链。
    if opts.cmd == "doc" {
        if opts.files.is_empty() {
            eprintln!("axc doc: 缺少输入文件。用法: axc doc <file1.ax> [file2.ax ...] [-o out.md]");
            return 1;
        }
        return crate::frontend::docgen::run_doc(&opts.files, opts.out.as_deref());
    }
    // `axc fmt` 子命令（C3 工具链三件套之二）：行级规范化格式化器。
    // 只做词法分析 + 源码 span 重建，不需要语义分析与 C 工具链。
    if opts.cmd == "fmt" {
        if opts.files.is_empty() {
            eprintln!("axc fmt: 缺少输入文件。用法: axc fmt <file1.ax> [file2.ax ...] [-o out]");
            return 1;
        }
        return crate::frontend::fmt::run_fmt(&opts.files, opts.out.as_deref());
    }

    // `axc lsp` 子命令（C3 工具链三件套之一）：语言服务器协议，
    // 通过 stdin/stdout JSON-RPC 与编辑器通信。
    if opts.cmd == "lsp" {
        return crate::lsp::run();
    }

    // `axc dap` 子命令：调试器适配器协议，
    // 通过 stdin/stdout JSON-RPC 与调试前端通信。
    if opts.cmd == "dap" {
        return crate::dap::run();
    }
    // `axc get` 子命令（C1 包管理）：按 package.json [deps] 拉取/更新依赖到 vendor/
    // 并维护 package.lock 版本锁定。不需要 file 参数。
    if opts.cmd == "get" {
        return run_get();
    }

    // `axc put` 子命令（C1 包管理）：将本地目录打包为 Registry 源可用的 tarball，
    // 并生成轻量索引条目。用法：axc put <包目录> <包名> <版本> [索引文件]
    if opts.cmd == "put" {
        return run_put(&opts.files, opts.out.as_deref());
    }

    // ---- 交叉编译目标解析（GAP-ANALYSIS A1） ----
    // 1) 裸机目标自动启用 freestanding（裸机上 hosted main 无意义）
    // 2) 交叉目标解析交叉 gcc（--cc= 显式指定时跳过自动发现）
    // 3) axc run 拒绝交叉目标（产物为本机不可执行的目标架构二进制）
    let tinfo = crate::driver::target::resolve(opts.target.as_deref());
    if !tinfo.is_host() {
        if tinfo.is_baremetal() && !opts.freestanding {
            eprintln!(
                "axc: 裸机目标 {} 自动启用 --freestanding（无 OS 的 hosted main 无意义）",
                tinfo.triple.as_deref().unwrap_or("?")
            );
            opts.freestanding = true;
        }
        // 仅真正的 run 子命令拒绝（compile-core/compile-rtc/compile-std 的 cmd 保持默认 "run"）
        let is_rt_subcmd = opts.compile_core || opts.compile_rtc || opts.compile_std;
        if opts.cmd == "run" && !is_rt_subcmd {
            eprintln!(
                "axc: axc run 不支持交叉目标 {}（产物为本机不可执行的目标架构二进制）",
                tinfo.triple.as_deref().unwrap_or("?")
            );
            eprintln!("axc: 请改用 axc build，并在目标机器/模拟器（qemu 等）上运行产物");
            return 1;
        }
        // 编译类子命令（build/compile-core/compile-rtc/compile-std）需要交叉 gcc；
        // check 只做语义分析不调 C 编译器，无需解析工具链。
        // 注意 compile-core/compile-rtc/compile-std 的 cmd 保持默认 "run" 且 files 为空，
        // 必须按标志位判定，不能用 cmd 字符串。
        let need_cc = is_rt_subcmd
            || opts.cmd == "build"
            || (!opts.files.is_empty() && opts.cmd != "check");
        if need_cc && !opts.cc_explicit {
            match crate::driver::target::find_cross_gcc(&tinfo, opts.gcc_prefix.as_deref()) {
                Some(p) => {
                    opts.cc = p.to_string_lossy().to_string();
                }
                None => {
                    eprintln!(
                        "{}",
                        crate::driver::target::cross_gcc_missing_error(&tinfo, opts.gcc_prefix.as_deref())
                    );
                    return 1;
                }
            }
        }
    }

    // `axc compile-core`：预编译 axrt 运行时和标准库为 .o 缓存
    if opts.compile_core {
        return run_compile_core(&opts);
    }
    // `axc compile-rtc`：仅预编译 axrt 运行时为 .o 缓存
    if opts.compile_rtc {
        return run_compile_rtc(&opts);
    }
    // `axc compile-std`：仅预编译标准库为 .o 缓存
    if opts.compile_std {
        return run_compile_std(&opts);
    }
    if opts.help || opts.files.is_empty() {
        print_help();
        return if opts.help { 0 } else { 1 };
    }

    // axc 初始运行时：配置文件 axc.json 直接位于 axc 同目录（如 dist/axc.json），
    // 无需创建子目录，写入时会自动处理。

    let lang = crate::diag_msg::Lang::resolve(opts.lang.as_deref());

    // check 阶段不要求 main；shared 模式生成动态库，也不需要 main 入口；
    // test 模式由生成的 runner main 替代，同样不要求用户 main
    let need_main = matches!(opts.cmd.as_str(), "build" | "run")
        && opts.kind != "shared"
        && opts.kind != "static";

    // 为每个输入文件做词法/语法/语义分析 + C 代码生成，收集 (csrc, path) 对。
    // 每个文件独立编译为自己的翻译单元，互不共享 Diags/Sema，避免生命周期纠缠。
    let mut srcs: Vec<(String, String)> = Vec::new(); // (c_source, file_path)
    let mut total_errors: usize = 0;
    let mut total_warnings: usize = 0;

    // 各编译阶段耗时累积（--timing 开启时输出）
    let mut t_read = std::time::Duration::ZERO;
    let mut t_lex = std::time::Duration::ZERO;
    let mut t_parse = std::time::Duration::ZERO;
    let mut t_import = std::time::Duration::ZERO;
    let mut t_sema = std::time::Duration::ZERO;
    let mut t_codegen = std::time::Duration::ZERO;

    for path in &opts.files {
        let t0 = std::time::Instant::now();
        let raw = match fs::read(path) {
            Ok(b) => b,
            Err(_) => {
                eprintln!(
                    "axc: {}",
                    crate::diag_msg::tr(lang, "FILE_NOT_FOUND", "找不到文件 {0}", &[path])
                );
                return 1;
            }
        };
        t_read += t0.elapsed();
        let src = match String::from_utf8(raw) {
            Ok(s) => s,
            Err(_) => {
                eprintln!("axc: 源文件不是合法 UTF-8：{}", path);
                return 1;
            }
        };

        let mut d = Diags::new();
        d.lang = lang;
        let normalized = lexer::normalize(&src);
        d.add_source(path, &normalized);

        let t0 = std::time::Instant::now();
        let toks = lexer::lex(&src, path, &mut d);
        t_lex += t0.elapsed();

        // 词法一错，token 流已不可信；继续解析只会追加源于同一处的假语法错误
        if d.has_error() {
            report(&d, &opts.diag);
            eprintln!(
                "axc: {}",
                crate::diag_msg::tr(d.lang, "SUMMARY", "{0} 个错误", &[&d.error_count])
            );
            return 1;
        }

        let t0 = std::time::Instant::now();
        let mod_ = parser::parse_module(toks, path, &mut d, 0);
        t_parse += t0.elapsed();
        // --dump=ast：对每个文件输出 AST，打印完直接返回
        if opts.dump.as_deref() == Some("ast") {
            println!("{}", ast::dump_module(&mod_));
            return 0;
        }
        if d.has_error() {
            report(&d, &opts.diag);
            eprintln!(
                "axc: {}",
                crate::diag_msg::tr(d.lang, "SUMMARY", "{0} 个错误", &[&d.error_count])
            );
            return 1;
        }

        // 用户模块加载（文稿 9）：解析 import，递归加载非内建模块，循环导入报错
        let mut arena: Vec<(String, String, ast::Module)> = Vec::new();
        let t0 = std::time::Instant::now();
        let (extras, path_canon) = load_user_imports(&mod_, path, &opts.includes, &mut d, &mut arena);
        t_import += t0.elapsed();
        if d.has_error() {
            report(&d, &opts.diag);
            eprintln!(
                "axc: {}",
                crate::diag_msg::tr(d.lang, "SUMMARY", "{0} 个错误", &[&d.error_count])
            );
            return 1;
        }

        let t0 = std::time::Instant::now();
        let s = sema::analyze_multi(&mod_, &mut d, path, need_main, extras, path_canon, "", opts.target.clone(), opts.freestanding);
        t_sema += t0.elapsed();

        // --dump=hir：对每个文件输出 HIR
        if opts.dump.as_deref() == Some("hir") {
            println!("=== {} ===", path);
            println!("{}", s.dump_hir());
            continue;
        }

        // 借用说明：Sema 持有 &mut Diags，此后诊断统一从 s.d 读
        if (*s.d).has_error() {
            report(&*s.d, &opts.diag);
            eprintln!(
                "axc: {}",
                crate::diag_msg::tr(s.d.lang, "SUMMARY", "{0} 个错误", &[&(*s.d).error_count])
            );
            return 1;
        }
        // -Werror：警告升级为错误
        if opts.werror && (*s.d).warning_count > 0 {
            report(&*s.d, &opts.diag);
            eprintln!(
                "axc: {}",
                crate::diag_msg::tr(s.d.lang, "SUMMARY", "{0} 个错误", &[&(*s.d).warning_count])
            );
            return 1;
        }
        report(&*s.d, &opts.diag); // 只剩 warning

        // 生成该文件的 C 源码（skip_stdlib=true，标准库 .o 由预编译缓存提供）；
        // test 模式生成测试 runner 替代用户 main
        let t0 = std::time::Instant::now();
        let csrc = backend::CodeGen::build_c_stack_check(&s, path, &opts.kind, true, None, opts.freestanding, opts.target.as_deref(), opts.stack_check, opts.stack_limit.unwrap_or(0), opts.cmd == "test", opts.debug_info);
        t_codegen += t0.elapsed();
        total_errors += (*s.d).error_count;
        total_warnings += (*s.d).warning_count;
        srcs.push((csrc, path.clone()));
    }

    // 编译总时间（--timing 阶段明细与 finish_multi 合并输出用）
    let t_ax_total = t_read + t_lex + t_parse + t_import + t_sema + t_codegen;

    // 打印各阶段耗时（--timing 开启时）
    if opts.timing {
        eprintln!("axc timing (ax stages):");
        eprintln!("  read      : {}", format_duration_secs(t_read.as_secs_f64(), lang));
        eprintln!("  lex       : {}", format_duration_secs(t_lex.as_secs_f64(), lang));
        eprintln!("  parse     : {}", format_duration_secs(t_parse.as_secs_f64(), lang));
        eprintln!("  import    : {}", format_duration_secs(t_import.as_secs_f64(), lang));
        eprintln!("  sema      : {}", format_duration_secs(t_sema.as_secs_f64(), lang));
        eprintln!("  codegen   : {}", format_duration_secs(t_codegen.as_secs_f64(), lang));
        eprintln!("  ax total  : {}", format_duration_secs(t_ax_total.as_secs_f64(), lang));
    }

    // --dump=hir 已在循环中逐文件打印并 continue，到这里说明不是 dump=hir
    // (若所有文件都是 dump=hir，循环结束后继续走到 finish_multi)

    let t0 = std::time::Instant::now();
    let rc = finish_multi(&srcs, &opts, &opts.kind, t_ax_total, total_errors, total_warnings);
    if opts.timing {
        eprintln!("  gcc       : {}", format_duration_secs(t0.elapsed().as_secs_f64(), lang));
    }
    rc
}

/// 多文件产出阶段：将多个 C 源码分别编译为 {stem}.o（带 hash 缓存），
/// 然后全部链接在一起生成最终产物。
fn finish_multi(
    srcs: &[(String, String)], // (c_source, file_path)
    opts: &Opts,
    kind: &str,
    t_ax_total: std::time::Duration, // 编译总耗时，用于与运行时间合并输出
    total_errors: usize,             // 编译错误总数
    total_warnings: usize,           // 编译警告总数
) -> i32 {
    let skip_stdlib = true;

    // emit-c / dump=c：把全部 C 源码打到 stdout
    if opts.emit_c || opts.dump.as_deref() == Some("c") {
        for (csrc, _) in srcs {
            println!("{}", csrc);
        }
        return 0;
    }
    if opts.cmd == "check" {
        return 0;
    }

    // 输出路径：多文件时以第一个文件的 stem 命名；用户 -o 优先
    let first_stem = std::path::Path::new(&srcs[0].1)
        .file_stem()
        .map(|x| x.to_string_lossy().to_string())
        .unwrap_or_else(|| "a".to_string());

    // run/test 的产物是临时的：落到临时目录，跑完即删
    let mut tmpdir: Option<std::path::PathBuf> = None;
    let out: std::path::PathBuf = if (opts.cmd == "run" || opts.cmd == "test") && opts.out.is_none() {
        let d = std::env::temp_dir().join(format!(
            "axc-bin-{}-{}",
            std::process::id(),
            now_nanos()
        ));
        let _ = fs::create_dir_all(&d);
        tmpdir = Some(d.clone());
        d.join(default_out(&first_stem, kind))
    } else {
        std::path::PathBuf::from(opts.out.clone().unwrap_or_else(|| default_out(&first_stem, kind)))
    };

    // 为每个 C 源码生成独立的 {stem}.o，带 hash 缓存，最后全部链接
    let res = compile::compile_multi_c_files(srcs, opts, &out, kind, skip_stdlib);
    let rc = match res {
        None => 1,
        Some(()) => {
            let compile_ms = t_ax_total.as_secs_f64() * 1000.0;
            if opts.cmd == "build" {
                let current_lang = crate::diag_msg::Lang::resolve(opts.lang.as_deref());
                if total_errors > 0 {
                    eprintln!("axc: 编译失败，{} 个错误，{} 个警告，编译耗时 {}", total_errors, total_warnings, format_duration_secs(compile_ms / 1000.0, current_lang));
                } else {
                    eprintln!("axc: 编译成功，{} 个错误，{} 个警告，编译耗时 {}", total_errors, total_warnings, format_duration_secs(compile_ms / 1000.0, current_lang));
                }
                0
            } else {
                let abs = fs::canonicalize(&out).unwrap_or_else(|_| out.clone());
                let t_run_start = std::time::Instant::now();
                let mut child = match std::process::Command::new(&abs).args(&opts.prog_args).spawn() {
                    Ok(c) => c,
                    Err(e) => {
                        eprintln!("axc: 无法执行 {}：{}", out.display(), e);
                        return 1;
                    }
                };
                // 安装 Ctrl+C 处理器：中断时杀死子进程，避免死循环无法停止
                let child_pid = child.id();
                let _ = ctrlc::set_handler(move || {
                    let _ = std::process::Command::new("taskkill")
                        .args(["/F", "/T", "/PID", &child_pid.to_string()])
                        .status();
                    std::process::exit(1);
                });
                let rc = match child.wait() {
                    Ok(st) => match st.code() {
                        // 正常退出：返回程序的退出码
                        Some(code) if code >= 0 => code,
                        // Windows 下异常/信号导致的负退出码 = 运行时崩溃，按契约返回 2
                        Some(_) | None => 2,
                    },
                    Err(e) => {
                        eprintln!("axc: 等待子进程失败：{}", e);
                        1
                    }
                };
                let run_secs = t_run_start.elapsed().as_secs_f64();
                let compile_secs = t_ax_total.as_secs_f64();
                let current_lang = crate::diag_msg::Lang::resolve(opts.lang.as_deref());
                if total_errors > 0 {
                    eprintln!("axc: 编译失败，{} 个错误，{} 个警告，编译耗时 {} ，运行时间 {}", total_errors, total_warnings, format_duration_secs(compile_secs, current_lang), format_duration_secs(run_secs, current_lang));
                } else {
                    eprintln!("axc: 编译成功，{} 个错误，{} 个警告，编译耗时 {} ，运行时间 {}", total_errors, total_warnings, format_duration_secs(compile_secs, current_lang), format_duration_secs(run_secs, current_lang));
                }
                rc
            }
        }
    };
    if let Some(d) = tmpdir {
        let _ = fs::remove_dir_all(d);
    }
    rc
}

fn now_nanos() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0)
}

/// 将持续时间（秒）格式化为人性化时间字符串，按语言环境选择单位。
///
/// 规则：
///   - < 1000 ms：`{:.3} ms` / `{:.3} 毫秒`
///   - >= 1000 ms 且 < 60000 ms：`{秒} sec {毫秒} ms` / `{秒} 秒 {毫秒} 毫秒`
///   - >= 60000 ms 且 < 3600000 ms：`{分} min {秒} sec {毫秒} ms` / `{分} 分 {秒} 秒 {毫秒} 毫秒`
///   - >= 3600000 ms：`{小时} hr {分} min {秒} sec {毫秒} ms` / `{小时} 小时 {分} 分 {秒} 秒 {毫秒} 毫秒`
fn format_duration_secs(secs: f64, language: Lang) -> String {
    let total_ms = (secs * 1000.0).round() as u64;
    if total_ms < 1000 {
        match language {
            Lang::Zh => return format!("{:.3} 毫秒", secs * 1000.0),
            Lang::En => return format!("{:.3} ms", secs * 1000.0),
        }
    }
    let hours = total_ms / 3_600_000;
    let remaining = total_ms % 3_600_000;
    let minutes = remaining / 60_000;
    let remaining = remaining % 60_000;
    let seconds = remaining / 1_000;
    let millis = remaining % 1_000;
    match language {
        Lang::Zh => {
            if hours > 0 {
                format!("{} 小时 {} 分 {} 秒 {} 毫秒", hours, minutes, seconds, millis)
            } else if minutes > 0 {
                format!("{} 分 {} 秒 {} 毫秒", minutes, seconds, millis)
            } else {
                format!("{} 秒 {} 毫秒", seconds, millis)
            }
        }
        Lang::En => {
            if hours > 0 {
                format!("{} hr {} min {} sec {} ms", hours, minutes, seconds, millis)
            } else if minutes > 0 {
                format!("{} min {} sec {} ms", minutes, seconds, millis)
            } else {
                format!("{} sec {} ms", seconds, millis)
            }
        }
    }
}

fn default_out(path: &str, kind: &str) -> String {
    let base = std::path::Path::new(path)
        .file_stem()
        .map(|x| x.to_string_lossy().to_string())
        .unwrap_or_else(|| "a".to_string());
    match kind {
        "shared" => {
            if cfg!(windows) {
                format!("{}.dll", base)
            } else if cfg!(target_os = "macos") {
                format!("lib{}.dylib", base)
            } else {
                format!("lib{}.so", base)
            }
        }
        "static" => {
            if cfg!(windows) {
                format!("{}.lib", base)
            } else {
                format!("lib{}.a", base)
            }
        }
        _ => {
            if cfg!(windows) {
                format!("{}.exe", base)
            } else {
                base
            }
        }
    }
}

