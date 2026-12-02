//! 兼容 facade：旧调用方继续从 `reviewer` 获取评分工具与 `run_review`。
//! 动态多 Agent 的 typed API 位于 `crate::review`。

pub use crate::review::legacy::*;
pub use crate::review::llm::LlmSettings;
