//! 评审与重要性展示模型：将数据库 JSON 转换为界面展示数据和 Markdown。

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::i18n::{tr, trf};
use crate::workbench::ViewError;

/// OCR 行级评论展示数据。
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct OcrCommentRow {
    pub severity: String,
    pub category: String,
    pub location: String, // 如 "src/foo.rs:42-58"
    pub content: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ReviewMarkdown {
    pub repo: String,
    pub number: i64,
    pub head_sha: String,
    pub markdown: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<ViewError>,
}

impl ReviewMarkdown {
    pub fn new(repo: &str, number: i64, review: &Value, lang: &str) -> Self {
        Self {
            repo: repo.to_string(),
            number,
            head_sha: review["head_sha"].as_str().unwrap_or("").to_string(),
            markdown: build_review_markdown(repo, number, review, lang),
            error: review_props_with_error(Some(review), lang).1,
        }
    }
}

fn is_false(value: &bool) -> bool {
    !*value
}

/// 详情面板「评审」tab 的展示数据（从 db.get_review 的 JSON 格式化而来）。
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ReviewProps {
    pub has: bool,
    pub score: Option<f32>,
    // 结构化分项（当前语言的标签 + 分数）
    #[serde(with = "dimension_serde")]
    pub dimensions: Vec<(String, f32)>,
    pub summary: String,
    // 体量行，如 "XL（+2122/-23，24 个文件）"；缺字段时给空串
    pub size_line: String,
    pub flagged: Vec<String>,
    pub reviewed_at: String,
    pub comments: Vec<OcrCommentRow>,
    pub head_sha: String,
    pub scoring_version: String,
    #[serde(default)]
    pub legacy_score: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run: Option<crate::review::store::ReviewRunSummary>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub report_run_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub report: Option<crate::review::report::ReviewReport>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub activity: Vec<crate::review::store::ReviewRoleResult>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub discussion: Vec<crate::review::store::ReviewMessage>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub stale: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub read_only: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ImportanceFactorProps {
    pub group: String,
    pub label: String,
    pub label_key: String,
    pub points: i32,
    pub max_points: u32,
    pub evidence: String,
    pub rule_evidence: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ImportanceProps {
    pub score: Option<f32>,
    pub factors: Vec<ImportanceFactorProps>,
    #[serde(default)]
    pub groups: Vec<ImportanceGroupProps>,
    pub method: String,
    pub version: String,
    pub updated_at: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ImportanceGroupProps {
    pub group: String,
    pub label: String,
    pub points: i32,
    pub max_points: u32,
    pub fraction: f32,
    pub factors: Vec<ImportanceFactorProps>,
}

pub const IMPORTANCE_GROUP_ORDER: &[&str] = &[
    "how_bad",
    "who_it_hits",
    "release",
    "evidence",
    "community",
    "pr_signals",
    "penalty",
];

pub fn importance_group_label(group: &str, lang: &str) -> String {
    let key = match group {
        "how_bad" => "importance_group_how_bad",
        "who_it_hits" => "importance_group_who_it_hits",
        "release" => "importance_group_release",
        "evidence" => "importance_group_evidence",
        "community" => "importance_group_community",
        "pr_signals" => "importance_group_pr_signals",
        "penalty" => "importance_group_penalty",
        _ => "importance_factor_unknown",
    };
    tr(lang, key).to_string()
}

pub fn importance_groups(props: &ImportanceProps, lang: &str) -> Vec<ImportanceGroupProps> {
    let mut names: Vec<String> = IMPORTANCE_GROUP_ORDER
        .iter()
        .map(|group| (*group).into())
        .collect();
    for factor in &props.factors {
        if !names.contains(&factor.group) {
            names.push(factor.group.clone());
        }
    }
    names
        .into_iter()
        .filter_map(|group| {
            let factors: Vec<_> = props
                .factors
                .iter()
                .filter(|factor| factor.group == group)
                .cloned()
                .collect();
            if factors.is_empty() {
                return None;
            }
            let label = factors
                .iter()
                .find_map(|factor| {
                    if factor.label_key.is_empty() {
                        return None;
                    }
                    let translated = tr(lang, &factor.label_key);
                    (translated != factor.label_key
                        || factor.label_key == "importance_factor_unknown")
                        .then(|| translated.to_string())
                })
                .or_else(|| {
                    factors
                        .iter()
                        .find(|factor| !factor.label.trim().is_empty())
                        .map(|factor| factor.label.clone())
                })
                .unwrap_or_else(|| importance_group_label(&group, lang));
            let points = factors.iter().map(|factor| factor.points).sum::<i32>();
            let max_points = factors.iter().map(|factor| factor.max_points).sum::<u32>();
            let fraction = if max_points == 0 {
                0.0
            } else {
                (points as f32).abs() / max_points as f32
            }
            .clamp(0.0, 1.0);
            Some(ImportanceGroupProps {
                group,
                label,
                points,
                max_points,
                fraction,
                factors,
            })
        })
        .collect()
}

mod dimension_serde {
    use serde::{Deserialize, Deserializer, Serialize, Serializer};
    use serde_json::Value;

    pub fn serialize<S>(dimensions: &[(String, f32)], serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        dimensions
            .iter()
            .map(|(label, score)| serde_json::json!({"label": label, "score": score}))
            .collect::<Vec<_>>()
            .serialize(serializer)
    }

    pub fn deserialize<'de, D>(deserializer: D) -> Result<Vec<(String, f32)>, D::Error>
    where
        D: Deserializer<'de>,
    {
        Vec::<Value>::deserialize(deserializer)?
            .into_iter()
            .map(|value| {
                let invalid = || serde::de::Error::custom("invalid review dimension");
                match value {
                    Value::Object(mut object) => {
                        let label = object
                            .remove("label")
                            .and_then(|value| value.as_str().map(str::to_string))
                            .ok_or_else(invalid)?;
                        let score = object
                            .remove("score")
                            .and_then(|value| value.as_f64())
                            .ok_or_else(invalid)? as f32;
                        Ok((label, score))
                    }
                    Value::Array(values) if values.len() == 2 => {
                        let label = values[0].as_str().ok_or_else(invalid)?.to_string();
                        let score = values[1].as_f64().ok_or_else(invalid)? as f32;
                        Ok((label, score))
                    }
                    _ => Err(invalid()),
                }
            })
            .collect()
    }
}

/// 评审分项键名 → 界面语言名（未知键原样展示）。
pub fn dim_label<'a>(key: &'a str, lang: &str) -> std::borrow::Cow<'a, str> {
    match key {
        "readability" => tr(lang, "dim_readability").into(),
        "correctness_risk" => tr(lang, "dim_correctness_risk").into(),
        "test_coverage" => tr(lang, "dim_test_coverage").into(),
        "security" => tr(lang, "dim_security").into(),
        other => other.into(),
    }
}

/// 评审字段可能是 JSON 字符串（旧数据）或内联对象/数组，两种都解析。
pub fn json_field(rv: &Value, key: &str) -> Option<Value> {
    let v = &rv[key];
    if let Some(s) = v.as_str() {
        serde_json::from_str(s).ok()
    } else if v.is_null() {
        None
    } else {
        Some(v.clone())
    }
}

fn json_field_shape(
    rv: &Value,
    key: &str,
    code: &str,
    expect_array: bool,
) -> Result<Option<Value>, ViewError> {
    let value = &rv[key];
    if value.is_null() {
        return Ok(None);
    }
    let parsed = if let Some(json) = value.as_str() {
        serde_json::from_str::<Value>(json)
            .map_err(|error| ViewError::new(code, format!("{key}: {error}")))?
    } else {
        value.clone()
    };
    let valid = if expect_array {
        parsed.is_array()
    } else {
        parsed.is_object()
    };
    if valid {
        Ok(Some(parsed))
    } else {
        Err(ViewError::new(
            code,
            format!(
                "{key} must be a JSON {}",
                if expect_array { "array" } else { "object" }
            ),
        ))
    }
}

fn keep_ok<T>(result: Result<T, ViewError>, error: &mut Option<ViewError>) -> Option<T> {
    match result {
        Ok(value) => Some(value),
        Err(next) => {
            if error.is_none() {
                *error = Some(next);
            }
            None
        }
    }
}

/// OCR 评论严重度排序权重：critical → high → medium → low → 其他。
pub fn severity_rank(s: &str) -> u8 {
    match s {
        "critical" => 0,
        "high" => 1,
        "medium" => 2,
        "low" => 3,
        _ => 4,
    }
}

/// 评审 JSON → 可粘贴到 GitHub 评论的 Markdown 全文（评分/维度/摘要/风险文件/行级评论）。
pub fn build_review_markdown(repo: &str, number: i64, rv: &Value, lang: &str) -> String {
    let mut s = format!("## Review: {repo}#{number}\n\n");
    if let Some(score) = rv["score"].as_f64() {
        s.push_str(&format!("**Score: {score:.1}/10**"));
        if let Some(sz) = rv["size_label"].as_str().filter(|x| !x.is_empty()) {
            s.push_str(&format!(" · {sz}"));
            if let (Some(a), Some(d), Some(f)) = (
                rv["additions"].as_i64(),
                rv["deletions"].as_i64(),
                rv["files_changed"].as_i64(),
            ) {
                s.push_str(&format!(" (+{a}/-{d}, {f} files)"));
            }
        }
        s.push_str("\n\n");
    }
    // dimensions 在库里是 JSON 字符串（尺寸小，解析失败就跳过整节）
    if let Some(dims) = rv["dimensions"]
        .as_str()
        .and_then(|d| serde_json::from_str::<serde_json::Map<String, Value>>(d).ok())
        .filter(|d| !d.is_empty())
    {
        for (k, v) in &dims {
            let val = v.as_f64().map(|x| format!("{x}")).unwrap_or_default();
            s.push_str(&format!("- {}: {val}\n", dim_label(k, lang)));
        }
        s.push('\n');
    }
    if let Some(sum) = rv["summary"].as_str().filter(|x| !x.is_empty()) {
        s.push_str("### Summary\n\n");
        s.push_str(sum);
        s.push_str("\n\n");
    }
    if let Some(fl) = rv["flagged_files"]
        .as_str()
        .and_then(|f| serde_json::from_str::<Vec<Value>>(f).ok())
        .filter(|v| !v.is_empty())
    {
        s.push_str("### Flagged files\n\n");
        for f in fl {
            s.push_str(&format!(
                "- `{}` — {}\n",
                f["path"].as_str().unwrap_or("?"),
                f["issue"].as_str().unwrap_or("")
            ));
        }
        s.push('\n');
    }
    if let Some(comments) = rv["comments"].as_array().filter(|c| !c.is_empty()) {
        s.push_str("### Line comments\n\n");
        for c in comments {
            s.push_str(&format!(
                "- **[{}]** `{}`: {}\n",
                c["severity"].as_str().unwrap_or("other"),
                ocr_comment_location(c),
                c["content"].as_str().unwrap_or("")
            ));
        }
    }
    if let Some(error) = review_props_with_error(Some(rv), lang).1 {
        s.push_str(&format!(
            "\n> Review data warning: {}: {}\n",
            error.code, error.message
        ));
    }
    s.trim_end().to_string() + "\n"
}

/// OCR 评论位置格式化：path:start-end；start=end 只一个行号；都是 0 只留 path。
pub fn ocr_comment_location(c: &Value) -> String {
    let path = c["path"].as_str().unwrap_or("");
    let start = c["start_line"].as_i64().unwrap_or(0);
    let end = c["end_line"].as_i64().unwrap_or(0);
    if start == 0 && end == 0 {
        path.to_string()
    } else if start == end {
        format!("{path}:{start}")
    } else {
        format!("{path}:{start}-{end}")
    }
}

fn ocr_comment_rows_from(comments: &[Value]) -> Vec<OcrCommentRow> {
    let mut rows: Vec<OcrCommentRow> = comments
        .iter()
        .map(|c| OcrCommentRow {
            severity: c["severity"]
                .as_str()
                .filter(|s| !s.is_empty())
                .unwrap_or("other")
                .to_string(),
            category: c["category"]
                .as_str()
                .filter(|s| !s.is_empty())
                .unwrap_or("other")
                .to_string(),
            location: ocr_comment_location(c),
            content: c["content"].as_str().unwrap_or("").to_string(),
        })
        .collect();
    rows.sort_by_key(|c| severity_rank(&c.severity));
    rows
}

/// db.get_review 的 "comments" 数组 → 行级评论展示数据（按 severity 分组排序，组内保持原序）。
pub fn ocr_comment_rows(rv: &Value) -> Vec<OcrCommentRow> {
    json_field(rv, "comments")
        .and_then(|comments| comments.as_array().cloned())
        .map(|comments| ocr_comment_rows_from(&comments))
        .unwrap_or_default()
}

/// 体量行组装："XL（+2122/-23，24 个文件）"；label/增删行/文件数全缺时给空串。
pub fn size_line(rv: &Value, lang: &str) -> String {
    let label = rv["size_label"].as_str().unwrap_or("");
    let adds = rv["additions"].as_i64();
    let dels = rv["deletions"].as_i64();
    let files = rv["files_changed"].as_i64();
    if label.is_empty() && adds.is_none() && dels.is_none() && files.is_none() {
        return String::new();
    }
    let mut parts = Vec::new();
    if adds.is_some() || dels.is_some() {
        parts.push(format!("+{}/-{}", adds.unwrap_or(0), dels.unwrap_or(0)));
    }
    if let Some(f) = files {
        parts.push(trf(lang, "size_files", &[&f.to_string()]));
    }
    if parts.is_empty() {
        label.to_string()
    } else {
        let joined = parts.join(tr(lang, "list_sep"));
        if label.is_empty() {
            trf(lang, "size_wrap_fmt", &[&joined])
        } else {
            trf(lang, "size_full_fmt", &[label, &joined])
        }
    }
}

pub fn review_props(review: Option<&Value>, lang: &str) -> ReviewProps {
    review_props_with_error(review, lang).0
}

pub fn review_props_from_bundle(
    review: Option<&Value>,
    bundle: Option<crate::review::store::ReviewBundle>,
    lang: &str,
) -> (ReviewProps, Option<ViewError>) {
    let (mut props, error) = review_props_with_error(review, lang);
    let Some(bundle) = bundle else {
        return (props, error);
    };
    props.stale = bundle.stale;
    props.read_only = bundle.read_only;
    props.activity = bundle.activity;
    props.discussion = bundle.messages;
    props.run = bundle.run;
    props.has |= props.run.is_some();
    if let Some(report) = bundle.report {
        props.has = true;
        props.head_sha = report.head_sha.clone();
        props.summary = report.summary.clone();
        props.score = report.score.map(|score| score as f32);
        props.dimensions = report
            .dimensions
            .as_object()
            .map(|dimensions| {
                dimensions
                    .iter()
                    .map(|(key, value)| {
                        (
                            dim_label(key, lang).to_string(),
                            value.as_f64().unwrap_or(0.0) as f32,
                        )
                    })
                    .collect()
            })
            .unwrap_or_default();
        props.flagged = report
            .findings
            .iter()
            .flat_map(|finding| {
                finding
                    .citations
                    .iter()
                    .map(move |citation| format!("{} — {}", citation.path, finding.title))
            })
            .collect();
        if let Some(run) = &props.run {
            props.reviewed_at = run
                .finished_at
                .clone()
                .unwrap_or_else(|| run.updated_at.clone());
        }
        props.report = Some(report);
    }
    if let (Some(run), Some(report)) = (&props.run, &props.report) {
        if run.snapshot_id == report.snapshot_id {
            props.report_run_id = Some(run.id.clone());
        } else {
            props.report_run_id = props
                .activity
                .first()
                .map(|activity| activity.run_id.clone());
        }
    }
    (props, error)
}

pub fn review_props_from_projection(
    review: Option<&Value>,
    projection: crate::review::store::ReviewProjection,
    lang: &str,
) -> (ReviewProps, Option<ViewError>) {
    let report_run_id = projection.report_run_id;
    let (mut props, error) = review_props_from_bundle(review, Some(projection.bundle), lang);
    props.report_run_id = report_run_id;
    (props, error)
}

pub fn review_props_with_error(
    review: Option<&Value>,
    lang: &str,
) -> (ReviewProps, Option<ViewError>) {
    let Some(rv) = review else {
        return (ReviewProps::default(), None);
    };
    let mut error = None;
    let dims = keep_ok(
        json_field_shape(rv, "dimensions", "invalid_review_dimensions", false),
        &mut error,
    )
    .flatten()
    .and_then(|value| value.as_object().cloned())
    .unwrap_or_default();
    let dimensions = dims
        .iter()
        .map(|(k, v)| {
            (
                dim_label(k, lang).to_string(),
                v.as_f64().unwrap_or(0.0) as f32,
            )
        })
        .collect();
    let summary = rv["summary"].as_str().unwrap_or("").to_string();
    let flagged = keep_ok(
        json_field_shape(rv, "flagged_files", "invalid_review_flagged_files", true),
        &mut error,
    )
    .flatten()
    .and_then(|value| value.as_array().cloned())
    .unwrap_or_default()
    .iter()
    .map(|f| {
        format!(
            "{} — {}",
            f["path"].as_str().unwrap_or("?"),
            f["issue"].as_str().unwrap_or("")
        )
    })
    .collect();
    let comments_key = if rv.get("comments_raw").is_some_and(|value| !value.is_null()) {
        "comments_raw"
    } else {
        "comments"
    };
    let comments = keep_ok(
        json_field_shape(rv, comments_key, "invalid_review_comments", true),
        &mut error,
    )
    .flatten()
    .and_then(|value| value.as_array().cloned())
    .map(|comments| ocr_comment_rows_from(&comments))
    .unwrap_or_default();
    let scoring_version = rv["scoring_version"].as_str().unwrap_or("").to_string();
    let legacy_score = scoring_version != crate::reviewer::QUALITY_SCORING_VERSION;
    (
        ReviewProps {
            has: true,
            score: rv["score"].as_f64().map(|score| score as f32),
            dimensions,
            summary,
            size_line: size_line(rv, lang),
            flagged,
            reviewed_at: rv["reviewed_at"].as_str().unwrap_or("").to_string(),
            comments,
            head_sha: rv["head_sha"].as_str().unwrap_or("").to_string(),
            scoring_version,
            legacy_score,
            ..ReviewProps::default()
        },
        error,
    )
}

pub fn importance_props(row: Option<&Value>, lang: &str) -> ImportanceProps {
    importance_props_with_error(row, lang).0
}

pub fn importance_props_with_error(
    row: Option<&Value>,
    lang: &str,
) -> (ImportanceProps, Option<ViewError>) {
    let Some(row) = row else {
        return (ImportanceProps::default(), None);
    };
    let mut error = None;
    let raw_factors = keep_ok(
        json_field_shape(
            row,
            "importance_factors",
            "invalid_importance_factors",
            true,
        ),
        &mut error,
    )
    .flatten()
    .and_then(|value| value.as_array().cloned())
    .unwrap_or_default();
    let Some(score) = row["importance_score"].as_f64() else {
        return (ImportanceProps::default(), error);
    };
    let factors = raw_factors
        .iter()
        .map(|factor| {
            let key = factor["key"].as_str().unwrap_or("");
            let group = factor["group"].as_str().unwrap_or(key);
            let group = match group {
                "severity" => "how_bad",
                "reach" => "community",
                other => other,
            };
            let label_key = match group {
                "how_bad" => "importance_group_how_bad",
                "who_it_hits" => "importance_group_who_it_hits",
                "release" => "importance_group_release",
                "evidence" => "importance_group_evidence",
                "community" => "importance_group_community",
                "pr_signals" => "importance_group_pr_signals",
                "penalty" => "importance_group_penalty",
                _ => "importance_factor_unknown",
            };
            let evidence = factor["evidence"].as_str().unwrap_or("");
            let evidence = evidence
                .strip_prefix("智能校准: ")
                .or_else(|| evidence.strip_prefix("K3: "))
                .unwrap_or(evidence);
            let (reason, rule_evidence) = evidence
                .split_once(" | Rule evidence: ")
                .map(|(reason, rule)| (reason.to_string(), rule.to_string()))
                .unwrap_or_else(|| (evidence.to_string(), evidence.to_string()));
            ImportanceFactorProps {
                group: group.to_string(),
                label: tr(lang, label_key).to_string(),
                label_key: label_key.to_string(),
                points: factor["points"].as_i64().unwrap_or(0) as i32,
                max_points: factor["max_points"].as_u64().unwrap_or(0) as u32,
                evidence: reason,
                rule_evidence,
            }
        })
        .collect();
    let mut props = ImportanceProps {
        score: Some(score as f32),
        factors,
        groups: Vec::new(),
        method: row["importance_method"].as_str().unwrap_or("").to_string(),
        version: row["importance_version"].as_str().unwrap_or("").to_string(),
        updated_at: row["importance_updated_at"]
            .as_str()
            .unwrap_or("")
            .to_string(),
    };
    props.groups = importance_groups(&props, lang);
    (props, error)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn size_line_formats_and_handles_missing_fields() {
        let rv = serde_json::json!({
            "size_label": "XL", "additions": 2122, "deletions": 23, "files_changed": 24,
        });
        assert_eq!(size_line(&rv, "zh"), "XL（+2122/-23，24 个文件）");
        assert_eq!(size_line(&rv, "en"), "XL (+2122/-23, 24 files)");
        assert_eq!(size_line(&serde_json::json!({}), "zh"), "");
        assert_eq!(
            size_line(&serde_json::json!({"size_label": "S"}), "zh"),
            "S"
        );
        assert_eq!(
            size_line(
                &serde_json::json!({"additions": 10, "deletions": 2, "files_changed": 3}),
                "zh"
            ),
            "（+10/-2，3 个文件）"
        );
    }

    #[test]
    fn review_props_exposes_structured_dimensions_and_size() {
        let rv = serde_json::json!({
            "score": 8.0,
            "dimensions": "{\"readability\": 8, \"security\": 6}",
            "summary": "## 结论\n整体可用",
            "size_label": "M", "additions": 100, "deletions": 5, "files_changed": 4,
            "head_sha": "head-1", "scoring_version": "quality-v2"
        });
        let p = review_props(Some(&rv), "zh");
        assert!(p.has);
        assert_eq!(p.score, Some(8.0));
        assert_eq!(p.head_sha, "head-1");
        assert_eq!(p.scoring_version, "quality-v2");
        assert_eq!(p.size_line, "M（+100/-5，4 个文件）");
        assert!(p.dimensions.contains(&("可读性".to_string(), 8.0)));
        assert!(p.dimensions.contains(&("安全".to_string(), 6.0)));
        assert!(p.summary.contains("结论"));
        let pe = review_props(Some(&rv), "en");
        assert_eq!(pe.size_line, "M (+100/-5, 4 files)");
        assert!(pe.dimensions.contains(&("Readability".to_string(), 8.0)));
        assert!(pe.dimensions.contains(&("Security".to_string(), 6.0)));
        let p0 = review_props(None, "zh");
        assert!(!p0.has);
        assert!(p0.dimensions.is_empty());
        assert_eq!(p0.size_line, "");
        assert!(p0.score.is_none());
        assert_eq!(
            review_props(Some(&serde_json::json!({"score": 0.0})), "zh").score,
            Some(0.0)
        );
        assert!(
            review_props(Some(&serde_json::json!({"score": null})), "zh")
                .score
                .is_none()
        );
    }

    #[test]
    fn importance_props_distinguishes_missing_and_zero_scores() {
        assert!(importance_props(None, "zh").score.is_none());
        assert!(
            importance_props(Some(&serde_json::json!({})), "zh")
                .score
                .is_none()
        );
        let row = serde_json::json!({
            "importance_score": 0.0,
            "importance_factors": [
                {"key": "severity", "points": 0, "max_points": 50, "evidence": "K3: calibrated"},
                {"key": "reach", "points": 0, "max_points": 30, "evidence": "No issue"},
                {"group": "penalty", "key": "change_penalties", "points": -5, "max_points": 15, "evidence": "Model rationale | Rule evidence: raw evidence"}
            ],
            "importance_version": "v1",
            "importance_updated_at": "2026-11-27T00:00:00Z"
        });
        let props = importance_props(Some(&row), "zh");
        assert_eq!(props.score, Some(0.0));
        assert_eq!(props.factors.len(), 3);
        assert_eq!(props.factors[0].label, "缺陷严重度");
        assert_eq!(props.factors[0].label_key, "importance_group_how_bad");
        assert_eq!(props.factors[0].evidence, "calibrated");
        assert_eq!(props.factors[0].rule_evidence, "calibrated");
        assert_eq!(props.factors[1].label, "社区关注");
        assert_eq!(props.factors[2].label, "惩罚");
        assert_eq!(props.factors[2].evidence, "Model rationale");
        assert_eq!(props.factors[2].rule_evidence, "raw evidence");
        assert_eq!(props.factors[2].points, -5);
        assert_eq!(
            props
                .factors
                .iter()
                .map(|factor| factor.max_points)
                .collect::<Vec<_>>(),
            [50, 30, 15]
        );
        assert_eq!(props.version, "v1");
        let english = importance_props(Some(&row), "en");
        assert_eq!(english.factors[0].label, "How bad");
        assert_eq!(english.factors[1].label, "Community");
    }

    #[test]
    fn review_markdown_preserves_sections_and_locations() {
        let rv = serde_json::json!({
            "score": 8.0,
            "size_label": "M",
            "additions": 100,
            "deletions": 5,
            "files_changed": 4,
            "dimensions": "{\"readability\":8}",
            "summary": "Looks good",
            "flagged_files": "[{\"path\":\"src/lib.rs\",\"issue\":\"Needs validation\"}]",
            "comments": [
                {"severity":"high", "path":"src/lib.rs", "start_line":10, "end_line":12, "content":"Guard empty input"},
                {"severity":"low", "path":"src/other.rs", "content":"Fix typo"}
            ]
        });
        assert_eq!(
            build_review_markdown("o/r", 42, &rv, "zh"),
            "## Review: o/r#42\n\n\
**Score: 8.0/10** · M (+100/-5, 4 files)\n\n\
- 可读性: 8\n\n\
### Summary\n\n\
Looks good\n\n\
### Flagged files\n\n\
- `src/lib.rs` — Needs validation\n\n\
### Line comments\n\n\
- **[high]** `src/lib.rs:10-12`: Guard empty input\n\
- **[low]** `src/other.rs`: Fix typo\n"
        );
    }

    #[test]
    fn ocr_comment_rows_sorts_severity_stably_and_formats_locations() {
        let rv = serde_json::json!({
            "comments": [
                {"severity":"low", "category":"style", "path":"src/low.rs", "content":"low"},
                {"severity":"high", "category":"correctness", "path":"src/first.rs", "start_line":7, "end_line":7, "content":"first high"},
                {"severity":"critical", "category":"security", "path":"src/critical.rs", "start_line":2, "end_line":4, "content":"critical"},
                {"severity":"high", "category":"correctness", "path":"src/second.rs", "content":"second high"},
                {"path":"src/other.rs", "content":"defaults"}
            ]
        });
        let rows = ocr_comment_rows(&rv);
        assert_eq!(
            rows.iter()
                .map(|row| row.content.as_str())
                .collect::<Vec<_>>(),
            vec!["critical", "first high", "second high", "low", "defaults"]
        );
        assert_eq!(rows[0].location, "src/critical.rs:2-4");
        assert_eq!(rows[1].location, "src/first.rs:7");
        assert_eq!(rows[3].location, "src/low.rs");
        assert_eq!(rows[4].severity, "other");
        assert_eq!(rows[4].category, "other");
    }
}

#[cfg(test)]
mod serde_tests {
    use super::*;

    #[test]
    fn review_dimensions_keep_web_object_shape_and_accept_legacy_tuples() {
        let props = ReviewProps {
            has: true,
            score: Some(0.0),
            dimensions: vec![("Readability".into(), 8.0)],
            comments: vec![OcrCommentRow {
                severity: "high".into(),
                category: "correctness".into(),
                location: "src/lib.rs:7".into(),
                content: "Guard input".into(),
            }],
            ..ReviewProps::default()
        };
        let encoded = serde_json::to_value(&props).unwrap();
        assert_eq!(
            encoded["dimensions"],
            serde_json::json!([{"label": "Readability", "score": 8.0}])
        );
        assert_eq!(encoded["comments"][0]["location"], "src/lib.rs:7");
        let decoded: ReviewProps = serde_json::from_value(encoded).unwrap();
        assert_eq!(decoded, props);

        let mut legacy = serde_json::to_value(&props).unwrap();
        legacy["dimensions"] = serde_json::json!([["Readability", 8.0]]);
        let decoded: ReviewProps = serde_json::from_value(legacy).unwrap();
        assert_eq!(decoded.dimensions, props.dimensions);
    }
}

#[cfg(test)]
mod semantic_tests {
    use super::*;

    #[test]
    fn review_parse_errors_preserve_good_fields_and_mark_legacy_scores() {
        let (props, error) = review_props_with_error(
            Some(&serde_json::json!({
                "summary": "still readable",
                "dimensions": "not-json",
                "scoring_version": "legacy-v0"
            })),
            "en",
        );
        assert_eq!(props.summary, "still readable");
        assert!(props.legacy_score);
        assert_eq!(error.unwrap().code, "invalid_review_dimensions");

        let (current, _) = review_props_with_error(
            Some(&serde_json::json!({
                "scoring_version": crate::reviewer::QUALITY_SCORING_VERSION
            })),
            "en",
        );
        assert!(!current.legacy_score);
    }

    #[test]
    fn only_broken_comments_reach_sections_and_markdown_warning() {
        let review = serde_json::json!({
            "score": 8.0,
            "summary": "kept",
            "dimensions": "{}",
            "comments": null,
            "comments_raw": "not-json"
        });
        let (props, error) = review_props_with_error(Some(&review), "en");
        assert_eq!(props.summary, "kept");
        assert_eq!(error.as_ref().unwrap().code, "invalid_review_comments");
        let markdown = ReviewMarkdown::new("o/r", 7, &review, "en");
        assert_eq!(
            markdown.error.as_ref().unwrap().code,
            "invalid_review_comments"
        );
        assert!(
            markdown
                .markdown
                .contains("Review data warning: invalid_review_comments")
        );
    }

    #[test]
    fn importance_groups_share_order_fallbacks_zero_limits_and_parse_errors() {
        let (props, error) = importance_props_with_error(
            Some(&serde_json::json!({
                "importance_score": 0.0,
                "importance_factors": [
                    {"group": "penalty", "points": -5, "max_points": 0},
                    {"group": "mystery", "label": "Mystery", "points": 2, "max_points": 4},
                    {"group": "how_bad", "points": 7, "max_points": 10}
                ]
            })),
            "en",
        );
        assert!(error.is_none());
        assert_eq!(
            props
                .groups
                .iter()
                .map(|group| group.group.as_str())
                .collect::<Vec<_>>(),
            ["how_bad", "penalty", "mystery"]
        );
        assert_eq!(props.groups[0].label, "How bad");
        assert_eq!(props.groups[1].fraction, 0.0);
        assert_eq!(props.groups[2].label, "Other");

        let (props, error) = importance_props_with_error(
            Some(&serde_json::json!({
                "importance_score": 0.0,
                "importance_factors": "not-json"
            })),
            "en",
        );
        assert_eq!(props.score, Some(0.0));
        assert_eq!(error.unwrap().code, "invalid_importance_factors");
    }
}
