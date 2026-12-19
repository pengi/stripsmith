//! Background preview rendering.
//!
//! One worker thread builds label scenes and rasterizes them for the
//! canvas, drag previews, data panel thumbnails and the print dialog, and
//! measures label lengths for the data panel. Building and measuring take
//! the workspace lock on the worker; rasterizing, colouring and creating
//! the texture run without it. Frames only queue jobs and take replies, so
//! no frame waits for the workspace or for a render.
//!
//! Each job goes to a [`Slot`]. A newer job replaces a queued job of the
//! same slot, so stale work is dropped; the worker serves slots in
//! priority order ([`Slot`] order) and keeps the newest reply per slot
//! until the UI takes it. Scenes of the last [`CACHED_SCENES`] document
//! keys (document, revision, row) stay cached, so pan and zoom only
//! rasterize again. Every reply wakes the UI with `request_repaint`.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::panic::AssertUnwindSafe;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use eframe::egui::{self, ColorImage, Pos2, Rect, pos2, vec2};
use stripsmith_app::{DocId, ElementFacts, Issue, LabelScene, MeasuredLabel, Row, template_target};
use stripsmith_mcp::SharedWorkspace;
use stripsmith_model::{Media, Template};
use stripsmith_render::{PixelRect, RasterScale, Rasterizer, RenderError, Scene};

use crate::data_panel::row_hash;
use crate::preview::{Look, PreviewImage, Region};
use crate::resolved::Resolved;
use crate::state::lock_ws;

/// Document scenes the worker keeps for later rasters.
pub const CACHED_SCENES: usize = 16;

/// Longest time [`PreviewWait::Await`] waits for the worker.
pub const AWAIT_TIMEOUT: Duration = Duration::from_secs(60);

/// Whether frames wait for the replies of the jobs they queue.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum PreviewWait {
    /// Frames never wait; replies show in a later frame.
    #[default]
    Background,
    /// Each queued job is answered before the frame goes on, as if the
    /// frame rendered itself. For tests that check rendered output; a
    /// frame then waits for the workspace lock like the worker does.
    Await,
}

/// Queue position of a job: a newer job replaces the queued one of its
/// slot. Earlier variants run first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Slot {
    /// Draft of a drag or text edit in progress.
    Live,
    /// Canvas preview of the document.
    Canvas,
    /// Label lengths of the data panel's rows.
    Lengths,
    /// Page or label `n` of the print dialog's preview strip.
    Print(usize),
    /// Data panel thumbnail of row `n`.
    Thumb(usize),
}

/// Identity of a built scene.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum SceneKey {
    /// The document at a revision with a row bound; `row` hashes the
    /// row's values ([`row_hash`]).
    Document { doc: DocId, revision: u64, row: u64 },
    /// Draft number `draft` of an edit in progress on `doc`.
    Draft { doc: DocId, draft: u64 },
}

impl SceneKey {
    /// Returns the document.
    pub fn doc(&self) -> &DocId {
        match self {
            Self::Document { doc, .. } | Self::Draft { doc, .. } => doc,
        }
    }
}

/// Work for the worker.
#[derive(Debug, Clone)]
pub enum Job {
    /// Scene of the document's current revision with `data` bound;
    /// `revision` is the one the UI shows. With a region, also a raster.
    Document {
        doc: DocId,
        revision: u64,
        data: Row,
        region: Option<Region>,
    },
    /// Scene of `template`, an edited copy of the document's (a drag in
    /// progress), with the document's assets and fonts; and a raster.
    Draft {
        doc: DocId,
        draft: u64,
        template: Box<Template>,
        data: Row,
        region: Region,
    },
    /// Label lengths of `rows` (row hash, values), layout only.
    Measure {
        doc: DocId,
        revision: u64,
        rows: Vec<(u64, Row)>,
    },
}

/// Scene with what building it found out.
#[derive(Debug)]
pub struct SceneInfo {
    pub key: SceneKey,
    /// Row values bound.
    pub data: Row,
    /// Model validation, missing asset and render issues; render issues
    /// only for drafts.
    pub issues: Vec<Issue>,
    /// Built scene, or the render failure, unchanged library message.
    pub built: Result<Built, String>,
    /// Media of the template, for the look of fitted previews.
    pub media: Media,
    /// Time to build, ms.
    pub ms: f32,
}

/// Successfully built scene.
#[derive(Debug)]
pub struct Built {
    pub scene: Scene,
    /// Resolved sizes of text, barcode and QR elements.
    pub facts: Vec<ElementFacts>,
    /// Label length and element boxes.
    pub resolved: Resolved,
}

/// Answer to a job.
#[derive(Debug)]
pub enum Reply {
    /// Scene of a document or draft job, with the raster of its region:
    /// `None` without a region, a failed scene, or a region outside the
    /// image.
    Scene {
        scene: Arc<SceneInfo>,
        image: Option<Result<PreviewImage, String>>,
    },
    /// Lengths of a measure job by row hash, for `revision`; the message
    /// why for a row without one: it cannot render, or its length depends
    /// on a missing required value.
    Measured {
        doc: DocId,
        revision: u64,
        lengths: Vec<(u64, Result<f64, String>)>,
    },
}

#[derive(Default)]
struct State {
    jobs: BTreeMap<Slot, Job>,
    /// A job runs.
    busy: bool,
    replies: HashMap<Slot, Reply>,
    /// The handle was dropped; the thread ends.
    stop: bool,
}

#[derive(Default)]
struct Shared {
    state: Mutex<State>,
    changed: Condvar,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Handle of the worker thread; dropping it ends the thread after the job
/// in progress.
pub struct PreviewWorker {
    shared: Arc<Shared>,
    wait: PreviewWait,
}

impl std::fmt::Debug for PreviewWorker {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PreviewWorker")
            .field("wait", &self.wait)
            .finish_non_exhaustive()
    }
}

impl PreviewWorker {
    /// Starts the worker on `workspace`; replies wake `ctx`.
    pub fn spawn(ctx: egui::Context, workspace: SharedWorkspace, wait: PreviewWait) -> Self {
        let shared = Arc::new(Shared::default());
        let mut worker = Worker {
            ctx,
            workspace,
            rasterizer: Rasterizer::new(),
            scenes: VecDeque::new(),
            draft: None,
        };
        let thread_shared = Arc::clone(&shared);
        std::thread::Builder::new()
            .name("stripsmith-preview".to_owned())
            .spawn(move || worker.run(&thread_shared))
            .expect("spawning a thread succeeds");
        Self { shared, wait }
    }

    /// Queues `job` in `slot`, replacing a queued job there. With
    /// [`PreviewWait::Await`], returns once the worker is idle.
    pub fn submit(&self, slot: Slot, job: Job) {
        self.shared.lock().jobs.insert(slot, job);
        self.shared.changed.notify_all();
        if self.wait == PreviewWait::Await {
            assert!(
                self.wait_idle(AWAIT_TIMEOUT),
                "[preview error]: Worker busy after {} s",
                AWAIT_TIMEOUT.as_secs()
            );
        }
    }

    /// Drops the job queued in `slot` and its reply.
    pub fn cancel(&self, slot: Slot) {
        let mut state = self.shared.lock();
        state.jobs.remove(&slot);
        state.replies.remove(&slot);
    }

    /// Returns the newest reply of `slot` since the last call.
    pub fn take(&self, slot: Slot) -> Option<Reply> {
        self.shared.lock().replies.remove(&slot)
    }

    /// Waits until no job is queued or running; returns whether that
    /// happened within `timeout`.
    pub fn wait_idle(&self, timeout: Duration) -> bool {
        let state = self.shared.lock();
        let (_state, result) = self
            .shared
            .changed
            .wait_timeout_while(state, timeout, |s| s.busy || !s.jobs.is_empty())
            .unwrap_or_else(PoisonError::into_inner);
        !result.timed_out()
    }
}

impl Drop for PreviewWorker {
    fn drop(&mut self) {
        self.shared.lock().stop = true;
        self.shared.changed.notify_all();
    }
}

/// State of the worker thread.
struct Worker {
    ctx: egui::Context,
    workspace: SharedWorkspace,
    rasterizer: Rasterizer,
    /// Document scenes, newest last.
    scenes: VecDeque<Arc<SceneInfo>>,
    /// Scene of the last draft.
    draft: Option<Arc<SceneInfo>>,
}

impl Worker {
    fn run(&mut self, shared: &Shared) {
        loop {
            let (slot, job) = {
                let mut state = shared.lock();
                loop {
                    if state.stop {
                        return;
                    }
                    if let Some(next) = state.jobs.pop_first() {
                        state.busy = true;
                        break next;
                    }
                    state = shared
                        .changed
                        .wait(state)
                        .unwrap_or_else(PoisonError::into_inner);
                }
            };
            // A panic in a render ends that job, not the worker.
            let reply = std::panic::catch_unwind(AssertUnwindSafe(|| self.job(slot, job)));
            {
                let mut state = shared.lock();
                if let Ok(reply) = reply {
                    state.replies.insert(slot, reply);
                }
                state.busy = false;
            }
            shared.changed.notify_all();
            self.ctx.request_repaint();
        }
    }

    fn job(&mut self, slot: Slot, job: Job) -> Reply {
        let name = format!("preview-{slot:?}");
        match job {
            Job::Document {
                doc,
                revision,
                data,
                region,
            } => {
                let scene = self.document_scene(doc, revision, data);
                let image = region.and_then(|r| self.raster(&scene, r, &name));
                Reply::Scene { scene, image }
            }
            Job::Draft {
                doc,
                draft,
                template,
                data,
                region,
            } => {
                let scene = self.draft_scene(doc, draft, &template, data);
                let image = self.raster(&scene, region, &name);
                Reply::Scene { scene, image }
            }
            Job::Measure {
                doc,
                revision,
                rows,
            } => self.measure(doc, revision, rows),
        }
    }

    fn cached(&mut self, key: &SceneKey) -> Option<Arc<SceneInfo>> {
        let i = self.scenes.iter().position(|s| s.key == *key)?;
        let hit = self.scenes.remove(i)?;
        self.scenes.push_back(Arc::clone(&hit));
        Some(hit)
    }

    /// Returns the scene of the document's current revision with `data`;
    /// from the cache when `revision` or the current one has it.
    fn document_scene(&mut self, doc: DocId, revision: u64, data: Row) -> Arc<SceneInfo> {
        let row = row_hash(&data);
        let requested = SceneKey::Document {
            doc: doc.clone(),
            revision,
            row,
        };
        if let Some(hit) = self.cached(&requested) {
            return hit;
        }
        let started = Instant::now();
        let workspace = Arc::clone(&self.workspace);
        let mut ws = lock_ws(&workspace);
        let key = SceneKey::Document {
            doc: doc.clone(),
            revision: ws.revision(&doc).unwrap_or(revision),
            row,
        };
        if let Some(hit) = self.cached(&key) {
            return hit;
        }
        let (mut issues, media) = match ws.template(&doc) {
            Ok(t) => (
                template_target(t)
                    .map(|target| target.validate(t, None))
                    .unwrap_or_default(),
                t.media.clone(),
            ),
            Err(_) => (Vec::new(), Media::default()),
        };
        if let Ok(d) = ws.document(&doc) {
            issues.extend(d.missing_assets().iter().map(|p| Issue::missing_asset(p)));
        }
        let scenes = ws.label_scenes(&doc, std::slice::from_ref(&data));
        drop(ws);
        let built = match scenes.map(|mut v| v.pop()) {
            Ok(Some(label)) => {
                issues.extend(
                    label
                        .issues
                        .iter()
                        .cloned()
                        .map(|i| Issue::from_render(i, None)),
                );
                Ok(built(label))
            }
            Ok(None) => Err("[preview error]: Missing label in render".to_owned()),
            Err(e) => Err(e.to_string()),
        };
        let info = Arc::new(SceneInfo {
            key,
            data,
            issues,
            built,
            media,
            ms: ms_since(started),
        });
        self.scenes.push_back(Arc::clone(&info));
        if self.scenes.len() > CACHED_SCENES {
            self.scenes.pop_front();
        }
        info
    }

    /// Returns the scene of a draft; the last one comes from the cache.
    fn draft_scene(
        &mut self,
        doc: DocId,
        draft: u64,
        template: &Template,
        data: Row,
    ) -> Arc<SceneInfo> {
        let key = SceneKey::Draft { doc, draft };
        if let Some(hit) = self.draft.as_ref().filter(|d| d.key == key) {
            return Arc::clone(hit);
        }
        let started = Instant::now();
        let scene = lock_ws(&self.workspace).template_scene(key.doc(), template, &data);
        let (issues, built) = match scene {
            Ok(label) => (
                label
                    .issues
                    .iter()
                    .cloned()
                    .map(|i| Issue::from_render(i, None))
                    .collect(),
                Ok(built(label)),
            ),
            Err(e) => (Vec::new(), Err(e.to_string())),
        };
        let info = Arc::new(SceneInfo {
            key,
            data,
            issues,
            built,
            media: template.media.clone(),
            ms: ms_since(started),
        });
        self.draft = Some(Arc::clone(&info));
        info
    }

    /// Rasterizes `region` of a built scene into a texture named `name`.
    fn raster(
        &mut self,
        info: &SceneInfo,
        region: Region,
        name: &str,
    ) -> Option<Result<PreviewImage, String>> {
        let scene = &info.built.as_ref().ok()?.scene;
        let started = Instant::now();
        let (look, window) = match region {
            Region::Window { look, window } => (look, window),
            Region::Fit { size } => {
                let (w, h) = scene.preview_size(RasterScale::DESIGN);
                let (w, h) = (w as f32, h as f32);
                let px_per_dot = (size.x / w).min(size.y / h);
                (
                    Look::for_screen(&info.media, f64::from(px_per_dot)),
                    Rect::from_min_size(Pos2::ZERO, vec2(w, h)),
                )
            }
        };
        let s = look.scale();
        let scale = match RasterScale::new(s) {
            Ok(scale) => scale,
            Err(e) => return Some(Err(e.to_string())),
        };
        let (w, h) = scene.preview_size(scale);
        let edge = |v: f32, round: fn(f64) -> f64, max: u32| {
            (round(f64::from(v) * s) as i64).clamp(0, i64::from(max))
        };
        let (x0, y0) = (
            edge(window.min.x, f64::floor, w),
            edge(window.min.y, f64::floor, h),
        );
        let (x1, y1) = (
            edge(window.max.x, f64::ceil, w),
            edge(window.max.y, f64::ceil, h),
        );
        if x1 <= x0 || y1 <= y0 {
            return None;
        }
        let rect = PixelRect {
            x: x0,
            y: y0,
            width: (x1 - x0) as usize,
            height: (y1 - y0) as usize,
        };
        let img = match scene.preview(&mut self.rasterizer, scale, rect, look.mode()) {
            Ok(img) => img,
            Err(e) => return Some(Err(e.to_string())),
        };
        let image = ColorImage::from_rgba_unmultiplied([rect.width, rect.height], img.as_raw());
        let texture = self.ctx.load_texture(name, image, look.filter());
        let layout = |v: i64| (v as f64 / s) as f32;
        Some(Ok(PreviewImage {
            texture,
            window: Rect::from_min_max(pos2(layout(x0), layout(y0)), pos2(layout(x1), layout(y1))),
            look,
            ms: ms_since(started),
        }))
    }

    fn measure(&mut self, doc: DocId, revision: u64, rows: Vec<(u64, Row)>) -> Reply {
        let values: Vec<Row> = rows.iter().map(|(_, r)| r.clone()).collect();
        let mut ws = lock_ws(&self.workspace);
        let revision = ws.revision(&doc).unwrap_or(revision);
        let measured = ws.measure_labels(&doc, &values);
        drop(ws);
        let results: Vec<Result<f64, String>> = match measured {
            Ok(labels) => labels
                .into_iter()
                .map(|m| label_length(m.map_err(|e| e.to_string())?))
                .collect(),
            Err(e) => vec![Err(e.to_string()); rows.len()],
        };
        Reply::Measured {
            doc,
            revision,
            lengths: rows.into_iter().map(|(h, _)| h).zip(results).collect(),
        }
    }
}

/// Returns the length of a measured label, or the message that names its
/// missing values: the length then holds for stand-ins only.
fn label_length(label: MeasuredLabel) -> Result<f64, String> {
    if label.missing.is_empty() {
        Ok(label.length)
    } else {
        let fields = label.missing;
        Err(RenderError::MissingValue { fields }.to_string())
    }
}

fn built(label: LabelScene) -> Built {
    Built {
        resolved: Resolved::new(label.scene.length_mm(), &label.bounds),
        facts: label.facts,
        scene: label.scene,
    }
}

fn ms_since(started: Instant) -> f32 {
    started.elapsed().as_secs_f32() * 1000.0
}
