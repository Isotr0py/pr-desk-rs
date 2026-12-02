use axum::Json;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use pr_desk_rs::github;
use pr_desk_rs::workbench::{MutationScope, MutationScopeMismatch, mutation as mutation_ops};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::state::{Cmd, LockRecover, PART_CHECKS, PART_CONVO, PART_FILES};
use crate::worker;

use super::{
    ApiError, ApiResult, WebState, current_head, ensure_pr_exists, mutation_scope_from_headers,
    repo_name, scope_mismatch_error, send_command,
};

pub(in crate::web) fn send_scoped_command(
    state: &WebState,
    scope: MutationScope,
    command: Cmd,
) -> ApiResult<()> {
    send_command(
        state,
        Cmd::Scoped {
            scope,
            command: Box::new(command),
        },
    )
}

pub(super) async fn refresh_pr(
    State(state): State<WebState>,
    Path((owner, repo, number)): Path<(String, String, i64)>,
    headers: HeaderMap,
) -> ApiResult<StatusCode> {
    let scope = mutation_scope_from_headers(&state, &headers)?;
    let repo = repo_name(&owner, &repo)?;
    ensure_pr_exists(&state.app, &repo, number)?;
    for command in [
        Cmd::FetchPrMeta {
            repo: repo.clone(),
            number,
        },
        Cmd::FetchPrLive {
            repo: repo.clone(),
            number,
            parts: PART_CONVO | PART_FILES | PART_CHECKS,
        },
        Cmd::FetchDiff { repo, number },
    ] {
        send_scoped_command(&state, scope.clone(), command)?;
    }
    Ok(StatusCode::ACCEPTED)
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::web) struct PrChanges {
    pinned: Option<bool>,
    on_board: Option<bool>,
    priority: Option<i64>,
    status: Option<String>,
}

impl PrChanges {
    fn fields(&self) -> ApiResult<Vec<(&'static str, Value)>> {
        let mut fields = Vec::new();
        if let Some(value) = self.pinned {
            fields.push(("pinned", json!(i64::from(value))));
        }
        if let Some(value) = self.on_board {
            fields.push(("on_board", json!(i64::from(value))));
        }
        if let Some(value) = self.priority {
            if !(0..=3).contains(&value) {
                return Err(ApiError::bad_request("priority must be between 0 and 3"));
            }
            fields.push(("priority", json!(value)));
        }
        if let Some(value) = &self.status {
            if !matches!(value.as_str(), "pending" | "reviewed" | "rejected") {
                return Err(ApiError::bad_request("invalid workflow status"));
            }
            fields.push(("status", json!(value)));
        }
        if fields.is_empty() {
            return Err(ApiError::bad_request("no supported changes supplied"));
        }
        Ok(fields)
    }
}

fn db_mutation_error(error: anyhow::Error) -> ApiError {
    match error.downcast::<MutationScopeMismatch>() {
        Ok(mismatch) => scope_mismatch_error(&mismatch),
        Err(error) => ApiError::internal(error),
    }
}

fn apply_changes(
    state: &WebState,
    scope: &MutationScope,
    keys: &[(String, i64)],
    changes: &PrChanges,
) -> ApiResult<()> {
    let fields = changes.fields()?;
    {
        let app = state.app.lock_recover();
        let current = MutationScope::new(app.cfg.active_profile.clone(), app.profile_generation);
        scope
            .ensure_current(&current)
            .map_err(|mismatch| scope_mismatch_error(&mismatch))?;
        for (repo, number) in keys {
            if *number <= 0 {
                return Err(ApiError::bad_request("invalid pull request number"));
            }
            let exists = app
                .db
                .pr_exists(repo, *number)
                .map_err(ApiError::internal)?;
            if !exists {
                return Err(ApiError::not_found(format!(
                    "pull request {repo} #{number} not found"
                )));
            }
        }
        let endpoint = app
            .cfg
            .active_sync()
            .map(|profile| profile.server_url.trim_end_matches('/').to_string())
            .unwrap_or_default();
        for (repo, number) in keys {
            for (field, value) in &fields {
                mutation_ops::local_pr_update_checked(
                    &app.db, scope, &current, &endpoint, repo, *number, field, value,
                )
                .map_err(db_mutation_error)?;
            }
        }
    }
    worker::reload_rows_global(&state.app);
    for (repo, number) in keys {
        state.events.pr(
            "pr_changed",
            repo.clone(),
            *number,
            current_head(&state.app, repo, *number),
        );
    }
    Ok(())
}

pub(super) async fn patch_pr(
    State(state): State<WebState>,
    Path((owner, repo, number)): Path<(String, String, i64)>,
    headers: HeaderMap,
    Json(changes): Json<PrChanges>,
) -> ApiResult<Json<Value>> {
    let scope = mutation_scope_from_headers(&state, &headers)?;
    let repo = repo_name(&owner, &repo)?;
    apply_changes(&state, &scope, &[(repo, number)], &changes)?;
    Ok(Json(json!({"ok": true})))
}

#[derive(Debug, Deserialize)]
pub(in crate::web) struct BatchPrKey {
    repo: String,
    number: i64,
}

fn validated_keys(input: Vec<BatchPrKey>) -> ApiResult<Vec<(String, i64)>> {
    if input.is_empty() || input.len() > super::MAX_BATCH_KEYS {
        return Err(ApiError::bad_request(
            "keys must contain between 1 and 100 items",
        ));
    }
    let mut seen = std::collections::HashSet::new();
    let mut keys = Vec::new();
    for key in input {
        if key.number <= 0 {
            return Err(ApiError::bad_request("invalid pull request number"));
        }
        let Some((owner, repo)) = key.repo.split_once('/') else {
            return Err(ApiError::bad_request("invalid repository"));
        };
        let repo = repo_name(owner, repo)?;
        if seen.insert((repo.clone(), key.number)) {
            keys.push((repo, key.number));
        }
    }
    Ok(keys)
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::web) struct BatchPatch {
    keys: Vec<BatchPrKey>,
    changes: PrChanges,
}

pub(super) async fn patch_prs(
    State(state): State<WebState>,
    headers: HeaderMap,
    Json(body): Json<BatchPatch>,
) -> ApiResult<Json<Value>> {
    let scope = mutation_scope_from_headers(&state, &headers)?;
    let keys = validated_keys(body.keys)?;
    apply_changes(&state, &scope, &keys, &body.changes)?;
    Ok(Json(json!({"ok": true})))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::web) struct ImportPr {
    url: String,
}

pub(super) async fn import_pr(
    State(state): State<WebState>,
    headers: HeaderMap,
    Json(body): Json<ImportPr>,
) -> ApiResult<StatusCode> {
    let scope = mutation_scope_from_headers(&state, &headers)?;
    let (repo, number) = github::parse_pr_url(&body.url)
        .ok_or_else(|| ApiError::bad_request("invalid GitHub pull request URL"))?;
    let url = format!("https://github.com/{repo}/pull/{number}");
    send_scoped_command(
        &state,
        scope,
        Cmd::AddNotifReview {
            repo,
            number,
            title: String::new(),
            url,
        },
    )?;
    Ok(StatusCode::ACCEPTED)
}

pub(super) async fn run_review(
    State(state): State<WebState>,
    Path((owner, repo, number)): Path<(String, String, i64)>,
    headers: HeaderMap,
) -> ApiResult<StatusCode> {
    let scope = mutation_scope_from_headers(&state, &headers)?;
    let repo = repo_name(&owner, &repo)?;
    ensure_pr_exists(&state.app, &repo, number)?;
    send_scoped_command(&state, scope, Cmd::RunReview { repo, number })?;
    Ok(StatusCode::ACCEPTED)
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::web) struct CopyProfile {
    target: String,
    keys: Vec<BatchPrKey>,
}

pub(super) async fn copy_prs_to_profile(
    State(state): State<WebState>,
    headers: HeaderMap,
    Json(body): Json<CopyProfile>,
) -> ApiResult<StatusCode> {
    let scope = mutation_scope_from_headers(&state, &headers)?;
    let keys = validated_keys(body.keys)?;
    {
        let app = state.app.lock_recover();
        let valid_target = app.cfg.has_profile(&body.target)
            && app.cfg.active_profile != body.target
            && (body.target == "local" || pr_desk_rs::config::valid_profile_name(&body.target));
        if !valid_target {
            return Err(ApiError::bad_request(
                "target must be an existing, different profile",
            ));
        }
        for (repo, number) in &keys {
            if !app
                .db
                .pr_exists(repo, *number)
                .map_err(ApiError::internal)?
            {
                return Err(ApiError::not_found(format!(
                    "pull request {repo} #{number} not found"
                )));
            }
        }
    }
    send_scoped_command(
        &state,
        scope,
        Cmd::CopyToProfile {
            target: body.target,
            keys,
        },
    )?;
    Ok(StatusCode::ACCEPTED)
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::web) struct DeletePrs {
    keys: Vec<BatchPrKey>,
}

pub(super) async fn delete_local_prs(
    State(state): State<WebState>,
    headers: HeaderMap,
    Json(body): Json<DeletePrs>,
) -> ApiResult<Json<Value>> {
    let scope = mutation_scope_from_headers(&state, &headers)?;
    let keys = validated_keys(body.keys)?;
    let deleted = {
        let mut app = state.app.lock_recover();
        if app.cfg.active_profile != "local" {
            return Err(ApiError::forbidden(
                "pull requests can only be deleted from the local profile",
            ));
        }
        let current = MutationScope::new(app.cfg.active_profile.clone(), app.profile_generation);
        let deleted = mutation_ops::delete_prs_checked(&app.db, &scope, &current, &keys)
            .map_err(db_mutation_error)?;
        app.selection.retain(|key| !keys.contains(key));
        if app.selected.as_ref().is_some_and(|key| keys.contains(key)) {
            app.selected = None;
        }
        deleted
    };
    worker::reload_rows_global(&state.app);
    state.events.simple("rows_changed");
    for (repo, number) in keys {
        state.events.pr("pr_changed", repo, number, None);
    }
    Ok(Json(json!({"deleted": deleted})))
}
