<div align="center">

<img src="icons/128x128.png" alt="AM Light Logo" width="88" height="88" />

# AM Light

Native Windows multi-backend desktop music player built with Rust, Direct2D, and DirectComposition.

<p>
  <a href="https://github.com/N20xDuli/AM-Light/releases">
    <img src="https://img.shields.io/github/v/release/N20xDuli/AM-Light?style=flat-square&color=FA233B&label=Release" alt="Latest Release" />
  </a>
  <img src="https://img.shields.io/badge/Platform-Windows%2010%20%2F%2011%20x64-0078D4?style=flat-square" alt="Windows 10/11 x64" />
  <img src="https://img.shields.io/badge/Engine-Rust%20%2B%20Direct2D%20%2F%20DComp-18181B?style=flat-square" alt="Rust Direct2D" />
  <img src="https://img.shields.io/badge/i18n-%E7%AE%80%E4%BD%93%20%7C%20%E7%B9%81%E9%AB%94%20%7C%20EN%20%7C%20%E6%97%A5%E6%9C%AC%E8%AA%9E%20%7C%20%ED%95%9C%EA%B5%AD%EC%96%B4-6366F1?style=flat-square" alt="5 UI Languages" />
  <img src="https://img.shields.io/badge/QQ%20Group-1124966703-12B7F5?style=flat-square" alt="QQ Group 1124966703" />
  <a href="https://afdian.com/a/amlight">
    <img src="https://img.shields.io/badge/Afdian-amlight-946CE6?style=flat-square" alt="Support on Afdian" />
  </a>
  <a href="LICENSE">
    <img src="https://img.shields.io/badge/License-MIT-22C55E?style=flat-square" alt="MIT License" />
  </a>
</p>

<p>
  <a href="README.md">简体中文</a> · <strong>English</strong>
</p>

<img src="docs/screenshots/home.png" alt="AM Light Home Preview" width="94%" />

</div>

> [!WARNING]
> **Stability and disclaimer notice**
> - This project is experimental and may have UI, compatibility, or playback sync defects.
> - One developer maintains this project. Updates may stop, and the repository may be archived or removed without notice.
> - Use this software for learning and research at your own risk. The author and contributors assume no liability for system issues, account risks, or data loss.

## Visual preview

<table>
  <tr>
    <td align="center" width="50%">
      <img src="docs/screenshots/lyrics.png" alt="Word-synced lyrics and aurora background" width="100%" />
      <br />
      <sub><b>Word-synced lyrics.</b> Artwork aurora mesh, GPU blur, and Immersive Mode.</sub>
    </td>
    <td align="center" width="50%">
      <img src="docs/screenshots/visualizer.png" alt="WASAPI audio inspector and visualizer" width="100%" />
      <br />
      <sub><b>WASAPI audio visualizer.</b> 0 to 48 kHz spectrogram waterfall, FFT curve, and soundstage.</sub>
    </td>
  </tr>
  <tr>
    <td align="center" width="50%">
      <img src="docs/screenshots/home.png" alt="Native Direct2D home window" width="100%" />
      <br />
      <sub><b>Native Direct2D home view.</b> Viewport-gated motion art, floating MiniPlayer, and spring sidebar.</sub>
    </td>
    <td align="center" width="50%">
      <img src="docs/screenshots/settings-en.png" alt="Multi-backend and multi-language settings" width="100%" />
      <br />
      <sub><b>Multi-backend settings.</b> 9 playback backends, 5 UI languages, and built-in DRM diagnostics.</sub>
    </td>
  </tr>
</table>

## What's new in v0.4.1

For full release history from earlier versions, see [GitHub Releases](https://github.com/N20xDuli/AM-Light/releases).

### New features
- Add the native KuGou Music backend with QR and cookie login, daily recommendations, VIP stream fallback, and KRC word-synced lyrics.
- Add the plugin system and Plugin Center with QuickJS extensions, `.amtheme.json` theme packs, `.amlyrics.json` lyrics presets, `.amviz` GPU shaders, custom lyrics stages (native Direct2D canvas and on-demand WebView2), a 60 Hz WebSocket companion gateway, and AutoEQ and CLAP DSP.
- Move Settings into a standalone frameless window with startup prewarm, hide-on-close reuse, open fade-in, category transitions, and inertial scrolling.
- Add a floating Liquid Glass popover on the lyrics translate button with translation toggle, pronunciation toggle, and a direct link to Lyrics settings.
- Add an optional lyrics audio quality badge (disabled by default on both fresh installs and upgrades) with codec, spec, and bitrate switches, icon styles, gold or monochrome Hi-Res icons, and optional border and translucent fill controls.
- Add per-language custom lyrics fonts, detail-page sorting, and floating cascading submenus.

### Fixes and changes
- Fix Windows 11 rounded corners and white open-frame flashes on the standalone Settings window by using DirectComposition squircle masking.
- Match wide-mode lyrics top-left, top-right, and bottom-right controls to the flat narrow-mode icon style by removing extra glass borders and fills.
- Refactor word float and scale rendering to zero-clip `DrawGlyphRun`, remove vertical banding in the frosted sidebar with FP16 dithering, and fix undersized covers on near-square lyrics windows without lyrics.
- Unify Liquid Glass directional specular rims and popover open timing across menus, and fix local search, comments performance, tray registration, and DIB-compatible ICO icons.

## Playback backends

Switch between 9 playback backends in **Settings** under **Sources & Accounts**. Home, search, and library views adapt to the active backend, and playlist transfer matches tracks across platforms.

| Backend | Playback pipeline | Key capabilities |
| :--- | :--- | :--- |
| **Apple Music Native** | Microsoft Store `AMPLibraryAgent` | Hi-Res Lossless and ALAC, built-in WASAPI Exclusive output (SRC bypass), one-click DRM repair, library sync |
| **Apple Music Web (not recommended)** | Silent Edge engine and MusicKit JS | Capped at AAC 256 kbps and requires local Edge. Use Apple Music Native instead. |
| **NetEase Cloud** | MediaFoundation + WASAPI | QR and cookie login, Daily Recs, Play History, Heartbeat Mode, Listen Together, YRC lyrics, comments |
| **QQ Music** | MediaFoundation + WASAPI | QQ and WeChat QR login, cookie login, Daily 30, charts, recent plays, Hi-Res Lossless, comments |
| **KuGou Music** | MediaFoundation + WASAPI | QR and cookie login, daily recommendations, VIP stream fallback, KRC word lyrics, comments |
| **Local & NAS** | MediaFoundation + WASAPI | Local folders, SMB shares, WebDAV, Subsonic, and Navidrome with built-in OGG Vorbis, Opus, and FLAC decoding |
| **Bilibili Audio** | MediaFoundation + WASAPI | DASH audio-only streams, video playback with danmaku, Favorites, Subscribed Collections, watch history, sleep timer |
| **Spotify** | Rust Pathfinder, spclient, and Widevine | Home recommendations, recent plays, playlist and album views, synced lyrics, playback control |
| **External SMTC** | Windows SMTC | Reads external player sessions for lyrics and visualizer views |

> [!NOTE]
> Multi-source Apple Music library upload, virtual playlists, and the plugin system are experimental and may hit rate limits or sync errors.

## Core capabilities

- **Direct2D and DirectComposition UI.** Supports Liquid Glass, Frosted Glass, and Solid styles, Dark, Light, and 4-role custom themes, 0 to 28 px window corner radius, custom image and video backgrounds, and responsive wide and narrow layouts.
- **Word-synced and desktop lyrics.** Parses TTML, YRC, KRC, and LRC lyrics with per-language custom fonts, subpixel word float, emphasis glow, and draggable click-through desktop lyrics.
- **WASAPI real-time visualizer.** Includes Audio Inspector (0 to 48 kHz spectrogram waterfall and soundstage), Rhythm Ring, Reactor Core, Retro XP, Aurora Ribbon, and AudioLink modes with per-page FPS limits.
- **Plugin extensions.** Provides a DPAPI credential vault, Safe Mode, and Plugin Center UI. See the [Standalone HTML plugin guide](docs/plugin-dev-guide/index.html).
- **Five UI languages.** Includes Simplified Chinese, Traditional Chinese, English, Japanese, and Korean with system-locale detection and live switching without restart.

## Quick start

### 1. Prepare Apple Music Native (optional)

Follow these steps if you use the default **Apple Music Native** backend. Skip them if you use another backend.

1. Install the official **Apple Music** app from the Microsoft Store.
2. Open the official app and sign in with an Apple ID that has an active subscription.
3. Play any song once in the official app and confirm audio output to initialize FairPlay device credentials.
4. Close or minimize the official app and launch **AM Light**.

If official Apple Music skips tracks or stalls at `0:00` with no sound, open **Settings**, go to **Performance & Cache**, and run the built-in one-click DRM repair. You can also use [apple-music-windows-drm-fix](https://github.com/N20xDuli/apple-music-windows-drm-fix).

### 2. Download and install

1. Download `AM-Light-Setup-v0.4.1-x64.exe` from [GitHub Releases](https://github.com/N20xDuli/AM-Light/releases) and run it.
2. For a silent install, run:

```powershell
.\AM-Light-Setup-v0.4.1-x64.exe --silent --dir="C:\Path\To\AM-Light"
```

To uninstall, use Windows **Installed Apps** or run `Uninstall-AM-Light.exe` in the install folder.

### 3. Sync accounts (optional)

Open **Settings**, go to **Sources & Accounts**, and sign in with a QR code or paste your cookie or token. All credentials, tokens, and caches stay on your local machine.

## Requirements

- **Operating system.** Windows 10 or Windows 11 (x64).
- **Graphics.** Direct3D 11 and Direct2D GPU. Falls back to WARP when hardware acceleration is unavailable.
- **Optional.** Microsoft Store **Apple Music** app, required only for the Apple Music Native backend.

## Build from source

Install a Rust toolchain (`x86_64-pc-windows-gnu` or MSVC). On GNU toolchains, install MinGW-w64 and put `windres` in `PATH`.

```powershell
# Run library unit tests (single-threaded for shared playback clock tests)
cargo test --lib -- --test-threads=1

# Build the main executable (Release)
cargo build --release --bin AM-Light

# Build the Windows installer
$env:AM_LIGHT_BIN_PATH = "target\release\AM-Light.exe"
cargo build --release --manifest-path installer\Cargo.toml
```

## Community and feedback

- **QQ Group.** `1124966703`
- **Issues.** [GitHub Issues](https://github.com/N20xDuli/AM-Light/issues)

## Support

If you find AM Light useful, you can support development via [Afdian](https://afdian.com/a/amlight) or the QR codes below (please include a note).

<table>
  <tr>
    <td align="center" width="50%">
      <img src="docs/donate/wechat.jpg" alt="WeChat Pay QR code" width="240" />
      <br />
      <sub><b>WeChat Pay</b> (please include a note)</sub>
    </td>
    <td align="center" width="50%">
      <img src="docs/donate/alipay.jpg" alt="Alipay QR code" width="240" />
      <br />
      <sub><b>Alipay</b> (please include a note)</sub>
    </td>
  </tr>
</table>

## Credits and license

- Lyrics parsing, timeline calibration, word motion curves, and the dual-pass aurora lyrics presentation reference **LyricsBlossom** and its author's technical notes.
- Built-in WASAPI Exclusive output for Apple Music Native integrates [AntiOblivionis/AMExclusive](https://github.com/AntiOblivionis/AMExclusive), which uses [MinHook](https://github.com/TsudaKageyu/minhook) and [rigtorp/SPSCQueue](https://github.com/rigtorp/SPSCQueue).
- Apple Music Windows DRM diagnostics and repair integrate [N20xDuli/apple-music-windows-drm-fix](https://github.com/N20xDuli/apple-music-windows-drm-fix).
- NetEase Cloud recommendation and history endpoints reference [CirrusMusic](https://github.com/Guang233/CirrusMusic) and [NeteaseCloudMusicApiEnhanced/api-enhanced](https://github.com/NeteaseCloudMusicApiEnhanced/api-enhanced).
- Bilibili audio recommendations, watch history, and CDN selection reference [BBPlayer](https://github.com/bbplayer-app/bbplayer).
- Bundled Latin and numeral UI text uses **Inter** under the [SIL Open Font License 1.1](assets/fonts/OFL.txt).
- See [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md) for third-party licenses. Released under the [MIT License](LICENSE).
