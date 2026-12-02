//! PR Desk 桌面端：egui/eframe UI（自 Slint 版全量移植）。
//! 纯逻辑在 lib（pr_desk_rs）与本 crate 的 state.rs；worker.rs 是后台命令循环；
//! 本文件做装配：窗口/字体/主题/托盘/几何记忆/快捷键/消息落地。

// dumpstate 的大 json!{} 字面量会撞默认递归上限
#![recursion_limit = "512"]

mod avatars;
mod kimi_terminal;
mod native_backdrop;
mod state;
mod system_fonts;
mod theme;
#[cfg(windows)]
mod tray;
mod ui_components;
mod ui_detail;
mod ui_detail_model;
mod ui_inbox;
mod ui_list;
mod ui_list_model;
mod ui_review;
mod ui_settings;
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

const MAX_PARKED_KIMI_TERMINALS: usize = 4;

fn test_artifact_path(name: &str) -> PathBuf {
    let directory = std::env::var_os("PR_DESK_TEST_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let _ = std::fs::create_dir_all(&directory);
    directory.join(name)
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

fn page_rows_for_layout(view_mode: usize, viewport_height: f32, viewport_width: f32) -> i64 {
    let row_height = if view_mode == 0 {
        ui_list_model::list_layout(viewport_width).row_height
    } else {
        30.0
    };
    ((viewport_height - 140.0) / row_height).floor().max(1.0) as i64
}

#[cfg(test)]
fn page_rows_for(view_mode: usize, viewport_height: f32) -> i64 {
    page_rows_for_layout(view_mode, viewport_height, 1280.0)
}

fn action_enabled(view_mode: usize, action: Action) -> bool {
    view_mode == 0 || !matches!(action, Action::TogglePinned | Action::SetPriority(_))
}

fn detail_blocks_list_actions(view_mode: usize, detail_open: bool) -> bool {
    view_mode == 0 && detail_open
}

fn poll_interval_for(value: u64) -> Duration {
    Duration::from_secs(normalize_poll_interval_min(value) * 60)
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

#[derive(Clone, Debug, PartialEq, Eq)]
struct PanelRequest {
    profile: String,
    generation: u64,
    repo: String,
    number: i64,
}

impl PanelRequest {
    fn new(app: &Arc<Mutex<App>>, repo: String, number: i64) -> Self {
        let a = app.lock_recover();
        Self {
            profile: a.cfg.active_profile.clone(),
            generation: a.profile_generation,
            repo,
            number,
        }
    }

    fn key(&self) -> (String, i64) {
        (self.repo.clone(), self.number)
    }

    fn allows(
        &self,
        selected: &Option<(String, i64)>,
        current_profile: &str,
        current_generation: u64,
        repo: &str,
        number: i64,
    ) -> bool {
        self.repo == repo
            && self.number == number
            && selected.as_ref() == Some(&self.key())
            && self.profile == current_profile
            && self.generation == current_generation
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct DiffRequest {
    profile: String,
    generation: u64,
    request_id: u64,
    repo: String,
    number: i64,
    head_sha: String,
}

impl DiffRequest {
    fn new(
        app: &Arc<Mutex<App>>,
        request_id: u64,
        repo: String,
        number: i64,
        head_sha: String,
    ) -> Self {
        let a = app.lock_recover();
        Self {
            profile: a.cfg.active_profile.clone(),
            generation: a.profile_generation,
            request_id,
            repo,
            number,
            head_sha,
        }
    }

    fn accepts(
        &self,
        profile: &str,
        generation: u64,
        request_id: u64,
        repo: &str,
        number: i64,
        result_head: &str,
        current_profile: &str,
        current_generation: u64,
        current_head: &str,
        failure: bool,
    ) -> bool {
        let head_matches = if failure && result_head.is_empty() {
            self.head_sha == current_head
        } else {
            self.head_sha == result_head && self.head_sha == current_head
        };
        self.profile == profile
            && self.generation == generation
            && self.request_id == request_id
            && self.repo == repo
            && self.number == number
            && self.profile == current_profile
            && self.generation == current_generation
            && head_matches
    }
}

#[derive(Default)]
struct DiffRequestState {
    active: Option<DiffRequest>,
    finished: Option<DiffRequest>,
}

impl DiffRequestState {
    fn begin(&mut self, request: DiffRequest) {
        self.active = Some(request);
    }

    fn should_request(&self, repo: &str, number: i64, head_sha: &str) -> bool {
        let matches = |request: &DiffRequest| {
            request.repo == repo && request.number == number && request.head_sha == head_sha
        };
        if self.active.as_ref().is_some_and(&matches)
            || self.finished.as_ref().is_some_and(&matches)
        {
            return false;
        }
        true
    }

    #[allow(clippy::too_many_arguments)]
    fn accept(
        &mut self,
        profile: &str,
        generation: u64,
        request_id: u64,
        repo: &str,
        number: i64,
        result_head: &str,
        current_profile: &str,
        current_generation: u64,
        current_head: &str,
        failure: bool,
    ) -> Option<DiffRequest> {
        let accepted = self.active.as_ref().is_some_and(|request| {
            request.accepts(
                profile,
                generation,
                request_id,
                repo,
                number,
                result_head,
                current_profile,
                current_generation,
                current_head,
                failure,
            )
        });
        if !accepted {
            return None;
        }
        let request = self.active.take().expect("accepted request is present");
        self.finished = Some(request.clone());
        Some(request)
    }
}

fn next_diff_request_id(counter: &mut u64) -> u64 {
    *counter = counter.wrapping_add(1).max(1);
    *counter
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ScopedInboxRequest {
    profile: String,
    generation: u64,
    thread_id: String,
    request_id: u64,
}

impl ScopedInboxRequest {
    fn allows(
        &self,
        profile: &str,
        thread_id: &str,
        request_id: u64,
        current_profile: &str,
        current_generation: u64,
        current_thread: Option<&str>,
    ) -> bool {
        self.profile == profile
            && self.thread_id == thread_id
            && self.request_id == request_id
            && self.profile == current_profile
            && self.generation == current_generation
            && current_thread == Some(self.thread_id.as_str())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum EscapeAction {
    CloseDetail,
    ClearChecked,
    ClearSelected,
    None,
}

fn escape_action(detail_open: bool, has_checked: bool, has_selected: bool) -> EscapeAction {
    if detail_open {
        EscapeAction::CloseDetail
    } else if has_checked {
        EscapeAction::ClearChecked
    } else if has_selected {
        EscapeAction::ClearSelected
    } else {
        EscapeAction::None
    }
}

fn review_run_event_identity_matches(
    event: &ReviewRunEvent,
    current_profile: &str,
    current_generation: u64,
    latest_run: Option<(&str, &str)>,
) -> bool {
    event.profile == current_profile
        && event.generation == current_generation
        && latest_run
            .is_some_and(|(run_id, head_sha)| run_id == event.run_id && head_sha == event.head_sha)
}

fn apply_review_settlement_to_panel(
    panel: &mut PanelData,
    settlement: &ReviewSettlement,
    current_profile: &str,
    current_generation: u64,
) -> bool {
    if panel.repo != settlement.repo
        || panel.number != settlement.number
        || settlement.profile != current_profile
        || settlement.generation != current_generation
        || settlement
            .head_sha
            .as_deref()
            .is_some_and(|snapshot| pr_desk_rs::workbench::head_is_stale(&panel.head_sha, snapshot))
    {
        return false;
    }
    if settlement.success {
        panel.review_status = if settlement.code == "partial" {
            "partial".into()
        } else {
            "done".into()
        };
        panel.review_progress.clear();
    } else {
        panel.review_status = "failed".into();
        panel.review_progress = settlement
            .error
            .clone()
            .unwrap_or_else(|| settlement.code.to_string());
    }
    true
}

struct ParkedKimiTerminal {
    terminal: kimi_terminal::KimiTerminal,
    context: kimi_terminal::PrContext,
    last_used: Instant,
}

/// UI 侧即时状态（App 是业务状态；这里是面板/弹窗/表单等展示态）。
pub struct EguiApp {
    pub app: Arc<Mutex<App>>,
    pub cmd_tx: UnboundedSender<Cmd>,
    pub msg_rx: mpsc::Receiver<Msg>,
    pub worker_handle: Option<std::thread::JoinHandle<()>>,
    pub md_cache: egui_commonmark::CommonMarkCache,
    pub last_poll: Instant,
    pub cfg_path: PathBuf,
    pub backdrop: native_backdrop::NativeBackdrop,
    // ── 视图 ──
    pub view_mode: usize, // 0 列表 / 1 Inbox
    pub profile_names: Vec<String>,
    pub filter_buf: String, // 列表搜索框文本（编辑即写回 App.filter 并重算视图）
    pub group_mode: ui_list_model::GroupMode,
    pub list_loading: bool,
    pub list_error: String,
    pub batch_pending: bool,
    /// 主详情 scoped diff 的当前/已完成请求；旧结果不得覆盖新请求。
    diff_request: DiffRequestState,
    diff_request_id: u64,
    pub diff_loading: bool,
    pub diff_loaded: bool,
    pub diff_error: String,
    pub diff_offset: usize,
    pub selected_file: Option<usize>,
    // debug：最近一帧的键盘占用/焦点（dumpstate 导出）
    pub last_wants_keyboard: bool,
    pub last_focus_id: String,
    // ── 详情面板 ──
    pub panel: Option<PanelData>,
    pub panel_loading: bool,
    pub panel_error: String,
    // 仅由明确打开详情创建；键盘 selected 不得补建或替代该请求及其 profile/generation。
    panel_requested: Option<PanelRequest>,
    pub detail_focused: bool,
    pub detail_pending: bool,
    pub diff_files: Vec<DiffFileData>,
    pub panel_tab: usize,
    pub panel_width_cur: f32,
    pub review_run_started: Option<Instant>,
    pub(crate) review_ui: ui_review::ReviewUiState,
    pub next_kimi_request_id: u64,
    pub kimi_terminal: Option<kimi_terminal::KimiTerminal>,
    pub kimi_terminal_error: String,
    pub kimi_terminal_preparing: bool,
    pub kimi_terminal_fresh: bool,
    pub kimi_context: Option<kimi_terminal::PrContext>,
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
    pub nd_error: String,
    // 在飞预览请求；thread_id + request_id + profile/generation 全部匹配才可落地。
    nd_request: Option<ScopedInboxRequest>,
    nd_request_id: u64,
    pub nd_convo: Vec<PlainConvoEntry>,
    pub nd_files: Vec<(String, i64, i64)>,
    pub nd_diff: Vec<DiffFileData>,
    nd_diff_request: DiffRequestState,
    pub nd_diff_loading: bool,
    pub nd_diff_error: String,
    pub mar_confirm: Option<Instant>, // 「全部已读」两步确认（3s 超时还原）
    // ── 设置 ──
    pub settings_open: bool,
    pub settings_reset_geometry: bool,
    pub settings_tab: usize,
    pub settings_profile: String,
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
    pub s_kimi_cli_path: String,
    pub s_kimi_workspace_root: String,
    pub s_web_bind: String,
    pub s_web_port: u16,
    pub s_web_token: String,
    pub s_web_kimi: bool,
    pub(crate) web_server: Option<web::EmbeddedServer>,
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
    // ── 引导 ──
    pub onboarding_dismissed: bool,
    // ── URL 导入 ──
    pub import_url_open: bool,
    pub import_url_buf: String,
    pub import_pending: bool,
    pub import_error: String,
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

    pub fn detail_is_open(&self) -> bool {
        self.panel_requested.is_some()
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

    /// 状态栏三段：同步状态/临时消息 · API 配额 · PR 总数。
    pub fn status_bar_sync_text(&self) -> String {
        let a = self.app.lock_recover();
        let lang = a.cfg.language.as_str();
        if !a.status_msg.is_empty() {
            a.status_msg.clone()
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

    /// 普通点击只选择详情；显式 checkbox、Ctrl 和 Shift 才改变批量 checked 集。
    pub fn row_clicked(&mut self, key: (String, i64), ctrl: bool, shift: bool) {
        let open = !ctrl && !shift;
        {
            let mut a = self.app.lock_recover();
            if shift {
                let anchor = a.anchor.clone().unwrap_or_else(|| key.clone());
                let view = a.view_visible.clone();
                pr_desk_rs::selection::extend_range(&mut a.selection, &view, &anchor, &key);
                a.anchor = Some(key.clone());
            } else if ctrl {
                pr_desk_rs::selection::toggle(&mut a.selection, &key);
                a.anchor = Some(key.clone());
            } else {
                a.anchor = Some(key.clone());
            }
            if open {
                a.selected = Some(key.clone());
            }
        }
        if open {
            self.open_pr_panel(key.0, key.1, true);
        }
    }

    pub fn row_checked(&mut self, key: (String, i64), checked: bool) {
        let mut a = self.app.lock_recover();
        ui_list_model::set_checked(&mut a.selection, &key, checked);
        a.anchor = Some(key);
    }

    pub fn group_checked(&mut self, keys: Vec<(String, i64)>, checked: bool) {
        let mut a = self.app.lock_recover();
        ui_list_model::set_group_checked(&mut a.selection, &keys, checked);
    }

    pub fn refresh_list_view(&mut self) {
        let mut a = self.app.lock_recover();
        ui_list_model::apply_view(&mut a, self.group_mode);
    }

    pub fn begin_batch_update(&mut self) {
        self.batch_pending = true;
    }

    pub fn set_sort_column(&mut self, column: &str) {
        let Some(spec) = pr_desk_rs::col_sort_spec(column) else {
            return;
        };
        {
            let mut a = self.app.lock_recover();
            a.sort_asc = pr_desk_rs::next_sort_direction(&a.sort_col, a.sort_asc, spec);
            a.sort_col = column.to_string();
        }
        self.refresh_list_view();
    }

    pub fn toggle_sort_direction(&mut self) {
        {
            let mut a = self.app.lock_recover();
            a.sort_asc = !a.sort_asc;
        }
        self.refresh_list_view();
    }

    pub(crate) fn open_pr_panel(&mut self, repo: String, number: i64, refetch: bool) {
        let request = PanelRequest::new(&self.app, repo, number);
        let request_changed = self.panel_requested.as_ref() != Some(&request);
        let changed = request_changed
            || self
                .panel
                .as_ref()
                .is_none_or(|panel| panel.repo != request.repo || panel.number != request.number);
        self.panel_loading = true;
        self.panel_error.clear();
        self.detail_pending = false;
        if request_changed {
            self.detail_focused = false;
        }
        self.app.lock_recover().selected = Some(request.key());
        self.panel_requested = Some(request.clone());
        if changed {
            self.panel = None;
            self.diff_files.clear();
            self.diff_request = DiffRequestState::default();
            self.diff_loading = false;
            self.diff_loaded = false;
            self.diff_error.clear();
            self.selected_file = None;
            self.diff_offset = 0;
        }
        let _ = self.cmd_tx.send(Cmd::OpenDrawer {
            repo: request.repo,
            number: request.number,
            refetch,
        });
    }

    fn panel_message_allowed(&self, repo: &str, number: i64) -> bool {
        let Some(request) = self.panel_requested.as_ref() else {
            return false;
        };
        let a = self.app.lock_recover();
        request.allows(
            &a.selected,
            &a.cfg.active_profile,
            a.profile_generation,
            repo,
            number,
        )
    }

    pub(crate) fn refresh_detail(&mut self) {
        if let Some(request) = self.panel_requested.clone() {
            self.open_pr_panel(request.repo, request.number, true);
        }
    }

    pub(crate) fn start_standard_review(&mut self) {
        let Some(request) = self.panel_requested.clone() else {
            return;
        };
        let (repo, number) = (request.repo, request.number);
        let progress = tr(&self.lang(), "review_queued_progress").to_string();
        if let Some(panel) = self.panel.as_mut() {
            panel.review_status = "queued".into();
            panel.review_progress = progress;
        }
        self.review_run_started = Some(Instant::now());
        let _ = self.cmd_tx.send(Cmd::RunReview { repo, number });
    }

    fn begin_main_diff(&mut self, repo: String, number: i64, head_sha: String) {
        let request_id = next_diff_request_id(&mut self.diff_request_id);
        let request = DiffRequest::new(&self.app, request_id, repo.clone(), number, head_sha);
        self.diff_request.begin(request.clone());
        self.diff_loading = true;
        self.diff_loaded = false;
        self.diff_error.clear();
        let _ = self.cmd_tx.send(Cmd::FetchDiffScoped {
            request_id: request.request_id,
            repo,
            number,
        });
    }

    fn begin_inbox_diff(&mut self, repo: String, number: i64, head_sha: String) {
        let request_id = next_diff_request_id(&mut self.diff_request_id);
        let request = DiffRequest::new(&self.app, request_id, repo.clone(), number, head_sha);
        self.nd_diff_request.begin(request.clone());
        self.nd_diff_loading = true;
        self.nd_diff_error.clear();
        let _ = self.cmd_tx.send(Cmd::FetchDiffScoped {
            request_id: request.request_id,
            repo,
            number,
        });
    }

    pub(crate) fn retry_inbox_diff(&mut self) {
        let Some(notification) = self.current_notification() else {
            return;
        };
        let head_sha = self
            .app
            .lock_recover()
            .db
            .pr_head_sha(&notification.repo, notification.number)
            .ok()
            .flatten()
            .unwrap_or_default();
        self.begin_inbox_diff(notification.repo, notification.number, head_sha);
    }

    pub(crate) fn retry_diff(&mut self) {
        let Some(request) = self.panel_requested.clone() else {
            return;
        };
        let head_sha = self
            .panel
            .as_ref()
            .map(|panel| panel.head_sha.clone())
            .unwrap_or_default();
        self.begin_main_diff(request.repo, request.number, head_sha);
    }

    fn retry_scoped_diff_after_meta(&mut self, repo: &str, number: i64) {
        let (head_sha, main_needed, inbox_needed) = {
            let a = self.app.lock_recover();
            let head_sha =
                a.db.pr_head_sha(repo, number)
                    .ok()
                    .flatten()
                    .unwrap_or_default();
            let current = |request: &DiffRequest| {
                request.repo == repo
                    && request.number == number
                    && request.head_sha.is_empty()
                    && request.profile == a.cfg.active_profile
                    && request.generation == a.profile_generation
            };
            let main_needed = self.diff_request.active.as_ref().is_some_and(&current);
            let inbox_needed = self.nd_diff_request.active.as_ref().is_some_and(&current);
            (head_sha, main_needed, inbox_needed)
        };
        if head_sha.is_empty() {
            return;
        }
        if main_needed {
            self.begin_main_diff(repo.to_string(), number, head_sha.clone());
        }
        if inbox_needed {
            self.begin_inbox_diff(repo.to_string(), number, head_sha);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn accept_main_scoped_diff(
        &mut self,
        profile: &str,
        generation: u64,
        request_id: u64,
        repo: &str,
        number: i64,
        result_head: &str,
        failure: bool,
    ) -> bool {
        if !self.panel_message_allowed(repo, number) {
            return false;
        }
        let (current_profile, current_generation, current_head) = {
            let a = self.app.lock_recover();
            let current_head = self
                .panel
                .as_ref()
                .map(|panel| panel.head_sha.clone())
                .unwrap_or_else(|| {
                    a.db.pr_head_sha(repo, number)
                        .ok()
                        .flatten()
                        .unwrap_or_default()
                });
            (
                a.cfg.active_profile.clone(),
                a.profile_generation,
                current_head,
            )
        };
        self.diff_request
            .accept(
                profile,
                generation,
                request_id,
                repo,
                number,
                result_head,
                &current_profile,
                current_generation,
                &current_head,
                failure,
            )
            .is_some()
    }

    #[allow(clippy::too_many_arguments)]
    fn accept_inbox_scoped_diff(
        &mut self,
        profile: &str,
        generation: u64,
        request_id: u64,
        repo: &str,
        number: i64,
        result_head: &str,
        failure: bool,
    ) -> bool {
        if !self.nd_open {
            return false;
        }
        let Some(notification) = self.current_notification() else {
            return false;
        };
        if notification.repo != repo || notification.number != number {
            return false;
        }
        let (current_profile, current_generation, current_head) = {
            let a = self.app.lock_recover();
            (
                a.cfg.active_profile.clone(),
                a.profile_generation,
                a.db.pr_head_sha(repo, number)
                    .ok()
                    .flatten()
                    .unwrap_or_default(),
            )
        };
        self.nd_diff_request
            .accept(
                profile,
                generation,
                request_id,
                repo,
                number,
                result_head,
                &current_profile,
                current_generation,
                &current_head,
                failure,
            )
            .is_some()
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
    pub fn group_toggled(&mut self, key: &str) {
        {
            let mut a = self.app.lock_recover();
            if !a.collapsed.remove(key) {
                a.collapsed.insert(key.to_string());
            }
        }
        self.refresh_list_view();
    }

    /// 测试指令沿用旧入口；同列再次调用反向，新列使用该列默认方向。
    pub fn header_clicked(&mut self, col: &str) {
        self.set_sort_column(col);
    }

    /// 详情面板 tab 切换 → 惰性拉取对应数据（会话/Checks/Files；各自 120s 节流）。
    /// Files（合并 diff 视图）tab：diff 缓存缺失时按 PR/head 发起 scoped 请求并去重。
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
            if t == 4 && self.diff_files.is_empty() {
                let head_sha = self
                    .panel
                    .as_ref()
                    .map(|panel| panel.head_sha.clone())
                    .unwrap_or_default();
                if self.diff_request.should_request(&repo, number, &head_sha) {
                    self.begin_main_diff(repo.clone(), number, head_sha);
                }
            }
        }
    }

    fn next_kimi_request(&mut self) -> u64 {
        self.next_kimi_request_id = self.next_kimi_request_id.wrapping_add(1).max(1);
        self.next_kimi_request_id
    }

    fn park_kimi_terminal(&mut self) {
        let Some(key) = self.kimi_key.clone() else {
            return;
        };
        let Some(terminal) = self.kimi_terminal.take() else {
            return;
        };
        let Some(context) = self.kimi_context.clone() else {
            self.kimi_terminal = Some(terminal);
            return;
        };
        self.kimi_terminal_cache.insert(
            key,
            ParkedKimiTerminal {
                terminal,
                context,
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
            self.kimi_terminal_cache.remove(&oldest);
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
        self.kimi_terminal_fresh = false;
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
            .is_some_and(|terminal| terminal.key() == &key)
            || self.kimi_terminal_preparing
            || !self.kimi_terminal_error.is_empty()
        {
            return;
        }
        if let Some(parked) = self.kimi_terminal_cache.remove(&key) {
            self.kimi_context = Some(parked.context);
            if !parked.terminal.is_closed() {
                self.kimi_terminal = Some(parked.terminal);
                return;
            }
        }
        self.kimi_terminal = None;
        if let Some(context) = self.kimi_context.clone() {
            let cfg = self.app.lock_recover().cfg.clone();
            let fresh = std::mem::take(&mut self.kimi_terminal_fresh);
            match kimi_terminal::KimiTerminal::spawn(key, &cfg, &context, ctx, fresh) {
                Ok(terminal) => self.kimi_terminal = Some(terminal),
                Err(error) => self.kimi_terminal_error = error.to_string(),
            }
        } else {
            self.kimi_terminal_preparing = true;
            let _ = self.cmd_tx.send(Cmd::PrepareKimiContext { key });
        }
    }

    pub fn restart_kimi_terminal(&mut self, ctx: &egui::Context) {
        self.kimi_terminal = None;
        self.kimi_terminal_error.clear();
        self.kimi_terminal_fresh = false;
        self.ensure_kimi_terminal(ctx);
    }

    pub fn new_kimi_terminal_session(&mut self, ctx: &egui::Context) {
        self.kimi_terminal = None;
        self.kimi_terminal_error.clear();
        self.kimi_terminal_fresh = true;
        self.ensure_kimi_terminal(ctx);
    }

    fn clear_notification_content(&mut self) {
        self.nd_convo.clear();
        self.nd_files.clear();
        self.nd_diff.clear();
        self.nd_diff_request = DiffRequestState::default();
        self.nd_diff_loading = false;
        self.nd_diff_error.clear();
    }

    pub(crate) fn close_inbox_preview(&mut self) {
        self.nd_open = false;
        self.nd_loading = false;
        self.nd_error.clear();
        self.nd_request = None;
        self.nd_diff_request = DiffRequestState::default();
        self.nd_diff_loading = false;
        self.nd_diff_error.clear();
        self.app.lock_recover().inbox_detail = None;
    }

    fn current_notification(&self) -> Option<NotificationPreview> {
        let lang = self.lang();
        let a = self.app.lock_recover();
        notification_preview(&a.inbox_view, self.inbox_sel_id.as_deref(), &lang)
    }

    fn scoped_inbox_message_allowed(
        &self,
        profile: &str,
        thread_id: &str,
        request_id: u64,
    ) -> bool {
        let Some(request) = self.nd_request.as_ref() else {
            return false;
        };
        if !self.nd_open {
            return false;
        }
        let current_thread = self.current_notification().map(|preview| preview.id);
        let a = self.app.lock_recover();
        request.allows(
            profile,
            thread_id,
            request_id,
            &a.cfg.active_profile,
            a.profile_generation,
            current_thread.as_deref(),
        )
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
        // 查询失败是错误不是「不存在」：保守按已加入处理（防重复插入）并告警。
        a.inbox_added = preview.kind == "PullRequest" && {
            a.db.pr_exists(&preview.repo, preview.number)
                .unwrap_or_else(|e| {
                    tracing::warn!(
                        "查询 PR 是否已加入失败 {} #{}: {e}",
                        preview.repo,
                        preview.number
                    );
                    true
                })
        };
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
        self.nd_error.clear();
        self.nd_open = true;
        self.sync_inbox_selection();
        let (profile, generation) = {
            let a = self.app.lock_recover();
            (a.cfg.active_profile.clone(), a.profile_generation)
        };
        self.nd_request_id = self.nd_request_id.wrapping_add(1).max(1);
        let request_id = self.nd_request_id;
        self.nd_request = Some(ScopedInboxRequest {
            profile,
            generation,
            thread_id: id.clone(),
            request_id,
        });
        let _ = self.cmd_tx.send(Cmd::FetchNotifDetailScoped {
            thread_id: id.clone(),
            request_id,
            repo: repo.clone(),
            number,
            kind: kind.clone(),
        });
        if kind == "PullRequest" {
            let head_sha = self
                .app
                .lock_recover()
                .db
                .pr_head_sha(&repo, number)
                .ok()
                .flatten()
                .unwrap_or_default();
            self.begin_inbox_diff(repo, number, head_sha);
        }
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
        if !preview.url.is_empty()
            && let Err(e) = open::that(&preview.url)
        {
            let lang = self.lang();
            worker::send_msg(Msg::Status(trf(
                &lang,
                "open_browser_failed",
                &[&e.to_string()],
            )));
        }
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
        self.import_error.clear();
        self.import_pending = false;
        self.import_url_open = true;
    }

    /// URL 弹窗与剪贴板快捷键共用的导入入口；worker 回送结果后再关闭或显示错误。
    pub fn import_pr_url(&mut self, input: &str) -> bool {
        let lang = self.lang();
        let Some((repo, number)) = pr_desk_rs::github::parse_pr_url(input.trim()) else {
            self.import_error = tr(&lang, "import_invalid_url").into();
            self.set_transient_status(self.import_error.clone());
            return false;
        };
        if self.import_pending {
            return false;
        }
        let url = format!("https://github.com/{repo}/pull/{number}");
        self.import_pending = true;
        self.import_error.clear();
        let _ = self.cmd_tx.send(Cmd::AddNotifReview {
            repo,
            number,
            title: String::new(),
            url,
        });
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

    /// 确认框「删除」：事务删 PR 行 + 评审 + diff 缓存并记墓碑；关被删 PR 的详情面板；
    /// 清选择集里的被删身份；刷新列表。SQLite 本地操作微秒级，同步做（同 local_update 先例）。
    pub fn confirm_delete(&mut self) {
        let Some(items) = self.delete_confirm.take() else {
            return;
        };
        let keys: Vec<(String, i64)> = items.iter().map(|(r, n, _)| (r.clone(), *n)).collect();
        if self.panel.as_ref().is_some_and(|panel| {
            keys.iter()
                .any(|(repo, number)| *repo == panel.repo && *number == panel.number)
        }) {
            self.close_pr_panel();
        }
        let (r, lang) = {
            let a = self.app.lock_recover();
            (a.db.delete_prs(&keys), a.cfg.language.clone())
        };
        let n = match r {
            Ok(n) => n,
            Err(e) => {
                worker::send_msg(Msg::Status(trf(&lang, "delete_failed", &[&e.to_string()])));
                return;
            }
        };
        {
            let mut a = self.app.lock_recover();
            a.selection.retain(|k| !keys.contains(k));
            if a.selected.as_ref().is_some_and(|s| keys.contains(s)) {
                a.selected = None;
            }
        }
        worker::send_msg(Msg::Status(trf(&lang, "delete_done", &[&n.to_string()])));
        worker::reload_rows_global(&self.app);
    }

    /// 右键菜单「清空删除记录」（仅 local 且有墓碑时显示）：清掉墓碑，
    /// 被删 PR 之后刷新/手动加入可正常回库。
    pub fn clear_tombstones(&mut self) {
        let (r, lang) = {
            let a = self.app.lock_recover();
            (a.db.clear_tombstones(), a.cfg.language.clone())
        };
        match r {
            Ok(n) => worker::send_msg(Msg::Status(trf(
                &lang,
                "tombstones_cleared",
                &[&n.to_string()],
            ))),
            Err(e) => worker::send_msg(Msg::Status(trf(&lang, "delete_failed", &[&e.to_string()]))),
        }
    }

    /// 主题切换：即时持久化到 config.toml。
    pub fn theme_changed(&self, ctx: &egui::Context, name: &str) {
        let theme = theme::normalize(name).to_string();
        let mut a = self.app.lock_recover();
        if a.cfg.theme == theme {
            return;
        }
        a.cfg.theme = theme.clone();
        if let Err(e) = a.cfg.save(&self.cfg_path) {
            tracing::warn!("主题写入 config.toml 失败: {e}");
        }
        drop(a);
        apply_theme(ctx, &theme);
    }

    pub fn theme_toggled(&self, ctx: &egui::Context) {
        let current = self.app.lock_recover().cfg.theme.clone();
        self.theme_changed(ctx, theme::next(&current));
    }

    /// 语言切换：持久化并重建/失效所有派生文案，避免旧语言快照残留。
    pub fn language_changed(&mut self, lang: &str) {
        let lang = if lang == "en" { "en" } else { "zh" }.to_string();
        let panel_key = self.panel.as_ref().map(|p| (p.repo.clone(), p.number));
        let row = {
            let mut a = self.app.lock_recover();
            if a.cfg.language == lang {
                return; // 同值：不落盘不重算
            }
            a.cfg.language = lang.clone();
            if let Err(e) = a.cfg.save(&self.cfg_path) {
                tracing::warn!("语言写入 config.toml 失败: {e}");
            }
            a.status_msg.clear();
            a.status_msg_at = None;
            panel_key
                .as_ref()
                .and_then(|(repo, number)| find_row(&a, repo, *number).map(|i| a.rows[i].clone()))
        };
        self.refresh_list_view();
        self.dialog_error.clear();
        if let Some(panel) = self.panel.as_mut() {
            let previous = panel.review.clone();
            let (repo, number, head) = (panel.repo.clone(), panel.number, panel.head_sha.clone());
            panel.review = ui_review::review_props_from_store(
                &self.app,
                &repo,
                number,
                &head,
                &lang,
                Some(&previous),
            );
            panel.importance = importance_props(row.as_ref(), &lang);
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
        {
            let mut a = self.app.lock_recover();
            if (a.cfg.font_scale - snapped).abs() < 0.001 {
                return;
            }
            a.cfg.font_scale = snapped;
            if let Err(e) = a.cfg.save(&self.cfg_path) {
                tracing::warn!("字号写入 config.toml 失败: {e}");
            }
        }
        apply_font_scale(ctx, snapped);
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
        let mut a = self.app.lock_recover();
        if w >= 900.0 && h >= 480.0 {
            a.cfg.window_width = Some(w);
            a.cfg.window_height = Some(h);
        }
        if pw >= 320.0 {
            a.cfg.panel_width = Some(pw);
        }
        if let Err(e) = a.cfg.save(&self.cfg_path) {
            tracing::warn!("窗口尺寸写入 config.toml 失败: {e}");
        }
    }

    /// 导出当前档案数据库；文件选择由设置页或测试指令完成。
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

    fn status_prefix(lang: &str, key: &str) -> String {
        const MARKER: &str = "__PR_DESK_STATUS_ARG__";
        trf(lang, key, &[MARKER, MARKER, MARKER])
            .split(MARKER)
            .next()
            .unwrap_or_default()
            .to_string()
    }

    fn status_is(lang: &str, key: &str, message: &str) -> bool {
        let prefix = Self::status_prefix(lang, key);
        !prefix.is_empty() && message.starts_with(&prefix)
    }

    fn handle_status_message(&mut self, message: String) {
        let lang = self.lang();
        let list_failed = Self::status_is(&lang, "list_load_failed", &message);
        let import_succeeded = Self::status_is(&lang, "added_review", &message)
            || Self::status_is(&lang, "already_in_list", &message);
        let import_failed = Self::status_is(&lang, "add_review_failed", &message)
            || Self::status_is(&lang, "add_blocked_tombstone", &message);

        if list_failed {
            self.list_loading = false;
            self.list_error = message.clone();
        }
        if self.import_pending && (import_succeeded || import_failed) {
            self.import_pending = false;
            if import_succeeded {
                self.import_url_buf.clear();
                self.import_url_open = false;
                self.import_error.clear();
            } else {
                self.import_error = message.clone();
            }
        }
        self.detail_pending = false;
        self.batch_pending = false;
        self.set_transient_status(message);
    }

    fn apply_msg(&mut self, ctx: &egui::Context, msg: Msg) {
        let review_run_finished = matches!(&msg, Msg::ReviewRunFinished(_));
        match msg {
            Msg::Status(s) => self.handle_status_message(s),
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
            Msg::Profiles { names, active: _ } => {
                self.profile_names = names;
                // active 已在 worker 写进 app.cfg.active_profile；旧代际详情与请求立即失效。
                self.close_pr_panel();
                self.close_inbox_preview();
                self.clear_multi_selection();
                self.list_loading = true;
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
                // 元数据补齐后，空 head 的 scoped diff 请求以新 request_id 重新发起。
                let inbox_key = self
                    .current_notification()
                    .map(|preview| (preview.repo, preview.number));
                if let Some(request) = self.panel_requested.clone() {
                    self.retry_scoped_diff_after_meta(&request.repo, request.number);
                }
                if let Some((repo, number)) = inbox_key {
                    self.retry_scoped_diff_after_meta(&repo, number);
                }
                // 只允许当前显式详情请求在原地重载；键盘选中或旧代际消息不得重开 overlay。
                let Some(request) = self.panel_requested.clone() else {
                    return;
                };
                if !self.panel_message_allowed(&request.repo, request.number)
                    || self.panel.as_ref().is_none_or(|panel| {
                        panel.repo != request.repo || panel.number != request.number
                    })
                {
                    return;
                }
                self.panel_loading = true;
                let _ = self.cmd_tx.send(Cmd::OpenDrawer {
                    repo: request.repo,
                    number: request.number,
                    refetch: false,
                });
            }
            Msg::FilterChanged(q) => {
                self.app.lock_recover().filter = q;
                self.refresh_list_view();
            }
            Msg::ViewPrefsChanged => {
                self.refresh_list_view();
            }
            Msg::Rows(_) => {
                self.list_loading = false;
                self.list_error.clear();
                self.detail_pending = false;
                self.batch_pending = false;
                self.refresh_list_view();
                // 仅当前显式详情请求需要重建；选择、checked 和键盘导航不触发面板打开。
                if let Some(request) = self.panel_requested.clone()
                    && self.panel.is_some()
                    && self.panel_message_allowed(&request.repo, request.number)
                {
                    self.panel_loading = true;
                    let _ = self.cmd_tx.send(Cmd::OpenDrawer {
                        repo: request.repo,
                        number: request.number,
                        refetch: false,
                    });
                }
            }
            Msg::Panel(mut pd) => {
                if !self.panel_message_allowed(&pd.repo, pd.number) {
                    return;
                }
                self.panel_loading = false;
                self.panel_error.clear();
                self.detail_pending = false;
                let reset = self.panel.as_ref().is_none_or(|old| {
                    old.repo != pd.repo || old.number != pd.number || old.head_sha != pd.head_sha
                });
                if reset {
                    self.diff_files.clear();
                    if self.diff_request.active.as_ref().is_some_and(|request| {
                        request.repo != pd.repo
                            || request.number != pd.number
                            || request.head_sha != pd.head_sha
                    }) {
                        self.diff_request = DiffRequestState::default();
                    }
                    self.diff_loading = self.diff_request.active.is_some();
                    self.diff_loaded = false;
                    self.diff_error.clear();
                    self.selected_file = None;
                    self.diff_offset = 0;
                    self.review_run_started = None;
                }
                let identity_changed = self
                    .panel
                    .as_ref()
                    .is_none_or(|old| old.repo != pd.repo || old.number != pd.number);
                if identity_changed {
                    self.park_kimi_terminal();
                    self.kimi_terminal_error.clear();
                    self.kimi_terminal_preparing = false;
                    self.kimi_terminal_fresh = false;
                    self.kimi_context = None;
                    self.kimi_key = None;
                }
                if let Some(previous) = self
                    .panel
                    .as_ref()
                    .filter(|previous| previous.repo == pd.repo && previous.number == pd.number)
                {
                    ui_review::retain_previous_report(&mut pd.review, &previous.review);
                }
                self.panel = Some(*pd);
                let (repo, number) = self
                    .panel
                    .as_ref()
                    .map(|panel| (panel.repo.clone(), panel.number))
                    .unwrap();
                self.retry_scoped_diff_after_meta(&repo, number);
                self.diff_loading = self.diff_request.active.is_some();
            }
            Msg::PanelFailed {
                profile,
                generation,
                repo,
                number,
                code: _,
                error,
            } => {
                if !self.panel_message_allowed(&repo, number) {
                    return;
                }
                let current = {
                    let a = self.app.lock_recover();
                    (a.cfg.active_profile.clone(), a.profile_generation)
                };
                if current != (profile, generation) {
                    return;
                }
                self.panel_loading = false;
                self.panel_error = error;
                self.detail_pending = false;
            }
            Msg::ClosePanel => self.close_pr_panel(),
            Msg::ReviewProgress { repo, number, text } => {
                self.detail_pending = false;
                {
                    // 直写 status_msg 也要推序号，否则在途的 6s 自动清除会误清这条
                    let mut a = self.app.lock_recover();
                    a.status_msg = text.clone();
                    a.status_gen = a.status_gen.wrapping_add(1);
                    a.status_msg_at = Some(Instant::now());
                }
                if self.panel_message_allowed(&repo, number) {
                    if self.review_run_started.is_none() {
                        self.review_run_started = Some(Instant::now());
                    }
                    if let Some(p) = self.panel.as_mut() {
                        p.review_status = "running".into();
                        p.review_progress = text;
                    }
                }
            }
            Msg::ReviewRunProgress(event) | Msg::ReviewRunFinished(event) => {
                let finished = review_run_finished;
                let (profile, generation, latest_run) = {
                    let a = self.app.lock_recover();
                    (
                        a.cfg.active_profile.clone(),
                        a.profile_generation,
                        pr_desk_rs::review::store::latest_run(&a.db, &event.repo, event.number)
                            .ok()
                            .flatten()
                            .map(|run| (run.id, run.head_sha)),
                    )
                };
                let allowed = review_run_event_identity_matches(
                    &event,
                    &profile,
                    generation,
                    latest_run
                        .as_ref()
                        .map(|(id, head)| (id.as_str(), head.as_str())),
                );
                if !allowed {
                    return;
                }
                self.detail_pending = false;
                self.set_transient_status(event.text.clone());
                if self.panel_message_allowed(&event.repo, event.number) {
                    let lang = self.lang();
                    if let Some(panel) = self.panel.as_mut() {
                        if panel.head_sha != event.head_sha {
                            return;
                        }
                        let previous = panel.review.clone();
                        panel.review = ui_review::review_props_from_store(
                            &self.app,
                            &event.repo,
                            event.number,
                            &event.head_sha,
                            &lang,
                            Some(&previous),
                        );
                        panel.review_status = if finished {
                            if event.status == "partial" {
                                "partial".into()
                            } else if event.status == "failed" {
                                "failed".into()
                            } else {
                                "done".into()
                            }
                        } else {
                            "running".into()
                        };
                        panel.review_progress = event.text.clone();
                    }
                }
                if finished {
                    self.review_run_started = None;
                    if self.web_server.is_none() {
                        worker::reload_rows_global(&self.app);
                    }
                } else if self.review_run_started.is_none() {
                    self.review_run_started = Some(Instant::now());
                }
            }
            Msg::ReviewInteractionSettled(settlement) => {
                let (profile, generation) = {
                    let a = self.app.lock_recover();
                    (a.cfg.active_profile.clone(), a.profile_generation)
                };
                if settlement.profile != profile || settlement.generation != generation {
                    return;
                }
                if let Some(head) = &settlement.head_sha {
                    let current = self
                        .app
                        .lock_recover()
                        .db
                        .pr_head_sha(&settlement.repo, settlement.number)
                        .ok()
                        .flatten()
                        .unwrap_or_default();
                    if head != &current {
                        return;
                    }
                }
                if self.panel_message_allowed(&settlement.repo, settlement.number) {
                    let lang = self.lang();
                    if let Some(panel) = self.panel.as_mut() {
                        let previous = panel.review.clone();
                        let head = panel.head_sha.clone();
                        panel.review = ui_review::review_props_from_store(
                            &self.app,
                            &settlement.repo,
                            settlement.number,
                            settlement.head_sha.as_deref().unwrap_or(&head),
                            &lang,
                            Some(&previous),
                        );
                        panel.review_status = match settlement.status.as_str() {
                            "complete" => "done".into(),
                            other => other.into(),
                        };
                        panel.review_progress = settlement.error.clone().unwrap_or_default();
                    }
                }
            }
            Msg::ReviewDone { repo, number } => {
                let lang = self.lang();
                self.set_transient_status(trf(&lang, "review_done", &[&repo, &number.to_string()]));
                // 评审分数进列表 Rev 列：重载行；内嵌 Web 已在转发阶段重载，避免重复事件
                if self.web_server.is_none() {
                    worker::reload_rows_global(&self.app);
                }
                if self.panel_message_allowed(&repo, number) {
                    self.review_run_started = None;
                    if let Some(p) = self.panel.as_mut() {
                        let previous = p.review.clone();
                        let head = p.head_sha.clone();
                        p.review = ui_review::review_props_from_store(
                            &self.app,
                            &repo,
                            number,
                            &head,
                            &lang,
                            Some(&previous),
                        );
                        p.review_status = "done".into();
                        p.review_progress.clear();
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
                if self.panel_message_allowed(&repo, number) {
                    self.review_run_started = None;
                    if let Some(p) = self.panel.as_mut() {
                        p.review_status = "failed".into();
                        p.review_progress = err.clone();
                    }
                }
            }
            Msg::ReviewSettled(settlement) => {
                let (profile, generation) = {
                    let a = self.app.lock_recover();
                    (a.cfg.active_profile.clone(), a.profile_generation)
                };
                let applied = self.panel.as_mut().is_some_and(|panel| {
                    apply_review_settlement_to_panel(panel, &settlement, &profile, generation)
                });
                if applied {
                    self.review_run_started = None;
                    self.detail_pending = false;
                    self.batch_pending = false;
                }
            }
            Msg::KimiContextReady { key, context } => {
                if self.kimi_key == Some(key.clone()) && self.kimi_terminal_preparing {
                    self.kimi_terminal_preparing = false;
                    self.kimi_context = Some(*context);
                    let workspace = self.kimi_context.clone().unwrap();
                    let cfg = self.app.lock_recover().cfg.clone();
                    let fresh = std::mem::take(&mut self.kimi_terminal_fresh);
                    match kimi_terminal::KimiTerminal::spawn(key, &cfg, &workspace, ctx, fresh) {
                        Ok(terminal) => self.kimi_terminal = Some(terminal),
                        Err(error) => self.kimi_terminal_error = error.to_string(),
                    }
                }
            }
            Msg::KimiContextFailed { key, error } => {
                if self.kimi_key == Some(key.clone()) && self.kimi_terminal_preparing {
                    self.kimi_terminal_preparing = false;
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
            Msg::NotifDetail { .. } | Msg::NotifDetailFailed { .. } => {
                // 新预览只走 scoped 请求；无 thread/request 身份的旧结果不能覆盖当前线程。
            }
            Msg::NotifDetailScoped {
                profile,
                thread_id,
                request_id,
                data,
            } => {
                if !self.scoped_inbox_message_allowed(&profile, &thread_id, request_id) {
                    return;
                }
                match data {
                    pr_desk_rs::workbench::NotificationPreviewData::Loading => {
                        self.nd_loading = true;
                        self.nd_error.clear();
                        return;
                    }
                    pr_desk_rs::workbench::NotificationPreviewData::Failed { error } => {
                        self.clear_notification_content();
                        self.nd_loading = false;
                        self.nd_error = error.message.clone();
                        self.set_transient_status(error.message);
                    }
                    pr_desk_rs::workbench::NotificationPreviewData::Ready {
                        convo,
                        files_json,
                        diff: _,
                    } => {
                        let mut errors = Vec::new();
                        match convo {
                            Ok(entries) => self.nd_convo = entries,
                            Err(error) => {
                                self.nd_convo.clear();
                                errors.push(error.message);
                            }
                        }
                        match files_json {
                            Ok(json) => self.nd_files = ui_detail::parse_files_json(&json),
                            Err(error) => {
                                self.nd_files.clear();
                                errors.push(error.message);
                            }
                        }
                        self.nd_loading = false;
                        self.nd_error = errors.join("\n");
                        if !self.nd_error.is_empty() {
                            self.set_transient_status(self.nd_error.clone());
                        }
                    }
                }
                self.nd_request = None;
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
                if self.panel_message_allowed(&repo, number) {
                    let mut diff_to_fetch = None;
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
                                p.head_sha = head_sha.clone();
                                diff_to_fetch = Some((repo.clone(), number, head_sha.clone()));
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
                    if let Some((repo, number, head_sha)) = diff_to_fetch {
                        self.diff_files.clear();
                        self.diff_loaded = false;
                        self.diff_offset = 0;
                        self.selected_file = None;
                        self.begin_main_diff(repo, number, head_sha);
                    }
                }
            }
            Msg::DiffParsed { .. } | Msg::DiffFailed { .. } => {
                // 兼容旧后台路径，但新 Desktop 只接受 scoped diff 结果。
            }
            Msg::DiffParsedScoped {
                profile,
                generation,
                request_id,
                repo,
                number,
                head_sha,
                files,
            } => {
                if self.accept_main_scoped_diff(
                    &profile, generation, request_id, &repo, number, &head_sha, false,
                ) {
                    self.diff_files = files;
                    self.diff_loading = false;
                    self.diff_loaded = true;
                    self.diff_error.clear();
                    self.diff_offset = 0;
                    if self
                        .selected_file
                        .is_some_and(|index| index >= self.diff_files.len())
                    {
                        self.selected_file = None;
                    }
                } else if self.accept_inbox_scoped_diff(
                    &profile, generation, request_id, &repo, number, &head_sha, false,
                ) {
                    self.nd_diff = files;
                    self.nd_diff_loading = false;
                    self.nd_diff_error.clear();
                }
            }
            Msg::DiffFailedScoped {
                profile,
                generation,
                request_id,
                repo,
                number,
                head_sha,
                code: _,
                error,
            } => {
                if self.accept_main_scoped_diff(
                    &profile, generation, request_id, &repo, number, &head_sha, true,
                ) {
                    self.diff_loading = false;
                    self.diff_loaded = true;
                    self.diff_error = error;
                } else if self.accept_inbox_scoped_diff(
                    &profile, generation, request_id, &repo, number, &head_sha, true,
                ) {
                    self.nd_diff_loading = false;
                    self.nd_diff_error = error.clone();
                    self.set_transient_status(error);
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
            Msg::TestCmd(line) => self.handle_test_cmd(ctx, &line),
        }
    }

    /// 返回是否有模态吞掉本次按键；Esc 只关闭最上层，其余键一律不穿透。
    fn handle_modal_key(&mut self, esc: bool) -> bool {
        let onboarding = {
            let a = self.app.lock_recover();
            a.cfg.is_unconfigured() && !self.onboarding_dismissed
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
                Modal::ImportUrl if !self.import_pending => self.import_url_open = false,
                Modal::ImportUrl => {}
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
        self.panel_loading = false;
        self.panel_error.clear();
        self.panel_requested = None;
        self.detail_focused = false;
        self.detail_pending = false;
        self.diff_files.clear();
        self.diff_request = DiffRequestState::default();
        self.diff_loading = false;
        self.diff_loaded = false;
        self.diff_error.clear();
        self.diff_offset = 0;
        self.selected_file = None;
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
        let (has_checked, has_selected) = {
            let a = self.app.lock_recover();
            (!a.selection.is_empty(), a.selected.is_some())
        };
        match escape_action(self.detail_is_open(), has_checked, has_selected) {
            EscapeAction::CloseDetail => self.close_pr_panel(),
            EscapeAction::ClearChecked => self.clear_multi_selection(),
            EscapeAction::ClearSelected => self.app.lock_recover().selected = None,
            EscapeAction::None => {}
        }
    }

    fn page_rows(&self, ctx: &egui::Context) -> i64 {
        let (height, width) = ctx.input(|i| {
            i.viewport()
                .inner_rect
                .map(|rect| (rect.height(), rect.width()))
                .unwrap_or((600.0, 1280.0))
        });
        page_rows_for_layout(self.view_mode, height, width)
    }

    /// 真实热键与自动化共用的动作语义；模态守卫也在这里，防止自动化绕过热键层。
    fn perform_action(&mut self, ctx: &egui::Context, action: Action) {
        if self.handle_modal_key(false)
            || !action_enabled(self.view_mode, action)
            || detail_blocks_list_actions(self.view_mode, self.detail_is_open())
        {
            return;
        }
        if self.view_mode == 1 {
            self.sync_inbox_selection();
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
                        self.open_pr_panel(repo, number, true);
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
                    self.begin_batch_update();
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
                    self.begin_batch_update();
                    worker::batch_local_update(&self.app, &keys, "priority", priority);
                } else if let Some((repo, number)) = keys.first().cloned() {
                    worker::local_update(&self.app, &repo, number, "priority", priority);
                }
            }
            Action::TogglePinned | Action::SetPriority(_) => {}
        }
    }

    /// ── 自动化验证指令（PR_DESK_TEST=1 时启用；PR_DESK_TEST_DIR 或 %TEMP% 下的指令文件）──
    /// 每条指令调用的就是对应 UI 控件背后的处理器（同函数同路径）。
    /// `dumpstate` 把关键状态写成 JSON，供同目录下的验证脚本断言。
    pub fn handle_test_cmd(&mut self, ctx: &egui::Context, line: &str) {
        let mut it = line.split_whitespace();
        let Some(cmd) = it.next() else { return };
        let arg = it.next().unwrap_or("");
        match cmd {
            "shot" => self.request_shot(ctx),
            "inbox" => {
                self.view_mode = 1;
                self.inbox_loading = true;
                let _ = self.cmd_tx.send(Cmd::FetchInbox);
            }
            "list" => self.view_mode = 0,
            "importopen" => self.open_import_url(),
            "importurl" => {
                self.import_pr_url(arg);
            }
            "importclip" => self.import_pr_from_clipboard(),
            "refresh" => {
                let mut a = self.app.lock_recover();
                if !a.gh_refreshing {
                    a.gh_refreshing = true;
                    drop(a);
                    let _ = self.cmd_tx.send(Cmd::RefreshGithub);
                }
            }
            "sync" => {
                let mut a = self.app.lock_recover();
                if !a.sync_inflight {
                    a.sync_inflight = true;
                    drop(a);
                    let _ = self.cmd_tx.send(Cmd::Sync);
                }
            }
            "theme" => {
                if arg.is_empty() {
                    self.theme_toggled(ctx);
                } else {
                    self.theme_changed(ctx, arg);
                }
            }
            // row <n> [ctrl|shift]：点可见行（view_visible 序）
            // 按身份直接打开详情（测试指令；等价于点行 + Enter）
            "openpr" => {
                let number: i64 = it.next().unwrap_or("0").parse().unwrap_or(0);
                self.open_pr_panel(arg.to_string(), number, true);
            }
            "row" | "rowctrl" | "rowshift" => {
                let n: usize = arg.parse().unwrap_or(0);
                let key = self.app.lock_recover().view_visible.get(n).cloned();
                if let Some(key) = key {
                    self.row_clicked(key, cmd == "rowctrl", cmd == "rowshift");
                }
            }
            "enter" => self.perform_action(ctx, Action::Activate),
            "esc" => self.escape(),
            "key" => {
                // key up/down/pageup/pagedown/o/p/1/2/3：与 hotkeys 同一 Action 路径。
                let action = match arg {
                    "up" => Some(Action::Up),
                    "down" => Some(Action::Down),
                    "pageup" => Some(Action::PageUp),
                    "pagedown" => Some(Action::PageDown),
                    "o" => Some(Action::OpenBrowser),
                    "p" => Some(Action::TogglePinned),
                    "1" | "2" | "3" => Some(Action::SetPriority(arg.parse().unwrap_or(0))),
                    _ => None,
                };
                if let Some(action) = action {
                    self.perform_action(ctx, action);
                }
            }
            // 详情面板 tab（含惰性拉取）
            "tab" => {
                let t: usize = arg.parse().unwrap_or(0);
                self.panel_tab = t;
                self.panel_tab_changed(t, ctx);
            }
            "panelclose" => self.close_pr_panel(),
            "review" => self.start_standard_review(),
            "reviewinput" => {
                let text = std::iter::once(arg).chain(it).collect::<Vec<_>>().join(" ");
                self.set_review_draft_text(text);
            }
            "reviewsend" => self.send_current_review_interaction(),

            "copyreview" => {
                let _ = self.cmd_tx.send(Cmd::CopyReview);
            }
            "kimiinput" => {
                let text = std::iter::once(arg).chain(it).collect::<Vec<_>>().join(" ");
                if let Some(terminal) = self.kimi_terminal.as_mut()
                    && let Err(error) = terminal.send_bytes(text.as_bytes())
                {
                    self.kimi_terminal_error = error.to_string();
                }
            }
            "kimienter" => {
                if let Some(terminal) = self.kimi_terminal.as_mut()
                    && let Err(error) = terminal.send_bytes(b"\r")
                {
                    self.kimi_terminal_error = error.to_string();
                }
            }
            "kimifocus" => {
                if let Some(terminal) = self.kimi_terminal.as_ref() {
                    terminal.request_focus();
                }
            }
            "kimikey" => {
                let bytes: &[u8] = match arg {
                    "esc" => b"\x1b",
                    "tab" => b"\t",
                    "ctrlc" => b"\x03",
                    "up" => b"\x1b[A",
                    "down" => b"\x1b[B",
                    _ => return,
                };
                if let Some(terminal) = self.kimi_terminal.as_mut()
                    && let Err(error) = terminal.send_bytes(bytes)
                {
                    self.kimi_terminal_error = error.to_string();
                }
            }
            "kimirestart" => self.restart_kimi_terminal(ctx),
            "kiminewsession" => self.new_kimi_terminal_session(ctx),
            // 批量（作用于多选集合，无多选则当前选中）
            "batch" => match arg {
                "pin" => worker::batch_toggle(&self.app, "pinned"),
                "board" => worker::batch_toggle(&self.app, "on_board"),
                "skip" => {
                    let keys = {
                        let a = self.app.lock_recover();
                        effective_targets(&a)
                    };
                    worker::batch_local_update(&self.app, &keys, "status", "rejected");
                }
                "restore" => {
                    let keys = {
                        let a = self.app.lock_recover();
                        effective_targets(&a)
                    };
                    worker::batch_local_update(&self.app, &keys, "status", "pending");
                }
                "links" => {
                    if let Some(text) = worker::copy_links_text(&self.app) {
                        let _ = self.cmd_tx.send(Cmd::CopyLinks(text));
                    }
                }
                "review" => {
                    let keys = {
                        let a = self.app.lock_recover();
                        effective_targets(&a)
                    };
                    let n = keys.len();
                    for (repo, number) in keys {
                        let _ = self.cmd_tx.send(Cmd::RunReview { repo, number });
                    }
                    let lang = self.lang();
                    worker::send_msg(Msg::Status(trf(&lang, "review_queued", &[&n.to_string()])));
                }
                _ => {}
            },
            "clearselection" => self.clear_multi_selection(),
            // Inbox
            "inboxrow" => {
                let n: usize = arg.parse().unwrap_or(0);
                self.inbox_activated(n);
            }
            "inboxadd" => {
                let n: usize = arg.parse().unwrap_or(0);
                self.inbox_add_review(n);
            }
            "inboxbrowser" => self.inbox_open_browser(),
            "inboxclose" => self.close_inbox_preview(),
            "markall" => {
                let _ = self.cmd_tx.send(Cmd::MarkAllNotifsRead);
            }
            "loadmore" => {
                let _ = self.cmd_tx.send(Cmd::FetchInboxMore);
            }
            "inboxfilter" => {
                {
                    let mut a = self.app.lock_recover();
                    a.inbox_filter = arg.to_string();
                    a.inbox_view = inbox_filtered(&a);
                }
                self.sync_inbox_selection();
            }
            "unreadonly" => {
                let mut a = self.app.lock_recover();
                a.inbox_all = false;
                a.inbox_page = 1;
                a.inbox_has_more = false;
                drop(a);
                self.inbox_loading = true;
                let _ = self.cmd_tx.send(Cmd::FetchInbox);
            }
            // 设置页
            "settings" => crate::ui_settings::open_settings(self),
            "settingssave" => {
                let _ = crate::ui_settings::save_settings_pub(self);
            }
            "settab" => self.settings_tab = arg.parse().unwrap_or(0),
            "exportdb" => {
                let path = std::iter::once(arg).chain(it).collect::<Vec<_>>().join(" ");
                self.export_database_to(PathBuf::from(path));
            }
            "importdb" => {
                let name = it.next().unwrap_or("").to_string();
                self.import_database_from(PathBuf::from(arg), name);
            }
            // 设置页表单字段直写（验证 proxy_invalid 等校验路径）：setfield proxy|llm_base|llm_model <值>
            "setfield" => {
                let val = it.collect::<Vec<_>>().join(" ");
                match arg {
                    "proxy" => self.s_proxy = val,
                    "llm_base" => self.s_llm_base = val,
                    "llm_model" => self.s_llm_model = val,
                    "server" => self.s_server = val,
                    _ => {}
                }
            }
            "fetchmodels" => {
                let (base, key) = (self.s_llm_base.clone(), self.s_llm_key.clone());
                let _ = self.cmd_tx.send(Cmd::FetchModels { base, key });
            }
            // 档案切换
            "profile" => {
                let _ = self.cmd_tx.send(Cmd::SwitchProfile(arg.to_string()));
            }
            // 新建档案（与设置页「＋」同一处理函数）
            "addprofile" => {
                self.add_profile_name = arg.to_string();
                crate::ui_settings::profile_add(self);
            }
            // 跨档案复制 / 本地删除（与弹层按钮同一处理函数）
            "copypicker" => self.open_copy_picker(),
            "copyto" => self.copy_to_profile(arg),
            "delpr" => self.delete_selected(),
            "confirmdel" => self.confirm_delete(),
            "cleartomb" => self.clear_tombstones(),
            // Group / 全字段排序 / 显式 checked / 快筛 / 组折叠
            "sort" => self.header_clicked(arg),
            "sortdir" => self.toggle_sort_direction(),
            "group" => {
                self.group_mode = match arg {
                    "repo" | "repository" => ui_list_model::GroupMode::Repository,
                    "priority" => ui_list_model::GroupMode::Priority,
                    _ => ui_list_model::GroupMode::Status,
                };
                self.refresh_list_view();
            }
            "check" => {
                let index: usize = arg.parse().unwrap_or(0);
                let key = self.app.lock_recover().view_visible.get(index).cloned();
                if let Some(key) = key {
                    let checked = self.app.lock_recover().selection.contains(&key);
                    self.row_checked(key, !checked);
                }
            }
            "focusdetail" => self.detail_focused = !self.detail_focused,
            "file" => {
                let index: usize = arg.parse().unwrap_or(0);
                self.selected_file = (index < self.diff_files.len()).then_some(index);
                self.diff_offset = 0;
            }
            "diffnext" => {
                if let Some(index) = self.selected_file {
                    let total = self
                        .diff_files
                        .get(index)
                        .map_or(0, |file| file.lines.len());
                    let page = ui_detail_model::diff_page(total, self.diff_offset);
                    if let Some(next) = page.next {
                        self.diff_offset = next;
                    }
                }
            }
            "highscore" => {
                {
                    let mut a = self.app.lock_recover();
                    a.min_score = if a.min_score > 0.0 {
                        0.0
                    } else {
                        pr_desk_rs::reviewer::HIGH_QUALITY_THRESHOLD as f32
                    };
                }
                self.refresh_list_view();
            }
            "collapse" => self.group_toggled(arg),
            // 托盘
            "hide" => {
                #[cfg(windows)]
                {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
                    self.save_geometry(ctx);
                }
                #[cfg(not(windows))]
                let _ = ctx;
            }
            "trayshow" => {
                self.backdrop.restore();
                ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
                ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
                ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
            }
            "quit" => {
                // 与托盘「退出」同路径（wndproc 菜单 → Msg::TrayQuit）
                self.allow_close = true;
                self.save_geometry(ctx);
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            "dumpstate" => self.dump_state(ctx),
            _ => tracing::warn!("未知测试指令: {line}"),
        }
        tracing::info!("test-cmd 已处理: {line}");
    }

    /// F12 / `shot` 指令共用：置位挂起，ui() 里发 ViewportCommand::Screenshot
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
                let path = test_artifact_path("prdesk-shot.png");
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

    /// 状态快照（JSON 落盘，供验证脚本断言）。
    fn dump_state(&self, ctx: &egui::Context) {
        let visuals = ctx.global_style().visuals.clone();
        let a = self.app.lock_recover();
        let v = serde_json::json!({
            "view_mode": self.view_mode,
            "rows": a.rows.len(),
            "flat": a.flat.len(),
            "selected": a.selected,
            "selection": a.selection,
            "collapsed": a.collapsed,
            "filter": a.filter,
            "sort_col": a.sort_col,
            "sort_asc": a.sort_asc,
            "group_mode": format!("{:?}", self.group_mode),
            "list_loading": self.list_loading,
            "list_error": self.list_error,
            "batch_pending": self.batch_pending,
            "wants_keyboard": self.last_wants_keyboard,
            "focus_id": self.last_focus_id.clone(),
            "min_score": a.min_score,
            "detail_open": self.detail_is_open(),
            "panel_requested_repo": self.panel_requested.as_ref().map(|request| request.repo.clone()),
            "panel_requested_number": self.panel_requested.as_ref().map(|request| request.number),
            "panel_requested_profile": self.panel_requested.as_ref().map(|request| request.profile.clone()),
            "panel_requested_generation": self.panel_requested.as_ref().map(|request| request.generation),
            "detail_focused": self.detail_focused,
            "detail_pending": self.detail_pending,
            "panel_open": self.panel.is_some(),
            "panel_loading": self.panel_loading,
            "panel_error": self.panel_error,
            "panel_tab": self.panel_tab,
            "panel_repo": self.panel.as_ref().map(|p| p.repo.clone()),
            "panel_number": self.panel.as_ref().map(|p| p.number),
            "panel_review_has": self.panel.as_ref().map(|p| p.review.has),
            "panel_review_status": self.panel.as_ref().map(|p| p.review_status.clone()),
            "panel_review_progress": self.panel.as_ref().map(|p| p.review_progress.clone()),
            "panel_review_run_status": self.panel.as_ref().and_then(|p| p.review.run.as_ref().map(|run| run.status.clone())),
            "panel_review_run_phase": self.panel.as_ref().and_then(|p| p.review.run.as_ref().map(|run| run.phase.clone())),
            "panel_review_findings": self.panel.as_ref().and_then(|p| p.review.report.as_ref().map(|report| report.findings.len())),
            "panel_review_activity": self.panel.as_ref().map(|p| p.review.activity.len()),
            "panel_review_discussion": self.panel.as_ref().map(|p| p.review.discussion.len()),
            "panel_review_draft": self.current_review_draft_debug(),
            "selected_file": self.selected_file,
            "diff_offset": self.diff_offset,
            "diff_loading": self.diff_loading,
            "diff_loaded": self.diff_loaded,
            "diff_error": self.diff_error,
            "diff_last_request_id": self.diff_request_id,
            "diff_active_request_id": self.diff_request.active.as_ref().map(|request| request.request_id),
            "diff_finished_request_id": self.diff_request.finished.as_ref().map(|request| request.request_id),
            "diff_request_profile": self.diff_request.active.as_ref().map(|request| request.profile.clone()),
            "diff_request_generation": self.diff_request.active.as_ref().map(|request| request.generation),
            "diff_request_head": self.diff_request.active.as_ref().map(|request| request.head_sha.clone()),
            "review_elapsed_secs": self.review_run_started.map(|started| started.elapsed().as_secs()),
            "kimi_terminal_active": self.kimi_terminal.is_some(),
            "kimi_terminal_preparing": self.kimi_terminal_preparing,
            "kimi_terminal_closed": self.kimi_terminal.as_ref().map(|terminal| terminal.is_closed()),
            "kimi_terminal_dimensions": self.kimi_terminal.as_ref().and_then(|terminal| terminal.dimensions()),
            "kimi_terminal_focused": self.kimi_terminal.as_ref().is_some_and(|terminal| terminal.has_focus()),
            "kimi_swarm_initialized": self.kimi_terminal.as_ref().is_some_and(|terminal| terminal.swarm_initialized()),
            "kimi_terminal_error": self.kimi_terminal_error,
            "kimi_cached_sessions": self.kimi_terminal_cache.len(),
            "kimi_cache_limit": MAX_PARKED_KIMI_TERMINALS,
            "kimi_cached_live": self.kimi_terminal_cache.values().filter(|parked| !parked.terminal.is_closed()).count(),
            "kimi_request_id": self.kimi_key.as_ref().map(|key| key.request_id),
            "kimi_workspace_generation": self.kimi_workspace.generation,
            "kimi_workspace_root": self.kimi_workspace.root.to_string_lossy().into_owned(),
            "kimi_workspace": self.kimi_context.as_ref().map(|context| pr_desk_rs::ocr::context_dir_for(&context.repo, context.number, &context.base_sha, &context.head_sha, &a.cfg.kimi_workspace_root_path()).join("repository").to_string_lossy().into_owned()),
            "panel_convo": self.panel.as_ref().map(|p| p.convo.len()),
            "panel_checks": self.panel.as_ref().map(|p| p.checks_json.len()),
            "diff_files": self.diff_files.len(),
            "status_msg": a.status_msg,
            "gh_refreshing": a.gh_refreshing,
            "sync_inflight": a.sync_inflight,
            "database_busy": self.database_busy,
            "last_database_export": self.last_database_export.as_ref().map(|p| p.to_string_lossy().into_owned()),
            "inbox": a.inbox.len(),
            "inbox_view": a.inbox_view.len(),
            "inbox_has_more": a.inbox_has_more,
            "inbox_page": a.inbox_page,
            "inbox_loading": self.inbox_loading,
            "inbox_sel_id": self.inbox_sel_id,
            "inbox_sel": self.inbox_sel,
            "nd_open": self.nd_open,
            "nd_tab": self.nd_tab,
            "nd_loading": self.nd_loading,
            "nd_error": self.nd_error,
            "nd_thread_id": self.nd_request.as_ref().map(|request| request.thread_id.clone()),
            "nd_request_id": self.nd_request.as_ref().map(|request| request.request_id),
            "nd_convo": self.nd_convo.len(),
            "nd_files": self.nd_files.len(),
            "nd_diff": self.nd_diff.len(),
            "nd_diff_active_request_id": self.nd_diff_request.active.as_ref().map(|request| request.request_id),
            "nd_diff_finished_request_id": self.nd_diff_request.finished.as_ref().map(|request| request.request_id),
            "nd_diff_loading": self.nd_diff_loading,
            "nd_diff_error": self.nd_diff_error,
            "settings_open": self.settings_open,
            "import_url_open": self.import_url_open,
            "import_url_buf": self.import_url_buf,
            "import_pending": self.import_pending,
            "import_error": self.import_error,
            "dialog_error": self.dialog_error,
            "settings_tab": self.settings_tab,
            "web_bind": self.s_web_bind,
            "web_port": self.s_web_port,
            "web_kimi": self.s_web_kimi,
            "web_running": self.web_server.as_ref().is_some_and(|server| server.is_running()),
            "web_url": self.web_server.as_ref().map(|server| server.url()),
            "web_error": self.web_server.as_ref().and_then(|server| server.error()),
            "profile_names": self.profile_names,
            "active_profile": a.cfg.active_profile,
            "copy_picker_open": self.copy_picker_open,
            "delete_confirm_n": self.delete_confirm.as_ref().map(|v| v.len()),
            "tombstones": a.db.tombstone_count().unwrap_or(-1),
            "theme": a.cfg.theme,
            "visual_dark_mode": visuals.dark_mode,
            "panel_alpha": visuals.panel_fill.a(),
            "window_alpha": visuals.window_fill.a(),
            "backdrop_mode": format!("{:?}", self.backdrop.mode()),
            "backdrop_backend": self.backdrop.backend_name(),
            "backdrop_diagnostic": self.backdrop.diagnostic(),
            "clear_alpha": self.backdrop.clear_alpha(),
            "language": a.cfg.language,
            "total": a.total,
        });
        let path = test_artifact_path("prdesk-state.json");
        if let Err(e) = std::fs::write(&path, serde_json::to_string_pretty(&v).unwrap()) {
            tracing::warn!("状态快照写入失败: {e}");
        }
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

    /// 模态 Esc 先于输入焦点处理；其余快捷键只在无输入框聚焦时进入统一 Action。
    fn hotkeys(&mut self, ctx: &egui::Context) {
        let ctx = ctx.clone();
        // debug：按键事件可见性（排查热键被吞）
        if true {
            let keys = ctx.input(|i| {
                i.keys_down
                    .iter()
                    .map(|k| format!("{k:?}"))
                    .collect::<Vec<_>>()
            });
            let pressed: Vec<String> = ctx.input(|i| {
                i.events
                    .iter()
                    .filter_map(|e| match e {
                        egui::Event::Key {
                            key, pressed: true, ..
                        } => Some(format!("{key:?}")),
                        _ => None,
                    })
                    .collect()
            });
            if !pressed.is_empty() {
                tracing::debug!(
                    "hotkeys: keys_down={keys:?} pressed={pressed:?} wants_kb={}",
                    ctx.egui_wants_keyboard_input()
                );
            }
        }
        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.escape();
            return;
        }
        if self.handle_modal_key(false) || ctx.egui_wants_keyboard_input() {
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
        // "/" 回到 PR 列表并聚焦搜索；不让焦点落到覆盖层后的隐藏输入框。
        if ctx.input(|i| i.key_pressed(egui::Key::Slash)) {
            if self.detail_is_open() {
                self.close_pr_panel();
            }
            self.view_mode = 0;
            ctx.memory_mut(|m| m.request_focus(ui_list::search_id()));
        }
    }

    /// 轮询定时（每轮重读当前间隔，设置页改间隔下轮生效）；
    /// 在途去重：上一轮还没跑完就跳过本轮（不排队堆叠全量同步）。
    fn poll_tick(&mut self, ctx: &egui::Context) {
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
        // 诊断（debug 级）：指针/点击事件可见性
        {
            let ptr = ctx.input(|i| i.pointer.latest_pos());
            let click = ctx.input(|i| i.pointer.any_click());
            if ptr.is_some() || click {
                tracing::debug!("logic: ptr={ptr:?} click={click}");
            }
        }
        // ── 消息落地 ──
        while let Ok(msg) = self.msg_rx.try_recv() {
            if let Some(server) = self.web_server.as_ref() {
                server.forward(msg.clone());
            }
            self.apply_msg(ctx, msg);
        }
        // F12 = 视口截图存 %TEMP%/prdesk-shot.png（自动化验证读屏用：
        // 回调由 GPU 回读，不受窗口遮挡/多屏 DPI 影响；PostMessage WM_KEYDOWN 可达）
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

        self.sync_inbox_selection();
        self.last_wants_keyboard = ctx.egui_wants_keyboard_input();
        self.last_focus_id = ctx
            .memory(|m| m.focused())
            .map(|id| format!("{id:?}"))
            .unwrap_or_default();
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
        let current_theme = self.app.lock_recover().cfg.theme.clone();
        if self.backdrop.mode() == native_backdrop::BackdropMode::Gradient {
            theme::paint_background(&ctx, &current_theme);
        }

        // ── 布局：顶栏 / 状态栏 / 中央视图；详情最后覆盖，模态仍在其上 ──
        ui_list::top_bar(self, ui);
        ui_list::status_bar(self, ui);
        match self.view_mode {
            0 => {
                let replace_list = self.detail_is_open()
                    && (self.detail_focused || ui.available_width() <= 1080.0);
                if !replace_list {
                    ui_list::pr_list_view(self, ui);
                }
                ui_detail::detail_panel(self, ui);
            }
            1 => {
                let replace_inbox = self.nd_open && ui.available_width() <= 1080.0;
                ui_inbox::notif_preview(self, ui);
                if !replace_inbox {
                    ui_inbox::inbox_view(self, ui);
                }
            }
            _ => {
                self.view_mode = 0;
                ui_list::pr_list_view(self, ui);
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
        if let Some(server) = self.web_server.take() {
            let _ = server.stop();
        }
        let _ = self.cmd_tx.send(Cmd::Shutdown);
        #[cfg(windows)]
        if let Some(t) = self.tray.as_mut() {
            t.stop();
        }
        if let Some(h) = self.worker_handle.take() {
            let _ = h.join();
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
    db: Db,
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
    let db_path = profile_db_path(&data_dir, &active_name);
    if let Some(parent) = db_path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let db = Db::open(&db_path)?;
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

    let args: Vec<std::ffi::OsString> = std::env::args_os().collect();
    if args.get(1).is_some_and(|arg| arg == "serve") {
        let options = parse_serve_options(&args[2..])?;
        let LoadedRuntime { cfg, db, cfg_path } = load_runtime(options.config)?;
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

    let unconfigured = cfg.is_unconfigured();
    let gh_token_from_env = std::env::var("GITHUB_TOKEN")
        .map(|t| !t.is_empty())
        .unwrap_or(false);
    let profile_names = cfg.profile_names();
    let status_msg = config_status(&cfg);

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
            let (cmd_tx, worker_handle) = worker::spawn(
                app.clone(),
                msg_tx.clone(),
                cc.egui_ctx.clone(),
                cfg_path.clone(),
            );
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

            // 自动化验证：指令文件监听（仅显式开启；指令经消息泵走 logic()，与 UI 回调同线程）
            if std::env::var_os("PR_DESK_TEST").is_some() {
                let tx = msg_tx.clone();
                let ctx2 = cc.egui_ctx.clone();
                std::thread::spawn(move || {
                    let path = test_artifact_path("prdesk-cmd.txt");
                    loop {
                        if let Ok(text) = std::fs::read_to_string(&path) {
                            if !text.trim().is_empty() {
                                let _ = std::fs::write(&path, "");
                                for line in text.lines().filter(|l| !l.trim().is_empty()) {
                                    let _ = tx.send(Msg::TestCmd(line.trim().to_string()));
                                }
                                ctx2.request_repaint();
                            }
                        }
                        std::thread::sleep(std::time::Duration::from_millis(200));
                    }
                });
            }

            // 启动：初始刷新 + 同步
            let _ = cmd_tx.send(Cmd::RefreshGithub);
            let _ = cmd_tx.send(Cmd::Sync);

            let mut egui_app = EguiApp {
                app,
                cmd_tx,
                msg_rx,
                worker_handle: Some(worker_handle),
                md_cache: egui_commonmark::CommonMarkCache::default(),
                last_poll: Instant::now(),
                cfg_path,
                backdrop,
                view_mode: 0,
                profile_names,
                filter_buf: String::new(),
                group_mode: Default::default(),
                list_loading: true,
                list_error: String::new(),
                batch_pending: false,
                diff_request: DiffRequestState::default(),
                diff_request_id: 0,
                diff_loading: false,
                diff_loaded: false,
                diff_error: String::new(),
                diff_offset: 0,
                selected_file: None,
                last_wants_keyboard: false,
                last_focus_id: String::new(),
                panel: None,
                panel_loading: false,
                panel_error: String::new(),
                panel_requested: None,
                detail_focused: false,
                detail_pending: false,
                diff_files: Vec::new(),
                panel_tab: 0,
                panel_width_cur: cfg.panel_width.unwrap_or(420.0).max(320.0) as f32,
                review_run_started: None,
                review_ui: ui_review::ReviewUiState::default(),
                next_kimi_request_id: 0,
                kimi_terminal: None,
                kimi_terminal_error: String::new(),
                kimi_terminal_preparing: false,
                kimi_terminal_fresh: false,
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
                nd_error: String::new(),
                nd_request: None,
                nd_request_id: 0,
                nd_convo: Vec::new(),
                nd_files: Vec::new(),
                nd_diff: Vec::new(),
                nd_diff_request: DiffRequestState::default(),
                nd_diff_loading: false,
                nd_diff_error: String::new(),
                mar_confirm: None,
                copy_picker_open: false,
                delete_confirm: None,
                geom_clamped: false,
                settings_open: false,
                settings_reset_geometry: true,
                settings_tab: 0,
                settings_profile: "local".into(),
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
                s_kimi_cli_path: String::new(),
                s_kimi_workspace_root: String::new(),
                s_web_bind: cfg.web_bind.clone(),
                s_web_port: cfg.web_port,
                s_web_token: cfg.web_token.clone(),
                s_web_kimi: cfg.web_kimi_enabled,
                web_server: None,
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
                onboarding_dismissed: false,
                import_url_open: false,
                import_url_buf: String::new(),
                import_pending: false,
                import_error: String::new(),
                allow_close: false,
                #[cfg(windows)]
                tray: Some(tray),
                #[cfg(windows)]
                tray_msg_tx: msg_tx.clone(),
                #[cfg(windows)]
                tray_ctx: cc.egui_ctx.clone(),
            };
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
    fn workspace_generation_invalidates_old_kimi_identity() {
        let first_root = std::env::temp_dir().join("pr-desk-main-workspace-a");
        let second_root = std::env::temp_dir().join("pr-desk-main-workspace-b");
        let mut workspace = KimiWorkspaceGeneration::new(first_root.clone());
        let old_key =
            kimi_terminal::KimiKey::new("local".into(), "owner/repo".into(), 7, 1, &first_root);
        assert!(!workspace.set_root(&first_root));
        assert_eq!(workspace.generation, 0);
        assert!(workspace.set_root(&second_root));
        assert_eq!(workspace.generation, 1);
        assert!(!old_key.matches_workspace("local", "owner/repo", 7, &second_root));
        assert!(!workspace.set_root(&second_root));
        assert_eq!(workspace.generation, 1);
    }

    #[test]
    fn inbox_selection_tracks_id_across_reorder_and_language() {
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
    }

    #[test]
    fn inbox_ids_disambiguate_threads_for_the_same_pr() {
        let first = notification("thread-a", 7, "first thread");
        let second = notification("thread-b", 7, "second thread");
        let preview = notification_preview(&[first, second], Some("thread-b"), "en").unwrap();
        assert_eq!(preview.index, 1);
        assert_eq!(preview.id, "thread-b");
        assert_eq!(preview.title, "second thread");
    }

    #[test]
    fn inbox_selection_requires_nonempty_stable_id() {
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
    fn page_size_uses_readable_row_height_and_current_viewport() {
        assert_eq!(page_rows_for(0, 600.0), 5);
        assert_eq!(page_rows_for(1, 600.0), 15);
        assert_eq!(page_rows_for(0, 760.0), 7);
        assert_eq!(page_rows_for(1, 760.0), 20);
        assert_eq!(page_rows_for(0, 100.0), 1);
        assert_eq!(page_rows_for_layout(0, 600.0, 900.0), 4);
        assert_eq!(page_rows_for_layout(0, 600.0, 500.0), 3);
    }

    #[test]
    fn detail_overlay_blocks_background_list_actions() {
        assert!(detail_blocks_list_actions(0, true));
        assert!(!detail_blocks_list_actions(0, false));
        assert!(!detail_blocks_list_actions(1, true));
    }

    #[test]
    fn localized_status_prefixes_cover_list_and_import_only() {
        for lang in ["zh", "en"] {
            let message = trf(lang, "list_load_failed", &["offline"]);
            assert!(EguiApp::status_is(lang, "list_load_failed", &message));
            assert!(!EguiApp::status_is(lang, "added_review", &message));
        }
    }

    fn settlement(code: &'static str) -> ReviewSettlement {
        ReviewSettlement {
            profile: "local".into(),
            generation: 7,
            repo: "o/r".into(),
            number: 42,
            head_sha: Some("head-1".into()),
            success: false,
            code,
            error: Some(format!("error:{code}")),
        }
    }

    #[test]
    fn immediate_review_rejections_leave_queued_as_failed() {
        for code in [
            "llm_not_configured",
            "review_already_running",
            "review_slots_full",
        ] {
            let mut panel = PanelData {
                repo: "o/r".into(),
                number: 42,
                head_sha: "head-1".into(),
                review_status: "queued".into(),
                review_progress: "queued by server".into(),
                ..Default::default()
            };
            assert!(apply_review_settlement_to_panel(
                &mut panel,
                &settlement(code),
                "local",
                7,
            ));
            assert_eq!(panel.review_status, "failed");
            assert_eq!(panel.review_progress, format!("error:{code}"));
        }
    }

    #[test]
    fn review_settlement_rejects_old_generation_and_old_head() {
        let mut panel = PanelData {
            repo: "o/r".into(),
            number: 42,
            head_sha: "head-1".into(),
            review_status: "queued".into(),
            ..Default::default()
        };
        assert!(!apply_review_settlement_to_panel(
            &mut panel,
            &settlement("review_failed"),
            "local",
            6,
        ));
        let mut old_head = settlement("review_failed");
        old_head.head_sha = Some("head-0".into());
        assert!(!apply_review_settlement_to_panel(
            &mut panel, &old_head, "local", 7,
        ));
        assert_eq!(panel.review_status, "queued");
        let mut done = settlement("done");
        done.success = true;
        done.error = None;
        assert!(apply_review_settlement_to_panel(
            &mut panel, &done, "local", 7,
        ));
        assert_eq!(panel.review_status, "done");
        assert!(panel.review_progress.is_empty());
    }

    #[test]
    fn structured_run_event_rejects_stale_scope_head_and_run() {
        let event = ReviewRunEvent {
            profile: "local".into(),
            generation: 7,
            run_id: "run-current".into(),
            repo: "o/r".into(),
            number: 42,
            head_sha: "head-current".into(),
            status: "running".into(),
            phase: "wave_1".into(),
            agent_id: Some("agent-1".into()),
            text: "running".into(),
        };
        assert!(review_run_event_identity_matches(
            &event,
            "local",
            7,
            Some(("run-current", "head-current")),
        ));
        assert!(!review_run_event_identity_matches(
            &event,
            "other",
            7,
            Some(("run-current", "head-current")),
        ));
        assert!(!review_run_event_identity_matches(
            &event,
            "local",
            6,
            Some(("run-current", "head-current")),
        ));
        assert!(!review_run_event_identity_matches(
            &event,
            "local",
            7,
            Some(("run-old", "head-current")),
        ));
        assert!(!review_run_event_identity_matches(
            &event,
            "local",
            7,
            Some(("run-current", "head-old")),
        ));
    }

    #[test]
    fn panel_request_requires_explicit_selection_and_current_generation() {
        let request = PanelRequest {
            profile: "local".into(),
            generation: 7,
            repo: "o/r".into(),
            number: 42,
        };
        let selected = Some(("o/r".into(), 42));
        assert!(request.allows(&selected, "local", 7, "o/r", 42));
        assert!(!request.allows(&None, "local", 7, "o/r", 42));
        assert!(!request.allows(&selected, "local", 7, "o/r", 43));
        assert!(!request.allows(&selected, "local", 6, "o/r", 42));
        assert!(!request.allows(&selected, "other", 7, "o/r", 42));
    }

    #[test]
    fn scoped_inbox_requests_isolate_threads_and_late_requests() {
        let request = ScopedInboxRequest {
            profile: "local".into(),
            generation: 7,
            thread_id: "thread-a".into(),
            request_id: 11,
        };
        assert!(request.allows("local", "thread-a", 11, "local", 7, Some("thread-a"),));
        assert!(!request.allows("local", "thread-b", 11, "local", 7, Some("thread-b"),));
        assert!(!request.allows("local", "thread-a", 10, "local", 7, Some("thread-a"),));
        assert!(!request.allows("local", "thread-a", 11, "local", 6, Some("thread-a"),));
    }

    fn diff_request(request_id: u64) -> DiffRequest {
        DiffRequest {
            profile: "local".into(),
            generation: 7,
            request_id,
            repo: "o/r".into(),
            number: 42,
            head_sha: "head-1".into(),
        }
    }

    #[test]
    fn scoped_diff_ids_increase_and_results_require_full_identity() {
        let mut counter = 0;
        assert_eq!(next_diff_request_id(&mut counter), 1);
        assert_eq!(next_diff_request_id(&mut counter), 2);
        assert_eq!(next_diff_request_id(&mut counter), 3);
        for (profile, generation, request_id, repo, number, head, current_head) in [
            ("other", 7, 2, "o/r", 42, "head-1", "head-1"),
            ("local", 6, 2, "o/r", 42, "head-1", "head-1"),
            ("local", 7, 1, "o/r", 42, "head-1", "head-1"),
            ("local", 7, 2, "o/other", 42, "head-1", "head-1"),
            ("local", 7, 2, "o/r", 43, "head-1", "head-1"),
            ("local", 7, 2, "o/r", 42, "head-0", "head-1"),
            ("local", 7, 2, "o/r", 42, "head-1", "head-0"),
        ] {
            let mut state = DiffRequestState::default();
            state.begin(diff_request(2));
            assert!(
                state
                    .accept(
                        profile,
                        generation,
                        request_id,
                        repo,
                        number,
                        head,
                        "local",
                        7,
                        current_head,
                        false,
                    )
                    .is_none(),
                "mismatch must not consume request: {profile} {generation} {request_id} {repo} {number} {head} {current_head}"
            );
            assert_eq!(state.active, Some(diff_request(2)));
        }
    }

    #[test]
    fn newer_diff_success_blocks_older_failure_and_consumes_request() {
        let mut state = DiffRequestState::default();
        state.begin(diff_request(1));
        state.begin(diff_request(2));
        assert!(
            state
                .accept(
                    "local", 7, 1, "o/r", 42, "head-1", "local", 7, "head-1", true
                )
                .is_none()
        );
        assert_eq!(state.active, Some(diff_request(2)));
        assert_eq!(
            state.accept(
                "local", 7, 2, "o/r", 42, "head-1", "local", 7, "head-1", false,
            ),
            Some(diff_request(2))
        );
        assert!(state.active.is_none());
        assert_eq!(state.finished, Some(diff_request(2)));
        assert!(
            state
                .accept(
                    "local", 7, 1, "o/r", 42, "head-1", "local", 7, "head-1", true
                )
                .is_none()
        );
        assert!(!state.should_request("o/r", 42, "head-1"));
        assert!(state.should_request("o/r", 42, "head-2"));
    }

    #[test]
    fn scoped_diff_failure_also_consumes_only_matching_request() {
        let mut state = DiffRequestState::default();
        state.begin(diff_request(3));
        assert_eq!(
            state.accept("local", 7, 3, "o/r", 42, "", "local", 7, "head-1", true,),
            Some(diff_request(3))
        );
        assert!(state.active.is_none());
        assert_eq!(state.finished, Some(diff_request(3)));
    }

    #[test]
    fn escape_closes_detail_then_checked_then_primary_selection() {
        assert_eq!(escape_action(true, true, true), EscapeAction::CloseDetail);
        assert_eq!(escape_action(false, true, true), EscapeAction::ClearChecked);
        assert_eq!(
            escape_action(false, false, true),
            EscapeAction::ClearSelected
        );
        assert_eq!(escape_action(false, false, false), EscapeAction::None);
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

    #[test]
    fn runtime_poll_uses_shared_normalized_bounds() {
        assert_eq!(poll_interval_for(0), Duration::from_secs(60));
        assert_eq!(poll_interval_for(5), Duration::from_secs(300));
        assert_eq!(poll_interval_for(u64::MAX), Duration::from_secs(120 * 60));
    }
}
