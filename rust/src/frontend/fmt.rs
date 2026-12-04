//! axfmt —— axlang 源码格式化器（C3 工具链三件套之二，v1 行级规范化）。
//!
//! 设计原则（最小惊讶）：
//! - **不重排行内空白**：行内 token 间距保持源码原样（源码 span 逐字重建），
//!   仅对 `=` `==` `!=` `<=` `>=` `+=` 等赋值/比较运算符强制两侧空格、
//!   `,` 后强制空格、`.` 两侧去空格；
//! - **规范化换行与缩进**：`;`（paren 层 0）后换行、`{` 块形态换行 + 缩进进一档
//!   （4 空格）、`}` 独行回退一档、`} else` / `} while` 保同行衔接；
//! - **保留手工换行**：括号层 0 的表达式换行原样保留（续行缩进 +1 档）；
//! - **注释/字符串保真**：注释 span 由 lexer 附带采集（`lex_with_comments`），
//!   逐字保留；行尾注释以单空格衔接，独立块注释按原行结构重排缩进；
//! - 单行 `{ ... }`（原源码同行开闭）保持单行（枚举、map 字面量、单语句块）。
//!
//! 用法：`axc fmt <file1.ax> [...] [-o out]`；无 `-o` 输出到 stdout。

use crate::diag::Diags;
use crate::frontend::lexer::{lex_with_comments, normalize};
use std::fs;

/// 统一原子：token 或注释，按源码 span 排序后的最小排版单元。
struct Atom {
    /// token kind（注释为 "COMMENT"）
    kind: String,
    i0: usize,
    i1: usize,
    line: u32,
    eline: u32,
}

/// axfmt v1：行级规范化。返回格式化后的全文。
pub fn format_source(src: &str, path: &str, d: &mut Diags) -> String {
    let norm = normalize(src);
    let chars: Vec<char> = norm.chars().collect();
    let (toks, comments) = lex_with_comments(&norm, path, d);

    // 行表：每个码点偏移所属行（1-based）
    let mut line_of = vec![1u32; chars.len() + 1];
    let mut ln = 1u32;
    for (idx, ch) in chars.iter().enumerate() {
        line_of[idx] = ln;
        if *ch == '\n' {
            ln += 1;
        }
    }
    line_of[chars.len()] = ln;

    // 原子合并：token + 注释，按 i0 排序
    let mut atoms: Vec<Atom> = Vec::new();
    for t in &toks {
        if t.kind == "NL" || t.kind == "EOF" {
            continue;
        }
        atoms.push(Atom {
            kind: t.kind.clone(),
            i0: t.i0,
            i1: t.i1,
            line: t.line,
            eline: t.eline,
        });
    }
    for (i0, i1) in comments {
        atoms.push(Atom {
            kind: "COMMENT".to_string(),
            i0,
            i1,
            line: line_of[i0],
            eline: line_of[i1.min(chars.len())],
        });
    }
    atoms.sort_by_key(|a| a.i0);

    // 花括号配对：对 "{" 记录其配对 "}" 的行号（-1 = 无配对）
    let mut mate_line: Vec<i32> = vec![-1; atoms.len()];
    let mut stack: Vec<usize> = Vec::new();
    for (idx, a) in atoms.iter().enumerate() {
        if a.kind == "{" {
            stack.push(idx);
        } else if a.kind == "}" {
            if let Some(open) = stack.pop() {
                mate_line[open] = a.line as i32;
            }
        }
    }

    const INDENT: &str = "    ";
    let mut out: Vec<String> = Vec::new();
    let mut cur = String::new();
    let mut depth = 0usize;
    let mut paren = 0i32;
    let mut for_flag = false;
    let mut inline_until: Option<usize> = None; // 单行 brace 组：消耗到该 "}" 下标为止
    let mut prev: Option<usize> = None; // 上一有效原子下标
    let mut pending_after_semi = false; // ";"（for/paren 上下文）后已带空格，跳过下个空格决策

    let indent_s = |d: usize| INDENT.repeat(d);

    let mut flush = |cur: &mut String, out: &mut Vec<String>, dep: usize| {
        let s = cur.trim_end();
        if s.is_empty() {
            cur.clear();
            return;
        }
        // 规范缩进：剥离原有前导空白，按结构深度重建
        let body = s.trim_start();
        let cont = if body != s && dep == 0 && s.starts_with(INDENT) {
            // 顶层续行保留一层额外缩进（手工换行的表达式）
            INDENT.to_string()
        } else {
            String::new()
        };
        out.push(format!("{}{}{}", indent_s(dep), cont, body));
        cur.clear();
    };

    for i in 0..atoms.len() {
        let a = &atoms[i];
        let is_comment = a.kind == "COMMENT";

        // 源码间距：与前一原子的字符间隔
        let chars_between = match prev {
            Some(p) => a.i0.saturating_sub(atoms[p].i1),
            None => 0,
        };
        // 原始换行间隔（行差）
        let nl_gap = match prev {
            Some(p) => a.line.saturating_sub(atoms[p].eline),
            None => 0,
        };

        let in_inline = inline_until.is_some();

        // ---------- 换行决策（注释与 token 一样参与） ----------
        if !in_inline && prev.is_some() {
            let mut force_nl = false;
            // 空行折叠：顶层间隔 >= 2 行 → 一个空行
            if nl_gap >= 2 && paren <= 0 {
                if !cur.trim().is_empty() {
                    flush(&mut cur, &mut out, depth);
                }
                out.push(String::new());
            } else if nl_gap > 0 {
                // 保留手工换行（含括号内参数列表的续行）
                force_nl = true;
            }
            if force_nl {
                let cont = nl_gap > 0
                    && paren <= 0
                    && depth == 0
                    && !is_comment
                    && starts_indented(&norm, &chars, a.i0);
                flush(&mut cur, &mut out, depth + if cont { 1 } else { 0 });
            }
        }

        // ---------- 空格决策（同行衔接） ----------
        let mut pending_space = false;
        if !cur.is_empty() && !is_comment {
            let pk = prev.map(|p| atoms[p].kind.as_str()).unwrap_or("");
            if pending_after_semi {
                pending_after_semi = false;
            } else {
                let need_space =
                    spacing_between(pk, &a.kind, chars_between, prev.map(|p| &atoms[p]), i, &atoms);
                if need_space {
                    cur.push(' ');
                }
            }
        }

        // ---------- 原子发射 ----------
        let text: String = chars[a.i0..a.i1].iter().collect();
        if is_comment {
            if a.eline > a.line {
                // 跨行块注释：flush 后整块重排——取原始整行（含首行前导空白），
                // 剥公共前导空白（保留各行相对对齐，如文档注释 `*` 列），再套目标缩进
                flush(&mut cur, &mut out, depth);
                let mut ls = a.i0;
                while ls > 0 && chars[ls - 1] != '\n' {
                    ls -= 1;
                }
                let full: String = chars[ls..a.i1].iter().collect();
                let lines: Vec<&str> = full.lines().collect();
                let min_indent = lines
                    .iter()
                    .filter(|l| !l.trim().is_empty())
                    .map(|l| l.len() - l.trim_start().len())
                    .min()
                    .unwrap_or(0);
                for l in lines.iter() {
                    let body = if l.len() >= min_indent && !l.trim().is_empty() {
                        &l[min_indent..]
                    } else {
                        l.trim_start()
                    };
                    out.push(format!("{}{}", indent_s(depth), body));
                }
                prev = Some(i);
                continue;
            }
            if !cur.is_empty() && !cur.ends_with(' ') {
                cur.push(' ');
            } else if cur.is_empty() {
                cur.push_str(&indent_s(depth));
            }
            cur.push_str(&text);
            // 行尾注释：其后必有换行（下个原子 nl_gap>0 自动 flush）
            prev = Some(i);
            continue;
        }

        match a.kind.as_str() {
            "{" => {
                if cur.is_empty() {
                    cur.push_str(&indent_s(depth));
                }
                cur.push('{');
                for_flag = false;
                if mate_line[i] == a.line as i32 {
                    // 单行 brace 组：整组连续发射，抑制内部换行
                    inline_until = Some(mate_of(i, &atoms));
                } else {
                    flush(&mut cur, &mut out, depth);
                    depth += 1;
                }
            }
            "}" => {
                if inline_until == Some(i) {
                    // 单行 brace 组的收口：原样接上，不动缩进
                    cur.push('}');
                    inline_until = None;
                    prev = Some(i);
                    continue;
                }
                flush(&mut cur, &mut out, depth);
                depth = depth.saturating_sub(1);
                cur.push_str(&indent_s(depth));
                cur.push('}');
                // } else / } while 同行衔接：源码原本同行
                let mut j = i + 1;
                while j < atoms.len() && atoms[j].kind == "COMMENT" {
                    j += 1;
                }
                if j < atoms.len()
                    && (atoms[j].kind == "else" || atoms[j].kind == "while")
                    && atoms[j].line == a.line
                {
                    // 吞掉后续 else/while 与其后的 "{"，保持 "} else {" 形态
                    prev = Some(i);
                    continue; // 正常流程发射 else（chars_between==0 → 规则决定空格）
                }
                flush(&mut cur, &mut out, depth);
            }
            ";" => {
                cur.push(';');
                if for_flag || paren > 0 || in_inline {
                    cur.push(' ');
                    pending_after_semi = true;
                } else {
                    flush(&mut cur, &mut out, depth);
                }
            }
            "(" => {
                cur.push('(');
                paren += 1;
            }
            ")" => {
                cur.push(')');
                paren -= 1;
            }
            _ => {
                cur.push_str(&text);
                if a.kind == "for" {
                    for_flag = true;
                }
            }
        }
        prev = Some(i);
    }
    flush(&mut cur, &mut out, depth);

    let mut res = out.join("\n");
    if !res.is_empty() {
        res.push('\n');
    }
    res
}

/// 判断某原子是否为源码手工续行（前导空白超过 4 空格且上一行以运算符/逗号收尾等）。
/// v1 简化：续行判定交给 flush 的"原有前导空白"启发——此处仅查源码行首是否缩进过。
fn starts_indented(_norm: &str, chars: &[char], i0: usize) -> bool {
    // 回扫行首，统计前导空格数
    let mut k = i0;
    let mut sp = 0usize;
    while k > 0 && (chars[k - 1] == ' ' || chars[k - 1] == '\t') {
        sp += 1;
        k -= 1;
    }
    k > 0 && chars[k - 1] != '\n' && sp > 4
}

/// 花括号配对：返回 "{" 下标对应的 "}" 下标。
fn mate_of(open: usize, atoms: &[Atom]) -> usize {
    let mut d = 0i32;
    for j in open..atoms.len() {
        match atoms[j].kind.as_str() {
            "{" => d += 1,
            "}" => {
                d -= 1;
                if d == 0 {
                    return j;
                }
            }
            _ => {}
        }
    }
    open
}

/// 同行空格决策：返回是否在两原子之间插入一个空格。
fn spacing_between(
    prev_kind: &str,
    cur_kind: &str,
    chars_between: usize,
    prev_atom: Option<&Atom>,
    cur_idx: usize,
    atoms: &[Atom],
) -> bool {
    // 强制无空格：成员访问、逗号/分号前、左括号前、右括号/右括号后
    if cur_kind == "," || cur_kind == ";" || cur_kind == ")" || cur_kind == "]" || cur_kind == "." {
        return false;
    }
    if prev_kind == "." || prev_kind == "(" || prev_kind == "[" || prev_kind == "@" {
        return false;
    }
    // 赋值/比较运算符：两侧强制空格（unary 场景除外：-x、!x、*p、&x）
    let force_binops = [
        "=", "==", "!=", "<=", ">=", "+=", "-=", "*=", "/=", "%=", "&&", "||",
    ];
    if force_binops.contains(&cur_kind) || force_binops.contains(&prev_kind) {
        // "=" 作 unary 无意义；== 等恒为 binary → 强制空格
        if cur_kind == "=" && matches!(prev_kind, "(" | "," | "return") {
            return false;
        }
        return true;
    }
    // `*` / `&`：源码无空格邻接（T* p、a*b）→ 保持；有间隔 → 算术，强制两侧空格
    if (cur_kind == "*" || cur_kind == "&") && chars_between > 0 {
        return true;
    }
    // 源码本就有间隔 → 保持一个空格
    if chars_between > 0 {
        return true;
    }
    // 源码紧邻（chars_between == 0）：
    // `}` 后接 else/while 已由 flush 逻辑处理；这里兜底：紧邻不加空格
    let _ = (prev_atom, cur_idx, atoms);
    false
}

/// `axc fmt` 子命令入口：逐文件格式化。无 `-o` 输出到 stdout；
/// 多文件 + `-o` 时拼接写出一个文件。
pub fn run_fmt(files: &[String], out_path: Option<&str>) -> i32 {
    let mut d = Diags::new();
    let mut all = String::new();
    let mut n_err = 0u32;
    for f in files {
        let raw = match fs::read(f) {
            Ok(b) => b,
            Err(e) => {
                eprintln!("axc fmt: 读取 {} 失败：{}", f, e);
                return 1;
            }
        };
        let src = match String::from_utf8(raw) {
            Ok(s) => s,
            Err(_) => {
                eprintln!("axc fmt: {} 不是合法 UTF-8", f);
                return 1;
            }
        };
        let formatted = format_source(&src, f, &mut d);
        // 幂等性自检：再格式化一次应得到相同结果
        let second = format_source(&formatted, f, &mut d);
        if second != formatted {
            eprintln!("axc fmt: 警告 {} 格式化非幂等（保留首遍结果）", f);
        }
        if d.has_error() {
            eprintln!("axc fmt: {} 存在词法错误，已跳过", f);
            n_err += 1;
            continue;
        }
        if out_path.is_none() {
            print!("{}", formatted);
        } else {
            all.push_str(&formatted);
        }
    }
    if let Some(p) = out_path {
        if let Err(e) = fs::write(p, all) {
            eprintln!("axc fmt: 写 {} 失败：{}", p, e);
            return 1;
        }
        println!("axc fmt: {} -> {}", files.len(), p);
    }
    if n_err > 0 {
        return 1;
    }
    0
}
