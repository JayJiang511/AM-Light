<div align="center">

<img src="icons/128x128.png" alt="AM Light Logo" width="88" height="88" />

# AM Light

基于 Rust、Direct2D 与 DirectComposition 的 Windows 多后端桌面音乐播放器。

<p>
  <a href="https://github.com/N20xDuli/AM-Light/releases">
    <img src="https://img.shields.io/github/v/release/N20xDuli/AM-Light?style=flat-square&color=FA233B&label=Release" alt="Latest Release" />
  </a>
  <img src="https://img.shields.io/badge/Platform-Windows%2010%20%2F%2011%20x64-0078D4?style=flat-square" alt="Windows 10/11 x64" />
  <img src="https://img.shields.io/badge/Engine-Rust%20%2B%20Direct2D%20%2F%20DComp-18181B?style=flat-square" alt="Rust Direct2D" />
  <img src="https://img.shields.io/badge/i18n-%E7%AE%80%E4%BD%93%20%7C%20%E7%B9%81%E9%AB%94%20%7C%20EN%20%7C%20%E6%97%A5%E6%9C%AC%E8%AA%9E%20%7C%20%ED%95%9C%EA%B5%AD%EC%96%B4-6366F1?style=flat-square" alt="5 UI Languages" />
  <img src="https://img.shields.io/badge/QQ%20%E4%BA%A4%E6%B5%81%E7%BE%A4-1124966703-12B7F5?style=flat-square" alt="QQ 交流群 1124966703" />
  <a href="https://afdian.com/a/amlight">
    <img src="https://img.shields.io/badge/%E7%88%B1%E5%8F%91%E7%94%B5-amlight-946CE6?style=flat-square" alt="爱发电支持" />
  </a>
  <a href="LICENSE">
    <img src="https://img.shields.io/badge/License-MIT-22C55E?style=flat-square" alt="MIT License" />
  </a>
</p>

<p>
  <strong>简体中文</strong> · <a href="README_EN.md">English</a>
</p>

<img src="docs/screenshots/home.png" alt="AM Light 主页预览" width="94%" />

</div>

> [!WARNING]
> **稳定性与免责声明**
> - 本项目处于实验阶段，可能存在界面、兼容性或播放同步缺陷。
> - 本项目由个人维护，可能随时停止更新或下架，不承诺长期维护。
> - 本软件仅供学习与技术研究使用。作者与贡献者不对使用本项目造成的系统异常、账号风险或数据损失承担责任。

## 界面预览

<table>
  <tr>
    <td align="center" width="50%">
      <img src="docs/screenshots/lyrics.png" alt="逐字歌词与流光背景" width="100%" />
      <br />
      <sub><b>逐字歌词与流光背景</b>。封面取色极光、GPU 柔焦与沉浸模式。</sub>
    </td>
    <td align="center" width="50%">
      <img src="docs/screenshots/visualizer.png" alt="WASAPI 音频鉴真与可视化" width="100%" />
      <br />
      <sub><b>WASAPI 实时音频可视化</b>。0 到 48 kHz 声谱瀑布、FFT 频谱与声场散点。</sub>
    </td>
  </tr>
  <tr>
    <td align="center" width="50%">
      <img src="docs/screenshots/home.png" alt="Direct2D 主页" width="100%" />
      <br />
      <sub><b>原生 Direct2D 主页</b>。视口自适应动态封面、迷你播控与弹簧侧栏。</sub>
    </td>
    <td align="center" width="50%">
      <img src="docs/screenshots/settings-en.png" alt="多后端与多语言设置" width="100%" />
      <br />
      <sub><b>多后端与多语言设置</b>。9 个播放后端、5 种界面语言与内置 DRM 诊断。</sub>
    </td>
  </tr>
</table>

## v0.4.1 更新要点

历史版本的完整更新记录见 [GitHub Releases](https://github.com/N20xDuli/AM-Light/releases)。

### 新增内容
- 新增酷狗音乐原生后端，支持扫码与 Cookie 登录、每日推荐、VIP 音频流回退与 KRC 逐字歌词。
- 新增插件系统与插件中心，支持 QuickJS 扩展、`.amtheme.json` 主题包、`.amlyrics.json` 歌词预设、`.amviz` GPU 着色器、自定义歌词舞台（原生 Direct2D Canvas 与按需 WebView2）、60 Hz WebSocket 伴侣网关及 AutoEQ/CLAP DSP。
- 将设置拆分为独立无边框窗口，支持预热与隐藏复用、打开淡入过渡、分类切换过渡与惯性滚动。
- 新增歌词页右下角翻译浮窗，提供开关翻译、开关发音与前往设置三项快捷操作。
- 新增可选歌词音质标识（新安装与升级版本均默认关闭），支持编码、规格与码率开关、图标样式、金色或单色图标，以及可选边框与半透明填充。
- 新增按语言自定义歌词字体，以及详情页排序与浮层式级联子菜单。

### 修复与调整
- 修复独立设置窗口在 Windows 11 下的圆角裁切与打开白边闪烁。
- 统一歌词页宽模式与窄模式的顶栏和右下角控件，移除多余玻璃边框与填充。
- 重构逐字上浮缩放为无裁剪 `DrawGlyphRun`，消除侧栏毛玻璃竖条纹（FP16 与空间抖动），并修复窄窗或近方形窗口无歌词时封面过小的问题。
- 统一全局液态玻璃方向性高光与三点浮窗展开节奏，修复本地搜索、评论性能、托盘注册与 DIB 兼容 ICO 图标问题。

## 播放后端

在 **设置** 的 **音源与账号** 中切换以下 9 个播放后端。主页、搜索与曲库视图随当前后端自动切换，并支持跨平台歌单匹配与复制。

| 播放后端 | 播放链路 | 主要能力 |
| :--- | :--- | :--- |
| **Apple Music 原生** | Microsoft Store 版 `AMPLibraryAgent` | Hi-Res 无损与 ALAC、内置 WASAPI 独占输出（绕过 SRC）、DRM 一键修复、个人资料库同步 |
| **Apple Music 网页版（不推荐）** | Edge 静默后台引擎 + MusicKit JS | 音质上限 AAC 256 kbps 且依赖本机 Edge 进程，优先使用 Apple Music 原生后端 |
| **网易云音乐** | MediaFoundation + WASAPI | 扫码与 Cookie 登录、每日推荐、听歌记录、心动模式、一起听、YRC 逐字歌词、歌曲评论 |
| **QQ 音乐** | MediaFoundation + WASAPI | QQ 与微信扫码登录、Cookie 登录、每日 30 首、排行榜、最近播放、Hi-Res 无损、歌曲评论 |
| **酷狗音乐** | MediaFoundation + WASAPI | 扫码与 Cookie 登录、每日推荐、VIP 流回退、KRC 逐字歌词、歌曲评论 |
| **本地与 NAS** | MediaFoundation + WASAPI | 本机目录、SMB、WebDAV、Subsonic 与 Navidrome，内置 OGG Vorbis、Opus 与 FLAC 解码 |
| **B 站音频** | MediaFoundation + WASAPI | DASH 纯音频流、视频播放与弹幕、收藏夹、订阅的合集、观看历史与定时关闭 |
| **Spotify** | Rust Pathfinder/spclient + Widevine | 主页推荐、最近播放、歌单与专辑详情、实时歌词与播控 |
| **外置 SMTC** | Windows SMTC | 接管外部播放器状态，复用歌词与可视化界面 |

> [!NOTE]
> 「多源上传至 Apple Music 资料库 / 虚拟歌单」与插件系统处于实验阶段，可能存在限流或状态不同步。

## 核心能力

- **Direct2D 与 DirectComposition 界面**：支持液态玻璃、毛玻璃与 Solid 三种表面材质、深浅色与自定义 4 角色主题配色、0 到 28 px 窗口圆角、自定义图片与视频背景，以及宽窄窗口自适应布局。
- **逐字歌词与桌面歌词**：支持 TTML、YRC、KRC 与 LRC 解析、按语言配置字体、亚像素逐字上浮与强调光效，以及可拖动穿透锁定的桌面悬浮歌词。
- **WASAPI 实时可视化**：内置音质鉴真（0 到 48 kHz 声谱瀑布与声场散点）、律动圆环、反应堆芯、XP 复古、流光丝绸与 AudioLink 模式，支持按页面配置帧率上限。
- **插件扩展**：提供 DPAPI 凭据存储、安全模式与独立插件中心。详见 [插件开发文档](docs/plugin-dev-guide/index.html)。
- **多语言界面**：内置简体中文、繁體中文、English、日本語与 한국어，支持跟随系统并免重启切换。

## 快速上手

### 1. 准备 Apple Music 原生后端（可选）

如果使用默认的 **Apple Music 原生** 后端，请按以下步骤初始化授权。使用其他后端时可跳过此步骤。

1. 从 Microsoft Store 安装官方 **Apple Music**。
2. 打开官方应用并登录拥有有效订阅的 Apple ID。
3. 在官方应用中播放任意一首歌曲并确认正常出声，以完成 FairPlay 设备授权。
4. 关闭或最小化官方应用，启动 **AM Light**。

如果官方应用出现点歌秒切或卡在 `0:00` 且无声音，打开 **设置** 的 **性能与缓存**，在 **诊断与修复** 中执行一键 DRM 修复，或参考独立工具 [apple-music-windows-drm-fix](https://github.com/N20xDuli/apple-music-windows-drm-fix)。

### 2. 下载与安装

1. 从 [GitHub Releases](https://github.com/N20xDuli/AM-Light/releases) 下载 `AM-Light-Setup-v0.4.1-x64.exe` 并运行。
2. 如需静默安装，运行以下命令：

```powershell
.\AM-Light-Setup-v0.4.1-x64.exe --silent --dir="C:\Path\To\AM-Light"
```

卸载时可通过 Windows **已安装的应用** 或安装目录下的 `Uninstall-AM-Light.exe` 移除程序。

### 3. 同步账号（可选）

打开 **设置** 的 **音源与账号**，按当前后端选择扫码登录或粘贴 Cookie 或 Token。所有账号凭据、Token 与缓存均仅保存在本机用户目录。

## 环境要求

- **操作系统**：Windows 10 或 Windows 11（64 位 x64）
- **图形接口**：支持 Direct3D 11 与 Direct2D 硬件加速（无硬件加速时自动回退 WARP）
- **可选依赖**：使用 Apple Music 原生后端时需安装 Microsoft Store 版 Apple Music

## 从源码构建

需要 Rust 工具链（`x86_64-pc-windows-gnu` 或 MSVC）。使用 GNU 工具链时请安装 MinGW-w64 并确保 `windres` 位于 `PATH` 中。

```powershell
# 运行单元测试（单线程避免共享播放时钟竞争）
cargo test --lib -- --test-threads=1

# 构建主程序（Release）
cargo build --release --bin AM-Light

# 打包 Windows 安装程序
$env:AM_LIGHT_BIN_PATH = "target\release\AM-Light.exe"
cargo build --release --manifest-path installer\Cargo.toml
```

## 交流与反馈

- **QQ 交流群**：`1124966703`
- **问题反馈**：[GitHub Issues](https://github.com/N20xDuli/AM-Light/issues)

## 支持与赞赏

如果觉得不错，可以通过 [爱发电](https://afdian.com/a/amlight) 或下方收款码支持我（请记得备注）。

<table>
  <tr>
    <td align="center" width="50%">
      <img src="docs/donate/wechat.jpg" alt="微信支付收款码" width="240" />
      <br />
      <sub><b>微信支付</b>（请记得备注）</sub>
    </td>
    <td align="center" width="50%">
      <img src="docs/donate/alipay.jpg" alt="支付宝收款码" width="240" />
      <br />
      <sub><b>支付宝</b>（请记得备注）</sub>
    </td>
  </tr>
</table>

## 致谢与许可

- 歌词解析、时间轴校准、逐字动效曲线与双通道模糊流光界面参考了 **LyricsBlossom** 的实现与技术资料。
- Apple Music 原生 WASAPI 独占输出集成自 [AntiOblivionis/AMExclusive](https://github.com/AntiOblivionis/AMExclusive)（依赖 [MinHook](https://github.com/TsudaKageyu/minhook) 与 [rigtorp/SPSCQueue](https://github.com/rigtorp/SPSCQueue)）。
- Apple Music Windows DRM 诊断与修复集成自 [N20xDuli/apple-music-windows-drm-fix](https://github.com/N20xDuli/apple-music-windows-drm-fix)。
- 网易云音乐接口设计参考了 [CirrusMusic](https://github.com/Guang233/CirrusMusic) 与 [NeteaseCloudMusicApiEnhanced/api-enhanced](https://github.com/NeteaseCloudMusicApiEnhanced/api-enhanced)。
- B 站音频接口与 CDN 优选参考了 [BBPlayer](https://github.com/bbplayer-app/bbplayer)。
- 内置拉丁与数字字体采用 **Inter**（[SIL Open Font License 1.1](assets/fonts/OFL.txt)）。
- 完整第三方开源许可见 [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md)。本项目基于 [MIT License](LICENSE) 开源。
