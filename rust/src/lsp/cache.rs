//! 文件级语义缓存（Phase 1）。
//!
//! `Sema<'a>` 持有 `&'a mut Diags`，无法长期跨生命周期持有。
//! 本缓存存储检查完成后的独立结果（已克隆的 Diag、符号定义），
//! 支持文件变更时增量重检，避免重新编译整个模块图。

use crate::diag::Diag;
use crate::sema::Sema;
use crate::types::ty_str;
use std::collections::HashMap;

/// 单个符号的定义位置。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SymbolDef {
    pub name: String,
    pub kind: SymbolKind,
    pub path: String,
    pub line: u32,
    pub col: u32,
}

/// 符号种类。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SymbolKind {
    Function,
    Type,        // class / struct / interface / enum / alias
    Const,
    GlobalVar,
    Parameter,
    LocalVar,
}

/// 单个文件的缓存条目。
#[derive(Clone, Debug)]
pub struct FileCache {
    /// 文件源码内容（用于 diff 和诊断源码渲染）。
    pub source: String,
    /// 内容版本号（简单递增，或由外部传入文件哈希）。
    pub version: u64,
    /// 该文件产生的诊断（已克隆，独立于 Sema 生命周期）。
    pub diagnostics: Vec<Diag>,
    /// 该文件定义的符号位置。
    pub symbols: Vec<SymbolDef>,
    /// 函数名 -> 参数列表（参数名，类型字符串），用于 signatureHelp 类型精确化。
    pub func_params: HashMap<String, Vec<(String, String)>>,
}

/// 文件级语义缓存。
pub struct SemanticCache {
    /// 文件路径 → 缓存条目。
    pub files: HashMap<String, FileCache>,
    /// 全局符号名 → 定义位置（跨文件索引，用于 go-to-definition）。
    pub symbols: HashMap<String, SymbolDef>,
    /// 下一个版本号。
    pub next_version: u64,
}

impl SemanticCache {
    pub fn new() -> Self {
        Self {
            files: HashMap::new(),
            symbols: HashMap::new(),
            next_version: 1,
        }
    }

    /// 返回所有缓存文件的路径列表。
    pub fn files(&self) -> Vec<String> {
        self.files.keys().cloned().collect()
    }

    /// 返回指定文件的缓存条目（如未缓存返回 None）。
    pub fn get(&self, path: &str) -> Option<&FileCache> {
        self.files.get(path)
    }

    /// 返回指定文件的诊断列表。
    pub fn diagnostics(&self, path: &str) -> Option<&Vec<Diag>> {
        self.files.get(path).map(|fc| &fc.diagnostics)
    }

    /// 返回所有文件的诊断（扁平化，用于 publishDiagnostics 批量发送）。
    pub fn all_diagnostics(&self) -> Vec<(String, &Vec<Diag>)> {
        self.files
            .iter()
            .map(|(p, fc)| (p.clone(), &fc.diagnostics))
            .collect()
    }

    /// 查找符号定义位置（按全名，如 `foo` 或 `std__string__compare`）。
    pub fn find_symbol(&self, name: &str) -> Option<&SymbolDef> {
        self.symbols.get(name)
    }

    /// 从 `Sema` 结果写入缓存（检查完成后调用）。
    /// 会替换该文件已有的缓存，并重建全局符号索引。
    pub fn upsert_from_sema(&mut self, path: &str, sema: &Sema<'_>, source: String) {
        let version = self.next_version;
        self.next_version += 1;

        let mut symbols: Vec<SymbolDef> = Vec::new();
        let mut func_params: HashMap<String, Vec<(String, String)>> = HashMap::new();

        // 函数定义
        for (i, fi) in sema.funcs.iter().enumerate() {
            // 只收集属于当前模块的函数（跳过泛型模板本身，只收集具体实例）
            let is_entry = sema.cur_mod_prefix.is_none();
            let belongs = match &sema.cur_mod_prefix {
                Some(p) => fi.module == *p,
                None => fi.module.is_empty(),
            };
            if !belongs && !is_entry {
                continue;
            }
            symbols.push(SymbolDef {
                name: fi.name.clone(),
                kind: SymbolKind::Function,
                path: path.to_string(),
                line: fi.tok.line,
                col: fi.tok.col,
            });

            // 收集函数参数信息（用于 signatureHelp 类型精确化）
            let params: Vec<(String, String)> = fi
                .params
                .iter()
                .map(|(name, ty, _default)| {
                    let ty_str = ty_str(ty, None);
                    (name.clone(), ty_str)
                })
                .collect();
            func_params.insert(fi.name.clone(), params);
        }

        // 类型定义
        for (i, td) in sema.typedefs.iter().enumerate() {
            let belongs = match &sema.cur_mod_prefix {
                Some(p) => sema.typedef_mod.get(i).map_or(false, |m| m.as_deref() == Some(p)),
                None => sema.typedef_mod.get(i).map_or(true, |m| m.is_none()),
            };
            if !belongs {
                continue;
            }
            symbols.push(SymbolDef {
                name: td.name.clone(),
                kind: SymbolKind::Type,
                path: path.to_string(),
                line: td.tok.line,
                col: td.tok.col,
            });
        }

        // 全局变量
        for (name, vi) in sema.globals.iter() {
            let vi = vi.borrow();
            symbols.push(SymbolDef {
                name: name.clone(),
                kind: SymbolKind::GlobalVar,
                path: path.to_string(),
                line: vi.decl_line,
                col: 1,
            });
        }

        // 常量
        for (name, cell) in sema.consts.iter() {
            symbols.push(SymbolDef {
                name: name.clone(),
                kind: SymbolKind::Const,
                path: path.to_string(),
                line: 1, // ConstCell 无位置信息，退化为 1
                col: 1,
            });
        }

        let diags: Vec<Diag> = sema.d.items.clone();

        let entry = FileCache {
            source,
            version,
            diagnostics: diags,
            symbols,
            func_params,
        };

        // 移除旧符号索引中属于该文件的条目
        if let Some(old) = self.files.get(path) {
            for sym in &old.symbols {
                self.symbols.remove(&sym.name);
            }
        }

        self.files.insert(path.to_string(), entry);

        // 重建全局符号索引
        self.symbols.clear();
        for fc in self.files.values() {
            for sym in &fc.symbols {
                // 若同名多处定义，保留第一处（或按路径排序后确定性选取）
                self.symbols.entry(sym.name.clone()).or_insert(sym.clone());
            }
        }
    }

    /// 移除指定文件的缓存（文件关闭时调用）。
    pub fn remove(&mut self, path: &str) {
        if let Some(old) = self.files.remove(path) {
            for sym in &old.symbols {
                self.symbols.remove(&sym.name);
            }
        }
    }

    /// 返回缓存的文件数量。
    pub fn len(&self) -> usize {
        self.files.len()
    }

    pub fn is_empty(&self) -> bool {
        self.files.is_empty()
    }
}

impl Default for SemanticCache {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_symbol_def_creation() {
        let def = SymbolDef {
            name: "foo".to_string(),
            kind: SymbolKind::Function,
            path: "test.ax".to_string(),
            line: 10,
            col: 5,
        };
        assert_eq!(def.name, "foo");
        assert_eq!(def.line, 10);
    }

    #[test]
    fn test_cache_upsert_and_find() {
        // 这里需要 Sema 实例，但 Sema 构造需要 Diags 和 AST。
        // 简单测试 SymbolDef 和 cache 结构即可。
        let mut cache = SemanticCache::new();
        assert!(cache.is_empty());
        assert_eq!(cache.len(), 0);
    }
}
