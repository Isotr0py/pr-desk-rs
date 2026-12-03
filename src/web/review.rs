use crate::state::{LockRecover, ReviewSettlement};
use crate::web::ReviewView;

use super::{EventMetadata, WebState};

pub(super) fn process_settlement(state: &WebState, settlement: ReviewSettlement) {
    let status = if settlement.success { "done" } else { "failed" };
    let progress = settlement.error.clone().unwrap_or_default();
    state.reviews.lock_recover().insert(
        (
            settlement.profile.clone(),
            settlement.repo.clone(),
            settlement.number,
        ),
        ReviewView {
            status: status.into(),
            progress,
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
