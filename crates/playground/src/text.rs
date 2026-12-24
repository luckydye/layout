//! Connects egui's fonts to the engine: word measurement and the glyph atlas.

use eframe::egui::{Color32, Context, FontId};
use layout_engine::lower::{Lowered, Shaper};
use layout_engine::render_graph::{DrawItem, Paint};
use layout_gpu::renderer::{Atlas, Glyph};

/// Words are measured large and scaled down, so rounding to pixels does not affect layout.
pub const MEASURE_SCALE: f32 = 4.0;
pub const LEADING: f64 = 1.18;

pub struct EguiShaper<'a>(pub &'a Context);

impl Shaper for EguiShaper<'_> {
    fn word_width(&self, word: &str, size: f32) -> f64 {
        let font = FontId::proportional(size * MEASURE_SCALE);
        let width = self.0.fonts_mut(|fonts| match word {
            " " => fonts.glyph_width(&font, ' '),
            _ => fonts.layout_no_wrap(word.into(), font, Color32::WHITE).size().x,
        });
        (width / MEASURE_SCALE) as f64
    }

    fn line_height(&self, size: f32) -> f64 {
        let font = FontId::proportional(size * MEASURE_SCALE);
        self.0.fonts_mut(|fonts| fonts.row_height(&font) / MEASURE_SCALE) as f64 * LEADING
    }
}

/// Rasterises every word at `scale` and returns glyphs per word, in world units, with their atlas.
pub fn glyphs(ctx: &Context, items: &[DrawItem], lowered: &Lowered, scale: f32) -> (Vec<Vec<Glyph>>, Atlas) {
    let mut words = vec![vec![]; lowered.words.len()];
    ctx.fonts_mut(|fonts| {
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
        let image = fonts.image();
        let [width, height] = image.size;
        for glyph in words.iter_mut().flatten() {
            let [left, top, right, bottom] = glyph.uv;
            glyph.uv = [left / width as f32, top / height as f32, right / width as f32, bottom / height as f32];
        }
        let coverage = image.pixels.iter().map(|pixel| pixel.a()).collect();
        (words, Atlas { size: [width as u32, height as u32], coverage })
    })
}
