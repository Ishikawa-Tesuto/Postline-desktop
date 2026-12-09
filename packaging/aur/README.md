# Postline on Arch Linux

This x86_64 recipe builds `postline-desktop` from the tagged source with
Cargo's locked dependencies and a checksum-verified LiveKit WebRTC archive.
It installs the application, its icon and its `postline://` handler.
Arch's `mpv` package supplies libmpv for attachment playback.

Build and install from this directory on Arch Linux with `base-devel` installed:

```sh
makepkg --syncdeps --install
```

Open Postline from the application menu or run `postline-desktop`. If another
application owns the invitation scheme or the desktop prompts for a choice:

```sh
xdg-mime default postline.desktop x-scheme-handler/postline
```

## Preparing an AUR release

The current recipe targets the published `v0.1.1` source tag. The desktop
repository does not declare a project-wide license. Confirm the project's
license with its owner before publication and replace `LicenseRef-Unknown`
with the declared identifier. For a custom license, also package the license
text under `/usr/share/licenses/postline-desktop/`.

For a new upstream tag, set `pkgver` to the tag without the leading `v` and
reset `pkgrel` to 1. Check the version of WebRTC expected by the tagged
`Cargo.lock` and update `_webrtc_rev` if its download changed. Regenerate
checksums with `updpkgsums` from `pacman-contrib`, then build and check:

```sh
makepkg --verifysource
makepkg --syncdeps
makepkg --printsrcinfo > .SRCINFO
```

Publish `PKGBUILD`, `.SRCINFO` and `postline.desktop` in the AUR package
repository. The recipe is available here for local builds.
