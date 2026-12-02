use super::{exporter::ExportError, html::color_to_rgb};
use crate::{
    config::ExportFontsConfig,
    markdown::text_style::{Color, TextAttribute, TextStyle},
    render::properties::WindowSize,
    terminal::{
        image::printer::TerminalImage,
        virt::{StyledChar, TerminalGrid},
    },
};
use ab_glyph::{Font, FontArc, PxScale, ScaleFont, point};
use image::{Rgb, RgbImage, imageops::FilterType};
use std::{
    fs,
    path::{Path, PathBuf},
};

const REGULAR_FONT: &[u8] = include_bytes!("../../fonts/jetbrains-mono/JetBrainsMonoNL-Regular.ttf");
const BOLD_FONT: &[u8] = include_bytes!("../../fonts/jetbrains-mono/JetBrainsMonoNL-Bold.ttf");
const ITALIC_FONT: &[u8] = include_bytes!("../../fonts/jetbrains-mono/JetBrainsMonoNL-Italic.ttf");
const BOLD_ITALIC_FONT: &[u8] = include_bytes!("../../fonts/jetbrains-mono/JetBrainsMonoNL-BoldItalic.ttf");

// The color used when neither the grid nor a cell specify one.
const DEFAULT_BACKGROUND: Rgb<u8> = Rgb([0, 0, 0]);
const DEFAULT_FOREGROUND: Rgb<u8> = Rgb([255, 255, 255]);

// How much smaller superscript text is compared to regular text.
const SUPERSCRIPT_SCALE: f32 = 0.6;

/// The fonts used to rasterize slides.
pub(crate) struct SlideFonts {
    regular: FontArc,
    bold: FontArc,
    italic: FontArc,
    bold_italic: FontArc,
}

impl SlideFonts {
    /// Use the fonts bundled in the binary.
    pub(crate) fn bundled() -> Self {
        let load = |data| FontArc::try_from_slice(data).expect("bundled font is invalid");
        Self {
            regular: load(REGULAR_FONT),
            bold: load(BOLD_FONT),
            italic: load(ITALIC_FONT),
            bold_italic: load(BOLD_ITALIC_FONT),
        }
    }

    /// Load the fonts in the given config.
    ///
    /// Any variants not specified fall back to the "normal" one.
    pub(crate) fn load(config: &ExportFontsConfig) -> Result<Self, ExportError> {
        let regular = Self::load_font(&config.normal)?;
        let load_variant = |path: &Option<PathBuf>| match path {
            Some(path) => Self::load_font(path),
            None => Ok(regular.clone()),
        };
        Ok(Self {
            bold: load_variant(&config.bold)?,
            italic: load_variant(&config.italic)?,
            bold_italic: load_variant(&config.bold_italic)?,
            regular,
        })
    }

    fn load_font(path: &Path) -> Result<FontArc, ExportError> {
        let data = fs::read(path)?;
        FontArc::try_from_vec(data).map_err(|_| ExportError::InvalidFont(path.into()))
    }

    fn select(&self, style: &TextStyle) -> &FontArc {
        match (style.is_bold(), style.is_italics()) {
            (false, false) => &self.regular,
            (true, false) => &self.bold,
            (false, true) => &self.italic,
            (true, true) => &self.bold_italic,
        }
    }
}

/// Turns the contents of a virtual terminal into an image.
pub(crate) struct SlideRasterizer {
    fonts: SlideFonts,
    width: u32,
    height: u32,
    cell_width: f32,
    cell_height: f32,
    font_scale: PxScale,
}

impl SlideRasterizer {
    /// Construct a rasterizer that outputs images using the pixel size in the given dimensions.
    pub(crate) fn new(fonts: SlideFonts, dimensions: WindowSize) -> Self {
        let width = dimensions.width as u32;
        let height = dimensions.height as u32;
        let cell_width = width as f32 / dimensions.columns as f32;
        let cell_height = height as f32 / dimensions.rows as f32;
        let font_scale = Self::fit_font_scale(&fonts.regular, cell_width, cell_height);
        Self { fonts, width, height, cell_width, cell_height, font_scale }
    }

    /// Rasterize a terminal grid into an image.
    pub(crate) fn rasterize(&self, grid: &TerminalGrid) -> Result<RgbImage, ExportError> {
        let background = grid.background_color.as_ref().map(Self::color).unwrap_or(DEFAULT_BACKGROUND);
        let mut canvas = RgbImage::from_pixel(self.width, self.height, background);
        for (row, cells) in grid.rows.iter().enumerate() {
            for (column, cell) in Self::iter_cells(cells) {
                if let Some(color) = &cell.style.colors.background {
                    let size = cell.style.size.max(1) as f32;
                    let (x, y) = self.cell_position(row, column);
                    Self::fill(&mut canvas, x, y, self.cell_width * size, self.cell_height * size, Self::color(color));
                }
            }
        }
        for (row, cells) in grid.rows.iter().enumerate() {
            for (column, cell) in Self::iter_cells(cells) {
                self.draw_cell(&mut canvas, row, column, cell);
            }
        }
        for (&(row, column), image) in &grid.images {
            let TerminalImage::Raw(raw_image) = image.image.image() else {
                continue;
            };
            let decoded = image::load_from_memory(raw_image.contents())?.to_rgba8();
            let width = (image.width_columns as f32 * self.cell_width).round() as u32;
            let height = (decoded.height() as f32 * width as f32 / decoded.width() as f32).round() as u32;
            if width == 0 || height == 0 {
                continue;
            }
            let resized = image::imageops::resize(&decoded, width, height, FilterType::Triangle);
            let (x, y) = self.cell_position(row as usize, column as usize);
            Self::overlay(&mut canvas, &resized, x.round() as i64, y.round() as i64);
        }
        Ok(canvas)
    }

    // Wide characters take up `size` columns, so skip the cells they cover.
    fn iter_cells(cells: &[StyledChar]) -> impl Iterator<Item = (usize, &StyledChar)> {
        let mut column = 0;
        std::iter::from_fn(move || {
            let cell = cells.get(column)?;
            let current = column;
            column += cell.style.size.max(1) as usize;
            Some((current, cell))
        })
    }

    fn draw_cell(&self, canvas: &mut RgbImage, row: usize, column: usize, cell: &StyledChar) {
        let style = &cell.style;
        let color = style.colors.foreground.as_ref().map(Self::color).unwrap_or(DEFAULT_FOREGROUND);
        let size = style.size.max(1) as f32;
        let (x, y) = self.cell_position(row, column);
        let (box_width, box_height) = (self.cell_width * size, self.cell_height * size);

        let mut scale = PxScale::from(self.font_scale.y * size);
        let mut baseline_offset = 0.0;
        let mut strikethrough = false;
        let mut underlined = false;
        for attribute in style.iter_attributes() {
            match attribute {
                TextAttribute::Superscript => {
                    scale = PxScale::from(scale.y * SUPERSCRIPT_SCALE);
                    baseline_offset = -box_height * (1.0 - SUPERSCRIPT_SCALE) / 2.0;
                }
                TextAttribute::Strikethrough => strikethrough = true,
                TextAttribute::Underlined => underlined = true,
                _ => (),
            }
        }
        // Box drawing and block characters need to touch their neighbors so lines and borders are continuous.
        if Self::fills_cell(cell.character) {
            let font = self.fonts.select(style);
            let advance = font.h_advance_unscaled(font.glyph_id(cell.character));
            scale = PxScale { x: box_width * font.height_unscaled() / advance, y: box_height };
        }

        if cell.character != ' ' {
            let font = self.fonts.select(style);
            let scaled_font = font.as_scaled(scale);
            let glyph_id = font.glyph_id(cell.character);
            let glyph_height = scaled_font.ascent() - scaled_font.descent();
            let glyph_x = x + (box_width - scaled_font.h_advance(glyph_id)) / 2.0;
            let baseline = y + (box_height - glyph_height) / 2.0 + scaled_font.ascent() + baseline_offset;
            let glyph = glyph_id.with_scale_and_position(scale, point(glyph_x, baseline));
            if let Some(outline) = font.outline_glyph(glyph) {
                let bounds = outline.px_bounds();
                outline.draw(|glyph_x, glyph_y, coverage| {
                    let x = bounds.min.x as i64 + glyph_x as i64;
                    let y = bounds.min.y as i64 + glyph_y as i64;
                    Self::blend(canvas, x, y, color, coverage);
                });
            }
        }

        let thickness = (box_height / 16.0).max(1.0);
        if underlined {
            Self::fill(canvas, x, y + box_height * 0.9 - thickness, box_width, thickness, color);
        }
        if strikethrough {
            Self::fill(canvas, x, y + (box_height - thickness) / 2.0, box_width, thickness, color);
        }
    }

    fn fills_cell(c: char) -> bool {
        matches!(c, '\u{2500}'..='\u{259f}')
    }

    // Find the largest font scale where a glyph fits within a cell.
    fn fit_font_scale(font: &FontArc, cell_width: f32, cell_height: f32) -> PxScale {
        let advance = font.h_advance_unscaled(font.glyph_id('M'));
        let height = font.height_unscaled();
        let width_scale = cell_width * height / advance;
        PxScale::from(width_scale.min(cell_height))
    }

    fn cell_position(&self, row: usize, column: usize) -> (f32, f32) {
        (column as f32 * self.cell_width, row as f32 * self.cell_height)
    }

    fn color(color: &Color) -> Rgb<u8> {
        let (r, g, b) = color_to_rgb(color);
        Rgb([r, g, b])
    }

    fn fill(canvas: &mut RgbImage, x: f32, y: f32, width: f32, height: f32, color: Rgb<u8>) {
        let (start_x, end_x) = (x.round() as u32, ((x + width).round() as u32).min(canvas.width()));
        let (start_y, end_y) = (y.round() as u32, ((y + height).round() as u32).min(canvas.height()));
        for y in start_y..end_y {
            for x in start_x..end_x {
                canvas.put_pixel(x, y, color);
            }
        }
    }

    fn overlay(canvas: &mut RgbImage, image: &image::RgbaImage, x: i64, y: i64) {
        for (image_x, image_y, pixel) in image.enumerate_pixels() {
            let [r, g, b, a] = pixel.0;
            Self::blend(canvas, x + image_x as i64, y + image_y as i64, Rgb([r, g, b]), a as f32 / 255.0);
        }
    }

    fn blend(canvas: &mut RgbImage, x: i64, y: i64, color: Rgb<u8>, alpha: f32) {
        if x < 0 || y < 0 || x >= canvas.width() as i64 || y >= canvas.height() as i64 {
            return;
        }
        let alpha = alpha.clamp(0.0, 1.0);
        let pixel = canvas.get_pixel_mut(x as u32, y as u32);
        for (current, new) in pixel.0.iter_mut().zip(color.0) {
            *current = (*current as f32 * (1.0 - alpha) + new as f32 * alpha).round() as u8;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::markdown::text_style::Colors;
    use std::collections::HashMap;

    fn make_grid(rows: Vec<Vec<StyledChar>>, background_color: Option<Color>) -> TerminalGrid {
        TerminalGrid { rows, background_color, images: HashMap::new() }
    }

    fn rasterizer(rows: u16, columns: u16) -> SlideRasterizer {
        let dimensions = WindowSize { rows, columns, width: columns * 10, height: rows * 20 };
        SlideRasterizer::new(SlideFonts::bundled(), dimensions)
    }

    #[test]
    fn background_color() {
        let grid = make_grid(vec![vec![StyledChar::default(); 2]; 2], Some(Color::new(1, 2, 3)));
        let image = rasterizer(2, 2).rasterize(&grid).unwrap();
        assert_eq!(image.dimensions(), (20, 40));
        assert!(image.pixels().all(|pixel| pixel == &Rgb([1, 2, 3])));
    }

    #[test]
    fn cell_background_color() {
        let style = TextStyle::colored(Colors { background: Some(Color::new(9, 9, 9)), foreground: None });
        let row = vec![StyledChar::new(' ', style), StyledChar::default()];
        let grid = make_grid(vec![row], Some(Color::Black));
        let image = rasterizer(1, 2).rasterize(&grid).unwrap();
        assert_eq!(image.get_pixel(5, 10), &Rgb([9, 9, 9]));
        assert_eq!(image.get_pixel(15, 10), &Rgb([0, 0, 0]));
    }

    #[test]
    fn text_is_drawn_within_its_cell() {
        let style = TextStyle::colored(Colors { background: None, foreground: Some(Color::White) });
        let row = vec![StyledChar::new('#', style), StyledChar::default()];
        let grid = make_grid(vec![row], Some(Color::Black));
        let image = rasterizer(1, 2).rasterize(&grid).unwrap();
        let lit = |range: std::ops::Range<u32>| {
            range.flat_map(|x| (0..20).map(move |y| (x, y))).any(|(x, y)| image.get_pixel(x, y) != &Rgb([0, 0, 0]))
        };
        assert!(lit(0..10));
        assert!(!lit(10..20));
    }

    #[test]
    fn box_drawing_fills_cell() {
        let style = TextStyle::colored(Colors { background: None, foreground: Some(Color::White) });
        let grid = make_grid(vec![vec![StyledChar::new('│', style)]], Some(Color::Black));
        let image = rasterizer(1, 1).rasterize(&grid).unwrap();
        let lit_row = |y| (0..10).any(|x| image.get_pixel(x, y) != &Rgb([0, 0, 0]));
        assert!(lit_row(0));
        assert!(lit_row(19));
    }

    #[test]
    fn font_fits_cell() {
        let scale = SlideRasterizer::fit_font_scale(&SlideFonts::bundled().regular, 10.0, 20.0);
        let font = SlideFonts::bundled().regular;
        let scaled = font.as_scaled(scale);
        assert!(scaled.h_advance(font.glyph_id('M')) <= 10.0);
        assert!(scaled.ascent() - scaled.descent() <= 20.0);
    }
}
