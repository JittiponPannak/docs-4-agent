//! Shared export pipeline used by both the GUI and headless CLI.

use std::path::{Path, PathBuf};

use crate::manifest::{ExportFormat, Manifest};
use crate::merger;

fn is_windows_reserved_name(stem: &str) -> bool {
    let upper = stem.to_ascii_uppercase();
    matches!(upper.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || matches!(
            upper.as_bytes(),
            [b'C', b'O', b'M', b'1'..=b'9'] | [b'L', b'P', b'T', b'1'..=b'9']
        )
}

/// Sanitizes an arbitrary bundle name into a safe single-component output filename stem.
pub fn sanitize_filename(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    for c in name.chars() {
        if c.is_control() {
            continue;
        }
        match c {
            '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' => out.push('_'),
            _ => out.push(c),
        }
    }
    while out.contains("..") {
        out = out.replace("..", "_");
    }
    let mut out = out
        .trim_matches(|c: char| c.is_whitespace() || c == '.')
        .to_string();
    if out.is_empty() || out.chars().all(|c| c == '_') {
        return "bundle".to_string();
    }
    let stem = out.split('.').next().unwrap_or("");
    if is_windows_reserved_name(stem) {
        out.insert(0, '_');
    }
    out
}

#[derive(Debug, Clone)]
pub struct ExportOutcome {
    pub written: Vec<PathBuf>,
    pub files: usize,
    pub words: usize,
    pub tokens: usize,
    pub warnings: Vec<String>,
}

pub fn run_export(root: &Path, manifest: &Manifest) -> Result<ExportOutcome, String> {
    if manifest.files.is_empty() {
        return Err("the file list is empty".to_string());
    }
    if manifest.formats.is_empty() {
        return Err("no output formats selected".to_string());
    }

    let bundle = merger::load_bundle(root, manifest);
    if bundle.documents.is_empty() {
        let mut details = Vec::new();
        if !bundle.missing_files.is_empty() {
            details.push(format!("missing: {}", bundle.missing_files.join(", ")));
        }
        for (file, why) in &bundle.unreadable_files {
            details.push(format!("unreadable {file} ({why})"));
        }
        if details.is_empty() {
            return Err("none of the listed files could be read".to_string());
        }
        return Err(format!(
            "none of the listed files could be read ({})",
            details.join("; ")
        ));
    }

    let out_dir = manifest.resolve_output_dir(root);
    let safe_name = sanitize_filename(&manifest.bundle_name);
    let mut written = Vec::new();
    for format in &manifest.formats {
        let path = out_dir.join(format!("{}.{}", safe_name, format.extension()));
        let res = match format {
            ExportFormat::Docx => crate::export_docx::export_docx(&bundle, &path),
            ExportFormat::Md => crate::export_text::export_markdown(&bundle, &path),
            ExportFormat::Xml => crate::export_text::export_xml(&bundle, &path),
        };
        res.map_err(|e| format!("{}: {e:#}", format.label()))?;
        written.push(path);
    }

    let mut warnings = Vec::new();
    if !bundle.missing_files.is_empty() {
        warnings.push(format!("missing: {}", bundle.missing_files.join(", ")));
    }
    for (file, why) in &bundle.unreadable_files {
        warnings.push(format!("unreadable {file} ({why})"));
    }

    Ok(ExportOutcome {
        written,
        files: bundle.documents.len(),
        words: bundle.total_words,
        tokens: bundle.approx_tokens,
        warnings,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::tempdir;

    #[test]
    fn sanitizes_unsafe_and_reserved_filenames() {
        let trav = sanitize_filename("../evil");
        assert!(!trav.contains(".."));
        assert!(!trav.contains('/'));
        assert!(!trav.contains('\\'));
        assert!(trav.ends_with("evil"));

        assert_eq!(
            sanitize_filename("my <bundle> & \"co\""),
            "my _bundle_ & _co_"
        );

        for reserved in ["CON", "con", "PRN", "AUX", "NUL", "COM1", "COM9", "LPT1", "LPT9"] {
            assert_eq!(sanitize_filename(reserved), format!("_{reserved}"));
        }
        assert_eq!(sanitize_filename("con.extra"), "_con.extra");

        assert_eq!(sanitize_filename(""), "bundle");
        assert_eq!(sanitize_filename("   "), "bundle");
        assert_eq!(sanitize_filename("..."), "bundle");
        assert_eq!(sanitize_filename("///"), "bundle");
        assert_eq!(sanitize_filename("report. . "), "report");
        assert_eq!(sanitize_filename("a\x00b\x1fc\n"), "abc");
        assert_eq!(
            sanitize_filename("project-knowledge-base"),
            "project-knowledge-base"
        );
    }

    #[test]
    fn run_export_sanitizes_output_path_but_keeps_raw_title() {
        let dir = tempdir().unwrap();
        let proj = dir.path().join("proj");
        fs::create_dir_all(&proj).unwrap();
        fs::write(proj.join("a.md"), "# Hello").unwrap();

        let out_dir = proj.join("dist");
        let mut m = Manifest {
            bundle_name: "../evil".into(),
            output_dir: "dist".into(),
            formats: vec![ExportFormat::Md, ExportFormat::Xml],
            files: vec!["a.md".into()],
            ..Default::default()
        };
        let outcome = run_export(&proj, &m).unwrap();
        assert_eq!(outcome.written.len(), 2);
        for p in &outcome.written {
            assert_eq!(p.parent().unwrap(), out_dir.as_path());
        }
        assert!(!proj.join("evil.md").exists());

        m.bundle_name = "my <bundle> & \"co\"".into();
        let outcome2 = run_export(&proj, &m).unwrap();
        let xml_path = outcome2
            .written
            .iter()
            .find(|p| p.extension().and_then(|e| e.to_str()) == Some("xml"))
            .unwrap();
        assert_eq!(
            xml_path.file_name().unwrap().to_str().unwrap(),
            "my _bundle_ & _co_.xml"
        );
        let xml = fs::read_to_string(xml_path).unwrap();
        assert!(xml.contains("bundle=\"my &lt;bundle&gt; &amp; &quot;co&quot;\""));
    }

    #[test]
    fn run_export_rejects_empty_and_all_missing_bundles() {
        let dir = tempdir().unwrap();
        let mut m = Manifest::default();
        assert!(run_export(dir.path(), &m).unwrap_err().contains("empty"));

        m.files = vec!["missing.md".into()];
        m.formats.clear();
        assert!(run_export(dir.path(), &m)
            .unwrap_err()
            .contains("no output formats"));

        m.formats = vec![ExportFormat::Md];
        let err = run_export(dir.path(), &m).unwrap_err();
        assert!(err.contains("missing: missing.md"));
    }
}
