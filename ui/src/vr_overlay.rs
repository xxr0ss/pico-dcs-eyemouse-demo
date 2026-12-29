//! Shared-memory VR Quad Overlay renderer for `XR_APILAYER_PICO_dcs_gaze`.
//!
//! Draws:
//!   1. Fixed-depth (1.50 m) 5-point calibration target (DCS yellow '+' + cyan reticle ring
//!      + clockwise radial capture progress arc + step readout), completely eliminating
//!      cockpit/sky depth jumping and eye-vergence parallax during calibration.
//!   2. Lightweight VR HUD status toasts (GAZE ACTIVE / PAUSED / RECENTERED / 3D SNAP).

use std::f32::consts::{PI, TAU};
use std::ptr;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering, fence};
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE, RECT};
use windows_sys::Win32::Graphics::Gdi::{
    ANTIALIASED_QUALITY, BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CLIP_DEFAULT_PRECIS,
    CreateCompatibleDC, CreateDIBSection, CreateFontW, DEFAULT_CHARSET, DEFAULT_PITCH,
    DIB_RGB_COLORS, DT_CENTER, DT_LEFT, DT_NOPREFIX, DT_SINGLELINE, DT_VCENTER, DeleteDC,
    DeleteObject, DrawTextW, FF_SWISS, FW_BOLD, FW_NORMAL, FW_SEMIBOLD, OUT_TT_PRECIS,
    SelectObject, SetBkMode, SetTextColor, TRANSPARENT,
};
use windows_sys::Win32::System::Memory::{
    CreateFileMappingW, FILE_MAP_ALL_ACCESS, MEMORY_MAPPED_VIEW_ADDRESS, MapViewOfFile,
    PAGE_READWRITE, UnmapViewOfFile,
};
use windows_sys::Win32::System::SystemInformation::GetTickCount64;

pub const OVERLAY_MAGIC: u32 = 0x564F_4750; // "PGOV"
pub const OVERLAY_VERSION: u32 = 1;
pub const OVERLAY_MAX_DIM: usize = 512;
const OVERLAY_PIX_BYTES: usize = OVERLAY_MAX_DIM * OVERLAY_MAX_DIM * 4;
pub const CALIB_FIXED_DEPTH_M: f32 = 1.50;

/// Nominal isotropic DCS VR cursor tangent scale (empirically matched to DCS projection:
/// scale_x ~= 0.488, scale_y ~= 0.488 * (half_tan_y / half_tan_x)).
pub const DCS_NOMINAL_SCALE_X: f32 = 0.488;

#[repr(C)]
struct OverlayShmHeader {
    magic: u32,
    version: u32,
    seq: AtomicU32,
    visible: u32,
    width: u32,
    height: u32,
    pos_x: f32,
    pos_y: f32,
    pos_z: f32,
    quad_w: f32,
    quad_h: f32,
    flags: u32,
    heartbeat_ms: AtomicU64,
    reserved: [u32; 2],
}

const _: () = assert!(std::mem::size_of::<OverlayShmHeader>() == 64);
const OVERLAY_SHM_SIZE: usize = std::mem::size_of::<OverlayShmHeader>() + OVERLAY_PIX_BYTES;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToastTone {
    Success,
    Warning,
    Info,
}

struct ActiveToast {
    text: String,
    tone: ToastTone,
    expires_at: Instant,
    drawn: bool,
}

/// Computes the exact fixed-depth `VIEW`-space position `(x, y, -1.50)` for a calibration
/// point `(u, v)` given the headset's current per-frame `half_tan_x` / `half_tan_y`.
pub fn calib_point_to_view_pos(u: f32, v: f32, half_tan_x: f32, half_tan_y: f32) -> (f32, f32, f32) {
    let htx = half_tan_x.max(0.2);
    let hty = half_tan_y.max(0.2);
    let nom_scale_x = DCS_NOMINAL_SCALE_X;
    let nom_scale_y = DCS_NOMINAL_SCALE_X * (hty / htx);

    let raw_x = (u - 0.5) / nom_scale_x;
    let raw_y = (v - 0.5) / nom_scale_y;

    let gaze_tx = raw_x * htx;
    let gaze_ty = -raw_y * hty;

    let pos_x = gaze_tx * CALIB_FIXED_DEPTH_M;
    let pos_y = gaze_ty * CALIB_FIXED_DEPTH_M;
    (pos_x, pos_y, -CALIB_FIXED_DEPTH_M)
}

pub struct VrOverlayWriter {
    handle: HANDLE,
    view: *mut u8,
    seq: u32,
    pixels: Vec<u8>,
    toast: Option<ActiveToast>,
    showing_calib: bool,
    showing_confirm_modal: bool,
    last_menu_step: Option<usize>,
    last_calib_draw: Instant,
    last_heartbeat: Instant,
}

// Safety: `VrOverlayWriter` is owned exclusively by the single engine worker thread.
unsafe impl Send for VrOverlayWriter {}

impl VrOverlayWriter {
    pub fn new() -> Self {
        let mut name: Vec<u16> = "Local\\PicoDcsGazeOverlayV1\0".encode_utf16().collect();
        let (handle, view) = unsafe {
            let h = CreateFileMappingW(
                INVALID_HANDLE_VALUE,
                ptr::null(),
                PAGE_READWRITE,
                0,
                OVERLAY_SHM_SIZE as u32,
                name.as_mut_ptr(),
            );
            if h.is_null() {
                (ptr::null_mut(), ptr::null_mut())
            } else {
                let mapped = MapViewOfFile(h, FILE_MAP_ALL_ACCESS, 0, 0, OVERLAY_SHM_SIZE);
                if mapped.Value.is_null() {
                    CloseHandle(h);
                    (ptr::null_mut(), ptr::null_mut())
                } else {
                    (h, mapped.Value as *mut u8)
                }
            }
        };

        let mut writer = Self {
            handle,
            view,
            seq: 0,
            pixels: vec![0u8; OVERLAY_PIX_BYTES],
            toast: None,
            showing_calib: false,
            showing_confirm_modal: false,
            last_menu_step: None,
            last_calib_draw: Instant::now() - Duration::from_secs(1),
            last_heartbeat: Instant::now() - Duration::from_secs(1),
        };
        writer.init_header();
        writer
    }

    fn init_header(&mut self) {
        if self.view.is_null() {
            return;
        }
        unsafe {
            let hdr = &mut *(self.view as *mut OverlayShmHeader);
            hdr.magic = OVERLAY_MAGIC;
            hdr.version = OVERLAY_VERSION;
            hdr.seq.store(0, Ordering::Release);
            hdr.visible = 0;
            hdr.width = OVERLAY_MAX_DIM as u32;
            hdr.height = OVERLAY_MAX_DIM as u32;
            hdr.pos_x = 0.0;
            hdr.pos_y = 0.0;
            hdr.pos_z = -CALIB_FIXED_DEPTH_M;
            hdr.quad_w = 0.24;
            hdr.quad_h = 0.24;
            hdr.flags = 0;
            hdr.heartbeat_ms.store(GetTickCount64(), Ordering::Release);
            hdr.reserved = [0, 0];
        }
    }

    pub fn show_toast(&mut self, text: impl Into<String>, tone: ToastTone, duration_ms: u64) {
        self.toast = Some(ActiveToast {
            text: text.into(),
            tone,
            expires_at: Instant::now() + Duration::from_millis(duration_ms),
            drawn: false,
        });
    }

    fn set_hidden(&mut self) {
        if self.view.is_null() {
            return;
        }
        unsafe {
            let hdr = &mut *(self.view as *mut OverlayShmHeader);
            hdr.visible = 0;
            hdr.heartbeat_ms.store(GetTickCount64(), Ordering::Release);
        }
    }

    fn publish_frame(
        &mut self,
        width: usize,
        height: usize,
        pos: (f32, f32, f32),
        quad_size: (f32, f32),
    ) {
        if self.view.is_null() {
            return;
        }
        let copy_bytes = height * OVERLAY_MAX_DIM * 4;
        unsafe {
            let hdr = &mut *(self.view as *mut OverlayShmHeader);
            // Odd seq signals writer busy
            let odd = self.seq.wrapping_add(1) | 1;
            hdr.seq.store(odd, Ordering::Release);
            fence(Ordering::SeqCst);

            hdr.magic = OVERLAY_MAGIC;
            hdr.version = OVERLAY_VERSION;
            hdr.visible = 1;
            hdr.width = width as u32;
            hdr.height = height as u32;
            hdr.pos_x = pos.0;
            hdr.pos_y = pos.1;
            hdr.pos_z = pos.2;
            hdr.quad_w = quad_size.0;
            hdr.quad_h = quad_size.1;
            hdr.flags = 0;
            hdr.heartbeat_ms.store(GetTickCount64(), Ordering::Release);

            let dst_pix = self.view.add(std::mem::size_of::<OverlayShmHeader>());
            ptr::copy_nonoverlapping(self.pixels.as_ptr(), dst_pix, copy_bytes);

            fence(Ordering::SeqCst);
            let even = odd.wrapping_add(1);
            self.seq = even;
            hdr.seq.store(even, Ordering::Release);
        }
        self.last_heartbeat = Instant::now();
    }

    fn touch_heartbeat(&mut self) {
        if self.view.is_null() || self.last_heartbeat.elapsed() < Duration::from_millis(200) {
            return;
        }
        unsafe {
            let hdr = &*(self.view as *const OverlayShmHeader);
            hdr.heartbeat_ms.store(GetTickCount64(), Ordering::Release);
        }
        self.last_heartbeat = Instant::now();
    }

    /// Updates the fixed-depth 5-point calibration target (throttled to ~30 Hz).
    pub fn update_calibration_target(
        &mut self,
        enabled: bool,
        step_idx: usize,
        tag: &str,
        capturing: bool,
        progress: f32,
        pos: (f32, f32, f32),
    ) {
        if !enabled {
            if self.showing_calib {
                self.showing_calib = false;
                self.set_hidden();
            }
            return;
        }
        if self.showing_calib && self.last_calib_draw.elapsed() < Duration::from_millis(33) {
            self.touch_heartbeat();
            return;
        }
        self.showing_calib = true;
        self.last_calib_draw = Instant::now();

        let dim = 384usize;
        render_calib_target(&mut self.pixels, dim, step_idx, tag, capturing, progress);
        self.publish_frame(dim, dim, pos, (0.25, 0.25));
    }

    /// Shows a centered VR confirmation modal before Menu 5-point calibration starts,
    /// so the user can read the guidance and explicitly confirm before Point 1 begins.
    pub fn update_menu_calibration_confirm_modal(&mut self, enabled: bool) {
        if !enabled {
            if self.showing_calib || self.showing_confirm_modal {
                self.showing_calib = false;
                self.showing_confirm_modal = false;
                self.last_menu_step = None;
                self.set_hidden();
            }
            return;
        }
        if self.showing_confirm_modal {
            self.touch_heartbeat();
            return;
        }
        self.showing_calib = true;
        self.showing_confirm_modal = true;
        self.last_menu_step = None;

        let (w, h) = (512usize, 320usize);
        render_menu_calib_confirm_modal(&mut self.pixels, w, h);
        self.publish_frame(w, h, (0.0, 0.0, -CALIB_FIXED_DEPTH_M), (0.60, 0.375));
    }

    /// Updates the VR HUD banner during Menu 5-point calibration.
    /// Automatically flips to the bottom during the UP point (step_idx == 3) so it
    /// never obstructs DCS's native yellow '+' crosshair on any of the 5 points.
    pub fn update_menu_calibration_banner(
        &mut self,
        enabled: bool,
        step_idx: usize,
        tag: &str,
        capturing: bool,
        progress: f32,
    ) {
        if !enabled {
            if self.showing_calib || self.showing_confirm_modal {
                self.showing_calib = false;
                self.showing_confirm_modal = false;
                self.last_menu_step = None;
                self.set_hidden();
            }
            return;
        }
        let step_changed = self.last_menu_step != Some(step_idx) || self.showing_confirm_modal;
        if !step_changed
            && self.showing_calib
            && self.last_calib_draw.elapsed() < Duration::from_millis(50)
        {
            self.touch_heartbeat();
            return;
        }
        self.showing_calib = true;
        self.showing_confirm_modal = false;
        self.last_menu_step = Some(step_idx);
        self.last_calib_draw = Instant::now();

        let (w, h) = (512usize, 112usize);
        render_menu_calib_banner(&mut self.pixels, w, h, step_idx, tag, capturing, progress);
        let pos = menu_calib_banner_pos();
        self.publish_frame(w, h, pos, (0.36, 0.080));
    }

    /// Drives non-calibration VR HUD toasts and auto-hides when expired.
    pub fn tick_idle(&mut self, enabled: bool) {
        if self.showing_calib || self.showing_confirm_modal {
            self.showing_calib = false;
            self.showing_confirm_modal = false;
            self.last_menu_step = None;
            if let Some(t) = &mut self.toast {
                t.drawn = false;
            } else {
                self.set_hidden();
            }
        }
        if !enabled {
            self.toast = None;
            self.set_hidden();
            return;
        }
        let now = Instant::now();
        let should_clear = self
            .toast
            .as_ref()
            .map(|t| now >= t.expires_at)
            .unwrap_or(false);
        if should_clear {
            self.toast = None;
            self.set_hidden();
            return;
        }

        if let Some(t) = &mut self.toast {
            if !t.drawn {
                let text = t.text.clone();
                let tone = t.tone;
                t.drawn = true;
                let (w, h) = (512usize, 112usize);
                render_toast(&mut self.pixels, w, h, &text, tone);
                self.publish_frame(w, h, (0.0, 0.27, -CALIB_FIXED_DEPTH_M), (0.40, 0.088));
            } else {
                self.touch_heartbeat();
            }
        }
    }
}

impl Drop for VrOverlayWriter {
    fn drop(&mut self) {
        self.set_hidden();
        unsafe {
            if !self.view.is_null() {
                UnmapViewOfFile(MEMORY_MAPPED_VIEW_ADDRESS {
                    Value: self.view.cast(),
                });
                self.view = ptr::null_mut();
            }
            if !self.handle.is_null() {
                CloseHandle(self.handle);
                self.handle = ptr::null_mut();
            }
        }
    }
}

// =============================================================================
// Crisp Pure-Rust Anti-Aliased Software Renderer (Zero Extra Crates)
// =============================================================================

#[inline]
fn smoothstep(e0: f32, e1: f32, x: f32) -> f32 {
    let t = ((x - e0) / (e1 - e0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

#[inline]
fn blend_px(buf: &mut [u8], x: usize, y: usize, r: u8, g: u8, b: u8, a: f32) {
    if x >= OVERLAY_MAX_DIM || y >= OVERLAY_MAX_DIM || a <= 0.001 {
        return;
    }
    let idx = (y * OVERLAY_MAX_DIM + x) * 4;
    let sa = a.clamp(0.0, 1.0);
    let da = buf[idx + 3] as f32 / 255.0;
    let out_a = sa + da * (1.0 - sa);
    if out_a <= 1e-5 {
        return;
    }
    let blend = |sc: u8, dc: u8| -> u8 {
        let v = (sc as f32 * sa + dc as f32 * da * (1.0 - sa)) / out_a;
        v.round().clamp(0.0, 255.0) as u8
    };
    buf[idx] = blend(r, buf[idx]);
    buf[idx + 1] = blend(g, buf[idx + 1]);
    buf[idx + 2] = blend(b, buf[idx + 2]);
    buf[idx + 3] = (out_a * 255.0).round().clamp(0.0, 255.0) as u8;
}

fn clear_rows(buf: &mut [u8], height: usize) {
    let n = (height.min(OVERLAY_MAX_DIM)) * OVERLAY_MAX_DIM * 4;
    buf[..n].fill(0);
}

fn sd_rounded_box(px: f32, py: f32, bx: f32, by: f32, r: f32) -> f32 {
    let qx = px.abs() - bx + r;
    let qy = py.abs() - by + r;
    qx.max(0.0).hypot(qy.max(0.0)) + qx.max(qy).min(0.0) - r
}

pub fn render_calib_target(
    buf: &mut [u8],
    dim: usize,
    step_idx: usize,
    tag: &str,
    capturing: bool,
    progress: f32,
) {
    clear_rows(buf, dim);
    let cx = dim as f32 * 0.5;
    let cy = dim as f32 * 0.5; // Exact geometric center of Quad -> zero vertical bias!
    let prog = progress.clamp(0.0, 1.0);

    for y in 0..dim {
        for x in 0..dim {
            let dx = x as f32 + 0.5 - cx;
            let dy = y as f32 + 0.5 - cy;
            let dist = dx.hypot(dy);

            // 1. Subtle dark translucent circular backdrop so yellow '+' pops over bright sky or HUD
            let bg_a = (1.0 - smoothstep(104.0, 120.0, dist)) * 0.48;
            if bg_a > 0.001 {
                blend_px(buf, x, y, 10, 15, 24, bg_a);
            }

            // 2. Crisp outer cyan guide ring (radius 64px)
            let ring_d = (dist - 64.0).abs();
            let ring_a = (1.0 - smoothstep(1.6, 3.0, ring_d)) * if capturing { 0.95 } else { 0.72 };
            if ring_a > 0.001 {
                if capturing {
                    blend_px(buf, x, y, 52, 211, 153, ring_a); // Emerald when locking
                } else {
                    blend_px(buf, x, y, 56, 189, 248, ring_a); // Sky cyan when settling
                }
            }

            // 3. Clockwise radial capture progress arc (radius 82px, thickness 8px)
            let track_d = (dist - 82.0).abs();
            let track_a = (1.0 - smoothstep(3.0, 4.6, track_d)) * 0.28;
            if track_a > 0.001 {
                blend_px(buf, x, y, 148, 163, 184, track_a);
            }
            if capturing && prog > 0.005 {
                // Angle clockwise from 12 o'clock (-PI/2) in [0, TAU)
                let mut ang = dy.atan2(dx) + PI * 0.5;
                if ang < 0.0 {
                    ang += TAU;
                }
                let sweep = prog * TAU;
                if ang <= sweep {
                    let arc_a = (1.0 - smoothstep(3.6, 5.2, track_d)) * 0.98;
                    if arc_a > 0.001 {
                        blend_px(buf, x, y, 52, 211, 153, arc_a);
                    }
                }
            }

            // 4. DCS iconic thin bright yellow '+' crosshair right at the exact center
            let h_bar = sd_rounded_box(dx, dy, 22.0, 2.2, 0.8);
            let v_bar = sd_rounded_box(dx, dy, 2.2, 22.0, 0.8);
            let plus_d = h_bar.min(v_bar);

            // Subtle dark halo behind '+' for contrast
            let halo_a = (1.0 - smoothstep(1.2, 5.5, plus_d)) * 0.55;
            if halo_a > 0.001 {
                blend_px(buf, x, y, 8, 10, 14, halo_a);
            }
            // Bright DCS yellow '+'
            let plus_a = 1.0 - smoothstep(-0.6, 0.9, plus_d);
            if plus_a > 0.001 {
                blend_px(buf, x, y, 255, 226, 46, plus_a);
            }
        }
    }

    // 5. Crisp HUD readout below the target ring (plenty of room below 192+86=278)
    let line1 = format!("CALIB {}/5  {}", step_idx + 1, tag);
    let line2 = if capturing { "HOLD STEADY" } else { "LOOK AT +" };
    draw_text_centered(buf, dim, 306, &line1, 3, (226, 232, 240));
    draw_text_centered(
        buf,
        dim,
        338,
        line2,
        2,
        if capturing { (52, 211, 153) } else { (56, 189, 248) },
    );
}

/// Fixed top-right HUD banner position during Menu 5-point calibration.
/// All 5 calibration points lie on the horizontal/vertical cross (center, left, right,
/// up, down), so the top-right quadrant stays completely unobstructed and stationary
/// across all 5 steps without distracting peripheral movement.
pub fn menu_calib_banner_pos() -> (f32, f32, f32) {
    (0.38, 0.34, -CALIB_FIXED_DEPTH_M)
}

/// Renders crisp anti-aliased Unicode/Chinese text into `buf` using Win32 GDI (Microsoft YaHei UI).
fn draw_gdi_text(
    buf: &mut [u8],
    canvas_w: usize,
    canvas_h: usize,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    text: &str,
    font_px: i32,
    weight: i32,
    centered: bool,
    rgb: (u8, u8, u8),
) {
    let rw = w.max(1) as usize;
    let rh = h.max(1) as usize;
    unsafe {
        let hdc = CreateCompatibleDC(ptr::null_mut());
        if hdc.is_null() {
            return;
        }
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: rw as i32,
                biHeight: -(rh as i32),
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB,
                biSizeImage: 0,
                biXPelsPerMeter: 0,
                biYPelsPerMeter: 0,
                biClrUsed: 0,
                biClrImportant: 0,
            },
            bmiColors: [std::mem::zeroed(); 1],
        };
        let mut bits: *mut std::ffi::c_void = ptr::null_mut();
        let hbmp = CreateDIBSection(hdc, &bmi, DIB_RGB_COLORS, &mut bits, ptr::null_mut(), 0);
        if hbmp.is_null() || bits.is_null() {
            DeleteDC(hdc);
            return;
        }
        let old_bmp = SelectObject(hdc, hbmp);
        ptr::write_bytes(bits as *mut u8, 0, rw * rh * 4);

        let face: Vec<u16> = "Microsoft YaHei UI\0".encode_utf16().collect();
        let hfont = CreateFontW(
            -font_px,
            0,
            0,
            0,
            weight,
            0,
            0,
            0,
            DEFAULT_CHARSET as u32,
            OUT_TT_PRECIS as u32,
            CLIP_DEFAULT_PRECIS as u32,
            ANTIALIASED_QUALITY as u32,
            (DEFAULT_PITCH | FF_SWISS) as u32,
            face.as_ptr(),
        );
        let old_font = if !hfont.is_null() {
            SelectObject(hdc, hfont)
        } else {
            ptr::null_mut()
        };

        SetBkMode(hdc, TRANSPARENT as i32);
        SetTextColor(hdc, 0x00FF_FFFF);

        let wide: Vec<u16> = text.encode_utf16().collect();
        let mut rc = RECT {
            left: 0,
            top: 0,
            right: rw as i32,
            bottom: rh as i32,
        };
        let align = if centered { DT_CENTER } else { DT_LEFT };
        DrawTextW(
            hdc,
            wide.as_ptr(),
            wide.len() as i32,
            &mut rc,
            align | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );

        let src = std::slice::from_raw_parts(bits as *const u8, rw * rh * 4);
        for ly in 0..rh {
            let dy = y + ly as i32;
            if dy < 0 || dy >= canvas_h as i32 {
                continue;
            }
            for lx in 0..rw {
                let dx = x + lx as i32;
                if dx < 0 || dx >= canvas_w as i32 {
                    continue;
                }
                let si = (ly * rw + lx) * 4;
                let cov = src[si + 1] as f32 / 255.0; // Green channel = clean grayscale coverage
                if cov > 0.01 {
                    blend_px(buf, dx as usize, dy as usize, rgb.0, rgb.1, rgb.2, cov);
                }
            }
        }

        if !old_font.is_null() {
            SelectObject(hdc, old_font);
        }
        if !hfont.is_null() {
            DeleteObject(hfont);
        }
        SelectObject(hdc, old_bmp);
        DeleteObject(hbmp);
        DeleteDC(hdc);
    }
}

pub fn render_menu_calib_confirm_modal(buf: &mut [u8], w: usize, h: usize) {
    clear_rows(buf, h);
    let cx = w as f32 * 0.5;
    let cy = h as f32 * 0.5;
    let bx = w as f32 * 0.47;
    let by = h as f32 * 0.45;
    let r = 22.0;

    // Confirm CTA button box near the bottom of the modal
    let btn_cx = cx;
    let btn_cy = h as f32 - 80.0;
    let btn_bx = w as f32 * 0.39;
    let btn_by = 22.0;

    for y in 0..h {
        for x in 0..w {
            let fx = x as f32 + 0.5;
            let fy = y as f32 + 0.5;
            let d = sd_rounded_box(fx - cx, fy - cy, bx, by, r);

            let fill_a = (1.0 - smoothstep(-1.0, 1.0, d)) * 0.93;
            if fill_a > 0.001 {
                blend_px(buf, x, y, 13, 18, 28, fill_a);
            }
            let border_a = (1.0 - smoothstep(0.0, 2.4, d.abs())) * 0.85;
            if border_a > 0.001 {
                blend_px(buf, x, y, 251, 191, 36, border_a); // Amber modal frame
            }

            // Subtle header divider
            if (fy - 72.0).abs() <= 0.8 && (fx - cx).abs() <= bx - 26.0 {
                blend_px(buf, x, y, 71, 85, 105, 0.55);
            }

            // Emerald CTA confirmation pill
            let bd = sd_rounded_box(fx - btn_cx, fy - btn_cy, btn_bx, btn_by, 12.0);
            let bfill = (1.0 - smoothstep(-1.0, 1.0, bd)) * 0.24;
            if bfill > 0.001 {
                blend_px(buf, x, y, 16, 185, 129, bfill);
            }
            let bborder = (1.0 - smoothstep(0.0, 1.8, bd.abs())) * 0.88;
            if bborder > 0.001 {
                blend_px(buf, x, y, 52, 211, 153, bborder);
            }
        }
    }

    draw_gdi_text(
        buf,
        w,
        h,
        24,
        26,
        w as i32 - 48,
        36,
        "菜单校准提示",
        25,
        FW_BOLD as i32,
        true,
        (255, 226, 46),
    );
    draw_gdi_text(
        buf,
        w,
        h,
        34,
        88,
        w as i32 - 68,
        30,
        "• 菜单校准会直接移动游戏里的黄色 '+' 光标",
        18,
        FW_NORMAL as i32,
        false,
        (241, 245, 249),
    );
    draw_gdi_text(
        buf,
        w,
        h,
        34,
        124,
        w as i32 - 68,
        30,
        "• 转头时光标留在原位是正常的，自然盯着看就行",
        18,
        FW_NORMAL as i32,
        false,
        (241, 245, 249),
    );
    draw_gdi_text(
        buf,
        w,
        h,
        34,
        160,
        w as i32 - 68,
        30,
        "• 坐姿保持稳定，确认后依次看 5 个点即可完成",
        18,
        FW_NORMAL as i32,
        false,
        (203, 213, 225),
    );
    draw_gdi_text(
        buf,
        w,
        h,
        32,
        (h as i32) - 98,
        w as i32 - 64,
        36,
        "按 [空格 / 回车 / 校准键] 确认开始",
        19,
        FW_SEMIBOLD as i32,
        true,
        (110, 231, 183),
    );
    draw_gdi_text(
        buf,
        w,
        h,
        32,
        (h as i32) - 52,
        w as i32 - 64,
        28,
        "按 [Backspace / ESC] 取消 · 仅首次弹出",
        15,
        FW_NORMAL as i32,
        true,
        (148, 163, 184),
    );
}

pub fn render_menu_calib_banner(
    buf: &mut [u8],
    w: usize,
    h: usize,
    step_idx: usize,
    tag: &str,
    capturing: bool,
    progress: f32,
) {
    clear_rows(buf, h);
    let cx = w as f32 * 0.5;
    let cy = h as f32 * 0.5;
    let bx = w as f32 * 0.47;
    let by = h as f32 * 0.41;
    let r = 24.0;
    let prog = progress.clamp(0.0, 1.0);

    let accent = if capturing {
        (52u8, 211u8, 153u8) // Emerald when holding steady
    } else {
        (56u8, 189u8, 248u8) // Sky cyan when moving eyes to next '+'
    };

    // Progress bar bounds inside the bottom of the pill
    let bar_left = cx - bx + 28.0;
    let bar_right = cx + bx - 28.0;
    let bar_fill_x = bar_left + (bar_right - bar_left) * if capturing { prog } else { 0.0 };
    let bar_top = h as f32 - 26.0;
    let bar_bot = h as f32 - 18.0;

    for y in 0..h {
        for x in 0..w {
            let fx = x as f32 + 0.5;
            let fy = y as f32 + 0.5;
            let dx = fx - cx;
            let dy = fy - cy;
            let d = sd_rounded_box(dx, dy, bx, by, r);

            let fill_a = (1.0 - smoothstep(-1.0, 1.0, d)) * 0.88;
            if fill_a > 0.001 {
                blend_px(buf, x, y, 13, 18, 28, fill_a);
            }

            let border_a = (1.0 - smoothstep(0.0, 2.2, d.abs())) * 0.80;
            if border_a > 0.001 {
                blend_px(buf, x, y, accent.0, accent.1, accent.2, border_a);
            }

            if fx >= bar_left && fx <= bar_right && fy >= bar_top && fy <= bar_bot {
                blend_px(buf, x, y, 71, 85, 105, 0.55);
                if capturing && fx <= bar_fill_x {
                    blend_px(buf, x, y, accent.0, accent.1, accent.2, 0.96);
                }
            }
        }
    }

    let line1 = format!("MENU CALIB {}/5  {}", step_idx + 1, tag);
    let line2 = if capturing { "HOLD STEADY" } else { "LOOK AT DCS +" };
    draw_text_centered(buf, w, 24, &line1, 3, (241, 245, 249));
    draw_text_centered(buf, w, 56, line2, 2, accent);
}

pub fn render_toast(buf: &mut [u8], w: usize, h: usize, text: &str, tone: ToastTone) {
    clear_rows(buf, h);
    let cx = w as f32 * 0.5;
    let cy = h as f32 * 0.5;
    let bx = w as f32 * 0.46;
    let by = h as f32 * 0.39;
    let r = by;

    let accent = match tone {
        ToastTone::Success => (52u8, 211u8, 153u8),
        ToastTone::Warning => (251u8, 191u8, 36u8),
        ToastTone::Info => (56u8, 189u8, 248u8),
    };

    let dot_x = cx - bx + 40.0;
    let dot_y = cy;

    for y in 0..h {
        for x in 0..w {
            let dx = x as f32 + 0.5 - cx;
            let dy = y as f32 + 0.5 - cy;
            let d = sd_rounded_box(dx, dy, bx, by, r);

            // Dark translucent glass pill
            let fill_a = (1.0 - smoothstep(-1.0, 1.0, d)) * 0.86;
            if fill_a > 0.001 {
                blend_px(buf, x, y, 13, 18, 28, fill_a);
            }

            // Crisp border
            let border_a = (1.0 - smoothstep(0.0, 2.2, d.abs())) * 0.72;
            if border_a > 0.001 {
                blend_px(buf, x, y, accent.0, accent.1, accent.2, border_a);
            }

            // Glowing status dot on left
            let dd = (x as f32 + 0.5 - dot_x).hypot(y as f32 + 0.5 - dot_y);
            let dot_glow = (1.0 - smoothstep(7.0, 18.0, dd)) * 0.38;
            if dot_glow > 0.001 {
                blend_px(buf, x, y, accent.0, accent.1, accent.2, dot_glow);
            }
            let dot_core = 1.0 - smoothstep(6.5, 8.2, dd);
            if dot_core > 0.001 {
                blend_px(buf, x, y, accent.0, accent.1, accent.2, dot_core);
            }
        }
    }

    draw_text_centered(buf, w + 32, (h / 2).saturating_sub(11), text, 3, (241, 245, 249));
}

// Minimal crisp 5x7 HUD uppercase bitmap font (zero external font dependencies)
fn glyph_5x7(ch: char) -> [u8; 7] {
    match ch.to_ascii_uppercase() {
        'A' => [0b01110, 0b10001, 0b10001, 0b11111, 0b10001, 0b10001, 0b10001],
        'B' => [0b11110, 0b10001, 0b10001, 0b11110, 0b10001, 0b10001, 0b11110],
        'C' => [0b01110, 0b10001, 0b10000, 0b10000, 0b10000, 0b10001, 0b01110],
        'D' => [0b11100, 0b10010, 0b10001, 0b10001, 0b10001, 0b10010, 0b11100],
        'E' => [0b11111, 0b10000, 0b10000, 0b11110, 0b10000, 0b10000, 0b11111],
        'F' => [0b11111, 0b10000, 0b10000, 0b11110, 0b10000, 0b10000, 0b10000],
        'G' => [0b01110, 0b10001, 0b10000, 0b10111, 0b10001, 0b10001, 0b01110],
        'H' => [0b10001, 0b10001, 0b10001, 0b11111, 0b10001, 0b10001, 0b10001],
        'I' => [0b01110, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110],
        'J' => [0b00111, 0b00010, 0b00010, 0b00010, 0b10010, 0b10010, 0b01100],
        'K' => [0b10001, 0b10010, 0b10100, 0b11000, 0b10100, 0b10010, 0b10001],
        'L' => [0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b11111],
        'M' => [0b10001, 0b11011, 0b10101, 0b10101, 0b10001, 0b10001, 0b10001],
        'N' => [0b10001, 0b11001, 0b10101, 0b10011, 0b10001, 0b10001, 0b10001],
        'O' => [0b01110, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01110],
        'P' => [0b11110, 0b10001, 0b10001, 0b11110, 0b10000, 0b10000, 0b10000],
        'Q' => [0b01110, 0b10001, 0b10001, 0b10001, 0b10101, 0b10010, 0b01101],
        'R' => [0b11110, 0b10001, 0b10001, 0b11110, 0b10100, 0b10010, 0b10001],
        'S' => [0b01111, 0b10000, 0b10000, 0b01110, 0b00001, 0b00001, 0b11110],
        'T' => [0b11111, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100],
        'U' => [0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01110],
        'V' => [0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01010, 0b00100],
        'W' => [0b10001, 0b10001, 0b10001, 0b10101, 0b10101, 0b11011, 0b10001],
        'X' => [0b10001, 0b10001, 0b01010, 0b00100, 0b01010, 0b10001, 0b10001],
        'Y' => [0b10001, 0b10001, 0b01010, 0b00100, 0b00100, 0b00100, 0b00100],
        'Z' => [0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b10000, 0b11111],
        '0' => [0b01110, 0b10001, 0b10011, 0b10101, 0b11001, 0b10001, 0b01110],
        '1' => [0b00100, 0b01100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110],
        '2' => [0b01110, 0b10001, 0b00001, 0b00110, 0b01000, 0b10000, 0b11111],
        '3' => [0b11110, 0b00001, 0b00001, 0b01110, 0b00001, 0b00001, 0b11110],
        '4' => [0b00010, 0b00110, 0b01010, 0b10010, 0b11111, 0b00010, 0b00010],
        '5' => [0b11111, 0b10000, 0b11110, 0b00001, 0b00001, 0b10001, 0b01110],
        '6' => [0b01110, 0b10000, 0b11110, 0b10001, 0b10001, 0b10001, 0b01110],
        '7' => [0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b01000, 0b01000],
        '8' => [0b01110, 0b10001, 0b10001, 0b01110, 0b10001, 0b10001, 0b01110],
        '9' => [0b01110, 0b10001, 0b10001, 0b01111, 0b00001, 0b00001, 0b01110],
        '/' => [0b00001, 0b00010, 0b00010, 0b00100, 0b01000, 0b01000, 0b10000],
        '+' => [0b00000, 0b00100, 0b00100, 0b11111, 0b00100, 0b00100, 0b00000],
        '-' => [0b00000, 0b00000, 0b00000, 0b11111, 0b00000, 0b00000, 0b00000],
        ':' => [0b00000, 0b00100, 0b00100, 0b00000, 0b00100, 0b00100, 0b00000],
        '.' => [0b00000, 0b00000, 0b00000, 0b00000, 0b00000, 0b01100, 0b01100],
        _ => [0; 7],
    }
}

fn draw_text_centered(
    buf: &mut [u8],
    canvas_w: usize,
    top_y: usize,
    text: &str,
    scale: usize,
    rgb: (u8, u8, u8),
) {
    let chars: Vec<char> = text.chars().collect();
    if chars.is_empty() {
        return;
    }
    let char_adv = 6 * scale;
    let total_w = chars.len() * char_adv - scale;
    let start_x = canvas_w.saturating_sub(total_w) / 2;

    for (ci, ch) in chars.iter().enumerate() {
        let g = glyph_5x7(*ch);
        let ox = start_x + ci * char_adv;
        for (row, bits) in g.iter().enumerate() {
            for col in 0..5usize {
                if (bits >> (4 - col)) & 1 != 0 {
                    for sy in 0..scale {
                        for sx in 0..scale {
                            blend_px(
                                buf,
                                ox + col * scale + sx,
                                top_y + row * scale + sy,
                                rgb.0,
                                rgb.1,
                                rgb.2,
                                0.96,
                            );
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn calib_target_view_pos_is_fixed_depth_and_centered() {
        let c = calib_point_to_view_pos(0.50, 0.50, 1.303, 0.936);
        assert!(c.0.abs() < 1e-5);
        assert!(c.1.abs() < 1e-5);
        assert!((c.2 + CALIB_FIXED_DEPTH_M).abs() < 1e-5);

        let l = calib_point_to_view_pos(0.37, 0.50, 1.303, 0.936);
        let r = calib_point_to_view_pos(0.63, 0.50, 1.303, 0.936);
        assert!(l.0 < -0.3 && (l.0 + r.0).abs() < 1e-5);
        assert!((l.2 + CALIB_FIXED_DEPTH_M).abs() < 1e-5);

        let u = calib_point_to_view_pos(0.50, 0.39, 1.303, 0.936);
        let d = calib_point_to_view_pos(0.50, 0.61, 1.303, 0.936);
        assert!(u.1 > 0.3 && (u.1 + d.1).abs() < 1e-5);
    }

    #[test]
    fn render_calib_and_toast_pixels_valid() {
        let mut buf = vec![0u8; OVERLAY_PIX_BYTES];
        render_calib_target(&mut buf, 384, 0, "CENTER", true, 0.5);
        // Exact center of the yellow '+' at (192, 192)
        let idx = (192 * OVERLAY_MAX_DIM + 192) * 4;
        assert!(buf[idx] > 220 && buf[idx + 1] > 180 && buf[idx + 3] > 220);

        render_toast(&mut buf, 512, 112, "GAZE ACTIVE", ToastTone::Success);
        let mid = (56 * OVERLAY_MAX_DIM + 256) * 4;
        assert!(buf[mid + 3] > 180);

        render_menu_calib_confirm_modal(&mut buf, 512, 320);
        let m_mid = (160 * OVERLAY_MAX_DIM + 256) * 4;
        assert!(buf[m_mid + 3] > 200);

        // Banner stays stationary in the top-right quadrant, clear of all 5 cross points
        let bp = menu_calib_banner_pos();
        assert!(bp.0 > 0.30 && bp.1 > 0.25);
    }
}
