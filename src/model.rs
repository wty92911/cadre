//! 核心数据模型：配置（config.toml）、计划（plan.md）、切片证据（*.evidence.json）与路径规则。

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

pub const CADRE_DIR: &str = ".cadre";

/// `.cadre/config.toml`：仓库级默认配置（缺省文件也可运行）。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub base: String,
    pub branch_prefix: String,
    pub verify: String,
    pub hotspots: Vec<String>,
    pub ignore: Vec<String>,
    pub verify_paths: Vec<String>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            base: "main".into(),
            branch_prefix: "cadre".into(),
            verify: "cargo test".into(),
            hotspots: Vec::new(),
            ignore: vec![
                "Cargo.lock".into(),
                "package-lock.json".into(),
                "pnpm-lock.yaml".into(),
                "yarn.lock".into(),
            ],
            verify_paths: vec![
                "tests/".into(),
                ".github/".into(),
                "cantus.toml".into(),
                "Makefile".into(),
                "justfile".into(),
            ],
        }
    }
}

impl Config {
    pub fn load(repo: &Path) -> Result<Self> {
        let p = repo.join(CADRE_DIR).join("config.toml");
        if !p.exists() {
            return Ok(Self::default());
        }
        let raw =
            std::fs::read_to_string(&p).with_context(|| format!("无法读取 {}", p.display()))?;
        toml::from_str(&raw).with_context(|| format!("解析 {} 失败", p.display()))
    }
}

/// 切片模型档位：`fast`（轻量快速）/ `standard`（主力）/ `heavy`（高推理）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModelTier {
    Fast,
    #[default]
    Standard,
    Heavy,
}

impl ModelTier {
    pub fn as_str(self) -> &'static str {
        match self {
            ModelTier::Fast => "fast",
            ModelTier::Standard => "standard",
            ModelTier::Heavy => "heavy",
        }
    }
}

/// `.cadre/work/<slug>/plan.md` 的 TOML frontmatter。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlanFrontmatter {
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub base: Option<String>,
    #[serde(default)]
    pub branch_prefix: Option<String>,
    #[serde(default)]
    pub verify: Option<String>,
    #[serde(default, rename = "slice")]
    pub slices: Vec<SliceSpec>,
}

/// 单个并行/串行工作切片声明。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SliceSpec {
    pub id: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub writes: Vec<String>,
    #[serde(default)]
    pub needs: Vec<String>,
    #[serde(default)]
    pub risk: String,
    #[serde(default)]
    pub tier: ModelTier,
    /// 是否要求独立只读复核（与 `tier` 脱钩，按业务后果决定）。
    #[serde(default)]
    pub review: bool,
    #[serde(default)]
    pub verify: Option<String>,
    #[serde(default)]
    pub branch: Option<String>,
}

/// 解析后的完整计划。
#[derive(Debug, Clone)]
pub struct Plan {
    pub slug: String,
    pub title: String,
    pub base: String,
    pub branch_prefix: String,
    pub default_verify: String,
    pub slices: Vec<SliceSpec>,
    pub body: String,
}

impl Plan {
    pub fn load(repo: &Path, slug: &str, cfg: &Config) -> Result<Self> {
        let path = repo.join(CADRE_DIR).join("work").join(slug).join("plan.md");
        let raw = std::fs::read_to_string(&path)
            .with_context(|| format!("找不到计划文件 {}", path.display()))?;
        parse_plan(slug, &path, &raw, cfg)
    }

    pub fn branch_for(&self, slice: &SliceSpec) -> String {
        if let Some(b) = &slice.branch
            && !b.trim().is_empty()
        {
            return b.trim().to_string();
        }
        format!("{}/{}/{}", self.branch_prefix, self.slug, slice.id)
    }

    pub fn verify_for(&self, slice: &SliceSpec) -> String {
        slice
            .verify
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| self.default_verify.clone())
    }

    pub fn slice(&self, id: &str) -> Option<&SliceSpec> {
        self.slices.iter().find(|s| s.id == id)
    }

    pub fn slice_doc_rel(&self, slice_id: &str) -> String {
        format!("{CADRE_DIR}/work/{}/slices/{slice_id}.md", self.slug)
    }

    pub fn slice_evidence_rel(&self, slice_id: &str) -> String {
        format!(
            "{CADRE_DIR}/work/{}/slices/{slice_id}.evidence.json",
            self.slug
        )
    }

    pub fn main_evidence_rel(&self) -> String {
        format!("{CADRE_DIR}/work/{}/slices/_main.evidence.json", self.slug)
    }
}

/// 列出 `.cadre/work/` 下所有活跃计划的 slug（按字母排序）。
pub fn list_work_slugs(repo: &Path) -> Result<Vec<String>> {
    let dir = repo.join(CADRE_DIR).join("work");
    if !dir.exists() {
        return Ok(Vec::new());
    }
    let mut slugs = Vec::new();
    for entry in std::fs::read_dir(&dir)? {
        let entry = entry?;
        let p = entry.path();
        if p.is_dir()
            && p.join("plan.md").exists()
            && let Some(name) = p.file_name().and_then(|s| s.to_str())
        {
            slugs.push(name.to_string());
        }
    }
    slugs.sort();
    Ok(slugs)
}

/// 解析 `+++` 包裹的 TOML frontmatter + Markdown 正文。
pub fn parse_plan(slug: &str, path: &Path, raw: &str, cfg: &Config) -> Result<Plan> {
    let trimmed = raw.trim_start_matches('\u{feff}');
    let rest = trimmed
        .strip_prefix("+++\n")
        .or_else(|| trimmed.strip_prefix("+++\r\n"))
        .with_context(|| {
            format!(
                "{} 必须以 `+++` 开头的 TOML frontmatter 声明切片",
                path.display()
            )
        })?;
    let (fm_str, body) = rest
        .split_once("\n+++\n")
        .or_else(|| rest.split_once("\r\n+++\r\n"))
        .or_else(|| rest.split_once("\n+++"))
        .with_context(|| format!("{} 缺少收尾的 `+++` 分隔行", path.display()))?;
    let fm: PlanFrontmatter = toml::from_str(fm_str)
        .with_context(|| format!("解析 {} 的 frontmatter 失败", path.display()))?;
    let title = if fm.title.trim().is_empty() {
        slug.to_string()
    } else {
        fm.title.trim().to_string()
    };
    let base = fm
        .base
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| cfg.base.clone());
    let branch_prefix = fm
        .branch_prefix
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| cfg.branch_prefix.clone());
    let default_verify = fm
        .verify
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| cfg.verify.clone());
    Ok(Plan {
        slug: slug.to_string(),
        title,
        base,
        branch_prefix,
        default_verify,
        slices: fm.slices,
        body: body.trim().to_string(),
    })
}

/// `.cadre/work/<slug>/slices/<slice>.evidence.json`：由 `cadre done` 生成并覆盖写。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Evidence {
    pub slice: String,
    pub work: String,
    pub commit: String,
    /// 去掉 `.cadre/` 后的代码树内容指纹（BLAKE3 hex）。
    pub code_tree_hash: String,
    pub command: String,
    pub exit_code: i32,
    pub passed: bool,
    pub duration_ms: u64,
    /// `local`（执行者本机验收）| `review`（独立只读复核通过）| `ci`
    pub trust: String,
    pub recorded_at: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reviewer: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review_note: Option<String>,
    #[serde(default)]
    pub touched_verify_paths: Vec<String>,
    #[serde(default)]
    pub out_of_scope: Vec<String>,
}

/// 校验 slug / slice id：小写字母、数字、`-`、`_`，且不以 `-` 或 `_` 开头。
pub fn validate_id(id: &str) -> Result<()> {
    let ok = !id.is_empty()
        && id.len() <= 64
        && id
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
        && id
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_');
    if !ok {
        bail!("标识 `{id}` 不合法：只能使用小写字母、数字、`-` 或 `_`，且以字母或数字开头");
    }
    Ok(())
}

/// 规范化仓内相对路径：去掉 `./`、多余 `/` 与反斜杠。保留路径语义（不做磁盘访问）。
pub fn norm_path(raw: &str) -> String {
    let s = raw.trim().replace('\\', "/");
    let s = s.trim_start_matches("./");
    let trailing = s.ends_with('/');
    let parts: Vec<&str> = s
        .split('/')
        .filter(|p| !p.is_empty() && *p != ".")
        .collect();
    let mut joined = parts.join("/");
    if trailing && !joined.is_empty() {
        joined.push('/');
    }
    joined
}

/// 判断一个仓内文件路径 `file` 是否落在声明的 `scope`（文件或目录前缀）内。
pub fn path_matches(file: &str, scope: &str) -> bool {
    let f = norm_path(file);
    let f = f.trim_end_matches('/');
    let s = norm_path(scope);
    let s_clean = s.trim_end_matches('/');
    if s_clean.is_empty() || f.is_empty() {
        return false;
    }
    if f == s_clean {
        return true;
    }
    f.starts_with(&format!("{s_clean}/"))
}

/// 判断两条路径声明是否存在交集（相等或互为目录前缀）。
pub fn paths_overlap(a: &str, b: &str) -> bool {
    let a = norm_path(a);
    let b = norm_path(b);
    let a = a.trim_end_matches('/');
    let b = b.trim_end_matches('/');
    if a.is_empty() || b.is_empty() {
        return false;
    }
    a == b || a.starts_with(&format!("{b}/")) || b.starts_with(&format!("{a}/"))
}

/// 判断两个切片是否存在传递依赖关系（任一方向可达即视为串行，不构成并行冲突）。
pub fn has_dependency_order(slices: &[SliceSpec], a: &str, b: &str) -> bool {
    let map: BTreeMap<&str, &[String]> = slices
        .iter()
        .map(|s| (s.id.as_str(), s.needs.as_slice()))
        .collect();
    reaches(&map, a, b) || reaches(&map, b, a)
}

fn reaches(map: &BTreeMap<&str, &[String]>, start: &str, target: &str) -> bool {
    let mut seen = BTreeSet::new();
    let mut stack = vec![start];
    while let Some(cur) = stack.pop() {
        if let Some(deps) = map.get(cur) {
            for dep in *deps {
                if dep == target {
                    return true;
                }
                if seen.insert(dep.as_str()) {
                    stack.push(dep.as_str());
                }
            }
        }
    }
    false
}

/// 检测切片依赖图是否存在环；有环时返回环上相关节点名。
pub fn find_cycle(slices: &[SliceSpec]) -> Option<Vec<String>> {
    let map: BTreeMap<&str, &[String]> = slices
        .iter()
        .map(|s| (s.id.as_str(), s.needs.as_slice()))
        .collect();
    // 0 = 未访，1 = 栈中，2 = 完成
    let mut state: BTreeMap<&str, u8> = BTreeMap::new();
    let mut path: Vec<&str> = Vec::new();
    for s in slices {
        if *state.get(s.id.as_str()).unwrap_or(&0) == 0
            && let Some(cycle) = dfs_cycle(s.id.as_str(), &map, &mut state, &mut path)
        {
            return Some(cycle);
        }
    }
    None
}

fn dfs_cycle<'a>(
    node: &'a str,
    map: &BTreeMap<&'a str, &'a [String]>,
    state: &mut BTreeMap<&'a str, u8>,
    path: &mut Vec<&'a str>,
) -> Option<Vec<String>> {
    state.insert(node, 1);
    path.push(node);
    if let Some(deps) = map.get(node) {
        for dep in *deps {
            let d = dep.as_str();
            match *state.get(d).unwrap_or(&0) {
                1 => {
                    let pos = path.iter().position(|x| *x == d).unwrap_or(0);
                    let mut c: Vec<String> = path[pos..].iter().map(|s| (*s).to_string()).collect();
                    c.push(d.to_string());
                    return Some(c);
                }
                0 => {
                    if let Some(c) = dfs_cycle(d, map, state, path) {
                        return Some(c);
                    }
                }
                _ => {}
            }
        }
    }
    path.pop();
    state.insert(node, 2);
    None
}

/// 切片是否命中仓库配置的忽略路径或 `.cadre/` 本身。
pub fn is_ignored_path(file: &str, cfg: &Config) -> bool {
    let f = norm_path(file);
    if f == CADRE_DIR || f.starts_with(&format!("{CADRE_DIR}/")) {
        return true;
    }
    cfg.ignore.iter().any(|ig| path_matches(&f, ig))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn path_matching_respects_segment_boundaries() {
        assert!(path_matches("src/core/a.rs", "src/core/"));
        assert!(path_matches("src/core/a.rs", "src/core"));
        assert!(path_matches("Cargo.toml", "./Cargo.toml"));
        assert!(!path_matches("src/core2/a.rs", "src/core"));
        assert!(!path_matches("src/lib.rs", "src/lib"));

        assert!(paths_overlap("src/core/", "src/core/mod.rs"));
        assert!(paths_overlap("src/a.rs", "src/a.rs"));
        assert!(!paths_overlap("src/core", "src/core2"));
    }

    #[test]
    fn cycle_detection_finds_loop_and_accepts_dag() {
        let dag = vec![
            SliceSpec {
                id: "a".into(),
                title: "".into(),
                writes: vec!["src/a.rs".into()],
                needs: vec![],
                risk: "r".into(),
                tier: ModelTier::Standard,
                review: false,
                verify: None,
                branch: None,
            },
            SliceSpec {
                id: "b".into(),
                title: "".into(),
                writes: vec!["src/b.rs".into()],
                needs: vec!["a".into()],
                risk: "r".into(),
                tier: ModelTier::Standard,
                review: false,
                verify: None,
                branch: None,
            },
        ];
        assert!(find_cycle(&dag).is_none());
        assert!(has_dependency_order(&dag, "a", "b"));

        let mut cyc = dag;
        cyc[0].needs.push("b".into());
        assert!(find_cycle(&cyc).is_some());
    }
}
