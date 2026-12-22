//! PR Desk 桌面端：egui/eframe UI（自 Slint 版全量移植）。
//! 纯逻辑在 lib（pr_desk_rs）与本 crate 的 state.rs；worker.rs 是后台命令循环；
//! 本文件做装配：窗口/字体/主题/托盘/几何记忆/快捷键/消息落地。

mod avatars;
mod backend;
mod kimi_remote;
mod kimi_terminal;
mod native_backdrop;
mod remote;
mod state;
mod system_fonts;
mod theme;
#[cfg(windows)]
mod tray;
mod ui_agent;
mod ui_detail;
mod ui_inbox;
mod ui_list;
mod ui_settings;
mod update_install;
mod web;
mod worker;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tokio::sync::mpsc::UnboundedSender;

use pr_desk_rs::config::{Config, normalize_poll_interval_min};
use pr_desk_rs::db::Db;
use pr_desk_rs::i18n::{tr, trf};

use state::*;

const MAX_PARKED_KIMI_TERMINALS: usize = 2;
const MSG_BUDGET_PER_FRAME: usize = 64;

fn message_supersedes(new: &Msg, previous: &Msg) -> bool {
    match (new, previous) {
        (Msg::Rows(_), Msg::Rows(_)) | (Msg::InboxRows(_), Msg::InboxRows(_)) => true,
        (
            Msg::ReviewProgress { repo, number, .. },
            Msg::ReviewProgress {
                repo: previous_repo,
                number: previous_number,
                ..
            },
        ) => repo == previous_repo && number == previous_number,
        _ => false,
    }
}

fn take_message_batch(rx: &mpsc::Receiver<Msg>, budget: usize) -> (Vec<Msg>, bool) {
    let mut messages = Vec::new();
    let mut received = 0;
    for _ in 0..budget {
        let Ok(msg) = rx.try_recv() else {
            break;
        };
        received += 1;
        if let Some(index) = messages
            .iter()
            .position(|previous| message_supersedes(&msg, previous))
        {
            messages.remove(index);
        }
        messages.push(msg);
    }
    (messages, received == budget && budget > 0)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Action {
    Up,
    Down,
    PageUp,
    PageDown,
    Activate,
    OpenBrowser,
    TogglePinned,
    SetPriority(i64),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Modal {
    Settings,
    ImportUrl,
    CopyPicker,
    DeleteConfirm,
    Onboarding,
}

fn top_modal(
    settings: bool,
    import_url: bool,
    copy_picker: bool,
    delete_confirm: bool,
    onboarding: bool,
) -> Option<Modal> {
    if delete_confirm {
        Some(Modal::DeleteConfirm)
    } else if copy_picker {
        Some(Modal::CopyPicker)
    } else if import_url {
        Some(Modal::ImportUrl)
    } else if settings {
        Some(Modal::Settings)
    } else if onboarding {
        Some(Modal::Onboarding)
    } else {
        None
    }
}

#[derive(Debug)]
struct KimiWorkspaceGeneration {
    root: PathBuf,
    generation: u64,
}

impl KimiWorkspaceGeneration {
    fn new(root: PathBuf) -> Self {
        Self {
            root: workspace_root_identity(&root),
            generation: 0,
        }
    }

    fn set_root(&mut self, root: &std::path::Path) -> bool {
        let root = workspace_root_identity(root);
        if self.root == root {
            return false;
        }
        self.root = root;
        self.generation = self.generation.wrapping_add(1);
        true
    }
}

fn workspace_root_identity(root: &std::path::Path) -> PathBuf {
    std::path::absolute(root).unwrap_or_else(|_| root.to_path_buf())
}

fn notification_id(n: &serde_json::Value) -> Option<&str> {
    n["id"].as_str().filter(|id| !id.is_empty())
}

fn page_rows_for(view_mode: usize, viewport_height: f32) -> i64 {
    let row_height = if view_mode == 0 { 24.0 } else { 30.0 };
    ((viewport_height - 140.0) / row_height).floor().max(1.0) as i64
}

fn action_enabled(view_mode: usize, action: Action) -> bool {
    view_mode == 0 || !matches!(action, Action::TogglePinned | Action::SetPriority(_))
}

fn poll_interval_for(value: u64) -> Duration {
    Duration::from_secs(normalize_poll_interval_min(value) * 60)
}

fn diff_head_matches(
    rows: &[serde_json::Value],
    selected: Option<&(String, i64)>,
    panel_head: Option<&str>,
    repo: &str,
    number: i64,
    head_sha: &str,
) -> bool {
    let selected = selected.is_some_and(|(r, n)| r == repo && *n == number);
    let row_head = rows
        .iter()
        .find(|row| row["repo"].as_str() == Some(repo) && row["number"].as_i64() == Some(number))
        .and_then(|row| row["head_sha"].as_str());
    selected && head_matches(row_head, head_sha) && head_matches(panel_head, head_sha)
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct NotificationPreview {
    id: String,
    index: usize,
    repo: String,
    number: i64,
    kind: String,
    url: String,
    title: String,
    state: String,
    kind_label: String,
}

fn notification_preview(
    rows: &[serde_json::Value],
    selected_id: Option<&str>,
    lang: &str,
) -> Option<NotificationPreview> {
    let id = selected_id?;
    let (index, n) = rows
        .iter()
        .enumerate()
        .find(|(_, n)| notification_id(n) == Some(id))?;
    let url = n["url"].as_str().unwrap_or("").to_string();
    let number = notif_url_number(&url)?;
    let kind = n["kind"].as_str().unwrap_or("").to_string();
    Some(NotificationPreview {
        id: id.to_string(),
        index,
        repo: n["repo"].as_str().unwrap_or("").to_string(),
        number,
        kind_label: notif_kind_label(lang, &kind),
        kind,
        url,
        title: n["title"].as_str().unwrap_or("").to_string(),
        state: n["state"].as_str().unwrap_or("").to_string(),
    })
}

struct ParkedKimiTerminal {
    terminal: kimi_terminal::KimiTerminal,
    context: Option<kimi_terminal::PreparedKimiContext>,
    last_used: Instant,
}

struct RemoteConnectionReady {
    kind: backend::BackendKind,
    name: String,
    cfg: Config,
    app: Arc<Mutex<App>>,
    backend: backend::BackendSession,
    msg_tx: mpsc::Sender<Msg>,
    msg_rx: mpsc::Receiver<Msg>,
}

struct RemoteConnectionCompletion {
    generation: u64,
    result: Result<RemoteConnectionReady, String>,
}

enum RoutedRemoteConnection {
    Current(Result<RemoteConnectionReady, String>),
    Stale(Result<RemoteConnectionReady, String>),
}

struct RemoteConnectionTasks {
    tx: mpsc::Sender<RemoteConnectionCompletion>,
    rx: mpsc::Receiver<RemoteConnectionCompletion>,
    generation: u64,
    active: Option<u64>,
    active_kind: Option<backend::BackendKind>,
}

impl Default for RemoteConnectionTasks {
    fn default() -> Self {
        let (tx, rx) = mpsc::channel();
        Self {
            tx,
            rx,
            generation: 0,
            active: None,
            active_kind: None,
        }
    }
}

impl RemoteConnectionTasks {
    fn spawn(
        &mut self,
        kind: backend::BackendKind,
        ctx: &egui::Context,
        work: impl FnOnce() -> Result<RemoteConnectionReady, String> + Send + 'static,
    ) {
        self.generation = self.generation.wrapping_add(1);
        let generation = self.generation;
        self.active = Some(generation);
        self.active_kind = Some(kind);
        let tx = self.tx.clone();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let result = work();
            let _ = tx.send(RemoteConnectionCompletion { generation, result });
            ctx.request_repaint();
        });
    }

    fn invalidate(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.active = None;
        self.active_kind = None;
    }

    fn is_connecting(&self) -> bool {
        self.active.is_some()
    }

    fn pending_kind(&self) -> Option<backend::BackendKind> {
        self.active_kind
    }

    fn route(&mut self, completion: RemoteConnectionCompletion) -> RoutedRemoteConnection {
        if self.active == Some(completion.generation) {
            self.active = None;
            self.active_kind = None;
            RoutedRemoteConnection::Current(completion.result)
        } else {
            RoutedRemoteConnection::Stale(completion.result)
        }
    }

    fn poll(&mut self) -> Option<RoutedRemoteConnection> {
        self.rx
            .try_recv()
            .ok()
            .map(|completion| self.route(completion))
    }
}

fn dispose_in_background<T: Send + 'static>(value: T) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || drop(value))
}

fn shutdown_backend_in_background(
    mut backend: backend::BackendSession,
) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || backend.shutdown())
}

pub(crate) fn stop_web_in_background(server: web::EmbeddedServer) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        if let Err(error) = server.stop() {
            tracing::warn!("停止 Web UI 失败: {error}");
        }
    })
}

struct WebStopTasks {
    tx: mpsc::Sender<Result<(), String>>,
    rx: mpsc::Receiver<Result<(), String>>,
    pending: usize,
}

impl Default for WebStopTasks {
    fn default() -> Self {
        let (tx, rx) = mpsc::channel();
        Self { tx, rx, pending: 0 }
    }
}

impl WebStopTasks {
    fn start(&mut self, server: web::EmbeddedServer, ctx: Option<&egui::Context>) {
        self.start_with(ctx, move || {
            server.stop().map_err(|error| error.to_string())
        });
    }

    fn start_with(
        &mut self,
        ctx: Option<&egui::Context>,
        stop: impl FnOnce() -> Result<(), String> + Send + 'static,
    ) {
        self.pending += 1;
        let tx = self.tx.clone();
        let ctx = ctx.cloned();
        std::thread::spawn(move || {
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(stop))
                .unwrap_or_else(|_| Err("embedded web server stop panicked".into()));
            let _ = tx.send(result);
            if let Some(ctx) = ctx {
                ctx.request_repaint();
            }
        });
    }

    fn is_stopping(&self) -> bool {
        self.pending != 0
    }

    fn route(&mut self, completion: Result<(), String>) -> Result<(), String> {
        self.pending = self
            .pending
            .checked_sub(1)
            .expect("web stop completion without a pending stop");
        completion
    }

    fn poll(&mut self) -> Option<Result<(), String>> {
        let completion = self.rx.try_recv().ok()?;
        Some(self.route(completion))
    }
}

fn reset_update_task_state(
    checking: &mut bool,
    preparing: &mut bool,
    status: &mut Option<pr_desk_rs::update::UpdateStatus>,
    prepared: &mut Option<update_install::PreparedUpdate>,
    error: &mut String,
) {
    *checking = false;
    *preparing = false;
    *status = None;
    *prepared = None;
    error.clear();
}

fn discard_remote_connection(
    result: Result<RemoteConnectionReady, String>,
) -> Option<std::thread::JoinHandle<()>> {
    result
        .ok()
        .map(|ready| shutdown_backend_in_background(ready.backend))
}

fn remote_connection_config(
    latest: &Config,
    requested: &Config,
    remote_active_profile: &str,
) -> anyhow::Result<Config> {
    let mut cfg = latest.clone();
    cfg.upsert_remote_backend(
        &requested.remote_backend_name,
        &requested.remote_backend_url,
        &requested.remote_backend_token,
    )?;
    cfg.backend_mode = "remote".into();
    cfg.active_profile = remote_active_profile.into();
    Ok(cfg)
}

fn local_connection_config(latest: &Config, requested: &Config) -> Config {
    let mut cfg = latest.clone();
    cfg.backend_mode = "local".into();
    cfg.active_profile = requested.active_profile.clone();
    cfg
}

/// UI 侧即时状态（App 是业务状态；这里是面板/弹窗/表单等展示态）。
pub struct EguiApp {
    pub app: Arc<Mutex<App>>,
    pub cmd_tx: UnboundedSender<Cmd>,
    pub msg_rx: mpsc::Receiver<Msg>,
    pub(crate) backend: Option<backend::BackendSession>,
    pub md_cache: egui_commonmark::CommonMarkCache,
    pub last_poll: Instant,
    pub cfg_path: PathBuf,
    pub backdrop: native_backdrop::NativeBackdrop,
    // ── 视图 ──
    pub view_mode: usize, // 0 列表 / 1 Inbox
    pub profile_names: Vec<String>,
    pub filter_buf: String, // 顶栏搜索框文本（编辑即写回 App.filter 并重算视图）
    /// 列表列宽（表头拖拽调宽；标题列弹性不占位）。不持久化，退出重置默认。
    pub col_widths: Vec<f32>,
    /// Files tab 的 FetchDiff 去重标记（打开面板已按需拉过则不再补发）
    pub diff_requested: Option<(String, i64)>,
    /// 列宽拖拽发生时刻（拖拽后松开那一下不得触发表头排序点击）
    pub header_drag_at: Option<std::time::Instant>,
    // ── 详情面板 ──
    pub panel: Option<PanelData>,
    pub diff_files: Vec<DiffFileData>,
    pub panel_tab: usize,
    pub panel_width_cur: f32,
    pub review_run_started: Option<Instant>,
    pub agent_confirm: Option<(i64, String)>,
    pub next_kimi_request_id: u64,
    pub kimi_terminal: Option<kimi_terminal::KimiTerminal>,
    pub kimi_terminal_error: String,
    pub kimi_terminal_preparing: bool,
    pub kimi_prepare_id: u64,
    pub kimi_context: Option<kimi_terminal::PreparedKimiContext>,
    pub kimi_key: Option<kimi_terminal::KimiKey>,
    kimi_terminal_cache: HashMap<kimi_terminal::KimiKey, ParkedKimiTerminal>,
    kimi_workspace: KimiWorkspaceGeneration,
    // ── Inbox ──
    pub inbox_loading: bool,
    inbox_sel_id: Option<String>,
    // UI 兼容下标只由 inbox_sel_id 派生；刷新/过滤后不能独立保存。
    pub inbox_sel: Option<usize>,
    pub nd_open: bool,
    pub nd_tab: usize, // 预览面板 tab：0 会话 / 1 Files（切通知重置为 0，随主面板习惯）
    pub nd_epoch: u64, // 每激活一条通知 +1：滚动区 salt 带它 → 重开回顶部
    pub nd_title: String,
    pub nd_kind: String,
    pub nd_kind_label: String,
    pub nd_state: String,
    pub nd_loading: bool,
    pub nd_convo: Vec<PlainConvoEntry>,
    pub nd_files: Vec<(String, i64, i64)>,
    pub nd_diff: Vec<DiffFileData>,
    pub mar_confirm: Option<Instant>, // 「全部已读」两步确认（3s 超时还原）
    // ── 设置 ──
    pub settings_open: bool,
    pub settings_reset_geometry: bool,
    pub settings_tab: usize,
    pub settings_profile: String,
    pub s_backend_name: String,
    pub s_backend_url: String,
    pub s_backend_token: String,
    pub remote_backend_active_name: Option<String>,
    remote_connections: RemoteConnectionTasks,
    pub local_active_profile: String,
    pub s_server: String,
    pub s_sync_token: String,
    pub s_ak: String,
    pub s_gh_token: String,
    pub s_proxy: String,
    pub s_repos: String,
    pub s_poll: i64,
    pub s_llm_base: String,
    pub s_llm_key: String,
    pub s_llm_model: String,
    pub s_ocr_path: String,
    pub s_review_conc: i64,
    pub s_auto_review_on_insert: bool,
    pub s_auto_agent_rereview: bool,
    pub s_agent_review_conc: i64,
    pub s_kimi_cli_path: String,
    pub s_kimi_workspace_root: String,
    pub s_glass_wallpaper_path: String,
    pub s_glass_wallpaper_opacity: f32,
    pub s_web_bind: String,
    pub s_web_port: u16,
    pub s_web_token: String,
    pub s_web_kimi: bool,
    pub(crate) web_server: Option<web::EmbeddedServer>,
    web_stops: WebStopTasks,
    pub s_review_prompt: String,
    pub s_prompt_loading: bool,
    pub dialog_error: String,
    pub model_list: Vec<String>,
    pub model_list_open: bool,
    pub adding_profile: bool,
    pub add_profile_name: String,
    pub del_confirm: Option<(String, Instant)>, // 档案删除两步确认（3s 超时还原）
    pub database_busy: bool,
    pub last_database_export: Option<PathBuf>,
    pub import_database_source: Option<PathBuf>,
    pub import_profile_name: String,
    pub gh_token_from_env: bool,
    // ── 应用更新 ──
    pub update_build: pr_desk_rs::update::BuildInfo,
    pub update_checking: bool,
    pub update_preparing: bool,
    pub update_status: Option<pr_desk_rs::update::UpdateStatus>,
    pub update_prepared: Option<update_install::PreparedUpdate>,
    pub update_error: String,
    // ── 引导 ──
    pub onboarding_dismissed: bool,
    // ── URL 导入 ──
    pub import_url_open: bool,
    pub import_url_buf: String,
    // ── 托盘 ──
    #[cfg(windows)]
    pub tray: Option<tray::Tray>,
    #[cfg(windows)]
    tray_msg_tx: mpsc::Sender<Msg>,
    #[cfg(windows)]
    tray_ctx: egui::Context,
    pub allow_close: bool,
    /// 键盘导航后请求列表滚动到该行（渲染时消费）
    pub scroll_to: Option<(String, i64)>,
    pub inbox_scroll_to: Option<usize>,
    /// 「复制到档案…」目标选择弹层开关（选择集在点中目标时现取，防弹层期间选择变了）
    pub copy_picker_open: bool,
    /// 「删除…」确认框内容（repo, number, title 快照；仅 local 档案可进入）
    pub delete_confirm: Option<Vec<(String, i64, String)>>,
    /// 首帧几何钳制是否已执行（clamp_geometry_once）
    pub geom_clamped: bool,
}

impl EguiApp {
    pub fn lang(&self) -> String {
        self.app.lock_recover().cfg.language.clone()
    }

    /// 首帧几何钳制：记忆的窗口尺寸是在别的（更大）显示器上存的时，窗口下缘会掉出
    /// 当前屏幕——底部的多选操作条和状态栏整体不可见（用户「下方的功能框没有出现」
    /// 的主因）。builder 的 clamp_size_to_monitor_size 钳的是「最大的显示器」，窗口
    /// 实际开在当前显示器上仍可能超高——这里按当前显示器再钳一次并把位置拉回屏内。
    fn clamp_geometry_once(&mut self, ctx: &egui::Context) {
        if self.geom_clamped {
            return;
        }
        let (monitor, outer, inner) = ctx.input(|i| {
            (
                i.viewport().monitor_size,
                i.viewport().outer_rect,
                i.viewport().inner_rect,
            )
        });
        let (Some(mon), Some(out), Some(inner)) = (monitor, outer, inner) else {
            return;
        }; // 首帧可能还没探测到，下帧再试
        self.geom_clamped = true;
        // 按外框（含标题栏）钳制：内框目标高 = 显示器 94% − 窗框占用
        let chrome = (out.height() - inner.height()).max(0.0);
        let chrome_w = (out.width() - inner.width()).max(0.0);
        let max_inner_w = mon.x * 0.96 - chrome_w;
        let max_inner_h = mon.y * 0.94 - chrome;
        let mut size = egui::vec2(inner.width(), inner.height());
        let mut pos = egui::pos2(out.left(), out.top());
        let mut changed = false;
        if size.x > max_inner_w {
            size.x = max_inner_w;
            changed = true;
        }
        if size.y > max_inner_h {
            size.y = max_inner_h;
            changed = true;
        }
        if pos.x + size.x + chrome_w > mon.x {
            pos.x = (mon.x - size.x - chrome_w).max(0.0);
            changed = true;
        }
        if pos.y + size.y + chrome > mon.y {
            pos.y = (mon.y - size.y - chrome).max(0.0);
            changed = true;
        }
        if pos.x < 0.0 {
            pos.x = 0.0;
            changed = true;
        }
        if pos.y < 0.0 {
            pos.y = 0.0;
            changed = true;
        }
        if changed {
            tracing::info!("窗口几何钳制到当前显示器: {size:?} @{pos:?}（原外框 {out:?}）");
            ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(size));
            ctx.send_viewport_cmd(egui::ViewportCommand::OuterPosition(pos));
        }
    }

    /// 状态栏临时消息：覆盖显示，6 秒后自动清除（恢复「已同步 X 前」等常态文本）。
    /// 竞态守卫：每条消息递增 status_gen，到期清除时序号不匹配则不清（防旧定时器清新消息）。
    pub fn set_transient_status(&self, s: String) {
        let mut a = self.app.lock_recover();
        a.status_msg = s;
        a.status_gen = a.status_gen.wrapping_add(1);
        a.status_msg_at = Some(Instant::now());
    }

    /// 状态栏临时消息 6s 自动清除（egui 版：update 里检查时刻，替代 Slint Timer）。
    fn transient_tick(&self) {
        let mut clear = false;
        {
            let a = self.app.lock_recover();
            if let Some(at) = a.status_msg_at {
                if at.elapsed() > Duration::from_secs(6) && !a.status_msg.is_empty() {
                    clear = true;
                }
            }
        }
        if clear {
            let mut a = self.app.lock_recover();
            // 再校验：持锁期间可能有新消息进来（status_msg_at 已更新则不清）
            if let Some(at) = a.status_msg_at {
                if at.elapsed() > Duration::from_secs(6) {
                    a.status_msg.clear();
                    a.status_msg_at = None;
                }
            }
        }
    }

    pub fn save_config(&self, cfg: &Config) -> anyhow::Result<()> {
        let mut disk = cfg.clone();
        if disk.backend_mode == "remote" {
            disk.active_profile = self.local_active_profile.clone();
        }
        disk.save(&self.cfg_path)
    }

    fn backend_failure(&mut self, message: String) -> bool {
        self.dialog_error = message.clone();
        self.set_transient_status(message);
        false
    }

    fn backend_kind(&self) -> backend::BackendKind {
        self.backend.as_ref().expect("backend installed").kind()
    }

    fn install_backend(
        &mut self,
        app: Arc<Mutex<App>>,
        backend: backend::BackendSession,
        msg_rx: mpsc::Receiver<Msg>,
    ) {
        self.cmd_tx = backend.cmd_tx();
        self.app = app;
        if let Some(previous) = self.backend.replace(backend) {
            let _ = shutdown_backend_in_background(previous);
        }
        self.msg_rx = msg_rx;
        self.profile_names = self.app.lock_recover().cfg.profile_names();
        self.filter_buf.clear();
        self.panel = None;
        self.diff_files.clear();
        self.diff_requested = None;
        self.review_run_started = None;
        self.agent_confirm = None;
        let active_terminal = self.kimi_terminal.take();
        let parked_terminals = std::mem::take(&mut self.kimi_terminal_cache);
        if active_terminal.is_some() || !parked_terminals.is_empty() {
            let _ = dispose_in_background((active_terminal, parked_terminals));
        }
        self.kimi_terminal_error.clear();
        self.kimi_terminal_preparing = false;
        self.kimi_context = None;
        self.kimi_key = None;
        self.inbox_sel_id = None;
        self.inbox_sel = None;
        self.inbox_scroll_to = None;
        self.nd_open = false;
        self.nd_loading = false;
        self.clear_notification_content();
        self.inbox_loading = false;
        self.delete_confirm = None;
        self.copy_picker_open = false;
        self.database_busy = false;
        self.import_database_source = None;
        self.s_prompt_loading = false;
        self.model_list.clear();
        self.model_list_open = false;
        reset_update_task_state(
            &mut self.update_checking,
            &mut self.update_preparing,
            &mut self.update_status,
            &mut self.update_prepared,
            &mut self.update_error,
        );
        self.last_poll = Instant::now();
    }

    pub(crate) fn web_stopping(&self) -> bool {
        self.web_stops.is_stopping()
    }

    pub(crate) fn stop_web_server(
        &mut self,
        server: web::EmbeddedServer,
        ctx: Option<&egui::Context>,
    ) {
        self.web_stops.start(server, ctx);
    }

    pub(crate) fn stop_web(&mut self, ctx: &egui::Context) {
        if let Some(server) = self.web_server.take() {
            self.stop_web_server(server, Some(ctx));
        }
    }

    fn poll_web_stops(&mut self) {
        while let Some(result) = self.web_stops.poll() {
            if let Err(error) = result {
                let lang = self.lang();
                let message = trf(&lang, "web_stop_failed", &[&error]);
                self.dialog_error = message.clone();
                self.set_transient_status(message);
            }
        }
    }

    fn stop_web_for_backend_switch(&mut self, ctx: &egui::Context) {
        self.stop_web(ctx);
    }

    pub fn remote_connection_in_progress(&self) -> bool {
        self.remote_connections.is_connecting()
    }

    pub fn connect_remote(&mut self, ctx: &egui::Context) -> bool {
        if self.remote_connection_in_progress() {
            return true;
        }
        let name = self.s_backend_name.trim().to_string();
        if !pr_desk_rs::config::valid_profile_name(&name) {
            let lang = self.lang();
            let key = if name.is_empty() {
                "backend_name_required"
            } else {
                "backend_name_invalid"
            };
            return self.backend_failure(tr(&lang, key).into());
        }
        let url = match pr_desk_rs::config::normalize_remote_backend_url(&self.s_backend_url) {
            Ok(url) => url,
            Err(error) => return self.backend_failure(error.to_string()),
        };
        let token = self.s_backend_token.trim().to_string();
        if let Err(error) = pr_desk_rs::config::validate_remote_backend_token(&token) {
            return self.backend_failure(error.to_string());
        }
        let mut candidate_cfg = self.app.lock_recover().cfg.clone();
        if let Err(error) = candidate_cfg.upsert_remote_backend(&name, &url, &token) {
            return self.backend_failure(error.to_string());
        }
        candidate_cfg.backend_mode = "remote".into();
        candidate_cfg.active_profile = self.local_active_profile.clone();
        let options = match remote::RemoteOptions::from_config(&candidate_cfg) {
            Ok(options) => options,
            Err(error) => return self.backend_failure(error.to_string()),
        };
        let candidate_app = Arc::new(Mutex::new(App::new(candidate_cfg.clone(), None)));
        let (msg_tx, msg_rx) = mpsc::channel();
        let candidate_ctx = ctx.clone();
        self.remote_connections
            .spawn(backend::BackendKind::Remote, ctx, move || {
                let candidate = backend::BackendSession::remote_candidate(
                    candidate_app.clone(),
                    msg_tx.clone(),
                    candidate_ctx,
                    options,
                )
                .map_err(|error| format!("Remote connection failed: {error:#}"))?;
                Ok(RemoteConnectionReady {
                    kind: backend::BackendKind::Remote,
                    name,
                    cfg: candidate_cfg,
                    app: candidate_app,
                    backend: candidate,
                    msg_tx,
                    msg_rx,
                })
            });
        let lang = self.lang();
        self.dialog_error.clear();
        self.set_transient_status(tr(&lang, "backend_connecting").into());
        ctx.request_repaint();
        true
    }

    fn finish_remote_connection(&mut self, ctx: &egui::Context, ready: RemoteConnectionReady) {
        let RemoteConnectionReady {
            kind,
            name,
            cfg: requested_cfg,
            app,
            backend,
            msg_tx,
            msg_rx,
        } = ready;
        let candidate_active_profile = app.lock_recover().cfg.active_profile.clone();
        let cfg = {
            let latest = self.app.lock_recover();
            match kind {
                backend::BackendKind::Remote => {
                    remote_connection_config(&latest.cfg, &requested_cfg, &candidate_active_profile)
                }
                backend::BackendKind::Local => {
                    Ok(local_connection_config(&latest.cfg, &requested_cfg))
                }
            }
        };
        let cfg = match cfg {
            Ok(cfg) => cfg,
            Err(error) => {
                let _ = shutdown_backend_in_background(backend);
                self.backend_failure(error.to_string());
                return;
            }
        };
        app.lock_recover().cfg = cfg.clone();
        if let Err(error) = self.save_config(&cfg) {
            let _ = shutdown_backend_in_background(backend);
            self.backend_failure(trf(&self.lang(), "cfg_save_failed", &[&error.to_string()]));
            return;
        }

        self.stop_web_for_backend_switch(ctx);
        if kind == backend::BackendKind::Local {
            self.local_active_profile = cfg.active_profile.clone();
        }
        backend.activate(msg_tx, ctx.clone());
        self.install_backend(app, backend, msg_rx);
        match kind {
            backend::BackendKind::Remote => {
                self.remote_backend_active_name = Some(name);
                let (name, url, token) = {
                    let a = self.app.lock_recover();
                    (
                        a.cfg.remote_backend_name.clone(),
                        a.cfg.remote_backend_url.clone(),
                        a.cfg.remote_backend_token.clone(),
                    )
                };
                self.s_backend_name = name;
                self.s_backend_url = url;
                self.s_backend_token = token;
                self.set_transient_status("Remote backend connected".into());
            }
            backend::BackendKind::Local => {
                self.remote_backend_active_name = None;
                let _ = self.cmd_tx.send(Cmd::RefreshGithub);
                let _ = self.cmd_tx.send(Cmd::Sync);
                self.set_transient_status("Local backend connected".into());
            }
        }
        self.dialog_error.clear();
    }

    fn poll_remote_connections(&mut self, ctx: &egui::Context) {
        while let Some(completion) = self.remote_connections.poll() {
            match completion {
                RoutedRemoteConnection::Current(Ok(ready)) => {
                    self.finish_remote_connection(ctx, ready);
                }
                RoutedRemoteConnection::Current(Err(error)) => {
                    self.backend_failure(error);
                }
                RoutedRemoteConnection::Stale(result) => {
                    let _ = discard_remote_connection(result);
                }
            }
        }
    }

    pub fn disconnect_remote(&mut self, ctx: &egui::Context) -> bool {
        let was_connecting = self.remote_connection_in_progress();
        let pending_kind = self.remote_connections.pending_kind();
        self.remote_connections.invalidate();
        if pending_kind == Some(backend::BackendKind::Local) {
            self.dialog_error.clear();
            self.set_transient_status("Remote backend connected".into());
            return true;
        }
        if self.backend_kind() != backend::BackendKind::Remote {
            if was_connecting {
                self.dialog_error.clear();
                self.set_transient_status("Local backend connected".into());
            }
            return true;
        }
        let mut candidate_cfg = self.app.lock_recover().cfg.clone();
        candidate_cfg.backend_mode = "local".into();
        candidate_cfg.active_profile = if candidate_cfg.has_profile(&self.local_active_profile) {
            self.local_active_profile.clone()
        } else {
            "local".into()
        };
        let db_path = profile_db_path(&pr_desk_rs::data_dir(), &candidate_cfg.active_profile);
        let (msg_tx, msg_rx) = mpsc::channel();
        let candidate_ctx = ctx.clone();
        let cfg_path = self.cfg_path.clone();
        self.remote_connections
            .spawn(backend::BackendKind::Local, ctx, move || {
                if let Some(parent) = db_path.parent() {
                    std::fs::create_dir_all(parent)
                        .map_err(|error| format!("Local database could not be opened: {error}"))?;
                }
                let db = Db::open(&db_path)
                    .map_err(|error| format!("Local database could not be opened: {error}"))?;
                let candidate_app = Arc::new(Mutex::new(App::new(candidate_cfg.clone(), Some(db))));
                let candidate = backend::BackendSession::local_candidate(
                    candidate_app.clone(),
                    msg_tx.clone(),
                    candidate_ctx,
                    cfg_path,
                );
                Ok(RemoteConnectionReady {
                    kind: backend::BackendKind::Local,
                    name: String::new(),
                    cfg: candidate_cfg,
                    app: candidate_app,
                    backend: candidate,
                    msg_tx,
                    msg_rx,
                })
            });
        let lang = self.lang();
        self.dialog_error.clear();
        self.set_transient_status(tr(&lang, "backend_connecting").into());
        ctx.request_repaint();
        true
    }

    /// 状态栏三段：同步状态/临时消息 · API 配额 · PR 总数。
    pub fn status_bar_sync_text(&self) -> String {
        let a = self.app.lock_recover();
        let lang = a.cfg.language.as_str();
        if !a.status_msg.is_empty() {
            a.status_msg.clone()
        } else if self.backend_kind() == backend::BackendKind::Remote {
            if a.remote_connected {
                "Remote backend connected".into()
            } else {
                "Remote backend reconnecting".into()
            }
        } else if a.cfg.is_unconfigured() {
            // 未配置：临时消息 6s 自动清除后仍要留住「点右上角设置」的引导提示
            tr(lang, "cfg_unconfigured").into()
        } else if a.cfg.active_sync().is_none() {
            // 未配置同步：明确提示本地模式，不留空白
            tr(lang, "sb_local_mode").into()
        } else {
            pr_desk_rs::sync::last_sync_text(&a.last_sync, lang)
                .unwrap_or_else(|| tr(lang, "sb_wait_sync").into())
        }
    }

    /// 行点击（带修饰键语义）：
    /// 无修饰 = 清多选 + 单选 + 打开详情；
    /// Ctrl = toggle 进/出多选（集合为空时以当前选中行为起点扩充；不开详情——多选场景下面板频闪）；
    /// Shift = 从锚点到本行（view_visible 序）范围入多选（不开详情）。
    pub fn row_clicked(&self, key: (String, i64), ctrl: bool, shift: bool) {
        let open = !ctrl && !shift;
        {
            let mut a = self.app.lock_recover();
            if shift {
                let anchor = a.anchor.clone().unwrap_or_else(|| key.clone());
                let view = a.view_visible.clone();
                pr_desk_rs::selection::extend_range(&mut a.selection, &view, &anchor, &key);
                if a.anchor.is_none() {
                    a.anchor = Some(key.clone());
                }
            } else if ctrl {
                // 标准多选手感（Explorer/Finder）：集合为空时当前选中行是多选起点，
                // Ctrl 加选在其基础上扩充，而不是从空集合开始丢掉它
                if a.selection.is_empty()
                    && let Some(cur) = a.selected.clone()
                    && cur != key
                {
                    a.selection.push(cur);
                }
                pr_desk_rs::selection::toggle(&mut a.selection, &key);
                a.anchor = Some(key.clone());
            } else {
                a.selection.clear();
                a.anchor = Some(key.clone());
            }
            a.selected = Some(key.clone());
        }
        if open {
            let _ = self.cmd_tx.send(Cmd::OpenDrawer {
                repo: key.0,
                number: key.1,
                refetch: true,
            });
        }
    }

    /// 行右键：该行不在多选内则先单选它（多选内含它则不动多选），菜单由 UI 侧打开。
    pub fn row_context(&self, key: (String, i64)) {
        let mut a = self.app.lock_recover();
        if !pr_desk_rs::selection::is_selected(&a.selection, &key) {
            pr_desk_rs::selection::select_single(&mut a.selection, &key);
            a.anchor = Some(key.clone());
        }
        a.selected = Some(key);
    }

    /// 清空多选（Esc 第一级 / 操作条 ✕）；主选中行保留。
    pub fn clear_multi_selection(&self) {
        let mut a = self.app.lock_recover();
        a.selection.clear();
        a.anchor = None;
    }

    /// 组头折叠/展开：状态存 App.collapsed（跨刷新保留）。
    pub fn group_toggled(&self, key: &str) {
        let mut a = self.app.lock_recover();
        if !a.collapsed.remove(key) {
            a.collapsed.insert(key.to_string());
        }
        recompute_flat(&mut a);
    }

    /// 详情面板 tab 切换 → 惰性拉取对应数据（会话/Checks/Files；各自 120s 节流）。
    /// Files（合并 diff 视图）tab：diff 缓存缺失时补发 FetchDiff（每 PR 一次去重）。
    pub fn panel_tab_changed(&mut self, t: usize, ctx: &egui::Context) {
        if t == 5 {
            self.ensure_kimi_terminal(ctx);
            return;
        }
        if let Some(terminal) = self.kimi_terminal.as_ref() {
            terminal.surrender_focus();
        }
        let parts = match t {
            2 => PART_CONVO,
            3 => PART_CHECKS,
            4 => PART_FILES,
            _ => return, // 重要性/质量用本地数据
        };
        let sel = self.app.lock_recover().selected.clone();
        if let Some((repo, number)) = sel {
            let _ = self.cmd_tx.send(Cmd::FetchPrLive {
                repo: repo.clone(),
                number,
                parts,
            });
            if t == 4
                && self.diff_files.is_empty()
                && self.diff_requested != Some((repo.clone(), number))
            {
                self.diff_requested = Some((repo.clone(), number));
                let _ = self.cmd_tx.send(Cmd::FetchDiff { repo, number });
            }
        }
    }

    fn next_kimi_request(&mut self) -> u64 {
        self.next_kimi_request_id = self.next_kimi_request_id.wrapping_add(1).max(1);
        self.next_kimi_request_id
    }

    fn queue_kimi_context(&mut self, key: kimi_terminal::KimiKey) {
        let attempt_id = self.next_kimi_request();
        self.kimi_prepare_id = attempt_id;
        self.kimi_terminal_preparing = true;
        let _ = self
            .cmd_tx
            .send(Cmd::PrepareKimiContext { key, attempt_id });
    }

    fn park_kimi_terminal(&mut self) {
        let Some(key) = self.kimi_key.clone() else {
            return;
        };
        let Some(terminal) = self.kimi_terminal.take() else {
            return;
        };
        self.kimi_terminal_cache.insert(
            key,
            ParkedKimiTerminal {
                terminal,
                context: self.kimi_context.clone(),
                last_used: Instant::now(),
            },
        );
        while self.kimi_terminal_cache.len() > MAX_PARKED_KIMI_TERMINALS {
            let oldest = self
                .kimi_terminal_cache
                .iter()
                .min_by_key(|(_, parked)| parked.last_used)
                .map(|(key, _)| key.clone());
            let Some(oldest) = oldest else {
                break;
            };
            if let Some(mut parked) = self.kimi_terminal_cache.remove(&oldest) {
                parked.terminal.close_remote();
                let _ = dispose_in_background(parked);
            }
        }
    }

    fn sync_kimi_workspace_root(&mut self) {
        let root = self.app.lock_recover().cfg.kimi_workspace_root_path();
        if !self.kimi_workspace.set_root(&root) {
            return;
        }
        self.kimi_terminal = None;
        self.kimi_terminal_cache.clear();
        self.kimi_terminal_preparing = false;
        self.kimi_prepare_id = 0;
        self.kimi_terminal_error.clear();
        self.kimi_context = None;
        self.kimi_key = None;
    }

    fn current_kimi_key(&mut self) -> Option<kimi_terminal::KimiKey> {
        self.sync_kimi_workspace_root();
        let (profile, root) = {
            let a = self.app.lock_recover();
            (
                a.cfg.active_profile.clone(),
                a.cfg.kimi_workspace_root_path(),
            )
        };
        let (repo, number) = {
            let panel = self.panel.as_ref()?;
            (panel.repo.clone(), panel.number)
        };
        if let Some(key) = self
            .kimi_key
            .as_ref()
            .filter(|key| key.matches_workspace(&profile, &repo, number, &root))
        {
            return Some(key.clone());
        }
        if let Some(key) = self
            .kimi_terminal_cache
            .keys()
            .find(|key| key.matches_workspace(&profile, &repo, number, &root))
        {
            let key = key.clone();
            self.kimi_key = Some(key.clone());
            return Some(key);
        }
        let key =
            kimi_terminal::KimiKey::new(profile, repo, number, self.next_kimi_request(), &root);
        self.kimi_key = Some(key.clone());
        Some(key)
    }

    pub fn ensure_kimi_terminal(&mut self, ctx: &egui::Context) {
        let Some(key) = self.current_kimi_key() else {
            self.kimi_terminal = None;
            return;
        };
        if self
            .kimi_terminal
            .as_ref()
            .is_some_and(|terminal| terminal.key() == &key && !terminal.is_closed())
            || self.kimi_terminal_preparing
            || !self.kimi_terminal_error.is_empty()
        {
            return;
        }
        if let Some(parked) = self.kimi_terminal_cache.remove(&key) {
            let context_pending = parked
                .context
                .as_ref()
                .is_some_and(|context| !context.context.git_ready);
            self.kimi_context = parked.context;
            if context_pending {
                self.queue_kimi_context(key.clone());
            }
            if !parked.terminal.is_closed() {
                self.kimi_terminal = Some(parked.terminal);
                return;
            }
        }
        self.kimi_terminal = None;
        if self.backend_kind() == backend::BackendKind::Remote {
            let cfg = self.app.lock_recover().cfg.clone();
            if !self.app.lock_recover().remote_kimi_enabled {
                self.kimi_terminal_error =
                    "Remote Kimi is disabled on the server; enable Web Kimi there first".into();
                return;
            }
            let session = kimi_remote::RemoteSession::new(
                &cfg.remote_backend_url,
                &key.repo,
                key.number,
                kimi_remote::RemoteCredential::token(cfg.remote_backend_token.clone()),
            );
            match session.and_then(|session| {
                kimi_terminal::KimiTerminal::spawn_remote(key, &cfg, session, ctx)
            }) {
                Ok(terminal) => self.kimi_terminal = Some(terminal),
                Err(error) => self.kimi_terminal_error = error.to_string(),
            }
            return;
        }
        if let Some(context) = self.kimi_context.clone() {
            let cfg = self.app.lock_recover().cfg.clone();
            match kimi_terminal::KimiTerminal::spawn_prepared(key, &cfg, &context, ctx, false) {
                Ok(terminal) => self.kimi_terminal = Some(terminal),
                Err(error) => self.kimi_terminal_error = error.to_string(),
            }
        } else {
            self.queue_kimi_context(key);
        }
    }

    fn clear_notification_content(&mut self) {
        self.nd_convo.clear();
        self.nd_files.clear();
        self.nd_diff.clear();
    }

    fn close_inbox_preview(&mut self) {
        self.nd_open = false;
        self.nd_loading = false;
        self.app.lock_recover().inbox_detail = None;
    }

    fn current_notification(&self) -> Option<NotificationPreview> {
        let lang = self.lang();
        let a = self.app.lock_recover();
        notification_preview(&a.inbox_view, self.inbox_sel_id.as_deref(), &lang)
    }

    /// 通知 id 是唯一持久身份；下标、详情地址和本地化标题全部从当前模型重派生。
    fn sync_inbox_selection(&mut self) {
        let preview = self.current_notification();
        let Some(preview) = preview else {
            self.inbox_sel_id = None;
            self.inbox_sel = None;
            self.inbox_scroll_to = None;
            self.nd_title.clear();
            self.nd_kind.clear();
            self.nd_kind_label.clear();
            self.nd_state.clear();
            self.close_inbox_preview();
            self.clear_notification_content();
            self.app.lock_recover().inbox_added = false;
            return;
        };
        self.inbox_sel_id = Some(preview.id);
        self.inbox_sel = Some(preview.index);
        self.nd_title = preview.title;
        self.nd_kind_label = preview.kind_label;
        self.nd_kind = preview.kind.clone();
        self.nd_state = preview.state;
        let mut a = self.app.lock_recover();
        // 现有 UI 在此字段为空时按 inbox_sel 单行高亮；不要退回 repo+URL 匹配，
        // 否则同一 PR 的多个通知线程会一起亮。
        a.inbox_detail = None;
        a.inbox_added =
            preview.kind == "PullRequest" && find_row(&a, &preview.repo, preview.number).is_some();
    }

    /// Inbox 行点击 / Enter：按通知 id 选中，清掉上一条内容后再拉详情并标记已读。
    pub fn inbox_activated(&mut self, i: usize) {
        let row = self.app.lock_recover().inbox_view.get(i).cloned();
        let Some(n) = row else { return };
        let Some(id) = notification_id(&n).map(str::to_string) else {
            return;
        };
        let repo = n["repo"].as_str().unwrap_or("").to_string();
        let kind = n["kind"].as_str().unwrap_or("").to_string();
        let url = n["url"].as_str().unwrap_or("").to_string();
        let Some(number) = notif_url_number(&url) else {
            return;
        };
        self.inbox_sel_id = Some(id.clone());
        self.clear_notification_content();
        // 立即开面板并进加载态；标题等由当前模型统一回填。
        self.nd_tab = 0;
        self.nd_epoch += 1;
        self.nd_loading = true;
        self.nd_open = true;
        self.sync_inbox_selection();
        let _ = self.cmd_tx.send(Cmd::FetchNotifDetail {
            thread_id: id.clone(),
            repo,
            number,
            kind,
        });
        let _ = self.cmd_tx.send(Cmd::MarkNotifRead(id));
    }

    /// 预览面板「在浏览器打开」/ Enter（面板已开时）。
    pub fn inbox_open_browser(&self) {
        if !self.nd_open {
            return;
        }
        let Some(preview) = self.current_notification() else {
            return;
        };
        if preview.url.is_empty() {
            return;
        }
        let lang = self.lang();
        std::thread::spawn(move || {
            if let Err(e) = open::that(&preview.url) {
                worker::send_msg(Msg::Status(trf(
                    &lang,
                    "open_browser_failed",
                    &[&e.to_string()],
                )));
            }
        });
    }

    /// Inbox「+ 预评审」：UI 下标只用于取得 id，实际目标再从当前模型按 id 查找。
    pub fn inbox_add_review(&self, i: usize) {
        let row = {
            let a = self.app.lock_recover();
            let Some(id) = a.inbox_view.get(i).and_then(notification_id) else {
                return;
            };
            a.inbox_view
                .iter()
                .find(|n| notification_id(n) == Some(id))
                .cloned()
        };
        if let Some(n) = row {
            let repo = n["repo"].as_str().unwrap_or("").to_string();
            let title = n["title"].as_str().unwrap_or("").to_string();
            let url = n["url"].as_str().unwrap_or("").to_string();
            if let Some(number) = notif_url_number(&url) {
                let _ = self.cmd_tx.send(Cmd::AddNotifReview {
                    repo,
                    number,
                    title,
                    url,
                });
            }
        }
    }

    pub fn open_import_url(&mut self) {
        self.import_url_buf.clear();
        self.import_url_open = true;
    }

    /// URL 弹窗与剪贴板快捷键共用的导入入口。
    pub fn import_pr_url(&mut self, input: &str) -> bool {
        let lang = self.lang();
        let Some((repo, number)) = pr_desk_rs::github::parse_pr_url(input) else {
            self.set_transient_status(tr(&lang, "import_invalid_url").into());
            return false;
        };
        let url = format!("https://github.com/{repo}/pull/{number}");
        let _ = self.cmd_tx.send(Cmd::AddNotifReview {
            repo,
            number,
            title: String::new(),
            url,
        });
        self.import_url_buf.clear();
        self.import_url_open = false;
        self.view_mode = 0;
        true
    }

    pub fn import_pr_from_clipboard(&mut self) {
        let lang = self.lang();
        match arboard::Clipboard::new().and_then(|mut c| c.get_text()) {
            Ok(text) if !text.trim().is_empty() => {
                self.import_pr_url(&text);
            }
            Ok(_) => self.set_transient_status(tr(&lang, "import_clipboard_empty").into()),
            Err(e) => {
                self.set_transient_status(trf(&lang, "import_clipboard_failed", &[&e.to_string()]));
            }
        }
    }

    // ── 跨档案复制 / 本地删除 ──

    /// 右键/操作条「复制到档案…」：打开目标档案选择弹层（选择集在点中目标时现取，
    /// 防弹层开着期间用户改了选择）。
    pub fn open_copy_picker(&mut self) {
        self.copy_picker_open = true;
    }

    /// 弹层点中目标档案：当前选择集（多选优先，否则当前行）交给 worker 复制。
    pub fn copy_to_profile(&mut self, target: &str) {
        self.copy_picker_open = false;
        let keys = {
            let a = self.app.lock_recover();
            effective_targets(&a)
        };
        if keys.is_empty() {
            return;
        }
        let _ = self.cmd_tx.send(Cmd::CopyToProfile {
            target: target.to_string(),
            keys,
        });
    }

    /// 右键/操作条「删除…」（仅 local 档案）：填充确认框（数量 + 前几个标题快照）。
    pub fn delete_selected(&mut self) {
        let items = {
            let a = self.app.lock_recover();
            if a.cfg.active_profile != "local" {
                return;
            }
            effective_targets(&a)
                .into_iter()
                .map(|(repo, number)| {
                    let title = find_row(&a, &repo, number)
                        .and_then(|i| a.rows[i]["title"].as_str().map(|s| s.to_string()))
                        .unwrap_or_default();
                    (repo, number, title)
                })
                .collect::<Vec<_>>()
        };
        if !items.is_empty() {
            self.delete_confirm = Some(items);
        }
    }

    /// 确认框「删除」：立即关闭相关面板并清选择，实际删除、墓碑与列表刷新由当前后端完成。
    pub fn confirm_delete(&mut self) {
        let Some(items) = self.delete_confirm.take() else {
            return;
        };
        let keys: Vec<(String, i64)> = items.iter().map(|(r, n, _)| (r.clone(), *n)).collect();
        if let Some(pd) = &self.panel {
            if keys.iter().any(|(r, n)| *r == pd.repo && *n == pd.number) {
                self.panel = None;
            }
        }
        {
            let mut a = self.app.lock_recover();
            a.selection.retain(|k| !keys.contains(k));
            if a.selected.as_ref().is_some_and(|s| keys.contains(s)) {
                a.selected = None;
            }
        }
        backend::send_command(Cmd::DeletePrs { keys });
    }

    /// 右键菜单「清空删除记录」：由当前后端清理墓碑。
    pub fn clear_tombstones(&mut self) {
        backend::send_command(Cmd::ClearTombstones);
    }

    /// 主题切换：即时持久化到 config.toml。
    pub fn theme_changed(&self, ctx: &egui::Context, name: &str) {
        let theme = theme::normalize(name).to_string();
        let cfg = {
            let mut a = self.app.lock_recover();
            if a.cfg.theme == theme {
                return;
            }
            a.cfg.theme = theme.clone();
            a.cfg.clone()
        };
        if let Err(e) = self.save_config(&cfg) {
            tracing::warn!("主题写入 config.toml 失败: {e}");
        }
        apply_theme(ctx, &theme);
    }

    /// 语言切换：持久化并重建/失效所有派生文案，避免旧语言快照残留。
    pub fn language_changed(&mut self, lang: &str) {
        let lang = if lang == "en" { "en" } else { "zh" }.to_string();
        let panel_key = self.panel.as_ref().map(|p| (p.repo.clone(), p.number));
        let (cfg, row) = {
            let mut a = self.app.lock_recover();
            if a.cfg.language == lang {
                return; // 同值：不落盘不重算
            }
            a.cfg.language = lang.clone();
            a.status_msg.clear();
            a.status_msg_at = None;
            recompute_flat(&mut a);
            let row = panel_key
                .as_ref()
                .and_then(|(repo, number)| find_row(&a, repo, *number).map(|i| a.rows[i].clone()));
            (a.cfg.clone(), row)
        };
        if let Err(e) = self.save_config(&cfg) {
            tracing::warn!("语言写入 config.toml 失败: {e}");
        }
        self.dialog_error.clear();
        if let Some(panel) = self.panel.as_mut() {
            panel.importance = importance_props(row.as_ref(), &lang);
            panel.review_progress.clear();
        }
        if let Some((repo, number)) = panel_key {
            let _ = self.cmd_tx.send(Cmd::OpenDrawer {
                repo,
                number,
                refetch: false,
            });
        }
        #[cfg(windows)]
        {
            if let Some(tray) = self.tray.as_mut() {
                tray.stop();
            }
            self.tray = Some(tray::Tray::start(
                self.tray_msg_tx.clone(),
                self.tray_ctx.clone(),
                tr(&lang, "tray_show"),
                tr(&lang, "tray_quit"),
            ));
        }
        self.sync_inbox_selection();
    }

    /// 字号档位切换：即时生效并持久化（基准是 egui 默认字号表，不累乘漂移）。
    pub fn font_scale_changed(&self, ctx: &egui::Context, s: f32) {
        let snapped = if s < 0.95 {
            0.9
        } else if s > 1.07 {
            1.15
        } else {
            1.0
        };
        let cfg = {
            let mut a = self.app.lock_recover();
            if (a.cfg.font_scale - snapped).abs() < 0.001 {
                return;
            }
            a.cfg.font_scale = snapped;
            a.cfg.clone()
        };
        if let Err(e) = self.save_config(&cfg) {
            tracing::warn!("字号写入 config.toml 失败: {e}");
        }
        apply_font_scale(ctx, snapped);
    }

    pub fn check_for_update(&mut self, automatic: bool) {
        if self.update_checking || self.update_preparing || self.update_prepared.is_some() {
            return;
        }
        self.update_checking = true;
        if !automatic {
            self.update_error.clear();
        }
        if let Err(error) = self.cmd_tx.send(Cmd::CheckForUpdate { automatic }) {
            self.update_checking = false;
            if automatic {
                tracing::warn!("自动检查更新命令发送失败: {error}");
            } else {
                self.update_error = trf(&self.lang(), "update_check_failed", &[&error.to_string()]);
            }
        }
    }

    pub fn prepare_update(&mut self) {
        if self.update_checking || self.update_preparing || self.update_prepared.is_some() {
            return;
        }
        let Some(pr_desk_rs::update::UpdateStatus::Available(update)) = &self.update_status else {
            return;
        };
        let update = update.clone();
        self.update_preparing = true;
        self.update_error.clear();
        if let Err(error) = self.cmd_tx.send(Cmd::PrepareUpdate { update }) {
            self.update_preparing = false;
            self.update_error = trf(&self.lang(), "update_prepare_failed", &[&error.to_string()]);
        }
    }

    pub fn restart_to_update(&mut self, ctx: &egui::Context) {
        let Some(prepared) = self.update_prepared.as_ref() else {
            return;
        };
        match update_install::launch_update_helper(prepared) {
            Ok(()) => {
                self.allow_close = true;
                self.save_geometry(ctx);
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            Err(error) => {
                self.update_prepared = None;
                self.update_error =
                    trf(&self.lang(), "update_restart_failed", &[&error.to_string()]);
            }
        }
    }

    /// 窗口/面板几何记忆：启动与保存都使用 inner size，避免重复计入标题栏。
    pub fn save_geometry(&self, ctx: &egui::Context) {
        let (w, h) = ctx.input(|i| {
            i.viewport()
                .inner_rect
                .map(|r| (r.width() as f64, r.height() as f64))
                .unwrap_or((0.0, 0.0))
        });
        let pw = self.panel_width_cur as f64;
        let cfg = {
            let mut a = self.app.lock_recover();
            if w >= 900.0 && h >= 480.0 {
                a.cfg.window_width = Some(w);
                a.cfg.window_height = Some(h);
            }
            if pw >= 320.0 {
                a.cfg.panel_width = Some(pw);
            }
            a.cfg.clone()
        };
        if let Err(e) = self.save_config(&cfg) {
            tracing::warn!("窗口尺寸写入 config.toml 失败: {e}");
        }
    }

    /// 导出当前档案数据库；文件选择由设置页完成。
    pub fn export_database_to(&mut self, destination: PathBuf) {
        if self.database_busy {
            return;
        }
        self.dialog_error.clear();
        self.database_busy = true;
        if let Err(e) = self.cmd_tx.send(Cmd::ExportDatabase { destination }) {
            self.database_busy = false;
            self.dialog_error = trf(&self.lang(), "db_export_failed", &[&e.to_string()]);
        }
    }

    /// 导入数据库为新档案；UI 先校验，worker 落盘前会再次复验。
    pub fn import_database_from(&mut self, source: PathBuf, name: String) {
        if self.database_busy {
            return;
        }
        self.dialog_error.clear();
        let lang = self.lang();
        let name = name.trim().to_string();
        if !pr_desk_rs::config::valid_profile_name(&name) {
            self.dialog_error = tr(&lang, "profile_invalid_name").into();
            return;
        }
        if pr_desk_rs::config::is_reserved_profile_name(&name) {
            self.dialog_error = trf(&lang, "profile_reserved", &[&name]);
            return;
        }
        if self.app.lock_recover().cfg.has_profile(&name) {
            self.dialog_error = trf(&lang, "profile_exists", &[&name]);
            return;
        }
        self.import_profile_name = name.clone();
        self.database_busy = true;
        if let Err(e) = self.cmd_tx.send(Cmd::ImportDatabase { source, name }) {
            self.database_busy = false;
            self.dialog_error = trf(&lang, "db_import_failed", &[&e.to_string()]);
        }
    }

    fn apply_msg(&mut self, ctx: &egui::Context, msg: Msg) {
        match msg {
            Msg::Status(s) => self.set_transient_status(s),
            Msg::RefreshDone(open_count) => {
                // 刷新完成：停顶栏转圈（去重标志已在 worker 复位）+ 状态栏结果（走 6s 自动清）
                let lang = self.lang();
                self.set_transient_status(trf(
                    &lang,
                    "gh_refresh_done",
                    &[&open_count.to_string()],
                ));
            }
            Msg::SyncFinished => {
                // 同步结束（成败与否）：只负责停转圈；结果文案由 do_sync 自己的 Status 负责
            }
            Msg::UpdateCheckFinished { automatic, result } => {
                self.update_checking = false;
                match result {
                    Ok(status) => {
                        if automatic
                            && let Some(pr_desk_rs::update::UpdateStatus::Available(update)) =
                                &status
                        {
                            let commit = update.commit.chars().take(7).collect::<String>();
                            let lang = self.lang();
                            self.set_transient_status(trf(&lang, "update_available", &[&commit]));
                        }
                        self.update_status = status;
                        self.update_error.clear();
                    }
                    Err(error) if automatic => {
                        tracing::warn!("自动检查更新失败: {error}");
                    }
                    Err(error) => {
                        self.update_error = trf(&self.lang(), "update_check_failed", &[&error]);
                    }
                }
            }
            Msg::UpdatePreparationFinished { result } => {
                self.update_preparing = false;
                match result {
                    Ok(prepared) => {
                        self.update_prepared = Some(prepared);
                        self.update_error.clear();
                    }
                    Err(error) => {
                        self.update_error = trf(&self.lang(), "update_prepare_failed", &[&error]);
                    }
                }
            }
            Msg::DialogMsg(s) => self.dialog_error = s,
            Msg::InboxLoading(v) => self.inbox_loading = v,
            Msg::StatusBarRefresh => {} // 状态栏每帧从 App 现读，无需动作（重绘已由通道触发）
            Msg::ModelsLoaded(models) => {
                self.model_list = models;
                // 拉取成功：清掉「正在拉取模型列表…」内联提示
                self.dialog_error.clear();
            }
            Msg::DatabaseExportFinished(result) => {
                self.database_busy = false;
                let lang = self.lang();
                match result {
                    Ok(path) => {
                        self.dialog_error.clear();
                        let display = path.to_string_lossy().into_owned();
                        self.last_database_export = Some(path);
                        self.set_transient_status(trf(&lang, "db_export_success", &[&display]));
                    }
                    Err(e) => {
                        let msg = trf(&lang, "db_export_failed", &[&e]);
                        self.dialog_error = msg.clone();
                        self.set_transient_status(msg);
                    }
                }
            }
            Msg::DatabaseImportFinished(result) => {
                self.database_busy = false;
                let lang = self.lang();
                match result {
                    Ok(name) => {
                        self.dialog_error.clear();
                        self.settings_profile = name.clone();
                        self.import_profile_name = name.clone();
                        self.import_database_source = None;
                        self.set_transient_status(trf(&lang, "db_import_success", &[&name]));
                    }
                    Err(e) => {
                        let msg = trf(&lang, "db_import_failed", &[&e]);
                        self.dialog_error = msg.clone();
                        self.set_transient_status(msg);
                    }
                }
            }
            Msg::Profiles { names, active } => {
                self.profile_names = names;
                self.agent_confirm = None;
                self.app.lock_recover().cfg.active_profile = active.clone();
                if self.backend_kind() == backend::BackendKind::Local {
                    self.local_active_profile = active;
                }
                self.sync_inbox_selection();
            }
            Msg::SettingsProfile(name) => {
                // 档案名校正：新增档案非法时写回之前的有效值并回填三字段
                self.settings_profile = name;
                let (server, token, ak) = {
                    let a = self.app.lock_recover();
                    profile_fields(&a.cfg, &self.settings_profile)
                };
                self.s_server = server;
                self.s_sync_token = token;
                self.s_ak = ak;
            }
            Msg::ReopenPanel => {
                // 元数据补齐后重开面板（内容已变，身份不变）；
                // refetch=false：这是刷新重载，不许再派发拉取命令（防 FetchPrMeta 死循环）
                let sel = self.app.lock_recover().selected.clone();
                if let Some((repo, number)) = sel {
                    let _ = self.cmd_tx.send(Cmd::OpenDrawer {
                        repo,
                        number,
                        refetch: false,
                    });
                }
            }
            Msg::FilterChanged(q) => {
                let mut a = self.app.lock_recover();
                a.filter = q;
                recompute_flat(&mut a);
            }
            Msg::ViewPrefsChanged => {
                let mut a = self.app.lock_recover();
                recompute_flat(&mut a);
            }
            Msg::Rows(rows) => {
                let selected_removed = {
                    let mut a = self.app.lock_recover();
                    a.total = rows.len();
                    a.rows = rows;
                    recompute_flat(&mut a);
                    a.selected
                        .as_ref()
                        .is_some_and(|(repo, number)| find_row(&a, repo, *number).is_none())
                };
                self.sync_inbox_selection();
                if selected_removed {
                    self.close_pr_panel();
                    return;
                }
                if self.panel.is_some() {
                    let sel = self.app.lock_recover().selected.clone();
                    if let Some((repo, number)) = sel {
                        let _ = self.cmd_tx.send(Cmd::OpenDrawer {
                            repo,
                            number,
                            refetch: false,
                        });
                    }
                }
            }
            Msg::Panel(pd) => {
                self.diff_requested = None;
                let reset = self
                    .panel
                    .as_ref()
                    .is_none_or(|old| old.repo != pd.repo || old.number != pd.number);
                let head_changed = self.panel.as_ref().is_some_and(|old| {
                    old.repo == pd.repo
                        && old.number == pd.number
                        && !pd.head_sha.is_empty()
                        && old.head_sha != pd.head_sha
                });
                if reset || head_changed {
                    self.diff_files.clear();
                }
                if reset {
                    self.park_kimi_terminal();
                    self.review_run_started = None;
                    self.kimi_terminal_error.clear();
                    self.kimi_terminal_preparing = false;
                    self.kimi_prepare_id = 0;
                    self.kimi_context = None;
                    self.kimi_key = None;
                }
                self.panel = Some(*pd);
            }
            Msg::ClosePanel => self.close_pr_panel(),
            Msg::ReviewProgress {
                repo,
                number,
                text,
                log,
            } => {
                {
                    // 直写 status_msg 也要推序号，否则在途的 6s 自动清除会误清这条
                    let mut a = self.app.lock_recover();
                    a.status_msg = text.clone();
                    a.status_gen = a.status_gen.wrapping_add(1);
                    a.status_msg_at = Some(Instant::now());
                }
                if panel_matches(&self.app, &repo, number) {
                    if self.review_run_started.is_none() {
                        self.review_run_started = Some(Instant::now());
                    }
                    if let Some(p) = self.panel.as_mut() {
                        p.review_status = "running".into();
                        p.review_progress = text;
                        p.review_log = log;
                    }
                }
            }
            Msg::ReviewDone { repo, number } => {
                let lang = self.lang();
                self.set_transient_status(trf(&lang, "review_done", &[&repo, &number.to_string()]));
                if panel_matches(&self.app, &repo, number) {
                    self.review_run_started = None;
                    let _ = self.cmd_tx.send(Cmd::OpenDrawer {
                        repo: repo.clone(),
                        number,
                        refetch: false,
                    });
                    if let Some(p) = self.panel.as_mut() {
                        p.review_status = "done".into();
                        p.review_progress.clear();
                        p.review_log.clear();
                    }
                }
            }
            Msg::ReviewFailed { repo, number, err } => {
                let lang = self.lang();
                self.set_transient_status(trf(
                    &lang,
                    "review_failed",
                    &[&repo, &number.to_string(), &err],
                ));
                if panel_matches(&self.app, &repo, number) {
                    self.review_run_started = None;
                    if let Some(p) = self.panel.as_mut() {
                        p.review_status = "failed".into();
                    }
                }
            }
            Msg::AgentReviewUpdated {
                profile,
                repo,
                number,
            } => {
                if self.app.lock_recover().cfg.active_profile == profile {
                    if panel_matches(&self.app, &repo, number) {
                        let _ = self.cmd_tx.send(Cmd::OpenDrawer {
                            repo,
                            number,
                            refetch: false,
                        });
                    }
                    let _ = self.cmd_tx.send(Cmd::LoadNeedsYou);
                }
            }
            Msg::NeedsYouLoaded(rows) => {
                let mut a = self.app.lock_recover();
                a.needs_you = rows;
                a.needs_you_loading = false;
            }
            Msg::KimiContextPending {
                key,
                attempt_id,
                context,
            } => {
                if self.kimi_key == Some(key.clone())
                    && self.kimi_terminal_preparing
                    && self.kimi_prepare_id == attempt_id
                {
                    if self
                        .kimi_context
                        .as_ref()
                        .is_some_and(|current| !current.context.same_snapshot(&context.context))
                    {
                        self.kimi_terminal = None;
                    }
                    self.kimi_context = Some(*context);
                    if self.kimi_terminal.is_none() {
                        let workspace = self.kimi_context.clone().unwrap();
                        let cfg = self.app.lock_recover().cfg.clone();
                        match kimi_terminal::KimiTerminal::spawn_prepared(
                            key, &cfg, &workspace, ctx, false,
                        ) {
                            Ok(terminal) => self.kimi_terminal = Some(terminal),
                            Err(error) => self.kimi_terminal_error = error.to_string(),
                        }
                    }
                }
            }
            Msg::KimiContextReady {
                key,
                attempt_id,
                context,
            } => {
                if self.kimi_key == Some(key.clone())
                    && self.kimi_terminal_preparing
                    && self.kimi_prepare_id == attempt_id
                {
                    if self
                        .kimi_context
                        .as_ref()
                        .is_some_and(|current| !current.context.same_snapshot(&context.context))
                    {
                        self.kimi_terminal = None;
                    }
                    if self.kimi_terminal.is_some() {
                        self.kimi_context = Some(*context);
                        self.kimi_terminal_error.clear();
                    } else {
                        let workspace = *context;
                        let cfg = self.app.lock_recover().cfg.clone();
                        match kimi_terminal::KimiTerminal::spawn_prepared(
                            key, &cfg, &workspace, ctx, false,
                        ) {
                            Ok(terminal) => {
                                self.kimi_terminal = Some(terminal);
                                self.kimi_context = Some(workspace);
                                self.kimi_terminal_error.clear();
                            }
                            Err(error) => self.kimi_terminal_error = error.to_string(),
                        }
                    }
                    self.kimi_terminal_preparing = false;
                    self.kimi_prepare_id = 0;
                }
            }
            Msg::KimiContextFailed {
                key,
                attempt_id,
                error,
            } => {
                if self.kimi_key == Some(key.clone())
                    && self.kimi_terminal_preparing
                    && self.kimi_prepare_id == attempt_id
                {
                    self.kimi_terminal_preparing = false;
                    self.kimi_prepare_id = 0;
                    self.kimi_terminal_error = error;
                }
            }
            Msg::InboxRows(rows_json) => {
                self.inbox_loading = false;
                {
                    let mut a = self.app.lock_recover();
                    a.inbox = rows_json;
                    a.inbox_view = inbox_filtered(&a);
                }
                // 重排只更新同一 id 的派生下标；消失则关预览，绝不落到相邻行。
                self.sync_inbox_selection();
            }
            Msg::NotifDetail {
                thread_id,
                repo,
                number,
                convo,
                files_json,
                diff_files,
            } => {
                let current = self
                    .nd_open
                    .then(|| self.current_notification())
                    .flatten()
                    .map(|preview| (preview.id, preview.repo, preview.number));
                if current.as_ref() != Some(&(thread_id, repo, number)) {
                    return;
                }
                self.nd_convo = convo;
                self.nd_files = ui_detail::parse_files_json(&files_json);
                self.nd_diff = diff_files;
                self.nd_loading = false;
            }
            Msg::NotifDetailFailed {
                thread_id,
                repo,
                number,
                err,
            } => {
                let current = self
                    .nd_open
                    .then(|| self.current_notification())
                    .flatten()
                    .map(|preview| (preview.id, preview.repo, preview.number));
                if current.as_ref() != Some(&(thread_id, repo, number)) {
                    return;
                }
                self.nd_loading = false;
                self.set_transient_status(err);
            }
            Msg::ReviewPromptLoaded(text) => {
                // 回填完成：解除编辑锁定（打开设置页时置的 loading 到此结束）
                self.s_review_prompt = text;
                self.s_prompt_loading = false;
            }
            Msg::PanelLive {
                repo,
                number,
                ci,
                state: st,
                updated,
                head_sha,
                convo,
                checks_json,
                files_json,
            } => {
                // 实时数据只刷当前打开的面板；None 的区块本次未拉取，保持不动。
                // 面板已切走/关闭则丢弃（列表行已随落库 reload 更新）
                if panel_matches(&self.app, &repo, number) {
                    if let Some(p) = self.panel.as_mut() {
                        if let Some(ci) = ci {
                            p.ci = ci;
                        }
                        if let Some(st) = st {
                            p.state = st;
                        }
                        if let Some(updated) = updated {
                            p.updated = updated;
                        }
                        if let Some(head_sha) = head_sha {
                            if !head_sha.is_empty() && p.head_sha != head_sha {
                                p.head_sha = head_sha;
                                p.agent_review.stale = !p.agent_review.reviewed_head_sha.is_empty()
                                    && p.agent_review.reviewed_head_sha != p.head_sha;
                                self.diff_files.clear();
                                self.diff_requested = None;
                                let _ = self.cmd_tx.send(Cmd::FetchDiff {
                                    repo: repo.clone(),
                                    number,
                                });
                            }
                        }
                        if let Some(convo) = convo {
                            p.convo = convo;
                        }
                        if let Some(cj) = checks_json {
                            p.checks_json = cj;
                        }
                        if let Some(fj) = files_json {
                            p.files_json = fj;
                        }
                    }
                }
            }
            Msg::DiffParsed {
                repo,
                number,
                head_sha,
                files,
            } => {
                let panel_head = self.panel.as_ref().map(|panel| panel.head_sha.clone());
                let current_head_matches = {
                    let a = self.app.lock_recover();
                    diff_head_matches(
                        &a.rows,
                        a.selected.as_ref(),
                        panel_head.as_deref(),
                        &repo,
                        number,
                        &head_sha,
                    )
                };
                if current_head_matches {
                    self.diff_files = files;
                }
            }
            Msg::ConvoAvatars { .. } => {
                // egui 的纹理缓存按文件 mtime 自动失效（avatars.rs load_cached），
                // 重绘已由通道触发——无需重装任何数据，天然「原地更新不闪烁」。
            }
            Msg::TrayShow => {
                tracing::info!("托盘：还原窗口");
                self.backdrop.restore();
                ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
                ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
                ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
            }
            Msg::TrayQuit => {
                tracing::info!("托盘：退出");
                self.allow_close = true;
                self.save_geometry(ctx);
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
        }
    }

    /// 返回是否有模态吞掉本次按键；Esc 只关闭最上层，其余键一律不穿透。
    fn handle_modal_key(&mut self, esc: bool) -> bool {
        let onboarding = {
            let a = self.app.lock_recover();
            a.cfg.backend_mode != "remote" && a.cfg.is_unconfigured() && !self.onboarding_dismissed
        };
        let modal = top_modal(
            self.settings_open,
            self.import_url_open,
            self.copy_picker_open,
            self.delete_confirm.is_some(),
            onboarding,
        );
        let Some(modal) = modal else {
            return false;
        };
        if esc {
            match modal {
                Modal::Settings => self.settings_open = false,
                Modal::ImportUrl => self.import_url_open = false,
                Modal::CopyPicker => self.copy_picker_open = false,
                Modal::DeleteConfirm => self.delete_confirm = None,
                Modal::Onboarding => {}
            }
        }
        true
    }

    pub(crate) fn close_pr_panel(&mut self) {
        if let Some(terminal) = self.kimi_terminal.as_ref() {
            terminal.surrender_focus();
        }
        self.app.lock_recover().selected = None;
        self.panel = None;
        self.diff_files.clear();
        self.diff_requested = None;
        self.review_run_started = None;
    }

    fn escape(&mut self) {
        if self.handle_modal_key(true) {
            return;
        }
        if self.view_mode == 1 && self.nd_open {
            self.close_inbox_preview();
            return;
        }
        if self.panel_tab == 5
            && self
                .kimi_terminal
                .as_ref()
                .is_some_and(kimi_terminal::KimiTerminal::has_focus)
        {
            return;
        }
        if self.panel.is_some() {
            self.close_pr_panel();
        } else if !self.app.lock_recover().selection.is_empty() {
            self.clear_multi_selection();
        } else {
            self.app.lock_recover().selected = None;
        }
    }

    fn page_rows(&self, ctx: &egui::Context) -> i64 {
        let height = ctx.input(|i| i.viewport().inner_rect.map(|r| r.height()).unwrap_or(600.0));
        page_rows_for(self.view_mode, height)
    }

    /// 统一热键动作语义；模态守卫也在这里，防止按键穿透。
    fn perform_action(&mut self, ctx: &egui::Context, action: Action) {
        if self.handle_modal_key(false) || !action_enabled(self.view_mode, action) {
            return;
        }
        match action {
            Action::Up => self.move_selection(-1),
            Action::Down => self.move_selection(1),
            Action::PageUp => {
                let delta = -self.page_rows(ctx);
                self.move_selection(delta);
            }
            Action::PageDown => {
                let delta = self.page_rows(ctx);
                self.move_selection(delta);
            }
            Action::Activate => {
                if self.view_mode == 0 {
                    let sel = self.app.lock_recover().selected.clone();
                    if let Some((repo, number)) = sel {
                        let _ = self.cmd_tx.send(Cmd::OpenDrawer {
                            repo,
                            number,
                            refetch: true,
                        });
                    }
                } else if self.nd_open {
                    self.inbox_open_browser();
                } else if let Some(i) = self.inbox_sel {
                    self.inbox_activated(i);
                }
            }
            Action::OpenBrowser => {
                if self.view_mode == 0 {
                    worker::batch_open_browser(&self.app);
                } else {
                    self.inbox_open_browser();
                }
            }
            Action::TogglePinned if self.view_mode == 0 => {
                let (multi_empty, single) = {
                    let a = self.app.lock_recover();
                    (a.selection.is_empty(), a.selected.clone())
                };
                if !multi_empty {
                    worker::batch_toggle(&self.app, "pinned");
                } else if let Some((repo, number)) = single {
                    worker::toggle_field(&self.app, &repo, number, "pinned");
                }
            }
            Action::SetPriority(priority) if self.view_mode == 0 => {
                let keys = {
                    let a = self.app.lock_recover();
                    effective_targets(&a)
                };
                if keys.len() > 1 {
                    worker::batch_local_update(&self.app, &keys, "priority", priority);
                } else if let Some((repo, number)) = keys.first().cloned() {
                    worker::local_update(&self.app, &repo, number, "priority", priority);
                }
            }
            Action::TogglePinned | Action::SetPriority(_) => {}
        }
    }

    /// F12：窗口可见时发 ViewportCommand::Screenshot
    ///（窗口隐藏时 GL surface 尺寸为 0，直接发会让 egui_glow 回读 panic）。
    pub fn request_shot(&self, ctx: &egui::Context) {
        self.backdrop.restore();
        if ctx.input(|i| {
            i.viewport()
                .inner_rect
                .map(|r| r.width() < 2.0 || r.height() < 2.0)
                .unwrap_or(true)
        }) {
            tracing::warn!("窗口隐藏/零尺寸，跳过截图");
            return;
        }
        ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(
            egui::ScreenshotCallback::new(|image| {
                let path = std::env::temp_dir().join("prdesk-shot.png");
                let img = image::DynamicImage::ImageRgba8(
                    image::RgbaImage::from_raw(
                        image.width() as u32,
                        image.height() as u32,
                        image.as_raw().to_vec(),
                    )
                    .unwrap_or_default(),
                );
                match img.save(&path) {
                    Ok(()) => tracing::info!("截图已存 {}", path.display()),
                    Err(e) => tracing::warn!("截图保存失败: {e}"),
                }
            }),
        ));
    }

    fn move_selection(&mut self, delta: i64) {
        if delta == 0 {
            return;
        }
        if self.view_mode == 0 {
            let sel_key = {
                let mut a = self.app.lock_recover();
                if a.view_visible.is_empty() {
                    None
                } else {
                    let n = a.view_visible.len();
                    let pos = a
                        .selected
                        .as_ref()
                        .and_then(|s| a.view_visible.iter().position(|key| key == s));
                    let npos = match pos {
                        Some(p) => (p as i64 + delta).clamp(0, n as i64 - 1) as usize,
                        None if delta > 0 => (delta - 1).clamp(0, n as i64 - 1) as usize,
                        None => (n as i64 + delta).clamp(0, n as i64 - 1) as usize,
                    };
                    a.selected = Some(a.view_visible[npos].clone());
                    a.selected.clone()
                }
            };
            if let Some(key) = sel_key {
                self.scroll_to = Some(key);
            }
        } else {
            let selected = {
                let a = self.app.lock_recover();
                let n = a.inbox_view.len();
                if n == 0 {
                    None
                } else {
                    let pos = self.inbox_sel_id.as_deref().and_then(|id| {
                        a.inbox_view
                            .iter()
                            .position(|n| notification_id(n) == Some(id))
                    });
                    let npos = match pos {
                        Some(p) => (p as i64 + delta).clamp(0, n as i64 - 1) as usize,
                        None if delta > 0 => (delta - 1).clamp(0, n as i64 - 1) as usize,
                        None => (n as i64 + delta).clamp(0, n as i64 - 1) as usize,
                    };
                    notification_id(&a.inbox_view[npos]).map(str::to_string)
                }
            };
            if self.nd_open && self.inbox_sel_id != selected {
                self.close_inbox_preview();
                self.clear_notification_content();
            }
            self.inbox_sel_id = selected;
            self.sync_inbox_selection();
            self.inbox_scroll_to = self.inbox_sel;
        }
    }

    /// 模态 Esc 先于输入焦点处理；其余快捷键受输入焦点和详情浮层守卫，避免穿透到背景列表。
    fn hotkeys(&mut self, ctx: &egui::Context) {
        let ctx = ctx.clone();
        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.escape();
            return;
        }
        if self.handle_modal_key(false)
            || ctx.egui_wants_keyboard_input()
            || (self.view_mode == 0 && self.panel.is_some())
        {
            return;
        }
        if ctx.input(|i| i.modifiers.command && i.key_pressed(egui::Key::V)) {
            self.import_pr_from_clipboard();
            return;
        }
        let action = ctx.input(|i| {
            if i.key_pressed(egui::Key::ArrowDown) {
                Some(Action::Down)
            } else if i.key_pressed(egui::Key::ArrowUp) {
                Some(Action::Up)
            } else if i.key_pressed(egui::Key::PageDown) {
                Some(Action::PageDown)
            } else if i.key_pressed(egui::Key::PageUp) {
                Some(Action::PageUp)
            } else if i.key_pressed(egui::Key::Enter) {
                Some(Action::Activate)
            } else if i.key_pressed(egui::Key::O) {
                Some(Action::OpenBrowser)
            } else if i.key_pressed(egui::Key::P) {
                Some(Action::TogglePinned)
            } else if i.key_pressed(egui::Key::Num1) {
                Some(Action::SetPriority(1))
            } else if i.key_pressed(egui::Key::Num2) {
                Some(Action::SetPriority(2))
            } else if i.key_pressed(egui::Key::Num3) {
                Some(Action::SetPriority(3))
            } else {
                None
            }
        });
        if let Some(action) = action {
            self.perform_action(&ctx, action);
            return;
        }
        // "/" 聚焦搜索框
        if ctx.input(|i| i.key_pressed(egui::Key::Slash)) {
            ctx.memory_mut(|m| m.request_focus(ui_list::search_id()));
        }
    }

    /// 本地轮询定时（每轮重读当前间隔，设置页改间隔下轮生效）；远程由服务端调度。
    /// 在途去重：上一轮还没跑完就跳过本轮（不排队堆叠全量同步）。
    fn poll_tick(&mut self, ctx: &egui::Context) {
        if self.backend_kind() == backend::BackendKind::Remote {
            return;
        }
        let interval = {
            let a = self.app.lock_recover();
            poll_interval_for(a.cfg.poll_interval_min)
        };
        let elapsed = self.last_poll.elapsed();
        if elapsed >= interval {
            self.last_poll = Instant::now();
            let send = {
                let mut a = self.app.lock_recover();
                if a.sync_inflight {
                    false
                } else {
                    a.sync_inflight = true;
                    true
                }
            };
            if send {
                let _ = self.cmd_tx.send(Cmd::Sync);
            }
        } else {
            ctx.request_repaint_after((interval - elapsed).min(Duration::from_secs(5)));
        }
    }
}

impl eframe::App for EguiApp {
    /// 非绘制逻辑（eframe 0.37：窗口被完全遮挡/隐藏时不跑 ui()，只跑 logic()——
    /// 消息落地、轮询和 Windows 托盘还原必须在这里持续执行）。
    fn logic(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        self.sync_kimi_workspace_root();
        let (current_theme, visible) = {
            let theme = self.app.lock_recover().cfg.theme.clone();
            let visible = ctx.input(|input| input.viewport().visible().unwrap_or(true));
            (theme, visible)
        };
        self.backdrop.sync(frame, &current_theme, visible);
        self.clamp_geometry_once(ctx);
        self.poll_web_stops();
        self.poll_remote_connections(ctx);
        // ── 消息落地 ──
        let (messages, budget_exhausted) = take_message_batch(&self.msg_rx, MSG_BUDGET_PER_FRAME);
        for msg in messages {
            if let Some(server) = self.web_server.as_ref() {
                server.forward(&msg);
            }
            self.apply_msg(ctx, msg);
        }
        if budget_exhausted {
            ctx.request_repaint();
        }
        // F12 = 视口截图存系统临时目录 prdesk-shot.png；GPU 回读不受窗口遮挡/多屏 DPI 影响。
        if ctx.input(|i| i.key_pressed(egui::Key::F12)) {
            self.request_shot(&ctx);
        }
        self.transient_tick();
        self.poll_tick(ctx);

        if ctx.input(|i| i.viewport().close_requested()) {
            #[cfg(windows)]
            if !self.allow_close {
                tracing::info!("收到 close_requested：隐藏到托盘");
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
                self.save_geometry(ctx);
            }
            #[cfg(not(windows))]
            self.save_geometry(ctx);
        }

        self.hotkeys(ctx);
    }

    fn clear_color(&self, visuals: &egui::Visuals) -> [f32; 4] {
        if self.backdrop.mode() == native_backdrop::BackdropMode::Native {
            return [0.0, 0.0, 0.0, 0.0];
        }
        let fill = visuals.panel_fill;
        egui::Color32::from_rgba_unmultiplied(fill.r(), fill.g(), fill.b(), 255)
            .to_normalized_gamma_f32()
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        let (current_theme, wallpaper, wallpaper_opacity) = {
            let cfg = &self.app.lock_recover().cfg;
            (
                cfg.theme.clone(),
                cfg.glass_wallpaper_path(),
                cfg.glass_wallpaper_opacity,
            )
        };
        if self.backdrop.mode() == native_backdrop::BackdropMode::Gradient {
            theme::paint_background(&ctx, &current_theme);
        }
        if theme::is_glass(&current_theme)
            && let Some(path) = wallpaper
        {
            theme::paint_wallpaper(&ctx, &path, wallpaper_opacity);
        }

        // ── 布局：顶栏 / 状态栏 /（选中条）/ 中央视图 ──
        ui_list::top_bar(self, ui);
        ui_list::status_bar(self, ui);
        ui_list::selection_bar(self, ui);
        match self.view_mode {
            0 => {
                ui_list::pr_list_view(self, ui);
                ui_detail::detail_panel(self, ui);
            }
            1 => {
                ui_inbox::notif_preview(self, ui);
                ui_inbox::inbox_view(self, ui);
            }
            _ => {
                ui_agent::needs_you_view(self, ui);
            }
        }

        // ── 弹窗（模态，顶层）──
        ui_settings::settings_window(self, &ctx);
        ui_settings::onboarding_window(self, &ctx);
        ui_list::import_url_window(self, &ctx);
        ui_list::copy_picker_window(self, &ctx);
        ui_list::delete_confirm_window(self, &ctx);
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.remote_connections.invalidate();
        while let Some(completion) = self.remote_connections.poll() {
            let (RoutedRemoteConnection::Current(result) | RoutedRemoteConnection::Stale(result)) =
                completion;
            let _ = discard_remote_connection(result);
        }
        if let Some(server) = self.web_server.take() {
            let _ = stop_web_in_background(server);
        }
        if let Some(backend) = self.backend.take() {
            let _ = shutdown_backend_in_background(backend);
        }
        #[cfg(windows)]
        if let Some(t) = self.tray.as_mut() {
            t.stop();
        }
    }
}

// ── 主题 / 字体 ──

pub fn apply_theme(ctx: &egui::Context, theme: &str) {
    theme::apply(ctx, theme);
}

/// 字号档位：从 egui 默认基准重算（不累乘，避免多次切换漂移）。
pub fn apply_font_scale(ctx: &egui::Context, scale: f32) {
    use std::collections::BTreeMap;
    let base: BTreeMap<egui::TextStyle, egui::FontId> = egui::Style::default().text_styles;
    ctx.all_styles_mut(|style| {
        style.text_styles = base
            .iter()
            .map(|(k, v)| {
                (
                    k.clone(),
                    egui::FontId {
                        size: v.size * scale,
                        ..v.clone()
                    },
                )
            })
            .collect();
    });
}

struct LoadedRuntime {
    cfg: Config,
    db: Option<Db>,
    cfg_path: PathBuf,
}

fn load_runtime(config_override: Option<PathBuf>) -> anyhow::Result<LoadedRuntime> {
    // 配置锚定：cwd 里的 config.toml 优先（开发期从仓库根跑 exe 时，配置+数据都在
    // 仓库根，cargo clean 清 target/ 不会误伤——真实教训）；cwd 没有则用 exe 旁的
    //（便携分发场景：双击 exe 时配置+数据在 exe 旁，行为不变）。
    let exe_dir = pr_desk_rs::exe_dir();
    let exe_cfg = exe_dir.join("config.toml");
    let cwd_cfg = PathBuf::from("config.toml");
    let cfg_path = config_override.unwrap_or_else(|| {
        if cwd_cfg.exists() && cwd_cfg != exe_cfg {
            cwd_cfg
        } else {
            exe_cfg
        }
    });
    let cfg_path = std::path::absolute(cfg_path)?;
    let cfg = Config::load(&cfg_path)?;
    // 数据目录跟随配置目录（同上：防 cargo clean 误伤）
    let data_dir = cfg_path.parent().unwrap_or(&exe_dir).join("data");
    pr_desk_rs::set_data_dir(data_dir.clone());
    std::fs::create_dir_all(&data_dir)?;
    // 启动档案名收口：active_profile 指向不存在/非法的档案时回退本地（内存修正，不写盘）
    let active_name = if cfg.has_profile(&cfg.active_profile) {
        cfg.active_profile.clone()
    } else {
        "local".to_string()
    };
    let db = if cfg.backend_mode == "remote" {
        None
    } else {
        let db_path = profile_db_path(&data_dir, &active_name);
        if let Some(parent) = db_path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        Some(Db::open(&db_path)?)
    };
    let cfg = Config {
        active_profile: active_name,
        ..cfg
    };
    Ok(LoadedRuntime { cfg, db, cfg_path })
}

struct ServeOptions {
    config: Option<PathBuf>,
    bind: std::net::IpAddr,
    port: u16,
    enable_web_kimi: bool,
}

fn parse_serve_options(args: &[std::ffi::OsString]) -> anyhow::Result<ServeOptions> {
    let mut options = ServeOptions {
        config: None,
        bind: std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST),
        port: 8787,
        enable_web_kimi: false,
    };
    let mut index = 0;
    while index < args.len() {
        let flag = args[index]
            .to_str()
            .ok_or_else(|| anyhow::anyhow!("serve options must be valid UTF-8"))?;
        if flag == "--enable-web-kimi" {
            options.enable_web_kimi = true;
            index += 1;
            continue;
        }
        let value = args
            .get(index + 1)
            .ok_or_else(|| anyhow::anyhow!("missing value for {flag}"))?;
        match flag {
            "--config" => options.config = Some(PathBuf::from(value)),
            "--bind" => {
                options.bind = value
                    .to_str()
                    .ok_or_else(|| anyhow::anyhow!("bind address must be valid UTF-8"))?
                    .parse()
                    .map_err(|_| anyhow::anyhow!("invalid bind IP address"))?;
            }
            "--port" => {
                options.port = value
                    .to_str()
                    .ok_or_else(|| anyhow::anyhow!("port must be valid UTF-8"))?
                    .parse::<u16>()
                    .ok()
                    .filter(|port| *port != 0)
                    .ok_or_else(|| anyhow::anyhow!("port must be between 1 and 65535"))?;
            }
            _ => anyhow::bail!("unknown serve option: {flag}"),
        }
        index += 2;
    }
    Ok(options)
}

fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_e| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();

    if update_install::run_update_helper_from_env()? {
        return Ok(());
    }

    let args: Vec<std::ffi::OsString> = std::env::args_os().collect();
    if args.get(1).is_some_and(|arg| arg == "serve") {
        let options = parse_serve_options(&args[2..])?;
        let LoadedRuntime { cfg, db, cfg_path } = load_runtime(options.config)?;
        let db = db.ok_or_else(|| anyhow::anyhow!("serve requires backend_mode = \"local\""))?;
        return web::run(
            cfg,
            db,
            cfg_path,
            options.bind,
            options.port,
            options.enable_web_kimi,
        );
    }
    let LoadedRuntime { cfg, db, cfg_path } = load_runtime(None)?;
    let remote_options = if cfg.backend_mode == "remote" {
        Some(remote::RemoteOptions::from_config(&cfg)?)
    } else {
        None
    };

    // 窗口几何记忆：配置里有记录才应用（首启不覆盖默认值；小于最小值视为垃圾忽略）
    let (w, h) = match (cfg.window_width, cfg.window_height) {
        (Some(w), Some(h)) if w >= 900.0 && h >= 480.0 => (w as f32, h as f32),
        _ => (1280.0, 760.0),
    };
    // 窗口图标：PR 形状 logo（assets/app-icon-256.png，Slint 版 app.svg 的离线渲染）
    let icon = {
        let img = image::load_from_memory(include_bytes!("../assets/app-icon-256.png"))
            .expect("内嵌图标 PNG 解码失败")
            .to_rgba8();
        let (iw, ih) = img.dimensions();
        egui::IconData {
            rgba: img.into_raw(),
            width: iw,
            height: ih,
        }
    };
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_transparent(true)
            .with_inner_size([w, h])
            // 记忆尺寸若是在更大显示器上存的，钳到当前显示器——否则窗口下缘掉出屏幕，
            // 底部多选操作条/状态栏整排不可见（用户「下方的功能框没有出现」的主因）
            .with_clamp_size_to_monitor_size(true)
            .with_icon(icon),
        ..Default::default()
    };

    let unconfigured = remote_options.is_none() && cfg.is_unconfigured();
    let gh_token_from_env = std::env::var("GITHUB_TOKEN")
        .map(|t| !t.is_empty())
        .unwrap_or(false);
    let profile_names = cfg.profile_names();
    let status_msg = config_status(&cfg);
    let update_build = pr_desk_rs::update::BuildInfo::current()?;

    eframe::run_native(
        "PR Desk",
        options,
        Box::new(move |cc| {
            system_fonts::install(&cc.egui_ctx);
            apply_theme(&cc.egui_ctx, &cfg.theme);
            apply_font_scale(&cc.egui_ctx, cfg.font_scale);
            let backdrop = native_backdrop::NativeBackdrop::new(cc, &cfg.theme);

            let (msg_tx, msg_rx) = mpsc::channel::<Msg>();
            let app = Arc::new(Mutex::new(App::new(cfg.clone(), db)));
            app.lock_recover().status_msg = status_msg;
            let backend = match remote_options.clone() {
                Some(options) => backend::BackendSession::remote(
                    app.clone(),
                    msg_tx.clone(),
                    cc.egui_ctx.clone(),
                    options,
                )
                .map_err(|error| -> Box<dyn std::error::Error + Send + Sync> { error.into() })?,
                None => backend::BackendSession::local(
                    app.clone(),
                    msg_tx.clone(),
                    cc.egui_ctx.clone(),
                    cfg_path.clone(),
                ),
            };
            let cmd_tx = backend.cmd_tx();
            // Windows 托盘：左键还原 / 右键菜单「显示 / 退出」。
            #[cfg(windows)]
            let tray = {
                let lang = cfg.language.clone();
                tray::Tray::start(
                    msg_tx.clone(),
                    cc.egui_ctx.clone(),
                    tr(&lang, "tray_show"),
                    tr(&lang, "tray_quit"),
                )
            };

            if backend.kind() == backend::BackendKind::Local {
                let _ = cmd_tx.send(Cmd::RefreshGithub);
                let _ = cmd_tx.send(Cmd::Sync);
            }

            let mut egui_app = EguiApp {
                app,
                cmd_tx,
                msg_rx,
                backend: Some(backend),
                md_cache: egui_commonmark::CommonMarkCache::default(),
                last_poll: Instant::now(),
                cfg_path,
                backdrop,
                view_mode: 0,
                profile_names,
                filter_buf: String::new(),
                col_widths: ui_list::default_col_widths(),
                diff_requested: None,
                header_drag_at: None,
                panel: None,
                diff_files: Vec::new(),
                panel_tab: 0,
                panel_width_cur: cfg.panel_width.unwrap_or(420.0).max(320.0) as f32,
                review_run_started: None,
                agent_confirm: None,
                next_kimi_request_id: 0,
                kimi_terminal: None,
                kimi_terminal_error: String::new(),
                kimi_terminal_preparing: false,
                kimi_prepare_id: 0,
                kimi_context: None,
                kimi_key: None,
                kimi_terminal_cache: HashMap::new(),
                kimi_workspace: KimiWorkspaceGeneration::new(cfg.kimi_workspace_root_path()),
                scroll_to: None,
                inbox_loading: false,
                inbox_sel_id: None,
                inbox_sel: None,
                inbox_scroll_to: None,
                nd_open: false,
                nd_tab: 0,
                nd_epoch: 0,
                nd_title: String::new(),
                nd_kind: String::new(),
                nd_kind_label: String::new(),
                nd_state: String::new(),
                nd_loading: false,
                nd_convo: Vec::new(),
                nd_files: Vec::new(),
                nd_diff: Vec::new(),
                mar_confirm: None,
                copy_picker_open: false,
                delete_confirm: None,
                geom_clamped: false,
                settings_open: false,
                settings_reset_geometry: true,
                settings_tab: 0,
                settings_profile: "local".into(),
                s_backend_name: cfg.remote_backend_name.clone(),
                s_backend_url: cfg.remote_backend_url.clone(),
                s_backend_token: cfg.remote_backend_token.clone(),
                remote_backend_active_name: remote_options
                    .is_some()
                    .then(|| cfg.remote_backend_name.clone()),
                remote_connections: RemoteConnectionTasks::default(),
                local_active_profile: cfg.active_profile.clone(),
                s_server: String::new(),
                s_sync_token: String::new(),
                s_ak: String::new(),
                s_gh_token: String::new(),
                s_proxy: String::new(),
                s_repos: String::new(),
                s_poll: Default::default(),
                s_llm_base: String::new(),
                s_llm_key: String::new(),
                s_llm_model: String::new(),
                s_ocr_path: String::new(),
                s_review_conc: Default::default(),
                s_auto_review_on_insert: Default::default(),
                s_auto_agent_rereview: false,
                s_agent_review_conc: 2,
                s_kimi_cli_path: String::new(),
                s_kimi_workspace_root: String::new(),
                s_glass_wallpaper_path: String::new(),
                s_glass_wallpaper_opacity: 1.0,
                s_web_bind: cfg.web_bind.clone(),
                s_web_port: cfg.web_port,
                s_web_token: cfg.web_token.clone(),
                s_web_kimi: cfg.web_kimi_enabled,
                web_server: None,
                web_stops: WebStopTasks::default(),
                s_review_prompt: String::new(),
                s_prompt_loading: false,
                dialog_error: String::new(),
                model_list: Vec::new(),
                model_list_open: false,
                adding_profile: false,
                add_profile_name: String::new(),
                del_confirm: None,
                database_busy: false,
                last_database_export: None,
                import_database_source: None,
                import_profile_name: String::new(),
                gh_token_from_env,
                update_build,
                update_checking: false,
                update_preparing: false,
                update_status: None,
                update_prepared: None,
                update_error: String::new(),
                onboarding_dismissed: false,
                import_url_open: false,
                import_url_buf: String::new(),
                allow_close: false,
                #[cfg(windows)]
                tray: Some(tray),
                #[cfg(windows)]
                tray_msg_tx: msg_tx.clone(),
                #[cfg(windows)]
                tray_ctx: cc.egui_ctx.clone(),
            };
            egui_app.check_for_update(true);
            if unconfigured {
                crate::ui_settings::open_settings(&mut egui_app);
            }
            Ok(Box::new(egui_app))
        }),
    )
    // eframe 的错误类型不保证 Send+Sync，转字符串收敛进 anyhow
    .map_err(|e| anyhow::anyhow!("{e}"))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn notification(id: &str, number: i64, title: &str) -> serde_json::Value {
        serde_json::json!({
            "id": id,
            "repo": "owner/repo",
            "number": number,
            "title": title,
            "kind": "PullRequest",
            "url": format!("https://github.com/owner/repo/pull/{number}"),
            "state": "open"
        })
    }

    #[test]
    fn backend_switch_resets_update_tasks_and_previous_results() {
        let mut checking = true;
        let mut preparing = true;
        let mut status = Some(pr_desk_rs::update::UpdateStatus::UpToDate);
        let mut prepared = Some(update_install::PreparedUpdate {
            staging_dir: PathBuf::from("old-staging"),
            package_dir: PathBuf::from("old-package"),
            install_dir: PathBuf::from("old-install"),
        });
        let mut error = "old error".to_string();

        reset_update_task_state(
            &mut checking,
            &mut preparing,
            &mut status,
            &mut prepared,
            &mut error,
        );

        assert!(!checking);
        assert!(!preparing);
        assert!(status.is_none());
        assert!(prepared.is_none());
        assert!(error.is_empty());
    }

    #[test]
    fn background_disposal_does_not_wait_for_blocked_drop() {
        struct BlockingDrop {
            started: mpsc::Sender<()>,
            release: mpsc::Receiver<()>,
        }

        impl Drop for BlockingDrop {
            fn drop(&mut self) {
                let _ = self.started.send(());
                let _ = self.release.recv();
            }
        }

        let (started_tx, started_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let (returned_tx, returned_rx) = mpsc::sync_channel(1);
        let caller = std::thread::spawn(move || {
            let cleanup = dispose_in_background(BlockingDrop {
                started: started_tx,
                release: release_rx,
            });
            returned_tx.send(cleanup).unwrap();
        });
        let cleanup = match returned_rx.recv_timeout(Duration::from_secs(5)) {
            Ok(cleanup) => cleanup,
            Err(error) => {
                let _ = release_tx.send(());
                panic!("background disposal must return before Drop finishes: {error}");
            }
        };
        caller.join().unwrap();
        started_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("background disposal should start dropping the value");
        assert!(!cleanup.is_finished());

        release_tx.send(()).unwrap();
        cleanup.join().unwrap();
    }

    #[test]
    fn web_stop_completion_gates_restart_and_recovers_after_failure() {
        let mut tasks = WebStopTasks::default();
        let (release_tx, release_rx) = mpsc::channel();
        let (returned_tx, returned_rx) = mpsc::sync_channel(1);
        let starter = std::thread::spawn(move || {
            tasks.start_with(None, move || {
                release_rx.recv().unwrap();
                Err("stop failed".into())
            });
            returned_tx.send(tasks).unwrap();
        });

        let mut tasks = returned_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("starting a Web stop must not wait for server shutdown");
        starter.join().unwrap();
        assert!(tasks.is_stopping());
        assert!(tasks.poll().is_none());

        release_tx.send(()).unwrap();
        let completion = tasks.rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(tasks.route(completion), Err("stop failed".into()));
        assert!(!tasks.is_stopping());
        assert!(tasks.poll().is_none());

        tasks.start_with(None, || Ok(()));
        assert!(tasks.is_stopping());
        let completion = tasks.rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(tasks.route(completion), Ok(()));
        assert!(!tasks.is_stopping());
    }

    #[test]
    fn message_burst_respects_budget_and_drains_remainder() {
        let (tx, rx) = mpsc::channel();
        for i in 0..10 {
            tx.send(Msg::Status(i.to_string())).unwrap();
        }

        let mut batches = 0;
        let mut seen = Vec::new();
        loop {
            let (messages, budget_exhausted) = take_message_batch(&rx, 3);
            batches += 1;
            assert!(messages.len() <= 3);
            for msg in messages {
                let Msg::Status(text) = msg else {
                    panic!("unexpected message");
                };
                seen.push(text);
            }
            if !budget_exhausted {
                break;
            }
        }
        assert_eq!(batches, 4);
        assert_eq!(seen, (0..10).map(|i| i.to_string()).collect::<Vec<_>>());
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn message_batch_keeps_final_snapshots_progress_and_identity() {
        let (tx, rx) = mpsc::channel();
        let progress = |number: i64, text: &str, log: &[&str]| Msg::ReviewProgress {
            repo: "o/r".into(),
            number,
            text: text.into(),
            log: log.iter().map(|line| (*line).into()).collect(),
        };
        tx.send(Msg::Rows(vec![serde_json::json!({"version": "old"})]))
            .unwrap();
        tx.send(Msg::DiffParsed {
            repo: "o/r".into(),
            number: 1,
            head_sha: "head".into(),
            files: vec![],
        })
        .unwrap();
        tx.send(progress(1, "old", &["old-log"])).unwrap();
        tx.send(Msg::ReviewDone {
            repo: "o/r".into(),
            number: 1,
        })
        .unwrap();
        tx.send(Msg::Rows(vec![serde_json::json!({"version": "new"})]))
            .unwrap();
        tx.send(progress(2, "other", &["other-log"])).unwrap();
        tx.send(progress(1, "final", &["final-1", "final-2"]))
            .unwrap();
        tx.send(Msg::InboxRows(vec![
            serde_json::json!({"version": "old-inbox"}),
        ]))
        .unwrap();
        tx.send(Msg::InboxRows(vec![
            serde_json::json!({"version": "new-inbox"}),
        ]))
        .unwrap();

        let (messages, budget_exhausted) = take_message_batch(&rx, 32);
        assert!(!budget_exhausted);
        assert_eq!(messages.len(), 6);
        assert!(matches!(messages[0], Msg::DiffParsed { .. }));
        assert!(matches!(messages[1], Msg::ReviewDone { .. }));

        let mut final_rows = None;
        let mut final_inbox = None;
        let mut final_progress = HashMap::new();
        let mut diff_count = 0;
        for msg in &messages {
            match msg {
                Msg::Rows(rows) => final_rows = Some(rows),
                Msg::InboxRows(rows) => final_inbox = Some(rows),
                Msg::DiffParsed { .. } => diff_count += 1,
                Msg::ReviewProgress {
                    repo,
                    number,
                    text,
                    log,
                } => {
                    final_progress.insert((repo.clone(), *number), (text.clone(), log.clone()));
                }
                Msg::ReviewDone { repo, number } => {
                    final_progress.remove(&(repo.clone(), *number));
                }
                _ => panic!("unexpected message"),
            }
        }
        assert_eq!(final_rows.unwrap()[0]["version"], "new");
        assert_eq!(final_inbox.unwrap()[0]["version"], "new-inbox");
        assert_eq!(diff_count, 1);
        assert_eq!(final_progress.len(), 2);
        assert_eq!(
            final_progress[&("o/r".to_string(), 1)],
            (
                "final".to_string(),
                vec!["final-1".to_string(), "final-2".to_string()]
            )
        );
        assert_eq!(
            final_progress[&("o/r".to_string(), 2)],
            ("other".to_string(), vec!["other-log".to_string()])
        );
    }

    fn remote_ready_for_test(name: &str) -> RemoteConnectionReady {
        let cfg = Config::default();
        let app = Arc::new(Mutex::new(App::new(cfg.clone(), None)));
        let (msg_tx, msg_rx) = mpsc::channel();
        let backend = backend::BackendSession::local_candidate(
            app.clone(),
            msg_tx.clone(),
            egui::Context::default(),
            PathBuf::from(format!("target/remote-connection-{name}.toml")),
        );
        RemoteConnectionReady {
            kind: backend::BackendKind::Remote,
            name: name.into(),
            cfg,
            app,
            backend,
            msg_tx,
            msg_rx,
        }
    }

    #[test]
    fn remote_connection_config_replays_request_on_latest_settings() {
        let mut requested = Config::default();
        requested.theme = "light".into();
        requested.active_profile = "clicked-local".into();
        requested
            .upsert_remote_backend("selected", "https://new.example.com", "new-token")
            .unwrap();

        let mut latest = Config::default();
        latest.theme = "glass-dark".into();
        latest.server_url = "https://latest-sync.example.com".into();
        latest.active_profile = "latest-local".into();
        latest
            .upsert_remote_backend("other", "https://other.example.com", "other-token")
            .unwrap();
        latest
            .upsert_remote_backend("selected", "https://old.example.com", "old-token")
            .unwrap();

        let cfg = remote_connection_config(&latest, &requested, "remote-profile").unwrap();
        assert_eq!(cfg.theme, "glass-dark");
        assert_eq!(cfg.server_url, "https://latest-sync.example.com");
        assert_eq!(cfg.backend_mode, "remote");
        assert_eq!(cfg.active_profile, "remote-profile");
        assert_eq!(cfg.remote_backends.len(), 2);
        let other = cfg
            .remote_backends
            .iter()
            .find(|backend| backend.name == "other")
            .unwrap();
        assert_eq!(other.url, "https://other.example.com");
        assert_eq!(other.token, "other-token");
        assert_eq!(cfg.remote_backend_name, "selected");
        assert_eq!(cfg.remote_backend_url, "https://new.example.com");
        assert_eq!(cfg.remote_backend_token, "new-token");
    }

    #[test]
    fn local_connection_config_only_replays_mode_and_profile() {
        let mut requested = Config::default();
        requested.theme = "light".into();
        requested.backend_mode = "local".into();
        requested.active_profile = "chosen-local".into();

        let mut latest = Config::default();
        latest.theme = "glass-dark".into();
        latest.backend_mode = "remote".into();
        latest.active_profile = "remote-profile".into();
        latest
            .upsert_remote_backend("selected", "https://remote.example.com", "token")
            .unwrap();

        let cfg = local_connection_config(&latest, &requested);
        assert_eq!(cfg.backend_mode, "local");
        assert_eq!(cfg.active_profile, "chosen-local");
        assert_eq!(cfg.theme, "glass-dark");
        assert_eq!(cfg.remote_backend_name, "selected");
        assert_eq!(cfg.remote_backend_url, "https://remote.example.com");
        assert_eq!(cfg.remote_backend_token, "token");
    }

    #[test]
    fn remote_connection_start_returns_while_delayed_candidate_is_blocked() {
        let mut tasks = RemoteConnectionTasks::default();
        let ctx = egui::Context::default();
        let (release_tx, release_rx) = mpsc::channel();
        let (returned_tx, returned_rx) = mpsc::sync_channel(1);
        let starter = std::thread::spawn(move || {
            tasks.spawn(backend::BackendKind::Remote, &ctx, move || {
                release_rx.recv().unwrap();
                Err("delayed candidate".into())
            });
            returned_tx.send(tasks).unwrap();
        });

        let mut tasks = returned_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("starting a remote connection must not wait for the candidate");
        starter.join().unwrap();
        assert!(tasks.is_connecting());
        assert_eq!(tasks.pending_kind(), Some(backend::BackendKind::Remote));
        assert!(tasks.poll().is_none());

        release_tx.send(()).unwrap();
        let completion = tasks.rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(matches!(
            tasks.route(completion),
            RoutedRemoteConnection::Current(Err(error)) if error == "delayed candidate"
        ));
        assert!(!tasks.is_connecting());
        assert_eq!(tasks.pending_kind(), None);
    }

    #[test]
    fn local_connection_start_returns_while_delayed_candidate_is_blocked() {
        let mut tasks = RemoteConnectionTasks::default();
        let ctx = egui::Context::default();
        let (release_tx, release_rx) = mpsc::channel();
        let (returned_tx, returned_rx) = mpsc::sync_channel(1);
        let starter = std::thread::spawn(move || {
            tasks.spawn(backend::BackendKind::Local, &ctx, move || {
                release_rx.recv().unwrap();
                Err("delayed local candidate".into())
            });
            returned_tx.send(tasks).unwrap();
        });

        let mut tasks = returned_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("starting a local connection must not wait for the candidate");
        starter.join().unwrap();
        assert!(tasks.is_connecting());
        assert_eq!(tasks.pending_kind(), Some(backend::BackendKind::Local));
        assert!(tasks.poll().is_none());

        release_tx.send(()).unwrap();
        let completion = tasks.rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(matches!(
            tasks.route(completion),
            RoutedRemoteConnection::Current(Err(error)) if error == "delayed local candidate"
        ));
        assert!(!tasks.is_connecting());
        assert_eq!(tasks.pending_kind(), None);
    }

    #[test]
    fn late_success_is_discarded_without_completing_the_new_connection() {
        let mut tasks = RemoteConnectionTasks::default();
        let ctx = egui::Context::default();
        let (old_release_tx, old_release_rx) = mpsc::channel();
        let (new_release_tx, new_release_rx) = mpsc::channel();
        tasks.spawn(backend::BackendKind::Remote, &ctx, move || {
            old_release_rx.recv().unwrap();
            Ok(remote_ready_for_test("old"))
        });
        let old_generation = tasks.generation;
        tasks.spawn(backend::BackendKind::Local, &ctx, move || {
            new_release_rx.recv().unwrap();
            Err("new candidate failed".into())
        });
        let new_generation = tasks.generation;

        old_release_tx.send(()).unwrap();
        let old_completion = tasks.rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(old_completion.generation, old_generation);
        match tasks.route(old_completion) {
            RoutedRemoteConnection::Stale(Ok(ready)) => {
                assert_eq!(ready.name, "old");
                let candidate_app = ready.app.clone();
                let app_lock = candidate_app.lock_recover();
                let cleanup = discard_remote_connection(Ok(ready))
                    .expect("successful stale candidate has a cleanup thread");
                assert!(!cleanup.is_finished());
                assert_eq!(tasks.active, Some(new_generation));
                assert_eq!(tasks.pending_kind(), Some(backend::BackendKind::Local));
                drop(app_lock);
                cleanup.join().unwrap();
            }
            _ => panic!("late successful candidate must be stale"),
        }
        assert_eq!(tasks.active, Some(new_generation));

        new_release_tx.send(()).unwrap();
        let new_completion = tasks.rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(matches!(
            tasks.route(new_completion),
            RoutedRemoteConnection::Current(Err(error)) if error == "new candidate failed"
        ));
        assert!(!tasks.is_connecting());
        assert_eq!(tasks.pending_kind(), None);
    }

    #[test]
    fn diff_head_guard_uses_current_rows_and_panel_snapshots() {
        let rows = vec![serde_json::json!({
            "repo": "owner/repo",
            "number": 7,
            "head_sha": "head-a"
        })];
        let selected = ("owner/repo".to_string(), 7);
        assert!(diff_head_matches(
            &rows,
            Some(&selected),
            Some("head-a"),
            "owner/repo",
            7,
            "head-a"
        ));
        assert!(!diff_head_matches(
            &rows,
            Some(&selected),
            Some("head-a"),
            "owner/repo",
            7,
            "head-b"
        ));
        assert!(!diff_head_matches(
            &rows,
            Some(&selected),
            Some("head-b"),
            "owner/repo",
            7,
            "head-a"
        ));
        assert!(!diff_head_matches(
            &rows,
            None,
            Some("head-a"),
            "owner/repo",
            7,
            "head-a"
        ));
    }

    #[test]
    fn load_runtime_absolutizes_relative_config_and_data_paths() {
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = PathBuf::from(format!(
            "target/pr-desk-relative-config-{}-{unique}",
            std::process::id()
        ));
        let cfg_path = root.join("config.toml");
        let runtime = load_runtime(Some(cfg_path.clone())).unwrap();

        assert!(runtime.cfg_path.is_absolute());
        assert_eq!(runtime.cfg_path, std::path::absolute(&cfg_path).unwrap());
        let data_dir = runtime.cfg_path.parent().unwrap().join("data");
        assert_eq!(pr_desk_rs::data_dir(), data_dir);
        assert!(data_dir.is_dir());

        drop(runtime);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn workspace_generation_tracks_root_changes() {
        let first_root = std::env::temp_dir().join("pr-desk-main-workspace-a");
        let second_root = std::env::temp_dir().join("pr-desk-main-workspace-b");
        let mut workspace = KimiWorkspaceGeneration::new(first_root.clone());
        assert!(!workspace.set_root(&first_root));
        assert_eq!(workspace.generation, 0);
        assert!(workspace.set_root(&second_root));
        assert_eq!(workspace.generation, 1);
        assert!(!workspace.set_root(&second_root));
        assert_eq!(workspace.generation, 1);
    }

    #[test]
    fn inbox_selection_uses_stable_nonempty_ids() {
        let first = notification("thread-a", 1, "first");
        let second = notification("thread-b", 2, "second");
        let preview =
            notification_preview(&[first.clone(), second.clone()], Some("thread-b"), "zh").unwrap();
        assert_eq!(preview.index, 1);
        assert_eq!(preview.number, 2);
        assert_eq!(preview.kind_label, "拉取请求");

        let mut reordered = vec![second, first];
        reordered[0]["title"] = "updated".into();
        reordered[0]["state"] = "merged".into();
        let preview = notification_preview(&reordered, Some("thread-b"), "en").unwrap();
        assert_eq!(preview.index, 0);
        assert_eq!(preview.id, "thread-b");
        assert_eq!(preview.title, "updated");
        assert_eq!(preview.state, "merged");
        assert_eq!(preview.kind_label, "Pull Request");

        reordered.remove(0);
        assert!(notification_preview(&reordered, Some("thread-b"), "en").is_none());

        let first = notification("thread-a", 7, "first thread");
        let second = notification("thread-b", 7, "second thread");
        let preview = notification_preview(&[first, second], Some("thread-b"), "en").unwrap();
        assert_eq!(preview.index, 1);
        assert_eq!(preview.id, "thread-b");
        assert_eq!(preview.title, "second thread");

        let row = notification("", 1, "missing id");
        assert!(notification_preview(&[row], None, "zh").is_none());
        assert!(
            notification_preview(&[notification("thread-a", 1, "first")], Some(""), "zh").is_none()
        );
    }

    #[test]
    fn modal_priority_matches_visual_stacking() {
        assert_eq!(
            top_modal(true, true, true, true, true),
            Some(Modal::DeleteConfirm)
        );
        assert_eq!(
            top_modal(true, true, true, false, true),
            Some(Modal::CopyPicker)
        );
        assert_eq!(
            top_modal(true, true, false, false, true),
            Some(Modal::ImportUrl)
        );
        assert_eq!(
            top_modal(true, false, false, false, true),
            Some(Modal::Settings)
        );
        assert_eq!(
            top_modal(false, false, false, false, true),
            Some(Modal::Onboarding)
        );
        assert_eq!(top_modal(false, false, false, false, false), None);
    }

    #[test]
    fn page_size_uses_view_row_height_and_current_viewport() {
        assert_eq!(page_rows_for(0, 600.0), 19);
        assert_eq!(page_rows_for(1, 600.0), 15);
        assert_eq!(page_rows_for(0, 760.0), 25);
        assert_eq!(page_rows_for(1, 760.0), 20);
        assert_eq!(page_rows_for(0, 100.0), 1);
    }

    #[test]
    fn inbox_only_actions_match_real_hotkey_scope() {
        assert!(action_enabled(1, Action::OpenBrowser));
        assert!(action_enabled(1, Action::Activate));
        assert!(action_enabled(1, Action::PageDown));
        assert!(!action_enabled(1, Action::TogglePinned));
        assert!(!action_enabled(1, Action::SetPriority(1)));
        assert!(action_enabled(0, Action::TogglePinned));
        assert!(action_enabled(0, Action::SetPriority(1)));
    }
}
