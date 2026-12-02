//! PR list view assembly: grouping, full bidirectional sorting and keyboard order.

use std::collections::BTreeMap;

use serde_json::Value;

use crate::state::{App, FlatItem, filtered_view};
use pr_desk_rs::i18n::tr;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum GroupMode {
    #[default]
    Status,
    Repository,
    Priority,
}

impl GroupMode {
    pub fn label_key(self) -> &'static str {
        match self {
            Self::Status => "group_status",
            Self::Repository => "group_repo",
            Self::Priority => "group_priority",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ViewGroup {
    pub key: String,
    pub title: String,
    pub rows: Vec<usize>,
    pub collapsed: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ListDensity {
    Wide,
    Medium,
    Compact,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ListLayout {
    pub density: ListDensity,
    pub row_height: f32,
    pub separate_status: bool,
    pub separate_updated: bool,
}

pub fn list_layout(width: f32) -> ListLayout {
    if width >= 1120.0 {
        ListLayout {
            density: ListDensity::Wide,
            row_height: 84.0,
            separate_status: true,
            separate_updated: true,
        }
    } else if width >= 760.0 {
        ListLayout {
            density: ListDensity::Medium,
            row_height: 96.0,
            separate_status: false,
            separate_updated: true,
        }
    } else {
        ListLayout {
            density: ListDensity::Compact,
            row_height: 116.0,
            separate_status: false,
            separate_updated: false,
        }
    }
}

pub fn priority_label(priority: i64, lang: &str) -> String {
    let label = pr_desk_rs::workbench::priority_label(priority);
    if label.is_empty() {
        tr(lang, "priority_unset").into()
    } else {
        label.into()
    }
}

fn sort_rows(rows: &[Value], indices: &mut [usize], sort_col: &str, sort_asc: bool) {
    indices.sort_by(|a, b| {
        pr_desk_rs::compare_rows(&rows[*a], &rows[*b], sort_col, sort_asc)
            .then_with(|| {
                let ar = rows[*a]["repo"].as_str().unwrap_or("");
                let br = rows[*b]["repo"].as_str().unwrap_or("");
                ar.cmp(br)
            })
            .then_with(|| {
                rows[*a]["number"]
                    .as_i64()
                    .unwrap_or(0)
                    .cmp(&rows[*b]["number"].as_i64().unwrap_or(0))
            })
    });
}

fn make_group(
    key: String,
    title: String,
    rows: &[Value],
    mut indices: Vec<usize>,
    sort_col: &str,
    sort_asc: bool,
    collapsed: &std::collections::HashSet<String>,
) -> Option<ViewGroup> {
    if indices.is_empty() {
        return None;
    }
    sort_rows(rows, &mut indices, sort_col, sort_asc);
    let collapsed = collapsed.contains(&key);
    Some(ViewGroup {
        key,
        title,
        rows: indices,
        collapsed,
    })
}

pub fn build_view(
    rows: &[Value],
    filter: &str,
    min_score: f32,
    group_mode: GroupMode,
    sort_col: &str,
    sort_asc: bool,
    lang: &str,
    collapsed: &std::collections::HashSet<String>,
) -> Vec<ViewGroup> {
    let visible = filtered_view(rows, filter, min_score);
    match group_mode {
        GroupMode::Status => {
            let filtered: Vec<Value> = visible.iter().map(|index| rows[*index].clone()).collect();
            pr_desk_rs::build_sections(&filtered, lang, sort_col, sort_asc)
                .into_iter()
                .filter_map(|section| {
                    let indices = section
                        .idxs
                        .into_iter()
                        .map(|index| visible[index])
                        .collect();
                    make_group(
                        section.key.into(),
                        section.title,
                        rows,
                        indices,
                        sort_col,
                        sort_asc,
                        collapsed,
                    )
                })
                .collect()
        }
        GroupMode::Repository => {
            let mut groups: BTreeMap<String, Vec<usize>> = BTreeMap::new();
            for index in visible {
                groups
                    .entry(rows[index]["repo"].as_str().unwrap_or("").to_string())
                    .or_default()
                    .push(index);
            }
            groups
                .into_iter()
                .filter_map(|(repo, indices)| {
                    make_group(
                        format!("repo:{repo}"),
                        repo,
                        rows,
                        indices,
                        sort_col,
                        sort_asc,
                        collapsed,
                    )
                })
                .collect()
        }
        GroupMode::Priority => {
            let mut groups: BTreeMap<i64, Vec<usize>> = BTreeMap::new();
            for index in visible {
                groups
                    .entry(rows[index]["priority"].as_i64().unwrap_or(0))
                    .or_default()
                    .push(index);
            }
            groups
                .into_iter()
                .filter_map(|(priority, indices)| {
                    make_group(
                        format!("priority:{priority}"),
                        priority_label(priority, lang),
                        rows,
                        indices,
                        sort_col,
                        sort_asc,
                        collapsed,
                    )
                })
                .collect()
        }
    }
}

pub fn set_checked(selection: &mut Vec<(String, i64)>, key: &(String, i64), checked: bool) {
    let present = pr_desk_rs::selection::is_selected(selection, key);
    if checked && !present {
        selection.push(key.clone());
    } else if !checked && present {
        selection.retain(|selected| selected != key);
    }
}

pub fn set_group_checked(
    selection: &mut Vec<(String, i64)>,
    keys: &[(String, i64)],
    checked: bool,
) {
    for key in keys {
        set_checked(selection, key, checked);
    }
}

pub fn apply_view(app: &mut App, group_mode: GroupMode) {
    let groups = build_view(
        &app.rows,
        &app.filter,
        app.min_score,
        group_mode,
        &app.sort_col,
        app.sort_asc,
        &app.cfg.language,
        &app.collapsed,
    );
    let mut flat = Vec::new();
    let mut visible = Vec::new();
    for group in groups {
        flat.push(FlatItem::Header {
            key: group.key,
            title: group.title,
            count: group.rows.len(),
        });
        if group.collapsed {
            continue;
        }
        for rows_idx in group.rows {
            let row = &app.rows[rows_idx];
            visible.push((
                row["repo"].as_str().unwrap_or("").to_string(),
                row["number"].as_i64().unwrap_or(0),
            ));
            flat.push(FlatItem::Row { rows_idx });
        }
    }
    let keys: Vec<_> = app
        .rows
        .iter()
        .map(|row| {
            (
                row["repo"].as_str().unwrap_or("").to_string(),
                row["number"].as_i64().unwrap_or(0),
            )
        })
        .collect();
    pr_desk_rs::selection::retain_existing(&mut app.selection, &keys);
    if app.anchor.as_ref().is_some_and(|key| !keys.contains(key)) {
        app.anchor = None;
    }
    app.flat = flat;
    app.view_visible = visible;
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn rows() -> Vec<Value> {
        vec![
            json!({"repo":"acme/zeta","number":2,"title":"Second","status":"pending","priority":2,"score":0.0,"updated_at":"2026-01-01T00:00:00Z"}),
            json!({"repo":"acme/orbit","number":1,"title":"First","status":"reviewed","priority":1,"score":9.0,"updated_at":"2026-01-03T00:00:00Z"}),
            json!({"repo":"acme/orbit","number":3,"title":"Third","status":"pending","priority":0,"score":null,"updated_at":"2026-01-02T00:00:00Z"}),
        ]
    }

    #[test]
    fn repository_and_priority_groups_keep_full_metadata_and_sort_direction() {
        let rows = rows();
        let collapsed = Default::default();
        let repos = build_view(
            &rows,
            "",
            0.0,
            GroupMode::Repository,
            "upd",
            false,
            "en",
            &collapsed,
        );
        assert_eq!(
            repos
                .iter()
                .map(|group| group.title.as_str())
                .collect::<Vec<_>>(),
            ["acme/orbit", "acme/zeta"]
        );
        assert_eq!(repos[0].rows, [1, 2]);
        let repos_asc = build_view(
            &rows,
            "",
            0.0,
            GroupMode::Repository,
            "upd",
            true,
            "en",
            &collapsed,
        );
        assert_eq!(repos_asc[0].rows, [2, 1]);
        let priorities = build_view(
            &rows,
            "",
            0.0,
            GroupMode::Priority,
            "score",
            false,
            "en",
            &collapsed,
        );
        assert_eq!(
            priorities
                .iter()
                .map(|group| group.title.as_str())
                .collect::<Vec<_>>(),
            ["—", "P0", "P1"]
        );
        assert_eq!(priorities[1].rows, [1]);
        assert_eq!(priorities[2].rows, [0]);
    }

    #[test]
    fn missing_scores_are_last_in_both_directions_and_zero_is_not_missing() {
        let mut rows = rows();
        for row in &mut rows {
            row["repo"] = json!("acme/orbit");
        }
        let collapsed = Default::default();
        for (ascending, expected) in [(true, [0, 1, 2]), (false, [1, 0, 2])] {
            let groups = build_view(
                &rows,
                "",
                0.0,
                GroupMode::Repository,
                "score",
                ascending,
                "en",
                &collapsed,
            );
            let orbit = groups
                .iter()
                .find(|group| group.title == "acme/orbit")
                .unwrap();
            assert_eq!(orbit.rows, expected);
        }
    }

    #[test]
    fn explicit_checked_is_independent_and_group_updates_do_not_duplicate() {
        let first = ("o/r".into(), 1);
        let second = ("o/r".into(), 2);
        let third = ("o/r".into(), 3);
        let mut checked = Vec::new();
        set_checked(&mut checked, &first, true);
        set_group_checked(
            &mut checked,
            &[first.clone(), second.clone(), third.clone()],
            true,
        );
        assert_eq!(checked, [first.clone(), second.clone(), third.clone()]);
        set_checked(&mut checked, &second, false);
        assert_eq!(checked, [first.clone(), third.clone()]);
        set_group_checked(&mut checked, &[first, third], false);
        assert!(checked.is_empty());
    }

    #[test]
    fn narrow_layout_reflows_instead_of_dropping_row_content() {
        assert!(list_layout(1280.0).separate_status);
        assert!(!list_layout(900.0).separate_status);
        assert!(list_layout(900.0).separate_updated);
        assert!(!list_layout(500.0).separate_updated);
        assert!(list_layout(500.0).row_height > list_layout(1280.0).row_height);
    }
}
