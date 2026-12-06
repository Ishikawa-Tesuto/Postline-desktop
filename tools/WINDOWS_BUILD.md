# Windows x64 portable build — Postline (alpha)

This workflow builds the **desktop client only** on a native Windows MSVC machine. It does not package the server or produce a signed installer.

## Option A — GitHub Actions (from Linux, without a Windows PC)

1. Apply the workflow and build guide to the **root of the `Postline-desktop` Git repository**, then commit and push the changes.
2. In the repository on GitHub, open **Actions → Windows portable alpha → Run workflow**. Select `main` for the first run to populate the default-branch cache. Keep `run_core_tests` enabled for a validated build, or disable it for a quick manual alpha build only.
3. Open the completed workflow run and download the `Postline-Windows-x64-…` artifact.
4. Extract the artifact ZIP and then extract the enclosed `Postline-…-windows-x64.zip` to a permanent folder on Windows.
5. Verify the `.zip.sha256` checksum, extract and launch `Postline.exe`.

Pushing a version tag such as `v0.1.0` also starts this workflow. The tag must match the Cargo version. Both triggers produce Actions artifacts for download.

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
- To test video/audio playback, obtain a trusted x64 libmpv build (mpv 0.40 or later) and place `libmpv-2.dll` alongside `Postline.exe` after extraction. Follow the upstream [installation guide](https://mpv.io/installation/). The existing portable package does not bundle libmpv; downloading attachments still works without it.

## Known alpha limitations

- This is **not** an MSI/MSIX installer; it is an unsigned portable ZIP.
- Windows notification integration is still missing in the current desktop code (`desktop_notifications.rs` only implements `notify-send` on Linux).
- A real Windows build and runtime test are required before calling this platform supported.
- The default API currently points to Postline's deployed endpoint; it can be overridden using `POSTLINE_API_BASE_URL` and `POSTLINE_WS_BASE_URL` if necessary.
