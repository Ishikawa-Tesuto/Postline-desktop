#!/usr/bin/env bash
# Package the locally built Linux executable (not an AppImage).
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."
if (( $# > 1 )); then
  echo "Usage: $0 [expected-version]" >&2
  exit 2
fi
expected_version="${1:-}"
output="${PWD}/dist"
if [[ -n "${CARGO_TARGET_DIR:-}" ]]; then
  binary="${CARGO_TARGET_DIR}/release/postline-desktop"
else
  binary="${PWD}/target/release/postline-desktop"
fi
cargo build --release --locked -p postline-desktop
[[ -f "$binary" ]] || { echo "Missing release binary: $binary" >&2; exit 1; }
version="$("$binary" --version)"
[[ "$version" =~ ^[0-9][A-Za-z0-9.+-]*$ ]] || { echo "Invalid version reported by $binary" >&2; exit 1; }
if [[ -n "$expected_version" && "$version" != "$expected_version" ]]; then
  echo "Expected version '$expected_version', but Postline reported '$version'." >&2
  exit 1
fi
arch="$(uname -m)"
name="Postline-${version}-linux-${arch}"
mkdir -p "$output/$name"
install -m 755 "$binary" "$output/$name/postline-desktop"
install -m 644 desktop/assets/tray.png "$output/$name/postline.png"
install -m 755 tools/install-linux-deep-links.sh "$output/$name/install-deep-links.sh"
cat > "$output/$name/run-postline.sh" <<'RUN'
#!/usr/bin/env bash
set -e
cd "$(dirname "${BASH_SOURCE[0]}")"
exec ./postline-desktop "$@"
RUN
chmod +x "$output/$name/run-postline.sh"
cat > "$output/$name/README.txt" <<'README'
Postline Linux portable alpha
Run: ./run-postline.sh
The application uses the system's shared libraries (including GPUI/graphics
and desktop libraries). This is NOT a universal AppImage or Flatpak.
Test the binary on the target Linux distributions before distributing.
To enable native links (postline://invite/<slug>) for this Linux user:
  ./install-deep-links.sh
This writes a user-local .desktop file and sets x-scheme-handler/postline.
If you move this folder afterward, rerun ./install-deep-links.sh.
To unregister: ./install-deep-links.sh --uninstall
HTTPS /invite/<slug> links require a separately hosted redirect/landing page.
README
# Document external dependencies instead of silently assuming portability.
ldd "$binary" > "$output/$name/linked-libraries.txt" || true
rm -f "$output/${name}.tar.gz"
tar -C "$output" -czf "$output/${name}.tar.gz" "$name"
(cd "$output" && sha256sum "${name}.tar.gz" > "${name}.tar.gz.sha256")
echo "Packaged: $output/${name}.tar.gz"
