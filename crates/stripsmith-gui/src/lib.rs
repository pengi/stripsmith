//! Label editor of stripsmith on eframe/egui.
//!
//! Modules: [`app`] (window, shortcuts, panel contents), [`panels`]
//! (dockable panel layout), [`state`] (editor state
//! over the shared `Workspace`), [`theme`] (design tokens, icon buttons),
//! [`toolbar`] (toolbar, palette, status bar), [`canvas`] (preview,
//! overlays), [`interact`] (pointer and keyboard on the canvas),
//! [`issues`] (issue list, inline issues, canvas tooltip),
//! [`tools`] (element creation), [`snap`] (snapping), [`actions`] (edit
//! actions), [`auto_layout`] (auto layout action and preview),
//! [`clipboard`] (copy and paste), [`live`] (live re-render),
//! [`field_drag`] (fields dragged onto the label), [`mapping`]
//! (mm ↔ screen), [`ruler`] (canvas rulers), [`resolved`] (layout of the
//! shown data row),
//! [`layout_overlay`] (padding, gap and hug overlays), [`inspector`]
//! (panel forms, Properties panel), [`properties`] and [`layout_form`]
//! (property, sizing and auto layout forms), [`template_panels`] (Media
//! and Label panels), [`fonts`] (font selector, Fonts panel),
//! [`sheet_form`] (label sheet rows of the Media panel), [`sheet_presets`]
//! (named label sheet layouts),
//! [`products`] (tape product picker), [`from_printer`] ("Tape from
//! printer" button), [`fields`] (Fields table, field rename),
//! [`data_panel`] (data rows, batch preview), [`sheets`] (cells of the
//! data rows on label sheets),
//! [`outline`] (element tree, rename, drag and drop),
//! [`files`] (dialogs, open/save), [`prefs`] (persisted preferences),
//! [`ui_font`] (UI font preparation), [`printer_panel`] (printer
//! selection, status pill, session), [`printer_dialogs`] (add printer,
//! confirm tape), [`status_worker`] (background status polling),
//! [`print_dialog`] (print dialog and job), [`reference_sheet`] ("Print
//! reference sheet" button and job), [`task`] (background operations), [`mcp_host`] (MCP endpoint), [`settings`] (settings
//! dialog, MCP indicator) and [`toasts`] (results and errors).

pub mod actions;
pub mod app;
pub mod auto_layout;
pub mod canvas;
pub mod canvas_text;
pub mod clipboard;
pub mod data_panel;
pub mod field_drag;
pub mod fields;
pub mod files;
pub mod fonts;
pub mod frame_log;
pub mod from_printer;
pub mod inspector;
pub mod interact;
pub mod issues;
pub mod layout_form;
pub mod layout_overlay;
pub mod live;
pub mod mapping;
pub mod mcp_host;
pub mod outline;
pub mod panels;
pub mod prefs;
pub mod preview;
pub mod preview_worker;
pub mod print_dialog;
pub mod printer_dialogs;
pub mod printer_panel;
pub mod products;
pub mod properties;
pub mod reference_sheet;
pub mod resolved;
pub mod ruler;
pub mod settings;
pub mod sheet_form;
pub mod sheet_presets;
pub mod sheets;
pub mod snap;
pub mod state;
pub mod status_worker;
pub mod tape_legend;
pub mod task;
pub mod template_panels;
#[cfg(test)]
mod test_tree;
pub mod theme;
pub mod toasts;
pub mod toolbar;
pub mod tools;
pub mod ui_font;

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

/// Renderer used unless [`RENDERER_ENV`] says otherwise. Linux uses glow,
/// which needs only OpenGL 3 (or ES), as every desktop driver and Mesa
/// llvmpipe under Xvfb provide. Apple deprecated OpenGL, so macOS uses
/// wgpu on Metal. Windows uses wgpu on DX12 or Vulkan: OpenGL drivers over
/// Remote Desktop and in virtual machines are often missing or limited to
/// OpenGL 1.1, while DX12 falls back to the WARP software rasteriser.
#[cfg(not(any(target_os = "macos", windows)))]
pub const DEFAULT_RENDERER: eframe::Renderer = eframe::Renderer::Glow;
/// Renderer used unless [`RENDERER_ENV`] says otherwise. Linux uses glow,
/// which needs only OpenGL 3 (or ES), as every desktop driver and Mesa
/// llvmpipe under Xvfb provide. Apple deprecated OpenGL, so macOS uses
/// wgpu on Metal. Windows uses wgpu on DX12 or Vulkan: OpenGL drivers over
/// Remote Desktop and in virtual machines are often missing or limited to
/// OpenGL 1.1, while DX12 falls back to the WARP software rasteriser.
#[cfg(any(target_os = "macos", windows))]
pub const DEFAULT_RENDERER: eframe::Renderer = eframe::Renderer::Wgpu;

/// Returns the window and taskbar icon. Desktop environments that use the
/// installed `stripsmith.desktop` entry take its themed icon instead; on
/// Windows, Explorer and the Start menu show the icon resource embedded by
/// `build.rs`.
fn window_icon() -> std::sync::Arc<eframe::egui::IconData> {
    let png = include_bytes!("../../../assets/icon/stripsmith-256.png");
    std::sync::Arc::new(
        eframe::icon_data::from_png_bytes(png).expect("bundled icon is a valid PNG"),
    )
}

/// Opens the editor window and runs until it closes.
pub fn run(options: AppOptions) -> Result<(), String> {
    let native = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_title("stripsmith")
            .with_app_id("stripsmith")
            .with_inner_size([1280.0, 800.0])
            .with_min_inner_size([760.0, 480.0])
            .with_icon(window_icon()),
        renderer: renderer_from_env()?,
        ..Default::default()
    };
    eframe::run_native(
        "stripsmith",
        native,
        Box::new(move |cc| {
            let mut options = options;
            if let Some(prefs) = cc
                .storage
                .and_then(|s| eframe::get_value::<prefs::Prefs>(s, prefs::KEY))
            {
                options.prefs = prefs;
            }
            Ok(Box::new(StripsmithApp::new(&cc.egui_ctx, options)))
        }),
    )
    .map_err(|e| format!("[gui error]: {e}"))
}
