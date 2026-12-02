use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct MutationScope {
    pub profile: String,
    pub generation: u64,
}

impl MutationScope {
    pub fn new(profile: impl Into<String>, generation: u64) -> Self {
        Self {
            profile: profile.into(),
            generation,
        }
    }

    pub fn ensure_current(&self, current: &Self) -> Result<(), MutationScopeMismatch> {
        if self == current {
            Ok(())
        } else {
            Err(MutationScopeMismatch {
                expected: self.clone(),
                actual: current.clone(),
            })
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MutationScopeMismatch {
    pub expected: MutationScope,
    pub actual: MutationScope,
}

impl MutationScopeMismatch {
    pub fn code(&self) -> &'static str {
        "generation_mismatch"
    }
}

impl std::fmt::Display for MutationScopeMismatch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "mutation scope changed: expected {}@{}, actual {}@{}",
            self.expected.profile,
            self.expected.generation,
            self.actual.profile,
            self.actual.generation
        )
    }
}

impl std::error::Error for MutationScopeMismatch {}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LoadState {
    Loading,
    #[default]
    Ready,
    Error,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ContentState {
    #[default]
    Empty,
    Partial,
    Complete,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ViewError {
    pub code: String,
    pub message: String,
}

impl ViewError {
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
        }
    }
}

/// 加载、内容完整性、操作 pending 与快照 stale 是正交状态，不能互相覆盖。
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct WorkbenchViewState {
    pub load: LoadState,
    pub content: ContentState,
    pub pending: bool,
    pub stale: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<ViewError>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WorkbenchSection<T> {
    pub state: WorkbenchViewState,
    pub data: Option<T>,
}

impl<T> Default for WorkbenchSection<T> {
    fn default() -> Self {
        Self {
            state: WorkbenchViewState::default(),
            data: None,
        }
    }
}

impl<T> WorkbenchSection<T> {
    pub fn ready(data: T, has_content: bool) -> Self {
        Self {
            state: WorkbenchViewState::ready(has_content),
            data: Some(data),
        }
    }

    pub fn loading() -> Self {
        Self {
            state: WorkbenchViewState::loading(false).with_pending(),
            data: None,
        }
    }

    pub fn failed(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            state: WorkbenchViewState::failed(code, message, false),
            data: None,
        }
    }
}

impl WorkbenchViewState {
    pub fn loading(has_content: bool) -> Self {
        Self {
            load: LoadState::Loading,
            content: if has_content {
                ContentState::Complete
            } else {
                ContentState::Empty
            },
            ..Self::default()
        }
    }

    pub fn ready(has_content: bool) -> Self {
        Self {
            content: if has_content {
                ContentState::Complete
            } else {
                ContentState::Empty
            },
            ..Self::default()
        }
    }

    pub fn partial() -> Self {
        Self {
            content: ContentState::Partial,
            ..Self::default()
        }
    }

    pub fn failed(code: impl Into<String>, message: impl Into<String>, has_content: bool) -> Self {
        Self {
            load: LoadState::Error,
            content: if has_content {
                ContentState::Complete
            } else {
                ContentState::Empty
            },
            error: Some(ViewError::new(code, message)),
            ..Self::default()
        }
    }

    pub fn with_content(mut self, content: ContentState) -> Self {
        self.content = content;
        self
    }

    pub fn with_pending(mut self) -> Self {
        self.pending = true;
        self
    }

    pub fn with_stale(mut self) -> Self {
        self.stale = true;
        self
    }

    pub fn is_empty(&self) -> bool {
        self.content == ContentState::Empty
    }
}

pub fn head_is_current(current: &str, snapshot: &str) -> bool {
    !current.is_empty() && !snapshot.is_empty() && current == snapshot
}

pub fn head_is_stale(current: &str, snapshot: &str) -> bool {
    !current.is_empty() && !snapshot.is_empty() && current != snapshot
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn loading_empty_ready_and_partial_have_distinct_contracts() {
        let loading = WorkbenchViewState::loading(false);
        assert_eq!(loading.load, LoadState::Loading);
        assert!(loading.is_empty());
        assert_eq!(
            serde_json::to_value(WorkbenchViewState::ready(false)).unwrap(),
            json!({"load": "ready", "content": "empty", "pending": false, "stale": false})
        );
        assert_eq!(
            WorkbenchViewState::loading(true).content,
            ContentState::Complete
        );
        let refreshing = WorkbenchViewState::loading(true)
            .with_content(ContentState::Partial)
            .with_pending();
        assert_eq!(refreshing.content, ContentState::Partial);
        assert!(refreshing.pending);
        let partial = WorkbenchViewState::partial();
        assert_eq!(partial.load, LoadState::Ready);
        assert_eq!(partial.content, ContentState::Partial);
    }

    #[test]
    fn error_pending_and_stale_remain_composable_and_deserializable() {
        let state = WorkbenchViewState::failed("network", "offline", true)
            .with_content(ContentState::Partial)
            .with_pending()
            .with_stale();
        let encoded = serde_json::to_value(&state).unwrap();
        assert_eq!(
            encoded,
            json!({
                "load": "error",
                "content": "partial",
                "pending": true,
                "stale": true,
                "error": {"code": "network", "message": "offline"}
            })
        );
        assert_eq!(state.load, LoadState::Error);
        assert!(!state.is_empty());
        let decoded: WorkbenchViewState = serde_json::from_value(encoded).unwrap();
        assert_eq!(decoded, state);
    }

    #[test]
    fn head_guards_accept_only_known_matching_snapshots() {
        assert!(head_is_current("head-1", "head-1"));
        assert!(!head_is_current("", ""));
        assert!(!head_is_current("head-1", ""));
        assert!(head_is_stale("head-2", "head-1"));
        assert!(!head_is_stale("head-1", "head-1"));
        assert!(!head_is_stale("", "head-1"));
        assert!(!head_is_stale("head-2", ""));
    }
}
