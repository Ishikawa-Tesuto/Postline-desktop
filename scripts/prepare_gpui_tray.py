#!/usr/bin/env python3
"""Make GPUI 0.2.2 keep running after Postline's last native window closes.

Run from anywhere: python3 scripts/prepare_gpui_tray.py
This vendors only the *exact* GPUI 0.2.2 crate and redirects Cargo to it.
Never edits ~/.cargo or dependencies installed system-wide.
"""
from __future__ import annotations

import os
from pathlib import Path
import re
import shutil
import subprocess
import sys

PROJECT_ROOT = Path(__file__).resolve().parent.parent
GPUI_VERSION = "0.2.2"
LOCAL_GPUI = PROJECT_ROOT / "vendor" / "gpui"
ROOT_MANIFEST = PROJECT_ROOT / "Cargo.toml"

# Patterns are deliberately exact and fail closed if the GPUI internals change.
LINUX_STOP = re.compile(
    r"(?P<indent>^[ \t]*)if state\.windows\.is_empty\(\) \{\s*"
    r"state\.common\.signal\.stop\(\);\s*\}",
    flags=re.MULTILINE,
)
WINDOWS_STOP = re.compile(
    r"(?P<indent>^[ \t]*)if self\.close_one_window\(HWND\(lparam\.0 as _\)\) \{\s*"
    r"unsafe \{ PostQuitMessage\(0\) \};\s*\}",
    flags=re.MULTILINE,
)


def patch_file(path: Path, pattern: re.Pattern[str], replacement) -> None:
    original = path.read_text(encoding="utf-8")
    updated, count = pattern.subn(replacement, original)
    if count != 1:
        raise RuntimeError(
            f"Expected exactly one known GPUI {GPUI_VERSION} close-loop pattern in {path}, "
            f"found {count}. Source not changed; do not blindly patch a different GPUI version."
        )
    path.write_text(updated, encoding="utf-8")
    print(f"  Patched: {path.relative_to(LOCAL_GPUI)}")


def find_cached_source() -> Path:
    cargo_home = Path(os.environ.get("CARGO_HOME", Path.home() / ".cargo")).expanduser()
    matches = sorted((cargo_home / "registry" / "src").glob(f"*/gpui-{GPUI_VERSION}"))
    matches = [p for p in matches if (p / "Cargo.toml").is_file()]
    if not matches:
        raise RuntimeError(
            "The GPUI 0.2.2 crate was not found in Cargo's registry cache. "
            "From the Postline-desktop directory run `cargo fetch` and retry."
        )
    return matches[0]


def register_patch() -> None:
    manifest = ROOT_MANIFEST.read_text(encoding="utf-8")
    if re.search(r'(?m)^\s*gpui\s*=\s*\{\s*path\s*=\s*"vendor/gpui"\s*\}', manifest):
        print("  Workspace manifest already points to vendor/gpui")
        return
    if re.search(r"(?m)^\[patch\.crates-io\]\s*$", manifest):
        manifest = re.sub(
            r"(?m)^(\[patch\.crates-io\]\s*)$",
            r'\1\ngpui = { path = "vendor/gpui" }',
            manifest,
            count=1,
        )
    else:
        manifest = manifest.rstrip() + '\n\n# Postline: GPUI 0.2.2 native event loop must outlive all UI windows.\n[patch.crates-io]\ngpui = { path = "vendor/gpui" }\n'
    ROOT_MANIFEST.write_text(manifest, encoding="utf-8")
    print("  Registered the local GPUI patch in Cargo.toml")


def main() -> int:
    if not ROOT_MANIFEST.is_file() or not (PROJECT_ROOT / "desktop" / "Cargo.toml").is_file():
        raise RuntimeError("Expected the Postline-desktop Rust workspace next to this script")
    if LOCAL_GPUI.is_dir():
        if all(
            "Postline: keep the event loop" in (LOCAL_GPUI / rel).read_text(encoding="utf-8")
            for rel in (
                "src/platform/linux/wayland/client.rs",
                "src/platform/linux/x11/client.rs",
                "src/platform/windows/platform.rs",
            )
        ):
            print("GPUI is already patched, checking Cargo.toml")
            register_patch()
            return 0
        raise RuntimeError(
            f"{LOCAL_GPUI} already exists but is not the expected Postline patch. "
            "Move it aside and rerun; the script will not overwrite custom work."
        )

    source = find_cached_source()
    print(f"Preparing local GPUI {GPUI_VERSION} from {source}")
    shutil.copytree(source, LOCAL_GPUI)
    try:
        for platform in ("wayland", "x11"):
            path = LOCAL_GPUI / "src" / "platform" / "linux" / platform / "client.rs"
            patch_file(
                path,
                LINUX_STOP,
                lambda m: (
                    f'{m.group("indent")}// Postline: keep the event loop alive with zero native windows.\n'
                    f'{m.group("indent")}// Explicit App::quit() still stops the loop on application exit.'
                ),
            )
        patch_file(
            LOCAL_GPUI / "src" / "platform" / "windows" / "platform.rs",
            WINDOWS_STOP,
            lambda m: (
                f'{m.group("indent")}// Postline: keep the event loop alive with zero native windows.\n'
                f'{m.group("indent")}let _ = self.close_one_window(HWND(lparam.0 as _));\n'
                f'{m.group("indent")}// Explicit App::quit() still posts WM_QUIT.'
            ),
        )
    except Exception:
        shutil.rmtree(LOCAL_GPUI)
        raise

    register_patch()
    print("Done. Run: cargo check -p postline-desktop")
    print("For reproducible builds, commit vendor/gpui and the updated Cargo.lock.")
    return 0


if __name__ == "__main__":
    try:
        sys.exit(main())
    except Exception as error:
        print(f"Postline GPUI patch error: {error}", file=sys.stderr)
        sys.exit(1)
