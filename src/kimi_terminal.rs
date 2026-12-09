use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use egui_xterm::{TerminalConfig, TerminalResponse, TerminalRuntime};
use egui_xterm_pty::{PtyBackend, PtyConfig, TerminalInput, TerminalSize};
use pr_desk_rs::config::Config;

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
        }
    }

    fn canonical_base_repo(&self) -> &str {
        if self.base_repo.is_empty() {
            &self.repo
        } else {
            &self.base_repo
        }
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

pub fn prepare_context_dir(context: &PrContext, root: &Path) -> Result<PathBuf> {
    let path = pr_desk_rs::ocr::context_dir_for(
        &context.repo,
        context.number,
        &context.base_sha,
        &context.head_sha,
        root,
    );
    let repository = path.join("repository");
    let base_repo = context.canonical_base_repo();
    let mirror = pr_desk_rs::ocr::repository_mirror_path(root, base_repo);
    pr_desk_rs::ocr::validate_repository_gitdir(&repository, &mirror)
        .context("PR 问答快照尚未发布或 Git 指针不匹配")?;
    pr_desk_rs::ocr::write_context_file_atomic(
        &repository.join("pr-body.md"),
        context.body.as_bytes(),
    )?;
    pr_desk_rs::ocr::write_context_file_atomic(
        &repository.join("pr.diff"),
        context.diff.as_bytes(),
    )?;
    let remote = format!("pr-desk-pr-{}", context.number);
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
    pr_desk_rs::ocr::write_context_file_atomic(
        &repository.join("AGENTS.md"),
        format!(
            "# Read-only PR context\n\n\
             This directory has no source checkout. Do not edit files, checkout branches, commit, pull, or merge.\n\
             Read `base_sha` and `head_sha` from `pr.json`; the PR body and diff are in `pr-body.md` and `pr.diff`.\n\n\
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
    Ok(repository)
}

pub struct KimiTerminal {
    key: KimiKey,
    runtime: TerminalRuntime<PtyBackend>,
    last_response: Option<TerminalResponse>,
    swarm_startup_pending: bool,
}

pub(crate) const KIMI_SWARM_STARTUP_INPUT: &[u8] = b"\x1b[200~/swarm on\x1b[201~\r";

pub(crate) fn kimi_cli_is_ready(text: &str) -> bool {
    text.contains("Welcome to Kimi Code!") || text.contains("MCP server ")
}

fn kimi_launch_args(fresh: bool) -> Vec<String> {
    let mut args = vec!["--yolo".into()];
    if !fresh {
        args.push("--continue".into());
    }
    args
}

fn kimi_launch_args_for_context(
    context: &PrContext,
    fresh: bool,
    continue_available: bool,
) -> Vec<String> {
    if !fresh
        && let Some(session_id) = context
            .agent_session_id
            .as_deref()
            .filter(|id| !id.trim().is_empty())
    {
        return vec!["--yolo".into(), "--session".into(), session_id.to_string()];
    }
    kimi_launch_args(fresh || !continue_available)
}

fn kimi_session_index(cfg: &Config) -> Vec<serde_json::Value> {
    let Ok(index) = std::fs::read_to_string(cfg.kimi_code_home_path().join("session_index.jsonl"))
    else {
        return Vec::new();
    };
    index
        .lines()
        .filter_map(|line| serde_json::from_str(line).ok())
        .collect()
}

pub(crate) fn kimi_session_available(cfg: &Config, session_id: &str) -> bool {
    !session_id.trim().is_empty()
        && kimi_session_index(cfg)
            .iter()
            .any(|record| record["sessionId"].as_str() == Some(session_id))
}

fn workdir_identity(path: &Path) -> String {
    let absolute = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    let text = absolute.to_string_lossy().replace('\\', "/");
    let text = text.strip_prefix("//?/").unwrap_or(&text);
    let text = text.trim_end_matches('/');
    #[cfg(windows)]
    return text.to_lowercase();
    #[cfg(not(windows))]
    text.into()
}

fn kimi_continue_available(cfg: &Config, cwd: &Path) -> bool {
    let cwd = workdir_identity(cwd);
    kimi_session_index(cfg).iter().any(|record| {
        record["workDir"]
            .as_str()
            .is_some_and(|workdir| workdir_identity(Path::new(workdir)) == cwd)
    })
}

const KIMI_BOOTSTRAP_MARKER: &str = ".pr-desk-bootstrap-v1";

fn copy_bootstrap_file(source: &Path, destination: &Path) -> Result<()> {
    if !source.is_file() {
        return Ok(());
    }
    if destination.exists()
        && std::fs::read(source)
            .is_ok_and(|source| std::fs::read(destination).is_ok_and(|current| source == current))
    {
        return Ok(());
    }
    let parent = destination.parent().context("Kimi 配置文件缺少父目录")?;
    std::fs::create_dir_all(parent)?;
    if destination.exists() {
        let mut backup_name = destination
            .file_name()
            .context("Kimi 配置文件缺少文件名")?
            .to_os_string();
        backup_name.push(".pr-desk-backup");
        std::fs::copy(destination, destination.with_file_name(backup_name))?;
    }
    std::fs::copy(source, destination)?;
    Ok(())
}

fn copy_missing_directory(source: &Path, destination: &Path) -> Result<()> {
    if !source.is_dir() {
        return Ok(());
    }
    std::fs::create_dir_all(destination)?;
    for entry in std::fs::read_dir(source)? {
        let entry = entry?;
        let file_type = entry.file_type()?;
        if file_type.is_symlink() {
            continue;
        }
        let target = destination.join(entry.file_name());
        if file_type.is_dir() {
            copy_missing_directory(&entry.path(), &target)?;
        } else if file_type.is_file() && !target.exists() {
            std::fs::copy(entry.path(), target)?;
        }
    }
    Ok(())
}

fn has_kimi_session_data(home: &Path) -> bool {
    home.join("session_index.jsonl").exists()
        || home
            .join("sessions")
            .read_dir()
            .is_ok_and(|mut entries| entries.next().is_some())
}

fn bootstrap_kimi_code_home_from(source: &Path, destination: &Path) -> Result<()> {
    if workdir_identity(source) == workdir_identity(destination)
        || destination.join(KIMI_BOOTSTRAP_MARKER).exists()
        || has_kimi_session_data(destination)
        || !source.join("config.toml").is_file()
    {
        return Ok(());
    }
    std::fs::create_dir_all(destination)?;
    for name in ["config.toml", "tui.toml", "mcp.json", "AGENTS.md"] {
        copy_bootstrap_file(&source.join(name), &destination.join(name))?;
    }
    for name in ["credentials", "skills", "plugins"] {
        copy_missing_directory(&source.join(name), &destination.join(name))?;
    }
    std::fs::write(destination.join(KIMI_BOOTSTRAP_MARKER), b"")
        .context("写入 Kimi 配置继承标记失败")?;
    Ok(())
}

#[cfg(not(test))]
pub(crate) fn bootstrap_kimi_code_home(destination: &Path) -> Result<()> {
    #[cfg(windows)]
    let home = std::env::var_os("USERPROFILE");
    #[cfg(not(windows))]
    let home = std::env::var_os("HOME");
    let Some(home) = home.filter(|home| !home.is_empty()) else {
        return Ok(());
    };
    let source = PathBuf::from(home).join(".kimi-code");
    bootstrap_kimi_code_home_from(&source, destination)
}

#[cfg(test)]
pub(crate) fn bootstrap_kimi_code_home(_destination: &Path) -> Result<()> {
    Ok(())
}

pub(crate) fn kimi_pty_config(
    cfg: &Config,
    context: &PrContext,
    workspace_root: &Path,
    fresh: bool,
    initial_size: TerminalSize,
) -> Result<PtyConfig> {
    let launch_cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let shell = pr_desk_rs::ocr::resolve_cli_path_in(&cfg.kimi_cli_path, &launch_cwd)
        .to_string_lossy()
        .into_owned();
    let code_home = cfg.kimi_code_home_path();
    std::fs::create_dir_all(&code_home)
        .with_context(|| format!("创建独立 Kimi 数据目录失败：{}", code_home.display()))?;
    #[cfg(not(test))]
    bootstrap_kimi_code_home(&code_home).context("继承主 Kimi Code 配置失败")?;
    let cwd = prepare_context_dir(context, workspace_root)?;
    let args = kimi_launch_args_for_context(context, fresh, kimi_continue_available(cfg, &cwd));
    let mut env = pr_desk_rs::ocr::git_network_env(cfg);
    env.push((
        "KIMI_CODE_HOME".into(),
        code_home.to_string_lossy().into_owned(),
    ));
    Ok(PtyConfig {
        shell: Some(shell),
        args,
        cwd: Some(cwd),
        env,
        initial_size,
    })
}

impl KimiTerminal {
    pub fn spawn(
        key: KimiKey,
        cfg: &Config,
        context: &PrContext,
        ctx: &egui::Context,
        fresh: bool,
    ) -> Result<Self> {
        let repaint = ctx.clone();
        let backend = PtyBackend::spawn_with_repaint(
            kimi_pty_config(
                cfg,
                context,
                &key.workspace_root,
                fresh,
                TerminalSize::new(100, 32),
            )?,
            Box::new(move || repaint.request_repaint()),
        )
        .map_err(|error| anyhow::anyhow!(error.to_string()))?;
        let mut config = TerminalConfig::default();
        config.theme = crate::theme::terminal_theme(&cfg.theme);
        config.background_opacity = crate::theme::terminal_background_opacity(&cfg.theme);
        Ok(Self {
            key,
            runtime: TerminalRuntime::with_config(backend, config),
            last_response: None,
            swarm_startup_pending: true,
        })
    }

    pub fn key(&self) -> &KimiKey {
        &self.key
    }

    pub fn is_closed(&self) -> bool {
        self.runtime.input().is_closed()
    }

    pub fn show(&mut self, ui: &mut egui::Ui, theme: &str) {
        let config = self.runtime.config_mut();
        config.theme = crate::theme::terminal_theme(theme);
        config.background_opacity = crate::theme::terminal_background_opacity(theme);
        self.last_response = Some(self.runtime.show(ui));
        if self.swarm_startup_pending && kimi_cli_is_ready(&self.runtime.terminal().full_text()) {
            self.swarm_startup_pending = false;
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
    fn agent_session_controls_resume_arguments() {
        let mut context = PrContext::default();
        assert_eq!(
            kimi_launch_args_for_context(&context, false, true),
            vec!["--yolo", "--continue"]
        );
        assert_eq!(
            kimi_launch_args_for_context(&context, false, false),
            vec!["--yolo"]
        );
        context.agent_session_id = Some("session-42".into());
        assert_eq!(
            kimi_launch_args_for_context(&context, false, false),
            vec!["--yolo", "--session", "session-42"]
        );
        assert_eq!(
            kimi_launch_args_for_context(&context, true, true),
            vec!["--yolo"]
        );
    }

    #[test]
    fn saved_session_must_exist_in_the_isolated_code_home() {
        let home = std::env::temp_dir().join(format!(
            "pr-desk-kimi-session-index-test-{}",
            std::process::id()
        ));
        let workdir = home.join("workdir");
        std::fs::create_dir_all(&workdir).unwrap();
        let cfg = Config {
            kimi_code_home: home.to_string_lossy().into_owned(),
            ..Default::default()
        };
        assert!(!kimi_session_available(&cfg, "session-old-home"));
        assert!(!kimi_continue_available(&cfg, &workdir));
        let record = serde_json::json!({
            "sessionId": "session-current-home",
            "workDir": workdir,
        });
        std::fs::write(
            home.join("session_index.jsonl"),
            format!("{record}\nnot-json\n"),
        )
        .unwrap();
        assert!(kimi_session_available(&cfg, "session-current-home"));
        assert!(!kimi_session_available(&cfg, "session-old-home"));
        assert!(!kimi_session_available(&cfg, ""));
        assert!(kimi_continue_available(&cfg, &workdir));
        assert!(!kimi_continue_available(&cfg, &home));
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn bootstrap_copies_config_and_credentials_but_never_sessions() {
        let root = std::env::temp_dir().join(format!(
            "pr-desk-kimi-bootstrap-test-{}",
            std::process::id()
        ));
        let source = root.join("source");
        let destination = root.join("destination");
        std::fs::create_dir_all(source.join("credentials")).unwrap();
        std::fs::create_dir_all(source.join("plugins/managed/demo")).unwrap();
        std::fs::create_dir_all(source.join("skills/demo")).unwrap();
        std::fs::create_dir_all(source.join("sessions/old")).unwrap();
        std::fs::create_dir_all(&destination).unwrap();
        std::fs::write(source.join("config.toml"), "default_model = \"main\"\n").unwrap();
        std::fs::write(source.join("tui.toml"), "theme = \"dark\"\n").unwrap();
        std::fs::write(source.join("mcp.json"), "{}\n").unwrap();
        std::fs::write(source.join("AGENTS.md"), "main instructions\n").unwrap();
        std::fs::write(source.join("credentials/managed.json"), "credential\n").unwrap();
        std::fs::write(source.join("plugins/managed/demo/plugin.json"), "{}\n").unwrap();
        std::fs::write(source.join("skills/demo/SKILL.md"), "skill\n").unwrap();
        std::fs::write(source.join("sessions/old/state.json"), "{}\n").unwrap();
        std::fs::write(source.join("projects.json"), "{}\n").unwrap();
        std::fs::write(destination.join("config.toml"), "old config\n").unwrap();

        bootstrap_kimi_code_home_from(&source, &destination).unwrap();
        assert_eq!(
            std::fs::read_to_string(destination.join("config.toml")).unwrap(),
            "default_model = \"main\"\n"
        );
        assert_eq!(
            std::fs::read_to_string(destination.join("config.toml.pr-desk-backup")).unwrap(),
            "old config\n"
        );
        assert!(destination.join("credentials/managed.json").is_file());
        assert!(
            destination
                .join("plugins/managed/demo/plugin.json")
                .is_file()
        );
        assert!(destination.join("skills/demo/SKILL.md").is_file());
        assert!(!destination.join("sessions").exists());
        assert!(!destination.join("session_index.jsonl").exists());
        assert!(!destination.join("projects.json").exists());
        assert!(destination.join(KIMI_BOOTSTRAP_MARKER).is_file());

        std::fs::write(source.join("config.toml"), "changed main\n").unwrap();
        bootstrap_kimi_code_home_from(&source, &destination).unwrap();
        assert_eq!(
            std::fs::read_to_string(destination.join("config.toml")).unwrap(),
            "default_model = \"main\"\n"
        );

        std::fs::remove_file(destination.join(KIMI_BOOTSTRAP_MARKER)).unwrap();
        std::fs::write(destination.join("session_index.jsonl"), "").unwrap();
        std::fs::write(source.join("config.toml"), "must not overwrite\n").unwrap();
        bootstrap_kimi_code_home_from(&source, &destination).unwrap();
        assert_eq!(
            std::fs::read_to_string(destination.join("config.toml")).unwrap(),
            "default_model = \"main\"\n"
        );
        let _ = std::fs::remove_dir_all(root);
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
    fn pty_config_injects_isolated_kimi_code_home() {
        let root = std::env::temp_dir().join(format!(
            "pr-desk-kimi-code-home-test-{}",
            std::process::id()
        ));
        let code_home = root.join("code-home");
        let context = PrContext {
            repo: "owner/repo".into(),
            number: 42,
            base_sha: "base".into(),
            head_sha: "head".into(),
            ..Default::default()
        };
        prepare_published_context(&context, &root).unwrap();
        let cfg = Config {
            kimi_code_home: code_home.to_string_lossy().into_owned(),
            ..Default::default()
        };
        let pty =
            kimi_pty_config(&cfg, &context, &root, false, TerminalSize::new(100, 32)).unwrap();
        assert_eq!(pty.args, vec!["--yolo"]);
        let env = pty
            .env
            .into_iter()
            .collect::<std::collections::HashMap<_, _>>();
        assert_eq!(
            env.get("KIMI_CODE_HOME"),
            Some(&code_home.to_string_lossy().into_owned())
        );
        assert_eq!(
            env.get("GIT_TERMINAL_PROMPT").map(String::as_str),
            Some("0")
        );
        assert!(code_home.is_dir());
        let _ = std::fs::remove_dir_all(root);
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
