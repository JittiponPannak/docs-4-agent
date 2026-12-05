//! Shared export pipeline used by both the GUI and headless CLI.

use std::path::{Path, PathBuf};

use crate::manifest::{ExportFormat, Manifest};
use crate::merger;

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
    let mut written = Vec::new();
    for format in &manifest.formats {
        let path = out_dir.join(format!("{}.{}", manifest.bundle_name, format.extension()));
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
