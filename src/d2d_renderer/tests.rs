use super::*;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, RegisterClassW, CS_HREDRAW, CS_VREDRAW,
    WNDCLASSW, WS_EX_NOREDIRECTIONBITMAP, WS_POPUP,
};

/// Builds a valid uncompressed 24bpp Windows BMP image in memory for WIC decode unit tests.
fn make_test_bmp(width: u32, height: u32, r: u8, g: u8, b: u8) -> Vec<u8> {
    let row_bytes = ((width * 3 + 3) & !3) as usize;
    let pixel_bytes = row_bytes * (height as usize);
    let file_size = 54 + pixel_bytes;
    let mut buf = vec![0u8; file_size];
    // BITMAPFILEHEADER (14 bytes)
    buf[0] = b'B';
    buf[1] = b'M';
    buf[2..6].copy_from_slice(&(file_size as u32).to_le_bytes());
    buf[10..14].copy_from_slice(&54u32.to_le_bytes());
    // BITMAPINFOHEADER (40 bytes)
    buf[14..18].copy_from_slice(&40u32.to_le_bytes());
    buf[18..22].copy_from_slice(&(width as i32).to_le_bytes());
    buf[22..26].copy_from_slice(&(height as i32).to_le_bytes());
    buf[26..28].copy_from_slice(&1u16.to_le_bytes());
    buf[28..30].copy_from_slice(&24u16.to_le_bytes());
    buf[34..38].copy_from_slice(&(pixel_bytes as u32).to_le_bytes());
    for y in 0..height as usize {
        let row_off = 54 + y * row_bytes;
        for x in 0..width as usize {
            let p = row_off + x * 3;
            buf[p] = b;
            buf[p + 1] = g;
            buf[p + 2] = r;
        }
    }
    buf
}

#[test]
fn uncompressed_lyrics_hero_decode_tiers_and_wic_scaling() {
    assert_eq!(D2DRenderer::decode_dim_for_tier(ArtworkSizeTier::SmallThumb, false), 128);
    assert_eq!(D2DRenderer::decode_dim_for_tier(ArtworkSizeTier::Card, false), 384);
    assert_eq!(D2DRenderer::decode_dim_for_tier(ArtworkSizeTier::Card, true), 256);
    assert_eq!(D2DRenderer::decode_dim_for_tier(ArtworkSizeTier::Hero, false), 720);
    assert_eq!(D2DRenderer::decode_dim_for_tier(ArtworkSizeTier::Hero, true), 512);
    assert_eq!(
        D2DRenderer::decode_dim_for_tier(ArtworkSizeTier::LyricsUncompressed, false),
        MAX_UNCOMPRESSED_HERO_DECODE_DIM
    );
    assert_eq!(
        D2DRenderer::decode_dim_for_tier(ArtworkSizeTier::LyricsUncompressed, true),
        MAX_UNCOMPRESSED_HERO_DECODE_DIM
    );

    let bmp_1600 = make_test_bmp(1600, 1600, 210, 64, 96);
    let hero_std = D2DRenderer::decode_artwork_pixels_for_tier(
        &bmp_1600,
        ArtworkSizeTier::Hero,
        false,
    )
    .expect("decode standard hero");
    assert_eq!((hero_std.width, hero_std.height), (720, 720));

    let hero_hq = D2DRenderer::decode_artwork_pixels_for_tier(
        &bmp_1600,
        ArtworkSizeTier::LyricsUncompressed,
        false,
    )
    .expect("decode uncompressed lyrics hero");
    assert_eq!((hero_hq.width, hero_hq.height), (1400, 1400));

    let bmp_1200 = make_test_bmp(1200, 1200, 48, 128, 220);
    let no_upscale = D2DRenderer::decode_artwork_pixels_cpu(&bmp_1200, 1400)
        .expect("decode 1200x1200 without upscaling");
    assert_eq!((no_upscale.width, no_upscale.height), (1200, 1200));
}

#[test]
fn hero_cache_upgrades_in_place_and_prevents_downgrade() {
    unsafe extern "system" fn test_wnd_proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        DefWindowProcW(h, m, w, l)
    }
    let hwnd = unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let hinst: HINSTANCE = GetModuleHandleW(None).unwrap_or_default().into();
        let cls = w!("AMLightHeroUpgradeUnitTestHost");
        let wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(test_wnd_proc),
            hInstance: hinst,
            lpszClassName: cls,
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);
        CreateWindowExW(
            WS_EX_NOREDIRECTIONBITMAP,
            cls,
            PCWSTR(w!("AM Light Hero Upgrade Test").as_ptr()),
            WS_POPUP,
            0,
            0,
            320,
            240,
            None,
            None,
            Some(hinst),
            None,
        )
        .expect("CreateWindowExW for hero upgrade test")
    };

    let mut renderer = D2DRenderer::new(hwnd, 320, 240, 1.0).expect("D2DRenderer::new");
    assert_eq!(renderer.resolve_hero_decode_dim(None), 720);
    assert_eq!(renderer.resolve_hero_decode_dim(Some(1200)), 1200);
    assert_eq!(renderer.resolve_hero_decode_dim(Some(1400)), 1400);
    assert_eq!(renderer.resolve_hero_decode_dim(Some(2400)), 1400);

    let url_600 = "https://is1-ssl.mzstatic.com/image/thumb/Music126/v4/aa/bb/cc/hero_up/600x600bb.jpg";
    let url_1400 = "https://is1-ssl.mzstatic.com/image/thumb/Music126/v4/aa/bb/cc/hero_up/1400x1400bb.jpg";
    let bmp_600 = make_test_bmp(600, 600, 180, 60, 80);
    let bmp_1600 = make_test_bmp(1600, 1600, 180, 60, 80);

    // 1. Seed hero_cache at 600x600 (e.g. compressed mode)
    assert!(renderer.insert_artwork_bytes(url_600.to_string(), &bmp_600, true));
    assert!(renderer.has_artwork_with_min_dim(url_600, true, 600));
    assert!(!renderer.has_artwork_with_min_dim(url_1400, true, 1200));
    assert_eq!(renderer.cached_artwork_max_dim(url_1400, true), Some(600));

    // 2. Uncompressed Lyrics request upgrades the SAME canonical stem in-place to 1400x1400
    assert!(renderer.insert_artwork_bytes_with_override(
        url_1400.to_string(),
        &bmp_1600,
        true,
        Some(1400),
    ));
    assert!(renderer.has_artwork_with_min_dim(url_600, true, 1400));
    assert!(renderer.has_artwork_with_min_dim(url_1400, true, 1400));
    assert_eq!(renderer.cached_artwork_max_dim(url_600, true), Some(1400));
    let stem = crate::viz_support::artwork_canonical_stem(url_600);
    assert!(
        renderer.hero_cache.get(&stem).and_then(|c| c.fade_in_start).is_none(),
        "in-place resolution upgrade must NOT trigger a fade-in black flash"
    );

    // 3. Subsequent compressed/standard 720px upload for same stem must NEVER downgrade 1400px
    assert!(renderer.insert_artwork_bytes(url_600.to_string(), &bmp_1600, true));
    assert_eq!(
        renderer.cached_artwork_max_dim(url_1400, true),
        Some(1400),
        "lower-res 720px hero upload must never downgrade cached 1400px hero"
    );

    drop(renderer);
    unsafe {
        let _ = DestroyWindow(hwnd);
    }
}

#[test]
fn glass_spring_state_stable_across_24hz_20hz_and_60hz() {
    let scenarios = [
        ("hover_in", 1.0_f32, 1.045_f32, 0.0_f32, 1.0_f32, 0.0_f32, 0.0_f32),
        ("press_in", 1.045_f32, 0.945_f32, 1.0_f32, 1.0_f32, 0.0_f32, 1.0_f32),
        ("hover_out", 1.045_f32, 1.0_f32, 1.0_f32, 0.0_f32, 0.0_f32, 0.0_f32),
    ];
    for dt in [0.042_f32, 0.050_f32, 0.016_f32] {
        for (label, start_scale, target_scale, start_hov, target_hov, start_prs, target_prs) in
            scenarios
        {
            let mut st = GlassAnimState {
                hover_t: start_hov,
                hover_target: target_hov,
                press_t: start_prs,
                press_target: target_prs,
                scale: start_scale,
                scale_vel: 0.0,
                scale_target: target_scale,
                caustic_x: 10.0,
                caustic_y: 12.0,
                caustic_target_x: 42.0,
                caustic_target_y: 31.0,
                last_frame: 1,
            };
            let delta_sign = (target_scale - start_scale).signum();
            let mut prev_err_sign = (st.scale - target_scale).signum();
            let mut sign_flips = 0usize;
            let mut max_overshoot = 0.0_f32;
            let mut prev_abs_err_tail: Option<f32> = None;

            for frame in 1..=200 {
                step_glass_spring_state(&mut st, dt);
                assert!(
                    st.scale.is_finite()
                        && st.scale_vel.is_finite()
                        && st.hover_t.is_finite()
                        && st.press_t.is_finite()
                        && st.caustic_x.is_finite()
                        && st.caustic_y.is_finite(),
                    "non-finite glass spring state at dt={dt}, scenario={label}, frame={frame}: {st:?}"
                );
                assert!(
                    (0.90..=1.10).contains(&st.scale),
                    "scale escaped [0.90, 1.10] at dt={dt}, scenario={label}, frame={frame}: {}",
                    st.scale
                );

                let err = st.scale - target_scale;
                let overshoot = err * delta_sign;
                if overshoot > max_overshoot {
                    max_overshoot = overshoot;
                }
                if err.abs() > 1e-6 {
                    let cur_sign = err.signum();
                    if cur_sign != prev_err_sign {
                        sign_flips += 1;
                        prev_err_sign = cur_sign;
                    }
                }

                // Once past the single initial underdamped bounce peak (~0.25s), error must
                // decay monotonically to zero without alternating-sign spasms.
                let elapsed = (frame as f32) * dt;
                if elapsed >= 0.25 {
                    let abs_err = err.abs();
                    if let Some(prev) = prev_abs_err_tail {
                        assert!(
                            abs_err <= prev + 1e-6,
                            "non-monotonic tail convergence at dt={dt}, scenario={label}, frame={frame}: prev={prev}, cur={abs_err}"
                        );
                    }
                    prev_abs_err_tail = Some(abs_err);
                }
            }

            assert!(
                sign_flips <= 2,
                "sign-flipping instability at dt={dt}, scenario={label}: sign_flips={sign_flips}"
            );
            assert!(
                max_overshoot <= 0.006,
                "excessive overshoot at dt={dt}, scenario={label}: max_overshoot={max_overshoot}"
            );
            assert_eq!(
                st.scale, target_scale,
                "scale failed to settle at dt={dt}, scenario={label}: {st:?}"
            );
            assert_eq!(
                st.scale_vel, 0.0,
                "scale_vel failed to zero at dt={dt}, scenario={label}: {st:?}"
            );
            assert_eq!(st.hover_t, target_hov);
            assert_eq!(st.press_t, target_prs);
            assert_eq!(st.caustic_x, st.caustic_target_x);
            assert_eq!(st.caustic_y, st.caustic_target_y);
        }
    }
}

#[test]
fn glass_spring_state_snaps_immediately_for_reduce_motion_and_non_finite_dt() {
    for dt in [1.0_f32, 0.5_f32, f32::NAN, f32::INFINITY] {
        let mut st = GlassAnimState {
            hover_t: 0.25,
            hover_target: 1.0,
            press_t: 0.10,
            press_target: 1.0,
            scale: 1.02,
            scale_vel: 1.75,
            scale_target: 0.945,
            caustic_x: 14.0,
            caustic_y: 18.0,
            caustic_target_x: 52.0,
            caustic_target_y: 34.0,
            last_frame: 7,
        };
        step_glass_spring_state(&mut st, dt);
        assert_eq!(st.hover_t, 1.0, "dt={dt}");
        assert_eq!(st.press_t, 1.0, "dt={dt}");
        assert_eq!(st.scale, 0.945, "dt={dt}");
        assert_eq!(st.scale_vel, 0.0, "dt={dt}");
        assert_eq!(st.caustic_x, 52.0, "dt={dt}");
        assert_eq!(st.caustic_y, 34.0, "dt={dt}");
    }
}

#[test]
fn mid_frame_3d_and_cover_flow_helpers_preserve_parent_transform() {
    // 1. Verify row-vector affine matrix composition algebra (`local * parent`).
    let local = Matrix3x2 {
        M11: 2.0,
        M12: 0.5,
        M21: -0.25,
        M22: 3.0,
        M31: 10.0,
        M32: 20.0,
    };
    let parent = Matrix3x2 {
        M11: 0.94,
        M12: 0.0,
        M21: 0.0,
        M22: 0.94,
        M31: 36.0,
        M32: 24.0,
    };
    let composed = mat3x2_mul(&local, &parent);
    let (x, y) = (3.0_f32, 5.0_f32);
    let lx = x * local.M11 + y * local.M21 + local.M31;
    let ly = x * local.M12 + y * local.M22 + local.M32;
    let expect_x = lx * parent.M11 + ly * parent.M21 + parent.M31;
    let expect_y = lx * parent.M12 + ly * parent.M22 + parent.M32;
    let got_x = x * composed.M11 + y * composed.M21 + composed.M31;
    let got_y = x * composed.M12 + y * composed.M22 + composed.M32;
    assert!((got_x - expect_x).abs() < 1e-4);
    assert!((got_y - expect_y).abs() < 1e-4);

    // 2. Verify D2DRenderer draw helpers restore an active non-identity parent transform.
    unsafe extern "system" fn test_wnd_proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        DefWindowProcW(h, m, w, l)
    }
    let hwnd = unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let hinst: HINSTANCE = GetModuleHandleW(None).unwrap_or_default().into();
        let cls = w!("AMLightTransformPreserveUnitTestHost");
        let wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(test_wnd_proc),
            hInstance: hinst,
            lpszClassName: cls,
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);
        CreateWindowExW(
            WS_EX_NOREDIRECTIONBITMAP,
            cls,
            PCWSTR(w!("AM Light Transform Preserve Test").as_ptr()),
            WS_POPUP,
            0,
            0,
            320,
            240,
            None,
            None,
            Some(hinst),
            None,
        )
        .expect("CreateWindowExW for transform preserve test")
    };

    let renderer = D2DRenderer::new(hwnd, 320, 240, 1.0).expect("D2DRenderer::new");
    renderer.begin_draw(Color::rgb(14, 14, 18));
    renderer.set_transform(&parent);

    let assert_xf_eq = |dc: &ID2D1DeviceContext, stage: &str| {
        let mut cur = Matrix3x2::identity();
        unsafe {
            dc.GetTransform(&mut cur);
        }
        assert!(
            (cur.M11 - parent.M11).abs() < 1e-5
                && (cur.M12 - parent.M12).abs() < 1e-5
                && (cur.M21 - parent.M21).abs() < 1e-5
                && (cur.M22 - parent.M22).abs() < 1e-5
                && (cur.M31 - parent.M31).abs() < 1e-5
                && (cur.M32 - parent.M32).abs() < 1e-5,
            "{stage} clobbered active parent transform: got {cur:?}, expected {parent:?}"
        );
    };

    renderer.draw_iso_reactor_rod(
        120.0,
        120.0,
        12.0,
        16.0,
        8.0,
        24.0,
        0.5,
        Color::rgb(80, 90, 100),
        Color::rgb(50, 60, 70),
        Color::rgb(140, 150, 160),
        Color::rgb(200, 210, 220),
    );
    assert_xf_eq(&renderer.dc, "draw_iso_reactor_rod");

    renderer.draw_iso_matrix_cuboid(
        160.0,
        140.0,
        18.0,
        14.0,
        7.0,
        Color::rgb(90, 50, 110),
        Color::rgb(55, 30, 80),
        Color::rgb(180, 100, 210),
        Color::rgba(255, 210, 240, 0.6),
    );
    assert_xf_eq(&renderer.dc, "draw_iso_matrix_cuboid");

    renderer.draw_cover_flow_sleeve(
        None,
        RectF::new(80.0, 40.0, 110.0, 110.0),
        0.18,
        0.82,
        0.25,
        0.45,
        false,
    );
    assert_xf_eq(&renderer.dc, "draw_cover_flow_sleeve");

    unsafe {
        let _ = renderer.dc.EndDraw(None, None);
    }
    drop(renderer);
    unsafe {
        let _ = DestroyWindow(hwnd);
    }
}

fn f16_bits_to_f32_for_test(h: u16) -> f32 {
    let sign = ((h >> 15) & 1) as u32;
    let exp = ((h >> 10) & 0x1F) as i32;
    let mant = (h & 0x03FF) as u32;
    let bits = if exp == 0 {
        if mant == 0 {
            sign << 31
        } else {
            let mut m = mant;
            let mut e = -14i32;
            while (m & 0x0400) == 0 {
                m <<= 1;
                e -= 1;
            }
            m &= 0x03FF;
            (sign << 31) | (((e + 127) as u32) << 23) | (m << 13)
        }
    } else if exp == 31 {
        (sign << 31) | (0xFF << 23) | (mant << 13)
    } else {
        (sign << 31) | (((exp - 15 + 127) as u32) << 23) | (mant << 13)
    };
    f32::from_bits(bits)
}

#[test]
fn triangular_dither_tile_zero_mean_bounds_and_tpdf_shape() {
    assert!(generate_triangular_dither_f32_tile(0, 1.25).is_empty());

    let zero_amp = generate_triangular_dither_f32_tile(16, 0.0);
    assert_eq!(zero_amp.len(), 256);
    assert!(zero_amp.iter().all(|px| *px == [0.0, 0.0, 0.0, 0.0]));

    const DIM: usize = 128;
    const AMP: f32 = 1.25;
    let bound = AMP / 255.0;
    let tile = generate_triangular_dither_f32_tile(DIM, AMP);
    assert_eq!(tile.len(), DIM * DIM);

    let mut sum = 0.0f64;
    let mut sum_sq_unit = 0.0f64;
    let mut center_count = 0usize;
    let mut outer_count = 0usize;
    let mut saw_pos = false;
    let mut saw_neg = false;

    for px in &tile {
        assert!(px[0].is_finite() && px[1].is_finite() && px[2].is_finite());
        assert_eq!(px[0], px[1]);
        assert_eq!(px[1], px[2]);
        assert_eq!(px[3], 0.0, "dither alpha channel must be strictly 0.0");
        assert!(
            px[0].abs() <= bound + 1e-7,
            "sample {} exceeded amplitude bound ±{}",
            px[0],
            bound
        );
        if px[0] > 0.0 {
            saw_pos = true;
        } else if px[0] < 0.0 {
            saw_neg = true;
        }
        sum += px[0] as f64;
        let unit = (px[0] / bound) as f64;
        sum_sq_unit += unit * unit;
        if unit.abs() < 0.5 {
            center_count += 1;
        } else {
            outer_count += 1;
        }
    }

    let mean = sum / (tile.len() as f64);
    assert!(
        mean.abs() < 1e-6,
        "dither tile must be strictly zero-mean, got mean={mean}"
    );
    assert!(saw_pos && saw_neg, "dither tile must contain both signed polarities");

    // Theoretical triangular PDF on [-1, 1] has sigma = sqrt(1/6) ~= 0.4082 and P(|t|<0.5) = 0.75
    let sigma_unit = (sum_sq_unit / (tile.len() as f64)).sqrt();
    assert!(
        (0.35..=0.46).contains(&sigma_unit),
        "expected TPDF unit sigma near 0.408, got {sigma_unit}"
    );
    assert!(
        center_count > outer_count * 2,
        "expected triangular peak near 0 (center={center_count}, outer={outer_count})"
    );
}

#[test]
fn f32_to_f16_bits_signed_round_trip_and_veil_matrix() {
    assert_eq!(f32_to_f16_bits(0.0), 0x0000);
    assert_eq!(f32_to_f16_bits(0.5), 0x3800);
    assert_eq!(f32_to_f16_bits(1.0), 0x3C00);
    assert_eq!(f32_to_f16_bits(-0.5), 0xB800);
    assert_eq!(f32_to_f16_bits(-1.0), 0xBC00);

    let samples = [
        -2.0_f32,
        -1.0,
        -0.5,
        -1.25 / 255.0,
        -0.5 / 255.0,
        -0.05 / 255.0,
        -1e-4,
        -1e-5,
        0.0,
        1e-5,
        1e-4,
        0.05 / 255.0,
        0.5 / 255.0,
        1.25 / 255.0,
        0.5,
        1.0,
        2.0,
    ];
    for &v in &samples {
        let bits = f32_to_f16_bits(v);
        let back = f16_bits_to_f32_for_test(bits);
        let tol = (v.abs() * 0.002).max(1e-6);
        assert!(
            (back - v).abs() <= tol,
            "f16 round-trip mismatch for {v}: bits=0x{bits:04X}, back={back}, tol={tol}"
        );
        if v < 0.0 {
            assert!(back < 0.0, "negative value {v} lost sign -> {back}");
        } else if v > 0.0 {
            assert!(back > 0.0, "positive value {v} lost sign -> {back}");
        }
    }

    // Verify build_aurora_vibrancy_veil_matrix matches vibrancy followed by dark contrast veil
    for veil_alpha in [0.24_f32, 0.34_f32] {
        let base_m = D2DRenderer::build_glass_vibrancy_matrix(1.44, 1.06, 0.010);
        let folded_m = D2DRenderer::build_aurora_vibrancy_veil_matrix(1.44, 1.06, 0.010, veil_alpha);
        let rgb = [0.72_f32, 0.34_f32, 0.58_f32];
        let apply = |m: &[f32; 20], c: [f32; 3]| -> [f32; 4] {
            [
                c[0] * m[0] + c[1] * m[4] + c[2] * m[8] + m[12] + m[16],
                c[0] * m[1] + c[1] * m[5] + c[2] * m[9] + m[13] + m[17],
                c[0] * m[2] + c[1] * m[6] + c[2] * m[10] + m[14] + m[18],
                c[0] * m[3] + c[1] * m[7] + c[2] * m[11] + m[15] + m[19],
            ]
        };
        let vib = apply(&base_m, rgb);
        let inv = 1.0 - veil_alpha;
        let expected = [
            vib[0] * inv + (7.0 / 255.0) * veil_alpha,
            vib[1] * inv + (7.0 / 255.0) * veil_alpha,
            vib[2] * inv + (12.0 / 255.0) * veil_alpha,
            1.0,
        ];
        let actual = apply(&folded_m, rgb);
        for ch in 0..4 {
            assert!(
                (actual[ch] - expected[ch]).abs() < 1e-5,
                "veil_alpha={veil_alpha}, ch={ch}: actual={}, expected={}",
                actual[ch],
                expected[ch]
            );
        }
    }
}

#[test]
fn fp16_aurora_and_dither_pipeline_renders_cleanly_at_hidpi() {
    unsafe extern "system" fn test_wnd_proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        DefWindowProcW(h, m, w, l)
    }
    let hwnd = unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let hinst: HINSTANCE = GetModuleHandleW(None).unwrap_or_default().into();
        let cls = w!("AMLightFp16AuroraUnitTestHost");
        let wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(test_wnd_proc),
            hInstance: hinst,
            lpszClassName: cls,
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);
        CreateWindowExW(
            WS_EX_NOREDIRECTIONBITMAP,
            cls,
            PCWSTR(w!("AM Light FP16 Aurora Test").as_ptr()),
            WS_POPUP,
            0,
            0,
            480,
            360,
            None,
            None,
            Some(hinst),
            None,
        )
        .expect("CreateWindowExW for FP16 aurora test")
    };

    let mut renderer = D2DRenderer::new(hwnd, 480, 360, 1.5).expect("D2DRenderer::new");
    assert_eq!(renderer.visual_render_tier(), VisualRenderTier::Eco);
    renderer.set_visual_render_tier(VisualRenderTier::Lossless);
    let palette = [
        Color::rgb(122, 32, 62),
        Color::rgb(36, 58, 118),
        Color::rgb(88, 34, 108),
        Color::rgb(24, 72, 92),
    ];
    let win_rect = RectF::new(0.0, 0.0, 320.0, 240.0);

    // 1. Fallback aurora path must render cleanly at 150% HiDPI, restore DPI, and keep bake_seq == 0
    renderer.begin_draw(Color::rgb(10, 10, 14));
    renderer.draw_lyrics_fallback_aurora_bg(win_rect, 0.4, 0.2, &palette, true);
    let (mut dx, mut dy) = (0.0f32, 0.0f32);
    unsafe {
        renderer.dc.GetDpi(&mut dx, &mut dy);
        assert!(
            (dx - 144.0).abs() < 0.1 && (dy - 144.0).abs() < 0.1,
            "fallback aurora must restore 144 DPI, got ({dx}, {dy})"
        );
        assert!(renderer.dc.EndDraw(None, None).is_ok());
    }
    assert_eq!(renderer.lyrics_aurora_bake_seq(), 0);

    // 2. Artwork mesh path must allocate 384x384 FP16 (when supported), bump bake_seq, and restore DPI
    let mut pixels = vec![0u8; 64 * 64 * 4];
    for y in 0..64u32 {
        for x in 0..64u32 {
            let idx = ((y * 64 + x) * 4) as usize;
            pixels[idx] = (x * 4) as u8;
            pixels[idx + 1] = (y * 4) as u8;
            pixels[idx + 2] = 180;
            pixels[idx + 3] = 255;
        }
    }
    assert!(renderer.upload_decoded_artwork(
        "https://example.com/aurora-test-cover.jpg".to_string(),
        DecodedArtworkCpu {
            pixels,
            width: 64,
            height: 64,
            palette,
        },
        true,
    ));

    renderer.begin_draw(Color::rgb(10, 10, 14));
    assert!(renderer.draw_lyrics_artwork_mesh_bg(
        win_rect,
        Some("https://example.com/aurora-test-cover.jpg"),
        0.8,
        0.3,
        &palette,
        true,
    ));
    unsafe {
        renderer.dc.GetDpi(&mut dx, &mut dy);
        assert!(
            (dx - 144.0).abs() < 0.1 && (dy - 144.0).abs() < 0.1,
            "artwork aurora must restore 144 DPI, got ({dx}, {dy})"
        );
        let mesh_bmp = renderer
            .lyrics_mesh_bmp
            .as_ref()
            .expect("lyrics_mesh_bmp allocated");
        assert_eq!(mesh_bmp.GetPixelSize().width, 384);
        if renderer.supports_fp16_effects() {
            assert_eq!(
                mesh_bmp.GetPixelFormat().format,
                DXGI_FORMAT_R16G16B16A16_FLOAT
            );
            assert!(renderer.mesh_dither_bmp.is_some());
        }
        assert!(renderer.dc.EndDraw(None, None).is_ok());
    }
    assert_eq!(renderer.lyrics_aurora_bake_seq(), 1);

    // 3. Unbind / resize / release / trim lifecycle must cleanly re-bind and render with 0 errors
    renderer.resize(540, 405, 1.5);
    renderer.release_lyrics_gpu_surfaces();
    renderer.trim_gpu_memory();
    renderer.begin_draw(Color::rgb(10, 10, 14));
    assert!(renderer.draw_lyrics_artwork_mesh_bg(
        RectF::new(0.0, 0.0, 360.0, 270.0),
        Some("https://example.com/aurora-test-cover.jpg"),
        1.2,
        0.1,
        &palette,
        false,
    ));
    unsafe {
        assert!(renderer.dc.EndDraw(None, None).is_ok());
    }
    assert_eq!(renderer.lyrics_aurora_bake_seq(), 2);

    // 4. Live zero-restart switch HighPrecision (384 FP16) -> Legacy (320 BGRA8) -> HighPrecision (384 FP16)
    renderer.set_lyrics_aurora_pipeline(LyricsAuroraPipeline::Legacy);
    assert_eq!(renderer.lyrics_aurora_pipeline(), LyricsAuroraPipeline::Legacy);
    assert!(renderer.will_lyrics_aurora_rebake(
        Some("https://example.com/aurora-test-cover.jpg"),
        false
    ));
    renderer.begin_draw(Color::rgb(10, 10, 14));
    assert!(renderer.draw_lyrics_artwork_mesh_bg(
        RectF::new(0.0, 0.0, 360.0, 270.0),
        Some("https://example.com/aurora-test-cover.jpg"),
        1.4,
        0.1,
        &palette,
        false,
    ));
    unsafe {
        let legacy_bmp = renderer
            .lyrics_mesh_bmp
            .as_ref()
            .expect("legacy lyrics_mesh_bmp allocated");
        assert_eq!(legacy_bmp.GetPixelSize().width, 320);
        assert_eq!(
            legacy_bmp.GetPixelFormat().format,
            DXGI_FORMAT_B8G8R8A8_UNORM
        );
        assert!(renderer.dc.EndDraw(None, None).is_ok());
    }
    assert_eq!(renderer.lyrics_aurora_bake_seq(), 3);
    assert!(!renderer.will_lyrics_aurora_rebake(
        Some("https://example.com/aurora-test-cover.jpg"),
        false
    ));

    renderer.set_lyrics_aurora_pipeline(LyricsAuroraPipeline::HighPrecision);
    renderer.begin_draw(Color::rgb(10, 10, 14));
    assert!(renderer.draw_lyrics_artwork_mesh_bg(
        RectF::new(0.0, 0.0, 360.0, 270.0),
        Some("https://example.com/aurora-test-cover.jpg"),
        1.6,
        0.1,
        &palette,
        false,
    ));
    unsafe {
        let fp16_bmp = renderer
            .lyrics_mesh_bmp
            .as_ref()
            .expect("fp16 lyrics_mesh_bmp reallocated");
        assert_eq!(fp16_bmp.GetPixelSize().width, 384);
        if renderer.supports_fp16_effects() {
            assert_eq!(
                fp16_bmp.GetPixelFormat().format,
                DXGI_FORMAT_R16G16B16A16_FLOAT
            );
        }
        assert!(renderer.dc.EndDraw(None, None).is_ok());
    }
    assert_eq!(renderer.lyrics_aurora_bake_seq(), 4);

    drop(renderer);
    unsafe {
        let _ = DestroyWindow(hwnd);
    }
}

#[test]
fn lyrics_font_style_normalization_and_weight_presets() {
    let def = LyricsFontStyle::default();
    assert_eq!(def.lyrics_font_scale, 1.0);
    assert_eq!(def.lyrics_font_weight, LYRICS_LATIN_FONT_WEIGHT);
    assert!(!def.lyrics_font_italic);
    assert!(def.lyrics_custom_font_path.is_empty());
    assert!(def.lyrics_custom_font_family.is_empty());
    assert!(def.lyrics_latin_custom_font_path.is_empty());
    assert!(def.lyrics_latin_custom_font_family.is_empty());
    assert!(!def.has_custom_font());
    assert!(!def.has_latin_custom_font());
    assert!(!def.has_any_custom_font());
    assert_eq!(def.weight_preset(), LyricsFontWeightPreset::Bold);

    // Scale clamping & NaN/Inf sanitization + weight snapping
    let weird = LyricsFontStyle {
        lyrics_font_scale: 3.5,
        lyrics_font_weight: 310,
        lyrics_font_italic: true,
        lyrics_custom_font_path: "  ".to_string(),
        lyrics_custom_font_family: "Stale".to_string(),
        lyrics_latin_custom_font_path: "  ".to_string(),
        lyrics_latin_custom_font_family: "Stale Latin".to_string(),
        language_fonts: Vec::new(),
    }
    .normalized();
    assert_eq!(weird.lyrics_font_scale, LYRICS_FONT_SCALE_MAX);
    assert_eq!(weird.lyrics_font_weight, 300);
    assert!(weird.lyrics_font_italic);
    assert!(weird.lyrics_custom_font_path.is_empty());
    assert!(weird.lyrics_custom_font_family.is_empty());
    assert!(weird.lyrics_latin_custom_font_path.is_empty());
    assert!(weird.lyrics_latin_custom_font_family.is_empty());
    assert!(!weird.has_latin_custom_font());
    assert!(!weird.has_any_custom_font());

    let nan_style = LyricsFontStyle {
        lyrics_font_scale: f32::NAN,
        lyrics_font_weight: 950,
        ..Default::default()
    }
    .normalized();
    assert_eq!(nan_style.lyrics_font_scale, LYRICS_FONT_SCALE_DEFAULT);
    assert_eq!(nan_style.lyrics_font_weight, 800);

    let tiny_style = LyricsFontStyle {
        lyrics_font_scale: 0.1,
        lyrics_font_weight: 560,
        ..Default::default()
    }
    .normalized();
    assert_eq!(tiny_style.lyrics_font_scale, LYRICS_FONT_SCALE_MIN);
    assert_eq!(tiny_style.lyrics_font_weight, 600);

    // Monotonic CJK weights and exact default match
    let mut prev_cjk = 0u16;
    for preset in LyricsFontWeightPreset::ALL {
        let cw = preset.cjk_weight();
        assert!(
            cw >= prev_cjk,
            "CJK weight must be monotonic: preset={preset:?}, prev={prev_cjk}, cur={cw}"
        );
        prev_cjk = cw;
    }
    assert_eq!(LyricsFontWeightPreset::Bold.cjk_weight(), LYRICS_CJK_FONT_WEIGHT);
    assert_eq!(LyricsFontWeightPreset::Bold.secondary_weight(500), 500);

    // Serde round-trip & empty JSON object defaults
    let empty_de: LyricsFontStyle = serde_json::from_str("{}").expect("serde default");
    assert_eq!(empty_de, LyricsFontStyle::default());
    let legacy_de: LyricsFontStyle = serde_json::from_str(
        r#"{"lyrics_font_scale":1.2,"lyrics_font_weight":600,"lyrics_font_italic":true,"lyrics_custom_font_path":"C:\\fonts\\cjk.ttf","lyrics_custom_font_family":"CJK Sans"}"#,
    )
    .expect("legacy lyrics font style without latin fields");
    assert_eq!(legacy_de.lyrics_custom_font_family, "CJK Sans");
    assert!(legacy_de.has_custom_font());
    assert!(!legacy_de.has_latin_custom_font());
    assert!(legacy_de.lyrics_latin_custom_font_path.is_empty());
    assert!(legacy_de.lyrics_latin_custom_font_family.is_empty());
    let json = serde_json::to_string(&weird).expect("serialize");
    let back: LyricsFontStyle = serde_json::from_str(&json).expect("deserialize");
    assert_eq!(back, weird);

    // Magic byte checks & OpenType name table fallback parser
    assert!(validate_custom_font_magic(&[0x00, 0x01, 0x00, 0x00]));
    assert!(validate_custom_font_magic(b"OTTO1234"));
    assert!(validate_custom_font_magic(b"ttcf\0\x01\0\0"));
    assert!(!validate_custom_font_magic(b"\x89PNG\r\n\x1a\n"));
    assert!(!validate_custom_font_magic(b"<html>"));
    assert!(!validate_custom_font_magic(b""));
    let parsed_inter = parse_opentype_family_name(INTER_FONT_BYTES)
        .expect("parse_opentype_family_name must decode bundled InterVariable.ttf");
    assert!(
        parsed_inter.contains("Inter"),
        "expected Inter family from OpenType name table, got '{parsed_inter}'"
    );
}

#[test]
fn lyrics_latin_font_runs_cover_western_glyphs_without_touching_cjk_or_emoji() {
    assert_eq!(compute_latin_font_runs("Hello 世界"), vec![(0, 6)]);
    assert_eq!(compute_latin_font_runs("世界 Hello"), vec![(2, 6)]);
    assert_eq!(
        compute_latin_font_runs("Hello 🎵 World"),
        vec![(0, 6), (8, 6)]
    );
    assert_eq!(compute_latin_font_runs("Café naïve"), vec![(0, 10)]);
    assert_eq!(compute_latin_font_runs("e\u{0301}lan"), vec![(0, 5)]);
    assert!(compute_latin_font_runs("爱又像一场旅行").is_empty());
    assert!(compute_latin_font_runs("世界 你好").is_empty());
    assert!(compute_latin_font_runs("🎵🔥").is_empty());
}

#[test]
fn custom_font_import_validation_and_live_dwrite_lyrics_styling() {
    let tmp_root = std::env::temp_dir().join(format!(
        "am_light_custom_font_test_{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&tmp_root);
    let src_dir = tmp_root.join("src");
    let dst_dir = tmp_root.join("managed_fonts");
    std::fs::create_dir_all(&src_dir).expect("create src_dir");

    struct CleanupDir(PathBuf);
    impl Drop for CleanupDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let _cleanup = CleanupDir(tmp_root.clone());

    // 1. Reject invalid extension, invalid magic bytes, and missing files
    let bad_ext = src_dir.join("notes.txt");
    std::fs::write(&bad_ext, INTER_FONT_BYTES).unwrap();
    assert!(import_custom_font_file_into(&bad_ext, &dst_dir).is_err());

    let bad_magic = src_dir.join("fake.ttf");
    std::fs::write(&bad_magic, b"NOT_A_REAL_FONT_FILE_AT_ALL_123456").unwrap();
    assert!(import_custom_font_file_into(&bad_magic, &dst_dir).is_err());

    let missing = src_dir.join("missing.otf");
    assert!(import_custom_font_file_into(&missing, &dst_dir).is_err());

    // 2. Valid TTF import copies into target_dir and resolves true DirectWrite family name
    let valid_ttf = src_dir.join("Custom Inter Font.ttf");
    std::fs::write(&valid_ttf, INTER_FONT_BYTES).unwrap();
    let (managed_path, family_name) =
        import_custom_font_file_into(&valid_ttf, &dst_dir).expect("valid font import");
    assert!(managed_path.exists());
    assert!(managed_path.starts_with(&dst_dir));
    assert!(
        family_name.contains("Inter"),
        "expected DirectWrite family containing 'Inter', got '{family_name}'"
    );
    // Re-importing the exact same font reuses the content-addressed path cleanly
    let (managed_path_2, family_name_2) =
        import_custom_font_file_into(&valid_ttf, &dst_dir).expect("idempotent re-import");
    assert_eq!(managed_path, managed_path_2);
    assert_eq!(family_name, family_name_2);

    // 3. Live DirectWrite custom font loading, scale, weight, italic, CJK+Emoji fallback & reset
    unsafe extern "system" fn test_wnd_proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        DefWindowProcW(h, m, w, l)
    }
    let hwnd = unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let hinst: HINSTANCE = GetModuleHandleW(None).unwrap_or_default().into();
        let cls = w!("AMLightCustomFontUnitTestHost");
        let wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(test_wnd_proc),
            hInstance: hinst,
            lpszClassName: cls,
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);
        CreateWindowExW(
            WS_EX_NOREDIRECTIONBITMAP,
            cls,
            PCWSTR(w!("AM Light Custom Font Test").as_ptr()),
            WS_POPUP,
            0,
            0,
            640,
            360,
            None,
            None,
            Some(hinst),
            None,
        )
        .expect("CreateWindowExW for custom font test")
    };

    let mut renderer = D2DRenderer::new(hwnd, 640, 360, 1.0).expect("D2DRenderer::new");
    let rev0 = renderer.lyrics_font_revision();
    let (_, h_default) = renderer
        .create_lyrics_text_layout("Hello 世界 🎵", 28.0, 700, 520.0, TextAlign::Left)
        .expect("default lyrics layout");

    // Switch to small scale (0.80), Light (300), non-italic
    let res_small = renderer
        .set_lyrics_font_config(0.80, 300, false, "")
        .expect("scale/weight update");
    assert_eq!(res_small, None);
    assert!(renderer.lyrics_font_revision() > rev0);
    let (_, h_small) = renderer
        .create_lyrics_text_layout("Hello 世界 🎵", 28.0, 700, 520.0, TextAlign::Left)
        .expect("small lyrics layout");
    assert!(
        h_small < h_default * 0.92,
        "0.80x scale height ({h_small}) must be visibly smaller than 1.0x ({h_default})"
    );

    // Load imported custom font + 1.35x scale + Bold (700) + Italic
    let rev_before_custom = renderer.lyrics_font_revision();
    let managed_str = managed_path.to_string_lossy().to_string();
    let resolved_fam = renderer
        .set_lyrics_font_config(1.35, 700, true, &managed_str)
        .expect("load custom font live")
        .expect("resolved custom family");
    assert_eq!(resolved_fam, family_name);
    assert_eq!(renderer.lyrics_custom_font_family(), Some(family_name.as_str()));
    assert!(renderer.lyrics_font_italic());
    assert!((renderer.lyrics_font_scale() - 1.35).abs() < 1e-4);
    assert!(renderer.lyrics_font_revision() > rev_before_custom);

    let (custom_layout, h_large) = renderer
        .create_lyrics_text_layout("Hello 世界 🎵", 28.0, 700, 520.0, TextAlign::Left)
        .expect("custom italic lyrics layout");
    assert!(
        h_large > h_default * 1.18,
        "1.35x scale height ({h_large}) must exceed 1.0x ({h_default})"
    );
    unsafe {
        assert_eq!(
            IDWriteTextFormat::GetFontStyle(&custom_layout),
            DWRITE_FONT_STYLE_ITALIC
        );
        assert_eq!(
            IDWriteTextFormat::GetFontWeight(&custom_layout),
            DWRITE_FONT_WEIGHT(700)
        );
    }

    // Verify CJK + Latin + Emoji hit-test boxes are all non-empty (zero broken CJK tofu fallback!)
    let latin_rects = D2DRenderer::hit_test_syllable_rects(&custom_layout, 0, 5, 0.0, 0.0);
    let cjk_rects = D2DRenderer::hit_test_syllable_rects(&custom_layout, 6, 2, 0.0, 0.0);
    assert!(
        !latin_rects.is_empty() && latin_rects[0].w > 10.0,
        "Latin glyph hit-test must succeed with custom font: {latin_rects:?}"
    );
    assert!(
        !cjk_rects.is_empty() && cjk_rects[0].w > 10.0,
        "CJK fallback glyph hit-test must succeed with Latin-only custom font: {cjk_rects:?}"
    );

    // Render both custom layout and draw_lyrics_text + regular UI draw_text cleanly
    renderer.begin_draw(Color::rgb(12, 12, 16));
    renderer.draw_text_layout_subpixel(&custom_layout, 20.0, 20.0, Theme::TEXT_PRIMARY);
    renderer.draw_lyrics_text(
        "Mixed 歌词 Preview 🎵",
        RectF::new(20.0, 120.0, 560.0, 80.0),
        24.0,
        700,
        Theme::TEXT_PRIMARY,
        TextAlign::Left,
        false,
        true,
    );
    renderer.draw_text(
        "UI Label Untouched",
        RectF::new(20.0, 220.0, 240.0, 32.0),
        14.0,
        600,
        Theme::TEXT_PRIMARY,
        TextAlign::Left,
        true,
        false,
    );
    unsafe {
        assert!(renderer.dc.EndDraw(None, None).is_ok());
    }
    assert!(
        renderer.verify_inter_formats_all_weights(),
        "regular UI typography must remain untouched by custom lyrics font"
    );

    // Reset custom font reverts cleanly to built-in default
    let rev_before_reset = renderer.lyrics_font_revision();
    renderer.reset_lyrics_custom_font();
    assert_eq!(renderer.lyrics_custom_font_family(), None);
    assert!(renderer.lyrics_font_revision() > rev_before_reset);

    // Missing file path returns Err and falls back cleanly without breaking layout creation,
    // and repeating the same missing path on subsequent frames is a no-op (zero disk spam!).
    let err = renderer.set_lyrics_font_config(1.0, 700, false, r"Z:\nonexistent\missing_font.ttf");
    assert!(err.is_err());
    assert_eq!(renderer.lyrics_custom_font_family(), None);
    let rev_after_err = renderer.lyrics_font_revision();
    assert_eq!(
        renderer
            .set_lyrics_font_config(1.0, 700, false, r"Z:\nonexistent\missing_font.ttf")
            .expect("cached failed path must not re-fail per frame"),
        None
    );
    assert_eq!(renderer.lyrics_font_revision(), rev_after_err);
    assert!(renderer
        .create_lyrics_text_layout("恢复默认字体 Fallback", 28.0, 700, 520.0, TextAlign::Left)
        .is_some());

    // 4. Independent Western/Latin custom font loaded alongside the base/Chinese font.
    let layout_family_at = |layout: &IDWriteTextLayout, pos: u32| -> String {
        unsafe {
            let mut len = 0u32;
            if layout.GetFontFamilyNameLength(pos, &mut len, None).is_err() || len == 0 {
                return String::new();
            }
            let mut buf = vec![0u16; (len as usize) + 1];
            if layout.GetFontFamilyName(pos, &mut buf, None).is_err() {
                return String::new();
            }
            String::from_utf16_lossy(&buf[..(len as usize)])
        }
    };
    let latin_src = [r"C:\Windows\Fonts\segoeui.ttf", r"C:\Windows\Fonts\arial.ttf"]
        .into_iter()
        .find(|p| Path::new(p).is_file());
    let latin_font = latin_src.and_then(|src| {
        import_custom_font_file_into(Path::new(src), &dst_dir).ok()
    });
    if let Some((latin_path, latin_family)) = latin_font {
        let style = LyricsFontStyle {
            lyrics_font_scale: 1.0,
            lyrics_font_weight: 700,
            lyrics_font_italic: false,
            lyrics_custom_font_path: managed_str.clone(),
            lyrics_custom_font_family: family_name.clone(),
            lyrics_latin_custom_font_path: latin_path.to_string_lossy().into_owned(),
            lyrics_latin_custom_font_family: latin_family.clone(),
            language_fonts: Vec::new(),
        };
        let resolved_base = renderer
            .set_lyrics_font_style(&style)
            .expect("load base + latin custom fonts");
        assert_eq!(resolved_base, Some(family_name.clone()));
        assert_eq!(
            renderer.lyrics_latin_custom_font_family(),
            Some(latin_family.as_str())
        );
        let (mixed_layout, _) = renderer
            .create_lyrics_text_layout("Hello 世界", 28.0, 700, 520.0, TextAlign::Left)
            .expect("mixed-script custom font layout");
        assert_eq!(layout_family_at(&mixed_layout, 0), latin_family);
        assert_eq!(layout_family_at(&mixed_layout, 6), family_name);
        let (latin_line_layout, _) = renderer
            .create_lyrics_text_layout("Hello world", 28.0, 700, 520.0, TextAlign::Left)
            .expect("western-only custom font layout");
        assert_eq!(layout_family_at(&latin_line_layout, 0), latin_family);

        let japanese = Path::new(r"C:\Windows\Fonts\YuGothR.ttc");
        if japanese.is_file() {
            let family = probe_custom_font_family(japanese).expect("Japanese family");
            let mut localized = style.clone();
            localized.language_fonts.push(LanguageLyricsFont {
                language_tag: "ja".into(),
                font_path: japanese.to_string_lossy().into_owned(),
                font_family: family.clone(),
            });
            renderer.set_lyrics_font_style(&localized).expect("Japanese font");
            let revision = renderer.lyrics_font_revision();
            let (line, _) = renderer.create_lyrics_text_layout_localized(
                "夜空の歌 ABC 星", 28.0, 700, 520.0, TextAlign::Left,
                LyricsLatinLetterSpacing::Standard, Some("ja-JP"), &[(9, 1, "zh".into())],
            ).expect("localized layout");
            assert_eq!(layout_family_at(&line, 0), family);
            assert_eq!(layout_family_at(&line, 2), family);
            assert_eq!(layout_family_at(&line, 5), latin_family);
            assert_eq!(layout_family_at(&line, 9), family_name);
            renderer.set_lyrics_font_style(&localized).expect("reuse fonts");
            assert_eq!(renderer.lyrics_font_revision(), revision);
            localized.language_fonts.push(LanguageLyricsFont {
                language_tag: "ko".into(),
                font_path: missing.to_string_lossy().into_owned(),
                font_family: "Missing".into(),
            });
            assert!(renderer.set_lyrics_font_style(&localized).is_err());
            let rev = renderer.lyrics_font_revision();
            renderer.set_lyrics_font_style(&localized).expect("cached missing language font");
            assert_eq!(renderer.lyrics_font_revision(), rev);
            let (line, _) = renderer.create_lyrics_text_layout(
                "夜空の歌", 28.0, 700, 520.0, TextAlign::Left,
            ).expect("untagged Japanese fallback");
            assert_eq!(layout_family_at(&line, 0), family);
            renderer.set_lyrics_font_style(&style).expect("reset language overrides");
        }

        // Resetting the base font preserves the independent Latin override.
        renderer.reset_lyrics_custom_font();
        assert_eq!(renderer.lyrics_custom_font_family(), None);
        assert_eq!(
            renderer.lyrics_latin_custom_font_family(),
            Some(latin_family.as_str())
        );
        let (latin_only_layout, _) = renderer
            .create_lyrics_text_layout("Hello 世界", 28.0, 700, 520.0, TextAlign::Left)
            .expect("latin-only custom font layout");
        assert_eq!(layout_family_at(&latin_only_layout, 0), latin_family);
        assert_ne!(layout_family_at(&latin_only_layout, 6), latin_family);

        // Resetting Latin leaves no custom lyrics font active.
        renderer.reset_lyrics_latin_custom_font();
        assert_eq!(renderer.lyrics_latin_custom_font_family(), None);
        let (plain_layout, _) = renderer
            .create_lyrics_text_layout("Hello 世界", 28.0, 700, 520.0, TextAlign::Left)
            .expect("plain layout after latin reset");
        assert_ne!(layout_family_at(&plain_layout, 0), latin_family);
    }

    drop(renderer);
    unsafe {
        let _ = DestroyWindow(hwnd);
    }
}

/// Picking an MP4 as the custom background must put decoded video pixels on screen
/// (regression: a mistyped `MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING` GUID left H.264 unable to
/// convert to RGB32, so the worker never produced a frame and the default canvas stayed visible).
#[cfg(feature = "full-app")]
#[test]
fn custom_video_background_renders_decoded_frames() {
    let video = std::env::temp_dir().join(format!("amlight_bg_video_qa_{}.mp4", std::process::id()));
    if !crate::custom_bg::win_engine::write_test_h264_mp4(&video, 320, 240, 30) {
        eprintln!("SKIP: no MediaFoundation H.264 encoder on this host");
        return;
    }
    unsafe extern "system" fn test_wnd_proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        DefWindowProcW(h, m, w, l)
    }
    let (win_w, win_h) = (1280u32, 720u32);
    let hwnd = unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let hinst: HINSTANCE = GetModuleHandleW(None).unwrap_or_default().into();
        let cls = w!("AMLightCustomVideoBgTestHost");
        let wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(test_wnd_proc),
            hInstance: hinst,
            lpszClassName: cls,
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);
        CreateWindowExW(
            WS_EX_NOREDIRECTIONBITMAP,
            cls,
            PCWSTR(w!("AM Light Custom Video Bg Test").as_ptr()),
            WS_POPUP,
            0,
            0,
            win_w as i32,
            win_h as i32,
            None,
            None,
            Some(hinst),
            None,
        )
        .expect("CreateWindowExW for custom video bg test")
    };
    let mut renderer = D2DRenderer::new(hwnd, win_w, win_h, 1.0).expect("D2DRenderer::new");
    let cfg = CustomBgConfig {
        mode: CustomBgMode::CustomMedia,
        color_rgb: [18, 22, 32],
        media_path: video.to_string_lossy().into_owned(),
        dim: 0.0,
        blur_dip: 0.0,
        ..Default::default()
    };
    let area = RectF::new(0.0, 0.0, win_w as f32, win_h as f32);
    assert!(renderer.has_active_custom_bg_animation(&cfg, false));

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    let drew = loop {
        renderer.begin_draw(Color::rgb(0, 0, 0));
        let drew = renderer.draw_custom_background(area, &cfg, false);
        unsafe {
            assert!(renderer.dc.EndDraw(None, None).is_ok());
        }
        if drew || std::time::Instant::now() > deadline {
            break drew;
        }
        std::thread::sleep(std::time::Duration::from_millis(30));
    };
    assert_eq!(renderer.loaded_custom_bg_media_kind(), CustomBgMediaKind::Video);
    assert!(drew, "video background never produced a frame");
    assert!(renderer.has_active_custom_bg_animation(&cfg, false));

    let (w, _h, px) = renderer.readback_backbuffer_bgra().expect("readback video bg");
    let at = |x: u32, y: u32| {
        let i = ((y * w + x) * 4) as usize;
        (px[i], px[i + 1], px[i + 2])
    };
    let (b, g, r) = at(640, 180);
    assert!(r > 180 && g < 80 && b < 80, "upper half must show red video pixels, got bgr=({b},{g},{r})");
    let (b, g, r) = at(640, 540);
    assert!(b > 180 && g < 80 && r < 80, "lower half must show blue video pixels, got bgr=({b},{g},{r})");

    // Verify blur path also renders real blurred video pixels (not a dark blank cache)
    let blur_cfg = CustomBgConfig {
        blur_dip: 12.0,
        ..cfg.clone()
    };
    renderer.begin_draw(Color::rgb(0, 0, 0));
    assert!(renderer.draw_custom_background(area, &blur_cfg, false));
    unsafe {
        assert!(renderer.dc.EndDraw(None, None).is_ok());
    }
    let (bw, _, bpx) = renderer.readback_backbuffer_bgra().expect("readback blurred video bg");
    let bi_top = ((120 * bw + 640) * 4) as usize;
    let bi_bot = ((600 * bw + 640) * 4) as usize;
    assert!(
        bpx[bi_top + 2] > 180 && bpx[bi_bot] > 180,
        "blurred video bg must preserve vivid red top & blue bottom"
    );

    // Re-render crisp unblurred video frame for visual proof PNG
    renderer.begin_draw(Color::rgb(0, 0, 0));
    assert!(renderer.draw_custom_background(area, &cfg, false));
    unsafe {
        assert!(renderer.dc.EndDraw(None, None).is_ok());
    }
    assert_eq!(renderer.total_d2d_end_draw_errors(), 0);

    // Under reduce_motion=true, once the first video frame is uploaded, animation wakes stop (0% CPU)
    assert!(!renderer.has_active_custom_bg_animation(&cfg, true));

    if let Some(dir) = std::env::var_os("AM_LIGHT_PROOF_DIR").filter(|v| !v.is_empty()) {
        let dir = std::path::PathBuf::from(dir);
        let _ = std::fs::create_dir_all(&dir);
        renderer
            .save_backbuffer_to_png(&dir.join("custom_video_bg_1280x720.png"))
            .expect("save video bg png");
    }
    renderer.release_custom_bg_resources();

    // Verify reduce_motion=true still wakes BEFORE first frame arrives so poster frame displays!
    assert!(renderer.has_active_custom_bg_animation(&cfg, true));
    let _ = std::fs::remove_file(&video);
    unsafe {
        let _ = DestroyWindow(hwnd);
    }
}

#[test]
fn draw_rounded_artwork_with_underlay_and_crisp_repeat_one() {
    unsafe extern "system" fn test_wnd_proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        DefWindowProcW(h, m, w, l)
    }
    let hwnd = unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let hinst: HINSTANCE = GetModuleHandleW(None).unwrap_or_default().into();
        let cls = w!("AMLightUnderlayArtworkUnitTestHost");
        let wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(test_wnd_proc),
            hInstance: hinst,
            lpszClassName: cls,
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);
        CreateWindowExW(
            WS_EX_NOREDIRECTIONBITMAP,
            cls,
            PCWSTR(w!("AM Light Underlay Artwork Test").as_ptr()),
            WS_POPUP,
            0,
            0,
            320,
            240,
            None,
            None,
            Some(hinst),
            None,
        )
        .expect("CreateWindowExW for underlay artwork test")
    };

    let mut renderer = D2DRenderer::new(hwnd, 320, 240, 1.0).expect("D2DRenderer::new");
    let rect = RectF::new(20.0, 20.0, 140.0, 140.0);

    renderer.begin_draw(Color::rgb(12, 12, 16));
    assert!(!renderer.draw_rounded_artwork_with_underlay(None, None, true, rect, 12.0, 1.0));
    assert!(!renderer.draw_rounded_artwork_with_underlay(
        Some(""),
        Some("  "),
        true,
        rect,
        12.0,
        1.0
    ));

    let fb_url = "https://p1.music.126.net/card_thumb_only/cover_a.jpg";
    let prim_url = "https://p4.music.126.net/detail_hero_only/cover_b.jpg";
    let bmp_fb = make_test_bmp(128, 128, 40, 120, 210);
    let bmp_prim = make_test_bmp(256, 256, 210, 80, 120);

    // 1. Only fallback cached -> draws fallback seamlessly and returns true
    assert!(renderer.insert_artwork_bytes(fb_url.to_string(), &bmp_fb, false));
    assert!(renderer.draw_rounded_artwork_with_underlay(
        Some(prim_url),
        Some(fb_url),
        true,
        rect,
        12.0,
        1.0
    ));

    // 2. Primary uploads as brand-new (inside 180ms fade_in_start window) with different stem ->
    //    underlay crossfade draws fallback underneath + fading primary on top (NO dark BG_ELEVATED dip!)
    assert!(renderer.insert_artwork_bytes(prim_url.to_string(), &bmp_prim, true));
    let fb_stem = crate::viz_support::artwork_canonical_stem(fb_url);
    let prim_stem = crate::viz_support::artwork_canonical_stem(prim_url);
    assert_ne!(fb_stem, prim_stem);
    let fb_lru_before = renderer.thumb_cache.get(&fb_stem).unwrap().last_used.get();
    let prim_lru_before = renderer.hero_cache.get(&prim_stem).unwrap().last_used.get();

    assert!(renderer.draw_rounded_artwork_with_underlay(
        Some(prim_url),
        Some(fb_url),
        true,
        rect,
        12.0,
        1.0
    ));
    let fb_lru_after = renderer.thumb_cache.get(&fb_stem).unwrap().last_used.get();
    let prim_lru_after = renderer.hero_cache.get(&prim_stem).unwrap().last_used.get();
    assert!(
        fb_lru_after > fb_lru_before && prim_lru_after > prim_lru_before,
        "crossfade underlay must touch & composite BOTH fallback and fading primary"
    );

    // 3. Crisp Repeat & RepeatOne vector glyphs at 15px, 17px, and 20px @ 100% DPI:
    //    verify pixel-level negative space around the center "1" so it never smudges into rails!
    let icon_bg = Color::rgb(26, 26, 31);
    renderer.fill_rect(RectF::new(168.0, 10.0, 144.0, 100.0), icon_bg);
    let r15_all = RectF::new(176.0, 20.0, 15.0, 15.0);
    let r15_one = RectF::new(176.0, 56.0, 15.0, 15.0);
    let r17_all = RectF::new(212.0, 20.0, 17.0, 17.0);
    let r17_one = RectF::new(212.0, 56.0, 17.0, 17.0);
    let r20_all = RectF::new(252.0, 20.0, 20.0, 20.0);
    let r20_one = RectF::new(252.0, 56.0, 20.0, 20.0);
    for (icon, box_r) in [
        (SfIcon::Repeat, r15_all),
        (SfIcon::RepeatOne, r15_one),
        (SfIcon::Repeat, r17_all),
        (SfIcon::RepeatOne, r17_one),
        (SfIcon::Repeat, r20_all),
        (SfIcon::RepeatOne, r20_one),
    ] {
        renderer.draw_icon(icon, box_r, Color::rgb(255, 255, 255));
    }

    unsafe {
        assert!(renderer.dc.EndDraw(None, None).is_ok());
    }

    if let Ok(out_png) = std::env::var("AM_LIGHT_TEST_REPEAT_PNG") {
        let _ = renderer.save_backbuffer_to_png(Path::new(&out_png));
    }

    // Readback GPU pixels and verify "1" is bright in center with dark negative space above/below!
    let (bw, bh, bgra) = renderer
        .readback_backbuffer_bgra()
        .expect("readback RepeatOne backbuffer");
    let luma_at = |x: u32, y: u32| -> u8 {
        if x >= bw || y >= bh {
            return 0;
        }
        let i = ((y * bw + x) * 4) as usize;
        let b = bgra[i] as u32;
        let g = bgra[i + 1] as u32;
        let r = bgra[i + 2] as u32;
        ((r * 299 + g * 587 + b * 114) / 1000) as u8
    };

    for (label, rep_box, one_box) in [
        ("15px", r15_all, r15_one),
        ("17px", r17_all, r17_one),
        ("20px", r20_all, r20_one),
    ] {
        let cx_rep = rep_box.center_x().round() as u32;
        let cy_rep = rep_box.center_y().round() as u32;
        assert!(
            luma_at(cx_rep, cy_rep) < 55,
            "{label} Repeat center must stay hollow dark, got luma={}",
            luma_at(cx_rep, cy_rep)
        );

        let cx_one = one_box.center_x().round() as u32;
        let cy_one = one_box.center_y().round() as u32;
        let center_peak = ((cx_one.saturating_sub(1))..=(cx_one + 1))
            .map(|x| luma_at(x, cy_one))
            .max()
            .unwrap_or(0);
        assert!(
            center_peak >= 165,
            "{label} RepeatOne center '1' must be crisp bright white, got peak luma={center_peak}"
        );

        // Scan vertical center stem column from top rail -> center -> bottom rail:
        // must exhibit dark negative-space gap both ABOVE and BELOW the "1" inside the loop!
        let y_top = one_box.y.floor() as u32;
        let y_bot = one_box.bottom().ceil() as u32;
        let stem_x = (one_box.center_x() + one_box.w * 0.01).round() as u32;
        let min_above = (y_top + 1..cy_one)
            .map(|y| luma_at(stem_x, y))
            .min()
            .unwrap_or(255);
        let min_below = ((cy_one + 1)..y_bot)
            .map(|y| luma_at(stem_x, y))
            .min()
            .unwrap_or(255);
        assert!(
            min_above < 95 && min_below < 95,
            "{label} RepeatOne '1' must have clear dark gap from top/bottom rails (min_above={min_above}, min_below={min_below})"
        );
    }

    drop(renderer);
    unsafe {
        let _ = DestroyWindow(hwnd);
    }
}

#[test]
fn liquid_glass_vertical_rim_dither_expand_and_custom_bg_pixel_qa() {
    // 1. Verify album backdrop HSL velvet color derivation matches iPadOS 26 calibration
    let cpop_pal = [
        Color::rgb(198, 55, 99),
        Color::rgb(129, 23, 61),
        Color::rgb(90, 20, 48),
        Color::rgb(160, 40, 80),
    ];
    let (ctop, cbot, cglow, csb) = D2DRenderer::derive_album_backdrop_colors(&cpop_pal);
    assert!(
        ctop.r > ctop.b && ctop.r > ctop.g * 2.0,
        "magenta cover must preserve crimson/magenta hue, got {ctop:?}"
    );
    let ctop_l = 0.5 * (ctop.r.max(ctop.g).max(ctop.b) + ctop.r.min(ctop.g).min(ctop.b));
    assert!(
        (0.09..=0.18).contains(&ctop_l),
        "velvet top lightness must stay in WCAG-AAA velvet band, got {ctop_l}"
    );
    assert!(cglow.r > ctop.r && cbot.r <= ctop.r && csb.r > csb.g);

    let neutral_pal = [Color::rgb(190, 188, 189); 4];
    let (ntop, nbot, _, _) = D2DRenderer::derive_album_backdrop_colors(&neutral_pal);
    assert!((ntop.r - ntop.b).abs() < 0.05 && ntop.r > nbot.r);

    // 2. Spin up offscreen Direct2D/D3D11 renderer for quantitative pixel verification
    unsafe extern "system" fn test_wnd_proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        DefWindowProcW(h, m, w, l)
    }
    let hwnd = unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let hinst: HINSTANCE = GetModuleHandleW(None).unwrap_or_default().into();
        let cls = w!("AMLightGlassOpticsPixelQaHost");
        let wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(test_wnd_proc),
            hInstance: hinst,
            lpszClassName: cls,
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);
        CreateWindowExW(
            WS_EX_NOREDIRECTIONBITMAP,
            cls,
            PCWSTR(w!("AM Light Glass Optics Pixel QA").as_ptr()),
            WS_POPUP,
            0,
            0,
            480,
            360,
            None,
            None,
            Some(hinst),
            None,
        )
        .expect("CreateWindowExW for optics QA")
    };

    let mut renderer = D2DRenderer::new(hwnd, 480, 360, 1.0).expect("D2DRenderer::new");
    let luma_at = |bgra: &[u8], w: u32, x: u32, y: u32| -> f32 {
        let idx = ((y * w + x) * 4) as usize;
        0.0722 * (bgra[idx] as f32)
            + 0.7152 * (bgra[idx + 1] as f32)
            + 0.2126 * (bgra[idx + 2] as f32)
    };

    // (A) Strictly VERTICAL top & bottom specular highlight check (zero 45-deg diagonal bias!)
    renderer.begin_draw(Color::rgb(20, 20, 26));
    renderer.begin_glass_backdrop_snapshot_strips_ex(
        false,
        0.0,
        360.0,
        None,
        BACKDROP_DIRTY_ALL,
    );
    let pill = RectF::new(80.0, 140.0, 320.0, 64.0);
    renderer.draw_liquid_glass(
        pill,
        32.0,
        14.0,
        Color::rgba(20, 22, 28, 0.24),
        Theme::GLASS_RIM_LIGHT,
        false,
    );
    renderer.end_glass_backdrop_snapshot();
    unsafe {
        assert!(renderer.dc.EndDraw(None, None).is_ok());
    }
    let (bw, _bh, px) = renderer.readback_backbuffer_bgra().expect("readback glass pill");
    let top_peak = (139..=142)
        .map(|y| luma_at(&px, bw, 240, y))
        .fold(0.0f32, f32::max);
    let bot_peak = (202..=205)
        .map(|y| luma_at(&px, bw, 240, y))
        .fold(0.0f32, f32::max);
    let left_side = (79..=82)
        .map(|x| luma_at(&px, bw, x, 172))
        .fold(0.0f32, f32::max);
    let right_side = (398..=401)
        .map(|x| luma_at(&px, bw, x, 172))
        .fold(0.0f32, f32::max);
    assert!(
        top_peak > left_side + 15.0 && bot_peak > left_side + 12.0,
        "Top ({top_peak:.1}) and Bottom ({bot_peak:.1}) specular rims must be significantly brighter than quiet Left ({left_side:.1}) & Right ({right_side:.1}) sides"
    );
    // Check exact horizontal symmetry across top-left vs top-right corner arcs (pixel centers
    // 94.5 and 385.5 are equidistant +/-145.5px from pill center 240.0 — zero 45-deg diagonal skew!)
    let tl_arc = luma_at(&px, bw, 94, 146);
    let tr_arc = luma_at(&px, bw, 385, 146);
    assert!(
        (tl_arc - tr_arc).abs() < 4.0,
        "Top-left ({tl_arc:.1}) and top-right ({tr_arc:.1}) arcs must stay vertically symmetric"
    );

    // (B) Left Sidebar zero-banding dithered backdrop
    renderer.begin_draw(Color::rgb(12, 12, 16));
    renderer.draw_dithered_sidebar_backdrop(
        RectF::new(0.0, 0.0, 240.0, 360.0),
        Theme::SIDEBAR_GLASS,
        cpop_pal[0],
        cpop_pal[1],
    );
    unsafe {
        assert!(renderer.dc.EndDraw(None, None).is_ok());
    }
    let (sw, _sh, spx) = renderer.readback_backbuffer_bgra().expect("readback sidebar");
    let mut active_micro_dither_steps = 0u32;
    for y in 20..300u32 {
        let a = spx[((y * sw + 60) * 4 + 2) as usize] as i32;
        let b = spx[(((y + 1) * sw + 60) * 4 + 2) as usize] as i32;
        if (a - b).abs() == 1 {
            active_micro_dither_steps += 1;
        }
        assert!(
            (a - b).abs() <= 4,
            "sidebar vertical jump at y={y} must stay ultra-smooth (got {a} -> {b})"
        );
    }
    assert!(
        active_micro_dither_steps >= 20,
        "dithered sidebar must exhibit active 1-LSB spatial dither transitions, got {active_micro_dither_steps}"
    );

    // (C) Album-click expanding color backdrop (mid-transition rounded sheet -> full bleed)
    let area = RectF::new(0.0, 0.0, 480.0, 360.0);
    let origin = RectF::new(180.0, 120.0, 120.0, 120.0);
    renderer.begin_draw(Color::rgb(14, 14, 18));
    renderer.draw_album_expand_color_backdrop(area, origin, 1.0, cpop_pal, 1.0);
    unsafe {
        assert!(renderer.dc.EndDraw(None, None).is_ok());
    }
    let (ew, _eh, epx) = renderer.readback_backbuffer_bgra().expect("readback expand");
    let ci = ((100 * ew + 120) * 4) as usize;
    assert!(
        epx[ci + 2] > epx[ci + 1] + 20,
        "expanded magenta backdrop must carry real album crimson hue (B={}, G={}, R={})",
        epx[ci],
        epx[ci + 1],
        epx[ci + 2]
    );

    // (D) Animated SVG custom background renders live pixel differences between t=0.0s and t=0.5s
    #[cfg(feature = "full-app")]
    {
        let tmp_dir = std::env::temp_dir();
        let svg_path = tmp_dir.join(format!("amlight_qa_anim_{}.svg", std::process::id()));
        let anim_svg = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 480 360">
            <rect width="480" height="360" fill="#101424"/>
            <circle cx="80" cy="180" r="70" fill="#ff2d55">
                <animate attributeName="cx" values="80;400;80" dur="2s" repeatCount="indefinite"/>
            </circle>
        </svg>"##;
        std::fs::write(&svg_path, anim_svg).expect("write temp anim svg");
        let svg_cfg = CustomBgConfig {
            mode: CustomBgMode::CustomMedia,
            color_rgb: [18, 22, 32],
            media_path: svg_path.to_string_lossy().into_owned(),
            dim: 0.10,
            blur_dip: 0.0,
            ..Default::default()
        };

        renderer.begin_draw(Color::rgb(0, 0, 0));
        assert!(renderer.draw_custom_background_at_time(area, &svg_cfg, 0.0, false));
        unsafe {
            assert!(renderer.dc.EndDraw(None, None).is_ok());
        }
        let (_, _, f0) = renderer.readback_backbuffer_bgra().expect("readback svg t=0");
        assert_eq!(renderer.loaded_custom_bg_media_kind(), CustomBgMediaKind::AnimatedSvg);
        assert!(renderer.has_active_custom_bg_animation(&svg_cfg, false));
        assert!(!renderer.has_active_custom_bg_animation(&svg_cfg, true));

        renderer.begin_draw(Color::rgb(0, 0, 0));
        assert!(renderer.draw_custom_background_at_time(area, &svg_cfg, 0.5, false));
        unsafe {
            assert!(renderer.dc.EndDraw(None, None).is_ok());
        }
        let (_, _, f1) = renderer.readback_backbuffer_bgra().expect("readback svg t=0.5");
        let diff_px = f0
            .chunks_exact(4)
            .zip(f1.chunks_exact(4))
            .filter(|(a, b)| {
                (a[0] as i32 - b[0] as i32).abs()
                    + (a[1] as i32 - b[1] as i32).abs()
                    + (a[2] as i32 - b[2] as i32).abs()
                    > 30
            })
            .count();
        assert!(
            diff_px > 4000,
            "animated SVG must render distinct live frames at t=0.0s vs t=0.5s, got {diff_px} changed pixels"
        );
        renderer.release_custom_bg_resources();
        let _ = std::fs::remove_file(&svg_path);
    }

    // (E) Airy Lyrics soft cover shadow renders cleanly with zero halo above cover top
    renderer.begin_draw(Color::rgb(120, 120, 130));
    let cov = RectF::new(140.0, 90.0, 200.0, 200.0);
    renderer.draw_soft_cover_shadow(cov, 16.0, 8.0, 11.5, 0.14);
    renderer.fill_rounded_rect(cov, 16.0, Color::rgb(220, 220, 220));
    unsafe {
        assert!(renderer.dc.EndDraw(None, None).is_ok());
    }
    let (cw, _, cpx) = renderer.readback_backbuffer_bgra().expect("readback cover shadow");
    let bg_luma = luma_at(&cpx, cw, 20, 20);
    let above_top = luma_at(&cpx, cw, 240, 84);
    let below_bot = luma_at(&cpx, cw, 240, 294);
    assert!(
        (bg_luma - above_top).abs() < 6.0,
        "Lyrics cover shadow must not cast a dark halo above top edge (bg={bg_luma:.1}, above={above_top:.1})"
    );
    assert!(
        below_bot < bg_luma && (bg_luma - below_bot) < bg_luma * 0.24,
        "Lyrics cover shadow below cover must stay airy (<24% darkening, bg={bg_luma:.1}, below={below_bot:.1})"
    );

    // (F) Verify push_rounded_opacity_layer & push_rounded_clip mask curved corners cleanly
    renderer.begin_draw(Color::rgb(10, 10, 14));
    let mask_rect = RectF::new(100.0, 80.0, 160.0, 160.0);
    assert!(renderer.push_rounded_opacity_layer(mask_rect, 48.0, 0.85));
    renderer.fill_rect(mask_rect, Color::rgb(255, 255, 255));
    renderer.pop_layer();
    assert!(!renderer.push_rounded_clip(RectF::new(0.0, 0.0, 0.0, 0.0), 10.0));
    unsafe {
        assert!(renderer.dc.EndDraw(None, None).is_ok());
    }
    let (mw, _, mpx) = renderer.readback_backbuffer_bgra().expect("readback rounded mask");
    let corner_luma = luma_at(&mpx, mw, 102, 82);
    let center_luma = luma_at(&mpx, mw, 180, 160);
    assert!(
        corner_luma < 25.0 && center_luma > 180.0,
        "rounded opacity layer must mask curved corners (corner={corner_luma:.1}, center={center_luma:.1})"
    );

    assert_eq!(renderer.total_d2d_end_draw_errors(), 0);
    drop(renderer);
    unsafe {
        let _ = DestroyWindow(hwnd);
    }
}

#[test]
fn continuous_squircle_bezier_geometry_symmetry_bounds_shoulder_and_circle_preservation() {
    fn eval_cubic(p0: (f32, f32), seg: CubicSeg2D, t: f32) -> (f32, f32) {
        let u = 1.0 - t;
        let x = u * u * u * p0.0
            + 3.0 * u * u * t * seg.c1.0
            + 3.0 * u * t * t * seg.c2.0
            + t * t * t * seg.end.0;
        let y = u * u * u * p0.1
            + 3.0 * u * u * t * seg.c1.1
            + 3.0 * u * t * t * seg.c2.1
            + t * t * t * seg.end.1;
        (x, y)
    }

    fn eval_cubic_curvature(p0: (f32, f32), seg: CubicSeg2D, t: f32) -> f32 {
        let u = 1.0 - t;
        let dx = 3.0 * u * u * (seg.c1.0 - p0.0)
            + 6.0 * u * t * (seg.c2.0 - seg.c1.0)
            + 3.0 * t * t * (seg.end.0 - seg.c2.0);
        let dy = 3.0 * u * u * (seg.c1.1 - p0.1)
            + 6.0 * u * t * (seg.c2.1 - seg.c1.1)
            + 3.0 * t * t * (seg.end.1 - seg.c2.1);
        let ddx = 6.0 * u * (seg.c2.0 - 2.0 * seg.c1.0 + p0.0)
            + 6.0 * t * (seg.end.0 - 2.0 * seg.c2.0 + seg.c1.0);
        let ddy = 6.0 * u * (seg.c2.1 - 2.0 * seg.c1.1 + p0.1)
            + 6.0 * t * (seg.end.1 - 2.0 * seg.c2.1 + seg.c1.1);
        let sp = dx.hypot(dy).max(1e-6);
        (dx * ddy - dy * ddx).abs() / (sp * sp * sp)
    }

    // 1. Sharp rectangle fast path (r <= 0.25)
    assert!(matches!(
        build_continuous_rounded_rect_path(RectF::new(0.0, 0.0, 120.0, 80.0), 0.2),
        ContinuousRectPath::Rect(_)
    ));

    // 2. Exact circle preservation (w == h == 2r -> zero squircle distortion!)
    let circle = build_continuous_rounded_rect_path(RectF::new(0.0, 0.0, 68.0, 68.0), 34.0);
    match circle {
        ContinuousRectPath::Circle { start, cubics } => {
            let mut cur = start;
            for seg in cubics {
                for step in 0..=16 {
                    let pt = eval_cubic(cur, seg, step as f32 / 16.0);
                    let dist = (pt.0 - 34.0).hypot(pt.1 - 34.0);
                    assert!(
                        (dist - 34.0).abs() < 0.02,
                        "exact circle must stay circular (dist={dist:.4} at {pt:?})"
                    );
                }
                cur = seg.end;
            }
            assert!((cur.0 - start.0).abs() < 1e-4 && (cur.1 - start.1).abs() < 1e-4);
        }
        other => panic!("expected ContinuousRectPath::Circle, got {other:?}"),
    }

    // 3. Standard 180x180 r=18 card: 4-way symmetry, exact bounds, shoulder > r, G2 curvature, diagonal fullness
    let (w, h, r) = (180.0_f32, 180.0_f32, 18.0_f32);
    let path = build_continuous_rounded_rect_path(RectF::new(0.0, 0.0, w, h), r);
    let ContinuousRectPath::Path {
        start,
        commands,
        shoulder_p,
        effective_smoothing,
        arc_radius,
    } = path
    else {
        panic!("expected ContinuousRectPath::Path for 180x180 r=18");
    };

    assert!(
        (shoulder_p - APPLE_CONTINUOUS_SHOULDER_MULT * r).abs() < 1e-3 && shoulder_p > r * 1.5,
        "shoulder must extend smoothly beyond r (p={shoulder_p:.3}, r={r})"
    );
    assert!((effective_smoothing - APPLE_CONTINUOUS_SMOOTHING).abs() < 1e-5);

    let mut samples = Vec::new();
    let mut cur = start;
    let mut first_corner_cubics: Vec<((f32, f32), CubicSeg2D)> = Vec::new();
    for cmd in &commands {
        match *cmd {
            PathCmd2D::Line(end) => {
                for i in 0..=4 {
                    let t = i as f32 / 4.0;
                    samples.push((cur.0 + (end.0 - cur.0) * t, cur.1 + (end.1 - cur.1) * t));
                }
                cur = end;
            }
            PathCmd2D::Cubic(seg) => {
                if first_corner_cubics.len() < 3 {
                    first_corner_cubics.push((cur, seg));
                }
                for i in 0..=20 {
                    samples.push(eval_cubic(cur, seg, i as f32 / 20.0));
                }
                cur = seg.end;
            }
        }
    }
    assert!(
        (cur.0 - start.0).abs() < 1e-3 && (cur.1 - start.1).abs() < 1e-3,
        "continuous path must close cleanly back at start"
    );

    // Exact [0..w] x [0..h] bounding box
    let min_x = samples.iter().map(|p| p.0).fold(f32::INFINITY, f32::min);
    let max_x = samples.iter().map(|p| p.0).fold(f32::NEG_INFINITY, f32::max);
    let min_y = samples.iter().map(|p| p.1).fold(f32::INFINITY, f32::min);
    let max_y = samples.iter().map(|p| p.1).fold(f32::NEG_INFINITY, f32::max);
    assert!(min_x >= -1e-4 && min_x <= 1e-4, "min_x={min_x}");
    assert!((max_x - w).abs() <= 1e-3, "max_x={max_x}");
    assert!(min_y >= -1e-4 && min_y <= 1e-4, "min_y={min_y}");
    assert!((max_y - h).abs() <= 1e-3, "max_y={max_y}");

    // Exact 4-way reflection symmetry: every sampled point matches its 3 mirrors
    for &(px, py) in &samples {
        for &(mx, my) in &[(w - px, py), (px, h - py), (w - px, h - py)] {
            let best_dist = samples
                .iter()
                .map(|&(qx, qy)| (qx - mx).hypot(qy - my))
                .fold(f32::INFINITY, f32::min);
            assert!(
                best_dist < 0.15,
                "4-way symmetry mismatch for ({px:.2},{py:.2}) -> mirror ({mx:.2},{my:.2}), min_dist={best_dist:.4}"
            );
        }
    }

    // Exact G2 curvature continuity on first corner (TR):
    // Cubic 0 (incoming shoulder): kappa(0) == 0, kappa(1) == 1/arc_radius
    let (sh_p0, sh_seg) = first_corner_cubics[0];
    let (arc_p0, arc_seg) = first_corner_cubics[1];
    let k_start = eval_cubic_curvature(sh_p0, sh_seg, 0.0);
    let k_join_sh = eval_cubic_curvature(sh_p0, sh_seg, 1.0);
    let k_join_arc = eval_cubic_curvature(arc_p0, arc_seg, 0.0);
    assert!(k_start < 1e-5, "shoulder must start with zero curvature κ(0)={k_start}");
    assert!(
        (k_join_sh - 1.0 / arc_radius).abs() < 1e-3 && (k_join_arc - 1.0 / arc_radius).abs() < 1e-3,
        "shoulder/arc junction must be G2-continuous: k_sh={k_join_sh:.5}, k_arc={k_join_arc:.5}, target={:.5}",
        1.0 / arc_radius
    );

    // Smooth shoulder departure beyond r: at top-right shoulder u = r (x = w - r), y must already curve inward (> 0.05)
    let mut y_near_r = None;
    for i in 0..=200 {
        let pt = eval_cubic(sh_p0, sh_seg, i as f32 / 200.0);
        if (pt.0 - (w - r)).abs() < 0.25 {
            y_near_r = Some(pt.1);
            break;
        }
    }
    assert!(
        y_near_r.unwrap_or(0.0) > 0.05,
        "continuous shoulder must already curve smoothly inward at u=r (got y={y_near_r:?})"
    );

    // Characteristic squircle diagonal fullness distinct from circular arc
    let arc_mid = eval_cubic(arc_p0, arc_seg, 0.5);
    let diag_inset = (w - arc_mid.0).hypot(arc_mid.1);
    let expected_diag = continuous_corner_diagonal_inset(w, h, r);
    let circular_diag = r * (std::f32::consts::SQRT_2 - 1.0);
    assert!(
        (diag_inset - expected_diag).abs() < 0.01,
        "Bezier diagonal inset ({diag_inset:.4}) must match analytical formula ({expected_diag:.4})"
    );
    assert!(
        circular_diag - diag_inset > 0.35,
        "squircle corner must be measurably fuller along 45° diagonal than circular arc (circ={circular_diag:.3}, squircle={diag_inset:.3})"
    );

    // 4. Full capsule/pill (400x60, r=30) smoothly tapers to exact circular endcaps (zero pinch)
    let pill = build_continuous_rounded_rect_path(RectF::new(0.0, 0.0, 400.0, 60.0), 30.0);
    match pill {
        ContinuousRectPath::Path {
            effective_smoothing,
            shoulder_p,
            start,
            commands,
            ..
        } => {
            assert!(effective_smoothing <= 1e-4, "full pill must taper smoothing to 0");
            assert!((shoulder_p - 30.0).abs() < 1e-4);
            // Verify right semicircle center (370, 30) distance == 30.0 everywhere on right endcap
            let mut cur = start;
            for cmd in commands {
                match cmd {
                    PathCmd2D::Line(e) => cur = e,
                    PathCmd2D::Cubic(seg) => {
                        for i in 0..=12 {
                            let pt = eval_cubic(cur, seg, i as f32 / 12.0);
                            if pt.0 >= 370.0 {
                                let d = (pt.0 - 370.0).hypot(pt.1 - 30.0);
                                assert!(
                                    (d - 30.0).abs() < 0.02,
                                    "capsule endcap must stay circular (d={d:.4} at {pt:?})"
                                );
                            }
                        }
                        cur = seg.end;
                    }
                }
            }
        }
        other => panic!("expected ContinuousRectPath::Path for capsule, got {other:?}"),
    }
}

#[test]
fn continuous_squircle_lru_cache_reuse_and_non_identity_transform_accuracy() {
    unsafe extern "system" fn sq_wnd_proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        DefWindowProcW(h, m, w, l)
    }
    let hwnd = unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let hinst: HINSTANCE = GetModuleHandleW(None).unwrap_or_default().into();
        let cls = w!("AMLightSquircleLruTransformTestHost");
        let wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(sq_wnd_proc),
            hInstance: hinst,
            lpszClassName: cls,
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);
        CreateWindowExW(
            WS_EX_NOREDIRECTIONBITMAP,
            cls,
            PCWSTR(w!("AM Light Squircle LRU Test").as_ptr()),
            WS_POPUP,
            0,
            0,
            320,
            240,
            None,
            None,
            Some(hinst),
            None,
        )
        .expect("CreateWindowExW")
    };

    let renderer = D2DRenderer::new(hwnd, 320, 240, 1.0).expect("D2DRenderer::new");

    // 1. Verify LRU cache hit reuse (0 repeat builds across positions, strokes, gradients, clips)
    renderer.reset_squircle_geom_build_count();
    renderer.begin_draw(Color::rgb(0, 0, 0));
    for &(x, y) in &[(10.0, 10.0), (140.0, 10.0), (10.0, 110.0), (140.0, 110.0)] {
        let r = RectF::new(x, y, 120.0, 80.0);
        renderer.fill_rounded_rect(r, 16.0, Color::rgb(40, 80, 160));
        renderer.stroke_rounded_rect(r, 16.0, Color::rgba(255, 255, 255, 0.4), 1.0);
        renderer.fill_linear_gradient_rect(
            r,
            16.0,
            x,
            y,
            x,
            y + 80.0,
            Color::rgba(255, 255, 255, 0.2),
            Color::rgba(0, 0, 0, 0.2),
        );
        if renderer.push_rounded_clip(r, 16.0) {
            renderer.fill_rect(r, Color::rgba(255, 255, 255, 0.05));
            renderer.pop_layer();
        }
    }
    unsafe {
        assert!(renderer.dc.EndDraw(None, None).is_ok());
    }
    assert_eq!(
        renderer.squircle_geom_build_count(),
        1,
        "16 operations on identical (120x80, r=16) across 4 positions must build unit geometry exactly ONCE"
    );
    assert_eq!(renderer.squircle_geom_cache_len(), 1);

    // Steady-state second frame: 0 new geometry builds!
    renderer.reset_squircle_geom_build_count();
    renderer.begin_draw(Color::rgb(0, 0, 0));
    renderer.fill_rounded_rect(RectF::new(24.0, 24.0, 120.0, 80.0), 16.0, Color::rgb(90, 140, 220));
    renderer.stroke_rounded_rect(RectF::new(24.0, 24.0, 120.0, 80.0), 16.0, Color::rgb(255, 255, 255), 1.5);
    unsafe {
        assert!(renderer.dc.EndDraw(None, None).is_ok());
    }
    assert_eq!(
        renderer.squircle_geom_build_count(),
        0,
        "steady-state repeated size must incur 0 geometry builds"
    );

    // 2. Verify non-identity parent DC transform composition (scale + translate) and restoration
    renderer.begin_draw(Color::rgb(0, 0, 0));
    let parent_xf = Matrix3x2 {
        M11: 2.0,
        M12: 0.0,
        M21: 0.0,
        M22: 1.5,
        M31: 40.0,
        M32: 20.0,
    };
    unsafe {
        renderer.dc.SetTransform(&parent_xf);
    }
    // Rect (10, 10, 40, 40) under scale(2.0, 1.5) + translate(40, 20) -> screen [60..140] x [35..95]
    let local_rect = RectF::new(10.0, 10.0, 40.0, 40.0);
    renderer.fill_rounded_rect(local_rect, 10.0, Color::rgb(240, 60, 100));
    renderer.stroke_rounded_rect(local_rect, 10.0, Color::rgb(255, 220, 230), 1.0);
    let mut after_xf = Matrix3x2::identity();
    unsafe {
        renderer.dc.GetTransform(&mut after_xf);
        renderer.dc.SetTransform(&Matrix3x2::identity());
        assert!(renderer.dc.EndDraw(None, None).is_ok());
    }
    assert_eq!(
        (
            after_xf.M11,
            after_xf.M12,
            after_xf.M21,
            after_xf.M22,
            after_xf.M31,
            after_xf.M32
        ),
        (
            parent_xf.M11,
            parent_xf.M12,
            parent_xf.M21,
            parent_xf.M22,
            parent_xf.M31,
            parent_xf.M32
        ),
        "fill_rounded_rect and stroke_rounded_rect must restore the exact active DC transform"
    );

    let (bw, _bh, px) = renderer.readback_backbuffer_bgra().expect("readback");
    let red_at = |x: u32, y: u32| -> u8 { px[((y * bw + x) * 4 + 2) as usize] };
    // Inside transformed bounds [60..140] x [35..95]: center (100, 65) must be bright coral-red
    assert!(red_at(100, 65) > 200, "transformed interior must be filled (R={})", red_at(100, 65));
    // Just outside transformed bounds: must remain black
    assert!(red_at(55, 65) < 10, "left of transformed rect must stay black");
    assert!(red_at(145, 65) < 10, "right of transformed rect must stay black");
    assert!(red_at(100, 30) < 10, "above transformed rect must stay black");
    assert!(red_at(100, 100) < 10, "below transformed rect must stay black");
    // Top-left sharp corner pixel (61, 36) of transformed squircle must be clipped/transparent
    assert!(red_at(61, 36) < 20, "top-left corner must be curved, not sharp (R={})", red_at(61, 36));
    assert_eq!(renderer.total_d2d_end_draw_errors(), 0);

    drop(renderer);
    unsafe {
        let _ = DestroyWindow(hwnd);
    }
}

#[test]
fn continuous_squircle_source_hygiene_zero_circular_d2d_calls() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("src")
        .join("d2d_renderer");
    let forbidden = [
        "FillRoundedRectangle",
        "DrawRoundedRectangle",
        "CreateRoundedRectangleGeometry",
        "D2D1_ROUNDED_RECT",
    ];
    for entry in std::fs::read_dir(&dir).expect("read src/d2d_renderer") {
        let path = entry.expect("dir entry").path();
        if path.extension().and_then(|s| s.to_str()) != Some("rs") {
            continue;
        }
        if path.file_name().and_then(|s| s.to_str()) == Some("tests.rs") {
            continue;
        }
        let content = std::fs::read_to_string(&path).expect("read source");
        for (idx, line) in content.lines().enumerate() {
            let trimmed = line.trim_start();
            if trimmed.starts_with("//") {
                continue;
            }
            for pat in forbidden {
                assert!(
                    !trimmed.contains(pat),
                    "Forbidden circular Direct2D rounded-rect API `{pat}` found in {}:{}: {}",
                    path.display(),
                    idx + 1,
                    trimmed
                );
            }
        }
    }
}

#[test]
fn eval_progress_arc_geometry_angles_clamping_and_invalid_inputs() {
    let (cx, cy, r) = (100.0f32, 80.0f32, 20.0f32);
    let approx = |a: f32, b: f32| (a - b).abs() < 1e-3;

    // 0.0 -> Empty
    let g0 = eval_progress_arc_geometry(cx, cy, r, 0.0);
    assert_eq!(g0.kind, ProgressArcKind::Empty);
    assert_eq!(g0.clamped_progress, 0.0);

    // 0.25 -> 12 o'clock to 3 o'clock (small clockwise arc)
    let g25 = eval_progress_arc_geometry(cx, cy, r, 0.25);
    assert!(approx(g25.clamped_progress, 0.25));
    match g25.kind {
        ProgressArcKind::Arc {
            start,
            end,
            sweep_rad,
            is_large_arc,
        } => {
            assert!(approx(start.0, cx) && approx(start.1, cy - r));
            assert!(approx(end.0, cx + r) && approx(end.1, cy));
            assert!(approx(sweep_rad, PI * 0.5));
            assert!(!is_large_arc);
        }
        other => panic!("expected Arc at 0.25, got {other:?}"),
    }

    // 0.50 -> 12 o'clock to 6 o'clock (exact semicircle, still small arc)
    let g50 = eval_progress_arc_geometry(cx, cy, r, 0.50);
    match g50.kind {
        ProgressArcKind::Arc {
            start,
            end,
            sweep_rad,
            is_large_arc,
        } => {
            assert!(approx(start.0, cx) && approx(start.1, cy - r));
            assert!(approx(end.0, cx) && approx(end.1, cy + r));
            assert!(approx(sweep_rad, PI));
            assert!(!is_large_arc);
        }
        other => panic!("expected Arc at 0.50, got {other:?}"),
    }

    // 0.75 -> 12 o'clock to 9 o'clock (large clockwise arc)
    let g75 = eval_progress_arc_geometry(cx, cy, r, 0.75);
    match g75.kind {
        ProgressArcKind::Arc {
            start,
            end,
            sweep_rad,
            is_large_arc,
        } => {
            assert!(approx(start.0, cx) && approx(start.1, cy - r));
            assert!(approx(end.0, cx - r) && approx(end.1, cy));
            assert!(approx(sweep_rad, PI * 1.5));
            assert!(is_large_arc);
        }
        other => panic!("expected Arc at 0.75, got {other:?}"),
    }

    // 1.0 & >= 0.999 -> FullCircle fallback (no zero-distance AddArc)
    let g100 = eval_progress_arc_geometry(cx, cy, r, 1.0);
    assert_eq!(g100.kind, ProgressArcKind::FullCircle);
    assert_eq!(g100.clamped_progress, 1.0);
    assert_eq!(
        eval_progress_arc_geometry(cx, cy, r, 0.9995).kind,
        ProgressArcKind::FullCircle
    );

    // Out-of-range & non-finite inputs
    assert_eq!(
        eval_progress_arc_geometry(cx, cy, r, -0.5).kind,
        ProgressArcKind::Empty
    );
    assert_eq!(
        eval_progress_arc_geometry(cx, cy, r, 1.75).kind,
        ProgressArcKind::FullCircle
    );
    assert_eq!(
        eval_progress_arc_geometry(cx, cy, r, f32::NAN).kind,
        ProgressArcKind::Empty
    );
    assert_eq!(
        eval_progress_arc_geometry(cx, cy, r, f32::INFINITY).kind,
        ProgressArcKind::Empty
    );
    assert_eq!(
        eval_progress_arc_geometry(cx, cy, r, f32::NEG_INFINITY).kind,
        ProgressArcKind::Empty
    );
    assert_eq!(
        eval_progress_arc_geometry(cx, cy, 0.0, 0.5).kind,
        ProgressArcKind::Empty
    );
    assert_eq!(
        eval_progress_arc_geometry(f32::NAN, cy, r, 0.5).kind,
        ProgressArcKind::Empty
    );

    // Indeterminate loading arc: reduce_motion stays anchored at 12 o'clock; normal rotates with phase
    let ind_static = eval_indeterminate_arc_geometry(cx, cy, r, 0.4, true);
    match ind_static.kind {
        ProgressArcKind::Arc {
            start,
            is_large_arc,
            ..
        } => {
            assert!(approx(start.0, cx) && approx(start.1, cy - r));
            assert!(!is_large_arc);
        }
        other => panic!("expected static Arc in reduce_motion, got {other:?}"),
    }
    let ind_rot = eval_indeterminate_arc_geometry(cx, cy, r, 0.25, false);
    match ind_rot.kind {
        ProgressArcKind::Arc {
            start,
            is_large_arc,
            ..
        } => {
            assert!(approx(start.0, cx + r) && approx(start.1, cy));
            assert!(!is_large_arc);
        }
        other => panic!("expected rotated Arc at phase=0.25, got {other:?}"),
    }
}

#[test]
fn draw_circular_progress_ring_real_d2d_rasterization_and_zero_errors() {
    unsafe extern "system" fn ring_wnd_proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        DefWindowProcW(h, m, w, l)
    }
    let hwnd = unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let hinst: HINSTANCE = GetModuleHandleW(None).unwrap_or_default().into();
        let cls = w!("AMLightProgressRingTestHost");
        let wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(ring_wnd_proc),
            hInstance: hinst,
            lpszClassName: cls,
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);
        CreateWindowExW(
            WS_EX_NOREDIRECTIONBITMAP,
            cls,
            PCWSTR(w!("AM Light Progress Ring Test").as_ptr()),
            WS_POPUP,
            0,
            0,
            160,
            160,
            None,
            None,
            Some(hinst),
            None,
        )
        .expect("CreateWindowExW")
    };
    let mut renderer = D2DRenderer::new(hwnd, 160, 160, 1.0).expect("D2DRenderer::new");

    renderer.begin_draw(Color::rgb(0, 0, 0));
    renderer.draw_circular_progress_ring(
        80.0,
        80.0,
        40.0,
        6.0,
        0.62,
        Color::rgba(255, 255, 255, 0.18),
        Color::rgb(255, 255, 255),
    );
    // Also exercise full-circle, empty, and indeterminate loading modes on the same frame
    renderer.draw_circular_progress_ring(
        20.0,
        20.0,
        12.0,
        2.5,
        1.0,
        Color::rgba(255, 255, 255, 0.20),
        Color::rgb(255, 255, 255),
    );
    renderer.draw_circular_loading_ring(
        140.0,
        20.0,
        12.0,
        2.5,
        0.35,
        false,
        Color::rgba(255, 255, 255, 0.20),
        Color::rgb(255, 255, 255),
    );
    renderer.end_window_draw_and_present(0.0, true, 0);
    assert_eq!(renderer.total_d2d_end_draw_errors(), 0);

    let (w, _h, bgra) = renderer.readback_backbuffer_bgra().expect("readback ring");
    let lum_at = |x: u32, y: u32| -> u8 {
        let i = ((y * w + x) * 4) as usize;
        bgra[i + 2]
    };
    // 62% clockwise from 12 o'clock sweeps past 12 (80,40), 3 (120,80), and 6 (80,120),
    // while 9 o'clock (40,80) stays on the subtle track ring.
    assert!(
        lum_at(80, 40) > 200,
        "12 o'clock active arc pixel must be bright white, got {}",
        lum_at(80, 40)
    );
    assert!(
        lum_at(120, 80) > 200,
        "3 o'clock active arc pixel must be bright white, got {}",
        lum_at(120, 80)
    );
    assert!(
        lum_at(80, 120) > 200,
        "6 o'clock active arc pixel must be bright white, got {}",
        lum_at(80, 120)
    );
    assert!(
        lum_at(40, 80) > 20 && lum_at(40, 80) < 100,
        "9 o'clock track-only pixel must stay dimmed below active arc, got {}",
        lum_at(40, 80)
    );

    drop(renderer);
    unsafe {
        let _ = DestroyWindow(hwnd);
    }
}

#[test]
fn cover_flow_reflection_flips_bottom_edge_and_fades_to_true_transparency() {
    unsafe extern "system" fn cf_wnd_proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        DefWindowProcW(h, m, w, l)
    }
    let hwnd = unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let hinst: HINSTANCE = GetModuleHandleW(None).unwrap_or_default().into();
        let cls = w!("AMLightCoverFlowReflTestHost");
        let wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(cf_wnd_proc),
            hInstance: hinst,
            lpszClassName: cls,
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);
        CreateWindowExW(
            WS_EX_NOREDIRECTIONBITMAP,
            cls,
            PCWSTR(w!("AM Light Cover Flow Reflection Test").as_ptr()),
            WS_POPUP,
            0,
            0,
            320,
            260,
            None,
            None,
            Some(hinst),
            None,
        )
        .expect("CreateWindowExW")
    };
    let mut renderer = D2DRenderer::new(hwnd, 320, 260, 1.0).expect("D2DRenderer::new");

    // Two-band 128x128 cover: vivid BLUE top half, vivid RED-ORANGE bottom half.
    let key = "https://example.com/cf-two-band-test.jpg";
    let (aw, ah) = (128u32, 128u32);
    let mut pixels = vec![0u8; (aw * ah * 4) as usize];
    for y in 0..ah {
        let (r, g, b) = if y < ah / 2 {
            (20u8, 90u8, 255u8)
        } else {
            (255u8, 60u8, 20u8)
        };
        for x in 0..aw {
            let off = ((y * aw + x) * 4) as usize;
            pixels[off] = b;
            pixels[off + 1] = g;
            pixels[off + 2] = r;
            pixels[off + 3] = 255;
        }
    }
    let pal = [
        Color::rgb(20, 90, 255),
        Color::rgb(255, 60, 20),
        Color::rgb(20, 90, 255),
        Color::rgb(255, 60, 20),
    ];
    assert!(renderer.upload_decoded_artwork(
        key.to_string(),
        DecodedArtworkCpu {
            pixels: pixels.clone(),
            width: aw,
            height: ah,
            palette: pal,
        },
        true,
    ));
    assert!(renderer.upload_decoded_artwork(
        key.to_string(),
        DecodedArtworkCpu {
            pixels,
            width: aw,
            height: ah,
            palette: pal,
        },
        false,
    ));
    // Let the 180ms brand-new artwork fade-in finish so pixels render at full opacity.
    std::thread::sleep(std::time::Duration::from_millis(220));

    // Deliberately pick an emerald background that matches NEITHER dark stage nor Light Mode
    // so any leftover opaque fade rectangle fails immediately.
    let bg = (40u8, 180u8, 120u8);
    let rect = RectF::new(100.0, 40.0, 120.0, 120.0);

    for light_mode in [false, true] {
        renderer.light_mode = light_mode;
        Theme::set_light_mode(light_mode);
        renderer.begin_draw(Color::rgb(bg.0, bg.1, bg.2));
        renderer.draw_cover_flow_sleeve(Some(key), rect, 0.0, 1.0, 0.0, 0.90, true);
        renderer.end_window_draw_and_present(0.0, true, 0);
        assert_eq!(renderer.total_d2d_end_draw_errors(), 0);

        let (w, _h, bgra) = renderer.readback_backbuffer_bgra().expect("readback");
        let rgb_at = |x: u32, y: u32| -> (u8, u8, u8) {
            let i = ((y * w + x) * 4) as usize;
            (bgra[i + 2], bgra[i + 1], bgra[i])
        };

        let top = rgb_at(160, 60);
        let bot = rgb_at(160, 140);
        assert!(top.2 > 220 && top.0 < 40, "light={light_mode} top should be blue, got {top:?}");
        assert!(bot.0 > 220 && bot.2 < 40, "light={light_mode} bottom should be red, got {bot:?}");

        let refl_near = rgb_at(160, 166);
        let refl_mid = rgb_at(160, 188);
        let refl_past = rgb_at(160, 224);
        assert!(
            refl_near.0 > bg.0 + 35 && refl_near.2 < bg.2 - 15,
            "light={light_mode} top of reflection must mirror red bottom band over emerald bg, got {refl_near:?}"
        );
        assert!(
            refl_mid.0 > bg.0 + 3 && refl_mid.0 + 18 < refl_near.0,
            "light={light_mode} reflection must decay smoothly downward: near={refl_near:?}, mid={refl_mid:?}"
        );
        assert!(
            refl_past.0.abs_diff(bg.0) <= 3
                && refl_past.1.abs_diff(bg.1) <= 3
                && refl_past.2.abs_diff(bg.2) <= 3,
            "light={light_mode} pixel past reflection must recover exact bg {bg:?} (zero opaque fade box), got {refl_past:?}"
        );
    }

    // Verify tilted side sleeve reflection shears strictly parallel to the bottom edge.
    renderer.light_mode = false;
    Theme::set_light_mode(false);
    renderer.begin_draw(Color::rgb(bg.0, bg.1, bg.2));
    renderer.draw_cover_flow_sleeve(Some(key), rect, 0.24, 0.64, 0.15, 0.85, false);
    renderer.end_window_draw_and_present(0.0, true, 0);
    assert_eq!(renderer.total_d2d_end_draw_errors(), 0);
    let (w, _h, bgra) = renderer.readback_backbuffer_bgra().expect("readback tilted");
    let rgb_at = |x: u32, y: u32| -> (u8, u8, u8) {
        let i = ((y * w + x) * 4) as usize;
        (bgra[i + 2], bgra[i + 1], bgra[i])
    };
    let left_near = rgb_at(136, 157);
    let left_past = rgb_at(136, 208);
    let right_near = rgb_at(184, 175);
    let right_past = rgb_at(184, 232);
    assert!(
        left_near.0 > bg.0 + 25 && right_near.0 > bg.0 + 25,
        "tilted reflection must hug parallel sloped bottom edge: left={left_near:?}, right={right_near:?}"
    );
    assert!(
        left_past.0.abs_diff(bg.0) <= 3
            && left_past.1.abs_diff(bg.1) <= 3
            && left_past.2.abs_diff(bg.2) <= 3,
        "left-side reflection must finish fading earlier along slope (no axis-aligned cutoff): got {left_past:?}"
    );
    assert!(
        right_past.0.abs_diff(bg.0) <= 3
            && right_past.1.abs_diff(bg.1) <= 3
            && right_past.2.abs_diff(bg.2) <= 3,
        "right-side reflection must recover exact bg below sloped fade: got {right_past:?}"
    );

    drop(renderer);
    unsafe {
        let _ = DestroyWindow(hwnd);
    }
}
