//! Sign and Stamp share a single impression under the pointer until the press places it.

use super::{sign, stamping};
use crate::app::App;
use reader_core::{Point, Size};
use rune::{El, Live, Pixels, Tx, el};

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
}

pub fn active(s: &App) -> bool {
    sign::placing(s) || stamping::placing(s)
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
            s.edit.placement.pointer = pointer;
            if !poll(s) {
                tx.live_only();
            }
        });
    }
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

/// Only a new page needs a new view. Between moves Rune updates just the live rectangle.
pub fn poll(s: &mut App) -> bool {
    if !active(s) {
        s.edit.placement.pointer = None;
    }
    let Some((tab, page, size, pt, z)) = target(s) else {
        return s.edit.placement.preview.take().is_some();
    };
    let changed = s.edit.placement.preview.as_ref().is_none_or(|p| (p.tab, p.page, p.size) != (tab, page, size));
    if changed {
        // A custom stamp can include the page number, changing both its words and its width.
        let image = if sign::placing(s) { sign::preview(s, size) } else { stamping::preview(s, page, size) };
        s.edit.placement.preview = Some(Preview { tab, page, size, image, rect: Live::new([0.0; 4]) });
    }
    if let Some(Preview { image: Some((_, dims)), rect, .. }) = &s.edit.placement.preview {
        let [x, y, x1, y1] = bounds(size, [pt.x as f64, pt.y as f64], *dims);
        rect.snap([x, y, x1 - x, y1 - y].map(|v| v as f32 * z));
    }
    changed
}

pub(super) fn overlay(s: &App, page: usize) -> Option<El> {
    let p = s.edit.placement.preview.as_ref().filter(|p| p.page == page && active(s))?;
    let (px, _) = p.image.as_ref()?;
    Some(el().key("placement-preview").absolute(0.0, 0.0).live_rect(&p.rect).pixels(px).opacity(0.6))
}
