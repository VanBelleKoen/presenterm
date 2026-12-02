use super::exporter::ExportError;
use std::io::{Seek, Write};
use zip::{CompressionMethod, ZipWriter, write::SimpleFileOptions};

// Slide dimensions in EMUs (English Metric Units): a 13.333" x 7.5" 16:9 slide.
const SLIDE_WIDTH: u64 = 12_192_000;
const SLIDE_HEIGHT: u64 = 6_858_000;

// Notes page dimensions in EMUs: a portrait 7.5" x 10" page.
const NOTES_WIDTH: u64 = 6_858_000;
const NOTES_HEIGHT: u64 = 9_144_000;

// Slide master and layout ids must be at least 2^31 and unique across the presentation.
const SLIDE_MASTER_ID: u64 = 2_147_483_648;
const SLIDE_LAYOUT_ID: u64 = 2_147_483_649;

// Slide ids must be at least 256.
const FIRST_SLIDE_ID: usize = 256;

// The number of relationships in `presentation.xml.rels` that come before the slides.
const PRESENTATION_FIXED_RELATIONSHIPS: usize = 6;

const XML_HEADER: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>"#;
const NAMESPACES: &str = concat!(
    r#"xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" "#,
    r#"xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" "#,
    r#"xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main""#
);
const RELATIONSHIP_TYPE_PREFIX: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
const CONTENT_TYPE_PREFIX: &str = "application/vnd.openxmlformats-officedocument.presentationml";
const EMPTY_GROUP_SHAPE: &str = concat!(
    r#"<p:nvGrpSpPr><p:cNvPr id="1" name=""/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr>"#,
    r#"<p:grpSpPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="0" cy="0"/>"#,
    r#"<a:chOff x="0" y="0"/><a:chExt cx="0" cy="0"/></a:xfrm></p:grpSpPr>"#
);
const COLOR_MAP: &str = concat!(
    r#"<p:clrMap bg1="lt1" tx1="dk1" bg2="lt2" tx2="dk2" accent1="accent1" accent2="accent2" "#,
    r#"accent3="accent3" accent4="accent4" accent5="accent5" accent6="accent6" hlink="hlink" folHlink="folHlink"/>"#
);

/// A slide in a PowerPoint presentation.
pub(crate) struct PptxSlide {
    /// The PNG encoded image that covers the entire slide.
    pub(crate) image: Vec<u8>,

    /// The speaker notes for this slide, if any.
    pub(crate) notes: Option<String>,
}

/// Writes PowerPoint (.pptx) presentations where every slide is a single image.
pub(crate) struct PptxWriter<W: Write + Seek> {
    zip: ZipWriter<W>,
}

impl<W: Write + Seek> PptxWriter<W> {
    pub(crate) fn new(writer: W) -> Self {
        Self { zip: ZipWriter::new(writer) }
    }

    /// Write a presentation with the given title and slides.
    pub(crate) fn write(mut self, title: &str, slides: &[PptxSlide]) -> Result<W, ExportError> {
        let notes_count = slides.iter().filter(|slide| slide.notes.is_some()).count();
        self.add_xml("[Content_Types].xml", &Self::content_types(slides))?;
        self.add_xml("_rels/.rels", ROOT_RELATIONSHIPS)?;
        self.add_xml("docProps/core.xml", &Self::core_properties(title))?;
        self.add_xml("docProps/app.xml", &Self::app_properties(slides.len(), notes_count))?;
        self.add_xml("ppt/presentation.xml", &Self::presentation(slides.len()))?;
        self.add_xml("ppt/_rels/presentation.xml.rels", &Self::presentation_relationships(slides.len()))?;
        self.add_xml("ppt/presProps.xml", &format!("{XML_HEADER}<p:presentationPr {NAMESPACES}/>"))?;
        self.add_xml("ppt/viewProps.xml", &format!("{XML_HEADER}<p:viewPr {NAMESPACES}/>"))?;
        self.add_xml("ppt/tableStyles.xml", TABLE_STYLES)?;
        self.add_xml("ppt/theme/theme1.xml", THEME)?;
        self.add_xml("ppt/theme/theme2.xml", THEME)?;
        self.add_xml("ppt/slideMasters/slideMaster1.xml", &Self::slide_master())?;
        self.add_xml(
            "ppt/slideMasters/_rels/slideMaster1.xml.rels",
            &Self::relationships(&[
                ("slideLayout", "../slideLayouts/slideLayout1.xml"),
                ("theme", "../theme/theme1.xml"),
            ]),
        )?;
        self.add_xml("ppt/slideLayouts/slideLayout1.xml", &Self::slide_layout())?;
        self.add_xml(
            "ppt/slideLayouts/_rels/slideLayout1.xml.rels",
            &Self::relationships(&[("slideMaster", "../slideMasters/slideMaster1.xml")]),
        )?;
        self.add_xml("ppt/notesMasters/notesMaster1.xml", &Self::notes_master())?;
        self.add_xml(
            "ppt/notesMasters/_rels/notesMaster1.xml.rels",
            &Self::relationships(&[("theme", "../theme/theme2.xml")]),
        )?;

        for (index, slide) in slides.iter().enumerate() {
            let number = index + 1;
            let image_target = format!("../media/image{number}.png");
            let notes_target = format!("../notesSlides/notesSlide{number}.xml");
            let mut relationships = vec![("slideLayout", "../slideLayouts/slideLayout1.xml"), ("image", &image_target)];
            if slide.notes.is_some() {
                relationships.push(("notesSlide", &notes_target));
            }
            self.add_xml(&format!("ppt/slides/slide{number}.xml"), &Self::slide(number))?;
            self.add_xml(&format!("ppt/slides/_rels/slide{number}.xml.rels"), &Self::relationships(&relationships))?;
            // PNGs are already compressed so there's no point in compressing them again.
            self.add_file(&format!("ppt/media/image{number}.png"), &slide.image, CompressionMethod::Stored)?;

            if let Some(notes) = &slide.notes {
                let slide_target = format!("../slides/slide{number}.xml");
                self.add_xml(&format!("ppt/notesSlides/notesSlide{number}.xml"), &Self::notes_slide(notes))?;
                self.add_xml(
                    &format!("ppt/notesSlides/_rels/notesSlide{number}.xml.rels"),
                    &Self::relationships(&[
                        ("notesMaster", "../notesMasters/notesMaster1.xml"),
                        ("slide", &slide_target),
                    ]),
                )?;
            }
        }
        Ok(self.zip.finish()?)
    }

    fn add_xml(&mut self, path: &str, contents: &str) -> Result<(), ExportError> {
        self.add_file(path, contents.as_bytes(), CompressionMethod::Deflated)
    }

    fn add_file(&mut self, path: &str, contents: &[u8], compression: CompressionMethod) -> Result<(), ExportError> {
        self.zip.start_file(path, SimpleFileOptions::default().compression_method(compression))?;
        self.zip.write_all(contents)?;
        Ok(())
    }

    fn content_types(slides: &[PptxSlide]) -> String {
        let mut overrides = vec![
            ("/ppt/presentation.xml".to_string(), format!("{CONTENT_TYPE_PREFIX}.presentation.main+xml")),
            ("/ppt/presProps.xml".into(), format!("{CONTENT_TYPE_PREFIX}.presProps+xml")),
            ("/ppt/viewProps.xml".into(), format!("{CONTENT_TYPE_PREFIX}.viewProps+xml")),
            ("/ppt/tableStyles.xml".into(), format!("{CONTENT_TYPE_PREFIX}.tableStyles+xml")),
            ("/ppt/slideMasters/slideMaster1.xml".into(), format!("{CONTENT_TYPE_PREFIX}.slideMaster+xml")),
            ("/ppt/slideLayouts/slideLayout1.xml".into(), format!("{CONTENT_TYPE_PREFIX}.slideLayout+xml")),
            ("/ppt/notesMasters/notesMaster1.xml".into(), format!("{CONTENT_TYPE_PREFIX}.notesMaster+xml")),
            ("/ppt/theme/theme1.xml".into(), "application/vnd.openxmlformats-officedocument.theme+xml".into()),
            ("/ppt/theme/theme2.xml".into(), "application/vnd.openxmlformats-officedocument.theme+xml".into()),
            ("/docProps/core.xml".into(), "application/vnd.openxmlformats-package.core-properties+xml".into()),
            (
                "/docProps/app.xml".into(),
                "application/vnd.openxmlformats-officedocument.extended-properties+xml".into(),
            ),
        ];
        for (index, slide) in slides.iter().enumerate() {
            let number = index + 1;
            overrides.push((format!("/ppt/slides/slide{number}.xml"), format!("{CONTENT_TYPE_PREFIX}.slide+xml")));
            if slide.notes.is_some() {
                overrides.push((
                    format!("/ppt/notesSlides/notesSlide{number}.xml"),
                    format!("{CONTENT_TYPE_PREFIX}.notesSlide+xml"),
                ));
            }
        }
        let overrides: String = overrides
            .into_iter()
            .map(|(part, content_type)| format!(r#"<Override PartName="{part}" ContentType="{content_type}"/>"#))
            .collect();
        format!(
            concat!(
                "{header}",
                r#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">"#,
                r#"<Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>"#,
                r#"<Default Extension="xml" ContentType="application/xml"/>"#,
                r#"<Default Extension="png" ContentType="image/png"/>"#,
                "{overrides}</Types>"
            ),
            header = XML_HEADER,
            overrides = overrides
        )
    }

    fn core_properties(title: &str) -> String {
        let title = escape_xml(title);
        format!(
            concat!(
                "{header}",
                r#"<cp:coreProperties xmlns:cp="http://schemas.openxmlformats.org/package/2006/metadata/core-properties" "#,
                r#"xmlns:dc="http://purl.org/dc/elements/1.1/" xmlns:dcterms="http://purl.org/dc/terms/" "#,
                r#"xmlns:dcmitype="http://purl.org/dc/dcmitype/" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance">"#,
                "<dc:title>{title}</dc:title><dc:creator>presenterm</dc:creator></cp:coreProperties>"
            ),
            header = XML_HEADER,
            title = title
        )
    }

    fn app_properties(slides: usize, notes: usize) -> String {
        format!(
            concat!(
                "{header}",
                r#"<Properties xmlns="http://schemas.openxmlformats.org/officeDocument/2006/extended-properties" "#,
                r#"xmlns:vt="http://schemas.openxmlformats.org/officeDocument/2006/docPropsVTypes">"#,
                "<Application>presenterm</Application><Slides>{slides}</Slides><Notes>{notes}</Notes></Properties>"
            ),
            header = XML_HEADER,
            slides = slides,
            notes = notes
        )
    }

    fn presentation(slides: usize) -> String {
        let slide_ids: String = (0..slides)
            .map(|index| {
                let id = FIRST_SLIDE_ID + index;
                let relationship = PRESENTATION_FIXED_RELATIONSHIPS + index + 1;
                format!(r#"<p:sldId id="{id}" r:id="rId{relationship}"/>"#)
            })
            .collect();
        format!(
            concat!(
                "{header}<p:presentation {namespaces} saveSubsetFonts=\"1\">",
                r#"<p:sldMasterIdLst><p:sldMasterId id="{master_id}" r:id="rId1"/></p:sldMasterIdLst>"#,
                r#"<p:notesMasterIdLst><p:notesMasterId r:id="rId2"/></p:notesMasterIdLst>"#,
                "<p:sldIdLst>{slide_ids}</p:sldIdLst>",
                r#"<p:sldSz cx="{slide_width}" cy="{slide_height}"/>"#,
                r#"<p:notesSz cx="{notes_width}" cy="{notes_height}"/>"#,
                "</p:presentation>"
            ),
            header = XML_HEADER,
            namespaces = NAMESPACES,
            master_id = SLIDE_MASTER_ID,
            slide_ids = slide_ids,
            slide_width = SLIDE_WIDTH,
            slide_height = SLIDE_HEIGHT,
            notes_width = NOTES_WIDTH,
            notes_height = NOTES_HEIGHT,
        )
    }

    fn presentation_relationships(slides: usize) -> String {
        let slide_targets: Vec<_> = (1..=slides).map(|number| format!("slides/slide{number}.xml")).collect();
        let mut relationships = vec![
            ("slideMaster", "slideMasters/slideMaster1.xml"),
            ("notesMaster", "notesMasters/notesMaster1.xml"),
            ("theme", "theme/theme1.xml"),
            ("presProps", "presProps.xml"),
            ("viewProps", "viewProps.xml"),
            ("tableStyles", "tableStyles.xml"),
        ];
        debug_assert_eq!(relationships.len(), PRESENTATION_FIXED_RELATIONSHIPS);
        relationships.extend(slide_targets.iter().map(|target| ("slide", target.as_str())));
        Self::relationships(&relationships)
    }

    fn slide_master() -> String {
        format!(
            concat!(
                "{header}<p:sldMaster {namespaces}>",
                "<p:cSld><p:spTree>{group}</p:spTree></p:cSld>",
                "{color_map}",
                r#"<p:sldLayoutIdLst><p:sldLayoutId id="{layout_id}" r:id="rId1"/></p:sldLayoutIdLst>"#,
                "</p:sldMaster>"
            ),
            header = XML_HEADER,
            namespaces = NAMESPACES,
            group = EMPTY_GROUP_SHAPE,
            color_map = COLOR_MAP,
            layout_id = SLIDE_LAYOUT_ID,
        )
    }

    fn slide_layout() -> String {
        format!(
            concat!(
                "{header}<p:sldLayout {namespaces} type=\"blank\" preserve=\"1\">",
                r#"<p:cSld name="Blank"><p:spTree>{group}</p:spTree></p:cSld>"#,
                "<p:clrMapOvr><a:masterClrMapping/></p:clrMapOvr></p:sldLayout>"
            ),
            header = XML_HEADER,
            namespaces = NAMESPACES,
            group = EMPTY_GROUP_SHAPE,
        )
    }

    fn slide(number: usize) -> String {
        format!(
            concat!(
                "{header}<p:sld {namespaces}><p:cSld><p:spTree>{group}",
                "<p:pic><p:nvPicPr>",
                r#"<p:cNvPr id="2" name="Slide {number}"/>"#,
                r#"<p:cNvPicPr><a:picLocks noChangeAspect="1"/></p:cNvPicPr><p:nvPr/></p:nvPicPr>"#,
                r#"<p:blipFill><a:blip r:embed="rId2"/><a:stretch><a:fillRect/></a:stretch></p:blipFill>"#,
                r#"<p:spPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="{width}" cy="{height}"/></a:xfrm>"#,
                r#"<a:prstGeom prst="rect"><a:avLst/></a:prstGeom></p:spPr></p:pic>"#,
                "</p:spTree></p:cSld><p:clrMapOvr><a:masterClrMapping/></p:clrMapOvr></p:sld>"
            ),
            header = XML_HEADER,
            namespaces = NAMESPACES,
            group = EMPTY_GROUP_SHAPE,
            number = number,
            width = SLIDE_WIDTH,
            height = SLIDE_HEIGHT,
        )
    }

    fn notes_master() -> String {
        format!(
            concat!(
                "{header}<p:notesMaster {namespaces}><p:cSld><p:spTree>{group}",
                r#"<p:sp><p:nvSpPr><p:cNvPr id="2" name="Slide Image Placeholder 1"/>"#,
                r#"<p:cNvSpPr><a:spLocks noGrp="1" noRot="1" noChangeAspect="1"/></p:cNvSpPr>"#,
                r#"<p:nvPr><p:ph type="sldImg" idx="2"/></p:nvPr></p:nvSpPr>"#,
                r#"<p:spPr><a:xfrm><a:off x="381000" y="685800"/><a:ext cx="6096000" cy="3429000"/></a:xfrm>"#,
                r#"<a:prstGeom prst="rect"><a:avLst/></a:prstGeom></p:spPr></p:sp>"#,
                r#"<p:sp><p:nvSpPr><p:cNvPr id="3" name="Notes Placeholder 2"/>"#,
                r#"<p:cNvSpPr><a:spLocks noGrp="1"/></p:cNvSpPr>"#,
                r#"<p:nvPr><p:ph type="body" sz="quarter" idx="3"/></p:nvPr></p:nvSpPr>"#,
                r#"<p:spPr><a:xfrm><a:off x="685800" y="4343400"/><a:ext cx="5486400" cy="4114800"/></a:xfrm>"#,
                r#"<a:prstGeom prst="rect"><a:avLst/></a:prstGeom></p:spPr>"#,
                "<p:txBody><a:bodyPr/><a:lstStyle/><a:p/></p:txBody></p:sp>",
                "</p:spTree></p:cSld>{color_map}</p:notesMaster>"
            ),
            header = XML_HEADER,
            namespaces = NAMESPACES,
            group = EMPTY_GROUP_SHAPE,
            color_map = COLOR_MAP,
        )
    }

    fn notes_slide(notes: &str) -> String {
        let paragraphs: String = notes
            .lines()
            .map(|line| match line {
                "" => "<a:p/>".to_string(),
                line => {
                    format!(r#"<a:p><a:r><a:rPr lang="en-US" dirty="0"/><a:t>{}</a:t></a:r></a:p>"#, escape_xml(line))
                }
            })
            .collect();
        let paragraphs = if paragraphs.is_empty() { "<a:p/>".to_string() } else { paragraphs };
        format!(
            concat!(
                "{header}<p:notes {namespaces}><p:cSld><p:spTree>{group}",
                r#"<p:sp><p:nvSpPr><p:cNvPr id="2" name="Slide Image Placeholder 1"/>"#,
                r#"<p:cNvSpPr><a:spLocks noGrp="1" noRot="1" noChangeAspect="1"/></p:cNvSpPr>"#,
                r#"<p:nvPr><p:ph type="sldImg"/></p:nvPr></p:nvSpPr><p:spPr/></p:sp>"#,
                r#"<p:sp><p:nvSpPr><p:cNvPr id="3" name="Notes Placeholder 2"/>"#,
                r#"<p:cNvSpPr><a:spLocks noGrp="1"/></p:cNvSpPr>"#,
                r#"<p:nvPr><p:ph type="body" idx="1"/></p:nvPr></p:nvSpPr><p:spPr/>"#,
                "<p:txBody><a:bodyPr/><a:lstStyle/>{paragraphs}</p:txBody></p:sp>",
                "</p:spTree></p:cSld><p:clrMapOvr><a:masterClrMapping/></p:clrMapOvr></p:notes>"
            ),
            header = XML_HEADER,
            namespaces = NAMESPACES,
            group = EMPTY_GROUP_SHAPE,
            paragraphs = paragraphs,
        )
    }

    fn relationships(relationships: &[(&str, &str)]) -> String {
        let relationships: String = relationships
            .iter()
            .enumerate()
            .map(|(index, (kind, target))| {
                let id = index + 1;
                format!(r#"<Relationship Id="rId{id}" Type="{RELATIONSHIP_TYPE_PREFIX}/{kind}" Target="{target}"/>"#)
            })
            .collect();
        format!(
            r#"{XML_HEADER}<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">{relationships}</Relationships>"#
        )
    }
}

fn escape_xml(text: &str) -> String {
    let mut output = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => output.push_str("&amp;"),
            '<' => output.push_str("&lt;"),
            '>' => output.push_str("&gt;"),
            '"' => output.push_str("&quot;"),
            '\'' => output.push_str("&apos;"),
            // Control characters other than tabs aren't allowed in XML documents.
            c if c.is_control() && c != '\t' => (),
            c => output.push(c),
        }
    }
    output
}

const ROOT_RELATIONSHIPS: &str = concat!(
    r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>"#,
    r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">"#,
    r#"<Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" "#,
    r#"Target="ppt/presentation.xml"/>"#,
    r#"<Relationship Id="rId2" Type="http://schemas.openxmlformats.org/package/2006/relationships/metadata/core-properties" "#,
    r#"Target="docProps/core.xml"/>"#,
    r#"<Relationship Id="rId3" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/extended-properties" "#,
    r#"Target="docProps/app.xml"/>"#,
    "</Relationships>"
);

const TABLE_STYLES: &str = concat!(
    r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>"#,
    r#"<a:tblStyleLst xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" "#,
    r#"def="{5C22544A-7EE6-4342-B048-85BDC9FD1C3A}"/>"#
);

const THEME: &str = concat!(
    r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>"#,
    r#"<a:theme xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" name="presenterm">"#,
    "<a:themeElements>",
    r#"<a:clrScheme name="presenterm">"#,
    r#"<a:dk1><a:srgbClr val="000000"/></a:dk1><a:lt1><a:srgbClr val="FFFFFF"/></a:lt1>"#,
    r#"<a:dk2><a:srgbClr val="44546A"/></a:dk2><a:lt2><a:srgbClr val="E7E6E6"/></a:lt2>"#,
    r#"<a:accent1><a:srgbClr val="4472C4"/></a:accent1><a:accent2><a:srgbClr val="ED7D31"/></a:accent2>"#,
    r#"<a:accent3><a:srgbClr val="A5A5A5"/></a:accent3><a:accent4><a:srgbClr val="FFC000"/></a:accent4>"#,
    r#"<a:accent5><a:srgbClr val="5B9BD5"/></a:accent5><a:accent6><a:srgbClr val="70AD47"/></a:accent6>"#,
    r#"<a:hlink><a:srgbClr val="0563C1"/></a:hlink><a:folHlink><a:srgbClr val="954F72"/></a:folHlink>"#,
    "</a:clrScheme>",
    r#"<a:fontScheme name="presenterm">"#,
    r#"<a:majorFont><a:latin typeface="Calibri"/><a:ea typeface=""/><a:cs typeface=""/></a:majorFont>"#,
    r#"<a:minorFont><a:latin typeface="Calibri"/><a:ea typeface=""/><a:cs typeface=""/></a:minorFont>"#,
    "</a:fontScheme>",
    r#"<a:fmtScheme name="presenterm">"#,
    "<a:fillStyleLst>",
    r#"<a:solidFill><a:schemeClr val="phClr"/></a:solidFill>"#,
    r#"<a:solidFill><a:schemeClr val="phClr"/></a:solidFill>"#,
    r#"<a:solidFill><a:schemeClr val="phClr"/></a:solidFill>"#,
    "</a:fillStyleLst>",
    "<a:lnStyleLst>",
    r#"<a:ln w="6350"><a:solidFill><a:schemeClr val="phClr"/></a:solidFill></a:ln>"#,
    r#"<a:ln w="12700"><a:solidFill><a:schemeClr val="phClr"/></a:solidFill></a:ln>"#,
    r#"<a:ln w="19050"><a:solidFill><a:schemeClr val="phClr"/></a:solidFill></a:ln>"#,
    "</a:lnStyleLst>",
    "<a:effectStyleLst>",
    "<a:effectStyle><a:effectLst/></a:effectStyle>",
    "<a:effectStyle><a:effectLst/></a:effectStyle>",
    "<a:effectStyle><a:effectLst/></a:effectStyle>",
    "</a:effectStyleLst>",
    "<a:bgFillStyleLst>",
    r#"<a:solidFill><a:schemeClr val="phClr"/></a:solidFill>"#,
    r#"<a:solidFill><a:schemeClr val="phClr"/></a:solidFill>"#,
    r#"<a:solidFill><a:schemeClr val="phClr"/></a:solidFill>"#,
    "</a:bgFillStyleLst>",
    "</a:fmtScheme>",
    "</a:themeElements>",
    "<a:objectDefaults/><a:extraClrSchemeLst/>",
    "</a:theme>"
);

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Cursor, Read};
    use zip::ZipArchive;

    fn write_presentation(slides: &[PptxSlide]) -> ZipArchive<Cursor<Vec<u8>>> {
        let output = PptxWriter::new(Cursor::new(Vec::new())).write("demo & <test>", slides).unwrap();
        ZipArchive::new(Cursor::new(output.into_inner())).unwrap()
    }

    fn read_file(archive: &mut ZipArchive<Cursor<Vec<u8>>>, path: &str) -> String {
        let mut contents = String::new();
        archive.by_name(path).unwrap().read_to_string(&mut contents).unwrap();
        contents
    }

    #[test]
    fn slides_and_notes() {
        let slides = [
            PptxSlide { image: vec![1, 2, 3], notes: None },
            PptxSlide { image: vec![4, 5, 6], notes: Some("first <line>\n\nsecond & last".into()) },
        ];
        let mut archive = write_presentation(&slides);

        let presentation = read_file(&mut archive, "ppt/presentation.xml");
        assert!(presentation.contains(r#"<p:sldId id="256" r:id="rId7"/><p:sldId id="257" r:id="rId8"/>"#));
        assert!(presentation.contains(r#"<p:sldSz cx="12192000" cy="6858000"/>"#));

        let relationships = read_file(&mut archive, "ppt/_rels/presentation.xml.rels");
        assert!(relationships.contains(r#"Id="rId7" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slide" Target="slides/slide1.xml""#));
        assert!(relationships.contains(r#"Id="rId8" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slide" Target="slides/slide2.xml""#));

        let mut image = Vec::new();
        archive.by_name("ppt/media/image2.png").unwrap().read_to_end(&mut image).unwrap();
        assert_eq!(image, &[4, 5, 6]);

        assert!(archive.by_name("ppt/notesSlides/notesSlide1.xml").is_err());
        let slide_relationships = read_file(&mut archive, "ppt/slides/_rels/slide1.xml.rels");
        assert!(!slide_relationships.contains("notesSlide"));

        let slide_relationships = read_file(&mut archive, "ppt/slides/_rels/slide2.xml.rels");
        assert!(slide_relationships.contains(r#"Target="../notesSlides/notesSlide2.xml""#));
        let notes = read_file(&mut archive, "ppt/notesSlides/notesSlide2.xml");
        assert!(notes.contains("<a:t>first &lt;line&gt;</a:t></a:r></a:p><a:p/><a:p>"));
        assert!(notes.contains("<a:t>second &amp; last</a:t>"));

        let content_types = read_file(&mut archive, "[Content_Types].xml");
        assert!(content_types.contains(r#"PartName="/ppt/slides/slide2.xml""#));
        assert!(content_types.contains(r#"PartName="/ppt/notesSlides/notesSlide2.xml""#));
        assert!(!content_types.contains(r#"PartName="/ppt/notesSlides/notesSlide1.xml""#));

        let core = read_file(&mut archive, "docProps/core.xml");
        assert!(core.contains("<dc:title>demo &amp; &lt;test&gt;</dc:title>"));
    }

    #[test]
    fn escape() {
        assert_eq!(escape_xml("a<b>&\"'\u{1}\tc"), "a&lt;b&gt;&amp;&quot;&apos;\tc");
    }
}
