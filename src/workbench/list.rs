use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Map, Value};

use super::{PrKey, WorkbenchViewState, priority_label};

/// 数据库列表行的跨端展示契约；额外字段原样保留，避免 Web 丢失 Desktop 所需数据。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PrListRow {
    pub repo: String,
    pub number: i64,
    pub title: Option<String>,
    pub author: Option<String>,
    pub url: Option<String>,
    pub status: String,
    pub tags: String,
    pub role: String,
    pub on_board: i64,
    pub priority: i64,
    pub pinned: i64,
    pub ci_status: Option<String>,
    pub review_decision: Option<String>,
    pub turn: Option<String>,
    pub updated_at: Option<String>,
    pub recent_commits: Option<String>,
    pub extras_detail: Option<String>,
    pub source: String,
    pub author_orgs: String,
    pub score: Option<f64>,
    pub size_label: Option<String>,
    pub additions: Option<i64>,
    pub deletions: Option<i64>,
    pub importance_score: Option<f64>,
    pub importance_factors: Value,
    pub importance_version: Option<String>,
    pub importance_updated_at: Option<String>,
    pub importance_method: Option<String>,
    pub importance_input_hash: Option<String>,
    pub assignees: String,
    pub ci_head_sha: Option<String>,
    pub head_sha: Option<String>,
    pub review_head_sha: Option<String>,
    pub scoring_version: Option<String>,
    #[serde(default, skip_deserializing)]
    pub priority_label: String,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl PrListRow {
    pub fn key(&self) -> PrKey {
        PrKey::new(self.repo.clone(), self.number)
    }

    pub fn is_pinned(&self) -> bool {
        self.pinned == 1
    }

    pub fn is_on_board(&self) -> bool {
        self.on_board == 1
    }
}

/// 保持 `/api/v1/prs` 的数组响应，同时让 Web 与 Desktop 共用同一行模型。
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
#[serde(transparent)]
pub struct PrList(pub Vec<PrListRow>);

impl PrList {
    pub fn new(mut rows: Vec<PrListRow>) -> Self {
        for row in &mut rows {
            row.extra.remove("priority_label");
            row.priority_label = priority_label(row.priority).to_string();
        }
        Self(rows)
    }
}

impl<'de> Deserialize<'de> for PrList {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        Vec::<PrListRow>::deserialize(deserializer).map(Self::new)
    }
}

impl TryFrom<Vec<Value>> for PrList {
    type Error = serde_json::Error;

    fn try_from(rows: Vec<Value>) -> Result<Self, Self::Error> {
        rows.into_iter()
            .map(serde_json::from_value)
            .collect::<Result<Vec<_>, _>>()
            .map(Self::new)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PrListResponse {
    pub view: WorkbenchViewState,
    pub rows: PrList,
}

impl PrListResponse {
    pub fn new(rows: PrList, pending: bool) -> Self {
        let view = if pending {
            WorkbenchViewState::loading(!rows.0.is_empty()).with_pending()
        } else {
            WorkbenchViewState::ready(!rows.0.is_empty())
        };
        Self { view, rows }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::workbench::{ContentState, LoadState};

    fn database_row() -> Value {
        json!({
            "repo": "o/r",
            "number": 7,
            "title": "Fix cache",
            "author": "octocat",
            "url": "https://github.com/o/r/pull/7",
            "status": "pending",
            "tags": "[]",
            "role": "author",
            "on_board": 1,
            "priority": 2,
            "pinned": 0,
            "ci_status": "pending",
            "review_decision": null,
            "turn": "author",
            "updated_at": "2026-01-01T00:00:00Z",
            "recent_commits": "[]",
            "extras_detail": null,
            "source": "inbox",
            "author_orgs": "[\"acme\"]",
            "score": 0.0,
            "size_label": null,
            "additions": 10,
            "deletions": 2,
            "importance_score": 0.0,
            "importance_factors": [],
            "importance_version": null,
            "importance_updated_at": null,
            "importance_method": null,
            "importance_input_hash": null,
            "assignees": "[\"octocat\"]",
            "ci_head_sha": "head-1",
            "head_sha": "head-1",
            "review_head_sha": null,
            "scoring_version": null,
            "future_field": {"preserved": true}
        })
    }

    #[test]
    fn list_contract_round_trips_database_shape_and_identity() {
        let row = database_row();
        let list = PrList::try_from(vec![row.clone()]).unwrap();
        assert_eq!(list.0[0].key(), PrKey::new("o/r", 7));
        assert!(list.0[0].is_on_board());
        assert!(!list.0[0].is_pinned());
        assert_eq!(list.0[0].score, Some(0.0));
        assert_eq!(list.0[0].extra["future_field"]["preserved"], true);

        assert_eq!(list.0[0].priority_label, "P1");
        let encoded = serde_json::to_value(&list).unwrap();
        let mut expected = row;
        expected["priority_label"] = json!("P1");
        assert_eq!(encoded, json!([expected]));
        let decoded: PrList = serde_json::from_value(encoded).unwrap();
        assert_eq!(decoded, list);
    }

    #[test]
    fn list_contract_rejects_incomplete_rows_instead_of_fabricating_data() {
        assert!(PrList::try_from(vec![json!({"repo": "o/r", "number": 7})]).is_err());
    }

    #[test]
    fn list_view_distinguishes_empty_loading_and_ready_content() {
        let loading = PrListResponse::new(PrList::default(), true);
        assert_eq!(loading.view.load, LoadState::Loading);
        assert!(loading.view.pending);
        assert!(loading.view.is_empty());

        let ready = PrListResponse::new(PrList::try_from(vec![database_row()]).unwrap(), false);
        assert_eq!(ready.view.load, LoadState::Ready);
        assert_eq!(ready.view.content, ContentState::Complete);
        assert_eq!(ready.rows.0[0].priority_label, "P1");
    }
}
