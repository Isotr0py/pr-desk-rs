use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

use pr_desk_rs::config::Config;
use pr_desk_rs::kimi_acp::KimiManager;
pub use pr_desk_rs::kimi_acp::{KimiKey, PrContext};

pub fn manager_from_config(cfg: &Config) -> Result<KimiManager> {
    let launch_cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let cli = pr_desk_rs::ocr::resolve_cli_path_in(&cfg.kimi_cli_path, &launch_cwd);
    KimiManager::new(
        cli,
        cfg.kimi_workspace_root_path(),
        pr_desk_rs::ocr::git_network_env(cfg),
    )
}

fn canonical_base_repo(context: &PrContext) -> &str {
    if context.base_repo.is_empty() {
        &context.repo
    } else {
        &context.base_repo
    }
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
    let base_repo = canonical_base_repo(context);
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

#[cfg(test)]
mod tests {
    use super::*;
    use pr_desk_rs::config::Config;

    fn prepare_published_context(context: &PrContext, root: &Path) -> Result<PathBuf> {
        let path = pr_desk_rs::ocr::context_dir_for(
            &context.repo,
            context.number,
            &context.base_sha,
            &context.head_sha,
            root,
        );
        let repository = path.join("repository");
        let mirror = pr_desk_rs::ocr::repository_mirror_path(root, canonical_base_repo(context));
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
        assert!(pr_json.get("agent_session_id").is_none());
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
        let first = KimiKey::new("local".into(), "o/r".into(), 7, &first_root);
        assert!(first.matches_workspace("local", "o/r", 7, &first_root));
        assert!(!first.matches_workspace("local", "o/r", 7, &second_root));
        let second = KimiKey::new("local".into(), "o/r".into(), 7, &second_root);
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
