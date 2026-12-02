use anyhow::Result;
use serde::{Deserialize, Serialize};

const MAX_EXCERPT_CHARS: usize = 4_000;
const SKIP_PATTERNS: &[&str] = &[
    "*.lock",
    "package-lock.json",
    "yarn.lock",
    "pnpm-lock.yaml",
    "*.min.js",
    "*.min.css",
    "dist/*",
    "*/dist/*",
    "*.pb.go",
    "*.generated.*",
    "*.snap",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum LineSide {
    Old,
    #[default]
    New,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiffLineKind {
    Addition,
    Deletion,
    Context,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffLine {
    pub kind: DiffLineKind,
    pub old_line: Option<u32>,
    pub new_line: Option<u32>,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hunk {
    pub id: String,
    pub path: String,
    pub header: String,
    pub patch: String,
    pub old_start: u32,
    pub new_start: u32,
    #[serde(skip)]
    pub lines: Vec<DiffLine>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExcludedFile {
    pub path: String,
    pub reason: String,
}

impl ExcludedFile {
    pub fn is_parse_failure(&self) -> bool {
        self.reason.starts_with("invalid_") || self.reason.starts_with("parse_error")
    }
}

#[derive(Debug, Clone, Default)]
pub struct HunkSet {
    pub hunks: Vec<Hunk>,
    pub files: Vec<String>,
    pub excluded_files: Vec<ExcludedFile>,
}

impl HunkSet {
    pub fn parse(diff: &str) -> Self {
        let mut set = Self::default();
        for (path, chunk) in crate::diffview::split_files(diff) {
            if path_skipped(&path) {
                set.excluded_files.push(ExcludedFile {
                    path,
                    reason: "lock_or_generated".into(),
                });
                continue;
            }
            let (file_header, blocks) = split_hunks(&chunk);
            if blocks.is_empty() {
                set.excluded_files.push(ExcludedFile {
                    path,
                    reason: "no_text_hunk".into(),
                });
                continue;
            }
            let mut file_has_hunks = false;
            for (header, body) in blocks {
                let Some((old_start, new_start)) = parse_hunk_header(&header) else {
                    set.excluded_files.push(ExcludedFile {
                        path: path.clone(),
                        reason: format!("invalid_hunk_header: {}", header.trim()),
                    });
                    continue;
                };
                let id = format!("h{:04}", set.hunks.len() + 1);
                let lines = parse_hunk_lines(&body, old_start, new_start);
                set.hunks.push(Hunk {
                    id,
                    path: path.clone(),
                    patch: format!("{file_header}{body}"),
                    header,
                    old_start,
                    new_start,
                    lines,
                });
                file_has_hunks = true;
            }
            if file_has_hunks {
                set.files.push(path);
            }
        }
        set
    }

    pub fn get(&self, id: &str) -> Option<&Hunk> {
        self.hunks.iter().find(|hunk| hunk.id == id)
    }

    pub fn contains(&self, id: &str) -> bool {
        self.get(id).is_some()
    }

    pub fn all_ids(&self) -> Vec<String> {
        self.hunks.iter().map(|hunk| hunk.id.clone()).collect()
    }

    /// 只接受快照中真实存在的 hunk 与行号；路径和摘录始终由本地回填。
    pub fn backfill_citation(
        &self,
        hunk_id: &str,
        claimed_path: Option<&str>,
        side: LineSide,
        start_line: u32,
        end_line: u32,
    ) -> Result<SourceCitation> {
        anyhow::ensure!(start_line >= 1, "引用行号必须 >= 1");
        anyhow::ensure!(end_line >= start_line, "引用结束行必须 >= 开始行");
        let hunk = self
            .get(hunk_id)
            .ok_or_else(|| anyhow::anyhow!("未知 hunk: {hunk_id}"))?;
        if let Some(path) = claimed_path {
            anyhow::ensure!(path == hunk.path, "引用路径与 hunk 不一致: {path}");
        }
        let selected = hunk
            .lines
            .iter()
            .filter(|line| match side {
                LineSide::Old => line.old_line.is_some(),
                LineSide::New => line.new_line.is_some(),
            })
            .collect::<Vec<_>>();
        let first = selected
            .first()
            .and_then(|line| line_number(line, side))
            .ok_or_else(|| anyhow::anyhow!("hunk {hunk_id} 没有 {} 侧行", side_name(side)))?;
        let last = selected
            .last()
            .and_then(|line| line_number(line, side))
            .ok_or_else(|| anyhow::anyhow!("hunk {hunk_id} 没有有效的行号"))?;
        anyhow::ensure!(
            start_line >= first && end_line <= last,
            "引用 {start_line}-{end_line} 超出 hunk {hunk_id} 的真实范围 {first}-{last}"
        );
        let mut excerpts = Vec::new();
        for number in start_line..=end_line {
            let line = selected
                .iter()
                .find(|line| line_number(line, side) == Some(number))
                .ok_or_else(|| anyhow::anyhow!("hunk {hunk_id} 不存在行 {number}"))?;
            excerpts.push(format!("{number} | {}", line.text));
        }
        let excerpt = excerpts
            .join("\n")
            .chars()
            .take(MAX_EXCERPT_CHARS)
            .collect();
        Ok(SourceCitation {
            hunk_id: hunk.id.clone(),
            path: hunk.path.clone(),
            side,
            start_line,
            end_line,
            excerpt,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceCitation {
    pub hunk_id: String,
    pub path: String,
    pub side: LineSide,
    pub start_line: u32,
    pub end_line: u32,
    pub excerpt: String,
}

fn line_number(line: &DiffLine, side: LineSide) -> Option<u32> {
    match side {
        LineSide::Old => line.old_line,
        LineSide::New => line.new_line,
    }
}

fn side_name(side: LineSide) -> &'static str {
    match side {
        LineSide::Old => "old",
        LineSide::New => "new",
    }
}

fn split_hunks(chunk: &str) -> (String, Vec<(String, String)>) {
    let mut file_header = String::new();
    let mut blocks: Vec<(String, String)> = Vec::new();
    for line in chunk.split_inclusive('\n') {
        if line.starts_with("@@") {
            blocks.push((line.to_string(), line.to_string()));
        } else if let Some((_, body)) = blocks.last_mut() {
            body.push_str(line);
        } else {
            file_header.push_str(line);
        }
    }
    (file_header, blocks)
}

fn parse_hunk_header(header: &str) -> Option<(u32, u32)> {
    let inner = header.strip_prefix("@@")?.split_once("@@")?.0;
    let mut old_start = None;
    let mut new_start = None;
    for token in inner.split_whitespace() {
        if let Some(value) = token.strip_prefix('-') {
            old_start = value.split(',').next()?.parse().ok();
        } else if let Some(value) = token.strip_prefix('+') {
            new_start = value.split(',').next()?.parse().ok();
        }
    }
    Some((old_start?, new_start?))
}

fn parse_hunk_lines(body: &str, old_start: u32, new_start: u32) -> Vec<DiffLine> {
    let mut old_line = old_start;
    let mut new_line = new_start;
    let mut lines = Vec::new();
    for text in body.lines().skip(1) {
        if text.starts_with("\\ No newline") {
            continue;
        }
        let (kind, old, new) = if let Some(_) = text.strip_prefix('+') {
            let line = (DiffLineKind::Addition, None, Some(new_line));
            new_line = new_line.saturating_add(1);
            line
        } else if let Some(_) = text.strip_prefix('-') {
            let line = (DiffLineKind::Deletion, Some(old_line), None);
            old_line = old_line.saturating_add(1);
            line
        } else {
            let line = (DiffLineKind::Context, Some(old_line), Some(new_line));
            old_line = old_line.saturating_add(1);
            new_line = new_line.saturating_add(1);
            line
        };
        lines.push(DiffLine {
            kind,
            old_line: old,
            new_line: new,
            text: text.to_string(),
        });
    }
    lines
}

fn fnmatch(name: &str, pattern: &str) -> bool {
    fn rec(n: &[char], p: &[char]) -> bool {
        match p.first() {
            None => n.is_empty(),
            Some('*') => (0..=n.len()).any(|i| rec(&n[i..], &p[1..])),
            Some('?') => !n.is_empty() && rec(&n[1..], &p[1..]),
            Some(c) => !n.is_empty() && n[0] == *c && rec(&n[1..], &p[1..]),
        }
    }
    let n: Vec<char> = name.chars().collect();
    let p: Vec<char> = pattern.chars().collect();
    rec(&n, &p)
}

pub(crate) fn path_skipped(path: &str) -> bool {
    let base = path.rsplit('/').next().unwrap_or(path);
    SKIP_PATTERNS
        .iter()
        .any(|pattern| fnmatch(path, pattern) || fnmatch(base, pattern))
}

#[cfg(test)]
mod tests {
    use super::*;

    const DIFF: &str = "diff --git a/src/a.rs b/src/a.rs\nindex 111..222 100644\n--- a/src/a.rs\n+++ b/src/a.rs\n@@ -1,2 +1,3 @@\n fn a() {}\n-old();\n+new();\n+later();\n fn c() {}\n";

    #[test]
    fn parses_real_old_and_new_lines() {
        let set = HunkSet::parse(DIFF);
        assert_eq!(set.hunks.len(), 1);
        let hunk = &set.hunks[0];
        assert_eq!(hunk.id, "h0001");
        let new = set
            .backfill_citation("h0001", Some("src/a.rs"), LineSide::New, 2, 3)
            .unwrap();
        assert!(new.excerpt.contains("+new();"));
        assert!(new.excerpt.contains("+later();"));
        let old = set
            .backfill_citation("h0001", None, LineSide::Old, 2, 2)
            .unwrap();
        assert!(old.excerpt.contains("-old();"));
    }

    #[test]
    fn rejects_forged_hunk_path_and_lines() {
        let set = HunkSet::parse(DIFF);
        assert!(
            set.backfill_citation("h9999", None, LineSide::New, 2, 2)
                .is_err()
        );
        assert!(
            set.backfill_citation("h0001", Some("src/other.rs"), LineSide::New, 2, 2)
                .is_err()
        );
        assert!(
            set.backfill_citation("h0001", None, LineSide::New, 2, 99)
                .is_err()
        );
        assert!(
            set.backfill_citation("h0001", None, LineSide::New, 2, 2)
                .unwrap()
                .path
                == "src/a.rs"
        );
    }

    #[test]
    fn excludes_lock_and_binary_files_explicitly() {
        let set = HunkSet::parse(
            "diff --git a/yarn.lock b/yarn.lock\n--- a/yarn.lock\n+++ b/yarn.lock\n@@ -1 +1 @@\n-a\n+b\ndiff --git a/image.png b/image.png\nBinary files differ\n",
        );
        assert!(set.hunks.is_empty());
        assert_eq!(set.excluded_files.len(), 2);
    }
}
