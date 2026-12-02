use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{
    ContentState, ImportanceProps, LoadState, PrKey, ReviewProps, ViewError, WorkbenchSection,
    WorkbenchViewState, head_is_stale, priority_label,
};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct PlainConvoEntry {
    pub kind: String,
    pub author: String,
    pub time: String,
    #[serde(default, alias = "raw_time")]
    pub timestamp: String,
    pub text: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct AgentFindingRow {
    pub id: i64,
    pub fingerprint: String,
    pub severity: String,
    pub category: String,
    pub location: String,
    pub title: String,
    pub evidence: String,
    pub suggestion: String,
    pub status: String,
    pub human_status: String,
    pub resolution_note: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct AgentDecisionRow {
    pub id: i64,
    pub run_id: i64,
    pub kind: String,
    pub title: String,
    pub context: String,
    pub options: Vec<(String, String)>,
    pub status: String,
    pub result: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct AgentReviewProps {
    pub has: bool,
    pub run_id: i64,
    pub session_id: String,
    pub status: String,
    pub requested_head_sha: String,
    pub reviewed_head_sha: String,
    pub verdict: String,
    pub summary: String,
    pub validation: String,
    pub error: String,
    pub stale: bool,
    pub findings: Vec<AgentFindingRow>,
    pub decisions: Vec<AgentDecisionRow>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct PrDetailErrors {
    pub conversation: Option<ViewError>,
    pub checks: Option<ViewError>,
    pub importance: Option<ViewError>,
    pub review: Option<ViewError>,
}

/// Desktop worker 的详情负载；完整跨端 API 模型是 `PrDetail`。
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct PrDetailData {
    pub repo: String,
    pub number: i64,
    pub title: String,
    pub author: String,
    pub state: String,
    pub ci: String,
    pub updated: String,
    pub priority: i32,
    pub pinned: bool,
    pub on_board: bool,
    pub convo: Vec<PlainConvoEntry>,
    #[serde(
        rename = "checks",
        default,
        serialize_with = "json_array::serialize_checks",
        deserialize_with = "json_array::deserialize"
    )]
    pub checks_json: String,
    #[serde(
        rename = "files",
        default,
        serialize_with = "json_array::serialize",
        deserialize_with = "json_array::deserialize"
    )]
    pub files_json: String,
    pub importance: ImportanceProps,
    pub review: ReviewProps,
    #[serde(skip)]
    pub agent_review: AgentReviewProps,
    pub review_status: String,
    pub review_progress: String,
    pub head_sha: String,
    #[serde(skip)]
    pub errors: PrDetailErrors,
}

impl PrDetailData {
    pub fn key(&self) -> PrKey {
        PrKey::new(self.repo.clone(), self.number)
    }

    pub fn is_stale_for(&self, current_head: &str) -> bool {
        head_is_stale(current_head, &self.head_sha)
    }

    pub fn review_is_stale(&self) -> bool {
        self.review.has && head_is_stale(&self.head_sha, &self.review.head_sha)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct PrDetailSections {
    pub conversation: WorkbenchSection<Vec<PlainConvoEntry>>,
    pub checks: WorkbenchSection<Vec<Value>>,
    pub files: WorkbenchSection<Vec<Value>>,
    pub importance: WorkbenchSection<ImportanceProps>,
    pub review: WorkbenchSection<ReviewProps>,
}

fn apply_section_error<T>(
    section: &mut WorkbenchSection<T>,
    error: Option<&ViewError>,
    has_content: bool,
) {
    let Some(error) = error else { return };
    section.state.load = LoadState::Error;
    section.state.content = if has_content {
        ContentState::Complete
    } else {
        ContentState::Empty
    };
    section.state.error = Some(error.clone());
}

impl PrDetailSections {
    fn new(detail: &PrDetailData, row: &Value, has_diff: bool) -> Self {
        let mut conversation =
            WorkbenchSection::ready(detail.convo.clone(), !detail.convo.is_empty());
        apply_section_error(
            &mut conversation,
            detail.errors.conversation.as_ref(),
            !detail.convo.is_empty(),
        );
        let ci_stale = row["ci_status"]
            .as_str()
            .is_some_and(|status| !status.is_empty())
            && head_is_stale(&detail.head_sha, row["ci_head_sha"].as_str().unwrap_or(""));
        let mut checks = match json_array::parse(&detail.checks_json) {
            Ok(items) => {
                let items = json_array::normalized_checks(items);
                let pending = items
                    .iter()
                    .any(|check| check["normalized"].as_str() == Some("pending"));
                let mut section = WorkbenchSection::ready(items.clone(), !items.is_empty());
                section.state.pending = pending;
                section
            }
            Err(error) => WorkbenchSection::failed("invalid_checks_json", error),
        };
        checks.state.stale = ci_stale;
        let has_checks = checks.data.as_ref().is_some_and(|items| !items.is_empty());
        apply_section_error(&mut checks, detail.errors.checks.as_ref(), has_checks);

        let mut files = match json_array::parse(&detail.files_json) {
            Ok(items) => WorkbenchSection::ready(items.clone(), !items.is_empty()),
            Err(error) => WorkbenchSection::failed("invalid_files_json", error),
        };
        files.state.pending = !has_diff;

        let mut importance = if detail.importance.score.is_some() {
            WorkbenchSection::ready(detail.importance.clone(), true)
        } else {
            WorkbenchSection {
                state: WorkbenchViewState::ready(false).with_pending(),
                data: None,
            }
        };
        importance.state.pending = detail.importance.score.is_none();
        apply_section_error(
            &mut importance,
            detail.errors.importance.as_ref(),
            detail.importance.score.is_some(),
        );

        let mut review = match detail.review_status.as_str() {
            "running" | "queued" => WorkbenchSection {
                state: WorkbenchViewState::loading(detail.review.has).with_pending(),
                data: detail.review.has.then(|| detail.review.clone()),
            },
            "failed" => WorkbenchSection {
                state: WorkbenchViewState::failed(
                    "review_failed",
                    if detail.review_progress.is_empty() {
                        "review failed".to_string()
                    } else {
                        detail.review_progress.clone()
                    },
                    detail.review.has,
                ),
                data: detail.review.has.then(|| detail.review.clone()),
            },
            _ => WorkbenchSection {
                state: WorkbenchViewState::ready(detail.review.has),
                data: detail.review.has.then(|| detail.review.clone()),
            },
        };
        review.state.stale = detail.review_is_stale();
        apply_section_error(
            &mut review,
            detail.errors.review.as_ref(),
            detail.review.has,
        );

        Self {
            conversation,
            checks,
            files,
            importance,
            review,
        }
    }

    fn overall_view(&self) -> WorkbenchViewState {
        let states = [
            &self.conversation.state,
            &self.checks.state,
            &self.files.state,
            &self.importance.state,
            &self.review.state,
        ];
        let partial =
            states.iter().any(|state| state.load == LoadState::Error) || self.files.state.pending;
        WorkbenchViewState {
            load: LoadState::Ready,
            content: if partial {
                ContentState::Partial
            } else {
                ContentState::Complete
            },
            pending: states.iter().any(|state| state.pending),
            stale: states.iter().any(|state| state.stale),
            error: None,
        }
    }
}

/// 完整详情契约。旧字段保持扁平，新增字段只提供语义，不嵌套包装旧客户端。
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct PrDetail {
    #[serde(flatten)]
    pub detail: PrDetailData,
    #[serde(default = "default_workflow_status")]
    pub status: String,
    pub url: String,
    pub updated_at: String,
    pub has_diff: bool,
    #[serde(default)]
    pub priority_label: String,
    #[serde(default)]
    pub view: WorkbenchViewState,
    #[serde(default)]
    pub sections: PrDetailSections,
}

impl std::ops::Deref for PrDetail {
    type Target = PrDetailData;

    fn deref(&self) -> &Self::Target {
        &self.detail
    }
}

impl std::ops::DerefMut for PrDetail {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.detail
    }
}

fn default_workflow_status() -> String {
    "pending".into()
}

impl PrDetail {
    pub fn new(detail: PrDetailData, row: &Value, has_diff: bool) -> Self {
        let sections = PrDetailSections::new(&detail, row, has_diff);
        let view = sections.overall_view();
        Self {
            priority_label: priority_label(detail.priority.into()).to_string(),
            status: row["status"].as_str().unwrap_or("pending").to_string(),
            url: row["url"].as_str().unwrap_or("").to_string(),
            updated_at: row["updated_at"].as_str().unwrap_or("").to_string(),
            has_diff,
            detail,
            view,
            sections,
        }
    }
}

pub type PrDetailResponse = PrDetail;

pub(crate) mod json_array {
    use serde::{Deserialize, Deserializer, Serialize, Serializer};
    use serde_json::Value;

    use crate::github::CheckState;

    pub(crate) fn parse(json: &str) -> Result<Vec<Value>, String> {
        let value: Value = serde_json::from_str(json).map_err(|error| error.to_string())?;
        value
            .as_array()
            .cloned()
            .ok_or_else(|| "expected a JSON array".into())
    }

    pub(crate) fn normalized_checks(items: Vec<Value>) -> Vec<Value> {
        items
            .into_iter()
            .map(|mut check| {
                if let Some(object) = check.as_object_mut() {
                    let raw_status = object
                        .get("raw_status")
                        .cloned()
                        .unwrap_or_else(|| object.get("status").cloned().unwrap_or(Value::Null));
                    let raw_conclusion =
                        object.get("raw_conclusion").cloned().unwrap_or_else(|| {
                            object.get("conclusion").cloned().unwrap_or(Value::Null)
                        });
                    let legacy_status = raw_status.as_str().or_else(|| {
                        raw_conclusion
                            .as_str()
                            .filter(|conclusion| !conclusion.is_empty())
                            .map(|_| "completed")
                    });
                    let normalized =
                        CheckState::from_check_run(legacy_status, raw_conclusion.as_str());
                    object.insert("conclusion".into(), Value::from(normalized.as_str()));
                    object.insert("raw_status".into(), raw_status);
                    object.insert("raw_conclusion".into(), raw_conclusion);
                    object.insert("normalized".into(), Value::from(normalized.as_str()));
                }
                check
            })
            .collect()
    }

    pub fn serialize_checks<S>(json: &str, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        parse(json)
            .map(normalized_checks)
            .unwrap_or_default()
            .serialize(serializer)
    }

    pub fn serialize<S>(json: &str, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        parse(json).unwrap_or_default().serialize(serializer)
    }

    pub fn deserialize<'de, D>(deserializer: D) -> Result<String, D::Error>
    where
        D: Deserializer<'de>,
    {
        let value = Value::deserialize(deserializer)?;
        let items = match value {
            Value::String(json) => parse(&json).map_err(serde::de::Error::custom)?,
            Value::Array(items) => items,
            _ => return Err(serde::de::Error::custom("expected a JSON array")),
        };
        serde_json::to_string(&items).map_err(serde::de::Error::custom)
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn detail() -> PrDetailData {
        PrDetailData {
            repo: "o/r".into(),
            number: 7,
            title: "Fix cache".into(),
            author: "octocat".into(),
            state: "open".into(),
            ci: "pending".into(),
            updated: "2h".into(),
            priority: 2,
            pinned: true,
            on_board: false,
            convo: vec![PlainConvoEntry {
                kind: "comment".into(),
                author: "reviewer".into(),
                time: "1h".into(),
                timestamp: "2026-01-01T00:00:00Z".into(),
                text: "Looks good".into(),
            }],
            checks_json: json!([{
                "name": "test",
                "status": "in_progress",
                "conclusion": null,
                "details_url": "https://github.com/o/r/actions/1"
            }])
            .to_string(),
            files_json: json!([{"path": "src/lib.rs", "adds": 3, "dels": 1}]).to_string(),
            importance: ImportanceProps {
                score: Some(0.0),
                ..ImportanceProps::default()
            },
            review: ReviewProps {
                has: true,
                score: Some(8.0),
                dimensions: vec![("Readability".into(), 8.0)],
                head_sha: "head-0".into(),
                ..ReviewProps::default()
            },
            review_status: "running".into(),
            review_progress: "Checking".into(),
            head_sha: "head-1".into(),
            ..PrDetailData::default()
        }
    }

    fn response() -> PrDetail {
        PrDetail::new(
            detail(),
            &json!({
                "status": "reviewed",
                "url": "https://github.com/o/r/pull/7",
                "updated_at": "2026-01-01T00:00:00Z",
                "ci_status": "pending",
                "ci_head_sha": "head-0"
            }),
            true,
        )
    }

    #[test]
    fn detail_response_preserves_legacy_fields_and_adds_shared_semantics() {
        let mut response = response();
        response.detail.agent_review.has = true;
        let encoded = serde_json::to_value(&response).unwrap();
        for field in [
            "repo",
            "number",
            "title",
            "author",
            "url",
            "state",
            "ci",
            "updated",
            "updated_at",
            "priority",
            "pinned",
            "on_board",
            "convo",
            "checks",
            "files",
            "importance",
            "review",
            "review_status",
            "review_progress",
            "head_sha",
            "has_diff",
        ] {
            assert!(encoded.get(field).is_some(), "missing legacy field {field}");
        }
        assert_eq!(encoded["status"], "reviewed");
        assert_eq!(encoded["priority_label"], "P1");
        assert_eq!(encoded["convo"][0]["time"], "1h");
        assert_eq!(encoded["convo"][0]["timestamp"], "2026-01-01T00:00:00Z");
        assert_eq!(encoded["checks"][0]["status"], "in_progress");
        assert_eq!(encoded["checks"][0]["conclusion"], "pending");
        assert_eq!(encoded["checks"][0]["normalized"], "pending");
        assert_eq!(
            encoded["checks"][0]["details_url"],
            "https://github.com/o/r/actions/1"
        );
        assert_eq!(encoded["sections"]["review"]["state"]["stale"], true);
        assert_eq!(encoded["sections"]["checks"]["state"]["stale"], true);
        assert_eq!(encoded["view"]["pending"], true);
        assert_eq!(encoded["view"]["stale"], true);
        assert!(encoded.get("checks_json").is_none());
        assert!(encoded.get("files_json").is_none());
        assert!(encoded.get("agent_review").is_none());

        let decoded: PrDetail = serde_json::from_value(encoded.clone()).unwrap();
        let mut expected = response;
        expected.detail.agent_review = AgentReviewProps::default();
        expected.detail.checks_json = encoded["checks"].to_string();
        assert_eq!(decoded, expected);
    }

    #[test]
    fn malformed_cached_arrays_are_explicit_section_errors() {
        let mut detail = detail();
        detail.checks_json = "not-json".into();
        detail.files_json = "{}".into();
        let response = PrDetail::new(detail, &json!({}), true);
        let encoded = serde_json::to_value(&response).unwrap();
        assert_eq!(encoded["checks"], json!([]));
        assert_eq!(encoded["files"], json!([]));
        assert_eq!(encoded["sections"]["checks"]["data"], Value::Null);
        assert_eq!(encoded["sections"]["files"]["data"], Value::Null);
        assert_eq!(
            encoded["sections"]["checks"]["state"]["error"]["code"],
            "invalid_checks_json"
        );
        assert_eq!(
            encoded["sections"]["files"]["state"]["error"]["code"],
            "invalid_files_json"
        );
        assert_eq!(encoded["view"]["content"], "partial");
        assert!(json_array::parse("not-json").is_err());
        assert!(json_array::parse("{}").is_err());
    }

    #[test]
    fn legacy_checks_infer_completed_and_preserve_legacy_conclusion_and_raw_values() {
        let normalized = json_array::normalized_checks(vec![
            json!({"name": "lint", "conclusion": "neutral"}),
            json!({"name": "tests", "conclusion": "failure"}),
            json!({"name": "stale", "conclusion": "stale"}),
            json!({"name": "cancelled", "status": "completed", "conclusion": "cancelled"}),
            json!({"name": "skipped", "status": "completed", "conclusion": "skipped"}),
        ]);
        assert_eq!(normalized[0]["conclusion"], "success");
        assert_eq!(normalized[0]["normalized"], "success");
        assert_eq!(normalized[0]["raw_conclusion"], "neutral");
        assert_eq!(normalized[0]["raw_status"], Value::Null);
        assert_eq!(normalized[1]["conclusion"], "failure");
        assert_eq!(normalized[1]["raw_conclusion"], "failure");
        assert_eq!(normalized[2]["conclusion"], "pending");
        assert_eq!(normalized[2]["raw_conclusion"], "stale");
        assert_eq!(normalized[3]["conclusion"], "failure");
        assert_eq!(normalized[3]["normalized"], "failure");
        assert_eq!(normalized[3]["raw_conclusion"], "cancelled");
        assert_eq!(normalized[3]["raw_status"], "completed");
        assert_eq!(normalized[4]["conclusion"], "success");
        assert_eq!(normalized[4]["normalized"], "success");
        assert_eq!(normalized[4]["raw_conclusion"], "skipped");
        assert_eq!(normalized[4]["raw_status"], "completed");
        assert_eq!(
            json_array::normalized_checks(normalized.clone()),
            normalized
        );
    }

    #[test]
    fn production_section_errors_are_attached_to_detail_view() {
        let mut detail = detail();
        detail.errors = PrDetailErrors {
            conversation: Some(ViewError::new("invalid_extras_json", "bad extras")),
            checks: Some(ViewError::new("invalid_extras_json", "bad extras")),
            importance: Some(ViewError::new("invalid_importance_factors", "bad factors")),
            review: Some(ViewError::new(
                "invalid_review_dimensions",
                "bad dimensions",
            )),
        };
        let encoded = serde_json::to_value(&PrDetail::new(detail, &json!({}), true)).unwrap();
        for section in ["conversation", "checks", "importance", "review"] {
            assert_eq!(encoded["sections"][section]["state"]["load"], "error");
            assert!(encoded["sections"][section]["state"]["error"].is_object());
        }
        assert_eq!(
            encoded["sections"]["conversation"]["data"][0]["text"],
            "Looks good"
        );
        assert_eq!(encoded["view"]["content"], "partial");
    }

    #[test]
    fn detail_identity_and_staleness_use_shared_head_guards() {
        let detail = detail();
        assert_eq!(detail.key(), PrKey::new("o/r", 7));
        assert!(detail.review_is_stale());
        assert!(detail.is_stale_for("head-2"));
        assert!(!detail.is_stale_for("head-1"));
        assert!(!detail.is_stale_for(""));
        let mut current = detail;
        current.review.head_sha = "head-1".into();
        assert!(!current.review_is_stale());
        current.review.has = false;
        current.review.head_sha = "head-0".into();
        assert!(!current.review_is_stale());
    }

    #[test]
    fn shared_web_fixture_round_trips_priority_null_zero_time_and_partial_states() {
        let fixture = include_str!("../../webui/src/test/fixtures/workbench-detail.json");
        let original: Value = serde_json::from_str(fixture).unwrap();
        let detail: PrDetail = serde_json::from_value(original.clone()).unwrap();
        assert_eq!(detail.priority, 1);
        assert_eq!(detail.priority_label, "P0");
        assert_eq!(detail.importance.score, Some(0.0));
        assert_eq!(detail.review.score, None);
        assert_eq!(detail.review.dimensions[0].1, 0.0);
        assert_eq!(detail.convo[0].time, "1h");
        assert_eq!(detail.convo[0].timestamp, "2026-01-02T03:04:05Z");
        assert_eq!(detail.checks_json.matches("normalized").count(), 3);
        assert_eq!(
            detail.sections.checks.data.as_ref().unwrap()[0]["status"],
            "in_progress"
        );
        assert_eq!(
            detail.sections.checks.data.as_ref().unwrap()[0]["conclusion"],
            Value::Null
        );
        assert_eq!(
            detail.sections.checks.data.as_ref().unwrap()[0]["normalized"],
            "pending"
        );
        assert!(detail.review_is_stale());
        assert!(detail.sections.review.state.stale);
        assert!(detail.sections.checks.state.pending);
        assert_eq!(detail.sections.files.data, None);
        assert_eq!(detail.sections.files.state.load, LoadState::Error);
        assert_eq!(detail.view.content, ContentState::Partial);
        assert!(detail.view.pending);
        assert!(detail.view.stale);
        let mut expected = original;
        let encoded = serde_json::to_value(&detail).unwrap();
        expected["checks"] = encoded["checks"].clone();
        assert_eq!(encoded, expected);
    }
}
