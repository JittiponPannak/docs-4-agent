//! `.docx` exporter built on `pulldown-cmark`, `quick-xml`, and `zip`.

use std::fs;
use std::io::{Cursor, Write};
use std::path::Path;

use anyhow::{Context, Result};
use pulldown_cmark::{Event, HeadingLevel, Options, Parser, Tag, TagEnd};
use quick_xml::events::{BytesDecl, BytesEnd, BytesStart, BytesText, Event as XmlEvent};
use quick_xml::Writer;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

use crate::merger::{clean_markdown_images, is_markdown_ext, sanitize_xml_text, LoadedBundle};

const MONO: &str = "Consolas";
const CODE_SHADE: &str = "F3F4F6";
const INDENT_STEP: i32 = 360;
const W_NS: &str = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";

const CONTENT_TYPES_XML: &str = concat!(
    r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>"#,
    r#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">"#,
    r#"<Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>"#,
    r#"<Default Extension="xml" ContentType="application/xml"/>"#,
    r#"<Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/>"#,
    r#"<Override PartName="/word/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.styles+xml"/>"#,
    r#"</Types>"#,
);

const ROOT_RELS_XML: &str = concat!(
    r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>"#,
    r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">"#,
    r#"<Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/>"#,
    r#"</Relationships>"#,
);

const DOCUMENT_RELS_XML: &str = concat!(
    r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>"#,
    r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">"#,
    r#"<Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/>"#,
    r#"</Relationships>"#,
);

enum RunContent {
    Text(String),
    Break,
}

struct DocRun {
    content: RunContent,
    bold: bool,
    italic: bool,
    strike: bool,
    monospace: bool,
    shade: bool,
}

impl DocRun {
    fn text(text: impl Into<String>) -> Self {
        Self {
            content: RunContent::Text(text.into()),
            bold: false,
            italic: false,
            strike: false,
            monospace: false,
            shade: false,
        }
    }

    fn code(text: impl Into<String>) -> Self {
        Self {
            content: RunContent::Text(text.into()),
            bold: false,
            italic: false,
            strike: false,
            monospace: true,
            shade: true,
        }
    }

    fn line_break() -> Self {
        Self {
            content: RunContent::Break,
            bold: false,
            italic: false,
            strike: false,
            monospace: false,
            shade: false,
        }
    }
}

struct DocParagraph {
    style: Option<&'static str>,
    indent: i32,
    align_center: bool,
    runs: Vec<DocRun>,
}

impl DocParagraph {
    fn styled(style: &'static str, text: impl Into<String>) -> Self {
        Self {
            style: Some(style),
            indent: 0,
            align_center: false,
            runs: vec![DocRun::text(text)],
        }
    }
}

fn code_paragraph(line: &str, indent: i32) -> DocParagraph {
    DocParagraph {
        style: Some("CodeBlock"),
        indent,
        align_center: false,
        runs: vec![DocRun::code(line)],
    }
}

/// Monospace rendering for non-Markdown files; every line is preserved verbatim.
fn plain_text_paragraphs(content: &str) -> Vec<DocParagraph> {
    content
        .lines()
        .map(|l| code_paragraph(l, INDENT_STEP))
        .collect()
}

struct ListState {
    ordered: bool,
    next: u64,
}

struct LinkState {
    dest_url: String,
    label: String,
}

struct ImageState {
    dest_url: String,
    alt: String,
}

struct Pending {
    style: Option<&'static str>,
    indent: i32,
    runs: Vec<DocRun>,
}

struct MdConverter {
    out: Vec<DocParagraph>,
    cur: Option<Pending>,
    bold: usize,
    italic: usize,
    strike: usize,
    quote_depth: i32,
    lists: Vec<ListState>,
    pending_marker: Option<String>,
    link_stack: Vec<LinkState>,
    image_stack: Vec<ImageState>,
    in_code_block: bool,
    code_buf: String,
    in_html_block: bool,
    html_buf: String,
    cell_idx: usize,
    strip_html_images: bool,
}

impl MdConverter {
    fn new(strip_html_images: bool) -> Self {
        MdConverter {
            out: Vec::new(),
            cur: None,
            bold: 0,
            italic: 0,
            strike: 0,
            quote_depth: 0,
            lists: Vec::new(),
            pending_marker: None,
            link_stack: Vec::new(),
            image_stack: Vec::new(),
            in_code_block: false,
            code_buf: String::new(),
            in_html_block: false,
            html_buf: String::new(),
            cell_idx: 0,
            strip_html_images,
        }
    }

    fn base_indent(&self) -> i32 {
        (self.lists.len() as i32 + self.quote_depth) * INDENT_STEP
    }

    fn begin(&mut self, style: Option<&'static str>) {
        self.flush();
        if style.is_some() {
            self.pending_marker = None;
        }
        let indent = if style.is_some() { 0 } else { self.base_indent() };
        self.cur = Some(Pending {
            style,
            indent,
            runs: Vec::new(),
        });
    }

    fn ensure_para(&mut self) {
        if self.cur.is_none() {
            self.begin(None);
        }
    }

    fn ensure_para_with_marker(&mut self) {
        self.ensure_para();
        if self.cur.as_ref().is_some_and(|p| p.style.is_none()) {
            if let Some(marker) = self.pending_marker.take() {
                self.push_run(DocRun::text(marker));
            }
        }
    }

    fn push_run(&mut self, run: DocRun) {
        if let Some(p) = self.cur.as_mut() {
            p.runs.push(run);
        }
    }

    fn push_multiline_code(&mut self, raw: &str) {
        let trimmed = raw.trim_end_matches(['\r', '\n']);
        if trimmed.is_empty() {
            return;
        }
        for (idx, line) in trimmed.split('\n').enumerate() {
            if idx > 0 {
                self.push_run(DocRun::line_break());
            }
            self.push_run(DocRun::code(line.trim_end_matches('\r')));
        }
    }

    fn flush(&mut self) {
        if let Some(p) = self.cur.take() {
            self.out.push(DocParagraph {
                style: p.style,
                indent: p.indent,
                align_center: false,
                runs: p.runs,
            });
        }
    }

    fn text_run(&self, text: &str) -> DocRun {
        let mut r = DocRun::text(text);
        r.bold = self.bold > 0;
        r.italic = self.italic > 0;
        r.strike = self.strike > 0;
        r
    }

    fn flush_code_block(&mut self) {
        let indent = self.base_indent() + INDENT_STEP;
        let code = std::mem::take(&mut self.code_buf);
        let trimmed = code.strip_suffix('\n').unwrap_or(&code);
        if trimmed.is_empty() {
            self.out.push(code_paragraph("", indent));
        } else {
            for line in trimmed.split('\n') {
                self.out
                    .push(code_paragraph(line.trim_end_matches('\r'), indent));
            }
        }
    }

    fn handle(&mut self, event: Event<'_>) {
        match event {
            Event::Start(tag) => match tag {
                Tag::Heading { level, .. } => {
                    self.pending_marker = None;
                    let style = match level {
                        HeadingLevel::H1 => "Heading2",
                        HeadingLevel::H2 => "Heading3",
                        _ => "Heading4",
                    };
                    self.begin(Some(style));
                }
                Tag::Paragraph => self.begin(None),
                Tag::BlockQuote(_) => {
                    self.pending_marker = None;
                    self.flush();
                    self.quote_depth += 1;
                }
                Tag::CodeBlock(_) => {
                    self.pending_marker = None;
                    self.flush();
                    self.in_code_block = true;
                    self.code_buf.clear();
                }
                Tag::HtmlBlock => {
                    self.flush();
                    self.in_html_block = true;
                    self.html_buf.clear();
                }
                Tag::List(start) => {
                    self.pending_marker = None;
                    self.flush();
                    self.lists.push(ListState {
                        ordered: start.is_some(),
                        next: start.unwrap_or(1),
                    });
                }
                Tag::Item => {
                    self.flush();
                    // Marker indentation sits one level shallower than item content.
                    let marker = match self.lists.last_mut() {
                        Some(l) if l.ordered => {
                            let m = format!("{}. ", l.next);
                            l.next += 1;
                            m
                        }
                        _ => "\u{2022} ".to_string(),
                    };
                    self.pending_marker = Some(marker);
                }
                Tag::Emphasis => self.italic += 1,
                Tag::Strong => self.bold += 1,
                Tag::Strikethrough => self.strike += 1,
                Tag::Link { dest_url, .. } => {
                    self.link_stack.push(LinkState {
                        dest_url: dest_url.into_string(),
                        label: String::new(),
                    });
                }
                Tag::Image { dest_url, .. } => {
                    self.image_stack.push(ImageState {
                        dest_url: dest_url.into_string(),
                        alt: String::new(),
                    });
                }
                Tag::Table(_) => {
                    self.pending_marker = None;
                    self.flush();
                }
                Tag::TableHead | Tag::TableRow => {
                    self.begin(None);
                    self.cell_idx = 0;
                }
                Tag::TableCell => {
                    if self.cell_idx > 0 {
                        self.push_run(DocRun::text(" | "));
                    }
                    self.cell_idx += 1;
                }
                _ => {}
            },
            Event::End(tag) => match tag {
                TagEnd::Heading(_) | TagEnd::Paragraph => self.flush(),
                TagEnd::BlockQuote(_) => {
                    self.flush();
                    self.quote_depth = (self.quote_depth - 1).max(0);
                }
                TagEnd::CodeBlock => {
                    self.in_code_block = false;
                    self.flush_code_block();
                }
                TagEnd::HtmlBlock => {
                    self.in_html_block = false;
                    let html = std::mem::take(&mut self.html_buf);
                    if !html.trim_end_matches(['\r', '\n']).is_empty() {
                        self.ensure_para_with_marker();
                        self.push_multiline_code(&html);
                        self.flush();
                    }
                }
                TagEnd::List(_) => {
                    self.flush();
                    self.lists.pop();
                }
                TagEnd::Item => {
                    self.flush();
                    self.pending_marker = None;
                }
                TagEnd::Emphasis => self.italic = self.italic.saturating_sub(1),
                TagEnd::Strong => self.bold = self.bold.saturating_sub(1),
                TagEnd::Strikethrough => self.strike = self.strike.saturating_sub(1),
                TagEnd::Link => {
                    if let Some(link) = self.link_stack.pop() {
                        let url = link.dest_url.trim();
                        let label = link.label.trim();
                        if !url.is_empty() {
                            if label.is_empty() {
                                self.ensure_para_with_marker();
                                let run = self.text_run(url);
                                self.push_run(run);
                            } else if label != url {
                                self.ensure_para_with_marker();
                                let run = self.text_run(&format!(" ({url})"));
                                self.push_run(run);
                            }
                        }
                    }
                }
                TagEnd::Image => {
                    if let Some(img) = self.image_stack.pop() {
                        let alt = img.alt.trim();
                        let url = img.dest_url.trim();
                        let rendered = if !self.strip_html_images {
                            match (!alt.is_empty(), !url.is_empty()) {
                                (true, true) => Some(format!("[Image: {alt} ({url})]")),
                                (true, false) => Some(format!("[Image: {alt}]")),
                                (false, true) => Some(format!("[Image: {url}]")),
                                (false, false) => Some("[Image]".to_string()),
                            }
                        } else if !alt.is_empty() {
                            Some(format!("[Image: {alt}]"))
                        } else {
                            None
                        };
                        if let Some(text) = rendered {
                            if let Some(outer_img) = self.image_stack.last_mut() {
                                outer_img.alt.push_str(&text);
                            } else {
                                if let Some(link) = self.link_stack.last_mut() {
                                    link.label.push_str(&text);
                                }
                                self.ensure_para_with_marker();
                                let run = self.text_run(&text);
                                self.push_run(run);
                            }
                        }
                    }
                }
                TagEnd::Table | TagEnd::TableHead | TagEnd::TableRow => self.flush(),
                _ => {}
            },
            Event::Text(t) => {
                if self.in_code_block {
                    self.code_buf.push_str(&t);
                } else if self.in_html_block {
                    self.html_buf.push_str(&t);
                } else if let Some(img) = self.image_stack.last_mut() {
                    img.alt.push_str(&t);
                } else {
                    if let Some(link) = self.link_stack.last_mut() {
                        link.label.push_str(&t);
                    }
                    self.ensure_para_with_marker();
                    let run = self.text_run(&t);
                    self.push_run(run);
                }
            }
            Event::Code(t) => {
                if let Some(img) = self.image_stack.last_mut() {
                    img.alt.push_str(&t);
                } else {
                    if let Some(link) = self.link_stack.last_mut() {
                        link.label.push_str(&t);
                    }
                    self.ensure_para_with_marker();
                    self.push_run(DocRun::code(t.as_ref()));
                }
            }
            Event::Html(t) => {
                if self.in_code_block {
                    self.code_buf.push_str(&t);
                } else if self.in_html_block {
                    self.html_buf.push_str(&t);
                } else if !t.trim_end_matches(['\r', '\n']).is_empty() {
                    self.flush();
                    self.ensure_para_with_marker();
                    self.push_multiline_code(&t);
                    self.flush();
                }
            }
            Event::InlineHtml(t) => {
                if self.in_code_block {
                    self.code_buf.push_str(&t);
                } else if let Some(img) = self.image_stack.last_mut() {
                    img.alt.push_str(&t);
                } else {
                    if let Some(link) = self.link_stack.last_mut() {
                        link.label.push_str(&t);
                    }
                    self.ensure_para_with_marker();
                    self.push_multiline_code(&t);
                }
            }
            Event::SoftBreak => {
                if self.in_code_block {
                    self.code_buf.push('\n');
                } else if self.in_html_block {
                    self.html_buf.push('\n');
                } else if let Some(img) = self.image_stack.last_mut() {
                    img.alt.push(' ');
                } else {
                    if let Some(link) = self.link_stack.last_mut() {
                        link.label.push(' ');
                    }
                    self.ensure_para_with_marker();
                    self.push_run(DocRun::text(" "));
                }
            }
            Event::HardBreak => {
                if let Some(img) = self.image_stack.last_mut() {
                    img.alt.push(' ');
                } else {
                    if let Some(link) = self.link_stack.last_mut() {
                        link.label.push(' ');
                    }
                    self.ensure_para_with_marker();
                    self.push_run(DocRun::line_break());
                }
            }
            Event::Rule => {
                self.pending_marker = None;
                self.flush();
                self.out.push(DocParagraph {
                    style: None,
                    indent: 0,
                    align_center: true,
                    runs: vec![DocRun::text("\u{2500}".repeat(24))],
                });
            }
            Event::TaskListMarker(done) => {
                if self.lists.last().map(|l| !l.ordered).unwrap_or(true) {
                    self.pending_marker = None;
                }
                self.ensure_para_with_marker();
                self.push_run(DocRun::text(if done { "\u{2611} " } else { "\u{2610} " }));
            }
            _ => {}
        }
    }

    fn finish(mut self) -> Vec<DocParagraph> {
        self.flush();
        self.out
    }
}

fn markdown_paragraphs(content: &str, strip_html_images: bool) -> Vec<DocParagraph> {
    let opts = Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TABLES | Options::ENABLE_TASKLISTS;
    let mut conv = MdConverter::new(strip_html_images);
    for ev in Parser::new_ext(content, opts) {
        conv.handle(ev);
    }
    conv.finish()
}

fn build_paragraphs(bundle: &LoadedBundle) -> Vec<DocParagraph> {
    let mut out = Vec::new();
    out.push(DocParagraph::styled("Title", &bundle.bundle_name));

    if bundle.include_file_index && !bundle.documents.is_empty() {
        out.push(DocParagraph::styled(
            "Heading1",
            format!("Bundled Files ({})", bundle.documents.len()),
        ));
        for doc in &bundle.documents {
            out.push(DocParagraph {
                style: None,
                indent: INDENT_STEP,
                align_center: false,
                runs: vec![DocRun::text(format!("{}. {}", doc.index, doc.relative_path))],
            });
        }
    }

    for doc in &bundle.documents {
        out.push(DocParagraph::styled(
            "Heading1",
            format!("File: {}", doc.relative_path),
        ));
        if is_markdown_ext(&doc.extension) {
            if bundle.strip_html_images {
                out.extend(markdown_paragraphs(
                    &clean_markdown_images(&doc.content),
                    true,
                ));
            } else {
                out.extend(markdown_paragraphs(&doc.content, false));
            }
        } else {
            out.extend(plain_text_paragraphs(&doc.content));
        }
    }

    out
}

fn write_empty_attr<W: Write>(
    w: &mut Writer<W>,
    tag: &str,
    attrs: &[(&str, &str)],
) -> Result<()> {
    let mut el = BytesStart::new(tag);
    for &(k, v) in attrs {
        el.push_attribute((k, v));
    }
    w.write_event(XmlEvent::Empty(el))?;
    Ok(())
}

fn write_mono_rfonts<W: Write>(w: &mut Writer<W>) -> Result<()> {
    write_empty_attr(
        w,
        "w:rFonts",
        &[
            ("w:ascii", MONO),
            ("w:hAnsi", MONO),
            ("w:cs", MONO),
            ("w:eastAsia", MONO),
        ],
    )
}

fn write_size<W: Write>(w: &mut Writer<W>, half_pts: &str) -> Result<()> {
    write_empty_attr(w, "w:sz", &[("w:val", half_pts)])?;
    write_empty_attr(w, "w:szCs", &[("w:val", half_pts)])
}

struct StyleSpec {
    id: &'static str,
    name: &'static str,
    default: bool,
    bold: bool,
    size_half_pts: Option<&'static str>,
    outline_lvl: Option<&'static str>,
    mono: bool,
}

fn write_style<W: Write>(w: &mut Writer<W>, spec: &StyleSpec) -> Result<()> {
    let mut style = BytesStart::new("w:style");
    style.push_attribute(("w:type", "paragraph"));
    style.push_attribute(("w:styleId", spec.id));
    if spec.default {
        style.push_attribute(("w:default", "1"));
    }
    w.write_event(XmlEvent::Start(style))?;

    write_empty_attr(w, "w:name", &[("w:val", spec.name)])?;
    w.write_event(XmlEvent::Empty(BytesStart::new("w:qFormat")))?;

    if let Some(lvl) = spec.outline_lvl {
        w.write_event(XmlEvent::Start(BytesStart::new("w:pPr")))?;
        write_empty_attr(w, "w:outlineLvl", &[("w:val", lvl)])?;
        w.write_event(XmlEvent::End(BytesEnd::new("w:pPr")))?;
    }

    if spec.mono || spec.bold || spec.size_half_pts.is_some() {
        w.write_event(XmlEvent::Start(BytesStart::new("w:rPr")))?;
        if spec.mono {
            write_mono_rfonts(w)?;
        }
        if spec.bold {
            w.write_event(XmlEvent::Empty(BytesStart::new("w:b")))?;
            w.write_event(XmlEvent::Empty(BytesStart::new("w:bCs")))?;
        }
        if let Some(sz) = spec.size_half_pts {
            write_size(w, sz)?;
        }
        w.write_event(XmlEvent::End(BytesEnd::new("w:rPr")))?;
    }

    w.write_event(XmlEvent::End(BytesEnd::new("w:style")))?;
    Ok(())
}

fn render_styles_xml() -> Result<Vec<u8>> {
    let mut w = Writer::new(Cursor::new(Vec::new()));
    w.write_event(XmlEvent::Decl(BytesDecl::new(
        "1.0",
        Some("UTF-8"),
        Some("yes"),
    )))?;

    let mut root = BytesStart::new("w:styles");
    root.push_attribute(("xmlns:w", W_NS));
    w.write_event(XmlEvent::Start(root))?;

    let specs = [
        StyleSpec {
            id: "Normal",
            name: "Normal",
            default: true,
            bold: false,
            size_half_pts: None,
            outline_lvl: None,
            mono: false,
        },
        StyleSpec {
            id: "Title",
            name: "Title",
            default: false,
            bold: true,
            size_half_pts: Some("52"),
            outline_lvl: None,
            mono: false,
        },
        StyleSpec {
            id: "Heading1",
            name: "heading 1",
            default: false,
            bold: true,
            size_half_pts: Some("36"),
            outline_lvl: Some("0"),
            mono: false,
        },
        StyleSpec {
            id: "Heading2",
            name: "heading 2",
            default: false,
            bold: true,
            size_half_pts: Some("30"),
            outline_lvl: Some("1"),
            mono: false,
        },
        StyleSpec {
            id: "Heading3",
            name: "heading 3",
            default: false,
            bold: true,
            size_half_pts: Some("26"),
            outline_lvl: Some("2"),
            mono: false,
        },
        StyleSpec {
            id: "Heading4",
            name: "heading 4",
            default: false,
            bold: true,
            size_half_pts: Some("24"),
            outline_lvl: Some("3"),
            mono: false,
        },
        StyleSpec {
            id: "CodeBlock",
            name: "CodeBlock",
            default: false,
            bold: false,
            size_half_pts: Some("19"),
            outline_lvl: None,
            mono: true,
        },
    ];
    for spec in &specs {
        write_style(&mut w, spec)?;
    }

    w.write_event(XmlEvent::End(BytesEnd::new("w:styles")))?;
    Ok(w.into_inner().into_inner())
}

fn write_run<W: Write>(w: &mut Writer<W>, run: &DocRun) -> Result<()> {
    w.write_event(XmlEvent::Start(BytesStart::new("w:r")))?;

    if run.monospace || run.bold || run.italic || run.strike || run.shade {
        w.write_event(XmlEvent::Start(BytesStart::new("w:rPr")))?;
        if run.monospace {
            write_mono_rfonts(w)?;
        }
        if run.bold {
            w.write_event(XmlEvent::Empty(BytesStart::new("w:b")))?;
            w.write_event(XmlEvent::Empty(BytesStart::new("w:bCs")))?;
        }
        if run.italic {
            w.write_event(XmlEvent::Empty(BytesStart::new("w:i")))?;
            w.write_event(XmlEvent::Empty(BytesStart::new("w:iCs")))?;
        }
        if run.strike {
            w.write_event(XmlEvent::Empty(BytesStart::new("w:strike")))?;
        }
        if run.monospace {
            write_size(w, "19")?;
        }
        if run.shade {
            write_empty_attr(
                w,
                "w:shd",
                &[
                    ("w:val", "clear"),
                    ("w:color", "auto"),
                    ("w:fill", CODE_SHADE),
                ],
            )?;
        }
        w.write_event(XmlEvent::End(BytesEnd::new("w:rPr")))?;
    }

    match &run.content {
        RunContent::Break => {
            w.write_event(XmlEvent::Empty(BytesStart::new("w:br")))?;
        }
        RunContent::Text(raw) => {
            let clean = sanitize_xml_text(raw);
            let mut t = BytesStart::new("w:t");
            t.push_attribute(("xml:space", "preserve"));
            w.write_event(XmlEvent::Start(t))?;
            w.write_event(XmlEvent::Text(BytesText::new(&clean)))?;
            w.write_event(XmlEvent::End(BytesEnd::new("w:t")))?;
        }
    }

    w.write_event(XmlEvent::End(BytesEnd::new("w:r")))?;
    Ok(())
}

fn write_paragraph<W: Write>(w: &mut Writer<W>, para: &DocParagraph) -> Result<()> {
    w.write_event(XmlEvent::Start(BytesStart::new("w:p")))?;

    if para.style.is_some() || para.indent > 0 || para.align_center {
        w.write_event(XmlEvent::Start(BytesStart::new("w:pPr")))?;
        if let Some(style) = para.style {
            write_empty_attr(w, "w:pStyle", &[("w:val", style)])?;
        }
        if para.indent > 0 {
            let left = para.indent.to_string();
            write_empty_attr(w, "w:ind", &[("w:left", left.as_str())])?;
        }
        if para.align_center {
            write_empty_attr(w, "w:jc", &[("w:val", "center")])?;
        }
        w.write_event(XmlEvent::End(BytesEnd::new("w:pPr")))?;
    }

    for run in &para.runs {
        write_run(w, run)?;
    }

    w.write_event(XmlEvent::End(BytesEnd::new("w:p")))?;
    Ok(())
}

fn render_document_xml(paragraphs: &[DocParagraph]) -> Result<Vec<u8>> {
    let mut w = Writer::new(Cursor::new(Vec::new()));
    w.write_event(XmlEvent::Decl(BytesDecl::new(
        "1.0",
        Some("UTF-8"),
        Some("yes"),
    )))?;

    let mut doc = BytesStart::new("w:document");
    doc.push_attribute(("xmlns:w", W_NS));
    w.write_event(XmlEvent::Start(doc))?;
    w.write_event(XmlEvent::Start(BytesStart::new("w:body")))?;

    for para in paragraphs {
        write_paragraph(&mut w, para)?;
    }

    w.write_event(XmlEvent::Empty(BytesStart::new("w:sectPr")))?;
    w.write_event(XmlEvent::End(BytesEnd::new("w:body")))?;
    w.write_event(XmlEvent::End(BytesEnd::new("w:document")))?;
    Ok(w.into_inner().into_inner())
}

pub fn render_docx_bytes(bundle: &LoadedBundle) -> Result<Vec<u8>> {
    let paragraphs = build_paragraphs(bundle);
    let styles_xml = render_styles_xml()?;
    let document_xml = render_document_xml(&paragraphs)?;

    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);

    for (name, data) in [
        ("[Content_Types].xml", CONTENT_TYPES_XML.as_bytes()),
        ("_rels/.rels", ROOT_RELS_XML.as_bytes()),
        ("word/_rels/document.xml.rels", DOCUMENT_RELS_XML.as_bytes()),
        ("word/styles.xml", styles_xml.as_slice()),
        ("word/document.xml", document_xml.as_slice()),
    ] {
        zip.start_file(name, opts)
            .with_context(|| format!("failed to start .docx entry {name}"))?;
        zip.write_all(data)
            .with_context(|| format!("failed to write .docx entry {name}"))?;
    }

    let cursor = zip.finish().context("failed to finalize .docx archive")?;
    Ok(cursor.into_inner())
}

pub fn export_docx(bundle: &LoadedBundle, output_path: &Path) -> Result<()> {
    if let Some(parent) = output_path.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("failed to create {}", parent.display()))?;
    }
    let bytes = render_docx_bytes(bundle)?;
    fs::write(output_path, bytes)
        .with_context(|| format!("failed to write {}", output_path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::merger::LoadedDocument;
    use quick_xml::Reader;
    use std::io::Read;
    use std::path::PathBuf;
    use zip::ZipArchive;

    fn doc(index: usize, path: &str, ext: &str, content: &str) -> LoadedDocument {
        LoadedDocument {
            index,
            relative_path: path.into(),
            absolute_path: PathBuf::from(path),
            extension: ext.into(),
            content: content.into(),
            byte_len: content.len() as u64,
        }
    }

    fn sample() -> LoadedBundle {
        LoadedBundle {
            bundle_name: "sample-bundle".into(),
            documents: vec![
                doc(
                    1,
                    "README.md",
                    "md",
                    "# Top\n\nSome **bold** and *italic* and `code`.\n\n## Sub\n\n### Deep\n\n- one\n- two\n  1. nested\n\n```rust\nfn main() {}\n```\n\n| a | b |\n|---|---|\n| 1 | 2 |\n",
                ),
                doc(2, "cfg/schema.xml", "xml", "<root>\n  <child/>\n</root>\n"),
            ],
            ..Default::default()
        }
    }

    struct ParsedDocx {
        styles_raw: String,
        document_raw: String,
        style_ids: Vec<String>,
        para_styles: Vec<String>,
        paragraphs: Vec<String>,
        text_runs: Vec<String>,
        bold_count: usize,
        italic_count: usize,
        break_count: usize,
    }

    fn read_entry(archive: &mut ZipArchive<Cursor<&[u8]>>, name: &str) -> String {
        let mut entry = archive.by_name(name).unwrap();
        let mut out = String::new();
        entry.read_to_string(&mut out).unwrap();
        out
    }

    fn validate_xml(xml: &str) {
        let mut reader = Reader::from_str(xml);
        loop {
            match reader.read_event().unwrap() {
                XmlEvent::Eof => break,
                _ => {}
            }
        }
    }

    fn parse_docx_for_test(bytes: &[u8]) -> ParsedDocx {
        let mut archive = ZipArchive::new(Cursor::new(bytes)).unwrap();
        for expected in [
            "[Content_Types].xml",
            "_rels/.rels",
            "word/_rels/document.xml.rels",
            "word/styles.xml",
            "word/document.xml",
        ] {
            let xml = read_entry(&mut archive, expected);
            validate_xml(&xml);
        }

        let styles_raw = read_entry(&mut archive, "word/styles.xml");
        let document_raw = read_entry(&mut archive, "word/document.xml");

        let mut style_ids = Vec::new();
        let mut s_reader = Reader::from_str(&styles_raw);
        loop {
            match s_reader.read_event().unwrap() {
                XmlEvent::Start(e) if e.name().as_ref() == "w:style" => {
                    for a in e.attributes().flatten() {
                        if a.key.as_ref() == "w:styleId" {
                            style_ids.push(
                                a.normalized_value(quick_xml::XmlVersion::Implicit1_0)
                                    .unwrap()
                                    .into_owned(),
                            );
                        }
                    }
                }
                XmlEvent::Eof => break,
                _ => {}
            }
        }

        let mut para_styles = Vec::new();
        let mut paragraphs = Vec::new();
        let mut cur_para = String::new();
        let mut text_runs = Vec::new();
        let mut bold_count = 0;
        let mut italic_count = 0;
        let mut break_count = 0;
        let mut in_t = false;
        let mut d_reader = Reader::from_str(&document_raw);
        loop {
            match d_reader.read_event().unwrap() {
                XmlEvent::Start(e) if e.name().as_ref() == "w:p" => {
                    cur_para.clear();
                }
                XmlEvent::End(e) if e.name().as_ref() == "w:p" => {
                    paragraphs.push(std::mem::take(&mut cur_para));
                }
                XmlEvent::Start(e) if e.name().as_ref() == "w:t" => {
                    in_t = true;
                }
                XmlEvent::End(e) if e.name().as_ref() == "w:t" => {
                    in_t = false;
                }
                XmlEvent::Text(t) if in_t => {
                    let s = t.into_inner().into_owned();
                    cur_para.push_str(&s);
                    text_runs.push(s);
                }
                XmlEvent::GeneralRef(r) if in_t => {
                    if let Some(ch) = r.resolve_char_ref().unwrap() {
                        let s = ch.to_string();
                        cur_para.push_str(&s);
                        text_runs.push(s);
                    } else {
                        let entity = match r.into_inner().as_ref() {
                            "lt" => "<",
                            "gt" => ">",
                            "amp" => "&",
                            "quot" => "\"",
                            "apos" => "'",
                            other => panic!("unexpected entity &{other};"),
                        };
                        cur_para.push_str(entity);
                        text_runs.push(entity.to_string());
                    }
                }
                XmlEvent::Empty(e) => match e.name().as_ref() {
                    "w:pStyle" => {
                        for a in e.attributes().flatten() {
                            if a.key.as_ref() == "w:val" {
                                para_styles.push(
                                    a.normalized_value(quick_xml::XmlVersion::Implicit1_0)
                                        .unwrap()
                                        .into_owned(),
                                );
                            }
                        }
                    }
                    "w:b" => bold_count += 1,
                    "w:i" => italic_count += 1,
                    "w:br" => {
                        break_count += 1;
                        cur_para.push('\n');
                    }
                    _ => {}
                },
                XmlEvent::Eof => break,
                _ => {}
            }
        }

        ParsedDocx {
            styles_raw,
            document_raw,
            style_ids,
            para_styles,
            paragraphs,
            text_runs,
            bold_count,
            italic_count,
            break_count,
        }
    }

    #[test]
    fn docx_has_headings_styles_and_monospace() {
        let b = sample();
        let bytes = render_docx_bytes(&b).unwrap();
        assert!(bytes.len() > 100);
        assert_eq!(&bytes[..2], b"PK");

        let parsed = parse_docx_for_test(&bytes);
        for style in ["Normal", "Title", "Heading1", "Heading2", "Heading3", "Heading4", "CodeBlock"]
        {
            assert!(parsed.style_ids.iter().any(|s| s == style), "missing style {style}");
        }
        for used in ["Title", "Heading1", "Heading2", "Heading3", "Heading4", "CodeBlock"] {
            assert!(parsed.para_styles.iter().any(|s| s == used), "unused style {used}");
        }
        assert!(parsed.styles_raw.contains("Consolas"));
        assert!(parsed.document_raw.contains("Consolas"));
        assert!(parsed.bold_count >= 1);
        assert!(parsed.italic_count >= 1);

        let full_text = parsed.text_runs.concat();
        for needle in [
            "File: README.md",
            "File: cfg/schema.xml",
            "<child/>",
            "nested",
            "bold",
            "italic",
            "code",
        ] {
            assert!(full_text.contains(needle), "missing {needle}");
        }
    }

    #[test]
    fn docx_file_index_toggle() {
        let mut b = sample();
        let parsed = parse_docx_for_test(&render_docx_bytes(&b).unwrap());
        let text = parsed.text_runs.concat();
        assert!(text.contains("Bundled Files (2)"));
        assert!(text.contains("1. README.md"));
        assert!(text.contains("2. cfg/schema.xml"));

        b.include_file_index = false;
        let parsed = parse_docx_for_test(&render_docx_bytes(&b).unwrap());
        let text = parsed.text_runs.concat();
        assert!(!text.contains("Bundled Files"));
    }

    #[test]
    fn docx_strips_html_images_when_enabled() {
        let mut b = LoadedBundle {
            bundle_name: "b".into(),
            documents: vec![doc(1, "R.md", "md", "# <img src=\"a.png\" /> KaizerVibe\n")],
            ..Default::default()
        };
        let text = parse_docx_for_test(&render_docx_bytes(&b).unwrap())
            .text_runs
            .concat();
        assert!(text.contains("KaizerVibe"));
        assert!(!text.contains("a.png"));

        b.strip_html_images = false;
        let text = parse_docx_for_test(&render_docx_bytes(&b).unwrap())
            .text_runs
            .concat();
        assert!(text.contains("a.png"));
    }

    #[test]
    fn docx_sanitizes_control_chars_and_handles_breaks() {
        let b = LoadedBundle {
            bundle_name: "ctrl\x00test\x0C\x1B\u{FFFE}\u{FFFF}".into(),
            documents: vec![doc(
                1,
                "a\x00\x07\u{FFFE}.md",
                "md",
                "line1  \nline2 & <tag>\x07\x0C\x1B\u{FFFE}\u{FFFF}",
            )],
            ..Default::default()
        };
        let parsed = parse_docx_for_test(&render_docx_bytes(&b).unwrap());
        for bad in ['\x00', '\x07', '\x0C', '\x1B', '\u{FFFE}', '\u{FFFF}'] {
            assert!(
                !parsed.document_raw.contains(bad),
                "document.xml contains illegal XML 1.0 char {bad:?}"
            );
        }
        let text = parsed.text_runs.concat();
        assert!(text.contains("ctrltest"));
        assert!(text.contains("File: a.md"));
        assert!(text.contains("line1"));
        assert!(text.contains("line2 & <tag>"));
        assert_eq!(parsed.break_count, 1);
    }

    #[test]
    fn docx_renders_links_and_avoids_duplicate_autolinks() {
        let b = LoadedBundle {
            bundle_name: "links".into(),
            include_file_index: false,
            documents: vec![doc(
                1,
                "links.md",
                "md",
                "See [Rust **docs**](https://doc.rust-lang.org) and <https://example.com> and [](https://empty.test).\n",
            )],
            ..Default::default()
        };
        let parsed = parse_docx_for_test(&render_docx_bytes(&b).unwrap());
        let text = parsed.text_runs.concat();
        assert!(text.contains("Rust docs (https://doc.rust-lang.org)"));
        assert!(text.contains("https://example.com"));
        assert!(!text.contains("https://example.com (https://example.com)"));
        assert!(text.contains("https://empty.test"));
    }

    #[test]
    fn docx_renders_images_according_to_strip_setting() {
        let md = "Text ![Diagram](docs/arch.png) and ![](empty.png) and [![Badge](https://x/b.svg)](https://x.test).\n";
        let mut b = LoadedBundle {
            bundle_name: "imgs".into(),
            include_file_index: false,
            strip_html_images: false,
            documents: vec![doc(1, "img.md", "md", md)],
            ..Default::default()
        };
        let text_kept = parse_docx_for_test(&render_docx_bytes(&b).unwrap())
            .text_runs
            .concat();
        assert!(text_kept.contains("[Image: Diagram (docs/arch.png)]"));
        assert!(text_kept.contains("[Image: empty.png]"));
        assert!(text_kept.contains("[Image: Badge (https://x/b.svg)] (https://x.test)"));

        b.strip_html_images = true;
        let text_stripped = parse_docx_for_test(&render_docx_bytes(&b).unwrap())
            .text_runs
            .concat();
        assert!(text_stripped.contains("[Image: Diagram]"));
        assert!(!text_stripped.contains("docs/arch.png"));
        assert!(!text_stripped.contains("empty.png"));
    }

    #[test]
    fn docx_renders_task_lists_without_bullet_prefix() {
        let b = LoadedBundle {
            bundle_name: "tasks".into(),
            include_file_index: false,
            documents: vec![doc(
                1,
                "tasks.md",
                "md",
                "- [x] Done tight\n- [ ] Todo tight\n\n- [x] Done loose\n\n  continuation\n- Normal bullet\n",
            )],
            ..Default::default()
        };
        let parsed = parse_docx_for_test(&render_docx_bytes(&b).unwrap());
        let body_paras: Vec<&str> = parsed
            .paragraphs
            .iter()
            .skip(2)
            .map(|s| s.as_str())
            .collect();
        assert_eq!(
            body_paras,
            vec![
                "\u{2611} Done tight",
                "\u{2610} Todo tight",
                "\u{2611} Done loose",
                "continuation",
                "\u{2022} Normal bullet",
            ]
        );
    }

    #[test]
    fn docx_does_not_leak_pending_marker_across_blocks() {
        let b = LoadedBundle {
            bundle_name: "markers".into(),
            include_file_index: false,
            documents: vec![doc(
                1,
                "list.md",
                "md",
                "- # Heading inside item\n\n  Paragraph after heading\n\n- ```rust\n  let x = 1;\n  ```\n\n  Paragraph after code\n",
            )],
            ..Default::default()
        };
        let parsed = parse_docx_for_test(&render_docx_bytes(&b).unwrap());
        let body_paras: Vec<&str> = parsed
            .paragraphs
            .iter()
            .skip(2)
            .map(|s| s.as_str())
            .collect();
        assert_eq!(
            body_paras,
            vec![
                "Heading inside item",
                "Paragraph after heading",
                "let x = 1;",
                "Paragraph after code",
            ]
        );
    }

    #[test]
    fn docx_splits_multiline_html_with_breaks_and_flushes_blocks() {
        let b = LoadedBundle {
            bundle_name: "html".into(),
            include_file_index: false,
            strip_html_images: false,
            documents: vec![doc(
                1,
                "html.md",
                "md",
                "<div>\n  <span>hello</span>\n</div>\n\nAfter block.\n\nInline <span\nclass=\"x\">ok</span> end.\n",
            )],
            ..Default::default()
        };
        let parsed = parse_docx_for_test(&render_docx_bytes(&b).unwrap());
        assert!(!parsed.text_runs.iter().any(|r| r.contains('\n')));
        assert!(parsed.break_count >= 3);
        let body_paras: Vec<&str> = parsed
            .paragraphs
            .iter()
            .skip(2)
            .map(|s| s.as_str())
            .collect();
        assert_eq!(
            body_paras,
            vec![
                "<div>\n  <span>hello</span>\n</div>",
                "After block.",
                "Inline <span\nclass=\"x\">ok</span> end.",
            ]
        );
    }

    #[test]
    fn export_writes_file() {
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("nested/out.docx");
        export_docx(&sample(), &out).unwrap();
        assert!(out.metadata().unwrap().len() > 100);
    }
}
