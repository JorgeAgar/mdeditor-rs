# Releases

[GitHub Releases](https://github.com/JorgeAgar/mdeditor-rs/releases) provides
a Linux x86_64 tarball, a Windows x64 installer and a SHA-256 checksum file.
Both packages bundle `mdeditor` and the `mdeditor-pdf` exporter side by side
so PDF export works out of the box. The binaries use the existing release
profile: full LTO, one codegen unit, and stripped symbols. Packaging adds no
startup work.

## Install on Linux

Download the tarball from the repository's GitHub Releases page, extract it,
and install both binaries:

```sh
tar -xzf mdeditor-v0.1.0-linux-x86_64.tar.gz
install -Dm755 mdeditor-v0.1.0-linux-x86_64/mdeditor ~/.local/bin/mdeditor
install -Dm755 mdeditor-v0.1.0-linux-x86_64/mdeditor-pdf ~/.local/bin/mdeditor-pdf
mdeditor README.md
```

Make sure `~/.local/bin` is on your `PATH`. Keeping `mdeditor-pdf` beside
`mdeditor` enables PDF export in the editor and makes `mdeditor-pdf` available
as a standalone CLI. The archive also contains the
README, this guide and the application icon. SHA-256 checksums are attached as `SHA256SUMS`; compare them with
`sha256sum` before installing.

The binary is built on Ubuntu 22.04 with glibc 2.35. Use a compatible Linux
x86_64 distribution with glibc 2.35 or newer. It requires X11 or Wayland,
libxkbcommon (including its X11 library), libxcb, fontconfig, freetype,
a Vulkan loader and a working GPU driver. For the file picker, install
xdg-desktop-portal and a suitable backend. On Ubuntu:

```sh
sudo apt-get install libxkbcommon0 libxkbcommon-x11-0 libxcb1 libwayland-client0 libwayland-cursor0 libwayland-egl1 libfontconfig1 libfreetype6 libvulkan1 xdg-desktop-portal xdg-desktop-portal-gtk
```

Install the Vulkan driver appropriate for your GPU as described in the
contributing guide. The tarball does not bundle system libraries or drivers.

## Build cache

Both release jobs build for the native x86_64 host and package from
`target/release`. Windows can restore the default branch's test dependencies.
Cargo keeps `fast-release` and `release` outputs separate. Linux release
builds use a separate cache for Ubuntu 22.04. A cache saved on a tag can
help a rerun of that tag. Later tags cannot restore it.

## Publish

Before tagging, update the `mdview`, `mdview-core` and `mdeditor-pdf` package versions, refresh
`Cargo.lock` and the [dependency snapshot](../tests/guards/runtime-deps.txt), run
`scripts/check.sh --profile ci` and merge the changes to main. A release is an
explicit maintainer action. Ordinary pushes do not publish anything.

```sh
git switch main
git pull --ff-only
git tag -a v0.1.0 -m 'mdeditor v0.1.0'
git push origin v0.1.0
```

Never move a published tag. For each subsequent release, use the next
version and optionally add notes named after the tag, following
[the v0.1.0 example](release-notes/v0.1.0.md). Otherwise GitHub generates notes
from the changes since the previous release.
The release workflow rejects tags that do not match the `mdview` and `mdeditor-pdf` package versions.
It runs formatting, guards, clippy and the full headless workspace test suite
using the CI profile, then builds the Linux release binaries (`mdeditor` and `mdeditor-pdf`), packages them with gzip level 9,
checks both extracted binaries' help output, PDF smoke export and shared libraries, and uploads the verified tarball. A final job collects all enabled platform
artifacts and publishes one GitHub Release with checksums and notes. There is no draft stage. A failed test or build does
not publish a release; fix the cause before rerunning the workflow.

```mermaid
flowchart LR
    tested["Test and merge commit"] --> tag["Push version tag"]
    tag --> version["Verify package versions"]
    version --> tests["Full headless tests and checks"]
    tests --> build["Build native Linux binaries"]
    build --> package["Compress with gzip -9 and smoke test tarball"]
    tag --> windows["Build and test Windows installer"] --> collect
    package --> collect["Collect Linux and Windows builds + checksums"]
    collect --> publish["Publish GitHub Release once"]
```

## Windows

Run the Windows x64 `setup.exe` asset. It installs `mdeditor.exe` and
`mdeditor-pdf.exe` for the current user without
administrator privileges, creates a Start menu entry and supports uninstall
through Windows Settings. Optional tasks add a desktop shortcut and Open with
registration for Markdown extensions; they do not replace the default viewer.
The application uses Direct3D 11 and requires Windows 10 version 1809 or newer
and a compatible graphics driver. Native GPU testing on the minimum OS remains
required before claiming that minimum as verified.

The installer is currently unsigned; Windows may show an unknown-publisher or
SmartScreen prompt. Authenticode credentials are needed to sign production
Windows releases. Install/upgrade/uninstall, installed `--help` and PDF helper
export are smoke tested in native CI. This does not replace interactive GPU testing.

Local packaging (PowerShell, after building both `mdview` and `mdeditor-pdf`):

```powershell
& "${env:ProgramFiles(x86)}/Inno Setup 6/ISCC.exe" /DAppVersion=0.1.0 "/DSourceDir=$PWD/target/release" packaging/windows/mdview.iss
```

## macOS

The release workflow publishes Windows and Linux builds only. macOS builds
and tests run locally. For local packaging, build both `mdview` and `mdeditor-pdf`
for the arm64 target and run `packaging/macos/package.sh VERSION`.
For signing, set `MACOS_SIGN_IDENTITY` and store a `mdeditor-notary` profile
with `xcrun notarytool store-credentials`.
