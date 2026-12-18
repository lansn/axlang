//! 符号索引（Phase 1）。
//!
//! 基于 `SemanticCache` 提供符号定义查询，为 go-to-definition / hover 奠定基础。
//! 后续阶段可扩展为：按源码位置（行/列）解析符号、引用位置索引、补全候选。

use crate::lsp::cache::{SemanticCache, SymbolKind};

/// 符号查询结果。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SymbolLocation {
    pub path: String,
    pub line: u32,
    pub col: u32,
}

/// 符号索引视图（只读，基于缓存快照）。
pub struct SymbolIndex<'a> {
    cache: &'a SemanticCache,
}

impl<'a> SymbolIndex<'a> {
    pub fn new(cache: &'a SemanticCache) -> Self {
        Self { cache }
    }

    /// 按符号全名查找定义位置（如 `foo`、`std__string__compare`）。
    pub fn find_definition(&self, name: &str) -> Option<SymbolLocation> {
        self.cache
            .find_symbol(name)
            .map(|def| SymbolLocation {
                path: def.path.clone(),
                line: def.line,
                col: def.col,
            })
    }

    /// 按符号名和种类查找定义。
    pub fn find_definition_by_kind(
        &self,
        name: &str,
        kind: SymbolKind,
    ) -> Option<SymbolLocation> {
        self.cache
            .find_symbol(name)
            .filter(|def| def.kind == kind)
            .map(|def| SymbolLocation {
                path: def.path.clone(),
                line: def.line,
                col: def.col,
            })
    }

    /// 列出所有已知符号名称。
    pub fn list_symbols(&self) -> Vec<String> {
        // 从 cache 中提取所有符号名。由于 SymbolIndex 只持有 &SemanticCache，
        // 而 SemanticCache 暂不暴露符号名列表，这里通过克隆方式实现。
        // 后续可在 SemanticCache 增加 symbols_keys() 方法避免克隆。
        let mut names: Vec<String> = Vec::new();
        // 遍历所有文件缓存收集符号名
        for path in self.cache.files() {
            if let Some(fc) = self.cache.get(&path) {
                for sym in &fc.symbols {
                    names.push(sym.name.clone());
                }
            }
        }
        names.sort();
        names.dedup();
        names
    }

    /// 按种类过滤符号列表。
    pub fn list_symbols_by_kind(&self, kind: SymbolKind) -> Vec<(String, SymbolLocation)> {
        let mut result: Vec<(String, SymbolLocation)> = Vec::new();
        for path in self.cache.files() {
            if let Some(fc) = self.cache.get(&path) {
                for sym in &fc.symbols {
                    if sym.kind == kind {
                        result.push((
                            sym.name.clone(),
                            SymbolLocation {
                                path: sym.path.clone(),
                                line: sym.line,
                                col: sym.col,
                            },
                        ));
                    }
                }
            }
        }
        result.sort_by(|a, b| a.0.cmp(&b.0));
        result
    }

    /// 查找符号在所有缓存文件中的出现位置（用于 rename 的引用定位）。
    /// 通过在源码文本中按标识符边界匹配符号名来定位。
    pub fn find_references(&self, name: &str) -> Vec<SymbolLocation> {
        let mut result: Vec<SymbolLocation> = Vec::new();
        for path in self.cache.files() {
            if let Some(fc) = self.cache.get(&path) {
                let lines: Vec<&str> = fc.source.split('\n').collect();
                for (line_idx, line_text) in lines.iter().enumerate() {
                    let mut char_idx = 0;
                    while char_idx < line_text.len() {
                        // 跳过非标识符字符
                        if !is_ident_char(line_text[char_idx..].chars().next().unwrap_or('\0')) {
                            char_idx += 1;
                            continue;
                        }
                        // 提取完整标识符
                        let mut start = char_idx;
                        let mut end = char_idx;
                        while end < line_text.len() {
                            let ch = line_text[end..].chars().next().unwrap();
                            if is_ident_char(ch) {
                                end += ch.len_utf8();
                            } else {
                                break;
                            }
                        }
                        let ident = &line_text[start..end];
                        if ident == name {
                            result.push(SymbolLocation {
                                path: path.clone(),
                                line: (line_idx + 1) as u32,
                                col: (start + 1) as u32,
                            });
                        }
                        char_idx = end;
                    }
                }
            }
        }
        result.sort_by(|a, b| a.path.cmp(&b.path).then(a.line.cmp(&b.line)).then(a.col.cmp(&b.col)));
        result
    }
}

/// 判断字符是否为标识符字符。
fn is_ident_char(ch: char) -> bool {
    ch.is_alphanumeric() || ch == '_'
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lsp::cache::SymbolDef;

    #[test]
    fn test_symbol_index_list() {
        // 需要一个 SemanticCache 实例，这里仅验证结构编译通过
        let cache = SemanticCache::new();
        let index = SymbolIndex::new(&cache);
        assert!(index.list_symbols().is_empty());
        assert!(index.find_definition("foo").is_none());
    }
}
