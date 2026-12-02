use super::{EventMetadata, WebState};

pub(super) fn process_parsed(
    state: &WebState,
    profile: String,
    generation: u64,
    request_id: u64,
    repo: String,
    number: i64,
    head_sha: String,
) {
    state.events.emit_scoped(
        "pr_changed",
        Some(repo),
        Some(number),
        Some(head_sha),
        None,
        None,
        EventMetadata {
            profile: Some(profile),
            generation: Some(generation),
            request_id: Some(request_id),
            ..EventMetadata::default()
        },
    );
}

pub(super) fn process_failed(
    state: &WebState,
    profile: String,
    generation: u64,
    request_id: u64,
    repo: String,
    number: i64,
    head_sha: String,
    code: &'static str,
    error: String,
) {
    state.events.emit_scoped(
        "diff_failed",
        Some(repo),
        Some(number),
        Some(head_sha),
        Some(error),
        Some("failed".into()),
        EventMetadata {
            code: Some(code.into()),
            profile: Some(profile),
            generation: Some(generation),
            request_id: Some(request_id),
            ..EventMetadata::default()
        },
    );
}
