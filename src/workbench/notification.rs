use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{
    ContentState, LoadState, PlainConvoEntry, ViewError, WorkbenchSection, WorkbenchViewState,
    detail::json_array,
};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct NotificationDiffLine {
    pub kind: String,
    pub text: String,
    pub number: i32,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct NotificationDiffFile {
    pub path: String,
    pub lines: Vec<NotificationDiffLine>,
}

pub type NotificationSectionResult<T> = Result<T, ViewError>;

#[derive(Clone, Debug, PartialEq)]
pub enum NotificationPreviewData {
    Loading,
    Ready {
        convo: NotificationSectionResult<Vec<PlainConvoEntry>>,
        files_json: NotificationSectionResult<String>,
        diff: NotificationSectionResult<Vec<NotificationDiffFile>>,
    },
    Failed {
        error: ViewError,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct NotificationPreview {
    pub thread_id: String,
    pub request_id: u64,
    pub repo: String,
    pub number: i64,
    pub kind: String,
    pub title: String,
    pub url: String,
    #[serde(rename = "state")]
    pub subject_state: String,
    pub added: bool,
    pub view: WorkbenchViewState,
    pub conversation: WorkbenchSection<Vec<PlainConvoEntry>>,
    pub files: WorkbenchSection<Vec<Value>>,
    pub diff: WorkbenchSection<Vec<NotificationDiffFile>>,
}

impl NotificationPreview {
    pub fn new(
        thread_id: &str,
        request_id: u64,
        notification: &Value,
        number: i64,
        added: bool,
        data: &NotificationPreviewData,
    ) -> Self {
        let (view, conversation, files, diff) = match data {
            NotificationPreviewData::Loading => (
                WorkbenchViewState::loading(false).with_pending(),
                WorkbenchSection::loading(),
                WorkbenchSection::loading(),
                WorkbenchSection::loading(),
            ),
            NotificationPreviewData::Failed { error } => (
                WorkbenchViewState::failed(error.code.clone(), error.message.clone(), false),
                WorkbenchSection::failed(error.code.clone(), error.message.clone()),
                WorkbenchSection::failed(error.code.clone(), error.message.clone()),
                WorkbenchSection::failed(error.code.clone(), error.message.clone()),
            ),
            NotificationPreviewData::Ready {
                convo,
                files_json,
                diff,
            } => {
                let conversation = match convo {
                    Ok(entries) => WorkbenchSection::ready(entries.clone(), !entries.is_empty()),
                    Err(error) => {
                        WorkbenchSection::failed(error.code.clone(), error.message.clone())
                    }
                };
                let files = match files_json {
                    Ok(json) => match json_array::parse(json) {
                        Ok(items) => WorkbenchSection::ready(items.clone(), !items.is_empty()),
                        Err(error) => WorkbenchSection::failed("invalid_files_json", error),
                    },
                    Err(error) => {
                        WorkbenchSection::failed(error.code.clone(), error.message.clone())
                    }
                };
                let diff = match diff {
                    Ok(files) => WorkbenchSection::ready(files.clone(), !files.is_empty()),
                    Err(error) => {
                        WorkbenchSection::failed(error.code.clone(), error.message.clone())
                    }
                };
                let partial = conversation.state.load == LoadState::Error
                    || files.state.load == LoadState::Error
                    || diff.state.load == LoadState::Error;
                let view = WorkbenchViewState {
                    load: LoadState::Ready,
                    content: if partial {
                        ContentState::Partial
                    } else {
                        ContentState::Complete
                    },
                    ..WorkbenchViewState::default()
                };
                (view, conversation, files, diff)
            }
        };
        Self {
            thread_id: thread_id.to_string(),
            request_id,
            repo: notification["repo"].as_str().unwrap_or("").to_string(),
            number,
            kind: notification["kind"].as_str().unwrap_or("").to_string(),
            title: notification["title"].as_str().unwrap_or("").to_string(),
            url: notification["url"].as_str().unwrap_or("").to_string(),
            subject_state: notification["state"].as_str().unwrap_or("").to_string(),
            added,
            view,
            conversation,
            files,
            diff,
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn preview_loading_and_parse_failure_are_not_empty_success() {
        let notification = json!({
            "repo": "o/r", "kind": "PullRequest", "title": "Fix", "state": "open",
            "url": "https://github.com/o/r/pull/7"
        });
        let loading = NotificationPreview::new(
            "123",
            9,
            &notification,
            7,
            false,
            &NotificationPreviewData::Loading,
        );
        assert_eq!(loading.request_id, 9);
        assert_eq!(loading.view.load, LoadState::Loading);
        assert!(loading.view.pending);
        assert_eq!(loading.conversation.data, None);

        let ready = NotificationPreview::new(
            "123",
            10,
            &notification,
            7,
            true,
            &NotificationPreviewData::Ready {
                convo: Ok(Vec::new()),
                files_json: Ok("not-json".into()),
                diff: Ok(Vec::new()),
            },
        );
        assert!(ready.added);
        assert_eq!(ready.view.content, ContentState::Partial);
        assert_eq!(ready.files.data, None);
        assert_eq!(
            ready.files.state.error.as_ref().unwrap().code,
            "invalid_files_json"
        );
    }

    #[test]
    fn real_section_failures_remain_partial_even_when_other_sections_succeed() {
        let notification = json!({"repo": "o/r", "kind": "PullRequest"});
        let preview = NotificationPreview::new(
            "123",
            11,
            &notification,
            7,
            false,
            &NotificationPreviewData::Ready {
                convo: Ok(vec![PlainConvoEntry {
                    text: "kept".into(),
                    ..PlainConvoEntry::default()
                }]),
                files_json: Err(ViewError::new("files_fetch_failed", "files offline")),
                diff: Err(ViewError::new("diff_fetch_failed", "diff offline")),
            },
        );
        assert_eq!(preview.view.content, ContentState::Partial);
        assert_eq!(preview.conversation.data.unwrap()[0].text, "kept");
        assert_eq!(preview.files.data, None);
        assert_eq!(preview.diff.data, None);
        assert_eq!(
            preview.files.state.error.unwrap().code,
            "files_fetch_failed"
        );
        assert_eq!(preview.diff.state.error.unwrap().code, "diff_fetch_failed");
    }
}
