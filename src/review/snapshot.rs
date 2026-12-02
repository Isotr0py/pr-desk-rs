use anyhow::Result;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::github::{GitHub, PrSnapshot};

/// 一次评审唯一可使用的输入。后续专家与讨论只读取此对象，不再访问 GitHub。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReviewSnapshot {
    pub id: String,
    pub repo: String,
    pub number: i64,
    pub base_sha: String,
    pub head_sha: String,
    pub title: String,
    pub body: String,
    pub author: String,
    pub url: String,
    pub diff: String,
    pub captured_at: String,
    pub user_requirements: String,
    pub language: String,
}

impl ReviewSnapshot {
    pub fn freeze(
        raw: PrSnapshot,
        user_requirements: Option<&str>,
        language: &str,
    ) -> Result<Self> {
        anyhow::ensure!(!raw.repo.trim().is_empty(), "PR snapshot repo 为空");
        anyhow::ensure!(!raw.base_sha.trim().is_empty(), "PR snapshot base_sha 为空");
        anyhow::ensure!(!raw.head_sha.trim().is_empty(), "PR snapshot head_sha 为空");
        let id = snapshot_id(
            &raw.repo,
            raw.number,
            &raw.base_sha,
            &raw.head_sha,
            &raw.diff,
        );
        Ok(Self {
            id,
            repo: raw.repo,
            number: raw.number,
            base_sha: raw.base_sha,
            head_sha: raw.head_sha,
            title: raw.meta["title"].as_str().unwrap_or("").to_string(),
            body: raw.meta["body"].as_str().unwrap_or("").to_string(),
            author: raw.meta["user"]["login"].as_str().unwrap_or("").to_string(),
            url: raw.meta["html_url"].as_str().unwrap_or("").to_string(),
            diff: raw.diff,
            captured_at: raw.captured_at,
            user_requirements: user_requirements.unwrap_or("").trim().to_string(),
            language: if language.trim().is_empty() {
                "zh".to_string()
            } else {
                language.trim().to_string()
            },
        })
    }

    pub async fn fetch(
        gh: &GitHub,
        repo: &str,
        number: i64,
        user_requirements: Option<&str>,
        language: &str,
    ) -> Result<Self> {
        let raw = gh.fetch_pr_snapshot(repo, number).await?;
        Self::freeze(raw, user_requirements, language)
    }

    pub fn validate_frozen(&self) -> Result<()> {
        let expected = snapshot_id(
            &self.repo,
            self.number,
            &self.base_sha,
            &self.head_sha,
            &self.diff,
        );
        anyhow::ensure!(self.id == expected, "冻结快照 ID 与 base/head/diff 不匹配");
        Ok(())
    }

    pub fn ensure_matches(&self, other: &ReviewSnapshot) -> Result<()> {
        self.validate_frozen()?;
        other.validate_frozen()?;
        anyhow::ensure!(
            self.id == other.id,
            "讨论快照已变化：期望 {}，实际 {}",
            self.id,
            other.id
        );
        Ok(())
    }
}

fn snapshot_id(repo: &str, number: i64, base: &str, head: &str, diff: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(number.to_le_bytes());
    for part in [repo, base, head, diff] {
        hasher.update((part.len() as u64).to_le_bytes());
        hasher.update(part.as_bytes());
    }
    format!("{:x}", hasher.finalize())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn raw() -> PrSnapshot {
        PrSnapshot {
            repo: "o/r".into(),
            number: 7,
            meta: json!({
                "title": "title", "body": "body", "user": {"login": "alice"},
                "html_url": "https://example.test/pr/7"
            }),
            base_sha: "base".into(),
            head_sha: "head".into(),
            diff: "diff".into(),
            captured_at: "2026-01-01T00:00:00Z".into(),
        }
    }

    #[test]
    fn identity_binds_base_head_and_diff_not_mutable_metadata() {
        let first = ReviewSnapshot::freeze(raw(), Some("focus"), "zh").unwrap();
        let mut changed = raw();
        changed.diff = "other diff".into();
        let second = ReviewSnapshot::freeze(changed, Some("focus"), "zh").unwrap();
        assert_ne!(first.id, second.id);
        assert_eq!(first.title, "title");
        assert_eq!(first.user_requirements, "focus");
        first.validate_frozen().unwrap();
        let mut forged = first.clone();
        forged.diff = "forged after restore".into();
        assert!(forged.validate_frozen().is_err());
    }
}
