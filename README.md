<p align="center">
  <img src="assets/logo.png" alt="Stream Tube" width="110">
</p>

<h1 align="center">Stream Tube</h1>

<p align="center">
  A fast, ad-free native YouTube desktop client for <b>Windows</b> and <b>Linux</b>.<br>
  Built with Rust, <a href="https://www.gpui.rs">GPUI</a>, and <a href="https://mpv.io">libmpv</a>.
</p>

<p align="center">
  <img src="https://img.shields.io/badge/platform-Windows%20%7C%20Linux-0078D6" alt="Windows and Linux">
  <img src="https://img.shields.io/badge/built%20with-Rust-B7410E" alt="Rust">
  <img src="https://img.shields.io/badge/version-HuynhBioPatch--0.0.2-5B5FC7" alt="HuynhBioPatch-0.0.2">
  <img src="https://img.shields.io/badge/license-MIT-green" alt="MIT license">
</p>

<p align="center">
  <b>English</b> · <a href="README.vi.md">Tiếng Việt</a>
</p>

<p align="center">
  <img src="docs/screenshots/home.png" alt="Stream Tube" width="880">
</p>

## Highlights

- **Ad-free & distraction-free**: No pre-roll/mid-roll/promoted ads; built-in **SponsorBlock**, **DeArrow**, **Return YouTube Dislike**, automatic **AI video detection**, and granular content filters.
- **Native libmpv playback & fast multi-client engine**: Up to 4K with hardware decoding, AV1/VP9/H.264 codec preference (with smart **Enhanced bitrate** for genuine Premium streams), resilient multi-client resolution (`Auto`, `TV`, `visionOS`, `Android VR`, `yt-dlp`) with automatic fallback to `yt-dlp` and **parallel opening prefetch** for both HLS and Adaptive DASH EDL streams, YouTube-style top title & channel overlay, custom subtitle styling, chapters, ultrawide aspect ratios, video rotation, A-B repeat, frame stepping, Music mode, **auto-detected external player** picker (VLC, mpv, MPC-HC/BE, PotPlayer, Celluloid, Haruna, etc.), and **smart auto-pause** when minimized or covered by another window (split-screen & Music-mode aware on Windows and Linux).
- **Multi-monitor Picture-in-Picture & Miniplayer**: Resizable PiP from all 4 edges & corners, opening consistently at the bottom-right corner of the active Stream Tube window's monitor and seamlessly restoring back to the exact Watch/Shorts state on expand; automatic **mini player while scrolling** past the video to comments on watch pages (enabled by default, toggleable in Settings).
- **Browser-style tabs, adaptive top bar & multi-window**: Multi-window drag-and-drop tab tear-off/merge (new windows inherit the active window's size and stay clamped inside screen work-area bounds), responsive top bar with compact layout & overflow menu so quick-access icons never disappear in narrow windows, ordered background tabs (middle-click / `Ctrl+Click` line up in open order), **Incognito tabs**, quick `Ctrl+O` YouTube link opener, session restore on startup, and independent multi-tab playback.
- **GPU-smooth cross-platform UI animations**: Smooth YouTube-style slide-over sidebar drawer and GPU-driven transitions across menus, dialogs, and pages on both Windows and Linux (Wayland & X11) without mid-animation grid reflows, selectable across 4 presets (**Standard**, **Fluid**, **Minimal**, **Off**).
- **Live streams, Premieres & Shorts**: Always joins live streams at the **live edge** with an easy-to-hit `LIVE` jump badge, HLS quality picker, live chat, upcoming waiting slates (background thumbnail + local timezone), real-time concurrent viewer counts (thumbnail, player, miniplayer, PiP), Shorts vertical player with quick **Auto-scroll** toggle, and optional Shorts date & view count.
- **Smart channel management**: Local or Google-synced subscriptions, **Favorite channels**, automatic status tracking & dedicated channel tabs for **Live** (including active Premieres), **Scheduled live** (including upcoming Premieres, sorted by shortest wait time and hiding overdue events), **New videos**, **Inactive channels** (including Shorts), and **Deleted / Terminated channels** with bulk unsubscribe.
- **Built-in free translation**: Google Translate & Microsoft/Bing (auto fallback) with **customizable source language** (auto-detect or manual), quick top-bar language switcher (16 app languages + *Other languages* submenu), **real-time video subtitles** matching native caption size (with bilingual mode), **on-demand live chat**, **comments**, **descriptions**, and **highlighted text**.
- **Free music recognition**: YouTube Content ID *Music in this video* plus pure-Rust **Shazam v2** acoustic fingerprinting right from the player bar (no API key).
- **Offline viewing & downloads**: Dedicated **Offline videos** library (enabled by default at 720p) with automatic offline mode, native folder pickers for download & offline directories, disk usage dashboard (GB/% & Bar/Pie charts), customizable warning/lock limits, and multi-track/subtitle downloads via `yt-dlp` & `FFmpeg`.
- **Clean 8-section Settings & 16 synced languages**: Organized into 8 logical sections with grouped sub-cards, unclipped auto-scrolling dropdowns that keep the active selection in view, customizable keyboard shortcuts, and live search across all settings; fully localized in **16 languages** (`en`, `vi`, `ar`, `az`, `de`, `es-419`, `fr`, `ja`, `kk`, `pl`, `pt`, `ru`, `tr`, `uk`, `zh-CN`, `zh-TW`).
- **Hardened security & Portable mode**: No background self-updater; pinned YouTube JS challenge solver (`yt-dlp/ejs 0.9+`) verified via SHA-256 and executed sandboxed (zero-permission Deno with automatic fallback to built-in QuickJS) with manual/on-failure-only updates; strict `http`/`https` link validation and safe archive extraction. Drop an empty `streamtube.portable` file next to the executable to keep `config/`, `offline/`, `yt-dlp/`, and `ffmpeg/` self-contained.

## Install

Download the latest release for Windows (`.exe` / `.zip`) or Linux (`.deb`, `.rpm`, `.AppImage`, `.tar.gz`) from the [Releases page](https://github.com/HuynhBio/Stream-Tube-Desktop/releases), or build from source below.

### Portable mode

Create an empty file named `streamtube.portable` next to the executable:

```powershell
# Windows (PowerShell)
New-Item -ItemType File -Path .\streamtube.portable
```
```sh
# Linux
touch ./streamtube.portable
```

All config/database files (`config/`), tools (`yt-dlp/`, `ffmpeg/`), and offline videos (`offline/`) stay inside the executable folder. Delete the file to return to normal mode.

## Build from source

Requires **Rust 1.92+**. On Windows, `build.rs` automatically locates or downloads `libmpv-2.dll` and `vulkan-1.dll` (see `assets/licenses/`).

```powershell
git clone https://github.com/HuynhBio/Stream-Tube-Desktop.git
cd Stream-Tube-Desktop
cargo build --release
```

On Linux, install the dependencies listed in [`.github/workflows/linux.yml`](.github/workflows/linux.yml) before running `cargo build --release`.

## License

[MIT](LICENSE) · Independent project, not affiliated with YouTube or Google.
*(Full detailed feature list archived in [README.backup.md](README.backup.md).)*
