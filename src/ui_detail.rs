//! 详情面板：头部 + 评审/会话/Checks/Files/Kimi ACP + 行虚拟化 diff 渲染。

use egui::{Color32, FontId, RichText, Ui};
use pr_desk_rs::diffview::LineKind;
use pr_desk_rs::github::CheckState;
use pr_desk_rs::i18n::{tr, trf};

use crate::state::*;
use crate::{EguiApp, avatars};

// ── 颜色 ──

pub fn kind_color(kind: LineKind, dark: bool) -> Color32 {
    match (kind, dark) {
        (LineKind::Add, true) => Color32::from_rgb(86, 211, 100),
        (LineKind::Add, false) => Color32::from_rgb(26, 127, 55),
        (LineKind::Del, true) => Color32::from_rgb(248, 81, 73),
        (LineKind::Del, false) => Color32::from_rgb(209, 36, 47),
        (LineKind::Hunk, true) => Color32::from_rgb(151, 128, 255),
        (LineKind::Hunk, false) => Color32::from_rgb(102, 57, 186),
        (LineKind::Meta, true) => Color32::from_rgb(160, 160, 160),
        (LineKind::Meta, false) => Color32::from_rgb(90, 90, 90),
        (LineKind::Ctx, true) => Color32::from_rgb(190, 190, 190),
        (LineKind::Ctx, false) => Color32::from_rgb(80, 80, 80),
    }
}

pub fn ci_color(ci: &str) -> Color32 {
    match ci {
        "success" => Color32::from_rgb(46, 160, 67),
        "failure" => Color32::from_rgb(209, 36, 47),
        "pending" => Color32::from_rgb(191, 135, 0),
        _ => Color32::GRAY,
    }
}

pub fn score_color(s: f64, dark: bool) -> Color32 {
    let high = pr_desk_rs::reviewer::HIGH_QUALITY_THRESHOLD;
    match (s, dark) {
        (s, false) if s >= 9.0 => Color32::from_rgb(9, 105, 218),
        (s, false) if s >= high => Color32::from_rgb(26, 127, 55),
        (s, false) if s >= 7.0 => Color32::from_rgb(154, 103, 0),
        (s, false) if s >= 6.0 => Color32::from_rgb(188, 76, 0),
        (s, true) if s >= 9.0 => Color32::from_rgb(88, 166, 255),
        (s, true) if s >= high => Color32::from_rgb(63, 185, 80),
        (s, true) if s >= 7.0 => Color32::from_rgb(210, 153, 34),
        (s, true) if s >= 6.0 => Color32::from_rgb(240, 136, 62),
        _ => kind_color(LineKind::Del, dark),
    }
}

pub fn state_color(state: &str, dark: bool) -> Color32 {
    match state {
        "merged" => Color32::from_rgb(137, 87, 229),
        "closed" => kind_color(LineKind::Del, dark),
        _ => kind_color(LineKind::Add, dark),
    }
}

pub fn severity_color(sev: &str, dark: bool) -> Color32 {
    match sev {
        "critical" | "high" => kind_color(LineKind::Del, dark),
        "medium" => Color32::from_rgb(191, 135, 0),
        _ => kind_color(LineKind::Ctx, dark),
    }
}

// ── Checks / Files 的 JSON 解析（Msg::Panel / PanelLive / NotifDetail 共用）──

pub fn parse_checks_json(json: &str) -> Vec<(String, CheckState)> {
    serde_json::from_str::<Vec<serde_json::Value>>(json)
        .unwrap_or_default()
        .iter()
        .map(|check| {
            let conclusion = check["conclusion"].as_str();
            // 新数据已是规范三态；旧缓存只有 conclusion，按已完成检查解析。
            let status = check["status"].as_str().or_else(|| {
                conclusion
                    .filter(|conclusion| !conclusion.is_empty())
                    .map(|_| "completed")
            });
            (
                check["name"].as_str().unwrap_or("").to_string(),
                CheckState::from_check_run(status, conclusion),
            )
        })
        .collect()
}

pub fn parse_files_json(json: &str) -> Vec<(String, i64, i64)> {
    serde_json::from_str::<Vec<serde_json::Value>>(json)
        .unwrap_or_default()
        .iter()
        .map(|f| {
            (
                f["path"].as_str().unwrap_or("").to_string(),
                f["adds"].as_i64().unwrap_or(0),
                f["dels"].as_i64().unwrap_or(0),
            )
        })
        .collect()
}

// ── diff 视图（行虚拟化）──

const DIFF_LINE_H: f32 = 17.0;

/// 行背景色（GitHub 风格整行底色；深浅主题各一套，深色用半透明叠加）。
fn kind_bg(kind: LineKind, dark: bool) -> Option<Color32> {
    match (kind, dark) {
        (LineKind::Add, false) => Some(Color32::from_rgb(0xda, 0xfb, 0xe1)),
        (LineKind::Del, false) => Some(Color32::from_rgb(0xff, 0xeb, 0xe9)),
        (LineKind::Hunk, false) => Some(Color32::from_rgb(0xdd, 0xf4, 0xff)),
        (LineKind::Add, true) => Some(Color32::from_rgba_unmultiplied(46, 160, 67, 40)),
        (LineKind::Del, true) => Some(Color32::from_rgba_unmultiplied(248, 81, 73, 40)),
        (LineKind::Hunk, true) => Some(Color32::from_rgba_unmultiplied(56, 139, 253, 32)),
        _ => None,
    }
}

pub(crate) fn disclosure_header(ui: &mut Ui, text: RichText, expanded: bool) -> egui::Response {
    let resp = ui
        .horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            let (rect, icon_resp) =
                ui.allocate_exact_size(egui::vec2(12.0, 24.0), egui::Sense::click());
            let c = rect.center();
            let stroke = egui::Stroke::new(1.5, ui.visuals().weak_text_color());
            let points = if expanded {
                [
                    c + egui::vec2(-3.0, -1.5),
                    c + egui::vec2(0.0, 1.5),
                    c + egui::vec2(3.0, -1.5),
                ]
            } else {
                [
                    c + egui::vec2(-1.5, -3.0),
                    c + egui::vec2(1.5, 0.0),
                    c + egui::vec2(-1.5, 3.0),
                ]
            };
            ui.painter().line_segment([points[0], points[1]], stroke);
            ui.painter().line_segment([points[1], points[2]], stroke);
            let text_resp = ui.add(egui::Label::new(text).sense(egui::Sense::click()));
            icon_resp.union(text_resp)
        })
        .inner;
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    resp
}

/// diff 文件列表渲染：折叠头 + 展开文件的行虚拟化绘制（只画可见行，大 diff 不卡）。
/// 长行不自动换行：内容宽度按最长行估算，横向滚动与纵向滚动解耦。
pub fn diff_view(ui: &mut Ui, files: &mut [DiffFileData], lang: &str, id_prefix: &str) {
    if files.is_empty() {
        ui.vertical_centered(|ui| {
            ui.add_space(24.0);
            ui.weak(tr(lang, "diff_empty_title"));
            ui.weak(tr(lang, "diff_empty_hint"));
        });
        return;
    }
    let dark = ui.visuals().dark_mode;
    let mono = FontId::monospace(12.0);
    // 等宽字体单字符宽（'8' 在等宽字体里与其它 ASCII 同宽；CJK 按 2 倍估）
    let char_w = ui.fonts_mut(|f| f.glyph_width(&mono, '8'));
    for (fi, f) in files.iter_mut().enumerate() {
        let adds = f
            .lines
            .iter()
            .filter(|(k, _, _)| *k == LineKind::Add)
            .count();
        let dels = f
            .lines
            .iter()
            .filter(|(k, _, _)| *k == LineKind::Del)
            .count();
        let header = format!("{}  (+{adds}/-{dels})", f.path);
        let resp = disclosure_header(ui, RichText::new(header).monospace().strong(), f.expanded);
        if resp.clicked() {
            f.expanded = !f.expanded;
        }
        if !f.expanded {
            continue;
        }
        let n = f.lines.len();
        // 最长行的显示宽度（ASCII 计 1、其余计 2）→ 横向滚动内容宽
        let max_disp = f
            .lines
            .iter()
            .map(|(_, t, _)| {
                t.chars()
                    .map(|c| if c.is_ascii() { 1 } else { 2 })
                    .sum::<usize>()
            })
            .max()
            .unwrap_or(0);
        let content_w = (max_disp as f32 + 8.0) * char_w + 56.0; // 56 = 行号 gutter
        egui::ScrollArea::horizontal()
            .id_salt(format!("{id_prefix}-diff-h-{fi}"))
            .auto_shrink([false, true])
            .show(ui, |ui| {
                let (rect, _) = ui.allocate_exact_size(
                    egui::vec2(content_w.max(ui.available_width()), n as f32 * DIFF_LINE_H),
                    egui::Sense::hover(),
                );
                // 行虚拟化：只画与可见区相交的行
                let clip = ui.clip_rect();
                let first = ((clip.top() - rect.top()) / DIFF_LINE_H).floor().max(0.0) as usize;
                let last =
                    (((clip.bottom() - rect.top()) / DIFF_LINE_H).ceil() as usize + 1).min(n);
                if first >= last {
                    return;
                }
                let painter = ui.painter();
                for (i, (kind, text, no)) in f.lines[first..last].iter().enumerate() {
                    let y = rect.top() + (first + i) as f32 * DIFF_LINE_H;
                    // 行背景（整行宽，含 gutter）：新增淡绿 / 删除淡红 / hunk 淡蓝
                    if let Some(bg) = kind_bg(*kind, dark) {
                        painter.rect_filled(
                            egui::Rect::from_min_size(
                                egui::pos2(rect.left(), y),
                                egui::vec2(rect.width(), DIFF_LINE_H),
                            ),
                            0.0,
                            bg,
                        );
                    }
                    // 行号 gutter（0 = 无行号）
                    if *no > 0 {
                        painter.text(
                            egui::pos2(rect.left() + 4.0, y),
                            egui::Align2::LEFT_TOP,
                            format!("{:>5}", no),
                            FontId::monospace(11.0),
                            ui.visuals().weak_text_color(),
                        );
                    }
                    painter.text(
                        egui::pos2(rect.left() + 56.0, y),
                        egui::Align2::LEFT_TOP,
                        text,
                        mono.clone(),
                        kind_color(*kind, dark),
                    );
                }
            });
    }
}

// ── 详情浮层 ──

const DETAIL_MAX_WIDTH: f32 = 860.0;
const DETAIL_WIDTH_FRACTION: f32 = 0.80;
const DETAIL_WIDE_BREAKPOINT: f32 = 1200.0;
const DETAIL_NARROW_GUTTER: f32 = 16.0;
const DETAIL_VERTICAL_MARGIN: f32 = 16.0;
const DETAIL_BACKDROP_ID: &str = "detail-overlay-backdrop";
const DETAIL_PANEL_ID: &str = "detail-overlay-panel";

fn detail_overlay_rect(viewport: egui::Rect) -> egui::Rect {
    let viewport_width = viewport.width().max(0.0);
    let viewport_height = viewport.height().max(0.0);
    let width = if viewport_width <= DETAIL_WIDE_BREAKPOINT {
        (viewport_width - DETAIL_NARROW_GUTTER).clamp(0.0, DETAIL_MAX_WIDTH)
    } else {
        viewport_width * DETAIL_WIDTH_FRACTION
    };
    let vertical_margin = DETAIL_VERTICAL_MARGIN.min(viewport_height * 0.5);
    let height = (viewport_height - 2.0 * vertical_margin).max(0.0);
    egui::Rect::from_min_size(
        egui::pos2(viewport.right() - width, viewport.top() + vertical_margin),
        egui::vec2(width, height),
    )
}

struct DetailOverlayResponse {
    close: bool,
    #[cfg(test)]
    panel_rect: egui::Rect,
}

fn detail_overlay_fill(visuals: &egui::Visuals) -> Color32 {
    let fill = visuals.window_fill;
    let [red, green, blue, _] = fill.to_srgba_unmultiplied();
    let alpha = if fill.a() == 255 {
        255
    } else if visuals.dark_mode {
        190
    } else {
        210
    };
    Color32::from_rgba_unmultiplied(red, green, blue, alpha)
}

fn show_detail_overlay(
    ctx: &egui::Context,
    content: impl FnOnce(&mut Ui),
) -> DetailOverlayResponse {
    let viewport = ctx.content_rect();
    let panel_rect = detail_overlay_rect(viewport);
    let frame = egui::Frame::window(&ctx.global_style())
        .fill(detail_overlay_fill(&ctx.global_style().visuals));
    let frame_margin = frame.total_margin();
    let content_size = egui::vec2(
        (panel_rect.width() - frame_margin.left - frame_margin.right).max(0.0),
        (panel_rect.height() - frame_margin.top - frame_margin.bottom).max(0.0),
    );
    let overlay = egui::Area::new(egui::Id::unique(DETAIL_PANEL_ID))
        .kind(egui::UiKind::Modal)
        .order(egui::Order::Foreground)
        .sense(egui::Sense::hover())
        .fixed_pos(viewport.min)
        .default_size(viewport.size())
        .fade_in(false)
        .show(ctx, |ui| {
            ui.set_width(viewport.width());
            ui.set_height(viewport.height());
            ui.painter()
                .rect_filled(viewport, 0.0, Color32::from_black_alpha(96));
            let backdrop = ui.interact(
                viewport,
                ui.scope_id().with(DETAIL_BACKDROP_ID),
                egui::Sense::CLICK | egui::Sense::DRAG,
            );
            let panel = ui.scope_builder(
                egui::UiBuilder::new()
                    .max_rect(panel_rect)
                    .sense(egui::Sense::CLICK | egui::Sense::DRAG),
                |ui| {
                    frame.show(ui, |ui| {
                        ui.set_width(content_size.x);
                        ui.set_height(content_size.y);
                        content(ui);
                    });
                },
            );
            (backdrop, panel.response.rect)
        });
    let (backdrop, panel_rect) = overlay.inner;
    let pointer_in_panel = ctx
        .pointer_interact_pos()
        .is_some_and(|pos| panel_rect.contains(pos));
    DetailOverlayResponse {
        close: backdrop.clicked() && !pointer_in_panel,
        #[cfg(test)]
        panel_rect,
    }
}

pub fn detail_panel(app: &mut EguiApp, ui: &mut Ui) {
    let (selected, panel_open) = {
        let a = app.app.lock_recover();
        (a.selected.clone(), app.panel.is_some())
    };
    if selected.is_none() || !panel_open {
        return;
    }
    let ctx = ui.ctx().clone();
    let overlay = show_detail_overlay(&ctx, |ui| {
        // 滚动状态按 PR 隔离：跨 PR 复用会把上一个面板的滚动偏移带过来（内容错位）
        let sid = app
            .panel
            .as_ref()
            .map(|p| format!("detail-scroll-{}#{}", p.repo, p.number))
            .unwrap_or_default();
        if app.panel_tab == 5 {
            detail_body(app, ui);
        } else {
            egui::ScrollArea::vertical()
                .id_salt(sid)
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    detail_body(app, ui);
                });
        }
    });
    if overlay.close {
        app.close_pr_panel();
    }
}

fn detail_body(app: &mut EguiApp, ui: &mut Ui) {
    let lang = app.lang();
    let Some(p) = app.panel.as_ref() else { return };
    let (repo, number) = (p.repo.clone(), p.number);
    let (title, author, state, ci, updated, priority, pinned, on_board) = (
        p.title.clone(),
        p.author.clone(),
        p.state.clone(),
        p.ci.clone(),
        p.updated.clone(),
        p.priority,
        p.pinned,
        p.on_board,
    );
    let review_status = p.review_status.clone();
    let review_progress = p.review_progress.clone();
    let review = p.review.clone();
    let convo = p.convo.clone();
    let checks = parse_checks_json(&p.checks_json);
    let files = parse_files_json(&p.files_json);

    // ── 头部：✕ 单独一行钉右上；标题独占一行按面板宽度换行 ──
    //（ horizontal 里混排 wrap Label 会把 galley 高度算炸——实测面板全空，勿合并）
    ui.with_layout(egui::Layout::right_to_left(egui::Align::TOP), |ui| {
        if ui.small_button("✕").clicked() {
            app.close_pr_panel();
        }
    });
    ui.add(egui::Label::new(RichText::new(&title).size(15.0).strong()).wrap());
    ui.horizontal_wrapped(|ui| {
        // 作者头像（磁盘缓存；miss → 字母降级）
        // horizontal_wrapped：长 repo/作者名行内换行而非溢出（溢出会撑大
        // 内容 ui 的 max_rect，毒化后续所有内容的换行宽度）
        avatar_chip(ui, &author);
        ui.label(&repo);
        // #编号：可点超链接（浏览器打开 PR；行 url 缺失时兜底拼接）
        let link = ui.add(
            egui::Label::new(
                RichText::new(format!("#{number}"))
                    .color(ui.visuals().hyperlink_color)
                    .underline(),
            )
            .sense(egui::Sense::click()),
        );
        if link.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        link.clone().on_hover_text(tr(&lang, "inbox_open_browser"));
        if link.clicked() {
            crate::worker::open_pr_url(&app.app, &repo, &number);
        }
        if !author.is_empty() {
            ui.weak(format!("· {author}"));
        }
        if !updated.is_empty() {
            ui.weak(updated);
        }
    });
    ui.horizontal(|ui| {
        // 状态徽章
        let state_label = match state.as_str() {
            "merged" => tr(&lang, "state_merged"),
            "closed" => tr(&lang, "state_closed"),
            _ => tr(&lang, "state_open"),
        };
        ui.colored_label(state_color(&state, ui.visuals().dark_mode), state_label);
        if !ci.is_empty() {
            let ci_label = match ci.as_str() {
                "success" => tr(&lang, "ci_success"),
                "failure" => tr(&lang, "ci_failure"),
                "pending" => tr(&lang, "ci_pending"),
                other => other,
            };
            ui.colored_label(ci_color(&ci), ci_label);
        }
        ui.hyperlink_to(
            "GitHub ↗",
            format!("https://github.com/{repo}/pull/{number}"),
        );
    });
    // 操作行：置顶 / 看板 / 优先级 / AI 评审 / 复制评审
    ui.horizontal_wrapped(|ui| {
        if ui
            .button(if pinned {
                tr(&lang, "detail_pinned")
            } else {
                tr(&lang, "detail_pin")
            })
            .clicked()
        {
            crate::worker::toggle_field(&app.app, &repo, number, "pinned");
            if let Some(p) = app.panel.as_mut() {
                p.pinned = !pinned;
            }
        }
        if ui
            .button(if on_board {
                tr(&lang, "ctx_remove_board")
            } else {
                tr(&lang, "detail_add_board")
            })
            .clicked()
        {
            crate::worker::toggle_field(&app.app, &repo, number, "on_board");
            if let Some(p) = app.panel.as_mut() {
                p.on_board = !on_board;
            }
        }
        // 优先级：内部存储 1/2/3，显示层 1→P0（最紧急）2→P1 3→P2；0=未设
        let cur = crate::ui_list::priority_badge(priority.into()).0;
        egui::ComboBox::from_id_salt("panel-prio")
            .selected_text(if cur.is_empty() {
                "—".to_string()
            } else {
                cur.to_string()
            })
            .show_ui(ui, |ui| {
                for (v, key) in [
                    (1i64, "ctx_priority_high"),
                    (2, "ctx_priority_medium"),
                    (3, "ctx_priority_low"),
                    (0, "ctx_priority_clear"),
                ] {
                    if ui
                        .selectable_label(priority as i64 == v, tr(&lang, key))
                        .clicked()
                    {
                        crate::worker::local_update(&app.app, &repo, number, "priority", v);
                        if let Some(p) = app.panel.as_mut() {
                            p.priority = v as i32;
                        }
                    }
                }
            });
        let review_btn = match review_status.as_str() {
            "running" => tr(&lang, "review_running"),
            "failed" => tr(&lang, "review_retry"),
            _ => tr(&lang, "btn_review_start"),
        };
        if ui
            .add_enabled(review_status != "running", egui::Button::new(review_btn))
            .on_hover_text(tr(&lang, "review_failed_hint"))
            .clicked()
        {
            let _ = app.cmd_tx.send(Cmd::RunReview {
                repo: repo.clone(),
                number,
            });
        }
        if ui
            .button(RichText::new("⧉").size(12.0))
            .on_hover_text(tr(&lang, "review_copy_tip"))
            .clicked()
        {
            let _ = app.cmd_tx.send(Cmd::CopyReview);
        }
    });
    if review_status == "running" && !review_progress.is_empty() {
        ui.horizontal(|ui| {
            ui.add(egui::Spinner::new());
            ui.weak(&review_progress);
        });
    }
    ui.separator();

    // ── tab 条 ──
    let tabs = [
        tr(&lang, "tab_importance"),
        tr(&lang, "tab_quality"),
        tr(&lang, "tab_conversation"),
        tr(&lang, "tab_checks"),
        // Files 与 Diff 合并：文件清单（路径+增删计数）可折叠展开看行内容
        tr(&lang, "tab_files"),
        tr(&lang, "tab_kimi_session"),
    ];
    ui.horizontal_wrapped(|ui| {
        for (i, t) in tabs.iter().enumerate() {
            if ui.selectable_label(app.panel_tab == i, *t).clicked() && app.panel_tab != i {
                app.panel_tab = i;
                app.panel_tab_changed(i, ui.ctx());
            }
        }
    });
    ui.separator();

    match app.panel_tab {
        0 => importance_tab(app, ui, &lang),
        1 => quality_tab(app, ui, &review, &lang),
        2 => convo_tab(app, ui, &convo, &lang),
        3 => checks_tab(ui, &checks, &lang),
        // 合并的 Files changed：有解析后 diff 用折叠 diff 视图；
        // 没有（缓存缺失且实时 files 已到）退回纯文件清单
        4 => {
            if !app.diff_files.is_empty() {
                diff_view(ui, &mut app.diff_files, &lang, "detail");
            } else {
                files_tab(ui, &files, &lang);
            }
        }
        5 => kimi_session_tab(app, ui, &lang),
        _ => importance_tab(app, ui, &lang),
    }
}

/// 作者头像小圆片：缓存命中画纹理，否则字母降级。
pub fn avatar_chip(ui: &mut Ui, author: &str) {
    let size = egui::vec2(20.0, 20.0);
    if author.is_empty() {
        return;
    }
    if let Some(tex) = avatars::get_avatar(ui.ctx(), author) {
        ui.add(egui::Image::from_texture(&tex).fit_to_exact_size(size));
    } else {
        let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
        ui.painter()
            .circle_filled(rect.center(), 10.0, Color32::from_rgb(90, 90, 120));
        ui.painter().text(
            rect.center(),
            egui::Align2::CENTER_CENTER,
            avatar_initial(author),
            FontId::proportional(11.0),
            Color32::WHITE,
        );
    }
}

const IMPORTANCE_GROUPS: &[&str] = &[
    "how_bad",
    "release",
    "who_it_hits",
    "evidence",
    "community",
    "pr_signals",
    "penalty",
];

fn importance_group_color(group: &str, dark: bool) -> Color32 {
    match (group, dark) {
        ("how_bad", true) => Color32::from_rgb(248, 81, 73),
        ("how_bad", false) => Color32::from_rgb(207, 34, 46),
        ("release", true) => Color32::from_rgb(210, 153, 34),
        ("release", false) => Color32::from_rgb(154, 103, 0),
        ("who_it_hits", true) => Color32::from_rgb(88, 166, 255),
        ("who_it_hits", false) => Color32::from_rgb(9, 105, 218),
        ("evidence", true) => Color32::from_rgb(126, 200, 80),
        ("evidence", false) => Color32::from_rgb(63, 140, 40),
        ("community", true) => Color32::from_rgb(219, 131, 209),
        ("community", false) => Color32::from_rgb(163, 63, 163),
        ("pr_signals", true) => Color32::from_rgb(57, 197, 215),
        ("pr_signals", false) => Color32::from_rgb(9, 130, 150),
        _ if dark => Color32::from_gray(120),
        _ => Color32::from_gray(150),
    }
}

fn importance_rule_evidence_tooltip(ui: &mut Ui, importance: &ImportanceProps, group: &str) {
    ui.set_max_width(420.0);
    for factor in importance
        .factors
        .iter()
        .filter(|factor| factor.group == group)
    {
        ui.horizontal_wrapped(|ui| {
            ui.weak(&factor.rule_evidence);
            ui.weak(format!("{:+.1}", factor.points as f32 / 10.0));
        });
    }
}

struct ImportanceGroupView {
    group: &'static str,
    label: String,
    points: i32,
    max_points: u32,
    fraction: f32,
}

fn importance_group_label(group: &str, lang: &str) -> String {
    let key = match group {
        "how_bad" => "importance_group_how_bad",
        "release" => "importance_group_release",
        "who_it_hits" => "importance_group_who_it_hits",
        "evidence" => "importance_group_evidence",
        "community" => "importance_group_community",
        "pr_signals" => "importance_group_pr_signals",
        "penalty" => "importance_group_penalty",
        _ => "importance_factor_unknown",
    };
    tr(lang, key).to_string()
}

fn importance_group_views(importance: &ImportanceProps, lang: &str) -> Vec<ImportanceGroupView> {
    IMPORTANCE_GROUPS
        .iter()
        .map(|group| {
            let label = importance
                .factors
                .iter()
                .find(|factor| factor.group == *group && !factor.label_key.is_empty())
                .map(|factor| tr(lang, &factor.label_key).to_string())
                .unwrap_or_else(|| importance_group_label(group, lang));
            let points = importance
                .factors
                .iter()
                .filter(|factor| factor.group == *group)
                .map(|factor| factor.points)
                .sum::<i32>();
            let max_points = importance
                .factors
                .iter()
                .filter(|factor| factor.group == *group)
                .map(|factor| factor.max_points)
                .sum::<u32>();
            let fraction = if max_points == 0 {
                0.0
            } else {
                (points as f32).abs() / max_points as f32
            }
            .clamp(0.0, 1.0);
            ImportanceGroupView {
                group,
                label,
                points,
                max_points,
                fraction,
            }
        })
        .collect()
}

fn importance_group_score_label(group: &ImportanceGroupView) -> String {
    format!(
        "{:+.1}/{:.1}",
        group.points as f32 / 10.0,
        group.max_points as f32 / 10.0
    )
}

fn importance_summary_widths(groups: &[ImportanceGroupView], track_width: f32) -> (Vec<f32>, f32) {
    let positive_points = groups.iter().map(|group| group.points.max(0)).sum::<i32>();
    let penalty = groups
        .iter()
        .map(|group| (-group.points).max(0))
        .sum::<i32>();
    let units = positive_points.max(pr_desk_rs::importance::MAX_RAW_SCORE as i32) + penalty;
    let widths = groups
        .iter()
        .map(|group| {
            if group.points > 0 {
                track_width * group.points as f32 / units as f32
            } else {
                0.0
            }
        })
        .collect();
    let penalty_width = track_width * penalty as f32 / units as f32;
    (widths, penalty_width)
}

fn importance_score_note(raw_points: i32, lang: &str) -> Option<String> {
    let key = if raw_points > pr_desk_rs::importance::MAX_RAW_SCORE as i32 {
        "importance_score_capped"
    } else if raw_points < 0 {
        "importance_score_clamped"
    } else {
        return None;
    };
    let raw = format!("{:.1}", raw_points as f32 / 10.0);
    Some(tr(lang, key).replacen("{0}", &raw, 1))
}

fn importance_summary_bar(
    ui: &mut Ui,
    importance: &ImportanceProps,
    groups: &[ImportanceGroupView],
    lang: &str,
) {
    let dark = ui.visuals().dark_mode;
    let (track, _) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), 10.0), egui::Sense::hover());
    ui.painter()
        .rect_filled(track, 3.0, ui.visuals().extreme_bg_color);
    let (group_widths, penalty_width) = importance_summary_widths(groups, track.width());
    let mut left = track.left();
    for (group, width) in groups.iter().zip(group_widths) {
        if width <= 0.0 {
            continue;
        }
        let segment = egui::Rect::from_min_size(
            egui::pos2(left, track.top()),
            egui::vec2(width, track.height()),
        );
        ui.painter()
            .rect_filled(segment, 0.0, importance_group_color(group.group, dark));
        ui.interact(
            segment,
            egui::Id::unique(("importance-summary-group", group.group)),
            egui::Sense::hover(),
        )
        .on_hover_ui_at_pointer(|ui| importance_rule_evidence_tooltip(ui, importance, group.group));
        left += width;
    }
    if penalty_width > 0.0 {
        let segment = egui::Rect::from_min_size(
            egui::pos2(left, track.top()),
            egui::vec2(penalty_width, track.height()),
        );
        let painter = ui.painter().with_clip_rect(segment);
        painter.rect_filled(segment, 0.0, importance_group_color("penalty", dark));
        let stroke = egui::Stroke::new(1.0, ui.visuals().extreme_bg_color);
        let mut x = segment.left() - segment.height();
        while x < segment.right() {
            painter.line_segment(
                [
                    egui::pos2(x, segment.bottom()),
                    egui::pos2(x + segment.height(), segment.top()),
                ],
                stroke,
            );
            x += 6.0;
        }
        ui.interact(
            segment,
            egui::Id::unique("importance-summary-penalty"),
            egui::Sense::hover(),
        )
        .on_hover_ui_at_pointer(|ui| importance_rule_evidence_tooltip(ui, importance, "penalty"));
    }
    ui.add_space(2.0);
    ui.horizontal_wrapped(|ui| {
        for group in groups {
            ui.label(
                RichText::new("●")
                    .size(10.0)
                    .color(importance_group_color(group.group, dark)),
            );
            ui.weak(format!(
                "{} {:+.1}",
                group.label,
                group.points as f32 / 10.0
            ));
            ui.add_space(8.0);
        }
        if let Some(score) = importance.score {
            ui.strong(format!("= {score:.1}"));
        }
        let raw_points = groups.iter().map(|group| group.points).sum::<i32>();
        if let Some(note) = importance_score_note(raw_points, lang) {
            ui.weak(note);
        }
    });
    ui.add_space(4.0);
}

fn importance_section(ui: &mut Ui, importance: &ImportanceProps, lang: &str) {
    ui.style_mut().interaction.tooltip_delay = 0.1;
    ui.horizontal(|ui| {
        if let Some(score) = importance.score {
            ui.label(
                RichText::new(format!("{score:.1}"))
                    .size(22.0)
                    .strong()
                    .color(score_color(score as f64, ui.visuals().dark_mode)),
            );
        } else {
            ui.label(RichText::new("—").size(22.0).strong());
        }
        ui.weak(format!("/10 · {}", tr(lang, "importance_title")));
    });
    ui.weak(format!(
        "{} · {}",
        tr(lang, "importance_subtitle"),
        tr(lang, "importance_factor_count").replacen(
            "{0}",
            &importance.factors.len().to_string(),
            1
        )
    ));
    let Some(_) = importance.score else {
        ui.weak(tr(lang, "importance_pending"));
        return;
    };
    let groups = importance_group_views(importance, lang);
    importance_summary_bar(ui, importance, &groups, lang);
    for group in &groups {
        let factors: Vec<&ImportanceFactorProps> = importance
            .factors
            .iter()
            .filter(|factor| factor.group == group.group)
            .collect();
        if factors.is_empty() {
            continue;
        }
        ui.add_space(6.0);
        let row = ui.horizontal_wrapped(|ui| {
            ui.monospace(&group.label);
            let (rect, _) = ui.allocate_exact_size(egui::vec2(120.0, 8.0), egui::Sense::hover());
            ui.painter()
                .rect_filled(rect, 4.0, ui.visuals().extreme_bg_color);
            let mut fill = rect;
            fill.set_width(rect.width() * group.fraction);
            ui.painter().rect_filled(
                fill,
                4.0,
                importance_group_color(group.group, ui.visuals().dark_mode),
            );
            ui.weak(importance_group_score_label(group));
        });
        ui.interact(
            row.response.rect,
            egui::Id::unique(("importance-group", group.group)),
            egui::Sense::hover(),
        )
        .on_hover_ui_at_pointer(|ui| importance_rule_evidence_tooltip(ui, importance, group.group));
        for factor in factors {
            ui.weak(&factor.evidence);
        }
    }
    let method = if importance.method.starts_with("llm:") {
        tr(lang, "importance_method_llm").to_string()
    } else if importance.method.starts_with("llm_failed") {
        tr(lang, "importance_method_failed").to_string()
    } else {
        tr(lang, "importance_method_rules").to_string()
    };
    ui.weak(format!("{method} · scoring {}", importance.version));
}

fn importance_tab(app: &mut EguiApp, ui: &mut Ui, lang: &str) {
    let importance = app
        .panel
        .as_ref()
        .map(|panel| panel.importance.clone())
        .unwrap_or_default();
    importance_section(ui, &importance, lang);
}

fn quality_score_text(score: Option<f32>, lang: &str) -> String {
    score.map_or_else(
        || tr(lang, "review_score_unscored").to_string(),
        |score| format!("{score:.1}"),
    )
}

fn quality_dimensions_title(lang: &str) -> String {
    let dimensions = pr_desk_rs::reviewer::QUALITY_DIMENSION_SPECS
        .iter()
        .map(|spec| {
            let percent = spec.weight * 100.0;
            let percent = if percent.fract() == 0.0 {
                format!("{percent:.0}")
            } else {
                percent.to_string()
            };
            let label = dim_label(spec.key, lang);
            trf(lang, "review_dimension_weight", &[&label, &percent])
        })
        .collect::<Vec<_>>()
        .join(" · ");
    trf(lang, "review_dimensions", &[&dimensions])
}

fn quality_dimension_label(label: &str, lang: &str) -> String {
    pr_desk_rs::reviewer::QUALITY_DIMENSION_SPECS
        .iter()
        .find(|spec| {
            spec.key == label
                || dim_label(spec.key, "zh") == label
                || dim_label(spec.key, "en") == label
        })
        .map(|spec| dim_label(spec.key, lang).into_owned())
        .unwrap_or_else(|| label.to_string())
}

fn quality_provenance_labels(
    scoring_version: &str,
    review_head: &str,
    current_head: &str,
    lang: &str,
) -> Vec<&'static str> {
    let mut labels = Vec::new();
    if scoring_version != pr_desk_rs::reviewer::QUALITY_SCORING_VERSION {
        labels.push(tr(lang, "review_legacy_score"));
    }
    if !review_head.is_empty() && !current_head.is_empty() && review_head != current_head {
        labels.push(tr(lang, "review_stale_head"));
    }
    labels
}

fn quality_tab(app: &mut EguiApp, ui: &mut Ui, rv: &ReviewProps, lang: &str) {
    crate::ui_agent::agent_review_section(app, ui);
    ui.separator();
    let (running, progress) = app
        .panel
        .as_ref()
        .map(|p| (p.review_status == "running", p.review_progress.clone()))
        .unwrap_or_default();
    if running {
        ui.vertical_centered(|ui| {
            ui.add_space(24.0);
            ui.add(egui::Spinner::new());
            ui.label(tr(lang, "review_running"));
            if !progress.is_empty() {
                ui.weak(progress);
            }
            if let Some(started) = app.review_run_started {
                ui.weak(format_elapsed(started));
            }
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_secs(1));
        });
        return;
    }
    if !rv.has {
        ui.vertical_centered(|ui| {
            ui.add_space(24.0);
            ui.weak(tr(lang, "review_empty_title"));
            ui.weak(tr(lang, "review_empty_hint"));
        });
        return;
    }
    // 评分 + 体量行 + 评审时间
    ui.horizontal(|ui| {
        if let Some(score) = rv.score {
            ui.label(
                RichText::new(quality_score_text(rv.score, lang))
                    .size(22.0)
                    .strong()
                    .color(score_color(score as f64, ui.visuals().dark_mode)),
            );
            ui.weak(format!("/10 · {}", tr(lang, "review_score_label")));
        } else {
            ui.label(
                RichText::new(tr(lang, "review_score_unscored"))
                    .size(22.0)
                    .strong(),
            );
            ui.weak(format!("· {}", tr(lang, "review_score_label")));
        }
    });
    let current_head = app
        .panel
        .as_ref()
        .map(|panel| panel.head_sha.as_str())
        .unwrap_or("");
    let provenance =
        quality_provenance_labels(&rv.scoring_version, &rv.head_sha, current_head, lang);
    if !provenance.is_empty() {
        ui.horizontal_wrapped(|ui| {
            for label in provenance {
                ui.weak(format!("· {label}"));
            }
        });
    }
    if !rv.size_line.is_empty() {
        ui.weak(format!(
            "{}{}",
            tr(lang, "review_size_prefix"),
            rv.size_line
        ));
    }
    if !rv.reviewed_at.is_empty() {
        ui.weak(format!(
            "{}{}",
            tr(lang, "review_time_prefix"),
            rv.reviewed_at
        ));
    }
    // 维度分
    if !rv.dimensions.is_empty() {
        ui.add_space(4.0);
        ui.label(quality_dimensions_title(lang));
        for (label, score) in &rv.dimensions {
            // 维度名来自 LLM 输出、长度不可控——行内换行防溢出
            ui.horizontal_wrapped(|ui| {
                ui.monospace(quality_dimension_label(label, lang));
                let frac = (*score / 10.0).clamp(0.0, 1.0);
                let (rect, _) =
                    ui.allocate_exact_size(egui::vec2(120.0, 8.0), egui::Sense::hover());
                ui.painter()
                    .rect_filled(rect, 4.0, ui.visuals().extreme_bg_color);
                let mut fill = rect;
                fill.set_width(rect.width() * frac);
                ui.painter().rect_filled(
                    fill,
                    4.0,
                    score_color(*score as f64, ui.visuals().dark_mode),
                );
                ui.weak(format!("{score}"));
            });
        }
    }
    // 摘要（markdown）
    if !rv.summary.is_empty() {
        ui.add_space(4.0);
        ui.label(tr(lang, "review_summary_title"));
        egui_commonmark::CommonMarkViewer::new().show(ui, &mut app.md_cache, &rv.summary);
    }
    // 风险文件
    if !rv.flagged.is_empty() {
        ui.add_space(4.0);
        ui.label(tr(lang, "review_flagged_title"));
        for f in &rv.flagged {
            ui.weak(format!("• {f}"));
        }
    }
    // 行级评论
    if !rv.comments.is_empty() {
        ui.add_space(4.0);
        ui.label(tr(lang, "review_comments_title"));
        for c in &rv.comments {
            ui.horizontal_wrapped(|ui| {
                let sev_label = tr(
                    lang,
                    match c.severity.as_str() {
                        "critical" => "severity_critical",
                        "high" => "severity_high",
                        "medium" => "severity_medium",
                        "low" => "severity_low",
                        _ => "severity_other",
                    },
                );
                ui.colored_label(
                    severity_color(&c.severity, ui.visuals().dark_mode),
                    sev_label,
                );
                ui.monospace(&c.location);
            });
            ui.label(&c.content);
        }
    }
}

fn elapsed_text(seconds: u64) -> String {
    let hours = seconds / 3600;
    let minutes = (seconds % 3600) / 60;
    let seconds = seconds % 60;
    if hours > 0 {
        format!("{hours:02}:{minutes:02}:{seconds:02}")
    } else {
        format!("{minutes:02}:{seconds:02}")
    }
}

fn format_elapsed(started: std::time::Instant) -> String {
    elapsed_text(started.elapsed().as_secs())
}

fn kimi_status_label(lang: &str, status: pr_desk_rs::kimi_acp::KimiSessionStatus) -> &'static str {
    use pr_desk_rs::kimi_acp::KimiSessionStatus;
    tr(
        lang,
        match status {
            KimiSessionStatus::Preparing => "kimi_status_preparing",
            KimiSessionStatus::Ready => "kimi_status_ready",
            KimiSessionStatus::Running => "kimi_status_running",
            KimiSessionStatus::Recovering => "kimi_status_recovering",
            KimiSessionStatus::Closed => "kimi_status_closed",
            KimiSessionStatus::Error => "kimi_status_error",
        },
    )
}

fn kimi_entry_kind_label<'a>(lang: &str, kind: &'a str) -> &'a str {
    tr(
        lang,
        match kind {
            "user" => "kimi_kind_user",
            "assistant" => "kimi_kind_assistant",
            "thought" => "kimi_kind_thought",
            "tool" => "kimi_kind_tool",
            "plan" => "kimi_kind_plan",
            "status" => "kimi_kind_status",
            other => other,
        },
    )
}

fn kimi_json_text(value: &serde_json::Value) -> String {
    serde_json::to_string_pretty(value).unwrap_or_else(|_| value.to_string())
}

fn kimi_permission_tab(
    app: &mut EguiApp,
    ui: &mut Ui,
    lang: &str,
    permission: pr_desk_rs::kimi_acp::KimiPermission,
) {
    egui::Frame::group(ui.style()).show(ui, |ui| {
        ui.strong(tr(lang, "kimi_permission_title"));
        ui.add(egui::Label::new(kimi_json_text(&permission.tool_call)).wrap());
        ui.horizontal_wrapped(|ui| {
            for option in permission.options {
                if ui.button(option.name).clicked()
                    && let Some(key) = app.kimi_key.clone()
                    && let Some(instance_id) = app
                        .kimi_session
                        .as_ref()
                        .map(|session| session.instance_id())
                {
                    let _ = app.cmd_tx.send(Cmd::KimiPermission {
                        key,
                        instance_id,
                        request_id: permission.request_id.clone(),
                        option_id: option.option_id,
                    });
                }
            }
        });
    });
}

fn kimi_session_tab(app: &mut EguiApp, ui: &mut Ui, lang: &str) {
    app.ensure_kimi_session();
    if app
        .kimi_new_confirm
        .is_some_and(|started| started.elapsed() > std::time::Duration::from_secs(3))
    {
        app.kimi_new_confirm = None;
    }
    let confirming_new = app.kimi_new_confirm.is_some();
    ui.horizontal_wrapped(|ui| {
        if ui
            .add_enabled(
                !app.kimi_preparing,
                egui::Button::new(tr(
                    lang,
                    if confirming_new {
                        "kimi_new_confirm"
                    } else {
                        "kimi_new"
                    },
                )),
            )
            .clicked()
        {
            if confirming_new {
                app.new_kimi_session();
            } else {
                app.kimi_new_confirm = Some(std::time::Instant::now());
            }
        }
        if ui
            .add_enabled(
                app.kimi_session.is_some(),
                egui::Button::new(tr(lang, "kimi_close")),
            )
            .clicked()
        {
            app.close_kimi_session();
        }
        if ui
            .add_enabled(
                !app.kimi_preparing,
                egui::Button::new(tr(lang, "kimi_reconnect")),
            )
            .clicked()
        {
            app.reconnect_kimi_session();
        }
    });
    if confirming_new {
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_millis(500));
    }

    let snapshot = app.kimi_snapshot.clone();
    let busy = snapshot
        .as_ref()
        .is_some_and(|snapshot| snapshot.turn.active);
    ui.horizontal_wrapped(|ui| {
        let recovering = snapshot.as_ref().is_some_and(|snapshot| {
            snapshot.status == pr_desk_rs::kimi_acp::KimiSessionStatus::Recovering
        });
        if app.kimi_preparing || busy || recovering {
            ui.add(egui::Spinner::new());
        }
        let status = if app.kimi_preparing {
            pr_desk_rs::kimi_acp::KimiSessionStatus::Preparing
        } else if let Some(snapshot) = snapshot.as_ref() {
            snapshot.status
        } else if app.kimi_manually_closed {
            pr_desk_rs::kimi_acp::KimiSessionStatus::Closed
        } else if !app.kimi_error.is_empty() {
            pr_desk_rs::kimi_acp::KimiSessionStatus::Error
        } else {
            pr_desk_rs::kimi_acp::KimiSessionStatus::Preparing
        };
        ui.strong(kimi_status_label(lang, status));
        if let Some(snapshot) = snapshot.as_ref() {
            if !snapshot.session_id.is_empty() {
                ui.weak(&snapshot.session_id);
            }
            if let Some(reason) = snapshot.turn.stop_reason.as_deref() {
                ui.weak(trf(lang, "kimi_stop_reason", &[reason]));
            }
        }
    });
    if !app.kimi_error.is_empty() {
        ui.add(
            egui::Label::new(
                RichText::new(&app.kimi_error)
                    .color(kind_color(LineKind::Del, ui.visuals().dark_mode)),
            )
            .wrap(),
        );
    }
    if let Some(error) = snapshot
        .as_ref()
        .and_then(|snapshot| snapshot.error.as_deref())
        .filter(|error| *error != app.kimi_error)
    {
        ui.add(
            egui::Label::new(
                RichText::new(error).color(kind_color(LineKind::Del, ui.visuals().dark_mode)),
            )
            .wrap(),
        );
    }

    if let Some(snapshot) = snapshot.as_ref() {
        for permission in snapshot.pending_permissions.clone() {
            kimi_permission_tab(app, ui, lang, permission);
        }
    }

    let timeline_height = (ui.available_height() - 96.0).max(80.0);
    let entries = snapshot
        .as_ref()
        .map(|snapshot| snapshot.entries.clone())
        .unwrap_or_default();
    egui::ScrollArea::vertical()
        .id_salt("kimi-acp-timeline")
        .auto_shrink([false, false])
        .stick_to_bottom(true)
        .max_height(timeline_height)
        .show(ui, |ui| {
            if entries.is_empty() {
                ui.add_space(12.0);
                ui.weak(tr(
                    lang,
                    if app.kimi_manually_closed {
                        "kimi_closed"
                    } else {
                        "kimi_empty"
                    },
                ));
            }
            for entry in entries {
                ui.horizontal_wrapped(|ui| {
                    ui.strong(kimi_entry_kind_label(lang, &entry.kind));
                    if let Some(status) = entry.status.as_deref() {
                        ui.weak(status);
                    }
                });
                if !entry.text.is_empty() {
                    ui.add(egui::Label::new(&entry.text).wrap());
                }
                if let Some(tool_call) = entry.tool_call.as_ref() {
                    ui.add(
                        egui::Label::new(
                            RichText::new(kimi_json_text(tool_call)).weak().size(11.0),
                        )
                        .wrap(),
                    );
                }
                ui.separator();
            }
        });

    ui.separator();
    let closed = snapshot
        .as_ref()
        .is_some_and(|snapshot| snapshot.status == pr_desk_rs::kimi_acp::KimiSessionStatus::Closed)
        || app.kimi_manually_closed;
    let can_compose = app.kimi_session.is_some() && !app.kimi_preparing && !closed;
    ui.horizontal(|ui| {
        let width = (ui.available_width() - 104.0).max(120.0);
        ui.add_enabled(
            can_compose,
            egui::TextEdit::multiline(&mut app.kimi_composer)
                .hint_text(tr(lang, "kimi_composer_hint"))
                .desired_rows(3)
                .desired_width(width),
        );
        if busy {
            if ui.button(tr(lang, "kimi_cancel")).clicked() {
                app.cancel_kimi_turn();
            }
        } else if ui
            .add_enabled(
                can_compose && !app.kimi_composer.trim().is_empty(),
                egui::Button::new(tr(lang, "kimi_send")),
            )
            .clicked()
        {
            app.send_kimi_prompt();
        }
    });
}

fn convo_tab(app: &mut EguiApp, ui: &mut Ui, convo: &[PlainConvoEntry], lang: &str) {
    if convo.is_empty() {
        ui.vertical_centered(|ui| {
            ui.add_space(24.0);
            ui.weak(tr(lang, "convo_empty_title"));
            ui.weak(tr(lang, "convo_empty_hint"));
        });
        return;
    }
    for e in convo {
        ui.horizontal_wrapped(|ui| {
            avatar_chip(ui, &e.author);
            ui.strong(&e.author);
            ui.weak(&e.time);
            let kind_label = match e.kind.as_str() {
                "commit" => "commit",
                "review" => "review",
                _ => "",
            };
            if !kind_label.is_empty() {
                ui.weak(format!("· {kind_label}"));
            }
        });
        if !e.text.is_empty() {
            egui_commonmark::CommonMarkViewer::new().show(ui, &mut app.md_cache, &e.text);
        }
        ui.separator();
    }
}

fn check_label(state: CheckState, lang: &str) -> &'static str {
    tr(
        lang,
        match state {
            CheckState::Success => "check_success",
            CheckState::Failure => "check_failure",
            CheckState::Pending => "check_pending",
        },
    )
}

fn checks_tab(ui: &mut Ui, checks: &[(String, CheckState)], lang: &str) {
    if checks.is_empty() {
        ui.vertical_centered(|ui| {
            ui.add_space(24.0);
            ui.weak(tr(lang, "checks_empty_title"));
            ui.weak(tr(lang, "checks_empty_hint"));
        });
        return;
    }
    for (name, state) in checks {
        // CI 检查名可非常长（如 "ci/circleci: build_linux_wheel_..."）——行内换行防溢出
        ui.horizontal_wrapped(|ui| {
            ui.colored_label(ci_color(state.as_str()), check_label(*state, lang));
            ui.label(name);
        });
    }
}

pub(crate) fn files_tab(ui: &mut Ui, files: &[(String, i64, i64)], lang: &str) {
    if files.is_empty() {
        ui.vertical_centered(|ui| {
            ui.add_space(24.0);
            ui.weak(tr(lang, "files_empty_title"));
            ui.weak(tr(lang, "files_empty_hint"));
        });
        return;
    }
    for (path, adds, dels) in files {
        // 文件路径可非常长——行内换行防溢出
        ui.horizontal_wrapped(|ui| {
            ui.monospace(path);
            ui.weak(format!("+{adds}/-{dels}"));
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn header_frame(ctx: &egui::Context, events: Vec<egui::Event>) -> (egui::Rect, bool) {
        let mut rect = egui::Rect::NOTHING;
        let mut clicked = false;
        let output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(400.0, 300.0),
                )),
                events,
                ..Default::default()
            },
            |ui| {
                let resp = disclosure_header(ui, RichText::new("To Review (11)"), false);
                rect = resp.rect;
                clicked = resp.clicked();
            },
        );
        output.drop_without_applying_deltas();
        (rect, clicked)
    }

    #[test]
    fn score_colors_have_five_distinct_tiers() {
        let high = pr_desk_rs::reviewer::HIGH_QUALITY_THRESHOLD;
        for dark in [false, true] {
            let colors = [5.9, 6.0, 7.0, high, 9.0].map(|score| score_color(score, dark));
            for pair in colors.windows(2) {
                assert_ne!(pair[0], pair[1], "相邻评分档位必须有不同颜色");
            }
            for score in [0.0, 5.0, 5.9] {
                assert_eq!(score_color(score, dark), kind_color(LineKind::Del, dark));
            }
            assert_eq!(score_color(6.9, dark), score_color(6.0, dark));
            assert_eq!(score_color(7.9, dark), score_color(7.0, dark));
            assert_eq!(score_color(high + 0.9, dark), score_color(high, dark));
            assert_ne!(score_color(high - 0.1, dark), score_color(high, dark));
        }
    }

    #[test]
    fn checks_use_normalized_state_for_new_and_legacy_json() {
        let checks = parse_checks_json(
            &serde_json::json!([
                {"name": "new-success", "conclusion": "success"},
                {"name": "new-failure", "conclusion": "failure"},
                {"name": "new-pending", "conclusion": "pending"},
                {"name": "old-neutral", "conclusion": "neutral"},
                {"name": "old-running", "status": "in_progress", "conclusion": null}
            ])
            .to_string(),
        );
        let states: Vec<CheckState> = checks.into_iter().map(|(_, state)| state).collect();
        assert_eq!(
            states,
            vec![
                CheckState::Success,
                CheckState::Failure,
                CheckState::Pending,
                CheckState::Success,
                CheckState::Pending,
            ]
        );
        assert_eq!(check_label(CheckState::Success, "en"), "Passed");
        assert_eq!(check_label(CheckState::Pending, "en"), "Running");
        assert_eq!(check_label(CheckState::Failure, "en"), "Failed");
    }

    #[test]
    fn quality_score_distinguishes_unscored_from_zero() {
        assert_eq!(quality_score_text(None, "zh"), "未评分");
        assert_eq!(quality_score_text(None, "en"), "Not scored");
        assert_eq!(quality_score_text(Some(0.0), "zh"), "0.0");
        assert_eq!(quality_score_text(Some(0.0), "en"), "0.0");
    }

    #[test]
    fn quality_weights_and_labels_follow_specs_and_current_language() {
        for lang in ["zh", "en"] {
            let title = quality_dimensions_title(lang);
            for spec in pr_desk_rs::reviewer::QUALITY_DIMENSION_SPECS {
                let label = dim_label(spec.key, lang);
                assert!(title.contains(label.as_ref()), "{title}");
                let percent = spec.weight * 100.0;
                assert!(title.contains(&format!("{percent:.0}%")), "{title}");
                assert_eq!(quality_dimension_label(spec.key, lang), label);
                assert_eq!(
                    quality_dimension_label(dim_label(spec.key, "zh").as_ref(), lang),
                    label
                );
                assert_eq!(
                    quality_dimension_label(dim_label(spec.key, "en").as_ref(), lang),
                    label
                );
            }
        }
        assert_eq!(
            quality_dimension_label("custom_dimension", "en"),
            "custom_dimension"
        );
    }

    #[test]
    fn quality_provenance_marks_legacy_scores_and_old_heads() {
        let current = pr_desk_rs::reviewer::QUALITY_SCORING_VERSION;
        assert!(quality_provenance_labels(current, "head-a", "head-a", "zh").is_empty());
        assert!(quality_provenance_labels(current, "head-a", "", "zh").is_empty());
        assert_eq!(
            quality_provenance_labels("legacy", "head-a", "head-a", "en"),
            vec!["Legacy score"]
        );
        assert_eq!(
            quality_provenance_labels(current, "head-a", "head-b", "zh"),
            vec!["旧 head 评审"]
        );
        assert_eq!(
            quality_provenance_labels("legacy", "head-a", "head-b", "en"),
            vec!["Legacy score", "Review of an older head"]
        );
    }

    #[test]
    fn importance_group_labels_ignore_language_snapshots() {
        let importance = ImportanceProps {
            factors: vec![ImportanceFactorProps {
                group: "how_bad".into(),
                label: "缺陷严重度".into(),
                label_key: "importance_group_how_bad".into(),
                ..Default::default()
            }],
            ..Default::default()
        };
        assert_eq!(
            importance_group_views(&importance, "en")[0].label,
            "How bad"
        );
        assert_eq!(
            importance_group_views(&importance, "zh")[0].label,
            "缺陷严重度"
        );
    }

    #[test]
    fn importance_groups_have_distinct_colors() {
        for dark in [false, true] {
            let colors: Vec<Color32> = IMPORTANCE_GROUPS
                .iter()
                .map(|group| importance_group_color(group, dark))
                .collect();
            for (index, color) in colors.iter().enumerate() {
                assert!(colors[..index].iter().all(|other| other != color));
            }
        }
    }

    fn importance_factor(group: &str, points: i32, max_points: u32) -> ImportanceFactorProps {
        ImportanceFactorProps {
            group: group.to_string(),
            label: group.to_string(),
            points,
            max_points,
            ..Default::default()
        }
    }

    fn importance_views(factors: Vec<ImportanceFactorProps>) -> Vec<ImportanceGroupView> {
        importance_group_views(
            &ImportanceProps {
                factors,
                ..Default::default()
            },
            "zh",
        )
    }

    fn group_view<'a>(groups: &'a [ImportanceGroupView], name: &str) -> &'a ImportanceGroupView {
        groups.iter().find(|group| group.group == name).unwrap()
    }

    #[test]
    fn importance_group_views_sum_snapshot_points_and_limits() {
        let groups = importance_views(vec![
            importance_factor("how_bad", 50, 50),
            importance_factor("who_it_hits", 10, 20),
            importance_factor("who_it_hits", 6, 6),
        ]);
        let severity = group_view(&groups, "how_bad");
        assert_eq!(severity.points, 50);
        assert_eq!(severity.max_points, 50);
        assert_eq!(severity.fraction, 1.0);
        assert_eq!(importance_group_score_label(severity), "+5.0/5.0");

        let reach = group_view(&groups, "who_it_hits");
        assert_eq!(reach.points, 16);
        assert_eq!(reach.max_points, 26);
        assert!((reach.fraction - 16.0 / 26.0).abs() < f32::EPSILON);
        assert_eq!(importance_group_score_label(reach), "+1.6/2.6");
    }

    #[test]
    fn importance_group_views_keep_legacy_limits_and_handle_zero() {
        let legacy = importance_views(vec![importance_factor("how_bad", 30, 30)]);
        assert_eq!(
            importance_group_score_label(group_view(&legacy, "how_bad")),
            "+3.0/3.0"
        );

        let zero = importance_views(vec![importance_factor("evidence", 5, 0)]);
        assert_eq!(group_view(&zero, "evidence").fraction, 0.0);
        assert_eq!(
            importance_group_score_label(group_view(&zero, "evidence")),
            "+0.5/0.0"
        );
    }

    #[test]
    fn importance_summary_never_overflows_and_uses_real_penalty_width() {
        let high = importance_views(vec![
            importance_factor("how_bad", 50, 50),
            importance_factor("release", 10, 10),
            importance_factor("who_it_hits", 26, 26),
            importance_factor("evidence", 10, 10),
            importance_factor("community", 10, 10),
            importance_factor("pr_signals", 25, 25),
            importance_factor("penalty", -15, 15),
        ]);
        let (widths, penalty_width) = importance_summary_widths(&high, 600.0);
        assert!((widths.iter().sum::<f32>() - 600.0 * 131.0 / 146.0).abs() < 0.001);
        assert!((penalty_width - 600.0 * 15.0 / 146.0).abs() < 0.001);
        assert!(widths.iter().all(|width| *width >= 0.0));
        assert!(widths.iter().sum::<f32>() + penalty_width <= 600.001);

        let below_cap = importance_views(vec![
            importance_factor("pr_signals", 80, 80),
            importance_factor("penalty", -20, 20),
        ]);
        let (widths, penalty_width) = importance_summary_widths(&below_cap, 600.0);
        assert!((widths.iter().sum::<f32>() - 400.0).abs() < 0.001);
        assert!((penalty_width - 100.0).abs() < 0.001);
    }

    #[test]
    fn importance_score_notes_explain_both_clamped_ends() {
        assert_eq!(
            importance_score_note(131, "zh").as_deref(),
            Some("原始 13.1 · 已封顶")
        );
        assert_eq!(
            importance_score_note(131, "en").as_deref(),
            Some("Raw 13.1 · capped at 10.0")
        );
        assert_eq!(
            importance_score_note(-5, "zh").as_deref(),
            Some("原始 -0.5 · 已截断至 0")
        );
        assert_eq!(
            importance_score_note(-5, "en").as_deref(),
            Some("Raw -0.5 · clamped to 0.0")
        );
        assert_eq!(importance_score_note(100, "zh"), None);
        assert_eq!(importance_score_note(0, "zh"), None);
    }

    #[test]
    fn disclosure_header_clickable_on_icon_and_text() {
        for click_icon in [true, false] {
            let ctx = egui::Context::default();
            let (rect, _) = header_frame(&ctx, Vec::new());
            let pos = if click_icon {
                rect.left_center() + egui::vec2(6.0, 0.0)
            } else {
                rect.right_center() - egui::vec2(4.0, 0.0)
            };
            let _ = header_frame(&ctx, vec![egui::Event::PointerMoved(pos)]);
            let button = |pressed| egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            };
            let (_, pressed) = header_frame(&ctx, vec![button(true)]);
            let (_, released) = header_frame(&ctx, vec![button(false)]);
            assert!(pressed || released, "click_icon={click_icon}");
        }
    }

    fn assert_rect_eq(actual: egui::Rect, expected: egui::Rect) {
        assert!(
            (actual.left() - expected.left()).abs() < 0.001,
            "{actual:?}"
        );
        assert!((actual.top() - expected.top()).abs() < 0.001, "{actual:?}");
        assert!(
            (actual.width() - expected.width()).abs() < 0.001,
            "{actual:?}"
        );
        assert!(
            (actual.height() - expected.height()).abs() < 0.001,
            "{actual:?}"
        );
    }

    #[test]
    fn detail_overlay_uses_translucent_fill_only_for_glass() {
        let regular = egui::Visuals::dark();
        assert_eq!(detail_overlay_fill(&regular).a(), 255);

        let mut glass = egui::Visuals::dark();
        glass.window_fill = Color32::from_rgba_unmultiplied(20, 27, 44, 238);
        for (dark, alpha) in [(true, 190), (false, 210)] {
            glass.dark_mode = dark;
            let rgba = detail_overlay_fill(&glass).to_srgba_unmultiplied();
            assert_eq!(rgba[3], alpha);
            for (actual, expected) in rgba[..3].iter().zip([20, 27, 44]) {
                assert!((*actual).abs_diff(expected) <= 1, "{rgba:?}");
            }
        }
    }

    #[test]
    fn detail_overlay_uses_narrow_cap_and_unbounded_wide_fraction() {
        assert_rect_eq(
            detail_overlay_rect(egui::Rect::from_min_size(
                egui::pos2(100.0, 50.0),
                egui::vec2(1000.0, 700.0),
            )),
            egui::Rect::from_min_size(egui::pos2(240.0, 66.0), egui::vec2(860.0, 668.0)),
        );
        assert_rect_eq(
            detail_overlay_rect(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1200.0, 900.0),
            )),
            egui::Rect::from_min_size(egui::pos2(340.0, 16.0), egui::vec2(860.0, 868.0)),
        );
        assert_rect_eq(
            detail_overlay_rect(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1440.0, 900.0),
            )),
            egui::Rect::from_min_size(egui::pos2(288.0, 16.0), egui::vec2(1152.0, 868.0)),
        );
        assert_rect_eq(
            detail_overlay_rect(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(2560.0, 1440.0),
            )),
            egui::Rect::from_min_size(egui::pos2(512.0, 16.0), egui::vec2(2048.0, 1408.0)),
        );
    }

    #[test]
    fn detail_overlay_is_nearly_full_width_on_narrow_screens() {
        assert_rect_eq(
            detail_overlay_rect(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(390.0, 844.0),
            )),
            egui::Rect::from_min_size(egui::pos2(16.0, 16.0), egui::vec2(374.0, 812.0)),
        );
        assert_rect_eq(
            detail_overlay_rect(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(720.0, 600.0),
            )),
            egui::Rect::from_min_size(egui::pos2(16.0, 16.0), egui::vec2(704.0, 568.0)),
        );
    }

    #[test]
    fn detail_overlay_never_produces_negative_sizes_on_tiny_screens() {
        let rect = detail_overlay_rect(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(8.0, 20.0),
        ));
        assert_eq!(rect.size(), egui::Vec2::ZERO);
        assert_eq!(rect.min, egui::pos2(8.0, 10.0));
    }

    fn pointer_click(pos: egui::Pos2, pressed: bool) -> egui::Event {
        egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        }
    }

    struct RealOverlayState {
        open: bool,
        detail_active: bool,
        background_clicks: usize,
        backdrop_clicks: usize,
    }

    impl RealOverlayState {
        fn open() -> Self {
            Self {
                open: true,
                detail_active: false,
                background_clicks: 0,
                backdrop_clicks: 0,
            }
        }
    }

    #[derive(Default)]
    struct RealOverlayFrame {
        detail_rect: Option<egui::Rect>,
        detail_scroll_rect: Option<egui::Rect>,
        detail_scroll_offset: f32,
        panel_rect: Option<egui::Rect>,
    }

    fn real_overlay_frame_at(
        ctx: &egui::Context,
        state: &mut RealOverlayState,
        viewport_size: egui::Vec2,
        events: Vec<egui::Event>,
    ) -> RealOverlayFrame {
        let mut frame = RealOverlayFrame::default();
        let output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, viewport_size)),
                events,
                ..Default::default()
            },
            |ui| {
                let ctx = ui.ctx().clone();
                egui::CentralPanel::default().show(ui, |ui| {
                    let response = ui.put(ui.max_rect(), egui::Button::new("background"));
                    state.background_clicks += usize::from(response.clicked());
                });
                if state.open {
                    let overlay = show_detail_overlay(&ctx, |ui| {
                        let scroll = egui::ScrollArea::vertical()
                            .id_salt("test-real-detail-scroll")
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                ui.add_space(64.0);
                                let label = if state.detail_active {
                                    "active"
                                } else {
                                    "inactive"
                                };
                                let response = ui.button(label);
                                frame.detail_rect = Some(response.rect);
                                if response.clicked() {
                                    state.detail_active = !state.detail_active;
                                }
                                for i in 0..100 {
                                    ui.label(format!("detail row {i}"));
                                }
                            });
                        frame.detail_scroll_rect = Some(scroll.inner_rect);
                        frame.detail_scroll_offset = scroll.state.clamped_offset().y;
                    });
                    if overlay.close {
                        state.open = false;
                        state.backdrop_clicks += 1;
                    }
                    frame.panel_rect = Some(overlay.panel_rect);
                }
            },
        );
        output.drop_without_applying_deltas();
        frame
    }

    fn real_overlay_frame(
        ctx: &egui::Context,
        state: &mut RealOverlayState,
        events: Vec<egui::Event>,
    ) -> RealOverlayFrame {
        real_overlay_frame_at(ctx, state, egui::vec2(1000.0, 700.0), events)
    }

    #[test]
    fn real_overlay_controls_never_click_through_and_only_outside_closes() {
        let ctx = egui::Context::default();
        let mut state = RealOverlayState::open();
        let _ = real_overlay_frame(&ctx, &mut state, Vec::new());
        let settled = real_overlay_frame(&ctx, &mut state, Vec::new());

        let detail_pos = settled.detail_rect.unwrap().center();
        let _ = real_overlay_frame(
            &ctx,
            &mut state,
            vec![egui::Event::PointerMoved(detail_pos)],
        );
        let _ = real_overlay_frame(&ctx, &mut state, vec![pointer_click(detail_pos, true)]);
        assert!(state.open);
        let _ = real_overlay_frame(&ctx, &mut state, vec![pointer_click(detail_pos, false)]);
        assert!(state.detail_active);
        assert!(state.open);
        assert_eq!(state.background_clicks, 0);
        assert_eq!(state.backdrop_clicks, 0);

        let panel = settled.panel_rect.unwrap();
        for pos in [
            panel.left_top() + egui::vec2(1.0, 1.0),
            panel.right_top() + egui::vec2(-1.0, 1.0),
            panel.left_bottom() + egui::vec2(1.0, -1.0),
            panel.right_bottom() + egui::vec2(-1.0, -1.0),
        ] {
            let _ = real_overlay_frame(&ctx, &mut state, vec![egui::Event::PointerMoved(pos)]);
            let _ = real_overlay_frame(&ctx, &mut state, vec![pointer_click(pos, true)]);
            assert!(state.open, "panel edge pressed at {pos:?}");
            let _ = real_overlay_frame(&ctx, &mut state, vec![pointer_click(pos, false)]);
            assert!(state.open, "panel edge released at {pos:?}");
        }
        assert_eq!(state.background_clicks, 0);
        assert_eq!(state.backdrop_clicks, 0);

        let inside = panel.left_top() + egui::vec2(1.0, 1.0);
        let outside = egui::pos2(panel.left() - 8.0, panel.top() + 1.0);
        let _ = real_overlay_frame(&ctx, &mut state, vec![egui::Event::PointerMoved(inside)]);
        let _ = real_overlay_frame(&ctx, &mut state, vec![pointer_click(inside, true)]);
        let _ = real_overlay_frame(
            &ctx,
            &mut state,
            vec![
                egui::Event::PointerMoved(outside),
                pointer_click(outside, false),
            ],
        );
        assert!(state.open, "inside press must not close on outside release");

        let _ = real_overlay_frame(&ctx, &mut state, vec![pointer_click(outside, true)]);
        let _ = real_overlay_frame(
            &ctx,
            &mut state,
            vec![
                egui::Event::PointerMoved(inside),
                pointer_click(inside, false),
            ],
        );
        assert!(state.open, "outside press must not close on inside release");
        assert_eq!(state.background_clicks, 0);
        assert_eq!(state.backdrop_clicks, 0);

        let outside = egui::pos2(panel.left() - 8.0, panel.center().y);
        let _ = real_overlay_frame(&ctx, &mut state, vec![egui::Event::PointerMoved(outside)]);
        let _ = real_overlay_frame(&ctx, &mut state, vec![pointer_click(outside, true)]);
        assert!(state.open);
        let _ = real_overlay_frame(&ctx, &mut state, vec![pointer_click(outside, false)]);
        assert!(!state.open);
        assert_eq!(state.backdrop_clicks, 1);
        assert_eq!(state.background_clicks, 0);
    }

    #[test]
    fn real_overlay_resize_press_release_uses_current_panel_geometry() {
        let ctx = egui::Context::default();
        let mut state = RealOverlayState::open();
        let _ = real_overlay_frame(&ctx, &mut state, Vec::new());
        let _ = real_overlay_frame(&ctx, &mut state, Vec::new());

        let resized_size = egui::vec2(390.0, 844.0);
        let resized_panel =
            detail_overlay_rect(egui::Rect::from_min_size(egui::Pos2::ZERO, resized_size));
        let edge = resized_panel.left_top() + egui::vec2(2.0, 2.0);
        let _ = real_overlay_frame_at(
            &ctx,
            &mut state,
            resized_size,
            vec![
                egui::Event::PointerMoved(edge),
                pointer_click(edge, true),
                pointer_click(edge, false),
            ],
        );
        assert!(state.open, "resize click closed the overlay");
        assert_eq!(state.backdrop_clicks, 0);
        assert_eq!(state.background_clicks, 0);

        let _ = real_overlay_frame_at(&ctx, &mut state, resized_size, Vec::new());
        let resized = real_overlay_frame_at(&ctx, &mut state, resized_size, Vec::new());
        let detail_pos = resized.detail_rect.unwrap().center();
        let _ = real_overlay_frame_at(
            &ctx,
            &mut state,
            resized_size,
            vec![egui::Event::PointerMoved(detail_pos)],
        );
        let _ = real_overlay_frame_at(
            &ctx,
            &mut state,
            resized_size,
            vec![pointer_click(detail_pos, true)],
        );
        let _ = real_overlay_frame_at(
            &ctx,
            &mut state,
            resized_size,
            vec![pointer_click(detail_pos, false)],
        );
        assert!(state.detail_active);
        assert!(state.open);
        assert_eq!(state.background_clicks, 0);
    }

    #[test]
    fn real_overlay_scrolled_control_click_does_not_close_or_reach_background() {
        let ctx = egui::Context::default();
        let mut state = RealOverlayState::open();
        let _ = real_overlay_frame(&ctx, &mut state, Vec::new());
        let settled = real_overlay_frame(&ctx, &mut state, Vec::new());
        let scroll_pos = settled.detail_scroll_rect.unwrap().center();
        let _ = real_overlay_frame(
            &ctx,
            &mut state,
            vec![egui::Event::PointerMoved(scroll_pos)],
        );
        let mut scrolled = real_overlay_frame(&ctx, &mut state, vec![mouse_wheel()]);
        assert!(scrolled.detail_scroll_offset > 0.0);
        assert!(state.open);
        assert_eq!(state.background_clicks, 0);
        assert_eq!(state.backdrop_clicks, 0);
        for _ in 0..8 {
            scrolled = real_overlay_frame(&ctx, &mut state, Vec::new());
        }

        let detail_pos = scrolled.detail_rect.unwrap().center();
        let _ = real_overlay_frame(
            &ctx,
            &mut state,
            vec![egui::Event::PointerMoved(detail_pos)],
        );
        let _ = real_overlay_frame(&ctx, &mut state, vec![pointer_click(detail_pos, true)]);
        assert!(state.open);
        let _ = real_overlay_frame(&ctx, &mut state, vec![pointer_click(detail_pos, false)]);
        assert!(state.detail_active);
        assert!(state.open);
        assert_eq!(state.background_clicks, 0);
        assert_eq!(state.backdrop_clicks, 0);
    }

    #[derive(Default)]
    struct ScrollFrame {
        background_offset: f32,
        detail_offset: f32,
        detail_scroll_rect: Option<egui::Rect>,
    }

    fn scroll_frame(ctx: &egui::Context, events: Vec<egui::Event>) -> ScrollFrame {
        let mut frame = ScrollFrame::default();
        let output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1000.0, 700.0),
                )),
                events,
                ..Default::default()
            },
            |ui| {
                let ctx = ui.ctx().clone();
                egui::CentralPanel::default().show(ui, |ui| {
                    let scroll = egui::ScrollArea::vertical()
                        .id_salt("test-background-scroll")
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            for i in 0..100 {
                                ui.label(format!("background {i}"));
                            }
                        });
                    frame.background_offset = scroll.state.clamped_offset().y;
                });
                show_detail_overlay(&ctx, |ui| {
                    let scroll = egui::ScrollArea::vertical()
                        .id_salt("test-detail-scroll")
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            for i in 0..100 {
                                ui.label(format!("detail {i}"));
                            }
                        });
                    frame.detail_offset = scroll.state.clamped_offset().y;
                    frame.detail_scroll_rect = Some(scroll.inner_rect);
                });
            },
        );
        output.drop_without_applying_deltas();
        frame
    }

    fn mouse_wheel() -> egui::Event {
        egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: egui::vec2(0.0, -48.0),
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Wheel,
            modifiers: egui::Modifiers::NONE,
        }
    }

    #[test]
    fn detail_overlay_recomputes_actual_area_after_viewport_resize() {
        let ctx = egui::Context::default();
        let mut state = RealOverlayState::open();
        let _ = real_overlay_frame(&ctx, &mut state, Vec::new());
        let _ = real_overlay_frame(&ctx, &mut state, Vec::new());

        for (size, expected) in [
            (
                egui::vec2(390.0, 844.0),
                egui::Rect::from_min_size(egui::pos2(16.0, 16.0), egui::vec2(374.0, 812.0)),
            ),
            (
                egui::vec2(1440.0, 900.0),
                egui::Rect::from_min_size(egui::pos2(288.0, 16.0), egui::vec2(1152.0, 868.0)),
            ),
        ] {
            let _ = real_overlay_frame_at(&ctx, &mut state, size, Vec::new());
            let resized = real_overlay_frame_at(&ctx, &mut state, size, Vec::new());
            assert_rect_eq(resized.panel_rect.unwrap(), expected);
            assert!(state.open);
        }
    }

    #[test]
    fn detail_overlay_scrolls_content_without_scrolling_background() {
        let ctx = egui::Context::default();
        let _ = scroll_frame(&ctx, Vec::new());
        let settled = scroll_frame(&ctx, Vec::new());

        let background_pos = egui::pos2(30.0, 300.0);
        let _ = scroll_frame(&ctx, vec![egui::Event::PointerMoved(background_pos)]);
        let background_scroll = scroll_frame(&ctx, vec![mouse_wheel()]);
        assert_eq!(background_scroll.background_offset, 0.0);
        assert_eq!(background_scroll.detail_offset, 0.0);

        let detail_pos = settled.detail_scroll_rect.unwrap().center();
        let _ = scroll_frame(&ctx, vec![egui::Event::PointerMoved(detail_pos)]);
        let detail_scroll = scroll_frame(&ctx, vec![mouse_wheel()]);
        assert!(detail_scroll.detail_offset > 0.0);
        assert_eq!(detail_scroll.background_offset, 0.0);
    }

    #[test]
    fn elapsed_text_uses_compact_clock_format() {
        assert_eq!(elapsed_text(0), "00:00");
        assert_eq!(elapsed_text(65), "01:05");
        assert_eq!(elapsed_text(3599), "59:59");
        assert_eq!(elapsed_text(3661), "01:01:01");
    }
}
