use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use egui::{
    Color32, ColorImage, Context, CornerRadius, Mesh, Shadow, Shape, Stroke, Theme, Visuals,
};

pub const THEMES: [&str; 4] = ["light", "dark", "glass-light", "glass-dark"];

pub fn normalize(name: &str) -> &'static str {
    THEMES
        .iter()
        .copied()
        .find(|theme| *theme == name)
        .unwrap_or("light")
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

#[derive(Clone, PartialEq, Eq)]
struct WallpaperKey {
    path: PathBuf,
    modified: Option<std::time::SystemTime>,
    len: u64,
    target: [usize; 2],
}

struct CachedWallpaper {
    key: WallpaperKey,
    texture: egui::TextureHandle,
}

struct WallpaperResult {
    key: WallpaperKey,
    image: Result<ColorImage, String>,
}

#[derive(Default)]
struct WallpaperState {
    ready: Option<CachedWallpaper>,
    loading: Option<WallpaperKey>,
    failed: Option<WallpaperKey>,
    completed: Option<WallpaperResult>,
}

fn wallpaper_state() -> &'static Mutex<WallpaperState> {
    static STATE: OnceLock<Mutex<WallpaperState>> = OnceLock::new();
    STATE.get_or_init(|| Mutex::new(WallpaperState::default()))
}

fn finish_wallpaper_load(state: &mut WallpaperState, result: WallpaperResult) {
    if state.loading.as_ref() == Some(&result.key) {
        state.completed = Some(result);
    }
}

fn quantized_target(ctx: &Context) -> [usize; 2] {
    let rect = ctx.content_rect();
    let scale = ctx.pixels_per_point();
    [rect.width() * scale, rect.height() * scale].map(|value| {
        let pixels = value.ceil().max(0.0) as usize;
        pixels
            .saturating_add(255)
            .saturating_div(256)
            .saturating_mul(256)
            .clamp(256, 4096)
    })
}

fn wallpaper_key(path: &Path, target: [usize; 2]) -> WallpaperKey {
    let metadata = std::fs::metadata(path).ok();
    WallpaperKey {
        path: path.to_path_buf(),
        modified: metadata.as_ref().and_then(|meta| meta.modified().ok()),
        len: metadata.map_or(0, |meta| meta.len()),
        target,
    }
}

fn fit_dimensions(width: u32, height: u32, target: [usize; 2]) -> [u32; 2] {
    if width == 0 || height == 0 {
        return [0, 0];
    }
    let scale = (target[0] as f32 / width as f32)
        .min(target[1] as f32 / height as f32)
        .min(1.0);
    [
        (width as f32 * scale).round().max(1.0) as u32,
        (height as f32 * scale).round().max(1.0) as u32,
    ]
}

fn decode_wallpaper(path: &Path, target: [usize; 2]) -> anyhow::Result<ColorImage> {
    let bytes = std::fs::read(path)?;
    let image = image::load_from_memory(&bytes)?.to_rgba8();
    let (width, height) = image.dimensions();
    anyhow::ensure!(width > 0 && height > 0, "壁纸尺寸为空");
    let target = fit_dimensions(width, height, target);
    let resized;
    let image = if [width, height] == target {
        image
    } else {
        resized = image::imageops::resize(
            &image,
            target[0],
            target[1],
            image::imageops::FilterType::Triangle,
        );
        resized
    };
    Ok(ColorImage::from_rgba_unmultiplied(
        [target[0] as usize, target[1] as usize],
        &image,
    ))
}

fn wallpaper_texture(ctx: &Context, key: WallpaperKey) -> Option<egui::TextureHandle> {
    let mut state = wallpaper_state()
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    if let Some(result) = state.completed.take() {
        if state.loading.as_ref() == Some(&result.key) {
            state.loading = None;
            match result.image {
                Ok(image) => {
                    let texture =
                        ctx.load_texture("glass-wallpaper", image, egui::TextureOptions::LINEAR);
                    state.ready = Some(CachedWallpaper {
                        key: result.key,
                        texture,
                    });
                    state.failed = None;
                }
                Err(error) => {
                    tracing::warn!(path = %result.key.path.display(), %error, "加载 Glass 壁纸失败");
                    state.ready = None;
                    state.failed = Some(result.key);
                }
            }
        }
    }
    if let Some(ready) = &state.ready
        && ready.key == key
    {
        return Some(ready.texture.clone());
    }
    if state.failed.as_ref() == Some(&key) {
        return None;
    }
    if state.loading.as_ref() != Some(&key) {
        let worker_key = key.clone();
        state.loading = Some(key.clone());
        std::thread::spawn(move || {
            let image = decode_wallpaper(&worker_key.path, worker_key.target)
                .map_err(|error| error.to_string());
            let mut state = wallpaper_state()
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            finish_wallpaper_load(
                &mut state,
                WallpaperResult {
                    key: worker_key,
                    image,
                },
            );
        });
    }
    ctx.request_repaint_after(std::time::Duration::from_millis(50));
    state.ready.as_ref().map(|ready| ready.texture.clone())
}

fn cover_uv(image_size: [usize; 2], target_size: [f32; 2]) -> egui::Rect {
    if image_size[0] == 0 || image_size[1] == 0 || target_size[0] <= 0.0 || target_size[1] <= 0.0 {
        return egui::Rect::ZERO;
    }
    let image_aspect = image_size[0] as f32 / image_size[1] as f32;
    let target_aspect = target_size[0] / target_size[1];
    if image_aspect > target_aspect {
        let visible_x = target_aspect / image_aspect;
        let left = (1.0 - visible_x) * 0.5;
        egui::Rect::from_min_max(egui::pos2(left, 0.0), egui::pos2(left + visible_x, 1.0))
    } else {
        let visible_y = image_aspect / target_aspect;
        let top = (1.0 - visible_y) * 0.5;
        egui::Rect::from_min_max(egui::pos2(0.0, top), egui::pos2(1.0, top + visible_y))
    }
}

pub fn paint_wallpaper(ctx: &Context, path: &Path, opacity: f32) {
    let rect = ctx.content_rect();
    if rect.width() <= 0.0 || rect.height() <= 0.0 {
        return;
    }
    let key = wallpaper_key(path, quantized_target(ctx));
    let Some(texture) = wallpaper_texture(ctx, key) else {
        return;
    };
    let alpha = (opacity.clamp(0.0, 1.0) * 255.0).round() as u8;
    ctx.layer_painter(egui::LayerId::background()).image(
        texture.id(),
        rect,
        cover_uv(texture.size(), [rect.width(), rect.height()]),
        Color32::from_white_alpha(alpha),
    );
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
        }
        assert!(!is_dark("unknown"));
    }

    #[test]
    fn glass_variants_keep_panels_translucent() {
        for name in ["glass-light", "glass-dark"] {
            let visuals = visuals_for(name);
            assert!(visuals.panel_fill.a() < 255);
            assert!(visuals.window_fill.a() < 255);
        }
    }

    #[test]
    fn switching_back_restores_regular_visuals() {
        let ctx = Context::default();
        for glass in ["glass-light", "glass-dark"] {
            for regular in ["light", "dark"] {
                apply(&ctx, glass);
                apply(&ctx, regular);
                let actual = ctx.global_style();
                assert_eq!(actual.visuals.dark_mode, regular == "dark");
                assert_eq!(actual.visuals.panel_fill.a(), 255);
                assert_eq!(actual.visuals.window_fill.a(), 255);
            }
        }
    }

    #[test]
    fn terminal_themes_cover_regular_and_glass_palettes() {
        assert_eq!(terminal_background_opacity("dark"), 1.0);
        assert_eq!(terminal_background_opacity("light"), 1.0);
        assert!(terminal_background_opacity("glass-dark") < 1.0);
        assert!(terminal_background_opacity("glass-light") < 1.0);

        let light = terminal_theme("light");
        let dark = terminal_theme("dark");
        let glass_light = terminal_theme("glass-light");
        let glass_dark = terminal_theme("glass-dark");
        for (regular, glass) in [(&light, &glass_light), (&dark, &glass_dark)] {
            assert_eq!(regular.scheme.foreground, glass.scheme.foreground);
            assert_eq!(
                regular.scheme.selection_fg,
                Some(regular.scheme.cursor_text)
            );
            assert_eq!(glass.scheme.selection_fg, Some(glass.scheme.cursor_text));
        }
        assert_eq!(light.scheme.background, glass_light.scheme.background);
        assert_ne!(dark.scheme.background, glass_dark.scheme.background);
        assert_ne!(light.scheme.foreground, dark.scheme.foreground);
    }

    #[test]
    fn theme_names_validate_known_and_unknown_variants() {
        assert_eq!(normalize("glass-light"), "glass-light");
        assert_eq!(normalize("glass-dark"), "glass-dark");
        assert_eq!(normalize("unknown"), "light");
    }

    #[test]
    fn wallpaper_cover_uv_crops_without_distortion() {
        let wide = cover_uv([2000, 1000], [1000.0, 1000.0]);
        assert!((wide.left() - 0.25).abs() < 0.001);
        assert!((wide.right() - 0.75).abs() < 0.001);
        assert_eq!(wide.top(), 0.0);
        assert_eq!(wide.bottom(), 1.0);

        let tall = cover_uv([1000, 2000], [1000.0, 1000.0]);
        assert!((tall.top() - 0.25).abs() < 0.001);
        assert!((tall.bottom() - 0.75).abs() < 0.001);
        assert_eq!(tall.left(), 0.0);
        assert_eq!(tall.right(), 1.0);

        let same = cover_uv([1000, 1000], [1000.0, 1000.0]);
        assert_eq!(
            same,
            egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0))
        );
        assert_eq!(cover_uv([0, 1000], [1000.0, 1000.0]), egui::Rect::ZERO);
        assert_eq!(cover_uv([1000, 1000], [0.0, 1000.0]), egui::Rect::ZERO);
    }

    #[test]
    fn wallpaper_fit_dimensions_downsamples_without_upscaling() {
        assert_eq!(fit_dimensions(2000, 1000, [1000, 1000]), [1000, 500]);
        assert_eq!(fit_dimensions(1000, 2000, [500, 500]), [250, 500]);
        assert_eq!(fit_dimensions(640, 480, [1920, 1080]), [640, 480]);
        assert_eq!(fit_dimensions(0, 100, [1000, 1000]), [0, 0]);
    }

    #[test]
    fn wallpaper_completion_ignores_stale_worker_results() {
        let old_key = WallpaperKey {
            path: PathBuf::from("old.png"),
            modified: None,
            len: 1,
            target: [256, 256],
        };
        let current_key = WallpaperKey {
            path: PathBuf::from("current.png"),
            modified: None,
            len: 2,
            target: [512, 512],
        };
        let result = |key| WallpaperResult {
            key,
            image: Err("done".into()),
        };
        let mut state = WallpaperState {
            loading: Some(current_key.clone()),
            ..WallpaperState::default()
        };

        finish_wallpaper_load(&mut state, result(old_key.clone()));
        assert!(state.completed.is_none());
        finish_wallpaper_load(&mut state, result(current_key.clone()));
        assert!(
            state
                .completed
                .as_ref()
                .is_some_and(|result| result.key == current_key)
        );
        finish_wallpaper_load(&mut state, result(old_key));
        assert!(
            state
                .completed
                .as_ref()
                .is_some_and(|result| result.key == current_key)
        );
    }

    #[test]
    fn wallpaper_decodes_png_jpeg_and_preserves_bad_files() {
        let root = std::env::temp_dir().join(format!(
            "pr-desk-wallpaper-decode-test-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let png = root.join("wide.png");
        let jpeg = root.join("tall.jpg");
        image::ImageBuffer::<image::Rgb<u8>, _>::from_pixel(4, 2, image::Rgb([20, 40, 60]))
            .save_with_format(&png, image::ImageFormat::Png)
            .unwrap();
        image::ImageBuffer::<image::Rgb<u8>, _>::from_pixel(2, 4, image::Rgb([60, 40, 20]))
            .save_with_format(&jpeg, image::ImageFormat::Jpeg)
            .unwrap();
        let png_image = decode_wallpaper(&png, [256, 256]).unwrap();
        assert_eq!(png_image.size, [4, 2]);
        let jpeg_image = decode_wallpaper(&jpeg, [256, 256]).unwrap();
        assert_eq!(jpeg_image.size, [2, 4]);

        let large = root.join("large.png");
        image::ImageBuffer::<image::Rgb<u8>, _>::from_pixel(2000, 1000, image::Rgb([20, 40, 60]))
            .save_with_format(&large, image::ImageFormat::Png)
            .unwrap();
        let resized = decode_wallpaper(&large, [500, 500]).unwrap();
        assert_eq!(resized.size, [500, 250]);

        let bad = root.join("bad.png");
        std::fs::write(&bad, b"not an image").unwrap();
        assert!(decode_wallpaper(&bad, [256, 256]).is_err());
        assert!(bad.exists());
        let _ = std::fs::remove_dir_all(root);
    }
}
