//! Ordered file loader, row metadata for the UI and word/token estimator.

use std::borrow::Cow;
use std::fs;
use std::path::{Path, PathBuf};

use crate::manifest::Manifest;

#[derive(Debug, Clone)]
#[allow(dead_code)]
pub struct LoadedDocument {
    pub index: usize,
    pub relative_path: String,
    pub absolute_path: PathBuf,
    pub extension: String,
    pub content: String,
    pub byte_len: u64,
}

#[derive(Debug, Clone)]
pub struct FileRowInfo {
    pub relative_path: String,
    pub badge: String,
    pub size_bytes: Option<u64>,
    pub missing: bool,
}

#[derive(Debug, Clone)]
pub struct LoadedBundle {
    pub bundle_name: String,
    pub documents: Vec<LoadedDocument>,
    pub missing_files: Vec<String>,
    pub unreadable_files: Vec<(String, String)>,
    pub total_words: usize,
    pub approx_tokens: usize,
    pub include_file_index: bool,
    pub strip_html_images: bool,
}

impl Default for LoadedBundle {
    fn default() -> Self {
        LoadedBundle {
            bundle_name: String::new(),
            documents: Vec::new(),
            missing_files: Vec::new(),
            unreadable_files: Vec::new(),
            total_words: 0,
            approx_tokens: 0,
            include_file_index: true,
            strip_html_images: true,
        }
    }
}

pub fn is_markdown_ext(ext: &str) -> bool {
    matches!(ext.to_ascii_lowercase().as_str(), "md" | "markdown")
}

fn is_valid_xml_char(c: char) -> bool {
    matches!(c, '\t' | '\n' | '\r' | '\u{20}'..='\u{FFFD}' | '\u{10000}'..='\u{10FFFF}')
}

/// Strips characters illegal in XML 1.0 (`[\x00-\x08\x0B\x0C\x0E-\x1F\u{FFFE}\u{FFFF}]`),
/// preserving `\t`, `\n`, and `\r`.
pub fn sanitize_xml_text(s: &str) -> Cow<'_, str> {
    if s.chars().all(is_valid_xml_char) {
        return Cow::Borrowed(s);
    }
    Cow::Owned(s.chars().filter(|&c| is_valid_xml_char(c)).collect())
}

pub fn resolve_manifest_file(project_root: &Path, relative_path: &str) -> PathBuf {
    let p = Path::new(relative_path);
    if p.is_absolute() {
        p.to_path_buf()
    } else {
        project_root.join(relative_path)
    }
}

fn extension_of(relative_path: &str) -> String {
    Path::new(relative_path)
        .extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default()
}

pub fn inspect_manifest_files(project_root: Option<&Path>, files: &[String]) -> Vec<FileRowInfo> {
    files
        .iter()
        .map(|rel| {
            let ext = extension_of(rel);
            let badge = if ext.is_empty() {
                "TEXT".to_string()
            } else {
                ext.to_ascii_uppercase()
            };
            let meta = project_root.and_then(|r| fs::metadata(resolve_manifest_file(r, rel)).ok());
            let (size_bytes, missing) = match meta {
                Some(m) if m.is_file() => (Some(m.len()), false),
                _ => (None, true),
            };
            FileRowInfo {
                relative_path: rel.clone(),
                badge,
                size_bytes,
                missing,
            }
        })
        .collect()
}

pub fn format_human_size(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    let b = bytes as f64;
    if b < KB {
        format!("{} B", bytes)
    } else if b < MB {
        format!("{:.1} KB", b / KB)
    } else {
        format!("{:.1} MB", b / MB)
    }
}

pub fn estimate_words_and_tokens(text: &str) -> (usize, usize) {
    (
        text.split_whitespace().count(),
        text.chars().count().div_ceil(4),
    )
}

/// Converts CRLF and standalone CR line endings to LF.
pub fn normalize_line_endings(text: &str) -> String {
    if !text.contains('\r') {
        return text.to_string();
    }
    text.replace("\r\n", "\n").replace('\r', "\n")
}

/// Returns `Some((fence_char, fence_len))` if the line opens/closes a fenced code block.
pub(crate) fn fence_of(line: &str) -> Option<(char, usize)> {
    let indent = line.len() - line.trim_start_matches(' ').len();
    if indent > 3 {
        return None;
    }
    let rest = &line[indent..];
    let ch = rest.chars().next()?;
    if ch != '`' && ch != '~' {
        return None;
    }
    let len = rest.chars().take_while(|c| *c == ch).count();
    if len < 3 {
        return None;
    }
    // Backtick fences cannot have backticks in the info string.
    if ch == '`' && rest[len..].contains('`') {
        return None;
    }
    Some((ch, len))
}

/// Updates fence state for `line`; returns true when the line is a fence line or inside a fence.
fn track_fence(open: &mut Option<(char, usize)>, line: &str) -> bool {
    if let Some((ch, len)) = fence_of(line) {
        match *open {
            None => *open = Some((ch, len)),
            Some((oc, ol)) => {
                if ch == oc && len >= ol && line.trim().chars().all(|c| c == ch) {
                    *open = None;
                }
            }
        }
        return true;
    }
    open.is_some()
}

/// Parses a leading `open ... close` group with nesting; `s` must start with `open`.
fn balanced(s: &str, open: u8, close: u8) -> Option<(&str, usize)> {
    let bytes = s.as_bytes();
    if bytes.first() != Some(&open) {
        return None;
    }
    let mut depth = 0usize;
    let mut i = 0usize;
    while i < bytes.len() {
        let c = bytes[i];
        if c == b'\\'
            && i + 1 < bytes.len()
            && (matches!(bytes[i + 1], b'\\' | b'[' | b']' | b'(' | b')')
                || bytes[i + 1] == open
                || bytes[i + 1] == close)
        {
            i += 2;
            continue;
        }
        if c == open {
            depth += 1;
        } else if c == close {
            depth -= 1;
            if depth == 0 {
                return Some((&s[1..i], i + 1));
            }
        }
        i += 1;
    }
    None
}

/// Parses `![alt](url)` at the start of `s`; returns (alt, url, consumed_len).
fn parse_md_image(s: &str) -> Option<(&str, &str, usize)> {
    let rest = s.strip_prefix('!')?;
    let (alt, l1) = balanced(rest, b'[', b']')?;
    let (url, l2) = balanced(&rest[l1..], b'(', b')')?;
    Some((alt, url, 1 + l1 + l2))
}

/// Parses `[![alt](img)](link)` at the start of `s`; returns consumed_len.
fn parse_linked_image(s: &str) -> Option<usize> {
    let (inner, l1) = balanced(s, b'[', b']')?;
    let (_, _, img_len) = parse_md_image(inner)?;
    if img_len != inner.len() {
        return None;
    }
    let (_, l2) = balanced(&s[l1..], b'(', b')')?;
    Some(l1 + l2)
}

fn is_badge_noise(alt: &str, url: &str) -> bool {
    const INDICATORS: &[&str] = &[
        "shields.io",
        "badgen.net",
        "codecov.io",
        "coveralls.io",
        "travis-ci",
        "badge.svg",
        "/badge",
        "img.shields",
    ];
    let url = url.to_ascii_lowercase();
    alt.trim().is_empty() || INDICATORS.iter().any(|i| url.contains(i))
}

/// If the whole (trimmed) line consists only of Markdown images / linked-image badges, returns
/// one entry per item: `None` for noise to drop, `Some(text)` for a replacement.
fn parse_image_only_line(trimmed: &str) -> Option<Vec<Option<String>>> {
    let mut items = Vec::new();
    let mut pos = 0;
    loop {
        let rest = trimmed[pos..].trim_start();
        pos = trimmed.len() - rest.len();
        if rest.is_empty() {
            break;
        }
        if rest.starts_with("[![") {
            let len = parse_linked_image(rest)?;
            items.push(None);
            pos += len;
        } else if rest.starts_with("![") {
            let (alt, url, len) = parse_md_image(rest)?;
            if is_badge_noise(alt, url) {
                items.push(None);
            } else {
                items.push(Some(format!("[Image: {}]", alt.trim())));
            }
            pos += len;
        } else {
            return None;
        }
    }
    if items.is_empty() {
        None
    } else {
        Some(items)
    }
}

fn is_img_start(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() >= 4
        && b[..4].eq_ignore_ascii_case(b"<img")
        && (b.len() == 4 || b[4].is_ascii_whitespace() || b[4] == b'/' || b[4] == b'>')
}

/// Length of the `<img ...>` tag at the start of `s`, honoring quoted attribute values.
fn img_tag_len(s: &str) -> Option<usize> {
    let mut quote: Option<u8> = None;
    for (i, &c) in s.as_bytes().iter().enumerate().skip(4) {
        match quote {
            Some(q) => {
                if c == q {
                    quote = None;
                }
            }
            None => {
                if c == b'"' || c == b'\'' {
                    quote = Some(c);
                } else if c == b'>' {
                    return Some(i + 1);
                }
            }
        }
    }
    None
}

/// Removes `<img ...>` tags outside inline code spans.
/// Returns (text, changed, unterminated_tag_found).
fn strip_html_imgs(line: &str) -> (String, bool, bool) {
    let b = line.as_bytes();
    let mut out = String::with_capacity(line.len());
    let (mut last, mut i, mut changed) = (0usize, 0usize, false);
    while i < b.len() {
        match b[i] {
            b'`' => {
                let mut n = 0;
                while i + n < b.len() && b[i + n] == b'`' {
                    n += 1;
                }
                let mut j = i + n;
                let mut found = None;
                while j < b.len() {
                    if b[j] == b'`' {
                        let mut m = 0;
                        while j + m < b.len() && b[j + m] == b'`' {
                            m += 1;
                        }
                        if m == n {
                            found = Some(j + m);
                            break;
                        }
                        j += m;
                    } else {
                        j += 1;
                    }
                }
                i = found.unwrap_or(i + n);
            }
            b'<' if is_img_start(&line[i..]) => match img_tag_len(&line[i..]) {
                Some(len) => {
                    out.push_str(&line[last..i]);
                    i += len;
                    last = i;
                    changed = true;
                }
                None => return (line.to_string(), false, true),
            },
            _ => i += 1,
        }
    }
    out.push_str(&line[last..]);
    (out, changed, false)
}

/// True if `s` consists solely of HTML tags (no text).
fn only_html_tags(s: &str) -> bool {
    let mut rest = s.trim();
    if rest.is_empty() {
        return false;
    }
    while !rest.is_empty() {
        if !rest.starts_with('<') {
            return false;
        }
        match rest.find('>') {
            Some(end) => rest = rest[end + 1..].trim_start(),
            None => return false,
        }
    }
    true
}

fn collapse_spaces(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut prev_space = false;
    for c in s.chars() {
        if c == ' ' {
            if !prev_space {
                out.push(c);
            }
            prev_space = true;
        } else {
            out.push(c);
            prev_space = false;
        }
    }
    out
}

/// Parses a single standalone opening HTML tag `<tag ...>` on a line.
fn parse_opening_html_tag(line: &str) -> Option<String> {
    let trimmed = line.trim();
    if !trimmed.starts_with('<')
        || trimmed.starts_with("</")
        || trimmed.starts_with("<!")
        || trimmed.starts_with("<?")
        || !trimmed.ends_with('>')
        || trimmed.ends_with("/>")
    {
        return None;
    }
    let inner = &trimmed[1..trimmed.len() - 1];
    let bytes = inner.as_bytes();
    if bytes.is_empty() || !bytes[0].is_ascii_alphabetic() {
        return None;
    }
    let name_end = bytes
        .iter()
        .position(|b| !b.is_ascii_alphanumeric())
        .unwrap_or(bytes.len());
    if name_end < bytes.len() && !bytes[name_end].is_ascii_whitespace() {
        return None;
    }
    let mut quote: Option<u8> = None;
    for &b in &bytes[name_end..] {
        match quote {
            Some(q) => {
                if b == q {
                    quote = None;
                }
            }
            None => {
                if b == b'"' || b == b'\'' {
                    quote = Some(b);
                } else if b == b'>' {
                    return None;
                }
            }
        }
    }
    if quote.is_some() {
        return None;
    }
    Some(inner[..name_end].to_ascii_lowercase())
}

/// Parses a single standalone closing HTML tag `</tag>` on a line.
fn parse_closing_html_tag(line: &str) -> Option<String> {
    let trimmed = line.trim();
    let inner = trimmed.strip_prefix("</")?.strip_suffix('>')?.trim();
    if inner.is_empty()
        || !inner.as_bytes()[0].is_ascii_alphabetic()
        || !inner.bytes().all(|b| b.is_ascii_alphanumeric())
    {
        return None;
    }
    Some(inner.to_ascii_lowercase())
}

/// Removes HTML `<img>` tags and image/badge-only lines from Markdown outside fenced code blocks.
pub fn clean_markdown_images(content: &str) -> String {
    let lines: Vec<&str> = content.split('\n').collect();
    let mut out: Vec<String> = Vec::with_capacity(lines.len());
    let mut open_fence: Option<(char, usize)> = None;
    let mut just_dropped = false;
    let mut idx = 0;
    while idx < lines.len() {
        let line = lines[idx];
        idx += 1;
        if track_fence(&mut open_fence, line) {
            out.push(line.to_string());
            just_dropped = false;
            continue;
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            let last_blank = out.last().map(|l| l.trim().is_empty()).unwrap_or(true);
            if just_dropped && last_blank {
                continue;
            }
            out.push(line.to_string());
            continue;
        }
        if just_dropped {
            if let Some(close_tag) = parse_closing_html_tag(trimmed) {
                let mut scan = out.len();
                while scan > 0 && out[scan - 1].trim().is_empty() {
                    scan -= 1;
                }
                if scan > 0
                    && parse_opening_html_tag(&out[scan - 1]).as_deref()
                        == Some(close_tag.as_str())
                {
                    out.truncate(scan - 1);
                    just_dropped = true;
                    continue;
                }
            }
        }
        let indent = &line[..line.len() - line.trim_start().len()];

        // Standalone image / badge lines.
        if let Some(items) = parse_image_only_line(trimmed) {
            let kept: Vec<String> = items.into_iter().flatten().collect();
            if kept.is_empty() {
                just_dropped = true;
            } else {
                out.push(format!("{}{}", indent, kept.join(" ")));
                just_dropped = false;
            }
            continue;
        }

        // Inline <img> tags (possibly spanning several lines).
        if line.to_ascii_lowercase().contains("<img") {
            let (mut text, mut changed, mut unterminated) = strip_html_imgs(line);
            if unterminated {
                let mut merged = line.to_string();
                let mut lookahead_fence = open_fence;
                for k in 0..20 {
                    let Some(next) = lines.get(idx + k) else { break };
                    if track_fence(&mut lookahead_fence, next) {
                        break;
                    }
                    merged.push(' ');
                    merged.push_str(next.trim());
                    let r = strip_html_imgs(&merged);
                    if !r.2 {
                        text = r.0;
                        changed = r.1;
                        unterminated = false;
                        idx += k + 1;
                        break;
                    }
                }
            }
            if changed && !unterminated {
                if text.trim().is_empty() || only_html_tags(&text) {
                    just_dropped = true;
                } else {
                    let body = collapse_spaces(text.trim_start()).trim_end().to_string();
                    out.push(format!("{}{}", indent, body));
                    just_dropped = false;
                }
                continue;
            }
        }

        out.push(line.to_string());
        just_dropped = false;
    }
    out.join("\n")
}

pub fn load_bundle(project_root: &Path, manifest: &Manifest) -> LoadedBundle {
    let mut bundle = LoadedBundle {
        bundle_name: manifest.bundle_name.clone(),
        include_file_index: manifest.include_file_index,
        strip_html_images: manifest.strip_html_images,
        ..Default::default()
    };
    for rel in &manifest.files {
        let abs = resolve_manifest_file(project_root, rel);
        if !abs.is_file() {
            bundle.missing_files.push(rel.clone());
            continue;
        }
        match fs::read(&abs) {
            Ok(bytes) => match String::from_utf8(bytes) {
                Ok(content) => {
                    let content = normalize_line_endings(content.strip_prefix('\u{feff}').unwrap_or(&content));
                    let (w, t) = estimate_words_and_tokens(&content);
                    bundle.total_words += w;
                    bundle.approx_tokens += t;
                    bundle.documents.push(LoadedDocument {
                        index: bundle.documents.len() + 1,
                        relative_path: rel.clone(),
                        absolute_path: abs,
                        extension: extension_of(rel),
                        byte_len: content.len() as u64,
                        content,
                    });
                }
                Err(_) => bundle
                    .unreadable_files
                    .push((rel.clone(), "not valid UTF-8".to_string())),
            },
            Err(e) => bundle.unreadable_files.push((rel.clone(), e.to_string())),
        }
    }
    bundle
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn human_sizes() {
        assert_eq!(format_human_size(512), "512 B");
        assert_eq!(format_human_size(2048), "2.0 KB");
        assert_eq!(format_human_size(3 * 1024 * 1024), "3.0 MB");
    }

    #[test]
    fn word_and_token_counts() {
        assert_eq!(estimate_words_and_tokens("one two  three\nfour"), (4, 5));
        assert_eq!(estimate_words_and_tokens(""), (0, 0));
    }

    #[test]
    fn ordered_load_with_missing_files() {
        let dir = tempdir().unwrap();
        fs::write(dir.path().join("b.md"), "# B\nbody").unwrap();
        fs::write(dir.path().join("a.txt"), "alpha").unwrap();
        fs::write(dir.path().join("bin.dat"), [0xffu8, 0xfe]).unwrap();
        let m = Manifest {
            files: vec![
                "b.md".into(),
                "gone.md".into(),
                "a.txt".into(),
                "bin.dat".into(),
            ],
            ..Default::default()
        };
        let bundle = load_bundle(dir.path(), &m);
        let order: Vec<_> = bundle.documents.iter().map(|d| d.relative_path.as_str()).collect();
        assert_eq!(order, vec!["b.md", "a.txt"]);
        assert_eq!(bundle.documents[0].index, 1);
        assert_eq!(bundle.documents[1].index, 2);
        assert_eq!(bundle.missing_files, vec!["gone.md"]);
        assert_eq!(bundle.unreadable_files.len(), 1);
        assert_eq!(bundle.total_words, 4);
    }

    #[test]
    fn normalizes_line_endings() {
        assert_eq!(normalize_line_endings("a\r\nb\rc\nd\r\n"), "a\nb\nc\nd\n");
        assert_eq!(normalize_line_endings("plain"), "plain");
    }

    #[test]
    fn load_bundle_normalizes_and_copies_flags() {
        let dir = tempdir().unwrap();
        fs::write(dir.path().join("a.md"), "x\r\ny\rz\n").unwrap();
        let m = Manifest {
            files: vec!["a.md".into()],
            include_file_index: false,
            strip_html_images: false,
            ..Default::default()
        };
        let b = load_bundle(dir.path(), &m);
        assert_eq!(b.documents[0].content, "x\ny\nz\n");
        assert!(!b.include_file_index && !b.strip_html_images);
        let d = LoadedBundle::default();
        assert!(d.include_file_index && d.strip_html_images);
    }

    #[test]
    fn cleans_inline_img_in_heading() {
        let src = "## <img height=\"28\" src=\"a.png\" alt=\"x\" /> KaizerVibe\n- <IMG src='b.png'> Item\n  - <img src=\"c>d.png\"> Nested\n";
        assert_eq!(
            clean_markdown_images(src),
            "## KaizerVibe\n- Item\n  - Nested\n"
        );
    }

    #[test]
    fn keeps_img_in_code_spans_and_fences() {
        let src = "Use `<img src=\"x\">` here <img src=\"y\"> end\n```html\n<img src=\"z\">\n![a](b)\n```\n~~~\n<img src=\"w\">\n~~~\n";
        assert_eq!(
            clean_markdown_images(src),
            "Use `<img src=\"x\">` here end\n```html\n<img src=\"z\">\n![a](b)\n```\n~~~\n<img src=\"w\">\n~~~\n"
        );
    }

    #[test]
    fn drops_badge_lines_and_converts_meaningful_images() {
        let src = "# T\n\n[![CI](https://x/badge.svg)](https://x) [![L](https://img.shields.io/a)](https://y)\n\n![](pic.png)\n\n![Architecture diagram](docs/arch.png)\n\ntext ![inline](a.png) stays\n";
        assert_eq!(
            clean_markdown_images(src),
            "# T\n\n[Image: Architecture diagram]\n\ntext ![inline](a.png) stays\n"
        );
    }

    #[test]
    fn drops_line_left_empty_by_img_and_wrapper_tags() {
        let src = "a\n<img src=\"x\">\n<p align=\"center\"><img src=\"y\"/></p>\nb\n";
        assert_eq!(clean_markdown_images(src), "a\nb\n");
    }

    #[test]
    fn handles_multiline_img_tag() {
        let src = "before\n<img\n  src=\"a.png\"\n  alt=\"x\">\nafter\n";
        assert_eq!(clean_markdown_images(src), "before\nafter\n");
    }

    #[test]
    fn unclosed_img_does_not_swallow_code_fence() {
        let src = "before\n<img src=\"unclosed.png\"\n```rust\nlet x = 1;\n```\nafter\n";
        assert_eq!(clean_markdown_images(src), src);
    }

    #[test]
    fn handles_escaped_delimiters_in_image_alt_and_url() {
        let src = "![Diagram \\[v1\\]](docs/a\\(1\\).png)\n[![B \\[1\\]](https://img.shields.io/a\\(1\\).svg)](https://example.com/\\(x\\))\n";
        assert_eq!(clean_markdown_images(src), "[Image: Diagram \\[v1\\]]\n");
    }

    #[test]
    fn cleans_orphaned_html_wrappers_after_stripping_images() {
        let src = concat!(
            "# Title\n\n",
            "<center>\n",
            "<img src=\"main.png\" width=\"80%\"></img>\n",
            "</center>\n\n",
            "<div>\n",
            "  <p align=\"center\">\n",
            "\n",
            "    [![CI](https://img.shields.io/ci.svg)](https://ci.example)\n",
            "\n",
            "  </p>\n",
            "</div>\n\n",
            "<p align=\"center\">\n",
            "Keep this caption\n",
            "<img src=\"a.png\"/>\n",
            "</p>\n\n",
            "<div>\n",
            "</div>\n\n",
            "```html\n",
            "<center>\n",
            "<img src=\"inside_fence.png\">\n",
            "</center>\n",
            "```\n",
        );
        let expected = concat!(
            "# Title\n\n",
            "<p align=\"center\">\n",
            "Keep this caption\n",
            "</p>\n\n",
            "<div>\n",
            "</div>\n\n",
            "```html\n",
            "<center>\n",
            "<img src=\"inside_fence.png\">\n",
            "</center>\n",
            "```\n",
        );
        assert_eq!(clean_markdown_images(src), expected);
    }

    #[test]
    fn inspect_rows() {
        let dir = tempdir().unwrap();
        fs::write(dir.path().join("a.md"), "12345").unwrap();
        let rows = inspect_manifest_files(
            Some(dir.path()),
            &["a.md".to_string(), "x.xml".to_string(), "Makefile".to_string()],
        );
        assert_eq!(rows[0].badge, "MD");
        assert_eq!(rows[0].size_bytes, Some(5));
        assert!(rows[1].missing);
        assert_eq!(rows[2].badge, "TEXT");
    }

    #[test]
    fn sanitize_xml_text_strips_illegal_chars_only() {
        let clean = "Hello\tWorld\nLine\r\n🚀";
        assert!(matches!(sanitize_xml_text(clean), Cow::Borrowed(_)));
        assert_eq!(sanitize_xml_text(clean).as_ref(), clean);

        let dirty = "a\x00b\x07c\x08d\x0Be\x0Cf\x0Eg\x1Bh\x1Fi\u{FFFE}j\u{FFFF}k\t\n\r🚀";
        let sanitized = sanitize_xml_text(dirty);
        assert!(matches!(sanitized, Cow::Owned(_)));
        assert_eq!(sanitized.as_ref(), "abcdefghijk\t\n\r🚀");
    }
}
