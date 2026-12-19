//! Raster (PNG, JPEG) and vector (SVG) images: decoded into scene items,
//! fitted when rasterized, then dithered to 1 bit for print or shaded in
//! grey levels for a smooth preview.

use std::sync::Arc;

use image::RgbaImage;
use image::imageops::FilterType;
use resvg::usvg;
use stripsmith_model::{Dither, ImageFit, ImageProps};
use tiny_skia::{Pixmap, Transform};

use crate::barcode::Note;
use crate::issue::RenderIssueCode;
#[cfg(test)]
use crate::raster::Coverage;
use crate::raster::INK_THRESHOLD;
use crate::scene::{ImageItem, ImageSource};

/// Grey levels and alpha of the image area, composited over white tape.
struct Grey {
    /// Region inside the content box: x0, y0, width, height.
    x0: usize,
    y0: usize,
    w: usize,
    h: usize,
    /// 0 black to 255 white.
    grey: Vec<u8>,
    alpha: Vec<u8>,
}

fn is_svg(path: &str, data: &[u8]) -> bool {
    let lower = path.to_ascii_lowercase();
    if lower.ends_with(".svg") || lower.ends_with(".svgz") {
        return true;
    }
    let head = String::from_utf8_lossy(&data[..data.len().min(256)]);
    let head = head.trim_start();
    head.starts_with("<svg") || (head.starts_with("<?xml") && head.contains("<svg"))
}

fn luma(r: u8, g: u8, b: u8) -> u32 {
    (77 * u32::from(r) + 150 * u32::from(g) + 29 * u32::from(b)) >> 8
}

/// Image placement (x, y, width, height) in a content box.
type Placed = (f64, f64, f64, f64);

/// Returns the image placement inside a `cw` × `ch` box.
fn place(fit: ImageFit, iw: f64, ih: f64, cw: f64, ch: f64) -> Placed {
    match fit {
        ImageFit::Stretch => (0.0, 0.0, cw, ch),
        ImageFit::Contain | ImageFit::Cover => {
            let (sx, sy) = (cw / iw, ch / ih);
            let s = if fit == ImageFit::Contain {
                sx.min(sy)
            } else {
                sx.max(sy)
            };
            let (w, h) = (iw * s, ih * s);
            ((cw - w) / 2.0, (ch - h) / 2.0, w, h)
        }
    }
}

/// Returns the integer region covered by a placement, clipped to the box.
fn region(p: Placed, cw: usize, ch: usize) -> Option<(usize, usize, usize, usize)> {
    let x0 = p.0.round().max(0.0) as usize;
    let y0 = p.1.round().max(0.0) as usize;
    let x1 = ((p.0 + p.2).round().max(0.0) as usize).min(cw);
    let y1 = ((p.1 + p.3).round().max(0.0) as usize).min(ch);
    (x1 > x0 && y1 > y0).then(|| (x0, y0, x1 - x0, y1 - y0))
}

fn raster_grey(img: &RgbaImage, p: Placed, cw: usize, ch: usize) -> Option<Grey> {
    let (iw, ih) = (f64::from(img.width()), f64::from(img.height()));
    let (x0, y0, w, h) = region(p, cw, ch)?;
    // Crop the visible part of the source first, so Cover with a large
    // overflow does not scale pixels that are cut off anyway.
    let (sx, sy) = (iw / p.2, ih / p.3);
    let cx0 = ((x0 as f64 - p.0) * sx).floor().clamp(0.0, iw - 1.0) as u32;
    let cy0 = ((y0 as f64 - p.1) * sy).floor().clamp(0.0, ih - 1.0) as u32;
    let cx1 = (((x0 + w) as f64 - p.0) * sx).ceil().clamp(1.0, iw) as u32;
    let cy1 = (((y0 + h) as f64 - p.1) * sy).ceil().clamp(1.0, ih) as u32;
    let crop = image::imageops::crop_imm(
        img,
        cx0,
        cy0,
        cx1.saturating_sub(cx0).max(1),
        cy1.saturating_sub(cy0).max(1),
    )
    .to_image();
    let scaled = image::imageops::resize(&crop, w as u32, h as u32, FilterType::Triangle);
    let mut grey = Vec::with_capacity(w * h);
    let mut alpha = Vec::with_capacity(w * h);
    for px in scaled.pixels() {
        let [r, g, b, a] = px.0;
        let a32 = u32::from(a);
        grey.push(((luma(r, g, b) * a32 + 255 * (255 - a32)) / 255) as u8);
        alpha.push(a);
    }
    Some(Grey {
        x0,
        y0,
        w,
        h,
        grey,
        alpha,
    })
}

/// Samples the part of an enlarged raster image inside a `cw` × `ch` box
/// bilinearly at its exact place. [`raster_grey`] crops whole source
/// pixels first, which shifts the part when one spans many box pixels.
fn enlarged_grey(img: &RgbaImage, p: Placed, cw: usize, ch: usize) -> Option<Grey> {
    let (iw, ih) = (img.width(), img.height());
    let (sx, sy) = (f64::from(iw) / p.2, f64::from(ih) / p.3);
    let (x0, y0, w, h) = region(p, cw, ch)?;
    // Source pixels on both sides of a box pixel's centre, and the share
    // of the second one.
    let sample = |at: usize, start: f64, scale: f64, n: u32| {
        let v = ((at as f64 + 0.5 - start) * scale - 0.5).clamp(0.0, f64::from(n - 1));
        let i = v.floor() as u32;
        (i, (i + 1).min(n - 1), v - v.floor())
    };
    let columns: Vec<_> = (x0..x0 + w).map(|x| sample(x, p.0, sx, iw)).collect();
    let mut grey = Vec::with_capacity(w * h);
    let mut alpha = Vec::with_capacity(w * h);
    for y in y0..y0 + h {
        let (ya, yb, fy) = sample(y, p.1, sy, ih);
        for &(xa, xb, fx) in &columns {
            let corners =
                [(xa, ya), (xb, ya), (xa, yb), (xb, yb)].map(|(x, y)| img.get_pixel(x, y));
            let mix = |c: usize| {
                let [a, b, d, e] = corners.map(|px| f64::from(px[c]));
                let (top, bottom) = (a + (b - a) * fx, d + (e - d) * fx);
                (top + (bottom - top) * fy).round() as u8
            };
            let a = u32::from(mix(3));
            grey.push(((luma(mix(0), mix(1), mix(2)) * a + 255 * (255 - a)) / 255) as u8);
            alpha.push(a as u8);
        }
    }
    Some(Grey {
        x0,
        y0,
        w,
        h,
        grey,
        alpha,
    })
}

fn svg_grey(tree: &usvg::Tree, p: Placed, cw: usize, ch: usize) -> Option<Grey> {
    let size = tree.size();
    let (iw, ih) = (f64::from(size.width()), f64::from(size.height()));
    let (x0, y0, w, h) = region(p, cw, ch)?;
    let mut pm = Pixmap::new(cw as u32, ch as u32)?;
    // Vector content renders straight at the target resolution: no raster
    // intermediate to scale.
    let ts = Transform::from_row(
        (p.2 / iw) as f32,
        0.0,
        0.0,
        (p.3 / ih) as f32,
        p.0 as f32,
        p.1 as f32,
    );
    resvg::render(tree, ts, &mut pm.as_mut());
    let mut grey = Vec::with_capacity(w * h);
    let mut alpha = Vec::with_capacity(w * h);
    for y in y0..y0 + h {
        for x in x0..x0 + w {
            let px = pm.pixels()[y * cw + x];
            // Premultiplied colour over white: c + (255 - a).
            let a = px.alpha();
            let l = luma(px.red(), px.green(), px.blue()) + 255 - u32::from(a);
            grey.push(l.min(255) as u8);
            alpha.push(a);
        }
    }
    Some(Grey {
        x0,
        y0,
        w,
        h,
        grey,
        alpha,
    })
}

fn to_ink(g: &Grey, dither: Dither) -> Vec<bool> {
    match dither {
        Dither::Threshold => g.grey.iter().map(|&v| v < INK_THRESHOLD).collect(),
        Dither::None => g.alpha.iter().map(|&a| a >= INK_THRESHOLD).collect(),
        Dither::FloydSteinberg => {
            let mut err: Vec<f32> = g.grey.iter().map(|&v| f32::from(v)).collect();
            let mut out = vec![false; err.len()];
            for y in 0..g.h {
                for x in 0..g.w {
                    let i = y * g.w + x;
                    let old = err[i];
                    let on = old < 128.0;
                    out[i] = on;
                    let e = old - if on { 0.0 } else { 255.0 };
                    if x + 1 < g.w {
                        err[i + 1] += e * 7.0 / 16.0;
                    }
                    if y + 1 < g.h {
                        if x > 0 {
                            err[i + g.w - 1] += e * 3.0 / 16.0;
                        }
                        err[i + g.w] += e * 5.0 / 16.0;
                        if x + 1 < g.w {
                            err[i + g.w + 1] += e / 16.0;
                        }
                    }
                }
            }
            out
        }
    }
}

/// Ink of an image placed at `p` in a `cw` × `ch` box: the region it
/// covers inside the box and one flag per pixel there, before `invert`.
pub(crate) struct Ink {
    pub x0: usize,
    pub y0: usize,
    pub w: usize,
    pub h: usize,
    pub on: Vec<bool>,
}

/// Fits, resamples and dithers `item` placed at `p` in a `cw` × `ch`
/// box; `None` when it covers no pixel.
pub(crate) fn ink(item: &ImageItem, p: Placed, cw: usize, ch: usize) -> Option<Ink> {
    let g = match &item.source {
        ImageSource::Raster(img) => raster_grey(img, p, cw, ch),
        ImageSource::Svg(tree) => svg_grey(tree, p, cw, ch),
    }?;
    Some(Ink {
        on: to_ink(&g, item.dither),
        x0: g.x0,
        y0: g.y0,
        w: g.w,
        h: g.h,
    })
}

/// Coverage of an image placed at `p` in a `cw` × `ch` box, in grey
/// levels instead of dithered dots: the region it covers inside the box
/// and one value per pixel there, 0 blank to 255 full ink, `invert`
/// applied. Images without dithering ink by alpha, as when printed.
pub(crate) struct Shade {
    pub x0: usize,
    pub y0: usize,
    pub w: usize,
    pub h: usize,
    pub coverage: Vec<u8>,
}

/// Fits and resamples `item` placed at `p` in a `cw` × `ch` box into grey
/// coverage; `None` when it covers no pixel.
pub(crate) fn shade(item: &ImageItem, p: Placed, cw: usize, ch: usize) -> Option<Shade> {
    let g = match &item.source {
        ImageSource::Raster(img) => raster_grey(img, p, cw, ch),
        ImageSource::Svg(tree) => svg_grey(tree, p, cw, ch),
    }?;
    Some(grey_shade(item, g))
}

/// Like [`shade`] for a box that shows part of a larger picture: enlarged
/// raster images are sampled at their exact place.
pub(crate) fn shade_part(item: &ImageItem, p: Placed, cw: usize, ch: usize) -> Option<Shade> {
    match &item.source {
        ImageSource::Raster(img)
            if f64::from(img.width()) < p.2 && f64::from(img.height()) < p.3 =>
        {
            enlarged_grey(img, p, cw, ch).map(|g| grey_shade(item, g))
        }
        ImageSource::Raster(_) | ImageSource::Svg(_) => shade(item, p, cw, ch),
    }
}

fn grey_shade(item: &ImageItem, g: Grey) -> Shade {
    let ink = |v: u8| if item.invert { 255 - v } else { v };
    let coverage = match item.dither {
        Dither::None => g.alpha.iter().map(|&a| ink(a)).collect(),
        Dither::Threshold | Dither::FloydSteinberg => {
            g.grey.iter().map(|&v| ink(255 - v)).collect()
        }
    };
    Shade {
        x0: g.x0,
        y0: g.y0,
        w: g.w,
        h: g.h,
        coverage,
    }
}

/// Decodes an image asset and places it in a `cw` × `ch` content box;
/// `None` for images without pixels.
pub(crate) fn image_item(
    props: &ImageProps,
    data: &[u8],
    cw: usize,
    ch: usize,
    id: &str,
) -> Result<Option<ImageItem>, Note> {
    let decoded = if is_svg(&props.asset, data) {
        usvg::Tree::from_data(data, &usvg::Options::default())
            .map(|tree| {
                let size = tree.size();
                let dims = (f64::from(size.width()), f64::from(size.height()));
                Some((ImageSource::Svg(Arc::new(tree)), dims))
            })
            .map_err(|e| e.to_string())
    } else {
        image::load_from_memory(data)
            .map(|img| {
                let img = img.to_rgba8();
                let dims = (f64::from(img.width()), f64::from(img.height()));
                (dims.0 > 0.0 && dims.1 > 0.0).then(|| (ImageSource::Raster(Arc::new(img)), dims))
            })
            .map_err(|e| e.to_string())
    }
    .map_err(|reason| {
        (
            RenderIssueCode::InvalidImage,
            format!("Invalid image `{}` in `{id}`: {reason}", props.asset),
        )
    })?;
    Ok(decoded.map(|(source, (iw, ih))| ImageItem {
        source,
        place: place(props.fit, iw, ih, cw as f64, ch as f64),
        dither: props.dither,
        invert: props.invert,
    }))
}

/// Draws an image asset into the content box.
#[cfg(test)]
fn draw_image(cov: &mut Coverage, props: &ImageProps, data: &[u8], id: &str) -> Result<(), Note> {
    let item = image_item(props, data, cov.width(), cov.height(), id)?;
    let items: Vec<_> = item.into_iter().map(crate::scene::Item::Image).collect();
    crate::scene::Rasterizer::new().draw_content(&items, cov);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{ImageFormat, Rgba, RgbaImage};

    fn png(img: &RgbaImage) -> Vec<u8> {
        let mut out = std::io::Cursor::new(Vec::new());
        img.write_to(&mut out, ImageFormat::Png).unwrap();
        out.into_inner()
    }

    fn props(asset: &str, fit: ImageFit, dither: Dither) -> ImageProps {
        ImageProps {
            asset: asset.into(),
            fit,
            dither,
            ..ImageProps::default()
        }
    }

    fn count(c: &Coverage) -> usize {
        (0..c.height())
            .flat_map(|y| (0..c.width()).map(move |x| (x, y)))
            .filter(|&(x, y)| c.is_ink(x, y))
            .count()
    }

    #[test]
    fn contain_letterboxes_and_invert_stays_inside() {
        let img = RgbaImage::from_pixel(10, 10, Rgba([0, 0, 0, 255]));
        let mut c = Coverage::new(40, 20);
        draw_image(
            &mut c,
            &props("a.png", ImageFit::Contain, Dither::Threshold),
            &png(&img),
            "image-1",
        )
        .unwrap();
        assert_eq!(count(&c), 400);
        assert!(c.is_ink(10, 0) && !c.is_ink(9, 0) && c.is_ink(29, 19) && !c.is_ink(30, 0));

        let mut c = Coverage::new(40, 20);
        let mut p = props("a.png", ImageFit::Contain, Dither::Threshold);
        p.invert = true;
        draw_image(&mut c, &p, &png(&img), "image-1").unwrap();
        assert_eq!(count(&c), 0);
    }

    #[test]
    fn stretch_and_cover_fill_box() {
        let img = RgbaImage::from_pixel(10, 30, Rgba([0, 0, 0, 255]));
        for fit in [ImageFit::Stretch, ImageFit::Cover] {
            let mut c = Coverage::new(40, 20);
            draw_image(
                &mut c,
                &props("a.png", fit, Dither::Threshold),
                &png(&img),
                "image-1",
            )
            .unwrap();
            assert_eq!(count(&c), 800, "{fit:?}");
        }
    }

    #[test]
    fn dither_modes() {
        // 50 % grey, opaque: threshold leaves it blank, Floyd-Steinberg
        // prints about half, None prints all of it.
        let img = RgbaImage::from_pixel(20, 20, Rgba([140, 140, 140, 255]));
        let data = png(&img);
        let run = |d| {
            let mut c = Coverage::new(20, 20);
            draw_image(
                &mut c,
                &props("g.png", ImageFit::Stretch, d),
                &data,
                "image-1",
            )
            .unwrap();
            count(&c)
        };
        assert_eq!(run(Dither::Threshold), 0);
        assert_eq!(run(Dither::None), 400);
        let fs = run(Dither::FloydSteinberg);
        assert!((150..250).contains(&fs), "{fs}");
    }

    #[test]
    fn jpeg_decodes() {
        let img = image::RgbImage::from_pixel(8, 8, image::Rgb([0, 0, 0]));
        let mut out = std::io::Cursor::new(Vec::new());
        img.write_to(&mut out, ImageFormat::Jpeg).unwrap();
        let mut c = Coverage::new(8, 8);
        draw_image(
            &mut c,
            &props("a.jpg", ImageFit::Stretch, Dither::Threshold),
            out.get_ref(),
            "image-1",
        )
        .unwrap();
        assert_eq!(count(&c), 64);
    }

    #[test]
    fn svg_renders_at_device_resolution() {
        let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" width="10" height="10"><rect x="0" y="0" width="5" height="10" fill="black"/></svg>"#;
        let mut c = Coverage::new(100, 100);
        draw_image(
            &mut c,
            &props("logo.svg", ImageFit::Contain, Dither::Threshold),
            svg,
            "image-1",
        )
        .unwrap();
        assert_eq!(count(&c), 50 * 100);
        assert!(c.is_ink(49, 50) && !c.is_ink(50, 50));
    }

    #[test]
    fn invalid_data_gives_note() {
        let mut c = Coverage::new(10, 10);
        let err = draw_image(
            &mut c,
            &props("x.png", ImageFit::Contain, Dither::Threshold),
            b"junk",
            "image-1",
        )
        .unwrap_err();
        assert_eq!(err.0, RenderIssueCode::InvalidImage);
        assert!(
            err.1.starts_with("Invalid image `x.png` in `image-1`: "),
            "{}",
            err.1
        );
    }
}
