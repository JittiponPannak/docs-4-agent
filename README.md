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
  "include_file_index": true,
  "strip_html_images": true,
  "files": ["README.md", "AGENTS.md", "docs/architecture.md"]
}
```

- Source files are read with line endings normalized to `\n`.
- `include_file_index` prepends a bundled-file list (`# Bundled Files (N)` in `.md`, a `Heading 1` list in `.docx`, a `<manifest>` block plus `count` attribute in `.xml`).
- `strip_html_images` removes `<img>` tags and image/badge-only lines from Markdown files (outside code blocks) in `.md` and `.docx` output; `.xml` payloads stay raw.

Dropping a `docmerge.json` loads it and makes its folder the project root. Dropping files onto an empty window initializes a project automatically. Folder drops are scanned recursively (respecting `.gitignore`; `.git`, `node_modules`, `target`, `dist` are skipped).

## Build & Run
Launch the interactive TUI build manager (toggle target platforms, release/debug, package into `dist/`, run tests, or run `cargo clean`):
- Windows: `build.bat` (or `python build.py`)
- macOS / Linux: `./build.sh` (or `python3 build.py`)

Or use Cargo directly:
```sh
cargo run --release
cargo test
```
- **Windows:** Requires the MSVC toolchain and Windows SDK (`fxc.exe`). Embeds `icon.svg` as the `.exe` icon and runs without a console window.
- **Linux:** Requires GPUI's system dev libraries (X11/Wayland, `libxkbcommon`, `fontconfig`, `freetype`, Vulkan). `build.py` also outputs a `.desktop` entry + `icon.svg` + `install.sh` under `dist/linux/` (and on Windows can optionally invoke WSL Cargo).
- **macOS:** GPUI compiles Metal shaders via Apple's `xcrun`, so macOS binaries must be built on macOS with Xcode Command Line Tools installed. `build.py` packages `dist/macos-<arch>/docs-4-agent.app` with an `.icns` icon generated from `icon.svg`.

Shortcuts: `Ctrl+O` open project, `Ctrl+Shift+O` add files, `Ctrl+E` export, `Ctrl+Q` quit (`Cmd` on macOS).
