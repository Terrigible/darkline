//! Keep the document canvas still while a large impression follows the pointer.

use super::{App, OPACITY, Pixels, Point};
use crate::split;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use wasm_bindgen::{Clamped, JsCast, closure::Closure};
use web_sys::{CanvasRenderingContext2d, CssStyleDeclaration, HtmlCanvasElement, HtmlElement, ImageData, PointerEvent};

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
        Some(Self { clip, style, viewport: [0.0; 4], size: [0.0; 2] })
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
            let _ = self.style.set_property("width", &format!("{w}px"));
            let _ = self.style.set_property("height", &format!("{h}px"));
        }
        translate(&self.style, position);
    }
}

fn translate(style: &CssStyleDeclaration, [x, y]: [f32; 2]) {
    let _ = style.set_property("transform", &format!("translate3d({x}px,{y}px,0)"));
}

// Only intercept moves that keep the same page, cursor, scroll bars and hint.
struct Region {
    origin: [f32; 2],
    bounds: [f32; 4],
    paper: [f32; 4],
    half: [f32; 2],
    style: Option<CssStyleDeclaration>,
    last: Option<[f32; 2]>,
}

impl Region {
    fn contains(&self, p: Point) -> bool {
        let [l, t, r, b] = self.bounds;
        p.x > l && p.x < r && p.y > t && p.y < b
    }

    fn place(&mut self, p: Point) {
        let Some(style) = &self.style else { return };
        let [left, top, width, height] = self.paper;
        let [hw, hh] = self.half;
        let position = [
            (p.x - hw).clamp(left, left + (width - 2.0 * hw).max(0.0)),
            (p.y - hh).clamp(top, top + (height - 2.0 * hh).max(0.0)),
        ];
        // The pointer can keep moving after the impression stops at the edge.
        if self.last != Some(position) {
            translate(style, position);
            self.last = Some(position);
        }
    }
}

pub(super) struct Motion {
    canvas: HtmlCanvasElement,
    listener: Closure<dyn FnMut(PointerEvent)>,
    region: Rc<RefCell<Option<Region>>>,
    pointer: Rc<Cell<Option<Point>>>,
}

impl Motion {
    pub(super) fn new() -> Option<Self> {
        let doc = web_sys::window()?.document()?;
        let canvas = doc.query_selector("canvas[data-rune-canvas]").ok()??.dyn_into::<HtmlCanvasElement>().ok()?;
        let region = Rc::new(RefCell::new(None::<Region>));
        let pointer = Rc::new(Cell::new(None));
        let listener = Closure::new({
            let region = region.clone();
            let pointer = pointer.clone();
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
                pointer.set(Some(at));
                e.stop_immediate_propagation();
            }
        });
        canvas.add_event_listener_with_callback_and_bool("pointermove", listener.as_ref().unchecked_ref(), true).ok()?;
        Some(Self { canvas, listener, region, pointer })
    }

    pub(super) fn pointer(&self) -> Option<Point> {
        self.pointer.get()
    }

    pub(super) fn reset(&self) {
        self.pointer.set(None);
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
            origin: [x, y], bounds, paper, half: [hw, hh], last: None,
            style: layer.map(|l| l.style.clone()),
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
