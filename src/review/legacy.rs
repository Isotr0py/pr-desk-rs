//! 旧评分、diff 与 `run_review` JSON 的兼容层；新评审逻辑位于其他 review 模块。

use std::sync::Arc;

use anyhow::Result;
use serde_json::{Value, json};

use crate::github::GitHub;

use super::hunks::{HunkSet, path_skipped};
use super::llm::{LlmClient, LlmSettings};
use super::orchestrator::ReviewOrchestrator;
use super::plan::ReviewBudget;
use super::report::{ReviewReport, ReviewStatus};
use super::snapshot::ReviewSnapshot;

pub const MAX_DIFF_FILES: usize = 30;
pub const MAX_DIFF_CHARS: usize = 60_000;
pub const QUALITY_SCORING_VERSION: &str = "2026-11-29.1";
pub const MIN_QUALITY_SCORE: f64 = 0.0;
pub const MAX_QUALITY_SCORE: f64 = 10.0;
pub const HIGH_QUALITY_THRESHOLD: f64 = 8.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct QualityDimensionSpec {
    pub key: &'static str,
    pub label: &'static str,
    pub description: &'static str,
    pub weight: f64,
}

pub const QUALITY_DIMENSION_SPECS: &[QualityDimensionSpec] = &[
    QualityDimensionSpec {
        key: "readability",
        label: "可读性",
        description: "命名、结构、注释是否清晰易读",
        weight: 0.2,
    },
    QualityDimensionSpec {
        key: "correctness_risk",
        label: "正确性风险",
        description: "逻辑是否可能引入 bug，边界条件是否处理（分数越高风险越低）",
        weight: 0.4,
    },
    QualityDimensionSpec {
        key: "test_coverage",
        label: "测试覆盖",
        description: "改动是否有相应测试，测试是否覆盖关键路径",
        weight: 0.2,
    },
    QualityDimensionSpec {
        key: "security",
        label: "安全",
        description: "是否引入注入、越权、敏感信息泄露等安全隐患",
        weight: 0.2,
    },
];

pub fn default_score_rubric() -> String {
    let dimensions = QUALITY_DIMENSION_SPECS
        .iter()
        .map(|spec| format!("- {}（{}）：{}", spec.key, spec.label, spec.description))
        .collect::<Vec<_>>()
        .join("\n");
    let weights = QUALITY_DIMENSION_SPECS
        .iter()
        .map(|spec| format!("{} {}%", spec.key, (spec.weight * 100.0).round()))
        .collect::<Vec<_>>()
        .join("，");
    format!(
        "评分标准（每项 {MIN_QUALITY_SCORE}-{MAX_QUALITY_SCORE} 分）：\n{dimensions}\n\n权重：{weights}。\n请只评定{}个分项，综合总分由应用按上述权重在本地计算。\n变更体量仅用于判断评审覆盖范围，不作为加分或扣分依据。",
        QUALITY_DIMENSION_SPECS.len()
    )
}

pub const DEFAULT_REVIEW_PROMPT: &str = "\
请对以下 GitHub Pull Request 进行代码预评审。

仓库：{{repo}}
PR：#{{number}} {{title}}
作者：{{author}}
链接：{{url}}
{{size_info}}

{{rubric}}

以下是该 PR 的 diff（已过滤 lock/生成文件）：
```diff
{{diff}}
```
{{note}}
";

pub const RETRY_SUFFIX: &str = "\n\n你上一次的回复无法被解析为 JSON。请严格只输出一个 JSON 对象，不要包含任何解释文字或 markdown 代码块标记。";

pub const DEFAULT_REVIEWER_PERSONA: &str = "\
你是一位资深代码评审专家，擅长快速发现代码中的逻辑错误、安全风险与可维护性问题。\
评审时请检查 diff 覆盖是否完整，并在覆盖不足时明确说明。\
评审请用中文，客观严格，结论必须是指定格式的 JSON。";

#[derive(Debug)]
pub struct PrMeta {
    pub repo: String,
    pub number: i64,
    pub title: String,
    pub author: String,
    pub url: String,
    pub head_sha: String,
}

#[derive(Debug)]
struct MissingPrHeadSha;

impl std::fmt::Display for MissingPrHeadSha {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("GitHub PR meta missing head.sha")
    }
}

impl std::error::Error for MissingPrHeadSha {}

fn pr_head_sha(raw: &Value) -> Result<&str> {
    raw["head"]["sha"]
        .as_str()
        .filter(|sha| !sha.is_empty())
        .ok_or_else(|| MissingPrHeadSha.into())
}

fn pr_meta_from_raw(repo: &str, number: i64, raw: &Value) -> Result<PrMeta> {
    Ok(PrMeta {
        repo: repo.to_string(),
        number,
        title: raw["title"].as_str().unwrap_or("").to_string(),
        author: raw["user"]["login"].as_str().unwrap_or("").to_string(),
        url: raw["html_url"].as_str().unwrap_or("").to_string(),
        head_sha: pr_head_sha(raw)?.to_string(),
    })
}

const STABLE_SNAPSHOT_ATTEMPTS: usize = 3;

async fn fetch_stable_pr_snapshot_with<MetaFuture, DiffFuture, FetchMeta, FetchDiff>(
    repo: &str,
    number: i64,
    mut fetch_meta: FetchMeta,
    mut fetch_diff: FetchDiff,
) -> Result<(PrMeta, String)>
where
    MetaFuture: std::future::Future<Output = Result<Value>>,
    DiffFuture: std::future::Future<Output = Result<String>>,
    FetchMeta: FnMut() -> MetaFuture,
    FetchDiff: FnMut() -> DiffFuture,
{
    for _ in 0..STABLE_SNAPSHOT_ATTEMPTS {
        let before = fetch_meta().await?;
        let meta = pr_meta_from_raw(repo, number, &before)?;
        let diff = fetch_diff().await?;
        let after = fetch_meta().await?;
        if pr_head_sha(&after)? == meta.head_sha {
            return Ok((meta, diff));
        }
    }
    anyhow::bail!("PR {repo} #{number} 的 head 在拉取 diff 期间持续变化，请重试")
}

/// 旧调用方保留的稳定 head 获取接口；新引擎使用带 base/head 的 `ReviewSnapshot`。
pub async fn fetch_stable_pr_snapshot(
    g: &GitHub,
    repo: &str,
    number: i64,
) -> Result<(PrMeta, String)> {
    let meta_g = g.clone();
    let diff_g = g.clone();
    let meta_repo = repo.to_string();
    let diff_repo = repo.to_string();
    fetch_stable_pr_snapshot_with(
        repo,
        number,
        move || {
            let g = meta_g.clone();
            let repo = meta_repo.clone();
            async move { g.fetch_pr_meta(&repo, number).await }
        },
        move || {
            let g = diff_g.clone();
            let repo = diff_repo.clone();
            async move { g.fetch_diff(&repo, number).await }
        },
    )
    .await
}

pub struct SizeStats {
    pub files_changed: i64,
    pub additions: i64,
    pub deletions: i64,
}

pub fn size_label(additions: i64, deletions: i64) -> &'static str {
    let lines = additions + deletions;
    if lines < 10 {
        "XS"
    } else if lines < 50 {
        "S"
    } else if lines < 250 {
        "M"
    } else if lines < 1000 {
        "L"
    } else {
        "XL"
    }
}

pub fn build_size_info(stats: Option<&SizeStats>) -> String {
    let Some(stats) = stats else {
        return String::new();
    };
    let adds = stats.additions;
    let dels = stats.deletions;
    let files = stats.files_changed;
    let label = size_label(adds, dels);
    let avg = if files > 0 {
        ((adds + dels) as f64 / files as f64 * 10.0).round() / 10.0
    } else {
        0.0
    };
    format!(
        "变更规模：+{adds}/-{dels}，共 {files} 个文件，体量 {label}（平均约 {avg:.1} 行/文件）。"
    )
}

pub fn split_diff_files(patch: &str) -> Vec<(String, String)> {
    crate::diffview::split_files(patch)
}

pub fn filter_diff(
    patch: &str,
    max_files: usize,
    max_chars: usize,
) -> (String, Vec<String>, Vec<String>) {
    let chunks = split_diff_files(patch);
    let mut included: Vec<(String, String)> = Vec::new();
    let mut omitted: Vec<String> = Vec::new();
    let mut skipped: Vec<String> = Vec::new();
    let mut total = 0usize;
    for (path, chunk) in chunks {
        if path_skipped(&path) {
            skipped.push(path);
            continue;
        }
        if included.len() >= max_files || (total > 0 && total + chunk.len() > max_chars) {
            omitted.push(path);
            continue;
        }
        total += chunk.len();
        included.push((path, chunk));
    }
    let diff_text: String = included.iter().map(|(_, chunk)| chunk.as_str()).collect();
    omitted.extend(skipped);
    (
        diff_text,
        included.into_iter().map(|(path, _)| path).collect(),
        omitted,
    )
}

pub fn output_contract() -> String {
    let example = QUALITY_DIMENSION_SPECS
        .iter()
        .map(|spec| format!("\"{}\": 8", spec.key))
        .collect::<Vec<_>>()
        .join(", ");
    let names = QUALITY_DIMENSION_SPECS
        .iter()
        .map(|spec| spec.key)
        .collect::<Vec<_>>()
        .join("、");
    format!(
        "请只输出一个严格的 JSON 对象（不要输出任何其他文字、不要使用 markdown 代码块），格式：\n{{\"dimensions\": {{{example}}},\n \"summary\": \"……\",\n \"flagged_files\": [{{\"path\": \"src/foo.py\", \"issue\": \"具体问题描述\"}}]}}\n硬性要求：\n- dimensions 必须且只能包含 {names} {}个键，缺一不可，值必须为 {MIN_QUALITY_SCORE}-{MAX_QUALITY_SCORE} 的有限数值；\n- 变更规模仅用于判断评审覆盖范围，不据此加分或扣分；\n- summary 用中文、Markdown 分点格式，两节：「**优点**」逐条列点；「**风险与建议**」逐条列点并指出具体文件/位置（无风险写「无明显风险」）；总共不超过 300 字，禁止写成一整段；\n- flagged_files 只列出确有问题的文件，没有问题则为空数组。",
        QUALITY_DIMENSION_SPECS.len()
    )
}

#[allow(clippy::too_many_arguments)]
pub fn build_prompt(
    meta: &PrMeta,
    diff_text: &str,
    omitted: &[String],
    rubric: &str,
    size_stats: Option<&SizeStats>,
    custom_template: Option<&str>,
) -> String {
    let mut notes: Vec<String> = Vec::new();
    if !omitted.is_empty() {
        let mut shown = omitted
            .iter()
            .take(20)
            .cloned()
            .collect::<Vec<_>>()
            .join("、");
        if omitted.len() > 20 {
            shown.push_str(" 等");
        }
        notes.push(format!(
            "注意：diff 过长已截断，以下 {} 个文件未包含在内（含 lock/生成文件），评审时请说明这一点：{shown}",
            omitted.len()
        ));
    }
    let rubric = if rubric.trim().is_empty() {
        default_score_rubric()
    } else {
        rubric.trim().to_string()
    };
    let template = match custom_template {
        Some(template) if !template.trim().is_empty() => template,
        _ => DEFAULT_REVIEW_PROMPT,
    };
    let has_rubric_slot = template.contains("{{rubric}}");
    let rendered = template
        .replace("{{repo}}", &meta.repo)
        .replace("{{number}}", &meta.number.to_string())
        .replace("{{title}}", &meta.title)
        .replace("{{author}}", &meta.author)
        .replace("{{url}}", &meta.url)
        .replace("{{size_info}}", &build_size_info(size_stats))
        .replace("{{rubric}}", &rubric)
        .replace("{{diff}}", diff_text)
        .replace("{{note}}", &notes.join("\n"));
    let mut sections = vec![rendered.trim_end().to_string()];
    if !has_rubric_slot {
        sections.push(rubric);
    }
    sections.push(output_contract());
    sections.join("\n\n")
}

fn jstr(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Number(number)) => number.to_string(),
        Some(Value::Bool(value)) => value.to_string(),
        _ => String::new(),
    }
}

pub fn calculate_overall_score(dimensions: &Value) -> Option<f64> {
    let dimensions = dimensions.as_object()?;
    if dimensions.len() != QUALITY_DIMENSION_SPECS.len() {
        return None;
    }
    let mut score = 0.0;
    for spec in QUALITY_DIMENSION_SPECS {
        let value = dimensions.get(spec.key)?.as_f64()?;
        if !value.is_finite() || !(MIN_QUALITY_SCORE..=MAX_QUALITY_SCORE).contains(&value) {
            return None;
        }
        score += value * spec.weight;
    }
    Some((score * 10.0).round() / 10.0)
}

pub fn is_high_quality(score: f64) -> bool {
    score >= HIGH_QUALITY_THRESHOLD
}

pub fn parse_review_json(text: &str) -> Option<Value> {
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    let extracted = if let Some(open) = text.find("```") {
        let after = &text[open + 3..];
        let after = after.strip_prefix("json").unwrap_or(after);
        let body = match after.find("```") {
            Some(close) => &after[..close],
            None => after,
        };
        let start = body.find('{')?;
        let end = body.rfind('}')?;
        if end <= start {
            return None;
        }
        &body[start..=end]
    } else {
        let start = text.find('{')?;
        let end = text.rfind('}')?;
        if end <= start {
            return None;
        }
        &text[start..=end]
    };
    let data: Value = serde_json::from_str(extracted).ok()?;
    if !data.is_object() {
        return None;
    }
    let dimensions = data.get("dimensions")?;
    let score = calculate_overall_score(dimensions)?;
    let flagged_files: Vec<Value> = match data.get("flagged_files") {
        Some(Value::Array(items)) => items
            .iter()
            .filter(|finding| finding.is_object())
            .map(|finding| {
                json!({
                    "path": jstr(finding.get("path")),
                    "issue": jstr(finding.get("issue")),
                })
            })
            .collect(),
        _ => Vec::new(),
    };
    Some(json!({
        "score": score,
        "dimensions": dimensions,
        "summary": jstr(data.get("summary")),
        "flagged_files": flagged_files,
    }))
}

fn diff_line_stats(diff_text: &str) -> (i64, i64) {
    let stats = crate::diffview::diff_stats(diff_text);
    (stats.adds as i64, stats.dels as i64)
}

/// 旧 worker 的入口。custom_prompt 作为用户评审要求传给动态协调 Agent。
pub async fn run_review(
    llm: &LlmSettings,
    gh: &GitHub,
    repo: &str,
    number: i64,
    progress: &mut (dyn FnMut(String) + Send),
    lang: &str,
    custom_prompt: Option<&str>,
) -> Result<Value> {
    use crate::i18n::tr;
    progress(tr(lang, "prog_fetch_pr").into());
    let snapshot = ReviewSnapshot::fetch(gh, repo, number, custom_prompt, lang).await?;
    progress(tr(lang, "prog_fetch_diff").into());
    let client: Arc<dyn LlmClient> = Arc::new(llm.clone());
    let orchestrator = ReviewOrchestrator::new(client, ReviewBudget::default());
    let report = orchestrator
        .review_with_progress(snapshot.clone(), progress)
        .await?;
    progress(tr(lang, "prog_parse_review").into());
    Ok(report_to_legacy_json(&report, &snapshot, lang))
}

pub fn report_to_legacy_json(
    report: &ReviewReport,
    snapshot: &ReviewSnapshot,
    lang: &str,
) -> Value {
    let hunks = HunkSet::parse(&snapshot.diff);
    let reviewable_diff = hunks
        .hunks
        .iter()
        .map(|hunk| hunk.patch.as_str())
        .collect::<String>();
    let (additions, deletions) = diff_line_stats(&reviewable_diff);
    let files_changed = hunks.files.len() as i64;
    let stats = SizeStats {
        files_changed,
        additions,
        deletions,
    };
    let score = report.score.map_or(Value::Null, |score| json!(score));
    let high_value = (report.status == ReviewStatus::Complete
        && report.coverage.is_complete()
        && report.score.is_some_and(is_high_quality)) as i64;
    let flagged_files = report
        .findings
        .iter()
        .flat_map(|finding| {
            finding
                .citations
                .iter()
                .map(move |citation| json!({"path": citation.path, "issue": finding.title}))
        })
        .collect::<Vec<_>>();
    let summary = if hunks.hunks.is_empty() {
        crate::i18n::tr(lang, "empty_diff_summary").to_string()
    } else if report.status == ReviewStatus::Partial {
        format!("[partial] {}", report.summary)
    } else {
        report.summary.clone()
    };
    json!({
        "repo": report.repo,
        "number": report.number,
        "base_sha": report.base_sha,
        "head_sha": report.head_sha,
        "snapshot_id": report.snapshot_id,
        "captured_at": report.captured_at,
        "reviewed_at": crate::db::now(),
        "oversized": i64::from(!hunks.excluded_files.is_empty()),
        "files_changed": stats.files_changed,
        "additions": stats.additions,
        "deletions": stats.deletions,
        "size_label": size_label(stats.additions, stats.deletions),
        "scoring_version": QUALITY_SCORING_VERSION,
        "score": score,
        "high_value": high_value,
        "dimensions": report.dimensions,
        "summary": summary,
        "flagged_files": flagged_files,
        "review_schema_version": report.schema_version,
        "schema_version": report.schema_version,
        "snapshot": snapshot,
        "status": report.status,
        "verdict": report.verdict,
        "change_guide": report.change_guide,
        "findings": report.findings,
        "validation": report.validation,
        "coverage": report.coverage,
        "orchestration": report.orchestration,
        "markdown": report.to_markdown(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn score_contract_is_unchanged() {
        let dimensions = json!({
            "readability": 8, "correctness_risk": 9, "test_coverage": 6, "security": 9
        });
        assert_eq!(calculate_overall_score(&dimensions), Some(8.2));
        let parsed = parse_review_json(&json!({"dimensions": dimensions}).to_string()).unwrap();
        assert_eq!(parsed["score"].as_f64(), Some(8.2));
        assert!(is_high_quality(8.0));
        assert!(!is_high_quality(7.9));
    }

    #[test]
    fn legacy_filter_still_skips_generated_files() {
        let diff = "diff --git a/a.rs b/a.rs\n--- a/a.rs\n+++ b/a.rs\n@@ -0,0 +1 @@\n+a\ndiff --git a/yarn.lock b/yarn.lock\n--- a/yarn.lock\n+++ b/yarn.lock\n@@ -1 +1 @@\n-a\n+b\n";
        let (_, included, omitted) = filter_diff(diff, 30, 60_000);
        assert_eq!(included, ["a.rs"]);
        assert_eq!(omitted, ["yarn.lock"]);
    }

    #[tokio::test]
    async fn legacy_json_contains_dynamic_report_without_promoting_partial_quality() {
        use crate::github::PrSnapshot;
        use crate::review::llm::mock::{MockLlm, MockReply};

        let snapshot = ReviewSnapshot::freeze(
            PrSnapshot {
                repo: "o/r".into(),
                number: 9,
                meta: json!({"title": "title"}),
                base_sha: "base".into(),
                head_sha: "head".into(),
                diff: "diff --git a/a.rs b/a.rs\n--- a/a.rs\n+++ b/a.rs\n@@ -0,0 +1 @@\n+a\n"
                    .into(),
                captured_at: "2026-01-01T00:00:00Z".into(),
            },
            None,
            "zh",
        )
        .unwrap();
        let mock = MockLlm::new([
            MockReply::json(json!({
                "summary": "small",
                "assignments": [{"role": "generalist", "hunk_ids": ["h0001"]}],
            })),
            MockReply::json(json!({
                "summary": "done",
                "change_guide": [{"title": "new API", "detail": "adds a", "citations": []}],
                "findings": [],
                "verdict": "ready",
                "dimensions": {
                    "readability": 9, "correctness_risk": 9,
                    "test_coverage": 9, "security": 9,
                },
            })),
        ]);
        let report = ReviewOrchestrator::new(Arc::new(mock), ReviewBudget::default())
            .review(snapshot.clone())
            .await
            .unwrap();
        let value = report_to_legacy_json(&report, &snapshot, "zh");
        assert_eq!(value["score"].as_f64(), Some(9.0));
        assert_eq!(value["high_value"].as_i64(), Some(1));
        assert_eq!(value["status"].as_str(), Some("complete"));
        assert_eq!(value["coverage"]["covered_hunks"].as_u64(), Some(1));
        assert_eq!(value["change_guide"][0]["title"].as_str(), Some("new API"));
        assert!(
            value["markdown"]
                .as_str()
                .unwrap()
                .contains("Orchestration")
        );
        let thread = crate::review::DiscussionThread::from_review_json(&value).unwrap();
        assert_eq!(thread.snapshot.id, snapshot.id);
        assert_eq!(thread.report.head_sha, "head");

        let mut partial = report.clone();
        partial.status = ReviewStatus::Partial;
        partial.verdict = super::super::report::ReviewVerdict::NeedsDiscussion;
        let value = report_to_legacy_json(&partial, &snapshot, "zh");
        assert_eq!(value["high_value"].as_i64(), Some(0));
        assert!(value["summary"].as_str().unwrap().starts_with("[partial]"));
    }
}
