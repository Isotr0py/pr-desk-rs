//! 后台 worker：tokio runtime + 命令循环。从旧 Slint 版 main.rs 逐语义移植——
//! 注释里标明的竞态守卫（档案切换串库防护、节流标记乐观记账、在飞去重、
//! 身份守卫）都是踩坑换来的，不得简化。

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};

use serde_json::Value;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};

use pr_desk_rs::config::Config;
use pr_desk_rs::db::{self, Db};
use pr_desk_rs::diffview;
use pr_desk_rs::i18n::{tr, trf};
use pr_desk_rs::reviewer::LlmSettings;
use pr_desk_rs::{github, ocr, reviewer, sync};

use crate::avatars;
use crate::state::*;

#[derive(Clone)]
struct MessageTarget {
    id: u64,
    tx: mpsc::Sender<Msg>,
    ctx: Option<egui::Context>,
}

static MSG_TARGET: std::sync::RwLock<Option<MessageTarget>> = std::sync::RwLock::new(None);
static NEXT_MESSAGE_TARGET: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

pub(crate) fn register_message_target(tx: mpsc::Sender<Msg>, ctx: Option<egui::Context>) -> u64 {
    let id = NEXT_MESSAGE_TARGET.fetch_add(1, Ordering::Relaxed);
    register_message_target_with_id(tx, ctx, id);
    id
}

pub(crate) fn register_message_target_with_id(
    tx: mpsc::Sender<Msg>,
    ctx: Option<egui::Context>,
    id: u64,
) {
    *MSG_TARGET.write().unwrap_or_else(|e| e.into_inner()) = Some(MessageTarget { id, tx, ctx });
}

pub(crate) fn clear_message_target(id: u64) {
    let mut target = MSG_TARGET.write().unwrap_or_else(|e| e.into_inner());
    if target.as_ref().is_some_and(|target| target.id == id) {
        *target = None;
    }
}

fn message_target() -> Option<MessageTarget> {
    MSG_TARGET.read().unwrap_or_else(|e| e.into_inner()).clone()
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct WorkScope {
    profile: String,
    generation: u64,
    endpoint: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct TaskIdentity {
    scope: WorkScope,
    repo: String,
    number: i64,
}

const SYNC_GENERATION: i64 = 0;

fn endpoint_of(cfg: &Config) -> String {
    cfg.active_sync()
        .map(|profile| profile.server_url.trim_end_matches('/').to_string())
        .unwrap_or_default()
}

fn endpoint_for_profile(cfg: &Config, name: &str) -> String {
    if name == cfg.active_profile {
        return endpoint_of(cfg);
    }
    if name == "default" {
        return cfg.server_url.trim_end_matches('/').to_string();
    }
    cfg.profiles
        .iter()
        .find(|profile| profile.name == name)
        .map(|profile| profile.server_url.trim_end_matches('/').to_string())
        .unwrap_or_default()
}

fn work_scope(a: &App) -> WorkScope {
    WorkScope {
        profile: a.cfg.active_profile.clone(),
        generation: a.profile_generation,
        endpoint: endpoint_of(&a.cfg),
    }
}

// 响应提交与代际切换的线性化点；获取顺序固定为 App -> 此锁。
// 批量 SQL 在锁外事务中执行，COMMIT 只持读锁，不持 App 锁。
static SYNC_RESPONSE_COMMIT: std::sync::RwLock<()> = std::sync::RwLock::new(());

fn bump_generation(a: &mut App) {
    let _commit = SYNC_RESPONSE_COMMIT
        .write()
        .unwrap_or_else(|e| e.into_inner());
    a.profile_generation = a.profile_generation.wrapping_add(1).max(1);
    a.generation_profile = a.cfg.active_profile.clone();
    a.generation_endpoint = endpoint_of(&a.cfg);
    a.inbox_epoch = a.inbox_epoch.wrapping_add(1).max(1);
    a.inbox_fetch_id = a.inbox_fetch_id.wrapping_add(1).max(1);
    a.inbox_more_id = a.inbox_more_id.wrapping_add(1).max(1);
    a.inbox_fetching = false;
    a.inbox_fetch_again = false;
    a.inbox_loading_more = false;
    a.gh_refreshing = false;
    a.sync_inflight = false;
    a.assigned_sync_inflight = false;
    for (_, flags) in a.background_cancels.drain() {
        for flag in flags {
            flag.store(true, Ordering::Relaxed);
        }
    }
}

fn refresh_generation(a: &mut App) {
    if a.generation_profile != a.cfg.active_profile || a.generation_endpoint != endpoint_of(&a.cfg)
    {
        bump_generation(a);
    }
}

fn task_identity(app: &Arc<Mutex<App>>, repo: &str, number: i64) -> TaskIdentity {
    let mut a = app.lock_recover();
    refresh_generation(&mut a);
    TaskIdentity {
        scope: work_scope(&a),
        repo: repo.to_string(),
        number,
    }
}

fn scope_matches(a: &App, scope: &WorkScope) -> bool {
    a.cfg.active_profile == scope.profile && a.profile_generation == scope.generation
}

fn live_response_head_matches(
    requested: Option<&str>,
    current: Option<&str>,
    response: &str,
) -> bool {
    if response.is_empty() {
        return false;
    }
    if current.is_none_or(|head| head.is_empty() || head == response) {
        return true;
    }
    current == requested
}

fn lock_for_scope<'a>(
    app: &'a Mutex<App>,
    scope: &WorkScope,
) -> Option<std::sync::MutexGuard<'a, App>> {
    let a = app.lock_recover();
    scope_matches(&a, scope).then_some(a)
}

fn lock_for_task<'a>(
    app: &'a Mutex<App>,
    identity: &TaskIdentity,
) -> Option<std::sync::MutexGuard<'a, App>> {
    lock_for_scope(app, &identity.scope)
}

#[cfg(test)]
static SEND_TEST_HOOK: std::sync::OnceLock<Box<dyn Fn(&WorkScope) + Send + Sync>> =
    std::sync::OnceLock::new();

fn send_scoped(tx: &mpsc::Sender<Msg>, app: &Arc<Mutex<App>>, scope: &WorkScope, msg: Msg) -> bool {
    let Some(_a) = lock_for_scope(app, scope) else {
        return false;
    };
    #[cfg(test)]
    if let Some(hook) = SEND_TEST_HOOK.get() {
        hook(scope);
    }
    send(tx, msg);
    true
}

fn send_task(
    tx: &mpsc::Sender<Msg>,
    app: &Arc<Mutex<App>>,
    identity: &TaskIdentity,
    msg: Msg,
) -> bool {
    let Some(a) = lock_for_task(app, identity) else {
        return false;
    };
    let msg = match msg {
        Msg::ReviewProgress {
            repo,
            number,
            text,
            log: _,
        } => {
            let Some(log) = a.review_slots.lock_recover().append_progress(
                &identity.scope.profile,
                &repo,
                number,
                text.clone(),
            ) else {
                return false;
            };
            Msg::ReviewProgress {
                repo,
                number,
                text,
                log,
            }
        }
        msg => msg,
    };
    #[cfg(test)]
    if let Some(hook) = SEND_TEST_HOOK.get() {
        hook(&identity.scope);
    }
    send(tx, msg);
    true
}

fn register_cancel(app: &Arc<Mutex<App>>, scope: &WorkScope) -> Arc<AtomicBool> {
    let flag = Arc::new(AtomicBool::new(false));
    app.lock_recover()
        .background_cancels
        .entry(scope.generation)
        .or_default()
        .push(flag.clone());
    flag
}

pub fn send_msg(msg: Msg) {
    match message_target() {
        Some(target) => {
            if target.tx.send(msg).is_err() {
                tracing::warn!("消息通道已关闭（事件循环退出中），消息丢失");
                return;
            }
            if let Some(ctx) = target.ctx {
                ctx.request_repaint();
            }
        }
        None => tracing::warn!("消息目标未注册，消息丢失（启动竞态窗口）"),
    }
}

/// worker 内部发信（同 send_msg，但有显式 sender 时用之——测试中不注册全局）。
pub(crate) fn send(tx: &mpsc::Sender<Msg>, msg: Msg) {
    if tx.send(msg).is_err() {
        tracing::warn!("消息通道已关闭，消息丢失");
        return;
    }
    if let Some(ctx) = message_target().and_then(|target| target.ctx) {
        ctx.request_repaint();
    }
}

pub(crate) fn spawn_headless(
    app: Arc<Mutex<App>>,
    msg_tx: mpsc::Sender<Msg>,
    cfg_path: PathBuf,
) -> (UnboundedSender<Cmd>, std::thread::JoinHandle<()>) {
    spawn_inner(app, msg_tx, None, cfg_path)
}

fn spawn_inner(
    app: Arc<Mutex<App>>,
    msg_tx: mpsc::Sender<Msg>,
    ctx: Option<egui::Context>,
    cfg_path: PathBuf,
) -> (UnboundedSender<Cmd>, std::thread::JoinHandle<()>) {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel::<Cmd>();
    let tx2 = cmd_tx.clone();
    let handle = std::thread::spawn(move || {
        let target = register_message_target(msg_tx.clone(), ctx);
        let rt = tokio::runtime::Runtime::new().expect("tokio runtime");
        rt.block_on(worker(app, cmd_rx, msg_tx, tx2, cfg_path));
        clear_message_target(target);
    });
    (cmd_tx, handle)
}

pub(crate) fn spawn_with_target(
    app: Arc<Mutex<App>>,
    msg_tx: mpsc::Sender<Msg>,
    _ctx: egui::Context,
    cfg_path: PathBuf,
    _target_id: u64,
) -> (UnboundedSender<Cmd>, std::thread::JoinHandle<()>) {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel::<Cmd>();
    let tx2 = cmd_tx.clone();
    let handle = std::thread::spawn(move || {
        let rt = tokio::runtime::Runtime::new().expect("tokio runtime");
        rt.block_on(worker(app, cmd_rx, msg_tx, tx2, cfg_path));
    });
    (cmd_tx, handle)
}

fn toggle_of(app: &Arc<Mutex<App>>, repo: &str, number: i64, field: &str) -> i64 {
    let a = app.lock_recover();
    find_row(&a, repo, number)
        .and_then(|idx| a.rows[idx][field].as_i64())
        .map(|v| if v == 0 { 1 } else { 0 })
        .unwrap_or(1)
}

/// 行字段 toggle 的便捷入口（行内按钮 / 面板按钮 / 快捷键 p 共用）。
pub fn toggle_field(app: &Arc<Mutex<App>>, repo: &str, number: i64, field: &str) {
    let v = toggle_of(app, repo, number, field);
    local_update(app, repo, number, field, v);
}

/// 字段更新统一经当前后端执行；本地 worker 保留事务与 outbox，远程走 HTTP。
pub fn local_update<V: Into<Value>>(
    _app: &Arc<Mutex<App>>,
    repo: &str,
    number: i64,
    field: &str,
    value: V,
) {
    crate::backend::send_command(Cmd::UpdatePrs {
        keys: vec![(repo.to_string(), number)],
        fields: vec![(field.to_string(), value.into())],
    });
}

// ── 多选 / 批量操作 ──

pub fn batch_local_update<V: Into<Value> + Clone>(
    _app: &Arc<Mutex<App>>,
    keys: &[(String, i64)],
    field: &str,
    value: V,
) {
    if keys.is_empty() {
        return;
    }
    crate::backend::send_command(Cmd::UpdatePrs {
        keys: keys.to_vec(),
        fields: vec![(field.to_string(), value.into())],
    });
}

/// 批量 toggle（pinned/on_board）：目标值按「是否全部已置位」决定（全 1 → 0，否则 1）。
pub fn batch_toggle(app: &Arc<Mutex<App>>, field: &str) {
    let keys = {
        let a = app.lock_recover();
        effective_targets(&a)
    };
    if keys.is_empty() {
        return;
    }
    let target = {
        let a = app.lock_recover();
        let vals: Vec<i64> = keys
            .iter()
            .map(|(r, n)| {
                find_row(&a, r, *n)
                    .and_then(|i| a.rows[i][field].as_i64())
                    .unwrap_or(0)
            })
            .collect();
        pr_desk_rs::selection::batch_toggle_target(vals.iter())
    };
    batch_local_update(app, &keys, field, target);
}

/// 浏览器打开 PR：优先用行数据里的 url，缺失时按 repo/number 拼 GitHub 链接兜底。
pub fn open_pr_url(app: &Arc<Mutex<App>>, repo: &str, number: &i64) {
    let url = {
        let a = app.lock_recover();
        find_row(&a, repo, *number)
            .and_then(|i| a.rows[i]["url"].as_str().map(|s| s.to_string()))
            .filter(|u| !u.is_empty())
            .unwrap_or_else(|| format!("https://github.com/{repo}/pull/{number}"))
    };
    let lang = lang_of(app);
    std::thread::spawn(move || {
        if let Err(e) = open::that(&url) {
            send_msg(Msg::Status(trf(
                &lang,
                "open_browser_failed",
                &[&e.to_string()],
            )));
        }
    });
}

/// 批量「浏览器打开」：上限 5 个（防快捷键误触一次弹几十个标签页），超出部分状态栏提示。
pub fn batch_open_browser(app: &Arc<Mutex<App>>) {
    const MAX_OPEN: usize = 5;
    let keys = {
        let a = app.lock_recover();
        effective_targets(&a)
    };
    for (repo, number) in keys.iter().take(MAX_OPEN) {
        open_pr_url(app, repo, number);
    }
    if keys.len() > MAX_OPEN {
        let lang = lang_of(app);
        send_msg(Msg::Status(trf(
            &lang,
            "batch_open_capped",
            &[&MAX_OPEN.to_string(), &(keys.len() - MAX_OPEN).to_string()],
        )));
    }
}

/// 批量复制链接的文本拼接（UI 回调拼好，剪贴板写入在 worker 的 Cmd::CopyLinks）。
pub fn copy_links_text(app: &Arc<Mutex<App>>) -> Option<String> {
    let a = app.lock_recover();
    let keys = effective_targets(&a);
    if keys.is_empty() {
        return None;
    }
    let text = keys
        .iter()
        .map(|(repo, number)| {
            find_row(&a, repo, *number)
                .and_then(|i| a.rows[i]["url"].as_str().map(|s| s.to_string()))
                .filter(|u| !u.is_empty())
                .unwrap_or_else(|| format!("https://github.com/{repo}/pull/{number}"))
        })
        .collect::<Vec<_>>()
        .join("\n");
    Some(text)
}

/// 本地后端的列表重载入口（内嵌 Web 等 UI 线程调用；远程后端禁止使用）。
fn reload_rows_global_impl(app: &Arc<Mutex<App>>, emit: impl Fn(Msg)) {
    let (db, cfg, scope) = {
        let mut a = app.lock_recover();
        refresh_generation(&mut a);
        (
            a.db.clone().expect("local backend database"),
            a.cfg.clone(),
            work_scope(&a),
        )
    };
    let rows = match db.list_prs(list_sources(&cfg)) {
        Ok(rows) => rows,
        Err(e) => {
            // 失败时保留旧行并提示——清空成空列表会让用户以为数据全没了
            tracing::warn!("列表加载失败: {e}");
            if lock_for_scope(app, &scope).is_some() {
                emit(Msg::Status(trf(
                    &cfg.language,
                    "list_load_failed",
                    &[&e.to_string()],
                )));
            }
            return;
        }
    };
    let tombstone_count = db.tombstone_count().unwrap_or(0) as usize;
    {
        let Some(mut a) = lock_for_scope(app, &scope) else {
            return;
        };
        a.total = rows.len();
        a.tombstone_count = tombstone_count;
        a.rows = rows.clone();
        recompute_flat(&mut a);
    }
    if lock_for_scope(app, &scope).is_some() {
        emit(Msg::Rows(rows));
    }
}

pub fn reload_rows_global(app: &Arc<Mutex<App>>) {
    reload_rows_global_impl(app, send_msg);
}

/// 重载列表行（worker 侧：DB 读 + App 更新 + 回送 + 头像预取）。
/// 同步函数（DB 操作均为同步），不进入 async。
fn reload_rows(app: &Arc<Mutex<App>>, msg_tx: &mpsc::Sender<Msg>) {
    let scope = {
        let mut a = app.lock_recover();
        refresh_generation(&mut a);
        work_scope(&a)
    };
    reload_rows_scoped(app, msg_tx, &scope);
}

fn reload_rows_scoped(app: &Arc<Mutex<App>>, msg_tx: &mpsc::Sender<Msg>, scope: &WorkScope) {
    let (db, cfg) = {
        let Some(a) = lock_for_scope(app, scope) else {
            return;
        };
        (a.db.clone().expect("local backend database"), a.cfg.clone())
    };
    let rows = match db.list_prs(list_sources(&cfg)) {
        Ok(rows) => rows,
        Err(e) => {
            tracing::warn!("列表加载失败: {e}");
            send_scoped(
                msg_tx,
                app,
                scope,
                Msg::Status(trf(&cfg.language, "list_load_failed", &[&e.to_string()])),
            );
            return;
        }
    };
    let tombstone_count = db.tombstone_count().unwrap_or(0) as usize;
    let mut logins = Vec::new();
    let mut orgs = Vec::new();
    for r in &rows {
        if let Some(author) = r["author"].as_str().filter(|author| !author.is_empty()) {
            logins.push(author.to_string());
        }
        orgs.extend(author_orgs(r));
    }
    {
        let Some(mut a) = lock_for_scope(app, scope) else {
            return;
        };
        a.total = rows.len();
        a.tombstone_count = tombstone_count;
        a.rows = rows.clone();
        recompute_flat(&mut a);
    }
    if !send_scoped(msg_tx, app, scope, Msg::Rows(rows)) {
        return;
    }
    let app2 = app.clone();
    let msg_tx2 = msg_tx.clone();
    let scope2 = scope.clone();
    tokio::spawn(async move {
        let (token, proxy) = {
            let Some(a) = lock_for_scope(&app2, &scope2) else {
                return;
            };
            (a.cfg.token(), a.cfg.proxy.clone())
        };
        let Ok(gh) = github::GitHub::new(token, &proxy) else {
            return;
        };
        let fetched =
            avatars::prefetch(&gh, logins).await + avatars::prefetch_orgs(&gh, orgs).await;
        if fetched > 0 {
            send_scoped(&msg_tx2, &app2, &scope2, Msg::StatusBarRefresh);
        }
    });
}

fn update_prs(
    app: &Arc<Mutex<App>>,
    msg_tx: &mpsc::Sender<Msg>,
    keys: Vec<(String, i64)>,
    fields: Vec<(String, Value)>,
) {
    let (scope, db, lang) = {
        let mut a = app.lock_recover();
        refresh_generation(&mut a);
        (
            work_scope(&a),
            a.db.clone().expect("local backend database"),
            a.cfg.language.clone(),
        )
    };
    let mut updated = 0;
    let mut failed = 0;
    let mut first_error = None;
    for (repo, number) in &keys {
        for (field, value) in &fields {
            match db.local_pr_update_scoped(
                &scope.endpoint,
                SYNC_GENERATION,
                repo,
                *number,
                field,
                value,
            ) {
                Ok(()) => updated += 1,
                Err(error) => {
                    failed += 1;
                    tracing::warn!("字段更新失败 {repo} #{number} {field}: {error}");
                    if first_error.is_none() {
                        first_error = Some(format!("{repo} #{number} {field}: {error}"));
                    }
                }
            }
        }
    }
    reload_rows_scoped(app, msg_tx, &scope);
    if failed > 0 {
        let detail = first_error.unwrap_or_else(|| "unknown database error".into());
        send_scoped(
            msg_tx,
            app,
            &scope,
            Msg::Status(format!(
                "Updated {updated} field(s); {failed} failed: {detail}"
            )),
        );
    } else if updated > 0 {
        send_scoped(
            msg_tx,
            app,
            &scope,
            Msg::Status(trf(&lang, "fields_updated", &[&updated.to_string()])),
        );
    }
}

// ── Inbox ──

/// 批量补 PR/Issue 的 open/closed/merged 状态（GraphQL 一次请求）。
/// 失败降级为空表——状态只是行装饰，不拖垮通知拉取本身。
async fn fetch_notif_states(
    gh: &github::GitHub,
    ns: &[github::Notification],
) -> std::collections::HashMap<String, String> {
    let mut seen = HashSet::new();
    let items: Vec<(String, i64, bool)> = ns
        .iter()
        .filter_map(|n| {
            let is_pr = match n.kind.as_str() {
                "PullRequest" => true,
                "Issue" => false,
                _ => return None,
            };
            let number = notif_url_number(&notif_html_url(&n.url))?;
            if seen.insert((n.repo.clone(), number)) {
                Some((n.repo.clone(), number, is_pr))
            } else {
                None
            }
        })
        .collect();
    if items.is_empty() {
        return Default::default();
    }
    match gh.fetch_subject_states(&items).await {
        Ok(m) => m,
        Err(e) => {
            tracing::warn!("通知状态批量查询失败: {e}");
            Default::default()
        }
    }
}

/// 通知 → 行 JSON（state 取自批量查询结果，查不到为空串）。
fn notif_row_json(
    n: &github::Notification,
    states: &std::collections::HashMap<String, String>,
) -> Value {
    let url = notif_html_url(&n.url);
    let state = notif_url_number(&url)
        .and_then(|num| states.get(&format!("{}#{num}", n.repo)).cloned())
        .unwrap_or_default();
    serde_json::json!({
        "id": n.id, "repo": n.repo, "title": n.title, "kind": n.kind,
        "reason": n.reason, "updated_at": n.updated_at, "unread": n.unread,
        "url": url, "state": state,
    })
}

/// 拉取 GitHub 通知并回送 UI（无 token 时静默跳过：通知接口必须鉴权）。
/// 刷新语义：重拉已加载的全部页（1..=inbox_page），保序拼接 + 按 thread id 去重，
/// 这样用户「加载更多」后定时刷新不会把多页数据塌回第一页。
/// 拉取通知（在飞合并去重）：spawn 化后启动路径会同时发 RefreshGithub + Sync，
/// 两臂都拉通知——同一毫秒跑两次全量拉取白烧 API 配额。这里做在飞去重：
/// 已有拉取在飞时只记「结束后补跑一次」（coalesce，不排队 N 次）。
pub async fn fetch_inbox(gh: &github::GitHub, app: &Arc<Mutex<App>>, msg_tx: &mpsc::Sender<Msg>) {
    let scope = {
        let mut a = app.lock_recover();
        refresh_generation(&mut a);
        work_scope(&a)
    };
    fetch_inbox_scoped(gh, app, msg_tx, &scope).await;
}

async fn fetch_inbox_scoped(
    gh: &github::GitHub,
    app: &Arc<Mutex<App>>,
    msg_tx: &mpsc::Sender<Msg>,
    scope: &WorkScope,
) {
    loop {
        let (request_id, epoch) = {
            let Some(mut a) = lock_for_scope(app, scope) else {
                return;
            };
            if a.inbox_all_observed.is_some_and(|all| all != a.inbox_all) {
                a.inbox_epoch = a.inbox_epoch.wrapping_add(1).max(1);
                a.inbox_page = 1;
            }
            a.inbox_all_observed = Some(a.inbox_all);
            if a.inbox_fetching {
                a.inbox_fetch_again = true;
                return;
            }
            a.inbox_fetching = true;
            a.inbox_fetch_id = a.inbox_fetch_id.wrapping_add(1).max(1);
            a.inbox_epoch = a.inbox_epoch.wrapping_add(1).max(1);
            (a.inbox_fetch_id, a.inbox_epoch)
        };
        fetch_inbox_once(gh, app, msg_tx, scope, request_id, epoch).await;
        let again = {
            let mut a = app.lock_recover();
            if a.inbox_fetch_id != request_id {
                return;
            }
            a.inbox_fetching = false;
            std::mem::take(&mut a.inbox_fetch_again)
        };
        if !again {
            return;
        }
    }
}

fn inbox_request_current(a: &App, scope: &WorkScope, epoch: u64, all: bool) -> bool {
    scope_matches(a, scope) && a.inbox_epoch == epoch && a.inbox_all == all
}

fn inbox_more_request_current(
    a: &mut App,
    scope: &WorkScope,
    request_id: u64,
    epoch: u64,
    all: bool,
) -> bool {
    if a.inbox_more_id == request_id {
        a.inbox_loading_more = false;
    }
    a.inbox_more_id == request_id && inbox_request_current(a, scope, epoch, all)
}

async fn fetch_inbox_once(
    gh: &github::GitHub,
    app: &Arc<Mutex<App>>,
    msg_tx: &mpsc::Sender<Msg>,
    scope: &WorkScope,
    request_id: u64,
    epoch: u64,
) {
    let (has_token, all, pages) = {
        let Some(a) = lock_for_scope(app, scope) else {
            return;
        };
        (a.cfg.token().is_some(), a.inbox_all, a.inbox_page.max(1))
    };
    if !has_token {
        let a = app.lock_recover();
        if a.inbox_fetch_id == request_id && inbox_request_current(&a, scope, epoch, all) {
            send(msg_tx, Msg::InboxLoading(false));
        }
        return;
    }
    let mut all_ns = Vec::new();
    let mut seen = HashSet::new();
    let mut has_more = false;
    for page in 1..=pages {
        match gh.fetch_notifications_page(all, page).await {
            Ok((ns, more)) => {
                has_more = more;
                for notification in ns {
                    if seen.insert(notification.id.clone()) {
                        all_ns.push(notification);
                    }
                }
                if !more {
                    break;
                }
            }
            Err(e) => {
                let a = app.lock_recover();
                if a.inbox_fetch_id == request_id && inbox_request_current(&a, scope, epoch, all) {
                    let lang = a.cfg.language.clone();
                    send(
                        msg_tx,
                        Msg::Status(trf(&lang, "inbox_fetch_failed", &[&e.to_string()])),
                    );
                    send(msg_tx, Msg::InboxLoading(false));
                }
                return;
            }
        }
    }
    let states = fetch_notif_states(gh, &all_ns).await;
    let rows: Vec<Value> = all_ns.iter().map(|n| notif_row_json(n, &states)).collect();
    let mut a = app.lock_recover();
    if a.inbox_fetch_id == request_id && inbox_request_current(&a, scope, epoch, all) {
        a.inbox_has_more = has_more;
        send(msg_tx, Msg::InboxRows(rows));
    }
}

/// 「加载更多」：拉下一页追加到现有列表（去重）。进行中或无下一页时忽略。
async fn fetch_inbox_more(gh: &github::GitHub, app: &Arc<Mutex<App>>, msg_tx: &mpsc::Sender<Msg>) {
    let (scope, request_id, epoch, has_token, all, next_page) = {
        let mut a = app.lock_recover();
        refresh_generation(&mut a);
        if a.inbox_all_observed.is_some_and(|old| old != a.inbox_all) {
            a.inbox_epoch = a.inbox_epoch.wrapping_add(1).max(1);
            a.inbox_page = 1;
        }
        a.inbox_all_observed = Some(a.inbox_all);
        if a.inbox_loading_more || !a.inbox_has_more {
            return;
        }
        a.inbox_loading_more = true;
        a.inbox_more_id = a.inbox_more_id.wrapping_add(1).max(1);
        (
            work_scope(&a),
            a.inbox_more_id,
            a.inbox_epoch,
            a.cfg.token().is_some(),
            a.inbox_all,
            a.inbox_page + 1,
        )
    };
    if !has_token {
        let mut a = app.lock_recover();
        if a.inbox_more_id == request_id {
            a.inbox_loading_more = false;
        }
        return;
    }
    let result = gh.fetch_notifications_page(all, next_page).await;
    let new_states = match &result {
        Ok((ns, _)) => fetch_notif_states(gh, ns).await,
        Err(_) => Default::default(),
    };
    let mut a = app.lock_recover();
    if !inbox_more_request_current(&mut a, &scope, request_id, epoch, all) {
        return;
    }
    if a.inbox_page + 1 != next_page {
        return;
    }
    match result {
        Ok((ns, more)) => {
            let mut seen: HashSet<String> = a
                .inbox
                .iter()
                .filter_map(|row| row["id"].as_str().map(str::to_string))
                .collect();
            a.inbox.extend(
                ns.iter()
                    .filter(|notification| seen.insert(notification.id.clone()))
                    .map(|notification| notif_row_json(notification, &new_states)),
            );
            a.inbox_page = next_page;
            a.inbox_has_more = more;
            send(msg_tx, Msg::InboxRows(a.inbox.clone()));
        }
        Err(e) => {
            let lang = a.cfg.language.clone();
            send(
                msg_tx,
                Msg::Status(trf(&lang, "inbox_fetch_failed", &[&e.to_string()])),
            );
        }
    }
}

// ── 评审任务 ──

async fn wait_cancellable<F, T>(
    future: F,
    cancel: Option<&Arc<AtomicBool>>,
    lang: &str,
) -> anyhow::Result<T>
where
    F: std::future::Future<Output = anyhow::Result<T>>,
{
    if cancel.is_some_and(|flag| flag.load(Ordering::Relaxed)) {
        anyhow::bail!("{}", tr(lang, "err_ocr_cancelled"));
    }
    tokio::pin!(future);
    loop {
        tokio::select! {
            result = &mut future => return result,
            _ = tokio::time::sleep(std::time::Duration::from_millis(100)) => {
                if cancel.is_some_and(|flag| flag.load(Ordering::Relaxed)) {
                    anyhow::bail!("{}", tr(lang, "err_ocr_cancelled"));
                }
            }
        }
    }
}

struct StablePrSnapshot {
    meta: Value,
    diff: String,
    head_sha: String,
}

async fn fetch_stable_pr_snapshot(
    gh: &github::GitHub,
    repo: &str,
    number: i64,
    cancel: Option<&Arc<AtomicBool>>,
    lang: &str,
) -> anyhow::Result<StablePrSnapshot> {
    for _ in 0..3 {
        let meta = wait_cancellable(gh.fetch_pr_meta(repo, number), cancel, lang).await?;
        let head_sha = meta["head"]["sha"].as_str().unwrap_or("").to_string();
        if head_sha.is_empty() {
            anyhow::bail!("{}", tr(lang, "err_missing_sha"));
        }
        let diff = wait_cancellable(gh.fetch_diff(repo, number), cancel, lang).await?;
        let confirmed = wait_cancellable(gh.fetch_pr_meta(repo, number), cancel, lang).await?;
        if confirmed["head"]["sha"].as_str() == Some(head_sha.as_str()) {
            return Ok(StablePrSnapshot {
                meta,
                diff,
                head_sha,
            });
        }
    }
    anyhow::bail!("PR head 在快照拉取期间持续变化")
}

fn snapshot_matches_review(snapshot: &StablePrSnapshot, review: &Value) -> bool {
    !snapshot.head_sha.is_empty() && review["head_sha"].as_str() == Some(snapshot.head_sha.as_str())
}

/// 单个预评审任务体：质量评分 + 重要性校准 + OCR 行级评论，结果入库并回送消息。
/// 由 Cmd::RunReview 臂在并发槽位内 tokio::spawn 调用（GitHub 客户端每任务自建）。
async fn run_review_task(
    cfg: &Config,
    llm: &LlmSettings,
    g: &github::GitHub,
    app: &Arc<Mutex<App>>,
    msg_tx: &mpsc::Sender<Msg>,
    identity: &TaskIdentity,
) -> bool {
    let lang = cfg.language.as_str();
    let repo = identity.repo.as_str();
    let number = identity.number;
    let cancel = register_cancel(app, &identity.scope);
    send_task(
        msg_tx,
        app,
        identity,
        Msg::ReviewProgress {
            repo: repo.to_string(),
            number,
            text: trf(lang, "review_start", &[repo, &number.to_string()]),
            log: Vec::new(),
        },
    );
    let tx = msg_tx.clone();
    let app2 = app.clone();
    let identity2 = identity.clone();
    let mut progress = move |text: String| {
        send_task(
            &tx,
            &app2,
            &identity2,
            Msg::ReviewProgress {
                repo: identity2.repo.clone(),
                number: identity2.number,
                text,
                log: Vec::new(),
            },
        );
    };
    let custom_prompt = std::fs::read_to_string(pr_desk_rs::exe_dir().join("review_prompt.md"))
        .ok()
        .filter(|s| !s.trim().is_empty());
    match wait_cancellable(
        reviewer::run_review(
            llm,
            g,
            repo,
            number,
            &mut progress,
            lang,
            custom_prompt.as_deref(),
        ),
        Some(&cancel),
        lang,
    )
    .await
    {
        Ok(mut v) => {
            progress(tr(lang, "importance_running").into());
            let importance = wait_cancellable(
                async {
                    refresh_importance_for_keys(
                        g,
                        app,
                        msg_tx,
                        &identity.scope,
                        vec![(repo.to_string(), number)],
                    )
                    .await;
                    Ok(())
                },
                Some(&cancel),
                lang,
            )
            .await;
            if importance.is_err()
                || lock_for_task(app, identity).is_none()
                || cancel.load(Ordering::Relaxed)
            {
                return false;
            }
            let mut ocr_snapshot = None;
            let mut snapshot_error = None;
            for _ in 0..2 {
                match fetch_stable_pr_snapshot(g, repo, number, Some(&cancel), lang).await {
                    Ok(snapshot) if snapshot_matches_review(&snapshot, &v) => {
                        ocr_snapshot = Some(snapshot);
                        break;
                    }
                    Ok(_) => {
                        snapshot_error =
                            Some("评分后 PR head 已变化，丢弃不一致的 OCR 快照".to_string());
                    }
                    Err(error) => {
                        snapshot_error = Some(error.to_string());
                        break;
                    }
                }
            }
            if let Some(snapshot) = ocr_snapshot {
                match ocr::run_ocr_review_with_diff(
                    cfg,
                    repo,
                    &snapshot.meta,
                    &snapshot.diff,
                    &mut progress,
                    lang,
                    Some(cancel.clone()),
                    None,
                )
                .await
                {
                    Ok(outcome) => {
                        send_task(
                            msg_tx,
                            app,
                            identity,
                            Msg::ReviewProgress {
                                repo: repo.to_string(),
                                number,
                                text: trf(
                                    lang,
                                    "ocr_done_status",
                                    &[
                                        &outcome.comments.len().to_string(),
                                        &outcome.files_reviewed.to_string(),
                                    ],
                                ),
                                log: Vec::new(),
                            },
                        );
                        v["comments"] = Value::Array(outcome.comments);
                    }
                    Err(error) => {
                        tracing::warn!("OCR 明细获取失败 {repo} #{number}: {error}");
                        send_task(
                            msg_tx,
                            app,
                            identity,
                            Msg::Status(trf(lang, "ocr_detail_failed", &[&error.to_string()])),
                        );
                    }
                }
            } else if let Some(error) = snapshot_error {
                tracing::warn!("OCR 稳定快照获取失败 {repo} #{number}: {error}");
                send_task(
                    msg_tx,
                    app,
                    identity,
                    Msg::Status(trf(lang, "ocr_detail_failed", &[&error])),
                );
            }
            if cancel.load(Ordering::Relaxed) {
                return false;
            }
            let db =
                lock_for_task(app, identity).map(|a| a.db.clone().expect("local backend database"));
            let ok = db.is_some_and(|db| {
                let saved = db
                    .upsert_local_review_scoped(&identity.scope.endpoint, SYNC_GENERATION, &v)
                    .is_ok();
                if saved && v["summary"].as_str().unwrap_or("").trim().is_empty() {
                    let _ = db.conn().execute(
                        "UPDATE prs SET review_decision=NULL WHERE repo=?1 AND number=?2",
                        rusqlite::params![repo, number],
                    );
                }
                saved && lock_for_task(app, identity).is_some()
            });
            if ok {
                reload_rows_scoped(app, msg_tx, &identity.scope);
                send_task(
                    msg_tx,
                    app,
                    identity,
                    Msg::ReviewDone {
                        repo: repo.to_string(),
                        number,
                    },
                );
                true
            } else {
                send_task(
                    msg_tx,
                    app,
                    identity,
                    Msg::ReviewFailed {
                        repo: repo.to_string(),
                        number,
                        err: tr(lang, "review_save_failed").into(),
                    },
                );
                false
            }
        }
        Err(e) => {
            send_task(
                msg_tx,
                app,
                identity,
                Msg::ReviewFailed {
                    repo: repo.to_string(),
                    number,
                    err: e.to_string(),
                },
            );
            false
        }
    }
}

type AutoReviewKey = (String, String, i64);

#[derive(Default)]
struct AutoReviewQueue {
    pending: VecDeque<AutoReviewJob>,
    enrolled: HashSet<AutoReviewKey>,
    running: HashSet<AutoReviewKey>,
}

impl AutoReviewQueue {
    fn key(job: &AutoReviewJob) -> AutoReviewKey {
        (job.profile.clone(), job.repo.clone(), job.number)
    }

    fn enqueue(&mut self, profile: String, generation: u64, keys: Vec<(String, i64)>) {
        for (repo, number) in keys {
            let job = AutoReviewJob {
                profile: profile.clone(),
                generation,
                repo,
                number,
            };
            if self.enrolled.insert(Self::key(&job)) {
                self.pending.push_back(job);
            }
        }
    }

    fn settle(&mut self, job: AutoReviewJob) {
        self.running.remove(&Self::key(&job));
        self.enrolled.remove(&Self::key(&job));
    }

    fn clear(&mut self) {
        self.pending.clear();
        self.enrolled.retain(|key| self.running.contains(key));
    }
}

fn auto_review_identity(cfg: &Config, job: &AutoReviewJob) -> TaskIdentity {
    TaskIdentity {
        scope: WorkScope {
            profile: job.profile.clone(),
            generation: job.generation,
            endpoint: endpoint_of(cfg),
        },
        repo: job.repo.clone(),
        number: job.number,
    }
}

fn spawn_auto_review(
    app: &Arc<Mutex<App>>,
    msg_tx: &mpsc::Sender<Msg>,
    cmd_tx: &UnboundedSender<Cmd>,
    cfg: Config,
    llm: LlmSettings,
    slots: Arc<Mutex<ReviewSlots>>,
    job: AutoReviewJob,
) {
    let identity = auto_review_identity(&cfg, &job);
    let app2 = app.clone();
    let tx = msg_tx.clone();
    let cmd2 = cmd_tx.clone();
    tokio::spawn(async move {
        let guard = SlotGuard {
            slots,
            profile: job.profile.clone(),
            repo: job.repo.clone(),
            number: job.number,
        };
        let success = match github::GitHub::new(cfg.token(), &cfg.proxy) {
            Ok(g) => run_review_task(&cfg, &llm, &g, &app2, &tx, &identity).await,
            Err(e) => {
                send_task(
                    &tx,
                    &app2,
                    &identity,
                    Msg::ReviewFailed {
                        repo: job.repo.clone(),
                        number: job.number,
                        err: trf(&cfg.language, "gh_client_init_failed", &[&e.to_string()]),
                    },
                );
                false
            }
        };
        drop(guard);
        let _ = cmd2.send(Cmd::AutoReviewSettled { job, success });
    });
}

fn pump_auto_reviews(
    app: &Arc<Mutex<App>>,
    msg_tx: &mpsc::Sender<Msg>,
    cmd_tx: &UnboundedSender<Cmd>,
    queue: &mut AutoReviewQueue,
) {
    let (cfg, slots, generation) = {
        let mut a = app.lock_recover();
        refresh_generation(&mut a);
        (a.cfg.clone(), a.review_slots.clone(), a.profile_generation)
    };
    if !cfg.auto_review_on_insert {
        queue.clear();
        return;
    }
    let mut index = 0;
    let mut warned_llm = false;
    while index < queue.pending.len() {
        let job = queue.pending[index].clone();
        if job.profile != cfg.active_profile || job.generation != generation {
            let stale = queue.pending.remove(index).expect("queue index checked");
            queue.enrolled.remove(&AutoReviewQueue::key(&stale));
            continue;
        }
        if queue.running.contains(&AutoReviewQueue::key(&job)) {
            index += 1;
            continue;
        }
        let Some(llm) = LlmSettings::from_config(&cfg) else {
            if !warned_llm {
                send(
                    msg_tx,
                    Msg::Status(tr(&cfg.language, "llm_not_configured").into()),
                );
                warned_llm = true;
            }
            let job = queue.pending.remove(index).expect("queue index checked");
            queue.running.insert(AutoReviewQueue::key(&job));
            queue.settle(job);
            continue;
        };
        match slots
            .lock_recover()
            .try_acquire(&job.profile, &job.repo, job.number)
        {
            Ok(()) => {
                let job = queue.pending.remove(index).expect("queue index checked");
                queue.running.insert(AutoReviewQueue::key(&job));
                spawn_auto_review(app, msg_tx, cmd_tx, cfg.clone(), llm, slots.clone(), job);
            }
            Err(SlotError::AlreadyRunning) => index += 1,
            Err(SlotError::AtCapacity) => break,
        }
    }
}

// ── Kimi agent 深审 ──

type AgentRunning = std::collections::HashMap<
    String,
    std::collections::HashMap<i64, (String, i64, Arc<std::sync::atomic::AtomicBool>)>,
>;

fn notify_agent_review(msg_tx: &mpsc::Sender<Msg>, profile: &str, repo: &str, number: i64) {
    send(
        msg_tx,
        Msg::AgentReviewUpdated {
            profile: profile.to_string(),
            repo: repo.to_string(),
            number,
        },
    );
}

fn agent_command_scope_matches(app: &App, profile: Option<&str>, generation: Option<u64>) -> bool {
    profile.is_none_or(|profile| app.cfg.active_profile == profile)
        && generation.is_none_or(|generation| app.profile_generation == generation)
}

fn answer_agent_decision_for_pr(
    app: &Arc<Mutex<App>>,
    repo: &str,
    number: i64,
    decision_id: i64,
    answer: &str,
    profile: Option<&str>,
    generation: Option<u64>,
) -> Option<(String, Value)> {
    let mut app = app.lock_recover();
    refresh_generation(&mut app);
    if !agent_command_scope_matches(&app, profile, generation) {
        return None;
    }
    let db = app.db.as_ref().expect("local backend database");
    let belongs_to_pr = db
        .list_agent_decisions(repo, number)
        .ok()?
        .into_iter()
        .any(|decision| decision["id"].as_i64() == Some(decision_id));
    if !belongs_to_pr {
        return None;
    }
    let decision = db
        .answer_agent_decision(decision_id, answer)
        .ok()
        .flatten()?;
    Some((app.cfg.active_profile.clone(), decision))
}

fn set_finding_human_status_for_pr(
    app: &Arc<Mutex<App>>,
    repo: &str,
    number: i64,
    finding_id: i64,
    status: &str,
    profile: Option<&str>,
    generation: Option<u64>,
) -> Option<String> {
    let mut app = app.lock_recover();
    refresh_generation(&mut app);
    if !agent_command_scope_matches(&app, profile, generation) {
        return None;
    }
    let db = app.db.as_ref().expect("local backend database");
    let belongs_to_pr = db
        .list_agent_findings(repo, number)
        .ok()?
        .into_iter()
        .any(|finding| finding["id"].as_i64() == Some(finding_id));
    if !belongs_to_pr || !db.set_finding_human_status(finding_id, status).ok()? {
        return None;
    }
    Some(app.cfg.active_profile.clone())
}

async fn agent_git_output(
    worktree: &std::path::Path,
    args: &[&str],
) -> anyhow::Result<std::process::Output> {
    let output = tokio::time::timeout(
        std::time::Duration::from_secs(30),
        tokio::process::Command::new("git")
            .args(args)
            .current_dir(worktree)
            .output(),
    )
    .await??;
    if !output.status.success() {
        anyhow::bail!(String::from_utf8_lossy(&output.stderr).trim().to_string());
    }
    Ok(output)
}

async fn incremental_agent_diff(
    worktree: &std::path::Path,
    parent: &str,
    head: &str,
) -> Option<String> {
    agent_git_output(worktree, &["merge-base", "--is-ancestor", parent, head])
        .await
        .ok()?;
    let output = agent_git_output(worktree, &["diff", "--unified=20", parent, head])
        .await
        .ok()?;
    Some(String::from_utf8_lossy(&output.stdout).into_owned())
}

fn edit_snapshot_is_approved(run: &Value, snapshot: &github::PrSnapshot) -> bool {
    run["kind"].as_str() != Some("edit")
        || (run["base_sha"].as_str() == Some(snapshot.base_sha.as_str())
            && run["head_sha"].as_str() == Some(snapshot.head_sha.as_str()))
}

async fn execute_agent_run(
    cfg: Config,
    gh: github::GitHub,
    profile: String,
    run: Value,
    cancel: Arc<std::sync::atomic::AtomicBool>,
    msg_tx: mpsc::Sender<Msg>,
) -> anyhow::Result<()> {
    let run_id = run["id"].as_i64().unwrap_or(0);
    let repo = run["repo"].as_str().unwrap_or("").to_string();
    let number = run["number"].as_i64().unwrap_or(0);
    let db_path = profile_db_path(&pr_desk_rs::data_dir(), &profile);
    let db = Db::open(&db_path)?;
    let snapshot = gh.fetch_pr_snapshot(&repo, number).await?;
    if !edit_snapshot_is_approved(&run, &snapshot) {
        db.supersede_agent_run(run_id, "approved head changed before edit")?;
        anyhow::bail!("批准的 head 已变化，edit_code 未启动");
    }
    if !db.put_agent_run_snapshot(
        run_id,
        &snapshot.base_sha,
        &snapshot.head_sha,
        &snapshot.diff,
    )? {
        anyhow::bail!("agent run 已失效或 PR head 已被其他任务更新");
    }
    let git_snapshot = ocr::build_ocr_git_snapshot(
        &cfg,
        &repo,
        &snapshot.meta,
        &snapshot.diff,
        &cfg.kimi_workspace_root_path(),
        &mut |_| {},
        &cfg.language,
        Some(cancel.clone()),
    )
    .await?;
    let workspace_path =
        ocr::create_agent_worktree(&git_snapshot, Some(&cancel), &cfg.language).await?;
    let workspace = workspace_path.to_string_lossy().into_owned();
    if !db.prepare_agent_run_snapshot(run_id, &snapshot.base_sha, &snapshot.head_sha, &workspace)? {
        anyhow::bail!("agent run 已被其他任务取代");
    }
    if !db.mark_agent_run_running(run_id)? {
        anyhow::bail!("agent run 无法启动");
    }
    notify_agent_review(&msg_tx, &profile, &repo, number);
    let run = db
        .get_agent_run(run_id)?
        .ok_or_else(|| anyhow::anyhow!("agent run 在启动后消失"))?;
    let current = db.load_agent_review(&repo, number)?.unwrap_or(run.clone());
    let kind = run["kind"].as_str().unwrap_or("initial").to_string();
    let parent = run["parent_head_sha"].as_str().map(str::to_string);
    let incremental = if let Some(parent_sha) = parent.as_deref() {
        let diff =
            incremental_agent_diff(git_snapshot.path(), parent_sha, &snapshot.head_sha).await;
        if diff.is_none() && !db.set_agent_run_parent(run_id, None)? {
            anyhow::bail!("增量 parent 不可用且无法回退为完整评审");
        }
        diff
    } else {
        None
    };
    let effective_parent = if parent.is_some() && incremental.is_some() {
        parent.as_deref()
    } else {
        None
    };
    let previous = db
        .list_agent_findings(&repo, number)?
        .into_iter()
        .filter(|finding| matches!(finding["status"].as_str(), Some("open") | Some("stale")))
        .collect::<Vec<_>>();
    let previous_json = (!previous.is_empty())
        .then(|| serde_json::to_string_pretty(&previous))
        .transpose()?;
    let mut prompt = pr_desk_rs::agent_review::build_review_prompt(
        &snapshot,
        effective_parent,
        incremental.as_deref(),
        previous_json.as_deref(),
    );
    let decisions = db.list_agent_decisions(&repo, number)?;
    let answered = decisions
        .iter()
        .filter(|decision| decision["status"].as_str() == Some("answered"))
        .map(|decision| {
            serde_json::json!({
                "kind": decision["kind"],
                "title": decision["title"],
                "answer": decision["answer"],
            })
        })
        .collect::<Vec<_>>();
    if !answered.is_empty() {
        prompt.push_str("\n用户已经回答此前的决策，请在原任务上继续：\n");
        prompt.push_str(&serde_json::to_string_pretty(&answered)?);
    }
    let allow_edit = kind == "edit";
    if allow_edit {
        prompt.push_str(
            "\n用户已明确批准这一次 edit_code。只能修改当前 PR worktree，完成后如实验证并输出报告；不得 push、merge 或发布评论。",
        );
    }
    let session_id = current["session_id"]
        .as_str()
        .filter(|id| !id.is_empty())
        .map(str::to_string)
        .or_else(|| run["session_id"].as_str().map(str::to_string));
    let request = pr_desk_rs::agent_review::AgentRunRequest {
        cli_path: pr_desk_rs::ocr::resolve_kimi_cli_path(&cfg.kimi_cli_path),
        cwd: workspace_path,
        prompt,
        session_id,
        allow_edit,
        timeout: std::time::Duration::from_secs(30 * 60),
    };
    let mut progress = |_text: String| {};
    let outcome = pr_desk_rs::agent_review::run_kimi(
        request,
        &snapshot,
        effective_parent,
        &mut progress,
        cancel,
    )
    .await?;
    if let Some(session_id) = outcome.session_id {
        db.set_agent_run_session(run_id, &session_id)?;
    }
    if !db.apply_agent_report(run_id, &outcome.report)? {
        anyhow::bail!("agent 报告到达时基线已变化，已仅保留历史记录");
    }
    if kind != "edit" {
        db.mark_local_review_success(&repo, number)?;
    }
    Ok(())
}

fn spawn_agent_run(
    cfg: Config,
    gh: github::GitHub,
    msg_tx: mpsc::Sender<Msg>,
    cmd_tx: UnboundedSender<Cmd>,
    profile: String,
    run: Value,
    cancel: Arc<std::sync::atomic::AtomicBool>,
) {
    tokio::spawn(async move {
        let run_id = run["id"].as_i64().unwrap_or(0);
        let repo = run["repo"].as_str().unwrap_or("").to_string();
        let number = run["number"].as_i64().unwrap_or(0);
        let cancelled = cancel.clone();
        let result = execute_agent_run(cfg, gh, profile.clone(), run, cancel, msg_tx.clone()).await;
        if let Ok(db) = Db::open(&profile_db_path(&pr_desk_rs::data_dir(), &profile)) {
            match result {
                Ok(()) => {}
                Err(_error) if cancelled.load(std::sync::atomic::Ordering::Relaxed) => {
                    let _ = db.cancel_agent_run(run_id);
                }
                Err(error) => {
                    let _ = db.fail_agent_run(run_id, &format!("{error:#}"));
                }
            }
        }
        notify_agent_review(&msg_tx, &profile, &repo, number);
        let _ = cmd_tx.send(Cmd::AgentRunSettled { profile, run_id });
    });
}

fn pump_agent_reviews(
    app: &Arc<Mutex<App>>,
    msg_tx: &mpsc::Sender<Msg>,
    cmd_tx: &UnboundedSender<Cmd>,
    running: &mut AgentRunning,
) {
    loop {
        let (cfg, profile, run) = {
            let a = app.lock_recover();
            let profile = a.cfg.active_profile.clone();
            let capacity = a.cfg.agent_review_concurrency as usize;
            if running
                .get(&profile)
                .is_some_and(|tasks| tasks.len() >= capacity)
            {
                break;
            }
            let run =
                a.db.as_ref()
                    .expect("local backend database")
                    .next_agent_run()
                    .ok()
                    .flatten();
            (a.cfg.clone(), profile, run)
        };
        let Some(run) = run else {
            break;
        };
        let run_id = run["id"].as_i64().unwrap_or(0);
        let repo = run["repo"].as_str().unwrap_or("").to_string();
        let number = run["number"].as_i64().unwrap_or(0);
        let profile_tasks = running.entry(profile.clone()).or_default();
        if profile_tasks.contains_key(&run_id)
            || profile_tasks
                .values()
                .any(|(active_repo, active_number, _)| {
                    active_repo == &repo && *active_number == number
                })
        {
            break;
        }
        let cancel = Arc::new(std::sync::atomic::AtomicBool::new(false));
        profile_tasks.insert(run_id, (repo, number, cancel.clone()));
        let Some(gh) = github::GitHub::new(cfg.token(), &cfg.proxy).ok() else {
            if let Ok(db) = Db::open(&profile_db_path(&pr_desk_rs::data_dir(), &profile)) {
                let _ = db.fail_agent_run(run_id, "GitHub 客户端初始化失败");
            }
            profile_tasks.remove(&run_id);
            continue;
        };
        spawn_agent_run(
            cfg,
            gh,
            msg_tx.clone(),
            cmd_tx.clone(),
            profile,
            run,
            cancel,
        );
    }
}

fn load_needs_you_rows(app: &Arc<Mutex<App>>) -> Option<Vec<NeedsYouRow>> {
    let (db, scope) = {
        let mut a = app.lock_recover();
        refresh_generation(&mut a);
        (
            a.db.clone().expect("local backend database"),
            work_scope(&a),
        )
    };
    let reviews = db.list_needs_you().unwrap_or_default();
    let mut rows = Vec::new();
    for review in reviews {
        let repo = review["repo"].as_str().unwrap_or("").to_string();
        let number = review["number"].as_i64().unwrap_or(0);
        let reasons = review["reasons"].as_array().cloned().unwrap_or_default();
        if reasons.iter().any(|reason| reason == "open_decision") {
            for decision in db
                .list_agent_decisions(&repo, number)
                .unwrap_or_default()
                .into_iter()
                .filter(|decision| decision["status"].as_str() == Some("open"))
            {
                let decision = agent_decision_row(&decision);
                rows.push(NeedsYouRow {
                    kind: "decision".into(),
                    repo: repo.clone(),
                    number,
                    title: decision.title.clone(),
                    detail: decision.context.clone(),
                    run_id: decision.run_id,
                    decision_id: decision.id,
                    decision_kind: decision.kind.clone(),
                    options: decision.options,
                });
            }
        }
        for (reason, kind) in [
            ("unacknowledged", "completed"),
            ("failed", "failed"),
            ("stale", "stale"),
            ("ci_failure", "ci_failure"),
        ] {
            if !reasons.iter().any(|value| value == reason) {
                continue;
            }
            let title = match kind {
                "failed" => review["error"].as_str().unwrap_or("agent review failed"),
                "stale" => "PR has new commits",
                "ci_failure" => "CI failed on the reviewed head",
                _ => review["summary"]
                    .as_str()
                    .unwrap_or("agent review completed"),
            };
            rows.push(NeedsYouRow {
                kind: kind.into(),
                repo: repo.clone(),
                number,
                title: title.chars().take(240).collect(),
                detail: review["validation"].as_str().unwrap_or("").into(),
                run_id: review["active_run_id"].as_i64().unwrap_or(0),
                ..Default::default()
            });
        }
    }
    drop(lock_for_scope(app, &scope)?);
    Some(rows)
}

fn agent_decision_markdown(db: &Db, repo: &str, number: i64) -> String {
    let review = db.load_agent_review(repo, number).ok().flatten();
    let mut markdown = review
        .as_ref()
        .and_then(|review| review["summary"].as_str())
        .unwrap_or("## Kimi deep review")
        .to_string();
    if let Some(validation) = review
        .as_ref()
        .and_then(|review| review["validation"].as_str())
        .filter(|validation| !validation.trim().is_empty())
    {
        markdown.push_str("\n\n### Validation\n\n");
        markdown.push_str(validation);
    }
    let findings = db.list_agent_findings(repo, number).unwrap_or_default();
    if !findings.is_empty() {
        markdown.push_str("\n\n### Findings\n");
        for finding in findings
            .into_iter()
            .filter(|finding| finding["status"].as_str() == Some("open"))
        {
            markdown.push_str(&format!(
                "\n- **[{}]** `{}`: {} — {}",
                finding["severity"].as_str().unwrap_or("other"),
                finding["path"].as_str().unwrap_or(""),
                finding["title"].as_str().unwrap_or(""),
                finding["suggestion"].as_str().unwrap_or(""),
            ));
        }
    }
    markdown
}

async fn execute_external_decision(
    gh: github::GitHub,
    profile: String,
    decision: Value,
    execute: bool,
) -> String {
    let decision_id = decision["id"].as_i64().unwrap_or(0);
    let result = async {
        if !execute {
            return Ok::<_, anyhow::Error>("用户选择暂不执行".to_string());
        }
        let repo = decision["repo"].as_str().unwrap_or("").to_string();
        let number = decision["number"].as_i64().unwrap_or(0);
        let db = Db::open(&profile_db_path(&pr_desk_rs::data_dir(), &profile))?;
        let kind = decision["kind"].as_str().unwrap_or("");
        let review = db
            .load_agent_review(&repo, number)?
            .ok_or_else(|| anyhow::anyhow!("找不到 agent review"))?;
        let run_id = decision["run_id"]
            .as_i64()
            .ok_or_else(|| anyhow::anyhow!("决策缺少 run，拒绝执行外部动作"))?;
        let run = db
            .get_agent_run(run_id)?
            .ok_or_else(|| anyhow::anyhow!("决策对应的 run 不存在"))?;
        let decision_head = run["head_sha"]
            .as_str()
            .filter(|head| !head.is_empty())
            .ok_or_else(|| anyhow::anyhow!("决策缺少 head，拒绝执行"))?;
        anyhow::ensure!(
            review["reviewed_head_sha"].as_str() == Some(decision_head),
            "审查基线已变化，拒绝执行旧决策"
        );
        let remote = gh.fetch_pr_meta(&repo, number).await?;
        anyhow::ensure!(
            remote["head"]["sha"].as_str() == Some(decision_head),
            "远端 head 已变化，拒绝执行旧决策"
        );
        match kind {
            "post_comment" => {
                let body = agent_decision_markdown(&db, &repo, number);
                gh.post_issue_comment(&repo, number, &body).await?;
                Ok("GitHub 评论已发布".to_string())
            }
            "submit_review" => {
                let body = agent_decision_markdown(&db, &repo, number);
                let event = decision["review_event"].as_str().unwrap_or("COMMENT");
                gh.submit_pr_review(&repo, number, &body, event, decision_head)
                    .await?;
                Ok(format!("GitHub review 已提交：{event}"))
            }
            "merge" => {
                let head = review["reviewed_head_sha"]
                    .as_str()
                    .filter(|head| !head.is_empty())
                    .ok_or_else(|| anyhow::anyhow!("没有已成功审查的 head，拒绝 merge"))?;
                let method = decision["merge_method"].as_str().unwrap_or("merge");
                gh.merge_pr(&repo, number, head, method).await?;
                Ok(format!("PR 已按 {method} 合并"))
            }
            "push" => {
                let expected = review["reviewed_head_sha"]
                    .as_str()
                    .filter(|head| !head.is_empty())
                    .ok_or_else(|| anyhow::anyhow!("没有审查基线，拒绝 push"))?;
                let meta = gh.fetch_pr_meta(&repo, number).await?;
                if meta["head"]["sha"].as_str() != Some(expected) {
                    anyhow::bail!("PR head 已变化，拒绝 push");
                }
                let branch = meta["head"]["ref"]
                    .as_str()
                    .filter(|branch| !branch.is_empty())
                    .ok_or_else(|| anyhow::anyhow!("PR 缺少 head branch"))?;
                let head_repo = meta["head"]["repo"]["full_name"].as_str().unwrap_or(&repo);
                let workspace = review["workspace"].as_str().unwrap_or("");
                if workspace.is_empty() {
                    anyhow::bail!("agent workspace 不可用");
                }
                let remote = format!("https://github.com/{head_repo}.git");
                let lease = format!("--force-with-lease=refs/heads/{branch}:{expected}");
                let refspec = format!("HEAD:refs/heads/{branch}");
                let output = agent_git_output(
                    std::path::Path::new(workspace),
                    &["push", &lease, &remote, &refspec],
                )
                .await?;
                Ok(format!(
                    "已 push：{}",
                    String::from_utf8_lossy(&output.stdout)
                ))
            }
            "edit_code" => {
                let base = review["reviewed_base_sha"].as_str().unwrap_or("");
                let head = review["reviewed_head_sha"]
                    .as_str()
                    .filter(|head| !head.is_empty())
                    .ok_or_else(|| anyhow::anyhow!("没有审查基线，拒绝 edit_code"))?;
                let run_id = db.enqueue_agent_review(
                    &repo,
                    number,
                    "edit",
                    base,
                    head,
                    Some(head),
                    review["workspace"].as_str().unwrap_or(""),
                )?;
                Ok(format!("修改任务已排队：run #{run_id}"))
            }
            other => anyhow::bail!("不支持的外部动作：{other}"),
        }
    }
    .await;
    let (text, success) = match result {
        Ok(text) => (text, true),
        Err(error) => (error.to_string(), false),
    };
    if let Ok(db) = Db::open(&profile_db_path(&pr_desk_rs::data_dir(), &profile)) {
        let _ = db.record_agent_decision_result(decision_id, &text, success);
    }
    text
}

async fn poll_agent_watchers(
    app: &Arc<Mutex<App>>,
    gh: &github::GitHub,
    msg_tx: &mpsc::Sender<Msg>,
    scope: &WorkScope,
) {
    let (auto_rereview, reviews) = {
        let Some(a) = lock_for_scope(app, scope) else {
            return;
        };
        (
            a.cfg.auto_agent_rereview,
            a.db.as_ref()
                .expect("local backend database")
                .list_agent_reviews()
                .unwrap_or_default(),
        )
    };
    for review in reviews {
        let repo = review["repo"].as_str().unwrap_or("").to_string();
        let number = review["number"].as_i64().unwrap_or(0);
        let Ok(meta) = gh.fetch_pr_meta(&repo, number).await else {
            continue;
        };
        let head = meta["head"]["sha"].as_str().unwrap_or("").to_string();
        if head.is_empty() {
            continue;
        }
        let state = if meta["merged_at"].is_null() {
            meta["state"].as_str().unwrap_or("open")
        } else {
            "merged"
        };
        let closed = matches!(state, "closed" | "merged");
        let checks = if review["reviewed_head_sha"]
            .as_str()
            .is_some_and(|reviewed| !reviewed.is_empty())
        {
            gh.fetch_pr_checks(&repo, &head)
                .await
                .ok()
                .map(|(ci, _)| ci)
        } else {
            None
        };
        {
            let Some(a) = lock_for_scope(app, scope) else {
                return;
            };
            let _ =
                a.db.as_ref()
                    .expect("local backend database")
                    .conn()
                    .execute(
                    "UPDATE prs SET head_sha=?1, ci_status=COALESCE(?2, ci_status), updated_at=?3
                 WHERE repo=?4 AND number=?5",
                    rusqlite::params![
                        &head,
                        &checks,
                        meta["updated_at"].as_str().unwrap_or(""),
                        repo,
                        number
                    ],
                );
            if closed {
                let _ =
                    a.db.as_ref()
                        .expect("local backend database")
                        .conn()
                        .execute(
                            "UPDATE prs SET status=?1 WHERE repo=?2 AND number=?3",
                            rusqlite::params![state, repo, number],
                        );
            }
            if let Err(error) =
                a.db.as_ref()
                    .expect("local backend database")
                    .observe_agent_pr(
                        &repo,
                        number,
                        &head,
                        checks.as_deref(),
                        closed,
                        auto_rereview,
                    )
            {
                tracing::warn!("agent watch 更新失败 {repo} #{number}: {error}");
            }
        }
        notify_agent_review(msg_tx, &scope.profile, &repo, number);
    }
}

// ── 刷新 / 同步 ──

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct ImportanceCacheState {
    method: String,
    input_hash: String,
    updated_at: String,
}

fn failed_recently(
    cache: &ImportanceCacheState,
    model: &str,
    now: chrono::DateTime<chrono::Utc>,
) -> bool {
    if cache.method != format!("llm_failed:{model}") {
        return false;
    }
    chrono::DateTime::parse_from_rfc3339(&cache.updated_at)
        .map(|updated| (now - updated.with_timezone(&chrono::Utc)).num_seconds() < 3600)
        .unwrap_or(false)
}

fn reuse_importance(
    candidate: &pr_desk_rs::importance::ImportanceCandidate,
    cache: Option<&ImportanceCacheState>,
    model: Option<&str>,
    now: chrono::DateTime<chrono::Utc>,
) -> bool {
    let Some(cache) = cache.filter(|cache| cache.input_hash == candidate.score.input_hash) else {
        return false;
    };
    match model {
        Some(model) => cache.method == format!("llm:{model}") || failed_recently(cache, model, now),
        None => cache.method.starts_with("llm:") || cache.method == "rules",
    }
}

fn should_refine_importance(
    candidate: &pr_desk_rs::importance::ImportanceCandidate,
    cache: Option<&ImportanceCacheState>,
    model: &str,
    now: chrono::DateTime<chrono::Utc>,
) -> bool {
    let Some(cache) = cache.filter(|cache| cache.input_hash == candidate.score.input_hash) else {
        return true;
    };
    cache.method != format!("llm:{model}") && !failed_recently(cache, model, now)
}

type ImportanceExpectation = (Option<String>, Option<String>);
type ConditionalImportance = (
    pr_desk_rs::importance::ImportanceScore,
    ImportanceExpectation,
);

fn cache_expectation(cache: Option<&ImportanceCacheState>) -> ImportanceExpectation {
    (
        cache.and_then(|cache| (!cache.input_hash.is_empty()).then(|| cache.input_hash.clone())),
        cache.and_then(|cache| (!cache.method.is_empty()).then(|| cache.method.clone())),
    )
}

fn importance_cache_states(
    app: &Arc<Mutex<App>>,
    scope: &WorkScope,
    keys: &[(String, i64)],
) -> HashMap<(String, i64), ImportanceCacheState> {
    let Some(a) = lock_for_scope(app, scope) else {
        return Default::default();
    };
    let wanted: HashSet<_> = keys.iter().cloned().collect();
    a.db.as_ref()
        .expect("local backend database")
        .list_prs(list_sources(&a.cfg))
        .unwrap_or_default()
        .iter()
        .filter(|row| {
            wanted.contains(&(
                row["repo"].as_str().unwrap_or("").to_string(),
                row["number"].as_i64().unwrap_or(0),
            ))
        })
        .map(|row| {
            (
                (
                    row["repo"].as_str().unwrap_or("").to_string(),
                    row["number"].as_i64().unwrap_or(0),
                ),
                ImportanceCacheState {
                    method: row["importance_method"].as_str().unwrap_or("").to_string(),
                    input_hash: row["importance_input_hash"]
                        .as_str()
                        .unwrap_or("")
                        .to_string(),
                    updated_at: row["importance_updated_at"]
                        .as_str()
                        .unwrap_or("")
                        .to_string(),
                },
            )
        })
        .collect()
}

fn store_conditional_importance(
    app: &Arc<Mutex<App>>,
    scope: &WorkScope,
    scores: &HashMap<(String, i64), ConditionalImportance>,
) -> usize {
    let Some(a) = lock_for_scope(app, scope) else {
        return 0;
    };
    let now = db::now();
    let mut updated = 0;
    for ((repo, number), (score, (expected_hash, expected_method))) in scores {
        match a
            .db
            .as_ref()
            .expect("local backend database")
            .set_importance_if_current(
                repo,
                *number,
                score,
                &now,
                expected_hash.as_deref(),
                expected_method.as_deref(),
            ) {
            Ok(true) => updated += 1,
            Ok(false) => {}
            Err(e) => tracing::warn!("重要性条件落库失败 {repo} #{number}: {e}"),
        }
    }
    updated
}

async fn refine_importance_scores(
    llm: Arc<pr_desk_rs::reviewer::LlmSettings>,
    candidates: Vec<(
        (String, i64),
        pr_desk_rs::importance::ImportanceCandidate,
        ImportanceExpectation,
    )>,
) -> HashMap<(String, i64), ConditionalImportance> {
    let mut pending = VecDeque::from(candidates);
    let mut running = tokio::task::JoinSet::new();
    let mut out = HashMap::new();
    loop {
        while running.len() < 4 {
            let Some((key, candidate, expectation)) = pending.pop_front() else {
                break;
            };
            let llm = llm.clone();
            running.spawn(async move {
                let score = match pr_desk_rs::importance_llm::refine_importance(&llm, &candidate)
                    .await
                {
                    Ok(score) => score,
                    Err(e) => {
                        tracing::warn!("LLM 重要性校准失败 {}/#{}，回退规则分: {e}", key.0, key.1);
                        let mut fallback = candidate.score;
                        fallback.method = format!("llm_failed:{}", llm.model);
                        fallback
                    }
                };
                (key, score, expectation)
            });
        }
        let Some(result) = running.join_next().await else {
            break;
        };
        if let Ok((key, score, expectation)) = result {
            out.insert(key, (score, expectation));
        }
    }
    out
}

async fn refresh_importance_for_keys(
    gh: &github::GitHub,
    app: &Arc<Mutex<App>>,
    msg_tx: &mpsc::Sender<Msg>,
    scope: &WorkScope,
    keys: Vec<(String, i64)>,
) {
    if keys.is_empty() {
        return;
    }
    let llm = {
        let Some(a) = lock_for_scope(app, scope) else {
            return;
        };
        LlmSettings::from_config(&a.cfg)
    };
    match gh.fetch_importance_scores(&keys).await {
        Ok(candidates) => {
            let cache = importance_cache_states(app, scope, &keys);
            let now = chrono::Utc::now();
            let model = llm.as_ref().map(|llm| llm.model.as_str());
            let mut baseline = HashMap::new();
            let mut refine = Vec::new();
            for (key, candidate) in candidates {
                let cached = cache.get(&key);
                let old_expectation = cache_expectation(cached);
                let needs_baseline = !reuse_importance(&candidate, cached, model, now);
                if needs_baseline {
                    baseline.insert(
                        key.clone(),
                        (candidate.score.clone(), old_expectation.clone()),
                    );
                }
                if let Some(model) = model
                    && should_refine_importance(&candidate, cached, model, now)
                {
                    let expectation = if needs_baseline {
                        (
                            Some(candidate.score.input_hash.clone()),
                            Some(candidate.score.method.clone()),
                        )
                    } else {
                        old_expectation
                    };
                    refine.push((key, candidate, expectation));
                }
            }
            if store_conditional_importance(app, scope, &baseline) > 0 {
                reload_rows_scoped(app, msg_tx, scope);
            }
            if let Some(llm) = llm {
                let refined = refine_importance_scores(Arc::new(llm), refine).await;
                if store_conditional_importance(app, scope, &refined) > 0 {
                    reload_rows_scoped(app, msg_tx, scope);
                }
            }
            let reopen = {
                let Some(a) = lock_for_scope(app, scope) else {
                    return;
                };
                keys.iter().any(|(repo, number)| {
                    a.selected
                        .as_ref()
                        .is_some_and(|(r, n)| r == repo && *n == *number)
                })
            };
            if reopen {
                send_scoped(msg_tx, app, scope, Msg::ReopenPanel);
            }
        }
        Err(e) => tracing::warn!("批量计算 PR 重要性失败（保留旧结果）: {e}"),
    }
}

async fn refresh_importance(
    gh: &github::GitHub,
    app: &Arc<Mutex<App>>,
    msg_tx: &mpsc::Sender<Msg>,
    scope: &WorkScope,
) {
    let keys = {
        let Some(a) = lock_for_scope(app, scope) else {
            return;
        };
        match a
            .db
            .as_ref()
            .expect("local backend database")
            .list_prs(list_sources(&a.cfg))
        {
            Ok(rows) => rows
                .iter()
                .map(|row| {
                    (
                        row["repo"].as_str().unwrap_or("").to_string(),
                        row["number"].as_i64().unwrap_or(0),
                    )
                })
                .collect(),
            Err(e) => {
                tracing::warn!("列出 PR 键失败，跳过重要性刷新: {e}");
                return;
            }
        }
    };
    refresh_importance_for_keys(gh, app, msg_tx, scope, keys).await;
}

#[derive(Default, Debug, PartialEq, Eq)]
struct AssignedImportSummary {
    inserted: usize,
    existing: usize,
    tombstoned: usize,
    failed: usize,
}

fn import_assigned_prs_scoped(
    app: &Arc<Mutex<App>>,
    prs: &[Value],
    scope: &WorkScope,
) -> Option<(AssignedImportSummary, Vec<(String, i64)>)> {
    let a = lock_for_scope(app, scope)?;
    let mut summary = AssignedImportSummary::default();
    let mut new_keys = Vec::new();
    for pr in prs {
        let repo = pr["repo"].as_str().unwrap_or("");
        let number = pr["number"].as_i64().unwrap_or(0);
        match a
            .db
            .as_ref()
            .expect("local backend database")
            .insert_pr_from_inbox(pr)
        {
            Ok(db::InsertPrOutcome::Inserted) => {
                summary.inserted += 1;
                new_keys.push((repo.to_string(), number));
            }
            Ok(db::InsertPrOutcome::AlreadyExists) => summary.existing += 1,
            Ok(db::InsertPrOutcome::Tombstoned) => summary.tombstoned += 1,
            Err(error) => {
                summary.failed += 1;
                tracing::warn!("Assigned PR 入库失败 {repo} #{number}: {error}");
            }
        }
    }
    Some((summary, new_keys))
}

async fn sync_assigned_prs(
    gh: &github::GitHub,
    app: &Arc<Mutex<App>>,
    msg_tx: &mpsc::Sender<Msg>,
    cmd_tx: &UnboundedSender<Cmd>,
    scope: &WorkScope,
) {
    let lang = lang_of(app);
    send_scoped(
        msg_tx,
        app,
        scope,
        Msg::Status(tr(&lang, "assigned_syncing").into()),
    );
    match gh.fetch_assigned_prs().await {
        Ok(prs) => {
            let found = prs.len();
            let Some((summary, new_keys)) = import_assigned_prs_scoped(app, &prs, scope) else {
                return;
            };
            reload_rows_scoped(app, msg_tx, scope);
            for (repo, number) in &new_keys {
                let _ = cmd_tx.send(Cmd::FetchPrMeta {
                    repo: repo.clone(),
                    number: *number,
                });
            }
            if !new_keys.is_empty() {
                let _ = cmd_tx.send(Cmd::QueueAutoReviews {
                    profile: scope.profile.clone(),
                    generation: scope.generation,
                    keys: new_keys,
                });
            }
            send_scoped(
                msg_tx,
                app,
                scope,
                Msg::Status(trf(
                    &lang,
                    "assigned_sync_done",
                    &[
                        &found.to_string(),
                        &summary.inserted.to_string(),
                        &summary.existing.to_string(),
                        &summary.tombstoned.to_string(),
                        &summary.failed.to_string(),
                    ],
                )),
            );
        }
        Err(error) => {
            send_scoped(
                msg_tx,
                app,
                scope,
                Msg::Status(trf(&lang, "assigned_sync_failed", &[&error.to_string()])),
            );
        }
    }
}

fn finish_assigned_sync(app: &Arc<Mutex<App>>, msg_tx: &mpsc::Sender<Msg>, scope: &WorkScope) {
    let Some(mut a) = lock_for_scope(app, scope) else {
        return;
    };
    a.assigned_sync_inflight = false;
    send(msg_tx, Msg::StatusBarRefresh);
}

/// 并发刷新在库 PR 的 GitHub 元数据。assignees 总是整体覆盖；只有本地模式回写终态，
/// sync 模式的工作流状态仍以服务器为准。
async fn refresh_pr_metadata(
    gh: &github::GitHub,
    app: &Arc<Mutex<App>>,
    msg_tx: &mpsc::Sender<Msg>,
    scope: &WorkScope,
    update_status: bool,
) {
    let keys = {
        let Some(a) = lock_for_scope(app, scope) else {
            return;
        };
        match a
            .db
            .as_ref()
            .expect("local backend database")
            .list_pr_keys()
        {
            Ok(k) => k,
            Err(e) => {
                tracing::warn!("列出 PR 键失败，跳过 GitHub 元数据刷新: {e}");
                Vec::new()
            }
        }
    };
    let mut set = tokio::task::JoinSet::new();
    for (repo, number) in keys {
        let g = gh.clone();
        set.spawn(async move {
            let meta = g.fetch_pr_meta(&repo, number).await;
            (repo, number, meta)
        });
    }
    while let Some(Ok((repo, number, res))) = set.join_next().await {
        match res {
            Ok(meta) => {
                let assignees = github::assignee_logins(&meta);
                let gh_state = update_status.then(|| {
                    if meta["merged_at"].is_null() {
                        meta["state"].as_str().unwrap_or("open").to_string()
                    } else {
                        "merged".to_string()
                    }
                });
                if let Some(a) = lock_for_scope(app, scope) {
                    if let Err(e) =
                        a.db.as_ref()
                            .expect("local backend database")
                            .set_pr_assignees(&repo, number, &assignees)
                    {
                        tracing::warn!("回写 PR 指派人失败 {repo} #{number}: {e}");
                    }
                    if let Some(gh_state) = gh_state
                        && (gh_state == "merged" || gh_state == "closed")
                    {
                        let _ = a.db.as_ref().expect("local backend database").conn().execute(
                            "UPDATE prs SET status=?1 WHERE repo=?2 AND number=?3 AND status NOT IN ('merged','closed')",
                            rusqlite::params![gh_state, repo, number],
                        );
                    }
                }
            }
            Err(e) => {
                tracing::debug!("刷新 PR 元数据失败 {repo} #{number}: {e}");
            }
        }
    }
    reload_rows_scoped(app, msg_tx, scope);
}

/// 本地模式刷新：本地库是手动策展的（只有 Inbox「+ 预评审」加入的 PR），
/// 不从 GitHub 自动拉任何 PR 列表——这里只刷新在库行的 GitHub 状态 + 通知收件箱。
/// sync 启用时不走这条路——列表以服务器插件数据库为准。
async fn refresh_from_github(
    gh: &github::GitHub,
    app: &Arc<Mutex<App>>,
    msg_tx: &mpsc::Sender<Msg>,
    scope: &WorkScope,
) {
    fetch_inbox_scoped(gh, app, msg_tx, scope).await;
    let sync_enabled = {
        let Some(a) = lock_for_scope(app, scope) else {
            return;
        };
        a.cfg.active_sync().is_some()
    };
    if !sync_enabled {
        let cached = {
            let Some(a) = lock_for_scope(app, scope) else {
                return;
            };
            match a
                .db
                .as_ref()
                .expect("local backend database")
                .list_diff_cache()
            {
                Ok(c) => c,
                Err(e) => {
                    tracing::warn!("读取 diff 缓存列表失败: {e}");
                    Vec::new()
                }
            }
        };
        let sums: Vec<(String, i64, String, i64, i64)> = cached
            .iter()
            .map(|(repo, number, head_sha, diff)| {
                let stats = diffview::diff_stats(diff);
                (
                    repo.clone(),
                    *number,
                    head_sha.clone(),
                    stats.adds as i64,
                    stats.dels as i64,
                )
            })
            .collect();
        if let Some(a) = lock_for_scope(app, scope) {
            for (repo, number, head_sha, adds, dels) in sums {
                let _ =
                    a.db.as_ref()
                        .expect("local backend database")
                        .fill_diff_sums_if_empty(&repo, number, &head_sha, adds, dels);
            }
        }
        refresh_pr_metadata(gh, app, msg_tx, scope, true).await;
        let authors = {
            let Some(a) = lock_for_scope(app, scope) else {
                return;
            };
            match a
                .db
                .as_ref()
                .expect("local backend database")
                .list_authors()
            {
                Ok(v) => v,
                Err(e) => {
                    tracing::warn!("列出作者失败，跳过组织关系刷新: {e}");
                    Vec::new()
                }
            }
        };
        let mut set = tokio::task::JoinSet::new();
        for author in authors {
            let g = gh.clone();
            set.spawn(async move {
                let orgs = g.fetch_user_orgs(&author).await;
                (author, orgs)
            });
        }
        while let Some(Ok((author, res))) = set.join_next().await {
            match res {
                Ok(orgs) => {
                    if let Some(a) = lock_for_scope(app, scope) {
                        let _ =
                            a.db.as_ref()
                                .expect("local backend database")
                                .set_author_orgs(&author, &orgs);
                    }
                }
                Err(e) => tracing::debug!("拉取作者组织失败 {author}: {e}"),
            }
        }
    }
    refresh_importance(gh, app, msg_tx, scope).await;
    reload_rows_scoped(app, msg_tx, scope);
}

#[derive(Default)]
struct SyncFlight {
    id: u64,
    again: bool,
}

static SYNC_FLIGHTS: std::sync::OnceLock<Mutex<HashMap<(String, String), SyncFlight>>> =
    std::sync::OnceLock::new();
static NEXT_SYNC_FLIGHT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

#[derive(Default)]
struct AcceptedPush {
    replay: Vec<(i64, Value)>,
    remove: Vec<i64>,
    rewrite: Vec<(i64, Value)>,
}

fn accepted_push_snapshot(outbox: &[(i64, Value)], response: &Value) -> AcceptedPush {
    let mut result = AcceptedPush::default();
    for (id, payload) in outbox {
        let repo = payload["repo"].as_str().unwrap_or("");
        let number = payload["number"].as_i64().unwrap_or(0);
        let applied: HashSet<&str> = response["applied"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|item| {
                item["repo"].as_str() == Some(repo) && item["number"].as_i64() == Some(number)
            })
            .filter_map(|item| item["fields"].as_array())
            .flatten()
            .filter_map(Value::as_str)
            .collect();
        let conflicts: HashSet<&str> = response["conflicts"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|item| {
                item["repo"].as_str() == Some(repo) && item["number"].as_i64() == Some(number)
            })
            .filter_map(|item| item["server_values"].as_object())
            .flat_map(|values| values.keys().map(String::as_str))
            .collect();
        let Some(object) = payload.as_object() else {
            continue;
        };
        let mut replay = serde_json::json!({"repo": repo, "number": number});
        let mut remaining = object.clone();
        let mut field_count = 0;
        let mut accepted_count = 0;
        let mut replay_count = 0;
        for field in object.keys().filter(|field| {
            field.as_str() != "repo"
                && field.as_str() != "number"
                && field.as_str() != "client_updated_at"
        }) {
            field_count += 1;
            if conflicts.contains(field.as_str()) {
                accepted_count += 1;
                remaining.remove(field);
            } else if applied.contains(field.as_str()) {
                accepted_count += 1;
                replay_count += 1;
                replay[field] = payload[field].clone();
                remaining.remove(field);
            }
        }
        if replay_count > 0 {
            result.replay.push((*id, replay));
        }
        if accepted_count == field_count && field_count > 0 {
            result.remove.push(*id);
        } else if accepted_count > 0 {
            result.rewrite.push((*id, Value::Object(remaining)));
        }
    }
    result
}

#[cfg(test)]
static SYNC_COMMIT_TEST_HOOK: std::sync::OnceLock<Box<dyn Fn(&WorkScope) + Send + Sync>> =
    std::sync::OnceLock::new();

// pending 持有 DB guard，因此不能在这里等待 App：与 App -> DB 路径会相互死锁。
// 忙时放弃响应并回滚，未确认的 outbox/游标留给下一次同步重试。
fn commit_sync_response<T>(
    app: &Arc<Mutex<App>>,
    scope: &WorkScope,
    pending: db::PendingSyncResponse<'_, T>,
) -> anyhow::Result<Option<T>> {
    let a = match app.try_lock() {
        Ok(a) => a,
        Err(std::sync::TryLockError::Poisoned(e)) => e.into_inner(),
        Err(std::sync::TryLockError::WouldBlock) => return Ok(None),
    };
    if !scope_matches(&a, scope) {
        return Ok(None);
    }
    let _commit = SYNC_RESPONSE_COMMIT
        .read()
        .unwrap_or_else(|e| e.into_inner());
    drop(a);
    #[cfg(test)]
    if let Some(hook) = SYNC_COMMIT_TEST_HOOK.get() {
        hook(scope);
    }
    Ok(Some(pending.commit()?))
}

async fn do_sync_once(
    app: &Arc<Mutex<App>>,
    sync_client: &sync::SyncClient,
    scope: &WorkScope,
) -> anyhow::Result<Option<(sync::PullSummary, sync::PushSummary, Vec<(String, i64)>)>> {
    let db = {
        let Some(a) = lock_for_scope(app, scope) else {
            return Ok(None);
        };
        a.db.clone().expect("local backend database")
    };
    db.claim_unscoped_pending(&scope.endpoint)?;
    let since = db.get_cursor_scoped(&scope.endpoint, SYNC_GENERATION)?;
    let outbox = db.outbox_drain_for_sync(&scope.endpoint)?;
    let reviews_new = db.unpushed_reviews_for_sync(&scope.endpoint)?;
    let (updates, _) = sync::merge_outbox(&outbox);
    let mut pushed = sync::PushSummary::default();
    let mut accepted = Vec::new();
    if !updates.is_empty() || !reviews_new.is_empty() {
        let review_keys: Vec<(String, i64, String, String, String, Option<String>)> = reviews_new
            .iter()
            .map(|review| {
                (
                    review["repo"].as_str().unwrap_or("").to_string(),
                    review["number"].as_i64().unwrap_or(0),
                    review["head_sha"].as_str().unwrap_or("").to_string(),
                    review["input_hash"].as_str().unwrap_or("").to_string(),
                    review["reviewed_at"].as_str().unwrap_or("").to_string(),
                    review["summary"].as_str().map(str::to_string),
                )
            })
            .collect();
        let response = sync_client.push_body(updates, reviews_new).await?;
        if lock_for_scope(app, scope).is_none() {
            return Ok(None);
        }
        let acknowledgements = accepted_push_snapshot(&outbox, &response);
        accepted = acknowledgements.replay;
        let pending = db.begin_sync_push_response(
            &scope.endpoint,
            &response,
            &review_keys,
            &acknowledgements.remove,
            &acknowledgements.rewrite,
        )?;
        let Some(summary) = commit_sync_response(app, scope, pending)? else {
            return Ok(None);
        };
        pushed = summary;
    }

    let body = sync_client.pull_body(since).await?;
    if lock_for_scope(app, scope).is_none() {
        return Ok(None);
    }
    let pending =
        db.begin_sync_pull_response(&scope.endpoint, SYNC_GENERATION, &body, &accepted)?;
    let Some(pulled) = commit_sync_response(app, scope, pending)? else {
        return Ok(None);
    };
    let auto_review_keys = pulled.new_pr_keys.clone();
    Ok(Some((pulled, pushed, auto_review_keys)))
}

/// 同一 profile+endpoint 的同步在飞去重；代际变化只合并一次最新补跑。
pub async fn do_sync(
    app: &Arc<Mutex<App>>,
    sync_client: &sync::SyncClient,
    msg_tx: &mpsc::Sender<Msg>,
    cmd_tx: &UnboundedSender<Cmd>,
    for_profile: &str,
) {
    if !sync_client.enabled() {
        return;
    }
    let mut first = true;
    loop {
        let (scope, cfg) = {
            let mut a = app.lock_recover();
            refresh_generation(&mut a);
            if a.cfg.active_profile != for_profile {
                return;
            }
            (work_scope(&a), a.cfg.clone())
        };
        let request_id = {
            let flights = SYNC_FLIGHTS.get_or_init(|| Mutex::new(HashMap::new()));
            let mut flights = flights.lock_recover();
            let key = (scope.profile.clone(), scope.endpoint.clone());
            if let Some(running) = flights.get_mut(&key) {
                running.again = true;
                return;
            }
            let id = NEXT_SYNC_FLIGHT.fetch_add(1, Ordering::Relaxed);
            flights.insert(key, SyncFlight { id, again: false });
            id
        };
        let rebuilt;
        let client = if first {
            sync_client
        } else {
            rebuilt = sync::SyncClient::new(&cfg);
            &rebuilt
        };
        first = false;
        let result = do_sync_once(app, client, &scope).await;
        match result {
            Ok(Some((pulled, pushed, auto_review_keys))) => {
                if !auto_review_keys.is_empty() {
                    let _ = cmd_tx.send(Cmd::QueueAutoReviews {
                        profile: scope.profile.clone(),
                        generation: scope.generation,
                        keys: auto_review_keys,
                    });
                }
                if let Some(a) = lock_for_scope(app, &scope) {
                    sync::mark_synced(&a.last_sync);
                    let lang = a.cfg.language.clone();
                    send(
                        msg_tx,
                        Msg::Status(trf(
                            &lang,
                            "sync_done",
                            &[
                                &pulled.pr_count.to_string(),
                                &pulled.review_count.to_string(),
                                &pulled.todo_count.to_string(),
                                &pushed.applied.to_string(),
                                &pushed.conflicts.to_string(),
                            ],
                        )),
                    );
                }
                reload_rows_scoped(app, msg_tx, &scope);
            }
            Ok(None) => tracing::info!("do_sync: 在途结果因 profile/generation 切换被丢弃"),
            Err(e) => {
                let lang = lang_of(app);
                send_scoped(
                    msg_tx,
                    app,
                    &scope,
                    Msg::Status(trf(&lang, "sync_failed", &[&e.to_string()])),
                );
            }
        }
        let again = {
            let flights = SYNC_FLIGHTS.get_or_init(|| Mutex::new(HashMap::new()));
            let mut flights = flights.lock_recover();
            let key = (scope.profile.clone(), scope.endpoint.clone());
            let Some(running) = flights.get_mut(&key) else {
                return;
            };
            if running.id != request_id {
                return;
            }
            let again = running.again;
            flights.remove(&key);
            again
        };
        if !again {
            return;
        }
    }
}

// ── 详情面板装配（worker 侧）──

pub(crate) struct DetailSnapshot {
    pub panel: PanelData,
    pub row: Value,
    pub diff: Option<String>,
}

pub(crate) fn assemble_detail(
    app: &Arc<Mutex<App>>,
    repo: &str,
    number: i64,
) -> anyhow::Result<Option<DetailSnapshot>> {
    let (db, scope, lang, fallback_row, review_slots) = {
        let mut a = app.lock_recover();
        refresh_generation(&mut a);
        let fallback_row = find_row(&a, repo, number).map(|index| a.rows[index].clone());
        (
            a.db.clone().expect("local backend database"),
            work_scope(&a),
            a.cfg.language.clone(),
            fallback_row,
            a.review_slots.clone(),
        )
    };
    let db::DetailData {
        row,
        review,
        diff,
        agent,
        findings,
        decisions,
    } = db.detail_data(repo, number)?;
    let row = row.or(fallback_row).unwrap_or(Value::Null);
    let (running, review_log) = {
        let slots = review_slots.lock_recover();
        let running = slots.is_running(&scope.profile, repo, number);
        let log = running
            .then(|| slots.progress(&scope.profile, repo, number))
            .unwrap_or_default();
        (running, log)
    };
    let agent_review = agent_review_props(
        agent.as_ref(),
        &findings,
        &decisions,
        row["head_sha"].as_str().unwrap_or(""),
    );
    let head_sha = row["head_sha"].as_str().unwrap_or("").to_string();
    let (convo_json, checks_json) = drawer_extras_json(&row);
    let convo =
        plain_convo_entries(&serde_json::from_str::<Vec<Value>>(&convo_json).unwrap_or_default());
    let files_json = match &diff {
        Some(d) => {
            let json = files_json_from_diff(d);
            if let Ok(files) = serde_json::from_str::<Vec<Value>>(&json) {
                let (adds, dels) = files.iter().fold((0i64, 0i64), |(a, dd), f| {
                    (
                        a + f["adds"].as_i64().unwrap_or(0),
                        dd + f["dels"].as_i64().unwrap_or(0),
                    )
                });
                db.set_diff_sums_for_head(repo, number, &head_sha, adds, dels, false)?;
            }
            json
        }
        None => "[]".into(),
    };
    let status = row["status"].as_str().unwrap_or("pending");
    let state = if matches!(status, "merged" | "closed") {
        status
    } else {
        "open"
    };
    let ci_current = row["ci_head_sha"]
        .as_str()
        .is_some_and(|sha| !sha.is_empty() && Some(sha) == row["head_sha"].as_str());
    let review_progress = if running {
        review_log
            .last()
            .cloned()
            .unwrap_or_else(|| tr(&lang, "review_running").into())
    } else {
        String::new()
    };
    if lock_for_scope(app, &scope).is_none() {
        return Ok(None);
    }
    Ok(Some(DetailSnapshot {
        panel: PanelData {
            repo: repo.to_string(),
            number,
            title: match row["title"].as_str().filter(|title| !title.is_empty()) {
                Some(title) => title.to_string(),
                None => format!("{repo} #{number}"),
            },
            author: row["author"].as_str().unwrap_or("").to_string(),
            state: state.to_string(),
            ci: if ci_current {
                row["ci_status"].as_str().unwrap_or("").to_string()
            } else {
                String::new()
            },
            updated: rel_time(row["updated_at"].as_str().unwrap_or("")),
            priority: row["priority"].as_i64().unwrap_or(0) as i32,
            pinned: row["pinned"].as_i64() == Some(1),
            on_board: row["on_board"].as_i64() == Some(1),
            convo,
            checks_json,
            files_json,
            importance: importance_props(Some(&row), &lang),
            review: review_props(review.as_ref(), &lang),
            agent_review,
            review_status: if running {
                "running".into()
            } else {
                String::new()
            },
            review_progress,
            review_log,
            head_sha,
        },
        row,
        diff,
    }))
}

/// 打开详情面板（worker 侧，Cmd::OpenDrawer 的处理体）：
/// 全部 DB 读写 + diff 解析在这里完成，UI 线程只负责把回送的 Msg 落地。
/// 选中态（a.selected）由调用方先行设置（UI 点行时立即落地，
/// 后续 Panel/DiffParsed 的身份守卫以此为准）。
fn open_drawer_work(
    app: &Arc<Mutex<App>>,
    msg_tx: &mpsc::Sender<Msg>,
    cmd_tx: &UnboundedSender<Cmd>,
    repo: String,
    number: i64,
    refetch: bool,
) {
    let snapshot = match assemble_detail(app, &repo, number) {
        Ok(Some(snapshot)) => snapshot,
        Ok(None) => return,
        Err(error) => {
            tracing::warn!("装配 PR 详情失败 {repo} #{number}: {error}");
            send(&msg_tx, Msg::Status(error.to_string()));
            return;
        }
    };
    let DetailSnapshot { panel, row, diff } = snapshot;
    let head_sha = panel.head_sha.clone();
    let running = panel.review_status == "running";
    let review_progress = panel.review_progress.clone();
    let review_log = panel.review_log.clone();
    let diff_cached = diff;
    // 会话作者头像预取：UI 装盒时读的是磁盘缓存（miss → 字母降级），这里后台补齐；
    // 有实际新拉取才发 ConvoAvatars 让 UI 原地回填（模式照抄 reload_rows 尾部的头像预取：
    // 必须 GitHub::new 标准客户端——自建裸 reqwest 在 worker 会挂死）。spawn 而非 inline
    // await：open_drawer_work 跑在命令循环里，网络 await 会堵住后续命令（延迟事故的教训）
    let convo_authors: Vec<String> = {
        let mut v: Vec<String> = panel
            .convo
            .iter()
            .map(|e| e.author.clone())
            .filter(|a| !a.is_empty())
            .collect();
        v.sort();
        v.dedup();
        v
    };
    if !convo_authors.is_empty() {
        let app2 = app.clone();
        let msg_tx2 = msg_tx.clone();
        let identity = task_identity(app, &repo, number);
        let repo2 = repo.clone();
        tokio::spawn(async move {
            let (token, proxy) = {
                let Some(a) = lock_for_task(&app2, &identity) else {
                    return;
                };
                (a.cfg.token(), a.cfg.proxy.clone())
            };
            let Ok(gh) = github::GitHub::new(token, &proxy) else {
                return;
            };
            if avatars::prefetch(&gh, convo_authors).await > 0 {
                send_task(
                    &msg_tx2,
                    &app2,
                    &identity,
                    Msg::ConvoAvatars {
                        repo: repo2,
                        number,
                    },
                );
            }
        });
    }
    send(msg_tx, Msg::Panel(Box::new(panel)));

    if running {
        send(
            msg_tx,
            Msg::ReviewProgress {
                repo: repo.clone(),
                number,
                text: review_progress,
                log: review_log,
            },
        );
    }

    // diff 解析在 worker 完成（大 PR 几万行逐行解析不占 UI 线程），
    // DiffParsed 带身份：面板已切走时 apply 丢弃上屏（缓存可用）
    match diff_cached {
        Some(d) => {
            let files = parse_diff(&d);
            send(
                msg_tx,
                Msg::DiffParsed {
                    repo: repo.clone(),
                    number,
                    head_sha,
                    files,
                },
            );
        }
        None => {
            let _ = cmd_tx.send(Cmd::FetchDiff {
                repo: repo.clone(),
                number,
            });
        }
    }

    // 行数据残缺（Inbox「+ 预评审」入库只带 title/url）：后台补齐 author/head_sha，
    // 成功后 worker 发 Msg::ReopenPanel 重新装载面板。
    // 注意：元数据补齐入口只以 author 判定残缺，避免 FetchPrMeta → ReopenPanel →
    // OpenDrawer 反复补拉；head_sha 的缓存代际由 FetchDiff/FetchPrLive 分别维护。
    let damaged = row["author"].as_str().unwrap_or("").is_empty();
    if refetch && damaged {
        let _ = cmd_tx.send(Cmd::FetchPrMeta {
            repo: repo.clone(),
            number,
        });
    }

    // 面板先显示缓存（可能陈旧）；后台实时拉取最新状态，回来后覆盖面板与列表行。
    // ReopenPanel 重开时 refetch=false，不再重复派发。
    if refetch {
        let _ = cmd_tx.send(Cmd::FetchPrLive {
            repo,
            number,
            parts: PART_CHECKS,
        });
    }
}

pub(crate) async fn prepare_kimi_context(
    app: &Arc<Mutex<App>>,
    key: crate::kimi_terminal::KimiKey,
) -> anyhow::Result<crate::kimi_terminal::PrContext> {
    prepare_kimi_context_with_pending(app, key, |_| {})
        .await
        .map(|prepared| prepared.context)
}

async fn prepare_kimi_context_with_pending(
    app: &Arc<Mutex<App>>,
    key: crate::kimi_terminal::KimiKey,
    on_pending: impl FnOnce(crate::kimi_terminal::PreparedKimiContext) + Send,
) -> anyhow::Result<crate::kimi_terminal::PreparedKimiContext> {
    let identity = task_identity(app, &key.repo, key.number);
    let cfg = app.lock_recover().cfg.clone();
    anyhow::ensure!(
        key.profile == identity.scope.profile,
        "Kimi profile is no longer active"
    );
    let expected_root = crate::kimi_terminal::KimiKey::new(
        key.profile.clone(),
        key.repo.clone(),
        key.number,
        key.request_id,
        &cfg.kimi_workspace_root_path(),
    )
    .workspace_root;
    anyhow::ensure!(
        key.workspace_root == expected_root,
        "Kimi workspace is no longer active"
    );
    let agent_session_id = lock_for_task(app, &identity)
        .and_then(|a| {
            a.db.as_ref()
                .expect("local backend database")
                .load_agent_review(&key.repo, key.number)
                .ok()
                .flatten()
        })
        .and_then(|review| review["session_id"].as_str().map(str::to_string));
    let gh = github::GitHub::new(cfg.token(), &cfg.proxy)?;
    let cancel = register_cancel(app, &identity.scope);
    let stable =
        fetch_stable_pr_snapshot(&gh, &key.repo, key.number, Some(&cancel), &cfg.language).await?;
    let prepared = build_kimi_context_from_stable(
        &cfg,
        &key.repo,
        key.number,
        stable,
        agent_session_id,
        &cfg.kimi_workspace_root_path(),
        cancel,
        on_pending,
    )
    .await?;
    anyhow::ensure!(
        lock_for_task(app, &identity).is_some(),
        "Kimi context became stale"
    );
    Ok(prepared)
}

async fn build_kimi_context_from_stable(
    cfg: &Config,
    repo: &str,
    number: i64,
    stable: StablePrSnapshot,
    agent_session_id: Option<String>,
    root: &Path,
    cancel: Arc<AtomicBool>,
    on_pending: impl FnOnce(crate::kimi_terminal::PreparedKimiContext) + Send,
) -> anyhow::Result<crate::kimi_terminal::PreparedKimiContext> {
    let context = crate::kimi_terminal::PrContext {
        repo: repo.to_string(),
        number,
        base_repo: stable.meta["base"]["repo"]["full_name"]
            .as_str()
            .unwrap_or(repo)
            .to_string(),
        base_sha: stable.meta["base"]["sha"]
            .as_str()
            .unwrap_or("")
            .to_string(),
        head_sha: stable.head_sha.clone(),
        title: stable.meta["title"].as_str().unwrap_or("").to_string(),
        body: stable.meta["body"].as_str().unwrap_or("").to_string(),
        diff: stable.diff.clone(),
        agent_session_id: agent_session_id.clone(),
        git_ready: false,
    };
    let repository = crate::kimi_terminal::prepare_pending_context_dir(&context, root)?;
    on_pending(crate::kimi_terminal::PreparedKimiContext {
        context,
        repository,
    });
    let snapshot = ocr::build_ocr_git_snapshot(
        cfg,
        repo,
        &stable.meta,
        &stable.diff,
        root,
        &mut |_| {},
        &cfg.language,
        Some(cancel),
    )
    .await?;
    let mut context =
        crate::kimi_terminal::PrContext::from_snapshot(&snapshot, &stable.meta, stable.diff);
    context.agent_session_id = agent_session_id;
    let repository = crate::kimi_terminal::prepare_context_dir(&context, root)?;
    Ok(crate::kimi_terminal::PreparedKimiContext {
        context,
        repository,
    })
}

// ── 应用更新 ──

fn spawn_update_check(
    app: &Arc<Mutex<App>>,
    msg_tx: &mpsc::Sender<Msg>,
    inflight: Arc<AtomicBool>,
    automatic: bool,
) {
    let (proxy, token) = {
        let a = app.lock_recover();
        (a.cfg.proxy.clone(), a.cfg.token())
    };
    let tx = msg_tx.clone();
    tokio::spawn(async move {
        let result = async {
            let client = pr_desk_rs::update::UpdateClient::new(&proxy, token.as_deref())?;
            if automatic {
                client.check_automatic().await
            } else {
                client.check_manual().await.map(Some)
            }
        }
        .await
        .map_err(|error: anyhow::Error| error.to_string());
        inflight.store(false, Ordering::Release);
        send(&tx, Msg::UpdateCheckFinished { automatic, result });
    });
}

fn spawn_update_preparation(
    app: &Arc<Mutex<App>>,
    msg_tx: &mpsc::Sender<Msg>,
    inflight: Arc<AtomicBool>,
    update: pr_desk_rs::update::AvailableUpdate,
) {
    let (proxy, token) = {
        let a = app.lock_recover();
        (a.cfg.proxy.clone(), a.cfg.token())
    };
    let tx = msg_tx.clone();
    tokio::spawn(async move {
        let result = async {
            let client = pr_desk_rs::update::UpdateClient::new(&proxy, token.as_deref())?;
            let download_dir = tempfile::Builder::new()
                .prefix("pr-desk-rs-update-download-")
                .tempdir()?;
            let archive_path = download_dir.path().join("update-archive");
            client.download(&update, &archive_path).await?;
            let prepared = tokio::task::spawn_blocking(move || {
                crate::update_install::prepare_update(archive_path)
            })
            .await??;
            Ok::<crate::update_install::PreparedUpdate, anyhow::Error>(prepared)
        }
        .await
        .map_err(|error: anyhow::Error| error.to_string());
        inflight.store(false, Ordering::Release);
        send(&tx, Msg::UpdatePreparationFinished { result });
    });
}

// ── worker 命令循环 ──

async fn worker(
    app: Arc<Mutex<App>>,
    mut rx: UnboundedReceiver<Cmd>,
    msg_tx: mpsc::Sender<Msg>,
    cmd_tx: UnboundedSender<Cmd>,
    cfg_path: PathBuf,
) {
    let mut active_cfg = app.lock_recover().cfg.clone();

    let (token, proxy) = {
        let cfg = app.lock_recover().cfg.clone();
        (cfg.token(), cfg.proxy.clone())
    };
    let mut gh = match github::GitHub::new(token, &proxy) {
        Ok(g) => Some(g),
        Err(e) => {
            let lang = lang_of(&app);
            send(
                &msg_tx,
                Msg::Status(trf(&lang, "gh_client_init_failed", &[&e.to_string()])),
            );
            None
        }
    };
    // 配额共享句柄交给 App（UI 状态栏读取 X-RateLimit-Remaining）
    if let Some(g) = &gh {
        app.lock_recover().rate_limit = g.rate_limit_handle();
    }
    let mut sync_client = {
        let cfg = app.lock_recover().cfg.clone();
        sync::SyncClient::new(&cfg)
    };
    // 实时刷新节流：同一 PR 同一部分（parts 位标志）的上次拉取时间（120s 内不重复拉）。
    // Arc<Mutex>：网络臂已 spawn 化，在飞任务的节流标记由 task 与命令循环共享
    //（spawn 时乐观标记防在飞重入，失败由 task 移除标记——失败不吃满惩罚窗口）
    let live_fetched: Arc<Mutex<HashMap<(String, u64, String, i64, u8), std::time::Instant>>> =
        Default::default();
    // 元数据补齐节流：profile + generation + 同一行 300s 内最多补一次
    let meta_healed: Arc<Mutex<HashMap<(String, u64, String, i64), std::time::Instant>>> =
        Default::default();
    let update_check_inflight = Arc::new(AtomicBool::new(false));
    let update_preparation_inflight = Arc::new(AtomicBool::new(false));
    let mut auto_reviews = AutoReviewQueue::default();
    let mut agent_running = AgentRunning::new();
    if let Err(error) = app
        .lock_recover()
        .db
        .as_ref()
        .expect("local backend database")
        .recover_agent_runs(&[])
    {
        tracing::warn!("恢复 agent 队列失败: {error}");
    }
    if let Some(needs_you) = load_needs_you_rows(&app) {
        send(&msg_tx, Msg::NeedsYouLoaded(needs_you));
    }
    pump_agent_reviews(&app, &msg_tx, &cmd_tx, &mut agent_running);

    // unbounded channel + recv().await：不在 tokio 工作线程上做 std 阻塞 recv；
    // 所有发送端 drop（UI 退出）或收到 Shutdown 时循环退出——进程不再做僵尸
    while let Some(cmd) = rx.recv().await {
        refresh_generation(&mut app.lock_recover());
        let lang = lang_of(&app);
        match cmd {
            Cmd::Shutdown => break,
            Cmd::CheckForUpdate { automatic } => {
                if update_check_inflight.swap(true, Ordering::AcqRel) {
                    continue;
                }
                spawn_update_check(&app, &msg_tx, update_check_inflight.clone(), automatic);
            }
            Cmd::PrepareUpdate { update } => {
                if update_preparation_inflight.swap(true, Ordering::AcqRel) {
                    continue;
                }
                spawn_update_preparation(
                    &app,
                    &msg_tx,
                    update_preparation_inflight.clone(),
                    update,
                );
            }
            Cmd::RefreshGithub => {
                // 先把本地库现有内容装进列表（本地模式手动策展的 PR 启动/刷新时立刻可见，
                // 不能等网络；sync 模式下这是 sync_pull 前的缓存快照）——本地操作，留在循环内
                reload_rows(&app, &msg_tx);
                // 网络部分 spawn：直连 GitHub 不稳（30s 超时），内联 await 会把后面的
                // OpenDrawer（行点击）堵在队列里秒级延迟。连点去重标志 gh_refreshing 在
                // UI 回调置位、这里复位——在途期间重复命令在 UI 侧已被拒，spawn 不改变语义。
                let scope = work_scope(&app.lock_recover());
                let finish_scope = scope.clone();
                let finish = move |app: &Arc<Mutex<App>>, tx: &mpsc::Sender<Msg>| {
                    let Some(mut a) = lock_for_scope(app, &finish_scope) else {
                        return;
                    };
                    a.gh_refreshing = false;
                    let open_count = a
                        .rows
                        .iter()
                        .filter(|row| {
                            !matches!(row["status"].as_str(), Some("merged") | Some("closed"))
                        })
                        .count();
                    drop(a);
                    send_scoped(tx, app, &finish_scope, Msg::RefreshDone(open_count));
                };
                if let Some(g) = gh.clone() {
                    let sc = sync_client.clone();
                    let app2 = app.clone();
                    let tx = msg_tx.clone();
                    let cmd2 = cmd_tx.clone();
                    tokio::spawn(async move {
                        if sc.enabled() {
                            // sync 模式：列表来自服务器插件数据库（sync_pull）+ 手动预评审，
                            // 不再把配置仓库的全部 open PR 灌进列表库；通知仍从 GitHub 拉
                            fetch_inbox_scoped(&g, &app2, &tx, &scope).await;
                            do_sync(&app2, &sc, &tx, &cmd2, &scope.profile).await;
                            refresh_importance(&g, &app2, &tx, &scope).await;
                            refresh_pr_metadata(&g, &app2, &tx, &scope, false).await;
                        } else {
                            refresh_from_github(&g, &app2, &tx, &scope).await;
                            fetch_inbox_scoped(&g, &app2, &tx, &scope).await;
                        }
                        poll_agent_watchers(&app2, &g, &tx, &scope).await;
                        // 收尾：复位连点去重标志 + 停顶栏转圈 + 状态栏报结果（open PR 数）
                        finish(&app2, &tx);
                    });
                } else {
                    finish(&app, &msg_tx);
                }
            }
            Cmd::Sync => {
                // 同 RefreshGithub：网络部分 spawn，去重标志 sync_inflight 在 UI 回调置位、
                // task 尾复位。do_sync 不依赖 gh（同步服务器流量），gh 缺失也要跑。
                let scope = work_scope(&app.lock_recover());
                let g = gh.clone();
                let sc = sync_client.clone();
                let app2 = app.clone();
                let tx = msg_tx.clone();
                let cmd2 = cmd_tx.clone();
                tokio::spawn(async move {
                    if let Some(g) = &g {
                        fetch_inbox_scoped(g, &app2, &tx, &scope).await;
                    }
                    do_sync(&app2, &sc, &tx, &cmd2, &scope.profile).await;
                    if let Some(g) = &g {
                        refresh_importance(g, &app2, &tx, &scope).await;
                        poll_agent_watchers(&app2, g, &tx, &scope).await;
                    }
                    if let Some(mut a) = lock_for_scope(&app2, &scope) {
                        a.sync_inflight = false;
                        drop(a);
                        send_scoped(&tx, &app2, &scope, Msg::SyncFinished);
                    }
                });
            }
            Cmd::SyncAssigned => {
                let (scope, has_token) = {
                    let a = app.lock_recover();
                    (work_scope(&a), a.cfg.token().is_some())
                };
                if !has_token {
                    send_scoped(
                        &msg_tx,
                        &app,
                        &scope,
                        Msg::Status(tr(&lang, "assigned_sync_token_required").into()),
                    );
                    finish_assigned_sync(&app, &msg_tx, &scope);
                    continue;
                }
                let Some(g) = gh.clone() else {
                    let detail = tr(&lang, "cfg_unconfigured");
                    send_scoped(
                        &msg_tx,
                        &app,
                        &scope,
                        Msg::Status(trf(&lang, "assigned_sync_failed", &[detail])),
                    );
                    finish_assigned_sync(&app, &msg_tx, &scope);
                    continue;
                };
                let app2 = app.clone();
                let tx = msg_tx.clone();
                let cmd2 = cmd_tx.clone();
                tokio::spawn(async move {
                    sync_assigned_prs(&g, &app2, &tx, &cmd2, &scope).await;
                    finish_assigned_sync(&app2, &tx, &scope);
                });
            }
            Cmd::FetchDiff { repo, number } => {
                let identity = task_identity(&app, &repo, number);
                let (head_sha, cached) = {
                    let Some(a) = lock_for_task(&app, &identity) else {
                        continue;
                    };
                    let head =
                        a.db.as_ref()
                            .expect("local backend database")
                            .pr_head_sha(&repo, number)
                            .ok()
                            .flatten()
                            .unwrap_or_default();
                    let cached =
                        a.db.as_ref()
                            .expect("local backend database")
                            .get_diff_for_head(&repo, number, &head)
                            .ok()
                            .flatten();
                    (head, cached)
                };
                if head_sha.is_empty() {
                    let _ = cmd_tx.send(Cmd::FetchPrMeta { repo, number });
                    continue;
                }
                if let Some(diff) = cached {
                    send_task(
                        &msg_tx,
                        &app,
                        &identity,
                        Msg::DiffParsed {
                            repo,
                            number,
                            head_sha,
                            files: parse_diff(&diff),
                        },
                    );
                    continue;
                }
                if let Some(g) = gh.clone() {
                    let app2 = app.clone();
                    let tx = msg_tx.clone();
                    tokio::spawn(async move {
                        match g.fetch_diff(&repo, number).await {
                            Ok(diff) => {
                                if let Some(a) = lock_for_task(&app2, &identity) {
                                    if let Err(e) =
                                        a.db.as_ref()
                                            .expect("local backend database")
                                            .put_diff_for_head(&repo, number, &head_sha, &diff)
                                    {
                                        tracing::warn!("diff 缓存写入失败 {repo} #{number}: {e}");
                                    }
                                } else {
                                    return;
                                }
                                let files = parse_diff(&diff);
                                send_task(
                                    &tx,
                                    &app2,
                                    &identity,
                                    Msg::DiffParsed {
                                        repo,
                                        number,
                                        head_sha,
                                        files,
                                    },
                                );
                                send_task(&tx, &app2, &identity, Msg::StatusBarRefresh);
                            }
                            Err(e) => {
                                let lang = lang_of(&app2);
                                send_task(
                                    &tx,
                                    &app2,
                                    &identity,
                                    Msg::Status(trf(&lang, "diff_fetch_failed", &[&e.to_string()])),
                                );
                            }
                        }
                    });
                }
            }
            Cmd::FetchInbox => {
                // spawn：通知拉取是纯网络活；InboxRows 是全量替换语义，无需身份守卫
                let g = gh.clone();
                let app2 = app.clone();
                let tx = msg_tx.clone();
                tokio::spawn(async move {
                    if let Some(g) = &g {
                        fetch_inbox(g, &app2, &tx).await;
                    } else {
                        // 客户端初始化失败：也要关掉 UI 的「加载中…」（否则永远转圈）
                        send(&tx, Msg::InboxLoading(false));
                    }
                });
            }
            Cmd::FetchInboxMore => {
                // spawn：去重/追加/页码状态都在 fetch_inbox_more 内部持锁完成
                if let Some(g) = gh.clone() {
                    let app2 = app.clone();
                    let tx = msg_tx.clone();
                    tokio::spawn(async move {
                        fetch_inbox_more(&g, &app2, &tx).await;
                    });
                }
            }
            Cmd::MarkNotifRead(thread_id) => {
                if let Some(g) = gh.clone() {
                    let app2 = app.clone();
                    let tx = msg_tx.clone();
                    tokio::spawn(async move {
                        match g.mark_notification_read(&thread_id).await {
                            Ok(()) => fetch_inbox(&g, &app2, &tx).await,
                            Err(e) => {
                                let lang = lang_of(&app2);
                                send(
                                    &tx,
                                    Msg::Status(trf(&lang, "mark_read_failed", &[&e.to_string()])),
                                );
                            }
                        }
                        send(&tx, Msg::StatusBarRefresh);
                    });
                }
            }
            Cmd::FetchNotifDetail {
                thread_id,
                repo,
                number,
                kind,
            } => {
                let identity = task_identity(&app, &repo, number);
                let g = gh.clone();
                let app2 = app.clone();
                let tx = msg_tx.clone();
                tokio::spawn(async move {
                    let Some(g) = &g else {
                        let lang = lang_of(&app2);
                        send_task(
                            &tx,
                            &app2,
                            &identity,
                            Msg::NotifDetailFailed {
                                thread_id,
                                repo,
                                number,
                                err: tr(&lang, "cfg_unconfigured").into(),
                            },
                        );
                        return;
                    };
                    let convo = match g.fetch_pr_convo(&repo, number).await {
                        Ok(c) => c,
                        Err(e) => {
                            let lang = lang_of(&app2);
                            send_task(
                                &tx,
                                &app2,
                                &identity,
                                Msg::Status(trf(&lang, "convo_fetch_failed", &[&e.to_string()])),
                            );
                            Vec::new()
                        }
                    };
                    let (files, diff) = if kind == "PullRequest" {
                        let files = match g.fetch_pr_files(&repo, number).await {
                            Ok(f) => f,
                            Err(e) => {
                                let lang = lang_of(&app2);
                                send_task(
                                    &tx,
                                    &app2,
                                    &identity,
                                    Msg::Status(trf(
                                        &lang,
                                        "files_fetch_failed",
                                        &[&e.to_string()],
                                    )),
                                );
                                Vec::new()
                            }
                        };
                        let diff = match g.fetch_diff(&repo, number).await {
                            Ok(d) => d,
                            Err(e) => {
                                let lang = lang_of(&app2);
                                send_task(
                                    &tx,
                                    &app2,
                                    &identity,
                                    Msg::Status(trf(&lang, "diff_fetch_failed", &[&e.to_string()])),
                                );
                                String::new()
                            }
                        };
                        (files, diff)
                    } else {
                        (Vec::new(), String::new())
                    };
                    let convo_entries = plain_convo_entries(&convo);
                    let mut authors: Vec<String> = convo_entries
                        .iter()
                        .map(|e| e.author.clone())
                        .filter(|a| !a.is_empty())
                        .collect();
                    authors.sort();
                    authors.dedup();
                    send_task(
                        &tx,
                        &app2,
                        &identity,
                        Msg::NotifDetail {
                            thread_id,
                            repo: repo.clone(),
                            number,
                            convo: convo_entries,
                            files_json: serde_json::to_string(&files)
                                .unwrap_or_else(|_| "[]".into()),
                            diff_files: parse_diff(&diff),
                        },
                    );
                    send_task(&tx, &app2, &identity, Msg::StatusBarRefresh);
                    if !authors.is_empty() && avatars::prefetch(g, authors).await > 0 {
                        send_task(&tx, &app2, &identity, Msg::ConvoAvatars { repo, number });
                    }
                });
            }
            Cmd::OpenDrawer {
                repo,
                number,
                refetch,
            } => {
                open_drawer_work(&app, &msg_tx, &cmd_tx, repo, number, refetch);
            }
            Cmd::CopyReview => {
                // 「复制评审」：get_review SQL + arboard 剪贴板写入都在 worker
                //（Windows 剪贴板打开可能重试阻塞，不占 UI 线程）
                let (sel, review) = {
                    let a = app.lock_recover();
                    let sel = a.selected.clone();
                    let rv = sel.as_ref().and_then(|(repo, number)| {
                        match a
                            .db
                            .as_ref()
                            .expect("local backend database")
                            .get_review(repo, *number)
                        {
                            Ok(r) => r,
                            Err(e) => {
                                tracing::warn!("读取评审失败 {repo} #{number}: {e}");
                                None
                            }
                        }
                    });
                    (sel, rv)
                };
                if let (Some((repo, number)), Some(rv)) = (sel, review) {
                    let md = build_review_markdown(&repo, number, &rv, &lang);
                    match arboard::Clipboard::new().and_then(|mut c| c.set_text(&md)) {
                        Ok(()) => {
                            send(&msg_tx, Msg::Status(tr(&lang, "review_copied").into()));
                        }
                        Err(e) => {
                            send(
                                &msg_tx,
                                Msg::Status(trf(&lang, "review_copy_failed", &[&e.to_string()])),
                            );
                        }
                    }
                }
            }
            Cmd::CopyToProfile { target, keys } => {
                // 跨档案复制：目标库文件本进程未持有，外部占用由 busy_timeout(3s) 兜底。
                // 本地 SQLite 微秒级；源档案列表无需刷新（复制不改源）。
                let copy = {
                    let mut a = app.lock_recover();
                    refresh_generation(&mut a);
                    if target == a.cfg.active_profile {
                        None // UI 名单已排除当前档案，双保险
                    } else {
                        Some((
                            a.db.clone().expect("local backend database"),
                            endpoint_for_profile(&a.cfg, &target),
                            work_scope(&a),
                        ))
                    }
                };
                let result = copy.map(|(src, endpoint, scope)| {
                    let dst_path = profile_db_path(&pr_desk_rs::data_dir(), &target);
                    // 与 SwitchProfile 换库同款：profiles/ 子目录可能尚不存在
                    if let Some(parent) = dst_path.parent() {
                        let _ = std::fs::create_dir_all(parent);
                    }
                    let result = Db::open(&dst_path)
                        .and_then(|dst| Db::copy_prs_to_scoped(&src, &dst, &endpoint, &keys));
                    (scope, result)
                });
                if let Some((scope, r)) = result {
                    match r {
                        Ok((inserted, skipped, n_reviews)) => {
                            let msg = if skipped > 0 {
                                trf(
                                    &lang,
                                    "copy_done_skipped",
                                    &[
                                        &inserted.to_string(),
                                        &target,
                                        &n_reviews.to_string(),
                                        &skipped.to_string(),
                                    ],
                                )
                            } else {
                                trf(
                                    &lang,
                                    "copy_done",
                                    &[&inserted.to_string(), &target, &n_reviews.to_string()],
                                )
                            };
                            send_scoped(&msg_tx, &app, &scope, Msg::Status(msg));
                        }
                        Err(e) => {
                            send_scoped(
                                &msg_tx,
                                &app,
                                &scope,
                                Msg::Status(trf(&lang, "copy_failed", &[&e.to_string()])),
                            );
                        }
                    }
                }
            }
            Cmd::CopyLinks(text) => {
                // 多选「复制链接」：文本在 UI 回调拼好，剪贴板写入在 worker
                //（与 CopyReview 同理：Windows 剪贴板打开可能重试阻塞）
                let n = text.lines().count();
                match arboard::Clipboard::new().and_then(|mut c| c.set_text(&text)) {
                    Ok(()) => {
                        send(
                            &msg_tx,
                            Msg::Status(trf(&lang, "links_copied", &[&n.to_string()])),
                        );
                    }
                    Err(e) => {
                        send(
                            &msg_tx,
                            Msg::Status(trf(&lang, "review_copy_failed", &[&e.to_string()])),
                        );
                    }
                }
            }
            Cmd::LoadReviewPrompt => {
                // 设置页打开时重读自定义评审模板（可能被外部编辑过）；空/缺失 = 默认模板
                let text = std::fs::read_to_string(pr_desk_rs::exe_dir().join("review_prompt.md"))
                    .unwrap_or_default();
                send(&msg_tx, Msg::ReviewPromptLoaded(text));
            }
            Cmd::MarkAllNotifsRead => {
                if let Some(g) = gh.clone() {
                    let app2 = app.clone();
                    let tx = msg_tx.clone();
                    tokio::spawn(async move {
                        match g.mark_all_notifications_read().await {
                            Ok(()) => {
                                let lang = lang_of(&app2);
                                send(&tx, Msg::Status(tr(&lang, "all_marked_read").into()));
                                fetch_inbox(&g, &app2, &tx).await;
                            }
                            Err(e) => {
                                let lang = lang_of(&app2);
                                send(
                                    &tx,
                                    Msg::Status(trf(
                                        &lang,
                                        "mark_all_read_failed",
                                        &[&e.to_string()],
                                    )),
                                );
                            }
                        }
                        send(&tx, Msg::StatusBarRefresh);
                    });
                }
            }
            Cmd::AddNotifReview {
                repo,
                number,
                title,
                url,
            } => {
                let (outcome, scope) = {
                    let a = app.lock_recover();
                    let outcome =
                        a.db.as_ref()
                            .expect("local backend database")
                            .insert_pr_from_inbox(&serde_json::json!({
                                "repo": repo, "number": number, "title": title,
                                "author": "", "url": url, "head_sha": "",
                                "status": "pending", "updated_at": db::now(),
                                "source": "inbox",
                            }));
                    (outcome, work_scope(&a))
                };
                match outcome {
                    Ok(db::InsertPrOutcome::Inserted) => {
                        send(
                            &msg_tx,
                            Msg::Status(trf(&lang, "added_review", &[&repo, &number.to_string()])),
                        );
                        reload_rows(&app, &msg_tx);
                        // 通知只带 title/url：补拉 author/head_sha 等元数据（入库即补齐，不留残缺行）
                        let _ = cmd_tx.send(Cmd::FetchPrMeta {
                            repo: repo.clone(),
                            number,
                        });
                        let _ = cmd_tx.send(Cmd::QueueAutoReviews {
                            profile: scope.profile,
                            generation: scope.generation,
                            keys: vec![(repo.clone(), number)],
                        });
                    }
                    Ok(db::InsertPrOutcome::AlreadyExists) => {
                        send(
                            &msg_tx,
                            Msg::Status(trf(
                                &lang,
                                "already_in_list",
                                &[&repo, &number.to_string()],
                            )),
                        );
                    }
                    Ok(db::InsertPrOutcome::Tombstoned) => {
                        send(
                            &msg_tx,
                            Msg::Status(trf(
                                &lang,
                                "add_blocked_tombstone",
                                &[&repo, &number.to_string()],
                            )),
                        );
                    }
                    Err(e) => {
                        tracing::warn!("Inbox PR 入库失败 {repo} #{number}: {e}");
                        send(
                            &msg_tx,
                            Msg::Status(trf(
                                &lang,
                                "add_review_failed",
                                &[&repo, &number.to_string()],
                            )),
                        );
                    }
                }
                // 重发当前通知行：apply 重新计算「已加入」标记
                let rows = app.lock_recover().inbox.clone();
                send(&msg_tx, Msg::InboxRows(rows));
            }
            cmd @ (Cmd::StartAgentReview { .. } | Cmd::RereviewAgent { .. }) => {
                let (repo, number, is_rereview) = match &cmd {
                    Cmd::StartAgentReview { repo, number } => (repo.clone(), *number, false),
                    Cmd::RereviewAgent { repo, number } => (repo.clone(), *number, true),
                    _ => unreachable!(),
                };
                let (profile, result) = {
                    let a = app.lock_recover();
                    let profile = a.cfg.active_profile.clone();
                    let review =
                        a.db.as_ref()
                            .expect("local backend database")
                            .load_agent_review(&repo, number)
                            .ok()
                            .flatten();
                    let head =
                        a.db.as_ref()
                            .expect("local backend database")
                            .pr_head_sha(&repo, number)
                            .ok()
                            .flatten()
                            .unwrap_or_default();
                    let base = review
                        .as_ref()
                        .and_then(|review| {
                            review["reviewed_base_sha"]
                                .as_str()
                                .or_else(|| review["requested_base_sha"].as_str())
                        })
                        .unwrap_or("");
                    let parent = if is_rereview {
                        review
                            .as_ref()
                            .and_then(|review| review["reviewed_head_sha"].as_str())
                    } else {
                        None
                    };
                    let workspace = review
                        .as_ref()
                        .and_then(|review| review["workspace"].as_str())
                        .unwrap_or("");
                    let result =
                        a.db.as_ref()
                            .expect("local backend database")
                            .enqueue_agent_review(
                                &repo,
                                number,
                                if is_rereview { "rereview" } else { "initial" },
                                base,
                                &head,
                                parent,
                                workspace,
                            );
                    (profile, result)
                };
                match result {
                    Ok(run_id) => {
                        send(
                            &msg_tx,
                            Msg::Status(format!("Kimi 深审已排队：run #{run_id}")),
                        );
                    }
                    Err(error) => {
                        send(&msg_tx, Msg::Status(format!("Kimi 深审排队失败：{error}")));
                    }
                }
                notify_agent_review(&msg_tx, &profile, &repo, number);
            }
            Cmd::CancelAgentRun { repo, number } => {
                let (profile, run_id) = {
                    let a = app.lock_recover();
                    (
                        a.cfg.active_profile.clone(),
                        a.db.as_ref()
                            .expect("local backend database")
                            .load_agent_review(&repo, number)
                            .ok()
                            .flatten()
                            .and_then(|review| review["active_run_id"].as_i64()),
                    )
                };
                if let Some(run_id) = run_id {
                    if let Some(cancel) = agent_running
                        .get(&profile)
                        .and_then(|tasks| tasks.get(&run_id).map(|(_, _, cancel)| cancel))
                    {
                        cancel.store(true, std::sync::atomic::Ordering::Relaxed);
                    }
                    let _ = app
                        .lock_recover()
                        .db
                        .as_ref()
                        .expect("local backend database")
                        .cancel_agent_run(run_id);
                }
                notify_agent_review(&msg_tx, &profile, &repo, number);
            }
            Cmd::AnswerAgentDecision {
                repo,
                number,
                decision_id,
                answer,
                execute,
                scope,
            } => {
                let (expected_profile, generation) = scope
                    .map(|(profile, generation)| (Some(profile), Some(generation)))
                    .unwrap_or((None, None));
                let answered = answer_agent_decision_for_pr(
                    &app,
                    &repo,
                    number,
                    decision_id,
                    &answer,
                    expected_profile.as_deref(),
                    generation,
                );
                if let Some((profile, decision)) = answered {
                    let kind = decision["kind"].as_str().unwrap_or("").to_string();
                    if kind != "clarification" {
                        let decision_id = decision["id"].as_i64().unwrap_or(0);
                        if let Some(gh) = gh.clone() {
                            let tx = msg_tx.clone();
                            let profile2 = profile.clone();
                            let repo2 = repo.clone();
                            tokio::spawn(async move {
                                let text = execute_external_decision(
                                    gh,
                                    profile2.clone(),
                                    decision,
                                    execute,
                                )
                                .await;
                                send(&tx, Msg::Status(text));
                                notify_agent_review(&tx, &profile2, &repo2, number);
                            });
                        } else {
                            let text = if execute {
                                "GitHub 客户端不可用，动作未执行"
                            } else {
                                "用户选择暂不执行"
                            };
                            let _ = app
                                .lock_recover()
                                .db
                                .as_ref()
                                .expect("local backend database")
                                .record_agent_decision_result(decision_id, text, !execute);
                            send(&msg_tx, Msg::Status(text.into()));
                        }
                    }
                    notify_agent_review(&msg_tx, &profile, &repo, number);
                }
            }
            Cmd::AcknowledgeAgentReview { repo, number } => {
                let profile = {
                    let a = app.lock_recover();
                    let _ =
                        a.db.as_ref()
                            .expect("local backend database")
                            .acknowledge_agent_review(&repo, number);
                    a.cfg.active_profile.clone()
                };
                notify_agent_review(&msg_tx, &profile, &repo, number);
            }
            Cmd::SetFindingHumanStatus {
                repo,
                number,
                finding_id,
                status,
                scope,
            } => {
                let (expected_profile, generation) = scope
                    .map(|(profile, generation)| (Some(profile), Some(generation)))
                    .unwrap_or((None, None));
                if let Some(profile) = set_finding_human_status_for_pr(
                    &app,
                    &repo,
                    number,
                    finding_id,
                    &status,
                    expected_profile.as_deref(),
                    generation,
                ) {
                    notify_agent_review(&msg_tx, &profile, &repo, number);
                }
            }
            Cmd::LoadNeedsYou => {
                if let Some(rows) = load_needs_you_rows(&app) {
                    send(&msg_tx, Msg::NeedsYouLoaded(rows));
                }
            }
            Cmd::AgentRunSettled { profile, run_id } => {
                if let Some(tasks) = agent_running.get_mut(&profile) {
                    tasks.remove(&run_id);
                }
                let scope = {
                    let a = app.lock_recover();
                    (a.cfg.active_profile == profile).then(|| work_scope(&a))
                };
                if let Some(scope) = scope {
                    reload_rows_scoped(&app, &msg_tx, &scope);
                }
            }
            Cmd::QueueAutoReviews {
                profile,
                generation,
                keys,
            } => {
                if app.lock_recover().cfg.auto_review_on_insert {
                    auto_reviews.enqueue(profile, generation, keys);
                }
            }
            Cmd::AutoReviewSettled { job, success } => {
                if !success {
                    tracing::warn!("自动预评审失败 {} #{}", job.repo, job.number);
                }
                auto_reviews.settle(job);
            }
            Cmd::ReviewSlotReleased => {}
            Cmd::RunReview { repo, number } => {
                let identity = task_identity(&app, &repo, number);
                let (cfg, slots, profile) = {
                    let a = app.lock_recover();
                    (
                        a.cfg.clone(),
                        a.review_slots.clone(),
                        a.cfg.active_profile.clone(),
                    )
                };
                // LLM 配置缺失：立即提示，不占并发槽
                let Some(llm) = LlmSettings::from_config(&cfg) else {
                    send(&msg_tx, Msg::Status(tr(&lang, "llm_not_configured").into()));
                    continue;
                };
                // 并发槽：同一 PR 重入 / 超额都立即拒绝（槽位由任务内 SlotGuard 释放）
                // 注意：try_acquire 的锁守卫随 let 语句结束即释放，match 臂内可再次加锁
                let acquired = slots.lock_recover().try_acquire(&profile, &repo, number);
                match acquired {
                    Ok(()) => {}
                    Err(SlotError::AlreadyRunning) => {
                        send(
                            &msg_tx,
                            Msg::Status(tr(&lang, "review_already_running").into()),
                        );
                        continue;
                    }
                    Err(SlotError::AtCapacity) => {
                        let cap = slots.lock_recover().capacity.to_string();
                        send(
                            &msg_tx,
                            Msg::Status(trf(&lang, "review_slots_full", &[&cap])),
                        );
                        continue;
                    }
                }
                // 并行评审：spawn 后立即返回，worker 循环继续处理后续命令。
                // 独立客户端的配额由自身跟踪，不回写共享 GitHub 客户端的序号化配额。
                let app2 = app.clone();
                let tx = msg_tx.clone();
                let cmd2 = cmd_tx.clone();
                tokio::spawn(async move {
                    let guard = SlotGuard {
                        slots,
                        profile,
                        repo: repo.clone(),
                        number,
                    };
                    match github::GitHub::new(cfg.token(), &cfg.proxy) {
                        Ok(g) => {
                            run_review_task(&cfg, &llm, &g, &app2, &tx, &identity).await;
                        }
                        Err(e) => {
                            send_task(
                                &tx,
                                &app2,
                                &identity,
                                Msg::ReviewFailed {
                                    repo: repo.clone(),
                                    number,
                                    err: trf(
                                        &cfg.language,
                                        "gh_client_init_failed",
                                        &[&e.to_string()],
                                    ),
                                },
                            );
                        }
                    }
                    drop(guard);
                    let _ = cmd2.send(Cmd::ReviewSlotReleased);
                });
            }
            Cmd::PrepareKimiContext { key, attempt_id } => {
                let identity = task_identity(&app, &key.repo, key.number);
                let tx = msg_tx.clone();
                let app2 = app.clone();
                tokio::spawn(async move {
                    let pending_tx = tx.clone();
                    let pending_app = app2.clone();
                    let pending_identity = identity.clone();
                    let pending_key = key.clone();
                    let result =
                        prepare_kimi_context_with_pending(&app2, key.clone(), move |context| {
                            send_task(
                                &pending_tx,
                                &pending_app,
                                &pending_identity,
                                Msg::KimiContextPending {
                                    key: pending_key,
                                    attempt_id,
                                    context: Box::new(context),
                                },
                            );
                        })
                        .await;
                    match result {
                        Ok(context) => {
                            send_task(
                                &tx,
                                &app2,
                                &identity,
                                Msg::KimiContextReady {
                                    key,
                                    attempt_id,
                                    context: Box::new(context),
                                },
                            );
                        }
                        Err(error) => {
                            send_task(
                                &tx,
                                &app2,
                                &identity,
                                Msg::KimiContextFailed {
                                    key,
                                    attempt_id,
                                    error: error.to_string(),
                                },
                            );
                        }
                    }
                });
            }
            Cmd::FetchModels { base, key } => {
                // 设置页「获取」：拉 OpenAI 兼容端点的模型列表（base/key 是弹窗里正在编辑的值）
                let base = pr_desk_rs::config::normalize_llm_base_url(&base);
                let key = if key.trim().is_empty() {
                    app.lock_recover().cfg.llm_key().unwrap_or_default()
                } else {
                    key.trim().to_string()
                };
                // 模型列表请求同属 LLM 流量：走当前配置的代理（弹窗里的代理可能尚未保存，用已生效值）
                let proxy = app.lock_recover().cfg.proxy.clone();
                let tx = msg_tx.clone();
                let lang2 = lang.clone();
                tokio::spawn(async move {
                    send(&tx, Msg::Status(tr(&lang2, "models_fetching").into()));
                    // 弹窗内联反馈：状态栏被设置弹窗遮罩盖住，拉取进度/失败要落到弹窗里
                    send(&tx, Msg::DialogMsg(tr(&lang2, "models_fetching").into()));
                    let url = format!("{base}/models");
                    let result = async {
                        let resp =
                            pr_desk_rs::http_client(&proxy, std::time::Duration::from_secs(15))?
                                .get(&url)
                                .header("Authorization", format!("Bearer {key}"))
                                .send()
                                .await?;
                        if !resp.status().is_success() {
                            anyhow::bail!("HTTP {}", resp.status());
                        }
                        let v: Value = resp.json().await?;
                        let mut ids: Vec<String> = v["data"]
                            .as_array()
                            .map(|a| {
                                a.iter()
                                    .filter_map(|m| m["id"].as_str().map(|s| s.to_string()))
                                    .collect()
                            })
                            .unwrap_or_default();
                        ids.sort();
                        ids.dedup();
                        Ok::<Vec<String>, anyhow::Error>(ids)
                    }
                    .await;
                    match result {
                        Ok(ids) => {
                            let n = ids.len();
                            send(&tx, Msg::ModelsLoaded(ids));
                            send(
                                &tx,
                                Msg::Status(trf(&lang2, "models_fetched", &[&n.to_string()])),
                            );
                        }
                        Err(e) => {
                            let msg = trf(&lang2, "models_fetch_failed", &[&e.to_string()]);
                            send(&tx, Msg::Status(msg.clone()));
                            send(&tx, Msg::DialogMsg(msg));
                        }
                    }
                });
            }
            Cmd::FetchPrMeta { repo, number } => {
                let identity = task_identity(&app, &repo, number);
                let throttle_key = (
                    identity.scope.profile.clone(),
                    identity.scope.generation,
                    repo.clone(),
                    number,
                );
                {
                    let mut healed = meta_healed.lock_recover();
                    if healed
                        .get(&throttle_key)
                        .is_some_and(|time| time.elapsed().as_secs() < 300)
                    {
                        continue;
                    }
                    healed.insert(throttle_key.clone(), std::time::Instant::now());
                }
                if let Some(g) = gh.clone() {
                    let app2 = app.clone();
                    let tx = msg_tx.clone();
                    let healed = meta_healed.clone();
                    tokio::spawn(async move {
                        match g.fetch_pr_meta(&repo, number).await {
                            Ok(meta) => {
                                let author =
                                    meta["user"]["login"].as_str().unwrap_or("").to_string();
                                let url = meta["html_url"].as_str().unwrap_or("").to_string();
                                let head_sha =
                                    meta["head"]["sha"].as_str().unwrap_or("").to_string();
                                let title = meta["title"].as_str().unwrap_or("").to_string();
                                let assignees = github::assignee_logins(&meta);
                                let filled = {
                                    let Some(a) = lock_for_task(&app2, &identity) else {
                                        return;
                                    };
                                    let filled = match a
                                        .db
                                        .as_ref()
                                        .expect("local backend database")
                                        .fill_pr_meta_if_empty(
                                            &repo, number, &author, &url, &head_sha, &title,
                                        ) {
                                        Ok(f) => f,
                                        Err(e) => {
                                            tracing::warn!(
                                                "补齐 PR 元数据落库失败 {repo} #{number}: {e}"
                                            );
                                            false
                                        }
                                    };
                                    match a
                                        .db
                                        .as_ref()
                                        .expect("local backend database")
                                        .set_pr_assignees(&repo, number, &assignees)
                                    {
                                        Ok(updated) => filled || updated,
                                        Err(e) => {
                                            tracing::warn!(
                                                "回写 PR 指派人失败 {repo} #{number}: {e}"
                                            );
                                            filled
                                        }
                                    }
                                };
                                if filled {
                                    reload_rows_scoped(&app2, &tx, &identity.scope);
                                    let reopen = {
                                        let Some(a) = lock_for_task(&app2, &identity) else {
                                            return;
                                        };
                                        a.selected
                                            .as_ref()
                                            .is_some_and(|(r, n)| r == &repo && *n == number)
                                    };
                                    if reopen {
                                        send_task(&tx, &app2, &identity, Msg::ReopenPanel);
                                    }
                                }
                                refresh_importance_for_keys(
                                    &g,
                                    &app2,
                                    &tx,
                                    &identity.scope,
                                    vec![(repo.clone(), number)],
                                )
                                .await;
                            }
                            Err(e) => {
                                healed.lock_recover().remove(&throttle_key);
                                let lang = lang_of(&app2);
                                send_task(
                                    &tx,
                                    &app2,
                                    &identity,
                                    Msg::Status(trf(
                                        &lang,
                                        "meta_fill_failed",
                                        &[&repo, &number.to_string(), &e.to_string()],
                                    )),
                                );
                            }
                        }
                    });
                } else {
                    meta_healed.lock_recover().remove(&throttle_key);
                }
            }
            Cmd::FetchPrLive {
                repo,
                number,
                parts,
            } => {
                let identity = task_identity(&app, &repo, number);
                let requested_head = app
                    .lock_recover()
                    .db
                    .as_ref()
                    .expect("local backend database")
                    .pr_head_sha(&repo, number)
                    .ok()
                    .flatten();
                let key_profile = identity.scope.profile.clone();
                let key_generation = identity.scope.generation;
                let key_repo = repo.clone();
                let live_key = move |bit: u8| {
                    (
                        key_profile.clone(),
                        key_generation,
                        key_repo.clone(),
                        number,
                        bit,
                    )
                };
                let (want_convo, want_files, want_checks) = {
                    let fetched = live_fetched.lock_recover();
                    let fresh = |bit: u8| {
                        fetched
                            .get(&live_key(bit))
                            .is_some_and(|time| time.elapsed().as_secs() < 120)
                    };
                    (
                        parts & PART_CONVO != 0 && !fresh(PART_CONVO),
                        parts & PART_FILES != 0 && !fresh(PART_FILES),
                        parts & PART_CHECKS != 0 && !fresh(PART_CHECKS),
                    )
                };
                let quota_low = app
                    .lock_recover()
                    .rate_limit
                    .lock_recover()
                    .map(|r| r < 50)
                    .unwrap_or(false);
                if (!want_convo && !want_files && !want_checks) || quota_low {
                    if quota_low {
                        send(&msg_tx, Msg::Status(tr(&lang, "quota_low_skip").into()));
                    }
                    continue;
                }
                if let Some(g) = gh.clone() {
                    // 乐观节流记账：spawn 前即刻标记，在飞期间的重复命令直接被节流拒掉；
                    // task 内拉取失败的部分由 task 撤标（失败不吃满 120s 惩罚窗口）。
                    {
                        let mut fetched = live_fetched.lock_recover();
                        let now = std::time::Instant::now();
                        if want_convo {
                            fetched.insert(live_key(PART_CONVO), now);
                        }
                        if want_files {
                            fetched.insert(live_key(PART_FILES), now);
                        }
                        if want_checks {
                            fetched.insert(live_key(PART_CHECKS), now);
                        }
                    }
                    let app = app.clone();
                    let msg_tx = msg_tx.clone();
                    let live_fetched = live_fetched.clone();
                    tokio::spawn(async move {
                        if lock_for_task(&app, &identity).is_none() {
                            return;
                        }
                        // meta 只在 checks 部分需要（head.sha → check runs；state/updated → 面板头部）
                        let meta = if want_checks {
                            match g.fetch_pr_meta(&repo, number).await {
                                Ok(m) => Some(m),
                                Err(e) => {
                                    send_task(
                                        &msg_tx,
                                        &app,
                                        &identity,
                                        Msg::Status(trf(
                                            &lang,
                                            "live_refresh_failed",
                                            &[&repo, &number.to_string(), &e.to_string()],
                                        )),
                                    );
                                    None
                                }
                            }
                        } else {
                            None
                        };
                        let (convo_pair, files, checks) = tokio::join!(
                            async {
                                if want_convo {
                                    // 评论失败 → None（整块不碰面板缓存）；评审失败只少评审条目
                                    match g.fetch_pr_convo(&repo, number).await {
                                        Ok(c) => {
                                            let reviews = g
                                                .fetch_pr_reviews(&repo, number)
                                                .await
                                                .map_err(|e| {
                                                    tracing::debug!(
                                                        "实时评审拉取失败 {repo} #{number}: {e}"
                                                    )
                                                })
                                                .ok();
                                            Some((c, reviews))
                                        }
                                        Err(e) => {
                                            tracing::debug!(
                                                "实时会话拉取失败 {repo} #{number}: {e}"
                                            );
                                            None
                                        }
                                    }
                                } else {
                                    None
                                }
                            },
                            async {
                                if want_files {
                                    match g.fetch_pr_files(&repo, number).await {
                                        Ok(f) => Some(f),
                                        Err(e) => {
                                            tracing::debug!(
                                                "实时文件列表拉取失败 {repo} #{number}: {e}"
                                            );
                                            None
                                        }
                                    }
                                } else {
                                    None
                                }
                            },
                            async {
                                let sha = meta
                                    .as_ref()
                                    .map(|m| m["head"]["sha"].as_str().unwrap_or("").to_string())
                                    .unwrap_or_default();
                                if !want_checks || sha.is_empty() {
                                    None
                                } else {
                                    g.fetch_pr_checks(&repo, &sha)
                                        .await
                                        .map_err(|e| {
                                            tracing::debug!(
                                                "实时 Checks 拉取失败 {repo} #{number}: {e}"
                                            )
                                        })
                                        .ok()
                                }
                            },
                        );

                        {
                            let mut fetched = live_fetched.lock_recover();
                            if want_convo && convo_pair.is_none() {
                                fetched.remove(&live_key(PART_CONVO));
                            }
                            if want_files && files.is_none() {
                                fetched.remove(&live_key(PART_FILES));
                            }
                            if want_checks && (meta.is_none() || checks.is_none()) {
                                fetched.remove(&live_key(PART_CHECKS));
                            }
                        }

                        let mut ci_out: Option<String> = None;
                        let mut state_out: Option<String> = None;
                        let mut updated_out: Option<String> = None;
                        let mut head_sha_out: Option<String> = None;
                        let mut checks_json_out: Option<String> = None;
                        let mut convo_out: Option<Vec<PlainConvoEntry>> = None;
                        let mut convo_authors: Vec<String> = Vec::new();
                        let mut files_json_out: Option<String> = None;
                        let mut dirty = false;

                        if lock_for_task(&app, &identity).is_none() {
                            return;
                        }
                        // 落库（直改 DB，不进 outbox：非用户改动，不该推送）
                        if let Some(meta) = &meta {
                            let author = meta["user"]["login"].as_str().unwrap_or("").to_string();
                            let url = meta["html_url"].as_str().unwrap_or("").to_string();
                            let title = meta["title"].as_str().unwrap_or("").to_string();
                            let sha = meta["head"]["sha"].as_str().unwrap_or("").to_string();
                            let assignees = github::assignee_logins(meta);
                            let meta_updated =
                                meta["updated_at"].as_str().unwrap_or("").to_string();
                            // GitHub 终态（merged/closed）覆盖 status：分组靠它把已完结 PR 移出
                            // 待评审区；open 不回写（避免冲掉 reviewed/failed 等工作流状态）
                            let gh_state = if meta["merged_at"].is_null() {
                                meta["state"].as_str().unwrap_or("open").to_string()
                            } else {
                                "merged".to_string()
                            };
                            {
                                let Some(a) = lock_for_task(&app, &identity) else {
                                    return;
                                };
                                let previous_sha =
                                    a.db.as_ref()
                                        .expect("local backend database")
                                        .pr_head_sha(&repo, number)
                                        .ok()
                                        .flatten();
                                if !live_response_head_matches(
                                    requested_head.as_deref(),
                                    previous_sha.as_deref(),
                                    &sha,
                                ) {
                                    drop(a);
                                    let mut fetched = live_fetched.lock_recover();
                                    if want_convo {
                                        fetched.remove(&live_key(PART_CONVO));
                                    }
                                    if want_files {
                                        fetched.remove(&live_key(PART_FILES));
                                    }
                                    fetched.remove(&live_key(PART_CHECKS));
                                    tracing::info!(
                                        "丢弃陈旧实时响应 {repo} #{number}: 响应 head 与当前 DB 不一致"
                                    );
                                    return;
                                }
                                let _ =
                                    a.db.as_ref()
                                        .expect("local backend database")
                                        .fill_pr_meta_if_empty(
                                            &repo, number, &author, &url, &sha, &title,
                                        );
                                if let Err(e) =
                                    a.db.as_ref()
                                        .expect("local backend database")
                                        .set_pr_assignees(&repo, number, &assignees)
                                {
                                    tracing::warn!("回写 PR 指派人失败 {repo} #{number}: {e}");
                                }
                                if !sha.is_empty() {
                                    let _ = a.db.as_ref().expect("local backend database").conn().execute(
                                        "UPDATE prs SET head_sha=?1 WHERE repo=?2 AND number=?3",
                                        rusqlite::params![sha, repo, number],
                                    );
                                    head_sha_out = Some(sha.clone());
                                }
                                if gh_state == "merged" || gh_state == "closed" {
                                    let _ = a.db.as_ref().expect("local backend database").conn().execute(
                                    "UPDATE prs SET status=?1 WHERE repo=?2 AND number=?3 AND status NOT IN ('merged','closed')",
                                    rusqlite::params![gh_state, repo, number],
                                );
                                }
                                let updated =
                                    (!meta_updated.is_empty()).then_some(meta_updated.as_str());
                                match &checks {
                                    Some((ci, _)) => {
                                        let _ =
                                            a.db.as_ref()
                                                .expect("local backend database")
                                                .set_pr_ci_status(
                                                    &repo,
                                                    number,
                                                    &sha,
                                                    Some(ci),
                                                    updated,
                                                );
                                        ci_out = Some(ci.clone());
                                    }
                                    None if !sha.is_empty()
                                        && previous_sha.as_deref() != Some(sha.as_str()) =>
                                    {
                                        let _ = a
                                            .db
                                            .as_ref()
                                            .expect("local backend database")
                                            .set_pr_ci_status(&repo, number, &sha, None, updated);
                                        ci_out = Some(String::new());
                                    }
                                    None => {
                                        if let Some(updated) = updated {
                                            let _ = a.db.as_ref().expect("local backend database").conn().execute(
                                                "UPDATE prs SET updated_at=?1 WHERE repo=?2 AND number=?3",
                                                rusqlite::params![updated, repo, number],
                                            );
                                        }
                                    }
                                }
                                if let Err(error) =
                                    a.db.as_ref()
                                        .expect("local backend database")
                                        .observe_agent_pr(
                                            &repo,
                                            number,
                                            &sha,
                                            ci_out.as_deref(),
                                            matches!(gh_state.as_str(), "merged" | "closed"),
                                            a.cfg.auto_agent_rereview,
                                        )
                                {
                                    tracing::warn!(
                                        "更新 agent 观察状态失败 {repo} #{number}: {error}"
                                    );
                                }
                            }
                            notify_agent_review(&msg_tx, &identity.scope.profile, &repo, number);
                            state_out = Some(gh_state.clone());
                            updated_out = Some(crate::state::rel_time(&meta_updated));
                            checks_json_out = checks.map(|(_, items)| {
                                serde_json::to_string(&items).unwrap_or_else(|_| "[]".into())
                            });
                            dirty = true;
                        }
                        if let Some((convo, reviews)) = convo_pair {
                            if let Some(reviews) = &reviews {
                                let Some(a) = lock_for_task(&app, &identity) else {
                                    return;
                                };
                                let decision = derive_review_decision(reviews);
                                let _ = a.db.as_ref().expect("local backend database").conn().execute(
                                    "UPDATE prs SET review_decision=?1 WHERE repo=?2 AND number=?3",
                                    rusqlite::params![decision, repo, number],
                                );
                            }
                            let mut convo_items: Vec<Value> = convo
                                .into_iter()
                                .map(|mut c| {
                                    c["kind"] = serde_json::json!("comment");
                                    c
                                })
                                .collect();
                            convo_items.extend(reviews.unwrap_or_default().into_iter().map(
                                |mut r| {
                                    r["kind"] = serde_json::json!("review");
                                    r
                                },
                            ));
                            convo_items.sort_by(|x, y| {
                                x["time"]
                                    .as_str()
                                    .unwrap_or("~")
                                    .cmp(y["time"].as_str().unwrap_or("~"))
                            });
                            convo_out = Some(plain_convo_entries(&convo_items));
                            // 会话作者收集（含评论与评审）：头像预取在 PanelLive 回送后做，
                            // 装盒时缓存 miss 的字母降级由随后的 ConvoAvatars 原地回填
                            convo_authors = convo_out
                                .as_ref()
                                .map(|es| es.iter().map(|e| e.author.clone()).collect())
                                .unwrap_or_default();
                            dirty = true;
                        }
                        if let Some(files) = &files {
                            // 增删行数落库：列表 +/- 列之前只来自评审记录，没评审过的 PR 永远 +0/-0
                            let (adds, dels) = files.iter().fold((0i64, 0i64), |(a, d), f| {
                                (
                                    a + f["adds"].as_i64().unwrap_or(0),
                                    d + f["dels"].as_i64().unwrap_or(0),
                                )
                            });
                            if let Some(head_sha) = requested_head.as_deref() {
                                let Some(a) = lock_for_task(&app, &identity) else {
                                    return;
                                };
                                let _ =
                                    a.db.as_ref()
                                        .expect("local backend database")
                                        .set_diff_sums_for_head(
                                            &repo, number, head_sha, adds, dels, false,
                                        );
                            }
                            files_json_out =
                                Some(serde_json::to_string(files).unwrap_or_else(|_| "[]".into()));
                            dirty = true;
                        }
                        if dirty {
                            reload_rows_scoped(&app, &msg_tx, &identity.scope);
                            send_task(
                                &msg_tx,
                                &app,
                                &identity,
                                Msg::PanelLive {
                                    repo: repo.clone(),
                                    number,
                                    ci: ci_out,
                                    state: state_out,
                                    updated: updated_out,
                                    head_sha: head_sha_out,
                                    convo: convo_out,
                                    checks_json: checks_json_out,
                                    files_json: files_json_out,
                                },
                            );
                            send_task(&msg_tx, &app, &identity, Msg::StatusBarRefresh);
                        }
                        // 会话作者头像预取回填（与 open_drawer / NotifDetail 同款）：
                        // 首屏会话可能来自面板缓存（extras_detail 滞后），新条目由本路径带进来——
                        // 不在这里预取的话这些作者永远停在字母降级。跟 FetchPrLive 的 120s
                        // 节流同频，且 prefetch 内部按 TTL 过滤新鲜缓存，不放大请求量。
                        if !convo_authors.is_empty() {
                            convo_authors.sort();
                            convo_authors.dedup();
                            if avatars::prefetch(&g, convo_authors).await > 0 {
                                send_task(
                                    &msg_tx,
                                    &app,
                                    &identity,
                                    Msg::ConvoAvatars { repo, number },
                                );
                            }
                        }
                    });
                }
            }
            Cmd::UpdatePrs { keys, fields } => {
                update_prs(&app, &msg_tx, keys, fields);
            }
            Cmd::DeletePrs { keys } => {
                let result = app
                    .lock_recover()
                    .db
                    .as_ref()
                    .expect("local backend database")
                    .delete_prs(&keys);
                match result {
                    Ok(count) => {
                        send(
                            &msg_tx,
                            Msg::Status(trf(&lang, "delete_done", &[&count.to_string()])),
                        );
                        reload_rows(&app, &msg_tx);
                    }
                    Err(error) => send(
                        &msg_tx,
                        Msg::Status(trf(&lang, "delete_failed", &[&error.to_string()])),
                    ),
                }
            }
            Cmd::ClearTombstones => {
                let result = app
                    .lock_recover()
                    .db
                    .as_ref()
                    .expect("local backend database")
                    .clear_tombstones();
                match result {
                    Ok(count) => {
                        app.lock_recover().tombstone_count = 0;
                        send(
                            &msg_tx,
                            Msg::Status(trf(&lang, "tombstones_cleared", &[&count.to_string()])),
                        );
                    }
                    Err(error) => send(
                        &msg_tx,
                        Msg::Status(trf(&lang, "delete_failed", &[&error.to_string()])),
                    ),
                }
            }
            Cmd::ExportDatabase { destination } => {
                let profile = app.lock_recover().cfg.active_profile.clone();
                let source = profile_db_path(&pr_desk_rs::data_dir(), &profile);
                let tx = msg_tx.clone();
                tokio::task::spawn_blocking(move || {
                    let result = db::backup_database(&source, &destination)
                        .map(|_| destination)
                        .map_err(|e| e.to_string());
                    send(&tx, Msg::DatabaseExportFinished(result));
                });
            }
            Cmd::ImportDatabase { source, name } => {
                let name = name.trim().to_string();
                let destination = profile_db_path(&pr_desk_rs::data_dir(), &name);
                let validation_error = {
                    let a = app.lock_recover();
                    if pr_desk_rs::config::is_reserved_profile_name(&name) {
                        Some(trf(&lang, "profile_reserved", &[&name]))
                    } else if !pr_desk_rs::config::valid_profile_name(&name) {
                        Some(tr(&lang, "profile_invalid_name").into())
                    } else if a.cfg.has_profile(&name) {
                        Some(trf(&lang, "profile_exists", &[&name]))
                    } else if destination.exists() {
                        Some(trf(
                            &lang,
                            "db_import_target_exists",
                            &[&destination.to_string_lossy()],
                        ))
                    } else {
                        None
                    }
                };
                if let Some(err) = validation_error {
                    send(&msg_tx, Msg::DatabaseImportFinished(Err(err)));
                    continue;
                }
                let app2 = app.clone();
                let tx = msg_tx.clone();
                let cmd2 = cmd_tx.clone();
                let cfg_path2 = cfg_path.clone();
                tokio::task::spawn_blocking(move || {
                    let result = (|| -> Result<String, String> {
                        db::validate_database(&source).map_err(|e| e.to_string())?;
                        db::backup_database(&source, &destination).map_err(|e| e.to_string())?;
                        let mut a = app2.lock_recover();
                        if a.cfg.has_profile(&name) {
                            let _ = std::fs::remove_file(&destination);
                            return Err(trf(&lang, "profile_exists", &[&name]));
                        }
                        a.cfg.profiles.push(pr_desk_rs::config::Profile {
                            name: name.clone(),
                            server_url: String::new(),
                            sync_token: String::new(),
                            api_key: String::new(),
                        });
                        if let Err(e) = a.cfg.save(&cfg_path2) {
                            a.cfg.profiles.retain(|p| p.name != name);
                            let _ = std::fs::remove_file(&destination);
                            return Err(e.to_string());
                        }
                        drop(a);
                        Ok(name)
                    })();
                    match result {
                        Ok(name) => {
                            send(&tx, Msg::DatabaseImportFinished(Ok(name.clone())));
                            let (names, active) = {
                                let a = app2.lock_recover();
                                (a.cfg.profile_names(), a.cfg.active_profile.clone())
                            };
                            send(&tx, Msg::Profiles { names, active });
                            let _ = cmd2.send(Cmd::SwitchProfile(name));
                        }
                        Err(e) => send(&tx, Msg::DatabaseImportFinished(Err(e))),
                    }
                });
            }
            Cmd::SwitchProfile(name) => {
                // 校验：档案必须存在且名字合法（防路径穿越）；非法则回填纠正 UI 选中
                let valid = {
                    let a = app.lock_recover();
                    a.cfg.has_profile(&name)
                        && (name == "local" || pr_desk_rs::config::valid_profile_name(&name))
                };
                if !valid {
                    send(
                        &msg_tx,
                        Msg::Status(trf(&lang, "profile_unknown", &[&name])),
                    );
                    let (names, active) = {
                        let a = app.lock_recover();
                        (a.cfg.profile_names(), a.cfg.active_profile.clone())
                    };
                    send(&msg_tx, Msg::Profiles { names, active });
                    continue;
                }
                if app.lock_recover().cfg.active_profile == name {
                    continue; // 同档重选：无操作
                }
                // 换库：local → pr-desk.db；其它档 → profiles/<name>.db
                //（sync 游标/outbox 在库文件内，换库天然隔离；远程新库游标为空 = 首次全量拉）
                let db_path = profile_db_path(&pr_desk_rs::data_dir(), &name);
                if let Some(parent) = db_path.parent() {
                    let _ = std::fs::create_dir_all(parent);
                }
                let new_db = match Db::open(&db_path) {
                    Ok(d) => d,
                    Err(e) => {
                        send(
                            &msg_tx,
                            Msg::Status(trf(&lang, "profile_db_failed", &[&name, &e.to_string()])),
                        );
                        // 换库失败：回填纠正 UI 选中（顶栏是乐观切换）
                        let (names, active) = {
                            let a = app.lock_recover();
                            (a.cfg.profile_names(), a.cfg.active_profile.clone())
                        };
                        send(&msg_tx, Msg::Profiles { names, active });
                        continue;
                    }
                };
                let active_run_ids = agent_running
                    .get(&name)
                    .map(|tasks| tasks.keys().copied().collect::<Vec<_>>())
                    .unwrap_or_default();
                {
                    let mut a = app.lock_recover();
                    a.cfg.active_profile = name.clone();
                    if let Err(e) = a.cfg.save(&cfg_path) {
                        // 落盘失败不阻断切换（内存态已切），仅提示
                        send(
                            &msg_tx,
                            Msg::Status(trf(&lang, "cfg_save_failed", &[&e.to_string()])),
                        );
                    }
                    a.db = Some(new_db); // 旧 Db 随 drop 关闭连接
                    if let Err(error) =
                        a.db.as_ref()
                            .expect("local backend database")
                            .recover_agent_runs(&active_run_ids)
                    {
                        tracing::warn!("恢复 agent 队列失败: {error}");
                    }
                    a.needs_you.clear();
                    a.needs_you_loading = false;
                    a.selected = None;
                    a.selection.clear();
                    a.anchor = None;
                    a.inbox_detail = None;
                    a.inbox.clear();
                    a.inbox_view.clear();
                    a.inbox_page = 1;
                    a.inbox_has_more = false;
                    a.rows.clear();
                    a.flat.clear();
                    a.view_visible.clear();
                    a.total = 0;
                    *a.last_sync.lock_recover() = None;
                    active_cfg = a.cfg.clone();
                    bump_generation(&mut a);
                }
                // SyncClient 按新档案重建（local → enabled()=false）
                sync_client = {
                    let a = app.lock_recover();
                    sync::SyncClient::new(&a.cfg)
                };
                let names = app.lock_recover().cfg.profile_names();
                send(
                    &msg_tx,
                    Msg::Profiles {
                        names,
                        active: name.clone(),
                    },
                );
                send(&msg_tx, Msg::ClosePanel);
                if let Some(needs_you) = load_needs_you_rows(&app) {
                    send(&msg_tx, Msg::NeedsYouLoaded(needs_you));
                }
                send(
                    &msg_tx,
                    Msg::Status(trf(&lang, "profile_switched", &[&name])),
                );
                // 走现有刷新路径：远程档 do_sync 全量拉；本地档 GitHub 状态刷新。
                // 但先让 UI 立即落地：换库后马上重载行 + 回放上一条通知列表，
                // 网络刷新 spawn 到后台，切换档案不再卡 worker 队列
                reload_rows(&app, &msg_tx);
                {
                    let cached = app.lock_recover().inbox.clone();
                    send(&msg_tx, Msg::InboxRows(cached));
                }
                if let Some(g) = &gh {
                    let g = g.clone();
                    let sc = sync_client.clone();
                    let app2 = app.clone();
                    let msg_tx2 = msg_tx.clone();
                    let cmd2 = cmd_tx.clone();
                    let scope = work_scope(&app.lock_recover());
                    tokio::spawn(async move {
                        if sc.enabled() {
                            fetch_inbox_scoped(&g, &app2, &msg_tx2, &scope).await;
                            do_sync(&app2, &sc, &msg_tx2, &cmd2, &scope.profile).await;
                            refresh_importance(&g, &app2, &msg_tx2, &scope).await;
                        } else {
                            refresh_from_github(&g, &app2, &msg_tx2, &scope).await;
                            fetch_inbox_scoped(&g, &app2, &msg_tx2, &scope).await;
                        }
                        poll_agent_watchers(&app2, &g, &msg_tx2, &scope).await;
                    });
                }
            }
            Cmd::ReloadConfig => {
                let cfg = app.lock_recover().cfg.clone();
                let previous_endpoint = endpoint_of(&active_cfg);
                if previous_endpoint != endpoint_of(&cfg) {
                    let a = app.lock_recover();
                    if let Err(error) =
                        a.db.as_ref()
                            .expect("local backend database")
                            .migrate_unscoped_pending(&previous_endpoint)
                    {
                        tracing::warn!("迁移旧 endpoint 的待同步改动失败: {error}");
                    }
                }
                bump_generation(&mut app.lock_recover());
                if !cfg.auto_review_on_insert {
                    auto_reviews.clear();
                }
                let g = match github::GitHub::new(cfg.token(), &cfg.proxy) {
                    Ok(g) => g,
                    Err(e) => {
                        send(
                            &msg_tx,
                            Msg::Status(trf(&lang, "gh_client_rebuild_failed", &[&e.to_string()])),
                        );
                        let rollback = active_cfg.clone();
                        if let Err(save_error) = rollback.save(&cfg_path) {
                            send(
                                &msg_tx,
                                Msg::Status(trf(
                                    &lang,
                                    "cfg_save_failed",
                                    &[&save_error.to_string()],
                                )),
                            );
                        }
                        let mut a = app.lock_recover();
                        a.cfg = rollback;
                        active_cfg = a.cfg.clone();
                        continue;
                    }
                };
                active_cfg = cfg.clone();
                app.lock_recover().rate_limit = g.rate_limit_handle();
                gh = Some(g);
                sync_client = sync::SyncClient::new(&cfg);
                send(&msg_tx, Msg::Status(tr(&lang, "cfg_reloaded").into()));
                let scope = work_scope(&app.lock_recover());
                if let Some(g) = &gh {
                    let g = g.clone();
                    let sc = sync_client.clone();
                    let app2 = app.clone();
                    let msg_tx2 = msg_tx.clone();
                    let cmd2 = cmd_tx.clone();
                    tokio::spawn(async move {
                        if sc.enabled() {
                            fetch_inbox_scoped(&g, &app2, &msg_tx2, &scope).await;
                            do_sync(&app2, &sc, &msg_tx2, &cmd2, &scope.profile).await;
                            refresh_importance(&g, &app2, &msg_tx2, &scope).await;
                        } else {
                            refresh_from_github(&g, &app2, &msg_tx2, &scope).await;
                            fetch_inbox_scoped(&g, &app2, &msg_tx2, &scope).await;
                        }
                        poll_agent_watchers(&app2, &g, &msg_tx2, &scope).await;
                    });
                }
            }
        }
        pump_auto_reviews(&app, &msg_tx, &cmd_tx, &mut auto_reviews);
        pump_agent_reviews(&app, &msg_tx, &cmd_tx, &mut agent_running);
    }
    tracing::info!("worker 退出（Shutdown / 命令通道断开）");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn kimi_pending_notification_precedes_git_context_completion() {
        fn git(path: &Path, args: &[&str]) -> String {
            let output = std::process::Command::new("git")
                .arg("-C")
                .arg(path)
                .args(args)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "git {:?} failed: {}",
                args,
                String::from_utf8_lossy(&output.stderr)
            );
            String::from_utf8_lossy(&output.stdout).trim().to_string()
        }

        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "pr-desk-kimi-pending-worker-{}-{unique}",
            std::process::id()
        ));
        let seed = root.join("seed");
        let workspace = root.join("workspace");
        std::fs::create_dir_all(&seed).unwrap();
        git(&seed, &["init", "--quiet"]);
        std::fs::write(seed.join("file.txt"), "base\n").unwrap();
        git(&seed, &["add", "."]);
        git(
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
        let base_sha = git(&seed, &["rev-parse", "HEAD"]);
        std::fs::write(seed.join("file.txt"), "head\n").unwrap();
        git(&seed, &["add", "."]);
        git(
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
        let head_sha = git(&seed, &["rev-parse", "HEAD"]);
        let repository_url = reqwest::Url::from_file_path(&seed).unwrap().to_string();
        let stable = StablePrSnapshot {
            meta: serde_json::json!({
                "number": 7,
                "title": "Pending context",
                "body": "PR body",
                "base": {"sha": base_sha, "repo": {"full_name": repository_url}},
                "head": {"sha": head_sha, "repo": {"full_name": repository_url}},
            }),
            diff: "diff --git a/file.txt b/file.txt\n--- a/file.txt\n+++ b/file.txt\n@@ -1 +1 @@\n-base\n+head\n".into(),
            head_sha: head_sha.clone(),
        };
        let events = Arc::new(Mutex::new(Vec::new()));
        let pending_events = events.clone();
        let pending_repository = Arc::new(Mutex::new(None));
        let pending_repository_out = pending_repository.clone();
        let prepared = build_kimi_context_from_stable(
            &Config::default(),
            "owner/repo",
            7,
            stable,
            Some("session-42".into()),
            &workspace,
            Arc::new(AtomicBool::new(false)),
            move |pending| {
                assert!(!pending.context.git_ready);
                assert_eq!(pending.context.head_sha, head_sha);
                assert_eq!(
                    pending.context.agent_session_id.as_deref(),
                    Some("session-42")
                );
                assert!(!pending.repository.join(".git").exists());
                assert_eq!(
                    std::fs::read_to_string(pending.repository.join("pr-body.md")).unwrap(),
                    "PR body"
                );
                assert!(pending.repository.join("pr.diff").is_file());
                assert!(pending.repository.join("pr.json").is_file());
                assert!(
                    std::fs::read_to_string(pending.repository.join("AGENTS.md"))
                        .unwrap()
                        .contains("Git objects are still being prepared")
                );
                *pending_repository_out.lock_recover() = Some(pending.repository);
                pending_events.lock_recover().push("pending");
            },
        )
        .await
        .unwrap();
        events.lock_recover().push("ready");
        assert_eq!(events.lock_recover().as_slice(), ["pending", "ready"]);
        assert!(prepared.context.git_ready);
        let repository = prepared.repository;
        assert_eq!(
            pending_repository.lock_recover().as_deref(),
            Some(repository.as_path())
        );
        assert_eq!(
            repository,
            pr_desk_rs::ocr::context_dir_for(
                "owner/repo",
                7,
                &prepared.context.base_sha,
                &prepared.context.head_sha,
                &workspace,
            )
            .join("repository")
        );
        assert!(repository.join(".git").is_file());
        assert!(
            !std::fs::read_to_string(repository.join("AGENTS.md"))
                .unwrap()
                .contains("Git objects are still being prepared")
        );
        assert_eq!(
            git(
                &repository,
                &["show", &format!("{}:file.txt", prepared.context.head_sha)]
            ),
            "head"
        );
        let _ = std::fs::remove_dir_all(root);
    }

    fn assigned_pr(number: i64, title: &str) -> Value {
        serde_json::json!({
            "repo": "o/r",
            "number": number,
            "title": title,
            "author": "author",
            "url": format!("https://github.com/o/r/pull/{number}"),
            "head_sha": "",
            "status": "pending",
            "source": "inbox",
        })
    }

    #[test]
    fn assigned_import_preserves_existing_and_tombstoned_prs() {
        let app = Arc::new(Mutex::new(App::new(
            Config::default(),
            Db::open_memory().unwrap(),
        )));
        {
            let a = app.lock_recover();
            let mut existing = assigned_pr(1, "local title");
            existing["pinned"] = Value::from(1);
            existing["priority"] = Value::from(3);
            assert_eq!(
                a.db.as_ref()
                    .expect("local backend database")
                    .insert_pr_from_inbox(&existing)
                    .unwrap(),
                db::InsertPrOutcome::Inserted
            );
            a.db.as_ref()
                .expect("local backend database")
                .insert_pr_from_inbox(&assigned_pr(3, "deleted"))
                .unwrap();
            a.db.as_ref()
                .expect("local backend database")
                .delete_prs(&[("o/r".into(), 3)])
                .unwrap();
        }

        let prs = vec![
            assigned_pr(1, "remote title"),
            assigned_pr(2, "new"),
            assigned_pr(3, "must stay deleted"),
        ];
        let scope = work_scope(&app.lock_recover());
        let (summary, new_keys) = import_assigned_prs_scoped(&app, &prs, &scope).unwrap();
        assert_eq!(
            summary,
            AssignedImportSummary {
                inserted: 1,
                existing: 1,
                tombstoned: 1,
                failed: 0,
            }
        );
        assert_eq!(new_keys, vec![("o/r".into(), 2)]);

        let a = app.lock_recover();
        let existing =
            a.db.as_ref()
                .expect("local backend database")
                .get_pr_full("o/r", 1)
                .unwrap()
                .unwrap();
        assert_eq!(existing["title"], "local title");
        assert_eq!(existing["pinned"], 1);
        assert_eq!(existing["priority"], 3);
        assert!(
            a.db.as_ref()
                .expect("local backend database")
                .get_pr_full("o/r", 2)
                .unwrap()
                .is_some()
        );
        assert!(
            a.db.as_ref()
                .expect("local backend database")
                .get_pr_full("o/r", 3)
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn assigned_import_discards_results_after_profile_switch() {
        let app = Arc::new(Mutex::new(App::new(
            Config::default(),
            Db::open_memory().unwrap(),
        )));
        let scope = work_scope(&app.lock_recover());
        app.lock_recover().cfg.active_profile = "another-profile".into();
        assert!(
            import_assigned_prs_scoped(&app, &[assigned_pr(1, "wrong profile")], &scope).is_none()
        );
        assert!(
            app.lock_recover()
                .db
                .as_ref()
                .expect("local backend database")
                .list_pr_keys()
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn assigned_early_failure_clears_busy_and_invalidates_bootstrap() {
        let app = Arc::new(Mutex::new(App::new(
            Config::default(),
            Db::open_memory().unwrap(),
        )));
        app.lock_recover().assigned_sync_inflight = true;
        let (msg_tx, msg_rx) = mpsc::channel();
        let (cmd_tx, handle) = spawn_headless(app.clone(), msg_tx, PathBuf::new());
        cmd_tx.send(Cmd::SyncAssigned).unwrap();
        let mut saw_status = false;
        let mut saw_refresh = false;
        for _ in 0..4 {
            match msg_rx
                .recv_timeout(std::time::Duration::from_secs(2))
                .unwrap()
            {
                Msg::Status(_) => saw_status = true,
                Msg::StatusBarRefresh => {
                    saw_refresh = true;
                    break;
                }
                _ => {}
            }
        }
        assert!(saw_status);
        assert!(saw_refresh);
        assert!(!app.lock_recover().assigned_sync_inflight);
        cmd_tx.send(Cmd::Shutdown).unwrap();
        handle.join().unwrap();
    }

    #[test]
    fn auto_review_queue_deduplicates_and_settles_standard() {
        let mut queue = AutoReviewQueue::default();
        queue.enqueue(
            "local".into(),
            1,
            vec![("o/r".into(), 1), ("o/r".into(), 1), ("o/r".into(), 2)],
        );
        assert_eq!(queue.pending.len(), 2);

        let first = queue.pending.pop_front().unwrap();
        queue.running.insert(AutoReviewQueue::key(&first));
        queue.settle(first);
        assert_eq!(queue.pending.len(), 1);
        assert_eq!(queue.pending.back().unwrap().number, 2);
        assert!(
            !queue
                .enrolled
                .contains(&("local".to_string(), "o/r".to_string(), 1))
        );
        assert!(
            queue
                .enrolled
                .contains(&("local".to_string(), "o/r".to_string(), 2))
        );
    }

    #[test]
    fn auto_review_queue_disable_discards_waiting_but_not_running() {
        let mut queue = AutoReviewQueue::default();
        queue.enqueue(
            "local".into(),
            1,
            vec![("o/r".into(), 1), ("o/r".into(), 2)],
        );
        let running = queue.pending.pop_front().unwrap();
        queue.running.insert(AutoReviewQueue::key(&running));
        queue.clear();
        assert!(queue.pending.is_empty());
        assert_eq!(queue.enrolled.len(), 1);
        queue.settle(running);
        assert!(queue.enrolled.is_empty());
        assert!(queue.running.is_empty());
    }

    #[test]
    fn auto_review_pump_waits_for_manual_slot() {
        let app = Arc::new(Mutex::new(App::new(
            Config::default(),
            Db::open_memory().unwrap(),
        )));
        {
            let mut a = app.lock_recover();
            a.cfg.auto_review_on_insert = true;
            a.cfg.llm_api_key = Some("test".into());
            a.cfg.llm_model = "test".into();
            a.review_slots = Arc::new(Mutex::new(ReviewSlots::new(1)));
            a.review_slots
                .lock_recover()
                .try_acquire("local", "o/r", 1)
                .unwrap();
        }
        let mut queue = AutoReviewQueue::default();
        queue.enqueue("local".into(), 1, vec![("o/r".into(), 1)]);
        let (msg_tx, _msg_rx) = mpsc::channel();
        let (cmd_tx, _cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        pump_auto_reviews(&app, &msg_tx, &cmd_tx, &mut queue);
        assert_eq!(queue.pending.len(), 1);
        assert!(queue.running.is_empty());
    }

    #[test]
    fn importance_cache_reuses_matching_model_and_backs_off_failures() {
        let pr = serde_json::json!({
            "repo": "o/r", "number": 1, "title": "Fix bug", "baseRefName": "main",
            "files": {"nodes": []}, "closingIssuesReferences": {"nodes": []}
        });
        let candidate = pr_desk_rs::importance::ImportanceCandidate::from_pr(&pr);
        let now = chrono::Utc::now();
        let cache = ImportanceCacheState {
            method: "llm:k3".into(),
            input_hash: candidate.score.input_hash.clone(),
            updated_at: now.to_rfc3339(),
        };
        assert!(reuse_importance(&candidate, Some(&cache), Some("k3"), now));
        assert!(!should_refine_importance(
            &candidate,
            Some(&cache),
            "k3",
            now
        ));
        assert!(!reuse_importance(
            &candidate,
            Some(&cache),
            Some("other"),
            now
        ));
        assert!(should_refine_importance(
            &candidate,
            Some(&cache),
            "other",
            now
        ));

        let rules = ImportanceCacheState {
            method: "rules".into(),
            ..cache.clone()
        };
        assert!(reuse_importance(&candidate, Some(&rules), None, now));
        assert!(!reuse_importance(&candidate, Some(&rules), Some("k3"), now));
        assert!(should_refine_importance(
            &candidate,
            Some(&rules),
            "k3",
            now
        ));

        let failed = ImportanceCacheState {
            method: "llm_failed:k3".into(),
            ..cache.clone()
        };
        assert!(reuse_importance(&candidate, Some(&failed), Some("k3"), now));
        assert!(!should_refine_importance(
            &candidate,
            Some(&failed),
            "k3",
            now
        ));
        let old_failure = ImportanceCacheState {
            updated_at: (now - chrono::Duration::hours(2)).to_rfc3339(),
            ..failed
        };
        assert!(!reuse_importance(
            &candidate,
            Some(&old_failure),
            Some("k3"),
            now
        ));
        assert!(should_refine_importance(
            &candidate,
            Some(&old_failure),
            "k3",
            now
        ));
    }

    /// 微型 sync 服务器：收到一次请求后延迟 delay 再返回 body（模拟网络在途）。
    fn fake_sync_server(delay: std::time::Duration, body: String) -> String {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            if let Ok((mut s, _)) = listener.accept() {
                let mut buf = [0u8; 4096];
                let mut got: Vec<u8> = Vec::new();
                loop {
                    match s.read(&mut buf) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            got.extend_from_slice(&buf[..n]);
                            if got.windows(4).any(|w| w == b"\r\n\r\n") {
                                break;
                            }
                        }
                    }
                }
                std::thread::sleep(delay);
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = s.write_all(resp.as_bytes());
            }
        });
        format!("http://{addr}")
    }

    #[test]
    fn inflight_sync_must_not_write_into_switched_profile_db() {
        // do_sync 以 default 档案发起；拉取在途（假服务器 sleep 中）时模拟
        // SwitchProfile 切到 local（换库）。断言切后的 local 库不出现
        // server 行与同步游标——用户实测 local 库被灌入 108 个服务器 PR。
        let body = serde_json::json!({
            "prs": [{"repo": "o/r", "number": 999, "title": "leaked"}],
            "reviews": [],
            "todos": [],
            "server_time": "2026-11-03T16:00:00",
        })
        .to_string();
        let url = fake_sync_server(std::time::Duration::from_millis(400), body);

        let app = Arc::new(Mutex::new(App::new(
            Config::default(),
            Db::open_memory().unwrap(),
        )));
        {
            let mut a = app.lock_recover();
            a.cfg.server_url = url;
            a.cfg.sync_token = "tok".into();
            a.cfg.active_profile = "default".into();
        }
        let sc = sync::SyncClient::new(&app.lock_recover().cfg);
        assert!(sc.enabled());

        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            let app2 = app.clone();
            let (msg_tx, _rx) = mpsc::channel::<Msg>();
            let (cmd_tx, _cmd_rx) = tokio::sync::mpsc::unbounded_channel();
            let h =
                tokio::spawn(async move { do_sync(&app2, &sc, &msg_tx, &cmd_tx, "default").await });
            // 拉取在途：用户切回 local —— 换库
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            {
                let mut a = app.lock_recover();
                a.cfg.active_profile = "local".into();
                a.db = Some(Db::open_memory().unwrap());
            }
            h.await.unwrap();
        });
        let a = app.lock_recover();
        assert!(
            a.db.as_ref()
                .expect("local backend database")
                .list_pr_keys()
                .unwrap()
                .is_empty(),
            "在途 sync 把服务器数据写进了切换后的 local 库（串库）"
        );
        assert!(
            a.db.as_ref()
                .expect("local backend database")
                .get_cursor_scoped("", 0)
                .unwrap()
                .is_none(),
            "sync 游标泄漏进了 local 库"
        );
    }

    #[test]
    fn task_identity_rejects_aba_and_cancels_registered_work() {
        let app = Arc::new(Mutex::new(App::new(
            Config::default(),
            Db::open_memory().unwrap(),
        )));
        let identity = task_identity(&app, "o/r", 1);
        let cancel = register_cancel(&app, &identity.scope);
        {
            let mut a = app.lock_recover();
            a.cfg.active_profile = "other".into();
            bump_generation(&mut a);
            a.cfg.active_profile = "local".into();
            bump_generation(&mut a);
        }
        assert_ne!(
            identity.scope.generation,
            app.lock_recover().profile_generation
        );
        assert!(lock_for_task(&app, &identity).is_none());
        assert!(cancel.load(Ordering::Relaxed));
        let (tx, rx) = mpsc::channel();
        assert!(!send_task(&tx, &app, &identity, Msg::StatusBarRefresh));
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn scoped_sends_hold_the_generation_guard_until_enqueue() {
        let app = Arc::new(Mutex::new(App::new(
            Config::default(),
            Db::open_memory().unwrap(),
        )));
        app.lock_recover().cfg.active_profile = "send-atomic-test".into();
        let identity = task_identity(&app, "o/r", 1);
        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let release_rx = Mutex::new(release_rx);
        SEND_TEST_HOOK
            .set(Box::new(move |scope| {
                if scope.profile == "send-atomic-test" {
                    entered_tx.send(()).unwrap();
                    release_rx.lock_recover().recv().unwrap();
                }
            }))
            .ok();

        for task_message in [false, true] {
            let (tx, rx) = mpsc::channel();
            let handle = {
                let app = app.clone();
                let identity = identity.clone();
                std::thread::spawn(move || {
                    if task_message {
                        send_task(&tx, &app, &identity, Msg::StatusBarRefresh)
                    } else {
                        send_scoped(
                            &tx,
                            &app,
                            &identity.scope,
                            Msg::Rows(vec![serde_json::json!({"head_sha": "old"})]),
                        )
                    }
                })
            };
            entered_rx.recv().unwrap();
            assert!(app.try_lock().is_err());
            release_tx.send(()).unwrap();
            assert!(handle.join().unwrap());
            if task_message {
                assert!(matches!(rx.recv().unwrap(), Msg::StatusBarRefresh));
            } else {
                assert!(matches!(rx.recv().unwrap(), Msg::Rows(_)));
            }
        }
    }

    #[test]
    fn auto_review_pump_discards_stale_generation_completely() {
        let app = Arc::new(Mutex::new(App::new(
            Config::default(),
            Db::open_memory().unwrap(),
        )));
        app.lock_recover().cfg.auto_review_on_insert = true;
        let mut queue = AutoReviewQueue::default();
        queue.enqueue("local".into(), 0, vec![("o/r".into(), 1)]);
        let (msg_tx, _msg_rx) = mpsc::channel();
        let (cmd_tx, _cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        pump_auto_reviews(&app, &msg_tx, &cmd_tx, &mut queue);
        assert!(queue.pending.is_empty());
        assert!(queue.enrolled.is_empty());
    }

    #[test]
    fn local_pending_survives_profile_aba_in_stable_endpoint_scope() {
        let app = Arc::new(Mutex::new(App::new(
            Config::default(),
            Db::open_memory().unwrap(),
        )));
        {
            let mut a = app.lock_recover();
            a.cfg.active_profile = "default".into();
            a.cfg.sync_token = "token".into();
            a.cfg.server_url = "https://a.example".into();
        }
        let (msg_tx, _msg_rx) = mpsc::channel();
        let (cmd_tx, handle) = spawn_headless(app.clone(), msg_tx, PathBuf::new());
        cmd_tx
            .send(Cmd::UpdatePrs {
                keys: vec![("o/r".into(), 1)],
                fields: vec![("pinned".into(), Value::from(1))],
            })
            .unwrap();
        for _ in 0..100 {
            if app
                .lock_recover()
                .db
                .as_ref()
                .unwrap()
                .outbox_drain_for_sync("https://a.example")
                .unwrap()
                .len()
                == 1
            {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        {
            let mut a = app.lock_recover();
            assert_eq!(
                a.db.as_ref()
                    .unwrap()
                    .outbox_drain_for_sync("https://a.example")
                    .unwrap()
                    .len(),
                1
            );
            a.cfg.active_profile = "local".into();
            bump_generation(&mut a);
            a.cfg.active_profile = "default".into();
            bump_generation(&mut a);
        }
        cmd_tx
            .send(Cmd::UpdatePrs {
                keys: vec![("o/r".into(), 1)],
                fields: vec![("priority".into(), Value::from(3))],
            })
            .unwrap();
        for _ in 0..100 {
            if app
                .lock_recover()
                .db
                .as_ref()
                .unwrap()
                .outbox_drain_for_sync("https://a.example")
                .unwrap()
                .len()
                == 2
            {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }

        let a = app.lock_recover();
        assert_eq!(
            a.db.as_ref()
                .expect("local backend database")
                .outbox_drain_for_sync("https://a.example")
                .unwrap()
                .len(),
            2
        );
        assert!(
            a.db.as_ref()
                .expect("local backend database")
                .outbox_drain_for_sync("https://b.example")
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            a.db.as_ref()
                .expect("local backend database")
                .conn()
                .query_row(
                    "SELECT COUNT(*) FROM outbox WHERE generation<>0",
                    [],
                    |row| row.get::<_, i64>(0),
                )
                .unwrap(),
            0
        );
        drop(a);
        cmd_tx.send(Cmd::Shutdown).unwrap();
        handle.join().unwrap();
    }

    #[test]
    fn live_response_head_guard_allows_progress_but_not_rollback() {
        assert!(live_response_head_matches(Some("h1"), Some("h1"), "h2"));
        assert!(live_response_head_matches(Some("h1"), Some("h2"), "h2"));
        assert!(!live_response_head_matches(Some("h1"), Some("h3"), "h2"));
        assert!(!live_response_head_matches(None, Some("h2"), "h1"));
        assert!(!live_response_head_matches(Some("h1"), Some("h1"), ""));
    }

    #[test]
    fn stale_inbox_more_releases_only_its_own_loading_flag() {
        let app = App::new(Config::default(), Db::open_memory().unwrap());
        let scope = work_scope(&app);
        let mut app = app;
        let all = app.inbox_all;
        app.inbox_more_id = 4;
        app.inbox_epoch = 2;
        app.inbox_loading_more = true;
        assert!(!inbox_more_request_current(&mut app, &scope, 4, 1, all));
        assert!(!app.inbox_loading_more);

        app.inbox_more_id = 5;
        app.inbox_loading_more = true;
        assert!(!inbox_more_request_current(&mut app, &scope, 4, 2, all));
        assert!(app.inbox_loading_more);
    }

    #[test]
    fn ocr_snapshot_must_have_the_scored_head() {
        let snapshot = StablePrSnapshot {
            meta: Value::Null,
            diff: String::new(),
            head_sha: "h2".into(),
        };
        assert!(snapshot_matches_review(
            &snapshot,
            &serde_json::json!({"head_sha": "h2"})
        ));
        assert!(!snapshot_matches_review(
            &snapshot,
            &serde_json::json!({"head_sha": "h1"})
        ));
    }

    #[test]
    fn wait_cancellable_drops_pending_network_future() {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        runtime.block_on(async {
            let cancel = Arc::new(AtomicBool::new(false));
            let setter = {
                let cancel = cancel.clone();
                tokio::spawn(async move {
                    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                    cancel.store(true, Ordering::Relaxed);
                })
            };
            let result = tokio::time::timeout(
                std::time::Duration::from_secs(2),
                wait_cancellable(
                    std::future::pending::<anyhow::Result<()>>(),
                    Some(&cancel),
                    "zh",
                ),
            )
            .await
            .unwrap();
            assert!(result.is_err());
            setter.await.unwrap();

            cancel.store(true, Ordering::Relaxed);
            assert!(
                wait_cancellable(async { Ok(()) }, Some(&cancel), "zh")
                    .await
                    .is_err()
            );
        });
    }

    #[test]
    fn sync_single_flight_coalesces_and_reuses_latest_cursor() {
        use std::io::{Read, Write};

        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let requests = Arc::new(Mutex::new(Vec::<String>::new()));
        let requests2 = requests.clone();
        let server = std::thread::spawn(move || {
            for index in 0..2 {
                let (mut stream, _) = listener.accept().unwrap();
                let mut request = Vec::new();
                let mut buffer = [0_u8; 1024];
                loop {
                    let read = stream.read(&mut buffer).unwrap();
                    assert!(read > 0);
                    request.extend_from_slice(&buffer[..read]);
                    if request.windows(4).any(|window| window == b"\r\n\r\n") {
                        break;
                    }
                }
                let request = String::from_utf8(request).unwrap();
                requests2
                    .lock_recover()
                    .push(request.lines().next().unwrap().to_string());
                std::thread::sleep(std::time::Duration::from_millis(150));
                let body = serde_json::json!({
                    "prs": [], "reviews": [], "todos": [],
                    "server_time": format!("cursor-{}", index + 1)
                })
                .to_string();
                write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                )
                .unwrap();
            }
        });

        let app = Arc::new(Mutex::new(App::new(
            Config::default(),
            Db::open_memory().unwrap(),
        )));
        {
            let mut a = app.lock_recover();
            a.cfg.server_url = url;
            a.cfg.sync_token = "tok".into();
            a.cfg.active_profile = "default".into();
        }
        let sc = sync::SyncClient::new(&app.lock_recover().cfg);
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            let (msg_tx, _msg_rx) = mpsc::channel();
            let (cmd_tx, _cmd_rx) = tokio::sync::mpsc::unbounded_channel();
            let app2 = app.clone();
            let sc2 = sc.clone();
            let tx2 = msg_tx.clone();
            let cmd2 = cmd_tx.clone();
            let running = tokio::spawn(async move {
                do_sync(&app2, &sc2, &tx2, &cmd2, "default").await;
            });
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            do_sync(&app, &sc, &msg_tx, &cmd_tx, "default").await;
            running.await.unwrap();
        });
        server.join().unwrap();
        let requests = requests.lock_recover();
        assert_eq!(requests.len(), 2);
        assert!(!requests[0].contains("since="));
        assert!(requests[1].contains("since=cursor-1"));
    }

    #[test]
    fn sync_push_and_pull_roll_back_after_profile_aba() {
        let app = Arc::new(Mutex::new(App::new(
            Config::default(),
            Db::open_memory().unwrap(),
        )));
        app.lock_recover().cfg.active_profile = "sync-aba-test".into();
        let scope = work_scope(&app.lock_recover());
        let db = app.lock_recover().db.clone().unwrap();
        db.upsert_pr(&serde_json::json!({
            "repo": "o/r", "number": 1, "status": "pending", "head_sha": "h1"
        }))
        .unwrap();
        db.local_pr_update_scoped(
            &scope.endpoint,
            SYNC_GENERATION,
            "o/r",
            1,
            "pinned",
            &serde_json::json!(1),
        )
        .unwrap();
        let outbox = db.outbox_drain_for_sync(&scope.endpoint).unwrap();
        let response = serde_json::json!({
            "applied": [],
            "conflicts": [{
                "repo": "o/r", "number": 1,
                "server_values": {"status": "reviewed"}
            }]
        });
        let pending = db
            .begin_sync_push_response(&scope.endpoint, &response, &[], &[outbox[0].0], &[])
            .unwrap();
        {
            let mut a = app.lock_recover();
            a.cfg.active_profile = "other".into();
            bump_generation(&mut a);
            a.cfg.active_profile = "sync-aba-test".into();
            bump_generation(&mut a);
        }
        assert!(
            commit_sync_response(&app, &scope, pending)
                .unwrap()
                .is_none()
        );
        assert_eq!(
            db.get_pr_full("o/r", 1).unwrap().unwrap()["status"],
            "pending"
        );
        assert_eq!(db.outbox_drain_for_sync(&scope.endpoint).unwrap().len(), 1);

        let body = serde_json::json!({
            "prs": [{"repo": "o/r", "number": 2, "title": "stale", "head_sha": "h2"}],
            "reviews": [], "todos": [], "server_time": "stale-cursor"
        });
        let pending = db
            .begin_sync_pull_response(&scope.endpoint, SYNC_GENERATION, &body, &[])
            .unwrap();
        assert!(
            commit_sync_response(&app, &scope, pending)
                .unwrap()
                .is_none()
        );
        assert!(!db.pr_exists("o/r", 2).unwrap());
        assert!(
            db.get_cursor_scoped(&scope.endpoint, SYNC_GENERATION)
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn sync_commit_rolls_back_instead_of_waiting_for_busy_app() {
        let app = Arc::new(Mutex::new(App::new(
            Config::default(),
            Db::open_memory().unwrap(),
        )));
        let scope = work_scope(&app.lock_recover());
        let db = app.lock_recover().db.clone().unwrap();
        let body = serde_json::json!({
            "prs": [{"repo": "o/r", "number": 3, "title": "retry", "head_sha": "h3"}],
            "reviews": [], "todos": [], "server_time": "cursor-3"
        });
        let pending = db
            .begin_sync_pull_response(&scope.endpoint, SYNC_GENERATION, &body, &[])
            .unwrap();
        let a = app.lock_recover();
        assert!(
            commit_sync_response(&app, &scope, pending)
                .unwrap()
                .is_none()
        );
        drop(a);
        assert!(!db.pr_exists("o/r", 3).unwrap());
    }

    #[test]
    fn sync_commit_is_ordered_before_a_later_generation_change() {
        let app = Arc::new(Mutex::new(App::new(
            Config::default(),
            Db::open_memory().unwrap(),
        )));
        app.lock_recover().cfg.active_profile = "sync-commit-order-test".into();
        let scope = work_scope(&app.lock_recover());
        let db = app.lock_recover().db.clone().unwrap();
        let body = serde_json::json!({
            "prs": [{"repo": "o/r", "number": 1, "title": "committed", "head_sha": "h1"}],
            "reviews": [], "todos": [], "server_time": "cursor-1"
        });
        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let release_rx = Mutex::new(release_rx);
        SYNC_COMMIT_TEST_HOOK
            .set(Box::new(move |scope| {
                if scope.profile == "sync-commit-order-test" {
                    entered_tx.send(()).unwrap();
                    release_rx.lock_recover().recv().unwrap();
                }
            }))
            .ok();
        let commit = {
            let app = app.clone();
            let scope = scope.clone();
            let db = db.clone();
            std::thread::spawn(move || {
                let pending = db
                    .begin_sync_pull_response(&scope.endpoint, SYNC_GENERATION, &body, &[])
                    .unwrap();
                commit_sync_response(&app, &scope, pending).unwrap()
            })
        };
        entered_rx.recv().unwrap();
        assert!(app.try_lock().is_ok());
        assert!(SYNC_RESPONSE_COMMIT.try_write().is_err());

        let (switch_started_tx, switch_started_rx) = mpsc::channel();
        let (switch_done_tx, switch_done_rx) = mpsc::channel();
        let switch = {
            let app = app.clone();
            std::thread::spawn(move || {
                switch_started_tx.send(()).unwrap();
                let mut a = app.lock_recover();
                a.cfg.active_profile = "other".into();
                bump_generation(&mut a);
                a.cfg.active_profile = "sync-commit-order-test".into();
                bump_generation(&mut a);
                drop(a);
                switch_done_tx.send(()).unwrap();
            })
        };
        switch_started_rx.recv().unwrap();
        assert!(switch_done_rx.try_recv().is_err());
        release_tx.send(()).unwrap();
        assert!(commit.join().unwrap().is_some());
        switch.join().unwrap();
        switch_done_rx.recv().unwrap();
        assert!(db.pr_exists("o/r", 1).unwrap());
        assert_ne!(
            scope.generation,
            app.lock_recover().profile_generation,
            "the ABA switch must complete after the already-validated commit"
        );
    }

    #[test]
    fn push_acknowledgements_split_applied_conflict_and_pending_fields() {
        let outbox = vec![(
            1,
            serde_json::json!({
                "repo": "o/r", "number": 1, "priority": 7, "pinned": 1,
                "status": "local", "client_updated_at": "t"
            }),
        )];
        let response = serde_json::json!({
            "applied": [{"repo": "o/r", "number": 1, "fields": ["priority"]}],
            "conflicts": [{
                "repo": "o/r", "number": 1, "server_values": {"status": "reviewed"}
            }]
        });
        let accepted = accepted_push_snapshot(&outbox, &response);
        assert!(accepted.remove.is_empty());
        assert_eq!(accepted.replay.len(), 1);
        assert_eq!(accepted.replay[0].1["priority"], 7);
        assert!(accepted.replay[0].1.get("status").is_none());
        assert!(accepted.replay[0].1.get("pinned").is_none());
        assert_eq!(accepted.rewrite.len(), 1);
        assert_eq!(accepted.rewrite[0].1["pinned"], 1);
        assert_eq!(accepted.rewrite[0].1["client_updated_at"], "t");
        assert!(accepted.rewrite[0].1.get("priority").is_none());
        assert!(accepted.rewrite[0].1.get("status").is_none());
    }

    #[test]
    fn sync_pushes_first_and_pull_preserves_pending_scoped_changes() {
        use std::io::{Read, Write};

        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let requests = Arc::new(Mutex::new(Vec::<(String, String)>::new()));
        let requests2 = requests.clone();
        let server = std::thread::spawn(move || {
            for index in 0..2 {
                let (mut stream, _) = listener.accept().unwrap();
                let mut request = Vec::new();
                let mut buffer = [0_u8; 4096];
                let (header_end, content_length) = loop {
                    let read = stream.read(&mut buffer).unwrap();
                    assert!(read > 0);
                    request.extend_from_slice(&buffer[..read]);
                    if let Some(end) = request
                        .windows(4)
                        .position(|window| window == b"\r\n\r\n")
                        .map(|position| position + 4)
                    {
                        let headers = String::from_utf8_lossy(&request[..end]);
                        let length = headers
                            .lines()
                            .find_map(|line| {
                                let (name, value) = line.split_once(':')?;
                                name.eq_ignore_ascii_case("content-length")
                                    .then(|| value.trim().parse::<usize>().unwrap())
                            })
                            .unwrap_or(0);
                        break (end, length);
                    }
                };
                while request.len() < header_end + content_length {
                    let read = stream.read(&mut buffer).unwrap();
                    assert!(read > 0);
                    request.extend_from_slice(&buffer[..read]);
                }
                let request = String::from_utf8(request).unwrap();
                let (head, body) = request.split_once("\r\n\r\n").unwrap();
                requests2
                    .lock_recover()
                    .push((head.lines().next().unwrap().to_string(), body.to_string()));
                let response = if index == 0 {
                    serde_json::json!({
                        "applied": [{"repo": "o/r", "number": 1, "fields": ["priority"]}],
                        "conflicts": [{
                            "repo": "o/r", "number": 1,
                            "server_values": {"status": "reviewed"}
                        }]
                    })
                } else {
                    serde_json::json!({
                        "prs": [{
                            "repo": "o/r", "number": 1, "title": "server",
                            "head_sha": "h1", "priority": 9, "pinned": 9, "status": "pending"
                        }],
                        "reviews": [],
                        "todos": [],
                        "server_time": "cursor-new"
                    })
                };
                let body = response.to_string();
                write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                )
                .unwrap();
            }
        });

        let app = Arc::new(Mutex::new(App::new(
            Config::default(),
            Db::open_memory().unwrap(),
        )));
        let scope = {
            let mut a = app.lock_recover();
            a.cfg.server_url = url;
            a.cfg.sync_token = "tok".into();
            a.cfg.active_profile = "default".into();
            refresh_generation(&mut a);
            let scope = work_scope(&a);
            a.db.as_ref()
                .expect("local backend database")
                .upsert_pr(&serde_json::json!({
                    "repo": "o/r", "number": 1, "title": "local", "head_sha": "h1",
                    "priority": 1, "status": "pending"
                }))
                .unwrap();
            a.db.as_ref()
                .expect("local backend database")
                .local_pr_update_scoped(
                    &scope.endpoint,
                    scope.generation as i64,
                    "o/r",
                    1,
                    "priority",
                    &serde_json::json!(1),
                )
                .unwrap();
            a.db.as_ref()
                .expect("local backend database")
                .local_pr_update_scoped(
                    &scope.endpoint,
                    scope.generation as i64 + 100,
                    "o/r",
                    1,
                    "priority",
                    &serde_json::json!(7),
                )
                .unwrap();
            a.db.as_ref()
                .expect("local backend database")
                .local_pr_update_scoped(
                    &scope.endpoint,
                    scope.generation as i64,
                    "o/r",
                    1,
                    "pinned",
                    &serde_json::json!(1),
                )
                .unwrap();
            a.db.as_ref()
                .expect("local backend database")
                .local_pr_update_scoped(
                    &scope.endpoint,
                    scope.generation as i64,
                    "o/r",
                    1,
                    "status",
                    &serde_json::json!("local"),
                )
                .unwrap();
            a.db.as_ref()
                .expect("local backend database")
                .upsert_local_review_scoped(
                    &scope.endpoint,
                    scope.generation as i64,
                    &serde_json::json!({
                        "repo": "o/r", "number": 1, "head_sha": "local-head",
                        "summary": "local review", "reviewed_at": "2026-01-01T00:00:00Z"
                    }),
                )
                .unwrap();
            a.db.as_ref()
                .expect("local backend database")
                .upsert_remote_review(&serde_json::json!({
                    "repo": "o/r", "number": 1, "head_sha": "remote-head",
                    "summary": "remote review", "reviewed_at": "2026-01-01T00:00:00Z"
                }))
                .unwrap();
            scope
        };
        let sc = sync::SyncClient::new(&app.lock_recover().cfg);
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            let (msg_tx, _msg_rx) = mpsc::channel();
            let (cmd_tx, _cmd_rx) = tokio::sync::mpsc::unbounded_channel();
            do_sync(&app, &sc, &msg_tx, &cmd_tx, "default").await;
        });
        server.join().unwrap();

        let requests = requests.lock_recover();
        assert!(requests[0].0.starts_with("POST "));
        assert!(requests[0].0.contains("/sync_push"));
        assert!(requests[1].0.starts_with("GET "));
        assert!(requests[1].0.contains("/sync_pull"));
        let pushed: Value = serde_json::from_str(&requests[0].1).unwrap();
        assert_eq!(pushed["prs_updates"][0]["priority"], 7);
        let reviews = pushed["reviews_new"].as_array().unwrap();
        assert_eq!(reviews.len(), 1);
        assert_eq!(reviews[0]["head_sha"], "local-head");
        drop(requests);

        let a = app.lock_recover();
        let row = &a
            .db
            .as_ref()
            .expect("local backend database")
            .list_prs(&[])
            .unwrap()[0];
        assert_eq!(row["priority"], 7);
        assert_eq!(row["pinned"], 1);
        assert_eq!(row["status"], "pending");
        assert_eq!(
            a.db.as_ref()
                .expect("local backend database")
                .get_cursor_scoped(&scope.endpoint, SYNC_GENERATION)
                .unwrap()
                .as_deref(),
            Some("cursor-new")
        );
        let pending =
            a.db.as_ref()
                .expect("local backend database")
                .outbox_drain_for_sync(&scope.endpoint)
                .unwrap();
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].1["pinned"], 1);
        assert!(pending[0].1.get("priority").is_none());
        assert!(pending[0].1.get("status").is_none());
        assert!(
            a.db.as_ref()
                .expect("local backend database")
                .unpushed_reviews_for_sync(&scope.endpoint)
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn global_reload_invalidates_rows_without_forcing_detail_open() {
        let app = Arc::new(Mutex::new(App::new(
            Config::default(),
            Db::open_memory().unwrap(),
        )));
        {
            let mut a = app.lock_recover();
            a.db.as_ref()
                .expect("local backend database")
                .upsert_pr(&serde_json::json!({
                    "repo": "o/r", "number": 7, "title": "local edit", "author": "a",
                    "head_sha": "h1", "priority": 3, "pinned": 1, "status": "reviewed"
                }))
                .unwrap();
            a.db.as_ref()
                .expect("local backend database")
                .put_diff_for_head(
                    "o/r",
                    7,
                    "h1",
                    "diff --git a/a b/a\n--- a/a\n+++ b/a\n@@ -1 +1 @@\n-old\n+new\n",
                )
                .unwrap();
            a.selected = Some(("o/r".into(), 7));
        }
        let (msg_tx, msg_rx) = mpsc::channel();
        let (cmd_tx, mut cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        reload_rows_global_impl(&app, |msg| send(&msg_tx, msg));
        let Msg::Rows(rows) = msg_rx.try_recv().unwrap() else {
            panic!("global reload must emit Rows");
        };
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["priority"], 3);
        assert_eq!(rows[0]["pinned"], 1);
        assert!(msg_rx.try_recv().is_err());

        app.lock_recover().rows.clear();
        open_drawer_work(&app, &msg_tx, &cmd_tx, "o/r".into(), 7, false);
        assert!(cmd_rx.try_recv().is_err());
        let Msg::Panel(panel) = msg_rx.try_recv().unwrap() else {
            panic!("refetch=false must reassemble the native panel");
        };
        assert_eq!(panel.repo, "o/r");
        assert_eq!(panel.number, 7);
        assert_eq!(panel.title, "local edit");
        assert_eq!(panel.priority, 3);
        assert!(panel.pinned);
        assert_eq!(panel.head_sha, "h1");
        assert!(matches!(msg_rx.try_recv().unwrap(), Msg::DiffParsed { .. }));
    }

    fn while_db_locked_assert_app_lock_free<T>(
        app: &Arc<Mutex<App>>,
        work: impl FnOnce() -> T + Send + 'static,
    ) -> T
    where
        T: Send + 'static,
    {
        let db = app
            .lock_recover()
            .db
            .clone()
            .expect("local backend database");
        let connection = db.conn();
        let (started_tx, started_rx) = mpsc::channel();
        let handle = std::thread::spawn(move || {
            started_tx.send(()).unwrap();
            work()
        });
        started_rx.recv().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(50));
        let app_lock_free = app.try_lock().is_ok();
        drop(connection);
        let result = handle.join().unwrap();
        assert!(app_lock_free, "DB wait must not hold the App mutex");
        result
    }

    #[test]
    fn db_reads_wait_without_holding_app_lock() {
        let app = Arc::new(Mutex::new(App::new(
            Config::default(),
            Db::open_memory().unwrap(),
        )));
        app.lock_recover()
            .db
            .as_ref()
            .expect("local backend database")
            .upsert_pr(&serde_json::json!({
                "repo": "o/r", "number": 7, "title": "cached", "author": "a",
                "head_sha": "h1", "priority": 3, "status": "pending"
            }))
            .unwrap();

        let (msg_tx, msg_rx) = mpsc::channel();
        let app2 = app.clone();
        while_db_locked_assert_app_lock_free(&app, move || {
            reload_rows_global_impl(&app2, move |msg| msg_tx.send(msg).unwrap());
        });
        assert!(matches!(msg_rx.try_recv().unwrap(), Msg::Rows(_)));

        let app2 = app.clone();
        let snapshot = while_db_locked_assert_app_lock_free(&app, move || {
            assemble_detail(&app2, "o/r", 7).unwrap().unwrap()
        });
        assert_eq!(snapshot.panel.title, "cached");
        assert_eq!(snapshot.panel.priority, 3);
    }

    #[test]
    fn sync_response_sql_waits_without_holding_app_lock() {
        let app = Arc::new(Mutex::new(App::new(
            Config::default(),
            Db::open_memory().unwrap(),
        )));
        let app2 = app.clone();
        while_db_locked_assert_app_lock_free(&app, move || {
            let db = app2.lock_recover().db.clone().unwrap();
            let body = serde_json::json!({
                "prs": [{"repo": "o/r", "number": 9, "title": "rollback", "head_sha": "h1"}],
                "reviews": [], "todos": [], "server_time": "cursor"
            });
            let pending = db.begin_sync_pull_response("", 0, &body, &[]).unwrap();
            drop(pending);
        });
        let db = app.lock_recover().db.clone().unwrap();
        assert!(!db.pr_exists("o/r", 9).unwrap());
    }

    #[test]
    fn needs_you_preserves_clarification_kind() {
        let app = Arc::new(Mutex::new(App::new(
            Config::default(),
            Db::open_memory().unwrap(),
        )));
        let guard = app.lock_recover();
        let db = guard.db.as_ref().expect("local backend database");
        db.upsert_pr(&serde_json::json!({
            "repo": "o/r", "number": 1, "title": "t", "head_sha": "h1"
        }))
        .unwrap();
        let run_id = db
            .enqueue_agent_review("o/r", 1, "initial", "b", "h1", None, "w")
            .unwrap();
        assert!(db.mark_agent_run_running(run_id).unwrap());
        let report: pr_desk_rs::agent_review::AgentReport =
            serde_json::from_value(serde_json::json!({
                "schema_version": 1,
                "repo": "o/r", "number": 1, "base_sha": "b", "head_sha": "h1",
                "parent_head_sha": null, "scope_complete": true, "verdict": "needs_discussion",
                "summary": "s", "validation": "v", "findings": [], "resolved_findings": [],
                "decision": {
                    "kind": "clarification", "title": "Choose", "context": "Why",
                    "options": [
                        {"id": "a", "label": "A", "detail": "", "recommended": true},
                        {"id": "b", "label": "B", "detail": "", "recommended": false}
                    ],
                    "review_event": null, "merge_method": null
                }
            }))
            .unwrap();
        assert!(db.apply_agent_report(run_id, &report).unwrap());
        drop(guard);
        let rows = load_needs_you_rows(&app).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].kind, "decision");
        assert_eq!(rows[0].decision_kind, "clarification");
    }

    #[tokio::test]
    async fn failed_field_update_reloads_authoritative_rows_and_reports_error() {
        let app = Arc::new(Mutex::new(App::new(
            Config::default(),
            Db::open_memory().unwrap(),
        )));
        {
            let mut a = app.lock_recover();
            a.db.as_ref()
                .expect("local backend database")
                .upsert_pr(&serde_json::json!({
                    "repo": "o/r", "number": 1, "title": "t", "head_sha": "h1", "pinned": 0
                }))
                .unwrap();
            a.rows = vec![serde_json::json!({
                "repo": "o/r", "number": 1, "title": "optimistic", "pinned": 1
            })];
        }
        let (msg_tx, msg_rx) = mpsc::channel();
        update_prs(
            &app,
            &msg_tx,
            vec![("o/r".into(), 1)],
            vec![("unknown".into(), Value::from(1))],
        );

        let Msg::Rows(rows) = msg_rx.try_recv().unwrap() else {
            panic!("failed update must reload Rows");
        };
        assert_eq!(rows[0]["title"], "t");
        assert_eq!(rows[0]["pinned"], 0);
        let Msg::Status(error) = msg_rx.try_recv().unwrap() else {
            panic!("failed update must report an error");
        };
        assert!(error.contains("1 failed"));
        assert!(error.contains("unknown"));
        assert_eq!(app.lock_recover().rows, rows);
    }

    fn insert_agent_command_records(db: &Db, number: i64) -> (i64, i64) {
        db.conn()
            .execute(
                "INSERT INTO agent_findings(
                    repo, number, fingerprint, severity, path, title, status, human_status
                 ) VALUES ('o/r', ?1, 'finding-key', 'warning', 'src/lib.rs', 'finding title', 'open', 'undecided')",
                rusqlite::params![number],
            )
            .unwrap();
        let finding_id = db.conn().last_insert_rowid();
        db.conn()
            .execute(
                "INSERT INTO agent_decisions(
                    repo, number, kind, title, context, options_json, status
                 ) VALUES ('o/r', ?1, 'clarification', 'decision title', 'decision context', '[]', 'open')",
                rusqlite::params![number],
            )
            .unwrap();
        (finding_id, db.conn().last_insert_rowid())
    }

    #[test]
    fn agent_mutations_verify_pr_ownership_and_command_scope() {
        let app = Arc::new(Mutex::new(App::new(
            Config::default(),
            Db::open_memory().unwrap(),
        )));
        let (finding_id, decision_id, other_decision) = {
            let a = app.lock_recover();
            let db = a.db.as_ref().expect("local backend database");
            let (finding_id, decision_id) = insert_agent_command_records(db, 1);
            let (_, other_decision) = insert_agent_command_records(db, 2);
            (finding_id, decision_id, other_decision)
        };

        assert!(
            answer_agent_decision_for_pr(&app, "o/r", 1, other_decision, "wrong", None, None,)
                .is_none()
        );
        assert!(
            answer_agent_decision_for_pr(
                &app,
                "o/r",
                1,
                decision_id,
                "stale",
                Some("local"),
                Some(0),
            )
            .is_none()
        );
        let (_, decision) = answer_agent_decision_for_pr(
            &app,
            "o/r",
            1,
            decision_id,
            "yes",
            Some("local"),
            Some(1),
        )
        .expect("owned decision in the current scope");
        assert_eq!(decision["answer"], "yes");

        assert!(
            set_finding_human_status_for_pr(&app, "o/r", 2, finding_id, "accepted", None, None,)
                .is_none()
        );
        assert!(
            set_finding_human_status_for_pr(
                &app,
                "o/r",
                1,
                finding_id,
                "accepted",
                Some("other"),
                Some(1),
            )
            .is_none()
        );
        assert_eq!(
            set_finding_human_status_for_pr(
                &app,
                "o/r",
                1,
                finding_id,
                "accepted",
                Some("local"),
                Some(1),
            )
            .as_deref(),
            Some("local")
        );

        let app = app.lock_recover();
        let db = app.db.as_ref().expect("local backend database");
        let decisions = db.list_agent_decisions("o/r", 2).unwrap();
        assert_eq!(decisions[0]["status"], "open");
        let findings = db.list_agent_findings("o/r", 1).unwrap();
        assert_eq!(findings[0]["human_status"], "accepted");
    }

    #[test]
    fn scoped_agent_commands_cannot_mutate_same_ids_after_profile_aba() {
        let app = Arc::new(Mutex::new(App::new(
            Config::default(),
            Db::open_memory().unwrap(),
        )));
        let (decision_id, finding_id, scope) = {
            let a = app.lock_recover();
            let (finding_id, decision_id) =
                insert_agent_command_records(a.db.as_ref().expect("local backend database"), 1);
            (
                decision_id,
                finding_id,
                (a.cfg.active_profile.clone(), a.profile_generation),
            )
        };
        {
            let mut a = app.lock_recover();
            a.db = Some(Db::open_memory().unwrap());
            let (new_finding_id, new_decision_id) =
                insert_agent_command_records(a.db.as_ref().expect("local backend database"), 1);
            assert_eq!((new_decision_id, new_finding_id), (decision_id, finding_id));
            a.cfg.active_profile = "another".into();
            bump_generation(&mut a);
            a.cfg.active_profile = "local".into();
            bump_generation(&mut a);
        }

        let (profile, generation) = &scope;
        assert!(
            answer_agent_decision_for_pr(
                &app,
                "o/r",
                1,
                decision_id,
                "stale",
                Some(profile),
                Some(*generation),
            )
            .is_none()
        );
        assert!(
            set_finding_human_status_for_pr(
                &app,
                "o/r",
                1,
                finding_id,
                "accepted",
                Some(profile),
                Some(*generation),
            )
            .is_none()
        );

        let a = app.lock_recover();
        let db = a.db.as_ref().expect("local backend database");
        assert_eq!(
            db.list_agent_decisions("o/r", 1).unwrap()[0]["status"],
            "open"
        );
        assert_eq!(
            db.list_agent_findings("o/r", 1).unwrap()[0]["human_status"],
            "undecided"
        );
    }

    #[test]
    fn edit_snapshot_must_match_the_approved_head() {
        let snapshot = github::PrSnapshot {
            repo: "o/r".into(),
            number: 1,
            meta: serde_json::json!({}),
            base_sha: "b1".into(),
            head_sha: "h1".into(),
            diff: String::new(),
            captured_at: String::new(),
        };
        let approved = serde_json::json!({
            "kind": "edit", "base_sha": "b1", "head_sha": "h1"
        });
        assert!(edit_snapshot_is_approved(&approved, &snapshot));
        let stale = serde_json::json!({
            "kind": "edit", "base_sha": "b1", "head_sha": "h0"
        });
        assert!(!edit_snapshot_is_approved(&stale, &snapshot));
    }
}
