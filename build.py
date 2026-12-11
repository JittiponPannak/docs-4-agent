#!/usr/bin/env python3
"""Cross-platform stdlib-only TUI build manager for docs-4-agent."""

from __future__ import annotations

import argparse
import ctypes
import os
import platform
import re
import shlex
import shutil
import subprocess
import sys
import tempfile
from dataclasses import dataclass
from pathlib import Path
from xml.sax.saxutils import escape as xml_escape

ROOT = Path(__file__).resolve().parent
APP_NAME = "docs-4-agent"
CLI_BIN_NAME = "docs-4-agent-cli"
GUI_PACKAGE = "docs-4-agent-gui"
CLI_PACKAGE = "docs-4-agent-cli"
BIN_MODES = ("gui", "cli", "both")
TARGET_DIR = ROOT / "target"
WSL_TARGET_DIR = ROOT / "target-wsl"
DIST_DIR = ROOT / "dist"


def read_package_version(cargo_toml: Path | None = None) -> str:
    path = cargo_toml or (ROOT / "Cargo.toml")
    if not path.is_file():
        return "0.1.0"
    try:
        import tomllib

        data = tomllib.loads(path.read_text(encoding="utf-8"))
        version = (
            data.get("package", {}).get("version")
            or data.get("workspace", {}).get("package", {}).get("version")
        )
        if isinstance(version, str) and version.strip():
            return version.strip()
    except ImportError:
        section = None
        for raw_line in path.read_text(encoding="utf-8").splitlines():
            line = raw_line.split("#", 1)[0].strip()
            if line.startswith("[") and line.endswith("]"):
                section = line[1:-1].strip()
                continue
            if section in ("package", "workspace.package"):
                m = re.match(r'^version\s*=\s*"([^"]+)"', line)
                if m:
                    return m.group(1).strip()
    except Exception:
        pass
    return "0.1.0"


@dataclass
class PlatformSpec:
    key: str
    label: str
    triple: str
    os_kind: str  # "windows" | "linux" | "macos"
    enabled: bool = False


def host_os() -> str:
    sys_name = platform.system().lower()
    if sys_name.startswith("win"):
        return "windows"
    if sys_name == "darwin":
        return "macos"
    return "linux"


def host_arch() -> str:
    m = platform.machine().lower()
    if m in ("arm64", "aarch64"):
        return "aarch64"
    return "x86_64"


def detect_wsl_available() -> bool:
    if host_os() != "windows":
        return False
    wsl = shutil.which("wsl")
    if not wsl:
        return False
    try:
        res = subprocess.run(
            [wsl, "-l", "-q"],
            capture_output=True,
            timeout=3,
        )
        return res.returncode == 0 and bool(res.stdout.strip())
    except Exception:
        return False


def installed_rust_targets() -> set[str]:
    rustup = shutil.which("rustup")
    if not rustup:
        return set()
    try:
        res = subprocess.run(
            [rustup, "target", "list", "--installed"],
            capture_output=True,
            text=True,
            timeout=5,
        )
        if res.returncode == 0:
            return {line.strip() for line in res.stdout.splitlines() if line.strip()}
    except Exception:
        pass
    return set()


def dir_size_bytes(path: Path) -> int:
    if not path.exists():
        return 0
    total = 0
    stack = [path]
    while stack:
        cur = stack.pop()
        try:
            with os.scandir(cur) as it:
                for entry in it:
                    try:
                        if entry.is_symlink():
                            continue
                        if entry.is_dir(follow_symlinks=False):
                            stack.append(Path(entry.path))
                        else:
                            total += entry.stat(follow_symlinks=False).st_size
                    except OSError:
                        pass
        except OSError:
            pass
    return total


def format_bytes(n: int) -> str:
    if n <= 0:
        return "0 B"
    units = ("B", "KB", "MB", "GB", "TB")
    val = float(n)
    for u in units:
        if val < 1024.0 or u == units[-1]:
            return f"{val:.2f} {u}" if u != "B" else f"{int(val)} B"
        val /= 1024.0
    return f"{n} B"


def to_wsl_path(win_path: Path) -> str:
    s = str(win_path.resolve()).replace("\\", "/")
    if len(s) >= 2 and s[1] == ":":
        drive = s[0].lower()
        rest = s[2:]
        return f"/mnt/{drive}{rest}"
    return s


# ---- ANSI & Keyboard helpers (pure stdlib) ------------------------------------------------

RST = "\x1b[0m"
BOLD = "\x1b[1m"
DIM = "\x1b[2m"
CYAN = "\x1b[36m"
GREEN = "\x1b[32m"
YELLOW = "\x1b[33m"
RED = "\x1b[31m"
BLUE = "\x1b[34m"
REVERSE = "\x1b[7m"

ALT_ON = "\x1b[?1049h"
ALT_OFF = "\x1b[?1049l"
CURSOR_HIDE = "\x1b[?25l"
CURSOR_SHOW = "\x1b[?25h"
SYNC_BEGIN = "\x1b[?2026h"
SYNC_END = "\x1b[?2026l"
HOME = "\x1b[H"
CLEAR_EOL = "\x1b[K"
CLEAR_EOS = "\x1b[J"


def enable_windows_vt() -> None:
    if os.name != "nt":
        return
    try:
        kernel32 = ctypes.windll.kernel32
        for handle_id in (-11, -10):
            handle = kernel32.GetStdHandle(handle_id)
            mode = ctypes.c_uint32()
            if kernel32.GetConsoleMode(handle, ctypes.byref(mode)):
                # ENABLE_VIRTUAL_TERMINAL_PROCESSING = 0x0004
                kernel32.SetConsoleMode(handle, mode.value | 0x0004)
    except Exception:
        pass


def enter_tui_mode() -> None:
    sys.stdout.write(ALT_ON + CURSOR_HIDE + "\x1b[2J" + HOME)
    sys.stdout.flush()


def leave_tui_mode() -> None:
    sys.stdout.write(CURSOR_SHOW + ALT_OFF)
    sys.stdout.flush()


def clear_normal_screen() -> None:
    sys.stdout.write("\x1b[2J" + HOME)
    sys.stdout.flush()


def read_key() -> str:
    if os.name == "nt":
        import msvcrt

        ch = msvcrt.getwch()
        if ch in ("\x00", "\xe0"):
            ext = msvcrt.getwch()
            return {"H": "UP", "P": "DOWN", "K": "LEFT", "M": "RIGHT"}.get(ext, "")
        if ch in ("\r", "\n"):
            return "ENTER"
        if ch == " ":
            return "SPACE"
        if ch == "\x1b":
            return "ESC"
        if ch == "\x03":
            return "CTRL_C"
        return ch.lower()

    import select
    import termios
    import tty

    fd = sys.stdin.fileno()
    old = termios.tcgetattr(fd)
    try:
        tty.setraw(fd)
        raw = os.read(fd, 1)
        if not raw:
            return ""
        if raw == b"\x1b":
            ready, _, _ = select.select([fd], [], [], 0.04)
            if not ready:
                return "ESC"
            seq = bytearray(os.read(fd, 1))
            if seq == b"[":
                for _ in range(32):
                    r2, _, _ = select.select([fd], [], [], 0.04)
                    if not r2:
                        break
                    nxt = os.read(fd, 1)
                    if not nxt:
                        break
                    seq.extend(nxt)
                    if 0x40 <= nxt[0] <= 0x7E:
                        break
            elif seq == b"O":
                r2, _, _ = select.select([fd], [], [], 0.04)
                if r2:
                    seq.extend(os.read(fd, 1))
            else:
                for _ in range(16):
                    r2, _, _ = select.select([fd], [], [], 0.01)
                    if not r2:
                        break
                    nxt = os.read(fd, 1)
                    if not nxt:
                        break
                    seq.extend(nxt)
            return {
                b"[A": "UP",
                b"OA": "UP",
                b"[B": "DOWN",
                b"OB": "DOWN",
                b"[C": "RIGHT",
                b"OC": "RIGHT",
                b"[D": "LEFT",
                b"OD": "LEFT",
            }.get(bytes(seq), "")
        if raw in (b"\r", b"\n"):
            return "ENTER"
        if raw == b" ":
            return "SPACE"
        if raw == b"\x03":
            return "CTRL_C"
        buf = bytearray(raw)
        if raw[0] >= 0x80:
            if (raw[0] & 0xE0) == 0xC0:
                need = 1
            elif (raw[0] & 0xF0) == 0xE0:
                need = 2
            elif (raw[0] & 0xF8) == 0xF0:
                need = 3
            else:
                need = 0
            for _ in range(need):
                r2, _, _ = select.select([fd], [], [], 0.02)
                if not r2:
                    break
                nxt = os.read(fd, 1)
                if not nxt:
                    break
                buf.extend(nxt)
        return bytes(buf).decode("utf-8", errors="replace").lower()
    finally:
        termios.tcsetattr(fd, termios.TCSADRAIN, old)


# ---- Packaging helpers --------------------------------------------------------------------

def package_windows(bin_path: Path, profile: str, bin_name: str = APP_NAME) -> Path:
    out_dir = DIST_DIR / "windows"
    out_dir.mkdir(parents=True, exist_ok=True)
    dest = out_dir / f"{bin_name}.exe"
    shutil.copy2(bin_path, dest)
    return dest


def package_linux(
    bin_path: Path, profile: str, bin_name: str = APP_NAME, is_gui: bool = True
) -> Path:
    out_dir = DIST_DIR / "linux"
    out_dir.mkdir(parents=True, exist_ok=True)
    dest = out_dir / bin_name
    shutil.copy2(bin_path, dest)
    try:
        os.chmod(dest, 0o755)
    except OSError:
        pass
    if not is_gui:
        return dest

    icon_src = ROOT / "icon.svg"
    if icon_src.is_file():
        shutil.copy2(icon_src, out_dir / "icon.svg")

    desktop = (
        "[Desktop Entry]\n"
        "Type=Application\n"
        f"Name={APP_NAME}\n"
        "Comment=Merge ordered project docs into .docx, .md, and .xml bundles\n"
        f"Exec={APP_NAME}\n"
        f"Icon={APP_NAME}\n"
        f"StartupWMClass={APP_NAME}\n"
        "Terminal=false\n"
        "Categories=Utility;Office;Development;\n"
    )
    (out_dir / f"{APP_NAME}.desktop").write_text(desktop, encoding="utf-8", newline="\n")

    install_sh = (
        "#!/usr/bin/env sh\n"
        "set -e\n"
        "DIR=\"$(CDPATH= cd -- \"$(dirname -- \"$0\")\" && pwd)\"\n"
        "mkdir -p \"$HOME/.local/bin\" \"$HOME/.local/share/applications\" "
        "\"$HOME/.local/share/icons/hicolor/scalable/apps\"\n"
        f"install -m 755 \"$DIR/{APP_NAME}\" \"$HOME/.local/bin/{APP_NAME}\"\n"
        f"if [ -f \"$DIR/{CLI_BIN_NAME}\" ]; then install -m 755 \"$DIR/{CLI_BIN_NAME}\" \"$HOME/.local/bin/{CLI_BIN_NAME}\"; fi\n"
        f"if [ -f \"$DIR/icon.svg\" ]; then install -m 644 \"$DIR/icon.svg\" \"$HOME/.local/share/icons/hicolor/scalable/apps/{APP_NAME}.svg\"; fi\n"
        f"install -m 644 \"$DIR/{APP_NAME}.desktop\" \"$HOME/.local/share/applications/{APP_NAME}.desktop\"\n"
        "echo \"Installed docs-4-agent to ~/.local\"\n"
    )
    install_path = out_dir / "install.sh"
    install_path.write_text(install_sh, encoding="utf-8", newline="\n")
    try:
        os.chmod(install_path, 0o755)
    except OSError:
        pass
    return out_dir


def build_icns_on_macos(svg_path: Path, icns_path: Path) -> bool:
    if host_os() != "macos" or not svg_path.is_file():
        return False
    iconutil = shutil.which("iconutil")
    sips = shutil.which("sips")
    if not (iconutil and sips):
        return False

    with tempfile.TemporaryDirectory() as tmp:
        tmp_dir = Path(tmp)
        base_png: Path | None = None
        rsvg = shutil.which("rsvg-convert")
        if rsvg:
            base_png = tmp_dir / "icon_1024.png"
            subprocess.run(
                [rsvg, "-w", "1024", "-h", "1024", str(svg_path), "-o", str(base_png)],
                check=False,
                capture_output=True,
            )
        elif shutil.which("qlmanage"):
            subprocess.run(
                ["qlmanage", "-t", "-s", "1024", "-o", str(tmp_dir), str(svg_path)],
                check=False,
                capture_output=True,
            )
            candidate = tmp_dir / f"{svg_path.name}.png"
            if candidate.is_file():
                base_png = candidate

        if not base_png or not base_png.is_file():
            return False

        iconset = tmp_dir / "AppIcon.iconset"
        iconset.mkdir()
        sizes = [16, 32, 128, 256, 512]
        for sz in sizes:
            subprocess.run(
                [sips, "-z", str(sz), str(sz), str(base_png), "--out", str(iconset / f"icon_{sz}x{sz}.png")],
                check=False,
                capture_output=True,
            )
            sz2 = sz * 2
            subprocess.run(
                [sips, "-z", str(sz2), str(sz2), str(base_png), "--out", str(iconset / f"icon_{sz}x{sz}@2x.png")],
                check=False,
                capture_output=True,
            )
        res = subprocess.run(
            [iconutil, "-c", "icns", str(iconset), "-o", str(icns_path)],
            check=False,
            capture_output=True,
        )
        return res.returncode == 0 and icns_path.is_file()


def package_macos(
    bin_path: Path, arch_label: str, bin_name: str = APP_NAME, is_gui: bool = True
) -> Path:
    if not is_gui:
        out_dir = DIST_DIR / f"macos-{arch_label}"
        out_dir.mkdir(parents=True, exist_ok=True)
        dest = out_dir / bin_name
        shutil.copy2(bin_path, dest)
        try:
            os.chmod(dest, 0o755)
        except OSError:
            pass
        return dest

    bundle = DIST_DIR / f"macos-{arch_label}" / f"{APP_NAME}.app"
    contents = bundle / "Contents"
    macos_dir = contents / "MacOS"
    res_dir = contents / "Resources"
    macos_dir.mkdir(parents=True, exist_ok=True)
    res_dir.mkdir(parents=True, exist_ok=True)

    exe_dest = macos_dir / APP_NAME
    shutil.copy2(bin_path, exe_dest)
    try:
        os.chmod(exe_dest, 0o755)
    except OSError:
        pass

    icns_dest = res_dir / "AppIcon.icns"
    has_icns = build_icns_on_macos(ROOT / "icon.svg", icns_dest)
    if not has_icns and (ROOT / "icon.svg").is_file():
        shutil.copy2(ROOT / "icon.svg", res_dir / "icon.svg")

    version = xml_escape(read_package_version())
    icon_entry = "  <key>CFBundleIconFile</key><string>AppIcon</string>\n" if has_icns else ""
    info_plist = (
        '<?xml version="1.0" encoding="UTF-8"?>\n'
        '<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" '
        '"http://www.apple.com/DTDs/PropertyList-1.0.dtd">\n'
        '<plist version="1.0">\n'
        '<dict>\n'
        f'  <key>CFBundleName</key><string>{APP_NAME}</string>\n'
        f'  <key>CFBundleDisplayName</key><string>{APP_NAME}</string>\n'
        '  <key>CFBundleIdentifier</key><string>com.docs4agent.app</string>\n'
        f'  <key>CFBundleVersion</key><string>{version}</string>\n'
        f'  <key>CFBundleShortVersionString</key><string>{version}</string>\n'
        f'  <key>CFBundleExecutable</key><string>{APP_NAME}</string>\n'
        '  <key>CFBundlePackageType</key><string>APPL</string>\n'
        f'{icon_entry}'
        '  <key>NSHighResolutionCapable</key><true/>\n'
        '</dict>\n'
        '</plist>\n'
    )
    (contents / "Info.plist").write_text(info_plist, encoding="utf-8", newline="\n")
    return bundle


# ---- Build & Clean Runner -----------------------------------------------------------------

class BuildManager:
    def __init__(self) -> None:
        self.host = host_os()
        self.arch = host_arch()
        self.wsl_ok = detect_wsl_available()
        self.installed = installed_rust_targets()
        self.platforms = [
            PlatformSpec(
                key="windows",
                label="Windows (x86_64)",
                triple="x86_64-pc-windows-msvc",
                os_kind="windows",
                enabled=(self.host == "windows"),
            ),
            PlatformSpec(
                key="linux",
                label="Linux (x86_64)",
                triple="x86_64-unknown-linux-gnu",
                os_kind="linux",
                enabled=(self.host == "linux"),
            ),
            PlatformSpec(
                key="macos-arm64",
                label="macOS (Apple Silicon)",
                triple="aarch64-apple-darwin",
                os_kind="macos",
                enabled=(self.host == "macos" and self.arch == "aarch64"),
            ),
            PlatformSpec(
                key="macos-x64",
                label="macOS (Intel)",
                triple="x86_64-apple-darwin",
                os_kind="macos",
                enabled=(self.host == "macos" and self.arch == "x86_64"),
            ),
        ]
        self.release_mode = True
        self.bin_mode = "gui"  # "gui" | "cli" | "both"
        self.package_dist = True
        self.linux_via_wsl = self.wsl_ok
        self.cursor = 0
        self.last_status = "Ready. Use Up/Down to navigate, Space to toggle, Enter to run."
        self.last_status_color = CYAN
        self.confirm_clean: str | None = None  # "cargo" | "all" | None
        self.target_size_str = "0 B"
        self.dist_size_str = "0 B"
        self.refresh_sizes()

    def refresh_sizes(self) -> None:
        self.target_size_str = format_bytes(dir_size_bytes(TARGET_DIR) + dir_size_bytes(WSL_TARGET_DIR))
        self.dist_size_str = format_bytes(dir_size_bytes(DIST_DIR))

    def platform_note(self, p: PlatformSpec) -> str:
        if p.os_kind == self.host:
            if p.triple in self.installed or not self.installed:
                return f"{GREEN}native host{RST}"
            return f"{YELLOW}needs: rustup target add {p.triple}{RST}"
        if p.os_kind == "linux" and self.host == "windows":
            if self.linux_via_wsl and self.wsl_ok:
                return f"{CYAN}via WSL cargo{RST}"
            if p.triple in self.installed:
                return f"{YELLOW}cross-target (needs Linux sysroot/linker){RST}"
            return f"{DIM}WSL or Linux cross-toolchain required{RST}"
        if p.os_kind == "macos":
            return f"{DIM}requires macOS + Xcode Metal SDK{RST}"
        if p.triple in self.installed:
            return f"{YELLOW}cross-target{RST}"
        return f"{DIM}host={self.host}; target not installed{RST}"

    def is_native_target(self, p: PlatformSpec) -> bool:
        if p.os_kind != self.host:
            return False
        if self.host == "windows" and p.triple == "x86_64-pc-windows-msvc" and self.arch == "x86_64":
            return True
        if self.host == "linux" and p.triple == "x86_64-unknown-linux-gnu" and self.arch == "x86_64":
            return True
        if self.host == "macos" and p.triple.startswith(self.arch):
            return True
        return False

    def selected_binaries(self) -> list[tuple[str, str, bool]]:
        if self.bin_mode == "cli":
            return [(CLI_PACKAGE, CLI_BIN_NAME, False)]
        if self.bin_mode == "both":
            return [(GUI_PACKAGE, APP_NAME, True), (CLI_PACKAGE, CLI_BIN_NAME, False)]
        return [(GUI_PACKAGE, APP_NAME, True)]

    def bin_mode_label(self) -> str:
        return {"gui": "GUI + CLI", "cli": "CLI only", "both": "Both"}.get(self.bin_mode, self.bin_mode)

    def cycle_bin_mode(self) -> None:
        idx = BIN_MODES.index(self.bin_mode) if self.bin_mode in BIN_MODES else 0
        self.bin_mode = BIN_MODES[(idx + 1) % len(BIN_MODES)]

    def build_one(self, p: PlatformSpec) -> tuple[bool, str]:
        profile = "release" if self.release_mode else "debug"
        binaries = self.selected_binaries()

        # Special path: building Linux from Windows via WSL when selected
        if p.os_kind == "linux" and self.host == "windows" and self.linux_via_wsl and self.wsl_ok:
            wsl_root = to_wsl_path(ROOT)
            wsl_target = to_wsl_path(WSL_TARGET_DIR)
            flag = " --release" if self.release_mode else ""
            pkg_flags = " ".join(f"-p {shlex.quote(pkg)}" for pkg, _, _ in binaries)
            cmd_str = (
                f"cd {shlex.quote(wsl_root)} && "
                f"CARGO_TARGET_DIR={shlex.quote(wsl_target)} cargo build {pkg_flags}{flag}"
            )
            print(f"\n{CYAN}==> Building {p.label} ({self.bin_mode_label()}) via WSL ({profile})...{RST}")
            print(f"{DIM}$ wsl bash -lc {shlex.quote(cmd_str)}{RST}\n")
            res = subprocess.run(["wsl", "bash", "-lc", cmd_str])
            if res.returncode != 0:
                return False, f"{p.label}: WSL cargo build failed (exit {res.returncode})"
            built_paths = [WSL_TARGET_DIR / profile / bin_name for _, bin_name, _ in binaries]
            if self.package_dist:
                packaged: list[Path] = []
                for (_, bin_name, is_gui), bin_path in zip(binaries, built_paths):
                    if bin_path.is_file():
                        dest = package_linux(bin_path, profile, bin_name=bin_name, is_gui=is_gui)
                        if dest not in packaged:
                            packaged.append(dest)
                if packaged:
                    return True, f"{p.label}: built & packaged -> {', '.join(str(x) for x in packaged)}"
            return True, f"{p.label}: built -> {', '.join(str(x) for x in built_paths)}"

        # Guard for macOS from non-macOS host (GPUI's build.rs calls xcrun metal)
        if p.os_kind == "macos" and self.host != "macos":
            if any(is_gui for _, _, is_gui in binaries):
                msg = (
                    f"{p.label}: GPUI compiles Metal shaders via macOS `xcrun` and links Apple frameworks; "
                    "run this build manager on macOS (Xcode CLI tools) to compile the macOS binary."
                )
            else:
                msg = (
                    f"{p.label}: cross-compiling for macOS requires the macOS Apple SDK/linker; "
                    "run this build manager on macOS (Xcode CLI tools) to compile the macOS binary."
                )
            print(f"\n{YELLOW}[SKIP] {msg}{RST}")
            return False, msg

        cargo = shutil.which("cargo")
        if not cargo:
            return False, "cargo executable not found in PATH"

        cmd = [cargo, "build"]
        for pkg, _, _ in binaries:
            cmd.extend(["-p", pkg])
        if self.release_mode:
            cmd.append("--release")
        use_triple_flag = not self.is_native_target(p)
        if use_triple_flag:
            if self.installed and p.triple not in self.installed:
                print(f"\n{YELLOW}Target {p.triple} is not installed. Attempting `rustup target add {p.triple}`...{RST}")
                rustup = shutil.which("rustup")
                if rustup:
                    subprocess.run([rustup, "target", "add", p.triple])
                    self.installed = installed_rust_targets()
            cmd.extend(["--target", p.triple])

        print(f"\n{CYAN}==> Building {p.label} ({self.bin_mode_label()}, {profile})...{RST}")
        print(f"{DIM}$ {' '.join(cmd)}{RST}\n")
        res = subprocess.run(cmd, cwd=ROOT)
        if res.returncode != 0:
            return False, f"{p.label}: cargo build failed (exit {res.returncode})"

        built_paths: list[Path] = []
        packaged: list[Path] = []
        for _, bin_name, is_gui in binaries:
            exe_name = f"{bin_name}.exe" if p.os_kind == "windows" else bin_name
            bin_path = (
                TARGET_DIR / p.triple / profile / exe_name
                if use_triple_flag
                else TARGET_DIR / profile / exe_name
            )
            built_paths.append(bin_path)
            if self.package_dist and bin_path.is_file():
                if p.os_kind == "windows":
                    dest = package_windows(bin_path, profile, bin_name=bin_name)
                elif p.os_kind == "linux":
                    dest = package_linux(bin_path, profile, bin_name=bin_name, is_gui=is_gui)
                elif p.os_kind == "macos":
                    arch_label = "arm64" if "aarch64" in p.triple else "x64"
                    dest = package_macos(bin_path, arch_label, bin_name=bin_name, is_gui=is_gui)
                else:
                    continue
                if dest not in packaged:
                    packaged.append(dest)

        if packaged:
            return True, f"{p.label}: built & packaged -> {', '.join(str(x) for x in packaged)}"
        return True, f"{p.label}: built -> {', '.join(str(x) for x in built_paths)}"

    def run_builds(self, interactive: bool = True) -> bool:
        selected = [p for p in self.platforms if p.enabled]
        if not selected:
            self.last_status = "No platforms selected. Toggle at least one platform first."
            self.last_status_color = YELLOW
            return False

        if interactive:
            leave_tui_mode()
            clear_normal_screen()
        results: list[tuple[bool, str]] = []
        for p in selected:
            results.append(self.build_one(p))

        print(f"\n{BOLD}=== Build Summary ==={RST}")
        all_ok = True
        for ok, msg in results:
            tag = f"{GREEN}[OK]{RST}" if ok else f"{RED}[FAIL]{RST}"
            print(f"  {tag} {msg}")
            if not ok:
                all_ok = False

        ok_count = sum(1 for ok, _ in results if ok)
        self.last_status = f"Build finished: {ok_count}/{len(results)} succeeded."
        self.last_status_color = GREEN if all_ok else YELLOW
        self.refresh_sizes()
        if interactive:
            sys.stdout.write(f"\n{DIM}Press any key to return to the TUI...{RST}")
            sys.stdout.flush()
            read_key()
            enter_tui_mode()
        return all_ok

    def run_tests(self, interactive: bool = True) -> bool:
        cargo = shutil.which("cargo")
        if not cargo:
            self.last_status = "cargo not found in PATH."
            self.last_status_color = RED
            return False
        if interactive:
            leave_tui_mode()
            clear_normal_screen()
        print(f"{CYAN}==> Running `cargo test --workspace`...{RST}\n")
        res = subprocess.run([cargo, "test", "--workspace"], cwd=ROOT)
        ok = res.returncode == 0
        self.last_status = "All tests passed." if ok else f"Tests failed (exit {res.returncode})."
        self.last_status_color = GREEN if ok else RED
        self.refresh_sizes()
        if interactive:
            sys.stdout.write(f"\n{DIM}Press any key to return to the TUI...{RST}")
            sys.stdout.flush()
            read_key()
            enter_tui_mode()
        return ok

    def run_clean(self, include_dist: bool = False, interactive: bool = True) -> bool:
        cargo = shutil.which("cargo")
        if not cargo:
            self.last_status = "cargo not found in PATH."
            self.last_status_color = RED
            return False
        before = (
            dir_size_bytes(TARGET_DIR)
            + dir_size_bytes(WSL_TARGET_DIR)
            + (dir_size_bytes(DIST_DIR) if include_dist else 0)
        )
        if interactive:
            leave_tui_mode()
            clear_normal_screen()
        print(f"{CYAN}==> Cleaning Cargo artifacts (`cargo clean`)...{RST}\n")
        res = subprocess.run([cargo, "clean"], cwd=ROOT)
        if res.returncode != 0:
            self.last_status = f"cargo clean failed (exit {res.returncode})."
            self.last_status_color = RED
            if interactive:
                sys.stdout.write(f"\n{DIM}Press any key to return to the TUI...{RST}")
                sys.stdout.flush()
                read_key()
                enter_tui_mode()
            return False

        if WSL_TARGET_DIR.exists():
            shutil.rmtree(WSL_TARGET_DIR, ignore_errors=True)
            print(f"Removed {WSL_TARGET_DIR}")

        if include_dist and DIST_DIR.exists():
            shutil.rmtree(DIST_DIR, ignore_errors=True)
            print(f"Removed {DIST_DIR}")

        freed = format_bytes(before)
        scope = "target/ and dist/" if include_dist else "target/"
        self.last_status = f"Cleaned {scope} (freed {freed})."
        self.last_status_color = GREEN
        self.refresh_sizes()
        if interactive:
            print(f"\n{GREEN}{self.last_status}{RST}")
            sys.stdout.write(f"\n{DIM}Press any key to return to the TUI...{RST}")
            sys.stdout.flush()
            read_key()
            enter_tui_mode()
        return True

    # ---- TUI menu rows & rendering --------------------------------------------------------

    def menu_items(self) -> list[tuple[str, object]]:
        items: list[tuple[str, object]] = [("platform", p) for p in self.platforms]
        items.append(("opt_profile", None))
        items.append(("opt_bin", None))
        items.append(("opt_package", None))
        if self.host == "windows" and self.wsl_ok:
            items.append(("opt_wsl", None))
        items.append(("act_build", None))
        items.append(("act_test", None))
        items.append(("act_clean", None))
        items.append(("act_clean_all", None))
        items.append(("act_quit", None))
        return items

    def build_frame(self) -> str:
        lines: list[str] = [
            f"{BOLD}{CYAN}+----------------------------------------------------------------------+{RST}",
            f"{BOLD}{CYAN}|  docs-4-agent :: TUI Build Manager                                   |{RST}",
            f"{BOLD}{CYAN}+----------------------------------------------------------------------+{RST}",
            (
                f"  Host: {BOLD}{self.host} ({self.arch}){RST}   "
                f"target/: {YELLOW}{self.target_size_str}{RST}   dist/: {YELLOW}{self.dist_size_str}{RST}"
            ),
            "",
            f"  {BOLD}Target Platforms{RST} {DIM}(Space / 1-4 to toggle){RST}",
        ]

        items = self.menu_items()
        for idx, (kind, payload) in enumerate(items):
            sel = idx == self.cursor
            ptr = f"{CYAN}>{RST}" if sel else " "
            if kind == "platform":
                p: PlatformSpec = payload  # type: ignore[assignment]
                num = idx + 1
                chk = f"{GREEN}[x]{RST}" if p.enabled else f"{DIM}[ ]{RST}"
                name = f"{REVERSE}{p.label}{RST}" if sel else p.label
                note = self.platform_note(p)
                lines.append(f"  {ptr} {num}. {chk} {name:<24} {DIM}{p.triple:<26}{RST} {note}")
            elif kind == "opt_profile":
                lines.append("")
                lines.append(f"  {BOLD}Options{RST}")
                val = f"{GREEN}release{RST}" if self.release_mode else f"{YELLOW}debug{RST}"
                lbl = f"{REVERSE}Build Profile{RST}" if sel else "Build Profile"
                lines.append(f"  {ptr}    {lbl:<28} [{val}]  {DIM}(p to toggle){RST}")
            elif kind == "opt_bin":
                val = f"{CYAN}{self.bin_mode_label()}{RST}"
                lbl = f"{REVERSE}Target Binaries{RST}" if sel else "Target Binaries"
                lines.append(f"  {ptr}    {lbl:<28} [{val}]  {DIM}(m to cycle){RST}")
            elif kind == "opt_package":
                val = f"{GREEN}ON{RST}" if self.package_dist else f"{DIM}OFF{RST}"
                lbl = f"{REVERSE}Package into dist/{RST}" if sel else "Package into dist/"
                lines.append(f"  {ptr}    {lbl:<28} [{val}]")
            elif kind == "opt_wsl":
                val = f"{CYAN}WSL cargo{RST}" if self.linux_via_wsl else f"{YELLOW}cargo --target{RST}"
                lbl = f"{REVERSE}Linux Build Mode{RST}" if sel else "Linux Build Mode"
                lines.append(f"  {ptr}    {lbl:<28} [{val}]")
            elif kind == "act_build":
                lines.append("")
                lines.append(f"  {BOLD}Actions{RST}")
                lbl = (
                    f"{REVERSE}{GREEN} Build Selected Platforms {RST}"
                    if sel
                    else f"{GREEN}Build Selected Platforms{RST}"
                )
                lines.append(f"  {ptr} [b] {lbl}")
            elif kind == "act_test":
                lbl = (
                    f"{REVERSE} Run Tests (cargo test --workspace) {RST}"
                    if sel
                    else "Run Tests (cargo test --workspace)"
                )
                lines.append(f"  {ptr} [t] {lbl}")
            elif kind == "act_clean":
                lbl = (
                    f"{REVERSE}{YELLOW} Clean Cargo (cargo clean) {RST}"
                    if sel
                    else f"{YELLOW}Clean Cargo (cargo clean){RST}"
                )
                lines.append(f"  {ptr} [c] {lbl}")
            elif kind == "act_clean_all":
                lbl = (
                    f"{REVERSE}{RED} Clean Cargo + dist/ {RST}"
                    if sel
                    else f"{RED}Clean Cargo + dist/{RST}"
                )
                lines.append(f"  {ptr} [x] {lbl}")
            elif kind == "act_quit":
                lbl = f"{REVERSE} Quit {RST}" if sel else "Quit"
                lines.append(f"  {ptr} [q] {lbl}")

        lines.append("")
        lines.append(
            f"  {DIM}Keys: Up/Down or j/k move | Space/Enter toggle or run | m target | b build | c clean | r refresh | q quit{RST}"
        )
        lines.append("")
        if self.confirm_clean:
            scope = "target/ AND dist/" if self.confirm_clean == "all" else "target/"
            lines.append(
                f"  {RED}{BOLD}Confirm clean {scope}? Press 'y' to confirm, any other key to cancel.{RST}"
            )
        else:
            lines.append(f"  {self.last_status_color}{self.last_status}{RST}")

        body = "\n".join(f"{line}{CLEAR_EOL}" for line in lines)
        return f"{SYNC_BEGIN}{HOME}{body}\n{CLEAR_EOS}{SYNC_END}"

    def render(self) -> None:
        sys.stdout.write(self.build_frame())
        sys.stdout.flush()

    def activate(self, idx: int) -> bool:
        items = self.menu_items()
        kind, payload = items[idx]
        if kind == "platform":
            p: PlatformSpec = payload  # type: ignore[assignment]
            p.enabled = not p.enabled
        elif kind == "opt_profile":
            self.release_mode = not self.release_mode
        elif kind == "opt_bin":
            self.cycle_bin_mode()
        elif kind == "opt_package":
            self.package_dist = not self.package_dist
        elif kind == "opt_wsl":
            self.linux_via_wsl = not self.linux_via_wsl
        elif kind == "act_build":
            self.run_builds(interactive=True)
        elif kind == "act_test":
            self.run_tests(interactive=True)
        elif kind == "act_clean":
            self.confirm_clean = "cargo"
        elif kind == "act_clean_all":
            self.confirm_clean = "all"
        elif kind == "act_quit":
            return False
        return True

    def run_tui(self) -> int:
        enable_windows_vt()
        enter_tui_mode()
        try:
            running = True
            dirty = True
            while running:
                items = self.menu_items()
                self.cursor = max(0, min(self.cursor, len(items) - 1))
                if dirty:
                    self.render()
                    dirty = False
                key = read_key()
                if not key:
                    continue

                if self.confirm_clean:
                    mode = self.confirm_clean
                    self.confirm_clean = None
                    if key == "y":
                        self.run_clean(include_dist=(mode == "all"), interactive=True)
                    else:
                        self.last_status = "Clean cancelled."
                        self.last_status_color = DIM
                    dirty = True
                    continue

                if key in ("UP", "k"):
                    self.cursor = (self.cursor - 1) % len(items)
                    dirty = True
                elif key in ("DOWN", "j"):
                    self.cursor = (self.cursor + 1) % len(items)
                    dirty = True
                elif key in ("SPACE", "ENTER"):
                    running = self.activate(self.cursor)
                    dirty = True
                elif key in ("1", "2", "3", "4"):
                    idx = int(key) - 1
                    self.platforms[idx].enabled = not self.platforms[idx].enabled
                    self.cursor = idx
                    dirty = True
                elif key == "p":
                    self.release_mode = not self.release_mode
                    dirty = True
                elif key == "m":
                    self.cycle_bin_mode()
                    dirty = True
                elif key == "r":
                    self.refresh_sizes()
                    self.last_status = "Refreshed directory sizes."
                    self.last_status_color = CYAN
                    dirty = True
                elif key == "b":
                    self.run_builds(interactive=True)
                    dirty = True
                elif key == "t":
                    self.run_tests(interactive=True)
                    dirty = True
                elif key == "c":
                    self.confirm_clean = "cargo"
                    dirty = True
                elif key == "x":
                    self.confirm_clean = "all"
                    dirty = True
                elif key in ("q", "ESC", "CTRL_C"):
                    running = False
        finally:
            leave_tui_mode()
        return 0


def parse_args() -> argparse.Namespace:
    parser = argparse.ArgumentParser(description="docs-4-agent build manager")
    parser.add_argument("--build", action="store_true", help="Build selected platforms non-interactively")
    parser.add_argument("--clean", action="store_true", help="Run cargo clean non-interactively")
    parser.add_argument("--clean-all", action="store_true", help="Run cargo clean and remove dist/")
    parser.add_argument("--test", action="store_true", help="Run cargo test non-interactively")
    parser.add_argument(
        "--platforms",
        help="Comma-separated platforms: windows,linux,macos-arm64,macos-x64",
    )
    parser.add_argument(
        "--bin",
        choices=BIN_MODES,
        default=None,
        help="Target binary mode: gui (GUI+CLI), cli (CLI-only), or both",
    )
    parser.add_argument(
        "--cli-only",
        action="store_true",
        help="Shortcut for --bin cli (build standalone docs-4-agent-cli)",
    )
    parser.add_argument("--debug", action="store_true", help="Build in debug profile instead of release")
    parser.add_argument("--no-package", action="store_true", help="Skip copying outputs into dist/")
    return parser.parse_args()


def main() -> int:
    args = parse_args()
    if args.cli_only and args.bin and args.bin != "cli":
        print("Error: --cli-only cannot be combined with --bin gui or --bin both.", file=sys.stderr)
        return 2
    mgr = BuildManager()
    if args.cli_only:
        mgr.bin_mode = "cli"
    elif args.bin:
        mgr.bin_mode = args.bin
    if args.debug:
        mgr.release_mode = False
    if args.no_package:
        mgr.package_dist = False
    if args.platforms:
        wanted = {s.strip().lower() for s in args.platforms.split(",") if s.strip()}
        for p in mgr.platforms:
            p.enabled = p.key in wanted

    if args.clean or args.clean_all:
        return 0 if mgr.run_clean(include_dist=args.clean_all, interactive=False) else 1
    if args.test:
        return 0 if mgr.run_tests(interactive=False) else 1
    if args.build:
        return 0 if mgr.run_builds(interactive=False) else 1

    if not (sys.stdin.isatty() and sys.stdout.isatty()):
        print("Non-interactive terminal detected. Use --build, --test, or --clean (see --help).", file=sys.stderr)
        return 2

    return mgr.run_tui()


if __name__ == "__main__":
    raise SystemExit(main())
