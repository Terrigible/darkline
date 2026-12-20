//! Sign and Stamp share a single impression under the pointer until the press places it.

use super::{sign, stamping};
use crate::app::App;
use reader_core::{Point, Size};
use rune::{Cursor, CursorImage, El, Live, Pixels, Tx, el};

const OPACITY: f32 = 0.6;
#[cfg(target_arch = "wasm32")]
const HINT_ROW: f32 = 36.0;

#[cfg(target_arch = "wasm32")]
mod web;

#[derive(Default)]
pub(crate) struct State {
    pointer: Option<Point>,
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
fn cursor_size([width, height]: [f32; 2], scale: f32) -> Option<(u32, u32, f32)> {
    // The 128 px browser limit applies to the CSS size. Rune's image-set can
    // supply twice as many pixels without changing the impression's footprint.
    if width.max(height) > 128.0 || width.min(height) < 2.0 {
        return None;
    }
    let mouse = web_sys::window()?.match_media("(hover: hover) and (pointer: fine)").ok()??;
    if !mouse.matches() || !web_sys::css::supports_with_value("cursor", "image-set(url(blob:cursor) 2x) 0 0, auto").ok()? {
        return None;
    }
    let density = if scale > 1.0 { 2.0 } else { 1.0 };
    Some((width.round() as u32 * density as u32, height.round() as u32 * density as u32, density))
}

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
            if let Some(motion) = s.edit.placement.preview.as_ref().and_then(|p| p.motion.as_ref()) {
                motion.reset();
            }
            s.edit.placement.pointer = pointer;
            if !poll(s) {
                tx.live_only();
            }
        });
    }
}

// The web host anchors wheel zoom at the last move Rune saw. The browser
// may have moved the preview further without waking Rune.
#[cfg(target_arch = "wasm32")]
pub fn wheel_anchor(s: &App) -> Option<[f32; 2]> {
    let state = &s.edit.placement;
    let preview = state.preview.as_ref()?;
    if preview.tab != s.tab()?.id || !active(s) {
        return None;
    }
    let at = preview.motion.as_ref()?.pointer().or(state.pointer)?;
    Some([at.x, at.y])
}

/// Recheck even a stationary pointer when the pages scroll or zoom underneath it.
fn target(s: &App) -> Option<(u64, usize, Size, Point, f32)> {
    let p = s.edit.placement.pointer?;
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
    // A scroll or zoom can move the page before the next ordinary hover.
    #[cfg(target_arch = "wasm32")]
    if let Some(at) = s.edit.placement.preview.as_ref().and_then(|p| p.motion.as_ref()).and_then(web::Motion::pointer) {
        s.edit.placement.pointer = Some(at);
    }
    if !active(s) {
        s.edit.placement.pointer = None;
    }
    let Some((tab, page, size, pt, z)) = target(s) else {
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
            motion: web::Motion::new(),
        });
    }
    #[cfg(target_arch = "wasm32")]
    let viewport = web::viewport(s);
    let Some(p) = &mut s.edit.placement.preview else { return changed };
    if let Some((px, dims)) = &p.image {
        // Rune builds NSCursor images at 2x even on a 1x screen.
        let scale = if cfg!(target_os = "macos") { 2.0 } else { s.scale };
        if p.cursor_scale != Some((z, scale)) {
            p.cursor_scale = Some((z, scale));
            p.cursor = placement_cursor(px, *dims, z, scale);
            changed = true;
        }
        let [x, y, x1, y1] = bounds(size, [pt.x as f64, pt.y as f64], *dims);
        let fits = p.cursor.is_some() && x == pt.x as f64 - dims[0] / 2.0 && y == pt.y as f64 - dims[1] / 2.0;
        // Chromium can discard a cursor that overlaps browser chrome. Keep the
        // preview clipped to the viewer when a zoomed page extends off screen.
        #[cfg(target_arch = "wasm32")]
        let fits = fits && s.edit.placement.pointer.is_some_and(|at| {
            let [w, h] = dims.map(|v| (v as f32 * z / 2.0).ceil());
            at.x >= w && at.x + w <= s.viewport[0] && at.y >= h && at.y + h <= s.viewport[1]
        });
        changed |= std::mem::replace(&mut p.centered, fits) != fits;
        #[cfg(target_arch = "wasm32")]
        if let Some(at) = s.edit.placement.pointer {
            let left = at.x + (x as f32 - pt.x) * z;
            let top = at.y + (y as f32 - pt.y) * z;
            let [w, h] = dims.map(|v| v as f32 * z);
            // Both browser layers draw above the viewer. Make room for the artwork
            // in the bottom hint row (24 pt high, inset by 12 pt).
            let over_hint = top + h >= s.viewport[1] - HINT_ROW;
            changed |= std::mem::replace(&mut p.over_hint, over_hint) != over_hint;
            if fits {
                p.layer = None;
            } else if changed && p.layer.is_none() {
                p.layer = web::Layer::new(px);
            }
            if let Some(motion) = &p.motion {
                let paper = [at.x - pt.x * z, at.y - pt.y * z, size.w * z, size.h * z];
                motion.update(viewport, paper, [w, h], at, p.cursor.is_some(), p.layer.as_ref());
            }
            if let Some(layer) = &mut p.layer {
                layer.place(viewport, [left, top], [w, h]);
                return changed;
            }
        }
        if !fits {
            p.rect.snap([x, y, x1 - x, y1 - y].map(|v| v as f32 * z));
        }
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
