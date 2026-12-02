//! Desktop 与 Web 共用的 PR 展示模型、稳定身份和可序列化运行状态。

mod detail;
mod list;
pub mod list_contract;
pub mod mutation;
mod notification;
mod state;

pub use crate::review_view::{
    IMPORTANCE_GROUP_ORDER, ImportanceFactorProps, ImportanceGroupProps, ImportanceProps,
    OcrCommentRow, ReviewMarkdown, ReviewProps, importance_groups,
};
pub use detail::{
    AgentDecisionRow, AgentFindingRow, AgentReviewProps, PlainConvoEntry, PrDetail, PrDetailData,
    PrDetailErrors, PrDetailResponse, PrDetailSections,
};
pub use list::{PrList, PrListResponse, PrListRow};
pub use notification::{
    NotificationDiffFile, NotificationDiffLine, NotificationPreview, NotificationPreviewData,
};
use serde::{Deserialize, Serialize};
pub use state::{
    ContentState, LoadState, MutationScope, MutationScopeMismatch, ViewError, WorkbenchSection,
    WorkbenchViewState, head_is_current, head_is_stale,
};

#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct PrKey {
    pub repo: String,
    pub number: i64,
}

impl PrKey {
    pub fn new(repo: impl Into<String>, number: i64) -> Self {
        Self {
            repo: repo.into(),
            number,
        }
    }
}

pub fn priority_label(priority: i64) -> &'static str {
    match priority {
        1 => "P0",
        2 => "P1",
        3 => "P2",
        _ => "",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn priority_labels_match_desktop_mapping() {
        assert_eq!(priority_label(0), "");
        assert_eq!(priority_label(1), "P0");
        assert_eq!(priority_label(2), "P1");
        assert_eq!(priority_label(3), "P2");
        assert_eq!(priority_label(4), "");
    }
}
