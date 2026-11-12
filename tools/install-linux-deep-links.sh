#!/usr/bin/env bash
# Register postline://invite/... for the current user (KDE Plasma, GNOME, etc).
# No root access and no background daemon required.
set -euo pipefail

here="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
if [[ "${1:-}" == "--uninstall" ]]; then
  rm -f -- "${XDG_DATA_HOME:-$HOME/.local/share}/applications/postline.desktop"
  echo "Removed Postline's user-local desktop handler."
  exit 0
fi

if [[ -f "$here/run-postline.sh" ]]; then
  launcher="$here/run-postline.sh"
  icon="$here/postline.png"
else
  project_root="$(cd -- "$here/.." && pwd)"
  launcher="${1:-$project_root/target/debug/postline-desktop}"
  icon="$project_root/desktop/assets/tray.png"
fi

[[ -x "$launcher" ]] || { echo "Executable not found: $launcher" >&2; exit 1; }
[[ -f "$icon" ]] || { echo "Icon not found: $icon" >&2; exit 1; }

# Desktop Entry quoting, NOT shell quoting: the handler receives one URL as %u.
quote_exec() {
  local value="$1"
  value="${value//\\/\\\\}"
  value="${value//\"/\\\"}"
  value="${value//\$/\\\$}"
  value="${value//\`/\\\`}"
  value="${value//%/%%}"
  printf '"%s"' "$value"
}

app_dir="${XDG_DATA_HOME:-$HOME/.local/share}/applications"
mkdir -p -- "$app_dir"
desktop_file="$app_dir/postline.desktop"
{
  echo '[Desktop Entry]'
  echo 'Version=1.0'
  echo 'Type=Application'
  echo 'Name=Postline'
  printf 'Exec=%s %%u\n' "$(quote_exec "$launcher")"
  printf 'Icon=%s\n' "$icon"
  echo 'Terminal=false'
  echo 'Categories=Network;InstantMessaging;'
  echo 'MimeType=x-scheme-handler/postline;'
  echo 'StartupNotify=true'
} > "$desktop_file"
chmod 644 "$desktop_file"

if command -v xdg-mime >/dev/null 2>&1; then
  xdg-mime default postline.desktop x-scheme-handler/postline
else
  echo 'xdg-mime is missing: select Postline as the postline:// handler manually.' >&2
fi
if command -v update-desktop-database >/dev/null 2>&1; then
  update-desktop-database "$app_dir" >/dev/null 2>&1 || true
fi
echo "Postline deep links registered for this user: $desktop_file"
echo 'Test: xdg-open "postline://invite/Community"'
