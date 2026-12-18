//! SemVer 语义版本解析与范围匹配（纯 Rust 标准库，无第三方依赖）。
//!
//! 支持的版本要求格式：
//!   - `1.2.3`        精确匹配
//!   - `^1.2.3`       >=1.2.3 且 <2.0.0（major=0 时语义见 SemVer 规范）
//!   - `~1.2.3`       >=1.2.3 且 <1.3.0
//!   - `>=1.0.0`      大于等于
//!   - `>1.0.0`       大于
//!   - `<=2.0.0`      小于等于
//!   - `<2.0.0`       小于
//!   - `1.x` / `1.*`  >=1.0.0 且 <2.0.0（通配符）
//!   - `""`           任意版本
//!
//! 版本比较忽略预发布标签与构建元数据（axlang 当前不处理预发布）。

use std::cmp::Ordering;

/// 语义版本 MAJOR.MINOR.PATCH
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SemVer {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
}

impl SemVer {
    /// 解析 `MAJOR.MINOR.PATCH` 字符串，允许前缀 `v`。
    pub fn parse(s: &str) -> Result<Self, String> {
        let s = s.trim().strip_prefix('v').unwrap_or(s);
        let parts: Vec<&str> = s.split('.').collect();
        if parts.len() < 3 {
            return Err(format!(
                "无效的 SemVer 版本 `{s}`：期望 MAJOR.MINOR.PATCH 格式"
            ));
        }
        let major = parts[0]
            .parse::<u64>()
            .map_err(|e| format!("无效的 major 版本 `{}`：{}", parts[0], e))?;
        let minor = parts[1]
            .parse::<u64>()
            .map_err(|e| format!("无效的 minor 版本 `{}`：{}", parts[1], e))?;
        // patch 可能带预发布后缀，如 1.2.3-alpha，取前半部分
        let patch_str = parts[2].split('-').next().unwrap_or(parts[2]);
        let patch = patch_str
            .parse::<u64>()
            .map_err(|e| format!("无效的 patch 版本 `{}`：{}", patch_str, e))?;
        Ok(SemVer {
            major,
            minor,
            patch,
        })
    }

    pub fn cmp(&self, other: &SemVer) -> Ordering {
        self.major
            .cmp(&other.major)
            .then(self.minor.cmp(&other.minor))
            .then(self.patch.cmp(&other.patch))
    }
}

impl PartialOrd for SemVer {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for SemVer {
    fn cmp(&self, other: &Self) -> Ordering {
        self.cmp(other)
    }
}

impl std::fmt::Display for SemVer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

/// 单个版本条件。
#[derive(Debug, Clone)]
pub enum VersionCond {
    Exact(SemVer),      // 1.2.3
    Caret(SemVer),      // ^1.2.3
    Tilde(SemVer),      // ~1.2.3
    Gte(SemVer),        // >=1.0.0
    Gt(SemVer),         // >1.0.0
    Lte(SemVer),        // <=2.0.0
    Lt(SemVer),         // <2.0.0
    Wildcard(SemVer),   // 1.x / 1.*
    Any,                // 空，任意版本
}

impl VersionCond {
    pub fn satisfies(&self, version: &SemVer) -> bool {
        match self {
            VersionCond::Exact(req) => version == req,
            VersionCond::Caret(req) => {
                // ^1.2.3 => >=1.2.3, <2.0.0
                // ^0.2.3 => >=0.2.3, <0.3.0
                // ^0.0.3 => >=0.0.3, <0.0.4
                if version.cmp(req) == Ordering::Less {
                    return false;
                }
                let upper = if req.major == 0 && req.minor == 0 {
                    SemVer {
                        major: 0,
                        minor: 0,
                        patch: req.patch + 1,
                    }
                } else if req.major == 0 {
                    SemVer {
                        major: 0,
                        minor: req.minor + 1,
                        patch: 0,
                    }
                } else {
                    SemVer {
                        major: req.major + 1,
                        minor: 0,
                        patch: 0,
                    }
                };
                version.cmp(&upper) == Ordering::Less
            }
            VersionCond::Tilde(req) => {
                // ~1.2.3 => >=1.2.3, <1.3.0
                // ~1.2 => >=1.2.0, <1.3.0
                // ~1 => >=1.0.0, <2.0.0
                // ~0.2.3 => >=0.2.3, <0.3.0
                // ~0.0.3 => >=0.0.3, <0.0.4
                if version.cmp(req) == Ordering::Less {
                    return false;
                }
                let upper = if req.major == 0 && req.minor == 0 {
                    SemVer {
                        major: 0,
                        minor: 0,
                        patch: req.patch + 1,
                    }
                } else if req.major == 0 {
                    SemVer {
                        major: 0,
                        minor: req.minor + 1,
                        patch: 0,
                    }
                } else {
                    SemVer {
                        major: req.major,
                        minor: req.minor + 1,
                        patch: 0,
                    }
                };
                version.cmp(&upper) == Ordering::Less
            }
            VersionCond::Gte(req) => version.cmp(req) != Ordering::Less,
            VersionCond::Gt(req) => version.cmp(req) == Ordering::Greater,
            VersionCond::Lte(req) => version.cmp(req) != Ordering::Greater,
            VersionCond::Lt(req) => version.cmp(req) == Ordering::Less,
            VersionCond::Wildcard(req) => {
                // 1.x => >=1.0.0, <2.0.0
                // 1.2.x => >=1.2.0, <1.3.0
                if version.major != req.major {
                    return false;
                }
                if version.cmp(req) == Ordering::Less {
                    return false;
                }
                let upper = SemVer {
                    major: req.major,
                    minor: req.minor + 1,
                    patch: 0,
                };
                version.cmp(&upper) == Ordering::Less
            }
            VersionCond::Any => true,
        }
    }

    /// 返回该条件允许的最小版本（下界），用于 Max Version Selection。
    /// 上界条件（Lte/Lt/Caret/Tilde/Wildcard 的上限）不贡献下界。
    pub fn min_version(&self) -> Option<SemVer> {
        match self {
            VersionCond::Exact(v) => Some(v.clone()),
            VersionCond::Caret(v) => Some(v.clone()),
            VersionCond::Tilde(v) => Some(v.clone()),
            VersionCond::Gte(v) => Some(v.clone()),
            VersionCond::Gt(v) => Some(SemVer {
                major: v.major,
                minor: v.minor,
                patch: v.patch + 1,
            }),
            VersionCond::Lte(_) => None,
            VersionCond::Lt(_) => None,
            VersionCond::Wildcard(v) => Some(v.clone()),
            VersionCond::Any => None,
        }
    }

    /// 返回该条件允许的最大版本（上界，不含），用于兼容性检查。
    /// 下界条件不贡献上界。
    pub fn max_version(&self) -> Option<SemVer> {
        match self {
            VersionCond::Exact(v) => Some(v.clone()),
            VersionCond::Caret(v) => {
                let upper = if v.major == 0 && v.minor == 0 {
                    SemVer {
                        major: 0,
                        minor: 0,
                        patch: v.patch + 1,
                    }
                } else if v.major == 0 {
                    SemVer {
                        major: 0,
                        minor: v.minor + 1,
                        patch: 0,
                    }
                } else {
                    SemVer {
                        major: v.major + 1,
                        minor: 0,
                        patch: 0,
                    }
                };
                // 上界不含，返回 upper - 1 patch 作为近似最大
                Some(SemVer {
                    major: upper.major,
                    minor: upper.minor.saturating_sub(1),
                    patch: upper.patch.saturating_sub(1),
                })
            }
            VersionCond::Tilde(v) => {
                let upper = if v.major == 0 && v.minor == 0 {
                    SemVer {
                        major: 0,
                        minor: 0,
                        patch: v.patch + 1,
                    }
                } else if v.major == 0 {
                    SemVer {
                        major: 0,
                        minor: v.minor + 1,
                        patch: 0,
                    }
                } else {
                    SemVer {
                        major: v.major,
                        minor: v.minor + 1,
                        patch: 0,
                    }
                };
                Some(SemVer {
                    major: upper.major,
                    minor: upper.minor.saturating_sub(1),
                    patch: upper.patch.saturating_sub(1),
                })
            }
            VersionCond::Gte(_) => None,
            VersionCond::Gt(_) => None,
            VersionCond::Lte(v) => Some(v.clone()),
            VersionCond::Lt(v) => Some(SemVer {
                major: v.major,
                minor: v.minor,
                patch: v.patch.saturating_sub(1),
            }),
            VersionCond::Wildcard(v) => Some(SemVer {
                major: v.major,
                minor: v.minor + 1,
                patch: 0,
            }), // 近似
            VersionCond::Any => None,
        }
    }
}

/// 版本要求：一组条件，全部满足（AND 关系）。
/// 如 `>=1.0.0 <2.0.0` 会被解析为两个条件的 AND。
#[derive(Debug, Clone, Default)]
pub struct VersionReq {
    pub conditions: Vec<VersionCond>,
}

impl VersionReq {
    /// 解析版本要求字符串。空字符串表示任意版本。
    pub fn parse(s: &str) -> Result<Self, String> {
        let s = s.trim();
        if s.is_empty() {
            return Ok(VersionReq {
                conditions: vec![VersionCond::Any],
            });
        }

        // 通配符形式：1.x 或 1.*
        if s.ends_with(".x") || s.ends_with(".*") {
            let base = &s[..s.len() - 2];
            let ver = SemVer::parse(base)?;
            return Ok(VersionReq {
                conditions: vec![VersionCond::Wildcard(ver)],
            });
        }

        // 单个条件（带运算符前缀或精确版本）
        let cond = if let Some(rest) = s.strip_prefix('^') {
            VersionCond::Caret(SemVer::parse(rest)?)
        } else if let Some(rest) = s.strip_prefix('~') {
            VersionCond::Tilde(SemVer::parse(rest)?)
        } else if let Some(rest) = s.strip_prefix(">=") {
            VersionCond::Gte(SemVer::parse(rest)?)
        } else if let Some(rest) = s.strip_prefix("<=") {
            VersionCond::Lte(SemVer::parse(rest)?)
        } else if let Some(rest) = s.strip_prefix('>') {
            VersionCond::Gt(SemVer::parse(rest)?)
        } else if let Some(rest) = s.strip_prefix('<') {
            VersionCond::Lt(SemVer::parse(rest)?)
        } else {
            VersionCond::Exact(SemVer::parse(s)?)
        };

        Ok(VersionReq {
            conditions: vec![cond],
        })
    }

    /// 版本是否满足所有条件。
    pub fn satisfies(&self, version: &SemVer) -> bool {
        self.conditions.iter().all(|c| c.satisfies(version))
    }

    /// 返回满足所有条件的最小候选版本（所有条件下界的最大值）。
    pub fn min_version(&self) -> Option<SemVer> {
        self.conditions
            .iter()
            .filter_map(|c| c.min_version())
            .max()
    }

    /// 检查该版本要求是否与另一个要求兼容（存在至少一个版本同时满足两者）。
    /// 策略：取两个要求下界的最大值作为候选，检查是否同时满足两者。
    pub fn compatible_with(&self, other: &VersionReq) -> bool {
        let cand = match (self.min_version(), other.min_version()) {
            (Some(a), Some(b)) => Some(std::cmp::max(a, b)),
            (Some(a), None) => Some(a),
            (None, Some(b)) => Some(b),
            (None, None) => None,
        };
        match cand {
            Some(v) => self.satisfies(&v) && other.satisfies(&v),
            None => true, // 两者都是 Any，兼容
        }
    }
}

impl std::fmt::Display for VersionReq {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let parts: Vec<String> = self
            .conditions
            .iter()
            .map(|c| match c {
                VersionCond::Exact(v) => v.to_string(),
                VersionCond::Caret(v) => format!("^{v}"),
                VersionCond::Tilde(v) => format!("~{v}"),
                VersionCond::Gte(v) => format!(">={v}"),
                VersionCond::Gt(v) => format!(">{v}"),
                VersionCond::Lte(v) => format!("<={v}"),
                VersionCond::Lt(v) => format!("<{v}"),
                VersionCond::Wildcard(v) => format!("{v}.x"),
                VersionCond::Any => "*".to_string(),
            })
            .collect();
        write!(f, "{}", parts.join(" "))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(major: u64, minor: u64, patch: u64) -> SemVer {
        SemVer {
            major,
            minor,
            patch,
        }
    }

    #[test]
    fn test_parse_exact() {
        let req = VersionReq::parse("1.2.3").unwrap();
        assert!(req.satisfies(&v(1, 2, 3)));
        assert!(!req.satisfies(&v(1, 2, 4)));
    }

    #[test]
    fn test_caret() {
        let req = VersionReq::parse("^1.2.3").unwrap();
        assert!(req.satisfies(&v(1, 2, 3)));
        assert!(req.satisfies(&v(1, 5, 0)));
        assert!(!req.satisfies(&v(2, 0, 0)));
        assert!(!req.satisfies(&v(1, 2, 2)));

        // major=0：^0.2.3 => <0.3.0
        let req = VersionReq::parse("^0.2.3").unwrap();
        assert!(req.satisfies(&v(0, 2, 3)));
        assert!(req.satisfies(&v(0, 2, 9)));
        assert!(!req.satisfies(&v(0, 3, 0)));
    }

    #[test]
    fn test_tilde() {
        let req = VersionReq::parse("~1.2.3").unwrap();
        assert!(req.satisfies(&v(1, 2, 3)));
        assert!(req.satisfies(&v(1, 2, 9)));
        assert!(!req.satisfies(&v(1, 3, 0)));
    }

    #[test]
    fn test_comparators() {
        assert!(VersionReq::parse(">=1.0.0").unwrap().satisfies(&v(1, 0, 0)));
        assert!(!VersionReq::parse(">=1.0.0").unwrap().satisfies(&v(0, 9, 9)));
        assert!(VersionReq::parse("<2.0.0").unwrap().satisfies(&v(1, 9, 9)));
        assert!(!VersionReq::parse("<2.0.0").unwrap().satisfies(&v(2, 0, 0)));
    }

    #[test]
    fn test_wildcard() {
        let req = VersionReq::parse("1.x").unwrap();
        assert!(req.satisfies(&v(1, 0, 0)));
        assert!(req.satisfies(&v(1, 5, 3)));
        assert!(!req.satisfies(&v(2, 0, 0)));
    }

    #[test]
    fn test_compatible() {
        let a = VersionReq::parse("^1.2.3").unwrap();
        let b = VersionReq::parse(">=1.5.0").unwrap();
        assert!(a.compatible_with(&b)); // 1.5.0 满足两者

        let c = VersionReq::parse("^1.2.3").unwrap();
        let d = VersionReq::parse(">=2.0.0").unwrap();
        assert!(!c.compatible_with(&d)); // 冲突
    }

    #[test]
    fn test_min_version() {
        let req = VersionReq::parse("^1.2.3").unwrap();
        assert_eq!(req.min_version(), Some(v(1, 2, 3)));

        let req = VersionReq::parse(">=1.5.0").unwrap();
        assert_eq!(req.min_version(), Some(v(1, 5, 0)));
    }
}
