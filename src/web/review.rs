use axum::Json;
use axum::extract::{Path, State};
use axum::http::HeaderMap;
use pr_desk_rs::review::store::{ReviewAnchor, ReviewBundle, ReviewInteraction, ReviewMessage};
use pr_desk_rs::workbench::MutationScopeMismatch;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::state::{Cmd, LockRecover, ReviewInteractionSettlement, ReviewRunEvent};
use crate::worker;

use super::mutations::send_scoped_command;
use super::{
    ApiError, ApiResult, EventMetadata, WebState, current_head, ensure_pr_exists,
    mutation_scope_from_headers, repo_name, scope_mismatch_error,
};
use crate::web::ReviewView;

pub(super) fn process_settlement(state: &WebState, settlement: crate::state::ReviewSettlement) {
    let status = if settlement.code == "partial" {
        "partial"
    } else if settlement.success {
        "done"
    } else {
        "failed"
    };
    let progress = settlement.error.clone().unwrap_or_default();
    let key = (
        settlement.profile.clone(),
        settlement.repo.clone(),
        settlement.number,
    );
    let run_id = state
        .reviews
        .lock_recover()
        .get(&key)
        .filter(|view| view.head_sha == settlement.head_sha)
        .and_then(|view| view.run_id.clone());
    state.reviews.lock_recover().insert(
        key,
        ReviewView {
            status: status.into(),
            progress,
            run_id,
            head_sha: settlement.head_sha.clone(),
        },
    );
    state.events.emit_scoped(
        "review_settled",
        Some(settlement.repo),
        Some(settlement.number),
        settlement.head_sha,
        settlement.error,
        Some(status.into()),
        EventMetadata {
            code: Some(settlement.code.into()),
            profile: Some(settlement.profile),
            generation: Some(settlement.generation),
            ..EventMetadata::default()
        },
    );
}

pub(super) fn process_run_event(state: &WebState, event: ReviewRunEvent, finished: bool) {
    let key = (event.profile.clone(), event.repo.clone(), event.number);
    state.reviews.lock_recover().insert(
        key,
        ReviewView {
            status: event.status.clone(),
            progress: event.text.clone(),
            run_id: Some(event.run_id.clone()),
            head_sha: Some(event.head_sha.clone()),
        },
    );
    if finished {
        worker::reload_rows_global(&state.app);
    }
    state.events.emit_scoped(
        if finished {
            "review_run_finished"
        } else {
            "review_run_progress"
        },
        Some(event.repo),
        Some(event.number),
        Some(event.head_sha),
        Some(event.text),
        Some(event.status),
        EventMetadata {
            profile: Some(event.profile),
            generation: Some(event.generation),
            run_id: Some(event.run_id),
            phase: Some(event.phase),
            agent_id: event.agent_id,
            ..EventMetadata::default()
        },
    );
}

pub(super) fn process_interaction_settlement(
    state: &WebState,
    settlement: ReviewInteractionSettlement,
) {
    let status = settlement.status.clone();
    state.events.emit_scoped(
        "review_interaction_settled",
        Some(settlement.repo),
        Some(settlement.number),
        settlement.head_sha,
        settlement.error,
        Some(status.clone()),
        EventMetadata {
            profile: Some(settlement.profile),
            generation: Some(settlement.generation),
            run_id: settlement.run_id,
            client_id: Some(settlement.client_id),
            code: Some(status),
            ..EventMetadata::default()
        },
    );
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct InteractionBody {
    client_id: String,
    #[serde(default)]
    text: String,
    #[serde(default)]
    anchor: ReviewAnchor,
    #[serde(default)]
    retry: bool,
}

pub(super) async fn post_interaction(
    State(state): State<WebState>,
    Path((owner, repo, number)): Path<(String, String, i64)>,
    headers: HeaderMap,
    Json(body): Json<InteractionBody>,
) -> ApiResult<Json<Value>> {
    let scope = mutation_scope_from_headers(&state, &headers)?;
    let repo = repo_name(&owner, &repo)?;
    let request = ReviewInteraction {
        repo,
        number,
        client_id: body.client_id,
        text: body.text,
        anchor: body.anchor,
        retry: body.retry,
    };
    let preparation = worker::prepare_review_interaction_scoped(&state.app, &request, &scope)
        .map_err(|error| {
            if let Some(mismatch) = error.downcast_ref::<MutationScopeMismatch>() {
                scope_mismatch_error(mismatch)
            } else if error.downcast_ref::<worker::ReviewPrNotFound>().is_some() {
                ApiError::not_found("pull request not found")
            } else if error
                .downcast_ref::<pr_desk_rs::review::store::InteractionConflict>()
                .is_some()
            {
                ApiError::conflict(error.to_string())
            } else {
                ApiError::bad_request(error.to_string())
            }
        })?;
    let idempotent = preparation.idempotent;
    let action = preparation.action;
    let run_id = preparation.run.as_ref().map(|run| run.id.clone());
    let message_id = preparation.message.id;
    let status = preparation.message.status.clone();
    if action != pr_desk_rs::review::store::InteractionAction::None {
        send_scoped_command(
            &state,
            scope,
            Cmd::RunReviewInteraction {
                request,
                preparation,
            },
        )?;
    }
    Ok(Json(json!({
        "accepted": action != pr_desk_rs::review::store::InteractionAction::None,
        "idempotent": idempotent,
        "run_id": run_id,
        "message_id": message_id,
        "status": status,
    })))
}

#[derive(Serialize)]
pub(super) struct ReviewRunResponse {
    #[serde(flatten)]
    bundle: ReviewBundle,
    report_run_id: Option<String>,
}

pub(super) async fn get_run(
    State(state): State<WebState>,
    Path((owner, repo, number)): Path<(String, String, i64)>,
    headers: HeaderMap,
) -> ApiResult<Json<ReviewRunResponse>> {
    mutation_scope_from_headers(&state, &headers)?;
    let repo = repo_name(&owner, &repo)?;
    ensure_pr_exists(&state.app, &repo, number)?;
    let head = current_head(&state.app, &repo, number).unwrap_or_default();
    let projection = {
        let app = state.app.lock_recover();
        pr_desk_rs::review::store::load_review_projection(&app.db, &repo, number, &head)
            .map_err(ApiError::internal)?
    };
    Ok(Json(ReviewRunResponse {
        bundle: projection.bundle,
        report_run_id: projection.report_run_id,
    }))
}

pub(super) async fn get_messages(
    State(state): State<WebState>,
    Path((owner, repo, number)): Path<(String, String, i64)>,
    headers: HeaderMap,
) -> ApiResult<Json<Vec<ReviewMessage>>> {
    mutation_scope_from_headers(&state, &headers)?;
    let repo = repo_name(&owner, &repo)?;
    ensure_pr_exists(&state.app, &repo, number)?;
    let messages = {
        let app = state.app.lock_recover();
        pr_desk_rs::review::store::load_messages(&app.db, &repo, number)
            .map_err(ApiError::internal)?
    };
    Ok(Json(messages))
}
