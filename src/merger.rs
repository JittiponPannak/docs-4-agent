//! Ordered file loader, row metadata for the UI and word/token estimator.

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

#[derive(Debug, Clone, Default)]
pub struct LoadedBundle {
    pub bundle_name: String,
    pub documents: Vec<LoadedDocument>,
    pub missing_files: Vec<String>,
    pub unreadable_files: Vec<(String, String)>,
    pub total_words: usize,
    pub approx_tokens: usize,
}

pub fn is_markdown_ext(ext: &str) -> bool {
    matches!(ext.to_ascii_lowercase().as_str(), "md" | "markdown")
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

pub fn load_bundle(project_root: &Path, manifest: &Manifest) -> LoadedBundle {
    let mut bundle = LoadedBundle {
        bundle_name: manifest.bundle_name.clone(),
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
                    let content = content.strip_prefix('\u{feff}').unwrap_or(&content).to_string();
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
}
