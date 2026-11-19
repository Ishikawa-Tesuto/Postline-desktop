# Windows x64 portable build — Postline (alpha)

This workflow builds the **desktop client only** on a native Windows MSVC machine. It does not package the server or produce a signed installer.

## Option A — GitHub Actions (from Linux, without a Windows PC)

1. Apply the workflow and build guide to the **root of the `Postline-desktop` Git repository**, then commit and push the changes.
2. In the repository on GitHub, open **Actions → Windows portable alpha → Run workflow**.
3. Open the completed workflow run and download the `Postline-Windows-x64-…` artifact.
4. Extract the artifact ZIP and then extract the enclosed `Postline-…-windows-x64.zip` to a permanent folder on Windows.
5. Verify the `.zip.sha256` checksum, extract and launch `Postline.exe`.

Pushing a version tag such as `v0.1.0` also starts this workflow. The tag must match the Cargo version. Both triggers produce Actions artifacts for download.

If the workflow fails, check the first error in the failing step. The workflow tests Core, compiles the client in Release and packages the resulting executable.

### Comparing GitHub Actions build times

Run the workflow twice on the same commit. In the cache restore and save logs, check whether each run restored a cache and how long those steps took. Compare the durations of **Run core tests on Windows**, **Build Windows release**, **Package portable client**, and **Upload portable ZIP and SHA-256**. The separate `Postline-Windows-Cargo-Timings-…` artifact contains an HTML report of the Release build's compilation units, including dependency build scripts.

## Option B — Native Windows build

Install Rust stable with the **MSVC** target, Visual Studio C++ Build Tools and a Windows 10/11 SDK that contains `fxc.exe` (GPUI 0.2.2 needs the legacy HLSL compiler). Use PowerShell in the client repository root:

```powershell
rustup default stable-x86_64-pc-windows-msvc
cargo test --locked -p postline-core --target x86_64-pc-windows-msvc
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

## Known alpha limitations

- This is **not** an MSI/MSIX installer; it is an unsigned portable ZIP.
- Windows notification integration is still missing in the current desktop code (`desktop_notifications.rs` only implements `notify-send` on Linux).
- A real Windows build and runtime test are required before calling this platform supported.
- The default API currently points to Postline's deployed endpoint; it can be overridden using `POSTLINE_API_BASE_URL` and `POSTLINE_WS_BASE_URL` if necessary.
