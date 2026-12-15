//! 设置弹窗 + 首启引导。保存语义逐条对照旧 Slint 版（代理校验拒绝保存、
//! 档案三字段按编辑档案写回、并发数即时生效、模板回填竞态防护）。

use std::path::Path;
use std::time::Instant;

use egui::RichText;

use pr_desk_rs::config::{
    POLL_INTERVAL_MAX, POLL_INTERVAL_MIN, Profile, normalize_llm_base_url,
    normalize_poll_interval_min,
};
use pr_desk_rs::i18n::{tr, trf};

use crate::EguiApp;
use crate::state::*;

/// 打开设置：回填当前配置与后端表单；本地模式同时重读自定义评审模板。
pub fn open_settings(app: &mut EguiApp) {
    let cfg = app.app.lock_recover().cfg.clone();
    app.s_backend_name = cfg.remote_backend_name.clone();
    app.s_backend_url = cfg.remote_backend_url.clone();
    app.s_backend_token = cfg.remote_backend_token.clone();
    // 首启兜底：default 档未配置且无自定义档案时，编辑目标停在 local 会把
    // 服务器三字段锁死、永远填不了服务器地址 → 自动切到 default 编辑
    if app.settings_profile == "local" && !cfg.has_default_profile() && cfg.profiles.is_empty() {
        app.settings_profile = "default".into();
    }
    // 服务器三字段按「正在编辑的档案」回填（local 档为空且字段锁定）
    let (server, token, ak) = profile_fields(&cfg, &app.settings_profile);
    app.s_server = server;
    app.s_sync_token = token;
    app.s_ak = ak;
    app.s_gh_token = cfg.github_token.clone().unwrap_or_default();
    app.s_proxy = cfg.proxy.clone();
    app.s_repos = cfg.repos.join("\n");
    app.s_poll = normalize_poll_interval_min(cfg.poll_interval_min) as i64;
    app.s_llm_base = normalize_llm_base_url(&cfg.llm_base_url);
    app.s_llm_key = cfg.llm_api_key.clone().unwrap_or_default();
    app.s_llm_model = cfg.llm_model.clone();
    app.s_ocr_path = cfg.ocr_path.clone();
    app.s_review_conc = cfg.review_concurrency as i64;
    app.s_auto_review_on_insert = cfg.auto_review_on_insert;
    app.s_auto_agent_rereview = cfg.auto_agent_rereview;
    app.s_agent_review_conc = cfg.agent_review_concurrency as i64;
    app.s_kimi_cli_path = cfg.kimi_cli_path.clone();
    app.s_kimi_workspace_root = cfg.kimi_workspace_root.clone();
    app.s_glass_wallpaper_path = cfg.glass_wallpaper_path.clone();
    app.s_glass_wallpaper_opacity = cfg.glass_wallpaper_opacity;
    app.s_web_bind = cfg.web_bind.clone();
    app.s_web_port = cfg.web_port;
    app.s_web_token = cfg.web_token.clone();
    app.s_web_kimi = cfg.web_kimi_enabled;
    // 弹窗内联错误行清空（上一次失败的残留不带进本次会话）
    app.dialog_error.clear();
    // 自定义评审模板每次打开重读（可能被外部编辑过）：
    // 读盘挪进 worker（UI 线程不做阻塞 IO），回来经 Msg::ReviewPromptLoaded 回填。
    // 回填竞态防护：先清空 + loading——回填完成前编辑框锁定、保存不回写模板，
    // 防止用户瞬间点保存用旧文本覆盖磁盘新模板
    app.s_review_prompt.clear();
    app.s_prompt_loading = cfg.backend_mode != "remote";
    if app.s_prompt_loading {
        let _ = app.cmd_tx.send(Cmd::LoadReviewPrompt);
    }
    app.settings_open = true;
    app.settings_reset_geometry = true;
}

/// 弹窗内发起的操作失败：除了状态栏还要写弹窗内联错误行（状态栏被遮罩盖住）。
fn dialog_err(app: &mut EguiApp, msg: String) {
    crate::worker::send_msg(Msg::Status(msg.clone()));
    app.dialog_error = msg;
}

fn preserve_active_remote_backend(
    active: Option<&pr_desk_rs::config::RemoteBackend>,
    candidate: &mut pr_desk_rs::config::Config,
) -> Result<(), &'static str> {
    let Some(active) = active else {
        return Ok(());
    };
    if candidate.remote_backend_name == active.name
        && (candidate.remote_backend_url != active.url
            || candidate.remote_backend_token != active.token)
    {
        return Err("backend_active_save_requires_retry");
    }
    candidate.remote_backend_name = active.name.clone();
    candidate.remote_backend_url = active.url.clone();
    candidate.remote_backend_token = active.token.clone();
    Ok(())
}

/// 保存设置。返回 true = 成功（调用方关弹窗）；false = 失败（错误已落内联行）。
fn save_settings(app: &mut EguiApp) -> bool {
    let repos: Vec<String> = app
        .s_repos
        .lines()
        .map(|l| l.trim().to_string())
        .filter(|l| !l.is_empty() && l.contains('/'))
        .collect();
    let poll = normalize_poll_interval_min(app.s_poll);
    let review_concurrency = app.s_review_conc.clamp(1, 16) as u64;
    let ocr_path = app.s_ocr_path.trim();
    let proxy = app.s_proxy.trim().to_string();
    let lang = app.lang();
    // 代理地址保存前校验：非法直接拒绝保存（弹窗内联错误 + 状态栏各发一份）
    if let Err(e) = pr_desk_rs::http_client(&proxy, std::time::Duration::from_secs(30)) {
        dialog_err(app, trf(&lang, "proxy_invalid", &[&e.to_string()]));
        return false;
    }
    // 服务器三字段按「正在编辑的档案」写回（local 档字段锁定，不读表单值）
    let edit_profile = app.settings_profile.clone();
    if !matches!(edit_profile.as_str(), "local" | "default") {
        if !pr_desk_rs::config::valid_profile_name(&edit_profile) {
            dialog_err(app, tr(&lang, "profile_invalid_name").into());
            return false;
        }
        if pr_desk_rs::config::is_reserved_profile_name(&edit_profile) {
            dialog_err(app, trf(&lang, "profile_reserved", &[&edit_profile]));
            return false;
        }
    }
    let remote_backend_name = app.s_backend_name.trim().to_string();
    let remote_backend_url = app.s_backend_url.trim().to_string();
    let remote_backend_token = app.s_backend_token.trim().to_string();
    if !pr_desk_rs::config::valid_profile_name(&remote_backend_name) {
        let key = if remote_backend_name.is_empty() {
            "backend_name_required"
        } else {
            "backend_name_invalid"
        };
        dialog_err(app, tr(&lang, key).into());
        return false;
    }
    #[allow(clippy::type_complexity)]
    let (
        backend_mode,
        remote_backends,
        saved_backend_name,
        active_remote_backend,
        theme,
        language,
        mut profiles,
        active_profile,
        mut server_url,
        mut sync_token,
        mut ak_s,
        font_scale,
        renderer,
        window_width,
        window_height,
        panel_width,
    ) = {
        let a = app.app.lock_recover();
        // 主题/语言/数据源档案/活跃档不在设置页表单里，保留当前值。
        // 字号与窗口/面板几何同样是保留项——必须在同一个锁块里一次取完：
        // 曾把它们放在下面 Config 字面量里逐字段 lock_recover()，临时 guard
        // 活到整条 let 语句结束，同线程第二次 lock 即自死锁（一保存设置就卡死）
        (
            a.cfg.backend_mode.clone(),
            a.cfg.remote_backends.clone(),
            a.cfg.remote_backend_name.clone(),
            app.remote_backend_active_name
                .as_ref()
                .map(|name| pr_desk_rs::config::RemoteBackend {
                    name: name.clone(),
                    url: a.cfg.remote_backend_url.clone(),
                    token: a.cfg.remote_backend_token.clone(),
                }),
            a.cfg.theme.clone(),
            a.cfg.language.clone(),
            a.cfg.profiles.clone(),
            a.cfg.active_profile.clone(),
            a.cfg.server_url.clone(),
            a.cfg.sync_token.clone(),
            a.cfg.astrbot_api_key.clone(),
            a.cfg.font_scale,
            a.cfg.renderer.clone(),
            a.cfg.window_width,
            a.cfg.window_height,
            a.cfg.panel_width,
        )
    };
    match edit_profile.as_str() {
        "local" => {} // 本地档无服务器字段，顶层键（= default 档）保持不动
        "default" => {
            server_url = app.s_server.trim().to_string();
            sync_token = app.s_sync_token.trim().to_string();
            ak_s = app.s_ak.trim().to_string();
        }
        name => {
            let vals = (
                app.s_server.trim().to_string(),
                app.s_sync_token.trim().to_string(),
                app.s_ak.trim().to_string(),
            );
            match profiles.iter_mut().find(|p| p.name == name) {
                Some(p) => {
                    p.server_url = vals.0;
                    p.sync_token = vals.1;
                    p.api_key = vals.2;
                }
                // 档案在编辑期间被别处删了：按当前表单值重建，不丢用户输入
                None => profiles.push(Profile {
                    name: name.into(),
                    server_url: vals.0,
                    sync_token: vals.1,
                    api_key: vals.2,
                }),
            }
        }
    }
    let mut new_cfg = pr_desk_rs::config::Config {
        backend_mode,
        remote_backend_url: remote_backend_url.clone(),
        remote_backend_token: remote_backend_token.clone(),
        remote_backends,
        remote_backend_name: saved_backend_name,
        server_url,
        sync_token,
        astrbot_api_key: ak_s,
        github_token: Some(app.s_gh_token.trim().to_string()).filter(|t| !t.is_empty()),
        proxy,
        repos,
        poll_interval_min: poll,
        theme,
        glass_wallpaper_path: app.s_glass_wallpaper_path.trim().to_string(),
        glass_wallpaper_opacity: app.s_glass_wallpaper_opacity.clamp(0.0, 1.0),
        language,
        font_scale,
        renderer,
        llm_base_url: normalize_llm_base_url(&app.s_llm_base),
        llm_api_key: Some(app.s_llm_key.trim().to_string()).filter(|t| !t.is_empty()),
        llm_model: app.s_llm_model.trim().to_string(),
        ocr_path: if ocr_path.is_empty() {
            "ocr".into()
        } else {
            ocr_path.to_string()
        },
        review_concurrency,
        auto_review_on_insert: app.s_auto_review_on_insert,
        auto_agent_rereview: app.s_auto_agent_rereview,
        agent_review_concurrency: app.s_agent_review_conc.clamp(1, 4) as u64,
        kimi_cli_path: {
            let path = app.s_kimi_cli_path.trim();
            if path.is_empty() {
                "kimi".into()
            } else {
                path.into()
            }
        },
        kimi_workspace_root: app.s_kimi_workspace_root.trim().to_string(),
        web_bind: app.s_web_bind.trim().to_string(),
        web_port: app.s_web_port,
        web_token: app.s_web_token.trim().to_string(),
        web_kimi_enabled: app.s_web_kimi,
        profiles,
        active_profile,
        window_width,
        window_height,
        panel_width,
    };
    if let Err(e) = new_cfg.upsert_remote_backend(
        &remote_backend_name,
        &remote_backend_url,
        &remote_backend_token,
    ) {
        dialog_err(app, e.to_string());
        return false;
    }
    if let Err(key) = preserve_active_remote_backend(active_remote_backend.as_ref(), &mut new_cfg) {
        dialog_err(app, tr(&lang, key).into());
        return false;
    }
    if let Err(e) = app.save_config(&new_cfg) {
        dialog_err(app, trf(&lang, "cfg_save_failed", &[&e.to_string()]));
        return false;
    }
    let workspace_changed = {
        let a = app.app.lock_recover();
        a.cfg.kimi_workspace_root != new_cfg.kimi_workspace_root
    };
    if workspace_changed {
        app.kimi_terminal = None;
    }
    {
        let mut a = app.app.lock_recover();
        a.cfg = new_cfg.clone();
        a.status_msg = config_status(&new_cfg);
        // 配置状态是常驻消息：推序号让在途的自动清除失效
        a.status_gen = a.status_gen.wrapping_add(1);
        a.status_msg_at = Some(Instant::now());
        // 并发上限即时生效（不影响已占用的槽位）
        a.review_slots
            .lock_recover()
            .set_capacity(review_concurrency as usize);
    }
    // 自定义评审模板落盘（exe 旁 review_prompt.md；清空 = 删除文件回到默认模板）。
    // 回填竞态：异步回填未完成时跳过（此时表单里是空占位，写盘会覆盖磁盘新模板）
    if new_cfg.backend_mode != "remote" && !app.s_prompt_loading {
        let prompt_path = pr_desk_rs::exe_dir().join("review_prompt.md");
        if app.s_review_prompt.trim().is_empty() {
            let _ = std::fs::remove_file(&prompt_path);
        } else if let Err(e) = std::fs::write(&prompt_path, &app.s_review_prompt) {
            tracing::warn!("写入 review_prompt.md 失败: {e}");
        }
    }
    // 设置页改的是顶层键（= "default" 档）：token 从空变非空时名单要多出 default
    if new_cfg.backend_mode != "remote" {
        app.profile_names = new_cfg.profile_names();
        let _ = app.cmd_tx.send(Cmd::ReloadConfig); // 热生效，不用重启
    }
    crate::worker::send_msg(Msg::Status(tr(&lang, "cfg_saved").into()));
    true
}

/// 新增自定义档案：校验名字（非空/字符合法/非保留/不重名）→ 复制 default 档配置入库 + save。
pub(crate) fn profile_add(app: &mut EguiApp) -> bool {
    let name = app.add_profile_name.trim().to_string();
    let lang = app.lang();
    let cfg = {
        let mut a = app.app.lock_recover();
        if !pr_desk_rs::config::valid_profile_name(&name) {
            drop(a);
            dialog_err(app, tr(&lang, "profile_invalid_name").into());
            return false;
        }
        if pr_desk_rs::config::is_reserved_profile_name(&name) {
            drop(a);
            dialog_err(app, trf(&lang, "profile_reserved", &[&name]));
            return false;
        }
        if a.cfg.profiles.iter().any(|p| p.name == name) {
            drop(a);
            dialog_err(app, trf(&lang, "profile_exists", &[&name]));
            return false;
        }
        // 以 default 档（顶层键）服务器配置为起点：用户通常只需改主机名
        let default = a.cfg.default_profile();
        a.cfg.profiles.push(Profile {
            name: name.clone(),
            server_url: default.server_url,
            sync_token: default.sync_token,
            api_key: default.api_key,
        });
        a.cfg.clone()
    };
    if let Err(e) = app.save_config(&cfg) {
        app.app
            .lock_recover()
            .cfg
            .profiles
            .retain(|p| p.name != name);
        dialog_err(app, trf(&lang, "cfg_save_failed", &[&e.to_string()]));
        return false;
    }
    app.profile_names = cfg.profile_names();
    app.dialog_error.clear(); // 成功：清掉之前的内联错误
    crate::worker::send_msg(Msg::Status(trf(&lang, "profile_added", &[&name])));
    true
}

/// 删除自定义档案：只允许删非保留且非当前 active 的（db 文件保留，不删数据）。
fn profile_remove(app: &mut EguiApp) {
    let name = app.settings_profile.trim().to_string();
    let lang = app.lang();
    let (cfg, backup) = {
        let mut a = app.app.lock_recover();
        let removable = !pr_desk_rs::config::is_reserved_profile_name(&name)
            && a.cfg.profiles.iter().any(|p| p.name == name)
            && a.cfg.active_profile != name;
        if !removable {
            drop(a);
            dialog_err(app, tr(&lang, "profile_remove_denied").into());
            return;
        }
        let backup = a.cfg.profiles.clone();
        a.cfg.profiles.retain(|p| p.name != name);
        (a.cfg.clone(), backup)
    };
    if let Err(e) = app.save_config(&cfg) {
        app.app.lock_recover().cfg.profiles = backup;
        dialog_err(app, trf(&lang, "cfg_save_failed", &[&e.to_string()]));
        return;
    }
    app.profile_names = cfg.profile_names();
    // 被删的正是设置页在编辑的档案：编辑目标回到 local（回填三字段）
    app.settings_profile = "local".into();
    let (s, t, ak) = {
        let a = app.app.lock_recover();
        profile_fields(&a.cfg, "local")
    };
    app.s_server = s;
    app.s_sync_token = t;
    app.s_ak = ak;
    app.dialog_error.clear();
    crate::worker::send_msg(Msg::Status(trf(&lang, "profile_removed", &[&name])));
}

/// 档案切换（设置页内编辑目标）：回填服务器三字段。
fn settings_profile_focus(app: &mut EguiApp) {
    let (server, token, ak) = {
        let a = app.app.lock_recover();
        profile_fields(&a.cfg, &app.settings_profile)
    };
    app.s_server = server;
    app.s_sync_token = token;
    app.s_ak = ak;
}

fn start_web(app: &mut EguiApp, ctx: &egui::Context) {
    if app.web_stopping() {
        return;
    }
    let lang = app.lang();
    app.dialog_error.clear();
    let local_only = {
        let a = app.app.lock_recover();
        a.cfg.backend_mode == "remote" || a.db.is_none()
    };
    if local_only {
        dialog_err(app, tr(&lang, "backend_web_remote").into());
        return;
    }
    let bind_text = app.s_web_bind.trim().to_string();
    let bind = match bind_text.parse::<std::net::IpAddr>() {
        Ok(bind) if crate::web::valid_bind(bind) => bind,
        _ => {
            dialog_err(app, tr(&lang, "web_invalid_bind").into());
            return;
        }
    };
    let port = app.s_web_port;
    if port == 0 {
        dialog_err(app, tr(&lang, "web_invalid_port").into());
        return;
    }
    let mut token = app.s_web_token.trim().to_string();
    if token.is_empty() {
        match crate::web::generate_token() {
            Ok(generated) => token = generated,
            Err(error) => {
                dialog_err(app, trf(&lang, "web_error", &[&error.to_string()]));
                return;
            }
        }
    }
    if crate::web::validate_token(&token).is_err() {
        dialog_err(app, tr(&lang, "web_token_short").into());
        return;
    }
    if let Some(server) = app.web_server.take() {
        app.stop_web_server(server, Some(ctx));
        return;
    }
    let server = match crate::web::start_embedded(
        app.app.clone(),
        app.cmd_tx.clone(),
        bind,
        port,
        token.clone(),
        app.s_web_kimi,
    ) {
        Ok(server) => server,
        Err(error) => {
            dialog_err(app, trf(&lang, "web_error", &[&error.to_string()]));
            return;
        }
    };
    let mut cfg = app.app.lock_recover().cfg.clone();
    cfg.web_bind = bind_text.clone();
    cfg.web_port = port;
    cfg.web_token = token.clone();
    cfg.web_kimi_enabled = app.s_web_kimi;
    if let Err(error) = app.save_config(&cfg) {
        app.stop_web_server(server, Some(ctx));
        dialog_err(app, trf(&lang, "cfg_save_failed", &[&error.to_string()]));
        return;
    }
    app.app.lock_recover().cfg = cfg;
    app.s_web_bind = bind_text;
    app.s_web_token = token;
    app.web_server = Some(server);
    app.dialog_error.clear();
}

fn stop_web(app: &mut EguiApp, ctx: &egui::Context) {
    app.dialog_error.clear();
    app.stop_web(ctx);
}

pub fn settings_window(app: &mut EguiApp, ctx: &egui::Context) {
    if !app.settings_open {
        return;
    }
    let lang = app.lang();
    let available = ctx.content_rect();
    let default_size = egui::vec2(available.width().min(520.0), available.height().min(560.0));
    let reset_geometry = std::mem::take(&mut app.settings_reset_geometry);
    let mut open = true;
    let mut window = egui::Window::new(tr(&lang, "settings_title"))
        .id(egui::Id::unique("settings"))
        .collapsible(false)
        .resizable(true)
        .default_size(default_size)
        .max_size(available.size())
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .open(&mut open);
    if reset_geometry {
        window = window
            .current_pos(available.center() - default_size / 2.0)
            .max_size(default_size);
    }
    window.show(ctx, |ui| {
        // 功能分 tab：数据源 / 通用 / LLM 预评审 / Web UI / 后端连接
        ui.horizontal_wrapped(|ui| {
            for (i, t) in [
                tr(&lang, "settings_tab_source"),
                tr(&lang, "settings_tab_general"),
                tr(&lang, "settings_tab_llm"),
                tr(&lang, "settings_tab_web"),
                tr(&lang, "settings_tab_backend"),
            ]
            .iter()
            .enumerate()
            {
                if ui.selectable_label(app.settings_tab == i, *t).clicked() {
                    app.settings_tab = i;
                }
            }
        });
        ui.separator();
        egui::ScrollArea::vertical()
            .id_salt("settings-scroll")
            .auto_shrink([false, true])
            .show(ui, |ui| match app.settings_tab {
                0 => tab_source(app, ui, &lang),
                1 => tab_general(app, ui, &lang),
                2 => tab_llm(app, ui, &lang),
                3 => tab_web(app, ui, &lang),
                _ => tab_backend(app, ui, ctx, &lang),
            });
        // 弹窗内联错误行
        if !app.dialog_error.is_empty() {
            ui.colored_label(egui::Color32::from_rgb(209, 36, 47), &app.dialog_error);
        }
        ui.horizontal(|ui| {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.button(tr(&lang, "save")).clicked() {
                    app.dialog_error.clear();
                    if save_settings(app) {
                        app.settings_open = false;
                    }
                }
                if ui.button(tr(&lang, "cancel")).clicked() {
                    app.settings_open = false;
                }
            });
        });
    });
    if !open {
        app.settings_open = false;
    }
}

fn default_import_profile_name(source: &Path) -> String {
    let stem = source
        .file_stem()
        .map(|s| s.to_string_lossy())
        .unwrap_or_default();
    let mut cleaned = String::new();
    let mut invalid = false;
    for ch in stem.chars().flat_map(char::to_lowercase) {
        if ch.is_ascii_lowercase() || ch.is_ascii_digit() || matches!(ch, '_' | '-') {
            cleaned.push(ch);
            invalid = false;
        } else if !cleaned.is_empty() && !invalid {
            cleaned.push('-');
            invalid = true;
        }
    }
    while cleaned.ends_with('-') {
        cleaned.pop();
    }
    if cleaned.is_empty() {
        return "import-db".into();
    }
    let mut name = format!("import-{cleaned}");
    name.truncate(64);
    while name.ends_with('-') {
        name.pop();
    }
    name
}

fn fill_backend_form(app: &mut EguiApp, backend: Option<pr_desk_rs::config::RemoteBackend>) {
    if let Some(backend) = backend {
        app.s_backend_name = backend.name;
        app.s_backend_url = backend.url;
        app.s_backend_token = backend.token;
    } else {
        app.s_backend_name.clear();
        app.s_backend_url.clear();
        app.s_backend_token.clear();
    }
}

fn select_backend_connection(app: &mut EguiApp, name: &str) {
    let mut cfg = app.app.lock_recover().cfg.clone();
    if cfg.select_remote_backend(name).is_ok() {
        fill_backend_form(
            app,
            Some(pr_desk_rs::config::RemoteBackend {
                name: cfg.remote_backend_name,
                url: cfg.remote_backend_url,
                token: cfg.remote_backend_token,
            }),
        );
        app.dialog_error.clear();
    }
}

fn save_backend_connection(app: &mut EguiApp) {
    let lang = app.lang();
    let name = app.s_backend_name.trim().to_string();
    let url = app.s_backend_url.trim().to_string();
    let token = app.s_backend_token.trim().to_string();
    if !pr_desk_rs::config::valid_profile_name(&name) {
        let key = if name.is_empty() {
            "backend_name_required"
        } else {
            "backend_name_invalid"
        };
        dialog_err(app, tr(&lang, key).into());
        return;
    }
    let mut cfg = app.app.lock_recover().cfg.clone();
    let active_remote_backend =
        app.remote_backend_active_name
            .as_ref()
            .map(|name| pr_desk_rs::config::RemoteBackend {
                name: name.clone(),
                url: cfg.remote_backend_url.clone(),
                token: cfg.remote_backend_token.clone(),
            });
    if let Err(error) = cfg.upsert_remote_backend(&name, &url, &token) {
        dialog_err(app, error.to_string());
        return;
    }
    if let Err(key) = preserve_active_remote_backend(active_remote_backend.as_ref(), &mut cfg) {
        dialog_err(app, tr(&lang, key).into());
        return;
    }
    if let Err(error) = app.save_config(&cfg) {
        dialog_err(app, trf(&lang, "cfg_save_failed", &[&error.to_string()]));
        return;
    }
    app.app.lock_recover().cfg = cfg;
    fill_backend_form(
        app,
        Some(pr_desk_rs::config::RemoteBackend {
            name: name.clone(),
            url,
            token,
        }),
    );
    app.dialog_error.clear();
    crate::worker::send_msg(Msg::Status(trf(
        &lang,
        "backend_connection_saved",
        &[&name],
    )));
}

fn next_backend_after_removal(
    backends: &[pr_desk_rs::config::RemoteBackend],
    removed_index: usize,
) -> Option<pr_desk_rs::config::RemoteBackend> {
    (!backends.is_empty()).then(|| backends[removed_index.min(backends.len() - 1)].clone())
}

fn backend_connection_in_use(active_name: Option<&str>, name: &str) -> bool {
    active_name == Some(name)
}

fn remove_backend_connection(app: &mut EguiApp) {
    let lang = app.lang();
    let name = app.s_backend_name.trim().to_string();
    let mut cfg = app.app.lock_recover().cfg.clone();
    let Some(removed_index) = cfg
        .remote_backends
        .iter()
        .position(|backend| backend.name == name)
    else {
        return;
    };
    let selected_was_current = cfg.remote_backend_name == name;
    if backend_connection_in_use(app.remote_backend_active_name.as_deref(), &name) {
        dialog_err(app, tr(&lang, "backend_delete_active").into());
        return;
    }
    if let Err(error) = cfg.remove_remote_backend(&name) {
        dialog_err(app, error.to_string());
        return;
    }
    let next = if selected_was_current {
        (!cfg.remote_backend_name.is_empty()).then(|| pr_desk_rs::config::RemoteBackend {
            name: cfg.remote_backend_name.clone(),
            url: cfg.remote_backend_url.clone(),
            token: cfg.remote_backend_token.clone(),
        })
    } else {
        next_backend_after_removal(&cfg.remote_backends, removed_index)
    };
    if let Err(error) = app.save_config(&cfg) {
        dialog_err(app, trf(&lang, "cfg_save_failed", &[&error.to_string()]));
        return;
    }
    app.app.lock_recover().cfg = cfg;
    fill_backend_form(app, next);
    app.del_confirm = None;
    app.dialog_error.clear();
    crate::worker::send_msg(Msg::Status(trf(&lang, "backend_removed", &[&name])));
}

fn tab_backend(app: &mut EguiApp, ui: &mut egui::Ui, ctx: &egui::Context, lang: &str) {
    ui.heading(tr(lang, "backend_title"));
    ui.weak(tr(lang, "backend_hint"));
    let (remote, connected, backends) = {
        let a = app.app.lock_recover();
        (
            a.cfg.backend_mode == "remote",
            a.remote_connected,
            a.cfg.remote_backends.clone(),
        )
    };
    ui.horizontal_wrapped(|ui| {
        ui.strong(tr(
            lang,
            if !remote {
                "backend_local"
            } else if connected {
                "backend_connected"
            } else {
                "backend_reconnecting"
            },
        ));
        if remote {
            ui.label(app.app.lock_recover().cfg.remote_backend_url.clone());
        }
    });
    let connecting = app.remote_connection_in_progress();
    ui.add_enabled_ui(!connecting, |ui| {
        field(ui, tr(lang, "backend_saved_servers"), |ui| {
            egui::ComboBox::from_id_salt("saved-remote-backends")
                .selected_text(app.s_backend_name.clone())
                .show_ui(ui, |ui| {
                    for backend in &backends {
                        if ui
                            .selectable_label(app.s_backend_name == backend.name, &backend.name)
                            .clicked()
                        {
                            select_backend_connection(app, &backend.name);
                        }
                    }
                });
        });
        field(ui, tr(lang, "backend_name"), |ui| {
            ui.add(
                egui::TextEdit::singleline(&mut app.s_backend_name)
                    .hint_text(tr(lang, "backend_name_hint"))
                    .desired_width(f32::INFINITY),
            );
        });
        field(ui, tr(lang, "backend_url"), |ui| {
            ui.add(
                egui::TextEdit::singleline(&mut app.s_backend_url)
                    .hint_text("https://backend.example.test")
                    .desired_width(f32::INFINITY),
            );
        });
        field(ui, tr(lang, "backend_token"), |ui| {
            ui.add(
                egui::TextEdit::singleline(&mut app.s_backend_token)
                    .password(true)
                    .hint_text(tr(lang, "backend_token_hint"))
                    .desired_width(f32::INFINITY),
            );
        });
    });
    ui.horizontal_wrapped(|ui| {
        if ui
            .add_enabled(
                !connecting,
                egui::Button::new(tr(lang, "backend_save_connection")),
            )
            .clicked()
        {
            save_backend_connection(app);
        }
        let name = app.s_backend_name.trim().to_string();
        let saved = backends.iter().any(|backend| backend.name == name);
        let confirm_key = format!("backend:{name}");
        let confirming = matches!(&app.del_confirm, Some((key, at)) if *key == confirm_key && at.elapsed().as_secs() < 3);
        let label = if confirming {
            tr(lang, "backend_delete_confirm")
        } else {
            tr(lang, "backend_delete")
        };
        if ui
            .add_enabled(saved && !connecting, egui::Button::new(label))
            .clicked()
        {
            if confirming {
                remove_backend_connection(app);
            } else {
                app.del_confirm = Some((confirm_key, Instant::now()));
            }
        }
        if confirming {
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_millis(500));
        }
    });
    ui.weak(tr(lang, "backend_save_connection_hint"));
    if connecting {
        ui.horizontal(|ui| {
            ui.spinner();
            ui.label(tr(lang, "backend_connecting"));
        });
    }
    ui.horizontal_wrapped(|ui| {
        if ui
            .add_enabled(
                !connecting,
                egui::Button::new(tr(
                    lang,
                    if remote {
                        "backend_retry"
                    } else {
                        "backend_connect"
                    },
                )),
            )
            .clicked()
        {
            app.connect_remote(ctx);
        }
        if (remote || connecting) && ui.button(tr(lang, "backend_disconnect")).clicked() {
            app.disconnect_remote(ctx);
        }
    });
    ui.weak(tr(lang, "backend_switch_hint"));
    ui.weak(tr(lang, "backend_remote_boundary"));
}

fn tab_source(app: &mut EguiApp, ui: &mut egui::Ui, lang: &str) {
    if app.app.lock_recover().cfg.backend_mode == "remote" {
        ui.weak(tr(lang, "backend_source_remote"));
        return;
    }
    // ── 档案选择行：服务器地址 / sync_token / AstrBot Key 三字段按档案独立保存 ──
    ui.horizontal(|ui| {
        ui.label(tr(lang, "settings_profile_label"));
        let cur = app.settings_profile.clone();
        let label = if cur == "local" { tr(lang, "source_local").to_string() } else { cur.clone() };
        egui::ComboBox::from_id_salt("settings-profile")
            .selected_text(label)
            .show_ui(ui, |ui| {
                for p in app.profile_names.clone() {
                    let text = if p == "local" { tr(lang, "source_local").to_string() } else { p.clone() };
                    if ui.selectable_label(app.settings_profile == p, text).clicked() {
                        app.settings_profile = p;
                        settings_profile_focus(app);
                    }
                }
            });
        // 「+」新档案：内联输入框，Enter 确认
        if app.adding_profile {
            let resp = ui.add(egui::TextEdit::singleline(&mut app.add_profile_name)
                .hint_text(tr(lang, "profile_add_hint"))
                .desired_width(140.0));
            if resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter))
                || ui.input(|i| i.key_pressed(egui::Key::Enter)) && resp.has_focus()
            {
                if !app.add_profile_name.trim().is_empty() {
                    let name = app.add_profile_name.trim().to_string();
                    if profile_add(app) {
                        app.settings_profile = name;
                        settings_profile_focus(app);
                    }
                }
                app.add_profile_name.clear();
                app.adding_profile = false;
            }
            if ui.button("✕").clicked() {
                app.adding_profile = false;
            }
        } else {
            if ui.button("＋").on_hover_text(tr(lang, "profile_add_tooltip")).clicked() {
                app.adding_profile = true;
            }
            // 删除当前档案（local 不可删）。两步确认：第一次点进入确认态（3s 超时还原）
            if app.settings_profile != "local" {
                let confirming = matches!(&app.del_confirm, Some((n, t)) if *n == app.settings_profile && t.elapsed().as_secs() < 3);
                let btn = ui
                    .button(RichText::new("×").color(if confirming {
                        egui::Color32::from_rgb(209, 36, 47)
                    } else {
                        ui.visuals().weak_text_color()
                    }))
                    .on_hover_text(if confirming {
                        tr(lang, "profile_delete_confirm")
                    } else {
                        tr(lang, "profile_delete_tooltip")
                    });
                if btn.clicked() {
                    if confirming {
                        app.del_confirm = None;
                        profile_remove(app);
                    } else {
                        app.del_confirm = Some((app.settings_profile.clone(), Instant::now()));
                    }
                }
                if confirming {
                    ui.ctx().request_repaint_after(std::time::Duration::from_millis(500));
                }
            }
        }
    });
    let editing_local = app.settings_profile == "local";
    ui.add_enabled_ui(!editing_local, |ui| {
        field(ui, tr(lang, "settings_server_url"), |ui| {
            ui.add(
                egui::TextEdit::singleline(&mut app.s_server)
                    .hint_text(tr(lang, "settings_server_placeholder"))
                    .desired_width(f32::INFINITY),
            );
        });
        field(ui, tr(lang, "settings_sync_token"), |ui| {
            ui.add(
                egui::TextEdit::singleline(&mut app.s_sync_token)
                    .password(true)
                    .hint_text(tr(lang, "settings_sync_token_placeholder"))
                    .desired_width(f32::INFINITY),
            );
        });
        field(ui, tr(lang, "settings_astrbot_key"), |ui| {
            ui.add(
                egui::TextEdit::singleline(&mut app.s_ak)
                    .password(true)
                    .hint_text(tr(lang, "settings_astrbot_key_placeholder"))
                    .desired_width(f32::INFINITY),
            );
        });
    });
    if editing_local {
        ui.weak(tr(lang, "source_local_hint"));
    }
    database_management(app, ui, lang);
}

fn database_management(app: &mut EguiApp, ui: &mut egui::Ui, lang: &str) {
    ui.separator();
    ui.heading(tr(lang, "db_management"));
    ui.weak(tr(lang, "db_management_hint"));
    ui.horizontal_wrapped(|ui| {
        if ui
            .add_enabled(!app.database_busy, egui::Button::new(tr(lang, "db_export")))
            .clicked()
        {
            let active = app.app.lock_recover().cfg.active_profile.clone();
            let timestamp = chrono::Local::now().format("%Y%m%d-%H%M%S");
            let filename = format!("pr-desk-{active}-{timestamp}.db");
            let destination = rfd::FileDialog::new()
                .add_filter(tr(lang, "db_file_filter"), &["db", "sqlite", "sqlite3"])
                .set_file_name(filename)
                .save_file();
            if let Some(destination) = destination {
                app.export_database_to(destination);
            }
        }
        if app.database_busy {
            ui.add(egui::Spinner::new());
            ui.weak(tr(lang, "db_busy"));
        }
    });
    ui.horizontal_wrapped(|ui| {
        if ui
            .add_enabled(
                !app.database_busy,
                egui::Button::new(tr(lang, "db_import_pick")),
            )
            .clicked()
        {
            let source = rfd::FileDialog::new()
                .add_filter(tr(lang, "db_file_filter"), &["db", "sqlite", "sqlite3"])
                .pick_file();
            if let Some(source) = source {
                app.import_profile_name = default_import_profile_name(&source);
                app.import_database_source = Some(source);
                app.dialog_error.clear();
            }
        }
        ui.label(tr(lang, "db_import_name"));
        ui.add_enabled(
            !app.database_busy && app.import_database_source.is_some(),
            egui::TextEdit::singleline(&mut app.import_profile_name)
                .hint_text(tr(lang, "db_import_name"))
                .desired_width(160.0),
        );
        if ui
            .add_enabled(
                !app.database_busy && app.import_database_source.is_some(),
                egui::Button::new(tr(lang, "db_import")),
            )
            .clicked()
            && let Some(source) = app.import_database_source.clone()
        {
            app.import_database_from(source, app.import_profile_name.clone());
        }
    });
    if let Some(source) = &app.import_database_source {
        ui.add(egui::Label::new(source.to_string_lossy()).wrap());
    }
    if let Some(path) = app.last_database_export.clone() {
        ui.add_space(4.0);
        ui.label(tr(lang, "db_last_export"));
        ui.add(egui::Label::new(path.to_string_lossy()).wrap());
        if ui.button(tr(lang, "db_open_parent")).clicked()
            && let Some(parent) = path.parent()
            && let Err(e) = open::that(parent)
        {
            let msg = trf(lang, "db_open_dir_failed", &[&e.to_string()]);
            app.dialog_error = msg.clone();
            crate::worker::send_msg(Msg::Status(msg));
        }
    }
}

fn tab_general(app: &mut EguiApp, ui: &mut egui::Ui, lang: &str) {
    let local_backend = app.app.lock_recover().cfg.backend_mode != "remote";
    if !local_backend {
        ui.weak(tr(lang, "backend_general_remote"));
    }
    if local_backend {
        let gh_label = if app.gh_token_from_env {
            tr(lang, "settings_gh_token_env")
        } else {
            "GitHub token"
        };
        field(ui, gh_label, |ui| {
            ui.add(
                egui::TextEdit::singleline(&mut app.s_gh_token)
                    .password(true)
                    .hint_text(if app.gh_token_from_env {
                        tr(lang, "settings_gh_token_placeholder_env")
                    } else {
                        tr(lang, "settings_gh_token_placeholder")
                    })
                    .desired_width(f32::INFINITY),
            );
        });
        field(ui, tr(lang, "settings_proxy"), |ui| {
            ui.add(
                egui::TextEdit::singleline(&mut app.s_proxy)
                    .hint_text("http://127.0.0.1:7890")
                    .desired_width(f32::INFINITY),
            );
        });
        ui.weak(tr(lang, "settings_proxy_hint"));
        field(ui, tr(lang, "settings_repos"), |ui| {
            ui.add(
                egui::TextEdit::multiline(&mut app.s_repos)
                    .hint_text("owner/repo")
                    .desired_rows(4)
                    .desired_width(f32::INFINITY),
            );
        });
        field(ui, tr(lang, "settings_poll_interval"), |ui| {
            ui.add(
                egui::DragValue::new(&mut app.s_poll)
                    .range(POLL_INTERVAL_MIN as i64..=POLL_INTERVAL_MAX as i64),
            );
        });
    }
    // 主题：四种风格；切换即时生效并持久化
    field(ui, tr(lang, "settings_theme"), |ui| {
        ui.horizontal_wrapped(|ui| {
            let cur = app.app.lock_recover().cfg.theme.clone();
            for name in crate::theme::THEMES {
                if ui
                    .selectable_label(cur == name, tr(lang, crate::theme::label_key(name)))
                    .clicked()
                {
                    app.theme_changed(ui.ctx(), name);
                }
            }
        });
    });
    field(ui, tr(lang, "settings_glass_wallpaper"), |ui| {
        let row_size = egui::vec2(ui.available_width(), ui.spacing().interact_size.y);
        ui.allocate_ui_with_layout(
            row_size,
            egui::Layout::right_to_left(egui::Align::Center),
            |ui| {
                if ui.button(tr(lang, "settings_wallpaper_clear")).clicked() {
                    app.s_glass_wallpaper_path.clear();
                }
                if ui.button(tr(lang, "settings_browse")).clicked()
                    && let Some(path) = rfd::FileDialog::new()
                        .add_filter(
                            tr(lang, "settings_wallpaper_filter"),
                            &["png", "jpg", "jpeg"],
                        )
                        .pick_file()
                {
                    app.s_glass_wallpaper_path = path.to_string_lossy().into_owned();
                }
                ui.add(
                    egui::TextEdit::singleline(&mut app.s_glass_wallpaper_path)
                        .hint_text("wallpapers/background.png")
                        .desired_width(f32::INFINITY),
                );
            },
        );
    });
    field(ui, tr(lang, "settings_wallpaper_opacity"), |ui| {
        ui.add(egui::Slider::new(
            &mut app.s_glass_wallpaper_opacity,
            0.0..=1.0,
        ));
    });
    ui.weak(tr(lang, "settings_wallpaper_hint"));
    // 语言：分段控件；切换即时生效并持久化
    field(ui, tr(lang, "settings_language"), |ui| {
        ui.horizontal(|ui| {
            let cur = app.lang();
            if ui
                .selectable_label(cur != "en", tr(lang, "lang_name_zh"))
                .clicked()
            {
                app.language_changed("zh");
            }
            if ui
                .selectable_label(cur == "en", tr(lang, "lang_name_en"))
                .clicked()
            {
                app.language_changed("en");
            }
        });
    });
    // 字号三档（小/标准/大）
    field(ui, tr(lang, "settings_font_size"), |ui| {
        ui.horizontal(|ui| {
            let cur = app.app.lock_recover().cfg.font_scale;
            for (v, label) in [
                (0.9, tr(lang, "font_size_small")),
                (1.0, tr(lang, "font_size_normal")),
                (1.15, tr(lang, "font_size_large")),
            ] {
                if ui.selectable_label((cur - v).abs() < 0.01, label).clicked() {
                    app.font_scale_changed(ui.ctx(), v);
                }
            }
        });
    });
    application_update(app, ui, lang);
}

fn application_update(app: &mut EguiApp, ui: &mut egui::Ui, lang: &str) {
    ui.separator();
    ui.heading(tr(lang, "update_title"));
    let build_detail = app.update_build.commit.as_deref().map_or_else(
        || tr(lang, "update_development_build").to_string(),
        |commit| commit.chars().take(7).collect(),
    );
    ui.label(trf(
        lang,
        "update_current_version",
        &[&format!("v{} · {build_detail}", app.update_build.version)],
    ));

    let busy = app.update_checking || app.update_preparing;
    ui.horizontal_wrapped(|ui| {
        if ui
            .add_enabled(
                !busy && app.update_prepared.is_none(),
                egui::Button::new(tr(lang, "update_check")),
            )
            .clicked()
        {
            app.check_for_update(false);
        }
        if app.update_checking {
            ui.add(egui::Spinner::new());
            ui.weak(tr(lang, "update_checking"));
        } else if app.update_preparing {
            ui.add(egui::Spinner::new());
            ui.weak(tr(lang, "update_preparing"));
        }
    });

    match app.update_status.clone() {
        Some(pr_desk_rs::update::UpdateStatus::UpToDate) => {
            ui.weak(tr(lang, "update_up_to_date"));
        }
        Some(pr_desk_rs::update::UpdateStatus::Available(update)) => {
            let commit = update.commit.chars().take(7).collect::<String>();
            ui.horizontal_wrapped(|ui| {
                ui.label(trf(lang, "update_available", &[&commit]));
                ui.hyperlink_to(tr(lang, "update_release"), &update.release_url);
            });
            if app.update_prepared.is_some() {
                ui.weak(tr(lang, "update_ready"));
                if ui
                    .add_enabled(!busy, egui::Button::new(tr(lang, "update_restart")))
                    .clicked()
                {
                    app.restart_to_update(ui.ctx());
                }
            } else if ui
                .add_enabled(
                    !busy,
                    egui::Button::new(tr(lang, "update_download_install")),
                )
                .clicked()
            {
                app.prepare_update();
            }
        }
        None => {}
    }
    if !app.update_error.is_empty() {
        ui.add(
            egui::Label::new(
                RichText::new(&app.update_error).color(egui::Color32::from_rgb(209, 36, 47)),
            )
            .wrap(),
        );
    }
}

fn tab_llm(app: &mut EguiApp, ui: &mut egui::Ui, lang: &str) {
    if app.app.lock_recover().cfg.backend_mode == "remote" {
        ui.weak(tr(lang, "backend_llm_remote"));
        return;
    }
    field(ui, tr(lang, "settings_llm_base"), |ui| {
        ui.add(
            egui::TextEdit::singleline(&mut app.s_llm_base)
                .hint_text("https://api.openai.com/v1")
                .desired_width(f32::INFINITY),
        );
    });
    field(ui, tr(lang, "settings_llm_key"), |ui| {
        ui.add(
            egui::TextEdit::singleline(&mut app.s_llm_key)
                .password(true)
                .hint_text("sk-...")
                .desired_width(f32::INFINITY),
        );
    });
    field(ui, tr(lang, "settings_model_name"), |ui| {
        ui.horizontal(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut app.s_llm_model)
                    .hint_text("gpt-4o-mini")
                    .desired_width(200.0),
            );
            // 「获取」：用弹窗里正在编辑的 base/key 拉取（无需先保存）
            if ui.button(tr(lang, "settings_fetch_models")).clicked() {
                let base = normalize_llm_base_url(&app.s_llm_base);
                let key = app.s_llm_key.clone();
                let _ = app.cmd_tx.send(Cmd::FetchModels { base, key });
            }
        });
    });
    // 拉取成功后的模型选择列表（标题行可折叠；选中即填入输入框）
    if !app.model_list.is_empty() {
        let title = format!(
            "{}{}{}",
            tr(lang, "settings_model_list_pre"),
            app.model_list.len(),
            tr(lang, "settings_model_list_post")
        );
        egui::CollapsingHeader::new(title)
            .id_salt("model-list")
            .default_open(app.model_list_open)
            .show(ui, |ui| {
                app.model_list_open = true;
                for m in app.model_list.clone() {
                    if ui.selectable_label(app.s_llm_model == m, &m).clicked() {
                        app.s_llm_model = m;
                    }
                }
            });
    }
    field(ui, tr(lang, "settings_ocr_path"), |ui| {
        ui.add(
            egui::TextEdit::singleline(&mut app.s_ocr_path)
                .hint_text("ocr")
                .desired_width(f32::INFINITY),
        );
    });
    field(ui, tr(lang, "settings_review_concurrency"), |ui| {
        ui.horizontal(|ui| {
            ui.add(egui::DragValue::new(&mut app.s_review_conc).range(1..=16));
            ui.weak(tr(lang, "settings_concurrency_hint"));
        });
    });
    ui.checkbox(
        &mut app.s_auto_review_on_insert,
        tr(lang, "settings_auto_review_on_insert"),
    );
    ui.weak(tr(lang, "settings_auto_review_on_insert_hint"));
    field(ui, tr(lang, "settings_agent_review_concurrency"), |ui| {
        ui.horizontal(|ui| {
            ui.add(egui::DragValue::new(&mut app.s_agent_review_conc).range(1..=4));
            ui.weak(tr(lang, "settings_agent_concurrency_hint"));
        });
    });
    ui.checkbox(
        &mut app.s_auto_agent_rereview,
        tr(lang, "settings_auto_agent_rereview"),
    );
    ui.weak(tr(lang, "settings_auto_agent_rereview_hint"));
    field(ui, tr(lang, "settings_kimi_cli_path"), |ui| {
        ui.add(
            egui::TextEdit::singleline(&mut app.s_kimi_cli_path)
                .hint_text("kimi")
                .desired_width(f32::INFINITY),
        );
    });
    ui.weak(tr(lang, "settings_kimi_cli_hint"));
    field(ui, tr(lang, "settings_kimi_workspace_root"), |ui| {
        let row_size = egui::vec2(ui.available_width(), ui.spacing().interact_size.y);
        ui.allocate_ui_with_layout(
            row_size,
            egui::Layout::right_to_left(egui::Align::Center),
            |ui| {
                if ui.button(tr(lang, "settings_browse")).clicked()
                    && let Some(path) = rfd::FileDialog::new().pick_folder()
                {
                    app.s_kimi_workspace_root = path.to_string_lossy().into_owned();
                }
                ui.add(
                    egui::TextEdit::singleline(&mut app.s_kimi_workspace_root)
                        .hint_text(tr(lang, "settings_kimi_workspace_default"))
                        .desired_width(f32::INFINITY),
                );
            },
        );
    });
    ui.weak(tr(lang, "settings_kimi_workspace_hint"));
    ui.add_space(6.0);
    field(ui, tr(lang, "settings_review_prompt"), |ui| {
        ui.add_enabled(
            !app.s_prompt_loading,
            egui::TextEdit::multiline(&mut app.s_review_prompt)
                .hint_text(tr(lang, "settings_review_prompt_hint"))
                .desired_rows(6)
                .desired_width(f32::INFINITY),
        );
    });
}

fn tab_web(app: &mut EguiApp, ui: &mut egui::Ui, lang: &str) {
    if app.app.lock_recover().cfg.backend_mode == "remote" {
        ui.weak(tr(lang, "backend_web_remote"));
        return;
    }
    let running = app
        .web_server
        .as_ref()
        .is_some_and(|server| server.is_running());
    let stopping = app.web_stopping();
    let url = app.web_server.as_ref().map(|server| server.url());
    let runtime_error = app.web_server.as_ref().and_then(|server| server.error());
    ui.weak(tr(lang, "web_hint"));
    ui.horizontal(|ui| {
        if stopping {
            ui.spinner();
            ui.strong(if lang == "zh" {
                "正在停止"
            } else {
                "Stopping"
            });
        } else {
            ui.strong(tr(
                lang,
                if running {
                    "web_running"
                } else {
                    "web_stopped"
                },
            ));
        }
        if running && let Some(url) = url {
            ui.hyperlink(url);
        }
    });
    if let Some(error) = runtime_error {
        ui.colored_label(egui::Color32::from_rgb(209, 36, 47), error);
    }
    ui.add_enabled_ui(!running && !stopping, |ui| {
        field(ui, tr(lang, "web_bind"), |ui| {
            ui.add(
                egui::TextEdit::singleline(&mut app.s_web_bind)
                    .hint_text("127.0.0.1")
                    .desired_width(f32::INFINITY),
            );
        });
        field(ui, tr(lang, "web_port"), |ui| {
            ui.add(egui::DragValue::new(&mut app.s_web_port).range(1..=65535));
        });
    });
    field(ui, tr(lang, "web_token"), |ui| {
        let row_size = egui::vec2(ui.available_width(), ui.spacing().interact_size.y);
        ui.allocate_ui_with_layout(
            row_size,
            egui::Layout::right_to_left(egui::Align::Center),
            |ui| {
                if ui
                    .add_enabled(
                        !app.s_web_token.is_empty(),
                        egui::Button::new(tr(lang, "web_copy")),
                    )
                    .clicked()
                {
                    ui.ctx().copy_text(app.s_web_token.clone());
                }
                ui.add_enabled(
                    !running && !stopping,
                    egui::TextEdit::singleline(&mut app.s_web_token)
                        .password(true)
                        .hint_text(tr(lang, "web_token_placeholder"))
                        .desired_width(f32::INFINITY),
                );
            },
        );
    });
    ui.weak(tr(lang, "web_token_hint"));
    ui.add_enabled_ui(!running && !stopping, |ui| {
        ui.checkbox(&mut app.s_web_kimi, tr(lang, "web_enable_kimi"));
    });
    ui.weak(tr(lang, "web_kimi_warning"));
    ui.add_space(6.0);
    if ui
        .add_enabled(
            !stopping,
            egui::Button::new(tr(lang, if running { "web_stop" } else { "web_start" })),
        )
        .clicked()
    {
        if running {
            stop_web(app, ui.ctx());
        } else {
            start_web(app, ui.ctx());
        }
    }
}

fn field(ui: &mut egui::Ui, label: &str, add: impl FnOnce(&mut egui::Ui)) {
    ui.label(label);
    add(ui);
    ui.add_space(6.0);
}

/// 首启引导：未配置时盖住主区，引导打开设置；「稍后再说」仅本次会话不再弹。
pub fn onboarding_window(app: &mut EguiApp, ctx: &egui::Context) {
    let onboarding = {
        let a = app.app.lock_recover();
        a.cfg.backend_mode != "remote" && a.cfg.is_unconfigured()
    };
    if !onboarding || app.settings_open || app.onboarding_dismissed {
        return;
    }
    let lang = app.lang();
    egui::Window::new(tr(&lang, "welcome_title"))
        .id(egui::Id::unique("onboarding"))
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .show(ctx, |ui| {
            ui.label(tr(&lang, "welcome_hint"));
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if ui.button(tr(&lang, "welcome_later")).clicked() {
                    app.onboarding_dismissed = true;
                }
                if ui.button(tr(&lang, "welcome_open_settings")).clicked() {
                    open_settings(app);
                }
            });
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn backend(name: &str) -> pr_desk_rs::config::RemoteBackend {
        pr_desk_rs::config::RemoteBackend {
            name: name.into(),
            url: "https://backend.example.test".into(),
            token: String::new(),
        }
    }

    #[test]
    fn backend_removal_selects_neighbor_or_clears_form() {
        let remaining = vec![backend("alpha"), backend("gamma")];
        assert_eq!(
            next_backend_after_removal(&remaining, 1).map(|backend| backend.name),
            Some("gamma".into())
        );

        let remaining = vec![backend("alpha"), backend("beta")];
        assert_eq!(
            next_backend_after_removal(&remaining, 2).map(|backend| backend.name),
            Some("beta".into())
        );
        assert_eq!(next_backend_after_removal(&[], 0), None);
    }

    #[test]
    fn backend_removal_tracks_active_session_not_saved_selection() {
        assert!(backend_connection_in_use(Some("alpha"), "alpha"));
        assert!(!backend_connection_in_use(Some("alpha"), "beta"));
        assert!(!backend_connection_in_use(None, "alpha"));
    }

    #[test]
    fn saving_other_backend_preserves_active_remote_mirror() {
        let active = pr_desk_rs::config::RemoteBackend {
            name: "alpha".into(),
            url: "https://alpha.example.test".into(),
            token: "alpha-token".into(),
        };
        let mut candidate = pr_desk_rs::config::Config::default();
        candidate.remote_backends.push(active.clone());
        candidate.select_remote_backend("alpha").unwrap();
        candidate
            .upsert_remote_backend("beta", "https://beta.example.test", "beta-token")
            .unwrap();

        preserve_active_remote_backend(Some(&active), &mut candidate).unwrap();

        assert_eq!(candidate.remote_backend_name, active.name);
        assert_eq!(candidate.remote_backend_url, active.url);
        assert_eq!(candidate.remote_backend_token, active.token);
        assert_eq!(candidate.remote_backends[0], active);
        assert_eq!(
            candidate.remote_backends[1],
            pr_desk_rs::config::RemoteBackend {
                name: "beta".into(),
                url: "https://beta.example.test".into(),
                token: "beta-token".into(),
            }
        );
    }

    #[test]
    fn saving_modified_active_backend_requires_retry() {
        let active = pr_desk_rs::config::RemoteBackend {
            name: "alpha".into(),
            url: "https://alpha.example.test".into(),
            token: "alpha-token".into(),
        };
        for (url, token) in [
            ("https://changed.example.test", "alpha-token"),
            ("https://alpha.example.test", "changed-token"),
        ] {
            let mut candidate = pr_desk_rs::config::Config::default();
            candidate
                .upsert_remote_backend(&active.name, url, token)
                .unwrap();

            assert_eq!(
                preserve_active_remote_backend(Some(&active), &mut candidate),
                Err("backend_active_save_requires_retry")
            );
            assert_eq!(candidate.remote_backend_url, url);
            assert_eq!(candidate.remote_backend_token, token);
        }
    }

    #[test]
    fn saving_backend_without_active_remote_keeps_candidate_mirror() {
        let mut candidate = pr_desk_rs::config::Config::default();
        candidate
            .upsert_remote_backend("alpha", "https://alpha.example.test", "alpha-token")
            .unwrap();

        preserve_active_remote_backend(None, &mut candidate).unwrap();

        assert_eq!(candidate.remote_backend_name, "alpha");
        assert_eq!(candidate.remote_backend_url, "https://alpha.example.test");
        assert_eq!(candidate.remote_backend_token, "alpha-token");
    }
}
