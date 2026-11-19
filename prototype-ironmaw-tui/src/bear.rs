//! PROTOTYPE: rasterise the bear SVG and draw it with ratatui-image.
//! Question A: kitty graphics vs half-blocks vs no image (text mark).

use image::{DynamicImage, RgbaImage};
use ratatui::{Frame, layout::Rect};
use ratatui_image::{
    Resize, StatefulImage,
    picker::{Picker, ProtocolType},
    protocol::StatefulProtocol,
};
use resvg::{tiny_skia, usvg};

/// Raster edge in pixels; ratatui-image downsamples to the cell area.
const RASTER_EDGE_PX: u32 = 768;

// Verdict: the main bear everywhere; the emblem is dropped.
pub const SOURCES: [(&str, &str); 1] = [(
    "bear",
    "../appearance/images/sveinbjorn-bear-transparent.svg",
)];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Renderer {
    /// Whatever the terminal answered to the capability query (kitty here).
    Detected,
    Halfblocks,
    TextMark,
}

impl Renderer {
    pub fn next(self) -> Self {
        match self {
            Self::Detected => Self::Halfblocks,
            Self::Halfblocks => Self::TextMark,
            Self::TextMark => Self::Detected,
        }
    }
}

/// Rasterise an SVG onto an opaque background so no protocol has to handle alpha.
pub fn rasterise(svg_path: &str, bg: (u8, u8, u8)) -> Result<DynamicImage, String> {
    let manifest = env!("CARGO_MANIFEST_DIR");
    let path = format!("{manifest}/../{svg_path}");
    let data = std::fs::read(&path).map_err(|e| format!("{path}: {e}"))?;
    let tree = usvg::Tree::from_data(&data, &usvg::Options::default())
        .map_err(|e| format!("{path}: {e}"))?;
    let size = tree.size();
    let scale = RASTER_EDGE_PX as f32 / size.width().max(size.height());
    let (w, h) = (
        (size.width() * scale).ceil() as u32,
        (size.height() * scale).ceil() as u32,
    );
    let mut pixmap = tiny_skia::Pixmap::new(w, h).ok_or("zero-size raster")?;
    pixmap.fill(tiny_skia::Color::from_rgba8(bg.0, bg.1, bg.2, 255));
    resvg::render(
        &tree,
        tiny_skia::Transform::from_scale(scale, scale),
        &mut pixmap.as_mut(),
    );
    let rgba: Vec<u8> = pixmap
        .pixels()
        .iter()
        .flat_map(|p| {
            let c = p.demultiply();
            [c.red(), c.green(), c.blue(), c.alpha()]
        })
        .collect();
    RgbaImage::from_raw(w, h, rgba)
        .map(DynamicImage::ImageRgba8)
        .ok_or_else(|| "raster buffer size mismatch".to_string())
}

/// One protocol state per (renderer, source, background) so switching is instant.
pub struct BearArt {
    detected: Picker,
    halfblocks: Picker,
    cache: Vec<((&'static str, Renderer, usize, (u8, u8, u8)), StatefulProtocol)>,
    pub detected_name: String,
}

impl BearArt {
    pub fn new(detected: Picker) -> Self {
        let mut halfblocks = detected.clone();
        halfblocks.set_protocol_type(ProtocolType::Halfblocks);
        let detected_name = format!("{:?}", detected.protocol_type()).to_lowercase();
        Self {
            detected,
            halfblocks,
            cache: Vec::new(),
            detected_name,
        }
    }

    /// Draws the bear; returns false when the caller should draw the text mark instead.
    pub fn draw(
        &mut self,
        frame: &mut Frame,
        slot: &'static str,
        area: Rect,
        renderer: Renderer,
        source: usize,
        bg: (u8, u8, u8),
    ) -> Result<bool, String> {
        let picker = match renderer {
            Renderer::Detected => &self.detected,
            Renderer::Halfblocks => &self.halfblocks,
            Renderer::TextMark => return Ok(false),
        };
        // One protocol state per placement: a resize state is tied to one area.
        let key = (slot, renderer, source, bg);
        let idx = match self.cache.iter().position(|(k, _)| *k == key) {
            Some(i) => i,
            None => {
                let img = rasterise(SOURCES[source].1, bg)?;
                self.cache.push((key, picker.new_resize_protocol(img)));
                self.cache.len() - 1
            }
        };
        let widget = StatefulImage::default().resize(Resize::Fit(None));
        frame.render_stateful_widget(widget, area, &mut self.cache[idx].1);
        Ok(true)
    }
}
