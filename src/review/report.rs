use std::collections::BTreeMap;

use anyhow::Result;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

use super::hunks::{HunkSet, LineSide, SourceCitation};

pub const REVIEW_REPORT_SCHEMA_VERSION: u32 = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewStatus {
    Complete,
    Partial,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewVerdict {
    Ready,
    NeedsChanges,
    NeedsDiscussion,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FindingSeverity {
    Critical,
    High,
    Medium,
    Low,
}

impl Default for FindingSeverity {
    fn default() -> Self {
        Self::Medium
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Finding {
    pub id: String,
    pub severity: FindingSeverity,
    pub category: String,
    pub title: String,
    pub detail: String,
    pub suggestion: String,
    pub citations: Vec<SourceCitation>,
    pub agent_ids: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChangeGuideEntry {
    pub title: String,
    pub detail: String,
    pub citations: Vec<SourceCitation>,
    pub agent_ids: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ValidationStatus {
    Inspected,
    Partial,
    NotRun,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ValidationCheck {
    pub name: String,
    pub status: ValidationStatus,
    pub detail: String,
    pub agent_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ValidationReport {
    pub status: ValidationStatus,
    pub checks: Vec<ValidationCheck>,
    pub note: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileCoverage {
    pub path: String,
    pub total_hunks: usize,
    pub covered_hunks: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CoverageReport {
    pub total_hunks: usize,
    pub covered_hunks: usize,
    pub percent: f64,
    pub uncovered_hunk_ids: Vec<String>,
    pub files: Vec<FileCoverage>,
    pub excluded_files: Vec<super::hunks::ExcludedFile>,
}

impl CoverageReport {
    pub fn is_complete(&self) -> bool {
        self.uncovered_hunk_ids.is_empty()
            && !self
                .excluded_files
                .iter()
                .any(|file| file.is_parse_failure())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentStatus {
    Completed,
    InvalidReferences,
    Failed,
    Skipped,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentRecord {
    pub id: String,
    pub role: String,
    pub focus: String,
    pub rationale: String,
    pub round: usize,
    pub hunk_ids: Vec<String>,
    pub coverage_fill: bool,
    pub status: AgentStatus,
    pub summary: String,
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoundRecord {
    pub round: usize,
    pub coordinator_calls: usize,
    pub agent_ids: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrchestrationReport {
    pub calls_used: usize,
    pub max_calls: usize,
    pub rounds: Vec<RoundRecord>,
    pub agents: Vec<AgentRecord>,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReviewReport {
    pub schema_version: u32,
    pub snapshot_id: String,
    pub repo: String,
    pub number: i64,
    pub base_sha: String,
    pub head_sha: String,
    pub captured_at: String,
    pub status: ReviewStatus,
    pub verdict: ReviewVerdict,
    pub summary: String,
    pub change_guide: Vec<ChangeGuideEntry>,
    pub findings: Vec<Finding>,
    pub validation: ValidationReport,
    pub coverage: CoverageReport,
    pub orchestration: OrchestrationReport,
    #[serde(default)]
    pub dimensions: Value,
    pub score: Option<f64>,
}

impl ReviewReport {
    pub fn is_ready(&self) -> bool {
        self.status == ReviewStatus::Complete
            && self.verdict == ReviewVerdict::Ready
            && self.coverage.is_complete()
    }

    pub fn to_markdown(&self) -> String {
        let verdict = match self.verdict {
            ReviewVerdict::Ready => "ready",
            ReviewVerdict::NeedsChanges => "needs_changes",
            ReviewVerdict::NeedsDiscussion => "needs_discussion",
        };
        let status = match self.status {
            ReviewStatus::Complete => "complete",
            ReviewStatus::Partial => "partial",
        };
        let mut out = format!(
            "# 评审结论\n\n**{verdict}** · {status}\n\n{}\n\n## 变更导读\n",
            self.summary
        );
        if self.change_guide.is_empty() {
            if self.coverage.total_hunks == 0 {
                out.push_str("\n无可评审的文本变更。\n");
            } else {
                out.push_str("\n专家未提供变更导读；请参见覆盖范围与真实 hunk。\n");
            }
        }
        for entry in &self.change_guide {
            out.push_str(&format!("\n### {}\n{}\n", entry.title, entry.detail));
            push_citations(&mut out, &entry.citations);
        }
        out.push_str("\n## Findings\n");
        if self.findings.is_empty() {
            out.push_str("\n无已验证的 finding。\n");
        }
        for finding in &self.findings {
            out.push_str(&format!(
                "\n### [{:?}] {}\n\n{}\n\n**建议：** {}\n",
                finding.severity, finding.title, finding.detail, finding.suggestion
            ));
            push_citations(&mut out, &finding.citations);
        }
        out.push_str("\n## Validation\n");
        for check in &self.validation.checks {
            out.push_str(&format!(
                "\n- **{} · {:?}**：{}",
                check.name, check.status, check.detail
            ));
        }
        out.push_str(&format!("\n\n{}\n", self.validation.note));
        out.push_str(&format!(
            "\n## Coverage\n\n已覆盖 {}/{} 个 hunk（{:.1}%）。\n",
            self.coverage.covered_hunks, self.coverage.total_hunks, self.coverage.percent
        ));
        if !self.coverage.uncovered_hunk_ids.is_empty() {
            out.push_str(&format!(
                "\n未覆盖：{}\n",
                self.coverage.uncovered_hunk_ids.join("、")
            ));
        }
        out.push_str("\n## Orchestration\n");
        for agent in &self.orchestration.agents {
            out.push_str(&format!(
                "\n- `{}` · {} · round {} · {:?} · {}",
                agent.id,
                agent.role,
                agent.round,
                agent.status,
                agent.hunk_ids.join(",")
            ));
        }
        for warning in &self.orchestration.warnings {
            out.push_str(&format!("\n- 警告：{warning}"));
        }
        out.push('\n');
        out
    }
}

fn push_citations(out: &mut String, citations: &[SourceCitation]) {
    for citation in citations {
        out.push_str(&format!(
            "\n`{}:{}-{}` (`{}`)\n\n```diff\n{}\n```\n",
            citation.path,
            citation.start_line,
            citation.end_line,
            citation.hunk_id,
            citation.excerpt
        ));
    }
}

#[derive(Debug, Deserialize)]
pub(crate) struct RawExpertOutput {
    #[serde(default)]
    pub(crate) summary: String,
    #[serde(default)]
    pub(crate) change_guide: Vec<RawChangeGuide>,
    #[serde(default)]
    pub(crate) findings: Vec<RawFinding>,
    #[serde(default)]
    pub(crate) validation_notes: Vec<String>,
    #[serde(default)]
    pub(crate) questions: Vec<String>,
    #[serde(default)]
    pub(crate) verdict: Option<ReviewVerdict>,
    #[serde(default)]
    pub(crate) dimensions: Value,
}

#[derive(Debug, Deserialize)]
pub(crate) struct RawChangeGuide {
    pub(crate) title: String,
    #[serde(default, alias = "body")]
    pub(crate) detail: String,
    #[serde(default)]
    pub(crate) citations: Vec<RawCitation>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct RawFinding {
    #[serde(default)]
    pub(crate) severity: FindingSeverity,
    #[serde(default = "default_category")]
    pub(crate) category: String,
    pub(crate) title: String,
    #[serde(default, alias = "evidence")]
    pub(crate) detail: String,
    #[serde(default)]
    pub(crate) suggestion: String,
    #[serde(default)]
    pub(crate) citations: Vec<RawCitation>,
}

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct RawCitation {
    pub(crate) hunk_id: String,
    #[serde(default)]
    pub(crate) path: Option<String>,
    #[serde(default)]
    pub(crate) side: LineSide,
    pub(crate) start_line: u32,
    #[serde(default)]
    pub(crate) end_line: Option<u32>,
}

fn default_category() -> String {
    "correctness".into()
}

#[derive(Debug)]
pub(crate) struct ExpertReview {
    pub(crate) summary: String,
    pub(crate) change_guide: Vec<ChangeGuideEntry>,
    pub(crate) findings: Vec<Finding>,
    pub(crate) validation_notes: Vec<String>,
    pub(crate) questions: Vec<String>,
    pub(crate) verdict: Option<ReviewVerdict>,
    pub(crate) dimensions: Value,
    pub(crate) invalid_references: bool,
    pub(crate) warnings: Vec<String>,
}

fn is_placeholder_change_guide(entry: &RawChangeGuide) -> bool {
    let title = entry.title.trim();
    let detail = entry.detail.trim();
    matches!(title, "" | "变更" | "变更点")
        && matches!(detail, "" | "详见关联 hunk。" | "帮助读者理解变更")
}

impl ExpertReview {
    pub(crate) fn validate(
        agent_id: &str,
        raw: RawExpertOutput,
        hunks: &HunkSet,
        allowed_hunk_ids: &[String],
    ) -> Result<Self> {
        let has_substantive_result = raw.verdict.is_some()
            || raw
                .change_guide
                .iter()
                .any(|entry| !is_placeholder_change_guide(entry))
            || raw
                .findings
                .iter()
                .any(|finding| !finding.title.trim().is_empty())
            || raw
                .validation_notes
                .iter()
                .any(|note| !note.trim().is_empty())
            || raw
                .questions
                .iter()
                .any(|question| !question.trim().is_empty())
            || super::legacy::calculate_overall_score(&raw.dimensions).is_some();
        anyhow::ensure!(!raw.summary.trim().is_empty(), "专家输出缺少摘要");
        anyhow::ensure!(has_substantive_result, "专家输出没有实质评审结果");

        let mut warnings = Vec::new();
        if !raw
            .change_guide
            .iter()
            .any(|entry| !is_placeholder_change_guide(entry))
        {
            warnings.push(format!("{agent_id} 未提供变更导读，结果标记为 partial"));
        }
        let mut invalid_references = false;
        let mut change_guide = Vec::new();
        for entry in raw
            .change_guide
            .into_iter()
            .filter(|entry| !is_placeholder_change_guide(entry))
        {
            let citations = validate_citations(
                agent_id,
                entry.citations,
                hunks,
                allowed_hunk_ids,
                &mut warnings,
                &mut invalid_references,
            );
            change_guide.push(ChangeGuideEntry {
                title: bounded(&entry.title, 500, "变更"),
                detail: bounded(&entry.detail, 8_000, "详见关联 hunk。"),
                citations,
                agent_ids: vec![agent_id.into()],
            });
        }
        let mut findings = Vec::new();
        for finding in raw.findings {
            let citations = validate_citations(
                agent_id,
                finding.citations,
                hunks,
                allowed_hunk_ids,
                &mut warnings,
                &mut invalid_references,
            );
            if citations.is_empty() {
                invalid_references = true;
                warnings.push(format!(
                    "{agent_id} 的 finding「{}」没有可验证引用，已丢弃",
                    finding.title
                ));
                continue;
            }
            let title = bounded(&finding.title, 1_000, "未命名问题");
            let category = bounded(&finding.category, 128, "correctness");
            let id = finding_fingerprint(&category, &title, &citations);
            findings.push(Finding {
                id,
                severity: finding.severity,
                category,
                title,
                detail: bounded(&finding.detail, 8_000, "详见真实代码引用。"),
                suggestion: bounded(&finding.suggestion, 8_000, "请作者确认并补充回归测试。"),
                citations,
                agent_ids: vec![agent_id.into()],
            });
        }
        Ok(Self {
            summary: raw.summary.trim().chars().take(8_000).collect(),
            change_guide,
            findings,
            validation_notes: raw
                .validation_notes
                .into_iter()
                .map(|note| note.chars().take(2_000).collect())
                .collect(),
            questions: raw
                .questions
                .into_iter()
                .filter(|question| !question.trim().is_empty())
                .map(|question| question.chars().take(2_000).collect())
                .collect(),
            verdict: raw.verdict,
            dimensions: raw.dimensions,
            invalid_references,
            warnings,
        })
    }
}

fn validate_citations(
    agent_id: &str,
    raw: Vec<RawCitation>,
    hunks: &HunkSet,
    allowed_hunk_ids: &[String],
    warnings: &mut Vec<String>,
    invalid_references: &mut bool,
) -> Vec<SourceCitation> {
    let mut citations = Vec::new();
    for citation in raw {
        if !allowed_hunk_ids.contains(&citation.hunk_id) {
            *invalid_references = true;
            warnings.push(format!(
                "{agent_id} 的引用 {} 不属于其分配范围，已拒绝",
                citation.hunk_id
            ));
            continue;
        }
        match hunks.backfill_citation(
            &citation.hunk_id,
            citation.path.as_deref(),
            citation.side,
            citation.start_line,
            citation.end_line.unwrap_or(citation.start_line),
        ) {
            Ok(citation) if !citations.contains(&citation) => citations.push(citation),
            Ok(_) => {}
            Err(error) => {
                *invalid_references = true;
                warnings.push(format!("{agent_id} 返回伪造或无效引用：{error}"));
            }
        }
    }
    citations
}

fn bounded(value: &str, max_chars: usize, fallback: &str) -> String {
    let value = value.trim();
    if value.is_empty() {
        fallback.into()
    } else {
        value.chars().take(max_chars).collect()
    }
}

fn finding_fingerprint(category: &str, title: &str, citations: &[SourceCitation]) -> String {
    let normalized_title = title
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase();
    let mut hasher = Sha256::new();
    hasher.update(category.as_bytes());
    hasher.update(normalized_title.as_bytes());
    for citation in citations {
        hasher.update(citation.hunk_id.as_bytes());
        hasher.update([citation.side as u8]);
        hasher.update(citation.start_line.to_le_bytes());
        hasher.update(citation.end_line.to_le_bytes());
    }
    format!("{:x}", hasher.finalize())
}

fn append_unique_text(existing: &mut String, incoming: &str) {
    let incoming = incoming.trim();
    if incoming.is_empty()
        || existing
            .split("\n\n---\n\n")
            .any(|section| section.trim() == incoming)
    {
        return;
    }
    if !existing.is_empty() {
        existing.push_str("\n\n---\n\n");
    }
    existing.push_str(incoming);
}

pub(crate) fn merge_findings(findings: Vec<Finding>) -> Vec<Finding> {
    let mut merged = BTreeMap::<String, Finding>::new();
    for finding in findings {
        merged
            .entry(finding.id.clone())
            .and_modify(|existing| {
                existing.severity = existing.severity.min(finding.severity);
                append_unique_text(&mut existing.detail, &finding.detail);
                append_unique_text(&mut existing.suggestion, &finding.suggestion);
                for citation in &finding.citations {
                    if !existing.citations.contains(citation) {
                        existing.citations.push(citation.clone());
                    }
                }
                for agent in &finding.agent_ids {
                    if !existing.agent_ids.contains(agent) {
                        existing.agent_ids.push(agent.clone());
                    }
                }
            })
            .or_insert(finding);
    }
    let mut findings = merged.into_values().collect::<Vec<_>>();
    findings.sort_by(|a, b| {
        a.severity
            .cmp(&b.severity)
            .then_with(|| a.title.cmp(&b.title))
            .then_with(|| a.id.cmp(&b.id))
    });
    for finding in &mut findings {
        finding.agent_ids.sort();
    }
    findings
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn hunks() -> HunkSet {
        HunkSet::parse(
            "diff --git a/a.rs b/a.rs\n--- a/a.rs\n+++ b/a.rs\n@@ -0,0 +1,2 @@\n+one\n+two\n",
        )
    }

    fn citation(side: LineSide, line: u32) -> SourceCitation {
        SourceCitation {
            hunk_id: "h0001".into(),
            path: "a.rs".into(),
            side,
            start_line: line,
            end_line: line,
            excerpt: format!("{line} | code"),
        }
    }

    #[test]
    fn forged_citation_drops_unverifiable_finding_and_marks_partial_data() {
        let hunks = hunks();
        let raw: RawExpertOutput = serde_json::from_value(json!({
            "summary": "review complete",
            "findings": [{
                "title": "forged", "citations": [{"hunk_id": "h9999", "start_line": 1}]
            }]
        }))
        .unwrap();
        let review = ExpertReview::validate("agent", raw, &hunks, &hunks.all_ids()).unwrap();
        assert!(review.findings.is_empty());
        assert!(review.invalid_references);
        assert!(!review.warnings.is_empty());
    }

    #[test]
    fn real_citation_is_backfilled_and_duplicate_findings_merge() {
        let hunks = hunks();
        let raw: RawExpertOutput = serde_json::from_value(json!({
            "summary": "review complete",
            "findings": [{
                "title": "Issue", "path": "ignored", "citations": [{
                    "hunk_id": "h0001", "path": "a.rs", "start_line": 1, "end_line": 2
                }]
            }]
        }))
        .unwrap();
        let first = ExpertReview::validate("a", raw, &hunks, &hunks.all_ids()).unwrap();
        let raw: RawExpertOutput = serde_json::from_value(json!({
            "summary": "review complete",
            "findings": [{
                "title": " Issue  ", "citations": [{"hunk_id": "h0001", "start_line": 1, "end_line": 2}]
            }]
        }))
        .unwrap();
        let second = ExpertReview::validate("b", raw, &hunks, &hunks.all_ids()).unwrap();
        assert!(first.findings[0].citations[0].excerpt.contains("+one"));
        let merged = merge_findings(vec![
            first.findings.into_iter().next().unwrap(),
            second.findings.into_iter().next().unwrap(),
        ]);
        assert_eq!(merged.len(), 1);
        assert_eq!(merged[0].agent_ids, ["a", "b"]);
    }

    #[test]
    fn empty_summary_and_non_substantive_outputs_are_rejected() {
        let hunks = hunks();
        for value in [
            json!({}),
            json!({"summary": "  ", "verdict": "ready"}),
            json!({"summary": "summary without a review result"}),
        ] {
            let raw: RawExpertOutput = serde_json::from_value(value).unwrap();
            assert!(ExpertReview::validate("agent", raw, &hunks, &hunks.all_ids()).is_err());
        }
    }

    #[test]
    fn duplicate_merge_keeps_highest_severity_and_all_unique_evidence() {
        let first = Finding {
            id: "shared".into(),
            severity: FindingSeverity::Low,
            category: "correctness".into(),
            title: "Issue".into(),
            detail: "first evidence".into(),
            suggestion: "first suggestion".into(),
            citations: vec![citation(LineSide::New, 1)],
            agent_ids: vec!["a".into()],
        };
        let mut second = first.clone();
        second.severity = FindingSeverity::Critical;
        second.detail = "second evidence".into();
        second.suggestion = "second suggestion".into();
        second.citations.push(citation(LineSide::New, 2));
        second.agent_ids = vec!["b".into()];
        let mut duplicate = second.clone();
        duplicate.agent_ids = vec!["c".into()];

        let merged = merge_findings(vec![first, second, duplicate]);
        assert_eq!(merged.len(), 1);
        assert_eq!(merged[0].severity, FindingSeverity::Critical);
        assert!(merged[0].detail.contains("first evidence"));
        assert!(merged[0].detail.contains("second evidence"));
        assert_eq!(merged[0].detail.matches("second evidence").count(), 1);
        assert!(merged[0].suggestion.contains("first suggestion"));
        assert!(merged[0].suggestion.contains("second suggestion"));
        assert_eq!(merged[0].citations.len(), 2);
        assert_eq!(merged[0].agent_ids, ["a", "b", "c"]);
    }

    #[test]
    fn finding_fingerprint_distinguishes_old_and_new_sides() {
        let old = finding_fingerprint("correctness", "Issue", &[citation(LineSide::Old, 1)]);
        let new = finding_fingerprint("correctness", "Issue", &[citation(LineSide::New, 1)]);
        assert_ne!(old, new);
    }
}
