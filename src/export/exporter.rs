use crate::{
    MarkdownParser, Resources,
    code::execute::SnippetExecutor,
    config::{KeyBindingsConfig, PauseExportPolicy, PdfExportConfig, PptxExportConfig, SnippetsExportPolicy},
    export::{
        output::{ExportRenderer, OutputFormat},
        pptx::{PptxSlide, PptxWriter},
        raster::{SlideFonts, SlideRasterizer},
    },
    markdown::text_style::Color,
    presentation::{
        Presentation,
        builder::{PresentationBuilder, PresentationBuilderOptions, Themes, error::BuildError},
        poller::{Poller, PollerCommand},
    },
    render::{
        RenderError,
        engine::RenderEngine,
        operation::{AsRenderOperations, PollableState, RenderOperation},
        properties::WindowSize,
    },
    terminal::{
        image::printer::{ImagePrinter, ImageRegistry},
        virt::VirtualTerminal,
    },
    theme::{ProcessingThemeError, raw::PresentationTheme},
    third_party::ThirdPartyRender,
    tools::{ExecutionError, ThirdPartyTools},
};
use crossterm::{
    cursor::{MoveToColumn, MoveToNextLine, MoveUp},
    execute,
    style::{Print, PrintStyledContent, Stylize},
    terminal::{Clear, ClearType},
};
use image::{ImageError, ImageFormat};
use std::{
    fs::{self, File},
    io::{self, Cursor, Write},
    path::{Path, PathBuf},
    rc::Rc,
    sync::Arc,
};
use tempfile::TempDir;

// The size in pixels of the images used for every slide in PowerPoint exports.
const PPTX_IMAGE_WIDTH: u16 = 1920;
const PPTX_IMAGE_HEIGHT: u16 = 1080;

pub enum OutputDirectory {
    Temporary(TempDir),
    External(PathBuf),
}

impl OutputDirectory {
    pub fn temporary() -> io::Result<Self> {
        let dir = TempDir::with_suffix("presenterm")?;
        Ok(Self::Temporary(dir))
    }

    pub fn external(path: PathBuf) -> io::Result<Self> {
        fs::create_dir_all(&path)?;
        Ok(Self::External(path))
    }

    pub(crate) fn path(&self) -> &Path {
        match self {
            Self::Temporary(temp) => temp.path(),
            Self::External(path) => path,
        }
    }
}

/// Allows exporting presentations into PDF, HTML, and PowerPoint.
pub struct Exporter<'a> {
    parser: MarkdownParser<'a>,
    default_theme: &'a PresentationTheme,
    resources: Resources,
    third_party: ThirdPartyRender,
    code_executor: Arc<SnippetExecutor>,
    image_printer: Arc<ImagePrinter>,
    themes: Themes,
    dimensions: WindowSize,
    options: PresentationBuilderOptions,
    snippet_policy: SnippetsExportPolicy,
}

impl<'a> Exporter<'a> {
    /// Construct a new exporter.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        parser: MarkdownParser<'a>,
        default_theme: &'a PresentationTheme,
        resources: Resources,
        third_party: ThirdPartyRender,
        code_executor: Arc<SnippetExecutor>,
        image_printer: Arc<ImagePrinter>,
        themes: Themes,
        mut options: PresentationBuilderOptions,
        mut dimensions: WindowSize,
        pause_policy: PauseExportPolicy,
        snippet_policy: SnippetsExportPolicy,
    ) -> Self {
        // We don't want dynamically highlighted code blocks.
        options.allow_mutations = false;
        options.theme_options.font_size_supported = true;
        options.pause_create_new_slide = match pause_policy {
            PauseExportPolicy::Ignore => false,
            PauseExportPolicy::NewSlide => true,
        };

        // Make sure we have a 1:2 aspect ratio.
        let width = (0.5 * dimensions.columns as f64) / (dimensions.rows as f64 / dimensions.height as f64);
        dimensions.width = width as u16;

        Self {
            parser,
            default_theme,
            resources,
            third_party,
            code_executor,
            image_printer,
            themes,
            options,
            dimensions,
            snippet_policy,
        }
    }

    fn build_presentation(&mut self, presentation_path: &Path) -> Result<Presentation, ExportError> {
        let mut presentation = PresentationBuilder::new(
            self.default_theme,
            self.resources.clone(),
            &mut self.third_party,
            self.code_executor.clone(),
            &self.themes,
            ImageRegistry::new(self.image_printer.clone()),
            KeyBindingsConfig::default(),
            &self.parser,
            self.options.clone(),
        )?
        .build(presentation_path)?;
        Self::validate_theme_colors(&presentation)?;

        Self::log("waiting for images to be generated and code to be executed, if any...")?;
        match self.snippet_policy {
            SnippetsExportPolicy::Parallel => Self::wait_async_renders_parallel(&mut presentation)?,
            SnippetsExportPolicy::Sequential => Self::wait_async_renders_sequential(&mut presentation)?,
        };
        Ok(presentation)
    }

    fn build_renderer(
        &mut self,
        presentation_path: &Path,
        output_directory: OutputDirectory,
        renderer: OutputFormat,
    ) -> Result<ExportRenderer, ExportError> {
        let presentation = self.build_presentation(presentation_path)?;
        let mut render = ExportRenderer::new(self.dimensions, output_directory, renderer);
        for (index, slide) in presentation.into_slides().into_iter().enumerate() {
            let index = index + 1;
            Self::log(&format!("processing slide {index}..."))?;
            render.process_slide(slide)?;
        }
        Ok(render)
    }

    /// Export the given presentation into PDF.
    pub fn export_pdf(
        mut self,
        presentation_path: &Path,
        output_directory: OutputDirectory,
        output_path: Option<&Path>,
        config: PdfExportConfig,
    ) -> Result<(), ExportError> {
        println!(
            "exporting using rows={}, columns={}, width={}, height={}",
            self.dimensions.rows, self.dimensions.columns, self.dimensions.width, self.dimensions.height
        );

        println!("checking for weasyprint...");
        Self::validate_weasyprint_exists()?;
        Self::log("weasyprint installation found")?;

        let render = self.build_renderer(presentation_path, output_directory, OutputFormat::Pdf)?;
        Self::log("invoking weasyprint...")?;

        let pdf_path = match output_path {
            Some(path) => path.to_path_buf(),
            None => presentation_path.with_extension("pdf"),
        };

        render.generate(&pdf_path, &config.fonts)?;

        execute!(
            io::stdout(),
            PrintStyledContent(
                format!("output file is at {}\n", pdf_path.display()).stylize().with(Color::Green.into())
            )
        )?;
        Ok(())
    }

    /// Export the given presentation into HTML.
    pub fn export_html(
        mut self,
        presentation_path: &Path,
        output_directory: OutputDirectory,
        output_path: Option<&Path>,
    ) -> Result<(), ExportError> {
        println!(
            "exporting using rows={}, columns={}, width={}, height={}",
            self.dimensions.rows, self.dimensions.columns, self.dimensions.width, self.dimensions.height
        );

        let render = self.build_renderer(presentation_path, output_directory, OutputFormat::Html)?;

        let output_path = match output_path {
            Some(path) => path.to_path_buf(),
            None => presentation_path.with_extension("html"),
        };

        render.generate(&output_path, &None)?;

        execute!(
            io::stdout(),
            PrintStyledContent(
                format!("output file is at {}\n", output_path.display()).stylize().with(Color::Green.into())
            )
        )?;
        Ok(())
    }

    /// Export the given presentation into PowerPoint.
    ///
    /// Every slide is rasterized into an image that covers an entire 16:9 slide.
    pub fn export_pptx(
        mut self,
        presentation_path: &Path,
        output_path: Option<&Path>,
        config: PptxExportConfig,
    ) -> Result<(), ExportError> {
        // Pauses can't be represented in a static image so each pause starts a new slide.
        self.options.pause_create_new_slide = true;
        self.dimensions = Self::widescreen_dimensions(self.dimensions.rows);
        println!(
            "exporting using rows={}, columns={}, width={}, height={}",
            self.dimensions.rows, self.dimensions.columns, self.dimensions.width, self.dimensions.height
        );

        let fonts = match &config.fonts {
            Some(fonts) => SlideFonts::load(fonts)?,
            None => SlideFonts::bundled(),
        };
        let rasterizer = SlideRasterizer::new(fonts, self.dimensions);
        let presentation = self.build_presentation(presentation_path)?;
        let mut slides = Vec::new();
        for (index, slide) in presentation.into_slides().into_iter().enumerate() {
            Self::log(&format!("processing slide {}...", index + 1))?;
            let notes = slide.speaker_notes().join("\n\n");
            let mut terminal = VirtualTerminal::new(self.dimensions, Default::default());
            let engine = RenderEngine::new(&mut terminal, self.dimensions, Default::default());
            engine.render(slide.iter_operations())?;

            let image = rasterizer.rasterize(&terminal.into_contents())?;
            let mut encoded = Vec::new();
            image.write_to(&mut Cursor::new(&mut encoded), ImageFormat::Png)?;
            slides.push(PptxSlide { image: encoded, notes: (!notes.is_empty()).then_some(notes) });
        }

        let output_path = match output_path {
            Some(path) => path.to_path_buf(),
            None => presentation_path.with_extension("pptx"),
        };
        Self::log("writing presentation...")?;
        let title = presentation_path.file_stem().map(|stem| stem.to_string_lossy()).unwrap_or_default();
        let mut file = PptxWriter::new(File::create(&output_path)?).write(&title, &slides)?;
        file.flush()?;

        execute!(
            io::stdout(),
            PrintStyledContent(
                format!("output file is at {}\n", output_path.display()).stylize().with(Color::Green.into())
            )
        )?;
        Ok(())
    }

    // Get the dimensions to use so that a slide fills an entire 16:9 slide.
    //
    // Cells are twice as tall as they are wide, so a 16:9 slide needs 32 columns every 9 rows.
    fn widescreen_dimensions(rows: u16) -> WindowSize {
        let columns = (rows as f64 * 32.0 / 9.0).round() as u16;
        WindowSize { rows, columns, width: PPTX_IMAGE_WIDTH, height: PPTX_IMAGE_HEIGHT }
    }

    fn wait_async_renders_parallel(presentation: &mut Presentation) -> Result<(), ExportError> {
        let poller = Poller::launch();
        let mut pollables = Vec::new();
        for (index, slide) in presentation.iter_slides().enumerate() {
            for op in slide.iter_operations() {
                if let RenderOperation::RenderAsync(inner) = op {
                    // Send a pollable to the poller and keep one for ourselves.
                    poller.send(PollerCommand::Poll { pollable: inner.pollable(), slide: index });
                    pollables.push(inner.pollable())
                }
            }
        }

        // Poll until they're all done
        for mut pollable in pollables {
            loop {
                match pollable.poll() {
                    PollableState::Unmodified | PollableState::Modified => continue,
                    PollableState::Done => break,
                    PollableState::Failed { error } => return Err(ExportError::RenderAsync(error)),
                }
            }
        }

        // Replace render asyncs with new operations that contains the replaced image
        // and any other unmodified operations.
        for slide in presentation.iter_slides_mut() {
            for op in slide.iter_operations_mut() {
                if let RenderOperation::RenderAsync(inner) = op {
                    let window_size = WindowSize { rows: 0, columns: 0, width: 0, height: 0 };
                    let new_operations = inner.as_render_operations(&window_size);
                    *op = RenderOperation::RenderDynamic(Rc::new(RenderMany(new_operations)));
                }
            }
        }
        Ok(())
    }

    fn wait_async_renders_sequential(presentation: &mut Presentation) -> Result<(), ExportError> {
        let poller = Poller::launch();
        for (index, slide) in presentation.iter_slides_mut().enumerate() {
            for op in slide.iter_operations_mut() {
                if let RenderOperation::RenderAsync(inner) = op {
                    // Send a pollable to the poller
                    poller.send(PollerCommand::Poll { pollable: inner.pollable(), slide: index });

                    // Poll until it's done
                    let mut pollable = inner.pollable();
                    loop {
                        match pollable.poll() {
                            PollableState::Unmodified | PollableState::Modified => continue,
                            PollableState::Done => break,
                            PollableState::Failed { error } => return Err(ExportError::RenderAsync(error)),
                        }
                    }

                    // Replace it with its contents
                    let window_size = WindowSize { rows: 0, columns: 0, width: 0, height: 0 };
                    let new_operations = inner.as_render_operations(&window_size);
                    *op = RenderOperation::RenderDynamic(Rc::new(RenderMany(new_operations)));
                }
            }
        }
        Ok(())
    }

    fn validate_weasyprint_exists() -> Result<(), ExportError> {
        let result = ThirdPartyTools::weasyprint(&["--version"]).run_and_capture_stdout();
        match result {
            Ok(_) => Ok(()),
            Err(ExecutionError::Execution { .. }) => Err(ExportError::WeasyprintMissing),
            Err(e) => Err(e.into()),
        }
    }

    fn validate_theme_colors(presentation: &Presentation) -> Result<(), ExportError> {
        for slide in presentation.iter_slides() {
            for operation in slide.iter_visible_operations() {
                let RenderOperation::SetColors(colors) = operation else {
                    continue;
                };
                // The PDF requires a specific theme to be set, as "no background" means "what the
                // browser uses" which is likely white and it will probably look terrible. It's
                // better to err early and let you choose a theme that contains _some_ color.
                if colors.background.is_none() {
                    return Err(ExportError::UnsupportedColor("background"));
                }
                if colors.foreground.is_none() {
                    return Err(ExportError::UnsupportedColor("foreground"));
                }
            }
        }
        Ok(())
    }

    fn log(text: &str) -> io::Result<()> {
        execute!(
            io::stdout(),
            MoveUp(1),
            Clear(ClearType::CurrentLine),
            MoveToColumn(0),
            Print(text),
            MoveToNextLine(1)
        )
    }
}

#[derive(thiserror::Error, Debug)]
pub enum ExportError {
    #[error("failed to build presentation: {0}")]
    BuildPresentation(#[from] BuildError),

    #[error("unsupported {0} color in theme")]
    UnsupportedColor(&'static str),

    #[error("generating images: {0}")]
    GeneratingImages(#[from] ImageError),

    #[error(transparent)]
    Execution(#[from] ExecutionError),

    #[error("async render failed: {0}")]
    RenderAsync(String),

    #[error("weasyprint not found")]
    WeasyprintMissing,

    #[error("PDF has {pages} pages for {slides} presentation slides")]
    PdfPageCount { slides: usize, pages: usize },

    #[error("PDF page has an invalid annotations entry")]
    InvalidPdfAnnotations,

    #[error("processing PDF: {0}")]
    Pdf(#[from] lopdf::Error),

    #[error("writing PowerPoint file: {0}")]
    Zip(#[from] zip::result::ZipError),

    #[error("invalid font file: {}", .0.display())]
    InvalidFont(PathBuf),

    #[error("processing theme: {0}")]
    ProcessingTheme(#[from] ProcessingThemeError),

    #[error("io: {0}")]
    Io(#[from] io::Error),

    #[error("render: {0}")]
    Render(#[from] RenderError),
}

#[derive(Debug)]
struct RenderMany(Vec<RenderOperation>);

impl AsRenderOperations for RenderMany {
    fn as_render_operations(&self, _: &WindowSize) -> Vec<RenderOperation> {
        self.0.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rstest::rstest;

    #[rstest]
    #[case(45, 160)]
    #[case(9, 32)]
    #[case(40, 142)]
    fn widescreen_dimensions(#[case] rows: u16, #[case] columns: u16) {
        let dimensions = Exporter::widescreen_dimensions(rows);
        assert_eq!(dimensions, WindowSize { rows, columns, width: 1920, height: 1080 });
    }
}
