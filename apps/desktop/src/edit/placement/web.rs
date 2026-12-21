//! Keep the document canvas still while a large impression follows the pointer.

use super::{App, OPACITY, Pixels, Point, Size, bounds};
use crate::split;
use reader_core::Rect;
use std::cell::RefCell;
use std::rc::Rc;
use wasm_bindgen::{Clamped, JsCast, closure::Closure};
use web_sys::{CanvasRenderingContext2d, CssStyleDeclaration, HtmlCanvasElement, HtmlElement, ImageData, PointerEvent};

pub(super) fn cursor_size([width, height]: [f32; 2], scale: f32) -> Option<(u32, u32, f32)> {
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

// The placement hint is 24 pt tall and inset by 12 pt.
pub(super) const HINT_ROW: f32 = 36.0;

pub(super) fn viewport(s: &App) -> [f32; 4] {
    let [mut x, mut y] = s.canvas_at;
    let [w, h] = s.viewport;
    if split::shown(s) {
        // The second pane always ends at the canvas's bottom right.
        if split::two(s) && s.split.as_ref().is_some_and(|sp| sp.focus == 1) {
            x += s.canvas[0] - w;
            y += s.canvas[1] - h;
        } else {
            y += split::HEADER;
        }
    }
    [x, y, w, h]
}

pub(super) struct Layer {
    clip: HtmlElement,
    style: CssStyleDeclaration,
    position: Option<[f32; 2]>,
}

impl Layer {
    pub(super) fn new(px: &Pixels) -> Option<Self> {
        let doc = web_sys::window()?.document()?;
        let clip = doc.create_element("div").ok()?.dyn_into::<HtmlElement>().ok()?;
        clip.set_attribute("aria-hidden", "true").ok()?;
        let canvas = doc.create_element("canvas").ok()?.dyn_into::<HtmlCanvasElement>().ok()?;
        px.with_rgba(|w, h, rgba| {
            canvas.set_width(w);
            canvas.set_height(h);
            let ctx = canvas.get_context("2d").ok()??.dyn_into::<CanvasRenderingContext2d>().ok()?;
            let image = ImageData::new_with_u8_clamped_array_and_sh(Clamped(rgba), w, h).ok()?;
            ctx.put_image_data(&image, 0.0, 0.0).ok()
        })??;
        let style = canvas.style();
        style.set_css_text(&format!("position:absolute;left:0;top:0;opacity:{OPACITY};will-change:transform"));
        clip.append_child(&canvas).ok()?;
        doc.body()?.append_child(&clip).ok()?;
        Some(Self { clip, style, position: None })
    }
}

impl Drop for Layer {
    fn drop(&mut self) {
        self.clip.remove();
    }
}

// Rune and the direct mouse listener share the same layer and page limits.
#[derive(Default)]
pub(super) struct Region {
    viewport: [f32; 4],
    paper: [f32; 4],
    size: [f32; 2],
    safe: Rect,
    pub(super) layer: Option<Layer>,
}

impl Region {
    fn place(&mut self, at: Point) {
        let Some(layer) = &mut self.layer else { return };
        let [l, t, w, h] = self.paper;
        let pt = [(at.x - l) as f64, (at.y - t) as f64];
        let [x, y, ..] = bounds(Size::new(w, h), pt, self.size.map(f64::from));
        let (x, y) = (l + x as f32, t + y as f32);
        if layer.position.replace([x, y]) != Some([x, y]) {
            let _ = layer.style.set_property("transform", &format!("translate3d({x}px,{y}px,0)"));
        }
    }

    pub(super) fn update(&mut self, viewport: [f32; 4], paper: [f32; 4], size: [f32; 2], at: Point, cursor: bool, find: bool) {
        let [x, y, w, h] = viewport;
        let [left, top, width, height] = paper;
        let [hw, hh] = size.map(|v| v * 0.5);
        let edge = crate::tab::BAR_REVEAL;
        let hint = h - HINT_ROW;
        if let Some(layer) = &self.layer {
            if layer.position.is_none() || self.viewport != viewport {
                layer.clip.style().set_css_text(&format!(
                    "position:fixed;pointer-events:none;overflow:hidden;z-index:1;left:{x}px;top:{y}px;width:{w}px;height:{h}px"
                ));
            }
            if layer.position.is_none() || self.size != size {
                let _ = layer.style.set_property("width", &format!("{}px", size[0]));
                let _ = layer.style.set_property("height", &format!("{}px", size[1]));
            }
        }
        self.viewport = viewport;
        self.size = size;
        self.paper = paper;
        // Only skip Rune while page, cursor, scroll bars and hint stay the same.
        self.safe = if find || (!cursor && self.layer.is_none()) {
            Rect::EMPTY
        } else if cursor {
            Rect::new(left.max(0.0) + hw.ceil(), top.max(0.0) + hh.ceil(),
                (left + width).min(w) - hw.ceil().max(edge), (top + height).min(hint) - hh.ceil())
        } else {
            Rect::new(left.max(0.0), top.max(0.0), (left + width).min(w - edge), (top + height).min(hint - hh))
        };
        if !self.inside(at) {
            self.safe = Rect::EMPTY;
        }
        self.place(at);
    }

    fn inside(&self, p: Point) -> bool {
        let r = self.safe;
        p.x > r.x0 && p.x < r.x1 && p.y > r.y0 && p.y < r.y1
    }
}

pub(super) struct Motion {
    canvas: HtmlCanvasElement,
    listener: Closure<dyn FnMut(PointerEvent)>,
}

impl Motion {
    pub(super) fn new(tab: u64, pointer: super::Pointer, region: Rc<RefCell<Region>>) -> Option<Self> {
        let doc = web_sys::window()?.document()?;
        let canvas = doc.query_selector("canvas[data-rune-canvas]").ok()??.dyn_into::<HtmlCanvasElement>().ok()?;
        let listener = Closure::new(move |e: PointerEvent| {
            let mut area = region.borrow_mut();
            let [x, y, ..] = area.viewport;
            let at = Point::new(e.client_x() as f32 - x, e.client_y() as f32 - y);
            if !area.inside(at) || e.buttons() != 0 || e.button() != -1 || e.pointer_type() != "mouse" {
                area.safe = Rect::EMPTY;
                return;
            }
            // The press still reaches Rune with its own coordinates.
            area.place(at);
            pointer.set(Some((tab, at)));
            e.stop_immediate_propagation();
        });
        canvas.add_event_listener_with_callback_and_bool("pointermove", listener.as_ref().unchecked_ref(), true).ok()?;
        Some(Self { canvas, listener })
    }
}

impl Drop for Motion {
    fn drop(&mut self) {
        let _ = self.canvas.remove_event_listener_with_callback_and_bool("pointermove", self.listener.as_ref().unchecked_ref(), true);
    }
}
