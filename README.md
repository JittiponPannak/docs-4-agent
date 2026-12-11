# docs-4-agent

An offline desktop app and headless CLI built with Rust and pure [GPUI](https://gpui.rs) that merges ordered project docs and text files into a single `.docx`, `.md`, or `.xml` bundle—ready for external LLMs, AI agents, Google Docs, and NotebookLM.

## Preview

<center>
<img src="main.png" width=80%></img>
</center>

## Why

I built this while working on [KaizerVibe](https://github.com/JittiponPannak/KaizerVibe) and using Gemini Notebooks to plan things out. Re-uploading multiple text sources every time the project changed got tedious fast—so I did the next best thing and reinvented a text-merging app in Rust.

## Goal

Make it effortless to combine ordered project files into one clean, self-contained document that external LLMs and AI agents can read, reference, and audit.

## What It Does

* **Flexible Input:** Open projects or add files via the `Project ▾` dropdown menu (`Open Project Folder…`, `Add Files…`, and a `Recently Opened Projects ▸` flyout backed by OS-native recent-projects storage), or drag and drop them anywhere onto the window.
  * **Individual files:** Accepts any valid UTF-8 text file (including source code like `.rs`, `.py`, or `.ts`); binary files are skipped.
  * **Folder drops:** Recursively scans folders while respecting `.gitignore` (skipping hidden dotfiles/dotdirs via standard ignore filters, plus `.git`, `node_modules`, `target`, and `dist`) for supported text and doc formats (`.md`, `.markdown`, `.txt`, `.xml`, `.json`, `.toml`, `.yaml`, `.yml`, `.rst`, `.adoc`, `.csv`).
* **Ordered Project Bundles:** Reorder files by dragging rows or using `↑` / `↓`, remove entries with `×`, clear all files with the two-step `Clear` / `Confirm Clear?` toolbar button (with one-click status-bar `Undo`), and automatically save your file order and settings per project in `docmerge.json`.
* **Multi-Format Export:** Toggle any combination of output formats directly from the toolbar:
  * **`.docx`** — Formatted with `Title` and `Heading 1`–`Heading 4` outlines per file (plus shaded `Consolas` code blocks) for Microsoft Word, LibreOffice Writer, Google Docs, and NotebookLM.
  * **`.md`** — Merged Markdown with `# File: <path>` headers, shifted ATX heading levels outside code fences, and fenced code blocks for non-Markdown files.
  * **`.xml`** — Structured `<documents bundle="..." count="...">` output wrapping each raw file in `<document index="..." path="...">` tags with safe `CDATA` blocks.
* **Export Summary:** Reports total files, word count, and approximate token count (`chars / 4`) in the status bar after exporting, along with warnings for any missing or unreadable files.

## `docmerge.json`

Each project stores its bundle configuration in a `docmerge.json` file at the project root:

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

* **Normalization:** Strips UTF-8 BOMs and normalizes line endings to `\n`.
* **`include_file_index` (`File Index` toggle):** Prepends a table of bundled files (`# Bundled Files (N)` in `.md`, a `Heading 1` list in `.docx`, and a `<manifest>` block in `.xml` alongside the `count` attribute on `<documents>`).
* **`strip_html_images` (`Strip Images` toggle):** Cleans Markdown files outside code spans and fences in `.md` and `.docx` exports by removing HTML `<img>` tags and badge/empty-alt lines, while replacing meaningful standalone Markdown images with `[Image: alt]`. `.xml` payloads always stay raw.

Dropping a `docmerge.json` onto the window loads it and sets its folder as the project root. Dropping files or folders onto an empty window initializes a project automatically.

## Recent Projects

The `Recently Opened Projects ▸` menu stores up to 12 recently opened project folders in an OS-native `recent.json` file:

* **Windows:** `%APPDATA%\docs-4-agent\recent.json` (typically `C:\Users\<Username>\AppData\Roaming\docs-4-agent\recent.json`)
* **macOS:** `~/Library/Application Support/docs-4-agent/recent.json`
* **Linux:** `$XDG_CONFIG_HOME/docs-4-agent/recent.json` (falls back to `~/.config/docs-4-agent/recent.json`)

*(If you'd prefer a portable `recent.json` next to the executable instead of the OS config folder, you can customize `default_recent_path()` in `crates/docs-4-agent-core/src/recent.rs`.)*

## CLI Usage

`docs-4-agent` is the combined GUI + CLI binary: running it with no arguments launches the GUI, and passing arguments runs headlessly without initializing a window.

If you only need headless automation (or want a lightweight executable with zero GPUI/graphics dependencies and a native console subsystem on Windows), use the standalone `docs-4-agent-cli` binary instead (running `docs-4-agent-cli` with no arguments prints usage help):

```sh
# Initialize docmerge.json and add files or folders
docs-4-agent init . README.md docs/
docs-4-agent add CHANGELOG.md --project ./my-project
docs-4-agent list ./my-project
docs-4-agent clear ./my-project   # or pass path/to/docmerge.json

# Or use the standalone CLI binary directly
docs-4-agent-cli export ./my-project
docs-4-agent --headless ./my-project/docmerge.json -f md,xml -o ./out -n agent-pack

# In-memory export overrides (do not modify docmerge.json)
docs-4-agent export . --no-index --keep-images -q
```

Flags for `export` / `--headless`: `-f, --formats <csv>` (`docx,md,xml`), `-o, --out <dir>`, `-n, --name <name>`, `--no-index` / `--file-index`, `--keep-images` / `--strip-images`, `-q, --quiet`, `-h, --help`, `-V, --version`.

## Keyboard Shortcuts

| Action | Windows / Linux | macOS |
| ----- | ----- | ----- |
| Open project folder | `Ctrl+O` | `Cmd+O` |
| Add files | `Ctrl+Shift+O` | `Cmd+Shift+O` |
| Export bundle | `Ctrl+E` | `Cmd+E` |
| Dismiss menus / cancel clear | `Escape` | `Escape` |
| Quit | `Ctrl+Q` | `Cmd+Q` |

## Platform Support

> **Note:** The author has only tested this project on **Windows**. **macOS** and **Linux** builds have not been tested yet.

| Platform | Tested | Notes |
| ----- | :---: | ----- |
| **Windows** | ✅ | Tested by the author (MSVC toolchain + Windows SDK). |
| **macOS** | ❌ | Not tested yet (must be built on macOS with Xcode Command Line Tools). |
| **Linux** | ❌ | Not tested yet (requires GPUI system dev libraries). |

## Build & Run

### Interactive TUI Build Manager

Use the stdlib-only Python TUI build manager to toggle target platforms, switch between `release` and `debug`, choose which workspace binaries to build (`GUI + CLI`, `CLI only`, or `Both`), package builds into `dist/`, run tests, or run `cargo clean`:

* **Windows:** `build.bat` (or `python build.py`)
* **macOS / Linux:** `./build.sh` (or `python3 build.py`)

Non-interactive CLI flags are also supported for scripting:

```sh
python3 build.py --build --platforms windows,linux
python3 build.py --build --cli-only
python3 build.py --build --bin both
python3 build.py --test
python3 build.py --clean       # or --clean-all to also remove dist/
```

### Cargo Directly

The repository is structured as a 3-crate Cargo workspace (`docs-4-agent-core`, `docs-4-agent-cli`, and `docs-4-agent-gui`):

```sh
cargo run -p docs-4-agent-gui --release
cargo build -p docs-4-agent-cli --release
cargo build --workspace
cargo test --workspace
```

### Platform Notes

* **Standalone CLI (`docs-4-agent-cli`):** Builds with zero GPUI or graphics system dependencies on all platforms and uses the native console subsystem on Windows.
* **Windows (`docs-4-agent`):** Requires the MSVC toolchain and Windows SDK (`fxc.exe`). Embeds `icon.svg` as the `.exe` icon and runs without a console window (attaching to the parent console when CLI flags are passed).
* **Linux (`docs-4-agent`):** Requires GPUI's system dev libraries (X11/Wayland, `libxkbcommon`, `fontconfig`, `freetype`, Vulkan). `build.py` packages the binary with a `.desktop` entry, `icon.svg`, and `install.sh` under `dist/linux/` (and can optionally invoke WSL Cargo on Windows).
* **macOS (`docs-4-agent`):** GPUI compiles Metal shaders via Apple's `xcrun`, so macOS GUI binaries must be built on macOS with Xcode Command Line Tools installed. `build.py` packages `dist/macos-<arch>/docs-4-agent.app` with an `.icns` icon generated from `icon.svg`.

## AI Notice

This project was vibe-coded with AI assistance, with human review of the end result and manual code inspections.

Models used:

* Gemini 4 Neon
* Claude Sonnet 5.5
* Gemini 4 Hydrogen
