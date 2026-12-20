//! Keep the document canvas still while a large impression follows the pointer.

use super::{App, OPACITY, Pixels, Point, Size, bounds};
use crate::split;
use std::cell::{Cell, RefCell};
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
    transform: Rc<Transform>,
    viewport: [f32; 4],
    size: [f32; 2],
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
        let transform = Rc::new(Transform { style, position: Cell::new(None) });
        Some(Self { clip, transform, viewport: [0.0; 4], size: [0.0; 2] })
    }

    pub(super) fn place(&mut self, viewport: [f32; 4], position: [f32; 2], size: [f32; 2]) {
        if self.viewport != viewport {
            self.viewport = viewport;
            let [x, y, w, h] = viewport;
            self.clip.style().set_css_text(&format!(
                "position:fixed;pointer-events:none;overflow:hidden;z-index:1;left:{x}px;top:{y}px;width:{w}px;height:{h}px"
            ));
        }
        if self.size != size {
            self.size = size;
            let [w, h] = size;
            let _ = self.transform.style.set_property("width", &format!("{w}px"));
            let _ = self.transform.style.set_property("height", &format!("{h}px"));
        }
        self.transform.place(position);
    }
}

struct Transform {
    style: CssStyleDeclaration,
    position: Cell<Option<[f32; 2]>>,
}

impl Transform {
    fn place(&self, [x, y]: [f32; 2]) {
        // Both paths can reach the same clamped position at the paper edge.
        if self.position.replace(Some([x, y])) != Some([x, y]) {
            let _ = self.style.set_property("transform", &format!("translate3d({x}px,{y}px,0)"));
        }
    }
}

// Only intercept moves that keep the same page, cursor, scroll bars and hint.
struct Region {
    origin: [f32; 2],
    bounds: [f32; 4],
    paper: [f32; 4],
    size: [f64; 2],
    transform: Option<Rc<Transform>>,
}

impl Region {
    fn contains(&self, p: Point) -> bool {
        let [l, t, r, b] = self.bounds;
        p.x > l && p.x < r && p.y > t && p.y < b
    }

    fn place(&self, p: Point) {
        let Some(transform) = &self.transform else { return };
        let [left, top, width, height] = self.paper;
        let pt = [(p.x - left) as f64, (p.y - top) as f64];
        let [x, y, ..] = bounds(Size::new(width, height), pt, self.size);
        transform.place([left + x as f32, top + y as f32]);
    }
}

pub(super) type DirectPointer = Rc<Cell<Option<(u64, Point)>>>;

pub(super) struct Motion {
    canvas: HtmlCanvasElement,
    listener: Closure<dyn FnMut(PointerEvent)>,
    region: Rc<RefCell<Option<Region>>>,
}

impl Motion {
    pub(super) fn new(tab: u64, pointer: DirectPointer) -> Option<Self> {
        let doc = web_sys::window()?.document()?;
        let canvas = doc.query_selector("canvas[data-rune-canvas]").ok()??.dyn_into::<HtmlCanvasElement>().ok()?;
        let region = Rc::new(RefCell::new(None::<Region>));
        let listener = Closure::new({
            let region = region.clone();
            move |e: PointerEvent| {
                let mut current = region.borrow_mut();
                let Some(area) = current.as_mut() else { return };
                let at = Point::new(e.client_x() as f32 - area.origin[0], e.client_y() as f32 - area.origin[1]);
                if !area.contains(at) || e.buttons() != 0 || e.button() != -1 || e.pointer_type() != "mouse" {
                    *current = None;
                    return;
                }
                // Rune receives the press with its own coordinates. Let it handle
                // all button, drag, pen, touch, wheel and keyboard events normally.
                area.place(at);
                pointer.set(Some((tab, at)));
                e.stop_immediate_propagation();
            }
        });
        canvas.add_event_listener_with_callback_and_bool("pointermove", listener.as_ref().unchecked_ref(), true).ok()?;
        Some(Self { canvas, listener, region })
    }

    pub(super) fn update(&self, viewport: [f32; 4], paper: [f32; 4], size: [f32; 2], at: Point, has_cursor: bool, layer: Option<&Layer>) {
        let [x, y, w, h] = viewport;
        let [left, top, width, height] = paper;
        let [hw, hh] = size.map(|v| v * 0.5);
        let edge = crate::tab::BAR_REVEAL;
        let hint = h - super::HINT_ROW;
        let bounds = if has_cursor {
            // Rune switches between the cursor and the layer at the paper edge.
            [
                left.max(0.0) + hw.ceil(), top.max(0.0) + hh.ceil(),
                (left + width).min(w) - hw.ceil().max(edge),
                (top + height).min(hint) - hh.ceil(),
            ]
        } else {
            // A large preview stays on its layer all the way to the edge.
            [left.max(0.0), top.max(0.0), (left + width).min(w - edge), (top + height).min(hint - hh)]
        };
        let area = Region {
            origin: [x, y], bounds, paper, size: size.map(f64::from),
            transform: layer.map(|l| l.transform.clone()),
        };
        *self.region.borrow_mut() = ((has_cursor || layer.is_some()) && area.contains(at)).then_some(area);
    }
}

impl Drop for Motion {
    fn drop(&mut self) {
        let _ = self.canvas.remove_event_listener_with_callback_and_bool("pointermove", self.listener.as_ref().unchecked_ref(), true);
    }
}

impl Drop for Layer {
    fn drop(&mut self) {
        self.clip.remove();
    }
}
