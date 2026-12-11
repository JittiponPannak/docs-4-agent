//! End-to-end integration tests invoking the standalone `docs-4-agent-cli` binary.

use std::fs;
use std::path::Path;
use std::process::{Command, Output};

use tempfile::tempdir;

fn run_cli(args: &[&str], cwd: Option<&Path>) -> Output {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_docs-4-agent-cli"));
    cmd.args(args);
    if let Some(dir) = cwd {
        cmd.current_dir(dir);
    }
    cmd.output()
        .expect("failed to execute docs-4-agent-cli binary")
}

#[test]
fn no_args_prints_help_and_exits_zero() {
    let out = run_cli(&[], None);
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("USAGE:"));
    assert!(stdout.contains("docs-4-agent export"));
}

#[test]
fn help_and_version() {
    let help = run_cli(&["--help"], None);
    assert!(help.status.success());
    let stdout = String::from_utf8_lossy(&help.stdout);
    assert!(stdout.contains("docs-4-agent export"));
    assert!(stdout.contains("docs-4-agent clear"));
    assert!(stdout.contains("--headless"));

    let ver = run_cli(&["-V"], None);
    assert!(ver.status.success());
    assert_eq!(
        String::from_utf8_lossy(&ver.stdout).trim(),
        format!("docs-4-agent {}", env!("CARGO_PKG_VERSION"))
    );
}

#[test]
fn init_add_list_and_missing_file_warning() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    fs::create_dir_all(root.join("docs")).unwrap();
    fs::write(root.join("README.md"), "# Hello\nWorld\n").unwrap();
    fs::write(root.join("docs/spec.txt"), "spec body\n").unwrap();

    // init with initial directory & file
    let init_out = run_cli(
        &[
            "init",
            root.to_str().unwrap(),
            root.join("README.md").to_str().unwrap(),
        ],
        None,
    );
    assert!(
        init_out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&init_out.stderr)
    );
    assert!(root.join("docmerge.json").is_file());

    // add folder via --project
    let add_out = run_cli(
        &[
            "add",
            root.join("docs").to_str().unwrap(),
            "--project",
            root.to_str().unwrap(),
        ],
        None,
    );
    assert!(add_out.status.success());
    assert!(String::from_utf8_lossy(&add_out.stdout).contains("Added 1 file"));

    // remove one file so list shows [MISSING] and export warns on stderr
    fs::remove_file(root.join("docs/spec.txt")).unwrap();

    let list_dir = run_cli(&["list", root.to_str().unwrap()], None);
    assert!(list_dir.status.success());
    let list_stdout = String::from_utf8_lossy(&list_dir.stdout);
    assert!(list_stdout.contains("1. [MD] README.md"));
    assert!(list_stdout.contains("2. [TXT] docs/spec.txt ([MISSING])"));

    // list also works with direct path to docmerge.json
    let list_file = run_cli(&["list", root.join("docmerge.json").to_str().unwrap()], None);
    assert!(list_file.status.success());
    assert_eq!(list_file.stdout, list_dir.stdout);

    // export succeeds with warning on stderr for missing file
    let exp = run_cli(&["export", root.to_str().unwrap()], None);
    assert!(
        exp.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&exp.stderr)
    );
    let exp_out = String::from_utf8_lossy(&exp.stdout);
    let exp_err = String::from_utf8_lossy(&exp.stderr);
    assert!(exp_out.contains(".docx"));
    assert!(exp_out.contains(".md"));
    assert!(exp_out.contains(".xml"));
    assert!(exp_out.contains("Exported 1 file(s)"));
    assert!(exp_err.contains("warning: missing: docs/spec.txt"));
}

#[test]
fn headless_alias_and_in_memory_overrides_do_not_modify_manifest() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    fs::write(
        root.join("README.md"),
        "# <img src=\"logo.png\" /> Title\n\n[![CI](https://img.shields.io/x.svg)](https://x)\n",
    )
    .unwrap();
    fs::write(root.join("a.txt"), "alpha beta").unwrap();

    let init = run_cli(&["init", root.to_str().unwrap()], None);
    assert!(init.status.success());
    let add = run_cli(&["add", "README.md", "a.txt"], Some(root));
    assert!(add.status.success());

    let manifest_path = root.join("docmerge.json");
    let before = fs::read_to_string(&manifest_path).unwrap();

    let out_dir = root.join("override-dist");
    let exp = run_cli(
        &[
            "--headless",
            manifest_path.to_str().unwrap(),
            "-f",
            "md,xml",
            "-o",
            out_dir.to_str().unwrap(),
            "-n",
            "custom-bundle",
            "--no-index",
            "--keep-images",
        ],
        None,
    );
    assert!(
        exp.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&exp.stderr)
    );

    // Original docmerge.json on disk must remain byte-for-byte identical.
    let after = fs::read_to_string(&manifest_path).unwrap();
    assert_eq!(before, after);

    assert!(out_dir.join("custom-bundle.md").is_file());
    assert!(out_dir.join("custom-bundle.xml").is_file());
    assert!(!out_dir.join("custom-bundle.docx").exists());

    let md = fs::read_to_string(out_dir.join("custom-bundle.md")).unwrap();
    assert!(!md.contains("Bundled Files"));
    assert!(md.contains("<img src=\"logo.png\" />"));

    let xml = fs::read_to_string(out_dir.join("custom-bundle.xml")).unwrap();
    assert!(!xml.contains("<manifest>"));

    // Quiet export suppresses stdout
    let quiet = run_cli(&["export", ".", "-q"], Some(root));
    assert!(quiet.status.success());
    assert!(quiet.stdout.is_empty());
}

#[test]
fn failure_cases_return_nonzero() {
    let dir = tempdir().unwrap();
    let root = dir.path();

    // Unknown flag
    let bad_flag = run_cli(&["--does-not-exist"], None);
    assert!(!bad_flag.status.success());
    assert!(!bad_flag.stderr.is_empty());

    // Invalid format
    let bad_fmt = run_cli(&["export", ".", "-f", "pdf"], Some(root));
    assert!(!bad_fmt.status.success());
    assert!(!bad_fmt.stderr.is_empty());

    // Missing docmerge.json for export, add, list, clear
    assert!(!run_cli(&["export", root.to_str().unwrap()], None).status.success());
    assert!(!run_cli(&["list", root.to_str().unwrap()], None).status.success());
    assert!(!run_cli(&["clear", root.to_str().unwrap()], None).status.success());
    fs::write(root.join("a.md"), "hi").unwrap();
    assert!(!run_cli(&["add", "a.md"], Some(root)).status.success());

    // Empty file list fails on export
    assert!(run_cli(&["init", root.to_str().unwrap()], None).status.success());
    let empty_exp = run_cli(&["export", root.to_str().unwrap()], None);
    assert!(!empty_exp.status.success());
    assert!(String::from_utf8_lossy(&empty_exp.stderr).contains("empty"));
}

#[test]
fn clear_empties_manifest_and_list_shows_empty() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("README.md"), "# Hello\n").unwrap();
    fs::write(root.join("notes.txt"), "body\n").unwrap();

    assert!(run_cli(&["init", root.to_str().unwrap(), "README.md", "notes.txt"], Some(root))
        .status
        .success());

    let clear_out = run_cli(&["clear", root.to_str().unwrap()], None);
    assert!(
        clear_out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&clear_out.stderr)
    );
    assert!(String::from_utf8_lossy(&clear_out.stdout).contains("Cleared 2 files"));

    let list_out = run_cli(&["list", root.to_str().unwrap()], None);
    assert!(list_out.status.success());
    assert!(String::from_utf8_lossy(&list_out.stdout).contains("(no files in"));
}
