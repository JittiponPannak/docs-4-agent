//! Pure GPUI view: toolbar, drop zone, reorderable file list and status bar.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use gpui::{
    anchored, deferred, div, img, prelude::*, px, relative, rgb, rgba, Context, Corner, ElementId,
    ExternalPaths, FocusHandle, Image, ImageFormat, IntoElement, MouseButton, PathPromptOptions,
    Render, SharedString, Stateful, Window,
};

use docs_4_agent_core::export::run_export;
use docs_4_agent_core::manifest::{self, ExportFormat, Manifest, MANIFEST_FILENAME};
use docs_4_agent_core::merger::{self, FileRowInfo};
use docs_4_agent_core::recent::{RecentProject, RecentProjects};
use crate::{AddFiles, DismissMenus, ExportBundle, OpenProject};

const BG: u32 = 0x1b1d26;
const PANEL: u32 = 0x252837;
const PANEL_HOVER: u32 = 0x30344a;
const BORDER: u32 = 0x3a3e55;
const TEXT: u32 = 0xe6e8ef;
const MUTED: u32 = 0x9094a8;
const ACCENT: u32 = 0x5b8cff;
const GREEN: u32 = 0x4ade80;
const AMBER: u32 = 0xfbbf24;
const RED: u32 = 0xf87171;

/// Internal row-reordering payload. Deliberately distinct from `gpui::ExternalPaths`.
#[derive(Clone, Debug)]
struct DraggedRow {
    index: usize,
    label: SharedString,
}

struct DragRowPreview {
    label: SharedString,
}

impl Render for DragRowPreview {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .px_3()
            .py_1()
            .rounded_md()
            .bg(rgb(ACCENT))
            .text_color(rgb(0xffffff))
            .text_sm()
            .child(self.label.clone())
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum StatusKind {
    Info,
    Success,
    Warning,
    Error,
}

impl StatusKind {
    fn color(self) -> u32 {
        match self {
            StatusKind::Info => MUTED,
            StatusKind::Success => GREEN,
            StatusKind::Warning => AMBER,
            StatusKind::Error => RED,
        }
    }
}

pub struct AppView {
    project_root: Option<PathBuf>,
    manifest: Manifest,
    row_infos: Vec<FileRowInfo>,
    status_message: SharedString,
    status_kind: StatusKind,
    is_exporting: bool,
    is_ingesting: bool,
    ingest_generation: u64,
    project_menu_open: bool,
    recent_submenu_open: bool,
    recent_projects: Vec<RecentProject>,
    confirm_clear_files: bool,
    last_cleared_files: Option<Vec<String>>,
    focus_handle: FocusHandle,
    app_icon: Arc<Image>,
}

fn button(id: impl Into<ElementId>, label: impl Into<SharedString>, primary: bool) -> Stateful<gpui::Div> {
    let (bg, hover) = if primary { (ACCENT, 0x7aa2ff) } else { (PANEL, PANEL_HOVER) };
    div()
        .id(id)
        .px_3()
        .py_1()
        .rounded_md()
        .border_1()
        .border_color(rgb(BORDER))
        .bg(rgb(bg))
        .text_color(rgb(if primary { 0xffffff } else { TEXT }))
        .text_sm()
        .cursor_pointer()
        .hover(move |s| s.bg(rgb(hover)))
        .child(label.into())
}

fn option_pill(id: &'static str, label: &'static str, active: bool) -> Stateful<gpui::Div> {
    div()
        .id(id)
        .px_3()
        .py_1()
        .rounded_full()
        .border_1()
        .border_color(rgb(if active { GREEN } else { BORDER }))
        .bg(rgb(if active { 0x1f3a2c } else { PANEL }))
        .text_color(rgb(if active { GREEN } else { MUTED }))
        .text_xs()
        .cursor_pointer()
        .hover(|s| s.border_color(rgb(GREEN)))
        .child(if active { format!("✓ {label}") } else { label.to_string() })
}

fn small_button(id: impl Into<ElementId>, label: &'static str, danger: bool) -> Stateful<gpui::Div> {
    div()
        .id(id)
        .w(px(24.))
        .h(px(24.))
        .flex()
        .items_center()
        .justify_center()
        .rounded_sm()
        .text_sm()
        .text_color(rgb(if danger { RED } else { MUTED }))
        .cursor_pointer()
        .hover(|s| s.bg(rgb(PANEL_HOVER)).text_color(rgb(TEXT)))
        .child(label)
}

impl AppView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus_handle = cx.focus_handle();
        window.focus(&focus_handle);
        let app_icon = Arc::new(Image::from_bytes(
            ImageFormat::Svg,
            include_bytes!("../../../icon.svg").to_vec(),
        ));
        AppView {
            project_root: None,
            manifest: Manifest::default(),
            row_infos: Vec::new(),
            status_message: "Drop files, folders or a docmerge.json to begin.".into(),
            status_kind: StatusKind::Info,
            is_exporting: false,
            is_ingesting: false,
            ingest_generation: 0,
            project_menu_open: false,
            recent_submenu_open: false,
            recent_projects: RecentProjects::load().entries,
            confirm_clear_files: false,
            last_cleared_files: None,
            focus_handle,
            app_icon,
        }
    }

    fn close_menus_quiet(&mut self) {
        self.project_menu_open = false;
        self.recent_submenu_open = false;
    }

    fn cancel_clear_confirm(&mut self, cx: &mut Context<Self>) {
        if self.confirm_clear_files {
            self.confirm_clear_files = false;
            cx.notify();
        }
    }

    fn dismiss_overlays(&mut self, cx: &mut Context<Self>) {
        if self.project_menu_open || self.recent_submenu_open || self.confirm_clear_files {
            self.close_menus_quiet();
            self.confirm_clear_files = false;
            cx.notify();
        }
    }

    fn close_menus(&mut self, cx: &mut Context<Self>) {
        if self.project_menu_open || self.recent_submenu_open {
            self.close_menus_quiet();
            cx.notify();
        }
    }

    fn toggle_project_menu(&mut self, cx: &mut Context<Self>) {
        self.confirm_clear_files = false;
        self.project_menu_open = !self.project_menu_open;
        if !self.project_menu_open {
            self.recent_submenu_open = false;
        }
        cx.notify();
    }

    fn record_recent_project(&mut self, root: &Path, bundle_name: &str) {
        let mut store = RecentProjects::load();
        store.record(root, bundle_name);
        let _ = store.save();
        self.recent_projects = store.entries;
    }

    fn remove_recent_project(&mut self, root: &Path) {
        let mut store = RecentProjects::load();
        store.remove(root);
        let _ = store.save();
        self.recent_projects = store.entries;
    }

    fn clear_recent_projects(&mut self, cx: &mut Context<Self>) {
        let store = RecentProjects::default();
        let _ = store.save();
        self.recent_projects.clear();
        self.close_menus_quiet();
        self.confirm_clear_files = false;
        self.set_status(StatusKind::Info, "Cleared recent projects.");
        cx.notify();
    }

    fn set_status(&mut self, kind: StatusKind, message: impl Into<SharedString>) {
        self.status_kind = kind;
        self.status_message = message.into();
    }

    fn refresh_rows(&mut self) {
        self.row_infos =
            merger::inspect_manifest_files(self.project_root.as_deref(), &self.manifest.files);
    }

    /// Saves the manifest; returns false (and sets an error status) on failure.
    fn save_manifest(&mut self) -> bool {
        let Some(root) = self.project_root.clone() else {
            return true;
        };
        match self.manifest.save(&root) {
            Ok(_) => true,
            Err(e) => {
                self.set_status(StatusKind::Error, format!("Failed to save {MANIFEST_FILENAME}: {e}"));
                false
            }
        }
    }

    // ---- ingestion ----------------------------------------------------------------------

    fn handle_paths(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        self.close_menus_quiet();
        self.confirm_clear_files = false;
        if paths.is_empty() {
            return;
        }
        if self.is_ingesting {
            self.set_status(StatusKind::Info, "Already scanning dropped items…");
            cx.notify();
            return;
        }
        self.is_ingesting = true;
        self.ingest_generation = self.ingest_generation.wrapping_add(1);
        let generation = self.ingest_generation;
        let has_project_root = self.project_root.is_some();
        self.set_status(StatusKind::Info, "Scanning dropped items…");
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    manifest::scan_paths_for_ingest(&paths, has_project_root)
                        .map_err(|e| format!("{e:#}"))
                })
                .await;
            this.update(cx, |this, cx| {
                if this.ingest_generation != generation {
                    return;
                }
                this.is_ingesting = false;
                this.confirm_clear_files = false;
                let applied = result.and_then(|scanned| {
                    manifest::apply_scanned_paths(&mut this.project_root, &mut this.manifest, scanned)
                        .map_err(|e| format!("{e:#}"))
                });
                match applied {
                    Ok(report) => {
                        if report.added > 0
                            || report.loaded_manifest_root.is_some()
                            || report.initialized_root.is_some()
                        {
                            this.last_cleared_files = None;
                        }
                        if let Some(root) = report
                            .loaded_manifest_root
                            .as_ref()
                            .or(report.initialized_root.as_ref())
                            .cloned()
                        {
                            let bundle_name = this.manifest.bundle_name.clone();
                            this.record_recent_project(&root, &bundle_name);
                        }
                        this.refresh_rows();
                        let mut msg = report.summary();
                        if let Some(r) = &report.initialized_root {
                            msg.push_str(&format!(" — project: {}", r.display()));
                        }
                        let kind = if report.skipped_binary + report.skipped_unreadable > 0 {
                            StatusKind::Warning
                        } else {
                            StatusKind::Success
                        };
                        this.set_status(kind, msg);
                    }
                    Err(e) => {
                        this.refresh_rows();
                        this.set_status(StatusKind::Error, format!("Drop failed: {e}"));
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn load_project_dir(&mut self, dir: PathBuf, cx: &mut Context<Self>) {
        self.confirm_clear_files = false;
        self.last_cleared_files = None;
        let dir = manifest::strip_verbatim_prefix(&dir);
        match Manifest::load_or_init(&dir) {
            Ok((mut manifest, existing)) => {
                self.ingest_generation = self.ingest_generation.wrapping_add(1);
                self.is_ingesting = false;
                if !existing && self.project_root.is_none() {
                    manifest.formats = self.manifest.formats.clone();
                    manifest.include_file_index = self.manifest.include_file_index;
                    manifest.strip_html_images = self.manifest.strip_html_images;
                }
                let count = manifest.files.len();
                let bundle_name = manifest.bundle_name.clone();
                self.manifest = manifest;
                self.project_root = Some(dir.clone());
                if existing {
                    self.record_recent_project(&dir, &bundle_name);
                    self.set_status(
                        StatusKind::Success,
                        format!("Loaded {MANIFEST_FILENAME} ({count} files) from {}", dir.display()),
                    );
                } else if self.save_manifest() {
                    self.record_recent_project(&dir, &bundle_name);
                    self.set_status(
                        StatusKind::Success,
                        format!("Initialized new project in {}", dir.display()),
                    );
                }
                self.refresh_rows();
            }
            Err(e) => self.set_status(StatusKind::Error, format!("Open failed: {e:#}")),
        }
        cx.notify();
    }

    fn open_project(&mut self, cx: &mut Context<Self>) {
        self.close_menus_quiet();
        self.confirm_clear_files = false;
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Open project folder".into()),
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = rx.await else { return };
            let Some(dir) = paths.into_iter().next() else { return };
            this.update(cx, |this, cx| {
                this.load_project_dir(dir, cx);
            })
            .ok();
        })
        .detach();
    }

    fn open_recent_project(&mut self, root: PathBuf, cx: &mut Context<Self>) {
        self.close_menus_quiet();
        self.confirm_clear_files = false;
        if !root.is_dir() {
            self.remove_recent_project(&root);
            self.set_status(
                StatusKind::Warning,
                format!(
                    "Project folder not found: {} (removed from recent projects)",
                    root.display()
                ),
            );
            cx.notify();
            return;
        }
        self.load_project_dir(root, cx);
    }

    fn add_files(&mut self, cx: &mut Context<Self>) {
        self.close_menus_quiet();
        self.confirm_clear_files = false;
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some("Add files".into()),
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = rx.await else { return };
            this.update(cx, |this, cx| this.handle_paths(paths, cx)).ok();
        })
        .detach();
    }

    fn choose_output_folder(&mut self, cx: &mut Context<Self>) {
        self.close_menus_quiet();
        self.confirm_clear_files = false;
        if self.project_root.is_none() {
            self.set_status(StatusKind::Warning, "Open a project (or drop files) before choosing an output folder.");
            cx.notify();
            return;
        }
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Choose output folder".into()),
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = rx.await else { return };
            let Some(dir) = paths.into_iter().next() else { return };
            this.update(cx, |this, cx| {
                if let Some(root) = this.project_root.clone() {
                    this.manifest.output_dir = manifest::normalize_relative_path(&dir, &root);
                    if this.save_manifest() {
                        let shown = this.manifest.resolve_output_dir(&root);
                        this.set_status(StatusKind::Success, format!("Output folder: {}", shown.display()));
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    // ---- list editing -------------------------------------------------------------------

    fn after_list_change(&mut self, cx: &mut Context<Self>) {
        self.confirm_clear_files = false;
        self.last_cleared_files = None;
        self.refresh_rows();
        self.save_manifest();
        cx.notify();
    }

    fn handle_clear_files(&mut self, cx: &mut Context<Self>) {
        self.close_menus_quiet();
        if self.manifest.files.is_empty() {
            self.confirm_clear_files = false;
            cx.notify();
            return;
        }
        if !self.confirm_clear_files {
            self.confirm_clear_files = true;
            cx.notify();
            return;
        }
        self.confirm_clear_files = false;
        let cleared = std::mem::take(&mut self.manifest.files);
        let count = cleared.len();
        self.last_cleared_files = Some(cleared);
        self.refresh_rows();
        if self.save_manifest() {
            let noun = if count == 1 { "file" } else { "files" };
            self.set_status(StatusKind::Info, format!("Cleared {count} {noun}"));
        }
        cx.notify();
    }

    fn undo_clear_files(&mut self, cx: &mut Context<Self>) {
        self.close_menus_quiet();
        self.confirm_clear_files = false;
        let Some(files) = self.last_cleared_files.take() else {
            return;
        };
        let count = files.len();
        self.manifest.files = files;
        self.refresh_rows();
        if self.save_manifest() {
            let noun = if count == 1 { "file" } else { "files" };
            self.set_status(StatusKind::Success, format!("Restored {count} {noun}"));
        }
        cx.notify();
    }

    fn move_row(&mut self, from: usize, to: usize, cx: &mut Context<Self>) {
        let len = self.manifest.files.len();
        if from >= len || to >= len || from == to {
            return;
        }
        let item = self.manifest.files.remove(from);
        self.manifest.files.insert(to, item);
        self.after_list_change(cx);
    }

    fn remove_row(&mut self, index: usize, cx: &mut Context<Self>) {
        if index < self.manifest.files.len() {
            let removed = self.manifest.files.remove(index);
            self.set_status(StatusKind::Info, format!("Removed {removed}"));
            self.after_list_change(cx);
        }
    }

    fn toggle_format(&mut self, format: ExportFormat, cx: &mut Context<Self>) {
        self.manifest.toggle_format(format);
        self.save_manifest();
        cx.notify();
    }

    fn toggle_include_file_index(&mut self, cx: &mut Context<Self>) {
        self.manifest.include_file_index = !self.manifest.include_file_index;
        self.save_manifest();
        cx.notify();
    }

    fn toggle_strip_html_images(&mut self, cx: &mut Context<Self>) {
        self.manifest.strip_html_images = !self.manifest.strip_html_images;
        self.save_manifest();
        cx.notify();
    }

    // ---- export -------------------------------------------------------------------------

    fn export(&mut self, cx: &mut Context<Self>) {
        self.close_menus_quiet();
        self.confirm_clear_files = false;
        if self.is_exporting {
            return;
        }
        let Some(root) = self.project_root.clone() else {
            self.set_status(StatusKind::Warning, "Nothing to export: open a project or drop files first.");
            cx.notify();
            return;
        };
        if self.manifest.files.is_empty() {
            self.set_status(StatusKind::Warning, "Nothing to export: the file list is empty.");
            cx.notify();
            return;
        }
        if self.manifest.formats.is_empty() {
            self.set_status(StatusKind::Warning, "Select at least one output format (DOCX, MD or XML).");
            cx.notify();
            return;
        }
        self.is_exporting = true;
        self.set_status(StatusKind::Info, "Exporting…");
        cx.notify();
        let manifest = self.manifest.clone();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { run_export(&root, &manifest) })
                .await;
            this.update(cx, |this, cx| {
                this.is_exporting = false;
                match result {
                    Ok(o) => {
                        let paths: Vec<String> =
                            o.written.iter().map(|p| p.display().to_string()).collect();
                        let mut msg = format!(
                            "Exported {} file(s), ~{} words, ~{} tokens → {}",
                            o.files,
                            o.words,
                            o.tokens,
                            paths.join(", ")
                        );
                        let kind = if o.warnings.is_empty() {
                            StatusKind::Success
                        } else {
                            msg.push_str(&format!(" | Warnings: {}", o.warnings.join("; ")));
                            StatusKind::Warning
                        };
                        this.set_status(kind, msg);
                    }
                    Err(e) => this.set_status(StatusKind::Error, format!("Export failed: {e}")),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    // ---- rendering ----------------------------------------------------------------------

    fn render_project_dropdown(&self, cx: &mut Context<Self>) -> impl IntoElement {
        #[cfg(target_os = "macos")]
        let (open_hint, add_hint) = ("⌘O", "⇧⌘O");
        #[cfg(not(target_os = "macos"))]
        let (open_hint, add_hint) = ("Ctrl+O", "Ctrl+Shift+O");

        let menu_item = |id: &'static str, label: &'static str, hint: &'static str| {
            div()
                .id(id)
                .flex()
                .items_center()
                .justify_between()
                .gap_4()
                .px_3()
                .py_1()
                .text_sm()
                .text_color(rgb(TEXT))
                .cursor_pointer()
                .hover(|s| s.bg(rgb(PANEL_HOVER)))
                .child(label)
                .child(div().text_xs().text_color(rgb(MUTED)).child(hint))
        };

        div()
            .id("project-dropdown")
            .w(px(248.))
            .py_1()
            .rounded_md()
            .border_1()
            .border_color(rgb(BORDER))
            .bg(rgb(PANEL))
            .shadow_lg()
            .occlude()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                menu_item("menu-open-project", "Open Project Folder…", open_hint)
                    .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                        if *hovered && this.recent_submenu_open {
                            this.recent_submenu_open = false;
                            cx.notify();
                        }
                    }))
                    .on_click(cx.listener(|this, _, _, cx| this.open_project(cx))),
            )
            .child(
                menu_item("menu-add-files", "Add Files…", add_hint)
                    .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                        if *hovered && this.recent_submenu_open {
                            this.recent_submenu_open = false;
                            cx.notify();
                        }
                    }))
                    .on_click(cx.listener(|this, _, _, cx| this.add_files(cx))),
            )
            .child(div().my_1().h(px(1.)).bg(rgb(BORDER)))
            .child(
                div()
                    .relative()
                    .child(
                        div()
                            .id("menu-recent-projects")
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_3()
                            .px_3()
                            .py_1()
                            .text_sm()
                            .text_color(rgb(TEXT))
                            .bg(rgb(if self.recent_submenu_open { PANEL_HOVER } else { PANEL }))
                            .cursor_pointer()
                            .hover(|s| s.bg(rgb(PANEL_HOVER)))
                            .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                                if *hovered && !this.recent_submenu_open {
                                    this.recent_submenu_open = true;
                                    cx.notify();
                                }
                            }))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.recent_submenu_open = !this.recent_submenu_open;
                                cx.notify();
                            }))
                            .child("Recently Opened Projects")
                            .child(div().text_xs().text_color(rgb(MUTED)).child("▸")),
                    )
                    .when(self.recent_submenu_open, |el| {
                        el.child(
                            div()
                                .absolute()
                                .top_0()
                                .left(relative(1.))
                                .pl_1()
                                .child(
                                    anchored()
                                        .anchor(Corner::TopLeft)
                                        .snap_to_window_with_margin(px(8.))
                                        .child(self.render_recent_submenu(cx)),
                                ),
                        )
                    }),
            )
    }

    fn render_recent_submenu(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let mut container = div()
            .id("recent-projects-submenu")
            .w(px(320.))
            .py_1()
            .rounded_md()
            .border_1()
            .border_color(rgb(BORDER))
            .bg(rgb(PANEL))
            .shadow_lg()
            .occlude()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation());

        if self.recent_projects.is_empty() {
            container = container.child(
                div()
                    .px_3()
                    .py_2()
                    .text_xs()
                    .text_color(rgb(MUTED))
                    .child("No recent projects"),
            );
            return container;
        }

        let rows: Vec<_> = self
            .recent_projects
            .iter()
            .enumerate()
            .map(|(idx, entry)| {
                let exists = entry.root.is_dir();
                let root = entry.root.clone();
                let name: SharedString = entry.bundle_name.clone().into();
                let path_label: SharedString = entry.root.display().to_string().into();
                div()
                    .id(("recent-proj", idx))
                    .flex()
                    .flex_col()
                    .px_3()
                    .py_1()
                    .cursor_pointer()
                    .hover(|s| s.bg(rgb(PANEL_HOVER)))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.open_recent_project(root.clone(), cx);
                    }))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_sm()
                                    .text_color(rgb(if exists { TEXT } else { MUTED }))
                                    .child(name),
                            )
                            .when(!exists, |el| {
                                el.child(div().text_xs().text_color(rgb(MUTED)).child("Missing"))
                            }),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_xs()
                            .text_color(rgb(MUTED))
                            .child(path_label),
                    )
            })
            .collect();

        container
            .child(
                div()
                    .id("recent-projects-scroll")
                    .max_h(px(340.))
                    .overflow_y_scroll()
                    .children(rows),
            )
            .child(div().my_1().h(px(1.)).bg(rgb(BORDER)))
            .child(
                div()
                    .id("clear-recent-projects")
                    .px_3()
                    .py_1()
                    .text_xs()
                    .text_color(rgb(RED))
                    .cursor_pointer()
                    .hover(|s| s.bg(rgb(PANEL_HOVER)))
                    .on_click(cx.listener(|this, _, _, cx| this.clear_recent_projects(cx)))
                    .child("Clear Recent Projects"),
            )
    }

    fn render_toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let mut pills = div().flex().gap_1().items_center();
        for format in ExportFormat::ALL {
            let active = self.manifest.has_format(format);
            pills = pills.child(
                div()
                    .id(SharedString::from(format!("fmt-{}", format.as_str())))
                    .px_3()
                    .py_1()
                    .rounded_full()
                    .border_1()
                    .border_color(rgb(if active { ACCENT } else { BORDER }))
                    .bg(rgb(if active { ACCENT } else { PANEL }))
                    .text_color(rgb(if active { 0xffffff } else { MUTED }))
                    .text_xs()
                    .cursor_pointer()
                    .hover(|s| s.border_color(rgb(ACCENT)))
                    .child(format.label())
                    .on_click(cx.listener(move |this, _, _, cx| this.toggle_format(format, cx))),
            );
        }

        let project_btn = div()
            .id("project-menu-btn")
            .px_3()
            .py_1()
            .rounded_md()
            .border_1()
            .border_color(rgb(if self.project_menu_open { ACCENT } else { BORDER }))
            .bg(rgb(if self.project_menu_open { PANEL_HOVER } else { PANEL }))
            .text_color(rgb(TEXT))
            .text_sm()
            .cursor_pointer()
            .hover(|s| s.bg(rgb(PANEL_HOVER)))
            .child("Project ▾")
            .on_click(cx.listener(|this, _, _, cx| this.toggle_project_menu(cx)));

        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .p_3()
            .bg(rgb(PANEL))
            .border_b_1()
            .border_color(rgb(BORDER))
            .child(img(self.app_icon.clone()).size(px(26.)).rounded_md())
            .child(
                div()
                    .relative()
                    .child(project_btn)
                    .when(self.project_menu_open, |el| {
                        el.child(
                            div()
                                .absolute()
                                .top(relative(1.))
                                .left_0()
                                .pt_1()
                                .child(
                                    deferred(
                                        anchored()
                                            .anchor(Corner::TopLeft)
                                            .snap_to_window_with_margin(px(8.))
                                            .child(self.render_project_dropdown(cx)),
                                    )
                                    .with_priority(2),
                                ),
                        )
                    }),
            )
            .child(div().w(px(1.)).h(px(20.)).bg(rgb(BORDER)))
            .child(pills)
            .child(div().w(px(1.)).h(px(20.)).bg(rgb(BORDER)))
            .child(
                option_pill("opt-file-index", "File Index", self.manifest.include_file_index)
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_include_file_index(cx))),
            )
            .child(
                option_pill("opt-strip-images", "Strip Images", self.manifest.strip_html_images)
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_strip_html_images(cx))),
            )
            .child(
                button("output-folder", "Output Folder", false)
                    .on_click(cx.listener(|this, _, _, cx| this.choose_output_folder(cx))),
            )
            .child(div().flex_1())
            .child(
                div()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(if self.manifest.files.is_empty() {
                        div()
                            .id("clear-files")
                            .px_3()
                            .py_1()
                            .rounded_md()
                            .border_1()
                            .border_color(rgb(BORDER))
                            .bg(rgb(PANEL))
                            .text_color(rgb(MUTED))
                            .opacity(0.5)
                            .text_sm()
                            .child("Clear")
                    } else if self.confirm_clear_files {
                        div()
                            .id("clear-files")
                            .px_3()
                            .py_1()
                            .rounded_md()
                            .border_1()
                            .border_color(rgb(RED))
                            .bg(rgb(0xdc2626))
                            .text_color(rgb(0xffffff))
                            .text_sm()
                            .cursor_pointer()
                            .hover(|s| s.bg(rgb(0xef4444)))
                            .child("Confirm Clear?")
                            .on_click(cx.listener(|this, _, _, cx| this.handle_clear_files(cx)))
                    } else {
                        div()
                            .id("clear-files")
                            .px_3()
                            .py_1()
                            .rounded_md()
                            .border_1()
                            .border_color(rgb(0x7f3944))
                            .bg(rgb(0x3a2028))
                            .text_color(rgb(RED))
                            .text_sm()
                            .cursor_pointer()
                            .hover(|s| s.bg(rgb(0x4c2430)).border_color(rgb(RED)))
                            .child("Clear")
                            .on_click(cx.listener(|this, _, _, cx| this.handle_clear_files(cx)))
                    }),
            )
            .child(
                button(
                    "export-bundle",
                    if self.is_exporting { "Exporting…" } else { "Export Bundle" },
                    true,
                )
                .on_click(cx.listener(|this, _, _, cx| this.export(cx))),
            )
    }

    fn render_empty_state(&self, cx: &mut Context<Self>) -> impl IntoElement {
        div().flex_1().flex().items_center().justify_center().p_6().child(
            div()
                .flex()
                .flex_col()
                .items_center()
                .gap_3()
                .px_8()
                .py_8()
                .rounded_lg()
                .border_2()
                .border_color(rgb(BORDER))
                .bg(rgb(PANEL))
                .child(img(self.app_icon.clone()).size(px(64.)).rounded_lg())
                .child(
                    div()
                        .text_xl()
                        .text_color(rgb(TEXT))
                        .child("Drag & drop files, folders, or docmerge.json here"),
                )
                .child(
                    div()
                        .text_sm()
                        .text_color(rgb(MUTED))
                        .child("or use the buttons below to pick a project or add files"),
                )
                .child(
                    div()
                        .flex()
                        .gap_2()
                        .child(
                            button("empty-open", "Open Project Folder", true)
                                .on_click(cx.listener(|this, _, _, cx| this.open_project(cx))),
                        )
                        .child(
                            button("empty-add", "Add Files", false)
                                .on_click(cx.listener(|this, _, _, cx| this.add_files(cx))),
                        ),
                ),
        )
    }

    fn render_row(&self, index: usize, info: &FileRowInfo, cx: &mut Context<Self>) -> Stateful<gpui::Div> {
        let last = self.manifest.files.len().saturating_sub(1);
        let label: SharedString = info.relative_path.clone().into();
        let drag_label = label.clone();
        let size_text: SharedString = match info.size_bytes {
            Some(b) => merger::format_human_size(b).into(),
            None => "Missing".into(),
        };

        div()
            .id(("file-row", index))
            .flex()
            .items_center()
            .gap_3()
            .px_3()
            .py_1()
            .mb_1()
            .rounded_md()
            .border_1()
            .border_color(rgb(BORDER))
            .bg(rgb(PANEL))
            .hover(|s| s.bg(rgb(PANEL_HOVER)))
            .cursor_grab()
            .on_drag(
                DraggedRow { index, label: drag_label },
                |dragged, _offset, _window, cx| {
                    let label = dragged.label.clone();
                    cx.new(|_| DragRowPreview { label })
                },
            )
            .drag_over::<DraggedRow>(|s, _, _, _| s.bg(rgb(0x2f3a63)).border_color(rgb(ACCENT)))
            .on_drop(cx.listener(move |this, dragged: &DraggedRow, _window, cx| {
                this.move_row(dragged.index, index, cx);
            }))
            .child(
                div()
                    .w(px(28.))
                    .text_sm()
                    .text_color(rgb(MUTED))
                    .child(format!("{}", index + 1)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_sm()
                    .text_color(rgb(if info.missing { RED } else { TEXT }))
                    .child(label),
            )
            .child(
                div()
                    .px_2()
                    .rounded_sm()
                    .bg(rgb(BG))
                    .text_xs()
                    .text_color(rgb(ACCENT))
                    .child(info.badge.clone()),
            )
            .child(
                div()
                    .w(px(72.))
                    .text_xs()
                    .text_right()
                    .text_color(rgb(if info.missing { RED } else { MUTED }))
                    .child(size_text),
            )
            .child(
                small_button(("row-up", index), "↑", false).on_click(cx.listener(
                    move |this, _, _, cx| {
                        if index > 0 {
                            this.move_row(index, index - 1, cx);
                        }
                    },
                )),
            )
            .child(
                small_button(("row-down", index), "↓", false).on_click(cx.listener(
                    move |this, _, _, cx| {
                        if index < last {
                            this.move_row(index, index + 1, cx);
                        }
                    },
                )),
            )
            .child(
                small_button(("row-remove", index), "×", true)
                    .on_click(cx.listener(move |this, _, _, cx| this.remove_row(index, cx))),
            )
    }

    fn render_status_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let project: SharedString = match &self.project_root {
            Some(root) => format!("{} · {}", self.manifest.bundle_name, root.display()).into(),
            None => "No project".into(),
        };
        div()
            .flex()
            .items_center()
            .gap_4()
            .px_3()
            .py_1()
            .bg(rgb(PANEL))
            .border_t_1()
            .border_color(rgb(BORDER))
            .text_xs()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_color(rgb(self.status_kind.color()))
                            .child(self.status_message.clone()),
                    )
                    .when(self.last_cleared_files.is_some(), |el| {
                        el.child(
                            div()
                                .id("undo-clear-files")
                                .flex_shrink_0()
                                .px_2()
                                .py(px(1.))
                                .rounded_full()
                                .border_1()
                                .border_color(rgb(ACCENT))
                                .bg(rgb(BG))
                                .text_color(rgb(ACCENT))
                                .cursor_pointer()
                                .hover(|s| s.bg(rgb(ACCENT)).text_color(rgb(0xffffff)))
                                .child("Undo")
                                .on_click(cx.listener(|this, _, _, cx| this.undo_clear_files(cx))),
                        )
                    }),
            )
            .child(
                div()
                    .max_w(px(360.))
                    .truncate()
                    .text_color(rgb(MUTED))
                    .child(project),
            )
    }
}

impl Render for AppView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let body = if self.manifest.files.is_empty() {
            self.render_empty_state(cx).into_any_element()
        } else {
            let rows: Vec<_> = self
                .row_infos
                .iter()
                .enumerate()
                .map(|(i, info)| self.render_row(i, info, cx))
                .collect();
            div()
                .id("file-list-scroll")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .p_3()
                .children(rows)
                .into_any_element()
        };

        div()
            .id("root")
            .relative()
            .group("root-drop")
            .key_context("DocsApp")
            .track_focus(&self.focus_handle)
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(BG))
            .text_color(rgb(TEXT))
            .border_2()
            .border_color(rgba(0x00000000))
            .drag_over::<ExternalPaths>(|s, _, _, _| s.border_color(rgb(ACCENT)).bg(rgb(0x20243a)))
            .on_drop(cx.listener(|this, paths: &ExternalPaths, _window, cx| {
                this.handle_paths(paths.paths().to_vec(), cx);
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| this.cancel_clear_confirm(cx)),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, _, _, cx| this.cancel_clear_confirm(cx)),
            )
            .on_action(cx.listener(|this, _: &OpenProject, _, cx| this.open_project(cx)))
            .on_action(cx.listener(|this, _: &AddFiles, _, cx| this.add_files(cx)))
            .on_action(cx.listener(|this, _: &ExportBundle, _, cx| this.export(cx)))
            .on_action(cx.listener(|this, _: &DismissMenus, _, cx| this.dismiss_overlays(cx)))
            .child(self.render_toolbar(cx))
            .child(body)
            .child(self.render_status_bar(cx))
            .when(self.project_menu_open, |el| {
                el.child(
                    deferred(
                        div()
                            .id("project-menu-backdrop")
                            .absolute()
                            .inset_0()
                            .size_full()
                            .occlude()
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, _, cx| this.close_menus(cx)),
                            )
                            .on_mouse_down(
                                MouseButton::Right,
                                cx.listener(|this, _, _, cx| this.close_menus(cx)),
                            ),
                    )
                    .with_priority(1),
                )
            })
            .child(
                div()
                    .invisible()
                    .group_drag_over::<ExternalPaths>("root-drop", |s| s.visible())
                    .absolute()
                    .top(px(64.))
                    .left_0()
                    .right_0()
                    .flex()
                    .justify_center()
                    .child(
                        div()
                            .px_6()
                            .py_2()
                            .rounded_lg()
                            .bg(rgb(ACCENT))
                            .text_color(rgb(0xffffff))
                            .text_sm()
                            .child("Drop to add files, folders, or docmerge.json"),
                    ),
            )
    }
}
