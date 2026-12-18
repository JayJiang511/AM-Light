use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub const GITHUB_LATEST_RELEASE_API: &str =
    "https://api.github.com/repos/N20xDuli/AM-Light/releases/latest";

/// Minimum byte length required for a valid Windows PE installer file (`MZ` header).
pub const MIN_PE_BYTES: u64 = 64;

const PENDING_MANIFEST_FILE: &str = "pending_update.json";
const POST_UPDATE_SUMMARY_FILE: &str = "just_updated_summary.json";

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReleaseUpdateInfo {
    pub version: String,
    pub tag: String,
    pub name: String,
    pub notes: String,
    pub installer_url: String,
    pub installer_name: String,
    #[serde(default)]
    pub expected_sha256: Option<String>,
    #[serde(default)]
    pub release_url: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingUpdateManifest {
    pub version: String,
    pub tag: String,
    pub notes: String,
    pub installer_path: String,
    pub installer_name: String,
    #[serde(default)]
    pub expected_sha256: Option<String>,
    #[serde(default)]
    pub downloaded_at_unix: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PostUpdateSummary {
    pub version: String,
    pub notes: String,
    #[serde(default)]
    pub installed_at: String,
}

// ============================================================================
// Semver & Version Helpers
// ============================================================================

pub fn normalize_version(raw: &str) -> String {
    raw.trim()
        .trim_start_matches('v')
        .trim_start_matches('V')
        .trim()
        .to_string()
}

pub fn parse_semver(raw: &str) -> Option<(u32, u32, u32)> {
    let cleaned = raw
        .trim()
        .trim_start_matches('v')
        .trim_start_matches('V')
        .split('-')
        .next()?
        .split('+')
        .next()?
        .trim();
    if cleaned.is_empty() {
        return None;
    }
    let mut parts = cleaned.split('.');
    let major = parts.next()?.parse::<u32>().ok()?;
    let minor = parts.next().unwrap_or("0").parse::<u32>().ok()?;
    let patch = parts.next().unwrap_or("0").parse::<u32>().ok()?;
    Some((major, minor, patch))
}

pub fn is_newer_version(current: &str, candidate: &str) -> bool {
    match (parse_semver(current), parse_semver(candidate)) {
        (Some(cur), Some(cand)) => cand > cur,
        _ => false,
    }
}

fn current_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

// ============================================================================
// Standard AppData / LocalAppData Paths
// ============================================================================

pub fn updates_dir() -> Option<PathBuf> {
    crate::paths::updates_dir()
}

pub fn pending_update_manifest_path() -> Option<PathBuf> {
    updates_dir().map(|d| d.join(PENDING_MANIFEST_FILE))
}

pub fn post_update_summary_path() -> Option<PathBuf> {
    crate::paths::post_update_summary_path(POST_UPDATE_SUMMARY_FILE)
}

pub fn app_settings_paths() -> Vec<PathBuf> {
    crate::paths::settings_v2_paths(false)
}

// ============================================================================
// Zero-Dependency Pure-Rust SHA-256 (FIPS 180-4) & PE Validation
// ============================================================================

struct Sha256Hasher {
    state: [u32; 8],
    buf: [u8; 64],
    buf_len: usize,
    total_bytes: u64,
}

impl Sha256Hasher {
    const H_INIT: [u32; 8] = [
        0x6a09_e667,
        0xbb67_ae85,
        0x3c6e_f372,
        0xa54f_f53a,
        0x510e_527f,
        0x9b05_688c,
        0x1f83_d9ab,
        0x5be0_cd19,
    ];

    const K: [u32; 64] = [
        0x428a_2f98, 0x7137_4491, 0xb5c0_fbcf, 0xe9b5_dba5, 0x3956_c25b, 0x59f1_11f1, 0x923f_82a4,
        0xab1c_5ed5, 0xd807_aa98, 0x1283_5b01, 0x2431_85be, 0x550c_7dc3, 0x72be_5d74, 0x80de_b1fe,
        0x9bdc_06a7, 0xc19b_f174, 0xe49b_69c1, 0xefbe_4786, 0x0fc1_9dc6, 0x240c_a1cc, 0x2de9_2c6f,
        0x4a74_84aa, 0x5cb0_a9dc, 0x76f9_88da, 0x983e_5152, 0xa831_c66d, 0xb003_27c8, 0xbf59_7fc7,
        0xc6e0_0bf3, 0xd5a7_9147, 0x06ca_6351, 0x1429_2967, 0x27b7_0a85, 0x2e1b_2138, 0x4d2c_6dfc,
        0x5338_0d13, 0x650a_7354, 0x766a_0abb, 0x81c2_c92e, 0x9272_2c85, 0xa2bf_e8a1, 0xa81a_664b,
        0xc24b_8b70, 0xc76c_51a3, 0xd192_e819, 0xd699_0624, 0xf40e_3585, 0x106a_a070, 0x19a4_c116,
        0x1e37_6c08, 0x2748_774c, 0x34b0_bcb5, 0x391c_0cb3, 0x4ed8_aa4a, 0x5b9c_ca4f, 0x682e_6ff3,
        0x748f_82ee, 0x78a5_636f, 0x84c8_7814, 0x8cc7_0208, 0x90be_fffa, 0xa450_6ceb, 0xbef9_a3f7,
        0xc671_78f2,
    ];

    fn new() -> Self {
        Self {
            state: Self::H_INIT,
            buf: [0u8; 64],
            buf_len: 0,
            total_bytes: 0,
        }
    }

    fn compress_block(state: &mut [u32; 8], block: &[u8; 64]) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            let off = i * 4;
            w[i] = u32::from_be_bytes([
                block[off],
                block[off + 1],
                block[off + 2],
                block[off + 3],
            ]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }

        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = *state;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = h
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(Self::K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);

            h = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }

        state[0] = state[0].wrapping_add(a);
        state[1] = state[1].wrapping_add(b);
        state[2] = state[2].wrapping_add(c);
        state[3] = state[3].wrapping_add(d);
        state[4] = state[4].wrapping_add(e);
        state[5] = state[5].wrapping_add(f);
        state[6] = state[6].wrapping_add(g);
        state[7] = state[7].wrapping_add(h);
    }

    fn update(&mut self, mut data: &[u8]) {
        self.total_bytes = self.total_bytes.wrapping_add(data.len() as u64);
        if self.buf_len > 0 {
            let need = 64 - self.buf_len;
            if data.len() < need {
                self.buf[self.buf_len..self.buf_len + data.len()].copy_from_slice(data);
                self.buf_len += data.len();
                return;
            }
            self.buf[self.buf_len..64].copy_from_slice(&data[..need]);
            let block = self.buf;
            Self::compress_block(&mut self.state, &block);
            self.buf_len = 0;
            data = &data[need..];
        }
        while data.len() >= 64 {
            let mut block = [0u8; 64];
            block.copy_from_slice(&data[..64]);
            Self::compress_block(&mut self.state, &block);
            data = &data[64..];
        }
        if !data.is_empty() {
            self.buf[..data.len()].copy_from_slice(data);
            self.buf_len = data.len();
        }
    }

    fn finalize_hex(mut self) -> String {
        let bit_len = self.total_bytes.wrapping_mul(8);
        self.buf[self.buf_len] = 0x80;
        self.buf_len += 1;
        if self.buf_len > 56 {
            for b in &mut self.buf[self.buf_len..64] {
                *b = 0;
            }
            let block = self.buf;
            Self::compress_block(&mut self.state, &block);
            self.buf = [0u8; 64];
            self.buf_len = 0;
        }
        for b in &mut self.buf[self.buf_len..56] {
            *b = 0;
        }
        self.buf[56..64].copy_from_slice(&bit_len.to_be_bytes());
        let block = self.buf;
        Self::compress_block(&mut self.state, &block);

        let mut out = String::with_capacity(64);
        for word in self.state {
            use std::fmt::Write as _;
            let _ = write!(&mut out, "{word:08x}");
        }
        out
    }
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    let mut h = Sha256Hasher::new();
    h.update(bytes);
    h.finalize_hex()
}

fn sha256_file_hex(path: &Path) -> Result<String, String> {
    let mut f = File::open(path).map_err(|e| format!("无法打开文件校验 SHA-256: {e}"))?;
    let mut h = Sha256Hasher::new();
    let mut buf = [0u8; 65_536];
    loop {
        let n = f
            .read(&mut buf)
            .map_err(|e| format!("读取文件校验 SHA-256 失败: {e}"))?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(h.finalize_hex())
}

pub fn is_valid_pe_bytes(bytes: &[u8]) -> bool {
    (bytes.len() as u64) >= MIN_PE_BYTES && bytes[0] == b'M' && bytes[1] == b'Z'
}

pub fn is_valid_pe_file(path: &Path) -> bool {
    let Ok(meta) = fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() || meta.len() < MIN_PE_BYTES {
        return false;
    }
    let Ok(mut f) = File::open(path) else {
        return false;
    };
    let mut hdr = [0u8; 2];
    f.read_exact(&mut hdr).is_ok() && hdr == *b"MZ"
}

fn normalize_sha256_digest(raw: &str) -> Option<String> {
    let trimmed = raw
        .trim()
        .strip_prefix("sha256:")
        .or_else(|| raw.trim().strip_prefix("SHA256:"))
        .unwrap_or(raw.trim())
        .trim();
    if trimmed.len() == 64 && trimmed.bytes().all(|b| b.is_ascii_hexdigit()) {
        Some(trimmed.to_ascii_lowercase())
    } else {
        None
    }
}

pub fn verify_staged_installer(path: &Path, expected_sha256: Option<&str>) -> Result<(), String> {
    if !is_valid_pe_file(path) {
        return Err("安装包文件不存在或不是有效的 Windows 可执行文件 (PE/MZ)".to_string());
    }
    if let Some(exp_raw) = expected_sha256.filter(|s| !s.trim().is_empty()) {
        let exp = normalize_sha256_digest(exp_raw)
            .ok_or_else(|| "期望的 SHA-256 摘要格式无效".to_string())?;
        let actual = sha256_file_hex(path)?;
        if actual != exp {
            return Err(format!(
                "安装包 SHA-256 校验失败 (期望 {}, 实际 {})",
                &exp[..12],
                &actual[..12]
            ));
        }
    }
    Ok(())
}

// ============================================================================
// GitHub Release JSON & Checksum Parsing
// ============================================================================

fn find_hex64_in_str(s: &str) -> Option<String> {
    for tok in s.split(|c: char| !c.is_ascii_alphanumeric()) {
        if tok.len() == 64 && tok.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Some(tok.to_ascii_lowercase());
        }
    }
    None
}

fn mentions_non_setup_exe(line_lower: &str, installer_lower: &str) -> bool {
    if !installer_lower.is_empty() && line_lower.contains(installer_lower) {
        return false;
    }
    if line_lower.contains("am-light-setup") {
        return false;
    }
    line_lower.contains("am-light.exe")
}

/// Extracts an optional 64-char SHA-256 hex digest associated with the setup installer
/// from GitHub Release markdown notes without confusing it with `AM-Light.exe`.
pub fn extract_installer_sha256_from_body(body: &str, installer_name: &str) -> Option<String> {
    let lines: Vec<&str> = body.lines().collect();
    let inst_low = installer_name.trim().to_ascii_lowercase();

    // Pass 1: Same line mentions the exact installer filename.
    if !inst_low.is_empty() {
        for line in &lines {
            if line.to_ascii_lowercase().contains(&inst_low) {
                if let Some(hex) = find_hex64_in_str(line) {
                    return Some(hex);
                }
            }
        }
        // Pass 2: Line mentions exact installer filename; SHA-256 appears within the next 4 lines.
        for (idx, line) in lines.iter().enumerate() {
            if line.to_ascii_lowercase().contains(&inst_low) {
                for next in lines.iter().skip(idx + 1).take(4) {
                    let nl = next.to_ascii_lowercase();
                    if mentions_non_setup_exe(&nl, &inst_low) {
                        break;
                    }
                    if let Some(hex) = find_hex64_in_str(next) {
                        return Some(hex);
                    }
                }
            }
        }
    }

    // Pass 3: Line mentions `am-light-setup` (same line or within next 4 lines).
    for (idx, line) in lines.iter().enumerate() {
        let ll = line.to_ascii_lowercase();
        if ll.contains("am-light-setup") {
            if let Some(hex) = find_hex64_in_str(line) {
                return Some(hex);
            }
            for next in lines.iter().skip(idx + 1).take(4) {
                let nl = next.to_ascii_lowercase();
                if mentions_non_setup_exe(&nl, &inst_low) {
                    break;
                }
                if let Some(hex) = find_hex64_in_str(next) {
                    return Some(hex);
                }
            }
        }
    }

    // Pass 4: Fallback if body has exactly one SHA-256 line not tied to standalone AM-Light.exe.
    let mut sha_hits: Vec<String> = Vec::new();
    for line in &lines {
        let ll = line.to_ascii_lowercase();
        if (ll.contains("sha-256") || ll.contains("sha256"))
            && !mentions_non_setup_exe(&ll, &inst_low)
        {
            if let Some(hex) = find_hex64_in_str(line) {
                if !sha_hits.contains(&hex) {
                    sha_hits.push(hex);
                }
            }
        }
    }
    if sha_hits.len() == 1 {
        return sha_hits.into_iter().next();
    }
    None
}

pub fn parse_github_release_json(json: &Value) -> Result<ReleaseUpdateInfo, String> {
    let tag = json
        .get("tag_name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "GitHub Release 响应缺少 tag_name".to_string())?
        .to_string();
    if parse_semver(&tag).is_none() {
        return Err(format!("无效的版本号标签: {tag}"));
    }
    let version = normalize_version(&tag);
    let name = json
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&tag)
        .to_string();
    let notes = json
        .get("body")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    let release_url = json
        .get("html_url")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| s.starts_with("https://") || s.starts_with("http://"))
        .map(str::to_string);

    let mut picked: Option<(u8, String, String, Option<String>)> = None;
    if let Some(assets) = json.get("assets").and_then(Value::as_array) {
        for asset in assets {
            let Some(aname) = asset
                .get("name")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            let Some(url) = asset
                .get("browser_download_url")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| s.starts_with("https://"))
            else {
                continue;
            };
            let low = aname.to_ascii_lowercase();
            let priority = if low.starts_with("am-light-setup-") && low.ends_with("-x64.exe") {
                3u8
            } else if low.starts_with("am-light-setup") && low.ends_with(".exe") {
                2u8
            } else if low.contains("setup") && low.ends_with(".exe") {
                1u8
            } else {
                0u8
            };
            if priority > 0 && picked.as_ref().is_none_or(|(p, _, _, _)| priority > *p) {
                let asset_digest = asset
                    .get("digest")
                    .and_then(Value::as_str)
                    .and_then(normalize_sha256_digest);
                picked = Some((priority, aname.to_string(), url.to_string(), asset_digest));
            }
        }
    }

    let (installer_name, installer_url, asset_sha) = match picked {
        Some((_, n, u, d)) => (n, u, d),
        None => (String::new(), String::new(), None),
    };
    let expected_sha256 =
        asset_sha.or_else(|| extract_installer_sha256_from_body(&notes, &installer_name));

    Ok(ReleaseUpdateInfo {
        version,
        tag,
        name,
        notes,
        installer_url,
        installer_name,
        expected_sha256,
        release_url,
    })
}

static DOWNLOAD_IN_PROGRESS: AtomicBool = AtomicBool::new(false);

struct DownloadInProgressGuard;

impl DownloadInProgressGuard {
    fn acquire() -> Self {
        DOWNLOAD_IN_PROGRESS.store(true, Ordering::Release);
        Self
    }
}

impl Drop for DownloadInProgressGuard {
    fn drop(&mut self) {
        DOWNLOAD_IN_PROGRESS.store(false, Ordering::Release);
    }
}

/// Returns a single process-wide shared `reqwest::Client` reused across all updater HTTP calls.
pub fn shared_http_client() -> Result<std::sync::Arc<reqwest::Client>, String> {
    crate::http_client::updater_client()
}

fn cleanup_stale_updates_on_check(info: &ReleaseUpdateInfo) {
    if DOWNLOAD_IN_PROGRESS.load(Ordering::Acquire) {
        return;
    }
    let Some(dir) = updates_dir() else {
        return;
    };
    if !dir.is_dir() {
        return;
    }
    if is_newer_version(env!("CARGO_PKG_VERSION"), &info.version) {
        let keep = sanitize_installer_filename(info);
        let _ = cleanup_stale_installers_in_dir(&dir, Some(&keep));
    } else {
        let manifest_path = dir.join(PENDING_MANIFEST_FILE);
        if let Ok(txt) = fs::read_to_string(&manifest_path) {
            if let Ok(manifest) = serde_json::from_str::<PendingUpdateManifest>(&txt) {
                if !is_newer_version(env!("CARGO_PKG_VERSION"), &manifest.version) {
                    let _ = fs::remove_file(&manifest_path);
                }
            }
        }
        let _ = cleanup_stale_installers_in_dir(&dir, None);
    }
}

pub async fn fetch_latest_release_info() -> Result<ReleaseUpdateInfo, String> {
    let client = shared_http_client()?;
    let resp = client
        .get(GITHUB_LATEST_RELEASE_API)
        .timeout(Duration::from_secs(12))
        .header("Accept", "application/vnd.github+json")
        .send()
        .await
        .map_err(|e| format!("网络请求失败: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("检查更新失败: HTTP {}", resp.status().as_u16()));
    }
    let json = resp
        .json::<Value>()
        .await
        .map_err(|e| format!("解析更新信息失败: {e}"))?;
    let info = parse_github_release_json(&json)?;
    cleanup_stale_updates_on_check(&info);
    Ok(info)
}

// ============================================================================
// Atomic Disk Writes, Staging & Streaming Installer Download
// ============================================================================

fn write_bytes_atomically(path: &Path, bytes: &[u8]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("创建目录失败: {e}"))?;
    }
    static TMP_SEQ: AtomicU64 = AtomicU64::new(1);
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let fname = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("tmpfile");
    let tmp_path = path.with_file_name(format!("{fname}.{}.{seq}.tmp", std::process::id()));
    let write_res = (|| -> std::io::Result<()> {
        let mut f = File::create(&tmp_path)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        Ok(())
    })();
    if let Err(e) = write_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(format!("写入临时文件失败: {e}"));
    }
    if fs::rename(&tmp_path, path).is_ok() {
        return Ok(());
    }
    std::thread::sleep(Duration::from_millis(24));
    if fs::rename(&tmp_path, path).is_ok() {
        return Ok(());
    }
    let _ = fs::remove_file(path);
    if fs::rename(&tmp_path, path).is_ok() {
        return Ok(());
    }
    let _ = fs::remove_file(&tmp_path);
    Err(format!("原子替换文件失败: {}", path.display()))
}

fn sanitize_installer_filename(info: &ReleaseUpdateInfo) -> String {
    let raw = info
        .installer_name
        .trim()
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or("")
        .trim();
    if !raw.is_empty()
        && raw.to_ascii_lowercase().ends_with(".exe")
        && !raw.contains("..")
    {
        raw.to_string()
    } else {
        let ver = normalize_version(&info.version);
        let safe_ver = if ver.is_empty() {
            "latest".to_string()
        } else {
            ver.replace(|c: char| !c.is_ascii_alphanumeric() && c != '.', "_")
        };
        format!("AM-Light-Setup-v{safe_ver}-x64.exe")
    }
}

/// Deletes stale `AM-Light-Setup-*.exe`, leftover `.part`, and `.tmp` files in `dir`,
/// keeping `keep_filename` (if provided) and `pending_update.json`.
/// Returns the number of deleted files.
pub fn cleanup_stale_installers_in_dir(dir: &Path, keep_filename: Option<&str>) -> usize {
    let Ok(entries) = fs::read_dir(dir) else {
        return 0;
    };
    let keep = keep_filename.map(str::trim).filter(|s| !s.is_empty());
    let mut removed = 0usize;
    for entry in entries.flatten() {
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if !ft.is_file() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.eq_ignore_ascii_case(PENDING_MANIFEST_FILE) {
            continue;
        }
        if keep.is_some_and(|k| name.eq_ignore_ascii_case(k)) {
            continue;
        }
        let low = name.to_ascii_lowercase();
        let is_stale_installer =
            low.starts_with("am-light-setup") && (low.ends_with(".exe") || low.ends_with(".part"));
        let is_leftover_temp = low.ends_with(".part") || low.ends_with(".tmp");
        if (is_stale_installer || is_leftover_temp) && fs::remove_file(entry.path()).is_ok() {
            removed += 1;
        }
    }
    removed
}

fn write_pending_manifest(dir: &Path, manifest: &PendingUpdateManifest) -> Result<(), String> {
    let body = serde_json::to_string_pretty(manifest)
        .map_err(|e| format!("序列化更新清单失败: {e}"))?;
    write_bytes_atomically(&dir.join(PENDING_MANIFEST_FILE), body.as_bytes())
}

/// Offline-testable staging helper: validates PE `MZ` header and optional SHA-256,
/// atomically writes `<updates_dir>\<installer_name>`, and persists `pending_update.json`.
pub fn stage_installer_bytes_to_dir(
    updates_dir: &Path,
    info: &ReleaseUpdateInfo,
    bytes: &[u8],
) -> Result<PendingUpdateManifest, String> {
    if !is_valid_pe_bytes(bytes) {
        return Err("下载的安装包无效（缺少 Windows PE MZ 文件头）".to_string());
    }
    let computed_sha = sha256_hex(bytes);
    if let Some(exp_raw) = info.expected_sha256.as_deref().filter(|s| !s.trim().is_empty()) {
        let exp = normalize_sha256_digest(exp_raw)
            .ok_or_else(|| "期望的 SHA-256 摘要格式无效".to_string())?;
        if computed_sha != exp {
            return Err(format!(
                "安装包 SHA-256 校验失败 (期望 {}, 实际 {})",
                &exp[..12],
                &computed_sha[..12]
            ));
        }
    }
    fs::create_dir_all(updates_dir).map_err(|e| format!("创建更新目录失败: {e}"))?;
    let installer_name = sanitize_installer_filename(info);
    let final_path = updates_dir.join(&installer_name);
    let part_path = updates_dir.join(format!("{installer_name}.part"));
    let write_res = (|| -> std::io::Result<()> {
        let mut f = File::create(&part_path)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        Ok(())
    })();
    if let Err(e) = write_res {
        let _ = fs::remove_file(&part_path);
        return Err(format!("写入安装包临时文件失败: {e}"));
    }
    if fs::rename(&part_path, &final_path).is_err() {
        let _ = fs::remove_file(&final_path);
        if let Err(e) = fs::rename(&part_path, &final_path) {
            let _ = fs::remove_file(&part_path);
            return Err(format!("替换安装包文件失败: {e}"));
        }
    }
    let manifest = PendingUpdateManifest {
        version: normalize_version(&info.version),
        tag: info.tag.clone(),
        notes: info.notes.clone(),
        installer_path: final_path.to_string_lossy().into_owned(),
        installer_name: installer_name.clone(),
        expected_sha256: Some(computed_sha),
        downloaded_at_unix: current_unix_secs(),
    };
    write_pending_manifest(updates_dir, &manifest)?;
    let _ = cleanup_stale_installers_in_dir(updates_dir, Some(&installer_name));
    Ok(manifest)
}

/// Streams the GitHub release setup executable into `%LOCALAPPDATA%\AMLight\updates\<name>.part`,
/// verifies PE `MZ` header and optional SHA-256, atomically renames to `.exe`, and writes
/// `pending_update.json` atomically.
pub async fn download_installer_for_silent_update<F>(
    info: &ReleaseUpdateInfo,
    mut progress_cb: F,
    cancel_flag: Option<Arc<AtomicBool>>,
) -> Result<PendingUpdateManifest, String>
where
    F: FnMut(u64, Option<u64>) + Send,
{
    let _dl_guard = DownloadInProgressGuard::acquire();

    if !info.installer_url.starts_with("https://") {
        return Err("发布页未提供有效的 HTTPS 安装包下载链接".to_string());
    }
    let dir = updates_dir().ok_or_else(|| "无法定位 LOCALAPPDATA 更新缓存目录".to_string())?;
    fs::create_dir_all(&dir).map_err(|e| format!("创建更新目录失败: {e}"))?;

    let installer_name = sanitize_installer_filename(info);
    let final_path = dir.join(&installer_name);

    // Fast-path: reuse already verified staged installer if identical file is already on disk.
    if verify_staged_installer(&final_path, info.expected_sha256.as_deref()).is_ok() {
        let existing_len = fs::metadata(&final_path).map(|m| m.len()).unwrap_or(0);
        let computed_sha = sha256_file_hex(&final_path).ok();
        let manifest = PendingUpdateManifest {
            version: normalize_version(&info.version),
            tag: info.tag.clone(),
            notes: info.notes.clone(),
            installer_path: final_path.to_string_lossy().into_owned(),
            installer_name: installer_name.clone(),
            expected_sha256: info
                .expected_sha256
                .as_deref()
                .and_then(normalize_sha256_digest)
                .or(computed_sha),
            downloaded_at_unix: current_unix_secs(),
        };
        write_pending_manifest(&dir, &manifest)?;
        let _ = cleanup_stale_installers_in_dir(&dir, Some(&installer_name));
        progress_cb(existing_len, Some(existing_len));
        return Ok(manifest);
    }

    let client = shared_http_client()?;

    let mut resp = client
        .get(&info.installer_url)
        .timeout(Duration::from_secs(300))
        .header("Accept", "application/octet-stream")
        .send()
        .await
        .map_err(|e| format!("下载安装包失败: {e}"))?;

    if !resp.status().is_success() {
        return Err(format!("下载安装包 HTTP {}", resp.status().as_u16()));
    }

    let total_len = resp.content_length();
    let part_path = dir.join(format!("{installer_name}.part"));
    let mut part_file =
        File::create(&part_path).map_err(|e| format!("创建下载临时文件失败: {e}"))?;
    let mut hasher = Sha256Hasher::new();
    let mut downloaded = 0u64;
    let mut header_buf = [0u8; 2];
    let mut header_filled = 0usize;

    progress_cb(0, total_len);

    loop {
        if cancel_flag
            .as_ref()
            .is_some_and(|f| f.load(Ordering::Acquire))
        {
            drop(part_file);
            let _ = fs::remove_file(&part_path);
            return Err("cancelled".to_string());
        }
        match resp.chunk().await {
            Ok(Some(chunk)) => {
                if header_filled < 2 {
                    let take = (2 - header_filled).min(chunk.len());
                    header_buf[header_filled..header_filled + take]
                        .copy_from_slice(&chunk[..take]);
                    header_filled += take;
                }
                if let Err(e) = part_file.write_all(&chunk) {
                    drop(part_file);
                    let _ = fs::remove_file(&part_path);
                    return Err(format!("写入下载数据失败: {e}"));
                }
                hasher.update(&chunk);
                downloaded = downloaded.saturating_add(chunk.len() as u64);
                progress_cb(downloaded, total_len);
            }
            Ok(None) => break,
            Err(e) => {
                drop(part_file);
                let _ = fs::remove_file(&part_path);
                return Err(format!("安装包下载中断: {e}"));
            }
        }
    }

    if let Err(e) = part_file.sync_all() {
        drop(part_file);
        let _ = fs::remove_file(&part_path);
        return Err(format!("同步下载文件失败: {e}"));
    }
    drop(part_file);

    if downloaded < MIN_PE_BYTES || header_filled < 2 || header_buf != *b"MZ" {
        let _ = fs::remove_file(&part_path);
        return Err("下载的安装包无效（文件不完整或缺少 PE MZ 头）".to_string());
    }

    let computed_sha = hasher.finalize_hex();
    if let Some(exp_raw) = info.expected_sha256.as_deref().filter(|s| !s.trim().is_empty()) {
        let exp = normalize_sha256_digest(exp_raw)
            .ok_or_else(|| "期望的 SHA-256 摘要格式无效".to_string())?;
        if computed_sha != exp {
            let _ = fs::remove_file(&part_path);
            return Err(format!(
                "安装包 SHA-256 校验失败 (期望 {}, 实际 {})",
                &exp[..12],
                &computed_sha[..12]
            ));
        }
    }

    if fs::rename(&part_path, &final_path).is_err() {
        let _ = fs::remove_file(&final_path);
        if let Err(e) = fs::rename(&part_path, &final_path) {
            let _ = fs::remove_file(&part_path);
            return Err(format!("保存已下载安装包失败: {e}"));
        }
    }

    let manifest = PendingUpdateManifest {
        version: normalize_version(&info.version),
        tag: info.tag.clone(),
        notes: info.notes.clone(),
        installer_path: final_path.to_string_lossy().into_owned(),
        installer_name: installer_name.clone(),
        expected_sha256: Some(computed_sha),
        downloaded_at_unix: current_unix_secs(),
    };
    write_pending_manifest(&dir, &manifest)?;
    let _ = cleanup_stale_installers_in_dir(&dir, Some(&installer_name));
    Ok(manifest)
}

// ============================================================================
// Staged Update Inspection, Settings Merge & Silent Update Launching
// ============================================================================

pub fn find_staged_installer_in_manifest(
    manifest_path: &Path,
    target_version: &str,
) -> Option<PathBuf> {
    let txt = fs::read_to_string(manifest_path).ok()?;
    let manifest: PendingUpdateManifest = serde_json::from_str(&txt).ok()?;
    if normalize_version(&manifest.version) != normalize_version(target_version) {
        return None;
    }
    let path = PathBuf::from(&manifest.installer_path);
    verify_staged_installer(&path, manifest.expected_sha256.as_deref())
        .ok()
        .map(|()| path)
}

pub fn find_staged_installer_for_version(target_version: &str) -> Option<PathBuf> {
    let manifest_path = pending_update_manifest_path()?;
    find_staged_installer_in_manifest(&manifest_path, target_version)
}

pub fn should_trigger_pending_update(
    auto_download_silent_install: bool,
    current_version: &str,
    manifest: &PendingUpdateManifest,
) -> bool {
    if !auto_download_silent_install {
        return false;
    }
    if !is_newer_version(current_version, &manifest.version) {
        return false;
    }
    let path = Path::new(&manifest.installer_path);
    verify_staged_installer(path, manifest.expected_sha256.as_deref()).is_ok()
}

/// Reads `auto_download_silent_install` from the most recently modified valid `settings_v2.json`
/// in `paths` (matching `AppSettings::load_from_paths_raw` recency precedence).
pub fn read_auto_download_silent_install_from_paths(paths: &[PathBuf]) -> bool {
    let mut best: Option<(SystemTime, bool)> = None;
    for p in paths {
        let Ok(txt) = fs::read_to_string(p) else {
            continue;
        };
        let Ok(val) = serde_json::from_str::<Value>(&txt) else {
            continue;
        };
        let Some(obj) = val.as_object() else {
            continue;
        };
        let enabled = obj
            .get("auto_download_silent_install")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let mtime = fs::metadata(p)
            .and_then(|m| m.modified())
            .unwrap_or(UNIX_EPOCH);
        if best.as_ref().is_none_or(|(bt, _)| mtime >= *bt) {
            best = Some((mtime, enabled));
        }
    }
    best.map(|(_, b)| b).unwrap_or(false)
}

/// Safely merges `"auto_download_silent_install": <enabled>` into an existing `settings_v2.json`
/// object string while preserving 100% of all other keys and nested values.
pub fn merge_auto_download_setting_into_json(existing_json: Option<&str>, enabled: bool) -> String {
    let mut obj = existing_json
        .and_then(|raw| serde_json::from_str::<Value>(raw).ok())
        .and_then(|v| match v {
            Value::Object(m) => Some(m),
            _ => None,
        })
        .unwrap_or_else(Map::new);
    obj.insert(
        "auto_download_silent_install".to_string(),
        Value::Bool(enabled),
    );
    serde_json::to_string_pretty(&Value::Object(obj)).unwrap_or_else(|_| {
        format!(
            "{{\n  \"auto_download_silent_install\": {}\n}}\n",
            if enabled { "true" } else { "false" }
        )
    })
}

pub fn build_silent_update_args(
    parent_pid: u32,
    target_dir: &Path,
    launch_after: bool,
) -> Vec<String> {
    let mut args = vec!["--silent-update".to_string()];
    if launch_after {
        args.push("--launch-after".to_string());
    }
    args.push("--parent-pid".to_string());
    args.push(parent_pid.to_string());
    args.push("--target-dir".to_string());
    args.push(target_dir.to_string_lossy().into_owned());
    args
}

/// Early startup hook called at the very beginning of `main()` before window creation.
/// Returns `true` if a staged newer installer was spawned in silent-update mode (caller should exit immediately).
pub fn try_launch_pending_silent_update_on_startup(current_version: &str) -> bool {
    if std::env::args().skip(1).any(|a| {
        a.eq_ignore_ascii_case("--no-auto-update") || a.eq_ignore_ascii_case("--skip-auto-update")
    }) {
        return false;
    }

    let enabled = read_auto_download_silent_install_from_paths(&app_settings_paths());
    if !enabled {
        return false;
    }

    let Some(manifest_path) = pending_update_manifest_path() else {
        return false;
    };
    let Ok(txt) = fs::read_to_string(&manifest_path) else {
        return false;
    };
    let Ok(manifest) = serde_json::from_str::<PendingUpdateManifest>(&txt) else {
        return false;
    };

    // Clean up obsolete pending manifests and old staged installers once current version has caught up or surpassed it.
    if !is_newer_version(current_version, &manifest.version) {
        let _ = fs::remove_file(&manifest_path);
        if let Some(dir) = manifest_path.parent() {
            let _ = cleanup_stale_installers_in_dir(dir, None);
        }
        return false;
    }

    if !should_trigger_pending_update(enabled, current_version, &manifest) {
        return false;
    }

    let Some(target_dir) = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf))
    else {
        return false;
    };

    let installer_path = PathBuf::from(&manifest.installer_path);
    let args = build_silent_update_args(std::process::id(), &target_dir, true);

    let mut cmd = std::process::Command::new(&installer_path);
    cmd.args(&args);
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000 /* CREATE_NO_WINDOW */);
    }

    match cmd.spawn() {
        Ok(_) => {
            crate::logger::info(
                "updater",
                &format!(
                    "Launched staged silent updater {} -> v{} in {}",
                    installer_path.display(),
                    manifest.version,
                    target_dir.display()
                ),
            );
            true
        }
        Err(e) => {
            crate::logger::warn(
                "updater",
                &format!("Failed to spawn staged silent updater: {e}"),
            );
            false
        }
    }
}

/// Immediately spawns a verified installer executable in silent-update mode so the running app
/// can close cleanly via `WM_CLOSE`, be atomically replaced, and relaunch into the new version.
pub fn launch_installer_silent_now(
    installer_path: &Path,
    target_dir: Option<&Path>,
    info: Option<&ReleaseUpdateInfo>,
) -> Result<(), String> {
    verify_staged_installer(
        installer_path,
        info.and_then(|i| i.expected_sha256.as_deref()),
    )?;

    if let (Some(rel), Some(dir)) = (info, updates_dir()) {
        let manifest = PendingUpdateManifest {
            version: normalize_version(&rel.version),
            tag: rel.tag.clone(),
            notes: rel.notes.clone(),
            installer_path: installer_path.to_string_lossy().into_owned(),
            installer_name: sanitize_installer_filename(rel),
            expected_sha256: rel.expected_sha256.clone(),
            downloaded_at_unix: current_unix_secs(),
        };
        let _ = write_pending_manifest(&dir, &manifest);
    }

    let resolved_dir = match target_dir {
        Some(d) => d.to_path_buf(),
        None => std::env::current_exe()
            .map_err(|e| format!("无法获取当前程序路径: {e}"))?
            .parent()
            .ok_or_else(|| "无法获取当前程序目录".to_string())?
            .to_path_buf(),
    };

    let args = build_silent_update_args(std::process::id(), &resolved_dir, true);
    let mut cmd = std::process::Command::new(installer_path);
    cmd.args(&args);
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000 /* CREATE_NO_WINDOW */);
    }
    cmd.spawn()
        .map_err(|e| format!("启动自动更新安装程序失败: {e}"))?;
    Ok(())
}

// ============================================================================
// Post-Update Summary ("What's New" / 更新概要)
// ============================================================================

pub fn embedded_changelog_summary(version: &str) -> String {
    let ver = normalize_version(version);
    match ver.as_str() {
        "0.2.13" => format!(
            "AM Light v{ver} 更新概要 / What's New:\n\
             • 新增极简模式（侧栏宽度正方形窗口、发现/资料库/播放列表分组下钻与底部播放栏，Ctrl+M 切换）\n\
             • 歌词上浮距离支持三档调节（轻柔 / 适中 / 明显），重构 TTML 原生多音节强调与英文长词微飘动效\n\
             • 优化中/日/韩歌词字重、字号与抗锯齿，中文波浪动效更克制；歌词页失焦保持动态封面，长曲名边缘渐变滚动\n\
             • 新增自适应性能策略（硬件负载与内存压力分级保护）及 D2D 离屏脏区稳定性修复\n\
             • 跨平台歌单迁移升级 6 路并发加速匹配（支持即时中止），QQ 音乐歌单分页同步上限提升至 5,000 首\n\
             • 新增启动自动检查更新、后台静默更新安装及更新概要提示"
        ),
        "0.2.14" => format!(
            "AM Light v{ver} 更新概要 / What's New:\n\
             【已修复 Bug】\n\
             • 修复 Live 曲目动态封面串为正式专辑动态封面的问题（Issue #2）\n\
             • 歌手主页补全 5 大官方发行视图（专辑 / EP 与单曲 / 现场专辑 / 合辑 / 精选集）\n\
             • 全面适配新版 AMPLibraryAgent 1.1792+ 命令表兼容与启动/错播检测\n\
             • 修复自传 iCloud 曲目播放、混合歌单双向切歌及云端上传检测多项问题\n\
             • 修复网易云音乐私人 FM 仅 3 首限制，支持自动无限续播\n\
             【新增功能】\n\
             • 新增本地硬盘与 NAS 原生播放器（支持 SMB 共享 / WebDAV / Subsonic / Navidrome）\n\
             • 新增 B 站纯音频流播放器与定时关闭功能，适合 ASMR / 白噪音 / 故事电台\n\
             • 新增 Windows 系统托盘图标与首次关闭窗口询问（最小化到托盘或直接退出）\n\
             • 音频输出设备升级为悬浮选择窗，新增「跟随系统默认」动态切换\n\
             • 网易云音乐新增「心动模式」一键开启，顶部「一起听」双人图标优化并在歌词页自动隐藏\n\
             【实验性 / 测试功能说明】\n\
             • 「多源上传资料库 / 虚拟歌单」与「Spotify 播放引擎（内置 Edge Widevine）」目前均为测试/实验性功能，可能存在较多 Bug，欢迎提交 Issue 反馈！"
        ),
        "0.2.15" => format!(
            "AM Light v{ver} 更新概要 / What's New:\n\
             【已修复 Bug】\n\
             • 修复本地音乐含中文及 # 路径（如 MC#）播放时切片崩溃卡死、点击「下一首」偶发无声与 .ogg 缺解码器错误提示\n\
             • 修复播放中点击暂停导致进度条倒退与歌词抽搐（覆盖全播放后端与歌词时钟）\n\
             • 修复全屏/歌词页切换后左上角「编辑」按钮弹簧震荡抽搐，以及歌词页顶部右侧点击不可见歌词误跳转\n\
             • 修复多声部（x-bg）歌词模糊异常、点击关闭按钮未最小化到系统托盘、Apple Music 艺人头像无法显示与详情页连续返回数据错位\n\
             【新增与优化】\n\
             • 歌词页新增封面/动态封面清晰度三档设置（自动 / 开启压缩 / 关闭压缩），2K/4K 屏自动开启高清动态与静态封面\n\
             • 歌词页加载态升级为呼吸三点动效与匹配成功模糊渐入过渡；底部新增永久自动隐藏的 iPadOS 风格小白条\n\
             • 精简播放准备期加载态（移除封面转圈遮罩，仅保留播放控件加载动画）；重构返回导航并支持滚动位置恢复、鼠标侧键与 Alt+←\n\
             • Apple Music 原生「下一首播放」支持即时插入待播清单；多艺人曲目支持自由选择前往任意一位艺人主页；杜比全景声标注搁置说明"
        ),
        "0.2.16" => format!(
            "AM Light v{ver} 更新概要 / What's New:\n\
             【已修复 Bug】\n\
             • 修复本地音乐含中文及 # 路径（如 MC#）播放时切片崩溃卡死、点击「下一首」偶发无声与 .ogg 缺解码器错误提示\n\
             • 修复播放中点击暂停导致进度条倒退与歌词抽搐（覆盖全播放后端与歌词时钟）\n\
             • 修复全屏/歌词页切换后左上角「编辑」按钮弹簧震荡抽搐，以及歌词页顶部右侧点击不可见歌词误跳转\n\
             • 修复多声部（x-bg）歌词模糊异常、点击关闭按钮未最小化到系统托盘、Apple Music 艺人头像无法显示与详情页连续返回数据错位\n\
             【新增与优化】\n\
             • 歌词页新增封面/动态封面清晰度三档设置（自动 / 开启压缩 / 关闭压缩），2K/4K 屏自动开启高清动态与静态封面\n\
             • 歌词页加载态升级为呼吸三点动效与匹配成功模糊渐入过渡；底部新增永久自动隐藏的 iPadOS 风格小白条\n\
             • 精简播放准备期加载态（移除封面转圈遮罩，仅保留播放控件加载动画）；重构返回导航并支持滚动位置恢复、鼠标侧键与 Alt+←\n\
             • Apple Music 原生「下一首播放」支持即时插入待播清单；多艺人曲目支持自由选择前往任意一位艺人主页；杜比全景声标注搁置说明\n\
             • Apple Music 网页版升级为静默后台零渲染引擎，支持登录后自动隐藏窗口与 Edge 配置文件锁残留自愈（不推荐，优先建议原生无损后端）\n\
             【实验性 / 说明】\n\
             • 「多源上传资料库 / 虚拟歌单」与「Spotify 网页引擎」仍为实验性功能；「Apple Music 网页版」因音质上限为 AAC 256kbps 且依赖本机 Edge 进程，已标注为不推荐，建议优先使用 Apple Music 原生无损后端"
        ),
        "0.2.17" => format!(
            "AM Light v{ver} 更新概要 / What's New:\n\
             【新增内容】\n\
             • 新增界面无响应诊断与报错弹窗，异常卡顿时自动保存卡死日志并支持重试或退出\n\
             • 新增播放控制与切歌超时保护，超时自动恢复界面并显示错误提示\n\
             • 启动时检测到上次异常崩溃或卡死日志，自动弹出横幅提醒查看\n\
             【Bug 修复】\n\
             • 修复未播放歌曲时点击下一首或上一首，随后点歌导致程序卡死的问题\n\
             • 修复未播放或到达队列边界时点击切歌，播放按钮持续转圈加载的问题\n\
             • 修复系统文件选择框、打开外部链接及本地/NAS 离线文件导致的界面假死\n\
             • 修复多播放后端切换、空间音频与动态封面释放及系统媒体控制偶发卡顿\n\
             • 修复关闭程序时后台引擎清理耗时过长导致退出卡住的问题"
        ),
        "0.3.0" => format!(
            "AM Light v{ver} 更新概要 / What's New:\n\
             【新增内容】\n\
             • 升级网易云、QQ 音乐、B 站音频与 Spotify 的主页、听歌记录、详情与歌词能力（新增 B 站 Hi-Res 专区）\n\
             • 新增全音乐源侧边栏常驻「本地音乐」入口，支持启动自动识别歌词库、目录实时更新及内嵌/外置/GBK 歌词\n\
             • 升级本地歌曲封面与歌词匹配，支持单图兜底、并发在线补全、滚动按需加载、QQ 音乐词源与手动重新匹配\n\
             • 新增 QQ 音乐扫码登录（支持 QQ 扫码与微信扫码）与通用歌单 JSON 导出\n\
             • 重构液态玻璃效果并支持风格、折射与色散调节，新增自定义背景（纯色/静图/动图/SVG/视频）与歌词字体自定义\n\
             • 新增「繁体歌词自动隐藏翻译」开关（默认开启，支持单曲临时展开）与专辑/歌单封面回退动画\n\
             【Bug 修复】\n\
             • 修复高采样率输出下，网易云与 QQ 音乐音源在 32k/64k 频段出现频谱镜像复制的问题\n\
             • 修复外置 SMTC 模式无法控制 QQ 音乐等外部播放器的问题\n\
             • 修复 QQ 音乐源播放一段时间后点击歌词跳转出现音画不同步的问题\n\
             • 修复拖动进度条或点击上一首/下一首时偶发无声的问题\n\
             • 修复暂停并恢复播放后，进度条与歌词出现延时或偏快的问题\n\
             • 修复设置 QQ 音乐 Cookie 后部分直链曲目仍提示无版权的问题，并细化失败原因提示\n\
             • 修复艺人主页过渡回弹、封面展开背景受侧栏限制、液态玻璃浮窗黑底与关闭回弹偏移问题\n\
             【其他改动】\n\
             • 优化万级曲库滚动、冷扫描与快滚封面加载，优化界面无响应诊断时机减少启动误报\n\
             • 优化歌词页流光背景渲染精度并加入抖动处理，改善暗部渐变色彩断层（支持切换轻量兼容模式）\n\
             • 已知性能说明：本版本的歌词流光背景与液态玻璃存在较大性能开销，GPU 占用可能达到之前版本的两倍左右（实测单次高精度流光烘焙 GPU 耗时较 v0.2.17 上升约 36%），将在后续版本优化\n\
             • 维护节奏说明：当前代码库正在进行工程化整理与模块拆分（单文件已近 6 万行），下次更新可能需要较长时间"
        ),
        "0.3.1" => format!(
            "AM Light v{ver} 更新概要 / What's New:\n\
             【新增内容】\n\
             • 新增浅色模式（支持深色/浅色/跟随系统）、毛玻璃光影侧边栏、连续曲率圆角与新应用图标\n\
             • 新增设置页概览卡片、顶部胶囊导航、分组折叠与 Apple Music 原生后端配置引导\n\
             • 新增 Apple Music 原生 WASAPI 独占输出（绕过 SRC，可在播控栏与歌词菜单开关）\n\
             • 新增独立系统全局播放/暂停/切歌快捷键（默认关闭）\n\
             • 新增可视化 AudioLink 多模式、曲面舞台、内置节拍/KIAI 检测与歌词/可视化全屏模式\n\
             • 新增视觉渲染高/中/低三档切换（默认低档）、歌词强调分开调节与本地音乐分栏视图\n\
             【Bug 修复】\n\
             • 修复 Apple Music 原生后端单曲循环点歌错播上一首及下一首无响应问题（#4）\n\
             • 修复随机播放无法热切换、本地音乐进度卡 00:00、暂停进度倒退与逐字歌词错位问题\n\
             • 修复设置页开关动画冲突导致的按钮抖动与高 CPU 占用，以及播放时待播列表缺少动画的问题\n\
             • 修复跨后端侧栏歌单串扰、AudioLink 无法点击控件与拖动窗口、最小化到托盘失效及空闲封面图标越界\n\
             【其他改动】\n\
             • 优化液态玻璃、侧栏反射、音频重采样、曲库缓存与 AudioLink 按需启停，降低运行与空闲资源占用\n\
             • 优化安装器压缩与内置资源体积，减小安装包大小\n\
             • 调整详情页切换动效、浅色模式液态玻璃阴影与歌词动效解耦，并在关于页补充 AMExclusive 开源致谢"
        ),
        "0.4.0" => format!(
            "AM Light v{ver} 更新概要 / What's New:\n\
             【新增内容】\n\
             • 新增桌面悬浮歌词，支持自由拖动、穿透锁定、逐字上浮发光、多声部与置顶任务栏上方\n\
             • 支持液态玻璃、毛玻璃与 Solid 三种表面材质，毛玻璃支持不透明度、精细度与四组合单层描边开关\n\
             • 新增自定义主题 4 角色配色、纯色渐变背景与自定义液态玻璃底色\n\
             • 新增自定义音源支持（.js 沙盒在线或本地导入）与歌曲下载管理\n\
             • 新增多平台歌曲评论弹窗（网易云音乐、QQ 音乐、酷狗）、设置页二级分类导航与三步登录指引\n\
             • 支持 B 站视频播放、弹幕、评论、搜索翻页与「百万录音棚」内容\n\
             • 新增歌单手动刷新与清理缓存（内置 3 秒防风控间隔，#10）及双击所有播放列表/收藏夹进 Cover Flow\n\
             • 新增页面右侧进度条、资料库 A–Z 首字母索引与专辑/艺人简介滚动淡出\n\
             【Bug 修复】\n\
             • 修复部分本地 OGG 音频无法播放或闪退问题（内置 Vorbis/Opus/FLAC 解码，#9）及含 #/中文路径异常\n\
             • 修复视频背景不显示、歌词底部边缘断层及低配设备卡顿后歌词抽搐不同步问题\n\
             • 修复老旧设备与 Windows 10/7 下托盘图标和全局快捷键注册失败问题\n\
             • 修复部分旧显卡进入 AudioLink 闪退、偶发掉帧增多及专辑悬停播放按钮消失不即时问题\n\
             • 修复专辑曲目封面闪黑、专辑切换动画期间侧栏反射消失、Cover Flow 倒影异常及 B 站电台封面错配\n\
             【其他改动】\n\
             • 调整 B 站主页与新发现（HiRes录音室、专注音频与白噪音、ASMR助眠、博客杂谈、听书）及资料库 4 项\n\
             • 将 B 站侧栏播放列表改为收藏夹，并新增独立可折叠「订阅的合集」（至少 2 集视频）\n\
             • 调整网易云心动模式至右上顶栏一起听左侧，迷你模式改为环形进度悬浮胶囊，统一 Hi-Res 单色标\n\
             • 调整本地音乐排序与液态玻璃控件、歌单详情播放居中与静默刷新动效，并移除 Cover Flow 彩蛋通知"
        ),
        "0.4.1" | _ => format!(
            "AM Light v{ver} 更新概要 / What's New:\n\
             【新增内容】\n\
             • 新增酷狗音乐原生后端，支持扫码与 Cookie 登录、每日推荐、VIP 流回退与 KRC 逐字歌词\n\
             • 新增插件系统与插件中心，支持 QuickJS 扩展、主题与歌词预设包、.amviz 着色器、自定义歌词舞台（Direct2D Canvas 与按需 WebView2）、伴侣网关与 AutoEQ/CLAP DSP\n\
             • 新增独立无边框设置窗口，支持预热与隐藏复用、打开淡入过渡、分类切换过渡与惯性滚动\n\
             • 新增歌词页右下角翻译浮窗，提供开关翻译、开关发音与前往设置三项快捷操作\n\
             • 新增可选歌词音质标识（默认关闭），支持编码/规格/码率开关、图标样式、金色或单色图标与可选边框填充\n\
             • 新增按语言自定义歌词字体与详情页排序及浮层式级联子菜单\n\
             【Bug 修复】\n\
             • 修复独立设置窗口在 Windows 11 下的圆角异常与打开白边闪烁问题\n\
             • 修复侧栏毛玻璃竖条纹（FP16 + 空间抖动）、宽窄切换与近方形窗口封面过小问题\n\
             • 修复本地搜索、评论性能、托盘图标注册与 DIB 兼容应用图标显示问题\n\
             【其他改动】\n\
             • 统一歌词页宽模式与窄模式的顶栏和右下角扁平图标样式，移除多余玻璃边框与填充\n\
             • 重构逐字上浮缩放为无裁剪 DrawGlyphRun，统一全局液态玻璃方向性高光与三点浮窗展开节奏"
        ),
    }
}

/// Consumes `just_updated_summary.json` if present (and matching or newer than `current_version`),
/// or falls back to the built-in summary when `last_seen_version` is non-empty and differs from
/// `current_version`. Purely path-parameterized so unit tests never touch live AppData.
pub fn load_and_consume_post_update_summary_from(
    summary_path: &Path,
    current_version: &str,
    last_seen_version: &str,
) -> Option<PostUpdateSummary> {
    let cur_norm = normalize_version(current_version);
    if summary_path.is_file() {
        let parsed = fs::read_to_string(summary_path)
            .ok()
            .and_then(|txt| serde_json::from_str::<PostUpdateSummary>(&txt).ok());
        // Always consume once so stale/invalid marker files never loop forever.
        let _ = fs::remove_file(summary_path);

        if let Some(mut summary) = parsed {
            let sum_norm = normalize_version(&summary.version);
            let version_ok = sum_norm.is_empty()
                || sum_norm == cur_norm
                || match (parse_semver(&cur_norm), parse_semver(&sum_norm)) {
                    (Some(cur), Some(sum)) => sum >= cur,
                    _ => true,
                };
            if version_ok {
                if sum_norm.is_empty() {
                    summary.version = cur_norm.clone();
                } else {
                    summary.version = sum_norm;
                }
                if summary.notes.trim().is_empty() {
                    summary.notes = embedded_changelog_summary(&summary.version);
                }
                return Some(summary);
            }
        }
    }

    let seen_norm = normalize_version(last_seen_version);
    if !seen_norm.is_empty() && seen_norm != cur_norm {
        return Some(PostUpdateSummary {
            version: cur_norm.clone(),
            notes: embedded_changelog_summary(&cur_norm),
            installed_at: String::new(),
        });
    }

    None
}

pub fn load_and_consume_post_update_summary(
    current_version: &str,
    last_seen_version: &str,
) -> Option<PostUpdateSummary> {
    if let Some(path) = post_update_summary_path() {
        load_and_consume_post_update_summary_from(&path, current_version, last_seen_version)
    } else {
        let cur_norm = normalize_version(current_version);
        let seen_norm = normalize_version(last_seen_version);
        if !seen_norm.is_empty() && seen_norm != cur_norm {
            Some(PostUpdateSummary {
                version: cur_norm.clone(),
                notes: embedded_changelog_summary(&cur_norm),
                installed_at: String::new(),
            })
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_changelog_summary_v0214_covers_key_features() {
        let s14 = embedded_changelog_summary("v0.2.14");
        assert!(s14.contains("v0.2.14"));
        assert!(s14.contains("已修复 Bug"));
        assert!(s14.contains("Issue #2"));
        assert!(s14.contains("系统托盘"));
        assert!(s14.contains("跟随系统默认"));
        assert!(s14.contains("心动模式"));
        assert!(s14.contains("私人 FM"));
        assert!(s14.contains("一起听"));
        assert!(s14.contains("AMPLibraryAgent"));
        assert!(s14.contains("NAS"));
        assert!(s14.contains("多源上传资料库"));
        assert!(s14.contains("Spotify"));
        assert!(s14.contains("实验性"));
        assert!(s14.contains("Bug"));

        let s13 = embedded_changelog_summary("0.2.13");
        assert!(s13.contains("v0.2.13"));
        assert!(s13.contains("极简模式"));
    }

    #[test]
    fn embedded_changelog_summary_v0215_covers_key_features() {
        let s15 = embedded_changelog_summary("v0.2.15");
        assert!(s15.contains("v0.2.15"));
        assert!(s15.contains("已修复 Bug"));
        assert!(s15.contains("新增与优化"));
        assert!(s15.contains("MC#"));
        assert!(s15.contains(".ogg"));
        assert!(s15.contains("进度条倒退"));
        assert!(s15.contains("弹簧震荡"));
        assert!(s15.contains("x-bg"));
        assert!(s15.contains("系统托盘"));
        assert!(s15.contains("艺人头像"));
        assert!(s15.contains("清晰度三档设置"));
        assert!(s15.contains("呼吸三点"));
        assert!(s15.contains("小白条"));
        assert!(s15.contains("Alt+←"));
        assert!(s15.contains("下一首播放"));
        assert!(s15.contains("多艺人"));
        assert!(s15.contains("杜比全景声"));
    }

    #[test]
    fn embedded_changelog_summary_v0216_covers_key_features() {
        let s16 = embedded_changelog_summary("v0.2.16");
        assert!(s16.contains("v0.2.16"));
        assert!(s16.contains("已修复 Bug"));
        assert!(s16.contains("新增与优化"));
        assert!(s16.contains("实验性 / 说明"));
        assert!(s16.contains("MC#"));
        assert!(s16.contains(".ogg"));
        assert!(s16.contains("进度条倒退"));
        assert!(s16.contains("弹簧震荡"));
        assert!(s16.contains("x-bg"));
        assert!(s16.contains("系统托盘"));
        assert!(s16.contains("艺人头像"));
        assert!(s16.contains("清晰度三档设置"));
        assert!(s16.contains("呼吸三点"));
        assert!(s16.contains("小白条"));
        assert!(s16.contains("Alt+←"));
        assert!(s16.contains("下一首播放"));
        assert!(s16.contains("多艺人"));
        assert!(s16.contains("杜比全景声"));
        assert!(s16.contains("后台零渲染引擎"));
        assert!(s16.contains("锁残留自愈"));
        assert!(s16.contains("不推荐"));
        assert!(s16.contains("AAC 256kbps"));
        assert!(s16.contains("Spotify"));
    }

    #[test]
    fn embedded_changelog_summary_v0217_covers_key_features() {
        let s17 = embedded_changelog_summary("v0.2.17");
        assert!(s17.contains("v0.2.17"));
        assert!(s17.contains("新增内容"));
        assert!(s17.contains("Bug 修复"));
        assert!(s17.contains("界面无响应诊断"));
        assert!(s17.contains("卡死日志"));
        assert!(s17.contains("超时保护"));
        assert!(s17.contains("横幅提醒"));
        assert!(s17.contains("未播放歌曲时点击下一首或上一首"));
        assert!(s17.contains("持续转圈加载"));
        assert!(s17.contains("本地/NAS 离线文件"));
        assert!(s17.contains("动态封面释放"));
        assert!(s17.contains("退出卡住"));
    }

    #[test]
    fn embedded_changelog_summary_v030_covers_key_features() {
        let s30 = embedded_changelog_summary("v0.3.0");
        assert!(s30.contains("v0.3.0"));
        assert!(s30.contains("新增内容"));
        assert!(s30.contains("Bug 修复"));
        assert!(s30.contains("其他改动"));
        assert!(s30.contains("本地音乐"));
        assert!(s30.contains("QQ 音乐扫码登录"));
        assert!(s30.contains("繁体歌词自动隐藏翻译"));
        assert!(s30.contains("拖动进度条"));
        assert!(s30.contains("延时或偏快"));
        assert!(s30.contains("色彩断层"));
    }

    #[test]
    fn embedded_changelog_summary_v031_covers_key_features() {
        let s31 = embedded_changelog_summary("v0.3.1");
        assert!(s31.contains("v0.3.1"));
        assert!(s31.contains("新增内容"));
        assert!(s31.contains("Bug 修复"));
        assert!(s31.contains("其他改动"));
        assert!(s31.contains("浅色模式"));
        assert!(s31.contains("WASAPI 独占输出"));
        assert!(s31.contains("全局播放/暂停/切歌快捷键"));
        assert!(s31.contains("AudioLink"));
        assert!(s31.contains("按钮抖动"));
        assert!(s31.contains("AMExclusive"));
    }

    #[test]
    fn embedded_changelog_summary_v040_covers_key_features() {
        let s40 = embedded_changelog_summary("v0.4.0");
        assert!(s40.contains("v0.4.0"));
        assert!(s40.contains("新增内容"));
        assert!(s40.contains("Bug 修复"));
        assert!(s40.contains("其他改动"));
        assert!(s40.contains("桌面悬浮歌词"));
        assert!(s40.contains("单层描边开关"));
        assert!(s40.contains("自定义音源"));
        assert!(s40.contains("OGG"));
        assert!(s40.contains("订阅的合集"));
        assert!(s40.contains("Cover Flow"));
    }

    #[test]
    fn embedded_changelog_summary_v041_covers_key_features() {
        let s41 = embedded_changelog_summary("v0.4.1");
        assert!(s41.contains("v0.4.1"));
        assert!(s41.contains("新增内容"));
        assert!(s41.contains("Bug 修复"));
        assert!(s41.contains("其他改动"));
        assert!(s41.contains("酷狗音乐"));
        assert!(s41.contains("插件系统"));
        assert!(s41.contains("独立无边框设置窗口"));
        assert!(s41.contains("翻译浮窗"));
        assert!(s41.contains("默认关闭"));
    }
}
