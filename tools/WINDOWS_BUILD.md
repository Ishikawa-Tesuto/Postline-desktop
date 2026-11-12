# Windows x64 portable build — Postline (alpha)

This workflow builds the **desktop client only** on a native Windows MSVC machine. It does not package the server or produce a signed installer.

## Option A — GitHub Actions (from Linux, without a Windows PC)

1. Add the files in this patch to the **root of the `Postline-desktop` Git repository** and commit/push them. Do not upload the entire development archive to the repository.
2. In the repository on GitHub, open **Actions → Windows portable alpha → Run workflow**.
3. Open the completed workflow run and download the `Postline-Windows-x64-…` artifact.
4. Extract the artifact ZIP and then extract the enclosed `Postline-…-windows-x64.zip` to a permanent folder on Windows.
5. Verify the `.zip.sha256` checksum, extract and launch `Postline.exe`.

If the workflow fails on Windows, examine the first `error:` in `Check Windows code` or `Build and package portable client` and report it; Linux compilation success does not guarantee Windows compilation.

## Option B — Native Windows build

Install Rust stable with the **MSVC** target, Visual Studio C++ Build Tools and a Windows 10/11 SDK that contains `fxc.exe` (GPUI 0.2.2 needs the legacy HLSL compiler). Use PowerShell in the client repository root:

```powershell
rustup default stable-x86_64-pc-windows-msvc
cargo check --workspace --locked --target x86_64-pc-windows-msvc
cargo test --locked -p postline-core --target x86_64-pc-windows-msvc
.\tools\package-windows.ps1 -Version 0.1.0-alpha.1
```

Outputs:

```
dist\Postline-0.1.0-alpha.1-windows-x64.zip
dist\Postline-0.1.0-alpha.1-windows-x64.zip.sha256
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

## Known alpha limitations

- This is **not** an MSI/MSIX installer; it is an unsigned portable ZIP.
- Windows notification integration is still missing in the current desktop code (`desktop_notifications.rs` only implements `notify-send` on Linux).
- A real Windows build and runtime test are required before calling this platform supported.
- The default API currently points to Postline's deployed endpoint; it can be overridden using `POSTLINE_API_BASE_URL` and `POSTLINE_WS_BASE_URL` if necessary.
