use once_cell::sync::Lazy;
use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU8, Ordering};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub enum AppLanguage {
    #[default]
    Auto,
    ZhCn,
    ZhTw,
    En,
    Ja,
    Ko,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ResolvedLang {
    ZhCn = 0,
    ZhTw = 1,
    En = 2,
    Ja = 3,
    Ko = 4,
}

impl AppLanguage {
    pub const ALL: [AppLanguage; 6] = [
        AppLanguage::Auto,
        AppLanguage::ZhCn,
        AppLanguage::ZhTw,
        AppLanguage::En,
        AppLanguage::Ja,
        AppLanguage::Ko,
    ];

    /// Native autonym displayed on the language selector pill so users of any locale can
    /// always recognize and switch back to their own language immediately.
    pub fn autonym(self) -> &'static str {
        match self {
            Self::Auto => "Auto",
            Self::ZhCn => "简体中文",
            Self::ZhTw => "繁體中文",
            Self::En => "English",
            Self::Ja => "日本語",
            Self::Ko => "한국어",
        }
    }

    pub fn resolve(self) -> ResolvedLang {
        match self {
            Self::Auto => detect_system_language(),
            Self::ZhCn => ResolvedLang::ZhCn,
            Self::ZhTw => ResolvedLang::ZhTw,
            Self::En => ResolvedLang::En,
            Self::Ja => ResolvedLang::Ja,
            Self::Ko => ResolvedLang::Ko,
        }
    }

    fn to_u8(self) -> u8 {
        match self {
            Self::Auto => 0,
            Self::ZhCn => 1,
            Self::ZhTw => 2,
            Self::En => 3,
            Self::Ja => 4,
            Self::Ko => 5,
        }
    }

    fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::ZhCn,
            2 => Self::ZhTw,
            3 => Self::En,
            4 => Self::Ja,
            5 => Self::Ko,
            _ => Self::Auto,
        }
    }
}

impl ResolvedLang {
    pub fn am_api_locale(self) -> &'static str {
        match self {
            Self::ZhCn => "zh-Hans-CN",
            Self::ZhTw => "zh-Hant-TW",
            Self::En => "en-US",
            Self::Ja => "ja-JP",
            Self::Ko => "ko-KR",
        }
    }

    fn idx(self) -> Option<usize> {
        match self {
            Self::ZhCn => None,
            Self::ZhTw => Some(0),
            Self::En => Some(1),
            Self::Ja => Some(2),
            Self::Ko => Some(3),
        }
    }

    fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::ZhTw,
            2 => Self::En,
            3 => Self::Ja,
            4 => Self::Ko,
            _ => Self::ZhCn,
        }
    }
}

#[cfg(target_os = "windows")]
extern "system" {
    fn GetUserDefaultUILanguage() -> u16;
}

pub fn detect_system_language() -> ResolvedLang {
    #[cfg(target_os = "windows")]
    {
        let lang_id = unsafe { GetUserDefaultUILanguage() };
        map_win32_langid(lang_id)
    }
    #[cfg(not(target_os = "windows"))]
    {
        ResolvedLang::En
    }
}

/// Maps a Win32 `LANGID` returned by `GetUserDefaultUILanguage()` to a supported `ResolvedLang`.
pub fn map_win32_langid(lang_id: u16) -> ResolvedLang {
    let primary = lang_id & 0x03FF;
    let sub = (lang_id >> 10) & 0x003F;
    match primary {
        0x04 => {
            // Chinese: sublang 0x01 (TW), 0x03 (HK), 0x05 (MO) -> Traditional; 0x02 (CN), 0x04 (SG) -> Simplified
            match sub {
                0x01 | 0x03 | 0x05 => ResolvedLang::ZhTw,
                _ => ResolvedLang::ZhCn,
            }
        }
        0x11 => ResolvedLang::Ja,
        0x12 => ResolvedLang::Ko,
        _ => ResolvedLang::En,
    }
}

static ACTIVE_APP_LANG: AtomicU8 = AtomicU8::new(0); // AppLanguage::Auto
static ACTIVE_RESOLVED_LANG: AtomicU8 = AtomicU8::new(255); // 255 = uninitialized

pub fn set_active_language(lang: AppLanguage) {
    ACTIVE_APP_LANG.store(lang.to_u8(), Ordering::Release);
    ACTIVE_RESOLVED_LANG.store(lang.resolve() as u8, Ordering::Release);
}

#[inline]
pub fn active_language() -> AppLanguage {
    AppLanguage::from_u8(ACTIVE_APP_LANG.load(Ordering::Acquire))
}

#[inline]
pub fn active_resolved_language() -> ResolvedLang {
    let v = ACTIVE_RESOLVED_LANG.load(Ordering::Acquire);
    if v == 255 {
        let resolved = AppLanguage::Auto.resolve();
        ACTIVE_RESOLVED_LANG.store(resolved as u8, Ordering::Release);
        resolved
    } else {
        ResolvedLang::from_u8(v)
    }
}

pub fn am_api_locale() -> &'static str {
    active_resolved_language().am_api_locale()
}

/// Exact UI dictionary: Simplified Chinese key -> `[Traditional Chinese, English, Japanese, Korean]`.
static EXACT_TABLE: Lazy<HashMap<&'static str, [&'static str; 4]>> = Lazy::new(|| {
    let entries: &[(&'static str, [&'static str; 4])] = &[
        // --- Sidebar & Navigation ---
        ("主页", ["首頁", "Home", "ホーム", "홈"]),
        ("新发现", ["新發現", "New", "見つける", "새로운 음악"]),
        ("广播", ["廣播", "Radio", "ラジオ", "라디오"]),
        ("可视化", ["視覺化", "Visualizer", "ビジュアライザ", "시각화"]),
        ("搜索", ["搜尋", "Search", "検索", "검색"]),
        ("资料库", ["資料庫", "Library", "ライブラリ", "보관함"]),
        ("最近添加", ["最近加入", "Recently Added", "最近追加した項目", "최근 추가된 항목"]),
        ("艺人", ["藝人", "Artists", "アーティスト", "아티스트"]),
        ("专辑", ["專輯", "Albums", "アルバム", "앨범"]),
        ("歌曲", ["歌曲", "Songs", "曲", "노래"]),
        ("专属推荐", ["專屬推薦", "Made For You", "あなたにおすすめ", "맞춤 추천"]),
        ("已下载", ["已下載", "Downloaded", "ダウンロード済み", "다운로드됨"]),
        ("播放列表", ["播放清單", "Playlists", "プレイリスト", "플레이리스트"]),
        ("所有播放列表", ["所有播放清單", "All Playlists", "すべてのプレイリスト", "모든 플레이리스트"]),
        ("设置", ["設定", "Settings", "設定", "설정"]),
        ("编辑", ["編輯", "Edit", "編集", "편집"]),
        ("完成", ["完成", "Done", "完了", "완료"]),
        ("取消", ["取消", "Cancel", "キャンセル", "취소"]),
        ("收起", ["收起", "Hide", "閉じる", "접기"]),
        ("返回网格", ["返回網格", "Back to Grid", "グリッドへ戻る", "그리드로 돌아가기"]),

        // --- Backend Headings & Labels ---
        ("播放后端与音乐源", ["播放後端與音樂源", "Playback Backend & Music Source", "再生バックエンドと音源", "재생 백엔드 및 음원"]),
        ("界面语言", ["介面語言", "Language", "言語", "언어"]),
        ("跟随系统自动识别语言，或手动切换界面显示语言（立即生效）", [
            "跟隨系統自動識別語言，或手動切換介面顯示語言（立即生效）",
            "Follow OS locale automatically or switch UI language instantly without restarting",
            "OSの言語に自動追従、または再起動なしで表示言語を即時切替",
            "시스템 언어를 자동으로 따르거나 재시작 없이 UI 언어를 즉시 전환합니다"
        ]),
        ("Apple Music 原生", ["Apple Music 原生", "Apple Music Native", "Apple Music ネイティブ", "Apple Music 네이티브"]),
        ("Apple Music 网页", ["Apple Music 網頁", "Apple Music Web", "Apple Music Web", "Apple Music 웹"]),
        ("Apple Music 网页版", ["Apple Music 網頁版", "Apple Music Web", "Apple Music Web", "Apple Music 웹"]),
        ("AM 网页 (不推荐)", ["AM 網頁 (不推薦)", "AM Web (Not Rec.)", "AM Web (非推奨)", "AM 웹 (비권장)"]),
        ("Apple Music 网页版 (不推荐)", ["Apple Music 網頁版 (不推薦)", "Apple Music Web (Not Recommended)", "Apple Music Web (非推奨)", "Apple Music 웹 (비권장)"]),
        ("网易云音乐", ["網易雲音樂", "NetEase Cloud", "NetEase Music", "넷이즈 클라우드"]),
        ("QQ 音乐", ["QQ 音樂", "QQ Music", "QQ Music", "QQ 뮤직"]),
        ("酷狗音乐", ["酷狗音樂", "KuGou Music", "KuGou Music", "쿠거우 뮤직"]),
        ("酷狗逐字", ["酷狗逐字", "KuGou KRC", "KuGou KRC", "쿠거우 KRC"]),
        ("酷狗电台", ["酷狗電台", "KuGou Radio", "KuGou ラジオ", "쿠거우 라디오"]),
        ("酷狗音乐电台", ["酷狗音樂電台", "KuGou Radio", "KuGou ラジオ", "쿠거우 라디오"]),
        ("酷狗音乐 · 推荐主页", ["酷狗音樂 · 推薦首頁", "KuGou · Home", "KuGou · ホーム", "쿠거우 · 홈"]),
        ("酷狗音乐账号与音质", ["酷狗音樂帳號與音質", "KuGou Account & Quality", "KuGou アカウントと音質", "쿠거우 계정 및 음질"]),
        ("酷狗账号", ["酷狗帳號", "KuGou Account", "KuGou アカウント", "쿠거우 계정"]),
        ("酷狗音乐音质", ["酷狗音樂音質", "KuGou Quality", "KuGou 音質", "쿠거우 음질"]),
        ("酷狗音乐登录引导", ["酷狗音樂登入引導", "KuGou Sign-In Guide", "KuGou ログインガイド", "쿠거우 로그인 안내"]),
        ("酷狗网页端", ["酷狗網頁端", "KuGou Web", "KuGou Web", "쿠거우 웹"]),
        ("酷狗音乐 · 设置", ["酷狗音樂 · 設定", "KuGou · Settings", "KuGou · 設定", "쿠거우 · 설정"]),
        ("外置 SMTC", ["外置 SMTC", "External SMTC", "外部 SMTC", "외부 SMTC"]),
        ("外置媒体接管", ["外置媒體接管", "External Media", "外部メディア連携", "외부 미디어 연동"]),
        ("网易云 · 发现主页", ["網易雲 · 探索首頁", "NetEase · Home", "NetEase · ホーム", "넷이즈 · 홈"]),
        ("QQ 音乐 · 推荐主页", ["QQ 音樂 · 推薦首頁", "QQ Music · Home", "QQ Music · ホーム", "QQ 뮤직 · 홈"]),
        ("新碟与热歌广场", ["新碟與熱歌廣場", "New Releases & Hot", "新譜と人気チャート", "신곡 및 인기 차트"]),
        ("新碟首发与广场", ["新碟首發與廣場", "New Albums & Plaza", "新着アルバム", "최신 앨범"]),
        ("私人 FM 与电台", ["私人 FM 與電台", "Personal FM & Radio", "パーソナルFM・ラジオ", "개인 FM 및 라디오"]),
        ("QQ 音乐电台", ["QQ 音樂電台", "QQ Music Radio", "QQ Music ラジオ", "QQ 뮤직 라디오"]),
        ("私人 FM", ["私人 FM", "Personal FM", "パーソナルFM", "개인 FM"]),
        ("每日推荐", ["每日推薦", "Daily Mix", "毎日のおすすめ", "오늘의 추천"]),
        ("热歌榜", ["熱歌榜", "Hot Charts", "人気チャート", "인기 차트"]),
        ("QQ 热歌榜", ["QQ 熱歌榜", "QQ Hot Charts", "QQ 人気チャート", "QQ 인기 차트"]),
        ("QQ 电台", ["QQ 電台", "QQ Radio", "QQ ラジオ", "QQ 라디오"]),
        ("网易云 · 每日推荐歌曲", ["網易雲 · 每日推薦歌曲", "NetEase · Daily Picks", "NetEase · 毎日のおすすめ曲", "넷이즈 · 오늘의 추천곡"]),
        ("网易云 · 热门单曲", ["網易雲 · 熱門單曲", "NetEase · Top Tracks", "NetEase · 人気トラック", "넷이즈 · 인기 트랙"]),
        ("QQ 音乐 · 巅峰热歌", ["QQ 音樂 · 巔峰熱歌", "QQ Music · Top Hits", "QQ Music · トップヒット", "QQ 뮤직 · 인기 차트"]),
        ("资料库歌曲", ["資料庫歌曲", "Library Songs", "ライブラリの曲", "보관함 노래"]),

        // --- Backend Descriptions & Search Placeholders ---
        ("通过本机 Apple Music 后台服务播放 Hi-Res / 无损 ALAC，主页与资料库同步官方目录", [
            "透過本機 Apple Music 背景服務播放 Hi-Res / 無損 ALAC，首頁與資料庫同步官方目錄",
            "Plays Hi-Res / Lossless ALAC via the local Apple Music service with full official catalog & library sync",
            "ローカルApple MusicサービスでHi-Res/ロスレスALAC再生、公式カタログとライブラリ同期に対応",
            "로컬 Apple Music 서비스를 통해 Hi-Res / 무손실 ALAC 재생 및 공식 카탈로그·보관함 동기화"
        ]),
        ("通过内置 Edge MusicKit JS 网页引擎播放 Apple Music 完整曲库与电台，无需微软商店原版客户端", [
            "透過內建 Edge MusicKit JS 網頁引擎播放 Apple Music 完整曲庫與電台，無需微軟商店原版用戶端",
            "Plays full Apple Music catalog & radio via embedded Edge MusicKit JS — no Microsoft Store client required",
            "内蔵Edge MusicKit JSでApple Music全曲とラジオを再生（ストア版クライアント不要）",
            "내장 Edge MusicKit JS로 Apple Music 전체 음원 및 라디오 재생 (스토어 앱 불필요)"
        ]),
        ("不推荐：通过内置 Edge 后台零渲染引擎（MusicKit JS / Widevine）播放，音质上限为 AAC 256kbps 且依赖浏览器进程；建议优先使用 Apple Music 原生无损后端", [
            "不推薦：透過內建 Edge 背景零渲染引擎（MusicKit JS / Widevine）播放，音質上限為 AAC 256kbps 且依賴瀏覽器處理程序；建議優先使用 Apple Music 原生無損後端",
            "Not recommended: plays via embedded Edge Silent Background Audio Engine (MusicKit JS / Widevine), capped at AAC 256kbps and dependent on browser processes; prefer Apple Music Native Lossless",
            "非推奨：内蔵 Edge バックグラウンド音声エンジン（MusicKit JS / Widevine）で再生。音質上限は AAC 256kbps でブラウザプロセスに依存するため、Apple Music ネイティブ（ロスレス）を推奨",
            "비권장: 내장 Edge 백그라운드 제로 렌더 오디오 엔진(MusicKit JS / Widevine)으로 재생하며 음질이 AAC 256kbps로 제한되고 브라우저 프로세스에 의존합니다. Apple Music 네이티브 무손실 백엔드 사용을 권장합니다"
        ]),
        ("原生流媒体解码直出，主页/发现/电台/搜索全面切换为网易云曲库，支持内置扫码登录与 YRC 逐字歌词", [
            "原生串流解碼直出，首頁/發現/電台/搜尋全面切換為網易雲曲庫，支援內建掃碼登入與 YRC 逐字歌詞",
            "Native MediaFoundation + WASAPI playback for NetEase Cloud Music with built-in QR login & YRC word lyrics",
            "NetEase MusicのネイティブWASAPI再生・QRログイン・YRC歌詞同期に対応",
            "넷이즈 클라우드 뮤직 네이티브 WASAPI 재생, 내장 QR 로그인 및 YRC 가사 지원"
        ]),
        ("原生流媒体解码直出，主页/发现/电台/搜索全面切换为 QQ 音乐巅峰榜与歌单，支持 Cookie 解锁高音质", [
            "原生串流解碼直出，首頁/發現/電台/搜尋全面切換為 QQ 音樂巔峰榜與歌單，支援 Cookie 解鎖高音質",
            "Native MediaFoundation + WASAPI playback for QQ Music charts & playlists with Cookie high-quality unlock",
            "QQ MusicのネイティブWASAPI再生、チャート・プレイリスト、Cookie高音質解除に対応",
            "QQ 뮤직 네이티브 WASAPI 재생, 인기 차트·플레이리스트 및 쿠키 고음질 지원"
        ]),
        ("只读/控制当前系统正在播放的任意音乐软件（Spotify / 客户端 / 浏览器），专注歌词与音频可视化", [
            "唯讀/控制目前系統正在播放的任意音樂軟體（Spotify / 用戶端 / 瀏覽器），專注歌詞與音訊視覺化",
            "Follows & controls any active Windows SMTC player (Spotify, browser, desktop apps) with lyrics & visualizer",
            "システム上で再生中の任意のプレイヤー（Spotify・ブラウザ等）と連携して歌詞・ビジュアライザを表示",
            "시스템에서 재생 중인 모든 음악 앱(Spotify, 브라우저 등)과 연동하여 가사 및 시각화 제공"
        ]),
        ("搜索 Apple Music", ["搜尋 Apple Music", "Search Apple Music", "Apple Music を検索", "Apple Music 검색"]),
        ("搜索网易云歌曲、专辑、歌单", ["搜尋網易雲歌曲、專輯、歌單", "Search NetEase songs, albums...", "NetEase の曲・アルバムを検索", "넷이즈 노래·앨범·플레이리스트 검색"]),
        ("搜索 QQ 音乐歌曲、专辑、歌单", ["搜尋 QQ 音樂歌曲、專輯、歌單", "Search QQ Music songs, albums...", "QQ Music の曲・アルバムを検索", "QQ 뮤직 노래·앨범·플레이리스트 검색"]),
        ("搜索曲库（切换对应后端播放）", ["搜尋曲庫（切換對應後端播放）", "Search catalog...", "カタログを検索...", "카탈로그 검색..."]),
        ("在左侧搜索栏输入歌曲、艺人或专辑名称（支持中文输入法与 Ctrl+V 粘贴）。", [
            "在左側搜尋欄輸入歌曲、藝人或專輯名稱（支援輸入法與 Ctrl+V 貼上）。",
            "Type a song, artist, or album in the search box on the left (supports IME & Ctrl+V).",
            "左の検索欄に曲名・アーティスト・アルバム名を入力してください。",
            "왼쪽 검색창에 노래, 아티스트 또는 앨범 이름을 입력하세요."
        ]),

        // --- Playback, Transport, Detail & Artist Pages ---
        ("播放", ["播放", "Play", "再生", "재생"]),
        ("加载中", ["載入中", "Loading", "読込中", "로딩 중"]),
        ("随机播放", ["隨機播放", "Shuffle", "シャッフル", "셔플"]),
        ("立即播放全部", ["立即播放全部", "Play All", "すべて再生", "전체 재생"]),
        ("下一首播放", ["下一首播放", "Play Next", "次に再生", "다음에 재생"]),
        ("选择要前往的艺人", ["選擇要前往的藝人", "Choose Artist", "アーティストを選択", "아티스트 선택"]),
        ("添加到歌单 ›", ["加入播放清單 ›", "Add to Playlist ›", "プレイリストに追加 ›", "플레이리스트에 추가 ›"]),
        ("添加到歌单 ▾", ["加入播放清單 ▾", "Add to Playlist ▾", "プレイリストに追加 ▾", "플레이리스트에 추가 ▾"]),
        ("添加到资料库", ["加入資料庫", "Add to Library", "ライブラリに追加", "보관함에 추가"]),
        ("跨平台复制", ["跨平台複製", "Transfer", "別サービスへ複製", "플랫폼 복사"]),
        ("跨平台复制歌单...", ["跨平台複製歌單...", "Transfer Playlist...", "プレイリストを複製...", "플레이리스트 복사..."]),
        ("跨平台歌单复制", ["跨平台歌單複製", "Cross-Platform Playlist Transfer", "クロスプラットフォーム複製", "크로스 플랫폼 플레이리스트 복사"]),
        ("选择目标平台：", ["選擇目標平台：", "Destination platform:", "コピー先プラットフォーム：", "대상 플랫폼 선택:"]),
        ("开始跨平台复制", ["開始跨平台複製", "Start Transfer", "複製を開始", "복사 시작"]),
        ("切换平台并播放", ["切換平台並播放", "Switch & Play", "切替えて再生", "전환 후 재생"]),
        ("Apple Music 云端歌单", ["Apple Music 雲端歌單", "Apple Music Cloud", "Apple Music クラウド", "Apple Music 클라우드"]),
        ("网易云云端歌单", ["網易雲雲端歌單", "NetEase Cloud", "NetEase クラウド", "넷이즈 클라우드"]),
        ("QQ 音乐匹配队列", ["QQ 音樂配對佇列", "QQ Music Queue", "QQ Music キュー", "QQ 뮤직 재생목록"]),
        ("未命中歌曲自动下载转码并上传 Apple Music 资料库", [
            "未命中歌曲自動下載轉碼並上傳 Apple Music 資料庫",
            "Auto-download & convert unmatched tracks (ALAC) to Apple Music Library",
            "未一致曲を自動ダウンロード・ALAC変換して Apple Music ライブラリへ追加",
            "미일치 곡 자동 다운로드·ALAC 변환 후 Apple Music 보관함에 추가"
        ]),
        ("从网易云/QQ流下载 · NCM解密 · FLAC转ALAC · 自动写入资料库目录", [
            "從網易雲/QQ串流下載 · NCM解密 · FLAC轉ALAC · 自動寫入資料庫目錄",
            "NetEase/QQ stream · NCM decrypt · FLAC→ALAC · Stage to Auto-Add folder",
            "NetEase/QQ取得 · NCM復号 · FLAC→ALAC変換 · 自動追加フォルダへ出力",
            "넷이즈/QQ 스트림 · NCM 복호화 · FLAC→ALAC · 자동 추가 폴더에 저장"
        ]),
        ("打开导入目录", ["開啟匯入目錄", "Open Import Folder", "追加フォルダを開く", "가져오기 폴더 열기"]),
        ("上传本地音频", ["上傳本地音訊", "Upload Audio", "ローカル追加", "로컬 오디오 업로드"]),
        ("上传转码中...", ["上傳轉碼中...", "Uploading...", "変換・送信中...", "변환 및 업로드 중..."]),
        ("推送至 Apple Music", ["推送至 Apple Music", "Send to Apple Music", "Apple Music へ送信", "Apple Music으로 전송"]),
        ("同步至 Apple Music", ["同步至 Apple Music", "Sync to Apple Music", "Apple Music と同期", "Apple Music에 동기화"]),
        ("同步资料库", ["同步資料庫", "Sync Library", "ライブラリを同期", "보관함 동기화"]),
        ("同步验证中...", ["同步驗證中...", "Syncing...", "同期・検証中...", "동기화 확인 중..."]),
        ("取消同步", ["取消同步", "Cancel Sync", "同期をキャンセル", "동기화 취소"]),
        ("重试同步此曲", ["重試同步此曲", "Retry Sync Track", "この曲を再同期", "이 곡 동기화 재시도"]),
        ("移出虚拟歌单", ["移出虛擬歌單", "Remove from Virtual Playlist", "仮想プレイリストから削除", "가상 플레이리스트에서 제거"]),
        ("移除待上传", ["移除待上傳", "Remove Pending Upload", "同期待ちから削除", "업로드 대기에서 제거"]),
        ("删除虚拟歌单", ["刪除虛擬歌單", "Delete Virtual Playlist", "仮想プレイリストを削除", "가상 플레이리스트 삭제"]),
        ("添加到其他歌单 ›", ["加入其他歌單 ›", "Add to Other Playlist ›", "他のプレイリストに追加 ›", "다른 플레이리스트에 추가 ›"]),
        ("添加到其他歌单 ▾", ["加入其他歌單 ▾", "Add to Other Playlist ▾", "他のプレイリストに追加 ▾", "다른 플레이리스트에 추가 ▾"]),
        ("被 Apple Music 拒收 (Not Added)", [
            "被 Apple Music 拒收 (Not Added)",
            "Rejected by Apple Music (Not Added)",
            "Apple Music に拒否されました (Not Added)",
            "Apple Music에서 거부됨 (Not Added)"
        ]),
        ("被拒收 · 重试", ["被拒收 · 重試", "Rejected · Retry", "拒否・再試行", "거부됨 · 재시도"]),
        ("本地虚拟歌单", ["本機虛擬歌單", "Local Virtual Playlist", "ローカル仮想プレイリスト", "로컬 가상 플레이리스트"]),
        ("混合播放列表", ["混合播放清單", "Hybrid Playlist", "ハイブリッドプレイリスト", "하이브리드 플레이리스트"]),
        ("本地虚拟歌单（未登录云端）", [
            "本機虛擬歌單（未登入雲端）",
            "Local Virtual Playlist (Offline)",
            "ローカル仮想プレイリスト（未ログイン）",
            "로컬 가상 플레이리스트 (오프라인)"
        ]),
        ("已取消 Apple Music 资料库同步", [
            "已取消 Apple Music 資料庫同步",
            "Apple Music library sync cancelled",
            "Apple Music ライブラリ同期をキャンセルしました",
            "Apple Music 보관함 동기화가 취소되었습니다"
        ]),
        ("云端验证失败：Media-User-Token 已过期，请前往设置重新绑定", [
            "雲端驗證失敗：Media-User-Token 已過期，請前往設定重新綁定",
            "Cloud check failed: Media-User-Token expired — please re-bind in Settings",
            "クラウド検証失敗：Media-User-Token の期限切れ。設定で再登録してください",
            "클라우드 확인 실패: Media-User-Token 만료 — 설정에서 다시 연결하세요"
        ]),
        ("待同步 · 混合歌单曲目", [
            "待同步 · 混合歌單曲目",
            "Pending Sync · Hybrid Track",
            "同期待ち · ハイブリッド曲",
            "동기화 대기 · 하이브리드 트랙"
        ]),
        ("重试", ["重試", "Retry", "再試行", "재시도"]),
        ("待同步", ["待同步", "Pending", "同期待ち", "동기화 대기"]),
        ("同步中...", ["同步中...", "Syncing...", "同期中...", "동기화 중..."]),
        ("等待云端确认", ["等待雲端確認", "Awaiting Cloud", "クラウド確認待ち", "클라우드 확인 대기"]),
        ("未验证 · 重试", ["未驗證 · 重試", "Unverified · Retry", "未確認・再試行", "미확인 · 재시도"]),
        ("Apple Music 资料库同步状态", [
            "Apple Music 資料庫同步狀態",
            "Apple Music Library Sync Status",
            "Apple Music ライブラリ同期状態",
            "Apple Music 보관함 동기화 상태"
        ]),
        ("转码并上传至 Apple Music 资料库", [
            "轉碼並上傳至 Apple Music 資料庫",
            "Convert & Upload to Apple Music Library",
            "変換して Apple Music ライブラリへ追加",
            "변환 후 Apple Music 보관함에 업로드"
        ]),
        ("添加到 Apple Music 歌单 ›", ["加入 Apple Music 播放清單 ›", "Add to Apple Music Playlist ›", "Apple Music プレイリストに追加 ›", "Apple Music 플레이리스트에 추가 ›"]),
        ("添加到 Apple Music 歌单 ▾", ["加入 Apple Music 播放清單 ▾", "Add to Apple Music Playlist ▾", "Apple Music プレイリストに追加 ▾", "Apple Music 플레이리스트에 추가 ▾"]),
        ("无版权", ["無版權", "Unavailable", "配信停止", "권한 없음"]),
        ("VIP 试听", ["VIP 試聽", "VIP Preview", "VIP 試聴", "VIP 미리듣기"]),
        ("付费试听", ["付費試聽", "Paid Preview", "有料試聴", "유료 미리듣기"]),
        ("VIP·不可下", ["VIP·不可下", "VIP · No DL", "VIP・DL不可", "VIP·다운불가"]),
        ("付费·不可下", ["付費·不可下", "Paid · No DL", "有料・DL不可", "유료·다운불가"]),
        ("不可下载", ["不可下載", "No Download", "DL不可", "다운로드 불가"]),
        ("数字专辑", ["數位專輯", "Digital Album", "デジタル", "디지털 앨범"]),
        ("网易云音源 · 暂无版权 / 不可播放 / 不可下载", [
            "網易雲音源 · 暫無版權 / 不可播放 / 不可下載",
            "NetEase · Unavailable · Cannot Play or Download",
            "NetEase · 権利制限 · 再生/DL不可",
            "넷이즈 · 저작권 제한 · 재생/다운로드 불가"
        ]),
        ("网易云 VIP · 仅可试听片段 · 不可下载", [
            "網易雲 VIP · 僅可試聽片段 · 不可下載",
            "NetEase VIP · Preview Only · Cannot Download",
            "NetEase VIP · 試聴のみ · DL不可",
            "넷이즈 VIP · 미리듣기만 가능 · 다운로드 불가"
        ]),
        ("网易云数字专辑 · 仅可试听片段 · 不可下载", [
            "網易雲數位專輯 · 僅可試聽片段 · 不可下載",
            "NetEase Paid Album · Preview Only · Cannot Download",
            "NetEase 有料アルバム · 試聴のみ · DL不可",
            "넷이즈 유료 앨범 · 미리듣기만 가능 · 다운로드 불가"
        ]),
        ("网易云 VIP · 可完整播放 · 不可下载", [
            "網易雲 VIP · 可完整播放 · 不可下載",
            "NetEase VIP · Full Playback · Cannot Download",
            "NetEase VIP · フル再生可 · DL不可",
            "넷이즈 VIP · 전체 재생 가능 · 다운로드 불가"
        ]),
        ("网易云数字专辑 · 可完整播放 · 不可下载", [
            "網易雲數位專輯 · 可完整播放 · 不可下載",
            "NetEase Paid Album · Full Playback · Cannot Download",
            "NetEase 有料アルバム · フル再生可 · DL不可",
            "넷이즈 유료 앨범 · 전체 재생 가능 · 다운로드 불가"
        ]),
        ("网易云音源 · 可完整播放 · 不可下载", [
            "網易雲音源 · 可完整播放 · 不可下載",
            "NetEase · Full Playback · Cannot Download",
            "NetEase · フル再生可 · DL不可",
            "넷이즈 · 전체 재생 가능 · 다운로드 불가"
        ]),
        ("网易云 VIP · 可完整播放 · 可下载", [
            "網易雲 VIP · 可完整播放 · 可下載",
            "NetEase VIP · Full Playback · Downloadable",
            "NetEase VIP · フル再生可 · DL可",
            "넷이즈 VIP · 전체 재생 가능 · 다운로드 가능"
        ]),
        ("网易云数字专辑 · 可完整播放 · 可下载", [
            "網易雲數位專輯 · 可完整播放 · 可下載",
            "NetEase Paid Album · Full Playback · Downloadable",
            "NetEase 有料アルバム · フル再生可 · DL可",
            "넷이즈 유료 앨범 · 전체 재생 가능 · 다운로드 가능"
        ]),
        ("网易云音源 · 可完整播放 · 可下载", [
            "網易雲音源 · 可完整播放 · 可下載",
            "NetEase · Full Playback · Downloadable",
            "NetEase · フル再生可 · DL可",
            "넷이즈 · 전체 재생 가능 · 다운로드 가능"
        ]),
        ("热门歌曲", ["熱門歌曲", "Top Songs", "トップソング", "인기 노래"]),
        ("专辑与单曲", ["專輯與單曲", "Albums & Singles", "アルバム＆シングル", "앨범 및 싱글"]),
        ("全部", ["全部", "All", "すべて", "전체"]),
        ("单曲与 EP", ["單曲與 EP", "Singles & EPs", "シングル＆EP", "싱글 및 EP"]),
        ("现场专辑", ["現場專輯", "Live Albums", "ライブアルバム", "라이브 앨범"]),
        ("合辑", ["合輯", "Compilations", "コンピレーション", "컴필레이션"]),
        ("参与作品", ["參與作品", "Appears On", "参加作品", "참여 앨범"]),
        ("查看全部", ["查看全部", "See All", "すべて表示", "모두 보기"]),
        ("热门专辑", ["熱門專輯", "Top Albums", "人気アルバム", "인기 앨범"]),
        ("热门单曲", ["熱門單曲", "Top Songs", "人気ソング", "인기 곡"]),
        ("热门结果", ["熱門結果", "Top Results", "トップヒット", "상위 결과"]),
        ("精选歌单", ["精選歌單", "Featured Playlists", "おすすめプレイリスト", "추천 플레이리스트"]),
        ("精选推荐", ["精選推薦", "Featured", "ピックアップ", "추천"]),
        ("更新歌单", ["更新歌單", "Updated Playlist", "更新プレイリスト", "업데이트됨"]),
        ("新发行", ["新發行", "New Release", "ニューリリース", "신규 발매"]),
        ("Apple Music 艺人", ["Apple Music 藝人", "Apple Music Artist", "Apple Music アーティスト", "Apple Music 아티스트"]),
        ("资料库艺人 · 热门曲目与专辑", ["資料庫藝人 · 熱門曲目與專輯", "Library Artist · Top Songs & Albums", "ライブラリアーティスト", "보관함 아티스트"]),
        ("正在载入曲目列表...", ["正在載入曲目清單...", "Loading tracklist...", "トラックを読み込み中...", "트랙 목록 불러오는 중..."]),
        ("未能载入内容，请点击右上角刷新重试。", ["未能載入內容，請點擊右上角重新整理重試。", "Failed to load content. Click Refresh to retry.", "読み込みに失敗しました。更新ボタンを押して再試行してください。", "콘텐츠를 불러오지 못했습니다. 새로고침을 눌러 다시 시도하세요."]),
        ("暂无内容或正在加载中...", ["暫無內容或正在載入中...", "Loading or no items available...", "読み込み中、または項目がありません...", "항목이 없거나 불러오는 중..."]),
        ("暂无可写入歌单（请先登录）", ["暫無可寫入歌單（請先登入）", "No writable playlists (Sign in first)", "書込先プレイリストなし（要ログイン）", "추가할 플레이리스트 없음 (로그인 필요)"]),
        ("未在播放", ["未在播放", "Not Playing", "停止中", "재생 중이 아님"]),
        ("选择任意歌曲即可开始播放", ["選擇任意歌曲即可開始播放", "Pick any track to start listening", "曲を選んで再生を開始", "노래를 선택하여 재생하세요"]),
        ("选择曲目开始聆听", ["選擇曲目開始聆聽", "Choose a track to listen", "曲を選んで聴き始める", "트랙을 선택해 감상하세요"]),
        ("当前待播列表为空", ["目前待播清單為空", "Up Next queue is empty", "再生キューは空です", "재생 대기열이 비어 있습니다"]),
        ("打开音频与可视化设置...", ["開啟音訊與視覺化設定...", "Open Audio & Visualizer Settings...", "オーディオ・設定を開く...", "오디오 및 시각화 설정 열기..."]),
        ("连接个人资料库", ["連結個人資料庫", "Connect Personal Library", "ライブラリに接続", "개인 보관함 연결"]),
        ("前往设置", ["前往設定", "Open Settings", "設定を開く", "설정으로 이동"]),
        ("同步资料库歌曲...", ["同步資料庫歌曲...", "Syncing library songs...", "ライブラリ曲を同期中...", "보관함 노래 동기화 중..."]),
        ("正在同步资料库歌曲...", ["正在同步資料庫歌曲...", "Syncing library songs...", "ライブラリ曲を同期中...", "보관함 노래 동기화 중..."]),
        ("本地目录暂无已缓存的离线音频文件。", ["本機目錄暫無已快取的離線音訊檔案。", "No cached offline audio files found locally.", "キャッシュされたオフライン音源がありません。", "로컬에 캐시된 오프라인 오디오 파일이 없습니다."]),
        ("打开本地目录", ["開啟本機目錄", "Open Local Folder", "フォルダを開く", "로컬 폴더 열기"]),
        ("暂停下载队列", ["暫停下載佇列", "Pause Downloads", "ダウンロード一時停止", "다운로드 일시중지"]),
        ("恢复下载队列", ["恢復下載佇列", "Resume Downloads", "ダウンロード再開", "다운로드 재개"]),
        ("默认媒体目录", ["預設媒體目錄", "Default Media Folder", "既定メディアフォルダ", "기본 미디어 폴더"]),
        ("未知标题", ["未知標題", "Unknown Title", "タイトル不明", "제목 없음"]),

        // --- Lyrics Overlay & Controls ---
        ("AM Light · 正在匹配同步歌词...", ["AM Light · 正在配對同步歌詞...", "AM Light · Matching synced lyrics...", "AM Light · 同期歌詞を検索中...", "AM Light · 싱크 가사 매칭 중..."]),
        ("AM Light · 纯音乐", ["AM Light · 純音樂", "AM Light · Instrumental", "AM Light · インストゥルメンタル", "AM Light · 연주곡"]),
        ("正在匹配逐字同步歌词...", ["正在配對逐字同步歌詞...", "Matching word-by-word lyrics...", "タイム同期歌詞を検索中...", "글자별 싱크 가사 매칭 중..."]),
        ("暂无歌词", ["暫無歌詞", "No Lyrics Available", "歌詞がありません", "가사 없음"]),
        ("纯音乐", ["純音樂", "Instrumental", "インスト", "연주곡"]),
        ("译", ["譯", "Tr", "訳", "번역"]),
        ("流光", ["流光", "Aurora", "オーロラ", "오로라"]),
        ("柔焦", ["柔焦", "Soft", "ソフト", "소프트"]),
        ("沉浸", ["沉浸", "Focus", "没入", "몰입"]),
        ("导入", ["匯入", "Import", "読込", "불러오기"]),
        ("导入本地歌词 (.lrc / .ttml)...", ["匯入本機歌詞 (.lrc / .ttml)...", "Import Local Lyrics (.lrc / .ttml)...", "ローカル歌詞を読込 (.lrc/.ttml)...", "로컬 가사 불러오기 (.lrc/.ttml)..."]),
        ("开启歌词沉浸模式", ["開啟歌詞沉浸模式", "Enable Immersive Lyrics", "没入モードをオン", "가사 몰입 모드 켜기"]),
        ("关闭歌词沉浸模式", ["關閉歌詞沉浸模式", "Disable Immersive Lyrics", "没入モードをオフ", "가사 몰입 모드 끄기"]),
        ("自动词源", ["自動詞源", "Auto Src", "自動取得", "자동 소스"]),
        ("网易云逐字", ["網易雲逐字", "NetEase", "NetEase", "넷이즈"]),
        ("AMLL 词库", ["AMLL 詞庫", "AMLL DB", "AMLL", "AMLL"]),
        ("Apple Music 同步歌词", ["Apple Music 同步歌詞", "Apple Music Lyrics", "Apple Music 歌詞", "Apple Music 가사"]),
        ("Apple Music 逐词歌词", ["Apple Music 逐詞歌詞", "Apple Music Syllable Lyrics", "Apple Music タイム歌詞", "Apple Music 음절 가사"]),
        ("AMLL 同步歌词", ["AMLL 同步歌詞", "AMLL Synced Lyrics", "AMLL 同期歌詞", "AMLL 싱크 가사"]),
        ("AMLL 逐词歌词", ["AMLL 逐詞歌詞", "AMLL Word Lyrics", "AMLL ワード歌詞", "AMLL 단어 가사"]),
        ("LRCLIB 同步歌词", ["LRCLIB 同步歌詞", "LRCLIB Synced Lyrics", "LRCLIB 同期歌詞", "LRCLIB 싱크 가사"]),
        ("本地 TTML 逐词歌词", ["本機 TTML 逐詞歌詞", "Local TTML Lyrics", "ローカル TTML 歌詞", "로컬 TTML 가사"]),
        ("本地 YRC 逐字歌词", ["本機 YRC 逐字歌詞", "Local YRC Lyrics", "ローカル YRC 歌詞", "로컬 YRC 가사"]),
        ("本地 LRC 歌词", ["本機 LRC 歌詞", "Local LRC Lyrics", "ローカル LRC 歌詞", "로컬 LRC 가사"]),

        // --- Settings Sections & Controls ---
        ("Apple Music 账号与地区", ["Apple Music 帳號與地區", "Apple Music Account & Region", "Apple Music アカウントと地域", "Apple Music 계정 및 지역"]),
        ("网页版 Apple Music 播放引擎 (Edge MusicKit JS)", ["網頁版 Apple Music 播放引擎 (Edge MusicKit JS)", "Apple Music Web Engine (Edge MusicKit JS)", "Apple Music Web エンジン (Edge MusicKit JS)", "Apple Music 웹 엔진 (Edge MusicKit JS)"]),
        ("网页版 Apple Music 播放引擎 (后台零渲染引擎)", ["網頁版 Apple Music 播放引擎 (背景零渲染引擎)", "Apple Music Web Engine (Silent Background Audio Engine)", "Apple Music Web エンジン (バックグラウンド音声エンジン)", "Apple Music 웹 엔진 (백그라운드 제로 렌더 오디오 엔진)"]),
        ("网页版 Apple Music 播放引擎 (不推荐 · 后台零渲染引擎)", ["網頁版 Apple Music 播放引擎 (不推薦 · 背景零渲染引擎)", "Apple Music Web Engine (Not Recommended · Silent Background Audio Engine)", "Apple Music Web エンジン (非推奨 · バックグラウンド音声エンジン)", "Apple Music 웹 엔진 (비권장 · 백그라운드 제로 렌더 오디오 엔진)"]),
        ("启动 / 网页登录", ["啟動 / 網頁登入", "Launch / Sign In", "起動 / ログイン", "실행 / 로그인"]),
        ("显示网页窗口", ["顯示網頁視窗", "Show Web Window", "ウィンドウ表示", "웹 창 표시"]),
        ("隐藏网页窗口", ["隱藏網頁視窗", "Hide Web Window", "ウィンドウ非表示", "웹 창 숨기기"]),
        ("切回后台无窗", ["切回背景無窗", "Background Mode", "バックグラウンドへ", "백그라운드 전환"]),
        ("同步网页 Token", ["同步網頁 Token", "Sync Web Token", "Token同期", "웹 토큰 동기화"]),
        ("关闭引擎", ["關閉引擎", "Stop Engine", "エンジン停止", "엔진 종료"]),
        ("使用本机 Edge 独立配置文件运行 MusicKit JS（支持 Widevine 完整曲库与电台，登录后自动同步个人资料库 Token）", [
            "使用本機 Edge 獨立設定檔執行 MusicKit JS（支援 Widevine 完整曲庫與電台，登入後自動同步個人資料庫 Token）",
            "Runs MusicKit JS in an isolated Edge profile with Widevine full catalog & radio; auto-syncs your library token after sign-in",
            "独立EdgeプロファイルでMusicKit JSを実行（Widevine全曲・ラジオ対応、ログイン後にTokenを自動同期）",
            "독립 Edge 프로필에서 MusicKit JS를 실행하며 로그인 후 보관함 토큰을 자동 동기화합니다"
        ]),
        ("默认使用无窗后台模式运行 MusicKit JS（支持 Widevine 完整曲库与电台，登录后自动切换至后台零渲染引擎并同步 Token）", [
            "預設使用無窗背景模式執行 MusicKit JS（支援 Widevine 完整曲庫與電台，登入後自動切換至背景零渲染引擎並同步 Token）",
            "Runs MusicKit JS in Silent Background Audio Engine mode by default (Widevine full catalog & radio; auto-hides after sign-in and syncs token)",
            "既定でバックグラウンド無窓モードの MusicKit JS を使用（Widevine 全曲・ラジオ対応、ログイン後に自動でバックグラウンド切替＆Token同期）",
            "기본적으로 무창 백그라운드 모드로 MusicKit JS 실행 (Widevine 전체 음원·라디오 지원, 로그인 후 백그라운드 제로 렌더 엔진 자동 전환 및 토큰 동기화)"
        ]),
        ("不推荐：音质上限为 AAC 256kbps 且依赖本机 Edge 进程，建议优先使用 Apple Music 原生无损后端。默认无窗后台运行 MusicKit JS（Widevine 完整曲库），登录后自动切回后台零渲染引擎并同步 Token。", [
            "不推薦：音質上限為 AAC 256kbps 且依賴本機 Edge 處理程序，建議優先使用 Apple Music 原生無損後端。預設無窗背景執行 MusicKit JS（Widevine 完整曲庫），登入後自動切回背景零渲染引擎並同步 Token。",
            "Not recommended: capped at AAC 256kbps and depends on local Edge processes; prefer Apple Music Native Lossless when available. Runs MusicKit JS silently in the background (Widevine full catalog), auto-hiding after sign-in and syncing Token.",
            "非推奨：音質上限は AAC 256kbps でローカル Edge プロセスに依存するため、可能な限り Apple Music ネイティブ（ロスレス）を推奨します。既定で無窓バックグラウンドの MusicKit JS（Widevine 全曲対応）で動作し、ログイン後に自動でバックグラウンドへ戻り Token を同期します。",
            "비권장: 음질이 AAC 256kbps로 제한되며 로컬 Edge 프로세스에 의존하므로 가능하면 Apple Music 네이티브 무손실 백엔드를 권장합니다. 기본적으로 무창 백그라운드 MusicKit JS(Widevine 전체 음원)로 실행되며 로그인 후 자동으로 백그라운드 전환 및 토큰 동기화를 수행합니다."
        ]),
        ("未启动（点击「启动 / 网页登录」或在曲库点击播放自动拉起后台零渲染引擎）", [
            "未啟動（點擊「啟動 / 網頁登入」或在曲庫點擊播放自動拉起背景零渲染引擎）",
            "Not started (click \"Launch / Sign In\" or play any track to start the Silent Background Audio Engine)",
            "未起動（「起動 / ログイン」または曲の再生でバックグラウンド音声エンジンを自動起動）",
            "시작되지 않음 ('실행 / 로그인'을 누르거나 곡을 재생하면 백그라운드 오디오 엔진이 자동 시작됩니다)"
        ]),
        ("正在启动后台无窗零渲染音频引擎...", [
            "正在啟動背景無窗零渲染音訊引擎...",
            "Starting Silent Background Audio Engine...",
            "バックグラウンド音声エンジンを起動しています...",
            "백그라운드 무창 오디오 엔진을 시작하는 중..."
        ]),
        ("正在加载 music.apple.com MusicKit JS 引擎...", [
            "正在載入 music.apple.com MusicKit JS 引擎...",
            "Loading music.apple.com MusicKit JS engine...",
            "music.apple.com MusicKit JS エンジンを読み込み中...",
            "music.apple.com MusicKit JS 엔진을 불러오는 중..."
        ]),
        ("后台无窗零渲染引擎已就绪（未登录 Apple ID：可播官方试听，点击「启动 / 网页登录」解锁完整版）", [
            "背景無窗零渲染引擎已就緒（未登入 Apple ID：可播官方試聽，點擊「啟動 / 網頁登入」解鎖完整版）",
            "Silent Background Audio Engine ready (not signed in: official previews available; click \"Launch / Sign In\" for full tracks)",
            "バックグラウンド音声エンジン準備完了（未ログイン：公式試聴可、「起動 / ログイン」でフル再生）",
            "백그라운드 오디오 엔진 준비됨 (미로그인: 미리듣기 가능, '실행 / 로그인'으로 전체 재생)"
        ]),
        ("引擎已就绪（未登录 Apple ID：可播放官方试听，点击「启动 / 网页登录」解锁完整版）", [
            "引擎已就緒（未登入 Apple ID：可播放官方試聽，點擊「啟動 / 網頁登入」解鎖完整版）",
            "Engine ready (not signed in: official previews available; click \"Launch / Sign In\" for full tracks)",
            "エンジン準備完了（未ログイン：公式試聴可、「起動 / ログイン」でフル再生）",
            "엔진 준비됨 (미로그인: 미리듣기 가능, '실행 / 로그인'으로 전체 재생)"
        ]),
        ("正在打开 Apple Music 网页登录窗口（登录成功后将自动切回无窗后台模式）...", [
            "正在開啟 Apple Music 網頁登入視窗（登入成功後將自動切回無窗背景模式）...",
            "Opening Apple Music web sign-in window (will auto-switch to Silent Background Audio Engine after sign-in)...",
            "Apple Music Web ログインウィンドウを開いています（ログイン完了後に自動でバックグラウンドへ切替）...",
            "Apple Music 웹 로그인 창을 여는 중 (로그인 완료 후 백그라운드 모드로 자동 전환)..."
        ]),
        ("正在打开 Apple Music 网页登录窗口（请在弹出窗口登录 Apple ID）...", [
            "正在開啟 Apple Music 網頁登入視窗（請在彈出視窗登入 Apple ID）...",
            "Opening Apple Music web sign-in window (please sign in with your Apple ID in the popup window)...",
            "Apple Music Web ログインウィンドウを開いています（ポップアップウィンドウで Apple ID にログインしてください）...",
            "Apple Music 웹 로그인 창을 여는 중 (팝업 창에서 Apple ID로 로그인해 주세요)..."
        ]),
        ("已打开 Apple Music 网页登录窗口，登录成功后将自动切换至后台零渲染引擎", [
            "已開啟 Apple Music 網頁登入視窗，登入成功後將自動切換至背景零渲染引擎",
            "Apple Music sign-in window opened - will automatically switch to Silent Background Audio Engine once signed in",
            "Apple Music ログインウィンドウを開きました。ログイン後に自動でバックグラウンド音声エンジンへ切り替わります",
            "Apple Music 웹 로그인 창이 열렸습니다. 로그인 후 자동으로 백그라운드 오디오 엔진으로 전환됩니다"
        ]),
        ("已打开 Apple Music 网页登录窗口，登录后可点击「切回后台无窗」进入静默后台播放", [
            "已開啟 Apple Music 網頁登入視窗，登入後可點擊「切回背景無窗」進入靜默背景播放",
            "Apple Music sign-in window opened - click \"Background Mode\" after sign-in for silent playback",
            "Apple Music ログインウィンドウを開きました。ログイン後に「バックグラウンドへ」で静かに再生できます",
            "Apple Music 웹 로그인 창이 열렸습니다. 로그인 후 '백그라운드 전환'으로 조용히 재생할 수 있습니다"
        ]),
        ("已检测到 Apple ID 登录成功，已自动切换至后台无窗零渲染音频引擎", [
            "已偵測到 Apple ID 登入成功，已自動切換至背景無窗零渲染音訊引擎",
            "Apple ID sign-in detected - switched automatically to Silent Background Audio Engine",
            "Apple ID のログインを確認し、バックグラウンド音声エンジンへ自動切替しました",
            "Apple ID 로그인이 확인되어 백그라운드 무창 오디오 엔진으로 자동 전환되었습니다"
        ]),
        ("正在切换为可见网页窗口...", [
            "正在切換為可見網頁視窗...",
            "Switching to interactive web window...",
            "Web ウィンドウ表示に切り替え中...",
            "웹 창 모드로 전환 중..."
        ]),
        ("正在切换至后台零渲染引擎...", [
            "正在切換至背景零渲染引擎...",
            "Switching to Silent Background Audio Engine...",
            "バックグラウンド音声エンジンに切り替え中...",
            "백그라운드 오디오 엔진으로 전환 중..."
        ]),
        ("已切换为可见网页交互窗口", [
            "已切換為可見網頁互動視窗",
            "Switched to interactive web window",
            "Web ウィンドウ表示に切り替えました",
            "웹 대화형 창 모드로 전환되었습니다"
        ]),
        ("已切换至后台零渲染引擎（无窗后台模式）", [
            "已切換至背景零渲染引擎（無窗背景模式）",
            "Switched to Silent Background Audio Engine",
            "バックグラウンド音声エンジン（無窓モード）に切り替えました",
            "백그라운드 제로 렌더 오디오 엔진으로 전환되었습니다"
        ]),
        ("已尝试从网页版 Apple Music 同步登录状态与 Token", [
            "已嘗試從網頁版 Apple Music 同步登入狀態與 Token",
            "Synced sign-in status & token from Apple Music Web",
            "Apple Music Web からログイン状態と Token を同期しました",
            "Apple Music 웹에서 로그인 상태 및 토큰을 동기화했습니다"
        ]),
        ("正在关闭网页版 Apple Music 引擎...", [
            "正在關閉網頁版 Apple Music 引擎...",
            "Stopping Apple Music Web engine...",
            "Apple Music Web エンジンを終了しています...",
            "Apple Music 웹 엔진을 종료하는 중..."
        ]),
        ("已关闭网页版 Apple Music 引擎进程", [
            "已關閉網頁版 Apple Music 引擎處理程序",
            "Stopped Apple Music Web engine process",
            "Apple Music Web エンジンを終了しました",
            "Apple Music 웹 엔진을 종료했습니다"
        ]),
        ("网页 Apple Music 引擎已关闭", [
            "網頁 Apple Music 引擎已關閉",
            "Apple Music Web engine has been stopped",
            "Apple Music Web エンジンは終了しました",
            "Apple Music 웹 엔진이 종료되었습니다"
        ]),
        ("网易云音乐账号与音质", ["網易雲音樂帳號與音質", "NetEase Account & Quality", "NetEase アカウントと音質", "넷이즈 계정 및 음질"]),
        ("网易云账号", ["網易雲帳號", "NetEase Account", "NetEase アカウント", "넷이즈 계정"]),
        ("网易云音质", ["網易雲音質", "NetEase Quality", "NetEase 音質", "넷이즈 음질"]),
        ("扫码登录", ["掃碼登入", "QR Login", "QRログイン", "QR 로그인"]),
        ("粘贴 Cookie", ["貼上 Cookie", "Paste Cookie", "Cookie貼付", "쿠키 붙여넣기"]),
        ("网页端", ["網頁端", "Web", "Web", "웹"]),
        ("退出", ["登出", "Sign Out", "ログアウト", "로그아웃"]),
        ("刷新二维码", ["重新整理二維碼", "Refresh QR", "QR更新", "QR 새로고침"]),
        ("打开手机「网易云音乐」扫一扫", ["開啟手機「網易雲音樂」掃一掃", "Scan with NetEase Cloud Music App", "スマホ版 NetEase Music でスキャン", "모바일 넷이즈 뮤직 앱으로 스캔"]),
        ("扫码确认后自动获取 MUSIC_U 并同步你的自建/收藏歌单、每日推荐与 VIP 音质。", [
            "掃碼確認後自動取得 MUSIC_U 並同步你的自建/收藏歌單、每日推薦與 VIP 音質。",
            "Automatically retrieves MUSIC_U and syncs your playlists, Daily Picks, and VIP audio quality after scanning.",
            "スキャン確認後にMUSIC_Uを自動取得し、プレイリスト・おすすめ・VIP音質を同期します。",
            "스캔 확인 후 MUSIC_U를 자동 저장하고 플레이리스트, 오늘의 추천 및 VIP 음질을 동기화합니다."
        ]),
        ("音频通过 MediaFoundation + WASAPI 原生直出，自动优先加载网易云精确曲目 ID 逐字歌词 (YRC) 与翻译。", [
            "音訊透過 MediaFoundation + WASAPI 原生直出，自動優先載入網易雲精確曲目 ID 逐字歌詞 (YRC) 與翻譯。",
            "Direct MediaFoundation + WASAPI output; automatically prioritizes exact-ID NetEase YRC word-by-word lyrics & translations.",
            "MediaFoundation + WASAPIで直接出力し、曲ID一致のYRC逐字歌詞と翻訳を優先読み込みします。",
            "MediaFoundation + WASAPI 직출력으로 정확한 곡 ID 기반 YRC 가사와 번역을 우선 불러옵니다."
        ]),
        ("QQ 音乐账号与音质", ["QQ 音樂帳號與音質", "QQ Music Account & Quality", "QQ Music アカウントと音質", "QQ 뮤직 계정 및 음질"]),
        ("QQ 音乐账号", ["QQ 音樂帳號", "QQ Music Account", "QQ Music アカウント", "QQ 뮤직 계정"]),
        ("QQ 音乐音质", ["QQ 音樂音質", "QQ Music Quality", "QQ Music 音質", "QQ 뮤직 음질"]),
        ("清除", ["清除", "Clear", "クリア", "지우기"]),
        ("打开 y.qq.com", ["開啟 y.qq.com", "Open y.qq.com", "y.qq.com を開く", "y.qq.com 열기"]),
        ("粘贴包含 uin 与 qm_keyst 的浏览器 Cookie 可同步个人「我喜欢」与歌单；若选高音质无权限会自动平滑降级播放。", [
            "貼上包含 uin 與 qm_keyst 的瀏覽器 Cookie 可同步個人「我喜歡」與歌單；若選高音質無權限會自動平滑降級播放。",
            "Paste browser cookies containing uin & qm_keyst to sync playlists; gracefully falls back to available quality if VIP is required.",
            "uinとqm_keystを含むCookieを貼り付けるとプレイリスト同期が可能（権限不足時は自動で再生可能音質に切替）。",
            "uin과 qm_keyst가 포함된 쿠키를 붙여넣으면 플레이리스트를 동기화하며 권한 부족 시 재생 가능한 음질로 자동 전환됩니다."
        ]),
        ("通用外置播放器接管 (Windows SMTC)", ["通用外置播放器接管 (Windows SMTC)", "External Media Session Bridge (Windows SMTC)", "外部プレイヤー連携 (Windows SMTC)", "외부 플레이어 연동 (Windows SMTC)"]),
        ("此模式不会抢占音频焦点，完整保留 AM Light 的逐字滚动歌词与实时音频可视化分析。", [
            "此模式不會搶佔音訊焦點，完整保留 AM Light 的逐字滾動歌詞與即時音訊視覺化分析。",
            "Non-intrusive mode: never steals audio focus while preserving AM Light's synced lyrics & real-time audio visualizer.",
            "オーディオフォーカスを奪わず、AM Lightの同期歌詞とリアルタイム可視化をそのまま利用できます。",
            "오디오 포커스를 뺏지 않고 AM Light의 싱크 가사와 실시간 오디오 시각화를 그대로 유지합니다."
        ]),
        ("原装客户端账号", ["原裝用戶端帳號", "Official Account", "公式アカウント", "공식 계정"]),
        ("未检测到桌面版 Apple Music 登录记录", [
            "未偵測到桌面版 Apple Music 登入紀錄",
            "Official Apple Music login not detected",
            "公式 Apple Music のログイン未検出",
            "데스크톱 Apple Music 로그인 기록 없음"
        ]),
        ("同步原装端", ["同步原裝端", "Sync Client", "公式端同期", "클라이언트 동기화"]),
        ("内容地区", ["內容地區", "Storefront", "ストア地域", "스토어 지역"]),
        ("个人资料库授权 (Media-User-Token)：未配置", ["個人資料庫授權 (Media-User-Token)：未設定", "Library Token (Media-User-Token): Not configured", "ライブラリToken (Media-User-Token)：未設定", "보관함 토큰 (Media-User-Token): 미설정"]),
        ("打开网页端", ["開啟網頁端", "Open Web", "Webを開く", "웹 열기"]),
        ("粘贴保存", ["貼上儲存", "Paste & Save", "貼付して保存", "붙여넣기 저장"]),
        ("验证", ["驗證", "Verify", "検証", "확인"]),
        ("点击此处按 Ctrl+V 粘贴 Media-User-Token（用于同步云端歌单与收藏专辑）", [
            "點擊此處按 Ctrl+V 貼上 Media-User-Token（用於同步雲端歌單與收藏專輯）",
            "Click here and press Ctrl+V to paste Media-User-Token (for cloud playlists & library)",
            "ここをクリックして Ctrl+V で Media-User-Token を貼り付け（クラウド同期用）",
            "여기를 클릭하고 Ctrl+V로 Media-User-Token 붙여넣기 (클라우드 동기화)"
        ]),
        ("播放故障诊断与 DRM 修复", ["播放故障診斷與 DRM 修復", "Playback Diagnostics & DRM Repair", "再生トラブル診断・DRM修復", "재생 진단 및 DRM 복구"]),
        ("原版 Apple Music 无法播放 / 点歌秒切修复", ["原版 Apple Music 無法播放 / 點歌秒切修復", "Fix Apple Music 0:00 Skip / DRM Permission Issue", "Apple Music 再生不可・0秒スキップ修復", "Apple Music 0초 스킵 / DRM 권한 복구"]),
        ("支持无管理员权限快速检测，或一键备份并修复目录写入权限与第三方重定向", [
            "支援無管理員權限快速檢測，或一鍵備份並修復目錄寫入權限與第三方重新導向",
            "Read-only check without elevation, or 1-click backup & repair of Apple Computer ACLs and third-party DRM redirects",
            "管理者権限なしで即時診断、またはワンクリックで権限修復とバックアップを実行",
            "관리자 권한 없이 즉시 진단하거나 원클릭으로 백업 및 DRM 권한 복구 수행"
        ]),
        ("重新检测", ["重新檢測", "Re-check", "再診断", "다시 검사"]),
        ("一键修复", ["一鍵修復", "1-Click Repair", "ワンクリック修復", "원클릭 복구"]),
        ("修复中...", ["修復中...", "Repairing...", "修復中...", "복구 중..."]),
        ("项目主页", ["專案首頁", "Repair Repo", "詳細ページ", "복구 저장소"]),

        // --- Settings: Audio, Lyrics, Visualizer, Appearance, About ---
        ("音频与播放", ["音訊與播放", "Audio & Playback", "オーディオと再生", "오디오 및 재생"]),
        ("播放方式", ["播放方式", "Playback Engine", "再生エンジン", "재생 방식"]),
        ("内置播放服务", ["內建播放服務", "Built-in Service", "内蔵サービス", "내장 서비스"]),
        ("Apple Music 应用", ["Apple Music 應用", "Apple Music App", "Apple Music アプリ", "Apple Music 앱"]),
        ("释放会话", ["釋放工作階段", "Disconnect", "セッション解放", "세션 해제"]),
        ("内置服务已连接", ["內建服務已連線", "Service Connected", "サービス接続中", "서비스 연결됨"]),
        ("按需自动连接", ["按需自動連線", "Auto-connect on play", "再生時に自動接続", "재생 시 자동 연결"]),
        ("音频质量", ["音訊品質", "Audio Quality", "オーディオ品質", "오디오 품질"]),
        ("高效 AAC", ["高效 AAC", "HE-AAC", "高効率 AAC", "고효율 AAC"]),
        ("高质量 AAC", ["高品質 AAC", "High Quality AAC", "高音質 AAC", "고음질 AAC"]),
        ("无损 (24/48)", ["無損 (24/48)", "Lossless (24/48)", "ロスレス (24/48)", "무손실 (24/48)"]),
        ("Hi-Res 无损 (24/192)", ["Hi-Res 無損 (24/192)", "Hi-Res (24/192)", "ハイレゾ (24/192)", "Hi-Res (24/192)"]),
        ("标准 128k", ["標準 128k", "Standard 128k", "標準 128k", "표준 128k"]),
        ("极高 320k", ["極高 320k", "HQ 320k", "高音質 320k", "고음질 320k"]),
        ("无损 FLAC", ["無損 FLAC", "Lossless FLAC", "ロスレス FLAC", "무손실 FLAC"]),
        ("Hi-Res 无损", ["Hi-Res 無損", "Hi-Res Lossless", "ハイレゾロスレス", "Hi-Res 무손실"]),
        ("SQ 无损 FLAC", ["SQ 無損 FLAC", "SQ Lossless FLAC", "SQ ロスレス FLAC", "SQ 무손실 FLAC"]),
        ("标准 128k MP3", ["標準 128k MP3", "Standard 128k MP3", "標準 128k MP3", "표준 128k MP3"]),
        ("M4A 标准", ["M4A 標準", "M4A Standard", "M4A 標準", "M4A 표준"]),
        ("音频输出设备", ["音訊輸出裝置", "Audio Output Device", "オーディオ出力デバイス", "오디오 출력 장치"]),
        ("系统默认输出设备", ["系統預設輸出裝置", "System Default Output", "システム既定デバイス", "시스템 기본 출력 장치"]),
        ("默认输出设备", ["預設輸出裝置", "Default Output", "既定デバイス", "기본 출력 장치"]),
        ("切换设备", ["切換裝置", "Switch", "切替", "전환"]),
        ("音量平衡", ["音量平衡", "Sound Check", "サウンドチェック", "음량 자동 조절"]),
        ("歌曲交叉渐入渐出", ["歌曲交叉漸入漸出", "Crossfade Songs", "クロスフェード", "크로스페이드"]),

        ("歌词显示与动效", ["歌詞顯示與動效", "Lyrics Display & Motion", "歌詞表示とアニメーション", "가사 표시 및 애니메이션"]),
        ("歌词页面刷新率", ["歌詞頁面更新率", "Lyrics Refresh Rate", "歌詞画面リフレッシュレート", "가사 화면 주사율"]),
        ("可视化与动态封面", ["視覺化與動態封面", "Visualizer & Motion Art", "ビジュアライザと動的アート", "시각화 및 모션 커버"]),
        ("可视化页面刷新率", ["視覺化頁面更新率", "Visualizer Refresh Rate", "ビジュアライザ更新レート", "시각화 화면 주사율"]),
        ("自适应 [60/72]", ["自適應 [60/72]", "Adaptive [60/72]", "自動 [60/72]", "자동 [60/72]"]),
        ("垂直同步", ["垂直同步", "VSync", "VSync", "수직동기화"]),
        ("自定义", ["自訂", "Custom", "カスタム", "사용자 지정"]),
        ("后台失焦时歌词页自动降频（60/72 自适应）", [
            "背景失焦時歌詞頁自動降頻（60/72 自適應）",
            "Throttle lyrics FPS when unfocused (60/72 Adaptive)",
            "非アクティブ時に歌詞画面のFPSを自動制限 (60/72)",
            "백그라운드 시 가사 화면 주사율 자동 절전 (60/72)"
        ]),
        ("默认关闭（窗口失去焦点仍满帧渲染）；开启后失焦自动切换为 60/72 自适应省电", [
            "預設關閉（視窗失去焦點仍滿幀算繪）；開啟後失焦自動切換為 60/72 自適應省電",
            "Off by default (full FPS even unfocused); enable to drop to 60/72 Adaptive for power saving",
            "既定オフ（非アクティブでもフルFPS）。オンで省電力モードへ自動切替",
            "기본 꺼짐(비활성 시에도 최대 FPS 유지). 켜면 60/72 절전 모드로 자동 전환"
        ]),
        ("西文歌词按词律动", ["西文歌詞按詞律動", "Latin Word-by-Word Motion", "欧文歌詞を単語単位でアニメーション", "영문 가사 단어 단위 모션"]),
        ("英文以完整单词为单位扫光与上浮，关闭后按单字母细分", [
            "英文以完整單字為單位掃光與上浮，關閉後按單字母細分",
            "Sweep glow & lift per whole word for Latin lyrics; turn off for per-letter animation",
            "英単語単位で光と浮き上がりを描画（オフで1文字単位）",
            "영문 가사를 단어 단위로 강조 및 모션 처리 (끄면 글자 단위)"
        ]),
        ("自动检测歌词强调", ["自動偵測歌詞強調", "Auto Emphasis Detection", "強調フレーズ自動検出", "강조 가사 자동 감지"]),
        ("开启时对长拖音自动触发光效；关闭仅保留歌词原标记强调", [
            "開啟時對長拖音自動觸發光效；關閉僅保留歌詞原標記強調",
            "Automatically adds glow on long sustained notes; off keeps explicit lyric emphasis tags only",
            "長い伸ばし音に自動で光彩を付与（オフで元タグのみ）",
            "긴 여음에 자동으로 빛 효과 적용 (끄면 원본 강조 태그만 유지)"
        ]),
        ("歌词进度边界弹性波浪", ["歌詞進度邊界彈性波浪", "Frontier Elastic Wave", "進捗フロンティア弾性ウェーブ", "가사 경계 탄성 웨이브"]),
        ("沿高亮前沿微倾上浮防中文字割裂，关闭则整字整体上浮", [
            "沿高亮前沿微傾上浮防中文字割裂，關閉則整字整體上浮",
            "Smooth frontier tilt-lift that prevents CJK glyph tearing; off lifts whole characters uniformly",
            "ハイライト境界に沿って滑らかに傾き上昇（文字割れを防止）",
            "강조 경계를 따라 부드럽게 상승하여 글자 깨짐을 방지합니다"
        ]),
        ("歌词页流动封面纹理 (FreeBlur)", ["歌詞頁流動封面紋理 (FreeBlur)", "Flowing Cover Mesh (FreeBlur)", "流動アートワーク背景 (FreeBlur)", "유동 커버 배경 (FreeBlur)"]),
        ("开启后减轻背景模糊以保留流动封面轮廓；关闭为默认柔和扩散流光", [
            "開啟後減輕背景模糊以保留流動封面輪廓；關閉為預設柔和擴散流光",
            "Lighter blur that preserves flowing cover contours; off uses soft diffused aurora glow",
            "ぼかしを弱めてジャケットの流動感を強調（オフで柔らかなオーロラ）",
            "블러를 줄여 앨범 커버의 유동적인 윤곽을 유지합니다"
        ]),
        ("末尾停留整词渐亮", ["末尾停留整詞漸亮", "End-Hold Full-Word Glow", "語尾ホールド全体発光", "끝 머무름 전체 발광"]),
        ("高亮进度停在强调字词末尾时，整词发光逐渐增强至前沿亮度", [
            "高亮進度停在強調字詞末尾時，整詞發光逐漸增強至前沿亮度",
            "Gradually brightens the entire emphasized word while holding at its trailing boundary",
            "強調ワードの末尾で一時停止中、単語全体の発光を徐々に強めます",
            "강조 단어 끝에 머무를 때 단어 전체의 빛이 점진적으로 밝아집니다"
        ]),
        ("未唱歌词轻度降采样节能", ["未唱歌詞輕度降採樣節能", "Downsample Inactive Lyrics", "未再生歌詞の軽量ダウンサンプリング", "비활성 가사 저전력 다운샘플링"]),
        ("关闭为原生 1× 高清景深模糊；开启后未唱行 0.75× 渲染节能", [
            "關閉為原生 1× 高清景深模糊；開啟後未唱行 0.75× 算繪節能",
            "Off renders crisp 1× depth-of-field blur; on renders inactive lines at 0.75× to save GPU power",
            "オフで1×高精細ぼかし、オンで非アクティブ行を0.75×描画して省電力化",
            "끄면 1× 선명한 심도 블러, 켜면 비활성 행을 0.75×로 렌더링해 GPU 절약"
        ]),
        ("歌词页沉浸模式", ["歌詞頁沉浸模式", "Lyrics Immersive Mode", "歌詞没入モード", "가사 몰입 모드"]),
        ("开启后隐藏歌词页四角所有控件，仅保留背景、封面、播放控制与歌词；鼠标移近角落自动渐显", [
            "開啟後隱藏歌詞頁四角所有控制項，僅保留背景、封面、播放控制與歌詞；滑鼠移近角落自動漸顯",
            "Hides all corner chrome on the lyrics screen, keeping only cover, playback, lyrics & aurora; hover near a corner to reveal",
            "四隅のUIを非表示にして背景・ジャケット・再生・歌詞のみを表示（カーソル接近で自動表示）",
            "네 모서리 UI를 숨기고 배경·커버·재생 컨트롤·가사만 표시 (마우스 접근 시 자동 표시)"
        ]),
        ("非强调歌词附加发光 / 放大", ["非強調歌詞附加發光 / 放大", "Non-Emphasis Glow / Scale", "通常歌詞の発光・拡大", "일반 가사 발광 / 확대"]),
        ("默认仅上浮，仅强调词句高亮放大与发光", [
            "預設僅上浮，僅強調詞句高亮放大與發光",
            "Subtle lift only by default; glow & scale reserved for emphasized phrases",
            "既定では浮き上がりのみ。強調フレーズに発光・拡大を適用",
            "기본은 상승 모션만 적용되며 강조 구절에만 발광/확대가 적용됩니다"
        ]),
        ("关闭（默认）", ["關閉（預設）", "Off (Default)", "オフ（既定）", "꺼짐 (기본)"]),
        ("仅发光", ["僅發光", "Glow Only", "発光のみ", "발광만"]),
        ("仅放大", ["僅放大", "Scale Only", "拡大のみ", "확대만"]),
        ("发光 + 放大", ["發光 + 放大", "Glow + Scale", "発光＋拡大", "발광 + 확대"]),
        ("动态封面（实验性）", ["動態封面（實驗性）", "Motion Artwork", "モーションアートワーク", "모션 아트워크"]),
        ("仅在主页与歌词页启用纯 Win32 硬件解码动态封面，新发现与广播保持静态高清封面", [
            "僅在首頁與歌詞頁啟用純 Win32 硬體解碼動態封面，新發現與廣播保持靜態高清封面",
            "Hardware-decoded animated album covers on Home, Album/Playlist Detail & Lyrics; static HD covers elsewhere",
            "ホーム・詳細・歌詞画面でハードウェアデコード動的カバーを再生",
            "홈, 상세 페이지 및 가사 화면에서 하드웨어 디코딩 모션 커버 재생"
        ]),
        ("实时频谱播放图标", ["即時頻譜播放圖示", "Live EQ Icon Spectrum", "リアルタイムEQアイコン", "실시간 스펙트럼 아이콘"]),
        ("未打开可视化页时，播放封面五条竖线与侧栏可视化图标仍随实际音频实时跳动；关闭可停用后台采样", [
            "未開啟視覺化頁時，播放封面五條豎線與側欄視覺化圖示仍隨實際音訊即時跳動；關閉可停用背景採樣",
            "Animates playing cover bars & sidebar Visualizer icon to live audio even when Visualizer is closed",
            "ビジュアライザ非表示時も再生バーとアイコンを実音声に連動（オフでバックグラウンド計測停止）",
            "시각화 페이지가 닫혀 있어도 커버 이퀄라이저와 아이콘이 실시간 오디오에 반응합니다"
        ]),
        ("歌词页封面清晰度", ["歌詞頁封面清晰度", "Lyrics Cover Clarity", "歌詞画面のカバー画質", "가사 화면 커버 선명도"]),
        ("仅作用于歌词页（自动：2K 及以上物理分辨率关闭压缩，切歌时生效）", [
            "僅作用於歌詞頁（自動：2K 及以上實體解析度關閉壓縮，切歌時生效）",
            "Lyrics page only (Auto: disables compression at 2K+ physical resolution; applies on next track)",
            "歌詞画面のみ適用（自動：物理解像度2K以上で圧縮オフ、次の曲から反映）",
            "가사 화면에만 적용 (자동: 2K 이상 물리 해상도에서 압축 끄기, 다음 곡부터 적용)"
        ]),
        ("开启压缩", ["開啟壓縮", "Compressed", "圧縮オン", "압축 켜기"]),
        ("关闭压缩", ["關閉壓縮", "Uncompressed", "圧縮オフ", "압축 끄기"]),

        ("外观、性能与内存", ["外觀、效能與記憶體", "Appearance, Performance & Memory", "外観・パフォーマンス・メモリ", "외관, 성능 및 메모리"]),
        ("沉浸式窗口边框圆角", ["沉浸式視窗邊框圓角", "Window Corner Radius", "ウィンドウ角丸半径", "창 모서리 둥글기"]),
        ("直角 0px", ["直角 0px", "Sharp 0px", "直角 0px", "직각 0px"]),
        ("默认 12px", ["預設 12px", "Default 12px", "既定 12px", "기본 12px"]),
        ("大圆角 22px", ["大圓角 22px", "Rounded 22px", "大角丸 22px", "둥글게 22px"]),
        ("液态玻璃材质", ["液態玻璃材質", "Liquid Glass Material", "リキッドガラス質感", "리퀴드 글래스 재질"]),
        ("液态玻璃风格", ["液態玻璃風格", "Liquid Glass Style", "リキッドガラススタイル", "리퀴드 글래스 스타일"]),
        ("自适应", ["自適應", "Adaptive", "自動", "자동"]),
        ("清澈通透", ["清澈通透", "Clear", "クリア", "투명"]),
        ("柔和磨砂", ["柔和磨砂", "Frosted", "フロスト", "반투명"]),
        ("光学折射强度", ["光學折射強度", "Optical Refraction", "光学屈折の強さ", "광학 굴절 강도"]),
        ("边缘色散强度", ["邊緣色散強度", "Edge Dispersion", "エッジ色収差の強さ", "가장자리 색분산 강도"]),
        ("默认关闭；开启后侧栏与控件启用实时折射与流光边", [
            "預設關閉；開啟後側欄與控制項啟用即時折射與流光邊",
            "Off by default; enables live backdrop refraction and specular rims on sidebar & floating controls",
            "既定オフ。オンでサイドバーとボタンにリアルタイム屈折ガラスを適用",
            "기본 꺼짐. 켜면 사이드바와 컨트롤에 실시간 굴절 유리 효과를 적용합니다"
        ]),
        ("减弱动态效果", ["減弱動態效果", "Reduce Motion", "視差・アニメ軽減", "동작 줄이기"]),
        ("收敛弹簧、封面展开与粒子运动（不影响歌词页流光背景）", [
            "收斂彈簧、封面展開與粒子運動（不影響歌詞頁流光背景）",
            "Dampens springs, cover transitions & particle motion (preserves lyrics aurora background)",
            "スプリング・展開アニメ・粒子を抑制（歌詞背景のオーロラは維持）",
            "스프링, 커버 전환 및 파티클 동작을 줄입니다 (가사 오로라 배경 유지)"
        ]),
        ("降低透明度", ["降低透明度", "Reduce Transparency", "透明度を下げる", "투명도 줄이기"]),
        ("将侧栏与浮层切换为纯色表面（不影响歌词页流光背景）", [
            "將側欄與浮層切換為純色表面（不影響歌詞頁流光背景）",
            "Switches sidebar & popovers to solid surfaces (preserves lyrics aurora background)",
            "サイドバーやポップオーバーを不透明表示に変更（歌詞オーロラ背景は維持）",
            "사이드바와 팝오버를 불투명 표면으로 전환합니다 (가사 오로라 배경 유지)"
        ]),
        ("增强内存释放", ["增強記憶體釋放", "Aggressive Memory Trim", "メモリ解放強化", "메모리 해제 강화"]),
        ("高频回收封面/缓存并压缩工作集（推荐与减弱动态效果一并开启）", [
            "高頻回收封面/快取並壓縮工作集（推薦與減弱動態效果一併開啟）",
            "Frequently trims artwork/GPU caches & working set to minimize RAM usage",
            "アートワーク・GPUキャッシュとワーキングセットを積極的に解放して省メモリ化",
            "커버·GPU 캐시와 작업 집합을 자주 정리하여 메모리 사용량을 최소화합니다"
        ]),

        // --- Spatial Audio Disclosure ---
        ("空间音频与声场选项", ["空間音訊與聲場選項", "Spatial Audio & Soundstage", "空間オーディオと音場設定", "공간 음향 및 사운드스테이지"]),
        ("杜比全景声", ["杜比全景聲", "Dolby Atmos", "Dolby Atmos", "Dolby Atmos"]),
        ("(搁置功能 大概率不能用)", [
            "(擱置功能 大機率不能用)",
            "(Shelved feature, likely non-functional)",
            "(保留機能・動作しない可能性が高いです)",
            "(보류된 기능, 작동하지 않을 가능성이 높음)"
        ]),
        ("自动", ["自動", "Auto", "自動", "자동"]),
        ("始终开启", ["始終開啟", "Always On", "常にオン", "항상 켜기"]),
        ("关闭", ["關閉", "Off", "オフ", "끄기"]),
        ("本地双耳空间渲染 (HRTF)", ["本機雙耳空間算繪 (HRTF)", "Local Binaural HRTF", "ローカルバイノーラル (HRTF)", "로컬 바이노럴 (HRTF)"]),
        ("对立体声信号进行外化头影与早期反射渲染（需两路可用输出端点）", [
            "對立體聲訊號進行外化頭影與早期反射算繪（需兩路可用輸出端點）",
            "Externalizes stereo audio with HRTF head-shadow & early reflections (requires 2 endpoints)",
            "ステレオ信号にHRTF頭部伝達関数と初期反射を適用",
            "스테레오 신호에 HRTF 및 초기 반사 공간 렌더링 적용"
        ]),
        ("直通中", ["直通中", "Bypassed", "バイパス中", "바이패스 중"]),
        ("直通对比", ["直通對比", "Bypass A/B", "バイパス比較", "바이패스 비교"]),
        ("声场风味预设", ["聲場風味預設", "Spatial Presets", "音場プリセット", "음장 프리셋"]),
        ("影院空间", ["影院空間", "Cinema", "シネマ", "시네마"]),
        ("近场监听", ["近場監聽", "Nearfield", "ニアフィールド", "니어필드"]),
        ("音乐厅", ["音樂廳", "Concert Hall", "コンサートホール", "콘서트홀"]),
        ("人声聚焦", ["人聲聚焦", "Intimate Vocal", "ボーカル重視", "보컬 포커스"]),

        // --- About & Updates ---
        ("关于与更新", ["關於與更新", "About & Updates", "情報とアップデート", "정보 및 업데이트"]),
        ("检查更新", ["檢查更新", "Check Updates", "更新確認", "업데이트 확인"]),
        ("正在检查...", ["正在檢查...", "Checking...", "確認中...", "확인 중..."]),
        ("GitHub 仓库", ["GitHub 儲存庫", "GitHub Repo", "GitHub リポジトリ", "GitHub 저장소"]),
        ("前往下载新版本", ["前往下載新版本", "Download Update", "新版をダウンロード", "업데이트 다운로드"]),
        ("点击「检查更新」向 GitHub Releases 查询最新版本", [
            "點擊「檢查更新」向 GitHub Releases 查詢最新版本",
            "Click 'Check Updates' to query the latest release on GitHub Releases",
            "「更新確認」をクリックして GitHub Releases の最新版を確認",
            "'업데이트 확인'을 눌러 GitHub Releases의 최신 버전을 확인하세요"
        ]),
        ("歌词动效与同步参考了 LyricsBlossom 及其作者分享的资料", [
            "歌詞動效與同步參考了 LyricsBlossom 及其作者分享的資料",
            "Lyrics motion & sync inspired by LyricsBlossom and its author's technical insights",
            "歌詞アニメーションは LyricsBlossom の設計思想を参考にしています",
            "가사 모션 및 동기화는 LyricsBlossom의 설계를 참고했습니다"
        ]),

        // --- Visualizer Modes, Audio Inspector & Badges ---
        ("音质鉴真", ["音質鑑真", "Audio Inspector", "音質鑑定", "음질 감별"]),
        ("全景声场", ["全景聲場", "Soundfield Lab", "音場ラボ", "사운드필드"]),
        ("AudioLink", ["AudioLink", "AudioLink", "AudioLink", "AudioLink"]),
        ("声链脉冲", ["聲鏈脈衝", "AudioLink", "AudioLink", "오디오링크"]),
        ("曲面舞台", ["曲面舞台", "Curved Stage", "曲面ステージ", "커브드 스테이지"]),
        ("大屏 · 色弦波浪", ["大屏 · 色弦波浪", "Wall · ColorChord", "大画面 · 色弦波", "월 · 컬러코드"]),
        ("大屏 · 频谱柱阵", ["大屏 · 頻譜柱陣", "Wall · Spectrum", "大画面 · スペクトル", "월 · 스펙트럼"]),
        ("大屏 · 脉冲矩阵", ["大屏 · 脈衝矩陣", "Wall · Pulse Grid", "大画面 · パルス格子", "월 · 펄스 매트릭스"]),
        ("大屏 · 星云等高", ["大屏 · 星雲等高", "Wall · Contour", "大画面 · 等高星雲", "월 · 성운 등고선"]),
        ("三角 · 声链开", ["三角 · 聲鏈開", "Tri · Link On", "三角 · リンクON", "삼각 · 링크 켜짐"]),
        ("三角 · 声链关", ["三角 · 聲鏈關", "Tri · Link Off", "三角 · リンクOFF", "삼각 · 링크 꺼짐"]),
        ("矩阵堆芯", ["矩陣堆芯", "Matrix Core", "マトリクス炉心", "매트릭스 코어"]),
        ("控制棒阵", ["控制棒陣", "Control Rods", "制御棒アレイ", "제어봉 배열"]),
        ("脉冲隧道", ["脈衝隧道", "Pulse Tunnel", "パルストンネル", "펄스 터널"]),
        ("声链地形", ["聲鏈地形", "Chrono Terrain", "クロノ地形", "크로노 지형"]),
        ("色弦矩阵", ["色弦矩陣", "ColorChord Matrix", "色弦マトリクス", "컬러코드 매트릭스"]),
        ("纯线波纹", ["純線波紋", "Minimal Lines", "ミニマルライン", "미니멀 라인"]),
        ("等高线谱", ["等高線譜", "Contour Lines", "等高線スペクトル", "등고선 스펙트럼"]),
        ("同心圆脉冲", ["同心圓脈衝", "Concentric Rings", "同心円パルス", "동심원 펄스"]),
        ("氛围灯影", ["氛圍燈影", "Ambient Lights", "アンビエントライト", "앰비언트 라이트"]),
        ("KIAI", ["KIAI", "KIAI", "KIAI", "KIAI"]),
        ("副歌 · 神经模型", ["副歌 · 神經模型", "Chorus · Neural", "サビ · 神経モデル", "후렴 · 신경망"]),
        ("副歌 · 启发式", ["副歌 · 啟發式", "Chorus · Heuristic", "サビ · 経験則", "후렴 · 휴리스틱"]),
        ("神经模型", ["神經模型", "Neural", "神経モデル", "신경망"]),
        ("启发式", ["啟發式", "Heuristic", "経験則", "휴리스틱"]),
        ("响应 · 激进", ["響應 · 激進", "Response · Fast", "反応 · 積極", "반응 · 빠름"]),
        ("响应 · 保守", ["響應 · 保守", "Response · Steady", "反応 · 安定", "반응 · 안정"]),
        ("激进", ["激進", "Fast", "積極", "빠름"]),
        ("保守", ["保守", "Steady", "安定", "안정"]),
        ("主半圆声场", ["主半圓聲場", "Primary Soundstage", "メイン半円音場", "메인 반원 음장"]),
        ("360° 李萨如", ["360° 李薩如", "360° Lissajous", "360° リサージュ", "360° 리사주"]),
        ("频段玫瑰图", ["頻段玫瑰圖", "Frequency Rose", "帯域ローズ", "주파수 로즈"]),
        ("声像瀑布", ["聲像瀑布", "Pan Waterfall", "定位ウォーターフォール", "팬 워터폴"]),
        ("分频相位与声宽", ["分頻相位與聲寬", "5-Band Phase & Width", "帯域別位相・音幅", "5밴드 위상·음폭"]),
        ("五频段", ["五頻段", "5-Band", "5帯域", "5밴드"]),
        ("声宽", ["聲寬", "Width", "音幅", "음폭"]),
        ("频谱与示波", ["頻譜與示波", "Spectrum & Scope", "スペクトラム", "스펙트럼"]),
        ("声场图", ["聲場圖", "Soundstage", "音場マップ", "사운드스테이지"]),
        ("反应堆芯", ["反應堆芯", "Reactor Core", "リアクター", "리액터 코어"]),
        ("律动圆环", ["律動圓環", "Rhythm Ring", "リズムリング", "리듬 링"]),
        ("XP 波形", ["XP 波形", "XP Bars", "XP バー", "XP 바"]),
        ("XP 炼金", ["XP 煉金", "XP Alchemy", "XP アルケミー", "XP 알케미"]),
        ("云析仪表", ["雲析儀表", "Analysis Deck", "解析デッキ", "분석 덱"]),
        ("丝绸波纹", ["絲綢波紋", "Silk & Pool", "シルク波紋", "실크 파문"]),
        ("时计星轨", ["時計星軌", "Pendolo", "時計星軌", "시계 궤도"]),
        ("绘光舞台", ["繪光舞台", "Lumiere Stage", "光彩ステージ", "루민 스테이지"]),
        ("海洋薄雾", ["海洋薄霧", "Ocean Mist", "オーシャンミスト", "오션 미스트"]),
        ("火焰风暴", ["火焰風暴", "Fire Storm", "ファイアストーム", "파이어 스톰"]),
        ("经典绿条 (WMP10)", ["經典綠條 (WMP10)", "Classic Bars (WMP10)", "クラシックバー (WMP10)", "클래식 바 (WMP10)"]),
        ("经典绿条 (WMP9)", ["經典綠條 (WMP9)", "Classic Bars (WMP9)", "クラシックバー (WMP9)", "클래식 바 (WMP9)"]),
        ("复古示波", ["復古示波", "Retro Scope", "レトロスコープ", "레트로 스코프"]),
        ("随机炼金", ["隨機煉金", "Random Alchemy", "ランダム錬金", "랜덤 알케미"]),
        ("漩涡流丝", ["漩渦流絲", "Swirl Silk", "渦巻きシルク", "소용돌이 실크"]),
        ("万花镜影", ["萬花鏡影", "Kaleidoscope", "万華鏡", "만화경"]),
        ("织带星芒", ["織帶星芒", "Comb Ribbon", "リボン星芒", "리본 성망"]),
        ("丝绸流光", ["絲綢流光", "Silk Sheen", "シルク流光", "실크 광택"]),
        ("夏日波纹", ["夏日波紋", "Summer Pool", "サマープール", "여름 물결"]),
        ("隐现像素", ["隱現像素", "Latent Dither", "レイテント粒子", "레이턴트 픽셀"]),
        ("立体声频谱", ["立體聲頻譜", "Stereo Spectrum", "ステレオスペクトラム", "스테레오 스펙트럼"]),
        ("频谱瀑布", ["頻譜瀑布", "Spectrogram", "スペクトログラム", "스펙트로그램"]),
        ("响度曲线", ["響度曲線", "Loudness Curve", "ラウドネス曲線", "라우드니스 곡선"]),
        ("声道平衡", ["聲道平衡", "Stereo Balance", "チャンネルバランス", "스테레오 밸런스"]),
        ("相位相关", ["相位相關", "Phase Correlation", "位相相関", "위상 상관"]),
        ("低频", ["低頻", "Low", "低域", "저음"]),
        ("中频", ["中頻", "Mid", "中域", "중음"]),
        ("高频", ["高頻", "High", "高域", "고음"]),
        ("系统声音 (System)", ["系統聲音 (System)", "System Audio", "システム音声", "시스템 오디오"]),
        ("采样中", ["採樣中", "Sampling", "計測中", "샘플링 중"]),
        ("分析中", ["分析中", "Analyzing", "分析中", "분석 중"]),
        ("分析中...", ["分析中...", "Analyzing...", "分析中...", "분석 중..."]),
        ("等待音频", ["等待音訊", "Awaiting Audio", "音声待機中", "오디오 대기 중"]),
        ("等待音频瞬态包络", ["等待音訊瞬態包絡", "Awaiting audio transients", "音声トランジェント待機中", "오디오 신호 대기 중"]),
        ("静音待命", ["靜音待命", "Silent Standby", "無音待機", "무음 대기"]),
        ("正在监听系统音频流", ["正在監聽系統音訊串流", "Monitoring system audio stream", "システム音声ストリームを監視中", "시스템 오디오 스트림 모니터링 중"]),
        ("冻结", ["凍結", "Freeze", "一時停止", "정지"]),
        ("恢复", ["恢復", "Resume", "再開", "재개"]),
        ("重测", ["重測", "Reset", "リセット", "재측정"]),
        ("自动清零", ["自動清零", "Auto Reset", "自動リセット", "자동 초기화"]),
        ("保持", ["保持", "Hold", "保持", "유지"]),
        ("单色", ["單色", "Mono", "単色", "단색"]),
        ("低", ["低", "Low", "低", "낮음"]),
        ("中低", ["中低", "Low", "中低", "중저"]),
        ("中", ["中", "Medium", "中", "중간"]),
        ("中高", ["中高", "High", "中高", "중고"]),
        ("高", ["高", "High", "高", "높음"]),
        ("慢速", ["慢速", "Slow", "低速", "느림"]),
        ("加快", ["加快", "Fast", "高速", "빠름"]),
        ("控制棒视图 · 点击画面切换立体发光堆芯", [
            "控制棒視圖 · 點擊畫面切換立體發光堆芯",
            "Control Rods · Click canvas for 3D Core",
            "制御棒ビュー・クリックで立体コアへ切替",
            "제어봉 뷰 · 클릭하여 3D 코어로 전환"
        ]),
        ("立体发光堆芯 · 点击画面切换控制棒视图", [
            "立體發光堆芯 · 點擊畫面切換控制棒視圖",
            "3D Reactor Core · Click canvas for Control Rods",
            "立体コア・クリックで制御棒ビューへ切替",
            "3D 코어 · 클릭하여 제어봉 뷰로 전환"
        ]),
        ("高解析度无损", ["高解析度無損", "Hi-Res Lossless", "ハイレゾロスレス", "고해상도 무손실"]),
        ("无损", ["無損", "Lossless", "ロスレス", "무손실"]),
        ("无损 Lossless", ["無損 Lossless", "Lossless", "ロスレス", "무손실"]),
        ("CD 无损", ["CD 無損", "CD Lossless", "CD ロスレス", "CD 무손실"]),
        ("无损 PCM", ["無損 PCM", "Lossless PCM", "ロスレス PCM", "무손실 PCM"]),
        ("无损音频", ["無損音訊", "Lossless Audio", "ロスレスオーディオ", "무손실 오디오"]),
        ("高码率有损", ["高碼率有損", "High-Bitrate Lossy", "高ビットレート非可逆", "고비트레이트 손실"]),
        ("标准有损", ["標準有損", "Standard Lossy", "標準非可逆", "표준 손실"]),
        ("中等有损", ["中等有損", "Medium Lossy", "中ビットレート非可逆", "중간 손실"]),
        ("低码率有损", ["低碼率有損", "Low-Bitrate Lossy", "低ビットレート非可逆", "저비트레이트 손실"]),
        ("声学段落", ["聲學段落", "Acoustic Passage", "アコースティック区間", "어쿠스틱 구간"]),
        ("2.0 立体声", ["2.0 立體聲", "2.0 Stereo", "2.0 ステレオ", "2.0 스테레오"]),
        ("16ch JOC 空间音频", ["16ch JOC 空間音訊", "16ch JOC Spatial", "16ch JOC 空間オーディオ", "16ch JOC 공간 음향"]),
        ("高效省流 AAC", ["高效省流 AAC", "High-Efficiency AAC", "高効率 AAC", "고효율 AAC"]),
        ("开始播放后将实时采样输出信号，分析有效频谱上限、MDCT 子带连续度与量化位深特征。", [
            "開始播放後將即時採樣輸出訊號，分析有效頻譜上限、MDCT 子帶連續度與量化位深特徵。",
            "Start playback to sample real-time audio output, measuring bandwidth ceiling, MDCT continuity & bit-depth.",
            "再生を開始するとリアルタイムに信号を計測し、帯域上限・MDCT連続性・ビット深度を解析します。",
            "재생을 시작하면 실시간 오디오 출력을 분석하여 대역폭 상한, MDCT 연속성 및 비트 심도를 측정합니다."
        ]),

        // --- Common Status & Banner Notices ---
        ("正在缓冲音频流…", ["正在緩衝音訊串流…", "Buffering audio stream...", "オーディオをバッファリング中...", "오디오 스트림 버퍼링 중..."]),
        ("正在连接音源准备播放…", ["正在連線音源準備播放…", "Connecting audio source...", "音源に接続中...", "음원 연결 중..."]),
        ("已添加到资料库", ["已加入資料庫", "Added to Library", "ライブラリに追加しました", "보관함에 추가되었습니다"]),
        ("已开启歌词沉浸模式（鼠标移近四角时自动显示控件）", [
            "已開啟歌詞沉浸模式（滑鼠移近四角時自動顯示控制項）",
            "Immersive lyrics enabled (hover near corners to reveal controls)",
            "歌詞没入モードをオンにしました（四隅にカーソルを近づけると表示）",
            "가사 몰입 모드가 켜졌습니다 (모서리에 마우스를 대면 컨트롤 표시)"
        ]),
        ("已关闭歌词沉浸模式", ["已關閉歌詞沉浸模式", "Immersive lyrics disabled", "歌詞没入モードをオフにしました", "가사 몰입 모드가 꺼졌습니다"]),
        ("已载入本地同步歌词文件", ["已載入本機同步歌詞檔案", "Loaded local synced lyrics", "ローカル同期歌詞を読み込みました", "로컬 싱크 가사를 불러왔습니다"]),
        ("已从剪贴板载入同步歌词", ["已從剪貼簿載入同步歌詞", "Loaded synced lyrics from clipboard", "クリップボードから歌詞を読み込みました", "클립보드에서 싱크 가사를 불러왔습니다"]),
        ("未登录网易云账号（游客模式可浏览榜单并播放免费音源）", [
            "未登入網易雲帳號（訪客模式可瀏覽榜單並播放免費音源）",
            "Not signed in (Guest mode can browse charts & play free tracks)",
            "未ログイン（ゲストモードでチャート閲覧・無料曲再生が可能）",
            "로그인 안 됨 (게스트 모드로 차트 탐색 및 무료 곡 재생 가능)"
        ]),
        ("未配置 QQ 音乐 Cookie（游客模式可浏览全站并播放免费曲目）", [
            "未設定 QQ 音樂 Cookie（訪客模式可瀏覽全站並播放免費曲目）",
            "Cookie not set (Guest mode can browse catalog & play free tracks)",
            "Cookie未設定（ゲストモードで全曲検索・無料曲再生が可能）",
            "쿠키 미설정 (게스트 모드로 탐색 및 무료 곡 재생 가능)"
        ]),
        ("尚未检测到活跃的外部媒体会话（在 Spotify / 网易云客户端 / QQ 音乐客户端 / 浏览器播放即可自动接管）", [
            "尚未偵測到活躍的外部媒體工作階段（在 Spotify / 網易雲 / QQ 音樂 / 瀏覽器播放即可自動接管）",
            "No active external media session detected (play audio in Spotify, browser, or any app to link automatically)",
            "アクティブな外部メディアセッションが見つかりません（Spotifyやブラウザで再生すると自動連携）",
            "활성화된 외부 미디어 세션이 없습니다 (Spotify나 브라우저에서 재생하면 자동 연동됩니다)"
        ]),
        ("已连接 Apple Music 账号：将自动逐首匹配曲库歌曲并新建 Apple Music 云端歌单。", [
            "已連結 Apple Music 帳號：將自動逐首配對曲庫歌曲並新建 Apple Music 雲端歌單。",
            "Apple Music connected: tracks will be matched one by one and saved to a new cloud playlist.",
            "Apple Music連携済み：1曲ずつ照合して新しいクラウドプレイリストを作成します。",
            "Apple Music 연결됨: 곡을 하나씩 매칭하여 새 클라우드 플레이리스트로 생성합니다."
        ]),
        ("已开启未命中自动补录：曲库命中的歌曲直接写入云端歌单，未命中歌曲自动下载并转为 ALAC/MP3 导入 Apple Music 资料库。", [
            "已開啟未命中自動補錄：曲庫命中的歌曲直接寫入雲端歌單，未命中歌曲自動下載並轉為 ALAC/MP3 匯入 Apple Music 資料庫。",
            "Fallback auto-upload enabled: matched tracks go to the cloud playlist; unmatched tracks are downloaded, converted to ALAC/MP3, and staged into Apple Music Library.",
            "未一致曲の自動補完オン：一致曲はクラウドプレイリストへ追加し、未一致曲は自動ダウンロード・ALAC/MP3変換してライブラリへ取り込みます。",
            "미일치 곡 자동 보완 켜짐: 일치 곡은 클라우드 플레이리스트에 추가되고, 미일치 곡은 자동 다운로드 후 ALAC/MP3로 변환하여 Apple Music 보관함에 가져옵니다."
        ]),
        ("已连接网易云音乐账号：将自动逐首匹配网易云曲库并新建云端歌单。", [
            "已連結網易雲音樂帳號：將自動逐首配對網易雲曲庫並新建雲端歌單。",
            "NetEase account connected: tracks will be matched and saved to a new NetEase cloud playlist.",
            "NetEase連携済み：1曲ずつ照合して新しいクラウドプレイリストを作成します。",
            "넷이즈 계정 연결됨: 곡을 하나씩 매칭하여 새 클라우드 플레이리스트로 생성합니다."
        ]),
        ("将在 QQ 音乐全库逐首匹配并生成可一键切换直出播放的跨平台队列。", [
            "將在 QQ 音樂全庫逐首配對並產生可一鍵切換直出播放的跨平台佇列。",
            "Matches tracks across QQ Music and builds a ready-to-play cross-platform queue.",
            "QQ Musicから1曲ずつ照合し、そのまま切替再生できるキューを生成します。",
            "QQ 뮤직에서 곡을 매칭하여 바로 전환 재생할 수 있는 큐를 생성합니다."
        ]),
        ("提示：尚未绑定 Apple Music Media-User-Token，请先前往「设置」绑定后再复制。", [
            "提示：尚未綁定 Apple Music Media-User-Token，請先前往「設定」綁定後再複製。",
            "Note: Bind your Apple Music Media-User-Token in Settings before transferring to Apple Music.",
            "ヒント：設定で Apple Music Media-User-Token を登録してから複製してください。",
            "안내: Apple Music으로 복사하려면 먼저 설정에서 Media-User-Token을 등록하세요."
        ]),
        ("提示：尚未登录网易云音乐账号，请先前往「设置」扫码或粘贴 Cookie 登录。", [
            "提示：尚未登入網易雲音樂帳號，請先前往「設定」掃碼或貼上 Cookie 登入。",
            "Note: Sign in to NetEase via QR or Cookie in Settings before transferring to NetEase.",
            "ヒント：設定で NetEase にQRまたはCookieログインしてから複製してください。",
            "안내: 넷이즈로 복사하려면 먼저 설정에서 QR 또는 쿠키로 로그인하세요."
        ]),
        ("若原版 Apple Music 仍遇到点歌秒切、0:00 无声，可点击「一键修复」重置设备身份（自动备份）", [
            "若原版 Apple Music 仍遇到點歌秒切、0:00 無聲，可點擊「一鍵修復」重設裝置身分（自動備份）",
            "If official Apple Music still skips or stalls at 0:00, click 1-Click Repair to reset device identity (auto-backed up)",
            "公式 Apple Music でスキップや 0:00 停止が続く場合、「ワンクリック修復」でデバイスIDをリセット（自動バックアップ）",
            "공식 Apple Music에서 계속 건너뛰거나 0:00에 멈추면 '원클릭 복구'로 기기 ID를 재설정하세요 (자동 백업)"
        ]),
        ("若原版 Apple Music 出现无法播放或秒切，可点击「一键修复」备份并清理重定向", [
            "若原版 Apple Music 出現無法播放或秒切，可點擊「一鍵修復」備份並清理重新導向",
            "If official Apple Music cannot play or skips tracks, click 1-Click Repair to back up and clear redirections",
            "公式 Apple Music が再生できない場合、「ワンクリック修復」でリダイレクトをバックアップ・解除してください",
            "공식 Apple Music이 재생되지 않거나 건너뛰면 '원클릭 복구'로 리디렉션을 백업 후 정리하세요"
        ]),
        ("已读取登录", ["已讀取登入", "Signed In", "ログイン済", "로그인됨"]),
        ("订阅有效（可直接播放）", ["訂閱有效（可直接播放）", "Active Subscription (Ready to Play)", "サブスクリプション有効（再生可）", "구독 활성 (재생 가능)"]),
        ("跟随系统", ["跟隨系統", "Auto (System)", "システムに従う", "시스템 자동"]),
        ("一起听", ["一起聽", "Listen Together", "一緒に聴く", "함께 듣기"]),
        ("网易云 · 一起听", ["網易雲 · 一起聽", "NetEase · Listen Together", "NetEase · 一緒に聴く", "넷이즈 · 함께 듣기"]),
        ("创建一起听房间", ["建立一起聽房間", "Create Room", "ルーム作成", "방 만들기"]),
        ("粘贴链接加入", ["貼上連結加入", "Paste Link to Join", "リンク貼付で参加", "링크 붙여넣기 참가"]),
        ("同步手机当前房间", ["同步手機目前房間", "Sync Active Room", "進行中ルーム同期", "진행 중인 방 동기화"]),
        ("私信一起听邀请", ["私訊一起聽邀請", "Inbox Invitations", "DM 招待一覧", "받은 초대 메시지"]),
        ("刷新私信", ["重新整理私訊", "Refresh Inbox", "DM 更新", "새로고침"]),
        ("加入房间", ["加入房間", "Join Room", "参加", "참가"]),
        ("复制邀请链接", ["複製邀請連結", "Copy Invite Link", "招待リンクコピー", "초대 링크 복사"]),
        ("同步房主歌单", ["同步房主歌單", "Sync Queue", "キュー同期", "재생목록 동기화"]),
        ("立即校准进度", ["立即校準進度", "Resync Now", "再生位置同期", "지금 동기화"]),
        ("退出 / 结束房间", ["退出 / 結束房間", "Leave / End Room", "退出 / 終了", "나가기 / 종료"]),
        ("前往设置登录", ["前往設定登入", "Sign In in Settings", "設定でログイン", "설정에서 로그인"]),
        ("使用网易云「一起听」需要先登录网易云账号（支持扫码或粘贴 Cookie）。", [
            "使用網易雲「一起聽」需要先登入網易雲帳號（支援掃碼或貼上 Cookie）。",
            "Sign in to your NetEase account (QR or Cookie in Settings) to use Listen Together.",
            "一緒に聴くを使うには NetEase アカウントのログイン（QRまたはCookie）が必要です。",
            "함께 듣기를 사용하려면 설정에서 넷이즈 계정에 로그인하세요."
        ]),
        ("提示：复制好友发来的网易云一起听链接后，直接按 Ctrl+V 或点击「粘贴链接加入」即可与手机端同步听歌。", [
            "提示：複製好友發來的網易雲一起聽連結後，直接按 Ctrl+V 或點擊「貼上連結加入」即可與手機端同步聽歌。",
            "Tip: Copy a friend's NetEase Listen Together link and press Ctrl+V or click Paste Link to sync with their phone.",
            "ヒント：友達の一緒に聴くリンクをコピーして Ctrl+V または「リンク貼付で参加」でスマホと同期再生できます。",
            "팁: 친구의 함께 듣기 링크를 복사한 뒤 Ctrl+V 또는 링크 붙여넣기 참가를 눌러 동기화하세요."
        ]),
        ("暂无私信邀请 · 可点击「创建一起听房间」生成邀请链接发给好友", [
            "暫無私訊邀請 · 可點擊「建立一起聽房間」產生邀請連結發給好友",
            "No inbox invites yet — click Create Room to generate a share link for friends",
            "DM 招待はありません。「ルーム作成」で友達への招待リンクを作成できます",
            "받은 초대가 없습니다. '방 만들기'로 초대 링크를 생성해 친구에게 공유하세요."
        ]),
        ("等待好友通过邀请链接加入房间...", [
            "等待好友透過邀請連結加入房間...",
            "Waiting for friends to join via invite link...",
            "招待リンクからの友達の参加を待機中...",
            "초대 링크로 친구가 입장하길 기다리는 중..."
        ]),
        ("在 AM Light 任意播放一首网易云歌曲，将自动同步到一起听房间队列。", [
            "在 AM Light 任意播放一首網易雲歌曲，將自動同步到一起聽房間佇列。",
            "Play any NetEase song in AM Light to sync it automatically with the room.",
            "AM Light で任意の NetEase 楽曲を再生するとルームに自動同期されます。",
            "AM Light에서 넷이즈 곡을 재생하면 방 대기열에 자동 동기화됩니다."
        ]),
        ("已复制一起听邀请链接，发给好友用网易云打开即可加入", [
            "已複製一起聽邀請連結，發給好友用網易雲開啟即可加入",
            "Invite link copied — send it to friends to join from the NetEase app",
            "招待リンクをコピーしました。友達に送って参加してもらいましょう",
            "초대 링크를 복사했습니다. 친구에게 보내 함께 들어보세요"
        ]),
        ("对方已结束网易云一起听房间", [
            "對方已結束網易雲一起聽房間",
            "Partner ended the Listen Together room",
            "相手が一緒に聴くルームを終了しました",
            "상대방이 함께 듣기 방을 종료했습니다"
        ]),
        ("已退出网易云一起听房间", [
            "已退出網易雲一起聽房間",
            "Left the Listen Together room",
            "一緒に聴くルームを退出しました",
            "함께 듣기 방에서 나갔습니다"
        ]),
        ("粘贴口令/链接加入", ["貼上口令/連結加入", "Paste Code / Link", "コード・リンク貼付", "초대 링크 붙여넣기"]),
        ("创建房间与邀请互关", ["建立房間與邀請互關", "Room & Mutuals", "ルーム・相互フォロー", "방 만들기 · 맞팔 초대"]),
        ("房间控制与互关邀请", ["房間控制與互關邀請", "Room & Mutuals", "ルーム管理・招待", "방 제어 · 맞팔 초대"]),
        ("私信邀请", ["私訊邀請", "Inbox Invites", "DM 招待", "받은 초대"]),
        ("刷新互关", ["重新整理互關", "Refresh Friends", "友達更新", "맞팔 새로고침"]),
        ("邀请一起听", ["邀請一起聽", "Invite", "一緒に聴く招待", "함께 듣기 초대"]),
        ("再次邀请", ["再次邀請", "Re-invite", "再招待", "다시 초대"]),
        ("邀请", ["邀請", "Invite", "招待", "초대"]),
        ("已邀请", ["已邀請", "Invited", "招待済", "초대됨"]),
        ("互关好友", ["互關好友", "Mutual Friend", "相互フォロー", "맞팔 친구"]),
        ("互关 · VIP", ["互關 · VIP", "Mutual · VIP", "相互 · VIP", "맞팔 · VIP"]),
        ("关注 · VIP", ["關注 · VIP", "Following · VIP", "フォロー · VIP", "팔로잉 · VIP"]),
        ("关注好友", ["關注好友", "Following", "フォロー中", "팔로잉"]),
        ("黑胶 VIP", ["黑膠 VIP", "Vinyl VIP", "ブラックVIP", "바이닐 VIP"]),
        ("黑胶 SVIP", ["黑膠 SVIP", "Vinyl SVIP", "ブラックSVIP", "바이닐 SVIP"]),
        ("音乐包", ["音樂包", "Music Pack", "ミュージックパック", "뮤직 팩"]),
        ("普通用户", ["普通使用者", "Free User", "一般ユーザー", "일반 사용자"]),
        ("非 VIP", ["非 VIP", "Non-VIP", "非 VIP", "비 VIP"]),
        ("播放进度已与对方同步", ["播放進度已與對方同步", "Playback is synced with partner", "再生位置を相手と同期しました", "재생 위치가 상대방과 동기화되었습니다"]),
        ("已将进度校准至对方当前位置", ["已將進度校準至對方目前位置", "Synced playhead to partner", "相手の再生位置に合わせました", "상대방 재생 위치로 동기화했습니다"]),
        ("正在解析网易云一起听短链...", ["正在解析網易雲一起聽短鏈...", "Resolving NetEase short link...", "短縮リンクを解析中...", "단축 링크 확인 중..."]),
        ("支持网易云手机口令短链（如 https://163cn.tv/...）、完整分享链接或房间号，可直接按 Ctrl+V 加入。", [
            "支援網易雲手機口令短鏈（如 https://163cn.tv/...）、完整分享連結或房間號，可直接按 Ctrl+V 加入。",
            "Supports NetEase mobile short links (https://163cn.tv/...), full invite URLs, or room IDs. Press Ctrl+V to join.",
            "スマホの短縮リンク (https://163cn.tv/...) や招待URL、ルームIDに対応。Ctrl+V ですぐ参加できます。",
            "모바일 단축 링크(https://163cn.tv/...), 초대 URL, 방 ID를 지원합니다. Ctrl+V로 바로 참가하세요."
        ]),

        // --- Lyrics Menu, Queue, Liquid Glass v2 & Page Cache ---
        ("待播清单", ["待播清單", "Up Next", "再生キュー", "재생 대기열"]),
        ("左侧放大显示", ["左側放大顯示", "Enlarged Left Player", "左側プレイヤー拡大", "왼쪽 플레이어 확대"]),
        ("歌词中轴居中", ["歌詞中軸置中", "Center-Axis Lyrics", "歌詞を中央軸に配置", "가사 중앙축 정렬"]),
        ("歌词沉浸模式", ["歌詞沉浸模式", "Immersive Lyrics", "歌詞没入モード", "가사 몰입 모드"]),
        ("进入全屏", ["進入全螢幕", "Enter Full Screen", "フルスクリーンにする", "전체 화면으로 보기"]),
        ("退出全屏", ["退出全螢幕", "Exit Full Screen", "フルスクリーンを解除", "전체 화면 종료"]),
        ("全屏显示", ["全螢幕顯示", "Full Screen", "フルスクリーン", "전체 화면"]),
        ("全屏显示 (F11 / Alt+Enter)", [
            "全螢幕顯示 (F11 / Alt+Enter)",
            "Full Screen (F11 / Alt+Enter)",
            "フルスクリーン (F11 / Alt+Enter)",
            "전체 화면 (F11 / Alt+Enter)"
        ]),
        ("退出全屏 (Esc / F11)", [
            "退出全螢幕 (Esc / F11)",
            "Exit Full Screen (Esc / F11)",
            "フルスクリーン解除 (Esc / F11)",
            "전체 화면 종료 (Esc / F11)"
        ]),
        ("歌词偏移", ["歌詞偏移", "Lyrics Offset", "歌詞オフセット", "가사 오프셋"]),
        ("背景风格", ["背景風格", "Backdrop Style", "背景スタイル", "배경 스타일"]),
        ("背景风格：流光", ["背景風格：流光", "Backdrop: Aurora", "背景スタイル：オーロラ", "배경 스타일: 오로라"]),
        ("背景风格：柔焦", ["背景風格：柔焦", "Backdrop: Soft Focus", "背景スタイル：ソフト", "배경 스타일: 소프트"]),
        ("歌词背景渲染管线", ["歌詞背景算繪管線", "Backdrop Render Pipeline", "背景描画パイプライン", "배경 렌더링 파이프라인"]),
        ("新版高精度", ["新版高精準", "High Precision", "高精度 (新版)", "고정밀 (신형)"]),
        ("经典轻量", ["經典輕量", "Classic Light", "軽量 (クラシック)", "클래식 경량"]),
        ("背景管线：新版高精度", ["背景管線：新版高精準", "Pipeline: High Precision", "描画管線：高精度", "파이프라인: 고정밀"]),
        ("背景管线：经典轻量", ["背景管線：經典輕量", "Pipeline: Classic Light", "描画管線：軽量", "파이프라인: 클래식 경량"]),

        // --- Lyrics Font Size, Weight, Italic & Custom Font Import ---
        ("歌词字体大小", ["歌詞字體大小", "Lyrics Font Size", "歌詞フォントサイズ", "가사 글꼴 크기"]),
        ("歌词字体粗细", ["歌詞字體粗細", "Lyrics Font Weight", "歌詞フォントの太さ", "가사 글꼴 굵기"]),
        ("歌词斜体显示", ["歌詞斜體顯示", "Italic Lyrics", "歌詞を斜体表示", "가사 기울임꼴 표시"]),
        ("自定义歌词字体", ["自訂歌詞字體", "Custom Lyrics Font", "カスタム歌詞フォント", "사용자 지정 가사 글꼴"]),
        ("中文歌词字体", ["中文歌詞字體", "Chinese Lyrics Font", "中国語歌詞フォント", "중국어 가사 글꼴"]),
        ("西文歌词字体", ["西文歌詞字體", "Western Lyrics Font", "欧文歌詞フォント", "라틴 문자 가사 글꼴"]),
        ("按语种设置字体", ["依語言設定字體", "Fonts by Language", "言語別フォント", "언어별 글꼴"]),
        ("更多语种", ["更多語言", "More", "その他", "더 보기"]),
        ("搜索语种", ["搜尋語言", "Search languages", "言語を検索", "언어 검색"]),
        ("全部语种", ["全部語言", "All languages", "すべての言語", "모든 언어"]),
        ("常用语种", ["常用語言", "Common", "よく使う言語", "주요 언어"]),
        ("没有匹配的语种", ["找不到相符的語言", "No matching languages", "一致する言語がありません", "일치하는 언어 없음"]),
        ("已恢复该语种的默认字体", ["已還原此語言的預設字體", "Default font restored for this language", "この言語のフォントを既定に戻しました", "이 언어의 기본 글꼴을 복원했습니다"]),
        ("自定义字体", ["自訂字體", "Custom Font", "カスタムフォント", "사용자 지정 글꼴"]),
        ("导入字体...", ["匯入字體...", "Import Font...", "フォントを読み込む...", "글꼴 가져오기..."]),
        ("恢复默认", ["恢復預設", "Reset Default", "既定に戻す", "기본값 복원"]),
        ("已恢复默认歌词字体", ["已恢復預設歌詞字體", "Restored default lyrics font", "歌詞フォントを既定に戻しました", "기본 가사 글꼴로 복원했습니다"]),
        ("已恢复默认西文字体", ["已恢復預設西文字體", "Restored default Western lyrics font", "欧文歌詞フォントを既定に戻しました", "기본 라틴 문자 가사 글꼴로 복원했습니다"]),
        ("细体", ["細體", "Light", "細字", "가늘게"]),
        ("常规", ["常規", "Regular", "標準", "보통"]),
        ("中等", ["中等", "Medium", "中字", "중간"]),
        ("半粗", ["半粗", "SemiBold", "準太字", "세미볼드"]),
        ("粗体", ["粗體", "Bold", "太字", "굵게"]),
        ("特粗", ["特粗", "ExtraBold", "特太字", "아주 굵게"]),

        // --- Local Music Redesign ---
        ("选择目录 ›", ["選擇目錄 ›", "Choose Folders ›", "フォルダ選択 ›", "폴더 선택 ›"]),
        ("播放全部", ["播放全部", "Play All", "すべて再生", "모두 재생"]),
        ("默认", ["預設", "Default", "デフォルト", "기본"]),
        ("排序方式", ["排序方式", "Sort By", "並べ替え", "정렬 기준"]),
        ("播放列表顺序", ["播放清單順序", "Playlist Order", "プレイリスト順", "플레이리스트 순서"]),
        ("专辑顺序", ["專輯順序", "Album Order", "アルバム順", "앨범 순서"]),
        ("默认排序", ["預設排序", "Default Order", "デフォルト順", "기본 순서"]),
        ("年份", ["年份", "Year", "年", "연도"]),
        ("升序", ["升冪", "Ascending", "昇順", "오름차순"]),
        ("降序", ["降冪", "Descending", "降順", "내림차순"]),
        ("歌手", ["歌手", "Artists", "アーティスト", "아티스트"]),
        ("标题", ["標題", "Title", "タイトル", "제목"]),
        ("时长", ["時長", "Duration", "時間", "시간"]),
        ("大小", ["大小", "Size", "サイズ", "크기"]),
        ("添加音频文件到本地列表", ["新增音訊檔案至本機清單", "Add Audio Files to Local List", "音声ファイルをローカル一覧に追加", "로컬 목록에 오디오 파일 추가"]),
        ("添加音频文件", ["新增音訊檔案", "Add Audio Files", "音声ファイルを追加", "오디오 파일 추가"]),
        ("选择本地音乐目录", ["選擇本機音樂目錄", "Choose Local Music Folders", "ローカル音楽フォルダを選択", "로컬 음악 폴더 선택"]),
        ("批量操作", ["批次操作", "Batch Actions", "一括操作", "일괄 작업"]),
        ("下一首播放", ["下一首播放", "Play Next", "次に再生", "다음에 재생"]),
        ("加入歌单", ["加入歌單", "Add to Playlist", "プレイリストに追加", "플레이리스트에 추가"]),
        ("加入播放队列", ["加入播放佇列", "Add to Queue", "再生キューに追加", "재생 대기열에 추가"]),
        ("从列表中移除", ["從清單中移除", "Remove from List", "一覧から削除", "목록에서 제거"]),
        ("全选", ["全選", "Select All", "すべて選択", "모두 선택"]),
        ("取消全选", ["取消全選", "Deselect All", "選択解除", "선택 해제"]),
        ("完成", ["完成", "Done", "完了", "완료"]),
        ("批量匹配封面与歌词", ["批次配對封面與歌詞", "Batch Match Covers & Lyrics", "カバーと歌詞を一括マッチ", "커버 및 가사 일괄 매칭"]),
        ("选择扫描目录...", ["選擇掃描目錄...", "Choose Scan Folders...", "スキャンフォルダを選択...", "스캔 폴더 선택..."]),
        ("选择本地文件夹", ["選擇本機資料夾", "Choose Local Folders", "ローカルフォルダを選択", "로컬 폴더 선택"]),
        ("将自动扫描您勾选的目录。", [
            "將自動掃描您勾選的目錄。",
            "Checked folders are scanned automatically.",
            "チェックしたフォルダを自動スキャンします。",
            "선택한 폴더를 자동으로 스캔합니다."
        ]),
        ("添加文件夹", ["新增資料夾", "Add Folder", "フォルダを追加", "폴더 추가"]),
        ("确认", ["確認", "Confirm", "確認", "확인"]),
        ("我的音乐", ["我的音樂", "My Music", "ミュージック", "내 음악"]),
        ("下载", ["下載", "Downloads", "ダウンロード", "다운로드"]),
        ("正在扫描...", ["正在掃描...", "Scanning...", "スキャン中...", "스캔 중..."]),
        ("正在准备可视化…", ["正在準備視覺化…", "Preparing visualizer…", "ビジュアライザーを準備中…", "비주얼라이저 준비 중…"]),
        ("全局媒体快捷键", ["全域媒體快捷鍵", "Global Media Hotkeys", "グローバルメディアショートカット", "전역 미디어 단축키"]),
        ("独立于 Windows 媒体键，后台或托盘时直接控制播放", [
            "獨立於 Windows 媒體鍵，於背景或系統匣直接控制播放",
            "Independent of Windows media keys; controls playback from background or tray",
            "Windows メディアキーとは独立して、バックグラウンドやトレイから再生を操作します",
            "Windows 미디어 키와 독립적으로 백그라운드나 트레이에서 재생을 제어합니다"
        ]),
        ("请按下快捷键…", ["請按下快捷鍵…", "Press shortcut…", "ショートカットを入力…", "단축키를 누르세요…"]),
        ("未设置", ["未設定", "Not Set", "未設定", "설정 안 됨"]),
        ("已被占用", ["已被佔用", "In Use", "使用中", "충돌"]),
        ("兼容模式已生效", [
            "相容模式已生效",
            "Compat Mode Active",
            "互換モード有効",
            "호환 모드 활성화됨"
        ]),
        ("兼容模式已生效：部分快捷键已自动通过兼容模式接管", [
            "相容模式已生效：部分快捷鍵已自動透過相容模式接管",
            "Compat mode active: occupied hotkeys are handled via fallback hook",
            "互換モード有効：一部のショートカットを互換フックで引き継ぎました",
            "호환 모드 활성화됨: 일부 단축키를 호환 훅으로 자동 인계했습니다"
        ]),
        ("点击按键框自定义，Esc 取消，Backspace 清除单个键位", [
            "點擊按鍵框自訂，Esc 取消，Backspace 清除單個鍵位",
            "Click a box to bind, Esc to cancel, Backspace to clear",
            "キー枠をクリックして設定、Esc でキャンセル、Backspace で解除",
            "단축키 상자를 클릭해 설정, Esc로 취소, Backspace로 해제"
        ]),
        ("部分快捷键被其他程序占用，请点击按键框更换组合键", [
            "部分快捷鍵被其他程式佔用，請點擊按鍵框更換組合鍵",
            "Some hotkeys are used by another app; click a box to change them",
            "一部のショートカットは他のアプリで使用中です。クリックして変更してください",
            "일부 단축키가 다른 앱에서 사용 중입니다. 상자를 클릭해 변경하세요"
        ]),
        ("已恢复默认全局媒体快捷键", [
            "已恢復預設全域媒體快捷鍵",
            "Global media hotkeys reset to defaults",
            "グローバルメディアショートカットを既定値に戻しました",
            "전역 미디어 단축키를 기본값으로 복원했습니다"
        ]),
        ("请搭配 Ctrl / Alt / Shift 等修饰键，或使用 F1-F12 / 媒体键", [
            "請搭配 Ctrl / Alt / Shift 等修飾鍵，或使用 F1-F12 / 媒體鍵",
            "Include Ctrl / Alt / Shift, or use F1-F12 / media keys",
            "Ctrl / Alt / Shift と組み合わせるか、F1-F12 / メディアキーを使用してください",
            "Ctrl / Alt / Shift 조합 또는 F1-F12 / 미디어 키를 사용하세요"
        ]),
        ("· 正在匹配封面...", ["· 正在配對封面...", "· Matching covers...", "· カバー照合中...", "· 커버 매칭 중..."]),
        ("未找到匹配的本地歌手", ["未找到符合的本機歌手", "No matching local artists found", "一致するローカルアーティストが見つかりません", "일치하는 로컬 아티스트를 찾을 수 없습니다"]),
        ("暂无可选目录，点击下方「添加文件夹」添加本地音乐目录。", [
            "暫無可選目錄，點擊下方「新增資料夾」新增本機音樂目錄。",
            "No folders yet. Click \"Add Folder\" below to choose a local music directory.",
            "フォルダがありません。下の「フォルダを追加」から音楽フォルダを選択してください。",
            "폴더가 없습니다. 아래 '폴더 추가'를 눌러 로컬 음악 폴더를 추가하세요."
        ]),
        ("管理目录 ▾", ["管理目錄 ▾", "Manage Folders ▾", "フォルダ管理 ▾", "폴더 관리 ▾"]),
        ("管理目录 ›", ["管理目錄 ›", "Manage Folders ›", "フォルダ管理 ›", "폴더 관리 ›"]),
        ("+ 添加文件夹", ["+ 新增資料夾", "+ Add Folder", "+ フォルダを追加", "+ 폴더 추가"]),
        ("音乐来源", ["音樂來源", "Music Sources", "音楽ソース", "음악 소스"]),
        ("尚未添加音乐目录", ["尚未新增音樂目錄", "No music folders added yet", "音楽フォルダがまだ追加されていません", "아직 추가된 음악 폴더가 없습니다"]),
        ("歌词库目录", ["歌詞庫目錄", "Lyrics Folders", "歌詞フォルダ", "가사 라이브러리 폴더"]),
        ("尚未添加歌词库目录", ["尚未新增歌詞庫目錄", "No lyrics folders added yet", "歌詞フォルダがまだ追加されていません", "아직 추가된 가사 폴더가 없습니다"]),
        ("歌单", ["歌單", "Playlists", "プレイリスト", "플레이리스트"]),
        ("筛选本地专辑...", ["篩選本機專輯...", "Filter local albums...", "ローカルアルバムを絞り込む...", "로컬 앨범 필터링..."]),
        ("筛选本地艺人...", ["篩選本機藝人...", "Filter local artists...", "ローカルアーティストを絞り込む...", "로컬 아티스트 필터링..."]),
        ("筛选本地文件夹...", ["篩選本機資料夾...", "Filter local folders...", "ローカルフォルダを絞り込む...", "로컬 폴더 필터링..."]),
        ("筛选本地歌单...", ["篩選本機歌單...", "Filter local playlists...", "ローカルプレイリストを絞り込む...", "로컬 플레이리스트 필터링..."]),
        ("清除筛选", ["清除篩選", "Clear Filter", "絞り込みを解除", "필터 지우기"]),
        ("未找到匹配的本地歌单", ["未找到符合的本機歌單", "No matching local playlists found", "一致するローカルプレイリストが見つかりません", "일치하는 로컬 플레이리스트를 찾을 수 없습니다"]),
        ("暂无本地歌单", ["暫無本機歌單", "No local playlists yet", "ローカルプレイリストがありません", "로컬 플레이리스트가 없습니다"]),
        ("构建你的本地与 NAS 音乐库", ["打造你的本機與 NAS 音樂庫", "Build Your Local & NAS Music Library", "ローカル＆NAS音楽ライブラリを構築", "로컬 및 NAS 음악 라이브러리 만들기"]),
        ("FLAC / ALAC / WAV / MP3 / AAC / OPUS · 支持 SMB / WebDAV / Subsonic 与拖放导入", [
            "FLAC / ALAC / WAV / MP3 / AAC / OPUS · 支援 SMB / WebDAV / Subsonic 與拖放匯入",
            "FLAC / ALAC / WAV / MP3 / AAC / OPUS · Supports SMB / WebDAV / Subsonic & drag-and-drop",
            "FLAC / ALAC / WAV / MP3 / AAC / OPUS · SMB / WebDAV / Subsonic・ドラッグ＆ドロップ対応",
            "FLAC / ALAC / WAV / MP3 / AAC / OPUS · SMB / WebDAV / Subsonic 및 드래그 앤 드롭 지원"
        ]),

        // --- Universal Playlist JSON Export ---
        ("导出 JSON", ["匯出 JSON", "Export JSON", "JSON 出力", "JSON 내보내기"]),
        ("导出歌单为 JSON", ["匯出歌單為 JSON", "Export Playlist as JSON", "プレイリストを JSON で書き出す", "플레이리스트를 JSON으로 내보내기"]),
        ("打开歌单", ["開啟歌單", "Open Playlist", "プレイリストを開く", "플레이리스트 열기"]),
        ("正在获取歌单曲目以导出 JSON...", ["正在取得歌單曲目以匯出 JSON...", "Fetching playlist tracks for JSON export...", "JSON 出力用に曲目を取得しています...", "JSON 내보내기를 위해 트랙을 불러오는 중..."]),
        ("当前没有可导出的歌单内容", ["目前沒有可匯出的歌單內容", "No playlist available to export", "書き出せるプレイリストがありません", "내보낼 플레이리스트가 없습니다"]),
        ("该歌单暂无可导出的曲目", ["該歌單暫無可匯出的曲目", "This playlist has no tracks to export", "このプレイリストには書き出せる曲がありません", "이 플레이리스트에 내보낼 트랙이 없습니다"]),
        ("该虚拟歌单暂无可导出的曲目", ["該虛擬歌單暫無可匯出的曲目", "This virtual playlist has no tracks to export", "この仮想プレイリストには書き出せる曲がありません", "이 가상 플레이리스트에 내보낼 트랙이 없습니다"]),

        // --- QQ Foreign Track Write Guard ---
        ("当前曲目非 QQ 音乐曲源，无法直接写入 QQ 歌单", [
            "目前曲目非 QQ 音樂曲源，無法直接寫入 QQ 歌單",
            "Current track is not from QQ Music and cannot be written to a QQ playlist",
            "現在の曲は QQ Music の楽曲ではないため、QQ プレイリストに書き込めません",
            "현재 트랙은 QQ 뮤직 음원이 아니므로 QQ 플레이리스트에 직접 추가할 수 없습니다"
        ]),
        ("无效的 QQ 音乐目标歌单 ID", [
            "無效的 QQ 音樂目標歌單 ID",
            "Invalid QQ Music destination playlist ID",
            "無効な QQ Music 保存先プレイリスト ID です",
            "유효하지 않은 QQ 뮤직 대상 플레이리스트 ID입니다"
        ]),

        // --- Bilibili Hi-Res Zone ---
        ("Hi-Res 无损专区", ["Hi-Res 無損專區", "Hi-Res Lossless Zone", "Hi-Res ロスレス特集", "Hi-Res 무손실 존"]),
        ("Hi-Res 演唱会与现场", ["Hi-Res 演唱會與現場", "Hi-Res Concerts & Live", "Hi-Res ライブ＆コンサート", "Hi-Res 콘서트 & 라이브"]),
        ("Hi-Res 器乐与古典", ["Hi-Res 器樂與古典", "Hi-Res Instrumental & Classical", "Hi-Res 器楽＆クラシック", "Hi-Res 기악 & 클래식"]),
        ("Hi-Res 原创与翻唱", ["Hi-Res 原創與翻唱", "Hi-Res Originals & Covers", "Hi-Res オリジナル＆カバー", "Hi-Res 오리지널 & 커버"]),
        ("Hi-Res 动漫与原声 OST", ["Hi-Res 動漫與原聲 OST", "Hi-Res Anime & OST", "Hi-Res アニメ＆OST", "Hi-Res 애니메이션 & OST"]),
        ("Hi-Res 分类精选", ["Hi-Res 分類精選", "Hi-Res Categories", "Hi-Res カテゴリ特集", "Hi-Res 카테고리 엄선"]),
        ("更多 Hi-Res 分类", ["更多 Hi-Res 分類", "More Hi-Res Categories", "その他の Hi-Res カテゴリ", "더 많은 Hi-Res 카테고리"]),
        ("视频分 P 与合集", ["影片分 P 與合集", "Multi-Part Videos & Collections", "パート動画・コレクション", "파트 영상 및 컬렉션"]),
        ("B 站无损音质精选 · 优先拉取 FLAC 30251 纯音频流", [
            "B 站無損音質精選 · 優先拉取 FLAC 30251 純音訊串流",
            "Bilibili Lossless Picks · Prioritizes FLAC 30251 audio-only streams",
            "Bilibili ロスレス厳選 · FLAC 30251 音声ストリーム優先",
            "Bilibili 무손실 엄선 · FLAC 30251 순수 오디오 스트림 우선"
        ]),
        ("B 站无损音质精选 · 登录大会员可解锁 FLAC 30251", [
            "B 站無損音質精選 · 登入大會員可解鎖 FLAC 30251",
            "Bilibili Lossless Picks · Sign in with VIP to unlock FLAC 30251",
            "Bilibili ロスレス厳選 · 大会員ログインで FLAC 30251 解放",
            "Bilibili 무손실 엄선 · VIP 로그인 시 FLAC 30251 잠금 해제"
        ]),
        ("无损母带 · 音乐现场 · 器乐古典 · 原创翻唱 · ACG 原声", [
            "無損母帶 · 音樂現場 · 器樂古典 · 原創翻唱 · ACG 原聲",
            "Lossless Masters · Live · Classical · Covers · ACG OST",
            "ロスレス原盤 · ライブ · クラシック · カバー · ACG OST",
            "무손실 마스터 · 라이브 · 클래식 · 커버 · ACG OST"
        ]),
        ("稍后再看 · 云端历史 · Hi-Res 专区 · 音乐榜单", [
            "稍後再看 · 雲端紀錄 · Hi-Res 專區 · 音樂榜單",
            "Watch Later · Cloud History · Hi-Res Zone · Music Charts",
            "あとで見る · 履歴 · Hi-Res 特集 · 音楽チャート",
            "나중에 볼 영상 · 기록 · Hi-Res 존 · 음악 차트"
        ]),
        ("无损音乐 · FLAC 30251", ["無損音樂 · FLAC 30251", "Lossless Music · FLAC 30251", "ロスレス音楽 · FLAC 30251", "무손실 음악 · FLAC 30251"]),
        ("B 站无损音质 · 精选 Hi-Res 音乐与现场", [
            "B 站無損音質 · 精選 Hi-Res 音樂與現場",
            "Bilibili Lossless · Curated Hi-Res Music & Live",
            "Bilibili ロスレス · 厳選 Hi-Res 音楽＆ライブ",
            "Bilibili 무손실 · 엄선 Hi-Res 음악 및 라이브"
        ]),
        ("音乐现场 · 无损录音室与高能 Live", [
            "音樂現場 · 無損錄音室與高能 Live",
            "Live Music · Lossless Studio & High-Energy Concerts",
            "音楽ライブ · ロスレススタジオ＆迫力のライブ",
            "음악 라이브 · 무손실 스튜디오 & 콘서트"
        ]),
        ("交响乐 · 钢琴独奏与发烧级器乐纯享", [
            "交響樂 · 鋼琴獨奏與發燒級器樂純享",
            "Symphony · Piano Solo & Audiophile Instrumentals",
            "交響曲 · ピアノ独奏＆オーディオファイル器楽",
            "교향곡 · 피아노 독주 및 오디오파일 기악"
        ]),
        ("高规格原创词曲 · 人声无损翻唱精选", [
            "高規格原創詞曲 · 人聲無損翻唱精選",
            "High-Spec Originals · Curated Lossless Vocal Covers",
            "高品質オリジナル · ロスレスボーカルカバー厳選",
            "고품질 오리지널 · 무손실 보컬 커버 엄선"
        ]),
        ("ACG 燃曲 · 影视游戏无损原声合集", [
            "ACG 燃曲 · 影視遊戲無損原聲合集",
            "Anime Anthems · Film & Game Lossless OSTs",
            "ACG 名曲 · 映画＆ゲーム ロスレスサントラ集",
            "ACG 명곡 · 영화 및 게임 무손실 OST 모음"
        ]),
        ("B 站 Hi-Res 精选 · 无损纯音频", [
            "B 站 Hi-Res 精選 · 無損純音訊",
            "Bilibili Hi-Res Picks · Lossless Audio Only",
            "Bilibili Hi-Res 厳選 · ロスレス音声のみ",
            "Bilibili Hi-Res 엄선 · 무손실 순수 오디오"
        ]),
        ("精选 B 站音乐区 Hi-Res / FLAC 无损音频内容；音质设为「无损 FLAC · 杜比」时大会员将优先解析 30251 无损流，非大会员自动回落至高码率纯音频。", [
            "精選 B 站音樂區 Hi-Res / FLAC 無損音訊內容；音質設為「無損 FLAC · 杜比」時大會員將優先解析 30251 無損串流，非大會員自動回落至高碼率純音訊。",
            "Curated Bilibili Hi-Res / FLAC lossless audio; with quality set to Lossless FLAC / Dolby, VIP accounts prioritize 30251 FLAC streams while non-VIP falls back to high-bitrate audio.",
            "Bilibili 音楽区の Hi-Res / FLAC 厳選音声。音質を「ロスレス FLAC・Dolby」にすると大会員は 30251 無劣化ストリームを優先し、非会員は高ビットレート音声に自動切替します。",
            "Bilibili 음악 구역 Hi-Res / FLAC 무손실 오디오 엄선. 음질을 '무손실 FLAC · Dolby'로 설정하면 VIP는 30251 무손실 스트림을 우선 재생하고 비회원은 고비트레이트 오디오로 자동 전환됩니다."
        ]),
        ("精选 B 站音乐区 Hi-Res / FLAC 无损音频内容；免登录即可收听纯音频流，登录 B 站大会员可进一步解锁 30251 无损 FLAC。", [
            "精選 B 站音樂區 Hi-Res / FLAC 無損音訊內容；免登入即可收聽純音訊串流，登入 B 站大會員可進一步解鎖 30251 無損 FLAC。",
            "Curated Bilibili Hi-Res / FLAC lossless audio; listen to audio-only streams without signing in, or sign in with VIP to unlock 30251 lossless FLAC.",
            "Bilibili 音楽区の Hi-Res / FLAC 厳選音声。ログイン不要で音声再生でき、Bilibili 大会員でログインすると 30251 ロスレス FLAC を解放できます。",
            "Bilibili 음악 구역 Hi-Res / FLAC 무손실 오디오 엄선. 로그인 없이 오디오 스트림을 감상할 수 있으며 Bilibili VIP 로그인 시 30251 무손실 FLAC을 잠금 해제할 수 있습니다."
        ]),
        ("杜比", ["杜比", "Dolby", "ドルビー", "돌비"]),
        ("Hi-Res 现场", ["Hi-Res 現場", "Hi-Res Live", "Hi-Res ライブ", "Hi-Res 라이브"]),
        ("Hi-Res 器乐", ["Hi-Res 器樂", "Hi-Res Instrumental", "Hi-Res 器楽", "Hi-Res 기악"]),
        ("Hi-Res 原创", ["Hi-Res 原創", "Hi-Res Original", "Hi-Res オリジナル", "Hi-Res 오리지널"]),
        ("Hi-Res OST", ["Hi-Res OST", "Hi-Res OST", "Hi-Res OST", "Hi-Res OST"]),
        ("无损优先", ["無損優先", "Lossless Priority", "ロスレス優先", "무손실 우선"]),
        ("免登录可播", ["免登入可播", "Guest Playable", "ログイン不要で再生可", "로그인 없이 재생 가능"]),
        ("音乐精选", ["音樂精選", "Music Picks", "音楽厳選", "음악 엄선"]),
        ("无效的 B 站 Hi-Res 专区分类 ID", ["無效的 B 站 Hi-Res 專區分類 ID", "Invalid Bilibili Hi-Res category ID", "無効な Bilibili Hi-Res カテゴリ ID", "유효하지 않은 Bilibili Hi-Res 카테고리 ID"]),
        ("暂时无法加载 B 站 Hi-Res 无损专区，请检查网络后重试", [
            "暫時無法載入 B 站 Hi-Res 無損專區，請檢查網路後重試",
            "Unable to load Bilibili Hi-Res Zone right now. Check your network and try again.",
            "Bilibili Hi-Res 特集を読み込めません。ネットワークを確認して再試行してください",
            "지금은 Bilibili Hi-Res 존을 불러올 수 없습니다. 네트워크를 확인한 뒤 다시 시도해 주세요"
        ]),
        ("歌词来源", ["歌詞來源", "Lyrics Source", "歌詞ソース", "가사 소스"]),
        ("页面缓存", ["頁面快取", "Page Cache", "ページキャッシュ", "페이지 캐시"]),
        ("页面缓存与加载加速", ["頁面快取與載入加速", "Page Cache & Fast Navigation", "ページキャッシュ・高速切替", "페이지 캐시 및 빠른 전환"]),
        ("开启后自动预热侧栏并秒开歌单/专辑详情（后台静默更新）；关闭则每次重新拉取", [
            "開啟後自動預熱側欄並秒開歌單/專輯詳情（背景靜默更新）；關閉則每次重新拉取",
            "Pre-warms sidebar tabs and opens playlists/albums instantly with silent background revalidation",
            "サイドバーを事前読込し、プレイリストやアルバムを瞬時表示（裏で自動更新）",
            "사이드바를 미리 불러오고 플레이리스트·앨범을 즉시 표시합니다 (백그라운드 자동 갱신)"
        ]),
        ("刷新与清空页面缓存", ["重新整理與清空頁面快取", "Refresh & Clear Page Cache", "更新とキャッシュ消去", "새로고침 및 캐시 지우기"]),
        ("刷新当前页", ["重新整理目前頁", "Refresh Page", "現在のページを更新", "현재 페이지 새로고침"]),
        ("清空缓存", ["清空快取", "Clear Cache", "キャッシュ消去", "캐시 지우기"]),
        ("已清空页面缓存，下次访问将重新拉取最新数据", [
            "已清空頁面快取，下次造訪將重新拉取最新資料",
            "Page cache cleared — fresh data will be fetched on next visit",
            "ページキャッシュを消去しました。次回表示時に最新データを取得します",
            "페이지 캐시를 지웠습니다. 다음 방문 시 최신 데이터를 불러옵니다"
        ]),
        ("正在刷新当前页面数据...", [
            "正在重新整理目前頁面資料...",
            "Refreshing current view...",
            "現在のページを更新中...",
            "현재 페이지 데이터를 새로고침하는 중..."
        ]),
        ("默认开启；侧栏与浮层启用 iOS 26 光学折射液态玻璃材质", [
            "預設開啟；側欄與浮層啟用 iOS 26 光學折射液態玻璃材質",
            "On by default; applies iOS 26 optical refractive Liquid Glass to sidebar & floating controls",
            "既定オン。サイドバーと浮遊UIに iOS 26 光学屈折リキッドガラスを適用",
            "기본 켜짐. 사이드바와 플로팅 UI에 iOS 26 광학 굴절 리퀴드 글래스를 적용합니다"
        ]),
        ("未能载入内容，请按 F5 或前往设置刷新重试。", [
            "未能載入內容，請按 F5 或前往設定重新整理重試。",
            "Failed to load content. Press F5 or refresh from Settings to retry.",
            "読み込みに失敗しました。F5 キーまたは設定から更新して再試行してください。",
            "콘텐츠를 불러오지 못했습니다. F5 키를 누르거나 설정에서 새로고침하세요."
        ]),
        // --- iPadOS Flat Dark Settings Page (Headers, Labels & Footers) ---
        ("音频", ["音訊", "Audio", "オーディオ", "오디오"]),
        ("外观与显示", ["外觀與顯示", "Appearance & Display", "外観と表示", "화면 및 표시"]),
        ("外观模式", ["外觀模式", "Appearance", "外観モード", "화면 모드"]),
        ("全局主题色", ["全域主題色", "Theme Accent", "テーマカラー", "테마 강조색"]),
        ("液态玻璃底色", ["液態玻璃底色", "Liquid Glass Tint", "リキッドガラス色調", "리퀴드 글래스 색조"]),
        ("底色浓度", ["底色濃度", "Tint Intensity", "色調の濃さ", "색조 농도"]),
        ("重置", ["重設", "Reset", "リセット", "초기화"]),
        ("深色", ["深色", "Dark", "ダーク", "다크"]),
        ("浅色", ["淺色", "Light", "ライト", "라이트"]),
        ("默认浅色", ["預設淺色", "Default Light", "デフォルトライト", "기본 라이트"]),
        ("外观已切换为深色模式", ["外觀已切換為深色模式", "Switched to Dark Mode", "ダークモードに切り替えました", "다크 모드로 전환되었습니다"]),
        ("外观已切换为浅色模式", ["外觀已切換為淺色模式", "Switched to Light Mode", "ライトモードに切り替えました", "라이트 모드로 전환되었습니다"]),
        // --- AMExclusive WASAPI Exclusive (SRC Bypass) ---
        ("WASAPI 独占输出 (绕过 SRC)", [
            "WASAPI 獨佔輸出 (繞過 SRC)",
            "WASAPI Exclusive (Bypass SRC)",
            "WASAPI 排他出力 (SRC バイパス)",
            "WASAPI 단독 출력 (SRC 우회)"
        ]),
        ("绕过 Windows 混音器直出音频硬件", [
            "繞過 Windows 混音器直出音訊硬體",
            "Bypass Windows mixer for direct hardware audio output",
            "Windows ミキサーをバイパスしてオーディオ機器へ直接出力",
            "Windows 믹서를 우회해 오디오 하드웨어로 직접 출력"
        ]),
        ("无损直通", [
            "無損直通",
            "Bit-Perfect Output",
            "ビットパーフェクト出力",
            "비트 퍼펙트 출력"
        ]),
        ("无损音轨不经系统混音、重采样和音效处理，以原始数据送往设备", [
            "無損音軌不經系統混音、重新取樣和音效處理，以原始資料送往裝置",
            "Sends lossless tracks to the device as their original data, bypassing system mixing, resampling and effects",
            "ロスレス音源をシステムのミキサー・リサンプリング・エフェクトを通さず、元のデータのままデバイスへ送ります",
            "무손실 트랙을 시스템 믹서, 리샘플링, 음향 효과를 거치지 않고 원본 데이터 그대로 장치에 보냅니다"
        ]),
        ("等待播放无损音轨", [
            "等待播放無損音軌",
            "Waiting for a lossless track",
            "ロスレス音源の再生待ち",
            "무손실 트랙 재생 대기 중"
        ]),
        ("已开启无损直通", [
            "已開啟無損直通",
            "Bit-perfect output on",
            "ビットパーフェクト出力をオンにしました",
            "비트 퍼펙트 출력을 켰습니다"
        ]),
        ("已关闭无损直通", [
            "已關閉無損直通",
            "Bit-perfect output off",
            "ビットパーフェクト出力をオフにしました",
            "비트 퍼펙트 출력을 껐습니다"
        ]),
        ("已开启无损直通，本地双耳空间渲染已关闭", [
            "已開啟無損直通，本機雙耳空間渲染已關閉",
            "Bit-perfect output on; binaural rendering off",
            "ビットパーフェクト出力をオンにし、バイノーラル描画をオフにしました",
            "비트 퍼펙트 출력을 켜고 바이노럴 렌더링을 껐습니다"
        ]),
        ("已开启本地双耳空间渲染，无损直通已关闭", [
            "已開啟本機雙耳空間渲染，無損直通已關閉",
            "Binaural rendering enabled; bit-perfect output disabled",
            "バイノーラル描画を有効化し、ビットパーフェクト出力を無効化しました",
            "바이노럴 렌더링을 켜고 비트 퍼펙트 출력을 껐습니다"
        ]),
        ("已开启本地双耳空间渲染，WASAPI 独占输出与无损直通已关闭", [
            "已開啟本機雙耳空間渲染，WASAPI 獨佔輸出與無損直通已關閉",
            "Binaural rendering enabled; WASAPI exclusive and bit-perfect output disabled",
            "バイノーラル描画を有効化し、WASAPI 排他出力とビットパーフェクト出力を無効化しました",
            "바이노럴 렌더링을 켜고 WASAPI 단독 출력과 비트 퍼펙트 출력을 껐습니다"
        ]),

        ("允许兼容转换", [
            "允許相容轉換",
            "Allow Compatible Fallback",
            "互換フォーマット変換を許可",
            "호환 포맷 변환 허용"
        ]),
        ("设备不支持原始采样率或位深时自动回退至兼容独占格式", [
            "裝置不支援原始取樣率或位元深度時自動回退至相容獨佔格式",
            "Fall back to a compatible exclusive format when hardware rejects native rate or bit depth",
            "機器が元のサンプルレートやビット深度に非対応の場合に互換排他形式へフォールバック",
            "기기가 원본 샘플레이트나 비트 심도를 지원하지 않으면 호환 단독 형식으로 전환"
        ]),
        ("独占硬件缓冲区", [
            "獨佔硬體緩衝區",
            "Exclusive Hardware Buffer",
            "排他ハードウェアバッファ",
            "단독 하드웨어 버퍼"
        ]),
        ("开源致谢 · AMExclusive", [
            "開源致謝 · AMExclusive",
            "Open-Source Credit · AMExclusive",
            "オープンソース謝辞 · AMExclusive",
            "오픈소스 감사 · AMExclusive"
        ]),
        ("已开启 WASAPI 独占输出 (绕过 SRC)", [
            "已開啟 WASAPI 獨佔輸出 (繞過 SRC)",
            "Enabled WASAPI Exclusive (Bypass SRC)",
            "WASAPI 排他出力 (SRC バイパス) を有効にしました",
            "WASAPI 단독 출력 (SRC 우회)을 켰습니다"
        ]),
        ("已开启 WASAPI 独占输出 (绕过 SRC)，并已关闭本地双耳空间渲染", [
            "已開啟 WASAPI 獨佔輸出 (繞過 SRC)，並已關閉本機雙耳空間渲染",
            "Enabled WASAPI Exclusive (Bypass SRC) and disabled Binaural Spatial DSP",
            "WASAPI 排他出力を有効にし、バイノーラル空間処理を一時停止しました",
            "WASAPI 단독 출력을 켜고 바이노럴 공간 오디오를 껐습니다"
        ]),
        ("已关闭 WASAPI 独占输出", [
            "已關閉 WASAPI 獨佔輸出",
            "Disabled WASAPI Exclusive",
            "WASAPI 排他出力を無効にしました",
            "WASAPI 단독 출력을 껐습니다"
        ]),
        ("开启本地双耳空间渲染，已自动关闭 WASAPI 独占输出", [
            "開啟本機雙耳空間渲染，已自動關閉 WASAPI 獨佔輸出",
            "Enabled Binaural Spatial DSP and disabled WASAPI Exclusive",
            "バイノーラル空間処理を有効にし、WASAPI 排他出力を無効にしました",
            "바이노럴 공간 오디오를 켜고 WASAPI 단독 출력을 껐습니다"
        ]),
        ("独占生效", ["獨佔生效", "Exclusive Active", "排他出力中", "단독 출력 활성"]),
        ("独占生效（外部 AMExclusive）", [
            "獨佔生效（外部 AMExclusive）",
            "Exclusive Active (External AMExclusive)",
            "排他出力中（外部 AMExclusive）",
            "단독 출력 활성 (외부 AMExclusive)"
        ]),
        ("已开启 · 等待 Apple Music 播放服务连接", [
            "已開啟 · 等待 Apple Music 播放服務連線",
            "Enabled · Waiting for Apple Music agent",
            "有効 · Apple Music 再生サービスの接続待機中",
            "켜짐 · Apple Music 재생 서비스 연결 대기 중"
        ]),
        ("已就绪 · 播放音频时自动接管独占输出", [
            "已就緒 · 播放音訊時自動接管獨佔輸出",
            "Ready · Engages automatically on audio playback",
            "準備完了 · 再生開始時に自動で排他出力へ移行",
            "준비됨 · 오디오 재생 시 자동으로 단독 출력 전환"
        ]),
        ("正在初始化 WASAPI 独占音频流...", [
            "正在初始化 WASAPI 獨佔音訊串流...",
            "Initializing WASAPI exclusive stream...",
            "WASAPI 排他ストリームを初期化中...",
            "WASAPI 단독 오디오 스트림 초기화 중..."
        ]),
        ("正在释放独占音频设备...", [
            "正在釋放獨佔音訊裝置...",
            "Releasing exclusive audio device...",
            "排他オーディオ機器を解放中...",
            "단독 오디오 기기 해제 중..."
        ]),
        ("独占初始化失败，已回退共享模式", [
            "獨佔初始化失敗，已回退共享模式",
            "Exclusive init failed, fell back to shared mode",
            "排他初期化に失敗したため共有モードへフォールバックしました",
            "단독 초기화 실패로 공유 모드로 복귀했습니다"
        ]),
        ("已开启 · 将在原生 Apple Music 播放时生效", [
            "已開啟 · 將在原生 Apple Music 播放時生效",
            "Enabled · Active during Apple Music Native playback",
            "有効 · Apple Music ネイティブ再生時に適用",
            "켜짐 · Apple Music 네이티브 재생 시 적용"
        ]),
        ("外观已切换为跟随系统", ["外觀已切換為跟隨系統", "Appearance set to Follow System", "外観をシステム設定に合わせました", "화면 모드를 시스템 자동에 맞췄습니다"]),
        ("性能与缓存", ["效能與快取", "Performance & Cache", "パフォーマンスとキャッシュ", "성능 및 캐시"]),
        ("Hi-Res 24/192", ["Hi-Res 24/192", "Hi-Res 24/192", "Hi-Res 24/192", "Hi-Res 24/192"]),
        ("无损 24/48", ["無損 24/48", "Lossless 24/48", "ロスレス 24/48", "무손실 24/48"]),
        ("已展开", ["已展開", "Expanded", "展開中", "펼쳐짐"]),
        ("打开日志目录", ["開啟日誌目錄", "Open Logs Folder", "ログフォルダを開く", "로그 폴더 열기"]),
        ("存在崩溃记录", ["存在當機記錄", "Crash Log Found", "クラッシュ記録あり", "충돌 기록 있음"]),
        ("运行与崩溃日志", ["執行與當機日誌", "Runtime & Crash Logs", "実行・クラッシュログ", "실행 및 충돌 로그"]),
        ("系统媒体控制发布 (SMTC)", [
            "系統媒體控制發佈 (SMTC)",
            "System Media Controls (SMTC) Publishing",
            "システムメディア制御 (SMTC) 公開",
            "시스템 미디어 제어 (SMTC) 게시"
        ]),
        ("更改音频质量后将在下一首播放或重新缓冲时生效；开启 SMTC 发布可联动系统媒体卡片、耳机播控与 Lyricify 等外部歌词工具。", [
            "更改音訊品質後將在下一首播放或重新緩衝時生效；開啟 SMTC 發佈可連動系統媒體卡片、耳機播控與 Lyricify 等外部歌詞工具。",
            "Audio quality changes apply on next track or rebuffer; SMTC publishing enables Windows media controls, headset keys, and Lyricify.",
            "音質設定は次曲から適用。SMTC公開をオンにするとシステムメディア制御・イヤホン操作・Lyricify等と連携します。",
            "음질 변경은 다음 곡부터 적용됩니다. SMTC 게시를 켜면 시스템 미디어 카드·헤드셋 제어·Lyricify 등과 연동됩니다."
        ]),
        ("更改音频质量后将在下一首播放或重新缓冲时生效。", [
            "更改音訊品質後將在下一首播放或重新緩衝時生效。",
            "Audio quality changes apply on the next track or when rebuffering.",
            "音質の変更は次の曲の再生または再バッファリング時に適用されます。",
            "오디오 음질 변경은 다음 곡 재생 또는 재버퍼링 시 적용됩니다."
        ]),
        ("液态玻璃默认开启，作用于侧栏与浮层控件；设置页始终使用纯黑静态界面以节省 GPU 资源。", [
            "液態玻璃預設開啟，作用於側欄與浮層控制項；設定頁始終使用純黑靜態介面以節省 GPU 資源。",
            "Liquid Glass is on by default for the sidebar and floating chrome. Settings stays flat and static to save GPU power.",
            "リキッドガラスはサイドバーや浮遊コントロールで既定オンです。設定画面は省電力のため常にフラット表示になります。",
            "리퀴드 글래스는 사이드바와 플로팅 UI에 기본 적용되며, 설정 화면은 GPU 절약을 위해 항상 평면 정적 UI를 유지합니다."
        ]),
        ("液态玻璃默认开启，在主界面与设置页的侧栏和浮层控件上实时折射背景；支持自定义纯色、图片、矢量 SVG 与动态背景。", [
            "液態玻璃預設開啟，在主介面與設定頁的側欄和浮層控制項上即時折射背景；支援自訂純色、圖片、向量 SVG 與動態背景。",
            "Liquid Glass is on by default across the main views and Settings, refracting content behind the sidebar and floating chrome. Supports custom solid colors, images, vector/animated SVGs, and videos.",
            "リキッドガラスはメイン画面と設定画面のサイドバーや浮遊コントロールで背景をリアルタイムに屈折します。単色・画像・静的/アニメSVG・動画のカスタム背景に対応。",
            "리퀴드 글래스는 메인 화면과 설정 화면의 사이드바 및 플로팅 컨트롤에서 배경을 실시간 굴절합니다. 단색·이미지·정적/애니메이션 SVG·동영상 배경을 지원합니다."
        ]),
        ("应用背景", ["應用程式背景", "App Background", "アプリ背景", "앱 배경"]),
        ("默认深黑", ["預設深黑", "Obsidian", "標準ダーク", "기본 다크"]),
        ("纯色背景", ["純色背景", "Solid Color", "単色", "단색"]),
        ("图片 / 矢量", ["圖片 / 向量", "Image / SVG", "画像 / SVG", "이미지 / SVG"]),
        ("预设与自定义颜色", ["預設與自訂顏色", "Presets & Custom Color", "プリセットとカスタムカラー", "프리셋 및 사용자 지정 색상"]),
        ("背景压暗强度", ["背景壓暗強度", "Background Dimming", "背景の暗さ調整", "배경 어둡게 강도"]),
        ("背景柔和模糊", ["背景柔和霧化", "Background Soft Blur", "背景のソフトぼかし", "배경 부드러운 블러"]),
        ("背景文件", ["背景檔案", "Background File", "背景ファイル", "배경 파일"]),
        ("选择文件", ["選擇檔案", "Choose File", "ファイルを選択", "파일 선택"]),
        ("位图", ["點陣圖", "Bitmap", "画像", "이미지"]),
        ("动图", ["動態圖片", "Animated", "アニメ画像", "움직이는 이미지"]),
        ("矢量 SVG", ["向量 SVG", "Vector SVG", "ベクター SVG", "벡터 SVG"]),
        ("动态 SVG", ["動態 SVG", "Animated SVG", "アニメ SVG", "애니메이션 SVG"]),
        ("视频", ["影片", "Video", "動画", "동영상"]),
        ("支持 PNG / JPG / WebP / GIF / 静态与动态 SVG / MP4", [
            "支援 PNG / JPG / WebP / GIF / 靜態與動態 SVG / MP4",
            "Supports PNG / JPG / WebP / GIF / Static & Animated SVG / MP4",
            "PNG / JPG / WebP / GIF / 静止・アニメ SVG / MP4 に対応",
            "PNG / JPG / WebP / GIF / 정적·애니메이션 SVG / MP4 지원"
        ]),
        ("已应用自定义背景文件", [
            "已套用自訂背景檔案",
            "Custom background file applied",
            "カスタム背景ファイルを適用しました",
            "사용자 지정 배경 파일이 적용되었습니다"
        ]),
        ("已恢复默认背景", [
            "已恢復預設背景",
            "Restored default background",
            "既定の背景に戻しました",
            "기본 배경으로 복원했습니다"
        ]),
        ("开启后自动预热侧栏并秒开歌单/专辑详情（后台静默更新）；关闭则每次重新拉取。", [
            "開啟後自動預熱側欄並秒開歌單/專輯詳情（背景靜默更新）；關閉則每次重新拉取。",
            "Pre-warms sidebar tabs and opens playlists/albums instantly with silent background revalidation.",
            "サイドバーを事前読込し、プレイリストやアルバムを瞬時表示（裏で自動更新）します。",
            "사이드바를 미리 불러오고 플레이리스트·앨범을 즉시 표시합니다 (백그라운드 자동 갱신)."
        ]),
        ("沉浸模式隐藏歌词页四角控件并在鼠标靠近时自动渐显；旧显卡或核显卡顿时可将背景渲染管线切为「经典轻量」即时降载。", [
            "沉浸模式隱藏歌詞頁四角控制項並在滑鼠靠近時自動漸顯；舊顯卡或內顯卡頓時可將背景算繪管線切為「經典輕量」即時降載。",
            "Immersive mode hides corner controls until hovered; switch Backdrop Pipeline to Classic Light on older/integrated GPUs to cut GPU load.",
            "没入モードは四隅のUIを隠しホバー時に表示。旧世代GPUで重い場合は背景描画を「軽量 (クラシック)」へ切替できます。",
            "몰입 모드는 모서리 컨트롤을 숨기고 마우스를 가까이 대면 표시합니다. 구형 GPU에서 버벅이면 배경 파이프라인을 '클래식 경량'으로 전환하세요."
        ]),
        ("仅在主页与歌词页启用纯 Win32 硬件解码动态封面；关闭实时频谱播放图标可停用后台采样。", [
            "僅在主頁與歌詞頁啟用純 Win32 硬體解碼動態封面；關閉即時頻譜播放圖示可停用背景取樣。",
            "Hardware-decoded motion covers run on Home and Lyrics only; turning off live spectrum icon stops background audio sampling.",
            "ハードウェア再生の動くアートワークはホームと歌詞画面のみ有効。リアルタイム指標オフで裏の音声サンプリングを停止します。",
            "하드웨어 디코딩 모션 아트워크는 홈과 가사 화면에서만 동작하며, 실시간 스펙트럼 아이콘을 끄면 백그라운드 샘플링을 중단합니다."
        ]),
        ("外化头影与早期反射渲染（需两路可用输出端点）", [
            "外化頭影與早期反射算繪（需兩路可用輸出端點）",
            "Externalized head-shadow & early reflections (requires 2 output endpoints)",
            "頭外定位と初期反射レンダリング（2系統の出力エンドポイントが必要）",
            "외부화 두부 그림자 및 초기 반사 렌더링 (출력 엔드포인트 2개 필요)"
        ]),

        // --- CJK Lyrics Wave Distortion, Auto-Update Modals & Settings ---
        ("中文/日文等方块字扭曲动效", [
            "中文/日文等方塊字扭曲動效",
            "CJK Ideograph Wave Distortion",
            "中国語・日本語の波形歪み演出",
            "한·중·일 문자 웨이브 왜곡 효과"
        ]),
        ("启动时自动检查更新", [
            "啟動時自動檢查更新",
            "Check for Updates on Launch",
            "起動時に自動でアップデート確認",
            "시작 시 자동으로 업데이트 확인"
        ]),
        ("常规设置", ["一般設定", "General", "一般", "일반"]),
        ("界面槽位布局", ["介面槽位佈局", "Interface layout", "インターフェイスの配置", "화면 레이아웃"]),
        ("内置默认布局", ["內建預設佈局", "Default layout", "標準レイアウト", "기본 레이아웃"]),
        ("关闭主窗口", ["關閉主視窗", "Close main window", "メイン画面を閉じる", "기본 창 닫기"]),
        ("音源与账号", ["音源與帳號", "Sources & Accounts", "音源とアカウント", "음원 및 계정"]),
        ("播放与音频", ["播放與音訊", "Playback & Audio", "再生とオーディオ", "재생 및 오디오"]),
        ("外观与主题", ["外觀與主題", "Appearance & Themes", "外観とテーマ", "모양 및 테마"]),
        ("实验性功能，不保证在后续版本中继续可用", ["實驗性功能，不保證在後續版本中繼續可用", "Experimental. Plugins may stop working in future versions.", "実験的な機能です。今後のバージョンで動作しなくなる可能性があります。", "실험적 기능입니다. 이후 버전에서 작동하지 않을 수 있습니다."]),
        ("您可能在找", ["您可能在找", "Related settings", "関連する設定", "관련 설정"]),
        ("搜索设置", ["搜尋設定", "Search settings", "設定を検索", "설정 검색"]),
        ("未找到匹配的设置", ["找不到符合的設定", "No matching settings", "一致する設定がありません", "일치하는 설정이 없습니다"]),
        ("搜索结果", ["搜尋結果", "Search results", "検索結果", "검색 결과"]),
        ("语言与窗口", ["語言與視窗", "Language & Window", "言語とウインドウ", "언어 및 창"]),
        ("快捷键", ["快速鍵", "Keyboard shortcuts", "キーボードショートカット", "단축키"]),
        ("网络代理", ["網路代理", "Network proxies", "ネットワークプロキシ", "네트워크 프록시"]),
        ("请先选择对应的音源或启用相关选项", ["請先選擇對應的音源或啟用相關選項", "Select the matching source or enable the related option first.", "対応する音源を選択するか、関連オプションを有効にしてください。", "먼저 해당 음원을 선택하거나 관련 옵션을 활성화하세요."]),
        ("毛玻璃边框", ["磨砂玻璃邊框", "Frosted glass borders", "すりガラスの境界線", "반투명 유리 테두리"]),
        ("播放代理服务器", [
            "播放代理伺服器",
            "Playback Proxy",
            "再生プロキシ",
            "재생 프록시"
        ]),
        ("播放代理地址", [
            "播放代理位址",
            "Playback Proxy Address",
            "再生プロキシアドレス",
            "재생 프록시 주소"
        ]),
        ("检查更新使用代理", [
            "檢查更新使用代理",
            "Use Proxy for Updates",
            "更新確認にプロキシを使用",
            "업데이트 확인에 프록시 사용"
        ]),
        ("更新代理地址", [
            "更新代理位址",
            "Update Proxy Address",
            "更新プロキシアドレス",
            "업데이트 프록시 주소"
        ]),
        ("点击编辑，支持 HTTP 或 HTTPS", [
            "點擊編輯，支援 HTTP 或 HTTPS",
            "Click to edit. HTTP or HTTPS.",
            "クリックして編集。HTTP または HTTPS。",
            "눌러서 편집하세요. HTTP 또는 HTTPS."
        ]),
        ("输入 HTTP 或 HTTPS 代理地址，按 Enter 保存，Esc 取消。", [
            "輸入 HTTP 或 HTTPS 代理位址，按 Enter 儲存，Esc 取消。",
            "Enter an HTTP or HTTPS proxy address. Press Enter to save or Esc to cancel.",
            "HTTP または HTTPS のプロキシアドレスを入力し、Enter で保存、Esc でキャンセル。",
            "HTTP 또는 HTTPS 프록시 주소를 입력하고 Enter로 저장하거나 Esc로 취소하세요."
        ]),
        ("代理地址已保存", [
            "代理位址已儲存",
            "Proxy address saved",
            "プロキシアドレスを保存しました",
            "프록시 주소를 저장했습니다"
        ]),
        ("代理服务器地址无效", [
            "代理伺服器位址無效",
            "Invalid proxy server address",
            "プロキシサーバーアドレスが無効です",
            "프록시 서버 주소가 잘못되었습니다"
        ]),
        ("代理服务器地址仅支持 HTTP 或 HTTPS URL", [
            "代理伺服器位址僅支援 HTTP 或 HTTPS URL",
            "Proxy server address must use HTTP or HTTPS",
            "プロキシサーバーには HTTP または HTTPS の URL を指定してください",
            "프록시 서버 주소는 HTTP 또는 HTTPS URL이어야 합니다"
        ]),
        ("请先填写代理服务器地址", [
            "請先填寫代理伺服器位址",
            "Enter a proxy server address first",
            "先にプロキシサーバーアドレスを入力してください",
            "먼저 프록시 서버 주소를 입력하세요"
        ]),
        ("播放代理仅用于音乐源请求和音频流。更新代理仅用于检查、下载更新。输入代理地址后按 Enter 保存。", [
            "播放代理僅用於音樂來源請求和音訊串流。更新代理僅用於檢查、下載更新。輸入代理位址後按 Enter 儲存。",
            "The playback proxy handles music-source requests and audio streams. The update proxy handles update checks and downloads. Press Enter to save an address.",
            "再生プロキシは音楽ソースへのリクエストと音声ストリームに、更新プロキシは更新確認とダウンロードに使用します。アドレスを入力して Enter で保存します。",
            "재생 프록시는 음악 소스 요청과 오디오 스트림에, 업데이트 프록시는 업데이트 확인과 다운로드에 사용합니다. 주소를 입력하고 Enter를 눌러 저장하세요."
        ]),
        ("自动下载更新并在下次启动时静默安装", [
            "自動下載更新並在下次啟動時靜默安裝",
            "Auto-Download & Silently Install on Next Launch",
            "自動ダウンロードして次回起動時にサイレント更新",
            "업데이트 자동 다운로드 및 다음 시작 시 자동 설치"
        ]),
        ("开启自动静默更新后，检测到新版本将在后台下载并校验安装包，下次启动时自动完成安装；歌词动效参考了 LyricsBlossom，WASAPI 独占输出集成自开源项目 AMExclusive (MIT)。", [
            "開啟自動靜默更新後，偵測到新版本將在背景下載並校驗安裝包，下次啟動時自動完成安裝；歌詞動效參考了 LyricsBlossom，WASAPI 獨佔輸出整合自開源專案 AMExclusive (MIT)。",
            "When silent auto-update is enabled, new releases download and verify in the background and install automatically on next launch; lyrics inspired by LyricsBlossom, WASAPI Exclusive integrated from AMExclusive (MIT).",
            "自動サイレント更新を有効にすると新バージョンを裏で検証・取得し次回起動時に自動更新します。歌詞演出は LyricsBlossom を参考にし、WASAPI 排他出力は AMExclusive (MIT) を統合しています。",
            "자동 무인 업데이트를 켜면 새 버전을 백그라운드에서 다운로드·검증 후 다음 시작 시 자동 설치합니다. 가사 모션은 LyricsBlossom을 참고했으며, WASAPI 단독 출력은 AMExclusive (MIT)를 통합했습니다."
        ]),
        ("发现新版本", ["發現新版本", "Update Available", "新しいバージョンが利用可能", "새 업데이트 사용 가능"]),
        ("自动更新", ["自動更新", "Auto Update", "自動アップデート", "자동 업데이트"]),
        ("立即自动更新", ["立即自動更新", "Install Update Now", "今すぐ自動更新", "지금 자동 업데이트"]),
        ("跳过本次更新", ["跳過本次更新", "Skip This Version", "このバージョンをスキップ", "이번 버전 건너뛰기"]),
        ("不再提示", ["不再提示", "Don't Remind Again", "今後通知しない", "다시 알리지 않음"]),
        ("正在下载更新安装包...", [
            "正在下載更新安裝包...",
            "Downloading update installer...",
            "アップデータをダウンロード中...",
            "업데이트 설치 파일 다운로드 중..."
        ]),
        ("正在准备静默更新并重启...", [
            "正在準備靜默更新並重新啟動...",
            "Launching silent update & restarting...",
            "サイレント更新を準備して再起動中...",
            "자동 업데이트 실행 및 재시작 준비 중..."
        ]),
        ("已下载就绪，点击「自动更新」立即静默安装", [
            "已下載就緒，點擊「自動更新」立即靜默安裝",
            "Ready to install — click Auto Update to apply now",
            "準備完了。「自動アップデート」ですぐに更新できます",
            "설치 준비 완료 — '자동 업데이트'를 눌러 즉시 설치하세요"
        ]),
        ("更新概要", ["更新概要", "What's New", "アップデート概要", "업데이트 요약"]),
        ("已更新至最新版本", ["已更新至最新版本", "Updated to the Latest Version", "最新バージョンに更新されました", "최신 버전으로 업데이트되었습니다"]),
        ("知道了", ["知道了", "Got It", "了解", "확인"]),
        ("下载中...", ["下載中...", "Downloading...", "ダウンロード中...", "다운로드 중..."]),
        ("停止并关闭", ["停止並關閉", "Stop & Close", "中止して閉じる", "중지 및 닫기"]),
        ("点击「自动更新」下载并静默安装最新安装包，更新完成后自动重启。", [
            "點擊「自動更新」下載並靜默安裝最新安裝包，更新完成後自動重新啟動。",
            "Click Auto Update to download and silently install the update, then relaunch automatically.",
            "「自動アップデート」をクリックして最新版を取得・サイレント更新後に自動再起動します。",
            "'자동 업데이트'를 눌러 최신 설치 파일을 다운로드·자동 설치 후 자동으로 재시작합니다."
        ]),
        ("• 体验优化与问题修复", [
            "• 體驗最佳化與問題修復",
            "• Experience improvements and bug fixes",
            "• パフォーマンス改善と不具合修正",
            "• 사용 경험 개선 및 버그 수정"
        ]),

        // --- Lyrics Long-Word Float, Latin Letter Spacing & Adaptive Performance Policy ---
        ("英文长词单字符飘动", [
            "英文長詞單字元飄動",
            "English Long-Word Per-Letter Float",
            "長い英単語の文字ごと浮遊演出",
            "긴 영문 단어 글자별 부유 모션"
        ]),
        ("英文歌词字间距", [
            "英文歌詞字間距",
            "English Lyrics Letter Spacing",
            "英文歌詞の文字間隔",
            "영문 가사 자간"
        ]),
        ("标准 (0 px)", [
            "標準 (0 px)",
            "Standard (0 px)",
            "標準 (0 px)",
            "표준 (0 px)"
        ]),
        ("紧凑 (-1 px)", [
            "緊湊 (-1 px)",
            "Compact (-1 px)",
            "コンパクト (-1 px)",
            "좁게 (-1 px)"
        ]),
        ("更紧 (-2 px)", [
            "更緊 (-2 px)",
            "Tighter (-2 px)",
            "より狭く (-2 px)",
            "더 좁게 (-2 px)"
        ]),
        ("歌词上浮距离", [
            "歌詞上浮距離",
            "Lyrics Lift Distance",
            "歌詞の浮き上がり幅",
            "가사 부유 높이"
        ]),
        ("轻柔", [
            "輕柔",
            "Low",
            "弱",
            "약하게"
        ]),
        ("适中", [
            "適中",
            "Medium",
            "中",
            "보통"
        ]),
        ("明显", [
            "明顯",
            "High",
            "強",
            "강하게"
        ]),
        ("极简模式", [
            "極簡模式",
            "Minimal Mode",
            "ミニマルモード",
            "미니멀 모드"
        ]),
        ("退出极简模式", [
            "退出極簡模式",
            "Exit Minimal Mode",
            "ミニマルモード終了",
            "미니멀 모드 종료"
        ]),
        ("发现", [
            "探索",
            "Discover",
            "見つける",
            "둘러보기"
        ]),
        ("返回", [
            "返回",
            "Back",
            "戻る",
            "뒤로"
        ]),
        ("暂无播放列表", [
            "尚無播放清單",
            "No playlists yet",
            "プレイリストなし",
            "재생목록 없음"
        ]),
        ("暂无内容", [
            "尚無內容",
            "No items yet",
            "項目なし",
            "항목 없음"
        ]),
        ("加载中…", [
            "載入中…",
            "Loading…",
            "読み込み中…",
            "불러오는 중…"
        ]),
        ("性能策略", [
            "效能策略",
            "Performance Policy",
            "パフォーマンスポリシー",
            "성능 정책"
        ]),
        ("自动均衡", [
            "自動均衡",
            "Auto Balanced",
            "自動バランス",
            "자동 균형"
        ]),
        ("极致视觉", [
            "極致視覺",
            "Max Visuals",
            "最高ビジュアル",
            "최고 시각 효과"
        ]),
        ("省电轻量", [
            "省電輕量",
            "Power Saver",
            "省電力・軽量",
            "절전 경량"
        ]),
        ("策略模式", [
            "策略模式",
            "Policy Mode",
            "ポリシーモード",
            "정책 모드"
        ]),
        ("降级保护中", [
            "降級保護中",
            "Degrading",
            "負荷軽減中",
            "성능 보호 중"
        ]),
        ("内存释放中", [
            "記憶體釋放中",
            "Memory Trim",
            "メモリ解放中",
            "메모리 해제 중"
        ]),
        ("高负载降级中", [
            "高負載降級中",
            "High-Load Guard Active",
            "高負荷軽減中",
            "고부하 보호 활성"
        ]),
        ("高负载 + 内存释放", [
            "高負載 + 記憶體釋放",
            "High-Load + Memory Trim",
            "高負荷軽減＋メモリ解放",
            "고부하 + 메모리 해제"
        ]),
        ("运行正常", [
            "執行正常",
            "Normal",
            "正常",
            "정상"
        ]),
        ("常开不降级", [
            "常開不降級",
            "Always Max",
            "常に最高画質",
            "항상 최고 화질"
        ]),
        ("省电轻量生效", [
            "省電輕量生效",
            "Lightweight Active",
            "省電力モード有効",
            "절전 모드 활성"
        ]),
        ("综合高负载掉帧保护", [
            "綜合高負載掉幀保護",
            "High-Load Frame-Drop Protection",
            "高負荷フレーム落ち保護",
            "고부하 프레임 드롭 보호"
        ]),
        ("连续掉帧且硬件负载达阈值时自动平滑降级", [
            "連續掉幀且硬體負載達閾值時自動平滑降級",
            "Smoothly degrades effects when sustained frame drops coincide with high HW load",
            "連続フレーム落ちと高負荷が重なった際に自動で軽量化します",
            "지속적인 프레임 드롭과 높은 하드웨어 부하가 겹치면 부드럽게 효과를 낮춥니다"
        ]),
        ("掉帧持续窗口", [
            "掉幀持續視窗",
            "Drop Duration Window",
            "フレーム落ち判定時間",
            "프레임 드롭 감지 창"
        ]),
        ("硬件负载阈值", [
            "硬體負載閾值",
            "Hardware Load Threshold",
            "ハードウェア負荷しきい値",
            "하드웨어 부하 임계값"
        ]),
        ("参与判定指标", [
            "參與判定指標",
            "Monitored Metrics",
            "監視する指標",
            "감시 지표"
        ]),
        ("自动关闭液态玻璃实时折射", [
            "自動關閉液態玻璃即時折射",
            "Auto-Disable Liquid Glass Refraction",
            "リキッドガラス屈折を自動オフ",
            "리퀴드 글래스 실시간 굴절 자동 끄기"
        ]),
        ("自动降低歌词离屏模糊采样率", [
            "自動降低歌詞離屏模糊取樣率",
            "Auto-Downsample Lyrics Blur",
            "歌詞ぼかしサンプリングを自動低減",
            "가사 오프스크린 블러 자동 다운샘플링"
        ]),
        ("自动收缩主页并发动态封面路数", [
            "自動收縮首頁並行動態封面路數",
            "Auto-Cap Home Motion Art Slots",
            "ホーム動的カバー同時数を自動制限",
            "홈 동시 모션 커버 수 자동 축소"
        ]),
        ("内存紧张但 CPU 充裕专项释放", [
            "記憶體緊張但 CPU 充裕專項釋放",
            "Memory-Tight / CPU-Ample Targeted Trim",
            "メモリ逼迫・CPU余裕時の専用解放",
            "메모리 부족 · CPU 여유 시 전용 해제"
        ]),
        ("内存或显存高压且 CPU 充裕时主动回收显存与动态封面", [
            "記憶體或顯存高壓且 CPU 充裕時主動回收顯存與動態封面",
            "Proactively trims VRAM & motion covers when RAM/VRAM is tight while CPU has headroom",
            "RAM/VRAM逼迫かつCPU余裕時にキャッシュや動的カバーを自動解放します",
            "RAM/VRAM은 부족하지만 CPU 여유가 있을 때 캐시와 모션 커버를 자동 정리합니다"
        ]),
        ("内存高压阈值", [
            "記憶體高壓閾值",
            "Memory Pressure Threshold",
            "メモリ高負荷しきい値",
            "메모리 압박 임계값"
        ]),
        ("CPU 充裕上限", [
            "CPU 充裕上限",
            "CPU Headroom Ceiling",
            "CPU余裕の上限",
            "CPU 여유 상한"
        ]),
        ("自动开启激进内存释放", [
            "自動開啟激進記憶體釋放",
            "Auto-Enable Aggressive Memory Trim",
            "メモリ積極解放を自動オン",
            "적극적 메모리 해제 자동 켜기"
        ]),
        ("自动关闭主页动态封面", [
            "自動關閉首頁動態封面",
            "Auto-Disable Home Motion Art",
            "ホーム動的カバーを自動オフ",
            "홈 모션 커버 자동 끄기"
        ]),
        ("自动关闭歌词页动态封面", [
            "自動關閉歌詞頁動態封面",
            "Auto-Disable Lyrics Motion Art",
            "歌詞画面の動的カバーを自動オフ",
            "가사 화면 모션 커버 자동 끄기"
        ]),
        ("实时硬件负载", [
            "即時硬體負載",
            "Live Telemetry",
            "リアルタイム負荷",
            "실시간 하드웨어 부하"
        ]),
        // --- Apple Music AMPLibraryAgent Compatibility & Playback Mismatch Diagnostics ---
        ("出现播放错误 · 点击查看", [
            "出現播放錯誤 · 點擊查看",
            "Playback error · Click to view",
            "再生エラー · クリックして確認",
            "재생 오류 · 클릭하여 확인"
        ]),
        ("Apple Music 内核版本与命令表", [
            "Apple Music 核心版本與命令表",
            "Apple Music Core Version & Command Table",
            "Apple Music コアバージョンとコマンド表",
            "Apple Music 코어 버전 및 명령어 테이블"
        ]),
        ("AMPLibraryAgent 版本与控制指令映射", [
            "AMPLibraryAgent 版本與控制指令對應",
            "AMPLibraryAgent Version & Control Mapping",
            "AMPLibraryAgent バージョン・制御コマンド対応",
            "AMPLibraryAgent 버전 및 제어 명령 매핑"
        ]),
        ("检测命令表", [
            "檢測命令表",
            "Inspect Table",
            "コマンド表を検証",
            "명령어 테이블 검사"
        ]),
        ("检测中...", [
            "檢測中...",
            "Checking...",
            "検証中...",
            "검사 중..."
        ]),
        ("升级 Apple Music", [
            "升級 Apple Music",
            "Update Apple Music",
            "Apple Music を更新",
            "Apple Music 업데이트"
        ]),
        ("安装 Apple Music", [
            "安裝 Apple Music",
            "Install Apple Music",
            "Apple Music を入手",
            "Apple Music 설치"
        ]),
        ("正在检测本机 Apple Music 版本与命令表...", [
            "正在檢測本機 Apple Music 版本與命令表...",
            "Detecting local Apple Music version & command table...",
            "ローカルの Apple Music バージョンとコマンド表を検出中...",
            "로컬 Apple Music 버전 및 명령어 테이블 감지 중..."
        ]),
        ("启动时自动静态解析 AMPLibraryAgent 命令表，支持 1.1792+ 与旧版自动兼容", [
            "啟動時自動靜態解析 AMPLibraryAgent 命令表，支援 1.1792+ 與舊版自動相容",
            "Automatically resolves the AMPLibraryAgent command table on startup for 1.1792+ and legacy builds",
            "起動時に AMPLibraryAgent コマンド表を自動解析し、1.1792+ および旧バージョンに自動対応",
            "시작 시 AMPLibraryAgent 명령어 테이블을 자동 해석하여 1.1792+ 및 구버전을 자동 호환합니다"
        ]),
        ("未检测到微软商店版 Apple Music 客户端", [
            "未偵測到微軟商店版 Apple Music 用戶端",
            "Microsoft Store Apple Music client not detected",
            "Microsoft Store 版 Apple Music が見つかりません",
            "Microsoft Store용 Apple Music 앱이 감지되지 않았습니다"
        ]),
        ("原生 Apple Music 后端依赖微软商店版客户端（建议安装 1.1792+ 最新版）；也可点击上方「安装 Apple Music」前往商店安装，或切换为 Apple Music 网页后端。", [
            "原生 Apple Music 後端依賴微軟商店版用戶端（建議安裝 1.1792+ 最新版）；也可點擊上方「安裝 Apple Music」前往商店安裝，或切換為 Apple Music 網頁後端。",
            "Native backend requires the Microsoft Store Apple Music app (1.1792+ recommended). Click Install Apple Music above or switch to the Apple Music Web backend.",
            "ネイティブバックエンドには Microsoft Store 版 Apple Music（1.1792+ 推奨）が必要です。上のボタンから入手するか、Apple Music Web バックエンドへ切り替えてください。",
            "네이티브 백엔드는 Microsoft Store Apple Music 앱(1.1792+ 권장)이 필요합니다. 위 버튼으로 설치하거나 Apple Music 웹 백엔드로 전환하세요."
        ]),
        ("检测到旧版 Apple Music，已自动切换旧版兼容模式；旧版 AMPLibraryAgent 调试与维护成本较高，建议通过微软商店升级至 1.1792+。", [
            "偵測到舊版 Apple Music，已自動切換舊版相容模式；舊版 AMPLibraryAgent 除錯與維護成本較高，建議透過微軟商店升級至 1.1792+。",
            "Legacy Apple Music detected (switched to legacy compatibility mode). Older AMPLibraryAgent builds carry high maintenance overhead — upgrading to 1.1792+ via Microsoft Store is recommended.",
            "旧バージョンの Apple Music を検出したため旧互換モードへ切替済みです。旧 AMPLibraryAgent は保守コストが高いため、Microsoft Store から 1.1792+ への更新を推奨します。",
            "구버전 Apple Music이 감지되어 구버전 호환 모드로 전환되었습니다. 구버전 AMPLibraryAgent는 유지 비용이 높으므로 Microsoft Store에서 1.1792+로 업데이트하는 것을 권장합니다."
        ]),
        ("命令表与内置版本记录存在差异，已优先采用静态解析结果（点击「检测命令表」导出明细）", [
            "命令表與內建版本記錄存在差異，已優先採用靜態解析結果（點擊「檢測命令表」匯出明細）",
            "Command table differs from built-in registry; PE static table prioritized (click Inspect Table to dump details)",
            "コマンド表が内蔵記録と異なるため静的解析結果を優先しました（「コマンド表を検証」で詳細出力）",
            "명령어 테이블이 내장 레지스트리와 달라 PE 정적 분석 결과를 우선 적용했습니다 (상세 덤프: 명령어 테이블 검사)"
        ]),
        ("清除错误提示", [
            "清除錯誤提示",
            "Clear Errors",
            "エラーを消去",
            "오류 알림 지우기"
        ]),
        ("正在检测 Apple Music 版本与命令表并写入日志...", [
            "正在檢測 Apple Music 版本與命令表並寫入日誌...",
            "Inspecting Apple Music version & command table and writing log...",
            "Apple Music バージョンとコマンド表を検証してログ出力中...",
            "Apple Music 버전 및 명령어 테이블을 검사하고 로그에 기록 중..."
        ]),
        ("正在打开 Microsoft Store（Apple Music 页面）...", [
            "正在開啟 Microsoft Store（Apple Music 頁面）...",
            "Opening Microsoft Store (Apple Music)...",
            "Microsoft Store（Apple Music ページ）を開いています...",
            "Microsoft Store(Apple Music 페이지)를 여는 중..."
        ]),
        ("已清除播放异常提示（历史诊断记录仍保留在日志文件中）", [
            "已清除播放異常提示（歷史診斷記錄仍保留在日誌檔案中）",
            "Cleared playback error indicators (diagnostic history remains in log files)",
            "再生異常の通知を消去しました（診断履歴はログファイルに保存されています）",
            "재생 오류 알림을 지웠습니다 (진단 기록은 로그 파일에 유지됩니다)"
        ]),
        ("1.1792+ 标准分支", [
            "1.1792+ 標準分支",
            "1.1792+ Modern",
            "1.1792+ 最新系",
            "1.1792+ 최신 분기"
        ]),
        ("旧版兼容模式 (< 1.1792)", [
            "舊版相容模式 (< 1.1792)",
            "Legacy Compat (< 1.1792)",
            "旧互換モード (< 1.1792)",
            "구버전 호환 (< 1.1792)"
        ]),
        ("自定义静态映射", [
            "自訂靜態對應",
            "Custom PE Map",
            "カスタム静的解析",
            "사용자 지정 PE 매핑"
        ]),
        ("PE 静态解析", [
            "PE 靜態解析",
            "PE Static",
            "PE 静的解析",
            "PE 정적 분석"
        ]),
        ("版本记录表", [
            "版本記錄表",
            "Version Registry",
            "バージョン記録表",
            "버전 레지스트리"
        ]),
        ("运行时探针", [
            "執行階段探針",
            "Live Probe",
            "ランタイムプローブ",
            "런타임 프로브"
        ]),
        ("运行时探针已校验", [
            "執行階段探針已驗證",
            "Live Probe Verified",
            "実行時プローブ検証済",
            "런타임 프로브 검증됨"
        ]),
        ("已切换旧版兼容模式（建议升级至 1.1792+）", [
            "已切換舊版相容模式（建議升級至 1.1792+）",
            "Legacy Compat Mode (Upgrade to 1.1792+ Recommended)",
            "旧互換モード（1.1792+ への更新推奨）",
            "구버전 호환 모드 (1.1792+ 업데이트 권장)"
        ]),
        ("未安装", [
            "未安裝",
            "Not Installed",
            "未インストール",
            "미설치"
        ]),
        ("Apple Music (版本未知)", [
            "Apple Music (版本未知)",
            "Apple Music (Unknown Version)",
            "Apple Music (バージョン不明)",
            "Apple Music (버전 알 수 없음)"
        ]),
        ("未检测到 Apple Music", [
            "未偵測到 Apple Music",
            "Apple Music Not Detected",
            "Apple Music が未検出",
            "Apple Music 미감지"
        ]),
        ("播放指令响应异常（旧版 Apple Music 兼容模式）（点击左下角头像查看详情）", [
            "播放指令回應異常（舊版 Apple Music 相容模式）（點擊左下角頭像查看詳情）",
            "Playback command mismatch (Legacy Apple Music compat mode) — click bottom-left avatar for details",
            "再生コマンド応答異常（旧 Apple Music 互換モード）— 左下のアイコンから詳細確認",
            "재생 명령 응답 이상 (구버전 Apple Music 호환 모드) — 좌측 하단 아바타에서 상세 확인"
        ]),
        ("播放指令响应异常（旧版 Apple Music 兼容模式）（后续仅记录日志，点击左下角头像查看详情）", [
            "播放指令回應異常（舊版 Apple Music 相容模式）（後續僅記錄日誌，點擊左下角頭像查看詳情）",
            "Playback command mismatch (Legacy Apple Music compat mode) — future alerts log-only; click bottom-left avatar",
            "再生コマンド応答異常（旧 Apple Music 互換モード）— 以降はログ記録のみ・左下アイコンで確認",
            "재생 명령 응답 이상 (구버전 Apple Music 호환 모드) — 이후 로그만 기록 · 좌측 하단 아바타 확인"
        ]),
        ("播放异常：实际播放曲目与点播不一致（点击左下角头像查看详情）", [
            "播放異常：實際播放曲目與點播不一致（點擊左下角頭像查看詳情）",
            "Playback mismatch: playing track differs from requested — click bottom-left avatar for details",
            "再生異常：要求した曲と再生中の曲が一致しません（左下のアイコンから詳細確認）",
            "재생 이상: 요청한 곡과 실제 재생 곡이 다릅니다 (좌측 하단 아바타에서 상세 확인)"
        ]),
        ("播放异常：实际播放曲目与点播不一致（后续仅记录日志，点击左下角头像查看详情）", [
            "播放異常：實際播放曲目與點播不一致（後續僅記錄日誌，點擊左下角頭像查看詳情）",
            "Playback mismatch: playing track differs from requested — future alerts log-only; click bottom-left avatar",
            "再生異常：要求曲と再生曲が不一致（以降はログ記録のみ・左下アイコンで確認）",
            "재생 이상: 요청한 곡과 실제 재생 곡이 다릅니다 (이후 로그만 기록 · 좌측 하단 아바타 확인)"
        ]),
        ("切歌指令未生效，已记录诊断日志（点击左下角头像查看详情）", [
            "切歌指令未生效，已記錄診斷日誌（點擊左下角頭像查看詳情）",
            "Track skip command did not take effect — diagnostics logged (click bottom-left avatar)",
            "曲送りコマンドが反映されませんでした（ログ記録済・左下アイコンで確認）",
            "곡 건너뛰기 명령이 적용되지 않았습니다 (로그 기록됨 · 좌측 하단 아바타 확인)"
        ]),
        ("切歌指令未生效，已记录诊断日志（后续仅记录日志，点击左下角头像查看详情）", [
            "切歌指令未生效，已記錄診斷日誌（後續僅記錄日誌，點擊左下角頭像查看詳情）",
            "Track skip command did not take effect — future alerts log-only (click bottom-left avatar)",
            "曲送りコマンド未反映（以降はログ記録のみ・左下アイコンで確認）",
            "곡 건너뛰기 명령 미적용 (이후 로그만 기록 · 좌측 하단 아바타 확인)"
        ]),
        ("检测到播放指令响应异常，已记录诊断日志（点击左下角头像查看详情）", [
            "偵測到播放指令回應異常，已記錄診斷日誌（點擊左下角頭像查看詳情）",
            "Playback command error detected — diagnostics logged (click bottom-left avatar)",
            "再生コマンドの異常を検出しました（ログ記録済・左下アイコンで確認）",
            "재생 명령 응답 이상 감지됨 — 진단 로그 기록 (좌측 하단 아바타 확인)"
        ]),
        ("检测到播放指令响应异常，已记录诊断日志（后续仅记录日志，点击左下角头像查看详情）", [
            "偵測到播放指令回應異常，已記錄診斷日誌（後續僅記錄日誌，點擊左下角頭像查看詳情）",
            "Playback command error detected — future alerts log-only (click bottom-left avatar)",
            "再生コマンドの異常を検出（以降はログ記録のみ・左下アイコンで確認）",
            "재생 명령 응답 이상 감지됨 (이후 로그만 기록 · 좌측 하단 아바타 확인)"
        ]),

        // --- Local / NAS & Bilibili Audio Backends ---
        ("本地与 NAS", ["本地與 NAS", "Local & NAS", "ローカル & NAS", "로컬 및 NAS"]),
        ("B 站音频", ["B 站音訊", "Bilibili Audio", "Bilibili 音声", "Bilibili 오디오"]),
        ("本地与 NAS 音乐库", ["本地與 NAS 音樂庫", "Local & NAS Library", "ローカル & NAS ライブラリ", "로컬 및 NAS 보관함"]),
        ("目录与网络源", ["目錄與網路來源", "Folders & Network Sources", "フォルダとネットワーク音源", "폴더 및 네트워크 소스"]),
        ("本地随机漫游", ["本地隨機漫遊", "Local Shuffle Radio", "ローカルシャッフル", "로컬 셔플 라디오"]),
        ("B 站音频 · 助眠与电台", ["B 站音訊 · 助眠與電台", "Bilibili Audio · Sleep & Radio", "Bilibili 音声・ASMR＆ラジオ", "Bilibili 오디오 · ASMR 및 라디오"]),
        ("ASMR · 白噪音 · 故事电台", ["ASMR · 白噪音 · 故事電台", "ASMR · White Noise · Story Radio", "ASMR・環境音・朗読ラジオ", "ASMR · 백색소음 · 스토리 라디오"]),
        ("B 站声音电台", ["B 站聲音電台", "Bilibili Audio Radio", "Bilibili 音声ラジオ", "Bilibili 사운드 라디오"]),
        ("随机漫游", ["隨機漫遊", "Shuffle Radio", "シャッフル", "셔플 라디오"]),
        ("声音电台", ["聲音電台", "Audio Radio", "音声ラジオ", "사운드 라디오"]),
        ("音乐目录", ["音樂目錄", "Music Folders", "音楽フォルダ", "음악 폴더"]),
        ("助眠精选", ["助眠精選", "Sleep Picks", "睡眠向けおすすめ", "수면 추천"]),
        ("历史记录", ["歷史記錄", "History", "履歴", "시청 기록"]),
        ("我的关注", ["我的關注", "Following", "フォロー中", "팔로잉"]),
        ("动态", ["動態", "Feed", "ダイナミック", "피드"]),
        ("收藏夹", ["收藏夾", "Favorites", "お気に入り", "즐겨찾기"]),
        ("所有收藏夹", ["所有收藏夾", "All Favorites", "すべてのお気に入り", "모든 즐겨찾기"]),
        ("暂无收藏夹", ["暫無收藏夾", "No Favorites", "お気に入りはありません", "즐겨찾기 없음"]),
        ("订阅的合集", ["訂閱的合集", "Subscribed Collections", "登録済みコレクション", "구독한 컬렉션"]),
        ("暂无订阅的合集", ["暫無訂閱的合集", "No Subscribed Collections", "登録済みの合集はありません", "구독한 컬렉션 없음"]),
        ("收藏夹与合集", ["收藏夾與合集", "Favorites & Collections", "お気に入りとコレクション", "즐겨찾기 및 컬렉션"]),
        ("HiRes录音室", ["HiRes錄音室", "Hi-Res Studio", "Hi-Res スタジオ", "Hi-Res 스튜디오"]),
        ("专注音频与白噪音", ["專注音訊與白噪音", "Focus & White Noise", "集中・ホワイトノイズ", "집중 오디오 및 백색소음"]),
        ("ASMR助眠", ["ASMR助眠", "ASMR Sleep", "ASMR 睡眠", "ASMR 수면"]),
        ("博客杂谈", ["播客雜談", "Podcasts & Talk", "ポッドキャスト・雑談", "팟캐스트 및 토크"]),
        ("听书", ["聽書", "Audiobooks", "オーディオブック", "오디오북"]),
        ("深色模式描边", ["深色模式描邊", "Dark Mode Border", "ダークモード枠線", "다크 모드 테두리"]),
        ("浅色模式描边", ["淺色模式描邊", "Light Mode Border", "ライトモード枠線", "라이트 모드 테두리"]),
        ("本地与 NAS 歌曲", ["本地與 NAS 歌曲", "Local & NAS Songs", "ローカル & NAS の曲", "로컬 및 NAS 노래"]),
        ("B 站音频列表", ["B 站音訊清單", "Bilibili Audio Tracks", "Bilibili 音声トラック", "Bilibili 오디오 트랙"]),
        ("本地与 NAS · 添加目录", ["本地與 NAS · 新增目錄", "Local & NAS · Add Folder", "ローカル & NAS・フォルダ追加", "로컬 및 NAS · 폴더 추가"]),
        ("B 站音频 · 设置", ["B 站音訊 · 設定", "Bilibili Audio · Settings", "Bilibili 音声・設定", "Bilibili 오디오 · 설정"]),
        ("搜索本地与 NAS 歌曲、专辑、艺人、目录", [
            "搜尋本地與 NAS 歌曲、專輯、藝人、目錄",
            "Search local & NAS songs, albums, artists, or folders",
            "ローカル＆NASの曲・アルバム・アーティスト・フォルダを検索",
            "로컬 및 NAS 노래, 앨범, 아티스트, 폴더 검색"
        ]),
        ("搜索 B 站音频，或粘贴 BV 号 / b23.tv / 收藏夹 / UP 主链接", [
            "搜尋 B 站音訊，或貼上 BV 號 / b23.tv / 收藏夾 / UP 主連結",
            "Search Bilibili audio, or paste BV / b23.tv / favorites / creator link",
            "Bilibili 音声を検索、または BV / b23.tv / お気に入り / 投稿者リンクを貼付",
            "Bilibili 오디오 검색 또는 BV / b23.tv / 즐겨찾기 / 크리에이터 링크 붙여넣기"
        ]),
        ("播放本机硬盘、SMB 共享 (\\\\nas\\share)、WebDAV 与 Subsonic/Navidrome 曲库，原生 MediaFoundation + WASAPI 直出", [
            "播放本機硬碟、SMB 共享 (\\\\nas\\share)、WebDAV 與 Subsonic/Navidrome 曲庫，原生 MediaFoundation + WASAPI 直出",
            "Plays local drives, SMB shares (\\\\nas\\share), WebDAV, and Subsonic/Navidrome via native MediaFoundation + WASAPI",
            "ローカルHDD・SMB共有 (\\\\nas\\share)・WebDAV・Subsonic/NavidromeをネイティブWASAPI再生",
            "로컬 드라이브, SMB 공유(\\\\nas\\share), WebDAV 및 Subsonic/Navidrome을 네이티브 WASAPI로 재생"
        ]),
        ("仅提取纯音频流播放（不下载视频画面），适合 ASMR、白噪音、故事电台与多 P 合集，支持扫码同步收藏夹", [
            "僅擷取純音訊串流播放（不下載影片畫面），適合 ASMR、白噪音、故事電台與多 P 合集，支援掃碼同步收藏夾",
            "Streams audio-only DASH without downloading video — ideal for ASMR, white noise, stories, and multi-part series",
            "映像をダウンロードせず音声DASHのみを再生。ASMR・環境音・朗読・複数パート動画に最適（QRでお気に入り同期対応）",
            "영상을 받지 않고 순수 오디오 DASH만 스트리밍합니다. ASMR, 백색소음, 라디오 및 멀티파트 재생에 최적화"
        ]),

        // --- Local / NAS Source Manager ---
        ("本地与 NAS 音乐源", ["本地與 NAS 音樂來源", "Local & NAS Music Sources", "ローカル & NAS 音源", "로컬 및 NAS 음악 소스"]),
        ("曲库源管理", ["曲庫來源管理", "Library Sources", "ライブラリ音源管理", "보관함 소스 관리"]),
        ("正在扫描本地与 NAS 音乐库...", ["正在掃描本地與 NAS 音樂庫...", "Scanning Local & NAS library...", "ローカル＆NASライブラリをスキャン中...", "로컬 및 NAS 음악 보관함 스캔 중..."]),
        ("尚未添加音乐源（点击下方按钮添加本地文件夹或 NAS）", [
            "尚未新增音樂來源（點擊下方按鈕新增本地資料夾或 NAS）",
            "No music sources added yet (add a local folder or NAS below)",
            "音源が未登録です（下のボタンからローカルフォルダまたはNASを追加）",
            "추가된 음악 소스가 없습니다 (아래에서 로컬 폴더 또는 NAS를 추가하세요)"
        ]),
        ("添加本地文件夹", ["新增本地資料夾", "Add Local Folder", "ローカルフォルダを追加", "로컬 폴더 추가"]),
        ("打开音频文件", ["開啟音訊檔案", "Open Audio Files", "音声ファイルを開く", "오디오 파일 열기"]),
        ("添加网络源", ["新增網路來源", "Add Network Source", "ネットワーク音源を追加", "네트워크 소스 추가"]),
        ("重新扫描曲库", ["重新掃描曲庫", "Rescan Library", "ライブラリを再スキャン", "보관함 다시 스캔"]),
        ("配置 NAS 源", ["設定 NAS 來源", "Configure NAS", "NAS 音源を設定", "NAS 소스 설정"]),
        ("本地文件夹", ["本地資料夾", "Local Folder", "ローカルフォルダ", "로컬 폴더"]),
        ("SMB / 共享", ["SMB / 共享", "SMB / Share", "SMB / 共有", "SMB / 공유"]),
        ("SMB 共享", ["SMB 共享", "SMB Share", "SMB 共有", "SMB 공유"]),
        ("路径或共享地址，例如 \\\\192.168.1.10\\music 或 Z:\\Music", [
            "路徑或共享位址，例如 \\\\192.168.1.10\\music 或 Z:\\Music",
            "Path or UNC share, e.g. \\\\192.168.1.10\\music or Z:\\Music",
            "パスまたは共有先（例: \\\\192.168.1.10\\music または Z:\\Music）",
            "경로 또는 공유 주소 (예: \\\\192.168.1.10\\music 또는 Z:\\Music)"
        ]),
        ("WebDAV 服务器地址，例如 https://nas.local:5006/music", [
            "WebDAV 伺服器位址，例如 https://nas.local:5006/music",
            "WebDAV URL, e.g. https://nas.local:5006/music",
            "WebDAV サーバーURL（例: https://nas.local:5006/music）",
            "WebDAV 서버 주소 (예: https://nas.local:5006/music)"
        ]),
        ("Subsonic / Navidrome 地址，例如 http://192.168.1.10:4533", [
            "Subsonic / Navidrome 位址，例如 http://192.168.1.10:4533",
            "Subsonic / Navidrome URL, e.g. http://192.168.1.10:4533",
            "Subsonic / Navidrome URL（例: http://192.168.1.10:4533）",
            "Subsonic / Navidrome 주소 (예: http://192.168.1.10:4533)"
        ]),
        ("用户名（可选，点击输入或按 Ctrl+V 粘贴）", [
            "使用者名稱（選填，點擊輸入或按 Ctrl+V 貼上）",
            "Username (optional — click to type or Ctrl+V to paste)",
            "ユーザー名（任意・クリックで入力または Ctrl+V で貼付）",
            "사용자 이름 (선택 사항 — 클릭하여 입력 또는 Ctrl+V)"
        ]),
        ("密码（可选，点击输入或按 Ctrl+V 粘贴）", [
            "密碼（選填，點擊輸入或按 Ctrl+V 貼上）",
            "Password (optional — click to type or Ctrl+V to paste)",
            "パスワード（任意・クリックで入力または Ctrl+V で貼付）",
            "비밀번호 (선택 사항 — 클릭하여 입력 또는 Ctrl+V)"
        ]),
        ("测试连接", ["測試連線", "Test Connection", "接続テスト", "연결 테스트"]),
        ("测试中...", ["測試中...", "Testing...", "テスト中...", "테스트 중..."]),
        ("保存并扫描", ["儲存並掃描", "Save & Scan", "保存してスキャン", "저장 및 스캔"]),
        ("删除", ["刪除", "Remove", "削除", "삭제"]),
        ("支持本机硬盘、SMB/UNC 共享、WebDAV 与 Subsonic/Navidrome，原生直出解码并自动读取内嵌封面与同目录 .lrc/.ttml 歌词。", [
            "支援本機硬碟、SMB/UNC 共享、WebDAV 與 Subsonic/Navidrome，原生直出解碼並自動讀取內嵌封面與同目錄 .lrc/.ttml 歌詞。",
            "Supports local drives, SMB/UNC shares, WebDAV, and Subsonic/Navidrome with native decoding, embedded art, and sidecar .lrc/.ttml lyrics.",
            "ローカル・SMB/UNC・WebDAV・Subsonic/Navidrome対応。ネイティブ再生・埋込アートワーク・同階層.lrc/.ttml歌詞を自動読込。",
            "로컬 드라이브, SMB/UNC, WebDAV 및 Subsonic/Navidrome 지원. 내장 앨범 아트 및 .lrc/.ttml 자막 가사를 자동 로드합니다."
        ]),
        ("开始聆听本地与 NAS 音乐", ["開始聆聽本地與 NAS 音樂", "Start Listening to Local & NAS Music", "ローカル＆NAS音楽を再生", "로컬 및 NAS 음악 감상 시작"]),
        ("添加本机音乐文件夹、直接打开音频文件，或连接家中的 SMB / WebDAV / Subsonic NAS 曲库。", [
            "新增本機音樂資料夾、直接開啟音訊檔案，或連接家中的 SMB / WebDAV / Subsonic NAS 曲庫。",
            "Add a local music folder, open audio files directly, or connect your SMB / WebDAV / Subsonic NAS library.",
            "ローカル音楽フォルダを追加、音声ファイルを直接開く、または自宅のSMB/WebDAV/Subsonic NASに接続できます。",
            "로컬 음악 폴더를 추가하거나 오디오 파일을 직접 열고 SMB / WebDAV / Subsonic NAS 보관함에 연결하세요."
        ]),
        ("该音乐文件夹已在列表之中，正在重新扫描...", ["該音樂資料夾已在清單中，正在重新掃描...", "Folder already added — rescanning...", "このフォルダは登録済みです。再スキャン中...", "이미 추가된 폴더입니다. 다시 스캔 중..."]),
        ("已添加本地音乐文件夹，正在扫描曲库...", ["已新增本地音樂資料夾，正在掃描曲庫...", "Local folder added — scanning library...", "ローカルフォルダを追加しました。スキャン中...", "로컬 폴더가 추가되었습니다. 보관함 스캔 중..."]),
        ("所选文件中未包含支持的音频格式", ["所選檔案中未包含支援的音訊格式", "No supported audio files in selection", "対応する音声ファイルが含まれていません", "선택한 파일 중 지원하는 오디오 형식이 없습니다"]),
        ("请先输入网络源路径或服务器地址", ["請先輸入網路來源路徑或伺服器位址", "Please enter a network path or server URL first", "パスまたはサーバーURLを入力してください", "네트워크 경로 또는 서버 주소를 먼저 입력하세요"]),
        ("正在测试网络源连接...", ["正在測試網路來源連線...", "Testing network source connection...", "ネットワーク音源への接続をテスト中...", "네트워크 소스 연결 테스트 중..."]),
        ("已保存网络源，正在扫描曲库...", ["已儲存網路來源，正在掃描曲庫...", "Network source saved — scanning library...", "ネットワーク音源を保存しました。スキャン中...", "네트워크 소스를 저장했습니다. 보관함 스캔 중..."]),
        ("已移除音乐源", ["已移除音樂來源", "Music source removed", "音源を削除しました", "음악 소스가 제거되었습니다"]),
        ("请先添加至少一个本地文件夹或 NAS 网络源", ["請先新增至少一個本地資料夾或 NAS 網路來源", "Add at least one local folder or NAS source first", "先にローカルフォルダまたはNAS音源を追加してください", "먼저 로컬 폴더 또는 NAS 소스를 하나 이상 추가하세요"]),
        ("正在重新扫描本地与 NAS 音乐库...", ["正在重新掃描本地與 NAS 音樂庫...", "Rescanning Local & NAS library...", "ローカル＆NASライブラリを再スキャン中...", "로컬 및 NAS 보관함 다시 스캔 중..."]),
        ("本地与 NAS 音乐源暂不支持直接写入云端歌单", ["本地與 NAS 音樂來源暫不支援直接寫入雲端歌單", "Local & NAS sources do not support writing to cloud playlists", "ローカル＆NAS音源はクラウドプレイリストへの追加非対応です", "로컬 및 NAS 소스는 클라우드 플레이리스트 쓰기를 지원하지 않습니다"]),
        ("该目录/专辑暂无可播音频", ["該目錄/專輯暫無可播音訊", "No playable audio tracks in this folder or album", "このフォルダ/アルバムに再生可能な音声がありません", "이 폴더 또는 앨범에 재생 가능한 오디오가 없습니다"]),
        ("本地音频", ["本地音訊", "Local Audio", "ローカル音声", "로컬 오디오"]),

        // --- Bilibili Audio Settings & Views ---
        ("B 站音频账号与音质", ["B 站音訊帳號與音質", "Bilibili Audio Account & Quality", "Bilibili 音声アカウントと音質", "Bilibili 오디오 계정 및 음질"]),
        ("B 站账号（可选）", ["B 站帳號（選填）", "Bilibili Account (Optional)", "Bilibili アカウント（任意）", "Bilibili 계정 (선택 사항)"]),
        ("大会员", ["大會員", "VIP", "大会員", "VIP"]),
        ("B 站首页", ["B 站首頁", "Bilibili Web", "Bilibili Web", "Bilibili 웹"]),
        ("退出登录", ["登出", "Sign Out", "ログアウト", "로그아웃"]),
        ("音频音质档位", ["音訊音質檔位", "Audio Quality", "音声品質", "오디오 음질"]),
        ("省流 64k", ["省流 64k", "Low 64k", "省データ 64k", "절약 64k"]),
        ("标准 132k", ["標準 132k", "Standard 132k", "標準 132k", "표준 132k"]),
        ("极高 192k", ["極高 192k", "High 192k", "高音質 192k", "고음질 192k"]),
        ("无损 FLAC · 杜比", ["無損 FLAC · 杜比", "FLAC · Dolby", "ロスレス FLAC・Dolby", "무손실 FLAC · Dolby"]),
        ("打开手机「哔哩哔哩」扫一扫", ["開啟手機「嗶哩嗶哩」掃一掃", "Scan with Bilibili Mobile App", "スマホのBilibiliアプリでスキャン", "모바일 Bilibili 앱으로 스캔하세요"]),
        ("扫码确认后自动保存登录态并同步 B 站收藏夹；大会员可解锁无损 FLAC 与杜比纯音频流。", [
            "掃碼確認後自動儲存登入狀態並同步 B 站收藏夾；大會員可解鎖無損 FLAC 與杜比純音訊串流。",
            "Saves session automatically and syncs your Bilibili favorites; VIP unlocks lossless FLAC & Dolby audio-only streams.",
            "スキャン確認後に自動ログインしてお気に入りを同期。大会員はロスレスFLAC/Dolby音声を利用できます。",
            "스캔 확인 후 로그인 상태가 저장되고 즐겨찾기가 동기화됩니다. VIP는 무손실 FLAC 및 Dolby 오디오를 지원합니다."
        ]),
        ("仅提取纯音频流播放（不下载视频画面），支持分片流式秒开与秒拖进度；大会员可解锁无损 FLAC。", [
            "僅擷取純音訊串流播放（不下載影片畫面），支援分片串流秒開與秒拖進度；大會員可解鎖無損 FLAC。",
            "Audio-only DASH streaming (never downloads video) with instant startup & seeking; VIP unlocks lossless FLAC.",
            "映像なしの純音声DASHストリーミングで即再生・即シークに対応。大会員はロスレスFLAC解放。",
            "영상 없이 순수 오디오 DASH만 스트리밍하여 즉시 재생 및 탐색을 지원합니다. VIP는 무손실 FLAC 지원."
        ]),
        ("未登录 B 站账号（游客模式可畅听 192k 音频；登录大会员可解锁无损 FLAC）", [
            "未登入 B 站帳號（訪客模式可暢聽 192k 音訊；登入大會員可解鎖無損 FLAC）",
            "Not signed in (Guest mode plays up to 192k audio; sign in with VIP for lossless FLAC)",
            "未ログイン（ゲストでも192k音声再生可能・大会員でロスレスFLAC対応）",
            "로그인되지 않음 (게스트 모드로 최대 192k 오디오 재생 가능 · VIP 로그인 시 무손실 FLAC 지원)"
        ]),
        ("已保存 B 站 Cookie，正在验证账号并同步收藏夹...", ["已儲存 B 站 Cookie，正在驗證帳號並同步收藏夾...", "Bilibili cookie saved — verifying account & favorites...", "Bilibili Cookie を保存しました。確認中...", "Bilibili 쿠키 저장됨 — 계정 및 즐겨찾기 확인 중..."]),
        ("B 站扫码登录成功，正在同步账号与收藏夹...", ["B 站掃碼登入成功，正在同步帳號與收藏夾...", "Bilibili QR login succeeded — syncing favorites...", "Bilibili QRログイン成功・お気に入り同期中...", "Bilibili QR 로그인 성공 — 즐겨찾기 동기화 중..."]),
        ("B 站扫码登录成功，已自动保存登录状态并同步收藏夹", ["B 站掃碼登入成功，已自動儲存登入狀態並同步收藏夾", "Signed in to Bilibili — session saved & favorites synced", "Bilibili にログインしました（お気に入り同期済み）", "Bilibili 로그인 성공 — 세션 저장 및 즐겨찾기 동기화 완료"]),
        ("扫码已确认但未收到有效 B 站 Cookie，请重试或改用粘贴 Cookie", ["掃碼已確認但未收到有效 B 站 Cookie，請重試或改用貼上 Cookie", "QR confirmed but no valid Bilibili cookie returned — retry or paste cookie", "QR確認済みですが有効なCookieを受信できませんでした", "QR 확인되었으나 유효한 쿠키가 반환되지 않았습니다"]),
        ("正在生成 B 站扫码登录二维码...", ["正在產生 B 站掃碼登入二維碼...", "Generating Bilibili QR code...", "Bilibili ログインQRコードを生成中...", "Bilibili QR 로그인 코드 생성 중..."]),
        ("剪贴板中未检测到包含 SESSDATA / DedeUserID 的 B 站 Cookie", ["剪貼簿中未偵測到包含 SESSDATA / DedeUserID 的 B 站 Cookie", "No Bilibili SESSDATA / DedeUserID cookie found in clipboard", "クリップボードに有効な Bilibili Cookie が見つかりません", "클립보드에서 유효한 Bilibili 쿠키를 찾을 수 없습니다"]),
        ("请先扫码登录或粘贴 B 站 Cookie", ["請先掃碼登入或貼上 B 站 Cookie", "Scan QR code or paste a Bilibili cookie first", "先にQRログインまたはCookieを貼り付けてください", "먼저 QR 로그인하거나 Bilibili 쿠키를 붙여넣으세요"]),
        ("正在验证 B 站账号状态...", ["正在驗證 B 站帳號狀態...", "Verifying Bilibili account...", "Bilibili アカウントを確認中...", "Bilibili 계정 확인 중..."]),
        ("已退出 B 站账号（当前使用游客模式）", ["已登出 B 站帳號（目前使用訪客模式）", "Signed out of Bilibili (using Guest mode)", "Bilibili からログアウトしました（ゲストモード）", "Bilibili 로그아웃됨 (게스트 모드 사용 중)"]),
        ("已退出 B 站账号", ["已登出 B 站帳號", "Signed out of Bilibili", "Bilibili からログアウトしました", "Bilibili에서 로그아웃했습니다"]),
        ("B 站音频暂不支持直接写入收藏夹，请在 B 站 App 或网页端收藏", ["B 站音訊暫不支援直接寫入收藏夾，請在 B 站 App 或網頁端收藏", "Direct favorite writes are not supported — bookmark in the Bilibili app or web", "お気に入りへの直接追加は非対応です。BilibiliアプリまたはWebで追加してください", "즐겨찾기 직접 추가는 지원되지 않습니다. Bilibili 앱이나 웹에서 저장하세요"]),
        ("该 B 站列表暂无可播纯音频", ["該 B 站清單暫無可播純音訊", "No playable audio-only streams in this Bilibili list", "このBilibiliリストに再生可能な音声がありません", "이 Bilibili 목록에 재생 가능한 오디오가 없습니다"]),
        ("场景声音电台", ["場景聲音電台", "Ambient & Mood Radio", "シーン別音声ラジオ", "테마 사운드 라디오"]),
        ("为你推荐的助眠与电台音频", ["為你推薦的助眠與電台音訊", "Recommended Sleep & Radio Audio", "おすすめのASMR・ラジオ音声", "추천 수면 및 라디오 오디오"]),
        ("输入关键词搜索 B 站音频，或直接粘贴 BV 号 / b23.tv / 收藏夹 / UP 主链接（Ctrl+F 聚焦，回车自动打开分 P 列表）。", [
            "輸入關鍵字搜尋 B 站音訊，或直接貼上 BV 號 / b23.tv / 收藏夾 / UP 主連結（Ctrl+F 聚焦，Enter 自動開啟分 P 清單）。",
            "Search Bilibili audio by keyword, or paste a BV / b23.tv / favorites / creator URL directly (Ctrl+F to focus, Enter to open).",
            "キーワード検索、または BV / b23.tv / お気に入り / 投稿者URLを直接貼り付けできます（Ctrl+F・Enterで開く）。",
            "키워드로 Bilibili 오디오를 검색하거나 BV / b23.tv / 즐겨찾기 / 크리에이터 링크를 붙여넣으세요 (Ctrl+F, Enter)."
        ]),
        ("在左侧搜索栏输入本地与 NAS 曲库中的歌曲、专辑、艺人或目录名称（Ctrl+F 快捷聚焦）。", [
            "在左側搜尋列輸入本地與 NAS 曲庫中的歌曲、專輯、藝人或目錄名稱（Ctrl+F 快速聚焦）。",
            "Type a song, album, artist, or folder name from your local & NAS library in the search box (Ctrl+F).",
            "左の検索欄にローカル＆NASの曲・アルバム・アーティスト・フォルダ名を入力してください（Ctrl+F）。",
            "왼쪽 검색창에서 로컬 및 NAS 보관함의 노래, 앨범, 아티스트 또는 폴더를 검색하세요 (Ctrl+F)."
        ]),

        // --- Sleep Timer ---
        ("定时关闭", ["定時關閉", "Sleep Timer", "スリープタイマー", "취침 타이머"]),
        ("未开启", ["未開啟", "Off", "オフ", "꺼짐"]),
        ("15分", ["15分", "15m", "15分", "15분"]),
        ("30分", ["30分", "30m", "30分", "30분"]),
        ("45分", ["45分", "45m", "45分", "45분"]),
        ("60分", ["60分", "60m", "60分", "60분"]),
        ("播完停", ["播完停", "End", "曲終了", "곡 끝"]),
        ("⏱ 播完停", ["⏱ 播完停", "⏱ End", "⏱ 曲終了", "⏱ 곡 끝"]),
        ("播完当前曲目后暂停", ["播完目前曲目後暫停", "Pause after current track", "この曲の終了後に一時停止", "현재 곡 종료 후 일시정지"]),
        ("已关闭定时关闭", ["已關閉定時關閉", "Sleep timer turned off", "スリープタイマーを解除しました", "취침 타이머가 해제되었습니다"]),
        ("定时关闭已设为：播完当前曲目后暂停", ["定時關閉已設為：播完目前曲目後暫停", "Sleep timer set: pause after current track", "スリープタイマー設定：現在の曲の終了後に停止", "취침 타이머 설정: 현재 곡 종료 후 일시정지"]),
        ("定时关闭已触发，已暂停播放", ["定時關閉已觸發，已暫停播放", "Sleep timer ended — playback paused", "スリープタイマー終了・再生を一時停止しました", "취침 타이머 종료 — 재생이 일시정지되었습니다"]),

        // --- System Tray & Close Window Prompt ---
        ("显示主窗口", ["顯示主視窗", "Show Main Window", "メインウィンドウを表示", "메인 창 표시"]),
        ("播放 / 暂停", ["播放 / 暫停", "Play / Pause", "再生 / 一時停止", "재생 / 일시정지"]),
        ("上一首", ["上一首", "Previous Track", "前の曲", "이전 곡"]),
        ("下一首", ["下一首", "Next Track", "次の曲", "다음 곡"]),
        ("退出 AM Light", ["結束 AM Light", "Quit AM Light", "AM Light を終了", "AM Light 종료"]),
        ("关闭 AM Light", ["關閉 AM Light", "Close AM Light", "AM Light を閉じる", "AM Light 닫기"]),
        ("您希望最小化到系统托盘继续在后台运行，还是直接退出程序？", [
            "您希望最小化到系統匣繼續在背景執行，還是直接結束程式？",
            "Would you like to minimize to the system tray and keep playing in the background, or quit completely?",
            "システムトレイに最小化してバックグラウンドで再生を続けますか、それともアプリを終了しますか？",
            "시스템 트레이로 최소화하여 백그라운드에서 계속 재생할까요, 아니면 프로그램을 종료할까요?"
        ]),
        ("记住我的选择（可在设置中修改）", [
            "記住我的選擇（可在設定中修改）",
            "Remember my choice (can be changed in Settings)",
            "この選択を記憶する（設定で変更可能）",
            "내 선택 기억 (설정에서 변경 가능)"
        ]),
        ("最小化到托盘", ["最小化到系統匣", "Minimize to Tray", "トレイに最小化", "트레이로 최소화"]),
        ("直接退出", ["直接結束", "Quit App", "今すぐ終了", "바로 종료"]),
        ("关闭窗口时", ["關閉視窗時", "When Closing Window", "ウィンドウを閉じるとき", "창을 닫을 때"]),
        ("每次询问", ["每次詢問", "Always Ask", "毎回確認", "매번 묻기"]),
        ("视觉渲染档位", ["視覺渲染檔位", "Visual Render Tier", "ビジュアル描画レベル", "시각 렌더링 등급"]),
        ("无损画质", ["無損畫質", "Lossless", "ロスレス画質", "무손실 화질"]),
        ("均衡优化", ["均衡最佳化", "Balanced", "バランス", "균형 최적화"]),
        ("极致省电", ["極致省電", "Power Saver", "最大省電力", "최대 절전"]),
        ("高：完整液态玻璃折射与色散采样，保留原始画质（不影响歌词）", [
            "高：完整液態玻璃折射與色散取樣，保留原始畫質（不影響歌詞）",
            "High: Full Liquid Glass refraction and dispersion with original fidelity (lyrics unaffected)",
            "高：液体ガラスの屈折・分散を完全維持（歌詞には影響しません）",
            "높음: 전체 리퀴드 글래스 굴절 및 분산 원본 화질 유지(가사 미영향)"
        ]),
        ("中：视觉接近无损，适度降低液态玻璃 GPU 占用（不影响歌词）", [
            "中：視覺接近無損，適度降低液態玻璃 GPU 佔用（不影響歌詞）",
            "Medium: Near-lossless Liquid Glass with reduced GPU load (lyrics unaffected)",
            "中：見た目をほぼ維持しつつ液体ガラスの GPU 負荷を軽減（歌詞には影響しません）",
            "중간: 거의 무손실 화질로 리퀴드 글래스 GPU 부하 절감(가사 미영향)"
        ]),
        ("低（默认）：轻量液态玻璃采样，更省电流畅（不影响歌词）", [
            "低（預設）：輕量液態玻璃取樣，更省電流暢（不影響歌詞）",
            "Low (Default): Lightweight Liquid Glass sampling for better battery and smoothness (lyrics unaffected)",
            "低（既定）：軽量液体ガラスサンプリングで省電力・滑らかに（歌詞には影響しません）",
            "낮음(기본): 경량 리퀴드 글래스 샘플링으로 절전 및 부드러운 동작(가사 미영향)"
        ]),
        // --- Split Lyrics Emphasis Effects (Tagged vs. Auto-Detected) ---
        ("歌词标注强调效果", [
            "歌詞標註強調效果",
            "Tagged Emphasis Effects",
            "タグ指定の強調演出",
            "가사 태그 강조 효과"
        ]),
        ("自动检测强调效果", [
            "自動偵測強調效果",
            "Auto-Detected Emphasis Effects",
            "自動検出の強調演出",
            "자동 감지 강조 효과"
        ]),
        ("发光", ["發光", "Glow", "発光", "발광"]),
        ("放大", ["放大", "Scale", "拡大", "확대"]),
        ("飘动", ["飄動", "Float", "浮遊", "부유"]),
        ("音乐源", ["音樂來源", "Sources", "ソース", "음악 소스"]),
        ("外观", ["外觀", "Appearance", "外観", "외관"]),
        ("性能", ["效能", "Performance", "パフォーマンス", "성능"]),
        ("歌词", ["歌詞", "Lyrics", "歌詞", "가사"]),
        ("关于", ["關於", "About", "情報", "정보"]),
        ("自定义设备", ["自訂裝置", "Custom Device", "カスタム機器", "사용자 지정 장치"]),
        ("标准材质", ["標準材質", "Standard", "標準マテリアル", "표준 재질"]),
        ("液态玻璃", ["液態玻璃", "Liquid Glass", "Liquid Glass", "리퀴드 글래스"]),
        ("自动强调", ["自動強調", "Auto Emphasis", "自動強調", "자동 강조"]),
        ("逐字同步", ["逐字同步", "Word Sync", "単語同期", "단어 동기화"]),
        ("动态封面", ["動態封面", "Motion Art", "モーションアート", "모션 아트워크"]),
        ("静态封面", ["靜態封面", "Static Art", "静止アート", "정적 아트워크"]),
        ("渲染：高", ["渲染：高", "Render: High", "描画：高", "렌더링: 높음"]),
        ("渲染：中", ["渲染：中", "Render: Medium", "描画：中", "렌더링: 중간"]),
        ("渲染：低", ["渲染：低", "Render: Low", "描画：低", "렌더링: 낮음"]),
        ("诊断与修复", [
            "診斷與修復",
            "Diagnostics & Repair",
            "診断と修復",
            "진단 및 복구"
        ]),
        ("高级显示与动效", [
            "進階顯示與動態",
            "Display & Motion",
            "表示とモーション",
            "디스플레이 및 모션"
        ]),
        ("排版与字体", [
            "排版與字體",
            "Typography & Font",
            "書体とレイアウト",
            "서체 및 레이아웃"
        ]),
        ("动效与刷新率", [
            "動態與更新率",
            "Motion & Refresh Rate",
            "モーションと更新頻度",
            "모션 및 주사율"
        ]),
        ("正常", ["正常", "Normal", "正常", "정상"]),
        ("发现异常", ["發現異常", "Issue Found", "異常を検出", "문제 발견"]),
        ("有播放异常", ["有播放異常", "Playback Issues", "再生エラーあり", "재생 오류 있음"]),
        ("检测中", ["偵測中", "Checking", "確認中", "확인 중"]),
        ("已减弱动效", ["已減弱動態", "Reduced Motion", "動きを減らす", "동작 줄이기"]),
        ("低透明", ["低透明", "Low Transparency", "透明度低減", "투명도 낮춤"]),
        // --- Apple Music Native Backend Setup Guide ---
        ("原装后端配置引导", [
            "原裝後端設定引導",
            "Native Backend Setup Guide",
            "ネイティブ構成ガイド",
            "네이티브 백엔드 설정 가이드"
        ]),
        ("配置已完成 · 查看教程", [
            "設定已完成 · 檢視教學",
            "Setup Complete · View Guide",
            "設定完了・ガイドを見る",
            "설정 완료 · 가이드 보기"
        ]),
        ("已完成 0/3 步 · 点击展开配置教程", [
            "已完成 0/3 步 · 點擊展開設定教學",
            "0/3 steps done · Click to view guide",
            "0/3 完了・クリックで手順を表示",
            "0/3단계 완료 · 클릭하여 가이드 펼치기"
        ]),
        ("已完成 1/3 步 · 点击展开配置教程", [
            "已完成 1/3 步 · 點擊展開設定教學",
            "1/3 steps done · Click to view guide",
            "1/3 完了・クリックで手順を表示",
            "1/3단계 완료 · 클릭하여 가이드 펼치기"
        ]),
        ("已完成 2/3 步 · 点击展开配置教程", [
            "已完成 2/3 步 · 點擊展開設定教學",
            "2/3 steps done · Click to view guide",
            "2/3 完了・クリックで手順を表示",
            "2/3단계 완료 · 클릭하여 가이드 펼치기"
        ]),
        ("打开商店", ["開啟商店", "Open Store", "ストアを開く", "스토어 열기"]),
        ("1. 安装并登录原装客户端", [
            "1. 安裝並登入原裝用戶端",
            "1. Install & Sign In to Official App",
            "1. 公式アプリをインストールしてサインイン",
            "1. 공식 앱 설치 및 로그인"
        ]),
        ("从 Microsoft Store 安装 Apple Music（推荐 >= 1.1792），登录已订阅账号并任选曲目播放 1 秒激活本机权限。", [
            "從 Microsoft Store 安裝 Apple Music（推薦 >= 1.1792），登入已訂閱帳號並任選曲目播放 1 秒啟用本機權限。",
            "Install Apple Music (>= 1.1792 recommended) from Microsoft Store, sign in with your subscribed account, and play any song for 1 second to activate local entitlement.",
            "Microsoft Store から Apple Music（1.1792 以上推奨）をインストールし、契約済みアカウントでサインイン後、任意の曲を1秒再生してローカル権限を有効化します。",
            "Microsoft Store에서 Apple Music(1.1792 이상 권장)을 설치하고 구독 계정으로 로그인한 뒤, 아무 곡이나 1초간 재생해 로컬 권한을 활성화하세요."
        ]),
        ("2. 同步原装端账号与地区", [
            "2. 同步原裝端帳號與地區",
            "2. Sync Official Account & Region",
            "2. 公式クライアントのアカウントと地域を同期",
            "2. 공식 앱 계정 및 지역 동기화"
        ]),
        ("点击右侧「同步原装端」自动读取订阅状态与内容地区。", [
            "點擊右側「同步原裝端」自動讀取訂閱狀態與內容地區。",
            "Click \"Sync Client\" on the right to detect your subscription status and storefront region automatically.",
            "右側の「公式端同期」をクリックすると、サブスクリプション状態と地域を自動取得します。",
            "오른쪽 '클라이언트 동기화'를 클릭해 구독 상태와 콘텐츠 지역을 자동으로 불러오세요."
        ]),
        ("3. 配置个人资料库 Token", [
            "3. 設定個人資料庫 Token",
            "3. Configure Personal Library Token",
            "3. 個人ライブラリ用 Token を設定",
            "3. 개인 보관함 Token 설정"
        ]),
        ("点击「打开网页端」登录 music.apple.com，按 F12 → Application → Cookies 复制 media-user-token 并点「粘贴保存」。", [
            "點擊「開啟網頁端」登入 music.apple.com，按 F12 → Application → Cookies 複製 media-user-token 並點「貼上儲存」。",
            "Click \"Open Web\" to sign in at music.apple.com, press F12 → Application → Cookies, copy media-user-token, then click \"Paste & Save\".",
            "「Webを開く」から music.apple.com にサインインし、F12 → Application → Cookies で media-user-token をコピーして「貼付して保存」を押します。",
            "'웹 열기'로 music.apple.com에 로그인한 뒤 F12 → Application → Cookies에서 media-user-token을 복사해 '붙여넣기 저장'을 누르세요."
        ]),
        ("4. 播放异常 / 点歌秒切修复", [
            "4. 播放異常 / 點歌秒切修復",
            "4. Fix Playback / Instant-Skip Issues",
            "4. 無音・即スキップ異常の修復",
            "4. 재생 오류 / 즉시 건너뛰기 복구"
        ]),
        ("若出现无声或秒切，点击「重新检测」或下方「一键修复」处理 Anisette / DRM 权限。", [
            "若出現無聲或秒切，點擊「重新檢測」或下方「一鍵修復」處理 Anisette / DRM 權限。",
            "If tracks stay silent or skip immediately, click \"Re-check\" or \"One-Click Fix\" below to repair Anisette / DRM permissions.",
            "無音や即スキップが発生する場合は、「再診断」または下の「ワンクリック修復」で Anisette / DRM 権限を修復してください。",
            "무음이거나 곡이 즉시 넘어가면 '다시 검사' 또는 아래 '원클릭 복구'로 Anisette / DRM 권한을 복구하세요."
        ]),
        ("仅启用像素等效优化，保留完整液态玻璃与高精度极光", [
            "僅啟用像素等效最佳化，保留完整液態玻璃與高精度極光",
            "Pixel-identical optimizations only; full Liquid Glass and high-precision aurora",
            "ピクセル等価の最適化のみ。液体ガラスと高精度オーロラを完全に維持",
            "픽셀 동일 최적화만 적용, 리퀴드 글래스와 고정밀 오로라 완전 유지"
        ]),
        ("推荐：视觉近乎无损，显著降低 GPU 占用", [
            "推薦：視覺近乎無損，顯著降低 GPU 佔用",
            "Recommended: near-lossless visuals with much lower GPU usage",
            "推奨：見た目はほぼ無損のまま GPU 使用率を大幅に削減",
            "권장: 거의 무손실 화질로 GPU 사용량을 크게 절감"
        ]),
        ("5-tap 玻璃、128px 极光与 0.5x 发光，适合核显与笔记本", [
            "5-tap 玻璃、128px 極光與 0.5x 發光，適合內顯與筆電",
            "5-tap glass, 128px aurora and 0.5x glow; for iGPUs and laptops",
            "5-tap ガラス、128px オーロラ、0.5x グロー。内蔵 GPU やノート PC 向け",
            "5-tap 글래스, 128px 오로라, 0.5x 글로우. 내장 GPU 및 노트북에 적합"
        ]),
        ("AM Light 已最小化到系统托盘", [
            "AM Light 已最小化到系統匣",
            "AM Light minimized to system tray",
            "AM Light はシステムトレイに最小化されました",
            "AM Light가 시스템 트레이로 최소화되었습니다"
        ]),
        ("点击右下角托盘图标（如未直接显示可在 ^ 折叠区查看）可随时恢复主窗口", [
            "點擊右下角系統匣圖示（如未直接顯示可在 ^ 摺疊區查看）可隨時還原主視窗",
            "Click the tray icon at the bottom-right (or expand ^ overflow) anytime to restore the main window",
            "右下のトレイアイコン（隠れている場合は ^ 領域内）をクリックしていつでも復元できます",
            "오른쪽 아래 트레이 아이콘(숨겨진 경우 ^ 영역 확인)을 클릭해 언제든 복원할 수 있습니다"
        ]),
        ("系统托盘图标注册失败，已改为最小化到任务栏", [
            "系統匣圖示註冊失敗，已改為最小化到工作列",
            "Failed to register system tray icon; minimized to taskbar instead",
            "トレイアイコンの登録に失敗したため、タスクバーに最小化しました",
            "시스템 트레이 아이콘 등록에 실패하여 작업 표시줄로 최소화했습니다"
        ]),

        // --- Output Device Popover & Follow System Default ---
        ("跟随系统默认", ["跟隨系統預設", "Follow System Default", "システム既定に従う", "시스템 기본값 따르기"]),
        ("自动跟随 Windows 默认输出", [
            "自動跟隨 Windows 預設輸出",
            "Automatically follows Windows default output",
            "Windows の既定出力に自動追従",
            "Windows 기본 출력 장치에 자동 연동"
        ]),
        ("系统默认", ["系統預設", "Default", "既定", "기본값"]),
        ("选择音频输出设备", ["選擇音訊輸出裝置", "Select Audio Output Device", "オーディオ出力デバイスを選択", "오디오 출력 장치 선택"]),
        ("未检测到可用输出设备", ["未偵測到可用輸出裝置", "No output devices found", "利用可能な出力デバイスが見つかりません", "사용 가능한 출력 장치를 찾을 수 없습니다"]),
        ("音频输出已设为：跟随系统默认", [
            "音訊輸出已設為：跟隨系統預設",
            "Audio output set to Follow System Default",
            "オーディオ出力をシステム既定に設定しました",
            "오디오 출력을 시스템 기본값으로 설정했습니다"
        ]),
        ("音频输出设备切换失败，请检查输出设备设置", [
            "音訊輸出裝置切換失敗，請檢查輸出裝置設定",
            "Failed to switch audio output device. Please check your output device settings.",
            "オーディオ出力デバイスの切替に失敗しました。出力デバイス設定を確認してください",
            "오디오 출력 장치 전환에 실패했습니다. 출력 장치 설정을 확인해 주세요"
        ]),
        ("当前系统未安装 OGG/Vorbis 解码器（可在 Microsoft Store 安装「Web 媒体扩展」），无法播放此 .ogg 文件", [
            "目前系統未安裝 OGG/Vorbis 解碼器（可在 Microsoft Store 安裝「Web 媒體延伸模組」），無法播放此 .ogg 檔案",
            "OGG/Vorbis decoder is not installed on this system (install \"Web Media Extensions\" from Microsoft Store) - unable to play this .ogg file",
            "このシステムには OGG/Vorbis デコーダーがインストールされていません（Microsoft Store で「Web メディア拡張機能」をインストールしてください）。この .ogg ファイルを再生できません",
            "이 시스템에 OGG/Vorbis 디코더가 설치되어 있지 않아 이 .ogg 파일을 재생할 수 없습니다 (Microsoft Store에서 '웹 미디어 확장'을 설치하세요)"
        ]),

        // --- NetEase Heartbeat Mode & Infinite Personal FM ---
        ("心动模式", ["心動模式", "Heartbeat Mode", "ハートビートモード", "하트비트 모드"]),
        ("正在开启网易云心动模式...", [
            "正在開啟網易雲心動模式...",
            "Starting NetEase Heartbeat Mode...",
            "NetEase ハートビートモードを開始中...",
            "NetEase 하트비트 모드 시작 중..."
        ]),
        ("请先在「设置 -> 网易云音乐」登录账号后再开启心动模式", [
            "請先在「設定 -> 網易雲音樂」登入帳號後再開啟心動模式",
            "Sign in to NetEase Cloud Music in Settings first to start Heartbeat Mode",
            "ハートビートモードを使うには設定で NetEase にログインしてください",
            "하트비트 모드를 사용하려면 설정에서 NetEase 계정에 먼저 로그인하세요"
        ]),
        ("未找到「我喜欢的音乐」歌单，请先登录网易云账号", [
            "未找到「我喜歡的音樂」歌單，請先登入網易雲帳號",
            "Could not find your Liked Music playlist — please sign in to NetEase first",
            "「お気に入りの曲」プレイリストが見つかりません。NetEase にログインしてください",
            "「좋아하는 음악」 플레이리스트를 찾을 수 없습니다. NetEase에 로그인해 주세요"
        ]),
        ("「我喜欢的音乐」暂无歌曲，请先收藏歌曲后再开启心动模式", [
            "「我喜歡的音樂」暫無歌曲，請先收藏歌曲後再開啟心動模式",
            "Your Liked Music playlist is empty — like some songs before starting Heartbeat Mode",
            "「お気に入りの曲」に曲がありません。曲をお気に入りに追加してください",
            "「좋아하는 음악」에 곡이 없습니다. 먼저 곡을 좋아요 표시해 주세요"
        ]),
        ("正在加载网易云私人 FM...", [
            "正在載入網易雲私人 FM...",
            "Loading NetEase Personal FM...",
            "NetEase パーソナルFMを読み込み中...",
            "NetEase 개인 FM 불러오는 중..."
        ]),
        ("私人 FM 已自动补充新曲", [
            "私人 FM 已自動補充新曲",
            "Personal FM auto-refilled new tracks",
            "パーソナルFMに新しい曲を自動追加しました",
            "개인 FM에 새 곡을 자동 추가했습니다"
        ]),

        // --- Spotify (Experimental) & Experimental Library Upload / Virtual Playlist ---
        ("Spotify (实验性)", [
            "Spotify (實驗性)",
            "Spotify (Beta)",
            "Spotify (実験的)",
            "Spotify (실험적)"
        ]),
        ("实验性功能：通过内置 Edge 网页引擎（Widevine）与 Spotify Web API 播放与控制曲库，目前处于测试阶段，可能存在较多 Bug", [
            "實驗性功能：透過內建 Edge 網頁引擎（Widevine）與 Spotify Web API 播放與控制曲庫，目前處於測試階段，可能存在較多 Bug",
            "Experimental: plays & controls Spotify via embedded Edge (Widevine) and Web API — beta feature, bugs expected",
            "実験的機能：内蔵 Edge（Widevine）と Spotify Web API で再生・操作（テスト段階のため不具合が生じる場合があります）",
            "실험적 기능: 내장 Edge(Widevine) 및 Spotify Web API로 재생 및 제어 (테스트 단계로 버그가 있을 수 있습니다)"
        ]),
        ("搜索 Spotify 歌曲、专辑、艺人，或粘贴 Spotify 链接", [
            "搜尋 Spotify 歌曲、專輯、藝人，或貼上 Spotify 連結",
            "Search Spotify tracks, albums, artists, or paste a Spotify link",
            "Spotify の曲・アルバム・アーティストを検索、またはリンクを貼付",
            "Spotify 노래, 앨범, 아티스트 검색 또는 Spotify 링크 붙여넣기"
        ]),
        ("Spotify (实验性) · 主页", [
            "Spotify (實驗性) · 首頁",
            "Spotify (Beta) · Home",
            "Spotify (実験的) · ホーム",
            "Spotify (실험적) · 홈"
        ]),
        ("Spotify · 发现与新发行", [
            "Spotify · 探索與新發行",
            "Spotify · Discover & New Releases",
            "Spotify · 見つける＆新着",
            "Spotify · 둘러보기 및 신곡"
        ]),
        ("Spotify · 随心听", [
            "Spotify · 隨心聽",
            "Spotify · Radio Mix",
            "Spotify · ラジオミックス",
            "Spotify · 라디오 믹스"
        ]),
        ("随心听", ["隨心聽", "Radio Mix", "ラジオミックス", "라디오 믹스"]),
        ("为你推荐", ["為你推薦", "Made For You", "あなたへのおすすめ", "맞춤 추천"]),
        ("Spotify · 已点赞的歌曲", [
            "Spotify · 已按讚的歌曲",
            "Spotify · Liked Songs",
            "Spotify · お気に入りの曲",
            "Spotify · 좋아요 표시한 곡"
        ]),
        ("Spotify 网页播放引擎 (实验性)", [
            "Spotify 網頁播放引擎 (實驗性)",
            "Spotify Web Player Engine (Experimental)",
            "Spotify Web 再生エンジン (実験的)",
            "Spotify 웹 재생 엔진 (실험적)"
        ]),
        ("实验性 / 测试功能：基于内置 Edge 网页引擎与 Spotify Web API，当前可能存在登录失效、限流或播控异常，欢迎反馈", [
            "實驗性 / 測試功能：基於內建 Edge 網頁引擎與 Spotify Web API，目前可能存在登入失效、限流或播控異常，歡迎回饋",
            "Experimental / Beta: powered by embedded Edge & Spotify Web API. Sign-in expiry, rate limits, or playback issues may occur — feedback welcome.",
            "実験的 / ベータ機能：内蔵 Edge と Spotify Web API を使用。認証切れ・レート制限・再生不具合が発生する場合があります。",
            "실험적 / 베타 기능: 내장 Edge 및 Spotify Web API 기반. 로그인 만료, 속도 제한 또는 재생 오류가 발생할 수 있습니다."
        ]),
        ("实验性 / 测试功能：当前可能存在登录失效、限流或播控异常，欢迎反馈", [
            "實驗性 / 測試功能：目前可能存在登入失效、限流或播控異常，歡迎回饋",
            "Experimental / Beta: sign-in expiry, rate limits, or playback issues may occur — feedback welcome",
            "実験的 / ベータ機能：認証切れ・レート制限・再生不具合が発生する場合があります",
            "실험적 / 베타 기능: 로그인 만료, 속도 제한 또는 재생 오류가 발생할 수 있습니다"
        ]),
        ("连接 Spotify 账号 (实验性)", [
            "連結 Spotify 帳號 (實驗性)",
            "Connect Spotify Account (Experimental)",
            "Spotify アカウントに接続 (実験的)",
            "Spotify 계정 연결 (실험적)"
        ]),
        ("点击下方按钮打开内置 Edge Spotify 网页窗口并登录，登录后自动捕获令牌并同步你的歌单、收藏歌曲与完整曲库播放。", [
            "點擊下方按鈕開啟內建 Edge Spotify 網頁視窗並登入，登入後自動擷取權杖並同步你的歌單、收藏歌曲與完整曲庫播放。",
            "Open the embedded Edge Spotify window to sign in; your token, playlists, liked songs, and full playback will sync automatically.",
            "下のボタンから内蔵 Edge の Spotify ウィンドウでログインすると、トークン・プレイリスト・お気に入り曲・再生が自動同期されます。",
            "아래 버튼으로 내장 Edge Spotify 창을 열어 로그인하면 토큰, 플레이리스트, 좋아요 곡 및 전체 재생이 자동 동기화됩니다."
        ]),
        ("打开 Spotify 登录窗口", [
            "開啟 Spotify 登入視窗",
            "Open Spotify Login",
            "Spotify ログインを開く",
            "Spotify 로그인 창 열기"
        ]),
        ("同步网页令牌", ["同步網頁權杖", "Sync Web Token", "Webトークン同期", "웹 토큰 동기화"]),
        ("粘贴令牌", ["貼上權杖", "Paste Token", "トークン貼付", "토큰 붙여넣기"]),
        ("验证账号", ["驗證帳號", "Verify Account", "アカウント確認", "계정 확인"]),
        ("关闭网页引擎", ["關閉網頁引擎", "Stop Web Engine", "Webエンジン停止", "웹 엔진 종료"]),
        ("运行中", ["執行中", "Running", "稼働中", "실행 중"]),
        ("未登录", ["未登入", "Signed Out", "未ログイン", "로그인 안 됨"]),
        ("令牌已同步", ["權杖已同步", "Token Synced", "トークン同期済", "토큰 동기화됨"]),
        ("未获取令牌", ["未取得權杖", "No Token", "トークン未取得", "토큰 없음"]),
        ("Spotify 网页引擎运行中", [
            "Spotify 網頁引擎執行中",
            "Spotify Web engine running",
            "Spotify Web エンジン稼働中",
            "Spotify 웹 엔진 실행 중"
        ]),
        ("Spotify 网页引擎未启动（点击下方「打开 Spotify 登录窗口」一键启动）", [
            "Spotify 網頁引擎未啟動（點擊下方「開啟 Spotify 登入視窗」一鍵啟動）",
            "Spotify Web engine stopped (click Open Spotify Login below to launch)",
            "Spotify Web エンジン停止中（下の「Spotify ログインを開く」から起動）",
            "Spotify 웹 엔진 중지됨 (아래 'Spotify 로그인 창 열기'를 눌러 실행)"
        ]),
        ("使用独立 Edge 配置文件运行 open.spotify.com（支持 Widevine 完整曲库播放），登录后自动捕获令牌并同步进度。", [
            "使用獨立 Edge 設定檔執行 open.spotify.com（支援 Widevine 完整曲庫播放），登入後自動擷取權杖並同步進度。",
            "Runs open.spotify.com in an isolated Edge profile with Widevine full playback; auto-captures Bearer tokens and syncs progress locally.",
            "独立 Edge プロファイルで open.spotify.com を実行（Widevine全曲対応）。ログイン後にトークンと再生位置を自動同期します。",
            "독립 Edge 프로필에서 open.spotify.com을 실행(Widevine 전체 재생 지원)하며 로그인 후 토큰과 재생 상태를 자동 동기화합니다."
        ]),
        ("输入关键词搜索 Spotify 歌曲、专辑、艺人，或直接粘贴 open.spotify.com / spotify: 链接（回车直达详情页）。", [
            "輸入關鍵字搜尋 Spotify 歌曲、專輯、藝人，或直接貼上 open.spotify.com / spotify: 連結（Enter 直達詳情頁）。",
            "Search Spotify songs, albums, or artists — or paste an open.spotify.com / spotify: link and press Enter to open directly.",
            "Spotify の曲・アルバム・アーティストを検索、または open.spotify.com / spotify: リンクを貼付して Enter で直接表示。",
            "Spotify 노래, 앨범, 아티스트를 검색하거나 open.spotify.com / spotify: 링크를 붙여넣고 Enter를 누르세요."
        ]),
        ("已保存 Spotify 令牌，点击「验证账号」同步状态", [
            "已儲存 Spotify 權杖，點擊「驗證帳號」同步狀態",
            "Spotify token saved — click Verify Account to sync",
            "Spotify トークン保存済。「アカウント確認」で同期できます",
            "Spotify 토큰 저장됨 — '계정 확인'을 눌러 동기화하세요"
        ]),
        ("已保存 Spotify 令牌，正在验证账号并同步曲库...", [
            "已儲存 Spotify 權杖，正在驗證帳號並同步曲庫...",
            "Spotify token saved — verifying account and syncing library...",
            "Spotify トークンを保存しました。アカウント確認と同期中...",
            "Spotify 토큰 저장됨 — 계정 확인 및 보관함 동기화 중..."
        ]),
        ("正在打开 Spotify 网页登录窗口（请在弹出的 Edge 窗口完成登录）...", [
            "正在開啟 Spotify 網頁登入視窗（請在彈出的 Edge 視窗完成登入）...",
            "Opening Spotify login window (please sign in inside the Edge window)...",
            "Spotify ログインウィンドウを起動中（Edge 画面でログインしてください）...",
            "Spotify 로그인 창을 여는 중 (Edge 창에서 로그인해 주세요)..."
        ]),
        ("已打开 Spotify 网页窗口，登录后令牌将自动同步（也可点击「同步网页令牌」）", [
            "已開啟 Spotify 網頁視窗，登入後權杖將自動同步（也可點擊「同步網頁權杖」）",
            "Spotify window opened — your token will sync automatically after login (or click Sync Web Token)",
            "Spotify ウィンドウを開きました。ログイン後にトークンが自動同期されます",
            "Spotify 창이 열렸습니다. 로그인 후 토큰이 자동 동기화됩니다"
        ]),
        ("已显示 Spotify 网页窗口", [
            "已顯示 Spotify 網頁視窗",
            "Spotify web window shown",
            "Spotify Web ウィンドウを表示しました",
            "Spotify 웹 창을 표시했습니다"
        ]),
        ("已隐藏 Spotify 网页窗口（继续后台播放）", [
            "已隱藏 Spotify 網頁視窗（繼續背景播放）",
            "Spotify web window hidden (continues playing in background)",
            "Spotify Web ウィンドウを非表示にしました（バックグラウンド再生継続）",
            "Spotify 웹 창을 숨겼습니다 (백그라운드 재생 계속)"
        ]),
        ("已关闭 Spotify 网页引擎进程", [
            "已關閉 Spotify 網頁引擎處理程序",
            "Spotify web engine stopped",
            "Spotify Web エンジンを終了しました",
            "Spotify 웹 엔진이 종료되었습니다"
        ]),
        ("多源上传资料库 (实验性)", [
            "多源上傳資料庫 (實驗性)",
            "Multi-Source Library Upload (Beta)",
            "マルチソースライブラリ追加 (実験的)",
            "멀티소스 보관함 업로드 (실험적)"
        ]),
        ("未命中自动下载 · NCM解密 · FLAC转ALAC · 写入资料库目录（测试阶段）", [
            "未命中自動下載 · NCM解密 · FLAC轉ALAC · 寫入資料庫目錄（測試階段）",
            "Auto-download · NCM decrypt · FLAC→ALAC · Stage to Library (Beta)",
            "未一致曲取得 · NCM復号 · FLAC→ALAC · ライブラリ出力（ベータ）",
            "미일치 곡 다운로드 · NCM 복호화 · FLAC→ALAC · 보관함 추가 (베타)"
        ]),
        ("上传本地音频 (实验性)", [
            "上傳本地音訊 (實驗性)",
            "Upload Audio (Beta)",
            "ローカル追加 (実験的)",
            "로컬 업로드 (실험적)"
        ]),
        ("Apple Music 资料库同步状态 (实验性)", [
            "Apple Music 資料庫同步狀態 (實驗性)",
            "Apple Music Library Sync Status (Beta)",
            "Apple Music ライブラリ同期状態 (実験的)",
            "Apple Music 보관함 동기화 상태 (실험적)"
        ]),
        ("本地虚拟歌单 (实验性) · 未登录云端", [
            "本機虛擬歌單 (實驗性) · 未登入雲端",
            "Local Virtual Playlist (Beta · Offline)",
            "ローカル仮想プレイリスト (実験的・未ログイン)",
            "로컬 가상 플레이리스트 (실험적 · 오프라인)"
        ]),
        // --- Idle Playback Guards, Timeouts, Lock Faults & Crash/Hang Startup Banners ---
        ("当前没有正在播放的歌曲", [
            "目前沒有正在播放的歌曲",
            "No song is currently playing",
            "現在再生中の曲はありません",
            "현재 재생 중인 곡이 없습니다"
        ]),
        ("已到达播放队列末尾", [
            "已到達播放佇列末尾",
            "Reached the end of the playback queue",
            "再生キューの末尾に達しました",
            "재생 대기열의 끝에 도달했습니다"
        ]),
        ("已在队列第一首", [
            "已在佇列第一首",
            "Already at the first track in the queue",
            "すでに再生キューの先頭の曲です",
            "이미 대기열의 첫 번째 곡입니다"
        ]),
        ("请先选择一首歌曲开始播放", [
            "請先選擇一首歌曲開始播放",
            "Select a song first to start playback",
            "先に再生する曲を選択してください",
            "먼저 재생할 곡을 선택해 주세요"
        ]),
        ("播放控制超时，已自动恢复界面，请在设置查看日志", [
            "播放控制逾時，已自動恢復介面，請在設定檢視日誌",
            "Playback control timed out; UI recovered automatically. Check logs in Settings.",
            "再生操作がタイムアウトしたため UI を自動復帰しました。設定からログをご確認ください",
            "재생 제어 시간이 초과되어 UI를 자동 복구했습니다. 설정에서 로그를 확인해 주세요."
        ]),
        ("播放启动超时，已自动恢复界面，请在设置查看日志", [
            "播放啟動逾時，已自動恢復介面，請在設定檢視日誌",
            "Playback startup timed out; UI recovered automatically. Check logs in Settings.",
            "再生の開始がタイムアウトしたため UI を自動復帰しました。設定からログをご確認ください",
            "재생 시작 시간이 초과되어 UI를 자동 복구했습니다. 설정에서 로그를 확인해 주세요."
        ]),
        ("检测到上次运行出现异常卡死，已生成诊断日志，可在「设置 → 运行与崩溃日志」查看", [
            "偵測到上次執行出現異常卡死，已產生診斷日誌，可在「設定 → 執行與當機日誌」檢視",
            "Detected a UI freeze in the previous run. A diagnostic log is available in Settings -> Runtime & Crash Logs.",
            "前回の実行時に応答停止を検出しました。診断ログは「設定 → 実行・クラッシュログ」で確認できます",
            "이전 실행에서 응답 없음이 감지되었습니다. 진단 로그는 '설정 → 실행 및 충돌 로그'에서 확인할 수 있습니다."
        ]),
        ("检测到上次运行出现异常崩溃，已生成诊断日志，可在「设置 → 运行与崩溃日志」查看", [
            "偵測到上次執行出現異常當機，已產生診斷日誌，可在「設定 → 執行與當機日誌」檢視",
            "Detected a crash in the previous run. A diagnostic log is available in Settings -> Runtime & Crash Logs.",
            "前回の実行時に異常終了を検出しました。診断ログは「設定 → 実行・クラッシュログ」で確認できます",
            "이전 실행에서 비정상 종료가 감지되었습니다. 진단 로그는 '설정 → 실행 및 충돌 로그'에서 확인할 수 있습니다."
        ]),
        ("正在关闭 Spotify 网页引擎...", [
            "正在關閉 Spotify 網頁引擎...",
            "Shutting down Spotify Web engine...",
            "Spotify Web エンジンを終了しています...",
            "Spotify 웹 엔진을 종료하는 중..."
        ]),
        ("无法解析一起听房间曲目信息，请稍后重试", [
            "無法解析一起聽房間曲目資訊，請稍後重試",
            "Unable to resolve Listen Together room track info. Please try again later.",
            "一緒に聴くルームの曲情報を取得できませんでした。しばらくしてから再試行してください",
            "함께 듣기 방의 곡 정보를 불러올 수 없습니다. 잠시 후 다시 시도해 주세요."
        ]),
        ("访问本地/NAS 音频文件超时（请检查网络共享连接）", [
            "存取本機/NAS 音訊檔案逾時（請檢查網路共用連線）",
            "Timed out accessing local/NAS audio file (check network share connection)",
            "ローカル/NAS 音声ファイルへのアクセスがタイムアウトしました（ネットワーク共有接続をご確認ください）",
            "로컬/NAS 오디오 파일 접근 시간이 초과되었습니다 (네트워크 공유 연결을 확인해 주세요)"
        ]),
        ("音频流解码出错（MF_SOURCE_READERF_ERROR）", [
            "音訊串流解碼出錯（MF_SOURCE_READERF_ERROR）",
            "Audio stream decoding error (MF_SOURCE_READERF_ERROR)",
            "音声ストリームのデコードエラー（MF_SOURCE_READERF_ERROR）",
            "오디오 스트림 디코딩 오류 (MF_SOURCE_READERF_ERROR)"
        ]),
        ("Edge CDP 写入超时", [
            "Edge CDP 寫入逾時",
            "Edge CDP write timed out",
            "Edge CDP への書き込みがタイムアウトしました",
            "Edge CDP 쓰기 시간이 초과되었습니다"
        ]),
        ("无效的数值参数", [
            "無效的數值參數",
            "Invalid numeric parameter",
            "無効な数値パラメータです",
            "유효하지 않은 숫자 매개변수입니다"
        ]),
        // Phase 2B multi-platform overhaul UI strings
        ("B 站音频 · 音乐与电台", [
            "B 站音訊 · 音樂與電台",
            "Bilibili Audio · Music & Radio",
            "Bilibili 音声・音楽＆ラジオ",
            "Bilibili 오디오 · 음악 및 라디오"
        ]),
        ("提取 Bilibili 视频纯音频流播放（支持音乐、电台、助眠、弹幕字幕歌词、CDN 优选与无损 FLAC）", [
            "擷取 Bilibili 影片純音訊串流播放（支援音樂、電台、助眠、彈幕字幕歌詞、CDN 優選與無損 FLAC）",
            "Stream pure audio from Bilibili videos (music, radio, sleep, CC subtitle lyrics, CDN preference & lossless FLAC)",
            "Bilibili動画から音声ストリームのみを抽出再生（音楽・ラジオ・ASMR・字幕歌詞・CDN選択・ロスレスFLAC対応）",
            "Bilibili 동영상에서 순수 오디오 스트림만 추출 재생 (음악, 라디오, 수면, 자막 가사, CDN 선택 및 무손실 FLAC 지원)"
        ]),
        ("支持 Spotify 令牌 / sp_dc 登录、个人资料库、每日歌单与完整曲库流式播放", [
            "支援 Spotify 權杖 / sp_dc 登入、個人資料庫、每日歌單與完整曲庫串流播放",
            "Supports Spotify token / sp_dc login, personal library, daily mixes & full-catalog streaming",
            "Spotify トークン / sp_dc ログイン、マイライブラリ、デイリーミックス、フルカタログ再生に対応",
            "Spotify 토큰 / sp_dc 로그인, 개인 보관함, 데일리 믹스 및 전체 카탈로그 스트리밍 지원"
        ]),
        ("标准 128k AAC", [
            "標準 128k AAC",
            "Standard 128k AAC",
            "標準 128k AAC",
            "표준 128k AAC"
        ]),
        ("高音质 256k AAC", [
            "高音質 256k AAC",
            "High 256k AAC",
            "高音質 256k AAC",
            "고음질 256k AAC"
        ]),
        ("自动优选", [
            "自動優選",
            "Auto",
            "自動選択",
            "자동 선택"
        ]),
        ("阿里云 UPOS", [
            "阿里雲 UPOS",
            "Aliyun UPOS",
            "Aliyun UPOS",
            "Aliyun UPOS"
        ]),
        ("腾讯云 UPOS", [
            "騰訊雲 UPOS",
            "Tencent UPOS",
            "Tencent UPOS",
            "Tencent UPOS"
        ]),
        ("华为云 UPOS", [
            "華為雲 UPOS",
            "Huawei UPOS",
            "Huawei UPOS",
            "Huawei UPOS"
        ]),
        ("海外 Akamai", [
            "海外 Akamai",
            "Akamai CDN",
            "Akamai (海外)",
            "해외 Akamai"
        ]),
        ("Spotify · 主页", [
            "Spotify · 首頁",
            "Spotify · Home",
            "Spotify・ホーム",
            "Spotify · 홈"
        ]),
        ("Spotify · 设置", [
            "Spotify · 設定",
            "Spotify · Settings",
            "Spotify・設定",
            "Spotify · 설정"
        ]),
        ("连接 Spotify 账号", [
            "連接 Spotify 帳號",
            "Connect Spotify Account",
            "Spotify アカウントに接続",
            "Spotify 계정 연결"
        ]),
        ("点击下方按钮打开内置 Edge Spotify 网页窗口并登录，或粘贴授权令牌 / sp_dc Cookie，即可同步你的歌单、收藏歌曲、听歌记录与完整曲库播放。", [
            "點擊下方按鈕開啟內建 Edge Spotify 網頁視窗並登入，或貼上授權權杖 / sp_dc Cookie，即可同步你的歌單、收藏歌曲、聽歌紀錄與完整曲庫播放。",
            "Open the built-in Edge Spotify window to sign in, or paste a Bearer token / sp_dc cookie to sync playlists, liked songs, listening history, and full-catalog playback.",
            "下のボタンから内蔵 Edge Spotify ウィンドウでログインするか、トークン / sp_dc Cookie を貼り付けて、プレイリスト・お気に入り・再生履歴・フル再生を同期します。",
            "아래 버튼으로 내장 Edge Spotify 창에서 로그인하거나 토큰 / sp_dc 쿠키를 붙여넣어 플레이리스트, 좋아요 곡, 재생 기록 및 전체 카탈로그 재생을 동기화하세요."
        ]),
        ("Spotify 账号与音频引擎", [
            "Spotify 帳號與音訊引擎",
            "Spotify Account & Audio Engine",
            "Spotify アカウントとオーディオエンジン",
            "Spotify 계정 및 오디오 엔진"
        ]),
        ("使用独立 Edge 配置文件运行 open.spotify.com（支持 Widevine 完整曲库播放），支持令牌 / sp_dc 自动续期与进度同步。", [
            "使用獨立 Edge 設定檔執行 open.spotify.com（支援 Widevine 完整曲庫播放），支援權杖 / sp_dc 自動續期與進度同步。",
            "Runs open.spotify.com in an isolated Edge profile with Widevine full-track playback, automatic token / sp_dc refresh, and progress sync.",
            "独立した Edge プロファイルで open.spotify.com（Widevine フル再生対応）を実行し、トークン / sp_dc の自動更新と再生位置同期を行います。",
            "독립된 Edge 프로필에서 open.spotify.com(Widevine 전체 곡 재생 지원)을 실행하며 토큰 / sp_dc 자동 갱신과 재생 위치 동기화를 지원합니다."
        ]),
        ("粘贴令牌 / sp_dc", [
            "貼上權杖 / sp_dc",
            "Paste Token / sp_dc",
            "トークン / sp_dc を貼付",
            "토큰 / sp_dc 붙여넣기"
        ]),
        ("已保存 Spotify sp_dc 凭据，正在验证账号并同步曲库...", [
            "已儲存 Spotify sp_dc 憑證，正在驗證帳號並同步曲庫...",
            "Saved Spotify sp_dc credential, verifying account and syncing library...",
            "Spotify sp_dc 認証情報を保存しました。アカウント確認とライブラリ同期中...",
            "Spotify sp_dc 인증 정보를 저장했습니다. 계정 확인 및 보관함 동기화 중..."
        ]),
        ("已关闭 Spotify 音频引擎进程", [
            "已關閉 Spotify 音訊引擎處理程序",
            "Spotify audio engine process closed",
            "Spotify オーディオエンジンを終了しました",
            "Spotify 오디오 엔진 프로세스를 종료했습니다"
        ]),
        ("已退出 Spotify 账号", [
            "已登出 Spotify 帳號",
            "Signed out of Spotify account",
            "Spotify アカウントからログアウトしました",
            "Spotify 계정에서 로그아웃했습니다"
        ]),
        ("Spotify 暂不支持直接写入云端歌单，请在 Spotify 网页窗口中收藏", [
            "Spotify 暫不支援直接寫入雲端歌單，請在 Spotify 網頁視窗中收藏",
            "Direct cloud playlist writes are not yet supported on Spotify; save tracks in the Spotify web window",
            "Spotify のクラウドプレイリスト直接書き込みは現在未対応です。Spotify ウェブウィンドウから追加してください",
            "Spotify 클라우드 플레이리스트 직접 쓰기는 아직 지원되지 않습니다. Spotify 웹 창에서 저장해 주세요"
        ]),
        ("Spotify 音质", [
            "Spotify 音質",
            "Spotify Quality",
            "Spotify 音質",
            "Spotify 음질"
        ]),
        ("听歌记录上报 (Scrobble)", [
            "聽歌紀錄回報 (Scrobble)",
            "Playback Scrobbling",
            "再生履歴を送信 (Scrobble)",
            "재생 기록 전송 (Scrobble)"
        ]),
        ("已开启网易云听歌记录上报 (Scrobble)", [
            "已開啟網易雲聽歌紀錄回報 (Scrobble)",
            "NetEase playback scrobbling enabled",
            "NetEase 再生履歴送信 (Scrobble) を有効にしました",
            "NetEase 재생 기록 전송(Scrobble)을 켰습니다"
        ]),
        ("已关闭网易云听歌记录上报", [
            "已關閉網易雲聽歌紀錄回報",
            "NetEase playback scrobbling disabled",
            "NetEase 再生履歴送信を無効にしました",
            "NetEase 재생 기록 전송을 껐습니다"
        ]),
        ("CDN 节点优选", [
            "CDN 節點優選",
            "CDN Node Preference",
            "CDN ノード優先設定",
            "CDN 노드 우선 설정"
        ]),
        ("优先杜比音轨 (Dolby)", [
            "優先杜比音軌 (Dolby)",
            "Prefer Dolby Audio",
            "Dolby 音声を優先",
            "Dolby 오디오 우선"
        ]),
        ("已开启优先杜比音轨（需系统安装杜比解码器）", [
            "已開啟優先杜比音軌（需系統安裝杜比解碼器）",
            "Dolby audio preference enabled (requires system Dolby decoder)",
            "Dolby 音声優先を有効にしました（システムに Dolby デコーダーが必要です）",
            "Dolby 오디오 우선을 켰습니다 (시스템 Dolby 디코더 필요)"
        ]),
        ("已关闭优先杜比音轨（优先 FLAC / 192k AAC）", [
            "已關閉優先杜比音軌（優先 FLAC / 192k AAC）",
            "Dolby audio preference disabled (preferring FLAC / 192k AAC)",
            "Dolby 音声優先を無効にしました（FLAC / 192k AAC 優先）",
            "Dolby 오디오 우선을 껐습니다 (FLAC / 192k AAC 우선)"
        ]),
        ("优先杜比全景声音轨", [
            "優先杜比全景聲音軌",
            "Prefer Dolby Atmos Audio",
            "Dolby Atmos 音声を優先",
            "Dolby Atmos 오디오 우선"
        ]),
        ("已开启优先杜比全景声音轨（需系统安装杜比解码器）", [
            "已開啟優先杜比全景聲音軌（需系統安裝杜比解碼器）",
            "Dolby Atmos audio preference enabled (requires system Dolby decoder)",
            "Dolby Atmos 音声優先を有効にしました（システムに Dolby デコーダーが必要です）",
            "Dolby Atmos 오디오 우선을 켰습니다 (시스템 Dolby 디코더 필요)"
        ]),
        ("已关闭优先杜比全景声音轨（优先 FLAC / 192k AAC）", [
            "已關閉優先杜比全景聲音軌（優先 FLAC / 192k AAC）",
            "Dolby Atmos preference disabled (preferring FLAC / 192k AAC)",
            "Dolby Atmos 音声優先を無効にしました（FLAC / 192k AAC 優先）",
            "Dolby Atmos 오디오 우선을 껐습니다 (FLAC / 192k AAC 우선)"
        ]),
        ("同步观看历史至 B 站", [
            "同步觀看歷史至 B 站",
            "Sync Watch History to Bilibili",
            "再生履歴を Bilibili に同期",
            "Bilibili 시청 기록 동기화"
        ]),
        ("已开启 B 站观看历史同步上报", [
            "已開啟 B 站觀看歷史同步回報",
            "Bilibili watch history sync enabled",
            "Bilibili 再生履歴の同期を有効にしました",
            "Bilibili 시청 기록 동기화를 켰습니다"
        ]),
        ("已关闭 B 站观看历史同步上报", [
            "已關閉 B 站觀看歷史同步回報",
            "Bilibili watch history sync disabled",
            "Bilibili 再生履歴の同期を無効にしました",
            "Bilibili 시청 기록 동기화를 껐습니다"
        ]),
        ("听歌记录", [
            "聽歌紀錄",
            "Listening History",
            "再生履歴",
            "재생 기록"
        ]),
        ("最近添加与听歌记录", [
            "最近加入與聽歌紀錄",
            "Recently Added & History",
            "最近追加した項目と再生履歴",
            "최근 추가 및 재생 기록"
        ]),
        ("最近播放", [
            "最近播放",
            "Recently Played",
            "最近の再生",
            "최근 재생"
        ]),
        ("听歌排行 · 周榜", [
            "聽歌排行 · 週榜",
            "Top Tracks · Weekly",
            "再生ランキング・週間",
            "재생 순위 · 주간"
        ]),
        ("听歌排行 · 总榜", [
            "聽歌排行 · 總榜",
            "Top Tracks · All Time",
            "再生ランキング・累計",
            "재생 순위 · 전체"
        ]),
        ("最近歌单与专辑", [
            "最近歌單與專輯",
            "Recent Playlists & Albums",
            "最近のプレイリストとアルバム",
            "최근 플레이리스트 및 앨범"
        ]),
        ("清空本地记录", [
            "清除本機紀錄",
            "Clear Local History",
            "ローカル履歴を削除",
            "로컬 기록 지우기"
        ]),
        ("已清空当前音源的本地听歌记录", [
            "已清除目前音源的本機聽歌紀錄",
            "Cleared local listening history for current source",
            "現在の音源のローカル再生履歴を削除しました",
            "현재 음원의 로컬 재생 기록을 지웠습니다"
        ]),
        ("暂无听歌记录", [
            "暫無聽歌紀錄",
            "No Listening History Yet",
            "再生履歴はまだありません",
            "재생 기록이 아직 없습니다"
        ]),
        ("播放歌曲后会自动记录到这里，登录后也将同步云端听歌记录。", [
            "播放歌曲後會自動記錄到這裡，登入後也將同步雲端聽歌紀錄。",
            "Played tracks will appear here automatically, and cloud listening history will sync once signed in.",
            "再生した楽曲はここに自動記録され、ログインするとクラウド履歴も同期されます。",
            "재생한 곡이 여기에 자동으로 기록되며, 로그인하면 클라우드 재생 기록도 동기화됩니다."
        ]),
        ("暂无听歌排行数据", [
            "暫無聽歌排行資料",
            "No Top Tracks Data Yet",
            "再生ランキングデータがありません",
            "재생 순위 데이터가 없습니다"
        ]),
        ("请先登录账号，或播放更多歌曲以生成听歌排行。", [
            "請先登入帳號，或播放更多歌曲以產生聽歌排行。",
            "Sign in or play more tracks to populate your top tracks ranking.",
            "アカウントにログインするか、さらに楽曲を再生するとランキングが表示されます。",
            "계정에 로그인하거나 곡을 더 재생하면 재생 순위가 표시됩니다."
        ]),
        ("暂无最近歌单与专辑", [
            "暫無最近歌單與專輯",
            "No Recent Playlists or Albums",
            "最近のプレイリストやアルバムはありません",
            "최근 플레이리스트 또는 앨범이 없습니다"
        ]),
        ("收起 ▴", [
            "收起 ▴",
            "Collapse ▴",
            "折りたたむ ▴",
            "접기 ▴"
        ]),
        ("刚刚", [
            "剛剛",
            "Just now",
            "たった今",
            "방금 전"
        ]),
        // Phase 2C integrated multi-platform routes, actions, and lyrics labels
        ("Spotify 游客浏览模式 · 登录以同步个人歌单、每日推荐与完整曲库播放", [
            "Spotify 訪客瀏覽模式 · 登入以同步個人歌單、每日推薦與完整曲庫播放",
            "Spotify Guest Mode · Sign in to sync playlists, Daily Mixes, and full playback",
            "Spotify ゲスト閲覧モード・ログインしてプレイリストやデイリーミックスを同期",
            "Spotify 게스트 탐색 모드 · 로그인하여 플레이리스트, 데일리 믹스 및 전체 재생 동기화"
        ]),
        ("网易云 · 我喜欢的音乐", [
            "網易雲 · 我喜歡的音樂",
            "NetEase · Liked Songs",
            "NetEase・お気に入りの曲",
            "NetEase · 좋아요 표시한 곡"
        ]),
        ("QQ 音乐 · 我喜欢的音乐", [
            "QQ 音樂 · 我喜歡的音樂",
            "QQ Music · Liked Songs",
            "QQ 音楽・お気に入りの曲",
            "QQ 뮤직 · 좋아요 표시한 곡"
        ]),
        ("稍后再看", [
            "稍後再看",
            "Watch Later",
            "後で見る",
            "나중에 볼 동영상"
        ]),
        ("B 站稍后再看列表", [
            "B 站稍後再看清單",
            "Bilibili Watch Later queue",
            "Bilibili 後で見るリスト",
            "Bilibili 나중에 볼 목록"
        ]),
        ("观看历史", [
            "觀看歷史",
            "Watch History",
            "再生履歴",
            "시청 기록"
        ]),
        ("B 站云端历史记录", [
            "B 站雲端歷史紀錄",
            "Bilibili cloud watch history",
            "Bilibili クラウド視聴履歴",
            "Bilibili 클라우드 시청 기록"
        ]),
        ("关注 UP 主动态", [
            "關注 UP 主動態",
            "Followed Uploaders Feed",
            "フォロー中投稿者の最新動画",
            "팔로우 업로더 새 소식"
        ]),
        ("已关注 UP 主最新投稿", [
            "已關注 UP 主最新投稿",
            "Latest uploads from followed creators",
            "フォロー中の投稿者の最新投稿",
            "팔로우한 업로더의 최신 업로드"
        ]),
        ("历史日推", [
            "歷史日推",
            "Past Daily Mixes",
            "過去の日替わり推薦",
            "이전 일일 추천"
        ]),
        ("回顾往期每日推荐歌单", [
            "回顧往期每日推薦歌單",
            "Revisit previous daily recommendations",
            "過去の日替わりおすすめを振り返る",
            "이전 일일 추천 플레이리스트 다시 보기"
        ]),
        ("近 7 天最常播放曲目", [
            "近 7 天最常播放曲目",
            "Most played tracks in the last 7 days",
            "過去7日間で最も再生された曲",
            "최근 7일간 가장 많이 재생한 곡"
        ]),
        ("每日 30 首", [
            "每日 30 首",
            "Daily 30",
            "デイリー30曲",
            "데일리 30곡"
        ]),
        ("QQ 音乐每日个性推荐", [
            "QQ 音樂每日個性推薦",
            "QQ Music daily personalized picks",
            "QQ 音楽デイリーパーソナライズ推薦",
            "QQ 뮤직 일일 맞춤 추천"
        ]),
        ("猜你喜欢雷达", [
            "猜你喜歡雷達",
            "Discovery Radar",
            "おすすめレーダー",
            "취향 저격 레이더"
        ]),
        ("个性算法随心听", [
            "個性演算法隨心聽",
            "Personalized radio radar",
            "パーソナライズラジオ",
            "맞춤 알고리즘 라디오"
        ]),
        ("投稿合集与系列", [
            "投稿合集與系列",
            "Collections & Series",
            "コレクション＆シリーズ",
            "컬렉션 및 시리즈"
        ]),
        ("相关内容", [
            "相關內容",
            "Related",
            "関連コンテンツ",
            "관련 콘텐츠"
        ]),
        ("Spotify 歌单", [
            "Spotify 歌單",
            "Spotify Playlist",
            "Spotify プレイリスト",
            "Spotify 플레이리스트"
        ]),
        ("B 站字幕歌词", [
            "B 站字幕歌詞",
            "Bilibili CC Subtitles",
            "Bilibili 字幕歌詞",
            "Bilibili 자막 가사"
        ]),
        ("Spotify 同步歌词", [
            "Spotify 同步歌詞",
            "Spotify Synced Lyrics",
            "Spotify 同期歌詞",
            "Spotify 싱크 가사"
        ]),
        ("Spotify 逐词歌词", [
            "Spotify 逐詞歌詞",
            "Spotify Word Lyrics",
            "Spotify 単語同期歌詞",
            "Spotify 단어별 가사"
        ]),
        ("请先在设置中粘贴 QQ 音乐 Cookie 后再收藏至歌单", [
            "請先在設定中貼上 QQ 音樂 Cookie 後再收藏至歌單",
            "Sign in with QQ Music cookie in Settings before saving to playlists",
            "プレイリストに追加する前に設定で QQ 音楽 Cookie を入力してください",
            "플레이리스트에 추가하려면 설정에서 QQ 뮤직 쿠키를 먼저 입력해 주세요"
        ]),
        ("请先在设置中登录 B 站账号后再收藏音频", [
            "請先在設定中登入 B 站帳號後再收藏音訊",
            "Sign in to Bilibili in Settings before adding to favorites",
            "お気に入りに追加する前に設定で Bilibili アカウントにログインしてください",
            "즐겨찾기에 추가하려면 설정에서 Bilibili 계정에 먼저 로그인해 주세요"
        ]),
        ("请先登录 Spotify 账号后再收藏至歌单", [
            "請先登入 Spotify 帳號後再收藏至歌單",
            "Sign in to Spotify before saving to playlists",
            "プレイリストに追加する前に Spotify にログインしてください",
            "플레이리스트에 추가하려면 Spotify 계정에 먼저 로그인해 주세요"
        ]),
        // Backend descriptions, history empty states, quality/card badges & Spotify audio engine labels
        ("仅提取纯音频流播放（不下载视频画面），支持音乐区推荐、ASMR/播客、观看历史同步、多 P 合集与无损 FLAC", [
            "僅擷取純音訊串流播放（不下載影片畫面），支援音樂區推薦、ASMR/Podcast、觀看歷史同步、多 P 合集與無損 FLAC",
            "Audio-only DASH streaming without video — music picks, ASMR/podcasts, watch history sync, multi-part series & lossless FLAC",
            "映像なしで音声ストリームのみ再生（音楽おすすめ・ASMR/ポッドキャスト・視聴履歴同期・複数パート・ロスレスFLAC対応）",
            "영상 없이 순수 오디오 스트림만 재생 (음악 추천, ASMR/팟캐스트, 시청 기록 동기화, 멀티파트 및 무손실 FLAC 지원)"
        ]),
        ("纯 Rust Pathfinder/spclient 曲库与轻量 Widevine 音频引擎，支持主页推荐、最近播放、歌词同步与完整播放控制", [
            "純 Rust Pathfinder/spclient 曲庫與輕量 Widevine 音訊引擎，支援首頁推薦、最近播放、歌詞同步與完整播放控制",
            "Pure-Rust Pathfinder/spclient catalog & lightweight Widevine audio engine with Home picks, recently played, synced lyrics & full playback controls",
            "純Rust製 Pathfinder/spclient ライブラリと軽量 Widevine オーディオエンジン（ホーム推薦・再生履歴・同期歌詞・再生制御対応）",
            "순수 Rust Pathfinder/spclient 라이브러리 및 경량 Widevine 오디오 엔진 (홈 추천, 최근 재생, 싱크 가사 및 전체 재생 제어 지원)"
        ]),
        ("暂无最近收听的歌单或专辑", [
            "暫無最近收聽的歌單或專輯",
            "No recently played playlists or albums",
            "最近再生したプレイリストやアルバムはありません",
            "최근 재생한 플레이리스트 또는 앨범이 없습니다"
        ]),
        ("暂无听歌排行数据（登录后自动同步，或开始播放歌曲累计记录）", [
            "暫無聽歌排行資料（登入後自動同步，或開始播放歌曲累計紀錄）",
            "No top tracks data yet (sign in to sync automatically or play tracks to build your history)",
            "再生ランキングデータがありません（ログインで自動同期、または曲を再生すると記録されます）",
            "재생 순위 데이터가 없습니다 (로그인 시 자동 동기화되거나 곡을 재생하면 기록이 누적됩니다)"
        ]),
        ("暂无听歌记录，开始播放任意曲目后将自动记录在此", [
            "暫無聽歌紀錄，開始播放任意曲目後將自動記錄在此",
            "No listening history yet — play any track and it will appear here automatically",
            "再生履歴はまだありません。曲を再生すると自動的にここへ記録されます",
            "재생 기록이 없습니다. 곡을 재생하면 여기에 자동으로 기록됩니다"
        ]),
        ("臻品母带 FLAC", [
            "臻品母帶 FLAC",
            "Master FLAC",
            "マスター FLAC",
            "마스터 FLAC"
        ]),
        ("本周听歌排行", [
            "本週聽歌排行",
            "Top Tracks This Week",
            "今週の再生ランキング",
            "이번 주 재생 순위"
        ]),
        ("所有时间排行", [
            "所有時間排行",
            "All-Time Top Tracks",
            "累計再生ランキング",
            "전체 기간 재생 순위"
        ]),
        ("每日推荐歌曲", [
            "每日推薦歌曲",
            "Daily Recommended Songs",
            "毎日のおすすめ曲",
            "오늘의 추천곡"
        ]),
        ("根据你的音乐口味每日更新", [
            "根據你的音樂口味每日更新",
            "Updated daily based on your taste",
            "あなたの好みに合わせて毎日更新",
            "음악 취향에 따라 매일 업데이트"
        ]),
        ("周榜", [
            "週榜",
            "Weekly",
            "週間",
            "주간"
        ]),
        ("雷达", [
            "雷達",
            "Radar",
            "レーダー",
            "레이더"
        ]),
        ("历史", [
            "歷史",
            "History",
            "履歴",
            "기록"
        ]),
        ("动态", [
            "動態",
            "Feed",
            "フィード",
            "피드"
        ]),
        ("Spotify 音频引擎运行中", [
            "Spotify 音訊引擎執行中",
            "Spotify audio engine running",
            "Spotify オーディオエンジン稼働中",
            "Spotify 오디오 엔진 실행 중"
        ]),
        ("Spotify 音频引擎未启动（点击下方「打开 Spotify 登录窗口」一键启动）", [
            "Spotify 音訊引擎未啟動（點擊下方「開啟 Spotify 登入視窗」一鍵啟動）",
            "Spotify audio engine stopped (click Open Spotify Login below to launch)",
            "Spotify オーディオエンジン停止中（下の「Spotify ログインを開く」から起動）",
            "Spotify 오디오 엔진 중지됨 (아래 'Spotify 로그인 창 열기'를 눌러 실행)"
        ]),
        ("Spotify 音频引擎未启动，请先点击「打开 Spotify 登录窗口」", [
            "Spotify 音訊引擎未啟動，請先點擊「開啟 Spotify 登入視窗」",
            "Spotify audio engine is not running — click Open Spotify Login first",
            "Spotify オーディオエンジンが起動していません。先に「Spotify ログインを開く」をクリックしてください",
            "Spotify 오디오 엔진이 실행 중이지 않습니다. 먼저 'Spotify 로그인 창 열기'를 눌러주세요"
        ]),
        ("正在关闭 Spotify 音频引擎...", [
            "正在關閉 Spotify 音訊引擎...",
            "Shutting down Spotify audio engine...",
            "Spotify オーディオエンジンを終了しています...",
            "Spotify 오디오 엔진을 종료하는 중..."
        ]),
        ("关闭音频引擎", [
            "關閉音訊引擎",
            "Stop Audio Engine",
            "オーディオエンジン停止",
            "오디오 엔진 종료"
        ]),
        ("提示：尚未登录 Spotify 账号，将先在 Spotify 曲库逐首匹配（登录后可自动写入云端歌单）。", [
            "提示：尚未登入 Spotify 帳號，將先在 Spotify 曲庫逐首配對（登入後可自動寫入雲端歌單）。",
            "Note: Not signed in to Spotify — tracks will be matched across the Spotify catalog first (sign in to save as a cloud playlist automatically).",
            "ヒント：Spotify 未ログインのため先に曲目のみ照合します（ログインするとクラウドプレイリストへ自動作成できます）。",
            "안내: Spotify에 로그인되어 있지 않아 먼저 카탈로그에서 곡을 매칭합니다 (로그인 시 클라우드 플레이리스트에 자동 저장됩니다)."
        ]),
        ("已连接 Spotify 账号：将自动逐首匹配 Spotify 曲库并新建云端歌单。", [
            "已連接 Spotify 帳號：將自動逐首配對 Spotify 曲庫並新建雲端歌單。",
            "Spotify account connected: tracks will be matched across Spotify and saved to a new cloud playlist.",
            "Spotify アカウント接続済：Spotify ライブラリから曲を照合し、新しいクラウドプレイリストを作成します。",
            "Spotify 계정 연결됨: Spotify 카탈로그에서 곡을 매칭하고 새 클라우드 플레이리스트를 생성합니다."
        ]),
        // Community feedback wave: QQ QR & Cookie diagnostics, Standalone Local Music & Lyrics Library, Trad-ZH Translation Auto-Hide
        ("QQ 扫码登录", [
            "QQ 掃碼登入",
            "QQ QR Sign In",
            "QQ QRログイン",
            "QQ QR 로그인"
        ]),
        ("微信扫码登录", [
            "微信掃碼登入",
            "WeChat QR Sign In",
            "WeChat QRログイン",
            "WeChat QR 로그인"
        ]),
        ("打开手机「QQ」扫一扫", [
            "開啟手機「QQ」掃一掃",
            "Scan with the QQ app on your phone",
            "スマホの「QQ」アプリでスキャンしてください",
            "휴대폰 QQ 앱으로 QR 코드를 스캔하세요"
        ]),
        ("打开手机「微信」扫一扫", [
            "開啟手機「微信」掃一掃",
            "Scan with the WeChat app on your phone",
            "スマホの「WeChat」アプリでスキャンしてください",
            "휴대폰 WeChat 앱으로 QR 코드를 스캔하세요"
        ]),
        ("扫码确认后自动获取完整登录凭证并同步个人「我喜欢」与歌单。", [
            "掃碼確認後自動取得完整登入憑證並同步個人「我喜歡」與歌單。",
            "Confirm on your phone to save your session and sync Favorites and playlists automatically.",
            "スマホで確認すると認証情報を保存し、お気に入りやプレイリストを自動同期します。",
            "휴대폰에서 확인하면 로그인 자격 증명을 자동 저장하고 즐겨찾기와 플레이리스트를 동기화합니다."
        ]),
        ("推荐使用 QQ / 微信扫码登录；若手动粘贴，需从 F12 → Network 复制包含 qm_keyst 的完整 Cookie 请求头。", [
            "推薦使用 QQ / 微信掃碼登入；若手動貼上，需從 F12 → Network 複製包含 qm_keyst 的完整 Cookie 請求標頭。",
            "QR sign-in is recommended. If pasting manually, copy the full Cookie request header (including qm_keyst) from DevTools Network.",
            "QQ / WeChat QRログインを推奨します。手動で貼り付ける場合は DevTools Network から qm_keyst を含む完全な Cookie ヘッダーをコピーしてください。",
            "QQ / WeChat QR 로그인을 권장합니다. 수동 붙여넣기 시 DevTools Network에서 qm_keyst가 포함된 전체 Cookie 요청 헤더를 복사하세요."
        ]),
        ("已保存的 QQ 音乐 Cookie 缺少 qm_keyst，请扫码登录或重新粘贴完整请求头 Cookie", [
            "已儲存的 QQ 音樂 Cookie 缺少 qm_keyst，請掃碼登入或重新貼上完整請求標頭 Cookie",
            "Saved QQ Music cookie is missing qm_keyst — sign in via QR or paste the full Cookie request header",
            "保存済みの QQ Music Cookie に qm_keyst がありません。QRログインするか完全な Cookie ヘッダーを貼り付けてください",
            "저장된 QQ Music 쿠키에 qm_keyst가 없습니다. QR 로그인하거나 전체 Cookie 요청 헤더를 다시 붙여넣으세요"
        ]),
        ("未配置 QQ 音乐账号（游客模式可浏览全站并播放免费曲目）", [
            "未設定 QQ 音樂帳號（訪客模式可瀏覽全站並播放免費曲目）",
            "QQ Music account not connected (guest mode can browse and play free tracks)",
            "QQ Music アカウント未接続（ゲストモードで無料曲を再生可能）",
            "QQ Music 계정 미연결 (게스트 모드로 무료 곡 재생 가능)"
        ]),
        ("正在生成 QQ 扫码登录二维码...", [
            "正在產生 QQ 掃碼登入二維碼...",
            "Generating QQ QR code...",
            "QQ ログイン用 QR コードを生成中...",
            "QQ 로그인 QR 코드 생성 중..."
        ]),
        ("正在生成微信扫码登录二维码...", [
            "正在產生微信掃碼登入二維碼...",
            "Generating WeChat QR code...",
            "WeChat ログイン用 QR コードを生成中...",
            "WeChat 로그인 QR 코드 생성 중..."
        ]),
        ("QQ 音乐扫码登录成功，正在同步账号与歌单...", [
            "QQ 音樂掃碼登入成功，正在同步帳號與歌單...",
            "QQ Music QR sign-in succeeded — syncing account and playlists...",
            "QQ Music QRログインに成功しました。アカウントとプレイリストを同期中...",
            "QQ Music QR 로그인 성공 — 계정과 플레이리스트 동기화 중..."
        ]),
        ("QQ 音乐扫码登录成功，已自动保存登录状态", [
            "QQ 音樂掃碼登入成功，已自動儲存登入狀態",
            "Signed in to QQ Music via QR — session saved automatically",
            "QQ Music に QR ログインしました（セッション保存済み）",
            "QQ Music QR 로그인 완료 — 로그인 상태가 자동 저장되었습니다"
        ]),
        ("扫码已确认但未收到有效 QQ 音乐 Cookie，请重试或改用粘贴 Cookie", [
            "掃碼已確認但未收到有效 QQ 音樂 Cookie，請重試或改用貼上 Cookie",
            "QR confirmed but no valid QQ Music cookie was returned — please retry or paste your cookie",
            "スキャン確認後に有効な QQ Music Cookie を取得できませんでした。再試行するか Cookie を貼り付けてください",
            "QR 확인 후 유효한 QQ Music 쿠키를 받지 못했습니다. 다시 시도하거나 쿠키를 붙여넣으세요"
        ]),
        ("Cookie 缺少 HttpOnly 的 qm_keyst / qqmusic_key（document.cookie 会省略该字段），请改用「QQ/微信扫码登录」或从 DevTools Network 复制完整 Cookie 请求头", [
            "Cookie 缺少 HttpOnly 的 qm_keyst / qqmusic_key（document.cookie 會省略該欄位），請改用「QQ/微信掃碼登入」或從 DevTools Network 複製完整 Cookie 請求標頭",
            "Cookie is missing HttpOnly qm_keyst / qqmusic_key (omitted by document.cookie). Use QQ/WeChat QR sign-in or copy the full Cookie request header from DevTools Network.",
            "Cookie に HttpOnly の qm_keyst / qqmusic_key が含まれていません（document.cookie では省略されます）。QQ/WeChat QRログインを使うか、DevTools Network から完全な Cookie ヘッダーをコピーしてください。",
            "쿠키에 HttpOnly qm_keyst / qqmusic_key가 없습니다 (document.cookie에서는 생략됨). QQ/WeChat QR 로그인을 사용하거나 DevTools Network에서 전체 Cookie 요청 헤더를 복사하세요."
        ]),
        ("已保存 QQ 音乐 Cookie，正在验证账号并同步歌单...", [
            "已儲存 QQ 音樂 Cookie，正在驗證帳號並同步歌單...",
            "Saved QQ Music cookie — verifying account and syncing playlists...",
            "QQ Music Cookie を保存しました。アカウント確認とプレイリスト同期中...",
            "QQ Music 쿠키 저장됨 — 계정 확인 및 플레이리스트 동기화 중..."
        ]),
        ("本地音乐", [
            "本地音樂",
            "Local Music",
            "ローカル音楽",
            "로컬 음악"
        ]),
        ("扫描中...", [
            "掃描中...",
            "Scanning...",
            "スキャン中...",
            "스캔 중..."
        ]),
        ("添加歌词库目录", [
            "新增歌詞庫資料夾",
            "Add Lyrics Folder",
            "歌詞フォルダを追加",
            "가사 폴더 추가"
        ]),
        ("配置 NAS", [
            "設定 NAS",
            "NAS Setup",
            "NAS 設定",
            "NAS 설정"
        ]),
        ("重新扫描", [
            "重新掃描",
            "Rescan",
            "再スキャン",
            "다시 스캔"
        ]),
        ("文件夹", [
            "資料夾",
            "Folders",
            "フォルダ",
            "폴더"
        ]),
        ("歌词库", [
            "歌詞庫",
            "Lyrics",
            "歌詞ライブラリ",
            "가사 라이브러리"
        ]),
        ("筛选本地歌曲、艺人或专辑...", [
            "篩選本地歌曲、藝人或專輯...",
            "Filter local songs, artists, or albums...",
            "ローカル曲・アーティスト・アルバムを絞り込み...",
            "로컬 노래, 아티스트 또는 앨범 필터링..."
        ]),
        ("暂无本地音乐", [
            "暫無本地音樂",
            "No Local Music",
            "ローカル音楽がありません",
            "로컬 음악이 없습니다"
        ]),
        ("正在扫描本地音乐...", [
            "正在掃描本地音樂...",
            "Scanning local music...",
            "ローカル音楽をスキャン中...",
            "로컬 음악 스캔 중..."
        ]),
        ("未找到匹配的本地歌曲", [
            "未找到符合的本地歌曲",
            "No matching local songs",
            "一致するローカル曲が見つかりません",
            "일치하는 로컬 노래가 없습니다"
        ]),
        ("未找到匹配的本地专辑", [
            "未找到符合的本地專輯",
            "No matching local albums",
            "一致するローカルアルバムが見つかりません",
            "일치하는 로컬 앨범이 없습니다"
        ]),
        ("未找到匹配的本地艺人", [
            "未找到符合的本地藝人",
            "No matching local artists",
            "一致するローカルアーティストが見つかりません",
            "일치하는 로컬 아티스트가 없습니다"
        ]),
        ("未找到匹配的本地文件夹", [
            "未找到符合的本地資料夾",
            "No matching local folders",
            "一致するローカルフォルダが見つかりません",
            "일치하는 로컬 폴더가 없습니다"
        ]),
        ("在资源管理器中显示", [
            "在檔案總管中顯示",
            "Reveal in Explorer",
            "エクスプローラーで表示",
            "탐색기에서 표시"
        ]),
        ("未找到该本地曲目对应的磁盘文件", [
            "未找到該本地曲目對應的磁碟檔案",
            "Local audio file not found on disk",
            "このローカル曲のファイルが見つかりません",
            "디스크에서 해당 로컬 오디오 파일을 찾을 수 없습니다"
        ]),
        ("该歌词库目录已在列表中，正在刷新索引...", [
            "該歌詞庫資料夾已在清單中，正在重新整理索引...",
            "Lyrics folder already added — refreshing index...",
            "この歌詞フォルダは登録済みです。インデックスを更新中...",
            "이미 추가된 가사 폴더입니다. 인덱스를 새로 고치는 중..."
        ]),
        ("已添加歌词库目录，正在索引歌词...", [
            "已新增歌詞庫資料夾，正在索引歌詞...",
            "Lyrics folder added — indexing lyrics...",
            "歌詞フォルダを追加しました。インデックス作成中...",
            "가사 폴더가 추가되었습니다. 가사 인덱싱 중..."
        ]),
        ("已移除歌词库目录", [
            "已移除歌詞庫資料夾",
            "Removed lyrics folder",
            "歌詞フォルダを削除しました",
            "가사 폴더를 제거했습니다"
        ]),
        ("本地音乐、NAS 与歌词库", [
            "本地音樂、NAS 與歌詞庫",
            "Local Music, NAS & Lyrics Library",
            "ローカル音楽・NAS・歌詞ライブラリ",
            "로컬 음악, NAS 및 가사 라이브러리"
        ]),
        ("本地曲库与歌词目录", [
            "本地曲庫與歌詞目錄",
            "Local Library & Lyrics Folders",
            "ローカル曲庫と歌詞フォルダ",
            "로컬 보관함 및 가사 폴더"
        ]),
        ("支持本机硬盘、SMB/UNC、WebDAV、Subsonic 与独立歌词库目录，自动读取内嵌/GBK/TTML 歌词。", [
            "支援本機硬碟、SMB/UNC、WebDAV、Subsonic 與獨立歌詞庫目錄，自動讀取內嵌/GBK/TTML 歌詞。",
            "Supports local drives, SMB/UNC, WebDAV, Subsonic, and standalone lyrics folders with automatic embedded/GBK/TTML lyrics.",
            "ローカルドライブ・SMB/UNC・WebDAV・Subsonic・歌詞フォルダに対応し、埋め込み/GBK/TTML歌詞を自動読み込みします。",
            "로컬 드라이브, SMB/UNC, WebDAV, Subsonic 및 독립 가사 폴더를 지원하며 내장/GBK/TTML 가사를 자동으로 불러옵니다."
        ]),
        ("繁体歌词自动隐藏翻译", [
            "繁體歌詞自動隱藏翻譯",
            "Auto-Hide Translation for Traditional Chinese Lyrics",
            "繁体字歌詞の翻訳を自動で隠す",
            "번체 중국어 가사 번역 자동 숨기기"
        ]),
        ("桌面悬浮歌词", [
            "桌面懸浮歌詞",
            "Desktop Floating Lyrics",
            "デスクトップ歌詞",
            "데스크톱 플로팅 가사"
        ]),
        ("解锁桌面歌词", [
            "解鎖桌面歌詞",
            "Unlock Desktop Lyrics",
            "デスクトップ歌詞のロックを解除",
            "데스크톱 가사 잠금 해제"
        ]),
        ("锁定桌面歌词（鼠标穿透）", [
            "鎖定桌面歌詞（滑鼠穿透）",
            "Lock Desktop Lyrics (Click-Through)",
            "デスクトップ歌詞をロック（クリック透過）",
            "데스크톱 가사 잠금 (클릭 통과)"
        ]),
        ("桌面歌词字号", [
            "桌面歌詞字級",
            "Desktop Lyrics Font Size",
            "デスクトップ歌詞の文字サイズ",
            "데스크톱 가사 글꼴 크기"
        ]),
        ("重置桌面歌词位置", [
            "重設桌面歌詞位置",
            "Reset Desktop Lyrics Position",
            "デスクトップ歌詞の位置をリセット",
            "데스크톱 가사 위치 초기화"
        ]),
        ("默认位置", [
            "預設位置",
            "Default",
            "既定の位置",
            "기본 위치"
        ]),
        ("独立置顶悬浮窗，支持自由拖动与逐字高亮", [
            "獨立置頂懸浮視窗，支援自由拖動與逐字高亮",
            "Always-on-top overlay with free dragging and word-by-word highlight",
            "最前面の独立ウィンドウで自由移動と単語ハイライトに対応",
            "자유 드래그와 단어별 하이라이트를 지원하는 항상 위 오버레이"
        ]),
        ("开启后鼠标点击穿透歌词窗，可在此或托盘解锁", [
            "開啟後滑鼠點擊穿透歌詞視窗，可在此或系統匣解鎖",
            "Clicks pass through the overlay; unlock here or from the system tray",
            "有効時はクリックが透過されます（ここかトレイから解除可能）",
            "켜면 마우스 클릭이 통과되며 여기나 트레이에서 잠금 해제할 수 있습니다"
        ]),
        ("已锁定（鼠标穿透）", [
            "已鎖定（滑鼠穿透）",
            "Locked (Click-Through)",
            "ロック中（クリック透過）",
            "잠금됨 (클릭 통과)"
        ]),
        ("独立悬浮歌词窗", [
            "獨立懸浮歌詞視窗",
            "Floating Overlay Active",
            "フローティング表示中",
            "플로팅 오버레이 활성화됨"
        ]),
        ("解锁", [
            "解鎖",
            "Unlock",
            "解除",
            "해제"
        ]),
        ("词", [
            "詞",
            "Ly",
            "詞",
            "가"
        ]),
        ("AM Light 桌面歌词", [
            "AM Light 桌面歌詞",
            "AM Light Desktop Lyrics",
            "AM Light デスクトップ歌詞",
            "AM Light 데스크톱 가사"
        ]),
        ("已开启桌面悬浮歌词", [
            "已開啟桌面懸浮歌詞",
            "Desktop floating lyrics enabled",
            "デスクトップ歌詞を有効にしました",
            "데스크톱 플로팅 가사를 켰습니다"
        ]),
        ("已开启桌面悬浮歌词（当前已锁定，可在托盘或设置中解锁）", [
            "已開啟桌面懸浮歌詞（目前已鎖定，可在系統匣或設定中解鎖）",
            "Desktop lyrics enabled (locked; unlock in tray or Settings)",
            "デスクトップ歌詞を有効にしました（ロック中・トレイや設定から解除可能）",
            "데스크톱 가사를 켰습니다 (잠금 상태, 트레이 또는 설정에서 해제 가능)"
        ]),
        ("已关闭桌面悬浮歌词", [
            "已關閉桌面懸浮歌詞",
            "Desktop floating lyrics disabled",
            "デスクトップ歌詞を無効にしました",
            "데스크톱 플로팅 가사를 껐습니다"
        ]),
        ("桌面歌词已锁定（鼠标穿透，可在主界面、托盘或设置中解锁）", [
            "桌面歌詞已鎖定（滑鼠穿透，可在主介面、系統匣或設定中解鎖）",
            "Desktop lyrics locked (click-through; unlock in UI, tray, or Settings)",
            "デスクトップ歌詞をロックしました（メイン画面・トレイ・設定から解除可能）",
            "데스크톱 가사가 잠겼습니다 (메인 UI, 트레이 또는 설정에서 해제 가능)"
        ]),
        ("已解锁桌面歌词", [
            "已解鎖桌面歌詞",
            "Desktop lyrics unlocked",
            "デスクトップ歌詞のロックを解除しました",
            "데스크톱 가사 잠금을 해제했습니다"
        ]),
        ("已重置桌面歌词位置", [
            "已重設桌面歌詞位置",
            "Desktop lyrics position reset",
            "デスクトップ歌詞の位置をリセットしました",
            "데스크톱 가사 위치를 초기화했습니다"
        ]),
        // Surface style (3-way), 4-slot custom theme & solid/gradient background
        ("表面材质", ["表面材質", "Surface Style", "サーフェス質感", "표면 스타일"]),
        ("毛玻璃", ["毛玻璃", "Frosted Glass", "すりガラス", "프로스트 글래스"]),
        ("毛玻璃不透明度", [
            "毛玻璃不透明度",
            "Frosted Glass Opacity",
            "すりガラスの不透明度",
            "프로스트 글래스 불투명도"
        ]),
        ("毛玻璃分辨率", [
            "毛玻璃解析度",
            "Frosted Glass Resolution",
            "すりガラスの解像度",
            "프로스트 글래스 해상도"
        ]),
        ("主题预设", ["主題預設", "Theme Presets", "テーマプリセット", "테마 프리셋"]),
        ("重置主题", ["重設主題", "Reset Theme", "テーマをリセット", "테마 초기화"]),
        ("深海蓝", ["深海藍", "Ocean", "オーシャン", "오션 블루"]),
        ("墨森绿", ["墨森綠", "Forest", "フォレスト", "포레스트"]),
        ("暖杏米", ["暖杏米", "Apricot", "アプリコット", "애프리콧"]),
        ("暮光紫", ["暮光紫", "Twilight", "トワイライト", "트와일라잇"]),
        ("极夜黑", ["極夜黑", "Midnight", "ミッドナイト", "미드나이트"]),
        ("自定义配色", ["自訂配色", "Custom Palette", "カスタム配色", "사용자 색상"]),
        ("强调色", ["強調色", "Accent", "アクセント", "강조색"]),
        ("背景", ["背景", "Canvas", "背景", "배경"]),
        ("表面", ["表面", "Surface", "サーフェス", "표면"]),
        ("文字", ["文字", "Text", "テキスト", "텍스트"]),
        ("主背景画布色", ["主背景畫布色", "Main canvas background", "メイン背景キャンバス色", "메인 캔버스 배경색"]),
        ("侧栏与卡片表面色", ["側欄與卡片表面色", "Sidebar & card surface", "サイドバーとカード表面色", "사이드바 및 카드 표면색"]),
        ("主文字基色", ["主文字基色", "Primary text base", "メイン文字ベース色", "기본 텍스트 색상"]),
        ("纯色 / 渐变", ["純色 / 漸層", "Solid / Gradient", "単色 / グラデーション", "단색 / 그라데이션"]),
        ("启用自定义渐变", ["啟用自訂漸層", "Custom Gradient", "カスタムグラデーション", "사용자 그라데이션"]),
        ("起点色", ["起點色", "Start", "開始色", "시작 색"]),
        ("中间色", ["中間色", "Middle", "中間色", "중간 색"]),
        ("终点色", ["終點色", "End", "終了色", "끝 색"]),
        ("+ 中间色", ["+ 中間色", "+ Mid Stop", "+ 中間色", "+ 중간 색"]),
        ("移除中间色", ["移除中間色", "Remove Mid", "中間色を削除", "중간 색 제거"]),
        ("起点色预设与自定义", ["起點色預設與自訂", "Start Color Presets & Custom", "開始色のプリセットとカスタム", "시작 색 프리셋 및 사용자 지정"]),
        ("中间色预设与自定义", ["中間色預設與自訂", "Middle Color Presets & Custom", "中間色のプリセットとカスタム", "중간 색 프리셋 및 사용자 지정"]),
        ("终点色预设与自定义", ["終點色預設與自訂", "End Color Presets & Custom", "終了色のプリセットとカスタム", "끝 색 프리셋 및 사용자 지정"]),
        ("渐变角度", ["漸層角度", "Gradient Angle", "グラデーション角度", "그라데이션 각도"]),
        ("表面材质已切换为液态玻璃", [
            "表面材質已切換為液態玻璃",
            "Surface style set to Liquid Glass",
            "サーフェス質感を Liquid Glass に切り替えました",
            "표면 스타일이 Liquid Glass로 변경되었습니다"
        ]),
        ("表面材质已切换为毛玻璃（深色外框 + 悬停描边渐变高光）", [
            "表面材質已切換為毛玻璃（深色外框 + 懸停描邊漸層高光）",
            "Surface style set to Frosted Glass",
            "サーフェス質感をすりガラスに切り替えました",
            "표면 스타일이 프로스트 글래스로 변경되었습니다"
        ]),
        ("表面材质已切换为纯色 Solid（零模糊、零背景拷贝）", [
            "表面材質已切換為純色 Solid（零模糊、零背景拷貝）",
            "Surface style set to Solid (zero blur, zero backdrop copy)",
            "サーフェス質感を Solid（ブラー・コピーなし）に切り替えました",
            "표면 스타일이 Solid(블러 및 복사 없음)로 변경되었습니다"
        ]),
        ("置于任务栏上方", [
            "置於工作列上方",
            "Keep Above Taskbar",
            "タスクバーより手前に表示",
            "작업 표시줄 위에 표시"
        ]),
        ("允许拖至任务栏区域并保持显示在任务栏上方", [
            "允許拖曳至工作列區域並保持顯示在工作列上方",
            "Allow dragging onto the Windows taskbar and keep lyrics layered above it",
            "タスクバー領域への移動を許可し、常にタスクバーより前面に保持します",
            "작업 표시줄 영역으로 드래그를 허용하고 항상 작업 표시줄 위에 유지합니다"
        ]),
        ("桌面歌词已设为置于任务栏上方（可自由拖至任务栏区域）", [
            "桌面歌詞已設為置於工作列上方（可自由拖曳至工作列區域）",
            "Desktop lyrics set above taskbar (free to drag over taskbar)",
            "デスクトップ歌詞をタスクバーより前面に設定しました",
            "데스크톱 가사를 작업 표시줄 위에 표시하도록 설정했습니다"
        ]),
        ("桌面歌词已恢复常规置顶层级（自动避开任务栏）", [
            "桌面歌詞已恢復常規置頂層級（自動避開工作列）",
            "Desktop lyrics restored to standard top-most layer (clears taskbar)",
            "デスクトップ歌詞を通常の最前面に戻しました（タスクバーを回避）",
            "데스크톱 가사를 일반 항상 위 레이어로 복원했습니다 (작업 표시줄 제외)"
        ]),
        ("桌面歌词样式与特效", [
            "桌面歌詞樣式與特效",
            "Desktop Lyrics Style & Effects",
            "デスクトップ歌詞のスタイルとエフェクト",
            "데스크톱 가사 스타일 및 효과"
        ]),
        ("逐字上浮", [
            "逐字上浮",
            "Word Float Lift",
            "単語フローティング浮上",
            "단어 부유 리프트"
        ]),
        ("逐字光学发光", [
            "逐字光學發光",
            "Optical Text Glow",
            "光学テキストグロー",
            "광학 텍스트 글로우"
        ]),
        ("发光强度", [
            "發光強度",
            "Glow Intensity",
            "グローの強さ",
            "글로우 강도"
        ]),
        ("多声部与和声显示", [
            "多聲部與和聲顯示",
            "Multi-Vocal & Backing Vocals",
            "デュエット・コーラス表示",
            "듀엣 및 배경 보컬 표시"
        ]),
        ("区分合唱声部并同步显示背景和声逐字高亮", [
            "區分合唱聲部並同步顯示背景和聲逐字高亮",
            "Differentiate duet voices and render synced backing vocal highlights",
            "デュエットパートを区別し、バックボーカルも単語同期でハイライトします",
            "듀엣 파트를 구분하고 배경 보컬도 단어별 하이라이트로 동기화합니다"
        ]),
        ("显示模式", [
            "顯示模式",
            "Display Layout",
            "表示レイアウト",
            "표시 모드"
        ]),
        ("双行歌词", [
            "雙行歌詞",
            "Dual Line",
            "2行表示",
            "2줄 표시"
        ]),
        ("单行紧凑", [
            "單行緊湊",
            "Compact Single Line",
            "1行コンパクト",
            "1줄 컴팩트"
        ]),
        ("显示歌词翻译", [
            "顯示歌詞翻譯",
            "Show Translation",
            "翻訳を表示",
            "가사 번역 표시"
        ]),
        ("对齐方式", [
            "對齊方式",
            "Text Alignment",
            "文字揃え",
            "정렬 방식"
        ]),
        ("左对齐", [
            "靠左對齊",
            "Left",
            "左揃え",
            "왼쪽"
        ]),
        ("居中", [
            "置中",
            "Center",
            "中央",
            "가운데"
        ]),
        ("右对齐", [
            "靠右對齊",
            "Right",
            "右揃え",
            "오른쪽"
        ]),
        ("字体粗细", [
            "字體粗細",
            "Font Weight",
            "フォントの太さ",
            "글꼴 굵기"
        ]),
        ("不透明度", [
            "不透明度",
            "Opacity",
            "不透明度",
            "불투명도"
        ]),
        ("文字描边与阴影", [
            "文字描邊與陰影",
            "Text Outline & Shadow",
            "文字の縁取りと影",
            "텍스트 외곽선 및 그림자"
        ]),
        ("已唱歌词颜色", [
            "已唱歌詞顏色",
            "Sung Highlight Color",
            "再生済み歌詞の色",
            "재생된 가사 색상"
        ]),
        ("未唱歌词颜色", [
            "未唱歌詞顏色",
            "Unsung Text Color",
            "未再生歌詞の色",
            "미재생 가사 색상"
        ]),
        // Two-level Settings Home, Pill Segmented Controls & Unified Login Onboarding
        ("音源与账号登录", [
            "音源與帳號登入",
            "Sources & Accounts",
            "音源とアカウント",
            "음원 및 계정 로그인"
        ]),
        ("外观与材质", [
            "外觀與材質",
            "Appearance & Materials",
            "外観とマテリアル",
            "외관 및 재질"
        ]),
        ("歌词与桌面歌词", [
            "歌詞與桌面歌詞",
            "Lyrics & Desktop Overlay",
            "歌詞とデスクトップ歌詞",
            "가사 및 데스크톱 가사"
        ]),
        ("播放后端切换", [
            "播放後端切換",
            "Playback Backend",
            "再生バックエンド切替",
            "재생 백엔드 전환"
        ]),
        ("设置分类", [
            "設定分類",
            "Settings Categories",
            "設定カテゴリー",
            "설정 카테고리"
        ]),
        ("去登录 / 配置", [
            "去登入 / 設定",
            "Sign In / Setup",
            "ログイン / 設定",
            "로그인 / 설정"
        ]),
        ("账号与配置", [
            "帳號與設定",
            "Account & Setup",
            "アカウントと設定",
            "계정 및 설정"
        ]),
        ("已连接", [
            "已連線",
            "Connected",
            "接続済み",
            "연결됨"
        ]),
        ("待配置", [
            "待設定",
            "Setup Needed",
            "要設定",
            "설정 필요"
        ]),
        ("已授权", [
            "已授權",
            "Authorized",
            "認証済み",
            "인증됨"
        ]),
        ("待登录", [
            "待登入",
            "Sign-In Pending",
            "ログイン待ち",
            "로그인 대기"
        ]),
        ("已登录", [
            "已登入",
            "Signed In",
            "ログイン済み",
            "로그인됨"
        ]),
        ("游客模式", [
            "訪客模式",
            "Guest Mode",
            "ゲストモード",
            "게스트 모드"
        ]),
        ("已配置", [
            "已設定",
            "Configured",
            "設定済み",
            "구성됨"
        ]),
        ("待添加", [
            "待新增",
            "Add Source",
            "未追加",
            "추가 필요"
        ]),
        ("接管中", [
            "接管中",
            "Active",
            "連携中",
            "연동 중"
        ]),
        ("待机监听", [
            "待機監聽",
            "Listening",
            "待機中",
            "대기 중"
        ]),
        ("云端歌单已同步", [
            "雲端歌單已同步",
            "Cloud library synced",
            "クラウドライブラリ同期済み",
            "클라우드 보관함 동기화됨"
        ]),
        ("可直接无损播放", [
            "可直接無損播放",
            "Ready for Lossless playback",
            "ロスレス再生対応",
            "무손실 재생 가능"
        ]),
        ("已连接桌面版 Apple Music 账号", [
            "已連線桌面版 Apple Music 帳號",
            "Connected to Apple Music desktop account",
            "デスクトップ版 Apple Music に接続済み",
            "데스크톱 Apple Music 계정에 연결됨"
        ]),
        ("内置播放服务已连接", [
            "內建播放服務已連線",
            "Built-in playback service connected",
            "内蔵再生サービスに接続済み",
            "내장 재생 서비스 연결됨"
        ]),
        ("请同步桌面版 Apple Music 账号以启用完整播放", [
            "請同步桌面版 Apple Music 帳號以啟用完整播放",
            "Sync your Apple Music desktop account for full playback",
            "完全再生のため Apple Music アカウントを同期してください",
            "전체 재생을 위해 Apple Music 데스크톱 계정을 동기화하세요"
        ]),
        ("网页播放引擎已启动，等待完成 Apple ID 登录", [
            "網頁播放引擎已啟動，等待完成 Apple ID 登入",
            "Web engine running — waiting for Apple ID sign-in",
            "Webエンジン起動済み・Apple ID ログイン待ち",
            "웹 엔진 실행 중 — Apple ID 로그인 대기"
        ]),
        ("点击右侧启动网页登录或切回原生无损后端", [
            "點擊右側啟動網頁登入或切回原生無損後端",
            "Start web sign-in on the right or switch to Native Lossless",
            "右側からWebログインを開始するかネイティブへ切替",
            "오른쪽에서 웹 로그인을 시작하거나 네이티브로 전환하세요"
        ]),
        ("支持手机扫码或粘贴 Cookie 同步歌单与 VIP 音质", [
            "支援手機掃碼或貼上 Cookie 同步歌單與 VIP 音質",
            "Scan QR or paste Cookie to sync playlists & VIP quality",
            "QRコードまたはCookieでプレイリストとVIP音質を同期",
            "QR 스캔 또는 쿠키 붙여넣기로 재생목록과 VIP 음질 동기화"
        ]),
        ("支持 QQ / 微信扫码登录或粘贴完整 Cookie", [
            "支援 QQ / 微信掃碼登入或貼上完整 Cookie",
            "Sign in with QQ / WeChat QR or paste full Cookie",
            "QQ / WeChat QRまたはCookieでログイン",
            "QQ / 위챗 QR 로그인 또는 전체 쿠키 붙여넣기 지원"
        ]),
        ("当前可游客播放；登录可同步收藏夹与无损音质", [
            "目前可訪客播放；登入可同步收藏夾與無損音質",
            "Guest playback ready; sign in for favorites & lossless audio",
            "ゲスト再生可能・ログインでお気に入りと高音質を利用",
            "게스트 재생 가능; 로그인 시 즐겨찾기 및 무손실 음질 지원"
        ]),
        ("打开内置登录窗口或粘贴 sp_dc 同步个人曲库", [
            "開啟內建登入視窗或貼上 sp_dc 同步個人曲庫",
            "Open sign-in window or paste sp_dc to sync your library",
            "ログイン画面を開くか sp_dc を貼り付けて同期",
            "로그인 창을 열거나 sp_dc를 붙여넣어 보관함을 동기화하세요"
        ]),
        ("已配置音乐源", [
            "已設定音樂來源",
            "Sources",
            "ソース数",
            "구성된 소스"
        ]),
        ("添加本地文件夹或 NAS 网络源即可构建曲库", [
            "新增本機資料夾或 NAS 網路來源即可建置曲庫",
            "Add a local folder or NAS share to build your library",
            "ローカルフォルダまたはNASを追加してライブラリ作成",
            "로컬 폴더 또는 NAS를 추가하여 보관함을 구성하세요"
        ]),
        ("在任意外部播放器开始播放即可自动接管", [
            "在任意外部播放器開始播放即可自動接管",
            "Start playing in any external player to sync automatically",
            "外部プレーヤーで再生を開始すると自動連携します",
            "외부 플레이어에서 재생을 시작하면 자동으로 연동됩니다"
        ]),
        ("独占输出", [
            "獨佔輸出",
            "Exclusive",
            "排他出力",
            "독점 출력"
        ]),
        ("桌面歌词已开", [
            "桌面歌詞已開",
            "Desktop Lyrics On",
            "デスクトップ歌詞オン",
            "데스크톱 가사 켜짐"
        ]),
        ("桌面歌词关闭", [
            "桌面歌詞關閉",
            "Desktop Lyrics Off",
            "デスクトップ歌詞オフ",
            "데스크톱 가사 꺼짐"
        ]),
        ("缓存已开启", [
            "快取已開啟",
            "Cache On",
            "キャッシュ有効",
            "캐시 켜짐"
        ]),
        ("缓存已关闭", [
            "快取已關閉",
            "Cache Off",
            "キャッシュ無効",
            "캐시 꺼짐"
        ]),
        ("发现新版本", [
            "發現新版本",
            "Update Available",
            "新バージョンあり",
            "새 버전 발견"
        ]),
        ("自动检查更新", [
            "自動檢查更新",
            "Auto-Check Updates",
            "自動更新確認",
            "자동 업데이트 확인"
        ]),
        ("手动检查更新", [
            "手動檢查更新",
            "Manual Update Check",
            "手動更新確認",
            "수동 업데이트 확인"
        ]),
        ("准备与环境", [
            "準備與環境",
            "Environment",
            "環境準備",
            "환경 준비"
        ]),
        ("账号授权登录", [
            "帳號授權登入",
            "Account Sign-In",
            "アカウント認証",
            "계정 로그인"
        ]),
        ("曲库同步就绪", [
            "曲庫同步就緒",
            "Library Ready",
            "ライブラリ同期",
            "보관함 준비"
        ]),
        ("添加音乐目录", [
            "新增音樂目錄",
            "Add Music Folder",
            "フォルダ追加",
            "음악 폴더 추가"
        ]),
        ("启动外部播放", [
            "啟動外部播放",
            "Play Externally",
            "外部再生開始",
            "외부 재생 시작"
        ]),
        ("配置进度", [
            "設定進度",
            "Progress",
            "設定進捗",
            "설정 진행"
        ]),
        ("已全部就绪", [
            "已全部就緒",
            "All Ready",
            "準備完了",
            "모두 준비됨"
        ]),
        ("当前步骤", [
            "目前步驟",
            "Current Step",
            "現在のステップ",
            "현재 단계"
        ]),
        ("全部配置步骤已完成，可直接浏览曲库与畅听播放。", [
            "全部設定步驟已完成，可直接瀏覽曲庫與暢聽播放。",
            "All setup steps are complete. You are ready to browse and listen.",
            "すべての設定が完了しました。ライブラリ閲覧と再生が可能です。",
            "모든 설정이 완료되어 바로 보관함을 탐색하고 재생할 수 있습니다."
        ]),
        ("常见问题与排查", [
            "常見問題與排查",
            "Troubleshooting FAQ",
            "よくある質問と解決策",
            "자주 묻는 질문 및 해결"
        ]),
        ("展开帮助", [
            "展開說明",
            "Show Tips",
            "ヘルプを表示",
            "도움말 펼치기"
        ]),
        ("Apple Music 原生配置引导", [
            "Apple Music 原生設定引導",
            "Apple Music Native Setup Guide",
            "Apple Music ネイティブ設定ガイド",
            "Apple Music 네이티브 설정 안내"
        ]),
        ("Apple Music 网页版配置引导", [
            "Apple Music 網頁版設定引導",
            "Apple Music Web Setup Guide",
            "Apple Music Web 設定ガイド",
            "Apple Music 웹 설정 안내"
        ]),
        ("网易云音乐登录引导", [
            "網易雲音樂登入引導",
            "NetEase Cloud Music Sign-In Guide",
            "NetEase Cloud Music ログインガイド",
            "NetEase Cloud Music 로그인 안내"
        ]),
        ("QQ 音乐登录引导", [
            "QQ 音樂登入引導",
            "QQ Music Sign-In Guide",
            "QQ Music ログインガイド",
            "QQ Music 로그인 안내"
        ]),
        ("B 站音频登录引导", [
            "B 站音訊登入引導",
            "Bilibili Audio Sign-In Guide",
            "Bilibili オーディオログインガイド",
            "Bilibili 오디오 로그인 안내"
        ]),
        ("Spotify 登录引导", [
            "Spotify 登入引導",
            "Spotify Sign-In Guide",
            "Spotify ログインガイド",
            "Spotify 로그인 안내"
        ]),
        ("本地与 NAS 曲库配置引导", [
            "本機與 NAS 曲庫設定引導",
            "Local & NAS Library Setup Guide",
            "ローカル・NAS ライブラリ設定ガイド",
            "로컬 및 NAS 보관함 설정 안내"
        ]),
        ("外部播放器接管引导", [
            "外部播放器接管引導",
            "External Player Sync Guide",
            "外部プレーヤー連携ガイド",
            "외부 플레이어 연동 안내"
        ]),
        ("已检测到 Windows 版 Apple Music 客户端", [
            "已偵測到 Windows 版 Apple Music 用戶端",
            "Windows Apple Music app detected",
            "Windows 版 Apple Music を検出しました",
            "Windows용 Apple Music 앱이 감지됨"
        ]),
        ("从 Microsoft Store 安装 Apple Music 并先任选曲目播放 1 秒以激活本机权限", [
            "從 Microsoft Store 安裝 Apple Music 並先任選曲目播放 1 秒以啟用本機權限",
            "Install Apple Music from Microsoft Store and play any track for 1s to activate",
            "Microsoft Store から Apple Music を導入し、1秒再生して権限を有効化してください",
            "Microsoft Store에서 Apple Music을 설치하고 아무 곡이나 1초 재생해 권한을 활성화하세요"
        ]),
        ("已同步原装客户端账号与地区", [
            "已同步原裝用戶端帳號與地區",
            "Synced official client account & region",
            "公式クライアントのアカウントと地域を同期済み",
            "공식 클라이언트 계정 및 지역 동기화됨"
        ]),
        ("在原装 Apple Music 登录已订阅账号后，点击同步读取订阅与地区", [
            "在原裝 Apple Music 登入已訂閱帳號後，點擊同步讀取訂閱與地區",
            "Sign in to the official Apple Music app, then click Sync to load your region",
            "公式 Apple Music にログイン後、同期をクリックして地域を読み込みます",
            "공식 Apple Music 앱에 로그인한 뒤 동기화를 눌러 구독과 지역을 불러오세요"
        ]),
        ("已配置个人资料库令牌，可同步云端歌单与收藏", [
            "已設定個人資料庫權杖，可同步雲端歌單與收藏",
            "Personal library token saved for cloud playlists & favorites",
            "ライブラリトークン設定済み・クラウドプレイリスト同期可能",
            "개인 보관함 토큰 저장됨 · 클라우드 재생목록 동기화 가능"
        ]),
        ("打开网页端复制授权令牌后点击粘贴保存，即可同步云端歌单与收藏（可选）", [
            "開啟網頁端複製授權權杖後點擊貼上儲存，即可同步雲端歌單與收藏（選填）",
            "Copy token from web Apple Music and click Paste to sync cloud playlists (optional)",
            "Web版からトークンをコピーして貼り付けるとクラウド歌単を同期できます（任意）",
            "웹 Apple Music에서 토큰을 복사해 붙여넣으면 클라우드 재생목록이 동기화됩니다 (선택)"
        ]),
        ("点歌后秒切或没有声音怎么办？", [
            "點歌後秒切或沒有聲音怎麼辦？",
            "Tracks skip immediately or play silently?",
            "曲がすぐスキップされる・音が出ない場合は？",
            "곡이 바로 넘어가거나 소리가 안 날 때는?"
        ]),
        ("请先在原装 Apple Music 客户端播放 1 秒激活本机权限，或展开下方「诊断与修复」执行一键检测。", [
            "請先在原裝 Apple Music 用戶端播放 1 秒啟用本機權限，或展開下方「診斷與修復」執行一鍵檢測。",
            "Play any song for 1 second in the official Apple Music app, or expand Diagnostics & Repair below.",
            "公式 Apple Music で1秒再生するか、下の「診断と修復」を展開して確認してください。",
            "공식 Apple Music 앱에서 1초 재생하거나 아래 '진단 및 복구'를 펼쳐 점검하세요."
        ]),
        ("不粘贴网页令牌也能听歌吗？", [
            "不貼上網頁權杖也能聽歌嗎？",
            "Can I listen without pasting a web token?",
            "Webトークンなしでも再生できますか？",
            "웹 토큰을 붙여넣지 않아도 음악을 들을 수 있나요?"
        ]),
        ("可以。只要原装客户端已登录订阅即可搜索与无损播放；令牌仅用于同步云端歌单与收藏专辑。", [
            "可以。只要原裝用戶端已登入訂閱即可搜尋與無損播放；權杖僅用於同步雲端歌單與收藏專輯。",
            "Yes. Searching and lossless playback work once signed in to the official app; the token is only for cloud playlists.",
            "はい。公式アプリにログイン済みなら検索とロスレス再生が可能です。トークンは歌単同期のみに使用します。",
            "네. 공식 앱에 로그인되어 있으면 검색과 무손실 재생이 가능하며, 토큰은 클라우드 재생목록 동기화에만 필요합니다."
        ]),
        ("内容地区不对或曲库显示空白？", [
            "內容地區不對或曲庫顯示空白？",
            "Wrong storefront region or empty library?",
            "地域が違う・ライブラリが空の場合は？",
            "지역이 다르거나 보관함이 비어 보일 때는?"
        ]),
        ("点击「同步原装端」自动对齐账号地区，或在下方「内容地区」手动切换到对应区域。", [
            "點擊「同步原裝端」自動對齊帳號地區，或在下方「內容地區」手動切換到對應區域。",
            "Click Sync Official Client to match your region automatically, or pick your storefront manually below.",
            "「公式クライアント同期」を押すか、下の「地域」から手動で切り替えてください。",
            "'공식 앱 동기화'를 눌러 지역을 맞추거나 아래 '콘텐츠 지역'에서 직접 선택하세요."
        ]),
        ("网页播放引擎已启动", [
            "網頁播放引擎已啟動",
            "Web playback engine running",
            "Web再生エンジン起動済み",
            "웹 재생 엔진 실행됨"
        ]),
        ("启动内置 Edge 网页引擎以加载 Apple Music 网页端", [
            "啟動內建 Edge 網頁引擎以載入 Apple Music 網頁端",
            "Start the built-in Edge web engine to load Apple Music Web",
            "内蔵Edgeエンジンを起動して Apple Music Web を読み込みます",
            "내장 Edge 웹 엔진을 시작해 Apple Music 웹을 불러옵니다"
        ]),
        ("已完成 Apple ID 网页登录授权", [
            "已完成 Apple ID 網頁登入授權",
            "Apple ID web sign-in authorized",
            "Apple ID のWeb認証が完了しました",
            "Apple ID 웹 로그인 인증 완료됨"
        ]),
        ("在网页窗口登录 Apple ID，完成后自动切回后台运行", [
            "在網頁視窗登入 Apple ID，完成後自動切回背景執行",
            "Sign in with your Apple ID in the web window; it hides automatically afterward",
            "Webウィンドウで Apple ID にログインすると自動でバックグラウンドへ戻ります",
            "웹 창에서 Apple ID로 로그인하면 완료 후 자동으로 백그라운드로 전환됩니다"
        ]),
        ("已同步网页授权令牌与个人歌单", [
            "已同步網頁授權權杖與個人歌單",
            "Web token and personal playlists synced",
            "Webトークンとプレイリストを同期済み",
            "웹 토큰 및 개인 재생목록 동기화됨"
        ]),
        ("点击同步网页令牌以载入个人歌单与收藏", [
            "點擊同步網頁權杖以載入個人歌單與收藏",
            "Click Sync Web Token to load your playlists and favorites",
            "「Webトークン同期」を押して歌単を読み込みます",
            "'웹 토큰 동기화'를 눌러 개인 재생목록을 불러오세요"
        ]),
        ("登录窗口找不到或被最小化了？", [
            "登入視窗找不到或被最小化了？",
            "Cannot find the sign-in window?",
            "ログインウィンドウが見つからない場合は？",
            "로그인 창이 보이지 않거나 최소화되었나요?"
        ]),
        ("点击下方「显示网页窗口」即可重新呼出登录界面，登录完成后会自动回到后台运行。", [
            "點擊下方「顯示網頁視窗」即可重新呼出登入介面，登入完成後會自動回到背景執行。",
            "Click Show Web Window below to bring it forward; it returns to the background once signed in.",
            "下の「Webウィンドウを表示」から再表示できます。完了後は自動で背景に戻ります。",
            "아래 '웹 창 표시'를 눌러 다시 열 수 있으며, 로그인 후 자동으로 숨겨집니다."
        ]),
        ("网页版和原生后端有什么区别？", [
            "網頁版和原生後端有什麼區別？",
            "What is the difference between Web and Native?",
            "Web版とネイティブ版の違いは？",
            "웹 버전과 네이티브 백엔드의 차이는?"
        ]),
        ("网页版音质上限为 AAC 256kbps；如需无损与 Hi-Res 播放，建议在设置首页切换为 Apple Music 原生后端。", [
            "網頁版音質上限為 AAC 256kbps；如需無損與 Hi-Res 播放，建議在設定首頁切換為 Apple Music 原生後端。",
            "Web is capped at AAC 256kbps; switch to Apple Music Native on Settings Home for Lossless & Hi-Res.",
            "Web版は最大AAC 256kbpsです。ロスレス再生には設定ホームでネイティブへ切り替えてください。",
            "웹 버전은 AAC 256kbps까지 지원합니다. 무손실/Hi-Res 재생은 설정 홈에서 네이티브로 전환하세요."
        ]),
        ("内置直出播放与逐字歌词引擎已就绪", [
            "內建直出播放與逐字歌詞引擎已就緒",
            "Direct audio playback & word-synced lyrics engine ready",
            "ダイレクト再生と逐字歌詞エンジン準備完了",
            "직접 출력 재생 및 실시간 가사 엔진 준비됨"
        ]),
        ("推荐使用手机网易云音乐扫码登录，也支持粘贴 Cookie", [
            "推薦使用手機網易雲音樂掃碼登入，也支援貼上 Cookie",
            "Scan QR with the NetEase app (recommended) or paste Cookie",
            "スマホ版 NetEase のQRスキャンまたはCookie貼り付けに対応",
            "모바일 NetEase 앱 QR 스캔(권장) 또는 쿠키 붙여넣기 지원"
        ]),
        ("已同步自建与收藏歌单、每日推荐与 VIP 音质", [
            "已同步自建與收藏歌單、每日推薦與 VIP 音質",
            "Playlists, Daily Recommendations & VIP audio quality synced",
            "プレイリスト・おすすめ・VIP音質を同期済み",
            "재생목록, 일일 추천 및 VIP 음질이 동기화됨"
        ]),
        ("登录完成后自动同步个人歌单、红心歌曲与每日推荐", [
            "登入完成後自動同步個人歌單、紅心歌曲與每日推薦",
            "Playlists, Liked Songs & Daily Recommendations sync automatically after sign-in",
            "ログイン後に歌単・お気に入り・おすすめが自動同期されます",
            "로그인 후 개인 재생목록, 좋아요 곡 및 일일 추천이 자동 동기화됩니다"
        ]),
        ("二维码过期或扫码后无反应？", [
            "二維碼過期或掃碼後無反應？",
            "QR code expired or not responding?",
            "QRコードが期限切れ・反応しない場合は？",
            "QR 코드가 만료되었거나 반응이 없나요?"
        ]),
        ("点击「刷新二维码」重新获取；若受网络波动影响，可点击「粘贴 Cookie」直接完成登录。", [
            "點擊「重新整理二維碼」重新取得；若受網路波動影響，可點擊「貼上 Cookie」直接完成登入。",
            "Click Refresh QR to generate a new code, or use Paste Cookie as a direct fallback.",
            "「QR更新」で再生成するか、「Cookieを貼り付け」で直接ログインしてください。",
            "'QR 새로고침'을 누르거나 네트워크가 불안정할 때 '쿠키 붙여넣기'를 사용하세요."
        ]),
        ("如何手动获取 MUSIC_U Cookie？", [
            "如何手動取得 MUSIC_U Cookie？",
            "How do I copy the MUSIC_U Cookie manually?",
            "MUSIC_U Cookie を手動取得する方法は？",
            "MUSIC_U 쿠키를 수동으로 복사하는 방법은?"
        ]),
        ("点击「网页端」在浏览器登录网易云，按 F12 打开网络面板复制请求头中的完整 Cookie 后点击「粘贴 Cookie」。", [
            "點擊「網頁端」在瀏覽器登入網易雲，按 F12 開啟網路面板複製請求標頭中的完整 Cookie 後點擊「貼上 Cookie」。",
            "Open the web player, sign in, press F12 -> Network, copy the full Cookie header, and click Paste Cookie.",
            "Web版でログイン後、F12のNetworkからCookieヘッダをコピーして貼り付けてください。",
            "웹에서 로그인 후 F12 → Network에서 전체 Cookie 헤더를 복사해 붙여넣으세요."
        ]),
        ("推荐使用手机 QQ 或微信一键扫码，也支持粘贴 Cookie", [
            "推薦使用手機 QQ 或微信一鍵掃碼，也支援貼上 Cookie",
            "Scan QR with QQ or WeChat (recommended), or paste full Cookie",
            "QQ / WeChat のQRスキャンまたはCookie貼り付けに対応",
            "QQ 또는 위챗 QR 스캔(권장) 및 쿠키 붙여넣기 지원"
        ]),
        ("已同步「我喜欢」、个人歌单与高品/无损音质", [
            "已同步「我喜歡」、個人歌單與高品/無損音質",
            "Favorites, playlists & lossless audio quality synced",
            "お気に入り・歌単・ロスレス音質を同期済み",
            "좋아요, 개인 재생목록 및 무손실 음질 동기화됨"
        ]),
        ("登录后自动同步个人歌单与无损音质权益", [
            "登入後自動同步個人歌單與無損音質權益",
            "Playlists and lossless audio tier sync automatically after sign-in",
            "ログイン後にプレイリストと高音質設定が同期されます",
            "로그인 후 개인 재생목록과 무손실 음질이 자동 동기화됩니다"
        ]),
        ("粘贴 Cookie 提示缺少 qm_keyst 怎么办？", [
            "貼上 Cookie 提示缺少 qm_keyst 怎麼辦？",
            "Cookie paste says qm_keyst is missing?",
            "Cookieに qm_keyst が不足していると表示されたら？",
            "쿠키 붙여넣기 시 qm_keyst 누락 오류가 뜨나요?"
        ]),
        ("控制台 document.cookie 会隐藏敏感字段，建议优先使用「QQ 扫码登录」或「微信扫码登录」，或从 Network 请求头复制完整 Cookie。", [
            "控制台 document.cookie 會隱藏敏感欄位，建議優先使用「QQ 掃碼登入」或「微信掃碼登入」，或從 Network 請求標頭複製完整 Cookie。",
            "document.cookie hides HttpOnly fields. Prefer QQ / WeChat QR login, or copy the full Cookie header from DevTools Network.",
            "document.cookie は HttpOnly 項目を省略します。QRログインか Network ヘッダからのコピーをご利用ください。",
            "document.cookie는 HttpOnly 필드를 숨깁니다. QR 로그인을 쓰거나 Network 요청 헤더에서 전체 쿠키를 복사하세요."
        ]),
        ("二维码已失效或扫描超时？", [
            "二維碼已失效或掃描逾時？",
            "QR code expired or timed out?",
            "QRコードが期限切れ・タイムアウトしましたか？",
            "QR 코드가 만료되었거나 시간이 초과되었나요?"
        ]),
        ("点击「刷新二维码」重新生成即可；手机端确认后约 1–2 秒会自动保存登录状态。", [
            "點擊「重新整理二維碼」重新產生即可；手機端確認後約 1–2 秒會自動儲存登入狀態。",
            "Click Refresh QR for a fresh code. Session saves automatically 1–2 seconds after phone confirmation.",
            "「QR更新」を押して再生成してください。スマホ確認後1〜2秒で自動保存されます。",
            "'QR 새로고침'으로 다시 생성하세요. 모바일에서 확인 후 1~2초 내에 자동 저장됩니다."
        ]),
        ("无需登录即可搜索与试听 B 站纯音频流", [
            "無需登入即可搜尋與試聽 B 站純音訊串流",
            "Search and play Bilibili audio streams right away without signing in",
            "ログイン不要でBilibiliの音声検索と再生が可能です",
            "로그인 없이도 Bilibili 오디오 검색과 재생이 가능합니다"
        ]),
        ("可选登录：扫码或粘贴含 SESSDATA 的 Cookie 同步收藏夹", [
            "可選登入：掃碼或貼上含 SESSDATA 的 Cookie 同步收藏夾",
            "Optional sign-in: scan QR or paste Cookie with SESSDATA for favorites",
            "任意ログイン：QRまたは SESSDATA を含むCookieでお気に入り同期",
            "선택 로그인: QR 스캔 또는 SESSDATA 포함 쿠키로 즐겨찾기 동기화"
        ]),
        ("已同步个人收藏夹与专属音质档位", [
            "已同步個人收藏夾與專屬音質檔位",
            "Favorites and account audio tiers synced",
            "お気に入りフォルダと音質設定を同期済み",
            "개인 즐겨찾기 및 계정 음질 설정 동기화됨"
        ]),
        ("登录后可同步个人收藏夹，大会员解锁无损 FLAC 与杜比音轨", [
            "登入後可同步個人收藏夾，大會員解鎖無損 FLAC 與杜比音軌",
            "Sign in to sync favorites; VIP unlocks Lossless FLAC & Dolby audio",
            "ログインでお気に入り同期、VIPでFLAC/Dolby音質に対応",
            "로그인 시 즐겨찾기 동기화, VIP는 무손실 FLAC 및 돌비 음질 지원"
        ]),
        ("不登录 B 站账号可以听歌吗？", [
            "不登入 B 站帳號可以聽歌嗎？",
            "Can I listen to Bilibili without signing in?",
            "ログインなしで聴けますか？",
            "Bilibili 로그인 없이도 들을 수 있나요?"
        ]),
        ("可以。游客模式支持全站搜索与常规音质播放；登录账号后可读取收藏夹，大会员可开启无损 FLAC。", [
            "可以。訪客模式支援全站搜尋與一般音質播放；登入帳號後可讀取收藏夾，大會員可開啟無損 FLAC。",
            "Yes. Guest mode supports full search and standard audio; signing in adds favorites and VIP unlocks FLAC.",
            "はい。ゲストでも検索と通常再生が可能で、ログインするとお気に入り同期とFLACに対応します。",
            "네. 게스트 모드로 검색과 기본 재생이 가능하며 로그인 시 즐겨찾기와 FLAC을 지원합니다."
        ]),
        ("手动粘贴 Cookie 需要包含什么字段？", [
            "手動貼上 Cookie 需要包含什麼欄位？",
            "Which field is needed when pasting a Cookie?",
            "Cookie貼り付けに必要な項目は？",
            "쿠키 붙여넣기 시 어떤 필드가 필요한가요?"
        ]),
        ("在浏览器登录 bilibili.com 后按 F12，从网络请求头复制包含 SESSDATA 的完整 Cookie 字符串即可。", [
            "在瀏覽器登入 bilibili.com 後按 F12，從網路請求標頭複製包含 SESSDATA 的完整 Cookie 字串即可。",
            "Sign in to bilibili.com, press F12 -> Network, and copy the Cookie header containing SESSDATA.",
            "bilibili.com にログイン後、F12のNetworkから SESSDATA を含むCookieをコピーしてください。",
            "bilibili.com에 로그인 후 F12 → Network에서 SESSDATA가 포함된 전체 쿠키를 복사하세요."
        ]),
        ("Spotify 网页音频引擎已就绪", [
            "Spotify 網頁音訊引擎已就緒",
            "Spotify web audio engine ready",
            "Spotify Webオーディオエンジン準備完了",
            "Spotify 웹 오디오 엔진 준비됨"
        ]),
        ("点击启动内置登录窗口以初始化 Spotify 音频引擎", [
            "點擊啟動內建登入視窗以初始化 Spotify 音訊引擎",
            "Click to open the sign-in window and initialize the Spotify engine",
            "ログイン画面を開いて Spotify エンジンを初期化します",
            "로그인 창을 열어 Spotify 오디오 엔진을 초기화하세요"
        ]),
        ("已连接 Spotify 账号", [
            "已連線 Spotify 帳號",
            "Spotify account connected",
            "Spotify アカウントに接続済み",
            "Spotify 계정 연결됨"
        ]),
        ("在登录窗口登录 Spotify，或直接粘贴令牌 / sp_dc", [
            "在登入視窗登入 Spotify，或直接貼上權杖 / sp_dc",
            "Sign in to Spotify in the window, or paste your token / sp_dc",
            "ウィンドウで Spotify にログインするかトークン / sp_dc を貼り付け",
            "창에서 Spotify에 로그인하거나 토큰 / sp_dc를 붙여넣으세요"
        ]),
        ("令牌已同步，可加载歌单、收藏歌曲与完整曲库", [
            "權杖已同步，可載入歌單、收藏歌曲與完整曲庫",
            "Token synced — playlists, liked tracks & full catalog ready",
            "トークン同期済み・プレイリストと曲庫が利用可能",
            "토큰 동기화됨 · 재생목록과 전체 카탈로그 이용 가능"
        ]),
        ("登录后点击「同步网页令牌」即可同步个人歌单", [
            "登入後點擊「同步網頁權杖」即可同步個人歌單",
            "Click Sync Web Token after signing in to load your playlists",
            "ログイン後に「Webトークン同期」を押して歌単を同期します",
            "로그인 후 '웹 토큰 동기화'를 눌러 개인 재생목록을 불러오세요"
        ]),
        ("网页打不开或登录一直加载？", [
            "網頁打不開或登入一直載入？",
            "Sign-in page won't load or hangs?",
            "ログインページが開けない・読み込みが終わらない？",
            "로그인 페이지가 열리지 않거나 계속 로딩되나요?"
        ]),
        ("Spotify 需要可正常访问海外服务的网络环境，请确认系统代理已开启后再点击登录。", [
            "Spotify 需要可正常存取海外服務的網路環境，請確認系統代理已開啟後再點擊登入。",
            "Check your network or system proxy connection to open.spotify.com, then try again.",
            "Spotify への接続環境（システムプロキシ等）を確認してから再度お試しください。",
            "Spotify 접속이 가능한 네트워크/시스템 프록시 상태를 확인한 뒤 다시 시도하세요."
        ]),
        ("Free 与 Premium 账号有什么差异？", [
            "Free 與 Premium 帳號有什麼差異？",
            "Difference between Free and Premium accounts?",
            "Free と Premium アカウントの違いは？",
            "Free 계정과 Premium 계정의 차이는?"
        ]),
        ("Premium 账号支持完整曲库任意点播与高音质；Free 账号可浏览并同步歌单，部分点播受官方限制。", [
            "Premium 帳號支援完整曲庫任意點播與高音質；Free 帳號可瀏覽並同步歌單，部分點播受官方限制。",
            "Premium supports on-demand playback and high quality; Free can browse and sync playlists with official playback limits.",
            "Premiumはオンデマンド再生と高音質に対応。Freeは歌単同期可能ですが再生に公式制限があります。",
            "Premium은 온디맨드 재생과 고음질을 지원하며 Free 계정은 재생목록 동기화는 가능하나 일부 재생 제한이 있습니다."
        ]),
        ("支持本机文件夹、SMB 共享、WebDAV 与 Subsonic / Navidrome", [
            "支援本機資料夾、SMB 共用、WebDAV 與 Subsonic / Navidrome",
            "Supports local folders, SMB shares, WebDAV & Subsonic / Navidrome",
            "ローカルフォルダ・SMB・WebDAV・Subsonic / Navidrome に対応",
            "로컬 폴더, SMB 공유, WebDAV 및 Subsonic / Navidrome 지원"
        ]),
        ("已添加本地或网络音乐源", [
            "已新增本機或網路音樂來源",
            "Configured local/NAS sources:",
            "追加済みローカル・NASソース:",
            "추가된 로컬/NAS 소스:"
        ]),
        ("选择一个本机音乐文件夹，或添加局域网 NAS 网络源", [
            "選擇一個本機音樂資料夾，或新增區域網路 NAS 網路來源",
            "Pick a local music folder or add a LAN NAS source",
            "ローカルの音楽フォルダを選択するかNASを追加してください",
            "로컬 음악 폴더를 선택하거나 NAS 네트워크 소스를 추가하세요"
        ]),
        ("本地曲库已就绪，支持内嵌与外挂歌词自动匹配", [
            "本機曲庫已就緒，支援內嵌與外掛歌詞自動配對",
            "Local library ready with embedded & external lyrics matching",
            "ローカル曲庫準備完了・内蔵/外部歌詞の自動一致に対応",
            "로컬 보관함 준비됨 · 내장 및 외부 가사 자동 매칭 지원"
        ]),
        ("正在扫描音频标签与封面元数据...", [
            "正在掃描音訊標籤與封面中繼資料...",
            "Scanning audio tags and artwork metadata...",
            "音声タグとアートワークをスキャン中...",
            "오디오 태그 및 앨범 아트 메타데이터 스캔 중..."
        ]),
        ("添加目录后自动索引 FLAC / ALAC / WAV / MP3 等音频文件", [
            "新增目錄後自動索引 FLAC / ALAC / WAV / MP3 等音訊檔案",
            "Automatically indexes FLAC, ALAC, WAV, MP3 and more once added",
            "フォルダ追加後に FLAC / ALAC / WAV / MP3 を自動インデックス",
            "폴더 추가 후 FLAC / ALAC / WAV / MP3 파일을 자동으로 색인합니다"
        ]),
        ("外挂歌词放在独立目录怎么关联？", [
            "外掛歌詞放在獨立目錄怎麼關聯？",
            "How do I link an external lyrics folder?",
            "別フォルダの外部歌詞を紐付けるには？",
            "별도 폴더의 외부 가사를 연결하려면?"
        ]),
        ("在下方点击「添加歌词库目录」，选择存放 .lrc / .ttml 歌词的文件夹即可自动按曲名匹配。", [
            "在下方點擊「新增歌詞庫目錄」，選擇存放 .lrc / .ttml 歌詞的資料夾即可自動按曲名配對。",
            "Click Add Lyrics Folder below and pick your .lrc / .ttml directory for automatic track matching.",
            "下の「歌詞フォルダを追加」から .lrc / .ttml 保存先を選ぶと自動で一致します。",
            "아래 '가사 폴더 추가'에서 .lrc / .ttml 폴더를 선택하면 곡명에 따라 자동 매칭됩니다."
        ]),
        ("目录新增歌曲后没有出现？", [
            "目錄新增歌曲後沒有出現？",
            "New tracks not showing up yet?",
            "追加した曲が表示されない場合は？",
            "새로 추가한 노래가 목록에 안 보이나요?"
        ]),
        ("点击下方「重新扫描曲库」即可快速刷新增量曲目与专辑封面。", [
            "點擊下方「重新掃描曲庫」即可快速重新整理增量曲目與專輯封面。",
            "Click Rescan Library below to quickly index newly added tracks and covers.",
            "下の「ライブラリ再スキャン」で新しい曲とジャケットを更新できます。",
            "아래 '보관함 다시 스캔'을 눌러 새로 추가된 곡과 커버를 빠르게 갱신하세요."
        ]),
        ("已启用 Windows 系统媒体会话监听 (SMTC)", [
            "已啟用 Windows 系統媒體工作階段監聽 (SMTC)",
            "Windows media session listener (SMTC) active",
            "Windows メディアセッション監視 (SMTC) 有効",
            "Windows 시스템 미디어 세션 감지(SMTC) 활성화됨"
        ]),
        ("在任意桌面播放器或浏览器中开始播放音乐", [
            "在任意桌面播放器或瀏覽器中開始播放音樂",
            "Start playing music in any desktop player or browser",
            "任意のデスクトッププレーヤーまたはブラウザで再生してください",
            "데스크톱 플레이어나 브라우저에서 음악을 재생하세요"
        ]),
        ("正在实时同步曲目信息、逐字歌词与音频可视化", [
            "正在即時同步曲目資訊、逐字歌詞與音訊視覺化",
            "Syncing live track metadata, lyrics & audio visualizer",
            "曲情報・逐字歌詞・ビジュアライザーをリアルタイム同期中",
            "곡 정보, 실시간 가사 및 오디오 비주얼라이저 동기화 중"
        ]),
        ("检测到外部播放后自动展示封面、逐字歌词与频谱", [
            "偵測到外部播放後自動展示封面、逐字歌詞與頻譜",
            "Artwork, synced lyrics & spectrum appear automatically on playback",
            "外部再生を検出するとジャケット・歌詞・スペクトラムを自動表示",
            "외부 재생 감지 시 커버, 실시간 가사 및 스펙트럼이 자동 표시됩니다"
        ]),
        ("为什么没有检测到正在播放的软件？", [
            "為什麼沒有偵測到正在播放的軟體？",
            "Why isn't my external player detected?",
            "再生中のアプリが検出されない場合は？",
            "재생 중인 외부 앱이 감지되지 않는 이유는?"
        ]),
        ("请确认外部播放器已开启 Windows 系统媒体控制 (SMTC)，并处于正在播放状态。", [
            "請確認外部播放器已開啟 Windows 系統媒體控制 (SMTC)，並處於正在播放狀態。",
            "Ensure Windows Media Controls (SMTC) is enabled in your player and playback is active.",
            "外部プレーヤーの Windows メディアコントロール (SMTC) が有効で再生中か確認してください。",
            "외부 플레이어에서 Windows 미디어 제어(SMTC)가 켜져 있고 현재 재생 중인지 확인하세요."
        ]),
        ("查看登录引导", [
            "檢視登入引導",
            "Sign-In Guide",
            "ログインガイド",
            "로그인 안내 보기"
        ]),
        ("查看配置引导", [
            "檢視設定引導",
            "Setup Guide",
            "設定ガイド",
            "설정 안내 보기"
        ]),
        ("步骤 1 已就绪（原装客户端已连接） · 步骤 2：点击下方粘贴授权令牌以同步云端歌单与收藏", [
            "步驟 1 已就緒（原裝用戶端已連線） · 步驟 2：點擊下方貼上授權權杖以同步雲端歌單與收藏",
            "Step 1 Ready (Official app connected) · Step 2: Paste your token below to sync cloud playlists",
            "ステップ1完了（公式アプリ接続済み）・ステップ2：下のボタンからトークンを貼り付けて同期",
            "1단계 완료(공식 앱 연결됨) · 2단계: 아래에서 토큰을 붙여넣어 클라우드 재생목록을 동기화하세요"
        ]),
        ("步骤 1：先在原装客户端登录并播放 1 秒 · 步骤 2：粘贴授权令牌以同步云端歌单与收藏", [
            "步驟 1：先在原裝用戶端登入並播放 1 秒 · 步驟 2：貼上授權權杖以同步雲端歌單與收藏",
            "Step 1: Sign in & play 1s in the official app · Step 2: Paste your token to sync cloud playlists",
            "ステップ1：公式アプリで1秒再生 ・ステップ2：トークンを貼り付けてクラウド歌単を同期",
            "1단계: 공식 앱에서 로그인 후 1초 재생 · 2단계: 토큰을 붙여넣어 클라우드 재생목록 동기화"
        ]),
        ("如需查看完整三步配置引导或故障排查，可点击右侧按钮直接进入「音源与账号登录」。", [
            "如需檢視完整三步設定引導或故障排查，可點擊右側按鈕直接進入「音源與帳號登入」。",
            "Click Setup Guide on the right to open Sources & Accounts with full 3-step instructions.",
            "詳細な3ステップ手順とFAQは右の「設定ガイド」から確認できます。",
            "전체 3단계 안내와 문제 해결은 오른쪽 '설정 안내 보기'에서 확인할 수 있습니다."
        ]),
        ("登录网易云音乐账号", [
            "登入網易雲音樂帳號",
            "Sign In to NetEase Cloud Music",
            "NetEase Cloud Music にログイン",
            "NetEase Cloud Music 로그인"
        ]),
        ("支持手机扫码或粘贴 Cookie，登录后自动同步自建与收藏歌单、红心歌曲与每日推荐。", [
            "支援手機掃碼或貼上 Cookie，登入後自動同步自建與收藏歌單、紅心歌曲與每日推薦。",
            "Scan QR or paste Cookie to automatically sync your playlists, liked songs, and daily picks.",
            "QRコードまたはCookieでログインすると歌単・お気に入り・おすすめが自動同期されます。",
            "QR 스캔 또는 쿠키로 로그인하면 재생목록, 좋아요 곡 및 일일 추천이 자동 동기화됩니다."
        ]),
        ("登录 QQ 音乐账号", [
            "登入 QQ 音樂帳號",
            "Sign In to QQ Music",
            "QQ Music にログイン",
            "QQ Music 로그인"
        ]),
        ("支持 QQ / 微信扫码登录或粘贴完整 Cookie，登录后自动同步「我喜欢」与个人歌单。", [
            "支援 QQ / 微信掃碼登入或貼上完整 Cookie，登入後自動同步「我喜歡」與個人歌單。",
            "Sign in via QQ / WeChat QR or paste Cookie to sync your Favorites and playlists.",
            "QQ / WeChat QRまたはCookieでログインするとお気に入りと歌単が同期されます。",
            "QQ / 위챗 QR 로그인 또는 쿠키로 로그인하면 좋아요 및 개인 재생목록이 동기화됩니다."
        ]),
        ("前往扫码登录", [
            "前往掃碼登入",
            "Scan QR to Sign In",
            "QRログインへ",
            "QR 로그인으로 이동"
        ]),
        ("登录 B 站账号以同步收藏夹", [
            "登入 B 站帳號以同步收藏夾",
            "Sign In to Bilibili to Sync Favorites",
            "Bilibili にログインしてお気に入りを同期",
            "Bilibili 로그인으로 즐겨찾기 동기화"
        ]),
        ("游客模式可继续浏览与搜索；登录 B 站账号后可同步个人收藏夹并解锁更高音质。", [
            "訪客模式可繼續瀏覽與搜尋；登入 B 站帳號後可同步個人收藏夾並解鎖更高音質。",
            "Guest browsing remains available; sign in to sync your Bilibili favorites and higher audio quality.",
            "ゲストでも検索・再生可能です。ログインするとお気に入り同期と高音質が利用できます。",
            "게스트 모드로 계속 탐색할 수 있으며, 로그인 시 즐겨찾기 동기화와 고음질이 활성화됩니다."
        ]),
        ("刷新歌单", [
            "重新整理歌單",
            "Refresh Playlists",
            "プレイリストを更新",
            "재생목록 새로고침"
        ]),
        ("清除歌单缓存", [
            "清除歌單快取",
            "Clear Playlist Cache",
            "プレイリストキャッシュ消去",
            "재생목록 캐시 지우기"
        ]),
        ("正在刷新歌单，请稍候…", [
            "正在重新整理歌單，請稍候…",
            "Refreshing playlists, please wait…",
            "プレイリストを更新しています…",
            "재생목록을 새로고침하는 중입니다…"
        ]),
        ("刷新过于频繁，请稍候再试（已规避风控）", [
            "重新整理過於頻繁，請稍候再試（已規避風控）",
            "Refreshing too frequently, please wait a moment (rate-limit protection)",
            "更新が頻繁すぎます。しばらくしてから再試行してください（制限回避）",
            "새로고침이 너무 잦습니다. 잠시 후 다시 시도해 주세요 (요청 제한 보호)"
        ]),
        ("已清除歌单缓存，正在重新拉取…", [
            "已清除歌單快取，正在重新拉取…",
            "Playlist cache cleared, refetching…",
            "プレイリストのキャッシュを消去しました。再取得しています…",
            "재생목록 캐시를 지웠습니다. 다시 불러오는 중…"
        ]),
        ("请先登录当前音乐源账号后再刷新歌单", [
            "請先登入目前音樂來源帳號後再重新整理歌單",
            "Sign in to the current music source before refreshing playlists",
            "プレイリストを更新するには現在の音源アカウントにログインしてください",
            "재생목록을 새로고침하려면 현재 음악 소스 계정에 먼저 로그인하세요"
        ]),
        ("正在刷新当前歌单曲目…", [
            "正在重新整理目前歌單曲目…",
            "Refreshing current playlist tracks…",
            "現在のプレイリストの曲目を更新しています…",
            "현재 재생목록 트랙을 새로고침하는 중…"
        ]),
        // --- Plugins & Extensions (Phase 1b) ---
        ("插件与扩展", ["外掛與擴充功能", "Plugins & Extensions", "プラグインと拡張機能", "플러그인 및 확장"]),
        ("插件", ["外掛", "Plugins", "プラグイン", "플러그인"]),
        ("安全模式已旁路", ["安全模式已略過", "Bypassed in Safe Mode", "セーフモードでバイパス", "안전 모드에서 우회됨"]),
        ("安全模式已启用", ["安全模式已啟用", "Safe Mode Active", "セーフモード有効", "안전 모드 활성화됨"]),
        ("安全模式已激活", ["安全模式已啟用", "Safe Mode Active", "セーフモード有効", "안전 모드 활성화됨"]),
        ("本次通过 --safe-mode 启动参数进入安全模式", [
            "本次透過 --safe-mode 啟動參數進入安全模式",
            "Started in Safe Mode via the --safe-mode flag",
            "--safe-mode 引数によりセーフモードで起動しました",
            "--safe-mode 플래그로 안전 모드에서 시작됨"
        ]),
        ("第三方插件", ["第三方外掛", "Third-party plugins", "サードパーティ製プラグイン", "서드파티 플러그인"]),
        ("自定义着色器", ["自訂著色器", "Custom shaders", "カスタムシェーダー", "사용자 지정 셰이더"]),
        ("自定义歌词页", ["自訂歌詞頁", "Custom lyrics pages", "カスタム歌詞ページ", "사용자 지정 가사 페이지"]),
        ("原生 DSP", ["原生 DSP", "Native DSP", "ネイティブ DSP", "네이티브 DSP"]),
        ("第三方扩展", ["第三方擴充功能", "Third-party extensions", "サードパーティ拡張機能", "서드파티 확장"]),
        ("未安装插件", ["未安裝外掛", "No plugins installed", "プラグイン未インストール", "설치된 플러그인 없음"]),
        ("导入与管理", ["匯入與管理", "Import & Manage", "インポートと管理", "가져오기 및 관리"]),
        ("输入插件 .js / .amtheme.json / plugin.json 链接…", [
            "輸入外掛 .js / .amtheme.json / plugin.json 連結…",
            "Enter plugin .js / .amtheme.json / plugin.json URL…",
            "プラグインの .js / .amtheme.json / plugin.json URL を入力…",
            "플러그인 .js / .amtheme.json / plugin.json URL 입력…"
        ]),
        ("在线导入", ["線上匯入", "Import URL", "URL から追加", "URL 가져오기"]),
        ("导入中…", ["匯入中…", "Importing…", "インポート中…", "가져오는 중…"]),
        ("导入文件", ["匯入檔案", "Import File", "ファイルを選択", "파일 가져오기"]),
        ("导入文件夹", ["匯入資料夾", "Import Folder", "フォルダを選択", "폴더 가져오기"]),
        ("扫描中…", ["掃描中…", "Scanning…", "スキャン中…", "스캔 중…"]),
        ("打开目录", ["開啟目錄", "Open Folder", "フォルダを開く", "폴더 열기"]),
        ("正在校验并导入插件…", ["正在驗證並匯入外掛…", "Validating and importing plugin…", "プラグインを検証してインポート中…", "플러그인 확인 및 가져오는 중…"]),
        ("正在扫描插件目录…", ["正在掃描外掛目錄…", "Scanning plugins directory…", "プラグインフォルダをスキャン中…", "플러그인 폴더 스캔 중…"]),
        ("支持导入 .js 脚本、.amtheme.json 主题与包含 plugin.json 的插件目录。子进程与原生 DSP 插件需手动信任后才会运行。", [
            "支援匯入 .js 指令碼、.amtheme.json 主題與包含 plugin.json 的外掛目錄。子程序與原生 DSP 外掛需手動信任後才會執行。",
            "Supports .js scripts, .amtheme.json themes, and plugin directories with plugin.json. Subprocess and native DSP plugins require explicit trust.",
            ".js スクリプト、.amtheme.json テーマ、plugin.json を含むフォルダに対応。サブプロセスとネイティブ DSP は信頼の許可が必要です。",
            ".js 스크립트, .amtheme.json 테마 및 plugin.json 포함 폴더를 지원합니다. 하위 프로세스 및 네이티브 DSP 플러그인은 신뢰가 필요합니다."
        ]),
        ("已安装插件", ["已安裝外掛", "Installed Plugins", "インストール済みプラグイン", "설치된 플러그인"]),
        ("点击上方「导入文件」「导入文件夹」，或粘贴插件链接即可安装。", [
            "點擊上方「匯入檔案」「匯入資料夾」，或貼上外掛連結即可安裝。",
            "Use Import File, Import Folder, or paste a plugin URL above to install.",
            "上の「ファイルを選択」「フォルダを選択」または URL の貼り付けでインストールできます。",
            "위의 파일/폴더 가져오기 또는 플러그인 URL 붙여넣기로 설치하세요."
        ]),
        ("已启用", ["已啟用", "Enabled", "有効", "활성화됨"]),
        ("已停用", ["已停用", "Disabled", "無効", "비활성화됨"]),
        ("安全模式旁路", ["安全模式略過", "Safe Mode", "セーフモード", "안전 모드"]),
        ("待信任", ["待信任", "Awaiting Trust", "信頼待ち", "신뢰 대기"]),
        ("已熔断", ["已熔斷", "Tripped", "停止中", "차단됨"]),
        ("清单无效", ["清單無效", "Invalid Manifest", "マニフェスト不正", "잘못된 매니페스트"]),
        ("音源", ["音源", "Source", "音源", "음원"]),
        ("转换", ["轉換", "Transform", "変換", "변환"]),
        ("评论", ["評論", "Comments", "コメント", "댓글"]),
        ("扩展", ["擴充", "Hooks", "拡張", "확장"]),
        ("主题", ["主題", "Theme", "テーマ", "테마"]),
        ("预设", ["預設", "Preset", "プリセット", "프리셋"]),
        ("着色器", ["著色器", "Shader", "シェーダー", "셰이더"]),
        ("画布歌词", ["畫布歌詞", "Canvas Lyrics", "キャンバス歌詞", "캔버스 가사"]),
        ("网页歌词", ["網頁歌詞", "Web Lyrics", "Web 歌詞", "웹 가사"]),
        ("展开设置", ["展開設定", "Show Settings", "設定を開く", "설정 펼치기"]),
        ("收起设置", ["收合設定", "Hide Settings", "設定を閉じる", "설정 접기"]),
        ("信任此插件", ["信任此外掛", "Trust Plugin", "信頼する", "플러그인 신뢰"]),
        ("重置熔断", ["重設熔斷", "Reset Breaker", "リセット", "차단 초기화"]),
        ("重载", ["重載", "Reload", "再読み込み", "다시 로드"]),
        ("移除", ["移除", "Remove", "削除", "제거"]),
        ("插件设置", ["外掛設定", "Plugin Settings", "プラグイン設定", "플러그인 설정"]),
        ("已加密保存", ["已加密儲存", "Encrypted", "暗号化済み", "암호화 저장됨"]),
        ("保存", ["儲存", "Save", "保存", "저장"]),
        ("选择目录", ["選擇目錄", "Choose Folder", "フォルダ選択", "폴더 선택"]),
        ("未选择目录", ["未選擇目錄", "No folder selected", "未選択", "선택된 폴더 없음"]),
        ("无可用选项", ["無可用選項", "No options", "選択肢なし", "옵션 없음"]),
        ("执行", ["執行", "Run", "実行", "실행"]),
        ("输入文本，按 Enter 保存…", ["輸入文字，按 Enter 儲存…", "Enter text, press Enter to save…", "テキストを入力し Enter で保存…", "텍스트 입력 후 Enter로 저장…"]),
        ("输入密钥（Windows DPAPI 加密保存）", ["輸入金鑰（Windows DPAPI 加密儲存）", "Enter secret (stored encrypted via DPAPI)", "シークレットを入力（DPAPI 暗号化）", "시크릿 입력 (Windows DPAPI 암호화)"]),
        ("配置已保存", ["設定已儲存", "Settings saved", "設定を保存しました", "설정이 저장되었습니다"]),
        ("密钥已加密保存", ["金鑰已加密儲存", "Secret saved securely", "シークレットを暗号化保存しました", "시크릿이 안전하게 저장되었습니다"]),
        ("已清除已保存的密钥", ["已清除已儲存的金鑰", "Saved secret cleared", "保存済みシークレットを消去しました", "저장된 시크릿이 삭제되었습니다"]),
        ("请先输入密钥内容", ["請先輸入金鑰內容", "Enter a secret value first", "シークレットを入力してください", "먼저 시크릿 값을 입력하세요"]),
        ("已清除目录路径", ["已清除目錄路徑", "Folder path cleared", "フォルダパスを消去しました", "폴더 경로가 지워졌습니다"]),
        ("已启用插件", ["已啟用外掛", "Plugin enabled", "プラグインを有効にしました", "플러그인이 활성화되었습니다"]),
        ("已停用插件", ["已停用外掛", "Plugin disabled", "プラグインを無効にしました", "플러그인이 비활성화되었습니다"]),
        ("已信任此插件", ["已信任此外掛", "Plugin trusted", "プラグインを信頼しました", "플러그인을 신뢰했습니다"]),
        ("已重置插件熔断状态", ["已重設外掛熔斷狀態", "Circuit breaker reset", "サーキットブレーカーをリセットしました", "회로 차단기가 초기화되었습니다"]),
        ("已移除插件", ["已移除外掛", "Plugin removed", "プラグインを削除しました", "플러그인이 제거되었습니다"]),
    ];

    let mut map = HashMap::with_capacity(entries.len() * 2);
    for &(k, v) in entries {
        map.insert(k, v);
    }
    map
});

fn pick(lang: ResolvedLang, choices: [&'static str; 4]) -> &'static str {
    match lang.idx() {
        Some(i) => choices[i],
        None => choices[0],
    }
}

fn contains_cjk(s: &str) -> bool {
    s.chars().any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c))
}

/// Translates known AM Light UI strings and parameterized UI templates into the active language.
/// Zero-cost (`Cow::Borrowed`) when language is Simplified Chinese or when text contains no CJK
/// or is user/media metadata (song titles, artist names, album titles, lyrics) not in the UI table.
pub fn translate_ui_text<'a>(input: &'a str) -> Cow<'a, str> {
    let lang = active_resolved_language();
    translate_ui_text_for(input, lang)
}

pub fn translate_ui_text_for<'a>(input: &'a str, lang: ResolvedLang) -> Cow<'a, str> {
    if lang == ResolvedLang::ZhCn || input.is_empty() || !contains_cjk(input) {
        return Cow::Borrowed(input);
    }

    if let Some(&vals) = EXACT_TABLE.get(input) {
        return Cow::Borrowed(pick(lang, vals));
    }

    // Shelf headings with trailing ` ›`
    if let Some(stem) = input.strip_suffix(" ›") {
        if let Some(&vals) = EXACT_TABLE.get(stem) {
            return Cow::Owned(format!("{} ›", pick(lang, vals)));
        }
    }

    // O(1) first-char fast reject for media metadata (CJK song titles, artists, albums, lyrics)
    // before scanning parameterized UI prefixes (~10x faster on En/Ja/Ko/ZhTw locales!).
    let has_mid_dot = input.contains(" · ");
    let may_match_prefix = matches!(
        input.chars().next(),
        Some(
            '待' | '偏' | '一' | '房' | '主' | '邀' | '私' | '黑' | '实' | '播' | '前'
                | '声' | 'F' | '自' | '垂' | '当' | '源' | '正' | 'A' | '个' | '“'
                | '词' | '静' | '已' | '界' | '歌' | '背' | '艺' | 'D' | '检' | '发' | '版'
                | '出' | '预' | '会' | '命' | '切' | 'P' | '查' | '专' | '单' | '现' | '合' | '参'
                | '剩' | '定' | '本' | 'B' | '扫' | '获' | '验' | '推' | '同' | '被' | '虚' | '跟'
                | '多' | 'S' | '设' | '未' | '后' | '网' | '连' | '等' | '锁' | '看' | '目' | '尚'
                | '生' | '轮' | '管' | '匹' | '导' | '刷' | '0'..='9'
        )
    );
    if !may_match_prefix && !has_mid_dot {
        return Cow::Borrowed(input);
    }

    // Parameterized AM Light UI format templates (strictly preserving track/artist/playlist names!)
    if let Some(rest) = input.strip_prefix("查看全部 (") {
        if let Some(cnt) = rest.strip_suffix(") ›") {
            if !cnt.is_empty() && cnt.chars().all(|c| c.is_ascii_digit()) {
                return Cow::Owned(match lang {
                    ResolvedLang::ZhTw => format!("查看全部 ({cnt}) ›"),
                    ResolvedLang::En => format!("See All ({cnt}) ›"),
                    ResolvedLang::Ja => format!("すべて表示 ({cnt}) ›"),
                    ResolvedLang::Ko => format!("모두 보기 ({cnt}) ›"),
                    ResolvedLang::ZhCn => input.to_string(),
                });
            }
        }
    }
    if let Some(body) = input.strip_suffix(')') {
        if let Some((cat, cnt)) = body.rsplit_once(" (") {
            if !cnt.is_empty()
                && cnt.chars().all(|c| c.is_ascii_digit())
                && matches!(
                    cat,
                    "专辑" | "单曲与 EP" | "现场专辑" | "合辑" | "参与作品"
                )
            {
                if let Some(&vals) = EXACT_TABLE.get(cat) {
                    return Cow::Owned(format!("{} ({cnt})", pick(lang, vals)));
                }
            }
        }
    }
    if let Some(rest) = input.strip_prefix("已刷新歌单（共 ") {
        if let Some(cnt) = rest.strip_suffix(" 个）") {
            if !cnt.is_empty() && cnt.chars().all(|c| c.is_ascii_digit()) {
                return Cow::Owned(match lang {
                    ResolvedLang::ZhTw => format!("已重新整理歌單（共 {cnt} 個）"),
                    ResolvedLang::En => format!("Playlists refreshed ({cnt} total)"),
                    ResolvedLang::Ja => format!("プレイリストを更新しました（計 {cnt} 件）"),
                    ResolvedLang::Ko => format!("재생목록을 새로고침했습니다 (총 {cnt}개)"),
                    ResolvedLang::ZhCn => input.to_string(),
                });
            }
        }
    }
    if let Some(rest) = input.strip_prefix("刷新歌单失败：") {
        let p = pick(
            lang,
            [
                "重新整理歌單失敗：",
                "Failed to refresh playlists: ",
                "プレイリストの更新に失敗しました：",
                "재생목록 새로고침 실패: ",
            ],
        );
        return Cow::Owned(format!("{p}{rest}"));
    }
    if let Some(rest) = input.strip_prefix("待播清单 (") {
        let p = pick(lang, ["待播清單 (", "Up Next (", "再生キュー (", "재생 대기열 ("]);
        return Cow::Owned(format!("{p}{rest}"));
    }
    if let Some(rest) = input.strip_prefix("偏好设置 (") {
        let p = pick(lang, ["偏好設定 (", "Preferences (", "環境設定 (", "환경설정 ("]);
        return Cow::Owned(format!("{p}{rest}"));
    }
    if let Some(rest) = input.strip_prefix("一起听 · ") {
        let p = pick(lang, ["一起聽 · ", "Together · ", "一緒に聴く · ", "함께 듣기 · "]);
        return Cow::Owned(format!("{p}{rest}"));
    }
    if let Some(rest) = input.strip_prefix("房间号：") {
        let p = pick(lang, ["房間號：", "Room ID: ", "ルームID：", "방 ID: "]);
        return Cow::Owned(format!("{p}{rest}"));
    }
    if let Some(rest) = input.strip_prefix("房间共享队列 (") {
        let p = pick(lang, ["房間共享佇列 (", "Shared Queue (", "共有キュー (", "공유 대기열 ("]);
        return Cow::Owned(format!("{p}{rest}"));
    }
    if let Some(rest) = input.strip_prefix("主动邀请互关好友 (") {
        let p = pick(lang, ["主動邀請互關好友 (", "Invite Mutual Friends (", "相互フォローを招待 (", "맞팔 친구 초대 ("]);
        return Cow::Owned(format!("{p}{rest}"));
    }
    if let Some(rest) = input.strip_prefix("邀请互关好友加入当前房间 (") {
        let p = pick(lang, ["邀請互關好友加入目前房間 (", "Invite Friends to Room (", "友達をルームに招待 (", "현재 방에 맞팔 초대 ("]);
        return Cow::Owned(format!("{p}{rest}"));
    }
    if let Some(rest) = input.strip_prefix("私信邀请 (") {
        let p = pick(lang, ["私訊邀請 (", "Inbox Invites (", "DM 招待 (", "받은 초대 ("]);
        return Cow::Owned(format!("{p}{rest}"));
    }
    if let Some(rest) = input.strip_prefix("黑胶 SVIP Lv.") {
        let p = pick(lang, ["黑膠 SVIP Lv.", "SVIP Lv.", "SVIP Lv.", "SVIP Lv."]);
        return Cow::Owned(format!("{p}{rest}"));
    }
    if let Some(rest) = input.strip_prefix("黑胶 VIP Lv.") {
        let p = pick(lang, ["黑膠 VIP Lv.", "VIP Lv.", "VIP Lv.", "VIP Lv."]);
        return Cow::Owned(format!("{p}{rest}"));
    }
    if let Some(rest) = input.strip_prefix("实时双向同步中 · ") {
        let p = pick(lang, ["即時雙向同步中 · ", "Live Sync Active · ", "双方向同期中 · ", "실시간 동기화 중 · "]);
        return Cow::Owned(format!("{p}{rest}"));
    }
    if let Some(rest) = input.strip_prefix("播放音量  ") {
        let p = pick(lang, ["播放音量  ", "Volume  ", "音量  ", "음량  "]);
        return Cow::Owned(format!("{p}{rest}"));
    }
    if let Some(rest) = input.strip_prefix("剩余 ") {
        let p = pick(lang, ["剩餘 ", "Left ", "残り ", "남음 "]);
        return Cow::Owned(format!("{p}{rest}"));
    }
    if let Some(rest) = input.strip_prefix("定时关闭已开启：") {
        if let Some(mins) = rest.strip_suffix(" 分钟后暂停播放") {
            return Cow::Owned(match lang {
                ResolvedLang::ZhTw => format!("定時關閉已開啟：{mins} 分鐘後暫停播放"),
                ResolvedLang::En => format!("Sleep timer active: pausing in {mins} min"),
                ResolvedLang::Ja => format!("スリープタイマー開始：{mins}分後に一時停止"),
                ResolvedLang::Ko => format!("취침 타이머 시작: {mins}분 후 일시정지"),
                ResolvedLang::ZhCn => input.to_string(),
            });
        }
    }
    if let Some(rest) = input.strip_prefix("本地/NAS · ") {
        if let Some(n) = rest.strip_suffix(" 个源") {
            return Cow::Owned(match lang {
                ResolvedLang::ZhTw => format!("本地/NAS · {n} 個來源"),
                ResolvedLang::En => format!("Local/NAS · {n} sources"),
                ResolvedLang::Ja => format!("ローカル/NAS · {n}件"),
                ResolvedLang::Ko => format!("로컬/NAS · 소스 {n}개"),
                ResolvedLang::ZhCn => input.to_string(),
            });
        }
    }
    if let Some(rest) = input.strip_prefix("已配置 ") {
        if let Some(n) = rest.strip_suffix(" 个音乐源") {
            return Cow::Owned(match lang {
                ResolvedLang::ZhTw => format!("已設定 {n} 個音樂來源"),
                ResolvedLang::En => format!("{n} music sources configured"),
                ResolvedLang::Ja => format!("{n}件の音源を設定済み"),
                ResolvedLang::Ko => format!("음악 소스 {n}개 설정됨"),
                ResolvedLang::ZhCn => input.to_string(),
            });
        }
    }
    if let Some(rest) = input.strip_prefix("正在播放所选的 ") {
        if let Some(n) = rest.strip_suffix(" 首本地音频") {
            return Cow::Owned(match lang {
                ResolvedLang::ZhTw => format!("正在播放所選的 {n} 首本地音訊"),
                ResolvedLang::En => format!("Playing {n} selected local audio tracks"),
                ResolvedLang::Ja => format!("選択したローカル音声 {n} 曲を再生中"),
                ResolvedLang::Ko => format!("선택한 로컬 오디오 {n}곡 재생 중"),
                ResolvedLang::ZhCn => input.to_string(),
            });
        }
    }
    if let Some(rest) = input.strip_prefix("B 站 · ") {
        let p = pick(lang, ["B 站 · ", "Bilibili · ", "Bilibili · ", "Bilibili · "]);
        return Cow::Owned(format!("{p}{rest}"));
    }
    if let Some(rest) = input.strip_prefix("B 站音频音质已设为：") {
        let q = translate_ui_text_for(rest, lang);
        let p = pick(lang, ["B 站音訊音質已設為：", "Bilibili audio quality: ", "Bilibili 音質設定：", "Bilibili 오디오 음질: "]);
        return Cow::Owned(format!("{p}{q}"));
    }
    if let Some(rest) = input.strip_prefix("B 站音频 CDN 偏好已设为：") {
        let pref = translate_ui_text_for(rest, lang);
        let p = pick(lang, ["B 站音訊 CDN 偏好已設為：", "Bilibili CDN preference: ", "Bilibili CDN 設定：", "Bilibili CDN 설정: "]);
        return Cow::Owned(format!("{p}{pref}"));
    }
    if let Some(rest) = input.strip_prefix("Spotify 音质偏好已设为：") {
        let q = translate_ui_text_for(rest, lang);
        let p = pick(lang, ["Spotify 音質偏好已設為：", "Spotify audio quality: ", "Spotify 音質設定：", "Spotify 오디오 음질: "]);
        return Cow::Owned(format!("{p}{q}"));
    }
    if let Some(rest) = input.strip_prefix("已保存 B 站账号：") {
        let p = pick(lang, ["已儲存 B 站帳號：", "Saved Bilibili account: ", "保存済み Bilibili アカウント：", "저장된 Bilibili 계정: "]);
        return Cow::Owned(format!("{p}{rest}"));
    }
    if let Some(rest) = input.strip_prefix("扫描本地/NAS 音乐库失败: ") {
        let p = pick(lang, ["掃描本地/NAS 音樂庫失敗: ", "Local/NAS scan failed: ", "ローカル/NASスキャン失敗: ", "로컬/NAS 스캔 실패: "]);
        return Cow::Owned(format!("{p}{rest}"));
    }
    if let Some(rest) = input.strip_prefix("获取 B 站音频主页失败: ") {
        let p = pick(lang, ["取得 B 站音訊首頁失敗: ", "Failed to load Bilibili Home: ", "Bilibili ホーム取得失敗: ", "Bilibili 홈 불러오기 실패: "]);
        return Cow::Owned(format!("{p}{rest}"));
    }
    if let Some(rest) = input.strip_prefix("获取 B 站声音电台失败: ") {
        let p = pick(lang, ["取得 B 站聲音電台失敗: ", "Failed to load Bilibili Radio: ", "Bilibili ラジオ取得失敗: ", "Bilibili 라디오 불러오기 실패: "]);
        return Cow::Owned(format!("{p}{rest}"));
    }
    if let Some(rest) = input.strip_prefix("获取本地随机漫游失败: ") {
        let p = pick(lang, ["取得本地隨機漫遊失敗: ", "Failed to load local shuffle radio: ", "ローカルシャッフル取得失敗: ", "로컬 셔플 라디오 불러오기 실패: "]);
        return Cow::Owned(format!("{p}{rest}"));
    }
    if let Some(rest) = input.strip_prefix("验证 B 站账号失败: ") {
        let p = pick(lang, ["驗證 B 站帳號失敗: ", "Bilibili account verification failed: ", "Bilibili アカウント確認失敗: ", "Bilibili 계정 확인 실패: "]);
        return Cow::Owned(format!("{p}{rest}"));
    }
    if let Some(rest) = input.strip_prefix("验证 QQ 音乐账号失败: ") {
        let p = pick(lang, ["驗證 QQ 音樂帳號失敗: ", "QQ Music account verification failed: ", "QQ Music アカウント確認失敗: ", "QQ Music 계정 확인 실패: "]);
        return Cow::Owned(format!("{p}{rest}"));
    }
    if let Some(rest) = input.strip_prefix("生成 QQ 音乐二维码失败: ") {
        let p = pick(lang, ["產生 QQ 音樂二維碼失敗: ", "Failed to create QQ Music QR code: ", "QQ Music QRコード生成失敗: ", "QQ Music QR 코드 생성 실패: "]);
        return Cow::Owned(format!("{p}{rest}"));
    }
    if let Some(rest) = input.strip_prefix("轮询状态异常：") {
        let p = pick(lang, ["輪詢狀態異常：", "QR polling error: ", "QR 確認エラー：", "QR 상태 확인 오류: "]);
        return Cow::Owned(format!("{p}{rest}"));
    }
    if let Some(rest) = input.strip_prefix("已添加 ") {
        if let Some(n) = rest.strip_suffix(" 个本地音乐文件夹，正在扫描曲库...") {
            return Cow::Owned(match lang {
                ResolvedLang::ZhTw => format!("已新增 {n} 個本地音樂資料夾，正在掃描曲庫..."),
                ResolvedLang::En => format!("Added {n} local music folder(s) — scanning library..."),
                ResolvedLang::Ja => format!("ローカル音楽フォルダを {n} 件追加しました。スキャン中..."),
                ResolvedLang::Ko => format!("로컬 음악 폴더 {n}개를 추가했습니다. 보관함 스캔 중..."),
                ResolvedLang::ZhCn => input.to_string(),
            });
        }
    }
    if let Some(rest) = input.strip_prefix("尚未添加音乐源（歌词库已索引 ") {
        if let Some(n) = rest.strip_suffix(" 份）") {
            return Cow::Owned(match lang {
                ResolvedLang::ZhTw => format!("尚未新增音樂來源（歌詞庫已索引 {n} 份）"),
                ResolvedLang::En => format!("No music folders yet ({n} lyrics indexed)"),
                ResolvedLang::Ja => format!("音楽フォルダ未登録（歌詞インデックス {n} 件）"),
                ResolvedLang::Ko => format!("음악 소스 미등록 (가사 {n}개 인덱싱됨)"),
                ResolvedLang::ZhCn => input.to_string(),
            });
        }
    }
    if let Some(rest) = input.strip_prefix("目录与歌词库 (") {
        if let Some(n) = rest.strip_suffix(") ▾") {
            return Cow::Owned(match lang {
                ResolvedLang::ZhTw => format!("目錄與歌詞庫 ({n}) ▾"),
                ResolvedLang::En => format!("Folders & Lyrics ({n}) ▾"),
                ResolvedLang::Ja => format!("フォルダと歌詞庫 ({n}) ▾"),
                ResolvedLang::Ko => format!("폴더 및 가사 라이브러리 ({n}) ▾"),
                ResolvedLang::ZhCn => input.to_string(),
            });
        }
        if let Some(n) = rest.strip_suffix(") ›") {
            return Cow::Owned(match lang {
                ResolvedLang::ZhTw => format!("目錄與歌詞庫 ({n}) ›"),
                ResolvedLang::En => format!("Folders & Lyrics ({n}) ›"),
                ResolvedLang::Ja => format!("フォルダと歌詞庫 ({n}) ›"),
                ResolvedLang::Ko => format!("폴더 및 가사 라이브러리 ({n}) ›"),
                ResolvedLang::ZhCn => input.to_string(),
            });
        }
    }
    if let Some(rest) = input.strip_prefix("共 ") {
        if let Some(n) = rest.strip_suffix(" 首") {
            if !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()) {
                return Cow::Owned(match lang {
                    ResolvedLang::ZhTw => format!("共 {n} 首"),
                    ResolvedLang::En => {
                        if n == "1" {
                            "1 song".to_string()
                        } else {
                            format!("{n} songs")
                        }
                    }
                    ResolvedLang::Ja => format!("全 {n} 曲"),
                    ResolvedLang::Ko => format!("총 {n}곡"),
                    ResolvedLang::ZhCn => input.to_string(),
                });
            }
        }
    }
    if let Some(rest) = input.strip_prefix("· 已匹配 ") {
        if let Some(n) = rest.strip_suffix(" 首") {
            if !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()) {
                return Cow::Owned(match lang {
                    ResolvedLang::ZhTw => format!("· 已配對 {n} 首"),
                    ResolvedLang::En => format!("· {n} matched"),
                    ResolvedLang::Ja => format!("· {n} 曲マッチ済み"),
                    ResolvedLang::Ko => format!("· {n}곡 매칭됨"),
                    ResolvedLang::ZhCn => input.to_string(),
                });
            }
        }
    }
    if let Some(n) = input.strip_suffix(" 首") {
        if !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()) {
            return Cow::Owned(match lang {
                ResolvedLang::ZhTw => format!("{n} 首"),
                ResolvedLang::En => {
                    if n == "1" {
                        "1 song".to_string()
                    } else {
                        format!("{n} songs")
                    }
                }
                ResolvedLang::Ja => format!("{n} 曲"),
                ResolvedLang::Ko => format!("{n}곡"),
                ResolvedLang::ZhCn => input.to_string(),
            });
        }
    }
    if let Some(rest) = input.strip_prefix("管理目录 (") {
        if let Some(n) = rest.strip_suffix(") ▾") {
            return Cow::Owned(match lang {
                ResolvedLang::ZhTw => format!("管理目錄 ({n}) ▾"),
                ResolvedLang::En => format!("Manage Folders ({n}) ▾"),
                ResolvedLang::Ja => format!("フォルダ管理 ({n}) ▾"),
                ResolvedLang::Ko => format!("폴더 관리 ({n}) ▾"),
                ResolvedLang::ZhCn => input.to_string(),
            });
        }
        if let Some(n) = rest.strip_suffix(") ›") {
            return Cow::Owned(match lang {
                ResolvedLang::ZhTw => format!("管理目錄 ({n}) ›"),
                ResolvedLang::En => format!("Manage Folders ({n}) ›"),
                ResolvedLang::Ja => format!("フォルダ管理 ({n}) ›"),
                ResolvedLang::Ko => format!("폴더 관리 ({n}) ›"),
                ResolvedLang::ZhCn => input.to_string(),
            });
        }
    }
    if let Some(rest) = input.strip_prefix("匹配 ") {
        if let Some(n) = rest.strip_suffix(" 项") {
            return Cow::Owned(match lang {
                ResolvedLang::ZhTw => format!("符合 {n} 項"),
                ResolvedLang::En => format!("{n} matches"),
                ResolvedLang::Ja => format!("{n} 件一致"),
                ResolvedLang::Ko => format!("{n}개 일치"),
                ResolvedLang::ZhCn => input.to_string(),
            });
        }
    }
    if let Some((songs, after_songs)) = input.split_once(" 首歌曲 · ") {
        if let Some((albums, after_albums)) = after_songs.split_once(" 张专辑 · ") {
            if let Some((artists, after_artists)) = after_albums.split_once(" 位艺人 · 歌词库 ") {
                if let Some(lyr) = after_artists.strip_suffix(" 份") {
                    return Cow::Owned(match lang {
                        ResolvedLang::ZhTw => format!("{songs} 首歌曲 · {albums} 張專輯 · {artists} 位藝人 · 歌詞庫 {lyr} 份"),
                        ResolvedLang::En => format!("{songs} songs · {albums} albums · {artists} artists · {lyr} lyrics"),
                        ResolvedLang::Ja => format!("{songs} 曲 · {albums} アルバム · {artists} アーティスト · 歌詞 {lyr} 件"),
                        ResolvedLang::Ko => format!("{songs}곡 · 앨범 {albums}개 · 아티스트 {artists}명 · 가사 {lyr}개"),
                        ResolvedLang::ZhCn => input.to_string(),
                    });
                }
            } else if let Some(after_lyr) = after_albums.strip_prefix("歌词库 ") {
                if let Some(lyr) = after_lyr.strip_suffix(" 份 · 扫描中...") {
                    return Cow::Owned(match lang {
                        ResolvedLang::ZhTw => format!("{songs} 首歌曲 · {albums} 張專輯 · 歌詞庫 {lyr} 份 · 掃描中..."),
                        ResolvedLang::En => format!("{songs} songs · {albums} albums · {lyr} lyrics · Scanning..."),
                        ResolvedLang::Ja => format!("{songs} 曲 · {albums} アルバム · 歌詞 {lyr} 件 · スキャン中..."),
                        ResolvedLang::Ko => format!("{songs}곡 · 앨범 {albums}개 · 가사 {lyr}개 · 스캔 중..."),
                        ResolvedLang::ZhCn => input.to_string(),
                    });
                }
                if let Some(lyr) = after_lyr.strip_suffix(" 份") {
                    return Cow::Owned(match lang {
                        ResolvedLang::ZhTw => format!("{songs} 首歌曲 · {albums} 張專輯 · 歌詞庫 {lyr} 份"),
                        ResolvedLang::En => format!("{songs} songs · {albums} albums · {lyr} lyrics"),
                        ResolvedLang::Ja => format!("{songs} 曲 · {albums} アルバム · 歌詞 {lyr} 件"),
                        ResolvedLang::Ko => format!("{songs}곡 · 앨범 {albums}개 · 가사 {lyr}개"),
                        ResolvedLang::ZhCn => input.to_string(),
                    });
                }
            }
        }
    }
    if let Some(rest) = input.strip_prefix("已导出歌单 JSON（") {
        if let Some((n, fname)) = rest.split_once(" 首）：") {
            return Cow::Owned(match lang {
                ResolvedLang::ZhTw => format!("已匯出歌單 JSON（{n} 首）：{fname}"),
                ResolvedLang::En => format!("Exported playlist JSON ({n} tracks): {fname}"),
                ResolvedLang::Ja => format!("プレイリスト JSON を書き出しました（{n} 曲）：{fname}"),
                ResolvedLang::Ko => format!("플레이리스트 JSON 내보내기 완료 ({n}곡): {fname}"),
                ResolvedLang::ZhCn => input.to_string(),
            });
        }
    }
    if let Some(err) = input.strip_prefix("导出歌单 JSON 失败: ") {
        let p = pick(lang, ["匯出歌單 JSON 失敗: ", "Failed to export playlist JSON: ", "プレイリスト JSON の書き出しに失敗しました: ", "플레이리스트 JSON 내보내기 실패: "]);
        return Cow::Owned(format!("{p}{err}"));
    }
    if let Some(err) = input.strip_prefix("获取歌单曲目失败: ") {
        let p = pick(lang, ["取得歌單曲目失敗: ", "Failed to fetch playlist tracks: ", "プレイリスト曲目の取得に失敗しました: ", "플레이리스트 트랙 가져오기 실패: "]);
        return Cow::Owned(format!("{p}{err}"));
    }
    if let Some(fam) = input.strip_prefix("已导入自定义歌词字体：") {
        let p = pick(lang, ["已匯入自訂歌詞字體：", "Imported custom lyrics font: ", "カスタム歌詞フォントを読み込みました：", "사용자 지정 가사 글꼴을 가져왔습니다: "]);
        return Cow::Owned(format!("{p}{fam}"));
    }
    if let Some(fam) = input.strip_prefix("已导入西文歌词字体：") {
        let p = pick(lang, ["已匯入西文歌詞字體：", "Imported Western lyrics font: ", "欧文歌詞フォントを読み込みました：", "라틴 문자 가사 글꼴을 가져왔습니다: "]);
        return Cow::Owned(format!("{p}{fam}"));
    }
    if let Some(err) = input.strip_prefix("导入歌词字体失败: ") {
        let p = pick(lang, ["匯入歌詞字體失敗: ", "Failed to import lyrics font: ", "歌詞フォントの読み込みに失敗しました: ", "가사 글꼴 가져오기 실패: "]);
        return Cow::Owned(format!("{p}{err}"));
    }
    if let Some(err) = input.strip_prefix("导入西文歌词字体失败: ") {
        let p = pick(lang, ["匯入西文歌詞字體失敗: ", "Failed to import Western lyrics font: ", "欧文歌詞フォントの読み込みに失敗しました: ", "라틴 문자 가사 글꼴 가져오기 실패: "]);
        return Cow::Owned(format!("{p}{err}"));
    }
    if let Some(err) = input.strip_prefix("代理服务器地址无效: ") {
        let p = pick(lang, ["代理伺服器位址無效: ", "Invalid proxy server address: ", "プロキシサーバーアドレスが無効です: ", "프록시 서버 주소가 잘못되었습니다: "]);
        return Cow::Owned(format!("{p}{err}"));
    }
    if let Some(rest) = input.strip_prefix("前往艺人 · ") {
        let p = pick(lang, ["前往藝人 · ", "Go to Artist · ", "アーティストへ · ", "아티스트로 이동 · "]);
        return Cow::Owned(format!("{p}{rest}"));
    }
    if let Some(rest) = input.strip_prefix("前往艺人 (") {
        if let Some(count) = rest.strip_suffix(" 位) ›") {
            return Cow::Owned(match lang {
                ResolvedLang::ZhTw => format!("前往藝人 ({count} 位) ›"),
                ResolvedLang::En => format!("Go to Artist ({count}) ›"),
                ResolvedLang::Ja => format!("アーティストへ ({count} 組) ›"),
                ResolvedLang::Ko => format!("아티스트로 이동 ({count}명) ›"),
                ResolvedLang::ZhCn => input.to_string(),
            });
        }
        if let Some(count) = rest.strip_suffix(" 位) ▾") {
            return Cow::Owned(match lang {
                ResolvedLang::ZhTw => format!("前往藝人 ({count} 位) ▾"),
                ResolvedLang::En => format!("Go to Artist ({count}) ▾"),
                ResolvedLang::Ja => format!("アーティストへ ({count} 組) ▾"),
                ResolvedLang::Ko => format!("아티스트로 이동 ({count}명) ▾"),
                ResolvedLang::ZhCn => input.to_string(),
            });
        }
        if let Some(count) = rest.strip_suffix(" 位)") {
            return Cow::Owned(match lang {
                ResolvedLang::ZhTw => format!("前往藝人 ({count} 位)"),
                ResolvedLang::En => format!("Go to Artist ({count})"),
                ResolvedLang::Ja => format!("アーティストへ ({count} 組)"),
                ResolvedLang::Ko => format!("아티스트로 이동 ({count}명)"),
                ResolvedLang::ZhCn => input.to_string(),
            });
        }
    }
    if let Some(rest) = input.strip_prefix("未在当前平台找到艺人「") {
        if let Some(name) = rest.strip_suffix("」") {
            return Cow::Owned(match lang {
                ResolvedLang::ZhTw => format!("未在目前平台找到藝人「{name}」"),
                ResolvedLang::En => format!("Artist \"{name}\" not found on current platform"),
                ResolvedLang::Ja => format!("現在のプラットフォームでアーティスト「{name}」が見つかりません"),
                ResolvedLang::Ko => format!("현재 플랫폼에서 아티스트 \"{name}\"을(를) 찾을 수 없습니다"),
                ResolvedLang::ZhCn => input.to_string(),
            });
        }
    }
    if let Some(rest) = input.strip_prefix("前往专辑 · ") {
        let p = pick(lang, ["前往專輯 · ", "Go to Album · ", "アルバムへ · ", "앨범으로 이동 · "]);
        return Cow::Owned(format!("{p}{rest}"));
    }
    if let Some(rest) = input.strip_prefix("声场宽度  ") {
        let p = pick(lang, ["聲場寬度  ", "Stage Width  ", "音場幅  ", "음장 폭  "]);
        return Cow::Owned(format!("{p}{rest}"));
    }
    if let Some(rest) = input.strip_prefix("房间混响  ") {
        let p = pick(lang, ["房間混響  ", "Room Ambience  ", "リバーブ  ", "공간 잔향  "]);
        return Cow::Owned(format!("{p}{rest}"));
    }
    if let Some(rest) = input.strip_prefix("FFT 频谱 · ") {
        let p = pick(lang, ["FFT 頻譜 · ", "FFT Spectrum · ", "FFT スペクトラム · ", "FFT 스펙트럼 · "]);
        return Cow::Owned(format!("{p}{rest}"));
    }
    if let Some(rest) = input.strip_prefix("声谱瀑布 · ") {
        let p = pick(lang, ["聲譜瀑布 · ", "Spectrogram · ", "スペクトログラム · ", "스펙트로그램 · "]);
        return Cow::Owned(format!("{p}{rest}"));
    }
    if let Some(rest) = input.strip_prefix("实测 · 置信度 ") {
        let p = pick(lang, ["實測 · 信心度 ", "Measured · Confidence ", "実測 · 信頼度 ", "실측 · 신뢰도 "]);
        return Cow::Owned(format!("{p}{rest}"));
    }
    if let Some(rest) = input.strip_prefix("实测 · ") {
        let p = pick(lang, ["實測 · ", "Measured · ", "実測 · ", "실측 · "]);
        return Cow::Owned(format!("{p}{rest}"));
    }
    if let Some(rest) = input.strip_prefix("自适应 ") {
        let p = pick(lang, ["自適應 ", "Adaptive ", "自動 ", "자동 "]);
        return Cow::Owned(format!("{p}{rest}"));
    }
    if let Some(rest) = input.strip_prefix("垂直同步 ") {
        let p = pick(lang, ["垂直同步 ", "VSync ", "VSync ", "수직동기화 "]);
        return Cow::Owned(format!("{p}{rest}"));
    }
    if let Some(rest) = input.strip_prefix("自定义 ") {
        let p = pick(lang, ["自訂 ", "Custom ", "カスタム ", "사용자 지정 "]);
        return Cow::Owned(format!("{p}{rest}"));
    }
    if let Some(rest) = input.strip_prefix("当前屏幕 ") {
        if let Some((hz, tgt)) = rest.split_once(" · 目标刷新率：") {
            let tgt_tr = translate_ui_text_for(tgt, lang);
            return Cow::Owned(match lang {
                ResolvedLang::ZhTw => format!("目前螢幕 {hz} · 目標更新率：{tgt_tr}"),
                ResolvedLang::En => format!("Display {hz} · Target: {tgt_tr}"),
                ResolvedLang::Ja => format!("現在の画面 {hz} · 目標: {tgt_tr}"),
                ResolvedLang::Ko => format!("현재 디스플레이 {hz} · 목표: {tgt_tr}"),
                ResolvedLang::ZhCn => input.to_string(),
            });
        }
    }
    if let Some(rest) = input.strip_prefix("当前 ") {
        if let Some((px, _)) = rest.split_once(" · 可选直角或拖动滑杆") {
            return Cow::Owned(match lang {
                ResolvedLang::ZhTw => format!("目前 {px} · 可選直角或拖動滑桿精細調節圓角大小"),
                ResolvedLang::En => format!("Current {px} · Pick a preset or drag slider to fine-tune corners"),
                ResolvedLang::Ja => format!("現在 {px} · プリセット選択またはスライダーで角丸を調整"),
                ResolvedLang::Ko => format!("현재 {px} · 프리셋 선택 또는 슬라이더로 모서리 조절"),
                ResolvedLang::ZhCn => input.to_string(),
            });
        }
    }
    if let Some(rest) = input.strip_prefix("源歌单：「") {
        if let Some((title, tail)) = rest.split_once("」 · 共 ") {
            let num = tail.trim_end_matches(" 首歌曲");
            return Cow::Owned(match lang {
                ResolvedLang::ZhTw => format!("來源歌單：「{title}」 · 共 {num} 首歌曲"),
                ResolvedLang::En => format!("Source: \"{title}\" · {num} tracks"),
                ResolvedLang::Ja => format!("元プレイリスト：「{title}」・全 {num} 曲"),
                ResolvedLang::Ko => format!("원본: \"{title}\" · 총 {num}곡"),
                ResolvedLang::ZhCn => input.to_string(),
            });
        }
    }
    if let Some(rest) = input.strip_prefix("正在匹配歌曲... 已命中 ") {
        return Cow::Owned(match lang {
            ResolvedLang::ZhTw => format!("正在配對歌曲... 已命中 {rest}"),
            ResolvedLang::En => format!("Matching tracks... Matched {rest}"),
            ResolvedLang::Ja => format!("楽曲を照合中... 一致 {rest}"),
            ResolvedLang::Ko => format!("곡 매칭 중... 일치 {rest}"),
            ResolvedLang::ZhCn => input.to_string(),
        });
    }
    if let Some(rest) = input.strip_prefix("发现新版本 ") {
        let p = pick(lang, ["發現新版本 ", "Update Available: ", "新バージョン ", "새 버전 "]);
        return Cow::Owned(format!("{p}{rest}"));
    }
    if let Some(rest) = input.strip_prefix("当前版本 ") {
        let p = pick(lang, ["目前版本 ", "Current ", "現在 ", "현재 버전 "]);
        return Cow::Owned(format!("{p}{rest}"));
    }
    if let Some(rest) = input.strip_prefix("正在下载更新 ") {
        let p = pick(lang, ["正在下載更新 ", "Downloading update ", "アップデートをダウンロード中 ", "업데이트 다운로드 중 "]);
        return Cow::Owned(format!("{p}{rest}"));
    }
    if let Some(rest) = input.strip_prefix("已更新至 ") {
        let p = pick(lang, ["已更新至 ", "Updated to ", "更新完了: ", "업데이트 완료: "]);
        return Cow::Owned(format!("{p}{rest}"));
    }
    if let Some(rest) = input.strip_prefix("版本 ") {
        let p = pick(lang, ["版本 ", "Version ", "バージョン ", "버전 "]);
        return Cow::Owned(format!("{p}{rest}"));
    }
    if let Some(rest) = input.strip_prefix("AM Light · ") {
        let sub = translate_ui_text_for(rest, lang);
        return Cow::Owned(format!("AM Light · {sub}"));
    }
    if let Some(rest) = input.strip_prefix("个人资料库授权：已持久保存 (") {
        let inner = rest.trim_end_matches(')').trim_end_matches(" 字符");
        return Cow::Owned(match lang {
            ResolvedLang::ZhTw => format!("個人資料庫授權：已持久儲存 ({inner} 字元)"),
            ResolvedLang::En => format!("Library Token: Saved ({inner} chars)"),
            ResolvedLang::Ja => format!("ライブラリToken：保存済み ({inner} 文字)"),
            ResolvedLang::Ko => format!("보관함 토큰: 저장됨 ({inner}자)"),
            ResolvedLang::ZhCn => input.to_string(),
        });
    }
    if let Some(rest) = input.strip_prefix("“") {
        if let Some(q) = rest.strip_suffix("” 的搜索结果") {
            return Cow::Owned(match lang {
                ResolvedLang::ZhTw => format!("「{q}」的搜尋結果"),
                ResolvedLang::En => format!("Search results for \"{q}\""),
                ResolvedLang::Ja => format!("「{q}」の検索結果"),
                ResolvedLang::Ko => format!("\"{q}\" 검색 결과"),
                ResolvedLang::ZhCn => input.to_string(),
            });
        }
    }
    if let Some(rest) = input.strip_prefix("词曲作者：") {
        let p = pick(lang, ["詞曲作者：", "Songwriters: ", "作詞・作曲：", "작사·작곡: "]);
        return Cow::Owned(format!("{p}{rest}"));
    }
    if let Some(rest) = input.strip_prefix("正在准备播放… · ") {
        let p = pick(lang, ["正在準備播放… · ", "Preparing playback... · ", "再生準備中… · ", "재생 준비 중… · "]);
        return Cow::Owned(format!("{p}{rest}"));
    }
    if let Some(rest) = input.strip_prefix("静默待机 · ") {
        let p = pick(lang, ["靜默待機 · ", "Idle Standby · ", "アイドル待機 · ", "절전 대기 · "]);
        return Cow::Owned(format!("{p}{rest}"));
    }
    if let Some(rest) = input.strip_prefix("当前接管：") {
        let p = pick(lang, ["目前接管：", "Connected: ", "連携中：", "연동 중: "]);
        return Cow::Owned(format!("{p}{rest}"));
    }
    if let Some(rest) = input.strip_prefix("已保存登录：") {
        let p = pick(lang, ["已儲存登入：", "Signed in: ", "ログイン済み：", "로그인됨: "]);
        return Cow::Owned(format!("{p}{rest}"));
    }
    if let Some(rest) = input.strip_prefix("已保存连接：") {
        let p = pick(lang, ["已儲存連線：", "Connected: ", "接続済み：", "연결됨: "]);
        return Cow::Owned(format!("{p}{rest}"));
    }
    if let Some(rest) = input.strip_prefix("已切换播放后端：") {
        let p = pick(lang, ["已切換播放後端：", "Switched playback backend: ", "再生バックエンドを切替：", "재생 백엔드 전환: "]);
        let tail = translate_ui_text_for(rest, lang);
        return Cow::Owned(format!("{p}{tail}"));
    }
    if let Some(rest) = input.strip_prefix("界面语言已切换为：") {
        let p = pick(lang, ["介面語言已切換為：", "Language switched to: ", "表示言語を切り替えました：", "언어가 변경되었습니다: "]);
        let tail = translate_ui_text_for(rest, lang);
        return Cow::Owned(format!("{p}{tail}"));
    }
    if let Some(rest) = input.strip_prefix("歌词来源已切换为：") {
        let p = pick(lang, ["歌詞來源已切換為：", "Lyrics source set to: ", "歌詞ソースを切替：", "가사 소스 변경: "]);
        let tail = translate_ui_text_for(rest, lang);
        return Cow::Owned(format!("{p}{tail}"));
    }
    if let Some(rest) = input.strip_prefix("歌词来源：") {
        let p = pick(lang, ["歌詞來源：", "Lyrics Source: ", "歌詞ソース：", "가사 소스: "]);
        let tail = translate_ui_text_for(rest, lang);
        return Cow::Owned(format!("{p}{tail}"));
    }
    if let Some(rest) = input.strip_prefix("背景风格：") {
        let p = pick(lang, ["背景風格：", "Backdrop: ", "背景スタイル：", "배경 스타일: "]);
        let tail = translate_ui_text_for(rest, lang);
        return Cow::Owned(format!("{p}{tail}"));
    }
    if let Some(rest) = input.strip_prefix("已缓存 ") {
        if let Some((cnt, _)) = rest.split_once(" 个详情页") {
            return Cow::Owned(match lang {
                ResolvedLang::ZhTw => format!("已快取 {cnt} 個詳情頁 · 按 F5 可隨時強制重新整理目前頁面"),
                ResolvedLang::En => format!("{cnt} detail pages cached · Press F5 anytime to force refresh"),
                ResolvedLang::Ja => format!("{cnt} 件の詳細をキャッシュ済 · F5 キーでいつでも強制更新"),
                ResolvedLang::Ko => format!("상세 페이지 {cnt}개 캐시됨 · F5 키로 언제든 강제 새로고침"),
                ResolvedLang::ZhCn => input.to_string(),
            });
        }
        if let Some((cnt, _)) = rest.split_once(" 项") {
            return Cow::Owned(match lang {
                ResolvedLang::ZhTw => format!("已快取 {cnt} 項"),
                ResolvedLang::En => format!("{cnt} cached"),
                ResolvedLang::Ja => format!("{cnt} 件キャッシュ済"),
                ResolvedLang::Ko => format!("{cnt}개 캐시됨"),
                ResolvedLang::ZhCn => input.to_string(),
            });
        }
    }
    if let Some(rest) = input.strip_prefix("艺人 · ") {
        let p = pick(lang, ["藝人 · ", "Artist · ", "アーティスト · ", "아티스트 · "]);
        return Cow::Owned(format!("{p}{rest}"));
    }
    if let Some(rest) = input.strip_prefix("正在打开艺人页：") {
        let p = pick(lang, ["正在開啟藝人頁：", "Opening artist: ", "アーティストページを開く：", "아티스트 페이지 열기: "]);
        return Cow::Owned(format!("{p}{rest}"));
    }
    if let Some(rest) = input.strip_prefix("正在打开专辑：") {
        let p = pick(lang, ["正在開啟專輯：", "Opening album: ", "アルバムを開く：", "앨범 열기: "]);
        return Cow::Owned(format!("{p}{rest}"));
    }
    if let Some(rest) = input.strip_prefix("已将「") {
        if let Some((tname, _)) = rest.split_once("」加入下一首播放") {
            return Cow::Owned(match lang {
                ResolvedLang::ZhTw => format!("已將「{tname}」加入下一首播放"),
                ResolvedLang::En => format!("Queued \"{tname}\" to Play Next"),
                ResolvedLang::Ja => format!("「{tname}」を次に再生へ追加しました"),
                ResolvedLang::Ko => format!("\"{tname}\"을(를) 다음 재생에 추가했습니다"),
                ResolvedLang::ZhCn => input.to_string(),
            });
        }
    }
    if let Some(rest) = input.strip_prefix("DRM 授权状态正常") {
        return Cow::Owned(match lang {
            ResolvedLang::ZhTw => format!("DRM 授權狀態正常{rest}"),
            ResolvedLang::En => "DRM authorization healthy (ADI identity files writable)".to_string(),
            ResolvedLang::Ja => "DRM認証ステータス正常（ADIファイル書込可能）".to_string(),
            ResolvedLang::Ko => "DRM 인증 상태 정상 (ADI 파일 쓰기 가능)".to_string(),
            ResolvedLang::ZhCn => input.to_string(),
        });
    }
    if let Some(rest) = input.strip_prefix("DRM 目录状态正常") {
        return Cow::Owned(match lang {
            ResolvedLang::ZhTw => format!("DRM 目錄狀態正常{rest}"),
            ResolvedLang::En => "DRM folder healthy (identity files initialize on first official playback)".to_string(),
            ResolvedLang::Ja => "DRMフォルダ正常（初回再生時に自動初期化）".to_string(),
            ResolvedLang::Ko => "DRM 폴더 상태 정상 (첫 재생 시 자동 초기화)".to_string(),
            ResolvedLang::ZhCn => input.to_string(),
        });
    }
    if let Some(rest) = input.strip_prefix("检测到 DRM 身份文件不可写") {
        return Cow::Owned(match lang {
            ResolvedLang::ZhTw => format!("偵測到 DRM 身分檔案不可寫{rest}"),
            ResolvedLang::En => "Read-only DRM identity files detected — click 1-Click Repair to fix".to_string(),
            ResolvedLang::Ja => "書込不可のDRMファイルを検出 — ワンクリック修復を実行してください".to_string(),
            ResolvedLang::Ko => "쓰기 불가 DRM 파일 감지됨 — 원클릭 복구를 실행하세요".to_string(),
            ResolvedLang::ZhCn => input.to_string(),
        });
    }
    if let Some(rest) = input.strip_prefix("出现错误 (") {
        if let Some(cnt) = rest.strip_suffix(") · 点击查看") {
            return Cow::Owned(match lang {
                ResolvedLang::ZhTw => format!("出現錯誤 ({cnt}) · 點擊查看"),
                ResolvedLang::En => format!("Errors ({cnt}) · Click to view"),
                ResolvedLang::Ja => format!("エラー ({cnt}) · クリックして確認"),
                ResolvedLang::Ko => format!("오류 ({cnt}) · 클릭하여 확인"),
                ResolvedLang::ZhCn => input.to_string(),
            });
        }
    }
    if let Some(rest) = input.strip_prefix("播放指令返回错误 (") {
        if let Some((code, tail)) = rest.split_once(")，已记录诊断日志") {
            let log_only = tail.contains("后续仅记录日志");
            return Cow::Owned(match (lang, log_only) {
                (ResolvedLang::ZhTw, false) => {
                    format!("播放指令返回錯誤 ({code})，已記錄診斷日誌（點擊左下角頭像查看詳情）")
                }
                (ResolvedLang::ZhTw, true) => {
                    format!("播放指令返回錯誤 ({code})，已記錄診斷日誌（後續僅記錄日誌，點擊左下角頭像查看詳情）")
                }
                (ResolvedLang::En, false) => {
                    format!("Playback command returned error ({code}) — diagnostics logged (click bottom-left avatar)")
                }
                (ResolvedLang::En, true) => {
                    format!("Playback command returned error ({code}) — future alerts log-only (click bottom-left avatar)")
                }
                (ResolvedLang::Ja, false) => {
                    format!("再生コマンドがエラー ({code}) を返しました（ログ記録済・左下アイコンで確認）")
                }
                (ResolvedLang::Ja, true) => {
                    format!("再生コマンドエラー ({code})（以降はログ記録のみ・左下アイコンで確認）")
                }
                (ResolvedLang::Ko, false) => {
                    format!("재생 명령 오류 ({code}) 반환 — 로그 기록됨 (좌측 하단 아바타 확인)")
                }
                (ResolvedLang::Ko, true) => {
                    format!("재생 명령 오류 ({code}) (이후 로그만 기록 · 좌측 하단 아바타 확인)")
                }
                (ResolvedLang::ZhCn, _) => input.to_string(),
            });
        }
    }
    if let Some(rest) = input.strip_prefix("播放异常详情 (") {
        if let Some((cnt, tail)) = rest.split_once(" 条 · ") {
            let ts = tail.trim_end_matches(')');
            return Cow::Owned(match lang {
                ResolvedLang::ZhTw => format!("播放異常詳情 ({cnt} 條 · {ts})"),
                ResolvedLang::En => format!("Playback Mismatch Details ({cnt} · {ts})"),
                ResolvedLang::Ja => format!("再生異常の詳細 ({cnt} 件 · {ts})"),
                ResolvedLang::Ko => format!("재생 오류 상세 ({cnt}건 · {ts})"),
                ResolvedLang::ZhCn => input.to_string(),
            });
        }
    }
    if let Some(rest) = input.strip_prefix("发送指令：") {
        let (cmd_part, err_part) = match rest.split_once(" · 返回错误码：") {
            Some((c, e)) => (c, Some(e)),
            None => (rest, None),
        };
        return Cow::Owned(match (lang, err_part) {
            (ResolvedLang::ZhTw, Some(e)) => format!("發送指令：{cmd_part} · 返回錯誤碼：{e}"),
            (ResolvedLang::ZhTw, None) => format!("發送指令：{cmd_part}"),
            (ResolvedLang::En, Some(e)) => format!("Sent Command: {cmd_part} · Error Code: {e}"),
            (ResolvedLang::En, None) => format!("Sent Command: {cmd_part}"),
            (ResolvedLang::Ja, Some(e)) => format!("送信コマンド：{cmd_part} · エラーコード：{e}"),
            (ResolvedLang::Ja, None) => format!("送信コマンド：{cmd_part}"),
            (ResolvedLang::Ko, Some(e)) => format!("전송 명령: {cmd_part} · 오류 코드: {e}"),
            (ResolvedLang::Ko, None) => format!("전송 명령: {cmd_part}"),
            (ResolvedLang::ZhCn, _) => input.to_string(),
        });
    }
    if let Some(rest) = input.strip_prefix("预期曲目：") {
        let p = pick(lang, ["預期曲目：", "Expected Track: ", "期待した曲：", "예상 트랙: "]);
        return Cow::Owned(format!("{p}{rest}"));
    }
    if let Some(rest) = input.strip_prefix("实际播放：") {
        let p = pick(lang, ["實際播放：", "Actual Playing: ", "実際の再生：", "실제 재생: "]);
        return Cow::Owned(format!("{p}{rest}"));
    }
    if let Some(rest) = input.strip_prefix("会话内已记录最近 ") {
        if let Some((cnt, _)) = rest.split_once(" 条异常，完整诊断上下文均已写入 amlight.log") {
            return Cow::Owned(match lang {
                ResolvedLang::ZhTw => format!("工作階段內已記錄最近 {cnt} 條異常，完整診斷內容均已寫入 amlight.log"),
                ResolvedLang::En => format!("{cnt} recent mismatch events recorded this session — full diagnostics written to amlight.log"),
                ResolvedLang::Ja => format!("このセッションで直近 {cnt} 件の異常を記録済み（詳細は amlight.log に出力）"),
                ResolvedLang::Ko => format!("이 세션에서 최근 {cnt}건의 오류가 기록되었습니다 (상세 로그: amlight.log)"),
                ResolvedLang::ZhCn => input.to_string(),
            });
        }
    }
    if let Some(rest) = input.strip_prefix("命令表检测完成：") {
        let p = pick(lang, ["命令表檢測完成：", "Command table inspected: ", "コマンド表検証完了：", "명령어 테이블 검사 완료: "]);
        let tail = translate_ui_text_for(rest, lang);
        return Cow::Owned(format!("{p}{tail}"));
    }
    if let Some(rest) = input.strip_prefix("命令表检测失败：") {
        let p = pick(lang, ["命令表檢測失敗：", "Command table inspection failed: ", "コマンド表検証失敗：", "명령어 테이블 검사 실패: "]);
        return Cow::Owned(format!("{p}{rest}"));
    }
    if let Some(rest) = input.strip_prefix("命令表检测任务异常：") {
        let p = pick(lang, ["命令表檢測工作異常：", "Command table check error: ", "コマンド表検証タスク異常：", "명령어 테이블 검사 오류: "]);
        return Cow::Owned(format!("{p}{rest}"));
    }
    if let Some(rest) = input.strip_prefix("推送至 Apple Music (") {
        let p = pick(
            lang,
            [
                "推送至 Apple Music (",
                "Send to Apple Music (",
                "Apple Music へ送信 (",
                "Apple Music으로 전송 (",
            ],
        );
        return Cow::Owned(format!("{p}{rest}"));
    }
    if let Some(rest) = input.strip_prefix("同步资料库 (") {
        let p = pick(
            lang,
            [
                "同步資料庫 (",
                "Sync Library (",
                "ライブラリを同期 (",
                "보관함 동기화 (",
            ],
        );
        return Cow::Owned(format!("{p}{rest}"));
    }
    if let Some(rest) = input.strip_prefix("同步歌单 (") {
        let p = pick(
            lang,
            [
                "同步歌單 (",
                "Sync Playlist (",
                "プレイリストを同期 (",
                "플레이리스트 동기화 (",
            ],
        );
        return Cow::Owned(format!("{p}{rest}"));
    }
    if let Some(rest) = input.strip_prefix("待同步至 Apple Music 资料库（") {
        let p = pick(
            lang,
            [
                "待同步至 Apple Music 資料庫（",
                "Pending Sync to Apple Music Library (",
                "Apple Music ライブラリ同期待ち（",
                "Apple Music 보관함 동기화 대기 (",
            ],
        );
        let tail = if matches!(lang, ResolvedLang::En | ResolvedLang::Ko) {
            rest.replace(" 首）", " tracks)").replace('）', ")")
        } else {
            rest.to_string()
        };
        return Cow::Owned(format!("{p}{tail}"));
    }
    if let Some(rest) = input.strip_prefix("被 Apple Music 拒收：") {
        let p = pick(
            lang,
            [
                "被 Apple Music 拒收：",
                "Rejected by Apple Music: ",
                "Apple Music に拒否されました：",
                "Apple Music에서 거부됨: ",
            ],
        );
        return Cow::Owned(format!("{p}{rest}"));
    }
    if let Some(rest) = input.strip_prefix("虚拟歌单 · ") {
        let p = pick(
            lang,
            [
                "虛擬歌單 · ",
                "Virtual Playlist · ",
                "仮想プレイリスト · ",
                "가상 플레이리스트 · ",
            ],
        );
        return Cow::Owned(format!("{p}{rest}"));
    }
    if let Some(rest) = input.strip_prefix("待播清单（混合队列 · ") {
        let p = pick(
            lang,
            [
                "待播清單（混合佇列 · ",
                "Up Next (Hybrid Queue · ",
                "再生キュー（ハイブリッド · ",
                "재생 대기열 (하이브리드 · ",
            ],
        );
        let tail = if matches!(lang, ResolvedLang::En | ResolvedLang::Ko) {
            rest.replace('）', ")")
        } else {
            rest.to_string()
        };
        return Cow::Owned(format!("{p}{tail}"));
    }
    if let Some(rest) = input.strip_prefix("跟随系统默认 (") {
        if let Some(dev) = rest.strip_suffix(')') {
            let p = pick(
                lang,
                [
                    "跟隨系統預設 (",
                    "Follow System Default (",
                    "システム既定に従う (",
                    "시스템 기본값 따르기 (",
                ],
            );
            return Cow::Owned(format!("{p}{dev})"));
        }
    }
    if let Some(rest) = input.strip_prefix("已开启网易云心动模式 (") {
        if let Some(cnt) = rest.strip_suffix(" 首)") {
            return Cow::Owned(match lang {
                ResolvedLang::ZhTw => format!("已開啟網易雲心動模式 ({cnt} 首)"),
                ResolvedLang::En => format!("NetEase Heartbeat Mode started ({cnt} tracks)"),
                ResolvedLang::Ja => format!("NetEase ハートビートモードを開始しました（{cnt} 曲）"),
                ResolvedLang::Ko => format!("NetEase 하트비트 모드 시작됨 ({cnt}곡)"),
                ResolvedLang::ZhCn => input.to_string(),
            });
        }
    }
    if let Some(rest) = input.strip_prefix("已开启网易云私人 FM (") {
        if let Some(cnt) = rest.strip_suffix(" 首)") {
            return Cow::Owned(match lang {
                ResolvedLang::ZhTw => format!("已開啟網易雲私人 FM ({cnt} 首)"),
                ResolvedLang::En => format!("NetEase Personal FM started ({cnt} tracks)"),
                ResolvedLang::Ja => format!("NetEase パーソナルFMを開始しました（{cnt} 曲）"),
                ResolvedLang::Ko => format!("NetEase 개인 FM 시작됨 ({cnt}곡)"),
                ResolvedLang::ZhCn => input.to_string(),
            });
        }
    }
    if let Some(rest) = input.strip_prefix("后台无窗零渲染引擎已就绪 · 已登录 Apple ID (") {
        if let Some(sf) = rest.strip_suffix(" 区 · 完整曲库)") {
            return Cow::Owned(match lang {
                ResolvedLang::ZhTw => {
                    format!("背景無窗零渲染引擎已就緒 · 已登入 Apple ID ({sf} 區 · 完整曲庫)")
                }
                ResolvedLang::En => {
                    format!("Silent Background Audio Engine ready · Apple ID signed in ({sf} · Full Catalog)")
                }
                ResolvedLang::Ja => {
                    format!("バックグラウンド音声エンジン準備完了 · Apple ID ログイン済 ({sf} · フルカタログ)")
                }
                ResolvedLang::Ko => {
                    format!("백그라운드 오디오 엔진 준비됨 · Apple ID 로그인됨 ({sf} · 전체 카탈로그)")
                }
                ResolvedLang::ZhCn => input.to_string(),
            });
        }
    }
    if let Some(rest) = input.strip_prefix("后台隐藏窗口引擎已就绪 · 已登录 Apple ID (") {
        if let Some(sf) = rest.strip_suffix(" 区 · 完整曲库)") {
            return Cow::Owned(match lang {
                ResolvedLang::ZhTw => {
                    format!("背景隱藏視窗引擎已就緒 · 已登入 Apple ID ({sf} 區 · 完整曲庫)")
                }
                ResolvedLang::En => {
                    format!("Hidden Background Engine ready · Apple ID signed in ({sf} · Full Catalog)")
                }
                ResolvedLang::Ja => {
                    format!("非表示ウィンドウエンジン準備完了 · Apple ID ログイン済 ({sf} · フルカタログ)")
                }
                ResolvedLang::Ko => {
                    format!("숨김 백그라운드 엔진 준비됨 · Apple ID 로그인됨 ({sf} · 전체 카탈로그)")
                }
                ResolvedLang::ZhCn => input.to_string(),
            });
        }
    }
    if let Some(rest) = input.strip_prefix("网页窗口已就绪 · 已登录 Apple ID (") {
        if let Some(sf) = rest.strip_suffix(" 区 · 完整曲库)") {
            return Cow::Owned(match lang {
                ResolvedLang::ZhTw => {
                    format!("網頁視窗已就緒 · 已登入 Apple ID ({sf} 區 · 完整曲庫)")
                }
                ResolvedLang::En => {
                    format!("Web window ready · Apple ID signed in ({sf} · Full Catalog)")
                }
                ResolvedLang::Ja => {
                    format!("Web ウィンドウ準備完了 · Apple ID ログイン済 ({sf} · フルカタログ)")
                }
                ResolvedLang::Ko => {
                    format!("웹 창 준비됨 · Apple ID 로그인됨 ({sf} · 전체 카탈로그)")
                }
                ResolvedLang::ZhCn => input.to_string(),
            });
        }
    }
    if let Some(rest) = input.strip_prefix("连接异常：") {
        let p = pick(lang, ["連線異常：", "Connection error: ", "接続エラー：", "연결 오류: "]);
        return Cow::Owned(format!("{p}{rest}"));
    }
    if let Some(rest) = input.strip_prefix("检测到锁重入死锁保护 [") {
        if let Some((lock, tail)) = rest.split_once("]（持有点: ") {
            if let Some((held_at, tail2)) = tail.split_once(" -> 重入点: ") {
                if let Some(attempted_at) = tail2.strip_suffix("），已自动拦截避免卡死") {
                    return Cow::Owned(match lang {
                        ResolvedLang::ZhTw => format!(
                            "偵測到鎖重入死鎖保護 [{lock}]（持有點: {held_at} -> 重入點: {attempted_at}），已自動攔截避免卡死"
                        ),
                        ResolvedLang::En => format!(
                            "Reentrant lock guard triggered [{lock}] (held at: {held_at} -> re-entered at: {attempted_at}); blocked automatically to prevent freeze"
                        ),
                        ResolvedLang::Ja => format!(
                            "ロック再入デッドロック保護を検出 [{lock}]（保持箇所: {held_at} -> 再入箇所: {attempted_at}）。フリーズ防止のため自動遮断しました"
                        ),
                        ResolvedLang::Ko => format!(
                            "재진입 잠금 데드락 보호 감지 [{lock}] (보유 위치: {held_at} -> 재진입 위치: {attempted_at}). 응답 없음 방지를 위해 자동 차단했습니다"
                        ),
                        ResolvedLang::ZhCn => input.to_string(),
                    });
                }
            }
        }
    }
    if let Some(rest) = input.strip_prefix("等待锁超时 [") {
        if let Some((lock, tail)) = rest.split_once("]（持锁线程 ") {
            if let Some((holder_tid, tail2)) = tail.split_once(" @ ") {
                if let Some((held_at, tail3)) = tail2.split_once("，已持有 ") {
                    if let Some((held_ms, tail4)) = tail3.split_once("ms，等待 ") {
                        if let Some((waited_ms, tail5)) = tail4.split_once("ms，请求点: ") {
                            if let Some(attempted_at) = tail5.strip_suffix("），已自动报错兜底") {
                                return Cow::Owned(match lang {
                                    ResolvedLang::ZhTw => format!(
                                        "等待鎖逾時 [{lock}]（持鎖執行緒 {holder_tid} @ {held_at}，已持有 {held_ms}ms，等待 {waited_ms}ms，請求點: {attempted_at}），已自動報錯兜底"
                                    ),
                                    ResolvedLang::En => format!(
                                        "Lock wait timed out [{lock}] (holder thread {holder_tid} @ {held_at}, held {held_ms}ms, waited {waited_ms}ms, site: {attempted_at}); recovered safely"
                                    ),
                                    ResolvedLang::Ja => format!(
                                        "ロック待機がタイムアウトしました [{lock}]（保持スレッド {holder_tid} @ {held_at}、保持 {held_ms}ms、待機 {waited_ms}ms、要求箇所: {attempted_at}）。安全に復帰しました"
                                    ),
                                    ResolvedLang::Ko => format!(
                                        "잠금 대기 시간 초과 [{lock}] (보유 스레드 {holder_tid} @ {held_at}, 보유 {held_ms}ms, 대기 {waited_ms}ms, 요청 위치: {attempted_at}). 안전하게 복구했습니다"
                                    ),
                                    ResolvedLang::ZhCn => input.to_string(),
                                });
                            }
                        }
                    }
                }
            }
        }
    }
    if let Some(rest) = input.strip_prefix("锁状态已损坏并自动恢复 [") {
        if let Some((lock, tail)) = rest.split_once("]（请求点: ") {
            if let Some(site) = tail.strip_suffix("），已执行兜底清理") {
                return Cow::Owned(match lang {
                    ResolvedLang::ZhTw => format!(
                        "鎖狀態已損毀並自動恢復 [{lock}]（請求點: {site}），已執行兜底清理"
                    ),
                    ResolvedLang::En => format!(
                        "Poisoned lock recovered [{lock}] (site: {site}); fallback cleanup completed"
                    ),
                    ResolvedLang::Ja => format!(
                        "破損したロック状態を自動回復しました [{lock}]（要求箇所: {site}）。フォールバック整理を完了しました"
                    ),
                    ResolvedLang::Ko => format!(
                        "손상된 잠금 상태를 자동 복구했습니다 [{lock}] (요청 위치: {site}). 안전 정리를 완료했습니다"
                    ),
                    ResolvedLang::ZhCn => input.to_string(),
                });
            }
        }
    }
    if let Some(rest) = input.strip_prefix("锁状态已损坏 [") {
        if let Some((lock, tail)) = rest.split_once("]（请求点: ") {
            if let Some(site) = tail.strip_suffix("），已自动拦截避免卡死") {
                return Cow::Owned(match lang {
                    ResolvedLang::ZhTw => format!(
                        "鎖狀態已損毀 [{lock}]（請求點: {site}），已自動攔截避免卡死"
                    ),
                    ResolvedLang::En => format!(
                        "Lock state poisoned [{lock}] (site: {site}); blocked automatically to prevent freeze"
                    ),
                    ResolvedLang::Ja => format!(
                        "ロック状態が破損しています [{lock}]（要求箇所: {site}）。フリーズ防止のため自動遮断しました"
                    ),
                    ResolvedLang::Ko => format!(
                        "잠금 상태가 손상되었습니다 [{lock}] (요청 위치: {site}). 응답 없음 방지를 위해 자동 차단했습니다"
                    ),
                    ResolvedLang::ZhCn => input.to_string(),
                });
            }
        }
    }
    if let Some(rest) = input.strip_prefix("已复制至 Spotify 歌单「") {
        if let Some((pl_title, tail)) = rest.split_once("」：成功导入 ") {
            if let Some(counts) = tail.strip_suffix(" 首") {
                return Cow::Owned(match lang {
                    ResolvedLang::ZhTw => {
                        format!("已複製至 Spotify 歌單「{pl_title}」：成功匯入 {counts} 首")
                    }
                    ResolvedLang::En => {
                        format!("Copied to Spotify playlist \"{pl_title}\": imported {counts} tracks")
                    }
                    ResolvedLang::Ja => {
                        format!("Spotify プレイリスト「{pl_title}」にコピー完了：{counts} 曲を追加しました")
                    }
                    ResolvedLang::Ko => {
                        format!("Spotify 플레이리스트 \"{pl_title}\"에 복사 완료: {counts}곡 가져옴")
                    }
                    ResolvedLang::ZhCn => input.to_string(),
                });
            }
        }
    }
    if let Some(rest) = input.strip_prefix("已在 Spotify 匹配成功 ") {
        if let Some(counts) = rest.strip_suffix(" 首（登录后可自动写入云端歌单）") {
            return Cow::Owned(match lang {
                ResolvedLang::ZhTw => {
                    format!("已在 Spotify 配對成功 {counts} 首（登入後可自動寫入雲端歌單）")
                }
                ResolvedLang::En => {
                    format!("Matched {counts} tracks on Spotify (sign in to save directly to a cloud playlist)")
                }
                ResolvedLang::Ja => {
                    format!("Spotify で {counts} 曲を照合しました（ログインするとクラウドプレイリストへ自動保存できます）")
                }
                ResolvedLang::Ko => {
                    format!("Spotify에서 {counts}곡 매칭 완료 (로그인 시 클라우드 플레이리스트에 자동 저장)")
                }
                ResolvedLang::ZhCn => input.to_string(),
            });
        }
    }
    if let Some(err) = input.strip_prefix("已建歌单但写入曲目失败：") {
        let p = pick(
            lang,
            [
                "已建歌單但寫入曲目失敗：",
                "Playlist created, but adding tracks failed: ",
                "プレイリストは作成されましたが曲の追加に失敗しました：",
                "플레이리스트는 생성되었으나 곡 추가에 실패했습니다: ",
            ],
        );
        return Cow::Owned(format!("{p}{err}"));
    }
    if let Some(rest) = input.strip_prefix("多源上传资料库 (实验性) · 待同步 ") {
        if let Some(cnt) = rest.strip_suffix(" 首") {
            return Cow::Owned(match lang {
                ResolvedLang::ZhTw => format!("多源上傳資料庫 (實驗性) · 待同步 {cnt} 首"),
                ResolvedLang::En => format!("Multi-Source Library Upload (Beta) · {cnt} Pending"),
                ResolvedLang::Ja => format!("マルチソースライブラリ追加 (実験的) · 同期待ち {cnt} 曲"),
                ResolvedLang::Ko => format!("멀티소스 보관함 업로드 (실험적) · 대기 {cnt}곡"),
                ResolvedLang::ZhCn => input.to_string(),
            });
        }
    }
    if !input.contains(" · ") {
        if let Some(rest) = input.strip_prefix("已登录：") {
            let p = pick(lang, ["已登入：", "Signed in: ", "ログイン中：", "로그인됨: "]);
            return Cow::Owned(format!("{p}{rest}"));
        }
        if let Some(rest) = input.strip_prefix("设备：") {
            let p = pick(lang, ["裝置：", "Device: ", "デバイス：", "기기: "]);
            return Cow::Owned(format!("{p}{rest}"));
        }
    }
    if let Some(translated_pe) = translate_pe_static_segment(input, lang) {
        return Cow::Owned(translated_pe);
    }
    if let Some(translated_hist) = translate_history_badge_segment(input, lang) {
        return Cow::Owned(translated_hist);
    }
    if let Some(translated_loc) = translate_local_lyrics_segment(input, lang) {
        return Cow::Owned(translated_loc);
    }
    if input.contains(" · ") {
        // Translate known UI-only composite quality/channel/diagnostic badges
        // (e.g. "Hi-Res 无损 · 杜比全景声", "1.1792.39942.0 · 1.1792+ 标准分支 · PE 静态解析 (56 项)")
        let parts: Vec<&str> = input.split(" · ").collect();
        let mut any_hit = false;
        let mapped: Vec<Cow<'_, str>> = parts
            .iter()
            .map(|p| {
                if let Some(&vals) = EXACT_TABLE.get(*p) {
                    any_hit = true;
                    Cow::Borrowed(pick(lang, vals))
                } else if let Some(pe) = translate_pe_static_segment(p, lang) {
                    any_hit = true;
                    Cow::Owned(pe)
                } else if let Some(hist) = translate_history_badge_segment(p, lang) {
                    any_hit = true;
                    Cow::Owned(hist)
                } else if let Some(loc) = translate_local_lyrics_segment(p, lang) {
                    any_hit = true;
                    Cow::Owned(loc)
                } else if let Some(rest) = p.strip_prefix("已登录：") {
                    any_hit = true;
                    let pre = pick(lang, ["已登入：", "Signed in: ", "ログイン中：", "로그인됨: "]);
                    Cow::Owned(format!("{pre}{rest}"))
                } else if let Some(rest) = p.strip_prefix("设备：") {
                    any_hit = true;
                    let pre = pick(lang, ["裝置：", "Device: ", "デバイス：", "기기: "]);
                    Cow::Owned(format!("{pre}{rest}"))
                } else {
                    Cow::Borrowed(*p)
                }
            })
            .collect();
        if any_hit {
            return Cow::Owned(mapped.join(" · "));
        }
    }

    Cow::Borrowed(input)
}

fn translate_history_badge_segment(seg: &str, lang: ResolvedLang) -> Option<String> {
    if let Some(pnum) = seg.strip_prefix("播放 P") {
        if !pnum.is_empty() && pnum.chars().all(|c| c.is_ascii_digit()) {
            return Some(match lang {
                ResolvedLang::ZhTw => format!("播放 P{pnum}"),
                ResolvedLang::En => format!("Play P{pnum}"),
                ResolvedLang::Ja => format!("P{pnum} を再生"),
                ResolvedLang::Ko => format!("P{pnum} 재생"),
                ResolvedLang::ZhCn => seg.to_string(),
            });
        }
    }
    if let Some(rest) = seg.strip_prefix("播放 ") {
        if let Some(cnt) = rest.strip_suffix(" 次") {
            if !cnt.is_empty() && cnt.chars().all(|c| c.is_ascii_digit()) {
                return Some(match lang {
                    ResolvedLang::ZhTw => format!("播放 {cnt} 次"),
                    ResolvedLang::En => format!("{cnt} plays"),
                    ResolvedLang::Ja => format!("{cnt} 回再生"),
                    ResolvedLang::Ko => format!("{cnt}회 재생"),
                    ResolvedLang::ZhCn => seg.to_string(),
                });
            }
        }
    }
    if let Some(cnt) = seg.strip_suffix(" 次") {
        if !cnt.is_empty() && cnt.chars().all(|c| c.is_ascii_digit()) {
            return Some(match lang {
                ResolvedLang::ZhTw => format!("{cnt} 次"),
                ResolvedLang::En => format!("{cnt} plays"),
                ResolvedLang::Ja => format!("{cnt} 回"),
                ResolvedLang::Ko => format!("{cnt}회"),
                ResolvedLang::ZhCn => seg.to_string(),
            });
        }
    }
    if let Some(ts) = seg.strip_prefix("看到 ") {
        if !ts.is_empty() && ts.chars().all(|c| c.is_ascii_digit() || c == ':') {
            return Some(match lang {
                ResolvedLang::ZhTw => format!("看到 {ts}"),
                ResolvedLang::En => format!("At {ts}"),
                ResolvedLang::Ja => format!("{ts} まで再生"),
                ResolvedLang::Ko => format!("{ts}까지 재생"),
                ResolvedLang::ZhCn => seg.to_string(),
            });
        }
    }
    if let Some(n) = seg.strip_suffix(" 分钟前") {
        if !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()) {
            return Some(match lang {
                ResolvedLang::ZhTw => format!("{n} 分鐘前"),
                ResolvedLang::En => format!("{n}m ago"),
                ResolvedLang::Ja => format!("{n} 分前"),
                ResolvedLang::Ko => format!("{n}분 전"),
                ResolvedLang::ZhCn => seg.to_string(),
            });
        }
    }
    if let Some(n) = seg.strip_suffix(" 小时前") {
        if !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()) {
            return Some(match lang {
                ResolvedLang::ZhTw => format!("{n} 小時前"),
                ResolvedLang::En => format!("{n}h ago"),
                ResolvedLang::Ja => format!("{n} 時間前"),
                ResolvedLang::Ko => format!("{n}시간 전"),
                ResolvedLang::ZhCn => seg.to_string(),
            });
        }
    }
    if let Some(n) = seg.strip_suffix(" 天前") {
        if !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()) {
            return Some(match lang {
                ResolvedLang::ZhTw => format!("{n} 天前"),
                ResolvedLang::En => format!("{n}d ago"),
                ResolvedLang::Ja => format!("{n} 日前"),
                ResolvedLang::Ko => format!("{n}일 전"),
                ResolvedLang::ZhCn => seg.to_string(),
            });
        }
    }
    None
}

fn translate_local_lyrics_segment(seg: &str, lang: ResolvedLang) -> Option<String> {
    if let Some(n) = seg.strip_suffix(" 首歌曲") {
        if !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()) {
            return Some(match lang {
                ResolvedLang::ZhTw => format!("{n} 首歌曲"),
                ResolvedLang::En => format!("{n} Songs"),
                ResolvedLang::Ja => format!("{n} 曲"),
                ResolvedLang::Ko => format!("{n}곡"),
                ResolvedLang::ZhCn => seg.to_string(),
            });
        }
    }
    if let Some(rest) = seg.strip_prefix("歌词库 ") {
        if let Some(n) = rest.strip_suffix(" 份") {
            if !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()) {
                return Some(match lang {
                    ResolvedLang::ZhTw => format!("歌詞庫 {n} 份"),
                    ResolvedLang::En => format!("{n} Lyrics"),
                    ResolvedLang::Ja => format!("歌詞庫 {n} 件"),
                    ResolvedLang::Ko => format!("가사 {n}개"),
                    ResolvedLang::ZhCn => seg.to_string(),
                });
            }
        }
    }
    if let Some(rest) = seg.strip_prefix("已配置 ") {
        if let Some(n) = rest.strip_suffix(" 个音乐源") {
            if !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()) {
                return Some(match lang {
                    ResolvedLang::ZhTw => format!("已設定 {n} 個音樂來源"),
                    ResolvedLang::En => format!("{n} music sources configured"),
                    ResolvedLang::Ja => format!("{n}件の音源を設定済み"),
                    ResolvedLang::Ko => format!("음악 소스 {n}개 설정됨"),
                    ResolvedLang::ZhCn => seg.to_string(),
                });
            }
        }
    }
    if let Some((l_part, rest)) = seg.split_once(" 个歌词库目录（") {
        if let Some(n_part) = rest.strip_suffix(" 份歌词）") {
            if !l_part.is_empty()
                && l_part.chars().all(|c| c.is_ascii_digit())
                && !n_part.is_empty()
                && n_part.chars().all(|c| c.is_ascii_digit())
            {
                return Some(match lang {
                    ResolvedLang::ZhTw => format!("{l_part} 個歌詞庫目錄（{n_part} 份歌詞）"),
                    ResolvedLang::En => format!("{l_part} lyrics folders ({n_part} files)"),
                    ResolvedLang::Ja => format!("歌詞フォルダ {l_part} 件（{n_part} 曲分）"),
                    ResolvedLang::Ko => format!("가사 폴더 {l_part}개 ({n_part}개 가사)"),
                    ResolvedLang::ZhCn => seg.to_string(),
                });
            }
        }
    }
    None
}

fn translate_pe_static_segment(seg: &str, lang: ResolvedLang) -> Option<String> {
    let rest = seg.strip_prefix("PE 静态解析 (")?;
    let cnt = rest.strip_suffix(" 项)")?;
    Some(match lang {
        ResolvedLang::ZhTw => format!("PE 靜態解析 ({cnt} 項)"),
        ResolvedLang::En => format!("PE Static ({cnt} cmds)"),
        ResolvedLang::Ja => format!("PE 静的解析 ({cnt} 件)"),
        ResolvedLang::Ko => format!("PE 정적 분석 ({cnt}개)"),
        ResolvedLang::ZhCn => seg.to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compat_and_mismatch_ui_strings_translate_in_all_five_locales() {
        let exact_keys = [
            "出现播放错误 · 点击查看",
            "Apple Music 内核版本与命令表",
            "AMPLibraryAgent 版本与控制指令映射",
            "检测命令表",
            "检测中...",
            "升级 Apple Music",
            "安装 Apple Music",
            "正在检测本机 Apple Music 版本与命令表...",
            "启动时自动静态解析 AMPLibraryAgent 命令表，支持 1.1792+ 与旧版自动兼容",
            "未检测到微软商店版 Apple Music 客户端",
            "原生 Apple Music 后端依赖微软商店版客户端（建议安装 1.1792+ 最新版）；也可点击上方「安装 Apple Music」前往商店安装，或切换为 Apple Music 网页后端。",
            "检测到旧版 Apple Music，已自动切换旧版兼容模式；旧版 AMPLibraryAgent 调试与维护成本较高，建议通过微软商店升级至 1.1792+。",
            "命令表与内置版本记录存在差异，已优先采用静态解析结果（点击「检测命令表」导出明细）",
            "清除错误提示",
            "打开日志目录",
            "正在检测 Apple Music 版本与命令表并写入日志...",
            "正在打开 Microsoft Store（Apple Music 页面）...",
            "已清除播放异常提示（历史诊断记录仍保留在日志文件中）",
            "播放指令响应异常（旧版 Apple Music 兼容模式）（点击左下角头像查看详情）",
            "播放异常：实际播放曲目与点播不一致（后续仅记录日志，点击左下角头像查看详情）",
            "切歌指令未生效，已记录诊断日志（点击左下角头像查看详情）",
            "检测到播放指令响应异常，已记录诊断日志（后续仅记录日志，点击左下角头像查看详情）",
        ];

        for key in exact_keys {
            assert_eq!(translate_ui_text_for(key, ResolvedLang::ZhCn), key);
            for lang in [
                ResolvedLang::ZhTw,
                ResolvedLang::En,
                ResolvedLang::Ja,
                ResolvedLang::Ko,
            ] {
                let tr = translate_ui_text_for(key, lang);
                assert_ne!(
                    tr.as_ref(),
                    key,
                    "missing translation for '{key}' in {lang:?}"
                );
            }
            let en = translate_ui_text_for(key, ResolvedLang::En);
            assert!(
                !contains_cjk(&en),
                "English translation still contains CJK: {en}"
            );
        }

        // Dynamic templates & composite ` · ` lines
        let templates = [
            "出现错误 (3) · 点击查看",
            "播放指令返回错误 (-50)，已记录诊断日志（点击左下角头像查看详情）",
            "播放指令返回错误 (-50)，已记录诊断日志（后续仅记录日志，点击左下角头像查看详情）",
            "播放异常详情 (2 条 · 14:32:08)",
            "发送指令：StartOrQueuePlayback (ID 5000) · 返回错误码：-50",
            "发送指令：SkipToNextItem (ID 5007)",
            "预期曲目：Song A (ID: 12345)",
            "实际播放：Song B (ID: 67890)",
            "会话内已记录最近 4 条异常，完整诊断上下文均已写入 amlight.log",
            "1.1792.39942.0 · 1.1792+ 标准分支 · PE 静态解析 (56 项)",
            "1.1540.23042.0 · 已切换旧版兼容模式（建议升级至 1.1792+）",
            "命令表检测完成：1.1792.39942.0 · PE 静态解析 (56 项) · GetLyrics=5028",
            "GetLyrics=5028 · GetPrefs=5036 · 运行时探针已校验",
        ];

        for sample in templates {
            assert_eq!(translate_ui_text_for(sample, ResolvedLang::ZhCn), sample);
            for lang in [
                ResolvedLang::ZhTw,
                ResolvedLang::En,
                ResolvedLang::Ja,
                ResolvedLang::Ko,
            ] {
                let tr = translate_ui_text_for(sample, lang);
                assert_ne!(
                    tr.as_ref(),
                    sample,
                    "template failed to translate '{sample}' in {lang:?}"
                );
            }
            let en = translate_ui_text_for(sample, ResolvedLang::En);
            assert!(
                !contains_cjk(&en),
                "English template translation still contains CJK: {en}"
            );
        }
    }

    #[test]
    fn artist_release_categories_and_tabs_translate_in_all_five_locales() {
        let exact_cases: &[(&str, &str, &str, &str, &str)] = &[
            ("全部", "全部", "All", "すべて", "전체"),
            ("专辑", "專輯", "Albums", "アルバム", "앨범"),
            ("专辑与单曲", "專輯與單曲", "Albums & Singles", "アルバム＆シングル", "앨범 및 싱글"),
            ("单曲与 EP", "單曲與 EP", "Singles & EPs", "シングル＆EP", "싱글 및 EP"),
            ("现场专辑", "現場專輯", "Live Albums", "ライブアルバム", "라이브 앨범"),
            ("合辑", "合輯", "Compilations", "コンピレーション", "컴필레이션"),
            ("参与作品", "參與作品", "Appears On", "参加作品", "참여 앨범"),
            ("查看全部", "查看全部", "See All", "すべて表示", "모두 보기"),
        ];

        for &(zh_cn, zh_tw, en, ja, ko) in exact_cases {
            assert_eq!(translate_ui_text_for(zh_cn, ResolvedLang::ZhCn), zh_cn);
            assert_eq!(translate_ui_text_for(zh_cn, ResolvedLang::ZhTw), zh_tw);
            assert_eq!(translate_ui_text_for(zh_cn, ResolvedLang::En), en);
            assert_eq!(translate_ui_text_for(zh_cn, ResolvedLang::Ja), ja);
            assert_eq!(translate_ui_text_for(zh_cn, ResolvedLang::Ko), ko);
            assert!(
                !contains_cjk(en),
                "English artist category still contains CJK: {en}"
            );
        }

        let dynamic_cases: &[(&str, &str, &str, &str, &str)] = &[
            ("专辑 (13)", "專輯 (13)", "Albums (13)", "アルバム (13)", "앨범 (13)"),
            ("单曲与 EP (42)", "單曲與 EP (42)", "Singles & EPs (42)", "シングル＆EP (42)", "싱글 및 EP (42)"),
            ("现场专辑 (2)", "現場專輯 (2)", "Live Albums (2)", "ライブアルバム (2)", "라이브 앨범 (2)"),
            ("合辑 (2)", "合輯 (2)", "Compilations (2)", "コンピレーション (2)", "컴필레이션 (2)"),
            ("参与作品 (10)", "參與作品 (10)", "Appears On (10)", "参加作品 (10)", "참여 앨범 (10)"),
            ("查看全部 (42) ›", "查看全部 (42) ›", "See All (42) ›", "すべて表示 (42) ›", "모두 보기 (42) ›"),
            ("查看全部 (2) ›", "查看全部 (2) ›", "See All (2) ›", "すべて表示 (2) ›", "모두 보기 (2) ›"),
        ];

        for &(zh_cn, zh_tw, en, ja, ko) in dynamic_cases {
            assert_eq!(translate_ui_text_for(zh_cn, ResolvedLang::ZhCn), zh_cn);
            assert_eq!(translate_ui_text_for(zh_cn, ResolvedLang::ZhTw), zh_tw);
            assert_eq!(translate_ui_text_for(zh_cn, ResolvedLang::En), en);
            assert_eq!(translate_ui_text_for(zh_cn, ResolvedLang::Ja), ja);
            assert_eq!(translate_ui_text_for(zh_cn, ResolvedLang::Ko), ko);
            assert!(
                !contains_cjk(en),
                "English dynamic artist tab/button still contains CJK: {en}"
            );
        }

        // Negative guard: non-numeric parenthetical titles must never be mangled
        assert_eq!(
            translate_ui_text_for("专辑 (Deluxe)", ResolvedLang::En),
            "专辑 (Deluxe)"
        );
        assert_eq!(
            translate_ui_text_for("参与作品 (Live)", ResolvedLang::Ja),
            "参与作品 (Live)"
        );
    }

    #[test]
    fn local_nas_bilibili_and_sleep_timer_translate_in_all_five_locales() {
        let exact_keys = [
            "本地与 NAS",
            "B 站音频",
            "本地与 NAS 音乐库",
            "B 站音频 · 助眠与电台",
            "添加本地文件夹",
            "打开音频文件",
            "添加网络源",
            "重新扫描曲库",
            "测试连接",
            "保存并扫描",
            "音频音质档位",
            "省流 64k",
            "标准 132k",
            "极高 192k",
            "无损 FLAC · 杜比",
            "定时关闭",
            "播完当前曲目后暂停",
            "定时关闭已触发，已暂停播放",
            "⏱ 播完停",
        ];
        for key in exact_keys {
            assert_eq!(translate_ui_text_for(key, ResolvedLang::ZhCn), key);
            for lang in [ResolvedLang::En, ResolvedLang::Ja, ResolvedLang::Ko] {
                let tr = translate_ui_text_for(key, lang);
                assert_ne!(tr.as_ref(), key, "missing translation for '{key}' in {lang:?}");
            }
            let en = translate_ui_text_for(key, ResolvedLang::En);
            assert!(!contains_cjk(&en), "English translation contains CJK: {en}");
        }

        let templates = [
            "剩余 28:14",
            "定时关闭已开启：30 分钟后暂停播放",
            "本地/NAS · 2 个源",
            "已配置 3 个音乐源",
            "B 站 · 助眠电台",
            "B 站音频音质已设为：极高 192k",
            "正在播放所选的 4 首本地音频",
        ];
        for sample in templates {
            assert_eq!(translate_ui_text_for(sample, ResolvedLang::ZhCn), sample);
            for lang in [ResolvedLang::En, ResolvedLang::Ja, ResolvedLang::Ko] {
                let tr = translate_ui_text_for(sample, lang);
                assert_ne!(tr.as_ref(), sample, "missing template for '{sample}' in {lang:?}");
            }
        }
        assert!(!contains_cjk(&translate_ui_text_for("剩余 28:14", ResolvedLang::En)));
        assert!(!contains_cjk(&translate_ui_text_for("定时关闭已开启：30 分钟后暂停播放", ResolvedLang::En)));
        assert!(!contains_cjk(&translate_ui_text_for("本地/NAS · 2 个源", ResolvedLang::En)));
        assert!(!contains_cjk(&translate_ui_text_for("B 站音频音质已设为：极高 192k", ResolvedLang::En)));
    }

    #[test]
    fn am_upload_virtual_playlist_and_sync_strings_translate_in_all_five_locales() {
        let exact_keys = [
            "未命中歌曲自动下载转码并上传 Apple Music 资料库",
            "打开导入目录",
            "上传本地音频",
            "上传转码中...",
            "同步至 Apple Music",
            "同步资料库",
            "同步验证中...",
            "取消同步",
            "重试同步此曲",
            "移出虚拟歌单",
            "移除待上传",
            "删除虚拟歌单",
            "添加到其他歌单 ›",
            "添加到其他歌单 ▾",
            "被 Apple Music 拒收 (Not Added)",
            "被拒收 · 重试",
            "本地虚拟歌单",
            "混合播放列表",
            "本地虚拟歌单（未登录云端）",
            "已取消 Apple Music 资料库同步",
            "云端验证失败：Media-User-Token 已过期，请前往设置重新绑定",
            "待同步 · 混合歌单曲目",
            "转码并上传至 Apple Music 资料库",
            "添加到 Apple Music 歌单 ›",
            "添加到 Apple Music 歌单 ▾",
            "待同步",
            "等待云端确认",
            "未验证 · 重试",
        ];
        for key in exact_keys {
            assert_eq!(translate_ui_text_for(key, ResolvedLang::ZhCn), key);
            for lang in [ResolvedLang::En, ResolvedLang::Ja, ResolvedLang::Ko] {
                let tr = translate_ui_text_for(key, lang);
                assert_ne!(tr.as_ref(), key, "missing translation for '{key}' in {lang:?}");
            }
            let en = translate_ui_text_for(key, ResolvedLang::En);
            assert!(!contains_cjk(&en), "English translation contains CJK: {en}");
        }

        let templates = [
            "推送至 Apple Music (3)",
            "同步资料库 (4)",
            "同步歌单 (2)",
            "待同步至 Apple Music 资料库（5 首）",
            "被 Apple Music 拒收：corrupt.m4a",
            "虚拟歌单 · 3 首",
            "待播清单（混合队列 · 6）",
        ];
        for sample in templates {
            assert_eq!(translate_ui_text_for(sample, ResolvedLang::ZhCn), sample);
            for lang in [ResolvedLang::En, ResolvedLang::Ja, ResolvedLang::Ko] {
                let tr = translate_ui_text_for(sample, lang);
                assert_ne!(tr.as_ref(), sample, "missing template for '{sample}' in {lang:?}");
            }
        }
        assert!(!contains_cjk(&translate_ui_text_for("待同步至 Apple Music 资料库（5 首）", ResolvedLang::En)));
        assert!(!contains_cjk(&translate_ui_text_for("同步歌单 (2)", ResolvedLang::En)));
        assert!(!contains_cjk(&translate_ui_text_for("待播清单（混合队列 · 6）", ResolvedLang::En)));
    }

    #[test]
    fn tray_output_popover_heartbeat_and_fm_translate_in_all_five_locales() {
        let exact_keys = [
            "显示主窗口",
            "播放 / 暂停",
            "上一首",
            "下一首",
            "退出 AM Light",
            "关闭 AM Light",
            "您希望最小化到系统托盘继续在后台运行，还是直接退出程序？",
            "记住我的选择（可在设置中修改）",
            "最小化到托盘",
            "直接退出",
            "关闭窗口时",
            "每次询问",
            "AM Light 已最小化到系统托盘",
            "点击右下角托盘图标（如未直接显示可在 ^ 折叠区查看）可随时恢复主窗口",
            "系统托盘图标注册失败，已改为最小化到任务栏",
            "(搁置功能 大概率不能用)",
            "跟随系统默认",
            "自动跟随 Windows 默认输出",
            "系统默认",
            "选择音频输出设备",
            "未检测到可用输出设备",
            "音频输出已设为：跟随系统默认",
            "心动模式",
            "正在开启网易云心动模式...",
            "请先在「设置 -> 网易云音乐」登录账号后再开启心动模式",
            "未找到「我喜欢的音乐」歌单，请先登录网易云账号",
            "「我喜欢的音乐」暂无歌曲，请先收藏歌曲后再开启心动模式",
            "正在加载网易云私人 FM...",
            "私人 FM 已自动补充新曲",
        ];
        for key in exact_keys {
            assert_eq!(translate_ui_text_for(key, ResolvedLang::ZhCn), key);
            for lang in [ResolvedLang::En, ResolvedLang::Ja, ResolvedLang::Ko] {
                let tr = translate_ui_text_for(key, lang);
                assert_ne!(tr.as_ref(), key, "missing translation for '{key}' in {lang:?}");
            }
            let en = translate_ui_text_for(key, ResolvedLang::En);
            assert!(!contains_cjk(&en), "English translation contains CJK: {en}");
        }

        let templates = [
            "跟随系统默认 (Speakers Realtek)",
            "已开启网易云心动模式 (32 首)",
            "已开启网易云私人 FM (9 首)",
        ];
        for sample in templates {
            assert_eq!(translate_ui_text_for(sample, ResolvedLang::ZhCn), sample);
            for lang in [
                ResolvedLang::ZhTw,
                ResolvedLang::En,
                ResolvedLang::Ja,
                ResolvedLang::Ko,
            ] {
                let tr = translate_ui_text_for(sample, lang);
                assert_ne!(tr.as_ref(), sample, "missing template for '{sample}' in {lang:?}");
            }
            let en = translate_ui_text_for(sample, ResolvedLang::En);
            assert!(!contains_cjk(&en), "English template contains CJK: {en}");
        }
    }

    #[test]
    fn visual_render_tier_strings_translate_in_all_five_locales() {
        let keys = [
            "视觉渲染档位",
            "高：完整液态玻璃折射与色散采样，保留原始画质（不影响歌词）",
            "中：视觉接近无损，适度降低液态玻璃 GPU 占用（不影响歌词）",
            "低（默认）：轻量液态玻璃采样，更省电流畅（不影响歌词）",
            "歌词标注强调效果",
            "自动检测强调效果",
            "发光",
            "原装后端配置引导",
            "配置已完成 · 查看教程",
            "已完成 0/3 步 · 点击展开配置教程",
            "已完成 1/3 步 · 点击展开配置教程",
            "已完成 2/3 步 · 点击展开配置教程",
            "打开商店",
            "1. 安装并登录原装客户端",
            "从 Microsoft Store 安装 Apple Music（推荐 >= 1.1792），登录已订阅账号并任选曲目播放 1 秒激活本机权限。",
            "2. 同步原装端账号与地区",
            "点击右侧「同步原装端」自动读取订阅状态与内容地区。",
            "3. 配置个人资料库 Token",
            "点击「打开网页端」登录 music.apple.com，按 F12 → Application → Cookies 复制 media-user-token 并点「粘贴保存」。",
            "4. 播放异常 / 点歌秒切修复",
            "若出现无声或秒切，点击「重新检测」或下方「一键修复」处理 Anisette / DRM 权限。",
        ];
        for key in keys {
            assert_eq!(translate_ui_text_for(key, ResolvedLang::ZhCn), key);
            for lang in [
                ResolvedLang::ZhTw,
                ResolvedLang::En,
                ResolvedLang::Ja,
                ResolvedLang::Ko,
            ] {
                let tr = translate_ui_text_for(key, lang);
                assert_ne!(tr.as_ref(), key, "missing translation for '{key}' in {lang:?}");
            }
            let en = translate_ui_text_for(key, ResolvedLang::En);
            assert!(!contains_cjk(&en), "English translation contains CJK: {en}");
        }

        // Exact check for single-char tier labels (`高`/`中`/`低`) & shared-glyph chips (`放大`/`飘动`)
        assert_eq!(translate_ui_text_for("高", ResolvedLang::ZhCn), "高");
        assert_eq!(translate_ui_text_for("高", ResolvedLang::ZhTw), "高");
        assert_eq!(translate_ui_text_for("高", ResolvedLang::En), "High");
        assert_eq!(translate_ui_text_for("高", ResolvedLang::Ja), "高");
        assert_eq!(translate_ui_text_for("高", ResolvedLang::Ko), "높음");

        assert_eq!(translate_ui_text_for("中", ResolvedLang::ZhCn), "中");
        assert_eq!(translate_ui_text_for("中", ResolvedLang::ZhTw), "中");
        assert_eq!(translate_ui_text_for("中", ResolvedLang::En), "Medium");
        assert_eq!(translate_ui_text_for("中", ResolvedLang::Ja), "中");
        assert_eq!(translate_ui_text_for("中", ResolvedLang::Ko), "중간");

        assert_eq!(translate_ui_text_for("低", ResolvedLang::ZhCn), "低");
        assert_eq!(translate_ui_text_for("低", ResolvedLang::ZhTw), "低");
        assert_eq!(translate_ui_text_for("低", ResolvedLang::En), "Low");
        assert_eq!(translate_ui_text_for("低", ResolvedLang::Ja), "低");
        assert_eq!(translate_ui_text_for("低", ResolvedLang::Ko), "낮음");

        for (zh_cn, zh_tw, en, ja, ko) in [
            ("发光", "發光", "Glow", "発光", "발광"),
            ("放大", "放大", "Scale", "拡大", "확대"),
            ("飘动", "飄動", "Float", "浮遊", "부유"),
        ] {
            assert_eq!(translate_ui_text_for(zh_cn, ResolvedLang::ZhCn), zh_cn);
            assert_eq!(translate_ui_text_for(zh_cn, ResolvedLang::ZhTw), zh_tw);
            assert_eq!(translate_ui_text_for(zh_cn, ResolvedLang::En), en);
            assert_eq!(translate_ui_text_for(zh_cn, ResolvedLang::Ja), ja);
            assert_eq!(translate_ui_text_for(zh_cn, ResolvedLang::Ko), ko);
        }
    }

    #[test]
    fn spotify_and_experimental_upload_strings_translate_in_all_five_locales() {
        let exact_keys = [
            "Spotify (实验性)",
            "实验性功能：通过内置 Edge 网页引擎（Widevine）与 Spotify Web API 播放与控制曲库，目前处于测试阶段，可能存在较多 Bug",
            "搜索 Spotify 歌曲、专辑、艺人，或粘贴 Spotify 链接",
            "Spotify (实验性) · 主页",
            "Spotify · 发现与新发行",
            "Spotify · 随心听",
            "Spotify · 已点赞的歌曲",
            "Spotify 网页播放引擎 (实验性)",
            "实验性 / 测试功能：基于内置 Edge 网页引擎与 Spotify Web API，当前可能存在登录失效、限流或播控异常，欢迎反馈",
            "连接 Spotify 账号 (实验性)",
            "打开 Spotify 登录窗口",
            "同步网页令牌",
            "粘贴令牌",
            "验证账号",
            "关闭网页引擎",
            "多源上传资料库 (实验性)",
            "上传本地音频 (实验性)",
            "Apple Music 资料库同步状态 (实验性)",
            "本地虚拟歌单 (实验性) · 未登录云端",
        ];
        for key in exact_keys {
            assert_eq!(translate_ui_text_for(key, ResolvedLang::ZhCn), key);
            for lang in [
                ResolvedLang::ZhTw,
                ResolvedLang::En,
                ResolvedLang::Ja,
                ResolvedLang::Ko,
            ] {
                let tr = translate_ui_text_for(key, lang);
                assert_ne!(tr.as_ref(), key, "missing translation for '{key}' in {lang:?}");
            }
            let en = translate_ui_text_for(key, ResolvedLang::En);
            assert!(!contains_cjk(&en), "English translation contains CJK: {en}");
        }

        let templates = [
            "多源上传资料库 (实验性) · 待同步 3 首",
            "已登录：Alice · 设备：Web Player (Edge) · 令牌已同步",
            "设备：Web Player (Edge)",
        ];
        for sample in templates {
            assert_eq!(translate_ui_text_for(sample, ResolvedLang::ZhCn), sample);
            for lang in [
                ResolvedLang::ZhTw,
                ResolvedLang::En,
                ResolvedLang::Ja,
                ResolvedLang::Ko,
            ] {
                let tr = translate_ui_text_for(sample, lang);
                assert_ne!(tr.as_ref(), sample, "missing template for '{sample}' in {lang:?}");
            }
            let en = translate_ui_text_for(sample, ResolvedLang::En);
            assert!(!contains_cjk(&en), "English template contains CJK: {en}");
        }
    }

    #[test]
    fn lyrics_cover_clarity_strings_translate_in_all_five_locales() {
        let exact_cases: &[(&str, &str, &str, &str, &str)] = &[
            (
                "歌词页封面清晰度",
                "歌詞頁封面清晰度",
                "Lyrics Cover Clarity",
                "歌詞画面のカバー画質",
                "가사 화면 커버 선명도",
            ),
            (
                "仅作用于歌词页（自动：2K 及以上物理分辨率关闭压缩，切歌时生效）",
                "僅作用於歌詞頁（自動：2K 及以上實體解析度關閉壓縮，切歌時生效）",
                "Lyrics page only (Auto: disables compression at 2K+ physical resolution; applies on next track)",
                "歌詞画面のみ適用（自動：物理解像度2K以上で圧縮オフ、次の曲から反映）",
                "가사 화면에만 적용 (자동: 2K 이상 물리 해상도에서 압축 끄기, 다음 곡부터 적용)",
            ),
            ("自动", "自動", "Auto", "自動", "자동"),
            ("开启压缩", "開啟壓縮", "Compressed", "圧縮オン", "압축 켜기"),
            ("关闭压缩", "關閉壓縮", "Uncompressed", "圧縮オフ", "압축 끄기"),
        ];

        for &(zh_cn, zh_tw, en, ja, ko) in exact_cases {
            assert_eq!(translate_ui_text_for(zh_cn, ResolvedLang::ZhCn), zh_cn);
            assert_eq!(translate_ui_text_for(zh_cn, ResolvedLang::ZhTw), zh_tw);
            assert_eq!(translate_ui_text_for(zh_cn, ResolvedLang::En), en);
            assert_eq!(translate_ui_text_for(zh_cn, ResolvedLang::Ja), ja);
            assert_eq!(translate_ui_text_for(zh_cn, ResolvedLang::Ko), ko);
            assert!(
                !contains_cjk(en),
                "English lyrics cover clarity string still contains CJK: {en}"
            );
        }
    }

    #[test]
    fn multi_artist_picker_and_submenu_strings_translate_in_all_five_locales() {
        let exact_cases: &[(&str, &str, &str, &str, &str)] = &[(
            "选择要前往的艺人",
            "選擇要前往的藝人",
            "Choose Artist",
            "アーティストを選択",
            "아티스트 선택",
        )];
        for &(zh_cn, zh_tw, en, ja, ko) in exact_cases {
            assert_eq!(translate_ui_text_for(zh_cn, ResolvedLang::ZhCn), zh_cn);
            assert_eq!(translate_ui_text_for(zh_cn, ResolvedLang::ZhTw), zh_tw);
            assert_eq!(translate_ui_text_for(zh_cn, ResolvedLang::En), en);
            assert_eq!(translate_ui_text_for(zh_cn, ResolvedLang::Ja), ja);
            assert_eq!(translate_ui_text_for(zh_cn, ResolvedLang::Ko), ko);
            assert!(!contains_cjk(en), "English string contains CJK: {en}");
        }

        let templates: &[(&str, &str, &str, &str, &str)] = &[
            (
                "前往艺人 (3 位) ›",
                "前往藝人 (3 位) ›",
                "Go to Artist (3) ›",
                "アーティストへ (3 組) ›",
                "아티스트로 이동 (3명) ›",
            ),
            (
                "前往艺人 (2 位) ▾",
                "前往藝人 (2 位) ▾",
                "Go to Artist (2) ▾",
                "アーティストへ (2 組) ▾",
                "아티스트로 이동 (2명) ▾",
            ),
            (
                "前往艺人 · Tyler, The Creator",
                "前往藝人 · Tyler, The Creator",
                "Go to Artist · Tyler, The Creator",
                "アーティストへ · Tyler, The Creator",
                "아티스트로 이동 · Tyler, The Creator",
            ),
            (
                "未在当前平台找到艺人「SZA」",
                "未在目前平台找到藝人「SZA」",
                "Artist \"SZA\" not found on current platform",
                "現在のプラットフォームでアーティスト「SZA」が見つかりません",
                "현재 플랫폼에서 아티스트 \"SZA\"을(를) 찾을 수 없습니다",
            ),
            (
                "已将「Song」加入下一首播放",
                "已將「Song」加入下一首播放",
                "Queued \"Song\" to Play Next",
                "「Song」を次に再生へ追加しました",
                "\"Song\"을(를) 다음 재생에 추가했습니다",
            ),
        ];
        for &(zh_cn, zh_tw, en, ja, ko) in templates {
            assert_eq!(translate_ui_text_for(zh_cn, ResolvedLang::ZhCn), zh_cn);
            assert_eq!(translate_ui_text_for(zh_cn, ResolvedLang::ZhTw), zh_tw);
            assert_eq!(translate_ui_text_for(zh_cn, ResolvedLang::En), en);
            assert_eq!(translate_ui_text_for(zh_cn, ResolvedLang::Ja), ja);
            assert_eq!(translate_ui_text_for(zh_cn, ResolvedLang::Ko), ko);
            assert!(!contains_cjk(en), "English template contains CJK: {en}");
        }
    }

    #[test]
    fn native_player_device_and_ogg_errors_translate_in_all_five_locales() {
        let exact_cases: &[(&str, &str, &str, &str, &str)] = &[
            (
                "音频输出设备切换失败，请检查输出设备设置",
                "音訊輸出裝置切換失敗，請檢查輸出裝置設定",
                "Failed to switch audio output device. Please check your output device settings.",
                "オーディオ出力デバイスの切替に失敗しました。出力デバイス設定を確認してください",
                "오디오 출력 장치 전환에 실패했습니다. 출력 장치 설정을 확인해 주세요",
            ),
            (
                "当前系统未安装 OGG/Vorbis 解码器（可在 Microsoft Store 安装「Web 媒体扩展」），无法播放此 .ogg 文件",
                "目前系統未安裝 OGG/Vorbis 解碼器（可在 Microsoft Store 安裝「Web 媒體延伸模組」），無法播放此 .ogg 檔案",
                "OGG/Vorbis decoder is not installed on this system (install \"Web Media Extensions\" from Microsoft Store) - unable to play this .ogg file",
                "このシステムには OGG/Vorbis デコーダーがインストールされていません（Microsoft Store で「Web メディア拡張機能」をインストールしてください）。この .ogg ファイルを再生できません",
                "이 시스템에 OGG/Vorbis 디코더가 설치되어 있지 않아 이 .ogg 파일을 재생할 수 없습니다 (Microsoft Store에서 '웹 미디어 확장'을 설치하세요)",
            ),
        ];

        for &(zh_cn, zh_tw, en, ja, ko) in exact_cases {
            assert_eq!(translate_ui_text_for(zh_cn, ResolvedLang::ZhCn), zh_cn);
            assert_eq!(translate_ui_text_for(zh_cn, ResolvedLang::ZhTw), zh_tw);
            assert_eq!(translate_ui_text_for(zh_cn, ResolvedLang::En), en);
            assert_eq!(translate_ui_text_for(zh_cn, ResolvedLang::Ja), ja);
            assert_eq!(translate_ui_text_for(zh_cn, ResolvedLang::Ko), ko);
            assert!(
                !contains_cjk(en),
                "English native playback error still contains CJK: {en}"
            );
        }
    }

    #[test]
    fn web_am_zero_render_strings_translate_in_all_five_locales() {
        let exact_keys = [
            "AM 网页 (不推荐)",
            "Apple Music 网页版 (不推荐)",
            "不推荐：通过内置 Edge 后台零渲染引擎（MusicKit JS / Widevine）播放，音质上限为 AAC 256kbps 且依赖浏览器进程；建议优先使用 Apple Music 原生无损后端",
            "网页版 Apple Music 播放引擎 (后台零渲染引擎)",
            "网页版 Apple Music 播放引擎 (不推荐 · 后台零渲染引擎)",
            "启动 / 网页登录",
            "显示网页窗口",
            "切回后台无窗",
            "同步网页 Token",
            "关闭引擎",
            "默认使用无窗后台模式运行 MusicKit JS（支持 Widevine 完整曲库与电台，登录后自动切换至后台零渲染引擎并同步 Token）",
            "不推荐：音质上限为 AAC 256kbps 且依赖本机 Edge 进程，建议优先使用 Apple Music 原生无损后端。默认无窗后台运行 MusicKit JS（Widevine 完整曲库），登录后自动切回后台零渲染引擎并同步 Token。",
            "未启动（点击「启动 / 网页登录」或在曲库点击播放自动拉起后台零渲染引擎）",
            "正在启动后台无窗零渲染音频引擎...",
            "后台无窗零渲染引擎已就绪（未登录 Apple ID：可播官方试听，点击「启动 / 网页登录」解锁完整版）",
            "正在打开 Apple Music 网页登录窗口（登录成功后将自动切回无窗后台模式）...",
            "正在打开 Apple Music 网页登录窗口（请在弹出窗口登录 Apple ID）...",
            "已检测到 Apple ID 登录成功，已自动切换至后台无窗零渲染音频引擎",
            "已切换至后台零渲染引擎（无窗后台模式）",
            "正在关闭网页版 Apple Music 引擎...",
            "已关闭网页版 Apple Music 引擎进程",
            "网页 Apple Music 引擎已关闭",
        ];
        for key in exact_keys {
            assert_eq!(translate_ui_text_for(key, ResolvedLang::ZhCn), key);
            for lang in [
                ResolvedLang::ZhTw,
                ResolvedLang::En,
                ResolvedLang::Ja,
                ResolvedLang::Ko,
            ] {
                let tr = translate_ui_text_for(key, lang);
                assert_ne!(tr.as_ref(), key, "missing translation for '{key}' in {lang:?}");
            }
            let en = translate_ui_text_for(key, ResolvedLang::En);
            assert!(!contains_cjk(&en), "English translation contains CJK: {en}");
        }

        let templates = [
            "已切换播放后端：Apple Music 网页版 (不推荐)",
            "后台无窗零渲染引擎已就绪 · 已登录 Apple ID (CN 区 · 完整曲库)",
            "后台隐藏窗口引擎已就绪 · 已登录 Apple ID (US 区 · 完整曲库)",
            "网页窗口已就绪 · 已登录 Apple ID (JP 区 · 完整曲库)",
            "连接异常：timeout",
        ];
        for sample in templates {
            assert_eq!(translate_ui_text_for(sample, ResolvedLang::ZhCn), sample);
            for lang in [
                ResolvedLang::ZhTw,
                ResolvedLang::En,
                ResolvedLang::Ja,
                ResolvedLang::Ko,
            ] {
                let tr = translate_ui_text_for(sample, lang);
                assert_ne!(tr.as_ref(), sample, "missing template for '{sample}' in {lang:?}");
            }
            let en = translate_ui_text_for(sample, ResolvedLang::En);
            assert!(!contains_cjk(&en), "English template contains CJK: {en}");
        }
    }

    #[test]
    fn freeze_guard_idle_timeout_and_diag_banners_translate_in_all_five_locales() {
        let exact_keys = [
            "当前没有正在播放的歌曲",
            "已到达播放队列末尾",
            "已在队列第一首",
            "请先选择一首歌曲开始播放",
            "播放控制超时，已自动恢复界面，请在设置查看日志",
            "播放启动超时，已自动恢复界面，请在设置查看日志",
            "检测到上次运行出现异常卡死，已生成诊断日志，可在「设置 → 运行与崩溃日志」查看",
            "检测到上次运行出现异常崩溃，已生成诊断日志，可在「设置 → 运行与崩溃日志」查看",
            "正在关闭 Spotify 网页引擎...",
            "无法解析一起听房间曲目信息，请稍后重试",
            "访问本地/NAS 音频文件超时（请检查网络共享连接）",
            "音频流解码出错（MF_SOURCE_READERF_ERROR）",
            "Edge CDP 写入超时",
            "无效的数值参数",
        ];
        for key in exact_keys {
            assert_eq!(translate_ui_text_for(key, ResolvedLang::ZhCn), key);
            for lang in [
                ResolvedLang::ZhTw,
                ResolvedLang::En,
                ResolvedLang::Ja,
                ResolvedLang::Ko,
            ] {
                let tr = translate_ui_text_for(key, lang);
                assert_ne!(
                    tr.as_ref(),
                    key,
                    "missing translation for '{key}' in {lang:?}"
                );
            }
            let en = translate_ui_text_for(key, ResolvedLang::En);
            assert!(!contains_cjk(&en), "English translation contains CJK: {en}");
        }

        let templates = [
            "检测到锁重入死锁保护 [native_player::PLAYER]（持有点: control -> 重入点: get_playback_state），已自动拦截避免卡死",
            "等待锁超时 [native_player::PLAYER]（持锁线程 42 @ render_loop，已持有 3500ms，等待 3500ms，请求点: control），已自动报错兜底",
            "锁状态已损坏 [web_am_player::RUNTIME]（请求点: control），已自动拦截避免卡死",
            "锁状态已损坏并自动恢复 [spotify_player::RUNTIME]（请求点: shutdown），已执行兜底清理",
        ];
        for sample in templates {
            assert_eq!(translate_ui_text_for(sample, ResolvedLang::ZhCn), sample);
            for lang in [
                ResolvedLang::ZhTw,
                ResolvedLang::En,
                ResolvedLang::Ja,
                ResolvedLang::Ko,
            ] {
                let tr = translate_ui_text_for(sample, lang);
                assert_ne!(
                    tr.as_ref(),
                    sample,
                    "missing lock-fault template for '{sample}' in {lang:?}"
                );
            }
            let en = translate_ui_text_for(sample, ResolvedLang::En);
            assert!(
                !contains_cjk(&en),
                "English lock-fault template contains CJK: {en}"
            );
        }
    }

    #[test]
    fn phase2b_multiplatform_ui_strings_translate_in_all_five_locales() {
        let exact_keys = [
            "B 站音频 · 音乐与电台",
            "标准 128k AAC",
            "高音质 256k AAC",
            "自动优选",
            "阿里云 UPOS",
            "腾讯云 UPOS",
            "华为云 UPOS",
            "海外 Akamai",
            "Hi-Res 无损",
            "Spotify · 主页",
            "Spotify · 设置",
            "连接 Spotify 账号",
            "Spotify 账号与音频引擎",
            "粘贴令牌 / sp_dc",
            "Spotify 音质",
            "听歌记录上报 (Scrobble)",
            "CDN 节点优选",
            "优先杜比音轨 (Dolby)",
            "同步观看历史至 B 站",
            "听歌记录",
            "最近添加与听歌记录",
            "最近播放",
            "听歌排行 · 周榜",
            "听歌排行 · 总榜",
            "最近歌单与专辑",
            "清空本地记录",
            "暂无听歌记录",
            "暂无听歌排行数据",
            "暂无最近歌单与专辑",
            "收起 ▴",
            "刚刚",
        ];
        for key in exact_keys {
            assert_eq!(translate_ui_text_for(key, ResolvedLang::ZhCn), key);
            for lang in [
                ResolvedLang::En,
                ResolvedLang::Ja,
                ResolvedLang::Ko,
            ] {
                let tr = translate_ui_text_for(key, lang);
                assert_ne!(tr.as_ref(), key, "missing translation for '{key}' in {lang:?}");
            }
            let en = translate_ui_text_for(key, ResolvedLang::En);
            assert!(!contains_cjk(&en), "English translation contains CJK: {en}");
        }

        let templates = [
            "Spotify 音质偏好已设为：高音质 256k AAC",
            "B 站音频 CDN 偏好已设为：阿里云 UPOS",
            "播放 42 次",
            "看到 03:15",
            "12 分钟前",
            "5 小时前",
            "3 天前",
            "Artist · 播放 7 次",
            "Artist · 看到 01:02",
            "查看全部 ›",
        ];
        for sample in templates {
            assert_eq!(translate_ui_text_for(sample, ResolvedLang::ZhCn), sample);
            for lang in [
                ResolvedLang::En,
                ResolvedLang::Ja,
                ResolvedLang::Ko,
            ] {
                let tr = translate_ui_text_for(sample, lang);
                assert_ne!(tr.as_ref(), sample, "missing template for '{sample}' in {lang:?}");
            }
            let en = translate_ui_text_for(sample, ResolvedLang::En);
            assert!(!contains_cjk(&en), "English template contains CJK: {en}");
        }
    }

    #[test]
    fn audit_ui_docs_five_locale_translations() {
        let exact_keys = [
            "仅提取纯音频流播放（不下载视频画面），支持音乐区推荐、ASMR/播客、观看历史同步、多 P 合集与无损 FLAC",
            "纯 Rust Pathfinder/spclient 曲库与轻量 Widevine 音频引擎，支持主页推荐、最近播放、歌词同步与完整播放控制",
            "暂无最近收听的歌单或专辑",
            "暂无听歌排行数据（登录后自动同步，或开始播放歌曲累计记录）",
            "暂无听歌记录，开始播放任意曲目后将自动记录在此",
            "臻品母带 FLAC",
            "本周听歌排行",
            "所有时间排行",
            "每日推荐歌曲",
            "根据你的音乐口味每日更新",
            "周榜",
            "雷达",
            "历史",
            "动态",
            "Spotify 音频引擎运行中",
            "Spotify 音频引擎未启动（点击下方「打开 Spotify 登录窗口」一键启动）",
            "Spotify 音频引擎未启动，请先点击「打开 Spotify 登录窗口」",
            "正在关闭 Spotify 音频引擎...",
            "关闭音频引擎",
            "播放代理服务器",
            "播放代理地址",
            "检查更新使用代理",
            "更新代理地址",
            "点击编辑，支持 HTTP 或 HTTPS",
            "输入 HTTP 或 HTTPS 代理地址，按 Enter 保存，Esc 取消。",
            "代理地址已保存",
            "播放代理仅用于音乐源请求和音频流。更新代理仅用于检查、下载更新。输入代理地址后按 Enter 保存。",
            "提示：尚未登录 Spotify 账号，将先在 Spotify 曲库逐首匹配（登录后可自动写入云端歌单）。",
            "已连接 Spotify 账号：将自动逐首匹配 Spotify 曲库并新建云端歌单。",
        ];
        for key in exact_keys {
            assert_eq!(translate_ui_text_for(key, ResolvedLang::ZhCn), key);
            for lang in [
                ResolvedLang::ZhTw,
                ResolvedLang::En,
                ResolvedLang::Ja,
                ResolvedLang::Ko,
            ] {
                let tr = translate_ui_text_for(key, lang);
                assert_ne!(
                    tr.as_ref(),
                    key,
                    "missing translation for '{key}' in {lang:?}"
                );
            }
            let en = translate_ui_text_for(key, ResolvedLang::En);
            assert!(!contains_cjk(&en), "English translation contains CJK: {en}");
        }

        let templates = [
            "5 分钟前 · 3 次",
            "刚刚 · 3 次",
            "已复制至 Spotify 歌单「My Mix」：成功导入 12/15 首",
            "已在 Spotify 匹配成功 8/10 首（登录后可自动写入云端歌单）",
            "已建歌单但写入曲目失败：403",
        ];
        for sample in templates {
            assert_eq!(translate_ui_text_for(sample, ResolvedLang::ZhCn), sample);
            for lang in [
                ResolvedLang::ZhTw,
                ResolvedLang::En,
                ResolvedLang::Ja,
                ResolvedLang::Ko,
            ] {
                let tr = translate_ui_text_for(sample, lang);
                assert_ne!(
                    tr.as_ref(),
                    sample,
                    "missing template translation for '{sample}' in {lang:?}"
                );
            }
            let en = translate_ui_text_for(sample, ResolvedLang::En);
            assert!(!contains_cjk(&en), "English template contains CJK: {en}");
        }
        assert_eq!(
            translate_ui_text_for("5 分钟前 · 3 次", ResolvedLang::En),
            "5m ago · 3 plays"
        );
        assert_eq!(
            translate_ui_text_for("刚刚 · 3 次", ResolvedLang::En),
            "Just now · 3 plays"
        );
    }

    #[test]
    fn community_feedback_wave_five_locale_translations() {
        let exact_keys = [
            "QQ 扫码登录",
            "微信扫码登录",
            "打开手机「QQ」扫一扫",
            "打开手机「微信」扫一扫",
            "扫码确认后自动获取完整登录凭证并同步个人「我喜欢」与歌单。",
            "推荐使用 QQ / 微信扫码登录；若手动粘贴，需从 F12 → Network 复制包含 qm_keyst 的完整 Cookie 请求头。",
            "已保存的 QQ 音乐 Cookie 缺少 qm_keyst，请扫码登录或重新粘贴完整请求头 Cookie",
            "未配置 QQ 音乐账号（游客模式可浏览全站并播放免费曲目）",
            "正在生成 QQ 扫码登录二维码...",
            "正在生成微信扫码登录二维码...",
            "QQ 音乐扫码登录成功，正在同步账号与歌单...",
            "QQ 音乐扫码登录成功，已自动保存登录状态",
            "扫码已确认但未收到有效 QQ 音乐 Cookie，请重试或改用粘贴 Cookie",
            "Cookie 缺少 HttpOnly 的 qm_keyst / qqmusic_key（document.cookie 会省略该字段），请改用「QQ/微信扫码登录」或从 DevTools Network 复制完整 Cookie 请求头",
            "已保存 QQ 音乐 Cookie，正在验证账号并同步歌单...",
            "本地音乐",
            "扫描中...",
            "添加歌词库目录",
            "配置 NAS",
            "重新扫描",
            "文件夹",
            "歌词库",
            "筛选本地歌曲、艺人或专辑...",
            "暂无本地音乐",
            "正在扫描本地音乐...",
            "未找到匹配的本地歌曲",
            "未找到匹配的本地专辑",
            "未找到匹配的本地艺人",
            "未找到匹配的本地文件夹",
            "在资源管理器中显示",
            "未找到该本地曲目对应的磁盘文件",
            "该歌词库目录已在列表中，正在刷新索引...",
            "已添加歌词库目录，正在索引歌词...",
            "已移除歌词库目录",
            "本地音乐、NAS 与歌词库",
            "本地曲库与歌词目录",
            "支持本机硬盘、SMB/UNC、WebDAV、Subsonic 与独立歌词库目录，自动读取内嵌/GBK/TTML 歌词。",
            "繁体歌词自动隐藏翻译",
            "歌词背景渲染管线",
            "新版高精度",
            "经典轻量",
            "背景管线：新版高精度",
            "背景管线：经典轻量",
            "沉浸模式隐藏歌词页四角控件并在鼠标靠近时自动渐显；旧显卡或核显卡顿时可将背景渲染管线切为「经典轻量」即时降载。",
            "液态玻璃默认开启，在主界面与设置页的侧栏和浮层控件上实时折射背景；支持自定义纯色、图片、矢量 SVG 与动态背景。",
            "应用背景",
            "默认深黑",
            "纯色背景",
            "图片 / 矢量",
            "预设与自定义颜色",
            "背景压暗强度",
            "背景柔和模糊",
            "背景文件",
            "选择文件",
            "位图",
            "动图",
            "矢量 SVG",
            "动态 SVG",
            "视频",
            "支持 PNG / JPG / WebP / GIF / 静态与动态 SVG / MP4",
            "已应用自定义背景文件",
            "已恢复默认背景",
        ];
        for key in exact_keys {
            assert_eq!(translate_ui_text_for(key, ResolvedLang::ZhCn), key);
            for lang in [
                ResolvedLang::ZhTw,
                ResolvedLang::En,
                ResolvedLang::Ja,
                ResolvedLang::Ko,
            ] {
                let tr = translate_ui_text_for(key, lang);
                assert_ne!(
                    tr.as_ref(),
                    key,
                    "missing translation for '{key}' in {lang:?}"
                );
            }
            let en = translate_ui_text_for(key, ResolvedLang::En);
            assert!(!contains_cjk(&en), "English translation contains CJK: {en}");
        }

        let templates = [
            "歌词库 15 份",
            "目录与歌词库 (3) ▾",
            "目录与歌词库 (3) ›",
            "已添加 2 个本地音乐文件夹，正在扫描曲库...",
            "尚未添加音乐源（歌词库已索引 8 份）",
            "已配置 2 个音乐源 · 1 个歌词库目录（12 份歌词）",
            "验证 QQ 音乐账号失败: timeout",
            "生成 QQ 音乐二维码失败: network",
            "轮询状态异常：502",
        ];
        for sample in templates {
            assert_eq!(translate_ui_text_for(sample, ResolvedLang::ZhCn), sample);
            for lang in [
                ResolvedLang::ZhTw,
                ResolvedLang::En,
                ResolvedLang::Ja,
                ResolvedLang::Ko,
            ] {
                let tr = translate_ui_text_for(sample, lang);
                assert_ne!(
                    tr.as_ref(),
                    sample,
                    "missing template translation for '{sample}' in {lang:?}"
                );
            }
            let en = translate_ui_text_for(sample, ResolvedLang::En);
            assert!(!contains_cjk(&en), "English template contains CJK: {en}");
        }
        assert_eq!(translate_ui_text_for("42 首歌曲", ResolvedLang::En), "42 Songs");
        assert_eq!(translate_ui_text_for("42 首歌曲", ResolvedLang::Ja), "42 曲");
        assert_eq!(translate_ui_text_for("42 首歌曲", ResolvedLang::Ko), "42곡");
    }

    #[test]
    fn wave2_v030_ui_strings_five_locale_translations() {
        let strict_five_locale_keys = [
            "歌词字体大小",
            "歌词字体粗细",
            "歌词斜体显示",
            "自定义歌词字体",
            "中文歌词字体",
            "西文歌词字体",
            "按语种设置字体",
            "更多语种",
            "搜索语种",
            "全部语种",
            "常用语种",
            "没有匹配的语种",
            "已恢复该语种的默认字体",
            "自定义字体",
            "导入字体...",
            "恢复默认",
            "已恢复默认歌词字体",
            "已恢复默认西文字体",
            "全局媒体快捷键",
            "独立于 Windows 媒体键，后台或托盘时直接控制播放",
            "播放 / 暂停",
            "请按下快捷键…",
            "未设置",
            "已被占用",
            "兼容模式已生效",
            "兼容模式已生效：部分快捷键已自动通过兼容模式接管",
            "点击按键框自定义，Esc 取消，Backspace 清除单个键位",
            "部分快捷键被其他程序占用，请点击按键框更换组合键",
            "已恢复默认全局媒体快捷键",
            "请搭配 Ctrl / Alt / Shift 等修饰键，或使用 F1-F12 / 媒体键",
            "细体",
            "常规",
            "粗体",
            "管理目录 ▾",
            "管理目录 ›",
            "+ 添加文件夹",
            "音乐来源",
            "尚未添加音乐目录",
            "歌词库目录",
            "尚未添加歌词库目录",
            "歌单",
            "筛选本地专辑...",
            "筛选本地艺人...",
            "筛选本地文件夹...",
            "筛选本地歌单...",
            "清除筛选",
            "未找到匹配的本地歌单",
            "暂无本地歌单",
            "构建你的本地与 NAS 音乐库",
            "FLAC / ALAC / WAV / MP3 / AAC / OPUS · 支持 SMB / WebDAV / Subsonic 与拖放导入",
            "导出 JSON",
            "导出歌单为 JSON",
            "打开歌单",
            "正在获取歌单曲目以导出 JSON...",
            "当前没有可导出的歌单内容",
            "该歌单暂无可导出的曲目",
            "该虚拟歌单暂无可导出的曲目",
            "当前曲目非 QQ 音乐曲源，无法直接写入 QQ 歌单",
            "无效的 QQ 音乐目标歌单 ID",
            "Hi-Res 无损专区",
            "Hi-Res 演唱会与现场",
            "Hi-Res 器乐与古典",
            "Hi-Res 原创与翻唱",
            "Hi-Res 动漫与原声 OST",
            "Hi-Res 分类精选",
            "更多 Hi-Res 分类",
            "视频分 P 与合集",
            "B 站无损音质精选 · 优先拉取 FLAC 30251 纯音频流",
            "B 站无损音质精选 · 登录大会员可解锁 FLAC 30251",
            "无损母带 · 音乐现场 · 器乐古典 · 原创翻唱 · ACG 原声",
            "稍后再看 · 云端历史 · Hi-Res 专区 · 音乐榜单",
            "无损音乐 · FLAC 30251",
            "B 站无损音质 · 精选 Hi-Res 音乐与现场",
            "音乐现场 · 无损录音室与高能 Live",
            "交响乐 · 钢琴独奏与发烧级器乐纯享",
            "高规格原创词曲 · 人声无损翻唱精选",
            "ACG 燃曲 · 影视游戏无损原声合集",
            "B 站 Hi-Res 精选 · 无损纯音频",
            "精选 B 站音乐区 Hi-Res / FLAC 无损音频内容；音质设为「无损 FLAC · 杜比」时大会员将优先解析 30251 无损流，非大会员自动回落至高码率纯音频。",
            "精选 B 站音乐区 Hi-Res / FLAC 无损音频内容；免登录即可收听纯音频流，登录 B 站大会员可进一步解锁 30251 无损 FLAC。",
            "Hi-Res 现场",
            "Hi-Res 器乐",
            "Hi-Res 原创",
            "无损优先",
            "免登录可播",
            "音乐精选",
            "无效的 B 站 Hi-Res 专区分类 ID",
            "暂时无法加载 B 站 Hi-Res 无损专区，请检查网络后重试",
        ];
        for key in strict_five_locale_keys {
            assert_eq!(translate_ui_text_for(key, ResolvedLang::ZhCn), key);
            for lang in [
                ResolvedLang::ZhTw,
                ResolvedLang::En,
                ResolvedLang::Ja,
                ResolvedLang::Ko,
            ] {
                let tr = translate_ui_text_for(key, lang);
                assert_ne!(
                    tr.as_ref(),
                    key,
                    "missing translation for '{key}' in {lang:?}"
                );
            }
            let en = translate_ui_text_for(key, ResolvedLang::En);
            assert!(!contains_cjk(&en), "English translation contains CJK: {en}");
        }

        // Shared ZhCn/ZhTw glyph keys (e.g. 中等/半粗/特粗/杜比) verified across En/Ja/Ko
        for key in ["中等", "半粗", "特粗", "杜比"] {
            assert_eq!(translate_ui_text_for(key, ResolvedLang::ZhCn), key);
            assert_eq!(translate_ui_text_for(key, ResolvedLang::ZhTw), key);
            for lang in [ResolvedLang::En, ResolvedLang::Ja, ResolvedLang::Ko] {
                let tr = translate_ui_text_for(key, lang);
                assert_ne!(tr.as_ref(), key, "missing translation for '{key}' in {lang:?}");
            }
            let en = translate_ui_text_for(key, ResolvedLang::En);
            assert!(!contains_cjk(&en), "English translation contains CJK: {en}");
        }

        let templates = [
            "管理目录 (3) ▾",
            "管理目录 (3) ›",
            "匹配 12 项",
            "128 首歌曲 · 14 张专辑 · 9 位艺人 · 歌词库 42 份",
            "128 首歌曲 · 14 张专辑 · 歌词库 42 份 · 扫描中...",
            "128 首歌曲 · 14 张专辑 · 歌词库 42 份",
            "已导出歌单 JSON（25 首）：MyPlaylist.json",
            "导出歌单 JSON 失败: permission denied",
            "获取歌单曲目失败: timeout",
            "已导入自定义歌词字体：Noto Serif SC",
            "导入歌词字体失败: invalid magic",
            "已导入西文歌词字体：Segoe UI",
            "导入西文歌词字体失败: invalid magic",
        ];
        for sample in templates {
            assert_eq!(translate_ui_text_for(sample, ResolvedLang::ZhCn), sample);
            for lang in [
                ResolvedLang::ZhTw,
                ResolvedLang::En,
                ResolvedLang::Ja,
                ResolvedLang::Ko,
            ] {
                let tr = translate_ui_text_for(sample, lang);
                assert_ne!(
                    tr.as_ref(),
                    sample,
                    "missing template translation for '{sample}' in {lang:?}"
                );
            }
            let en = translate_ui_text_for(sample, ResolvedLang::En);
            assert!(!contains_cjk(&en), "English template contains CJK: {en}");
        }
    }

    #[test]
    fn settings_plan_e_strings_translate_in_all_five_locales() {
        let keys = [
            "音乐源",
            "音频",
            "外观",
            "性能",
            "歌词",
            "可视化",
            "关于",
            "自定义设备",
            "标准材质",
            "液态玻璃",
            "自动强调",
            "逐字同步",
            "动态封面",
            "静态封面",
            "系统默认",
            "渲染：高",
            "渲染：中",
            "渲染：低",
            "诊断与修复",
            "高级显示与动效",
            "排版与字体",
            "动效与刷新率",
            "正常",
            "发现异常",
            "有播放异常",
            "检测中",
            "已减弱动效",
            "低透明",
        ];
        for key in keys {
            assert_eq!(translate_ui_text_for(key, ResolvedLang::ZhCn), key);
            for lang in [ResolvedLang::En, ResolvedLang::Ja, ResolvedLang::Ko] {
                let tr = translate_ui_text_for(key, lang);
                if key == "外观" && lang == ResolvedLang::Ja {
                    assert_eq!(tr.as_ref(), "外観");
                } else if key == "歌词" && lang == ResolvedLang::Ja {
                    assert_eq!(tr.as_ref(), "歌詞");
                } else if key == "正常" && lang == ResolvedLang::Ja {
                    assert_eq!(tr.as_ref(), "正常");
                } else {
                    assert_ne!(
                        tr.as_ref(),
                        key,
                        "missing translation for '{key}' in {lang:?}"
                    );
                }
            }
            let en = translate_ui_text_for(key, ResolvedLang::En);
            assert!(!contains_cjk(&en), "English translation contains CJK: {en}");
        }
    }

    #[test]
    fn desktop_lyrics_strings_translate_in_all_five_locales() {
        let keys = [
            "桌面悬浮歌词",
            "解锁桌面歌词",
            "锁定桌面歌词（鼠标穿透）",
            "桌面歌词字号",
            "重置桌面歌词位置",
            "默认位置",
            "独立置顶悬浮窗，支持自由拖动与逐字高亮",
            "开启后鼠标点击穿透歌词窗，可在此或托盘解锁",
            "已锁定（鼠标穿透）",
            "独立悬浮歌词窗",
            "解锁",
            "词",
            "AM Light 桌面歌词",
            "已开启桌面悬浮歌词",
            "已开启桌面悬浮歌词（当前已锁定，可在托盘或设置中解锁）",
            "已关闭桌面悬浮歌词",
            "桌面歌词已锁定（鼠标穿透，可在主界面、托盘或设置中解锁）",
            "已解锁桌面歌词",
            "已重置桌面歌词位置",
            "置于任务栏上方",
            "允许拖至任务栏区域并保持显示在任务栏上方",
            "桌面歌词已设为置于任务栏上方（可自由拖至任务栏区域）",
            "桌面歌词已恢复常规置顶层级（自动避开任务栏）",
            "桌面歌词样式与特效",
            "逐字上浮",
            "逐字光学发光",
            "发光强度",
            "多声部与和声显示",
            "区分合唱声部并同步显示背景和声逐字高亮",
            "显示模式",
            "双行歌词",
            "单行紧凑",
            "显示歌词翻译",
            "对齐方式",
            "左对齐",
            "居中",
            "右对齐",
            "字体粗细",
            "常规",
            "半粗",
            "粗体",
            "不透明度",
            "文字描边与阴影",
            "已唱歌词颜色",
            "未唱歌词颜色",
        ];
        for key in keys {
            assert_eq!(translate_ui_text_for(key, ResolvedLang::ZhCn), key);
            for lang in [ResolvedLang::ZhTw, ResolvedLang::En, ResolvedLang::Ja, ResolvedLang::Ko] {
                let tr = translate_ui_text_for(key, lang);
                assert!(!tr.is_empty(), "empty translation for '{key}' in {lang:?}");
                if lang != ResolvedLang::ZhTw && !(key == "不透明度" && lang == ResolvedLang::Ja) {
                    assert_ne!(
                        tr.as_ref(),
                        key,
                        "missing translation for '{key}' in {lang:?}"
                    );
                }
            }
            let en = translate_ui_text_for(key, ResolvedLang::En);
            assert!(!contains_cjk(&en), "English translation contains CJK: {en}");
        }
    }

    #[test]
    fn settings_ux_redesign_strings_translate_in_all_five_locales() {
        let keys = [
            "音源与账号登录",
            "外观与材质",
            "音频与播放",
            "歌词与桌面歌词",
            "性能与缓存",
            "关于与更新",
            "播放后端切换",
            "设置分类",
            "去登录 / 配置",
            "账号与配置",
            "已连接",
            "待配置",
            "已授权",
            "待登录",
            "已登录",
            "游客模式",
            "已配置",
            "待添加",
            "接管中",
            "待机监听",
            "准备与环境",
            "账号授权登录",
            "曲库同步就绪",
            "配置进度",
            "已全部就绪",
            "当前步骤",
            "常见问题与排查",
            "展开帮助",
            "Apple Music 原生配置引导",
            "网易云音乐登录引导",
            "QQ 音乐登录引导",
            "B 站音频登录引导",
            "Spotify 登录引导",
            "本地与 NAS 曲库配置引导",
            "外部播放器接管引导",
            "查看登录引导",
            "查看配置引导",
            "登录网易云音乐账号",
            "登录 QQ 音乐账号",
            "登录 B 站账号以同步收藏夹",
        ];
        for key in keys {
            assert_eq!(translate_ui_text_for(key, ResolvedLang::ZhCn), key);
            for lang in [
                ResolvedLang::ZhTw,
                ResolvedLang::En,
                ResolvedLang::Ja,
                ResolvedLang::Ko,
            ] {
                let tr = translate_ui_text_for(key, lang);
                assert!(!tr.is_empty(), "empty translation for '{key}' in {lang:?}");
                if lang != ResolvedLang::ZhTw {
                    assert_ne!(
                        tr.as_ref(),
                        key,
                        "missing translation for '{key}' in {lang:?}"
                    );
                }
            }
            let en = translate_ui_text_for(key, ResolvedLang::En);
            assert!(!contains_cjk(&en), "English translation contains CJK: {en}");
        }
    }

    #[test]
    fn manual_playlist_refresh_strings_translate_in_all_five_locales() {
        let keys = [
            "刷新歌单",
            "清除歌单缓存",
            "正在刷新歌单，请稍候…",
            "刷新过于频繁，请稍候再试（已规避风控）",
            "已清除歌单缓存，正在重新拉取…",
            "请先登录当前音乐源账号后再刷新歌单",
            "正在刷新当前歌单曲目…",
            "已刷新歌单（共 12 个）",
            "刷新歌单失败：HTTP 503",
        ];
        for key in keys {
            assert_eq!(translate_ui_text_for(key, ResolvedLang::ZhCn), key);
            for lang in [
                ResolvedLang::ZhTw,
                ResolvedLang::En,
                ResolvedLang::Ja,
                ResolvedLang::Ko,
            ] {
                let tr = translate_ui_text_for(key, lang);
                assert!(!tr.is_empty(), "empty translation for '{key}' in {lang:?}");
                assert_ne!(
                    tr.as_ref(),
                    key,
                    "missing translation for '{key}' in {lang:?}"
                );
            }
            let en = translate_ui_text_for(key, ResolvedLang::En);
            assert!(!contains_cjk(&en), "English translation contains CJK: {en}");
        }
    }
}
