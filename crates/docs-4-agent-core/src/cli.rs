//! Headless CLI argument parsing and command execution for `docs-4-agent`.

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use crate::export::run_export;
use crate::manifest::{
    ingest_paths, is_valid_utf8_text_file, strip_verbatim_prefix, ExportFormat, Manifest,
    MANIFEST_FILENAME,
};
use crate::merger::{format_human_size, inspect_manifest_files};

const VERSION: &str = env!("CARGO_PKG_VERSION");

const HELP_TEXT: &str = "\
docs-4-agent — Merge project docs into .docx, .md, and .xml bundles

USAGE:
  docs-4-agent                          Launch the GUI
  docs-4-agent export [PATH] [OPTIONS]  Export bundle headlessly
  docs-4-agent --headless [PATH] [OPTIONS]
  docs-4-agent init [DIR] [PATHS...]    Initialize docmerge.json and optionally add paths
  docs-4-agent add <PATHS...> [--project <DIR>]
                                        Add files/folders to an existing docmerge.json
  docs-4-agent list [PATH]              List ordered files in docmerge.json
  docs-4-agent clear [PATH]             Clear all files from docmerge.json

EXPORT OPTIONS:
  -f, --formats <csv>   Comma-separated formats: docx,md,xml (in-memory override)
  -o, --out <dir>       Override output directory (in-memory override)
  -n, --name <name>     Override bundle_name (in-memory override)
      --no-index        Disable bundled file index header (in-memory override)
      --file-index      Enable bundled file index header (in-memory override)
      --keep-images     Keep HTML <img> tags and image badges (in-memory override)
      --strip-images    Strip HTML <img> tags and image badges (in-memory override)
  -q, --quiet           Suppress normal stdout (errors still print to stderr)

OTHER OPTIONS:
  -h, --help            Show this help message
  -V, --version         Show version
";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExportOptions {
    pub path: PathBuf,
    pub formats: Option<Vec<ExportFormat>>,
    pub out_dir: Option<String>,
    pub bundle_name: Option<String>,
    pub include_file_index: Option<bool>,
    pub strip_html_images: Option<bool>,
    pub quiet: bool,
}

impl Default for ExportOptions {
    fn default() -> Self {
        ExportOptions {
            path: PathBuf::from("."),
            formats: None,
            out_dir: None,
            bundle_name: None,
            include_file_index: None,
            strip_html_images: None,
            quiet: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    Help,
    Version,
    Export(ExportOptions),
    Init { dir: PathBuf, paths: Vec<PathBuf> },
    Add { project: PathBuf, paths: Vec<PathBuf> },
    List { path: PathBuf },
    Clear { path: PathBuf },
}

fn parse_formats_csv(raw: &str) -> Result<Vec<ExportFormat>, String> {
    if raw.trim().is_empty() {
        return Err("--formats requires a non-empty comma-separated list (docx,md,xml)".into());
    }
    let mut selected = Vec::new();
    for part in raw.split(',') {
        let token = part.trim().to_ascii_lowercase();
        let fmt = match token.as_str() {
            "docx" => ExportFormat::Docx,
            "md" => ExportFormat::Md,
            "xml" => ExportFormat::Xml,
            "" => {
                return Err(format!(
                    "empty format entry in --formats '{raw}' (expected docx,md,xml)"
                ))
            }
            other => {
                return Err(format!(
                    "unknown format '{other}' (expected any of: docx, md, xml)"
                ))
            }
        };
        if !selected.contains(&fmt) {
            selected.push(fmt);
        }
    }
    selected.sort_by_key(|f| ExportFormat::ALL.iter().position(|a| a == f));
    Ok(selected)
}

fn take_value<'a>(
    flag: &str,
    inline: Option<&'a str>,
    iter: &mut std::iter::Peekable<std::slice::Iter<'a, String>>,
) -> Result<String, String> {
    if let Some(v) = inline {
        return Ok(v.to_string());
    }
    iter.next()
        .cloned()
        .ok_or_else(|| format!("missing value for {flag}"))
}

fn split_flag_eq(arg: &str) -> (&str, Option<&str>) {
    match arg.split_once('=') {
        Some((k, v)) => (k, Some(v)),
        None => (arg, None),
    }
}

fn parse_export_args(rest: &[String]) -> Result<Command, String> {
    let mut opts = ExportOptions::default();
    let mut positional: Option<PathBuf> = None;
    let mut end_of_flags = false;
    let mut iter = rest.iter().peekable();

    while let Some(arg) = iter.next() {
        if !end_of_flags && arg == "--" {
            end_of_flags = true;
            continue;
        }
        if !end_of_flags && (arg == "-h" || arg == "--help") {
            return Ok(Command::Help);
        }
        if !end_of_flags && arg.starts_with('-') && arg != "-" {
            let (flag, inline) = split_flag_eq(arg);
            match flag {
                "-f" | "--formats" => {
                    let val = take_value(flag, inline, &mut iter)?;
                    opts.formats = Some(parse_formats_csv(&val)?);
                }
                "-o" | "--out" => {
                    let val = take_value(flag, inline, &mut iter)?;
                    if val.trim().is_empty() {
                        return Err(format!("{flag} requires a non-empty directory"));
                    }
                    opts.out_dir = Some(val);
                }
                "-n" | "--name" => {
                    let val = take_value(flag, inline, &mut iter)?;
                    if val.trim().is_empty() {
                        return Err(format!("{flag} requires a non-empty bundle name"));
                    }
                    opts.bundle_name = Some(val);
                }
                "--no-index" => {
                    if inline.is_some() {
                        return Err(format!("{flag} does not take a value"));
                    }
                    opts.include_file_index = Some(false);
                }
                "--file-index" => {
                    if inline.is_some() {
                        return Err(format!("{flag} does not take a value"));
                    }
                    opts.include_file_index = Some(true);
                }
                "--keep-images" => {
                    if inline.is_some() {
                        return Err(format!("{flag} does not take a value"));
                    }
                    opts.strip_html_images = Some(false);
                }
                "--strip-images" => {
                    if inline.is_some() {
                        return Err(format!("{flag} does not take a value"));
                    }
                    opts.strip_html_images = Some(true);
                }
                "-q" | "--quiet" => {
                    if inline.is_some() {
                        return Err(format!("{flag} does not take a value"));
                    }
                    opts.quiet = true;
                }
                _ => return Err(format!("unknown flag: {arg}")),
            }
        } else if positional.is_none() {
            positional = Some(PathBuf::from(arg));
        } else {
            return Err(format!("unexpected extra argument: {arg}"));
        }
    }

    if let Some(p) = positional {
        opts.path = p;
    }
    Ok(Command::Export(opts))
}

fn parse_init_args(rest: &[String]) -> Result<Command, String> {
    let mut positionals: Vec<PathBuf> = Vec::new();
    let mut end_of_flags = false;
    for arg in rest {
        if !end_of_flags && arg == "--" {
            end_of_flags = true;
            continue;
        }
        if !end_of_flags && (arg == "-h" || arg == "--help") {
            return Ok(Command::Help);
        }
        if !end_of_flags && arg.starts_with('-') && arg != "-" {
            return Err(format!("unknown flag for init: {arg}"));
        }
        positionals.push(PathBuf::from(arg));
    }

    if positionals.is_empty() {
        Ok(Command::Init {
            dir: PathBuf::from("."),
            paths: Vec::new(),
        })
    } else {
        let dir = positionals.remove(0);
        Ok(Command::Init {
            dir,
            paths: positionals,
        })
    }
}

fn parse_add_args(rest: &[String]) -> Result<Command, String> {
    let mut project = PathBuf::from(".");
    let mut paths: Vec<PathBuf> = Vec::new();
    let mut end_of_flags = false;
    let mut iter = rest.iter().peekable();

    while let Some(arg) = iter.next() {
        if !end_of_flags && arg == "--" {
            end_of_flags = true;
            continue;
        }
        if !end_of_flags && (arg == "-h" || arg == "--help") {
            return Ok(Command::Help);
        }
        if !end_of_flags && arg.starts_with('-') && arg != "-" {
            let (flag, inline) = split_flag_eq(arg);
            match flag {
                "-p" | "--project" => {
                    let val = take_value(flag, inline, &mut iter)?;
                    if val.trim().is_empty() {
                        return Err(format!("{flag} requires a non-empty directory"));
                    }
                    project = PathBuf::from(val);
                }
                _ => return Err(format!("unknown flag for add: {arg}")),
            }
        } else {
            paths.push(PathBuf::from(arg));
        }
    }

    if paths.is_empty() {
        return Err("add requires at least one file or folder path".into());
    }
    Ok(Command::Add { project, paths })
}

fn parse_list_args(rest: &[String]) -> Result<Command, String> {
    let mut path: Option<PathBuf> = None;
    let mut end_of_flags = false;
    for arg in rest {
        if !end_of_flags && arg == "--" {
            end_of_flags = true;
            continue;
        }
        if !end_of_flags && (arg == "-h" || arg == "--help") {
            return Ok(Command::Help);
        }
        if !end_of_flags && arg.starts_with('-') && arg != "-" {
            return Err(format!("unknown flag for list: {arg}"));
        }
        if path.is_none() {
            path = Some(PathBuf::from(arg));
        } else {
            return Err(format!("unexpected extra argument for list: {arg}"));
        }
    }
    Ok(Command::List {
        path: path.unwrap_or_else(|| PathBuf::from(".")),
    })
}

fn parse_clear_args(rest: &[String]) -> Result<Command, String> {
    let mut path: Option<PathBuf> = None;
    let mut end_of_flags = false;
    for arg in rest {
        if !end_of_flags && arg == "--" {
            end_of_flags = true;
            continue;
        }
        if !end_of_flags && (arg == "-h" || arg == "--help") {
            return Ok(Command::Help);
        }
        if !end_of_flags && arg.starts_with('-') && arg != "-" {
            return Err(format!("unknown flag for clear: {arg}"));
        }
        if path.is_none() {
            path = Some(PathBuf::from(arg));
        } else {
            return Err(format!("unexpected extra argument for clear: {arg}"));
        }
    }
    Ok(Command::Clear {
        path: path.unwrap_or_else(|| PathBuf::from(".")),
    })
}

pub fn parse_args(args: &[String]) -> Result<Command, String> {
    let Some(first) = args.first() else {
        return Ok(Command::Help);
    };
    match first.as_str() {
        "-h" | "--help" | "help" => Ok(Command::Help),
        "-V" | "--version" => {
            if args.len() > 1 {
                return Err(format!("unexpected argument after {first}: {}", args[1]));
            }
            Ok(Command::Version)
        }
        "export" | "--headless" => parse_export_args(&args[1..]),
        "init" => parse_init_args(&args[1..]),
        "add" => parse_add_args(&args[1..]),
        "list" => parse_list_args(&args[1..]),
        "clear" => parse_clear_args(&args[1..]),
        other => Err(format!(
            "unknown command or option '{other}' (run with --help for usage)"
        )),
    }
}

fn clean_abs(path: &Path) -> PathBuf {
    match fs::canonicalize(path) {
        Ok(p) => strip_verbatim_prefix(&p),
        Err(_) => strip_verbatim_prefix(path),
    }
}

/// Resolves either a project directory or a direct path to `docmerge.json`.
fn resolve_manifest_path(path: &Path) -> Result<(PathBuf, PathBuf), String> {
    if path.is_file() {
        let abs_manifest = clean_abs(path);
        let root = abs_manifest
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from("."));
        return Ok((root, abs_manifest));
    }
    if path.is_dir() {
        let root = clean_abs(path);
        let manifest_path = root.join(MANIFEST_FILENAME);
        if !manifest_path.is_file() {
            return Err(format!(
                "missing {} in {}",
                MANIFEST_FILENAME,
                root.display()
            ));
        }
        return Ok((root, manifest_path));
    }
    Err(format!("path does not exist: {}", path.display()))
}

fn exec_export<W1: Write, W2: Write>(
    opts: ExportOptions,
    out: &mut W1,
    err: &mut W2,
) -> Result<(), String> {
    let (root, manifest_path) = resolve_manifest_path(&opts.path)?;
    let mut manifest = Manifest::load(&manifest_path).map_err(|e| format!("{e:#}"))?;

    // Apply overrides only to the in-memory Manifest; never save back to docmerge.json.
    if let Some(formats) = opts.formats {
        manifest.formats = formats;
    }
    if let Some(out_dir) = opts.out_dir {
        manifest.output_dir = out_dir;
    }
    if let Some(name) = opts.bundle_name {
        manifest.bundle_name = name;
    }
    if let Some(idx) = opts.include_file_index {
        manifest.include_file_index = idx;
    }
    if let Some(strip) = opts.strip_html_images {
        manifest.strip_html_images = strip;
    }

    let outcome = run_export(&root, &manifest)?;
    for warning in &outcome.warnings {
        let _ = writeln!(err, "warning: {warning}");
    }
    if !opts.quiet {
        for p in &outcome.written {
            let _ = writeln!(out, "{}", p.display());
        }
        let _ = writeln!(
            out,
            "Exported {} file(s), {} words, ~{} tokens",
            outcome.files, outcome.words, outcome.tokens
        );
    }
    Ok(())
}

fn is_manifest_file(path: &Path) -> bool {
    path.is_file()
        && path
            .file_name()
            .map(|n| n.to_string_lossy().eq_ignore_ascii_case(MANIFEST_FILENAME))
            .unwrap_or(false)
}

fn ingest_cli_paths<W1: Write>(
    root: &Path,
    manifest: &mut Manifest,
    paths: &[PathBuf],
    out: &mut W1,
) -> Result<(), String> {
    let mut valid_paths = Vec::new();
    let mut errors = Vec::new();

    for p in paths {
        if !p.exists() {
            errors.push(format!("path does not exist: {}", p.display()));
        } else if is_manifest_file(p) {
            errors.push(format!(
                "cannot add {} as an input file (use --project to select a project): {}",
                MANIFEST_FILENAME,
                p.display()
            ));
        } else if p.is_dir() {
            valid_paths.push(p.clone());
        } else if p.is_file() {
            match is_valid_utf8_text_file(p) {
                Ok(true) => valid_paths.push(p.clone()),
                Ok(false) => {
                    errors.push(format!("cannot add binary or non-UTF-8 file: {}", p.display()))
                }
                Err(e) => errors.push(format!("unreadable file {}: {e:#}", p.display())),
            }
        } else {
            errors.push(format!("unreadable or unsupported path: {}", p.display()));
        }
    }

    if !valid_paths.is_empty() {
        let mut opt_root = Some(root.to_path_buf());
        let report = ingest_paths(&mut opt_root, manifest, &valid_paths)
            .map_err(|e| format!("{e:#}"))?;
        let _ = writeln!(out, "{}", report.summary());
        if report.skipped_binary > 0 {
            errors.push(format!(
                "skipped {} binary/non-UTF-8 file(s)",
                report.skipped_binary
            ));
        }
        if report.skipped_unreadable > 0 {
            errors.push(format!(
                "skipped {} unreadable path(s)",
                report.skipped_unreadable
            ));
        }
    }

    if !errors.is_empty() {
        return Err(errors.join("\nerror: "));
    }
    Ok(())
}

fn exec_init<W1: Write>(
    dir: PathBuf,
    paths: Vec<PathBuf>,
    out: &mut W1,
) -> Result<(), String> {
    if dir.exists() && !dir.is_dir() {
        return Err(format!("{} exists and is not a directory", dir.display()));
    }
    if !dir.exists() {
        fs::create_dir_all(&dir)
            .map_err(|e| format!("failed to create {}: {e}", dir.display()))?;
    }
    let root = clean_abs(&dir);
    let (mut manifest, existed) = Manifest::load_or_init(&root).map_err(|e| format!("{e:#}"))?;
    let manifest_path = if existed {
        root.join(MANIFEST_FILENAME)
    } else {
        manifest.save(&root).map_err(|e| format!("{e:#}"))?
    };

    if existed {
        let _ = writeln!(out, "Loaded existing {}", manifest_path.display());
    } else {
        let _ = writeln!(out, "Initialized {}", manifest_path.display());
    }

    if !paths.is_empty() {
        ingest_cli_paths(&root, &mut manifest, &paths, out)?;
    }
    Ok(())
}

fn exec_add<W1: Write>(
    project: PathBuf,
    paths: Vec<PathBuf>,
    out: &mut W1,
) -> Result<(), String> {
    let (root, manifest_path) = resolve_manifest_path(&project)?;
    let mut manifest = Manifest::load(&manifest_path).map_err(|e| format!("{e:#}"))?;
    ingest_cli_paths(&root, &mut manifest, &paths, out)
}

fn exec_list<W1: Write>(path: PathBuf, out: &mut W1) -> Result<(), String> {
    let (root, manifest_path) = resolve_manifest_path(&path)?;
    let manifest = Manifest::load(&manifest_path).map_err(|e| format!("{e:#}"))?;
    let rows = inspect_manifest_files(Some(&root), &manifest.files);
    if rows.is_empty() {
        let _ = writeln!(out, "(no files in {})", manifest_path.display());
        return Ok(());
    }
    for (idx, row) in rows.iter().enumerate() {
        let status = match row.size_bytes {
            Some(bytes) if !row.missing => format_human_size(bytes),
            _ => "[MISSING]".to_string(),
        };
        let _ = writeln!(
            out,
            "{:>3}. [{}] {} ({})",
            idx + 1,
            row.badge,
            row.relative_path,
            status
        );
    }
    Ok(())
}

fn exec_clear<W1: Write>(path: PathBuf, out: &mut W1) -> Result<(), String> {
    let (root, manifest_path) = resolve_manifest_path(&path)?;
    let mut manifest = Manifest::load(&manifest_path).map_err(|e| format!("{e:#}"))?;
    let count = manifest.files.len();
    if count == 0 {
        let _ = writeln!(out, "Cleared 0 files from {}", manifest_path.display());
        return Ok(());
    }
    manifest.files.clear();
    let saved_path = manifest.save(&root).map_err(|e| format!("{e:#}"))?;
    let noun = if count == 1 { "file" } else { "files" };
    let _ = writeln!(out, "Cleared {count} {noun} from {}", saved_path.display());
    Ok(())
}

pub fn run_with_io<W1: Write, W2: Write>(args: &[String], out: &mut W1, err: &mut W2) -> i32 {
    let cmd = match parse_args(args) {
        Ok(c) => c,
        Err(msg) => {
            let _ = writeln!(err, "error: {msg}");
            return 2;
        }
    };

    let res = match cmd {
        Command::Help => {
            let _ = write!(out, "{HELP_TEXT}");
            return 0;
        }
        Command::Version => {
            let _ = writeln!(out, "docs-4-agent {VERSION}");
            return 0;
        }
        Command::Export(opts) => exec_export(opts, out, err),
        Command::Init { dir, paths } => exec_init(dir, paths, out),
        Command::Add { project, paths } => exec_add(project, paths, out),
        Command::List { path } => exec_list(path, out),
        Command::Clear { path } => exec_clear(path, out),
    };

    match res {
        Ok(()) => 0,
        Err(msg) => {
            let _ = writeln!(err, "error: {msg}");
            1
        }
    }
}

pub fn run(args: &[String]) -> i32 {
    let mut stdout = io::stdout();
    let mut stderr = io::stderr();
    run_with_io(args, &mut stdout, &mut stderr)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    fn s(items: &[&str]) -> Vec<String> {
        items.iter().map(|x| (*x).to_string()).collect()
    }

    #[test]
    fn parses_help_and_version() {
        assert_eq!(parse_args(&s(&["-h"])).unwrap(), Command::Help);
        assert_eq!(parse_args(&s(&["--help"])).unwrap(), Command::Help);
        assert_eq!(parse_args(&s(&["export", "--help"])).unwrap(), Command::Help);
        assert_eq!(parse_args(&s(&["-V"])).unwrap(), Command::Version);
        assert_eq!(parse_args(&s(&["--version"])).unwrap(), Command::Version);
        assert!(parse_args(&s(&["--version", "extra"])).is_err());
    }

    #[test]
    fn parses_export_and_headless_alias() {
        let a = parse_args(&s(&[
            "export",
            "proj",
            "-f",
            "xml,md",
            "-o",
            "out",
            "-n",
            "bundle",
            "--no-index",
            "--keep-images",
            "-q",
        ]))
        .unwrap();
        let b = parse_args(&s(&[
            "--headless",
            "--formats=xml,md",
            "--out=out",
            "--name=bundle",
            "--no-index",
            "--keep-images",
            "--quiet",
            "proj",
        ]))
        .unwrap();
        assert_eq!(a, b);
        assert_eq!(
            a,
            Command::Export(ExportOptions {
                path: PathBuf::from("proj"),
                formats: Some(vec![ExportFormat::Md, ExportFormat::Xml]),
                out_dir: Some("out".into()),
                bundle_name: Some("bundle".into()),
                include_file_index: Some(false),
                strip_html_images: Some(false),
                quiet: true,
            })
        );
    }

    #[test]
    fn parses_toggle_overrides_back_to_true() {
        let c = parse_args(&s(&[
            "export",
            "--no-index",
            "--file-index",
            "--keep-images",
            "--strip-images",
        ]))
        .unwrap();
        assert_eq!(
            c,
            Command::Export(ExportOptions {
                include_file_index: Some(true),
                strip_html_images: Some(true),
                ..Default::default()
            })
        );
    }

    #[test]
    fn parses_init_add_list() {
        assert_eq!(
            parse_args(&s(&["init"])).unwrap(),
            Command::Init {
                dir: PathBuf::from("."),
                paths: vec![],
            }
        );
        assert_eq!(
            parse_args(&s(&["init", "proj", "a.md", "b.txt"])).unwrap(),
            Command::Init {
                dir: PathBuf::from("proj"),
                paths: vec![PathBuf::from("a.md"), PathBuf::from("b.txt")],
            }
        );
        assert_eq!(
            parse_args(&s(&["add", "--project", "proj", "a.md", "docs"])).unwrap(),
            Command::Add {
                project: PathBuf::from("proj"),
                paths: vec![PathBuf::from("a.md"), PathBuf::from("docs")],
            }
        );
        assert_eq!(
            parse_args(&s(&["add", "a.md", "-p", "proj"])).unwrap(),
            Command::Add {
                project: PathBuf::from("proj"),
                paths: vec![PathBuf::from("a.md")],
            }
        );
        assert_eq!(
            parse_args(&s(&["list", "proj/docmerge.json"])).unwrap(),
            Command::List {
                path: PathBuf::from("proj/docmerge.json"),
            }
        );
    }

    #[test]
    fn rejects_invalid_args() {
        assert!(parse_args(&s(&["--bogus"])).is_err());
        assert!(parse_args(&s(&["export", "--bogus"])).is_err());
        assert!(parse_args(&s(&["export", "-f", "pdf"])).is_err());
        assert!(parse_args(&s(&["export", "-f", ""])).is_err());
        assert!(parse_args(&s(&["export", "-o"])).is_err());
        assert!(parse_args(&s(&["export", "a", "b"])).is_err());
        assert!(parse_args(&s(&["add"])).is_err());
        assert!(parse_args(&s(&["list", "a", "b"])).is_err());
    }

    #[test]
    fn run_with_io_end_to_end() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        fs::write(root.join("README.md"), "# Hi <img src=\"a.png\"/>\nbody\n").unwrap();
        fs::write(root.join("note.txt"), "hello world").unwrap();

        let (mut out, mut err) = (Vec::new(), Vec::new());
        let code = run_with_io(
            &s(&[
                "init",
                root.to_str().unwrap(),
                root.join("README.md").to_str().unwrap(),
            ]),
            &mut out,
            &mut err,
        );
        assert_eq!(code, 0, "stderr: {}", String::from_utf8_lossy(&err));

        out.clear();
        err.clear();
        let code = run_with_io(
            &s(&[
                "add",
                "--project",
                root.to_str().unwrap(),
                root.join("note.txt").to_str().unwrap(),
            ]),
            &mut out,
            &mut err,
        );
        assert_eq!(code, 0);
        assert!(String::from_utf8_lossy(&out).contains("Added 1 file"));

        let before_manifest = fs::read_to_string(root.join(MANIFEST_FILENAME)).unwrap();

        out.clear();
        err.clear();
        let out_dir = root.join("custom_out");
        let code = run_with_io(
            &s(&[
                "export",
                root.to_str().unwrap(),
                "-f",
                "md",
                "-o",
                out_dir.to_str().unwrap(),
                "-n",
                "override-name",
                "--no-index",
                "--keep-images",
            ]),
            &mut out,
            &mut err,
        );
        assert_eq!(code, 0, "stderr: {}", String::from_utf8_lossy(&err));
        let stdout = String::from_utf8_lossy(&out);
        assert!(stdout.contains("override-name.md"));
        assert!(stdout.contains("Exported 2 file(s)"));

        let after_manifest = fs::read_to_string(root.join(MANIFEST_FILENAME)).unwrap();
        assert_eq!(before_manifest, after_manifest);

        let md = fs::read_to_string(out_dir.join("override-name.md")).unwrap();
        assert!(!md.contains("Bundled Files"));
        assert!(md.contains("<img src=\"a.png\"/>"));
    }

    #[test]
    fn init_and_add_return_nonzero_for_missing_and_binary_paths() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        fs::write(root.join("good.md"), "# Good").unwrap();
        fs::write(root.join("bin.dat"), [0u8, 159, 146, 150]).unwrap();

        let (mut out, mut err) = (Vec::new(), Vec::new());
        let code = run_with_io(
            &s(&[
                "init",
                root.to_str().unwrap(),
                root.join("missing.md").to_str().unwrap(),
            ]),
            &mut out,
            &mut err,
        );
        assert_ne!(code, 0);
        assert!(String::from_utf8_lossy(&err).contains("path does not exist"));

        out.clear();
        err.clear();
        let code = run_with_io(
            &s(&[
                "add",
                "--project",
                root.to_str().unwrap(),
                root.join("bin.dat").to_str().unwrap(),
            ]),
            &mut out,
            &mut err,
        );
        assert_ne!(code, 0);
        assert!(String::from_utf8_lossy(&err).contains("binary or non-UTF-8"));

        out.clear();
        err.clear();
        let code = run_with_io(
            &s(&[
                "add",
                "--project",
                root.to_str().unwrap(),
                root.join("good.md").to_str().unwrap(),
                root.join("also_missing.md").to_str().unwrap(),
            ]),
            &mut out,
            &mut err,
        );
        assert_ne!(code, 0);
        assert!(String::from_utf8_lossy(&err).contains("path does not exist"));
        let manifest = Manifest::load(&root.join(MANIFEST_FILENAME)).unwrap();
        assert_eq!(manifest.files, vec!["good.md"]);
    }

    #[test]
    fn add_rejects_manifest_file_without_switching_project_root() {
        let dir = tempdir().unwrap();
        let proj_a = dir.path().join("proj_a");
        let proj_b = dir.path().join("proj_b");
        fs::create_dir_all(&proj_a).unwrap();
        fs::create_dir_all(&proj_b).unwrap();
        fs::write(proj_a.join("a.md"), "# A").unwrap();

        let (mut out, mut err) = (Vec::new(), Vec::new());
        assert_eq!(
            run_with_io(&s(&["init", proj_a.to_str().unwrap()]), &mut out, &mut err),
            0
        );
        assert_eq!(
            run_with_io(&s(&["init", proj_b.to_str().unwrap()]), &mut out, &mut err),
            0
        );
        let b_before = fs::read_to_string(proj_b.join(MANIFEST_FILENAME)).unwrap();

        out.clear();
        err.clear();
        let code = run_with_io(
            &s(&[
                "add",
                "--project",
                proj_a.to_str().unwrap(),
                proj_b.join(MANIFEST_FILENAME).to_str().unwrap(),
                proj_a.join("a.md").to_str().unwrap(),
            ]),
            &mut out,
            &mut err,
        );
        assert_ne!(code, 0);
        let stderr = String::from_utf8_lossy(&err);
        assert!(stderr.contains("cannot add docmerge.json as an input file"));

        let a_manifest = Manifest::load(&proj_a.join(MANIFEST_FILENAME)).unwrap();
        assert_eq!(a_manifest.files, vec!["a.md"]);
        let b_after = fs::read_to_string(proj_b.join(MANIFEST_FILENAME)).unwrap();
        assert_eq!(b_before, b_after);
    }

    #[test]
    fn parses_clear_args() {
        assert_eq!(
            parse_args(&s(&["clear"])).unwrap(),
            Command::Clear {
                path: PathBuf::from("."),
            }
        );
        assert_eq!(
            parse_args(&s(&["clear", "proj"])).unwrap(),
            Command::Clear {
                path: PathBuf::from("proj"),
            }
        );
        assert_eq!(
            parse_args(&s(&["clear", "proj/docmerge.json"])).unwrap(),
            Command::Clear {
                path: PathBuf::from("proj/docmerge.json"),
            }
        );
        assert_eq!(parse_args(&s(&["clear", "-h"])).unwrap(), Command::Help);
        assert_eq!(parse_args(&s(&["clear", "--help"])).unwrap(), Command::Help);
        assert!(parse_args(&s(&["clear", "--bogus"])).is_err());
        assert!(parse_args(&s(&["clear", "a", "b"])).is_err());
    }

    #[test]
    fn clear_end_to_end_directory_and_manifest_path() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        fs::write(root.join("README.md"), "# Hi\n").unwrap();
        fs::write(root.join("note.txt"), "hello").unwrap();

        let (mut out, mut err) = (Vec::new(), Vec::new());
        assert_eq!(
            run_with_io(
                &s(&[
                    "init",
                    root.to_str().unwrap(),
                    root.join("README.md").to_str().unwrap(),
                    root.join("note.txt").to_str().unwrap(),
                ]),
                &mut out,
                &mut err,
            ),
            0
        );

        let manifest_path = root.join(MANIFEST_FILENAME);
        let mut custom = Manifest::load(&manifest_path).unwrap();
        custom.bundle_name = "custom-pack".to_string();
        custom.output_dir = "custom-out".to_string();
        custom.formats = vec![ExportFormat::Md, ExportFormat::Xml];
        custom.include_file_index = false;
        custom.strip_html_images = false;
        custom.save(root).unwrap();

        out.clear();
        err.clear();
        let code = run_with_io(&s(&["clear", root.to_str().unwrap()]), &mut out, &mut err);
        assert_eq!(code, 0, "stderr: {}", String::from_utf8_lossy(&err));
        assert!(String::from_utf8_lossy(&out).contains("Cleared 2 files"));

        let cleared = Manifest::load(&manifest_path).unwrap();
        assert!(cleared.files.is_empty());
        assert_eq!(cleared.bundle_name, "custom-pack");
        assert_eq!(cleared.output_dir, "custom-out");
        assert_eq!(cleared.formats, vec![ExportFormat::Md, ExportFormat::Xml]);
        assert!(!cleared.include_file_index);
        assert!(!cleared.strip_html_images);

        // Clearing again when already empty is a clean no-op
        out.clear();
        err.clear();
        let code = run_with_io(&s(&["clear", root.to_str().unwrap()]), &mut out, &mut err);
        assert_eq!(code, 0, "stderr: {}", String::from_utf8_lossy(&err));
        assert!(String::from_utf8_lossy(&out).contains("Cleared 0 files"));

        // Add one file back, then clear using direct docmerge.json path
        out.clear();
        err.clear();
        assert_eq!(
            run_with_io(
                &s(&[
                    "add",
                    "--project",
                    root.to_str().unwrap(),
                    root.join("README.md").to_str().unwrap(),
                ]),
                &mut out,
                &mut err,
            ),
            0
        );

        out.clear();
        err.clear();
        let code = run_with_io(
            &s(&["clear", manifest_path.to_str().unwrap()]),
            &mut out,
            &mut err,
        );
        assert_eq!(code, 0, "stderr: {}", String::from_utf8_lossy(&err));
        let stdout = String::from_utf8_lossy(&out);
        assert!(stdout.contains("Cleared 1 file from"));
        assert!(!stdout.contains("Cleared 1 files"));
        assert!(Manifest::load(&manifest_path).unwrap().files.is_empty());

        // Missing manifest / nonexistent path return non-zero
        let empty_dir = tempdir().unwrap();
        out.clear();
        err.clear();
        assert_ne!(
            run_with_io(
                &s(&["clear", empty_dir.path().to_str().unwrap()]),
                &mut out,
                &mut err
            ),
            0
        );
        assert!(!err.is_empty());

        out.clear();
        err.clear();
        assert_ne!(
            run_with_io(
                &s(&["clear", root.join("does-not-exist").to_str().unwrap()]),
                &mut out,
                &mut err
            ),
            0
        );
        assert!(!err.is_empty());
    }
}
