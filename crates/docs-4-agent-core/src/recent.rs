//! OS-native MRU persistence for recently opened project folders (`recent.json`).

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::manifest::strip_verbatim_prefix;

pub const MAX_RECENT_PROJECTS: usize = 12;
pub const RECENT_FILENAME: &str = "recent.json";

static SAVE_TMP_COUNTER: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecentProject {
    pub root: PathBuf,
    pub bundle_name: String,
    #[serde(default)]
    pub last_opened_unix: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecentProjects {
    #[serde(default)]
    pub entries: Vec<RecentProject>,
}

/// Resolves the OS-native path to `recent.json` without extra dependencies.
pub fn default_recent_path() -> Option<PathBuf> {
    #[cfg(target_os = "windows")]
    {
        std::env::var_os("APPDATA")
            .filter(|v| !v.is_empty())
            .map(|dir| PathBuf::from(dir).join("docs-4-agent").join(RECENT_FILENAME))
    }
    #[cfg(target_os = "macos")]
    {
        std::env::var_os("HOME")
            .filter(|v| !v.is_empty())
            .map(|home| {
                PathBuf::from(home)
                    .join("Library")
                    .join("Application Support")
                    .join("docs-4-agent")
                    .join(RECENT_FILENAME)
            })
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        if let Some(xdg) = std::env::var_os("XDG_CONFIG_HOME").filter(|v| !v.is_empty()) {
            return Some(PathBuf::from(xdg).join("docs-4-agent").join(RECENT_FILENAME));
        }
        std::env::var_os("HOME")
            .filter(|v| !v.is_empty())
            .map(|home| {
                PathBuf::from(home)
                    .join(".config")
                    .join("docs-4-agent")
                    .join(RECENT_FILENAME)
            })
    }
}

fn normalize_root(root: &Path) -> PathBuf {
    match fs::canonicalize(root) {
        Ok(canonical) => strip_verbatim_prefix(&canonical),
        Err(_) => strip_verbatim_prefix(root),
    }
}

fn paths_match(a: &Path, b: &Path) -> bool {
    let a_norm = normalize_root(a);
    let b_norm = normalize_root(b);
    #[cfg(windows)]
    {
        let clean = |p: &Path| -> String {
            let mut s = p.to_string_lossy().replace('/', "\\");
            while s.len() > 3 && s.ends_with('\\') {
                s.pop();
            }
            s
        };
        clean(&a_norm).eq_ignore_ascii_case(&clean(&b_norm))
    }
    #[cfg(not(windows))]
    {
        a_norm == b_norm
    }
}

fn now_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn resolve_bundle_name(root: &Path, bundle_name: &str) -> String {
    let trimmed = bundle_name.trim();
    if !trimmed.is_empty() {
        return trimmed.to_string();
    }
    root.file_name()
        .map(|n| n.to_string_lossy().trim().to_string())
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| "project-knowledge-base".to_string())
}

impl RecentProjects {
    /// Loads recent projects from an explicit file path, normalizing and deduplicating entries.
    pub fn load_from(path: &Path) -> Result<Self> {
        if !path.exists() {
            return Ok(Self::default());
        }
        let text = fs::read_to_string(path)
            .with_context(|| format!("failed to read {}", path.display()))?;
        let parsed: RecentProjects = serde_json::from_str(&text)
            .with_context(|| format!("invalid JSON in {}", path.display()))?;

        let mut entries: Vec<RecentProject> = Vec::with_capacity(parsed.entries.len().min(MAX_RECENT_PROJECTS));
        for entry in parsed.entries {
            let normalized = normalize_root(&entry.root);
            if entries.iter().any(|existing| paths_match(&existing.root, &normalized)) {
                continue;
            }
            let bundle_name = resolve_bundle_name(&normalized, &entry.bundle_name);
            entries.push(RecentProject {
                root: normalized,
                bundle_name,
                last_opened_unix: entry.last_opened_unix,
            });
            if entries.len() >= MAX_RECENT_PROJECTS {
                break;
            }
        }
        Ok(Self { entries })
    }

    /// Loads recent projects from the OS-native config path, falling back to empty on errors.
    pub fn load() -> Self {
        let Some(path) = default_recent_path() else {
            return Self::default();
        };
        Self::load_from(&path).unwrap_or_default()
    }

    /// Atomically saves recent projects to an explicit file path.
    pub fn save_to(&self, path: &Path) -> Result<()> {
        let parent = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        fs::create_dir_all(parent)
            .with_context(|| format!("failed to create directory {}", parent.display()))?;

        let json = serde_json::to_string_pretty(self)?;
        let file_name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| RECENT_FILENAME.to_string());
        let seq = SAVE_TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let pid = std::process::id();
        let tmp_path = parent.join(format!(".{file_name}.{pid}.{seq}.tmp"));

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

        if let Err(err) = fs::rename(&tmp_path, path) {
            #[cfg(windows)]
            {
                if path.exists() {
                    let backup_path = parent.join(format!(".{file_name}.{pid}.{seq}.bak"));
                    let _ = fs::remove_file(&backup_path);
                    if fs::rename(path, &backup_path).is_ok() {
                        match fs::rename(&tmp_path, path) {
                            Ok(()) => {
                                let _ = fs::remove_file(&backup_path);
                                return Ok(());
                            }
                            Err(rename_err) => {
                                let _ = fs::rename(&backup_path, path);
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

        Ok(())
    }

    /// Atomically saves recent projects to the OS-native config path.
    pub fn save(&self) -> Result<PathBuf> {
        let path = default_recent_path()
            .context("could not determine OS config directory for recent projects")?;
        self.save_to(&path)?;
        Ok(path)
    }

    /// Inserts or promotes a project to the front of the MRU list.
    pub fn record(&mut self, root: &Path, bundle_name: impl Into<String>) {
        self.record_at(root, bundle_name, now_unix_secs());
    }

    fn record_at(&mut self, root: &Path, bundle_name: impl Into<String>, last_opened_unix: u64) {
        let normalized = normalize_root(root);
        let bundle_name = bundle_name.into();
        let resolved_name = resolve_bundle_name(&normalized, &bundle_name);

        self.entries.retain(|entry| !paths_match(&entry.root, &normalized));
        self.entries.insert(
            0,
            RecentProject {
                root: normalized,
                bundle_name: resolved_name,
                last_opened_unix,
            },
        );
        self.entries.truncate(MAX_RECENT_PROJECTS);
    }

    /// Removes any entry matching `root`. Returns `true` if at least one entry was removed.
    pub fn remove(&mut self, root: &Path) -> bool {
        let before = self.entries.len();
        self.entries.retain(|entry| !paths_match(&entry.root, root));
        self.entries.len() != before
    }

    /// Clears all recent project entries.
    pub fn clear(&mut self) {
        self.entries.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn deduplicates_by_canonical_path_and_preserves_mru_order() {
        let tmp = tempdir().unwrap();
        let dir_a = tmp.path().join("alpha");
        let dir_b = tmp.path().join("beta");
        fs::create_dir_all(&dir_a).unwrap();
        fs::create_dir_all(&dir_b).unwrap();

        let mut recent = RecentProjects::default();
        recent.record_at(&dir_a, "Alpha Docs", 100);
        recent.record_at(&dir_b, "Beta Docs", 200);

        let non_canonical_a = dir_a.join(".").join("..").join("alpha");
        recent.record_at(&non_canonical_a, "Alpha Updated", 300);

        assert_eq!(recent.entries.len(), 2);
        assert_eq!(recent.entries[0].bundle_name, "Alpha Updated");
        assert_eq!(recent.entries[0].last_opened_unix, 300);
        assert!(paths_match(&recent.entries[0].root, &dir_a));
        assert_eq!(recent.entries[1].bundle_name, "Beta Docs");
        assert!(paths_match(&recent.entries[1].root, &dir_b));
    }

    #[test]
    fn caps_entries_at_max_recent_projects() {
        let tmp = tempdir().unwrap();
        let mut recent = RecentProjects::default();

        for i in 0..15 {
            let dir = tmp.path().join(format!("proj-{i:02}"));
            fs::create_dir_all(&dir).unwrap();
            recent.record_at(&dir, format!("Project {i:02}"), 1000 + i as u64);
        }

        assert_eq!(recent.entries.len(), MAX_RECENT_PROJECTS);
        assert_eq!(recent.entries[0].bundle_name, "Project 14");
        assert_eq!(
            recent.entries[MAX_RECENT_PROJECTS - 1].bundle_name,
            "Project 03"
        );
        assert!(!recent.entries.iter().any(|e| e.bundle_name == "Project 00"));
        assert!(!recent.entries.iter().any(|e| e.bundle_name == "Project 01"));
        assert!(!recent.entries.iter().any(|e| e.bundle_name == "Project 02"));
    }

    #[test]
    fn remove_and_clear_entries() {
        let tmp = tempdir().unwrap();
        let dir_a = tmp.path().join("one");
        let dir_b = tmp.path().join("two");
        let stale = tmp.path().join("does-not-exist");
        fs::create_dir_all(&dir_a).unwrap();
        fs::create_dir_all(&dir_b).unwrap();

        let mut recent = RecentProjects::default();
        recent.record_at(&dir_a, "One", 10);
        recent.record_at(&dir_b, "Two", 20);
        recent.record_at(&stale, "Stale", 30);

        assert!(recent.remove(&dir_a));
        assert!(!recent.remove(&dir_a));
        assert!(recent.remove(&stale));
        assert_eq!(recent.entries.len(), 1);
        assert_eq!(recent.entries[0].bundle_name, "Two");

        recent.clear();
        assert!(recent.entries.is_empty());
    }

    #[test]
    fn atomic_save_and_load_round_trip() {
        let tmp = tempdir().unwrap();
        let dir_a = tmp.path().join("proj-a");
        let dir_b = tmp.path().join("proj-b");
        fs::create_dir_all(&dir_a).unwrap();
        fs::create_dir_all(&dir_b).unwrap();

        let nested_dir = tmp.path().join("nested").join("config");
        let recent_path = nested_dir.join(RECENT_FILENAME);

        let mut recent = RecentProjects::default();
        recent.record_at(&dir_a, "Proj A", 111);
        recent.save_to(&recent_path).unwrap();

        let loaded = RecentProjects::load_from(&recent_path).unwrap();
        assert_eq!(loaded, recent);

        recent.record_at(&dir_b, "Proj B", 222);
        recent.save_to(&recent_path).unwrap();

        let reloaded = RecentProjects::load_from(&recent_path).unwrap();
        assert_eq!(reloaded, recent);

        let leftovers: Vec<_> = fs::read_dir(&nested_dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|name| name != RECENT_FILENAME)
            .collect();
        assert!(leftovers.is_empty(), "unexpected leftover files: {leftovers:?}");
    }

    #[test]
    fn load_from_missing_and_oversized_json() {
        let tmp = tempdir().unwrap();
        let missing = tmp.path().join("missing-recent.json");
        assert!(RecentProjects::load_from(&missing).unwrap().entries.is_empty());

        let mut raw_entries = Vec::new();
        for i in 0..15 {
            let dir = tmp.path().join(format!("dir-{i:02}"));
            fs::create_dir_all(&dir).unwrap();
            raw_entries.push(RecentProject {
                root: dir.clone(),
                bundle_name: format!("Bundle {i:02}"),
                last_opened_unix: i as u64,
            });
            if i == 0 {
                // Duplicate entry via non-canonical path.
                raw_entries.push(RecentProject {
                    root: dir.join(".").join("..").join("dir-00"),
                    bundle_name: "Duplicate Bundle 00".to_string(),
                    last_opened_unix: 999,
                });
            }
        }
        let path = tmp.path().join(RECENT_FILENAME);
        let raw = RecentProjects {
            entries: raw_entries,
        };
        fs::write(&path, serde_json::to_string_pretty(&raw).unwrap()).unwrap();

        let loaded = RecentProjects::load_from(&path).unwrap();
        assert_eq!(loaded.entries.len(), MAX_RECENT_PROJECTS);
        assert_eq!(loaded.entries[0].bundle_name, "Bundle 00");
        assert!(
            !loaded
                .entries
                .iter()
                .any(|e| e.bundle_name == "Duplicate Bundle 00")
        );
    }
}
