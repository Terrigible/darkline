//! Keep the document canvas still while a large impression follows the pointer.

use super::{App, OPACITY, Pixels};
use crate::split;
use wasm_bindgen::{Clamped, JsCast};
use web_sys::{CanvasRenderingContext2d, CssStyleDeclaration, HtmlCanvasElement, HtmlElement, ImageData};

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
    style: CssStyleDeclaration,
    viewport: [f32; 4],
    size: [f32; 2],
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
        Some(Self { clip, style, viewport: [0.0; 4], size: [0.0; 2], position: None })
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
        if self.position != Some(position) {
            self.position = Some(position);
            let [x, y] = position;
            let _ = self.style.set_property("transform", &format!("translate3d({x}px,{y}px,0)"));
        }
    }
}

impl Drop for Layer {
    fn drop(&mut self) {
        self.clip.remove();
    }
}
