//! driver/compile.rs —— axlang 编译驱动：C 多文件编译链接
//!
//! 职责：将用户生成的 C 源码（unit.c）、标准库预转译的 .c 文件
//!（axc/stdlib/generated/*.c）与 axrt.c 一起传给 gcc 编译链接。
//!
//! 这是“ax 标准库预转译”架构的一部分：ax 编译器专注于词法/语法/语义分析，
//! 标准库以 ax 语法编写后预转译为标准 C，由本驱动模块统一调用 gcc 完成最终编译。

use std::collections::hash_map::DefaultHasher;
use std::collections::HashMap;
use std::collections::HashSet;
use std::fs;
use std::hash::{Hash, Hasher};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Command;
use serde_json::Value;

/// 返回当前平台标识：win / linux / macos
/// 用于确定 dist/obj/<platform>/lib/ 和 dist/obj/<platform>/rtc/ 下的 .o 文件路径。
fn obj_platform() -> String {
    match std::env::consts::OS {
        "windows" => "win".to_string(),
        "linux" => "linux".to_string(),
        "macos" => "macos".to_string(),
        _ => "win".to_string(),
    }
}

/// 裸机（AX_FREESTANDING）运行时编译白名单：相对 axc/rtc 的路径。
/// 仅收录不依赖 OS 头文件/原语的模块——baremetal 目标不编译
/// sync/env/time/log/file/filepath/os/net/regexp/signal 等平台模块
/// （它们引用 pthread/unistd/windows API，裸机无对应实现）。
/// core/axrt_core.c 内的 OS 段由 AX_FREESTANDING 宏守卫为桩。
pub const BAREMETAL_RTC_ALLOW: &[&str] = &[
    "core/axrt_core.c",
    "core/axrt_bm.c",
    "atomic/axrt_atomic.c",
    "axrt_uint.c",
    "decimal/axrt_decimal.c",
    "errors/axrt_errors.c",
    "hash/axrt_hash.c",
    "math/axrt_math.c",
    "math/cmp/axrt_cmp.c",
    "sort/axrt_sort.c",
    "string/axrt_str.c",
    "string/axrt_strconv.c",
    "unicode/axrt_utf8.c",
    "unicode/axrt_utf16.c",
    "bytes/axrt_bytes.c",
    "bytes/axrt_bufio.c",
    "json/axrt_json.c",
    "csv/axrt_csv.c",
    "rand/axrt_rand.c",
    "compress/tar/axrt_tar.c",
    "compress/zip/axrt_zip.c",
    "io/axrt_file.c",
];

/// 判断运行时源文件（相对 rt_dir 的路径）是否在裸机白名单内
fn baremetal_rt_allowed(rel: &str) -> bool {
    let norm = rel.replace('\\', "/");
    BAREMETAL_RTC_ALLOW.iter().any(|a| *a == norm)
}
use crate::backend::CodeGen;
use crate::diag::Diags;
use crate::diag_msg::Lang;
use crate::frontend::{ast, lexer, parser};
use crate::sema::{self, STDLIB_MODULES};

/// 检查指定的 C 编译器是否可用（通过运行 `--version` 验证）。
pub fn check_compiler_available(cc: &str) -> bool {
    Command::new(cc)
        .arg("--version")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

/// 生成 C 编译器缺失时的完整错误提示和解决方案。
/// 返回给用户的错误信息字符串。
pub fn compiler_missing_error(cc: &str) -> String {
    let platform_tips = if cfg!(windows) {
        r#"
Windows 平台解决方案：
  1. 安装 MinGW-w64（推荐）：
     - 下载：https://sourceforge.net/projects/mingw-w64/files/latest/download
     - 安装后将 <安装目录>/bin 添加到系统 PATH 环境变量
     - 或将 gcc.exe 所在目录复制到 axc 同目录下，axc 会自动发现
  2. 安装 MSVC（Visual Studio C++）：
     - 安装 Visual Studio 2019/2022，勾选「使用 C++ 的桌面开发」工作负载
     - axc 会自动查找常见 VC++ 安装目录下的 cl.exe
  3. 手动指定编译器路径：
     - axc build <file.ax> --cc="C:/mingw64/bin/gcc.exe"
     - axc env --set=AX_CC="C:/mingw64/bin/gcc.exe"（持久化保存）
  4. 验证编译器是否可用：
     - 在命令行运行：gcc --version
     - 若提示 "gcc 不是内部或外部命令"，说明未正确安装或未加入 PATH"#
    } else {
        r#"
Linux/macOS 平台解决方案：
  1. 安装 GCC（推荐）：
     - Ubuntu/Debian：sudo apt-get install build-essential
     - CentOS/RHEL：sudo yum install gcc
     - macOS：xcode-select --install  或  brew install gcc
  2. 安装 Clang：
     - Ubuntu/Debian：sudo apt-get install clang
     - macOS：brew install llvm
  3. 手动指定编译器路径：
     - axc build <file.ax> --cc=/usr/bin/gcc
     - axc env --set=AX_CC=/usr/bin/gcc（持久化保存）
  4. 验证编译器是否可用：
     - 在终端运行：gcc --version
     - 若提示 "command not found"，说明未正确安装或未加入 PATH"#
    };
    format!(
        r#"
╔════════════════════════════════════════════════════════════════════════════╗
║  axc 编译错误：找不到 C 编译器 "{}"                                 ║
╚════════════════════════════════════════════════════════════════════════════╝

axc 语言需要系统 C 编译器来生成最终可执行文件，但未能找到可用的 {}。

自动查找顺序：
  1. AX_CC 环境变量
  2. CC 环境变量
  3. axc 同目录的 axc.json 配置文件（如 dist/axc.json）
  4. axc 可执行文件所在目录及其 bin/、gcc/bin/、clang/bin/ 子目录
  5. 系统 PATH 环境变量
  6. Windows：常见 VC++ 安装目录
  7. 回退到裸 "gcc"

建议操作：{}
{} 配置文件路径：<axc 同目录>/axc.json
示例：axc env --set=AX_CC=<你的编译器路径>
     axc build <file.ax> --cc=<你的编译器路径>"#,
        cc,
        cc,
        platform_tips,
        cc
    )
}

/// 运行时目录（axrt.h / axrt_*.c）：优先按工作目录找，再沿可执行文件位置上溯。
pub fn rt_dir() -> Option<PathBuf> {
    // 先收集基于可执行文件位置的绝对路径（CWD 无关，优先检查）：
    // dist/axc.exe -> dist/axc/rtc、dist/rtc，再上溯至项目根 axc/rtc、rtc。
    let mut exe_cands: Vec<PathBuf> = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        let mut cur = exe.parent().map(|d| d.to_path_buf());
        for _ in 0..5 {
            let q = match cur {
                Some(q) => q,
                None => break,
            };
            exe_cands.push(q.join("axc/rtc"));
            exe_cands.push(q.join("rtc"));
            cur = q.parent().map(|x| x.to_path_buf());
        }
    }
    // 相对路径候选仅作为兜底（开发时从项目根运行 axc 时可用）。
    let rel_cands = vec![
        PathBuf::from("axc/rtc"),
        PathBuf::from("rtc"),
    ];
    for c in exe_cands.iter().chain(rel_cands.iter()) {
        if c.join("axrt.h").exists() {
            return Some(c.clone());
        }
    }
    None
}

/// 收集运行时目录下的所有 axrt_*.c 文件路径（递归进入子目录）。
pub fn rt_c_files(rt_dir: &std::path::Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    rt_c_files_recursive(rt_dir, &mut files);
    files.sort();
    files
}

/// 递归收集 axrt_*.c 文件。
fn rt_c_files_recursive(dir: &std::path::Path, files: &mut Vec<PathBuf>) {
    if let Ok(entries) = fs::read_dir(dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                rt_c_files_recursive(&path, files);
            } else if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
                if name.starts_with("axrt_") && name.ends_with(".c") {
                    files.push(path);
                }
            }
        }
    }
}

/// ============================================================================
/// dist/axc/ 目录布局（铁律，不可违反）
///
/// “必须随发行版分发”与“自动生成的纯产物”严格分开：
///
///   dist/axc/
///   ├── std/                  # ax 标准库源码 (.ax) —— 必须分发（跨平台预编译输入）
///   ├── rtc/                  # axrt 运行时 C 源码 (.c/.h) —— 必须分发
///   │   ├── axrt.h
///   │   ├── axrt_internal.h
///   │   ├── atomic/axrt_atomic.c
///   │   └── ...
///   │   └── rtc_obj/          # 预编译 axrt .o 文件 —— 必须分发（链接时必须用到）
///   ├── lib/                  # 标准库桥梁与预编译
///   │   ├── axc_stdlib.h      # 桥梁头文件 —— 必须分发
///   │   ├── obj/              # 预编译标准库 .o 文件 —— 必须分发（链接时必须用到）
///   │   │   ├── string.o
///   │   │   └── ...
///   │   └── gen/              # precompile_lib() 生成的中间 .c 文件 —— 可重新生成（纯产物）
///   │       ├── string.c
///   │       └── ...
///
/// .o 文件不得放在 build/（暗示可删除），因为 axc 链接用户程序时必须复用
/// 预编译的标准库 .o 和运行时 .o，必须随发行版分发。
///
/// 路径获取函数（唯一入口，互斥，不得并存）：
///   - rt_dir()        -> axc/rtc/         （运行时 C 源码目录，含 axrt.h / axrt.c）
///   - rtc_obj_dir()   -> dist/obj/<平台>/rtc/ （运行时预编译 .o 缓存目录）
///   - lib_gen_dir()   -> axc/lib/gen/     （写入 .c 预转译源码，纯产物）
///   - lib_header_dir()-> axc/lib/         （写入 axc_stdlib.h 头文件）
///   - lib_obj_dir()   -> axc/lib/obj/     （写入 .o / .hash 缓存）
///   - find_std_src_dir()-> axc/std/       （标准库 .ax 源码查找目录）
///
/// 写入铁律（防止重复嵌套，如历史出现的 generated/generated/）：
///   1. .c 文件只写入 lib_gen_dir() 返回的目录，直接 `.join(c_file_name)`，
///      不得对该目录再执行 `.join("generated")` 或任何二次子目录拼接。
///   2. .h 头文件只写入 lib_header_dir() 返回的 axc/lib/ 根目录，
///      不得放入 gen/ 子目录。
///   3. .o / .hash 缓存只写入 lib_obj_dir() 或 rtc_obj_dir() 返回的目录，
///      不得重复嵌套。
///   4. precompile_lib() 是向 gen/ 写入 .c 文件的唯一入口，必须使用
///      lib_gen_dir() 返回的目录作为基准，禁止硬编码 "generated" 片段。
/// ============================================================================

/// 标准库预转译输出目录（axc/lib/gen）：存放 *.ax 预转译后的 *.c 文件。
/// 由 precompile_lib() 生成，属于可重新生成的纯产物，不必随发行版分发。
/// 始终返回 axc/lib/gen/，不再回退到 axc/lib/ 占位符目录。
/// 若 gen/ 尚不存在，返回该路径供调用方（precompile_lib）create_dir_all 并写入真实 .c 文件。
pub fn lib_gen_dir() -> Option<PathBuf> {
    if let Ok(exe) = std::env::current_exe() {
        let mut cur = exe.parent().map(|d| d.to_path_buf());
        let mut first_candidate: Option<PathBuf> = None;
        for _ in 0..5 {
            let q = match cur {
                Some(q) => q,
                None => break,
            };
            let c = q.join("axc/lib/gen");
            if first_candidate.is_none() {
                first_candidate = Some(c.clone());
            }
            if c.exists() {
                return Some(c);
            }
            cur = q.parent().map(|x| x.to_path_buf());
        }
        return first_candidate;
    }
    None
}

/// 标准库头文件目录（axc/lib/）：存放 axc_stdlib.h，与生成的 .c 文件分离。
pub fn lib_header_dir() -> Option<PathBuf> {
    if let Ok(exe) = std::env::current_exe() {
        let mut cur = exe.parent().map(|d| d.to_path_buf());
        for _ in 0..5 {
            let q = match cur {
                Some(q) => q,
                None => break,
            };
            let c = q.join("axc/lib");
            if c.join("axc_stdlib.h").exists() {
                return Some(c);
            }
            cur = q.parent().map(|x| x.to_path_buf());
        }
    }
    None
}

/// 收集标准库预转译生成的所有 .c 文件路径。
pub fn lib_c_files(lib_dir: &std::path::Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    if let Ok(entries) = fs::read_dir(lib_dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().map_or(false, |e| e == "c") {
                files.push(path);
            }
        }
    }
    files.sort();
    files
}

/// 标准库 .o 目标文件缓存目录（dist/obj/<platform>/lib/）：存放预编译后的 *.o 文件，
/// 用户编译时复用缓存，避免每次重新编译标准库 .c 源码。
/// 查找顺序：1. AXC_OBJ_DIR 环境变量指定的目录下的 obj/<platform>/lib/；
///           2. axc.exe 所在位置上溯的首个候选目录（不自动创建，由调用方 create_dir_all）。
pub fn lib_obj_dir(target_sub: Option<&str>) -> Option<PathBuf> {
    let platform = obj_platform();
    // 优先使用环境变量显式指定的缓存目录
    if let Ok(obj_root) = std::env::var("AXC_OBJ_DIR") {
        let p = PathBuf::from(&obj_root).join("obj").join(&platform).join("lib");
        let p = match target_sub {
            Some(s) => p.parent().unwrap().join(s).join("lib"),
            None => p,
        };
        if p.exists() {
            return Some(p);
        }
    }
    let mut cands: Vec<PathBuf> = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        let mut cur = exe.parent().map(|d| d.to_path_buf());
        for _ in 0..5 {
            let q = match cur {
                Some(q) => q,
                None => break,
            };
            let base = match target_sub {
                Some(s) => q.join("obj").join(&platform).join(s),
                None => q.join("obj").join(&platform),
            };
            cands.push(base.join("lib"));
            // 旧发行包布局（axc/obj/<platform>/lib）仅 host 目标可复用——
            // 交叉目标的 .o 是目标架构的，绝不能混入 host 缓存
            if target_sub.is_none() {
                cands.push(q.join("axc").join("obj").join(&platform).join("lib"));
            }
            cur = q.parent().map(|x| x.to_path_buf());
        }
    }
    // 返回首个存在的候选目录；若都不存在则返回第一个候选，
    // 由调用方（lib_obj_files）create_dir_all。
    for c in &cands {
        if c.exists() {
            return Some(c.clone());
        }
    }
    cands.into_iter().next()
}

/// axrt 运行时 .o 目标文件缓存目录（dist/obj/<platform>/rtc/）：存放预编译后的 *.o 文件，
/// 用户编译时复用缓存，避免每次重新编译 axrt 运行时 C 源码。
/// tracked=true 时使用 rtc-tracked/ 子目录：-DAX_TRACK_MEM 编译的泄漏追踪变体，
/// 与生产缓存完全隔离，两种模式可共存。
/// 查找顺序：1. AXC_OBJ_DIR 环境变量指定的目录下的 obj/<platform>/rtc/；
///           2. axc.exe 所在位置上溯的已存在目录。
/// 与 lib_obj_dir() 保持一致：若候选都不存在则返回第一个候选，
/// 由调用方（rt_obj_files）create_dir_all，避免发行包缺目录导致预编译被静默跳过。
pub fn rtc_obj_dir(target_sub: Option<&str>, tracked: bool) -> Option<PathBuf> {
    let platform = obj_platform();
    let leaf = if tracked { "rtc-tracked" } else { "rtc" };
    // 优先使用环境变量显式指定的缓存目录
    if let Ok(obj_root) = std::env::var("AXC_OBJ_DIR") {
        let p = PathBuf::from(&obj_root).join("obj").join(&platform).join(leaf);
        let p = match target_sub {
            Some(s) => p.parent().unwrap().join(s).join(leaf),
            None => p,
        };
        if p.exists() {
            return Some(p);
        }
    }
    let mut cands: Vec<PathBuf> = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        let mut cur = exe.parent().map(|d| d.to_path_buf());
        for _ in 0..5 {
            let q = match cur {
                Some(q) => q,
                None => break,
            };
            let base = match target_sub {
                Some(s) => q.join("obj").join(&platform).join(s),
                None => q.join("obj").join(&platform),
            };
            cands.push(base.join(leaf));
            if target_sub.is_none() {
                cands.push(q.join("axc").join("obj").join(&platform).join(leaf));
            }
            cur = q.parent().map(|x| x.to_path_buf());
        }
    }
    for c in &cands {
        if c.exists() {
            return Some(c.clone());
        }
    }
    cands.into_iter().next()
}

/// 用户项目文件 .o 目标文件缓存目录：存放用户源文件编译后的 *.o 文件及其 .hash 缓存。
/// 缓存位于用户项目目录下的 `obj/` 子目录，不再写入编译器安装目录（dist/axc/），
/// 避免扰乱发行包结构。交叉目标写入 `obj/<triple>/` 防止与 host 缓存互串。
pub fn user_obj_dir(project_dir: &std::path::Path, target_sub: Option<&str>) -> PathBuf {
    match target_sub {
        Some(s) => project_dir.join("obj").join(s),
        None => project_dir.join("obj"),
    }
}

/// 计算文件内容的 64 位哈希值，用于缓存失效判断。
/// 基于文件内容而非修改时间，避免文件拷贝、touch 等操作导致的误判。
fn file_content_hash(path: &std::path::Path) -> Option<u64> {
    let mut f = fs::File::open(path).ok()?;
    let mut hasher = DefaultHasher::new();
    let mut buf = [0u8; 8192];
    loop {
        let n = f.read(&mut buf).ok()?;
        if n == 0 {
            break;
        }
        hasher.write(&buf[..n]);
    }
    Some(hasher.finish())
}

/// 读取缓存的哈希文件（与 .o 同名，扩展名为 .hash）。
fn read_cached_hash(hash_path: &std::path::Path) -> Option<u64> {
    let content = fs::read_to_string(hash_path).ok()?;
    content.trim().parse::<u64>().ok()
}

/// 写入缓存哈希文件，记录源文件编译时的内容哈希。
fn write_cached_hash(hash_path: &std::path::Path, hash: u64) {
    let _ = fs::write(hash_path, hash.to_string());
}

/// 标准库/运行时 .o 预编译结果：成功的 .o 路径列表 + 失败计数。
pub struct CompileResult {
    pub objs: Vec<PathBuf>,
    pub fail_count: usize,
}

/// 将标准库 .c 文件预编译为 .o 并缓存至 obj_dir，返回成功的 .o 路径列表和失败计数。
/// 若缓存的 .o 对应的源文件内容未变，则直接复用；否则调用 gcc -c 编译后缓存。
pub fn lib_obj_files(
    lib_dir: &std::path::Path,
    obj_dir: &std::path::Path,
    cc: &str,
    rt_include: &std::path::Path,
    header_include: &std::path::Path,
    freestanding: bool,
    has_openssl: bool,
    has_zlib: bool,
    target_triple: Option<&str>,
) -> CompileResult {
    let mut result = Vec::new();
    let mut fail_count = 0usize;
    // 孤儿缓存清理：删除 obj_dir 中源 .c 已不存在的 .o/.hash（如 STDLIB_MODULES
    // 过滤前的嵌套目录副本 signal_signal.o——其符号与正主 signal.o 同名，
    // 残留在缓存里会在全量链接时报 multiple definition）。
    let mut valid_stems: HashSet<String> = HashSet::new();
    if let Ok(entries) = fs::read_dir(lib_dir) {
        for entry in entries.flatten() {
            let p = entry.path();
            if p.extension().map_or(false, |e| e == "c") {
                valid_stems.insert(p.file_stem().unwrap().to_string_lossy().to_string());
            }
        }
    }
    if !valid_stems.is_empty() {
        if let Ok(entries) = fs::read_dir(obj_dir) {
            for entry in entries.flatten() {
                let p = entry.path();
                let ext_ok = p
                    .extension()
                    .map_or(false, |e| e == "o" || e == "hash");
                if !ext_ok {
                    continue;
                }
                let stem_ok = p
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .map_or(false, |s| valid_stems.contains(s));
                if !stem_ok {
                    let _ = fs::remove_file(&p);
                }
            }
        }
    }
    if let Ok(entries) = fs::read_dir(lib_dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().map_or(false, |e| e == "c") {
                let stem = path.file_stem().unwrap().to_string_lossy().to_string();
                let obj_path = obj_dir.join(format!("{}.o", stem));

                // 标准库预编译采用内容 hash 缓存：源 .c 内容与 .hash 记录一致且 .o
                // 存在时复用，否则重编译并更新 .hash。与用户项目文件同一套判据。
                // feature_mix：将 has_openssl/has_zlib 等编译标志混入 hash，避免
                // 开发库可用性变化后仍复用用不同宏编译的旧 .o 导致链接失败。
                let feature_mix: u64 = if has_openssl { 0x00000001 } else { 0 }
                    ^ if has_zlib { 0x00000002 } else { 0 };
                let hash_path = obj_dir.join(format!("{}.hash", stem));
                let need_compile = match (
                    obj_path.exists(),
                    hash_path.exists(),
                    file_content_hash(&path).map(|h| h ^ feature_mix),
                ) {
                    (true, true, Some(current_hash)) => match read_cached_hash(&hash_path) {
                        Some(cached_hash) => cached_hash != current_hash,
                        None => true,
                    },
                    _ => true,
                };

                if need_compile {
                    if let Err(e) = fs::create_dir_all(obj_dir) {
                        eprintln!(
                            "axc: 无法创建标准库 obj 缓存目录 {}：{}",
                            obj_dir.display(),
                            e
                        );
                        fail_count += 1;
                        continue;
                    }
                    let mut cmd = std::process::Command::new(cc);
                    cmd.arg("-std=c11")
                        .arg("-O0")
                        .arg("-ffunction-sections")
                        .arg("-fdata-sections")
                        .arg("-Wall")
                        .arg("-Wno-unused-function")
                        .arg("-Wno-return-type")
                        .arg("-I")
                        .arg(rt_include)
                        .arg("-I")
                        .arg(header_include);
                    if freestanding {
                        cmd.arg("-DAX_FREESTANDING").arg("-ffreestanding");
                    }
                    // OpenSSL/zlib 宏守卫：系统有对应开发库时定义宏，使 stdlib .c 走真实实现而非 stub
                    if has_openssl {
                        cmd.arg("-DHAVE_OPENSSL");
                    }
                    if has_zlib {
                        cmd.arg("-DHAVE_ZLIB_H");
                    }
                    // Wasm32 目标：clang 需 --target=wasm32-unknown-unknown
                    if target_triple == Some("wasm32-unknown-unknown") {
                        cmd.arg("--target=wasm32-unknown-unknown");
                    }
                    cmd.arg("-c")
                        .arg(&path)
                        .arg("-o")
                        .arg(&obj_path);
                    let out = cmd.output();
                    match out {
                        Ok(o) if o.status.success() => {
                            if let Some(h) = file_content_hash(&path) {
                                write_cached_hash(&hash_path, h);
                            }
                        }
                        Ok(o) => {
                            eprintln!("axc: 标准库 {} 预编译失败", path.display());
                            eprint!("{}", String::from_utf8_lossy(&o.stderr));
                            fail_count += 1;
                            continue;
                        }
                        Err(e) => {
                            eprintln!("axc: 无法调用 C 编译器 {}：{}", cc, e);
                            fail_count += 1;
                            continue;
                        }
                    }
                }

                if obj_path.exists() {
                    result.push(obj_path);
                } else {
                    fail_count += 1;
                }
            }
        }
    }
    result.sort();
    CompileResult {
        objs: result,
        fail_count,
    }
}

/// 探测系统是否安装了 OpenSSL 开发库（头文件 + 编译器能找到 <openssl/evp.h>）。
/// 可用时返回 true，构建时会对 axrt_aes.c / axrt_hmac.c 定义 -DHAVE_OPENSSL，
/// 并在链接时加上 -lcrypto；不可用时保持 stub 行为。
pub fn probe_openssl_available(cc: &str) -> bool {
    use std::io::Write;
    // OpenSSL 开发库候选路径（include, lib）。
    // 优先级：环境变量 AX_OPENSSL_DIR > axc.json 配置 > 系统默认路径（不加 -I/-L）。
    // 不再硬编码任何平台特定路径；用户可通过 `axc env --set AX_OPENSSL_DIR=<dir>` 持久化。
    let mut candidate_inc_libs: Vec<(std::path::PathBuf, std::path::PathBuf)> = Vec::new();
    candidate_inc_libs.push((std::path::PathBuf::new(), std::path::PathBuf::new())); // 系统默认

    // 1. 环境变量（会话级，最高优先级）
    if let Ok(dir) = std::env::var("AX_OPENSSL_DIR") {
        if !dir.is_empty() {
            let p = std::path::PathBuf::from(dir);
            candidate_inc_libs.push((p.join("include"), p.join("lib")));
            candidate_inc_libs.push((p.join("include/openssl"), p.join("lib")));
        }
    }
    // 2. axc.json 配置文件（持久化，由 `axc env --set AX_OPENSSL_DIR=<dir>` 写入）
    if let Some(dir) = crate::cli::read_cc_config("AX_OPENSSL_DIR") {
        if !dir.is_empty() {
            let p = std::path::PathBuf::from(dir);
            candidate_inc_libs.push((p.join("include"), p.join("lib")));
            candidate_inc_libs.push((p.join("include/openssl"), p.join("lib")));
        }
    }

    let tmp_dir = std::env::temp_dir();
    let tag = format!("{}-{}", std::process::id(), now_nanos());
    let src = tmp_dir.join(format!("axc_probe_openssl_{}.c", tag));
    let out = tmp_dir.join(format!("axc_probe_openssl_out_{}", tag));
    let code = r#"#include <openssl/evp.h>
int main(void){ return (int)EVP_aes_256_ecb(); }
"#;
    let write_ok = fs::File::create(&src)
        .and_then(|mut f| f.write_all(code.as_bytes()))
        .is_ok();
    if !write_ok {
        return false;
    }
    let mut ok = false;
    for (inc, lib) in &candidate_inc_libs {
        let mut cmd = Command::new(cc);
        cmd.arg("-std=c11").arg(&src).arg("-o").arg(&out);
        if inc.as_os_str().is_empty() {
            // 系统默认，不加 -I
        } else {
            cmd.arg("-I").arg(inc);
        }
        cmd.arg("-lcrypto");
        if lib.as_os_str().is_empty() {
            // 系统默认，不加 -L
        } else {
            cmd.arg("-L").arg(lib);
        }
        ok = cmd.output().map(|o| o.status.success()).unwrap_or(false);
        if ok { break; }
    }
    // 首次失败时重试一次（临时目录竞态等瞬态问题）
    if !ok {
        for (inc, lib) in &candidate_inc_libs {
            let mut cmd = Command::new(cc);
            cmd.arg("-std=c11").arg(&src).arg("-o").arg(&out);
            if inc.as_os_str().is_empty() {
            } else {
                cmd.arg("-I").arg(inc);
            }
            cmd.arg("-lcrypto");
            if lib.as_os_str().is_empty() {
            } else {
                cmd.arg("-L").arg(lib);
            }
            ok = cmd.output().map(|o| o.status.success()).unwrap_or(false);
            if ok { break; }
        }
    }
    let _ = fs::remove_file(&src);
    let _ = fs::remove_file(&out);
    ok
}

/// 探测系统 zlib 开发库是否可用：编译含 <zlib.h> 的测试程序。
pub fn probe_zlib_available(cc: &str) -> bool {
    use std::io::Write;
    // zlib 开发库候选路径（include, lib）。
    // 优先级：环境变量 AX_ZLIB_DIR > axc.json 配置 > 系统默认路径（不加 -I/-L）。
    // 不再硬编码任何平台特定路径；用户可通过 `axc env --set AX_ZLIB_DIR=<dir>` 持久化。
    let mut candidate_inc_libs: Vec<(std::path::PathBuf, std::path::PathBuf)> = Vec::new();
    candidate_inc_libs.push((std::path::PathBuf::new(), std::path::PathBuf::new())); // 系统默认

    // 1. 环境变量（会话级，最高优先级）
    if let Ok(dir) = std::env::var("AX_ZLIB_DIR") {
        if !dir.is_empty() {
            let p = std::path::PathBuf::from(dir);
            candidate_inc_libs.push((p.join("include"), p.join("lib")));
            candidate_inc_libs.push((p.join("include"), p.join("lib64")));
        }
    }
    // 2. axc.json 配置文件（持久化，由 `axc env --set AX_ZLIB_DIR=<dir>` 写入）
    if let Some(dir) = crate::cli::read_cc_config("AX_ZLIB_DIR") {
        if !dir.is_empty() {
            let p = std::path::PathBuf::from(dir);
            candidate_inc_libs.push((p.join("include"), p.join("lib")));
            candidate_inc_libs.push((p.join("include"), p.join("lib64")));
        }
    }

    let tmp_dir = std::env::temp_dir();
    let tag = format!("{}-{}", std::process::id(), now_nanos());
    let src = tmp_dir.join(format!("axc_probe_zlib_{}.c", tag));
    let out = tmp_dir.join(format!("axc_probe_zlib_{}", tag));
    let code = r#"#include <zlib.h>
int main(void){ return (int)compressBound(0); }
"#;
    let write_ok = fs::File::create(&src)
        .and_then(|mut f| f.write_all(code.as_bytes()))
        .is_ok();
    if !write_ok {
        return false;
    }
    let mut ok = false;
    for (inc, lib) in &candidate_inc_libs {
        let mut cmd = Command::new(cc);
        cmd.arg("-std=c11").arg(&src).arg("-o").arg(&out);
        if inc.as_os_str().is_empty() {
            // 系统默认，不加 -I
        } else {
            cmd.arg("-I").arg(inc);
        }
        cmd.arg("-lz");
        if lib.as_os_str().is_empty() {
            // 系统默认，不加 -L
        } else {
            cmd.arg("-L").arg(lib);
        }
        ok = cmd.output().map(|o| o.status.success()).unwrap_or(false);
        if ok { break; }
    }
    if !ok {
        for (inc, lib) in &candidate_inc_libs {
            let mut cmd = Command::new(cc);
            cmd.arg("-std=c11").arg(&src).arg("-o").arg(&out);
            if inc.as_os_str().is_empty() {
            } else {
                cmd.arg("-I").arg(inc);
            }
            cmd.arg("-lz");
            if lib.as_os_str().is_empty() {
            } else {
                cmd.arg("-L").arg(lib);
            }
            ok = cmd.output().map(|o| o.status.success()).unwrap_or(false);
            if ok { break; }
        }
    }
    let _ = fs::remove_file(&src);
    let _ = fs::remove_file(&out);
    ok
}

/// 探测系统是否安装了 SQLite3 开发库（头文件 + 库文件）。
/// 可用时返回 true，构建时会对 axrt_sqlite.c 定义 -DHAVE_SQLITE3，
/// 并在链接时加上 -lsqlite3；不可用时保持 stub 行为。
pub fn probe_sqlite3_available(cc: &str) -> bool {
    // SQLite3 开发库候选路径（include, lib）。
    // 优先级：环境变量 AX_SQLITE3_DIR > axc.json 配置 > 系统默认路径。
    // 不再硬编码任何平台特定路径；用户可通过 `axc env --set AX_SQLITE3_DIR=<dir>` 持久化。
    let mut candidate_inc_libs: Vec<(std::path::PathBuf, std::path::PathBuf)> = Vec::new();
    candidate_inc_libs.push((std::path::PathBuf::new(), std::path::PathBuf::new())); // 系统默认

    // 1. 环境变量（会话级，最高优先级）
    if let Ok(dir) = std::env::var("AX_SQLITE3_DIR") {
        if !dir.is_empty() {
            let p = std::path::PathBuf::from(dir);
            candidate_inc_libs.push((p.join("include"), p.join("lib")));
            candidate_inc_libs.push((p.join("include"), p.join("lib64")));
        }
    }
    // 2. axc.json 配置文件（持久化，由 `axc env --set AX_SQLITE3_DIR=<dir>` 写入）
    if let Some(dir) = crate::cli::read_cc_config("AX_SQLITE3_DIR") {
        if !dir.is_empty() {
            let p = std::path::PathBuf::from(dir);
            candidate_inc_libs.push((p.join("include"), p.join("lib")));
            candidate_inc_libs.push((p.join("include"), p.join("lib64")));
        }
    }

    for (inc, lib) in &candidate_inc_libs {
        let has_header = inc.as_os_str().is_empty()
            || inc.join("sqlite3.h").exists();
        let has_lib = lib.as_os_str().is_empty()
            || lib.join("libsqlite3.a").exists()
            || lib.join("sqlite3.lib").exists();
        if has_header && has_lib {
            return true;
        }
    }
    false
}

/// 将 axrt_*.c 运行时源文件预编译为 .o 并缓存至 obj_dir，返回成功的 .o 路径列表和失败计数。
/// 若缓存的 .o 对应的源文件内容未变（内容 hash 一致），则直接复用；否则调用 gcc -c 编译后缓存。
/// 会递归进入子目录查找所有 axrt_*.c 文件。
/// has_openssl：系统是否有 OpenSSL 开发库，true 时对 aes/hmac 定义 -DHAVE_OPENSSL。
/// has_zlib：系统是否有 zlib 开发库，true 时对 gzip/zlib/flate 定义 -DHAVE_ZLIB_H。
/// has_sqlite3：系统是否有 SQLite3 开发库，true 时对 axrt_sqlite.c 定义 -DHAVE_SQLITE3。
pub fn rt_obj_files(
    rt_dir: &std::path::Path,
    obj_dir: &std::path::Path,
    cc: &str,
    baremetal: bool,
    tracked: bool,
    has_openssl: bool,
    has_zlib: bool,
    has_sqlite3: bool,
    target_triple: Option<&str>,
) -> CompileResult {
    let mut result = Vec::new();
    let mut fail_count = 0usize;
    rt_obj_files_recursive(rt_dir, obj_dir, cc, rt_dir, baremetal, tracked, has_openssl, has_zlib, has_sqlite3, target_triple, &mut result, &mut fail_count);
    result.sort();
    CompileResult {
        objs: result,
        fail_count,
    }
}

/// 递归收集并预编译 axrt_*.c 文件。
/// baremetal：只编译 BAREMETAL_RTC_ALLOW 白名单内的文件，并加 -DAX_FREESTANDING。
/// tracked：加 -DAX_TRACK_MEM（泄漏追踪变体），标志混入 hash 防止两种模式缓存互串。
/// has_sqlite3：系统是否有 SQLite3 开发库，true 时定义 -DHAVE_SQLITE3。
fn rt_obj_files_recursive(
    dir: &std::path::Path,
    obj_dir: &std::path::Path,
    cc: &str,
    rt_include: &std::path::Path,
    baremetal: bool,
    tracked: bool,
    has_openssl: bool,
    has_zlib: bool,
    has_sqlite3: bool,
    target_triple: Option<&str>,
    result: &mut Vec<PathBuf>,
    fail_count: &mut usize,
) {
    if let Ok(entries) = fs::read_dir(dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                rt_obj_files_recursive(&path, obj_dir, cc, rt_include, baremetal, tracked, has_openssl, has_zlib, has_sqlite3, target_triple, result, fail_count);
            } else if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
                if name.starts_with("axrt_") && name.ends_with(".c") {
                    // axrt_bm.c 是裸机专用基础层（静态堆/mem 家族/mini printf 桩），
                    // hosted 链接会与真实实现（axrt_sync/axrt_core 等）多重定义冲突
                    if !baremetal && name == "axrt_bm.c" {
                        continue;
                    }
                    // 裸机目标：按白名单过滤（相对 rt_dir 路径）
                    if baremetal {
                        let rel = match path.strip_prefix(rt_include) {
                            Ok(r) => r.to_string_lossy().to_string(),
                            Err(_) => name.to_string(),
                        };
                        if !baremetal_rt_allowed(&rel) {
                            continue;
                        }
                    }
                    let stem = path.file_stem().unwrap().to_string_lossy().to_string();
                    let obj_path = obj_dir.join(format!("{}.o", stem));

                    // 运行时预编译采用内容 hash 缓存：源 .c 内容与 .hash 记录一致且
                    // .o 存在时复用，否则重编译并更新 .hash。与用户项目文件同一套判据。
                    // feature_mix：将 has_openssl/has_zlib/has_sqlite3 等编译标志混入 hash，
                    // 避免开发库可用性变化后仍复用用不同宏编译的旧 .o 导致链接失败。
                    let feature_mix: u64 = if has_openssl { 0x00000001 } else { 0 }
                        ^ if has_zlib { 0x00000002 } else { 0 }
                        ^ if has_sqlite3 { 0x00000004 } else { 0 };
                    // AX_RUNTIME_BORROW 始终启用：运行期 borrow tracking 在生产构建也为真实实现。
                    // 混入 hash 避免复用之前以空内联编译的旧运行时 .o。
                    let borrow_hash: u64 = 0xC0FF_B000;
                    // track-mem 标志混入 hash：追踪/生产两种模式缓存不互串。
                    let track_mix: u64 = if tracked { 0x7B03DA1E } else { 0 };
                    let hash_path = obj_dir.join(format!("{}.hash", stem));
                    let need_compile = match (
                        obj_path.exists(),
                        hash_path.exists(),
                        file_content_hash(&path).map(|h| h ^ feature_mix ^ track_mix ^ borrow_hash),
                    ) {
                        (true, true, Some(current_hash)) => match read_cached_hash(&hash_path) {
                            Some(cached_hash) => cached_hash != current_hash,
                            None => true,
                        },
                        _ => true,
                    };

                    if need_compile {
                        if let Err(e) = fs::create_dir_all(obj_dir) {
                            eprintln!(
                                "axc: 无法创建运行时 obj 缓存目录 {}：{}",
                                obj_dir.display(),
                                e
                            );
                            *fail_count += 1;
                            continue;
                        }
                        let mut cmd = std::process::Command::new(cc);
                        cmd.arg("-std=c11")
                            .arg("-O0")
                            .arg("-ffunction-sections")
                            .arg("-fdata-sections")
                            .arg("-Wall")
                            .arg("-Wno-unused-function")
                            .arg("-Wno-return-type")
                            .arg("-I")
                            .arg(rt_include);
                        if baremetal {
                            cmd.arg("-DAX_FREESTANDING").arg("-ffreestanding");
                        }
                        // AX_RUNTIME_BORROW 始终启用：运行期 borrow tracking 在生产构建也为真实实现，
                        // 非空内联，与编译期 borrow checker 互补。
                        cmd.arg("-DAX_RUNTIME_BORROW");
                        // 泄漏追踪变体（F-审计）：AX_TRACK_MEM 开启分配记录表，
                        // 生成的 main 退出前 ax_rt_dump_leaks() 报告未释放分配
                        if tracked {
                            cmd.arg("-DAX_TRACK_MEM");
                        }
                        // OpenSSL 变体：系统有 OpenSSL 开发库时，对 aes/hmac 定义
                        // HAVE_OPENSSL，使其走真实加密实现而非 stub。
                        if has_openssl {
                            cmd.arg("-DHAVE_OPENSSL");
                        }
                        // zlib 变体：系统有 zlib 开发库时，对 gzip/zlib/flate 定义
                        // HAVE_ZLIB_H，使其走真实压缩实现而非 stub。
                        if has_zlib {
                            cmd.arg("-DHAVE_ZLIB_H");
                        }
                        // SQLite3 变体：系统有 SQLite3 开发库时，对 axrt_sqlite.c 定义
                        // HAVE_SQLITE3，使其走真实 SQLite 实现而非 stub。
                        if has_sqlite3 {
                            cmd.arg("-DHAVE_SQLITE3");
                            // 添加 SQLite3 头文件搜索路径（Windows 兼容格式，编译器自行忽略不存在的目录）
                            cmd.arg("-ID:/Portable/mingw64/opt/include");
                            cmd.arg("-I/usr/include");
                            cmd.arg("-I/usr/local/include");
                            cmd.arg("-I/opt/include");
                            cmd.arg("-I/mingw64/include");
                        }
                        // Wasm32 目标：clang 需 --target=wasm32-unknown-unknown
                        if target_triple == Some("wasm32-unknown-unknown") {
                            cmd.arg("--target=wasm32-unknown-unknown");
                        }
                        cmd.arg("-c")
                            .arg(&path)
                            .arg("-o")
                            .arg(&obj_path);
                        let out = cmd.output();
                        match out {
                            Ok(o) if o.status.success() => {
                                if let Some(h) = file_content_hash(&path) {
                                    write_cached_hash(&hash_path, h ^ track_mix ^ borrow_hash);
                                }
                            }
                            Ok(o) => {
                                eprintln!("axc: 运行时 {} 预编译失败", path.display());
                                eprint!("{}", String::from_utf8_lossy(&o.stderr));
                                *fail_count += 1;
                                continue;
                            }
                            Err(e) => {
                                eprintln!("axc: 无法调用 C 编译器 {}：{}", cc, e);
                                *fail_count += 1;
                                continue;
                            }
                        }
                    }

                    if obj_path.exists() {
                        result.push(obj_path);
                    } else {
                        *fail_count += 1;
                    }
                }
            }
        }
    }
}

/// 检查标准库 .o 缓存是否完整：src/ 下的所有 .c 文件都有对应的 .o 缓存。
/// 若缓存不完整（如首次运行尚未生成），返回 false，backend 将正常生成标准库代码。
pub fn lib_obj_cache_complete() -> bool {
    let Some(sdir) = lib_gen_dir() else { return false; };
    let Some(odir) = lib_obj_dir(None) else { return false; };
    let c_files: Vec<_> = lib_c_files(&sdir);
    if c_files.is_empty() {
        return false;
    }
    c_files.iter().all(|cfile| {
        let stem = cfile.file_stem().unwrap().to_string_lossy().to_string();
        let obj_path = odir.join(format!("{}.o", stem));
        obj_path.exists()
    })
}

/// 检查标准库源码是否完整：src/ 下是否已为每个 STDLIB_MODULES 生成 .c 文件。
pub fn lib_src_complete() -> bool {
    let Some(sdir) = lib_gen_dir() else { return false; };
    let c_files: Vec<_> = lib_c_files(&sdir);
    if c_files.is_empty() {
        return false;
    }
    STDLIB_MODULES.iter().all(|mod_name| {
        let c_file = mod_name_to_c_file(mod_name);
        c_files.iter().any(|cf| {
            cf.file_name()
                .and_then(|s| s.to_str())
                .map_or(false, |name| name == c_file)
        })
    })
}

/// 查找 axc/std/ 标准库源码目录
fn find_std_src_dir() -> Option<PathBuf> {
    if let Ok(exe) = std::env::current_exe() {
        let mut cur = exe.parent().map(|d| d.to_path_buf());
        for _ in 0..5 {
            let q = match cur {
                Some(q) => q,
                None => break,
            };
            let c1 = q.join("axc/std");
            if c1.join("string.ax").exists() {
                return Some(c1);
            }
            cur = q.parent().map(|x| x.to_path_buf());
        }
    }
    None
}

/// 标准库模块名：从 axc/std/ 下的 .ax 相对路径推导，
/// 如 string.ax -> std.string，unicode/utf8.ax -> std.unicode.utf8
fn lib_mod_name(ax_file: &std::path::Path, std_src_dir: &std::path::Path) -> Option<String> {
    let rel = ax_file.strip_prefix(std_src_dir).ok()?;
    let rel_str = rel.to_string_lossy().replace('\\', "/");
    // 去掉 .ax 后缀，将 / 替换为 .
    let stem = rel_str.strip_suffix(".ax")?;
    let module = stem.replace('/', ".");
    Some(format!("std.{}", module))
}

/// 递归收集目录下所有 .ax 文件。
fn collect_ax_files(dir: &std::path::Path, result: &mut Vec<PathBuf>) {
    if let Ok(entries) = fs::read_dir(dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                collect_ax_files(&path, result);
            } else if path.extension().map_or(false, |e| e == "ax") {
                result.push(path);
            }
        }
    }
}

/// 模块名转 C 文件名：std.unicode.utf8 -> unicode_utf8.c
fn mod_name_to_c_file(mod_name: &str) -> String {
    let short = mod_name.strip_prefix("std.").unwrap_or(mod_name);
    short.replace('.', "_") + ".c"
}

/// 预编译标准库：为 axc/std/ 下的每个 .ax 模块生成独立的 .c 文件，
/// 写入 dist/axc/lib/gen/，供后续编译为 .o 缓存。
/// 支持子目录（如 axc/std/unicode/utf8.ax -> std.unicode.utf8 -> unicode_utf8.c）。
/// 支持 stdlib 模块间互相导入（如 std.math.big 导入 std.strconv）。
/// 返回 (生成的 .c 文件路径列表, 失败计数)。
pub fn precompile_lib() -> (Vec<PathBuf>, usize) {
    let mut fail_count = 0usize;

    let std_src_dir = match find_std_src_dir() {
        Some(d) => d,
        None => {
            eprintln!("axc: 找不到标准库源码目录 axc/std/");
            return (Vec::new(), 1);
        }
    };

    let lib_dir = match lib_gen_dir() {
        Some(d) => d,
        None => {
            eprintln!("axc: 找不到标准库目录 axc/lib/");
            return (Vec::new(), 1);
        }
    };
    let gen_dir = lib_dir;
    if fs::create_dir_all(&gen_dir).is_err() {
        eprintln!("axc: 无法创建标准库生成目录 {}", gen_dir.display());
        return (Vec::new(), 1);
    }

    let mut ax_files: Vec<PathBuf> = Vec::new();
    collect_ax_files(&std_src_dir, &mut ax_files);
    ax_files.sort();

    // ========================================================================
    // 第一阶段：读取、词法、语法分析所有 .ax 文件（保留源码以供 Diags 使用）
    // ========================================================================
    struct ParsedModule {
        canon: String,
        path: PathBuf,
        source: String,
        module: ast::Module,
    }
    let mut parsed: Vec<ParsedModule> = Vec::new();

    for ax_path in &ax_files {
        let mod_name = match lib_mod_name(ax_path, &std_src_dir) {
            Some(n) => n,
            None => continue,
        };
        // 只预编译 STDLIB_MODULES 注册表内的模块。axc/std/ 下存在嵌套目录的
        // 孤儿副本（如 std/signal/signal.ax 与 std/signal.ax 并存、内容不同），
        // 其 mod_name（std.signal.signal）不在注册表；若一并预编译，末段前缀
        // 与正主相同（signal__ignore 等），全量链接时 multiple definition。
        if !STDLIB_MODULES.contains(&mod_name.as_str()) {
            continue;
        }

        let src = match fs::read_to_string(ax_path) {
            Ok(s) => s,
            Err(e) => {
                eprintln!("axc: 无法读取标准库 {}：{}", mod_name, e);
                fail_count += 1;
                continue;
            }
        };

        let mut d = Diags::new();
        d.lang = Lang::resolve(None);
        let normalized = lexer::normalize(&src);
        d.add_source(ax_path.to_string_lossy().as_ref(), &normalized);
        let toks = lexer::lex(&src, ax_path.to_string_lossy().as_ref(), &mut d);

        if d.has_error() {
            eprintln!("axc: 标准库 {} 词法/语法错误，跳过预编译", mod_name);
            eprintln!("{}", d.format_text());
            fail_count += 1;
            continue;
        }

        let mod_ = parser::parse_module(toks, ax_path.to_string_lossy().as_ref(), &mut d, 0);

        if d.has_error() {
            eprintln!("axc: 标准库 {} 解析错误，跳过预编译", mod_name);
            eprintln!("{}", d.format_text());
            fail_count += 1;
            continue;
        }

        parsed.push(ParsedModule {
            canon: mod_name,
            path: ax_path.clone(),
            source: src,
            module: mod_,
        });
    }

    // 构建 path_canon：所有 stdlib 模块名 → 其本身，供导入解析使用
    let mut path_canon = HashMap::new();
    for pm in &parsed {
        path_canon.insert(pm.canon.clone(), pm.canon.clone());
    }

    // ========================================================================
    // 第二阶段：语义分析 + C 代码生成（每个模块可引用其他 stdlib 模块）
    // ========================================================================
    let mut generated = Vec::new();

    for (i, pm) in parsed.iter().enumerate() {
        let mod_name = &pm.canon;
        let ax_path = &pm.path;

        // 构建 extras：除了当前模块外的所有解析模块，使互相导入能够解析
        let extras: Vec<sema::ExtraMod> = parsed
            .iter()
            .enumerate()
            .filter(|(j, _)| *j != i)
            .map(|(_, other)| sema::ExtraMod {
                canon: other.canon.clone(),
                file_path: other.path.to_string_lossy().to_string(),
                module: &other.module,
            })
            .collect();

        // 语义分析
        let mut d = Diags::new();
        d.lang = Lang::resolve(None);
        let normalized = lexer::normalize(&pm.source);
        d.add_source(ax_path.to_string_lossy().as_ref(), &normalized);

        let mut s = sema::analyze_multi(
            &pm.module,
            &mut d,
            ax_path.to_string_lossy().as_ref(),
            false, // require_main
            extras,
            path_canon.clone(),
            mod_name, // entry_canon：入口模块的 canon，确保 public 符号注册到 module_exports
            None, // target：标准库预编译为 hosted 模式
            false, // freestanding
        );

        if (*s.d).has_error() {
            crate::axc_debug!("axc: [DEBUG] mod_name={} ax_path={:?}", mod_name, ax_path);
            eprintln!("axc: 标准库 {} 语义错误，跳过预编译", mod_name);
            eprintln!("{}", (*s.d).format_text());
            fail_count += 1;
            continue;
        }

        // 生成 C 代码（skip_stdlib=true，仅生成目标模块）
        let csrc = CodeGen::build_c(
            &s,
            ax_path.to_string_lossy().as_ref(),
            "exe",
            true,
            Some(mod_name),
            false, // freestanding：预编译标准库不启用裸机模式
            None,  // target：预编译标准库不指定目标平台
        );

        // 写入生成目录：扁平化 C 文件名，如 unicode_utf8.c
        let c_file_name = mod_name_to_c_file(mod_name);
        let c_path = gen_dir.join(&c_file_name);

        // 铁律断言：禁止重复嵌套（历史曾出现 generated/generated/ 导致 .c 找不到）。
        let c_path_str = c_path.to_string_lossy().to_string();
        let gen_count = c_path_str.match_indices("generated").count();
        assert!(
            gen_count == 0,
            "axc: 标准库 .c 写入路径出现重复嵌套 'generated'：{}，请检查 precompile_lib() 是否重复 join",
            c_path_str
        );
        assert!(
            c_path_str.ends_with(".c"),
            "axc: 标准库生成文件必须以 .c 结尾：{}",
            c_path_str
        );

        match fs::write(&c_path, &csrc) {
            Ok(()) => {
                generated.push(c_path);
            }
            Err(e) => {
                eprintln!("axc: 无法写入标准库 C 文件 {}：{}", c_path.display(), e);
                fail_count += 1;
            }
        }
    }

    // 孤儿 .c 清理：删除 gen/ 中不在本次生成集合的旧 .c（如 STDLIB_MODULES
    // 过滤生效前生成的嵌套副本 signal_signal.c——残留会被 lib_obj_files 当作
    // 合法源继续编译出与正主符号冲突的 .o）。
    let valid_c: HashSet<String> = generated
        .iter()
        .filter_map(|p| p.file_name().map(|n| n.to_string_lossy().to_string()))
        .collect();
    if let Ok(entries) = fs::read_dir(&gen_dir) {
        for entry in entries.flatten() {
            let p = entry.path();
            if p.extension().map_or(false, |e| e == "c") {
                let name = p.file_name().map(|n| n.to_string_lossy().to_string());
                match name {
                    Some(n) if valid_c.contains(&n) => {}
                    _ => {
                        let _ = fs::remove_file(&p);
                    }
                }
            }
        }
    }

    (generated, fail_count)
}


/// 生成 freestanding 链接器脚本内容（.ld 文件）。
/// entry 是复位处理程序符号名（如 "Reset_Handler"），path 是源文件路径（用于注释）。
/// target 决定 MEMORY 区域的地址布局。
fn gen_linker_script_content(entry: &str, path: &str, target: Option<&str>) -> String {
    // 根据目标平台确定内存布局（支持短名与完整三元组）
    let t = target.unwrap_or("arm");
    let (flash_origin, flash_len, ram_origin, ram_len) = if t.starts_with("riscv") {
        // RAM 128K：需容纳 AX_BM_HEAP_SIZE（默认 64K 静态堆）+ .data/.bss/栈
        ("0x80000000", "256K", "0x80200000", "128K")
    } else if t.starts_with("x86_64") {
        ("0x100000", "1M", "0x200000", "4M")
    } else {
        // arm / arm-none-eabi / aarch64-* 等默认 ARM 类布局
        // RAM 128K：需容纳 AX_BM_HEAP_SIZE（默认 64K 静态堆）+ .data/.bss/栈
        ("0x08000000", "256K", "0x20000000", "128K")
    };
    format!(
        r#"/* axlang freestanding linker script
 * Generated by axc {version} from {path}
 * Target: bare metal (no OS, no standard library)
 * Platform: {platform}
 */

ENTRY({entry})

/* 内存区域：可根据目标芯片调整 */
MEMORY
{{
  FLASH (rx)  : ORIGIN = {flash_origin}, LENGTH = {flash_len}
  RAM   (rwx) : ORIGIN = {ram_origin}, LENGTH = {ram_len}
}}

/* 节区定义 */
SECTIONS
{{
  /* 中断向量表：放在 FLASH 起始处，供 bootloader / 硬件读取 */
  .isr_vector :
  {{
    KEEP(*(.isr_vector))
    . = ALIGN(4);
  }} > FLASH

  /* 代码段 */
  .text :
  {{
    *(.text)
    *(.text*)
    . = ALIGN(4);
  }} > FLASH

  /* 只读数据 */
  .rodata :
  {{
    *(.rodata)
    *(.rodata*)
    . = ALIGN(4);
  }} > FLASH

  /* 初始化/终结数组（C++ 风格，兼容） */
  .init_array :
  {{
    KEEP(*(.init_array))
    . = ALIGN(4);
  }} > FLASH

  .fini_array :
  {{
    KEEP(*(.fini_array))
    . = ALIGN(4);
  }} > FLASH

  /* 已初始化数据：FLASH 中存初始值，启动时拷贝到 RAM */
  .data :
  {{
    . = ALIGN(4);
    _sdata = .;
    *(.data)
    *(.data*)
    *(.sdata)
    *(.sdata*)
    _edata = .;
    . = ALIGN(4);
  }} > RAM AT > FLASH

  /* 未初始化数据（BSS） */
  .bss :
  {{
    . = ALIGN(4);
    _sbss = .;
    *(.bss)
    *(.bss*)
    *(.sbss)
    *(.sbss*)
    *(COMMON)
    _ebss = .;
    . = ALIGN(4);
  }} > RAM

  /* 堆栈顶 */
  _estack = ORIGIN(RAM) + LENGTH(RAM);
  _min_stack_size = 0x400;

  /* 供启动代码使用的符号 */
  _sidata = LOADADDR(.data);
  _sdata = .;
  _edata = .;
  _sbss = .;
  _ebss = .;
}}
"#,
        version = option_env!("AXC_PKG_VERSION").unwrap_or(env!("CARGO_PKG_VERSION")),
        path = path,
        platform = target.unwrap_or("arm"),
        flash_origin = flash_origin,
        flash_len = flash_len,
        ram_origin = ram_origin,
        ram_len = ram_len,
    )
}

/// 单个链接依赖项：库名（如 "crypto"）+ 可选的库搜索目录。
/// 由标准库 .ax 源码头部的 `link_deps` 声明解析而来。
#[derive(Clone, Debug)]
struct LinkDep {
    lib: String,
    dirs: Vec<String>,
}

/// 从 .ax 源码内容中解析 `link_deps` 声明。
/// 支持两种格式：
///   // link_deps: ["ssl", "crypto"]
///   // link_deps: [{"lib": "sqlite3", "dirs": ["/usr/lib", "/usr/local/lib"]}]
/// 也匹配 JSDoc 内的 `* link_deps: ...` 行。
fn parse_link_deps(source: &str) -> Vec<LinkDep> {
    let mut deps = Vec::new();
    for line in source.lines() {
        let trimmed = line.trim();
        let content = if let Some(rest) = trimmed.strip_prefix("// link_deps:") {
            rest.trim()
        } else if let Some(rest) = trimmed.strip_prefix("* link_deps:") {
            rest.trim()
        } else {
            continue;
        };
        if let Ok(arr) = serde_json::from_str::<Vec<Value>>(content) {
            for item in arr {
                match item {
                    Value::String(s) => {
                        deps.push(LinkDep { lib: s, dirs: Vec::new() });
                    }
                    Value::Object(obj) => {
                        let lib = obj
                            .get("lib")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string();
                        let dirs = obj
                            .get("dirs")
                            .and_then(|v| v.as_array())
                            .map(|arr| {
                                arr.iter()
                                    .filter_map(|v| v.as_str().map(String::from))
                                    .collect()
                            })
                            .unwrap_or_default();
                        if !lib.is_empty() {
                            deps.push(LinkDep { lib, dirs });
                        }
                    }
                    _ => {}
                }
            }
        }
    }
    deps
}

/// 收集标准库所有模块的 `link_deps` 声明。
/// 从 axc/std/ 递归读取所有 .ax 源码，解析头部的 link_deps，
/// 返回 模块短名 → link_deps 列表 的映射。
fn collect_stdlib_link_deps() -> HashMap<String, Vec<LinkDep>> {
    let mut result = HashMap::new();
    let Some(std_src_dir) = find_std_src_dir() else { return result; };
    let mut ax_files: Vec<PathBuf> = Vec::new();
    collect_ax_files(&std_src_dir, &mut ax_files);
    for ax_path in &ax_files {
        let mod_name = match lib_mod_name(ax_path, &std_src_dir) {
            Some(n) => n,
            None => continue,
        };
        let short_name = mod_name
            .strip_prefix("std.")
            .unwrap_or(&mod_name)
            .replace('.', "_");
        let src = match fs::read_to_string(ax_path) {
            Ok(s) => s,
            Err(_) => continue,
        };
        let deps = parse_link_deps(&src);
        if !deps.is_empty() {
            result.insert(short_name, deps);
        }
    }
    result
}

/// 多文件编译：将多个 C 源码分别编译为独立的 {stem}.o（带 hash 缓存），
/// 然后全部与 axrt / 标准库 .o 一起链接。
pub fn compile_multi_c_files(
    srcs: &[(String, String)], // (c_source, file_path)
    opts: &crate::cli::Opts,
    out_path: &std::path::Path,
    kind: &str,
    _skip_stdlib: bool,
) -> Option<()> {
    // 目标信息：host 或交叉（决定缓存子目录、AX_FREESTANDING、链接库选择）
    let tinfo = crate::driver::target::resolve(opts.target.as_deref());
    let target_sub = tinfo.cache_subdir();
    // 探测 OpenSSL/zlib/SQLite3 开发库：可用时对应模块走真实实现，链接 -lcrypto / -lz / -lsqlite3
    let has_openssl = probe_openssl_available(&opts.cc);
    let has_zlib = probe_zlib_available(&opts.cc);
    let has_sqlite3 = probe_sqlite3_available(&opts.cc);
    let rt = match rt_dir() {
        Some(r) => r,
        None => {
            eprintln!("axc: 找不到运行时目录 axc/rtc（缺 axrt.h / axrt.c）");
            return None;
        }
    };

    let workdir = std::env::temp_dir().join(format!(
        "axc-{}-{}",
        std::process::id(),
        now_nanos()
    ));
    if fs::create_dir_all(&workdir).is_err() {
        eprintln!("axc: 无法创建构建目录 {}", workdir.display());
        return None;
    }

    // 复制 axrt.h 和 axrt_internal.h 到工作目录
    let _ = fs::copy(rt.join("axrt.h"), workdir.join("axrt.h"));
    let _ = fs::copy(rt.join("axrt_internal.h"), workdir.join("axrt_internal.h"));

    // freestanding 模式：生成链接器脚本 linker.ld 到 workdir
    let linker_script_path = if opts.freestanding {
        let ls_path = workdir.join("linker.ld");
        let ls_content = gen_linker_script_content("Reset_Handler", &srcs[0].1, opts.target.as_deref());
        if fs::write(&ls_path, &ls_content).is_err() {
            eprintln!("axc: 无法写入链接器脚本 {}", ls_path.display());
            return None;
        }
        eprintln!("axc: freestanding 链接器脚本已生成 -> {}", ls_path.display());
        Some(ls_path)
    } else {
        None
    };

    // axrt 运行时 .o：直接复用预编译缓存，不 hash 检查、不重新编译
    // --track-mem：使用 rtc-tracked 缓存（-DAX_TRACK_MEM 变体）；缺失或为空时自动补编
    let use_tracked = opts.track_mem && !tinfo.is_baremetal();
    let rt_odir = match rtc_obj_dir(target_sub.as_deref(), use_tracked) {
        Some(d) if d.exists() && dir_has_objects(&d) => d,
        _ if use_tracked => {
            // 追踪缓存缺失/为空：立即按追踪模式预编译（成功后重取目录）
            if let (Some(rt), Some(odir)) = (
                rt_dir(),
                rtc_obj_dir(target_sub.as_deref(), true),
            ) {
                let has_openssl = probe_openssl_available(&opts.cc);
                let has_zlib = probe_zlib_available(&opts.cc);
                let has_sqlite3 = probe_sqlite3_available(&opts.cc);
                let res = rt_obj_files(&rt, &odir, &opts.cc, false, true, has_openssl, has_zlib, has_sqlite3, tinfo.triple.as_deref());
                if res.fail_count == 0 {
                    odir
                } else {
                    eprintln!("axc: --track-mem 运行时预编译失败 {} 个模块", res.fail_count);
                    return None;
                }
            } else {
                eprintln!("axc: --track-mem 找不到运行时目录 axc/rtc");
                return None;
            }
        }
        _ => {
            // 缓存目录缺失：自动预编译运行时库（非 tracked 模式，生产构建）。
            // rt_obj_files_recursive 内已始终传入 -DAX_RUNTIME_BORROW，使 borrow API 为真实实现。
            if let (Some(rt), Some(odir)) = (
                rt_dir(),
                rtc_obj_dir(target_sub.as_deref(), false),
            ) {
                let has_openssl = probe_openssl_available(&opts.cc);
                let has_zlib = probe_zlib_available(&opts.cc);
                let has_sqlite3 = probe_sqlite3_available(&opts.cc);
                let res = rt_obj_files(&rt, &odir, &opts.cc, false, false, has_openssl, has_zlib, has_sqlite3, tinfo.triple.as_deref());
                if res.fail_count == 0 {
                    odir
                } else {
                    eprintln!("axc: 运行时预编译失败 {} 个模块", res.fail_count);
                    return None;
                }
            } else {
                eprintln!("axc: 找不到运行时目录 axc/rtc");
                return None;
            }
        }
    };
    let mut rt_objs: Vec<PathBuf> = Vec::new();
    if let Ok(entries) = fs::read_dir(&rt_odir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().map_or(false, |e| e == "o") {
                let fname = path.file_name().unwrap().to_string_lossy().to_string();
                // hosted 链接绝不带裸机桩（旧缓存可能残留 axrt_bm.o）
                if !opts.freestanding && fname == "axrt_bm.o" {
                    continue;
                }
                let dst = workdir.join(&fname);
                if fs::copy(&path, &dst).is_ok() {
                    rt_objs.push(dst);
                }
            }
        }
    }
    rt_objs.sort();

    // 复制标准库头文件（从 axc/lib/，与生成的 .c 目录分离）
    let hdir = match lib_header_dir() {
        Some(d) => d,
        None => {
            eprintln!("axc: 找不到标准库头文件目录 axc/lib（缺 axc_stdlib.h）");
            return None;
        }
    };
    let _ = fs::copy(hdir.join("axc_stdlib.h"), workdir.join("axc_stdlib.h"));

    // --- 按需链接标准库模块 ---
    // 扫描所有用户 C 源码，收集实际引用的 ax_std_* / ax_* 前缀函数，
    // 仅链接对应的标准库模块 .o，避免全量链接 24 个模块。
    let mut used_stdlib_mods: HashSet<String> = HashSet::new();
    let stdlib_prefixes = [
        ("ax_std_mutex_", "sync"),
        ("ax_std_rwmutex_", "sync"),
        ("ax_std_waitgroup_", "sync"),
        ("ax_std_once_do", "sync"),
        ("ax_std_atomic_", "atomic"),
        ("ax_std_string_", "string"),
        ("ax_std_file_", "file"),
        ("ax_std_slice_", "slices"),
        ("ax_std_flag_", "flag"),
        ("ax_std_env_", "env"),
        ("ax_std_encoding_base32_", "base32"),
        ("ax_base64_", "base64"),
        ("ax_hex_", "hex"),
        ("ax_std_crypto_md5_", "crypto_md5"),
        ("ax_std_crypto_sha1_", "crypto_sha1"),
        ("ax_std_crypto_sha256_", "crypto_sha256"),
        ("ax_std_crypto_sha512_", "crypto_sha512"),
        ("ax_std_rand_", "rand"),
        ("ax_std_path_", "path"),
        ("ax_utf8_", "utf8"),
        ("ax_std_locale_", "locale"),
        // 补充缺失的前缀，确保按需链接时相关 .o 能被正确检测并链接
        ("assert__", "assert"),
        ("io__", "io"),
        ("os__", "os"),
        ("strconv__", "strconv"),
        ("context__", "context"),
    ];
    for (csrc, _) in srcs {
        for (prefix, mod_name) in &stdlib_prefixes {
            if csrc.contains(prefix) {
                used_stdlib_mods.insert(mod_name.to_string());
            }
        }
    }

    // 递归扫描标准库源码，发现模块间依赖（如 assert.c 内部调用 os__exit，则 os 模块也需链接）
    // 最多迭代 8 轮，足以覆盖标准库内部的传递依赖链
    if let Some(hdir) = lib_header_dir() {
        for _ in 0..8 {
            let mut newly_added = false;
            for sub in ["src", "gen"] {
                let sdir = hdir.join(sub);
                if let Ok(entries) = fs::read_dir(&sdir) {
                    for entry in entries.flatten() {
                        let path = entry.path();
                        if path.extension().map_or(false, |e| e == "c") {
                            if let Ok(csrc) = fs::read_to_string(&path) {
                                for (prefix, mod_name) in &stdlib_prefixes {
                                    if csrc.contains(prefix) && !used_stdlib_mods.contains(*mod_name) {
                                        used_stdlib_mods.insert(mod_name.to_string());
                                        newly_added = true;
                                    }
                                }
                            }
                        }
                    }
                }
            }
            if !newly_added {
                break;
            }
        }
    }

    // 建立 .o 文件 stem → 标准库模块名的映射，用于按需链接：
    // 仅链接 used_stdlib_mods 中实际被用户代码引用的模块对应的 .o，
    // 避免全量链接所有标准库模块；对同一模块的多个 .o（如 encoding_base32.o
    // 与缓存残留的 base32.o）只保留第一个，防止 multiple definition。
    let stem_to_mod: HashMap<&str, &str> = [
        ("assert", "assert"),
        ("atomic", "atomic"),
        ("base64", "base64"),
        ("bufio", "bufio"),
        ("bytes", "bytes"),
        ("compress_bzip2", "compress_bzip2"),
        ("compress_flate", "compress_flate"),
        ("compress_gzip", "compress_gzip"),
        ("compress_tar", "compress_tar"),
        ("compress_zip", "compress_zip"),
        ("compress_zlib", "compress_zlib"),
        ("crypto_aes", "crypto_aes"),
        ("crypto_hmac", "crypto_hmac"),
        ("crypto_md5", "crypto_md5"),
        ("crypto_rand", "crypto_rand"),
        ("crypto_sha1", "crypto_sha1"),
        ("crypto_sha256", "crypto_sha256"),
        ("crypto_sha512", "crypto_sha512"),
        ("csv", "csv"),
        ("encoding_base32", "base32"),
        ("encoding_xml", "encoding_xml"),
        ("env", "env"),
        ("errors", "errors"),
        ("file", "file"),
        ("filepath", "filepath"),
        ("flag", "flag"),
        ("hash", "hash"),
        ("hex", "hex"),
        ("io", "io"),
        ("iter", "iter"),
        ("json", "json"),
        ("locale", "locale"),
        ("log", "log"),
        ("math", "math"),
        ("math_big", "math_big"),
        ("math_cmp", "math_cmp"),
        ("net_http", "http"), // 与缓存残留的 http.o 同一模块
        ("os", "os"),
        ("os_exec", "os_exec"),
        ("os_user", "os_user"),
        ("path", "path"),
        ("rand", "rand"),
        ("regexp", "regexp"),
        ("signal", "signal"),
        ("slices", "slices"),
        ("string", "string"),
        ("sync", "sync"),
        ("time", "time"),
        ("unicode_utf16", "utf16"), // 与缓存残留的 utf16.o 同一模块
        ("unicode_utf8", "utf8"),
        // 0.0.32 新增 stdlib 模块（与 precompile_lib 的 mod_name_to_c_file 对齐）
        ("alloc", "alloc"),
        ("async", "async"),
        ("chan", "chan"),
        ("context", "context"),
        ("compress_gzip_gzip", "compress_gzip_gzip"),
        ("container_heap", "container_heap"),
        ("crypto_aes_aes", "crypto_aes_aes"),
        ("crypto_hmac_hmac", "crypto_hmac_hmac"),
        ("crypto_tls", "crypto_tls"),
        ("db_sqlite", "db_sqlite"),
        ("encoding_binary", "encoding_binary"),
        ("future", "future"),
        ("html_template", "html_template"),
        ("math_bits", "math_bits"),
        ("net_socket", "net_socket"),
        ("net_url", "net_url"),
        ("signal_signal", "signal_signal"),
        ("sort", "sort"),
        ("strconv", "strconv"),
        ("unicode_utf32", "unicode_utf32"),
        // 缓存目录中残留的旧文件名（与上述模块重复，只保留第一个匹配）
        ("base32", "base32"),
        ("http", "http"),
        ("utf16", "utf16"),
    ].into_iter().collect();

    // 第二遍按需链接扫描：std 模块间符号是 `{stem}__{func}` 格式（如
    // `string__join`、`html_template__Escape`），不在 ax_std_* 前缀表里。
    // 用户 TU 引用了某 std 模块的符号（直接 import 或经其他 std 模块间接
    // 调用）时，按 `{stem}__` 子串命中并链接对应 .o。
    for (csrc, _) in srcs {
        for (stem, mod_name) in &stem_to_mod {
            if csrc.contains(&format!("{}__", stem)) {
                used_stdlib_mods.insert(mod_name.to_string());
            }
        }
    }

    // 标准库 .o：仅复制被用户代码实际引用的模块（按需链接）
    let mut lib_objs: Vec<PathBuf> = Vec::new();
    let mut linked_mods: HashSet<String> = HashSet::new(); // 防止同一模块多个 .o 重复链接
    let lib_odir = match lib_obj_dir(target_sub.as_deref()) {
        Some(d) if d.exists() => d,
        _ => {
            eprintln!("axc: 找不到标准库 .o 缓存目录（dist/obj/{}/{}），请先运行 axc compile-core --target={} 或确保发行包完整", obj_platform(), target_sub.as_deref().unwrap_or("lib"), tinfo.triple.as_deref().unwrap_or("host"));
            return None;
        }
    };
    if let Ok(entries) = fs::read_dir(&lib_odir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().map_or(false, |e| e == "o") {
                let fname = path.file_name().unwrap().to_string_lossy().to_string();
                let stem = std::path::Path::new(&fname)
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("");
                // 查找该 .o 对应的标准库模块名
                let mod_name = match stem_to_mod.get(stem) {
                    Some(m) => *m,
                    None => continue, // 不在标准库模块映射中，跳过（旧缓存残留）
                };
                // 链接所有映射内的 std .o（不再按 used_stdlib_mods 过滤）：
                // std 模块间存在传递依赖（如 html_template.o 内部调用 string__join），
                // 仅扫用户源码无法得到完整依赖闭包；.o 函数均为全局符号，全量链接
                // 由链接器按需解析，未引用的 .o 不增大产物体积。
                // if !used_stdlib_mods.contains(mod_name) { continue; }
                // 同一模块只链接第一个 .o，避免 multiple definition
                if !linked_mods.insert(mod_name.to_string()) {
                    continue;
                }
                let dst = workdir.join(&fname);
                if fs::copy(&path, &dst).is_ok() {
                    lib_objs.push(dst);
                }
            }
        }
    }
    lib_objs.sort();

    // --- link_deps：从标准库 .ax 源码头部解析 link_deps，按需透传 -L / -l ---
    let std_link_deps = collect_stdlib_link_deps();
    let mut link_deps_dirs: Vec<String> = Vec::new();
    let mut link_deps_libs: Vec<String> = Vec::new();
    let mut seen_dep_libs: HashSet<String> = HashSet::new();
    for obj in &lib_objs {
        let fname = obj.file_name().unwrap().to_string_lossy().to_string();
        let stem = Path::new(&fname)
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("");
        if let Some(mod_name) = stem_to_mod.get(stem) {
            if let Some(deps) = std_link_deps.get(*mod_name) {
                for dep in deps {
                    for d in &dep.dirs {
                        link_deps_dirs.push(format!("-L{}", d));
                    }
                    if seen_dep_libs.insert(dep.lib.clone()) {
                        link_deps_libs.push(format!("-l{}", dep.lib));
                    }
                }
            }
        }
    }

    // 确定用户项目目录：取第一个源文件的父目录作为项目根，缓存写入其下的 obj/ 子目录
    // 规范为绝对路径，避免 gcc 在 workdir 中运行时相对路径解析错误
    let project_dir = std::path::Path::new(&srcs[0].1)
        .parent()
        .map(|p| p.to_path_buf())
        .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from(".")));
    let project_dir = if project_dir.is_relative() {
        std::env::current_dir()
            .unwrap_or_else(|_| std::path::PathBuf::from("."))
            .join(&project_dir)
    } else {
        project_dir
    };

    // 为每个用户源文件独立编译为 {stem}.o，带 hash 缓存
    let mut user_objs: Vec<PathBuf> = Vec::new();
    for (csrc, path) in srcs {
        let stem = std::path::Path::new(path)
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("unit")
            .to_string();

        let cpath = workdir.join(format!("{}.c", stem));
        if fs::write(&cpath, csrc).is_err() {
            eprintln!("axc: 无法写入 {}", cpath.display());
            return None;
        }

        let obj_path = compile_user_file_to_obj(&cpath, &stem, &workdir, &project_dir, opts, kind)?;
        user_objs.push(obj_path);
    }

    let out_abs = if out_path.is_absolute() {
        out_path.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|c| c.join(out_path))
            .unwrap_or_else(|_| out_path.to_path_buf())
    };

    let is_shared = kind == "shared";
    let is_static = kind == "static";

    // 共享库模式：收集导出符号（从所有 C 源码中扫描 ax_export_）
    let mut export_list_path: Option<PathBuf> = None;
    if is_shared {
        let mut all_exports: Vec<String> = Vec::new();
        for (csrc, _) in srcs {
            let exports: Vec<String> = csrc
                .lines()
                .filter_map(|line| {
                    let trimmed = line.trim();
                    let pos = match trimmed.find("ax_export_") {
                        Some(p) => p,
                        None => return None,
                    };
                    let rest = &trimmed[pos..];
                    let end = rest
                        .find(|c: char| c == '(' || c.is_whitespace())
                        .unwrap_or(rest.len());
                    let name = &rest[..end];
                    if !name.is_empty() {
                        Some(name.to_string())
                    } else {
                        None
                    }
                })
                .collect();
            all_exports.extend(exports);
        }
        all_exports.sort();
        all_exports.dedup();

        if !all_exports.is_empty() {
            if cfg!(windows) {
                let def_path = workdir.join("exports.def");
                let mut def_content = String::from("EXPORTS\n");
                for name in &all_exports {
                    def_content.push_str(&format!("    {}\n", name));
                }
                if fs::write(&def_path, &def_content).is_ok() {
                    export_list_path = Some(def_path);
                }
            } else {
                let map_path = workdir.join("exports.map");
                let mut map_content = String::from("{\n  global:\n");
                for (i, name) in all_exports.iter().enumerate() {
                    let comma = if i + 1 < all_exports.len() { ";" } else { "" };
                    map_content.push_str(&format!("    {};{}\n", name, comma));
                }
                map_content.push_str("  local: *;\n};\n");
                if fs::write(&map_path, &map_content).is_ok() {
                    export_list_path = Some(map_path);
                }
            }
        }
    }

    // 静态链接库：将所有 .o 打包为 .a/.lib
    if is_static {
        let mut all_objs: Vec<PathBuf> = Vec::new();
        all_objs.extend(user_objs);
        all_objs.extend(rt_objs);
        all_objs.extend(lib_objs);

        // ar 查找与 axc doctor 共用 find_ar_near_cc：从 gcc 文件名推导发行包前缀
        //（兼容 xPack 等别名，如 riscv-none-elf-ar.exe），再裸名 → PATH 兜底
        let ar_path = crate::driver::target::find_ar_near_cc(std::path::Path::new(&opts.cc), "")
            .map(|p| p.to_string_lossy().to_string())
            .unwrap_or_else(|| "ar".to_string());

        let mut ar_cmd = std::process::Command::new(&ar_path);
        ar_cmd.arg("rcs").arg(&out_abs);
        for obj in &all_objs {
            ar_cmd.arg(obj);
        }
        let ar_out = ar_cmd.current_dir(&workdir).output();
        match ar_out {
            Ok(o) if o.status.success() => {}
            Ok(o) => {
                eprintln!("axc: 静态库打包失败（ar rcs）");
                eprint!("{}", String::from_utf8_lossy(&o.stderr));
                return None;
            }
            Err(e) => {
                eprintln!("axc: 无法调用 ar 工具 {}：{}", ar_path, e);
                return None;
            }
        }

        if opts.keep {
            eprintln!("axc: 构建目录 {}", workdir.display());
        } else {
            let _ = fs::remove_dir_all(&workdir);
        }
        return Some(());
    }

    // 构建 gcc 链接命令：所有用户 .o + axrt .o + 标准库 .o
    let mut cmd = std::process::Command::new(&opts.cc);
    cmd.arg("-std=c11")
        .arg(format!("-O{}", opts.opt_level))
        .arg("-ffunction-sections")
        .arg("-fdata-sections")
        .arg("-Wall")
        .arg("-Wno-unused-function")
        .arg("-Wno-return-type")
        .arg("-Wno-unused-label")
        .arg("-I")
        .arg(&workdir)
        .arg("-o")
        .arg(&out_abs)
        .arg("-Wl,--gc-sections");
    // LTO 链接：跨 .o 内联、常量传播、死代码剔除（仅在启用优化时开启）
    if opts.opt_level != "0" {
        cmd.arg("-flto");
    }
    // Wasm32 目标：clang 需 --target=wasm32-unknown-unknown 指定目标架构（编译和链接均需）
    if tinfo.triple.as_deref() == Some("wasm32-unknown-unknown") {
        cmd.arg("--target=wasm32-unknown-unknown");
    }

    // --debug-info：链接时保留 DWARF 调试信息（P1-6）
    if opts.debug_info {
        cmd.arg("-g");
    }

    // A2 链接控制：库搜索目录（axc.toml [link].dirs + CLI -L/--link-dir），
    // 置于对象之前——不影响符号解析顺序，仅扩展搜索范围
    let link_cfg = crate::cli::load_link_cfg();
    for d in link_cfg.dirs.iter().chain(opts.link_dirs.iter()) {
        cmd.arg(format!("-L{}", d));
    }
    // link_deps 声明的库搜索目录（来自标准库模块头部）
    for d in &link_deps_dirs {
        cmd.arg(d.as_str());
    }

    // freestanding 模式：添加 -nostdlib -ffreestanding 及链接器脚本
    if opts.freestanding {
        cmd.arg("-nostdlib").arg("-ffreestanding");
        if let Some(ref ls_path) = linker_script_path {
            cmd.arg(format!("-T{}", ls_path.display()));
        }
    }    // 添加所有用户 .o（独立编译的翻译单元）
    for obj in &user_objs {
        cmd.arg(obj);
    }

    // 添加所有 axrt 运行时 .o（预编译缓存，直接链接；freestanding 下仍需 axrt
    // 以提供 ax_console_utf8 等运行时原语，但不链接标准 C 库）
    for obj in &rt_objs {
        cmd.arg(obj);
    }

    cmd.current_dir(&workdir);

    // 添加所有标准库 .o（预编译缓存，直接链接）
    for obj in &lib_objs {
        cmd.arg(obj);
    }

    if !opts.freestanding {
        cmd.arg("-lm");
        // OpenSSL 可用时链接 -lssl / -lcrypto（aes/hmac 真实 EVP 实现 + TLS 客户端所需）。
        // 链接顺序：依赖者在前，被依赖者在后，libssl 依赖 libcrypto，故 -lssl 置于 -lcrypto 之前。
        if has_openssl {
            // 添加 OpenSSL 库搜索路径（Windows 兼容格式，链接器自行忽略不存在的目录）
            cmd.arg("-LD:/Portable/mingw64/opt/lib");
            cmd.arg("-lssl").arg("-lcrypto");
            // OpenSSL 在 Windows 上还需要 -lcrypt32 -lbcrypt -lmsvcrt -lmsvcrt-os（BCryptGenRandom / CertFindCertificateInStore / vsnprintf 等 Windows API）。
            // 注意：__imp__vsnprintf 由 libmsvcrt-os.a 提供，而非 libmsvcrt.a，必须两者都带。
            if cfg!(windows) {
                cmd.arg("-lcrypt32").arg("-lbcrypt").arg("-lmsvcrt").arg("-lmsvcrt-os");
            }
        }
        // zlib 可用时链接 -lz（gzip/zlib/flate 真实压缩实现所需）
        if has_zlib {
            cmd.arg("-lz");
        }
        // SQLite3 可用时链接 -lsqlite3（SQLite 嵌入式数据库驱动所需）
        if has_sqlite3 {
            // 添加 SQLite3 库搜索路径（Windows 兼容格式，链接器自行忽略不存在的目录）
            cmd.arg("-LD:/Portable/mingw64/opt/lib");
            cmd.arg("-L/usr/lib");
            cmd.arg("-L/usr/local/lib");
            cmd.arg("-L/opt/lib");
            cmd.arg("-L/mingw64/lib");
            cmd.arg("-lsqlite3");
        }
        // 线程/网络库按目标 OS 选择：Linux 交叉用 pthread，Windows host 用 winsock2，
        // Wasm32 无 pthread / winsock（依赖 wasi-libc 或 freestanding wasm）
        if tinfo.os == crate::driver::target::TargetOs::Linux {
            cmd.arg("-lpthread");
        } else if tinfo.os == crate::driver::target::TargetOs::Wasm {
            // Wasm32：无 pthread、无 winsock、无 -lm 必需（wasm32-unknown-unknown 为 freestanding-like）
        } else if cfg!(windows) {
            cmd.arg("-lws2_32"); /* Winsock2：运行时 net.HTTP 实现所需 */
        }
    }

    // 裸机：libgcc 提供 __aeabi_ldivmod/__aeabi_uldivmod 等 ARM ABI 助手
    // （-nostdlib 不自动链接任何库，除法助手必须显式带上；置于对象之后保证符号解析顺序）
    if opts.freestanding {
        cmd.arg("-lgcc");
    }

    if is_shared {
        cmd.arg("-shared");
        if cfg!(windows) {
            if let Some(ref def_path) = export_list_path {
                cmd.arg(def_path);
            }
        } else {
            if let Some(ref map_path) = export_list_path {
                cmd.arg(format!("-Wl,--version-script={}", map_path.display()));
            }
        }
    }

    // A2 链接控制：用户链接库与自定义参数（axc.toml [link] + CLI），
    // 置于所有对象与内建库之后——gcc 按出现顺序解析符号，依赖内建库的用户库必须在 -lm/-lgcc 之后
    for l in link_cfg.libs.iter().chain(opts.link_libs.iter()) {
        cmd.arg(format!("-l{}", l));
    }
    // link_deps 声明的库（来自标准库模块头部），置于用户 -l 之后，确保内建库优先
    for l in &link_deps_libs {
        cmd.arg(l.as_str());
    }
    for a in link_cfg.args.iter().chain(opts.link_args.iter()) {
        cmd.arg(a);
    }

    // 在调用 gcc 之前，先检查编译器是否可用，避免用户等待漫长过程后才报错
    if !check_compiler_available(&opts.cc) {
        eprintln!("{}", compiler_missing_error(&opts.cc));
        return None;
    }

    let out = cmd.output();
    let out = match out {
        Ok(o) => o,
        Err(e) => {
            eprintln!("{}", compiler_missing_error(&opts.cc));
            eprintln!("底层错误：{}", e);
            return None;
        }
    };
    if !out.status.success() {
        eprintln!("axc: C 编译失败");
        eprint!("{}", String::from_utf8_lossy(&out.stderr));
        return None;
    }
    let err_txt = String::from_utf8_lossy(&out.stderr).to_string();
    if !err_txt.trim().is_empty() {
        eprint!("{}", err_txt);
    }
    if opts.keep {
        eprintln!("axc: 构建目录 {}", workdir.display());
    } else {
        let _ = fs::remove_dir_all(&workdir);
    }
    Some(())
}

/// 将单个用户 C 源文件编译为 {stem}.o，带 hash 缓存。
/// 缓存目录：`<project_dir>/obj/`，不再写入编译器安装目录。
/// `--debug-info` 时加 `-g`；调试标志混入 hash，避免无 -g 的旧缓存被误复用。
fn compile_user_file_to_obj(
    cpath: &std::path::Path,
    stem: &str,
    workdir: &std::path::Path,
    project_dir: &std::path::Path,
    opts: &crate::cli::Opts,
    kind: &str,
) -> Option<PathBuf> {
    // 调试标志混入 hash：开/关 --debug-info 得到不同 hash 值，强制重编
    let debug_mix: u64 = if opts.debug_info { 0xDEB061F0 } else { 0 };
    // 交叉目标混入 hash：防止不同目标的 .o 缓存互串（缓存目录已按 triple 分离，双保险）
    let tinfo = crate::driver::target::resolve(opts.target.as_deref());
    let target_mix: u64 = match tinfo.triple {
        Some(ref tr) => {
            let mut h = DefaultHasher::new();
            tr.hash(&mut h);
            h.finish()
        }
        None => 0,
    };
    let mut opt_hasher = DefaultHasher::new();
    opts.opt_level.hash(&mut opt_hasher);
    let opt_level_hash: u64 = opt_hasher.finish();
    // AX_RUNTIME_BORROW 始终启用：borrow tracking 在生产构建也为真实实现，非空内联。
    // 混入 hash 避免复用之前以空内联编译的旧 .o。
    let borrow_hash: u64 = 0xC0FF_B000;
    let src_hash = file_content_hash(cpath).map(|h| h ^ debug_mix ^ target_mix ^ opt_level_hash ^ borrow_hash);
    let cache_dir = user_obj_dir(project_dir, tinfo.cache_subdir().as_deref());
    let obj_path = cache_dir.join(format!("{}.o", stem));
    let hash_path = cache_dir.join(format!("{}.hash", stem));
    let need_compile = match (
        obj_path.exists(),
        hash_path.exists(),
        src_hash,
    ) {
        (true, true, Some(current_hash)) => {
            match read_cached_hash(&hash_path) {
                Some(cached_hash) => cached_hash != current_hash,
                None => true,
            }
        }
        _ => true,
    };
    if need_compile {
        if let Err(e) = fs::create_dir_all(&cache_dir) {
            eprintln!("axc: 无法创建用户 obj 缓存目录 {}：{}", cache_dir.display(), e);
            return None;
        }
        let mut cc_cmd = std::process::Command::new(&opts.cc);
        cc_cmd.arg("-std=c11")
            .arg(format!("-O{}", opts.opt_level))
            .arg("-ffunction-sections")
            .arg("-fdata-sections")
            .arg("-Wall")
            .arg("-Wno-unused-function")
            .arg("-Wno-return-type")
            .arg("-Wno-unused-label")
            .arg("-I")
            .arg(workdir);
        // LTO（链接时优化）：用户 .o 带 -flto -ffat-lto-objects，供链接阶段跨文件内联
        // 仅在启用优化（-O1 及以上）时开启，-O0 保持纯净快速编译（axc run 默认 -O0）
        if opts.opt_level != "0" {
            cc_cmd.arg("-flto").arg("-ffat-lto-objects");
        }
        // freestanding 模式：不依赖标准 C 库，纯裸机环境
        if opts.freestanding {
            cc_cmd.arg("-ffreestanding").arg("-nostdlib");
        }
        // AX_RUNTIME_BORROW 始终启用：运行期 borrow tracking 在生产构建也为真实实现，
        // 非空内联，与编译期 borrow checker 互补，零配置即获得运行期内存安全保障。
        cc_cmd.arg("-DAX_RUNTIME_BORROW");
        // 调试：打印头文件包含路径，确认 axrt.h 是否被正确包含
        cc_cmd.arg("-H");
        // 裸机目标：AX_FREESTANDING 切换运行时裸机分支（axrt.h 头文件分支 / core OS 桩）
        if tinfo.is_baremetal() {
            cc_cmd.arg("-DAX_FREESTANDING");
        }
        // --debug-info：生成 DWARF 调试信息（P1-6）
        if opts.debug_info {
            cc_cmd.arg("-g");
        }
        // shared 库模式：生成位置无关代码（-fPIC），这是 .dll/.so 的前提
        if kind == "shared" {
            cc_cmd.arg("-fPIC");
        }
        // Wasm32 目标：clang 需 --target=wasm32-unknown-unknown 指定目标架构
        if tinfo.triple.as_deref() == Some("wasm32-unknown-unknown") {
            cc_cmd.arg("--target=wasm32-unknown-unknown");
        }
        cc_cmd.arg("-c")
            .arg(cpath)
            .arg("-o")
            .arg(&obj_path)
            .current_dir(workdir);
        let cc_out = cc_cmd.output();
        match cc_out {
            Ok(o) if o.status.success() => {
                if let Some(h) = src_hash {
                    write_cached_hash(&hash_path, h);
                }
            }
            Ok(o) => {
                eprintln!("axc: 用户文件 {} 编译失败", cpath.display());
                eprint!("{}", String::from_utf8_lossy(&o.stderr));
                return None;
            }
            Err(e) => {
                eprintln!("axc: 无法调用 C 编译器 {}：{}", opts.cc, e);
                return None;
            }
        }
    }
    if obj_path.exists() {
        Some(obj_path)
    } else {
        None
    }
}

/// 目录中是否存在至少一个 .o（空缓存目录视为缺失，触发自动补编）
fn dir_has_objects(d: &std::path::Path) -> bool {
    fs::read_dir(d)
        .map(|mut rd| rd.any(|e| e.ok().map_or(false, |e| e.path().extension().map_or(false, |x| x == "o"))))
        .unwrap_or(false)
}

fn now_nanos() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())        .unwrap_or(0)
}
