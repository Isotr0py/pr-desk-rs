//! 动态多 Agent 预评审：冻结快照、规划、hunk 校验、报告与持久讨论。

pub mod discussion;
pub mod hunks;
pub mod legacy;
pub mod llm;
pub mod orchestrator;
pub mod plan;
pub mod report;
pub mod snapshot;
pub mod store;

pub use discussion::{DiscussionEngine, DiscussionReply, DiscussionThread};
pub use hunks::{Hunk, HunkSet, LineSide, SourceCitation};
pub use llm::{LlmClient, LlmRequest, LlmSettings, RequestPhase};
pub use orchestrator::ReviewOrchestrator;
pub use plan::{ExpertAssignment, ReviewBudget, ReviewPlan};
pub use report::{
    ChangeGuideEntry, CoverageReport, Finding, FindingSeverity, OrchestrationReport, ReviewReport,
    ReviewStatus, ReviewVerdict, ValidationReport,
};
pub use snapshot::ReviewSnapshot;
