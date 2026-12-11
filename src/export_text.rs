//! Merged Markdown and agent-structured XML exporters.

use std::fs;
use std::io::Cursor;
use std::path::Path;

use anyhow::{Context, Result};
use quick_xml::events::{BytesCData, BytesDecl, BytesEnd, BytesStart, BytesText, Event};
use quick_xml::Writer;

use crate::merger::{
    clean_markdown_images, fence_of, is_markdown_ext, sanitize_xml_text, LoadedBundle,
};

/// Returns the shifted heading line if `line` is an ATX heading.
fn shift_atx_heading(line: &str) -> Option<String> {
    let indent = line.len() - line.trim_start_matches(' ').len();
    if indent > 3 {
        return None;
    }
    let rest = &line[indent..];
    let hashes = rest.chars().take_while(|c| *c == '#').count();
    if hashes == 0 || hashes > 6 {
        return None;
    }
    let after = &rest[hashes..];
    if !(after.is_empty() || after.starts_with(' ') || after.starts_with('\t')) {
        return None;
    }
    let new_level = (hashes + 1).min(6);
    Some(format!("{}{}{}", &line[..indent], "#".repeat(new_level), after))
}

/// Shifts ATX headings down one level outside fenced code blocks.
pub fn shift_markdown_headings(content: &str) -> String {
    let mut out = String::with_capacity(content.len() + 64);
    let mut open_fence: Option<(char, usize)> = None;
    for segment in content.split_inclusive('\n') {
        let (line, ending) = match segment.strip_suffix('\n') {
            Some(l) => match l.strip_suffix('\r') {
                Some(l2) => (l2, "\r\n"),
                None => (l, "\n"),
            },
            None => (segment, ""),
        };
        let mut handled = false;
        if let Some((ch, len)) = fence_of(line) {
            match open_fence {
                None => {
                    open_fence = Some((ch, len));
                }
                Some((oc, ol)) => {
                    // Closing fence: same char, at least as long, no info string.
                    let trimmed = line.trim();
                    if ch == oc && len >= ol && trimmed.chars().all(|c| c == ch) {
                        open_fence = None;
                    }
                }
            }
        } else if open_fence.is_none() {
            if let Some(shifted) = shift_atx_heading(line) {
                out.push_str(&shifted);
                out.push_str(ending);
                handled = true;
            }
        }
        if !handled {
            out.push_str(line);
            out.push_str(ending);
        }
    }
    out
}

fn longest_backtick_run(s: &str) -> usize {
    let mut best = 0;
    let mut cur = 0;
    for c in s.chars() {
        if c == '`' {
            cur += 1;
            best = best.max(cur);
        } else {
            cur = 0;
        }
    }
    best
}

pub fn render_merged_markdown(bundle: &LoadedBundle) -> String {
    let mut out = String::new();
    if bundle.include_file_index && !bundle.documents.is_empty() {
        out.push_str(&format!("# Bundled Files ({})\n\n", bundle.documents.len()));
        for doc in &bundle.documents {
            out.push_str(&format!("{}. `{}`\n", doc.index, doc.relative_path));
        }
        out.push_str("\n---\n\n");
    }
    for (i, doc) in bundle.documents.iter().enumerate() {
        if i > 0 {
            out.push('\n');
        }
        out.push_str(&format!("# File: {}\n\n", doc.relative_path));
        if is_markdown_ext(&doc.extension) {
            let body = if bundle.strip_html_images {
                shift_markdown_headings(&clean_markdown_images(&doc.content))
            } else {
                shift_markdown_headings(&doc.content)
            };
            out.push_str(&body);
            if !body.ends_with('\n') {
                out.push('\n');
            }
        } else {
            let fence = "`".repeat(longest_backtick_run(&doc.content).max(2) + 1);
            let lang = if doc.extension.is_empty() {
                "text"
            } else {
                doc.extension.as_str()
            };
            out.push_str(&format!("{}{}\n", fence, lang));
            out.push_str(&doc.content);
            if !doc.content.ends_with('\n') {
                out.push('\n');
            }
            out.push_str(&fence);
            out.push('\n');
        }
    }
    out
}

pub fn export_markdown(bundle: &LoadedBundle, output_path: &Path) -> Result<()> {
    write_text_file(output_path, &render_merged_markdown(bundle))
}

fn write_text_file(output_path: &Path, text: &str) -> Result<()> {
    if let Some(parent) = output_path.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("failed to create {}", parent.display()))?;
    }
    fs::write(output_path, text)
        .with_context(|| format!("failed to write {}", output_path.display()))
}

/// Splits content so a literal `]]>` never appears inside a single CDATA section.
fn split_cdata(content: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut rest = content;
    while let Some(pos) = rest.find("]]>") {
        // Keep "]]" in this chunk, move ">" to the next chunk.
        parts.push(&rest[..pos + 2]);
        rest = &rest[pos + 2..];
    }
    parts.push(rest);
    parts
}

pub fn render_agent_xml(bundle: &LoadedBundle) -> Result<String> {
    let mut w = Writer::new(Cursor::new(Vec::new()));
    w.write_event(Event::Decl(BytesDecl::new("1.0", Some("UTF-8"), None)))?;
    w.write_event(Event::Text(BytesText::new("\n")))?;

    let mut root = BytesStart::new("documents");
    let clean_bundle_name = sanitize_xml_text(&bundle.bundle_name);
    root.push_attribute(("bundle", clean_bundle_name.as_ref()));
    let count = bundle.documents.len().to_string();
    root.push_attribute(("count", count.as_str()));
    w.write_event(Event::Start(root))?;

    if bundle.include_file_index {
        w.write_event(Event::Text(BytesText::new("\n  ")))?;
        w.write_event(Event::Start(BytesStart::new("manifest")))?;
        for doc in &bundle.documents {
            w.write_event(Event::Text(BytesText::new("\n    ")))?;
            let mut entry = BytesStart::new("entry");
            let index = doc.index.to_string();
            let clean_path = sanitize_xml_text(&doc.relative_path);
            entry.push_attribute(("index", index.as_str()));
            entry.push_attribute(("path", clean_path.as_ref()));
            w.write_event(Event::Empty(entry))?;
        }
        w.write_event(Event::Text(BytesText::new("\n  ")))?;
        w.write_event(Event::End(BytesEnd::new("manifest")))?;
    }

    for doc in &bundle.documents {
        w.write_event(Event::Text(BytesText::new("\n  ")))?;
        let mut el = BytesStart::new("document");
        let index = doc.index.to_string();
        let clean_path = sanitize_xml_text(&doc.relative_path);
        el.push_attribute(("index", index.as_str()));
        el.push_attribute(("path", clean_path.as_ref()));
        w.write_event(Event::Start(el))?;
        let clean_content = sanitize_xml_text(&doc.content);
        for part in split_cdata(&clean_content) {
            w.write_event(Event::CData(BytesCData::new(part)))?;
        }
        w.write_event(Event::End(BytesEnd::new("document")))?;
    }
    w.write_event(Event::Text(BytesText::new("\n")))?;
    w.write_event(Event::End(BytesEnd::new("documents")))?;
    w.write_event(Event::Text(BytesText::new("\n")))?;

    let bytes = w.into_inner().into_inner();
    Ok(String::from_utf8(bytes)?)
}

pub fn export_xml(bundle: &LoadedBundle, output_path: &Path) -> Result<()> {
    write_text_file(output_path, &render_agent_xml(bundle)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::merger::LoadedDocument;
    use quick_xml::Reader;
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

    fn bundle(docs: Vec<LoadedDocument>) -> LoadedBundle {
        LoadedBundle {
            bundle_name: "my <bundle> & \"co\"".into(),
            documents: docs,
            ..Default::default()
        }
    }

    #[test]
    fn shifts_headings_outside_code_only() {
        let src = "# Title\ntext\n```bash\n# comment\n```\n## Sub\n~~~\n# also code\n~~~\n###### Six\n#hashtag\n";
        let out = shift_markdown_headings(src);
        assert_eq!(
            out,
            "## Title\ntext\n```bash\n# comment\n```\n### Sub\n~~~\n# also code\n~~~\n###### Six\n#hashtag\n"
        );
    }

    #[test]
    fn longer_fence_not_closed_by_shorter() {
        let src = "````md\n```\n# inner\n```\n# still code\n````\n# real\n";
        let out = shift_markdown_headings(src);
        assert_eq!(out, "````md\n```\n# inner\n```\n# still code\n````\n## real\n");
    }

    #[test]
    fn preserves_crlf() {
        assert_eq!(shift_markdown_headings("# A\r\nb\r\n"), "## A\r\nb\r\n");
    }

    #[test]
    fn merged_markdown_layout() {
        let b = bundle(vec![
            doc(1, "README.md", "md", "# Hello\nworld"),
            doc(2, "cfg/a.xml", "xml", "<a>```</a>\n"),
        ]);
        let md = render_merged_markdown(&b);
        assert!(md.starts_with(
            "# Bundled Files (2)\n\n1. `README.md`\n2. `cfg/a.xml`\n\n---\n\n# File: README.md\n\n## Hello\nworld\n"
        ));
        assert!(md.contains("# File: cfg/a.xml\n\n````xml\n<a>```</a>\n````\n"));
    }

    #[test]
    fn merged_markdown_without_index() {
        let mut b = bundle(vec![doc(1, "README.md", "md", "# Hello\nworld")]);
        b.include_file_index = false;
        let md = render_merged_markdown(&b);
        assert!(md.starts_with("# File: README.md\n\n## Hello\nworld\n"));
        assert!(!md.contains("Bundled Files"));
    }

    #[test]
    fn markdown_strips_images_before_heading_shift() {
        let src = "# <img src=\"a.png\" /> Title\n\n[![CI](https://x/badge.svg)](https://x)\n\n```html\n<img src=\"keep\">\n```\n";
        let mut b = bundle(vec![doc(1, "README.md", "md", src)]);
        b.include_file_index = false;
        let md = render_merged_markdown(&b);
        assert!(md.contains("## Title\n"));
        assert!(!md.contains("badge.svg"));
        assert!(md.contains("<img src=\"keep\">"));

        b.strip_html_images = false;
        let md = render_merged_markdown(&b);
        assert!(md.contains("## <img src=\"a.png\" /> Title"));
        assert!(md.contains("badge.svg"));
    }

    #[test]
    fn xml_manifest_count_and_untouched_cdata() {
        let raw = "# T <img src=\"a.png\">\n![](x.png)\n";
        let mut b = bundle(vec![doc(1, "a.md", "md", raw), doc(2, "b.txt", "txt", "x")]);
        let xml = render_agent_xml(&b).unwrap();
        assert!(xml.contains("count=\"2\""));
        assert!(xml.contains("<manifest>"));
        assert!(xml.contains("<entry index=\"1\" path=\"a.md\"/>"));
        assert!(xml.contains(&format!("<![CDATA[{raw}]]>")));
        assert!(xml.find("<manifest>").unwrap() < xml.find("<document ").unwrap());

        b.include_file_index = false;
        let xml = render_agent_xml(&b).unwrap();
        assert!(xml.contains("count=\"2\""));
        assert!(!xml.contains("<manifest>"));
    }

    #[test]
    fn xml_round_trip_with_cdata_split() {
        let tricky = "a ]]> b <tag attr=\"1\"> & ]]>]]> end";
        let b = bundle(vec![
            doc(1, "a&b.md", "md", "# plain"),
            doc(2, "x.txt", "txt", tricky),
        ]);
        let xml = render_agent_xml(&b).unwrap();
        assert!(xml.starts_with("<?xml version=\"1.0\" encoding=\"UTF-8\"?>"));

        let mut reader = Reader::from_str(&xml);
        let mut texts: Vec<String> = Vec::new();
        let mut current = String::new();
        let mut in_doc = false;
        let mut paths = Vec::new();
        let mut bundle_attr = String::new();
        loop {
            match reader.read_event().unwrap() {
                Event::Start(e) if e.name().as_ref() == "documents" => {
                    for a in e.attributes().flatten() {
                        if a.key.as_ref() == "bundle" {
                            bundle_attr = a.normalized_value(quick_xml::XmlVersion::Implicit1_0).unwrap().to_string();
                        }
                    }
                }
                Event::Start(e) if e.name().as_ref() == "document" => {
                    in_doc = true;
                    current.clear();
                    for a in e.attributes().flatten() {
                        if a.key.as_ref() == "path" {
                            paths.push(a.normalized_value(quick_xml::XmlVersion::Implicit1_0).unwrap().to_string());
                        }
                    }
                }
                Event::CData(c) if in_doc => {
                    current.push_str(&c.into_inner());
                }
                Event::End(e) if e.name().as_ref() == "document" => {
                    in_doc = false;
                    texts.push(current.clone());
                }
                Event::Eof => break,
                _ => {}
            }
        }
        assert_eq!(bundle_attr, "my <bundle> & \"co\"");
        assert_eq!(paths, vec!["a&b.md", "x.txt"]);
        assert_eq!(texts, vec!["# plain".to_string(), tricky.to_string()]);
    }

    #[test]
    fn xml_sanitizes_illegal_xml10_chars() {
        let b = LoadedBundle {
            bundle_name: "b\x00u\x07n\x0Cd\x1Bl\u{FFFE}e\u{FFFF}".into(),
            documents: vec![doc(
                1,
                "dir\x00/a\x07\x0C\x1B\u{FFFE}\u{FFFF}.txt",
                "txt",
                "ok\t\n\r\x00\x07\x0C\x1B\u{FFFE}\u{FFFF}]]\x00>end",
            )],
            ..Default::default()
        };
        let xml = render_agent_xml(&b).unwrap();
        for bad in ['\x00', '\x07', '\x0C', '\x1B', '\u{FFFE}', '\u{FFFF}'] {
            assert!(!xml.contains(bad), "unexpected illegal char {bad:?}");
        }

        let mut reader = Reader::from_str(&xml);
        let mut bundle_attr = String::new();
        let mut entry_path = String::new();
        let mut doc_path = String::new();
        let mut cdata = String::new();
        loop {
            match reader.read_event().unwrap() {
                Event::Start(e) if e.name().as_ref() == "documents" => {
                    for a in e.attributes().flatten() {
                        if a.key.as_ref() == "bundle" {
                            bundle_attr = a
                                .normalized_value(quick_xml::XmlVersion::Implicit1_0)
                                .unwrap()
                                .to_string();
                        }
                    }
                }
                Event::Empty(e) if e.name().as_ref() == "entry" => {
                    for a in e.attributes().flatten() {
                        if a.key.as_ref() == "path" {
                            entry_path = a
                                .normalized_value(quick_xml::XmlVersion::Implicit1_0)
                                .unwrap()
                                .to_string();
                        }
                    }
                }
                Event::Start(e) if e.name().as_ref() == "document" => {
                    for a in e.attributes().flatten() {
                        if a.key.as_ref() == "path" {
                            doc_path = a
                                .normalized_value(quick_xml::XmlVersion::Implicit1_0)
                                .unwrap()
                                .to_string();
                        }
                    }
                }
                Event::CData(c) => cdata.push_str(&c.into_inner()),
                Event::Eof => break,
                _ => {}
            }
        }
        assert_eq!(bundle_attr, "bundle");
        assert_eq!(entry_path, "dir/a.txt");
        assert_eq!(doc_path, "dir/a.txt");
        assert_eq!(cdata, "ok\t\n\r]]>end");
    }
}
