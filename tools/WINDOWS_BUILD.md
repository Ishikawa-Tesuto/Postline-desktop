# Windows x64 packages — Postline (alpha)

The workflow builds the desktop client with MSVC and produces an unsigned Inno Setup installer and portable ZIP.

## Option A — GitHub Actions (from Linux, without a Windows PC)

1. Apply the workflow and build guide to the **root of the `Postline-desktop` Git repository**, then commit and push the changes.
2. In the repository on GitHub, open **Actions → Windows packages → Run workflow**. Select `main` for the first run to populate the default-branch cache. Keep `run_core_tests` enabled for a validated build, or disable it for a quick manual alpha build only.
3. Open the completed workflow run and download the `Postline-Windows-x64-…` artifact.
4. Extract the artifact and verify the checksum of the package you intend to use. Run `Postline-…-windows-x64-setup.exe` for a per-user installation. For portable use, extract `Postline-…-windows-x64.zip` to a permanent folder and launch `Postline.exe`.

Pushing a version tag such as `v0.1.0` also starts this workflow. The tag must match the Cargo version. Both triggers produce Actions artifacts for download.

A fresh installation defaults to `%LOCALAPPDATA%\Postline`, without administrator rights. Existing installations retain their previous directory for upgrades. Release builds use the Windows GUI subsystem and do not open a console on normal launch; debug builds keep console diagnostics. The installer includes libmpv, a Start menu shortcut and a Windows uninstall entry. The setup wizard offers a desktop shortcut and registration of `postline://` links for the current user. Run a newer installer to upgrade an installed copy. CI checks the default installation directory and GUI PE subsystem, silent installation, the invitation handler, MP4 decoding and uninstallation before uploading the packages.

If the workflow fails, check the first error in the failing step. The workflow validates translations, tests Core in Release (mandatory on version tags, optional on manual runs), compiles the client in Release and packages the resulting executable. Core and Desktop may still have different dependency feature sets, so not every compilation unit can be shared. The release optimization settings and static MSVC CRT are unchanged.

### Comparing GitHub Actions build times

Run the workflow twice on the same commit of `main` with the same test option. Compare the complete job durations, including cache restore/save. The first run with the new cache key can be cold. The cache key is independent of the commit SHA and also includes the MSVC and Windows SDK versions; rust-cache incorporates the Rust toolchain and dependency manifests. Changing the toolchain or dependencies can cause a cache miss. Tag runs can reuse a compatible cache from the default branch; caches from other tags are not shared.

The job summary reports the exact cache hit and outcomes of tests/build. A partial restore can still reuse dependencies even when the exact-hit field is false. Compare **Run core tests on Windows (Release)**, **Build Windows release**, packaging, and artifact upload. The separate `Postline-Windows-Cargo-Timings-…` artifact contains `core-test-timing.html` (if tests ran) and `cargo-timing.html` (client compilation). Inspect GPUI, webrtc-sys, and the final link in the reports before changing release optimization flags or adding another cache layer. Cargo may rebuild vendored/path crates on a fresh checkout; cache hits do not promise a zero-work build. Avoid `cargo clean` on CI and on a persistent Windows development machine unless troubleshooting.

No ordinary branch push triggers this workflow. To warm the cache for a tagged release, run it manually on the default branch first. The quick mode does not turn off voice, graphics, or other client features; it only skips Core tests for that manual run. It is not a substitute for the tagged release checks.

## Option B — Native Windows build

Install Rust stable with the **MSVC** target, Visual Studio C++ Build Tools and a Windows 10/11 SDK that contains `fxc.exe` (GPUI 0.2.2 needs the legacy HLSL compiler). Use PowerShell in the client repository root:

```powershell
rustup default stable-x86_64-pc-windows-msvc
cargo test --release --locked -p postline-core --target x86_64-pc-windows-msvc
.\tools\package-windows.ps1
```

Outputs:

```
dist\Postline-<version>-windows-x64.zip
dist\Postline-<version>-windows-x64.zip.sha256
```

`-Version <version>` checks the expected version. Package names always use the Cargo version reported by the executable.

To compile the installer locally, install Inno Setup 6.7.1 and run this after packaging with `ISCC.exe` on your PATH:

```powershell
$version = & ./tools/windows/Get-PostlineVersion.ps1
$dist = (Resolve-Path dist).Path
$payload = (Resolve-Path "dist/Postline-$version-windows-x64").Path
ISCC.exe "/DPostlineVersion=$version" "/DPackageDir=$payload" "/O$dist" tools/windows/Postline.iss
```

## Deep-link registration (optional)

The portable ZIP includes `Register-PostlineProtocol.ps1` and `Unregister-PostlineProtocol.ps1`. The association uses `HKCU\Software\Classes\postline`, so it requires no administrative privileges. Register **after** extracting to a permanent folder; if moved, re-register. Starting from an untrusted location is not recommended.

The application always shows an invitation preview and still requires user confirmation; the protocol link does not join a server automatically.

## Test checklist

- App starts, can sign in and reconnect to the configured server.
- Closing the window to tray and restoring it works; the Quit menu fully exits.
- `postline://invite/Community` opens the intended invitation preview.
- Running that link a second time uses the existing client instead of creating a second tray icon.
- Images, attachments, theme rendering and clipboard behavior work on Windows.
- Test voice connection and disconnect, microphone and output devices.
- Play a video and an audio attachment. The ZIP includes the official x64 LGPL build of libmpv and its license. Packaging checks the upstream ZIP's SHA-256 and runs the staged `Postline.exe` against a small local MP4, exercising DLL loading and software decoding.

## Known alpha limitations

- The Inno Setup installer and portable ZIP are unsigned (not MSI/MSIX).
- Windows notification integration is still missing in the current desktop code (`desktop_notifications.rs` only implements `notify-send` on Linux).
- A real Windows build and runtime test are required before calling this platform supported.
- The default API currently points to Postline's deployed endpoint; it can be overridden using `POSTLINE_API_BASE_URL` and `POSTLINE_WS_BASE_URL` if necessary.

## In-app updater (Windows portable x64)

The first updater-enabled build must be extracted manually. Its ZIP contains the
`postline-portable-v1` marker beside `Postline.exe`. The marker is not a security
signature; it prevents the updater from replacing a Cargo build or a different
installation layout. Keep the installation in a writable per-user folder.

1. Bump `[workspace.package].version` in `Cargo.toml` and update `Cargo.lock`
   (`cargo check -p postline-core` locally, then commit both files). Do not reuse
   a release version. Push the matching `v<version>` tag.
2. Download the Windows build artifact from Actions. Attach the portable ZIP,
   the `Postline-<version>-windows-x64-setup.exe` installer and both
   `.sha256` files to the GitHub Release of that tag.
   Publish the release; mark prerelease only for a SemVer prerelease tag.
3. In an older updater-enabled client, open Settings → About → Check for updates
   → Download update. Wait for verification, then choose Install and restart.

The updater uses the configured Postline HTTP/SOCKS/system/direct proxy, allows
only HTTPS GitHub asset hosts, and never sends an account token. It checks the ZIP
SHA-256, extracts only the exact expected executable and verifies its `--version`.
The embedded Windows PowerShell 5.1 helper waits for the running process to quit,
replaces `Postline.exe` using a same-volume atomic file replacement, and restarts it.
The previous binary is retained as `Postline.exe.previous` (or `previous.exe` in
`.postline-update-*` if moving the backup fails). If the new process starts but
crashes later, close all Postline processes and restore that backup manually.
This updates **only the executable**. When upgrading from a package without
libmpv, extract the full new ZIP manually so that `libmpv-2.dll` and its notices
are installed alongside `Postline.exe`. Use the same full-ZIP procedure for
future releases that change the bundled libmpv version. Linux builds still
use the release-page flow.

The SHA-256 sidecar verifies corruption, not an independent publisher signature.
Packages remain unsigned; Authenticode or signed update manifests should be
added before relying on unattended production updates. The helper uses no
administrator elevation. A Windows PowerShell execution restriction or a
read-only installation may require manual update.

Full Windows CI runs preparation smoke tests (real package, invalid checksum,
invalid ZIP entry); fast manual builds may skip them. Actual replacement,
restart, rollback, and startup behavior still require a Windows runtime test.
