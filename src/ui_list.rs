//! 顶栏 / 状态栏 / 多选操作条 / PR 列表视图（分组 + 排序 + 多选 + hover 快捷 + 右键菜单）。
//! 列布局：每列内容裁剪到自己列宽（clip + 省略号），表头分隔线可拖拽调宽。

use std::time::Instant;

use egui::{Align2, Color32, FontId, RichText, Ui};

use pr_desk_rs::i18n::{tr, trf};

use crate::state::*;
use crate::{EguiApp, ui_detail, worker};

pub fn search_id() -> egui::Id {
    egui::Id::unique("search-box")
}

fn high_score_label() -> String {
    format!("★≥{:.0}", pr_desk_rs::reviewer::HIGH_QUALITY_THRESHOLD)
}

fn high_score_tooltip(lang: &str) -> String {
    let threshold = format!("{:.1}", pr_desk_rs::reviewer::HIGH_QUALITY_THRESHOLD);
    trf(lang, "high_score_tooltip", &[&threshold])
}

// ── 顶栏 ──

pub fn top_bar(app: &mut EguiApp, ui: &mut Ui) {
    egui::Panel::top("top_bar").show(ui, |ui| {
        ui.horizontal(|ui| {
            let (lang, refreshing, syncing, assigned_syncing) = {
                let a = app.app.lock_recover();
                (
                    a.cfg.language.clone(),
                    a.gh_refreshing,
                    a.sync_inflight,
                    a.assigned_sync_inflight,
                )
            };
            // 刷新：连点去重——一轮刷新在途时忽略后续点击（避免排队跑 N 轮全量拉取）
            if ui
                .button(tr(&lang, "tb_refresh"))
                .on_hover_text(tr(&lang, "refresh_tooltip"))
                .clicked()
            {
                let send = {
                    let mut a = app.app.lock_recover();
                    if a.gh_refreshing {
                        false
                    } else {
                        a.gh_refreshing = true;
                        true
                    }
                };
                if send {
                    app.last_poll = Instant::now();
                    let _ = app.cmd_tx.send(Cmd::RefreshGithub);
                }
            }
            if refreshing {
                ui.add(egui::Spinner::new());
            }
            if ui
                .button(tr(&lang, "tb_sync_assigned"))
                .on_hover_text(tr(&lang, "sync_assigned_tooltip"))
                .clicked()
            {
                let send = {
                    let mut a = app.app.lock_recover();
                    if a.assigned_sync_inflight {
                        false
                    } else {
                        a.assigned_sync_inflight = true;
                        true
                    }
                };
                if send {
                    let _ = app.cmd_tx.send(Cmd::SyncAssigned);
                }
            }
            if assigned_syncing {
                ui.add(egui::Spinner::new());
            }
            // 同步：同刷新（连点去重）
            if ui
                .button("⇅")
                .on_hover_text(tr(&lang, "sync_tooltip"))
                .clicked()
            {
                let send = {
                    let mut a = app.app.lock_recover();
                    if a.sync_inflight {
                        false
                    } else {
                        a.sync_inflight = true;
                        true
                    }
                };
                if send {
                    let _ = app.cmd_tx.send(Cmd::Sync);
                }
            }
            if syncing {
                ui.add(egui::Spinner::new());
            }
            if ui
                .button(tr(&lang, "tb_import_url"))
                .on_hover_text(tr(&lang, "import_url_tooltip"))
                .clicked()
            {
                app.open_import_url();
                ui.memory_mut(|m| m.request_focus(egui::Id::unique("import-url")));
            }
            ui.separator();
            // 搜索（编辑即重算过滤视图）
            let filter_resp = ui.add(
                egui::TextEdit::singleline(&mut app.filter_buf)
                    .id(search_id())
                    .hint_text(tr(&lang, "search_placeholder"))
                    .desired_width(220.0),
            );
            if filter_resp.changed() {
                let mut a = app.app.lock_recover();
                a.filter = app.filter_buf.clone();
                recompute_flat(&mut a);
            }
            ui.separator();
            // 视图切换：列表 / Inbox / Needs-you
            let needs_you_count = app.app.lock_recover().needs_you.len();
            let needs_you_label = if needs_you_count == 0 {
                tr(&lang, "tab_needs_you").to_string()
            } else {
                format!("{} ({needs_you_count})", tr(&lang, "tab_needs_you"))
            };
            for (i, t) in [
                tr(&lang, "tab_list").to_string(),
                tr(&lang, "tab_inbox").to_string(),
                needs_you_label,
            ]
            .iter()
            .enumerate()
            {
                if ui.selectable_label(app.view_mode == i, t).clicked() && app.view_mode != i {
                    app.view_mode = i;
                    if i == 1 {
                        app.inbox_loading = true;
                        let _ = app.cmd_tx.send(Cmd::FetchInbox);
                    } else if i == 2 {
                        app.app.lock_recover().needs_you_loading = true;
                        let _ = app.cmd_tx.send(Cmd::LoadNeedsYou);
                    }
                }
            }
            ui.separator();
            // 数据源档案切换（worker 校验档案存在 → 换库 + 重建同步客户端 + 刷新）
            let active = app.app.lock_recover().cfg.active_profile.clone();
            let active_label = if active == "local" {
                tr(&lang, "source_local").to_string()
            } else {
                active.clone()
            };
            egui::ComboBox::from_id_salt("profile-switcher")
                .selected_text(active_label)
                .show_ui(ui, |ui| {
                    for p in &app.profile_names {
                        let text = if p == "local" {
                            tr(&lang, "source_local").to_string()
                        } else {
                            p.clone()
                        };
                        if ui.selectable_label(active == *p, text).clicked() && active != *p {
                            let _ = app.cmd_tx.send(Cmd::SwitchProfile(p.clone()));
                        }
                    }
                })
                .response
                .on_hover_text(tr(&lang, "source_switcher_tooltip"));
            ui.separator();
            // 高分快筛的阈值与 reviewer 的结果标记共用同一规格。
            let mut hs = app.app.lock_recover().min_score > 0.0;
            if ui
                .toggle_value(&mut hs, RichText::new(high_score_label()).size(11.0))
                .on_hover_text(high_score_tooltip(&lang))
                .changed()
            {
                {
                    let mut a = app.app.lock_recover();
                    a.min_score = if hs {
                        pr_desk_rs::reviewer::HIGH_QUALITY_THRESHOLD as f32
                    } else {
                        0.0
                    };
                    recompute_flat(&mut a);
                }
            }
            ui.separator();
            // 主题切换
            let current_theme = app.app.lock_recover().cfg.theme.clone();
            egui::ComboBox::from_id_salt("theme-switcher")
                .selected_text(tr(&lang, crate::theme::label_key(&current_theme)))
                .show_ui(ui, |ui| {
                    for name in crate::theme::THEMES {
                        if ui
                            .selectable_label(
                                current_theme == name,
                                tr(&lang, crate::theme::label_key(name)),
                            )
                            .clicked()
                        {
                            app.theme_changed(ui.ctx(), name);
                        }
                    }
                })
                .response
                .on_hover_text(tr(&lang, "theme_menu_tooltip"));
            // 设置
            if ui
                .button("⚙")
                .on_hover_text(tr(&lang, "settings_tooltip"))
                .clicked()
            {
                crate::ui_settings::open_settings(app);
            }
        });
    });
}

// ── 状态栏 ──

pub fn status_bar(app: &EguiApp, ui: &mut Ui) {
    egui::Panel::bottom("status_bar").show(ui, |ui| {
        ui.horizontal(|ui| {
            let lang = app.lang();
            ui.label(app.status_bar_sync_text());
            ui.weak(tr(
                &lang,
                if app.view_mode == 0 {
                    "statusbar_hints"
                } else {
                    "statusbar_hints_inbox"
                },
            ));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let a = app.app.lock_recover();
                ui.weak(trf(&lang, "sb_pr_count", &[&a.total.to_string()]));
                if let Some(q) = *a.rate_limit.lock_recover() {
                    ui.weak(trf(&lang, "sb_api_quota", &[&q.to_string()]));
                }
            });
        });
    });
}

// ── 多选操作条 ──

fn summarize_targets(
    rows: &[serde_json::Value],
    targets: &[(String, i64)],
) -> (usize, bool, bool, bool) {
    let n = targets.len();
    let row = |repo: &str, number: i64| {
        rows.iter().find(|row| {
            row["repo"].as_str() == Some(repo) && row["number"].as_i64() == Some(number)
        })
    };
    let field_all = |field: &str| {
        n > 0
            && targets.iter().all(|(repo, number)| {
                row(repo, *number).is_some_and(|row| row[field].as_i64() == Some(1))
            })
    };
    let all_rejected = n > 0
        && targets.iter().all(|(repo, number)| {
            row(repo, *number).is_some_and(|row| row["status"].as_str() == Some("rejected"))
        });
    (n, field_all("pinned"), field_all("on_board"), all_rejected)
}

fn target_summary(a: &App) -> (usize, bool, bool, bool) {
    summarize_targets(&a.rows, &effective_targets(a))
}

pub fn selection_bar(app: &mut EguiApp, ui: &mut Ui) {
    // 操作条和右键菜单共用 effective_targets 摘要，单选回退与多选的计数/三态一致。
    let (n, all_pinned, all_on_board, all_rejected) = {
        let a = app.app.lock_recover();
        target_summary(&a)
    };
    if n == 0 {
        return;
    }
    let lang = app.lang();
    egui::Panel::bottom("selection_bar").show(ui, |ui| {
        ui.horizontal(|ui| {
            ui.strong(format!(
                "{}{}{}",
                tr(&lang, "selbar_count_pre"),
                n,
                tr(&lang, "selbar_count_post")
            ));
            ui.separator();
            // 优先级下拉（显示层映射：内部 1=P0 最紧急 / 2=P1 / 3=P2）
            egui::ComboBox::from_id_salt("sel-prio")
                .selected_text(tr(&lang, "ctx_priority"))
                .show_ui(ui, |ui| {
                    for (v, key) in [
                        (1, "ctx_priority_high"),
                        (2, "ctx_priority_medium"),
                        (3, "ctx_priority_low"),
                        (0, "ctx_priority_clear"),
                    ] {
                        if ui.button(format!("{} [{v}]", tr(&lang, key))).clicked() {
                            batch_set_priority(app, v);
                        }
                    }
                });
            if ui
                .button(if all_pinned {
                    tr(&lang, "ctx_unpin")
                } else {
                    tr(&lang, "tip_pin")
                })
                .clicked()
            {
                batch_toggle(app, "pinned", all_pinned);
            }
            if ui
                .button(if all_on_board {
                    tr(&lang, "ctx_remove_board")
                } else {
                    tr(&lang, "detail_add_board")
                })
                .clicked()
            {
                batch_toggle(app, "on_board", all_on_board);
            }
            if ui
                .button(if all_rejected {
                    tr(&lang, "ctx_restore")
                } else {
                    tr(&lang, "ctx_skip")
                })
                .clicked()
            {
                batch_set_status(app, if all_rejected { "pending" } else { "rejected" });
            }
            if ui.button(tr(&lang, "btn_review_start")).clicked() {
                batch_run_review(app);
            }
            if ui.button(tr(&lang, "ctx_copy_links")).clicked() {
                if let Some(text) = worker::copy_links_text(&app.app) {
                    let _ = app.cmd_tx.send(Cmd::CopyLinks(text));
                }
            }
            if ui.button(tr(&lang, "ctx_copy_to_profile")).clicked() {
                app.open_copy_picker();
            }
            // 删除：仅 local 档案可用（远程档案的行归服务端插件管）
            let is_local = app.app.lock_recover().cfg.active_profile == "local";
            if ui
                .add_enabled(is_local, egui::Button::new(tr(&lang, "ctx_delete_prs")))
                .on_disabled_hover_text(tr(&lang, "tip_delete_local_only"))
                .clicked()
            {
                app.delete_selected();
            }
            if ui.button(tr(&lang, "inbox_open_browser")).clicked() {
                worker::batch_open_browser(&app.app);
            }
            if ui.button(tr(&lang, "ctx_clear_selection")).clicked() {
                app.clear_multi_selection();
            }
        });
    });
}

pub(crate) fn update_prs(
    app: &mut EguiApp,
    keys: Vec<(String, i64)>,
    fields: Vec<(&'static str, serde_json::Value)>,
) {
    if keys.is_empty() || fields.is_empty() {
        return;
    }
    {
        let mut a = app.app.lock_recover();
        for row in &mut a.rows {
            let matches = keys.iter().any(|(repo, number)| {
                row["repo"].as_str() == Some(repo) && row["number"].as_i64() == Some(*number)
            });
            if matches {
                for (field, value) in &fields {
                    row[*field] = value.clone();
                }
            }
        }
        recompute_flat(&mut a);
    }
    if let Some(panel) = app.panel.as_mut().filter(|panel| {
        keys.iter()
            .any(|(repo, number)| panel.repo == *repo && panel.number == *number)
    }) {
        for (field, value) in &fields {
            match *field {
                "pinned" => panel.pinned = value.as_i64() == Some(1),
                "on_board" => panel.on_board = value.as_i64() == Some(1),
                "priority" => panel.priority = value.as_i64().unwrap_or(0) as i32,
                _ => {}
            }
        }
    }
    let fields = fields
        .into_iter()
        .map(|(field, value)| (field.to_string(), value))
        .collect();
    let _ = app.cmd_tx.send(Cmd::UpdatePrs { keys, fields });
}

fn batch_set_priority(app: &mut EguiApp, p: i64) {
    let keys = {
        let a = app.app.lock_recover();
        effective_targets(&a)
    };
    update_prs(app, keys, vec![("priority", serde_json::json!(p))]);
}

fn batch_toggle(app: &mut EguiApp, field: &'static str, all_set: bool) {
    let keys = {
        let a = app.app.lock_recover();
        effective_targets(&a)
    };
    update_prs(
        app,
        keys,
        vec![(field, serde_json::json!(i64::from(!all_set)))],
    );
}

/// 批量状态："rejected"（跳过）/ "pending"（恢复）。
fn batch_set_status(app: &mut EguiApp, status: &str) {
    let status = match status {
        "rejected" | "pending" => status,
        _ => return, // 白名单外的值不进库
    };
    let keys = {
        let a = app.app.lock_recover();
        effective_targets(&a)
    };
    update_prs(app, keys, vec![("status", serde_json::json!(status))]);
}

/// 批量预评审：逐行发 Cmd::RunReview（review_slots 并发槽排队/去重由 worker 侧保证）。
fn batch_run_review(app: &EguiApp) {
    let keys = {
        let a = app.app.lock_recover();
        effective_targets(&a)
    };
    if keys.is_empty() {
        return;
    }
    let n = keys.len();
    for (repo, number) in keys {
        let _ = app.cmd_tx.send(Cmd::RunReview { repo, number });
    }
    let lang = app.lang();
    worker::send_msg(Msg::Status(trf(&lang, "review_queued", &[&n.to_string()])));
}

// ── PR 列表 ──

/// pr_list_view 的单锁快照项（见 pr_list_view 注释：flat/rows 一致性竞态修复）
enum ViewItem {
    Header {
        key: String,
        title: String,
        count: usize,
        collapsed: bool,
    },
    Row(RowData),
}

/// 行渲染用的快照数据（渲染期间不持 App 锁）。
struct RowData {
    key: (String, i64),
    title: String,
    author: String,
    assignees: Vec<String>,
    turn: String,
    review: String,
    ci: String,
    size: String,
    adds: i64,
    dels: i64,
    importance: Option<f64>,
    score: Option<f64>,
    age: String,
    activity: String,
    orgs: Vec<String>,
    priority: i64,
    pinned: bool,
    on_board: bool,
    rejected: bool,
}

fn row_data(a: &App, idx: usize) -> RowData {
    let r = &a.rows[idx];
    RowData {
        key: (
            r["repo"].as_str().unwrap_or("").to_string(),
            r["number"].as_i64().unwrap_or(0),
        ),
        title: r["title"].as_str().unwrap_or("").to_string(),
        author: r["author"].as_str().unwrap_or("").to_string(),
        assignees: assignees(r),
        turn: r["turn"].as_str().unwrap_or("").to_string(),
        review: r["review_decision"].as_str().unwrap_or("").to_string(),
        ci: r["ci_status"].as_str().unwrap_or("").to_string(),
        size: r["size_label"].as_str().unwrap_or("").to_string(),
        adds: r["additions"].as_i64().unwrap_or(0),
        dels: r["deletions"].as_i64().unwrap_or(0),
        importance: r["importance_score"].as_f64(),
        score: r["score"].as_f64(),
        age: rel_time(r["updated_at"].as_str().unwrap_or("")),
        activity: activity_text(r, &a.cfg.language),
        orgs: author_orgs(r),
        priority: r["priority"].as_i64().unwrap_or(0),
        pinned: r["pinned"].as_i64() == Some(1),
        on_board: r["on_board"].as_i64() == Some(1),
        rejected: r["status"].as_str() == Some("rejected"),
    }
}

/// 列规格：(排序 id, 表头 i18n key 或固定文本, 默认宽, 最小宽；flex=标题列吃剩余宽)
pub struct ColSpec {
    pub id: &'static str,
    pub label: &'static str,
    pub def_w: f32,
    pub min_w: f32,
    pub flex: bool,
}

/// 表头右缘把手专属区宽度（也用于行内图标列的中心对齐：图标中心 = 收窄文字区中心）
pub const HANDLE_W: f32 = 16.0;
/// 把手区以列边界为中心的半宽（左右对称各 8px）
pub const HANDLE_HALF: f32 = 8.0;

/// 图标列内容中心 x = 列中心（表头文字区左右对称各让 8px，文字中心即列中心）。
fn icon_center_x(c: egui::Rect) -> f32 {
    c.center().x
}

pub const COL_SPECS: &[ColSpec] = &[
    ColSpec {
        id: "priority",
        label: "P",
        def_w: 26.0,
        min_w: 24.0,
        flex: false,
    },
    ColSpec {
        id: "num",
        label: "#",
        def_w: 60.0,
        min_w: 44.0,
        flex: false,
    },
    ColSpec {
        id: "title",
        label: "col_title",
        def_w: 0.0,
        min_w: 120.0,
        flex: true,
    },
    ColSpec {
        id: "author",
        label: "col_author",
        def_w: 110.0,
        min_w: 60.0,
        flex: false,
    },
    ColSpec {
        id: "assignees",
        label: "col_assignees",
        def_w: 110.0,
        min_w: 60.0,
        flex: false,
    },
    ColSpec {
        id: "turn",
        label: "col_turn",
        def_w: 38.0,
        min_w: 30.0,
        flex: false,
    },
    ColSpec {
        id: "review",
        label: "col_review",
        def_w: 84.0,
        min_w: 40.0,
        flex: false,
    },
    ColSpec {
        id: "ci",
        label: "CI",
        def_w: 40.0,
        min_w: 32.0,
        flex: false,
    },
    ColSpec {
        id: "size",
        label: "col_size",
        def_w: 40.0,
        min_w: 32.0,
        flex: false,
    },
    ColSpec {
        id: "changes",
        label: "+/-",
        def_w: 70.0,
        min_w: 52.0,
        flex: false,
    },
    ColSpec {
        id: "importance",
        label: "col_importance",
        def_w: 44.0,
        min_w: 32.0,
        flex: false,
    },
    ColSpec {
        id: "score",
        label: "col_quality",
        def_w: 40.0,
        min_w: 32.0,
        flex: false,
    },
    ColSpec {
        id: "upd",
        label: "col_updated",
        def_w: 48.0,
        min_w: 40.0,
        flex: false,
    },
];

/// 列宽初值（标题列占位的 0 会在布局时按剩余宽计算，不进 col_widths）。
pub fn default_col_widths() -> Vec<f32> {
    COL_SPECS
        .iter()
        .map(|c| if c.flex { 0.0 } else { c.def_w })
        .collect()
}

fn col_label<'a>(key: &'a str, lang: &str) -> &'a str {
    match key {
        "col_title" | "col_author" | "col_assignees" | "col_turn" | "col_review" | "col_size"
        | "col_importance" | "col_quality" | "col_updated" => tr(lang, key),
        other => other,
    }
}

/// 行/表头共用的列布局：返回每列的 x 起点与宽度（标题列 = 剩余宽）。
/// out: Vec<(x, w)>（相对 row/header 矩形左缘）。
fn col_layout(total_w: f32, widths: &[f32]) -> Vec<(f32, f32)> {
    let fixed: f32 = widths.iter().sum();
    let title_w = (total_w - fixed - 8.0).max(COL_SPECS[2].min_w);
    let mut out = Vec::with_capacity(COL_SPECS.len());
    let mut x = 4.0;
    for (i, c) in COL_SPECS.iter().enumerate() {
        let w = if c.flex { title_w } else { widths[i] };
        out.push((x, w));
        x += w;
    }
    out
}

/// 成对调宽：col[i] += dx、col[i+1] -= dx，两列各自钳到 min_w。
/// dx 先被钳到 [min_i - w_i, w_{i+1} - min_{i+1}]，所以两列总和不变、不会卡死：
/// 拖到极限后再反向拖，钳制区间随当前宽度重算，自然能拖回来。
/// 返回实际应用的位移（|返回值| < |dx| 表示有钳制）。
pub(crate) fn apply_pair_drag(widths: &mut [f32], i: usize, dx: f32) -> f32 {
    let lo = COL_SPECS[i].min_w - widths[i];
    let hi = widths[i + 1] - COL_SPECS[i + 1].min_w;
    let d = dx.clamp(lo, hi);
    widths[i] += d;
    widths[i + 1] -= d;
    d
}

/// 裁剪 + 省略号画单元格文本（防溢出压到相邻列）。
pub(crate) fn paint_cell(ui: &Ui, cell: egui::Rect, text: &str, font: FontId, color: Color32) {
    if text.is_empty() {
        return;
    }
    let text = ellipsize(ui, text, font.clone(), cell.width() - 4.0);
    ui.painter().with_clip_rect(cell).text(
        egui::pos2(cell.left() + 2.0, cell.center().y),
        Align2::LEFT_CENTER,
        text,
        font,
        color,
    );
}

fn size_badge_colors(size: &str, dark: bool) -> Option<(Color32, Color32)> {
    let fg = match (size, dark) {
        ("XS", false) => Color32::from_rgb(9, 105, 218),
        ("S", false) => Color32::from_rgb(26, 127, 55),
        ("M", false) => Color32::from_rgb(154, 103, 0),
        ("L", false) => Color32::from_rgb(188, 76, 0),
        ("XL", false) => Color32::from_rgb(207, 34, 46),
        ("XS", true) => Color32::from_rgb(88, 166, 255),
        ("S", true) => Color32::from_rgb(63, 185, 80),
        ("M", true) => Color32::from_rgb(210, 153, 34),
        ("L", true) => Color32::from_rgb(240, 136, 62),
        ("XL", true) => Color32::from_rgb(248, 81, 73),
        _ => return None,
    };
    let bg = fg.gamma_multiply(if dark { 0.22 } else { 0.14 });
    Some((bg, fg))
}

fn paint_size_badge(
    ui: &Ui,
    cell: egui::Rect,
    size: &str,
    font: FontId,
    weak: Color32,
    dark: bool,
) {
    let Some((bg, fg)) = size_badge_colors(size, dark) else {
        paint_cell(ui, cell, size, font, weak);
        return;
    };
    let text_w = ui.fonts_mut(|f| {
        f.layout_no_wrap(size.to_string(), font.clone(), fg)
            .rect
            .width()
    });
    let rect = egui::Rect::from_center_size(
        egui::pos2(icon_center_x(cell), cell.center().y),
        egui::vec2((text_w + 12.0).max(26.0), 16.0),
    );
    let painter = ui.painter().with_clip_rect(cell);
    painter.rect_filled(rect, 8.0, bg);
    painter.text(rect.center(), Align2::CENTER_CENTER, size, font, fg);
}

fn diff_count_colors(dark: bool) -> (Color32, Color32) {
    if dark {
        (
            Color32::from_rgb(63, 185, 80),
            Color32::from_rgb(248, 81, 73),
        )
    } else {
        (
            Color32::from_rgb(26, 127, 55),
            Color32::from_rgb(207, 34, 46),
        )
    }
}

fn paint_diff_count(
    ui: &Ui,
    cell: egui::Rect,
    adds: i64,
    dels: i64,
    font: FontId,
    weak: Color32,
    dark: bool,
) {
    let additions = format!("+{adds}");
    let deletions = format!("-{dels}");
    let (adds_w, separator_w, dels_w) = ui.fonts_mut(|f| {
        (
            f.layout_no_wrap(additions.clone(), font.clone(), Color32::WHITE)
                .rect
                .width(),
            f.layout_no_wrap("/".into(), font.clone(), Color32::WHITE)
                .rect
                .width(),
            f.layout_no_wrap(deletions.clone(), font.clone(), Color32::WHITE)
                .rect
                .width(),
        )
    });
    if adds_w + separator_w + dels_w > cell.width() - 4.0 {
        paint_cell(ui, cell, &format!("{additions}/{deletions}"), font, weak);
        return;
    }

    let (adds_color, dels_color) = diff_count_colors(dark);
    let painter = ui.painter().with_clip_rect(cell);
    let y = cell.center().y;
    let mut x = cell.left() + 2.0;
    painter.text(
        egui::pos2(x, y),
        Align2::LEFT_CENTER,
        additions,
        font.clone(),
        adds_color,
    );
    x += adds_w;
    painter.text(
        egui::pos2(x, y),
        Align2::LEFT_CENTER,
        "/",
        font.clone(),
        weak,
    );
    x += separator_w;
    painter.text(
        egui::pos2(x, y),
        Align2::LEFT_CENTER,
        deletions,
        font,
        dels_color,
    );
}

/// 超出宽度时截断加「…」；按字符步进测量（行数少，成本可忽略）。
pub(crate) fn ellipsize(ui: &Ui, text: &str, font: FontId, max_w: f32) -> String {
    let measure = |ui: &Ui, s: String| {
        ui.fonts_mut(|f| {
            f.layout_no_wrap(s, font.clone(), Color32::WHITE)
                .rect
                .width()
        })
    };
    if measure(ui, text.to_string()) <= max_w {
        return text.to_string();
    }
    let ell_w = measure(ui, "…".to_string());
    let mut out = String::new();
    let mut w = 0.0;
    for c in text.chars() {
        let cw = measure(ui, c.to_string());
        if w + cw + ell_w > max_w {
            break;
        }
        out.push(c);
        w += cw;
    }
    out.push('…');
    out
}

/// 优先级徽章：内部存储 1/2/3，显示层 1→P0（最紧急）2→P1 3→P2；0=未设不显示。
pub fn priority_badge(p: i64) -> (&'static str, Color32) {
    match p {
        1 => ("P0", Color32::from_rgb(209, 36, 47)),
        2 => ("P1", Color32::from_rgb(209, 100, 36)),
        3 => ("P2", Color32::from_rgb(158, 126, 0)),
        _ => ("", Color32::TRANSPARENT),
    }
}

/// Rev 列语义图标（painter 矢量，扁平风）：approved=绿勾 / changes_requested=红叹号 /
/// commented=灰气泡 / failed=红叉；未知/空不画。
fn paint_rev_icon(ui: &Ui, c: egui::Rect, review: &str, _dark: bool) {
    let ctr = egui::pos2(icon_center_x(c), c.center().y); // 与表头文字中心同一 x（收窄区中心）
    let p = ui.painter().with_clip_rect(c);
    let stroke = |p: &egui::Painter, pts: [egui::Pos2; 2], color: Color32| {
        p.line_segment(pts, egui::Stroke::new(1.6, color));
    };
    match review {
        "approved" => {
            let g = Color32::from_rgb(46, 160, 67);
            stroke(
                &p,
                [ctr + egui::vec2(-4.0, 0.5), ctr + egui::vec2(-1.0, 3.5)],
                g,
            );
            stroke(
                &p,
                [ctr + egui::vec2(-1.0, 3.5), ctr + egui::vec2(4.5, -3.5)],
                g,
            );
        }
        "changes_requested" => {
            let r = Color32::from_rgb(209, 36, 47);
            stroke(
                &p,
                [ctr + egui::vec2(0.0, -4.0), ctr + egui::vec2(0.0, 1.0)],
                r,
            );
            p.circle_filled(ctr + egui::vec2(0.0, 4.0), 1.2, r);
        }
        "commented" => {
            let g = Color32::from_rgb(150, 150, 150);
            let b = egui::Rect::from_center_size(ctr, egui::vec2(9.0, 7.0));
            p.rect_stroke(b, 2.0, egui::Stroke::new(1.2, g), egui::StrokeKind::Inside);
            stroke(
                &p,
                [
                    b.left_bottom() + egui::vec2(2.0, 0.0),
                    b.left_bottom() + egui::vec2(0.5, 2.5),
                ],
                g,
            );
        }
        "failed" => {
            let r = Color32::from_rgb(209, 36, 47);
            stroke(
                &p,
                [ctr + egui::vec2(-3.5, -3.5), ctr + egui::vec2(3.5, 3.5)],
                r,
            );
            stroke(
                &p,
                [ctr + egui::vec2(3.5, -3.5), ctr + egui::vec2(-3.5, 3.5)],
                r,
            );
        }
        _ => {}
    }
}

pub fn pr_list_view(app: &mut EguiApp, ui: &mut Ui) {
    let lang = app.lang();
    egui::CentralPanel::default().show(ui, |ui| {
        header_row(app, ui, &lang);
        ui.separator();

        // ── 分组 + 行 ──
        // 单锁快照整帧数据：flat 与 rows 必须一致——旧实现先克隆 flat、渲染时逐行
        // 再取锁读 rows，中途换库/刷新把 rows 换短就 rows[idx] 越界 panic
        //（切换档案时 rows 22→2 实测崩过）。一次性把行数据拷出来，渲染期不再持锁。
        let (items, selected, selection) = {
            let a = app.app.lock_recover();
            let mut items: Vec<ViewItem> = Vec::with_capacity(a.flat.len());
            for item in &a.flat {
                match item {
                    FlatItem::Header { key, title, count } => items.push(ViewItem::Header {
                        key: key.clone(),
                        title: title.clone(),
                        count: *count,
                        collapsed: a.collapsed.contains(key),
                    }),
                    FlatItem::Row { rows_idx } => {
                        items.push(ViewItem::Row(row_data(&a, *rows_idx)))
                    }
                }
            }
            (items, a.selected.clone(), a.selection.clone())
        };
        if items.is_empty() {
            ui.vertical_centered(|ui| {
                ui.add_space(48.0);
                ui.weak(tr(&lang, "empty_no_pr"));
            });
            return;
        }
        egui::ScrollArea::vertical()
            .id_salt("pr-list-scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                for item in &items {
                    match item {
                        ViewItem::Header {
                            key,
                            title,
                            count,
                            collapsed,
                        } => {
                            let resp = ui_detail::disclosure_header(
                                ui,
                                RichText::new(format!("{title} ({count})")).strong(),
                                !collapsed,
                            );
                            if resp.clicked() {
                                app.group_toggled(key);
                            }
                        }
                        ViewItem::Row(row) => {
                            pr_row(
                                app,
                                ui,
                                row,
                                selected.as_ref() == Some(&row.key),
                                selection.contains(&row.key),
                                &lang,
                            );
                        }
                    }
                }
            });
    });
}

/// 表头单元格 → 排序文字区（把手作为独立 widget 单独分配）。
/// 几何约定（测试钉住）：把手区以列边界为中心左右对称各 8px；排序文字区左侧
/// 让出前一个把手、右侧让出本列把手的各 8px——排序区 ∩ 把手区 = ∅。
/// 抽出纯函数供测试钉住「点击把手区不触发排序」的几何前提。
pub fn header_text_zone(
    cell: egui::Rect,
    has_left_handle: bool,
    has_right_handle: bool,
) -> egui::Rect {
    let l = if has_left_handle { HANDLE_HALF } else { 0.0 };
    let r = if has_right_handle { HANDLE_HALF } else { 0.0 };
    egui::Rect::from_min_max(
        egui::pos2(cell.left() + l, cell.top()),
        egui::pos2(cell.right() - r, cell.bottom()),
    )
}

/// 列边界把手区：以边界为中心的对称 16px（±8px）。
pub fn header_handle_zone(boundary_x: f32, cell: egui::Rect) -> egui::Rect {
    egui::Rect::from_min_size(
        egui::pos2(boundary_x - HANDLE_HALF, cell.top()),
        egui::vec2(HANDLE_W, cell.height()),
    )
}

/// 表头：点击排序（Excel 式）+ 分隔线拖拽调宽 + hover 反馈。
fn header_row(app: &mut EguiApp, ui: &mut Ui, lang: &str) {
    let (sort_col, sort_asc) = {
        let a = app.app.lock_recover();
        (a.sort_col.clone(), a.sort_asc)
    };
    let total_w = ui.available_width();
    let layout = col_layout(total_w, &app.col_widths);
    let (rect, _) = ui.allocate_exact_size(egui::vec2(total_w, 22.0), egui::Sense::hover());
    let sep_base = ui.visuals().weak_text_color().gamma_multiply(0.25);
    let sep_hot = ui.visuals().hyperlink_color;
    for (i, c) in COL_SPECS.iter().enumerate() {
        let (x, w) = layout[i];
        let cell = egui::Rect::from_min_size(
            egui::pos2(rect.left() + x, rect.top()),
            egui::vec2(w, rect.height()),
        );
        let is_last = i + 1 == COL_SPECS.len();
        // 文字区/把手区几何互斥（见 header_text_zone 注释）：排序区左让前把手右让本把手
        let has_left = i > 0;
        let has_right = !is_last;
        let text_cell = header_text_zone(cell, has_left, has_right);
        // 排序点击只认文字区（把手区点/拖都不触发排序）
        let resp = ui.interact(
            text_cell,
            egui::Id::unique(("col-h", c.id)),
            egui::Sense::click(),
        );
        if resp.hovered() {
            ui.painter()
                .rect_filled(text_cell, 2.0, ui.visuals().widgets.hovered.bg_fill);
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        resp.clone().on_hover_text(tr(lang, "tip_sort"));
        let arrow = if sort_col == c.id {
            if sort_asc { " ▲" } else { " ▼" }
        } else {
            ""
        };
        // 表头文字水平居中：宽列在收窄后的文字区内居中；窄列（<64px，如 Turn/Size）
        // 在整列居中（否则只剩 ~20px 全是省略号——文字压到把手区上方可接受，交互区仍收窄）
        let paint_cell_r = if text_cell.width() >= 64.0 {
            text_cell
        } else {
            cell
        };
        let text = format!("{}{arrow}", col_label(c.label, lang));
        let text = ellipsize(
            ui,
            &text,
            FontId::proportional(12.0),
            paint_cell_r.width() - 4.0,
        );
        ui.painter().with_clip_rect(cell).text(
            paint_cell_r.center(),
            Align2::CENTER_CENTER,
            text,
            FontId::proportional(12.0),
            ui.visuals().weak_text_color(),
        );
        // 拖拽调宽后松开不得触发排序（双保险：文字区已收窄，这里是时间窗守卫）
        let dragging = app
            .header_drag_at
            .is_some_and(|t| t.elapsed().as_millis() < 300);
        if resp.clicked()
            && !dragging
            && let Some(spec) = pr_desk_rs::col_sort_spec(c.id)
        {
            let mut a = app.app.lock_recover();
            a.sort_asc = pr_desk_rs::next_sort_direction(&a.sort_col, a.sort_asc, spec);
            a.sort_col = c.id.to_string();
            recompute_flat(&mut a);
        }
        // 把手专属区 + 常驻分隔线 + grip（最后一列无把手；弹性列的把手拖动调整右侧固定列宽）
        if !is_last {
            let bx = cell.right();
            // 把手区以列边界为中心左右对称（±8px）：左半压本列右缘、右半压下一列左缘，
            // 但下一列的排序文字区左让了这 8px——几何互斥
            let handle = header_handle_zone(bx, cell);
            let dresp = ui.interact(
                handle,
                egui::Id::unique(("col-drag", c.id)),
                egui::Sense::click_and_drag(),
            );
            let hot = dresp.hovered() || dresp.dragged();
            // 把手区专属 hover 反馈：主题色 grip + 双向箭头光标；点击不排序（arm 内不写）
            if hot {
                ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
                ui.painter()
                    .rect_filled(handle, 2.0, sep_hot.gamma_multiply(0.15));
            }
            if dresp.dragged() {
                let dx = dresp.drag_delta().x;
                if c.flex {
                    // 弹性列宽度 = 剩余空间，自身不可调：本把手改的是右侧固定列的宽度
                    // （方向取反——拖右 = 右列变窄、边界跟随光标右移）
                    app.col_widths[i + 1] =
                        (app.col_widths[i + 1] - dx).max(COL_SPECS[i + 1].min_w);
                } else if COL_SPECS[i + 1].flex {
                    // 右邻是弹性 Title：它自动反向补偿，只调本列即可让边界跟随光标
                    app.col_widths[i] = (app.col_widths[i] + dx).max(c.min_w);
                } else {
                    // 成对调宽（Excel 手感）：左列 += dx、右列 -= dx，总量不变，
                    // Title 不被波及，边界严格跟随光标；任一列到 min_w 即钳住
                    apply_pair_drag(&mut app.col_widths, i, dx);
                }
                app.header_drag_at = Some(std::time::Instant::now());
            }
            if dresp.drag_stopped() {
                app.header_drag_at = Some(std::time::Instant::now());
            }
            // grip：三个竖点（painter 画，不依赖字形）；hover 变主题色
            let grip_c = if hot { sep_hot } else { sep_base };
            for dy in [-3.0, 0.0, 3.0] {
                ui.painter().circle_filled(
                    egui::pos2(bx, cell.center().y + dy),
                    if hot { 1.6 } else { 1.2 },
                    grip_c,
                );
            }
            ui.painter().rect_filled(
                egui::Rect::from_min_size(
                    egui::pos2(bx - 1.0, cell.top() + 4.0),
                    egui::vec2(if hot { 2.0 } else { 1.0 }, cell.height() - 8.0),
                ),
                0.5,
                if hot { sep_hot } else { sep_base },
            );
        }
    }
}

#[derive(Clone, Copy)]
enum RowQuickAction {
    Open,
    Pin,
    Board,
    Reject,
}

fn row_toggle_tooltips(pinned: bool, on_board: bool, rejected: bool) -> [&'static str; 3] {
    [
        if pinned { "ctx_unpin" } else { "tip_pin" },
        if on_board {
            "ctx_remove_board"
        } else {
            "detail_add_board"
        },
        if rejected {
            "ctx_restore"
        } else {
            "tip_reject"
        },
    ]
}

fn quality_score_text(score: f64) -> String {
    format!("{score:.1}")
}

fn pr_row(
    app: &mut EguiApp,
    ui: &mut Ui,
    row: &RowData,
    selected: bool,
    multi_selected: bool,
    lang: &str,
) {
    let height = 24.0;
    let (rect, resp) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), height),
        egui::Sense::click(),
    );
    let visuals = ui.visuals();
    // 行 hover 用纯几何判定（指针是否落在行 rect 内）：resp.hovered() 在指针移到
    // 行内快捷按钮（同层 widget）上时会被顶层 widget 抢走 → 按钮出现→行失 hover→
    // 按钮消失→行得 hover 的帧间振荡（用户实测右缘 4 按钮闪烁抖动）。几何判定与
    // 「按钮热区 ⊆ 行 rect」配合：移到按钮上行 hover 不丢；弹层是独立 layer，
    // 指针在弹层上时 rect_contains_pointer 返回 false（不会误 hover）。
    let row_hovered = ui.rect_contains_pointer(rect);
    let bg = if selected {
        visuals.selection.bg_fill
    } else if multi_selected {
        visuals.selection.bg_fill.gamma_multiply(0.4)
    } else if row_hovered {
        visuals.widgets.hovered.bg_fill
    } else {
        Color32::TRANSPARENT
    };
    ui.painter().rect_filled(rect, 3.0, bg);

    // 键盘导航滚动跟随
    if app.scroll_to.as_ref() == Some(&row.key) {
        resp.scroll_to_me(Some(egui::Align::Center));
        app.scroll_to = None;
    }

    let dark = visuals.dark_mode;
    let text_color = visuals.text_color();
    let weak = visuals.weak_text_color();
    let font = FontId::default();
    let small = FontId::proportional(12.0);
    let layout = col_layout(rect.width(), &app.col_widths);
    let cell = |i: usize| -> egui::Rect {
        let (x, w) = layout[i];
        egui::Rect::from_min_max(
            egui::pos2(rect.left() + x, rect.top()),
            egui::pos2(rect.left() + x + w, rect.bottom()),
        )
    };

    // P（优先级徽章：1→P0 最紧急 / 2→P1 / 3→P2；0=未设不显示）
    let (badge, badge_color) = priority_badge(row.priority);
    if !badge.is_empty() {
        paint_cell(ui, cell(0), badge, small.clone(), badge_color);
    }
    // #编号：可点超链接（浏览器打开 PR）
    {
        let key = row.key.clone();
        let r = ui.put(
            cell(1),
            egui::Label::new(
                RichText::new(format!("#{}", key.1))
                    .size(12.0)
                    .color(visuals.hyperlink_color)
                    .underline(),
            )
            .sense(egui::Sense::click()),
        );
        if r.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        r.clone().on_hover_text(tr(lang, "inbox_open_browser"));
        if r.clicked() {
            worker::open_pr_url(&app.app, &key.0, &key.1);
        }
    }
    // 标题（pinned=琥珀三角 / 看板=蓝菱形，painter 绘制，不依赖 emoji 字形）
    {
        let c = cell(2);
        let mut tx = c.left() + 2.0;
        let cy = c.center().y;
        if row.pinned {
            let p = ui.painter().with_clip_rect(c);
            let pts = vec![
                egui::pos2(tx, cy + 4.0),
                egui::pos2(tx + 5.0, cy - 4.0),
                egui::pos2(tx + 10.0, cy + 4.0),
            ];
            p.add(egui::Shape::convex_polygon(
                pts,
                Color32::from_rgb(191, 135, 0),
                egui::Stroke::NONE,
            ));
            tx += 14.0;
        }
        if row.on_board {
            let p = ui.painter().with_clip_rect(c);
            let pts = vec![
                egui::pos2(tx + 4.0, cy - 5.0),
                egui::pos2(tx + 9.0, cy),
                egui::pos2(tx + 4.0, cy + 5.0),
                egui::pos2(tx - 1.0, cy),
            ];
            p.add(egui::Shape::convex_polygon(
                pts,
                Color32::from_rgb(56, 139, 253),
                egui::Stroke::NONE,
            ));
            tx += 13.0;
        }
        let text_cell = egui::Rect::from_min_max(egui::pos2(tx, c.top()), c.max);
        paint_cell(ui, text_cell, &row.title, font.clone(), text_color);
    }
    // 作者列：圆形头像（固定 16px，加载前后行高一致）+ 名字 + 组织图标紧跟名字
    {
        let c = cell(3);
        let avatar_r = egui::Rect::from_min_size(
            egui::pos2(c.left() + 2.0, c.center().y - 8.0),
            egui::vec2(16.0, 16.0),
        );
        // 头像：本地磁盘缓存或远程字节纹理；未命中用圆形字母占位
        match crate::avatars::avatar_for_backend(&app.app, ui.ctx(), &row.author) {
            Some(tex) => {
                ui.painter().image(
                    tex.id(),
                    avatar_r,
                    egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                    Color32::WHITE,
                );
            }
            None => {
                let cp = ui.painter().with_clip_rect(c);
                cp.circle_filled(avatar_r.center(), 8.0, Color32::from_rgb(90, 90, 120));
                cp.text(
                    avatar_r.center(),
                    Align2::CENTER_CENTER,
                    avatar_initial(&row.author),
                    FontId::proportional(9.0),
                    Color32::WHITE,
                );
            }
        }
        // 组织图标：紧跟作者名字右侧（固定 4px 间距），名字超长时多截几个字给图标留位；
        // 列宽不足时减少显示个数，全部放不下显示第一个 + 「+N」角标；整条带严格裁进列宽
        let name_x = avatar_r.right() + 4.0;
        let name_min_w = 30.0_f32;
        let avail_for_icons = (c.width() - 2.0 - 20.0 - 4.0 - name_min_w - 4.0).max(0.0);
        let max_icons = (avail_for_icons / 14.0).floor() as usize;
        let total_orgs = row.orgs.len();
        let shown = total_orgs.min(3).min(max_icons);
        let overflow = total_orgs - shown;
        // 有溢出时给角标留 22px
        let badge_w = if overflow > 0 && avail_for_icons >= shown as f32 * 14.0 + 22.0 {
            22.0
        } else {
            0.0
        };
        let show_badge = overflow > 0 && badge_w > 0.0;
        let strip_w = shown as f32 * 14.0 + badge_w;
        // 名字最多画到「给条带留位」为止；条带位置 = 名字实际渲染宽 + 4px（钳在列内）
        let strip_reserve = if strip_w > 0.0 { strip_w + 4.0 } else { 0.0 };
        let name_max_w = (c.right() - 2.0 - strip_reserve - name_x).max(0.0);
        let name = ellipsize(ui, &row.author, small.clone(), name_max_w);
        let name_w = ui.fonts_mut(|f| {
            f.layout_no_wrap(name.clone(), small.clone(), weak)
                .rect
                .width()
        });
        ui.painter().with_clip_rect(c).text(
            egui::pos2(name_x, c.center().y),
            Align2::LEFT_CENTER,
            name,
            small.clone(),
            weak,
        );
        let icons_left = (name_x + name_w + 4.0)
            .min(c.right() - 2.0 - strip_w)
            .max(name_x);
        let cp = ui.painter().with_clip_rect(c);
        for (oi, org) in row.orgs.iter().take(shown).enumerate() {
            let ir = egui::Rect::from_min_size(
                egui::pos2(icons_left + oi as f32 * 14.0, c.center().y - 6.0),
                egui::vec2(12.0, 12.0),
            );
            if let Some(tex) = crate::avatars::org_icon_for_backend(&app.app, ui.ctx(), org) {
                cp.image(
                    tex.id(),
                    ir,
                    egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                    Color32::WHITE,
                );
            }
            // hover 显示组织名（行数据 author_orgs 直接带名字）
            let resp = ui.interact(
                ir,
                egui::Id::unique(("org", row.key.clone(), oi)),
                egui::Sense::hover(),
            );
            if resp.hovered() {
                ui.ctx().set_cursor_icon(egui::CursorIcon::Default);
            }
            resp.on_hover_text(org.clone());
        }
        if show_badge {
            let br = egui::Rect::from_min_size(
                egui::pos2(icons_left + shown as f32 * 14.0, c.center().y - 7.0),
                egui::vec2(20.0, 14.0),
            );
            cp.text(
                br.center(),
                Align2::CENTER_CENTER,
                format!("+{overflow}"),
                FontId::proportional(9.0),
                weak,
            );
            let resp = ui.interact(
                br,
                egui::Id::unique(("orgmore", row.key.clone())),
                egui::Sense::hover(),
            );
            resp.on_hover_text(row.orgs.join(", "));
        }
    }
    if !row.assignees.is_empty() {
        let c = cell(4);
        paint_cell(ui, c, &row.assignees.join(", "), small.clone(), weak);
        ui.interact(
            c,
            egui::Id::unique(("assignees", row.key.clone())),
            egui::Sense::hover(),
        )
        .on_hover_text(row.assignees.join(", "));
    }
    // Turn 列：药丸徽章（painter 圆角矩形 + 文字，me=淡蓝/them=灰）
    {
        let c = cell(5);
        let (label, bg, fg) = match row.turn.as_str() {
            "me" => (
                tr(lang, "turn_me"),
                Color32::from_rgb(0x1f, 0x6f, 0xeb).gamma_multiply(0.25),
                Color32::from_rgb(0x58, 0xa6, 0xff),
            ),
            "them" => (
                tr(lang, "turn_them"),
                Color32::from_rgb(0x8a, 0x8a, 0x8a).gamma_multiply(0.25),
                weak,
            ),
            _ => ("", Color32::TRANSPARENT, weak),
        };
        if !label.is_empty() {
            let p = ui.painter().with_clip_rect(c);
            // 与表头文字中心同一 x（收窄区中心）
            let tw = ui.fonts_mut(|f| {
                f.layout_no_wrap(label.to_string(), small.clone(), fg)
                    .rect
                    .width()
            });
            let pr = egui::Rect::from_center_size(
                egui::pos2(icon_center_x(c), c.center().y),
                egui::vec2(tw + 10.0, 16.0),
            );
            p.rect_filled(pr, 8.0, bg);
            p.text(pr.center(), Align2::CENTER_CENTER, label, small.clone(), fg);
        }
    }
    // Rev 列：painter 矢量语义图标（旧版是 SVG；文字徽章会让列宽被顶开）
    {
        let c = cell(6);
        paint_rev_icon(ui, c, &row.review, dark);
        if row.review.is_empty() && !row.activity.is_empty() {
            paint_cell(ui, c, &row.activity, small.clone(), weak);
        }
    }
    // CI 圆点
    if !row.ci.is_empty() {
        let c = cell(7);
        ui.painter().circle_filled(
            egui::pos2(icon_center_x(c), c.center().y),
            3.5,
            ui_detail::ci_color(&row.ci),
        );
    }
    paint_size_badge(ui, cell(8), &row.size, small.clone(), weak, dark);
    paint_diff_count(ui, cell(9), row.adds, row.dels, small.clone(), weak, dark);
    // 重要性评分列：NULL/缺失留空，0 分也正常显示
    if let Some(importance) = row.importance {
        let c = cell(10);
        let t = ellipsize(
            ui,
            &format!("{importance:.1}"),
            small.clone(),
            c.width() - 4.0,
        );
        ui.painter().with_clip_rect(c).text(
            egui::pos2(icon_center_x(c), c.center().y),
            Align2::CENTER_CENTER,
            t,
            small.clone(),
            ui_detail::score_color(importance, dark),
        );
    }
    // 代码质量列：NULL/缺失留空，合法的 0 分正常显示。
    if let Some(score) = row.score {
        let c = cell(11);
        let t = ellipsize(
            ui,
            &quality_score_text(score),
            small.clone(),
            c.width() - 4.0,
        );
        ui.painter().with_clip_rect(c).text(
            egui::pos2(icon_center_x(c), c.center().y),
            Align2::CENTER_CENTER,
            t,
            small.clone(),
            ui_detail::score_color(score, dark),
        );
    }
    paint_cell(ui, cell(12), &row.age, small.clone(), weak);

    // 单击只选择，双击才打开详情，避免多选过程中反复弹出浮窗。
    if resp.clicked() {
        let mods = ui.ctx().input(|i| i.modifiers);
        app.row_clicked(row.key.clone(), mods.ctrl, mods.shift);
        if resp.double_clicked() && !mods.ctrl && !mods.shift {
            let _ = app.cmd_tx.send(Cmd::OpenDrawer {
                repo: row.key.0.clone(),
                number: row.key.1,
                refetch: true,
            });
        }
    }
    // hover 快捷按钮：打开 / pin / 看板 / 跳过（行右缘的小按钮区）
    // painter 绘制 + interact 注册热区：不参与布局——scope_builder/ui.put 会把
    // 子内容撑进行高（实测 hover 时下面所有行垂直位移的抖动根因）。
    // 显隐用 row_hovered（几何判定）：按钮热区在行 rect 内，移到按钮上不闪。
    if row_hovered {
        let btn = 20.0f32;
        let y = rect.center().y;
        let mut bx = rect.right() - 4.0 - btn;
        let [pin_tip, board_tip, reject_tip] =
            row_toggle_tooltips(row.pinned, row.on_board, row.rejected);
        let items = [
            ("↗", "inbox_open_browser", RowQuickAction::Open),
            ("P", pin_tip, RowQuickAction::Pin),
            ("+", board_tip, RowQuickAction::Board),
            ("×", reject_tip, RowQuickAction::Reject),
        ];
        for (glyph, tip, action) in items {
            let br =
                egui::Rect::from_center_size(egui::pos2(bx + btn / 2.0, y), egui::vec2(btn, btn));
            let r = ui.interact(
                br,
                egui::Id::unique(("row-qa", row.key.clone(), tip)),
                egui::Sense::click(),
            );
            if r.hovered() {
                ui.painter()
                    .rect_filled(br, 4.0, ui.visuals().widgets.active.bg_fill);
            } else {
                ui.painter()
                    .rect_filled(br, 4.0, ui.visuals().extreme_bg_color);
            }
            ui.painter().text(
                br.center(),
                Align2::CENTER_CENTER,
                glyph,
                small.clone(),
                ui.visuals().text_color(),
            );
            r.clone().on_hover_text(tr(lang, tip));
            if r.clicked() {
                let key = row.key.clone();
                match action {
                    RowQuickAction::Open => worker::open_pr_url(&app.app, &key.0, &key.1),
                    RowQuickAction::Pin => update_prs(
                        app,
                        vec![key],
                        vec![("pinned", serde_json::json!(i64::from(!row.pinned)))],
                    ),
                    RowQuickAction::Board => update_prs(
                        app,
                        vec![key],
                        vec![("on_board", serde_json::json!(i64::from(!row.on_board)))],
                    ),
                    RowQuickAction::Reject => {
                        let to = if row.rejected { "pending" } else { "rejected" };
                        update_prs(app, vec![key], vec![("status", serde_json::json!(to))]);
                    }
                }
            }
            bx -= btn + 2.0;
        }
    }
    // 先固定右键目标，再构造菜单：已选行保留多选，未选行切换为单选。
    resp.context_menu(|ui| {
        app.row_context(row.key.clone());
        context_menu(app, ui, lang);
    });
}
fn context_menu(app: &mut EguiApp, ui: &mut Ui, lang: &str) {
    let (n, all_pinned, all_on_board, all_rejected) = {
        let a = app.app.lock_recover();
        target_summary(&a)
    };
    if n <= 1
        && ui
            .button(format!("{} [o]", tr(lang, "inbox_open_browser")))
            .clicked()
    {
        worker::batch_open_browser(&app.app);
        ui.close();
    }
    ui.separator();
    for (v, key) in [
        (1, "ctx_priority_high"),
        (2, "ctx_priority_medium"),
        (3, "ctx_priority_low"),
        (0, "ctx_priority_clear"),
    ] {
        if ui.button(format!("{} [{v}]", tr(lang, key))).clicked() {
            batch_set_priority(app, v);
            ui.close();
        }
    }
    if ui
        .button(format!(
            "{} [p]",
            if all_pinned {
                tr(lang, "ctx_unpin")
            } else {
                tr(lang, "tip_pin")
            }
        ))
        .clicked()
    {
        batch_toggle(app, "pinned", all_pinned);
        ui.close();
    }
    if ui
        .button(if all_on_board {
            tr(lang, "ctx_remove_board")
        } else {
            tr(lang, "detail_add_board")
        })
        .clicked()
    {
        batch_toggle(app, "on_board", all_on_board);
        ui.close();
    }
    if ui
        .button(if all_rejected {
            tr(lang, "ctx_restore")
        } else {
            tr(lang, "ctx_skip")
        })
        .clicked()
    {
        batch_set_status(app, if all_rejected { "pending" } else { "rejected" });
        ui.close();
    }
    ui.separator();
    if ui.button(tr(lang, "btn_review_start")).clicked() {
        batch_run_review(app);
        ui.close();
    }
    if ui.button(tr(lang, "ctx_copy_links")).clicked() {
        if let Some(text) = worker::copy_links_text(&app.app) {
            let _ = app.cmd_tx.send(Cmd::CopyLinks(text));
        }
        ui.close();
    }
    // 「复制到档案…」（多选优先，否则当前行；含评审记录，目标已有行整行跳过）
    if ui.button(tr(lang, "ctx_copy_to_profile")).clicked() {
        app.open_copy_picker();
        ui.close();
    }
    // 删除：仅 local 档案（远程档案的行归服务端插件管）；墓碑防刷新复活
    let is_local = app.app.lock_recover().cfg.active_profile == "local";
    if ui
        .add_enabled(is_local, egui::Button::new(tr(lang, "ctx_delete_prs")))
        .on_disabled_hover_text(tr(lang, "tip_delete_local_only"))
        .clicked()
    {
        app.delete_selected();
        ui.close();
    }
    if is_local {
        let n = app.app.lock_recover().tombstone_count;
        if n > 0
            && ui
                .button(trf(lang, "ctx_clear_tombstones", &[&n.to_string()]))
                .clicked()
        {
            let _ = app.cmd_tx.send(Cmd::ClearTombstones);
            ui.close();
        }
    }
    ui.separator();
    if ui
        .button(format!("{} [Esc]", tr(lang, "ctx_clear_selection")))
        .clicked()
    {
        app.clear_multi_selection();
        ui.close();
    }
}

// ── 模态弹窗：URL 导入 / 复制目标档案选择 / 删除确认 ──

pub fn import_url_window(app: &mut EguiApp, ctx: &egui::Context) {
    if !app.import_url_open {
        return;
    }
    let lang = app.lang();
    let mut open = true;
    let mut submit = false;
    let mut cancel = false;
    egui::Window::new(tr(&lang, "import_url_title"))
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
        .open(&mut open)
        .show(ctx, |ui| {
            ui.weak(tr(&lang, "import_url_hint"));
            ui.add_space(6.0);
            let response = ui.add(
                egui::TextEdit::singleline(&mut app.import_url_buf)
                    .id(egui::Id::unique("import-url"))
                    .hint_text(tr(&lang, "import_url_placeholder"))
                    .desired_width(480.0),
            );
            let enter = (response.has_focus() || response.lost_focus())
                && ui.input(|i| i.key_pressed(egui::Key::Enter));
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if ui.button(tr(&lang, "import_url_submit")).clicked() || enter {
                    submit = true;
                }
                if ui.button(tr(&lang, "cancel")).clicked() {
                    cancel = true;
                }
            });
        });
    if submit {
        let input = app.import_url_buf.clone();
        app.import_pr_url(&input);
    }
    if !open || cancel {
        app.import_url_open = false;
    }
}

/// 「复制到档案…」目标选择弹层：列出全部档案 − 当前档案；点中即走 worker 复制。
pub fn copy_picker_window(app: &mut EguiApp, ctx: &egui::Context) {
    if !app.copy_picker_open {
        return;
    }
    let lang = app.lang();
    let (names, active) = {
        let a = app.app.lock_recover();
        (a.cfg.profile_names(), a.cfg.active_profile.clone())
    };
    let targets: Vec<String> = names.into_iter().filter(|n| *n != active).collect();
    let mut open = true;
    let mut picked: Option<String> = None;
    egui::Window::new(tr(&lang, "copy_picker_title"))
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
        .open(&mut open)
        .show(ctx, |ui| {
            ui.weak(tr(&lang, "copy_picker_hint"));
            ui.add_space(6.0);
            if targets.is_empty() {
                ui.weak(tr(&lang, "copy_picker_empty"));
            }
            for t in &targets {
                if ui.button(t).clicked() {
                    picked = Some(t.clone());
                }
            }
        });
    if let Some(t) = picked {
        app.copy_to_profile(&t);
    } else if !open {
        app.copy_picker_open = false;
    }
}

/// 「删除…」确认框：数量 + 前 5 个标题；删除是不可逆操作，必须显式确认。
pub fn delete_confirm_window(app: &mut EguiApp, ctx: &egui::Context) {
    let Some(items) = app.delete_confirm.clone() else {
        return;
    };
    let lang = app.lang();
    let mut open = true;
    let mut confirm = false;
    let mut cancel = false;
    egui::Window::new(tr(&lang, "delete_confirm_title"))
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
        .open(&mut open)
        .show(ctx, |ui| {
            ui.label(trf(
                &lang,
                "delete_confirm_body",
                &[&items.len().to_string()],
            ));
            ui.add_space(4.0);
            for (_, n, t) in items.iter().take(5) {
                ui.monospace(format!("#{n}  {t}"));
            }
            if items.len() > 5 {
                ui.weak(trf(
                    &lang,
                    "delete_confirm_more",
                    &[&(items.len() - 5).to_string()],
                ));
            }
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                let del = egui::Button::new(tr(&lang, "ctx_delete_prs"))
                    .fill(egui::Color32::from_rgb(0xb8, 0x2e, 0x2e));
                if ui.add(del).clicked() {
                    confirm = true;
                }
                if ui.button(tr(&lang, "cancel")).clicked() {
                    cancel = true;
                }
            });
        });
    if confirm {
        app.delete_confirm = None;
        let keys: Vec<(String, i64)> = items
            .iter()
            .map(|(repo, number, _)| (repo.clone(), *number))
            .collect();
        if app.panel.as_ref().is_some_and(|panel| {
            keys.iter()
                .any(|(repo, number)| panel.repo == *repo && panel.number == *number)
        }) {
            app.panel = None;
        }
        {
            let mut a = app.app.lock_recover();
            a.selection.retain(|key| !keys.contains(key));
            if a.selected.as_ref().is_some_and(|key| keys.contains(key)) {
                a.selected = None;
            }
        }
        let _ = app.cmd_tx.send(Cmd::DeletePrs { keys });
    } else if !open || cancel {
        app.delete_confirm = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sort_specs_cover_columns_and_assignees_start_ascending() {
        for col in COL_SPECS {
            assert!(
                pr_desk_rs::col_sort_spec(col.id).is_some(),
                "缺少 {} 的排序规格",
                col.id
            );
        }
        let assignees = pr_desk_rs::col_sort_spec("assignees").unwrap();
        assert!(pr_desk_rs::next_sort_direction("upd", false, assignees));
        assert!(!pr_desk_rs::next_sort_direction(
            "assignees",
            true,
            assignees
        ));
        assert!(pr_desk_rs::next_sort_direction(
            "assignees",
            false,
            assignees
        ));
    }

    #[test]
    fn quality_zero_is_rendered_and_high_score_text_uses_shared_threshold() {
        assert_eq!(quality_score_text(0.0), "0.0");
        let threshold = pr_desk_rs::reviewer::HIGH_QUALITY_THRESHOLD;
        assert_eq!(high_score_label(), format!("★≥{threshold:.0}"));
        for lang in ["zh", "en"] {
            let tooltip = high_score_tooltip(lang);
            assert!(tooltip.contains(&format!("≥{threshold:.1}")), "{tooltip}");
            assert!(!tooltip.contains("{0}"), "{tooltip}");
        }
    }

    #[test]
    fn row_tooltips_describe_reverse_actions() {
        assert_eq!(
            row_toggle_tooltips(false, false, false),
            ["tip_pin", "detail_add_board", "tip_reject"]
        );
        assert_eq!(
            row_toggle_tooltips(true, true, true),
            ["ctx_unpin", "ctx_remove_board", "ctx_restore"]
        );
    }

    #[test]
    fn menu_summary_uses_the_same_single_and_multi_targets() {
        let rows = vec![
            serde_json::json!({"repo": "o/r", "number": 1, "pinned": 1, "on_board": 1, "status": "rejected"}),
            serde_json::json!({"repo": "o/r", "number": 2, "pinned": 1, "on_board": 1, "status": "pending"}),
        ];
        let single = vec![("o/r".to_string(), 1)];
        assert_eq!(summarize_targets(&rows, &single), (1, true, true, true));
        let multi = vec![("o/r".to_string(), 1), ("o/r".to_string(), 2)];
        assert_eq!(summarize_targets(&rows, &multi), (2, true, true, false));
        assert_eq!(summarize_targets(&rows, &[]), (0, false, false, false));
    }

    #[test]
    fn header_zones_symmetric_and_disjoint() {
        // 中间列（两侧都有把手）：文字区左右各让 8px，把手区以边界为中心对称
        let cell = egui::Rect::from_min_size(egui::pos2(100.0, 0.0), egui::vec2(110.0, 22.0));
        let text = header_text_zone(cell, true, true);
        let handle = header_handle_zone(cell.right(), cell);
        assert!(
            text.intersect(handle).area() <= 0.0,
            "文字区与把手区不得有面积重叠"
        );
        assert!(
            (handle.center().x - cell.right()).abs() < 0.01,
            "把手以列边界为中心"
        );
        assert!((handle.width() - HANDLE_W).abs() < 0.01);
        // 文字区中心 = 列中心（对称让位）
        assert!((text.center().x - cell.center().x).abs() < 0.01);
        // 本列文字区右缘 + 把手 + 下一列文字区左缘：链式不重叠
        let next =
            egui::Rect::from_min_size(egui::pos2(cell.right(), 0.0), egui::vec2(110.0, 22.0));
        let next_text = header_text_zone(next, true, true);
        assert!(
            handle.intersect(next_text).area() <= 0.0,
            "把手区与下一列文字区不得有面积重叠"
        );
        assert!(
            (text.right() - (handle.left())).abs() < 0.01,
            "文字区右缘 = 把手左缘"
        );
        assert!(
            (next_text.left() - handle.right()).abs() < 0.01,
            "下区左缘 = 把手右缘"
        );
    }

    #[test]
    fn pair_drag_compensates_clamps_and_reverses() {
        // Rev|CI 边界（i=6）：拖左 = Rev 变窄、CI 变宽，总量不变，其余列不动
        let mut w = default_col_widths();
        let before = w.clone();
        let d = apply_pair_drag(&mut w, 6, -20.0);
        assert!((d - -20.0).abs() < 0.01);
        assert!((w[6] - (before[6] - 20.0)).abs() < 0.01);
        assert!((w[7] - (before[7] + 20.0)).abs() < 0.01);
        for (j, (&a, &b)) in w.iter().zip(&before).enumerate() {
            if j != 6 && j != 7 {
                assert!((a - b).abs() < 0.01, "列 {j} 不应变化");
            }
        }
        // 拖右过极限：CI 只能让出 28px（60→min 32），位移被钳，不穿透
        let d = apply_pair_drag(&mut w, 6, 1000.0);
        assert!((d - 28.0).abs() < 0.01);
        assert!((w[7] - COL_SPECS[7].min_w).abs() < 0.01);
        // 到极限后反向拖能拖回来（钳制区间按当前宽度重算，无卡死态）
        let d = apply_pair_drag(&mut w, 6, -25.0);
        assert!((d - -25.0).abs() < 0.01);
        assert!((w[7] - (COL_SPECS[7].min_w + 25.0)).abs() < 0.01);
        // 反向也钳本列 min_w
        let d = apply_pair_drag(&mut w, 6, -1000.0);
        assert!((w[6] - COL_SPECS[6].min_w).abs() < 0.01);
        assert!(d < 0.0 && d > -1000.0, "位移被钳制");
    }

    #[test]
    fn semantic_colors_cover_all_size_levels_and_themes() {
        for dark in [false, true] {
            let colors =
                ["XS", "S", "M", "L", "XL"].map(|size| size_badge_colors(size, dark).unwrap());
            for (i, (bg, fg)) in colors.iter().enumerate() {
                assert_ne!(bg, fg, "标签底色与文字色必须区分");
                for (_, other_fg) in colors.iter().skip(i + 1) {
                    assert_ne!(fg, other_fg, "不同体量必须使用不同颜色");
                }
            }
            assert!(size_badge_colors("", dark).is_none());
            let (adds, dels) = diff_count_colors(dark);
            assert_ne!(adds, dels);
        }
    }

    #[test]
    fn col_layout_monotonic_and_min_widths() {
        let widths = default_col_widths();
        for total in [800.0, 1280.0, 2000.0] {
            let layout = col_layout(total, &widths);
            assert_eq!(layout.len(), COL_SPECS.len());
            for i in 1..layout.len() {
                assert!(
                    layout[i].0 >= layout[i - 1].0 + layout[i - 1].1 - 0.01,
                    "列 {i} 与前列重叠（total={total}）"
                );
            }
            for (i, c) in COL_SPECS.iter().enumerate() {
                assert!(
                    layout[i].1 >= c.min_w - 0.01,
                    "列 {} 宽度 {} 小于最小 {}（total={total}）",
                    c.id,
                    layout[i].1,
                    c.min_w
                );
            }
        }
    }
}
