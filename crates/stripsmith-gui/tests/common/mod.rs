//! Helpers shared by the editor tests.

#![allow(dead_code)]

use std::path::PathBuf;
use std::sync::{Arc, OnceLock};

use eframe::egui::mutex::RwLock;
use eframe::egui::{self, Modifiers, PointerButton, Pos2, ThemePreference, Vec2, vec2};
use eframe::egui_wgpu::{RenderState, Renderer, RendererOptions, wgpu};
use egui_kittest::kittest::{NodeT, Queryable};
use egui_kittest::wgpu::{WgpuTestRenderer, create_render_state, default_wgpu_setup};
use egui_kittest::{Harness, LazyRenderer};
use serde_json::json;
use stripsmith_app::WorkspaceOptions;
use stripsmith_gui::panels::PanelKind;
use stripsmith_gui::prefs::Prefs;
use stripsmith_gui::preview_worker::PreviewWait;
use stripsmith_gui::products::ProductsState;
use stripsmith_gui::resolved;
use stripsmith_gui::toolbar::PANELS_LABEL;
use stripsmith_gui::{AppOptions, StripsmithApp};
use stripsmith_model::{
    Arrangement, AutoChild, AutoLayout, Bounds, Command, ElementKind, FrameProps, FreeChild,
    FreeRule, Node, Point, Rotation, Size, SizeRule, TapeMedia, builtin_products,
};

pub fn crates_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..")
}

/// GPU objects that every harness of the test process renders with.
struct SharedGpu {
    instance: wgpu::Instance,
    adapter: wgpu::Adapter,
    available_adapters: Vec<wgpu::Adapter>,
    device: wgpu::Device,
    queue: wgpu::Queue,
    target_format: wgpu::TextureFormat,
}

/// Returns the GPU objects of this test process, created on first use with
/// the adapter selection of egui_kittest's default renderer.
///
/// egui_kittest otherwise creates a wgpu instance per harness. Test threads
/// that create Vulkan instances at the same time race inside the Vulkan
/// loader (seen with libvulkan 1.3.275 and the NVIDIA ICD) and crash with
/// SIGSEGV, so the process creates one instance only.
fn shared_gpu() -> &'static SharedGpu {
    static GPU: OnceLock<SharedGpu> = OnceLock::new();
    GPU.get_or_init(|| {
        let RenderState {
            instance,
            adapter,
            available_adapters,
            device,
            queue,
            target_format,
            renderer: _,
        } = create_render_state(default_wgpu_setup(), RendererOptions::PREDICTABLE);
        SharedGpu {
            instance,
            adapter,
            available_adapters,
            device,
            queue,
            target_format,
        }
    })
}

/// Returns a test renderer on the shared device. Each harness gets its own
/// egui renderer, which holds the textures of its context.
fn shared_renderer() -> WgpuTestRenderer {
    let gpu = shared_gpu();
    WgpuTestRenderer::from_render_state(RenderState {
        instance: gpu.instance.clone(),
        adapter: gpu.adapter.clone(),
        available_adapters: gpu.available_adapters.clone(),
        device: gpu.device.clone(),
        queue: gpu.queue.clone(),
        target_format: gpu.target_format,
        renderer: Arc::new(RwLock::new(Renderer::new(
            &gpu.device,
            gpu.target_format,
            RendererOptions::PREDICTABLE,
        ))),
    })
}

/// Returns the app with `path` open (`None`: a new document), fonts from
/// the render fixtures only and the built-in tape catalogue, so output does
/// not depend on installed fonts or the user's tapes.
pub fn harness_with(
    path: Option<PathBuf>,
    theme: ThemePreference,
) -> Harness<'static, StripsmithApp> {
    harness_fonts(path, theme, Vec::new())
}

/// Returns the app like [`harness_with`] with `extra` font directories
/// after the render fixtures.
pub fn harness_fonts(
    path: Option<PathBuf>,
    theme: ThemePreference,
    extra: Vec<PathBuf>,
) -> Harness<'static, StripsmithApp> {
    harness_opts(path, theme, extra, false, Prefs::default())
}

/// Returns the app like [`harness_with`] started with `prefs`.
pub fn harness_prefs(
    path: Option<PathBuf>,
    theme: ThemePreference,
    prefs: Prefs,
) -> Harness<'static, StripsmithApp> {
    harness_opts(path, theme, Vec::new(), false, prefs)
}

/// Returns the app like [`harness_with`] with printer integration on: it
/// reads `STRIPSMITH_CONFIG_DIR` and polls the selected printer. Only for
/// child processes with temporary configuration and state directories.
pub fn harness_printers(
    path: Option<PathBuf>,
    theme: ThemePreference,
) -> Harness<'static, StripsmithApp> {
    assert!(
        std::env::var_os("STRIPSMITH_CONFIG_DIR").is_some(),
        "printer tests run with a temporary configuration"
    );
    harness_opts(path, theme, Vec::new(), true, Prefs::default())
}

/// Returns the app with the sample bundle open, its frames not waiting for
/// the preview worker, as in the app; see [`wait_previews`].
pub fn harness_background(theme: ThemePreference) -> Harness<'static, StripsmithApp> {
    harness_full(
        Some(crates_dir().join("stripsmith-bundle/tests/fixtures/sample.strip")),
        theme,
        Vec::new(),
        false,
        Prefs::default(),
        PreviewWait::Background,
    )
}

/// Steps frames until the preview worker has answered every job and the
/// frames queue no new one; for harnesses that do not wait in frames.
pub fn wait_previews(h: &mut Harness<'_, StripsmithApp>) {
    let timeout = std::time::Duration::from_secs(30);
    for _ in 0..20 {
        assert!(
            h.state().editor.previews.wait_idle(timeout),
            "preview worker busy for {timeout:?}"
        );
        h.run();
        if h.state()
            .editor
            .previews
            .wait_idle(std::time::Duration::ZERO)
        {
            return;
        }
    }
    panic!("frames keep queueing previews");
}

fn harness_opts(
    path: Option<PathBuf>,
    theme: ThemePreference,
    extra: Vec<PathBuf>,
    printers: bool,
    prefs: Prefs,
) -> Harness<'static, StripsmithApp> {
    harness_full(path, theme, extra, printers, prefs, PreviewWait::Await)
}

fn harness_full(
    path: Option<PathBuf>,
    theme: ThemePreference,
    extra: Vec<PathBuf>,
    printers: bool,
    prefs: Prefs,
    previews: PreviewWait,
) -> Harness<'static, StripsmithApp> {
    let mut font_dirs = vec![crates_dir().join("stripsmith-render/tests/fixtures/fonts")];
    font_dirs.extend(extra);
    let options = AppOptions {
        path,
        workspace: WorkspaceOptions {
            system_fonts: false,
            font_dirs,
        },
        theme: Some(theme),
        prefs,
        printers,
        sheet_presets: None,
        previews,
    };
    // The harness sets its own theme after building the app.
    let harness_theme = match theme {
        ThemePreference::Light => egui::Theme::Light,
        _ => egui::Theme::Dark,
    };
    let mut h = Harness::builder()
        .with_size(vec2(1280.0, 800.0))
        // Inspector grids that appear with a new selection take a few
        // frames to settle their column widths.
        .with_max_steps(12)
        .with_theme(harness_theme)
        // Lazy like the default renderer: tests that never render do not
        // touch the GPU.
        .renderer(LazyRenderer::new(shared_renderer))
        .build_eframe(move |cc| StripsmithApp::new(&cc.egui_ctx, options));
    // The built-in catalogue without the user's `tapes.toml`, so tape
    // selectors show the same products on every machine.
    h.state_mut().editor.products = ProductsState::with_products(builtin_products());
    h.run();
    h
}

/// Compares the rendered window with `tests/snapshots/<name>.png`.
///
/// The snapshots come from lavapipe (Mesa) on Linux. Other rasterisers,
/// such as WARP on the Windows CI runner, differ in antialiasing and font
/// coverage, so other platforms skip the comparison and keep only the
/// assertions of the test.
pub fn snapshot(h: &mut Harness<'_, StripsmithApp>, name: &str) {
    if cfg!(target_os = "linux") {
        h.snapshot(name);
    }
}

/// Returns the app with the sample bundle open.
pub fn harness(theme: ThemePreference) -> Harness<'static, StripsmithApp> {
    harness_with(
        Some(crates_dir().join("stripsmith-bundle/tests/fixtures/sample.strip")),
        theme,
    )
}

/// Returns the box of element `id` in label coordinates as the stored
/// tree gives it, else as the last render laid it out.
pub fn bounds_of(h: &Harness<'_, StripsmithApp>, id: &str) -> Bounds {
    let e = &h.state().editor;
    resolved::stored_bounds(e.template(), id)
        .or_else(|| e.bounds(id))
        .expect("element has a box")
}

/// Returns the stored position of free element `id`, relative to its
/// parent.
pub fn position_of(h: &Harness<'_, StripsmithApp>, id: &str) -> Point {
    let t = h.state().editor.template();
    t.element(id)
        .and_then(|e| e.position())
        .expect("free element")
}

/// Returns the rotation of element `id`'s content.
pub fn rotation_of(h: &Harness<'_, StripsmithApp>, id: &str) -> Rotation {
    h.state().editor.template().node(id).unwrap().rotation()
}

/// Returns the screen centre of an element's bounds.
pub fn center_of(h: &Harness<'_, StripsmithApp>, id: &str) -> Pos2 {
    let mapping = h.state().editor.canvas.mapping.expect("canvas laid out");
    mapping.bounds_rect(&bounds_of(h, id)).center()
}

/// Returns the screen position of a template point in mm.
pub fn screen_of(h: &Harness<'_, StripsmithApp>, x: f64, y: f64) -> Pos2 {
    h.state()
        .editor
        .canvas
        .mapping
        .expect("canvas laid out")
        .to_screen(x, y)
}

pub fn undo_len(h: &Harness<'_, StripsmithApp>) -> usize {
    let e = &h.state().editor;
    e.ws().document(&e.doc).unwrap().document.undo.len()
}

pub fn click(h: &mut Harness<'_, StripsmithApp>, pos: Pos2, modifiers: Modifiers) {
    h.hover_at(pos);
    h.run();
    for pressed in [true, false] {
        h.event_modifiers(
            egui::Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed,
                modifiers,
            },
            modifiers,
        );
    }
    h.run();
}

/// Returns the label of `kind`'s checkbox in the Panels menu and of its
/// tab, apart from the canvas tab, which names the template.
pub fn panel_label(kind: PanelKind) -> String {
    format!("{}  {}", kind.icon(), kind.title())
}

/// Opens or closes panel `kind` through the toolbar's Panels menu, then
/// closes the menu.
pub fn toggle_panel(h: &mut Harness<'_, StripsmithApp>, kind: PanelKind) {
    h.get_by_label(PANELS_LABEL).click();
    h.run();
    h.get_by_role_and_label(egui::accesskit::Role::CheckBox, &panel_label(kind))
        .click();
    h.run();
    h.get_by_label(PANELS_LABEL).click();
    h.run();
}

/// Clicks the tab of panel `kind`, which shows the panel in its tab
/// group.
pub fn show_panel(h: &mut Harness<'_, StripsmithApp>, kind: PanelKind) {
    h.get_by_role_and_label(egui::accesskit::Role::Tab, &panel_label(kind))
        .click();
    h.run();
}

/// Scrolls the first widget labelled `label` into view, as a user scrolls
/// a panel to reach a widget below its fold: clicks go to the screen
/// position of a widget, and the panel clips what it does not show.
pub fn reveal(h: &mut Harness<'_, StripsmithApp>, label: &str) {
    h.get_all_by_label(label)
        .next()
        .unwrap_or_else(|| panic!("widget {label}"))
        .scroll_to_me();
    h.run();
}

/// Drags from `from` by `by` in eight steps, holding `modifiers`.
pub fn drag_with(h: &mut Harness<'_, StripsmithApp>, from: Pos2, by: Vec2, modifiers: Modifiers) {
    h.event(egui::Event::ModifiersChanged(modifiers));
    h.hover_at(from);
    h.run();
    h.drag_at(from);
    h.run();
    for i in 1..=8 {
        h.hover_at(from + by * (i as f32 / 8.0));
        h.run();
    }
    h.drop_at(from + by);
    h.run();
    h.event(egui::Event::ModifiersChanged(Modifiers::NONE));
    h.run();
}

pub fn drag(h: &mut Harness<'_, StripsmithApp>, from: Pos2, by: Vec2) {
    drag_with(h, from, by, Modifiers::NONE);
}

/// Steps frames until `done` holds, sleeping between them; background
/// threads (status, print jobs, MCP) finish meanwhile. Panics after 10 s.
pub fn wait_for(
    h: &mut Harness<'_, StripsmithApp>,
    what: &str,
    done: impl Fn(&StripsmithApp) -> bool,
) {
    let start = std::time::Instant::now();
    while !done(h.state()) {
        assert!(
            start.elapsed() < std::time::Duration::from_secs(10),
            "timed out waiting for {what}"
        );
        std::thread::sleep(std::time::Duration::from_millis(10));
        h.step();
    }
    // Lets layouts that depend on the new state settle.
    h.run_steps(3);
}

/// Returns the combo box labelled `label`.
fn combo_box<'a>(h: &'a Harness<'_, StripsmithApp>, label: &'a str) -> egui_kittest::Node<'a> {
    h.get_all_by_label(label)
        .find(|n| n.accesskit_node().role() == egui::accesskit::Role::ComboBox)
        .unwrap_or_else(|| panic!("combo box {label}"))
}

/// Returns the option `option` of the open combo box list: a button,
/// unlike the row labels and checkboxes of the same name.
fn list_option<'a>(h: &'a Harness<'_, StripsmithApp>, option: &'a str) -> egui_kittest::Node<'a> {
    let mut options = h
        .get_all_by_label(option)
        .filter(|n| n.accesskit_node().role() == egui::accesskit::Role::Button);
    let node = options.next().unwrap_or_else(|| panic!("option {option}"));
    assert!(options.next().is_none(), "one option {option}");
    node
}

/// Opens the combo box labelled `label` and clicks its option `option`.
pub fn choose(h: &mut Harness<'_, StripsmithApp>, label: &str, option: &str) {
    reveal(h, label);
    combo_box(h, label).click();
    h.run();
    list_option(h, option).click();
    h.run();
}

/// Returns whether option `option` of the combo box labelled `label` is
/// disabled; the list closes again.
pub fn option_disabled(h: &mut Harness<'_, StripsmithApp>, label: &str, option: &str) -> bool {
    reveal(h, label);
    combo_box(h, label).click();
    h.run();
    let disabled = list_option(h, option).accesskit_node().is_disabled();
    // Escape would also clear the selection.
    combo_box(h, label).click();
    h.run();
    disabled
}

/// Returns a free element of fixed size `[x, y, width, height]`.
pub fn free(id: &str, b: [f64; 4], kind: ElementKind) -> FreeChild {
    FreeChild {
        position: Point::new(b[0], b[1]),
        size: Size::<FreeRule>::fixed(b[2], b[3]),
        node: Node::new(id, kind),
    }
}

/// Returns a free rectangle of fixed size `[x, y, width, height]`.
pub fn rect(id: &str, b: [f64; 4]) -> FreeChild {
    free(id, b, ElementKind::Frame(FrameProps::rectangle()))
}

/// Returns a free frame of fixed size that places `children` freely.
pub fn group(id: &str, b: [f64; 4], children: Vec<FreeChild>) -> FreeChild {
    free(
        id,
        b,
        ElementKind::Frame(FrameProps::container(Arrangement::Free { children })),
    )
}

/// Returns a free frame of fixed size whose `layout` places `children`.
pub fn auto_group(
    id: &str,
    b: [f64; 4],
    layout: AutoLayout,
    children: Vec<AutoChild>,
) -> FreeChild {
    free(
        id,
        b,
        ElementKind::Frame(FrameProps::container(Arrangement::Auto {
            layout,
            children,
        })),
    )
}

/// Returns an element an auto layout places, with `size`.
pub fn auto(id: &str, size: Size<SizeRule>, kind: ElementKind) -> AutoChild {
    AutoChild {
        size,
        node: Node::new(id, kind),
    }
}

/// Returns the command that adds an element of `kind` at the top level
/// with the fixed box `[x, y, width, height]`.
pub fn add_element(kind: ElementKind, b: [f64; 4]) -> Command {
    Command::AddElement {
        kind,
        size: Size::<SizeRule>::fixed(b[2], b[3]),
        position: Some(Point::new(b[0], b[1])),
        name: None,
        id: None,
        index: None,
        parent: None,
    }
}

/// Returns the command that fixes the label length at `mm`.
pub fn set_length(mm: f64) -> Command {
    Command::UpdateMedia {
        properties: json!({ "length": mm }).as_object().unwrap().clone(),
    }
}

/// Returns the command that sets the media's resolution to `dpi`.
pub fn set_resolution(dpi: u32) -> Command {
    Command::UpdateMedia {
        properties: json!({ "resolution": dpi }).as_object().unwrap().clone(),
    }
}

/// Returns the tape media of the open template.
pub fn tape_of(h: &Harness<'_, StripsmithApp>) -> TapeMedia {
    h.state()
        .editor
        .template()
        .media
        .as_tape()
        .expect("tape media")
        .clone()
}

/// Returns the row of field `name` in the Fields table.
pub fn field_row<'a>(h: &'a Harness<'_, StripsmithApp>, name: &'a str) -> egui_kittest::Node<'a> {
    h.get_by_role_and_label(egui::accesskit::Role::Button, name)
}

/// Returns the centre of the drag handle of field `name`'s row in the
/// Fields table.
pub fn field_handle(h: &Harness<'_, StripsmithApp>, name: &str) -> Pos2 {
    field_row(h, name).rect().left_top() + vec2(10.0, 14.0)
}

/// Clicks the name input of field `name` in the Fields table and selects
/// its text, so typing replaces it.
pub fn edit_field_name(h: &mut Harness<'_, StripsmithApp>, name: &str) {
    h.get_by_role_and_label(
        egui::accesskit::Role::TextInput,
        &format!("Name of `{name}`"),
    )
    .click();
    h.run();
    h.key_press_modifiers(Modifiers::COMMAND, egui::Key::A);
    h.run();
}

/// Returns the app like [`harness_with`] with the label sheet presets in
/// `file`, a path in a temporary directory.
pub fn harness_presets(file: PathBuf) -> Harness<'static, StripsmithApp> {
    let mut h = harness_with(None, ThemePreference::Light);
    h.state_mut().editor.inspector.sheet_presets =
        stripsmith_gui::sheet_presets::PresetsState::new(Some(file));
    h.run();
    h
}
