//! `docmerge.json` manifest handling, path normalization, folder scanning and drop ingestion.

use std::fmt;
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

pub const MANIFEST_FILENAME: &str = "docmerge.json";

static SAVE_TMP_COUNTER: AtomicU64 = AtomicU64::new(0);

pub const SUPPORTED_TEXT_EXTENSIONS: &[&str] = &[
    "md", "markdown", "txt", "xml", "json", "toml", "yaml", "yml", "rst", "adoc", "csv",
];

const SKIPPED_DIRS: &[&str] = &[".git", "node_modules", "target", "dist"];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ExportFormat {
    Docx,
    Md,
    Xml,
}

impl ExportFormat {
    pub const ALL: [ExportFormat; 3] = [ExportFormat::Docx, ExportFormat::Md, ExportFormat::Xml];

    pub fn as_str(&self) -> &'static str {
        match self {
            ExportFormat::Docx => "docx",
            ExportFormat::Md => "md",
            ExportFormat::Xml => "xml",
        }
    }

    pub fn extension(&self) -> &'static str {
        self.as_str()
    }

    pub fn label(&self) -> &'static str {
        match self {
            ExportFormat::Docx => "DOCX",
            ExportFormat::Md => "MD",
            ExportFormat::Xml => "XML",
        }
    }
}

impl fmt::Display for ExportFormat {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

fn default_output_dir() -> String {
    "dist".to_string()
}

fn default_formats() -> Vec<ExportFormat> {
    ExportFormat::ALL.to_vec()
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Manifest {
    pub bundle_name: String,
    #[serde(default = "default_output_dir")]
    pub output_dir: String,
    #[serde(default = "default_formats")]
    pub formats: Vec<ExportFormat>,
    #[serde(default)]
    pub files: Vec<String>,
    #[serde(default = "default_true")]
    pub include_file_index: bool,
    #[serde(default = "default_true")]
    pub strip_html_images: bool,
}

impl Default for Manifest {
    fn default() -> Self {
        Manifest {
            bundle_name: "project-knowledge-base".to_string(),
            output_dir: default_output_dir(),
            formats: default_formats(),
            files: Vec::new(),
            include_file_index: true,
            strip_html_images: true,
        }
    }
}

impl Manifest {
    pub fn new_for_dir(project_root: &Path) -> Self {
        let name = project_root
            .file_name()
            .map(|n| n.to_string_lossy().trim().to_string())
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| "project-knowledge-base".to_string());
        Manifest {
            bundle_name: name,
            ..Manifest::default()
        }
    }

    pub fn load(path: &Path) -> Result<Self> {
        let text = fs::read_to_string(path)
            .with_context(|| format!("failed to read {}", path.display()))?;
        let mut manifest: Manifest = serde_json::from_str(&text)
            .with_context(|| format!("invalid JSON in {}", path.display()))?;
        manifest.formats = ExportFormat::ALL
            .into_iter()
            .filter(|f| manifest.formats.contains(f))
            .collect();
        Ok(manifest)
    }

    /// Loads `docmerge.json` from the project root, or creates a fresh manifest.
    /// The bool is `true` when an existing manifest was loaded.
    pub fn load_or_init(project_root: &Path) -> Result<(Self, bool)> {
        let path = project_root.join(MANIFEST_FILENAME);
        if path.is_file() {
            Ok((Manifest::load(&path)?, true))
        } else {
            Ok((Manifest::new_for_dir(project_root), false))
        }
    }

    pub fn save(&self, project_root: &Path) -> Result<PathBuf> {
        let path = project_root.join(MANIFEST_FILENAME);
        let json = serde_json::to_string_pretty(self)?;
        let seq = SAVE_TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let pid = std::process::id();
        let tmp_path = project_root.join(format!(".{MANIFEST_FILENAME}.{pid}.{seq}.tmp"));

        let write_result = (|| -> Result<()> {
            let mut file = fs::File::create(&tmp_path)
                .with_context(|| format!("failed to create {}", tmp_path.display()))?;
            file.write_all(json.as_bytes())
                .with_context(|| format!("failed to write {}", tmp_path.display()))?;
            file.sync_all()
                .with_context(|| format!("failed to sync {}", tmp_path.display()))?;
            drop(file);
            Ok(())
        })();
        if let Err(err) = write_result {
            let _ = fs::remove_file(&tmp_path);
            return Err(err);
        }

        if let Err(err) = fs::rename(&tmp_path, &path) {
            #[cfg(windows)]
            {
                if path.exists() {
                    let backup_path =
                        project_root.join(format!(".{MANIFEST_FILENAME}.{pid}.{seq}.bak"));
                    let _ = fs::remove_file(&backup_path);
                    if fs::rename(&path, &backup_path).is_ok() {
                        match fs::rename(&tmp_path, &path) {
                            Ok(()) => {
                                let _ = fs::remove_file(&backup_path);
                                return Ok(path);
                            }
                            Err(rename_err) => {
                                let _ = fs::rename(&backup_path, &path);
                                let _ = fs::remove_file(&tmp_path);
                                return Err(rename_err).with_context(|| {
                                    format!("failed to replace {}", path.display())
                                });
                            }
                        }
                    }
                }
            }
            let _ = fs::remove_file(&tmp_path);
            return Err(err).with_context(|| format!("failed to write {}", path.display()));
        }

        Ok(path)
    }

    pub fn has_format(&self, format: ExportFormat) -> bool {
        self.formats.contains(&format)
    }

    pub fn toggle_format(&mut self, format: ExportFormat) {
        if self.has_format(format) {
            self.formats.retain(|f| *f != format);
        } else {
            self.formats.push(format);
            self.formats
                .sort_by_key(|f| ExportFormat::ALL.iter().position(|a| a == f));
        }
    }

    pub fn resolve_output_dir(&self, project_root: &Path) -> PathBuf {
        let dir = self.output_dir.trim();
        if dir.is_empty() {
            project_root.join("dist")
        } else {
            let p = Path::new(dir);
            if p.is_absolute() {
                p.to_path_buf()
            } else {
                project_root.join(p)
            }
        }
    }
}

#[derive(Debug, Default, Clone)]
pub struct IngestReport {
    pub loaded_manifest_root: Option<PathBuf>,
    pub initialized_root: Option<PathBuf>,
    pub loaded_manifest_files: usize,
    pub added: usize,
    pub skipped_duplicates: usize,
    pub skipped_binary: usize,
    pub skipped_unreadable: usize,
}

impl IngestReport {
    pub fn summary(&self) -> String {
        let mut parts = Vec::new();
        if self.loaded_manifest_root.is_some() {
            parts.push(format!(
                "Loaded {} ({} files)",
                MANIFEST_FILENAME, self.loaded_manifest_files
            ));
        }
        let mut skipped = Vec::new();
        if self.skipped_duplicates > 0 {
            skipped.push(format!("{} duplicate", self.skipped_duplicates));
        }
        if self.skipped_binary > 0 {
            skipped.push(format!("{} binary", self.skipped_binary));
        }
        if self.skipped_unreadable > 0 {
            skipped.push(format!("{} unreadable", self.skipped_unreadable));
        }
        if self.added > 0 || (parts.is_empty() && skipped.is_empty()) || !skipped.is_empty() {
            let noun = if self.added == 1 { "file" } else { "files" };
            let mut s = format!("Added {} {}", self.added, noun);
            if !skipped.is_empty() {
                s.push_str(&format!(" (skipped {})", skipped.join(", ")));
            }
            parts.push(s);
        }
        parts.join("; ")
    }
}

/// Strips the Windows verbatim prefix (`\\?\`) produced by `fs::canonicalize`.
pub fn strip_verbatim_prefix(path: &Path) -> PathBuf {
    let s = path.to_string_lossy();
    if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
        PathBuf::from(format!(r"\\{}", rest))
    } else if let Some(rest) = s.strip_prefix(r"\\?\") {
        PathBuf::from(rest)
    } else {
        path.to_path_buf()
    }
}

fn clean_canonical(path: &Path) -> PathBuf {
    match fs::canonicalize(path) {
        Ok(p) => strip_verbatim_prefix(&p),
        Err(_) => strip_verbatim_prefix(path),
    }
}

/// Returns `path` relative to `project_root` with `/` separators.
/// Falls back to the absolute path (with `/` separators) if no relative path exists.
pub fn normalize_relative_path(path: &Path, project_root: &Path) -> String {
    let abs = clean_canonical(path);
    let root = clean_canonical(project_root);
    let rel = pathdiff::diff_paths(&abs, &root).unwrap_or(abs);
    rel.to_string_lossy().replace('\\', "/")
}

/// `Ok(true)` if the path is a regular file with valid UTF-8 content without NUL bytes.
pub fn is_valid_utf8_text_file(path: &Path) -> Result<bool> {
    if !path.is_file() {
        return Ok(false);
    }
    let mut bytes = Vec::new();
    fs::File::open(path)
        .and_then(|mut f| f.read_to_end(&mut bytes))
        .with_context(|| format!("failed to read {}", path.display()))?;
    if bytes.contains(&0) {
        return Ok(false);
    }
    Ok(std::str::from_utf8(&bytes).is_ok())
}

fn has_supported_extension(path: &Path) -> bool {
    path.extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase())
        .map(|e| SUPPORTED_TEXT_EXTENSIONS.contains(&e.as_str()))
        .unwrap_or(false)
}

/// Recursively scans a directory (respecting `.gitignore`) for documentation/text files,
/// sorted deterministically by normalized relative path.
pub fn scan_directory_for_docs(dir: &Path) -> Vec<PathBuf> {
    let walker = ignore::WalkBuilder::new(dir)
        .standard_filters(true)
        .require_git(false)
        .filter_entry(|entry| {
            let is_dir = entry.file_type().map(|t| t.is_dir()).unwrap_or(false);
            if is_dir && entry.depth() > 0 {
                let name = entry.file_name().to_string_lossy();
                return !SKIPPED_DIRS.contains(&name.as_ref());
            }
            true
        })
        .build();

    let mut found: Vec<(String, PathBuf)> = Vec::new();
    for entry in walker.flatten() {
        if !entry.file_type().map(|t| t.is_file()).unwrap_or(false) {
            continue;
        }
        let path = entry.path();
        if path.file_name().map(|n| n == MANIFEST_FILENAME).unwrap_or(false) {
            continue;
        }
        if !has_supported_extension(path) {
            continue;
        }
        if !matches!(is_valid_utf8_text_file(path), Ok(true)) {
            continue;
        }
        found.push((normalize_relative_path(path, dir), path.to_path_buf()));
    }
    found.sort_by(|a, b| a.0.cmp(&b.0));
    found.into_iter().map(|(_, p)| p).collect()
}

fn is_manifest_file(path: &Path) -> bool {
    path.is_file()
        && path
            .file_name()
            .map(|n| n.to_string_lossy().eq_ignore_ascii_case(MANIFEST_FILENAME))
            .unwrap_or(false)
}

/// Ingests dropped / picked paths into the manifest and saves `docmerge.json`.
pub fn ingest_paths(
    project_root: &mut Option<PathBuf>,
    manifest: &mut Manifest,
    paths: &[PathBuf],
) -> Result<IngestReport> {
    let mut report = IngestReport::default();

    // 1. A dropped docmerge.json loads immediately and sets the project root.
    if let Some(m) = paths.iter().find(|p| is_manifest_file(p)) {
        let parent = m
            .parent()
            .map(clean_canonical)
            .unwrap_or_else(|| PathBuf::from("."));
        *manifest = Manifest::load(m)?;
        *project_root = Some(parent.clone());
        report.loaded_manifest_root = Some(parent);
        report.loaded_manifest_files = manifest.files.len();
    }

    // 2. Cold-start auto-initialization.
    let candidates: Vec<&PathBuf> = paths.iter().filter(|p| !is_manifest_file(p)).collect();
    if project_root.is_none() {
        if let Some(first) = candidates.first() {
            let root = if first.is_dir() {
                clean_canonical(first)
            } else {
                first
                    .parent()
                    .map(clean_canonical)
                    .unwrap_or_else(|| PathBuf::from("."))
            };
            let (loaded, _existing) = Manifest::load_or_init(&root)?;
            *manifest = loaded;
            *project_root = Some(root.clone());
            report.initialized_root = Some(root);
        }
    }

    let Some(root) = project_root.clone() else {
        return Ok(report);
    };

    // 3. Append files.
    for path in candidates {
        let mut to_add: Vec<PathBuf> = Vec::new();
        if path.is_dir() {
            to_add = scan_directory_for_docs(path);
        } else if path.is_file() {
            match is_valid_utf8_text_file(path) {
                Ok(true) => to_add.push(path.clone()),
                Ok(false) => report.skipped_binary += 1,
                Err(_) => report.skipped_unreadable += 1,
            }
        } else {
            report.skipped_unreadable += 1;
        }
        for file in to_add {
            let rel = normalize_relative_path(&file, &root);
            if manifest.files.contains(&rel) {
                report.skipped_duplicates += 1;
            } else {
                manifest.files.push(rel);
                report.added += 1;
            }
        }
    }

    // 4. Persist.
    manifest.save(&root)?;
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn manifest_round_trip() {
        let dir = tempdir().unwrap();
        let mut m = Manifest::new_for_dir(dir.path());
        m.files = vec!["README.md".into(), "docs/a.md".into()];
        m.toggle_format(ExportFormat::Xml);
        m.save(dir.path()).unwrap();
        let loaded = Manifest::load(&dir.path().join(MANIFEST_FILENAME)).unwrap();
        assert_eq!(loaded.files, m.files);
        assert_eq!(loaded.formats, vec![ExportFormat::Docx, ExportFormat::Md]);
        let json = fs::read_to_string(dir.path().join(MANIFEST_FILENAME)).unwrap();
        assert!(json.contains("\"docx\""));
    }

    #[test]
    fn legacy_manifest_defaults_new_flags_to_true() {
        let m: Manifest = serde_json::from_str(r#"{"bundle_name":"x","files":["a.md"]}"#).unwrap();
        assert!(m.include_file_index);
        assert!(m.strip_html_images);
    }

    #[test]
    fn new_flags_round_trip_false() {
        let dir = tempdir().unwrap();
        let mut m = Manifest::new_for_dir(dir.path());
        m.include_file_index = false;
        m.save(dir.path()).unwrap();
        let loaded = Manifest::load(&dir.path().join(MANIFEST_FILENAME)).unwrap();
        assert!(!loaded.include_file_index);
        assert!(loaded.strip_html_images);
        m.strip_html_images = false;
        m.save(dir.path()).unwrap();
        let loaded = Manifest::load(&dir.path().join(MANIFEST_FILENAME)).unwrap();
        assert!(!loaded.include_file_index && !loaded.strip_html_images);
    }

    #[test]
    fn toggle_format_keeps_canonical_order() {
        let mut m = Manifest::default();
        m.toggle_format(ExportFormat::Docx);
        m.toggle_format(ExportFormat::Xml);
        m.toggle_format(ExportFormat::Docx);
        assert_eq!(m.formats, vec![ExportFormat::Docx, ExportFormat::Md]);
    }

    #[test]
    fn output_dir_defaults() {
        let root = Path::new("proj");
        let mut m = Manifest::default();
        assert_eq!(m.resolve_output_dir(root), root.join("dist"));
        m.output_dir = "  ".into();
        assert_eq!(m.resolve_output_dir(root), root.join("dist"));
        m.output_dir = "out".into();
        assert_eq!(m.resolve_output_dir(root), root.join("out"));
    }

    #[test]
    fn relative_path_normalization() {
        let dir = tempdir().unwrap();
        fs::create_dir_all(dir.path().join("docs")).unwrap();
        let f = dir.path().join("docs").join("a.md");
        fs::write(&f, "# a").unwrap();
        assert_eq!(normalize_relative_path(&f, dir.path()), "docs/a.md");
    }

    #[test]
    fn strips_verbatim_prefix() {
        assert_eq!(
            strip_verbatim_prefix(Path::new(r"\\?\C:\x\y")),
            PathBuf::from(r"C:\x\y")
        );
    }

    #[test]
    fn utf8_validation() {
        let dir = tempdir().unwrap();
        let good = dir.path().join("a.weird");
        fs::write(&good, "héllo").unwrap();
        let bad = dir.path().join("b.png");
        fs::write(&bad, [0x89, 0x50, 0x00, 0xff]).unwrap();
        let invalid = dir.path().join("c.txt");
        fs::write(&invalid, [0xff, 0xfe, 0x41]).unwrap();
        assert!(is_valid_utf8_text_file(&good).unwrap());
        assert!(!is_valid_utf8_text_file(&bad).unwrap());
        assert!(!is_valid_utf8_text_file(&invalid).unwrap());
        assert!(!is_valid_utf8_text_file(dir.path()).unwrap());
    }

    #[test]
    fn scan_skips_ignored_dirs() {
        let dir = tempdir().unwrap();
        let r = dir.path();
        fs::create_dir_all(r.join("docs")).unwrap();
        fs::create_dir_all(r.join("node_modules/x")).unwrap();
        fs::create_dir_all(r.join("target")).unwrap();
        fs::create_dir_all(r.join("dist")).unwrap();
        fs::create_dir_all(r.join("secret")).unwrap();
        fs::write(r.join(".gitignore"), "secret/\n").unwrap();
        fs::write(r.join("README.md"), "# r").unwrap();
        fs::write(r.join("docs/b.md"), "b").unwrap();
        fs::write(r.join("docs/a.txt"), "a").unwrap();
        fs::write(r.join("node_modules/x/n.md"), "n").unwrap();
        fs::write(r.join("target/t.md"), "t").unwrap();
        fs::write(r.join("dist/d.md"), "d").unwrap();
        fs::write(r.join("secret/s.md"), "s").unwrap();
        fs::write(r.join("image.png"), [0u8, 1, 2]).unwrap();
        fs::write(r.join(MANIFEST_FILENAME), "{}").unwrap();
        let found: Vec<String> = scan_directory_for_docs(r)
            .iter()
            .map(|p| normalize_relative_path(p, r))
            .collect();
        assert_eq!(found, vec!["README.md", "docs/a.txt", "docs/b.md"]);
    }

    #[test]
    fn ingest_cold_start_dedup_and_binary() {
        let dir = tempdir().unwrap();
        let r = dir.path();
        fs::write(r.join("a.md"), "a").unwrap();
        fs::write(r.join("b.md"), "b").unwrap();
        fs::write(r.join("x.exe"), [0u8, 1]).unwrap();
        let mut root = None;
        let mut m = Manifest::default();
        let rep = ingest_paths(
            &mut root,
            &mut m,
            &[r.join("a.md"), r.join("b.md"), r.join("x.exe")],
        )
        .unwrap();
        assert!(root.is_some());
        assert_eq!(m.files, vec!["a.md", "b.md"]);
        assert_eq!(rep.added, 2);
        assert_eq!(rep.skipped_binary, 1);
        assert!(r.join(MANIFEST_FILENAME).is_file());
        let rep2 = ingest_paths(&mut root, &mut m, &[r.join("a.md")]).unwrap();
        assert_eq!(rep2.added, 0);
        assert_eq!(rep2.skipped_duplicates, 1);
        assert_eq!(m.files.len(), 2);
        assert_eq!(rep.summary(), "Added 2 files (skipped 1 binary)");
    }

    #[test]
    fn ingest_folder_drop_initializes_root() {
        let dir = tempdir().unwrap();
        let r = dir.path();
        fs::create_dir_all(r.join("docs")).unwrap();
        fs::write(r.join("docs/z.md"), "z").unwrap();
        fs::write(r.join("docs/a.md"), "a").unwrap();
        let mut root = None;
        let mut m = Manifest::default();
        ingest_paths(&mut root, &mut m, &[r.to_path_buf()]).unwrap();
        assert_eq!(m.files, vec!["docs/a.md", "docs/z.md"]);
    }

    #[test]
    fn dropped_manifest_loads_and_sets_root() {
        let dir = tempdir().unwrap();
        let r = dir.path();
        let mut saved = Manifest::new_for_dir(r);
        saved.files = vec!["one.md".into(), "two.md".into()];
        saved.save(r).unwrap();
        let mut root = None;
        let mut m = Manifest::default();
        let rep = ingest_paths(&mut root, &mut m, &[r.join(MANIFEST_FILENAME)]).unwrap();
        assert_eq!(m.files, vec!["one.md", "two.md"]);
        assert!(root.is_some());
        assert_eq!(rep.summary(), "Loaded docmerge.json (2 files)");
    }

    #[test]
    fn load_deduplicates_and_orders_formats() {
        let dir = tempdir().unwrap();
        let path = dir.path().join(MANIFEST_FILENAME);
        fs::write(
            &path,
            r#"{"bundle_name":"x","formats":["xml","md","xml","docx","md"]}"#,
        )
        .unwrap();
        let loaded = Manifest::load(&path).unwrap();
        assert_eq!(
            loaded.formats,
            vec![ExportFormat::Docx, ExportFormat::Md, ExportFormat::Xml]
        );

        fs::write(&path, r#"{"bundle_name":"x","formats":[]}"#).unwrap();
        let empty = Manifest::load(&path).unwrap();
        assert!(empty.formats.is_empty());
    }

    #[test]
    fn atomic_save_overwrites_without_leaving_temp_files() {
        let dir = tempdir().unwrap();
        let mut m = Manifest::new_for_dir(dir.path());
        m.files = vec!["a.md".into()];
        m.save(dir.path()).unwrap();

        m.bundle_name = "updated".into();
        m.files.push("b.md".into());
        m.save(dir.path()).unwrap();

        let loaded = Manifest::load(&dir.path().join(MANIFEST_FILENAME)).unwrap();
        assert_eq!(loaded.bundle_name, "updated");
        assert_eq!(loaded.files, vec!["a.md", "b.md"]);

        let entries: Vec<String> = fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(entries, vec![MANIFEST_FILENAME]);
    }
}
