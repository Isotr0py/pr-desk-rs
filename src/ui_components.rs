//! Shared, presentation-only Desktop controls and visual semantics.

use egui::{Color32, FontId, RichText, Ui};
use pr_desk_rs::diffview::LineKind;

use crate::{avatars, state::avatar_initial};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AvatarKind {
    User,
    Org,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScoreTone {
    Neutral,
    Excellent,
    High,
    Medium,
    Low,
    Poor,
}

pub fn score_tone(score: Option<f64>) -> ScoreTone {
    let Some(score) = score.filter(|score| score.is_finite()) else {
        return ScoreTone::Neutral;
    };
    if score >= 9.0 {
        ScoreTone::Excellent
    } else if score >= pr_desk_rs::reviewer::HIGH_QUALITY_THRESHOLD {
        ScoreTone::High
    } else if score >= 7.0 {
        ScoreTone::Medium
    } else if score >= 6.0 {
        ScoreTone::Low
    } else {
        ScoreTone::Poor
    }
}

pub fn metric_text(score: Option<f64>) -> String {
    score
        .filter(|score| score.is_finite())
        .map_or_else(|| "—".into(), |score| format!("{score:.1}"))
}

pub fn score_color(score: f64, dark: bool) -> Color32 {
    score_tint(score_tone(Some(score)), dark)
}

pub fn score_tint(tone: ScoreTone, dark: bool) -> Color32 {
    match (tone, dark) {
        (ScoreTone::Excellent, false) => Color32::from_rgb(9, 105, 218),
        (ScoreTone::High, false) => Color32::from_rgb(26, 127, 55),
        (ScoreTone::Medium, false) => Color32::from_rgb(154, 103, 0),
        (ScoreTone::Low, false) => Color32::from_rgb(188, 76, 0),
        (ScoreTone::Poor, false) => Color32::from_rgb(207, 34, 46),
        (ScoreTone::Excellent, true) => Color32::from_rgb(88, 166, 255),
        (ScoreTone::High, true) => Color32::from_rgb(63, 185, 80),
        (ScoreTone::Medium, true) => Color32::from_rgb(210, 153, 34),
        (ScoreTone::Low, true) => Color32::from_rgb(240, 136, 62),
        (ScoreTone::Poor, true) => Color32::from_rgb(248, 81, 73),
        (ScoreTone::Neutral, _) => Color32::GRAY,
    }
}

pub fn accent(dark: bool) -> Color32 {
    if dark {
        Color32::from_rgb(167, 139, 250)
    } else {
        Color32::from_rgb(124, 58, 237)
    }
}

pub fn kind_color(kind: LineKind, dark: bool) -> Color32 {
    match (kind, dark) {
        (LineKind::Add, true) => Color32::from_rgb(86, 211, 100),
        (LineKind::Add, false) => Color32::from_rgb(26, 127, 55),
        (LineKind::Del, true) => Color32::from_rgb(248, 81, 73),
        (LineKind::Del, false) => Color32::from_rgb(209, 36, 47),
        (LineKind::Hunk, true) => Color32::from_rgb(96, 165, 250),
        (LineKind::Hunk, false) => Color32::from_rgb(37, 99, 235),
        (LineKind::Meta, true) => Color32::from_rgb(160, 160, 160),
        (LineKind::Meta, false) => Color32::from_rgb(90, 90, 90),
        (LineKind::Ctx, true) => Color32::from_rgb(190, 190, 190),
        (LineKind::Ctx, false) => Color32::from_rgb(80, 80, 80),
    }
}

pub fn kind_bg(kind: LineKind, dark: bool) -> Option<Color32> {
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

pub fn ci_color(ci: &str) -> Color32 {
    if ci.contains("success") || ci.contains("pass") || ci == "neutral" {
        Color32::from_rgb(46, 160, 67)
    } else if ci.contains("fail") || ci.contains("error") || ci == "timed_out" {
        Color32::from_rgb(209, 36, 47)
    } else if ci.is_empty() || ci == "unknown" {
        Color32::GRAY
    } else {
        Color32::from_rgb(191, 135, 0)
    }
}

pub fn state_color(state: &str, dark: bool) -> Color32 {
    match state {
        "merged" => Color32::from_rgb(137, 87, 229),
        "closed" | "rejected" | "failed" => kind_color(LineKind::Del, dark),
        "pending" | "running" | "queued" => Color32::from_rgb(191, 135, 0),
        _ => kind_color(LineKind::Add, dark),
    }
}

pub fn severity_color(severity: &str, dark: bool) -> Color32 {
    match severity {
        "critical" | "high" | "error" => kind_color(LineKind::Del, dark),
        "medium" | "warning" | "warn" => Color32::from_rgb(191, 135, 0),
        _ => kind_color(LineKind::Ctx, dark),
    }
}

pub fn paint_avatar(ui: &Ui, rect: egui::Rect, name: &str, kind: AvatarKind) {
    let texture = match kind {
        AvatarKind::User => avatars::get_avatar(ui.ctx(), name),
        AvatarKind::Org => avatars::get_org_icon(ui.ctx(), name),
    };
    if let Some(texture) = texture {
        ui.painter().image(
            texture.id(),
            rect,
            egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
            Color32::WHITE,
        );
        return;
    }
    let fallback = if name.is_empty() { "?" } else { name };
    match kind {
        AvatarKind::User => {
            ui.painter().circle_filled(
                rect.center(),
                rect.width().min(rect.height()) / 2.0,
                Color32::from_rgb(90, 90, 120),
            );
        }
        AvatarKind::Org => {
            ui.painter()
                .rect_filled(rect, 4.0, ui.visuals().widgets.inactive.bg_fill);
        }
    }
    ui.painter().text(
        rect.center(),
        egui::Align2::CENTER_CENTER,
        avatar_initial(fallback),
        FontId::proportional((rect.height() * 0.52).max(8.0)),
        if matches!(kind, AvatarKind::User) {
            Color32::WHITE
        } else {
            ui.visuals().text_color()
        },
    );
}

pub fn avatar(ui: &mut Ui, name: &str, size: f32, kind: AvatarKind) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(egui::vec2(size, size), egui::Sense::hover());
    paint_avatar(ui, rect, name, kind);
    response
}

pub fn disclosure_header(ui: &mut Ui, text: RichText, expanded: bool) -> egui::Response {
    let response = ui
        .horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            let (rect, icon) = ui.allocate_exact_size(egui::vec2(12.0, 24.0), egui::Sense::click());
            let center = rect.center();
            let stroke = egui::Stroke::new(1.5, ui.visuals().weak_text_color());
            let points = if expanded {
                [
                    center + egui::vec2(-3.0, -1.5),
                    center + egui::vec2(0.0, 1.5),
                    center + egui::vec2(3.0, -1.5),
                ]
            } else {
                [
                    center + egui::vec2(-1.5, -3.0),
                    center + egui::vec2(1.5, 0.0),
                    center + egui::vec2(-1.5, 3.0),
                ]
            };
            ui.painter().line_segment([points[0], points[1]], stroke);
            ui.painter().line_segment([points[1], points[2]], stroke);
            icon.union(ui.add(egui::Label::new(text).sense(egui::Sense::click())))
        })
        .inner;
    if response.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    response
}

pub fn badge(ui: &mut Ui, text: impl Into<String>, color: Color32) -> egui::Response {
    let text = text.into();
    egui::Frame::new()
        .fill(color.gamma_multiply(if ui.visuals().dark_mode { 0.18 } else { 0.10 }))
        .stroke(egui::Stroke::new(1.0, color.gamma_multiply(0.35)))
        .corner_radius(6.0)
        .inner_margin(egui::Margin::symmetric(6, 2))
        .show(ui, |ui| {
            ui.label(RichText::new(text).size(11.0).color(color));
        })
        .response
}

pub fn section(ui: &mut Ui, add_contents: impl FnOnce(&mut Ui)) -> egui::InnerResponse<()> {
    egui::Frame::new()
        .fill(ui.visuals().faint_bg_color)
        .stroke(egui::Stroke::new(
            1.0,
            ui.visuals().widgets.noninteractive.bg_stroke.color,
        ))
        .corner_radius(8.0)
        .inner_margin(egui::Margin::same(12))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add_contents(ui);
        })
}

pub fn section_heading(ui: &mut Ui, title: &str, detail: Option<String>) {
    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new(title).size(13.0).strong());
        if let Some(detail) = detail {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.weak(detail);
            });
        }
    });
    ui.add_space(6.0);
}

pub fn empty_state(ui: &mut Ui, title: &str, hint: &str) {
    ui.vertical_centered(|ui| {
        ui.add_space(30.0);
        ui.label(
            RichText::new("◇")
                .size(28.0)
                .color(accent(ui.visuals().dark_mode)),
        );
        ui.add_space(8.0);
        ui.strong(title);
        ui.add_space(4.0);
        ui.weak(hint);
        ui.add_space(24.0);
    });
}

pub fn loading_state(ui: &mut Ui, label: &str) {
    ui.vertical_centered(|ui| {
        ui.add_space(28.0);
        ui.add(egui::Spinner::new());
        ui.add_space(8.0);
        ui.weak(label);
    });
}

pub fn inline_error(ui: &mut Ui, message: &str) {
    if message.is_empty() {
        return;
    }
    let color = kind_color(LineKind::Del, ui.visuals().dark_mode);
    egui::Frame::new()
        .fill(color.gamma_multiply(0.10))
        .stroke(egui::Stroke::new(1.0, color.gamma_multiply(0.4)))
        .corner_radius(6.0)
        .inner_margin(egui::Margin::symmetric(10, 7))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.colored_label(color, message);
        });
}

pub fn progress_bar(ui: &mut Ui, fraction: f32, color: Color32, height: f32) {
    let (rect, _) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), height),
        egui::Sense::hover(),
    );
    ui.painter()
        .rect_filled(rect, height / 2.0, ui.visuals().extreme_bg_color);
    let mut fill = rect;
    fill.set_width(rect.width() * fraction.clamp(0.0, 1.0));
    ui.painter().rect_filled(fill, height / 2.0, color);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn metric_and_tone_distinguish_null_zero_and_invalid_scores() {
        assert_eq!(metric_text(None), "—");
        assert_eq!(metric_text(Some(f64::NAN)), "—");
        assert_eq!(metric_text(Some(0.0)), "0.0");
        assert_eq!(score_tone(None), ScoreTone::Neutral);
        assert_eq!(score_tone(Some(f64::NAN)), ScoreTone::Neutral);
        assert_eq!(score_tone(Some(0.0)), ScoreTone::Poor);
        assert_eq!(score_tone(Some(8.0)), ScoreTone::High);
        assert_eq!(score_tone(Some(9.0)), ScoreTone::Excellent);
        for dark in [false, true] {
            let colors = [5.9, 6.0, 7.0, 8.0, 9.0].map(|score| score_color(score, dark));
            for pair in colors.windows(2) {
                assert_ne!(pair[0], pair[1]);
            }
        }
    }

    #[test]
    fn disclosure_icon_and_text_share_one_click_target() {
        for click_icon in [true, false] {
            let ctx = egui::Context::default();
            let mut rect = egui::Rect::NOTHING;
            let output = ctx.run_ui(Default::default(), |ui| {
                rect = disclosure_header(ui, RichText::new("Group"), false).rect;
            });
            output.drop_without_applying_deltas();
            let position = if click_icon {
                rect.left_center() + egui::vec2(6.0, 0.0)
            } else {
                rect.right_center() - egui::vec2(4.0, 0.0)
            };
            let mut clicked = false;
            let output = ctx.run_ui(
                egui::RawInput {
                    events: vec![egui::Event::PointerMoved(position)],
                    ..Default::default()
                },
                |ui| {
                    clicked = disclosure_header(ui, RichText::new("Group"), false).clicked();
                },
            );
            output.drop_without_applying_deltas();
            let button = |pressed| egui::Event::PointerButton {
                pos: position,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            };
            let output = ctx.run_ui(
                egui::RawInput {
                    events: vec![button(true)],
                    ..Default::default()
                },
                |ui| {
                    clicked = disclosure_header(ui, RichText::new("Group"), false).clicked();
                },
            );
            output.drop_without_applying_deltas();
            let output = ctx.run_ui(
                egui::RawInput {
                    events: vec![button(false)],
                    ..Default::default()
                },
                |ui| {
                    clicked |= disclosure_header(ui, RichText::new("Group"), false).clicked();
                },
            );
            output.drop_without_applying_deltas();
            assert!(clicked, "click_icon={click_icon}");
        }
    }
}
