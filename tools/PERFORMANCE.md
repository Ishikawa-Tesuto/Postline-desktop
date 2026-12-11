# Postline Performance Diagnostics — P0

Baseline first. This patch does not change layout, networking, caches, animation policy or refresh cadence. Instrumentation is off unless `POSTLINE_PERF=1`. Do not enable the older `POSTLINE_PERF_DEBUG` simultaneously; it logs synchronously and can distort timings. The bounded telemetry queue uses nonblocking sends and reports dropped events. A worker emits interval summaries every five seconds when samples exist, and flushes on normal shutdown. It never schedules GPUI frames. No account identifiers, channel names, message content, or tokens are included in P0 records. Ordinary application logs are not part of that privacy guarantee; review them before sharing.

## Linux

Fully exit the old Postline process using the tray menu before measuring. Closing the window alone is not a cold launch. Build separately from measurement:

```bash
cargo build --release --locked -p postline-desktop
POSTLINE_PERF=1 ./target/release/postline-desktop 2>&1 | tee postline-p0.log
```

If a Cargo target override is configured, use the resulting release executable instead. Use a second terminal for the report:

```bash
python tools/perf-report.py report postline-p0.log
```

## Windows (PowerShell 7)

Build or use the same instrumented release executable, fully exit any existing instance, then:

```powershell
$env:POSTLINE_PERF = '1'
& .\target\release\postline-desktop.exe 2>&1 | Tee-Object -FilePath postline-p0.log
python tools/perf-report.py report postline-p0.log
```

If building with `--target x86_64-pc-windows-msvc`, the executable is under `target\x86_64-pc-windows-msvc\release` instead. GUI executable console redirection depends on the build configuration; use the Cargo-produced executable and check that the `POSTLINE_PERF start` line appears.

## CPU and memory (both platforms)

The sampler is external, optional and uses `psutil` in Python, not in the application. Use the PID printed in `POSTLINE_PERF start`, from a second terminal while the app runs:

```bash
python tools/perf-report.py sample --pid PID --seconds 30 > postline-process.log
python tools/perf-report.py report postline-process.log
```

Install `psutil` in an isolated Python environment if needed (on Arch, `python-psutil` is an alternative). RSS on Linux and working set on Windows are not directly comparable. CPU is reported as percentage of one logical CPU and as percentage of all logical CPUs; a multithreaded process can exceed 100% on the first scale. This is the main process only, not child processes or GPU memory. Sampled peak is not the lifetime peak.

## Repeatable baseline

Use release builds on the same machine, display refresh rate, theme, window size, account and channels. Note hardware, display Hz, backend (Wayland/X11/Windows), and whether voice/video is active. Keep these constant for P1. Do not include build time. Record at least three launches. Use separate log files per launch; append process samples from the same run only if desired. For isolated UI scenarios, repeat the same actions in a separate run and note elapsed time or keep one log per scenario.

1. Launch after fully exiting; wait for the saved account and initial history to become available. Distinguish first launch after reboot from repeated launches (OS cache).
2. Sit idle for 30 s, no mouse movement; sample CPU/RSS. Repeat separately with voice active.
3. Switch between two already visited channels 20 times, then a channel not yet cached. Do not switch faster than the first snapshot can arrive when measuring snapshot latency.
4. Scroll a long chat with media for 30 s; include crossing a history page boundary and scrolling back.
5. Open/close settings and context menus repeatedly (20 times each); include mini-profile and members sidebar. Compare `ui.base` and `ui.history` counts against animation activity.
6. Open Theme Workshop and change colors/geometry for 30 s. Record another run with media viewing, and a separate call run if available.

## Interpretation

- `startup.*`: milliseconds from entry into Rust `main`, not OS process launch. `first_base_build` can be the session-restore surface or login screen. `first_present_returned` is the first return from a platform draw call, not proof of physical screen display. `first_session_setup` is successful session UI setup; `first_authenticated_base_build` is the first authenticated base-view build; `first_history_applied` is the first accepted main chat snapshot, possibly cached. A run on the login screen may legitimately omit latter marks.
- `frame.draw`: CPU-side GPUI frame preparation, layout and paint-command construction. `frame.present`: elapsed time in the platform draw/present call; it can include waiting for graphics resources, not GPU execution time. `frame.redraw`: normal dirty/forced request-frame callback's draw + present + arena cleanup; not all platform callbacks or direct input-triggered draws. These spans overlap. Re-presenting an unchanged scene can increment `frame.present` without `frame.draw`.
- `input.dispatch`: time spent dispatching an input event, not input-to-photon latency.
- `ui.*`: counts and CPU time to build specific views; not entire layout or GPU rendering. These counts help identify cache invalidation patterns but are not FPS. Nested views may overlap.
- `navigation.server_setup`, `navigation.channel_setup`: synchronous setup, not data availability or visible response. `navigation.first_snapshot`: attach-to-first accepted snapshot, includes cache/network/dispatch/apply and excludes cancelled watchers. Since P1B, ready in-memory cache hits are recorded separately as `navigation.cached_snapshot`. The first asynchronous snapshot metric can still include a replay during reconnect.
- `session.restore_request`: keyring await plus session restore/servers request (success, missing credentials or error); `session.open_ui`: synchronous UI setup after successful login.
- `history.page_request`: elapsed async request including network/server time; `history.page_apply`: accepted result processing in UI; errors may contribute. Do not compare network durations to frame budgets.
- `n`, `sampled`, mean/P50/P95/P99/max: per-interval statistics. Percentiles use nearest rank, capped to the latest 8192 observations per metric per interval. Mean and maxima include all received observations. `over_60` and `over_144` count durations exceeding 16.67 or 6.94 ms respectively; only meaningful as CPU time budget hints for frame metrics, not actual dropped frames. The Python report uses worst interval percentiles, not mathematically invalid averaging of percentiles.
- No direct FPS, compositor timing, GPU timings, or display latency are measured. For real frame cadence and latency use platform presentation tracing (e.g. compositor/driver instrumentation) as a separate phase. Instrumentation itself has overhead; keep it identical across comparisons and compare an uninstrumented run for idle power.

Share the P0 lines and process report after each scenario. Avoid sharing private ordinary application logs. Disable diagnostics by omitting `POSTLINE_PERF=1` (Windows: `Remove-Item Env:POSTLINE_PERF`).

## P1A: startup critical path

`session.keyring_read`, `session.token_refresh`, `session.server_list` split the cold restore into stages. `network.layout_channels` and `network.layout_categories` overlap. `network.channel_access_token`, `network.channel_ws_connect`, `network.channel_subscribe` and `network.channel_history_http` split the channel watcher; they cover each attempt (including failed attempts), not just startup. Subscription still precedes history; no change to authorization or replay ordering. A cancelled layout future can contribute a partial duration. Home endpoints have separate `network.home_*` timings. No URL, ID, credential or content is logged by these spans.

When restoring a server, start the authoritative channel tree first. Defer speculative server trees and the nonvisible Home refresh until the first accepted main-channel snapshot, or five seconds after session UI setup if no snapshot arrives. Home/DM startup and explicit navigation to Home still load normally. `startup.prefetch_released` is a release marker, not a network-completion marker, and can also occur on subsequent account activations. Account-wide Gateway and inactive account connections are unchanged.

Repeat three cold launches on the same account, with the same saved channel and no input until history appears. The earlier P0 sample involved a channel switch; do not equate its 10.73 s mark with an unattended cold launch. Compare session and history milestones separately, as well as the new phase metrics. No server-side processing breakdown or physical presentation timing is provided by P1A.

## Checks

```bash
python tools/check_i18n.py
cargo check --workspace --locked
cargo test --workspace --locked
# Standard-library-only unit tests for the new diagnostics module:
rustc --edition=2024 --test vendor/gpui/src/postline_perf.rs -o perf-unit-tests
./perf-unit-tests
```

Windows: use `-o perf-unit-tests.exe` and `./perf-unit-tests.exe`.

## P1B: instant navigation and session-restore UX

The initial window renders a small themed restoration surface, not sign-in fields, while the selected account's credential is checked. Missing credentials, a rejected session or a restore error return to the existing sign-in screen (including retry on recoverable errors). Successful verification goes straight to the authenticated workspace. This is not offline authentication: token refresh and server list loading still run as before. No credentials or message history are written to new files. Explicit sign-out and adding an account still use the normal sign-in UI.

The account-scoped cache retains up to eight recently used streams and up to
200 messages per stream. The workspace attaches a ready snapshot and its event
receiver under one lock and applies it before the next paint. The normal
watcher and permission invalidation remain active. Cold channels still need
the network. Re-selecting an already active, live text channel or DM keeps its
scroll and draft.

For a comparison, open two text channels, wait for both initial histories, then alternate between them 20 times. Do the same for DMs; reopen the voice popout on an already loaded chat. Check `navigation.cached_snapshot` and `navigation.channel_setup`. The former is synchronous cache attachment and application time, not measured on-screen latency. Compare CPU/RAM against P0; use the existing cold-launch scenario separately. Test startup with a valid saved account, no account, an expired/revoked session, a temporary network failure and a manual sign-out. Verify scroll anchors, drafts, unread state, live edits/deletes and access revocation while switching channels. Rust compilation and GPUI visual tests are required on a target machine.


## P1C: direct workspace startup and presentation tail

The initial window uses the workspace's themed panel geometry. A matching local
snapshot can fill the shell from the first render. The preview has no chat
actions while the client verifies the credential and fetches the authoritative
server list. Missing or rejected credentials still lead to the normal sign-in
screen.

On cold restore, after token refresh and account-ID verification, fetch the
saved server's layout and start the saved channel's Gateway watcher in parallel
with the server list. Consume the watcher only after the server and selected
channel resolve in the authoritative lists. Cancel it if the selection changes
or the server layout is unavailable. The watcher still subscribes before
requesting message history and delivers edits after the snapshot in order.
The `startup.channel_request_reused` marker distinguishes the prestarted
watcher from a new connection. Compare `startup.session_verified` to the first
history mark and inspect the network spans to see which request gated the result.

GPUI's unchanged-scene presentation tail after input defaults to 100 ms (was
1000 ms). `POSTLINE_PRESENT_KEEPALIVE_MS=1000` restores the previous behavior
for A/B comparisons; range 0–1000. Dirty/forced/explicit presentations and
platform frame completion remain unchanged, including Wayland's callback loop.
`frame.repeat_present` counts the unchanged-scene branch (including explicit
platform requests), `frame.idle_callback` counts callbacks without drawing or
presenting, `frame.complete` measures platform completion dispatch. These
measurements overlap and do not represent FPS or GPU work. An idle callback span
measures the tiny branch itself, not the entire callback; use its count.

Compare three cold launches from the same saved server, no input until history.
Repeat idle CPU/RSS measurements with `POSTLINE_PERF` off and on, after waiting
10 s following the last input. Compare a visible window and a hidden-to-tray
window; repeat with keepalive 1000 and 100. Test rapid scrolling, input, modals,
media, Wayland/X11 and Windows before deciding whether to change the tail further.
There is no claim that the 100 ms tail alone reduces steady-state idle CPU.

## Reopening from the shortcut

Close the main window while Postline is running in the tray, then launch the
same executable again. The launcher forwards the request before starting
Tokio or reading the saved language. Its `startup.existing_instance_ack` mark
measures IPC acknowledgement. The existing process reports
`startup.warm_window` for native window creation and workspace reattachment.
The workspace and live channel history stay in the original process.

After a full process exit, the client can show a read-only preview of Home,
servers and the last chat from disk. The cache holds up to 100 recent messages,
is capped at 2 MiB and is matched to the local account and API for the preview.
The server-verified session and fresh channel or DM list are required before
using cached history in the interactive workspace. The Gateway snapshot then
replaces the cached page. `startup.disk_history` marks the history handoff to
that workspace.


## P3A: reversible motion

Shared `Motion` now uses a linear phase and a common smoothstep presentation
curve. Closing or reopening preserves the currently sampled phase, with the
remaining duration proportional to the remaining distance. Repeating a target
does not restart its clock. At most one next-frame callback is queued per Motion
instance; a dropped instance does not notify its previous surface. The callback
continues to invalidate only the existing target view, not Workspace directly.
Existing theme-defined popup durations, geometry, and animation preferences are
unchanged. Settings and Friends tab reveals use the same easing curve.

Rapid reopen is wired for account/presence popups (same content), DM folder
menu, Inbox, and the same submenu. Sequence/generation guards invalidate an old
close timer even after another close. Inbox keeps its existing data and in-flight
request on reversal; a dirty, nonloading Inbox still refreshes. Other consumers
benefit from the common shorter interrupted close, but do not gain reopen
behavior in this pass. Modal scaling, button hover/press transitions and media
transitions are not part of P3A. No simulated scaling via relayout.

Run `cargo test --locked -p postline-desktop ui::motion::tests` and build release.
For 20–30 seconds repeatedly toggle Inbox, account card, presence, folders and
move across nested menu items. Try open–close–open–close faster than the theme
exit duration; check no lingering popup, stale close, loss of keyboard focus,
or click-through. Verify theme-specific durations (including zero), animation
option off, switching popup content, switching accounts, and closing during a
network request. Repeat settings/friends tab switching and modal closing during
entry. Compare `ui.workspace`, `ui.base`, `ui.modal`, `ui.menu`, `ui.inbox`,
`frame.draw` and `frame.redraw` in P0 reports with the same input workload. After
closing everything wait at least 10 seconds before idle sampling. CPU-side
metrics are not physical display timing. Test on Linux/Wayland/X11 and Windows.

## P3B: shared microinteractions

Opt-in solid-background transitions in vendored GPUI use the resolved paint
style (90 ms smoothstep in Postline). Existing stateful element IDs own the
transition state. The first paint is settled, retargeting samples the current
color, and the final paint uses the exact target style. Transparent colors use
premultiplied sRGB interpolation. Gradients and patterns are never flattened.
There is no timer, and only running transitions request a subsequent frame
for the owning view. This is not a GPU-only compositor animation: GPUI still
has to draw that view. No layout or input handling is replaced.

Shared buttons (excluding disabled and forced workbench preview states),
channel navigation rows, enabled common menu items and toggle tracks opt in.
The toggle thumb uses the P3A Motion state in a fixed-size layout slot and
paints one themed quad moving over 120 ms. The existing interface-animations
preference disables both effects. Existing theme colors, radii and native
button focus/activation are preserved. No new theme format or dependencies.

Check that rapid hover/press/release and keyboard activation work in the
channel list, title bar actions, common context menus and settings. Rapidly
toggle a switch; verify its thumb reverses without relocating text or changing
the hitbox. Check Paper A3 and rounded themes, light/dark, disabled buttons,
forced preview states and animations off. Compare P0 `frame.draw`,
`frame.redraw`, `ui.base` and `ui.workspace` in identical hover/toggle scenarios;
verify there are no continuing animation redraws 10 seconds after interaction.
Run `cargo check --workspace --locked`, `cargo build --release --locked -p
postline-desktop`. The GPUI regression module is `solid_background_motion_tests`
(standalone vendored GPUI test build requires its development dependencies).
Postline's existing `ui::motion::tests` covers reversal and reduced motion for
the thumb. Whole-popup scaling, button press scaling and arbitrary gradient
transitions are not implemented by P3B.


## P4A: decoded attachment cache

The existing per-account 128 MiB / 128-entry compressed-byte cache is reused.
The decoded image cache is shared by previews and viewers: static PNG/JPEG/WebP
originals up to 768 x 320 pixels use the same RenderImage; larger originals and
GIFs use a separate on-demand viewer variant (up to 4096 x 4096 for stills,
existing animation limits for GIF). Small static originals are not upscaled during decode.
Each variant uses a shared OnceCell; the blurred variant remains independent.
Composer uploads seed the same cache and derive the blurred preview from the
already decoded preview. Copy/save from the message no longer builds a display
texture; clipboard conversion still decodes original pixels where needed.

The decoded-cache target is 96 MiB of frame pixel bytes / 384 completed entries
across variants, evicted by least recent access. Live references and in-flight
cells are not evicted. The target is enforced on preview/viewer completion and
after viewer release, not a hard cap on process RSS, active images, GPU atlas
allocation, original downloads or temporary decoder allocations. Large images
and GIFs may be evicted after use, and direct artwork-only requests may defer
trimming until the next media-cache operation. Two viewer decoding slots are
separate from the existing thumbnail/artwork slots. Priority scheduling and
cancellation of obsolete preview jobs are a separate P4 stage. No new disk
cache or dependency. Account switching detaches both caches and removes old
completed atlas entries. Server authorization and spoiler reveal rules unchanged.

New diagnostics (enabled only by POSTLINE_PERF=1):

- `media.bytes.fetch`: actual raw-cache fetch, including failed attempts.
- `media.decode.preview`, `media.decode.full`, `media.decode.spoiler`: worker
  decode spans. `media.blur.preview` measures the upload preview blur.
- `media.decoded.hit`: count of viewer loads using a completed decoded variant;
  its duration is not end-to-end latency.
- `media.viewer.load`: complete asynchronous viewer preparation, including
  original bytes, metadata and waiting for shared decoding.

Test in Release: open a small already-loaded PNG several times, then a large
image several times, and alternate between two loaded images. The first large
view may decode a higher-quality variant once; subsequent views should not
increase decode/fetch counts unless the corresponding cache entry was evicted.
Repeat with a spoiler, animated GIF, newly uploaded image, and after an account
switch. Scroll a media-heavy channel and use the external process sampler to
compare memory and frame times. Inspect actual image transitions for regressions.
