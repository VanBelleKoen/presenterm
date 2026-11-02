use super::{
    exporter::{ExportError, OutputDirectory},
    html::{FontSize, color_to_html},
};
use crate::{
    config::ExportFontsConfig,
    export::html::HtmlText,
    markdown::text_style::TextStyle,
    presentation::Slide,
    render::{engine::RenderEngine, properties::WindowSize},
    terminal::{
        image::printer::TerminalImage,
        virt::{TerminalGrid, VirtualTerminal},
    },
    tools::ThirdPartyTools,
};
use lopdf::{Dictionary, Document, Object, StringFormat};
use std::{
    fs, io,
    path::{Path, PathBuf},
};

const FONT_NAME: &str = "presenterm-font";

// A magical multiplier that converts a font size in pixels to a font width.
//
// There's probably something somewhere that specifies what the relationship
// really is but I found this by trial and error an I'm okay with that.
const FONT_SIZE_WIDTH: f64 = 0.605;

const FONT_SIZE: u16 = 10;
const LINE_HEIGHT: u16 = 12;

struct HtmlSlide {
    rows: Vec<String>,
    background_color: Option<String>,
}

impl HtmlSlide {
    fn new(grid: TerminalGrid) -> Result<Self, ExportError> {
        let mut rows = Vec::new();
        rows.push(String::from("<div class=\"container\">"));
        for (y, row) in grid.rows.into_iter().enumerate() {
            let mut finalized_row = "<div class=\"content-line\"><pre>".to_string();
            let mut current_style = row.first().map(|c| c.style).unwrap_or_default();
            let mut current_string = String::new();
            let mut x = 0;
            while x < row.len() {
                let c = row[x];
                if c.style != current_style {
                    finalized_row.push_str(&Self::finalize_string(&current_string, &current_style));
                    current_string = String::new();
                    current_style = c.style;
                }
                match c.character {
                    '<' => current_string.push_str("&lt;"),
                    '>' => current_string.push_str("&gt;"),
                    other => current_string.push(other),
                }
                if let Some(image) = grid.images.get(&(y as u16, x as u16)) {
                    let TerminalImage::Raw(raw_image) = image.image.image() else { panic!("not in raw image mode") };
                    let image_contents = raw_image.to_inline_html();
                    let width_pixels = (image.width_columns as f64 * FONT_SIZE as f64 * FONT_SIZE_WIDTH).ceil();
                    let image_tag = format!(
                        "<img width=\"{width_pixels}\" src=\"{image_contents}\" style=\"position: absolute\" />"
                    );
                    current_string.push_str(&image_tag);
                }
                x += c.style.size as usize;
            }
            if !current_string.is_empty() {
                finalized_row.push_str(&Self::finalize_string(&current_string, &current_style));
            }
            finalized_row.push_str("</pre></div>");
            rows.push(finalized_row);
        }
        rows.push(String::from("</div>"));

        Ok(HtmlSlide { rows, background_color: grid.background_color.as_ref().map(color_to_html) })
    }

    fn finalize_string(s: &str, style: &TextStyle) -> String {
        HtmlText::new(s, style, FontSize::Pixels(FONT_SIZE)).to_string()
    }
}

pub(crate) struct ContentManager {
    output_directory: OutputDirectory,
}

impl ContentManager {
    pub(crate) fn new(output_directory: OutputDirectory) -> Self {
        Self { output_directory }
    }

    fn persist_file(&self, name: &str, data: &[u8]) -> io::Result<PathBuf> {
        let path = self.output_directory.path().join(name);
        fs::write(&path, data)?;
        Ok(path)
    }
}

#[derive(Clone, Copy)]
pub(crate) enum OutputFormat {
    Pdf,
    Html,
}

pub(crate) struct ExportRenderer {
    content_manager: ContentManager,
    output_format: OutputFormat,
    dimensions: WindowSize,
    html_body: String,
    background_color: Option<String>,
    speaker_notes: Vec<Option<String>>,
}

impl ExportRenderer {
    pub(crate) fn new(dimensions: WindowSize, output_directory: OutputDirectory, output_type: OutputFormat) -> Self {
        let image_manager = ContentManager::new(output_directory);
        Self {
            content_manager: image_manager,
            dimensions,
            html_body: "".to_string(),
            background_color: None,
            speaker_notes: Vec::new(),
            output_format: output_type,
        }
    }

    pub(crate) fn process_slide(&mut self, slide: Slide) -> Result<(), ExportError> {
        let notes = slide.speaker_notes().join("\n\n");
        self.speaker_notes.push((!notes.is_empty()).then_some(notes));

        let mut terminal = VirtualTerminal::new(self.dimensions, Default::default());
        let engine = RenderEngine::new(&mut terminal, self.dimensions, Default::default());
        engine.render(slide.iter_operations())?;

        let grid = terminal.into_contents();
        let slide = HtmlSlide::new(grid)?;
        if self.background_color.is_none() {
            self.background_color.clone_from(&slide.background_color);
        }
        for row in slide.rows {
            self.html_body.push_str(&row);
            self.html_body.push('\n');
        }
        Ok(())
    }

    pub(crate) fn generate(self, output_path: &Path, fonts: &Option<ExportFontsConfig>) -> Result<(), ExportError> {
        let html_body = &self.html_body;
        let script = include_str!("script.js");
        let width = (self.dimensions.columns as f64 * FONT_SIZE as f64 * FONT_SIZE_WIDTH).ceil();
        let height = self.dimensions.rows * LINE_HEIGHT;
        let background_color = self.background_color.unwrap_or_else(|| "black".into());
        let container = match self.output_format {
            OutputFormat::Pdf => String::from("display: contents;"),
            OutputFormat::Html => String::from(
                "
                    width: 100%;
                    height: 100%;
                    display: flex;
                    flex-direction: column;
                    align-items: center;
                ",
            ),
        };
        let FontConfig { font_face, font_family } = fonts.as_ref().map(Self::font_configs).unwrap_or_default();
        let css = format!(
            r"
        pre {{
            margin: 0;
            padding: 0;
            {font_family}
        }}

        span {{
            display: inline-block;
        }}

        {font_face} 

        html {{
            overflow: hidden;
            background-color: {background_color};
        }}

        body {{
            margin: 0;
            font-size: {FONT_SIZE}px;
            line-height: {LINE_HEIGHT}px;
            width: {width}px;
            height: {height}px;
            transform-origin: top left;
            background-color: {background_color};
        }}

        .container {{
            {container}
        }}

        .content-line {{
            line-height: {LINE_HEIGHT}px; 
            height: {LINE_HEIGHT}px;
            margin: 0px;
            width: {width}px;
        }}

        .hidden {{
            display: none;
        }}

        @page {{
            margin: 0;
            height: {height}px;
            width: {width}px;
        }}"
        );
        let html_script = match self.output_format {
            OutputFormat::Pdf => String::new(),
            OutputFormat::Html => {
                format!(
                    "
<script>
let originalWidth = {width};
let originalHeight = {height};
{script}
</script>"
                )
            }
        };
        let style = match self.output_format {
            OutputFormat::Pdf => String::new(),
            OutputFormat::Html => format!(
                "
<head>
<meta charset=\"UTF-8\">
<meta name=\"viewport\" content=\"width=device-width, initial-scale=1.0\">
<style>
{css}
</style>
</head>
                "
            ),
        };
        let html = format!(
            r"
<html>
{style}
<body>
{html_body}
{html_script}
</body>
</html>"
        );

        let html_path = self.content_manager.persist_file("index.html", html.as_bytes())?;
        let css_path = self.content_manager.persist_file("styles.css", css.as_bytes())?;

        match self.output_format {
            OutputFormat::Pdf => {
                ThirdPartyTools::weasyprint(&[
                    "-s",
                    css_path.to_string_lossy().as_ref(),
                    "--presentational-hints",
                    "-e",
                    "utf8",
                    html_path.to_string_lossy().as_ref(),
                    output_path.to_string_lossy().as_ref(),
                ])
                .run()?;
                Self::add_speaker_note_annotations(output_path, &self.speaker_notes, self.dimensions)?;
            }
            OutputFormat::Html => {
                fs::write(output_path, html.as_bytes())?;
            }
        }

        Ok(())
    }

    fn add_speaker_note_annotations(
        output_path: &Path,
        speaker_notes: &[Option<String>],
        dimensions: WindowSize,
    ) -> Result<(), ExportError> {
        let mut document = Document::load(output_path)?;
        let pages = document.get_pages();
        if pages.len() != speaker_notes.len() {
            return Err(ExportError::PdfPageCount { slides: speaker_notes.len(), pages: pages.len() });
        }

        let width = (dimensions.columns as f64 * FONT_SIZE as f64 * FONT_SIZE_WIDTH).ceil() * 0.75;
        let height = dimensions.rows as f64 * LINE_HEIGHT as f64 * 0.75;
        for (slide_index, (page_id, notes)) in pages.into_values().zip(speaker_notes).enumerate() {
            let Some(notes) = notes else {
                continue;
            };
            let annotation = Dictionary::from_iter([
                ("Type", Object::Name(b"Annot".to_vec())),
                ("Subtype", Object::Name(b"Text".to_vec())),
                (
                    "Rect",
                    Object::Array(vec![
                        Object::Real((width - 30.0) as f32),
                        Object::Real((height - 30.0) as f32),
                        Object::Real((width - 10.0) as f32),
                        Object::Real((height - 10.0) as f32),
                    ]),
                ),
                ("Contents", Self::pdf_text(notes)),
                ("T", Self::pdf_text("presenterm")),
                ("Name", Object::Name(b"Comment".to_vec())),
                ("C", Object::Array(vec![Object::Real(1.0), Object::Real(0.9), Object::Real(0.2)])),
                ("F", Object::Integer(4)),
                ("P", Object::Reference(page_id)),
                ("NM", Self::pdf_text(&format!("presenterm-speaker-note-{}", slide_index + 1))),
            ]);
            let annotation_id = document.add_object(annotation);
            let existing_annotations = document.get_dictionary(page_id)?.get(b"Annots").ok().cloned();
            let mut annotations = match existing_annotations {
                Some(Object::Array(annotations)) => annotations,
                Some(Object::Reference(annotations_id)) => document.get_object(annotations_id)?.as_array()?.clone(),
                Some(_) => return Err(ExportError::InvalidPdfAnnotations),
                None => Vec::new(),
            };
            annotations.push(Object::Reference(annotation_id));
            document.get_dictionary_mut(page_id)?.set("Annots", Object::Array(annotations));
        }
        document.save(output_path)?;
        Ok(())
    }

    fn pdf_text(value: &str) -> Object {
        let mut encoded = vec![0xfe, 0xff];
        for character in value.encode_utf16() {
            encoded.extend_from_slice(&character.to_be_bytes());
        }
        Object::String(encoded, StringFormat::Hexadecimal)
    }

    fn font_configs(config: &ExportFontsConfig) -> FontConfig {
        let mut font_face = Self::make_font_face(&config.normal, "normal", "normal");
        if let Some(path) = &config.bold {
            font_face.push_str(&Self::make_font_face(path, "bold", "normal"));
        }
        if let Some(path) = &config.italic {
            font_face.push_str(&Self::make_font_face(path, "normal", "italic"));
        }
        if let Some(path) = &config.bold_italic {
            font_face.push_str(&Self::make_font_face(path, "bold", "italic"));
        }
        let font_family = format!("font-family: {FONT_NAME}");
        FontConfig { font_face, font_family }
    }

    fn make_font_face(path: &Path, weight: &str, style: &str) -> String {
        let path = path.display();
        format!(
            r"
    @font-face {{
        font-family: {FONT_NAME};
        src: url(file://{path});
        font-weight: {weight};
        font-style: {style};
    }}"
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn speaker_notes_are_saved_as_pdf_comment_annotations() {
        let mut document = Document::with_version("1.7");
        let pages_id = document.new_object_id();
        let page_id = document.new_object_id();
        let catalog_id = document.new_object_id();

        document.set_object(
            page_id,
            Dictionary::from_iter([
                ("Type", Object::Name(b"Page".to_vec())),
                ("Parent", Object::Reference(pages_id)),
                (
                    "MediaBox",
                    Object::Array(vec![
                        Object::Integer(0),
                        Object::Integer(0),
                        Object::Integer(400),
                        Object::Integer(300),
                    ]),
                ),
                ("Resources", Dictionary::new().into()),
            ]),
        );
        document.set_object(
            pages_id,
            Dictionary::from_iter([
                ("Type", Object::Name(b"Pages".to_vec())),
                ("Kids", Object::Array(vec![Object::Reference(page_id)])),
                ("Count", Object::Integer(1)),
            ]),
        );
        document.set_object(
            catalog_id,
            Dictionary::from_iter([
                ("Type", Object::Name(b"Catalog".to_vec())),
                ("Pages", Object::Reference(pages_id)),
            ]),
        );
        document.trailer.set("Root", Object::Reference(catalog_id));

        let pdf = tempfile::NamedTempFile::new().unwrap();
        document.save(pdf.path()).unwrap();

        ExportRenderer::add_speaker_note_annotations(
            pdf.path(),
            &[Some("Speaker note: café".to_string())],
            WindowSize { rows: 30, columns: 80, width: 0, height: 0 },
        )
        .unwrap();

        let document = Document::load(pdf.path()).unwrap();
        let page = document.get_pages().values().next().copied().unwrap();
        let annotations = document.get_dictionary(page).unwrap().get(b"Annots").unwrap().as_array().unwrap();
        let annotation_id = annotations[0].as_reference().unwrap();
        let annotation = document.get_object(annotation_id).unwrap().as_dict().unwrap();
        assert_eq!(annotation.get(b"Subtype").unwrap().as_name().unwrap(), b"Text");
        assert_eq!(annotation.get(b"Name").unwrap().as_name().unwrap(), b"Comment");
        assert_eq!(annotation.get(b"Contents").unwrap(), &ExportRenderer::pdf_text("Speaker note: café"));
    }
}

#[derive(Default)]
struct FontConfig {
    font_face: String,
    font_family: String,
}
