<div align="center">

<img src="icons/128x128.png" alt="AM Light Logo" width="88" height="88" />

# AM Light

**原生 Rust + Direct2D / DirectComposition 打造的轻量级多平台桌面音乐播放器**  
亚像素逐字歌词 · 实时 WASAPI 音频鉴真可视化 · 八大播放后端 · 视口动态封面 · 五国界面语言

<p>
  <a href="https://github.com/N20xDuli/AM-Light/releases">
    <img src="https://img.shields.io/github/v/release/N20xDuli/AM-Light?style=flat-square&color=FA233B&label=Release" alt="Latest Release" />
  </a>
  <img src="https://img.shields.io/badge/Platform-Windows%2010%20%2F%2011%20x64-0078D4?style=flat-square" alt="Windows 10/11 x64" />
  <img src="https://img.shields.io/badge/Engine-Rust%20%2B%20Direct2D%20%2F%20DComp-18181B?style=flat-square" alt="Rust Direct2D" />
  <img src="https://img.shields.io/badge/i18n-%E7%AE%80%E4%BD%93%20%7C%20%E7%B9%81%E9%AB%94%20%7C%20EN%20%7C%20%E6%97%A5%E6%9C%AC%E8%AA%9E%20%7C%20%ED%95%9C%EA%B5%AD%EC%96%B4-6366F1?style=flat-square" alt="5 UI Languages" />
  <img src="https://img.shields.io/badge/QQ%20%E4%BA%A4%E6%B5%81%E7%BE%A4-1124966703-12B7F5?style=flat-square" alt="QQ 交流群 1124966703" />
  <a href="LICENSE">
    <img src="https://img.shields.io/badge/License-MIT-22C55E?style=flat-square" alt="MIT License" />
  </a>
</p>

<p>
  <strong>简体中文</strong> · <a href="README_EN.md">English</a>
</p>

<br />

<img src="docs/screenshots/home.png" alt="AM Light 主页预览" width="96%" />

</div>

> [!WARNING]
> **重要免责与稳定性声明（使用前请仔细阅读）**
> - 本项目当前处于 **不稳定版本（Unstable / Experimental）**，可能存在各类界面、兼容性或播放同步问题（Bug）。
> - 本项目由个人维护，**随时有可能停止更新（断更）或直接删除、下架消失**，不承诺长期维护、功能可用性或问题响应。
> - 本软件及内置工具仅供个人学习与技术研究使用，**作者及贡献者不对因下载、安装或使用本项目所造成的任何直接、间接后果（包括但不限于系统异常、账号风险或数据损失）承担任何责任**。使用即代表您已了解并自行承担全部风险。

---

## 界面预览

<table>
  <tr>
    <td align="center" width="50%">
      <img src="docs/screenshots/lyrics.png" alt="流光亚像素逐字歌词" width="100%" />
      <br />
      <sub><b>流光背景与亚像素逐字歌词</b> · 封面取色极光网格、GPU 景深柔焦、强调光效与沉浸模式</sub>
    </td>
    <td align="center" width="50%">
      <img src="docs/screenshots/visualizer.png" alt="WASAPI 音频鉴真与可视化" width="100%" />
      <br />
      <sub><b>WASAPI 实时音频鉴真与可视化</b> · 0–48 kHz 声谱瀑布、FFT 频谱、五频段声场散点与示波</sub>
    </td>
  </tr>
  <tr>
    <td align="center" width="50%">
      <img src="docs/screenshots/home.png" alt="原生 Direct2D 主页" width="100%" />
      <br />
      <sub><b>原生 Direct2D 暗色磨砂主页</b> · 视口自适应动态封面、悬浮迷你播放器与弹簧侧栏</sub>
    </td>
    <td align="center" width="50%">
      <img src="docs/screenshots/settings-en.png" alt="多播放后端与多语言设置（English 界面）" width="100%" />
      <br />
      <sub><b>多播放后端 & 多语言设置（English 示例）</b> · 八大音源热切换、五国语言即时生效与内置 DRM 诊断</sub>
    </td>
  </tr>
</table>

---

## 核心特性

### v0.4.0 三种表面材质与自定义主题、桌面歌词、自定义音源与 B 站改版

#### 新增内容
- 新增桌面悬浮歌词，支持自由拖动、穿透锁定、逐字上浮发光、多声部与置顶任务栏上方
- 支持液态玻璃、毛玻璃与 Solid 三种表面材质，毛玻璃支持不透明度与精细度调节
- 新增毛玻璃单层描边开关，支持深色与浅色模式下分别切换深浅描边
- 新增自定义主题配色与纯色渐变背景，支持分别配置强调色、背景、表面与文字色
- 新增自定义音源支持（`.js` 沙盒在线或本地导入）与歌曲下载管理
- 新增多平台歌曲评论弹窗（支持网易云音乐、QQ 音乐与酷狗）
- 新增设置页二级分类导航、胶囊分段控件与三步登录指引
- 支持 B 站视频播放、弹幕、评论、搜索翻页及「百万录音棚」内容
- 新增歌单手动刷新与清理缓存（内置 3 秒防风控间隔，#10）
- 支持双击「所有播放列表」或「所有收藏夹」进入 Cover Flow 视图
- 新增页面右侧进度条、资料库 A–Z 首字母索引与专辑/艺人简介滚动淡出

#### Bug 修复
- 修复部分本地 OGG 音频无法播放或闪退问题（内置 Vorbis/Opus/FLAC 解码，#9）
- 修复含 `#` 字符或中文路径的本地音频加载异常
- 修复视频背景不显示、歌词底部边缘断层及低配设备卡顿后歌词抽搐不同步问题
- 修复老旧设备与 Windows 10/7 下托盘图标和全局快捷键注册失败问题
- 修复部分旧显卡进入 AudioLink 闪退及偶尔掉帧增多的问题
- 修复打开专辑时曲目列表封面已显示后再次闪黑的问题
- 修复打开/关闭专辑动画期间侧边栏光影反射立即消失的问题
- 修复 Cover Flow 倒影显示异常、B 站电台封面错配及专辑悬停播放按钮消失不即时的问题

#### 其他改动
- 调整 B 站主页结构与「新发现」分类（按 HiRes录音室、专注音频与白噪音、ASMR助眠、博客杂谈、听书排列）
- 调整 B 站侧栏资料库为历史记录、我的关注、动态与助眠精选，并将播放列表改为收藏夹
- 新增 B 站独立可折叠「订阅的合集」分组，单集视频不再归类为合集（至少 2 集）
- 调整网易云「心动模式」按钮至右上顶栏「一起听」左侧
- 调整迷你模式播放栏为悬浮胶囊样式，集成环形进度与实时歌词
- 调整本地音乐排序、批量操作与液态玻璃控件样式，统一 Hi-Res 图标为普通单色标
- 调整毛玻璃为无阴影、统一悬停与低锯齿模糊，并将专辑展开背景置于内容最底层
- 调整自定义图片与视频背景覆盖至侧栏下方，对齐顶栏与侧栏底部同心圆角
- 调整歌单详情页播放按钮居中、刷新无弹窗动画反馈，并将跨平台复制与导出 JSON 收入更多菜单
- 移除 Cover Flow 彩蛋通知，改为覆盖主窗口并自适应侧栏展开状态

### v0.3.1 浅色模式与毛玻璃侧栏、可视化升级、WASAPI 独占输出、性能与体积优化

#### 新增内容
- 新增浅色模式，支持深色、浅色与跟随系统切换
- 新增毛玻璃侧边栏，支持实时映照右侧页面光影
- 新增设置页概览卡片、顶部胶囊导航与分组折叠
- 新增全界面连续曲率圆角并更新应用图标
- 新增 Apple Music 原生 WASAPI 独占输出（绕过 SRC，支持播控与歌词菜单开关）
- 新增独立系统全局播放/暂停/切歌快捷键（默认关闭）
- 新增可视化 AudioLink 多模式、曲面舞台与内置节拍/KIAI 检测
- 新增歌词页与可视化页全屏模式，支持窗口最大化与最小化过渡动效
- 新增视觉渲染高/中/低三档切换（默认低档）及歌词强调效果独立开关
- 新增本地音乐分栏视图（歌曲/艺人/专辑/目录）、目录弹窗与原生后端配置引导

#### Bug 修复
- 修复 Apple Music 原生后端单曲循环点歌错播上一首及下一首无响应的问题（#4）
- 修复随机播放切换后无法即时生效的问题
- 修复本地音乐播放进度停在 `00:00` 及逐字歌词缺失或错位的问题
- 修复播放中点击暂停时进度条倒退的问题
- 修复播放歌曲时打开或关闭歌词页待播列表缺少动画的问题
- 修复设置页开关状态冲突导致的按钮抖动与高 CPU 占用问题
- 修复切换音乐源后侧边栏显示其他后端歌单的问题
- 修复可视化 AudioLink 模式下无法点击控件与拖动窗口的问题
- 修复最小化到托盘失效、歌词页空闲封面图标越界及滑块边距错位问题

#### 其他改动
- 优化液态玻璃、侧栏反射、音频重采样与曲库缓存，降低运行与空闲资源占用
- 优化 AudioLink 按需启停与后台加载，未进入可视化页时不占用后台资源
- 优化安装器压缩与内置资源体积，减小安装包大小
- 调整专辑与艺人详情页切换动画，按点击来源平滑衔接并消除过渡闪黑
- 调整浅色模式下液态玻璃阴影强度，并移除本地音乐页的「实时监听」字样
- 调整歌词动效与视觉渲染档位解耦，恢复平滑逐字律动与流光背景表现
- 标注开源致谢：在关于页与说明文档中补充 `AMExclusive` 项目致谢

### v0.3.0 多平台曲库重构、液态玻璃与自定义背景、本地封面歌词升级及播控修复

#### 新增内容
- 升级网易云、QQ 音乐、B 站音频与 Spotify 的主页、听歌记录、详情与歌词能力，新增 B 站 Hi-Res 无损专区
- 新增全音乐源侧边栏常驻「本地音乐」入口，支持启动自动识别歌词库、目录实时更新及内嵌/外置/GBK 歌词
- 升级本地歌曲封面与歌词匹配，支持专辑单图兜底、并发在线补全、滚动按需加载、QQ 音乐词源、在线歌词缓存与手动重新匹配（不修改用户音频文件与目录）
- 新增 QQ 音乐扫码登录（支持 QQ 扫码与微信扫码）与通用歌单 JSON 导出
- 重构液态玻璃效果并支持风格、折射与色散调节，统一侧栏按钮与各类浮窗样式
- 新增自定义背景引擎（支持纯色、静图、动图 GIF/WebP、静态/动态 SVG 与循环视频，可调模糊与压暗）
- 新增歌词字体与排版自定义（支持字号缩放、字重档位、斜体与导入 `.ttf`/`.otf`/`.ttc` 字体）
- 新增「繁体歌词自动隐藏翻译」开关（默认开启，支持单曲临时展开）与专辑/歌单封面回退动画

#### Bug 修复
- 修复高采样率输出下，网易云与 QQ 音乐低码率音源在 32k/64k 频段出现超声频谱镜像复制的问题
- 修复外置 SMTC 模式无法控制 QQ 音乐等外部播放器的问题
- 修复 QQ 音乐源播放一段时间后点击歌词跳转出现音画不同步的问题
- 修复拖动进度条或点击上一首/下一首时偶发无声的问题
- 修复暂停并恢复播放后，进度条与歌词出现延时或偏快的问题
- 修复设置 QQ 音乐 Cookie 后部分直链曲目仍提示无版权的问题，并细化失败原因提示
- 修复艺人主页过渡动画回弹、封面展开背景受侧栏遮挡、液态玻璃浮窗黑色底色及关闭回弹位置偏移问题

#### 其他改动
- 优化万级曲库滚动、专辑切页、本地冷扫描与快滚封面加载，优化界面无响应诊断时机减少启动误报
- 优化歌词页流光背景渲染精度并加入抖动处理，改善暗部渐变色彩断层（支持在设置中切换轻量兼容模式）
- 标注已知性能问题：本版本的歌词流光背景与液态玻璃存在较大性能开销，持续渲染时 GPU 占用可能达到之前版本的两倍左右（实测单次高精度流光烘焙 GPU 耗时较 `v0.2.17` 上升约 `36%`，`1.01 ms → 1.37 ms`），将在后续版本重点优化；低功耗或核显设备可在设置中关闭液态玻璃或切换轻量兼容流光模式（流光烘焙 GPU 耗时 `0.92 ms`）
- 标注后续更新节奏：当前代码库正在进行工程化整理与模块拆分（核心单文件已接近 6 万行，维护成本较高），下一次版本更新可能需要较长时间

> **实验性 / 不推荐功能说明**：**「多源上传至 Apple Music 资料库 / 虚拟歌单」** 当前仍处于测试阶段（实验性），可能存在 Bug、限流或状态不同步；**「Spotify」** 后端已升级为纯 Rust Pathfinder/spclient 曲库 + 轻量 Widevine 音频引擎；**「Apple Music 网页版」** 因音质上限为 AAC 256kbps 且依赖本机 Edge 进程，标注为 **不推荐**，建议优先使用 **Apple Music 原生** 后端。欢迎提交 Issue 或加入 QQ 交流群 `1124966703` 反馈。

### 多播放后端与跨平台歌单复制

在 **「设置 -> 播放后端与音乐源」** 一键切换 **八大播放后端**，主页、新发现、电台、搜索与曲库视图自动适配对应平台；支持不同平台间歌单**逐首智能匹配与一键复制**。

| 播放后端 | 播放链路 | 核心能力 |
| :--- | :--- | :--- |
| **Apple Music 原生** | 本地微软商店版 `AMPLibraryAgent` | Hi-Res 无损 / ALAC 完整曲库、内置 WASAPI 独占输出（绕过 SRC，支持在底部播放栏与歌词页 `...` 菜单一键开关）、兼容 `1.1792+` 新版服务与自检诊断、内置 DRM 一键修复、个人资料库同步 |
| **Apple Music 网页版（不推荐）** | 本机 Edge 后台零渲染引擎 + MusicKit JS | ⚠️ **不推荐（优先建议 Apple Music 原生无损后端）**：已升级静默后台零渲染引擎、登录后自动隐藏与 Edge 配置锁残留自愈、自动同步 Token；但音质上限仅 AAC 256kbps 且依赖本机浏览器进程 |
| **网易云音乐** | MediaFoundation + WASAPI 原生直出 | 原生 Direct2D 扫码/Cookie 登录与 VIP 等级、每日推荐/私人雷达、**听歌记录 & 听歌排行**、**心动模式 & 无限私人 FM**、**一起听**、YRC 逐字歌词 |
| **QQ 音乐** | MediaFoundation + WASAPI 原生直出 | 每日 30 首 / 猜你喜欢 / 巅峰榜 / 新歌 / 电台浏览、5,000 首分页同步、最近播放、Hi-Res/无损 Cookie 解锁与平滑降级 |
| **本地与 NAS** | MediaFoundation + WASAPI 原生直出 | 本机硬盘目录、SMB 共享（`\\nas\share`）、WebDAV 与 Subsonic / Navidrome 原生扫描与无损直出 |
| **B 站音频** | MediaFoundation + WASAPI 原生直出 | 仅拉取 DASH 纯音频流、音乐区推荐 / 观看历史同步 / 稍后再看 / 多 P 合集 / CDN 优选与定时关闭，支持无损 FLAC |
| **Spotify** | 纯 Rust Pathfinder/spclient + 轻量 Widevine 引擎 | 无需重型网页 SPA，支持主页推荐、最近播放、歌单/专辑/艺人详情、实时歌词与完整播控 |
| **外置 SMTC 接管** | Windows SMTC 系统媒体会话 | 零焦点抢占接管 Spotify / 浏览器 / 任意播放器，完整复用歌词与可视化 |

> [!NOTE]
> **后端建议与实验性功能提示**：
> - **Apple Music 网页版（不推荐）**：虽已升级无窗后台零渲染引擎与 Edge 配置锁残留自愈，但受限于网页版 **AAC 256kbps 音质上限** 及本机 Edge 进程依赖，**强烈建议优先使用「Apple Music 原生」无损后端**。
> - **实验性 / 测试功能**：**「多源上传至 Apple Music 资料库 / 虚拟歌单」** 当前仍为 **测试 / 实验性功能（Experimental）**，可能存在 Bug、接口限流或状态不同步问题，欢迎提交 Issue 协助改进；**「Spotify」** 后端已升级为纯 Rust Pathfinder/spclient 曲库与轻量 Widevine 音频引擎，支持游客浏览与完整账号同步。

### 原生多语言界面（免重启即时生效）

- 内置 **简体中文**、**繁體中文**、**English**、**日本語**、**한국어** 五种界面语言，并支持 **Auto（自动跟随 Windows 系统区域）**。
- 在 **「设置 -> 界面语言」** 点击即可在下一帧立即切换全站 UI 文案，并自动同步 Apple Music 目录请求语言；同时严格保护曲名、艺人名、专辑名与歌词原文不被误改。

### 原生 Direct2D / DirectComposition UI & iPadOS 26 液态玻璃

- **重构 iPadOS 26 光学液态玻璃（默认开启）**：基于 `R16G16B16A16_FLOAT` 16-bit 浮点 C2 五次 SDF 透镜位移、每帧单次半分辨率预模糊快照、纯上下垂直镜面高光与悬停/按压弹性弹簧动效，在 100%–200% HiDPI 下通透无断层、高帧流畅。
- **全站内置 OFL Inter Variable 字体**：通过 DirectWrite 内存加载器 100% 覆盖西文与数字排版，时间轴与指标采用 `tnum=1 / zero=0` 等宽无斜线数字 `0`，中文与 Emoji 无缝回落系统字体。
- **纯黑扁平 iPadOS 风格设置页 & SWR 页面缓存加速**：设置页完全禁用液态玻璃以实现超低 GPU 占用，采用居中分组卡片、Apple 绿拨动开关与扁平分段控件；内置 SWR 内存缓存（支持开关与一键清空/刷新）与并行拉取，大幅消除切页“加载中”等待。
- **无边框可调圆角窗口 & 视口自适应动态封面**：支持 `0..28 px` 精细圆角调节；主页与详情页动态封面滚动入屏即时播放、离屏自动暂停释放解码器；统一 `•••` 上下文菜单与完整艺人详情页。

### 亚像素逐字/逐词歌词与全新交互

- 支持 **TTML / YRC / LRC** 多格式解析，采用 `DWRITE_RENDERING_MODE_NATURAL_SYMMETRIC` 亚像素排版平滑上浮，区分象形文字逐字与西文按词动效，支持强调词柔光放大、尾字停留渐亮与播完防回顶锁定。
- **无缝流光极光背景 & 精简控件**：重构“流光 / 柔焦”背景彻底消除边缘方角；移除播控与 `•••` 圆形边框，右下角精简为 **「翻译 / 歌词 / 播放列表」** 三图标胶囊，右侧支持交互式待播清单滚动切歌。
- **升级左侧 `•••` 歌词菜单**：集成行内歌词偏移微调器（`- / 0.0s / +`）、**左侧放大显示**、**歌词中轴居中**、词源切换、流光/柔焦切换、**歌词沉浸模式**开关与本地歌词导入。

### WASAPI 实时音频可视化与高刷低耗调度

- **五大可视化视图**：**音质鉴真**（实测频谱上限 / MDCT 空洞率 / 位深检测 + 0–48 kHz 声谱瀑布 + 五色/单色声场散点图）、**律动圆环**（多频段 Onset 节拍锁定）、**反应堆芯**、**XP 复古** 与 **流光丝绸**。
- **分页面自适应帧率调度**：可分别为可视化页与歌词页独立配置 `60`、`72`、`自适应 [60/72]`（自动识别 144Hz / 240Hz 等显示器切换最优整除帧率）、`垂直同步` 与 `自定义 (30..360 Hz)`。
- **低资源占用**：静默待机时自动回落至内核事件休眠，面向静态低内存与低 CPU/GPU 占用设计。

---

## 快速上手

### 第一步：准备播放后端（Apple Music 原生模式前置条件）

若使用默认的 **Apple Music 原生** 模式（通过微软商店版官方 Apple Music 本地播放服务实现无损流媒体播放），请先完成以下初始化：

1. 前往 **Microsoft Store** 安装官方 **Apple Music（Windows 版）**。
2. 打开原版 Apple Music 并登录拥有有效订阅的 **Apple ID**。
3. 在原版客户端中**任意播放一首歌曲**确认正常出声（用于完成首次 FairPlay / ADI 设备授权初始化）。
4. 确认可播放后即可关闭或最小化原版窗口，启动 **AM Light** 使用。

> [!TIP]
> **不想安装微软商店版 Apple Music？**  
> 您也可以直接启动 AM Light，前往 **「设置 -> 播放后端与音乐源」** 切换至 **网易云音乐**、**QQ 音乐**、**本地与 NAS**、**B 站音频**、**Spotify**、**外置 SMTC**，或备选的 **Apple Music 网页版（不推荐：音质上限 AAC 256kbps 且依赖本机 Edge 进程，建议优先使用原生无损后端）**。

### 若原版 Apple Music 无法播放 / 点歌秒切

如果您的电脑曾使用过部分第三方 iOS 签名工具（如 Sideloadly、爱思助手等），导致原版 Apple Music 出现**点歌秒切下一首、进度停在 `0:00` 且无声音**的 DRM 故障：

- **方式一（内置工具）**：打开 AM Light **「设置 -> 播放故障诊断与 DRM 修复」**，支持无管理员权限快速检测，并可点击 **「一键修复」**（自动备份旧文件与 ACL/注册表、修复 `%ProgramData%\Apple Computer` 写入权限并清理第三方 DRM 重定向）。
- **方式二（独立开源项目）**：参考作者维护的独立排查修复工具：  
  https://github.com/N20xDuli/apple-music-windows-drm-fix

### 第二步：下载与安装

1. 前往 [**GitHub Releases**](https://github.com/N20xDuli/AM-Light/releases) 下载最新的 Windows x64 安装包（如 `AM-Light-Setup-v0.4.0-x64.exe`）并运行安装。
   - 静默安装：`AM-Light-Setup-v0.4.0-x64.exe --silent [--dir="C:\Path\To\AM-Light"]`
   - 卸载方式：通过 Windows「已安装的应用」或安装目录下的 `Uninstall-AM-Light.exe` 卸载。
2. 启动 AM Light，在 **「设置」** 中可随时切换播放后端与界面语言。

### 第三步：同步云端歌单与个人资料库（可选）

- **Apple Music**：在浏览器登录 https://music.apple.com，从开发者工具复制 `media-user-token`（或完整 Cookie），在 **「设置 -> Apple Music 账号与地区」** 点击 **「粘贴保存」** 并 **「验证」**；若使用「Apple Music 网页版（不推荐）」后端，登录后可一键 **「同步网页 Token」**。
- **网易云音乐**：在 **「设置 -> 网易云音乐账号与音质」** 点击 **「扫码登录」**，使用手机 App 扫码即可同步歌单、每日推荐与 VIP 音质。
- **QQ 音乐**：在 **「设置 -> QQ 音乐账号与音质」** 使用 **QQ / 微信扫码登录**，或粘贴浏览器完整请求头 Cookie（含 `uin` 与 `qm_keyst`）同步个人歌单与高音质。
- **隐私说明**：所有账号凭据、Token 与本地缓存**仅保存在您本机用户目录**，本仓库与发行安装包中不包含任何个人会话或凭据。

---

## 环境要求

- **操作系统**：Windows 10 / Windows 11（64 位 x64）
- **显卡支持**：支持 Direct3D 11 / Direct2D 硬件加速（无硬件加速时自动回退 WARP）
- **可选前置**：若使用「Apple Music 原生」后端，需安装并登录 Microsoft Store 版 Apple Music

---

## 从源码构建

需要 Rust 工具链（`x86_64-pc-windows-gnu` 或 MSVC）；若使用 GNU 工具链需安装 MinGW-w64 并确保 `windres` 在 `PATH` 中。

```powershell
# 运行全部单元测试（Release，单线程避免共享时钟竞争）
cargo test --release --bin AM-Light -- --test-threads=1

# 构建主程序（Release）
cargo build --release --bin AM-Light

# 打包 Windows 安装器（输出至 dist\AM-Light-Setup-v0.4.0-x64.exe）
$env:AM_LIGHT_BIN_PATH = "target\release\AM-Light.exe"
cargo build --release --manifest-path installer\Cargo.toml
```

---

## 交流与反馈

- **QQ 交流群**：`1124966703`
- **问题反馈 / 功能建议**：[GitHub Issues](https://github.com/N20xDuli/AM-Light/issues)

---

## 致谢与参考

- 本项目的歌词解析、时间轴校准、逐字动效曲线与双通道模糊流光界面**参考了 LyricsBlossom 的实现及其作者公开分享的技术资料**，在此致以诚挚感谢。
- Apple Music 原生后端内置的 **WASAPI 独占输出（绕过 Windows SRC）**与无损规格锁定能力集成自 MIT 协议开源项目 [AntiOblivionis/AMExclusive](https://github.com/AntiOblivionis/AMExclusive)（及其依赖的 [MinHook](https://github.com/TsudaKageyu/minhook) 与 [rigtorp/SPSCQueue](https://github.com/rigtorp/SPSCQueue)），在此致以诚挚感谢。
- Apple Music Windows 版无法播放 / 点歌秒切诊断与内置 DRM 修复逻辑集成自：[N20xDuli/apple-music-windows-drm-fix](https://github.com/N20xDuli/apple-music-windows-drm-fix)。
- 网易云音乐推荐与听歌记录接口设计参考了 MIT 协议开源项目 [CirrusMusic](https://github.com/Guang233/CirrusMusic) 与 [NeteaseCloudMusicApiEnhanced/api-enhanced](https://github.com/NeteaseCloudMusicApiEnhanced/api-enhanced)。
- B 站音频推荐、观看历史与 CDN 优选设计参考了 MIT 协议开源项目 [BBPlayer](https://github.com/bbplayer-app/bbplayer)。
- 内置拉丁/数字界面字体采用开源字体 **Inter**（[SIL Open Font License 1.1](assets/fonts/OFL.txt)）。
- 完整第三方开源许可声明请参阅 [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md)。

---

## 开源协议

本项目基于 **MIT License** 开源，完整协议文本请参阅 [LICENSE](LICENSE)。
