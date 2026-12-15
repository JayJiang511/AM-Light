//! Sandboxed QuickJS runtime for AM-Light Custom Audio Sources (`自定义音源`).
//!
//! Security & isolation guarantees:
//! - All invocations execute on the single resident QuickJS worker thread (`amlight-qjs-host`),
//!   with each cached script isolated inside its own QuickJS `Runtime` & `Context` (LRU-evicted
//!   and immediately evicted on timeout or OOM).
//! - Hard memory cap (`32 MiB`) via `Runtime::set_memory_limit` and stack cap (`512 KiB`).
//! - Hard wall-clock execution timeout (`12s` default) enforced by QuickJS's interrupt handler AND
//!   propagated into every bridged HTTP request timeout so runaway loops or stalled hosts cannot hang.
//! - Zero filesystem, environment, shell, child-process, or native addon primitives exposed to JS.
//! - Network bridge strictly validates `http://` and `https://` URLs only and caps response body size.

use base64::Engine as _;
use once_cell::sync::Lazy;
use rquickjs::{Ctx, Function, Promise, Value};
use serde::{Deserialize, Serialize};
use serde_json::Value as JsonValue;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use super::{CustomSourceFormat, CustomSourceMeta, CustomSourceTrack, ResolvedCustomAudio};

/// Maximum JS heap allocated per invocation (`32 MiB`).
pub const JS_MEMORY_LIMIT_BYTES: usize = 32 * 1024 * 1024;
/// Maximum JS call stack size (`512 KiB`).
pub const JS_MAX_STACK_BYTES: usize = 512 * 1024;
/// Default wall-clock execution timeout for any JS script invocation (`12s`).
pub const DEFAULT_JS_TIMEOUT: Duration = Duration::from_secs(12);
/// Maximum HTTP response body returned to a sandboxed JS script (`4 MiB`).
pub const MAX_JS_HTTP_RESPONSE_BYTES: usize = 4 * 1024 * 1024;
/// Maximum HTTP requests allowed in a single JS invocation.
pub(crate) const MAX_JS_HTTP_REQUESTS_PER_CALL: usize = 16;

pub(crate) static JS_HTTP_RUNTIME: Lazy<tokio::runtime::Runtime> = Lazy::new(|| {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .thread_name("amlight-qjs-http")
        .enable_all()
        .build()
        .expect("custom source http runtime")
});

#[derive(Clone, Debug, Deserialize)]
#[serde(default)]
struct JsHttpRequestPayload {
    url: String,
    method: String,
    headers: HashMap<String, String>,
    body: Option<String>,
    timeout_ms: Option<u64>,
}

impl Default for JsHttpRequestPayload {
    fn default() -> Self {
        Self {
            url: String::new(),
            method: "GET".to_string(),
            headers: HashMap::new(),
            body: None,
            timeout_ms: None,
        }
    }
}

#[derive(Clone, Debug, Serialize)]
struct JsHttpResponsePayload {
    ok: bool,
    status_code: u16,
    headers: HashMap<String, String>,
    body: String,
    error: Option<String>,
}

/// Validates that an outbound URL from a custom JS source uses `http://` or `https://`.
pub fn validate_http_url(raw: &str) -> Result<url::Url, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("URL 不能为空".to_string());
    }
    let parsed = url::Url::parse(trimmed).map_err(|e| format!("无效的 URL: {e}"))?;
    match parsed.scheme() {
        "http" | "https" => Ok(parsed),
        other => Err(format!("安全限制：仅允许 http/https 协议，拒绝 {other}://")),
    }
}

/// Parses JSDoc metadata tags (`@name`, `@description`, `@version`, `@author`, `@homepage`)
/// commonly placed in the leading block comment of LX Music `.js` scripts.
pub fn parse_jsdoc_header(script_code: &str) -> HashMap<String, String> {
    let mut map = HashMap::new();
    let trimmed = script_code.trim_start_matches('\u{feff}').trim_start();
    let comment_block = if let Some(start) = trimmed.find("/*") {
        if start < 512 {
            if let Some(end) = trimmed[start..].find("*/") {
                &trimmed[start..start + end]
            } else {
                ""
            }
        } else {
            ""
        }
    } else {
        ""
    };

    for line in comment_block.lines() {
        let cleaned = line.trim().trim_start_matches("/*").trim_start_matches('*').trim();
        if let Some(rest) = cleaned.strip_prefix('@') {
            let mut parts = rest.splitn(2, |c: char| c.is_whitespace());
            if let Some(key) = parts.next() {
                let k = key.trim().to_ascii_lowercase();
                let v = parts.next().unwrap_or("").trim().to_string();
                if !k.is_empty() && !v.is_empty() && !map.contains_key(&k) {
                    map.insert(k, v);
                }
            }
        }
    }
    map
}

// ============================================================================
// Pure-Rust Crypto Helpers (Zero extra crate dependencies)
// ============================================================================

pub(crate) fn bytes_to_hex_lower(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

pub(crate) fn hex_to_bytes(hex: &str) -> Result<Vec<u8>, String> {
    let clean: String = hex.chars().filter(|c| !c.is_whitespace()).collect();
    if !clean.len().is_multiple_of(2) {
        return Err("invalid hex length".to_string());
    }
    let mut out = Vec::with_capacity(clean.len() / 2);
    let bytes = clean.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let hi = (bytes[i] as char)
            .to_digit(16)
            .ok_or_else(|| "invalid hex digit".to_string())?;
        let lo = (bytes[i + 1] as char)
            .to_digit(16)
            .ok_or_else(|| "invalid hex digit".to_string())?;
        out.push(((hi << 4) | lo) as u8);
        i += 2;
    }
    Ok(out)
}

pub(crate) fn hmac_sha256_hex(key: &[u8], msg: &[u8]) -> String {
    let mut k_block = [0u8; 64];
    if key.len() > 64 {
        let hashed_hex = crate::updater::sha256_hex(key);
        if let Ok(hashed) = hex_to_bytes(&hashed_hex) {
            let n = hashed.len().min(64);
            k_block[..n].copy_from_slice(&hashed[..n]);
        }
    } else {
        k_block[..key.len()].copy_from_slice(key);
    }
    let mut ipad = Vec::with_capacity(64 + msg.len());
    for b in k_block {
        ipad.push(b ^ 0x36);
    }
    ipad.extend_from_slice(msg);
    let inner_hex = crate::updater::sha256_hex(&ipad);
    let inner_bytes = hex_to_bytes(&inner_hex).unwrap_or_default();

    let mut opad = Vec::with_capacity(64 + inner_bytes.len());
    for b in k_block {
        opad.push(b ^ 0x5c);
    }
    opad.extend_from_slice(&inner_bytes);
    crate::updater::sha256_hex(&opad)
}

pub(crate) fn random_bytes_buf(len: usize) -> Vec<u8> {
    let capped = len.min(4096);
    let mut out = vec![0u8; capped];
    #[cfg(target_os = "windows")]
    {
        use windows::Win32::Security::Cryptography::{
            BCryptGenRandom, BCRYPT_USE_SYSTEM_PREFERRED_RNG,
        };
        let status = unsafe {
            BCryptGenRandom(None, &mut out, BCRYPT_USE_SYSTEM_PREFERRED_RNG)
        };
        if status.is_ok() {
            return out;
        }
    }
    let mut state = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0x9e37_79b9_7f4a_7c15);
    for b in &mut out {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        *b = (state & 0xff) as u8;
    }
    out
}

/// Pure-Rust AES-128 ECB & CBC encryption with PKCS#7 padding (reusing `listen_together::aes128_ecb_encrypt_pkcs7`).
pub(crate) fn aes128_encrypt_bytes(data: &[u8], mode: &str, key: &[u8], iv: &[u8]) -> Result<Vec<u8>, String> {
    let mut k16 = [0u8; 16];
    let kn = key.len().min(16);
    k16[..kn].copy_from_slice(&key[..kn]);
    let mode_low = mode.trim().to_ascii_lowercase();
    if mode_low.contains("ecb") {
        Ok(crate::listen_together::aes128_ecb_encrypt_pkcs7(&k16, data))
    } else if mode_low.contains("cbc") {
        let mut iv16 = [0u8; 16];
        let ivn = iv.len().min(16);
        iv16[..ivn].copy_from_slice(&iv[..ivn]);
        let pad_len = 16 - (data.len() % 16);
        let mut padded = Vec::with_capacity(data.len() + pad_len);
        padded.extend_from_slice(data);
        padded.resize(data.len() + pad_len, pad_len as u8);

        let mut prev = iv16;
        let mut out = Vec::with_capacity(padded.len());
        for chunk in padded.chunks_exact(16) {
            let mut xored = [0u8; 16];
            for i in 0..16 {
                xored[i] = chunk[i] ^ prev[i];
            }
            // Encrypt single block with ECB (first 16 bytes of PKCS7-padded ECB of 16 bytes is exact 1-block AES!)
            let enc = crate::listen_together::aes128_ecb_encrypt_pkcs7(&k16, &xored);
            prev.copy_from_slice(&enc[..16]);
            out.extend_from_slice(&enc[..16]);
        }
        Ok(out)
    } else {
        Err(format!("不支持的 AES 模式: {mode}"))
    }
}

/// Pure-Rust AES-128 ECB & CBC decryption with PKCS#7 unpadding (reusing `am_import::aes128_decrypt_block`).
pub(crate) fn aes128_decrypt_bytes(
    data: &[u8],
    mode: &str,
    key: &[u8],
    iv: &[u8],
) -> Result<Vec<u8>, String> {
    if data.is_empty() || !data.len().is_multiple_of(16) {
        return Err("AES 密文长度必须是 16 字节的整数倍".to_string());
    }
    let mut k16 = [0u8; 16];
    let kn = key.len().min(16);
    k16[..kn].copy_from_slice(&key[..kn]);
    let mode_low = mode.trim().to_ascii_lowercase();
    let mut out = Vec::with_capacity(data.len());
    if mode_low.contains("ecb") {
        for chunk in data.chunks_exact(16) {
            let mut blk = [0u8; 16];
            blk.copy_from_slice(chunk);
            out.extend_from_slice(&crate::am_import::aes128_decrypt_block(&blk, &k16));
        }
    } else if mode_low.contains("cbc") {
        let mut prev = [0u8; 16];
        let ivn = iv.len().min(16);
        prev[..ivn].copy_from_slice(&iv[..ivn]);
        for chunk in data.chunks_exact(16) {
            let mut blk = [0u8; 16];
            blk.copy_from_slice(chunk);
            let dec = crate::am_import::aes128_decrypt_block(&blk, &k16);
            for i in 0..16 {
                out.push(dec[i] ^ prev[i]);
            }
            prev = blk;
        }
    } else {
        return Err(format!("不支持的 AES 模式: {mode}"));
    }
    let pad = *out.last().unwrap_or(&0) as usize;
    if pad == 0 || pad > 16 || pad > out.len() {
        return Err("AES PKCS#7 填充无效".to_string());
    }
    if !out[out.len() - pad..].iter().all(|&b| b as usize == pad) {
        return Err("AES PKCS#7 填充字节不一致".to_string());
    }
    out.truncate(out.len() - pad);
    Ok(out)
}

// ============================================================================
// HTTP Bridge Executor (Called inside isolated JS thread)
// ============================================================================

fn is_loopback_host(url: &url::Url) -> bool {
    url.host_str()
        .is_some_and(|h| h.eq_ignore_ascii_case("localhost") || h == "127.0.0.1" || h == "[::1]")
}

fn same_origin(a: &url::Url, b: &url::Url) -> bool {
    a.scheme().eq_ignore_ascii_case(b.scheme())
        && a.host_str()
            .zip(b.host_str())
            .is_some_and(|(ha, hb)| ha.eq_ignore_ascii_case(hb))
        && a.port_or_known_default() == b.port_or_known_default()
}

/// Executes a bridged HTTP request from the resident QuickJS host.
///
/// When `allow_hosts` is `Some(list)`, every request (and every redirect hop) MUST match `list`
/// via [`crate::plugins::js_host::host_matches_allowlist`]; an empty list denies all outbound HTTP.
pub(crate) fn execute_bridged_http_with_policy(
    req_json: &str,
    deadline: Instant,
    req_counter: &std::sync::atomic::AtomicUsize,
    rt_handle: &tokio::runtime::Handle,
    allow_hosts: Option<&[String]>,
) -> String {
    let fail = |msg: String| -> String {
        serde_json::to_string(&JsHttpResponsePayload {
            ok: false,
            status_code: 0,
            headers: HashMap::new(),
            body: String::new(),
            error: Some(msg),
        })
        .unwrap_or_else(|_| r#"{"ok":false,"status_code":0,"headers":{},"body":"","error":"serialize failed"}"#.to_string())
    };

    if let Some(list) = allow_hosts {
        if list.is_empty() {
            return fail(
                "plugin manifest allow_hosts is empty; outbound network denied".to_string(),
            );
        }
    }

    let payload: JsHttpRequestPayload = match serde_json::from_str(req_json) {
        Ok(p) => p,
        Err(e) => return fail(format!("无效的请求参数: {e}")),
    };

    let parsed_url = match validate_http_url(&payload.url) {
        Ok(u) => u,
        Err(e) => return fail(e),
    };

    if let Some(list) = allow_hosts {
        if !crate::plugins::js_host::host_matches_allowlist(&parsed_url, list) {
            return fail(format!(
                "outbound host '{}' is not allowed by plugin manifest allow_hosts",
                parsed_url.host_str().unwrap_or("<none>")
            ));
        }
    }

    let count = req_counter.fetch_add(1, Ordering::AcqRel);
    if count >= MAX_JS_HTTP_REQUESTS_PER_CALL {
        return fail(format!(
            "单次脚本调用网络请求次数超出上限 ({MAX_JS_HTTP_REQUESTS_PER_CALL})"
        ));
    }

    let initial_remaining = deadline.saturating_duration_since(Instant::now());
    if initial_remaining.is_zero() {
        return fail("脚本执行已超时".to_string());
    }

    let initial_method = match payload.method.trim().to_ascii_uppercase().as_str() {
        "" | "GET" => reqwest::Method::GET,
        "POST" => reqwest::Method::POST,
        "PUT" => reqwest::Method::PUT,
        "HEAD" => reqwest::Method::HEAD,
        "DELETE" => reqwest::Method::DELETE,
        "PATCH" => reqwest::Method::PATCH,
        other => return fail(format!("不支持的 HTTP 方法: {other}")),
    };

    let per_req_cap = payload
        .timeout_ms
        .map(|ms| Duration::from_millis(ms.clamp(50, 12_000)))
        .unwrap_or(Duration::from_secs(10));

    let allow_owned: Option<Vec<String>> = allow_hosts.map(|s| s.to_vec());
    let mut cur_headers = payload.headers;

    let resp_result = rt_handle.block_on(async move {
        const MAX_REDIRECTS: usize = 5;
        let mut cur_url = parsed_url;
        let mut cur_method = initial_method;
        let mut cur_body = payload.body;
        let mut hops = 0usize;

        let mut resp = loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err("脚本执行已超时".to_string());
            }
            let req_timeout = per_req_cap.min(remaining);

            // Use `local_cdp` no-proxy pool for loopback targets (so tests and local mock servers
            // bypass system proxies), `browser_no_redirect` when enforcing `allow_hosts` (so every
            // redirect hop is validated against the allowlist), and `browser_api` otherwise.
            let client = if is_loopback_host(&cur_url) {
                crate::http_client::local_cdp()
            } else if allow_owned.is_some() {
                crate::http_client::browser_no_redirect()
            } else {
                crate::http_client::browser_api()
            };

            let mut builder = client.request(cur_method.clone(), cur_url.clone()).timeout(req_timeout);
            for (k, v) in &cur_headers {
                let key = k.trim();
                if key.is_empty() || key.eq_ignore_ascii_case("host") {
                    continue;
                }
                if let (Ok(hn), Ok(hv)) = (
                    reqwest::header::HeaderName::from_bytes(key.as_bytes()),
                    reqwest::header::HeaderValue::from_str(v),
                ) {
                    builder = builder.header(hn, hv);
                }
            }
            if let Some(ref body) = cur_body {
                builder = builder.body(body.clone());
            }
            let resp = builder
                .send()
                .await
                .map_err(|e| format!("网络请求失败: {e}"))?;

            if let Some(ref list) = allow_owned {
                if !crate::plugins::js_host::host_matches_allowlist(resp.url(), list) {
                    return Err(format!(
                        "outbound redirect host '{}' is not allowed by plugin manifest allow_hosts",
                        resp.url().host_str().unwrap_or("<none>")
                    ));
                }
                let code = resp.status().as_u16();
                if matches!(code, 301 | 302 | 303 | 307 | 308) {
                    if let Some(loc_val) = resp.headers().get(reqwest::header::LOCATION) {
                        if hops >= MAX_REDIRECTS {
                            return Err("redirect limit exceeded".to_string());
                        }
                        let loc_str = loc_val
                            .to_str()
                            .map_err(|_| "invalid redirect Location header".to_string())?;
                        let next_url = cur_url
                            .join(loc_str)
                            .map_err(|e| format!("invalid redirect URL: {e}"))?;
                        if !crate::plugins::js_host::host_matches_allowlist(&next_url, list) {
                            return Err(format!(
                                "outbound redirect host '{}' is not allowed by plugin manifest allow_hosts",
                                next_url.host_str().unwrap_or("<none>")
                            ));
                        }
                        if !same_origin(&cur_url, &next_url) {
                            cur_headers.retain(|k, _| {
                                !k.eq_ignore_ascii_case("authorization")
                                    && !k.eq_ignore_ascii_case("cookie")
                            });
                        }
                        if code == 303
                            || ((code == 301 || code == 302) && cur_method == reqwest::Method::POST)
                        {
                            cur_method = reqwest::Method::GET;
                            cur_body = None;
                        }
                        cur_url = next_url;
                        hops += 1;
                        continue;
                    }
                }
            }
            break resp;
        };

        let status_code = resp.status().as_u16();
        let mut headers_map = HashMap::new();
        for (k, v) in resp.headers() {
            if let Ok(vs) = v.to_str() {
                headers_map.insert(k.as_str().to_ascii_lowercase(), vs.to_string());
            }
        }
        let mut body_bytes = Vec::new();
        while let Some(chunk) = resp
            .chunk()
            .await
            .map_err(|e| format!("读取响应流失败: {e}"))?
        {
            if body_bytes.len().saturating_add(chunk.len()) > MAX_JS_HTTP_RESPONSE_BYTES {
                return Err(format!(
                    "响应体超过大小上限 ({} MiB)",
                    MAX_JS_HTTP_RESPONSE_BYTES / (1024 * 1024)
                ));
            }
            body_bytes.extend_from_slice(&chunk);
        }
        let body = String::from_utf8_lossy(&body_bytes).into_owned();
        Ok::<JsHttpResponsePayload, String>(JsHttpResponsePayload {
            ok: (200..400).contains(&status_code),
            status_code,
            headers: headers_map,
            body,
            error: None,
        })
    });

    match resp_result {
        Ok(r) => serde_json::to_string(&r).unwrap_or_else(|e| fail(e.to_string())),
        Err(e) => fail(e),
    }
}

// ============================================================================
// JS Sandbox Bootstrap Shims (LX Music + MusicFree + Simple AM-Light JS)
// ============================================================================

pub(crate) const JS_BOOTSTRAP_SHIM: &str = r#"
(function(global) {
  'use strict';

  const __state = {
    lxHandlers: {},
    lxInited: null,
    lxUpdateAlerts: [],
    headerMeta: {},
    rawScript: ''
  };
  global.__amlight_state = __state;

  // Minimal safe console (no-op)
  global.console = {
    log: function() {},
    info: function() {},
    warn: function() {},
    error: function() {},
    debug: function() {}
  };

  // Minimal timer shims backed by Promise microtasks (deterministic & bounded)
  let __timerId = 1;
  const __cancelledTimers = Object.create(null);
  global.setTimeout = function(fn) {
    const id = __timerId++;
    const args = Array.prototype.slice.call(arguments, 2);
    Promise.resolve().then(function() {
      if (!__cancelledTimers[id] && typeof fn === 'function') {
        fn.apply(null, args);
      }
    });
    return id;
  };
  global.clearTimeout = function(id) {
    __cancelledTimers[id] = true;
  };
  global.setImmediate = function(fn) {
    return global.setTimeout(fn, 0);
  };
  global.__amlight_reset_call = function() {
    for (const k in __cancelledTimers) {
      delete __cancelledTimers[k];
    }
    __state.lxUpdateAlerts.length = 0;
  };

  // Base64 helpers (atob / btoa)
  global.btoa = function(str) {
    return global.__amlight_base64_encode(String(str), 'latin1');
  };
  global.atob = function(b64) {
    return global.__amlight_base64_decode(String(b64), 'latin1');
  };

  // Lightweight Node-compatible Buffer polyfill backed by Rust UTF-8 / Base64 / Hex bridges
  function MiniBuffer(bytes) {
    if (bytes instanceof Uint8Array) {
      this._bytes = bytes;
    } else if (Array.isArray(bytes)) {
      this._bytes = new Uint8Array(bytes);
    } else {
      this._bytes = new Uint8Array(0);
    }
    this.length = this._bytes.length;
  }
  MiniBuffer.prototype.toString = function(encoding) {
    const enc = (encoding || 'utf8').toLowerCase();
    const b64 = global.__amlight_bytes_to_b64(Array.from(this._bytes));
    if (enc === 'base64') return b64;
    if (enc === 'hex') return global.__amlight_b64_to_hex(b64);
    if (enc === 'latin1' || enc === 'binary') return global.__amlight_base64_decode(b64, 'latin1');
    return global.__amlight_base64_decode(b64, 'utf8');
  };
  MiniBuffer.prototype.slice = function(start, end) {
    return new MiniBuffer(this._bytes.slice(start, end));
  };
  MiniBuffer.from = function(input, encoding) {
    if (input instanceof MiniBuffer) {
      return new MiniBuffer(new Uint8Array(input._bytes));
    }
    if (input instanceof Uint8Array) {
      return new MiniBuffer(new Uint8Array(input));
    }
    if (Array.isArray(input)) {
      return new MiniBuffer(new Uint8Array(input));
    }
    const str = String(input == null ? '' : input);
    const enc = (encoding || 'utf8').toLowerCase();
    const arr = global.__amlight_str_to_bytes(str, enc);
    return new MiniBuffer(new Uint8Array(arr));
  };
  MiniBuffer.alloc = function(size, fill) {
    const n = Math.max(0, Math.min(Number(size) || 0, 1024 * 1024));
    const u = new Uint8Array(n);
    if (typeof fill === 'number') u.fill(fill & 0xff);
    return new MiniBuffer(u);
  };
  MiniBuffer.isBuffer = function(v) {
    return v instanceof MiniBuffer || v instanceof Uint8Array;
  };
  MiniBuffer.concat = function(list) {
    const bufs = (list || []).map(function(b) { return MiniBuffer.from(b); });
    let total = 0;
    for (let i = 0; i < bufs.length; i++) total += bufs[i].length;
    const out = new Uint8Array(total);
    let offset = 0;
    for (let i = 0; i < bufs.length; i++) {
      out.set(bufs[i]._bytes, offset);
      offset += bufs[i].length;
    }
    return new MiniBuffer(out);
  };
  global.Buffer = MiniBuffer;

  function toQueryString(params) {
    if (!params || typeof params !== 'object') return '';
    const parts = [];
    const keys = Object.keys(params);
    for (let i = 0; i < keys.length; i++) {
      const k = keys[i];
      const v = params[k];
      if (v === undefined || v === null) continue;
      if (Array.isArray(v)) {
        for (let j = 0; j < v.length; j++) {
          parts.push(encodeURIComponent(k) + '=' + encodeURIComponent(String(v[j])));
        }
      } else {
        parts.push(encodeURIComponent(k) + '=' + encodeURIComponent(String(v)));
      }
    }
    return parts.join('&');
  }

  function appendParamsToUrl(url, params) {
    const qs = toQueryString(params);
    if (!qs) return url;
    return url + (url.indexOf('?') >= 0 ? '&' : '?') + qs;
  }

  function parseQueryString(str) {
    const out = {};
    const s = String(str || '').replace(/^\?/, '');
    if (!s) return out;
    const pairs = s.split('&');
    for (let i = 0; i < pairs.length; i++) {
      const idx = pairs[i].indexOf('=');
      if (idx < 0) {
        out[decodeURIComponent(pairs[i])] = '';
      } else {
        out[decodeURIComponent(pairs[i].slice(0, idx))] = decodeURIComponent(pairs[i].slice(idx + 1));
      }
    }
    return out;
  }

  function normalizeHeaders(hdrs) {
    const out = {};
    if (!hdrs || typeof hdrs !== 'object') return out;
    const keys = Object.keys(hdrs);
    for (let i = 0; i < keys.length; i++) {
      const k = keys[i];
      const v = hdrs[k];
      if (v !== undefined && v !== null) out[String(k)] = String(v);
    }
    return out;
  }

  function tryParseJson(text) {
    if (typeof text !== 'string') return text;
    const t = text.trim();
    if (!t) return text;
    if ((t[0] === '{' && t[t.length - 1] === '}') || (t[0] === '[' && t[t.length - 1] === ']')) {
      try {
        return JSON.parse(t);
      } catch (_) {}
    }
    return text;
  }

  function performHttpSync(url, opts) {
    const options = opts || {};
    const method = String(options.method || 'GET').toUpperCase();
    const headers = normalizeHeaders(options.headers);
    let finalUrl = appendParamsToUrl(String(url || ''), options.params);
    let body = null;
    if (options.data !== undefined && options.data !== null) {
      if (typeof options.data === 'string') {
        body = options.data;
      } else {
        body = JSON.stringify(options.data);
        if (!headers['Content-Type'] && !headers['content-type']) {
          headers['Content-Type'] = 'application/json';
        }
      }
    } else if (options.body !== undefined && options.body !== null) {
      if (typeof options.body === 'string') {
        body = options.body;
      } else {
        body = JSON.stringify(options.body);
        if (!headers['Content-Type'] && !headers['content-type']) {
          headers['Content-Type'] = 'application/json';
        }
      }
    } else if (options.form && typeof options.form === 'object') {
      body = toQueryString(options.form);
      if (!headers['Content-Type'] && !headers['content-type']) {
        headers['Content-Type'] = 'application/x-www-form-urlencoded';
      }
    }
    const timeoutMs = typeof options.timeout === 'number' && options.timeout > 0 ? Math.floor(options.timeout) : undefined;
    const rawResp = global.__amlight_http_request(JSON.stringify({
      url: finalUrl,
      method: method,
      headers: headers,
      body: body,
      timeout_ms: timeoutMs
    }));
    return JSON.parse(rawResp);
  }

  // fetch() shim
  global.fetch = function(input, init) {
    const url = typeof input === 'string' ? input : (input && input.url ? input.url : '');
    const opts = init || {};
    return Promise.resolve().then(function() {
      const r = performHttpSync(url, {
        method: opts.method || 'GET',
        headers: opts.headers,
        body: opts.body,
        timeout: opts.timeout
      });
      if (r.error) {
        throw new Error(r.error);
      }
      const hdrs = r.headers || {};
      return {
        ok: r.status_code >= 200 && r.status_code < 300,
        status: r.status_code,
        statusText: String(r.status_code),
        headers: {
          get: function(k) { return hdrs[String(k || '').toLowerCase()] || null; },
          has: function(k) { return Object.prototype.hasOwnProperty.call(hdrs, String(k || '').toLowerCase()); }
        },
        text: function() { return Promise.resolve(r.body); },
        json: function() { return Promise.resolve(JSON.parse(r.body)); }
      };
    });
  };

  // URLSearchParams shim
  global.URLSearchParams = function(init) {
    this._map = typeof init === 'string' ? parseQueryString(init) : Object.assign({}, init || {});
  };
  global.URLSearchParams.prototype.get = function(k) { return Object.prototype.hasOwnProperty.call(this._map, k) ? this._map[k] : null; };
  global.URLSearchParams.prototype.set = function(k, v) { this._map[k] = String(v); };
  global.URLSearchParams.prototype.append = function(k, v) { this._map[k] = String(v); };
  global.URLSearchParams.prototype.toString = function() { return toQueryString(this._map); };

  // axios shim for MusicFree plugins
  function createAxios(defaultCfg) {
    const defaults = Object.assign({ headers: {} }, defaultCfg || {});
    function axiosInstance(urlOrCfg, maybeCfg) {
      let cfg;
      if (typeof urlOrCfg === 'string') {
        cfg = Object.assign({}, maybeCfg || {}, { url: urlOrCfg });
      } else {
        cfg = Object.assign({}, urlOrCfg || {});
      }
      const baseURL = cfg.baseURL || defaults.baseURL || '';
      let url = cfg.url || '';
      if (baseURL && !/^https?:\/\//i.test(url)) {
        url = baseURL.replace(/\/+$/, '') + '/' + url.replace(/^\/+/, '');
      }
      const mergedHeaders = Object.assign({}, defaults.headers || {}, cfg.headers || {});
      const mergedOpts = Object.assign({}, defaults, cfg, { headers: mergedHeaders });
      return Promise.resolve().then(function() {
        const r = performHttpSync(url, mergedOpts);
        if (r.error) {
          const err = new Error(r.error);
          err.isAxiosError = true;
          throw err;
        }
        const data = (mergedOpts.responseType === 'text') ? r.body : tryParseJson(r.body);
        if (r.status_code >= 400) {
          const err = new Error('Request failed with status code ' + r.status_code);
          err.isAxiosError = true;
          err.response = { status: r.status_code, headers: r.headers, data: data };
          throw err;
        }
        return {
          status: r.status_code,
          statusText: 'OK',
          headers: r.headers,
          data: data,
          config: cfg
        };
      });
    }
    axiosInstance.request = function(cfg) { return axiosInstance(cfg); };
    axiosInstance.get = function(url, cfg) { return axiosInstance(Object.assign({}, cfg || {}, { url: url, method: 'GET' })); };
    axiosInstance.delete = function(url, cfg) { return axiosInstance(Object.assign({}, cfg || {}, { url: url, method: 'DELETE' })); };
    axiosInstance.head = function(url, cfg) { return axiosInstance(Object.assign({}, cfg || {}, { url: url, method: 'HEAD' })); };
    axiosInstance.post = function(url, data, cfg) { return axiosInstance(Object.assign({}, cfg || {}, { url: url, data: data, method: 'POST' })); };
    axiosInstance.put = function(url, data, cfg) { return axiosInstance(Object.assign({}, cfg || {}, { url: url, data: data, method: 'PUT' })); };
    axiosInstance.create = function(cfg) { return createAxios(Object.assign({}, defaults, cfg || {})); };
    axiosInstance.defaults = defaults;
    axiosInstance.default = axiosInstance;
    return axiosInstance;
  }
  const __axios = createAxios({});

  // crypto-js shim for MusicFree plugins
  function WordBox(bytes) {
    this._buf = MiniBuffer.from(bytes);
  }
  WordBox.prototype.toString = function(encoder) {
    if (!encoder || encoder === __cryptoJs.enc.Hex) return this._buf.toString('hex');
    if (encoder === __cryptoJs.enc.Base64) return this._buf.toString('base64');
    if (encoder === __cryptoJs.enc.Utf8) return this._buf.toString('utf8');
    if (encoder === __cryptoJs.enc.Latin1) return this._buf.toString('latin1');
    if (typeof encoder.stringify === 'function') return encoder.stringify(this);
    return this._buf.toString('hex');
  };
  const __cryptoJs = {
    enc: {
      Utf8: {
        parse: function(s) { return new WordBox(MiniBuffer.from(String(s), 'utf8')); },
        stringify: function(wb) { return (wb instanceof WordBox ? wb._buf : MiniBuffer.from(wb)).toString('utf8'); }
      },
      Base64: {
        parse: function(s) { return new WordBox(MiniBuffer.from(String(s), 'base64')); },
        stringify: function(wb) { return (wb instanceof WordBox ? wb._buf : MiniBuffer.from(wb)).toString('base64'); }
      },
      Hex: {
        parse: function(s) { return new WordBox(MiniBuffer.from(String(s), 'hex')); },
        stringify: function(wb) { return (wb instanceof WordBox ? wb._buf : MiniBuffer.from(wb)).toString('hex'); }
      },
      Latin1: {
        parse: function(s) { return new WordBox(MiniBuffer.from(String(s), 'latin1')); },
        stringify: function(wb) { return (wb instanceof WordBox ? wb._buf : MiniBuffer.from(wb)).toString('latin1'); }
      }
    },
    mode: { ECB: 'aes-128-ecb', CBC: 'aes-128-cbc' },
    pad: { Pkcs7: 'pkcs7' },
    MD5: function(msg) {
      const s = msg instanceof WordBox ? msg._buf.toString('utf8') : String(msg);
      return new WordBox(MiniBuffer.from(global.__amlight_md5(s), 'hex'));
    },
    SHA256: function(msg) {
      const s = msg instanceof WordBox ? msg._buf.toString('utf8') : String(msg);
      return new WordBox(MiniBuffer.from(global.__amlight_sha256(s), 'hex'));
    },
    HmacSHA256: function(msg, key) {
      const m = msg instanceof WordBox ? msg._buf.toString('utf8') : String(msg);
      const k = key instanceof WordBox ? key._buf.toString('utf8') : String(key);
      return new WordBox(MiniBuffer.from(global.__amlight_hmac_sha256(k, m), 'hex'));
    },
    AES: {
      encrypt: function(msg, key, cfg) {
        const mBuf = msg instanceof WordBox ? msg._buf : MiniBuffer.from(String(msg), 'utf8');
        const kBuf = key instanceof WordBox ? key._buf : MiniBuffer.from(String(key), 'utf8');
        const ivBuf = cfg && cfg.iv ? (cfg.iv instanceof WordBox ? cfg.iv._buf : MiniBuffer.from(String(cfg.iv), 'utf8')) : MiniBuffer.alloc(16);
        const mode = (cfg && cfg.mode) ? String(cfg.mode) : 'aes-128-cbc';
        const b64 = global.__amlight_aes_encrypt(mBuf.toString('base64'), mode, kBuf.toString('base64'), ivBuf.toString('base64'));
        const cipherWb = new WordBox(MiniBuffer.from(b64, 'base64'));
        return {
          ciphertext: cipherWb,
          toString: function(enc) {
            return enc ? cipherWb.toString(enc) : b64;
          }
        };
      }
    }
  };
  __cryptoJs.default = __cryptoJs;

  // CommonJS module/exports/require shims
  global.module = { exports: {} };
  global.exports = global.module.exports;
  global.require = function(name) {
    const mod = String(name || '').trim();
    if (mod === 'axios') return __axios;
    if (mod === 'crypto-js') return __cryptoJs;
    if (mod === 'qs' || mod === 'querystring') {
      return { stringify: toQueryString, parse: parseQueryString };
    }
    if (mod === 'buffer') return { Buffer: MiniBuffer };
    throw new Error('沙箱环境不支持导入模块: ' + mod);
  };

  // LX Music globalThis.lx API shim
  const EVENT_NAMES = {
    inited: 'inited',
    request: 'request',
    updateAlert: 'updateAlert'
  };

  global.lx = {
    EVENT_NAMES: EVENT_NAMES,
    version: '2.0.0',
    env: 'desktop',
    currentScriptInfo: {
      name: '',
      description: '',
      version: '',
      author: '',
      homepage: '',
      rawScript: ''
    },
    on: function(eventName, handler) {
      if (typeof handler === 'function') {
        __state.lxHandlers[String(eventName)] = handler;
      }
    },
    send: function(eventName, data) {
      const ev = String(eventName);
      if (ev === EVENT_NAMES.inited) {
        __state.lxInited = data || { status: true };
      } else if (ev === EVENT_NAMES.updateAlert) {
        __state.lxUpdateAlerts.push(data);
      }
      return Promise.resolve();
    },
    request: function(url, options, callback) {
      let opts = options;
      let cb = callback;
      if (typeof options === 'function') {
        cb = options;
        opts = {};
      }
      let cancelled = false;
      Promise.resolve().then(function() {
        if (cancelled) return;
        const r = performHttpSync(url, opts || {});
        if (typeof cb !== 'function') return;
        if (r.error) {
          cb(new Error(r.error), null, null);
          return;
        }
        const parsed = tryParseJson(r.body);
        const respObj = {
          statusCode: r.status_code,
          statusMessage: String(r.status_code),
          headers: r.headers,
          body: parsed,
          raw: r.body
        };
        cb(null, respObj, parsed);
      });
      return function cancelRequest() {
        cancelled = true;
      };
    },
    utils: {
      buffer: {
        from: function(input, encoding) { return MiniBuffer.from(input, encoding); },
        bufToString: function(buf, format) {
          return MiniBuffer.from(buf).toString(format || 'utf8');
        }
      },
      crypto: {
        md5: function(str) { return global.__amlight_md5(String(str)); },
        sha256: function(str) { return global.__amlight_sha256(String(str)); },
        randomBytes: function(size) {
          const arr = global.__amlight_random_bytes(Math.max(0, Math.min(Number(size) || 0, 4096)));
          return new MiniBuffer(new Uint8Array(arr));
        },
        aesEncrypt: function(buffer, mode, key, iv) {
          const dBuf = MiniBuffer.from(buffer);
          const kBuf = MiniBuffer.from(key);
          const iBuf = iv ? MiniBuffer.from(iv) : MiniBuffer.alloc(16);
          const b64 = global.__amlight_aes_encrypt(
            dBuf.toString('base64'),
            String(mode || 'aes-128-ecb'),
            kBuf.toString('base64'),
            iBuf.toString('base64')
          );
          return MiniBuffer.from(b64, 'base64');
        },
        rsaEncrypt: function() {
          throw new Error('rsaEncrypt is not enabled in sandbox');
        }
      }
    }
  };
})(globalThis);
"#;

// ============================================================================
// Core Isolated QuickJS Runner
// ============================================================================

pub(crate) fn extract_js_error(ctx: &Ctx<'_>, err: rquickjs::Error, timed_out: &AtomicBool) -> String {
    if timed_out.load(Ordering::Acquire) {
        return "脚本执行超时，已安全终止".to_string();
    }
    match err {
        rquickjs::Error::Exception => {
            let exc = ctx.catch();
            if let Some(obj) = exc.as_object() {
                let msg: Option<String> = obj.get("message").ok();
                let name: Option<String> = obj.get("name").ok();
                if let Some(m) = msg {
                    if m.to_ascii_lowercase().contains("interrupted") {
                        return "脚本执行超时或被中断，已安全终止".to_string();
                    }
                    if let Some(n) = name {
                        return format!("{n}: {m}");
                    }
                    return m;
                }
            }
            if let Ok(s) = exc.get::<String>() {
                if s.to_ascii_lowercase().contains("interrupted") {
                    return "脚本执行超时或被中断，已安全终止".to_string();
                }
                return s;
            }
            "JavaScript 执行异常".to_string()
        }
        rquickjs::Error::Allocation => "脚本内存超出 32 MiB 沙箱限制，已终止".to_string(),
        other => format!("JavaScript 运行时错误: {other}"),
    }
}

pub(crate) fn settle_js_value_to_json<'js>(
    ctx: &Ctx<'js>,
    val: Value<'js>,
    timed_out: &AtomicBool,
) -> Result<JsonValue, String> {
    let resolved = if let Some(promise) = val.as_promise() {
        let p: Promise<'_> = promise.clone();
        p.finish::<Value<'_>>()
            .map_err(|e| extract_js_error(ctx, e, timed_out))?
    } else {
        val
    };
    if let Err(job_err) = ctx.drain_jobs() {
        if timed_out.load(Ordering::Acquire) {
            return Err("脚本执行超时，已安全终止".to_string());
        }
        if let Ok(v) = job_err.into_value(ctx) {
            let _ = ctx.throw(v);
            return Err(extract_js_error(ctx, rquickjs::Error::Exception, timed_out));
        }
        return Err("脚本异步任务执行失败".to_string());
    }
    if resolved.is_undefined() || resolved.is_null() {
        return Ok(JsonValue::Null);
    }
    let json_str = ctx
        .json_stringify(resolved)
        .map_err(|e| extract_js_error(ctx, e, timed_out))?
        .map(|s| s.to_string())
        .transpose()
        .map_err(|e| format!("读取 JS JSON 字符串失败: {e}"))?;
    match json_str {
        Some(s) => serde_json::from_str(&s).map_err(|e| format!("解析脚本返回 JSON 失败: {e}")),
        None => Ok(JsonValue::Null),
    }
}

pub(crate) fn install_rust_bridges(
    ctx: &Ctx<'_>,
    guard: Arc<crate::plugins::js_host::CallGuardState>,
    rt_handle: tokio::runtime::Handle,
) -> Result<(), String> {
    let g = ctx.globals();

    let http_fn = Function::new(ctx.clone(), move |req_json: String| -> String {
        let remaining = guard.remaining_or(DEFAULT_JS_TIMEOUT);
        let deadline = Instant::now() + remaining;
        execute_bridged_http_with_policy(&req_json, deadline, &guard.http_requests, &rt_handle, None)
    })
    .map_err(|e| format!("注册 HTTP 桥失败: {e}"))?;
    g.set("__amlight_http_request", http_fn)
        .map_err(|e| e.to_string())?;

    let md5_fn = Function::new(ctx.clone(), |input: String| -> String {
        crate::listen_together::md5_hex(input.as_bytes())
    })
    .map_err(|e| e.to_string())?;
    g.set("__amlight_md5", md5_fn).map_err(|e| e.to_string())?;

    let sha256_fn = Function::new(ctx.clone(), |input: String| -> String {
        crate::updater::sha256_hex(input.as_bytes())
    })
    .map_err(|e| e.to_string())?;
    g.set("__amlight_sha256", sha256_fn)
        .map_err(|e| e.to_string())?;

    let hmac_fn = Function::new(ctx.clone(), |key: String, msg: String| -> String {
        hmac_sha256_hex(key.as_bytes(), msg.as_bytes())
    })
    .map_err(|e| e.to_string())?;
    g.set("__amlight_hmac_sha256", hmac_fn)
        .map_err(|e| e.to_string())?;

    let rand_fn = Function::new(ctx.clone(), |size: usize| -> Vec<u8> {
        random_bytes_buf(size)
    })
    .map_err(|e| e.to_string())?;
    g.set("__amlight_random_bytes", rand_fn)
        .map_err(|e| e.to_string())?;

    let aes_fn = Function::new(
        ctx.clone(),
        |data_b64: String, mode: String, key_b64: String, iv_b64: String| -> rquickjs::Result<String> {
            let data = base64::engine::general_purpose::STANDARD
                .decode(data_b64.trim())
                .unwrap_or_default();
            let key = base64::engine::general_purpose::STANDARD
                .decode(key_b64.trim())
                .unwrap_or_default();
            let iv = base64::engine::general_purpose::STANDARD
                .decode(iv_b64.trim())
                .unwrap_or_default();
            let out = aes128_encrypt_bytes(&data, &mode, &key, &iv).unwrap_or_default();
            Ok(base64::engine::general_purpose::STANDARD.encode(out))
        },
    )
    .map_err(|e| e.to_string())?;
    g.set("__amlight_aes_encrypt", aes_fn)
        .map_err(|e| e.to_string())?;

    let b64_enc = Function::new(ctx.clone(), |input: String, enc: String| -> String {
        let bytes: Vec<u8> = if enc.eq_ignore_ascii_case("latin1") {
            input.chars().map(|c| (c as u32 & 0xff) as u8).collect()
        } else {
            input.into_bytes()
        };
        base64::engine::general_purpose::STANDARD.encode(bytes)
    })
    .map_err(|e| e.to_string())?;
    g.set("__amlight_base64_encode", b64_enc)
        .map_err(|e| e.to_string())?;

    let b64_dec = Function::new(ctx.clone(), |b64: String, enc: String| -> String {
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(b64.trim())
            .unwrap_or_default();
        if enc.eq_ignore_ascii_case("latin1") {
            bytes.into_iter().map(|b| b as char).collect()
        } else {
            String::from_utf8_lossy(&bytes).into_owned()
        }
    })
    .map_err(|e| e.to_string())?;
    g.set("__amlight_base64_decode", b64_dec)
        .map_err(|e| e.to_string())?;

    let str_to_bytes = Function::new(ctx.clone(), |input: String, enc: String| -> Vec<u8> {
        match enc.to_ascii_lowercase().as_str() {
            "base64" => base64::engine::general_purpose::STANDARD
                .decode(input.trim())
                .unwrap_or_default(),
            "hex" => hex_to_bytes(&input).unwrap_or_default(),
            "latin1" | "binary" => input.chars().map(|c| (c as u32 & 0xff) as u8).collect(),
            _ => input.into_bytes(),
        }
    })
    .map_err(|e| e.to_string())?;
    g.set("__amlight_str_to_bytes", str_to_bytes)
        .map_err(|e| e.to_string())?;

    let bytes_to_b64 = Function::new(ctx.clone(), |bytes: Vec<u8>| -> String {
        base64::engine::general_purpose::STANDARD.encode(bytes)
    })
    .map_err(|e| e.to_string())?;
    g.set("__amlight_bytes_to_b64", bytes_to_b64)
        .map_err(|e| e.to_string())?;

    let b64_to_hex = Function::new(ctx.clone(), |b64: String| -> String {
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(b64.trim())
            .unwrap_or_default();
        bytes_to_hex_lower(&bytes)
    })
    .map_err(|e| e.to_string())?;
    g.set("__amlight_b64_to_hex", b64_to_hex)
        .map_err(|e| e.to_string())?;

    Ok(())
}

/// Returns the OS thread ID of the shared resident QuickJS worker thread (`amlight-qjs-host`).
pub fn worker_thread_id() -> u64 {
    crate::plugins::js_host::global_resident_worker_thread_id()
}

/// Runs a sandboxed QuickJS session on the single resident `"amlight-qjs-host"` worker thread,
/// reusing a SHA-256-cached isolated `(Runtime, Context)` slot (evicted on timeout/OOM or LRU cap),
/// and evaluates `driver_js` returning its settled JSON value.
fn run_isolated_js(
    script_code: &str,
    driver_js: &str,
    timeout: Duration,
) -> Result<JsonValue, String> {
    let header_meta = parse_jsdoc_header(script_code);
    crate::plugins::js_host::run_custom_source_js(script_code, &header_meta, driver_js, timeout)
}

// ============================================================================
// Typed Public Rust API
// ============================================================================

/// Validates a custom audio source script inside QuickJS and extracts its metadata, format,
/// supported platforms, and qualities.
pub fn inspect_and_validate_script(script_code: &str) -> Result<CustomSourceMeta, String> {
    inspect_and_validate_script_with_timeout(script_code, DEFAULT_JS_TIMEOUT)
}

/// Same as [`inspect_and_validate_script`] with an explicit execution timeout (useful for tests).
pub fn inspect_and_validate_script_with_timeout(
    script_code: &str,
    timeout: Duration,
) -> Result<CustomSourceMeta, String> {
    if script_code.trim().is_empty() {
        return Err("音源脚本内容为空".to_string());
    }
    let driver = r#"
(function() {
  const st = globalThis.__amlight_state || {};
  const exp = (globalThis.module && globalThis.module.exports) ? globalThis.module.exports : {};
  const hasLxReq = typeof (st.lxHandlers && st.lxHandlers.request) === 'function';
  const lxInited = st.lxInited || null;
  const hasMfSearch = typeof exp.search === 'function';
  const hasMfMedia = typeof exp.getMediaSource === 'function';
  const hasSimpleAudio = typeof exp.getAudioUrl === 'function';
  const hasLyric = typeof exp.getLyric === 'function';

  let format = 'unknown';
  if (hasLxReq) {
    format = 'lx';
  } else if (hasMfMedia || (typeof exp.platform === 'string' && exp.platform.trim() && hasMfSearch)) {
    format = 'musicfree';
  } else if (hasSimpleAudio || hasMfSearch) {
    format = 'simple';
  }

  let platforms = [];
  let qualities = [];
  if (lxInited && lxInited.sources && typeof lxInited.sources === 'object') {
    const keys = Object.keys(lxInited.sources);
    for (let i = 0; i < keys.length; i++) {
      const k = keys[i];
      const item = lxInited.sources[k];
      if (!item) continue;
      platforms.push(k);
      const qs = item.qualitys || item.qualities || [];
      if (Array.isArray(qs)) {
        for (let j = 0; j < qs.length; j++) {
          const q = String(qs[j]);
          if (qualities.indexOf(q) < 0) qualities.push(q);
        }
      }
    }
  } else if (Array.isArray(exp.supportedQualities)) {
    qualities = exp.supportedQualities.map(String);
  } else if (Array.isArray(exp.qualities)) {
    qualities = exp.qualities.map(String);
  } else if (format === 'musicfree') {
    platforms = [String(exp.platform || 'musicfree')];
    qualities = ['128k', '320k', 'flac'];
  } else if (format === 'simple') {
    platforms = ['custom'];
    qualities = ['128k', '320k', 'flac'];
  }

  const hdr = st.headerMeta || {};
  return {
    format: format,
    name: String(exp.platform || exp.name || hdr.name || '').trim(),
    description: String(exp.description || hdr.description || '').trim(),
    version: String(exp.version || hdr.version || '').trim(),
    author: String(exp.author || hdr.author || '').trim(),
    homepage: String(exp.homepage || hdr.homepage || '').trim(),
    supported_platforms: platforms,
    supported_qualities: qualities,
    has_search: hasMfSearch,
    has_media_source: hasLxReq || hasMfMedia || hasSimpleAudio,
    has_lyric: hasLyric
  };
})();
"#;
    let val = run_isolated_js(script_code, driver, timeout)?;
    let fmt_str = val
        .get("format")
        .and_then(JsonValue::as_str)
        .unwrap_or("unknown");
    let format = match fmt_str {
        "lx" => CustomSourceFormat::LxMusic,
        "musicfree" => CustomSourceFormat::MusicFree,
        "simple" => CustomSourceFormat::SimpleJs,
        _ => {
            return Err(
                "未检测到有效的自定义音源接口：脚本需注册 lx.on('request', ...)（洛雪音源）或导出 search/getMediaSource/getAudioUrl（MusicFree / JS 音源）"
                    .to_string(),
            );
        }
    };

    let str_field = |k: &str| {
        val.get(k)
            .and_then(JsonValue::as_str)
            .unwrap_or("")
            .trim()
            .to_string()
    };
    let str_vec = |k: &str| -> Vec<String> {
        val.get(k)
            .and_then(JsonValue::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(JsonValue::as_str)
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .collect()
            })
            .unwrap_or_default()
    };

    let mut name = str_field("name");
    if name.is_empty() {
        name = match format {
            CustomSourceFormat::LxMusic => "未命名洛雪音源".to_string(),
            CustomSourceFormat::MusicFree => "未命名 MusicFree 插件".to_string(),
            CustomSourceFormat::SimpleJs => "未命名自定义音源".to_string(),
        };
    }

    let mut supported_qualities = str_vec("supported_qualities");
    if supported_qualities.is_empty() {
        supported_qualities = vec!["128k".to_string(), "320k".to_string(), "flac".to_string()];
    }

    Ok(CustomSourceMeta {
        name,
        description: str_field("description"),
        version: str_field("version"),
        author: str_field("author"),
        homepage: str_field("homepage"),
        format,
        supported_platforms: str_vec("supported_platforms"),
        supported_qualities,
        has_search: val
            .get("has_search")
            .and_then(JsonValue::as_bool)
            .unwrap_or(false),
        has_media_source: val
            .get("has_media_source")
            .and_then(JsonValue::as_bool)
            .unwrap_or(false),
        has_lyric: val
            .get("has_lyric")
            .and_then(JsonValue::as_bool)
            .unwrap_or(false),
    })
}

/// Executes `search(query, page, 'music')` on a MusicFree or Simple JS custom audio source.
pub fn search_tracks(
    script_code: &str,
    default_platform: &str,
    query: &str,
    page: u32,
) -> Result<Vec<CustomSourceTrack>, String> {
    let args_json = serde_json::json!({
        "query": query,
        "page": page.max(1),
        "defaultPlatform": default_platform,
    });
    let driver = format!(
        r#"
(async function() {{
  const args = {args_json};
  const exp = (globalThis.module && globalThis.module.exports) ? globalThis.module.exports : {{}};
  if (typeof exp.search !== 'function') {{
    return {{ unsupported: true, items: [] }};
  }}
  const res = await exp.search(args.query, args.page, 'music');
  let rawList = [];
  if (Array.isArray(res)) {{
    rawList = res;
  }} else if (res && Array.isArray(res.data)) {{
    rawList = res.data;
  }} else if (res && Array.isArray(res.list)) {{
    rawList = res.list;
  }} else if (res && Array.isArray(res.songs)) {{
    rawList = res.songs;
  }}
  const out = [];
  for (let i = 0; i < rawList.length && i < 60; i++) {{
    const item = rawList[i];
    if (!item || typeof item !== 'object') continue;
    const id = String(item.id != null ? item.id : (item.songmid != null ? item.songmid : (item.hash != null ? item.hash : i)));
    const title = String(item.title || item.name || '').trim();
    if (!title) continue;
    let artist = '';
    if (typeof item.artist === 'string') artist = item.artist;
    else if (typeof item.singer === 'string') artist = item.singer;
    else if (Array.isArray(item.artists)) artist = item.artists.map(function(a) {{ return typeof a === 'string' ? a : (a && a.name ? a.name : ''); }}).filter(Boolean).join(' / ');
    const album = String(item.album || item.albumName || '').trim();
    const durRaw = Number(item.duration || item.duration_sec || item.interval || 0);
    const duration_sec = (isFinite(durRaw) && durRaw > 0) ? (durRaw > 36000 ? durRaw / 1000.0 : durRaw) : 0;
    const artwork = item.artwork || item.pic || item.img || item.cover || null;
    const platform = String(item.platform || item.source || args.defaultPlatform || 'custom');
    const qualities = Array.isArray(item.qualities) ? item.qualities.map(String) : [];
    out.push({{
      id: id,
      platform: platform,
      title: title,
      artist: artist.trim() || '未知艺人',
      album: album,
      duration_sec: duration_sec,
      artwork_url: artwork ? String(artwork) : null,
      qualities: qualities,
      raw_json: JSON.stringify(item)
    }});
  }}
  return {{ unsupported: false, items: out }};
}})();
"#
    );
    let val = run_isolated_js(script_code, &driver, DEFAULT_JS_TIMEOUT)?;
    if val
        .get("unsupported")
        .and_then(JsonValue::as_bool)
        .unwrap_or(false)
    {
        return Err("UNSUPPORTED_SEARCH".to_string());
    }
    let items_val = val
        .get("items")
        .cloned()
        .unwrap_or_else(|| JsonValue::Array(Vec::new()));
    serde_json::from_value(items_val).map_err(|e| format!("解析搜索结果失败: {e}"))
}

fn map_quality_for_musicfree(quality: &str) -> &'static str {
    match quality.trim().to_ascii_lowercase().as_str() {
        "128k" | "low" => "low",
        "320k" | "standard" => "standard",
        "flac" | "high" | "sq" => "high",
        "flac24bit" | "hires" | "super" | "hr" => "super",
        _ => "standard",
    }
}

fn map_quality_for_lx(quality: &str) -> &'static str {
    match quality.trim().to_ascii_lowercase().as_str() {
        "128k" | "low" => "128k",
        "320k" | "standard" => "320k",
        "flac" | "high" | "sq" => "flac",
        "flac24bit" | "hires" | "super" | "hr" => "flac24bit",
        _ => "320k",
    }
}

fn infer_format_hint_from_url_or_quality(url: &str, quality: &str) -> String {
    let low = url.to_ascii_lowercase();
    let path_part = low.split('?').next().unwrap_or(&low);
    for ext in ["flac", "mp3", "m4a", "aac", "ogg", "opus", "wav"] {
        if path_part.ends_with(&format!(".{ext}")) {
            return ext.to_string();
        }
    }
    let q_low = quality.to_ascii_lowercase();
    if q_low.contains("flac") || q_low.contains("super") || q_low.contains("hires") {
        "flac".to_string()
    } else {
        "mp3".to_string()
    }
}

/// Resolves a playable/downloadable audio URL + optional headers for `track` through the JS source.
pub fn resolve_audio_url(
    script_code: &str,
    format: CustomSourceFormat,
    track: &CustomSourceTrack,
    quality: &str,
) -> Result<ResolvedCustomAudio, String> {
    let lx_q = map_quality_for_lx(quality);
    let mf_q = map_quality_for_musicfree(quality);
    let raw_item: JsonValue = serde_json::from_str(&track.raw_json).unwrap_or_else(|_| {
        serde_json::json!({
            "id": track.id,
            "songmid": track.id,
            "hash": track.id,
            "title": track.title,
            "name": track.title,
            "artist": track.artist,
            "singer": track.artist,
            "album": track.album,
            "albumName": track.album,
            "duration": track.duration_sec,
            "artwork": track.artwork_url,
            "platform": track.platform,
        })
    });

    let args_json = serde_json::json!({
        "format": match format {
            CustomSourceFormat::LxMusic => "lx",
            CustomSourceFormat::MusicFree => "musicfree",
            CustomSourceFormat::SimpleJs => "simple",
        },
        "source": if track.platform.trim().is_empty() { "wy" } else { track.platform.as_str() },
        "lxQuality": lx_q,
        "mfQuality": mf_q,
        "rawQuality": quality,
        "musicInfo": {
            "id": track.id,
            "songmid": track.id,
            "hash": track.id,
            "name": track.title,
            "title": track.title,
            "singer": track.artist,
            "artist": track.artist,
            "albumName": track.album,
            "album": track.album,
            "interval": track.duration_sec,
            "duration": track.duration_sec,
            "img": track.artwork_url,
            "meta": {
                "songId": track.id,
                "albumName": track.album,
                "picUrl": track.artwork_url
            }
        },
        "musicItem": raw_item
    });

    let driver = format!(
        r#"
(async function() {{
  const args = {args_json};
  const st = globalThis.__amlight_state || {{}};
  const exp = (globalThis.module && globalThis.module.exports) ? globalThis.module.exports : {{}};
  let res = null;
  let resolvedQuality = args.lxQuality;

  if (args.format === 'lx' || typeof (st.lxHandlers && st.lxHandlers.request) === 'function') {{
    const handler = st.lxHandlers.request;
    if (typeof handler !== 'function') throw new Error('洛雪音源未注册 request 处理函数');
    res = await handler({{
      source: args.source,
      action: 'musicUrl',
      info: {{
        type: args.lxQuality,
        musicInfo: args.musicInfo
      }}
    }});
  }} else if (typeof exp.getMediaSource === 'function') {{
    resolvedQuality = args.mfQuality;
    res = await exp.getMediaSource(args.musicItem, args.mfQuality);
  }} else if (typeof exp.getAudioUrl === 'function') {{
    resolvedQuality = args.rawQuality || args.lxQuality;
    res = await exp.getAudioUrl(args.musicItem, resolvedQuality);
  }} else {{
    throw new Error('当前自定义音源不支持解析音频链接');
  }}

  if (typeof res === 'string') {{
    return {{ url: res, headers: {{}}, quality: resolvedQuality, format_hint: '' }};
  }}
  if (res && typeof res === 'object') {{
    const u = res.url || res.src || (res.data && res.data.url) || '';
    const hdrs = res.headers || (res.userAgent ? {{ 'User-Agent': res.userAgent }} : {{}});
    const q = res.quality || resolvedQuality;
    const fmt = res.format || res.ext || res.type || '';
    return {{ url: String(u || ''), headers: hdrs, quality: String(q || ''), format_hint: String(fmt || '') }};
  }}
  throw new Error('自定义音源未返回有效音频地址');
}})();
"#
    );

    let val = run_isolated_js(script_code, &driver, DEFAULT_JS_TIMEOUT)?;
    let url = val
        .get("url")
        .and_then(JsonValue::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    let _ = validate_http_url(&url).map_err(|e| format!("自定义音源返回的播放链接无效: {e}"))?;

    let mut headers = Vec::new();
    if let Some(obj) = val.get("headers").and_then(JsonValue::as_object) {
        for (k, v) in obj {
            if let Some(vs) = v.as_str() {
                let kt = k.trim();
                if !kt.is_empty() {
                    headers.push((kt.to_string(), vs.to_string()));
                }
            }
        }
    }

    let resolved_quality = val
        .get("quality")
        .and_then(JsonValue::as_str)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(lx_q)
        .to_string();

    let mut format_hint = val
        .get("format_hint")
        .and_then(JsonValue::as_str)
        .unwrap_or("")
        .trim()
        .trim_start_matches('.')
        .to_ascii_lowercase();
    if format_hint.is_empty() {
        format_hint = infer_format_hint_from_url_or_quality(&url, &resolved_quality);
    }

    Ok(ResolvedCustomAudio {
        url,
        headers,
        quality: resolved_quality,
        format_hint,
    })
}

/// Resolves LRC/raw lyric text for `track` if the JS source exposes `getLyric(musicItem)`.
pub fn resolve_lyric(
    script_code: &str,
    track: &CustomSourceTrack,
) -> Result<Option<String>, String> {
    let raw_item: JsonValue = serde_json::from_str(&track.raw_json).unwrap_or_else(|_| {
        serde_json::json!({
            "id": track.id,
            "title": track.title,
            "artist": track.artist,
            "album": track.album,
            "platform": track.platform
        })
    });
    let driver = format!(
        r#"
(async function() {{
  const item = {raw_item};
  const exp = (globalThis.module && globalThis.module.exports) ? globalThis.module.exports : {{}};
  if (typeof exp.getLyric !== 'function') {{
    return {{ lyric: null }};
  }}
  const res = await exp.getLyric(item);
  if (typeof res === 'string') return {{ lyric: res }};
  if (res && typeof res === 'object') {{
    const raw = res.rawLrc || res.lyric || res.lrc || null;
    return {{ lyric: raw ? String(raw) : null }};
  }}
  return {{ lyric: null }};
}})();
"#
    );
    let val = run_isolated_js(script_code, &driver, DEFAULT_JS_TIMEOUT)?;
    let lyric = val
        .get("lyric")
        .and_then(JsonValue::as_str)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    Ok(lyric)
}
