use std::ffi::OsString;
use std::fs;
use std::os::windows::ffi::OsStringExt;
use std::path::{Path, PathBuf};
use windows_sys::Win32::Foundation::{CloseHandle, POINT, RECT};
use windows_sys::Win32::Graphics::Gdi::ClientToScreen;
use windows_sys::Win32::System::Diagnostics::Debug::Beep;
use windows_sys::Win32::System::Threading::{
    OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows_sys::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, INPUT, INPUT_0, INPUT_MOUSE, MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_MOVE,
    MOUSEEVENTF_VIRTUALDESK, MOUSEINPUT, SendInput, VK_CLEAR, VK_CONTROL, VK_L, VK_LBUTTON, VK_M,
    VK_MBUTTON, VK_NUMPAD5, VK_R, VK_RBUTTON, VK_S, VK_SHIFT,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetClientRect, GetCursorPos, GetForegroundWindow, GetSystemMetrics, GetWindowThreadProcessId,
    SM_CXSCREEN, SM_CXVIRTUALSCREEN, SM_CYSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN,
    SM_YVIRTUALSCREEN, SetCursorPos,
};

#[derive(Debug, Clone)]
pub struct WindowRect {
    pub left: i32,
    pub top: i32,
    pub width: i32,
    pub height: i32,
    pub label: String,
}

pub fn enable_dpi_awareness() {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
}

pub fn beep_async(freq_hz: u32, duration_ms: u32, enabled: bool) {
    if !enabled {
        return;
    }
    std::thread::spawn(move || unsafe {
        let _ = Beep(freq_hz, duration_ms);
    });
}

pub fn get_cursor_pos() -> (i32, i32) {
    let mut pt = POINT { x: 0, y: 0 };
    unsafe {
        if GetCursorPos(&mut pt) != 0 {
            return (pt.x, pt.y);
        }
    }
    (0, 0)
}

pub fn is_key_down(vk: u16) -> bool {
    unsafe { (GetAsyncKeyState(vk as i32) as u16 & 0x8000) != 0 }
}

pub fn is_mouse_button_held() -> bool {
    is_key_down(VK_LBUTTON) || is_key_down(VK_RBUTTON) || is_key_down(VK_MBUTTON)
}

pub fn is_vr_recenter_key_down() -> bool {
    is_key_down(VK_NUMPAD5) || is_key_down(VK_CLEAR)
}

pub fn get_primary_monitor_rect() -> WindowRect {
    unsafe {
        WindowRect {
            left: 0,
            top: 0,
            width: GetSystemMetrics(SM_CXSCREEN),
            height: GetSystemMetrics(SM_CYSCREEN),
            label: "Desktop".to_string(),
        }
    }
}

pub fn get_dcs_foreground_rect() -> Option<WindowRect> {
    unsafe {
        let hwnd = GetForegroundWindow();
        if hwnd.is_null() {
            return None;
        }
        let mut pid: u32 = 0;
        GetWindowThreadProcessId(hwnd, &mut pid);
        if pid == 0 {
            return None;
        }
        let hproc = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if hproc.is_null() {
            return None;
        }
        let mut buf = [0u16; 512];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(hproc, 0, buf.as_mut_ptr(), &mut len);
        CloseHandle(hproc);
        if ok == 0 || len == 0 {
            return None;
        }
        let path = OsString::from_wide(&buf[..len as usize]).to_string_lossy().to_string();
        let exe = path.rsplit('\\').next().unwrap_or("");
        if !exe.eq_ignore_ascii_case("dcs.exe") {
            return None;
        }
        let mut rc = RECT {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        };
        if GetClientRect(hwnd, &mut rc) == 0 {
            return None;
        }
        let mut pt = POINT {
            x: rc.left,
            y: rc.top,
        };
        if ClientToScreen(hwnd, &mut pt) == 0 {
            return None;
        }
        let w = rc.right - rc.left;
        let h = rc.bottom - rc.top;
        if w <= 10 || h <= 10 {
            return None;
        }
        Some(WindowRect {
            left: pt.x,
            top: pt.y,
            width: w,
            height: h,
            label: "DCS.exe".to_string(),
        })
    }
}

pub fn move_cursor(px: i32, py: i32, mode: &str) {
    unsafe {
        if mode == "setcursorpos" {
            let _ = SetCursorPos(px, py);
            return;
        }
        let vx = GetSystemMetrics(SM_XVIRTUALSCREEN);
        let vy = GetSystemMetrics(SM_YVIRTUALSCREEN);
        let vw = GetSystemMetrics(SM_CXVIRTUALSCREEN).max(1);
        let vh = GetSystemMetrics(SM_CYVIRTUALSCREEN).max(1);
        let norm_x = ((((px - vx) as f64 + 0.5) * 65535.0 / vw as f64).round() as i32).clamp(0, 65535);
        let norm_y = ((((py - vy) as f64 + 0.5) * 65535.0 / vh as f64).round() as i32).clamp(0, 65535);
        let input = INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 {
                mi: MOUSEINPUT {
                    dx: norm_x,
                    dy: norm_y,
                    mouseData: 0,
                    dwFlags: MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        };
        let _ = SendInput(1, &input, std::mem::size_of::<INPUT>() as i32);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HotkeyEvent {
    Recenter,
    ToggleLock,
    ToggleSnap,
    ToggleInjectMode,
}

#[derive(Default)]
pub struct HotkeyTracker {
    prev: [bool; 4],
}

impl HotkeyTracker {
    pub fn poll(&mut self) -> Vec<HotkeyEvent> {
        let combo = is_key_down(VK_CONTROL) && is_key_down(VK_SHIFT);
        let keys = [
            (VK_R, HotkeyEvent::Recenter),
            (VK_L, HotkeyEvent::ToggleLock),
            (VK_S, HotkeyEvent::ToggleSnap),
            (VK_M, HotkeyEvent::ToggleInjectMode),
        ];
        let mut events = Vec::new();
        for (i, (vk, ev)) in keys.iter().enumerate() {
            let pressed = combo && is_key_down(*vk);
            if pressed && !self.prev[i] {
                events.push(*ev);
            }
            self.prev[i] = pressed;
        }
        events
    }
}

pub fn dcs_hooks_paths() -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Ok(profile) = std::env::var("USERPROFILE") {
        let sg = PathBuf::from(profile).join("Saved Games");
        for name in ["DCS", "DCS.openbeta"] {
            let dir = sg.join(name);
            if dir.is_dir() {
                out.push(dir.join("Scripts").join("Hooks").join("pico-dcs-gaze-cockpit.lua"));
            }
        }
    }
    out
}

pub fn is_dcs_hook_installed() -> bool {
    dcs_hooks_paths().iter().any(|p| p.exists())
}

pub fn install_dcs_hook(project_root: &Path) -> Result<String, String> {
    let src = project_root
        .join("dcs_hook")
        .join("pico-dcs-gaze-cockpit.lua");
    if !src.exists() {
        return Err(format!("找不到脚本: {}", src.display()));
    }
    let targets = dcs_hooks_paths();
    if targets.is_empty() {
        return Err("未在 Saved Games 下找到 DCS 目录".to_string());
    }
    let mut installed = Vec::new();
    for dst in targets {
        if let Some(parent) = dst.parent() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            let legacy = parent.join("pico-eyemouse-cockpit.lua");
            if legacy.exists() {
                let _ = fs::remove_file(&legacy);
            }
        }
        fs::copy(&src, &dst).map_err(|e| e.to_string())?;
        installed.push(dst.display().to_string());
    }
    Ok(format!("已安装 DCS Hook ({} 处)", installed.len()))
}

pub fn uninstall_dcs_hook() -> Result<String, String> {
    let mut count = 0usize;
    for dst in dcs_hooks_paths() {
        if dst.exists() {
            fs::remove_file(&dst).map_err(|e| e.to_string())?;
            count += 1;
        }
        if let Some(parent) = dst.parent() {
            let legacy = parent.join("pico-eyemouse-cockpit.lua");
            if legacy.exists() {
                fs::remove_file(&legacy).map_err(|e| e.to_string())?;
                count += 1;
            }
        }
    }
    Ok(format!("已卸载 DCS Hook ({count} 处)"))
}
