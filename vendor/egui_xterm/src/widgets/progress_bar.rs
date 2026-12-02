//! Top-edge `OSC 9;4` task progress bar overlay.

use std::time::Duration;

use egui::{Color32, Painter, Rect, Ui, pos2, vec2};

use crate::config::ProgressIndicator;
use crate::layout::{snap_rect, snap_size_at_least_1px};

/// Normalized horizontal `[start, end]` fractions (`0.0..=1.0`) for an `OSC 9;4` progress bar,
/// or `None` when the indicator is hidden (`state == 0`) or out of range (`state > 4`).
#[must_use]
pub fn progress_bar_span(state: u8, progress: u8, now_secs: f64) -> Option<(f32, f32)> {
    match state {
        1 | 4 => Some((0.0, f32::from(progress.min(100)) / 100.0)),
        2 => {
            // `OSC 9;4;2` without an explicit percentage defaults to `progress == 0`; show a full
            // error bar unless a concrete percentage was provided.
            let frac = if progress == 0 {
                1.0
            } else {
                f32::from(progress.min(100)) / 100.0
            };
            Some((0.0, frac))
        }
        3 => {
            let seg_w = 0.25_f32;
            let phase = if now_secs.is_finite() {
                (now_secs * 0.8).rem_euclid(1.0) as f32
            } else {
                0.0
            };
            let start = phase * (1.0 - seg_w);
            Some((start, start + seg_w))
        }
        _ => None,
    }
}

/// Paints a subtle, pixel-snapped top-edge `OSC 9;4` progress bar over `term_rect` clipped to
/// `clip_rect` without shifting layout coordinates.
///
/// Only state `3` (indeterminate) schedules timed animation repaints (`~60 Hz`); states `0`, `1`,
/// `2`, and `4` schedule zero idle repaints.
#[expect(clippy::too_many_arguments, reason = "overlay progress bar parameters")]
pub fn paint_progress_bar(
    ui: &Ui,
    painter: &Painter,
    term_rect: Rect,
    clip_rect: Rect,
    ppp: f32,
    indicator: ProgressIndicator,
    default_fg: Color32,
    now_secs: f64,
) {
    let Some((start_frac, end_frac)) =
        progress_bar_span(indicator.state, indicator.progress, now_secs)
    else {
        return;
    };

    let bar_h = snap_size_at_least_1px(3.0, ppp);
    let raw_track =
        Rect::from_min_size(term_rect.min, vec2(term_rect.width(), bar_h)).intersect(clip_rect);
    if !raw_track.is_positive() {
        return;
    }

    let track_rect = snap_rect(raw_track, ppp).intersect(clip_rect);
    if !track_rect.is_positive() {
        return;
    }

    let track_color =
        Color32::from_rgba_unmultiplied(default_fg.r(), default_fg.g(), default_fg.b(), 28);
    painter.rect_filled(track_rect, 0.0, track_color);

    let fill_color = match indicator.state {
        1 | 3 => Color32::from_rgb(66, 165, 245),
        2 => Color32::from_rgb(239, 83, 80),
        4 => Color32::from_rgb(255, 183, 77),
        _ => return,
    };

    let track_w = track_rect.width();
    let x0 = track_rect.min.x + track_w * start_frac.clamp(0.0, 1.0);
    let x1 = track_rect.min.x + track_w * end_frac.clamp(0.0, 1.0);
    if x1 > x0 {
        let fill_rect = snap_rect(
            Rect::from_min_max(pos2(x0, track_rect.min.y), pos2(x1, track_rect.max.y)),
            ppp,
        )
        .intersect(track_rect);
        if fill_rect.is_positive() {
            painter.rect_filled(fill_rect, 0.0, fill_color);
        }
    }

    if indicator.state == 3 {
        ui.ctx().request_repaint_after(Duration::from_millis(16));
    }
}
