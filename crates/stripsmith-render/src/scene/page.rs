//! Pages made of placed scenes.

use stripsmith_model::{Bitmap, Orientation};

use super::{Rasterizer, Scene};
use crate::PageGeometry;
use crate::issue::RenderError;
use crate::raster::blit;

/// Position in whole dots from the top-left corner of a page in the design
/// view.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DotPoint {
    pub x: usize,
    pub y: usize,
}

/// Scene on a [`ScenePage`].
#[derive(Debug, Clone, Copy)]
pub(crate) struct Placed<'a> {
    pub scene: &'a Scene,
    /// Geometry of `scene`, which is a page.
    pub geometry: &'a PageGeometry,
    pub corner: DotPoint,
}

impl Placed<'_> {
    /// Returns the part of the scene that prints on `page`, in scene dots:
    /// left, top, right, bottom (exclusive).
    pub fn clip(&self, page: &PageGeometry) -> (usize, usize, usize, usize) {
        let (w, h) = page.size_dots();
        let (x0, y0, x1, y1) = self.geometry.content_dots();
        (
            x0,
            y0,
            x1.min(w.saturating_sub(self.corner.x)).max(x0),
            y1.min(h.saturating_sub(self.corner.y)).max(y0),
        )
    }
}

/// Page of a page printer with scenes at whole-dot positions: a plain page
/// holds one scene at its corner, a label sheet one per label
/// ([`crate::SheetLayout::page`]). A scene of the whole page can lie at the
/// corner beside others.
///
/// [`ScenePage::bitmap`], [`super::pdf::write_pages`] and
/// [`ScenePage::preview`] draw it. All three place a scene on the same dots
/// and clip it to the area inside its own margins and to the page. The page
/// turns into feed order as a whole ([`PageGeometry::to_feed`]).
#[derive(Debug, Clone)]
pub struct ScenePage<'a> {
    geometry: PageGeometry,
    scenes: Vec<Placed<'a>>,
}

impl<'a> ScenePage<'a> {
    /// Returns a blank page. The margins of `geometry` clip nothing.
    pub fn new(geometry: PageGeometry) -> Self {
        Self {
            geometry,
            scenes: Vec::new(),
        }
    }

    /// Returns the page `scene` was drawn for, with `scene` on it. Fails for
    /// a tape scene.
    pub fn plain(scene: &'a Scene) -> Result<Self, RenderError> {
        let mut page = Self::new(page_geometry(scene)?.clone());
        page.place(scene, DotPoint::default())?;
        Ok(page)
    }

    /// Adds `scene` with its top-left corner at `corner`. Fails for a tape
    /// scene, and for a scene of another resolution or orientation, whose
    /// dots or feed direction do not fit the page.
    pub fn place(&mut self, scene: &'a Scene, corner: DotPoint) -> Result<(), RenderError> {
        let geometry = page_geometry(scene)?;
        let page = &self.geometry;
        if (geometry.dpi, geometry.orientation) != (page.dpi, page.orientation) {
            return Err(RenderError::SceneGridMismatch {
                scene_dpi: geometry.dpi,
                scene_orientation: geometry.orientation,
                page_dpi: page.dpi,
                page_orientation: page.orientation,
            });
        }
        self.scenes.push(Placed {
            scene,
            geometry,
            corner,
        });
        Ok(())
    }

    /// Returns the geometry of the page.
    pub fn geometry(&self) -> &PageGeometry {
        &self.geometry
    }

    /// Returns the scenes in drawing order.
    pub(crate) fn scenes(&self) -> &[Placed<'a>] {
        &self.scenes
    }

    /// Fails where [`Scene::bitmap`] fails for a scene of the page: a page
    /// with stand-ins has no printed form.
    pub(crate) fn check_complete(&self) -> Result<(), RenderError> {
        self.scenes
            .iter()
            .try_for_each(|p| p.scene.check_complete())
    }

    /// Returns the print bitmap of the page in feed order. Holds one scene
    /// bitmap at a time beside it. Fails with
    /// [`RenderError::MissingValue`] for a scene that shows stand-ins.
    pub fn bitmap(&self, rasterizer: &mut Rasterizer) -> Result<Bitmap, RenderError> {
        self.check_complete()?;
        let (pins, lines) = self.geometry.feed_size();
        let mut bitmap = Bitmap::new(pins, lines);
        for p in &self.scenes {
            let start = feed_start(&self.geometry, p);
            blit(&mut bitmap, &p.scene.bitmap(rasterizer)?, start);
        }
        Ok(bitmap)
    }
}

fn page_geometry(scene: &Scene) -> Result<&PageGeometry, RenderError> {
    scene
        .geometry()
        .as_page()
        .ok_or(RenderError::TapeSceneOnPage)
}

/// Returns the line and pin of `page` where line 0 and pin 0 of the bitmap
/// of `p` lie: the dot of `page` ([`PageGeometry::to_feed`]) that holds the
/// scene's top-left design dot in portrait and its bottom-left one in
/// landscape. Negative where the scene leaves the page.
fn feed_start(page: &PageGeometry, p: &Placed<'_>) -> (isize, isize) {
    let (x, y) = (p.corner.x as isize, p.corner.y as isize);
    match page.orientation {
        Orientation::Vertical => (y, x),
        Orientation::Horizontal => {
            let (page_h, scene_h) = (page.size_dots().1, p.geometry.size_dots().1);
            (x, page_h as isize - scene_h as isize - y)
        }
    }
}
