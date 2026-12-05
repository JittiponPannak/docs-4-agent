//! `.docx` exporter built on `pulldown-cmark` + `docx-rs`.

use std::fs;
use std::io::Cursor;
use std::path::Path;

use anyhow::{Context, Result};
use docx_rs::{
    AlignmentType, BreakType, Docx, Paragraph, Run, RunFonts, Shading, ShdType, Style, StyleType,
};
use pulldown_cmark::{Event, HeadingLevel, Options, Parser, Tag, TagEnd};

use crate::merger::{clean_markdown_images, is_markdown_ext, LoadedBundle};

const MONO: &str = "Consolas";
const CODE_SHADE: &str = "F3F4F6";
const INDENT_STEP: i32 = 360;

fn mono_fonts() -> RunFonts {
    RunFonts::new().ascii(MONO).hi_ansi(MONO).cs(MONO).east_asia(MONO)
}

fn register_styles(docx: Docx) -> Docx {
    let heading = |id: &str, name: &str, size: usize, lvl: usize| {
        Style::new(id, StyleType::Paragraph)
            .name(name)
            .bold()
            .size(size)
            .outline_lvl(lvl)
    };
    docx.add_style(Style::new("Title", StyleType::Paragraph).name("Title").bold().size(52))
        .add_style(heading("Heading1", "heading 1", 36, 0))
        .add_style(heading("Heading2", "heading 2", 30, 1))
        .add_style(heading("Heading3", "heading 3", 26, 2))
        .add_style(heading("Heading4", "heading 4", 24, 3))
        .add_style(
            Style::new("CodeBlock", StyleType::Paragraph)
                .name("CodeBlock")
                .fonts(mono_fonts())
                .size(19),
        )
}

fn code_run(text: &str) -> Run {
    Run::new()
        .add_text(text)
        .fonts(mono_fonts())
        .size(19)
        .shading(Shading::new().shd_type(ShdType::Clear).fill(CODE_SHADE))
}

fn code_paragraph(line: &str, indent: i32) -> Paragraph {
    Paragraph::new()
        .style("CodeBlock")
        .indent(Some(indent), None, None, None)
        .add_run(code_run(line))
}

/// Monospace rendering for non-Markdown files; every line is preserved verbatim.
fn plain_text_paragraphs(content: &str) -> Vec<Paragraph> {
    content
        .lines()
        .map(|l| code_paragraph(l, INDENT_STEP))
        .collect()
}

struct ListState {
    ordered: bool,
    next: u64,
}

struct Pending {
    style: Option<&'static str>,
    indent: i32,
    runs: Vec<Run>,
}

struct MdConverter {
    out: Vec<Paragraph>,
    cur: Option<Pending>,
    bold: usize,
    italic: usize,
    strike: usize,
    quote_depth: i32,
    lists: Vec<ListState>,
    pending_marker: Option<String>,
    in_code_block: bool,
    code_buf: String,
    cell_idx: usize,
}

impl MdConverter {
    fn new() -> Self {
        MdConverter {
            out: Vec::new(),
            cur: None,
            bold: 0,
            italic: 0,
            strike: 0,
            quote_depth: 0,
            lists: Vec::new(),
            pending_marker: None,
            in_code_block: false,
            code_buf: String::new(),
            cell_idx: 0,
        }
    }

    fn base_indent(&self) -> i32 {
        (self.lists.len() as i32 + self.quote_depth) * INDENT_STEP
    }

    fn begin(&mut self, style: Option<&'static str>) {
        self.flush();
        let indent = if style.is_some() { 0 } else { self.base_indent() };
        self.cur = Some(Pending {
            style,
            indent,
            runs: Vec::new(),
        });
        if style.is_none() {
            if let Some(marker) = self.pending_marker.take() {
                self.push_run(Run::new().add_text(marker));
            }
        }
    }

    fn ensure_para(&mut self) {
        if self.cur.is_none() {
            self.begin(None);
        }
    }

    fn push_run(&mut self, run: Run) {
        if let Some(p) = self.cur.as_mut() {
            p.runs.push(run);
        }
    }

    fn flush(&mut self) {
        if let Some(p) = self.cur.take() {
            let mut para = Paragraph::new();
            if let Some(s) = p.style {
                para = para.style(s);
            }
            if p.indent > 0 {
                para = para.indent(Some(p.indent), None, None, None);
            }
            for r in p.runs {
                para = para.add_run(r);
            }
            self.out.push(para);
        }
    }

    fn text_run(&self, text: &str) -> Run {
        let mut r = Run::new().add_text(text);
        if self.bold > 0 {
            r = r.bold();
        }
        if self.italic > 0 {
            r = r.italic();
        }
        if self.strike > 0 {
            r = r.strike();
        }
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
                self.out.push(code_paragraph(line.trim_end_matches('\r'), indent));
            }
        }
    }

    fn handle(&mut self, event: Event<'_>) {
        match event {
            Event::Start(tag) => match tag {
                Tag::Heading { level, .. } => {
                    let style = match level {
                        HeadingLevel::H1 => "Heading2",
                        HeadingLevel::H2 => "Heading3",
                        _ => "Heading4",
                    };
                    self.begin(Some(style));
                }
                Tag::Paragraph => self.begin(None),
                Tag::BlockQuote(_) => {
                    self.flush();
                    self.quote_depth += 1;
                }
                Tag::CodeBlock(_) => {
                    self.flush();
                    self.in_code_block = true;
                    self.code_buf.clear();
                }
                Tag::List(start) => {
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
                Tag::Table(_) => self.flush(),
                Tag::TableHead | Tag::TableRow => {
                    self.begin(None);
                    self.cell_idx = 0;
                }
                Tag::TableCell => {
                    if self.cell_idx > 0 {
                        self.push_run(Run::new().add_text(" | "));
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
                TagEnd::Table | TagEnd::TableHead | TagEnd::TableRow => self.flush(),
                _ => {}
            },
            Event::Text(t) => {
                if self.in_code_block {
                    self.code_buf.push_str(&t);
                } else {
                    self.ensure_para();
                    let run = self.text_run(&t);
                    self.push_run(run);
                }
            }
            Event::Code(t) => {
                self.ensure_para();
                self.push_run(code_run(&t));
            }
            Event::Html(t) | Event::InlineHtml(t) => {
                if self.in_code_block {
                    self.code_buf.push_str(&t);
                } else {
                    self.ensure_para();
                    self.push_run(code_run(t.trim_end_matches('\n')));
                }
            }
            Event::SoftBreak => {
                if self.in_code_block {
                    self.code_buf.push('\n');
                } else {
                    self.ensure_para();
                    self.push_run(Run::new().add_text(" "));
                }
            }
            Event::HardBreak => {
                self.ensure_para();
                self.push_run(Run::new().add_break(BreakType::TextWrapping));
            }
            Event::Rule => {
                self.flush();
                self.out.push(
                    Paragraph::new()
                        .align(AlignmentType::Center)
                        .add_run(Run::new().add_text("\u{2500}".repeat(24))),
                );
            }
            Event::TaskListMarker(done) => {
                self.ensure_para();
                self.push_run(Run::new().add_text(if done { "\u{2611} " } else { "\u{2610} " }));
            }
            _ => {}
        }
    }

    fn finish(mut self) -> Vec<Paragraph> {
        self.flush();
        self.out
    }
}

fn markdown_paragraphs(content: &str) -> Vec<Paragraph> {
    let opts = Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TABLES | Options::ENABLE_TASKLISTS;
    let mut conv = MdConverter::new();
    for ev in Parser::new_ext(content, opts) {
        conv.handle(ev);
    }
    conv.finish()
}

pub fn build_docx(bundle: &LoadedBundle) -> Docx {
    let mut docx = register_styles(Docx::new());
    docx = docx.add_paragraph(
        Paragraph::new()
            .style("Title")
            .add_run(Run::new().add_text(&bundle.bundle_name)),
    );
    if bundle.include_file_index && !bundle.documents.is_empty() {
        docx = docx.add_paragraph(
            Paragraph::new()
                .style("Heading1")
                .add_run(Run::new().add_text(format!("Bundled Files ({})", bundle.documents.len()))),
        );
        for doc in &bundle.documents {
            docx = docx.add_paragraph(
                Paragraph::new()
                    .indent(Some(INDENT_STEP), None, None, None)
                    .add_run(Run::new().add_text(format!("{}. {}", doc.index, doc.relative_path))),
            );
        }
    }
    for doc in &bundle.documents {
        docx = docx.add_paragraph(
            Paragraph::new()
                .style("Heading1")
                .add_run(Run::new().add_text(format!("File: {}", doc.relative_path))),
        );
        let paragraphs = if is_markdown_ext(&doc.extension) {
            if bundle.strip_html_images {
                markdown_paragraphs(&clean_markdown_images(&doc.content))
            } else {
                markdown_paragraphs(&doc.content)
            }
        } else {
            plain_text_paragraphs(&doc.content)
        };
        for p in paragraphs {
            docx = docx.add_paragraph(p);
        }
    }
    docx
}

pub fn render_docx_bytes(bundle: &LoadedBundle) -> Result<Vec<u8>> {
    let mut cursor = Cursor::new(Vec::new());
    build_docx(bundle)
        .build()
        .pack(&mut cursor)
        .map_err(|e| anyhow::anyhow!("failed to pack .docx: {e}"))?;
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
    use std::path::PathBuf;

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

    #[test]
    fn docx_has_headings_styles_and_monospace() {
        let b = sample();
        let bytes = render_docx_bytes(&b).unwrap();
        assert!(bytes.len() > 100);
        assert_eq!(&bytes[..2], b"PK");

        let json = docx_rs::read_docx(&bytes).unwrap().json();
        for needle in [
            "\"Title\"",
            "\"Heading1\"",
            "\"Heading2\"",
            "\"Heading3\"",
            "\"Heading4\"",
            "Consolas",
            "File: README.md",
            "File: cfg/schema.xml",
            "<child/>",
            "nested",
        ] {
            assert!(json.contains(needle), "missing {needle}");
        }
    }

    #[test]
    fn docx_file_index_toggle() {
        let mut b = sample();
        let json = docx_rs::read_docx(&render_docx_bytes(&b).unwrap()).unwrap().json();
        assert!(json.contains("Bundled Files (2)"));
        assert!(json.contains("1. README.md"));
        assert!(json.contains("2. cfg/schema.xml"));
        b.include_file_index = false;
        let json = docx_rs::read_docx(&render_docx_bytes(&b).unwrap()).unwrap().json();
        assert!(!json.contains("Bundled Files"));
    }

    #[test]
    fn docx_strips_html_images_when_enabled() {
        let mut b = LoadedBundle {
            bundle_name: "b".into(),
            documents: vec![doc(1, "R.md", "md", "# <img src=\"a.png\" /> KaizerVibe\n")],
            ..Default::default()
        };
        let json = docx_rs::read_docx(&render_docx_bytes(&b).unwrap()).unwrap().json();
        assert!(json.contains("KaizerVibe"));
        assert!(!json.contains("a.png"));
        b.strip_html_images = false;
        let json = docx_rs::read_docx(&render_docx_bytes(&b).unwrap()).unwrap().json();
        assert!(json.contains("a.png"));
    }

    #[test]
    fn export_writes_file() {
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("nested/out.docx");
        export_docx(&sample(), &out).unwrap();
        assert!(out.metadata().unwrap().len() > 100);
    }
}
