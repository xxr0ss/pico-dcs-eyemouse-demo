//! Shared-memory VR Quad Overlay renderer for `XR_APILAYER_PICO_dcs_gaze`.
//!
//! Draws:
//!   1. Fixed-depth (1.50 m) 7-point hexagonal orbital calibration target (tactical emerald
//!      arc trails + shrinking fixation orb + centered fade-out instruction), completely
//!      eliminating cockpit/sky depth jumping and eye-vergence parallax during calibration.
//!   2. Lightweight VR HUD status toasts (GAZE ACTIVE / PAUSED / RECENTERED / 3D SNAP).

use crate::gaze_filter::{HEX_CALIB_DEPTH_M, HEX_QUAD_SIZE_M, OrbitalVisualPhase};
use std::f32::consts::PI;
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
#[cfg(test)]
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
#[cfg(test)]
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
    calib_complete_started: Option<Instant>,
    showing_calib: bool,
    showing_confirm_modal: bool,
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
            calib_complete_started: None,
            showing_calib: false,
            showing_confirm_modal: false,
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
        self.calib_complete_started = None;
        self.toast = Some(ActiveToast {
            text: text.into(),
            tone,
            expires_at: Instant::now() + Duration::from_millis(duration_ms),
            drawn: false,
        });
    }

    /// Triggers the closing rainbow ring + centered "✓ 校准完成" animation.
    pub fn start_calib_complete_anim(&mut self) {
        self.toast = None;
        self.calib_complete_started = Some(Instant::now());
        self.last_calib_draw = Instant::now() - Duration::from_secs(1);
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

    /// Updates the PICO-inspired 7-point hexagonal orbital VR calibration (~60 Hz).
    pub fn update_orbital_calibration(&mut self, enabled: bool, phase: OrbitalVisualPhase) {
        if !enabled {
            if self.showing_calib || self.showing_confirm_modal {
                self.showing_calib = false;
                self.showing_confirm_modal = false;
                self.set_hidden();
            }
            return;
        }
        if self.showing_calib
            && !self.showing_confirm_modal
            && self.last_calib_draw.elapsed() < Duration::from_millis(16)
        {
            self.touch_heartbeat();
            return;
        }
        self.showing_calib = true;
        self.showing_confirm_modal = false;
        self.calib_complete_started = None;
        self.last_calib_draw = Instant::now();

        render_orbital_calib_frame(&mut self.pixels, phase);
        self.publish_frame(
            OVERLAY_MAX_DIM,
            OVERLAY_MAX_DIM,
            (0.0, 0.0, -HEX_CALIB_DEPTH_M),
            (HEX_QUAD_SIZE_M, HEX_QUAD_SIZE_M),
        );
    }

    /// Shows a centered VR confirmation modal before Menu 5-point calibration starts,
    /// so the user can read the guidance and explicitly confirm before Point 1 begins.
    pub fn update_menu_calibration_confirm_modal(&mut self, enabled: bool) {
        if !enabled {
            self.hide_active_calibration();
            return;
        }
        if self.showing_confirm_modal {
            self.touch_heartbeat();
            return;
        }
        self.showing_calib = true;
        self.showing_confirm_modal = true;

        let (w, h) = (512usize, 320usize);
        render_menu_calib_confirm_modal(&mut self.pixels, w, h);
        self.publish_frame(w, h, (0.0, 0.0, -CALIB_FIXED_DEPTH_M), (0.60, 0.375));
    }

    /// Hides any active calibration overlay / modal so Menu calibration stays
    /// completely distraction-free while the user follows DCS's native '+'.
    pub fn hide_active_calibration(&mut self) {
        if self.showing_calib || self.showing_confirm_modal {
            self.showing_calib = false;
            self.showing_confirm_modal = false;
            self.set_hidden();
        }
    }

    /// Drives non-calibration VR HUD toasts, closing calibration animation, and auto-hides.
    pub fn tick_idle(&mut self, enabled: bool) {
        if self.showing_calib || self.showing_confirm_modal {
            self.showing_calib = false;
            self.showing_confirm_modal = false;
            if self.calib_complete_started.is_none() {
                if let Some(t) = &mut self.toast {
                    t.drawn = false;
                } else {
                    self.set_hidden();
                }
            }
        }
        if !enabled {
            self.toast = None;
            self.calib_complete_started = None;
            self.set_hidden();
            return;
        }

        if let Some(started) = self.calib_complete_started {
            let elapsed = started.elapsed().as_secs_f32();
            const TOTAL_COMPLETE_SEC: f32 = 1.85;
            if elapsed >= TOTAL_COMPLETE_SEC {
                self.calib_complete_started = None;
                self.set_hidden();
                return;
            }
            if self.last_calib_draw.elapsed() >= Duration::from_millis(16) {
                self.last_calib_draw = Instant::now();
                render_orbital_complete_frame(&mut self.pixels, elapsed);
                self.publish_frame(
                    OVERLAY_MAX_DIM,
                    OVERLAY_MAX_DIM,
                    (0.0, 0.0, -HEX_CALIB_DEPTH_M),
                    (HEX_QUAD_SIZE_M, HEX_QUAD_SIZE_M),
                );
            } else {
                self.touch_heartbeat();
            }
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

#[inline]
fn ease_in_out_cubic(t: f32) -> f32 {
    let x = t.clamp(0.0, 1.0);
    if x < 0.5 {
        4.0 * x * x * x
    } else {
        1.0 - (-2.0 * x + 2.0).powi(3) * 0.5
    }
}

#[inline]
fn ease_out_cubic(t: f32) -> f32 {
    let x = 1.0 - t.clamp(0.0, 1.0);
    1.0 - x * x * x
}

#[inline]
fn sd_segment(px: f32, py: f32, ax: f32, ay: f32, bx: f32, by: f32) -> f32 {
    let pax = px - ax;
    let pay = py - ay;
    let bax = bx - ax;
    let bay = by - ay;
    let denom = (bax * bax + bay * bay).max(1e-6);
    let h = ((pax * bax + pay * bay) / denom).clamp(0.0, 1.0);
    (pax - bax * h).hypot(pay - bay * h)
}

// Sleek minimalist tactical emerald palette (modern stealth avionics / optical green)
const TAC_GREEN_DIM: (u8, u8, u8) = (16, 185, 129);    // #10b981 traversed trail
const TAC_GREEN_MAIN: (u8, u8, u8) = (52, 211, 153);   // #34d399 orb & active arc
const TAC_GREEN_BRIGHT: (u8, u8, u8) = (167, 243, 208); // #a7f3d0 luminous head / highlight
const TAC_CENTER_ORB: (u8, u8, u8) = (110, 231, 183);  // #6ee7b7 center fixation orb

const ORBIT_R_PX: f32 = 186.0;

#[inline]
fn lerp_rgb(a: (u8, u8, u8), b: (u8, u8, u8), t: f32) -> (u8, u8, u8) {
    let k = t.clamp(0.0, 1.0);
    (
        (a.0 as f32 + (b.0 as f32 - a.0 as f32) * k).round() as u8,
        (a.1 as f32 + (b.1 as f32 - a.1 as f32) * k).round() as u8,
        (a.2 as f32 + (b.2 as f32 - a.2 as f32) * k).round() as u8,
    )
}

#[inline]
fn hex_vertex_px(hex_idx: usize) -> (f32, f32) {
    let cx = OVERLAY_MAX_DIM as f32 * 0.5;
    let cy = OVERLAY_MAX_DIM as f32 * 0.5;
    let ang = (hex_idx as f32) * (PI / 3.0);
    (cx + ORBIT_R_PX * ang.sin(), cy - ORBIT_R_PX * ang.cos())
}

/// Draws the clockwise tactical-emerald orbital trail from 12 o'clock up to `sweep_deg`
/// with mathematically smooth semicircular rounded caps at BOTH ends, while cleanly
/// masking out any active fixation orb so zero trail pixels bleed through.
fn draw_orbital_trail_masked(
    buf: &mut [u8],
    sweep_deg: f32,
    head_tail_deg: f32,
    base_alpha: f32,
    global_alpha: f32,
    mask_orb: Option<(f32, f32, f32)>,
) {
    if sweep_deg <= 0.1 || global_alpha <= 0.004 {
        return;
    }
    let cx = OVERLAY_MAX_DIM as f32 * 0.5;
    let cy = OVERLAY_MAX_DIM as f32 * 0.5;
    let full_circle = sweep_deg >= 359.5;
    let r_min_sq = (ORBIT_R_PX - 13.0).powi(2);
    let r_max_sq = (ORBIT_R_PX + 13.0).powi(2);
    let y0 = ((cy - ORBIT_R_PX - 14.0).max(0.0)) as usize;
    let y1 = ((cy + ORBIT_R_PX + 14.0).min(OVERLAY_MAX_DIM as f32)) as usize;
    let x0 = ((cx - ORBIT_R_PX - 14.0).max(0.0)) as usize;
    let x1 = ((cx + ORBIT_R_PX + 14.0).min(OVERLAY_MAX_DIM as f32)) as usize;

    // Exact start (12 o'clock) and head endpoint coordinates for true semicircular round caps
    let sx = cx;
    let sy = cy - ORBIT_R_PX;
    let e_rad = sweep_deg.to_radians();
    let ex = cx + ORBIT_R_PX * e_rad.sin();
    let ey = cy - ORBIT_R_PX * e_rad.cos();

    for y in y0..y1 {
        let fy = y as f32 + 0.5;
        let dy = fy - cy;
        let dy2 = dy * dy;
        for x in x0..x1 {
            let fx = x as f32 + 0.5;
            let dx = fx - cx;
            let r2 = dx * dx + dy2;
            if r2 < r_min_sq || r2 > r_max_sq {
                continue;
            }
            let mut orb_cut = 1.0f32;
            if let Some((ox, oy, orad)) = mask_orb {
                let d_orb = (fx - ox).hypot(fy - oy);
                if d_orb <= orad - 1.5 {
                    continue;
                }
                orb_cut = smoothstep(orad - 1.5, orad + 1.0, d_orb);
            }

            let mut ang = (dy.atan2(dx) + PI * 0.5).to_degrees();
            if ang < 0.0 {
                ang += 360.0;
            }

            let (rd, eff_ang) = if full_circle || ang <= sweep_deg {
                ((r2.sqrt() - ORBIT_R_PX).abs(), ang)
            } else {
                let ds = (fx - sx).hypot(fy - sy);
                let de = (fx - ex).hypot(fy - ey);
                if ds < de {
                    (ds, 0.0)
                } else {
                    (de, sweep_deg)
                }
            };
            if rd > 11.5 {
                continue;
            }

            let dist_head = (sweep_deg - eff_ang).max(0.0);
            let head_boost = if head_tail_deg > 1.0 {
                1.0 - smoothstep(0.0, head_tail_deg, dist_head)
            } else {
                0.0
            };
            let col = lerp_rgb(TAC_GREEN_DIM, TAC_GREEN_BRIGHT, head_boost * 0.78);
            let thick = 3.2 + 1.8 * head_boost;
            let a_core = (1.0 - smoothstep(thick - 0.9, thick + 0.9, rd))
                * (base_alpha + 0.62 * head_boost);
            let a_glow =
                (1.0 - smoothstep(thick, thick + 6.0, rd)) * (0.05 + 0.14 * head_boost);
            let a = a_core.max(a_glow) * global_alpha * orb_cut;
            if a > 0.004 {
                blend_px(buf, x, y, col.0, col.1, col.2, a);
            }
        }
    }
}

/// Draws a crisp opaque-feeling pastel fixation orb with a pure white core dot
/// (plus a subtle dark outer contrast rim for bright sky readability).
/// Any underlying trail pixels inside `outer_r` are already masked out so zero
/// overlap seam ever shows through.
fn draw_fixation_orb(
    buf: &mut [u8],
    ox: f32,
    oy: f32,
    outer_r: f32,
    core_r: f32,
    col: (u8, u8, u8),
    alpha: f32,
) {
    if outer_r < 0.8 || alpha <= 0.004 {
        return;
    }
    let pad = outer_r + 10.0;
    let x0 = (ox - pad).max(0.0) as usize;
    let x1 = (ox + pad + 1.0).min(OVERLAY_MAX_DIM as f32) as usize;
    let y0 = (oy - pad).max(0.0) as usize;
    let y1 = (oy + pad + 1.0).min(OVERLAY_MAX_DIM as f32) as usize;

    for y in y0..y1 {
        let dy = y as f32 + 0.5 - oy;
        for x in x0..x1 {
            let dx = x as f32 + 0.5 - ox;
            let d = dx.hypot(dy);

            // Subtle dark contrast rim outside orb so it stays clean on bright clouds
            let dark_rim = (1.0 - smoothstep(outer_r, outer_r + 5.5, d)) * 0.30 * alpha;
            if dark_rim > 0.004 && d >= outer_r - 1.0 {
                blend_px(buf, x, y, 8, 12, 18, dark_rim);
            }

            // Soft outer colored glow
            let glow = (1.0 - smoothstep(outer_r - 0.5, outer_r + 7.5, d)) * 0.28 * alpha;
            if glow > 0.004 && d >= outer_r - 0.8 {
                blend_px(buf, x, y, col.0, col.1, col.2, glow);
            }

            // Solid, clean, uniform pastel orb body (high opacity -> zero bleed-through!)
            let disc = (1.0 - smoothstep(outer_r - 1.1, outer_r + 0.7, d)) * 0.94 * alpha;
            if disc > 0.004 {
                // Gently brighter toward center for tactile optical depth
                let radial = (1.0 - (d / outer_r.max(1.0)).clamp(0.0, 1.0)).powi(2);
                let cr = (col.0 as f32 + (255.0 - col.0 as f32) * radial * 0.22).round() as u8;
                let cg = (col.1 as f32 + (255.0 - col.1 as f32) * radial * 0.22).round() as u8;
                let cb = (col.2 as f32 + (255.0 - col.2 as f32) * radial * 0.22).round() as u8;
                blend_px(buf, x, y, cr, cg, cb, disc);
            }

            // Razor-sharp pure white center fixation dot
            if core_r > 0.4 {
                let core = (1.0 - smoothstep(core_r - 0.7, core_r + 0.6, d)) * alpha;
                if core > 0.004 {
                    blend_px(buf, x, y, 255, 255, 255, core);
                }
            }
        }
    }
}

pub fn render_orbital_calib_frame(buf: &mut [u8], phase: OrbitalVisualPhase) {
    clear_rows(buf, OVERLAY_MAX_DIM);
    let cx = OVERLAY_MAX_DIM as f32 * 0.5;
    let cy = OVERLAY_MAX_DIM as f32 * 0.5;

    match phase {
        OrbitalVisualPhase::Intro { alpha } => {
            let a = alpha.clamp(0.0, 1.0);
            if a <= 0.01 {
                return;
            }
            // Subtle dark soft halo behind centered text so it pops cleanly over any sky
            let box_w = 340.0f32;
            let box_h = 56.0f32;
            let y0 = (cy - box_h * 0.5 - 12.0).max(0.0) as usize;
            let y1 = (cy + box_h * 0.5 + 12.0).min(OVERLAY_MAX_DIM as f32) as usize;
            let x0 = (cx - box_w * 0.5 - 12.0).max(0.0) as usize;
            let x1 = (cx + box_w * 0.5 + 12.0).min(OVERLAY_MAX_DIM as f32) as usize;
            for y in y0..y1 {
                for x in x0..x1 {
                    let d = sd_rounded_box(
                        x as f32 + 0.5 - cx,
                        y as f32 + 0.5 - cy,
                        box_w * 0.5,
                        box_h * 0.5,
                        28.0,
                    );
                    let ha = (1.0 - smoothstep(-2.0, 14.0, d)) * 0.42 * a;
                    if ha > 0.004 {
                        blend_px(buf, x, y, 8, 12, 18, ha);
                    }
                }
            }
            draw_gdi_text_alpha(
                buf,
                OVERLAY_MAX_DIM,
                OVERLAY_MAX_DIM,
                46,
                (cy - 22.0) as i32,
                OVERLAY_MAX_DIM as i32 - 92,
                44,
                "注视圆点，直至消失",
                30,
                FW_SEMIBOLD as i32,
                true,
                (248, 250, 252),
                a,
            );
        }
        OrbitalVisualPhase::CenterToTop { t } => {
            let e = ease_in_out_cubic(t);
            let head_y = cy - ORBIT_R_PX * e;
            let tail_y = cy - ORBIT_R_PX * (e - 0.55).max(0.0);
            let head_r = 6.0 + 12.0 * smoothstep(0.65, 1.0, e);

            // Round-capped vertical luminous stroke from tail_y up to head_y, cleanly masked under head orb
            let y0 = (head_y - 10.0).max(0.0) as usize;
            let y1 = (tail_y + 10.0).min(OVERLAY_MAX_DIM as f32) as usize;
            let x0 = (cx - 12.0) as usize;
            let x1 = (cx + 13.0) as usize;
            for y in y0..y1 {
                let fy = y as f32 + 0.5;
                let along = ((tail_y - fy) / (tail_y - head_y).max(1.0)).clamp(0.0, 1.0);
                let fade = smoothstep(0.0, 0.85, along);
                for x in x0..x1 {
                    let fx = x as f32 + 0.5;
                    let d_head = (fx - cx).hypot(fy - head_y);
                    if d_head <= head_r - 1.2 {
                        continue;
                    }
                    let cut = smoothstep(head_r - 1.2, head_r + 1.0, d_head);
                    let ds = sd_segment(fx, fy, cx, tail_y, cx, head_y);
                    let core = (1.0 - smoothstep(2.0, 3.6, ds)) * 0.92 * fade * cut;
                    let glow = (1.0 - smoothstep(3.0, 8.0, ds)) * 0.20 * fade * cut;
                    let a = core.max(glow);
                    if a > 0.004 {
                        let col = lerp_rgb(TAC_GREEN_DIM, TAC_GREEN_BRIGHT, along);
                        blend_px(buf, x, y, col.0, col.1, col.2, a);
                    }
                }
            }
            draw_fixation_orb(
                buf,
                cx,
                head_y,
                head_r,
                2.5 + 1.8 * smoothstep(0.6, 1.0, e),
                lerp_rgb(TAC_CENTER_ORB, TAC_GREEN_MAIN, e),
                0.96,
            );
        }
        OrbitalVisualPhase::ArcTransit { from_hex, t } => {
            let e = ease_in_out_cubic(t);
            let sweep_deg = (from_hex as f32 + e) * 60.0;
            let ang = sweep_deg.to_radians();
            let ox = cx + ORBIT_R_PX * ang.sin();
            let oy = cy - ORBIT_R_PX * ang.cos();
            let head_r = 7.0 + 13.0 * smoothstep(0.60, 1.0, e);

            draw_orbital_trail_masked(buf, sweep_deg, 58.0, 0.26, 1.0, Some((ox, oy, head_r)));
            draw_fixation_orb(
                buf,
                ox,
                oy,
                head_r,
                2.5 + 1.8 * smoothstep(0.55, 1.0, e),
                TAC_GREEN_MAIN,
                0.96,
            );
        }
        OrbitalVisualPhase::Point {
            step_idx,
            appear,
            capturing,
            shrink,
        } => {
            let (ox, oy, col) = if step_idx == 0 {
                (cx, cy, TAC_CENTER_ORB)
            } else {
                let hi = (step_idx - 1).min(5);
                let (vx, vy) = hex_vertex_px(hi);
                (vx, vy, TAC_GREEN_MAIN)
            };

            let (outer_r, core_r, orb_alpha) = if capturing {
                let s = ease_in_out_cubic(shrink);
                // Smoothly contract from 21px -> 0px and vanish ("直至消失")
                let r = 21.0 * (1.0 - s);
                let cr = 4.4 * (1.0 - smoothstep(0.55, 1.0, s));
                let a = 1.0 - smoothstep(0.80, 1.0, s);
                (r, cr, a)
            } else {
                let a = ease_out_cubic(appear);
                (14.0 + 7.0 * a, 3.6 + 0.8 * a, 0.82 + 0.18 * a)
            };

            if step_idx >= 2 {
                let sweep_deg = ((step_idx - 1) as f32) * 60.0;
                // Mask the orb footprint strictly out of the trail (even as it shrinks!)
                let mask = if outer_r > 1.2 {
                    Some((ox, oy, outer_r))
                } else {
                    None
                };
                draw_orbital_trail_masked(buf, sweep_deg, 46.0, 0.25, 1.0, mask);
            }

            draw_fixation_orb(buf, ox, oy, outer_r, core_r, col, orb_alpha);
        }
    }
}

/// Renders the closing rainbow circle (0..0.45s) followed by the centered minimal
/// white circle + checkmark + "校准完成" (0.35..1.85s).
pub fn render_orbital_complete_frame(buf: &mut [u8], elapsed_s: f32) {
    clear_rows(buf, OVERLAY_MAX_DIM);
    let cx = OVERLAY_MAX_DIM as f32 * 0.5;
    let cy = OVERLAY_MAX_DIM as f32 * 0.5;

    // 1. Closing rainbow arc: 300 -> 360 deg during 0..0.45s, then gently fades out by 1.20s
    let close_t = ease_in_out_cubic((elapsed_s / 0.45).clamp(0.0, 1.0));
    let sweep = 300.0 + 60.0 * close_t;
    let ring_alpha = 1.0 - smoothstep(0.55, 1.25, elapsed_s);
    if ring_alpha > 0.005 {
        draw_orbital_trail_masked(buf, sweep, 55.0 * (1.0 - close_t), 0.30, ring_alpha, None);
    }

    // 2. Centered minimal white circle + checkmark + "校准完成"
    let check_in = ease_out_cubic(((elapsed_s - 0.30) / 0.30).clamp(0.0, 1.0));
    let check_out = 1.0 - smoothstep(1.50, 1.85, elapsed_s);
    let a = check_in * check_out;
    if a <= 0.01 {
        return;
    }

    let r_circle = 30.0 + 4.0 * (1.0 - check_in);
    let pad = (r_circle + 14.0) as usize;
    let x0 = (cx as usize).saturating_sub(pad);
    let x1 = ((cx as usize) + pad).min(OVERLAY_MAX_DIM);
    let y0 = (cy as usize).saturating_sub(pad);
    let y1 = ((cy as usize) + pad).min(OVERLAY_MAX_DIM);

    // Checkmark vertices inside circle
    let p0 = (cx - 12.0, cy + 1.0);
    let p1 = (cx - 3.0, cy + 10.5);
    let p2 = (cx + 14.0, cy - 9.5);

    for y in y0..y1 {
        let fy = y as f32 + 0.5;
        for x in x0..x1 {
            let fx = x as f32 + 0.5;
            let dist = (fx - cx).hypot(fy - cy);

            // Soft dark circular backing for contrast over bright cockpit/sky
            let bg = (1.0 - smoothstep(r_circle - 1.0, r_circle + 10.0, dist)) * 0.48 * a;
            if bg > 0.004 {
                blend_px(buf, x, y, 10, 14, 22, bg);
            }
            // Crisp tactical emerald circle outline
            let rd = (dist - r_circle).abs();
            let ring = (1.0 - smoothstep(1.5, 2.8, rd)) * 0.96 * a;
            if ring > 0.004 {
                blend_px(buf, x, y, TAC_GREEN_MAIN.0, TAC_GREEN_MAIN.1, TAC_GREEN_MAIN.2, ring);
            }
            // Crisp anti-aliased checkmark
            let d1 = sd_segment(fx, fy, p0.0, p0.1, p1.0, p1.1);
            let d2 = sd_segment(fx, fy, p1.0, p1.1, p2.0, p2.1);
            let dc = d1.min(d2);
            let chk = (1.0 - smoothstep(1.6, 2.8, dc)) * 0.98 * a;
            if chk > 0.004 {
                blend_px(buf, x, y, TAC_GREEN_BRIGHT.0, TAC_GREEN_BRIGHT.1, TAC_GREEN_BRIGHT.2, chk);
            }
        }
    }

    draw_gdi_text_alpha(
        buf,
        OVERLAY_MAX_DIM,
        OVERLAY_MAX_DIM,
        120,
        (cy + 44.0) as i32,
        OVERLAY_MAX_DIM as i32 - 240,
        38,
        "校准完成",
        24,
        FW_SEMIBOLD as i32,
        true,
        (248, 250, 252),
        a,
    );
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
    draw_gdi_text_alpha(buf, canvas_w, canvas_h, x, y, w, h, text, font_px, weight, centered, rgb, 1.0);
}

fn draw_gdi_text_alpha(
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
    alpha: f32,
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
                let cov = (src[si + 1] as f32 / 255.0) * alpha.clamp(0.0, 1.0);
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
        "• 菜单校准会直接移动游戏里的白色圆点光标",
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
        render_orbital_calib_frame(
            &mut buf,
            OrbitalVisualPhase::Point {
                step_idx: 0,
                appear: 1.0,
                capturing: false,
                shrink: 0.0,
            },
        );
        // Exact center of the pure white core fixation dot at (256, 256)
        let idx = (256 * OVERLAY_MAX_DIM + 256) * 4;
        assert!(buf[idx] > 235 && buf[idx + 1] > 235 && buf[idx + 2] > 235 && buf[idx + 3] > 235);

        // Verify orbital trail is masked cleanly under the hex vertex orb (zero bleed-through)
        render_orbital_calib_frame(
            &mut buf,
            OrbitalVisualPhase::Point {
                step_idx: 2,
                appear: 1.0,
                capturing: false,
                shrink: 0.0,
            },
        );
        let (ox, oy) = hex_vertex_px(1);
        let oidx = ((oy as usize) * OVERLAY_MAX_DIM + (ox as usize)) * 4;
        assert!(buf[oidx] > 235 && buf[oidx + 1] > 235 && buf[oidx + 2] > 235);

        render_orbital_complete_frame(&mut buf, 0.75);
        let cidx = ((256 + 10) * OVERLAY_MAX_DIM + (256 - 3)) * 4;
        assert!(buf[cidx + 3] > 200);

        render_toast(&mut buf, 512, 112, "GAZE ACTIVE", ToastTone::Success);
        let mid = (56 * OVERLAY_MAX_DIM + 256) * 4;
        assert!(buf[mid + 3] > 180);

        render_menu_calib_confirm_modal(&mut buf, 512, 320);
        let m_mid = (160 * OVERLAY_MAX_DIM + 256) * 4;
        assert!(buf[m_mid + 3] > 200);
    }
}
