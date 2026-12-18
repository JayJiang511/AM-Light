use super::*;
use crate::app_ui::{
    settings_nav::*, SettingsSurface, SettingsWindowCmd, SETTINGS_TITLEBAR_H,
};
use windows::Win32::UI::WindowsAndMessaging::{
    WM_CAPTURECHANGED, WM_KILLFOCUS,
};

struct Preferences {
    hwnd: HWND,
    renderer: D2DRenderer,
    surface: SettingsSurface,
    language: crate::i18n::AppLanguage,
    light: bool,
}
thread_local! {
    static WINDOW: RefCell<Option<Preferences>> = const { RefCell::new(None) };
}

fn handle() -> Option<HWND> {
    WINDOW.with(|slot| slot.try_borrow().ok()?.as_ref().map(|p| p.hwnd))
}

// Release both borrows before calling window management APIs which can re-enter the wndproc.
fn access<T>(run: impl FnOnce(&mut Preferences, &mut AppUi) -> T) -> Option<T> {
    WINDOW.with(|slot| {
        let mut window = slot.try_borrow_mut().ok()?;
        let prefs = window.as_mut()?;
        WIN_CTX.with(|cell| {
            let mut main = cell.try_borrow_mut().ok()?;
            let ctx = main.as_mut()?;
            Some(run(prefs, &mut ctx.ui))
        })
    })
}

pub(super) unsafe fn close() {
    if let Some(hwnd) = handle() {
        let _ = DestroyWindow(hwnd);
    }
}

pub(super) unsafe fn refresh() {
    if let Some(hwnd) = handle() {
        let _ = InvalidateRect(Some(hwnd), None, false);
    }
}

unsafe fn create(main: HWND) -> Result<Preferences, String> {
    let instance = GetModuleHandleW(None).unwrap_or_default();
    let class = w!("AMLightSettingsWindow");
    let wc = WNDCLASSEXW {
        cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
        lpfnWndProc: Some(procedure),
        hInstance: instance.into(),
        hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
        hIcon: LoadIconW(Some(instance.into()), PCWSTR(1 as *const u16)).unwrap_or_default(),
        lpszClassName: class,
        ..Default::default()
    };
    RegisterClassExW(&wc);
    let scale = dpi_scale_for_hwnd(main);
    let mut monitor = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    let _ = GetMonitorInfoW(
        MonitorFromWindow(main, MONITOR_DEFAULTTONEAREST),
        &mut monitor,
    );
    let bounds = monitor.rcWork;
    let ww = bounds.right - bounds.left;
    let wh = bounds.bottom - bounds.top;
    let width = ((SETTINGS_WINDOW_INITIAL_WIDTH * scale).round() as i32).min(ww);
    let height = ((SETTINGS_WINDOW_INITIAL_HEIGHT * scale).round() as i32).min(wh);
    let title = encode_wide_nul(&format!(
        "AM Light · {}",
        crate::i18n::translate_ui_text("设置")
    ));
    let ex_style = if win_compat::supports_direct_composition() {
        WS_EX_NOREDIRECTIONBITMAP
    } else {
        WINDOW_EX_STYLE(0)
    };
    let style = WS_POPUP | WS_THICKFRAME | WS_MINIMIZEBOX | WS_MAXIMIZEBOX | WS_SYSMENU;
    let hwnd = CreateWindowExW(
        ex_style,
        class,
        PCWSTR(title.as_ptr()),
        style,
        bounds.left + (ww - width) / 2,
        bounds.top + (wh - height) / 2,
        width,
        height,
        None,
        None,
        Some(instance.into()),
        None,
    )
    .or_else(|_| {
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            class,
            PCWSTR(title.as_ptr()),
            style,
            bounds.left + (ww - width) / 2,
            bounds.top + (wh - height) / 2,
            width,
            height,
            None,
            None,
            Some(instance.into()),
            None,
        )
    })
    .map_err(|e| e.to_string())?;
    win_compat::apply_dwm_window_attributes_compat(hwnd, Theme::is_light(), true);
    let mut size = RECT::default();
    let _ = GetClientRect(hwnd, &mut size);
    let renderer = match D2DRenderer::new(
        hwnd,
        size.right.max(64) as u32,
        size.bottom.max(64) as u32,
        dpi_scale_for_hwnd(hwnd),
    ) {
        Ok(renderer) => renderer,
        Err(e) => {
            let _ = DestroyWindow(hwnd);
            return Err(e);
        }
    };
    if !renderer.premultiplied_swapchain {
        let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        let _ = SetWindowLongPtrW(
            hwnd,
            GWL_EXSTYLE,
            ex & !(WS_EX_NOREDIRECTIONBITMAP.0 as isize),
        );
    }
    let _ = SetWindowPos(
        hwnd,
        None,
        0,
        0,
        0,
        0,
        SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
    );
    Ok(Preferences {
        hwnd,
        renderer,
        surface: SettingsSurface::default(),
        language: crate::i18n::active_language(),
        light: Theme::is_light(),
    })
}

pub(super) unsafe fn prewarm(main: HWND) {
    if handle().is_some() {
        return;
    }
    if let Ok(prefs) = create(main) {
        WINDOW.with(|slot| *slot.borrow_mut() = Some(prefs));
    }
}

unsafe fn hide(hwnd: HWND) {
    let _ = KillTimer(Some(hwnd), 1);
    let _ = ShowWindow(hwnd, SW_HIDE);
    access(|win, ui| {
        win.surface.cancel_drag(ui);
        SettingsSurface::reset_focus(ui);
        ui.settings_hwnd = 0;
    });
    WIN_CTX.with(|cell| {
        if let Ok(mut slot) = cell.try_borrow_mut() {
            if let Some(ctx) = slot.as_mut() {
                ctx.dirty = true;
            }
        }
    });
}

unsafe fn center_on_main_monitor(hwnd: HWND, main: HWND) {
    let mut monitor = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    if !GetMonitorInfoW(
        MonitorFromWindow(main, MONITOR_DEFAULTTONEAREST),
        &mut monitor,
    )
    .as_bool()
    {
        return;
    }
    let bounds = monitor.rcWork;
    let mut rc = RECT::default();
    if GetWindowRect(hwnd, &mut rc).is_err() {
        return;
    }
    let w = (rc.right - rc.left).min(bounds.right - bounds.left).max(320);
    let h = (rc.bottom - rc.top).min(bounds.bottom - bounds.top).max(240);
    let x = bounds.left + ((bounds.right - bounds.left) - w) / 2;
    let y = bounds.top + ((bounds.bottom - bounds.top) - h) / 2;
    let _ = SetWindowPos(hwnd, None, x, y, w, h, SWP_NOZORDER | SWP_NOACTIVATE);
}

pub(super) unsafe fn open(main: HWND) {
    let hwnd = if let Some(hwnd) = handle() {
        hwnd
    } else {
        match create(main) {
            Ok(prefs) => {
                let hwnd = prefs.hwnd;
                WINDOW.with(|slot| *slot.borrow_mut() = Some(prefs));
                hwnd
            }
            Err(e) => {
                crate::logger::warn("settings", &e);
                WIN_CTX.with(|cell| {
                    if let Some(ctx) = cell.borrow_mut().as_mut() {
                        ctx.ui.set_banner(format!("无法打开设置窗口 · {e}"), true);
                        ctx.dirty = true;
                    }
                });
                return;
            }
        }
    };
    let was_visible = IsWindowVisible(hwnd).as_bool();
    if !was_visible && !IsZoomed(hwnd).as_bool() {
        center_on_main_monitor(hwnd, main);
    }
    let maxed = IsZoomed(hwnd).as_bool();
    win_compat::apply_dwm_window_attributes_compat(hwnd, Theme::is_light(), true);
    let mut needs_anim = false;
    access(|prefs, ui| {
        ui.settings_hwnd = hwnd.0 as usize;
        prefs.surface.open(ui);
        if !was_visible {
            prefs.surface.trigger_open_transition(ui.settings.reduce_motion);
            // Pre-present first frame while hidden so ShowWindow never flashes white and begins
            // directly from the smooth open fade-in curve.
            let mut rc = RECT::default();
            let _ = GetClientRect(hwnd, &mut rc);
            let scale = dpi_scale_for_hwnd(hwnd);
            if rc.right > 0
                && rc.bottom > 0
                && (prefs.renderer.width_px != rc.right as u32
                    || prefs.renderer.height_px != rc.bottom as u32
                    || (prefs.renderer.dpi_scale - scale).abs() > 0.001)
            {
                prefs.renderer.resize(rc.right as u32, rc.bottom as u32, scale);
            }
            prefs.surface.draw_ex(ui, &mut prefs.renderer, maxed);
            needs_anim = prefs.surface.animating;
        }
    });
    let _ = ShowWindow(
        hwnd,
        if IsIconic(hwnd).as_bool() {
            SW_RESTORE
        } else {
            SW_SHOW
        },
    );
    let _ = SetForegroundWindow(hwnd);
    if needs_anim {
        let _ = SetTimer(Some(hwnd), 1, 8, None);
    }
    refresh();
}

unsafe extern "system" fn procedure(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let scale = dpi_scale_for_hwnd(hwnd);
    let x = lp.0 as i16 as f32 / scale;
    let y = (lp.0 >> 16) as i16 as f32 / scale;
    match msg {
        WM_ERASEBKGND => return LRESULT(1),
        WM_NCCALCSIZE => {
            if wp.0 != 0 {
                if IsZoomed(hwnd).as_bool() {
                    let params = &mut *(lp.0 as *mut NCCALCSIZE_PARAMS);
                    let hmon = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
                    let mut mi = MONITORINFO {
                        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                        ..Default::default()
                    };
                    if GetMonitorInfoW(hmon, &mut mi).as_bool() {
                        params.rgrc[0] = mi.rcWork;
                    }
                }
                return LRESULT(0);
            }
            return DefWindowProcW(hwnd, msg, wp, lp);
        }
        WM_NCHITTEST => {
            let sx = (lp.0 as i16) as i32;
            let sy = ((lp.0 >> 16) as i16) as i32;
            let mut pt = POINT { x: sx, y: sy };
            let _ = ScreenToClient(hwnd, &mut pt);
            let mut rc = RECT::default();
            let _ = GetClientRect(hwnd, &mut rc);
            let w_px = (rc.right - rc.left).max(1);
            let h_px = (rc.bottom - rc.top).max(1);
            if pt.x < 0 || pt.y < 0 || pt.x >= w_px || pt.y >= h_px {
                return DefWindowProcW(hwnd, msg, wp, lp);
            }
            let lx = pt.x as f32 / scale;
            let ly = pt.y as f32 / scale;
            let win_w = w_px as f32 / scale;
            let win_h = h_px as f32 / scale;
            if !IsZoomed(hwnd).as_bool() {
                let edge = 6.0f32;
                let corner = 12.0f32;
                let on_l = lx < edge;
                let on_r = lx >= win_w - edge;
                let on_t = ly < edge;
                let on_b = ly >= win_h - edge;
                if (on_t && lx < corner) || (on_l && ly < corner) {
                    return LRESULT(HTTOPLEFT as isize);
                }
                if (on_t && lx >= win_w - corner) || (on_r && ly < corner) {
                    return LRESULT(HTTOPRIGHT as isize);
                }
                if (on_b && lx < corner) || (on_l && ly >= win_h - corner) {
                    return LRESULT(HTBOTTOMLEFT as isize);
                }
                if (on_b && lx >= win_w - corner) || (on_r && ly >= win_h - corner) {
                    return LRESULT(HTBOTTOMRIGHT as isize);
                }
                if on_l {
                    return LRESULT(HTLEFT as isize);
                }
                if on_r {
                    return LRESULT(HTRIGHT as isize);
                }
                if on_t {
                    return LRESULT(HTTOP as isize);
                }
                if on_b {
                    return LRESULT(HTBOTTOM as isize);
                }
            }
            let interactive = access(|win, _| win.surface.interactive(lx, ly)).unwrap_or(false);
            if interactive {
                return LRESULT(HTCLIENT as isize);
            }
            if ly < SETTINGS_TITLEBAR_H {
                return LRESULT(HTCAPTION as isize);
            }
            return LRESULT(HTCLIENT as isize);
        }
        WM_GETMINMAXINFO => {
            let mmi = &mut *(lp.0 as *mut MINMAXINFO);
            mmi.ptMinTrackSize.x = (SETTINGS_WINDOW_MIN_WIDTH * scale).round() as i32;
            mmi.ptMinTrackSize.y = (SETTINGS_WINDOW_MIN_HEIGHT * scale).round() as i32;
            return LRESULT(0);
        }
        WM_DPICHANGED => {
            let rect = &*(lp.0 as *const RECT);
            let _ = SetWindowPos(
                hwnd,
                None,
                rect.left,
                rect.top,
                rect.right - rect.left,
                rect.bottom - rect.top,
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
        }
        WM_SIZE => {
            win_compat::apply_dwm_window_attributes_compat(hwnd, Theme::is_light(), true);
        }
        WM_CLOSE => {
            hide(hwnd);
            return LRESULT(0);
        }
        WM_DESTROY => {
            let _ = KillTimer(Some(hwnd), 1);
            WINDOW.with(|slot| {
                if let Ok(mut slot) = slot.try_borrow_mut() {
                    slot.take();
                }
            });
            WIN_CTX.with(|cell| {
                if let Ok(mut slot) = cell.try_borrow_mut() {
                    if let Some(ctx) = slot.as_mut() {
                        ctx.ui.settings_hwnd = 0;
                        SettingsSurface::reset_focus(&mut ctx.ui);
                        ctx.dirty = true;
                    }
                }
            });
            return LRESULT(0);
        }
        WM_TIMER if wp.0 == 1 => {
            let _ = KillTimer(Some(hwnd), 1);
        }
        WM_PAINT => {
            let _ = ValidateRect(Some(hwnd), None);
            if IsIconic(hwnd).as_bool() {
                return LRESULT(0);
            }
            let mut rc = RECT::default();
            let _ = GetClientRect(hwnd, &mut rc);
            if rc.right <= 0 || rc.bottom <= 0 {
                return LRESULT(0);
            }
            let next = access(|prefs, ui| {
                let r = &mut prefs.renderer;
                if r.width_px != rc.right as u32
                    || r.height_px != rc.bottom as u32
                    || (r.dpi_scale - scale).abs() > 0.001
                {
                    r.resize(rc.right as u32, rc.bottom as u32, scale);
                }
                if prefs.light != Theme::is_light() {
                    prefs.light = Theme::is_light();
                    win_compat::apply_dwm_window_attributes_compat(hwnd, prefs.light, true);
                }
                if prefs.language != crate::i18n::active_language() {
                    prefs.language = crate::i18n::active_language();
                    let title = encode_wide_nul(&format!(
                        "AM Light · {}",
                        crate::i18n::translate_ui_text("设置")
                    ));
                    let _ = windows::Win32::UI::WindowsAndMessaging::SetWindowTextW(
                        hwnd,
                        PCWSTR(title.as_ptr()),
                    );
                }
                prefs.surface.draw_ex(ui, r, IsZoomed(hwnd).as_bool());
                if prefs.surface.animating {
                    Some(8)
                } else if ui.banner_text.as_ref().is_some_and(|(_, _, time)| {
                    time.elapsed().as_millis() < ui.banner_duration_ms as u128
                }) || ui.settings_nav.active_subpage
                    == Some(SettingsSectionId::Performance)
                    && ui.perf_policy_expanded
                {
                    Some(750)
                } else {
                    None
                }
            })
            .unwrap_or(Some(30));
            if let Some(ms) = next {
                let _ = SetTimer(Some(hwnd), 1, ms, None);
            }
            return LRESULT(0);
        }
        WM_SETCURSOR if (lp.0 & 0xffff) == HTCLIENT as isize => {
            let mut p = POINT::default();
            let _ = GetCursorPos(&mut p);
            let _ = ScreenToClient(hwnd, &mut p);
            if access(|win, _| {
                win.surface
                    .interactive(p.x as f32 / scale, p.y as f32 / scale)
            })
            .unwrap_or(false)
            {
                if let Ok(cur) = LoadCursorW(None, IDC_HAND) {
                    SetCursor(Some(cur));
                    return LRESULT(1);
                }
            }
            return DefWindowProcW(hwnd, msg, wp, lp);
        }
        WM_MOUSEMOVE => {
            let mut tracking = TRACKMOUSEEVENT {
                cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                dwFlags: TME_LEAVE,
                hwndTrack: hwnd,
                ..Default::default()
            };
            let _ = TrackMouseEvent(&mut tracking);
            access(|win, ui| win.surface.motion(ui, x, y));
        }
        WM_MOUSELEAVE_MSG => {
            access(|win, ui| win.surface.motion(ui, -1000., -1000.));
        }
        WM_LBUTTONDOWN => {
            let _ = SetCapture(hwnd);
            access(|win, ui| win.surface.down(ui, x, y));
        }
        WM_LBUTTONUP => {
            let cmd = access(|win, ui| {
                win.surface.up(ui, x, y);
                win.surface.take_window_cmd()
            })
            .flatten();
            let _ = ReleaseCapture();
            if let Some(cmd) = cmd {
                match cmd {
                    SettingsWindowCmd::Minimize => {
                        let _ = ShowWindow(hwnd, SW_MINIMIZE);
                    }
                    SettingsWindowCmd::ToggleMaximize => {
                        let _ = ShowWindow(
                            hwnd,
                            if IsZoomed(hwnd).as_bool() {
                                SW_RESTORE
                            } else {
                                SW_MAXIMIZE
                            },
                        );
                    }
                    SettingsWindowCmd::Close => {
                        hide(hwnd);
                    }
                }
                return LRESULT(0);
            }
        }
        WM_MOUSEWHEEL => {
            access(|win, ui| win.surface.wheel(ui, (wp.0 >> 16) as i16 as f32 / 120.));
        }
        WM_KILLFOCUS | WM_CAPTURECHANGED => {
            access(|win, ui| {
                win.surface.cancel_drag(ui);
                if msg == WM_KILLFOCUS && ui.recording_global_hotkey.is_some() {
                    ui.handle_global_hotkey_record_key(VK_ESCAPE.0, false, false, false, false);
                }
            });
        }
        WM_KEYDOWN | WM_SYSKEYDOWN => {
            let pressed = |key: windows::Win32::UI::Input::KeyboardAndMouse::VIRTUAL_KEY| {
                GetKeyState(key.0 as i32) < 0
            };
            let ctrl = pressed(VK_CONTROL);
            let vk = wp.0 as u16;
            let paste = if ctrl && vk == 86 {
                read_clip_quick()
            } else {
                None
            };
            let handled = access(|win, ui| {
                if ui.recording_global_hotkey.is_some() {
                    ui.handle_global_hotkey_record_key(
                        vk,
                        ctrl,
                        pressed(VK_MENU),
                        pressed(VK_SHIFT),
                        pressed(VK_LWIN) || pressed(VK_RWIN),
                    );
                } else if vk == VK_ESCAPE.0 {
                    return Some(win.surface.escape(ui));
                } else if ctrl && vk == 70 {
                    win.surface.focus_search(ui);
                } else if let Some(txt) = paste {
                    win.surface.paste(ui, &txt);
                } else {
                    return None;
                }
                Some(true)
            })
            .flatten();
            match handled {
                Some(false) => {
                    hide(hwnd);
                    return LRESULT(0);
                }
                None => return DefWindowProcW(hwnd, msg, wp, lp),
                _ => {}
            }
        }
        WM_CHAR => {
            access(|win, ui| {
                let unit = wp.0 as u16;
                if (0xd800..=0xdbff).contains(&unit) {
                    win.surface.surrogate = Some(unit);
                    return;
                }
                let mut units = [unit, 0];
                let len = if let Some(high) = win.surface.surrogate.take() {
                    units = [high, unit];
                    2
                } else {
                    1
                };
                for ch in char::decode_utf16(units[..len].iter().copied()).flatten() {
                    if !ch.is_control() || matches!(ch, '\r' | '\u{8}') {
                        win.surface.text(ui, ch);
                    }
                }
            });
        }
        _ => return DefWindowProcW(hwnd, msg, wp, lp),
    }
    if matches!(msg, WM_LBUTTONUP | WM_CHAR | WM_KEYDOWN | WM_SYSKEYDOWN) {
        WIN_CTX.with(|cell| {
            if let Ok(mut slot) = cell.try_borrow_mut() {
                if let Some(ctx) = slot.as_mut() {
                    ctx.dirty = true;
                }
            }
        });
    }
    let _ = InvalidateRect(Some(hwnd), None, false);
    LRESULT(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::System::Com::CoUninitialize;
    use windows::Win32::UI::WindowsAndMessaging::{
        IsWindow, SendMessageW, WS_CAPTION, WS_EX_TOOLWINDOW,
    };
    #[test]
    fn detached_settings_native_lifecycle() {
        unsafe {
            let com = CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok();
            let main = CreateWindowExW(
                WS_EX_TOOLWINDOW,
                w!("STATIC"),
                w!("Test host"),
                WS_POPUP,
                0,
                0,
                760,
                620,
                None,
                None,
                None,
                None,
            )
            .unwrap();
            for _ in 0..2 {
                let window = create(main).expect("create real hidden settings window");
                let hwnd = window.hwnd;
                WINDOW.with(|slot| *slot.borrow_mut() = Some(window));
                assert_eq!(handle(), Some(hwnd));
                assert!(!IsWindowVisible(hwnd).as_bool());
                let mut info = MINMAXINFO::default();
                SendMessageW(
                    hwnd,
                    WM_GETMINMAXINFO,
                    None,
                    Some(LPARAM((&mut info as *mut MINMAXINFO) as isize)),
                );
                assert_eq!(
                    info.ptMinTrackSize.x,
                    (SETTINGS_WINDOW_MIN_WIDTH * dpi_scale_for_hwnd(hwnd)).round() as i32
                );
                let style = GetWindowLongPtrW(hwnd, GWL_STYLE) as u32;
                assert_eq!(
                    style & WS_CAPTION.0,
                    0,
                    "settings window must not use OS native titlebar (WS_CAPTION)"
                );
                let mut ncc = NCCALCSIZE_PARAMS::default();
                let ncc_res = SendMessageW(
                    hwnd,
                    WM_NCCALCSIZE,
                    Some(WPARAM(1)),
                    Some(LPARAM((&mut ncc as *mut NCCALCSIZE_PARAMS) as isize)),
                );
                assert_eq!(ncc_res.0, 0, "WM_NCCALCSIZE must suppress OS non-client frame");
                // User-initiated close (WM_CLOSE) hides and keeps the warm renderer alive for instant reopen.
                SendMessageW(hwnd, WM_CLOSE, None, None);
                assert_eq!(handle(), Some(hwnd));
                assert!(IsWindow(Some(hwnd)).as_bool());
                assert!(!IsWindowVisible(hwnd).as_bool());
                // App shutdown `close()` destroys the native HWND cleanly.
                close();
                assert!(handle().is_none());
                assert!(!IsWindow(Some(hwnd)).as_bool());
                assert!(IsWindow(Some(main)).as_bool());
            }
            let _ = DestroyWindow(main);
            if com {
                CoUninitialize();
            }
        }
    }
}
