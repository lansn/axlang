//! axc 编译器版本自动化构建脚本。
//!
//! 铁律：仅限 0.0.x 范围（major=0, minor=0），patch 自动递增。
//! 直到用户正式决定升到 0.x 之前，major 和 minor 永远锁定为 0，
//! 绝不越界。
//!
//! 递增策略：仅在源码实际变更时才递增 patch 版本。
//! 通过 `.version-stamp` 文件记录上次构建时的源码哈希，
//! 只有当 `src/` 目录下的 `.rs` 文件内容发生变化时才触发递增。
//!
//! 用法：`cargo build --release` 在源码变更时自动将 patch 版本 +1，
//! 并同步写入 VERSION、Cargo.toml、semver/Cargo.toml，
//! 同时向 cargo 注入 `cargo:rustc-env=AXC_PKG_VERSION`，
//! 供 Rust 源码通过 `option_env!("AXC_PKG_VERSION")` 读取。

use std::collections::hash_map::DefaultHasher;
use std::env;
use std::fs;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};

fn main() {
    let manifest_dir =
        PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap_or_else(|_| ".".to_string()));
    let profile = env::var("PROFILE").unwrap_or_default();
    let is_release = profile == "release";

    let version_file = manifest_dir.join("VERSION");
    let cargo_toml = manifest_dir.join("Cargo.toml");
    let semver_cargo_toml = manifest_dir.join("semver").join("Cargo.toml");
    let stamp_file = manifest_dir.join(".version-stamp");
    let src_dir = manifest_dir.join("src");

    // 读取当前版本
    let current = fs::read_to_string(&version_file)
        .unwrap_or_else(|_| "0.0.0".to_string())
        .trim()
        .to_string();

    let parts: Vec<&str> = current.split('.').collect();
    if parts.len() != 3 {
        eprintln!(
            "axc build.rs: VERSION 格式无效 `{current}`，期望 MAJOR.MINOR.PATCH"
        );
        std::process::exit(1);
    }

    let major: u64 = parts[0]
        .parse()
        .expect("axc build.rs: VERSION major 必须是数字");
    let minor: u64 = parts[1]
        .parse()
        .expect("axc build.rs: VERSION minor 必须是数字");
    let mut patch: u64 = parts[2]
        .parse()
        .expect("axc build.rs: VERSION patch 必须是数字");

    // 铁律：锁定 0.0.x，禁止升到 0.x 或 1.x
    if major != 0 || minor != 0 {
        eprintln!(
            "axc build.rs: 版本锁定为 0.0.x，当前 major.minor = {}.{}，拒绝构建",
            major, minor
        );
        std::process::exit(1);
    }

    // 计算当前源码哈希，判断是否发生变更
    let current_hash = hash_src_directory(&src_dir);
    let old_hash = fs::read_to_string(&stamp_file).unwrap_or_default();

    let stamp_missing = !stamp_file.exists();
    let source_changed = current_hash != old_hash;

    // 决定新版本
    let new_version = if is_release && source_changed && !stamp_missing {
        // 源码确实变更（非首次初始化），递增 patch
        patch += 1;
        format!("{}.{}.{}", major, minor, patch)
    } else {
        // 首次运行（stamp 不存在）或源码未变更，或 debug 构建：保持当前版本
        current.clone()
    };

    // 写回 VERSION（始终写，确保文件存在且格式正确）
    if let Err(e) = fs::write(&version_file, format!("{}\n", new_version)) {
        eprintln!("axc build.rs: 写入 VERSION 失败：{}", e);
        std::process::exit(1);
    }

    // 同步更新 Cargo.toml（主包 + semver 子包）
    update_cargo_toml_version(&cargo_toml, &new_version);
    update_cargo_toml_version(&semver_cargo_toml, &new_version);

    // 如果源码变更，更新 stamp 文件；首次运行也创建 stamp
    if source_changed || stamp_missing {
        if let Err(e) = fs::write(&stamp_file, &current_hash) {
            eprintln!("axc build.rs: 写入 stamp 文件失败：{}", e);
            std::process::exit(1);
        }
    }

    // 向 cargo 注入环境变量，供 Rust 代码通过 option_env!("AXC_PKG_VERSION") 读取
    println!("cargo:rustc-env=AXC_PKG_VERSION={}", new_version);
    // 告诉 cargo：src/ 目录变化时重新运行 build.rs
    println!("cargo:rerun-if-changed=src/");

    if is_release {
        if source_changed && !stamp_missing {
            println!(
                "axc build.rs: 版本自动递增 {current} -> {new_version}（源码已变更，release 构建）"
            );
        } else if stamp_missing {
            println!(
                "axc build.rs: 首次初始化，版本保持 {new_version}，已记录源码快照（release 构建）"
            );
        } else {
            println!(
                "axc build.rs: 版本保持 {new_version}（源码未变更，release 构建，跳过递增）"
            );
        }
    } else {
        println!("axc build.rs: 版本保持 {current}（debug 构建，不自动递增）");
    }
}

/// 递归扫描 src/ 目录下的所有 .rs 文件，按路径排序后计算内容哈希。
fn hash_src_directory(src_dir: &Path) -> String {
    let mut hasher = DefaultHasher::new();

    if let Ok(entries) = fs::read_dir(src_dir) {
        let mut files: Vec<_> = entries
            .filter_map(|e| e.ok())
            .filter(|e| e.path().extension().map_or(false, |ext| ext == "rs"))
            .collect();
        files.sort_by_key(|e| e.path());

        for entry in files {
            let path = entry.path();
            if let Ok(content) = fs::read_to_string(&path) {
                path.hash(&mut hasher);
                content.hash(&mut hasher);
            }
        }
    }

    format!("{:x}", hasher.finish())
}

/// 将 Cargo.toml 中的 `version = "..."` 行替换为新版本。
fn update_cargo_toml_version(path: &Path, new_version: &str) {
    let content = fs::read_to_string(path).unwrap_or_else(|e| {
        eprintln!("axc build.rs: 读取 {} 失败：{}", path.display(), e);
        std::process::exit(1);
    });

    let new_content: String = content
        .lines()
        .map(|line| {
            if line.trim_start().starts_with("version = ") {
                format!("version = \"{}\"", new_version)
            } else {
                line.to_string()
            }
        })
        .collect::<Vec<_>>()
        .join("\n");

    if let Err(e) = fs::write(path, new_content) {
        eprintln!("axc build.rs: 写入 {} 失败：{}", path.display(), e);
        std::process::exit(1);
    }
}
