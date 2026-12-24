//! Connects egui's fonts to the engine: word measurement and the glyph atlas.

use crate::session::Gpu;
use eframe::egui::epaint::text::Fonts;
use eframe::egui::{Color32, Context, FontId};
use eframe::wgpu;
use std::cell::RefCell;
use layout_engine::lower::{Lowered, Shaper};
use layout_engine::render_graph::{DrawItem, Paint};
use layout_gpu::renderer::{Atlas, Glyph, upload_atlas};

/// Words are measured large and scaled down, so rounding to pixels does not affect layout.
pub const MEASURE_SCALE: f32 = 4.0;
pub const LEADING: f64 = 1.18;

/// Fonts with the definitions of the app.
pub fn app_fonts(ctx: &Context) -> Fonts {
    ctx.fonts(|fonts| Fonts::new(*fonts.options(), fonts.definitions().clone()))
}

/// Measures at one pixel per point whatever the screen has, because widths decide where lines break and
/// a document has to look the same on every screen.
pub struct EguiShaper(pub RefCell<Fonts>);

impl EguiShaper {
    /// Forgets texts that are gone.
    pub fn begin_pass(&mut self) {
        let fonts = self.0.get_mut();
        fonts.begin_pass(*fonts.options());
    }
}

impl Shaper for EguiShaper {
    fn word_width(&self, word: &str, size: f32) -> f64 {
        let font = FontId::proportional(size * MEASURE_SCALE);
        let mut fonts = self.0.borrow_mut();
        let mut fonts = fonts.with_pixels_per_point(1.0);
        let width = match word {
            " " => fonts.glyph_width(&font, ' '),
            _ => fonts.layout_no_wrap(word.into(), font, Color32::WHITE).size().x,
        };
        (width / MEASURE_SCALE) as f64
    }

    fn line_height(&self, size: f32) -> f64 {
        let font = FontId::proportional(size * MEASURE_SCALE);
        (self.0.borrow_mut().with_pixels_per_point(1.0).row_height(&font) / MEASURE_SCALE) as f64 * LEADING
    }
}

/// The glyphs of a document at one scale. Separate from the fonts of egui, which start over whenever
/// their atlas fills up.
pub struct Glyphs {
    pub fonts: Fonts,
    pub scale: f32,
    pub pixels_per_point: f32,
    pub atlas: wgpu::TextureView,
}

impl Glyphs {
    pub fn new(ctx: &Context, gpu: &Gpu, scale: f32) -> Glyphs {
        let mut fonts = app_fonts(ctx);
        let atlas = upload(gpu, &mut fonts);
        Glyphs { fonts, scale, pixels_per_point: ctx.pixels_per_point(), atlas }
    }

    pub fn is_sharp(&self, ctx: &Context, scale: f32) -> bool {
        self.scale == scale && self.pixels_per_point == ctx.pixels_per_point()
    }

    /// Call before `words`. Returns whether all earlier glyphs became invalid.
    pub fn prepare(&mut self, ctx: &Context, gpu: &Gpu, scale: f32) -> bool {
        // `begin_pass` would start over above this, without telling.
        let has_room = self.fonts.font_atlas_fill_ratio() <= 0.8;
        if self.is_sharp(ctx, scale) && has_room {
            // Forgets texts that are gone.
            self.fonts.begin_pass(*self.fonts.options());
            return false;
        }
        *self = Glyphs::new(ctx, gpu, scale);
        true
    }

    /// Rasterises the words among `items`. Returns the glyphs of every word, in world units.
    pub fn words(&mut self, items: &[DrawItem], lowered: &Lowered) -> Vec<Vec<Glyph>> {
        let scale = self.scale;
        let mut fonts = self.fonts.with_pixels_per_point(self.pixels_per_point);
        let mut words = vec![vec![]; lowered.words.len()];
        for item in items {
            let Paint::Word { word, size, .. } = item.paint else { continue };
            let font = FontId::proportional(size * scale);
            let lead = fonts.row_height(&font) * (LEADING as f32 - 1.0) * 0.5;
            let galley = fonts.layout_no_wrap(lowered.words[word].text.clone(), font, Color32::WHITE);
            for row in &galley.rows {
                for glyph in row.row.glyphs.iter().filter(|glyph| !glyph.uv_rect.is_nothing()) {
                    let origin = row.pos + glyph.pos.to_vec2() + glyph.uv_rect.offset;
                    let (min, max) = (glyph.uv_rect.min, glyph.uv_rect.max);
                    words[word].push(Glyph {
                        offset: [origin.x / scale, (origin.y + lead) / scale],
                        size: [glyph.uv_rect.size.x / scale, glyph.uv_rect.size.y / scale],
                        uv: [min[0], min[1], max[0], max[1]].map(f32::from),
                    });
                }
            }
        }
        words
    }

    /// Uploads the atlas if glyphs were added to it.
    pub fn refresh(&mut self, gpu: &Gpu) {
        if self.fonts.font_image_delta().is_some() {
            self.atlas = upload(gpu, &mut self.fonts);
        }
    }
}

pub fn upload(gpu: &Gpu, fonts: &mut Fonts) -> wgpu::TextureView {
    // The whole image is uploaded, so nothing is left to be reported as changed.
    fonts.font_image_delta();
    let image = fonts.image();
    let coverage = image.pixels.iter().map(|pixel| pixel.a()).collect();
    upload_atlas(&gpu.device, &gpu.queue, &Atlas { size: image.size.map(|side| side as u32), coverage })
}
