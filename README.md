# Postline

**Postline** is a Discord-like desktop messaging client built with **Rust** and **GPUI**.

It brings communities, channels, and real-time conversations into a clean, focused desktop experience. Postline is currently in active development, with an emphasis on responsive interactions and a distinct visual identity.

## Features

- **Accounts** — register a new account, sign in, and verify an email address when required by the server.
- **Communities** — create communities, switch between them, or join using an invitation code.
- **Text channels** — browse channels and exchange messages in real time.
- **Message history** — load earlier conversations in batches of 50 messages.
- **Connection recovery** — refresh recent messages after reconnecting.
- **Adaptive appearance** — select a light or dark interface based on the system theme at startup.
- **Channel icons** — display configured channel icons, with a `#` fallback.

## Technology

- **Rust** — application logic and desktop runtime.
- **GPUI** — native desktop interface.
- **HTTP and WebSocket** — requests and real-time updates.
- **Cargo** — building, dependency management, and testing.

## Getting Started

On Windows, run the x64 installer from GitHub Releases. It includes libmpv,
creates a Start menu shortcut, and can register `postline://` invitation links.
The portable ZIP is also available. On Arch Linux, see the
[AUR package recipe and build instructions](packaging/aur/README.md).

### Prerequisites

Install the latest stable [Rust toolchain](https://rustup.rs/).

**Linux:** GPUI requires native development libraries, including Fontconfig and libxkbcommon, as well as a working Vulkan driver. On Arch Linux, install the build dependencies with:

```bash
sudo pacman -S --needed base-devel pkgconf fontconfig libxkbcommon libxkbcommon-x11 wayland
```

**Windows:** Use the Rust MSVC toolchain and install the C++ Build Tools.

### Build and Run

From the desktop client's Cargo workspace root:

```bash
cargo run --locked --release -p postline-desktop
```

For a development build:

```bash
cargo run --locked -p postline-desktop
```

### Release version

Set `[workspace.package].version` in `Cargo.toml`, refresh `Cargo.lock` with `cargo update --workspace`, and commit both files before tagging the commit as `v<version>`. The client shows the version under **Settings → About Postline** and prints it with `--version`. The Windows workflow checks version tags and produces an installer and a portable ZIP.

Run `bash tools/package-linux.sh` for a Linux archive or follow the [Windows build guide](tools/WINDOWS_BUILD.md). Pass the expected version to either script to check it while packaging.

In **Settings → About Postline**, select **Check for updates** to look for compatible packages in the public GitHub Releases. Attach the installer and portable ZIP with their checksums to the Windows release. Mark releases with a prerelease version as prereleases on GitHub. Stable clients see stable releases. Prerelease clients see both.

### Attachment Playback

Video and audio play inside the message with play/pause, seeking, volume,
and mute. Enlarged video fills the Postline window. The playback bar contains
the return button, and returning to the message keeps the playback position. File cards are up to 400 pixels wide and shrink
to fit narrower chats. Visible video attachments use bounded HTTP range requests
to show a poster and determine the display aspect before playback. The full
attachment is downloaded on play. Existing uploads stored as generic files
also support previews when the server accepts range requests. Other attachments can be
opened or saved from the file card. Files keep
their byte content and original filename. Uploads are limited to 10 attachments
per message and 15,000,000 bytes per file.

- **Video containers** include MP4, M4V, MOV, WebM, MKV, AVI, and OGV.
- **Audio containers** include MP3, M4A, AAC, WAV, FLAC, Ogg, Opus, Matroska,
  and WebM audio. Codec availability depends on the installed libmpv build.

Playback uses **libmpv** at runtime. The Windows installer and portable ZIP include
`libmpv-2.dll` beside `Postline.exe`. Extract the full ZIP the first time you
upgrade from a package without libmpv. For a Windows build started directly
with Cargo, place the x64 DLL beside `postline-desktop.exe`.
On Arch Linux, install it with `sudo pacman -S --needed mpv`.
Use libmpv from mpv 0.40 or later. Downloads remain available on systems
without the playback library.
[mpv installation and Windows builds](https://mpv.io/installation/).

With a player focused, Space pauses or resumes playback, Left and Right seek
by five seconds, and Esc returns an enlarged video to the message or closes an
inline player. Up and Down adjust the volume. The inline video sound button also
accepts the mouse wheel, and expanded video has a volume slider. The play
button restarts a finished attachment. Video preserves
its display aspect ratio, with software-rendered frames limited to 768 pixels
per edge and 331,776 pixels in total. Built-in playback applies to uploads
served by the configured Postline API.

### Configuration

The client supports these optional environment variables:

| Variable | Purpose |
| --- | --- |
| `POSTLINE_API_BASE_URL` | Override the API base URL. |
| `POSTLINE_WS_BASE_URL` | Use a separate WebSocket base URL. |

The client appends `/gateway` to the configured WebSocket base URL. It uses
`http://127.0.0.1:8080` by default for local development; set
`POSTLINE_API_BASE_URL` to the real HTTPS API endpoint for a deployed server.
The WebSocket URL is derived automatically when no separate override is set.
Unencrypted connections are supported only for loopback addresses. Refresh tokens are stored in the operating system keyring when available; otherwise the session lasts only until the app closes.

## Project Structure

```text
core/      HTTP, WebSocket, and message timeline state
desktop/   Windows, input handling, and the GPUI interface
```

The core is independent of GPUI, keeping application logic separate from its desktop presentation.

## Testing

Run the core tests with:

```bash
cargo test --locked -p postline-core
```

These tests cover message-history merging and real-time event handling.

Run the desktop tests with `cargo test --locked -p postline-desktop`.
The ignored `embedded_playback_video_audio_seek_mute_and_replay` test uses
libmpv's timed null audio output. Point `POSTLINE_TEST_MEDIA_DIR` at the
sample attachments listed in `media_player_backend.rs` and pass
`-- --ignored` to run the playback test separately.

## Development Status

Postline is a work in progress. Voice communication and the mobile interface are still under development.

Dependencies are locked through `Cargo.lock` for reproducible builds. On Linux, `libc` is currently pinned to `0.2.189` because of an upstream compatibility issue involving GPUI `0.2.2`, `xattr` `0.2.3`, and `ENOATTR`.
