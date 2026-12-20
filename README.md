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
- **Native libmpv playback**: Up to 4K with hardware decoding, AV1/VP9/H.264 selection, custom subtitle styling, chapters, ultrawide aspect ratios, video rotation, A-B repeat, frame stepping, Music mode, and resizable **Picture-in-Picture**.
- **Browser-style tabs & windows**: Multi-window drag-and-drop tab tear-off/merge, **Incognito tabs**, quick `Ctrl+O` YouTube link opener, session restore, and independent multi-tab playback.
- **Live streams, Premieres & Shorts**: HLS quality picker, live chat, upcoming waiting slates (background thumbnail + local timezone), real-time concurrent viewer counts (thumbnail, player, miniplayer, PiP), Shorts vertical player with quick **Auto-scroll** toggle, and optional Shorts date & view count.
- **Smart channel management**: Local or Google-synced subscriptions, **Favorite channels**, automatic status tracking & dedicated channel tabs for **Live**, **Scheduled live** (including Premieres, sorted by shortest wait time), **New videos**, **Inactive channels** (including Shorts), and **Deleted / Terminated channels** with bulk unsubscribe.
- **Built-in free translation**: Google Translate & Microsoft/Bing (auto fallback) for **real-time video subtitles** (with bilingual mode), **on-demand live chat**, **comments**, **descriptions**, and **highlighted text**.
- **Free music recognition**: YouTube Content ID *Music in this video* plus pure-Rust **Shazam v2** acoustic fingerprinting right from the player bar (no API key).
- **Offline viewing & downloads**: Dedicated **Offline videos** library with automatic offline mode, disk usage dashboard (GB/% & Bar/Pie charts), customizable warning/lock limits, and multi-track/subtitle downloads via `yt-dlp` & `FFmpeg`.
- **Portable mode & 16 languages**: Drop an empty `streamtube.portable` file next to the executable to keep `config/`, `offline/`, `yt-dlp/`, and `ffmpeg/` self-contained.

## Install

Download the latest release for Windows (`.exe` / `.zip`) or Linux (`.deb`, `.rpm`, `.AppImage`, `.tar.gz`) from the [Releases page](https://github.com/Avaneesh-Inamdar/Stream-Tube-Desktop/releases).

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
git clone https://github.com/Avaneesh-Inamdar/Stream-Tube-Desktop.git
cd Stream-Tube-Desktop
cargo build --release
```

On Linux, install the dependencies listed in [`.github/workflows/linux.yml`](.github/workflows/linux.yml) before running `cargo build --release`.

## License

[MIT](LICENSE) · Independent project, not affiliated with YouTube or Google.
*(Full detailed feature list archived in [README.backup.md](README.backup.md).)*
