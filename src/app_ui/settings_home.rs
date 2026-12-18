use super::settings_nav::{
    BackendFaqItem, BackendOnboardingPlan, BackendOnboardingStep, OnboardingStepStatus,
    SettingsDisclosureSection, SettingsNavState, SettingsSectionId, SETTINGS_HOME_CARD_RADIUS,
    SETTINGS_SUBPAGE_HEADER_H,
};
use super::*;

impl AppUi {
    /// Single source of truth for the active playback backend's live connection / login readiness.
    /// Returns `(is_ready, compact_status_pill, concise_detail)`.
    pub(in crate::app_ui) fn active_backend_connection_status(
        &self,
    ) -> (bool, &'static str, String) {
        match self.settings.playback_backend {
            PlaybackBackend::AppleMusicNative => {
                if self.official_account.signed_in {
                    let mut parts = Vec::new();
                    if let Some(ref n) = self.official_account.display_name {
                        if !n.trim().is_empty() {
                            parts.push(n.clone());
                        }
                    }
                    if let Some(ref sf) = self.official_account.storefront {
                        parts.push(format!("{} 区", sf.to_uppercase()));
                    }
                    if !self.settings.user_token.trim().is_empty() {
                        parts.push(i18n::translate_ui_text("云端歌单已同步").into_owned());
                    } else if self.official_account.subscription_active {
                        parts.push(i18n::translate_ui_text("可直接无损播放").into_owned());
                    }
                    let detail = if parts.is_empty() {
                        i18n::translate_ui_text("已连接桌面版 Apple Music 账号").into_owned()
                    } else {
                        parts.join(" · ")
                    };
                    (true, "已连接", detail)
                } else if self.agent_status.connected {
                    (
                        true,
                        "已连接",
                        i18n::translate_ui_text("内置播放服务已连接").into_owned(),
                    )
                } else {
                    (
                        false,
                        "待配置",
                        i18n::translate_ui_text("请同步桌面版 Apple Music 账号以启用完整播放")
                            .into_owned(),
                    )
                }
            }
            PlaybackBackend::AppleMusicWeb => {
                if self.web_am_status.authorized {
                    (
                        true,
                        "已授权",
                        self.web_am_status.status_text.clone(),
                    )
                } else if self.web_am_status.running {
                    (
                        false,
                        "待登录",
                        i18n::translate_ui_text("网页播放引擎已启动，等待完成 Apple ID 登录")
                            .into_owned(),
                    )
                } else {
                    (
                        false,
                        "未登录",
                        i18n::translate_ui_text("点击右侧启动网页登录或切回原生无损后端")
                            .into_owned(),
                    )
                }
            }
            PlaybackBackend::NetEase => {
                if self.netease_account.logged_in {
                    let badge = if !self.netease_account.vip_label.trim().is_empty() {
                        self.netease_account.vip_label.as_str()
                    } else if self.netease_account.is_vip {
                        "黑胶 VIP"
                    } else {
                        "普通用户"
                    };
                    let detail = if !self.netease_account.nickname.trim().is_empty() {
                        format!("{} · {}", self.netease_account.nickname.trim(), badge)
                    } else {
                        self.netease_account.message.clone()
                    };
                    (true, "已登录", detail)
                } else {
                    (
                        false,
                        "未登录",
                        i18n::translate_ui_text("支持手机扫码或粘贴 Cookie 同步歌单与 VIP 音质")
                            .into_owned(),
                    )
                }
            }
            PlaybackBackend::QQMusic => {
                if self.qq_account.logged_in {
                    let detail = if !self.qq_account.nickname.trim().is_empty() {
                        self.qq_account.nickname.trim().to_string()
                    } else {
                        self.qq_account.message.clone()
                    };
                    (true, "已登录", detail)
                } else {
                    (
                        false,
                        "未登录",
                        i18n::translate_ui_text("支持 QQ / 微信扫码登录或粘贴完整 Cookie")
                            .into_owned(),
                    )
                }
            }
            PlaybackBackend::KuGou => {
                if self.kugou_account.logged_in {
                    let detail = if !self.kugou_account.nickname.trim().is_empty() {
                        if self.kugou_account.is_vip
                            && !self.kugou_account.vip_label.trim().is_empty()
                        {
                            format!(
                                "{} · {}",
                                self.kugou_account.nickname.trim(),
                                self.kugou_account.vip_label.trim()
                            )
                        } else {
                            self.kugou_account.nickname.trim().to_string()
                        }
                    } else {
                        self.kugou_account.message.clone()
                    };
                    (true, "已登录", detail)
                } else {
                    (
                        false,
                        "游客模式",
                        i18n::translate_ui_text("支持手机酷狗扫码登录或粘贴 Cookie 同步歌单与 VIP 音质")
                            .into_owned(),
                    )
                }
            }
            PlaybackBackend::Bilibili => {
                if self.bili_account.logged_in {
                    let detail = if !self.bili_account.nickname.trim().is_empty() {
                        if self.bili_account.is_vip {
                            format!("{} · 大会员", self.bili_account.nickname.trim())
                        } else {
                            self.bili_account.nickname.trim().to_string()
                        }
                    } else {
                        self.bili_account.message.clone()
                    };
                    (true, "已登录", detail)
                } else {
                    (
                        false,
                        "游客模式",
                        i18n::translate_ui_text("当前可游客播放；登录可同步收藏夹与无损音质")
                            .into_owned(),
                    )
                }
            }
            PlaybackBackend::Spotify => {
                let logged_in = self.spotify_account.as_ref().is_some_and(|a| a.logged_in)
                    || self.spotify_status.logged_in;
                if logged_in {
                    let name = self.settings.spotify_display_name.trim();
                    let detail = if !name.is_empty() {
                        name.to_string()
                    } else if self.settings.spotify_is_premium {
                        "Spotify Premium".to_string()
                    } else {
                        "Spotify".to_string()
                    };
                    (true, "已登录", detail)
                } else {
                    (
                        false,
                        "未登录",
                        i18n::translate_ui_text("打开内置登录窗口或粘贴 sp_dc 同步个人曲库")
                            .into_owned(),
                    )
                }
            }
            PlaybackBackend::Local => {
                let cnt = self.settings.local_sources.len();
                if cnt > 0 {
                    (
                        true,
                        "已配置",
                        format!(
                            "{} {} · {} {}",
                            i18n::translate_ui_text("已配置音乐源"),
                            cnt,
                            i18n::translate_ui_text("歌词库"),
                            self.local_lyrics_indexed_count
                        ),
                    )
                } else {
                    (
                        false,
                        "待添加",
                        i18n::translate_ui_text("添加本地文件夹或 NAS 网络源即可构建曲库")
                            .into_owned(),
                    )
                }
            }
            PlaybackBackend::CustomSource => {
                let active_bid = get_active_playback_backend_id();
                if active_bid.is_plugin() {
                    if let Some(handle) = backends::backend_by_id(active_bid) {
                        return (true, "插件音源", handle.display_name().to_string());
                    }
                }
                if let Some(active) = self.custom_source_ui.registry.active_source() {
                    (
                        true,
                        "已就绪",
                        format!("{} ({})", active.meta.name, active.meta.format.badge_label()),
                    )
                } else if !self.custom_source_ui.registry.sources.is_empty() {
                    (
                        false,
                        "未启用",
                        i18n::translate_ui_text("已导入脚本但当前未启用，请在下方选择默认音源")
                            .into_owned(),
                    )
                } else {
                    (
                        false,
                        "待导入",
                        i18n::translate_ui_text("在线导入或本地导入 .js 自定义音源脚本即可播放与下载")
                            .into_owned(),
                    )
                }
            }
            PlaybackBackend::ExternalSmtc => {
                if self.smtc.active && !self.smtc.title.is_empty() {
                    (
                        true,
                        "接管中",
                        format!("{} — {}", self.smtc.title, self.smtc.artist),
                    )
                } else {
                    (
                        true,
                        "待机监听",
                        i18n::translate_ui_text("在任意外部播放器开始播放即可自动接管")
                            .into_owned(),
                    )
                }
            }
        }
    }

    /// Builds the unified 3-step visual onboarding & troubleshooting plan for the active backend.
    pub(in crate::app_ui) fn build_backend_onboarding_plan(&self) -> BackendOnboardingPlan {
        let be = self.settings.playback_backend;
        match be {
            PlaybackBackend::AppleMusicNative => {
                let s1 = self.amp_compat.as_ref().is_some_and(|rep| rep.installed)
                    || self.official_account.signed_in
                    || self.agent_status.connected;
                let s2 = self.official_account.signed_in;
                let s3 = !self.settings.user_token.trim().is_empty();
                let step1 = BackendOnboardingStep {
                    step_num: 1,
                    title: "准备与环境",
                    detail: if s1 {
                        i18n::translate_ui_text("已检测到 Windows 版 Apple Music 客户端")
                            .into_owned()
                    } else {
                        i18n::translate_ui_text(
                            "从 Microsoft Store 安装 Apple Music 并先任选曲目播放 1 秒以激活本机权限",
                        )
                        .into_owned()
                    },
                    status: if s1 {
                        OnboardingStepStatus::Completed
                    } else {
                        OnboardingStepStatus::Active
                    },
                    action_label: (!s1).then_some("打开商店"),
                    action: (!s1).then_some(UiAction::OpenAppleMusicStore),
                };
                let step2 = BackendOnboardingStep {
                    step_num: 2,
                    title: "账号授权登录",
                    detail: if s2 {
                        let sf = self
                            .official_account
                            .storefront
                            .as_deref()
                            .map(|s| format!(" ({})", s.to_uppercase()))
                            .unwrap_or_default();
                        format!(
                            "{}{}",
                            i18n::translate_ui_text("已同步原装客户端账号与地区"),
                            sf
                        )
                    } else {
                        i18n::translate_ui_text(
                            "在原装 Apple Music 登录已订阅账号后，点击同步读取订阅与地区",
                        )
                        .into_owned()
                    },
                    status: if s2 {
                        OnboardingStepStatus::Completed
                    } else if s1 {
                        OnboardingStepStatus::Active
                    } else {
                        OnboardingStepStatus::Pending
                    },
                    action_label: (!s2).then_some("同步原装端"),
                    action: (!s2).then_some(UiAction::SyncOfficialClientAccount),
                };
                let step3 = BackendOnboardingStep {
                    step_num: 3,
                    title: "曲库同步就绪",
                    detail: if s3 {
                        i18n::translate_ui_text("已配置个人资料库令牌，可同步云端歌单与收藏")
                            .into_owned()
                    } else {
                        i18n::translate_ui_text(
                            "打开网页端复制授权令牌后点击粘贴保存，即可同步云端歌单与收藏（可选）",
                        )
                        .into_owned()
                    },
                    status: if s3 {
                        OnboardingStepStatus::Completed
                    } else if s2 {
                        OnboardingStepStatus::Active
                    } else {
                        OnboardingStepStatus::Pending
                    },
                    action_label: (!s3).then_some("粘贴保存"),
                    action: (!s3).then_some(UiAction::PasteUserToken),
                };
                let completed = usize::from(s1) + usize::from(s2) + usize::from(s3);
                let (cta_lbl, cta_act) = if !s1 {
                    (Some("打开商店"), Some(UiAction::OpenAppleMusicStore))
                } else if !s2 {
                    (Some("同步原装端"), Some(UiAction::SyncOfficialClientAccount))
                } else if !s3 {
                    (Some("粘贴保存"), Some(UiAction::PasteUserToken))
                } else {
                    (None, None)
                };
                BackendOnboardingPlan {
                    backend: be,
                    headline: "Apple Music 原生配置引导",
                    ready: s1 && s2 && s3,
                    completed_steps: completed,
                    steps: [step1, step2, step3],
                    primary_cta_label: cta_lbl,
                    primary_cta_action: cta_act,
                    faqs: vec![
                        BackendFaqItem {
                            question: "点歌后秒切或没有声音怎么办？",
                            answer: "请先在原装 Apple Music 客户端播放 1 秒激活本机权限，或展开下方「诊断与修复」执行一键检测。",
                        },
                        BackendFaqItem {
                            question: "不粘贴网页令牌也能听歌吗？",
                            answer: "可以。只要原装客户端已登录订阅即可搜索与无损播放；令牌仅用于同步云端歌单与收藏专辑。",
                        },
                        BackendFaqItem {
                            question: "内容地区不对或曲库显示空白？",
                            answer: "点击「同步原装端」自动对齐账号地区，或在下方「内容地区」手动切换到对应区域。",
                        },
                    ],
                }
            }
            PlaybackBackend::AppleMusicWeb => {
                let s1 = self.web_am_status.running || self.web_am_status.authorized;
                let s2 = self.web_am_status.authorized;
                let s3 = !self.settings.user_token.trim().is_empty();
                let step1 = BackendOnboardingStep {
                    step_num: 1,
                    title: "准备与环境",
                    detail: if s1 {
                        i18n::translate_ui_text("网页播放引擎已启动").into_owned()
                    } else {
                        i18n::translate_ui_text("启动内置 Edge 网页引擎以加载 Apple Music 网页端")
                            .into_owned()
                    },
                    status: if s1 {
                        OnboardingStepStatus::Completed
                    } else {
                        OnboardingStepStatus::Active
                    },
                    action_label: (!s1).then_some("启动 / 网页登录"),
                    action: (!s1).then_some(UiAction::StartWebAmLogin),
                };
                let step2 = BackendOnboardingStep {
                    step_num: 2,
                    title: "账号授权登录",
                    detail: if s2 {
                        i18n::translate_ui_text("已完成 Apple ID 网页登录授权").into_owned()
                    } else {
                        i18n::translate_ui_text("在网页窗口登录 Apple ID，完成后自动切回后台运行")
                            .into_owned()
                    },
                    status: if s2 {
                        OnboardingStepStatus::Completed
                    } else if s1 {
                        OnboardingStepStatus::Active
                    } else {
                        OnboardingStepStatus::Pending
                    },
                    action_label: (!s2).then_some("启动 / 网页登录"),
                    action: (!s2).then_some(UiAction::StartWebAmLogin),
                };
                let step3 = BackendOnboardingStep {
                    step_num: 3,
                    title: "曲库同步就绪",
                    detail: if s3 {
                        i18n::translate_ui_text("已同步网页授权令牌与个人歌单").into_owned()
                    } else {
                        i18n::translate_ui_text("点击同步网页令牌以载入个人歌单与收藏")
                            .into_owned()
                    },
                    status: if s3 {
                        OnboardingStepStatus::Completed
                    } else if s2 {
                        OnboardingStepStatus::Active
                    } else {
                        OnboardingStepStatus::Pending
                    },
                    action_label: (!s3).then_some("同步网页 Token"),
                    action: (!s3).then_some(UiAction::SyncWebAmToken),
                };
                let completed = usize::from(s1) + usize::from(s2) + usize::from(s3);
                let (cta_lbl, cta_act) = if !s2 {
                    (Some("启动 / 网页登录"), Some(UiAction::StartWebAmLogin))
                } else if !s3 {
                    (Some("同步网页 Token"), Some(UiAction::SyncWebAmToken))
                } else {
                    (None, None)
                };
                BackendOnboardingPlan {
                    backend: be,
                    headline: "Apple Music 网页版配置引导",
                    ready: s1 && s2 && s3,
                    completed_steps: completed,
                    steps: [step1, step2, step3],
                    primary_cta_label: cta_lbl,
                    primary_cta_action: cta_act,
                    faqs: vec![
                        BackendFaqItem {
                            question: "登录窗口找不到或被最小化了？",
                            answer: "点击下方「显示网页窗口」即可重新呼出登录界面，登录完成后会自动回到后台运行。",
                        },
                        BackendFaqItem {
                            question: "网页版和原生后端有什么区别？",
                            answer: "网页版音质上限为 AAC 256kbps；如需无损与 Hi-Res 播放，建议在设置首页切换为 Apple Music 原生后端。",
                        },
                    ],
                }
            }
            PlaybackBackend::NetEase => {
                let s1 = true;
                let s2 = self.netease_account.logged_in;
                let s3 = self.netease_account.logged_in;
                let step1 = BackendOnboardingStep {
                    step_num: 1,
                    title: "准备与环境",
                    detail: i18n::translate_ui_text("内置直出播放与逐字歌词引擎已就绪")
                        .into_owned(),
                    status: OnboardingStepStatus::Completed,
                    action_label: None,
                    action: None,
                };
                let step2 = BackendOnboardingStep {
                    step_num: 2,
                    title: "账号授权登录",
                    detail: if s2 {
                        self.netease_account.message.clone()
                    } else {
                        i18n::translate_ui_text("推荐使用手机网易云音乐扫码登录，也支持粘贴 Cookie")
                            .into_owned()
                    },
                    status: if s2 {
                        OnboardingStepStatus::Completed
                    } else {
                        OnboardingStepStatus::Active
                    },
                    action_label: (!s2).then_some("扫码登录"),
                    action: (!s2).then_some(UiAction::StartNetEaseQrLogin),
                };
                let step3 = BackendOnboardingStep {
                    step_num: 3,
                    title: "曲库同步就绪",
                    detail: if s3 {
                        i18n::translate_ui_text("已同步自建与收藏歌单、每日推荐与 VIP 音质")
                            .into_owned()
                    } else {
                        i18n::translate_ui_text("登录完成后自动同步个人歌单、红心歌曲与每日推荐")
                            .into_owned()
                    },
                    status: if s3 {
                        OnboardingStepStatus::Completed
                    } else {
                        OnboardingStepStatus::Pending
                    },
                    action_label: None,
                    action: None,
                };
                BackendOnboardingPlan {
                    backend: be,
                    headline: "网易云音乐登录引导",
                    ready: s1 && s2 && s3,
                    completed_steps: usize::from(s1) + usize::from(s2) + usize::from(s3),
                    steps: [step1, step2, step3],
                    primary_cta_label: (!s2).then_some("扫码登录"),
                    primary_cta_action: (!s2).then_some(UiAction::StartNetEaseQrLogin),
                    faqs: vec![
                        BackendFaqItem {
                            question: "二维码过期或扫码后无反应？",
                            answer: "点击「刷新二维码」重新获取；若受网络波动影响，可点击「粘贴 Cookie」直接完成登录。",
                        },
                        BackendFaqItem {
                            question: "如何手动获取 MUSIC_U Cookie？",
                            answer: "点击「网页端」在浏览器登录网易云，按 F12 打开网络面板复制请求头中的完整 Cookie 后点击「粘贴 Cookie」。",
                        },
                    ],
                }
            }
            PlaybackBackend::QQMusic => {
                let s1 = true;
                let s2 = self.qq_account.logged_in;
                let s3 = self.qq_account.logged_in;
                let step1 = BackendOnboardingStep {
                    step_num: 1,
                    title: "准备与环境",
                    detail: i18n::translate_ui_text("内置直出播放与逐字歌词引擎已就绪")
                        .into_owned(),
                    status: OnboardingStepStatus::Completed,
                    action_label: None,
                    action: None,
                };
                let step2 = BackendOnboardingStep {
                    step_num: 2,
                    title: "账号授权登录",
                    detail: if s2 {
                        self.qq_account.message.clone()
                    } else {
                        i18n::translate_ui_text("推荐使用手机 QQ 或微信一键扫码，也支持粘贴 Cookie")
                            .into_owned()
                    },
                    status: if s2 {
                        OnboardingStepStatus::Completed
                    } else {
                        OnboardingStepStatus::Active
                    },
                    action_label: (!s2).then_some("QQ 扫码登录"),
                    action: (!s2).then_some(UiAction::StartQQQrLogin(qq_api::QQQrLoginMode::QQ)),
                };
                let step3 = BackendOnboardingStep {
                    step_num: 3,
                    title: "曲库同步就绪",
                    detail: if s3 {
                        i18n::translate_ui_text("已同步「我喜欢」、个人歌单与高品/无损音质")
                            .into_owned()
                    } else {
                        i18n::translate_ui_text("登录后自动同步个人歌单与无损音质权益")
                            .into_owned()
                    },
                    status: if s3 {
                        OnboardingStepStatus::Completed
                    } else {
                        OnboardingStepStatus::Pending
                    },
                    action_label: None,
                    action: None,
                };
                BackendOnboardingPlan {
                    backend: be,
                    headline: "QQ 音乐登录引导",
                    ready: s1 && s2 && s3,
                    completed_steps: usize::from(s1) + usize::from(s2) + usize::from(s3),
                    steps: [step1, step2, step3],
                    primary_cta_label: (!s2).then_some("QQ 扫码登录"),
                    primary_cta_action: (!s2)
                        .then_some(UiAction::StartQQQrLogin(qq_api::QQQrLoginMode::QQ)),
                    faqs: vec![
                        BackendFaqItem {
                            question: "粘贴 Cookie 提示缺少 qm_keyst 怎么办？",
                            answer: "控制台 document.cookie 会隐藏敏感字段，建议优先使用「QQ 扫码登录」或「微信扫码登录」，或从 Network 请求头复制完整 Cookie。",
                        },
                        BackendFaqItem {
                            question: "二维码已失效或扫描超时？",
                            answer: "点击「刷新二维码」重新生成即可；手机端确认后约 1–2 秒会自动保存登录状态。",
                        },
                    ],
                }
            }
            PlaybackBackend::KuGou => {
                let s1 = true;
                let s2 = self.kugou_account.logged_in;
                let s3 = self.kugou_account.logged_in;
                let step1 = BackendOnboardingStep {
                    step_num: 1,
                    title: "准备与环境",
                    detail: i18n::translate_ui_text("内置直出播放与 KRC 逐字歌词引擎已就绪")
                        .into_owned(),
                    status: OnboardingStepStatus::Completed,
                    action_label: None,
                    action: None,
                };
                let step2 = BackendOnboardingStep {
                    step_num: 2,
                    title: "账号授权登录",
                    detail: if s2 {
                        self.kugou_account.message.clone()
                    } else {
                        i18n::translate_ui_text("推荐使用手机「酷狗音乐」扫码登录，也支持粘贴 Cookie")
                            .into_owned()
                    },
                    status: if s2 {
                        OnboardingStepStatus::Completed
                    } else {
                        OnboardingStepStatus::Active
                    },
                    action_label: (!s2).then_some("扫码登录"),
                    action: (!s2).then_some(UiAction::StartKuGouQrLogin),
                };
                let step3 = BackendOnboardingStep {
                    step_num: 3,
                    title: "曲库同步就绪",
                    detail: if s3 {
                        i18n::translate_ui_text("已同步个人歌单、每日推荐、播放历史与对应音质权益")
                            .into_owned()
                    } else {
                        i18n::translate_ui_text("当前可游客浏览榜单与免费曲目；登录后同步个人歌单")
                            .into_owned()
                    },
                    status: if s3 {
                        OnboardingStepStatus::Completed
                    } else {
                        OnboardingStepStatus::Pending
                    },
                    action_label: None,
                    action: None,
                };
                BackendOnboardingPlan {
                    backend: be,
                    headline: "酷狗音乐登录引导",
                    ready: s1 && s2 && s3,
                    completed_steps: usize::from(s1) + usize::from(s2) + usize::from(s3),
                    steps: [step1, step2, step3],
                    primary_cta_label: (!s2).then_some("扫码登录"),
                    primary_cta_action: (!s2).then_some(UiAction::StartKuGouQrLogin),
                    faqs: vec![
                        BackendFaqItem {
                            question: "支持哪些登录方式？",
                            answer: "推荐使用「扫码登录」打开手机酷狗音乐扫一扫；也支持粘贴含 userid/token 或网页端 KuGoo 字段的 Cookie。",
                        },
                        BackendFaqItem {
                            question: "未登录能否播放？",
                            answer: "未登录可浏览排行榜、推荐歌单、电台并播放免费曲目；VIP 或付费曲目仅提供官方试听，登录对应权益账号后可播放完整音质。",
                        },
                    ],
                }
            }
            PlaybackBackend::Bilibili => {
                let s1 = true;
                let s2 = self.bili_account.logged_in;
                let s3 = self.bili_account.logged_in;
                let step1 = BackendOnboardingStep {
                    step_num: 1,
                    title: "准备与环境",
                    detail: i18n::translate_ui_text("无需登录即可搜索与试听 B 站纯音频流")
                        .into_owned(),
                    status: OnboardingStepStatus::Completed,
                    action_label: None,
                    action: None,
                };
                let step2 = BackendOnboardingStep {
                    step_num: 2,
                    title: "账号授权登录",
                    detail: if s2 {
                        self.bili_account.message.clone()
                    } else {
                        i18n::translate_ui_text("可选登录：扫码或粘贴含 SESSDATA 的 Cookie 同步收藏夹")
                            .into_owned()
                    },
                    status: if s2 {
                        OnboardingStepStatus::Completed
                    } else {
                        OnboardingStepStatus::Active
                    },
                    action_label: (!s2).then_some("扫码登录"),
                    action: (!s2).then_some(UiAction::StartBiliQrLogin),
                };
                let step3 = BackendOnboardingStep {
                    step_num: 3,
                    title: "曲库同步就绪",
                    detail: if s3 {
                        i18n::translate_ui_text("已同步个人收藏夹与专属音质档位").into_owned()
                    } else {
                        i18n::translate_ui_text("登录后可同步个人收藏夹，大会员解锁无损 FLAC 与杜比音轨")
                            .into_owned()
                    },
                    status: if s3 {
                        OnboardingStepStatus::Completed
                    } else {
                        OnboardingStepStatus::Pending
                    },
                    action_label: None,
                    action: None,
                };
                BackendOnboardingPlan {
                    backend: be,
                    headline: "B 站音频登录引导",
                    ready: s1 && s2 && s3,
                    completed_steps: usize::from(s1) + usize::from(s2) + usize::from(s3),
                    steps: [step1, step2, step3],
                    primary_cta_label: (!s2).then_some("扫码登录"),
                    primary_cta_action: (!s2).then_some(UiAction::StartBiliQrLogin),
                    faqs: vec![
                        BackendFaqItem {
                            question: "不登录 B 站账号可以听歌吗？",
                            answer: "可以。游客模式支持全站搜索与常规音质播放；登录账号后可读取收藏夹，大会员可开启无损 FLAC。",
                        },
                        BackendFaqItem {
                            question: "手动粘贴 Cookie 需要包含什么字段？",
                            answer: "在浏览器登录 bilibili.com 后按 F12，从网络请求头复制包含 SESSDATA 的完整 Cookie 字符串即可。",
                        },
                    ],
                }
            }
            PlaybackBackend::Spotify => {
                let logged_in = self.spotify_account.as_ref().is_some_and(|a| a.logged_in)
                    || self.spotify_status.logged_in;
                let has_tok = !self.settings.spotify_token.trim().is_empty()
                    || self.spotify_status.token_captured
                    || spotify_api::has_saved_session();
                let s1 = self.spotify_status.running || logged_in || has_tok;
                let s2 = logged_in;
                let s3 = logged_in && has_tok;
                let step1 = BackendOnboardingStep {
                    step_num: 1,
                    title: "准备与环境",
                    detail: if s1 {
                        i18n::translate_ui_text("Spotify 网页音频引擎已就绪").into_owned()
                    } else {
                        i18n::translate_ui_text("点击启动内置登录窗口以初始化 Spotify 音频引擎")
                            .into_owned()
                    },
                    status: if s1 {
                        OnboardingStepStatus::Completed
                    } else {
                        OnboardingStepStatus::Active
                    },
                    action_label: (!s1).then_some("打开 Spotify 登录窗口"),
                    action: (!s1).then_some(UiAction::StartSpotifyLogin),
                };
                let step2 = BackendOnboardingStep {
                    step_num: 2,
                    title: "账号授权登录",
                    detail: if s2 {
                        i18n::translate_ui_text("已连接 Spotify 账号").into_owned()
                    } else {
                        i18n::translate_ui_text("在登录窗口登录 Spotify，或直接粘贴令牌 / sp_dc")
                            .into_owned()
                    },
                    status: if s2 {
                        OnboardingStepStatus::Completed
                    } else if s1 {
                        OnboardingStepStatus::Active
                    } else {
                        OnboardingStepStatus::Pending
                    },
                    action_label: (!s2).then_some("打开 Spotify 登录窗口"),
                    action: (!s2).then_some(UiAction::StartSpotifyLogin),
                };
                let step3 = BackendOnboardingStep {
                    step_num: 3,
                    title: "曲库同步就绪",
                    detail: if s3 {
                        i18n::translate_ui_text("令牌已同步，可加载歌单、收藏歌曲与完整曲库")
                            .into_owned()
                    } else {
                        i18n::translate_ui_text("登录后点击「同步网页令牌」即可同步个人歌单")
                            .into_owned()
                    },
                    status: if s3 {
                        OnboardingStepStatus::Completed
                    } else if s2 {
                        OnboardingStepStatus::Active
                    } else {
                        OnboardingStepStatus::Pending
                    },
                    action_label: (!s3).then_some("同步网页令牌"),
                    action: (!s3).then_some(UiAction::SyncSpotifyToken),
                };
                let completed = usize::from(s1) + usize::from(s2) + usize::from(s3);
                let (cta_lbl, cta_act) = if !s2 {
                    (
                        Some("打开 Spotify 登录窗口"),
                        Some(UiAction::StartSpotifyLogin),
                    )
                } else if !s3 {
                    (Some("同步网页令牌"), Some(UiAction::SyncSpotifyToken))
                } else {
                    (None, None)
                };
                BackendOnboardingPlan {
                    backend: be,
                    headline: "Spotify 登录引导",
                    ready: s1 && s2 && s3,
                    completed_steps: completed,
                    steps: [step1, step2, step3],
                    primary_cta_label: cta_lbl,
                    primary_cta_action: cta_act,
                    faqs: vec![
                        BackendFaqItem {
                            question: "网页打不开或登录一直加载？",
                            answer: "Spotify 需要可正常访问海外服务的网络环境，请确认系统代理已开启后再点击登录。",
                        },
                        BackendFaqItem {
                            question: "Free 与 Premium 账号有什么差异？",
                            answer: "Premium 账号支持完整曲库任意点播与高音质；Free 账号可浏览并同步歌单，部分点播受官方限制。",
                        },
                    ],
                }
            }
            PlaybackBackend::Local => {
                let s1 = true;
                let s2 = !self.settings.local_sources.is_empty();
                let s3 = s2 && !self.local_scanning;
                let step1 = BackendOnboardingStep {
                    step_num: 1,
                    title: "准备与环境",
                    detail: i18n::translate_ui_text(
                        "支持本机文件夹、SMB 共享、WebDAV 与 Subsonic / Navidrome",
                    )
                    .into_owned(),
                    status: OnboardingStepStatus::Completed,
                    action_label: None,
                    action: None,
                };
                let step2 = BackendOnboardingStep {
                    step_num: 2,
                    title: "添加音乐目录",
                    detail: if s2 {
                        format!(
                            "{} {}",
                            i18n::translate_ui_text("已添加本地或网络音乐源"),
                            self.settings.local_sources.len()
                        )
                    } else {
                        i18n::translate_ui_text("选择一个本机音乐文件夹，或添加局域网 NAS 网络源")
                            .into_owned()
                    },
                    status: if s2 {
                        OnboardingStepStatus::Completed
                    } else {
                        OnboardingStepStatus::Active
                    },
                    action_label: (!s2).then_some("添加本地文件夹"),
                    action: (!s2).then_some(UiAction::PickLocalFolder),
                };
                let step3 = BackendOnboardingStep {
                    step_num: 3,
                    title: "曲库同步就绪",
                    detail: if s3 {
                        i18n::translate_ui_text("本地曲库已就绪，支持内嵌与外挂歌词自动匹配")
                            .into_owned()
                    } else if self.local_scanning {
                        i18n::translate_ui_text("正在扫描音频标签与封面元数据...").into_owned()
                    } else {
                        i18n::translate_ui_text(
                            "添加目录后自动索引 FLAC / ALAC / WAV / MP3 等音频文件",
                        )
                        .into_owned()
                    },
                    status: if s3 {
                        OnboardingStepStatus::Completed
                    } else if s2 {
                        OnboardingStepStatus::Active
                    } else {
                        OnboardingStepStatus::Pending
                    },
                    action_label: None,
                    action: None,
                };
                BackendOnboardingPlan {
                    backend: be,
                    headline: "本地与 NAS 曲库配置引导",
                    ready: s1 && s2 && s3,
                    completed_steps: usize::from(s1) + usize::from(s2) + usize::from(s3),
                    steps: [step1, step2, step3],
                    primary_cta_label: (!s2).then_some("添加本地文件夹"),
                    primary_cta_action: (!s2).then_some(UiAction::PickLocalFolder),
                    faqs: vec![
                        BackendFaqItem {
                            question: "外挂歌词放在独立目录怎么关联？",
                            answer: "在下方点击「添加歌词库目录」，选择存放 .lrc / .ttml 歌词的文件夹即可自动按曲名匹配。",
                        },
                        BackendFaqItem {
                            question: "目录新增歌曲后没有出现？",
                            answer: "点击下方「重新扫描曲库」即可快速刷新增量曲目与专辑封面。",
                        },
                    ],
                }
            }
            PlaybackBackend::CustomSource => {
                let s1 = true;
                let has_any = !self.custom_source_ui.registry.sources.is_empty();
                let active_name = self
                    .custom_source_ui
                    .registry
                    .active_source()
                    .map(|src| src.meta.name.clone());
                let s2 = has_any;
                let s3 = active_name.is_some();
                let step1 = BackendOnboardingStep {
                    step_num: 1,
                    title: "准备与环境",
                    detail: i18n::translate_ui_text("QuickJS 隔离沙箱引擎已就绪（兼容 LX / MusicFree）")
                        .into_owned(),
                    status: OnboardingStepStatus::Completed,
                    action_label: None,
                    action: None,
                };
                let step2 = BackendOnboardingStep {
                    step_num: 2,
                    title: "导入 .js 音源",
                    detail: if s2 {
                        format!("已导入 {} 个自定义音源脚本", self.custom_source_ui.registry.sources.len())
                    } else {
                        i18n::translate_ui_text("支持粘贴在线 .js 链接或从本地导入音源脚本")
                            .into_owned()
                    },
                    status: if s2 {
                        OnboardingStepStatus::Completed
                    } else {
                        OnboardingStepStatus::Active
                    },
                    action_label: (!s2).then_some("本地导入 .js"),
                    action: (!s2).then_some(UiAction::CustomSourceImportLocalFile),
                };
                let step3 = BackendOnboardingStep {
                    step_num: 3,
                    title: "搜索播放与下载",
                    detail: if let Some(ref name) = active_name {
                        format!("当前活跃音源：{name}，支持原生播放与下载")
                    } else {
                        i18n::translate_ui_text("启用并设为当前默认音源后即可搜索、直出播放与下载")
                            .into_owned()
                    },
                    status: if s3 {
                        OnboardingStepStatus::Completed
                    } else if s2 {
                        OnboardingStepStatus::Active
                    } else {
                        OnboardingStepStatus::Pending
                    },
                    action_label: None,
                    action: None,
                };
                BackendOnboardingPlan {
                    backend: be,
                    headline: "自定义音源导入引导",
                    ready: s1 && s2 && s3,
                    completed_steps: usize::from(s1) + usize::from(s2) + usize::from(s3),
                    steps: [step1, step2, step3],
                    primary_cta_label: (!s2).then_some("本地导入 .js"),
                    primary_cta_action: (!s2).then_some(UiAction::CustomSourceImportLocalFile),
                    faqs: vec![
                        BackendFaqItem {
                            question: "支持哪些格式的自定义音源脚本？",
                            answer: "兼容社区洛雪音源 (LX Music globalThis.lx) 与 MusicFree 插件 (module.exports) 的 .js 脚本。",
                        },
                        BackendFaqItem {
                            question: "下载的歌曲保存在哪里？",
                            answer: "默认保存至系统音乐目录的 AM-Light Downloads，可在下方下载管理卡片随时更改目录或定位文件。",
                        },
                    ],
                }
            }
            PlaybackBackend::ExternalSmtc => {
                let s1 = true;
                let s2 = self.smtc.active && !self.smtc.title.is_empty();
                let s3 = s2;
                let step1 = BackendOnboardingStep {
                    step_num: 1,
                    title: "准备与环境",
                    detail: i18n::translate_ui_text("已启用 Windows 系统媒体会话监听 (SMTC)")
                        .into_owned(),
                    status: OnboardingStepStatus::Completed,
                    action_label: None,
                    action: None,
                };
                let step2 = BackendOnboardingStep {
                    step_num: 2,
                    title: "启动外部播放",
                    detail: if s2 {
                        format!("{} — {}", self.smtc.title, self.smtc.artist)
                    } else {
                        i18n::translate_ui_text("在任意桌面播放器或浏览器中开始播放音乐")
                            .into_owned()
                    },
                    status: if s2 {
                        OnboardingStepStatus::Completed
                    } else {
                        OnboardingStepStatus::Active
                    },
                    action_label: None,
                    action: None,
                };
                let step3 = BackendOnboardingStep {
                    step_num: 3,
                    title: "曲库同步就绪",
                    detail: if s3 {
                        i18n::translate_ui_text("正在实时同步曲目信息、逐字歌词与音频可视化")
                            .into_owned()
                    } else {
                        i18n::translate_ui_text("检测到外部播放后自动展示封面、逐字歌词与频谱")
                            .into_owned()
                    },
                    status: if s3 {
                        OnboardingStepStatus::Completed
                    } else {
                        OnboardingStepStatus::Pending
                    },
                    action_label: None,
                    action: None,
                };
                BackendOnboardingPlan {
                    backend: be,
                    headline: "外部播放器接管引导",
                    ready: s1 && s2 && s3,
                    completed_steps: usize::from(s1) + usize::from(s2) + usize::from(s3),
                    steps: [step1, step2, step3],
                    primary_cta_label: None,
                    primary_cta_action: None,
                    faqs: vec![BackendFaqItem {
                        question: "为什么没有检测到正在播放的软件？",
                        answer: "请确认外部播放器已开启 Windows 系统媒体控制 (SMTC)，并处于正在播放状态。",
                    }],
                }
            }
        }
    }

    /// Concise live value summary rendered inside each Settings Home category card.
    pub(in crate::app_ui) fn settings_section_summary(&self, sec: SettingsSectionId) -> String {
        match sec {
            SettingsSectionId::General => {
                let language = i18n::translate_ui_text(self.settings.language.autonym());
                let close = match self.settings.close_window_action {
                    CloseWindowAction::Ask => "每次询问",
                    CloseWindowAction::MinimizeToTray => "最小化到托盘",
                    CloseWindowAction::Exit => "直接退出",
                };
                format!("{} · {}", language, i18n::translate_ui_text(close))
            }
            SettingsSectionId::Sources => {
                let (_, status_lbl, _) = self.active_backend_connection_status();
                format!(
                    "{} · {}",
                    i18n::translate_ui_text(self.settings.playback_backend.short_label()),
                    i18n::translate_ui_text(status_lbl)
                )
            }
            SettingsSectionId::Appearance => {
                let mode_zh = match self.settings.theme_mode {
                    AppThemeMode::Dark => "深色",
                    AppThemeMode::Light => "浅色",
                    AppThemeMode::System => "跟随系统",
                };
                let surf_zh = self.settings.effective_surface_style().label();
                format!(
                    "{} · {}",
                    i18n::translate_ui_text(mode_zh),
                    i18n::translate_ui_text(surf_zh)
                )
            }
            SettingsSectionId::Audio => {
                let dev = if self.settings.follow_system_default_output {
                    i18n::translate_ui_text("系统默认").into_owned()
                } else {
                    let pref_id = self.settings.preferred_output_device_id.trim();
                    let found = if !pref_id.is_empty() {
                        self.devices.iter().find(|d| d.id == pref_id)
                    } else {
                        None
                    };
                    if let Some(d) = found {
                        let name = d.name.trim();
                        if name.chars().count() > 14 {
                            let short: String = name.chars().take(13).collect();
                            format!("{short}…")
                        } else if !name.is_empty() {
                            name.to_string()
                        } else {
                            i18n::translate_ui_text("自定义设备").into_owned()
                        }
                    } else {
                        i18n::translate_ui_text("自定义设备").into_owned()
                    }
                };
                if self.settings.playback_backend == PlaybackBackend::AppleMusicNative
                    && self.settings.am_exclusive_enabled
                {
                    format!("{} · {dev}", i18n::translate_ui_text("独占输出"))
                } else {
                    let q_zh = if !self.audio_prefs.lossless_enabled {
                        "AAC"
                    } else if self.audio_prefs.streaming_audio_quality >= 20 {
                        "Hi-Res"
                    } else {
                        "无损"
                    };
                    format!("{} · {dev}", i18n::translate_ui_text(q_zh))
                }
            }
            SettingsSectionId::Lyrics => {
                let mode_zh = if self.settings.lyrics_auto_emphasis {
                    "自动强调"
                } else {
                    "逐字同步"
                };
                let dl_zh = if self.settings.desktop_lyrics_enabled {
                    "桌面歌词已开"
                } else {
                    "桌面歌词关闭"
                };
                format!(
                    "{} · {}",
                    i18n::translate_ui_text(mode_zh),
                    i18n::translate_ui_text(dl_zh)
                )
            }
            SettingsSectionId::Visualizer => {
                let cov_zh = if self.settings.motion_artwork_enabled {
                    "动态封面"
                } else {
                    "静态封面"
                };
                format!(
                    "{} · {}",
                    i18n::translate_ui_text(cov_zh),
                    i18n::translate_ui_text(self.settings.viz_fps_cap.label())
                )
            }
            SettingsSectionId::Performance => {
                let tier_zh = match self.settings.visual_render_tier {
                    VisualRenderTier::Lossless => "渲染：高",
                    VisualRenderTier::Balanced => "渲染：中",
                    VisualRenderTier::Eco => "渲染：低",
                };
                let cache_zh = if self.settings.page_cache_enabled {
                    "缓存已开启"
                } else {
                    "缓存已关闭"
                };
                format!(
                    "{} · {}",
                    i18n::translate_ui_text(tier_zh),
                    i18n::translate_ui_text(cache_zh)
                )
            }
            SettingsSectionId::Plugins => {
                if self.plugins_ui.effective_safe_mode().active {
                    i18n::translate_ui_text("安全模式已旁路").into_owned()
                } else {
                    let total = self.plugins_ui.plugins.len();
                    if total == 0 {
                        i18n::translate_ui_text("未安装插件").into_owned()
                    } else {
                        let enabled = self
                            .plugins_ui
                            .plugins
                            .iter()
                            .filter(|p| p.enabled)
                            .count();
                        format!("{} {enabled} / {total}", i18n::translate_ui_text("已启用"))
                    }
                }
            }
            SettingsSectionId::About => {
                if let Some(ref rel) = self.latest_release_info {
                    format!(
                        "v{APP_VERSION} · {} {}",
                        i18n::translate_ui_text("发现新版本"),
                        rel.tag
                    )
                } else {
                    format!(
                        "AM Light v{APP_VERSION} · {}",
                        i18n::translate_ui_text(if self.settings.auto_check_updates {
                            "自动检查更新"
                        } else {
                            "手动检查更新"
                        })
                    )
                }
            }
        }
    }

    /// Level 1 Settings Home: Playback Backend Switcher Card ONLY (no inline sub-page controls).
    pub(in crate::app_ui) fn draw_settings_home_backend_card(
        &mut self,
        r: &mut D2DRenderer,
        cx: f32,
        y: f32,
        cw: f32,
        view_h: f32,
    ) -> f32 {
        let active_be = self.settings.playback_backend;
        let active_bid = get_active_playback_backend_id();
        let active_is_plugin = active_bid.is_plugin();
        let plugin_backends = crate::plugins::bridge::list_active_plugin_backends();
        let plugin_row_extra_h = if plugin_backends.is_empty() {
            0.0f32
        } else {
            42.0f32
        };
        let be_accent = if active_is_plugin {
            plugin_backends
                .iter()
                .find(|(id, _, _, _)| *id == active_bid)
                .map(|(_, _, _, c)| *c)
                .unwrap_or_else(|| active_be.accent_color())
        } else {
            active_be.accent_color()
        };
        let is_light = Theme::is_light();
        let card_h = 152.0f32 + plugin_row_extra_h;
        let foot_h =
            if matches!(active_be, PlaybackBackend::AppleMusicWeb | PlaybackBackend::Spotify) {
                40.0f32
            } else {
                28.0f32
            };
        let sec_h = 27.0 + card_h + 6.0 + foot_h + 10.0;
        if y + sec_h >= -60.0 && y <= view_h + 60.0 {
            let cy = Self::draw_ipad_section_header(r, cx, y, cw, "播放后端切换");
            let card = RectF::new(cx, cy, cw, card_h);
            Self::draw_ipad_card_box(r, card, false);

            // Row 1: Streaming Platforms (5 symmetrical segments)
            let be_row1: [PlaybackBackend; 5] = [
                PlaybackBackend::AppleMusicNative,
                PlaybackBackend::AppleMusicWeb,
                PlaybackBackend::NetEase,
                PlaybackBackend::QQMusic,
                PlaybackBackend::KuGou,
            ];
            let row1_items: [(&str, bool, UiAction); 5] = std::array::from_fn(|i| {
                let be = be_row1[i];
                (
                    be.short_label(),
                    !active_is_plugin && active_be == be,
                    UiAction::SetPlaybackBackend(be),
                )
            });
            self.draw_ipad_segmented(
                r,
                RectF::new(cx + 16.0, cy + 10.0, cw - 32.0, 36.0),
                row1_items,
                11.8,
                false,
            );

            // Row 2: Local & NAS / Bilibili Audio / Spotify / Custom Source / External SMTC
            let be_row2: [PlaybackBackend; 5] = [
                PlaybackBackend::Local,
                PlaybackBackend::Bilibili,
                PlaybackBackend::Spotify,
                PlaybackBackend::CustomSource,
                PlaybackBackend::ExternalSmtc,
            ];
            let row2_items: [(&str, bool, UiAction); 5] = std::array::from_fn(|i| {
                let be = be_row2[i];
                (
                    be.short_label(),
                    !active_is_plugin && active_be == be,
                    UiAction::SetPlaybackBackend(be),
                )
            });
            self.draw_ipad_segmented(
                r,
                RectF::new(cx + 16.0, cy + 52.0, cw - 32.0, 36.0),
                row2_items,
                11.8,
                false,
            );

            if !plugin_backends.is_empty() {
                let mut px = cx + 16.0;
                let py = cy + 96.0;
                let max_x = cx + cw - 16.0;
                for (bid, _pid, name, accent) in &plugin_backends {
                    let tw = r.measure_single_line_text_width(name, 11.8, 550).ceil();
                    let pw = (tw + 26.0).clamp(72.0, 180.0);
                    if px + pw > max_x && px > cx + 16.0 {
                        break;
                    }
                    let pill_r = RectF::new(px, py, pw.min(max_x - px), 30.0);
                    let selected = *bid == active_bid;
                    self.draw_ipad_pill_btn(
                        r,
                        pill_r,
                        name,
                        selected.then_some(*accent),
                        false,
                        Some(UiAction::SelectPluginBackend(*bid)),
                    );
                    px += pill_r.w + 8.0;
                }
            }

            Self::draw_ipad_divider(r, cx, cw, cy + 98.0 + plugin_row_extra_h);

            // Row 3: Live active backend connection status pill + one-click jump into Sources sub-page
            let (ready, status_lbl, detail) = self.active_backend_connection_status();
            let row_y = cy + 98.0 + plugin_row_extra_h;
            let row_h = 54.0;

            let badge_txt = i18n::translate_ui_text(status_lbl);
            let badge_text_w = r.measure_single_line_text_width(&badge_txt, 11.2, 600);
            let badge_w = (badge_text_w + 26.0).clamp(62.0, 124.0);
            let badge_r = RectF::new(cx + 18.0, row_y + (row_h - 24.0) * 0.5, badge_w, 24.0);
            let (dot_col, pill_bg, pill_border, pill_fg) = if ready {
                (
                    Theme::signal_green(),
                    Theme::signal_green().with_alpha(if is_light { 0.12 } else { 0.18 }),
                    Theme::signal_green().with_alpha(if is_light { 0.30 } else { 0.42 }),
                    if is_light {
                        Color::rgb(21, 128, 61)
                    } else {
                        Color::rgb(134, 239, 172)
                    },
                )
            } else {
                (
                    Theme::signal_amber(),
                    Theme::signal_amber().with_alpha(if is_light { 0.13 } else { 0.18 }),
                    Theme::signal_amber().with_alpha(if is_light { 0.34 } else { 0.44 }),
                    if is_light {
                        Color::rgb(161, 98, 7)
                    } else {
                        Color::rgb(253, 224, 71)
                    },
                )
            };
            r.fill_rounded_rect(badge_r, 12.0, pill_bg);
            r.stroke_rounded_rect(badge_r, 12.0, pill_border, 1.0);
            r.fill_circle(badge_r.x + 11.0, badge_r.center_y(), 3.2, dot_col);
            r.draw_text(
                status_lbl,
                RectF::new(badge_r.x + 18.0, badge_r.y, badge_r.w - 22.0, badge_r.h),
                11.2,
                600,
                pill_fg,
                TextAlign::Left,
                true,
                false,
            );

            let detail_x = badge_r.right() + 10.0;
            let detail_w = if self.settings_window_view {
                (cx + cw - detail_x - 18.0).max(80.0)
            } else {
                let cta_lbl = if ready {
                    "账号与配置"
                } else {
                    "去登录 / 配置"
                };
                let cta_w = if ready { 96.0f32 } else { 112.0f32 };
                let cta_r = RectF::new(
                    cx + cw - 18.0 - cta_w,
                    row_y + (row_h - 30.0) * 0.5,
                    cta_w,
                    30.0,
                );
                self.draw_ipad_pill_btn(
                    r,
                    cta_r,
                    cta_lbl,
                    (!ready).then_some(be_accent),
                    false,
                    Some(UiAction::SettingsJumpSection(SettingsSectionId::Sources)),
                );
                (cta_r.x - 10.0 - detail_x).max(80.0)
            };
            r.draw_text(
                &detail,
                RectF::new(detail_x, row_y, detail_w, row_h),
                12.4,
                400,
                if is_light {
                    Theme::text_secondary()
                } else {
                    Color::rgba(255, 255, 255, 0.68)
                },
                TextAlign::Left,
                true,
                false,
            );

            Self::draw_ipad_section_footer(
                r,
                cx,
                cy + card_h,
                cw,
                active_be.description(),
                foot_h,
            );
        }
        y + sec_h
    }

    /// Level 1 Settings Home: 2-Column Bento Grid of Category Cards covering every settings domain.
    pub(in crate::app_ui) fn draw_settings_home_category_grid(
        &mut self,
        r: &mut D2DRenderer,
        cx: f32,
        y: f32,
        cw: f32,
        view_h: f32,
    ) -> f32 {
        let cy = Self::draw_ipad_section_header(r, cx, y, cw, "设置分类");
        let (rects, grid_h) = SettingsNavState::compute_category_grid_layout(cx, cy, cw);
        self.settings_nav.sync_category_grid_layout(rects, grid_h);

        let guard_y = self.settings_top_guard_y();
        let is_light = Theme::is_light();
        let allow_shadow = is_light && self.surface_style() != UiSurfaceStyle::FrostedGlass;
        let (backend_ready, _, _) = self.active_backend_connection_status();

        for &sec in &SettingsSectionId::HOME_ORDER {
            let card = rects[sec.index()];
            if card.bottom() < -40.0 || card.y > view_h + 40.0 {
                continue;
            }
            let hov =
                self.mouse_pos.1 >= guard_y && card.contains(self.mouse_pos.0, self.mouse_pos.1);
            let pressed = hov && self.mouse_down;
            let key = fnv1a_hover_key("settings_cat", sec.short_title());
            let hov_t = self.eval_hover_alpha(key, hov);

            if allow_shadow {
                r.draw_light_ambient_shadow(
                    card,
                    SETTINGS_HOME_CARD_RADIUS,
                    0.0,
                    0.0,
                    0.58 + 0.18 * hov_t,
                );
            }

            let base_fill = Theme::card_surface();
            let hover_fill = if is_light {
                if pressed {
                    Color::rgba(235, 239, 246, 0.98)
                } else {
                    Color::rgba(255, 255, 255, 1.0)
                }
            } else if pressed {
                Color::rgba(46, 46, 54, 0.96)
            } else {
                Color::rgba(38, 38, 45, 0.94)
            };
            let fill = if pressed {
                hover_fill
            } else {
                base_fill.lerp(hover_fill, hov_t)
            };
            let rim = Theme::card_border().lerp(
                Theme::ink(if is_light { 0.16 } else { 0.18 }),
                hov_t,
            );
            r.fill_rounded_rect(card, SETTINGS_HOME_CARD_RADIUS, fill);
            r.stroke_rounded_rect(card, SETTINGS_HOME_CARD_RADIUS, rim, 1.0);

            // Left tinted squircle icon chip
            let chip_sz = 38.0f32;
            let chip = RectF::new(
                card.x + 15.0,
                card.center_y() - chip_sz * 0.5,
                chip_sz,
                chip_sz,
            );
            let accent = sec.badge_accent(is_light);
            r.fill_rounded_rect(
                chip,
                11.0,
                accent.with_alpha(if is_light {
                    0.11 + 0.05 * hov_t
                } else {
                    0.16 + 0.06 * hov_t
                }),
            );
            let icon_sz = 17.5f32;
            r.draw_icon(
                sec.icon(),
                RectF::new(
                    chip.center_x() - icon_sz * 0.5,
                    chip.center_y() - icon_sz * 0.5,
                    icon_sz,
                    icon_sz,
                ),
                accent,
            );

            // Title + concise live value summary
            let tx = chip.right() + 13.0;
            let right_reserve = 32.0;
            let tw = (card.right() - right_reserve - tx).max(40.0);
            r.draw_text(
                sec.full_title(),
                RectF::new(tx, card.center_y() - 19.0, tw, 20.0),
                14.5,
                600,
                Theme::text_primary(),
                TextAlign::Left,
                true,
                false,
            );
            let sub = self.settings_section_summary(sec);
            let sub_col = if sec == SettingsSectionId::About && self.latest_release_info.is_some()
            {
                Theme::signal_green()
            } else if sec == SettingsSectionId::Plugins
                && self.plugins_ui.effective_safe_mode().active
            {
                Theme::signal_amber()
            } else if is_light {
                Theme::text_secondary()
            } else {
                Color::rgba(255, 255, 255, 0.62)
            };
            r.draw_text(
                &sub,
                RectF::new(tx, card.center_y() + 2.0, tw, 17.0),
                11.8,
                400,
                sub_col,
                TextAlign::Left,
                true,
                false,
            );

            // Subtle amber dot indicator on Sources when active backend needs setup
            if sec == SettingsSectionId::Sources && !backend_ready {
                r.fill_circle(
                    card.right() - 34.0,
                    card.center_y(),
                    3.6,
                    Theme::signal_amber(),
                );
            }

            // Right chevron
            r.draw_icon(
                SfIcon::ChevronRight,
                RectF::new(card.right() - 24.0, card.center_y() - 6.5, 13.0, 13.0),
                Theme::ink(0.32 + 0.34 * hov_t),
            );

            self.hit_regions.push(HitRegion {
                rect: card,
                action: UiAction::SettingsJumpSection(sec),
            });
        }

        cy + grid_h
    }

    /// Level 2 Settings Sub-Page Header: `< 设置` pill back button + category icon & bold title.
    pub(in crate::app_ui) fn draw_settings_subpage_header(
        &mut self,
        r: &mut D2DRenderer,
        subpage: SettingsSectionId,
        cx: f32,
        y: f32,
        cw: f32,
        view_h: f32,
    ) -> f32 {
        let sec_h = SETTINGS_SUBPAGE_HEADER_H + 10.0;
        if y + sec_h >= -40.0 && y <= view_h + 40.0 {
            let is_light = Theme::is_light();
            let guard_y = self.settings_top_guard_y();

            // `< 设置` capsule back button
            let back_txt = i18n::translate_ui_text("设置");
            let back_tw = r.measure_single_line_text_width(&back_txt, 13.2, 600);
            let back_w = (back_tw + 36.0).clamp(74.0, 136.0);
            let back_r = RectF::new(cx, y + (SETTINGS_SUBPAGE_HEADER_H - 32.0) * 0.5, back_w, 32.0);
            let hov = self.mouse_pos.1 >= guard_y
                && back_r.contains(self.mouse_pos.0, self.mouse_pos.1);
            let pressed = hov && self.mouse_down;
            let hov_t = self.eval_hover_alpha(fnv1a_hover_key("settings_back", "root"), hov);

            let pill_bg = if is_light {
                if pressed {
                    Color::rgba(226, 232, 240, 0.96)
                } else {
                    Color::rgba(238, 242, 247, 0.92).lerp(Color::rgb(255, 255, 255), hov_t)
                }
            } else if pressed {
                Color::rgba(255, 255, 255, 0.16)
            } else {
                Color::rgba(255, 255, 255, 0.08 + 0.06 * hov_t)
            };
            let pill_border = if is_light {
                Color::rgba(148, 163, 184, 0.28 + 0.10 * hov_t)
            } else {
                Color::rgba(255, 255, 255, 0.12 + 0.08 * hov_t)
            };
            r.fill_rounded_rect(back_r, 16.0, pill_bg);
            r.stroke_rounded_rect(back_r, 16.0, pill_border, 1.0);
            r.draw_icon(
                SfIcon::ChevronLeft,
                RectF::new(back_r.x + 10.0, back_r.center_y() - 6.0, 12.0, 12.0),
                Theme::text_primary(),
            );
            r.draw_text(
                "设置",
                RectF::new(back_r.x + 25.0, back_r.y, back_r.w - 31.0, back_r.h),
                13.2,
                600,
                Theme::text_primary(),
                TextAlign::Left,
                true,
                false,
            );
            self.hit_regions.push(HitRegion {
                rect: back_r,
                action: UiAction::SettingsNavigateRoot,
            });

            // Small tinted icon chip + sub-page title
            let chip_sz = 28.0f32;
            let chip = RectF::new(
                back_r.right() + 14.0,
                y + (SETTINGS_SUBPAGE_HEADER_H - chip_sz) * 0.5,
                chip_sz,
                chip_sz,
            );
            let accent = subpage.badge_accent(is_light);
            r.fill_rounded_rect(
                chip,
                8.5,
                accent.with_alpha(if is_light { 0.12 } else { 0.18 }),
            );
            r.draw_icon(
                subpage.icon(),
                RectF::new(chip.center_x() - 7.5, chip.center_y() - 7.5, 15.0, 15.0),
                accent,
            );

            let title_x = chip.right() + 10.0;
            let title_w = (cx + cw - title_x).max(80.0);
            r.draw_text(
                subpage.full_title(),
                RectF::new(title_x, y, title_w, SETTINGS_SUBPAGE_HEADER_H),
                19.5,
                700,
                Theme::text_primary(),
                TextAlign::Left,
                true,
                false,
            );
        }
        y + sec_h
    }

    /// Unified 3-step visual Login & Setup Onboarding Guide card rendered at top of `Sources` sub-page.
    pub(in crate::app_ui) fn draw_backend_onboarding_guide_card(
        &mut self,
        r: &mut D2DRenderer,
        cx: f32,
        y: f32,
        cw: f32,
        view_h: f32,
    ) -> f32 {
        let plan = self.build_backend_onboarding_plan();
        let faq_open = self
            .settings_nav
            .is_disclosure_open(SettingsDisclosureSection::OnboardingFaq);
        let is_light = Theme::is_light();
        let accent = plan.backend.accent_color();

        let header_h = 44.0f32;
        let stepper_h = 74.0f32;
        let callout_h = if plan.ready { 46.0f32 } else { 66.0f32 };
        let faq_hdr_h = if plan.faqs.is_empty() { 0.0f32 } else { 44.0f32 };
        let faq_body_h = if faq_open && !plan.faqs.is_empty() {
            (plan.faqs.len() as f32) * 62.0 + 6.0
        } else {
            0.0f32
        };
        let card_h = header_h + stepper_h + callout_h + faq_hdr_h + faq_body_h;
        let sec_h = card_h + 18.0;

        if y + sec_h >= -60.0 && y <= view_h + 60.0 {
            let card = RectF::new(cx, y, cw, card_h);
            Self::draw_ipad_card_box(r, card, false);
            let mut py = y;

            // Header: Headline + live progress pill (`已完成 N/3 步` or `已全部就绪`)
            r.draw_text(
                plan.headline,
                RectF::new(cx + 18.0, py, (cw - 170.0).max(120.0), header_h),
                14.5,
                600,
                Theme::text_primary(),
                TextAlign::Left,
                true,
                false,
            );
            let prog_txt = if plan.ready {
                i18n::translate_ui_text("已全部就绪").into_owned()
            } else {
                format!(
                    "{} {}/3",
                    i18n::translate_ui_text("配置进度"),
                    plan.completed_steps
                )
            };
            let prog_tw = r.measure_single_line_text_width(&prog_txt, 11.2, 600);
            let prog_w = (prog_tw + 20.0).clamp(70.0, 148.0);
            let prog_r = RectF::new(
                cx + cw - 18.0 - prog_w,
                py + (header_h - 24.0) * 0.5,
                prog_w,
                24.0,
            );
            let (p_bg, p_fg) = if plan.ready {
                (
                    Theme::signal_green().with_alpha(if is_light { 0.13 } else { 0.20 }),
                    if is_light {
                        Color::rgb(21, 128, 61)
                    } else {
                        Color::rgb(134, 239, 172)
                    },
                )
            } else {
                (
                    accent.with_alpha(if is_light { 0.12 } else { 0.20 }),
                    if is_light { accent } else { Theme::text_primary() },
                )
            };
            r.fill_rounded_rect(prog_r, 12.0, p_bg);
            r.draw_text(
                &prog_txt,
                prog_r,
                11.2,
                600,
                p_fg,
                TextAlign::Center,
                true,
                false,
            );
            py += header_h;
            Self::draw_ipad_divider(r, cx, cw, py);

            // 3-Step Visual Horizontal Stepper (`1. 准备与环境` -> `2. 账号授权登录` -> `3. 曲库同步就绪`)
            let step_cy = py + 24.0;
            let node_r = 12.0f32;
            let col_w = (cw - 36.0) / 3.0;
            let centers = [
                cx + 18.0 + col_w * 0.5,
                cx + 18.0 + col_w * 1.5,
                cx + 18.0 + col_w * 2.5,
            ];

            // Connecting progress lines
            for i in 0..2 {
                let x0 = centers[i] + node_r + 6.0;
                let x1 = centers[i + 1] - node_r - 6.0;
                if x1 > x0 {
                    let line_col = if plan.steps[i].status == OnboardingStepStatus::Completed {
                        Theme::signal_green().with_alpha(0.65)
                    } else {
                        Theme::ink(0.14)
                    };
                    r.draw_line(x0, step_cy, x1, step_cy, line_col, 2.0);
                }
            }

            for (i, step) in plan.steps.iter().enumerate() {
                let ncx = centers[i];
                match step.status {
                    OnboardingStepStatus::Completed => {
                        r.fill_circle(ncx, step_cy, node_r, Theme::signal_green());
                        r.draw_icon(
                            SfIcon::Check,
                            RectF::new(ncx - 6.0, step_cy - 6.0, 12.0, 12.0),
                            Color::rgb(255, 255, 255),
                        );
                    }
                    OnboardingStepStatus::Active => {
                        r.fill_circle(
                            ncx,
                            step_cy,
                            node_r,
                            accent.with_alpha(if is_light { 0.14 } else { 0.24 }),
                        );
                        r.stroke_circle(ncx, step_cy, node_r, accent, 1.8);
                        r.draw_mono_text(
                            &step.step_num.to_string(),
                            RectF::new(ncx - node_r, step_cy - node_r, node_r * 2.0, node_r * 2.0),
                            12.0,
                            700,
                            if is_light {
                                accent
                            } else {
                                Color::rgb(255, 255, 255)
                            },
                            TextAlign::Center,
                            true,
                        );
                    }
                    OnboardingStepStatus::Pending => {
                        r.fill_circle(ncx, step_cy, node_r, Theme::control_fill());
                        r.stroke_circle(ncx, step_cy, node_r, Theme::ink(0.16), 1.0);
                        r.draw_mono_text(
                            &step.step_num.to_string(),
                            RectF::new(ncx - node_r, step_cy - node_r, node_r * 2.0, node_r * 2.0),
                            11.8,
                            500,
                            Theme::text_muted(),
                            TextAlign::Center,
                            true,
                        );
                    }
                }
                let lbl_col = match step.status {
                    OnboardingStepStatus::Completed => Theme::text_primary(),
                    OnboardingStepStatus::Active => Theme::text_primary(),
                    OnboardingStepStatus::Pending => Theme::text_muted(),
                };
                r.draw_text(
                    step.title,
                    RectF::new(ncx - col_w * 0.48, step_cy + node_r + 7.0, col_w * 0.96, 18.0),
                    12.0,
                    if step.status == OnboardingStepStatus::Active {
                        600
                    } else {
                        500
                    },
                    lbl_col,
                    TextAlign::Center,
                    true,
                    false,
                );
            }
            py += stepper_h;

            // Active Step Callout Box (or calm Ready status strip)
            if plan.ready {
                let banner = RectF::new(cx + 16.0, py + 2.0, cw - 32.0, 34.0);
                r.fill_rounded_rect(
                    banner,
                    10.0,
                    Theme::signal_green().with_alpha(if is_light { 0.09 } else { 0.14 }),
                );
                r.draw_icon(
                    SfIcon::Check,
                    RectF::new(banner.x + 12.0, banner.center_y() - 6.0, 12.0, 12.0),
                    Theme::signal_green(),
                );
                r.draw_text(
                    "全部配置步骤已完成，可直接浏览曲库与畅听播放。",
                    RectF::new(banner.x + 30.0, banner.y, banner.w - 40.0, banner.h),
                    12.2,
                    500,
                    if is_light {
                        Color::rgb(21, 128, 61)
                    } else {
                        Color::rgb(134, 239, 172)
                    },
                    TextAlign::Left,
                    true,
                    false,
                );
            } else {
                let active_step = plan
                    .steps
                    .iter()
                    .find(|s| s.status == OnboardingStepStatus::Active)
                    .unwrap_or(&plan.steps[1]);
                let box_r = RectF::new(cx + 16.0, py + 2.0, cw - 32.0, 54.0);
                r.fill_rounded_rect(
                    box_r,
                    11.0,
                    if is_light {
                        Color::rgba(238, 242, 247, 0.72)
                    } else {
                        Color::rgba(255, 255, 255, 0.05)
                    },
                );
                r.stroke_rounded_rect(box_r, 11.0, accent.with_alpha(0.28), 1.0);

                let cta_w = if let Some(lbl) = plan.primary_cta_label {
                    let tw = r.measure_single_line_text_width(&i18n::translate_ui_text(lbl), 12.0, 600);
                    (tw + 28.0).clamp(92.0, 168.0)
                } else {
                    0.0
                };
                if let (Some(lbl), Some(act)) = (plan.primary_cta_label, plan.primary_cta_action.clone()) {
                    let cta_r = RectF::new(
                        box_r.right() - 12.0 - cta_w,
                        box_r.center_y() - 15.0,
                        cta_w,
                        30.0,
                    );
                    self.draw_ipad_pill_btn(r, cta_r, lbl, Some(accent), false, Some(act));
                }
                let text_right = if cta_w > 0.0 {
                    box_r.right() - 22.0 - cta_w
                } else {
                    box_r.right() - 14.0
                };
                let tx = box_r.x + 14.0;
                let tw = (text_right - tx).max(100.0);
                let step_heading = format!(
                    "{} {}. {}",
                    i18n::translate_ui_text("当前步骤"),
                    active_step.step_num,
                    i18n::translate_ui_text(active_step.title)
                );
                r.draw_text(
                    &step_heading,
                    RectF::new(tx, box_r.y + 7.0, tw, 18.0),
                    12.6,
                    600,
                    Theme::text_primary(),
                    TextAlign::Left,
                    true,
                    false,
                );
                r.draw_text(
                    &active_step.detail,
                    RectF::new(tx, box_r.y + 26.0, tw, 24.0),
                    11.6,
                    400,
                    Theme::text_secondary(),
                    TextAlign::Left,
                    true,
                    false,
                );
            }
            py += callout_h;

            // Expandable Troubleshooting FAQ
            if !plan.faqs.is_empty() {
                Self::draw_ipad_divider(r, cx, cw, py);
                self.draw_ipad_value_row(
                    r,
                    RectF::new(cx, py, cw, faq_hdr_h),
                    "常见问题与排查",
                    if faq_open { "收起" } else { "展开帮助" },
                    Some(if faq_open {
                        SfIcon::ChevronDown
                    } else {
                        SfIcon::ChevronRight
                    }),
                    Some(UiAction::ToggleSettingsDisclosure(
                        SettingsDisclosureSection::OnboardingFaq,
                    )),
                );
                py += faq_hdr_h;

                if faq_open {
                    for faq in &plan.faqs {
                        Self::draw_ipad_divider(r, cx, cw, py);
                        r.draw_text(
                            faq.question,
                            RectF::new(cx + 18.0, py + 7.0, cw - 36.0, 19.0),
                            12.6,
                            600,
                            Theme::text_primary(),
                            TextAlign::Left,
                            true,
                            false,
                        );
                        r.draw_text(
                            faq.answer,
                            RectF::new(cx + 18.0, py + 27.0, cw - 36.0, 32.0),
                            11.5,
                            400,
                            Theme::text_secondary(),
                            TextAlign::Left,
                            false,
                            true,
                        );
                        py += 62.0;
                    }
                }
            }
        }

        y + sec_h
    }

    /// Dedicated merge anchor inside `Sources` sub-page for Custom Audio Sources (`custom-source` branch).
    #[inline]
    pub(in crate::app_ui) fn draw_settings_custom_sources_hook(
        &mut self,
        r: &mut D2DRenderer,
        cx: f32,
        y: f32,
        cw: f32,
        view_h: f32,
    ) -> f32 {
        if self.settings.playback_backend != PlaybackBackend::CustomSource {
            self.draw_custom_sources_section(r, cx, y, cw, view_h)
        } else {
            y
        }
    }

    /// Dedicated merge anchor height inside `Appearance` sub-page for FrostedGlass Opacity & Resolution.
    #[inline]
    pub(in crate::app_ui) const fn settings_frosted_opacity_hook_height(
        surface_style: UiSurfaceStyle,
    ) -> f32 {
        if matches!(surface_style, UiSurfaceStyle::FrostedGlass) {
            Self::FROSTED_GLASS_OPACITY_ROW_H
                + Self::FROSTED_GLASS_RESOLUTION_ROW_H
                + Self::FROSTED_GLASS_BORDER_ROW_H * 2.0
        } else {
            0.0
        }
    }

    /// Dedicated merge anchor inside `Appearance` sub-page right beneath `表面材质` for FrostedGlass Opacity, Resolution & Border Tone.
    #[inline]
    pub(in crate::app_ui) fn draw_settings_frosted_opacity_hook(
        &mut self,
        r: &mut D2DRenderer,
        cx: f32,
        mut py: f32,
        cw: f32,
        surface_style: UiSurfaceStyle,
    ) -> f32 {
        if matches!(surface_style, UiSurfaceStyle::FrostedGlass) {
            py = self.draw_frosted_glass_opacity_slider_row(r, cx, py, cw);
            Self::draw_ipad_divider(r, cx, cw, py);
            py = self.draw_frosted_glass_resolution_slider_row(r, cx, py, cw);
            Self::draw_ipad_divider(r, cx, cw, py);
            py = self.draw_frosted_glass_border_tone_rows(r, cx, py, cw);
            Self::draw_ipad_divider(r, cx, cw, py);
        }
        py
    }
}
