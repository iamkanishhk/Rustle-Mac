# Rustle

A fast, native music player for YouTube Music on macOS (Apple Silicon & Apple Intel), written in Rust, with a macOS
Music style interface. No Electron, no Chromium and no web view: egui draws the interface
and rodio plays the audio.

**Based on [Rustle](https://github.com/gadgetcue/Rustle) by [GadgetCue](https://github.com/gadgetcue) • Built for Mac by [Kanishk](https://github.com/iamkanishhk).**

![Listen Now](docs/mockups/home.png)

| Playlist | Now playing |
| :---: | :---: |
| ![Playlist](docs/mockups/playlist.png) | ![Up next](docs/mockups/now-playing-queue.png) |

![Full player with synced lyrics](docs/mockups/now-playing-lyrics.png)

<p align="center"><img src="docs/mockups/mini-player.png" alt="Floating mini player" width="520"></p>

## Features

- **Browse YouTube Music:** Listen Now, Browse, Radio, search, artists, albums and playlists,
  with or without signing in.
- **Your library:** likes, playlists, history and downloads once you sign in.
- **Full player:** large artwork, synced lyrics with romanization and translation, and an
  up next queue with crossfade.
- **Floating mini player:** a small rounded window with its own search, albums and playlists
  that you can move and resize smoothly, plus video Picture in Picture.
- **Sound:** equalizer, volume levelling, sleep timer and a choice of output device,
  including AirPlay speakers.
- **Your own music:** Navidrome or Subsonic, WebDAV, SMB shares and local folders.
- **Extras:** listen together rooms, listening stats, Spotify playlist transfer, Last.fm and
  ListenBrainz scrobbling, SponsorBlock for music videos, macOS media controls and Keychain
  credential storage.
- **Look:** macOS Music style with liquid glass, native traffic lights and Dock icon switcher,
  light and dark system sync, themes and 20 languages.

## Memory and CPU, compared with the website

Rustle is one native process with no browser engine inside. Below is the upstream benchmark
from original Rustle next to music.youtube.com in Microsoft Edge, measured on the same machine
with the same song (on Apple Intel macOS, Rustle likewise runs as a single native process with
no embedded browser engine).

| | Rustle 0.1.0 | YouTube Music in Edge |
| --- | ---: | ---: |
| **Memory in use, playing** | **89 MB** | 386 MB |
| **Memory reserved, playing** | **145 MB** | 635 MB |
| CPU, playing | 5.0% of one core | 6.8% of one core |
| Memory in use, open and not playing | 16 MB | 301 MB |
| Memory reserved, open and not playing | 139 MB | 580 MB |
| CPU, open and not playing | 3.9% of one core | 6.6% of one core |
| Processes | 1 | 10 to 11 |

In that upstream test Rustle reserved about a quarter of the memory the website did. The CPU
difference was small.

**How the upstream benchmark was measured** (December 2026)

- PC: Ryzen 7 4800H, 16 GB RAM, GeForce GTX 1650 Ti, Windows 11. Edge 158.
- Edge had a new, empty profile with one tab and no extensions. Both were signed out, muted,
  in a 1440 x 900 window kept on top.
- The song was *Amazing Grace* by Judy Collins (audio only, no video, no advert during the
  sample).
- After 45 seconds to settle, the figures are averages over 60 seconds, added up over all of
  each app's processes.
- **Memory in use** is the private working set, the figure Task Manager shows. **Memory
  reserved** is private bytes (committed memory).
- Graphics card memory is not counted.

## Installation

**Requirements:** Mac running macOS 11 Big Sur or later (Apple Silicon `arm64` or Apple Intel `x86_64`). No extra
runtime is needed.

1. Open [Releases](https://github.com/iamkanishhk/Rustle-Mac/releases) and download the disk image for your Mac:
   - **Apple Silicon (M1 / M2 / M3 / M4):** `rustle-setup-0.1.0-macos-aarch64.dmg` (or `rustle-portable-0.1.0-macos-aarch64.zip`)
   - **Apple Intel:** `rustle-setup-0.1.0-macos-x86_64.dmg` (or `rustle-portable-0.1.0-macos-x86_64.zip`)
   - **Universal (both):** `rustle-setup-0.1.0-macos-universal.dmg` (when published)
2. Open the disk image and drag **Rustle.app** into **Applications**.
3. The app is signed ad hoc (no Apple Developer ID), so on first launch right-click
   **Rustle.app** and choose **Open**, or run:

   ```sh
   xattr -dr com.apple.quarantine /Applications/Rustle.app
   ```

4. Open **Rustle** from Applications or Spotlight. Sign in from the sidebar if you want your
   library; sign-in opens a native WebKit window (or lets you paste a session cookie).

Rustle stores settings, caches and downloads in `~/Library/Application Support/rustle`, and
credentials in your macOS login Keychain. (The portable `.zip` keeps its data beside
`Rustle.app`.)

**Updating:** quit Rustle, open the newer `.dmg` and replace **Rustle.app** in
**Applications**. Your settings, downloads and sign-in are kept.

## Uninstallation

**From macOS**

1. Quit Rustle (`⌘Q`, or from the menu bar icon if **Close to tray** is enabled).
2. Move `/Applications/Rustle.app` to the Trash.

**Removing everything else**

1. Sign out in Rustle before uninstalling, or remove the entries named `rustle` in **Keychain
   Access**.
2. Delete the data folder. This also deletes downloaded songs and cannot be undone.

```sh
rm -rf ~/Library/Application\ Support/rustle
```

## Changelog

See [CHANGELOG.md](CHANGELOG.md). Latest, in **0.1.0 (macOS — Apple Silicon & Intel)**:

- Native `aarch64-apple-darwin` (Apple Silicon) and `x86_64-apple-darwin` (Apple Intel)
  builds for macOS 11+, with `.app`, `.dmg`, portable `.zip`, and Universal binary packaging
  (`sh macos/build.sh [aarch64|x86_64|universal|all]`).
- Native `WKWebView` sign-in, `VideoToolbox` hardware H.264 decoding, `UserNotifications`,
  Dock icon switching, macOS system proxy and hotspot detection, and `rustle://` Apple Events.
- Smooth borderless floating mini-player resizing, integrated traffic lights and `⌘` keyboard
  shortcuts.

## Music add-ons

In **Settings > Playback > Add-ons**, choose **Add by URL**, paste an add-on's root URL or
its `manifest.json` address, then **Test** and **Save**. Rustle supports HTTP add-ons with a
searchable catalog and direct audio files. Rustle ships no add-ons and no sources; add only
services whose music you have the right to use.

## Build from source (macOS)

Needs Rust (`aarch64-apple-darwin` and/or `x86_64-apple-darwin` targets) and Xcode Command Line Tools (`xcode-select --install`).
For Intel builds, installing `nasm` (e.g. via Homebrew) builds optimized x86 assembly for the fallback software
H.264 decoder, though hardware `VideoToolbox` decoding is used automatically on both Apple Silicon and Intel Macs.

```sh
# Build for the current Mac's architecture:
sh macos/build.sh

# Or pick a specific target (aarch64, x86_64, universal, or all):
sh macos/build.sh aarch64
sh macos/build.sh x86_64
sh macos/build.sh universal
```

This writes `dist/Rustle.app`, `dist/rustle-setup-0.1.0-macos-<arch>.dmg`, and
`dist/rustle-portable-0.1.0-macos-<arch>.zip`.
For a quick local build use:

```sh
cargo build --profile quick --target aarch64-apple-darwin   # Apple Silicon
cargo build --profile quick --target x86_64-apple-darwin    # Apple Intel
```

Platform code for Windows and Linux is kept alongside the macOS implementation.

## Credits

- Original **Rustle** by [GadgetCue](https://github.com/gadgetcue).
- Built for Mac (Apple Silicon & Apple Intel) by [Kanishk](https://github.com/iamkanishhk).
- Fonts and icons keep their own licences, listed in `assets/fonts`.

## Licence and notices

Free software under the GNU General Public License v3.0; see [LICENSE](LICENSE). What the app
talks to is listed in [PRIVACY.md](PRIVACY.md).

Rustle is not affiliated with Google, YouTube or Apple. Album artwork in the screenshots
belongs to its owners.
