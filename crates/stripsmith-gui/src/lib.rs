//! Label editor of stripsmith on eframe/egui.
//!
//! Modules: [`app`] (panels, shortcuts, window), [`state`] (editor state
//! over the shared `Workspace`), [`theme`] (design tokens, icon buttons),
//! [`toolbar`] (toolbar, palette, status bar), [`canvas`] (preview,
//! overlays, pointer interaction), [`mapping`] (mm ↔ screen),
//! [`inspector`] (property forms) and [`files`] (dialogs, open/save).

pub mod app;
pub mod canvas;
pub mod files;
pub mod inspector;
pub mod mapping;
pub mod state;
pub mod theme;
pub mod toolbar;

pub use app::{AppOptions, StripsmithApp};

/// Environment variable selecting the renderer: `glow` or `wgpu`.
pub const RENDERER_ENV: &str = "STRIPSMITH_RENDERER";

/// Returns the renderer named by [`RENDERER_ENV`], else the default.
pub fn renderer_from_env() -> Result<eframe::Renderer, String> {
    match std::env::var(RENDERER_ENV).ok().as_deref() {
        None | Some("") => Ok(DEFAULT_RENDERER),
        Some("glow") => Ok(eframe::Renderer::Glow),
        Some("wgpu") => Ok(eframe::Renderer::Wgpu),
        Some(other) => Err(format!(
            "[usage error]: Invalid {RENDERER_ENV} `{other}`, expected `glow` or `wgpu`"
        )),
    }
}

/// Renderer used unless [`RENDERER_ENV`] says otherwise. Apple deprecated
/// OpenGL, so macOS uses wgpu on Metal; elsewhere glow needs only OpenGL
/// 3 (or ES), which every desktop driver and Mesa llvmpipe under Xvfb
/// provide.
#[cfg(target_os = "macos")]
pub const DEFAULT_RENDERER: eframe::Renderer = eframe::Renderer::Wgpu;
/// Renderer used unless [`RENDERER_ENV`] says otherwise. Apple deprecated
/// OpenGL, so macOS uses wgpu on Metal; elsewhere glow needs only OpenGL
/// 3 (or ES), which every desktop driver and Mesa llvmpipe under Xvfb
/// provide.
#[cfg(not(target_os = "macos"))]
pub const DEFAULT_RENDERER: eframe::Renderer = eframe::Renderer::Glow;

/// Opens the editor window and runs until it closes.
pub fn run(options: AppOptions) -> Result<(), String> {
    let native = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_title("stripsmith")
            .with_app_id("stripsmith")
            .with_inner_size([1280.0, 800.0])
            .with_min_inner_size([760.0, 480.0]),
        renderer: renderer_from_env()?,
        ..Default::default()
    };
    eframe::run_native(
        "stripsmith",
        native,
        Box::new(move |cc| Ok(Box::new(StripsmithApp::new(&cc.egui_ctx, options)))),
    )
    .map_err(|e| format!("[gui error]: {e}"))
}
