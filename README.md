# docs-4-agent

An offline desktop application (Rust + pure [GPUI](https://gpui.rs)) for merging ordered project documentation and text files into a single `.docx`, `.md`, or `.xml` file for AI agents, Google Docs, and NotebookLM.

## What It Does
- Accepts individual text files (`README.md`, `AGENTS.md`, `.md`, `.txt`, `.xml`, `.json`, `.yaml`, `.toml`) or folders via file picker or drag-and-drop (anywhere on the window).
- Lets you reorder files in a list (drag rows or use ↑ / ↓) and saves the order and settings per project in `docmerge.json`.
- Exports the combined files into:
  - **`.docx`** with `Heading 1` sections per file for Microsoft Word, LibreOffice Writer, Google Docs, and NotebookLM.
  - **`.md`** with normalized heading levels and file headers.
  - **`.xml`** wrapping each file in `<document index="..." path="...">` tags with `CDATA` blocks.

## `docmerge.json`
```json
{
  "bundle_name": "project-knowledge-base",
  "output_dir": "dist",
  "formats": ["docx", "md", "xml"],
  "files": ["README.md", "AGENTS.md", "docs/architecture.md"]
}
```

Dropping a `docmerge.json` loads it and makes its folder the project root. Dropping files onto an empty window initializes a project automatically. Folder drops are scanned recursively (respecting `.gitignore`; `.git`, `node_modules`, `target`, `dist` are skipped).

## Build & Run
```sh
cargo run --release
cargo test
```
On Windows, building GPUI requires the MSVC toolchain and the Windows SDK (for `fxc.exe`).

Shortcuts: `Ctrl+O` open project, `Ctrl+Shift+O` add files, `Ctrl+E` export, `Ctrl+Q` quit (`Cmd` on macOS).
