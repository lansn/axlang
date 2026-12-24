//! LSP 补全逻辑：基于 axc 前端（lexer/parser）的上下文感知补全。
//! 提供关键字、标识符、成员补全，并在函数调用参数位置按期望类型过滤。

use crate::frontend::lexer;
use crate::frontend::parser;
use crate::frontend::ast;
use crate::sema;
use crate::types::*;
use crate::diag::Diags;
use serde_json::json;

/// 关键字列表（axlang 保留字）。
const KEYWORDS: &[&str] = &[
    "fn", "func", "var", "const", "let", "int", "byte", "int8", "int16", "int32", "int64",
    "uint", "uint8", "uint16", "uint32", "uint64", "float", "float32", "float64", "decimal",
    "bool", "string", "object", "object?", "void", "true", "false", "null",
    "if", "else", "for", "while", "do", "break", "continue", "return",
    "match", "class", "struct", "enum", "interface", "impl", "trait",
    "public", "private", "protected", "static", "abstract", "final", "override",
    "import", "module", "package", "use", "as",
    "try", "catch", "finally", "throw", "defer", "unsafe",
    "new", "delete", "sizeof", "alignof", "offsetof",
    "async", "await", "yield", "gen",
];

/// 补全项构建器：直接构造 JSON 值。
fn completion_item_to_json(label: &str, kind: u32, detail: Option<&str>, sort_text: Option<&str>) -> serde_json::Value {
    let mut obj = serde_json::Map::new();
    obj.insert("label".to_string(), serde_json::Value::String(label.to_string()));
    obj.insert("kind".to_string(), serde_json::Value::Number(kind.into()));
    if let Some(d) = detail {
        obj.insert("detail".to_string(), serde_json::Value::String(d.to_string()));
    }
    if let Some(s) = sort_text {
        obj.insert("sortText".to_string(), serde_json::Value::String(s.to_string()));
    }
    serde_json::Value::Object(obj)
}

/// 执行补全。content 是文档全文，byte_offset 是光标字节偏移，path 是文件路径。
/// 返回补全项列表（JSON 可序列化的 Value 数组）。
pub fn complete(content: &str, byte_offset: usize, path: &str) -> Vec<serde_json::Value> {
    // 找到光标所在的行和列
    let (line, col) = byte_offset_to_line_col(content, byte_offset);

    // 获取光标前的文本（用于确定上下文）
    let line_content = content.lines().nth(line).unwrap_or("");
    let before_cursor = &line_content[..col.min(line_content.len())];
    let after_cursor = &line_content[col.min(line_content.len())..];

    // 确定补全上下文
    let ctx = detect_completion_context(before_cursor, after_cursor);

    let mut items: Vec<serde_json::Value> = Vec::new();

    match ctx {
        CompletionContext::Keyword => {
            // 关键字补全
            for kw in KEYWORDS {
                if kw.starts_with(before_cursor.trim_end().split_whitespace().last().unwrap_or("")) {
                    items.push(completion_item_to_json(kw, kind::KEYWORD, None, None)); // Keyword = 1
                }
            }
        }
        CompletionContext::Identifier => {
            // 标识符补全：关键字 + 作用域内的变量/函数/类型
            let prefix = before_cursor.trim_end().split_whitespace().last().unwrap_or("");
            for kw in KEYWORDS {
                if kw.starts_with(prefix) {
                    items.push(completion_item_to_json(kw, 1, None, None));
                }
            }
            // 从文档中提取已定义的标识符（使用 axlang 声明语法）
            for l in content.lines() {
                if let Some((name, kind, _col)) = find_declaration(l) {
                    if name.starts_with(prefix) && !name.is_empty() {
                        let (item_kind, detail) = match kind {
                            "变量" => (6, Some("变量")),      // Variable = 6
                            "函数" => (12, Some("函数")),      // Function = 12
                            "结构体" => (15, Some("结构体")),  // Struct = 15
                            "枚举" => (5, Some("枚举")),       // Class/Enum ≈ 5
                            "类" => (5, Some("类")),           // Class = 5
                            _ => (1, None),
                        };
                        items.push(completion_item_to_json(name, item_kind, detail, None));
                    }
                }
            }
        }
        CompletionContext::Member => {
            // 成员补全：obj.method 或 obj.field
            let prefix = before_cursor.trim_end().split('.').last().unwrap_or("");
            let _ = path; // 占位，后续基于类型信息提供成员
            items.push(completion_item_to_json("len", 9, Some("属性"), None));   // Property = 9
            items.push(completion_item_to_json("to_string", 12, Some("方法"), None)); // Method = 12
            items.push(completion_item_to_json("clone", 12, Some("方法"), None));
            items.push(completion_item_to_json("is_empty", 12, Some("方法"), None));
        }
        CompletionContext::Type => {
            // 类型补全
            let prefix = before_cursor.trim_end().split_whitespace().last().unwrap_or("");
            for kw in KEYWORDS {
                if kw.starts_with(prefix) {
                    items.push(completion_item_to_json(kw, 19, None, None)); // TypeParameter = 19
                }
            }
        }
        CompletionContext::FunctionArg { expected_type } => {
            // 函数调用参数位置：根据期望类型过滤
            let prefix = before_cursor.trim_end().split(',').last().unwrap_or("").trim();
            for kw in KEYWORDS {
                if kw.starts_with(prefix) {
            let detail = expected_type.as_deref().map(|t| format!("期望类型: {t}"));
                    items.push(completion_item_to_json(kw, 1, detail.as_deref(), None));
                }
            }
            // 根据期望类型提供相关标识符
            if let Some(t) = &expected_type {
                match t.as_str() {
                    "int" | "int32" => {
                        items.push(completion_item_to_json("0", 7, Some("int 字面量"), None)); // Number = 7
                        items.push(completion_item_to_json("1", 7, Some("int 字面量"), None));
                    }
                    "string" => {
                        items.push(completion_item_to_json("\"\"", 14, Some("string 字面量"), None)); // String = 14
                    }
                    "bool" => {
                        items.push(completion_item_to_json("true", 10, Some("bool 字面量"), None)); // Boolean = 10
                        items.push(completion_item_to_json("false", 10, Some("bool 字面量"), None));
                    }
                    _ => {}
                }
            }
        }
        CompletionContext::None => {
            // 默认：关键字补全
            for kw in KEYWORDS {
                items.push(completion_item_to_json(kw, 1, None, None));
            }
        }
    }

    items
}

/// LSP 补全项种类常量（与 LSP 规范一致）。
mod kind {
    pub const KEYWORD: u32 = 1;
    pub const VARIABLE: u32 = 6;
    pub const FUNCTION: u32 = 12;
    pub const CLASS: u32 = 5;
    pub const STRUCT: u32 = 15;
    pub const PROPERTY: u32 = 9;
    pub const METHOD: u32 = 12;
    pub const NUMBER: u32 = 7;
    pub const STRING: u32 = 14;
    pub const BOOLEAN: u32 = 10;
    pub const TYPE_PARAMETER: u32 = 19;
}

/// 补全上下文类型。
#[derive(Debug, Clone)]
enum CompletionContext {
    /// 无特定上下文
    None,
    /// 关键字位置
    Keyword,
    /// 标识符位置（变量、函数、类型名等）
    Identifier,
    /// 成员访问位置（obj. 后面）
    Member,
    /// 类型位置（var x: Type、fn x: Type 等）
    Type,
    /// 函数调用参数位置，附带期望类型
    FunctionArg { expected_type: Option<String> },
}

/// 检测光标位置的补全上下文。
fn detect_completion_context(before: &str, after: &str) -> CompletionContext {
    let trimmed = before.trim_end();

    // 成员访问：以 . 结尾
    if trimmed.ends_with('.') {
        return CompletionContext::Member;
    }

    // 检查是否在类型注解位置（var x: 、fn x: 等）
    if let Some(colon_pos) = trimmed.rfind(':') {
        let after_colon = trimmed[colon_pos + 1..].trim();
        if after_colon.is_empty() || after_colon.len() < 50 {
            return CompletionContext::Type;
        }
    }

    // 检查是否在函数调用参数位置（f( 后面）
    if let Some(paren_pos) = trimmed.rfind('(') {
        let after_paren = trimmed[paren_pos + 1..].trim();
        // 如果在 ( 和 ) 之间，且没有闭合的 )
        if !after_paren.contains(')') {
            // 尝试推断期望参数类型（简化：基于函数名）
            let func_name = trimmed[..paren_pos].trim().split_whitespace().last().unwrap_or("");
            let expected_type = infer_arg_type(func_name);
            return CompletionContext::FunctionArg { expected_type };
        }
    }

    // 检查是否在关键字位置（行首或分号后）
    let prev_non_space = trimmed.trim_end();
    if prev_non_space.is_empty() || prev_non_space.ends_with(';') || prev_non_space.ends_with('{') {
        return CompletionContext::Keyword;
    }

    CompletionContext::Identifier
}

/// 推断函数调用的期望参数类型（简化版，基于常见内建函数）。
fn infer_arg_type(func_name: &str) -> Option<String> {
    match func_name {
        "print" | "println" => Some("string".to_string()),
        "len" => Some("string|array".to_string()),
        "parse_int" => Some("string".to_string()),
        "parse_float" => Some("string".to_string()),
        _ => None,
    }
}

/// 将字节偏移转换为 (行, 列)。
fn byte_offset_to_line_col(content: &str, byte_offset: usize) -> (usize, usize) {
    let mut line = 0;
    let mut col = 0;
    let mut current = 0;
    for (i, ch) in content.char_indices() {
        if current >= byte_offset {
            return (line, col);
        }
        if ch == '\n' {
            line += 1;
            col = 0;
        } else {
            col += 1;
        }
        current += ch.len_utf8();
    }
    (line, col)
}

/// 将 UTF-16 列号转换为字节偏移（与 handler 共用，这里重新定义以避免模块间依赖）。
pub(crate) fn utf16_col_to_byte(content: &str, line: usize, character: usize) -> usize {
    let mut byte_offset = 0;
    for (i, l) in content.lines().enumerate() {
        if i == line {
            let mut chars = 0;
            for ch in l.chars() {
                if chars >= character {
                    break;
                }
                byte_offset += ch.len_utf8();
                chars += 1;
            }
            return byte_offset;
        }
        byte_offset += l.len() + 1;
    }
    byte_offset
}

/// 签名帮助：根据光标位置推断正在调用的函数并返回签名。
pub fn signature_help(content: &str, byte_offset: usize, path: &str) -> Vec<serde_json::Value> {
    let _ = path; // 占位
    let (line, col) = byte_offset_to_line_col(content, byte_offset);
    let line_content = content.lines().nth(line).unwrap_or("");
    let before_cursor = &line_content[..col.min(line_content.len())];

    // 查找最近的函数调用 f(
    if let Some(paren_pos) = before_cursor.rfind('(') {
        let func_part = &before_cursor[..paren_pos];
        let func_name = func_part.trim().split_whitespace().last().unwrap_or("");

        let sigs = match func_name {
            "println" => vec![json!({
                "label": "println(args...)",
                "documentation": "打印一条或多个参数，后跟换行",
                "parameters": [
                    { "label": "args", "documentation": "要打印的值" }
                ]
            })],
            "print" => vec![json!({
                "label": "print(args...)",
                "documentation": "打印一条或多个参数",
                "parameters": [
                    { "label": "args", "documentation": "要打印的值" }
                ]
            })],
            "len" => vec![json!({
                "label": "len(s)",
                "documentation": "返回字符串或数组长度",
                "parameters": [
                    { "label": "s", "documentation": "字符串或数组" }
                ]
            })],
            _ => vec![],
        };

        return sigs;
    }

    vec![]
}

/// 在一行中查找声明模式，返回 (名称, 类型描述, 名称在原始行中的列偏移)。
/// 支持 axlang 语法：
///   - `var name` / `var name:type` / `var name = expr` / `var name;`
///   - `[fn] ret_type name(params) {`  （fn 关键字可选）
///   - `struct name {` / `enum name {` / `class name {`
fn find_declaration(line: &str) -> Option<(&str, &str, usize)> {
    let trimmed = line.trim();
    let line_start = line.len() - trimmed.len(); // 缩进列数

    // ---- var name ... ----
    if let Some(rest) = trimmed.strip_prefix("var ") {
        // 名称截止于 =、:、;、空白或行尾
        let name_len = rest
            .find(|c: char| c == '=' || c == ':' || c == ';' || c.is_whitespace())
            .unwrap_or(rest.len());
        let name = rest[..name_len].trim();
        if !name.is_empty() && name.chars().all(|c| c.is_alphanumeric() || c == '_') {
            let col = line_start + 4 + rest[..name_len].chars().count(); // "var " = 4 chars
            return Some((name, "变量", col));
        }
    }

    // ---- [fn] ret_type name(params) { ----
    // 先处理显式 fn 关键字
    if let Some(rest) = trimmed.strip_prefix("fn ") {
        // 跳过可选的返回类型（fn foo() 或 fn int foo()）
        let after_fn = rest.trim_start();
        let name = extract_ident_before_paren(after_fn)?;
        let col = line_start + 3 + (rest.len() - after_fn.len()) + name_start_col(after_fn, name);
        return Some((name, "函数", col));
    }

    // 无 fn 关键字：ret_type name(params) {
    // 找到第一个 '('，其前一个空白分隔的词为函数名
    if let Some(paren_pos) = trimmed.find('(') {
        let before_paren = trimmed[..paren_pos].trim_end();
        if let Some((_, name)) = before_paren.rsplit_once(char::is_whitespace) {
            let name_start = before_paren.len() - name.len();
            // 确保 name 是合法标识符，且前面有类型部分（避免把表达式行误判）
            if !name.is_empty()
                && name.chars().all(|c| c.is_alphanumeric() || c == '_')
                && name_start > 0
            {
                let col = line_start + name_start;
                return Some((name, "函数", col));
            }
        }
    }

    // ---- struct name { ----
    if let Some(rest) = trimmed.strip_prefix("struct ") {
        let name = extract_ident_before_brace_or_space(rest)?;
        let col = line_start + 8 + rest.find(name).unwrap_or(0); // "struct " = 8 chars
        return Some((name, "结构体", col));
    }

    // ---- enum name { ----
    if let Some(rest) = trimmed.strip_prefix("enum ") {
        let name = extract_ident_before_brace_or_space(rest)?;
        let col = line_start + 6 + rest.find(name).unwrap_or(0); // "enum " = 6 chars
        return Some((name, "枚举", col));
    }

    // ---- class name { ----
    if let Some(rest) = trimmed.strip_prefix("class ") {
        let name = extract_ident_before_brace_or_space(rest)?;
        let col = line_start + 7 + rest.find(name).unwrap_or(0); // "class " = 7 chars
        return Some((name, "类", col));
    }

    None
}

/// 从字符串中提取紧跟在 '(' 之前的标识符名（用于 fn/函数声明）。
fn extract_ident_before_paren(s: &str) -> Option<&str> {
    let paren_pos = s.find('(')?;
    let before = s[..paren_pos].trim_end();
    let (_, name) = before.rsplit_once(char::is_whitespace)?;
    if name.is_empty() || !name.chars().all(|c| c.is_alphanumeric() || c == '_') {
        return None;
    }
    Some(name)
}

/// 计算 s 中 name 首次出现的列偏移（相对于 s 开始）。
fn name_start_col(s: &str, name: &str) -> usize {
    s.find(name).unwrap_or(0)
}

/// 从 rest 中提取紧跟关键字后的标识符名（截止于空白、{ 或行尾）。
fn extract_ident_before_brace_or_space(rest: &str) -> Option<&str> {
    let name_len = rest
        .find(|c: char| c.is_whitespace() || c == '{')
        .unwrap_or(rest.len());
    let name = rest[..name_len].trim();
    if name.is_empty() || !name.chars().all(|c| c.is_alphanumeric() || c == '_') {
        return None;
    }
    Some(name)
}

/// 提取光标下的标识符文本。
pub fn ident_at(content: &str, line: usize, col: usize) -> Option<String> {
    let line_content = content.lines().nth(line).unwrap_or("");
    let col = col.min(line_content.len());
    let before = &line_content[..col];
    let after = &line_content[col..];
    let ident_start = before
        .rfind(|c: char| !c.is_alphanumeric() && c != '_')
        .map_or(0, |p| p + 1);
    // ident_end 是 after 子串内的偏移，需加 col 转为 line_content 中的绝对位置
    let ident_end_offset = after
        .find(|c: char| !c.is_alphanumeric() && c != '_')
        .unwrap_or(after.len());
    let ident_end = col + ident_end_offset;
    let ident = &line_content[ident_start..ident_end];
    if ident.is_empty() {
        None
    } else {
        Some(ident.to_string())
    }
}

/// 查找光标下标识符的定义位置（同文件内查找 var/fn/struct/enum/class 声明）。
pub fn find_definition(content: &str, byte_offset: usize, path: &str) -> Option<(u32, u32)> {
    let _ = path; // 占位
    let (line, col) = byte_offset_to_line_col(content, byte_offset);
    let ident = ident_at(content, line, col)?;

    for (line_idx, l) in content.lines().enumerate() {
        if let Some((name, _, _)) = find_declaration(l) {
            if name == ident {
                let col_pos = l.find(name).unwrap_or(0);
                return Some((line_idx as u32, col_pos as u32));
            }
        }
    }

    None
}

/// 悬停信息：返回光标下标识符的类型/文档。
pub fn hover_info(content: &str, byte_offset: usize, path: &str) -> Option<(String, (u32, u32))> {
    let _ = path; // 占位
    let (line, col) = byte_offset_to_line_col(content, byte_offset);
    let ident = ident_at(content, line, col)?;

    for (line_idx, l) in content.lines().enumerate() {
        let trimmed = l.trim();
        if let Some((name, kind, _col)) = find_declaration(l) {
            if name != ident {
                continue;
            }
            let info = match kind {
                "变量" => {
                    // 尝试推断类型：var name:type 或 var name = expr
                    let ty = if let Some(rest) = trimmed.strip_prefix(&format!("var {name}")) {
                        let rest = rest.trim_start();
                        if let Some(colon_pos) = rest.find(':') {
                            let after_colon = rest[colon_pos + 1..].trim();
                            let end = after_colon
                                .find(|c: char| c.is_whitespace() || c == '=' || c == ';')
                                .unwrap_or(after_colon.len());
                            after_colon[..end].trim().to_string()
                        } else {
                            "未知".to_string()
                        }
                    } else {
                        "未知".to_string()
                    };
                    format!("`{name}`: {ty}\n局部变量声明")
                }
                "函数" => format!("`{name}`: 函数\n函数声明"),
                "结构体" => format!("`{name}`: 结构体\n结构体声明"),
                "枚举" => format!("`{name}`: 枚举\n枚举声明"),
                "类" => format!("`{name}`: 类\n类声明"),
                _ => format!("`{name}`: {kind}"),
            };
            let col_pos = l.find(name).unwrap_or(0);
            return Some((info, (line_idx as u32, col_pos as u32)));
        }
    }

    None
}
