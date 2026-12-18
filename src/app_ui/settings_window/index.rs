use super::*;
use settings_nav::{SettingsDisclosureSection as Group, SettingsSectionId as Section};
use UiAction::*;

pub(super) struct Setting {
    pub section: Section,
    pub label: &'static str,
    keywords: &'static str,
    expand: Expand,
    matches: fn(&UiAction) -> bool,
}

#[derive(Clone, Copy)]
enum Expand {
    Direct,
    Disclosure(Group),
    Policy,
    Spatial,
}
use Expand::*;

// Search, cross-links, and focus share the actual control action. Never execute it during a jump.
macro_rules! index {
    ($($section:ident, $expand:expr => {$( $label:literal, $aliases:literal => $action:pat ),* $(,)? })*) => {
        pub(super) static SETTINGS: &[Setting] = &[
            $($(Setting {section: Section::$section, label:$label, keywords:$aliases, expand:$expand, matches: |a| matches!(a,$action)},)*)*
        ];
    };
}

index! {
    General, Direct => {
        "界面语言", "language 中文 繁体 english 日本語 한국어" => SetAppLanguage(_),
        "关闭主窗口", "关闭窗口时 关闭行为 退出 最小化到托盘 tray close" => SetCloseWindowAction(_),
        "全局媒体快捷键", "热键 组合键 快捷键 hotkey keyboard shortcut 上一首 下一首 暂停" => ToggleGlobalHotkeys,
        "播放代理服务器", "网络 HTTP HTTPS proxy 音频流" => TogglePlaybackProxy,
        "播放代理地址", "网络 URL proxy" => FocusNetworkProxyUrl(NetworkProxyTarget::Playback),
        "检查更新使用代理", "网络 HTTP HTTPS proxy 下载更新" => ToggleUpdateProxy,
        "更新代理地址", "网络 URL proxy" => FocusNetworkProxyUrl(NetworkProxyTarget::Updates),
    }
    Sources, Direct => {
        "播放后端切换", "音源 音乐源 登录 账号 扫码 token cookie Apple Music 网易云 QQ 酷狗 B站 Spotify 外部播放器" => SetPlaybackBackend(_),
        "内容地区", "地区 storefront 国区 美区" => SetStorefront(_),
        "原装客户端账号", "Apple Music 同步 登录" => SyncOfficialClientAccount,
        "网易云账号", "网易云登录 二维码 cookie" => StartNetEaseQrLogin | PasteNetEaseCookie,
        "网易云音质", "音频质量 netease" => SetNetEaseQuality(_),
        "听歌记录上报 (Scrobble)", "历史记录 网易云" => ToggleNetEaseScrobble,
        "QQ 音乐账号", "微信扫码登录 QQ登录" => PasteQQCookie,
        "QQ 音乐音质", "音频质量" => SetQQQuality(_),
        "酷狗账号", "酷狗登录 扫码" => StartKuGouQrLogin | PasteKuGouCookie,
        "酷狗音乐音质", "音频质量" => SetKuGouQuality(_),
        "B 站账号（可选）", "哔哩哔哩 B站登录 bilibili" => StartBiliQrLogin | PasteBiliCookie,
        "音频音质档位", "B站音质" => SetBiliQuality(_),
        "CDN 节点优选", "B站" => SetBiliCdnPref(_),
        "优先杜比音轨 (Dolby)", "B站" => ToggleBiliPreferDolby,
        "同步观看历史至 B 站", "B站 历史记录" => ToggleBiliReportHistory,
        "Spotify 账号与音频引擎", "Spotify 登录" => StartSpotifyLogin | PasteSpotifyToken,
        "Spotify 音质", "音频质量" => SetSpotifyQuality(_),
        "本地曲库与歌词目录", "文件夹 扫描 导入 本地音乐" => PickLocalFolder,
        "歌词库", "本地歌词 歌词目录" => PickLyricsLibraryDir,
        "添加网络源", "NAS 网络共享 SMB WebDAV" => ToggleNasEditor,
        "自定义音源与下载", "在线导入 音源脚本 js 偏好音质" => FocusCustomSourceUrlInput | CustomSourceImportLocalFile,
        "下载目录", "路径 更改目录" => PickDownloadDir,
        "诊断与修复", "播放故障 DRM 命令表 AMPLibraryAgent" => ToggleSettingsDisclosure(Group::Diagnostics),
    }
    Sources, Disclosure(Group::Diagnostics) => {
        "播放故障诊断与 DRM 修复", "检查 修复" => CheckDrmHealth,
        "Apple Music 内核版本与命令表", "兼容性 诊断" => VerifyAmpCommandTable,
    }
    Audio, Direct => {
        "音频质量", "音质 无损 Hi-Res AAC lossless" => SetStreamingQuality{..},
        "音频输出设备", "耳机 扬声器 默认设备 声卡 output device" => ToggleOutputDevicePopover,
        "播放方式", "内置播放服务 Apple Music 应用" => SetUseBuiltinService(_),
        "WASAPI 独占输出 (绕过 SRC)", "独占模式 重采样" => ToggleAmExclusiveMode,
        "允许兼容转换", "WASAPI 重采样" => ToggleAmExclusiveAllowResampling,
        "独占硬件缓冲区", "WASAPI 延迟" => SetAmExclusiveHardwareBufferMs(_),
        "无损直通", "bit-perfect 比特完美 独占 无损 原样输出 本地 在线" => ToggleLocalBitPerfect,
        "音量平衡", "响度 均衡 sound check" => ToggleSoundCheck,
        "歌曲交叉渐入渐出", "淡入淡出 crossfade" => ToggleCrossfade,
        "系统媒体控制发布 (SMTC)", "耳机播控 媒体键 系统媒体卡片" => ToggleSmtcPublish,
        "空间音频与声场选项", "HRTF Dolby" => ToggleAdvancedSpatialDisclosure,
    }
    Audio, Spatial => {
        "杜比全景声", "Dolby Atmos" => SetAtmosMode(_),
        "本地双耳空间渲染 (HRTF)", "空间音频 旁路" => ToggleBinauralEnabled,
        "声场风味预设", "影院 近场 音乐厅 人声 空间宽度 房间混响" => SetBinauralPreset(_),
    }
    Appearance, Direct => {
        "外观模式", "浅色 深色 跟随系统 dark light" => SetThemeMode(_),
        "主题预设", "配色 重置主题" => ApplyThemePreset(_),
        "主题包 (.amtheme.json)", "导入 导出 theme" => ImportThemePackFile,
        "自定义配色", "主文字 画布色 表面色 强调色 RGB" => SetActiveThemeRole(_),
        "表面材质", "液态玻璃 毛玻璃 纯色 透明度 glass" => SetUiSurfaceStyle(_),
        "液态玻璃底色", "底色浓度 染色" => ToggleThemeColorRgb(ThemeColorTarget::GlassTint),
        "毛玻璃不透明度", "透明度" => ScrubFrostedGlassOpacity(_),
        "毛玻璃分辨率", "精细度" => ScrubFrostedGlassResolution(_),
        "毛玻璃边框", "亮色 暗色 描边" => SetFrostedGlassBorderLightInDark(_) | SetFrostedGlassBorderLightInLight(_),
        "应用背景", "自定义壁纸 纯色 渐变 图片 矢量 视频" => SetCustomBgMode(_),
        "启用自定义渐变", "渐变颜色 色标" => ToggleCustomBgGradient,
        "渐变角度", "方向" => ScrubCustomBgGradientAngle(_),
        "背景文件", "选择图片 GIF 视频 SVG" => PickCustomBgFile,
        "背景压暗强度", "亮度" => ScrubCustomBgDim(_),
        "背景柔和模糊", "blur" => ScrubCustomBgBlur(_),
        "高级显示与动效", "窗口" => ToggleSettingsDisclosure(Group::AppearanceAdvanced),
    }
    Appearance, Disclosure(Group::AppearanceAdvanced) => {
        "液态玻璃风格", "清澈通透 柔和磨砂" => SetLiquidGlassStyle(_),
        "光学折射强度", "液态玻璃 折射" => ScrubLiquidGlassRefraction(_),
        "边缘色散强度", "液态玻璃 色散" => ScrubLiquidGlassDispersion(_),
        "减弱动态效果", "减少动画 减弱动效 reduce motion" => ToggleReduceMotion,
        "沉浸式窗口边框圆角", "窗口圆角 直角" => ScrubWindowCornerRadius(_),
    }
    Performance, Direct => {
        "页面缓存与加载加速", "cache" => TogglePageCache,
        "增强内存释放", "内存优化" => ToggleAggressiveMemoryRelease,
        "视觉渲染档位", "画质 节能 渲染质量" => SetVisualRenderTier(_),
        "性能策略", "实时硬件负载" => TogglePerfPolicyExpanded,
        "刷新当前页", "更新" => RefreshCurrentView,
        "清空缓存", "清理缓存" => ClearPageCache,
    }
    Performance, Policy => {
        "策略模式", "自动均衡 极致视觉 省电轻量" => SetPerfPolicyMode(_),
        "综合高负载掉帧保护", "卡顿" => TogglePerfHighLoadGuard,
        "掉帧持续窗口", "时间" => SetPerfDropWindowSec(_),
        "硬件负载阈值", "性能" => SetPerfHwLoadThresholdPct(_),
        "参与判定指标", "GPU CPU VRAM RAM" => TogglePerfWatchGpu,
        "自动关闭液态玻璃实时折射", "低性能时自动关闭液态玻璃 掉帧 glass 卡顿" => TogglePerfDegradeDisableGlass,
        "自动降低歌词离屏模糊采样率", "模糊 降采样" => TogglePerfDegradeLyricsBlurDownsample,
        "自动收缩主页并发动态封面路数", "性能" => TogglePerfDegradeLimitHomeMotionSlots,
        "内存紧张但 CPU 充裕专项释放", "内存压力" => TogglePerfMemPressureGuard,
        "内存高压阈值", "内存压力" => ScrubPerfMemPressureThreshold(_),
        "CPU 充裕上限", "CPU" => ScrubPerfCpuAmpleCeiling(_),
        "自动开启激进内存释放", "内存" => TogglePerfMemEnableAggressiveTrim,
        "自动关闭主页动态封面", "内存" => TogglePerfMemDisableHomeMotion,
        "自动关闭歌词页动态封面", "内存" => TogglePerfMemDisableLyricsMotion,
    }
    Lyrics, Direct => {
        "歌词视图引擎", "Canvas WebView 插件" => SetLyricsViewEngine(_),
        "歌词预设 (.amlyrics.json)", "导入 导出 preset" => ImportLyricsPresetFile,
        "桌面悬浮歌词", "桌面歌词 置顶" => ToggleDesktopLyrics,
        "锁定桌面歌词（鼠标穿透）", "解锁" => ToggleDesktopLyricsLocked,
        "置于任务栏上方", "桌面歌词" => ToggleDesktopLyricsAboveTaskbar,
        "桌面歌词字号", "大小" => SetDesktopLyricsFontSize(_),
        "重置桌面歌词位置", "复位" => ResetDesktopLyricsPos,
        "桌面歌词样式与特效", "桌面歌词" => ToggleSettingsDisclosure(Group::DesktopLyricsStyle),
        "歌词页沉浸模式", "隐藏控件" => ToggleLyricsImmersiveMode,
        "显示音质标识", "音质 无损 高解析度 Hi-Res 编码 码率 badge" => ToggleLyricsAudioQualityBadge,
        "音质显示内容", "显示编码 编码规格 码率 codec bitrate spec" => ToggleLyricsQualityField(_),
        "无损图标样式", "无损 音质图标 lossless icon" => SetLyricsLosslessIconStyle(_),
        "高解析度无损图标样式", "高解析度无损 Hi-Res 音质图标 hires icon" => SetLyricsHiResIconStyle(_),
        "高解析度无损图标金色", "高解析度 金色 纯白 Hi-Res gold" => ToggleLyricsHiResIconGold,
        "音质标识显示图标", "音质图标 显示图标 icon" => ToggleLyricsQualityShowIcon,
        "音质标识显示边框", "边框 无边框 胶囊 border" => ToggleLyricsQualityShowBorder,
        "音质标识填充透明度", "半透明 填充 透明度 fill opacity" => SetLyricsQualityFillOpacity(_),
        "音质标识填充颜色", "边框颜色 填充颜色 color" => SetLyricsQualityFillColor(_),
        "自动检测歌词强调", "长音" => ToggleLyricsAutoEmphasis,
        "歌词标注强调效果", "发光 放大 飘动" => ToggleLyricsEmphasisFx{auto_detected:false,..},
        "自动检测强调效果", "发光 放大 飘动" => ToggleLyricsEmphasisFx{auto_detected:true,..},
        "歌词字体大小", "缩放 字号" => ScrubLyricsFontScale(_),
        "排版与字体", "language fonts" => ToggleSettingsDisclosure(Group::LyricsTypography),
        "动效与刷新率", "动画" => ToggleSettingsDisclosure(Group::LyricsMotion),
    }
    Lyrics, Disclosure(Group::DesktopLyricsStyle) => {
        "逐字上浮", "桌面歌词" => ToggleDesktopLyricsFloat,
        "逐字光学发光", "桌面歌词 发光强度" => ToggleDesktopLyricsGlow,
        "多声部与和声显示", "桌面歌词" => ToggleDesktopLyricsMultiVocal,
        "显示模式", "桌面歌词 单行 双行" => SetDesktopLyricsSingleLine(_),
        "显示歌词翻译", "桌面歌词" => ToggleDesktopLyricsShowTranslation,
        "对齐方式", "桌面歌词 居中" => SetDesktopLyricsAlign(_),
        "字体粗细", "桌面歌词" => SetDesktopLyricsFontWeight(_),
        "不透明度", "桌面歌词" => ScrubDesktopLyricsOpacity(_),
        "文字描边与阴影", "桌面歌词" => ToggleDesktopLyricsOutline,
        "已唱歌词颜色", "桌面歌词" => ToggleThemeColorRgb(ThemeColorTarget::DesktopLyricsSung),
        "未唱歌词颜色", "桌面歌词" => ToggleThemeColorRgb(ThemeColorTarget::DesktopLyricsUnsung),
    }
    Lyrics, Disclosure(Group::LyricsTypography) => {
        "歌词字体粗细", "字重" => SetLyricsFontWeight(_),
        "歌词斜体显示", "italic" => ToggleLyricsFontItalic,
        "中文歌词字体", "中文字体 自定义 导入字体" => ImportLyricsCustomFont,
        "西文歌词字体", "西文字体 英文字体 拉丁" => ImportLyricsLatinCustomFont,
        "按语种设置字体", "多语种 语言 日文 日语 韩文 韩语 字体 font Japanese Korean" => ToggleLyricsLanguageFontPicker,
        "英文歌词字间距", "字距" => SetLyricsLatinLetterSpacing(_),
        "繁体歌词自动隐藏翻译", "繁中" => ToggleLyricsAutoHideTradZhTranslation,
    }
    Lyrics, Disclosure(Group::LyricsMotion) => {
        "歌词页面刷新率", "帧率 fps" => SetLyricsFpsCap(_),
        "后台失焦时歌词页自动降频（60/72 自适应）", "后台帧率" => ToggleLyricsLimitUnfocusedFps,
        "歌词页流动封面纹理 (FreeBlur)", "模糊" => ToggleLyricsBlurMode,
        "西文歌词按词律动", "逐字 英文" => ToggleLyricsLatinByWord,
        "英文长词单字符飘动", "上浮" => ToggleLyricsLatinLongWordFloat,
        "歌词进度边界弹性波浪", "波浪" => ToggleLyricsFrontierWave,
        "中文/日文等方块字扭曲动效", "波浪" => ToggleLyricsCjkWaveShear,
        "末尾停留整词渐亮", "发光" => ToggleLyricsEndHoldGlow,
        "未唱歌词轻度降采样节能", "模糊" => ToggleLyricsBlurDownsample,
        "歌词上浮距离", "飘动" => SetLyricsLiftDistance(_),
        "非强调歌词附加发光 / 放大", "特效" => SetLyricsNonEmphasisEffect(_),
        "歌词背景渲染管线", "经典轻量 高精度" => SetLyricsAuroraPipeline(_),
    }
    Visualizer, Direct => {
        "可视化页面刷新率", "帧率 FPS" => SetVizFpsCap(_),
        "实时频谱播放图标", "频谱" => ToggleLiveEqIconSpectrum,
        "动态封面（实验性）", "动态专辑封面 motion" => ToggleMotionArtwork,
        "歌词页封面清晰度", "分辨率 压缩" => SetLyricsCoverClarity(_),
    }
    Plugins, Direct => {
        "导入与管理", "插件中心 安装 本地文件 文件夹 URL 重扫" => PluginImportUrl | PluginImportFile,
        "界面槽位布局", "layout.json 重载布局 恢复默认" => LayoutOpenFile,
        "启用本地挂件网关", "直播接口 令牌 companion" => ToggleCompanionGateway,
    }
    About, Direct => {
        "启动时自动检查更新", "启动 自动更新" => ToggleAutoCheckUpdates,
        "自动下载更新并在下次启动时静默安装", "自动更新 静默更新" => ToggleAutoDownloadSilentInstall,
        "检查更新", "版本 GitHub Releases" => CheckForUpdates,
        "运行与崩溃日志", "日志目录 log" => OpenLogsFolder,
        "GitHub 仓库", "开源致谢 AMExclusive" => OpenUrl(_),
    }
}

impl Setting {
    pub fn reveal(&self, ui: &mut AppUi) {
        match self.expand {
            Disclosure(group) => ui.settings_nav.set_disclosure_open(group, true),
            Policy => ui.perf_policy_expanded = true,
            Spatial => ui.show_advanced_spatial = true,
            Direct => (),
        }
    }
    pub fn anchor(&self, hits: &[HitRegion]) -> Option<RectF> {
        hits.iter()
            .find(|hit| (self.matches)(&hit.action))
            .map(|hit| hit.rect)
    }
}

pub(super) fn results(query: &str) -> Vec<&'static Setting> {
    let query = query.trim().to_lowercase();
    let mut found = Vec::new();
    for item in SETTINGS {
        let title = i18n::translate_ui_text(item.label).to_lowercase();
        let section = i18n::translate_ui_text(item.section.full_title());
        let text = format!(
            "{title} {} {} {section} {}",
            item.label,
            item.keywords,
            item.section.full_title()
        )
        .to_lowercase();
        if query.split_whitespace().all(|term| text.contains(term)) {
            found.push((!title.contains(&query), item));
        }
    }
    found.sort_by_key(|(indirect, _)| *indirect);
    found.into_iter().map(|(_, item)| item).collect()
}

pub(super) fn related(section: Section) -> [&'static Setting; 3] {
    let labels = match section {
        Section::General => ["启动时自动检查更新", "外观模式", "音频输出设备"],
        Section::Sources => ["播放代理服务器", "音频输出设备", "清空缓存"],
        Section::Audio => ["播放后端切换", "全局媒体快捷键", "播放代理服务器"],
        Section::Appearance => [
            "自动关闭液态玻璃实时折射",
            "动态封面（实验性）",
            "排版与字体",
        ],
        Section::Lyrics => [
            "歌词页封面清晰度",
            "减弱动态效果",
            "自动降低歌词离屏模糊采样率",
        ],
        Section::Visualizer => [
            "自动关闭主页动态封面",
            "视觉渲染档位",
            "歌词页流动封面纹理 (FreeBlur)",
        ],
        Section::Performance => ["表面材质", "歌词页面刷新率", "可视化页面刷新率"],
        Section::Plugins => ["主题包 (.amtheme.json)", "歌词视图引擎", "运行与崩溃日志"],
        Section::About => ["检查更新使用代理", "界面语言", "清空缓存"],
    };
    labels.map(|label| {
        SETTINGS
            .iter()
            .find(|s| s.label == label)
            .expect("registered setting")
    })
}
