//! Sign and Stamp share a single impression under the pointer until the press places it.

use super::{sign, stamping};
use crate::app::App;
use reader_core::{Point, Size};
use rune::{Cursor, CursorImage, El, Live, Pixels, Tx, el};

const OPACITY: f32 = 0.6;
#[cfg(target_arch = "wasm32")]
// The hint is 24 pt high, inset by 12 pt. Keep it clear of the browser overlay.
const HINT_ROW: f32 = 36.0;

#[cfg(target_arch = "wasm32")]
mod web;

#[derive(Default)]
pub(crate) struct State {
    pointer: Option<Point>,
    #[cfg(target_arch = "wasm32")]
    direct: web::DirectPointer,
    preview: Option<Preview>,
}

struct Preview {
    tab: u64,
    page: usize,
    size: Size,
    // A failed thumbnail shouldn't retry on every move. The press can still place it.
    image: Option<(Pixels, [f64; 2])>,
    rect: Live<[f32; 4]>,
    cursor_scale: Option<(f32, f32)>,
    cursor: Option<CursorImage>,
    centered: bool,
    over_hint: bool,
    #[cfg(target_arch = "wasm32")]
    layer: Option<web::Layer>,
    #[cfg(target_arch = "wasm32")]
    motion: Option<web::Motion>,
}

pub fn active(s: &App) -> bool {
    sign::placing(s) || stamping::placing(s)
}

pub fn show_hint(s: &App) -> bool {
    !cfg!(target_arch = "wasm32") || !active(s) || s.edit.placement.preview.as_ref().is_none_or(|p| !p.over_hint)
}

pub fn cursor(s: &App) -> Cursor {
    s.edit.placement.preview.as_ref().filter(|p| p.centered).and_then(|p| p.cursor)
        .map_or(Cursor::Default, Cursor::Image)
}

/// Render the original artwork at twice Rune's maximum cursor resolution. A library
/// thumbnail loses the small type in a stamp before it even reaches the cursor.
pub(super) fn preview_height([w, h]: [f32; 2]) -> f32 {
    (512.0 * h / w.max(h)).round().max(1.0)
}

#[cfg(target_arch = "wasm32")]
use web::cursor_size;

#[cfg(not(target_arch = "wasm32"))]
fn cursor_size(points: [f32; 2], scale: f32) -> Option<(u32, u32, f32)> {
    let [width, height] = points.map(|v| (v * scale).round());
    if width.max(height) > 1024.0 || width.min(height) < 2.0 {
        return None;
    }
    // Match device pixels exactly so Rune skips its bilinear resize, even for odd sides.
    if width.max(height) <= 256.0 {
        return Some((width as u32, height as u32, scale));
    }
    // Rune rounds the scaled sides but floors the hot spot. Find an even source
    // whose two sides scale to the requested pixels from above, keeping it centred.
    (64..=128).rev().find_map(|half| {
        let ratio = half as f32 / width.max(height);
        let [w, h] = [width, height].map(|v| 2.0 * (v * ratio).round());
        let density = (w / width).min(h / height) * (1.0 - 2.0 * f32::EPSILON);
        (w / density < width + 0.5 && h / density < height + 0.5)
            .then_some((w as u32, h as u32, density * scale))
    })
}

fn placement_cursor(px: &Pixels, dims: [f64; 2], zoom: f32, scale: f32) -> Option<CursorImage> {
    use pic_scale::{ImageSize, ImageStore, ImageStoreMut, ResamplingFunction, Scaler};

    let (cw, ch, density) = cursor_size(dims.map(|v| v as f32 * zoom), scale)?;
    px.with_rgba(|w, h, bytes| {
        let mut rgba = if (w, h) == (cw, ch) {
            bytes.to_vec()
        } else {
            let src = ImageStore::from_slice(bytes, w as usize, h as usize).ok()?;
            let mut data = vec![0; (cw * ch * 4) as usize];
            let mut dst = ImageStoreMut::from_slice(&mut data, cw as usize, ch as usize).ok()?;
            let plan = Scaler::new(ResamplingFunction::Lanczos3).plan_rgba_resampling(
                ImageSize::new(w as usize, h as usize), ImageSize::new(cw as usize, ch as usize), true,
            ).ok()?;
            plan.resample(&src, &mut dst).ok()?;
            data
        };
        for a in rgba.iter_mut().skip(3).step_by(4) {
            *a = (*a as f32 * OPACITY).round() as u8;
        }
        CursorImage::rgba(cw, ch, &rgba, [cw / 2, ch / 2], density)
    })?
}

/// The very same page-space box for the preview and the edit, including near a page edge.
pub(super) fn bounds(size: Size, pt: [f64; 2], [w, h]: [f64; 2]) -> [f64; 4] {
    let x = (pt[0] - w / 2.0).clamp(0.0, (size.w as f64 - w).max(0.0));
    let y = (pt[1] - h / 2.0).clamp(0.0, (size.h as f64 - h).max(0.0));
    [x, y, x + w, y + h]
}

pub fn hover(s: &mut App, pointer: Option<Point>, tx: &mut Tx) {
    if active(s) {
        // The viewer also handles links and scroll bars. Keep any commit they requested.
        tx.chain_step(|tx| {
            #[cfg(target_arch = "wasm32")]
            s.edit.placement.direct.set(None);
            s.edit.placement.pointer = pointer;
            if !poll(s) {
                tx.live_only();
            }
        });
    }
}

#[cfg(target_arch = "wasm32")]
pub fn direct_pointer(s: &App) -> Option<Point> {
    let (tab, at) = s.edit.placement.direct.get()?;
    (s.tab()?.id == tab && active(s)).then_some(at)
}

/// Recheck even a stationary pointer when the pages scroll or zoom underneath it.
fn target(s: &App, p: Point) -> Option<(u64, usize, Size, Point, f32)> {
    let tab = s.tab()?;
    let v = &tab.view;
    let l = &v.layout;
    if l.is_empty() || l.arrange.grid() || v.pinch != 1.0 || v.bar_hover.is_some() {
        return None;
    }
    let world = Point::new(p.x + v.scroll[0], p.y + v.scroll[1]);
    let (page, pt) = l.to_page(world);
    l.page_rect(page).contains(world).then(|| (tab.id, page, l.sizes[page], pt, l.zoom))
}

/// The OS moves the signature or stamp while it fits around the pointer. At page edges
/// the preview stops at the paper.
pub fn poll(s: &mut App) -> bool {
    if !active(s) {
        #[cfg(target_arch = "wasm32")]
        s.edit.placement.direct.set(None);
        s.edit.placement.pointer = None;
    }
    let pointer = s.edit.placement.pointer;
    #[cfg(target_arch = "wasm32")]
    let pointer = direct_pointer(s).or(pointer);
    let Some((tab, page, size, pt, z)) = pointer.and_then(|at| target(s, at)) else {
        return s.edit.placement.preview.take().is_some();
    };
    let mut changed = s.edit.placement.preview.as_ref().is_none_or(|p| (p.tab, p.page, p.size) != (tab, page, size));
    if changed {
        // A custom stamp can include the page number, changing both its words and its width.
        let image = if sign::placing(s) { sign::preview(s, size) } else { stamping::preview(s, page, size) };
        s.edit.placement.preview = Some(Preview {
            tab, page, size, image, rect: Live::new([0.0; 4]), cursor: None, centered: false,
            cursor_scale: None, over_hint: false,
            #[cfg(target_arch = "wasm32")]
            layer: None,
            #[cfg(target_arch = "wasm32")]
            motion: None,
        });
    }
    #[cfg(target_arch = "wasm32")]
    let viewport = web::viewport(s);
    let Some(p) = &mut s.edit.placement.preview else { return changed };
    let Some((px, dims)) = &p.image else { return changed };

    // Rune builds NSCursor images at 2x even on a 1x screen.
    let scale = if cfg!(target_os = "macos") { 2.0 } else { s.scale };
    if p.cursor_scale != Some((z, scale)) {
        p.cursor_scale = Some((z, scale));
        p.cursor = placement_cursor(px, *dims, z, scale);
        changed = true;
    }
    let [x, y, x1, y1] = bounds(size, [pt.x as f64, pt.y as f64], *dims);
    let fits = p.cursor.is_some() && x == pt.x as f64 - dims[0] / 2.0 && y == pt.y as f64 - dims[1] / 2.0;
    #[cfg(target_arch = "wasm32")]
    let fits = fits && pointer.is_some_and(|at| {
        // Chromium can discard a cursor that overlaps browser chrome.
        let [w, h] = dims.map(|v| (v as f32 * z / 2.0).ceil());
        at.x >= w && at.x + w <= s.viewport[0] && at.y >= h && at.y + h <= s.viewport[1]
    });
    changed |= std::mem::replace(&mut p.centered, fits) != fits;
    #[cfg(target_arch = "wasm32")]
    if let Some(at) = pointer {
        let paper = [at.x - pt.x * z, at.y - pt.y * z, size.w * z, size.h * z];
        let position = [paper[0] + x as f32 * z, paper[1] + y as f32 * z];
        let extent = dims.map(|v| v as f32 * z);
        let over_hint = position[1] + extent[1] >= s.viewport[1] - HINT_ROW;
        changed |= std::mem::replace(&mut p.over_hint, over_hint) != over_hint;
        if fits {
            p.layer = None;
        } else if changed && p.layer.is_none() {
            p.layer = web::Layer::new(px);
        }
        // Find floats above the page. Leave hit testing to Rune while it's open.
        if s.search_open {
            p.motion = None;
        } else {
            if p.motion.is_none() {
                p.motion = web::Motion::new(tab, s.edit.placement.direct.clone());
            }
            if let Some(motion) = &p.motion {
                motion.update(viewport, paper, extent, at, p.cursor.is_some(), p.layer.as_ref());
            }
        }
        if let Some(layer) = &mut p.layer {
            layer.place(viewport, position, extent);
            return changed;
        }
    }
    if !fits {
        p.rect.snap([x, y, x1 - x, y1 - y].map(|v| v as f32 * z));
    }
    changed
}

pub(super) fn overlay(s: &App, page: usize) -> Option<El> {
    let p = s.edit.placement.preview.as_ref().filter(|p| p.page == page && !p.centered && active(s))?;
    #[cfg(target_arch = "wasm32")]
    if p.layer.is_some() {
        return None;
    }
    let (px, _) = p.image.as_ref()?;
    Some(el().key("placement-preview").absolute(0.0, 0.0).live_rect(&p.rect).pixels(px).opacity(OPACITY))
}
