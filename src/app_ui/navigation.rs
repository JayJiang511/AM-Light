use super::*;

impl AppUi {
    pub fn fetch_library_route(&self, route: &PageRoute) {
        if matches!(route, PageRoute::LibDownloads) {
            let tx = self.tx.clone();
            let hwnd = self.wake_hwnd;
            self.rt.spawn(async move {
                let res = tokio::task::spawn_blocking(|| {
                    let hint = am_agent::get_cached_library_url();
                    downloads::list_downloads(hint.as_deref())
                })
                .await
                .map_err(|e| e.to_string())
                .and_then(|r| r);
                let _ = tx.send(AsyncMsg::DownloadsLoaded(res));
                Self::post_ui_wake(hwnd);
            });
            return;
        }

        // Backend-adaptive Library routes for NetEase, QQ Music, Local, Bilibili & Spotify!
        let lib_guard = Self::route_to_lib_key(route).and_then(|k| self.acquire_lib_in_flight(k));
        if matches!(route, PageRoute::LibRecent)
            && matches!(
                self.settings.playback_backend,
                PlaybackBackend::NetEase
                    | PlaybackBackend::QQMusic
                    | PlaybackBackend::KuGou
                    | PlaybackBackend::Bilibili
                    | PlaybackBackend::Spotify
            )
        {
            let backend = self.settings.playback_backend;
            let (should_fetch, ctx) = match backend {
                PlaybackBackend::NetEase => (
                    true,
                    backends::BackendFetchContext {
                        cookie_or_token: non_empty_opt(&self.settings.netease_cookie),
                        uid: self.settings.netease_uid,
                        ..backends::BackendFetchContext::default()
                    },
                ),
                PlaybackBackend::QQMusic => (
                    true,
                    backends::BackendFetchContext {
                        cookie_or_token: non_empty_opt(&self.settings.qq_cookie),
                        history_limit: 50,
                        ..backends::BackendFetchContext::default()
                    },
                ),
                PlaybackBackend::KuGou => (
                    kugou_api::parse_kugou_cookie(&self.settings.kugou_cookie).has_auth(),
                    backends::BackendFetchContext {
                        cookie_or_token: non_empty_opt(&self.settings.kugou_cookie),
                        uid: self.settings.kugou_uid,
                        history_limit: 50,
                        ..backends::BackendFetchContext::default()
                    },
                ),
                PlaybackBackend::Bilibili => (
                    !self.settings.bili_cookie.trim().is_empty(),
                    backends::BackendFetchContext {
                        cookie_or_token: non_empty_opt(&self.settings.bili_cookie),
                        ..backends::BackendFetchContext::default()
                    },
                ),
                PlaybackBackend::Spotify => {
                    let tok = self.settings.spotify_token.trim().to_string();
                    let has_auth = !tok.is_empty() || spotify_api::has_saved_session();
                    (
                        has_auth,
                        backends::BackendFetchContext {
                            cookie_or_token: (!tok.is_empty()).then_some(tok),
                            ..backends::BackendFetchContext::default()
                        },
                    )
                }
                _ => unreachable!(),
            };
            let tx = self.tx.clone();
            let hwnd = self.wake_hwnd;
            self.rt.spawn(async move {
                let _guard = lib_guard;
                if should_fetch {
                    if let Ok(bundle) = backends::backend_for(backend).fetch_history(ctx).await {
                        let _ = tx.send(AsyncMsg::PlayHistoryLoaded { backend, bundle });
                    }
                }
                Self::post_ui_wake(hwnd);
            });
            return;
        }
        let sidebar_epoch = self.sidebar_epoch;
        match self.settings.playback_backend {
            PlaybackBackend::NetEase => {
                let tx = self.tx.clone();
                let hwnd = self.wake_hwnd;
                let ck = self.settings.netease_cookie.clone();
                let uid = self.settings.netease_uid;
                let r = route.clone();
                self.rt.spawn(async move {
                    let _guard = lib_guard;
                    let ck_opt = non_empty_opt(&ck);
                    let home_ctx = || backends::BackendFetchContext {
                        cookie_or_token: ck_opt.clone(),
                        uid,
                        ..backends::BackendFetchContext::default()
                    };
                    match r {
                        PageRoute::LibSongs => {
                            let mut songs = Vec::new();
                            if uid > 0 && !ck.trim().is_empty() {
                                songs = netease_api::fetch_liked_songs(uid, &ck)
                                    .await
                                    .unwrap_or_default();
                            }
                            if songs.is_empty() && !ck.trim().is_empty() {
                                songs = netease_api::fetch_daily_songs(&ck)
                                    .await
                                    .unwrap_or_default();
                            }
                            if songs.is_empty() {
                                songs = netease_api::fetch_container_detail(
                                    "ne-playlist",
                                    "3778678",
                                    "热歌榜",
                                    ck_opt.as_deref(),
                                )
                                .await
                                .map(|d| d.tracks)
                                .unwrap_or_default();
                            }
                            let _ = tx.send(AsyncMsg::LibrarySongsLoaded {
                                backend: PlaybackBackend::NetEase,
                                songs,
                            });
                        }
                        PageRoute::LibForYou => {
                            let mut cards: Vec<MediaCardItem> = Vec::new();
                            if !ck.trim().is_empty() {
                                let (daily_songs, daily_pls) = tokio::join!(
                                    netease_api::fetch_daily_songs_detailed(&ck),
                                    netease_api::fetch_daily_recommended_playlists(&ck),
                                );
                                let daily_art = daily_songs
                                    .as_ref()
                                    .ok()
                                    .and_then(|v| v.first())
                                    .and_then(|s| s.track.artwork_url.clone());
                                let daily_sub = daily_songs
                                    .as_ref()
                                    .ok()
                                    .and_then(|v| v.first())
                                    .and_then(|s| s.reason.clone())
                                    .unwrap_or_else(|| "根据你的音乐口味每日更新".to_string());
                                cards.push(MediaCardItem {
                                    id: "daily".to_string(),
                                    kind: "ne-daily".to_string(),
                                    title: "每日推荐歌曲".to_string(),
                                    subtitle: daily_sub,
                                    description: String::new(),
                                    artwork_url: daily_art,
                                    badge: Some("每日推荐".to_string()),
                                    track_input: None,
                                });
                                cards.push(MediaCardItem {
                                    id: "latest".to_string(),
                                    kind: "ne-daily-history".to_string(),
                                    title: "历史日推".to_string(),
                                    subtitle: "回顾往期每日推荐歌单".to_string(),
                                    description: String::new(),
                                    artwork_url: None,
                                    badge: Some("历史日推".to_string()),
                                    track_input: None,
                                });
                                cards.push(MediaCardItem {
                                    id: "week".to_string(),
                                    kind: "ne-ranking-week".to_string(),
                                    title: "听歌排行 · 周榜".to_string(),
                                    subtitle: "近 7 天最常播放曲目".to_string(),
                                    description: String::new(),
                                    artwork_url: None,
                                    badge: Some("周榜".to_string()),
                                    track_input: None,
                                });
                                if let Ok(pls) = daily_pls {
                                    cards.extend(pls.into_iter().map(platform_card_to_media_card));
                                }
                            }
                            if cards.is_empty() {
                                if let Ok(hd) = backends::backend_for(PlaybackBackend::NetEase)
                                    .fetch_home(home_ctx())
                                    .await
                                {
                                    cards = hd
                                        .playlists
                                        .into_iter()
                                        .map(platform_card_to_media_card)
                                        .collect();
                                }
                            }
                            let _ = tx.send(AsyncMsg::LibraryCardsLoaded {
                                backend: PlaybackBackend::NetEase,
                                epoch: sidebar_epoch,
                                route_key: "foryou".to_string(),
                                cards,
                            });
                        }
                        PageRoute::LibPlaylists => {
                            let mut cards: Vec<MediaCardItem> = Vec::new();
                            if uid > 0 && !ck.trim().is_empty() {
                                if let Ok(cat) =
                                    netease_api::fetch_user_playlists_categorized(uid, &ck).await
                                {
                                    if let Some(liked) = cat.liked {
                                        cards.push(platform_card_to_media_card(liked));
                                    }
                                    cards.extend(
                                        cat.created.into_iter().map(platform_card_to_media_card),
                                    );
                                    cards.extend(
                                        cat.subscribed.into_iter().map(platform_card_to_media_card),
                                    );
                                }
                            }
                            if cards.is_empty() {
                                if let Ok(hd) = backends::backend_for(PlaybackBackend::NetEase)
                                    .fetch_home(home_ctx())
                                    .await
                                {
                                    cards = hd
                                        .playlists
                                        .into_iter()
                                        .map(platform_card_to_media_card)
                                        .collect();
                                }
                            }
                            let _ = tx.send(AsyncMsg::LibraryCardsLoaded {
                                backend: PlaybackBackend::NetEase,
                                epoch: sidebar_epoch,
                                route_key: "playlists".to_string(),
                                cards,
                            });
                        }
                        PageRoute::LibAlbums => {
                            let mut cards: Vec<MediaCardItem> = Vec::new();
                            if !ck.trim().is_empty() {
                                if let Ok(albs) =
                                    netease_api::fetch_subscribed_albums(&ck, 60, 0).await
                                {
                                    cards = albs.into_iter().map(platform_card_to_media_card).collect();
                                }
                            }
                            if cards.is_empty() {
                                if let Ok(hd) = backends::backend_for(PlaybackBackend::NetEase)
                                    .fetch_home(home_ctx())
                                    .await
                                {
                                    cards = hd
                                        .albums
                                        .into_iter()
                                        .map(platform_card_to_media_card)
                                        .collect();
                                }
                            }
                            let _ = tx.send(AsyncMsg::LibraryCardsLoaded {
                                backend: PlaybackBackend::NetEase,
                                epoch: sidebar_epoch,
                                route_key: "albums".to_string(),
                                cards,
                            });
                        }
                        PageRoute::LibArtists => {
                            let mut cards: Vec<MediaCardItem> = Vec::new();
                            if !ck.trim().is_empty() {
                                if let Ok(arts) =
                                    netease_api::fetch_subscribed_artists(&ck, 60, 0).await
                                {
                                    cards = arts.into_iter().map(platform_card_to_media_card).collect();
                                }
                            }
                            if cards.is_empty() {
                                if let Ok(hd) = backends::backend_for(PlaybackBackend::NetEase)
                                    .fetch_home(home_ctx())
                                    .await
                                {
                                    for sec in hd
                                        .home_sections
                                        .into_iter()
                                        .chain(hd.browse_sections.into_iter())
                                    {
                                        for it in sec.items {
                                            if it.kind == "ne-artist" {
                                                cards.push(platform_card_to_media_card(it));
                                            }
                                        }
                                    }
                                }
                            }
                            let _ = tx.send(AsyncMsg::LibraryCardsLoaded {
                                backend: PlaybackBackend::NetEase,
                                epoch: sidebar_epoch,
                                route_key: "artists".to_string(),
                                cards,
                            });
                        }
                        _ => {}
                    }
                    Self::post_ui_wake(hwnd);
                });
                return;
            }
            PlaybackBackend::QQMusic => {
                let tx = self.tx.clone();
                let hwnd = self.wake_hwnd;
                let ck = self.settings.qq_cookie.clone();
                let r = route.clone();
                self.rt.spawn(async move {
                    let _guard = lib_guard;
                    let ck_opt = non_empty_opt(&ck);
                    let home_ctx = || backends::BackendFetchContext {
                        cookie_or_token: ck_opt.clone(),
                        ..backends::BackendFetchContext::default()
                    };
                    match r {
                        PageRoute::LibSongs => {
                            let mut songs = Vec::new();
                            if !ck.trim().is_empty() {
                                if let Ok(det) = qq_api::fetch_liked_songs(&ck).await {
                                    songs = det.tracks;
                                }
                            }
                            if songs.is_empty() {
                                if let Ok(det) = qq_api::fetch_container_detail(
                                    "qq-toplist",
                                    "26",
                                    "QQ 热歌榜",
                                    ck_opt.as_deref(),
                                )
                                .await
                                {
                                    songs = det.tracks;
                                }
                            }
                            let _ = tx.send(AsyncMsg::LibrarySongsLoaded {
                                backend: PlaybackBackend::QQMusic,
                                songs,
                            });
                        }
                        PageRoute::LibForYou => {
                            let mut cards: Vec<MediaCardItem> = vec![
                                MediaCardItem {
                                    id: "daily".to_string(),
                                    kind: "qq-daily".to_string(),
                                    title: "每日 30 首".to_string(),
                                    subtitle: "QQ 音乐每日个性推荐".to_string(),
                                    description: String::new(),
                                    artwork_url: None,
                                    badge: Some("每日推荐".to_string()),
                                    track_input: None,
                                },
                                MediaCardItem {
                                    id: "radar".to_string(),
                                    kind: "qq-radar".to_string(),
                                    title: "猜你喜欢雷达".to_string(),
                                    subtitle: "个性算法随心听".to_string(),
                                    description: String::new(),
                                    artwork_url: None,
                                    badge: Some("雷达".to_string()),
                                    track_input: None,
                                },
                            ];
                            if let Ok(data) = backends::backend_for(PlaybackBackend::QQMusic)
                                .fetch_home(home_ctx())
                                .await
                            {
                                cards.extend(
                                    data.playlists.into_iter().map(platform_card_to_media_card),
                                );
                            }
                            let _ = tx.send(AsyncMsg::LibraryCardsLoaded {
                                backend: PlaybackBackend::QQMusic,
                                epoch: sidebar_epoch,
                                route_key: "foryou".to_string(),
                                cards,
                            });
                        }
                        PageRoute::LibPlaylists => {
                            let mut cards = Vec::new();
                            if !ck.trim().is_empty() {
                                if let Ok(pls) = qq_api::fetch_user_playlists(&ck).await {
                                    cards = pls
                                        .into_iter()
                                        .map(|c| platform_card_to_media_card(c.into_platform_card()))
                                        .collect();
                                }
                            }
                            if cards.is_empty() {
                                if let Ok(data) = backends::backend_for(PlaybackBackend::QQMusic)
                                    .fetch_home(home_ctx())
                                    .await
                                {
                                    cards = data
                                        .playlists
                                        .into_iter()
                                        .map(platform_card_to_media_card)
                                        .collect();
                                }
                            }
                            let _ = tx.send(AsyncMsg::LibraryCardsLoaded {
                                backend: PlaybackBackend::QQMusic,
                                epoch: sidebar_epoch,
                                route_key: "playlists".to_string(),
                                cards,
                            });
                        }
                        PageRoute::LibAlbums => {
                            if let Ok(data) = backends::backend_for(PlaybackBackend::QQMusic)
                                .fetch_home(home_ctx())
                                .await
                            {
                                let cards: Vec<MediaCardItem> = data
                                    .albums
                                    .into_iter()
                                    .map(platform_card_to_media_card)
                                    .collect();
                                let _ = tx.send(AsyncMsg::LibraryCardsLoaded {
                                    backend: PlaybackBackend::QQMusic,
                                    epoch: sidebar_epoch,
                                    route_key: "albums".to_string(),
                                    cards,
                                });
                            }
                        }
                        PageRoute::LibArtists => {
                            if let Ok(arts) =
                                qq_api::fetch_popular_artists(ck_opt.as_deref(), -100, 48).await
                            {
                                let cards: Vec<MediaCardItem> = arts
                                    .into_iter()
                                    .map(|c| platform_card_to_media_card(c.into_platform_card()))
                                    .collect();
                                let _ = tx.send(AsyncMsg::LibraryCardsLoaded {
                                    backend: PlaybackBackend::QQMusic,
                                    epoch: sidebar_epoch,
                                    route_key: "artists".to_string(),
                                    cards,
                                });
                            }
                        }
                        _ => {}
                    }
                    Self::post_ui_wake(hwnd);
                });
                return;
            }
            PlaybackBackend::KuGou => {
                let tx = self.tx.clone();
                let hwnd = self.wake_hwnd;
                let ck = self.settings.kugou_cookie.clone();
                let uid = self.settings.kugou_uid;
                let r = route.clone();
                self.rt.spawn(async move {
                    let _guard = lib_guard;
                    let ck_opt = non_empty_opt(&ck);
                    let home_ctx = || backends::BackendFetchContext {
                        cookie_or_token: ck_opt.clone(),
                        uid,
                        ..backends::BackendFetchContext::default()
                    };
                    let authed = kugou_api::parse_kugou_cookie(&ck).has_auth();
                    match r {
                        PageRoute::LibSongs => {
                            let mut songs = Vec::new();
                            if authed {
                                if let Ok(det) =
                                    kugou_api::fetch_platform_detail("kg-playlist", "listid:2", "我喜欢", Some(&ck)).await
                                {
                                    songs = det.tracks;
                                }
                            }
                            if songs.is_empty() {
                                if let Ok(det) = kugou_api::fetch_platform_detail(
                                    "kg-rank",
                                    "8888",
                                    "酷狗 TOP500",
                                    ck_opt.as_deref(),
                                )
                                .await
                                {
                                    songs = det.tracks;
                                }
                            }
                            let _ = tx.send(AsyncMsg::LibrarySongsLoaded {
                                backend: PlaybackBackend::KuGou,
                                songs,
                            });
                        }
                        PageRoute::LibForYou => {
                            let mut cards: Vec<MediaCardItem> = vec![MediaCardItem {
                                id: "daily".to_string(),
                                kind: "kg-daily".to_string(),
                                title: "每日推荐".to_string(),
                                subtitle: "酷狗音乐每日个性推荐".to_string(),
                                description: String::new(),
                                artwork_url: None,
                                badge: Some("每日推荐".to_string()),
                                track_input: None,
                            }];
                            if let Ok(data) = backends::backend_for(PlaybackBackend::KuGou)
                                .fetch_home(home_ctx())
                                .await
                            {
                                cards.extend(
                                    data.playlists.into_iter().map(platform_card_to_media_card),
                                );
                            }
                            let _ = tx.send(AsyncMsg::LibraryCardsLoaded {
                                backend: PlaybackBackend::KuGou,
                                epoch: sidebar_epoch,
                                route_key: "foryou".to_string(),
                                cards,
                            });
                        }
                        PageRoute::LibPlaylists => {
                            let mut cards = Vec::new();
                            if authed {
                                if let Ok(pls) = kugou_api::fetch_user_playlists(&ck).await {
                                    cards = pls
                                        .into_iter()
                                        .map(|p| MediaCardItem {
                                            id: p.id,
                                            kind: "kg-playlist".to_string(),
                                            title: p.name,
                                            subtitle: format!("{} 首", p.count),
                                            description: String::new(),
                                            artwork_url: p.artwork_url,
                                            badge: None,
                                            track_input: None,
                                        })
                                        .collect();
                                }
                            }
                            if cards.is_empty() {
                                if let Ok(data) = backends::backend_for(PlaybackBackend::KuGou)
                                    .fetch_home(home_ctx())
                                    .await
                                {
                                    cards = data
                                        .playlists
                                        .into_iter()
                                        .map(platform_card_to_media_card)
                                        .collect();
                                }
                            }
                            let _ = tx.send(AsyncMsg::LibraryCardsLoaded {
                                backend: PlaybackBackend::KuGou,
                                epoch: sidebar_epoch,
                                route_key: "playlists".to_string(),
                                cards,
                            });
                        }
                        PageRoute::LibAlbums => {
                            if let Ok(data) = backends::backend_for(PlaybackBackend::KuGou)
                                .fetch_home(home_ctx())
                                .await
                            {
                                let cards: Vec<MediaCardItem> = data
                                    .albums
                                    .into_iter()
                                    .map(platform_card_to_media_card)
                                    .collect();
                                let _ = tx.send(AsyncMsg::LibraryCardsLoaded {
                                    backend: PlaybackBackend::KuGou,
                                    epoch: sidebar_epoch,
                                    route_key: "albums".to_string(),
                                    cards,
                                });
                            }
                        }
                        PageRoute::LibArtists => {
                            let cards: Vec<MediaCardItem> = if authed {
                                kugou_api::fetch_user_followed_artists(&ck)
                                    .await
                                    .unwrap_or_default()
                                    .into_iter()
                                    .map(platform_card_to_media_card)
                                    .collect()
                            } else {
                                Vec::new()
                            };
                            let _ = tx.send(AsyncMsg::LibraryCardsLoaded {
                                backend: PlaybackBackend::KuGou,
                                epoch: sidebar_epoch,
                                route_key: "artists".to_string(),
                                cards,
                            });
                        }
                        _ => {}
                    }
                    Self::post_ui_wake(hwnd);
                });
                return;
            }
            PlaybackBackend::Local => {
                let tx = self.tx.clone();
                let hwnd = self.wake_hwnd;
                let sources = self.settings.local_sources.clone();
                self.rt.spawn(async move {
                    let _guard = lib_guard;
                    if let Ok(bundle) = local_media::scan_and_fetch_home(&sources, false).await {
                        let _ = tx.send(AsyncMsg::LocalHomeLoaded(bundle));
                    }
                    Self::post_ui_wake(hwnd);
                });
                return;
            }
            PlaybackBackend::Bilibili => {
                let tx = self.tx.clone();
                let hwnd = self.wake_hwnd;
                let ck = self.settings.bili_cookie.clone();
                let r = route.clone();
                self.rt.spawn(async move {
                    let _guard = lib_guard;
                    let ck_opt = non_empty_opt(&ck);
                    match r {
                        PageRoute::LibSongs => {
                            let tracks = match bilibili_api::fetch_home_bundle(ck_opt.as_deref()).await {
                                Ok(b) if !b.tracks.is_empty() => b.tracks,
                                _ => bilibili_api::fetch_radio_tracks(ck_opt.as_deref(), None)
                                    .await
                                    .unwrap_or_default(),
                            };
                            let _ = tx.send(AsyncMsg::LibrarySongsLoaded {
                                backend: PlaybackBackend::Bilibili,
                                songs: tracks,
                            });
                        }
                        PageRoute::LibPlaylists => {
                            let cards = if !ck.trim().is_empty() {
                                let favs = bilibili_api::fetch_user_favorites(&ck)
                                    .await
                                    .unwrap_or_default();
                                build_bili_sidebar_playlists(favs)
                            } else {
                                Vec::new()
                            };
                            let _ = tx.send(AsyncMsg::LibraryCardsLoaded {
                                backend: PlaybackBackend::Bilibili,
                                epoch: sidebar_epoch,
                                route_key: "playlists".to_string(),
                                cards,
                            });
                        }
                        PageRoute::LibForYou => {
                            let cards = bilibili_api::fetch_sleep_picks(ck_opt.as_deref())
                                .await
                                .into_iter()
                                .map(bili_card_to_media_card)
                                .collect();
                            let _ = tx.send(AsyncMsg::LibraryCardsLoaded {
                                backend: PlaybackBackend::Bilibili,
                                epoch: sidebar_epoch,
                                route_key: "foryou".to_string(),
                                cards,
                            });
                        }
                        PageRoute::LibArtists => {
                            let cards = if !ck.trim().is_empty() {
                                bilibili_api::fetch_followed_ups(&ck, 1)
                                    .await
                                    .unwrap_or_default()
                                    .into_iter()
                                    .map(bili_card_to_media_card)
                                    .collect()
                            } else {
                                Vec::new()
                            };
                            let _ = tx.send(AsyncMsg::LibraryCardsLoaded {
                                backend: PlaybackBackend::Bilibili,
                                epoch: sidebar_epoch,
                                route_key: "artists".to_string(),
                                cards,
                            });
                        }
                        PageRoute::LibAlbums => {
                            let cards = if !ck.trim().is_empty() {
                                bilibili_api::fetch_dynamic_cards(&ck)
                                    .await
                                    .unwrap_or_default()
                                    .into_iter()
                                    .map(bili_card_to_media_card)
                                    .collect()
                            } else {
                                Vec::new()
                            };
                            let _ = tx.send(AsyncMsg::LibraryCardsLoaded {
                                backend: PlaybackBackend::Bilibili,
                                epoch: sidebar_epoch,
                                route_key: "albums".to_string(),
                                cards,
                            });
                        }
                        _ => {}
                    }
                    Self::post_ui_wake(hwnd);
                });
                return;
            }
            PlaybackBackend::Spotify => {
                let tx = self.tx.clone();
                let hwnd = self.wake_hwnd;
                let tok = self.settings.spotify_token.trim().to_string();
                let has_auth = !tok.is_empty() || spotify_api::has_saved_session();
                let r = route.clone();
                self.rt.spawn(async move {
                    let _guard = lib_guard;
                    match r {
                        PageRoute::LibSongs => {
                            if has_auth {
                                if let Ok(songs) = spotify_api::fetch_user_saved_tracks(&tok).await {
                                    let _ = tx.send(AsyncMsg::LibrarySongsLoaded {
                                        backend: PlaybackBackend::Spotify,
                                        songs,
                                    });
                                }
                            }
                        }
                        PageRoute::LibPlaylists | PageRoute::LibAlbums | PageRoute::LibArtists => {
                            if has_auth {
                                if let Ok(snap) = spotify_api::fetch_user_library_full(&tok).await {
                                    let mut all_pls: Vec<MediaCardItem> = snap
                                        .made_playlists
                                        .into_iter()
                                        .chain(snap.saved_playlists.into_iter())
                                        .map(spotify_card_to_media_card)
                                        .collect();
                                    if all_pls.is_empty() {
                                        if let Ok(pls) =
                                            spotify_api::fetch_user_library_playlists(&tok).await
                                        {
                                            all_pls = pls
                                                .into_iter()
                                                .map(spotify_card_to_media_card)
                                                .collect();
                                        }
                                    }
                                    let albs: Vec<MediaCardItem> = snap
                                        .albums
                                        .into_iter()
                                        .map(spotify_card_to_media_card)
                                        .collect();
                                    let arts: Vec<MediaCardItem> = snap
                                        .artists
                                        .into_iter()
                                        .map(spotify_card_to_media_card)
                                        .collect();
                                    let _ = tx.send(AsyncMsg::LibraryCardsLoaded {
                                        backend: PlaybackBackend::Spotify,
                                        epoch: sidebar_epoch,
                                        route_key: "playlists".to_string(),
                                        cards: all_pls,
                                    });
                                    let _ = tx.send(AsyncMsg::LibraryCardsLoaded {
                                        backend: PlaybackBackend::Spotify,
                                        epoch: sidebar_epoch,
                                        route_key: "albums".to_string(),
                                        cards: albs,
                                    });
                                    let _ = tx.send(AsyncMsg::LibraryCardsLoaded {
                                        backend: PlaybackBackend::Spotify,
                                        epoch: sidebar_epoch,
                                        route_key: "artists".to_string(),
                                        cards: arts,
                                    });
                                }
                            } else if matches!(r, PageRoute::LibPlaylists) {
                                // Guest fallback: Charts + Browse Categories
                                let (charts, cats) = tokio::join!(
                                    spotify_api::fetch_charts(&tok),
                                    spotify_api::fetch_browse_categories(&tok),
                                );
                                let mut cards: Vec<MediaCardItem> = Vec::new();
                                if let Ok(ch) = charts {
                                    cards.extend(ch.into_iter().map(platform_card_to_media_card));
                                }
                                if let Ok(ct) = cats {
                                    cards.extend(ct.into_iter().map(platform_card_to_media_card));
                                }
                                let _ = tx.send(AsyncMsg::LibraryCardsLoaded {
                                    backend: PlaybackBackend::Spotify,
                                    epoch: sidebar_epoch,
                                    route_key: "playlists".to_string(),
                                    cards,
                                });
                            }
                        }
                        PageRoute::LibForYou => {
                            if let Ok(bundle) = spotify_api::fetch_home_bundle(&tok).await {
                                let mut cards: Vec<MediaCardItem> = bundle
                                    .playlists
                                    .into_iter()
                                    .map(spotify_card_to_media_card)
                                    .collect();
                                if cards.is_empty() {
                                    cards = extract_cards_from_shelves(&bundle.shelves, 24);
                                }
                                let _ = tx.send(AsyncMsg::LibraryCardsLoaded {
                                    backend: PlaybackBackend::Spotify,
                                    epoch: sidebar_epoch,
                                    route_key: "foryou".to_string(),
                                    cards,
                                });
                            }
                        }
                        _ => {}
                    }
                    Self::post_ui_wake(hwnd);
                });
                return;
            }
            PlaybackBackend::CustomSource | PlaybackBackend::ExternalSmtc => return,
            PlaybackBackend::AppleMusicNative | PlaybackBackend::AppleMusicWeb => {}
        }

        let Some(utok) = non_empty_opt(&self.settings.user_token) else {
            return;
        };
        let backend = self.settings.playback_backend;
        let sf = self.settings.storefront.clone();
        let tx = self.tx.clone();
        let hwnd = self.wake_hwnd;

        match route {
            PageRoute::LibSongs => {
                self.rt.spawn(async move {
                    let _guard = lib_guard;
                    if let Ok(items) = am_api::fetch_am_paginated_data(
                        "v1/me/library/songs?include=catalog&extend=audioTraits&limit=100&l=zh-Hans-CN",
                        Some(utok),
                        Some(sf),
                        50,
                        true,
                    )
                    .await
                    {
                        let songs = items
                            .iter()
                            .filter_map(|v| parse_track_from_am_json(v, None, None))
                            .collect();
                        let _ = tx.send(AsyncMsg::LibrarySongsLoaded { backend, songs });
                        Self::post_ui_wake(hwnd);
                    }
                });
            }
            PageRoute::LibRecent
            | PageRoute::LibAlbums
            | PageRoute::LibArtists
            | PageRoute::LibPlaylists
            | PageRoute::LibForYou => {
                let (rkey, path, default_kind, max_pages) = match route {
                    PageRoute::LibRecent => (
                        "recent",
                        "v1/me/library/recently-added?limit=25&l=zh-Hans-CN",
                        "library-albums",
                        4usize,
                    ),
                    PageRoute::LibAlbums => (
                        "albums",
                        "v1/me/library/albums?limit=100&l=zh-Hans-CN",
                        "library-albums",
                        15usize,
                    ),
                    PageRoute::LibArtists => (
                        "artists",
                        AM_LIBRARY_ARTISTS_PATH,
                        "library-artists",
                        15usize,
                    ),
                    PageRoute::LibPlaylists => (
                        "playlists",
                        "v1/me/library/playlists?limit=100&l=zh-Hans-CN",
                        "library-playlists",
                        20usize,
                    ),
                    _ => (
                        "foryou",
                        "v1/me/recommendations?limit=12&l=zh-Hans-CN",
                        "playlists",
                        1usize,
                    ),
                };
                let rkey_s = rkey.to_string();
                let path_s = path.to_string();
                let dkind_s = default_kind.to_string();
                self.rt.spawn(async move {
                    let _guard = lib_guard;
                    if rkey_s == "foryou" {
                        if let Ok(json) = am_api::fetch_am_api(path_s, Some(utok), None, Some(sf)).await {
                            let mut acc = Vec::new();
                            if let Some(arr) = json.get("data").and_then(Value::as_array) {
                                for group in arr {
                                    let sub = parse_media_cards_array(
                                        group.pointer("/relationships/contents/data"),
                                        &dkind_s,
                                    );
                                    acc.extend(sub);
                                }
                            }
                            let _ = tx.send(AsyncMsg::LibraryCardsLoaded {
                                backend,
                                epoch: sidebar_epoch,
                                route_key: rkey_s,
                                cards: acc,
                            });
                            Self::post_ui_wake(hwnd);
                        }
                    } else if let Ok(items) = am_api::fetch_am_paginated_data(
                        &path_s,
                        Some(utok),
                        Some(sf),
                        max_pages,
                        true,
                    )
                    .await
                    {
                        let cards = parse_media_cards_slice(&items, &dkind_s);
                        let _ = tx.send(AsyncMsg::LibraryCardsLoaded {
                            backend,
                            epoch: sidebar_epoch,
                            route_key: rkey_s,
                            cards,
                        });
                        Self::post_ui_wake(hwnd);
                    }
                });
            }
            _ => {}
        }
    }

    pub fn save_play_history_async(&self) {
        if self.wake_hwnd == 0 {
            return;
        }
        let Some(path) = PlayHistoryDiskStore::cache_path() else {
            return;
        };
        let gen = self
            .play_history_save_gen
            .fetch_add(1, std::sync::atomic::Ordering::AcqRel)
            + 1;
        if let Ok(mut guard) = self.pending_play_history_disk.lock() {
            *guard = Some(self.play_history_store.clone());
        }
        self.play_history_dirty
            .store(true, std::sync::atomic::Ordering::Release);
        let gen_arc = std::sync::Arc::clone(&self.play_history_save_gen);
        let dirty_arc = std::sync::Arc::clone(&self.play_history_dirty);
        let snap_arc = std::sync::Arc::clone(&self.pending_play_history_disk);
        self.rt.spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(1200)).await;
            if gen_arc.load(std::sync::atomic::Ordering::Acquire) != gen {
                return;
            }
            if !dirty_arc.swap(false, std::sync::atomic::Ordering::AcqRel) {
                return;
            }
            let to_write = snap_arc.lock().ok().and_then(|mut g| g.take());
            if let Some(store) = to_write {
                let _ = tokio::task::spawn_blocking(move || {
                    store.save_to_path(&path);
                })
                .await;
            }
        });
    }

    pub fn merged_recent_history_tracks(&self) -> Vec<PlayHistoryEntry> {
        let be = self.settings.playback_backend;
        merge_play_history_entries(
            self.recent_history_bundle.recent_tracks.clone(),
            self.play_history_store.entries_for(be),
            PLAY_HISTORY_MAX_PER_BACKEND,
        )
    }

    pub fn record_local_play_event(
        &mut self,
        backend: PlaybackBackend,
        track: AgentTrackInput,
        progress_sec: Option<f64>,
    ) {
        self.play_history_store
            .record_play(backend, track, current_unix_sec(), progress_sec);
        self.recent_history_rev = self.recent_history_rev.wrapping_add(1);
        self.save_play_history_async();
    }

    pub(in crate::app_ui) fn dispatch_play_report(&self, ev: PlayReportEvent) {
        if self.wake_hwnd == 0 {
            return;
        }
        match ev.backend {
            PlaybackBackend::NetEase if self.settings.netease_scrobble => {
                let ck = self.settings.netease_cookie.trim().to_string();
                if !ck.is_empty() {
                    self.rt.spawn(async move {
                        let _ = netease_api::report_play_scrobble(&ev, &ck).await;
                    });
                }
            }
            PlaybackBackend::Bilibili if self.settings.bili_report_history => {
                let ck = self.settings.bili_cookie.trim().to_string();
                if !ck.is_empty() {
                    self.rt.spawn(async move {
                        let _ = bilibili_api::report_playback_history(
                            &ev.track.id,
                            ev.played_sec,
                            &ck,
                        )
                        .await;
                    });
                }
            }
            _ => {}
        }
    }

    pub(in crate::app_ui) fn update_active_play_session(&mut self, active_be: PlaybackBackend) {
        let now = Instant::now();
        let title = self.smtc.title.trim().to_string();
        let cur_id = self
            .smtc
            .adam_id
            .as_deref()
            .map(str::trim)
            .unwrap_or_default()
            .to_string();
        if title.is_empty() && cur_id.is_empty() {
            return;
        }
        let cur_key = if !cur_id.is_empty() {
            format!("{}:id:{cur_id}", active_be.mode_tag())
        } else {
            format!(
                "{}:meta:{}",
                active_be.mode_tag(),
                smtc_meta_key(&title, &self.smtc.artist)
            )
        };
        let is_playing = self.smtc.status == "Playing";
        let pos_sec = self.smtc.position_sec.max(0.0);
        let dur_sec = self.smtc.duration_sec.max(0.0);
        let threshold_sec = if dur_sec > 4.0 && dur_sec < 30.0 {
            (dur_sec * 0.5).max(5.0)
        } else {
            PLAY_HISTORY_REPORT_MIN_SEC
        };

        let same_session = self
            .active_play_session
            .as_ref()
            .is_some_and(|s| s.track_key == cur_key);

        if !same_session {
            if let Some(prev) = self.active_play_session.take() {
                if !prev.reported_cloud && prev.accumulated_sec >= PLAY_HISTORY_REPORT_MIN_SEC {
                    let prev_dur = prev.track.duration_sec;
                    let completed =
                        prev_dur > 4.0 && prev.last_pos_sec >= prev_dur - 4.0;
                    if !prev.reported_local {
                        self.record_local_play_event(
                            prev.backend,
                            prev.track.clone(),
                            Some(prev.last_pos_sec),
                        );
                    }
                    self.dispatch_play_report(PlayReportEvent {
                        backend: prev.backend,
                        track: prev.track,
                        played_sec: prev.accumulated_sec,
                        duration_sec: prev_dur,
                        source_kind: prev.source_kind,
                        source_id: prev.source_id,
                        completed,
                    });
                }
            }
            let track = AgentTrackInput {
                id: cur_id,
                catalog_id: None,
                kind: None,
                name: self.smtc.title.clone(),
                artist_name: self.smtc.artist.clone(),
                album_name: self.smtc.album.clone(),
                duration_sec: dur_sec,
                artwork_url: self.smtc.artwork_url.clone(),
                audio_traits: Vec::new(),
            };
            self.active_play_session = Some(ActivePlaySession {
                backend: active_be,
                track_key: cur_key,
                track,
                accumulated_sec: 0.0,
                last_pos_sec: pos_sec,
                last_tick: now,
                reported_local: false,
                reported_cloud: false,
                source_kind: None,
                source_id: None,
            });
            return;
        }

        let mut report_local_payload: Option<(PlaybackBackend, AgentTrackInput, f64)> = None;
        let mut report_cloud_payload: Option<PlayReportEvent> = None;

        if let Some(ref mut sess) = self.active_play_session {
            if is_playing {
                let dt = now
                    .saturating_duration_since(sess.last_tick)
                    .as_secs_f64()
                    .clamp(0.0, 5.0);
                sess.accumulated_sec += dt;
            }
            sess.last_tick = now;
            sess.last_pos_sec = pos_sec;
            if sess.track.duration_sec <= 0.5 && dur_sec > 0.5 {
                sess.track.duration_sec = dur_sec;
            }
            if sess.track.artwork_url.is_none() && self.smtc.artwork_url.is_some() {
                sess.track.artwork_url = self.smtc.artwork_url.clone();
            }
            if !sess.reported_local && sess.accumulated_sec >= threshold_sec {
                sess.reported_local = true;
                report_local_payload = Some((sess.backend, sess.track.clone(), pos_sec));
            }
            let near_eof = dur_sec > 4.0 && pos_sec >= dur_sec - 3.5;
            if !sess.reported_cloud && (sess.accumulated_sec >= threshold_sec || near_eof) {
                sess.reported_cloud = true;
                report_cloud_payload = Some(PlayReportEvent {
                    backend: sess.backend,
                    track: sess.track.clone(),
                    played_sec: sess.accumulated_sec,
                    duration_sec: dur_sec,
                    source_kind: sess.source_kind.clone(),
                    source_id: sess.source_id.clone(),
                    completed: near_eof,
                });
            }
        }
        if let Some((be, tr, pos)) = report_local_payload {
            self.record_local_play_event(be, tr, Some(pos));
        }
        if let Some(ev) = report_cloud_payload {
            self.dispatch_play_report(ev);
        }
    }

    /// Coalesces `PlaylistDiskCache` disk persistence over a 1,200ms debounce window so startup sync
    /// writes once instead of 17x full 1.46 MB atomic rewrites (24.9 MB + 17x FlushFileBuffers!).
    pub fn save_playlist_cache_async(&self) {
        if self.wake_hwnd == 0 {
            return;
        }
        let Some(path) = PlaylistDiskCache::cache_path() else {
            return;
        };
        let gen = self
            .playlist_cache_save_gen
            .fetch_add(1, std::sync::atomic::Ordering::AcqRel)
            + 1;
        if let Ok(mut guard) = self.pending_playlist_cache_disk.lock() {
            *guard = Some(self.playlist_cache.clone());
        }
        self.playlist_cache_dirty
            .store(true, std::sync::atomic::Ordering::Release);
        let gen_arc = std::sync::Arc::clone(&self.playlist_cache_save_gen);
        let dirty_arc = std::sync::Arc::clone(&self.playlist_cache_dirty);
        let snap_arc = std::sync::Arc::clone(&self.pending_playlist_cache_disk);
        self.rt.spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(1200)).await;
            if gen_arc.load(std::sync::atomic::Ordering::Acquire) != gen {
                return;
            }
            if !dirty_arc.swap(false, std::sync::atomic::Ordering::AcqRel) {
                return;
            }
            let to_write = snap_arc.lock().ok().and_then(|mut g| g.take());
            if let Some(cache) = to_write {
                let _ = tokio::task::spawn_blocking(move || {
                    cache.save_to_path(&path);
                })
                .await;
            }
        });
    }

    /// Refreshes Apple Music's sidebar playlist cache even when the user is currently browsing
    /// another backend (e.g. immediately after transferring a NetEase/QQ playlist into Apple Music).
    pub fn refresh_am_sidebar_playlists_cache_async(&self) {
        if self.wake_hwnd == 0 {
            return;
        }
        let Some(utok) = non_empty_opt(&self.settings.user_token) else {
            return;
        };
        let sf = self.settings.storefront.clone();
        let tx = self.tx.clone();
        let hwnd = self.wake_hwnd;
        self.rt.spawn(async move {
            if let Ok(items) = am_api::fetch_am_paginated_data(
                "v1/me/library/playlists?limit=100&l=zh-Hans-CN",
                Some(utok),
                Some(sf),
                20,
                true,
            )
            .await
            {
                let cards = parse_media_cards_slice(&items, "library-playlists");
                let _ = tx.send(AsyncMsg::AmSidebarPlaylistsCacheRefreshed(cards));
                Self::post_ui_wake(hwnd);
            }
        });
    }

    /// Returns `sidebar_playlists` merged with any pure local Apple Music virtual playlists
    /// (created when transferring/adding tracks without `user_token` or when AM cloud creation failed).
    pub fn sidebar_playlists_with_virtual(&self) -> Vec<MediaCardItem> {
        let mut out = self.sidebar_playlists.clone();
        if self.settings.playback_backend.is_apple_music() && !self.am_virtual_playlists.is_empty() {
            for vp in &self.am_virtual_playlists {
                if !out.iter().any(|p| p.id == vp.id) {
                    let cnt = self.pending_sync_count_for_playlist(&vp.id);
                    out.push(MediaCardItem {
                        id: vp.id.clone(),
                        kind: "am-virtual-playlist".to_string(),
                        title: vp.name.clone(),
                        subtitle: if cnt > 0 {
                            format!("虚拟歌单 · {cnt} 首")
                        } else {
                            "本地虚拟歌单".to_string()
                        },
                        description: String::new(),
                        artwork_url: None,
                        badge: None,
                        track_input: None,
                    });
                }
            }
        }
        out
    }

    /// Invalidates SWR memory cache, disk playlist cache, and library route timestamps for affected
    /// Apple Music playlists & library songs so newly synced/added tracks never disappear for 120s!
    pub fn invalidate_am_library_caches(
        &mut self,
        affected_playlist_ids: &[String],
        invalidate_songs: bool,
    ) {
        let mut disk_dirty = false;
        for pid in affected_playlist_ids {
            if pid.is_empty() {
                continue;
            }
            for be in [PlaybackBackend::AppleMusicNative, PlaybackBackend::AppleMusicWeb] {
                for kind in ["library-playlists", "playlists", "am-virtual-playlist"] {
                    let k = Self::detail_cache_key(be, kind, pid);
                    self.detail_mem_cache.remove(&k);
                    self.detail_mem_meta_cache.remove(&k);
                    self.detail_mem_lru.remove(&k);
                }
            }
            if self.playlist_cache.details.remove(pid).is_some() {
                disk_dirty = true;
            }
        }
        if disk_dirty {
            self.save_playlist_cache_async();
        }
        if invalidate_songs {
            for be in [PlaybackBackend::AppleMusicNative, PlaybackBackend::AppleMusicWeb] {
                self.lib_route_fetched_at
                    .remove(&Self::lib_route_cache_key(be, "songs"));
                self.lib_route_fetched_at
                    .remove(&Self::lib_route_cache_key(be, "recent"));
            }
        }
        if !affected_playlist_ids.is_empty() {
            for be in [PlaybackBackend::AppleMusicNative, PlaybackBackend::AppleMusicWeb] {
                self.lib_route_fetched_at
                    .remove(&Self::lib_route_cache_key(be, "playlists"));
            }
        }
    }

    pub fn apply_loaded_container_detail(&mut self, mut data: ContainerDetailData) {
        if self.settings.playback_backend.is_apple_music()
            && data.kind.contains("playlist")
            && !am_import::is_virtual_playlist_id(&data.id)
            && !self.am_pending_sync.is_empty()
        {
            let reconciled = am_import::reconcile_pending_entries_with_cloud_tracks(
                &mut self.am_pending_sync,
                Some(&data.id),
                &data.tracks,
            );
            if reconciled > 0 {
                sync_am_pending_runtime_paths(&self.am_pending_sync);
                self.save_pending_sync_if_live();
                self.lib_songs_rev = self.lib_songs_rev.wrapping_add(1);
                self.downloads_rev = self.downloads_rev.wrapping_add(1);
            }
        }
        if data.motion_video_url.is_none()
            && self.pending_detail_id == data.id
            && self.pending_detail_motion_url.is_some()
        {
            data.motion_video_url = self.pending_detail_motion_url.clone();
        }
        if data.artwork_url.is_none()
            && self.pending_detail_id == data.id
            && self.pending_detail_artwork.is_some()
        {
            data.artwork_url = self.pending_detail_artwork.clone();
        }
        if data.kind.contains("playlist") {
            self.playlist_cache
                .upsert_detail(&data, current_unix_sec());
            self.save_playlist_cache_async();
        }
        // Strict route guard: never overwrite currently open playlist/album with an out-of-order response!
        let matches_active_route = matches!(
            &self.route,
            PageRoute::ContainerDetail { id, .. } if id == &data.id
        );
        if !matches_active_route {
            return;
        }
        // Preserve already-known track artwork URLs across SWR background revalidations so an
        // already-displayed track cover never dips to `None` / black while metadata updates.
        if let Some(ref prev) = self.detail_data {
            if prev.id == data.id {
                for tr in &mut data.tracks {
                    if tr.artwork_url.is_none() {
                        let eff = tr.effective_adam_id_str();
                        if let Some(prev_art) = prev
                            .tracks
                            .iter()
                            .find(|pt| {
                                (!eff.is_empty() && pt.effective_adam_id_str() == eff)
                                    || pt.id == tr.id
                            })
                            .and_then(|pt| pt.artwork_url.clone())
                        {
                            tr.artwork_url = Some(prev_art);
                        }
                    }
                }
            }
        }
        let same_open_playlist = data.kind.contains("playlist");
        if same_open_playlist && !self.settings.reduce_motion {
            if let Some(ref prev) = self.detail_data {
                if prev.id == data.id && prev.tracks != data.tracks {
                    if let Some(entries) = compute_playlist_diff(&prev.tracks, &data.tracks) {
                        self.playlist_diff_anim = Some(PlaylistDiffAnimState {
                            container_id: data.id.clone(),
                            started_at: Instant::now(),
                            duration_sec: 0.58,
                            old_tracks: prev.tracks.clone(),
                            new_tracks: data.tracks.clone(),
                            entries,
                            bake_slots: HashMap::with_capacity(24),
                        });
                    }
                }
            }
        }
        if self
            .detail_data
            .as_ref()
            .map_or(true, |prev| prev.id != data.id || prev.kind != data.kind)
        {
            self.artist_release_tab = 0;
            self.sync_detail_sort_for_container(&data.kind, &data.id);
            self.detail_desc_scroll_y = 0.0;
            self.detail_desc_scroll_target_y = 0.0;
            self.detail_desc_scroll_vel_y = 0.0;
            self.detail_desc_max_scroll_y = 0.0;
        } else {
            self.artist_release_tab = self.artist_release_tab.min(data.release_sections.len());
        }
        self.detail_data = Some(data);
        self.detail_data_rev = self.detail_data_rev.wrapping_add(1);
        self.cache_current_detail_for_history();
    }

    pub fn dispatch_background_playlist_sync(&mut self) {
        if !self.settings.playback_backend.is_apple_music() {
            return;
        }
        let Some(utok) = non_empty_opt(&self.settings.user_token) else {
            return;
        };
        if self
            .playlist_sync_in_flight
            .swap(true, std::sync::atomic::Ordering::AcqRel)
        {
            // Properly coalesce overlapping startup / periodic playlist sync requests!
            return;
        }
        let in_flight_flag = std::sync::Arc::clone(&self.playlist_sync_in_flight);
        let backend = self.settings.playback_backend;
        *ACTIVE_PLAYLIST_SYNC_BACKEND
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(backend);
        let sf = self.settings.storefront.clone();
        let sidebar_epoch = self.sidebar_epoch;
        let tx = self.tx.clone();
        let hwnd = self.wake_hwnd;

        let mut targets: Vec<(String, String, String)> = Vec::new();
        let mut seen_ids: HashSet<String> = HashSet::new();
        if let PageRoute::ContainerDetail {
            ref kind,
            ref id,
            ref title_hint,
        } = self.route
        {
            if kind.contains("playlist")
                && is_sidebar_playlist_kind_for_backend(kind, backend)
                && seen_ids.insert(id.clone())
            {
                targets.push((kind.clone(), id.clone(), title_hint.clone()));
            }
        }
        for det in self.playlist_cache.details.values() {
            if det.kind.contains("playlist")
                && is_sidebar_playlist_kind_for_backend(&det.kind, backend)
                && seen_ids.insert(det.id.clone())
            {
                targets.push((det.kind.clone(), det.id.clone(), det.title.clone()));
            }
        }
        for pl in &self.sidebar_playlists {
            if pl.kind.contains("playlist")
                && is_sidebar_playlist_kind_for_backend(&pl.kind, backend)
                && seen_ids.insert(pl.id.clone())
            {
                targets.push((pl.kind.clone(), pl.id.clone(), pl.title.clone()));
            }
        }

        // Snapshot of what is already cached so the async task can skip unchanged playlists.
        let cached_state = Self::snapshot_cached_playlist_sync_state(
            &self.playlist_cache,
            &self.detail_mem_cache,
            backend,
        );
        // The open detail view keeps its catalog `editorialVideo` probe; everything else skips it.
        let open_route_id = match self.route {
            PageRoute::ContainerDetail { ref id, .. } => Some(id.clone()),
            _ => None,
        };
        // `schedule_background_prewarm` skips its own `v1/me/library/playlists` request while this
        // sync is in flight, so publish the result to the Library route cache as well.
        let publish_library_route = self.settings.page_cache_enabled;

        self.rt.spawn(async move {
            struct SyncInFlightGuard(
                std::sync::Arc<std::sync::atomic::AtomicBool>,
                PlaybackBackend,
            );
            impl Drop for SyncInFlightGuard {
                fn drop(&mut self) {
                    {
                        let mut g = ACTIVE_PLAYLIST_SYNC_BACKEND
                            .lock()
                            .unwrap_or_else(|e| e.into_inner());
                        if *g == Some(self.1) {
                            *g = None;
                        }
                    }
                    self.0.store(false, std::sync::atomic::Ordering::Release);
                }
            }
            let _sync_guard = SyncInFlightGuard(in_flight_flag, backend);

            let mut remote_lmd: HashMap<String, String> = HashMap::new();
            if let Ok(items) = am_api::fetch_am_paginated_data(
                "v1/me/library/playlists?limit=100&l=zh-Hans-CN",
                Some(utok.clone()),
                Some(sf.clone()),
                20,
                true,
            )
            .await
            {
                remote_lmd = extract_playlist_last_modified_map(&items);
                let cards = parse_media_cards_slice(&items, "library-playlists");
                drop(items);
                for c in &cards {
                    if c.kind.contains("playlist") && seen_ids.insert(c.id.clone()) {
                        targets.push((c.kind.clone(), c.id.clone(), c.title.clone()));
                    }
                }
                if get_active_playback_backend() != backend {
                    return;
                }
                if publish_library_route {
                    let _ = tx.send(AsyncMsg::LibraryCardsLoaded {
                        backend,
                        epoch: sidebar_epoch,
                        route_key: "playlists".to_string(),
                        cards: cards.clone(),
                    });
                }
                let _ = tx.send(AsyncMsg::SidebarPlaylistsLoaded {
                    backend,
                    epoch: sidebar_epoch,
                    playlists: cards,
                });
                Self::post_ui_wake(hwnd);
            }

            let mut to_fetch = select_playlists_needing_sync(targets, &remote_lmd, &cached_state);
            to_fetch.truncate(64);
            if to_fetch.is_empty() {
                return;
            }

            // Bounded concurrency (no artificial inter-request sleep).
            let mut queue = to_fetch.into_iter();
            let mut set: tokio::task::JoinSet<Option<(ContainerDetailData, Option<String>)>> =
                tokio::task::JoinSet::new();
            loop {
                while set.len() < PLAYLIST_SYNC_CONCURRENCY {
                    let Some(target) = queue.next() else {
                        break;
                    };
                    if get_active_playback_backend() != backend {
                        set.abort_all();
                        return;
                    }
                    let skip_editorial_video = open_route_id.as_deref() != Some(target.id.as_str());
                    let sf_t = sf.clone();
                    let utok_t = utok.clone();
                    set.spawn(async move {
                        if get_active_playback_backend() != backend {
                            return None;
                        }
                        Self::fetch_container_detail_api_ex(
                            sf_t,
                            Some(utok_t),
                            target.kind,
                            target.id,
                            target.title_hint,
                            skip_editorial_video,
                        )
                        .await
                        .ok()
                        .map(|d| (d, target.remote_lmd))
                    });
                }
                let Some(joined) = set.join_next().await else {
                    break;
                };
                if get_active_playback_backend() != backend {
                    set.abort_all();
                    return;
                }
                if let Ok(Some((detail, lmd))) = joined {
                    if let Some(ts) = lmd.as_deref() {
                        note_playlist_last_modified(&detail.id, ts);
                    }
                    let _ = tx.send(AsyncMsg::PlaylistBackgroundUpdated {
                        backend,
                        data: detail,
                    });
                    Self::post_ui_wake(hwnd);
                }
            }
        });
    }

    /// Builds `playlist_id -> (cached lastModifiedDate, cached tracks non-empty)` from the disk
    /// playlist cache, also counting tracks found in the in-memory detail cache.
    pub(in crate::app_ui) fn snapshot_cached_playlist_sync_state(
        disk: &PlaylistDiskCache,
        mem: &HashMap<String, (std::sync::Arc<ContainerDetailData>, Instant)>,
        backend: PlaybackBackend,
    ) -> HashMap<String, (Option<String>, bool)> {
        let mut out: HashMap<String, (Option<String>, bool)> =
            HashMap::with_capacity(disk.details.len());
        for (id, det) in &disk.details {
            if !is_sidebar_playlist_kind_for_backend(&det.kind, backend) {
                continue;
            }
            let mut has_tracks = !det.tracks.is_empty();
            if !has_tracks {
                let k = Self::detail_cache_key(backend, &det.kind, id);
                has_tracks = mem.get(&k).is_some_and(|(d, _)| !d.tracks.is_empty());
            }
            out.insert(id.clone(), (det.last_modified_date.clone(), has_tracks));
        }
        out
    }

    pub fn fetch_container_detail(&mut self, kind: String, id: String, title_hint: String) {
        self.fetch_container_detail_ex(kind, id, title_hint, false);
    }

    pub fn fetch_container_detail_ex(
        &mut self,
        kind: String,
        id: String,
        title_hint: String,
        force_refresh: bool,
    ) {
        self.abort_pending_detail_fetch();
        self.detail_req_seq = self.detail_req_seq.wrapping_add(1);
        let req_seq = self.detail_req_seq;
        let expected_id = id.clone();
        let backend = self.settings.playback_backend;
        self.playlist_diff_anim = None;
        if self
            .detail_data
            .as_ref()
            .map_or(true, |d| d.id != id || d.kind != kind)
        {
            self.detail_load_fx.reset();
            self.artist_release_tab = 0;
            self.sync_detail_sort_for_container(&kind, &id);
            self.detail_desc_scroll_y = 0.0;
            self.detail_desc_scroll_target_y = 0.0;
            self.detail_desc_scroll_vel_y = 0.0;
            self.detail_desc_max_scroll_y = 0.0;
            self.detail_creator = None;
            self.detail_extra_tags.clear();
            self.detail_initial_track_index = None;
            self.detail_is_subscribed = None;
        }

        // Pure local Apple Music virtual playlist: load instantaneously from local ledger with 0 network calls!
        if kind == "am-virtual-playlist" || am_import::is_virtual_playlist_id(&id) {
            let vp_name = self
                .am_virtual_playlists
                .iter()
                .find(|p| p.id == id)
                .map(|p| p.name.clone())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| {
                    if !title_hint.is_empty() {
                        title_hint.clone()
                    } else {
                        "本地虚拟歌单".to_string()
                    }
                });
            let first_art = self
                .am_pending_sync
                .iter()
                .find(|e| e.targets_playlist(&id) && e.artwork_url.is_some())
                .and_then(|e| e.artwork_url.clone());
            self.detail_loading = false;
            self.detail_data = Some(ContainerDetailData {
                kind: "am-virtual-playlist".to_string(),
                id,
                title: vp_name,
                subtitle: "本地虚拟歌单 (实验性) · 未登录云端".to_string(),
                description: "实验性功能：该歌单由跨平台补录保存在本地虚拟歌单账本中，绑定 Apple Music Media-User-Token 后可随时同步至云端资料库。".to_string(),
                artwork_url: first_art,
                motion_video_url: None,
                tracks: Vec::new(),
                related_albums: Vec::new(),
                release_sections: Vec::new(),
            });
            self.detail_data_rev = self.detail_data_rev.wrapping_add(1);
            self.cache_current_detail_for_history();
            return;
        }

        // Stale-While-Revalidate (SWR): display cached details in 0ms and skip redundant network calls
        // if fresh (<120s); revalidate silently in the background if stale (>=120s)!
        if self.settings.page_cache_enabled && !force_refresh {
            if let Some((cached, cached_meta, fetched_at)) =
                self.get_detail_mem_cache_with_meta(&kind, &id)
            {
                self.artist_release_tab = self.artist_release_tab.min(cached.release_sections.len());
                self.detail_data = Some(cached);
                self.apply_detail_extra_meta(cached_meta);
                self.detail_data_rev = self.detail_data_rev.wrapping_add(1);
                self.detail_loading = false;
                if fetched_at.elapsed().as_secs() < Self::SWR_FRESH_TTL_SECS {
                    return;
                }
            } else if kind.contains("playlist") {
                if let Some(cached) = self
                    .playlist_cache
                    .details
                    .get(&id)
                    .filter(|c| c.kind == kind)
                    .cloned()
                {
                    let det = cached.to_detail();
                    let hist_key = Self::detail_cache_key(backend, &kind, &id);
                    let cached_meta = self
                        .detail_mem_meta_cache
                        .get(&hist_key)
                        .cloned()
                        .or_else(|| {
                            self.detail_history_cache
                                .iter()
                                .find(|(k, _, _)| k == &hist_key)
                                .and_then(|(_, _, m)| m.clone())
                        });
                    self.detail_data = Some(det.clone());
                    self.apply_detail_extra_meta(cached_meta.clone());
                    self.detail_data_rev = self.detail_data_rev.wrapping_add(1);
                    self.detail_loading = false;
                    let disk_age = current_unix_sec().saturating_sub(cached.updated_unix_sec);
                    // Only treat disk cache as fresh when written with paginated schema v2+
                    // (v0/v1 caches could hold truncated 100-track playlists and must revalidate!)
                    if self.playlist_cache.schema_version >= PLAYLIST_CACHE_SCHEMA_VERSION
                        && disk_age < Self::SWR_FRESH_TTL_SECS
                    {
                        self.put_detail_mem_cache_arc_with_meta(
                            backend,
                            &kind,
                            &id,
                            std::sync::Arc::new(det),
                            cached_meta,
                        );
                        return;
                    }
                } else {
                    self.detail_loading = true;
                    self.detail_data = None;
                    self.detail_data_rev = self.detail_data_rev.wrapping_add(1);
                }
            } else {
                self.detail_loading = true;
                self.detail_data = None;
                self.detail_data_rev = self.detail_data_rev.wrapping_add(1);
            }
        } else if force_refresh && self.detail_data.as_ref().is_some_and(|d| d.id == id) {
            self.detail_loading = false;
        } else {
            self.detail_loading = true;
            self.detail_data = None;
            self.detail_data_rev = self.detail_data_rev.wrapping_add(1);
        }

        let sf = self.settings.storefront.clone();
        let utok = non_empty_opt(&self.settings.user_token);
        let tx = self.tx.clone();
        let hwnd = self.wake_hwnd;
        let req_kind = kind.clone();

        let handle = self.rt.spawn(async move {
            let (res, extra_meta) =
                match Self::fetch_container_detail_with_meta(sf, utok, kind, id, title_hint).await {
                    Ok((det, meta)) => (Ok(det), meta),
                    Err(e) => (Err(e), None),
                };
            let _ = tx.send(AsyncMsg::ContainerLoaded {
                seq: req_seq,
                backend,
                req_kind,
                expected_id,
                res,
                extra_meta,
            });
            Self::post_ui_wake(hwnd);
        });
        self.detail_task_abort = Some(handle.abort_handle());
    }

    pub(in crate::app_ui) async fn fetch_catalog_artist_detail(
        sf: &str,
        catalog_artist_id: &str,
        route_id: String,
        route_kind: String,
        title_hint: &str,
        utok: Option<String>,
        am_locale: &str,
    ) -> Result<ContainerDetailData, String> {
        let path = am_api::build_catalog_artist_views_path(sf, catalog_artist_id, am_locale);
        let json = am_api::fetch_am_api(path, utok.clone(), None, Some(sf.to_string())).await?;
        let root = json
            .pointer("/data/0")
            .ok_or_else(|| "未找到该艺人".to_string())?;
        let title = root
            .pointer("/attributes/name")
            .and_then(Value::as_str)
            .unwrap_or(title_hint)
            .to_string();
        let subtitle = root
            .pointer("/attributes/genreNames/0")
            .and_then(Value::as_str)
            .map(|g| format!("艺人 · {g}"))
            .unwrap_or_else(|| "Apple Music 艺人".to_string());
        let description = root
            .pointer("/attributes/editorialNotes/short")
            .or_else(|| root.pointer("/attributes/editorialNotes/standard"))
            .and_then(Value::as_str)
            .map(strip_html_tags)
            .unwrap_or_default();
        let tracks = root
            .pointer("/views/top-songs/data")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|t| parse_track_from_am_json(t, None, None))
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();

        let mut view_results: Vec<(&'static str, &'static str, Vec<Value>)> =
            Vec::with_capacity(am_api::ARTIST_RELEASE_VIEWS.len());
        let mut pending_pages: tokio::task::JoinSet<(usize, Vec<Value>)> =
            tokio::task::JoinSet::new();

        for (idx, &(vk, vtitle)) in am_api::ARTIST_RELEASE_VIEWS.iter().enumerate() {
            let view_node = root.pointer(&format!("/views/{vk}"));
            let first_items = view_node
                .and_then(|v| v.get("data"))
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            let next_href = view_node
                .and_then(|v| v.get("next"))
                .and_then(Value::as_str)
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty());
            let total_hint = view_node
                .and_then(|v| v.pointer("/meta/total"))
                .and_then(Value::as_u64)
                .map(|n| n as usize);

            if let Some(next_href) = next_href {
                view_results.push((vk, vtitle, Vec::new()));
                let page_path = am_api::build_catalog_artist_view_page_path(
                    sf,
                    catalog_artist_id,
                    vk,
                    am_locale,
                );
                let utok_c = utok.clone();
                let sf_c = sf.to_string();
                pending_pages.spawn(async move {
                    let merged = am_api::fetch_am_remaining_pages(
                        &page_path,
                        first_items,
                        Some(next_href),
                        total_hint,
                        utok_c,
                        Some(sf_c),
                        5,
                        true,
                    )
                    .await;
                    (idx, merged)
                });
            } else {
                view_results.push((vk, vtitle, first_items));
            }
        }

        while let Some(joined) = pending_pages.join_next().await {
            if let Ok((idx, merged)) = joined {
                if let Some(slot) = view_results.get_mut(idx) {
                    slot.2 = merged;
                }
            }
        }

        let mut release_sections = Vec::new();
        let mut related_albums = Vec::new();
        let mut seen_union_ids: HashSet<String> = HashSet::new();

        for (vk, vtitle, raw_items) in view_results {
            let cards = parse_artist_release_cards_slice(&raw_items);
            if cards.is_empty() {
                continue;
            }
            for card in &cards {
                if seen_union_ids.insert(card.id.clone()) {
                    related_albums.push(card.clone());
                }
            }
            release_sections.push(ArtistReleaseSection {
                key: vk.to_string(),
                title: vtitle.to_string(),
                items: cards,
            });
        }

        let first_album_art = related_albums
            .iter()
            .find_map(|a| a.artwork_url.clone())
            .or_else(|| tracks.iter().find_map(|t| t.artwork_url.clone()));
        let artwork_url = am_api::extract_artist_avatar_url(root, first_album_art.as_deref(), 600);

        Ok(ContainerDetailData {
            id: route_id,
            kind: route_kind,
            title,
            subtitle,
            description,
            artwork_url,
            motion_video_url: None,
            tracks,
            related_albums,
            release_sections,
        })
    }

    fn platform_detail_backend_for_kind(kind: &str) -> Option<PlaybackBackend> {
        if kind.starts_with("ne-") {
            Some(PlaybackBackend::NetEase)
        } else if kind.starts_with("qq-") {
            Some(PlaybackBackend::QQMusic)
        } else if kind.starts_with("kg-") {
            Some(PlaybackBackend::KuGou)
        } else if kind.starts_with("bili-")
            || kind == bilibili_api::BILI_HIRES_KIND
            || kind.eq_ignore_ascii_case("hires")
        {
            Some(PlaybackBackend::Bilibili)
        } else if kind.starts_with("sp-") {
            Some(PlaybackBackend::Spotify)
        } else {
            None
        }
    }

    pub(in crate::app_ui) async fn fetch_container_detail_with_meta(
        sf: String,
        utok: Option<String>,
        kind: String,
        id: String,
        title_hint: String,
    ) -> Result<(ContainerDetailData, Option<DetailExtraMeta>), String> {
        if let Some(be) = Self::platform_detail_backend_for_kind(&kind) {
            let ctx = runtime_ctx::fetch_context_for(be);
            let det = backends::backend_for(be)
                .fetch_detail(kind, id, title_hint, ctx)
                .await?;
            let meta = DetailExtraMeta::from_platform_detail(&det);
            return Ok((platform_detail_to_container(det), Some(meta)));
        }
        Self::fetch_container_detail_api(sf, utok, kind, id, title_hint)
            .await
            .map(|d| (d, None))
    }

    pub async fn fetch_container_detail_api(
        sf: String,
        utok: Option<String>,
        kind: String,
        id: String,
        title_hint: String,
    ) -> Result<ContainerDetailData, String> {
        Self::fetch_container_detail_api_ex(sf, utok, kind, id, title_hint, false).await
    }

    /// Same as `fetch_container_detail_api`; `skip_editorial_video` skips the extra catalog
    /// `editorialVideo` probe for library containers (background sync never shows motion covers).
    pub async fn fetch_container_detail_api_ex(
        sf: String,
        utok: Option<String>,
        kind: String,
        id: String,
        title_hint: String,
        skip_editorial_video: bool,
    ) -> Result<ContainerDetailData, String> {
                if let Some(be) = Self::platform_detail_backend_for_kind(&kind) {
                    let ctx = runtime_ctx::fetch_context_for(be);
                    let det = backends::backend_for(be)
                        .fetch_detail(kind, id, title_hint, ctx)
                        .await?;
                    return Ok(platform_detail_to_container(det));
                }
                if kind.starts_with("local-")
                    || kind.starts_with("subsonic-")
                    || kind.starts_with("webdav-")
                {
                    let sources = runtime_ctx::local_sources_snapshot();
                    let det = local_media::fetch_detail(&sources, &kind, &id).await?;
                    return Ok(local_detail_to_container(det));
                }
                if kind == "library-artists" || kind == "artists" || kind == "artist" {
                    let am_locale = i18n::am_api_locale();
                    if kind == "artists" || kind == "artist" {
                        return Self::fetch_catalog_artist_detail(
                            &sf,
                            &id,
                            id.clone(),
                            kind,
                            &title_hint,
                            utok,
                            am_locale,
                        )
                        .await;
                    }

                    // Library artist -> query `?include=catalog` first to extract the authoritative catalog artist ID
                    // and load the full multi-view catalog discography; keep search fallback only when unresolved.
                    let meta_p = format!("v1/me/library/artists/{id}?include=catalog&l={am_locale}");
                    let meta_json = am_api::fetch_am_api(meta_p, utok.clone(), None, Some(sf.clone()))
                        .await
                        .ok();
                    let resolved_name = meta_json
                        .as_ref()
                        .and_then(|j| {
                            j.pointer("/data/0/attributes/name")
                                .and_then(Value::as_str)
                                .map(|s| s.to_string())
                        })
                        .filter(|s| !s.trim().is_empty())
                        .unwrap_or_else(|| title_hint.clone());
                    let mut catalog_artist_id = meta_json.as_ref().and_then(|j| {
                        j.pointer("/data/0/relationships/catalog/data/0/id")
                            .and_then(Value::as_str)
                            .map(|s| s.trim().to_string())
                            .filter(|s| !s.is_empty())
                    });
                    if catalog_artist_id.is_none() && !resolved_name.trim().is_empty() {
                        if let Some((cid, _)) =
                            am_api::resolve_artist_by_name(resolved_name.trim(), &sf, utok.clone())
                                .await
                        {
                            if !cid.trim().is_empty() {
                                catalog_artist_id = Some(cid);
                            }
                        }
                    }
                    if let Some(cat_id) = catalog_artist_id {
                        if let Ok(mut detail) = Self::fetch_catalog_artist_detail(
                            &sf,
                            &cat_id,
                            id.clone(),
                            kind.clone(),
                            &resolved_name,
                            utok.clone(),
                            am_locale,
                        )
                        .await
                        {
                            if detail.artwork_url.is_none() {
                                let first_album_art = detail
                                    .related_albums
                                    .iter()
                                    .find_map(|a| a.artwork_url.clone())
                                    .or_else(|| detail.tracks.iter().find_map(|t| t.artwork_url.clone()));
                                if let Some(meta_item) =
                                    meta_json.as_ref().and_then(|j| j.pointer("/data/0"))
                                {
                                    detail.artwork_url = am_api::extract_artist_avatar_url(
                                        meta_item,
                                        first_album_art.as_deref(),
                                        600,
                                    );
                                }
                            }
                            return Ok(detail);
                        }
                    }

                    let enc: String =
                        url::form_urlencoded::byte_serialize(resolved_name.trim().as_bytes())
                            .collect();
                    let sp = format!(
                        "v1/catalog/{sf}/search?term={enc}&types=artists,albums,songs&extend=audioTraits&limit=25&l={am_locale}"
                    );
                    let json = am_api::fetch_am_api(sp, utok, None, Some(sf)).await?;
                    let art_node = json.pointer("/results/artists/data/0");
                    let tracks = json
                        .pointer("/results/songs/data")
                        .and_then(Value::as_array)
                        .map(|arr| {
                            arr.iter()
                                .filter_map(|t| parse_track_from_am_json(t, None, None))
                                .collect::<Vec<_>>()
                        })
                        .unwrap_or_default();
                    let related_albums =
                        parse_media_cards_array(json.pointer("/results/albums/data"), "albums");
                    let first_album_art = related_albums
                        .iter()
                        .find_map(|a| a.artwork_url.clone())
                        .or_else(|| tracks.iter().find_map(|t| t.artwork_url.clone()));
                    let artwork_url = art_node
                        .and_then(|n| {
                            am_api::extract_artist_avatar_url(n, first_album_art.as_deref(), 600)
                        })
                        .or_else(|| {
                            meta_json
                                .as_ref()
                                .and_then(|j| j.pointer("/data/0"))
                                .and_then(|n| {
                                    am_api::extract_artist_avatar_url(
                                        n,
                                        first_album_art.as_deref(),
                                        600,
                                    )
                                })
                        })
                        .or(first_album_art);
                    Ok(ContainerDetailData {
                        id,
                        kind,
                        title: resolved_name,
                        subtitle: "资料库艺人 · 热门曲目与专辑".to_string(),
                        description: String::new(),
                        artwork_url,
                        motion_video_url: None,
                        tracks,
                        related_albums,
                        release_sections: Vec::new(),
                    })
                } else if kind == "library-albums" || kind == "library-playlists" {
                    let sub = if kind == "library-albums" {
                        "albums"
                    } else {
                        "playlists"
                    };
                    let max_track_pages = if kind == "library-playlists" {
                        am_api::DEFAULT_PLAYLIST_MAX_PAGES
                    } else {
                        20
                    };
                    let meta_path = if skip_editorial_video {
                        format!("v1/me/library/{sub}/{id}?include=catalog&l=zh-Hans-CN")
                    } else {
                        format!(
                            "v1/me/library/{sub}/{id}?include=catalog&extend=editorialVideo&extend%5Balbums%5D=editorialVideo&extend%5Bplaylists%5D=editorialVideo&l=zh-Hans-CN"
                        )
                    };
                    let tracks_path = format!(
                        "v1/me/library/{sub}/{id}/tracks?include=catalog&extend=audioTraits&limit=100&l=zh-Hans-CN"
                    );
                    let sf_m = sf.clone();
                    let utok_m = utok.clone();
                    let id_m = id.clone();
                    let meta_and_motion_fut = async move {
                        let meta_json =
                            am_api::fetch_am_api(meta_path, utok_m.clone(), None, Some(sf_m.clone()))
                                .await
                                .ok();
                        let root = meta_json.as_ref().and_then(|j| j.pointer("/data/0"));
                        if sub == "playlists" {
                            if let Some(lmd) = root
                                .and_then(|r| r.pointer("/attributes/lastModifiedDate"))
                                .and_then(Value::as_str)
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                            {
                                note_playlist_last_modified(&id_m, lmd);
                            }
                        }
                        let cat_id = root.and_then(|r| {
                            r.pointer("/relationships/catalog/data/0/id")
                                .or_else(|| r.pointer("/attributes/playParams/globalId"))
                                .or_else(|| r.pointer("/attributes/playParams/catalogId"))
                                .and_then(Value::as_str)
                                .map(|s| s.to_string())
                                .filter(|s| !s.is_empty())
                        });
                        let mut motion_video_url = root
                            .and_then(|r| r.pointer("/relationships/catalog/data/0/attributes"))
                            .and_then(am_api::extract_editorial_motion_video_from_attrs)
                            .or_else(|| {
                                root.and_then(|r| r.get("attributes"))
                                    .and_then(am_api::extract_editorial_motion_video_from_attrs)
                            });
                        if motion_video_url.is_none() && !skip_editorial_video {
                            if let Some(ref cid) = cat_id {
                                let cat_path = format!(
                                    "v1/catalog/{sf_m}/{sub}/{cid}?extend=editorialVideo&l=zh-Hans-CN"
                                );
                                if let Ok(cj) =
                                    am_api::fetch_am_api(cat_path, utok_m, None, Some(sf_m)).await
                                {
                                    if let Some(attrs) = cj.pointer("/data/0/attributes") {
                                        motion_video_url =
                                            am_api::extract_editorial_motion_video_from_attrs(attrs);
                                    }
                                }
                            }
                        }
                        (meta_json, motion_video_url, cat_id)
                    };
                    let tracks_fut = am_api::fetch_am_paginated_data(
                        &tracks_path,
                        utok.clone(),
                        Some(sf.clone()),
                        max_track_pages,
                        false,
                    );
                    let ((meta_json, motion_video_url, cat_id), tr_res) =
                        tokio::join!(meta_and_motion_fut, tracks_fut);

                    // Apple Music returns HTTP 404 on `/tracks` for empty library playlists and some
                    // subscribed catalog playlists whose tracks live under their catalog globalId!
                    let mut raw_track_items = match tr_res {
                        Ok(items) => items,
                        Err(err) => {
                            let is_404 = err.contains("404");
                            if let Some(ref cid) = cat_id {
                                let cat_tracks_path = format!(
                                    "v1/catalog/{sf}/{sub}/{cid}/tracks?extend=audioTraits&limit=100&l=zh-Hans-CN"
                                );
                                match am_api::fetch_am_paginated_data(
                                    &cat_tracks_path,
                                    utok.clone(),
                                    Some(sf.clone()),
                                    max_track_pages,
                                    false,
                                )
                                .await
                                {
                                    Ok(items) => items,
                                    Err(_) if is_404 && meta_json.is_some() => Vec::new(),
                                    Err(_) => return Err(err),
                                }
                            } else if is_404 && meta_json.is_some() {
                                Vec::new()
                            } else {
                                return Err(err);
                            }
                        }
                    };
                    if raw_track_items.is_empty()
                        || (sub == "playlists" && raw_track_items.len() == 100)
                    {
                        if let Some(ref cid) = cat_id {
                            let cat_tracks_path = format!(
                                "v1/catalog/{sf}/{sub}/{cid}/tracks?extend=audioTraits&limit=100&l=zh-Hans-CN"
                            );
                            if let Ok(cat_items) = am_api::fetch_am_paginated_data(
                                &cat_tracks_path,
                                utok.clone(),
                                Some(sf.clone()),
                                max_track_pages,
                                false,
                            )
                            .await
                            {
                                if cat_items.len() > raw_track_items.len() {
                                    raw_track_items = cat_items;
                                }
                            }
                        }
                    }

                    let root = meta_json.as_ref().and_then(|j| j.pointer("/data/0"));
                    let title = root
                        .and_then(|r| {
                            r.pointer("/attributes/name")
                                .or_else(|| r.pointer("/relationships/catalog/data/0/attributes/name"))
                        })
                        .and_then(Value::as_str)
                        .unwrap_or(&title_hint)
                        .to_string();
                    let subtitle = root
                        .and_then(|r| {
                            r.pointer("/attributes/artistName")
                                .or_else(|| r.pointer("/attributes/curatorName"))
                                .or_else(|| {
                                    r.pointer("/relationships/catalog/data/0/attributes/curatorName")
                                })
                                .or_else(|| {
                                    r.pointer("/relationships/catalog/data/0/attributes/artistName")
                                })
                        })
                        .and_then(Value::as_str)
                        .unwrap_or("资料库")
                        .to_string();
                    let description = root
                        .and_then(|r| {
                            r.pointer("/attributes/description/standard")
                                .or_else(|| {
                                    r.pointer("/relationships/catalog/data/0/attributes/description/standard")
                                })
                        })
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    let artwork_url = root
                        .and_then(|r| {
                            r.pointer("/attributes/artwork/url")
                                .or_else(|| {
                                    r.pointer("/relationships/catalog/data/0/attributes/artwork/url")
                                })
                        })
                        .and_then(Value::as_str)
                        .map(|u| format_artwork_template(u, 600));

                    let is_album = kind == "library-albums";
                    let fb_album = is_album.then_some(title.as_str());
                    let fb_art = if is_album { artwork_url.as_deref() } else { None };
                    let tracks: Vec<AgentTrackInput> = raw_track_items
                        .iter()
                        .filter_map(|t| parse_track_from_am_json(t, fb_album, fb_art))
                        .collect();

                    Ok(ContainerDetailData {
                        id,
                        kind,
                        title,
                        subtitle,
                        description,
                        artwork_url,
                        motion_video_url,
                        tracks,
                        related_albums: Vec::new(),
                        release_sections: Vec::new(),
                    })
                } else {
                    let path = format!(
                        "v1/catalog/{sf}/{kind}/{id}?include=tracks&extend=audioTraits,editorialVideo&l=zh-Hans-CN"
                    );
                    let json = am_api::fetch_am_api(path, utok.clone(), None, Some(sf.clone())).await?;
                    let root = json
                        .pointer("/data/0")
                        .ok_or_else(|| "未找到该专辑或播放列表".to_string())?;
                    let title = root
                        .pointer("/attributes/name")
                        .and_then(Value::as_str)
                        .unwrap_or(&title_hint)
                        .to_string();
                    let subtitle = root
                        .pointer("/attributes/artistName")
                        .or_else(|| root.pointer("/attributes/curatorName"))
                        .and_then(Value::as_str)
                        .unwrap_or("Apple Music")
                        .to_string();
                    let description = root
                        .pointer("/attributes/editorialNotes/short")
                        .or_else(|| root.pointer("/attributes/editorialNotes/standard"))
                        .or_else(|| root.pointer("/attributes/description/short"))
                        .or_else(|| root.pointer("/attributes/description/standard"))
                        .and_then(Value::as_str)
                        .map(strip_html_tags)
                        .unwrap_or_default();
                    let artwork_url = root
                        .pointer("/attributes/artwork/url")
                        .and_then(Value::as_str)
                        .map(|u| format_artwork_template(u, 600));
                    let motion_video_url = root
                        .get("attributes")
                        .and_then(am_api::extract_editorial_motion_video_from_attrs);

                    let max_track_pages = if kind.contains("playlist") {
                        am_api::DEFAULT_PLAYLIST_MAX_PAGES
                    } else {
                        20
                    };
                    let all_track_items = am_api::fetch_catalog_container_remaining_tracks(
                        &sf,
                        &kind,
                        &id,
                        root,
                        utok,
                        max_track_pages,
                    )
                    .await;
                    let is_album = kind.contains("album");
                    let fb_album = is_album.then_some(title.as_str());
                    let fb_art = if is_album { artwork_url.as_deref() } else { None };
                    let tracks: Vec<AgentTrackInput> = all_track_items
                        .iter()
                        .filter_map(|t| parse_track_from_am_json(t, fb_album, fb_art))
                        .collect();

                    Ok(ContainerDetailData {
                        id,
                        kind,
                        title,
                        subtitle,
                        description,
                        artwork_url,
                        motion_video_url,
                        tracks,
                        related_albums: Vec::new(),
                        release_sections: Vec::new(),
                    })
                }
    }

    pub fn refresh_devices_and_prefs(&self, connect_agent: bool) {
        let tx = self.tx.clone();
        let hwnd = self.wake_hwnd;
        self.rt.spawn(async move {
            if let Ok(Ok(devs)) = tokio::task::spawn_blocking(audio_viz::list_output_devices).await {
                let _ = tx.send(AsyncMsg::DevicesLoaded(devs));
            }
            if let Ok(st) = tokio::task::spawn_blocking(am_agent::get_agent_status).await {
                let _ = tx.send(AsyncMsg::AgentStatusUpdated(st));
            }
            if let Ok(Ok(p)) =
                tokio::task::spawn_blocking(move || am_agent::get_audio_prefs(connect_agent)).await
            {
                let _ = tx.send(AsyncMsg::AudioPrefsLoaded(p));
            }
            if let Ok(b) = tokio::task::spawn_blocking(|| {
                let _ = binaural_dsp::refresh_binaural_can_enable();
                binaural_dsp::get_binaural_status()
            })
            .await
            {
                let _ = tx.send(AsyncMsg::BinauralUpdated(b));
            }
            Self::post_ui_wake(hwnd);
        });
    }

    pub fn refresh_drm_health_async(&self, show_banner: bool) {
        let tx = self.tx.clone();
        let hwnd = self.wake_hwnd;
        self.rt.spawn(async move {
            let report = tokio::task::spawn_blocking(drm_fix::check_apple_music_drm_health)
                .await
                .unwrap_or_default();
            let banner = if show_banner {
                Some((report.summary.clone(), !report.healthy))
            } else {
                None
            };
            let _ = tx.send(AsyncMsg::DrmDiagUpdated { report, banner });
            Self::post_ui_wake(hwnd);
        });
    }

    pub fn refresh_amp_compat_async(&self, show_banner: bool) {
        if self.wake_hwnd == 0 {
            return;
        }
        let tx = self.tx.clone();
        let hwnd = self.wake_hwnd;
        self.rt.spawn(async move {
            let report = tokio::task::spawn_blocking(|| {
                if am_agent::is_agent_connected() {
                    am_agent::get_compat_report()
                } else {
                    amp_compat::detect_and_resolve_offline()
                }
            })
            .await
            .unwrap_or_else(|_| amp_compat::detect_and_resolve_offline());
            let banner = if show_banner {
                Some(Self::format_amp_compat_verify_banner(&report))
            } else {
                None
            };
            let _ = tx.send(AsyncMsg::AmpCompatUpdated { report, banner });
            Self::post_ui_wake(hwnd);
        });
    }

    pub fn navigate_to(&mut self, next: PageRoute) {
        self.navigate_to_internal(next, true);
    }

    pub(in crate::app_ui) fn navigate_to_internal(&mut self, next: PageRoute, record_history: bool) {
        self.narrow_sidebar_overlay_open = false;
        if next == PageRoute::Settings && self.request_settings_window(None) {
            return;
        }
        if self.route == next {
            // Clicking sidebar `设置` while inside a Settings sub-page cleanly pops back to Settings Home.
            if record_history && !self.minimal_mode && next == PageRoute::Settings {
                if self.settings_nav.navigate_root(
                    &mut self.scroll_y,
                    &mut self.scroll_target_y,
                    &mut self.scroll_vel_y,
                    self.settings.reduce_motion,
                ) {
                    self.backdrop_fp.valid = false;
                }
                return;
            }
            // Clicking sidebar `专辑` again while already on Albums toggles Cover Flow.
            // (On Bilibili, `LibAlbums` displays the chronological `动态` feed, not albums.)
            if record_history
                && !self.minimal_mode
                && next == PageRoute::LibAlbums
                && self.settings.playback_backend != PlaybackBackend::Bilibili
            {
                self.albums_cover_flow = !self.albums_cover_flow;
                if self.albums_cover_flow {
                    let count = self.lib_cards.get("albums").map(|v| v.len()).unwrap_or(0);
                    let max_i = count.saturating_sub(1) as i32;
                    self.cover_flow_target = self.cover_flow_target.clamp(0, max_i);
                    self.cover_flow_index = self.cover_flow_target as f32;
                }
            }
            // Clicking / double-clicking sidebar `所有播放列表` while on All Playlists toggles Playlists Cover Flow.
            if record_history && !self.minimal_mode && next == PageRoute::LibPlaylists {
                self.playlists_cover_flow = !self.playlists_cover_flow;
                if self.playlists_cover_flow {
                    let count = self.playlist_cover_flow_count();
                    let max_i = count.saturating_sub(1) as i32;
                    self.playlists_cover_flow_target =
                        self.playlists_cover_flow_target.clamp(0, max_i);
                    self.playlists_cover_flow_index = self.playlists_cover_flow_target as f32;
                }
            }
            return;
        }
        let was_on_detail = matches!(self.route, PageRoute::ContainerDetail { .. });
        self.cache_current_detail_for_history();
        self.abort_hover_detail_prefetch();
        if !matches!(&next, PageRoute::ContainerDetail { .. }) {
            self.abort_pending_detail_fetch();
            self.detail_req_seq = self.detail_req_seq.wrapping_add(1);
            self.cover_launch_anim = None;
            self.cover_return_anim = None;
            self.artist_release_tab = 0;
            self.detail_sort_mode = DetailSortMode::default();
            self.detail_desc_scroll_y = 0.0;
            self.detail_desc_scroll_target_y = 0.0;
            self.detail_desc_scroll_vel_y = 0.0;
            self.detail_desc_max_scroll_y = 0.0;
            if let Some(ref mut ab) = self.album_bg_expand {
                if !self.settings.reduce_motion && self.album_bg_expand_spring.value > 0.02 {
                    ab.is_closing = true;
                    ab.underlay_palette = None;
                    ab.palette_transitioning = false;
                    self.album_bg_expand_spring.mass = 1.0;
                    self.album_bg_expand_spring.stiffness = 380.0;
                    self.album_bg_expand_spring.damping = 39.0;
                    self.album_bg_expand_spring.target = 0.0;
                } else {
                    self.album_bg_expand = None;
                    self.album_bg_expand_spring.snap(0.0);
                }
            }
        } else if let PageRoute::ContainerDetail { ref kind, ref id, .. } = next {
            self.artist_release_tab = 0;
            self.sync_detail_sort_for_container(kind, id);
            self.cover_return_anim = None;
            if self
                .cover_launch_anim
                .as_ref()
                .is_some_and(|a| &a.target_id != id)
            {
                self.cover_launch_anim = None;
            }
            if self
                .album_bg_expand
                .as_ref()
                .is_none_or(|a| &a.target_id != id || a.is_closing)
            {
                let sb_w = if self.settings.sidebar_collapsed
                    || self.last_win_w < Theme::SIDEBAR_AUTO_COLLAPSE_WIDTH
                {
                    0.0
                } else {
                    Theme::SIDEBAR_WIDTH
                };
                let prev_pal = if was_on_detail {
                    self.album_bg_expand
                        .as_ref()
                        .filter(|a| !a.is_closing)
                        .map(|a| a.palette)
                } else {
                    None
                };
                let art_hint = if self.pending_detail_id == *id {
                    self.pending_detail_artwork.clone()
                } else {
                    self.sidebar_playlists
                        .iter()
                        .find(|p| p.id == *id)
                        .and_then(|p| p.artwork_url.clone())
                };
                let default_pal = [
                    Color::rgb(44, 34, 54),
                    Color::rgb(64, 44, 78),
                    Color::rgb(30, 26, 40),
                    Color::rgb(82, 54, 96),
                ];
                self.album_bg_expand = Some(AlbumBgExpandState {
                    target_id: id.clone(),
                    artwork_url: art_hint,
                    origin_rect: RectF::new(sb_w + 32.0, 62.0, 228.0, 228.0),
                    origin_radius: 14.0,
                    origin_from_card: false,
                    palette: prev_pal.unwrap_or(default_pal),
                    palette_resolved: prev_pal.is_some(),
                    underlay_palette: None,
                    palette_transitioning: false,
                    is_closing: false,
                });
                if was_on_detail || self.settings.reduce_motion {
                    // Sidebar / non-card switch while already on a ContainerDetail view:
                    // keep full backdrop settled (`expand_t = 1.0`) and smoothly crossfade colors
                    // instead of replaying a card-expand animation.
                    self.album_bg_expand_spring.snap(1.0);
                } else {
                    self.album_bg_expand_spring = lyrics::Spring1D::new(0.0, 1.0, 320.0, 34.0);
                    self.album_bg_expand_spring.target = 1.0;
                }
            }
        }
        if next != PageRoute::LibAlbums {
            self.albums_cover_flow = false;
        }
        if next != PageRoute::LibPlaylists {
            self.playlists_cover_flow = false;
        }
        if next != PageRoute::Settings && self.settings_hwnd == 0 {
            self.settings_scroll_to_compat_diag = false;
            self.settings_scroll_to_local_nas = false;
            if self.recording_global_hotkey.take().is_some() && self.wake_hwnd != 0 {
                Self::post_win_msg(self.wake_hwnd, WM_APP_SYNC_GLOBAL_HOTKEYS);
            }
            self.settings_nav.on_leave_settings();
        } else if record_history && next == PageRoute::Settings {
            self.settings_nav.reset_to_root_instant();
        }
        if next != PageRoute::LocalMusic {
            self.local_filter_focused = false;
            self.local_more_menu_open = false;
            self.local_batch.active = false;
            self.local_batch.selected_ids.clear();
            self.local_batch.playlist_menu_open = false;
            self.local_anim.batch_t = 0.0;
            self.local_anim.more_popover_t = 0.0;
            self.local_anim.search_focus_t = 0.0;
            self.local_anim.search_w_init = false;
        }
        if self.is_aggressive_memory_trim_enabled() {
            self.pending_route_mem_trim = true;
        }
        let new_art_epoch = self
            .art_epoch
            .fetch_add(1, std::sync::atomic::Ordering::AcqRel)
            .wrapping_add(1);
        let keep_stem = self
            .pending_detail_artwork
            .as_deref()
            .filter(|u| !u.is_empty())
            .map(|u| am_api::artwork_canonical_stem_ref(u).to_string());
        // Drop stale off-route non-hero decodes immediately, while preserving clicked-card artwork
        // across route switches so non-AM album/playlist transitions never flash blank!
        self.pending_art_uploads.retain_mut(|(_, u, hero, ep, _)| {
            if *hero {
                true
            } else if keep_stem
                .as_deref()
                .is_some_and(|ks| am_api::artwork_canonical_stem_ref(u) == ks)
            {
                *ep = new_art_epoch;
                true
            } else {
                false
            }
        });
        self.pending_art_bytes.retain(|(u, hero, _)| {
            *hero
                || keep_stem
                    .as_deref()
                    .is_some_and(|ks| am_api::artwork_canonical_stem_ref(u) == ks)
        });
        self.last_visible_playing_row_rect = None;
        self.last_detail_hero_rect = None;
        let prev_scroll_y = self.scroll_y.max(0.0);
        let prev = std::mem::replace(&mut self.route, next.clone());
        if record_history {
            let prev_entry = NavHistoryEntry {
                route: prev,
                scroll_y: prev_scroll_y,
            };
            if let Some(last) = self.nav_history.last_mut() {
                if last.route == prev_entry.route {
                    last.scroll_y = prev_entry.scroll_y;
                } else {
                    self.nav_history.push(prev_entry);
                }
            } else {
                self.nav_history.push(prev_entry);
            }
            while self.nav_history.len() > 24 {
                self.nav_history.remove(0);
            }
            self.scroll_y = 0.0;
            self.scroll_target_y = 0.0;
            self.scroll_vel_y = 0.0;
        }
        self.route_trans = if self.settings.reduce_motion { 1.0 } else { 0.0 };
        self.route_trans_dir = 1.0;
        self.page_scrollbar.reset_for_route(self.scroll_y);
        self.alpha_index.reset_for_route();
        self.detail_load_fx.reset();
        self.show_lyrics_overlay = false;
        self.show_queue_popover = false;
        self.show_more_popover = false;
        self.show_output_device_popover = false;
        self.context_menu = None;
        if let Some(ap) = self.artist_picker_modal.take() {
            self.closing_artist_picker_modal = Some(ap);
        }
        self.sync_fullscreen_eligibility();
        if self.transfer_modal.as_ref().is_some_and(|m| !m.running) {
            self.closing_transfer_modal = self.transfer_modal.take();
        }
        if let PageRoute::ContainerDetail {
            ref id,
            ref title_hint,
            ..
        } = next
        {
            if self.pending_detail_id != *id {
                self.pending_detail_id = id.clone();
                self.pending_detail_title = title_hint.clone();
                self.pending_detail_artwork = self
                    .sidebar_playlists
                    .iter()
                    .find(|p| p.id == *id)
                    .and_then(|p| p.artwork_url.clone());
                self.pending_detail_motion_url = None;
            }
        }
        self.update_viz_subscription();

        let be = self.settings.playback_backend;
        let cache_on = self.settings.page_cache_enabled;
        match &next {
            PageRoute::Home | PageRoute::Browse => {
                let rkey = if next == PageRoute::Browse { "browse" } else { "home" };
                let has_data = if next == PageRoute::Browse {
                    !self.browse_shelves.is_empty() || !self.home_albums.is_empty()
                } else {
                    !self.home_shelves.is_empty() || !self.home_albums.is_empty()
                };
                let is_fresh = cache_on
                    && has_data
                    && self
                        .lib_route_fetched_at
                        .get(&Self::lib_route_cache_key(be, rkey))
                        .is_some_and(|t| t.elapsed().as_secs() < Self::SWR_FRESH_TTL_SECS);
                if !is_fresh
                    && (!has_data
                        || !cache_on
                        || self
                            .lib_route_fetched_at
                            .get(&Self::lib_route_cache_key(be, rkey))
                            .is_some_and(|t| t.elapsed().as_secs() >= Self::SWR_FRESH_TTL_SECS))
                {
                    self.fetch_home_charts();
                }
            }
            PageRoute::Radio => {
                let has_data = !self.radio_shelves.is_empty() || !self.radio_cards.is_empty();
                let is_fresh = cache_on
                    && has_data
                    && self
                        .lib_route_fetched_at
                        .get(&Self::lib_route_cache_key(be, "radio"))
                        .is_some_and(|t| t.elapsed().as_secs() < Self::SWR_FRESH_TTL_SECS);
                if !is_fresh {
                    self.fetch_radio_mixes();
                }
            }
            PageRoute::LibRecent
            | PageRoute::LibArtists
            | PageRoute::LibAlbums
            | PageRoute::LibSongs
            | PageRoute::LibForYou
            | PageRoute::LibPlaylists => {
                let rkey = Self::route_to_lib_key(&next).unwrap_or("");
                let has_data = if next == PageRoute::LibSongs {
                    !self.lib_songs.is_empty()
                } else if next == PageRoute::LibRecent
                    && matches!(
                        be,
                        PlaybackBackend::NetEase
                            | PlaybackBackend::QQMusic
                            | PlaybackBackend::KuGou
                            | PlaybackBackend::Bilibili
                            | PlaybackBackend::Spotify
                    )
                {
                    !self.recent_history_bundle.recent_tracks.is_empty()
                        || !self.recent_history_bundle.recent_containers.is_empty()
                        || !self.recent_history_bundle.top_week.is_empty()
                        || !self.recent_history_bundle.top_all_time.is_empty()
                } else {
                    self.lib_cards.get(rkey).is_some_and(|v| !v.is_empty())
                };
                let is_fresh = cache_on
                    && has_data
                    && self
                        .lib_route_fetched_at
                        .get(&Self::lib_route_cache_key(be, rkey))
                        .is_some_and(|t| t.elapsed().as_secs() < Self::SWR_FRESH_TTL_SECS);
                if !is_fresh {
                    // If cached data exists but is stale (>120s), keep displaying it immediately
                    // while revalidating silently in the background!
                    self.fetch_library_route(&next);
                }
                if next == PageRoute::LibSongs && be.is_apple_music() {
                    self.refresh_am_auto_add_pending_count_async();
                }
            }
            PageRoute::LibDownloads => {
                self.fetch_library_route(&next);
                self.refresh_am_auto_add_pending_count_async();
            }
            PageRoute::LocalMusic => {
                if self.local_songs.is_empty()
                    && !self.settings.local_sources.is_empty()
                    && !self.local_scanning
                {
                    self.scan_local_library(false);
                }
            }
            PageRoute::ContainerDetail {
                kind,
                id,
                title_hint,
            } => {
                self.fetch_container_detail(kind.clone(), id.clone(), title_hint.clone());
            }
            PageRoute::Settings => {
                self.refresh_devices_and_prefs(false);
                self.refresh_drm_health_async(false);
                self.refresh_amp_compat_async(false);
                if self.recent_playback_mismatches.is_empty() {
                    let existing = am_agent::recent_playback_mismatches();
                    if !existing.is_empty() {
                        self.recent_playback_mismatches = existing;
                    }
                }
            }
            PageRoute::Visualizer => {
                self.refresh_devices_and_prefs(false);
            }
            PageRoute::Search => {}
        }
    }

    /// Triggers a fresh detail fetch for `route` without pushing to `nav_history`.
    /// Used when Back navigation lands on a detail route whose snapshot missed both
    /// `detail_history_cache` and `detail_mem_cache`.
    pub(in crate::app_ui) fn reload_detail_for_route(&mut self, route: &PageRoute) {
        if let PageRoute::ContainerDetail {
            kind,
            id,
            title_hint,
        } = route
        {
            self.pending_detail_id = id.clone();
            self.pending_detail_title = title_hint.clone();
            self.pending_detail_artwork = self
                .sidebar_playlists
                .iter()
                .find(|p| p.id == *id)
                .and_then(|p| p.artwork_url.clone());
            self.pending_detail_motion_url = None;
            self.detail_data = None;
            self.detail_data_rev = self.detail_data_rev.wrapping_add(1);
            self.fetch_container_detail(kind.clone(), id.clone(), title_hint.clone());
        }
    }

    /// Unified back-navigation entry point for mouse `XBUTTON1` (`WM_XBUTTONUP`) and `Alt+Left`.
    /// Priority order:
    /// 1. Any blocking modal open -> `false` (never navigate underneath a modal)
    /// 2. Lyrics overlay open -> close lyrics overlay and return `true`
    /// 3. Minimal Mode active -> execute `MinimalNavigateBack` if `minimal_nav_stack.len() > 1`, else `false`
    /// 4. Main window -> execute `UiAction::NavigateBack` if `!nav_history.is_empty()`, else `false`
    pub fn trigger_back_navigation(&mut self) -> bool {
        if self.close_prompt_open
            || self.artist_picker_modal.is_some()
            || self.update_modal.is_some()
            || self.whats_new_modal.is_some()
            || self.transfer_modal.is_some()
            || self.listen_together.modal_open
        {
            return false;
        }
        if self.show_lyrics_overlay {
            self.show_lyrics_overlay = false;
            self.show_queue_popover = false;
            self.show_more_popover = false;
            self.show_output_device_popover = false;
            self.context_menu = None;
            self.sync_fullscreen_eligibility();
            self.update_viz_subscription();
            return true;
        }
        if self.minimal_mode {
            if self.minimal_nav_stack.len() > 1 {
                self.execute_action(UiAction::MinimalNavigateBack);
                return true;
            }
            return false;
        }
        if self.route == PageRoute::Settings && self.settings_nav.active_subpage.is_some() {
            self.execute_action(UiAction::SettingsNavigateRoot);
            return true;
        }
        if !self.nav_history.is_empty() {
            self.execute_action(UiAction::NavigateBack);
            return true;
        }
        false
    }
}

/// Maximum concurrent detail requests during Apple Music background playlist sync.
pub(in crate::app_ui) const PLAYLIST_SYNC_CONCURRENCY: usize = 4;

/// Backend of the currently running background playlist sync (if any).
static ACTIVE_PLAYLIST_SYNC_BACKEND: once_cell::sync::Lazy<std::sync::Mutex<Option<PlaybackBackend>>> =
    once_cell::sync::Lazy::new(|| std::sync::Mutex::new(None));

/// True while `dispatch_background_playlist_sync` is fetching `v1/me/library/playlists` (and the
/// details after it) for `backend`.
pub(in crate::app_ui) fn playlist_sync_running_for(backend: PlaybackBackend) -> bool {
    *ACTIVE_PLAYLIST_SYNC_BACKEND
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        == Some(backend)
}

/// One playlist the background sync decided to (re)fetch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::app_ui) struct PlaylistSyncTarget {
    pub kind: String,
    pub id: String,
    pub title_hint: String,
    /// Remote `attributes.lastModifiedDate` from `v1/me/library/playlists`, when known.
    pub remote_lmd: Option<String>,
}

/// Extracts `id -> attributes.lastModifiedDate` from raw `v1/me/library/playlists` items.
pub(in crate::app_ui) fn extract_playlist_last_modified_map(items: &[Value]) -> HashMap<String, String> {
    let mut out = HashMap::with_capacity(items.len());
    for it in items {
        let Some(id) = it.get("id").and_then(Value::as_str).filter(|s| !s.is_empty()) else {
            continue;
        };
        if let Some(ts) = it
            .pointer("/attributes/lastModifiedDate")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            out.insert(id.to_string(), ts.to_string());
        }
    }
    out
}

/// Incremental diff: keeps only playlists whose remote `lastModifiedDate` is unknown, differs from
/// the cached value, or whose cached copy has no tracks. Unchanged playlists produce 0 requests.
pub(in crate::app_ui) fn select_playlists_needing_sync(
    targets: Vec<(String, String, String)>,
    remote_lmd: &HashMap<String, String>,
    cached: &HashMap<String, (Option<String>, bool)>,
) -> Vec<PlaylistSyncTarget> {
    targets
        .into_iter()
        .filter_map(|(kind, id, title_hint)| {
            let remote = remote_lmd.get(&id).cloned();
            let unchanged = match (remote.as_deref(), cached.get(&id)) {
                (Some(r), Some((Some(c), true))) => r == c,
                _ => false,
            };
            if unchanged {
                None
            } else {
                Some(PlaylistSyncTarget {
                    kind,
                    id,
                    title_hint,
                    remote_lmd: remote,
                })
            }
        })
        .collect()
}

#[cfg(test)]
mod playlist_sync_diff_tests {
    use super::*;

    fn t(id: &str) -> (String, String, String) {
        ("library-playlists".to_string(), id.to_string(), format!("T {id}"))
    }

    #[test]
    fn extract_lmd_map_reads_attributes() {
        let items = vec![
            serde_json::json!({"id": "p.A", "attributes": {"name": "A", "lastModifiedDate": "2026-01-01T00:00:00Z"}}),
            serde_json::json!({"id": "p.B", "attributes": {"name": "B"}}),
            serde_json::json!({"attributes": {"lastModifiedDate": "x"}}),
        ];
        let m = extract_playlist_last_modified_map(&items);
        assert_eq!(m.len(), 1);
        assert_eq!(m.get("p.A").map(String::as_str), Some("2026-01-01T00:00:00Z"));
    }

    #[test]
    fn unchanged_playlists_yield_zero_fetches() {
        let remote: HashMap<String, String> = [
            ("p.A".to_string(), "ts1".to_string()),
            ("p.B".to_string(), "ts2".to_string()),
        ]
        .into_iter()
        .collect();
        let cached: HashMap<String, (Option<String>, bool)> = [
            ("p.A".to_string(), (Some("ts1".to_string()), true)),
            ("p.B".to_string(), (Some("ts2".to_string()), true)),
        ]
        .into_iter()
        .collect();
        let out = select_playlists_needing_sync(vec![t("p.A"), t("p.B")], &remote, &cached);
        assert!(out.is_empty(), "no playlist changed -> 0 detail requests");
    }

    #[test]
    fn selects_only_modified_uncached_or_trackless() {
        let remote: HashMap<String, String> = [
            ("p.Same".to_string(), "ts1".to_string()),
            ("p.Changed".to_string(), "ts-new".to_string()),
            ("p.New".to_string(), "ts3".to_string()),
            ("p.Empty".to_string(), "ts4".to_string()),
            ("p.Legacy".to_string(), "ts5".to_string()),
        ]
        .into_iter()
        .collect();
        let cached: HashMap<String, (Option<String>, bool)> = [
            ("p.Same".to_string(), (Some("ts1".to_string()), true)),
            ("p.Changed".to_string(), (Some("ts-old".to_string()), true)),
            ("p.Empty".to_string(), (Some("ts4".to_string()), false)),
            ("p.Legacy".to_string(), (None, true)),
            ("p.NoRemote".to_string(), (Some("ts9".to_string()), true)),
        ]
        .into_iter()
        .collect();
        let out = select_playlists_needing_sync(
            vec![
                t("p.Same"),
                t("p.Changed"),
                t("p.New"),
                t("p.Empty"),
                t("p.Legacy"),
                t("p.NoRemote"),
            ],
            &remote,
            &cached,
        );
        let ids: Vec<&str> = out.iter().map(|x| x.id.as_str()).collect();
        assert_eq!(ids, vec!["p.Changed", "p.New", "p.Empty", "p.Legacy", "p.NoRemote"]);
        assert_eq!(out[0].remote_lmd.as_deref(), Some("ts-new"));
        assert_eq!(out[4].remote_lmd, None);
    }
}
