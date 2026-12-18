//! docgen —— 从 `/** */` 文档注释 + AST 生成 Markdown API 文档（C3 工具链三件套之一）。
//!
//! 设计原则：**零侵入**——不改 lexer/parser/AST。文档注释由本模块直接扫描源码
//! 文本提取（`/**` 开头的块注释），再按行号与 AST 项（public 函数/类型）就近关联
//! （允许中间隔属性行 `@xxx` 与空行）。签名由 AST 重建（复用 `ex_ty` 类型渲染）。
//!
//! 用法：`axc doc <file1.ax> [file2.ax ...] [-o out.md]`。无 `-o` 时输出到 stdout。

use crate::frontend::ast::{ex_ty, Item, Member, Module};
use crate::frontend::parser::parse_module;
use std::fs;
use std::path::Path;

/// 一条文档注释：结束行（1-based）与正文（已剥离 `*` 前缀与首尾空白）。
struct DocComment {
    end_line: u32,
    text: String,
}

/// 扫描源码，提取所有 `/** ... */` 文档注释（支持多行，`*` 前缀对齐剥离）。
fn scan_doc_comments(src: &str) -> Vec<DocComment> {
    let mut out = Vec::new();
    let lines: Vec<&str> = src.lines().collect();
    let mut i = 0usize;
    while i < lines.len() {
        let trimmed = lines[i].trim_start();
        if trimmed.starts_with("/**") && !trimmed.starts_with("/***/") {
            // 单行形态：/** ... */
            if let Some(end) = trimmed.find("*/") {
                let body = trimmed[3..end].trim();
                out.push(DocComment { end_line: (i + 1) as u32, text: body.to_string() });
                i += 1;
                continue;
            }
            // 多行形态：首行取 `/**` 之后的部分，后续行剥 `*` 前缀，直到 `*/`
            let mut buf: Vec<String> = Vec::new();
            let first = trimmed[3..].trim();
            if !first.is_empty() {
                buf.push(first.to_string());
            }
            let mut closed = false;
            let mut j = i + 1;
            while j < lines.len() {
                let l = lines[j].trim();
                if let Some(end) = l.find("*/") {
                    let body = l[..end].trim();
                    let body = body.strip_prefix('*').unwrap_or(body).trim();
                    if !body.is_empty() {
                        buf.push(body.to_string());
                    }
                    closed = true;
                    break;
                }
                let body = l.strip_prefix('*').unwrap_or(l).trim();
                if !body.is_empty() {
                    buf.push(body.to_string());
                }
                j += 1;
            }
            if closed {
                out.push(DocComment { end_line: (j + 1) as u32, text: buf.join("\n") });
                i = j + 1;
                continue;
            }
        }
        i += 1;
    }
    out
}

/// 判断 end_line+1 ..= item_line-1 之间是否只隔空行 / 属性行（`@xxx`）。
fn doc_adjacent(end_line: u32, item_line: u32, lines: &[&str]) -> bool {
    if end_line + 2 < item_line {
        // 至少允许隔 1 行（属性或空行）；窗口再大逐行检查
    }
    let lo = end_line as usize; // 0-based：end_line 行（1-based）之后
    let hi = item_line as usize - 1; // 0-based：item 首行之前
    if lo >= hi {
        return true; // 相邻
    }
    if hi - lo > 8 {
        return false; // 窗口过大，不关联
    }
    lines[lo..hi].iter().all(|l| {
        let t = l.trim();
        t.is_empty() || t.starts_with('@') || t.starts_with('*')
    })
}

/// 取某行号之前的最近关联文档注释（找到后从池中移除，防重复消费）。
fn take_doc(pool: &mut Vec<DocComment>, item_line: u32, lines: &[&str]) -> Option<String> {
    let mut best: Option<usize> = None;
    for (idx, dc) in pool.iter().enumerate() {
        if dc.end_line < item_line && doc_adjacent(dc.end_line, item_line, lines) {
            best = match best {
                None => Some(idx),
                Some(b) if pool[idx].end_line > pool[b].end_line => Some(idx),
                _ => best,
            };
        }
    }
    best.map(|idx| pool.remove(idx).text)
}

/// 渲染泛型参数：`<T, const N>`。
fn generics_sig(ps: &[crate::frontend::ast::TypeParam]) -> String {
    if ps.is_empty() {
        return String::new();
    }
    let inner: Vec<String> = ps
        .iter()
        .map(|p| {
            if p.is_const {
                format!("const {}", p.name)
            } else {
                p.name.clone()
            }
        })
        .collect();
    format!("<{}>", inner.join(", "))
}

/// 渲染形参列表：`ref int a, string b`。
fn params_sig(ps: &[crate::frontend::ast::N<crate::frontend::ast::Param>]) -> String {
    ps.iter()
        .map(|p| {
            let mut s = String::new();
            if let Some(b) = &p.k.borrow {
                s += b;
                s.push(' ');
            }
            s += &ex_ty(&p.k.ty);
            s.push(' ');
            s += &p.k.name;
            if p.k.varargs {
                s += "...";
            }
            s
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// 生成单个模块文件的 Markdown 文档。
pub fn generate(mod_: &Module, src: &str, path: &str) -> String {
    let lines: Vec<&str> = src.lines().collect();
    let mut docs = scan_doc_comments(src);
    let stem = Path::new(path)
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| path.to_string());

    let mut out = String::new();
    out.push_str(&format!("# 模块 {}\n\n", stem));

    // ---------- 函数 ----------
    let mut fns = String::new();
    let mut types = String::new();
    for it in &mod_.items {
        match &it.k {
            Item::FuncDecl { vis, ret, name, generics, params, implicit, .. } => {
                if *implicit {
                    continue;
                }
                if vis.as_deref() == Some("private") {
                    continue;
                }
                let doc = take_doc(&mut docs, it.tok.line, &lines);
                fns.push_str(&format!(
                    "### {}{}\n\n```ax\npublic {} {}{}({})\n```\n\n",
                    name,
                    generics_sig(generics),
                    ex_ty(ret),
                    name,
                    generics_sig(generics),
                    params_sig(params)
                ));
                if let Some(d) = doc {
                    fns.push_str(&d);
                    fns.push_str("\n\n");
                }
            }
            Item::ClassDecl { vis, name, generics, members, .. }
            | Item::StructDecl { vis, name, generics, members, .. } => {
                if vis.as_deref() == Some("private") {
                    continue;
                }
                let doc = take_doc(&mut docs, it.tok.line, &lines);
                types.push_str(&format!("### {} {}\n\n", if matches!(&it.k, Item::ClassDecl { .. }) { "class" } else { "struct" }, name));
                if !generics.is_empty() {
                    types.push_str(&format!("泛型：{}\n\n", generics_sig(generics)));
                }
                if let Some(d) = &doc {
                    types.push_str(d);
                    types.push_str("\n\n");
                }
                for m in members {
                    match &m.k {
                        Member::Field { vis, ty, name, .. } => {
                            if vis.as_deref() == Some("private") {
                                continue;
                            }
                            types.push_str(&format!("- 字段 `{} {}`\n", ex_ty(ty), name));
                        }
                        Member::Method { vis, is_static, ret, name, targs, params, .. } => {
                            if vis.as_deref() == Some("private") {
                                continue;
                            }
                            let stat = if *is_static { "static " } else { "" };
                            let mdoc = take_doc(&mut docs, m.tok.line, &lines);
                            types.push_str(&format!(
                                "- 方法 `{}{}{}({}) {}`",
                                stat,
                                name,
                                generics_sig(targs),
                                params_sig(params),
                                ex_ty(ret)
                            ));
                            if let Some(d) = mdoc {
                                let indented = d.replace('\n', "　");
                                types.push_str(&format!("：{}", indented));
                            }
                            types.push('\n');
                        }
                        _ => {}
                    }
                }
                types.push('\n');
            }
            Item::InterfaceDecl { vis, name, methods, .. } => {
                if vis.as_deref() == Some("private") {
                    continue;
                }
                let doc = take_doc(&mut docs, it.tok.line, &lines);
                types.push_str(&format!("### interface {}\n\n", name));
                if let Some(d) = &doc {
                    types.push_str(d);
                    types.push_str("\n\n");
                }
                for ms in methods {
                    types.push_str(&format!(
                        "- 方法 `{}({}) {}`\n",
                        ms.k.name,
                        params_sig(&ms.k.params),
                        ex_ty(&ms.k.ret)
                    ));
                }
                types.push('\n');
            }
            Item::EnumDecl { vis, name, variants, .. } => {
                if vis.as_deref() == Some("private") {
                    continue;
                }
                let doc = take_doc(&mut docs, it.tok.line, &lines);
                types.push_str(&format!("### enum {}\n\n", name));
                if let Some(d) = &doc {
                    types.push_str(d);
                    types.push_str("\n\n");
                }
                for v in variants {
                    types.push_str(&format!("- `{}`\n", v));
                }
                types.push('\n');
            }
            Item::TypeAlias { vis, name, generics, target, .. } => {
                if vis.as_deref() == Some("private") {
                    continue;
                }
                let doc = take_doc(&mut docs, it.tok.line, &lines);
                types.push_str(&format!(
                    "### type {}{} = {}\n\n",
                    name,
                    generics_sig(generics),
                    ex_ty(target)
                ));
                if let Some(d) = doc {
                    types.push_str(&d);
                    types.push_str("\n\n");
                }
            }
            Item::ConstDecl { vis, ty, name, init, .. } => {
                if vis.as_deref() == Some("private") {
                    continue;
                }
                let doc = take_doc(&mut docs, it.tok.line, &lines);
                let ty_s = ty.as_ref().map_or(String::new(), |t| format!("{} ", ex_ty(t)));
                types.push_str(&format!("### const {}{}\n\n", ty_s, name));
                if let Some(d) = doc {
                    types.push_str(&d);
                    types.push_str("\n\n");
                }
            }
            _ => {}
        }
    }

    if !fns.is_empty() {
        out.push_str("## 函数\n\n");
        out.push_str(&fns);
    }
    if !types.is_empty() {
        out.push_str("## 类型\n\n");
        out.push_str(&types);
    }
    out
}

/// `axc doc` 子命令入口：逐文件解析并生成文档。
/// 无 `-o` 时输出到 stdout；多文件 + `-o` 时合并写出一个 Markdown。
pub fn run_doc(files: &[String], out_path: Option<&str>) -> i32 {
    let mut d = crate::diag::Diags::new();
    let mut all = String::new();
    let mut n_err = 0u32;
    for f in files {
        let raw = match fs::read(f) {
            Ok(b) => b,
            Err(e) => {
                eprintln!("axc doc: 读取 {} 失败：{}", f, e);
                return 1;
            }
        };
        let src = match String::from_utf8(raw) {
            Ok(s) => s,
            Err(_) => {
                eprintln!("axc doc: {} 不是合法 UTF-8", f);
                return 1;
            }
        };
        let toks = crate::frontend::lexer::lex(&src, f, &mut d);
        let m = parse_module(toks, f, &mut d, 1);
        if d.has_error() {
            eprintln!("axc doc: {} 存在语法错误，已跳过（先修编译错误）", f);
            n_err += 1;
            continue;
        }
        all.push_str(&generate(&m, &src, f));
    }
    match out_path {
        Some(p) => {
            if let Err(e) = fs::write(p, all) {
                eprintln!("axc doc: 写 {} 失败：{}", p, e);
                return 1;
            }
            println!("axc doc: {} -> {}", files.len(), p);
        }
        None => print!("{}", all),
    }
    if n_err > 0 {
        return 1;
    }
    0
}
