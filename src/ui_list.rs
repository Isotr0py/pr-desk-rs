//! Desktop PR workbench: navigation, readable grouped rows and explicit batch selection.

use std::time::Instant;

use egui::{Align2, Color32, FontId, RichText, Ui};
use pr_desk_rs::i18n::{tr, trf};

use crate::state::*;
use crate::ui_components::{
    accent, ci_color, disclosure_header, empty_state, inline_error, loading_state, metric_text,
    score_tint, score_tone,
};
use crate::ui_list_model::{GroupMode, ListDensity, build_view, list_layout};
use crate::{EguiApp, worker};

pub fn search_id() -> egui::Id {
    egui::Id::unique("search-box")
}

fn high_score_tooltip(lang: &str) -> String {
    let threshold = format!("{:.1}", pr_desk_rs::reviewer::HIGH_QUALITY_THRESHOLD);
    trf(lang, "high_score_tooltip", &[&threshold])
}

pub fn top_bar(app: &mut EguiApp, ui: &mut Ui) {
    egui::Panel::top("top_bar").show(ui, |ui| {
        ui.horizontal_wrapped(|ui| {
            let (lang, refreshing, syncing, assigned_syncing, sync_enabled) = {
                let a = app.app.lock_recover();
                (
                    a.cfg.language.clone(),
                    a.gh_refreshing,
                    a.sync_inflight,
                    a.assigned_sync_inflight,
                    a.cfg.active_sync().is_some(),
                )
            };
            ui.label(
                RichText::new("PR")
                    .strong()
                    .color(accent(ui.visuals().dark_mode)),
            );
            ui.label(RichText::new("PR Desk").size(16.0).strong());
            ui.weak("Review workspace");
            ui.separator();

            let (total, unread) = {
                let a = app.app.lock_recover();
                (
                    a.total,
                    a.inbox
                        .iter()
                        .filter(|row| row["unread"].as_bool() == Some(true))
                        .count(),
                )
            };
            for (index, key) in ["tab_list", "tab_inbox"].into_iter().enumerate() {
                let label = if index == 0 {
                    format!("{}  {total}", tr(&lang, key))
                } else if unread > 0 {
                    format!("{}  {unread}", tr(&lang, key))
                } else {
                    tr(&lang, key).to_string()
                };
                if ui.selectable_label(app.view_mode == index, label).clicked()
                    && app.view_mode != index
                {
                    app.view_mode = index;
                    if index == 1 {
                        app.inbox_loading = true;
                        let _ = app.cmd_tx.send(Cmd::FetchInbox);
                    }
                }
            }
            ui.separator();

            if ui
                .add_enabled(!refreshing, egui::Button::new(tr(&lang, "tb_refresh")))
                .on_hover_text(tr(&lang, "refresh_tooltip"))
                .clicked()
            {
                app.list_error.clear();
                app.list_loading = true;
                app.last_poll = Instant::now();
                let mut a = app.app.lock_recover();
                a.gh_refreshing = true;
                drop(a);
                let _ = app.cmd_tx.send(Cmd::RefreshGithub);
            }
            if refreshing {
                ui.add(egui::Spinner::new());
            }
            if ui
                .add_enabled(
                    sync_enabled && !syncing,
                    egui::Button::new(tr(&lang, "tb_sync")),
                )
                .on_hover_text(if sync_enabled {
                    tr(&lang, "sync_tooltip")
                } else {
                    tr(&lang, "cfg_sync_off")
                })
                .clicked()
            {
                let mut a = app.app.lock_recover();
                a.sync_inflight = true;
                drop(a);
                let _ = app.cmd_tx.send(Cmd::Sync);
            }
            if syncing {
                ui.add(egui::Spinner::new());
            }
            if ui
                .add_enabled(
                    !assigned_syncing,
                    egui::Button::new(tr(&lang, "tb_sync_assigned")),
                )
                .on_hover_text(tr(&lang, "sync_assigned_tooltip"))
                .clicked()
            {
                let mut a = app.app.lock_recover();
                a.assigned_sync_inflight = true;
                drop(a);
                let _ = app.cmd_tx.send(Cmd::SyncAssigned);
            }
            if assigned_syncing {
                ui.add(egui::Spinner::new());
            }
            if ui
                .button(
                    RichText::new(format!("+ {}", tr(&lang, "import_pr")))
                        .color(accent(ui.visuals().dark_mode)),
                )
                .on_hover_text(tr(&lang, "import_url_tooltip"))
                .clicked()
            {
                app.open_import_url();
                ui.memory_mut(|memory| memory.request_focus(egui::Id::unique("import-url")));
            }
            ui.separator();

            let active = app.app.lock_recover().cfg.active_profile.clone();
            let active_label = if active == "local" {
                tr(&lang, "source_local").to_string()
            } else {
                active.clone()
            };
            egui::ComboBox::from_id_salt("profile-switcher")
                .selected_text(active_label)
                .show_ui(ui, |ui| {
                    for profile in &app.profile_names {
                        let text = if profile == "local" {
                            tr(&lang, "source_local").to_string()
                        } else {
                            profile.clone()
                        };
                        if ui.selectable_label(active == *profile, text).clicked()
                            && active != *profile
                        {
                            let _ = app.cmd_tx.send(Cmd::SwitchProfile(profile.clone()));
                        }
                    }
                })
                .response
                .on_hover_text(tr(&lang, "source_switcher_tooltip"));
            if let Some(quota) = *app.app.lock_recover().rate_limit.lock_recover() {
                ui.weak(format!("GitHub {quota}"));
            }
            let dark = ui.visuals().dark_mode;
            if ui
                .button(if dark { "☀" } else { "☾" })
                .on_hover_text(tr(&lang, "theme_menu_tooltip"))
                .clicked()
            {
                app.theme_toggled(ui.ctx());
            }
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

pub fn status_bar(app: &EguiApp, ui: &mut Ui) {
    egui::Panel::bottom("status_bar").show(ui, |ui| {
        ui.horizontal_wrapped(|ui| {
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
            });
        });
    });
}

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

fn target_summary(app: &App) -> (usize, bool, bool, bool) {
    summarize_targets(&app.rows, &effective_targets(app))
}

pub fn selection_bar(app: &mut EguiApp, ui: &mut Ui) {
    let (n, all_pinned, all_on_board, all_rejected, has_checked) = {
        let a = app.app.lock_recover();
        let (n, pinned, board, rejected) = target_summary(&a);
        (n, pinned, board, rejected, !a.selection.is_empty())
    };
    if !has_checked || n == 0 {
        return;
    }
    let lang = app.lang();
    egui::Frame::new()
        .fill(accent(ui.visuals().dark_mode).gamma_multiply(0.10))
        .corner_radius(6.0)
        .inner_margin(egui::Margin::symmetric(8, 5))
        .show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.strong(format!(
                    "{}{}{}",
                    tr(&lang, "selbar_count_pre"),
                    n,
                    tr(&lang, "selbar_count_post")
                ));
                if app.batch_pending {
                    ui.spinner();
                }
                egui::ComboBox::from_id_salt("sel-prio")
                    .selected_text(tr(&lang, "ctx_priority"))
                    .show_ui(ui, |ui| {
                        for (value, key) in [
                            (1, "ctx_priority_high"),
                            (2, "ctx_priority_medium"),
                            (3, "ctx_priority_low"),
                            (0, "ctx_priority_clear"),
                        ] {
                            if ui.button(format!("{} [{value}]", tr(&lang, key))).clicked() {
                                batch_set_priority(app, value);
                            }
                        }
                    });
                egui::ComboBox::from_id_salt("sel-status")
                    .selected_text(tr(&lang, "detail_status"))
                    .show_ui(ui, |ui| {
                        for (status, key) in [
                            ("pending", "status_pending"),
                            ("reviewed", "status_reviewed"),
                            ("rejected", "status_rejected"),
                        ] {
                            if ui.button(tr(&lang, key)).clicked() {
                                batch_set_status(app, status);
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
                    batch_toggle_field(app, "pinned");
                }
                if ui
                    .button(if all_on_board {
                        tr(&lang, "ctx_remove_board")
                    } else {
                        tr(&lang, "detail_add_board")
                    })
                    .clicked()
                {
                    batch_toggle_field(app, "on_board");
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
                egui::ComboBox::from_id_salt("sel-more")
                    .selected_text("⋯")
                    .show_ui(ui, |ui| {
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
                        if ui.button(tr(&lang, "inbox_open_browser")).clicked() {
                            worker::batch_open_browser(&app.app);
                        }
                        let is_local = app.app.lock_recover().cfg.active_profile == "local";
                        if ui
                            .add_enabled(is_local, egui::Button::new(tr(&lang, "ctx_delete_prs")))
                            .clicked()
                        {
                            app.delete_selected();
                        }
                    });
                if ui.button(tr(&lang, "ctx_clear_selection")).clicked() {
                    app.clear_multi_selection();
                }
            });
        });
}

fn batch_set_priority(app: &mut EguiApp, priority: i64) {
    let keys = { effective_targets(&app.app.lock_recover()) };
    if !keys.is_empty() {
        app.begin_batch_update();
        worker::batch_local_update(&app.app, &keys, "priority", priority);
    }
}

fn batch_set_status(app: &mut EguiApp, status: &str) {
    if !matches!(status, "rejected" | "reviewed" | "pending") {
        return;
    }
    let keys = { effective_targets(&app.app.lock_recover()) };
    if !keys.is_empty() {
        app.begin_batch_update();
        worker::batch_local_update(&app.app, &keys, "status", status);
    }
}

fn batch_toggle_field(app: &mut EguiApp, field: &str) {
    app.begin_batch_update();
    worker::batch_toggle(&app.app, field);
}

fn batch_run_review(app: &mut EguiApp) {
    let keys = { effective_targets(&app.app.lock_recover()) };
    if keys.is_empty() {
        return;
    }
    app.begin_batch_update();
    let n = keys.len();
    for (repo, number) in keys {
        let _ = app.cmd_tx.send(Cmd::RunReview { repo, number });
    }
    let lang = app.lang();
    worker::send_msg(Msg::Status(trf(&lang, "review_queued", &[&n.to_string()])));
}

#[derive(Clone)]
struct RowData {
    key: (String, i64),
    title: String,
    author: String,
    assignees: Vec<String>,
    turn: String,
    role: String,
    status: String,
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
}

impl RowData {
    fn from_row(row: &serde_json::Value, lang: &str) -> Self {
        Self {
            key: (
                row["repo"].as_str().unwrap_or("").to_string(),
                row["number"].as_i64().unwrap_or(0),
            ),
            title: row["title"].as_str().unwrap_or("").to_string(),
            author: row["author"].as_str().unwrap_or("").to_string(),
            assignees: assignees(row),
            turn: row["turn"].as_str().unwrap_or("").to_string(),
            role: row["role"].as_str().unwrap_or("").to_string(),
            status: row["status"].as_str().unwrap_or("pending").to_string(),
            review: row["review_decision"].as_str().unwrap_or("").to_string(),
            ci: row["ci_status"].as_str().unwrap_or("").to_string(),
            size: row["size_label"].as_str().unwrap_or("").to_string(),
            adds: row["additions"].as_i64().unwrap_or(0),
            dels: row["deletions"].as_i64().unwrap_or(0),
            importance: row["importance_score"]
                .as_f64()
                .filter(|score| score.is_finite()),
            score: row["score"].as_f64().filter(|score| score.is_finite()),
            age: rel_time(row["updated_at"].as_str().unwrap_or("")),
            activity: activity_text(row, lang),
            orgs: author_orgs(row),
            priority: row["priority"].as_i64().unwrap_or(0),
            pinned: row["pinned"].as_i64() == Some(1),
            on_board: row["on_board"].as_i64() == Some(1),
        }
    }

    fn repo(&self) -> &str {
        &self.key.0
    }
}

struct GroupData {
    key: String,
    title: String,
    collapsed: bool,
    rows: Vec<RowData>,
    keys: Vec<(String, i64)>,
}

struct ListSnapshot {
    groups: Vec<GroupData>,
    filtered_count: usize,
    high_quality: usize,
    selected: Option<(String, i64)>,
    checked: Vec<(String, i64)>,
    total_rows: usize,
}

fn snapshot(app: &EguiApp) -> ListSnapshot {
    let a = app.app.lock_recover();
    let groups = build_view(
        &a.rows,
        &a.filter,
        a.min_score,
        app.group_mode,
        &a.sort_col,
        a.sort_asc,
        &a.cfg.language,
        &a.collapsed,
    );
    let filtered_count = groups.iter().map(|group| group.rows.len()).sum();
    let groups = groups
        .into_iter()
        .map(|group| {
            let keys = group
                .rows
                .iter()
                .map(|index| {
                    let row = &a.rows[*index];
                    (
                        row["repo"].as_str().unwrap_or("").to_string(),
                        row["number"].as_i64().unwrap_or(0),
                    )
                })
                .collect::<Vec<_>>();
            let rows = if group.collapsed {
                Vec::new()
            } else {
                group
                    .rows
                    .iter()
                    .map(|index| RowData::from_row(&a.rows[*index], &a.cfg.language))
                    .collect()
            };
            GroupData {
                key: group.key,
                title: group.title,
                collapsed: group.collapsed,
                rows,
                keys,
            }
        })
        .collect();
    let high_quality = a
        .rows
        .iter()
        .filter(|row| {
            row["score"]
                .as_f64()
                .is_some_and(pr_desk_rs::reviewer::is_high_quality)
        })
        .count();
    ListSnapshot {
        groups,
        filtered_count,
        high_quality,
        selected: a.selected.clone(),
        checked: a.selection.clone(),
        total_rows: a.rows.len(),
    }
}

const SORT_COLUMNS: &[&str] = &[
    "upd",
    "score",
    "importance",
    "priority",
    "num",
    "title",
    "author",
    "assignees",
    "turn",
    "review",
    "ci",
    "size",
    "changes",
];

fn sort_label<'a>(column: &'a str, lang: &str) -> &'a str {
    match column {
        "upd" => tr(lang, "col_updated"),
        "score" => tr(lang, "col_quality"),
        "importance" => tr(lang, "col_importance"),
        "priority" => "P",
        "num" => "#",
        "title" => tr(lang, "col_title"),
        "author" => tr(lang, "col_author"),
        "assignees" => tr(lang, "col_assignees"),
        "turn" => tr(lang, "col_turn"),
        "review" => tr(lang, "col_review"),
        "ci" => "CI",
        "size" => tr(lang, "col_size"),
        "changes" => "+/-",
        other => other,
    }
}

fn list_toolbar(app: &mut EguiApp, ui: &mut Ui, snapshot: &ListSnapshot) {
    let lang = app.lang();
    ui.horizontal_wrapped(|ui| {
        ui.vertical(|ui| {
            ui.weak(tr(&lang, "review_queue"));
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(tr(&lang, "nav_pull_requests"))
                        .size(21.0)
                        .strong(),
                );
                ui.weak(snapshot.filtered_count.to_string());
            });
        });
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.colored_label(
                accent(ui.visuals().dark_mode),
                trf(
                    &lang,
                    "high_quality_summary",
                    &[&snapshot.high_quality.to_string()],
                ),
            );
        });
    });
    ui.add_space(8.0);
    ui.horizontal_wrapped(|ui| {
        let response = ui.add(
            egui::TextEdit::singleline(&mut app.filter_buf)
                .id(search_id())
                .hint_text(tr(&lang, "search_placeholder"))
                .desired_width((ui.available_width() - 150.0).max(180.0)),
        );
        if response.changed() {
            let mut a = app.app.lock_recover();
            a.filter = app.filter_buf.clone();
            drop(a);
            app.refresh_list_view();
        }
        if !app.filter_buf.is_empty()
            && ui
                .button("✕")
                .on_hover_text(tr(&lang, "clear_search"))
                .clicked()
        {
            app.filter_buf.clear();
            let mut a = app.app.lock_recover();
            a.filter.clear();
            drop(a);
            app.refresh_list_view();
        } else if app.filter_buf.is_empty() {
            ui.weak("/");
        }
        let mut high = app.app.lock_recover().min_score > 0.0;
        if ui
            .toggle_value(&mut high, tr(&lang, "quality_filter"))
            .on_hover_text(high_score_tooltip(&lang))
            .changed()
        {
            let mut a = app.app.lock_recover();
            a.min_score = if high {
                pr_desk_rs::reviewer::HIGH_QUALITY_THRESHOLD as f32
            } else {
                0.0
            };
            drop(a);
            app.refresh_list_view();
        }
    });
    ui.add_space(6.0);
    ui.horizontal_wrapped(|ui| {
        ui.weak(tr(&lang, "group_by"));
        egui::ComboBox::from_id_salt("group-mode")
            .selected_text(tr(&lang, app.group_mode.label_key()))
            .show_ui(ui, |ui| {
                for mode in [
                    GroupMode::Status,
                    GroupMode::Repository,
                    GroupMode::Priority,
                ] {
                    if ui
                        .selectable_label(app.group_mode == mode, tr(&lang, mode.label_key()))
                        .clicked()
                    {
                        app.group_mode = mode;
                        app.refresh_list_view();
                    }
                }
            });
        ui.weak(tr(&lang, "sort_by"));
        let (sort_col, sort_asc) = {
            let a = app.app.lock_recover();
            (a.sort_col.clone(), a.sort_asc)
        };
        egui::ComboBox::from_id_salt("sort-mode")
            .selected_text(sort_label(&sort_col, &lang))
            .show_ui(ui, |ui| {
                for column in SORT_COLUMNS {
                    if ui
                        .selectable_label(sort_col == *column, sort_label(column, &lang))
                        .clicked()
                    {
                        app.set_sort_column(column);
                    }
                }
            });
        let direction = if sort_asc { "▲" } else { "▼" };
        let tooltip = tr(&lang, if sort_asc { "sort_asc" } else { "sort_desc" });
        if ui.button(direction).on_hover_text(tooltip).clicked() {
            app.toggle_sort_direction();
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.weak(if snapshot.checked.is_empty() {
                trf(&lang, "total_count", &[&snapshot.total_rows.to_string()])
            } else {
                trf(
                    &lang,
                    "selected_count",
                    &[&snapshot.checked.len().to_string()],
                )
            });
        });
    });
}

pub fn pr_list_view(app: &mut EguiApp, ui: &mut Ui) {
    let lang = app.lang();
    let snapshot = snapshot(app);
    egui::CentralPanel::default().show(ui, |ui| {
        egui::ScrollArea::vertical()
            .id_salt("pr-list-scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                list_toolbar(app, ui, &snapshot);
                ui.add_space(6.0);
                selection_bar(app, ui);
                if !app.list_error.is_empty() {
                    inline_error(ui, &app.list_error.clone());
                    ui.add_space(6.0);
                }
                if app.list_loading && snapshot.total_rows == 0 {
                    loading_state(ui, tr(&lang, "list_loading"));
                    return;
                }
                if snapshot.groups.is_empty() {
                    if !app.list_error.is_empty() {
                        if ui.button(tr(&lang, "retry")).clicked() {
                            app.list_error.clear();
                            app.list_loading = true;
                            let mut a = app.app.lock_recover();
                            a.gh_refreshing = true;
                            drop(a);
                            let _ = app.cmd_tx.send(Cmd::RefreshGithub);
                        }
                    } else if !app.filter_buf.trim().is_empty()
                        || app.app.lock_recover().min_score > 0.0
                    {
                        empty_state(
                            ui,
                            tr(&lang, "empty_filtered_title"),
                            tr(&lang, "empty_filtered_hint"),
                        );
                    } else {
                        empty_state(ui, tr(&lang, "empty_no_pr"), tr(&lang, "import_url_hint"));
                    }
                    return;
                }
                for group in &snapshot.groups {
                    group_view(app, ui, group, &snapshot, &lang);
                }
            });
        list_footer(app, ui);
    });
}

fn list_footer(app: &EguiApp, ui: &mut Ui) {
    let lang = app.lang();
    ui.separator();
    ui.horizontal_wrapped(|ui| {
        let local = app.app.lock_recover().cfg.active_sync().is_none();
        ui.weak(if local {
            tr(&lang, "sb_local_mode")
        } else {
            tr(&lang, "live_updates")
        });
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let repos = app.app.lock_recover().cfg.repos.len();
            ui.weak(trf(
                &lang,
                "version_repos",
                &[env!("CARGO_PKG_VERSION"), &repos.to_string()],
            ));
        });
    });
}

fn group_view(
    app: &mut EguiApp,
    ui: &mut Ui,
    group: &GroupData,
    snapshot: &ListSnapshot,
    lang: &str,
) {
    ui.add_space(4.0);
    ui.horizontal(|ui| {
        if disclosure_header(
            ui,
            RichText::new(format!("{}  {}", group.title, group.keys.len())).strong(),
            !group.collapsed,
        )
        .clicked()
        {
            app.group_toggled(&group.key);
        }
        let all =
            !group.keys.is_empty() && group.keys.iter().all(|key| snapshot.checked.contains(key));
        let some = group.keys.iter().any(|key| snapshot.checked.contains(key));
        let glyph = if all {
            "☑"
        } else if some {
            "▣"
        } else {
            "☐"
        };
        if ui
            .button(glyph)
            .on_hover_text(tr(lang, "group_select"))
            .clicked()
        {
            app.group_checked(group.keys.clone(), !all);
        }
    });
    if !group.collapsed {
        for row in &group.rows {
            pr_row(app, ui, row, snapshot, lang);
        }
    }
}

struct RowLayout {
    checkbox: egui::Rect,
    main: egui::Rect,
    meta: egui::Rect,
    extra_meta: Option<egui::Rect>,
    status: Option<egui::Rect>,
    review: Option<egui::Rect>,
    importance: egui::Rect,
    quality: egui::Rect,
    updated: Option<egui::Rect>,
    pin: egui::Rect,
    open: egui::Rect,
}

fn row_layout(rect: egui::Rect) -> RowLayout {
    let layout = list_layout(rect.width());
    let x = rect.left();
    let checkbox = egui::Rect::from_min_size(
        egui::pos2(x + 3.0, rect.center().y - 9.0),
        egui::vec2(20.0, 18.0),
    );
    let mut cursor = x + 30.0;
    let pin = egui::Rect::from_min_size(
        egui::pos2(rect.right() - 30.0, rect.top() + 8.0),
        egui::vec2(26.0, 26.0),
    );
    let open = egui::Rect::from_min_size(
        egui::pos2(rect.right() - 30.0, rect.top() + 40.0),
        egui::vec2(26.0, 26.0),
    );
    cursor += 0.0;
    let mut right = rect.right() - 36.0;
    let updated = layout.separate_updated.then(|| {
        right -= 88.0;
        egui::Rect::from_min_size(egui::pos2(right, rect.top() + 16.0), egui::vec2(82.0, 50.0))
    });
    let quality = {
        right -= 48.0;
        egui::Rect::from_min_size(egui::pos2(right, rect.top() + 26.0), egui::vec2(44.0, 26.0))
    };
    let importance = {
        right -= 48.0;
        egui::Rect::from_min_size(egui::pos2(right, rect.top() + 26.0), egui::vec2(44.0, 26.0))
    };
    let review = layout.separate_status.then(|| {
        right -= 118.0;
        egui::Rect::from_min_size(
            egui::pos2(right, rect.top() + 16.0),
            egui::vec2(110.0, 52.0),
        )
    });
    let status = layout.separate_status.then(|| {
        right -= 94.0;
        egui::Rect::from_min_size(egui::pos2(right, rect.top() + 16.0), egui::vec2(86.0, 52.0))
    });
    let main_right = (right - 8.0).max(cursor + 160.0);
    let main = egui::Rect::from_min_max(
        egui::pos2(cursor, rect.top() + 6.0),
        egui::pos2(main_right, rect.top() + 44.0),
    );
    let meta = egui::Rect::from_min_max(
        egui::pos2(cursor, rect.top() + 46.0),
        egui::pos2(main_right, rect.top() + 65.0),
    );
    let extra_meta = (layout.density != ListDensity::Wide).then(|| {
        egui::Rect::from_min_max(
            egui::pos2(cursor, rect.top() + 68.0),
            egui::pos2(rect.right() - 38.0, rect.bottom() - 4.0),
        )
    });
    RowLayout {
        checkbox,
        main,
        meta,
        extra_meta,
        status,
        review,
        importance,
        quality,
        updated,
        pin,
        open,
    }
}

pub(crate) fn ellipsize(ui: &Ui, text: &str, font: FontId, max_w: f32) -> String {
    let measure = |ui: &Ui, value: String| {
        ui.fonts_mut(|fonts| {
            fonts
                .layout_no_wrap(value, font.clone(), Color32::WHITE)
                .rect
                .width()
        })
    };
    if measure(ui, text.to_string()) <= max_w {
        return text.into();
    }
    let ellipsis = measure(ui, "…".into());
    let mut output = String::new();
    let mut width = 0.0;
    for character in text.chars() {
        let next = measure(ui, character.to_string());
        if width + next + ellipsis > max_w {
            break;
        }
        output.push(character);
        width += next;
    }
    output.push('…');
    output
}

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

fn paint_badge(ui: &Ui, rect: egui::Rect, text: &str, color: Color32) {
    let painter = ui.painter().with_clip_rect(rect);
    painter.rect_filled(rect, 5.0, color.gamma_multiply(0.12));
    painter.rect_stroke(
        rect,
        5.0,
        egui::Stroke::new(1.0, color.gamma_multiply(0.35)),
        egui::StrokeKind::Inside,
    );
    painter.text(
        rect.center(),
        Align2::CENTER_CENTER,
        ellipsize(ui, text, FontId::proportional(11.0), rect.width() - 4.0),
        FontId::proportional(11.0),
        color,
    );
}

fn status_text(row: &RowData, lang: &str) -> String {
    tr(
        lang,
        match row.status.as_str() {
            "reviewed" => "status_reviewed",
            "rejected" => "status_rejected",
            "failed" => "status_failed",
            "merged" => "state_merged",
            "closed" => "state_closed",
            _ => "status_pending",
        },
    )
    .into()
}

fn metadata(row: &RowData, lang: &str, include_secondary: bool, compact: bool) -> String {
    let mut parts = vec![format!("{}  #{}", row.repo(), row.key.1)];
    if row.priority != 0 {
        parts.push(crate::ui_list_model::priority_label(row.priority, lang));
    }
    if !row.orgs.is_empty() {
        parts.push(row.orgs.join("/"));
    }
    if !row.author.is_empty() {
        parts.push(row.author.clone());
    }
    if !row.assignees.is_empty() {
        parts.push(format!("→ {}", row.assignees.join(", ")));
    }
    if !row.role.is_empty() {
        parts.push(row.role.clone());
    }
    if include_secondary {
        parts.push(status_text(row, lang));
        if row.on_board {
            parts.push(tr(lang, "on_board").into());
        }
        parts.push(if row.ci.is_empty() {
            tr(lang, "no_ci").into()
        } else {
            row.ci.clone()
        });
        parts.push(if row.review.is_empty() {
            tr(lang, "no_review_decision").into()
        } else {
            row.review.clone()
        });
    }
    if compact {
        if !row.age.is_empty() {
            parts.push(row.age.clone());
        }
        parts.push(format!("+{}/-{}", row.adds, row.dels));
    }
    if !row.turn.is_empty() {
        parts.push(format!("{}: {}", tr(lang, "col_turn"), row.turn));
    }
    if !row.size.is_empty() {
        parts.push(row.size.clone());
    }
    if !row.activity.is_empty() {
        parts.push(row.activity.clone());
    }
    parts.join("  ·  ")
}

fn pr_row(app: &mut EguiApp, ui: &mut Ui, row: &RowData, snapshot: &ListSnapshot, lang: &str) {
    let height = list_layout(ui.available_width()).row_height;
    let (rect, response) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), height),
        egui::Sense::click(),
    );
    let selected = snapshot.selected.as_ref() == Some(&row.key);
    let checked = snapshot.checked.contains(&row.key);
    let hovered = ui.rect_contains_pointer(rect);
    let background = if selected {
        accent(ui.visuals().dark_mode).gamma_multiply(0.16)
    } else if checked {
        accent(ui.visuals().dark_mode).gamma_multiply(0.08)
    } else if hovered {
        ui.visuals().widgets.hovered.bg_fill
    } else {
        Color32::TRANSPARENT
    };
    ui.painter().rect_filled(rect, 5.0, background);
    if selected {
        ui.painter().rect_filled(
            egui::Rect::from_min_size(rect.min, egui::vec2(2.0, rect.height())),
            1.0,
            accent(ui.visuals().dark_mode),
        );
    }
    if response.has_focus() {
        ui.painter().rect_stroke(
            rect,
            5.0,
            ui.visuals().selection.stroke,
            egui::StrokeKind::Inside,
        );
    }
    if app.scroll_to.as_ref() == Some(&row.key) {
        response.scroll_to_me(Some(egui::Align::Center));
        app.scroll_to = None;
    }

    let layout = row_layout(rect);
    let mut checked_value = checked;
    let checkbox = ui.put(layout.checkbox, egui::Checkbox::new(&mut checked_value, ""));
    if checkbox.changed() {
        app.row_checked(row.key.clone(), checked_value);
    }

    let title = if row.pinned {
        format!("▲ {}", row.title)
    } else {
        row.title.clone()
    };
    ui.put(
        layout.main,
        egui::Label::new(RichText::new(title).size(14.0).strong()).wrap(),
    );
    paint_cell(
        ui,
        layout.meta,
        &metadata(row, lang, false, false),
        FontId::proportional(11.0),
        ui.visuals().weak_text_color(),
    );
    if let Some(extra) = layout.extra_meta {
        paint_cell(
            ui,
            extra,
            &metadata(row, lang, true, layout.updated.is_none()),
            FontId::proportional(11.0),
            ui.visuals().weak_text_color(),
        );
    }

    if let Some(status) = layout.status {
        let color = crate::ui_components::state_color(&row.status, ui.visuals().dark_mode);
        paint_badge(
            ui,
            egui::Rect::from_min_size(status.min, egui::vec2(status.width(), 24.0)),
            &status_text(row, lang),
            color,
        );
        if row.on_board {
            paint_cell(
                ui,
                egui::Rect::from_min_size(
                    egui::pos2(status.left(), status.top() + 28.0),
                    egui::vec2(status.width(), 20.0),
                ),
                tr(lang, "on_board"),
                FontId::proportional(11.0),
                ui.visuals().weak_text_color(),
            );
        }
    }
    if let Some(review) = layout.review {
        let ci = if row.ci.is_empty() {
            tr(lang, "no_ci")
        } else {
            &row.ci
        };
        paint_cell(
            ui,
            egui::Rect::from_min_size(review.min, egui::vec2(review.width(), 24.0)),
            ci,
            FontId::proportional(11.0),
            ci_color(&row.ci),
        );
        let decision = if row.review.is_empty() {
            tr(lang, "no_review_decision")
        } else {
            &row.review
        };
        paint_cell(
            ui,
            egui::Rect::from_min_size(
                egui::pos2(review.left(), review.top() + 27.0),
                egui::vec2(review.width(), 24.0),
            ),
            decision,
            FontId::proportional(11.0),
            ui.visuals().weak_text_color(),
        );
    }
    paint_badge(
        ui,
        layout.importance,
        &metric_text(row.importance),
        score_tint(score_tone(row.importance), ui.visuals().dark_mode),
    );
    paint_badge(
        ui,
        layout.quality,
        &metric_text(row.score),
        score_tint(score_tone(row.score), ui.visuals().dark_mode),
    );
    if let Some(updated) = layout.updated {
        paint_cell(
            ui,
            egui::Rect::from_min_size(updated.min, egui::vec2(updated.width(), 24.0)),
            &row.age,
            FontId::proportional(11.0),
            ui.visuals().weak_text_color(),
        );
        paint_cell(
            ui,
            egui::Rect::from_min_size(
                egui::pos2(updated.left(), updated.top() + 26.0),
                egui::vec2(updated.width(), 24.0),
            ),
            &format!("↑{} ↓{}", row.adds, row.dels),
            FontId::monospace(11.0),
            ui.visuals().weak_text_color(),
        );
    }

    let pin_tip = if row.pinned {
        tr(lang, "ctx_unpin")
    } else {
        tr(lang, "tip_pin")
    };
    let pin = ui.interact(
        layout.pin,
        egui::Id::unique(("row-pin", row.key.clone())),
        egui::Sense::click(),
    );
    paint_badge(
        ui,
        layout.pin,
        if row.pinned { "▲" } else { "P" },
        if row.pinned {
            accent(ui.visuals().dark_mode)
        } else {
            ui.visuals().weak_text_color()
        },
    );
    pin.clone().on_hover_text(pin_tip);
    if pin.clicked() {
        worker::toggle_field(&app.app, &row.key.0, row.key.1, "pinned");
    }
    let open = ui.interact(
        layout.open,
        egui::Id::unique(("row-open", row.key.clone())),
        egui::Sense::click(),
    );
    paint_badge(ui, layout.open, "↗", ui.visuals().weak_text_color());
    open.clone().on_hover_text(tr(lang, "inbox_open_browser"));
    if open.clicked() {
        worker::open_pr_url(&app.app, &row.key.0, &row.key.1);
    }

    if response.clicked() {
        response.request_focus();
        let modifiers = ui.ctx().input(|input| input.modifiers);
        app.row_clicked(row.key.clone(), modifiers.ctrl, modifiers.shift);
    }
    response.context_menu(|ui| {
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
    for (value, key) in [
        (1, "ctx_priority_high"),
        (2, "ctx_priority_medium"),
        (3, "ctx_priority_low"),
        (0, "ctx_priority_clear"),
    ] {
        if ui.button(format!("{} [{value}]", tr(lang, key))).clicked() {
            batch_set_priority(app, value);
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
        batch_toggle_field(app, "pinned");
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
        batch_toggle_field(app, "on_board");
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
    if ui.button(tr(lang, "ctx_copy_to_profile")).clicked() {
        app.open_copy_picker();
        ui.close();
    }
    let is_local = app.app.lock_recover().cfg.active_profile == "local";
    if ui
        .add_enabled(is_local, egui::Button::new(tr(lang, "ctx_delete_prs")))
        .clicked()
    {
        app.delete_selected();
        ui.close();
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
            ui.weak(tr(&lang, "import_url_help"));
            ui.add_space(6.0);
            ui.label(tr(&lang, "import_url_label"));
            let response = ui.add_enabled(
                !app.import_pending,
                egui::TextEdit::singleline(&mut app.import_url_buf)
                    .id(egui::Id::unique("import-url"))
                    .hint_text(tr(&lang, "import_url_placeholder"))
                    .desired_width(480.0),
            );
            let enter = !app.import_pending
                && !app.import_url_buf.trim().is_empty()
                && (response.has_focus() || response.lost_focus())
                && ui.input(|input| input.key_pressed(egui::Key::Enter));
            if !app.import_error.is_empty() {
                inline_error(ui, &app.import_error.clone());
            }
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                let label = if app.import_pending {
                    tr(&lang, "importing")
                } else {
                    tr(&lang, "import_url_submit")
                };
                if ui
                    .add_enabled(
                        !app.import_pending && !app.import_url_buf.trim().is_empty(),
                        egui::Button::new(label),
                    )
                    .clicked()
                    || enter
                {
                    submit = true;
                }
                if app.import_pending {
                    ui.spinner();
                }
                if ui
                    .add_enabled(!app.import_pending, egui::Button::new(tr(&lang, "cancel")))
                    .clicked()
                {
                    cancel = true;
                }
            });
        });
    if submit {
        let input = app.import_url_buf.clone();
        app.import_pr_url(&input);
    }
    if !app.import_pending && (!open || cancel) {
        app.import_url_open = false;
    }
}

pub fn copy_picker_window(app: &mut EguiApp, ctx: &egui::Context) {
    if !app.copy_picker_open {
        return;
    }
    let lang = app.lang();
    let (names, active) = {
        let a = app.app.lock_recover();
        (a.cfg.profile_names(), a.cfg.active_profile.clone())
    };
    let targets: Vec<String> = names.into_iter().filter(|name| *name != active).collect();
    let mut open = true;
    let mut picked = None;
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
            for target in &targets {
                if ui.button(target).clicked() {
                    picked = Some(target.clone());
                }
            }
        });
    if let Some(target) = picked {
        app.copy_to_profile(&target);
    } else if !open {
        app.copy_picker_open = false;
    }
}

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
            for (_, number, title) in items.iter().take(5) {
                ui.monospace(format!("#{number}  {title}"));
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
                if ui
                    .add(
                        egui::Button::new(tr(&lang, "ctx_delete_prs"))
                            .fill(Color32::from_rgb(0xb8, 0x2e, 0x2e)),
                    )
                    .clicked()
                {
                    confirm = true;
                }
                if ui.button(tr(&lang, "cancel")).clicked() {
                    cancel = true;
                }
            });
        });
    if confirm {
        app.confirm_delete();
    } else if !open || cancel {
        app.delete_confirm = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn priority_labels_keep_the_existing_storage_contract() {
        assert_eq!(crate::ui_list_model::priority_label(0, "en"), "—");
        assert_eq!(crate::ui_list_model::priority_label(1, "en"), "P0");
        assert_eq!(crate::ui_list_model::priority_label(2, "en"), "P1");
        assert_eq!(crate::ui_list_model::priority_label(3, "en"), "P2");
    }

    #[test]
    fn menu_summary_uses_single_and_multi_targets() {
        let rows = vec![
            serde_json::json!({"repo":"o/r","number":1,"pinned":1,"on_board":1,"status":"rejected"}),
            serde_json::json!({"repo":"o/r","number":2,"pinned":1,"on_board":1,"status":"pending"}),
        ];
        assert_eq!(
            summarize_targets(&rows, &[("o/r".into(), 1)]),
            (1, true, true, true)
        );
        assert_eq!(
            summarize_targets(&rows, &[("o/r".into(), 1), ("o/r".into(), 2)]),
            (2, true, true, false)
        );
    }
}
