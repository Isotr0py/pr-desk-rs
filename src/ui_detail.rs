//! PR detail overlay, tabs and virtualized diff rendering.

use egui::{Color32, FontId, RichText, Ui};
use pr_desk_rs::diffview::LineKind;
use pr_desk_rs::i18n::{tr, trf};

use crate::state::*;
use crate::ui_components::{
    self, AvatarKind, accent, badge, disclosure_header, empty_state, inline_error, loading_state,
    metric_text, progress_bar, score_tint, score_tone, section, section_heading,
};
use crate::ui_detail_model::{
    CheckRow, DIFF_PAGE_SIZE, ImportanceGroupView, diff_page, elapsed_text, importance_group_color,
    importance_group_views, importance_score_note, importance_summary_segments,
    localized_check_rows, quality_dimension_label, quality_dimensions_title,
    quality_provenance_labels, quality_score_text,
};
use crate::{EguiApp, worker};

pub use crate::ui_components::{ci_color, kind_color, score_color, severity_color, state_color};
pub use crate::ui_detail_model::parse_files_json;

const DIFF_LINE_H: f32 = 20.0;
const DETAIL_BREAKPOINT: f32 = 1080.0;

pub fn avatar_chip(ui: &mut Ui, author: &str) {
    ui_components::avatar(ui, author, 20.0, AvatarKind::User);
}

fn selected_row(app: &EguiApp, repo: &str, number: i64) -> Option<serde_json::Value> {
    let a = app.app.lock_recover();
    find_row(&a, repo, number).map(|index| a.rows[index].clone())
}

fn detail_stale(app: &EguiApp, panel: &PanelData) -> bool {
    selected_row(app, &panel.repo, panel.number)
        .and_then(|row| row["head_sha"].as_str().map(str::to_string))
        .is_some_and(|head| panel.is_stale_for(&head))
}

fn detail_url(repo: &str, number: i64) -> String {
    format!("https://github.com/{repo}/pull/{number}")
}

fn show_detail_content(app: &mut EguiApp, ui: &mut Ui) {
    let lang = app.lang();
    if app.panel.is_none() {
        ui.with_layout(egui::Layout::right_to_left(egui::Align::TOP), |ui| {
            if ui
                .small_button("✕")
                .on_hover_text(tr(&lang, "detail_close"))
                .clicked()
            {
                app.close_pr_panel();
            }
        });
        section(ui, |ui| {
            if app.panel_loading {
                loading_state(ui, tr(&lang, "detail_loading"));
            } else {
                empty_state(
                    ui,
                    tr(&lang, "detail_load_failed"),
                    tr(&lang, "select_pr_hint"),
                );
                if !app.panel_error.is_empty() {
                    inline_error(ui, &app.panel_error.clone());
                }
                if ui.button(tr(&lang, "retry")).clicked() {
                    app.refresh_detail();
                }
            }
        });
        return;
    }

    let panel = app.panel.clone().unwrap();
    let stale = detail_stale(app, &panel);
    detail_header(app, ui, &panel, stale, &lang);
    detail_properties(app, ui, &panel, &lang);
    detail_tabs(app, ui, &panel, &lang);
    if !app.panel_error.is_empty() {
        inline_error(ui, &app.panel_error.clone());
    }
    let sid = format!(
        "detail-scroll-{}#{}-{}",
        panel.repo, panel.number, app.panel_tab
    );
    if app.panel_tab == 5 {
        detail_tab_body(app, ui, &panel, &lang);
    } else {
        egui::ScrollArea::vertical()
            .id_salt(sid)
            .auto_shrink([false, false])
            .show(ui, |ui| {
                detail_tab_body(app, ui, &panel, &lang);
            });
    }
    detail_footer(app, ui, &panel, &lang);
}

pub fn detail_panel(app: &mut EguiApp, ui: &mut Ui) {
    if !app.detail_is_open() {
        return;
    }
    let narrow = ui.available_width() <= DETAIL_BREAKPOINT;
    if narrow || app.detail_focused {
        egui::CentralPanel::default().show(ui, |ui| {
            show_detail_content(app, ui);
        });
        return;
    }

    let root = ui.max_rect();
    let width = (root.width() * 0.82).clamp(320.0, 1040.0);
    let backdrop = ui.interact(
        root,
        egui::Id::unique("detail-backdrop"),
        egui::Sense::click(),
    );
    ui.painter()
        .rect_filled(root, 0.0, Color32::from_rgba_unmultiplied(3, 6, 12, 110));
    if backdrop.clicked() {
        app.close_pr_panel();
        return;
    }
    egui::Area::new(egui::Id::unique("pr-detail-overlay"))
        .order(egui::Order::Middle)
        .fixed_pos(egui::pos2(root.right() - width, root.top()))
        .default_size(egui::vec2(width, root.height()))
        .show(ui.ctx(), |ui| {
            ui.set_min_size(egui::vec2(width, root.height()));
            ui.set_max_size(egui::vec2(width, root.height()));
            egui::Frame::new()
                .fill(ui.visuals().panel_fill)
                .stroke(ui.visuals().window_stroke)
                .inner_margin(egui::Margin::same(10))
                .show(ui, |ui| {
                    show_detail_content(app, ui);
                });
        });
}

fn detail_header(app: &mut EguiApp, ui: &mut Ui, panel: &PanelData, stale: bool, lang: &str) {
    let repo = panel.repo.clone();
    let number = panel.number;
    ui.horizontal_wrapped(|ui| {
        ui.colored_label(accent(ui.visuals().dark_mode), "↗");
        ui_components::avatar(
            ui,
            repo.split('/').next().unwrap_or(""),
            20.0,
            AvatarKind::Org,
        );
        ui.strong(&repo);
        ui.weak(format!("#{number}"));
        let state_label = match panel.state.as_str() {
            "merged" => tr(lang, "state_merged"),
            "closed" => tr(lang, "state_closed"),
            _ => tr(lang, "state_open"),
        };
        badge(
            ui,
            state_label,
            state_color(&panel.state, ui.visuals().dark_mode),
        );
        if stale {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.colored_label(Color32::YELLOW, tr(lang, "updating"));
            });
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui
                .small_button("✕")
                .on_hover_text(tr(lang, "detail_close"))
                .clicked()
            {
                app.close_pr_panel();
            }
            let viewport_wide = ui.ctx().input(|input| {
                input
                    .viewport()
                    .inner_rect
                    .is_some_and(|rect| rect.width() > DETAIL_BREAKPOINT)
            });
            if viewport_wide {
                let label = if app.detail_focused { "⇙" } else { "⇗" };
                let tooltip = if app.detail_focused {
                    tr(lang, "detail_restore")
                } else {
                    tr(lang, "detail_expand")
                };
                if ui.small_button(label).on_hover_text(tooltip).clicked() {
                    app.detail_focused = !app.detail_focused;
                }
            }
            let refreshing = app.panel_loading;
            if ui
                .add_enabled(!refreshing, egui::Button::new("⟳").small())
                .on_hover_text(tr(lang, "detail_refresh"))
                .clicked()
            {
                app.refresh_detail();
            }
        });
    });
    ui.add_space(6.0);
    ui.add(egui::Label::new(RichText::new(&panel.title).size(19.0).strong()).wrap());
    ui.horizontal_wrapped(|ui| {
        avatar_chip(ui, &panel.author);
        if panel.author.is_empty() {
            ui.weak(tr(lang, "unknown_author"));
        } else {
            ui.weak(&panel.author);
        }
        let raw_updated = selected_row(app, &repo, number)
            .and_then(|row| row["updated_at"].as_str().map(str::to_string))
            .unwrap_or_default();
        let updated = if raw_updated.is_empty() {
            panel.updated.clone()
        } else {
            rel_time(&raw_updated)
        };
        ui.weak(format!(
            "{} {}",
            tr(lang, "updated_prefix"),
            if updated.is_empty() {
                "—".into()
            } else {
                updated
            }
        ));
        let short_head = panel.head_sha.chars().take(8).collect::<String>();
        ui.monospace(format!(
            "@{}",
            if short_head.is_empty() {
                "unknown".into()
            } else {
                short_head
            }
        ));
    });
    ui.add_space(8.0);
    ui.horizontal_wrapped(|ui| {
        let status = panel.review_status.as_str();
        let pending = matches!(status, "queued" | "running");
        let review_label = if status == "queued" {
            tr(lang, "review_status_queued")
        } else if status == "running" {
            tr(lang, "review_running")
        } else if panel.review.has {
            tr(lang, "review_again")
        } else {
            tr(lang, "btn_review_start")
        };
        if ui
            .add_enabled(!pending, egui::Button::new(review_label))
            .clicked()
        {
            app.start_standard_review();
        }
        if ui.button(tr(lang, "open_github")).clicked() {
            worker::open_pr_url(&app.app, &repo, &number);
        }
        if ui.button(tr(lang, "copy_url")).clicked() {
            let _ = app.cmd_tx.send(Cmd::CopyLinks(detail_url(&repo, number)));
        }
        if ui
            .button("⧉")
            .on_hover_text(tr(lang, "review_copy_tip"))
            .clicked()
        {
            let _ = app.cmd_tx.send(Cmd::CopyReview);
        }
        let pending_patch = app.detail_pending;
        if ui
            .add_enabled(
                !pending_patch,
                egui::Button::new(if panel.pinned {
                    tr(lang, "detail_pinned")
                } else {
                    tr(lang, "detail_pin")
                }),
            )
            .clicked()
        {
            worker::toggle_field(&app.app, &repo, number, "pinned");
            app.detail_pending = true;
            if let Some(panel) = app.panel.as_mut() {
                panel.pinned = !panel.pinned;
            }
        }
        if ui
            .add_enabled(
                !pending_patch,
                egui::Button::new(if panel.on_board {
                    tr(lang, "ctx_remove_board")
                } else {
                    tr(lang, "detail_add_board")
                }),
            )
            .clicked()
        {
            worker::toggle_field(&app.app, &repo, number, "on_board");
            app.detail_pending = true;
            if let Some(panel) = app.panel.as_mut() {
                panel.on_board = !panel.on_board;
            }
        }
    });
    ui.add_space(8.0);
}

fn detail_properties(app: &mut EguiApp, ui: &mut Ui, panel: &PanelData, lang: &str) {
    let status = selected_row(app, &panel.repo, panel.number)
        .and_then(|row| row["status"].as_str().map(str::to_string))
        .unwrap_or_else(|| "pending".into());
    ui.horizontal_wrapped(|ui| {
        ui.weak(tr(lang, "detail_status"));
        egui::ComboBox::from_id_salt("panel-status")
            .selected_text(tr(
                lang,
                match status.as_str() {
                    "reviewed" => "status_reviewed",
                    "rejected" => "status_rejected",
                    _ => "status_pending",
                },
            ))
            .show_ui(ui, |ui| {
                for (value, key) in [
                    ("pending", "status_pending"),
                    ("reviewed", "status_reviewed"),
                    ("rejected", "status_rejected"),
                ] {
                    if ui
                        .selectable_label(status == value, tr(lang, key))
                        .clicked()
                    {
                        worker::local_update(&app.app, &panel.repo, panel.number, "status", value);
                        app.detail_pending = true;
                    }
                }
            });
        ui.weak(tr(lang, "detail_priority"));
        egui::ComboBox::from_id_salt("panel-prio")
            .selected_text(if panel.priority == 0 {
                tr(lang, "priority_unset").to_string()
            } else {
                crate::ui_list_model::priority_label(panel.priority as i64, lang)
            })
            .show_ui(ui, |ui| {
                for (value, key) in [
                    (1, "ctx_priority_high"),
                    (2, "ctx_priority_medium"),
                    (3, "ctx_priority_low"),
                    (0, "ctx_priority_clear"),
                ] {
                    if ui
                        .selectable_label(panel.priority as i64 == value, tr(lang, key))
                        .clicked()
                    {
                        worker::local_update(
                            &app.app,
                            &panel.repo,
                            panel.number,
                            "priority",
                            value,
                        );
                        app.detail_pending = true;
                        if let Some(panel) = app.panel.as_mut() {
                            panel.priority = value as i32;
                        }
                    }
                }
            });
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let ci = if panel.ci.is_empty() {
                tr(lang, "no_ci")
            } else {
                &panel.ci
            };
            ui.colored_label(ci_color(&panel.ci), ci);
            if app.detail_pending {
                ui.spinner();
            }
        });
    });
    ui.separator();
}

fn detail_tabs(app: &mut EguiApp, ui: &mut Ui, panel: &PanelData, lang: &str) {
    let checks = localized_check_rows(&panel.checks_json, lang);
    let files = panel_files(panel, &app.diff_files);
    let tabs = [
        (tr(lang, "tab_overview").to_string(), None),
        (
            tr(lang, "tab_review").to_string(),
            Some(panel.review.comments.len()),
        ),
        (
            tr(lang, "tab_conversation").to_string(),
            Some(panel.convo.len()),
        ),
        (tr(lang, "tab_checks").to_string(), Some(checks.len())),
        (tr(lang, "tab_files").to_string(), Some(files.len())),
        (tr(lang, "tab_kimi").to_string(), None),
    ];
    egui::ScrollArea::horizontal()
        .id_salt("detail-tabs")
        .max_height(36.0)
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                for (index, (label, count)) in tabs.into_iter().enumerate() {
                    let label = match count.filter(|count| *count > 0) {
                        Some(count) => format!("{label}  {count}"),
                        None => label,
                    };
                    if ui.selectable_label(app.panel_tab == index, label).clicked()
                        && app.panel_tab != index
                    {
                        app.panel_tab = index;
                        app.panel_tab_changed(index, ui.ctx());
                    }
                }
            });
        });
    ui.separator();
}

fn detail_tab_body(app: &mut EguiApp, ui: &mut Ui, panel: &PanelData, lang: &str) {
    match app.panel_tab {
        0 => overview_tab(app, ui, panel, lang),
        1 => quality_tab(app, ui, &panel.review, lang),
        2 => convo_tab(app, ui, &panel.convo, lang),
        3 => {
            let checks = localized_check_rows(&panel.checks_json, lang);
            checks_tab(ui, &checks, lang);
        }
        4 => files_browser(app, ui, panel, lang),
        5 => kimi_session_tab(app, ui, lang),
        _ => overview_tab(app, ui, panel, lang),
    }
}

fn detail_footer(app: &EguiApp, ui: &mut Ui, panel: &PanelData, lang: &str) {
    ui.separator();
    ui.horizontal_wrapped(|ui| {
        ui.weak(format!("{} ", tr(lang, "head_prefix")));
        ui.monospace(if panel.head_sha.is_empty() {
            "unknown"
        } else {
            &panel.head_sha
        });
        let raw_updated = selected_row(app, &panel.repo, panel.number)
            .and_then(|row| row["updated_at"].as_str().map(str::to_string))
            .unwrap_or_else(|| panel.updated.clone());
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.weak(format!(
                "{} {}",
                tr(lang, "updated_prefix"),
                if raw_updated.is_empty() {
                    "—".into()
                } else {
                    raw_updated
                }
            ));
        });
    });
}

fn overview_tab(app: &mut EguiApp, ui: &mut Ui, panel: &PanelData, lang: &str) {
    importance_section(ui, &panel.importance, lang);
    ui.add_space(10.0);
    if panel.review.has {
        section(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.strong(tr(lang, "latest_review"));
                if ui.button(tr(lang, "open_review")).clicked() {
                    app.panel_tab = 1;
                    app.panel_tab_changed(1, ui.ctx());
                }
            });
            let summary = if panel.review.summary.is_empty() {
                tr(lang, "review_completed_no_summary")
            } else {
                &panel.review.summary
            };
            ui.add(egui::Label::new(summary).wrap());
        });
    }
}

fn importance_section(ui: &mut Ui, importance: &ImportanceProps, lang: &str) {
    let score = importance
        .score
        .filter(|score| score.is_finite())
        .map(|score| score as f64);
    let tone = score_tone(score);
    section(ui, |ui| {
        ui.horizontal_wrapped(|ui| {
            let color = score_tint(tone, ui.visuals().dark_mode);
            ui.label(
                RichText::new(metric_text(score))
                    .size(26.0)
                    .strong()
                    .color(color),
            );
            ui.weak("/10");
            ui.vertical(|ui| {
                ui.weak(tr(lang, "importance_title"));
                let headline = match score {
                    None => tr(lang, "importance_pending"),
                    Some(score) if score >= 8.0 => tr(lang, "importance_headline_high"),
                    Some(score) if score >= 5.0 => tr(lang, "importance_headline_medium"),
                    Some(_) => tr(lang, "importance_headline_low"),
                };
                ui.strong(headline);
            });
        });
        ui.weak(tr(lang, "importance_subtitle"));
        let method = if importance.method.starts_with("llm:") {
            tr(lang, "importance_method_llm").to_string()
        } else if importance.method.starts_with("llm_failed") {
            tr(lang, "importance_method_failed").to_string()
        } else if importance.method.is_empty() {
            tr(lang, "importance_method_rules").to_string()
        } else {
            importance.method.clone()
        };
        let version = if importance.version.is_empty() {
            tr(lang, "method_current")
        } else {
            &importance.version
        };
        ui.weak(format!("{method} · {version}"));
    });
    ui.add_space(10.0);
    let groups = importance_group_views(importance, lang);
    section(ui, |ui| {
        section_heading(
            ui,
            tr(lang, "importance_why"),
            Some(trf(
                lang,
                "importance_factor_count",
                &[&importance.factors.len().to_string()],
            )),
        );
        if groups.is_empty() {
            ui.weak(tr(lang, "importance_no_factors"));
            return;
        }
        importance_summary(ui, &groups, score, lang);
        for group in &groups {
            ui.add_space(8.0);
            ui.horizontal_wrapped(|ui| {
                ui.strong(&group.label);
                ui.weak(format!(
                    "{:+.1}/{:.1}",
                    group.points as f32 / 10.0,
                    group.max_points as f32 / 10.0
                ));
            });
            progress_bar(
                ui,
                group.fraction,
                importance_group_color(&group.group, ui.visuals().dark_mode),
                5.0,
            );
            for factor in &group.factors {
                let evidence = if factor.evidence.is_empty() {
                    &factor.rule_evidence
                } else {
                    &factor.evidence
                };
                if !evidence.is_empty() {
                    ui.weak(evidence);
                }
                if !factor.rule_evidence.is_empty()
                    && factor.rule_evidence.as_str() != evidence.as_str()
                {
                    ui.small(&factor.rule_evidence);
                }
            }
        }
        let raw_points = groups.iter().map(|group| group.points).sum::<i32>();
        if let Some(note) = importance_score_note(raw_points, lang) {
            ui.weak(note);
        }
    });
}

fn importance_summary(ui: &mut Ui, groups: &[ImportanceGroupView], score: Option<f64>, lang: &str) {
    let (track, _) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), 9.0), egui::Sense::hover());
    ui.painter()
        .rect_filled(track, 4.0, ui.visuals().extreme_bg_color);
    let segments = importance_summary_segments(groups);
    let mut left = track.left();
    for segment in segments {
        let group = &groups[segment.group_index];
        let width = track.width() * segment.fraction;
        let rect = egui::Rect::from_min_size(
            egui::pos2(left, track.top()),
            egui::vec2(width, track.height()),
        );
        ui.painter().rect_filled(
            rect,
            0.0,
            importance_group_color(&group.group, ui.visuals().dark_mode),
        );
        ui.interact(
            rect,
            egui::Id::unique(("importance-segment", &group.group)),
            egui::Sense::hover(),
        )
        .on_hover_text(format!(
            "{} {:+.1}",
            group.label,
            group.points as f32 / 10.0
        ));
        left += width;
    }
    ui.horizontal_wrapped(|ui| {
        for group in groups {
            ui.colored_label(
                importance_group_color(&group.group, ui.visuals().dark_mode),
                "●",
            );
            ui.weak(format!(
                "{} {:+.1}",
                group.label,
                group.points as f32 / 10.0
            ));
        }
        if score.is_some() {
            ui.strong(format!("= {}", metric_text(score)));
        } else {
            ui.weak(tr(lang, "importance_pending"));
        }
    });
}

fn quality_tab(app: &mut EguiApp, ui: &mut Ui, review: &ReviewProps, lang: &str) {
    let (status, progress) = app
        .panel
        .as_ref()
        .map(|panel| (panel.review_status.clone(), panel.review_progress.clone()))
        .unwrap_or_default();
    if !status.is_empty() || !progress.is_empty() {
        let error = status == "failed";
        let color = if error {
            kind_color(LineKind::Del, ui.visuals().dark_mode)
        } else {
            Color32::from_rgb(56, 139, 253)
        };
        section(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                if matches!(status.as_str(), "queued" | "running") {
                    ui.spinner();
                }
                let status_label = match status.as_str() {
                    "queued" => tr(lang, "review_status_queued"),
                    "running" => tr(lang, "review_running"),
                    "failed" => tr(lang, "status_failed"),
                    other => other,
                };
                ui.colored_label(color, status_label);
                if !progress.is_empty() {
                    ui.weak(&progress);
                }
                if status == "running" {
                    if let Some(started) = app.review_run_started {
                        ui.weak(elapsed_text(started.elapsed().as_secs()));
                    }
                    ui.ctx()
                        .request_repaint_after(std::time::Duration::from_secs(1));
                }
            });
        });
        ui.add_space(8.0);
    }
    if !review.has {
        empty_state(
            ui,
            tr(lang, "review_empty_title"),
            tr(lang, "review_empty_hint"),
        );
        if status != "running"
            && status != "queued"
            && ui.button(tr(lang, "btn_review_start")).clicked()
        {
            app.start_standard_review();
        }
        return;
    }

    section(ui, |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.label(
                RichText::new(quality_score_text(review.score))
                    .size(25.0)
                    .strong()
                    .color(score_tint(
                        score_tone(review.score.map(|score| score as f64)),
                        ui.visuals().dark_mode,
                    )),
            );
            ui.vertical(|ui| {
                ui.weak(tr(lang, "review_score_label"));
                ui.strong(if review.size_line.is_empty() {
                    tr(lang, "structured_review")
                } else {
                    &review.size_line
                });
                let reviewed = if review.reviewed_at.is_empty() {
                    tr(lang, "not_recorded")
                } else {
                    &review.reviewed_at
                };
                let version = if review.scoring_version.is_empty() {
                    tr(lang, "standard_scoring")
                } else {
                    &review.scoring_version
                };
                ui.weak(format!("{} · {}", reviewed, version));
            });
        });
        let current_head = app
            .panel
            .as_ref()
            .map(|panel| panel.head_sha.as_str())
            .unwrap_or("");
        let provenance = quality_provenance_labels(
            &review.scoring_version,
            &review.head_sha,
            current_head,
            lang,
        );
        if !provenance.is_empty() {
            ui.horizontal_wrapped(|ui| {
                for label in provenance {
                    ui.weak(format!("· {label}"));
                }
            });
        }
        ui.weak(format!(
            "Head {}",
            if review.head_sha.is_empty() {
                "unknown"
            } else {
                &review.head_sha
            }
        ));
    });
    if !review.flagged.is_empty() {
        ui.add_space(8.0);
        section(ui, |ui| {
            section_heading(ui, tr(lang, "review_flagged_title"), None);
            for flag in &review.flagged {
                ui.weak(format!("• {flag}"));
            }
        });
    }
    ui.add_space(8.0);
    section(ui, |ui| {
        section_heading(ui, tr(lang, "review_summary_title"), None);
        if review.summary.is_empty() {
            ui.weak(tr(lang, "no_summary"));
        } else {
            egui_commonmark::CommonMarkViewer::new().show(ui, &mut app.md_cache, &review.summary);
        }
    });
    if !review.dimensions.is_empty() {
        ui.add_space(8.0);
        section(ui, |ui| {
            section_heading(ui, &quality_dimensions_title(lang), None);
            let columns = if ui.available_width() >= 520.0 { 2 } else { 1 };
            ui.columns(columns, |columns| {
                let column_count = columns.len();
                for (index, (label, score)) in review.dimensions.iter().enumerate() {
                    let ui = &mut columns[index % column_count];
                    ui.horizontal_wrapped(|ui| {
                        ui.label(quality_dimension_label(label, lang));
                        ui.weak(score.to_string());
                    });
                    progress_bar(
                        ui,
                        (*score / 10.0).clamp(0.0, 1.0),
                        score_color(*score as f64, ui.visuals().dark_mode),
                        6.0,
                    );
                    ui.add_space(6.0);
                }
            });
        });
    }
    ui.add_space(8.0);
    section(ui, |ui| {
        section_heading(
            ui,
            tr(lang, "review_comments_title"),
            Some(trf(
                lang,
                "comments_count",
                &[&review.comments.len().to_string()],
            )),
        );
        if review.comments.is_empty() {
            ui.colored_label(
                kind_color(LineKind::Add, ui.visuals().dark_mode),
                tr(lang, "no_actionable_comments"),
            );
        }
        for comment in &review.comments {
            egui::Frame::new()
                .stroke(egui::Stroke::new(
                    1.0,
                    severity_color(&comment.severity, ui.visuals().dark_mode),
                ))
                .corner_radius(6.0)
                .inner_margin(egui::Margin::same(8))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal_wrapped(|ui| {
                        ui.colored_label(
                            severity_color(&comment.severity, ui.visuals().dark_mode),
                            &comment.severity,
                        );
                        ui.weak(&comment.category);
                    });
                    if !comment.location.is_empty() {
                        ui.monospace(&comment.location);
                    }
                    ui.add(egui::Label::new(&comment.content).wrap());
                });
            ui.add_space(5.0);
        }
    });
}

fn convo_tab(app: &mut EguiApp, ui: &mut Ui, convo: &[PlainConvoEntry], lang: &str) {
    section(ui, |ui| {
        section_heading(
            ui,
            tr(lang, "tab_conversation"),
            Some(trf(lang, "entries_count", &[&convo.len().to_string()])),
        );
        if convo.is_empty() {
            empty_state(
                ui,
                tr(lang, "convo_empty_title"),
                tr(lang, "convo_empty_hint"),
            );
            return;
        }
        for entry in convo {
            ui.horizontal_wrapped(|ui| {
                ui_components::avatar(ui, &entry.author, 30.0, AvatarKind::User);
                ui.strong(if entry.author.is_empty() {
                    tr(lang, "unknown_author")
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
                ui.weak(tr(lang, "no_text_content"));
            } else {
                egui_commonmark::CommonMarkViewer::new().show(ui, &mut app.md_cache, &entry.text);
            }
            ui.separator();
        }
    });
}

fn check_label(state: pr_desk_rs::github::CheckState, lang: &str) -> &'static str {
    tr(
        lang,
        match state {
            pr_desk_rs::github::CheckState::Success => "check_success",
            pr_desk_rs::github::CheckState::Failure => "check_failure",
            pr_desk_rs::github::CheckState::Pending => "check_pending",
        },
    )
}

fn checks_tab(ui: &mut Ui, checks: &[CheckRow], lang: &str) {
    section(ui, |ui| {
        section_heading(
            ui,
            tr(lang, "tab_checks"),
            Some(trf(lang, "runs_count", &[&checks.len().to_string()])),
        );
        if checks.is_empty() {
            empty_state(
                ui,
                tr(lang, "checks_empty_title"),
                tr(lang, "checks_empty_hint"),
            );
            return;
        }
        for check in checks {
            egui::Frame::new()
                .fill(ui.visuals().faint_bg_color)
                .stroke(ui.visuals().widgets.noninteractive.bg_stroke)
                .corner_radius(6.0)
                .inner_margin(egui::Margin::same(8))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal_wrapped(|ui| {
                        ui.colored_label(
                            ci_color(check.state.as_str()),
                            check_label(check.state, lang),
                        );
                        ui.strong(&check.name);
                        ui.weak(format!("{} · {}", check.status, check.conclusion));
                        if !check.url.is_empty() && ui.small_button("↗").clicked() {
                            if let Err(error) = open::that(&check.url) {
                                worker::send_msg(Msg::Status(trf(
                                    lang,
                                    "open_browser_failed",
                                    &[&error.to_string()],
                                )));
                            }
                        }
                    });
                });
            ui.add_space(4.0);
        }
    });
}

pub(crate) fn files_tab(ui: &mut Ui, files: &[(String, i64, i64)], lang: &str) {
    section(ui, |ui| {
        section_heading(
            ui,
            tr(lang, "changed_files"),
            Some(trf(lang, "files_count", &[&files.len().to_string()])),
        );
        if files.is_empty() {
            empty_state(
                ui,
                tr(lang, "files_empty_title"),
                tr(lang, "files_empty_hint"),
            );
            return;
        }
        for (path, adds, dels) in files {
            ui.horizontal_wrapped(|ui| {
                ui.monospace(path);
                ui.colored_label(
                    kind_color(LineKind::Add, ui.visuals().dark_mode),
                    format!("+{adds}"),
                );
                ui.colored_label(
                    kind_color(LineKind::Del, ui.visuals().dark_mode),
                    format!("−{dels}"),
                );
            });
        }
    });
}

fn panel_files(panel: &PanelData, diff_files: &[DiffFileData]) -> Vec<(String, i64, i64)> {
    let mut files = parse_files_json(&panel.files_json);
    if files.is_empty() {
        files = diff_files
            .iter()
            .map(|file| {
                let adds = file
                    .lines
                    .iter()
                    .filter(|(kind, _, _)| *kind == LineKind::Add)
                    .count() as i64;
                let dels = file
                    .lines
                    .iter()
                    .filter(|(kind, _, _)| *kind == LineKind::Del)
                    .count() as i64;
                (file.path.clone(), adds, dels)
            })
            .collect();
    }
    files
}

fn files_browser(app: &mut EguiApp, ui: &mut Ui, panel: &PanelData, lang: &str) {
    let files = panel_files(panel, &app.diff_files);
    section(ui, |ui| {
        section_heading(
            ui,
            tr(lang, "changed_files"),
            Some(trf(lang, "files_count", &[&files.len().to_string()])),
        );
        if files.is_empty() {
            if app.diff_loading {
                loading_state(ui, tr(lang, "diff_loading"));
            } else {
                empty_state(
                    ui,
                    tr(lang, "files_empty_title"),
                    tr(lang, "files_empty_hint"),
                );
            }
        } else {
            for (index, (path, adds, dels)) in files.iter().enumerate() {
                let selected = app.selected_file == Some(index);
                let available = !app.diff_files.is_empty()
                    || app.diff_loading
                    || app.diff_error.is_empty() == false;
                let response = ui.add_enabled(
                    available,
                    egui::Button::new(format!("{}  +{} −{}", path, adds, dels))
                        .selected(selected)
                        .wrap(),
                );
                if response.clicked() {
                    app.selected_file = if selected { None } else { Some(index) };
                    app.diff_offset = 0;
                }
            }
        }
    });
    if let Some(index) = app.selected_file {
        ui.add_space(8.0);
        if !app.diff_error.is_empty() {
            inline_error(ui, &app.diff_error.clone());
            if ui.button(tr(&lang, "retry")).clicked() {
                app.retry_diff();
            }
        } else if app.diff_loading && app.diff_files.is_empty() {
            loading_state(ui, tr(lang, "diff_loading"));
        } else if app.diff_files.get(index).is_some() {
            diff_file_page(app, ui, index, lang);
        } else if app.diff_loaded {
            empty_state(
                ui,
                tr(lang, "diff_empty_title"),
                tr(lang, "diff_unavailable"),
            );
        } else {
            loading_state(ui, tr(lang, "diff_loading"));
        }
    } else if app.diff_loaded && app.diff_files.is_empty() {
        ui.weak(tr(lang, "diff_unavailable"));
    }
}

fn diff_file_page(app: &mut EguiApp, ui: &mut Ui, index: usize, lang: &str) {
    let Some(file) = app.diff_files.get(index) else {
        return;
    };
    let page = diff_page(file.lines.len(), app.diff_offset);
    section(ui, |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.strong(&file.path);
            ui.weak(trf(
                lang,
                "diff_range",
                &[
                    &(if page.total == 0 { 0 } else { page.start + 1 }).to_string(),
                    &page.end.to_string(),
                    &page.total.to_string(),
                ],
            ));
            if app.diff_loading {
                ui.spinner();
            }
        });
        render_diff_lines(
            ui,
            &file.lines[page.start..page.end],
            &format!("detail-page-{index}"),
        );
        if page.previous.is_some() || page.next.is_some() {
            ui.horizontal(|ui| {
                if ui
                    .add_enabled(
                        page.previous.is_some() && !app.diff_loading,
                        egui::Button::new(format!("← {}", tr(lang, "previous"))),
                    )
                    .clicked()
                {
                    app.diff_offset = page.previous.unwrap_or(0);
                }
                ui.weak(trf(lang, "diff_page_size", &[&DIFF_PAGE_SIZE.to_string()]));
                if ui
                    .add_enabled(
                        page.next.is_some() && !app.diff_loading,
                        egui::Button::new(format!("{} →", tr(lang, "next"))),
                    )
                    .clicked()
                {
                    app.diff_offset = page.next.unwrap_or(app.diff_offset);
                }
            });
        }
    });
}

fn line_content<'a>(kind: LineKind, text: &'a str) -> &'a str {
    if matches!(kind, LineKind::Add | LineKind::Del) && text.len() > 1 {
        &text[1..]
    } else {
        text
    }
}

fn render_diff_lines(ui: &mut Ui, lines: &[(LineKind, String, i32)], id_prefix: &str) {
    let dark = ui.visuals().dark_mode;
    let mono = FontId::monospace(12.0);
    let char_w = ui.fonts_mut(|fonts| fonts.glyph_width(&mono, '8'));
    let max_display = lines
        .iter()
        .map(|(_, text, _)| {
            text.chars()
                .map(|character| if character.is_ascii() { 1 } else { 2 })
                .sum::<usize>()
        })
        .max()
        .unwrap_or(0);
    let content_w = (max_display as f32 + 8.0) * char_w + 76.0;
    egui::ScrollArea::horizontal()
        .id_salt(format!("{id_prefix}-diff-h"))
        .auto_shrink([false, true])
        .max_height(480.0)
        .show(ui, |ui| {
            let (rect, _) = ui.allocate_exact_size(
                egui::vec2(
                    content_w.max(ui.available_width()),
                    lines.len() as f32 * DIFF_LINE_H,
                ),
                egui::Sense::hover(),
            );
            let clip = ui.clip_rect();
            let first = ((clip.top() - rect.top()) / DIFF_LINE_H).floor().max(0.0) as usize;
            let last =
                (((clip.bottom() - rect.top()) / DIFF_LINE_H).ceil() as usize + 1).min(lines.len());
            if first >= last {
                return;
            }
            let painter = ui.painter();
            for (index, (kind, text, number)) in lines[first..last].iter().enumerate() {
                let y = rect.top() + (first + index) as f32 * DIFF_LINE_H;
                if let Some(background) = ui_components::kind_bg(*kind, dark) {
                    painter.rect_filled(
                        egui::Rect::from_min_size(
                            egui::pos2(rect.left(), y),
                            egui::vec2(rect.width(), DIFF_LINE_H),
                        ),
                        0.0,
                        background,
                    );
                }
                if *number > 0 {
                    painter.text(
                        egui::pos2(rect.left() + 4.0, y + 2.0),
                        egui::Align2::LEFT_TOP,
                        format!("{:>4}", number),
                        FontId::monospace(11.0),
                        ui.visuals().weak_text_color(),
                    );
                }
                let sign = match kind {
                    LineKind::Add => "+",
                    LineKind::Del => "−",
                    LineKind::Hunk => "···",
                    _ => "",
                };
                painter.text(
                    egui::pos2(rect.left() + 46.0, y + 2.0),
                    egui::Align2::LEFT_TOP,
                    sign,
                    FontId::monospace(11.0),
                    ui.visuals().weak_text_color(),
                );
                painter.text(
                    egui::pos2(rect.left() + 72.0, y + 2.0),
                    egui::Align2::LEFT_TOP,
                    line_content(*kind, text),
                    mono.clone(),
                    kind_color(*kind, dark),
                );
            }
        });
}

pub fn diff_view(ui: &mut Ui, files: &mut [DiffFileData], lang: &str, id_prefix: &str) {
    if files.is_empty() {
        empty_state(
            ui,
            tr(lang, "diff_empty_title"),
            tr(lang, "diff_empty_hint"),
        );
        return;
    }
    for (index, file) in files.iter_mut().enumerate() {
        let adds = file
            .lines
            .iter()
            .filter(|(kind, _, _)| *kind == LineKind::Add)
            .count();
        let dels = file
            .lines
            .iter()
            .filter(|(kind, _, _)| *kind == LineKind::Del)
            .count();
        let response = disclosure_header(
            ui,
            RichText::new(format!("{}  (+{adds}/-{dels})", file.path))
                .monospace()
                .strong(),
            file.expanded,
        );
        if response.clicked() {
            file.expanded = !file.expanded;
        }
        if file.expanded {
            render_diff_lines(ui, &file.lines, &format!("{id_prefix}-{index}"));
        }
    }
}

fn kimi_session_tab(app: &mut EguiApp, ui: &mut Ui, lang: &str) {
    app.ensure_kimi_terminal(ui.ctx());
    if !app.kimi_terminal_error.is_empty() {
        let error = app.kimi_terminal_error.clone();
        ui.colored_label(kind_color(LineKind::Del, ui.visuals().dark_mode), error);
    }
    let theme = app.app.lock_recover().cfg.theme.clone();
    if let Some(terminal) = app.kimi_terminal.as_mut() {
        if terminal.is_closed() {
            ui.weak(tr(lang, "kimi_cli_exited"));
        }
        terminal.show(ui, &theme);
    } else if app.kimi_terminal_error.is_empty() {
        ui.horizontal(|ui| {
            ui.add(egui::Spinner::new());
            ui.weak(tr(lang, "kimi_cli_starting"));
        });
    }
}
