//! 本地预评审引擎：open-code-review（ocr CLI）。
//!
//! 流程：按 PR base/head 准备共享 bare mirror 和轻量上下文，OCR 使用独立临时工作树
//! 与结果文件 → `ocr review --from <base> --to <head> --format json` → 解析行级评论。
//! 评分仍由 reviewer.rs 的 LLM 调用负责，本模块只产出行级评论。
//! LLM 配置只经 OCR_LLM_* 环境变量传给子进程，不写 ocr 全局配置。

use std::collections::{HashMap, VecDeque};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock, Weak};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};
use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};
use tokio::process::Command;

use crate::config::Config;
use crate::reviewer::LlmSettings;

/// ocr 子进程总超时（超时 kill 后报错）。
const OCR_TIMEOUT: Duration = Duration::from_secs(30 * 60);

/// --background 注入的 PR 标题+正文截断长度。
const BACKGROUND_MAX_CHARS: usize = 2000;

/// 单次 ocr 评审结果：行级评论（原样保留 ocr schema）+ 已评审文件数 + 状态。
#[derive(Debug)]
pub struct OcrRunOutcome {
    pub comments: Vec<Value>,
    pub files_reviewed: usize,
    pub status: String,
}

#[derive(Clone)]
struct ContextIdentity {
    repo: String,
    number: i64,
    base_sha: String,
    head_sha: String,
    base_repo: String,
    head_repo: String,
}

impl ContextIdentity {
    fn manifest(&self) -> Value {
        serde_json::json!({
            "version": 2,
            "ready": true,
            "repo": self.repo,
            "number": self.number,
            "base_sha": self.base_sha,
            "head_sha": self.head_sha,
            "base_repo": self.base_repo,
            "head_repo": self.head_repo,
        })
    }
}

pub fn context_dir_for(
    repo: &str,
    number: i64,
    base_sha: &str,
    head_sha: &str,
    root: &Path,
) -> PathBuf {
    use sha2::Digest as _;
    let identity = format!("{repo}#{number}@{base_sha}..{head_sha}");
    let hash = format!("{:x}", sha2::Sha256::digest(identity.as_bytes()));
    root.join(format!("pr-desk-acp-context-v2-{}", &hash[..16]))
}

/// 普通 OCR 与内嵌 Kimi CLI 共用的轻量只读 Git 上下文。
#[derive(Debug)]
pub struct OcrGitSnapshot {
    path: PathBuf,
    mirror_path: PathBuf,
    repo: String,
    number: i64,
    base_repo: String,
    base_sha: String,
    head_sha: String,
}

impl OcrGitSnapshot {
    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn repo(&self) -> &str {
        &self.repo
    }

    pub fn number(&self) -> i64 {
        self.number
    }

    pub fn base_repo(&self) -> &str {
        &self.base_repo
    }

    pub fn base_sha(&self) -> &str {
        &self.base_sha
    }

    pub fn head_sha(&self) -> &str {
        &self.head_sha
    }

    pub fn context_root(&self) -> &Path {
        self.path.parent().unwrap_or(&self.path)
    }
}

const PROXY_ENV_NAMES: [&str; 8] = [
    "HTTP_PROXY",
    "HTTPS_PROXY",
    "ALL_PROXY",
    "NO_PROXY",
    "http_proxy",
    "https_proxy",
    "all_proxy",
    "no_proxy",
];

const PROXY_VALUE_ENV_NAMES: [&str; 6] = [
    "HTTP_PROXY",
    "HTTPS_PROXY",
    "ALL_PROXY",
    "http_proxy",
    "https_proxy",
    "all_proxy",
];

fn github_basic_credentials(token: &str) -> String {
    use base64::Engine as _;
    base64::engine::general_purpose::STANDARD.encode(format!("x-access-token:{token}"))
}

#[derive(Clone, Default)]
struct GitNetwork {
    token: Option<String>,
    llm_token: Option<String>,
    proxy: String,
}

impl GitNetwork {
    fn from_config(cfg: &Config) -> Self {
        Self {
            token: cfg.token(),
            llm_token: cfg.llm_key(),
            proxy: cfg.proxy.clone(),
        }
    }

    fn environment(&self) -> Vec<(String, Option<String>)> {
        let mut environment = PROXY_ENV_NAMES
            .into_iter()
            .map(|name| (name.to_string(), None))
            .collect::<Vec<_>>();
        let mut values = vec![
            ("http.proxy".to_string(), self.proxy.trim().to_string()),
            ("credential.helper".to_string(), String::new()),
        ];
        if let Some(token) = self.token.as_deref().filter(|token| !token.is_empty()) {
            values.push((
                "http.https://github.com/.extraHeader".to_string(),
                format!("Authorization: Basic {}", github_basic_credentials(token)),
            ));
        }
        environment.push(("GIT_TERMINAL_PROMPT".into(), Some("0".into())));
        environment.push(("GIT_CONFIG_COUNT".into(), Some(values.len().to_string())));
        for (index, (key, value)) in values.into_iter().enumerate() {
            environment.push((format!("GIT_CONFIG_KEY_{index}"), Some(key)));
            environment.push((format!("GIT_CONFIG_VALUE_{index}"), Some(value)));
        }
        environment
    }

    fn apply(&self, cmd: &mut Command) {
        for (key, value) in self.environment() {
            match value {
                Some(value) => cmd.env(key, value),
                None => cmd.env_remove(key),
            };
        }
    }

    fn redact(&self, text: &str) -> String {
        let proxy = self.proxy.trim();
        let mut secrets = vec![proxy.to_string()];
        if let Some((_, authority)) = proxy.split_once("://")
            && let Some((userinfo, _)) = authority
                .split('/')
                .next()
                .unwrap_or_default()
                .rsplit_once('@')
        {
            secrets.push(userinfo.to_string());
            if let Some((username, password)) = userinfo.split_once(':') {
                secrets.push(username.to_string());
                secrets.push(password.to_string());
            } else {
                secrets.push(userinfo.to_string());
            }
        }
        secrets.extend(
            [self.token.as_deref(), self.llm_token.as_deref()]
                .into_iter()
                .flatten()
                .map(str::to_string),
        );
        if let Some(token) = self.token.as_deref().filter(|token| !token.is_empty()) {
            secrets.push(github_basic_credentials(token));
        }
        secrets.retain(|secret| !secret.is_empty());
        secrets.sort_by_key(|secret| std::cmp::Reverse(secret.len()));
        secrets.dedup();
        let mut text = text.to_string();
        for secret in secrets {
            text = text.replace(&secret, "[redacted]");
        }
        text
    }
}

/// 为 PTY 提供与 OCR Git 子进程一致的环境；空值显式覆盖继承代理，不拼接远程 URL。
pub fn git_network_env(cfg: &Config) -> Vec<(String, String)> {
    GitNetwork::from_config(cfg)
        .environment()
        .into_iter()
        .map(|(key, value)| (key, value.unwrap_or_default()))
        .collect()
}

fn apply_ocr_proxy_environment(cmd: &mut Command, proxy: &str) {
    for name in PROXY_ENV_NAMES {
        cmd.env_remove(name);
    }
    let proxy = proxy.trim();
    if !proxy.is_empty() {
        for name in PROXY_VALUE_ENV_NAMES {
            cmd.env(name, proxy);
        }
    }
}

async fn run_git_process(
    cmd: &mut Command,
    cancel: Option<&Arc<AtomicBool>>,
    lang: &str,
) -> Result<std::process::Output> {
    check_cancel(cancel, lang)?;
    cmd.kill_on_drop(true)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = cmd.spawn().context("启动 Git 子进程失败")?;
    let mut stdout = child.stdout.take().context("Git stdout 不可用")?;
    let mut stderr = child.stderr.take().context("Git stderr 不可用")?;
    let stdout_task = tokio::spawn(async move {
        let mut bytes = Vec::new();
        stdout.read_to_end(&mut bytes).await.map(|_| bytes)
    });
    let stderr_task = tokio::spawn(async move {
        let mut bytes = Vec::new();
        stderr.read_to_end(&mut bytes).await.map(|_| bytes)
    });
    let status = loop {
        tokio::select! {
            status = child.wait() => break status.context("等待 Git 子进程失败")?,
            _ = tokio::time::sleep(Duration::from_millis(100)) => {
                if cancel.is_some_and(|flag| flag.load(Ordering::Relaxed)) {
                    let _ = child.kill().await;
                    let _ = child.wait().await;
                    let _ = stdout_task.await;
                    let _ = stderr_task.await;
                    anyhow::bail!("{}", crate::i18n::tr(lang, "err_ocr_cancelled"));
                }
            }
        }
    };
    let stdout = stdout_task
        .await
        .context("收集 Git stdout 失败")?
        .context("读取 Git stdout 失败")?;
    let stderr = stderr_task
        .await
        .context("收集 Git stderr 失败")?
        .context("读取 Git stderr 失败")?;
    Ok(std::process::Output {
        status,
        stdout,
        stderr,
    })
}

/// 在临时仓库里跑 git（失败带 stderr 尾部报错；鉴权只经环境传入且日志脱敏）。
async fn git_output(
    repo: &Path,
    args: &[&str],
    cancel: Option<&Arc<AtomicBool>>,
    lang: &str,
    network: &GitNetwork,
) -> Result<std::process::Output> {
    let mut cmd = Command::new("git");
    cmd.args(args).current_dir(repo);
    network.apply(&mut cmd);
    let out = run_git_process(&mut cmd, cancel, lang)
        .await
        .with_context(|| format!("执行 git（工作目录：{}）失败", repo.display()))?;
    if !out.status.success() {
        let stderr = network.redact(&String::from_utf8_lossy(&out.stderr));
        let tail: String = stderr
            .chars()
            .rev()
            .take(300)
            .collect::<String>()
            .chars()
            .rev()
            .collect();
        anyhow::bail!("git {:?} 失败：{}", args, tail.trim());
    }
    Ok(out)
}

async fn git(
    repo: &Path,
    args: &[&str],
    cancel: Option<&Arc<AtomicBool>>,
    lang: &str,
    network: &GitNetwork,
) -> Result<()> {
    git_output(repo, args, cancel, lang, network)
        .await
        .map(|_| ())
}

async fn check_context(
    path: &Path,
    identity: &ContextIdentity,
    cancel: Option<&Arc<AtomicBool>>,
    lang: &str,
    network: &GitNetwork,
) -> Result<()> {
    let metadata = std::fs::symlink_metadata(path)?;
    anyhow::ensure!(metadata.is_dir() && !metadata.file_type().is_symlink());
    let manifest = std::fs::read_to_string(path.join("context.json"))?;
    let actual = serde_json::from_str::<Value>(&manifest)?;
    anyhow::ensure!(actual == identity.manifest(), "context.json 身份不匹配");
    let repository = path.join("repository");
    let metadata = std::fs::symlink_metadata(&repository)?;
    anyhow::ensure!(metadata.is_dir() && !metadata.file_type().is_symlink());
    let mirror_path = read_gitdir_pointer(&repository)?;
    let Some(root) = path.parent() else {
        anyhow::bail!("上下文缺少父目录");
    };
    let expected_mirror = git_mirror(root, &git_repository_url(&identity.base_repo));
    anyhow::ensure!(
        git_path(&mirror_path) == git_path(&expected_mirror.path),
        "Git 指针与 mirror 不匹配：{} != {}",
        git_path(&mirror_path),
        git_path(&expected_mirror.path)
    );
    for sha in [&identity.base_sha, &identity.head_sha] {
        let object = format!("{sha}^{{commit}}");
        git_output(
            &mirror_path,
            &["cat-file", "-e", &object],
            cancel,
            lang,
            network,
        )
        .await?;
    }
    let output = git_output(
        &mirror_path,
        &["merge-base", &identity.base_sha, &identity.head_sha],
        cancel,
        lang,
        network,
    )
    .await?;
    anyhow::ensure!(!output.stdout.is_empty(), "base/head 没有 merge-base");
    Ok(())
}

async fn valid_context(
    path: &Path,
    identity: &ContextIdentity,
    cancel: Option<&Arc<AtomicBool>>,
    lang: &str,
    network: &GitNetwork,
) -> bool {
    check_context(path, identity, cancel, lang, network)
        .await
        .is_ok()
}

/// 解析 ocr 的 result.json：status=failed 报错；comments 原样收集；
/// summary.files_reviewed 进 files_reviewed。lang：错误文案语言（"zh"/"en"）。
fn parse_ocr_result_with_network(
    text: &str,
    lang: &str,
    network: &GitNetwork,
) -> Result<OcrRunOutcome> {
    let data: Value = serde_json::from_str(text.trim()).context("ocr result.json 不是合法 JSON")?;
    if !data.is_object() {
        anyhow::bail!("ocr result.json 顶层不是 JSON 对象");
    }
    let status = data["status"].as_str().unwrap_or("").to_string();
    if status == "failed" {
        let msg = network.redact(data["error"].as_str().unwrap_or(""));
        anyhow::bail!(
            "{}",
            crate::i18n::trf(lang, "err_ocr_failed_status", &[&msg])
        );
    }
    // complete / partial / success（及未知非 failed 状态）都算可用
    let comments = data["comments"].as_array().cloned().unwrap_or_default();
    let files_reviewed = data["summary"]["files_reviewed"].as_u64().unwrap_or(0) as usize;
    Ok(OcrRunOutcome {
        comments,
        files_reviewed,
        status,
    })
}

/// ocr 可执行文件名候选（先 .exe 后裸名，Windows / 类 Unix 都覆盖）。
const OCR_BIN_NAMES: [&str; 2] = ["ocr.exe", "ocr"];

/// 参数化候选解析（纯函数，便于单测）：按序返回第一个存在的文件。
/// a) ocr_path 显式配置（非空且非默认 "ocr"）且文件存在 → 用户配置优先
/// b) <exe 所在目录>/bin/ocr[.exe]（随包 sidecar，跟随安装布局）
/// c) <cwd>/bin/ocr[.exe]（开发布局：从仓库根跑 target/debug/…）
/// d) 原样返回 ocr_path（含默认 "ocr"，走 PATH 解析）
fn resolve_ocr_path_in(ocr_path: &str, exe_dir: Option<&Path>, cwd: &Path) -> PathBuf {
    if !ocr_path.is_empty() && ocr_path != "ocr" {
        let configured = Path::new(ocr_path);
        let candidate = if configured.is_absolute() {
            configured.to_path_buf()
        } else {
            cwd.join(configured)
        };
        if candidate.is_file() {
            return std::path::absolute(&candidate).unwrap_or(candidate);
        }
    }
    for base in [exe_dir.map(Path::to_path_buf), Some(cwd.to_path_buf())]
        .into_iter()
        .flatten()
    {
        for name in OCR_BIN_NAMES {
            let cand = base.join("bin").join(name);
            if cand.is_file() {
                return std::path::absolute(&cand).unwrap_or(cand);
            }
        }
    }
    PathBuf::from(ocr_path)
}

/// 含目录分隔符的相对 CLI 路径在启动前锚定父进程 cwd；裸命令名仍走 PATH。
pub fn resolve_cli_path_in(cli_path: &str, cwd: &Path) -> PathBuf {
    let path = Path::new(cli_path);
    if path.is_absolute() || path.components().count() == 1 {
        return path.to_path_buf();
    }
    let absolute = cwd.join(path);
    std::path::absolute(&absolute).unwrap_or(absolute)
}

const KIMI_BIN_NAMES: [&str; 2] = ["kimi.exe", "kimi"];

fn existing_kimi_cli(dir: &Path) -> Option<PathBuf> {
    KIMI_BIN_NAMES.into_iter().find_map(|name| {
        let candidate = dir.join(name);
        candidate
            .is_file()
            .then(|| std::path::absolute(&candidate).unwrap_or(candidate))
    })
}

fn resolve_kimi_cli_path_in(
    cli_path: &str,
    exe_dir: Option<&Path>,
    cwd: &Path,
    home_dir: Option<&Path>,
    path_env: Option<&std::ffi::OsStr>,
) -> PathBuf {
    let configured = cli_path.trim();
    let command = if configured.is_empty() {
        "kimi"
    } else {
        configured
    };
    if command != "kimi" {
        return resolve_cli_path_in(command, cwd);
    }
    for dir in [exe_dir.map(|dir| dir.join("bin")), Some(cwd.join("bin"))]
        .into_iter()
        .flatten()
    {
        if let Some(candidate) = existing_kimi_cli(&dir) {
            return candidate;
        }
    }
    if let Some(path_env) = path_env {
        for dir in std::env::split_paths(path_env) {
            if let Some(candidate) = existing_kimi_cli(&dir) {
                return candidate;
            }
        }
    }
    if let Some(candidate) = home_dir
        .map(|dir| dir.join(".kimi-code").join("bin"))
        .and_then(|dir| existing_kimi_cli(&dir))
    {
        return candidate;
    }
    PathBuf::from(command)
}

/// 默认 Kimi CLI 依次查找随包 bin、开发布局 bin、PATH 和官方用户安装目录。
pub fn resolve_kimi_cli_path(cli_path: &str) -> PathBuf {
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|path| path.parent().map(Path::to_path_buf));
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let home_dir = std::env::var_os("USERPROFILE")
        .filter(|value| !value.is_empty())
        .or_else(|| std::env::var_os("HOME").filter(|value| !value.is_empty()))
        .map(PathBuf::from);
    let path_env = std::env::var_os("PATH");
    resolve_kimi_cli_path_in(
        cli_path,
        exe_dir.as_deref(),
        &cwd,
        home_dir.as_deref(),
        path_env.as_deref(),
    )
}

/// 解析 ocr CLI 路径：显式配置 > 随包 bin/（exe 旁）> 开发布局 bin/（cwd 下）> PATH。
pub fn resolve_ocr_path(cfg: &Config) -> PathBuf {
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()));
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    resolve_ocr_path_in(&cfg.ocr_path, exe_dir.as_deref(), &cwd)
}

fn check_cancel(cancel: Option<&Arc<AtomicBool>>, lang: &str) -> Result<()> {
    if cancel.is_some_and(|flag| flag.load(Ordering::Relaxed)) {
        anyhow::bail!("{}", crate::i18n::tr(lang, "err_ocr_cancelled"));
    }
    Ok(())
}

fn ocr_progress_text(line: &str) -> Option<String> {
    let text = line.trim();
    if text.is_empty() {
        return None;
    }
    Some(text.chars().take(240).collect())
}

async fn run_streaming_process(
    cmd: &mut Command,
    lang: &str,
    progress: &mut (dyn FnMut(String) + Send),
    cancel: Option<Arc<AtomicBool>>,
    network: &GitNetwork,
) -> Result<()> {
    use crate::i18n::{tr, trf};
    check_cancel(cancel.as_ref(), lang)?;
    let program = cmd.as_std().get_program().to_string_lossy().to_string();
    let mut child = cmd
        .spawn()
        .context(trf(lang, "err_ocr_spawn", &[&program]))?;
    let stderr = child.stderr.take().context(tr(lang, "err_ocr_no_stderr"))?;
    let mut lines = BufReader::new(stderr).lines();
    let mut tail = VecDeque::<String>::new();
    let deadline = tokio::time::Instant::now() + OCR_TIMEOUT;
    let mut exit_status = None;
    let status = loop {
        tokio::select! {
            status = child.wait(), if exit_status.is_none() => {
                exit_status = Some(status.context(tr(lang, "err_ocr_wait"))?);
            }
            line = lines.next_line() => {
                match line {
                    Ok(Some(line)) => {
                        let line = network.redact(&line);
                        if let Some(text) = ocr_progress_text(&line) {
                            if tail.len() == 12 {
                                tail.pop_front();
                            }
                            tail.push_back(text.clone());
                            progress(format!("OCR · {text}"));
                        }
                    }
                    Ok(None) => {
                        break match exit_status {
                            Some(status) => status,
                            None => child.wait().await.context(tr(lang, "err_ocr_wait"))?,
                        };
                    }
                    Err(e) => {
                        let _ = child.kill().await;
                        let _ = child.wait().await;
                        return Err(e).context(tr(lang, "err_ocr_read_progress"));
                    }
                }
            }
            _ = tokio::time::sleep_until(deadline) => {
                let _ = child.kill().await;
                let _ = child.wait().await;
                anyhow::bail!(
                    "{}",
                    crate::i18n::trf(
                        lang,
                        "err_ocr_timeout",
                        &[&(OCR_TIMEOUT.as_secs() / 60).to_string()],
                    )
                );
            }
            _ = tokio::time::sleep(Duration::from_millis(250)) => {
                if cancel.as_ref().is_some_and(|flag| flag.load(Ordering::Relaxed)) {
                    let _ = child.kill().await;
                    let _ = child.wait().await;
                    anyhow::bail!("{}", tr(lang, "err_ocr_cancelled"));
                }
            }
        }
    };
    if !status.success() {
        let detail = tail.into_iter().collect::<Vec<_>>().join("\n");
        let detail = detail
            .chars()
            .rev()
            .take(500)
            .collect::<String>()
            .chars()
            .rev()
            .collect::<String>();
        let detail = network.redact(&detail);
        match status.code() {
            Some(code) => anyhow::bail!(
                "{}",
                trf(lang, "err_ocr_exit", &[&code.to_string(), detail.trim()])
            ),
            None => anyhow::bail!("{}", trf(lang, "err_ocr_terminated", &[detail.trim()])),
        }
    }
    Ok(())
}

fn git_repository_url(repository: &str) -> String {
    if repository.starts_with("file://") {
        repository.to_string()
    } else {
        format!("https://github.com/{repository}.git")
    }
}

#[derive(Clone)]
struct GitMirror {
    path: PathBuf,
    url: String,
}

fn git_mirror(root: &Path, url: &str) -> GitMirror {
    use sha2::Digest as _;
    let hash = format!("{:x}", sha2::Sha256::digest(url.as_bytes()));
    GitMirror {
        path: root
            .join(".git-mirrors")
            .join(format!("{}.git", &hash[..16])),
        url: url.to_string(),
    }
}

fn git_path(path: &Path) -> String {
    let absolute = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    let text = absolute.to_string_lossy();
    let text = text.strip_prefix(r"\\?\").unwrap_or(&text);
    text.replace('\\', "/")
}

pub fn repository_mirror_path(root: &Path, repository: &str) -> PathBuf {
    git_mirror(root, &git_repository_url(repository)).path
}

pub fn write_context_file_atomic(path: &Path, contents: &[u8]) -> Result<()> {
    if std::fs::read(path).is_ok_and(|current| current == contents) {
        return Ok(());
    }
    let parent = path.parent().context("上下文文件缺少父目录")?;
    std::fs::create_dir_all(parent)?;
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let counter = COUNTER.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    let temporary = path.with_extension(format!("part-{}-{counter}-{nanos:x}", std::process::id()));
    let write_result = (|| -> Result<()> {
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temporary)?;
        file.write_all(contents)?;
        file.sync_all()?;
        std::fs::rename(&temporary, path)?;
        Ok(())
    })();
    if write_result.is_err() {
        let _ = std::fs::remove_file(&temporary);
    }
    write_result
}

pub fn write_repository_gitdir(repository: &Path, mirror: &Path) -> Result<()> {
    std::fs::create_dir_all(repository).context("创建轻量 Git repository 失败")?;
    write_context_file_atomic(
        &repository.join(".git"),
        format!("gitdir: {}\n", git_path(mirror)).as_bytes(),
    )
    .context("写入轻量 Git repository 指针失败")
}

fn read_gitdir_pointer(repository: &Path) -> Result<PathBuf> {
    let pointer = repository.join(".git");
    let metadata = std::fs::symlink_metadata(&pointer).context("读取 Git 指针元数据失败")?;
    anyhow::ensure!(
        metadata.is_file() && !metadata.file_type().is_symlink(),
        "Git 指针必须是普通文本文件"
    );
    let text = std::fs::read_to_string(pointer).context("读取 Git 指针失败")?;
    let path = text
        .strip_prefix("gitdir: ")
        .context("Git 指针格式无效")?
        .trim();
    anyhow::ensure!(
        !path.is_empty() && Path::new(path).is_absolute(),
        "Git 指针必须指向绝对路径"
    );
    Ok(PathBuf::from(path))
}

pub fn validate_repository_gitdir(repository: &Path, mirror: &Path) -> Result<()> {
    let actual = read_gitdir_pointer(repository)?;
    anyhow::ensure!(
        git_path(&actual) == git_path(mirror),
        "轻量 Git repository 指针与快照 mirror 不一致"
    );
    Ok(())
}

fn path_lock(path: &Path) -> Arc<tokio::sync::Mutex<()>> {
    static LOCKS: OnceLock<std::sync::Mutex<HashMap<PathBuf, Weak<tokio::sync::Mutex<()>>>>> =
        OnceLock::new();
    let path = PathBuf::from(git_path(path));
    let locks = LOCKS.get_or_init(|| std::sync::Mutex::new(HashMap::new()));
    let mut locks = locks.lock().unwrap_or_else(|error| error.into_inner());
    if let Some(lock) = locks.get(&path).and_then(Weak::upgrade) {
        return lock;
    }
    let lock = Arc::new(tokio::sync::Mutex::new(()));
    locks.insert(path, Arc::downgrade(&lock));
    lock
}

async fn lock_path(
    path: &Path,
    cancel: Option<&Arc<AtomicBool>>,
    lang: &str,
) -> Result<tokio::sync::OwnedMutexGuard<()>> {
    let lock = path_lock(path);
    check_cancel(cancel, lang)?;
    let pending = lock.lock_owned();
    tokio::pin!(pending);
    loop {
        tokio::select! {
            guard = &mut pending => {
                check_cancel(cancel, lang)?;
                return Ok(guard);
            }
            _ = tokio::time::sleep(Duration::from_millis(250)) => check_cancel(cancel, lang)?,
        }
    }
}

async fn lock_git_mirror(
    mirror: &GitMirror,
    cancel: Option<&Arc<AtomicBool>>,
    lang: &str,
) -> Result<tokio::sync::OwnedMutexGuard<()>> {
    lock_path(&mirror.path, cancel, lang).await
}

async fn git_mirror_is_shallow(
    mirror: &GitMirror,
    cancel: Option<&Arc<AtomicBool>>,
    lang: &str,
    network: &GitNetwork,
) -> Result<bool> {
    git_output(
        mirror.path.as_path(),
        &["rev-parse", "--is-shallow-repository"],
        cancel,
        lang,
        network,
    )
    .await
    .map(|output| String::from_utf8_lossy(&output.stdout).trim() == "true")
}

const SHALLOW_LOCK_STALE_AFTER: Duration = Duration::from_secs(15 * 60);

fn shallow_lock_is_stale(modified: SystemTime, now: SystemTime) -> bool {
    now.duration_since(modified)
        .is_ok_and(|age| age >= SHALLOW_LOCK_STALE_AFTER)
}

fn recover_stale_shallow_lock(mirror: &Path) -> Result<()> {
    let lock_path = mirror.join("shallow.lock");
    let metadata = match std::fs::symlink_metadata(&lock_path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => {
            return Err(error).with_context(|| {
                format!("读取 Git shallow.lock 元数据失败: {}", lock_path.display())
            });
        }
    };
    if !metadata.file_type().is_file() {
        return Ok(());
    }
    let modified = metadata.modified().with_context(|| {
        format!(
            "读取 Git shallow.lock 修改时间失败: {}",
            lock_path.display()
        )
    })?;
    let now = SystemTime::now();
    if !shallow_lock_is_stale(modified, now) {
        return Ok(());
    }
    match std::fs::remove_file(&lock_path) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => {
            return Err(error).with_context(|| {
                format!("删除过期 Git shallow.lock 失败: {}", lock_path.display())
            });
        }
    }
    tracing::warn!(
        mirror = %mirror.display(),
        lock = %lock_path.display(),
        age_seconds = now.duration_since(modified).unwrap_or_default().as_secs(),
        "删除过期 Git shallow.lock"
    );
    Ok(())
}

async fn prepare_git_mirror(
    mirror: &GitMirror,
    shas: &[&str],
    cancel: Option<&Arc<AtomicBool>>,
    lang: &str,
    network: &GitNetwork,
) -> Result<()> {
    let _guard = lock_git_mirror(mirror, cancel, lang).await?;
    let parent = mirror.path.parent().context("Git mirror 缺少父目录")?;
    std::fs::create_dir_all(parent)?;
    let is_new = !mirror.path.exists();
    let mirror_path = git_path(&mirror.path);
    git(
        parent,
        &["init", "--quiet", "--bare", &mirror_path],
        cancel,
        lang,
        network,
    )
    .await?;

    let mut missing = Vec::new();
    for sha in shas {
        check_cancel(cancel, lang)?;
        let object = format!("{sha}^{{commit}}");
        if git_output(
            &mirror.path,
            &["cat-file", "-e", &object],
            cancel,
            lang,
            network,
        )
        .await
        .is_err()
        {
            missing.push(*sha);
        } else {
            let mirror_ref = format!("refs/pr-desk/{sha}");
            git(
                &mirror.path,
                &["update-ref", &mirror_ref, sha],
                cancel,
                lang,
                network,
            )
            .await?;
        }
    }
    if missing.is_empty() {
        tracing::info!(mirror = %mirror.path.display(), "OCR Git mirror 复用已有对象");
        return Ok(());
    }

    check_cancel(cancel, lang)?;
    let shallow = is_new || git_mirror_is_shallow(mirror, cancel, lang, network).await?;
    let mut args = vec!["fetch".to_string(), "--no-tags".to_string()];
    if shallow {
        args.push("--depth=64".to_string());
    }
    args.push(mirror.url.clone());
    for sha in &missing {
        args.push(format!("{sha}:refs/pr-desk/{sha}"));
    }
    tracing::info!(
        mirror = %mirror.path.display(),
        commits = missing.len(),
        mode = if shallow { "depth64" } else { "full" },
        "OCR Git mirror 下载缺失对象"
    );
    recover_stale_shallow_lock(&mirror.path)?;
    let args = args.iter().map(String::as_str).collect::<Vec<_>>();
    git(&mirror.path, &args, cancel, lang, network).await
}

async fn deepen_git_mirror(
    mirror: &GitMirror,
    shas: &[&str],
    cancel: Option<&Arc<AtomicBool>>,
    lang: &str,
    network: &GitNetwork,
) -> Result<()> {
    let _guard = lock_git_mirror(mirror, cancel, lang).await?;
    if !git_mirror_is_shallow(mirror, cancel, lang, network).await? {
        return Ok(());
    }
    check_cancel(cancel, lang)?;
    let mut args = vec![
        "fetch".to_string(),
        "--no-tags".to_string(),
        "--deepen=256".to_string(),
        mirror.url.clone(),
    ];
    args.extend(shas.iter().map(|sha| (*sha).to_string()));
    tracing::info!(mirror = %mirror.path.display(), "OCR Git mirror deepen256");
    recover_stale_shallow_lock(&mirror.path)?;
    let args = args.iter().map(String::as_str).collect::<Vec<_>>();
    git(&mirror.path, &args, cancel, lang, network).await
}

async fn unshallow_git_mirror(
    mirror: &GitMirror,
    shas: &[&str],
    cancel: Option<&Arc<AtomicBool>>,
    lang: &str,
    network: &GitNetwork,
) -> Result<()> {
    let _guard = lock_git_mirror(mirror, cancel, lang).await?;
    if !git_mirror_is_shallow(mirror, cancel, lang, network).await? {
        return Ok(());
    }
    check_cancel(cancel, lang)?;
    let mut args = vec![
        "fetch".to_string(),
        "--no-tags".to_string(),
        "--unshallow".to_string(),
        mirror.url.clone(),
    ];
    args.extend(shas.iter().map(|sha| (*sha).to_string()));
    tracing::info!(mirror = %mirror.path.display(), "OCR Git mirror unshallow");
    recover_stale_shallow_lock(&mirror.path)?;
    let args = args.iter().map(String::as_str).collect::<Vec<_>>();
    git(&mirror.path, &args, cancel, lang, network).await
}

async fn mirror_has_merge_base(
    mirror: &GitMirror,
    base_sha: &str,
    head_sha: &str,
    cancel: Option<&Arc<AtomicBool>>,
    lang: &str,
    network: &GitNetwork,
) -> bool {
    git_output(
        &mirror.path,
        &["merge-base", base_sha, head_sha],
        cancel,
        lang,
        network,
    )
    .await
    .is_ok_and(|output| !output.stdout.is_empty())
}

async fn configure_git_mirror(
    mirror: &GitMirror,
    pr_repository: &str,
    number: i64,
    cancel: Option<&Arc<AtomicBool>>,
    lang: &str,
    network: &GitNetwork,
) -> Result<()> {
    let _guard = lock_git_mirror(mirror, cancel, lang).await?;
    let remote = format!("pr-desk-pr-{number}");
    let pull_ref = format!("refs/pull/{number}/head");
    let fetch_refspec = format!("+{pull_ref}:refs/remotes/{remote}/head");
    let remote_url = git_repository_url(pr_repository);
    let remote_url_key = format!("remote.{remote}.url");
    let remote_fetch_key = format!("remote.{remote}.fetch");
    let remote_tags_key = format!("remote.{remote}.tagOpt");
    git(
        &mirror.path,
        &["config", "--replace-all", "remote.origin.url", &mirror.url],
        cancel,
        lang,
        network,
    )
    .await?;
    git(
        &mirror.path,
        &["config", "--replace-all", &remote_url_key, &remote_url],
        cancel,
        lang,
        network,
    )
    .await?;
    git(
        &mirror.path,
        &["config", "--replace-all", &remote_fetch_key, &fetch_refspec],
        cancel,
        lang,
        network,
    )
    .await?;
    git(
        &mirror.path,
        &["config", &remote_tags_key, "--no-tags"],
        cancel,
        lang,
        network,
    )
    .await
}

pub async fn build_ocr_git_snapshot(
    cfg: &Config,
    repo: &str,
    meta: &Value,
    diff: &str,
    root: &Path,
    progress: &mut (dyn FnMut(String) + Send),
    lang: &str,
    cancel: Option<Arc<AtomicBool>>,
) -> Result<OcrGitSnapshot> {
    use crate::i18n::tr;
    let network = GitNetwork::from_config(cfg);
    let base_sha = meta["base"]["sha"].as_str().unwrap_or("").to_string();
    let head_sha = meta["head"]["sha"].as_str().unwrap_or("").to_string();
    if base_sha.is_empty() || head_sha.is_empty() {
        anyhow::bail!("{}", tr(lang, "err_missing_sha"));
    }
    if crate::diffview::split_files(diff).is_empty() {
        anyhow::bail!("{}", tr(lang, "err_empty_diff"));
    }
    let base_repo = meta["base"]["repo"]["full_name"]
        .as_str()
        .unwrap_or(repo)
        .to_string();
    let head_repo = meta["head"]["repo"]["full_name"]
        .as_str()
        .unwrap_or(&base_repo)
        .to_string();
    let identity = ContextIdentity {
        repo: repo.to_string(),
        number: meta["number"].as_i64().unwrap_or(0),
        base_sha: base_sha.clone(),
        head_sha: head_sha.clone(),
        base_repo,
        head_repo,
    };
    let final_path = context_dir_for(repo, identity.number, &base_sha, &head_sha, root);
    let _context_guard = lock_path(&final_path, cancel.as_ref(), lang).await?;
    let base_mirror = git_mirror(root, &git_repository_url(&identity.base_repo));
    let snapshot = |path: PathBuf| OcrGitSnapshot {
        path: path.join("repository"),
        mirror_path: base_mirror.path.clone(),
        repo: identity.repo.clone(),
        number: identity.number,
        base_repo: identity.base_repo.clone(),
        base_sha: base_sha.clone(),
        head_sha: head_sha.clone(),
    };
    if valid_context(&final_path, &identity, cancel.as_ref(), lang, &network).await {
        configure_git_mirror(
            &base_mirror,
            repo,
            identity.number,
            cancel.as_ref(),
            lang,
            &network,
        )
        .await?;
        return Ok(snapshot(final_path));
    }
    if std::fs::symlink_metadata(&final_path).is_ok() {
        let metadata = std::fs::symlink_metadata(&final_path)?;
        if !metadata.is_dir() || metadata.file_type().is_symlink() {
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|duration| duration.as_nanos())
                .unwrap_or(0);
            let backup =
                final_path.with_extension(format!("incomplete-{}-{nanos}", std::process::id()));
            std::fs::rename(&final_path, &backup).context("备份未完成的评审上下文失败")?;
        }
    }

    check_cancel(cancel.as_ref(), lang)?;
    progress(if lang == "en" {
        "Preparing the read-only Git context…".into()
    } else {
        "正在准备只读 Git 上下文…".into()
    });
    let head_mirror = GitMirror {
        path: base_mirror.path.clone(),
        url: git_repository_url(&identity.head_repo),
    };
    let same_mirror = base_mirror.url == head_mirror.url;
    if same_mirror {
        prepare_git_mirror(
            &base_mirror,
            &[&identity.base_sha, &identity.head_sha],
            cancel.as_ref(),
            lang,
            &network,
        )
        .await?;
    } else {
        for (mirror, sha) in [
            (&base_mirror, identity.base_sha.as_str()),
            (&head_mirror, identity.head_sha.as_str()),
        ] {
            check_cancel(cancel.as_ref(), lang)?;
            prepare_git_mirror(mirror, &[sha], cancel.as_ref(), lang, &network).await?;
        }
    }

    if !mirror_has_merge_base(
        &base_mirror,
        &identity.base_sha,
        &identity.head_sha,
        cancel.as_ref(),
        lang,
        &network,
    )
    .await
    {
        if same_mirror {
            deepen_git_mirror(
                &base_mirror,
                &[&identity.base_sha, &identity.head_sha],
                cancel.as_ref(),
                lang,
                &network,
            )
            .await?;
        } else {
            for (mirror, sha) in [
                (&base_mirror, identity.base_sha.as_str()),
                (&head_mirror, identity.head_sha.as_str()),
            ] {
                check_cancel(cancel.as_ref(), lang)?;
                deepen_git_mirror(mirror, &[sha], cancel.as_ref(), lang, &network).await?;
            }
        }
    }
    if !mirror_has_merge_base(
        &base_mirror,
        &identity.base_sha,
        &identity.head_sha,
        cancel.as_ref(),
        lang,
        &network,
    )
    .await
    {
        if same_mirror {
            unshallow_git_mirror(
                &base_mirror,
                &[&identity.base_sha, &identity.head_sha],
                cancel.as_ref(),
                lang,
                &network,
            )
            .await?;
        } else {
            for (mirror, sha) in [
                (&base_mirror, identity.base_sha.as_str()),
                (&head_mirror, identity.head_sha.as_str()),
            ] {
                check_cancel(cancel.as_ref(), lang)?;
                unshallow_git_mirror(mirror, &[sha], cancel.as_ref(), lang, &network).await?;
            }
        }
    }
    git_output(
        &base_mirror.path,
        &["merge-base", &identity.base_sha, &identity.head_sha],
        cancel.as_ref(),
        lang,
        &network,
    )
    .await?;
    configure_git_mirror(
        &base_mirror,
        repo,
        identity.number,
        cancel.as_ref(),
        lang,
        &network,
    )
    .await?;

    std::fs::create_dir_all(&final_path)?;
    let repository = final_path.join("repository");
    if std::fs::symlink_metadata(&repository).is_ok() {
        let metadata = std::fs::symlink_metadata(&repository)?;
        anyhow::ensure!(
            metadata.is_dir() && !metadata.file_type().is_symlink(),
            "轻量 Git repository 路径不是普通目录"
        );
    }
    write_repository_gitdir(&repository, &base_mirror.path)?;
    check_cancel(cancel.as_ref(), lang)?;
    write_context_file_atomic(
        &final_path.join("context.json"),
        &serde_json::to_vec_pretty(&identity.manifest())?,
    )?;
    check_context(&final_path, &identity, cancel.as_ref(), lang, &network)
        .await
        .context("轻量 Git 上下文校验失败")?;
    Ok(snapshot(final_path))
}

struct ReviewWorktree {
    path: PathBuf,
    index_path: PathBuf,
    result_path: PathBuf,
    remove_on_drop: bool,
}

impl ReviewWorktree {
    async fn create(
        snapshot: &OcrGitSnapshot,
        cancel: Option<&Arc<AtomicBool>>,
        lang: &str,
    ) -> Result<Self> {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        check_cancel(cancel, lang)?;
        let counter = COUNTER.fetch_add(1, Ordering::Relaxed);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        let path = snapshot.context_root().join(format!(
            "review-worktree-{}-{counter}-{nanos:x}",
            std::process::id()
        ));
        let path = std::path::absolute(path).context("解析临时 OCR 工作树绝对路径失败")?;
        std::fs::create_dir(&path).context("创建临时 OCR 工作树失败")?;
        let review = Self {
            index_path: path.join(".review-index"),
            result_path: path.join("result.json"),
            path,
            remove_on_drop: true,
        };
        write_repository_gitdir(&review.path, &snapshot.mirror_path)?;
        let mut checkout = Command::new("git");
        checkout
            .args([
                "-c",
                "core.longpaths=true",
                "checkout",
                "--quiet",
                "--detach",
                snapshot.head_sha(),
            ])
            .current_dir(&review.path)
            .env("GIT_WORK_TREE", &review.path)
            .env("GIT_INDEX_FILE", &review.index_path);
        GitNetwork::default().apply(&mut checkout);
        let output = run_git_process(&mut checkout, cancel, lang)
            .await
            .context("初始化临时 OCR 工作树失败")?;
        anyhow::ensure!(
            output.status.success(),
            "初始化临时 OCR 工作树失败：{}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
        check_cancel(cancel, lang)?;
        Ok(review)
    }

    fn path(&self) -> &Path {
        &self.path
    }

    fn result_path(&self) -> &Path {
        &self.result_path
    }

    fn into_persistent_path(mut self) -> PathBuf {
        self.remove_on_drop = false;
        self.path.clone()
    }
}

impl Drop for ReviewWorktree {
    fn drop(&mut self) {
        if self.remove_on_drop {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }
}

pub async fn create_agent_worktree(
    snapshot: &OcrGitSnapshot,
    cancel: Option<&Arc<AtomicBool>>,
    lang: &str,
) -> Result<PathBuf> {
    Ok(ReviewWorktree::create(snapshot, cancel, lang)
        .await?
        .into_persistent_path())
}

/// 使用调用方固定的同一份 Diff 快照运行 OCR。
pub async fn run_ocr_review_with_diff(
    cfg: &Config,
    repo: &str,
    meta: &Value,
    diff: &str,
    progress: &mut (dyn FnMut(String) + Send),
    lang: &str,
    cancel: Option<Arc<AtomicBool>>,
    refresh_background: Option<&str>,
) -> Result<OcrRunOutcome> {
    use crate::i18n::{tr, trf};
    let title = meta["title"].as_str().unwrap_or("");
    let body = meta["body"].as_str().unwrap_or("");
    let mut background: String = format!("{title}\n{body}")
        .chars()
        .take(BACKGROUND_MAX_CHARS)
        .collect();
    if let Some(context) = refresh_background.filter(|s| !s.trim().is_empty()) {
        background.push_str("\n\n<review-discussion>\n");
        background.push_str(context);
        background.push_str("\n</review-discussion>");
    }

    let snapshot = build_ocr_git_snapshot(
        cfg,
        repo,
        meta,
        diff,
        &cfg.kimi_workspace_root_path(),
        progress,
        lang,
        cancel.clone(),
    )
    .await?;
    let review_worktree = ReviewWorktree::create(&snapshot, cancel.as_ref(), lang).await?;

    // LLM 配置：经环境变量传给 ocr 子进程（OCR_CONFIG_PATH 只对 ocr 的 config 子命令生效，
    // review 的 LLM resolver 只认 OCR_LLM_* 环境变量和 ~/.opencodereview/config.json——后者不动）。
    // 未配置 LLM 时不设这些变量，ocr 用自家全局配置。代理始终显式设置，空配置会清除继承值。
    let network = GitNetwork::from_config(cfg);
    let ocr_bin = resolve_ocr_path(cfg);
    let mut cmd = Command::new(&ocr_bin);
    apply_ocr_proxy_environment(&mut cmd, &cfg.proxy);
    cmd.arg("review")
        .arg("--repo")
        .arg(review_worktree.path())
        .arg("--from")
        .arg(snapshot.base_sha())
        .arg("--to")
        .arg(snapshot.head_sha())
        .arg("--format")
        .arg("json")
        .arg("--audience")
        .arg("human")
        .arg("--output")
        .arg(review_worktree.result_path())
        .arg("--background")
        .arg(&background)
        .current_dir(review_worktree.path())
        .env("GIT_WORK_TREE", review_worktree.path())
        .env("GIT_INDEX_FILE", &review_worktree.index_path)
        .kill_on_drop(true)
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    if let Some(llm) = LlmSettings::from_config(cfg) {
        cmd.env("OCR_LLM_URL", &llm.base_url)
            .env("OCR_LLM_TOKEN", &llm.api_key)
            .env("OCR_LLM_MODEL", &llm.model)
            .env("OCR_LLM_PROTOCOL", "openai");
    }

    progress(
        trf(
            lang,
            "prog_ocr_running",
            &[&(OCR_TIMEOUT.as_secs() / 60).to_string()],
        )
        .into(),
    );
    run_streaming_process(&mut cmd, lang, progress, cancel, &network).await?;

    progress(tr(lang, "prog_parse_ocr").into());
    let text = std::fs::read_to_string(review_worktree.result_path())
        .context(tr(lang, "err_ocr_no_result"))?;
    let outcome = parse_ocr_result_with_network(&text, lang, &network)?;
    progress(trf(
        lang,
        "ocr_done",
        &[
            &outcome.comments.len().to_string(),
            &outcome.files_reviewed.to_string(),
        ],
    ));
    Ok(outcome)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mirror_paths_are_absolute_before_creation() {
        let relative = PathBuf::from("data/kimi-workspaces/.git-mirrors/not-created.git");
        let resolved = git_path(&relative);
        assert!(Path::new(&resolved).is_absolute(), "{resolved}");
    }

    #[tokio::test]
    async fn relative_mirror_initialization_does_not_nest_data_directory() {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = PathBuf::from(format!(
            "target/pr-desk-relative-mirror-{}-{unique}",
            std::process::id()
        ));
        let mirror = git_mirror(&root, "file:///definitely-not-a-pr-desk-repository");
        let result = prepare_git_mirror(
            &mirror,
            &["0000000000000000000000000000000000000000"],
            None,
            "zh",
            &GitNetwork::default(),
        )
        .await;
        assert!(result.is_err());
        assert!(mirror.path.join("HEAD").is_file());
        assert!(!mirror.path.join("data").exists());
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn shallow_lock_recovery_removes_only_stale_lock() {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "pr-desk-shallow-lock-test-{}-{unique}",
            std::process::id()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let lock = root.join("shallow.lock");
        let now = SystemTime::now();
        assert!(shallow_lock_is_stale(now - SHALLOW_LOCK_STALE_AFTER, now));
        assert!(!shallow_lock_is_stale(
            now - SHALLOW_LOCK_STALE_AFTER + Duration::from_secs(1),
            now
        ));
        assert!(!shallow_lock_is_stale(now + SHALLOW_LOCK_STALE_AFTER, now));

        std::fs::write(&lock, []).unwrap();
        set_test_mtime(&lock, now - SHALLOW_LOCK_STALE_AFTER);
        recover_stale_shallow_lock(&root).unwrap();
        assert!(!lock.exists());

        for modified in [
            now - SHALLOW_LOCK_STALE_AFTER + Duration::from_secs(1),
            now + SHALLOW_LOCK_STALE_AFTER,
        ] {
            std::fs::write(&lock, []).unwrap();
            set_test_mtime(&lock, modified);
            recover_stale_shallow_lock(&root).unwrap();
            assert!(lock.is_file());
        }

        let other = root.join("other.lock");
        std::fs::write(&other, []).unwrap();
        set_test_mtime(&other, now - SHALLOW_LOCK_STALE_AFTER);
        recover_stale_shallow_lock(&root).unwrap();
        assert!(other.is_file());
        std::fs::remove_file(&lock).unwrap();
        recover_stale_shallow_lock(&root).unwrap();
        let _ = std::fs::remove_dir_all(root);
    }

    #[tokio::test]
    async fn prepare_fetches_after_recovering_stale_shallow_lock() {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "pr-desk-stale-lock-fetch-test-{}-{unique}",
            std::process::id()
        ));
        let seed = root.join("seed");
        std::fs::create_dir_all(&seed).unwrap();
        test_git(&seed, &["init", "--quiet"]);
        std::fs::write(seed.join("file.txt"), "parent\n").unwrap();
        test_git(&seed, &["add", "."]);
        test_git(
            &seed,
            &[
                "-c",
                "user.email=test@local",
                "-c",
                "user.name=test",
                "commit",
                "--quiet",
                "-m",
                "parent",
            ],
        );
        std::fs::write(seed.join("file.txt"), "base\n").unwrap();
        test_git(
            &seed,
            &[
                "-c",
                "user.email=test@local",
                "-c",
                "user.name=test",
                "commit",
                "--quiet",
                "-am",
                "base",
            ],
        );
        let base_sha = test_git(&seed, &["rev-parse", "HEAD"]);
        let mirror = git_mirror(&root, &test_file_url(&seed));
        let mirror_parent = mirror.path.parent().unwrap();
        std::fs::create_dir_all(mirror_parent).unwrap();
        test_git(
            mirror_parent,
            &["init", "--quiet", "--bare", &git_path(&mirror.path)],
        );
        test_git(
            &mirror.path,
            &["fetch", "--quiet", "--depth=1", &mirror.url, &base_sha],
        );
        test_git(
            &mirror.path,
            &["update-ref", &format!("refs/pr-desk/{base_sha}"), &base_sha],
        );
        assert_eq!(
            test_git(&mirror.path, &["rev-parse", "--is-shallow-repository"]),
            "true"
        );

        std::fs::write(seed.join("file.txt"), "head\n").unwrap();
        test_git(
            &seed,
            &[
                "-c",
                "user.email=test@local",
                "-c",
                "user.name=test",
                "commit",
                "--quiet",
                "-am",
                "head",
            ],
        );
        let head_sha = test_git(&seed, &["rev-parse", "HEAD"]);
        let lock = mirror.path.join("shallow.lock");
        std::fs::write(&lock, []).unwrap();
        set_test_mtime(&lock, SystemTime::now() - SHALLOW_LOCK_STALE_AFTER);

        prepare_git_mirror(&mirror, &[&head_sha], None, "zh", &GitNetwork::default())
            .await
            .unwrap();
        assert!(!lock.exists());
        assert_eq!(
            test_git(
                &mirror.path,
                &["rev-parse", &format!("refs/pr-desk/{head_sha}")],
            ),
            head_sha
        );
        assert_eq!(
            test_git(&mirror.path, &["show", &format!("{head_sha}:file.txt")]),
            "head"
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[tokio::test]
    async fn bare_context_does_not_require_mirror_cache_ref() {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "pr-desk-mirror-ref-test-{}-{unique}",
            std::process::id()
        ));
        let seed = root.join("seed");
        std::fs::create_dir_all(&seed).unwrap();
        test_git(&seed, &["init", "--quiet"]);
        std::fs::write(seed.join("file.txt"), "content\n").unwrap();
        test_git(&seed, &["add", "."]);
        test_git(
            &seed,
            &[
                "-c",
                "user.email=test@local",
                "-c",
                "user.name=test",
                "commit",
                "--quiet",
                "-m",
                "head",
            ],
        );
        let sha = test_git(&seed, &["rev-parse", "HEAD"]);
        let mirror = git_mirror(&root, &test_file_url(&seed));
        let mirror_parent = mirror.path.parent().unwrap();
        std::fs::create_dir_all(mirror_parent).unwrap();
        test_git(
            mirror_parent,
            &["init", "--quiet", "--bare", &git_path(&mirror.path)],
        );
        test_git(&mirror.path, &["fetch", "--quiet", &git_path(&seed), &sha]);
        test_git(&mirror.path, &["update-ref", "refs/heads/seed", &sha]);

        let repository = root.join("context/repository");
        write_repository_gitdir(&repository, &mirror.path).unwrap();
        assert_eq!(
            test_git(&repository, &["show", &format!("{sha}:file.txt")]),
            "content"
        );
        assert!(!repository.join("objects").exists());
        assert!(
            git_output(
                &mirror.path,
                &["rev-parse", &format!("refs/pr-desk/{sha}")],
                None,
                "zh",
                &GitNetwork::default(),
            )
            .await
            .is_err()
        );
        prepare_git_mirror(&mirror, &[&sha], None, "zh", &GitNetwork::default())
            .await
            .unwrap();
        assert_eq!(
            test_git(&mirror.path, &["rev-parse", &format!("refs/pr-desk/{sha}")]),
            sha
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn parse_result_complete() {
        let text = r#"{
            "status": "complete",
            "comments": [
                {"path": "src/a.rs", "content": "这里可能越界", "start_line": 10, "end_line": 12,
                 "category": "bug", "severity": "high",
                 "suggestion_code": "x.checked_add(1)", "existing_code": "x + 1", "thinking": "..."},
                {"path": "src/b.rs", "content": "命名不清", "start_line": 3, "end_line": 3,
                 "category": "style", "severity": "low"}
            ],
            "summary": {"files_reviewed": 5}
        }"#;
        let out = parse_ocr_result_with_network(text, "zh", &GitNetwork::default()).unwrap();
        assert_eq!(out.status, "complete");
        assert_eq!(out.files_reviewed, 5);
        assert_eq!(out.comments.len(), 2);
        // 原样保留 schema
        assert_eq!(out.comments[0]["path"].as_str(), Some("src/a.rs"));
        assert_eq!(out.comments[0]["start_line"].as_i64(), Some(10));
        assert_eq!(
            out.comments[0]["suggestion_code"].as_str(),
            Some("x.checked_add(1)")
        );
        assert_eq!(out.comments[1]["severity"].as_str(), Some("low"));
    }

    #[test]
    fn parse_result_partial_and_success_ok() {
        let out = parse_ocr_result_with_network(
            r#"{"status":"partial","comments":[],"summary":{"files_reviewed":2}}"#,
            "zh",
            &GitNetwork::default(),
        )
        .unwrap();
        assert_eq!(out.status, "partial");
        assert_eq!(out.files_reviewed, 2);
        assert!(out.comments.is_empty());

        let out = parse_ocr_result_with_network(
            r#"{"status":"success","comments":[]}"#,
            "zh",
            &GitNetwork::default(),
        )
        .unwrap();
        assert_eq!(out.status, "success");
        assert_eq!(out.files_reviewed, 0); // summary 缺失 → 0
    }

    #[test]
    fn parse_result_failed_errors() {
        let e = parse_ocr_result_with_network(
            r#"{"status":"failed","error":"LLM 连接失败","comments":[]}"#,
            "zh",
            &GitNetwork::default(),
        )
        .unwrap_err();
        assert!(e.to_string().contains("failed"));
        assert!(e.to_string().contains("LLM 连接失败"));
    }

    #[test]
    fn parse_result_bad_json_errors() {
        assert!(parse_ocr_result_with_network("", "zh", &GitNetwork::default()).is_err());
        assert!(parse_ocr_result_with_network("not json", "zh", &GitNetwork::default()).is_err());
        assert!(parse_ocr_result_with_network("[1,2]", "zh", &GitNetwork::default()).is_err()); // 非对象
    }

    /// 造一组临时目录：exe_dir、cwd、以及可选的 bin/ocr 候选文件。
    struct ResolveFixture {
        root: PathBuf,
        exe_dir: PathBuf,
        cwd: PathBuf,
    }

    impl ResolveFixture {
        fn new(tag: &str) -> Self {
            let root = std::env::temp_dir()
                .join(format!("prdesk-ocr-resolve-{tag}-{}", std::process::id()));
            let exe_dir = root.join("exe");
            let cwd = root.join("cwd");
            std::fs::create_dir_all(&exe_dir).unwrap();
            std::fs::create_dir_all(&cwd).unwrap();
            Self { root, exe_dir, cwd }
        }

        fn touch(&self, base: &Path, name: &str) -> PathBuf {
            let p = base.join("bin").join(name);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(&p, b"bin").unwrap();
            p
        }
    }

    impl Drop for ResolveFixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    #[test]
    fn resolve_explicit_config_wins() {
        let fx = ResolveFixture::new("explicit");
        // 显式配置存在 → 优先，即使 sidecar 也在
        let custom = fx.root.join("custom-ocr.exe");
        std::fs::write(&custom, b"bin").unwrap();
        fx.touch(&fx.exe_dir, "ocr.exe");
        assert_eq!(
            resolve_ocr_path_in(custom.to_str().unwrap(), Some(&fx.exe_dir), &fx.cwd),
            custom
        );
        // 显式配置不存在 → 落回 sidecar
        let missing = fx.root.join("nope.exe");
        assert_eq!(
            resolve_ocr_path_in(missing.to_str().unwrap(), Some(&fx.exe_dir), &fx.cwd),
            fx.exe_dir.join("bin").join("ocr.exe")
        );
    }

    #[test]
    fn resolve_sidecar_before_cwd_and_path() {
        let fx = ResolveFixture::new("sidecar");
        // exe 旁 bin/ 优先于 cwd bin/
        let sidecar = fx.touch(&fx.exe_dir, "ocr.exe");
        fx.touch(&fx.cwd, "ocr.exe");
        assert_eq!(
            resolve_ocr_path_in("ocr", Some(&fx.exe_dir), &fx.cwd),
            sidecar
        );
        // 只有 cwd 布局 → 用 cwd 下的
        std::fs::remove_file(&sidecar).unwrap();
        assert_eq!(
            resolve_ocr_path_in("ocr", Some(&fx.exe_dir), &fx.cwd),
            fx.cwd.join("bin").join("ocr.exe")
        );
        // 裸名 ocr（非 Windows）也能命中
        std::fs::remove_file(fx.cwd.join("bin").join("ocr.exe")).unwrap();
        let bare = fx.touch(&fx.cwd, "ocr");
        assert_eq!(resolve_ocr_path_in("ocr", Some(&fx.exe_dir), &fx.cwd), bare);
    }

    #[test]
    fn resolve_fallback_to_path() {
        let fx = ResolveFixture::new("fallback");
        // 无任何候选文件 → 原样返回（默认 "ocr" 走 PATH）
        assert_eq!(
            resolve_ocr_path_in("ocr", Some(&fx.exe_dir), &fx.cwd),
            PathBuf::from("ocr")
        );
        assert_eq!(
            resolve_ocr_path_in("ocr", None, &fx.cwd),
            PathBuf::from("ocr")
        );
    }

    #[test]
    fn explicit_relative_ocr_path_is_absolute_before_child_cwd_changes() {
        let fx = ResolveFixture::new("relative-explicit");
        let expected = fx.touch(&fx.cwd, "ocr.exe");
        let resolved = resolve_ocr_path_in("bin/ocr.exe", None, &fx.cwd);
        assert!(resolved.is_absolute());
        assert_eq!(resolved, expected);
    }

    #[test]
    fn default_kimi_cli_uses_path_then_official_user_install() {
        let fx = ResolveFixture::new("kimi-path");
        let path_dir = fx.root.join("path");
        std::fs::create_dir_all(&path_dir).unwrap();
        let path_cli = path_dir.join("kimi.exe");
        std::fs::write(&path_cli, b"bin").unwrap();
        let home = fx.root.join("home");
        let home_cli = fx.touch(&home.join(".kimi-code"), "kimi.exe");
        let path_env = std::env::join_paths([&path_dir]).unwrap();
        assert_eq!(
            resolve_kimi_cli_path_in(
                "kimi",
                Some(&fx.exe_dir),
                &fx.cwd,
                Some(&home),
                Some(path_env.as_os_str()),
            ),
            path_cli
        );
        assert_eq!(
            resolve_kimi_cli_path_in(
                "kimi",
                Some(&fx.exe_dir),
                &fx.cwd,
                Some(&home),
                Some(std::ffi::OsStr::new("")),
            ),
            home_cli
        );
        assert_eq!(
            resolve_kimi_cli_path_in(
                "",
                Some(&fx.exe_dir),
                &fx.cwd,
                None,
                Some(std::ffi::OsStr::new("")),
            ),
            PathBuf::from("kimi")
        );
    }

    #[test]
    fn default_kimi_cli_prefers_sidecar_and_preserves_explicit_paths() {
        let fx = ResolveFixture::new("kimi-sidecar");
        let sidecar = fx.touch(&fx.exe_dir, "kimi.exe");
        assert_eq!(
            resolve_kimi_cli_path_in("kimi", Some(&fx.exe_dir), &fx.cwd, None, None),
            sidecar
        );
        let explicit =
            resolve_kimi_cli_path_in("tools/kimi.exe", Some(&fx.exe_dir), &fx.cwd, None, None);
        assert!(explicit.is_absolute());
        assert_eq!(
            explicit,
            std::path::absolute(fx.cwd.join("tools/kimi.exe")).unwrap()
        );
    }

    #[test]
    fn git_network_uses_environment_without_url_or_log_secrets() {
        let token = "test-github-token";
        let llm_token = "test-llm-token";
        let proxy = "http://proxy-user:proxy-password@127.0.0.1:7890";
        let network = GitNetwork {
            token: Some(token.into()),
            llm_token: Some(llm_token.into()),
            proxy: proxy.into(),
        };
        let mirror = git_mirror(Path::new("root"), "owner/repo");
        assert!(!mirror.url.contains(token));
        assert!(!mirror.url.contains(proxy));

        let mut cmd = Command::new("git");
        network.apply(&mut cmd);
        let env = cmd
            .as_std()
            .get_envs()
            .map(|(key, value)| (key.to_owned(), value.map(|value| value.to_owned())))
            .collect::<HashMap<_, _>>();
        let header = env
            .get(std::ffi::OsStr::new("GIT_CONFIG_VALUE_2"))
            .and_then(|value| value.as_deref())
            .unwrap()
            .to_string_lossy();
        let credentials = github_basic_credentials(token);
        assert_eq!(credentials, "eC1hY2Nlc3MtdG9rZW46dGVzdC1naXRodWItdG9rZW4=");
        assert_eq!(header, format!("Authorization: Basic {credentials}"));
        assert!(!header.contains(token));
        assert_eq!(
            env.get(std::ffi::OsStr::new("GIT_CONFIG_KEY_2"))
                .and_then(|value| value.as_deref()),
            Some(std::ffi::OsStr::new("http.https://github.com/.extraHeader"))
        );
        assert_eq!(env.get(std::ffi::OsStr::new("HTTP_PROXY")), Some(&None));
        for output in [
            network.redact(&format!("{token} {llm_token} {proxy} {credentials}")),
            network.redact("proxy-user proxy-password"),
        ] {
            for secret in [
                token,
                llm_token,
                proxy,
                "proxy-user",
                "proxy-password",
                credentials.as_str(),
            ] {
                assert!(!output.contains(secret), "{output}");
            }
        }
    }

    #[test]
    fn ocr_result_error_redacts_all_configured_secrets() {
        let network = GitNetwork {
            token: Some("github-result-token".into()),
            llm_token: Some("llm-result-token".into()),
            proxy: "http://result-user:result-password@127.0.0.1:7890".into(),
        };
        let result = serde_json::json!({
            "status": "failed",
            "error": "github-result-token llm-result-token http://result-user:result-password@127.0.0.1:7890",
        })
        .to_string();
        let error = parse_ocr_result_with_network(&result, "zh", &network).unwrap_err();
        let error = error.to_string();
        for secret in [
            "github-result-token",
            "llm-result-token",
            "result-user",
            "result-password",
        ] {
            assert!(!error.contains(secret), "{error}");
        }
        assert!(error.contains("[redacted]"));
    }

    #[test]
    fn ocr_proxy_environment_is_explicit_and_empty_clears_inheritance() {
        let proxy = "http://proxy-user:proxy-password@127.0.0.1:7890";
        let mut cmd = Command::new("ocr");
        for name in PROXY_ENV_NAMES {
            cmd.env(name, "inherited-proxy");
        }
        apply_ocr_proxy_environment(&mut cmd, proxy);
        let env = cmd
            .as_std()
            .get_envs()
            .map(|(key, value)| {
                (
                    key.to_string_lossy().to_ascii_uppercase(),
                    value.map(|value| value.to_owned()),
                )
            })
            .collect::<HashMap<_, _>>();
        for name in PROXY_VALUE_ENV_NAMES {
            assert_eq!(
                env.get(&name.to_ascii_uppercase())
                    .and_then(|value| value.as_deref()),
                Some(std::ffi::OsStr::new(proxy))
            );
        }
        for name in ["NO_PROXY", "no_proxy"] {
            assert_eq!(env.get(&name.to_ascii_uppercase()), Some(&None));
        }

        let mut cmd = Command::new("ocr");
        for name in PROXY_ENV_NAMES {
            cmd.env(name, "inherited-proxy");
        }
        apply_ocr_proxy_environment(&mut cmd, "  ");
        for (name, value) in cmd.as_std().get_envs() {
            assert!(value.is_none(), "{} 应清除继承代理", name.to_string_lossy());
        }
    }

    #[test]
    fn progress_text_trims_and_bounds_lines() {
        assert_eq!(
            ocr_progress_text("  file-a.rs  \r"),
            Some("file-a.rs".into())
        );
        assert_eq!(ocr_progress_text(" \r\n"), None);
        assert_eq!(
            ocr_progress_text(&"x".repeat(300)).unwrap().chars().count(),
            240
        );
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn streaming_process_forwards_stderr_lines() {
        let mut cmd = Command::new("cmd");
        cmd.args(["/C", "echo first-line 1>&2& echo second-line 1>&2"])
            .stdout(Stdio::null())
            .stderr(Stdio::piped());
        let mut seen = Vec::new();
        let mut progress = |text: String| seen.push(text);
        run_streaming_process(&mut cmd, "zh", &mut progress, None, &GitNetwork::default())
            .await
            .unwrap();
        assert!(seen.iter().any(|line| line.contains("first-line")));
        assert!(seen.iter().any(|line| line.contains("second-line")));
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn streaming_stderr_and_exit_error_redact_secrets() {
        let network = GitNetwork {
            token: Some("stderr-github-token".into()),
            llm_token: Some("stderr-llm-token".into()),
            proxy: "http://stderr-user:stderr-password@127.0.0.1:7890".into(),
        };
        let mut cmd = Command::new("cmd");
        cmd.args([
            "/C",
            "echo stderr-github-token stderr-llm-token http://stderr-user:stderr-password@127.0.0.1:7890 1>&2& exit 7",
        ])
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
        let mut seen = Vec::new();
        let mut progress = |text: String| seen.push(text);
        let error = run_streaming_process(&mut cmd, "zh", &mut progress, None, &network)
            .await
            .unwrap_err()
            .to_string();
        for output in seen.into_iter().chain([error]) {
            for secret in [
                "stderr-github-token",
                "stderr-llm-token",
                "stderr-user",
                "stderr-password",
            ] {
                assert!(!output.contains(secret), "{output}");
            }
            assert!(output.contains("[redacted]"), "{output}");
        }
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn streaming_process_cancel_kills_child_promptly() {
        let cancel = Arc::new(AtomicBool::new(false));
        let mut cmd = Command::new("powershell");
        cmd.args(["-NoProfile", "-Command", "Start-Sleep -Seconds 30"])
            .stdout(Stdio::null())
            .stderr(Stdio::piped());
        let flag = cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(200)).await;
            flag.store(true, Ordering::Relaxed);
        });
        let started = std::time::Instant::now();
        let mut progress = |_| {};
        let err = run_streaming_process(
            &mut cmd,
            "zh",
            &mut progress,
            Some(cancel),
            &GitNetwork::default(),
        )
        .await
        .unwrap_err();
        assert!(started.elapsed() < Duration::from_secs(5));
        assert!(err.to_string().contains("取消"));
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn git_process_cancel_kills_child_promptly() {
        let cancel = Arc::new(AtomicBool::new(false));
        let mut cmd = Command::new("powershell");
        cmd.args(["-NoProfile", "-Command", "Start-Sleep -Seconds 30"]);
        let flag = cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(200)).await;
            flag.store(true, Ordering::Relaxed);
        });
        let started = std::time::Instant::now();
        let error = run_git_process(&mut cmd, Some(&cancel), "zh")
            .await
            .unwrap_err();
        assert!(started.elapsed() < Duration::from_secs(5));
        assert!(error.to_string().contains("取消"));
    }

    fn set_test_mtime(path: &Path, modified: SystemTime) {
        std::fs::File::options()
            .write(true)
            .open(path)
            .unwrap()
            .set_modified(modified)
            .unwrap();
    }

    fn test_git(cwd: &Path, args: &[&str]) -> String {
        let output = std::process::Command::new("git")
            .args(args)
            .current_dir(cwd)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "git {:?}: {}",
            args,
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout).trim().to_string()
    }

    fn test_file_url(path: &Path) -> String {
        let raw = path.canonicalize().unwrap();
        let raw = raw.to_string_lossy();
        let raw = raw.strip_prefix(r"\\?\").unwrap_or(&raw);
        let path = raw.replace('\\', "/");
        if cfg!(windows) {
            format!("file:///{path}")
        } else {
            format!("file://{path}")
        }
    }

    fn assert_bare_context(snapshot: &OcrGitSnapshot, root: &Path, base_url: &str) {
        let mirror = git_mirror(root, base_url);
        assert!(snapshot.path().join(".git").is_file());
        assert_eq!(
            std::fs::read_to_string(snapshot.path().join(".git")).unwrap(),
            format!("gitdir: {}\n", git_path(&mirror.path))
        );
        assert!(snapshot.context_root().join("context.json").is_file());
        assert!(!snapshot.context_root().join("worktree").exists());
        assert!(!snapshot.path().join("src").exists());
        assert!(!snapshot.path().join("objects").exists());
        assert!(!snapshot.path().join("objects/info/alternates").exists());
        assert!(!snapshot.path().join("objects/pack").exists());
        assert_eq!(
            test_git(snapshot.path(), &["rev-parse", "--is-shallow-repository"]),
            "false"
        );
    }

    #[tokio::test]
    async fn snapshot_is_a_lightweight_bare_context() {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root =
            std::env::temp_dir().join(format!("pr-desk-git-test-{}-{unique}", std::process::id()));
        let seed = root.join("seed");
        std::fs::create_dir_all(&seed).unwrap();
        test_git(&seed, &["init", "--quiet"]);
        std::fs::create_dir_all(seed.join("src")).unwrap();
        std::fs::write(seed.join("src/lib.rs"), "fn changed() { 1 }\n").unwrap();
        std::fs::write(seed.join("src/unchanged.rs"), "fn untouched() { 42 }\n").unwrap();
        test_git(&seed, &["add", "."]);
        test_git(
            &seed,
            &[
                "-c",
                "user.email=test@local",
                "-c",
                "user.name=test",
                "commit",
                "--quiet",
                "-m",
                "base",
            ],
        );
        let base_sha = test_git(&seed, &["rev-parse", "HEAD"]);
        let mut stream = String::new();
        for index in 0..321 {
            let mark = index + 1;
            let message = format!("history {index}\n");
            stream.push_str(&format!(
                "commit refs/heads/main\nmark :{mark}\ncommitter test <test@local> 1700000000 +0000\ndata {}\n{message}",
                message.len()
            ));
            if index == 0 {
                stream.push_str(&format!("from {base_sha}\n"));
            } else {
                stream.push_str(&format!("from :{index}\n"));
            }
            stream.push('\n');
        }
        let mut fast_import = std::process::Command::new("git")
            .args(["fast-import", "--quiet"])
            .current_dir(&seed)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut stdin = fast_import.stdin.take().unwrap();
        stdin.write_all(stream.as_bytes()).unwrap();
        drop(stdin);
        let output = fast_import.wait_with_output().unwrap();
        assert!(
            output.status.success(),
            "git fast-import: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        test_git(&seed, &["checkout", "--quiet", "main"]);
        std::fs::write(seed.join("src/lib.rs"), "fn changed() { 2 }\n").unwrap();
        test_git(&seed, &["add", "."]);
        test_git(
            &seed,
            &[
                "-c",
                "user.email=test@local",
                "-c",
                "user.name=test",
                "commit",
                "--quiet",
                "-m",
                "head",
            ],
        );
        let head_sha = test_git(&seed, &["rev-parse", "HEAD"]);
        assert_eq!(
            test_git(
                &seed,
                &["rev-list", "--count", &format!("{base_sha}..{head_sha}")]
            ),
            "322"
        );

        test_git(&root, &["init", "--quiet", "--bare", "base.git"]);
        test_git(&root, &["init", "--quiet", "--bare", "fork.git"]);
        let base_url = test_file_url(&root.join("base.git"));
        let head_url = test_file_url(&root.join("fork.git"));
        test_git(&seed, &["remote", "add", "base", &base_url]);
        test_git(&seed, &["remote", "add", "head", &head_url]);
        test_git(&seed, &["push", "--quiet", "base", "main:main"]);
        test_git(&seed, &["push", "--quiet", "head", "main:main"]);

        let meta = serde_json::json!({
            "number": 7,
            "title": "test",
            "body": "body",
            "base": {"sha": base_sha, "repo": {"full_name": base_url}},
            "head": {"sha": head_sha, "repo": {"full_name": head_url}},
        });
        let workspace_root = root.join("workspaces");
        let cfg = Config::default();
        let diff = "diff --git a/src/lib.rs b/src/lib.rs\n@@ -1 +1 @@\n-old\n+new";
        let snapshot = build_ocr_git_snapshot(
            &cfg,
            "owner/repo",
            &meta,
            diff,
            &workspace_root,
            &mut |_| {},
            "zh",
            None,
        )
        .await
        .unwrap();
        assert_bare_context(&snapshot, &workspace_root, &base_url);
        assert_eq!(snapshot.repo(), "owner/repo");
        assert_eq!(snapshot.number(), 7);
        assert_eq!(snapshot.base_repo(), base_url);
        assert_eq!(
            test_git(
                snapshot.path(),
                &["show", &format!("{head_sha}:src/unchanged.rs")]
            ),
            "fn untouched() { 42 }"
        );
        assert_eq!(
            test_git(
                snapshot.path(),
                &["show", &format!("{head_sha}:src/lib.rs")]
            ),
            "fn changed() { 2 }"
        );
        assert_eq!(
            test_git(
                snapshot.path(),
                &["diff", "--name-only", &base_sha, &head_sha]
            ),
            "src/lib.rs"
        );
        assert!(
            test_git(
                snapshot.path(),
                &["grep", "untouched", &head_sha, "--", "src/unchanged.rs"]
            )
            .contains("fn untouched() { 42 }")
        );
        assert_eq!(
            test_git(snapshot.path(), &["merge-base", &base_sha, &head_sha]),
            base_sha
        );
        assert_eq!(
            test_git(snapshot.path(), &["remote", "get-url", "origin"]),
            base_url
        );
        assert_eq!(
            test_git(snapshot.path(), &["config", "remote.pr-desk-pr-7.fetch"]),
            "+refs/pull/7/head:refs/remotes/pr-desk-pr-7/head"
        );
        let mirror = git_mirror(&workspace_root, &base_url);
        for sha in [&base_sha, &head_sha] {
            let reference = format!("refs/pr-desk/{sha}");
            assert_eq!(test_git(&mirror.path, &["rev-parse", &reference]), *sha);
        }
        assert!(!git_mirror(&workspace_root, &head_url).path.exists());
        for reference in ["refs/heads/base", "refs/heads/head"] {
            assert!(
                git_output(
                    &mirror.path,
                    &["rev-parse", reference],
                    None,
                    "zh",
                    &GitNetwork::default(),
                )
                .await
                .is_err()
            );
        }
        let snapshot_path = snapshot.path().to_path_buf();
        drop(snapshot);

        let legacy_worktree = snapshot_path.parent().unwrap().join("worktree");
        std::fs::create_dir_all(&legacy_worktree).unwrap();
        std::fs::write(legacy_worktree.join("uncommitted.txt"), "keep me\n").unwrap();
        std::fs::remove_file(snapshot_path.parent().unwrap().join("context.json")).unwrap();
        let persistent = build_ocr_git_snapshot(
            &cfg,
            "owner/repo",
            &meta,
            diff,
            &workspace_root,
            &mut |_| {},
            "zh",
            None,
        )
        .await
        .unwrap();
        assert_eq!(persistent.path(), snapshot_path);
        assert_eq!(
            std::fs::read_to_string(legacy_worktree.join("uncommitted.txt")).unwrap(),
            "keep me\n"
        );
        drop(persistent);

        let same_repo_root = root.join("same-repo-workspaces");
        let mut same_repo_meta = meta.clone();
        same_repo_meta["head"]["repo"]["full_name"] = serde_json::Value::String(base_url.clone());
        let same_repo_snapshot = build_ocr_git_snapshot(
            &cfg,
            "owner/repo",
            &same_repo_meta,
            diff,
            &same_repo_root,
            &mut |_| {},
            "zh",
            None,
        )
        .await
        .unwrap();
        assert_bare_context(&same_repo_snapshot, &same_repo_root, &base_url);
        assert_eq!(
            test_git(
                same_repo_snapshot.path(),
                &["show", &format!("{head_sha}:src/lib.rs")]
            ),
            "fn changed() { 2 }"
        );
        assert_eq!(
            test_git(
                same_repo_snapshot.path(),
                &["merge-base", &base_sha, &head_sha]
            ),
            base_sha
        );
        drop(same_repo_snapshot);

        let concurrent_root = root.join("concurrent-workspaces");
        let mut first_meta = meta.clone();
        first_meta["number"] = serde_json::json!(9);
        let mut second_meta = meta.clone();
        second_meta["number"] = serde_json::json!(10);
        let mut first_progress = |_| {};
        let mut second_progress = |_| {};
        let (first, second) = tokio::join!(
            build_ocr_git_snapshot(
                &cfg,
                "owner/repo",
                &first_meta,
                diff,
                &concurrent_root,
                &mut first_progress,
                "zh",
                None,
            ),
            build_ocr_git_snapshot(
                &cfg,
                "owner/repo",
                &second_meta,
                diff,
                &concurrent_root,
                &mut second_progress,
                "zh",
                None,
            )
        );
        let first = first.unwrap();
        let second = second.unwrap();
        assert_ne!(first.path(), second.path());
        assert_ne!(first.context_root(), second.context_root());
        assert_bare_context(&first, &concurrent_root, &base_url);
        assert_bare_context(&second, &concurrent_root, &base_url);
        std::fs::write(first.path().join("pr-body.md"), "first").unwrap();
        std::fs::write(second.path().join("pr-body.md"), "second").unwrap();
        assert_eq!(
            std::fs::read_to_string(first.path().join("pr-body.md")).unwrap(),
            "first"
        );
        assert_eq!(
            std::fs::read_to_string(second.path().join("pr-body.md")).unwrap(),
            "second"
        );
        let shared_mirror = git_mirror(&concurrent_root, &base_url);
        assert_eq!(
            test_git(
                &shared_mirror.path,
                &["config", "remote.pr-desk-pr-9.fetch"]
            ),
            "+refs/pull/9/head:refs/remotes/pr-desk-pr-9/head"
        );
        assert_eq!(
            test_git(
                &shared_mirror.path,
                &["config", "remote.pr-desk-pr-10.fetch"]
            ),
            "+refs/pull/10/head:refs/remotes/pr-desk-pr-10/head"
        );
        drop(first);
        drop(second);

        let same_context_root = root.join("same-context-workspaces");
        let mut same_first_progress = |_| {};
        let mut same_second_progress = |_| {};
        let (same_first, same_second) = tokio::join!(
            build_ocr_git_snapshot(
                &cfg,
                "owner/repo",
                &meta,
                diff,
                &same_context_root,
                &mut same_first_progress,
                "zh",
                None,
            ),
            build_ocr_git_snapshot(
                &cfg,
                "owner/repo",
                &meta,
                diff,
                &same_context_root,
                &mut same_second_progress,
                "zh",
                None,
            )
        );
        let same_first = same_first.unwrap();
        let same_second = same_second.unwrap();
        assert_eq!(same_first.path(), same_second.path());
        assert_bare_context(&same_first, &same_context_root, &base_url);
        assert!(same_first.context_root().join("context.json").is_file());
        for entry in std::fs::read_dir(same_first.context_root()).unwrap() {
            let name = entry.unwrap().file_name().to_string_lossy().into_owned();
            assert!(!name.contains(".part-"), "残留原子写临时文件：{name}");
        }
        drop(same_first);
        drop(same_second);

        std::fs::remove_dir_all(root.join("base.git")).unwrap();
        std::fs::remove_dir_all(root.join("fork.git")).unwrap();
        let mut offline_meta = meta.clone();
        offline_meta["number"] = serde_json::json!(11);
        let offline = build_ocr_git_snapshot(
            &cfg,
            "owner/repo",
            &offline_meta,
            diff,
            &workspace_root,
            &mut |_| {},
            "zh",
            None,
        )
        .await
        .unwrap();
        assert_ne!(offline.path(), snapshot_path);
        assert_eq!(
            test_git(
                offline.path(),
                &["show", &format!("{head_sha}:src/unchanged.rs")]
            ),
            "fn untouched() { 42 }"
        );
        assert_eq!(
            test_git(offline.path(), &["merge-base", &base_sha, &head_sha]),
            base_sha
        );
        assert!(!offline.context_root().join("worktree").exists());
        drop(offline);

        let invalid_root = root.join("invalid");
        let invalid_path = context_dir_for("owner/repo", 7, &base_sha, &head_sha, &invalid_root);
        std::fs::create_dir_all(&invalid_root).unwrap();
        std::fs::write(&invalid_path, b"not a directory").unwrap();
        let error = build_ocr_git_snapshot(
            &cfg,
            "owner/repo",
            &meta,
            diff,
            &invalid_root,
            &mut |_| {},
            "zh",
            None,
        )
        .await
        .unwrap_err();
        assert!(!error.to_string().is_empty());
        let backups = std::fs::read_dir(&invalid_root)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| {
                path.file_name()
                    .is_some_and(|name| name.to_string_lossy().contains("incomplete-"))
            })
            .collect::<Vec<_>>();
        assert_eq!(backups.len(), 1);
        assert!(backups[0].is_file());
        assert!(!invalid_path.exists());
        let _ = std::fs::remove_dir_all(root);
    }

    #[tokio::test]
    async fn review_worktree_supports_relative_roots_and_cleans_up_on_success_and_failure() {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = PathBuf::from(format!(
            "target/pr-desk-review-worktree-test-{}-{unique}",
            std::process::id()
        ));
        let seed = root.join("seed");
        std::fs::create_dir_all(&seed).unwrap();
        test_git(&seed, &["init", "--quiet"]);
        std::fs::write(seed.join("file.txt"), "review me\n").unwrap();
        test_git(&seed, &["add", "."]);
        test_git(
            &seed,
            &[
                "-c",
                "user.email=test@local",
                "-c",
                "user.name=test",
                "commit",
                "--quiet",
                "-m",
                "head",
            ],
        );
        let head_sha = test_git(&seed, &["rev-parse", "HEAD"]);
        let mirror = git_mirror(&root, &test_file_url(&seed));
        let mirror_parent = mirror.path.parent().unwrap();
        std::fs::create_dir_all(mirror_parent).unwrap();
        test_git(
            mirror_parent,
            &["init", "--quiet", "--bare", &git_path(&mirror.path)],
        );
        test_git(
            &mirror.path,
            &["fetch", "--quiet", &git_path(&seed), &head_sha],
        );
        let repository = root.join("context/repository");
        write_repository_gitdir(&repository, &mirror.path).unwrap();
        let snapshot = OcrGitSnapshot {
            path: repository,
            mirror_path: mirror.path.clone(),
            repo: "owner/repo".into(),
            number: 1,
            base_repo: test_file_url(&seed),
            base_sha: head_sha.clone(),
            head_sha: head_sha.clone(),
        };
        assert!(!snapshot.path().is_absolute());
        assert!(!snapshot.context_root().is_absolute());
        let (temporary_path, first_result_path) = {
            let review = ReviewWorktree::create(&snapshot, None, "zh").await.unwrap();
            assert!(review.path().is_absolute());
            assert!(review.index_path.is_absolute());
            assert!(review.result_path().is_absolute());
            assert_eq!(
                std::fs::read_to_string(review.path().join("file.txt"))
                    .unwrap()
                    .replace("\r\n", "\n"),
                "review me\n"
            );
            assert!(review.path().join(".git").is_file());
            assert_eq!(review.result_path(), review.path().join("result.json"));
            (
                review.path().to_path_buf(),
                review.result_path().to_path_buf(),
            )
        };
        assert!(!temporary_path.exists());
        assert!(snapshot.path().is_dir());
        assert!(!snapshot.path().join("file.txt").exists());

        let shared_stale_result = snapshot.context_root().join("result.json");
        std::fs::write(
            &shared_stale_result,
            r#"{"status":"complete","comments":[]}"#,
        )
        .unwrap();
        let second_review = ReviewWorktree::create(&snapshot, None, "zh").await.unwrap();
        assert_ne!(second_review.result_path(), first_result_path);
        assert_ne!(second_review.result_path(), shared_stale_result);
        std::fs::write(second_review.result_path(), "current run").unwrap();
        assert_eq!(
            std::fs::read_to_string(second_review.result_path()).unwrap(),
            "current run"
        );
        let second_path = second_review.path().to_path_buf();
        drop(second_review);
        assert!(!second_path.exists());

        let agent_path = create_agent_worktree(&snapshot, None, "zh").await.unwrap();
        assert!(agent_path.join("file.txt").is_file());
        assert!(agent_path.join(".git").is_file());
        assert!(agent_path.exists());
        std::fs::remove_dir_all(&agent_path).unwrap();

        let invalid_snapshot = OcrGitSnapshot {
            path: snapshot.path.clone(),
            mirror_path: snapshot.mirror_path.clone(),
            repo: snapshot.repo.clone(),
            number: snapshot.number,
            base_repo: snapshot.base_repo.clone(),
            base_sha: head_sha,
            head_sha: "0000000000000000000000000000000000000000".into(),
        };
        assert!(
            ReviewWorktree::create(&invalid_snapshot, None, "zh")
                .await
                .is_err()
        );
        let temporary_directories = std::fs::read_dir(snapshot.context_root())
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| {
                path.file_name()
                    .is_some_and(|name| name.to_string_lossy().starts_with("review-worktree-"))
            })
            .collect::<Vec<_>>();
        assert!(temporary_directories.is_empty());
        assert!(snapshot.path().is_dir());
        let _ = std::fs::remove_dir_all(root);
    }
}
