use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use egui_xterm::{TerminalConfig, TerminalResponse, TerminalRuntime};
use egui_xterm_pty::{PtyBackend, PtyConfig, TerminalInput, TerminalIoError, TerminalSize};
use pr_desk_rs::config::Config;

use crate::kimi_remote::{RemoteSession, RemoteTerminal};

#[derive(Clone, Debug, Default)]
pub struct PrContext {
    pub repo: String,
    pub number: i64,
    pub base_repo: String,
    pub base_sha: String,
    pub head_sha: String,
    pub title: String,
    pub body: String,
    pub diff: String,
    pub agent_session_id: Option<String>,
    pub git_ready: bool,
}

#[derive(Clone, Debug)]
pub struct PreparedKimiContext {
    pub context: PrContext,
    pub repository: PathBuf,
}

impl PrContext {
    pub fn from_snapshot(
        snapshot: &pr_desk_rs::ocr::OcrGitSnapshot,
        meta: &serde_json::Value,
        diff: String,
    ) -> Self {
        Self {
            repo: snapshot.repo().to_string(),
            number: snapshot.number(),
            base_repo: snapshot.base_repo().to_string(),
            base_sha: snapshot.base_sha().to_string(),
            head_sha: snapshot.head_sha().to_string(),
            title: meta["title"].as_str().unwrap_or("").to_string(),
            body: meta["body"].as_str().unwrap_or("").to_string(),
            diff,
            agent_session_id: None,
            git_ready: true,
        }
    }

    fn canonical_base_repo(&self) -> &str {
        if self.base_repo.is_empty() {
            &self.repo
        } else {
            &self.base_repo
        }
    }

    pub fn same_snapshot(&self, other: &Self) -> bool {
        self.repo == other.repo
            && self.number == other.number
            && self.canonical_base_repo() == other.canonical_base_repo()
            && self.base_sha == other.base_sha
            && self.head_sha == other.head_sha
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct KimiKey {
    pub profile: String,
    pub repo: String,
    pub number: i64,
    pub request_id: u64,
    pub workspace_root: PathBuf,
}

impl KimiKey {
    pub fn new(
        profile: String,
        repo: String,
        number: i64,
        request_id: u64,
        workspace_root: &Path,
    ) -> Self {
        Self {
            profile,
            repo,
            number,
            request_id,
            workspace_root: workspace_root_identity(workspace_root),
        }
    }

    pub fn matches_workspace(
        &self,
        profile: &str,
        repo: &str,
        number: i64,
        workspace_root: &Path,
    ) -> bool {
        self.profile == profile
            && self.repo == repo
            && self.number == number
            && self.workspace_root == workspace_root_identity(workspace_root)
    }
}

fn workspace_root_identity(root: &Path) -> PathBuf {
    std::path::absolute(root).unwrap_or_else(|_| root.to_path_buf())
}

fn context_repository(context: &PrContext, root: &Path) -> Result<PathBuf> {
    let path = pr_desk_rs::ocr::context_dir_for(
        &context.repo,
        context.number,
        &context.base_sha,
        &context.head_sha,
        root,
    );
    let repository = path.join("repository");
    if std::fs::symlink_metadata(&repository).is_ok() {
        let metadata = std::fs::symlink_metadata(&repository)?;
        anyhow::ensure!(
            metadata.is_dir() && !metadata.file_type().is_symlink(),
            "轻量 Git repository 路径不是普通目录"
        );
    }
    std::fs::create_dir_all(&repository)?;
    Ok(repository)
}

fn write_context_files(context: &PrContext, repository: &Path, pending: bool) -> Result<()> {
    pr_desk_rs::ocr::write_context_file_atomic(
        &repository.join("pr-body.md"),
        context.body.as_bytes(),
    )?;
    pr_desk_rs::ocr::write_context_file_atomic(
        &repository.join("pr.diff"),
        context.diff.as_bytes(),
    )?;
    let remote = format!("pr-desk-pr-{}", context.number);
    let base_repo = context.canonical_base_repo();
    pr_desk_rs::ocr::write_context_file_atomic(
        &repository.join("pr.json"),
        &serde_json::to_vec_pretty(&serde_json::json!({
            "repo": context.repo,
            "number": context.number,
            "base_repo": base_repo,
            "base_sha": context.base_sha,
            "head_sha": context.head_sha,
            "title": context.title,
            "pull_ref": format!("refs/pull/{}/head", context.number),
            "remote": remote,
            "agent_session_id": context.agent_session_id,
        }))?,
    )?;
    let pending_instructions = if pending {
        "Git objects are still being prepared. Until `.git` exists, read `pr-body.md` and `pr.diff` only; do not run Git commands or claim that the repository is unavailable.\n\n"
    } else {
        ""
    };
    pr_desk_rs::ocr::write_context_file_atomic(
        &repository.join("AGENTS.md"),
        format!(
            "# Read-only PR context\n\n\
             This directory has no source checkout. Do not edit files, checkout branches, commit, pull, or merge.\n\
             Read `base_sha` and `head_sha` from `pr.json`; the PR body and diff are in `pr-body.md` and `pr.diff`.\n\n\
             {pending_instructions}\
             - Read a file: `git show <sha>:path`\n\
             - Search a revision: `git grep <pattern> <sha>`\n\
             - Compare the PR: `git diff <base_sha> <head_sha>`\n\
             - Find history: `git merge-base <base_sha> <head_sha>`\n\n\
             To update only this PR, run `git fetch {remote} refs/pull/{}/head`.\n\
             Do not use `git pull` or merge another branch. Other PRs use different remotes and fetch refspecs.\n",
            context.number
        )
        .as_bytes(),
    )?;
    Ok(())
}

pub fn prepare_pending_context_dir(context: &PrContext, root: &Path) -> Result<PathBuf> {
    let repository = context_repository(context, root)?;
    write_context_files(context, &repository, true)?;
    Ok(repository)
}

pub fn prepare_context_dir(context: &PrContext, root: &Path) -> Result<PathBuf> {
    let repository = context_repository(context, root)?;
    let mirror = pr_desk_rs::ocr::repository_mirror_path(root, context.canonical_base_repo());
    pr_desk_rs::ocr::validate_repository_gitdir(&repository, &mirror)
        .context("PR 问答快照尚未发布或 Git 指针不匹配")?;
    write_context_files(context, &repository, false)?;
    Ok(repository)
}

enum KimiTerminalInput {
    Local(PtyBackend),
    Remote(RemoteTerminal),
}

impl TerminalInput for KimiTerminalInput {
    fn poll_read(&mut self, buf: &mut [u8]) -> Result<usize, TerminalIoError> {
        match self {
            Self::Local(backend) => backend.poll_read(buf),
            Self::Remote(backend) => backend.poll_read(buf),
        }
    }

    fn write_bytes(&mut self, bytes: &[u8]) -> Result<(), TerminalIoError> {
        match self {
            Self::Local(backend) => backend.write_bytes(bytes),
            Self::Remote(backend) => backend.write_bytes(bytes),
        }
    }

    fn resize(&mut self, size: TerminalSize) -> Result<(), TerminalIoError> {
        match self {
            Self::Local(backend) => backend.resize(size),
            Self::Remote(backend) => backend.resize(size),
        }
    }

    fn is_closed(&self) -> bool {
        match self {
            Self::Local(backend) => backend.is_closed(),
            Self::Remote(backend) => backend.is_closed(),
        }
    }
}

pub struct KimiTerminal {
    key: KimiKey,
    runtime: TerminalRuntime<KimiTerminalInput>,
    last_response: Option<TerminalResponse>,
    swarm_startup_pending: bool,
    last_readiness_check: Option<std::time::Instant>,
}

pub(crate) const KIMI_SWARM_STARTUP_INPUT: &[u8] = b"\x1b[200~/swarm on\x1b[201~\r";

pub(crate) fn kimi_cli_is_ready(text: &str) -> bool {
    text.contains("Welcome to Kimi Code!") || text.contains("MCP server ")
}

const READINESS_CHECK_INTERVAL: std::time::Duration = std::time::Duration::from_millis(250);

fn check_kimi_readiness(
    pending: &mut bool,
    last_check: &mut Option<std::time::Instant>,
    now: std::time::Instant,
    full_text: impl FnOnce() -> String,
) -> bool {
    if !*pending
        || last_check
            .is_some_and(|last| now.saturating_duration_since(last) < READINESS_CHECK_INTERVAL)
    {
        return false;
    }
    *last_check = Some(now);
    if !kimi_cli_is_ready(&full_text()) {
        return false;
    }
    *pending = false;
    true
}

fn kimi_launch_args(fresh: bool) -> Vec<String> {
    let mut args = vec!["--yolo".into()];
    if !fresh {
        args.push("--continue".into());
    }
    args
}

fn kimi_launch_args_for_context(context: &PrContext, fresh: bool) -> Vec<String> {
    if !fresh
        && let Some(session_id) = context
            .agent_session_id
            .as_deref()
            .filter(|id| !id.trim().is_empty())
    {
        return vec!["--yolo".into(), "--session".into(), session_id.to_string()];
    }
    kimi_launch_args(fresh)
}

pub(crate) fn kimi_prepared_pty_config(
    cfg: &Config,
    context: &PrContext,
    repository: &Path,
    fresh: bool,
    initial_size: TerminalSize,
) -> PtyConfig {
    let shell = pr_desk_rs::ocr::resolve_kimi_cli_path(&cfg.kimi_cli_path)
        .to_string_lossy()
        .into_owned();
    PtyConfig {
        shell: Some(shell),
        args: kimi_launch_args_for_context(context, fresh),
        cwd: Some(repository.to_path_buf()),
        env: pr_desk_rs::ocr::git_network_env(cfg),
        initial_size,
    }
}

pub(crate) fn kimi_pty_config(
    cfg: &Config,
    context: &PrContext,
    workspace_root: &Path,
    fresh: bool,
    initial_size: TerminalSize,
) -> Result<PtyConfig> {
    let repository = if context.git_ready {
        prepare_context_dir(context, workspace_root)?
    } else {
        prepare_pending_context_dir(context, workspace_root)?
    };
    Ok(kimi_prepared_pty_config(
        cfg,
        context,
        &repository,
        fresh,
        initial_size,
    ))
}

fn terminal_config(theme: &str) -> TerminalConfig {
    let mut config = TerminalConfig::default();
    config.theme = crate::theme::terminal_theme(theme);
    config.background_opacity = crate::theme::terminal_background_opacity(theme);
    config.idle_poll_interval_ms = 0;
    config
}

impl KimiTerminal {
    fn with_input(
        key: KimiKey,
        theme: &str,
        input: KimiTerminalInput,
        swarm_startup_pending: bool,
    ) -> Self {
        Self {
            key,
            runtime: TerminalRuntime::with_config(input, terminal_config(theme)),
            last_response: None,
            swarm_startup_pending,
            last_readiness_check: None,
        }
    }

    fn spawn_with_config(
        key: KimiKey,
        cfg: &Config,
        config: PtyConfig,
        ctx: &egui::Context,
    ) -> Result<Self> {
        let repaint = ctx.clone();
        let backend =
            PtyBackend::spawn_with_repaint(config, Box::new(move || repaint.request_repaint()))
                .map_err(|error| anyhow::anyhow!(error.to_string()))?;
        Ok(Self::with_input(
            key,
            &cfg.theme,
            KimiTerminalInput::Local(backend),
            true,
        ))
    }

    pub fn spawn_prepared(
        key: KimiKey,
        cfg: &Config,
        prepared: &PreparedKimiContext,
        ctx: &egui::Context,
        fresh: bool,
    ) -> Result<Self> {
        let config = kimi_prepared_pty_config(
            cfg,
            &prepared.context,
            &prepared.repository,
            fresh,
            TerminalSize::new(100, 32),
        );
        Self::spawn_with_config(key, cfg, config, ctx)
    }

    pub fn spawn_remote(
        key: KimiKey,
        cfg: &Config,
        session: RemoteSession,
        ctx: &egui::Context,
    ) -> Result<Self> {
        let backend = crate::kimi_remote::spawn_remote(session, ctx)?;
        Ok(Self::with_input(
            key,
            &cfg.theme,
            KimiTerminalInput::Remote(backend),
            false,
        ))
    }

    pub fn key(&self) -> &KimiKey {
        &self.key
    }

    pub fn is_closed(&self) -> bool {
        self.runtime.input().is_closed()
    }

    pub fn close_remote(&mut self) {
        if let KimiTerminalInput::Remote(backend) = self.runtime.input_mut() {
            backend.close();
        }
    }

    pub fn last_io_error(&self) -> Option<&TerminalIoError> {
        self.runtime.last_io_error()
    }

    pub fn remote_exit_code(&self) -> Option<Option<u32>> {
        match self.runtime.input() {
            KimiTerminalInput::Local(_) => None,
            KimiTerminalInput::Remote(backend) => backend.exit_code(),
        }
    }

    pub fn show(&mut self, ui: &mut egui::Ui, theme: &str) {
        let config = self.runtime.config_mut();
        config.theme = crate::theme::terminal_theme(theme);
        config.background_opacity = crate::theme::terminal_background_opacity(theme);
        self.last_response = Some(self.runtime.show(ui));
        let ready = check_kimi_readiness(
            &mut self.swarm_startup_pending,
            &mut self.last_readiness_check,
            std::time::Instant::now(),
            || self.runtime.terminal().full_text(),
        );
        if ready {
            if let Err(error) = self.send_bytes(KIMI_SWARM_STARTUP_INPUT) {
                tracing::warn!("Kimi CLI swarm 初始化失败：{error}");
            }
        }
    }

    pub fn send_bytes(&mut self, bytes: &[u8]) -> Result<()> {
        self.runtime
            .input_mut()
            .write_bytes(bytes)
            .map_err(|error| anyhow::anyhow!(error.to_string()))
    }

    pub fn dimensions(&self) -> Option<(u16, u16)> {
        self.last_response
            .as_ref()
            .map(|response| (response.cols, response.rows))
    }

    pub fn has_focus(&self) -> bool {
        self.last_response
            .as_ref()
            .is_some_and(|response| response.response.has_focus())
    }

    pub fn surrender_focus(&self) {
        if let Some(response) = self.last_response.as_ref() {
            response.response.surrender_focus();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn swarm_startup_waits_for_readiness_and_sends_bracketed_paste() {
        assert_eq!(KIMI_SWARM_STARTUP_INPUT, b"\x1b[200~/swarm on\x1b[201~\r");
        assert!(!kimi_cli_is_ready("Kimi is starting"));
        assert!(kimi_cli_is_ready("Welcome to Kimi Code!"));
        assert!(kimi_cli_is_ready("MCP server \"plugin\" connected"));
    }

    #[test]
    fn terminal_readiness_is_callback_driven_and_throttled() {
        assert_eq!(terminal_config("dark").idle_poll_interval_ms, 0);
        let start = std::time::Instant::now();
        let mut pending = true;
        let mut last_check = None;
        let full_text_calls = std::cell::Cell::new(0);
        let mut check = |now: std::time::Instant, text: &str| {
            check_kimi_readiness(&mut pending, &mut last_check, now, || {
                full_text_calls.set(full_text_calls.get() + 1);
                text.to_string()
            })
        };
        assert!(!check(start, "Kimi is starting"));
        assert_eq!(full_text_calls.get(), 1);
        assert!(!check(
            start + READINESS_CHECK_INTERVAL - std::time::Duration::from_millis(1),
            "Welcome to Kimi Code!",
        ));
        assert_eq!(full_text_calls.get(), 1);
        assert!(check(
            start + READINESS_CHECK_INTERVAL,
            "Welcome to Kimi Code!",
        ));
        assert_eq!(full_text_calls.get(), 2);
        assert!(!check(
            start + READINESS_CHECK_INTERVAL * 2,
            "Welcome to Kimi Code!",
        ));
        assert_eq!(full_text_calls.get(), 2);
        drop(check);
        assert!(!pending);
    }

    #[test]
    fn agent_session_controls_resume_arguments() {
        let mut context = PrContext::default();
        assert_eq!(
            kimi_launch_args_for_context(&context, false),
            vec!["--yolo", "--continue"]
        );
        context.agent_session_id = Some("session-42".into());
        assert_eq!(
            kimi_launch_args_for_context(&context, false),
            vec!["--yolo", "--session", "session-42"]
        );
        assert_eq!(kimi_launch_args_for_context(&context, true), vec!["--yolo"]);
    }

    #[test]
    fn snapshot_identity_includes_repository_and_both_commits() {
        let context = PrContext {
            repo: "owner/repo".into(),
            number: 42,
            base_sha: "base-1".into(),
            head_sha: "head-1".into(),
            ..Default::default()
        };
        let mut other = context.clone();
        other.agent_session_id = Some("another-session".into());
        other.body = "edited body".into();
        assert!(context.same_snapshot(&other));
        other.head_sha = "head-2".into();
        assert!(!context.same_snapshot(&other));
        other = context.clone();
        other.base_sha = "base-2".into();
        assert!(!context.same_snapshot(&other));
        other = context.clone();
        other.base_repo = "canonical/base".into();
        assert!(!context.same_snapshot(&other));
    }

    fn prepare_published_context(context: &PrContext, root: &Path) -> Result<PathBuf> {
        let path = pr_desk_rs::ocr::context_dir_for(
            &context.repo,
            context.number,
            &context.base_sha,
            &context.head_sha,
            root,
        );
        let repository = path.join("repository");
        let mirror = pr_desk_rs::ocr::repository_mirror_path(root, context.canonical_base_repo());
        pr_desk_rs::ocr::write_repository_gitdir(&repository, &mirror)?;
        prepare_context_dir(context, root)
    }

    #[test]
    fn context_dir_is_stable_lightweight_and_session_scoped() {
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "pr-desk-workspace-test-{}-{unique}",
            std::process::id()
        ));
        let mut context = PrContext {
            repo: "owner/repo".into(),
            number: 42,
            base_repo: "canonical/base".into(),
            base_sha: "base-1".into(),
            head_sha: "head-1".into(),
            body: "PR body".into(),
            diff: "diff --git a/src/lib.rs b/src/lib.rs".into(),
            ..Default::default()
        };
        let first = prepare_published_context(&context, &root).unwrap();
        let second = prepare_published_context(&context, &root).unwrap();
        assert_eq!(first, second);
        assert!(first.starts_with(&root));
        assert_eq!(first.file_name().unwrap(), "repository");
        assert!(first.join(".git").is_file());
        let pointer = std::fs::read_to_string(first.join(".git")).unwrap();
        let pointer = pointer.strip_prefix("gitdir: ").unwrap().trim();
        assert!(Path::new(pointer).is_absolute());
        let mirror = pr_desk_rs::ocr::repository_mirror_path(&root, &context.base_repo);
        assert_eq!(Path::new(pointer), std::path::absolute(mirror).unwrap());
        assert!(!first.join("src").exists());
        assert!(!first.join("objects").exists());
        assert!(!first.join("worktree").exists());
        assert!(!first.parent().unwrap().join("worktree").exists());
        let context_root = first.parent().unwrap();
        assert_eq!(
            std::fs::read_to_string(first.join("pr-body.md")).unwrap(),
            "PR body"
        );
        assert!(first.join("pr.diff").is_file());
        assert!(first.join("pr.json").is_file());
        assert!(!context_root.join("pr-body.md").exists());
        let pr_json: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(first.join("pr.json")).unwrap()).unwrap();
        assert_eq!(pr_json["base_repo"].as_str(), Some("canonical/base"));
        assert_eq!(pr_json["pull_ref"].as_str(), Some("refs/pull/42/head"));
        assert_eq!(pr_json["remote"].as_str(), Some("pr-desk-pr-42"));
        assert!(pr_json["agent_session_id"].is_null());
        let agents = std::fs::read_to_string(first.join("AGENTS.md")).unwrap();
        assert!(agents.contains("git show <sha>:path"));
        assert!(agents.contains("git grep <pattern> <sha>"));
        assert!(agents.contains("git diff <base_sha> <head_sha>"));
        assert!(agents.contains("git fetch pr-desk-pr-42 refs/pull/42/head"));
        assert!(agents.contains("Do not use `git pull`"));

        context.number = 43;
        context.body = "other PR".into();
        let other = prepare_published_context(&context, &root).unwrap();
        assert_ne!(other, first);
        assert_eq!(
            std::fs::read_to_string(other.join("pr-body.md")).unwrap(),
            "other PR"
        );
        assert_eq!(
            std::fs::read_to_string(first.join("pr-body.md")).unwrap(),
            "PR body"
        );
        context.head_sha = "head-2".into();
        assert_ne!(prepare_published_context(&context, &root).unwrap(), other);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn pending_context_uses_the_same_directory_and_publishes_git_in_place() {
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "pr-desk-pending-context-test-{}-{unique}",
            std::process::id()
        ));
        let mut context = PrContext {
            repo: "owner/repo".into(),
            number: 42,
            base_repo: "canonical/base".into(),
            base_sha: "base-1".into(),
            head_sha: "head-1".into(),
            title: "Pending PR".into(),
            body: "PR body".into(),
            diff: "diff --git a/src/lib.rs b/src/lib.rs".into(),
            agent_session_id: Some("session-42".into()),
            git_ready: false,
        };
        let pending = prepare_pending_context_dir(&context, &root).unwrap();
        assert!(!pending.join(".git").exists());
        assert_eq!(
            std::fs::read_to_string(pending.join("pr-body.md")).unwrap(),
            "PR body"
        );
        assert!(pending.join("pr.diff").is_file());
        assert!(pending.join("pr.json").is_file());
        assert!(
            std::fs::read_to_string(pending.join("AGENTS.md"))
                .unwrap()
                .contains("Git objects are still being prepared")
        );

        let cfg = Config::default();
        let pending_config =
            kimi_prepared_pty_config(&cfg, &context, &pending, false, TerminalSize::new(100, 32));
        assert_eq!(pending_config.cwd.as_deref(), Some(pending.as_path()));
        assert_eq!(
            pending_config.args,
            vec!["--yolo", "--session", "session-42"]
        );

        let mirror = pr_desk_rs::ocr::repository_mirror_path(&root, &context.base_repo);
        pr_desk_rs::ocr::write_repository_gitdir(&pending, &mirror).unwrap();
        context.git_ready = true;
        let published = prepare_context_dir(&context, &root).unwrap();
        assert_eq!(published, pending);
        assert!(published.join(".git").is_file());
        assert!(
            !std::fs::read_to_string(published.join("AGENTS.md"))
                .unwrap()
                .contains("Git objects are still being prepared")
        );
        let published_config = kimi_prepared_pty_config(
            &cfg,
            &context,
            &published,
            false,
            TerminalSize::new(100, 32),
        );
        assert_eq!(published_config, pending_config);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn prepare_rejects_mismatched_snapshot_without_overwriting_git_pointer() {
        let root = std::env::temp_dir().join(format!(
            "pr-desk-workspace-pointer-test-{}",
            std::process::id()
        ));
        let context = PrContext {
            repo: "owner/repo".into(),
            number: 42,
            base_repo: "canonical/base".into(),
            base_sha: "base".into(),
            head_sha: "head".into(),
            ..Default::default()
        };
        let path = pr_desk_rs::ocr::context_dir_for(
            &context.repo,
            context.number,
            &context.base_sha,
            &context.head_sha,
            &root,
        );
        let repository = path.join("repository");
        let wrong_mirror = root.join("wrong.git");
        pr_desk_rs::ocr::write_repository_gitdir(&repository, &wrong_mirror).unwrap();
        let before = std::fs::read(repository.join(".git")).unwrap();
        assert!(prepare_context_dir(&context, &root).is_err());
        assert_eq!(std::fs::read(repository.join(".git")).unwrap(), before);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn workspace_root_is_part_of_kimi_session_identity() {
        let first_root = std::env::temp_dir().join("pr-desk-root-a");
        let second_root = std::env::temp_dir().join("pr-desk-root-b");
        let first = KimiKey::new("local".into(), "o/r".into(), 7, 1, &first_root);
        assert!(first.matches_workspace("local", "o/r", 7, &first_root));
        assert!(!first.matches_workspace("local", "o/r", 7, &second_root));
        let second = KimiKey::new("local".into(), "o/r".into(), 7, 1, &second_root);
        assert_ne!(first, second);
    }

    #[test]
    fn relative_kimi_cli_path_is_anchored_before_changing_cwd() {
        let cwd = std::env::temp_dir().join("pr-desk-cli-launch");
        let resolved = pr_desk_rs::ocr::resolve_cli_path_in("tools/kimi.exe", &cwd);
        assert!(resolved.is_absolute());
        assert_eq!(
            resolved,
            std::path::absolute(cwd.join("tools/kimi.exe")).unwrap()
        );
        assert_eq!(
            pr_desk_rs::ocr::resolve_cli_path_in("kimi", &cwd),
            PathBuf::from("kimi")
        );
    }

    #[test]
    fn kimi_git_environment_matches_ocr_and_clears_inherited_proxy() {
        let proxy = "http://kimi-proxy-user:kimi-proxy-password@127.0.0.1:7890";
        let mut cfg = Config::default();
        cfg.github_token = Some("kimi-test-github-token".into());
        cfg.proxy = proxy.into();
        let env = pr_desk_rs::ocr::git_network_env(&cfg)
            .into_iter()
            .collect::<std::collections::HashMap<_, _>>();
        assert_eq!(
            env.get("GIT_TERMINAL_PROMPT").map(String::as_str),
            Some("0")
        );
        assert_eq!(
            env.get("GIT_CONFIG_KEY_0").map(String::as_str),
            Some("http.proxy")
        );
        assert_eq!(
            env.get("GIT_CONFIG_VALUE_0").map(String::as_str),
            Some(proxy)
        );
        assert_eq!(
            env.get("GIT_CONFIG_KEY_1").map(String::as_str),
            Some("credential.helper")
        );
        assert_eq!(env.get("GIT_CONFIG_VALUE_1").map(String::as_str), Some(""));
        assert_eq!(
            env.get("GIT_CONFIG_KEY_2").map(String::as_str),
            Some("http.https://github.com/.extraHeader")
        );
        assert!(
            env.get("GIT_CONFIG_VALUE_2")
                .is_some_and(|value| value.starts_with("Authorization: Basic "))
        );
        for name in ["HTTP_PROXY", "HTTPS_PROXY", "ALL_PROXY", "NO_PROXY"] {
            assert_eq!(env.get(name).map(String::as_str), Some(""));
        }

        cfg.proxy.clear();
        let env = pr_desk_rs::ocr::git_network_env(&cfg)
            .into_iter()
            .collect::<std::collections::HashMap<_, _>>();
        assert_eq!(env.get("GIT_CONFIG_VALUE_0").map(String::as_str), Some(""));
        assert!(!env.values().any(|value| value.contains(proxy)));
    }
}
