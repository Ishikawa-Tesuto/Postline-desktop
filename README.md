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

## Development Status

Postline is a work in progress. Attachments are currently represented by text placeholders. Voice communication and the mobile interface are still under development.

Dependencies are locked through `Cargo.lock` for reproducible builds. On Linux, `libc` is currently pinned to `0.2.189` because of an upstream compatibility issue involving GPUI `0.2.2`, `xattr` `0.2.3`, and `ENOATTR`.
