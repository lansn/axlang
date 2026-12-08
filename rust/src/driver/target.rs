//! driver/target.rs —— 交叉编译目标三元组模型与交叉工具链发现（GAP-ANALYSIS A1）
//!
//! 职责：
//! 1. 把 `--target=<spec>` 解析为 `TargetInfo`（规范三元组、OS 类别、gcc 前缀）
//! 2. 按目标发现交叉工具链（`<prefix>gcc`），支持 `--gcc-prefix=` 与 `AXC_CROSS_GCC`
//! 3. 区分 host 构建与交叉构建——host 路径保持旧行为（AX_CC/axc.json 配置文件），
//!    交叉路径不写 cc 配置（避免污染 host 工具链记录）

use std::path::{Path, PathBuf};

/// 目标 OS 类别：决定链接库选择（pthread/winsock）与运行时编译模式
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum TargetOs {
    /// 裸机（no os）：-ffreestanding -nostdlib + AX_FREESTANDING 运行时子集
    Baremetal,
    /// Linux 类 hosted 交叉：-lpthread -lm，无 winsock
    Linux,
    /// 宿主机构建（当前机器）：走既有 default_cc / 缓存路径
    Host,
    /// Wasm32（浏览器 / WASI）：无 pthread / winsock，clang --target=wasm32-unknown-unknown 或 wasi-sdk
    Wasm,
}

#[derive(Clone, Debug)]
pub struct TargetInfo {
    /// 用户 `--target=` 原文（None 表示未指定 → host）
    pub spec: Option<String>,
    /// 规范三元组，如 "arm-none-eabi"（host 时为 None）
    pub triple: Option<String>,
    /// 交叉 gcc 前缀，如 "arm-none-eabi-"（host 时 None）
    pub gcc_prefix: Option<String>,
    /// 常见发行包的前缀别名（按序尝试，排在规范前缀之后）：
    /// 如 xPack RISC-V 用 riscv-none-elf- 而非 riscv64-unknown-elf-
    pub gcc_prefix_aliases: Vec<String>,
    /// OS 类别
    pub os: TargetOs,
    /// freestanding 链接脚本 MEMORY 布局 arch 键（脚本生成用）
    pub script_arch: &'static str,
}

impl TargetInfo {
    /// 是否宿主机构建
    pub fn is_host(&self) -> bool {
        self.triple.is_none()
    }

    /// 是否裸机目标（AX_FREESTANDING 运行时子集）
    pub fn is_baremetal(&self) -> bool {
        self.os == TargetOs::Baremetal
    }

    /// obj 缓存子目录名：host 沿用旧平台目录（win/linux/macos）；
    /// 交叉目标为 `<platform>/<triple>`（如 dist/obj/win/arm-none-eabi/rtc）。
    pub fn cache_subdir(&self) -> Option<String> {
        self.triple.clone()
    }
}

/// 解析 `--target=<spec>` 为 TargetInfo。
/// 已识别短名 → 规范三元组；含 '-' 的任意串按完整三元组透传。
pub fn resolve(spec: Option<&str>) -> TargetInfo {
    let spec = match spec {
        None => return host(),
        Some(s) => s.trim(),
    };
    // host 别名：显式指回宿主机（cfg 用 target="x86_64" 的既有用法保持不变）
    match spec {
        "x86_64" | "native" | "host" | "win" | "windows" | "linux-host" | "macos" => {
            // host 别名仍传回 spec（cfg(target="x86_64") 判定依赖原文），但构建走 host
            return TargetInfo {
                spec: Some(spec.to_string()),
                triple: None,
                gcc_prefix: None,
                gcc_prefix_aliases: Vec::new(),
                os: TargetOs::Host,
                script_arch: "x86_64",
            };
        }
        _ => {}
    }
    let (triple, os) = match spec {
        "arm" | "armv7" | "armv7m" => ("arm-none-eabi", TargetOs::Baremetal),
        "riscv" | "riscv64" => ("riscv64-unknown-elf", TargetOs::Baremetal),
        "riscv32" => ("riscv32-unknown-elf", TargetOs::Baremetal),
        "aarch64" => ("aarch64-none-elf", TargetOs::Baremetal),
        "aarch64-linux" => ("aarch64-linux-gnu", TargetOs::Linux),
        "arm-linux" => ("arm-linux-gnueabihf", TargetOs::Linux),
        // 龙芯 LoongArch：裸机（newlib，待工具链）与 hosted Linux（loongson
        // build-tools 官方提供 Windows64-hosted 交叉工具链）两档
        "loongarch64" | "loongarch" => ("loongarch64-unknown-elf", TargetOs::Baremetal),
        "loongarch64-linux" => ("loongarch64-unknown-linux-gnu", TargetOs::Linux),
        "wasm32" | "wasm32-unknown-unknown" => ("wasm32-unknown-unknown", TargetOs::Wasm),
        other => {
            // 完整三元组透传：按后缀/关键词猜 OS 类别
            if other.ends_with("-eabi") || other.ends_with("-elf") {
                (other, TargetOs::Baremetal)
            } else if other.contains("linux") {
                (other, TargetOs::Linux)
            } else if other.contains("wasm") {
                (other, TargetOs::Wasm)
            } else {
                (other, TargetOs::Baremetal)
            }
        }
    };
    // 前缀别名：同一目标在不同发行包中的常见命名（xPack 与 GNU 官方命名不一致）
    let aliases: Vec<String> = if triple.starts_with("riscv") {
        vec![
            "riscv-none-elf-".to_string(),   // xPack GNU RISC-V Embedded GCC
            "riscv-none-embed-".to_string(), // xPack 旧版命名
            "riscv64-elf-".to_string(),
            "riscv32-elf-".to_string(),
        ]
    } else if triple.starts_with("aarch64") {
        vec!["aarch64-elf-".to_string(), "aarch64-none-linux-gnu-".to_string()]
    } else if triple.starts_with("wasm32") {
        vec![
            "wasm32-wasi-".to_string(),      // wasi-sdk
            "wasm32-unknown-emscripten-".to_string(), // emscripten
        ]
    } else {
        Vec::new()
    };
    let script_arch = if triple.starts_with("riscv") {
        "riscv"
    } else if triple.starts_with("aarch64") {
        "arm" // ARM 类内存布局（FLASH/RAM 起始可由用户链接脚本覆盖）
    } else if triple.starts_with("x86_64") {
        "x86_64"
    } else if triple.starts_with("wasm32") {
        "wasm32"
    } else {
        "arm"
    };
    TargetInfo {
        spec: Some(spec.to_string()),
        triple: Some(triple.to_string()),
        gcc_prefix: Some(format!("{}-", triple)),
        gcc_prefix_aliases: aliases,
        os,
        script_arch,
    }
}

fn host() -> TargetInfo {
    TargetInfo {
        spec: None,
        triple: None,
        gcc_prefix: None,
        gcc_prefix_aliases: Vec::new(),
        os: TargetOs::Host,
        script_arch: "x86_64",
    }
}

/// 在目录中查找 `<prefix>gcc(.exe)`
fn find_prefix_gcc_in_dir(dir: &Path, prefix: &str) -> Option<PathBuf> {
    for name in [format!("{}gcc.exe", prefix), format!("{}gcc", prefix)] {
        let p = dir.join(&name);
        if p.is_file() {
            return Some(p);
        }
    }
    None
}

/// 交叉工具链发现：返回交叉编译器的完整路径。
/// 查找顺序：
/// 1. AXC_CROSS_GCC 环境变量（直接指向编译器可执行文件）
/// 2. --gcc-prefix 对应的 `<prefix>gcc` / `<prefix>clang`：系统 PATH → axc 同目录 → gcc-<triple>/bin 子目录
/// 3. wasm32 目标：额外回退到 `clang` / `clang.exe`（wasm32 通常用 clang --target=wasm32-unknown-unknown）
/// 4. 规范三元组前缀兜底（用户给的 spec 若为自定义三元组名）
pub fn find_cross_gcc(t: &TargetInfo, gcc_prefix_override: Option<&str>) -> Option<PathBuf> {
    if t.is_host() {
        return None;
    }
    // 1. 环境变量直指
    if let Ok(v) = std::env::var("AXC_CROSS_GCC") {
        if !v.is_empty() && Path::new(&v).is_file() {
            return Some(PathBuf::from(v));
        }
    }
    let canonical = gcc_prefix_override
        .map(|s| s.to_string())
        .or_else(|| t.gcc_prefix.clone())
        .unwrap_or_default();
    // 规范前缀优先，发行包别名兜底（--gcc-prefix= 覆盖时不启用别名）
    let mut prefixes = vec![canonical];
    if gcc_prefix_override.is_none() {
        prefixes.extend(t.gcc_prefix_aliases.iter().cloned());
    }
    // 2. PATH（Windows 分隔符为 ';'，Unix 为 ':'——不能用 MAIN_SEPARATOR，
    //    那是路径组件分隔符 '\\'，会把整条 PATH 当成一个条目）
    if let Ok(path_var) = std::env::var("PATH") {
        let sep = if cfg!(windows) { ';' } else { ':' };
        for entry in path_var.split(sep) {
            let entry = entry.trim().trim_matches('"');
            if entry.is_empty() {
                continue;
            }
            for prefix in &prefixes {
                if let Some(p) = find_prefix_gcc_in_dir(Path::new(entry), prefix) {
                    return Some(p);
                }
            }
            // wasm32 回退：clang 支持 --target=wasm32-unknown-unknown
            if t.os == TargetOs::Wasm {
                for name in ["clang.exe", "clang"] {
                    let p = Path::new(entry).join(name);
                    if p.is_file() {
                        return Some(p);
                    }
                }
            }
        }
    }
    // 3. axc 可执行文件同目录及常见子目录
    if let Some(dir) = crate::cli::axc_exe_dir() {
        let mut cands: Vec<PathBuf> = vec![dir.clone()];
        if let Some(triple) = &t.triple {
            cands.push(dir.join(format!("gcc-{}", triple)).join("bin"));
            cands.push(dir.join(triple).join("bin"));
            cands.push(dir.join("gcc").join(triple).join("bin"));
        }
        for d in cands {
            for prefix in &prefixes {
                if let Some(p) = find_prefix_gcc_in_dir(&d, prefix) {
                    return Some(p);
                }
            }
            // wasm32 回退：clang
            if t.os == TargetOs::Wasm {
                for name in ["clang.exe", "clang"] {
                    let p = d.join(name);
                    if p.is_file() {
                        return Some(p);
                    }
                }
            }
        }
        // 4. 前缀兜底：目录本身像一个工具链 bin（如 arm-none-eabi/bin），找裸 gcc
        for name in ["gcc.exe", "gcc"] {
            let p = dir.join(name);
            if p.is_file() {
                return Some(p);
            }
        }
    }
    None
}

/// 从 gcc 路径推导其所在发行包的 binutils 前缀。
/// `riscv-none-elf-gcc.exe` → `riscv-none-elf-`；`gcc.exe` / `clang.exe` → None。
pub fn derived_prefix_from_cc(cc: &Path) -> Option<String> {
    cc.file_stem()
        .and_then(|s| s.to_str())
        .and_then(|stem| stem.strip_suffix("-gcc"))
        .map(|p| format!("{}-", p))
}

/// 查找与 `cc` 配套的归档工具 ar（doctor 与构建期 `--kind=static` 共用同一规则）。
/// 查找顺序：
/// 1. gcc 同目录：`<实际前缀>ar(.exe)`、`<实际前缀>gcc-ar(.exe)`（实际前缀从 gcc 文件名
///    推导，兼容发行包别名，如 xPack 的 riscv-none-elf-ar.exe）
/// 2. gcc 同目录：规范前缀（`--gcc-prefix=` 或目标三元组前缀）同名探测
/// 3. gcc 同目录：裸名（ar / llvm-ar / gcc-ar，host 工具链布局）
/// 4. 系统 PATH 兜底（分隔符 Windows ';' / Unix ':'，条目 trim 去引号，与 find_cross_gcc 一致）
pub fn find_ar_near_cc(cc: &Path, canonical_prefix: &str) -> Option<PathBuf> {
    // 前缀候选：实际前缀优先，规范前缀去重后兜底
    let mut prefixes: Vec<String> = Vec::new();
    if let Some(d) = derived_prefix_from_cc(cc) {
        prefixes.push(d);
    }
    if !canonical_prefix.is_empty() && !prefixes.iter().any(|p| p == canonical_prefix) {
        prefixes.push(canonical_prefix.to_string());
    }
    if let Some(dir) = cc.parent() {
        for pfx in &prefixes {
            for name in [
                format!("{}ar.exe", pfx),
                format!("{}ar", pfx),
                format!("{}gcc-ar.exe", pfx),
                format!("{}gcc-ar", pfx),
            ] {
                let p = dir.join(&name);
                if p.is_file() {
                    return Some(p);
                }
            }
        }
        // 裸名兜底：host 工具链（gcc-ar / llvm-ar 均为多目标通用）
        for name in ["ar.exe", "ar", "llvm-ar.exe", "llvm-ar", "gcc-ar.exe", "gcc-ar"] {
            let p = dir.join(name);
            if p.is_file() {
                return Some(p);
            }
        }
    }
    // PATH 兜底：只找裸 ar（避免从无关目录误抓 llvm-ar）
    if let Ok(path_var) = std::env::var("PATH") {
        let sep = if cfg!(windows) { ';' } else { ':' };
        for entry in path_var.split(sep) {
            let entry = entry.trim().trim_matches('"');
            if entry.is_empty() {
                continue;
            }
            let d = Path::new(entry);
            for name in ["ar.exe", "ar"] {
                let p = d.join(name);
                if p.is_file() {
                    return Some(p);
                }
            }
        }
    }
    None
}

/// 交叉工具链缺失时的错误信息（列出查找路径与解决办法）
pub fn cross_gcc_missing_error(t: &TargetInfo, gcc_prefix_override: Option<&str>) -> String {
    let prefix = gcc_prefix_override
        .map(|s| s.to_string())
        .or_else(|| t.gcc_prefix.clone())
        .unwrap_or_default();
    let triple = t.triple.clone().unwrap_or_default();
    format!(
        r#"
axc: 找不到目标 {triple} 的交叉编译器（查找 `<prefix>gcc`）

查找位置：
  1. AXC_CROSS_GCC 环境变量（直接指向 gcc 可执行文件）
  2. 系统 PATH 中的 <prefix>gcc（含发行包别名，如 riscv-none-elf-gcc）
  3. axc 可执行文件同目录及其 gcc-<triple>/bin、<triple>/bin 子目录

解决办法（任选其一）：
  1. 安装对应交叉工具链并加入 PATH：
     - ARM 裸机：Arm GNU Toolchain（arm-none-eabi）
       https://developer.arm.com/downloads/-/gnu-rm
     - RISC-V 裸机：xPack GNU RISC-V Embedded GCC
     - Linux 交叉：sudo apt install gcc-aarch64-linux-gnu（在 WSL/Linux 上）
     - Wasm32：clang（需支持 --target=wasm32-unknown-unknown）或 wasi-sdk
       https://github.com/WebAssembly/wasi-sdk
  2. 解压工具链到 axc.exe 同目录（axc 会自动发现 gcc-<triple>/bin、clang）：
     <axc目录>/gcc-{triple}/bin/<prefix>gcc.exe
     <axc目录>/clang-{triple}/bin/clang.exe
  3. 手动指定：
     axc build <file.ax> --target={triple} --gcc-prefix=<prefix>
     axc build <file.ax> --target={triple} --cc=<工具链bin目录>/<prefix>gcc.exe
     axc build <file.ax> --target=wasm32 --cc=clang（clang 需支持 wasm32 target）
     或设置环境变量 AXC_CROSS_GCC=<...>/<prefix>gcc.exe
     或设置环境变量 AXC_CROSS_GCC=<...>/clang.exe（wasm32 目标）
  4. 运行 axc targets 查看各目标的工具链可用状态"#,
    )
}

/// `axc targets` 子命令输出：列出已知目标与工具链可用状态
pub fn print_targets(gcc_prefix_override: Option<&str>) -> i32 {
    let known: [(&str, &str, TargetOs); 11] = [
        ("（未指定）", "host（默认）", TargetOs::Host),
        ("arm", "arm-none-eabi（裸机）", TargetOs::Baremetal),
        ("riscv", "riscv64-unknown-elf（裸机）", TargetOs::Baremetal),
        ("riscv32", "riscv32-unknown-elf（裸机）", TargetOs::Baremetal),
        ("aarch64", "aarch64-none-elf（裸机）", TargetOs::Baremetal),
        ("aarch64-linux", "aarch64-linux-gnu（hosted）", TargetOs::Linux),
        ("arm-linux", "arm-linux-gnueabihf（hosted）", TargetOs::Linux),
        ("loongarch64", "loongarch64-unknown-elf（裸机）", TargetOs::Baremetal),
        ("loongarch64-linux", "loongarch64-unknown-linux-gnu（hosted）", TargetOs::Linux),
        ("wasm32", "wasm32-unknown-unknown（WASI/浏览器）", TargetOs::Wasm),
        ("x86_64", "host 别名（cfg 兼容）", TargetOs::Host),
    ];
    println!("axc 已知目标与交叉工具链状态：");
    for (spec, desc, os) in known {
        if os == TargetOs::Host {
            let cc = crate::cli::default_cc();
            let ok = crate::driver::compile::check_compiler_available(&cc);
            println!(
                "  {:<14} {:<32} gcc: {} ({})",
                spec,
                desc,
                cc,
                if ok { "可用" } else { "不可用" }
            );
        } else {
            let t = resolve(Some(spec));
            let found = find_cross_gcc(&t, gcc_prefix_override);
            match found {
                Some(p) => println!(
                    "  {:<14} {:<32} gcc: {} （可用）",
                    spec,
                    desc,
                    p.display()
                ),
                None => println!("  {:<14} {:<32} gcc: （未找到）", spec, desc),
            }
        }
    }
    println!();
    println!("用法：axc build <file.ax> --target=<spec> --freestanding（裸机目标）");
    println!("     裸机目标运行时为子集（无 OS 原语：线程/文件系统/网络/时间等不可用）");
    println!("     先运行 axc compile-core --target=<spec> 预编译目标运行时缓存");
    0
}
