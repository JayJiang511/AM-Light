//! Per-plugin scoped Windows DPAPI secret storage and non-secret plugin config persistence.
//!
//! Each plugin's secrets are encrypted with `CryptProtectData` (`CRYPTPROTECT_UI_FORBIDDEN`)
//! bound to per-plugin entropy (`"AMLight.PluginSecret.v1:<plugin_id>"`), so ciphertext created
//! for one plugin cannot be decrypted under another plugin's ID. Plaintext and entropy buffers
//! are scrubbed via volatile writes + compiler fence before release.

use crate::plugins::PluginId;
use base64::{engine::general_purpose::STANDARD as B64, Engine as _};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{compiler_fence, AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

const ENTROPY_PREFIX: &str = "AMLight.PluginSecret.v1:";
const VAULT_SCHEMA_VERSION: u32 = 1;
const MAX_STATE_FILE_BYTES: usize = 4 * 1024 * 1024;
static TMP_FILE_COUNTER: AtomicU64 = AtomicU64::new(1);

/// Overwrites every byte of `buf` with zero using volatile writes and a `SeqCst` compiler fence
/// so the compiler cannot elide scrubbing before the buffer is dropped or freed.
pub(crate) fn zeroize_bytes(buf: &mut [u8]) {
    for b in buf.iter_mut() {
        // SAFETY: `b` is a valid, aligned, uniquely borrowed mutable byte.
        unsafe { std::ptr::write_volatile(b, 0) };
    }
    compiler_fence(Ordering::SeqCst);
}

struct ZeroizingVec(Vec<u8>);

impl ZeroizingVec {
    fn from_slice(data: &[u8]) -> Self {
        Self(data.to_vec())
    }

    fn from_vec(data: Vec<u8>) -> Self {
        Self(data)
    }

    fn as_mut_ptr(&mut self) -> *mut u8 {
        self.0.as_mut_ptr()
    }

    fn len(&self) -> usize {
        self.0.len()
    }
}

impl Drop for ZeroizingVec {
    fn drop(&mut self) {
        zeroize_bytes(&mut self.0);
    }
}

/// Guards against accidentally mutating real `%APPDATA%\AMLight` / `%LOCALAPPDATA%\AMLight`
/// directories when running inside a test harness or `AM_LIGHT_TEST_SANDBOX=1`.
pub(crate) fn ensure_not_prod_appdata_in_sandbox(path: &Path) -> Result<(), String> {
    if !crate::paths::is_test_sandbox() {
        return Ok(());
    }
    let lower = path
        .to_string_lossy()
        .replace('/', "\\")
        .to_ascii_lowercase();
    let is_prod_appdata = (lower.contains("\\appdata\\roaming\\amlight\\")
        || lower.contains("\\appdata\\local\\amlight\\"))
        && !lower.contains("\\temp\\")
        && !lower.contains("\\amlight_paths_sandbox_")
        && !lower.contains("\\amlight_test_sandbox\\");
    if is_prod_appdata {
        return Err(format!(
            "refusing to touch production AppData path inside test sandbox: {}",
            path.display()
        ));
    }
    Ok(())
}

fn unique_tmp_path(target: &Path) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let seq = TMP_FILE_COUNTER.fetch_add(1, Ordering::Relaxed);
    let file_name = target
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| "file".to_string());
    let tmp_name = format!("{file_name}.{}.{nanos}.{seq}.tmp", std::process::id());
    match target.parent().filter(|p| !p.as_os_str().is_empty()) {
        Some(parent) => parent.join(tmp_name),
        None => PathBuf::from(tmp_name),
    }
}

/// Atomically writes `data` to `path` via a unique same-directory `.tmp` file (`create_new`)
/// followed by `MoveFileExW(MOVEFILE_REPLACE_EXISTING)` on Windows (`rename` elsewhere).
pub(crate) fn atomic_write_bytes(path: &Path, data: &[u8]) -> Result<(), String> {
    ensure_not_prod_appdata_in_sandbox(path)?;
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("failed to create directory {}: {e}", parent.display()))?;
    }

    let tmp = unique_tmp_path(path);
    let write_res = (|| -> Result<(), String> {
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)
            .map_err(|e| format!("failed to create temp file {}: {e}", tmp.display()))?;
        file.write_all(data)
            .map_err(|e| format!("failed to write temp file {}: {e}", tmp.display()))?;
        let _ = file.sync_all();
        Ok(())
    })();

    if let Err(err) = write_res {
        let _ = std::fs::remove_file(&tmp);
        return Err(err);
    }

    if let Err(err) = replace_file_atomic(&tmp, path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(err);
    }
    Ok(())
}

#[cfg(target_os = "windows")]
fn replace_file_atomic(src: &Path, dst: &Path) -> Result<(), String> {
    use std::os::windows::ffi::OsStrExt;
    use windows::core::PCWSTR;
    use windows::Win32::Storage::FileSystem::{
        MoveFileExW, MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH,
    };

    let src_w: Vec<u16> = src.as_os_str().encode_wide().chain(Some(0)).collect();
    let dst_w: Vec<u16> = dst.as_os_str().encode_wide().chain(Some(0)).collect();
    // SAFETY: Both `src_w` and `dst_w` are valid NUL-terminated UTF-16 paths alive for the call.
    let res = unsafe {
        MoveFileExW(
            PCWSTR(src_w.as_ptr()),
            PCWSTR(dst_w.as_ptr()),
            MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
        )
    };
    if res.is_ok() {
        return Ok(());
    }
    // Retry without WRITE_THROUGH for filesystems/drivers that reject it, keeping atomic replace.
    // SAFETY: Same live NUL-terminated UTF-16 buffers.
    unsafe {
        MoveFileExW(
            PCWSTR(src_w.as_ptr()),
            PCWSTR(dst_w.as_ptr()),
            MOVEFILE_REPLACE_EXISTING,
        )
    }
    .map_err(|e| {
        format!(
            "failed to replace {} atomically with {}: {e}",
            dst.display(),
            src.display()
        )
    })
}

#[cfg(not(target_os = "windows"))]
fn replace_file_atomic(src: &Path, dst: &Path) -> Result<(), String> {
    std::fs::rename(src, dst).map_err(|e| {
        format!(
            "failed to replace {} atomically with {}: {e}",
            dst.display(),
            src.display()
        )
    })
}

/// Reads a UTF-8 file with a strict byte ceiling, guarding against oversized files.
pub(crate) fn read_bounded_utf8_file(path: &Path, max_bytes: usize) -> Result<String, String> {
    use std::io::Read;
    let file = std::fs::File::open(path)
        .map_err(|e| format!("failed to open {}: {e}", path.display()))?;
    let meta = file
        .metadata()
        .map_err(|e| format!("failed to stat {}: {e}", path.display()))?;
    if !meta.is_file() {
        return Err(format!("{} is not a regular file", path.display()));
    }
    if meta.len() > max_bytes as u64 {
        return Err(format!(
            "{} exceeds maximum size of {max_bytes} bytes ({} bytes)",
            path.display(),
            meta.len()
        ));
    }
    let mut buf = Vec::with_capacity((meta.len() as usize).min(max_bytes).min(64 * 1024));
    file.take((max_bytes as u64).saturating_add(1))
        .read_to_end(&mut buf)
        .map_err(|e| format!("failed to read {}: {e}", path.display()))?;
    if buf.len() > max_bytes {
        return Err(format!(
            "{} exceeds maximum size of {max_bytes} bytes",
            path.display()
        ));
    }
    String::from_utf8(buf).map_err(|e| format!("{} is not valid UTF-8: {e}", path.display()))
}

#[cfg(target_os = "windows")]
mod dpapi {
    use super::{zeroize_bytes, ZeroizingVec, ENTROPY_PREFIX};
    use std::ffi::c_void;
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::{LocalFree, HLOCAL};
    use windows::Win32::Security::Cryptography::{
        CryptProtectData, CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
    };

    struct LocalBlobGuard {
        ptr: *mut u8,
        len: usize,
        zeroize_on_drop: bool,
    }

    impl Drop for LocalBlobGuard {
        fn drop(&mut self) {
            if !self.ptr.is_null() {
                // SAFETY: `self.ptr` was allocated by Windows DPAPI (`LocalAlloc`) with `self.len` bytes.
                unsafe {
                    if self.zeroize_on_drop && self.len > 0 {
                        zeroize_bytes(std::slice::from_raw_parts_mut(self.ptr, self.len));
                    }
                    let _ = LocalFree(Some(HLOCAL(self.ptr as *mut c_void)));
                }
            }
        }
    }

    fn build_entropy(plugin_id: &str) -> Result<ZeroizingVec, String> {
        let mut buf = Vec::with_capacity(ENTROPY_PREFIX.len() + plugin_id.len());
        buf.extend_from_slice(ENTROPY_PREFIX.as_bytes());
        buf.extend_from_slice(plugin_id.as_bytes());
        if buf.len() > u32::MAX as usize {
            zeroize_bytes(&mut buf);
            return Err("plugin_id entropy exceeds u32::MAX bytes".to_string());
        }
        Ok(ZeroizingVec::from_vec(buf))
    }

    pub fn protect(plugin_id: &str, plaintext: &[u8]) -> Result<Vec<u8>, String> {
        if plaintext.len() > u32::MAX as usize {
            return Err("secret plaintext exceeds u32::MAX bytes".to_string());
        }
        let mut input = ZeroizingVec::from_slice(plaintext);
        let mut entropy = build_entropy(plugin_id)?;
        let in_blob = CRYPT_INTEGER_BLOB {
            cbData: input.len() as u32,
            pbData: if input.len() == 0 {
                std::ptr::null_mut()
            } else {
                input.as_mut_ptr()
            },
        };
        let ent_blob = CRYPT_INTEGER_BLOB {
            cbData: entropy.len() as u32,
            pbData: entropy.as_mut_ptr(),
        };
        let mut out_blob = CRYPT_INTEGER_BLOB::default();
        // SAFETY: `in_blob` and `ent_blob` point to valid buffers alive for the duration of the call;
        // `out_blob` is populated by DPAPI and released by `LocalBlobGuard`.
        unsafe {
            CryptProtectData(
                &in_blob,
                PCWSTR::null(),
                Some(&ent_blob),
                None,
                None,
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out_blob,
            )
            .map_err(|e| format!("DPAPI CryptProtectData failed: {e}"))?;
        }
        let guard = LocalBlobGuard {
            ptr: out_blob.pbData,
            len: out_blob.cbData as usize,
            zeroize_on_drop: false,
        };
        if guard.ptr.is_null() || guard.len == 0 {
            return Err("DPAPI CryptProtectData returned empty buffer".to_string());
        }
        // SAFETY: `guard.ptr` points to `guard.len` initialized ciphertext bytes owned by `guard`.
        let sealed = unsafe { std::slice::from_raw_parts(guard.ptr, guard.len).to_vec() };
        Ok(sealed)
    }

    pub fn unprotect(plugin_id: &str, ciphertext: &[u8]) -> Result<Vec<u8>, String> {
        if ciphertext.is_empty() {
            return Err("empty DPAPI ciphertext".to_string());
        }
        if ciphertext.len() > u32::MAX as usize {
            return Err("DPAPI ciphertext exceeds u32::MAX bytes".to_string());
        }
        let mut input = ciphertext.to_vec();
        let mut entropy = build_entropy(plugin_id)?;
        let in_blob = CRYPT_INTEGER_BLOB {
            cbData: input.len() as u32,
            pbData: input.as_mut_ptr(),
        };
        let ent_blob = CRYPT_INTEGER_BLOB {
            cbData: entropy.len() as u32,
            pbData: entropy.as_mut_ptr(),
        };
        let mut out_blob = CRYPT_INTEGER_BLOB::default();
        // SAFETY: `in_blob` and `ent_blob` point to valid buffers alive for the call;
        // `out_blob` is zeroized and freed by `LocalBlobGuard`.
        unsafe {
            CryptUnprotectData(
                &in_blob,
                None,
                Some(&ent_blob),
                None,
                None,
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out_blob,
            )
            .map_err(|e| format!("DPAPI CryptUnprotectData failed: {e}"))?;
        }
        let guard = LocalBlobGuard {
            ptr: out_blob.pbData,
            len: out_blob.cbData as usize,
            zeroize_on_drop: true,
        };
        let plain = if guard.ptr.is_null() || guard.len == 0 {
            Vec::new()
        } else {
            // SAFETY: `guard.ptr` points to `guard.len` initialized plaintext bytes owned by `guard`.
            unsafe { std::slice::from_raw_parts(guard.ptr, guard.len).to_vec() }
        };
        Ok(plain)
    }
}

#[cfg(not(target_os = "windows"))]
mod dpapi {
    pub fn protect(_plugin_id: &str, _plaintext: &[u8]) -> Result<Vec<u8>, String> {
        Err("DPAPI secret storage is only supported on Windows".to_string())
    }

    pub fn unprotect(_plugin_id: &str, _ciphertext: &[u8]) -> Result<Vec<u8>, String> {
        Err("DPAPI secret storage is only supported on Windows".to_string())
    }
}

/// Encrypts a UTF-8 secret bound strictly to `plugin_id`'s entropy scope and encodes it as base64.
pub fn protect_secret_for_plugin(plugin_id: &str, plaintext: &str) -> Result<String, String> {
    if plugin_id.trim().is_empty() || plugin_id.contains('\0') {
        return Err("plugin_id must be a non-empty string without NUL bytes".to_string());
    }
    let cipher = dpapi::protect(plugin_id, plaintext.as_bytes())?;
    Ok(B64.encode(cipher))
}

/// Decrypts a base64 DPAPI blob strictly under `plugin_id`'s entropy scope.
pub fn unprotect_secret_for_plugin(plugin_id: &str, encoded: &str) -> Result<String, String> {
    if plugin_id.trim().is_empty() || plugin_id.contains('\0') {
        return Err("plugin_id must be a non-empty string without NUL bytes".to_string());
    }
    let raw = B64
        .decode(encoded.trim())
        .map_err(|e| format!("invalid base64 secret blob: {e}"))?;
    let plain = dpapi::unprotect(plugin_id, &raw)?;
    String::from_utf8(plain).map_err(|e| {
        let msg = format!("decrypted secret is not UTF-8: {e}");
        let mut bad = e.into_bytes();
        zeroize_bytes(&mut bad);
        msg
    })
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct EncryptedSecretVaultFile {
    schema_version: u32,
    /// `plugin_id -> (secret_key -> base64(DPAPI_BLOB))`
    entries: BTreeMap<String, BTreeMap<String, String>>,
}

/// File-backed per-plugin DPAPI secret vault (`secrets_dpapi.json`).
#[derive(Clone, Debug)]
pub struct SecretStore {
    path: PathBuf,
    vault: EncryptedSecretVaultFile,
}

impl SecretStore {
    pub fn default_path() -> PathBuf {
        crate::paths::plugin_secrets_path()
    }

    /// Loads an existing vault file, recovering cleanly to an empty vault if missing or corrupt.
    pub fn load_from(path: PathBuf) -> Self {
        let vault = read_bounded_utf8_file(&path, MAX_STATE_FILE_BYTES)
            .ok()
            .and_then(|s| {
                serde_json::from_str::<EncryptedSecretVaultFile>(s.trim_start_matches('\u{feff}'))
                    .ok()
            })
            .unwrap_or_else(|| EncryptedSecretVaultFile {
                schema_version: VAULT_SCHEMA_VERSION,
                entries: BTreeMap::new(),
            });
        Self { path, vault }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn set_secret(
        &mut self,
        plugin_id: &str,
        key: &str,
        plaintext: &str,
    ) -> Result<(), String> {
        if plugin_id.trim().is_empty() || plugin_id.contains('\0') {
            return Err("plugin_id must be non-empty without NUL bytes".to_string());
        }
        if key.trim().is_empty() || key.contains('\0') {
            return Err("secret key must be non-empty without NUL bytes".to_string());
        }
        if plaintext.is_empty() {
            self.delete_secret(plugin_id, key);
            return Ok(());
        }
        let enc = protect_secret_for_plugin(plugin_id, plaintext)?;
        self.vault.schema_version = VAULT_SCHEMA_VERSION;
        self.vault
            .entries
            .entry(plugin_id.to_string())
            .or_default()
            .insert(key.to_string(), enc);
        Ok(())
    }

    pub fn get_secret(&self, plugin_id: &str, key: &str) -> Option<String> {
        let enc = self.vault.entries.get(plugin_id)?.get(key)?;
        unprotect_secret_for_plugin(plugin_id, enc).ok()
    }

    pub fn has_secret(&self, plugin_id: &str, key: &str) -> bool {
        self.vault
            .entries
            .get(plugin_id)
            .and_then(|m| m.get(key))
            .is_some_and(|s| !s.trim().is_empty())
    }

    pub fn delete_secret(&mut self, plugin_id: &str, key: &str) -> bool {
        let Some(map) = self.vault.entries.get_mut(plugin_id) else {
            return false;
        };
        let removed = map.remove(key).is_some();
        if map.is_empty() {
            self.vault.entries.remove(plugin_id);
        }
        removed
    }

    pub fn delete_all_for_plugin(&mut self, plugin_id: &str) -> bool {
        self.vault.entries.remove(plugin_id).is_some()
    }

    pub fn all_secret_keys(&self, plugin_id: &str) -> Vec<String> {
        self.vault
            .entries
            .get(plugin_id)
            .map(|m| m.keys().cloned().collect())
            .unwrap_or_default()
    }

    pub fn raw_ciphertext(&self, plugin_id: &str, key: &str) -> Option<&str> {
        self.vault
            .entries
            .get(plugin_id)
            .and_then(|m| m.get(key))
            .map(String::as_str)
    }

    pub fn save_atomic(&self) -> Result<(), String> {
        let json = serde_json::to_string_pretty(&self.vault)
            .map_err(|e| format!("failed to serialize secret vault: {e}"))?;
        atomic_write_bytes(&self.path, json.as_bytes())
    }
}

/// Per-plugin non-secret JSON configuration store (`plugin_configs/<plugin_id>.json`).
#[derive(Clone, Debug)]
pub struct PluginConfigStore {
    configs_dir: PathBuf,
}

impl PluginConfigStore {
    pub fn new(configs_dir: PathBuf) -> Self {
        Self { configs_dir }
    }

    pub fn default_store() -> Self {
        Self::new(crate::paths::plugin_configs_dir())
    }

    pub fn configs_dir(&self) -> &Path {
        &self.configs_dir
    }

    pub fn path_for(&self, plugin_id: &str) -> Result<PathBuf, String> {
        let id = PluginId::parse(plugin_id)?;
        Ok(self.configs_dir.join(format!("{}.json", id.as_str())))
    }

    pub fn read(
        &self,
        plugin_id: &str,
    ) -> Result<serde_json::Map<String, serde_json::Value>, String> {
        let path = self.path_for(plugin_id)?;
        if !path.exists() {
            return Ok(serde_json::Map::new());
        }
        let Ok(raw) = read_bounded_utf8_file(&path, MAX_STATE_FILE_BYTES) else {
            return Ok(serde_json::Map::new());
        };
        Ok(
            serde_json::from_str::<serde_json::Map<String, serde_json::Value>>(
                raw.trim_start_matches('\u{feff}'),
            )
            .unwrap_or_default(),
        )
    }

    pub fn write(
        &self,
        plugin_id: &str,
        values: &serde_json::Map<String, serde_json::Value>,
    ) -> Result<(), String> {
        let path = self.path_for(plugin_id)?;
        let json = serde_json::to_string_pretty(values)
            .map_err(|e| format!("failed to serialize plugin config: {e}"))?;
        atomic_write_bytes(&path, json.as_bytes())
    }

    pub fn delete(&self, plugin_id: &str) -> Result<(), String> {
        let path = self.path_for(plugin_id)?;
        ensure_not_prod_appdata_in_sandbox(&path)?;
        match std::fs::remove_file(&path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(format!(
                "failed to remove plugin config {}: {e}",
                path.display()
            )),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::paths::ScopedTestDataDir;

    #[test]
    fn secret_store_roundtrip_reload_and_delete() {
        let guard = ScopedTestDataDir::temp_unique("secret_store");
        let path = guard.root().join("secrets_dpapi.json");

        let mut store = SecretStore::load_from(path.clone());
        assert!(!store.has_secret("com.example.alpha", "api_key"));
        assert_eq!(store.get_secret("com.example.alpha", "api_key"), None);

        store
            .set_secret("com.example.alpha", "api_key", "sk-live-987654321")
            .expect("set secret");
        assert!(store.has_secret("com.example.alpha", "api_key"));
        assert_eq!(
            store.get_secret("com.example.alpha", "api_key").as_deref(),
            Some("sk-live-987654321")
        );
        store.save_atomic().expect("save atomic");

        let disk_raw = std::fs::read_to_string(&path).expect("read vault");
        assert!(
            !disk_raw.contains("sk-live-987654321"),
            "vault file must never store plaintext"
        );

        let mut reloaded = SecretStore::load_from(path);
        assert!(reloaded.has_secret("com.example.alpha", "api_key"));
        assert_eq!(
            reloaded
                .get_secret("com.example.alpha", "api_key")
                .as_deref(),
            Some("sk-live-987654321")
        );
        assert!(reloaded.delete_secret("com.example.alpha", "api_key"));
        assert!(!reloaded.has_secret("com.example.alpha", "api_key"));
        assert_eq!(reloaded.get_secret("com.example.alpha", "api_key"), None);
        assert!(!reloaded.delete_secret("com.example.alpha", "api_key"));
    }

    #[test]
    fn secret_store_cross_plugin_isolation_and_tamper_rejection() {
        let enc = protect_secret_for_plugin("com.example.plugin_a", "top-secret-token")
            .expect("protect");
        assert!(!enc.contains("top-secret-token"));
        assert_eq!(
            unprotect_secret_for_plugin("com.example.plugin_a", &enc).expect("unprotect owner"),
            "top-secret-token"
        );

        // Plugin A's ciphertext MUST NOT decrypt under Plugin B's entropy.
        assert!(
            unprotect_secret_for_plugin("com.example.plugin_b", &enc).is_err(),
            "cross-plugin DPAPI decryption must fail"
        );

        // Bit-flipped ciphertext must also fail.
        let mut bytes = B64.decode(&enc).expect("decode base64");
        let last = bytes.len() - 1;
        bytes[last] ^= 0x5A;
        assert!(unprotect_secret_for_plugin("com.example.plugin_a", &B64.encode(bytes)).is_err());

        // Also verify transplanting raw ciphertext inside a vault file under plugin B fails.
        let guard = ScopedTestDataDir::temp_unique("secret_transplant");
        let path = guard.root().join("secrets_dpapi.json");
        let mut store_a = SecretStore::load_from(path.clone());
        store_a
            .set_secret("com.example.plugin_a", "token", "only-for-a")
            .unwrap();
        let raw_a = store_a
            .raw_ciphertext("com.example.plugin_a", "token")
            .unwrap()
            .to_string();
        let transplanted = serde_json::json!({
            "schema_version": 1,
            "entries": {
                "com.example.plugin_b": { "token": raw_a }
            }
        });
        std::fs::write(&path, transplanted.to_string()).unwrap();
        let store_b = SecretStore::load_from(path);
        assert!(store_b.has_secret("com.example.plugin_b", "token"));
        assert_eq!(store_b.get_secret("com.example.plugin_b", "token"), None);
    }

    #[test]
    fn plugin_config_store_rejects_invalid_ids() {
        let guard = ScopedTestDataDir::temp_unique("cfg_store");
        let store = PluginConfigStore::new(guard.root().join("plugin_configs"));
        let map = serde_json::Map::new();
        assert!(store.write("../escape", &map).is_err());
        assert!(store.write("builtin.spoof", &map).is_err());
        assert!(store.write("con", &map).is_err());
        assert!(store.write("UpperCase", &map).is_err());
    }
}
