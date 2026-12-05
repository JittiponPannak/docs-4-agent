//! Pure GPUI view: toolbar, drop zone, reorderable file list and status bar.

use std::path::PathBuf;
use std::sync::Arc;

use gpui::{
    div, img, prelude::*, px, rgb, rgba, Context, ElementId, ExternalPaths, FocusHandle, Image,
    ImageFormat, IntoElement, PathPromptOptions, Render, SharedString, Stateful, Window,
};

use crate::manifest::{self, ExportFormat, Manifest, MANIFEST_FILENAME};
use crate::merger::{self, FileRowInfo};
use crate::{AddFiles, ExportBundle, OpenProject};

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

struct ExportOutcome {
    written: Vec<PathBuf>,
    files: usize,
    words: usize,
    tokens: usize,
    warnings: Vec<String>,
}

pub struct AppView {
    project_root: Option<PathBuf>,
    manifest: Manifest,
    row_infos: Vec<FileRowInfo>,
    status_message: SharedString,
    status_kind: StatusKind,
    is_exporting: bool,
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
            include_bytes!("../icon.svg").to_vec(),
        ));
        AppView {
            project_root: None,
            manifest: Manifest::default(),
            row_infos: Vec::new(),
            status_message: "Drop files, folders or a docmerge.json to begin.".into(),
            status_kind: StatusKind::Info,
            is_exporting: false,
            focus_handle,
            app_icon,
        }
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
        if paths.is_empty() {
            return;
        }
        let mut root = self.project_root.clone();
        let mut manifest = self.manifest.clone();
        self.set_status(StatusKind::Info, "Scanning dropped items…");
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let report = manifest::ingest_paths(&mut root, &mut manifest, &paths)
                        .map_err(|e| format!("{e:#}"))?;
                    Ok::<_, String>((root, manifest, report))
                })
                .await;
            this.update(cx, |this, cx| {
                match result {
                    Ok((root, manifest, report)) => {
                        this.project_root = root;
                        this.manifest = manifest;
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
                    Err(e) => this.set_status(StatusKind::Error, format!("Drop failed: {e}")),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn open_project(&mut self, cx: &mut Context<Self>) {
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
                let dir = manifest::strip_verbatim_prefix(&dir);
                match Manifest::load_or_init(&dir) {
                    Ok((manifest, existing)) => {
                        let count = manifest.files.len();
                        this.manifest = manifest;
                        this.project_root = Some(dir.clone());
                        if this.save_manifest() {
                            let msg = if existing {
                                format!("Loaded {MANIFEST_FILENAME} ({count} files) from {}", dir.display())
                            } else {
                                format!("Initialized new project in {}", dir.display())
                            };
                            this.set_status(StatusKind::Success, msg);
                        }
                        this.refresh_rows();
                    }
                    Err(e) => this.set_status(StatusKind::Error, format!("Open failed: {e:#}")),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn add_files(&mut self, cx: &mut Context<Self>) {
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
        self.refresh_rows();
        self.save_manifest();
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
                button("open-project", "Open Project Folder", false)
                    .on_click(cx.listener(|this, _, _, cx| this.open_project(cx))),
            )
            .child(
                button("add-files", "Add Files", false)
                    .on_click(cx.listener(|this, _, _, cx| this.add_files(cx))),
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

    fn render_status_bar(&self) -> impl IntoElement {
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
                    .truncate()
                    .text_color(rgb(self.status_kind.color()))
                    .child(self.status_message.clone()),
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

fn run_export(root: &std::path::Path, manifest: &Manifest) -> Result<ExportOutcome, String> {
    let bundle = merger::load_bundle(root, manifest);
    if bundle.documents.is_empty() {
        return Err("none of the listed files could be read".to_string());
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
            .on_action(cx.listener(|this, _: &OpenProject, _, cx| this.open_project(cx)))
            .on_action(cx.listener(|this, _: &AddFiles, _, cx| this.add_files(cx)))
            .on_action(cx.listener(|this, _: &ExportBundle, _, cx| this.export(cx)))
            .child(self.render_toolbar(cx))
            .child(body)
            .child(self.render_status_bar())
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
