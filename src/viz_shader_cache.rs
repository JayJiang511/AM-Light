#![cfg(target_os = "windows")]

//! Shared runtime HLSL -> DXBC compiler and two-tier (RAM + disk) content-hashed cache.
//!
//! Loads `d3dcompiler_47.dll` (with fallback to `_46` / `_43`) once per process via `OnceCell`
//! and caches compiled DXBC bytecode in memory and under `%LOCALAPPDATA%\AM-Light\shader_cache`
//! so GPU visualizers (`VizShadersGpu`, `AudioLinkGpu`) avoid multi-second UI stalls on open.

use once_cell::sync::{Lazy, OnceCell};
use std::borrow::Cow;
use std::collections::{HashMap, HashSet, VecDeque};
use std::ffi::{c_void, OsStr};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Condvar, Mutex};
use std::time::Instant;
use windows::core::{Interface, HRESULT, PCSTR, PCWSTR};
use windows::Win32::Foundation::{FreeLibrary, RECT};
use windows::Win32::Graphics::Direct3D::{
    ID3DBlob, D3D_FEATURE_LEVEL, D3D_FEATURE_LEVEL_10_0, D3D_FEATURE_LEVEL_11_0,
    D3D_PRIMITIVE_TOPOLOGY,
};
use windows::Win32::Graphics::Direct3D11::{
    ID3D11BlendState, ID3D11Buffer, ID3D11ComputeShader, ID3D11DepthStencilState,
    ID3D11DepthStencilView, ID3D11Device, ID3D11Device1, ID3D11DeviceContext,
    ID3D11DeviceContext1, ID3D11DomainShader, ID3D11GeometryShader, ID3D11HullShader,
    ID3D11InputLayout, ID3D11Multithread, ID3D11PixelShader, ID3D11RasterizerState,
    ID3D11RenderTargetView, ID3D11SamplerState, ID3D11ShaderResourceView, ID3D11VertexShader,
    ID3DDeviceContextState, D3D11_FORMAT_SUPPORT_RENDER_TARGET,
    D3D11_FORMAT_SUPPORT_SHADER_SAMPLE, D3D11_FORMAT_SUPPORT_TEXTURE2D, D3D11_SDK_VERSION,
    D3D11_VIEWPORT,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_R8G8B8A8_UNORM,
};
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows::Win32::System::Threading::GetCurrentThreadId;

/// `D3DCOMPILE_OPTIMIZATION_LEVEL1` (`0`): compiles loop-heavy raymarch and triangle HLSL
/// significantly faster than `LEVEL3` (`1 << 15`) with negligible runtime GPU difference.
pub const SHADER_OPT_FLAGS: u32 = 0;

/// 8 MiB stack size for background `d3dcompiler_*.dll` threads so complex HLSL AST/DAG passes
/// never hit `STATUS_STACK_OVERFLOW` (`0xC00000FD`) on Windows' default 1 MiB worker stack.
const SHADER_COMPILER_THREAD_STACK_BYTES: usize = 8 * 1024 * 1024;

/// Shader Model profile selected from the active D3D11 device feature level.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ShaderProfile {
    /// Shader Model 4.0 (`vs_4_0` / `ps_4_0`): D3D11 Feature Level 10_0 / 10_1 and fallback.
    Sm40,
    /// Shader Model 5.0 (`vs_5_0` / `ps_5_0`): D3D11 Feature Level 11_0+.
    Sm50,
}

impl ShaderProfile {
    /// Returns `true` when `feature_level` can execute SM 4.0 shaders (`>= D3D_FEATURE_LEVEL_10_0`).
    #[inline]
    pub const fn supports_sm4(feature_level: D3D_FEATURE_LEVEL) -> bool {
        feature_level.0 >= D3D_FEATURE_LEVEL_10_0.0
    }

    /// Selects `Sm40` for Feature Level `< 11_0` (`9_x` / `10_0` / `10_1`) and `Sm50` for `11_0+`.
    #[inline]
    pub const fn for_feature_level(feature_level: D3D_FEATURE_LEVEL) -> Self {
        if feature_level.0 < D3D_FEATURE_LEVEL_11_0.0 {
            Self::Sm40
        } else {
            Self::Sm50
        }
    }

    /// Downgrades `Sm50` to `Sm40` when SM 5.0 compilation or shader creation fails on a quirky driver.
    #[inline]
    pub const fn fallback_profile(self) -> Option<Self> {
        match self {
            Self::Sm50 => Some(Self::Sm40),
            Self::Sm40 => None,
        }
    }

    #[inline]
    pub const fn vs_target_nul(self) -> &'static [u8] {
        match self {
            Self::Sm40 => b"vs_4_0\0",
            Self::Sm50 => b"vs_5_0\0",
        }
    }

    #[inline]
    pub const fn ps_target_nul(self) -> &'static [u8] {
        match self {
            Self::Sm40 => b"ps_4_0\0",
            Self::Sm50 => b"ps_5_0\0",
        }
    }

    #[inline]
    pub const fn tag(self) -> &'static str {
        match self {
            Self::Sm40 => "sm40",
            Self::Sm50 => "sm50",
        }
    }

    /// Returns a profile-namespaced DXBC cache key so `4_0` and `5_0` blobs never collide on disk.
    #[inline]
    pub fn scoped_cache_key(self, base_key: &str) -> String {
        let suffix = format!("_{}", self.tag());
        if base_key.ends_with(&suffix) {
            base_key.to_string()
        } else {
            format!("{base_key}{suffix}")
        }
    }

    /// Infers the [`ShaderProfile`] from a NUL-terminated HLSL target (`vs_4_0`/`ps_4_0`/`vs_5_0`/`ps_5_0`).
    #[inline]
    pub fn from_target_nul(target_nul: &[u8]) -> Option<Self> {
        if target_nul.starts_with(b"vs_5_0") || target_nul.starts_with(b"ps_5_0") {
            Some(Self::Sm50)
        } else if target_nul.starts_with(b"vs_4_0") || target_nul.starts_with(b"ps_4_0") {
            Some(Self::Sm40)
        } else {
            None
        }
    }
}

/// Single shader prewarm descriptor: `(cache_key, hlsl_source, source_name_nul, target_nul)`.
pub type PrewarmShaderJob = (&'static str, String, &'static [u8], &'static [u8]);

const CACHE_FORMAT_TAG: &[u8] = b"AM_DXBC_V1";
const DXBC_MAGIC: &[u8; 4] = b"DXBC";
const DXBC_MIN_BYTES: usize = 32;
const FNV1A_64_OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
const FNV1A_64_PRIME: u64 = 0x0000_0100_0000_01b3;

type D3DCompileFn = unsafe extern "system" fn(
    p_src_data: *const c_void,
    src_data_size: usize,
    p_source_name: *const u8,
    p_defines: *const c_void,
    p_include: *const c_void,
    p_entrypoint: *const u8,
    p_target: *const u8,
    flags1: u32,
    flags2: u32,
    pp_code: *mut *mut c_void,
    pp_error_msgs: *mut *mut c_void,
) -> HRESULT;

struct D3DCompiler {
    /// Kept alive so the loaded `d3dcompiler_*.dll` module remains mapped for process lifetime.
    _module_addr: usize,
    compile_fn: D3DCompileFn,
}

static D3D_COMPILER: OnceCell<Option<D3DCompiler>> = OnceCell::new();
static RAM_CACHE: Lazy<Mutex<HashMap<u64, Vec<u8>>>> = Lazy::new(|| Mutex::new(HashMap::new()));
static TMP_FILE_SEQ: AtomicU64 = AtomicU64::new(0);
static PREWARM_STARTED: AtomicBool = AtomicBool::new(false);

/// Non-blocking shader cache lookup / async compile status.
#[derive(Clone, Debug)]
pub enum ShaderCacheStatus {
    Ready(Vec<u8>),
    Compiling,
    Failed(String),
}

struct AsyncShaderJob {
    hash: u64,
    cache_key: String,
    source: String,
    name_nul: Vec<u8>,
    entry_nul: Vec<u8>,
    target_nul: Vec<u8>,
    disk_dir: Option<PathBuf>,
}

#[derive(Default)]
struct AsyncShaderState {
    pending: VecDeque<AsyncShaderJob>,
    in_flight: HashSet<u64>,
    failed: HashMap<u64, String>,
    worker_spawned: bool,
}

static ASYNC_COMPILER: Lazy<(Mutex<AsyncShaderState>, Condvar)> =
    Lazy::new(|| (Mutex::new(AsyncShaderState::default()), Condvar::new()));

fn load_d3d_compiler() -> Option<D3DCompiler> {
    const CANDIDATES: &[(&str, &[u16])] = &[
        (
            "d3dcompiler_47.dll",
            &[
                b'd' as u16, b'3' as u16, b'd' as u16, b'c' as u16, b'o' as u16, b'm' as u16,
                b'p' as u16, b'i' as u16, b'l' as u16, b'e' as u16, b'r' as u16, b'_' as u16,
                b'4' as u16, b'7' as u16, b'.' as u16, b'd' as u16, b'l' as u16, b'l' as u16, 0,
            ],
        ),
        (
            "d3dcompiler_46.dll",
            &[
                b'd' as u16, b'3' as u16, b'd' as u16, b'c' as u16, b'o' as u16, b'm' as u16,
                b'p' as u16, b'i' as u16, b'l' as u16, b'e' as u16, b'r' as u16, b'_' as u16,
                b'4' as u16, b'6' as u16, b'.' as u16, b'd' as u16, b'l' as u16, b'l' as u16, 0,
            ],
        ),
        (
            "d3dcompiler_43.dll",
            &[
                b'd' as u16, b'3' as u16, b'd' as u16, b'c' as u16, b'o' as u16, b'm' as u16,
                b'p' as u16, b'i' as u16, b'l' as u16, b'e' as u16, b'r' as u16, b'_' as u16,
                b'4' as u16, b'3' as u16, b'.' as u16, b'd' as u16, b'l' as u16, b'l' as u16, 0,
            ],
        ),
    ];
    unsafe {
        for &(label, wide) in CANDIDATES {
            if let Ok(hmod) = LoadLibraryW(PCWSTR(wide.as_ptr())) {
                if let Some(proc_ptr) = GetProcAddress(hmod, PCSTR(b"D3DCompile\0".as_ptr())) {
                    let compile_fn: D3DCompileFn = std::mem::transmute(proc_ptr);
                    crate::logger::info("viz_shader_cache", &format!("loaded {label}"));
                    return Some(D3DCompiler {
                        _module_addr: hmod.0 as usize,
                        compile_fn,
                    });
                }
                let _ = FreeLibrary(hmod);
            }
        }
    }
    crate::logger::warn(
        "viz_shader_cache",
        "no d3dcompiler_47/46/43.dll available; GPU HLSL shaders will use fallback",
    );
    None
}

#[inline]
fn cached_compile_fn() -> Result<D3DCompileFn, String> {
    D3D_COMPILER
        .get_or_init(load_d3d_compiler)
        .as_ref()
        .map(|compiler| compiler.compile_fn)
        .ok_or_else(|| "d3dcompiler_47.dll unavailable".to_string())
}

#[inline]
fn ensure_nul_terminated<'a>(bytes: &'a [u8], fallback: &'static [u8]) -> Cow<'a, [u8]> {
    if bytes.is_empty() {
        return Cow::Borrowed(fallback);
    }
    if bytes.last() == Some(&0) {
        Cow::Borrowed(bytes)
    } else {
        let mut owned = Vec::with_capacity(bytes.len() + 1);
        owned.extend_from_slice(bytes);
        owned.push(0);
        Cow::Owned(owned)
    }
}

#[inline]
fn fnv1a_update(hash: &mut u64, bytes: &[u8]) {
    for &b in bytes {
        *hash ^= b as u64;
        *hash = hash.wrapping_mul(FNV1A_64_PRIME);
    }
}

fn compute_shader_hash_with_flags(
    cache_key: &str,
    target_nul: &[u8],
    source: &str,
    opt_flags: u32,
) -> u64 {
    let mut hash = FNV1A_64_OFFSET_BASIS;
    fnv1a_update(&mut hash, CACHE_FORMAT_TAG);
    fnv1a_update(&mut hash, &[0xff]);
    fnv1a_update(&mut hash, cache_key.as_bytes());
    fnv1a_update(&mut hash, &[0xff]);
    fnv1a_update(&mut hash, target_nul);
    fnv1a_update(&mut hash, &[0xff]);
    fnv1a_update(&mut hash, &opt_flags.to_le_bytes());
    fnv1a_update(&mut hash, &[0xff]);
    fnv1a_update(&mut hash, source.as_bytes());
    hash
}

fn compute_shader_hash_with_entry_and_flags(
    cache_key: &str,
    target_nul: &[u8],
    entry_nul: &[u8],
    source: &str,
    opt_flags: u32,
) -> u64 {
    let mut hash = compute_shader_hash_with_flags(cache_key, target_nul, source, opt_flags);
    let trimmed = if entry_nul.last() == Some(&0) {
        &entry_nul[..entry_nul.len().saturating_sub(1)]
    } else {
        entry_nul
    };
    if !trimmed.is_empty() && trimmed != b"main" {
        fnv1a_update(&mut hash, &[0xfe]);
        fnv1a_update(&mut hash, trimmed);
    }
    hash
}

pub fn compute_shader_hash(cache_key: &str, target_nul: &[u8], source: &str) -> u64 {
    compute_shader_hash_with_flags(cache_key, target_nul, source, SHADER_OPT_FLAGS)
}

/// Returns the deterministic disk cache filename for `(cache_key, target_nul, source)`.
pub fn shader_cache_file_name(cache_key: &str, target_nul: &[u8], source: &str) -> String {
    let hash = compute_shader_hash(cache_key, target_nul, source);
    cache_file_name(cache_key, hash)
}

#[inline]
fn is_valid_dxbc(bytes: &[u8]) -> bool {
    if bytes.len() < DXBC_MIN_BYTES || &bytes[0..4] != DXBC_MAGIC {
        return false;
    }
    let declared_len = u32::from_le_bytes([bytes[24], bytes[25], bytes[26], bytes[27]]) as usize;
    declared_len == bytes.len()
}

fn sanitize_cache_key(cache_key: &str) -> String {
    let mut out = String::with_capacity(cache_key.len().min(64));
    for ch in cache_key.chars() {
        if out.len() >= 64 {
            break;
        }
        if ch.is_ascii_alphanumeric() || ch == '_' || ch == '-' {
            out.push(ch);
        } else {
            out.push('_');
        }
    }
    let trimmed = out.trim_matches('_');
    if trimmed.is_empty() {
        "shader".to_string()
    } else {
        trimmed.to_string()
    }
}

fn cache_file_name(cache_key: &str, hash: u64) -> String {
    let safe_key = sanitize_cache_key(cache_key);
    format!("{safe_key}_{hash:016x}.dxbc")
}

fn resolve_disk_cache_dir_from_env(
    override_dir: Option<&OsStr>,
    test_sandbox: bool,
    default_dir: Option<PathBuf>,
) -> Option<PathBuf> {
    if let Some(dir) = override_dir.filter(|v| !v.is_empty()) {
        return Some(PathBuf::from(dir));
    }
    if test_sandbox {
        return None;
    }
    default_dir
}

fn resolve_disk_cache_dir() -> Option<PathBuf> {
    let override_dir = std::env::var_os("AM_LIGHT_SHADER_CACHE_DIR");
    resolve_disk_cache_dir_from_env(
        override_dir.as_deref(),
        crate::paths::is_test_sandbox(),
        crate::paths::shader_cache_dir(),
    )
}

fn write_dxbc_atomic(dir: &Path, file_name: &str, bytecode: &[u8]) {
    if fs::create_dir_all(dir).is_err() {
        return;
    }
    let final_path = dir.join(file_name);
    let pid = std::process::id();
    let tid = unsafe { GetCurrentThreadId() };
    let seq = TMP_FILE_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp_path = dir.join(format!("{file_name}.tmp.{pid}.{tid}.{seq}"));

    if fs::write(&tmp_path, bytecode).is_err() {
        let _ = fs::remove_file(&tmp_path);
        return;
    }

    if fs::rename(&tmp_path, &final_path).is_ok() {
        return;
    }

    if let Ok(existing) = fs::read(&final_path) {
        if is_valid_dxbc(&existing) && existing == bytecode {
            let _ = fs::remove_file(&tmp_path);
            return;
        }
    }

    let _ = fs::remove_file(&final_path);
    if fs::rename(&tmp_path, &final_path).is_err() {
        let _ = fs::remove_file(&tmp_path);
    }
}

/// Compiles `source` HLSL with explicit `entry_nul` and `opt_flags` via the process-cached
/// `D3DCompile` function pointer and returns `(dxbc_bytecode, compiler_warnings)`.
///
/// Always invokes `D3DCompile` directly without reading or writing the cache.
pub fn compile_hlsl_with_entry_warnings_flags(
    source: &str,
    name_nul: &[u8],
    entry_nul: &[u8],
    target_nul: &[u8],
    opt_flags: u32,
) -> Result<(Vec<u8>, String), String> {
    if target_nul.is_empty() || target_nul[0] == 0 {
        return Err("empty HLSL target profile".to_string());
    }
    let compile_fn = cached_compile_fn()?;
    let safe_name = ensure_nul_terminated(name_nul, b"shader.hlsl\0");
    let safe_entry = ensure_nul_terminated(entry_nul, b"main\0");
    let safe_target = ensure_nul_terminated(target_nul, b"\0");

    unsafe {
        let mut code_raw: *mut c_void = std::ptr::null_mut();
        let mut err_raw: *mut c_void = std::ptr::null_mut();
        let hr = compile_fn(
            source.as_ptr() as *const c_void,
            source.len(),
            safe_name.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            safe_entry.as_ptr(),
            safe_target.as_ptr(),
            opt_flags,
            0,
            &mut code_raw,
            &mut err_raw,
        );
        let err_msg = if !err_raw.is_null() {
            let err_blob = ID3DBlob::from_raw(err_raw);
            let ptr = err_blob.GetBufferPointer() as *const u8;
            let len = err_blob.GetBufferSize();
            if !ptr.is_null() && len > 0 {
                String::from_utf8_lossy(std::slice::from_raw_parts(ptr, len)).into_owned()
            } else {
                String::new()
            }
        } else {
            String::new()
        };
        if hr.is_err() || code_raw.is_null() {
            return Err(format!(
                "D3DCompile failed (hr={:#x}): {}",
                hr.0 as u32,
                err_msg.trim()
            ));
        }
        let code_blob = ID3DBlob::from_raw(code_raw);
        let ptr = code_blob.GetBufferPointer() as *const u8;
        let len = code_blob.GetBufferSize();
        if ptr.is_null() || len == 0 {
            return Err("D3DCompile returned empty bytecode".to_string());
        }
        let bytecode = std::slice::from_raw_parts(ptr, len).to_vec();
        if !is_valid_dxbc(&bytecode) {
            return Err("D3DCompile returned invalid DXBC bytecode".to_string());
        }
        Ok((bytecode, err_msg))
    }
}

/// Compiles `source` HLSL (entry point `"main"`) with explicit `opt_flags` via the process-cached
/// `D3DCompile` function pointer and returns `(dxbc_bytecode, compiler_warnings)`.
///
/// Always invokes `D3DCompile` directly without reading or writing the cache so zero-warning
/// shader tests observe real compiler diagnostics.
pub fn compile_hlsl_with_warnings_flags(
    source: &str,
    name_nul: &[u8],
    target_nul: &[u8],
    opt_flags: u32,
) -> Result<(Vec<u8>, String), String> {
    compile_hlsl_with_entry_warnings_flags(source, name_nul, b"main\0", target_nul, opt_flags)
}

/// Compiles `source` HLSL with `SHADER_OPT_FLAGS` via the process-cached `D3DCompile` function
/// pointer and returns `(dxbc_bytecode, compiler_warnings)`.
pub fn compile_hlsl_with_warnings(
    source: &str,
    name_nul: &[u8],
    target_nul: &[u8],
) -> Result<(Vec<u8>, String), String> {
    compile_hlsl_with_warnings_flags(source, name_nul, target_nul, SHADER_OPT_FLAGS)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CacheOrigin {
    RamHit,
    DiskHit,
    Compiled,
}

fn get_or_compile_hlsl_with_dir_entry_and_flags(
    cache_key: &str,
    source: &str,
    name_nul: &[u8],
    entry_nul: &[u8],
    target_nul: &[u8],
    disk_dir: Option<&Path>,
    opt_flags: u32,
) -> Result<(Vec<u8>, CacheOrigin), String> {
    let hash = compute_shader_hash_with_entry_and_flags(
        cache_key, target_nul, entry_nul, source, opt_flags,
    );

    {
        let cache = RAM_CACHE.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(bytes) = cache.get(&hash) {
            return Ok((bytes.clone(), CacheOrigin::RamHit));
        }
    }

    let file_name = disk_dir.map(|_| cache_file_name(cache_key, hash));
    if let (Some(dir), Some(ref fname)) = (disk_dir, &file_name) {
        let path = dir.join(fname);
        if let Ok(bytes) = fs::read(&path) {
            if is_valid_dxbc(&bytes) {
                let mut cache = RAM_CACHE.lock().unwrap_or_else(|e| e.into_inner());
                cache.insert(hash, bytes.clone());
                return Ok((bytes, CacheOrigin::DiskHit));
            }
        }
    }

    let (bytecode, _warnings) = compile_hlsl_with_entry_warnings_flags(
        source, name_nul, entry_nul, target_nul, opt_flags,
    )?;

    {
        let mut cache = RAM_CACHE.lock().unwrap_or_else(|e| e.into_inner());
        cache.insert(hash, bytecode.clone());
    }

    if let (Some(dir), Some(ref fname)) = (disk_dir, &file_name) {
        write_dxbc_atomic(dir, fname, &bytecode);
    }

    Ok((bytecode, CacheOrigin::Compiled))
}

#[cfg(test)]
fn get_or_compile_hlsl_with_dir(
    cache_key: &str,
    source: &str,
    name_nul: &[u8],
    target_nul: &[u8],
    disk_dir: Option<&Path>,
) -> Result<(Vec<u8>, CacheOrigin), String> {
    get_or_compile_hlsl_with_dir_entry_and_flags(
        cache_key,
        source,
        name_nul,
        b"main\0",
        target_nul,
        disk_dir,
        SHADER_OPT_FLAGS,
    )
}

/// Returns compiled DXBC bytecode for `source` with explicit `opt_flags` using the two-tier
/// content-hashed cache (Tier 1 RAM, Tier 2 `%LOCALAPPDATA%\AM-Light\shader_cache` disk).
pub fn get_or_compile_hlsl_with_flags(
    cache_key: &str,
    source: &str,
    name_nul: &[u8],
    target_nul: &[u8],
    opt_flags: u32,
) -> Result<Vec<u8>, String> {
    let disk_dir = resolve_disk_cache_dir();
    get_or_compile_hlsl_with_dir_entry_and_flags(
        cache_key,
        source,
        name_nul,
        b"main\0",
        target_nul,
        disk_dir.as_deref(),
        opt_flags,
    )
    .map(|(bytecode, _)| bytecode)
}

/// Returns compiled DXBC bytecode for `source` using a custom HLSL `entry_nul` entry point.
pub fn get_or_compile_hlsl_with_entry(
    cache_key: &str,
    source: &str,
    name_nul: &[u8],
    entry_nul: &[u8],
    target_nul: &[u8],
) -> Result<Vec<u8>, String> {
    let disk_dir = resolve_disk_cache_dir();
    get_or_compile_hlsl_with_dir_entry_and_flags(
        cache_key,
        source,
        name_nul,
        entry_nul,
        target_nul,
        disk_dir.as_deref(),
        SHADER_OPT_FLAGS,
    )
    .map(|(bytecode, _)| bytecode)
}

/// Returns compiled DXBC bytecode for `source` using the two-tier content-hashed cache
/// (Tier 1 in-process RAM map, Tier 2 `%LOCALAPPDATA%\AM-Light\shader_cache` disk files).
pub fn get_or_compile_hlsl(
    cache_key: &str,
    source: &str,
    name_nul: &[u8],
    target_nul: &[u8],
) -> Result<Vec<u8>, String> {
    get_or_compile_hlsl_with_flags(cache_key, source, name_nul, target_nul, SHADER_OPT_FLAGS)
}

/// Drops all compiled DXBC blobs from the in-process RAM cache (shrinking capacity) while leaving
/// the persistent `%LOCALAPPDATA%\AM-Light\shader_cache` disk cache intact for instant warm reloads.
pub fn clear_ram_cache() {
    let mut cache = RAM_CACHE.lock().unwrap_or_else(|e| e.into_inner());
    cache.clear();
    cache.shrink_to_fit();
}

/// Returns the number of DXBC blobs currently held in the in-process RAM cache.
pub fn ram_cache_len() -> usize {
    RAM_CACHE.lock().unwrap_or_else(|e| e.into_inner()).len()
}

/// Returns `true` while any background HLSL compilation job is queued or actively running.
pub fn is_any_shader_compiling() -> bool {
    let st = ASYNC_COMPILER.0.lock().unwrap_or_else(|e| e.into_inner());
    !st.in_flight.is_empty()
}

fn ensure_async_compiler_worker_locked(st: &mut AsyncShaderState) {
    if st.worker_spawned {
        return;
    }
    st.worker_spawned = true;
    let spawn_res = std::thread::Builder::new()
        .name("viz-shader-async".to_string())
        .stack_size(SHADER_COMPILER_THREAD_STACK_BYTES)
        .spawn(|| {
            loop {
                let job = {
                    let mut guard = ASYNC_COMPILER.0.lock().unwrap_or_else(|e| e.into_inner());
                    loop {
                        if let Some(j) = guard.pending.pop_front() {
                            break j;
                        }
                        guard = ASYNC_COMPILER
                            .1
                            .wait(guard)
                            .unwrap_or_else(|e| e.into_inner());
                    }
                };

                let res = get_or_compile_hlsl_with_dir_entry_and_flags(
                    &job.cache_key,
                    &job.source,
                    &job.name_nul,
                    &job.entry_nul,
                    &job.target_nul,
                    job.disk_dir.as_deref(),
                    SHADER_OPT_FLAGS,
                );
                {
                    let mut guard = ASYNC_COMPILER.0.lock().unwrap_or_else(|e| e.into_inner());
                    guard.in_flight.remove(&job.hash);
                    match res {
                        Ok(_) => {
                            guard.failed.remove(&job.hash);
                        }
                        Err(err) => {
                            crate::logger::warn(
                                "viz_shader_cache",
                                &format!("async compile '{}' failed: {err}", job.cache_key),
                            );
                            guard.failed.insert(job.hash, err);
                        }
                    }
                }
                crate::audio_viz::wake_registered_ui_window();
            }
        });
    if spawn_res.is_err() {
        st.worker_spawned = false;
    }
}

fn try_get_or_compile_hlsl_async_with_dir_and_entry(
    cache_key: &str,
    source: &str,
    name_nul: &[u8],
    entry_nul: &[u8],
    target_nul: &[u8],
    disk_dir: Option<&Path>,
) -> ShaderCacheStatus {
    let hash = compute_shader_hash_with_entry_and_flags(
        cache_key,
        target_nul,
        entry_nul,
        source,
        SHADER_OPT_FLAGS,
    );

    // Tier 1: In-process RAM cache hit (instant, zero D3DCompile)
    {
        let cache = RAM_CACHE.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(bytes) = cache.get(&hash) {
            return ShaderCacheStatus::Ready(bytes.clone());
        }
    }

    // Tier 2: Persistent disk DXBC cache hit (0.1-0.5 ms, never loads d3dcompiler_47.dll!)
    if let Some(dir) = disk_dir {
        let path = dir.join(cache_file_name(cache_key, hash));
        if let Ok(bytes) = fs::read(&path) {
            if is_valid_dxbc(&bytes) {
                let mut cache = RAM_CACHE.lock().unwrap_or_else(|e| e.into_inner());
                cache.insert(hash, bytes.clone());
                return ShaderCacheStatus::Ready(bytes);
            }
        }
    }

    // Tier 3: Cold compile offloaded to dedicated priority background worker (never stalls UI thread)
    let mut st = ASYNC_COMPILER.0.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(err) = st.failed.get(&hash) {
        return ShaderCacheStatus::Failed(err.clone());
    }
    if !st.in_flight.contains(&hash) {
        st.in_flight.insert(hash);
        // Push to front (LIFO) so the user's most recently selected demo compiles FIRST
        st.pending.push_front(AsyncShaderJob {
            hash,
            cache_key: cache_key.to_string(),
            source: source.to_string(),
            name_nul: name_nul.to_vec(),
            entry_nul: ensure_nul_terminated(entry_nul, b"main\0").into_owned(),
            target_nul: target_nul.to_vec(),
            disk_dir: disk_dir.map(Path::to_path_buf),
        });
        ensure_async_compiler_worker_locked(&mut st);
        if !st.worker_spawned {
            st.in_flight.remove(&hash);
            st.pending.retain(|j| j.hash != hash);
            drop(st);
            return match get_or_compile_hlsl_with_dir_entry_and_flags(
                cache_key,
                source,
                name_nul,
                entry_nul,
                target_nul,
                disk_dir,
                SHADER_OPT_FLAGS,
            ) {
                Ok((bc, _)) => ShaderCacheStatus::Ready(bc),
                Err(e) => ShaderCacheStatus::Failed(e),
            };
        }
        ASYNC_COMPILER.1.notify_one();
    }
    ShaderCacheStatus::Compiling
}

fn try_get_or_compile_hlsl_async_with_dir(
    cache_key: &str,
    source: &str,
    name_nul: &[u8],
    target_nul: &[u8],
    disk_dir: Option<&Path>,
) -> ShaderCacheStatus {
    try_get_or_compile_hlsl_async_with_dir_and_entry(
        cache_key, source, name_nul, b"main\0", target_nul, disk_dir,
    )
}

/// Non-blocking shader bytecode lookup backed by RAM cache, `%LOCALAPPDATA%\AM-Light\shader_cache`
/// disk DXBC cache, and a LIFO priority background compiler thread.
///
/// Never calls `D3DCompile` on the UI thread; wakes the registered UI window via
/// `audio_viz::wake_registered_ui_window()` as soon as background compilation finishes.
pub fn try_get_or_compile_hlsl_async(
    cache_key: &str,
    source: &str,
    name_nul: &[u8],
    target_nul: &[u8],
) -> ShaderCacheStatus {
    let disk_dir = resolve_disk_cache_dir();
    try_get_or_compile_hlsl_async_with_dir(
        cache_key,
        source,
        name_nul,
        target_nul,
        disk_dir.as_deref(),
    )
}

/// Non-blocking shader bytecode lookup for a custom HLSL `entry_nul` entry point, preserving the
/// full `D3DCompile` error string inside [`ShaderCacheStatus::Failed`] on failure.
pub fn try_get_or_compile_hlsl_async_with_err(
    cache_key: &str,
    source: &str,
    name_nul: &[u8],
    entry_nul: &[u8],
    target_nul: &[u8],
) -> ShaderCacheStatus {
    let disk_dir = resolve_disk_cache_dir();
    try_get_or_compile_hlsl_async_with_dir_and_entry(
        cache_key,
        source,
        name_nul,
        entry_nul,
        target_nul,
        disk_dir.as_deref(),
    )
}

/// Removes a cached RAM DXBC blob and any recorded async compilation failure for the given shader.
pub fn invalidate_cached_shader(
    cache_key: &str,
    target_nul: &[u8],
    entry_nul: &[u8],
    source: &str,
) {
    let hash = compute_shader_hash_with_entry_and_flags(
        cache_key,
        target_nul,
        entry_nul,
        source,
        SHADER_OPT_FLAGS,
    );
    RAM_CACHE.lock().unwrap_or_else(|e| e.into_inner()).remove(&hash);
    ASYNC_COMPILER
        .0
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .failed
        .remove(&hash);
}

#[inline]
fn should_skip_prewarm(jobs_empty: bool, test_sandbox_set: bool) -> bool {
    jobs_empty || test_sandbox_set
}

/// Spawns a one-shot background thread (`viz-shader-prewarm`) that populates both RAM and disk
/// DXBC caches for all `jobs` without blocking the UI thread.
///
/// Automatically skipped when `AM_LIGHT_TEST_SANDBOX` is set so unit tests remain deterministic.
pub fn spawn_background_prewarm(
    jobs: Vec<(&'static str, String, &'static [u8], &'static [u8])>,
) {
    if should_skip_prewarm(jobs.is_empty(), crate::paths::is_test_sandbox()) {
        return;
    }
    if PREWARM_STARTED
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return;
    }
    let spawn_result = std::thread::Builder::new()
        .name("viz-shader-prewarm".to_string())
        .stack_size(SHADER_COMPILER_THREAD_STACK_BYTES)
        .spawn(move || {
            let started = Instant::now();
            let total = jobs.len();
            let mut compiled_ok = 0usize;
            for (cache_key, source, name_nul, target_nul) in jobs {
                let scoped_key = ShaderProfile::from_target_nul(target_nul)
                    .map(|p| p.scoped_cache_key(cache_key))
                    .unwrap_or_else(|| cache_key.to_string());
                match get_or_compile_hlsl(&scoped_key, &source, name_nul, target_nul) {
                    Ok(_) => compiled_ok += 1,
                    Err(err) => {
                        crate::logger::warn(
                            "viz_shader_cache",
                            &format!("prewarm shader '{scoped_key}' failed: {err}"),
                        );
                    }
                }
            }
            crate::logger::info(
                "viz_shader_cache",
                &format!(
                    "prewarm completed {compiled_ok}/{total} shaders in {:.1} ms",
                    started.elapsed().as_secs_f64() * 1000.0
                ),
            );
        });
    if spawn_result.is_err() {
        PREWARM_STARTED.store(false, Ordering::Release);
    }
}

// ============================================================================
// Shared D3D11 / Direct2D State Isolation, Format Probing & Device-Lost Guards
// ============================================================================

/// Checks `ID3D11Device::GetDeviceRemovedReason()` and logs the exact HRESULT on device loss/TDR.
pub(crate) fn check_device_removed(device: &ID3D11Device, scope: &str) -> Result<(), String> {
    let res = unsafe { device.GetDeviceRemovedReason() };
    if let Err(err) = res {
        let msg = format!(
            "D3D11 device removed/hung (hr=0x{:08X}: {err})",
            err.code().0 as u32
        );
        crate::logger::warn(scope, &msg);
        return Err(msg);
    }
    Ok(())
}

/// Probes `ID3D11Device::CheckFormatSupport` for a Direct2D-compatible offscreen render target
/// format (`B8G8R8A8_UNORM` preferred, `R8G8B8A8_UNORM` fallback).
pub(crate) fn pick_render_surface_format(device: &ID3D11Device) -> Result<DXGI_FORMAT, String> {
    let required = (D3D11_FORMAT_SUPPORT_TEXTURE2D.0
        | D3D11_FORMAT_SUPPORT_RENDER_TARGET.0
        | D3D11_FORMAT_SUPPORT_SHADER_SAMPLE.0) as u32;
    for fmt in [DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_R8G8B8A8_UNORM] {
        if let Ok(flags) = unsafe { device.CheckFormatSupport(fmt) } {
            if (flags & required) == required {
                return Ok(fmt);
            }
        }
    }
    Err("neither B8G8R8A8_UNORM nor R8G8B8A8_UNORM supports TEXTURE2D+RTV+SRV".to_string())
}

/// Reusable D3D11 context-isolation helper shared by `AudioLinkGpu` and `VizShadersGpu`.
///
/// Primary path uses D3D11.1 `ID3DDeviceContextState` (`SwapDeviceContextState`). When a legacy
/// WDDM 1.1 / Win7 driver lacks `ID3D11Device1` or refuses `CreateDeviceContextState`, it falls
/// back transparently to full manual pipeline state save/restore so Direct2D's cached D3D11 state
/// (RTVs, DSV, depth-stencil, blend, rasterizer, viewports, scissors, shaders, IA) is never clobbered.
/// Always brackets D3D11 work with `ID3D11Multithread::Enter()/Leave()` when available so shared
/// Media Foundation DXVA decode threads cannot interleave during swapped state.
pub(crate) struct D3D11ContextIsolation {
    multithread: Option<ID3D11Multithread>,
    state_swap: Option<(ID3D11DeviceContext1, ID3DDeviceContextState)>,
    feature_level: D3D_FEATURE_LEVEL,
}

impl D3D11ContextIsolation {
    pub(crate) fn new(device: &ID3D11Device, ctx: &ID3D11DeviceContext, scope: &str) -> Self {
        unsafe {
            let feature_level = device.GetFeatureLevel();
            let multithread = ctx
                .cast::<ID3D11Multithread>()
                .ok()
                .or_else(|| device.cast::<ID3D11Multithread>().ok());

            let state_swap = Self::try_create_context_state(device, ctx, feature_level, scope);
            Self {
                multithread,
                state_swap,
                feature_level,
            }
        }
    }

    unsafe fn try_create_context_state(
        device: &ID3D11Device,
        ctx: &ID3D11DeviceContext,
        feature_level: D3D_FEATURE_LEVEL,
        scope: &str,
    ) -> Option<(ID3D11DeviceContext1, ID3DDeviceContextState)> {
        let device1: ID3D11Device1 = match device.cast() {
            Ok(d1) => d1,
            Err(err) => {
                crate::logger::warn(
                    scope,
                    &format!(
                        "ID3D11Device1 unavailable (hr=0x{:08X}); using manual D3D11 state save/restore",
                        err.code().0 as u32
                    ),
                );
                return None;
            }
        };
        let ctx1: ID3D11DeviceContext1 = match ctx.cast() {
            Ok(c1) => c1,
            Err(err) => {
                crate::logger::warn(
                    scope,
                    &format!(
                        "ID3D11DeviceContext1 unavailable (hr=0x{:08X}); using manual D3D11 state save/restore",
                        err.code().0 as u32
                    ),
                );
                return None;
            }
        };
        let fls = [feature_level];
        let mut chosen_fl = feature_level;
        let mut ctx_state_opt: Option<ID3DDeviceContextState> = None;
        if let Err(err) = device1.CreateDeviceContextState(
            0,
            &fls,
            D3D11_SDK_VERSION,
            &ID3D11Device::IID,
            Some(&mut chosen_fl),
            Some(&mut ctx_state_opt),
        ) {
            crate::logger::warn(
                scope,
                &format!(
                    "CreateDeviceContextState failed (fl=0x{:X}, hr=0x{:08X}: {err}); falling back to manual D3D11 state save/restore",
                    feature_level.0,
                    err.code().0 as u32
                ),
            );
            return None;
        }
        ctx_state_opt.map(|st| (ctx1, st))
    }

    #[cfg(test)]
    pub(crate) fn new_manual_fallback_for_test(
        device: &ID3D11Device,
        ctx: &ID3D11DeviceContext,
    ) -> Self {
        unsafe {
            let feature_level = device.GetFeatureLevel();
            let multithread = ctx
                .cast::<ID3D11Multithread>()
                .ok()
                .or_else(|| device.cast::<ID3D11Multithread>().ok());
            Self {
                multithread,
                state_swap: None,
                feature_level,
            }
        }
    }

    #[cfg(test)]
    #[inline]
    pub(crate) fn uses_context_state_swap(&self) -> bool {
        self.state_swap.is_some()
    }

    pub(crate) unsafe fn enter<'a>(&'a self, ctx: &'a ID3D11DeviceContext) -> D3D11StateGuard<'a> {
        if let Some(ref mt) = self.multithread {
            mt.Enter();
        }
        let restore = if let Some((ref ctx1, ref state)) = self.state_swap {
            let mut prev: Option<ID3DDeviceContextState> = None;
            ctx1.SwapDeviceContextState(state, Some(&mut prev));
            StateRestoreKind::Swap { ctx1, prev }
        } else {
            StateRestoreKind::Manual(Box::new(ManualD3D11Snapshot::capture(ctx)))
        };

        // Ensure clean stage state before drawing: no stale depth-stencil or optional shader stages.
        ctx.OMSetDepthStencilState(None::<&ID3D11DepthStencilState>, 0);
        ctx.GSSetShader(None::<&ID3D11GeometryShader>, None);
        if self.feature_level.0 >= D3D_FEATURE_LEVEL_11_0.0 {
            ctx.HSSetShader(None::<&ID3D11HullShader>, None);
            ctx.DSSetShader(None::<&ID3D11DomainShader>, None);
            ctx.CSSetShader(None::<&ID3D11ComputeShader>, None);
        }

        D3D11StateGuard {
            ctx,
            multithread: self.multithread.as_ref(),
            restore,
        }
    }
}

struct ManualD3D11Snapshot {
    rtvs: [Option<ID3D11RenderTargetView>; 8],
    dsv: Option<ID3D11DepthStencilView>,
    depth_stencil: Option<ID3D11DepthStencilState>,
    stencil_ref: u32,
    blend_state: Option<ID3D11BlendState>,
    blend_factor: [f32; 4],
    sample_mask: u32,
    rasterizer: Option<ID3D11RasterizerState>,
    viewports: [D3D11_VIEWPORT; 16],
    num_viewports: u32,
    scissors: [RECT; 16],
    num_scissors: u32,
    input_layout: Option<ID3D11InputLayout>,
    topology: D3D_PRIMITIVE_TOPOLOGY,
    vs: Option<ID3D11VertexShader>,
    ps: Option<ID3D11PixelShader>,
    ps_cb: [Option<ID3D11Buffer>; 2],
    ps_srv: [Option<ID3D11ShaderResourceView>; 3],
    ps_samp: [Option<ID3D11SamplerState>; 1],
}

impl ManualD3D11Snapshot {
    unsafe fn capture(ctx: &ID3D11DeviceContext) -> Self {
        let mut rtvs: [Option<ID3D11RenderTargetView>; 8] = std::array::from_fn(|_| None);
        let mut dsv: Option<ID3D11DepthStencilView> = None;
        ctx.OMGetRenderTargets(Some(&mut rtvs), Some(&mut dsv));

        let mut depth_stencil: Option<ID3D11DepthStencilState> = None;
        let mut stencil_ref: u32 = 0;
        ctx.OMGetDepthStencilState(Some(&mut depth_stencil), Some(&mut stencil_ref));

        let mut blend_state: Option<ID3D11BlendState> = None;
        let mut blend_factor = [0.0f32; 4];
        let mut sample_mask: u32 = 0xFFFF_FFFF;
        ctx.OMGetBlendState(
            Some(&mut blend_state),
            Some(&mut blend_factor),
            Some(&mut sample_mask),
        );

        let rasterizer = ctx.RSGetState().ok();

        let mut viewports = [D3D11_VIEWPORT::default(); 16];
        let mut num_viewports: u32 = viewports.len() as u32;
        ctx.RSGetViewports(&mut num_viewports, Some(viewports.as_mut_ptr()));
        num_viewports = num_viewports.min(viewports.len() as u32);

        let mut scissors = [RECT::default(); 16];
        let mut num_scissors: u32 = scissors.len() as u32;
        ctx.RSGetScissorRects(&mut num_scissors, Some(scissors.as_mut_ptr()));
        num_scissors = num_scissors.min(scissors.len() as u32);

        let input_layout = ctx.IAGetInputLayout().ok();
        let topology = ctx.IAGetPrimitiveTopology();

        let mut vs: Option<ID3D11VertexShader> = None;
        ctx.VSGetShader(&mut vs, None, None);
        let mut ps: Option<ID3D11PixelShader> = None;
        ctx.PSGetShader(&mut ps, None, None);

        let mut ps_cb: [Option<ID3D11Buffer>; 2] = [None, None];
        ctx.PSGetConstantBuffers(0, Some(&mut ps_cb));
        let mut ps_srv: [Option<ID3D11ShaderResourceView>; 3] = [None, None, None];
        ctx.PSGetShaderResources(0, Some(&mut ps_srv));
        let mut ps_samp: [Option<ID3D11SamplerState>; 1] = [None];
        ctx.PSGetSamplers(0, Some(&mut ps_samp));

        Self {
            rtvs,
            dsv,
            depth_stencil,
            stencil_ref,
            blend_state,
            blend_factor,
            sample_mask,
            rasterizer,
            viewports,
            num_viewports,
            scissors,
            num_scissors,
            input_layout,
            topology,
            vs,
            ps,
            ps_cb,
            ps_srv,
            ps_samp,
        }
    }

    unsafe fn restore(&self, ctx: &ID3D11DeviceContext) {
        ctx.OMSetRenderTargets(Some(&self.rtvs), self.dsv.as_ref());
        ctx.OMSetDepthStencilState(self.depth_stencil.as_ref(), self.stencil_ref);
        ctx.OMSetBlendState(
            self.blend_state.as_ref(),
            Some(&self.blend_factor),
            self.sample_mask,
        );
        ctx.RSSetState(self.rasterizer.as_ref());
        ctx.RSSetViewports(Some(&self.viewports[..self.num_viewports as usize]));
        ctx.RSSetScissorRects(Some(&self.scissors[..self.num_scissors as usize]));
        ctx.IASetInputLayout(self.input_layout.as_ref());
        ctx.IASetPrimitiveTopology(self.topology);
        ctx.VSSetShader(self.vs.as_ref(), None);
        ctx.PSSetShader(self.ps.as_ref(), None);
        ctx.PSSetConstantBuffers(0, Some(&self.ps_cb));
        ctx.PSSetShaderResources(0, Some(&self.ps_srv));
        ctx.PSSetSamplers(0, Some(&self.ps_samp));
    }
}

enum StateRestoreKind<'a> {
    Swap {
        ctx1: &'a ID3D11DeviceContext1,
        prev: Option<ID3DDeviceContextState>,
    },
    Manual(Box<ManualD3D11Snapshot>),
}

pub(crate) struct D3D11StateGuard<'a> {
    ctx: &'a ID3D11DeviceContext,
    multithread: Option<&'a ID3D11Multithread>,
    restore: StateRestoreKind<'a>,
}

impl Drop for D3D11StateGuard<'_> {
    fn drop(&mut self) {
        unsafe {
            let empty_srvs: [Option<ID3D11ShaderResourceView>; 1] = [None];
            self.ctx.PSSetShaderResources(0, Some(&empty_srvs));
            let empty_cbs: [Option<ID3D11Buffer>; 1] = [None];
            self.ctx.PSSetConstantBuffers(0, Some(&empty_cbs));
            let empty_rtvs: [Option<ID3D11RenderTargetView>; 1] = [None];
            self.ctx
                .OMSetRenderTargets(Some(&empty_rtvs), None::<&ID3D11DepthStencilView>);
            self.ctx
                .OMSetDepthStencilState(None::<&ID3D11DepthStencilState>, 0);

            match &self.restore {
                StateRestoreKind::Swap { ctx1, prev } => {
                    if let Some(ref prev_state) = prev {
                        ctx1.SwapDeviceContextState(prev_state, None);
                    }
                }
                StateRestoreKind::Manual(snap) => {
                    snap.restore(self.ctx);
                }
            }

            if let Some(mt) = self.multithread {
                mt.Leave();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsStr;
    use std::time::Duration;

    struct TempDirGuard {
        path: PathBuf,
    }

    impl TempDirGuard {
        fn new(prefix: &str) -> Self {
            let seq = TMP_FILE_SEQ.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "{prefix}_{}_{}_{}",
                std::process::id(),
                unsafe { GetCurrentThreadId() },
                seq
            ));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).expect("create temp shader cache dir");
            Self { path }
        }
    }

    impl Drop for TempDirGuard {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    const SAMPLE_PS_HLSL: &str = r#"
cbuffer TestParams : register(b0) {
    float4 u_time_res;
    float4 u_color;
};

struct PSInput {
    float4 pos : SV_POSITION;
    float2 uv  : TEXCOORD0;
};

float4 main(PSInput input) : SV_TARGET {
    float2 p = input.uv * 2.0 - 1.0;
    float acc = 0.0;
    [loop]
    for (int i = 0; i < 8; i++) {
        float fi = (float)i + 1.0;
        p = float2(
            p.x * cos(0.37 * fi) - p.y * sin(0.37 * fi),
            p.x * sin(0.37 * fi) + p.y * cos(0.37 * fi)
        );
        acc += sin(p.x * fi + u_time_res.x) * cos(p.y * fi - u_time_res.x) / fi;
    }
    float3 rgb = saturate(u_color.rgb * (0.5 + 0.5 * acc));
    return float4(rgb, 1.0);
}
"#;

    #[test]
    fn dxbc_cache_compiles_validates_magic_and_hits_ram_and_disk() {
        let tmp = TempDirGuard::new("am_light_dxbc_cache_test");
        let cache_key = "test_ps_cache_roundtrip";
        let name_nul = b"test_ps_cache_roundtrip.hlsl\0";
        let target_nul = b"ps_4_0\0";
        let hash = compute_shader_hash(cache_key, target_nul, SAMPLE_PS_HLSL);
        let expected_file = tmp.path.join(cache_file_name(cache_key, hash));

        // Ensure clean RAM slot before measuring cold compile.
        {
            let mut cache = RAM_CACHE.lock().unwrap_or_else(|e| e.into_inner());
            cache.remove(&hash);
        }

        // 1. Cold compile populates both RAM and disk with valid DXBC bytes.
        let t_cold = Instant::now();
        let (bc_cold, origin_cold) = get_or_compile_hlsl_with_dir(
            cache_key,
            SAMPLE_PS_HLSL,
            name_nul,
            target_nul,
            Some(&tmp.path),
        )
        .expect("cold HLSL compile must succeed");
        let cold_elapsed = t_cold.elapsed();
        assert_eq!(origin_cold, CacheOrigin::Compiled);
        assert!(
            bc_cold.len() >= DXBC_MIN_BYTES,
            "DXBC bytecode unexpectedly small: {} bytes",
            bc_cold.len()
        );
        assert_eq!(&bc_cold[0..4], b"DXBC", "compiled output must start with DXBC magic");
        assert!(expected_file.is_file(), "disk cache file must exist after cold compile");
        assert_eq!(
            fs::read(&expected_file).expect("read cached dxbc file"),
            bc_cold,
            "disk file bytes must match cold compiled bytecode"
        );

        // No stray temporary atomic-write files left behind.
        let tmp_leftovers: Vec<_> = fs::read_dir(&tmp.path)
            .expect("list temp dir")
            .filter_map(Result::ok)
            .filter(|e| e.file_name().to_string_lossy().contains(".tmp."))
            .collect();
        assert!(
            tmp_leftovers.is_empty(),
            "atomic write left temporary files: {tmp_leftovers:?}"
        );

        // 2. Second call hits Tier 1 RAM cache in < 1 ms and returns bit-identical bytes.
        let t_ram = Instant::now();
        let (bc_ram, origin_ram) = get_or_compile_hlsl_with_dir(
            cache_key,
            SAMPLE_PS_HLSL,
            name_nul,
            target_nul,
            Some(&tmp.path),
        )
        .expect("RAM cache hit must succeed");
        let ram_elapsed = t_ram.elapsed();
        assert_eq!(origin_ram, CacheOrigin::RamHit);
        assert_eq!(bc_ram, bc_cold);
        assert!(
            ram_elapsed < Duration::from_millis(1),
            "RAM hit took {:?}, expected < 1 ms",
            ram_elapsed
        );

        // 3. Evict RAM entry and verify Tier 2 disk hit returns bit-identical bytes.
        {
            let mut cache = RAM_CACHE.lock().unwrap_or_else(|e| e.into_inner());
            cache.remove(&hash);
        }
        let t_disk = Instant::now();
        let (bc_disk, origin_disk) = get_or_compile_hlsl_with_dir(
            cache_key,
            SAMPLE_PS_HLSL,
            name_nul,
            target_nul,
            Some(&tmp.path),
        )
        .expect("disk cache hit must succeed");
        let disk_elapsed = t_disk.elapsed();
        assert_eq!(origin_disk, CacheOrigin::DiskHit);
        assert_eq!(bc_disk, bc_cold);

        // Confirm disk hit repopulated Tier 1 RAM cache.
        let (bc_after_disk, origin_after_disk) = get_or_compile_hlsl_with_dir(
            cache_key,
            SAMPLE_PS_HLSL,
            name_nul,
            target_nul,
            Some(&tmp.path),
        )
        .expect("RAM hit after disk load must succeed");
        assert_eq!(origin_after_disk, CacheOrigin::RamHit);
        assert_eq!(bc_after_disk, bc_cold);

        // 4. Corrupt the disk cache file (bad magic) and evict RAM: must ignore & recompile.
        let mut corrupt_bytes = vec![0xA5u8; 96];
        corrupt_bytes[0..4].copy_from_slice(b"BAD!");
        fs::write(&expected_file, &corrupt_bytes).expect("write corrupt cache file");
        {
            let mut cache = RAM_CACHE.lock().unwrap_or_else(|e| e.into_inner());
            cache.remove(&hash);
        }
        let (bc_repaired, origin_repaired) = get_or_compile_hlsl_with_dir(
            cache_key,
            SAMPLE_PS_HLSL,
            name_nul,
            target_nul,
            Some(&tmp.path),
        )
        .expect("corrupt disk cache must trigger clean recompile");
        assert_eq!(origin_repaired, CacheOrigin::Compiled);
        assert_eq!(bc_repaired, bc_cold);
        assert_eq!(
            fs::read(&expected_file).expect("read repaired disk cache file"),
            bc_cold,
            "repaired disk cache file must overwrite corrupt bytes"
        );

        // 5. Truncated DXBC file (< 32 bytes even with DXBC prefix) must also recompile cleanly.
        fs::write(&expected_file, &bc_cold[..16]).expect("write truncated cache file");
        {
            let mut cache = RAM_CACHE.lock().unwrap_or_else(|e| e.into_inner());
            cache.remove(&hash);
        }
        let (bc_trunc_repaired, origin_trunc) = get_or_compile_hlsl_with_dir(
            cache_key,
            SAMPLE_PS_HLSL,
            name_nul,
            target_nul,
            Some(&tmp.path),
        )
        .expect("truncated disk cache must trigger clean recompile");
        assert_eq!(origin_trunc, CacheOrigin::Compiled);
        assert_eq!(bc_trunc_repaired, bc_cold);

        // 6. Removing the disk file while RAM is warm still serves bit-identical bytes from RAM
        // without recreating the disk file.
        fs::remove_file(&expected_file).expect("remove disk cache file");
        let (bc_ram_only, origin_ram_only) = get_or_compile_hlsl_with_dir(
            cache_key,
            SAMPLE_PS_HLSL,
            name_nul,
            target_nul,
            Some(&tmp.path),
        )
        .expect("RAM hit must succeed without disk file");
        assert_eq!(origin_ram_only, CacheOrigin::RamHit);
        assert_eq!(bc_ram_only, bc_cold);
        assert!(
            !expected_file.exists(),
            "RAM hit must not touch disk or rewrite removed file"
        );

        // 7. Repeat 5 measured cycles (compiler DLL already resident) to report median + range.
        const RUNS: usize = 5;
        let mut cold_us = [0.0f64; RUNS];
        let mut ram_us = [0.0f64; RUNS];
        let mut disk_us = [0.0f64; RUNS];
        for i in 0..RUNS {
            let _ = fs::remove_file(&expected_file);
            {
                let mut cache = RAM_CACHE.lock().unwrap_or_else(|e| e.into_inner());
                cache.remove(&hash);
            }
            let t0 = Instant::now();
            let (bc_c, orig_c) = get_or_compile_hlsl_with_dir(
                cache_key,
                SAMPLE_PS_HLSL,
                name_nul,
                target_nul,
                Some(&tmp.path),
            )
            .expect("measured cold compile");
            cold_us[i] = t0.elapsed().as_secs_f64() * 1_000_000.0;
            assert_eq!(orig_c, CacheOrigin::Compiled);
            assert_eq!(bc_c, bc_cold);

            let t1 = Instant::now();
            let (bc_r, orig_r) = get_or_compile_hlsl_with_dir(
                cache_key,
                SAMPLE_PS_HLSL,
                name_nul,
                target_nul,
                Some(&tmp.path),
            )
            .expect("measured RAM hit");
            ram_us[i] = t1.elapsed().as_secs_f64() * 1_000_000.0;
            assert_eq!(orig_r, CacheOrigin::RamHit);
            assert_eq!(bc_r, bc_cold);

            {
                let mut cache = RAM_CACHE.lock().unwrap_or_else(|e| e.into_inner());
                cache.remove(&hash);
            }
            let t2 = Instant::now();
            let (bc_d, orig_d) = get_or_compile_hlsl_with_dir(
                cache_key,
                SAMPLE_PS_HLSL,
                name_nul,
                target_nul,
                Some(&tmp.path),
            )
            .expect("measured disk hit");
            disk_us[i] = t2.elapsed().as_secs_f64() * 1_000_000.0;
            assert_eq!(orig_d, CacheOrigin::DiskHit);
            assert_eq!(bc_d, bc_cold);
        }
        cold_us.sort_by(|a, b| a.total_cmp(b));
        ram_us.sort_by(|a, b| a.total_cmp(b));
        disk_us.sort_by(|a, b| a.total_cmp(b));

        println!(
            "[viz_shader_cache] bytes={}, initial_cold={:.3} ms, initial_ram={:.1} us, initial_disk={:.1} us | 5-run median (min..max): cold={:.3} ms ({:.3}..{:.3} ms), ram={:.1} us ({:.1}..{:.1} us), disk={:.1} us ({:.1}..{:.1} us)",
            bc_cold.len(),
            cold_elapsed.as_secs_f64() * 1000.0,
            ram_elapsed.as_secs_f64() * 1_000_000.0,
            disk_elapsed.as_secs_f64() * 1_000_000.0,
            cold_us[RUNS / 2] / 1000.0,
            cold_us[0] / 1000.0,
            cold_us[RUNS - 1] / 1000.0,
            ram_us[RUNS / 2],
            ram_us[0],
            ram_us[RUNS - 1],
            disk_us[RUNS / 2],
            disk_us[0],
            disk_us[RUNS - 1],
        );
    }

    #[test]
    fn compile_hlsl_with_warnings_succeeds_cleanly_and_surfaces_syntax_errors() {
        let (bytecode, warnings) = compile_hlsl_with_warnings(
            SAMPLE_PS_HLSL,
            b"sample_ps.hlsl\0",
            b"ps_4_0\0",
        )
        .expect("valid HLSL must compile");
        assert!(is_valid_dxbc(&bytecode));
        assert!(
            warnings.trim().is_empty(),
            "expected zero warnings, got: {warnings}"
        );

        // Non-NUL-terminated slices are safely NUL-terminated at the FFI boundary.
        let (bytecode_non_nul, warnings_non_nul) = compile_hlsl_with_warnings(
            SAMPLE_PS_HLSL,
            b"sample_ps.hlsl",
            b"ps_4_0",
        )
        .expect("non-NUL slices must compile cleanly");
        assert_eq!(bytecode_non_nul, bytecode);
        assert!(warnings_non_nul.trim().is_empty());

        let err = compile_hlsl_with_warnings(
            "float4 main() : SV_TARGET { return undefined_symbol; }",
            b"broken.hlsl\0",
            b"ps_4_0\0",
        )
        .expect_err("invalid HLSL must fail compilation");
        assert!(
            err.contains("D3DCompile failed"),
            "unexpected error format: {err}"
        );

        assert!(compile_hlsl_with_warnings(SAMPLE_PS_HLSL, b"a\0", b"").is_err());
    }

    #[test]
    fn prewarm_skip_and_filename_sanitization_behave_safely() {
        assert!(should_skip_prewarm(true, false));
        assert!(should_skip_prewarm(false, true));
        assert!(should_skip_prewarm(true, true));
        assert!(!should_skip_prewarm(false, false));

        assert_eq!(sanitize_cache_key("cloudy_silk"), "cloudy_silk");
        assert_eq!(sanitize_cache_key("viz/ps:1.hlsl"), "viz_ps_1_hlsl");
        assert_eq!(sanitize_cache_key("///..."), "shader");
    }

    #[test]
    fn resolve_disk_cache_dir_follows_env_precedence() {
        let custom = OsStr::new(r"E:\custom_cache");
        let default_dir = PathBuf::from(r"C:\Users\demo\AppData\Local\AM-Light\shader_cache");

        assert_eq!(
            resolve_disk_cache_dir_from_env(Some(custom), true, Some(default_dir.clone())),
            Some(PathBuf::from(custom))
        );
        assert_eq!(
            resolve_disk_cache_dir_from_env(None, true, Some(default_dir.clone())),
            None
        );
        assert_eq!(
            resolve_disk_cache_dir_from_env(None, false, Some(default_dir.clone())),
            Some(default_dir)
        );
        assert_eq!(resolve_disk_cache_dir_from_env(None, false, None), None);
        if std::env::var_os("AM_LIGHT_SHADER_CACHE_DIR").is_none() {
            assert_eq!(
                resolve_disk_cache_dir(),
                None,
                "unit tests must never resolve a real disk shader cache without explicit override"
            );
        }
    }

    #[test]
    fn shader_hash_is_deterministic_and_distinct_across_inputs() {
        let h1 = compute_shader_hash("cloudy_silk", b"ps_4_0\0", SAMPLE_PS_HLSL);
        let h2 = compute_shader_hash("cloudy_silk", b"ps_4_0\0", SAMPLE_PS_HLSL);
        assert_eq!(h1, h2);

        let h_key = compute_shader_hash("cloudy_pool", b"ps_4_0\0", SAMPLE_PS_HLSL);
        let h_target = compute_shader_hash("cloudy_silk", b"vs_4_0\0", SAMPLE_PS_HLSL);
        let h_src = compute_shader_hash("cloudy_silk", b"ps_4_0\0", "float4 main() : SV_TARGET { return 0; }");
        assert_ne!(h1, h_key);
        assert_ne!(h1, h_target);
        assert_ne!(h1, h_src);

        // Field delimiter prevents concatenation ambiguity.
        assert_ne!(
            compute_shader_hash("ab", b"ps_4_0\0", "c"),
            compute_shader_hash("a", b"ps_4_0\0", "bc")
        );
    }

    #[test]
    fn shader_profile_selection_and_dxbc_cache_key_separation() {
        use windows::Win32::Graphics::Direct3D::{
            D3D_FEATURE_LEVEL_10_0, D3D_FEATURE_LEVEL_10_1, D3D_FEATURE_LEVEL_11_0,
            D3D_FEATURE_LEVEL_11_1, D3D_FEATURE_LEVEL_9_1, D3D_FEATURE_LEVEL_9_3,
        };

        assert!(!ShaderProfile::supports_sm4(D3D_FEATURE_LEVEL_9_1));
        assert!(!ShaderProfile::supports_sm4(D3D_FEATURE_LEVEL_9_3));
        assert!(ShaderProfile::supports_sm4(D3D_FEATURE_LEVEL_10_0));
        assert!(ShaderProfile::supports_sm4(D3D_FEATURE_LEVEL_10_1));
        assert!(ShaderProfile::supports_sm4(D3D_FEATURE_LEVEL_11_0));
        assert!(ShaderProfile::supports_sm4(D3D_FEATURE_LEVEL_11_1));

        assert_eq!(ShaderProfile::for_feature_level(D3D_FEATURE_LEVEL_9_3), ShaderProfile::Sm40);
        assert_eq!(ShaderProfile::for_feature_level(D3D_FEATURE_LEVEL_10_0), ShaderProfile::Sm40);
        assert_eq!(ShaderProfile::for_feature_level(D3D_FEATURE_LEVEL_10_1), ShaderProfile::Sm40);
        assert_eq!(ShaderProfile::for_feature_level(D3D_FEATURE_LEVEL_11_0), ShaderProfile::Sm50);
        assert_eq!(ShaderProfile::for_feature_level(D3D_FEATURE_LEVEL_11_1), ShaderProfile::Sm50);

        assert_eq!(ShaderProfile::Sm50.fallback_profile(), Some(ShaderProfile::Sm40));
        assert_eq!(ShaderProfile::Sm40.fallback_profile(), None);

        let k40 = ShaderProfile::Sm40.scoped_cache_key("audiolink_curved_stage");
        let k50 = ShaderProfile::Sm50.scoped_cache_key("audiolink_curved_stage");
        assert_ne!(k40, k50);
        assert!(k40.ends_with("_sm40"));
        assert!(k50.ends_with("_sm50"));

        let f40 = shader_cache_file_name(&k40, ShaderProfile::Sm40.ps_target_nul(), SAMPLE_PS_HLSL);
        let f50 = shader_cache_file_name(&k50, ShaderProfile::Sm50.ps_target_nul(), SAMPLE_PS_HLSL);
        assert_ne!(f40, f50);
        assert!(f40.starts_with("audiolink_curved_stage_sm40_"));
        assert!(f50.starts_with("audiolink_curved_stage_sm50_"));
    }

    #[test]
    fn async_shader_compile_is_nonblocking_writes_disk_and_ram_clear_reloads_from_disk() {
        let tmp = TempDirGuard::new("am_light_async_dxbc_test");
        let cache_key = "test_ps_async_roundtrip";
        let name_nul = b"test_ps_async_roundtrip.hlsl\0";
        let target_nul = b"ps_4_0\0";
        let hash = compute_shader_hash(cache_key, target_nul, SAMPLE_PS_HLSL);

        {
            let mut ram = RAM_CACHE.lock().unwrap_or_else(|e| e.into_inner());
            ram.remove(&hash);
        }

        // Cold call returns Compiling immediately (non-blocking) and schedules background compile.
        let t0 = Instant::now();
        let st0 = try_get_or_compile_hlsl_async_with_dir(
            cache_key,
            SAMPLE_PS_HLSL,
            name_nul,
            target_nul,
            Some(&tmp.path),
        );
        let call_ms = t0.elapsed().as_secs_f64() * 1000.0;
        assert!(
            matches!(st0, ShaderCacheStatus::Compiling),
            "cold async shader lookup must return Compiling immediately (got {st0:?})"
        );
        assert!(
            call_ms < 50.0,
            "cold async shader lookup must never block UI thread (took {call_ms:.1} ms)"
        );

        // Wait up to 8s for background compiler to finish and populate RAM + disk cache.
        let mut ready_bc = None;
        let deadline = Instant::now() + Duration::from_secs(8);
        while Instant::now() < deadline {
            match try_get_or_compile_hlsl_async_with_dir(
                cache_key,
                SAMPLE_PS_HLSL,
                name_nul,
                target_nul,
                Some(&tmp.path),
            ) {
                ShaderCacheStatus::Ready(bc) => {
                    ready_bc = Some(bc);
                    break;
                }
                ShaderCacheStatus::Compiling => std::thread::sleep(Duration::from_millis(15)),
                ShaderCacheStatus::Failed(err) => panic!("async shader compile failed: {err}"),
            }
        }
        let bc = ready_bc.expect("async shader compile must complete within 8s");
        assert!(is_valid_dxbc(&bc));
        assert!(ram_cache_len() >= 1);

        // Clearing RAM cache releases in-process blobs, while next lookup hits disk synchronously.
        clear_ram_cache();
        assert_eq!(ram_cache_len(), 0);
        let st_disk = try_get_or_compile_hlsl_async_with_dir(
            cache_key,
            SAMPLE_PS_HLSL,
            name_nul,
            target_nul,
            Some(&tmp.path),
        );
        match st_disk {
            ShaderCacheStatus::Ready(disk_bc) => assert_eq!(disk_bc, bc),
            other => panic!("warm disk DXBC lookup must be instantly Ready, got {other:?}"),
        }
    }
}
