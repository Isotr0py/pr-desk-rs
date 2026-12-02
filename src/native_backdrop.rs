use raw_window_handle::{HasWindowHandle, RawWindowHandle};

#[cfg(target_os = "macos")]
#[path = "native_backdrop/macos.rs"]
mod platform;
#[cfg(not(any(windows, target_os = "macos")))]
#[path = "native_backdrop/fallback.rs"]
mod platform;
#[cfg(windows)]
#[path = "native_backdrop/windows.rs"]
mod platform;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BackdropMode {
    Opaque,
    Native,
    Gradient,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BackdropRequest {
    Opaque { dark: bool },
    Glass { dark: bool },
}

impl BackdropRequest {
    pub fn from_theme(theme: &str) -> Self {
        let dark = crate::theme::is_dark(theme);
        if crate::theme::is_glass(theme) {
            Self::Glass { dark }
        } else {
            Self::Opaque { dark }
        }
    }

    #[cfg(any(windows, test))]
    pub fn dark(self) -> bool {
        match self {
            Self::Opaque { dark } | Self::Glass { dark } => dark,
        }
    }
}

pub struct NativeBackdrop {
    platform: platform::PlatformBackdrop,
    alpha_capable: bool,
}

impl NativeBackdrop {
    pub fn new(cc: &eframe::CreationContext<'_>, theme: &str) -> Self {
        let alpha_bits = cc.gl.as_ref().map(|gl| {
            use eframe::glow::HasContext as _;
            unsafe { gl.get_parameter_i32(eframe::glow::ALPHA_BITS) }
        });
        let alpha_capable = framebuffer_has_alpha(alpha_bits);
        let mut platform = platform::PlatformBackdrop::default();
        platform.sync(
            raw_handle(cc),
            BackdropRequest::from_theme(theme),
            alpha_capable,
            true,
        );
        Self {
            platform,
            alpha_capable,
        }
    }

    pub fn sync(&mut self, frame: &eframe::Frame, theme: &str, visible: bool) {
        self.platform.sync(
            raw_handle(frame),
            BackdropRequest::from_theme(theme),
            self.alpha_capable,
            visible,
        );
    }

    pub fn mode(&self) -> BackdropMode {
        self.platform.mode()
    }

    pub fn backend_name(&self) -> &'static str {
        self.platform.backend_name()
    }

    pub fn diagnostic(&self) -> String {
        self.platform.diagnostic()
    }

    pub fn clear_alpha(&self) -> u8 {
        clear_alpha_for(self.mode())
    }

    pub fn restore(&self) {
        self.platform.restore();
    }
}

fn framebuffer_has_alpha(alpha_bits: Option<i32>) -> bool {
    alpha_bits.is_some_and(|bits| bits > 0)
}

fn clear_alpha_for(mode: BackdropMode) -> u8 {
    if mode == BackdropMode::Native { 0 } else { 255 }
}

fn raw_handle(source: &impl HasWindowHandle) -> Option<RawWindowHandle> {
    source.window_handle().ok().map(|handle| handle.as_raw())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn theme_requests_preserve_darkness_for_every_variant() {
        for (name, request) in [
            ("light", BackdropRequest::Opaque { dark: false }),
            ("dark", BackdropRequest::Opaque { dark: true }),
            ("glass-light", BackdropRequest::Glass { dark: false }),
            ("glass-dark", BackdropRequest::Glass { dark: true }),
        ] {
            assert_eq!(BackdropRequest::from_theme(name), request);
            assert_eq!(request.dark(), crate::theme::is_dark(name));
        }
    }

    #[test]
    fn framebuffer_alpha_requires_a_nonzero_alpha_channel() {
        assert!(!framebuffer_has_alpha(None));
        assert!(!framebuffer_has_alpha(Some(0)));
        assert!(framebuffer_has_alpha(Some(8)));
    }

    #[test]
    fn clear_alpha_is_transparent_only_in_native_mode() {
        for (mode, alpha) in [
            (BackdropMode::Opaque, 255),
            (BackdropMode::Gradient, 255),
            (BackdropMode::Native, 0),
        ] {
            assert_eq!(clear_alpha_for(mode), alpha);
        }
    }
}
