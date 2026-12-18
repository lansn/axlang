//! 诊断文案的多语言目录与模板展开（规格书 §9.5 诊断的输出层）。
//!
//! # 设计
//!
//! - 错误码文案存储在外部统一多语言配置文件 `axc/loc/messages.json` 中：
//!   结构为 `{ code: { msg_id: { zh: 模板, en: 翻译, ... } } }`。
//!   外部文件缺失或解析失败时回退到内嵌默认目录（`default_catalog()`，源自
//!   `rust/src/default_errors.json`）。
//!   修改 `messages.json` 后无需重编译即可生效（若外部文件存在）。
//! - 语言解析顺序：`--lang=en|zh` > 环境变量 `AXC_LANG` > `axc.toml` > `axc.json` > 系统 locale > 默认英文。
//! - 占位符是 `{0} {1} …`，与实参一一对应，由 `expand()` 展开。
//!
//! # 目录维护
//!
//! 手动编辑 `axc/loc/messages.json`（或部署版的 `dist/axc/loc/messages.json`）。
//! 如需重新生成 `docs/ERRORS.md`，运行 `python tools/gen_errdoc.py`（该脚本已适配外部 JSON）。
//! 内嵌回退源 `rust/src/default_errors.json` 由 `tools/gen_errors_json.py` 与 `axc/loc/messages.json` 同步生成。

use std::collections::HashMap;
use std::fmt::Display;
use std::sync::OnceLock;

// ---------------------------------------------------------------- 语言

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Lang {
    En,
    Zh,
}

impl Lang {
    pub fn parse(s: &str) -> Option<Lang> {
        match s.trim().to_ascii_lowercase().as_str() {
            "en" | "english" => Some(Lang::En),
            "zh" | "cn" | "chinese" => Some(Lang::Zh),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Lang::En => "en",
            Lang::Zh => "zh",
        }
    }

    /// `--lang` / `AXC_LANG` / `axc.toml` / `axc.json` 依次回退；
    /// 都没有 → 根据系统 locale 推断；仍无法推断 → 英文。
    pub fn resolve(cli: Option<&str>) -> Lang {
        if let Some(s) = cli {
            if let Some(l) = Lang::parse(s) {
                return l;
            }
        }
        if let Ok(s) = std::env::var("AXC_LANG") {
            if let Some(l) = Lang::parse(&s) {
                return l;
            }
        }
        if let Ok(text) = std::fs::read_to_string("axc.toml") {
            if let Some(l) = parse_toml_lang(&text) {
                return l;
            }
        }
        // axc.json 配置文件（<axc exe 目录>/axc.json，通过 `axc env --set lang=zh|en` 持久化）
        if let Some(l) = parse_axc_json_lang() {
            return l;
        }
        // 根据系统 locale 环境变量推断
        for var in ["LC_ALL", "LC_MESSAGES", "LANG"] {
            if let Ok(s) = std::env::var(var) {
                if !s.is_empty() && s != "C" && s != "POSIX" {
                    // 取语言部分，如 "zh_CN.UTF-8" → "zh"
                    let lang_part = s.split('_').next().unwrap_or(&s);
                    let lang_part = lang_part.split('.').next().unwrap_or(lang_part);
                    if let Some(l) = Lang::parse(lang_part) {
                        return l;
                    }
                }
            }
        }
        Lang::En
    }
}

/// 从 `axc.json` 读取语言设置（<axc exe 目录>/axc.json）。
/// 格式：`{"lang": "zh"}` 或 `{"lang": "en", "AX_CC": "..."}`。
/// 未设置或读取失败 → None（回退到系统 locale / 默认英文）。
pub fn parse_axc_json_lang() -> Option<Lang> {
    let path = std::env::current_exe().ok()?.parent()?.join("axc.json");
    let content = std::fs::read_to_string(&path).ok()?;
    for line in content.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('{') || line.starts_with('}') {
            continue;
        }
        if line.starts_with("//") || line.starts_with('#') {
            continue;
        }
        let line = line.trim_end_matches(',').trim();
        if let Some((k, v)) = line.split_once(':') {
            let k = k.trim().trim_matches('"');
            if k == "lang" {
                let v = v.trim().trim_matches('"').trim_matches('\'');
                return Lang::parse(v);
            }
        }
    }
    None
}

/// 极简 `axc.toml` 读取：只认顶层 `lang = "…"`（不支持嵌套表，够用即可）。
fn parse_toml_lang(text: &str) -> Option<Lang> {
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('#') || line.starts_with('[') {
            continue;
        }
        if let Some(rest) = line.strip_prefix("lang") {
            let rest = rest.trim_start();
            if let Some(v) = rest.strip_prefix('=') {
                let v = v.trim().trim_matches('"').trim_matches('\'');
                return Lang::parse(v);
            }
        }
    }
    None
}

// ---------------------------------------------------------------- 模板展开

/// 把 `{0}` `{1}` 占位符替换为实参；`{{` / `}}` 转义为字面大括号。
/// 实参个数不足时该占位符原样保留（目录与调用点不一致时的兜底）。
pub fn expand(tpl: &str, args: &[&dyn Display]) -> String {
    if args.is_empty() && !tpl.contains('{') {
        return tpl.to_string();
    }
    let ch: Vec<char> = tpl.chars().collect();
    let mut out = String::with_capacity(tpl.len());
    let mut i = 0;
    while i < ch.len() {
        let c = ch[i];
        if c == '{' {
            if i + 1 < ch.len() && ch[i + 1] == '{' {
                out.push('{');
                i += 2;
                continue;
            }
            let mut j = i + 1;
            while j < ch.len() && ch[j] != '}' {
                j += 1;
            }
            if j >= ch.len() {
                out.push(c);
                i += 1;
                continue;
            }
            let inner: String = ch[i + 1..j].iter().collect();
            let idx_s = inner.split(':').next().unwrap_or("").trim();
            if let Ok(idx) = idx_s.parse::<usize>() {
                if idx < args.len() {
                    out.push_str(&args[idx].to_string());
                } else {
                    // 占位符越界：原样保留，便于发现问题
                    for k in i..=j {
                        out.push(ch[k]);
                    }
                }
                i = j + 1;
                continue;
            }
            for k in i..=j {
                out.push(ch[k]);
            }
            i = j + 1;
            continue;
        }
        if c == '}' && i + 1 < ch.len() && ch[i + 1] == '}' {
            out.push('}');
            i += 2;
            continue;
        }
        out.push(c);
        i += 1;
    }
    out
}

// ---------------------------------------------------------------- 多语言目录

/// 编译器运行时的单语言目录：
/// `code -> { 中文模板: 对应语言模板 }`（支持同一 code 下多条不同语境的模板）。
///
/// 对于 zh 目录，value 通常等于 key（中文模板自映射，允许外部修改）；
/// 对于 en 目录，value 是英文翻译，缺失时回退 key（中文模板）。
#[derive(Clone, Debug, Default)]
pub struct Catalog {
    entries: HashMap<String, HashMap<String, String>>,
}

impl Catalog {
    /// 查找 (code, zh模板) 对应的语言模板；找不到返回 None。
    pub fn lookup(&self, code: &str, zh: &str) -> Option<String> {
        self.entries
            .get(code)
            .and_then(|m| m.get(zh))
            .cloned()
    }

    /// 目录里是否有 (code, zh) 条目（gen_errdoc 校验全覆盖用）。
    pub fn has_entry(&self, code: &str, zh: &str) -> bool {
        self.entries
            .get(code)
            .map(|m| m.contains_key(zh))
            .unwrap_or(false)
    }

    /// 已收录的 (code, zh, 对应语言模板) 列表（文档生成器直接读这里）。
    pub fn all_entries(&self) -> Vec<(String, String, String)> {
        let mut out: Vec<(String, String, String)> = Vec::new();
        for (code, m) in &self.entries {
            for (zh, tpl) in m {
                out.push((code.clone(), zh.clone(), tpl.clone()));
            }
        }
        out.sort_by(|a, b| a.0.cmp(&b.0));
        out
    }
}

/// 中文目录（进程级，懒加载，只解析一次）。
static CATALOG_ZH: OnceLock<Catalog> = OnceLock::new();
/// 英文目录（进程级，懒加载，只解析一次）。
static CATALOG_EN: OnceLock<Catalog> = OnceLock::new();

fn catalog_zh() -> &'static Catalog {
    CATALOG_ZH.get_or_init(|| load_errors_json(Lang::Zh).unwrap_or_else(|| default_catalog(Lang::Zh)))
}

fn catalog_en() -> &'static Catalog {
    CATALOG_EN.get_or_init(|| load_errors_json(Lang::En).unwrap_or_else(|| default_catalog(Lang::En)))
}

/// 从外部统一文件加载指定语言的目录：
/// `<exe 目录>/axc/loc/messages.json`
/// 结构：{ code: { msg_id: { zh: 模板, en: 翻译, ... } } }
fn load_errors_json(lang: Lang) -> Option<Catalog> {
    let exe_path = std::env::current_exe().ok()?;
    let exe_dir = exe_path.parent()?;
    let candidate = exe_dir.join("axc").join("loc").join("messages.json");
    let text = std::fs::read_to_string(&candidate).ok()?;
    let root: serde_json::Value = serde_json::from_str(&text).ok()?;
    let key = lang.as_str();
    let mut entries: HashMap<String, HashMap<String, String>> = HashMap::new();
    for (code, code_val) in root.as_object()? {
        let msg_map = code_val.as_object()?;
        let mut inner: HashMap<String, String> = HashMap::new();
        for (_msg_id, entry) in msg_map {
            let obj = entry.as_object()?;
            let zh = obj.get("zh")?.as_str()?.to_string();
            let target = obj.get(key)?.as_str()?.to_string();
            inner.insert(zh, target);
        }
        entries.insert(code.clone(), inner);
    }
    Some(Catalog { entries })
}

/// 内嵌默认目录（外部文件缺失时的回退）。
/// `default_errors.json` 形状：`{"zh": {code: {zh: zh}}, "en": {code: {zh: en}}}`。
const DEFAULT_ERRORS_JSON: &str = include_str!("default_errors.json");

fn default_catalog(lang: Lang) -> Catalog {
    let root: serde_json::Value = serde_json::from_str(DEFAULT_ERRORS_JSON)
        .expect("default_errors.json is valid JSON");
    let key = lang.as_str();
    let lang_map: HashMap<String, HashMap<String, String>> =
        serde_json::from_value(root[key].clone()).expect("default_errors.json lang map is valid");
    Catalog { entries: lang_map }
}

/// 已收录的 (code, zh, en) 列表（文档生成器直接读这里；以中文目录为准，英文缺失则回退 zh）。
pub fn catalog_entries() -> Vec<(String, String, String)> {
    let zh = catalog_zh();
    let en = catalog_en();
    let mut out: Vec<(String, String, String)> = Vec::new();
    for (code, m) in &zh.entries {
        for (zh_tpl, _) in m {
            let en_tpl = en.lookup(code, zh_tpl).unwrap_or_else(|| zh_tpl.clone());
            out.push((code.clone(), zh_tpl.clone(), en_tpl));
        }
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

/// 目录里是否有 (code, zh) 的英文条目（gen_errdoc 校验全覆盖用）。
pub fn has_en(code: &str, zh: &str) -> bool {
    catalog_en().has_entry(code, zh)
}

/// 取当前语言的文案。
/// - 中文：优先从 zh 目录取 (code, zh)，找不到回退传入的 zh 模板。
/// - 英文：从 en 目录取 (code, zh)，找不到回退传入的 zh 模板。
/// 再由 `expand()` 展开 `{0}` `{1}` 占位符。
pub fn tr(lang: Lang, code: &str, zh: &str, args: &[&dyn Display]) -> String {
    let cat = match lang {
        Lang::Zh => catalog_zh(),
        Lang::En => catalog_en(),
    };
    let tpl = cat.lookup(code, zh).unwrap_or_else(|| zh.to_string());
    expand(&tpl, args)
}
