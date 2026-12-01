use egui::{Color32, Context, CornerRadius, Mesh, Shadow, Shape, Stroke, Theme, Visuals};

pub const THEMES: [&str; 4] = ["light", "dark", "glass-light", "glass-dark"];

pub fn normalize(name: &str) -> &'static str {
    THEMES
        .iter()
        .copied()
        .find(|theme| *theme == name)
        .unwrap_or("light")
}

pub fn next(name: &str) -> &'static str {
    let index = THEMES.iter().position(|theme| *theme == name).unwrap_or(0);
    THEMES[(index + 1) % THEMES.len()]
}

pub fn is_glass(name: &str) -> bool {
    matches!(name, "glass-light" | "glass-dark")
}

pub fn is_dark(name: &str) -> bool {
    matches!(normalize(name), "dark" | "glass-dark")
}

pub fn label_key(name: &str) -> &'static str {
    match normalize(name) {
        "dark" => "theme_name_dark",
        "glass-light" => "theme_name_glass_light",
        "glass-dark" => "theme_name_glass_dark",
        _ => "theme_name_light",
    }
}

pub fn apply(ctx: &Context, name: &str) {
    let name = normalize(name);
    let dark = is_dark(name);
    ctx.set_theme(if dark { Theme::Dark } else { Theme::Light });
    ctx.set_visuals(visuals_for(name));
    ctx.request_repaint();
}

pub fn paint_background(ctx: &Context, name: &str) {
    if !is_glass(name) {
        return;
    }
    let rect = ctx.content_rect();
    let dark = is_dark(name);
    let (top_left, top_right, bottom_left, bottom_right, glow_a, glow_b) = if dark {
        (
            Color32::from_rgb(15, 23, 42),
            Color32::from_rgb(35, 24, 55),
            Color32::from_rgb(10, 35, 47),
            Color32::from_rgb(25, 25, 39),
            Color32::from_rgb(108, 99, 255),
            Color32::from_rgb(45, 190, 210),
        )
    } else {
        (
            Color32::from_rgb(226, 239, 255),
            Color32::from_rgb(244, 232, 255),
            Color32::from_rgb(224, 246, 240),
            Color32::from_rgb(255, 241, 229),
            Color32::from_rgb(129, 140, 248),
            Color32::from_rgb(45, 190, 180),
        )
    };
    let painter = ctx.layer_painter(egui::LayerId::background());
    let mut mesh = Mesh::default();
    mesh.colored_vertex(rect.left_top(), top_left);
    mesh.colored_vertex(rect.right_top(), top_right);
    mesh.colored_vertex(rect.left_bottom(), bottom_left);
    mesh.colored_vertex(rect.right_bottom(), bottom_right);
    mesh.add_triangle(0, 1, 2);
    mesh.add_triangle(2, 1, 3);
    painter.add(Shape::mesh(mesh));

    paint_glow(
        &painter,
        egui::pos2(
            rect.right() - rect.width() * 0.12,
            rect.top() + rect.height() * 0.12,
        ),
        rect.width().min(rect.height()) * 0.52,
        glow_a,
    );
    paint_glow(
        &painter,
        egui::pos2(
            rect.left() + rect.width() * 0.16,
            rect.bottom() - rect.height() * 0.06,
        ),
        rect.width().min(rect.height()) * 0.44,
        glow_b,
    );
}

fn paint_glow(painter: &egui::Painter, center: egui::Pos2, radius: f32, color: Color32) {
    for step in (1..=28).rev() {
        let alpha = if color == Color32::from_rgb(108, 99, 255) {
            2
        } else {
            3
        };
        painter.circle_filled(
            center,
            radius * step as f32 / 28.0,
            Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), alpha),
        );
    }
}

fn visuals_for(name: &str) -> Visuals {
    match normalize(name) {
        "dark" => regular_visuals(true),
        "glass-light" => glass_visuals(false),
        "glass-dark" => glass_visuals(true),
        _ => regular_visuals(false),
    }
}

fn regular_visuals(dark: bool) -> Visuals {
    let mut visuals = if dark {
        Visuals::dark()
    } else {
        Visuals::light()
    };
    visuals.widgets.noninteractive.fg_stroke.color = if dark {
        Color32::from_gray(230)
    } else {
        Color32::from_gray(32)
    };
    visuals.weak_text_color = Some(if dark {
        Color32::from_gray(175)
    } else {
        Color32::from_gray(88)
    });
    visuals
}

fn glass_visuals(dark: bool) -> Visuals {
    let mut visuals = regular_visuals(dark);
    let (panel, window, faint, extreme, input, border, selection, inactive, hovered, active) =
        if dark {
            (
                Color32::from_rgba_unmultiplied(20, 27, 44, 190),
                Color32::from_rgba_unmultiplied(24, 32, 51, 238),
                Color32::from_rgba_unmultiplied(255, 255, 255, 12),
                Color32::from_rgba_unmultiplied(8, 14, 26, 196),
                Color32::from_rgba_unmultiplied(12, 20, 35, 210),
                Color32::from_rgba_unmultiplied(185, 205, 245, 45),
                Color32::from_rgba_unmultiplied(111, 143, 250, 90),
                Color32::from_rgba_unmultiplied(52, 64, 91, 165),
                Color32::from_rgba_unmultiplied(70, 84, 119, 185),
                Color32::from_rgba_unmultiplied(85, 103, 148, 205),
            )
        } else {
            (
                Color32::from_rgba_unmultiplied(250, 252, 255, 160),
                Color32::from_rgba_unmultiplied(250, 252, 255, 240),
                Color32::from_rgba_unmultiplied(255, 255, 255, 95),
                Color32::from_rgba_unmultiplied(220, 230, 244, 190),
                Color32::from_rgba_unmultiplied(255, 255, 255, 205),
                Color32::from_rgba_unmultiplied(92, 111, 148, 55),
                Color32::from_rgba_unmultiplied(91, 124, 250, 65),
                Color32::from_rgba_unmultiplied(237, 242, 251, 190),
                Color32::from_rgba_unmultiplied(218, 228, 248, 210),
                Color32::from_rgba_unmultiplied(196, 211, 245, 225),
            )
        };
    visuals.dark_mode = dark;
    visuals.panel_fill = panel;
    visuals.window_fill = window;
    visuals.window_stroke = Stroke::new(1.0, border);
    visuals.window_corner_radius = CornerRadius::same(14);
    visuals.menu_corner_radius = CornerRadius::same(10);
    let shadow = Shadow {
        offset: [0, 7],
        blur: 22,
        spread: 0,
        color: if dark {
            Color32::from_black_alpha(75)
        } else {
            Color32::from_rgba_unmultiplied(45, 60, 95, 35)
        },
    };
    visuals.window_shadow = shadow;
    visuals.popup_shadow = shadow;
    visuals.faint_bg_color = faint;
    visuals.extreme_bg_color = extreme;
    visuals.text_edit_bg_color = Some(input);
    visuals.code_bg_color = faint;
    visuals.selection.bg_fill = selection;
    visuals.selection.stroke = Stroke::new(
        1.0,
        if dark {
            Color32::from_rgb(157, 178, 255)
        } else {
            Color32::from_rgb(66, 94, 190)
        },
    );
    visuals.hyperlink_color = if dark {
        Color32::from_rgb(145, 175, 255)
    } else {
        Color32::from_rgb(55, 91, 180)
    };
    for widget in [
        &mut visuals.widgets.noninteractive,
        &mut visuals.widgets.inactive,
        &mut visuals.widgets.hovered,
        &mut visuals.widgets.active,
        &mut visuals.widgets.open,
    ] {
        widget.corner_radius = CornerRadius::same(7);
        widget.bg_stroke = Stroke::new(1.0, border);
    }
    visuals.widgets.noninteractive.bg_fill = window;
    visuals.widgets.noninteractive.weak_bg_fill = faint;
    for widget in [&mut visuals.widgets.inactive, &mut visuals.widgets.open] {
        widget.bg_fill = inactive;
        widget.weak_bg_fill = inactive;
    }
    visuals.widgets.hovered.bg_fill = hovered;
    visuals.widgets.hovered.weak_bg_fill = hovered;
    visuals.widgets.active.bg_fill = active;
    visuals.widgets.active.weak_bg_fill = active;
    visuals
}

pub fn terminal_theme(name: &str) -> egui_xterm::Theme {
    let dark = is_dark(name);
    let glass = is_glass(name);
    let mut theme = if dark {
        egui_xterm::Theme::dark()
    } else {
        egui_xterm::Theme::light()
    };
    theme.scheme.background = if dark {
        if glass { [20, 27, 44] } else { [15, 23, 42] }
    } else {
        [250, 252, 255]
    };
    theme.scheme.foreground = if dark { [230, 230, 230] } else { [32, 32, 32] };
    theme.scheme.cursor = if dark { [157, 178, 255] } else { [66, 94, 190] };
    theme.scheme.cursor_text = if dark { [8, 14, 26] } else { [255, 255, 255] };
    theme.scheme.selection_bg = if dark {
        [111, 143, 250]
    } else {
        [91, 124, 250]
    };
    theme.scheme.selection_fg = Some(if dark { [8, 14, 26] } else { [255, 255, 255] });
    theme
}

pub fn terminal_background_opacity(name: &str) -> f32 {
    match name {
        "glass-dark" => 0.72,
        "glass-light" => 0.65,
        _ => 1.0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn regular_and_glass_themes_share_darkness_semantics() {
        let ctx = Context::default();
        for (name, dark) in [
            ("light", false),
            ("dark", true),
            ("glass-light", false),
            ("glass-dark", true),
        ] {
            assert_eq!(is_dark(name), dark);
            apply(&ctx, name);
            assert_eq!(ctx.global_style().visuals.dark_mode, dark);
            assert_eq!(visuals_for(name).dark_mode, dark);
        }
        assert!(!is_dark("unknown"));
    }

    #[test]
    fn glass_variants_use_matching_color_semantics() {
        for (name, dark) in [("glass-light", false), ("glass-dark", true)] {
            let visuals = visuals_for(name);
            assert_eq!(visuals.dark_mode, dark);
            assert!(visuals.panel_fill.a() < 255);
            assert!(visuals.window_fill.a() < 255);
            assert_eq!(visuals.window_corner_radius, CornerRadius::same(14));
            assert!(visuals.window_shadow.blur > 0);
        }
    }

    #[test]
    fn switching_back_restores_regular_visuals() {
        let ctx = Context::default();
        for glass in ["glass-light", "glass-dark"] {
            for regular in ["light", "dark"] {
                apply(&ctx, glass);
                assert!(ctx.global_style().visuals.panel_fill.a() < 255);
                apply(&ctx, regular);
                let actual = ctx.global_style().visuals.clone();
                let expected = regular_visuals(regular == "dark");
                assert_eq!(actual, expected);
            }
        }
    }

    #[test]
    fn terminal_themes_cover_regular_and_glass_palettes() {
        assert_eq!(terminal_background_opacity("dark"), 1.0);
        assert_eq!(terminal_background_opacity("light"), 1.0);
        assert!(terminal_background_opacity("glass-dark") < 1.0);
        assert!(terminal_background_opacity("glass-light") < 1.0);
        for (name, dark) in [
            ("dark", true),
            ("glass-dark", true),
            ("light", false),
            ("glass-light", false),
        ] {
            let theme = terminal_theme(name);
            assert_eq!(
                theme.scheme.foreground,
                if dark { [230, 230, 230] } else { [32, 32, 32] }
            );
            assert!(theme.scheme.selection_fg.is_some());
            if name == "glass-dark" {
                assert_eq!(theme.scheme.background, [20, 27, 44]);
            }
        }
    }

    #[test]
    fn theme_names_validate_and_cycle() {
        assert_eq!(normalize("glass-light"), "glass-light");
        assert_eq!(normalize("glass-dark"), "glass-dark");
        assert_eq!(normalize("unknown"), "light");
        assert_eq!(next("light"), "dark");
        assert_eq!(next("dark"), "glass-light");
        assert_eq!(next("glass-light"), "glass-dark");
        assert_eq!(next("glass-dark"), "light");
    }
}
