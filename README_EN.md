<div align="center">

<img src="icons/128x128.png" alt="AM Light Logo" width="88" height="88" />

# AM Light

**Lightweight Native Multi-Backend Desktop Music Player Built with Rust & Direct2D / DirectComposition**  
Subpixel Word-Synced Lyrics · Real-Time WASAPI Audio Inspector · 8 Playback Backends · Viewport Motion Art · 5 UI Languages

<p>
  <a href="https://github.com/N20xDuli/AM-Light/releases">
    <img src="https://img.shields.io/github/v/release/N20xDuli/AM-Light?style=flat-square&color=FA233B&label=Release" alt="Latest Release" />
  </a>
  <img src="https://img.shields.io/badge/Platform-Windows%2010%20%2F%2011%20x64-0078D4?style=flat-square" alt="Windows 10/11 x64" />
  <img src="https://img.shields.io/badge/Engine-Rust%20%2B%20Direct2D%20%2F%20DComp-18181B?style=flat-square" alt="Rust Direct2D" />
  <img src="https://img.shields.io/badge/i18n-%E7%AE%80%E4%BD%93%20%7C%20%E7%B9%81%E9%AB%94%20%7C%20EN%20%7C%20%E6%97%A5%E6%9C%AC%E8%AA%9E%20%7C%20%ED%95%9C%EA%B5%AD%EC%96%B4-6366F1?style=flat-square" alt="5 UI Languages" />
  <img src="https://img.shields.io/badge/QQ%20Group-1124966703-12B7F5?style=flat-square" alt="QQ Group 1124966703" />
  <a href="LICENSE">
    <img src="https://img.shields.io/badge/License-MIT-22C55E?style=flat-square" alt="MIT License" />
  </a>
</p>

<p>
  <a href="README.md">简体中文</a> · <strong>English</strong>
</p>

<br />

<img src="docs/screenshots/home.png" alt="AM Light Home Preview" width="96%" />

</div>

> [!WARNING]
> **Important Stability & Disclaimer Notice (Please Read Before Use)**
> - This project is currently **Unstable / Experimental** and may exhibit UI, compatibility, or playback synchronization bugs.
> - This project is maintained independently and **may stop receiving updates, be archived, or be removed at any time** without notice or long-term support guarantees.
> - This software and its built-in utilities are intended solely for personal learning and technical research. **The author and contributors assume no liability for any direct or indirect consequences** (including system issues, account risks, or data loss) arising from downloading, installing, or using this project. By using it, you accept all risks.

---

## Visual Preview

<table>
  <tr>
    <td align="center" width="50%">
      <img src="docs/screenshots/lyrics.png" alt="Aurora Subpixel Word-Synced Lyrics" width="100%" />
      <br />
      <sub><b>Aurora Mesh & Subpixel Word Lyrics</b> · Artwork-extracted aurora canvas, GPU Gaussian depth blur, emphasis glow & Immersive Mode</sub>
    </td>
    <td align="center" width="50%">
      <img src="docs/screenshots/visualizer.png" alt="WASAPI Audio Inspector and Visualizer" width="100%" />
      <br />
      <sub><b>Real-Time WASAPI Audio Inspector</b> · 0–48 kHz spectrogram waterfall, FFT curve, 5-band soundstage & stereo oscilloscope</sub>
    </td>
  </tr>
  <tr>
    <td align="center" width="50%">
      <img src="docs/screenshots/home.png" alt="Native Direct2D Home UI" width="100%" />
      <br />
      <sub><b>Native Direct2D Home Showcase</b> · Viewport-adaptive animated covers, floating MiniPlayer & spring sidebar</sub>
    </td>
    <td align="center" width="50%">
      <img src="docs/screenshots/settings-en.png" alt="Multi-Backend and Multi-Language Settings" width="100%" />
      <br />
      <sub><b>Multi-Backend & Multi-Language Settings</b> · Instant 8-backend switching, 5 UI languages with live reload & built-in DRM diagnostics</sub>
    </td>
  </tr>
</table>

---

## Key Features

### What's New in v0.4.0 — Surface Styles & Custom Themes, Desktop Lyrics, Custom Sources & Bilibili Overhaul

#### New Features
- Add floating desktop lyrics with drag positioning, click-through lock, word float/glow, multi-vocal rendering, and above-taskbar mode
- Support Liquid Glass, Frosted Glass, and Solid surface styles with Frosted Glass opacity and fineness sliders
- Add separate single-layer Frosted Glass border tone switches for Dark and Light modes
- Add 4-role custom theme colors (accent, background, surface, text) and solid/gradient custom backgrounds
- Add sandboxed custom `.js` audio sources (online or local import) and a track download manager
- Add a multi-platform song comments modal supporting NetEase Cloud, QQ Music, and KuGou
- Add two-level Settings navigation, capsule segmented controls, and a 3-step login onboarding guide
- Support Bilibili video playback, danmaku, comments, search pagination, and Million Studio sessions
- Add manual playlist refresh and cache clearing with a 3-second cooldown guard (#10)
- Support double-clicking "All Playlists" or "All Favorites" to enter Cover Flow
- Add a right-edge page scrollbar, A–Z library index scrubber, and scrollable album/artist descriptions with edge fade

#### Bug Fixes
- Fix local OGG playback failures and crashes with a built-in Vorbis/Opus/FLAC decoder (#9)
- Fix local Windows audio path loading failures caused by `#` or non-ASCII characters
- Fix blank video backgrounds, bottom-edge lyric clipping, and stutter-induced lyric desync on lower-end devices
- Fix tray icon and global hotkey registration issues on older Windows 10/7 systems
- Fix AudioLink crashes on older GPUs and intermittent frame drops
- Fix album track-list covers flashing black after already being displayed
- Fix sidebar lighting reflections disappearing immediately during album open/close animations
- Fix Cover Flow reflection alpha, mismatched Bilibili radio covers, and delayed hover play button dismissal

#### Other Changes
- Reorganize Bilibili Home shelves and limit Discover to five ordered genres (HiRes Studio, Focus & White Noise, ASMR Sleep, Podcasts & Talk, Audiobooks)
- Update Bilibili Library sidebar to History, Following, Feed, and Sleep Picks, and rename Playlists to Favorites
- Add a separate collapsible "Subscribed Collections" section on Bilibili requiring at least 2 episodes per collection
- Move the NetEase Heartbeat Mode button to the top bar immediately left of Listen Together
- Redesign the Minimal Mode player as a floating glass pill with a circular progress ring and live synced lyric
- Update Local Music sorting, batch actions, and Liquid Glass controls, and unify Hi-Res badges to monochrome
- Refine Frosted Glass to be shadow-free with uniform hover, anti-aliased blur, and bottom-layer album backdrop expansion
- Extend custom image/video backgrounds beneath the sidebar and align concentric top-bar and sidebar corners
- Center playlist detail play buttons, add silent animated refresh feedback, and move copy/JSON export into the more menu
- Remove the Cover Flow banner toast and adapt the full-window stage to sidebar open/collapsed state

### What's New in v0.3.1 — Light Mode & Frosted Sidebar, Visualizer Overhaul, WASAPI Exclusive Output, Performance & Size Optimizations

#### New Features
- Add Light Mode with Dark, Light, and Follow System switching
- Add frosted glass sidebar reflecting live right-hand content lighting
- Add Settings overview cards, top pill dock navigation, and collapsible sections
- Add continuous-curvature squircle corners across the UI and update the app icon
- Add built-in WASAPI Exclusive output (SRC bypass) for Apple Music Native, toggleable in the playback bar and Lyrics menu
- Add independent system-wide global media hotkeys for Play/Pause, Next, and Previous (off by default)
- Add AudioLink multi-mode visualizer, curved 3D stage, and embedded neural BPM/KIAI detection
- Add borderless fullscreen mode for Lyrics and Visualizer plus window maximize/minimize transitions
- Add High/Medium/Low visual render quality tiers (Low by default) and separate lyric emphasis effect toggles
- Add Local Music split views (Songs/Artists/Albums/Folders), folder manager modal, and Apple Music Native setup guide

#### Bug Fixes
- Fix Apple Music Native playing the previous track and ignoring Next when Repeat One is active (#4)
- Fix Shuffle toggle failing to apply during active playback
- Fix Local Music progress stalling at `00:00` and missing or misaligned word-by-word lyrics
- Fix playback progress rewinding when pausing an active track
- Fix missing open/close transition animation for the Lyrics Up Next panel during playback
- Fix Settings toggle animation key collisions causing switch jitter and high CPU usage
- Fix stale playlists from other backends remaining in the sidebar after switching sources
- Fix controls becoming unclickable and window dragging failing in AudioLink mode
- Fix minimize-to-tray failure, idle Lyrics cover icon clipping, and Settings slider margin alignment

#### Other Changes
- Optimize Liquid Glass, sidebar reflection caching, audio resampling, and library caches to reduce active and idle load
- Optimize AudioLink lazy lifecycle and background loading so unopened visualizer tabs consume no background resources
- Optimize installer compression and bundled assets to reduce installer size
- Adjust album and artist detail page transitions by click source to remove black flashes
- Adjust Light Mode Liquid Glass shadow intensity and remove live-watch labels from Local Music
- Decouple Lyrics motion and aurora rendering from visual render tiers to restore smooth word sweep
- Add open-source attribution for `AMExclusive` in About and documentation

### What's New in v0.3.0 — Multi-Platform Overhaul, Liquid Glass & Custom Backgrounds, Local Cover/Lyrics Upgrade & Playback Fixes

#### New Features
- Upgrade Home, Play History, Details, and Lyrics across NetEase Cloud, QQ Music, Bilibili Audio, and Spotify, and add the Bilibili Hi-Res Zone
- Add an always-visible "Local Music" sidebar entry across all sources with startup lyrics library auto-recognition, live folder updates, and embedded/external/GBK lyrics support
- Overhaul local cover and lyrics matching with single-image folder fallback, concurrent online lookup, viewport on-demand cover loading, QQ Music lyrics source, persistent online lyrics cache, and manual rematch actions (read-only on user audio files and folders)
- Add QQ Music QR code sign-in (supports both QQ and WeChat QR codes) and universal playlist JSON export
- Rebuild Liquid Glass optics with style, refraction, and dispersion controls and unified button/popover appearance
- Add a custom background engine supporting solid colors, static images, animated GIF/WebP, static/animated SVG, and looping videos with blur and dim controls
- Add lyrics typography customization (scale, weight presets, italic, and `.ttf`/`.otf`/`.ttc` custom font import)
- Add an "Auto-hide translation for Traditional Chinese lyrics" toggle (enabled by default, with per-track quick toggle) and album/playlist cover return transition animations

#### Bug Fixes
- Fix ultrasonic spectral mirror copies around 32 kHz / 64 kHz on high-sample-rate outputs for NetEase Cloud and QQ Music streams via polyphase windowed-sinc resampling
- Fix External SMTC mode failing to control external players such as QQ Music
- Fix audio/lyrics desync when clicking a lyric line to seek after playing a QQ Music track for a while
- Fix intermittent silence after seeking with the progress bar or clicking Previous/Next
- Fix progress bar and lyrics lagging behind or running ahead after pausing and resuming playback
- Fix QQ Music plaintext tracks reporting no copyright even with a configured Cookie, and clarify failure diagnostics
- Fix artist transition circle snap, cover-launch backdrop clipping by the sidebar, dark backing under Liquid Glass popovers, and popover close anchor drift

#### Other Changes
- Optimize 10k–20k track list scrolling, album page transitions, cold local library scanning, and rapid-scroll cover loading, and refine UI freeze diagnostic timing to reduce startup false alarms
- Improve lyrics aurora background precision with spatial dithering to reduce dark gradient banding (with a lightweight Legacy mode toggle in Settings)
- Known performance notice: the high-precision lyrics aurora background and rebuilt Liquid Glass renderer carry significant GPU overhead and may use roughly 2× the GPU load of previous versions (measured single high-precision aurora bake GPU completion rose ~36% vs `v0.2.17`, from `1.01 ms` to `1.37 ms`), and will be optimized in future releases; on integrated/low-power GPUs, disable Liquid Glass or switch Lyrics Aurora to Legacy mode (`0.92 ms`) in Settings
- Maintenance notice: the codebase is currently undergoing engineering modularization and refactoring (a single source file is approaching 60,000 lines, increasing maintenance overhead), so the next release may take longer than usual

> **Experimental & Not Recommended Notice**: **Multi-Source Library Upload / Virtual Playlists** remains **Experimental** and may exhibit bugs, rate limits, or sync issues; the **Spotify** backend has been upgraded to the pure-Rust Pathfinder/spclient catalog + lightweight Widevine audio engine; **Apple Music Web** is marked **Not Recommended** (capped at AAC 256kbps and dependent on local Edge processes — prefer **Apple Music Native**). Please open a GitHub Issue or join QQ Group `1124966703` to report feedback.

### Multi-Backend Playback & Cross-Platform Playlist Transfer

Switch seamlessly between **8 playback backends** under **Settings → Playback Backend & Music Source**. Home, New, Radio, Search, and Library pages automatically adapt to the active platform, with **track-by-track cross-platform playlist matching and copying**.

| Backend | Playback Engine | Highlights |
| :--- | :--- | :--- |
| **Apple Music Native** | Official Store `AMPLibraryAgent` IPC | Hi-Res Lossless / ALAC playback, built-in WASAPI Exclusive output (SRC bypass, toggleable from both the playback bar and Lyrics `...` menus), `1.1792+` compatibility & self-check diagnostics, built-in 1-Click DRM repair, cloud library sync |
| **Apple Music Web (Not Recommended)** | Isolated Edge Silent Background Engine + MusicKit JS | ⚠️ **Not Recommended (prefer Apple Music Native Lossless)**: upgraded to silent zero-render background engine with post-login auto-hide, stale Edge profile lock self-healing & 1-click Token sync; capped at AAC 256kbps and depends on local browser processes |
| **NetEase Cloud** | Native MediaFoundation + WASAPI | Built-in Direct2D QR/Cookie login & VIP badge, Daily Recs / Private Radar, **Play History & Play Rankings**, **Heartbeat Mode & Infinite Private FM**, **Listen Together**, YRC word lyrics |
| **QQ Music** | Native MediaFoundation + WASAPI | Daily 30 / Guess You Like / Top Charts / New Songs / Radio, 5,000-track playlist pagination, Recent Plays, Hi-Res/FLAC Cookie unlock with graceful quality fallback |
| **Local & NAS** | Native MediaFoundation + WASAPI | Local folders, SMB shares (`\\nas\share`), WebDAV, and Subsonic / Navidrome native library scanning & lossless playback |
| **Bilibili Audio** | Native MediaFoundation + WASAPI | DASH audio-only streaming (no video), Music recommendations, Watch History sync, Watch Later, multi-part series, CDN mirror preference, FLAC & Sleep Timer |
| **Spotify** | Pure-Rust Pathfinder/spclient + Lightweight Widevine Engine | Zero-SPA background audio engine with Home recommendations, Recently Played, full Playlist/Album/Artist details, synced lyrics & playback control |
| **External SMTC** | Windows System Media Transport | Non-intrusive bridge for Spotify, browsers, or any player with full lyrics & visualizer |

> [!NOTE]
> **Backend Recommendations & Experimental Notice**:
> - **Apple Music Web (Not Recommended)**: Despite upgrading to a silent zero-render background engine with stale Edge profile lock self-healing, web playback is capped at **AAC 256kbps** and relies on local Edge browser processes. **We strongly recommend using the Apple Music Native lossless backend first.**
> - **Experimental / Beta Features**: **Multi-Source Library Upload / Virtual Playlists** remains an **Experimental / Testing feature** and may exhibit bugs, rate limiting, or synchronization quirks (feedback via GitHub Issues is welcome). The **Spotify** backend now uses the pure-Rust Pathfinder/spclient catalog + lightweight Widevine audio engine with guest browsing and full account sync.

### Native Multi-Language Support (Zero-Restart Live Switch)

- Ships with **5 full UI languages**: **简体中文**, **繁體中文**, **English**, **日本語**, and **한국어**, plus **Auto** (detects Windows UI locale via `GetUserDefaultUILanguage`).
- Switching under **Settings → Language** takes effect on the very next frame without restarting, also localizing Apple Music editorial catalog requests while keeping song titles, artist names, album names, and lyrics completely untouched.

### Native Direct2D / DirectComposition UI & iPadOS 26 Liquid Glass

- **Rebuilt iPadOS 26 Optical Liquid Glass (On by Default)**: Powered by `R16G16B16A16_FLOAT` C2 quintic SDF lens displacement, a single half-resolution pre-blurred backdrop snapshot per frame, crisp vertical top/bottom specular rims, and elastic hover/press spring dynamics — crystal-clear and seam-free at 100%–200% HiDPI.
- **100% Bundled OFL Inter Variable Typography**: Loaded in-memory via DirectWrite for all Latin UI text and numerals (`tnum=1 / zero=0` tabular unslashed `0` for timestamps & meters), with seamless native CJK/Emoji fallback.
- **Flat Dark iPadOS Settings & SWR Page Cache**: Settings uses an authentic inset-grouped matte dark iPadOS layout with Apple green toggles, flat segmented controls, and zero Liquid Glass overhead; built-in Stale-While-Revalidate page caching (toggleable in Settings) and parallel API fetches make tab switching instant.
- **Frameless Window & Viewport-Adaptive Motion Art**: Adjustable `0..28 px` corner radius, viewport-gated animated covers on Home & Detail pages, unified `•••` context menus, and complete Artist profiles.

### Subpixel Word-Level Lyrics & Revamped Controls

- Supports **TTML / YRC / LRC** with `DWRITE_RENDERING_MODE_NATURAL_SYMMETRIC` subpixel motion, distinct **CJK per-character** and **Latin per-word** sweep physics, emphasis glow/scale, toggleable end-hold glow, and an end-of-playlist scroll-back latch.
- **Seamless Flowing Aurora & Minimal Chrome**: Rebuilt seamless *Flow* / *Soft Focus* artwork backgrounds with zero tile corners, borderless transport & `•••` buttons, a compact 3-icon bottom-right capsule (**Translate / Lyrics / Up Next**), and an interactive right-column Up Next queue.
- **Upgraded Left `•••` Lyrics Menu**: Consolidates an inline lyrics offset stepper (`- / 0.0s / +`), **Enlarged Left Column**, **Center-Axis Lyrics Alignment**, source switching, Flow/Soft Focus style, **Lyrics Immersive Mode** toggle, and local `.lrc`/`.ttml` import.

### Real-Time WASAPI Visualizer & Adaptive High-Refresh Pacing

- **5 Visualizer Modes**: **Audio Inspector** (live cutoff frequency, MDCT hole ratio, bit-depth verdict, 0–48 kHz spectrogram waterfall & 5-band multicolor/mono soundstage), **Rhythm Ring** (multi-band onset beat lock), **Reactor Core**, **Retro XP**, and **Aurora Ribbon**.
- **Per-Page Display-Adaptive FPS**: Independently configure Visualizer and Lyrics refresh targets (`60`, `72`, `Adaptive [60/72]` for 144 Hz / 240 Hz monitors, `VSync`, or `Custom 30–360 Hz`).
- **Low Footprint**: Event-driven idle hibernation keeps background CPU/GPU near zero with a compact native memory footprint.

---

## Quick Start

### Step 1: Prerequisites for Apple Music Native Mode

When using the default **Apple Music Native** backend (powered by the official Microsoft Store Apple Music local playback service):

1. Install the official **Apple Music** app from the **Microsoft Store**.
2. Open the official app and sign in with an **Apple ID** that has an active subscription.
3. **Play any song once** in the official app and confirm audio plays normally (this initializes FairPlay / ADI device credentials).
4. Once confirmed, you can close or minimize the official app and use **AM Light** for everyday listening.

> [!TIP]
> **Prefer not to install the Store Apple Music app?**  
> Launch AM Light directly and go to **Settings → Playback Backend & Music Source** to switch to **NetEase Cloud**, **QQ Music**, **Local & NAS**, **Bilibili Audio**, **Spotify**, **External SMTC**, or the fallback **Apple Music Web (Not Recommended — AAC 256kbps cap & Edge process dependency; prefer Native Lossless)** backend.

### Fixing Official Apple Music 0:00 Stall / Instant Track Skip (DRM)

If third-party iOS signing tools (e.g., Sideloadly) or broken folder ACLs cause official Apple Music to **skip tracks immediately or stall at `0:00` with no sound**:

- **Option 1 (Built-in Tool)**: Go to **Settings → Playback Diagnostics & DRM Repair** for a non-elevated health check, then click **1-Click Repair** (automatically backs up existing files/ACLs/registry entries, restores `%ProgramData%\Apple Computer` write permissions, and clears third-party DRM redirections).
- **Option 2 (Standalone Repair Repo)**: See the dedicated open-source troubleshooting project:  
  https://github.com/N20xDuli/apple-music-windows-drm-fix

### Step 2: Download & Install

1. Download the latest Windows x64 installer (e.g., `AM-Light-Setup-v0.4.0-x64.exe`) from [**GitHub Releases**](https://github.com/N20xDuli/AM-Light/releases).
   - Silent install: `AM-Light-Setup-v0.4.0-x64.exe --silent [--dir="C:\Path\To\AM-Light"]`
   - Uninstall via Windows **Installed Apps** or `Uninstall-AM-Light.exe` inside the install folder.
2. Launch AM Light and configure your preferred playback backend and UI language under **Settings**.

### Step 3: Cloud Library & Playlist Sync (Optional)

- **Apple Music**: Sign in at https://music.apple.com, copy your `media-user-token` (or full Cookie string) from browser DevTools, then click **Paste & Save** and **Verify** in **Settings → Apple Music Account & Region** (or click **Sync Web Token** after signing in via the Apple Music Web backend, though the Native backend is recommended).
- **NetEase Cloud**: Click **QR Login** under **Settings → NetEase Account & Quality** and scan with the mobile app to sync playlists, Daily Picks, and VIP audio quality.
- **QQ Music**: Sign in via **QQ / WeChat QR Code** or paste your full browser request `Cookie` header (`uin` + `qm_keyst`) under **Settings → QQ Music Account & Quality**.
- **Privacy**: All credentials, tokens, and local caches are stored **strictly on your local machine**. Neither this repository nor any release binary contains personal sessions or tokens.

---

## Requirements

- **OS**: Windows 10 / Windows 11 (x64)
- **Graphics**: Direct3D 11 / Direct2D capable GPU (automatic WARP fallback if unavailable)
- **Optional**: Official Microsoft Store **Apple Music** app (only required for the *Apple Music Native* backend)

---

## Building from Source

Requires the Rust toolchain (`x86_64-pc-windows-gnu` or MSVC). On GNU toolchains, ensure MinGW-w64 (`windres`) is available in `PATH`.

```powershell
# Run all unit tests (Release, single-threaded for shared playback clock tests)
cargo test --release --bin AM-Light -- --test-threads=1

# Build main executable (Release)
cargo build --release --bin AM-Light

# Build Windows installer (outputs to dist\AM-Light-Setup-v0.4.0-x64.exe)
$env:AM_LIGHT_BIN_PATH = "target\release\AM-Light.exe"
cargo build --release --manifest-path installer\Cargo.toml
```

---

## Community & Feedback

- **QQ Group**: `1124966703`
- **Bug Reports & Feature Requests**: [GitHub Issues](https://github.com/N20xDuli/AM-Light/issues)

---

## Acknowledgements

- Lyric parsing, timeline calibration, word-level motion physics, and the dual-pass blurred aurora lyrics presentation draw inspiration from **LyricsBlossom** and the technical notes shared by its author — sincere thanks for their work.
- Built-in **WASAPI Exclusive output (Windows SRC bypass)** and lossless quality-lock support for the Apple Music Native backend are integrated from the MIT-licensed project [AntiOblivionis/AMExclusive](https://github.com/AntiOblivionis/AMExclusive) (alongside its upstream dependencies [MinHook](https://github.com/TsudaKageyu/minhook) and [rigtorp/SPSCQueue](https://github.com/rigtorp/SPSCQueue)) — sincere thanks to its author and contributors.
- Built-in Apple Music Windows DRM diagnostics and repair flow are integrated from [N20xDuli/apple-music-windows-drm-fix](https://github.com/N20xDuli/apple-music-windows-drm-fix).
- NetEase Cloud Music recommendations and listening-history endpoint flows reference the MIT-licensed projects [CirrusMusic](https://github.com/Guang233/CirrusMusic) and [NeteaseCloudMusicApiEnhanced/api-enhanced](https://github.com/NeteaseCloudMusicApiEnhanced/api-enhanced).
- Bilibili audio recommendations, watch-history, and CDN selection patterns reference the MIT-licensed project [BBPlayer](https://github.com/bbplayer-app/bbplayer).
- Bundled UI Latin & numeral typography uses **Inter** under the [SIL Open Font License 1.1](assets/fonts/OFL.txt).
- Full third-party license notices are provided in [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md).

---

## License

Released under the **MIT License**. See [LICENSE](LICENSE) for details.
