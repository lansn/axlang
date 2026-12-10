//! C 头文件简易解析器（X-P1-4 绑定自动化）。
//!
//! 非完整 C 解析器，只提取绑定所需的声明：
//!   - `typedef struct { ... } Name;`  → 结构体定义
//!   - `#define NAME value`            → 常量
//!   - `ret_type func_name(params);`   → 函数原型（结构体外，以 `;` 结尾）
//!   - `typedef old new;`              → 类型别名
//!
//! 适用于 `import C.bind("foo.h")` 自动绑定场景，生成的声明
//! 直接发射到 ax 生成的 C 源码中，供 C 编译器使用。

use std::collections::HashMap;

/// 解析出的 C 结构体字段。
#[derive(Clone, Debug, Default)]
pub struct CStructField {
    pub ctype: String,
    pub name: String,
}

/// 解析出的 C 结构体。
#[derive(Clone, Debug, Default)]
pub struct CStruct {
    pub name: String,
    pub fields: Vec<CStructField>,
}

/// 解析出的 C 常量（#define）。
#[derive(Clone, Debug, Default)]
pub struct CConstant {
    pub name: String,
    pub value: String,
}

/// 解析出的 C 函数原型。
#[derive(Clone, Debug, Default)]
pub struct CFunction {
    pub name: String,
    pub ret: String,
    pub params: Vec<(String, String)>, // (ctype, name)
    /// 函数体（如有，用于完整定义而非仅原型）
    pub body: Option<String>,
}

/// 解析出的 C 类型别名。
#[derive(Clone, Debug, Default)]
pub struct CTypedef {
    pub alias: String,
    pub target: String,
}

/// 单个 C 头文件的全部解析结果。
#[derive(Clone, Debug, Default)]
pub struct CHeaderDecl {
    pub structs: Vec<CStruct>,
    pub constants: Vec<CConstant>,
    pub functions: Vec<CFunction>,
    pub typedefs: Vec<CTypedef>,
}

/// 简单的 C 类型 → ax 类型映射（供注释/参考用，C 层发射直接用原 C 类型串）。
fn c_to_ax_type(ct: &str) -> String {
    let t = ct.trim();
    match t {
        "void" => "void".to_string(),
        "char" => "int".to_string(),
        "signed char" | "int8_t" => "int".to_string(),
        "unsigned char" | "uint8_t" => "int".to_string(),
        "short" | "int16_t" => "int".to_string(),
        "unsigned short" | "uint16_t" => "int".to_string(),
        "int" | "int32_t" => "int".to_string(),
        "unsigned" | "unsigned int" | "uint32_t" => "int".to_string(),
        "long" | "int64_t" => "int".to_string(),
        "long long" | "uint64_t" => "int".to_string(),
        "unsigned long" => "int".to_string(),
        "float" => "float".to_string(),
        "double" => "float".to_string(),
        "size_t" => "int".to_string(),
        "ssize_t" => "int".to_string(),
        s if s.ends_with('*') => format!("*{}", s.trim_end_matches('*').trim()),
        _ => t.to_string(),
    }
}

/// 去除 C 注释（// 和 /* */）。
fn strip_comments(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '/' && chars.peek() == Some(&'/') {
            chars.next();
            while let Some(c) = chars.next() {
                if c == '\n' {
                    out.push('\n');
                    break;
                }
            }
        } else if ch == '/' && chars.peek() == Some(&'*') {
            chars.next();
            let mut closed = false;
            while let Some(c) = chars.next() {
                if c == '*' && chars.peek() == Some(&'/') {
                    chars.next();
                    closed = true;
                    break;
                }
            }
            if !closed {
                out.push('\n');
            }
        } else {
            out.push(ch);
        }
    }
    out
}

/// 将多个逗号分隔的参数拆分为列表，尊重括号嵌套。
fn split_top_level_commas(s: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let mut depth = 0i32;
    let mut cur = String::new();
    for ch in s.chars() {
        match ch {
            '(' | '[' | '{' => {
                depth += 1;
                cur.push(ch);
            }
            ')' | ']' | '}' => {
                depth -= 1;
                cur.push(ch);
            }
            ',' if depth == 0 => {
                let trimmed = cur.trim();
                if !trimmed.is_empty() {
                    parts.push(trimmed.to_string());
                }
                cur.clear();
            }
            _ => cur.push(ch),
        }
    }
    let trimmed = cur.trim();
    if !trimmed.is_empty() {
        parts.push(trimmed.to_string());
    }
    parts
}

/// 解析参数列表字符串为 (ctype, name) 对。
fn parse_params(params_str: &str) -> Vec<(String, String)> {
    let trimmed = params_str.trim();
    if trimmed == "void" || trimmed.is_empty() {
        return Vec::new();
    }
    let mut result = Vec::new();
    for part in split_top_level_commas(trimmed) {
        let part = part.trim();
        if part == "..." {
            result.push(("void".to_string(), "args".to_string()));
            continue;
        }
        // 找最后一个空格作为类型名与参数名分界
        if let Some(last_space) = part.rfind(' ') {
            let ctype = part[..last_space].trim().to_string();
            let name = part[last_space + 1..].trim().to_string();
            let name = name.split('[').next().unwrap_or(&name).to_string();
            result.push((ctype, name));
        } else {
            result.push((part.to_string(), "".to_string()));
        }
    }
    result
}

/// 查找第一个不在圆括号内的字符位置。
/// 对于 `)` 本身：当 depth>0 且遇到 `)` 闭合最外层后 depth 变为 0，视为找到；
/// 若 depth 已为 0 且遇到 `)`，也直接返回。
fn find_char_outside_parens(s: &str, ch: char) -> Option<usize> {
    let mut depth = 0i32;
    for (i, c) in s.char_indices() {
        match c {
            '(' => depth += 1,
            ')' => {
                if depth > 0 {
                    depth -= 1;
                    if depth == 0 && ch == ')' {
                        return Some(i);
                    }
                } else if ch == ')' {
                    return Some(i);
                }
            }
            c2 if c2 == ch && depth == 0 => return Some(i),
            _ => {}
        }
    }
    None
}

/// 解析 C 头文件内容。
pub fn parse_header(content: &str) -> CHeaderDecl {
    let content = strip_comments(content);
    let mut decl = CHeaderDecl::default();

    // 1. 提取 typedef struct { ... } Name;
    // 查找 "typedef struct {"，然后匹配到对应的 "}"，再跟上名字和 ";"
    let mut search_from = 0;
    while let Some(struct_start) = content[search_from..].find("typedef struct") {
        let abs_start = search_from + struct_start;
        let brace_start = content[abs_start..].find('{').map(|i| abs_start + i);
        let Some(brace_start) = brace_start else {
            search_from = abs_start + 1;
            continue;
        };
        // 匹配嵌套括号
        let mut depth = 1i32;
        let mut brace_end = None;
        for (i, c) in content[brace_start + 1..].char_indices() {
            match c {
                '{' => depth += 1,
                '}' => {
                    depth -= 1;
                    if depth == 0 {
                        brace_end = Some(brace_start + 1 + i);
                        break;
                    }
                }
                _ => {}
            }
        }
        let Some(brace_end) = brace_end else {
            search_from = abs_start + 1;
            continue;
        };
        let body = &content[brace_start + 1..brace_end];
        let after_brace = &content[brace_end + 1..];
        // 跳过空白，期望名字和 ";"
        let after_trimmed = after_brace.trim_start();
        let name_end = after_trimmed
            .find(|c: char| c == ';' || c.is_whitespace())
            .unwrap_or(after_trimmed.len());
        let name = after_trimmed[..name_end].trim().to_string();
        if !name.is_empty() {
            let mut fields = Vec::new();
            for line in body.lines() {
                let line = line.trim();
                if line.is_empty() {
                    continue;
                }
                if let Some(semicolon_pos) = line.find(';') {
                    let field_def = &line[..semicolon_pos].trim();
                    let parts: Vec<&str> = field_def.split_whitespace().collect();
                    if parts.len() >= 2 {
                        let ctype = parts[..parts.len() - 1].join(" ");
                        let raw_name = parts.last().unwrap().trim();
                        let name = raw_name.split('[').next().unwrap_or("").trim().to_string();
                        if !name.is_empty() {
                            fields.push(CStructField { ctype, name });
                        }
                    }
                }
            }
            decl.structs.push(CStruct { name, fields });
        }
        search_from = brace_end + 1;
    }

    // 2. 提取 #define NAME value
    for line in content.lines() {
        let line = line.trim();
        if let Some(rest) = line.strip_prefix("#define") {
            let rest = rest.trim_start();
            if let Some(name_end) = rest.find(|c: char| c.is_whitespace()) {
                let name = rest[..name_end].trim().to_string();
                let value = rest[name_end..].trim().to_string();
                if !name.is_empty() && !value.is_empty() {
                    decl.constants.push(CConstant { name, value });
                }
            } else if !rest.is_empty() {
                decl.constants.push(CConstant { name: rest.trim().to_string(), value: "1".to_string() });
            }
        }
    }

    // 3. 提取 typedef old new;（跳过 typedef struct）
    for line in content.lines() {
        let line = line.trim();
        if !line.starts_with("typedef") || line.contains("struct") {
            continue;
        }
        let rest = line["typedef".len()..].trim_start();
        // 找到最后一个标识符作为别名，前面作为目标类型
        if let Some(semicolon_pos) = rest.find(';') {
            let decl_part = &rest[..semicolon_pos].trim();
            if let Some(last_space) = decl_part.rfind(' ') {
                let target = decl_part[..last_space].trim().to_string();
                let alias = decl_part[last_space + 1..].trim().to_string();
                if !target.is_empty() && !alias.is_empty() {
                    decl.typedefs.push(CTypedef { alias, target });
                }
            }
        }
    }

    // 4. 提取函数原型：ret_type func_name(params);
    // 移除已处理的 typedef struct 块、#define 行、typedef 行
    let mut remaining = content.to_string();
    // 移除 typedef struct 块
    let mut cleaned = String::new();
    let mut search_from = 0;
    while let Some(struct_start) = remaining[search_from..].find("typedef struct") {
        let abs_start = search_from + struct_start;
        cleaned.push_str(&remaining[search_from..abs_start]);
        let brace_start = remaining[abs_start..].find('{').map(|i| abs_start + i).unwrap_or(abs_start);
        let mut depth = 1i32;
        let mut brace_end = None;
        for (i, c) in remaining[brace_start + 1..].char_indices() {
            match c {
                '{' => depth += 1,
                '}' => {
                    depth -= 1;
                    if depth == 0 {
                        brace_end = Some(brace_start + 1 + i);
                        break;
                    }
                }
                _ => {}
            }
        }
        if let Some(end) = brace_end {
            // 替换整个块为空行，保持行号
            let block = &remaining[abs_start..end + 1];
            cleaned.push_str(&"\n".repeat(block.lines().count()));
            search_from = end + 1;
        } else {
            cleaned.push_str(&remaining[abs_start..]);
            search_from = remaining.len();
        }
    }
    cleaned.push_str(&remaining[search_from..]);
    remaining = cleaned;

    // 移除 #define 和 typedef 行
    remaining = remaining
        .lines()
        .filter(|l| {
            let t = l.trim();
            !t.starts_with("#define") && !t.starts_with("typedef")
        })
        .collect::<Vec<_>>()
        .join("\n");

    // 匹配函数原型：ret_type func_name(params);
    // 以及函数定义：ret_type func_name(params) { body }
    let mut remaining_lines: Vec<&str> = remaining.lines().collect();
    let mut i = 0;
    while i < remaining_lines.len() {
        let line = remaining_lines[i].trim();
        if line.is_empty() || line.starts_with('#') {
            i += 1;
            continue;
        }
        // 必须包含 (
        let Some(paren_start) = line.find('(') else { i += 1; continue };
        let Some(paren_end) = find_char_outside_parens(&line[paren_start..], ')').map(|i| paren_start + i) else { i += 1; continue };
        let ret_part = line[..paren_start].trim();
        let params_str = &line[paren_start + 1..paren_end];
        let after_paren = line[paren_end + 1..].trim_start();

        // 返回类型部分：最后一个单词是函数名，前面是返回类型
        let mut tokens = ret_part.split_whitespace();
        let func_name = tokens.next_back().unwrap_or("").to_string();
        let ret = tokens.collect::<Vec<_>>().join(" ");
        if func_name.is_empty() || ret.is_empty() {
            i += 1;
            continue;
        }
        let params = parse_params(params_str);

        // 确定终结符：;（原型）或 { ... }（定义）
        let body = if after_paren.starts_with('{') {
            // 函数定义：提取 { } 内的函数体，支持嵌套括号和多行
            // 定位原始行中 '{' 的绝对位置（after_paren 已 trim_start，需补回前导空格）
            let leading_ws = line[paren_end + 1..].chars().take_while(|c| c.is_whitespace()).count();
            let brace_pos = paren_end + 1 + leading_ws;
            let mut depth = 1i32;
            let mut brace_end = None;
            // 先在当前行剩余部分查找
            for (j, c) in line[brace_pos + 1..].char_indices() {
                match c {
                    '{' => depth += 1,
                    '}' => {
                        depth -= 1;
                        if depth == 0 {
                            brace_end = Some(brace_pos + 1 + j);
                            break;
                        }
                    }
                    _ => {}
                }
            }
            // 若当前行未闭合，继续读取后续行
            if brace_end.is_none() {
                let mut body_lines: Vec<String> = vec![line[brace_pos + 1..].to_string()];
                let mut k = i + 1;
                let mut close_idx: Option<usize> = None;
                while k < remaining_lines.len() {
                    let next_line = remaining_lines[k];
                    for (j, c) in next_line.char_indices() {
                        match c {
                            '{' => depth += 1,
                            '}' => {
                                depth -= 1;
                                if depth == 0 {
                                    close_idx = Some(j);
                                    break;
                                }
                            }
                            _ => {}
                        }
                    }
                    if let Some(j) = close_idx {
                        body_lines.push(next_line[..j].to_string());
                        body_lines.push(next_line[j + 1..].to_string());
                        break;
                    } else {
                        body_lines.push(next_line.to_string());
                    }
                    k += 1;
                }
                i = k;
                Some(body_lines.join("\n"))
            } else {
                Some(line[brace_pos + 1..brace_end.unwrap()].to_string())
            }
        } else if after_paren.starts_with(';') {
            None
        } else {
            i += 1;
            continue;
        };

        decl.functions.push(CFunction { name: func_name, ret, params, body });
        i += 1;
    }

    decl
}

/// 将 C 头声明发射为 C 代码片段，供插入到生成的 C 源码中。
pub fn emit_c_decls(decl: &CHeaderDecl, header_name: &str) -> String {
    let mut out = String::new();
    out.push_str(&format!(
        "/* === Auto-bound from {} (X-P1-4 C.header auto-binding) === */\n",
        header_name
    ));
    // 结构体 typedef
    for s in &decl.structs {
        out.push_str(&format!("typedef struct {} {{\n", s.name));
        for f in &s.fields {
            out.push_str(&format!("    {} {};\n", f.ctype, f.name));
        }
        out.push_str(&format!("}} {};\n", s.name));
    }
    // 常量
    for c in &decl.constants {
        out.push_str(&format!("#define {} {}\n", c.name, c.value));
    }
    // 类型别名
    for t in &decl.typedefs {
        out.push_str(&format!("typedef {} {};\n", t.target, t.alias));
    }
    // 函数原型或定义
    for f in &decl.functions {
        let params: Vec<String> = f
            .params
            .iter()
            .map(|(ct, nm)| {
                if nm.is_empty() {
                    ct.clone()
                } else {
                    format!("{} {}", ct, nm)
                }
            })
            .collect();
        let param_list = if params.is_empty() {
            "void".to_string()
        } else {
            params.join(", ")
        };
        if let Some(body) = &f.body {
            out.push_str(&format!("{} {}({}) {{{}}}\n", f.ret, f.name, param_list, body));
        } else {
            out.push_str(&format!("{} {}({});\n", f.ret, f.name, param_list));
        }
    }
    out.push_str(&format!("/* === end auto-bound from {} === */\n", header_name));
    out
}

/// 将 C 头声明发射为 ax extern 声明（作为 C 注释，供 ax 用户参考）。
pub fn emit_ax_extern_decls(decl: &CHeaderDecl, header_name: &str) -> String {
    let mut out = String::new();
    out.push_str(&format!(
        "/* === Auto-generated ax extern bindings from {} (X-P1-4) === */\n",
        header_name
    ));
    out.push_str("/* extern \"C\" {\n");
    for f in &decl.functions {
        let params: Vec<String> = f
            .params
            .iter()
            .map(|(ct, nm)| {
                let ax_ct = c_to_ax_type(ct);
                let ax_nm = if nm.is_empty() { "arg".to_string() } else { nm.clone() };
                format!("{} {}", ax_ct, ax_nm)
            })
            .collect();
        let param_list = if params.is_empty() {
            "void".to_string()
        } else {
            params.join(", ")
        };
        let ax_ret = c_to_ax_type(&f.ret);
        out.push_str(&format!("    {} {}({});\n", ax_ret, f.name, param_list));
    }
    out.push_str("} */\n");
    out.push_str(&format!("/* === end ax extern bindings from {} === */\n", header_name));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_basic_header() {
        let content = r"
            #define BUFFER_SIZE 1024
            typedef struct {
                int x;
                int y;
            } Point;
            int add(int a, int b);
            double sqrt(double x);
        ";
        let decl = parse_header(content);
        assert_eq!(decl.constants.len(), 1);
        assert_eq!(decl.constants[0].name, "BUFFER_SIZE");
        assert_eq!(decl.constants[0].value, "1024");
        assert_eq!(decl.structs.len(), 1);
        assert_eq!(decl.structs[0].name, "Point");
        assert_eq!(decl.structs[0].fields.len(), 2);
        assert_eq!(decl.functions.len(), 2);
        assert_eq!(decl.functions[0].name, "add");
        assert_eq!(decl.functions[1].name, "sqrt");
    }

    #[test]
    fn parse_with_comments() {
        let content = r"
            // 这是一个注释
            #define MAX 100 /* 最大值 */
            typedef struct { int v; } Val;
            /* 块注释 */
            int foo(int a);
        ";
        let decl = parse_header(content);
        assert_eq!(decl.constants.len(), 1);
        assert_eq!(decl.structs.len(), 1);
        assert_eq!(decl.functions.len(), 1);
    }

    #[test]
    fn emit_c_decls_test() {
        let mut decl = CHeaderDecl::default();
        decl.constants.push(CConstant { name: "MAX".to_string(), value: "100".to_string() });
        decl.functions.push(CFunction { name: "foo".to_string(), ret: "int".to_string(), params: vec![("int".to_string(), "a".to_string())], body: None });
        let out = emit_c_decls(&decl, "test.h");
        assert!(out.contains("#define MAX 100"));
        assert!(out.contains("int foo(int a);"));
        assert!(out.contains("test.h"));
    }

    #[test]
    fn parse_void_params() {
        let content = "int init(void);";
        let decl = parse_header(content);
        assert_eq!(decl.functions.len(), 1);
        assert_eq!(decl.functions[0].name, "init");
        assert!(decl.functions[0].params.is_empty());
    }

    #[test]
    fn parse_multi_param() {
        let content = "int max(int a, int b);";
        let decl = parse_header(content);
        assert_eq!(decl.functions.len(), 1);
        assert_eq!(decl.functions[0].params.len(), 2);
        assert_eq!(decl.functions[0].params[0].0, "int");
        assert_eq!(decl.functions[0].params[0].1, "a");
        assert_eq!(decl.functions[0].params[1].0, "int");
        assert_eq!(decl.functions[0].params[1].1, "b");
    }
}
