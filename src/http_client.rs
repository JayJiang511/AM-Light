//! Centralized, isolation-policy-segmented `reqwest::Client` pools for AM-Light.
//!
//! Consolidates all production HTTP client builders into a single module while strictly
//! preserving isolation invariants:
//! - **Zero shared cookie jars**: every pool is stateless (no `.cookie_store(true)`).
//! - **Strict CDN zero-cookie isolation**: [`cdn_media`] is dedicated exclusively to audio/video/artwork
//!   CDN transfers and is never shared with authenticated API pools.
//! - **Localhost CDP isolation**: [`local_cdp`] explicitly sets `.no_proxy()` so system proxies never
//!   intercept `127.0.0.1` Edge/Chrome DevTools RPC calls.
//! - **Manual redirect pools**: [`browser_no_redirect`] and [`listen_together_no_redirect`] disable
//!   automatic redirects for QR-login cookie capture and short-link resolution.

use once_cell::sync::Lazy;
use std::sync::{Arc, RwLock};
use std::time::Duration;

pub const CHROME_DESKTOP_UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";
pub const SPOTIFY_EDGE_UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/141.0.0.0 Safari/537.36 Edg/141.0.0.0";
const LISTEN_TOGETHER_DESKTOP_UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36 NeteaseMusicDesktop/3.0.18.203152";
const LISTEN_TOGETHER_IOS_UA: &str = "Mozilla/5.0 (iPhone; CPU iPhone OS 17_0 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Mobile/15E148";

static BROWSER_API_POOL: Lazy<reqwest::Client> = Lazy::new(|| {
    reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(6))
        .timeout(Duration::from_secs(15))
        .pool_max_idle_per_host(24)
        .tcp_nodelay(true)
        .user_agent(CHROME_DESKTOP_UA)
        .build()
        .expect("browser api http client")
});

static BROWSER_NO_REDIRECT_POOL: Lazy<reqwest::Client> = Lazy::new(|| {
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(5))
        .timeout(Duration::from_secs(12))
        .tcp_nodelay(true)
        .user_agent(CHROME_DESKTOP_UA)
        .build()
        .expect("browser no-redirect http client")
});

static SPOTIFY_API_POOL: Lazy<reqwest::Client> = Lazy::new(|| {
    reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(6))
        .timeout(Duration::from_secs(18))
        .pool_max_idle_per_host(16)
        .tcp_nodelay(true)
        .user_agent(SPOTIFY_EDGE_UA)
        .build()
        .expect("spotify api http client")
});

/// Strictly isolated zero-cookie CDN pool for audio streams, motion artwork HLS/MP4, and media downloads.
static CDN_MEDIA_POOL: Lazy<reqwest::Client> = Lazy::new(|| {
    reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(10))
        .read_timeout(Duration::from_secs(20))
        .pool_max_idle_per_host(12)
        .tcp_nodelay(true)
        .user_agent(CHROME_DESKTOP_UA)
        .build()
        .expect("cdn media http client")
});

/// Strictly isolated zero-cookie Spotify CDN media pool (Edge UA, no session cookies).
static SPOTIFY_CDN_MEDIA_POOL: Lazy<reqwest::Client> = Lazy::new(|| {
    reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(6))
        .timeout(Duration::from_secs(20))
        .pool_max_idle_per_host(8)
        .tcp_nodelay(true)
        .user_agent(SPOTIFY_EDGE_UA)
        .build()
        .expect("spotify cdn http client")
});

static LOCAL_CDP_POOL: Lazy<Arc<reqwest::Client>> = Lazy::new(|| {
    reqwest::Client::builder()
        .timeout(Duration::from_secs(4))
        .no_proxy()
        .build()
        .expect("local cdp http client")
        .into()
});

static LONG_TRANSFER_POOL: Lazy<Arc<reqwest::Client>> = Lazy::new(|| {
    Arc::new(reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(90))
        .pool_max_idle_per_host(6)
        .tcp_nodelay(true)
        .user_agent(CHROME_DESKTOP_UA)
        .build()
        .expect("long transfer http client"))
});

static LOCAL_NAS_POOL: Lazy<reqwest::Client> = Lazy::new(|| {
    reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(8))
        .timeout(Duration::from_secs(20))
        .pool_max_idle_per_host(12)
        .tcp_nodelay(true)
        .user_agent(format!(
            "AM-Light/{} (Local-NAS-Client)",
            env!("CARGO_PKG_VERSION")
        ))
        .build()
        .expect("local nas http client")
});

static LISTEN_TOGETHER_POOL: Lazy<reqwest::Client> = Lazy::new(|| {
    reqwest::Client::builder()
        .timeout(Duration::from_secs(7))
        .pool_max_idle_per_host(12)
        .pool_idle_timeout(Duration::from_secs(90))
        .tcp_nodelay(true)
        .user_agent(LISTEN_TOGETHER_DESKTOP_UA)
        .build()
        .expect("listen together http client")
});

static LISTEN_TOGETHER_NO_REDIRECT_POOL: Lazy<reqwest::Client> = Lazy::new(|| {
    reqwest::Client::builder()
        .timeout(Duration::from_secs(5))
        .redirect(reqwest::redirect::Policy::none())
        .tcp_nodelay(true)
        .user_agent(LISTEN_TOGETHER_IOS_UA)
        .build()
        .expect("listen together redirect client")
});

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NetworkProxySettings {
    pub playback_enabled: bool,
    pub playback_url: String,
    pub update_enabled: bool,
    pub update_url: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ProxyRoute {
    enabled: bool,
    url: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ProxyPoolKey {
    playback: ProxyRoute,
}

struct PlaybackProxyPools {
    browser_api: Arc<reqwest::Client>,
    browser_no_redirect: Arc<reqwest::Client>,
    spotify_api: Arc<reqwest::Client>,
    cdn_media: Arc<reqwest::Client>,
    spotify_cdn_media: Arc<reqwest::Client>,
}

#[derive(Clone, Copy)]
pub enum PlaybackHttpPool {
    BrowserApi,
    BrowserNoRedirect,
    SpotifyApi,
}

pub struct ProxyAwareClient(PlaybackHttpPool);

impl ProxyAwareClient {
    pub const fn browser_api() -> Self {
        Self(PlaybackHttpPool::BrowserApi)
    }

    pub const fn browser_no_redirect() -> Self {
        Self(PlaybackHttpPool::BrowserNoRedirect)
    }

    pub const fn spotify_api() -> Self {
        Self(PlaybackHttpPool::SpotifyApi)
    }

    fn client(&self) -> Arc<reqwest::Client> {
        match self.0 {
            PlaybackHttpPool::BrowserApi => browser_api(),
            PlaybackHttpPool::BrowserNoRedirect => browser_no_redirect(),
            PlaybackHttpPool::SpotifyApi => spotify_api(),
        }
    }

    pub fn get<U: reqwest::IntoUrl>(&self, url: U) -> reqwest::RequestBuilder {
        self.client().get(url)
    }

    pub fn post<U: reqwest::IntoUrl>(&self, url: U) -> reqwest::RequestBuilder {
        self.client().post(url)
    }

    pub fn request<U: reqwest::IntoUrl>(
        &self,
        method: reqwest::Method,
        url: U,
    ) -> reqwest::RequestBuilder {
        self.client().request(method, url)
    }
}

static NETWORK_PROXY_SETTINGS: Lazy<RwLock<NetworkProxySettings>> =
    Lazy::new(|| RwLock::new(NetworkProxySettings::default()));
static PLAYBACK_PROXY_POOLS: Lazy<RwLock<Option<(ProxyPoolKey, PlaybackProxyPools)>>> =
    Lazy::new(|| RwLock::new(None));
static UPDATER_POOL: Lazy<RwLock<Option<(ProxyRoute, Arc<reqwest::Client>)>>> =
    Lazy::new(|| RwLock::new(None));

/// Replaces both independently configured routes after validating any enabled proxy address.
pub fn configure_network_proxies(settings: NetworkProxySettings) -> Result<(), String> {
    validate_network_proxies(&settings)?;

    let mut current = NETWORK_PROXY_SETTINGS
        .write()
        .map_err(|_| "网络代理设置锁已损坏".to_string())?;
    let playback_changed = current.playback_enabled != settings.playback_enabled
        || current.playback_url != settings.playback_url;
    let update_changed = current.update_enabled != settings.update_enabled
        || current.update_url != settings.update_url;
    if !playback_changed && !update_changed {
        return Ok(());
    }
    *current = settings;
    drop(current);
    if playback_changed {
        *PLAYBACK_PROXY_POOLS
            .write()
            .map_err(|_| "播放网络连接池锁已损坏".to_string())? = None;
    }
    if update_changed {
        *UPDATER_POOL
            .write()
            .map_err(|_| "更新网络连接池锁已损坏".to_string())? = None;
    }
    Ok(())
}

pub fn validate_network_proxies(settings: &NetworkProxySettings) -> Result<(), String> {
    proxy_for(settings.playback_enabled, &settings.playback_url)?;
    proxy_for(settings.update_enabled, &settings.update_url)?;
    Ok(())
}

fn proxy_for(enabled: bool, url: &str) -> Result<Option<reqwest::Proxy>, String> {
    if !enabled {
        return Ok(None);
    }
    let url = url.trim();
    if url.is_empty() {
        return Err(crate::i18n::translate_ui_text("请先填写代理服务器地址").into_owned());
    }
    let parsed = url::Url::parse(url).map_err(|e| {
        crate::i18n::translate_ui_text(&format!("代理服务器地址无效: {e}")).into_owned()
    })?;
    if !matches!(parsed.scheme(), "http" | "https") || parsed.host_str().is_none() {
        return Err(
            crate::i18n::translate_ui_text("代理服务器地址仅支持 HTTP 或 HTTPS URL")
                .into_owned(),
        );
    }
    reqwest::Proxy::all(url)
        .map(Some)
        .map_err(|e| format!("代理服务器地址无效: {e}"))
}

fn builder_with_proxy(
    builder: reqwest::ClientBuilder,
    route: &ProxyRoute,
) -> Result<reqwest::ClientBuilder, String> {
    match proxy_for(route.enabled, &route.url)? {
        Some(proxy) => Ok(builder.proxy(proxy)),
        None => Ok(builder),
    }
}

fn playback_proxy_pools() -> Result<Option<PlaybackProxyPools>, String> {
    let settings = NETWORK_PROXY_SETTINGS
        .read()
        .map_err(|_| "网络代理设置锁已损坏".to_string())?
        .clone();
    if !settings.playback_enabled {
        return Ok(None);
    }
    let key = ProxyPoolKey {
        playback: ProxyRoute {
            enabled: settings.playback_enabled,
            url: settings.playback_url,
        },
    };
    if let Some((cached_key, pools)) = PLAYBACK_PROXY_POOLS
        .read()
        .map_err(|_| "播放网络连接池锁已损坏".to_string())?
        .as_ref()
    {
        if cached_key == &key {
            return Ok(Some(PlaybackProxyPools {
                browser_api: Arc::clone(&pools.browser_api),
                browser_no_redirect: Arc::clone(&pools.browser_no_redirect),
                spotify_api: Arc::clone(&pools.spotify_api),
                cdn_media: Arc::clone(&pools.cdn_media),
                spotify_cdn_media: Arc::clone(&pools.spotify_cdn_media),
            }));
        }
    }

    let route = &key.playback;
    let browser_api = builder_with_proxy(
        reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(6))
            .timeout(Duration::from_secs(15))
            .pool_max_idle_per_host(24)
            .tcp_nodelay(true)
            .user_agent(CHROME_DESKTOP_UA),
        route,
    )?
    .build()
    .map_err(|e| format!("创建播放 API HTTP 客户端失败: {e}"))?;
    let browser_no_redirect = builder_with_proxy(
        reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(12))
            .tcp_nodelay(true)
            .user_agent(CHROME_DESKTOP_UA),
        route,
    )?
    .build()
    .map_err(|e| format!("创建播放登录 HTTP 客户端失败: {e}"))?;
    let spotify_api = builder_with_proxy(
        reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(6))
            .timeout(Duration::from_secs(18))
            .pool_max_idle_per_host(16)
            .tcp_nodelay(true)
            .user_agent(SPOTIFY_EDGE_UA),
        route,
    )?
    .build()
    .map_err(|e| format!("创建 Spotify API HTTP 客户端失败: {e}"))?;
    let cdn_media = builder_with_proxy(
        reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(10))
            .read_timeout(Duration::from_secs(20))
            .pool_max_idle_per_host(12)
            .tcp_nodelay(true)
            .user_agent(CHROME_DESKTOP_UA),
        route,
    )?
    .build()
    .map_err(|e| format!("创建播放 CDN HTTP 客户端失败: {e}"))?;
    let spotify_cdn_media = builder_with_proxy(
        reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(6))
            .timeout(Duration::from_secs(20))
            .pool_max_idle_per_host(8)
            .tcp_nodelay(true)
            .user_agent(SPOTIFY_EDGE_UA),
        route,
    )?
    .build()
    .map_err(|e| format!("创建 Spotify CDN HTTP 客户端失败: {e}"))?;

    let pools = PlaybackProxyPools {
        browser_api: Arc::new(browser_api),
        browser_no_redirect: Arc::new(browser_no_redirect),
        spotify_api: Arc::new(spotify_api),
        cdn_media: Arc::new(cdn_media),
        spotify_cdn_media: Arc::new(spotify_cdn_media),
    };
    *PLAYBACK_PROXY_POOLS
        .write()
        .map_err(|_| "播放网络连接池锁已损坏".to_string())? = Some((key, PlaybackProxyPools {
        browser_api: Arc::clone(&pools.browser_api),
        browser_no_redirect: Arc::clone(&pools.browser_no_redirect),
        spotify_api: Arc::clone(&pools.spotify_api),
        cdn_media: Arc::clone(&pools.cdn_media),
        spotify_cdn_media: Arc::clone(&pools.spotify_cdn_media),
    }));
    Ok(Some(pools))
}

#[inline]
pub fn browser_api() -> Arc<reqwest::Client> {
    playback_proxy_pools()
        .ok()
        .flatten()
        .map(|pools| pools.browser_api)
        .unwrap_or_else(|| Arc::new(BROWSER_API_POOL.clone()))
}

#[inline]
pub fn browser_no_redirect() -> Arc<reqwest::Client> {
    playback_proxy_pools()
        .ok()
        .flatten()
        .map(|pools| pools.browser_no_redirect)
        .unwrap_or_else(|| Arc::new(BROWSER_NO_REDIRECT_POOL.clone()))
}

#[inline]
pub fn spotify_api() -> Arc<reqwest::Client> {
    playback_proxy_pools()
        .ok()
        .flatten()
        .map(|pools| pools.spotify_api)
        .unwrap_or_else(|| Arc::new(SPOTIFY_API_POOL.clone()))
}

/// Zero-cookie isolated CDN client for streaming media & motion artwork downloads.
#[inline]
pub fn cdn_media() -> Arc<reqwest::Client> {
    playback_proxy_pools()
        .ok()
        .flatten()
        .map(|pools| pools.cdn_media)
        .unwrap_or_else(|| Arc::new(CDN_MEDIA_POOL.clone()))
}

/// Zero-cookie isolated Spotify CDN client for encrypted audio segment downloads.
#[inline]
pub fn spotify_cdn_media() -> Arc<reqwest::Client> {
    playback_proxy_pools()
        .ok()
        .flatten()
        .map(|pools| pools.spotify_cdn_media)
        .unwrap_or_else(|| Arc::new(SPOTIFY_CDN_MEDIA_POOL.clone()))
}

/// Localhost-only (`.no_proxy()`) client for Edge/Chrome DevTools Protocol RPC.
#[inline]
pub fn local_cdp() -> Arc<reqwest::Client> {
    Arc::clone(&LOCAL_CDP_POOL)
}

#[inline]
pub fn long_transfer() -> Arc<reqwest::Client> {
    Arc::clone(&LONG_TRANSFER_POOL)
}

#[inline]
pub fn local_nas() -> reqwest::Client {
    LOCAL_NAS_POOL.clone()
}

#[inline]
pub fn listen_together_api() -> reqwest::Client {
    LISTEN_TOGETHER_POOL.clone()
}

#[inline]
pub fn listen_together_no_redirect() -> reqwest::Client {
    LISTEN_TOGETHER_NO_REDIRECT_POOL.clone()
}

pub fn updater_client() -> Result<Arc<reqwest::Client>, String> {
    let settings = NETWORK_PROXY_SETTINGS
        .read()
        .map_err(|_| "网络代理设置锁已损坏".to_string())?
        .clone();
    let route = ProxyRoute {
        enabled: settings.update_enabled,
        url: settings.update_url,
    };
    if let Some((cached_route, client)) = UPDATER_POOL
        .read()
        .map_err(|_| "更新网络连接池锁已损坏".to_string())?
        .as_ref()
    {
        if cached_route == &route {
            return Ok(Arc::clone(client));
        }
    }
    let built = builder_with_proxy(reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(10))
        .pool_max_idle_per_host(4)
        .user_agent(format!("AM-Light/{}", env!("CARGO_PKG_VERSION"))), &route)?
        .build()
        .map_err(|e| format!("创建 HTTP 客户端失败: {e}"))?;
    let built = Arc::new(built);
    *UPDATER_POOL
        .write()
        .map_err(|_| "更新网络连接池锁已损坏".to_string())? = Some((route, Arc::clone(&built)));
    Ok(built)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    async fn serve_proxy_requests(listener: TcpListener, count: usize) -> Vec<String> {
        let mut requests = Vec::with_capacity(count);
        for _ in 0..count {
            let (mut stream, _) = listener.accept().await.expect("proxy accept");
            let mut request = [0u8; 4096];
            let read = stream.read(&mut request).await.expect("proxy request");
            stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok")
                .await
                .expect("proxy response");
            requests.push(String::from_utf8_lossy(&request[..read]).to_string());
        }
        requests
    }

    struct ResetProxySettings;

    impl Drop for ResetProxySettings {
        fn drop(&mut self) {
            let _ = configure_network_proxies(NetworkProxySettings::default());
        }
    }

    #[tokio::test]
    async fn playback_and_update_requests_use_their_own_proxy_routes() {
        let _reset = ResetProxySettings;
        let playback_listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("playback proxy listener");
        let update_listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("update proxy listener");
        let playback_addr = playback_listener.local_addr().expect("playback address");
        let update_addr = update_listener.local_addr().expect("update address");
        let playback_task = tokio::spawn(serve_proxy_requests(playback_listener, 2));
        let update_task = tokio::spawn(serve_proxy_requests(update_listener, 1));

        configure_network_proxies(NetworkProxySettings {
            playback_enabled: true,
            playback_url: format!("http://{playback_addr}"),
            update_enabled: true,
            update_url: format!("http://{update_addr}"),
        })
        .expect("valid independent proxy routes");

        let playback_response = browser_api()
            .get("http://media.invalid/song")
            .send()
            .await
            .expect("playback proxy response");
        assert!(playback_response.status().is_success());
        let audio_response = cdn_media()
            .get("http://audio.invalid/stream")
            .send()
            .await
            .expect("audio proxy response");
        assert!(audio_response.status().is_success());
        let update_response = updater_client()
            .expect("updater client")
            .get("http://updates.invalid/release")
            .send()
            .await
            .expect("update proxy response");
        assert!(update_response.status().is_success());
        let update_client_before_playback_change = updater_client().expect("cached updater client");
        configure_network_proxies(NetworkProxySettings {
            playback_enabled: false,
            playback_url: format!("http://{playback_addr}"),
            update_enabled: true,
            update_url: format!("http://{update_addr}"),
        })
        .expect("disable playback proxy without changing the update route");
        let update_client_after_playback_change =
            updater_client().expect("reused updater client");
        assert!(Arc::ptr_eq(
            &update_client_before_playback_change,
            &update_client_after_playback_change
        ));

        let playback_requests = playback_task.await.expect("playback proxy task");
        let update_requests = update_task.await.expect("update proxy task");
        assert!(playback_requests[0].starts_with("GET http://media.invalid/song "));
        assert!(playback_requests[1].starts_with("GET http://audio.invalid/stream "));
        assert!(update_requests[0].starts_with("GET http://updates.invalid/release "));

        let invalid = NetworkProxySettings {
            playback_enabled: true,
            playback_url: "file:///proxy".to_string(),
            update_enabled: false,
            update_url: String::new(),
        };
        assert!(validate_network_proxies(&invalid).is_err());
    }
}
