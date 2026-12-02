use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use axum::Json;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use pr_desk_rs::workbench::{NotificationPreview, NotificationPreviewData, WorkbenchViewState};
use serde_json::{Value, json};

use crate::state::{Cmd, LockRecover, Msg};

use super::{ApiError, ApiResult, EventMetadata, WebState, send_command};

#[derive(Clone)]
struct PreviewEntry {
    request_id: u64,
    repo: String,
    number: i64,
    data: NotificationPreviewData,
}

#[derive(Clone, Default)]
pub(super) struct PreviewStore {
    entries: Arc<Mutex<HashMap<(String, String), PreviewEntry>>>,
    next_request: Arc<AtomicU64>,
}

pub(super) struct PreviewUpdate {
    pub profile: String,
    pub thread_id: String,
    pub request_id: u64,
    pub repo: String,
    pub number: i64,
}

impl PreviewStore {
    fn begin(&self, profile: &str, thread_id: &str, repo: &str, number: i64) -> u64 {
        let request_id = self.next_request.fetch_add(1, Ordering::SeqCst) + 1;
        self.entries.lock_recover().insert(
            (profile.to_string(), thread_id.to_string()),
            PreviewEntry {
                request_id,
                repo: repo.to_string(),
                number,
                data: NotificationPreviewData::Loading,
            },
        );
        request_id
    }

    fn cancel(&self, profile: &str, thread_id: &str, request_id: u64) {
        let key = (profile.to_string(), thread_id.to_string());
        let mut entries = self.entries.lock_recover();
        if entries
            .get(&key)
            .is_some_and(|entry| entry.request_id == request_id)
        {
            entries.remove(&key);
        }
    }

    fn get(&self, profile: &str, thread_id: &str) -> Option<(u64, NotificationPreviewData)> {
        self.entries
            .lock_recover()
            .get(&(profile.to_string(), thread_id.to_string()))
            .map(|entry| (entry.request_id, entry.data.clone()))
    }

    fn apply(
        &self,
        profile: String,
        thread_id: String,
        request_id: u64,
        data: NotificationPreviewData,
    ) -> Option<PreviewUpdate> {
        let mut entries = self.entries.lock_recover();
        let entry = entries.get_mut(&(profile.clone(), thread_id.clone()))?;
        if entry.request_id != request_id {
            return None;
        }
        entry.data = data;
        Some(PreviewUpdate {
            profile,
            thread_id,
            request_id,
            repo: entry.repo.clone(),
            number: entry.number,
        })
    }

    fn retain_profile(&self, profile: &str) {
        self.entries
            .lock_recover()
            .retain(|(entry_profile, _), _| entry_profile == profile);
    }
}

pub(super) fn retain_profile(state: &WebState, profile: &str) {
    state.previews.retain_profile(profile);
}

pub(super) fn process_scoped_message(state: &WebState, msg: Msg) -> bool {
    let Msg::NotifDetailScoped {
        profile,
        thread_id,
        request_id,
        data,
    } = msg
    else {
        return false;
    };
    let Some(update) = state.previews.apply(profile, thread_id, request_id, data) else {
        return true;
    };
    state.events.emit_scoped(
        "notification_preview_changed",
        Some(update.repo),
        Some(update.number),
        None,
        None,
        None,
        EventMetadata {
            profile: Some(update.profile),
            thread_id: Some(update.thread_id),
            request_id: Some(update.request_id),
            ..EventMetadata::default()
        },
    );
    true
}

fn notification_number(notification: &Value) -> Option<i64> {
    crate::state::notif_url_number(notification["url"].as_str().unwrap_or(""))
        .filter(|number| *number > 0)
}

struct NotificationContext {
    notification: Value,
    number: i64,
    added: bool,
    profile: String,
    repo: String,
}

fn notification_context(state: &WebState, thread_id: &str) -> ApiResult<NotificationContext> {
    if !super::valid_thread_id(thread_id) {
        return Err(ApiError::bad_request("invalid notification thread id"));
    }
    let app = state.app.lock_recover();
    let notification = app
        .inbox
        .iter()
        .find(|row| row["id"].as_str() == Some(thread_id))
        .cloned()
        .ok_or_else(|| ApiError::not_found("notification thread not found"))?;
    let number = notification_number(&notification)
        .ok_or_else(|| ApiError::bad_request("notification has no subject number"))?;
    let repo = notification["repo"].as_str().unwrap_or("");
    let (owner, name) = repo
        .split_once('/')
        .ok_or_else(|| ApiError::bad_request("invalid repository"))?;
    let repo = super::repo_name(owner, name)?;
    let added = notification["kind"].as_str() == Some("PullRequest")
        && app.db.pr_exists(&repo, number).unwrap_or_else(|error| {
            tracing::warn!("查询通知 PR 是否已加入失败 {repo} #{number}: {error}");
            true
        });
    Ok(NotificationContext {
        notification,
        number,
        added,
        profile: app.cfg.active_profile.clone(),
        repo,
    })
}

pub(super) async fn inbox(State(state): State<WebState>) -> Json<Value> {
    let app = state.app.lock_recover();
    let loading = app.inbox_fetching || app.inbox_loading_more;
    let mut rows = app.inbox.clone();
    for row in &mut rows {
        let number = notification_number(row);
        let added = row["kind"].as_str() == Some("PullRequest")
            && number.is_some_and(|number| {
                app.db
                    .pr_exists(row["repo"].as_str().unwrap_or(""), number)
                    .unwrap_or_else(|error| {
                        tracing::warn!("查询通知 PR 是否已加入失败: {error}");
                        true
                    })
            });
        row["number"] = json!(number);
        row["added"] = json!(added);
    }
    let view = if loading {
        WorkbenchViewState::loading(!rows.is_empty()).with_pending()
    } else {
        WorkbenchViewState::ready(!rows.is_empty())
    };
    Json(json!({
        "rows": rows,
        "has_more": app.inbox_has_more,
        "page": app.inbox_page,
        "loading": loading,
        "all": app.inbox_all,
        "view": view,
    }))
}

pub(super) async fn request_notification_preview(
    State(state): State<WebState>,
    Path(thread_id): Path<String>,
) -> ApiResult<(StatusCode, Json<NotificationPreview>)> {
    let context = notification_context(&state, &thread_id)?;
    let request_id =
        state
            .previews
            .begin(&context.profile, &thread_id, &context.repo, context.number);
    let preview = NotificationPreview::new(
        &thread_id,
        request_id,
        &context.notification,
        context.number,
        context.added,
        &NotificationPreviewData::Loading,
    );
    if let Err(error) = send_command(
        &state,
        Cmd::FetchNotifDetailScoped {
            thread_id: thread_id.clone(),
            request_id,
            repo: context.repo,
            number: context.number,
            kind: context.notification["kind"]
                .as_str()
                .unwrap_or("")
                .to_string(),
        },
    ) {
        state
            .previews
            .cancel(&context.profile, &thread_id, request_id);
        return Err(error);
    }
    Ok((StatusCode::ACCEPTED, Json(preview)))
}

pub(super) async fn notification_preview(
    State(state): State<WebState>,
    Path(thread_id): Path<String>,
) -> ApiResult<Json<NotificationPreview>> {
    let context = notification_context(&state, &thread_id)?;
    let (request_id, data) = state
        .previews
        .get(&context.profile, &thread_id)
        .ok_or_else(|| ApiError::not_found("notification preview has not been requested"))?;
    Ok(Json(NotificationPreview::new(
        &thread_id,
        request_id,
        &context.notification,
        context.number,
        context.added,
        &data,
    )))
}

pub(super) async fn inbox_add_review(
    State(state): State<WebState>,
    Path(thread_id): Path<String>,
    headers: HeaderMap,
) -> ApiResult<StatusCode> {
    let scope = super::mutation_scope_from_headers(&state, &headers)?;
    let context = notification_context(&state, &thread_id)?;
    if context.notification["kind"].as_str() != Some("PullRequest") {
        return Err(ApiError::bad_request("notification is not a pull request"));
    }
    let url = context.notification["url"]
        .as_str()
        .unwrap_or("")
        .to_string();
    super::mutations::send_scoped_command(
        &state,
        scope,
        Cmd::AddNotifReview {
            repo: context.repo,
            number: context.number,
            title: context.notification["title"]
                .as_str()
                .unwrap_or("")
                .to_string(),
            url,
        },
    )?;
    Ok(StatusCode::ACCEPTED)
}

#[cfg(test)]
mod tests {
    use pr_desk_rs::workbench::ViewError;

    use super::*;

    fn failed(code: &'static str) -> NotificationPreviewData {
        NotificationPreviewData::Failed {
            error: ViewError::new(code, code),
        }
    }

    #[test]
    fn preview_cache_isolates_threads_and_rejects_older_requests_and_profiles() {
        let store = PreviewStore::default();
        let first = store.begin("a", "thread-1", "o/r", 7);
        let second = store.begin("a", "thread-1", "o/r", 7);
        assert!(second > first);
        assert!(
            store
                .apply("a".into(), "thread-1".into(), first, failed("stale"))
                .is_none()
        );
        assert!(
            store
                .apply(
                    "b".into(),
                    "thread-1".into(),
                    second,
                    failed("wrong-profile")
                )
                .is_none()
        );
        assert_eq!(store.get("a", "thread-1").unwrap().0, second);

        let other = store.begin("a", "thread-2", "o/r", 7);
        assert!(
            store
                .apply(
                    "a".into(),
                    "thread-2".into(),
                    other,
                    failed("second-thread")
                )
                .is_some()
        );
        assert!(
            store
                .apply("a".into(), "thread-1".into(), second, failed("current"))
                .is_some()
        );
        assert!(matches!(
            store.get("a", "thread-1").unwrap().1,
            NotificationPreviewData::Failed { error } if error.code == "current"
        ));
        assert!(matches!(
            store.get("a", "thread-2").unwrap().1,
            NotificationPreviewData::Failed { error } if error.code == "second-thread"
        ));

        store.retain_profile("b");
        assert!(store.get("a", "thread-1").is_none());
        assert!(store.get("a", "thread-2").is_none());
    }
}
