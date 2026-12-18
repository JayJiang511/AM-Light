use super::*;

impl D2DRenderer {
    pub fn new(hwnd: HWND, width_px: u32, height_px: u32, dpi_scale: f32) -> Result<Self, String> {
        unsafe {
            let d2d_factory: ID2D1Factory1 =
                D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)
                    .map_err(|e| format!("D2D1CreateFactory 失败: {e}"))?;

            let feature_levels = [
                D3D_FEATURE_LEVEL_11_1,
                D3D_FEATURE_LEVEL_11_0,
                D3D_FEATURE_LEVEL_10_1,
                D3D_FEATURE_LEVEL_10_0,
            ];
            // Enable BGRA + Video support (without SINGLETHREADED so MF DXVA worker threads can
            // safely share the D3D11 device under ID3D11Multithread protection), falling back
            // gracefully to BGRA-only hardware and then WARP if a GPU/driver refuses VIDEO_SUPPORT.
            let video_flags = D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT;
            let bgra_flags = D3D11_CREATE_DEVICE_BGRA_SUPPORT;

            let mut d3d_device: Option<ID3D11Device> = None;
            let mut d3d_video_support = false;
            let mut d3d_is_warp = false;
            let hr_hw_vid = D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_HARDWARE,
                windows::Win32::Foundation::HMODULE::default(),
                video_flags,
                Some(&feature_levels),
                D3D11_SDK_VERSION,
                Some(&mut d3d_device),
                None,
                None,
            );
            if hr_hw_vid.is_ok() && d3d_device.is_some() {
                d3d_video_support = true;
            } else {
                d3d_device = None;
                let hr_hw_bgra = D3D11CreateDevice(
                    None,
                    D3D_DRIVER_TYPE_HARDWARE,
                    windows::Win32::Foundation::HMODULE::default(),
                    bgra_flags,
                    Some(&feature_levels),
                    D3D11_SDK_VERSION,
                    Some(&mut d3d_device),
                    None,
                    None,
                );
                if hr_hw_bgra.is_err() || d3d_device.is_none() {
                    d3d_device = None;
                    D3D11CreateDevice(
                        None,
                        D3D_DRIVER_TYPE_WARP,
                        windows::Win32::Foundation::HMODULE::default(),
                        bgra_flags,
                        Some(&feature_levels),
                        D3D11_SDK_VERSION,
                        Some(&mut d3d_device),
                        None,
                        None,
                    )
                    .map_err(|e| format!("D3D11CreateDevice 失败: {e}"))?;
                    d3d_is_warp = true;
                }
            }
            let d3d_device = d3d_device.ok_or_else(|| "D3D11Device 为空".to_string())?;
            let d3d_feature_level = d3d_device.GetFeatureLevel();

            // Enable thread-safe immediate-context protection for shared MF DXVA video threads.
            if let Ok(mt) = d3d_device.cast::<ID3D11Multithread>() {
                let _ = mt.SetMultithreadProtected(true);
            }
            if let Ok(ctx) = d3d_device.GetImmediateContext() {
                if let Ok(mt) = ctx.cast::<ID3D11Multithread>() {
                    let _ = mt.SetMultithreadProtected(true);
                }
            }

            let mut mf_dxgi_device_manager: Option<IMFDXGIDeviceManager> = None;
            let mut mf_dxgi_reset_token: u32 = 0;
            if d3d_video_support {
                let mut token: u32 = 0;
                if let Some(mgr) = crate::win_compat::try_create_mf_dxgi_device_manager(&mut token) {
                    if mgr.ResetDevice(&d3d_device, token).is_ok() {
                        mf_dxgi_device_manager = Some(mgr);
                        mf_dxgi_reset_token = token;
                    }
                }
            }

            let dxgi_device: IDXGIDevice = d3d_device
                .cast()
                .map_err(|e| format!("IDXGIDevice cast 失败: {e}"))?;
            // Eliminate DXGI's default 3-frame render-ahead queue -> 1-frame input/scroll latency!
            if let Ok(dxgi_dev1) = dxgi_device.cast::<IDXGIDevice1>() {
                let _ = dxgi_dev1.SetMaximumFrameLatency(2);
            }

            let d2d_device = d2d_factory
                .CreateDevice(&dxgi_device)
                .map_err(|e| format!("CreateDevice 失败: {e}"))?;
            let dc = d2d_device
                .CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)
                .map_err(|e| format!("CreateDeviceContext 失败: {e}"))?;

            let adapter = dxgi_device
                .GetAdapter()
                .map_err(|e| format!("GetAdapter 失败: {e}"))?;
            if !d3d_is_warp {
                if let Ok(desc) = adapter.GetDesc() {
                    if desc.VendorId == 0x1414 && desc.DeviceId == 0x008C {
                        d3d_is_warp = true;
                    }
                }
            }
            let initial_shader_profile =
                crate::viz_shader_cache::ShaderProfile::for_feature_level(d3d_feature_level);
            crate::logger::info(
                "d2d",
                &format!(
                    "D3D11 initialized (fl=0x{:X}, warp={d3d_is_warp}, video={d3d_video_support}, shader_profile={initial_shader_profile:?})",
                    d3d_feature_level.0
                ),
            );
            let dxgi_adapter3 = adapter.cast::<IDXGIAdapter3>().ok();
            let dxgi_factory: IDXGIFactory2 = adapter
                .GetParent()
                .map_err(|e| format!("GetParent IDXGIFactory2 失败: {e}"))?;

            let w = width_px.max(64);
            let h = height_px.max(64);

            // Try DirectComposition + Premultiplied Alpha SwapChain first for true per-pixel anti-aliased
            // custom window corner radius (0 px sharp right-angle up to 28 px smooth rounded rect!)
            let mut dcomp_device: Option<IDCompositionDevice> = None;
            let mut dcomp_target: Option<IDCompositionTarget> = None;
            let mut dcomp_visual: Option<IDCompositionVisual> = None;
            let mut premultiplied_swapchain = false;
            let mut swap_buffer_count = 3u32;
            let mut swap_chain_opt: Option<IDXGISwapChain1> = None;

            let desc_comp = DXGI_SWAP_CHAIN_DESC1 {
                Width: w,
                Height: h,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                Stereo: false.into(),
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                BufferCount: 3,
                Scaling: DXGI_SCALING_STRETCH,
                SwapEffect: DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
                AlphaMode: DXGI_ALPHA_MODE_PREMULTIPLIED,
                Flags: 0,
            };

            if let Some(dc_dev) = crate::win_compat::try_create_dcomp_device(&dxgi_device) {
                if let (Ok(sc), Ok(tgt), Ok(vis)) = (
                    dxgi_factory.CreateSwapChainForComposition(&d3d_device, &desc_comp, None),
                    // `topmost = false` renders the premultiplied-alpha DComp visual tree behind
                    // child HWNDs so on-demand WebView2 lyrics controllers stay visible instead of
                    // being occluded by the swapchain (AM-Light creates no other `WS_CHILD` HWNDs).
                    dc_dev.CreateTargetForHwnd(hwnd, false),
                    dc_dev.CreateVisual(),
                ) {
                    if vis.SetContent(&sc).is_ok()
                        && tgt.SetRoot(&vis).is_ok()
                        && dc_dev.Commit().is_ok()
                    {
                        dcomp_device = Some(dc_dev);
                        dcomp_target = Some(tgt);
                        dcomp_visual = Some(vis);
                        swap_chain_opt = Some(sc);
                        premultiplied_swapchain = true;
                    }
                }
            }

            let swap_chain = if let Some(sc) = swap_chain_opt {
                sc
            } else {
                swap_buffer_count = 3;
                let desc_hwnd_flip = DXGI_SWAP_CHAIN_DESC1 {
                    BufferCount: 3,
                    AlphaMode: DXGI_ALPHA_MODE_IGNORE,
                    ..desc_comp
                };
                match dxgi_factory.CreateSwapChainForHwnd(
                    &d3d_device,
                    hwnd,
                    &desc_hwnd_flip,
                    None,
                    None,
                ) {
                    Ok(sc) => sc,
                    Err(_) => {
                        // Legacy Win7 / WDDM 1.1 fallback when FLIP_SEQUENTIAL is unsupported.
                        swap_buffer_count = 2;
                        let desc_hwnd_seq = DXGI_SWAP_CHAIN_DESC1 {
                            BufferCount: 2,
                            SwapEffect: DXGI_SWAP_EFFECT_SEQUENTIAL,
                            AlphaMode: DXGI_ALPHA_MODE_UNSPECIFIED,
                            ..desc_comp
                        };
                        dxgi_factory
                            .CreateSwapChainForHwnd(&d3d_device, hwnd, &desc_hwnd_seq, None, None)
                            .or_else(|_| {
                                let desc_hwnd_discard = DXGI_SWAP_CHAIN_DESC1 {
                                    SwapEffect: DXGI_SWAP_EFFECT_DISCARD,
                                    ..desc_hwnd_seq
                                };
                                dxgi_factory.CreateSwapChainForHwnd(
                                    &d3d_device,
                                    hwnd,
                                    &desc_hwnd_discard,
                                    None,
                                    None,
                                )
                            })
                            .map_err(|e| format!("CreateSwapChainForHwnd 失败: {e}"))?
                    }
                }
            };

            let dwrite: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)
                .map_err(|e| format!("DWriteCreateFactory 失败: {e}"))?;
            // High-precision symmetric grayscale anti-aliasing for lyrics:
            // - DWRITE_PIXEL_GEOMETRY_FLAT + clearTypeLevel=0.0 => pure grayscale AA, zero RGB fringing
            // - enhancedContrast=0.0 & grayscaleEnhancedContrast=0.0 => eliminates Windows stem bloat
            //   so CJK ideographs stay crisp, balanced, and open-countered on dark aurora backgrounds
            // - DWRITE_RENDERING_MODE_NATURAL_SYMMETRIC + DWRITE_GRID_FIT_MODE_DISABLED => silky smooth
            //   2D strokes with zero integer-grid stair-stepping during scale/float animations
            let lyrics_text_params: Option<IDWriteRenderingParams> = dwrite
                .cast::<IDWriteFactory2>()
                .ok()
                .and_then(|f2| {
                    f2.CreateCustomRenderingParams(
                        1.8,
                        0.0,
                        0.0,
                        0.0,
                        DWRITE_PIXEL_GEOMETRY_FLAT,
                        DWRITE_RENDERING_MODE_NATURAL_SYMMETRIC,
                        DWRITE_GRID_FIT_MODE_DISABLED,
                    )
                    .ok()
                    .and_then(|p2| p2.cast::<IDWriteRenderingParams>().ok())
                })
                .or_else(|| {
                    dwrite
                        .CreateCustomRenderingParams(
                            1.8,
                            0.0,
                            0.0,
                            DWRITE_PIXEL_GEOMETRY_FLAT,
                            DWRITE_RENDERING_MODE_NATURAL_SYMMETRIC,
                        )
                        .ok()
                });

            // Load bundled OFL Inter Variable font in-process via DirectWrite IDWriteFactory5
            // and merge it with Windows' SystemFontSet so Inter Latin/numerals + CJK/Emoji
            // fallback work seamlessly with zero temporary disk files!
            let mut custom_font_collection: Option<IDWriteFontCollection> = None;
            let mut system_font_fallback: Option<IDWriteFontFallback> = None;
            let mut lyrics_font_fallback: Option<IDWriteFontFallback> = None;
            let mut lyrics_cjk_fallback_chain: Vec<String> = Vec::new();
            let mut in_memory_font_loader: Option<IDWriteInMemoryFontFileLoader> = None;
            let mut bundled_inter_family = String::from("Segoe UI Variable Display");
            let mut bundled_inter_loaded = false;

            if let Ok(factory3) = dwrite.cast::<IDWriteFactory3>() {
                system_font_fallback = factory3.GetSystemFontFallback().ok();
                // Probe system font collection for preferred clean CJK sans-serif fonts.
                // Prefer SC/Pan-CJK families that ship a true Medium/SemiBold (450..=600) face
                // (e.g. PingFang SC, HarmonyOS Sans SC Medium, MiSans, Source Han Sans SC, Noto Sans SC),
                // then remaining installed SC fonts, then Microsoft YaHei UI / Yu Gothic UI fallbacks.
                let mut sys_col: Option<IDWriteFontCollection> = None;
                let _ = dwrite.GetSystemFontCollection(&mut sys_col, false);
                if let Some(ref col) = sys_col {
                    let mut tier1_medium_sc: Vec<String> = Vec::new();
                    let mut tier2_other_sc: Vec<String> = Vec::new();
                    let mut tier3_win_fallback: Vec<String> = Vec::new();
                    for &cand in LYRICS_CJK_PREFERRED_FONTS {
                        let name_h = HSTRING::from(cand);
                        let mut fam_idx = 0u32;
                        let mut exists = windows::core::BOOL(0);
                        if col.FindFamilyName(&name_h, &mut fam_idx, &mut exists).is_ok()
                            && exists.as_bool()
                        {
                            let is_win_fallback =
                                cand == "Microsoft YaHei UI" || cand == "Yu Gothic UI";
                            if is_win_fallback {
                                tier3_win_fallback.push(cand.to_string());
                            } else {
                                let has_true_medium = col
                                    .GetFontFamily(fam_idx)
                                    .ok()
                                    .and_then(|ff| {
                                        ff.GetFirstMatchingFont(
                                            DWRITE_FONT_WEIGHT(LYRICS_CJK_FONT_WEIGHT as i32),
                                            DWRITE_FONT_STRETCH_NORMAL,
                                            DWRITE_FONT_STYLE_NORMAL,
                                        )
                                        .ok()
                                    })
                                    .map(|f| {
                                        let w = f.GetWeight().0;
                                        (450..=600).contains(&w)
                                    })
                                    .unwrap_or(false);
                                if has_true_medium {
                                    tier1_medium_sc.push(cand.to_string());
                                } else {
                                    tier2_other_sc.push(cand.to_string());
                                }
                            }
                        }
                    }
                    lyrics_cjk_fallback_chain.extend(tier1_medium_sc);
                    lyrics_cjk_fallback_chain.extend(tier2_other_sc);
                    lyrics_cjk_fallback_chain.extend(tier3_win_fallback);
                }

                if !lyrics_cjk_fallback_chain.is_empty() {
                    if let Ok(factory2) = dwrite.cast::<IDWriteFactory2>() {
                        if let Ok(fb_builder) = factory2.CreateFontFallbackBuilder() {
                            let cjk_hstrings: Vec<HSTRING> = lyrics_cjk_fallback_chain
                                .iter()
                                .map(|s| HSTRING::from(s.as_str()))
                                .collect();
                            let cjk_ptrs: Vec<*const u16> =
                                cjk_hstrings.iter().map(|h| h.as_ptr()).collect();
                            let han_ranges = [
                                DWRITE_UNICODE_RANGE { first: 0x2E80, last: 0x303F },
                                DWRITE_UNICODE_RANGE { first: 0x3100, last: 0x312F },
                                DWRITE_UNICODE_RANGE { first: 0x31C0, last: 0x32FF },
                                DWRITE_UNICODE_RANGE { first: 0x3400, last: 0x4DBF },
                                DWRITE_UNICODE_RANGE { first: 0x4E00, last: 0x9FFF },
                                DWRITE_UNICODE_RANGE { first: 0xF900, last: 0xFAFF },
                                DWRITE_UNICODE_RANGE { first: 0xFE30, last: 0xFE4F },
                                DWRITE_UNICODE_RANGE { first: 0xFF00, last: 0xFF64 },
                                DWRITE_UNICODE_RANGE { first: 0x20000, last: 0x323AF },
                            ];
                            let _ = fb_builder.AddMapping(
                                &han_ranges,
                                &cjk_ptrs,
                                None::<&IDWriteFontCollection>,
                                PCWSTR::null(),
                                PCWSTR::null(),
                                1.0,
                            );

                            // Japanese Kana: prefer Pan-CJK / Yu Gothic UI cleanly before YaHei
                            let mut kana_names: Vec<String> = lyrics_cjk_fallback_chain
                                .iter()
                                .filter(|s| s.as_str() != "Microsoft YaHei UI")
                                .cloned()
                                .collect();
                            if lyrics_cjk_fallback_chain
                                .iter()
                                .any(|s| s == "Microsoft YaHei UI")
                            {
                                kana_names.push("Microsoft YaHei UI".to_string());
                            }
                            let kana_hstrings: Vec<HSTRING> =
                                kana_names.iter().map(|s| HSTRING::from(s.as_str())).collect();
                            let kana_ptrs: Vec<*const u16> =
                                kana_hstrings.iter().map(|h| h.as_ptr()).collect();
                            let kana_ranges = [
                                DWRITE_UNICODE_RANGE { first: 0x3040, last: 0x30FF },
                                DWRITE_UNICODE_RANGE { first: 0x31F0, last: 0x31FF },
                                DWRITE_UNICODE_RANGE { first: 0xFF65, last: 0xFF9F },
                            ];
                            let _ = fb_builder.AddMapping(
                                &kana_ranges,
                                &kana_ptrs,
                                None::<&IDWriteFontCollection>,
                                PCWSTR::null(),
                                PCWSTR::null(),
                                1.0,
                            );

                            // Korean Hangul: append Malgun Gothic if present after Pan-CJK fonts
                            let mut kr_names = lyrics_cjk_fallback_chain.clone();
                            kr_names.push("Malgun Gothic".to_string());
                            let kr_hstrings: Vec<HSTRING> =
                                kr_names.iter().map(|s| HSTRING::from(s.as_str())).collect();
                            let kr_ptrs: Vec<*const u16> =
                                kr_hstrings.iter().map(|h| h.as_ptr()).collect();
                            let hangul_ranges = [
                                DWRITE_UNICODE_RANGE { first: 0x1100, last: 0x11FF },
                                DWRITE_UNICODE_RANGE { first: 0x3130, last: 0x318F },
                                DWRITE_UNICODE_RANGE { first: 0xA960, last: 0xA97F },
                                DWRITE_UNICODE_RANGE { first: 0xAC00, last: 0xD7FF },
                            ];
                            let _ = fb_builder.AddMapping(
                                &hangul_ranges,
                                &kr_ptrs,
                                None::<&IDWriteFontCollection>,
                                PCWSTR::null(),
                                PCWSTR::null(),
                                1.0,
                            );

                            if let Some(ref sys_fb) = system_font_fallback {
                                let _ = fb_builder.AddMappings(sys_fb);
                            }
                            lyrics_font_fallback = fb_builder.CreateFontFallback().ok();
                        }
                    }
                }
                if let Ok(factory5) = dwrite.cast::<IDWriteFactory5>() {
                    if let Ok(mem_loader) = factory5.CreateInMemoryFontFileLoader() {
                        if dwrite.RegisterFontFileLoader(&mem_loader).is_ok() {
                            let load_res = (|| -> windows::core::Result<(IDWriteFontCollection, String)> {
                                let font_file = mem_loader.CreateInMemoryFontFileReference(
                                    &dwrite,
                                    INTER_FONT_BYTES.as_ptr() as *const c_void,
                                    INTER_FONT_BYTES.len() as u32,
                                    None::<&windows::core::IUnknown>,
                                )?;
                                // Discover the exact DirectWrite WWS family name directly from an
                                // Inter-only font collection (InterVariable.ttf registers as
                                // "Inter Variable Text" under DirectWrite WWS with all 9 weights!).
                                let mut discovered_names: Vec<String> = Vec::new();
                                if let Ok(probe_builder) = factory5.CreateFontSetBuilder() {
                                    if probe_builder.AddFontFile(&font_file).is_ok() {
                                        if let Ok(inter_set) = probe_builder.CreateFontSet() {
                                            if let Ok(inter_col1) =
                                                factory3.CreateFontCollectionFromFontSet(&inter_set)
                                            {
                                                if let Ok(inter_col) =
                                                    inter_col1.cast::<IDWriteFontCollection>()
                                                {
                                                    let fam_cnt = inter_col.GetFontFamilyCount();
                                                    let en_us = HSTRING::from("en-us");
                                                    for fi in 0..fam_cnt {
                                                        if let Ok(ff) = inter_col.GetFontFamily(fi)
                                                        {
                                                            if let Ok(names) = ff.GetFamilyNames() {
                                                                let mut loc_idx = 0u32;
                                                                let mut found =
                                                                    windows::core::BOOL(0);
                                                                let idx = if names
                                                                    .FindLocaleName(
                                                                        &en_us,
                                                                        &mut loc_idx,
                                                                        &mut found,
                                                                    )
                                                                    .is_ok()
                                                                    && found.as_bool()
                                                                {
                                                                    loc_idx
                                                                } else {
                                                                    0
                                                                };
                                                                if let Ok(len) =
                                                                    names.GetStringLength(idx)
                                                                {
                                                                    if len > 0 {
                                                                        let mut buf = vec![
                                                                            0u16;
                                                                            (len as usize) + 1
                                                                        ];
                                                                        if names
                                                                            .GetString(
                                                                                idx, &mut buf,
                                                                            )
                                                                            .is_ok()
                                                                        {
                                                                            let s = String::from_utf16_lossy(
                                                                                &buf[..(len as usize)],
                                                                            );
                                                                            if !s.is_empty() {
                                                                                discovered_names
                                                                                    .push(s);
                                                                            }
                                                                        }
                                                                    }
                                                                }
                                                            }
                                                        }
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }

                                let builder = factory5.CreateFontSetBuilder()?;
                                builder.AddFontFile(&font_file)?;
                                if let Ok(sys_set) = factory3.GetSystemFontSet() {
                                    let _ = builder.AddFontSet(&sys_set);
                                }
                                let merged_set = builder.CreateFontSet()?;
                                let col1 = factory3.CreateFontCollectionFromFontSet(&merged_set)?;
                                let col: IDWriteFontCollection = col1.cast()?;
                                for cand in discovered_names
                                    .iter()
                                    .map(String::as_str)
                                    .chain([INTER_FONT_FAMILY, "Inter Variable", "Inter"])
                                {
                                    let mut idx = 0u32;
                                    let mut exists = windows::core::BOOL(0);
                                    let name_h = HSTRING::from(cand);
                                    if col.FindFamilyName(&name_h, &mut idx, &mut exists).is_ok()
                                        && exists.as_bool()
                                    {
                                        return Ok((col, cand.to_string()));
                                    }
                                }
                                Err(windows::core::Error::empty())
                            })();
                            match load_res {
                                Ok((col, fam)) => {
                                    custom_font_collection = Some(col);
                                    bundled_inter_family = fam;
                                    bundled_inter_loaded = true;
                                    in_memory_font_loader = Some(mem_loader);
                                }
                                Err(_) => {
                                    let _ = dwrite.UnregisterFontFileLoader(&mem_loader);
                                }
                            }
                        }
                    }
                }
            }

            // Tabular fixed-width numerals (`tnum = 1`) + unslashed zero (`zero = 0`) for timestamps/telemetry
            let mono_typography = dwrite.CreateTypography().ok().inspect(|typo| {
                let _ = typo.AddFontFeature(DWRITE_FONT_FEATURE {
                    nameTag: DWRITE_FONT_FEATURE_TAG_TABULAR_FIGURES,
                    parameter: 1,
                });
                let _ = typo.AddFontFeature(DWRITE_FONT_FEATURE {
                    nameTag: DWRITE_FONT_FEATURE_TAG_SLASHED_ZERO,
                    parameter: 0,
                });
            });

            let _ = crate::viz_support::init_process_com_security();
            let wic: IWICImagingFactory =
                CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)
                    .map_err(|e| format!("WICImagingFactory 失败: {e}"))?;

            let solid_brush = dc
                .CreateSolidColorBrush(&to_d2d_color(Theme::TEXT_PRIMARY), None)
                .map_err(|e| format!("CreateSolidColorBrush 失败: {e}"))?;

            let stroke_props = D2D1_STROKE_STYLE_PROPERTIES {
                startCap: D2D1_CAP_STYLE_ROUND,
                endCap: D2D1_CAP_STYLE_ROUND,
                dashCap: D2D1_CAP_STYLE_ROUND,
                lineJoin: D2D1_LINE_JOIN_ROUND,
                miterLimit: 2.0,
                ..Default::default()
            };
            let round_stroke = ID2D1Factory::CreateStrokeStyle(&d2d_factory, &stroke_props, None)
                .map_err(|e| format!("CreateStrokeStyle 失败: {e}"))?;

            let blur_effect = dc.CreateEffect(&CLSID_D2D1GaussianBlur).ok();
            let glass_crop_effect = dc.CreateEffect(&CLSID_D2D1Crop).ok();
            let glass_vibrancy_effect = dc.CreateEffect(&CLSID_D2D1ColorMatrix).ok();
            let glass_bot_blur_effect = dc.CreateEffect(&CLSID_D2D1GaussianBlur).ok();
            let glass_bot_vibrancy_effect = dc.CreateEffect(&CLSID_D2D1ColorMatrix).ok();
            let init_border_clamp = |eff: &ID2D1Effect| {
                let clamp_mode = (D2D1_BORDER_EDGE_MODE_CLAMP.0 as u32).to_le_bytes();
                let _ = eff.SetValue(
                    D2D1_BORDER_PROP_EDGE_MODE_X.0 as u32,
                    D2D1_PROPERTY_TYPE_ENUM,
                    &clamp_mode,
                );
                let _ = eff.SetValue(
                    D2D1_BORDER_PROP_EDGE_MODE_Y.0 as u32,
                    D2D1_PROPERTY_TYPE_ENUM,
                    &clamp_mode,
                );
            };
            let glass_border_effect = dc
                .CreateEffect(&CLSID_D2D1Border)
                .ok()
                .inspect(init_border_clamp);
            let glass_bot_border_effect = dc
                .CreateEffect(&CLSID_D2D1Border)
                .ok()
                .inspect(init_border_clamp);
            let glass_local_border_effect = dc
                .CreateEffect(&CLSID_D2D1Border)
                .ok()
                .inspect(init_border_clamp);
            let glass_disp_border_effect = dc
                .CreateEffect(&CLSID_D2D1Border)
                .ok()
                .inspect(init_border_clamp);
            let init_affine_linear = |eff: &ID2D1Effect| {
                let interp = (D2D1_2DAFFINETRANSFORM_INTERPOLATION_MODE_LINEAR.0 as u32).to_le_bytes();
                let bmode = (D2D1_BORDER_MODE_HARD.0 as u32).to_le_bytes();
                let _ = eff.SetValue(
                    D2D1_2DAFFINETRANSFORM_PROP_INTERPOLATION_MODE.0 as u32,
                    D2D1_PROPERTY_TYPE_ENUM,
                    &interp,
                );
                let _ = eff.SetValue(
                    D2D1_2DAFFINETRANSFORM_PROP_BORDER_MODE.0 as u32,
                    D2D1_PROPERTY_TYPE_ENUM,
                    &bmode,
                );
            };
            let glass_top_downscale_effect = dc
                .CreateEffect(&CLSID_D2D12DAffineTransform)
                .ok()
                .inspect(init_affine_linear);
            let glass_bot_downscale_effect = dc
                .CreateEffect(&CLSID_D2D12DAffineTransform)
                .ok()
                .inspect(init_affine_linear);
            let glass_local_downscale_effect = dc
                .CreateEffect(&CLSID_D2D12DAffineTransform)
                .ok()
                .inspect(init_affine_linear);
            let glass_bg_scale_effect = dc
                .CreateEffect(&CLSID_D2D12DAffineTransform)
                .ok()
                .inspect(init_affine_linear);
            let glass_bot_bg_scale_effect = dc
                .CreateEffect(&CLSID_D2D12DAffineTransform)
                .ok()
                .inspect(init_affine_linear);
            let glass_local_scale_effect = dc
                .CreateEffect(&CLSID_D2D12DAffineTransform)
                .ok()
                .inspect(init_affine_linear);
            let glass_disp_xform_effect = dc
                .CreateEffect(&CLSID_D2D12DAffineTransform)
                .ok()
                .inspect(init_affine_linear);
            let glass_disp_g_effect = dc.CreateEffect(&CLSID_D2D1DisplacementMap).ok().inspect(|eff| {
                let cx = (D2D1_CHANNEL_SELECTOR_R.0 as u32).to_le_bytes();
                let cy = (D2D1_CHANNEL_SELECTOR_G.0 as u32).to_le_bytes();
                let _ = eff.SetValue(
                    D2D1_DISPLACEMENTMAP_PROP_X_CHANNEL_SELECT.0 as u32,
                    D2D1_PROPERTY_TYPE_ENUM,
                    &cx,
                );
                let _ = eff.SetValue(
                    D2D1_DISPLACEMENTMAP_PROP_Y_CHANNEL_SELECT.0 as u32,
                    D2D1_PROPERTY_TYPE_ENUM,
                    &cy,
                );
            });

            let line_blur_effect = dc.CreateEffect(&CLSID_D2D1GaussianBlur).ok();
            let line_blur_effect_2 = dc.CreateEffect(&CLSID_D2D1GaussianBlur).ok();
            let trans_bg_blur_effect = dc.CreateEffect(&CLSID_D2D1GaussianBlur).ok();
            let trans_fg_blur_effect = dc.CreateEffect(&CLSID_D2D1GaussianBlur).ok();
            let glow_blur_effect = dc.CreateEffect(&CLSID_D2D1GaussianBlur).ok();
            let glow_inner_blur_effect = dc.CreateEffect(&CLSID_D2D1GaussianBlur).ok();
            let glow_outer_alpha_effect = dc.CreateEffect(&CLSID_D2D1ColorMatrix).ok();
            let glow_inner_alpha_effect = dc.CreateEffect(&CLSID_D2D1ColorMatrix).ok();
            let make_glow_slot = || ActiveGlowSlot {
                outer_blur_effect: dc.CreateEffect(&CLSID_D2D1GaussianBlur).ok(),
                inner_blur_effect: dc.CreateEffect(&CLSID_D2D1GaussianBlur).ok(),
                outer_alpha_effect: dc.CreateEffect(&CLSID_D2D1ColorMatrix).ok(),
                inner_alpha_effect: dc.CreateEffect(&CLSID_D2D1ColorMatrix).ok(),
                ..ActiveGlowSlot::default()
            };
            let active_glow_slots = [make_glow_slot(), make_glow_slot()];
            let supports_fp16_effects = dc
                .IsBufferPrecisionSupported(D2D1_BUFFER_PRECISION_16BPC_FLOAT)
                .as_bool();
            let set_fp16_precision = |eff: &ID2D1Effect| {
                if supports_fp16_effects {
                    let prec = (D2D1_BUFFER_PRECISION_16BPC_FLOAT.0 as u32).to_le_bytes();
                    let _ = eff.SetValue(
                        D2D1_PROPERTY_PRECISION.0 as u32,
                        D2D1_PROPERTY_TYPE_ENUM,
                        &prec,
                    );
                }
            };
            let mesh_blur_effect = dc
                .CreateEffect(&CLSID_D2D1GaussianBlur)
                .ok()
                .inspect(set_fp16_precision);
            let mesh_vibrancy_effect = dc
                .CreateEffect(&CLSID_D2D1ColorMatrix)
                .ok()
                .inspect(set_fp16_precision);
            let mesh_upscale_effect = dc
                .CreateEffect(&CLSID_D2D12DAffineTransform)
                .ok()
                .inspect(|eff| {
                    set_fp16_precision(eff);
                    // Linear interpolation cuts per-frame upscale fetches ~16x vs HIGH_QUALITY_CUBIC
                    // while keeping full FP16 precision into 1:1 physical-pixel TPDF dithering.
                    let interp =
                        (D2D1_2DAFFINETRANSFORM_INTERPOLATION_MODE_LINEAR.0 as u32).to_le_bytes();
                    let bmode = (D2D1_BORDER_MODE_HARD.0 as u32).to_le_bytes();
                    let _ = eff.SetValue(
                        D2D1_2DAFFINETRANSFORM_PROP_INTERPOLATION_MODE.0 as u32,
                        D2D1_PROPERTY_TYPE_ENUM,
                        &interp,
                    );
                    let _ = eff.SetValue(
                        D2D1_2DAFFINETRANSFORM_PROP_BORDER_MODE.0 as u32,
                        D2D1_PROPERTY_TYPE_ENUM,
                        &bmode,
                    );
                });
            let mesh_dither_border_effect = dc
                .CreateEffect(&CLSID_D2D1Border)
                .ok()
                .inspect(|eff| {
                    set_fp16_precision(eff);
                    let wrap = (D2D1_BORDER_EDGE_MODE_WRAP.0 as u32).to_le_bytes();
                    let _ = eff.SetValue(
                        D2D1_BORDER_PROP_EDGE_MODE_X.0 as u32,
                        D2D1_PROPERTY_TYPE_ENUM,
                        &wrap,
                    );
                    let _ = eff.SetValue(
                        D2D1_BORDER_PROP_EDGE_MODE_Y.0 as u32,
                        D2D1_PROPERTY_TYPE_ENUM,
                        &wrap,
                    );
                });
            let mesh_dither_composite_effect = dc
                .CreateEffect(&CLSID_D2D1ArithmeticComposite)
                .ok()
                .inspect(|eff| {
                    set_fp16_precision(eff);
                    let cbytes = vec4_bytes([0.0, 1.0, 1.0, 0.0]);
                    let _ = eff.SetValue(
                        D2D1_ARITHMETICCOMPOSITE_PROP_COEFFICIENTS.0 as u32,
                        D2D1_PROPERTY_TYPE_VECTOR4,
                        &cbytes,
                    );
                    let clamp_true = 1i32.to_le_bytes();
                    let _ = eff.SetValue(
                        D2D1_ARITHMETICCOMPOSITE_PROP_CLAMP_OUTPUT.0 as u32,
                        D2D1_PROPERTY_TYPE_BOOL,
                        &clamp_true,
                    );
                });
            let mesh_dither_bmp = if supports_fp16_effects {
                const DITHER_DIM: usize = 128;
                const DITHER_AMP: f32 = 1.25;
                let tile_f32 = generate_triangular_dither_f32_tile(DITHER_DIM, DITHER_AMP);
                let mut tile_f16 = Vec::with_capacity(tile_f32.len() * 4);
                for px in &tile_f32 {
                    tile_f16.push(f32_to_f16_bits(px[0]));
                    tile_f16.push(f32_to_f16_bits(px[1]));
                    tile_f16.push(f32_to_f16_bits(px[2]));
                    tile_f16.push(f32_to_f16_bits(px[3]));
                }
                let props = D2D1_BITMAP_PROPERTIES1 {
                    pixelFormat: D2D1_PIXEL_FORMAT {
                        format: DXGI_FORMAT_R16G16B16A16_FLOAT,
                        alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                    },
                    dpiX: 96.0,
                    dpiY: 96.0,
                    bitmapOptions: D2D1_BITMAP_OPTIONS_NONE,
                    colorContext: std::mem::ManuallyDrop::new(None),
                };
                let sz = D2D_SIZE_U {
                    width: DITHER_DIM as u32,
                    height: DITHER_DIM as u32,
                };
                dc.CreateBitmap(
                    sz,
                    Some(tile_f16.as_ptr() as *const c_void),
                    (DITHER_DIM as u32) * 8,
                    &props,
                )
                .ok()
            } else {
                None
            };

            // Pre-cached iPadOS 26 strictly VERTICAL top-to-bottom specular rim brushes (ZERO per-frame COM alloc!)
            let vrim_stops = [
                D2D1_GRADIENT_STOP {
                    position: 0.00,
                    color: to_d2d_color(Color::rgba(255, 255, 255, 0.46)),
                },
                D2D1_GRADIENT_STOP {
                    position: 0.16,
                    color: to_d2d_color(Color::rgba(255, 255, 255, 0.12)),
                },
                D2D1_GRADIENT_STOP {
                    position: 0.50,
                    color: to_d2d_color(Color::rgba(255, 255, 255, 0.03)),
                },
                D2D1_GRADIENT_STOP {
                    position: 0.84,
                    color: to_d2d_color(Color::rgba(255, 255, 255, 0.12)),
                },
                D2D1_GRADIENT_STOP {
                    position: 1.00,
                    color: to_d2d_color(Color::rgba(255, 255, 255, 0.38)),
                },
            ];
            let glass_vrim_brush = ID2D1RenderTarget::CreateGradientStopCollection(
                &dc,
                &vrim_stops,
                D2D1_GAMMA_2_2,
                D2D1_EXTEND_MODE_CLAMP,
            )
            .ok()
            .and_then(|coll| {
                let props = D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
                    startPoint: pt2(0.0, 0.0),
                    endPoint: pt2(0.0, 64.0),
                };
                dc.CreateLinearGradientBrush(&props, None, &coll).ok()
            });

            let vrim_hover_stops = [
                D2D1_GRADIENT_STOP {
                    position: 0.00,
                    color: to_d2d_color(Color::rgba(255, 255, 255, 0.58)),
                },
                D2D1_GRADIENT_STOP {
                    position: 0.18,
                    color: to_d2d_color(Color::rgba(255, 255, 255, 0.20)),
                },
                D2D1_GRADIENT_STOP {
                    position: 0.50,
                    color: to_d2d_color(Color::rgba(255, 255, 255, 0.09)),
                },
                D2D1_GRADIENT_STOP {
                    position: 0.82,
                    color: to_d2d_color(Color::rgba(255, 255, 255, 0.20)),
                },
                D2D1_GRADIENT_STOP {
                    position: 1.00,
                    color: to_d2d_color(Color::rgba(255, 255, 255, 0.46)),
                },
            ];
            let glass_vrim_hover_brush = ID2D1RenderTarget::CreateGradientStopCollection(
                &dc,
                &vrim_hover_stops,
                D2D1_GAMMA_2_2,
                D2D1_EXTEND_MODE_CLAMP,
            )
            .ok()
            .and_then(|coll| {
                let props = D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
                    startPoint: pt2(0.0, 0.0),
                    endPoint: pt2(0.0, 64.0),
                };
                dc.CreateLinearGradientBrush(&props, None, &coll).ok()
            });

            let inner_gleam_stops = [
                D2D1_GRADIENT_STOP {
                    position: 0.00,
                    color: to_d2d_color(Color::rgba(255, 255, 255, 0.22)),
                },
                D2D1_GRADIENT_STOP {
                    position: 0.15,
                    color: to_d2d_color(Color::rgba(255, 255, 255, 0.0)),
                },
                D2D1_GRADIENT_STOP {
                    position: 0.85,
                    color: to_d2d_color(Color::rgba(255, 255, 255, 0.0)),
                },
                D2D1_GRADIENT_STOP {
                    position: 1.00,
                    color: to_d2d_color(Color::rgba(244, 249, 255, 0.14)),
                },
            ];
            let glass_inner_gleam_brush = ID2D1RenderTarget::CreateGradientStopCollection(
                &dc,
                &inner_gleam_stops,
                D2D1_GAMMA_2_2,
                D2D1_EXTEND_MODE_CLAMP,
            )
            .ok()
            .and_then(|coll| {
                let props = D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
                    startPoint: pt2(0.0, 0.0),
                    endPoint: pt2(0.0, 64.0),
                };
                dc.CreateLinearGradientBrush(&props, None, &coll).ok()
            });

            // Pre-cached directional hover border gradient highlight brushes (FrostedGlass & Solid).
            // Mutated in-place via SetStartPoint/SetEndPoint/SetOpacity -> 0 per-frame COM allocs!
            let hover_border_dark_stops = [
                D2D1_GRADIENT_STOP {
                    position: 0.00,
                    color: to_d2d_color(Color::rgba(255, 255, 255, 0.92)),
                },
                D2D1_GRADIENT_STOP {
                    position: 0.28,
                    color: to_d2d_color(Color::rgba(232, 240, 255, 0.50)),
                },
                D2D1_GRADIENT_STOP {
                    position: 0.62,
                    color: to_d2d_color(Color::rgba(255, 255, 255, 0.14)),
                },
                D2D1_GRADIENT_STOP {
                    position: 1.00,
                    color: to_d2d_color(Color::rgba(255, 255, 255, 0.00)),
                },
            ];
            let hover_border_grad_dark = ID2D1RenderTarget::CreateGradientStopCollection(
                &dc,
                &hover_border_dark_stops,
                D2D1_GAMMA_2_2,
                D2D1_EXTEND_MODE_CLAMP,
            )
            .ok()
            .and_then(|coll| {
                let props = D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
                    startPoint: pt2(0.0, 0.0),
                    endPoint: pt2(64.0, 64.0),
                };
                dc.CreateLinearGradientBrush(&props, None, &coll).ok()
            });

            let hover_border_light_stops = [
                D2D1_GRADIENT_STOP {
                    position: 0.00,
                    color: to_d2d_color(Color::rgba(36, 99, 214, 0.68)),
                },
                D2D1_GRADIENT_STOP {
                    position: 0.30,
                    color: to_d2d_color(Color::rgba(59, 130, 246, 0.36)),
                },
                D2D1_GRADIENT_STOP {
                    position: 0.64,
                    color: to_d2d_color(Color::rgba(15, 23, 42, 0.12)),
                },
                D2D1_GRADIENT_STOP {
                    position: 1.00,
                    color: to_d2d_color(Color::rgba(15, 23, 42, 0.00)),
                },
            ];
            let hover_border_grad_light = ID2D1RenderTarget::CreateGradientStopCollection(
                &dc,
                &hover_border_light_stops,
                D2D1_GAMMA_2_2,
                D2D1_EXTEND_MODE_CLAMP,
            )
            .ok()
            .and_then(|coll| {
                let props = D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
                    startPoint: pt2(0.0, 0.0),
                    endPoint: pt2(64.0, 64.0),
                };
                dc.CreateLinearGradientBrush(&props, None, &coll).ok()
            });

            let feather_stops = [
                D2D1_GRADIENT_STOP {
                    position: 0.00,
                    color: D2D1_COLOR_F { r: 1.0, g: 1.0, b: 1.0, a: 1.00 },
                },
                D2D1_GRADIENT_STOP {
                    position: 0.25,
                    color: D2D1_COLOR_F { r: 1.0, g: 1.0, b: 1.0, a: 0.82 },
                },
                D2D1_GRADIENT_STOP {
                    position: 0.50,
                    color: D2D1_COLOR_F { r: 1.0, g: 1.0, b: 1.0, a: 0.46 },
                },
                D2D1_GRADIENT_STOP {
                    position: 0.75,
                    color: D2D1_COLOR_F { r: 1.0, g: 1.0, b: 1.0, a: 0.14 },
                },
                D2D1_GRADIENT_STOP {
                    position: 1.00,
                    color: D2D1_COLOR_F { r: 1.0, g: 1.0, b: 1.0, a: 0.00 },
                },
            ];
            let feather_props = D2D1_RADIAL_GRADIENT_BRUSH_PROPERTIES {
                center: pt2(0.0, 0.0),
                gradientOriginOffset: pt2(0.0, 0.0),
                radiusX: 1.0,
                radiusY: 1.0,
            };
            let mesh_feather_brush_legacy = ID2D1RenderTarget::CreateGradientStopCollection(
                &dc,
                &feather_stops,
                D2D1_GAMMA_2_2,
                D2D1_EXTEND_MODE_CLAMP,
            )
            .ok()
            .and_then(|coll| dc.CreateRadialGradientBrush(&feather_props, None, &coll).ok());
            let mesh_feather_brush = if supports_fp16_effects {
                ID2D1DeviceContext::CreateGradientStopCollection(
                    &dc,
                    &feather_stops,
                    D2D1_COLOR_SPACE_SRGB,
                    D2D1_COLOR_SPACE_SRGB,
                    D2D1_BUFFER_PRECISION_16BPC_FLOAT,
                    D2D1_EXTEND_MODE_CLAMP,
                    D2D1_COLOR_INTERPOLATION_MODE_PREMULTIPLIED,
                )
                .ok()
                .and_then(|coll| dc.CreateRadialGradientBrush(&feather_props, None, &coll).ok())
            } else {
                None
            }
            .or_else(|| mesh_feather_brush_legacy.clone());

            let cherenkov_stops = [
                D2D1_GRADIENT_STOP {
                    position: 0.0,
                    color: to_d2d_color(Color::rgba(60, 225, 255, 1.0)),
                },
                D2D1_GRADIENT_STOP {
                    position: 1.0,
                    color: to_d2d_color(Color::rgba(0, 110, 255, 0.0)),
                },
            ];
            let cherenkov_brush = ID2D1RenderTarget::CreateGradientStopCollection(
                &dc,
                &cherenkov_stops,
                D2D1_GAMMA_2_2,
                D2D1_EXTEND_MODE_CLAMP,
            )
            .ok()
            .and_then(|coll| {
                let props = D2D1_RADIAL_GRADIENT_BRUSH_PROPERTIES {
                    center: pt2(0.0, 0.0),
                    gradientOriginOffset: pt2(0.0, 0.0),
                    radiusX: 1.0,
                    radiusY: 1.0,
                };
                dc.CreateRadialGradientBrush(&props, None, &coll).ok()
            });

            let caustic_stops = [
                D2D1_GRADIENT_STOP {
                    position: 0.0,
                    color: to_d2d_color(Color::rgba(255, 255, 255, 1.0)),
                },
                D2D1_GRADIENT_STOP {
                    position: 0.48,
                    color: to_d2d_color(Color::rgba(240, 247, 255, 0.30)),
                },
                D2D1_GRADIENT_STOP {
                    position: 1.0,
                    color: to_d2d_color(Color::rgba(255, 255, 255, 0.0)),
                },
            ];
            let glass_caustic_brush = ID2D1RenderTarget::CreateGradientStopCollection(
                &dc,
                &caustic_stops,
                D2D1_GAMMA_2_2,
                D2D1_EXTEND_MODE_CLAMP,
            )
            .ok()
            .and_then(|coll| {
                let props = D2D1_RADIAL_GRADIENT_BRUSH_PROPERTIES {
                    center: pt2(0.0, 0.0),
                    gradientOriginOffset: pt2(0.0, 0.0),
                    radiusX: 1.0,
                    radiusY: 1.0,
                };
                dc.CreateRadialGradientBrush(&props, None, &coll).ok()
            });

            let rim_stops = [
                D2D1_GRADIENT_STOP {
                    position: 0.0,
                    color: to_d2d_color(Color::rgba(255, 255, 255, 0.30)),
                },
                D2D1_GRADIENT_STOP {
                    position: 0.48,
                    color: to_d2d_color(Color::rgba(255, 255, 255, 0.09)),
                },
                D2D1_GRADIENT_STOP {
                    position: 1.0,
                    color: to_d2d_color(Color::rgba(255, 255, 255, 0.20)),
                },
            ];
            let window_rim_brush = ID2D1RenderTarget::CreateGradientStopCollection(
                &dc,
                &rim_stops,
                D2D1_GAMMA_2_2,
                D2D1_EXTEND_MODE_CLAMP,
            )
            .ok()
            .and_then(|coll| {
                let props = D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
                    startPoint: pt2(0.0, 0.0),
                    endPoint: pt2(1200.0, 800.0),
                };
                dc.CreateLinearGradientBrush(&props, None, &coll).ok()
            });

            // Cached GPU effects + horizontal opacity ramp for frosted sidebar right-content reflection
            let sidebar_reflect_crop_effect = dc.CreateEffect(&CLSID_D2D1Crop).ok();
            let sidebar_reflect_down_effect = dc
                .CreateEffect(&CLSID_D2D12DAffineTransform)
                .ok()
                .inspect(set_fp16_precision);
            if let Some(ref e) = sidebar_reflect_down_effect {
                let interp = (D2D1_2DAFFINETRANSFORM_INTERPOLATION_MODE_LINEAR.0 as u32).to_le_bytes();
                let bmode = (D2D1_BORDER_MODE_HARD.0 as u32).to_le_bytes();
                let _ = e.SetValue(
                    D2D1_2DAFFINETRANSFORM_PROP_INTERPOLATION_MODE.0 as u32,
                    D2D1_PROPERTY_TYPE_ENUM,
                    &interp,
                );
                let _ = e.SetValue(
                    D2D1_2DAFFINETRANSFORM_PROP_BORDER_MODE.0 as u32,
                    D2D1_PROPERTY_TYPE_ENUM,
                    &bmode,
                );
            }
            let sidebar_reflect_blur_effect = dc
                .CreateEffect(&CLSID_D2D1GaussianBlur)
                .ok()
                .inspect(set_fp16_precision);
            let sidebar_reflect_vibrancy_effect = dc
                .CreateEffect(&CLSID_D2D1ColorMatrix)
                .ok()
                .inspect(set_fp16_precision);
            let sidebar_reflect_stops = [
                D2D1_GRADIENT_STOP {
                    position: 0.00,
                    color: D2D1_COLOR_F { r: 1.0, g: 1.0, b: 1.0, a: 0.00 },
                },
                D2D1_GRADIENT_STOP {
                    position: 0.28,
                    color: D2D1_COLOR_F { r: 1.0, g: 1.0, b: 1.0, a: 0.03 },
                },
                D2D1_GRADIENT_STOP {
                    position: 0.54,
                    color: D2D1_COLOR_F { r: 1.0, g: 1.0, b: 1.0, a: 0.18 },
                },
                D2D1_GRADIENT_STOP {
                    position: 0.78,
                    color: D2D1_COLOR_F { r: 1.0, g: 1.0, b: 1.0, a: 0.56 },
                },
                D2D1_GRADIENT_STOP {
                    position: 0.92,
                    color: D2D1_COLOR_F { r: 1.0, g: 1.0, b: 1.0, a: 0.88 },
                },
                D2D1_GRADIENT_STOP {
                    position: 1.00,
                    color: D2D1_COLOR_F { r: 1.0, g: 1.0, b: 1.0, a: 1.00 },
                },
            ];
            let sidebar_reflect_mask_brush = ID2D1RenderTarget::CreateGradientStopCollection(
                &dc,
                &sidebar_reflect_stops,
                D2D1_GAMMA_2_2,
                D2D1_EXTEND_MODE_CLAMP,
            )
            .ok()
            .and_then(|coll| {
                let props = D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
                    startPoint: pt2(0.0, 0.0),
                    endPoint: pt2(264.0, 0.0),
                };
                dc.CreateLinearGradientBrush(&props, None, &coll).ok()
            });

            let liquid_glass_gpu = LiquidGlassGpu::new(&d3d_device, &dc).ok();

            let mut renderer = Self {
                d2d_factory,
                d3d_device,
                d3d_video_support,
                mf_dxgi_device_manager,
                mf_dxgi_reset_token,
                dxgi_device,
                dxgi_adapter3,
                d2d_device,
                gpu_staging_dirty: false,
                dc,
                swap_chain,
                dcomp_device,
                dcomp_target,
                dcomp_visual,
                dcomp_scale_xform: None,
                dcomp_translate_xform: None,
                dcomp_transform_group: None,
                dcomp_effect_group: None,
                dcomp_window_fx_attached: false,
                dcomp_window_opacity_attached: false,
                premultiplied_swapchain,
                needs_dcomp_commit: false,
                swap_buffer_count,
                target_bitmap: None,
                dwrite,
                custom_font_collection,
                system_font_fallback,
                lyrics_font_fallback,
                lyrics_cjk_fallback_chain,
                mono_typography,
                bundled_inter_family,
                bundled_inter_loaded,
                in_memory_font_loader,
                lyrics_text_params,
                lyrics_subpixel_mode: false,
                wic,
                solid_brush,
                round_stroke,
                blur_effect,
                glass_crop_effect,
                glass_vibrancy_effect,
                glass_top_downscale_effect,
                glass_bot_downscale_effect,
                glass_local_downscale_effect,
                glass_bot_blur_effect,
                glass_bot_vibrancy_effect,
                glass_border_effect,
                glass_bot_bg_scale_effect,
                glass_bot_border_effect,
                glass_local_scale_effect,
                glass_local_border_effect,
                glass_bg_scale_effect,
                glass_disp_xform_effect,
                glass_disp_border_effect,
                glass_disp_g_effect,
                line_blur_effect,
                line_blur_effect_2,
                line_blur_slot_cursor: Cell::new(0),
                dc_flush_seq: Cell::new(1),
                trans_bg_blur_effect,
                trans_fg_blur_effect,
                glow_blur_effect,
                glow_inner_blur_effect,
                glow_outer_alpha_effect,
                glow_inner_alpha_effect,
                mesh_blur_effect,
                mesh_vibrancy_effect,
                mesh_upscale_effect,
                mesh_dither_border_effect,
                mesh_dither_composite_effect,
                mesh_dither_bmp,
                mesh_dither_bound: Cell::new(false),
                supports_fp16_effects,
                lyrics_aurora_pipeline: LyricsAuroraPipeline::HighPrecision,
                visual_render_tier: VisualRenderTier::default(),
                aurora_opt: aurora_and_media::AuroraOptState::default(),
                mesh_feather_brush,
                mesh_feather_brush_legacy,
                cherenkov_brush,
                glass_caustic_brush,
                glass_image_brush: None,
                window_rim_brush,
                glass_vrim_brush,
                glass_vrim_hover_brush,
                glass_inner_gleam_brush,
                hover_border_grad_dark,
                hover_border_grad_light,
                linear_grad_cache: std::cell::RefCell::new(IndexLru::with_capacity(
                    LINEAR_GRAD_CACHE_CAP,
                )),
                radial_glow_cache: std::cell::RefCell::new(IndexLru::with_capacity(
                    RADIAL_GLOW_CACHE_CAP,
                )),
                squircle_geom_cache: std::cell::RefCell::new(IndexLru::with_capacity(
                    squircle::SQUIRCLE_GEOM_CACHE_CAP,
                )),
                asymmetric_squircle_geom_cache: std::cell::RefCell::new(IndexLru::with_capacity(
                    squircle::ASYMMETRIC_SQUIRCLE_GEOM_CACHE_CAP,
                )),
                squircle_geom_builds: Cell::new(0),
                icon_geom_cache: std::cell::RefCell::new(HashMap::with_capacity(24)),
                corner_cutout_key: (0, 0, 0),
                corner_cutout_geom: None,
                glass_capture_bmp: None,
                glass_cap_w: 0,
                glass_cap_h: 0,
                glass_local_half_blurred: None,
                glass_local_half_w: 0,
                glass_local_half_h: 0,
                glass_local_fallback_pending_flush: Cell::new(false),
                glass_frame_snapshot: None,
                glass_snap_w: 0,
                glass_snap_h: 0,
                glass_blurred_snapshot: None,
                glass_half_w: 0,
                glass_half_h: 0,
                glass_top_snap: None,
                glass_top_snap_w: 0,
                glass_top_snap_h: 0,
                glass_top_blurred: None,
                glass_top_half_w: 0,
                glass_top_half_h: 0,
                glass_bot_snap: None,
                glass_bot_snap_w: 0,
                glass_bot_snap_h: 0,
                glass_bot_blurred: None,
                glass_bot_half_w: 0,
                glass_bot_half_h: 0,
                glass_strip_top_px: 0,
                glass_strip_bot_px: 0,
                glass_copy_top_px: 0,
                glass_copy_bot_px: 0,
                glass_snapshot_active: false,
                glass_snapshot_strip_mode: false,
                glass_snapshot_write_gen: 0,
                glass_batch_bounded_bg: None,
                glass_batch_bg_key: None,
                glass_batch_bounded_top: None,
                glass_batch_top_key: None,
                glass_batch_bounded_bot: None,
                glass_batch_bot_key: None,
                glass_effect_pool: Vec::with_capacity(GLASS_EFFECT_POOL_SIZE),
                glass_effect_cursor: 0,
                glass_effect_overflow_used: false,
                glass_top_solid_bg: None,
                glass_top_x_spans_px: [(0, 0); 2],
                glass_top_x_span_count: 0,
                glass_bot_x_span_px: None,
                glass_cache_valid_top: false,
                glass_cache_valid_bot: false,
                glass_cache_w_px: 0,
                glass_cache_h_px: 0,
                glass_cache_dpi_q: 0,
                glass_cache_lyrics_sheet: false,
                glass_cache_surface_style: UiSurfaceStyle::default(),
                glass_cache_frosted_res_q: (DEFAULT_FROSTED_GLASS_RESOLUTION * 100.0).round() as u32,
                glass_cache_top_px: 0,
                glass_cache_bot_px: 0,
                glass_cache_top_x_spans_px: [(0, 0); 2],
                glass_cache_top_x_span_count: 0,
                glass_cache_bot_x_span_px: None,
                frame_stats: std::cell::Cell::new(RenderFrameStats::default()),
                total_d2d_end_draw_errors: std::cell::Cell::new(0),
                glass_refraction_blend: 1.0,
                lyrics_latin_letter_spacing: LyricsLatinLetterSpacing::Compact,
                lyrics_font_style: LyricsFontStyle::default(),
                lyrics_custom_font_attempted_path: String::new(),
                lyrics_latin_custom_font_attempted_path: String::new(),
                language_fonts: LanguageFontSet::default(),
                lyrics_font_rev: 0,
                lyrics_custom_font_rev: 0,
                lyrics_custom_font_collection: None,
                lyrics_custom_font_has_cjk: false,
                lyrics_gdi_private_font_path: None,
                lyrics_latin_gdi_private_font_path: None,
                glass_disp_maps: IndexLru::with_capacity(32),
                liquid_glass_gpu,
                glass_gpu_snapshot_ready: false,
                glass_gpu_top_w: 0,
                glass_gpu_top_h: 0,
                glass_gpu_bot_w: 0,
                glass_gpu_bot_h: 0,
                glass_tuning: LiquidGlassTuning::default(),
                glass_shadow_scale: 1.0,
                surface_style: UiSurfaceStyle::default(),
                frosted_glass_opacity: DEFAULT_FROSTED_GLASS_OPACITY,
                frosted_glass_resolution: DEFAULT_FROSTED_GLASS_RESOLUTION,
                frosted_glass_border_light: false,
                light_mode: false,
                #[cfg(feature = "full-app")]
                custom_bg_engine: CustomBgEngine::default(),
                glass_anim_states: std::cell::RefCell::new(HashMap::new()),
                last_glass_surface_rects: std::cell::RefCell::new(Vec::with_capacity(24)),
                frame_counter: 0,
                lyrics_bmp_track: String::new(),
                lyrics_bmp_cache: IndexLru::with_capacity(44),
                active_glow_slots,
                row_fx_slots: Vec::with_capacity(24),
                lyrics_mesh_bmp: None,
                lyrics_mesh_out_bmp: None,
                mesh_last_bake_at: None,
                mesh_last_fallback_bake_at: None,
                mesh_last_art_stem: String::new(),
                mesh_last_free_blur: false,
                mesh_last_pipeline: LyricsAuroraPipeline::HighPrecision,
                mesh_aurora_bake_seq: 0,
                fade_mask_key: None,
                fade_mask_brush: None,
                marquee_mask_key: None,
                marquee_mask_brush: None,
                marquee_shadow_brush: None,
                sidebar_reflect_crop_effect,
                sidebar_reflect_down_effect,
                sidebar_reflect_blur_effect,
                sidebar_reflect_vibrancy_effect,
                sidebar_reflect_mask_brush,
                sidebar_reflect_cap_bmp: None,
                sidebar_reflect_cap_w: 0,
                sidebar_reflect_cap_h: 0,
                sidebar_reflect_cap_premul: premultiplied_swapchain,
                sidebar_reflect_down_bmp: None,
                sidebar_reflect_down_w: 0,
                sidebar_reflect_down_h: 0,
                sidebar_reflect_baked_bmp: None,
                sidebar_reflect_baked_w: 0,
                sidebar_reflect_baked_h: 0,
                sidebar_reflect_baked_alloc_gen: 0,
                sidebar_reflect_baked_gen: 0,
                sidebar_reflect_baked_key: None,
                motion_textures: HashMap::new(),
                motion_lru_clock: 0,
                waterfall_bmp: None,
                waterfall_pixels: Vec::new(),
                waterfall_col_buf: Vec::new(),
                waterfall_w: 0,
                waterfall_h: 0,
                waterfall_head_col: 0,
                waterfall_scroll_acc: 0.0,
                waterfall_display_max_hz: 24_000.0,
                viz_surfaces: Vec::new(),
                d3d_feature_level,
                d3d_is_warp,
                viz_shaders_gpu: None,
                viz_shaders_gpu_failed: false,
                viz_shaders_profile: initial_shader_profile,
                audiolink_gpu: None,
                audiolink_gpu_failed: false,
                audiolink_shader_profile: initial_shader_profile,
                audiolink_curved_stage_unavailable: false,
                font_cache: HashMap::new(),
                ellipsis_cache: HashMap::new(),
                text_layout_cache: IndexLru::with_capacity(1024),
                marquee_layout_cache: IndexLru::with_capacity(32),
                text_width_cache: IndexLru::with_capacity(512),
                thumb_cache: HashMap::new(),
                hero_cache: HashMap::new(),
                art_lru_clock: Cell::new(0),
                art_upload_gen: 0,
                seen_art_stems: std::collections::HashSet::new(),
                last_art_fade_at: None,
                width_px: w,
                height_px: h,
                dpi_scale: dpi_scale.max(1.0),
                offscreen_base_scale: 1.0,
                lyrics_blur_downsample: false,
                lyrics_blur_downsample_explicit_off: false,
                aggressive_memory_release: false,
                lyrics_trans_bg_96: None,
                lyrics_trans_fg_bmp: None,
                lyrics_trans_half_bg: None,
                lyrics_trans_half_fg: None,
                lyrics_trans_w: 0,
                lyrics_trans_h: 0,
                lyrics_trans_half_w: 0,
                lyrics_trans_half_h: 0,
                in_lyrics_transition_sheet: false,
                pending_capture_path: None,
                backbuffer_rotated_after_present: std::cell::Cell::new(false),
                dirty_state: std::cell::RefCell::new(DirtyPresentationState::new()),
            };
            renderer.recreate_backbuffer_target()?;
            Ok(renderer)
        }
    }

    pub fn mf_dxgi_device_manager(&self) -> Option<IMFDXGIDeviceManager> {
        self.mf_dxgi_device_manager.clone()
    }

    pub fn d3d_device(&self) -> Option<ID3D11Device> {
        Some(self.d3d_device.clone())
    }

    pub fn d2d_dc(&self) -> &ID2D1DeviceContext {
        &self.dc
    }

    pub fn has_d3d_video_support(&self) -> bool {
        self.d3d_video_support
    }

    pub fn mf_dxgi_reset_token(&self) -> u32 {
        self.mf_dxgi_reset_token
    }

    pub fn motion_texture_cache_len(&self) -> usize {
        self.motion_textures.len()
    }

    pub fn full_invalidation_frames_remaining(&self) -> u8 {
        self.dirty_state.borrow().full_invalidation_frames
    }

    pub fn last_redraw_rects_px(&self) -> Vec<DirtyRectPx> {
        self.dirty_state.borrow().last_redraw_rects_px.clone()
    }

    #[inline]
    pub(in crate::d2d_renderer) fn bump_stat(&self, f: impl FnOnce(&mut RenderFrameStats)) {
        let mut st = self.frame_stats.get();
        f(&mut st);
        self.frame_stats.set(st);
    }

    #[inline]
    pub(in crate::d2d_renderer) fn reset_per_frame_glass_stats(&self) {
        let mut st = self.frame_stats.get();
        st.glass_push_layers = 0;
        st.glass_effect_rebinds = 0;
        st.glass_shadow_geom_allocs = 0;
        st.glass_snapshot_flushes = 0;
        st.glass_snapshot_blurs = 0;
        st.glass_solid_fastpath_draws = 0;
        st.glass_snapshot_cache_hits = 0;
        st.sidebar_reflect_captures = 0;
        st.sidebar_reflect_cache_hits = 0;
        self.frame_stats.set(st);
    }

    pub(in crate::d2d_renderer) fn invalidate_dirty_history_full(&self) {
        self.dirty_state.borrow_mut().invalidate_full();
    }

    pub(in crate::d2d_renderer) fn suspend_dirty_clip(&self) {
        let mut ds = self.dirty_state.borrow_mut();
        if ds.active_dirty_clip_pushed {
            unsafe {
                self.dc.PopAxisAlignedClip();
            }
            ds.active_dirty_clip_pushed = false;
        }
    }

    pub(in crate::d2d_renderer) fn resume_dirty_clip(&self) {
        // Restore dirty clip ONLY when returning to the main window backbuffer (never onto an
        // offscreen lyrics transition sheet or when no backbuffer target is bound).
        if self.in_lyrics_transition_sheet || self.target_bitmap.is_none() {
            return;
        }
        let mut ds = self.dirty_state.borrow_mut();
        if !ds.active_dirty_clip_pushed {
            if let Some(clip_px) = ds.active_dirty_clip_px {
                unsafe {
                    let mut saved_xf = Matrix3x2::identity();
                    self.dc.GetTransform(&mut saved_xf);
                    let main_dpi = 96.0 * self.dpi_scale.max(1.0);
                    self.dc.SetDpi(96.0, 96.0);
                    self.dc.SetTransform(&Matrix3x2::identity());
                    let rc = D2D_RECT_F {
                        left: clip_px.left as f32,
                        top: clip_px.top as f32,
                        right: clip_px.right as f32,
                        bottom: clip_px.bottom as f32,
                    };
                    self.dc
                        .PushAxisAlignedClip(&rc, D2D1_ANTIALIAS_MODE_ALIASED);
                    self.dc.SetDpi(main_dpi, main_dpi);
                    self.dc.SetTransform(&saved_xf);
                }
                ds.active_dirty_clip_pushed = true;
            }
        }
    }

    pub fn frame_stats(&self) -> RenderFrameStats {
        self.frame_stats.get()
    }

    /// Lifetime cumulative `ID2D1DeviceContext::EndDraw` error count across this renderer instance
    /// (never cleared by per-frame stat resets).
    pub fn total_d2d_end_draw_errors(&self) -> u64 {
        self.total_d2d_end_draw_errors.get()
    }

    pub fn reset_frame_stats(&mut self) {
        self.frame_stats.set(RenderFrameStats::default());
    }

    pub fn lyrics_aurora_bake_seq(&self) -> u64 {
        self.mesh_aurora_bake_seq
    }

    #[inline]
    pub fn supports_fp16_effects(&self) -> bool {
        self.supports_fp16_effects
    }

    #[inline]
    pub fn lyrics_aurora_pipeline(&self) -> LyricsAuroraPipeline {
        self.lyrics_aurora_pipeline
    }

    #[inline]
    pub(in crate::d2d_renderer) fn use_fp16_aurora(&self) -> bool {
        self.supports_fp16_effects
            && self.lyrics_aurora_pipeline == LyricsAuroraPipeline::HighPrecision
    }

    /// Live zero-restart switch between the high-precision FP16 + TPDF dither aurora pipeline
    /// and the lightweight legacy 320x320 BGRA8 pipeline (zero per-frame effect chain).
    pub fn set_lyrics_aurora_pipeline(&mut self, mode: LyricsAuroraPipeline) {
        if self.lyrics_aurora_pipeline == mode {
            return;
        }
        self.lyrics_aurora_pipeline = mode;
        let use_fp16 = self.use_fp16_aurora();
        let prec = if use_fp16 {
            (D2D1_BUFFER_PRECISION_16BPC_FLOAT.0 as u32).to_le_bytes()
        } else {
            (D2D1_BUFFER_PRECISION_8BPC_UNORM.0 as u32).to_le_bytes()
        };
        unsafe {
            for eff in [
                &self.mesh_blur_effect,
                &self.mesh_vibrancy_effect,
                &self.mesh_upscale_effect,
                &self.mesh_dither_border_effect,
                &self.mesh_dither_composite_effect,
            ] {
                if let Some(ref e) = eff {
                    e.SetInput(0, None::<&ID2D1Image>, true);
                }
            }
            if let Some(ref comp) = self.mesh_dither_composite_effect {
                comp.SetInput(1, None::<&ID2D1Image>, true);
            }
            for eff in [&self.mesh_blur_effect, &self.mesh_vibrancy_effect] {
                if let Some(ref e) = eff {
                    let _ = e.SetValue(
                        D2D1_PROPERTY_PRECISION.0 as u32,
                        D2D1_PROPERTY_TYPE_ENUM,
                        &prec,
                    );
                }
            }
        }
        self.mesh_dither_bound.set(false);
        self.lyrics_mesh_bmp = None;
        self.lyrics_mesh_out_bmp = None;
        self.aurora_opt.reset();
        self.mesh_last_bake_at = None;
        self.mesh_last_fallback_bake_at = None;
        self.mesh_last_art_stem.clear();
        self.radial_glow_cache.borrow_mut().clear();
        self.gpu_staging_dirty = true;
    }

    /// Switches the active 3-way UI surface style (`LiquidGlass` / `FrostedGlass` / `Solid`).
    #[inline]
    pub fn set_surface_style(&mut self, style: UiSurfaceStyle) {
        if self.surface_style != style {
            self.surface_style = style;
            self.invalidate_glass_snapshot_cache();
            self.sidebar_reflect_baked_key = None;
        }
    }

    #[inline]
    pub fn surface_style(&self) -> UiSurfaceStyle {
        self.surface_style
    }

    /// Sets user-adjustable frosted glass fill opacity (`0.15..=0.95`, default `0.62`).
    #[inline]
    pub fn set_frosted_glass_opacity(&mut self, opacity: f32) {
        let clamped = if opacity.is_finite() {
            opacity.clamp(MIN_FROSTED_GLASS_OPACITY, MAX_FROSTED_GLASS_OPACITY)
        } else {
            DEFAULT_FROSTED_GLASS_OPACITY
        };
        if (self.frosted_glass_opacity - clamped).abs() > 1e-4 {
            self.frosted_glass_opacity = clamped;
        }
    }

    #[inline]
    pub fn frosted_glass_opacity(&self) -> f32 {
        self.frosted_glass_opacity
    }

    /// Sets user-adjustable frosted glass backdrop resolution scale (`0.25..=1.00`, default `0.50`).
    /// Invalidates cached frosted backdrop strips and sidebar reflection buffers when changed.
    #[inline]
    pub fn set_frosted_glass_resolution(&mut self, resolution: f32) {
        let clamped = if resolution.is_finite() {
            resolution.clamp(MIN_FROSTED_GLASS_RESOLUTION, MAX_FROSTED_GLASS_RESOLUTION)
        } else {
            DEFAULT_FROSTED_GLASS_RESOLUTION
        };
        if (self.frosted_glass_resolution - clamped).abs() > 1e-4 {
            self.frosted_glass_resolution = clamped;
            if let Some(ref mut gpu) = self.liquid_glass_gpu {
                gpu.set_frosted_glass_resolution(clamped);
            }
            self.invalidate_glass_snapshot_cache();
            self.sidebar_reflect_baked_key = None;
        }
    }

    #[inline]
    pub fn frosted_glass_resolution(&self) -> f32 {
        self.frosted_glass_resolution
    }

    /// Selects single-layer `FrostedGlass` perimeter border tone (`false` = black/dark slate,
    /// `true` = luminous light/white) for the active light/dark appearance without invalidating
    /// cached frosted backdrop blur strips.
    #[inline]
    pub fn set_frosted_glass_border_light(&mut self, light: bool) {
        if self.frosted_glass_border_light != light {
            self.frosted_glass_border_light = light;
            if let Some(ref mut gpu) = self.liquid_glass_gpu {
                gpu.set_frosted_glass_border_light(light);
            }
        }
    }

    #[inline]
    pub fn frosted_glass_border_light(&self) -> bool {
        self.frosted_glass_border_light
    }

    #[inline]
    pub(in crate::d2d_renderer) fn frosted_glass_resolution_clamped(&self) -> f32 {
        if self.frosted_glass_resolution.is_finite() {
            self.frosted_glass_resolution
                .clamp(MIN_FROSTED_GLASS_RESOLUTION, MAX_FROSTED_GLASS_RESOLUTION)
        } else {
            DEFAULT_FROSTED_GLASS_RESOLUTION
        }
    }

    /// Returns the active 3-tier visual rendering optimization profile.
    #[inline]
    pub fn visual_render_tier(&self) -> VisualRenderTier {
        self.visual_render_tier
    }

    /// Live zero-restart switch between `Lossless`, `Balanced`, and `Eco` Liquid Glass render tiers.
    /// Lyrics aurora and active lyrics glow are decoupled from `VisualRenderTier` and remain unchanged.
    pub fn set_visual_render_tier(&mut self, tier: VisualRenderTier) {
        if self.visual_render_tier == tier {
            return;
        }
        self.visual_render_tier = tier;
        if let Some(ref mut gpu) = self.liquid_glass_gpu {
            gpu.set_visual_tier(tier.as_u8());
        }
    }

    /// Pre-frame check matching `draw_lyrics_artwork_mesh_bg` so callers deciding `Present1`
    /// partial dirty rects BEFORE `begin_draw_dirty` never clip an upcoming 30 Hz aurora rebake.
    pub fn will_lyrics_aurora_rebake(&self, artwork_key: Option<&str>, free_blur: bool) -> bool {
        if self.target_bitmap.is_none() || self.mesh_blur_effect.is_none() {
            return true;
        }
        let Some(k) = artwork_key else {
            return true;
        };
        let stem = crate::viz_support::artwork_canonical_stem(k);
        if !self.hero_cache.contains_key(&stem) && !self.thumb_cache.contains_key(&stem) {
            return true;
        }
        if self.lyrics_mesh_bmp.is_none() || self.lyrics_mesh_out_bmp.is_none() {
            return true;
        }
        if self.mesh_last_art_stem != stem
            || self.mesh_last_free_blur != free_blur
            || self.mesh_last_pipeline != self.lyrics_aurora_pipeline
        {
            return true;
        }
        self.mesh_last_bake_at
            .map(|t| t.elapsed() >= std::time::Duration::from_millis(33))
            .unwrap_or(true)
    }

    /// Sets adaptive Liquid Glass refraction blend alpha (`1.0` = full live optical refraction,
    /// `0.0` = lightweight frosted translucent fallback skipping snapshot/blur/displacement).
    pub fn set_glass_refraction_blend(&mut self, alpha: f32) {
        let a = if alpha.is_finite() {
            alpha.clamp(0.0, 1.0)
        } else {
            1.0
        };
        let was_off = self.glass_refraction_blend <= 0.01;
        let is_off = a <= 0.01;
        self.glass_refraction_blend = a;
        if is_off && !was_off {
            self.invalidate_glass_snapshot_cache();
        }
    }

    #[inline]
    pub fn glass_refraction_blend(&self) -> f32 {
        self.glass_refraction_blend
    }

    /// Configures the native D3D11 HLSL Liquid Glass material style & optical multipliers.
    pub fn set_liquid_glass_tuning(&mut self, tuning: LiquidGlassTuning) {
        self.glass_tuning = tuning.clamped();
    }

    #[inline]
    pub fn liquid_glass_tuning(&self) -> LiquidGlassTuning {
        self.glass_tuning
    }

    #[inline]
    pub fn has_gpu_liquid_glass(&self) -> bool {
        self.liquid_glass_gpu.is_some()
    }

    /// Scoped multiplier for Liquid Glass exterior drop shadow intensity (`0.0..=1.5`, default `1.0`).
    /// Used by Lyrics page (`~0.26`) to keep floating controls airy and weightless over aurora.
    pub fn set_glass_shadow_scale(&mut self, scale: f32) {
        self.glass_shadow_scale = if scale.is_finite() {
            scale.clamp(0.0, 1.5)
        } else {
            1.0
        };
    }

    #[inline]
    pub fn glass_shadow_scale(&self) -> f32 {
        self.glass_shadow_scale
    }

    /// Sets the active 3-tier English/Latin lyrics letter spacing mode and invalidates
    /// cached lyrics unit layouts & blurred line bitmaps if the mode changed.
    pub fn set_lyrics_latin_letter_spacing(&mut self, spacing: LyricsLatinLetterSpacing) {
        if self.lyrics_latin_letter_spacing != spacing {
            self.lyrics_latin_letter_spacing = spacing;
            self.clear_lyrics_line_cache();
        }
    }

    #[inline]
    pub fn lyrics_latin_letter_spacing(&self) -> LyricsLatinLetterSpacing {
        self.lyrics_latin_letter_spacing
    }

    pub(in crate::d2d_renderer) fn unload_lyrics_custom_font_resources(&mut self) {
        self.text_layout_cache.clear();
        self.font_cache.retain(|k, _| !k.lyrics_cjk);
        self.ellipsis_cache.retain(|k, _| !k.lyrics_cjk);
        self.clear_lyrics_line_cache();
        self.lyrics_custom_font_collection = None;
        self.lyrics_custom_font_has_cjk = false;
        if let Some(gdi_path) = self.lyrics_gdi_private_font_path.take() {
            unsafe {
                let _ = RemoveFontResourceExW(&gdi_path, FR_PRIVATE.0, None);
            }
        }
        if let Some(gdi_path) = self.lyrics_latin_gdi_private_font_path.take() {
            unsafe {
                let _ = RemoveFontResourceExW(&gdi_path, FR_PRIVATE.0, None);
            }
        }
    }

    fn apply_lyrics_font_config(
        &mut self,
        scale: f32,
        weight: u16,
        italic: bool,
        custom_font_path: &str,
        latin_custom_font_path: &str,
    ) -> Result<(Option<String>, Option<String>), String> {
        let clamped_scale = if scale.is_finite() {
            scale.clamp(LYRICS_FONT_SCALE_MIN, LYRICS_FONT_SCALE_MAX)
        } else {
            LYRICS_FONT_SCALE_DEFAULT
        };
        let snapped_weight = LyricsFontWeightPreset::from_u16(weight).as_u16();
        let trimmed_base = custom_font_path.trim();
        let trimmed_latin = latin_custom_font_path.trim();

        let style_changed = (self.lyrics_font_style.lyrics_font_scale - clamped_scale).abs()
            > 1e-4
            || self.lyrics_font_style.lyrics_font_weight != snapped_weight
            || self.lyrics_font_style.lyrics_font_italic != italic;
        let base_path_changed = self.lyrics_custom_font_attempted_path != trimmed_base;
        let latin_path_changed =
            self.lyrics_latin_custom_font_attempted_path != trimmed_latin;

        self.lyrics_font_style.lyrics_font_scale = clamped_scale;
        self.lyrics_font_style.lyrics_font_weight = snapped_weight;
        self.lyrics_font_style.lyrics_font_italic = italic;

        if !base_path_changed && !latin_path_changed {
            if style_changed {
                self.clear_lyrics_line_cache();
                self.lyrics_font_rev = self.lyrics_font_rev.wrapping_add(1);
            }
            let base_family = (!self.lyrics_font_style.lyrics_custom_font_family.is_empty())
                .then(|| self.lyrics_font_style.lyrics_custom_font_family.clone());
            let latin_family =
                (!self.lyrics_font_style.lyrics_latin_custom_font_family.is_empty())
                    .then(|| self.lyrics_font_style.lyrics_latin_custom_font_family.clone());
            return Ok((base_family, latin_family));
        }

        self.lyrics_custom_font_attempted_path = trimmed_base.to_string();
        self.lyrics_latin_custom_font_attempted_path = trimmed_latin.to_string();
        self.unload_lyrics_custom_font_resources();

        let mut load_err: Option<String> = None;
        let mut base_probe: Option<(PathBuf, CustomFontProbe)> = None;
        let mut latin_probe: Option<(PathBuf, CustomFontProbe)> = None;

        if !trimmed_base.is_empty() {
            let p = PathBuf::from(trimmed_base);
            match probe_custom_font_file(&self.dwrite, &p) {
                Ok(probe) => base_probe = Some((p, probe)),
                Err(e) => load_err = Some(e),
            }
        }
        if !trimmed_latin.is_empty() {
            let p = PathBuf::from(trimmed_latin);
            match probe_custom_font_file(&self.dwrite, &p) {
                Ok(probe) => latin_probe = Some((p, probe)),
                Err(e) => {
                    if load_err.is_none() {
                        load_err = Some(e);
                    }
                }
            }
        }

        let mut valid_paths: Vec<&Path> = Vec::new();
        if let Some((p, _)) = &base_probe {
            valid_paths.push(p.as_path());
        }
        if let Some((p, _)) = &latin_probe {
            if base_probe.as_ref().map(|(bp, _)| bp.as_path()) != Some(p.as_path()) {
                valid_paths.push(p.as_path());
            }
        }
        let had_valid_paths = !valid_paths.is_empty();
        let build_res = if had_valid_paths {
            build_merged_custom_font_collection(
                &self.dwrite,
                &valid_paths,
                self.in_memory_font_loader.as_ref(),
            )
        } else {
            Ok(None)
        };
        drop(valid_paths);

        if had_valid_paths {
            match build_res {
                Ok(Some(col)) => {
                    let base_family_exists = base_probe
                        .as_ref()
                        .is_none_or(|(_, probe)| font_collection_has_family(&col, &probe.family));
                    if !base_family_exists {
                        base_probe = None;
                        if load_err.is_none() {
                            load_err =
                                Some("无法在合并字体集合中解析中文字体".to_string());
                        }
                    }
                    let latin_family_exists = latin_probe
                        .as_ref()
                        .is_none_or(|(_, probe)| font_collection_has_family(&col, &probe.family));
                    if !latin_family_exists {
                        latin_probe = None;
                        if load_err.is_none() {
                            load_err =
                                Some("无法在合并字体集合中解析西文字体".to_string());
                        }
                    }
                    if base_probe.is_some() || latin_probe.is_some() {
                        self.lyrics_custom_font_collection = Some(col);
                    }
                }
                Ok(None) => {
                    // Older Windows builds without Factory5: register valid fonts process-privately.
                    if let Some((p, probe)) = base_probe.take() {
                        match register_gdi_private_font(&p) {
                            Ok(path_h) => {
                                self.lyrics_gdi_private_font_path = Some(path_h);
                                base_probe = Some((p, probe));
                            }
                            Err(e) => {
                                if load_err.is_none() {
                                    load_err = Some(e);
                                }
                            }
                        }
                    }
                    if let Some((p, probe)) = latin_probe.take() {
                        match register_gdi_private_font(&p) {
                            Ok(path_h) => {
                                self.lyrics_latin_gdi_private_font_path = Some(path_h);
                                latin_probe = Some((p, probe));
                            }
                            Err(e) => {
                                if load_err.is_none() {
                                    load_err = Some(e);
                                }
                            }
                        }
                    }
                }
                Err(e) => {
                    load_err = Some(e);
                    base_probe = None;
                    latin_probe = None;
                }
            }
        }

        if let Some((_, probe)) = base_probe {
            self.lyrics_font_style.lyrics_custom_font_path = trimmed_base.to_string();
            self.lyrics_font_style.lyrics_custom_font_family = probe.family;
            self.lyrics_custom_font_has_cjk = probe.has_cjk;
        } else {
            self.lyrics_font_style.lyrics_custom_font_path.clear();
            self.lyrics_font_style.lyrics_custom_font_family.clear();
            self.lyrics_custom_font_has_cjk = false;
        }
        if let Some((_, probe)) = latin_probe {
            self.lyrics_font_style.lyrics_latin_custom_font_path = trimmed_latin.to_string();
            self.lyrics_font_style.lyrics_latin_custom_font_family = probe.family;
        } else {
            self.lyrics_font_style
                .lyrics_latin_custom_font_path
                .clear();
            self.lyrics_font_style
                .lyrics_latin_custom_font_family
                .clear();
        }

        self.lyrics_custom_font_rev = self.lyrics_custom_font_rev.wrapping_add(1);
        self.lyrics_font_rev = self.lyrics_font_rev.wrapping_add(1);

        if let Some(err) = load_err {
            return Err(err);
        }
        Ok((
            (!self.lyrics_font_style.lyrics_custom_font_family.is_empty())
                .then(|| self.lyrics_font_style.lyrics_custom_font_family.clone()),
            (!self
                .lyrics_font_style
                .lyrics_latin_custom_font_family
                .is_empty())
            .then(|| {
                self.lyrics_font_style
                    .lyrics_latin_custom_font_family
                    .clone()
            }),
        ))
    }

    /// Configures live Lyrics typography (font scale `0.75..=1.50`, weight `300..=800`, italic,
    /// and optional imported `.ttf`/`.otf`/`.ttc` custom font path).
    ///
    /// - Changes take effect immediately with zero restart, preserving full CJK + Latin + Emoji
    ///   fallback even when a Latin-only custom font is active.
    /// - Passing an empty `custom_font_path` cleanly unloads any custom font and reverts to the
    ///   built-in Inter + system CJK lyrics typography.
    /// - Returns `Ok(Some(family_name))` when a custom font is active, `Ok(None)` when using the
    ///   built-in default font, or `Err(reason)` if loading a custom font path failed (in which
    ///   case the renderer automatically falls back to the built-in default font).
    pub fn set_lyrics_font_config(
        &mut self,
        scale: f32,
        weight: u16,
        italic: bool,
        custom_font_path: &str,
    ) -> Result<Option<String>, String> {
        let latin_path = self
            .lyrics_font_style
            .lyrics_latin_custom_font_path
            .clone();
        self.apply_lyrics_font_config(scale, weight, italic, custom_font_path, &latin_path)
            .map(|(base, _)| base)
    }

    /// Apply changes once per font selection. An unavailable file falls back independently
    /// and is only retried after the corresponding selection changes.
    pub fn set_lyrics_font_style(
        &mut self,
        style: &LyricsFontStyle,
    ) -> Result<Option<String>, String> {
        let result = self.apply_lyrics_font_config(
            style.lyrics_font_scale,
            style.lyrics_font_weight,
            style.lyrics_font_italic,
            &style.lyrics_custom_font_path,
            &style.lyrics_latin_custom_font_path,
        );
        if self.lyrics_font_style.language_fonts != style.language_fonts {
            let (fonts, error) = LanguageFontSet::load(&self.dwrite, &style.language_fonts);
            self.text_layout_cache.clear();
            self.clear_lyrics_line_cache();
            self.lyrics_font_rev = self.lyrics_font_rev.wrapping_add(1);
            self.lyrics_font_style.language_fonts.clone_from(&style.language_fonts);
            self.language_fonts = fonts;
            if let Some(err) = error {
                return Err(err);
            }
        }
        result.map(|(base, latin)| base.or(latin))
    }

    /// Resets the base/Chinese custom lyrics font while preserving the Western/Latin override and
    /// the active scale, weight, and italic settings.
    pub fn reset_lyrics_custom_font(&mut self) {
        let s = self.lyrics_font_style.lyrics_font_scale;
        let w = self.lyrics_font_style.lyrics_font_weight;
        let it = self.lyrics_font_style.lyrics_font_italic;
        let latin_path = self
            .lyrics_font_style
            .lyrics_latin_custom_font_path
            .clone();
        let _ = self.apply_lyrics_font_config(s, w, it, "", &latin_path);
    }

    /// Resets the independent Western/Latin custom lyrics font while preserving the base font and
    /// the active scale, weight, and italic settings.
    pub fn reset_lyrics_latin_custom_font(&mut self) {
        let s = self.lyrics_font_style.lyrics_font_scale;
        let w = self.lyrics_font_style.lyrics_font_weight;
        let it = self.lyrics_font_style.lyrics_font_italic;
        let base_path = self.lyrics_font_style.lyrics_custom_font_path.clone();
        let _ = self.apply_lyrics_font_config(s, w, it, &base_path, "");
    }

    /// Returns the active [`LyricsFontStyle`] snapshot (including resolved custom family name).
    #[inline]
    pub fn lyrics_font_style(&self) -> LyricsFontStyle {
        self.lyrics_font_style.clone()
    }

    #[inline]
    pub fn lyrics_font_scale(&self) -> f32 {
        self.lyrics_font_style.lyrics_font_scale
    }

    #[inline]
    pub fn lyrics_font_weight(&self) -> u16 {
        self.lyrics_font_style.lyrics_font_weight
    }

    #[inline]
    pub fn lyrics_font_italic(&self) -> bool {
        self.lyrics_font_style.lyrics_font_italic
    }

    #[inline]
    pub fn lyrics_custom_font_family(&self) -> Option<&str> {
        let fam = self.lyrics_font_style.lyrics_custom_font_family.as_str();
        (!fam.is_empty()).then_some(fam)
    }

    #[inline]
    pub fn lyrics_latin_custom_font_family(&self) -> Option<&str> {
        let fam = self
            .lyrics_font_style
            .lyrics_latin_custom_font_family
            .as_str();
        (!fam.is_empty()).then_some(fam)
    }

    /// Monotonically increasing revision bumped whenever lyrics scale, weight, italic,
    /// or custom font changes — include this in `CachedLyricsLayoutKey` for live rebuilds.
    #[inline]
    pub fn lyrics_font_revision(&self) -> u64 {
        self.lyrics_font_rev
    }

    /// Queries local GPU VRAM utilization (`CurrentUsage * 100 / Budget`, clamped `0..=100`)
    /// via `IDXGIAdapter3::QueryVideoMemoryInfo(0, DXGI_MEMORY_SEGMENT_GROUP_LOCAL)`.
    /// Returns `None` cleanly on unsupported adapters or query failure without ever panicking.
    pub fn query_vram_usage_pct(&self) -> Option<u8> {
        let adapter3 = self.dxgi_adapter3.as_ref()?;
        let mut info = DXGI_QUERY_VIDEO_MEMORY_INFO::default();
        unsafe {
            adapter3
                .QueryVideoMemoryInfo(0, DXGI_MEMORY_SEGMENT_GROUP_LOCAL, &mut info)
                .ok()?;
        }
        if info.Budget == 0 {
            return None;
        }
        let pct = info.CurrentUsage.saturating_mul(100) / info.Budget;
        Some(pct.min(100) as u8)
    }

    pub fn glass_snapshot_write_gen(&self) -> u64 {
        self.glass_snapshot_write_gen
    }

    pub fn is_in_lyrics_transition_sheet(&self) -> bool {
        self.in_lyrics_transition_sheet
    }

    pub fn has_active_lyrics_glow_slot_baked(&self, slot: usize) -> bool {
        self.active_glow_slots
            .get(slot)
            .is_some_and(|s| s.baked_bitmap.is_some())
    }

    /// Returns total bytes currently allocated across glass backdrop snapshot textures (full or strip mode).
    pub fn glass_snapshot_allocated_bytes(&self) -> u64 {
        let mut total = 0u64;
        if self.glass_frame_snapshot.is_some() {
            total += (self.glass_snap_w as u64) * (self.glass_snap_h as u64) * 4;
        }
        if self.glass_blurred_snapshot.is_some() {
            total += (self.glass_half_w as u64) * (self.glass_half_h as u64) * 4;
        }
        if self.glass_top_snap.is_some() {
            total += (self.glass_top_snap_w as u64) * (self.glass_top_snap_h as u64) * 4;
        }
        if self.glass_top_blurred.is_some() {
            total += (self.glass_top_half_w as u64) * (self.glass_top_half_h as u64) * 4;
        }
        if self.glass_bot_snap.is_some() {
            total += (self.glass_bot_snap_w as u64) * (self.glass_bot_snap_h as u64) * 4;
        }
        if self.glass_bot_blurred.is_some() {
            total += (self.glass_bot_half_w as u64) * (self.glass_bot_half_h as u64) * 4;
        }
        if let Some(ref gpu) = self.liquid_glass_gpu {
            total += gpu.snapshot_allocated_bytes();
        }
        total
    }

    pub fn glass_strip_snapshot_dims(&self) -> (u32, u32, u32, u32) {
        if let Some(ref gpu) = self.liquid_glass_gpu {
            let (tw, th, bw, bh) = gpu.strip_dims();
            if th > 0 || bh > 0 {
                return (tw, th, bw, bh);
            }
        }
        (
            self.glass_top_snap_w,
            self.glass_top_snap_h,
            self.glass_bot_snap_w,
            self.glass_bot_snap_h,
        )
    }

    pub fn text_layout_cache_len(&self) -> usize {
        self.text_layout_cache.len()
    }

    pub fn text_layout_cache_keys_by_recency(&self) -> Vec<u64> {
        self.text_layout_cache.keys_oldest_to_newest()
    }

    pub fn radial_glow_cache_len(&self) -> usize {
        self.radial_glow_cache.borrow().len()
    }

    pub fn linear_grad_cache_len(&self) -> usize {
        self.linear_grad_cache.borrow().len()
    }

    pub fn icon_geom_cache_len(&self) -> usize {
        self.icon_geom_cache.borrow().len()
    }

    pub fn lyrics_transition_blur_dims(&self) -> (u32, u32) {
        (self.lyrics_trans_half_w, self.lyrics_trans_half_h)
    }

    pub fn thumb_cache_keys_by_recency(&self) -> Vec<String> {
        let mut items: Vec<(&String, u64)> = self
            .thumb_cache
            .iter()
            .map(|(k, v)| (k, v.last_used.get()))
            .collect();
        items.sort_by_key(|&(_, ts)| ts);
        items.into_iter().map(|(k, _)| k.clone()).collect()
    }

    pub fn hero_cache_keys_by_recency(&self) -> Vec<String> {
        let mut items: Vec<(&String, u64)> = self
            .hero_cache
            .iter()
            .map(|(k, v)| (k, v.last_used.get()))
            .collect();
        items.sort_by_key(|&(_, ts)| ts);
        items.into_iter().map(|(k, _)| k.clone()).collect()
    }

    pub fn has_active_artwork_fade(&self) -> bool {
        self.has_fading_artwork()
    }

    #[inline]
    pub(in crate::d2d_renderer) fn flush_dc(&self) {
        unsafe {
            let _ = self.dc.Flush(None, None);
        }
        self.dc_flush_seq.set(self.dc_flush_seq.get().wrapping_add(1));
    }

    pub(in crate::d2d_renderer) fn unbind_glass_effect_inputs(&mut self) {
        self.glass_batch_bounded_bg = None;
        self.glass_batch_bg_key = None;
        self.glass_batch_bounded_top = None;
        self.glass_batch_top_key = None;
        self.glass_batch_bounded_bot = None;
        self.glass_batch_bot_key = None;
        self.glass_effect_cursor = 0;
        self.glass_effect_overflow_used = false;
        self.glass_local_fallback_pending_flush.set(false);
        unsafe {
            if let Some(ref b) = self.glass_image_brush {
                b.SetImage(None::<&ID2D1Image>);
            }
            for eff in [
                &self.blur_effect,
                &self.glass_crop_effect,
                &self.glass_vibrancy_effect,
                &self.glass_top_downscale_effect,
                &self.glass_bot_downscale_effect,
                &self.glass_local_downscale_effect,
                &self.glass_bot_blur_effect,
                &self.glass_bot_vibrancy_effect,
                &self.glass_border_effect,
                &self.glass_bot_bg_scale_effect,
                &self.glass_bot_border_effect,
                &self.glass_local_scale_effect,
                &self.glass_local_border_effect,
                &self.glass_bg_scale_effect,
                &self.glass_disp_xform_effect,
                &self.glass_disp_border_effect,
                &self.glass_disp_g_effect,
                &self.sidebar_reflect_crop_effect,
                &self.sidebar_reflect_down_effect,
                &self.sidebar_reflect_blur_effect,
                &self.sidebar_reflect_vibrancy_effect,
            ] {
                if let Some(ref e) = eff {
                    e.SetInput(0, None::<&ID2D1Image>, true);
                }
            }
            if let Some(ref e) = self.glass_disp_g_effect {
                e.SetInput(1, None::<&ID2D1Image>, true);
            }
            for slot in &mut self.glass_effect_pool {
                slot.disp_xform.SetInput(0, None::<&ID2D1Image>, true);
                slot.disp_g.SetInput(0, None::<&ID2D1Image>, true);
                slot.bound_bg_ptr = 0;
                slot.bound_disp_ptr = 0;
                slot.state_valid = false;
            }
        }
    }

    pub(in crate::d2d_renderer) fn invalidate_glass_snapshot_cache(&mut self) {
        self.glass_gpu_snapshot_ready = false;
        self.glass_gpu_top_w = 0;
        self.glass_gpu_top_h = 0;
        self.glass_gpu_bot_w = 0;
        self.glass_gpu_bot_h = 0;
        self.glass_cache_valid_top = false;
        self.glass_cache_valid_bot = false;
        self.glass_cache_w_px = 0;
        self.glass_cache_h_px = 0;
        self.glass_cache_dpi_q = 0;
        self.glass_cache_frosted_res_q = 0;
        self.glass_cache_top_px = 0;
        self.glass_cache_bot_px = 0;
        self.glass_cache_top_x_span_count = 0;
        self.glass_cache_bot_x_span_px = None;
        self.glass_batch_bounded_bg = None;
        self.glass_batch_bg_key = None;
        self.glass_batch_bounded_top = None;
        self.glass_batch_top_key = None;
        self.glass_batch_bounded_bot = None;
        self.glass_batch_bot_key = None;
        unsafe {
            for eff in [
                &self.glass_bg_scale_effect,
                &self.glass_border_effect,
                &self.glass_bot_bg_scale_effect,
                &self.glass_bot_border_effect,
            ] {
                if let Some(ref e) = eff {
                    e.SetInput(0, None::<&ID2D1Image>, true);
                }
            }
            for slot in &mut self.glass_effect_pool {
                slot.disp_g.SetInput(0, None::<&ID2D1Image>, true);
                slot.bound_bg_ptr = 0;
                slot.state_valid = false;
            }
        }
    }

    pub(in crate::d2d_renderer) fn recreate_backbuffer_target(&mut self) -> Result<(), String> {
        self.invalidate_glass_snapshot_cache();
        self.unbind_glass_effect_inputs();
        self.invalidate_dirty_history_full();
        self.in_lyrics_transition_sheet = false;
        self.backbuffer_rotated_after_present.set(false);
        unsafe {
            self.dc.SetTarget(None);
            self.target_bitmap = None;

            let surface: IDXGISurface = self
                .swap_chain
                .GetBuffer(0)
                .map_err(|e| format!("SwapChain GetBuffer(0) 失败: {e}"))?;

            let dpi = 96.0 * self.dpi_scale;
            let alpha_mode = if self.premultiplied_swapchain {
                D2D1_ALPHA_MODE_PREMULTIPLIED
            } else {
                D2D1_ALPHA_MODE_IGNORE
            };
            let props = D2D1_BITMAP_PROPERTIES1 {
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: alpha_mode,
                },
                dpiX: dpi,
                dpiY: dpi,
                bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
                colorContext: std::mem::ManuallyDrop::new(None),
            };

            let bmp = self
                .dc
                .CreateBitmapFromDxgiSurface(&surface, Some(&props))
                .map_err(|e| format!("CreateBitmapFromDxgiSurface 失败: {e}"))?;

            self.dc.SetTarget(&bmp);
            self.dc.SetDpi(dpi, dpi);
            self.dc.SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
            self.dc
                .SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
            self.target_bitmap = Some(bmp);
            Ok(())
        }
    }

    pub fn resize(&mut self, width_px: u32, height_px: u32, dpi_scale: f32) {
        let w = width_px.max(64);
        let h = height_px.max(64);
        let new_scale = dpi_scale.max(1.0);
        let dpi_changed = (new_scale - self.dpi_scale).abs() > 0.01;
        if dpi_changed {
            self.invalidate_glass_snapshot_cache();
            self.clear_lyrics_line_cache();
            self.text_layout_cache.clear();
            self.marquee_layout_cache.clear();
            self.text_width_cache.clear();
            self.corner_cutout_geom = None;
            self.fade_mask_key = None;
            self.fade_mask_brush = None;
            self.marquee_mask_key = None;
            self.marquee_mask_brush = None;
            self.marquee_shadow_brush = None;
            self.glass_capture_bmp = None;
            self.glass_cap_w = 0;
            self.glass_cap_h = 0;
            self.glass_local_half_blurred = None;
            self.glass_local_half_w = 0;
            self.glass_local_half_h = 0;
            self.sidebar_reflect_cap_bmp = None;
            self.sidebar_reflect_cap_w = 0;
            self.sidebar_reflect_cap_h = 0;
            self.sidebar_reflect_down_bmp = None;
            self.sidebar_reflect_down_w = 0;
            self.sidebar_reflect_down_h = 0;
            self.sidebar_reflect_baked_bmp = None;
            self.sidebar_reflect_baked_w = 0;
            self.sidebar_reflect_baked_h = 0;
            self.sidebar_reflect_baked_key = None;
            if let Some(ref mut gpu) = self.liquid_glass_gpu {
                gpu.release_sidebar_composite_surfaces();
            }
            self.glass_disp_maps.clear();
            self.release_lyrics_transition_surfaces();
            for slot in &mut self.active_glow_slots {
                slot.bitmap = None;
                slot.baked_bitmap = None;
                slot.alloc_w = 0;
                slot.alloc_h = 0;
                slot.used_dip_w = 0.0;
                slot.used_dip_h = 0.0;
            }
        }
        self.dpi_scale = new_scale;
        self.offscreen_base_scale = 1.0;
        if w == self.width_px && h == self.height_px {
            if dpi_changed {
                let _ = self.recreate_backbuffer_target();
            } else {
                unsafe {
                    let dpi = 96.0 * self.dpi_scale;
                    self.dc.SetDpi(dpi, dpi);
                }
            }
            return;
        }
        self.width_px = w;
        self.height_px = h;
        self.corner_cutout_geom = None;
        self.glass_frame_snapshot = None;
        self.glass_snap_w = 0;
        self.glass_snap_h = 0;
        self.glass_blurred_snapshot = None;
        self.glass_half_w = 0;
        self.glass_half_h = 0;
        self.glass_top_snap = None;
        self.glass_top_snap_w = 0;
        self.glass_top_snap_h = 0;
        self.glass_top_blurred = None;
        self.glass_top_half_w = 0;
        self.glass_top_half_h = 0;
        self.glass_bot_snap = None;
        self.glass_bot_snap_w = 0;
        self.glass_bot_snap_h = 0;
        self.glass_bot_blurred = None;
        self.glass_bot_half_w = 0;
        self.glass_bot_half_h = 0;
        self.glass_local_half_blurred = None;
        self.glass_local_half_w = 0;
        self.glass_local_half_h = 0;
        self.sidebar_reflect_cap_bmp = None;
        self.sidebar_reflect_cap_w = 0;
        self.sidebar_reflect_cap_h = 0;
        self.sidebar_reflect_down_bmp = None;
        self.sidebar_reflect_down_w = 0;
        self.sidebar_reflect_down_h = 0;
        self.sidebar_reflect_baked_bmp = None;
        self.sidebar_reflect_baked_w = 0;
        self.sidebar_reflect_baked_h = 0;
        self.sidebar_reflect_baked_key = None;
        self.glass_snapshot_active = false;
        self.glass_snapshot_strip_mode = false;
        if let Some(ref mut gpu) = self.liquid_glass_gpu {
            gpu.release_surfaces(false);
        }
        if let Some(ref mut gpu) = self.viz_shaders_gpu {
            gpu.release_surfaces();
        }
        if let Some(ref mut gpu) = self.audiolink_gpu {
            gpu.release_surfaces();
        }
        self.invalidate_glass_snapshot_cache();
        self.unbind_glass_effect_inputs();
        self.release_lyrics_transition_surfaces();
        unsafe {
            self.dc.SetTarget(None);
            self.target_bitmap = None;
            for eff in [
                &self.line_blur_effect,
                &self.line_blur_effect_2,
                &self.trans_bg_blur_effect,
                &self.trans_fg_blur_effect,
                &self.glow_blur_effect,
                &self.glow_inner_blur_effect,
                &self.glow_outer_alpha_effect,
                &self.glow_inner_alpha_effect,
                &self.mesh_blur_effect,
                &self.mesh_vibrancy_effect,
                &self.mesh_upscale_effect,
                &self.mesh_dither_border_effect,
                &self.mesh_dither_composite_effect,
            ] {
                if let Some(ref e) = eff {
                    e.SetInput(0, None::<&ID2D1Image>, true);
                }
            }
            if let Some(ref e) = self.mesh_dither_composite_effect {
                e.SetInput(1, None::<&ID2D1Image>, true);
            }
            self.mesh_dither_bound.set(false);
            for slot in &self.active_glow_slots {
                for eff in [
                    &slot.outer_blur_effect,
                    &slot.inner_blur_effect,
                    &slot.outer_alpha_effect,
                    &slot.inner_alpha_effect,
                ] {
                    if let Some(ref e) = eff {
                        e.SetInput(0, None::<&ID2D1Image>, true);
                    }
                }
            }
            let _ = self.swap_chain.ResizeBuffers(
                self.swap_buffer_count,
                w,
                h,
                DXGI_FORMAT_B8G8R8A8_UNORM,
                Default::default(),
            );
            if let Some(ref dcomp) = self.dcomp_device {
                let _ = dcomp.Commit();
            }
        }
        self.needs_dcomp_commit = true;
        let _ = self.recreate_backbuffer_target();
    }

    /// Returns `true` when DirectComposition premultiplied visual transforms are available.
    #[inline]
    pub fn supports_dcomp_window_transitions(&self) -> bool {
        self.premultiplied_swapchain
            && self.dcomp_device.is_some()
            && self.dcomp_visual.is_some()
    }

    /// Returns `true` while any DirectComposition transform or opacity effect is attached to the root visual.
    #[inline]
    pub fn is_dcomp_window_transition_attached(&self) -> bool {
        self.dcomp_window_fx_attached || self.dcomp_window_opacity_attached
    }

    fn ensure_dcomp_window_fx_objects(&mut self) -> bool {
        if self.dcomp_scale_xform.is_some()
            && self.dcomp_translate_xform.is_some()
            && self.dcomp_transform_group.is_some()
            && self.dcomp_effect_group.is_some()
        {
            return true;
        }
        let Some(ref dcomp) = self.dcomp_device else {
            return false;
        };
        unsafe {
            let Ok(scale) = dcomp.CreateScaleTransform() else {
                return false;
            };
            let Ok(translate) = dcomp.CreateTranslateTransform() else {
                return false;
            };
            let Ok(scale_t) = scale.cast::<IDCompositionTransform>() else {
                return false;
            };
            let Ok(trans_t) = translate.cast::<IDCompositionTransform>() else {
                return false;
            };
            let Ok(group) = dcomp.CreateTransformGroup(&[Some(scale_t), Some(trans_t)]) else {
                return false;
            };
            let Ok(effect) = dcomp.CreateEffectGroup() else {
                return false;
            };
            self.dcomp_scale_xform = Some(scale);
            self.dcomp_translate_xform = Some(translate);
            self.dcomp_transform_group = Some(group);
            self.dcomp_effect_group = Some(effect);
            true
        }
    }

    /// Applies a [`WindowTransitionSample`] to the premultiplied DirectComposition root visual
    /// (`CreateScaleTransform` + `CreateTranslateTransform` -> `CreateTransformGroup`, plus
    /// `CreateEffectGroup::SetOpacity2` when `opacity < 1.0`) with ZERO per-frame `ResizeBuffers`.
    ///
    /// - When `sample.is_identity()`, delegates directly to [`Self::clear_window_transition_dcomp`]
    ///   so steady-state DWM resumes direct flip / MPO with zero overhead.
    /// - Pass `commit_now = true` when arming before a frame presents (e.g. pre-arming
    ///   `RestoreFromMinimize` at `opacity = 0.0` before `ShowWindow` to eliminate any 1-frame flash).
    ///   Pass `commit_now = false` during a render frame so `end_window_draw_and_present` batches
    ///   `dcomp.Commit()` immediately after `Present`.
    pub fn apply_window_transition_dcomp(
        &mut self,
        sample: WindowTransitionSample,
        commit_now: bool,
    ) -> bool {
        if !self.supports_dcomp_window_transitions() {
            return false;
        }
        if sample.is_identity() {
            self.clear_window_transition_dcomp();
            return true;
        }
        if !self.ensure_dcomp_window_fx_objects() {
            return false;
        }
        let cx_px = (self.width_px as f32) * 0.5;
        let cy_px = (self.height_px as f32) * 0.5;
        let sx = if sample.scale_x.is_finite() {
            sample.scale_x.clamp(0.1, 2.0)
        } else {
            1.0
        };
        let sy = if sample.scale_y.is_finite() {
            sample.scale_y.clamp(0.1, 2.0)
        } else {
            1.0
        };
        let tx_px = if sample.translate_x.is_finite() {
            sample.translate_x * self.dpi_scale
        } else {
            0.0
        };
        let ty_px = if sample.translate_y.is_finite() {
            sample.translate_y * self.dpi_scale
        } else {
            0.0
        };
        let op = if sample.opacity.is_finite() {
            sample.opacity.clamp(0.0, 1.0)
        } else {
            1.0
        };

        unsafe {
            if let (Some(ref scale), Some(ref translate), Some(ref group), Some(ref eff), Some(ref vis), Some(ref dcomp)) = (
                &self.dcomp_scale_xform,
                &self.dcomp_translate_xform,
                &self.dcomp_transform_group,
                &self.dcomp_effect_group,
                &self.dcomp_visual,
                &self.dcomp_device,
            ) {
                let _ = scale.SetCenterX2(cx_px);
                let _ = scale.SetCenterY2(cy_px);
                let _ = scale.SetScaleX2(sx);
                let _ = scale.SetScaleY2(sy);
                let _ = translate.SetOffsetX2(tx_px);
                let _ = translate.SetOffsetY2(ty_px);

                if !self.dcomp_window_fx_attached {
                    let _ = vis.SetBitmapInterpolationMode(
                        DCOMPOSITION_BITMAP_INTERPOLATION_MODE_LINEAR,
                    );
                    let _ = vis.SetBorderMode(DCOMPOSITION_BORDER_MODE_SOFT);
                    let _ = vis.SetTransform(group);
                    self.dcomp_window_fx_attached = true;
                }

                if sample.needs_opacity_effect() {
                    let _ = eff.SetOpacity2(op);
                    if !self.dcomp_window_opacity_attached {
                        if let Ok(eff_base) = eff.cast::<IDCompositionEffect>() {
                            let _ = vis.SetEffect(&eff_base);
                            self.dcomp_window_opacity_attached = true;
                        }
                    }
                } else if self.dcomp_window_opacity_attached {
                    let _ = vis.SetEffect(None::<&IDCompositionEffect>);
                    self.dcomp_window_opacity_attached = false;
                }

                if commit_now {
                    let _ = dcomp.Commit();
                    self.needs_dcomp_commit = false;
                } else {
                    self.needs_dcomp_commit = true;
                }
                return true;
            }
        }
        false
    }

    /// Detaches DirectComposition transform & opacity effect from the root visual when active
    /// (`SetTransform(None)` + `SetEffect(None)` + `Commit()`) so steady-state DWM uses direct
    /// flip / MPO with zero redundant DComp `Commit()` IPCs on idle frames.
    pub fn clear_window_transition_dcomp(&mut self) {
        if !self.dcomp_window_fx_attached
            && !self.dcomp_window_opacity_attached
            && !self.needs_dcomp_commit
        {
            return;
        }
        if let (Some(ref vis), Some(ref dcomp)) = (&self.dcomp_visual, &self.dcomp_device) {
            unsafe {
                let _ = vis.SetTransform(None::<&IDCompositionTransform>);
                let _ = vis.SetEffect(None::<&IDCompositionEffect>);
                let _ = vis.SetBorderMode(DCOMPOSITION_BORDER_MODE_INHERIT);
                let _ = vis.SetBitmapInterpolationMode(
                    DCOMPOSITION_BITMAP_INTERPOLATION_MODE_INHERIT,
                );
                let _ = dcomp.Commit();
            }
        }
        self.dcomp_window_fx_attached = false;
        self.dcomp_window_opacity_attached = false;
        self.needs_dcomp_commit = false;
    }

    pub fn logical_width(&self) -> f32 {
        (self.width_px as f32) / self.dpi_scale
    }

    pub fn logical_height(&self) -> f32 {
        (self.height_px as f32) / self.dpi_scale
    }

    pub fn begin_draw(&self, clear_color: Color) {
        self.reset_per_frame_glass_stats();
        self.line_blur_slot_cursor.set(0);
        self.glass_local_fallback_pending_flush.set(false);
        self.backbuffer_rotated_after_present.set(false);
        self.last_glass_surface_rects.borrow_mut().clear();
        {
            let mut ds = self.dirty_state.borrow_mut();
            ds.invalidate_full();
            ds.last_redraw_rects_px.push(DirtyRectPx::new(
                0,
                0,
                self.width_px as i32,
                self.height_px as i32,
            ));
        }
        unsafe {
            self.dc.BeginDraw();
            self.dc.SetTransform(&Matrix3x2::identity());
            self.dc.Clear(Some(&to_d2d_color(clear_color)));
        }
    }

    /// Starts a frame using `DirtyFramePlan` with 3-frame Flip-Model dirty-rect ring history
    /// (`D_T ∪ D_{T-1} ∪ D_{T-2}`) and automatic full-frame fallback (`force_full`, first 3 frames
    /// after init/resize/DPI change, or merged dirty area `> 55%`).
    ///
    /// Returns `false` ONLY on an idle skip (`full_invalidation_frames == 0`, `!plan.force_full`,
    /// and no non-empty clamped dirty rects): in that case `skipped_idle_frames` is incremented,
    /// `dc.BeginDraw()` is NOT called, and the caller MUST skip drawing and MUST NOT call
    /// `end_window_draw_and_present`.
    pub fn begin_draw_dirty(&mut self, clear_color: Color, plan: &DirtyFramePlan) -> bool {
        let d_t = quantize_and_clamp_dirty_rects(
            &plan.dirty_rects_dip,
            self.dpi_scale,
            self.width_px,
            self.height_px,
        );
        let full_px_rect = DirtyRectPx::new(0, 0, self.width_px as i32, self.height_px as i32);

        {
            let mut ds = self.dirty_state.borrow_mut();
            if ds.full_invalidation_frames == 0 && !plan.force_full && d_t.is_empty() {
                ds.pending_present_rects_px.clear();
                ds.last_redraw_rects_px.clear();
                ds.active_dirty_clip_px = None;
                ds.active_dirty_clip_pushed = false;
                drop(ds);
                self.bump_stat(|st| st.skipped_idle_frames += 1);
                return false;
            }
        }

        self.reset_per_frame_glass_stats();
        self.line_blur_slot_cursor.set(0);
        self.glass_local_fallback_pending_flush.set(false);
        self.backbuffer_rotated_after_present.set(false);
        self.last_glass_surface_rects.borrow_mut().clear();

        let dirty_clip_opt: Option<DirtyRectPx> = {
            let mut ds = self.dirty_state.borrow_mut();
            let dt_too_large =
                !d_t.is_empty() && dirty_area_exceeds_full_threshold(&d_t, self.width_px, self.height_px);

            if plan.force_full || dt_too_large {
                ds.full_invalidation_frames = (DIRTY_RECT_RING_DEPTH as u8).saturating_sub(1);
                ds.history_prev1.clear();
                ds.history_prev2.clear();
                ds.pending_present_rects_px.clear();
                ds.last_redraw_rects_px.clear();
                ds.last_redraw_rects_px.push(full_px_rect);
                ds.active_dirty_clip_px = None;
                ds.active_dirty_clip_pushed = false;
                None
            } else if ds.full_invalidation_frames > 0 {
                ds.full_invalidation_frames -= 1;
                ds.history_prev2 = std::mem::take(&mut ds.history_prev1);
                ds.history_prev1 = d_t;
                ds.pending_present_rects_px.clear();
                ds.last_redraw_rects_px.clear();
                ds.last_redraw_rects_px.push(full_px_rect);
                ds.active_dirty_clip_px = None;
                ds.active_dirty_clip_pushed = false;
                None
            } else {
                let redraw_rects = merge_dirty_rect_ring_union(
                    &d_t,
                    &ds.history_prev1,
                    &ds.history_prev2,
                    self.width_px,
                    self.height_px,
                );
                let redraw_bbox = dirty_rects_bounding_box(&redraw_rects);
                if redraw_bbox.is_none()
                    || dirty_area_exceeds_full_threshold(&redraw_rects, self.width_px, self.height_px)
                {
                    ds.full_invalidation_frames = (DIRTY_RECT_RING_DEPTH as u8).saturating_sub(1);
                    ds.history_prev1.clear();
                    ds.history_prev2.clear();
                    ds.pending_present_rects_px.clear();
                    ds.last_redraw_rects_px.clear();
                    ds.last_redraw_rects_px.push(full_px_rect);
                    ds.active_dirty_clip_px = None;
                    ds.active_dirty_clip_pushed = false;
                    None
                } else {
                    let bbox = redraw_bbox.unwrap();
                    ds.history_prev2 = std::mem::take(&mut ds.history_prev1);
                    ds.history_prev1 = d_t.clone();
                    ds.pending_present_rects_px = d_t;
                    ds.last_redraw_rects_px = redraw_rects;
                    ds.active_dirty_clip_px = Some(bbox);
                    ds.active_dirty_clip_pushed = true;
                    Some(bbox)
                }
            }
        };

        unsafe {
            self.dc.BeginDraw();
            if let Some(clip_px) = dirty_clip_opt {
                let main_dpi = 96.0 * self.dpi_scale.max(1.0);
                self.dc.SetDpi(96.0, 96.0);
                self.dc.SetTransform(&Matrix3x2::identity());
                let clip_rc = D2D_RECT_F {
                    left: clip_px.left as f32,
                    top: clip_px.top as f32,
                    right: clip_px.right as f32,
                    bottom: clip_px.bottom as f32,
                };
                self.dc
                    .PushAxisAlignedClip(&clip_rc, D2D1_ANTIALIAS_MODE_ALIASED);
                self.dc.Clear(Some(&to_d2d_color(clear_color)));
                self.dc.SetDpi(main_dpi, main_dpi);
                self.dc.SetTransform(&Matrix3x2::identity());
            } else {
                self.dc.SetTransform(&Matrix3x2::identity());
                self.dc.Clear(Some(&to_d2d_color(clear_color)));
            }
        }
        true
    }

    pub fn end_draw_and_present(&mut self, vsync: bool) {
        self.end_window_draw_and_present(0.0, true, if vsync { 1 } else { 0 });
    }

    /// Finishes the frame by applying sub-pixel anti-aliased rounded window corner masking
    /// (`D2D1_COMBINE_MODE_EXCLUDE` + `D2D1_PRIMITIVE_BLEND_COPY` -> zero `PushLayer` overhead!)
    /// and a crisp Liquid Glass refractive window border!
    pub fn end_window_draw_and_present(
        &mut self,
        corner_radius_dip: f32,
        is_maximized: bool,
        sync_interval: u32,
    ) {
        self.end_window_draw_and_present_alpha(corner_radius_dip, is_maximized, sync_interval, 1.0);
    }

    pub fn end_window_draw_and_present_alpha(
        &mut self,
        corner_radius_dip: f32,
        is_maximized: bool,
        sync_interval: u32,
        rim_alpha: f32,
    ) {
        let lw = self.logical_width();
        let lh = self.logical_height();
        let rad = if is_maximized {
            0.0
        } else {
            corner_radius_dip.clamp(0.0, 36.0)
        };
        let rim_a = rim_alpha.clamp(0.0, 1.0);

        unsafe {
            self.dc.SetTransform(&Matrix3x2::identity());

            if !is_maximized {
                // 1. Sub-pixel anti-aliased exterior corner cutout into transparent desktop
                if self.premultiplied_swapchain && rad > 0.25 {
                    let r_key = (rad * 10.0).round() as u16;
                    let key = (self.width_px, self.height_px, r_key);
                    if self.corner_cutout_key != key || self.corner_cutout_geom.is_none() {
                        let outer_rc = D2D_RECT_F {
                            left: -4.0,
                            top: -4.0,
                            right: lw + 4.0,
                            bottom: lh + 4.0,
                        };
                        if let (Ok(g_out), Some(g_in), Ok(path)) = (
                            self.d2d_factory.CreateRectangleGeometry(&outer_rc),
                            squircle::build_continuous_rounded_rect_geometry_at(
                                &self.d2d_factory,
                                RectF::new(0.0, 0.0, lw, lh),
                                rad,
                            ),
                            self.d2d_factory.CreatePathGeometry(),
                        ) {
                            if let Ok(sink) = path.Open() {
                                let g_in_base: ID2D1Geometry = g_in.cast().unwrap();
                                if g_out
                                    .CombineWithGeometry(
                                        &g_in_base,
                                        D2D1_COMBINE_MODE_EXCLUDE,
                                        None,
                                        0.15,
                                        &sink,
                                    )
                                    .is_ok()
                                    && sink.Close().is_ok()
                                {
                                    self.corner_cutout_key = key;
                                    self.corner_cutout_geom = Some(path.into());
                                }
                            }
                        }
                    }

                    if let Some(ref cutout) = self.corner_cutout_geom {
                        self.dc.SetPrimitiveBlend(D2D1_PRIMITIVE_BLEND_COPY);
                        self.dc.FillGeometry(
                            cutout,
                            self.brush(Color::rgba(0, 0, 0, 0.0)),
                            None,
                        );
                        self.dc.SetPrimitiveBlend(D2D1_PRIMITIVE_BLEND_SOURCE_OVER);
                    }
                }

                // 2. Crisp specular / dark hairline window frame border (`0px` sharp OR `rad` continuous squircle!)
                if rim_a > 0.01 {
                    let frame_r = RectF::new(0.55, 0.55, (lw - 1.1).max(1.0), (lh - 1.1).max(1.0));
                    let rim_rad = (rad - 0.5).max(0.0);
                    if self.light_mode {
                        self.stroke_rounded_rect(
                            frame_r,
                            rim_rad,
                            Color::rgba(0, 0, 0, 0.15 * rim_a),
                            1.05,
                        );
                    } else if let Some(ref grad) = self.window_rim_brush {
                        grad.SetEndPoint(pt2(lw, lh));
                        grad.SetOpacity(rim_a);
                        self.stroke_continuous_rounded_rect_with_brush(frame_r, rim_rad, grad, 1.1);
                        if rim_a < 0.999 {
                            grad.SetOpacity(1.0);
                        }
                    }
                }
            }

            // Pop any active R4 dirty-rect clip cleanly before finishing the Direct2D draw pass.
            self.suspend_dirty_clip();
            self.dirty_state.borrow_mut().active_dirty_clip_px = None;

            let hr_end = self.dc.EndDraw(None, None);
            self.dc_flush_seq.set(self.dc_flush_seq.get().wrapping_add(1));
            if hr_end.is_err() {
                self.bump_stat(|st| st.d2d_end_draw_errors = st.d2d_end_draw_errors.saturating_add(1));
                self.total_d2d_end_draw_errors
                    .set(self.total_d2d_end_draw_errors.get().saturating_add(1));
                self.in_lyrics_transition_sheet = false;
                self.invalidate_dirty_history_full();
            } else if let Some(cap_path) = self.pending_capture_path.take() {
                let _ = self.save_backbuffer_to_png(&cap_path);
            }
            self.glass_snapshot_active = false;
            self.glass_snapshot_strip_mode = false;
            self.glass_top_solid_bg = None;
            self.glass_effect_cursor = 0;
            self.glass_effect_overflow_used = false;
            self.glass_local_fallback_pending_flush.set(false);
            self.line_blur_slot_cursor.set(0);
            if let Some(ref b) = self.glass_image_brush {
                b.SetImage(None::<&ID2D1Image>);
            }
            self.frame_counter = self.frame_counter.wrapping_add(1);

            let corner_key = ((rad * 10.0).round() as u16, is_maximized);
            let mut present_rects = {
                let mut ds = self.dirty_state.borrow_mut();
                let corner_changed = ds
                    .last_corner_key
                    .map(|prev| prev != corner_key)
                    .unwrap_or(false);
                ds.last_corner_key = Some(corner_key);
                if corner_changed {
                    ds.invalidate_full();
                    Vec::new()
                } else {
                    std::mem::take(&mut ds.pending_present_rects_px)
                }
            };

            let clamped_sync = sync_interval.min(4);
            let hr_pres = if hr_end.is_err() {
                // NEVER call Present1 / Present on a corrupted/aborted Direct2D backbuffer:
                // keep the previous valid frontbuffer visible, dirty history is invalidated,
                // and `recreate_backbuffer_target()` below recovers cleanly for the next frame.
                None
            } else if !present_rects.is_empty() {
                let mut dxgi_rects: Vec<RECT> = present_rects
                    .drain(..)
                    .map(|r| RECT {
                        left: r.left,
                        top: r.top,
                        right: r.right,
                        bottom: r.bottom,
                    })
                    .collect();
                let params = DXGI_PRESENT_PARAMETERS {
                    DirtyRectsCount: dxgi_rects.len() as u32,
                    pDirtyRects: dxgi_rects.as_mut_ptr(),
                    pScrollRect: std::ptr::null_mut(),
                    pScrollOffset: std::ptr::null_mut(),
                };
                let hr1 = self
                    .swap_chain
                    .Present1(clamped_sync, DXGI_PRESENT(0), &params);
                if hr1.is_ok() {
                    self.bump_stat(|st| st.present1_dirty_frames += 1);
                    Some(hr1)
                } else {
                    crate::logger::warn(
                        "d2d",
                        &format!(
                            "Present1 dirty-rect error ({hr1:?}); falling back to full Present"
                        ),
                    );
                    self.invalidate_dirty_history_full();
                    let hr_fb = self.swap_chain.Present(clamped_sync, DXGI_PRESENT(0));
                    if hr_fb.is_ok() {
                        self.bump_stat(|st| st.present_full_frames += 1);
                    }
                    Some(hr_fb)
                }
            } else {
                let hr_full = self.swap_chain.Present(clamped_sync, DXGI_PRESENT(0));
                if hr_full.is_ok() {
                    self.bump_stat(|st| st.present_full_frames += 1);
                }
                Some(hr_full)
            };
            if hr_end.is_ok() && hr_pres.as_ref().is_some_and(|h| h.is_ok()) {
                self.backbuffer_rotated_after_present.set(true);
            }
            if self.needs_dcomp_commit {
                self.needs_dcomp_commit = false;
                if let Some(ref dcomp) = self.dcomp_device {
                    let _ = dcomp.Commit();
                }
            }
            if hr_end.is_err() || hr_pres.as_ref().is_some_and(|h| h.is_err()) {
                crate::logger::warn(
                    "d2d",
                    &format!(
                        "EndDraw/Present error (end={:?}, present={:?}); recreating backbuffer",
                        hr_end, hr_pres
                    ),
                );
                let _ = self.recreate_backbuffer_target();
            }
        }
    }

    /// Reads back the finished DXGI swapchain backbuffer via a D3D11 staging texture into an
    /// un-premultiplied 32-bit BGRA buffer `(width_px, height_px, bgra_bytes)`.
    pub fn readback_backbuffer_bgra(&self) -> Result<(u32, u32, Vec<u8>), String> {
        use windows::Win32::Graphics::Direct3D11::{
            ID3D11Resource, ID3D11Texture2D, D3D11_CPU_ACCESS_READ, D3D11_MAPPED_SUBRESOURCE,
            D3D11_MAP_READ, D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING,
        };

        unsafe {
            let buf_idx = if self.backbuffer_rotated_after_present.get() && self.swap_buffer_count > 1 {
                self.swap_buffer_count - 1
            } else {
                0
            };
            let backbuf: ID3D11Texture2D = self
                .swap_chain
                .GetBuffer(buf_idx)
                .map_err(|e| format!("GetBuffer({buf_idx}): {e}"))?;
            let mut desc = D3D11_TEXTURE2D_DESC::default();
            backbuf.GetDesc(&mut desc);
            let w = desc.Width;
            let h = desc.Height;
            if w == 0 || h == 0 {
                return Err("zero backbuffer size".to_string());
            }

            desc.Usage = D3D11_USAGE_STAGING;
            desc.BindFlags = 0;
            desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
            desc.MiscFlags = 0;

            let d3d_dev: ID3D11Device = self
                .dxgi_device
                .cast()
                .map_err(|e| format!("dxgi->d3d11 cast: {e}"))?;
            let d3d_ctx = d3d_dev
                .GetImmediateContext()
                .map_err(|e| format!("GetImmediateContext: {e}"))?;
            let mut staging_opt: Option<ID3D11Texture2D> = None;
            d3d_dev
                .CreateTexture2D(&desc, None, Some(&mut staging_opt))
                .map_err(|e| format!("CreateTexture2D staging: {e}"))?;
            let staging = staging_opt.ok_or_else(|| "staging texture null".to_string())?;

            let dst_res: ID3D11Resource = staging.cast().map_err(|e| format!("dst cast: {e}"))?;
            let src_res: ID3D11Resource = backbuf.cast().map_err(|e| format!("src cast: {e}"))?;
            d3d_ctx.CopyResource(&dst_res, &src_res);

            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            d3d_ctx
                .Map(&dst_res, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
                .map_err(|e| format!("Map staging: {e}"))?;

            let stride = (w as usize) * 4;
            let mut bgra = vec![0u8; stride * (h as usize)];
            let src_base = mapped.pData as *const u8;
            let row_pitch = mapped.RowPitch as usize;
            for y in 0..(h as usize) {
                let src_row = std::slice::from_raw_parts(src_base.add(y * row_pitch), stride);
                let dst_row = &mut bgra[y * stride..(y + 1) * stride];
                if self.premultiplied_swapchain {
                    for x in 0..(w as usize) {
                        let i = x * 4;
                        let a = src_row[i + 3];
                        if a == 255 {
                            dst_row[i] = src_row[i];
                            dst_row[i + 1] = src_row[i + 1];
                            dst_row[i + 2] = src_row[i + 2];
                            dst_row[i + 3] = 255;
                        } else if a == 0 {
                            dst_row[i] = 0;
                            dst_row[i + 1] = 0;
                            dst_row[i + 2] = 0;
                            dst_row[i + 3] = 0;
                        } else {
                            let a16 = a as u16;
                            dst_row[i] = (((src_row[i] as u16) * 255 + a16 / 2) / a16).min(255) as u8;
                            dst_row[i + 1] = (((src_row[i + 1] as u16) * 255 + a16 / 2) / a16).min(255) as u8;
                            dst_row[i + 2] = (((src_row[i + 2] as u16) * 255 + a16 / 2) / a16).min(255) as u8;
                            dst_row[i + 3] = a;
                        }
                    }
                } else {
                    dst_row.copy_from_slice(src_row);
                    for x in 0..(w as usize) {
                        dst_row[x * 4 + 3] = 255;
                    }
                }
            }
            d3d_ctx.Unmap(&dst_res, 0);
            Ok((w, h, bgra))
        }
    }

    pub(in crate::d2d_renderer) fn write_bgra_to_png(
        &self,
        w: u32,
        h: u32,
        bgra: &[u8],
        out_path: &std::path::Path,
    ) -> Result<(), String> {
        use std::os::windows::ffi::OsStrExt;
        use windows::core::PCWSTR;
        use windows::Win32::Foundation::GENERIC_WRITE;
        use windows::Win32::Graphics::Imaging::{GUID_ContainerFormatPng, WICBitmapEncoderNoCache};

        if let Some(parent) = out_path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let stride = (w as usize) * 4;
        unsafe {
            let stream = self
                .wic
                .CreateStream()
                .map_err(|e| format!("WIC CreateStream: {e}"))?;
            let wide: Vec<u16> = out_path
                .as_os_str()
                .encode_wide()
                .chain(std::iter::once(0))
                .collect();
            stream
                .InitializeFromFilename(PCWSTR(wide.as_ptr()), GENERIC_WRITE.0)
                .map_err(|e| format!("WIC InitializeFromFilename: {e}"))?;

            let encoder = self
                .wic
                .CreateEncoder(&GUID_ContainerFormatPng, std::ptr::null())
                .map_err(|e| format!("WIC CreateEncoder: {e}"))?;
            encoder
                .Initialize(&stream, WICBitmapEncoderNoCache)
                .map_err(|e| format!("WIC encoder.Initialize: {e}"))?;

            let mut frame_opt = None;
            let mut props_opt = None;
            encoder
                .CreateNewFrame(&mut frame_opt, &mut props_opt)
                .map_err(|e| format!("WIC CreateNewFrame: {e}"))?;
            let frame = frame_opt.ok_or_else(|| "WIC frame null".to_string())?;
            frame
                .Initialize(props_opt.as_ref())
                .map_err(|e| format!("WIC frame.Initialize: {e}"))?;
            frame
                .SetSize(w, h)
                .map_err(|e| format!("WIC frame.SetSize: {e}"))?;
            let mut pixel_fmt = GUID_WICPixelFormat32bppBGRA;
            frame
                .SetPixelFormat(&mut pixel_fmt)
                .map_err(|e| format!("WIC frame.SetPixelFormat: {e}"))?;
            frame
                .WritePixels(h, stride as u32, bgra)
                .map_err(|e| format!("WIC WritePixels: {e}"))?;
            frame.Commit().map_err(|e| format!("WIC frame.Commit: {e}"))?;
            encoder
                .Commit()
                .map_err(|e| format!("WIC encoder.Commit: {e}"))?;
            Ok(())
        }
    }

    /// Reads back the finished DXGI swapchain backbuffer via a D3D11 staging texture and writes a
    /// lossless 32-bit BGRA PNG (un-premultiplying alpha for crisp transparent rounded corners).
    pub fn save_backbuffer_to_png(&self, out_path: &std::path::Path) -> Result<(), String> {
        let (w, h, bgra) = self.readback_backbuffer_bgra()?;
        self.write_bgra_to_png(w, h, &bgra, out_path)
    }

    /// Offscreen Direct2D compositor mirror of the DirectComposition visual pipeline.
    ///
    /// Copies the last presented swapchain backbuffer into a GPU-readable `ID2D1Bitmap1`, composites
    /// it onto a premultiplied-alpha offscreen `ID2D1Bitmap1` target using the exact shared
    /// [`WindowTransitionSample::to_affine_2d`] transform and opacity (`D2D1_INTERPOLATION_MODE_LINEAR`),
    /// checks `dc.EndDraw()` (`total_d2d_end_draw_errors` tracks any failure), restores the swapchain
    /// backbuffer target, and returns un-premultiplied 32-bit BGRA pixels `(w, h, bgra)`.
    pub fn composite_backbuffer_with_window_transition_to_bgra(
        &mut self,
        sample: WindowTransitionSample,
        backdrop_color: Option<Color>,
    ) -> Result<(u32, u32, Vec<u8>), String> {
        use windows::Win32::Graphics::Direct3D11::{
            ID3D11Resource, D3D11_BIND_RENDER_TARGET, D3D11_BIND_SHADER_RESOURCE,
            D3D11_CPU_ACCESS_READ, D3D11_MAPPED_SUBRESOURCE, D3D11_MAP_READ, D3D11_TEXTURE2D_DESC,
            D3D11_USAGE_DEFAULT, D3D11_USAGE_STAGING,
        };

        unsafe {
            let buf_idx =
                if self.backbuffer_rotated_after_present.get() && self.swap_buffer_count > 1 {
                    self.swap_buffer_count - 1
                } else {
                    0
                };
            let backbuf: ID3D11Texture2D = self
                .swap_chain
                .GetBuffer(buf_idx)
                .map_err(|e| format!("GetBuffer({buf_idx}): {e}"))?;
            let mut desc = D3D11_TEXTURE2D_DESC::default();
            backbuf.GetDesc(&mut desc);
            let w = desc.Width;
            let h = desc.Height;
            if w == 0 || h == 0 {
                return Err("zero backbuffer size".to_string());
            }

            let d3d_dev: ID3D11Device = self
                .dxgi_device
                .cast()
                .map_err(|e| format!("dxgi->d3d11 cast: {e}"))?;
            let d3d_ctx = d3d_dev
                .GetImmediateContext()
                .map_err(|e| format!("GetImmediateContext: {e}"))?;

            // 1. Copy swapchain backbuffer into a GPU-readable SRV texture for D2D DrawBitmap
            let src_desc = D3D11_TEXTURE2D_DESC {
                Width: w,
                Height: h,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
                CPUAccessFlags: 0,
                MiscFlags: 0,
            };
            let mut src_tex_opt: Option<ID3D11Texture2D> = None;
            d3d_dev
                .CreateTexture2D(&src_desc, None, Some(&mut src_tex_opt))
                .map_err(|e| format!("CreateTexture2D src mirror: {e}"))?;
            let src_tex = src_tex_opt.ok_or_else(|| "src mirror texture null".to_string())?;
            let src_dst_res: ID3D11Resource =
                src_tex.cast().map_err(|e| format!("src_tex cast: {e}"))?;
            let backbuf_res: ID3D11Resource =
                backbuf.cast().map_err(|e| format!("backbuf cast: {e}"))?;
            d3d_ctx.CopyResource(&src_dst_res, &backbuf_res);

            // 2. Create premultiplied-alpha offscreen render target texture for D2D compositing
            let dst_desc = D3D11_TEXTURE2D_DESC {
                BindFlags: (D3D11_BIND_RENDER_TARGET | D3D11_BIND_SHADER_RESOURCE).0 as u32,
                ..src_desc
            };
            let mut dst_tex_opt: Option<ID3D11Texture2D> = None;
            d3d_dev
                .CreateTexture2D(&dst_desc, None, Some(&mut dst_tex_opt))
                .map_err(|e| format!("CreateTexture2D dst mirror: {e}"))?;
            let dst_tex = dst_tex_opt.ok_or_else(|| "dst mirror texture null".to_string())?;

            let dpi = 96.0 * self.dpi_scale.max(1.0);
            let src_alpha_mode = if self.premultiplied_swapchain {
                D2D1_ALPHA_MODE_PREMULTIPLIED
            } else {
                D2D1_ALPHA_MODE_IGNORE
            };
            let src_surface: IDXGISurface =
                src_tex.cast().map_err(|e| format!("src IDXGISurface: {e}"))?;
            let src_bmp = self
                .dc
                .CreateBitmapFromDxgiSurface(
                    &src_surface,
                    Some(&D2D1_BITMAP_PROPERTIES1 {
                        pixelFormat: D2D1_PIXEL_FORMAT {
                            format: DXGI_FORMAT_B8G8R8A8_UNORM,
                            alphaMode: src_alpha_mode,
                        },
                        dpiX: dpi,
                        dpiY: dpi,
                        bitmapOptions: D2D1_BITMAP_OPTIONS_NONE,
                        colorContext: std::mem::ManuallyDrop::new(None),
                    }),
                )
                .map_err(|e| format!("CreateBitmapFromDxgiSurface src: {e}"))?;

            let dst_surface: IDXGISurface =
                dst_tex.cast().map_err(|e| format!("dst IDXGISurface: {e}"))?;
            let dst_bmp = self
                .dc
                .CreateBitmapFromDxgiSurface(
                    &dst_surface,
                    Some(&D2D1_BITMAP_PROPERTIES1 {
                        pixelFormat: D2D1_PIXEL_FORMAT {
                            format: DXGI_FORMAT_B8G8R8A8_UNORM,
                            alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                        },
                        dpiX: dpi,
                        dpiY: dpi,
                        bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET,
                        colorContext: std::mem::ManuallyDrop::new(None),
                    }),
                )
                .map_err(|e| format!("CreateBitmapFromDxgiSurface dst: {e}"))?;

            // 3. Composite with the exact shared WindowTransitionSample transform & opacity
            let lw = (w as f32) / self.dpi_scale.max(1.0);
            let lh = (h as f32) / self.dpi_scale.max(1.0);
            let [m11, m12, m21, m22, m31, m32] = sample.to_affine_2d(lw, lh, 1.0);
            let xf = Matrix3x2 {
                M11: m11,
                M12: m12,
                M21: m21,
                M22: m22,
                M31: m31,
                M32: m32,
            };
            let dst_rc = D2D_RECT_F {
                left: 0.0,
                top: 0.0,
                right: lw,
                bottom: lh,
            };
            let op = if sample.opacity.is_finite() {
                sample.opacity.clamp(0.0, 1.0)
            } else {
                1.0
            };

            self.dc.SetTarget(&dst_bmp);
            self.dc.SetDpi(dpi, dpi);
            self.dc.SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
            self.dc.BeginDraw();
            self.dc.SetTransform(&Matrix3x2::identity());
            let clear_col = backdrop_color.unwrap_or(Color::rgba(0, 0, 0, 0.0));
            self.dc.Clear(Some(&to_d2d_color(clear_col)));
            if op > 0.0005 {
                self.dc.SetTransform(&xf);
                self.dc.DrawBitmap(
                    &src_bmp,
                    Some(&dst_rc),
                    op,
                    D2D1_INTERPOLATION_MODE_LINEAR,
                    None,
                    None,
                );
            }
            self.dc.SetTransform(&Matrix3x2::identity());
            let hr_end = self.dc.EndDraw(None, None);
            self.dc_flush_seq.set(self.dc_flush_seq.get().wrapping_add(1));

            // Always restore original swapchain backbuffer target before returning
            if let Some(ref orig) = self.target_bitmap {
                self.dc.SetTarget(orig);
                self.dc.SetDpi(dpi, dpi);
            } else {
                self.dc.SetTarget(None);
            }

            if let Err(e) = hr_end {
                self.bump_stat(|st| st.d2d_end_draw_errors = st.d2d_end_draw_errors.saturating_add(1));
                self.total_d2d_end_draw_errors
                    .set(self.total_d2d_end_draw_errors.get().saturating_add(1));
                return Err(format!("offscreen window transition compositor EndDraw failed: {e}"));
            }

            // 4. Read back composited offscreen texture via staging buffer & un-premultiply BGRA
            let staging_desc = D3D11_TEXTURE2D_DESC {
                Usage: D3D11_USAGE_STAGING,
                BindFlags: 0,
                CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                MiscFlags: 0,
                ..src_desc
            };
            let mut staging_opt: Option<ID3D11Texture2D> = None;
            d3d_dev
                .CreateTexture2D(&staging_desc, None, Some(&mut staging_opt))
                .map_err(|e| format!("CreateTexture2D staging mirror: {e}"))?;
            let staging = staging_opt.ok_or_else(|| "staging mirror texture null".to_string())?;
            let stg_res: ID3D11Resource =
                staging.cast().map_err(|e| format!("staging cast: {e}"))?;
            let dst_res: ID3D11Resource =
                dst_tex.cast().map_err(|e| format!("dst_tex cast: {e}"))?;
            d3d_ctx.CopyResource(&stg_res, &dst_res);

            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            d3d_ctx
                .Map(&stg_res, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
                .map_err(|e| format!("Map staging mirror: {e}"))?;

            let stride = (w as usize) * 4;
            let mut bgra = vec![0u8; stride * (h as usize)];
            let src_base = mapped.pData as *const u8;
            let row_pitch = mapped.RowPitch as usize;
            for y in 0..(h as usize) {
                let src_row = std::slice::from_raw_parts(src_base.add(y * row_pitch), stride);
                let dst_row = &mut bgra[y * stride..(y + 1) * stride];
                for x in 0..(w as usize) {
                    let i = x * 4;
                    let a = src_row[i + 3];
                    if a == 255 {
                        dst_row[i] = src_row[i];
                        dst_row[i + 1] = src_row[i + 1];
                        dst_row[i + 2] = src_row[i + 2];
                        dst_row[i + 3] = 255;
                    } else if a == 0 {
                        dst_row[i] = 0;
                        dst_row[i + 1] = 0;
                        dst_row[i + 2] = 0;
                        dst_row[i + 3] = 0;
                    } else {
                        let a16 = a as u16;
                        dst_row[i] = (((src_row[i] as u16) * 255 + a16 / 2) / a16).min(255) as u8;
                        dst_row[i + 1] =
                            (((src_row[i + 1] as u16) * 255 + a16 / 2) / a16).min(255) as u8;
                        dst_row[i + 2] =
                            (((src_row[i + 2] as u16) * 255 + a16 / 2) / a16).min(255) as u8;
                        dst_row[i + 3] = a;
                    }
                }
            }
            d3d_ctx.Unmap(&stg_res, 0);
            Ok((w, h, bgra))
        }
    }

    /// Offscreen Direct2D verification compositor helper writing a deterministic PNG with the exact
    /// shared [`WindowTransitionSample`] transform & opacity applied.
    pub fn composite_backbuffer_with_window_transition_to_png(
        &mut self,
        sample: WindowTransitionSample,
        backdrop_color: Option<Color>,
        out_path: &std::path::Path,
    ) -> Result<(), String> {
        let (w, h, bgra) =
            self.composite_backbuffer_with_window_transition_to_bgra(sample, backdrop_color)?;
        self.write_bgra_to_png(w, h, &bgra, out_path)
    }

    pub fn set_transform(&self, m: &Matrix3x2) {
        unsafe {
            let s = self.offscreen_base_scale;
            if (s - 1.0).abs() > 0.001 {
                let scaled = Matrix3x2 {
                    M11: m.M11 * s,
                    M12: m.M12 * s,
                    M21: m.M21 * s,
                    M22: m.M22 * s,
                    M31: m.M31 * s,
                    M32: m.M32 * s,
                };
                self.dc.SetTransform(&scaled);
            } else {
                self.dc.SetTransform(m);
            }
        }
    }

    pub fn reset_transform(&self) {
        unsafe {
            let s = self.offscreen_base_scale;
            if (s - 1.0).abs() > 0.001 {
                self.dc.SetTransform(&Matrix3x2 {
                    M11: s,
                    M12: 0.0,
                    M21: 0.0,
                    M22: s,
                    M31: 0.0,
                    M32: 0.0,
                });
            } else {
                self.dc.SetTransform(&Matrix3x2::identity());
            }
        }
    }

    /// Draws `icon` inside `rect` rotated clockwise by `angle_rad` and scaled by `scale`
    /// around `rect.center()`, composing cleanly with the active Direct2D DC transform
    /// (preserving `offscreen_base_scale` and any enclosing transform).
    pub fn draw_icon_transformed(
        &self,
        icon: SfIcon,
        rect: RectF,
        color: Color,
        angle_rad: f32,
        scale: f32,
    ) {
        if color.a <= 0.001 || scale <= 0.01 {
            return;
        }
        if angle_rad.abs() <= 1e-4 && (scale - 1.0).abs() <= 1e-4 {
            self.draw_icon(icon, rect, color);
            return;
        }
        let cx = rect.center_x();
        let cy = rect.center_y();
        let a = scale * angle_rad.cos();
        let b = scale * angle_rad.sin();
        let compose_at = |px: f32, py: f32, saved: &Matrix3x2| -> Matrix3x2 {
            let local = Matrix3x2 {
                M11: a,
                M12: b,
                M21: -b,
                M22: a,
                M31: px - (px * a - py * b),
                M32: py - (px * b + py * a),
            };
            Matrix3x2 {
                M11: local.M11 * saved.M11 + local.M12 * saved.M21,
                M12: local.M11 * saved.M12 + local.M12 * saved.M22,
                M21: local.M21 * saved.M11 + local.M22 * saved.M21,
                M22: local.M21 * saved.M12 + local.M22 * saved.M22,
                M31: local.M31 * saved.M11 + local.M32 * saved.M21 + saved.M31,
                M32: local.M31 * saved.M12 + local.M32 * saved.M22 + saved.M32,
            }
        };
        unsafe {
            let mut saved_xf = Matrix3x2::identity();
            self.dc.GetTransform(&mut saved_xf);
            if color.a > 0.45
                && (color.r + color.g + color.b) > 1.75
                && self.is_point_on_live_glass(cx, cy)
            {
                let sh_xf = compose_at(cx, cy + 1.0, &saved_xf);
                self.dc.SetTransform(&sh_xf);
                self.draw_icon_geom(
                    icon,
                    RectF::new(rect.x, rect.y + 1.0, rect.w, rect.h),
                    Color::rgba(0, 0, 0, 0.45 * color.a),
                );
            }
            let xf = compose_at(cx, cy, &saved_xf);
            self.dc.SetTransform(&xf);
            self.draw_icon_geom(icon, rect, color);
            self.dc.SetTransform(&saved_xf);
        }
    }

    pub fn push_clip(&self, r: RectF) {
        unsafe {
            self.dc
                .PushAxisAlignedClip(&to_d2d_rect(r), D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
        }
    }

    pub fn pop_clip(&self) {
        unsafe {
            self.dc.PopAxisAlignedClip();
        }
    }

    #[inline]
    pub(in crate::d2d_renderer) fn brush(&self, color: Color) -> &ID2D1SolidColorBrush {
        unsafe {
            self.solid_brush.SetColor(&to_d2d_color(color));
        }
        &self.solid_brush
    }

    pub fn fill_rect(&self, r: RectF, color: Color) {
        if r.w <= 0.0 || r.h <= 0.0 || color.a <= 0.001 {
            return;
        }
        unsafe {
            self.dc.FillRectangle(&to_d2d_rect(r), self.brush(color));
        }
    }

    pub fn fill_rounded_rect(&self, r: RectF, radius: f32, color: Color) {
        if !r.w.is_finite() || !r.h.is_finite() || r.w <= 0.0 || r.h <= 0.0 || color.a <= 0.001 {
            return;
        }
        let rad = squircle::clamp_continuous_radius(r.w, r.h, radius);
        unsafe {
            if rad <= 0.25 {
                self.dc.FillRectangle(&to_d2d_rect(r), self.brush(color));
                return;
            }
            if squircle::is_exact_circle_rect(r.w, r.h, rad) {
                let el = D2D1_ELLIPSE {
                    point: pt2(r.x + r.w * 0.5, r.y + r.h * 0.5),
                    radiusX: r.w * 0.5,
                    radiusY: r.h * 0.5,
                };
                self.dc.FillEllipse(&el, self.brush(color));
                return;
            }
            let Some((unit_geom, qw, qh)) =
                self.get_or_create_unit_squircle_geometry(r.w, r.h, rad)
            else {
                return;
            };
            let mut saved_xf = Matrix3x2::identity();
            self.dc.GetTransform(&mut saved_xf);
            let local_xf = squircle::unit_squircle_to_rect_matrix(r, qw, qh);
            let composed = mat3x2_mul(&local_xf, &saved_xf);
            self.dc.SetTransform(&composed);
            self.dc.FillGeometry(&unit_geom, self.brush(color), None);
            self.dc.SetTransform(&saved_xf);
        }
    }

    pub fn stroke_rounded_rect(&self, r: RectF, radius: f32, color: Color, width: f32) {
        if !r.w.is_finite()
            || !r.h.is_finite()
            || r.w <= 0.0
            || r.h <= 0.0
            || color.a <= 0.001
            || width <= 0.0
        {
            return;
        }
        let rad = squircle::clamp_continuous_radius(r.w, r.h, radius);
        unsafe {
            if rad <= 0.25 {
                self.dc
                    .DrawRectangle(&to_d2d_rect(r), self.brush(color), width, &self.round_stroke);
                return;
            }
            if squircle::is_exact_circle_rect(r.w, r.h, rad) {
                let el = D2D1_ELLIPSE {
                    point: pt2(r.x + r.w * 0.5, r.y + r.h * 0.5),
                    radiusX: r.w * 0.5,
                    radiusY: r.h * 0.5,
                };
                self.dc
                    .DrawEllipse(&el, self.brush(color), width, &self.round_stroke);
                return;
            }
            let Some((unit_geom, qw, qh)) =
                self.get_or_create_unit_squircle_geometry(r.w, r.h, rad)
            else {
                return;
            };
            let mut saved_xf = Matrix3x2::identity();
            self.dc.GetTransform(&mut saved_xf);
            let local_xf = squircle::unit_squircle_to_rect_matrix(r, qw, qh);
            let composed = mat3x2_mul(&local_xf, &saved_xf);
            self.dc.SetTransform(&composed);
            self.dc
                .DrawGeometry(&unit_geom, self.brush(color), width, &self.round_stroke);
            self.dc.SetTransform(&saved_xf);
        }
    }

    /// Fills a continuous-curvature rounded rectangle with independent corner radii `[tl, tr, br, bl]`.
    pub fn fill_asymmetric_rounded_rect(&self, r: RectF, radii: [f32; 4], color: Color) {
        if !r.w.is_finite() || !r.h.is_finite() || r.w <= 0.0 || r.h <= 0.0 || color.a <= 0.001 {
            return;
        }
        let rad = squircle::clamp_asymmetric_radii(r.w, r.h, radii);
        let max_r = rad[0].max(rad[1]).max(rad[2]).max(rad[3]);
        let min_r = rad[0].min(rad[1]).min(rad[2]).min(rad[3]);
        if max_r <= 0.25 {
            self.fill_rect(r, color);
            return;
        }
        if (max_r - min_r) <= 0.125 {
            self.fill_rounded_rect(r, rad[0], color);
            return;
        }
        let Some((unit_geom, qw, qh)) =
            self.get_or_create_unit_asymmetric_squircle_geometry(r.w, r.h, rad)
        else {
            return;
        };
        unsafe {
            let mut saved_xf = Matrix3x2::identity();
            self.dc.GetTransform(&mut saved_xf);
            let local_xf = squircle::unit_squircle_to_rect_matrix(r, qw, qh);
            let composed = mat3x2_mul(&local_xf, &saved_xf);
            self.dc.SetTransform(&composed);
            self.dc.FillGeometry(&unit_geom, self.brush(color), None);
            self.dc.SetTransform(&saved_xf);
        }
    }

    /// Strokes a continuous-curvature rounded rectangle with independent corner radii `[tl, tr, br, bl]`.
    pub fn stroke_asymmetric_rounded_rect(
        &self,
        r: RectF,
        radii: [f32; 4],
        color: Color,
        width: f32,
    ) {
        if !r.w.is_finite()
            || !r.h.is_finite()
            || r.w <= 0.0
            || r.h <= 0.0
            || color.a <= 0.001
            || width <= 0.0
        {
            return;
        }
        let rad = squircle::clamp_asymmetric_radii(r.w, r.h, radii);
        let max_r = rad[0].max(rad[1]).max(rad[2]).max(rad[3]);
        let min_r = rad[0].min(rad[1]).min(rad[2]).min(rad[3]);
        if max_r <= 0.25 {
            unsafe {
                self.dc
                    .DrawRectangle(&to_d2d_rect(r), self.brush(color), width, &self.round_stroke);
            }
            return;
        }
        if (max_r - min_r) <= 0.125 {
            self.stroke_rounded_rect(r, rad[0], color, width);
            return;
        }
        let Some((unit_geom, qw, qh)) =
            self.get_or_create_unit_asymmetric_squircle_geometry(r.w, r.h, rad)
        else {
            return;
        };
        unsafe {
            let mut saved_xf = Matrix3x2::identity();
            self.dc.GetTransform(&mut saved_xf);
            let local_xf = squircle::unit_squircle_to_rect_matrix(r, qw, qh);
            let composed = mat3x2_mul(&local_xf, &saved_xf);
            self.dc.SetTransform(&composed);
            self.dc
                .DrawGeometry(&unit_geom, self.brush(color), width, &self.round_stroke);
            self.dc.SetTransform(&saved_xf);
        }
    }

    pub fn fill_circle(&self, cx: f32, cy: f32, radius: f32, color: Color) {
        if radius <= 0.0 || color.a <= 0.001 {
            return;
        }
        let el = D2D1_ELLIPSE {
            point: pt2(cx, cy),
            radiusX: radius,
            radiusY: radius,
        };
        unsafe {
            self.dc.FillEllipse(&el, self.brush(color));
        }
    }

    pub fn stroke_circle(&self, cx: f32, cy: f32, radius: f32, color: Color, width: f32) {
        if radius <= 0.0 || color.a <= 0.001 {
            return;
        }
        let el = D2D1_ELLIPSE {
            point: pt2(cx, cy),
            radiusX: radius,
            radiusY: radius,
        };
        unsafe {
            self.dc
                .DrawEllipse(&el, self.brush(color), width, &self.round_stroke);
        }
    }

    pub fn draw_line(&self, x0: f32, y0: f32, x1: f32, y1: f32, color: Color, width: f32) {
        if color.a <= 0.001 {
            return;
        }
        unsafe {
            self.dc.DrawLine(
                pt2(x0, y0),
                pt2(x1, y1),
                self.brush(color),
                width,
                &self.round_stroke,
            );
        }
    }

    pub fn draw_polyline(&self, pts: &[(f32, f32)], color: Color, width: f32, closed: bool) {
        if pts.len() < 2 || color.a <= 0.001 {
            return;
        }
        unsafe {
            let Ok(geom) = self.d2d_factory.CreatePathGeometry() else {
                return;
            };
            let Ok(sink) = geom.Open() else {
                return;
            };
            sink.BeginFigure(pt2(pts[0].0, pts[0].1), D2D1_FIGURE_BEGIN_HOLLOW);
            for &(x, y) in &pts[1..] {
                sink.AddLine(pt2(x, y));
            }
            sink.EndFigure(if closed {
                D2D1_FIGURE_END_CLOSED
            } else {
                D2D1_FIGURE_END_OPEN
            });
            if sink.Close().is_ok() {
                self.dc
                    .DrawGeometry(&geom, self.brush(color), width, &self.round_stroke);
            }
        }
    }

    pub fn fill_polygon(&self, pts: &[(f32, f32)], color: Color) {
        if pts.len() < 3 || color.a <= 0.001 {
            return;
        }
        unsafe {
            let Ok(geom) = self.d2d_factory.CreatePathGeometry() else {
                return;
            };
            let Ok(sink) = geom.Open() else {
                return;
            };
            sink.BeginFigure(pt2(pts[0].0, pts[0].1), D2D1_FIGURE_BEGIN_FILLED);
            for &(x, y) in &pts[1..] {
                sink.AddLine(pt2(x, y));
            }
            sink.EndFigure(D2D1_FIGURE_END_CLOSED);
            if sink.Close().is_ok() {
                self.dc.FillGeometry(&geom, self.brush(color), None);
            }
        }
    }

    pub(in crate::d2d_renderer) fn get_or_create_linear_grad_2stop(
        &self,
        x0: f32,
        y0: f32,
        x1: f32,
        y1: f32,
        c0: Color,
        c1: Color,
    ) -> Option<ID2D1LinearGradientBrush> {
        let q_ch = |v: f32| -> u8 { (v.clamp(0.0, 1.0) * 255.0).round() as u8 };
        let key = (
            0u8,
            u64::from_le_bytes([
                q_ch(c0.r),
                q_ch(c0.g),
                q_ch(c0.b),
                q_ch(c0.a),
                q_ch(c1.r),
                q_ch(c1.g),
                q_ch(c1.b),
                q_ch(c1.a),
            ]),
        );
        unsafe {
            if let Some(brush) = self.linear_grad_cache.borrow_mut().get_touch(&key).cloned() {
                brush.SetStartPoint(pt2(x0, y0));
                brush.SetEndPoint(pt2(x1, y1));
                return Some(brush);
            }
            let stops = [
                D2D1_GRADIENT_STOP {
                    position: 0.0,
                    color: to_d2d_color(c0),
                },
                D2D1_GRADIENT_STOP {
                    position: 1.0,
                    color: to_d2d_color(c1),
                },
            ];
            let coll = ID2D1RenderTarget::CreateGradientStopCollection(
                &self.dc,
                &stops,
                D2D1_GAMMA_2_2,
                D2D1_EXTEND_MODE_CLAMP,
            )
            .ok()?;
            let props = D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
                startPoint: pt2(x0, y0),
                endPoint: pt2(x1, y1),
            };
            let grad = self.dc.CreateLinearGradientBrush(&props, None, &coll).ok()?;
            self.linear_grad_cache
                .borrow_mut()
                .insert(key, grad.clone(), LINEAR_GRAD_CACHE_CAP);
            Some(grad)
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(in crate::d2d_renderer) fn get_or_create_frontier_glow_grad(
        &self,
        x0: f32,
        y0: f32,
        x1: f32,
        y1: f32,
        body_a: f32,
        peak_a: f32,
        front_a: f32,
        peak_pos: f32,
    ) -> Option<ID2D1LinearGradientBrush> {
        let qa = |a: f32| -> u8 { (a.clamp(0.0, 1.0) * 63.0).round() as u8 };
        let qp = (peak_pos.clamp(0.15, 0.90) * 31.0).round() as u8;
        let bq = qa(body_a);
        let pq = qa(peak_a);
        let fq = qa(front_a);
        let packed: u64 = ((bq as u64) << 24) | ((pq as u64) << 16) | ((fq as u64) << 8) | (qp as u64);
        let key = (1u8, packed);
        unsafe {
            if let Some(brush) = self.linear_grad_cache.borrow_mut().get_touch(&key).cloned() {
                brush.SetStartPoint(pt2(x0, y0));
                brush.SetEndPoint(pt2(x1, y1));
                return Some(brush);
            }
            let ba = (bq as f32) / 63.0;
            let pa = (pq as f32) / 63.0;
            let fa = (fq as f32) / 63.0;
            let mid_a = ba + (pa - ba) * 0.58;
            let t_peak = ((qp as f32) / 31.0).clamp(0.15, 0.90);
            let t_mid = (t_peak * 0.65).clamp(0.05, t_peak - 0.02);
            let stops = [
                D2D1_GRADIENT_STOP {
                    position: 0.0,
                    color: D2D1_COLOR_F { r: 1.0, g: 1.0, b: 1.0, a: ba },
                },
                D2D1_GRADIENT_STOP {
                    position: t_mid,
                    color: D2D1_COLOR_F { r: 1.0, g: 1.0, b: 1.0, a: mid_a },
                },
                D2D1_GRADIENT_STOP {
                    position: t_peak,
                    color: D2D1_COLOR_F { r: 1.0, g: 1.0, b: 1.0, a: pa },
                },
                D2D1_GRADIENT_STOP {
                    position: 1.0,
                    color: D2D1_COLOR_F { r: 1.0, g: 1.0, b: 1.0, a: fa },
                },
            ];
            let coll = ID2D1RenderTarget::CreateGradientStopCollection(
                &self.dc,
                &stops,
                D2D1_GAMMA_2_2,
                D2D1_EXTEND_MODE_CLAMP,
            )
            .ok()?;
            let props = D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
                startPoint: pt2(x0, y0),
                endPoint: pt2(x1, y1),
            };
            let grad = self.dc.CreateLinearGradientBrush(&props, None, &coll).ok()?;
            self.linear_grad_cache
                .borrow_mut()
                .insert(key, grad.clone(), LINEAR_GRAD_CACHE_CAP);
            Some(grad)
        }
    }

    pub fn fill_linear_gradient_rect(
        &self,
        r: RectF,
        radius: f32,
        x0: f32,
        y0: f32,
        x1: f32,
        y1: f32,
        c0: Color,
        c1: Color,
    ) {
        if r.w <= 0.0 || r.h <= 0.0 {
            return;
        }
        let Some(grad) = self.get_or_create_linear_grad_2stop(x0, y0, x1, y1, c0, c1) else {
            return;
        };
        unsafe {
            self.fill_continuous_rounded_rect_with_brush(r, radius, &grad);
        }
    }

    pub fn fill_radial_glow(&self, cx: f32, cy: f32, rx: f32, ry: f32, inner: Color, outer: Color) {
        if rx <= 0.5 || ry <= 0.5 || inner.a <= 0.001 {
            return;
        }
        let q_ch = |v: f32| -> u8 { (v.clamp(0.0, 1.0) * 255.0).round() as u8 };
        let key = u64::from_le_bytes([
            q_ch(inner.r),
            q_ch(inner.g),
            q_ch(inner.b),
            q_ch(inner.a),
            q_ch(outer.r),
            q_ch(outer.g),
            q_ch(outer.b),
            q_ch(outer.a),
        ]);
        unsafe {
            let cached_opt = self.radial_glow_cache.borrow_mut().get_touch(&key).cloned();
            let rad = if let Some(cached) = cached_opt {
                cached.SetCenter(pt2(cx, cy));
                cached.SetRadiusX(rx);
                cached.SetRadiusY(ry);
                cached
            } else {
                // Smooth 5-stop Gaussian falloff eliminates Mach-band concentric rings on dark surfaces.
                const GAUSSIAN_FALLOFF: [(f32, f32); 5] = [
                    (0.00, 1.00),
                    (0.25, 0.82),
                    (0.50, 0.46),
                    (0.75, 0.14),
                    (1.00, 0.00),
                ];
                let stops: [D2D1_GRADIENT_STOP; 5] = std::array::from_fn(|i| {
                    let (pos, w) = GAUSSIAN_FALLOFF[i];
                    let c = Color {
                        r: outer.r + (inner.r - outer.r) * w,
                        g: outer.g + (inner.g - outer.g) * w,
                        b: outer.b + (inner.b - outer.b) * w,
                        a: outer.a + (inner.a - outer.a) * w,
                    };
                    D2D1_GRADIENT_STOP {
                        position: pos,
                        color: to_d2d_color(c),
                    }
                });
                let props = D2D1_RADIAL_GRADIENT_BRUSH_PROPERTIES {
                    center: pt2(cx, cy),
                    gradientOriginOffset: pt2(0.0, 0.0),
                    radiusX: rx,
                    radiusY: ry,
                };
                let created_opt = if self.use_fp16_aurora() {
                    ID2D1DeviceContext::CreateGradientStopCollection(
                        &self.dc,
                        &stops,
                        D2D1_COLOR_SPACE_SRGB,
                        D2D1_COLOR_SPACE_SRGB,
                        D2D1_BUFFER_PRECISION_16BPC_FLOAT,
                        D2D1_EXTEND_MODE_CLAMP,
                        D2D1_COLOR_INTERPOLATION_MODE_PREMULTIPLIED,
                    )
                    .ok()
                    .and_then(|coll| self.dc.CreateRadialGradientBrush(&props, None, &coll).ok())
                } else {
                    None
                }
                .or_else(|| {
                    ID2D1RenderTarget::CreateGradientStopCollection(
                        &self.dc,
                        &stops,
                        D2D1_GAMMA_2_2,
                        D2D1_EXTEND_MODE_CLAMP,
                    )
                    .ok()
                    .and_then(|coll| self.dc.CreateRadialGradientBrush(&props, None, &coll).ok())
                });
                let Some(created) = created_opt else {
                    return;
                };
                self.radial_glow_cache.borrow_mut().insert(
                    key,
                    created.clone(),
                    RADIAL_GLOW_CACHE_CAP,
                );
                created
            };
            let el = D2D1_ELLIPSE {
                point: pt2(cx, cy),
                radiusX: rx,
                radiusY: ry,
            };
            self.dc.FillEllipse(&el, &rad);
        }
    }

    /// Draws a smooth 5-stop Gaussian FP16 radial aurora orb (`color` fading from `alpha` to `0.0`).
    #[inline]
    pub fn fill_aurora_radial_orb(
        &self,
        cx: f32,
        cy: f32,
        rx: f32,
        ry: f32,
        color: Color,
        alpha: f32,
    ) {
        self.fill_radial_glow(cx, cy, rx, ry, color.with_alpha(alpha), color.with_alpha(0.0));
    }

    /// Zero-allocation GPU isometric prism + Cherenkov glow renderer for RBMK-1000 reactor channels.
    /// Uses Direct2D affine `Matrix3x2` transforms over unit `[0,0,1,1]` rectangles + a cached unit radial brush,
    /// eliminating ~840 COM geometry/brush allocations per frame so `反应堆芯` runs at 165–240 Hz!
    #[allow(clippy::too_many_arguments)]
    pub fn draw_iso_reactor_rod(
        &self,
        iso_x: f32,
        iso_y_base: f32,
        lift: f32,
        half_tw: f32,
        half_th: f32,
        wall_h: f32,
        glow_alpha: f32,
        left_col: Color,
        right_col: Color,
        cap_col: Color,
        rim_col: Color,
    ) {
        let iso_y = iso_y_base - lift;
        let unit_rc = D2D_RECT_F {
            left: 0.0,
            top: 0.0,
            right: 1.0,
            bottom: 1.0,
        };
        unsafe {
            let mut saved_xf = Matrix3x2::identity();
            self.dc.GetTransform(&mut saved_xf);

            // 1. Open shaft Cherenkov radiation glow (reuses cached radial brush with brush transform!)
            if glow_alpha > 0.01 {
                if let Some(ref cb) = self.cherenkov_brush {
                    let gx = half_tw * 1.35;
                    let gy = half_th * 1.35;
                    cb.SetOpacity(glow_alpha.clamp(0.0, 1.0));
                    cb.SetTransform(&Matrix3x2 {
                        M11: gx,
                        M12: 0.0,
                        M21: 0.0,
                        M22: gy,
                        M31: iso_x,
                        M32: iso_y_base,
                    });
                    let el = D2D1_ELLIPSE {
                        point: pt2(iso_x, iso_y_base),
                        radiusX: gx,
                        radiusY: gy,
                    };
                    self.dc.FillEllipse(&el, cb);
                }
            }

            // 2. Left 3D extruded wall: (0,0)->left, (1,0)->bottom, (1,1)->bottom_low, (0,1)->left_low
            let left_xf = mat3x2_mul(
                &Matrix3x2 {
                    M11: half_tw,
                    M12: half_th,
                    M21: 0.0,
                    M22: wall_h,
                    M31: iso_x - half_tw,
                    M32: iso_y,
                },
                &saved_xf,
            );
            self.dc.SetTransform(&left_xf);
            self.dc.FillRectangle(&unit_rc, self.brush(left_col));

            // 3. Right 3D extruded wall: (0,0)->bottom, (1,0)->right, (1,1)->right_low, (0,1)->bottom_low
            let right_xf = mat3x2_mul(
                &Matrix3x2 {
                    M11: half_tw,
                    M12: -half_th,
                    M21: 0.0,
                    M22: wall_h,
                    M31: iso_x,
                    M32: iso_y + half_th,
                },
                &saved_xf,
            );
            self.dc.SetTransform(&right_xf);
            self.dc.FillRectangle(&unit_rc, self.brush(right_col));

            // 4. Top steel rhombus cap + specular rim: (0,0)->top, (1,0)->right, (0,1)->left, (1,1)->bottom
            let cap_xf = mat3x2_mul(
                &Matrix3x2 {
                    M11: half_tw,
                    M12: half_th,
                    M21: -half_tw,
                    M22: half_th,
                    M31: iso_x,
                    M32: iso_y - half_th,
                },
                &saved_xf,
            );
            self.dc.SetTransform(&cap_xf);
            self.dc.FillRectangle(&unit_rc, self.brush(cap_col));
            let rim_unit_w = (0.85 / half_tw.hypot(half_th).max(1.0)).clamp(0.02, 0.12);
            self.dc
                .DrawRectangle(&unit_rc, self.brush(rim_col), rim_unit_w, &self.round_stroke);

            // 5. Restore prior transform & draw center stainless plug socket
            self.dc.SetTransform(&saved_xf);
            let plug = D2D1_ELLIPSE {
                point: pt2(iso_x, iso_y),
                radiusX: half_th * 0.24,
                radiusY: half_th * 0.24,
            };
            self.dc
                .FillEllipse(&plug, self.brush(Color::rgba(16, 20, 26, 0.65)));
        }
    }

    /// Zero-allocation GPU isometric 3D luminescent cuboid renderer for the default Reactor Matrix Core
    /// (`media_1794910079586_825fccbd.jpg` — crisp dark grid grooves, warm-lit left face, deep-shaded right face,
    /// glowing violet/magenta/peach/gold top bevel!).
    #[allow(clippy::too_many_arguments)]
    pub fn draw_iso_matrix_cuboid(
        &self,
        iso_x: f32,
        iso_y_base: f32,
        height: f32,
        half_tw: f32,
        half_th: f32,
        left_col: Color,
        right_col: Color,
        top_col: Color,
        bevel_col: Color,
    ) {
        let iso_y = iso_y_base - height;
        let wall_h = height + 3.2;
        let unit_rc = D2D_RECT_F {
            left: 0.0,
            top: 0.0,
            right: 1.0,
            bottom: 1.0,
        };
        unsafe {
            let mut saved_xf = Matrix3x2::identity();
            self.dc.GetTransform(&mut saved_xf);

            // 1. Left extruded vertical wall
            let left_xf = mat3x2_mul(
                &Matrix3x2 {
                    M11: half_tw,
                    M12: half_th,
                    M21: 0.0,
                    M22: wall_h,
                    M31: iso_x - half_tw,
                    M32: iso_y,
                },
                &saved_xf,
            );
            self.dc.SetTransform(&left_xf);
            self.dc.FillRectangle(&unit_rc, self.brush(left_col));

            // 2. Right extruded vertical wall
            let right_xf = mat3x2_mul(
                &Matrix3x2 {
                    M11: half_tw,
                    M12: -half_th,
                    M21: 0.0,
                    M22: wall_h,
                    M31: iso_x,
                    M32: iso_y + half_th,
                },
                &saved_xf,
            );
            self.dc.SetTransform(&right_xf);
            self.dc.FillRectangle(&unit_rc, self.brush(right_col));

            // 3. Top rhombus cap + luminous inner bevel outline
            let top_xf = mat3x2_mul(
                &Matrix3x2 {
                    M11: half_tw,
                    M12: half_th,
                    M21: -half_tw,
                    M22: half_th,
                    M31: iso_x,
                    M32: iso_y - half_th,
                },
                &saved_xf,
            );
            self.dc.SetTransform(&top_xf);
            self.dc.FillRectangle(&unit_rc, self.brush(top_col));
            if bevel_col.a > 0.08 {
                let inset_rc = D2D_RECT_F {
                    left: 0.04,
                    top: 0.04,
                    right: 0.96,
                    bottom: 0.96,
                };
                let rim_w = (0.95 / half_tw.hypot(half_th).max(1.0)).clamp(0.03, 0.14);
                self.dc
                    .DrawRectangle(&inset_rc, self.brush(bevel_col), rim_w, None);
            }
            self.dc.SetTransform(&saved_xf);
        }
    }

    /// Builds a Direct2D 5×4 Rec.709 color vibrancy matrix (saturation boost + gentle contrast + lift)
    /// matching Apple iOS 26 / macOS Tahoe Liquid Glass optical saturation so colors under frosted glass
    /// glow richly instead of washing out to muddy gray.
    #[inline]
    pub fn build_glass_vibrancy_matrix(saturation: f32, contrast: f32, lift: f32) -> [f32; 20] {
        let s = saturation.clamp(0.5, 2.2);
        let c = contrast.clamp(0.8, 1.4);
        let l = lift.clamp(-0.2, 0.25);
        let inv_s = 1.0 - s;
        let sr = inv_s * 0.2126 * c;
        let sg = inv_s * 0.7152 * c;
        let sb = inv_s * 0.0722 * c;
        let sc = s * c;
        [
            sr + sc, sr,      sr,      0.0,
            sg,      sg + sc, sg,      0.0,
            sb,      sb,      sb + sc, 0.0,
            0.0,     0.0,     0.0,     1.0,
            l,       l,       l,       0.0,
        ]
    }

    /// Builds a Direct2D 5×4 Rec.709 vibrancy matrix with the dark contrast veil
    /// (`Color::rgba(7, 7, 12, veil_alpha)`) folded directly into the FP16 color transform so
    /// Lyrics aurora backgrounds never require a post-quantization 8-bit translucent veil pass.
    #[inline]
    pub fn build_aurora_vibrancy_veil_matrix(
        saturation: f32,
        contrast: f32,
        lift: f32,
        veil_alpha: f32,
    ) -> [f32; 20] {
        let mut m = Self::build_glass_vibrancy_matrix(saturation, contrast, lift);
        let va = veil_alpha.clamp(0.0, 1.0);
        let inv = 1.0 - va;
        for row in 0..3 {
            for col in 0..3 {
                m[row * 4 + col] *= inv;
            }
        }
        m[16] = m[16] * inv + (7.0 / 255.0) * va;
        m[17] = m[17] * inv + (7.0 / 255.0) * va;
        m[18] = m[18] * inv + (12.0 / 255.0) * va;
        m
    }

    /// Steps all active Liquid Glass hover/press elastic springs & cursor caustic tracking.
    /// Call once per frame before drawing; settles cleanly to exact targets for 0% idle CPU.
    pub fn step_glass_animations(&mut self, dt: f32) {
        let cur_frame = self.frame_counter;
        let mut map = self.glass_anim_states.borrow_mut();
        map.retain(|_, st| cur_frame.saturating_sub(st.last_frame) <= 180);
        for st in map.values_mut() {
            // If a button wasn't drawn in recent frames, relax smoothly back to idle
            if cur_frame.saturating_sub(st.last_frame) > 1 {
                st.hover_target = 0.0;
                st.press_target = 0.0;
                st.scale_target = 1.0;
            }
            step_glass_spring_state(st, dt);
        }
    }

    /// Returns `true` while any Liquid Glass hover/press spring is actively moving; returns `false`
    /// as soon as springs settle so the app drops immediately to 0% idle CPU.
    pub fn has_active_glass_motion(&self) -> bool {
        let cur_frame = self.frame_counter;
        let map = self.glass_anim_states.borrow();
        map.values().any(|st| {
            cur_frame.saturating_sub(st.last_frame) <= 4
                && ((st.hover_t - st.hover_target).abs() >= 0.001
                    || (st.press_t - st.press_target).abs() >= 0.001
                    || (st.scale - st.scale_target).abs() >= 0.0005
                    || st.scale_vel.abs() >= 0.005)
        })
    }

    /// Updates targets and returns the current animated `(scale, hover_t, press_t, (caustic_x, caustic_y))`
    /// for a Liquid Glass interactive surface.
    pub(in crate::d2d_renderer) fn sample_glass_anim(
        &self,
        rect: RectF,
        hovered: bool,
        pressed: bool,
        mouse_pos: (f32, f32),
    ) -> (f32, f32, f32, (f32, f32)) {
        let key = glass_anim_key(rect);
        let mut map = self.glass_anim_states.borrow_mut();
        if map.len() > 64 {
            let cur_f = self.frame_counter;
            map.retain(|_, v| cur_f.saturating_sub(v.last_frame) <= 60);
        }
        let is_frosted = self.surface_style == UiSurfaceStyle::FrostedGlass;
        let caustic_in = if is_frosted {
            (rect.center_x(), rect.center_y())
        } else {
            mouse_pos
        };
        let st = map.entry(key).or_insert(GlassAnimState {
            hover_t: 0.0,
            hover_target: 0.0,
            press_t: 0.0,
            press_target: 0.0,
            scale: 1.0,
            scale_vel: 0.0,
            scale_target: 1.0,
            caustic_x: caustic_in.0,
            caustic_y: caustic_in.1,
            caustic_target_x: caustic_in.0,
            caustic_target_y: caustic_in.1,
            last_frame: self.frame_counter,
        });
        st.hover_target = if hovered { 1.0 } else { 0.0 };
        st.press_target = if pressed && hovered { 1.0 } else { 0.0 };
        st.scale_target = if pressed && hovered {
            0.945
        } else if hovered {
            1.045
        } else {
            1.0
        };
        if is_frosted {
            st.caustic_x = caustic_in.0;
            st.caustic_y = caustic_in.1;
            st.caustic_target_x = caustic_in.0;
            st.caustic_target_y = caustic_in.1;
        } else {
            st.caustic_target_x = mouse_pos.0;
            st.caustic_target_y = mouse_pos.1;
        }
        st.last_frame = self.frame_counter;
        (st.scale, st.hover_t, st.press_t, (st.caustic_x, st.caustic_y))
    }

    #[inline]
    pub(in crate::d2d_renderer) fn record_live_glass_rect(&self, r: RectF) {
        if self.surface_style == UiSurfaceStyle::FrostedGlass {
            return;
        }
        let mut rects = self.last_glass_surface_rects.borrow_mut();
        if rects.len() < 48 {
            rects.push(r);
        }
    }

    #[inline]
    pub(in crate::d2d_renderer) fn is_point_on_live_glass(&self, px: f32, py: f32) -> bool {
        if self.surface_style == UiSurfaceStyle::FrostedGlass {
            return false;
        }
        let rects = self.last_glass_surface_rects.borrow();
        rects.iter().any(|r| r.contains(px, py))
    }

    #[inline]
    pub fn set_light_mode(&mut self, light: bool) {
        self.light_mode = light;
    }

    #[inline]
    pub fn is_light_mode(&self) -> bool {
        self.light_mode
    }

    /// Draws authentic iPadOS 26 strictly VERTICAL top-to-bottom specular rim highlights
    /// (`top 0.44 -> sides 0.06 -> bottom 0.34`, brightening smoothly on hover to `0.58 / 0.46`)
    /// plus a razor-thin inner top gleam & subtle bottom internal bounce with ZERO per-frame COM alloc!
    pub(in crate::d2d_renderer) fn draw_vertical_glass_rim(
        &self,
        r: RectF,
        rad: f32,
        hover_t: f32,
        opacity_mul: f32,
        dark_sep_alpha: f32,
    ) {
        let op = opacity_mul.clamp(0.0, 1.5);
        let ht = hover_t.clamp(0.0, 1.0);
        if self.light_mode {
            // Light Mode: subtle cool slate outer hairline + crisp 1px specular white inner rim
            let sep_a = ((dark_sep_alpha.clamp(0.06, 0.085) + ht * 0.03) * op.min(1.0)).clamp(0.0, 0.14);
            if sep_a > 0.005 {
                self.stroke_rounded_rect(r, rad, Theme::LIGHT_HAIRLINE_INK.with_alpha(sep_a), 1.0);
            }
            let ir = r.inset(1.0, 1.0);
            if ir.w > 6.0 && ir.h > 6.0 {
                let irad = (rad - 1.0).max(0.0);
                let inner_a = ((0.84 + ht * 0.12) * op.min(1.0)).clamp(0.0, 0.96);
                if inner_a > 0.005 {
                    self.stroke_rounded_rect(
                        ir,
                        irad,
                        Color::rgba(255, 255, 255, inner_a),
                        1.0,
                    );
                }
            }
            return;
        }
        // Subtle outer hairline dark separation keeps crystal capsules distinct over white covers
        if dark_sep_alpha > 0.005 {
            self.stroke_rounded_rect(
                r.inset(-0.45, -0.45),
                (rad + 0.45).min(r.h * 0.5 + 0.45),
                Color::rgba(0, 0, 0, dark_sep_alpha),
                0.85,
            );
        }
        unsafe {
            // Strictly VERTICAL top-to-bottom specular highlights (`|nrm.y|` driven, quiet sides!)
            let cx = r.center_x();
            let top_pt = pt2(cx, r.y);
            let bot_pt = pt2(cx, r.bottom());
            let stroke_w = 1.02 + ht * 0.14;
            if let Some(ref base_rim) = self.glass_vrim_brush {
                base_rim.SetStartPoint(top_pt);
                base_rim.SetEndPoint(bot_pt);
                base_rim.SetOpacity(((1.0 - ht) * op).clamp(0.0, 1.0));
                if (1.0 - ht) * op > 0.01 {
                    self.stroke_continuous_rounded_rect_with_brush(r, rad, base_rim, stroke_w);
                }
            }
            if ht > 0.01 {
                if let Some(ref hov_rim) = self.glass_vrim_hover_brush {
                    hov_rim.SetStartPoint(top_pt);
                    hov_rim.SetEndPoint(bot_pt);
                    hov_rim.SetOpacity((ht * op).clamp(0.0, 1.0));
                    self.stroke_continuous_rounded_rect_with_brush(r, rad, hov_rim, stroke_w);
                }
            }
            // Razor-thin inner top gleam + subtle bottom internal reflection (zero heavy white bar!)
            let ir = r.inset(1.0, 1.0);
            if ir.w > 8.0 && ir.h > 8.0 {
                if let Some(ref gleam) = self.glass_inner_gleam_brush {
                    gleam.SetStartPoint(pt2(ir.center_x(), ir.y));
                    gleam.SetEndPoint(pt2(ir.center_x(), ir.bottom()));
                    gleam.SetOpacity(((0.85 + ht * 0.25) * op).clamp(0.0, 1.0));
                    let irad = (rad - 1.0).max(0.0);
                    self.stroke_continuous_rounded_rect_with_brush(ir, irad, gleam, 0.80);
                }
            }
        }
    }

    /// Draws a crisp vector audio quality tier icon (Lossless / Hi-Res Lossless / Dolby Atmos)
    /// supporting multiple selectable styles (`Wave` / `Badge` / `Diamond` / `Minimal`).
    pub fn draw_quality_tier_icon(
        &mut self,
        rect: RectF,
        tier: AudioQualityTier,
        style: QualityIconStyle,
        color: Color,
        hires_gold: bool,
    ) {
        if !rect.w.is_finite() || !rect.h.is_finite() || rect.w < 6.0 || rect.h < 6.0 {
            return;
        }
        let op = color.a.clamp(0.0, 1.0);
        if op <= 0.002 {
            return;
        }
        let hires = tier == AudioQualityTier::HiResLossless;
        let gold = Color::rgb(245, 222, 147).with_alpha(op);
        let ink = if hires && hires_gold { gold } else { color };
        let cx = rect.center_x();
        let cy = rect.center_y();
        let s = rect.w.min(rect.h);

        if tier == AudioQualityTier::DolbyAtmos {
            let r_box = RectF::new(cx - s * 0.56, cy - s * 0.42, s * 1.12, s * 0.84);
            self.stroke_rounded_rect(r_box, s * 0.20, ink.with_alpha(op * 0.85), 1.1);
            self.draw_text_raw(
                "DA",
                r_box,
                (s * 0.50).clamp(6.8, 12.0),
                700,
                ink,
                TextAlign::Center,
                true,
                false,
            );
            return;
        }

        match style {
            QualityIconStyle::Wave => {
                self.fill_cached_icon_geom(IconGeomKind::HiResWaveMark, cx, cy, s * 0.50, ink);
                if hires {
                    let dot_r = (s * 0.11).clamp(1.1, 2.2);
                    self.fill_circle(rect.right() - dot_r * 1.2, rect.y + dot_r * 1.3, dot_r, ink);
                }
            }
            QualityIconStyle::Badge => {
                let bw = (rect.w * 1.02).max(s * 1.32);
                let bh = (s * 0.92).max(10.0);
                let pill = RectF::new(cx - bw * 0.5, cy - bh * 0.5, bw, bh);
                let rad = (bh * 0.34).clamp(2.5, 5.0);
                let fill = if hires && hires_gold {
                    Color::rgba(245, 222, 147, 0.16 * op)
                } else {
                    ink.with_alpha(0.12 * op)
                };
                self.fill_rounded_rect(pill, rad, fill);
                self.stroke_rounded_rect(pill, rad, ink.with_alpha(0.86 * op), 1.1);
                let tag = if hires { "HR" } else { "SQ" };
                self.draw_text_raw(
                    tag,
                    pill,
                    (bh * 0.58).clamp(7.0, 12.0),
                    700,
                    ink,
                    TextAlign::Center,
                    true,
                    false,
                );
            }
            QualityIconStyle::Diamond => {
                let r = s * 0.40;
                let top = (cx, cy - r);
                let right = (cx + r * 0.92, cy);
                let bot = (cx, cy + r);
                let left = (cx - r * 0.92, cy);
                let sw = (s * 0.105).clamp(1.1, 1.8);
                self.draw_line(top.0, top.1, right.0, right.1, ink, sw);
                self.draw_line(right.0, right.1, bot.0, bot.1, ink, sw);
                self.draw_line(bot.0, bot.1, left.0, left.1, ink, sw);
                self.draw_line(left.0, left.1, top.0, top.1, ink, sw);
                if hires {
                    let ir = r * 0.44;
                    self.draw_line(cx, cy - ir, cx + ir, cy, ink, sw * 0.85);
                    self.draw_line(cx + ir, cy, cx, cy + ir, ink, sw * 0.85);
                    self.draw_line(cx, cy + ir, cx - ir, cy, ink, sw * 0.85);
                    self.draw_line(cx - ir, cy, cx, cy - ir, ink, sw * 0.85);
                } else {
                    self.fill_circle(cx, cy, (r * 0.26).clamp(1.2, 2.8), ink);
                }
            }
            QualityIconStyle::Minimal => {
                let outer = s * 0.40;
                let sw = (s * 0.105).clamp(1.1, 1.8);
                self.stroke_circle(cx, cy, outer, ink, sw);
                if hires {
                    self.stroke_circle(cx, cy, outer * 0.62, ink.with_alpha(0.76 * op), sw * 0.82);
                    self.fill_circle(cx, cy, (outer * 0.24).clamp(1.2, 2.6), ink);
                } else {
                    self.fill_circle(cx, cy, (outer * 0.34).clamp(1.4, 3.2), ink);
                }
            }
        }
    }

    /// Draws the unified frosted pill audio quality badge shared by normal and narrow lyrics views.
    /// Constrains width strictly inside `slot` so adjacent timestamps never collide.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_unified_audio_quality_badge(
        &mut self,
        slot: RectF,
        tier: AudioQualityTier,
        icon_style: Option<QualityIconStyle>,
        cfg: AudioQualityBadgeConfig,
        text: &str,
        alpha: f32,
    ) -> Option<RectF> {
        let op = alpha.clamp(0.0, 1.0);
        if op <= 0.01 || slot.w < 22.0 || slot.h < 12.0 {
            return None;
        }
        let eff_icon = if cfg.show_icon { icon_style } else { None };
        let has_text = !text.trim().is_empty();
        if eff_icon.is_none() && !has_text {
            return None;
        }
        let hires_accent_gold = tier == AudioQualityTier::HiResLossless && cfg.hires_icon_gold;
        let fill_a = (cfg.fill_opacity_pct.min(80) as f32) / 100.0;
        let has_capsule = cfg.show_border || fill_a > 0.005;
        let pill_h = (slot.h.min(22.0)).clamp(17.0, 22.0);
        let mut font_sz = (pill_h * 0.55).clamp(10.2, 11.6);
        let icon_h = (pill_h * 0.66).clamp(11.0, 14.0);
        let icon_w = match eff_icon {
            Some(QualityIconStyle::Wave) => icon_h * 1.44,
            Some(QualityIconStyle::Badge) => icon_h * 1.52,
            Some(QualityIconStyle::Diamond | QualityIconStyle::Minimal) => icon_h * 1.04,
            None => 0.0,
        };
        let mut pad_x = if has_capsule {
            if has_text { 8.0 } else { 6.5 }
        } else {
            2.5
        };
        let mut gap = if icon_w > 0.0 && has_text { 4.8 } else { 0.0 };
        let max_pill_w = slot.w.max(22.0);
        let mut raw_tw = if has_text {
            self.measure_single_line_text_width(text, font_sz, 600)
        } else {
            0.0
        };
        let mut ideal_w = pad_x * 2.0 + icon_w + gap + raw_tw;
        if has_text && ideal_w > max_pill_w {
            pad_x = if has_capsule { 6.0 } else { 1.5 };
            gap = if icon_w > 0.0 { 3.6 } else { 0.0 };
            let avail_tw = (max_pill_w - pad_x * 2.0 - icon_w - gap).max(16.0);
            let shrink = (avail_tw / raw_tw.max(1.0)).clamp(0.80, 1.0);
            font_sz = (font_sz * shrink).clamp(9.4, 11.6);
            raw_tw = self.measure_single_line_text_width(text, font_sz, 600);
            ideal_w = pad_x * 2.0 + icon_w + gap + raw_tw;
        }
        let pill_w = ideal_w.min(max_pill_w);
        let pill = RectF::new(
            slot.center_x() - pill_w * 0.5,
            slot.center_y() - pill_h * 0.5,
            pill_w,
            pill_h,
        );
        let radius = pill_h * 0.5;
        let tint_base = match cfg.fill_color {
            QualityBadgeFillColor::Auto => {
                if hires_accent_gold {
                    Color::rgb(245, 222, 147)
                } else {
                    Color::rgb(255, 255, 255)
                }
            }
            QualityBadgeFillColor::White => Color::rgb(255, 255, 255),
            QualityBadgeFillColor::Gold => Color::rgb(245, 222, 147),
            QualityBadgeFillColor::Accent => Theme::accent(),
            QualityBadgeFillColor::Cyan => Color::rgb(100, 210, 255),
            QualityBadgeFillColor::Dark => Color::rgb(18, 20, 28),
        };
        let text_col = if hires_accent_gold {
            Color::rgba(255, 245, 214, 0.92 * op)
        } else {
            Color::rgba(255, 255, 255, 0.86 * op)
        };
        if fill_a > 0.005 {
            self.fill_rounded_rect(pill, radius, tint_base.with_alpha(fill_a * op));
        }
        if cfg.show_border {
            let border_base = if cfg.fill_color == QualityBadgeFillColor::Dark {
                Color::rgb(255, 255, 255)
            } else {
                tint_base
            };
            let border_a = if cfg.fill_color == QualityBadgeFillColor::Auto && hires_accent_gold {
                0.34
            } else {
                0.28
            };
            self.stroke_rounded_rect(
                pill.inset(0.4, 0.4),
                (radius - 0.4).max(1.0),
                border_base.with_alpha(border_a * op),
                0.95,
            );
        }

        let mut cursor_x = pill.x + pad_x;
        if let Some(style) = eff_icon {
            let icon_r = RectF::new(
                cursor_x,
                pill.center_y() - icon_h * 0.5,
                icon_w,
                icon_h,
            );
            self.draw_quality_tier_icon(
                icon_r,
                tier,
                style,
                Color::rgba(255, 255, 255, 0.90 * op),
                cfg.hires_icon_gold,
            );
            cursor_x += icon_w + gap;
        }
        if has_text {
            let text_w = (pill.right() - pad_x - cursor_x).max(0.0);
            if text_w > 6.0 {
                self.draw_text_raw(
                    text,
                    RectF::new(cursor_x, pill.y, text_w, pill.h),
                    font_sz,
                    600,
                    text_col,
                    TextAlign::Left,
                    true,
                    false,
                );
            }
        }
        Some(pill)
    }

    /// Draws the vector Hi-Res Audio badge (`3 parallel calligraphic sine-wave ribbons + "Hi-Res"`):
    /// - `gold_framed == false`: clean borderless monochrome mark + text in `color` for compact inline rows.
    /// - `gold_framed == true`: rounded metallic-gold capsule (`#F5DE93` -> `#D4A94B`) with soft gold
    ///   halo shadow, embossed micro-shadow, and matching metallic-gold wave mark + `Hi-Res` text.
    pub fn draw_hires_badge(&mut self, rect: RectF, gold_framed: bool, color: Color) {
        if !rect.w.is_finite() || !rect.h.is_finite() || rect.w < 14.0 || rect.h < 8.0 {
            return;
        }
        let op = color.a.clamp(0.0, 1.0);
        if op <= 0.002 {
            return;
        }

        const GOLD_TOP: Color = Color::rgb(245, 222, 147); // #F5DE93
        const GOLD_BOT: Color = Color::rgb(212, 169, 75);  // #D4A94B
        const GOLD_HALO: Color = Color::rgb(218, 176, 82);

        let inner = if gold_framed {
            let rad = (rect.h * 0.34).min(rect.w * 0.24).max(3.0);
            let halo_a = (if self.light_mode { 0.14 } else { 0.18 }) * op;
            self.draw_ambient_shadow(
                rect,
                rad,
                GOLD_HALO,
                halo_a,
                0.7,
                (rect.h * 0.16).clamp(2.2, 4.5),
            );
            let interior_bg = if self.light_mode {
                Color::rgba(255, 252, 242, 0.88 * op)
            } else {
                Color::rgba(245, 222, 147, 0.07 * op)
            };
            self.fill_rounded_rect(rect, rad, interior_bg);
            let stroke_w = (rect.h * 0.068).clamp(1.1, 1.6);
            if let Some(border_grad) = self.get_or_create_linear_grad_2stop(
                rect.x,
                rect.y,
                rect.x,
                rect.bottom(),
                GOLD_TOP.with_alpha(op),
                GOLD_BOT.with_alpha(op),
            ) {
                unsafe {
                    self.stroke_continuous_rounded_rect_with_brush(
                        rect,
                        rad,
                        &border_grad,
                        stroke_w,
                    );
                }
            }
            let pad_x = (rect.h * 0.24).clamp(3.5, 10.0);
            let pad_y = (rect.h * 0.13).clamp(1.8, 5.5);
            rect.inset(pad_x, pad_y)
        } else {
            rect
        };
        if inner.w < 10.0 || inner.h < 6.0 {
            return;
        }

        let mut font_sz = (inner.h * 0.78).clamp(8.0, 28.0);
        let mut wave_h = inner.h * 0.84;
        let mut wave_w = wave_h * 1.46;
        let mut gap = (inner.h * 0.22).clamp(2.0, 6.0);
        let raw_tw = self
            .measure_single_line_text_width("Hi-Res", font_sz, 500)
            .max(font_sz * 2.5);
        let raw_total = wave_w + gap + raw_tw;
        let fit = if raw_total > inner.w && raw_total > 1.0 {
            (inner.w / raw_total).clamp(0.45, 1.0)
        } else {
            1.0
        };
        font_sz = (font_sz * fit).max(7.2);
        wave_h *= fit;
        wave_w *= fit;
        gap *= fit;
        let text_w = raw_tw * fit;
        let total_w = wave_w + gap + text_w;

        let start_x = inner.x + ((inner.w - total_w) * 0.5).max(0.0);
        let wave_cx = start_x + wave_w * 0.5;
        let wave_cy = inner.center_y();
        let wave_s = wave_h * 0.56;
        let text_x = start_x + wave_w + gap;
        let text_rect = RectF::new(
            text_x,
            inner.y,
            (inner.right() - text_x + 2.0).max(text_w + 2.0),
            inner.h,
        );

        if !gold_framed {
            self.fill_cached_icon_geom(IconGeomKind::HiResWaveMark, wave_cx, wave_cy, wave_s, color);
            self.draw_text(
                "Hi-Res",
                text_rect,
                font_sz,
                500,
                color,
                TextAlign::Left,
                true,
                false,
            );
            return;
        }

        let sh_dy = (inner.h * 0.045).clamp(0.45, 1.2);
        let sh_col = Color::rgba(
            72,
            48,
            8,
            (if self.light_mode { 0.20 } else { 0.36 }) * op,
        );

        // 1. Subtle embossed shadow + metallic gold gradient fill for the 3-wave mark
        if let Some(geom) = self.get_or_create_icon_geom(IconGeomKind::HiResWaveMark) {
            self.fill_cached_icon_geom(
                IconGeomKind::HiResWaveMark,
                wave_cx,
                wave_cy + sh_dy,
                wave_s,
                sh_col,
            );
            if let Some(wave_grad) = self.get_or_create_linear_grad_2stop(
                0.0,
                -0.94,
                0.0,
                0.94,
                GOLD_TOP.with_alpha(op),
                GOLD_BOT.with_alpha(op),
            ) {
                unsafe {
                    let mut saved_xf = Matrix3x2::identity();
                    self.dc.GetTransform(&mut saved_xf);
                    let xf = Matrix3x2 {
                        M11: wave_s * saved_xf.M11,
                        M12: wave_s * saved_xf.M12,
                        M21: wave_s * saved_xf.M21,
                        M22: wave_s * saved_xf.M22,
                        M31: wave_cx * saved_xf.M11 + wave_cy * saved_xf.M21 + saved_xf.M31,
                        M32: wave_cx * saved_xf.M12 + wave_cy * saved_xf.M22 + saved_xf.M32,
                    };
                    self.dc.SetTransform(&xf);
                    self.dc.FillGeometry(&geom, &wave_grad, None);
                    self.dc.SetTransform(&saved_xf);
                }
            }
        }

        // 2. Subtle embossed shadow + metallic gold gradient fill for crisp "Hi-Res" text
        let size_tenths = (font_sz * 10.0).round().clamp(60.0, 1200.0) as u16;
        let w_q = (text_rect.w * 2.0).round().clamp(2.0, 16_000.0) as u32;
        let h_q = (text_rect.h * 2.0).round().clamp(2.0, 8_000.0) as u32;
        let mut h64: u64 = 0xcbf2_9ce4_8422_2325;
        for &b in b"Hi-Res" {
            h64 ^= b as u64;
            h64 = h64.wrapping_mul(0x0100_0000_01b3);
        }
        let meta_bits: u64 = ((size_tenths as u64) << 48)
            | (500u64 << 32)
            | ((w_q as u64 & 0xFFFF) << 16)
            | (h_q as u64 & 0x0FFF)
            | ((TextAlign::Left as u64) << 12)
            | (1u64 << 14);
        h64 ^= meta_bits;
        h64 = h64.wrapping_mul(0x0100_0000_01b3);

        let cached_layout = self.text_layout_cache.get_touch(&h64).cloned();
        let layout_opt = if let Some(l) = cached_layout {
            Some(l)
        } else if let Some((fmt, _)) =
            self.get_or_create_format(font_sz, 500, TextAlign::Left, true, false, false)
        {
            let utf16: Vec<u16> = "Hi-Res".encode_utf16().collect();
            unsafe {
                self.dwrite
                    .CreateTextLayout(&utf16, &fmt, (w_q as f32) * 0.5, (h_q as f32) * 0.5)
                    .ok()
                    .inspect(|l| {
                        let max_layouts = if self.aggressive_memory_release { 320 } else { 1024 };
                        self.text_layout_cache.insert(h64, l.clone(), max_layouts);
                    })
            }
        } else {
            None
        };

        if let Some(layout) = layout_opt {
            unsafe {
                self.dc.DrawTextLayout(
                    pt2(text_rect.x, text_rect.y + sh_dy),
                    &layout,
                    self.brush(sh_col),
                    D2D1_DRAW_TEXT_OPTIONS_CLIP,
                );
                if let Some(txt_grad) = self.get_or_create_linear_grad_2stop(
                    text_rect.x,
                    inner.y,
                    text_rect.x,
                    inner.bottom(),
                    GOLD_TOP.with_alpha(op),
                    GOLD_BOT.with_alpha(op),
                ) {
                    self.dc.DrawTextLayout(
                        pt2(text_rect.x, text_rect.y),
                        &layout,
                        &txt_grad,
                        D2D1_DRAW_TEXT_OPTIONS_CLIP,
                    );
                } else {
                    self.dc.DrawTextLayout(
                        pt2(text_rect.x, text_rect.y),
                        &layout,
                        self.brush(GOLD_BOT.with_alpha(op)),
                        D2D1_DRAW_TEXT_OPTIONS_CLIP,
                    );
                }
            }
        }
    }

    /// Soft diffused ambient elevation drawn STRICTLY OUTSIDE `rect` using 5 concentric hardware
    /// `ID2D1DeviceContext::DrawRoundedRectangle` bands whose alpha follows a Gaussian
    /// (`peak_a * exp(-k^2 / 2s^2)`), drifting downward by up to `dy`.
    /// Zero COM geometry allocations, zero `squircle_geom_cache` thrashing, zero transform churn,
    /// and strictly exterior so translucent glass interiors are never darkened.
    pub fn draw_ambient_shadow(&self, rect: RectF, radius: f32, color: Color, peak_a: f32, dy: f32, spread: f32) {
        if self.surface_style == UiSurfaceStyle::FrostedGlass {
            return;
        }
        if rect.w <= 2.0 || rect.h <= 2.0 || peak_a <= 0.003 || !peak_a.is_finite() {
            return;
        }
        let spread = spread.clamp(1.5, 24.0);
        let reach = spread * 2.15;
        let dy = dy.clamp(0.0, reach * 0.75);
        let sigma = spread * 0.52;
        let rad = squircle::clamp_continuous_radius(rect.w, rect.h, radius);
        // 5 contiguous radial bands `[d0, d1]` covering `0 .. 2.15 * spread`, reusing the button's
        // single cached unit squircle geometry via affine scaling (0 extra squircle cache builds,
        // 0 COM allocations, 100% continuous-curvature silhouette).
        const BANDS: [(f32, f32); 5] = [
            (0.00, 0.28),
            (0.28, 0.64),
            (0.64, 1.08),
            (1.08, 1.58),
            (1.58, 2.15),
        ];
        unsafe {
            if squircle::is_exact_circle_rect(rect.w, rect.h, rad) {
                for &(f0, f1) in &BANDS {
                    let d0 = f0 * spread;
                    let d1 = f1 * spread;
                    let sw = (d1 - d0).max(0.75);
                    let k_mid = (d0 + d1) * 0.5;
                    let a = peak_a * (-(k_mid * k_mid) / (2.0 * sigma * sigma)).exp();
                    if a < 0.002 {
                        break;
                    }
                    let drift = dy * (k_mid / reach).min(1.0);
                    let el = D2D1_ELLIPSE {
                        point: pt2(rect.x + rect.w * 0.5, rect.y + rect.h * 0.5 + drift * 0.5),
                        radiusX: rect.w * 0.5 + k_mid,
                        radiusY: rect.h * 0.5 + k_mid + drift * 0.5,
                    };
                    self.dc.DrawEllipse(&el, self.brush(color.with_alpha(a)), sw + 0.08, None);
                }
                return;
            }
            if rad <= 0.25 {
                for &(f0, f1) in &BANDS {
                    let d0 = f0 * spread;
                    let d1 = f1 * spread;
                    let sw = (d1 - d0).max(0.75);
                    let k_mid = (d0 + d1) * 0.5;
                    let a = peak_a * (-(k_mid * k_mid) / (2.0 * sigma * sigma)).exp();
                    if a < 0.002 {
                        break;
                    }
                    let drift = dy * (k_mid / reach).min(1.0);
                    let br = RectF::new(
                        rect.x - k_mid,
                        rect.y - k_mid,
                        rect.w + k_mid * 2.0,
                        rect.h + k_mid * 2.0 + drift,
                    );
                    self.dc
                        .DrawRectangle(&to_d2d_rect(br), self.brush(color.with_alpha(a)), sw + 0.08, None);
                }
                return;
            }
            let Some((unit_geom, qw, qh)) =
                self.get_or_create_unit_squircle_geometry(rect.w, rect.h, rad)
            else {
                return;
            };
            let mut saved_xf = Matrix3x2::identity();
            self.dc.GetTransform(&mut saved_xf);
            for &(f0, f1) in &BANDS {
                let d0 = f0 * spread;
                let d1 = f1 * spread;
                let sw = (d1 - d0).max(0.75);
                let k_mid = (d0 + d1) * 0.5;
                let a = peak_a * (-(k_mid * k_mid) / (2.0 * sigma * sigma)).exp();
                if a < 0.002 {
                    break;
                }
                let drift = dy * (k_mid / reach).min(1.0);
                let br = RectF::new(
                    rect.x - k_mid,
                    rect.y - k_mid,
                    rect.w + k_mid * 2.0,
                    rect.h + k_mid * 2.0 + drift,
                );
                let local_xf = squircle::unit_squircle_to_rect_matrix(br, qw, qh);
                let avg_scale = ((local_xf.M11 + local_xf.M22) * 0.5).max(0.25);
                let composed = mat3x2_mul(&local_xf, &saved_xf);
                self.dc.SetTransform(&composed);
                self.dc.DrawGeometry(
                    &unit_geom,
                    self.brush(color.with_alpha(a)),
                    (sw + 0.08) / avg_scale,
                    None,
                );
            }
            self.dc.SetTransform(&saved_xf);
        }
    }

    /// Draws a lightweight floating contact + ambient drop shadow STRICTLY OUTSIDE `rect` using
    /// the button's single cached continuous squircle geometry scaled across 3 exterior bands
    /// (0 COM allocations, 0 `CombineWithGeometry` tessellations, 0 extra squircle cache builds).
    pub(in crate::d2d_renderer) fn draw_exterior_glass_shadow(&self, rect: RectF, radius: f32, close_a: f32, far_a: f32, dy: f32) {
        if self.surface_style == UiSurfaceStyle::FrostedGlass {
            return;
        }
        if rect.w <= 2.0 || rect.h <= 2.0 || (close_a <= 0.005 && far_a <= 0.005) {
            return;
        }
        let rad = squircle::clamp_continuous_radius(rect.w, rect.h, radius);
        let dy_c = if dy.is_finite() { dy.clamp(0.0, 12.0) } else { 1.8 };
        let mut bands = [(0.0f32, 0.0f32, 0.0f32, 0.0f32); 3];
        let mut count = 0usize;
        if far_a > 0.004 {
            bands[count] = (
                6.2,
                3.4,
                (dy_c * 1.65).clamp(0.8, 11.0),
                (far_a * 0.42).clamp(0.0, 0.25),
            );
            count += 1;
            bands[count] = (
                3.1,
                3.2,
                (dy_c * 1.25).clamp(0.6, 8.0),
                far_a.clamp(0.0, 0.45),
            );
            count += 1;
        }
        if close_a > 0.004 {
            bands[count] = (
                0.9,
                1.8,
                (dy_c * 0.55).clamp(0.4, 3.8),
                close_a.clamp(0.0, 0.55),
            );
            count += 1;
        }
        unsafe {
            if squircle::is_exact_circle_rect(rect.w, rect.h, rad) {
                for &(k, sw, drift, a) in &bands[..count] {
                    let el = D2D1_ELLIPSE {
                        point: pt2(rect.x + rect.w * 0.5, rect.y + rect.h * 0.5 + drift * 0.5),
                        radiusX: rect.w * 0.5 + k,
                        radiusY: rect.h * 0.5 + k + drift * 0.5,
                    };
                    self.dc.DrawEllipse(&el, self.brush(Color::rgba(0, 0, 0, a)), sw, None);
                }
                return;
            }
            if rad <= 0.25 {
                for &(k, sw, drift, a) in &bands[..count] {
                    let br = RectF::new(
                        rect.x - k,
                        rect.y - k,
                        rect.w + k * 2.0,
                        rect.h + k * 2.0 + drift,
                    );
                    self.dc
                        .DrawRectangle(&to_d2d_rect(br), self.brush(Color::rgba(0, 0, 0, a)), sw, None);
                }
                return;
            }
            let Some((unit_geom, qw, qh)) =
                self.get_or_create_unit_squircle_geometry(rect.w, rect.h, rad)
            else {
                return;
            };
            let mut saved_xf = Matrix3x2::identity();
            self.dc.GetTransform(&mut saved_xf);
            for &(k, sw, drift, a) in &bands[..count] {
                let br = RectF::new(
                    rect.x - k,
                    rect.y - k,
                    rect.w + k * 2.0,
                    rect.h + k * 2.0 + drift,
                );
                let local_xf = squircle::unit_squircle_to_rect_matrix(br, qw, qh);
                let avg_scale = ((local_xf.M11 + local_xf.M22) * 0.5).max(0.25);
                let composed = mat3x2_mul(&local_xf, &saved_xf);
                self.dc.SetTransform(&composed);
                self.dc.DrawGeometry(
                    &unit_geom,
                    self.brush(Color::rgba(0, 0, 0, a)),
                    sw / avg_scale,
                    None,
                );
            }
            self.dc.SetTransform(&saved_xf);
        }
    }

    /// Strictly non-directional, cursor-independent uniform hover highlight for `FrostedGlass`
    /// controls & capsules: evenly lifts the frosted surface and brightens the full perimeter rim
    /// driven exclusively by `hover_t` and `press_t` (zero cursor/angle dependence, 0 COM allocs!).
    pub(in crate::d2d_renderer) fn draw_uniform_frosted_hover_highlight(
        &self,
        r: RectF,
        rad: f32,
        hover_t: f32,
        press_t: f32,
        include_interior_lift: bool,
    ) {
        let h = hover_t.clamp(0.0, 1.0);
        let p = press_t.clamp(0.0, 1.0);
        let strength = h * (1.0 - 0.25 * p);
        if strength <= 0.005 || r.w <= 4.0 || r.h <= 4.0 {
            return;
        }
        if include_interior_lift {
            let lift_a = if self.light_mode { 0.10 } else { 0.048 } * strength;
            self.fill_rounded_rect(r, rad, Color::rgba(255, 255, 255, lift_a));
        }
        let br = r.inset(0.5, 0.5);
        if br.w > 2.0 && br.h > 2.0 {
            let rim_col = if self.frosted_glass_border_light {
                if self.light_mode {
                    Color::rgba(255, 255, 255, 0.36 * strength)
                } else {
                    Color::rgba(255, 255, 255, 0.30 * strength)
                }
            } else if self.light_mode {
                Color::rgba(30, 41, 59, 0.30 * strength)
            } else {
                Color::rgba(255, 255, 255, 0.44 * strength)
            };
            self.stroke_rounded_rect(br, (rad - 0.5).max(0.0), rim_col, 1.0);
        }
    }

    /// Directional cursor-tracking hover border gradient highlight for `Solid` controls.
    /// Uses pre-cached reusable `ID2D1LinearGradientBrush` objects mutated in-place -> 0 COM
    /// allocations per frame, smooth fade-in/out with `hover_t`.
    pub(in crate::d2d_renderer) fn draw_hover_border_gradient_highlight(
        &self,
        r: RectF,
        rad: f32,
        hover_t: f32,
        press_t: f32,
        caustic_pt: (f32, f32),
    ) {
        let strength = (hover_t + press_t * 0.16).clamp(0.0, 1.0);
        if strength <= 0.005 || r.w <= 4.0 || r.h <= 4.0 {
            return;
        }
        let cx = r.center_x();
        let cy = r.center_y();
        let vx = caustic_pt.0 - cx;
        let vy = caustic_pt.1 - cy;
        let vlen = vx.hypot(vy);
        let (ux, uy) = if vlen > 1.0 && vlen.is_finite() {
            (vx / vlen, vy / vlen)
        } else {
            (-0.52, -0.854)
        };
        let sx = cx + ux * (r.w * 0.52);
        let sy = cy + uy * (r.h * 0.52);
        let ex = cx - ux * (r.w * 0.48);
        let ey = cy - uy * (r.h * 0.48);
        let stroke_w = 1.35 + press_t * 0.15;

        unsafe {
            if self.light_mode {
                if let Some(ref br) = self.hover_border_grad_light {
                    br.SetStartPoint(pt2(sx, sy));
                    br.SetEndPoint(pt2(ex, ey));
                    br.SetOpacity(strength);
                    self.stroke_continuous_rounded_rect_with_brush(r, rad, br, stroke_w);
                }
                let ir = r.inset(1.0, 1.0);
                if ir.w > 4.0 && ir.h > 4.0 {
                    if let Some(ref inner_br) = self.hover_border_grad_dark {
                        inner_br.SetStartPoint(pt2(sx, sy));
                        inner_br.SetEndPoint(pt2(ex, ey));
                        inner_br.SetOpacity(strength * 0.58);
                        self.stroke_continuous_rounded_rect_with_brush(
                            ir,
                            (rad - 1.0).max(0.0),
                            inner_br,
                            1.0,
                        );
                    }
                }
            } else if let Some(ref br) = self.hover_border_grad_dark {
                br.SetStartPoint(pt2(sx, sy));
                br.SetEndPoint(pt2(ex, ey));
                br.SetOpacity(strength);
                self.stroke_continuous_rounded_rect_with_brush(r, rad, br, stroke_w);
            }
        }
    }
}

fn font_collection_has_family(col: &IDWriteFontCollection, family: &str) -> bool {
    let fam_h = HSTRING::from(family);
    let mut idx = 0u32;
    let mut exists = windows::core::BOOL(0);
    unsafe {
        col.FindFamilyName(&fam_h, &mut idx, &mut exists)
            .is_ok()
            && exists.as_bool()
    }
}
