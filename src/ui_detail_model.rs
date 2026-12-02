//! Detail-tab view models and pure formatting; no review execution logic.

use pr_desk_rs::github::CheckState;
use pr_desk_rs::i18n::{tr, trf};

use crate::state::{ImportanceFactorProps, ImportanceProps, dim_label};

pub const DIFF_PAGE_SIZE: usize = 500;

#[derive(Clone, Debug)]
pub struct CheckRow {
    pub name: String,
    pub status: String,
    pub conclusion: String,
    pub state: CheckState,
    pub url: String,
}

pub fn safe_http_url(value: &str) -> Option<String> {
    (value.starts_with("https://") || value.starts_with("http://")).then(|| value.to_string())
}

pub fn parse_checks_json(json: &str) -> Vec<CheckRow> {
    serde_json::from_str::<Vec<serde_json::Value>>(json)
        .unwrap_or_default()
        .iter()
        .map(|check| {
            let conclusion = check["conclusion"].as_str();
            let status = check["status"].as_str().or_else(|| {
                conclusion
                    .filter(|conclusion| !conclusion.is_empty())
                    .map(|_| "completed")
            });
            let state = CheckState::from_check_run(status, conclusion);
            let name = check["name"]
                .as_str()
                .or_else(|| check["title"].as_str())
                .unwrap_or("")
                .to_string();
            let conclusion_text = check["conclusion"]
                .as_str()
                .or_else(|| check["state"].as_str())
                .or_else(|| check["status"].as_str())
                .unwrap_or("")
                .to_string();
            let status_text = check["status"].as_str().unwrap_or("").to_string();
            let url = check["details_url"]
                .as_str()
                .or_else(|| check["url"].as_str())
                .and_then(safe_http_url)
                .unwrap_or_default();
            CheckRow {
                name,
                status: status_text,
                conclusion: if conclusion_text.is_empty() {
                    state.as_str().into()
                } else {
                    conclusion_text
                },
                state,
                url,
            }
        })
        .collect()
}

pub fn localized_check_rows(json: &str, lang: &str) -> Vec<CheckRow> {
    let mut rows = parse_checks_json(json);
    for (index, row) in rows.iter_mut().enumerate() {
        if row.name.is_empty() {
            row.name = trf(lang, "check_default_name", &[&(index + 1).to_string()]);
        }
        if row.status.is_empty() {
            row.status = tr(lang, "check_completed").into();
        }
        if row.conclusion.is_empty() {
            row.conclusion = tr(lang, "check_unknown").into();
        }
    }
    rows
}

pub fn parse_files_json(json: &str) -> Vec<(String, i64, i64)> {
    serde_json::from_str::<Vec<serde_json::Value>>(json)
        .unwrap_or_default()
        .iter()
        .map(|file| {
            (
                file["path"].as_str().unwrap_or("").to_string(),
                file["adds"].as_i64().unwrap_or(0),
                file["dels"].as_i64().unwrap_or(0),
            )
        })
        .collect()
}

pub const IMPORTANCE_GROUPS: &[&str] = &[
    "how_bad",
    "who_it_hits",
    "release",
    "evidence",
    "community",
    "pr_signals",
    "penalty",
];

#[derive(Clone, Debug)]
pub struct ImportanceGroupView {
    pub group: String,
    pub label: String,
    pub points: i32,
    pub max_points: u32,
    pub fraction: f32,
    pub factors: Vec<ImportanceFactorProps>,
}

pub fn importance_group_label(group: &str, lang: &str) -> String {
    let key = match group {
        "how_bad" => "importance_group_how_bad",
        "release" => "importance_group_release",
        "who_it_hits" => "importance_group_who_it_hits",
        "evidence" => "importance_group_evidence",
        "community" => "importance_group_community",
        "pr_signals" => "importance_group_pr_signals",
        "penalty" => "importance_group_penalty",
        _ => "importance_factor_unknown",
    };
    tr(lang, key).to_string()
}

pub fn importance_group_color(group: &str, dark: bool) -> egui::Color32 {
    use egui::Color32;
    match (group, dark) {
        ("how_bad", true) => Color32::from_rgb(248, 81, 73),
        ("how_bad", false) => Color32::from_rgb(207, 34, 46),
        ("release", true) => Color32::from_rgb(210, 153, 34),
        ("release", false) => Color32::from_rgb(154, 103, 0),
        ("who_it_hits", true) => Color32::from_rgb(88, 166, 255),
        ("who_it_hits", false) => Color32::from_rgb(9, 105, 218),
        ("evidence", true) => Color32::from_rgb(126, 200, 80),
        ("evidence", false) => Color32::from_rgb(63, 140, 40),
        ("community", true) => Color32::from_rgb(219, 131, 209),
        ("community", false) => Color32::from_rgb(163, 63, 163),
        ("pr_signals", true) => Color32::from_rgb(57, 197, 215),
        ("pr_signals", false) => Color32::from_rgb(9, 130, 150),
        _ if dark => Color32::from_gray(120),
        _ => Color32::from_gray(150),
    }
}

pub fn importance_group_views(
    importance: &ImportanceProps,
    lang: &str,
) -> Vec<ImportanceGroupView> {
    let mut names: Vec<String> = IMPORTANCE_GROUPS
        .iter()
        .map(|group| (*group).into())
        .collect();
    for factor in &importance.factors {
        if !names.contains(&factor.group) {
            names.push(factor.group.clone());
        }
    }
    names
        .into_iter()
        .filter_map(|group| {
            let factors: Vec<_> = importance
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
            Some(ImportanceGroupView {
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

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ImportanceSummarySegment {
    pub group_index: usize,
    pub fraction: f32,
    pub penalty: bool,
}

pub fn importance_summary_segments(
    groups: &[ImportanceGroupView],
) -> Vec<ImportanceSummarySegment> {
    let positive = groups.iter().map(|group| group.points.max(0)).sum::<i32>();
    let penalty = groups
        .iter()
        .map(|group| (-group.points).max(0))
        .sum::<i32>();
    let units = positive.max(pr_desk_rs::importance::MAX_RAW_SCORE as i32) + penalty;
    if units <= 0 {
        return Vec::new();
    }
    groups
        .iter()
        .enumerate()
        .filter(|(_, group)| group.points != 0)
        .map(|(group_index, group)| ImportanceSummarySegment {
            group_index,
            fraction: group.points.unsigned_abs() as f32 / units as f32,
            penalty: group.points < 0,
        })
        .collect()
}

pub fn importance_score_note(raw_points: i32, lang: &str) -> Option<String> {
    let key = if raw_points > pr_desk_rs::importance::MAX_RAW_SCORE as i32 {
        "importance_score_capped"
    } else if raw_points < 0 {
        "importance_score_clamped"
    } else {
        return None;
    };
    let raw = format!("{:.1}", raw_points as f32 / 10.0);
    Some(trf(lang, key, &[&raw]))
}

pub fn quality_score_text(score: Option<f32>) -> String {
    score
        .filter(|score| score.is_finite())
        .map_or_else(|| "—".into(), |score| format!("{score:.1}"))
}

pub fn quality_dimensions_title(lang: &str) -> String {
    let dimensions = pr_desk_rs::reviewer::QUALITY_DIMENSION_SPECS
        .iter()
        .map(|spec| {
            let percent = spec.weight * 100.0;
            let percent = if percent.fract() == 0.0 {
                format!("{percent:.0}")
            } else {
                percent.to_string()
            };
            trf(
                lang,
                "review_dimension_weight",
                &[&dim_label(spec.key, lang), &percent],
            )
        })
        .collect::<Vec<_>>()
        .join(" · ");
    trf(lang, "review_dimensions", &[&dimensions])
}

pub fn quality_dimension_label(label: &str, lang: &str) -> String {
    pr_desk_rs::reviewer::QUALITY_DIMENSION_SPECS
        .iter()
        .find(|spec| {
            spec.key == label
                || dim_label(spec.key, "zh") == label
                || dim_label(spec.key, "en") == label
        })
        .map(|spec| dim_label(spec.key, lang).into_owned())
        .unwrap_or_else(|| label.to_string())
}

pub fn quality_provenance_labels(
    scoring_version: &str,
    review_head: &str,
    current_head: &str,
    lang: &str,
) -> Vec<&'static str> {
    let mut labels = Vec::new();
    if scoring_version != pr_desk_rs::reviewer::QUALITY_SCORING_VERSION {
        labels.push(tr(lang, "review_legacy_score"));
    }
    if pr_desk_rs::workbench::head_is_stale(current_head, review_head) {
        labels.push(tr(lang, "review_stale_head"));
    }
    labels
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DiffPage {
    pub start: usize,
    pub end: usize,
    pub total: usize,
    pub previous: Option<usize>,
    pub next: Option<usize>,
}

pub fn diff_page(total: usize, offset: usize) -> DiffPage {
    let start = offset.min(total);
    let end = start.saturating_add(DIFF_PAGE_SIZE).min(total);
    DiffPage {
        start,
        end,
        total,
        previous: (start > 0).then(|| start.saturating_sub(DIFF_PAGE_SIZE)),
        next: (end < total).then_some(end),
    }
}

pub fn elapsed_text(seconds: u64) -> String {
    let hours = seconds / 3600;
    let minutes = (seconds % 3600) / 60;
    let seconds = seconds % 60;
    if hours > 0 {
        format!("{hours:02}:{minutes:02}:{seconds:02}")
    } else {
        format!("{minutes:02}:{seconds:02}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn factor(group: &str, points: i32, max_points: u32) -> ImportanceFactorProps {
        ImportanceFactorProps {
            group: group.into(),
            label: group.into(),
            points,
            max_points,
            ..Default::default()
        }
    }

    #[test]
    fn importance_uses_shared_order_appends_unknown_and_ignores_empty_groups() {
        let importance = ImportanceProps {
            score: Some(0.0),
            factors: vec![
                factor("release", 10, 10),
                factor("how_bad", 20, 30),
                factor("mystery", -5, 5),
            ],
            ..Default::default()
        };
        let groups = importance_group_views(&importance, "en");
        assert_eq!(
            groups
                .iter()
                .map(|group| group.group.as_str())
                .collect::<Vec<_>>(),
            ["how_bad", "release", "mystery"]
        );
        assert_eq!(groups[0].points, 20);
        assert_eq!(groups[2].points, -5);
        let segments = importance_summary_segments(&groups);
        assert_eq!(segments.len(), 3);
        assert!(segments.iter().all(|segment| segment.fraction > 0.0));
        assert!(segments.iter().map(|segment| segment.fraction).sum::<f32>() <= 1.0);
        assert_eq!(quality_score_text(None), "—");
        assert_eq!(quality_score_text(Some(0.0)), "0.0");
        assert_eq!(quality_score_text(Some(f32::NAN)), "—");
        let fallback = ImportanceProps {
            factors: vec![ImportanceFactorProps {
                group: "how_bad".into(),
                label: "Severity".into(),
                label_key: "unknown_label_key".into(),
                ..Default::default()
            }],
            ..Default::default()
        };
        assert_eq!(importance_group_views(&fallback, "en")[0].label, "Severity");
    }

    #[test]
    fn checks_preserve_raw_status_conclusion_url_and_legacy_normalization() {
        let rows = localized_check_rows(&serde_json::json!([
            {"name":"build","status":"completed","conclusion":"success","details_url":"https://github.com/o/r/actions/1"},
            {"title":"pending","status":"in_progress","conclusion":null},
            {"name":"legacy","conclusion":"neutral"},
            {"name":"unsafe","conclusion":"failure","url":"javascript:alert(1)"}
        ]).to_string(), "en");
        assert_eq!(rows[0].status, "completed");
        assert_eq!(rows[0].conclusion, "success");
        assert!(rows[0].url.starts_with("https://"));
        assert_eq!(rows[1].state, CheckState::Pending);
        assert_eq!(rows[2].state, CheckState::Success);
        assert!(rows[3].url.is_empty());
    }

    #[test]
    fn quality_labels_provenance_and_elapsed_keep_existing_contracts() {
        for lang in ["zh", "en"] {
            let title = quality_dimensions_title(lang);
            for spec in pr_desk_rs::reviewer::QUALITY_DIMENSION_SPECS {
                let label = dim_label(spec.key, lang);
                assert!(title.contains(label.as_ref()));
                assert_eq!(quality_dimension_label(spec.key, lang), label);
                assert_eq!(
                    quality_dimension_label(dim_label(spec.key, "zh").as_ref(), lang),
                    label
                );
                assert_eq!(
                    quality_dimension_label(dim_label(spec.key, "en").as_ref(), lang),
                    label
                );
            }
        }
        let current = pr_desk_rs::reviewer::QUALITY_SCORING_VERSION;
        assert!(quality_provenance_labels(current, "head-a", "head-a", "en").is_empty());
        assert_eq!(
            quality_provenance_labels("legacy", "head-a", "head-b", "en"),
            vec!["Legacy score", "Review of an older head"]
        );
        assert_eq!(elapsed_text(65), "01:05");
        assert_eq!(elapsed_text(3661), "01:01:01");
    }

    #[test]
    fn diff_pages_cover_empty_boundaries_and_last_page() {
        assert_eq!(
            diff_page(0, 0),
            DiffPage {
                start: 0,
                end: 0,
                total: 0,
                previous: None,
                next: None
            }
        );
        assert_eq!(diff_page(500, 0).next, None);
        assert_eq!(diff_page(501, 0).next, Some(500));
        let last = diff_page(501, 500);
        assert_eq!((last.start, last.end, last.previous), (500, 501, Some(0)));
        assert_eq!(last.next, None);
        assert_eq!(diff_page(10, 999).start, 10);
    }
}
