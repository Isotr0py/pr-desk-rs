//! GitHub notification inbox and its PR preview.

use egui::{RichText, Ui};
use pr_desk_rs::i18n::{tr, trf};

use crate::state::*;
use crate::ui_components::{
    accent, badge, empty_state, inline_error, loading_state, section, section_heading,
};
use crate::{EguiApp, ui_detail, worker};

pub fn inbox_view(app: &mut EguiApp, ui: &mut Ui) {
    let lang = app.lang();
    egui::CentralPanel::default().show(ui, |ui| {
        egui::ScrollArea::vertical()
            .id_salt("inbox-scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                let (repos, filter, all, page, has_more, loading_more) = {
                    let a = app.app.lock_recover();
                    let mut repos: Vec<String> = a
                        .inbox
                        .iter()
                        .filter_map(|row| {
                            row["repo"]
                                .as_str()
                                .filter(|repo| !repo.is_empty())
                                .map(str::to_string)
                        })
                        .collect();
                    repos.sort();
                    repos.dedup();
                    (
                        repos,
                        a.inbox_filter.clone(),
                        a.inbox_all,
                        a.inbox_page,
                        a.inbox_has_more,
                        a.inbox_loading_more,
                    )
                };
                ui.horizontal_wrapped(|ui| {
                    ui.vertical(|ui| {
                        ui.weak(tr(&lang, "inbox_eyebrow"));
                        ui.label(
                            RichText::new(tr(&lang, "inbox_heading"))
                                .size(24.0)
                                .strong(),
                        );
                        ui.weak(tr(&lang, "inbox_subtitle"));
                    });
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui
                            .add_enabled(
                                !app.inbox_loading,
                                egui::Button::new(tr(&lang, "tb_refresh")),
                            )
                            .clicked()
                        {
                            app.inbox_loading = true;
                            let _ = app.cmd_tx.send(Cmd::FetchInbox);
                        }
                        let unread = app
                            .app
                            .lock_recover()
                            .inbox_view
                            .iter()
                            .filter(|row| row["unread"].as_bool() == Some(true))
                            .count();
                        let confirm = app.mar_confirm.is_some();
                        let label = if confirm {
                            tr(&lang, "inbox_mark_all_read_confirm")
                        } else {
                            tr(&lang, "inbox_mark_all_read")
                        };
                        if ui
                            .add_enabled(unread > 0, egui::Button::new(label))
                            .clicked()
                        {
                            match app.mar_confirm {
                                Some(started) if started.elapsed().as_secs() < 3 => {
                                    app.mar_confirm = None;
                                    let _ = app.cmd_tx.send(Cmd::MarkAllNotifsRead);
                                }
                                _ => app.mar_confirm = Some(std::time::Instant::now()),
                            }
                        }
                    });
                });
                if let Some(started) = app.mar_confirm {
                    if started.elapsed().as_secs() >= 3 {
                        app.mar_confirm = None;
                    } else {
                        ui.ctx()
                            .request_repaint_after(std::time::Duration::from_millis(500));
                    }
                }
                ui.add_space(12.0);
                let (all_rows, unread_rows) = {
                    let a = app.app.lock_recover();
                    let all = a.inbox_view.len();
                    let unread = a
                        .inbox_view
                        .iter()
                        .filter(|row| row["unread"].as_bool() == Some(true))
                        .count();
                    (all, unread)
                };
                ui.horizontal_wrapped(|ui| {
                    for (show_all, label, count) in [
                        (true, tr(&lang, "inbox_all"), all_rows),
                        (false, tr(&lang, "inbox_unread"), unread_rows),
                    ] {
                        if ui
                            .selectable_label(all == show_all, format!("{label}  {count}"))
                            .clicked()
                            && all != show_all
                        {
                            {
                                let mut a = app.app.lock_recover();
                                a.inbox_all = show_all;
                                a.inbox_page = 1;
                                a.inbox_has_more = false;
                            }
                            app.inbox_loading = true;
                            let _ = app.cmd_tx.send(Cmd::FetchInbox);
                        }
                    }
                    let current_label = if filter.is_empty() {
                        tr(&lang, "inbox_filter_all").to_string()
                    } else {
                        filter.clone()
                    };
                    egui::ComboBox::from_id_salt("inbox-repo-filter")
                        .selected_text(current_label)
                        .show_ui(ui, |ui| {
                            if ui
                                .selectable_label(filter.is_empty(), tr(&lang, "inbox_filter_all"))
                                .clicked()
                            {
                                set_repo_filter(app, "");
                            }
                            for repo in &repos {
                                if ui.selectable_label(filter == *repo, repo).clicked() {
                                    set_repo_filter(app, repo);
                                }
                            }
                        });
                    ui.weak(trf(&lang, "inbox_page", &[&page.to_string()]));
                    if app.inbox_loading {
                        ui.spinner();
                    }
                });
                ui.add_space(8.0);

                if app.app.lock_recover().cfg.token().is_none() {
                    empty_state(
                        ui,
                        tr(&lang, "inbox_needs_token_title"),
                        tr(&lang, "inbox_needs_token_hint"),
                    );
                    return;
                }
                let rows = app.app.lock_recover().inbox_view.clone();
                if app.inbox_loading && rows.is_empty() {
                    loading_state(ui, tr(&lang, "inbox_loading"));
                    return;
                }
                let rows: Vec<_> = rows
                    .into_iter()
                    .filter(|row| all || row["unread"].as_bool() == Some(true))
                    .collect();
                if rows.is_empty() {
                    if !filter.is_empty() {
                        empty_state(
                            ui,
                            &trf(&lang, "inbox_no_repo", &[&filter]),
                            tr(&lang, "inbox_no_repo_hint"),
                        );
                    } else if !all {
                        empty_state(
                            ui,
                            tr(&lang, "inbox_caught_up"),
                            tr(&lang, "inbox_unread_empty"),
                        );
                    } else {
                        empty_state(
                            ui,
                            tr(&lang, "inbox_empty_title"),
                            tr(&lang, "inbox_empty_hint"),
                        );
                    }
                    return;
                }
                section(ui, |ui| {
                    for (index, row) in rows.iter().enumerate() {
                        inbox_row(app, ui, row, index, &lang);
                        if index + 1 < rows.len() {
                            ui.separator();
                        }
                    }
                });
                if has_more {
                    ui.add_space(10.0);
                    ui.vertical_centered(|ui| {
                        if ui
                            .add_enabled(
                                !loading_more,
                                egui::Button::new(tr(&lang, "inbox_load_more")),
                            )
                            .clicked()
                        {
                            let _ = app.cmd_tx.send(Cmd::FetchInboxMore);
                        }
                        if loading_more {
                            ui.weak(tr(&lang, "inbox_loading"));
                        }
                    });
                }
            });
    });
}

fn set_repo_filter(app: &mut EguiApp, filter: &str) {
    {
        let mut a = app.app.lock_recover();
        a.inbox_filter = filter.to_string();
        a.inbox_view = inbox_filtered(&a);
    }
    app.inbox_sel = None;
}

fn open_notification(app: &EguiApp, row: &serde_json::Value, lang: &str) {
    let url = row["url"].as_str().unwrap_or("");
    if url.is_empty() {
        return;
    }
    if row["unread"].as_bool() == Some(true)
        && let Some(id) = row["id"].as_str().filter(|id| !id.is_empty())
    {
        let _ = app.cmd_tx.send(Cmd::MarkNotifRead(id.to_string()));
    }
    if let Err(error) = open::that(url) {
        worker::send_msg(Msg::Status(trf(
            lang,
            "open_browser_failed",
            &[&error.to_string()],
        )));
    }
}

fn notification_added(app: &EguiApp, row: &serde_json::Value) -> bool {
    if row["added"].as_bool() == Some(true) {
        return true;
    }
    if row["kind"].as_str() != Some("PullRequest") {
        return false;
    }
    let repo = row["repo"].as_str().unwrap_or("");
    let url = row["url"].as_str().unwrap_or("");
    notif_url_number(url).is_some_and(|number| {
        app.app
            .lock_recover()
            .db
            .pr_exists(repo, number)
            .unwrap_or(true)
    })
}

fn inbox_row(app: &mut EguiApp, ui: &mut Ui, row: &serde_json::Value, index: usize, lang: &str) {
    let repo = row["repo"].as_str().unwrap_or("");
    let title = row["title"].as_str().unwrap_or("");
    let kind = row["kind"].as_str().unwrap_or("");
    let url = row["url"].as_str().unwrap_or("");
    let unread = row["unread"].as_bool().unwrap_or(false);
    let model_index = app
        .app
        .lock_recover()
        .inbox_view
        .iter()
        .position(|candidate| candidate["id"] == row["id"])
        .unwrap_or(index);
    let detail = app.app.lock_recover().inbox_detail.clone();
    let selected = if let Some((selected_repo, _, _, detail_url)) = &detail {
        selected_repo == repo && !url.is_empty() && *detail_url == url
    } else {
        app.inbox_sel == Some(model_index)
    };
    let response = egui::Frame::new()
        .fill(if selected || unread {
            accent(ui.visuals().dark_mode).gamma_multiply(if selected { 0.16 } else { 0.08 })
        } else {
            egui::Color32::TRANSPARENT
        })
        .corner_radius(6.0)
        .inner_margin(egui::Margin::symmetric(8, 8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                ui.colored_label(
                    accent(ui.visuals().dark_mode),
                    if unread { "●" } else { "○" },
                );
                ui.strong(repo);
                ui.weak(notif_kind_label(lang, kind));
                ui.weak(notif_reason_label(
                    lang,
                    row["reason"].as_str().unwrap_or(""),
                ));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui
                        .small_button("↗")
                        .on_hover_text(tr(lang, "inbox_open_browser"))
                        .clicked()
                    {
                        open_notification(app, row, lang);
                    }
                    if unread
                        && ui
                            .small_button("✓")
                            .on_hover_text(tr(lang, "inbox_mark_read"))
                            .clicked()
                    {
                        if let Some(id) = row["id"].as_str().filter(|id| !id.is_empty()) {
                            let _ = app.cmd_tx.send(Cmd::MarkNotifRead(id.to_string()));
                        }
                    }
                    let added = notification_added(app, row);
                    if kind == "PullRequest"
                        && !added
                        && ui.small_button(tr(lang, "inbox_add_queue")).clicked()
                    {
                        app.inbox_add_review(model_index);
                    }
                });
            });
            let title_response = ui.add(
                egui::Label::new(RichText::new(title).size(14.0).strong())
                    .wrap()
                    .sense(egui::Sense::click()),
            );
            if title_response.clicked() {
                app.inbox_activated(model_index);
            }
            ui.horizontal_wrapped(|ui| {
                let state = row["state"].as_str().unwrap_or("");
                if !state.is_empty() {
                    badge(
                        ui,
                        state,
                        ui_detail::state_color(state, ui.visuals().dark_mode),
                    );
                }
                ui.weak(rel_time(row["updated_at"].as_str().unwrap_or("")));
                if notification_added(app, row) {
                    ui.weak(tr(lang, "inbox_added"));
                }
            });
        })
        .response;
    response.context_menu(|ui| {
        if kind == "PullRequest" && ui.button(tr(&lang, "inbox_add_queue")).clicked() {
            app.inbox_add_review(model_index);
            ui.close();
        }
        if ui.button(tr(&lang, "inbox_open_browser")).clicked() {
            open_notification(app, row, lang);
            ui.close();
        }
        if unread && ui.button(tr(&lang, "inbox_mark_read")).clicked() {
            if let Some(id) = row["id"].as_str().filter(|id| !id.is_empty()) {
                let _ = app.cmd_tx.send(Cmd::MarkNotifRead(id.to_string()));
            }
            ui.close();
        }
    });
}

pub fn notif_preview(app: &mut EguiApp, ui: &mut Ui) {
    if !app.nd_open {
        return;
    }
    if ui.available_width() <= 1080.0 {
        egui::CentralPanel::default().show(ui, |ui| {
            notif_preview_body(app, ui);
        });
    } else {
        egui::Panel::right("notif-detail")
            .resizable(true)
            .default_size(460.0)
            .size_range(320.0..=720.0)
            .show(ui, |ui| {
                notif_preview_body(app, ui);
            });
    }
}

fn notif_preview_body(app: &mut EguiApp, ui: &mut Ui) {
    let lang = app.lang();
    ui.horizontal_wrapped(|ui| {
        ui.with_layout(egui::Layout::right_to_left(egui::Align::TOP), |ui| {
            if ui.small_button("✕").clicked() {
                app.close_inbox_preview();
            }
        });
    });
    let title = if app.nd_title.is_empty() {
        tr(&lang, "inbox_not_selected")
    } else {
        &app.nd_title
    };
    ui.add(egui::Label::new(RichText::new(title).size(17.0).strong()).wrap());
    ui.horizontal_wrapped(|ui| {
        badge(
            ui,
            notif_kind_label(&lang, &app.nd_kind),
            ui.visuals().weak_text_color(),
        );
        if !app.nd_state.is_empty() {
            badge(
                ui,
                &app.nd_state,
                ui_detail::state_color(&app.nd_state, ui.visuals().dark_mode),
            );
        }
    });
    ui.horizontal_wrapped(|ui| {
        if ui.button(tr(&lang, "inbox_open_browser")).clicked() {
            app.inbox_open_browser();
        }
        let added = app.app.lock_recover().inbox_added;
        if app.nd_kind == "PullRequest" {
            if added {
                ui.weak(tr(&lang, "inbox_added"));
            } else if ui.button(tr(&lang, "inbox_add_queue")).clicked() {
                if let Some(index) = app.inbox_sel {
                    app.inbox_add_review(index);
                }
            }
        }
    });
    ui.separator();
    let tabs = [tr(&lang, "tab_conversation"), tr(&lang, "tab_files")];
    ui.horizontal(|ui| {
        for (index, label) in tabs.into_iter().enumerate() {
            if ui.selectable_label(app.nd_tab == index, label).clicked() {
                app.nd_tab = index;
            }
        }
    });
    ui.separator();
    if !app.nd_error.is_empty() {
        inline_error(ui, &app.nd_error.clone());
        if ui.button(tr(&lang, "retry")).clicked() {
            if let Some(index) = app.inbox_sel {
                app.inbox_activated(index);
            }
        }
    }
    if app.nd_loading {
        loading_state(ui, tr(&lang, "inbox_loading"));
        return;
    }
    egui::ScrollArea::vertical()
        .id_salt(("nd-tab", app.nd_epoch, app.nd_tab))
        .auto_shrink([false, false])
        .show(ui, |ui| {
            if app.nd_tab == 0 {
                section_heading(
                    ui,
                    tr(&lang, "tab_conversation"),
                    Some(trf(
                        &lang,
                        "entries_count",
                        &[&app.nd_convo.len().to_string()],
                    )),
                );
                if app.nd_convo.is_empty() {
                    empty_state(
                        ui,
                        tr(&lang, "convo_empty_title"),
                        tr(&lang, "inbox_convo_empty_hint"),
                    );
                } else {
                    for entry in app.nd_convo.clone() {
                        ui.horizontal_wrapped(|ui| {
                            ui_detail::avatar_chip(ui, &entry.author);
                            ui.strong(if entry.author.is_empty() {
                                tr(&lang, "unknown_author")
                            } else {
                                &entry.author
                            });
                            badge(ui, &entry.kind, ui.visuals().weak_text_color());
                            let time = ui.weak(if entry.time.is_empty() {
                                "—"
                            } else {
                                &entry.time
                            });
                            if !entry.timestamp.is_empty() {
                                time.on_hover_text(&entry.timestamp);
                            }
                        });
                        if entry.text.is_empty() {
                            ui.weak(tr(&lang, "no_text_content"));
                        } else {
                            egui_commonmark::CommonMarkViewer::new().show(
                                ui,
                                &mut app.md_cache,
                                &entry.text,
                            );
                        }
                        ui.separator();
                    }
                }
            } else {
                if app.nd_diff_loading {
                    loading_state(ui, tr(&lang, "diff_loading"));
                }
                if !app.nd_diff_error.is_empty() {
                    inline_error(ui, &app.nd_diff_error.clone());
                    if ui.button(tr(&lang, "retry")).clicked() {
                        app.retry_inbox_diff();
                    }
                }
                if !app.nd_diff.is_empty() {
                    let mut files = std::mem::take(&mut app.nd_diff);
                    ui_detail::diff_view(ui, &mut files, &lang, "nd");
                    app.nd_diff = files;
                } else if !app.nd_diff_loading {
                    ui_detail::files_tab(ui, &app.nd_files, &lang);
                }
            }
        });
}
